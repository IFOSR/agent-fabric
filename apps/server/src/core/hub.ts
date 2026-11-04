import type { AuditEvent } from '@af/contracts';

type Listener = (event: AuditEvent) => void;
type DeltaListener = (delta: { messageId: string; delta: string; executionId: string }) => void;

/**
 * In-process fan-out for committed audit events plus ephemeral token deltas.
 * Committed events are also readable from SQLite, so a lost notification only
 * costs latency, never correctness.
 */
export class Hub {
  private readonly byTask = new Map<string, Set<Listener>>();
  private readonly all = new Set<Listener>();
  private readonly deltas = new Map<string, Set<DeltaListener>>();

  publish(taskId: string, event: AuditEvent): void {
    for (const listener of this.byTask.get(taskId) ?? []) {
      try {
        listener(event);
      } catch {
        /* subscriber errors must never break the writer */
      }
    }
    for (const listener of this.all) {
      try {
        listener(event);
      } catch {
        /* ignore */
      }
    }
  }

  publishDelta(taskId: string, delta: { messageId: string; delta: string; executionId: string }): void {
    for (const listener of this.deltas.get(taskId) ?? []) {
      try {
        listener(delta);
      } catch {
        /* ignore */
      }
    }
  }

  subscribe(taskId: string, listener: Listener): () => void {
    let set = this.byTask.get(taskId);
    if (!set) {
      set = new Set();
      this.byTask.set(taskId, set);
    }
    set.add(listener);
    return () => set!.delete(listener);
  }

  subscribeAll(listener: Listener): () => void {
    this.all.add(listener);
    return () => this.all.delete(listener);
  }

  subscribeDeltas(taskId: string, listener: DeltaListener): () => void {
    let set = this.deltas.get(taskId);
    if (!set) {
      set = new Set();
      this.deltas.set(taskId, set);
    }
    set.add(listener);
    return () => set!.delete(listener);
  }
}
