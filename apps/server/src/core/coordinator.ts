import fs from 'node:fs';
import path from 'node:path';
import {
  MAIN_ROLE,
  type AnswerRequestInput,
  type CreateTaskInput,
  type FindingInput,
  type Permission,
  type PlanNodeView,
  type ReportRenderInput,
  type SubmitResultInput,
  type TaskSnapshot,
  type TaskStatus,
} from '@af/contracts';
import type { Services } from '../services';
import type { ExecutionRow } from './auth';
import { AF_SYSTEM_ACTOR, type Tx } from '../db/db';
import type { DeliveryKind } from './delivery';
import { enqueueDelivery } from './delivery';
import type { DialogRequest, LaunchSpec, RuntimeHost } from './ports';
import type { HumanRequestRow } from './human';
import { newId, nowIso, sha256, canonicalJson, clampText } from '../util/ids';
import { AfError, toErrorMessage } from '../util/errors';
import { idempotent } from './idempotency';
import { buildTaskSnapshot } from './snapshot';
import { renderReport, type RenderFinding } from './report';
import { scenarioSnapshotInfo } from '../scenarios/loader';
import { buildSystemPrompt } from '../pi/prompts';
import { piToolName } from '@af/contracts';
import { log } from '../util/log';

export interface UserContext {
  id: string;
  name: string;
  permissions: string[];
}

export class Coordinator implements RuntimeHost {

  constructor(private readonly services: Services) {}

  /* ================================================================== *
   * Task lifecycle
   * ================================================================== */

  async createTask(user: UserContext, input: CreateTaskInput, idempotencyKey?: string): Promise<TaskSnapshot> {
    if (!user.permissions.includes('task:create')) {
      throw new AfError('FORBIDDEN', 'missing project permission: task:create');
    }
    const { db, scenarios, taskFs, policy } = this.services;
    const bundle = scenarios.get();
    const manifest = bundle.manifest;
    const taskId = newId('task');
    const mainRole = manifest.roles[MAIN_ROLE];
    if (!mainRole) throw new AfError('INTEGRITY', 'scenario has no main role');
    const mainTools = policy.effectiveTools(MAIN_ROLE, manifest, null);

    taskFs.prepareTaskDirs(taskId);
    const snapshot = scenarios.materialize(taskId, taskFs.taskDir(taskId));
    const policyDigest = sha256(
      canonicalJson({
        roleTools: this.services.config.policies.roleTools,
        approvalRequired: this.services.config.policies.approvalRequired,
        limits: this.services.config.policies.limits,
        grantCreatorPermissions: this.services.config.policies.grantCreatorPermissions,
        defaultTaskAccess: this.services.config.policies.defaultTaskAccess,
      }),
    );
    const policySnapshotId = `pol_${policyDigest.slice(0, 16)}`;
    const sessionId = newId('sess');
    const executionId = newId('exec');
    const modelProfile = this.services.settings.modelProfileForNewTask(manifest.modelProfile);
    const now = nowIso();

    const created = await db.write(taskId, 'task.create', (tx) => {
      const outcome = idempotent(tx, `create-task:${user.id}`, idempotencyKey, input, () => {
        tx.db
          .prepare(
            `INSERT OR IGNORE INTO scenario_snapshots (id, scenario_id, version, digest, manifest, root_rel_dir, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)`,
          )
          .run(snapshot.snapshotId, bundle.id, bundle.version, bundle.digest, JSON.stringify(bundle.manifest), snapshot.relDir, now);
        tx.db
          .prepare('INSERT OR IGNORE INTO policy_snapshots (id, digest, config, created_at) VALUES (?, ?, ?, ?)')
          .run(policySnapshotId, policyDigest, JSON.stringify(this.services.config.policies), now);
        tx.db
          .prepare(
            `INSERT INTO tasks (id, title, goal, owner_id, status, scenario_id, scenario_snapshot_id, policy_snapshot_id,
               requirement_version, context_version, plan_version, event_seq, stop_epoch, model_profile, created_at, updated_at)
             VALUES (?, ?, ?, ?, 'CREATED', ?, ?, ?, 1, 0, 0, 0, 0, ?, ?, ?)`,
          )
          .run(taskId, input.title, input.goal, user.id, bundle.id, snapshot.snapshotId, policySnapshotId, modelProfile, now, now);
        tx.db
          .prepare('INSERT INTO agent_sessions (id, task_id, role, pi_session_id, session_rel_dir, execution_id, created_at) VALUES (?, ?, ?, NULL, ?, ?, ?)')
          .run(sessionId, taskId, MAIN_ROLE, path.join('sessions', sessionId), executionId, now);
        tx.db
          .prepare(
            `INSERT INTO executions (id, task_id, session_id, plan_node_id, role, status, run_state, cleanup_state, container_id,
               generation, context_snapshot_id, deadline, predecessor_execution_id, parent_execution_id, progress, allowed_tools, material_refs, created_at, updated_at)
             VALUES (?, ?, ?, NULL, ?, 'CREATED', 'IDLE', 'PRESENT', NULL, 1, NULL, NULL, NULL, NULL, NULL, ?, ?, ?, ?)`,
          )
          .run(executionId, taskId, sessionId, MAIN_ROLE, JSON.stringify(mainTools), JSON.stringify('all'), now, now);

        const grant = new Set<Permission>(this.services.config.policies.grantCreatorPermissions);
        for (const permission of grant) {
          tx.db.prepare('INSERT INTO task_access (task_id, subject_id, permission) VALUES (?, ?, ?)').run(taskId, user.id, permission);
        }
        for (const entry of this.services.config.policies.defaultTaskAccess) {
          for (const permission of entry.permissions) {
            tx.db
              .prepare('INSERT OR IGNORE INTO task_access (task_id, subject_id, permission) VALUES (?, ?, ?)')
              .run(taskId, entry.subjectId, permission);
          }
        }
        tx.audit({
          type: 'task.created',
          actor: { type: 'user', id: user.id },
          payload: {
            title: input.title,
            goal: input.goal,
            scenarioId: bundle.id,
            scenarioVersion: bundle.version,
            scenarioDigest: bundle.digest,
            scenarioSnapshotId: snapshot.snapshotId,
            policySnapshotId,
          },
        });
        tx.audit({
          type: 'execution.created',
          executionId,
          actor: { type: 'af', id: 'af-core' },
          payload: { role: MAIN_ROLE, generation: 1, allowedTools: mainTools },
        });
        tx.audit({
          type: 'permission.granted',
          actor: { type: 'af', id: 'af-core' },
          payload: { subjectId: user.id, permissions: Array.from(grant) },
        });
        return { taskId, executionId, sessionId };
      });
      return outcome;
    });

    if (!created.result.replayed) {
      const prepared = this.services.context.prepareBrief({
        taskId,
        executionId,
        goal: input.goal,
        requirementVersion: 1,
        materialVersionIds: 'all',
        expectedOutput: '按场景模板完成信贷调查报告，结论必须带来源；缺失信息必须列出。',
        acceptance: ['关键数字有材料定位', '列出冲突与缺失信息', '按报告模板输出并等待人工复核'],
        allowedTools: mainTools,
      });
      await db.write(taskId, 'main.brief', (tx) => {
        const ctxId = this.services.context.recordSnapshot(tx, { taskId, executionId, prepared });
        tx.db.prepare('UPDATE executions SET context_snapshot_id = ? WHERE id = ?').run(ctxId, executionId);
      });
      const checkpoint = manifest.checkpoints?.[0];
      if (checkpoint) {
        const limits = policy.limitsFor(manifest);
        await db.write(taskId, 'checkpoint.create', (tx) => {
          this.services.human.create(tx, {
            taskId,
            executionId,
            generation: 1,
            kind: 'question',
            title: checkpoint.title,
            body: checkpoint.question,
            options: checkpoint.options,
            ttlSeconds: Math.max(limits.requestTimeoutSeconds, 1800),
            meta: { checkpointId: checkpoint.id, factKey: checkpoint.factKey, required: checkpoint.required },
          });
        });
        // The main process starts only after the required scope checkpoint is
        // answered. This keeps the card a real gate rather than a decorative one.
      } else {
        void this.startExecutionSupervised(executionId);
      }
    }

    return this.getSnapshot(user, taskId);
  }

  private async startExecutionSupervised(executionId: string, initialPrompt?: string): Promise<void> {
    const execution = this.loadExecution(executionId);
    const { db, runtime } = this.services;
    try {
      await db.write(execution.task_id, 'execution.starting', (tx) => {
        tx.db
          .prepare("UPDATE executions SET status='ACTIVE', updated_at=? WHERE id=? AND status IN ('CREATED','STARTING')")
          .run(nowIso(), executionId);
      });
      await runtime.startExecution(executionId, initialPrompt);
      await db.write(execution.task_id, 'execution.started', (tx) => {
        tx.audit({
          type: 'execution.started',
          executionId,
          actor: { type: 'af', id: 'af-core' },
          payload: { role: execution.role },
        });
      });
    } catch (err) {
      log.error('execution.start.failed', { executionId, error: toErrorMessage(err) });
      const taskExec = this.loadExecution(executionId);
      await db.write(taskExec.task_id, 'execution.start-failed', (tx) => {
        tx.db
          .prepare("UPDATE executions SET status='FAILED', cleanup_state='RELEASED', updated_at=? WHERE id=?")
          .run(nowIso(), executionId);
        tx.audit({
          type: 'execution.failed',
          executionId,
          actor: { type: 'runtime', id: 'pi-runtime' },
          payload: { reason: 'failed to start', error: toErrorMessage(err) },
        });
      });
      await runtime.releaseExecution(executionId, 'start failed');
      if (execution.role === MAIN_ROLE) {
        await db.write(taskExec.task_id, 'task.needs-attention', (tx) => {
          tx.db.prepare("UPDATE tasks SET status='NEEDS_ATTENTION', updated_at=? WHERE id=?").run(nowIso(), taskExec.task_id);
          tx.audit({
            type: 'task.needs_attention',
            actor: { type: 'af', id: 'af-core' },
            payload: { reason: 'main execution failed to start', executionId },
          });
        });
      } else {
        await this.notifyMain(taskExec.task_id, 'anomaly', { message: `子执行启动失败：${toErrorMessage(err)}`, executionId });
      }
    }
  }

  async addUserMessage(user: UserContext, taskId: string, content: string, clientMessageId?: string): Promise<{ messageId: string; cursor: number }> {
    this.requirePermission(user, taskId, 'operate');
    if (!content.trim()) throw new AfError('INVALID_INPUT', 'message content is empty');
    const mainExecution = await this.ensureMainExecution(taskId);
    const session = this.loadSession(mainExecution.session_id);
    const { db } = this.services;

    const { result } = await db.write(taskId, 'message.user', (tx) => {
      const outcome = idempotent(tx, `user-message:${user.id}`, clientMessageId, { content }, () => {
        const messageId = newId('msg');
        tx.db
          .prepare(
            `INSERT INTO messages (id, task_id, session_id, execution_id, sender, role, content, client_message_id, created_at)
             VALUES (?, ?, ?, ?, 'user', 'user', ?, ?, ?)`,
          )
          .run(messageId, taskId, session.id, mainExecution.id, content, clientMessageId ?? null, nowIso());
        tx.db
          .prepare("UPDATE tasks SET status = CASE WHEN status='CREATED' THEN 'ACTIVE' ELSE status END, updated_at=? WHERE id=?")
          .run(nowIso(), taskId);
        enqueueDelivery(tx, {
          taskId,
          executionId: mainExecution.id,
          kind: 'user_message',
          payload: { messageId, content },
          dedupeKey: `msg:${messageId}`,
        });
        tx.audit({
          type: 'message.user',
          executionId: mainExecution.id,
          actor: { type: 'user', id: user.id },
          payload: { messageId, chars: content.length, clientMessageId: clientMessageId ?? null },
        });
        return { messageId };
      });
      return outcome.value;
    });
    this.services.dispatcher.trigger();
    const task = this.loadTask(taskId);
    return { messageId: result.messageId, cursor: task.event_seq };
  }

  /**
   * Ensure the logical main session has a live Pi process. A dead main process
   * produces a new Execution that reuses the session file and explicitly links
   * the predecessor; old records are preserved.
   */
  private async ensureMainExecution(taskId: string): Promise<ExecutionRow> {
    const task = this.loadTask(taskId);
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task is stopped');
    // After delivery the main session stays available for evidence questions;
    // new report work should start from a new task.
    const main = this.latestMainExecution(taskId);
    if (!main) throw new AfError('STATE_CONFLICT', 'task has no main execution');
    if (this.services.runtime.isAlive(main.id) || (main.status === 'ACTIVE' && main.cleanup_state === 'PRESENT')) {
      // A live handle or an execution the runtime is about to adopt.
      if (this.services.runtime.isAlive(main.id)) return main;
    }
    const recoverable = ['CREATED', 'STARTING', 'ACTIVE', 'FAILED', 'UNKNOWN', 'STOPPED'].includes(main.status);
    if (!recoverable) throw new AfError('STATE_CONFLICT', `main execution is ${main.status}`);
    return this.recoverMain(taskId, main, 'automatic recovery before new user message');
  }

