import type { Tx } from '../db/db';
import { newId, nowIso } from '../util/ids';

export type DeliveryKind = 'user_message' | 'child_result' | 'context_note' | 'anomaly' | 'review_decision';

export interface DeliveryRow {
  id: string;
  task_id: string;
  execution_id: string;
  kind: DeliveryKind;
  payload: string;
  dedupe_key: string;
  state: string;
  attempts: number;
  last_error: string | null;
  created_at: string;
  updated_at: string;
}

export function enqueueDelivery(
  tx: Tx,
  input: {
    taskId: string;
    executionId: string;
    kind: DeliveryKind;
    payload: Record<string, unknown>;
    dedupeKey: string;
  },
): string | null {
  const id = newId('dlv');
  const now = nowIso();
  const res = tx.db
    .prepare(
      `INSERT OR IGNORE INTO deliveries (id, task_id, execution_id, kind, payload, dedupe_key, state, attempts, created_at, updated_at)
       VALUES (?, ?, ?, ?, ?, ?, 'PENDING', 0, ?, ?)`,
    )
    .run(id, input.taskId, input.executionId, input.kind, JSON.stringify(input.payload), input.dedupeKey, now, now);
  if (res.changes !== 1) return null;
  tx.audit({
    type: 'delivery.queued',
    executionId: input.executionId,
    actor: { type: 'af', id: 'af-core' },
    payload: { deliveryId: id, kind: input.kind, dedupeKey: input.dedupeKey },
  });
  return id;
}

export function renderDeliveryMessage(kind: DeliveryKind, payload: Record<string, any>): string {
  switch (kind) {
    case 'user_message':
      return String(payload.content ?? '');
    case 'child_result':
      return [
        '【AF 子执行结果待验收】',
        `executionId: ${payload.executionId}`,
        `resultId: ${payload.resultId}`,
        `摘要: ${payload.summary ?? ''}`,
        payload.findings?.length ? `结论: ${payload.findings.join('；')}` : '',
        payload.unresolved?.length ? `未解决: ${payload.unresolved.join('；')}` : '',
        `requirementVersion: ${payload.requirementVersion}`,
        '请调用 af_review_result 检查并接受或要求返工。',
      ]
        .filter(Boolean)
        .join('\n');
    case 'context_note':
      return [
        '【AF 共享事实更新】',
        ...(payload.facts ?? []).map((f: any) => `- ${f.key}: ${f.value}（来源 ${f.sourceRefs?.join(', ') ?? ''}）`),
        payload.note ? String(payload.note) : '',
        '这些事实已写入任务黑板，请在后续判断中遵守；可用 af_context_read 读取完整上下文。',
      ]
        .filter(Boolean)
        .join('\n');
    case 'anomaly':
      return ['【AF 异常通知】', String(payload.message ?? ''), payload.executionId ? `executionId: ${payload.executionId}` : '']
        .filter(Boolean)
        .join('\n');
    case 'review_decision':
      return String(payload.message ?? '');
    default:
      return JSON.stringify(payload);
  }
}
