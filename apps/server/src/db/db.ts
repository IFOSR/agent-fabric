import Database from 'better-sqlite3';
import fs from 'node:fs';
import path from 'node:path';
import type { AuditActor, AuditEvent, AuditEventType } from '@af/contracts';
import { MIGRATIONS } from './schema';
import { newId, nowIso } from '../util/ids';
import type { Hub } from '../core/hub';

export interface AuditInput {
  type: AuditEventType;
  actor: AuditActor;
  executionId?: string | null;
  payload?: Record<string, unknown>;
  payloadRef?: string | null;
  causationId?: string | null;
}

export interface Tx {
  db: Database.Database;
  taskId: string;
  audit(input: AuditInput): AuditEvent;
}

interface QueueItem {
  label: string;
  run: () => Promise<unknown>;
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
}

/**
 * Single-writer queue. All domain writes are short synchronous SQLite
 * transactions; the queue guarantees they are committed one at a time and that
 * the in-process event sequence matches commit order.
 */
class WriteQueue {
  private tail: Promise<unknown> = Promise.resolve();
  private pending = 0;
  private maxPending = 0;

  get stats(): { pending: number; maxPending: number } {
    return { pending: this.pending, maxPending: this.maxPending };
  }

  run<T>(label: string, fn: () => T | Promise<T>): Promise<T> {
    this.pending += 1;
    this.maxPending = Math.max(this.maxPending, this.pending);
    const next = this.tail.then(
      async () => {
        try {
          return await fn();
        } finally {
          this.pending -= 1;
        }
      },
      async () => {
        try {
          return await fn();
        } finally {
          this.pending -= 1;
        }
      },
    );
    this.tail = next.catch(() => undefined);
    return next as Promise<T>;
  }
}

export class Db {
  readonly raw: Database.Database;
  private readonly queue = new WriteQueue();
  readonly hub: Hub;
  readonly dbPath: string;

  constructor(dbPath: string, hub: Hub) {
    this.dbPath = dbPath;
    this.hub = hub;
    fs.mkdirSync(path.dirname(dbPath), { recursive: true });
    this.raw = new Database(dbPath);
    this.raw.pragma('journal_mode = WAL');
    this.raw.pragma('synchronous = FULL');
    this.raw.pragma('foreign_keys = ON');
    this.raw.pragma('busy_timeout = 1000');
    this.migrate();
  }

  private migrate(): void {
    this.raw.exec(`CREATE TABLE IF NOT EXISTS schema_migrations (
      version INTEGER PRIMARY KEY,
      name TEXT NOT NULL,
      applied_at TEXT NOT NULL
    )`);
    const applied = new Set(
      (this.raw.prepare('SELECT version FROM schema_migrations').all() as Array<{ version: number }>).map(
        (r) => r.version,
      ),
    );
    for (const migration of MIGRATIONS) {
      if (applied.has(migration.version)) continue;
      const tx = this.raw.transaction(() => {
        this.raw.exec(migration.sql);
        this.raw
          .prepare('INSERT INTO schema_migrations (version, name, applied_at) VALUES (?, ?, ?)')
          .run(migration.version, migration.name, nowIso());
      });
      tx();
    }
  }

  get writeStats(): { pending: number; maxPending: number } {
    return this.queue.stats;
  }

  read<T>(fn: (db: Database.Database) => T): T {
    return fn(this.raw);
  }

  /**
   * Execute one business command in a single `BEGIN IMMEDIATE` transaction.
   * Audit events are appended inside the same transaction and published only
   * after commit. The callback MUST be synchronous: never await inside a write
   * transaction (SQLite holds a database write lock for its duration).
   */
  write<T>(taskId: string, label: string, fn: (tx: Tx) => T): Promise<{ result: T; events: AuditEvent[] }> {
    return this.queue.run(label, () => {
      const events: AuditEvent[] = [];
      this.raw.exec('BEGIN IMMEDIATE');
      try {
        const tx: Tx = {
          db: this.raw,
          taskId,
          audit: (input) => {
            const event = appendAuditEvent(this.raw, taskId, input);
            events.push(event);
            return event;
          },
        };
        const result = fn(tx);
        this.raw.exec('COMMIT');
        for (const event of events) this.hub.publish(taskId, event);
        return { result, events };
      } catch (error) {
        try {
          this.raw.exec('ROLLBACK');
        } catch {
          /* already rolled back */
        }
        throw error;
      }
    });
  }

  close(): void {
    try {
      this.raw.pragma('wal_checkpoint(TRUNCATE)');
    } catch {
      /* ignore */
    }
    this.raw.close();
  }
}

function appendAuditEvent(db: Database.Database, taskId: string, input: AuditInput): AuditEvent {
  const task = db.prepare('SELECT event_seq FROM tasks WHERE id = ?').get(taskId) as
    | { event_seq: number }
    | undefined;
  if (!task) throw new Error(`audit event for unknown task ${taskId}`);
  const seq = task.event_seq + 1;
  const occurredAt = nowIso();
  const recordId = newId('rec');
  const payload = input.payload ?? {};
  db.prepare('UPDATE tasks SET event_seq = ?, updated_at = ? WHERE id = ?').run(seq, occurredAt, taskId);
  db.prepare(
    `INSERT INTO audit_events
      (record_id, task_id, seq, execution_id, actor_type, actor_id, actor_role, type, occurred_at, payload, payload_ref, causation_id)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  ).run(
    recordId,
    taskId,
    seq,
    input.executionId ?? null,
    input.actor.type,
    input.actor.id,
    input.actor.role ?? null,
    input.type,
    occurredAt,
    JSON.stringify(payload),
    input.payloadRef ?? null,
    input.causationId ?? null,
  );
  return {
    recordId,
    taskId,
    seq,
    executionId: input.executionId ?? null,
    actor: input.actor,
    type: input.type,
    occurredAt,
    causationId: input.causationId ?? null,
    payload,
    payloadRef: input.payloadRef ?? null,
  };
}

export const AF_SYSTEM_ACTOR: AuditActor = { type: 'af', id: 'af-core' };

export function userActor(userId: string): AuditActor {
  return { type: 'user', id: userId };
}

export function agentActor(executionId: string, role: string): AuditActor {
  return { type: 'agent', id: executionId, role };
}

export function runtimeActor(): AuditActor {
  return { type: 'runtime', id: 'pi-runtime' };
}
