import type { FastifyRequest } from 'fastify';
import {
  PERMISSIONS,
  type Permission,
  type TaskStatus,
} from '@af/contracts';
import type { AfConfig } from '../config';
import { userById } from '../config';
import type { Db } from '../db/db';
import { AfError } from '../util/errors';
import { b64url, fromB64url, hmac, nowIso, sha256 } from '../util/ids';

export interface UserIdentity {
  id: string;
  name: string;
  permissions: string[];
}

export interface ExecutionIdentity {
  taskId: string;
  executionId: string;
  generation: number;
  role: string;
  tokenId: string;
}

/** Roles that may be created by delegation (everything but the main role). */
const RESERVED_ROLE = 'main';

export class AuthService {
  constructor(
    private readonly config: AfConfig,
    private readonly db: Db,
  ) {}

  /* ---------------- user sessions ---------------- */

  createSessionToken(userId: string): string {
    const payload = { sub: userId, iat: Math.floor(Date.now() / 1000), exp: Math.floor(Date.now() / 1000) + this.config.auth.sessionTtlSeconds };
    const body = b64url(JSON.stringify(payload));
    return `${body}.${hmac(this.config.auth.sessionSecret, `session:${body}`)}`;
  }

  verifySessionToken(token: string): UserIdentity {
    const [body, sig] = token.split('.');
    if (!body || !sig) throw new AfError('UNAUTHENTICATED', 'malformed session token');
    const expected = hmac(this.config.auth.sessionSecret, `session:${body}`);
    if (sig.length !== expected.length || !timingSafeEqual(sig, expected)) {
      throw new AfError('UNAUTHENTICATED', 'invalid session signature');
    }
    let payload: { sub?: string; exp?: number };
    try {
      payload = JSON.parse(fromB64url(body));
    } catch {
      throw new AfError('UNAUTHENTICATED', 'invalid session payload');
    }
    if (!payload.sub || !payload.exp || payload.exp < Math.floor(Date.now() / 1000)) {
      throw new AfError('UNAUTHENTICATED', 'session expired');
    }
    const user = userById(this.config, payload.sub);
    if (!user) throw new AfError('UNAUTHENTICATED', 'unknown user');
    return { id: user.id, name: user.name, permissions: user.permissions };
  }

  userFromRequest(req: FastifyRequest): UserIdentity {
    const cookieToken = (req as any).cookies?.af_session as string | undefined;
    const authHeader = req.headers.authorization;
    const bearer = authHeader?.startsWith('Bearer ') ? authHeader.slice(7) : undefined;
    const token = cookieToken ?? bearer;
    if (!token) throw new AfError('UNAUTHENTICATED', 'authentication required');
    return this.verifySessionToken(token);
  }

  /* ---------------- task access ---------------- */

  permissionsFor(user: UserIdentity, taskId: string): Permission[] {
    const rows = this.db.read((db) =>
      db.prepare('SELECT permission FROM task_access WHERE task_id = ? AND subject_id = ?').all(taskId, user.id) as Array<{
        permission: string;
      }>,
    );
    const set = new Set<Permission>();
    for (const row of rows) {
      if ((PERMISSIONS as readonly string[]).includes(row.permission)) set.add(row.permission as Permission);
    }
    // A project administrator with audit:all may read task metadata and audit.
    if (user.permissions.includes('audit:all')) {
      set.add('audit');
      set.add('export');
      set.add('view');
    }
    return Array.from(set);
  }

  requireTaskPermission(user: UserIdentity, taskId: string, permission: Permission): Permission[] {
    const granted = this.permissionsFor(user, taskId);
    if (!granted.includes(permission)) {
      throw new AfError('FORBIDDEN', `missing task permission: ${permission}`);
    }
    return granted;
  }

  requireGlobal(user: UserIdentity, permission: string): void {
    if (!user.permissions.includes(permission)) {
      throw new AfError('FORBIDDEN', `missing project permission: ${permission}`);
    }
  }

  /* ---------------- execution credentials ---------------- */

  issueExecutionToken(input: { taskId: string; executionId: string; generation: number; role: string }): string {
    const payload = {
      ...input,
      tid: sha256(`${input.taskId}:${input.executionId}:${input.generation}`).slice(0, 16),
      exp: Math.floor(Date.now() / 1000) + this.config.auth.executionTokenTtlSeconds,
    };
    const body = b64url(JSON.stringify(payload));
    return `afexec_${body}.${hmac(this.config.auth.sessionSecret, `exec:${body}`)}`;
  }