  private async recoverMain(taskId: string, previous: ExecutionRow | null, reason: string): Promise<ExecutionRow> {
    const { db, policy, context } = this.services;
    const task = this.loadTask(taskId);
    const manifest = this.scenarioFor(taskId).manifest;
    const tools = policy.effectiveTools(MAIN_ROLE, manifest, null);
    const executionId = newId('exec');
    const generation = (previous?.generation ?? 0) + 1;
    const sessionId = previous?.session_id ?? newId('sess');
    const now = nowIso();
    await db.write(taskId, 'execution.recover', (tx) => {
      if (previous && ['ACTIVE', 'STARTING', 'CREATED'].includes(previous.status)) {
        tx.db.prepare("UPDATE executions SET status='UNKNOWN', cleanup_state='RELEASED', updated_at=? WHERE id=? AND status IN ('ACTIVE','STARTING','CREATED')").run(now, previous.id);
        tx.audit({
          type: 'execution.unknown',
          executionId: previous.id,
          actor: { type: 'af', id: 'af-core' },
          payload: { reason },
        });
      }
      if (!previous) {
        tx.db
          .prepare('INSERT INTO agent_sessions (id, task_id, role, pi_session_id, session_rel_dir, execution_id, created_at) VALUES (?, ?, ?, NULL, ?, ?, ?)')
          .run(sessionId, taskId, MAIN_ROLE, path.join('sessions', sessionId), executionId, now);
      }
      tx.db
        .prepare(
          `INSERT INTO executions (id, task_id, session_id, plan_node_id, role, status, run_state, cleanup_state, container_id,
             generation, context_snapshot_id, deadline, predecessor_execution_id, parent_execution_id, progress, allowed_tools, material_refs, created_at, updated_at)
           VALUES (?, ?, ?, NULL, ?, 'CREATED', 'IDLE', 'PRESENT', NULL, ?, NULL, NULL, ?, NULL, NULL, ?, ?, ?, ?)`,
        )
        .run(executionId, taskId, sessionId, MAIN_ROLE, generation, previous?.id ?? null, JSON.stringify(tools), JSON.stringify('all'), now, now);
      tx.db.prepare("UPDATE tasks SET status='ACTIVE', updated_at=? WHERE id=? AND status='NEEDS_ATTENTION'").run(now, taskId);
      tx.audit({
        type: 'execution.created',
        executionId,
        actor: { type: 'af', id: 'af-core' },
        payload: { role: MAIN_ROLE, generation, predecessorExecutionId: previous?.id ?? null, reason },
      });
      tx.audit({
        type: 'task.recovered',
        executionId,
        actor: { type: 'af', id: 'af-core' },
        payload: { reason, predecessorExecutionId: previous?.id ?? null },
      });
    });
    const prepared = context.prepareBrief({
      taskId,
      executionId,
      goal: task.goal,
      requirementVersion: task.requirement_version,
      materialVersionIds: 'all',
      expectedOutput: '继续完成当前任务；先读取共享事实与已验收结果，避免重复劳动。',
      acceptance: ['关键结论有来源', '明确列出未解决事项'],
      allowedTools: tools,
      unresolved: [`主执行已恢复：${reason}`],
    });
    await db.write(taskId, 'main.brief.recover', (tx) => {
      const ctxId = context.recordSnapshot(tx, { taskId, executionId, prepared });
      tx.db.prepare('UPDATE executions SET context_snapshot_id=? WHERE id=?').run(ctxId, executionId);
    });
    void this.startExecutionSupervised(executionId, `${prepared.markdown}\n\n恢复说明：${reason}\n请继续处理用户未完成的任务。`);
    await this.syncReviewingIfReport(taskId);
    return this.loadExecution(executionId);
  }

  async recoverTask(user: UserContext, taskId: string): Promise<TaskSnapshot> {
    this.requirePermission(user, taskId, 'operate');
    const task = this.loadTask(taskId);
    if (task.status === 'STOPPED') throw new AfError('STATE_CONFLICT', 'stopped tasks cannot be recovered');
    const previous = this.latestMainExecution(taskId);
    await this.recoverMain(taskId, previous, `authorized recovery by ${user.id}`);
    return this.getSnapshot(user, taskId);
  }

  async stopTask(user: UserContext, taskId: string): Promise<{ status: TaskStatus; stoppedExecutions: string[] }> {
    this.requirePermission(user, taskId, 'stop');
    const { db, runtime, human } = this.services;
    const task = this.loadTask(taskId);
    if (task.status === 'STOPPED') return { status: 'STOPPED', stoppedExecutions: [] };
    if (task.status === 'DELIVERED') throw new AfError('STATE_CONFLICT', 'delivered tasks cannot be stopped');

    const executions = this.activeExecutions(taskId);
    await db.write(taskId, 'task.stop', (tx) => {
      tx.db
        .prepare("UPDATE tasks SET status='STOPPING', stop_epoch = stop_epoch + 1, updated_at=? WHERE id=? AND status NOT IN ('STOPPED','STOPPING')")
        .run(nowIso(), taskId);
      tx.db
        .prepare("UPDATE deliveries SET state='FAILED', last_error='task stopped', updated_at=? WHERE task_id=? AND state IN ('PENDING','SENDING')")
        .run(nowIso(), taskId);
      const inFlight = tx.db
        .prepare("UPDATE tool_calls SET state='UNKNOWN', error='task stopped while the call was in flight', completed_at=? WHERE task_id=? AND state='RUNNING'")
        .run(nowIso(), taskId);
      if (inFlight.changes > 0) {
        tx.audit({
          type: 'action.unknown',
          actor: { type: 'user', id: user.id },
          payload: { reason: 'task stopped with in-flight tool calls', toolCalls: inFlight.changes },
        });
      }
      for (const execution of executions) {
        tx.db
          .prepare("UPDATE human_requests SET status='CANCELLED', delivery_state='FAILED' WHERE execution_id=? AND status='PENDING'")
          .run(execution.id);
      }
      tx.audit({
        type: 'task.stopped',
        actor: { type: 'user', id: user.id },
        payload: { stopEpoch: task.stop_epoch + 1, executions: executions.map((e) => e.id) },
      });
    });

    for (const execution of executions) {
      await human.cancelForExecution({ taskId, executionId: execution.id, reason: 'task stopped' });
      for (const request of human.pendingForExecution(execution.id)) {
        if (request.pi_dialog_id) await runtime.respondDialog(execution.id, request.pi_dialog_id, { cancelled: true });
      }
      await runtime.releaseExecution(execution.id, 'task stopped');
      await db.write(taskId, 'execution.stopped', (tx) => {
        tx.db
          .prepare("UPDATE executions SET status='STOPPED', cleanup_state='RELEASED', updated_at=? WHERE id=? AND status NOT IN ('ACCEPTED','FAILED')")
          .run(nowIso(), execution.id);
        tx.audit({
          type: 'execution.stopped',
          executionId: execution.id,
          actor: { type: 'user', id: user.id },
          payload: { reason: 'task stopped' },
        });
      });
    }

    const { result } = await db.write(taskId, 'task.stopped', (tx) => {
      tx.db.prepare("UPDATE tasks SET status='STOPPED', updated_at=? WHERE id=?").run(nowIso(), taskId);
      tx.audit({ type: 'task.updated', actor: { type: 'af', id: 'af-core' }, payload: { status: 'STOPPED' } });
      return 'STOPPED' as TaskStatus;
    });
    return { status: result, stoppedExecutions: executions.map((e) => e.id) };
  }

  /* ================================================================== *
   * User answers
   * ================================================================== */

  async answerRequest(input: {
    user: UserContext;
    taskId: string;
    requestId: string;
    body: AnswerRequestInput;
    permissions: Permission[];
  }): Promise<{ request: HumanRequestRow | undefined; factCommitted: boolean; replayed: boolean }> {
    const { db, human, runtime, context } = this.services;
    const request = human.get(input.requestId);
    if (!request || request.task_id !== input.taskId) throw new AfError('NOT_FOUND', 'request not found');
    const execution = this.loadExecution(request.execution_id);
    const metaEarly = safeParse<{ checkpointId?: string; factKey?: string }>(request.meta, {});
    const isCheckpoint = Boolean(metaEarly.checkpointId);
    if (!['ACTIVE', 'SUBMITTED'].includes(execution.status) && !(isCheckpoint && ['CREATED', 'STARTING'].includes(execution.status))) {
      throw new AfError('REQUEST_STALE', `原执行已结束（${execution.status}），请重新发起任务`);
    }
    if (request.status === 'PENDING' && new Date(request.expires_at).getTime() < Date.now()) {
      throw new AfError('REQUEST_STALE', 'request expired');
    }

    const outcome = await human.answer({
      taskId: input.taskId,
      requestId: input.requestId,
      userId: input.user.id,
      body: input.body,
      actorPermissions: input.permissions,
    });

    let factCommitted = false;
    if (!outcome.replayed) {
      // Deliver the answer to the exact waiting point. If the process is gone,
      // the saved answer stays as history but the card is marked stale.
      if (request.pi_dialog_id && runtime.isAlive(execution.id)) {
        const response =
          request.kind === 'approval'
            ? { confirmed: (request.answer ? JSON.parse(request.answer).decision : input.body.decision) === 'approve' }
            : { value: outcome.request.answer ? JSON.parse(outcome.request.answer).value : input.body.value };
        const delivered = await runtime.respondDialog(execution.id, request.pi_dialog_id, response);
        if (!delivered) {
          await db.write(input.taskId, 'dialog.undeliverable', (tx) => {
            tx.audit({
              type: 'request.stale',
              executionId: execution.id,
              actor: { type: 'af', id: 'af-core' },
              payload: { requestId: request.id, reason: 'execution process unavailable' },
            });
          });
        }
      }
      // If the answer arrives before the extension has emitted its dialog, the
      // answer is kept and delivered as soon as the dialog binds (see
      // onDialogRequest). This avoids losing an early user response.

      const meta = safeParse<{ factKey?: string; checkpointId?: string }>(request.meta, {});
      if (request.kind === 'question' && meta.factKey && outcome.request.answer) {
        const answer = JSON.parse(outcome.request.answer) as { value: string };
        await context.commitFact({
          taskId: input.taskId,
          executionId: null,
          actorId: input.user.id,
          key: meta.factKey,
          value: answer.value,
          sourceRefs: [request.id],
        });
        factCommitted = true;
        await this.broadcastFact(input.taskId, meta.factKey, answer.value, [request.id], execution.id);
        if (meta.checkpointId) {
          // A checkpoint is a real gate: the main process was intentionally not
          // started at task creation. Start it now, then deliver the confirmation.
          if (!this.services.runtime.isAlive(execution.id) && ['CREATED', 'STARTING', 'ACTIVE'].includes(execution.status)) {
            void this.startExecutionSupervised(execution.id);
          }
          await this.notifyMain(input.taskId, 'context_note', {
            facts: [{ key: meta.factKey, value: answer.value, sourceRefs: [request.id] }],
            note: `用户已完成「${request.title}」确认，请按该范围继续。`,
          });
        }
      }
    }

    return { request: human.get(input.requestId), factCommitted, replayed: outcome.replayed };
  }

  private async broadcastFact(taskId: string, key: string, value: string, sourceRefs: string[], excludeExecutionId: string): Promise<void> {
    const { db, runtime } = this.services;
    const targets = this.activeExecutions(taskId).filter((e) => e.id !== excludeExecutionId && runtime.isAlive(e.id));
    for (const target of targets) {
      await db.write(taskId, 'context.deliver', (tx) => {
        enqueueDelivery(tx, {
          taskId,
          executionId: target.id,
          kind: 'context_note',
          payload: { facts: [{ key, value, sourceRefs }], note: '用户已确认该口径，必须在后续分析中遵循。' },
          dedupeKey: `fact:${key}:${value}:${target.id}`,
        });
      });
    }
    this.services.dispatcher.trigger();
  }

  /* ================================================================== *
   * Plan / delegation
   * ================================================================== */

