import type Database from 'better-sqlite3';
import type { TaskSnapshot } from '@af/contracts';

/** Derive review state from durable, ordered events, including after a restart. */
export function reportReviewState(db: Database.Database, taskId: string): TaskSnapshot['reportReview'] {
  const report = db.prepare(
    `SELECT av.id, av.created_at, e.seq
       FROM artifact_versions av LEFT JOIN audit_events e ON e.record_id=av.record_id
      WHERE av.task_id=? AND av.kind='report'
      ORDER BY av.created_at DESC, av.rowid DESC LIMIT 1`,
  ).get(taskId) as { id: string; created_at: string; seq: number | null } | undefined;
  if (!report) return null;
  const laterMessage = report.seq !== null
    ? db.prepare("SELECT 1 FROM audit_events WHERE task_id=? AND type='message.user' AND seq>? LIMIT 1").get(taskId, report.seq)
    : db.prepare("SELECT 1 FROM messages WHERE task_id=? AND sender='user' AND created_at>? LIMIT 1").get(taskId, report.created_at);
  if (laterMessage) return { versionId: report.id, state: 'superseded' };
  const confirmed = db.prepare(
    `SELECT 1 FROM audit_events WHERE task_id=? AND type='report.confirmed'
      AND json_extract(payload, '$.reportVersionId')=? LIMIT 1`,
  ).get(taskId, report.id);
  return { versionId: report.id, state: confirmed ? 'confirmed' : 'pending' };
}

/** Repair the former "any report exists" status rule without changing report history. */
export async function reconcileReportReviewStatuses(db: import('../db/db').Db): Promise<void> {
  const tasks = db.read((raw) => raw.prepare("SELECT id FROM tasks WHERE status='REVIEWING'").all()) as Array<{ id: string }>;
  for (const task of tasks) {
    await db.write(task.id, 'task.review-status-reconciled', (tx) => {
      const review = reportReviewState(tx.db, task.id);
      if (review?.state === 'pending') return;
      const main = tx.db.prepare("SELECT status FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1").get(task.id) as { status: string } | undefined;
      const status = review?.state === 'confirmed' ? 'DELIVERED' : main && ['FAILED', 'UNKNOWN', 'STOPPED'].includes(main.status) ? 'NEEDS_ATTENTION' : 'ACTIVE';
      const result = tx.db.prepare("UPDATE tasks SET status=?, updated_at=? WHERE id=? AND status='REVIEWING'").run(status, new Date().toISOString(), task.id);
      if (result.changes) tx.audit({ type: 'task.updated', actor: { type: 'af', id: 'af-core' }, payload: {
        status, reason: 'reconciled review status with current report version', reportVersionId: review?.versionId ?? null, reviewState: review?.state ?? null,
      } });
    });
  }
}
