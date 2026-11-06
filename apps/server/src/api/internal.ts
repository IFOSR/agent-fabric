import type { FastifyInstance } from 'fastify';
import { fromPiToolName } from '@af/contracts';
import type { Services } from '../services';
import { AfError, toErrorMessage } from '../util/errors';
import { newId, nowIso, sha256, clampText } from '../util/ids';
import { scenarioSnapshotInfo } from '../scenarios/loader';
import type { ExecutionRow } from '../core/auth';

const MAX_INLINE_RESULT = 32 * 1024;

interface StoredResult {
  inline?: string;
  ref?: string;
  bytes: number;
  preview: string;
}

export function registerInternalRoutes(app: FastifyInstance, services: Services): void {
  const { auth, db, policy, tools, coordinator, human, blobs } = services;

  app.setErrorHandler((error, req, reply) => {
    if (error instanceof AfError) {
      reply.code(error.status).send({ ok: false, code: error.code, message: error.message, details: error.details ?? null });
      return;
    }
    process.stderr.write(`${JSON.stringify({ level: 'error', msg: 'internal.request.failed', url: req.url, error: (error as any)?.message, stack: (error as any)?.stack })}\n`);
    reply.code(500).send({ ok: false, code: 'INTERNAL', message: toErrorMessage(error) });
  });

  app.post('/internal/credentials/renew', async (req) => {
    const { identity } = auth.authenticateExecution(req);
    return { ok: true, result: { token: auth.issueExecutionToken(identity), ttlSeconds: services.config.auth.executionTokenTtlSeconds } };
  });

  app.get('/internal/health', async () => ({ ok: true }));

  app.post('/internal/tools/:toolName', async (req) => {
    const { identity, execution } = auth.authenticateExecution(req);
    const rawName = (req.params as any).toolName as string;
    const toolId = rawName.includes('.') ? rawName : fromPiToolName(rawName);
    if (!toolId) throw new AfError('INVALID_INPUT', `not an AF tool: ${rawName}`);
    const body = (req.body ?? {}) as { toolCallId?: string; args?: unknown; commandId?: string };
    if (!body.toolCallId) throw new AfError('INVALID_INPUT', 'toolCallId is required');
    const validated = tools.validate(toolId, body.args);

    const scenarioRow = db.read((d) => d.prepare('SELECT * FROM scenario_snapshots WHERE id=?').get(executionScenario(db, execution))) as any;
    const manifest = scenarioSnapshotInfo(scenarioRow).manifest;
    const executionTools = parseJson<string[] | null>(execution.allowed_tools, null);
    const decision = policy.decideTool({ toolId, role: execution.role, manifest, executionTools, execution });
    if (!decision.allowed) {
      await db.write(execution.task_id, 'tool.denied', (tx) => {
        tx.audit({
          type: 'tool.denied',
          executionId: execution.id,
          actor: { type: 'agent', id: execution.id, role: execution.role },
          payload: { toolId, reason: decision.reason, toolCallId: body.toolCallId },
        });
      });
      throw new AfError('TOOL_DENIED', decision.reason ?? 'tool denied by policy');
    }

    const existing = db.read((d) =>
      d.prepare('SELECT * FROM tool_calls WHERE execution_id=? AND pi_tool_call_id=?').get(execution.id, body.toolCallId),
    ) as any;
    if (existing?.state === 'COMPLETED') {
      return { ok: true, toolCallId: body.toolCallId, result: loadStoredResult(blobs, existing.result), replayed: true };
    }
    if (existing?.state === 'RUNNING') {
      throw new AfError('STATE_CONFLICT', 'the same tool call is already running');
    }

    const limits = coordinator.limitsFor(execution.task_id);
    const argsJson = JSON.stringify(validated.args ?? {});
    const argsRef = argsJson.length > MAX_INLINE_RESULT ? blobs.putText(argsJson).digest : null;
    const callRowId = newId('tc');
    try {
      await db.write(execution.task_id, 'tool.start', (tx) => {
        const fresh = tx.db.prepare('SELECT id FROM executions WHERE id=?').get(execution.id) as { id: string } | undefined;
        if (!fresh) throw new AfError('NOT_FOUND', 'execution not found');
        policy.assertToolBudget(tx, execution, limits);
        tx.db
          .prepare(
            `INSERT INTO tool_calls
              (id, task_id, execution_id, pi_tool_call_id, tool_name, args_hash, args, policy_version, approval_id, state, result, error, created_at, completed_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'RUNNING', NULL, NULL, ?, NULL)`,
          )
          .run(
            callRowId,
            execution.task_id,
            execution.id,
            body.toolCallId,
            toolId,
            sha256(argsJson),
            argsRef ? JSON.stringify({ ref: argsRef }) : argsJson,
            scenarioRow.digest,
            null,
            nowIso(),
          );
        tx.audit({
          type: 'tool.started',
          executionId: execution.id,
          actor: { type: 'agent', id: execution.id, role: execution.role },
          payload: {
            toolCallId: body.toolCallId,
            toolId,
            argsHash: sha256(argsJson),
            argsRef,
            argsPreview: clampText(argsJson, 500),
            commandId: body.commandId ?? null,
          },
        });
      });
    } catch (err) {
      // A blocked authorization is a governance event, not a silent failure.
      await db.write(execution.task_id, 'tool.blocked', (tx) => {
        tx.audit({
          type: 'policy.denied',
          executionId: execution.id,
          actor: { type: 'af', id: 'af-core' },
          payload: {
            toolCallId: body.toolCallId,
            toolId,
            code: (err as any)?.code ?? 'STATE_CONFLICT',
            reason: toErrorMessage(err),
          },
        });
        tx.audit({
          type: 'tool.failed',
          executionId: execution.id,
          actor: { type: 'af', id: 'af-core' },
          payload: { toolCallId: body.toolCallId, toolId, code: (err as any)?.code ?? 'STATE_CONFLICT', error: toErrorMessage(err) },
        });
      });
      throw err;
    }

    try {
      const result = await tools.invoke(execution, toolId, validated.args);
      const stored = persistResult(blobs, result);
      await db.write(execution.task_id, 'tool.complete', (tx) => {
        tx.db
          .prepare("UPDATE tool_calls SET state='COMPLETED', result=?, completed_at=? WHERE id=?")
          .run(JSON.stringify(stored), nowIso(), callRowId);
        tx.audit({
          type: 'tool.completed',
          executionId: execution.id,
          actor: { type: 'agent', id: execution.id, role: execution.role },
          payload: {
            toolCallId: body.toolCallId,
            toolId,
            resultRef: stored.ref ?? null,
            bytes: stored.bytes,
            preview: stored.preview,
          },
        });
      });
      return { ok: true, toolCallId: body.toolCallId, result };
    } catch (err) {
      await db.write(execution.task_id, 'tool.failed', (tx) => {
        tx.db
          .prepare("UPDATE tool_calls SET state='FAILED', error=?, completed_at=? WHERE id=?")
          .run(toErrorMessage(err), nowIso(), callRowId);
        tx.audit({
          type: 'tool.failed',
          executionId: execution.id,
          actor: { type: 'agent', id: execution.id, role: execution.role },
          payload: { toolCallId: body.toolCallId, toolId, error: toErrorMessage(err), code: (err as any)?.code ?? null },
        });
      });
      throw err;
    }
  });

  /** Two-phase controlled action: prepare (tool call) then commit after approval. */
  app.post('/internal/tools/:toolName/commit', async (req) => {
    const { execution } = auth.authenticateExecution(req);
    const rawName = (req.params as any).toolName as string;
    const toolId = rawName.includes('.') ? rawName : fromPiToolName(rawName);
    if (toolId !== 'af.archive_report') throw new AfError('INVALID_INPUT', 'only af.archive_report supports commit');
    const body = (req.body ?? {}) as { actionId?: string; requestId?: string; toolCallId?: string };
    if (!body.actionId || !body.requestId) throw new AfError('INVALID_INPUT', 'actionId and requestId are required');
    const result = await coordinator.commitArchive(execution, { actionId: body.actionId, requestId: body.requestId });
    return { ok: true, toolCallId: body.toolCallId, result };
  });

  app.post('/internal/dialogs/:requestId/ack', async (req) => {
    const { execution } = auth.authenticateExecution(req);
    const requestId = (req.params as any).requestId;
    const body = (req.body ?? {}) as { toolCallId?: string; value?: unknown };
    const row = await human.acknowledge({ taskId: execution.task_id, requestId, executionId: execution.id });
    return {
      ok: true,
      requestId,
      status: row.status,
      answer: row.answer ? JSON.parse(row.answer) : null,
      toolCallId: body.toolCallId ?? null,
    };
  });

  app.post('/internal/context/:deliveryId/ack', async (req) => {
    const { execution } = auth.authenticateExecution(req);
    const deliveryId = (req.params as any).deliveryId;
    const body = (req.body ?? {}) as { digest?: string; modelCallId?: string };
    const delivery = db.read((d) => d.prepare('SELECT * FROM deliveries WHERE id=?').get(deliveryId)) as any;
    if (!delivery || delivery.task_id !== execution.task_id) throw new AfError('NOT_FOUND', 'delivery not found');
    await db.write(execution.task_id, 'context.ack', (tx) => {
      tx.db.prepare("UPDATE deliveries SET state='APPLIED', updated_at=? WHERE id=?").run(nowIso(), deliveryId);
      tx.audit({
        type: 'context.acknowledged',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: execution.role },
        payload: { deliveryId, digest: body.digest ?? null, modelCallId: body.modelCallId ?? null },
      });
    });
    return { ok: true };
  });
}