  async commitPlan(execution: ExecutionRow, input: { nodes: Array<{ nodeId: string; title: string; assignee: string; deps?: string[] }> }): Promise<{ version: number; nodes: PlanNodeView[] }> {
    this.assertRole(execution, MAIN_ROLE);
    const { db, policy } = this.services;
    const task = this.loadTask(execution.task_id);
    const manifest = this.scenarioFor(execution.task_id).manifest;
    const nodes = input.nodes ?? [];
    if (nodes.length === 0) throw new AfError('INVALID_INPUT', 'plan requires at least one node');
    const ids = new Set<string>();
    for (const node of nodes) {
      if (!node.nodeId || ids.has(node.nodeId)) throw new AfError('INVALID_INPUT', `duplicate or empty nodeId: ${node.nodeId}`);
      ids.add(node.nodeId);
      if (!manifest.roles[node.assignee] && !['user', 'af'].includes(node.assignee)) {
        throw new AfError('INVALID_INPUT', `unknown assignee ${node.assignee}`);
      }
    }
    for (const node of nodes) {
      for (const dep of node.deps ?? []) {
        if (!ids.has(dep)) throw new AfError('INVALID_INPUT', `node ${node.nodeId} depends on unknown node ${dep}`);
      }
    }
    detectCycle(nodes);

    const version = task.plan_version + 1;
    const { result } = await db.write(execution.task_id, 'plan.commit', (tx) => {
      tx.db
        .prepare("UPDATE plan_nodes SET status='CANCELLED' WHERE task_id=? AND plan_version=? AND status NOT IN ('DONE')")
        .run(execution.task_id, task.plan_version);
      tx.db
        .prepare('INSERT INTO plan_versions (id, task_id, version, digest, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?)')
        .run(newId('plan'), execution.task_id, version, sha256(canonicalJson(nodes)), execution.id, nowIso());
      for (const node of nodes) {
        const deps = node.deps ?? [];
        tx.db
          .prepare(
            `INSERT INTO plan_nodes (id, task_id, plan_version, node_id, title, assignee, status, deps, requirement_version, execution_id, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)`,
          )
          .run(
            newId('node'),
            execution.task_id,
            version,
            node.nodeId,
            node.title,
            node.assignee,
            deps.length === 0 ? 'READY' : 'PENDING',
            JSON.stringify(deps),
            task.requirement_version,
            nowIso(),
          );
      }
      tx.db.prepare('UPDATE tasks SET plan_version=?, updated_at=? WHERE id=?').run(version, nowIso(), execution.task_id);
      tx.audit({
        type: 'plan.updated',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: execution.role },
        payload: { planVersion: version, nodes },
      });
      return version;
    });
    const plan = this.getPlan(execution.task_id, result);
    return plan;
  }

  async updatePlanNodes(
    execution: ExecutionRow,
    input: { updates: Array<{ nodeId: string; status: 'READY' | 'DONE' | 'FAILED' | 'CANCELLED' | 'STALE'; note?: string }> },
  ): Promise<{ planVersion: number; nodes: PlanNodeView[] }> {
    this.assertRole(execution, MAIN_ROLE);
    const task = this.loadTask(execution.task_id);
    const { result } = await this.services.db.write(execution.task_id, 'plan.update', (tx) => {
      for (const update of input.updates) {
        const node = tx.db
          .prepare('SELECT * FROM plan_nodes WHERE task_id=? AND plan_version=? AND node_id=?')
          .get(execution.task_id, task.plan_version, update.nodeId) as any;
        if (!node) throw new AfError('INVALID_INPUT', `plan node ${update.nodeId} not found in current plan`);
        if (node.status === 'RUNNING' && update.status === 'DONE') {
          throw new AfError('STATE_CONFLICT', `node ${update.nodeId} is owned by a running execution; complete it via result review`);
        }
        tx.db
          .prepare('UPDATE plan_nodes SET status=?, updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?')
          .run(update.status, nowIso(), execution.task_id, task.plan_version, update.nodeId);
        tx.audit({
          type: 'plan.updated',
          executionId: execution.id,
          actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
          payload: { planVersion: task.plan_version, nodeId: update.nodeId, status: update.status, note: update.note ?? null },
        });
      }
      return task.plan_version;
    });
    const plan = this.getPlan(execution.task_id, result);
    return { planVersion: plan.version, nodes: plan.nodes };
  }

  async delegate(
    execution: ExecutionRow,
    input: {
      role: string;
      nodeId: string;
      goal: string;
      materials?: string[];
      acceptance?: string[];
      expectedOutput?: string;
    },
  ): Promise<{ executionId: string; nodeId: string; role: string }> {
    this.assertRole(execution, MAIN_ROLE);
    const { db, policy, context } = this.services;
    const task = this.loadTask(execution.task_id);
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task stopped');
    const scenario = this.scenarioFor(execution.task_id);
    const manifest = scenario.manifest;
    if (input.role === MAIN_ROLE) throw new AfError('INVALID_INPUT', 'cannot delegate to the main role');
    if (!manifest.roles[input.role]) throw new AfError('INVALID_INPUT', `scenario has no role ${input.role}`);
    if (!this.services.settings.isRoleEnabled(input.role)) {
      throw new AfError('FORBIDDEN', `role ${input.role} is disabled in project settings; complete this part yourself or enable it in settings`);
    }
    if (!input.goal?.trim()) throw new AfError('INVALID_INPUT', 'delegation goal is required');
    const limits = policy.limitsFor(manifest);
    const tools = policy.effectiveTools(input.role, manifest, null);
    if (tools.length === 0) throw new AfError('FORBIDDEN', `role ${input.role} has no permitted tools`);
    let materialIds = input.materials && input.materials.length > 0 ? input.materials : this.services.materials.list(execution.task_id).map((m) => m.id);
    const scopes = manifest.roles[input.role]?.allowedMaterialScopes ?? [];
    if (scopes.length > 0) {
      const allowed = new Set(
        this.services.materials
          .list(execution.task_id)
          .filter((m) => scopes.some((scope) => m.name.toLowerCase().includes(scope.toLowerCase())))
          .map((m) => m.id),
      );
      materialIds = materialIds.filter((id) => allowed.has(id));
      if (materialIds.length === 0) throw new AfError('INVALID_INPUT', `role ${input.role} has no materials in its allowed scope`);
    }
    const executionId = newId('exec');
    const sessionId = newId('sess');
    const now = nowIso();
    const deadline = new Date(Date.now() + limits.executionTimeoutSeconds * 1000).toISOString();

    await db.write(execution.task_id, 'execution.delegate', (tx) => {
      const node = tx.db
        .prepare('SELECT * FROM plan_nodes WHERE task_id=? AND plan_version=? AND node_id=?')
        .get(execution.task_id, task.plan_version, input.nodeId) as any;
      if (!node) throw new AfError('INVALID_INPUT', `plan node ${input.nodeId} not found in current plan`);
      if (['DONE', 'CANCELLED'].includes(node.status)) throw new AfError('STATE_CONFLICT', `plan node ${input.nodeId} is ${node.status}`);
      if (node.execution_id && node.status === 'RUNNING') throw new AfError('STATE_CONFLICT', `plan node ${input.nodeId} is already running`);
      const deps: string[] = JSON.parse(node.deps ?? '[]');
      for (const dep of deps) {
        const depNode = tx.db
          .prepare('SELECT status FROM plan_nodes WHERE task_id=? AND plan_version=? AND node_id=?')
          .get(execution.task_id, task.plan_version, dep) as { status: string } | undefined;
        if (!depNode || depNode.status !== 'DONE') {
          throw new AfError('STATE_CONFLICT', `dependency ${dep} of ${input.nodeId} is not done`);
        }
      }
      policy.assertParallelCapacity(tx, execution.task_id, limits);
      const generation = (
        tx.db
          .prepare('SELECT COUNT(*) AS n FROM executions WHERE task_id=? AND plan_node_id=?')
          .get(execution.task_id, input.nodeId) as { n: number }
      ).n + 1;
      tx.db
        .prepare('INSERT INTO agent_sessions (id, task_id, role, pi_session_id, session_rel_dir, execution_id, created_at) VALUES (?, ?, ?, NULL, ?, ?, ?)')
        .run(sessionId, execution.task_id, input.role, path.join('sessions', sessionId), executionId, now);
      tx.db
        .prepare(
          `INSERT INTO executions (id, task_id, session_id, plan_node_id, role, status, run_state, cleanup_state, container_id,
             generation, context_snapshot_id, deadline, predecessor_execution_id, parent_execution_id, progress, allowed_tools, material_refs, created_at, updated_at)
           VALUES (?, ?, ?, ?, ?, 'STARTING', 'IDLE', 'PRESENT', NULL, ?, NULL, ?, NULL, ?, NULL, ?, ?, ?, ?)`,
        )
        .run(
          executionId,
          execution.task_id,
          sessionId,
          input.nodeId,
          input.role,
          generation,
          deadline,
          execution.id,
          JSON.stringify(tools),
          JSON.stringify(materialIds),
          now,
          now,
        );
      tx.db
        .prepare("UPDATE plan_nodes SET status='RUNNING', execution_id=?, updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?")
        .run(executionId, now, execution.task_id, task.plan_version, input.nodeId);
      tx.audit({
        type: 'execution.created',
        executionId,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: {
          role: input.role,
          nodeId: input.nodeId,
          generation,
          goal: input.goal,
          materials: materialIds,
          allowedTools: tools,
          parentExecutionId: execution.id,
        },
      });
      tx.audit({
        type: 'plan.updated',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: { planVersion: task.plan_version, nodeId: input.nodeId, status: 'RUNNING', executionId },
      });
    });

    const prepared = context.prepareBrief({
      taskId: execution.task_id,
      executionId,
      goal: input.goal,
      requirementVersion: task.requirement_version,
      materialVersionIds: materialIds,
      expectedOutput: input.expectedOutput ?? '结构化结果：summary、findings（含 evidenceRefs）、artifactRefs、unresolved。',
      acceptance: input.acceptance ?? ['关键数字有材料定位', '列出冲突与缺失信息', '结论可追溯到 evidenceId'],
      allowedTools: tools,
    });
    await db.write(execution.task_id, 'execution.brief', (tx) => {
      const ctxId = context.recordSnapshot(tx, { taskId: execution.task_id, executionId, prepared });
      tx.db.prepare('UPDATE executions SET context_snapshot_id=? WHERE id=?').run(ctxId, executionId);
    });
    this.services.taskFs.prepareRunDirs(execution.task_id, executionId);
    this.services.taskFs.prepareSessionDir(execution.task_id, sessionId);
    void this.startExecutionSupervised(executionId, `${prepared.markdown}\n\n现在开始执行。只能使用提供的材料和工具。`);
    return { executionId, nodeId: input.nodeId, role: input.role };
  }

  async updateAssignment(execution: ExecutionRow, input: { executionId: string; goal?: string; note?: string }): Promise<{ requirementVersion: number }> {
    this.assertRole(execution, MAIN_ROLE);
    const { db } = this.services;
    const target = this.loadExecution(input.executionId);
    if (target.task_id !== execution.task_id) throw new AfError('FORBIDDEN', 'execution belongs to another task');
    if (target.role === MAIN_ROLE) throw new AfError('INVALID_INPUT', 'use a user message to steer the main execution');
    if (!['ACTIVE', 'SUBMITTED', 'STARTING'].includes(target.status)) throw new AfError('STATE_CONFLICT', `execution is ${target.status}`);
    const { result } = await db.write(execution.task_id, 'assignment.update', (tx) => {
      const task = tx.db.prepare('SELECT requirement_version FROM tasks WHERE id=?').get(execution.task_id) as { requirement_version: number };
      const requirementVersion = task.requirement_version + 1;
      tx.db.prepare('UPDATE tasks SET requirement_version=?, updated_at=? WHERE id=?').run(requirementVersion, nowIso(), execution.task_id);
      tx.db
        .prepare("UPDATE plan_nodes SET requirement_version=? WHERE task_id=? AND execution_id=?")
        .run(requirementVersion, execution.task_id, target.id);
      tx.audit({
        type: 'task.updated',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: { requirementVersion, targetExecutionId: target.id, goal: input.goal ?? null, note: input.note ?? null },
      });
      enqueueDelivery(tx, {
        taskId: execution.task_id,
        executionId: target.id,
        kind: 'context_note',
        payload: {
          note: [
            `任务要求已更新（requirementVersion=${requirementVersion}）。`,
            input.goal ? `新的目标：${input.goal}` : '',
            input.note ?? '',
            '请调整后续工作；此前未验收结果已标记为需要重新核对。',
          ]
            .filter(Boolean)
            .join('\n'),
          requirementVersion,
        },
        dedupeKey: `assignment:${target.id}:${requirementVersion}`,
      });
      return requirementVersion;
    });
    this.services.dispatcher.trigger();
    if (input.goal) {
      await db.write(execution.task_id, 'execution.goal', (tx) => {
        tx.db.prepare('UPDATE executions SET updated_at=? WHERE id=?').run(nowIso(), target.id);
        tx.audit({
          type: 'execution.running',
          executionId: target.id,
          actor: { type: 'af', id: 'af-core' },
          payload: { assignmentGoal: input.goal },
        });
      });
    }
    return { requirementVersion: result };
  }

  /**
   * User-initiated recovery for a failed/stale child execution. Four explicit
   * choices: let the main agent review an existing pending result, redelegate
   * the part, hand it to the main agent, or skip the part.
   */
  async recoverExecution(
    user: UserContext,
    taskId: string,
    executionId: string,
    mode: 'review' | 'redelegate' | 'main' | 'skip',
  ): Promise<TaskSnapshot> {
    this.requirePermission(user, taskId, 'operate');
    const { db, context } = this.services;
    const task = this.loadTask(taskId);
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task is stopped');
    const target = this.loadExecution(executionId);
    if (target.task_id !== taskId) throw new AfError('FORBIDDEN', 'execution belongs to another task');
    if (target.role === MAIN_ROLE) throw new AfError('INVALID_INPUT', 'use /recover for the main execution');
    if (!['FAILED', 'UNKNOWN', 'STOPPED', 'SUBMITTED', 'REWORK'].includes(target.status)) {
      throw new AfError('STATE_CONFLICT', `execution is ${target.status}; only failed/unknown/stopped/submitted parts can be recovered`);
    }
    const node = db.read((d) =>
      d
        .prepare('SELECT * FROM plan_nodes WHERE task_id=? AND plan_version=? AND node_id=?')
        .get(taskId, task.plan_version, target.plan_node_id ?? ''),
    ) as any;
    if (!node) throw new AfError('NOT_FOUND', 'plan node for this execution not found');

    if (mode === 'review') {
      const result = db.read((d) =>
        d
          .prepare("SELECT * FROM execution_results WHERE execution_id=? AND review_state='PENDING' ORDER BY version DESC LIMIT 1")
          .get(executionId),
      ) as any;
      if (!result) throw new AfError('INVALID_INPUT', 'there is no pending result to review; redelegate or hand the part to the main agent');
      await db.write(taskId, 'execution.recover-review', (tx) => {
        tx.db.prepare("UPDATE plan_nodes SET status='WAITING', updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?").run(nowIso(), taskId, task.plan_version, node.id);
        tx.audit({
          type: 'task.updated',
          executionId: target.id,
          actor: { type: 'user', id: user.id },
          payload: { action: 'review_existing_result', resultId: result.id, role: target.role, nodeId: node.node_id },
        });
      });
      await this.ensureMainExecution(taskId);
      await this.notifyMain(taskId, 'anomaly', {
        message: `子执行 ${target.role} 已失败，但结果 ${result.id} 仍待复核。请调用 af_review_result(resultId="${result.id}") 决定接受或返工；不要凭空假设它已验收。失败原因：${target.status}`,
        executionId: target.id,
        resultId: result.id,
      });
      return this.getSnapshot(user, taskId);
    }

    if (mode === 'main') {
      await db.write(taskId, 'execution.recover-main', (tx) => {
        tx.db
          .prepare("UPDATE plan_nodes SET assignee='main', status='READY', execution_id=NULL, updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?")
          .run(nowIso(), taskId, task.plan_version, node.id);
        tx.db
          .prepare("UPDATE execution_results SET review_state='STALE' WHERE execution_id=? AND review_state='PENDING'")
          .run(target.id);
        tx.audit({
          type: 'task.updated',
          executionId: target.id,
          actor: { type: 'user', id: user.id },
          payload: { action: 'hand_to_main', role: target.role, nodeId: node.node_id, reason: target.status },
        });
      });
      await this.ensureMainExecution(taskId);
      await this.notifyMain(taskId, 'anomaly', {
        message: `子执行 ${target.role}（${target.id}）状态为 ${target.status}，用户已将该部分切换为主 Agent 接管。请使用已有材料/证据和 context_read 自行完成「${node.title}」，不要假定子结果已验收。`,
        executionId: target.id,
        nodeId: node.node_id,
      });
      return this.getSnapshot(user, taskId);
    }

    if (mode === 'skip') {
      await db.write(taskId, 'execution.recover-skip', (tx) => {
        tx.db
          .prepare("UPDATE plan_nodes SET status='CANCELLED', updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?")
          .run(nowIso(), taskId, task.plan_version, node.id);
        tx.db
          .prepare("UPDATE execution_results SET review_state='STALE' WHERE execution_id=? AND review_state='PENDING'")
          .run(target.id);
        tx.audit({
          type: 'task.updated',
          executionId: target.id,
          actor: { type: 'user', id: user.id },
          payload: { action: 'skip_part', role: target.role, nodeId: node.node_id, reason: target.status },
        });
      });
      return this.getSnapshot(user, taskId);
    }

    // redelegate
    const scenario = this.scenarioFor(taskId);
    const roleDecl = scenario.manifest.roles[target.role];
    if (!roleDecl) throw new AfError('INVALID_INPUT', `scenario no longer defines role ${target.role}`);
    const oldBriefRow = target.context_snapshot_id
      ? (db.read((d) => d.prepare('SELECT brief FROM context_snapshots WHERE id=?').get(target.context_snapshot_id)) as
          | { brief: string }
          | undefined)
      : undefined;
    let oldBrief: any = {};
    if (oldBriefRow) {
      try {
        oldBrief = JSON.parse(oldBriefRow.brief);
      } catch {
        oldBrief = {};
      }
    }
    const allowedTools = safeParse<string[]>(target.allowed_tools, []);
    const materialRefs = safeParse<string[] | 'all'>(target.material_refs, 'all');
    const limits = policyFor(this.services.config, scenario.manifest);
    const newExecutionId = newId('exec');
    const newSessionId = newId('sess');
    const now = nowIso();
    const deadline = new Date(Date.now() + limits.executionTimeoutSeconds * 1000).toISOString();
    const prepared = context.prepareBrief({
      taskId,
      executionId: newExecutionId,
      goal: oldBrief.goal ?? `重新完成「${node.title}」`,
      requirementVersion: task.requirement_version,
      materialVersionIds: materialRefs === 'all' ? 'all' : materialRefs,
      expectedOutput: oldBrief.expectedOutput ?? '结构化结果：summary、findings、artifactRefs、unresolved。',
      acceptance: oldBrief.acceptance ?? ['关键事实有 URL/材料定位', '冲突与缺失信息明确列出'],
      allowedTools,
    });
    await db.write(taskId, 'execution.redelegate', (tx) => {
      tx.db
        .prepare('INSERT INTO agent_sessions (id, task_id, role, pi_session_id, session_rel_dir, execution_id, created_at) VALUES (?, ?, ?, NULL, ?, ?, ?)')
        .run(newSessionId, taskId, target.role, path.join('sessions', newSessionId), newExecutionId, now);
      tx.db
        .prepare(
          `INSERT INTO executions (id, task_id, session_id, plan_node_id, role, status, run_state, cleanup_state, container_id,
             generation, context_snapshot_id, deadline, predecessor_execution_id, parent_execution_id, progress, allowed_tools, material_refs, created_at, updated_at)
           VALUES (?, ?, ?, ?, ?, 'STARTING', 'IDLE', 'PRESENT', NULL, ?, NULL, ?, ?, ?, NULL, ?, ?, ?, ?)`,
        )
        .run(
          newExecutionId,
          taskId,
          newSessionId,
          target.plan_node_id,
          target.role,
          target.generation + 1,
          deadline,
          target.id,
          target.parent_execution_id,
          JSON.stringify(allowedTools),
          target.material_refs,
          now,
          now,
        );
      tx.db
        .prepare("UPDATE plan_nodes SET status='RUNNING', execution_id=?, updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?")
        .run(newExecutionId, now, taskId, task.plan_version, node.node_id);
      tx.db.prepare("UPDATE execution_results SET review_state='STALE' WHERE execution_id=? AND review_state='PENDING'").run(target.id);
      tx.audit({
        type: 'execution.created',
        executionId: newExecutionId,
        actor: { type: 'user', id: user.id },
        payload: { role: target.role, nodeId: node.node_id, generation: target.generation + 1, predecessorExecutionId: target.id, reason: 'user redelegated failed part' },
      });
      tx.audit({
        type: 'task.updated',
        executionId: target.id,
        actor: { type: 'user', id: user.id },
        payload: { action: 'redelegate', role: target.role, nodeId: node.node_id, previousExecutionId: target.id, executionId: newExecutionId },
      });
    });
    await db.write(taskId, 'execution.brief', (tx) => {
      const ctxId = context.recordSnapshot(tx, { taskId, executionId: newExecutionId, prepared });
      tx.db.prepare('UPDATE executions SET context_snapshot_id=? WHERE id=?').run(ctxId, newExecutionId);
    });
    this.services.taskFs.prepareRunDirs(taskId, newExecutionId);
    this.services.taskFs.prepareSessionDir(taskId, newSessionId);
    void this.startExecutionSupervised(newExecutionId, `${prepared.markdown}\n\n这是用户发起的重新委派；请重新完成该部分，不要假设旧执行已验收。`);
    return this.getSnapshot(user, taskId);
  }

  async reportProgress(execution: ExecutionRow, input: { label: string; percent?: number; detail?: string }): Promise<{ ok: true }> {
    if (!input.label?.trim()) throw new AfError('INVALID_INPUT', 'progress label is required');
    const progress = {
      label: clampText(input.label, 300),
      percent: typeof input.percent === 'number' ? Math.max(0, Math.min(100, Math.round(input.percent))) : undefined,
      detail: input.detail ? clampText(input.detail, 1000) : undefined,
      at: nowIso(),
      source: 'agent' as const,
    };
    await this.services.db.write(execution.task_id, 'progress.update', (tx) => {
      tx.db.prepare('UPDATE executions SET progress=?, updated_at=? WHERE id=?').run(JSON.stringify(progress), nowIso(), execution.id);
      tx.audit({
        type: 'progress.updated',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: execution.role },
        payload: progress,
      });
    });
    return { ok: true };
  }

  async createQuestion(execution: ExecutionRow, input: { question: string; options?: string[]; allowText?: boolean; factKey?: string; title?: string }): Promise<{
    requestId: string;
    method: 'select' | 'input';
    title: string;
    body: string;
    options: string[];
    expiresAt: string;
  }> {
    if (!input.question?.trim()) throw new AfError('INVALID_INPUT', 'question is required');
    const { db, human } = this.services;
    const limits = this.limitsFor(execution.task_id);
    const options = input.options ?? [];
    const method: 'select' | 'input' = options.length > 0 && !input.allowText ? 'select' : 'input';
    const { result } = await db.write(execution.task_id, 'request.create', (tx) => {
      const request = human.create(tx, {
        taskId: execution.task_id,
        executionId: execution.id,
        generation: execution.generation,
        toolCallId: null,
        kind: 'question',
        title: input.title ?? '需要您确认',
        body: input.question,
        options,
        ttlSeconds: limits.requestTimeoutSeconds,
        meta: { factKey: input.factKey ?? null, method, allowText: Boolean(input.allowText) },
      });
      tx.db.prepare("UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?").run(nowIso(), execution.id);
      tx.audit({
        type: 'execution.waiting_user',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: execution.role },
        payload: { requestId: request.id },
      });
      return {
        requestId: request.id,
        method,
        title: request.title,
        body: request.body,
        options: request.options,
        expiresAt: request.expiresAt,
      };
    });
    return result;
  }

  /* ================================================================== *
   * Results and review
   * ================================================================== */

  async submitResult(execution: ExecutionRow, input: SubmitResultInput): Promise<{ resultId: string; status: 'SUBMITTED' }> {
    if (execution.role === MAIN_ROLE) throw new AfError('INVALID_INPUT', 'main execution cannot submit a delegated result');
    const { db } = this.services;
    const task = this.loadTask(execution.task_id);
    if (!['ACTIVE', 'SUBMITTED'].includes(execution.status)) throw new AfError('STATE_CONFLICT', `execution is ${execution.status}`);
    if (input.requirementVersion && input.requirementVersion !== task.requirement_version) {
      throw new AfError('VERSION_CONFLICT', `result was produced for requirementVersion ${input.requirementVersion}, current is ${task.requirement_version}`);
    }
    if (input.findings.length === 0 && input.unresolved.length === 0) {
      throw new AfError('INVALID_INPUT', 'result must contain findings or explicit unresolved items');
    }
    const evidenceIds = new Set<string>();
    for (const finding of input.findings) {
      for (const ref of finding.evidenceRefs) evidenceIds.add(ref);
    }
    for (const ref of input.evidenceRefs) evidenceIds.add(ref);
    this.validateEvidence(execution.task_id, Array.from(evidenceIds));
    for (const artifactRef of input.artifactRefs) {
      const artifact = db.read((d) =>
        d.prepare('SELECT id FROM artifact_versions WHERE id=? AND task_id=?').get(artifactRef, execution.task_id),
      ) as { id: string } | undefined;
      if (!artifact) throw new AfError('INVALID_INPUT', `unknown artifact reference: ${artifactRef}`);
    }

    const { result } = await db.write(execution.task_id, 'result.submit', (tx) => {
      const version = (
        tx.db.prepare('SELECT COUNT(*) AS n FROM execution_results WHERE execution_id=?').get(execution.id) as { n: number }
      ).n + 1;
      const id = newId('res');
      tx.db
        .prepare(
          `INSERT INTO execution_results
            (id, task_id, execution_id, version, requirement_version, summary, findings, artifact_refs, evidence_refs, unresolved, review_state, review_record_id, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'PENDING', NULL, ?)`,
        )
        .run(
          id,
          execution.task_id,
          execution.id,
          version,
          task.requirement_version,
          input.summary,
          JSON.stringify(input.findings.map((f) => f.key)),
          JSON.stringify(input.artifactRefs),
          JSON.stringify(Array.from(evidenceIds)),
          JSON.stringify(input.unresolved),
          nowIso(),
        );
      for (const finding of input.findings) {
        tx.db
          .prepare(
            `INSERT INTO findings (id, task_id, execution_id, result_id, key, title, statement, state, evidence_refs, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'SUGGESTED', ?, ?)`,
          )
          .run(
            newId('find'),
            execution.task_id,
            execution.id,
            id,
            finding.key,
            finding.title,
            finding.statement,
            JSON.stringify(finding.evidenceRefs),
            nowIso(),
          );
        tx.audit({
          type: 'finding.created',
          executionId: execution.id,
          actor: { type: 'agent', id: execution.id, role: execution.role },
          payload: { resultId: id, key: finding.key, title: finding.title, evidenceRefs: finding.evidenceRefs },
        });
      }
      tx.db.prepare("UPDATE executions SET status='SUBMITTED', run_state='IDLE', updated_at=? WHERE id=?").run(nowIso(), execution.id);
      tx.db
        .prepare("UPDATE plan_nodes SET status='WAITING', updated_at=? WHERE task_id=? AND execution_id=?")
        .run(nowIso(), execution.task_id, execution.id);
      tx.audit({
        type: 'result.submitted',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: execution.role },
        payload: {
          resultId: id,
          summary: input.summary,
          findings: input.findings.length,
          unresolved: input.unresolved,
          requirementVersion: task.requirement_version,
        },
      });
      enqueueDelivery(tx, {
        taskId: execution.task_id,
        executionId: this.mainExecutionId(execution.task_id),
        kind: 'child_result',
        payload: {
          executionId: execution.id,
          resultId: id,
          summary: input.summary,
          findings: input.findings.map((f) => `${f.key}: ${f.title}`),
          unresolved: input.unresolved,
          requirementVersion: task.requirement_version,
        },
        dedupeKey: `result:${id}`,
      });
      return id;
    });

    this.services.dispatcher.trigger();
    // Submission is durable. The child is released immediately; main-agent
    // review happens asynchronously and never turns a busy main agent into a
    // failed child execution. The UI keeps a "pending review" action.
    setTimeout(() => {
      void this.services.runtime.releaseExecution(execution.id, 'result submitted; awaiting review').catch(() => undefined);
    }, 1200).unref?.();
    return { resultId: result, status: 'SUBMITTED' };
  }

  async reviewResult(execution: ExecutionRow, input: { resultId?: string; executionId?: string; decision: 'accept' | 'rework'; feedback?: string; allowPreviousRequirement?: boolean }): Promise<{
    resultId: string;
    decision: 'accept' | 'rework';
    executionId: string;
  }> {
    this.assertRole(execution, MAIN_ROLE);
    const { db, runtime, human } = this.services;
    let resultId = input.resultId;
    if (!resultId && input.executionId) {
      const row = db.read((d) =>
        d.prepare('SELECT id FROM execution_results WHERE execution_id=? ORDER BY version DESC LIMIT 1').get(input.executionId),
      ) as { id: string } | undefined;
      if (!row) throw new AfError('NOT_FOUND', 'no submitted result for execution');
      resultId = row.id;
    }
    if (!resultId) throw new AfError('INVALID_INPUT', 'resultId or executionId is required');
    const result = db.read((d) => d.prepare('SELECT * FROM execution_results WHERE id=?').get(resultId)) as any;
    if (!result || result.task_id !== execution.task_id) throw new AfError('NOT_FOUND', 'result not found');
    if (result.review_state !== 'PENDING') throw new AfError('STATE_CONFLICT', `result is already ${result.review_state}`);
    const target = this.loadExecution(result.execution_id);
    const task = this.loadTask(execution.task_id);
    const versionMismatch = result.requirement_version !== task.requirement_version;
    if (versionMismatch && !input.allowPreviousRequirement) {
      throw new AfError(
        'VERSION_CONFLICT',
        `result was produced for requirementVersion ${result.requirement_version}, current is ${task.requirement_version}; confirm applicability explicitly with allowPreviousRequirement=true`,
        { resultRequirementVersion: result.requirement_version, currentRequirementVersion: task.requirement_version },
      );
    }

    const oldBriefRow = target.context_snapshot_id
      ? (db.read((d) => d.prepare('SELECT brief FROM context_snapshots WHERE id=?').get(target.context_snapshot_id)) as
          | { brief: string }
          | undefined)
      : undefined;
    let oldBrief: any = {};
    if (oldBriefRow) {
      try {
        oldBrief = JSON.parse(oldBriefRow.brief);
      } catch {
        oldBrief = {};
      }
    }
    let recordId = '';
    await db.write(execution.task_id, 'result.review', (tx) => {
      const event = tx.audit({
        type: 'result.reviewed',
        executionId: target.id,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: {
          resultId,
          decision: input.decision,
          feedback: input.feedback ?? null,
          reviewerExecutionId: execution.id,
          requirementVersionAtReview: task.requirement_version,
          acceptedPreviousRequirement: versionMismatch,
        },
      });
      recordId = event.recordId;
      tx.db
        .prepare('UPDATE execution_results SET review_state=?, review_record_id=? WHERE id=?')
        .run(input.decision === 'accept' ? 'ACCEPTED' : 'REWORK', recordId, resultId);
      if (input.decision === 'accept') {
        tx.db.prepare("UPDATE executions SET status='ACCEPTED', run_state='IDLE', updated_at=? WHERE id=?").run(nowIso(), target.id);
        tx.db
          .prepare("UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND execution_id=?")
          .run(nowIso(), execution.task_id, target.id);
        tx.db.prepare("UPDATE findings SET state='CONFIRMED' WHERE execution_id=? AND result_id=?").run(target.id, resultId);
        tx.audit({
          type: 'execution.accepted',
          executionId: target.id,
          actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
          payload: { resultId, recordId },
        });
      } else {
        if (!input.feedback?.trim()) throw new AfError('INVALID_INPUT', 'rework requires feedback');
        tx.db.prepare("UPDATE executions SET status='REWORK', run_state='IDLE', updated_at=? WHERE id=?").run(nowIso(), target.id);
        tx.db
          .prepare("UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=? WHERE task_id=? AND execution_id=?")
          .run(nowIso(), execution.task_id, target.id);
        tx.audit({
          type: 'execution.rework_requested',
          executionId: target.id,
          actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
          payload: { resultId, feedback: input.feedback },
        });
      }
    });

    if (input.decision === 'accept') {
      await human.cancelForExecution({ taskId: execution.task_id, executionId: target.id, reason: 'result accepted; execution released' });
      await runtime.releaseExecution(target.id, 'accepted');
      await db.write(execution.task_id, 'execution.release', (tx) => {
        const res = tx.db
          .prepare("UPDATE executions SET cleanup_state='RELEASED', updated_at=? WHERE id=? AND cleanup_state!='RELEASED'")
          .run(nowIso(), target.id);
        if (res.changes === 1) {
          tx.audit({
            type: 'execution.released',
            executionId: target.id,
            actor: { type: 'af', id: 'af-core' },
            payload: { reason: 'result accepted' },
          });
        }
      });
    }

    if (input.decision === 'accept') {
      await this.syncReviewingIfReport(execution.task_id);
    }

    if (input.decision === 'rework') {
      // The old child process was already released after submission. A rework
      // creates a linked new execution with the reviewer's feedback instead of
      // pretending a dead process can continue.
      await runtime.releaseExecution(target.id, 'rework requested');
      const materialRefs = safeParse<string[] | 'all'>(target.material_refs, 'all');
      const goal = [
        oldBrief.goal ?? `重新完成「${target.plan_node_id ?? target.role}」`,
        '',
        '【主 Agent 返工意见】',
        input.feedback ?? '',
      ].join('\n');
      try {
        const replacement = await this.delegate(execution, {
          role: target.role,
          nodeId: target.plan_node_id ?? '',
          goal,
          materials: materialRefs === 'all' ? [] : materialRefs,
          acceptance: ['按返工意见补充/修正', '关键事实有 URL/材料定位', '未解决事项列入 unresolved'],
          expectedOutput: oldBrief.expectedOutput ?? '结构化结果：summary、findings、artifactRefs、unresolved。',
        });
        await db.write(execution.task_id, 'execution.rework-link', (tx) => {
          tx.db.prepare('UPDATE executions SET predecessor_execution_id=? WHERE id=?').run(target.id, replacement.executionId);
          tx.audit({
            type: 'task.updated',
            executionId: replacement.executionId,
            actor: { type: 'af', id: 'af-core' },
            payload: { action: 'rework_replacement', predecessorExecutionId: target.id, feedback: input.feedback },
          });
        });
        return { resultId: resultId!, decision: input.decision, executionId: replacement.executionId };
      } catch (err) {
        // The old result is REWORK and the node is PENDING; the main agent or
        // user can still redelegate/hand over from the UI.
        await db.write(execution.task_id, 'execution.rework-redelegate-failed', (tx) => {
          tx.audit({
            type: 'task.updated',
            executionId: target.id,
            actor: { type: 'af', id: 'af-core' },
            payload: { action: 'rework_redelegate_failed', error: toErrorMessage(err), role: target.role, nodeId: target.plan_node_id },
          });
        });
        throw err;
      }
    }
    return { resultId: resultId!, decision: input.decision, executionId: target.id };
  }

  /** If a report exists, a recovered main session is back in review, not "executing". */
  private async syncReviewingIfReport(taskId: string): Promise<void> {
    const { db } = this.services;
    const report = db.read((d) =>
      d.prepare("SELECT id FROM artifact_versions WHERE task_id=? AND kind='report' ORDER BY created_at DESC LIMIT 1").get(taskId),
    ) as { id: string } | undefined;
    if (!report) return;
    await db.write(taskId, 'task.reviewing', (tx) => {
      const res = tx.db.prepare("UPDATE tasks SET status='REVIEWING', updated_at=? WHERE id=? AND status NOT IN ('DELIVERED','STOPPED','STOPPING')").run(nowIso(), taskId);
      if (res.changes === 1) {
        tx.audit({ type: 'task.updated', actor: { type: 'af', id: 'af-core' }, payload: { status: 'REVIEWING', reason: 'report exists after recovery/review' } });
      }
    });
  }

  async commitFinding(execution: ExecutionRow, input: FindingInput): Promise<{ findingId: string }> {
    this.assertRole(execution, MAIN_ROLE);
    this.validateEvidence(execution.task_id, input.evidenceRefs);
    const { result } = await this.services.db.write(execution.task_id, 'finding.commit', (tx) => {
      const id = newId('find');
      tx.db
        .prepare(
          `INSERT INTO findings (id, task_id, execution_id, result_id, key, title, statement, state, evidence_refs, created_at)
           VALUES (?, ?, ?, NULL, ?, ?, ?, 'CONFIRMED', ?, ?)`,
        )
        .run(id, execution.task_id, execution.id, input.key, input.title, input.statement, JSON.stringify(input.evidenceRefs), nowIso());
      tx.audit({
        type: 'finding.created',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: { findingId: id, key: input.key, title: input.title, evidenceRefs: input.evidenceRefs },
      });
      return id;
    });
    return { findingId: result };
  }

  async renderReport(execution: ExecutionRow, input: ReportRenderInput): Promise<{
    artifactVersionId: string;
    artifactId: string;
    version: number;
    digest: string;
    missingSections: string[];
    warnings: string[];
  }> {
    this.assertRole(execution, MAIN_ROLE);
    const { db, blobs, scenarios, taskFs } = this.services;
    const task = this.loadTask(execution.task_id);
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task stopped');
    const pendingResults = db.read((d) =>
      d
        .prepare(
          `SELECT r.id, r.execution_id AS executionId, e.role FROM execution_results r
             JOIN executions e ON e.id = r.execution_id
            WHERE r.task_id=? AND r.review_state='PENDING'`,
        )
        .all(execution.task_id),
    ) as Array<{ id: string; executionId: string; role: string }>;
    if (pendingResults.length > 0 && !input.allowUnreviewedResults) {
      throw new AfError(
        'INVALID_INPUT',
        `存在 ${pendingResults.length} 个未验收的子结果，请先复核（af_review_result）或显式设置 allowUnreviewedResults=true 并把它们写入缺口：${pendingResults
          .map((r) => `${r.role}/${r.id}`)
          .join(', ')}`,
      );
    }
    const scenario = this.scenarioFor(execution.task_id);
    const snapshotDir = taskFs.snapshotDir(execution.task_id, scenario.snapshotId);
    const template = scenarios.reportTemplate(snapshotDir);
    const findings = this.findingsWithEvidence(execution.task_id).filter((f) => f.state === 'CONFIRMED');
    const findingMap = new Map<string, RenderFinding>();
    for (const finding of findings) {
      findingMap.set(finding.id, toRenderFinding(finding));
      findingMap.set(finding.key, toRenderFinding(finding));
    }
    const unresolved = db.read((d) =>
      (d
        .prepare("SELECT unresolved FROM execution_results WHERE task_id=? AND review_state='ACCEPTED'")
        .all(execution.task_id) as Array<{ unresolved: string }>)
        .flatMap((row) => JSON.parse(row.unresolved ?? '[]') as string[]),
    );
    const nextVersion =
      ((db.read((d) =>
        d.prepare("SELECT current_version AS v FROM artifacts WHERE task_id=? AND kind='report' LIMIT 1").get(task.id),
      ) as { v: number } | undefined)?.v ?? 0) + 1;
    const rendered = renderReport({
      template,
      title: input.title,
      taskTitle: task.title,
      taskId: task.id,
      generatedAt: nowIso(),
      reportVersion: nextVersion,
      sections: input.sections,
      findings: findingMap,
      unresolved,
    });
    const buffer = Buffer.from(rendered.markdown, 'utf8');
    const blob = blobs.putBuffer(buffer);

    const { result } = await db.write(execution.task_id, 'report.render', (tx) => {
      const existing = tx.db
        .prepare("SELECT * FROM artifacts WHERE task_id=? AND kind='report' ORDER BY created_at LIMIT 1")
        .get(execution.task_id) as any;
      const artifactId = existing?.id ?? newId('art');
      const version = (existing?.current_version ?? 0) + 1;
      const now = nowIso();
      if (!existing) {
        tx.db
          .prepare("INSERT INTO artifacts (id, task_id, kind, name, current_version, created_at) VALUES (?, ?, 'report', ?, ?, ?)")
          .run(artifactId, execution.task_id, input.title, version, now);
      } else {
        tx.db.prepare('UPDATE artifacts SET current_version=?, name=? WHERE id=?').run(version, input.title, artifactId);
      }
      const versionId = newId('artv');
      const meta = {
        generatedAt: now,
        requirementVersion: task.requirement_version,
        sections: input.sections.map((s) => ({ key: s.key, title: s.title, status: s.status, findingIds: s.findingIds })),
        missingSections: rendered.missingSections,
        warnings: rendered.warnings,
        note: input.note ?? null,
      };
      tx.db
        .prepare(
          `INSERT INTO artifact_versions
            (id, artifact_id, task_id, version, kind, name, blob_digest, mime, size, created_by_execution_id, record_id, meta, created_at)
           VALUES (?, ?, ?, ?, 'report', ?, ?, 'text/markdown', ?, ?, NULL, ?, ?)`,
        )
        .run(versionId, artifactId, execution.task_id, version, input.title, blob.digest, blob.size, execution.id, JSON.stringify(meta), now);
      tx.db.prepare("UPDATE tasks SET status='REVIEWING', updated_at=? WHERE id=?").run(now, execution.task_id);
      const renderedEvent = tx.audit({
        type: 'report.rendered',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: {
          artifactVersionId: versionId,
          version,
          digest: blob.digest,
          missingSections: rendered.missingSections,
          requirementVersion: task.requirement_version,
        },
      });
      tx.db.prepare('UPDATE artifact_versions SET record_id=? WHERE id=?').run(renderedEvent.recordId, versionId);
      tx.audit({
        type: 'artifact.created',
        executionId: execution.id,
        actor: { type: 'af', id: 'af-core' },
        payload: { artifactId, artifactVersionId: versionId, kind: 'report', name: input.title, digest: blob.digest },
      });
      return { artifactVersionId: versionId, artifactId, version };
    });
    return { ...result, digest: blob.digest, missingSections: rendered.missingSections, warnings: rendered.warnings };
  }

  async prepareArchive(execution: ExecutionRow, input: { reportVersionId: string; note?: string }): Promise<{
    actionId: string;
    requestId: string;
    method: 'confirm';
    title: string;
    body: string;
    actionHash: string;
    reportVersionId: string;
  }> {
    this.assertRole(execution, MAIN_ROLE);
    const { db, human, policy } = this.services;
    const task = this.loadTask(execution.task_id);
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task stopped');
    const version = db.read((d) => d.prepare('SELECT * FROM artifact_versions WHERE id=?').get(input.reportVersionId)) as any;
    if (!version || version.task_id !== task.id) throw new AfError('NOT_FOUND', 'report version not found');
    if (version.kind !== 'report') throw new AfError('INVALID_INPUT', 'only report versions can be archived');
    const artifact = db.read((d) => d.prepare('SELECT * FROM artifacts WHERE id=?').get(version.artifact_id)) as any;
    if (artifact.current_version !== version.version) {
      throw new AfError('STATE_CONFLICT', 'report version is not the latest version; render the report again');
    }
    const limits = policy.limitsFor(this.scenarioFor(task.id).manifest);
    const actionHash = sha256(
      canonicalJson({
        actionType: 'archive_report',
        reportVersionId: version.id,
        digest: version.blob_digest,
        requirementVersion: task.requirement_version,
        executionId: execution.id,
        generation: execution.generation,
      }),
    );
    const idempotencyKey = `archive:${task.id}:${version.id}:${actionHash}`;
    const { result } = await db.write(task.id, 'action.prepare', (tx) => {
      const existing = tx.db.prepare('SELECT * FROM controlled_actions WHERE idempotency_key=?').get(idempotencyKey) as any;
      if (existing) {
        const request = tx.db.prepare('SELECT * FROM human_requests WHERE id=?').get(existing.request_id) as any;
        return {
          actionId: existing.id as string,
          requestId: existing.request_id as string,
          method: 'confirm' as const,
          title: request?.title ?? '确认归档报告',
          body: request?.body ?? '',
          actionHash,
          reportVersionId: version.id as string,
        };
      }
      const actionId = newId('act');
      const title = '确认归档报告';
      const body = [
        `报告：${version.name}（v${version.version}）`,
        `材料摘要：${version.blob_digest}`,
        `需求版本：${task.requirement_version}`,
        `归档目标：AF 云端工作区 tasks/${task.id}/archive/`,
        input.note ? `说明：${input.note}` : '',
        '批准后 AF 将再次校验报告版本、审批人与执行状态，然后执行一次归档。',
      ]
        .filter(Boolean)
        .join('\n');
      const request = human.create(tx, {
        taskId: task.id,
        executionId: execution.id,
        generation: execution.generation,
        kind: 'approval',
        title,
        body,
        options: ['approve', 'reject'],
        actionId,
        actionHash,
        ttlSeconds: limits.requestTimeoutSeconds,
        approverId: null,
        meta: {
          reportVersionId: version.id,
          digest: version.blob_digest,
          requirementVersion: task.requirement_version,
          actionType: 'archive_report',
        },
      });
      tx.db
        .prepare(
          `INSERT INTO controlled_actions (id, task_id, execution_id, request_id, action_type, action_hash, idempotency_key, state, result, created_at, updated_at)
           VALUES (?, ?, ?, ?, 'archive_report', ?, ?, 'PENDING', NULL, ?, ?)`,
        )
        .run(actionId, task.id, execution.id, request.id, actionHash, idempotencyKey, nowIso(), nowIso());
      tx.db.prepare("UPDATE human_requests SET action_id=? WHERE id=?").run(actionId, request.id);
      tx.db.prepare("UPDATE executions SET run_state='WAITING_APPROVAL', updated_at=? WHERE id=?").run(nowIso(), execution.id);
      tx.audit({
        type: 'action.prepared',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: { actionId, requestId: request.id, actionHash, reportVersionId: version.id },
      });
      tx.audit({
        type: 'execution.waiting_approval',
        executionId: execution.id,
        actor: { type: 'agent', id: execution.id, role: MAIN_ROLE },
        payload: { requestId: request.id, actionId },
      });
      return { actionId, requestId: request.id, method: 'confirm' as const, title, body, actionHash, reportVersionId: version.id as string };
    });
    return result;
  }

  async commitArchive(execution: ExecutionRow, input: { actionId: string; requestId: string }): Promise<{
    state: 'SUCCEEDED' | 'REJECTED' | 'PENDING';
    archiveId?: string;
    reportVersionId?: string;
    manifestDigest?: string;
    fileRelPath?: string;
  }> {
    this.assertRole(execution, MAIN_ROLE);
    const { db, blobs, taskFs } = this.services;
    const task = this.loadTask(execution.task_id);
    if (task.status === 'STOPPING' || task.status === 'STOPPED') throw new AfError('STOPPED', 'task stopped');
    const action = db.read((d) => d.prepare('SELECT * FROM controlled_actions WHERE id=?').get(input.actionId)) as any;
    if (!action || action.task_id !== task.id) throw new AfError('NOT_FOUND', 'action not found');
    if (action.execution_id !== execution.id) throw new AfError('FORBIDDEN', 'action belongs to another execution');
    const request = this.services.human.get(input.requestId);
    if (!request || request.action_id !== action.id) throw new AfError('NOT_FOUND', 'approval request not found');
    if (action.state === 'SUCCEEDED') {
      const archive = db.read((d) => d.prepare('SELECT * FROM archives WHERE action_key=?').get(action.idempotency_key)) as any;
      return {
        state: 'SUCCEEDED',
        archiveId: archive.id,
        reportVersionId: archive.report_version_id,
        manifestDigest: archive.manifest_digest,
      };
    }
    if (request.status === 'REJECTED') {
      await db.write(task.id, 'action.rejected', (tx) => {
        tx.db.prepare("UPDATE controlled_actions SET state='REJECTED', updated_at=? WHERE id=?").run(nowIso(), action.id);
        tx.audit({
          type: 'action.rejected',
          executionId: execution.id,
          actor: { type: 'user', id: request.answered_by ?? 'unknown' },
          payload: { actionId: action.id, requestId: request.id },
        });
      });
      return { state: 'REJECTED', reportVersionId: request ? JSON.parse(request.meta).reportVersionId : undefined };
    }
    if (request.status !== 'ANSWERED') return { state: 'PENDING' };
    const answer = request.answer ? JSON.parse(request.answer) : {};
    if (answer.decision !== 'approve') return { state: 'REJECTED' };

    // Approval is not a permanent capability: the approver's permission is
    // re-checked at execution time. Revocation or a stopped task must win.
    const approver = this.services.config.users.find((u) => u.id === request.answered_by);
    const approverPermissions = approver
      ? this.services.auth.permissionsFor(
          { id: approver.id, name: approver.name, permissions: approver.permissions },
          task.id,
        )
      : [];
    if (!approver || !approverPermissions.includes('approve')) {
      await db.write(task.id, 'action.denied', (tx) => {
        tx.audit({
          type: 'policy.denied',
          executionId: execution.id,
          actor: { type: 'af', id: 'af-core' },
          payload: {
            actionId: action.id,
            requestId: request.id,
            reason: 'approver no longer has approve permission',
            approverId: request.answered_by,
          },
        });
      });
      throw new AfError('FORBIDDEN', 'approver no longer has approve permission for this task');
    }

    const version = db.read((d) => d.prepare('SELECT * FROM artifact_versions WHERE id=?').get(JSON.parse(request.meta).reportVersionId)) as any;
    if (!version || version.task_id !== task.id) throw new AfError('NOT_FOUND', 'report version not found');
    const artifact = db.read((d) => d.prepare('SELECT * FROM artifacts WHERE id=?').get(version.artifact_id)) as any;
    const expectedHash = sha256(
      canonicalJson({
        actionType: 'archive_report',
        reportVersionId: version.id,
        digest: version.blob_digest,
        requirementVersion: task.requirement_version,
        executionId: execution.id,
        generation: execution.generation,
      }),
    );
    if (expectedHash !== action.action_hash || request.action_hash !== action.action_hash) {
      throw new AfError('STATE_CONFLICT', 'approval is no longer valid: report, requirement or execution changed');
    }
    if (artifact.current_version !== version.version) {
      throw new AfError('STATE_CONFLICT', 'report version is not the latest; approval is invalid');
    }
    const already = db.read((d) => d.prepare('SELECT * FROM archives WHERE action_key=?').get(action.idempotency_key)) as any;
    if (already) {
      return {
        state: 'SUCCEEDED',
        archiveId: already.id,
        reportVersionId: already.report_version_id,
        manifestDigest: already.manifest_digest,
      };
    }

    const manifest = {
      taskId: task.id,
      reportVersionId: version.id,
      reportVersion: version.version,
      reportDigest: version.blob_digest,
      approvalRequestId: request.id,
      approvedBy: request.answered_by,
      approvedAt: request.answered_at,
      requirementVersion: task.requirement_version,
      findings: this.findingsWithEvidence(task.id).map((f) => ({
        findingId: f.id,
        key: f.key,
        title: f.title,
        evidenceRefs: f.evidenceRefs,
      })),
      createdAt: nowIso(),
    };
    const manifestBlob = blobs.putText(JSON.stringify(manifest, null, 2));
    const archiveId = newId('arc');
    const fileRelPath = path.join('tasks', task.id, 'archive', `report-v${version.version}-${version.id}.md`);

    await db.write(task.id, 'action.commit', (tx) => {
      const insert = tx.db
        .prepare(
          `INSERT OR IGNORE INTO archives (id, task_id, report_version_id, approval_id, manifest_digest, action_key, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?)`,
        )
        .run(archiveId, task.id, version.id, request.id, manifestBlob.digest, action.idempotency_key, nowIso());
      if (insert.changes !== 1) return;
      tx.db
        .prepare("UPDATE controlled_actions SET state='SUCCEEDED', result=?, updated_at=? WHERE id=? AND state='PENDING'")
        .run(JSON.stringify({ archiveId, manifestDigest: manifestBlob.digest, fileRelPath }), nowIso(), action.id);
      tx.db.prepare("UPDATE human_requests SET delivery_state='APPLIED' WHERE id=?").run(request.id);
      tx.db.prepare("UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?").run(nowIso(), task.id);
      tx.db
        .prepare(
          "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND plan_version=? AND assignee='user' AND status IN ('PENDING','READY','WAITING')",
        )
        .run(nowIso(), task.id, task.plan_version);
      tx.audit({
        type: 'action.committed',
        executionId: execution.id,
        actor: { type: 'af', id: 'af-core' },
        payload: { actionId: action.id, requestId: request.id, archiveId, manifestDigest: manifestBlob.digest },
      });
      tx.audit({
        type: 'report.archived',
        executionId: execution.id,
        actor: { type: 'af', id: 'af-core' },
        payload: { archiveId, reportVersionId: version.id, manifestDigest: manifestBlob.digest, fileRelPath },
      });
      tx.audit({
        type: 'task.updated',
        actor: { type: 'af', id: 'af-core' },
        payload: { status: 'DELIVERED', archiveId },
      });
    });

    const abs = path.join(taskFs.dataDir, fileRelPath);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, Buffer.from(this.services.blobs.read(version.blob_digest)));
    return {
      state: 'SUCCEEDED',
      archiveId,
      reportVersionId: version.id,
      manifestDigest: manifestBlob.digest,
      fileRelPath,
    };
  }

  /* ================================================================== *
   * Context & materials tools
   * ================================================================== */

  async readContext(execution: ExecutionRow) {
    const view = this.services.context.readForExecution(execution.id);
    const findings = this.findingsWithEvidence(execution.task_id).map((f) => ({
      findingId: f.id,
      key: f.key,
      title: f.title,
      statement: f.statement,
      state: f.state,
      evidenceRefs: f.evidenceRefs,
      evidence: f.evidence.map((e) => ({
        evidenceId: e.id,
        materialName: e.materialName,
        locator: e.locator,
        quote: e.quote,
      })),
    }));
    const results = this.services.db.read((db) =>
      db
        .prepare('SELECT id, execution_id, version, requirement_version, summary, unresolved, artifact_refs, review_state FROM execution_results WHERE task_id=? ORDER BY created_at')
        .all(execution.task_id),
    ) as any[];
    return {
      ...view,
      findings,
      results: results.map((r) => ({
        resultId: r.id,
        executionId: r.execution_id,
        version: r.version,
        requirementVersion: r.requirement_version,
        summary: r.summary,
        unresolved: JSON.parse(r.unresolved ?? '[]'),
        artifactRefs: JSON.parse(r.artifact_refs ?? '[]'),
        reviewState: r.review_state,
      })),
    };
  }

  async commitContext(execution: ExecutionRow, input: { key: string; value: string; sourceRefs?: string[]; baseContextVersion?: number }): Promise<{ entryId: string; version: number; contextVersion: number }> {
    this.assertRole(execution, MAIN_ROLE);
    if (!input.key?.trim() || !input.value?.trim()) throw new AfError('INVALID_INPUT', 'key and value are required');
    const result = await this.services.context.commitFact({
      taskId: execution.task_id,
      executionId: execution.id,
      actorId: execution.id,
      key: input.key,
      value: input.value,
      sourceRefs: input.sourceRefs ?? [],
      baseContextVersion: input.baseContextVersion,
    });
    await this.broadcastFact(execution.task_id, input.key, input.value, input.sourceRefs ?? [], execution.id);
    return result;
  }

  listMaterials(execution: ExecutionRow) {
    const all = this.services.materials.list(execution.task_id);
    const scope = this.materialScope(execution);
    if (scope === 'all') return all;
    return all.filter((m) => scope.includes(m.id));
  }

  readMaterial(execution: ExecutionRow, materialVersionId: string) {
    this.assertMaterialAccess(execution, materialVersionId);
    const { material, text, evidence } = this.services.materials.readText(execution.task_id, materialVersionId);
    return {
      materialVersionId: material.id,
      name: material.name,
      digest: material.blob_digest,
      text: clampText(text, 120_000),
      evidence: evidence.map((e) => ({ evidenceId: e.id, locator: JSON.parse(e.locator), quote: e.quote.slice(0, 500) })),
    };
  }

  parseTable(execution: ExecutionRow, materialVersionId: string) {
    this.assertMaterialAccess(execution, materialVersionId);
    const parsed = this.services.materials.parseTable(execution.task_id, materialVersionId);
    return {
      materialVersionId: parsed.material.id,
      name: parsed.material.name,
      digest: parsed.material.blob_digest,
      header: parsed.header,
      rows: parsed.rows,
    };
  }

  /* ================================================================== *
   * Snapshot access
   * ================================================================== */

  getSnapshot(user: UserContext, taskId: string): TaskSnapshot {
    const permissions = this.services.auth.permissionsFor({ id: user.id, name: user.name, permissions: user.permissions }, taskId);
    if (!permissions.includes('view') && !permissions.includes('audit')) {
      throw new AfError('FORBIDDEN', 'no access to this task');
    }
    const usage = this.services.usage.counts(taskId);
    const toolCallCount = (
      this.services.db.read((db) => db.prepare('SELECT COUNT(*) AS n FROM tool_calls WHERE task_id=?').get(taskId)) as { n: number }
    ).n;
    const manifest = this.scenarioFor(taskId).manifest;
    const limits = this.services.policy.limitsFor(manifest);
    return buildTaskSnapshot({
      db: this.services.db,
      taskId,
      permissions,
      usageCounts: usage,
      limits: {
        maxModelCalls: limits.maxModelCallsPerTask,
        maxModelTokens: limits.maxModelTokensPerTask,
        maxToolCallsPerExecution: limits.maxToolCallsPerExecution,
        maxParallelChildren: limits.maxParallelChildren,
      },
      toolCallCount,
      subjectId: user.id,
    });
  }

  /* ================================================================== *
   * RuntimeHost
   * ================================================================== */

  async buildLaunch(executionId: string): Promise<LaunchSpec> {
    const { config, taskFs, scenarios, auth } = this.services;
    const execution = this.loadExecution(executionId);
    const session = this.loadSession(execution.session_id);
    const task = this.loadTask(execution.task_id);
    const scenario = this.scenarioFor(execution.task_id);
    const manifest = scenario.manifest;
    const snapshotDir = taskFs.snapshotDir(execution.task_id, scenario.snapshotId);
    const allowedTools = safeParse<string[]>(execution.allowed_tools, []);
    const roleDecl = manifest.roles[execution.role];
    if (!roleDecl) throw new AfError('INTEGRITY', `scenario has no role ${execution.role}`);
    const rolePrompt = fs.readFileSync(path.join(snapshotDir, roleDecl.prompt), 'utf8');
    const knowledge = scenarios.knowledgeText(snapshotDir);
    const reportTemplate = execution.role === MAIN_ROLE ? scenarios.reportTemplate(snapshotDir) : undefined;
    const systemPrompt = buildSystemPrompt({
      role: execution.role,
      scenarioPrompt: rolePrompt,
      knowledge,
      toolList: allowedTools,
      reportTemplate,
      taskGoal: task.goal,
      extra: `当前 requirementVersion=${task.requirement_version}，contextVersion=${task.context_version}。执行 ID：${execution.id}。`,
    });
    const systemPromptPath = path.join(snapshotDir, `system-${execution.id}.md`);
    fs.writeFileSync(systemPromptPath, systemPrompt);

    const docker = config.runtime.backend === 'docker' && config.pi.mode === 'real';
    const container = { work: '/af/work', input: '/af/input', output: '/af/output', session: '/af/session', scenario: '/af/scenario' };

    taskFs.prepareRunDirs(execution.task_id, execution.id);
    taskFs.prepareSessionDir(execution.task_id, execution.session_id);
    if (docker) {
      // The worker runs as an unprivileged, different uid. Only the execution's
      // own work/output/session dirs are made writable and mounted.
      for (const dir of [
        taskFs.runWorkDir(execution.task_id, execution.id),
        taskFs.runOutputDir(execution.task_id, execution.id),
        taskFs.sessionDir(execution.task_id, execution.session_id),
      ]) {
        try {
          fs.chmodSync(dir, 0o777);
        } catch {
          /* host permissions are the operator's responsibility */
        }
      }
    }
    const materialIds = this.materialScope(execution);
    const materials = this.services.materials.list(execution.task_id).filter((m) => materialIds === 'all' || materialIds.includes(m.id));
    const materialManifest: Array<{ id: string; name: string; digest: string; path: string }> = [];
    for (const material of materials) {
      const safeName = `${material.id}-${material.name}`.replace(/[^\w.\-\u4e00-\u9fa5]/g, '_');
      const abs = path.join(taskFs.runInputDir(execution.task_id, execution.id), safeName);
      try {
        fs.writeFileSync(abs, this.services.blobs.read(material.blob_digest));
        materialManifest.push({
          id: material.id,
          name: material.name,
          digest: material.blob_digest,
          path: docker ? `${container.input}/${safeName}` : abs,
        });
      } catch {
        /* material tool access remains available via API */
      }
    }

    const token = auth.issueExecutionToken({
      taskId: execution.task_id,
      executionId: execution.id,
      generation: execution.generation,
      role: execution.role,
    });
    const sessionDir = taskFs.sessionDir(execution.task_id, execution.session_id);
    const workDir = taskFs.runWorkDir(execution.task_id, execution.id);
    const outputDir = taskFs.runOutputDir(execution.task_id, execution.id);
    const env: Record<string, string> = {
      AF_TASK_ID: execution.task_id,
      AF_EXECUTION_ID: execution.id,
      AF_ROLE: execution.role,
      AF_GENERATION: String(execution.generation),
      AF_INTERNAL_URL: `http://${docker ? config.runtime.afHost : '127.0.0.1'}:${config.http.internalPort}/internal`,
      AF_EXECUTION_TOKEN: token,
      AF_SESSION_DIR: docker ? container.session : sessionDir,
      AF_WORK_DIR: docker ? container.work : workDir,
      AF_OUTPUT_DIR: docker ? container.output : outputDir,
      AF_SCENARIO_DIR: docker ? container.scenario : snapshotDir,
      AF_TASK_GOAL: task.goal,
      AF_ALLOWED_TOOLS: allowedTools.map(piToolName).join(','),
      AF_MATERIALS: JSON.stringify(materialManifest),
      AF_SIM_MODE: config.pi.mode,
      AF_SIM_ROLE: execution.role,
      AF_MODEL_PROFILE: manifest.modelProfile,
      ...(docker
        ? Object.fromEntries(
            config.pi.passthroughEnv
              .filter((name) => process.env[name])
              .map((name) => [name, String(process.env[name])]),
          )
        : {}),
    };
    const baseMounts = [
      { source: taskFs.runInputDir(execution.task_id, execution.id), target: container.input, readOnly: true },
      { source: workDir, target: container.work, readOnly: false },
      { source: outputDir, target: container.output, readOnly: false },
      { source: sessionDir, target: container.session, readOnly: false },
      ...(docker ? [{ source: snapshotDir, target: container.scenario, readOnly: true }] : []),
    ];

    if (config.pi.mode === 'simulated') {
      const script = path.resolve(config.repoRoot, config.pi.fakePiScript);
      return {
        executionId,
        taskId: execution.task_id,
        role: execution.role,
        command: process.execPath,
        args: [script],
        cwd: workDir,
        env,
        mounts: baseMounts,
        containerName: `af-${execution.id}`,
      };
    }

    const profileName = task.model_profile ?? manifest.modelProfile;
    const profile = this.services.settings.profile(profileName) ?? this.services.settings.profile(manifest.modelProfile);
    const extensionPath = docker ? config.pi.containerExtensionPath : path.resolve(config.repoRoot, config.pi.extensionPath);
    const args: string[] = ['--mode', 'rpc', '--no-extensions', '-e', extensionPath];
    args.push('--no-skills');
    for (const skill of roleDecl.skills) {
      args.push('--skill', docker ? `${container.scenario}/${skill}` : path.join(snapshotDir, skill));
    }
    args.push('--no-context-files', '--no-prompt-templates', '--no-mcp', '--no-builtin-tools', '--no-approve');
    args.push('--tools', allowedTools.map(piToolName).join(','));
    args.push('--session-dir', docker ? container.session : sessionDir);
    args.push('--append-system-prompt', docker ? `${container.scenario}/system-${execution.id}.md` : systemPromptPath);
    if (profile) args.push('--provider', profile.provider, '--model', profile.name);

    return {
      executionId,
      taskId: execution.task_id,
      role: execution.role,
      command: config.pi.command,
      args,
      cwd: docker ? container.work : workDir,
      containerCwd: container.work,
      env,
      mounts: baseMounts,
      containerName: `af-${execution.id}`,
      image: this.services.config.runtime.dockerImage,
      network: this.services.config.runtime.dockerNetwork,
    };
  }

  async onAssistantMessage(executionId: string, message: any): Promise<void> {
    // Pi emits message_start/message_end for user messages too. Only assistant
    // output is conversation history; the user message is already persisted by
    // addUserMessage before it is handed to Pi.
    if (message?.role && message.role !== 'assistant') return;
    const text = extractMessageText(message);
    if (!text.trim()) return;
    const execution = this.loadExecution(executionId);
    await this.services.db.write(execution.task_id, 'message.assistant', (tx) => {
      const messageId = newId('msg');
      tx.db
        .prepare(
          `INSERT INTO messages (id, task_id, session_id, execution_id, sender, role, content, client_message_id, created_at)
           VALUES (?, ?, ?, ?, 'assistant', ?, ?, NULL, ?)`,
        )
        .run(messageId, execution.task_id, execution.session_id, execution.id, execution.role, text, nowIso());
      tx.audit({
        type: 'message.assistant',
        executionId,
        actor: { type: 'agent', id: executionId, role: execution.role },
        payload: { messageId, chars: text.length, preview: clampText(text, 300) },
      });
    });
  }

  onAssistantDelta(executionId: string, messageId: string, delta: string): void {
    const execution = this.services.db.read((db) => db.prepare('SELECT task_id FROM executions WHERE id=?').get(executionId)) as
      | { task_id: string }
      | undefined;
    if (!execution) return;
    this.services.hub.publishDelta(execution.task_id, { messageId, delta, executionId });
  }

  async onRunStart(executionId: string): Promise<void> {
    const execution = this.loadExecution(executionId);
    await this.services.db.write(execution.task_id, 'execution.running', (tx) => {
      const row = tx.db.prepare('SELECT run_state, deadline, role FROM executions WHERE id=?').get(executionId) as any;
      const deadline =
        row.role === MAIN_ROLE
          ? new Date(Date.now() + this.limitsFor(execution.task_id).executionTimeoutSeconds * 1000).toISOString()
          : row.deadline;
      tx.db.prepare("UPDATE executions SET run_state='RUNNING', deadline=?, updated_at=? WHERE id=?").run(deadline, nowIso(), executionId);
      if (row.run_state !== 'RUNNING') {
        tx.audit({
          type: 'execution.running',
          executionId,
          actor: { type: 'runtime', id: 'pi-runtime' },
          payload: { role: row.role },
        });
      }
    });
  }

  async onSettled(executionId: string, aborted: boolean): Promise<void> {
    const execution = this.loadExecution(executionId);
    await this.services.db.write(execution.task_id, 'execution.idle', (tx) => {
      const row = tx.db.prepare('SELECT run_state FROM executions WHERE id=?').get(executionId) as { run_state: string } | undefined;
      if (!row) return;
      tx.db.prepare("UPDATE executions SET run_state='IDLE', updated_at=? WHERE id=?").run(nowIso(), executionId);
      if (row.run_state !== 'IDLE') {
        tx.audit({
          type: 'execution.idle',
          executionId,
          actor: { type: 'runtime', id: 'pi-runtime' },
          payload: { aborted },
        });
      }
    });
    this.services.dispatcher.trigger();
  }

  async onDialogRequest(executionId: string, request: DialogRequest): Promise<void> {
    const execution = this.loadExecution(executionId);
    const match = /\[af:([a-zA-Z0-9_]+)\]/.exec(request.title ?? '');
    if (!match) {
      await this.services.runtime.respondDialog(executionId, request.id, { cancelled: true });
      await this.services.db.write(execution.task_id, 'dialog.unregistered', (tx) => {
        tx.audit({
          type: 'integrity.violation',
          executionId,
          actor: { type: 'runtime', id: 'pi-runtime' },
          payload: { reason: 'dialog request without AF marker', method: request.method, title: request.title ?? null },
        });
      });
      return;
    }
    const requestId = match[1];
    const human = this.services.human.get(requestId);
    if (!human || human.execution_id !== executionId || human.status !== 'PENDING') {
      await this.services.runtime.respondDialog(executionId, request.id, { cancelled: true });
      await this.services.db.write(execution.task_id, 'dialog.rejected', (tx) => {
        tx.audit({
          type: 'integrity.violation',
          executionId,
          actor: { type: 'runtime', id: 'pi-runtime' },
          payload: { reason: 'dialog does not match a pending request', requestId, title: request.title ?? null },
        });
      });
      return;
    }
    const bound = await this.services.db.write(execution.task_id, 'dialog.bind', (tx) => {
      const row = this.services.human.bindDialog(tx, { requestId, executionId, piDialogId: request.id });
      const runState = human.kind === 'approval' ? 'WAITING_APPROVAL' : 'WAITING_USER';
      tx.db.prepare('UPDATE executions SET run_state=?, updated_at=? WHERE id=?').run(runState, nowIso(), executionId);
      tx.audit({
        type: human.kind === 'approval' ? 'execution.waiting_approval' : 'execution.waiting_user',
        executionId,
        actor: { type: 'runtime', id: 'pi-runtime' },
        payload: { requestId, piDialogId: request.id },
      });
      return row;
    });
    // The user may have answered between request creation and dialog binding.
    const latest = this.services.human.get(requestId);
    if (bound.result.status !== 'PENDING' && latest?.answer) {
      const answer = JSON.parse(latest.answer) as { value?: string; decision?: string };
      const response =
        latest.kind === 'approval'
          ? { confirmed: answer.decision === 'approve' }
          : { value: String(answer.value ?? '') };
      await this.services.runtime.respondDialog(executionId, request.id, response);
      await this.services.db.write(execution.task_id, 'dialog.early-answer', (tx) => {
        tx.db.prepare("UPDATE human_requests SET delivery_state='APPLIED' WHERE id=?").run(requestId);
        tx.audit({
          type: 'dialog.acknowledged',
          executionId,
          actor: { type: 'runtime', id: 'pi-runtime' },
          payload: { requestId, reason: 'answer saved before dialog bound' },
        });
      });
    }
  }

  async onRuntimeToolEvent(
    executionId: string,
    event: { phase: 'start' | 'end'; toolName: string; toolCallId: string; isError?: boolean },
  ): Promise<void> {
    if (event.toolName.startsWith('af_')) return;
    const execution = this.loadExecution(executionId);
    await this.services.db.write(execution.task_id, 'policy.tool-event', (tx) => {
      tx.audit({
        type: 'policy.denied',
        executionId,
        actor: { type: 'runtime', id: 'pi-runtime' },
        payload: {
          reason: 'unregistered native tool execution detected',
          toolName: event.toolName,
          toolCallId: event.toolCallId,
          phase: event.phase,
        },
      });
    });
    await this.notifyMain(execution.task_id, 'anomaly', {
      message: `检测到未登记工具 ${event.toolName}，AF 已中止该执行。`,
      executionId,
    });
    await this.services.runtime.abort(executionId, 'unregistered tool');
  }

  async onUsage(executionId: string, usage: { input: number; output: number; cost: number }, callId: string): Promise<void> {
    const execution = this.loadExecution(executionId);
    this.services.usage.record({
      taskId: execution.task_id,
      executionId,
      modelCallId: callId,
      inputTokens: usage.input,
      outputTokens: usage.output,
      cost: usage.cost,
    });
    const limits = this.limitsFor(execution.task_id);
    const counts = this.services.usage.counts(execution.task_id);
    if (counts.modelCalls > limits.maxModelCallsPerTask || counts.inputTokens + counts.outputTokens > limits.maxModelTokensPerTask) {
      await this.services.db.write(execution.task_id, 'usage.blocked', (tx) => {
        tx.audit({
          type: 'usage.blocked',
          executionId,
          actor: { type: 'af', id: 'af-core' },
          payload: { modelCalls: counts.modelCalls, tokens: counts.inputTokens + counts.outputTokens, limits },
        });
      });
      await this.services.runtime.abort(executionId, 'model budget exhausted');
    }
  }

  async onProcessExit(executionId: string, info: { code: number | null; signal: string | null; intentional: boolean; stderrTail: string }): Promise<void> {
    const { db, human } = this.services;
    const execution = this.services.db.read((d) => d.prepare('SELECT * FROM executions WHERE id=?').get(executionId)) as
      | ExecutionRow
      | undefined;
    if (!execution) return;
    const task = this.loadTask(execution.task_id);
    if (info.intentional) {
      await db.write(execution.task_id, 'execution.exit', (tx) => {
        const res = tx.db
          .prepare("UPDATE executions SET cleanup_state='RELEASED', updated_at=? WHERE id=? AND cleanup_state!='RELEASED'")
          .run(nowIso(), executionId);
        if (res.changes === 1) {
          tx.audit({
            type: 'execution.released',
            executionId,
            actor: { type: 'runtime', id: 'pi-runtime' },
            payload: { reason: 'process stopped intentionally' },
          });
        }
      });
      return;
    }
    if (task.status === 'STOPPING' || task.status === 'STOPPED') return;
    const current = this.loadExecution(executionId);
    const abnormal = task.status !== 'DELIVERED' && ['ACTIVE', 'STARTING', 'SUBMITTED'].includes(current.status);
    if (abnormal) {
      await human.cancelForExecution({ taskId: execution.task_id, executionId, reason: 'Pi process exited unexpectedly' });
      await db.write(execution.task_id, 'execution.failed', (tx) => {
        const inFlight = tx.db
          .prepare("UPDATE tool_calls SET state='UNKNOWN', error=?, completed_at=? WHERE execution_id=? AND state='RUNNING'")
          .run('Pi process exited before the result was confirmed', nowIso(), executionId);
        if (inFlight.changes > 0) {
          tx.audit({
            type: 'action.unknown',
            executionId,
            actor: { type: 'runtime', id: 'pi-runtime' },
            payload: { reason: 'in-flight tool outcome unknown', toolCalls: inFlight.changes },
          });
        }
        tx.db
          .prepare("UPDATE executions SET status='FAILED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?")
          .run(nowIso(), executionId);
        tx.audit({
          type: 'execution.failed',
          executionId,
          actor: { type: 'runtime', id: 'pi-runtime' },
          payload: {
            reason: 'Pi process exited unexpectedly',
            exitCode: info.code,
            signal: info.signal,
            stderrTail: clampText(info.stderrTail, 2000),
          },
        });
      });
    }
    if (execution.role === MAIN_ROLE && task.status !== 'DELIVERED') {
      await db.write(execution.task_id, 'task.needs-attention', (tx) => {
        tx.db.prepare("UPDATE tasks SET status='NEEDS_ATTENTION', updated_at=? WHERE id=? AND status NOT IN ('STOPPED','DELIVERED')").run(nowIso(), execution.task_id);
        tx.audit({
          type: 'task.needs_attention',
          actor: { type: 'af', id: 'af-core' },
          payload: { reason: 'main execution exited', executionId },
        });
      });
    } else if (task.status !== 'DELIVERED') {
      await this.notifyMain(execution.task_id, 'anomaly', {
        message: `子执行 ${execution.role} 异常退出（code=${info.code}, signal=${info.signal}）。请决定是否重新委派。`,
        executionId,
      });
    }
  }

  async audit(executionId: string, type: any, actor: any, payload: Record<string, unknown>): Promise<void> {
    const execution = this.services.db.read((d) => d.prepare('SELECT task_id FROM executions WHERE id=?').get(executionId)) as
      | { task_id: string }
      | undefined;
    if (!execution) return;
    await this.services.db.write(execution.task_id, 'runtime.audit', (tx) => {
      tx.audit({ type, actor, executionId, payload });
    });
  }

  /* ================================================================== *
   * Helpers
   * ================================================================== */

  private async notifyMain(taskId: string, kind: DeliveryKind, payload: Record<string, unknown>): Promise<void> {
    const task = this.services.db.read((db) => db.prepare('SELECT status FROM tasks WHERE id=?').get(taskId)) as
      | { status: string }
      | undefined;
    if (!task || task.status === 'STOPPED' || task.status === 'STOPPING') return;
    const main = this.latestMainExecution(taskId);
    if (!main) return;
    await this.services.db.write(taskId, 'notify.main', (tx) => {
      enqueueDelivery(tx, {
        taskId,
        executionId: main.id,
        kind,
        payload,
        dedupeKey: `${kind}:${sha256(canonicalJson(payload)).slice(0, 16)}:${main.id}`,
      });
    });
    this.services.dispatcher.trigger();
  }

  private validateEvidence(taskId: string, evidenceRefs: string[]): void {
    if (evidenceRefs.length === 0) return;
    const rows = this.services.db.read((db) => {
      const stmt = db.prepare('SELECT id FROM evidence WHERE task_id=? AND id=?');
      return evidenceRefs.map((id) => stmt.get(taskId, id) as { id: string } | undefined);
    });
    const missing = evidenceRefs.filter((_, idx) => !rows[idx]);
    if (missing.length > 0) throw new AfError('INVALID_INPUT', `unknown evidence references: ${missing.join(', ')}`);
  }

  private findingsWithEvidence(taskId: string): Array<{
    id: string;
    key: string;
    title: string;
    statement: string;
    state: string;
    evidenceRefs: string[];
    evidence: Array<{ id: string; materialName: string; locator: Record<string, unknown>; quote: string; digest: string; materialVersionId: string }>;
  }> {
    const findings = this.services.db.read((db) =>
      db.prepare('SELECT * FROM findings WHERE task_id=? ORDER BY created_at').all(taskId),
    ) as any[];
    return findings.map((f) => {
      const refs: string[] = JSON.parse(f.evidence_refs ?? '[]');
      const evidence = refs.map((id) => {
        const ev = this.services.db.read((db) => db.prepare('SELECT * FROM evidence WHERE id=?').get(id)) as any;
        if (!ev) throw new AfError('INTEGRITY', `finding ${f.id} references missing evidence ${id}`);
        const material = this.services.db.read((db) =>
          db.prepare('SELECT name, artifact_id FROM artifact_versions WHERE id=?').get(ev.material_version_id),
        ) as { name: string; artifact_id: string } | undefined;
        return {
          id: ev.id,
          materialVersionId: ev.material_version_id,
          materialName: material?.name ?? 'unknown',
          locator: JSON.parse(ev.locator),
          quote: ev.quote,
          digest: ev.digest,
        };
      });
      return {
        id: f.id,
        key: f.key,
        title: f.title,
        statement: f.statement,
        state: f.state,
        evidenceRefs: refs,
        evidence,
      };
    });
  }

  private materialScope(execution: ExecutionRow): string[] | 'all' {
    if (execution.role === MAIN_ROLE) return 'all';
    const parsed = safeParse<string[] | 'all'>(execution.material_refs, 'all');
    if (parsed === 'all') return 'all';
    return Array.isArray(parsed) ? parsed : 'all';
  }

  private assertMaterialAccess(execution: ExecutionRow, materialVersionId: string): void {
    const material = this.services.materials.get(execution.task_id, materialVersionId);
    const scope = this.materialScope(execution);
    if (scope !== 'all' && !scope.includes(material.id)) {
      throw new AfError('FORBIDDEN', `material ${materialVersionId} is outside this execution's scope`);
    }
  }

  private assertRole(execution: ExecutionRow, role: string): void {
    if (execution.role !== role) throw new AfError('FORBIDDEN', `tool requires role ${role}`);
  }

  private requirePermission(user: UserContext, taskId: string, permission: Permission): void {
    this.services.auth.requireTaskPermission({ id: user.id, name: user.name, permissions: user.permissions }, taskId, permission);
  }

  loadExecution(executionId: string): ExecutionRow {
    const row = this.services.db.read((db) => db.prepare('SELECT * FROM executions WHERE id=?').get(executionId)) as
      | ExecutionRow
      | undefined;
    if (!row) throw new AfError('NOT_FOUND', `execution ${executionId} not found`);
    return row;
  }

  loadTask(taskId: string) {
    const row = this.services.db.read((db) => db.prepare('SELECT * FROM tasks WHERE id=?').get(taskId)) as any;
    if (!row) throw new AfError('NOT_FOUND', `task ${taskId} not found`);
    return {
      ...row,
      status: row.status as TaskStatus,
      requirement_version: row.requirement_version as number,
      context_version: row.context_version as number,
      plan_version: row.plan_version as number,
      stop_epoch: row.stop_epoch as number,
      event_seq: row.event_seq as number,
    };
  }

  loadSession(sessionId: string) {
    const row = this.services.db.read((db) => db.prepare('SELECT * FROM agent_sessions WHERE id=?').get(sessionId)) as any;
    if (!row) throw new AfError('NOT_FOUND', `session ${sessionId} not found`);
    return row;
  }

  latestMainExecution(taskId: string): ExecutionRow | null {
    const row = this.services.db.read((db) =>
      db.prepare("SELECT * FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1").get(taskId),
    ) as ExecutionRow | undefined;
    return row ?? null;
  }

  mainExecutionId(taskId: string): string {
    const row = this.latestMainExecution(taskId);
    if (!row) throw new AfError('STATE_CONFLICT', 'task has no main execution');
    return row.id;
  }

  activeExecutions(taskId: string): ExecutionRow[] {
    return this.services.db.read((db) =>
      db
        .prepare(
          "SELECT * FROM executions WHERE task_id=? AND status IN ('CREATED','STARTING','ACTIVE','SUBMITTED') AND cleanup_state!='RELEASED' ORDER BY created_at",
        )
        .all(taskId),
    ) as ExecutionRow[];
  }

  scenarioFor(taskId: string): {
    snapshotId: string;
    digest: string;
    manifest: ReturnType<typeof scenarioSnapshotInfo>['manifest'];
    version: string;
    scenarioId: string;
  } {
    const task = this.services.db.read((db) => db.prepare('SELECT scenario_snapshot_id FROM tasks WHERE id=?').get(taskId)) as
      | { scenario_snapshot_id: string }
      | undefined;
    if (!task) throw new AfError('NOT_FOUND', 'task not found');
    const row = this.services.db.read((db) => db.prepare('SELECT * FROM scenario_snapshots WHERE id=?').get(task.scenario_snapshot_id)) as any;
    if (!row) throw new AfError('INTEGRITY', 'scenario snapshot missing');
    const info = scenarioSnapshotInfo(row);
    return {
      snapshotId: info.id,
      digest: info.digest,
      manifest: info.manifest,
      version: info.version,
      scenarioId: info.scenarioId,
    };
  }

  limitsFor(taskId: string) {
    return this.services.policy.limitsFor(this.scenarioFor(taskId).manifest);
  }

  private getPlan(taskId: string, version: number): { version: number; nodes: PlanNodeView[] } {
    const nodes = this.services.db.read((db) =>
      db.prepare('SELECT * FROM plan_nodes WHERE task_id=? AND plan_version=? ORDER BY rowid').all(taskId, version),
    ) as any[];
    return {
      version,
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
}

function detectCycle(nodes: Array<{ nodeId: string; deps?: string[] }>): void {
  const deps = new Map(nodes.map((n) => [n.nodeId, n.deps ?? []]));
  const state = new Map<string, 0 | 1 | 2>();
  const visit = (id: string, stack: string[]): void => {
    const s = state.get(id) ?? 0;
    if (s === 1) throw new AfError('INVALID_INPUT', `plan has a dependency cycle: ${[...stack, id].join(' -> ')}`);
    if (s === 2) return;
    state.set(id, 1);
    for (const dep of deps.get(id) ?? []) visit(dep, [...stack, id]);
    state.set(id, 2);
  };
  for (const node of nodes) visit(node.nodeId, []);
}

function policyFor(config: any, manifest: any) {
  const base = config.policies.limits;
  const scenario = manifest.limits ?? {};
  return {
    executionTimeoutSeconds: Math.min(base.executionTimeoutSeconds, scenario.executionTimeoutSeconds ?? base.executionTimeoutSeconds),
    requestTimeoutSeconds: Math.min(base.requestTimeoutSeconds, scenario.requestTimeoutSeconds ?? base.requestTimeoutSeconds),
  };
}

function safeParse<T>(raw: string | null | undefined, fallback: T): T {
  if (!raw) return fallback;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

function extractMessageText(message: any): string {
  if (!message) return '';
  if (typeof message.content === 'string') return message.content;
  if (!Array.isArray(message.content)) return '';
  return message.content
    .map((block: any) => {
      if (typeof block === 'string') return block;
      if (block?.type === 'text') return block.text ?? '';
      return '';
    })
    .filter(Boolean)
    .join('\n');
}

function toRenderFinding(finding: {
  id: string;
  key: string;
  title: string;
  statement: string;
  evidence: Array<{ id: string; materialName: string; locator: Record<string, unknown>; quote: string; digest: string }>;
}): RenderFinding {
  return {
    id: finding.id,
    key: finding.key,
    title: finding.title,
    statement: finding.statement,
    evidence: finding.evidence.map((e) => ({
      id: e.id,
      materialName: e.materialName,
      locator: e.locator,
      quote: e.quote,
      digest: e.digest,
    })),
  };
}

/** Fields used by the runtime host for deadline bookkeeping. */
export type { ExecutionRow };
