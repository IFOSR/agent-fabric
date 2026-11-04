import { ALL_AF_TOOLS, type AfToolId, type ScenarioManifest } from '@af/contracts';
import type { AfConfig } from '../config';
import type { Db } from '../db/db';
import type { ExecutionRow } from '../core/auth';
import { AfError } from '../util/errors';

export interface EffectiveLimits {
  maxParallelChildren: number;
  executionTimeoutSeconds: number;
  requestTimeoutSeconds: number;
  maxToolCallsPerExecution: number;
  maxModelCallsPerTask: number;
  maxModelTokensPerTask: number;
  maxToolCallsPerTask: number;
}

export interface ToolDecision {
  allowed: boolean;
  reason?: string;
  requiresApproval: boolean;
}

/**
 * Server-side policy. Final permission is the intersection of
 *   server role allowlist ∩ scenario declaration ∩ per-delegation scope.
 * Scenario configuration can only tighten the server policy.
 */
export class PolicyEngine {
  constructor(
    private readonly config: AfConfig,
    private readonly db: Db,
  ) {}

  limitsFor(manifest: ScenarioManifest | null): EffectiveLimits {
    const base = this.config.policies.limits;
    const scenario = manifest?.limits;
    return {
      maxParallelChildren: Math.min(base.maxParallelChildren, scenario?.maxParallelChildren ?? base.maxParallelChildren),
      executionTimeoutSeconds: Math.min(
        base.executionTimeoutSeconds,
        scenario?.executionTimeoutSeconds ?? base.executionTimeoutSeconds,
      ),
      requestTimeoutSeconds: Math.min(base.requestTimeoutSeconds, scenario?.requestTimeoutSeconds ?? base.requestTimeoutSeconds),
      maxToolCallsPerExecution: base.maxToolCallsPerExecution,
      maxModelCallsPerTask: base.maxModelCallsPerTask,
      maxModelTokensPerTask: base.maxModelTokensPerTask,
      maxToolCallsPerTask: base.maxToolCallsPerTask,
    };
  }

  serverToolsForRole(role: string): string[] {
    return this.config.policies.roleTools[role] ?? [];
  }

  effectiveTools(role: string, manifest: ScenarioManifest, executionTools: string[] | null): AfToolId[] {
    const roleDecl = manifest.roles[role];
    const scenarioTools = roleDecl?.tools ?? [];
    const serverTools = this.serverToolsForRole(role);
    const scoped = executionTools ?? scenarioTools;
    return ALL_AF_TOOLS.filter(
      (tool) => serverTools.includes(tool) && scenarioTools.includes(tool) && scoped.includes(tool),
    );
  }

  decideTool(input: {
    toolId: string;
    role: string;
    manifest: ScenarioManifest;
    executionTools: string[] | null;
    execution: ExecutionRow;
  }): ToolDecision {
    const requiresApproval =
      this.config.policies.approvalRequired.includes(input.toolId) ||
      input.manifest.approvalRequired.includes(input.toolId);
    const allowed = this.effectiveTools(input.role, input.manifest, input.executionTools).includes(input.toolId as AfToolId);
    if (!allowed) {
      return { allowed: false, reason: `tool ${input.toolId} is not permitted for role ${input.role}`, requiresApproval };
    }
    if (input.execution.status === 'ACCEPTED' || input.execution.status === 'FAILED' || input.execution.status === 'STOPPED') {
      return { allowed: false, reason: `execution is ${input.execution.status}`, requiresApproval };
    }
    return { allowed: true, requiresApproval };
  }

  /** Count-based budgets. Called inside the write transaction for the tool call. */
  assertToolBudget(tx: { db: any }, execution: ExecutionRow, limits: EffectiveLimits): void {
    const task = tx.db.prepare('SELECT status, stop_epoch FROM tasks WHERE id = ?').get(execution.task_id) as
      | { status: string; stop_epoch: number }
      | undefined;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task stopped; new actions are blocked');
    const perExecution = (
      tx.db.prepare('SELECT COUNT(*) AS n FROM tool_calls WHERE execution_id = ?').get(execution.id) as { n: number }
    ).n;
    if (perExecution >= limits.maxToolCallsPerExecution) {
      throw new AfError('BUDGET_EXCEEDED', `tool call budget exhausted for this execution (${perExecution}/${limits.maxToolCallsPerExecution})`);
    }
    const perTask = (
      tx.db.prepare('SELECT COUNT(*) AS n FROM tool_calls WHERE task_id = ?').get(execution.task_id) as { n: number }
    ).n;
    if (perTask >= limits.maxToolCallsPerTask) {
      throw new AfError('BUDGET_EXCEEDED', `tool call budget exhausted for this task (${perTask}/${limits.maxToolCallsPerTask})`);
    }
    if (execution.deadline && new Date(execution.deadline).getTime() < Date.now()) {
      throw new AfError('LIMIT_EXCEEDED', 'execution deadline exceeded');
    }
  }

  assertModelBudget(limits: EffectiveLimits, counts: { modelCalls: number; totalTokens: number }): void {
    if (counts.modelCalls >= limits.maxModelCallsPerTask) {
      throw new AfError('BUDGET_EXCEEDED', `model call budget exhausted (${counts.modelCalls}/${limits.maxModelCallsPerTask})`);
    }
    if (counts.totalTokens >= limits.maxModelTokensPerTask) {
      throw new AfError('BUDGET_EXCEEDED', `model token budget exhausted (${counts.totalTokens}/${limits.maxModelTokensPerTask})`);
    }
  }

  assertParallelCapacity(tx: { db: any }, taskId: string, limits: EffectiveLimits): void {
    const row = tx.db
      .prepare(
        `SELECT COUNT(*) AS n FROM executions
          WHERE task_id = ? AND role != 'main'
            AND (status IN ('STARTING','ACTIVE','SUBMITTED','ACCEPTED') OR cleanup_state IN ('PRESENT','RELEASING'))`,
      )
      .get(taskId) as { n: number };
    if (row.n >= limits.maxParallelChildren) {
      throw new AfError('LIMIT_EXCEEDED', `max parallel child executions reached (${row.n}/${limits.maxParallelChildren})`);
    }
  }
}