function executionScenario(db: Services['db'], execution: ExecutionRow): string {
  const task = db.read((d) => d.prepare('SELECT scenario_snapshot_id FROM tasks WHERE id=?').get(execution.task_id)) as {
    scenario_snapshot_id: string;
  };
  return task.scenario_snapshot_id;
}

function persistResult(blobs: Services['blobs'], result: unknown): StoredResult {
  const serialized = JSON.stringify(result ?? null);
  const bytes = Buffer.byteLength(serialized, 'utf8');
  if (bytes > MAX_INLINE_RESULT) {
    const blob = blobs.putText(serialized);
    return { ref: blob.digest, bytes, preview: clampText(serialized, 400) };
  }
  return { inline: serialized, bytes, preview: clampText(serialized, 400) };
}

function loadStoredResult(blobs: Services['blobs'], stored: string | null): unknown {
  if (!stored) return null;
  const parsed = JSON.parse(stored) as StoredResult;
  if (parsed.ref) return JSON.parse(blobs.readText(parsed.ref));
  return parsed.inline !== undefined ? JSON.parse(parsed.inline) : null;
}

function parseJson<T>(text: string | null, fallback: T): T {
  if (!text) return fallback;
  try {
    return JSON.parse(text) as T;
  } catch {
    return fallback;
  }
}
