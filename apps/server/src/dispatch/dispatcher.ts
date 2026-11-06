import type { Db } from '../db/db';
import type { Hub } from '../core/hub';
import type { DeliveryRow } from '../core/delivery';
import { renderDeliveryMessage } from '../core/delivery';
import type { RuntimePort } from '../core/ports';
import { nowIso } from '../util/ids';
import { log } from '../util/log';
import { toErrorMessage } from '../util/errors';

const MAX_ATTEMPTS = 20;

/**
 * Persistent inbox dispatcher. Deliveries are claimed with a conditional
 * update, so multiple ticks (or a future multi-process reader) cannot send the
 * same message twice. The in-process notification only lowers latency; the
 * periodic scan provides the actual guarantee.
 */
export class DeliveryDispatcher {
  private timer: NodeJS.Timeout | null = null;
  private running = false;
  private rerun = false;
  private stopped = false;
  private activeTick: Promise<void> | null = null;

  constructor(
    private readonly db: Db,
    private readonly hub: Hub,
    private readonly runtime: RuntimePort,
  ) {}

  start(intervalMs = 400): void {
    if (this.timer) return;
    this.timer = setInterval(() => void this.tick(), intervalMs);
    this.timer.unref?.();
    this.hub.subscribeAll((event) => {
      if (event.type === 'delivery.queued' || event.type === 'execution.idle' || event.type === 'execution.created') {
        this.trigger();
      }
    });
  }

  async stop(): Promise<void> {
    this.stopped = true;
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    await this.activeTick;
  }

  trigger(): void {
    setImmediate(() => void this.tick());
  }

  tick(): Promise<void> {
    if (this.stopped) return Promise.resolve();
    if (this.activeTick) return this.activeTick;
    this.activeTick = this.runTick().finally(() => { this.activeTick = null; });
    return this.activeTick;
  }

  private async runTick(): Promise<void> {
    if (this.running) {
      this.rerun = true;
      return;
    }
    this.running = true;
    try {
      do {
        this.rerun = false;
        let progressed = true;
        while (progressed && !this.stopped) {
          progressed = false;
          const claimed = await this.claimNext();
          if (!claimed) break;
          progressed = true;
          await this.deliver(claimed);
        }
      } while (this.rerun);
    } catch (err) {
      log.error('dispatch.tick.failed', { error: toErrorMessage(err) });
    } finally {
      this.running = false;
    }
  }

  private async claimNext(): Promise<DeliveryRow | null> {
    const candidates = this.db.read((db) => db.prepare(`SELECT d.* FROM deliveries d
      WHERE d.state='PENDING' AND d.attempts < ? AND (d.next_attempt_at IS NULL OR d.next_attempt_at <= ?)
      ORDER BY d.created_at`).all(MAX_ATTEMPTS, nowIso())) as DeliveryRow[];
    const candidate = candidates.find((delivery) => {
      const execution = this.db.read((db) => db.prepare('SELECT status FROM executions WHERE id=?').get(delivery.execution_id)) as { status: string } | undefined;
      if (!execution || ['FAILED', 'STOPPED', 'ACCEPTED', 'UNKNOWN'].includes(execution.status)) return true;
      if (!['ACTIVE', 'SUBMITTED'].includes(execution.status)) return false;
      const handle = this.runtime.handleState(delivery.execution_id);
      if (!handle.alive) return false;
      const steerable = ['context_note', 'child_result', 'anomaly'].includes(delivery.kind);
      return handle.runState !== 'RUNNING' || steerable;
    });
    if (!candidate) return null;
    const { result } = await this.db.write(candidate.task_id, 'delivery.claim', (tx) => {
      const res = tx.db
        .prepare("UPDATE deliveries SET state='SENDING', attempts = attempts + 1, updated_at = ? WHERE id = ? AND state = 'PENDING'")
        .run(nowIso(), candidate.id);
      return res.changes === 1;
    });
    if (!result) return null;
    return this.db.read((db) => db.prepare('SELECT * FROM deliveries WHERE id = ?').get(candidate.id)) as DeliveryRow;
  }

