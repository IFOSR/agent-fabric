import type {
  ArtifactKind,
  AuditEvent,
  FindingState,
  FindingView,
  Permission,
  PlanView,
  RequestStatus,
  ResultView,
  TaskSnapshot,
  TaskStatus,
  UsageView,
} from '@af/contracts';
import type { Db } from '../db/db';
import { scenarioSnapshotInfo } from '../scenarios/loader';
import { AfError } from '../util/errors';
import type { UsageCounts } from '../governance/usage';

export function buildTaskSnapshot(input: {
  db: Db;
  taskId: string;
  permissions: Permission[];
  usageCounts: UsageCounts;
  limits: { maxModelCalls: number; maxModelTokens: number; maxToolCallsPerExecution: number; maxParallelChildren: number };
  toolCallCount: number;
  subjectId: string;
}): TaskSnapshot {
  const { db, taskId } = input;
  const task = db.read((d) => d.prepare('SELECT * FROM tasks WHERE id = ?').get(taskId)) as any;
  if (!task) throw new AfError('NOT_FOUND', 'task not found');

  const scenarioRow = db.read((d) => d.prepare('SELECT * FROM scenario_snapshots WHERE id = ?').get(task.scenario_snapshot_id)) as any;
  const scenario = scenarioSnapshotInfo(scenarioRow);

  const planRow = db.read((d) =>
    d.prepare('SELECT * FROM plan_versions WHERE task_id = ? ORDER BY version DESC LIMIT 1').get(taskId),
  ) as any;
  let plan: PlanView | null = null;
  if (planRow) {
    const nodes = db.read((d) =>
      d.prepare('SELECT * FROM plan_nodes WHERE task_id = ? AND plan_version = ? ORDER BY rowid').all(taskId, planRow.version),
    ) as any[];
    plan = {
      taskId,
      version: planRow.version,
      nodes: nodes.map((n) => ({
        nodeId: n.node_id,
        title: n.title,
        assignee: n.assignee,
        status: n.status,
        deps: JSON.parse(n.deps ?? '[]'),
        executionId: n.execution_id,
        requirementVersion: n.requirement_version,
      })),
    };
  }

  const executionRows = db.read((d) =>
    d.prepare('SELECT * FROM executions WHERE task_id = ? ORDER BY created_at').all(taskId),
  ) as any[];
  const executions = executionRows.map((e) => {
    const toolCalls = (db.read((d) => d.prepare('SELECT COUNT(*) AS n FROM tool_calls WHERE execution_id = ?').get(e.id)) as { n: number }).n;
    const findings = (db.read((d) => d.prepare('SELECT COUNT(*) AS n FROM findings WHERE execution_id = ?').get(e.id)) as { n: number }).n;
    let progress = null;
    if (e.progress) {
      try {
        progress = JSON.parse(e.progress);
      } catch {
        progress = null;
      }
    }
    const failure = db.read((d) =>
      d
        .prepare("SELECT payload, occurred_at FROM audit_events WHERE execution_id=? AND type='execution.failed' ORDER BY seq ASC LIMIT 1")
        .get(e.id),
    ) as { payload: string; occurred_at: string } | undefined;
    let failurePayload: any = {};
    if (failure) {
      try {
        failurePayload = JSON.parse(failure.payload);
      } catch {
        failurePayload = {};
      }
    }
    const pendingResult = db.read((d) =>
      d
        .prepare("SELECT id FROM execution_results WHERE execution_id=? AND review_state='PENDING' ORDER BY version DESC LIMIT 1")
        .get(e.id),
    ) as { id: string } | undefined;
    const activity = (
      db.read((d) =>
        d
          .prepare(
            "SELECT tool_name, state, created_at, error, result FROM tool_calls WHERE execution_id=? ORDER BY created_at DESC LIMIT 30",
          )
          .all(e.id),
      ) as any[]
    ).map((t) => {
      let preview: string | null = null;
      if (t.result) {
        try {
          const parsed = JSON.parse(t.result);
          preview = String(parsed.preview ?? parsed.inline ?? '').slice(0, 240) || null;
        } catch {
          preview = String(t.result).slice(0, 240);
        }
      }
      return { toolId: t.tool_name, state: t.state, at: t.created_at, error: t.error ?? null, preview };
    });
    return {
      id: e.id,
      taskId: e.task_id,
      sessionId: e.session_id,
      planNodeId: e.plan_node_id,
      role: e.role,
      status: e.status,
      runState: e.run_state,
      cleanupState: e.cleanup_state,
      generation: e.generation,
      deadline: e.deadline,
      progress,
      createdAt: e.created_at,
      updatedAt: e.updated_at,
      predecessorExecutionId: e.predecessor_execution_id,
      toolCalls: Number(toolCalls),
      findings: Number(findings),
      error: failure && ['FAILED','UNKNOWN','STOPPED'].includes(e.status) ? failurePayload.reason ?? failurePayload.error ?? '执行失败' : null,
      pendingResultId: pendingResult?.id ?? null,
      activity,
    };
  });

  const roleByExecution = new Map(executionRows.map((e) => [e.id, e.role]));

  const messageRows = db.read((d) =>
    d.prepare('SELECT * FROM messages WHERE task_id = ? ORDER BY created_at DESC LIMIT 300').all(taskId),
  ) as any[];
  const messages = messageRows
    .reverse()
    .map((m) => ({
      id: m.id,
      sender: m.sender as any,
      role: m.role,
      content: m.content,
      createdAt: m.created_at,
      executionId: m.execution_id,
    }));

  const requestRows = db.read((d) =>
    d.prepare('SELECT * FROM human_requests WHERE task_id = ? ORDER BY created_at DESC LIMIT 100').all(taskId),
  ) as any[];
  const requests = requestRows.map((r) => ({
    id: r.id,
    taskId: r.task_id,
    executionId: r.execution_id,
    role: roleByExecution.get(r.execution_id) ?? null,
    generation: r.generation,
    kind: r.kind,
    status: r.status as RequestStatus,
    title: r.title,
    body: r.body,
    options: JSON.parse(r.options ?? '[]'),
    actionId: r.action_id,
    actionHash: r.action_hash,
    isCheckpoint: Boolean(JSON.parse(r.meta ?? '{}').checkpointId),
    checkpointId: JSON.parse(r.meta ?? '{}').checkpointId ?? null,
    expiresAt: r.expires_at,
    createdAt: r.created_at,
    answeredAt: r.answered_at,
    answeredBy: r.answered_by,
    answer: r.answer ? JSON.parse(r.answer) : null,
  }));

  const artifactRows = db.read((d) =>
    d.prepare('SELECT * FROM artifacts WHERE task_id = ? ORDER BY created_at').all(taskId),
  ) as any[];
  const artifacts = artifactRows.map((a) => {
    const versions = db.read((d) =>
      d.prepare('SELECT * FROM artifact_versions WHERE artifact_id = ? ORDER BY version').all(a.id),
    ) as any[];
    return {
      id: a.id,
      kind: a.kind as ArtifactKind,
      name: a.name,
      currentVersion: a.current_version,
      versions: versions.map((v) => ({
        id: v.id,
        artifactId: v.artifact_id,
        version: v.version,
        kind: v.kind as ArtifactKind,
        name: v.name,
        digest: v.blob_digest,
        mime: v.mime,
        size: v.size,
        createdAt: v.created_at,
        createdByExecutionId: v.created_by_execution_id,
        createdByRole: v.created_by_execution_id ? roleByExecution.get(v.created_by_execution_id) ?? null : null,
        meta: JSON.parse(v.meta ?? '{}'),
      })),
    };
  });

  const findingRows = db.read((d) =>
    d.prepare('SELECT * FROM findings WHERE task_id = ? ORDER BY created_at').all(taskId),
  ) as any[];
  const findings: FindingView[] = findingRows.map((f) => {
    const ids: string[] = JSON.parse(f.evidence_refs ?? '[]');
    const evidence = ids
      .map((id) => {
        const ev = db.read((d) => d.prepare('SELECT * FROM evidence WHERE id = ?').get(id)) as any;
        if (!ev) return null;
        const material = db.read((d) =>
          d.prepare('SELECT name FROM artifact_versions WHERE id = ?').get(ev.material_version_id),
        ) as { name: string } | undefined;
        return {
          id: ev.id,
          materialVersionId: ev.material_version_id,
          materialName: material?.name ?? '(unknown)',
          locator: JSON.parse(ev.locator),
          quote: ev.quote,
          digest: ev.digest,
        };
      })
      .filter(Boolean) as any[];
    return {
      id: f.id,
      taskId: f.task_id,
      executionId: f.execution_id,
      key: f.key,
      title: f.title,
      statement: f.statement,
      state: f.state as FindingState,
      evidenceRefs: ids,
      resultId: f.result_id ?? null,
      createdAt: f.created_at,
      role: roleByExecution.get(f.execution_id) ?? null,
      evidence,
    };
  });

  const resultRows = db.read((d) =>
    d.prepare('SELECT * FROM execution_results WHERE task_id = ? ORDER BY created_at').all(taskId),
  ) as any[];
  const results: ResultView[] = resultRows.map((r) => ({
    id: r.id,
    executionId: r.execution_id,
    version: r.version,
    requirementVersion: r.requirement_version,
    summary: r.summary,
    findings: JSON.parse(r.findings ?? '[]'),
    artifactRefs: JSON.parse(r.artifact_refs ?? '[]'),
    evidenceRefs: JSON.parse(r.evidence_refs ?? '[]'),
    unresolved: JSON.parse(r.unresolved ?? '[]'),
    reviewState: r.review_state,
    createdAt: r.created_at,
    role: roleByExecution.get(r.execution_id) ?? null,
  }));

  const auditRows = db.read((d) =>
    d.prepare('SELECT * FROM audit_events WHERE task_id = ? ORDER BY seq DESC LIMIT 300').all(taskId),
  ) as any[];
  const audit: AuditEvent[] = auditRows.reverse().map((e) => ({
    recordId: e.record_id,
    taskId: e.task_id,
    seq: e.seq,
    executionId: e.execution_id,
    actor: { type: e.actor_type, id: e.actor_id, role: e.actor_role ?? undefined },
    type: e.type,
    occurredAt: e.occurred_at,
    causationId: e.causation_id,
    payload: JSON.parse(e.payload ?? '{}'),
    payloadRef: e.payload_ref,
  }));

  const usage: UsageView = {
    modelCalls: input.usageCounts.modelCalls,
    inputTokens: input.usageCounts.inputTokens,
    outputTokens: input.usageCounts.outputTokens,
    cost: input.usageCounts.cost,
    toolCalls: input.toolCallCount,
    limits: input.limits,
  };

  return {
    task: {
      id: task.id,
      title: task.title,
      goal: task.goal,
      ownerId: task.owner_id,
      status: task.status as TaskStatus,
      scenarioId: task.scenario_id,
      requirementVersion: task.requirement_version,
      contextVersion: task.context_version,
      planVersion: task.plan_version,
      stopEpoch: task.stop_epoch,
      createdAt: task.created_at,
      updatedAt: task.updated_at,
    },
    scenario: {
      id: scenario.scenarioId,
      version: scenario.version,
      digest: scenario.digest,
      roles: Object.keys(scenario.manifest.roles),
    },
    plan,
    executions,
    messages,
    requests,
    artifacts,
    findings,
    results,
    usage,
    audit,
    cursor: task.event_seq,
    access: { subjectId: input.subjectId, permissions: input.permissions },
  };
}