  verifyExecutionToken(token: string): ExecutionIdentity {
    if (!token.startsWith('afexec_')) throw new AfError('UNAUTHENTICATED', 'malformed execution token');
    const raw = token.slice('afexec_'.length);
    const [body, sig] = raw.split('.');
    if (!body || !sig) throw new AfError('UNAUTHENTICATED', 'malformed execution token');
    const expected = hmac(this.config.auth.sessionSecret, `exec:${body}`);
    if (sig.length !== expected.length || !timingSafeEqual(sig, expected)) {
      throw new AfError('UNAUTHENTICATED', 'invalid execution token signature');
    }
    let payload: { taskId?: string; executionId?: string; generation?: number; role?: string; exp?: number };
    try {
      payload = JSON.parse(fromB64url(body));
    } catch {
      throw new AfError('UNAUTHENTICATED', 'invalid execution token payload');
    }
    if (!payload.taskId || !payload.executionId || !payload.generation || !payload.role) {
      throw new AfError('UNAUTHENTICATED', 'incomplete execution token');
    }
    if (!payload.exp || payload.exp < Math.floor(Date.now() / 1000)) {
      throw new AfError('UNAUTHENTICATED', 'execution token expired');
    }
    return {
      taskId: payload.taskId,
      executionId: payload.executionId,
      generation: payload.generation,
      role: payload.role,
      tokenId: sha256(token).slice(0, 12),
    };
  }

  /**
   * Load and validate that an execution credential still identifies a live
   * execution. Every internal call re-checks this; a signature alone is never
   * enough because permissions can be revoked while a process is running.
   */
  authenticateExecution(req: FastifyRequest): { identity: ExecutionIdentity; execution: ExecutionRow } {
    const header = req.headers['x-af-execution-token'];
    const token = Array.isArray(header) ? header[0] : header;
    if (!token) throw new AfError('UNAUTHENTICATED', 'missing execution credential');
    const identity = this.verifyExecutionToken(token);
    const execution = this.db.read((db) =>
      db.prepare('SELECT * FROM executions WHERE id = ?').get(identity.executionId),
    ) as ExecutionRow | undefined;
    if (!execution) throw new AfError('UNAUTHENTICATED', 'unknown execution');
    if (execution.task_id !== identity.taskId) throw new AfError('FORBIDDEN', 'execution credential bound to another task');
    if (execution.generation !== identity.generation) throw new AfError('FORBIDDEN', 'execution credential generation mismatch');
    if (execution.role !== identity.role) throw new AfError('FORBIDDEN', 'execution credential role mismatch');
    const task = this.db.read((db) => db.prepare('SELECT status, stop_epoch FROM tasks WHERE id = ?').get(identity.taskId)) as
      | { status: TaskStatus; stop_epoch: number }
      | undefined;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task is stopped');
    if (identity.role !== RESERVED_ROLE && !['ACTIVE', 'SUBMITTED', 'STARTING'].includes(execution.status)) {
      throw new AfError('STATE_CONFLICT', `execution is ${execution.status}`);
    }
    if (execution.status === 'ACCEPTED' || execution.status === 'FAILED' || execution.status === 'STOPPED') {
      throw new AfError('STATE_CONFLICT', `execution is ${execution.status}`);
    }
    if (execution.cleanup_state === 'RELEASED') throw new AfError('STATE_CONFLICT', 'execution environment was released');
    return { identity, execution };
  }

  static newSessionExpiry(ttlSeconds: number): string {
    return new Date(Date.now() + ttlSeconds * 1000).toISOString();
  }

  static now(): string {
    return nowIso();
  }
}

export interface ExecutionRow {
  id: string;
  task_id: string;
  session_id: string;
  plan_node_id: string | null;
  role: string;
  status: string;
  run_state: string;
  cleanup_state: string;
  container_id: string | null;
  generation: number;
  context_snapshot_id: string | null;
  deadline: string | null;
  predecessor_execution_id: string | null;
  parent_execution_id: string | null;
  progress: string | null;
  allowed_tools: string | null;
  material_refs: string | null;
  created_at: string;
  updated_at: string;
}

function timingSafeEqual(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}
