import type { AnswerRequestInput, RequestStatus } from '@af/contracts';
import type { Db, Tx } from '../db/db';
import type { ExecutionRow } from './auth';
import { newId, nowIso, sha256, canonicalJson } from '../util/ids';
import { AfError } from '../util/errors';
import { idempotent } from './idempotency';

export interface HumanRequestRow {
  id: string;
  task_id: string;
  execution_id: string;
  generation: number;
  tool_call_id: string | null;
  pi_dialog_id: string | null;
  kind: 'question' | 'approval';
  status: RequestStatus;
  title: string;
  body: string;
  body_ref: string | null;
  options: string;
  action_id: string | null;
  action_hash: string | null;
  approver_id: string | null;
  expires_at: string;
  answer: string | null;
  answered_by: string | null;
  answered_at: string | null;
  delivery_state: string;
  meta: string;
  created_at: string;
}

export interface CreatedRequest {
  id: string;
  expiresAt: string;
  title: string;
  body: string;
  options: string[];
  kind: 'question' | 'approval';
  actionId: string | null;
  actionHash: string | null;
}

export class HumanService {
  constructor(private readonly db: Db) {}

  create(
    tx: Tx,
    input: {
      taskId: string;
      executionId: string;
      generation: number;
      toolCallId?: string | null;
      kind: 'question' | 'approval';
      title: string;
      body: string;
      bodyRef?: string | null;
      options?: string[];
      actionId?: string | null;
      actionHash?: string | null;
      ttlSeconds: number | null;
      approverId?: string | null;
      meta?: Record<string, unknown>;
    },
  ): CreatedRequest {
    const id = newId('req');
    const expiresAt = input.ttlSeconds === null ? '9999-12-31T23:59:59.999Z' : new Date(Date.now() + input.ttlSeconds * 1000).toISOString();
    tx.db
      .prepare(
        `INSERT INTO human_requests
          (id, task_id, execution_id, generation, tool_call_id, pi_dialog_id, kind, status, title, body, body_ref, options, action_id, action_hash, approver_id, expires_at, meta, created_at)
         VALUES (?, ?, ?, ?, ?, NULL, ?, 'PENDING', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        id,
        input.taskId,
        input.executionId,
        input.generation,
        input.toolCallId ?? null,
        input.kind,
        input.title,
        input.body,
        input.bodyRef ?? null,
        JSON.stringify(input.options ?? []),
        input.actionId ?? null,
        input.actionHash ?? null,
        input.approverId ?? null,
        expiresAt,
        JSON.stringify(input.meta ?? {}),
        nowIso(),
      );
    tx.audit({
      type: 'request.created',
      executionId: input.executionId,
      actor: { type: 'af', id: 'af-core' },
      payload: { requestId: id, kind: input.kind, title: input.title, actionId: input.actionId ?? null, expiresAt },
    });
    return {
      id,
      expiresAt,
      title: input.title,
      body: input.body,
      options: input.options ?? [],
      kind: input.kind,
      actionId: input.actionId ?? null,
      actionHash: input.actionHash ?? null,
    };
  }

  bindDialog(tx: Tx, input: { requestId: string; executionId: string; piDialogId: string }): HumanRequestRow {
    const row = this.get(input.requestId);
    if (!row) throw new AfError('NOT_FOUND', 'human request not found');
    if (row.execution_id !== input.executionId) throw new AfError('FORBIDDEN', 'dialog does not belong to this execution');
    if (row.status !== 'PENDING') throw new AfError('REQUEST_STALE', `request is ${row.status}`);
    tx.db
      .prepare('UPDATE human_requests SET pi_dialog_id = ?, delivery_state = ? WHERE id = ? AND status = ?')
      .run(input.piDialogId, 'SENT', input.requestId, 'PENDING');
    tx.audit({
      type: 'dialog.bound',
      executionId: input.executionId,
      actor: { type: 'runtime', id: 'pi-runtime' },
      payload: { requestId: input.requestId, piDialogId: input.piDialogId },
    });
    return this.get(input.requestId)!;
  }

  get(requestId: string): HumanRequestRow | undefined {
    return this.db.read((db) => db.prepare('SELECT * FROM human_requests WHERE id = ?').get(requestId)) as
      | HumanRequestRow
      | undefined;
  }

  byDialog(executionId: string, piDialogId: string): HumanRequestRow | undefined {
    return this.db.read((db) =>
      db
        .prepare('SELECT * FROM human_requests WHERE execution_id = ? AND pi_dialog_id = ?')
        .get(executionId, piDialogId),
    ) as HumanRequestRow | undefined;
  }

  pendingForExecution(executionId: string): HumanRequestRow[] {
    return this.db.read((db) =>
      db
        .prepare("SELECT * FROM human_requests WHERE execution_id = ? AND status = 'PENDING' ORDER BY created_at")
        .all(executionId),
    ) as HumanRequestRow[];
  }

  list(taskId: string, limit = 200): HumanRequestRow[] {
    return this.db.read((db) =>
      db.prepare('SELECT * FROM human_requests WHERE task_id = ? ORDER BY created_at DESC LIMIT ?').all(taskId, limit),
    ) as HumanRequestRow[];
  }

  /**
   * Save a user's answer/rejection. State is claimed with a conditional update
   * so an answer and the expiry sweeper can never both win.
   */
  async answer(input: {
    taskId: string;
    requestId: string;
    userId: string;
    body: AnswerRequestInput;
    actorPermissions: string[];
  }): Promise<{ request: HumanRequestRow; replayed: boolean; execution: ExecutionRow }> {
    const request = this.get(input.requestId);
    if (!request || request.task_id !== input.taskId) throw new AfError('NOT_FOUND', 'request not found');
    const execution = this.db.read((db) => db.prepare('SELECT * FROM executions WHERE id = ?').get(request.execution_id)) as
      | ExecutionRow
      | undefined;
    if (!execution) throw new AfError('NOT_FOUND', 'execution not found');

    const write = await this.db.write(input.taskId, 'request.answer', (tx) => {
      const task = tx.db.prepare('SELECT status FROM tasks WHERE id=?').get(input.taskId) as { status: string };
      if (['STOPPING', 'STOPPED'].includes(task.status)) throw new AfError('STOPPED', 'task is stopped');
      const current = tx.db.prepare('SELECT * FROM human_requests WHERE id = ?').get(input.requestId) as HumanRequestRow;
      const scope = `request-answer:${input.requestId}`;
      const outcome = idempotent(tx, scope, input.body.answerId, input.body, () => {
        if (current.status === 'EXPIRED') throw new AfError('REQUEST_STALE', 'request expired');
        if (current.status === 'CANCELLED') throw new AfError('REQUEST_STALE', 'request was cancelled');
        if (current.status === 'STALE') throw new AfError('REQUEST_STALE', 'request is stale');
        if (current.status !== 'PENDING') {
          // Repeated answers without an answerId are still rejected: only the
          // original answer may drive the waiting tool call.
          throw new AfError('REQUEST_STALE', `request is already ${current.status}`);
        }
        if (new Date(current.expires_at).getTime() < Date.now()) {
          tx.db.prepare("UPDATE human_requests SET status='EXPIRED', delivery_state='FAILED' WHERE id=? AND status='PENDING'").run(current.id);
          tx.audit({
            type: 'request.expired',
            executionId: current.execution_id,
            actor: { type: 'af', id: 'af-core' },
            payload: { requestId: current.id },
          });
          throw new AfError('REQUEST_STALE', 'request expired before it was answered');
        }
        if (current.kind === 'approval') {
          if (!input.body.decision) throw new AfError('INVALID_INPUT', 'approval requires decision=approve|reject');
          if (!input.actorPermissions.includes('approve')) throw new AfError('FORBIDDEN', 'missing approve permission');
          const status = input.body.decision === 'approve' ? 'ANSWERED' : 'REJECTED';
          const answer = { decision: input.body.decision, note: input.body.note };
          const result = tx.db
            .prepare(
              `UPDATE human_requests SET status=?, answer=?, answered_by=?, answered_at=?, approver_id=?, delivery_state='PENDING'
                WHERE id=? AND status='PENDING'`,
            )
            .run(status, JSON.stringify(answer), input.userId, nowIso(), input.userId, current.id);
          if (result.changes !== 1) throw new AfError('REQUEST_STALE', 'request is no longer pending');
          tx.audit({
            type: status === 'ANSWERED' ? 'action.approved' : 'action.rejected',
            executionId: current.execution_id,
            actor: { type: 'user', id: input.userId },
            payload: {
              requestId: current.id,
              actionId: current.action_id,
              actionHash: current.action_hash,
              decision: input.body.decision,
              note: input.body.note ?? null,
            },
          });
          if (current.action_id) {
            tx.db
              .prepare('UPDATE controlled_actions SET state=?, updated_at=? WHERE id=? AND state=?')
              .run(status === 'ANSWERED' ? 'PENDING' : 'REJECTED', nowIso(), current.action_id, 'PENDING');
          }
        } else {
          const value = input.body.value ?? (input.body.selected ?? []).join(', ');
          if (!value) throw new AfError('INVALID_INPUT', 'question answer requires value');
          const answer = { value, selected: input.body.selected, note: input.body.note };
          const result = tx.db
            .prepare(
              `UPDATE human_requests SET status='ANSWERED', answer=?, answered_by=?, answered_at=?, delivery_state='PENDING'
                WHERE id=? AND status='PENDING'`,
            )
            .run(JSON.stringify(answer), input.userId, nowIso(), current.id);
          if (result.changes !== 1) throw new AfError('REQUEST_STALE', 'request is no longer pending');
          tx.audit({
            type: 'request.answered',
            executionId: current.execution_id,
            actor: { type: 'user', id: input.userId },
            payload: { requestId: current.id, value, selected: input.body.selected ?? null },
          });
        }
        return { requestId: current.id, status: 'ANSWERED' };
      });
      return outcome;
    });

    const updated = this.get(input.requestId)!;
    return { request: updated, replayed: write.result.replayed, execution };
  }

  /** Mark that the extension actually consumed the answer (ack_dialog). */
  async acknowledge(input: { taskId: string; requestId: string; executionId: string }): Promise<HumanRequestRow> {
    const { result } = await this.db.write(input.taskId, 'request.ack', (tx) => {
      const row = tx.db.prepare('SELECT * FROM human_requests WHERE id = ?').get(input.requestId) as HumanRequestRow;
      if (!row || row.execution_id !== input.executionId) throw new AfError('NOT_FOUND', 'request not found for execution');
      if (row.status === 'PENDING') throw new AfError('STATE_CONFLICT', 'request has not been answered');
      if (row.delivery_state !== 'APPLIED') {
        tx.db.prepare("UPDATE human_requests SET delivery_state='APPLIED' WHERE id=?").run(input.requestId);
      }
      tx.audit({
        type: 'dialog.acknowledged',
        executionId: input.executionId,
        actor: { type: 'runtime', id: 'pi-runtime' },
        payload: { requestId: input.requestId, status: row.status },
      });
      return tx.db.prepare('SELECT * FROM human_requests WHERE id = ?').get(input.requestId) as HumanRequestRow;
    });
    return result;
  }

  /** Expire overdue cards and close their waiting tool calls. */
  async expireDue(now = new Date()): Promise<Array<{ taskId: string; requestId: string; executionId: string; piDialogId: string | null }>> {
    const due = this.db.read((db) =>
      db.prepare("SELECT * FROM human_requests WHERE status = 'PENDING' AND expires_at < ?").all(now.toISOString()),
    ) as HumanRequestRow[];
    const expired: Array<{ taskId: string; requestId: string; executionId: string; piDialogId: string | null }> = [];
    for (const row of due) {
      const changed = await this.db.write(row.task_id, 'request.expire', (tx) => {
        const res = tx.db
          .prepare("UPDATE human_requests SET status='EXPIRED', delivery_state='FAILED' WHERE id=? AND status='PENDING'")
          .run(row.id);
        if (res.changes !== 1) return false;
        tx.audit({
          type: 'request.expired',
          executionId: row.execution_id,
          actor: { type: 'af', id: 'af-core' },
          payload: { requestId: row.id },
        });
        return true;
      });
      if (changed.result) expired.push({ taskId: row.task_id, requestId: row.id, executionId: row.execution_id, piDialogId: row.pi_dialog_id });
    }
    return expired;
  }

  /** Cancel all pending cards of an execution and return their dialog ids. */
  async cancelForExecution(input: {
    taskId: string;
    executionId: string;
    status?: 'CANCELLED' | 'STALE';
    reason: string;
  }): Promise<Array<{ requestId: string; piDialogId: string | null }>> {
    const rows = this.pendingForExecution(input.executionId);
    if (rows.length === 0) return [];
    const { result } = await this.db.write(input.taskId, 'request.cancel', (tx) => {
      const cancelled: Array<{ requestId: string; piDialogId: string | null }> = [];
      for (const row of rows) {
        const res = tx.db
          .prepare('UPDATE human_requests SET status=?, delivery_state=? WHERE id=? AND status=?')
          .run(input.status ?? 'CANCELLED', 'FAILED', row.id, 'PENDING');
        if (res.changes === 1) {
          cancelled.push({ requestId: row.id, piDialogId: row.pi_dialog_id });
          tx.audit({
            type: input.status === 'STALE' ? 'request.stale' : 'request.cancelled',
            executionId: input.executionId,
            actor: { type: 'af', id: 'af-core' },
            payload: { requestId: row.id, reason: input.reason },
          });
        }
      }
      return cancelled;
    });
    return result;
  }
}

export function requestAnswerHash(input: { requestId: string; answer: unknown }): string {
  return sha256(canonicalJson(input));
}