  private async deliver(delivery: DeliveryRow): Promise<void> {
    const handle = this.runtime.handleState(delivery.execution_id);
    const execution = this.db.read((db) =>
      db.prepare('SELECT status, run_state FROM executions WHERE id = ?').get(delivery.execution_id),
    ) as { status: string; run_state: string } | undefined;

    if (!execution || !['ACTIVE', 'SUBMITTED'].includes(execution.status) || !handle.alive) {
      const failed = !execution || ['FAILED', 'STOPPED', 'ACCEPTED', 'UNKNOWN'].includes(execution.status);
      await this.db.write(delivery.task_id, 'delivery.retry', (tx) => {
        tx.db
          .prepare('UPDATE deliveries SET state=?, attempts=attempts-?, next_attempt_at=?, last_error=?, updated_at=? WHERE id=?')
          .run(failed ? 'FAILED' : 'PENDING', failed ? 0 : 1, new Date(Date.now() + 1000).toISOString(), 'target execution is not available', nowIso(), delivery.id);
        if (failed) {
          tx.audit({
            type: 'delivery.unknown',
            executionId: delivery.execution_id,
            actor: { type: 'af', id: 'af-core' },
            payload: { deliveryId: delivery.id, reason: 'target execution is not available' },
          });
        }
      });
      return;
    }

    // A busy Pi keeps ordinary chat queued. Time-sensitive collaboration events
    // (child results, anomalies, context changes) are steered so the main agent
    // can act at its next processing point instead of waiting for a long turn.
    const steerable = delivery.kind === 'context_note' || delivery.kind === 'child_result' || delivery.kind === 'anomaly';
    if (handle.runState === 'RUNNING' && !steerable) {
      await this.release(delivery, 'target execution is busy', true);
      return;
    }

    const payload = JSON.parse(delivery.payload) as Record<string, any>;
    const text = renderDeliveryMessage(delivery.kind as any, payload);
    try {
      if (steerable && handle.runState === 'RUNNING') {
        await this.runtime.steer(delivery.execution_id, text);
      } else {
        await this.runtime.prompt(delivery.execution_id, text);
      }
      await this.db.write(delivery.task_id, 'delivery.sent', (tx) => {
        tx.db.prepare("UPDATE deliveries SET state='SENT', last_error=NULL, updated_at=? WHERE id=?").run(nowIso(), delivery.id);
        tx.audit({
          type: 'delivery.sent',
          executionId: delivery.execution_id,
          actor: { type: 'af', id: 'af-core' },
          payload: { deliveryId: delivery.id, kind: delivery.kind, attempts: delivery.attempts },
        });
      });
    } catch (err) {
      await this.release(delivery, toErrorMessage(err));
    }
  }

  private async release(delivery: DeliveryRow, reason: string, waiting = false): Promise<void> {
    const failed = !waiting && delivery.attempts >= MAX_ATTEMPTS;
    const next = new Date(Date.now() + (waiting ? 1000 : Math.min(60_000, 1000 * 2 ** Math.min(delivery.attempts - 1, 6)))).toISOString();
    await this.db.write(delivery.task_id, 'delivery.release', (tx) => {
      tx.db
        .prepare('UPDATE deliveries SET state=?, attempts=attempts-?, next_attempt_at=?, last_error=?, updated_at=? WHERE id=?')
        .run(failed ? 'FAILED' : 'PENDING', waiting ? 1 : 0, next, reason, nowIso(), delivery.id);
      if (failed) {
        tx.audit({
          type: 'delivery.unknown',
          executionId: delivery.execution_id,
          actor: { type: 'af', id: 'af-core' },
          payload: { deliveryId: delivery.id, reason },
        });
      }
    });
  }
}
