import type { Db } from '../db/db';
import type { PolicyEngine, EffectiveLimits } from '../governance/policy';
import { AfError } from '../util/errors';

export interface UsageCounts {
  modelCalls: number;
  inputTokens: number;
  outputTokens: number;
  cost: number;
}

export class UsageMeter {
  constructor(
    private readonly db: Db,
    private readonly policy: PolicyEngine,
  ) {}

  counts(taskId: string): UsageCounts {
    return this.db.read((db) => {
      const row = db
        .prepare(
          `SELECT COUNT(*) AS modelCalls,
                  COALESCE(SUM(input_tokens),0) AS inputTokens,
                  COALESCE(SUM(output_tokens),0) AS outputTokens,
                  COALESCE(SUM(cost),0) AS cost
             FROM usage_ledger WHERE task_id = ?`,
        )
        .get(taskId) as UsageCounts;
      return {
        modelCalls: Number(row.modelCalls),
        inputTokens: Number(row.inputTokens),
        outputTokens: Number(row.outputTokens),
        cost: Number(row.cost),
      };
    });
  }

  /** Record a reservation for usage accounting; it does not impose a research budget. */
  reserve(input: { taskId: string; executionId: string; modelCallId: string; limits: EffectiveLimits; reservedTokens: number }): void {
    const counts = this.counts(input.taskId);
    this.policy.assertModelBudget(input.limits, {
      modelCalls: counts.modelCalls,
      totalTokens: counts.inputTokens + counts.outputTokens,
    });
    const now = new Date().toISOString();
    this.db.read((db) =>
      db
        .prepare(
          `INSERT OR IGNORE INTO usage_ledger (id, task_id, execution_id, model_call_id, state, input_tokens, output_tokens, cost, reserved, created_at)
           VALUES (?, ?, ?, ?, 'RESERVED', 0, 0, 0, ?, ?)`,
        )
        .run(`use_${input.modelCallId}`, input.taskId, input.executionId, input.modelCallId, input.reservedTokens, now),
    );
  }

  record(input: {
    taskId: string;
    executionId: string;
    modelCallId: string;
    inputTokens: number;
    outputTokens: number;
    cost: number;
  }): void {
    const now = new Date().toISOString();
    this.db.read((db) =>
      db
        .prepare(
          `INSERT INTO usage_ledger (id, task_id, execution_id, model_call_id, state, input_tokens, output_tokens, cost, reserved, created_at)
           VALUES (?, ?, ?, ?, 'SETTLED', ?, ?, ?, 0, ?)
           ON CONFLICT(execution_id, model_call_id) DO UPDATE SET
             state='SETTLED', input_tokens=excluded.input_tokens, output_tokens=excluded.output_tokens, cost=excluded.cost, reserved=0`,
        )
        .run(
          `use_${input.modelCallId}`,
          input.taskId,
          input.executionId,
          input.modelCallId,
          Math.max(0, Math.round(input.inputTokens)),
          Math.max(0, Math.round(input.outputTokens)),
          input.cost,
          now,
        ),
    );
  }

  assertToolBudget(tx: any, execution: { id: string; task_id: string; deadline: string | null }, limits: EffectiveLimits): void {
    this.policy.assertToolBudget(tx, execution as any, limits);
  }

  static sumTokens(counts: UsageCounts): number {
    return counts.inputTokens + counts.outputTokens;
  }
}

export function assertNotStopped(taskStatus: string): void {
  if (taskStatus === 'STOPPING' || taskStatus === 'STOPPED') {
    throw new AfError('STOPPED', 'task is stopped; new actions are blocked');
  }
}
