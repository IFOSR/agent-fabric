import type { Tx } from '../db/db';
import { canonicalJson, nowIso, sha256 } from '../util/ids';
import { AfError } from '../util/errors';

export interface IdempotencyRow {
  request_hash: string;
  response: string;
}

/**
 * Replay-safe command wrapper: same key + same payload returns the stored
 * result; same key + different payload is a conflict. Must run inside the same
 * write transaction as the side effect it protects.
 */
export function idempotent<T>(
  tx: Tx,
  scope: string,
  key: string | null | undefined,
  request: unknown,
  run: () => T,
): { value: T; replayed: boolean } {
  if (!key) return { value: run(), replayed: false };
  const hash = sha256(canonicalJson(request));
  const existing = tx.db
    .prepare('SELECT request_hash, response FROM idempotency_keys WHERE scope = ? AND key = ?')
    .get(scope, key) as IdempotencyRow | undefined;
  if (existing) {
    if (existing.request_hash !== hash) {
      throw new AfError('IDEMPOTENCY_CONFLICT', `idempotency key ${key} was already used with a different payload`);
    }
    return { value: JSON.parse(existing.response) as T, replayed: true };
  }
  const value = run();
  tx.db
    .prepare('INSERT INTO idempotency_keys (scope, key, request_hash, response, created_at) VALUES (?, ?, ?, ?, ?)')
    .run(scope, key, hash, JSON.stringify(value), nowIso());
  return { value, replayed: false };
}
