import { AF_TOOLS, ALL_AF_TOOLS, type AfToolId, type ScenarioManifest } from '@af/contracts';
import type { AfConfig } from '../config';
import type { Db } from '../db/db';
import type { ExecutionRow } from '../core/auth';
import { AfError } from '../util/errors';

export type EffectiveLimits = AfConfig['policies']['limits'];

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

  limitsFor(_manifest: ScenarioManifest | null): EffectiveLimits {
    // Deployment concurrency applies to existing task snapshots as well.
    return this.config.policies.limits;
  }

  serverToolsForRole(role: string): string[] {
    return this.config.policies.roleTools[role] ?? [];
  }

  effectiveTools(role: string, manifest: ScenarioManifest, executionTools: string[] | null): AfToolId[] {
    const roleDecl = manifest.roles[role];
    const scenarioTools = roleDecl?.tools ?? [];
    const serverTools = this.serverToolsForRole(role);
    // Platform-level recovery is a later capability. Existing scenario
    // snapshots predate it; do not let an old snapshot strand the main agent
    // without the tool it needs to act on lifecycle reminders.
    const platformMainTools: AfToolId[] = role === 'main' ? [AF_TOOLS.recoverExecution] : [];
    const scoped = Array.from(new Set([...(executionTools ?? scenarioTools), ...platformMainTools]));
    return ALL_AF_TOOLS.filter(
      (tool) =>
        serverTools.includes(tool) &&
        (scenarioTools.includes(tool) || platformMainTools.includes(tool)) &&
        scoped.includes(tool),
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
    if (['ACCEPTED', 'FAILED', 'STOPPED', 'BLOCKED'].includes(input.execution.status)) {
      return { allowed: false, reason: `execution is ${input.execution.status}`, requiresApproval };
    }
    return { allowed: true, requiresApproval };
  }

  /** Task lifecycle gate. Usage counts never block a tool call. */
  assertToolBudget(tx: { db: any }, execution: ExecutionRow, limits: EffectiveLimits): void {
    const task = tx.db.prepare('SELECT status, stop_epoch FROM tasks WHERE id = ?').get(execution.task_id) as
      | { status: string; stop_epoch: number }
      | undefined;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task stopped; new actions are blocked');
  }

  assertModelBudget(_limits: EffectiveLimits, _counts: { modelCalls: number; totalTokens: number }): void {
    // Usage remains observable; model calls and tokens have no platform cap.
  }

  hasParallelCapacity(tx: { db: any }, taskId: string, limits: EffectiveLimits): boolean {
    const row = tx.db.prepare(
      "SELECT COUNT(*) AS n FROM executions WHERE task_id=? AND role!='main' AND cleanup_state IN ('PRESENT','RELEASING') AND status!='QUEUED'",
    ).get(taskId) as { n: number };
    return row.n < limits.maxParallelChildren;
  }

  assertParallelCapacity(tx: { db: any }, taskId: string, limits: EffectiveLimits): void {
    if (!this.hasParallelCapacity(tx, taskId, limits)) {
      throw new AfError('LIMIT_EXCEEDED', 'child execution capacity is currently full');
    }
  }
}
