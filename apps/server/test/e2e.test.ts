import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { startTestServer, driveToDelivered, sleep, type TestServer } from './helpers';

let server: TestServer;
let manager: ReturnType<TestServer['client']>;

beforeAll(async () => {
  server = await startTestServer();
  manager = server.client('user_manager');
  await manager.login();
});

afterAll(async () => {
  await server.close();
});

describe('bank-credit end-to-end', () => {
  let taskId = '';
  let delivered: any;

  it('runs the full journey: plan → delegate → question → follow-up → review → report → approval → archive', async () => {
    const created = await manager.createTask();
    taskId = created.task.id;
    expect(created.scenario.id).toBe('bank-credit');

    const result = await driveToDelivered(manager, taskId, { followUp: true });
    delivered = result.snap;
    expect(delivered.task.status).toBe('DELIVERED');

    // plan, two child executions, main execution
    expect(delivered.plan.nodes.length).toBe(5);
    expect(delivered.plan.nodes.every((n: any) => n.status === 'DONE')).toBe(true);
    const roles = delivered.executions.map((e: any) => e.role).sort();
    expect(roles).toEqual(['business-risk', 'financial', 'main']);
    expect(delivered.executions.filter((e: any) => e.role !== 'main').every((e: any) => e.cleanupState === 'RELEASED')).toBe(true);

    // answers and reviews
    const question = delivered.requests.find((r: any) => r.kind === 'question');
    const approval = delivered.requests.find((r: any) => r.kind === 'approval');
    expect(question.status).toBe('ANSWERED');
    expect(question.answer.value).toContain('审计报告');
    expect(approval.status).toBe('ANSWERED');
    expect(approval.answer.decision).toBe('approve');
    expect(delivered.results.length).toBe(2);
    expect(delivered.results.every((r: any) => r.reviewState === 'ACCEPTED')).toBe(true);

    // context fact was committed and requirement version advanced by the follow-up
    expect(delivered.task.contextVersion).toBeGreaterThanOrEqual(1);
    expect(delivered.task.requirementVersion).toBeGreaterThanOrEqual(2);

    // report artifact with template sections and evidence appendix
    const report = delivered.artifacts.find((a: any) => a.kind === 'report');
    expect(report).toBeTruthy();
    const version = report.versions[report.versions.length - 1];
    const download = await manager.artifacts(taskId, version.id);
    expect(download.status).toBe(200);
    expect(download.text).toContain('13,950');
    expect(download.text).toContain('资产负债率');
    expect(download.text).toContain('依据附录');
    expect(download.text).toContain('待补充材料与待确认事项');
    expect(version.meta.sections.map((s: any) => s.key)).toEqual(['company', 'business', 'financial', 'risks', 'missing']);

    // exactly one archive, linked to the approved report version and approver
    const archives = await manager.request(`/api/tasks/${taskId}/archives`);
    expect(archives.data.archives.length).toBe(1);
    expect(archives.data.archives[0].report_version_id).toBe(version.id);

    // findings are confirmed and lineage can reach material + locator
    expect(delivered.findings.length).toBeGreaterThanOrEqual(8);
    expect(delivered.findings.every((f: any) => f.state === 'CONFIRMED')).toBe(true);
    const riskFinding = delivered.findings.find((f: any) => /risk-guarantee|担保/.test(`${f.key} ${f.title}`));
    const lineage = await manager.request(`/api/tasks/${taskId}/findings/${riskFinding.id}/lineage`);
    expect(lineage.status).toBe(200);
    expect(lineage.data.evidence.length).toBeGreaterThan(0);
    expect(lineage.data.evidence[0].material.name).toBeTruthy();
    expect(lineage.data.evidence[0].locator.type).toBe('text');
    expect(lineage.data.execution.role).toBe('business-risk');

    // audit contains the governance trail
    const audit = await manager.request(`/api/tasks/${taskId}/audit?limit=1000`);
    const types = new Set(audit.data.events.map((e: any) => e.type));
    for (const type of ['task.created', 'plan.updated', 'execution.created', 'tool.started', 'tool.completed', 'context.committed', 'result.submitted', 'result.reviewed', 'report.rendered', 'action.prepared', 'action.approved', 'action.committed', 'report.archived', 'execution.released']) {
      expect(types.has(type), `missing audit event ${type}`).toBe(true);
    }

    // audit export is verifiable
    const exported = await manager.request(`/api/tasks/${taskId}/audit-exports`, { method: 'POST' });
    expect(exported.status).toBe(200);
    expect(exported.data.files.length).toBeGreaterThanOrEqual(5);
    expect(exported.data.manifestDigest).toMatch(/^[0-9a-f]{64}$/);
    const manifest = await manager.request(`/api/tasks/${taskId}/exports/${exported.data.exportId}`);
    expect(manifest.data.auditEvents).toBeGreaterThan(50);
    expect(manifest.data.archives).toBe(1);
  });

  it('streams committed events over SSE with resumable sequence ids', async () => {
    const controller = new AbortController();
    const res = await fetch(`${server.baseUrl}/api/tasks/${taskId}/events?after=0`, {
      headers: { cookie: (manager as any).cookie },
      signal: controller.signal,
    });
    expect(res.status).toBe(200);
    const reader = res.body!.getReader();
    let text = '';
    const deadline = Date.now() + 5000;
    while (Date.now() < deadline && (!text.includes('event: af.event') || !text.includes('id: '))) {
      const { value, done } = await reader.read();
      if (done) break;
      text += Buffer.from(value).toString('utf8');
    }
    controller.abort();
    expect(text).toContain('event: ready');
    expect(text).toContain('event: af.event');
    expect(text).toMatch(/id: \d+/);
  });

  it('is idempotent for duplicate answers and does not archive twice', async () => {
    const approval = delivered.requests.find((r: any) => r.kind === 'approval');
    const duplicate = await manager.answer(taskId, approval.id, { decision: 'approve' }, 'ans-archive-duplicate');
    expect([200, 409]).toContain(duplicate.status);
    const archives = await manager.request(`/api/tasks/${taskId}/archives`);
    expect(archives.data.archives.length).toBe(1);
  });

  it('answers evidence questions after delivery from the original main session', async () => {
    const before = (await manager.snapshot(taskId)).messages.filter((m: any) => m.sender === 'assistant').length;
    await manager.send(taskId, '这项风险依据是什么？');
    const snap = await manager.waitFor(
      taskId,
      (s) => s.messages.filter((m: any) => m.sender === 'assistant').length > before,
      30_000,
      'follow-up answer',
    );
    const answer = snap.messages.filter((m: any) => m.sender === 'assistant').slice(-1)[0];
    expect(answer.content).toContain('来源');
    expect(answer.content).toContain('企业基本资料');
    expect(snap.messages.filter((m: any) => m.sender === 'user').length).toBeGreaterThanOrEqual(3);
  });

  it('denies task access and approvals to users without task_access', async () => {
    const outsider = server.client('user_outsider');
    await outsider.login();
    const view = await outsider.request(`/api/tasks/${taskId}`);
    expect(view.status).toBe(403);
    expect(view.data.code).toBe('FORBIDDEN');
    const approval = delivered.requests.find((r: any) => r.kind === 'approval');
    const approve = await outsider.answer(taskId, approval.id, { decision: 'approve' });
    expect(approve.status).toBe(403);
  });

  it('does not archive when the user rejects the approval and keeps the draft', async () => {
    const created = await manager.createTask('拒批测试任务');
    const taskId2 = created.task.id;
    await manager.uploadSamples(taskId2);
    await manager.send(taskId2, '根据材料生成信贷调查报告。');
    const question = await manager.pending(taskId2, 'question');
    await manager.answer(taskId2, question.id, { value: '采用审计报告（13,950万元）' }, 'ans-reject-q');
    const approval = await manager.pending(taskId2, 'approval');
    const rejected = await manager.answer(taskId2, approval.id, { decision: 'reject', note: '需要补充担保材料' }, 'ans-reject-a');
    expect(rejected.status).toBe(200);

    const snap = await manager.waitFor(
      taskId2,
      (s) => s.requests.some((r: any) => r.kind === 'approval' && r.status === 'REJECTED'),
      30_000,
      'rejection',
    );
    expect(snap.task.status).toBe('REVIEWING');
    const archives = await manager.request(`/api/tasks/${taskId2}/archives`);
    expect(archives.data.archives.length).toBe(0);
    const report = snap.artifacts.find((a: any) => a.kind === 'report');
    expect(report).toBeTruthy();
    const audit = await manager.request(`/api/tasks/${taskId2}/audit?type=action.rejected`);
    expect(audit.data.events.length).toBe(1);
  });

  it('stops execution, cancels waiting cards and blocks new actions', async () => {
    const created = await manager.createTask('停止测试任务');
    const taskId3 = created.task.id;
    await manager.uploadSamples(taskId3);
    await manager.send(taskId3, '根据材料生成信贷调查报告。');
    await manager.pending(taskId3, 'question');
    const stopped = await manager.request(`/api/tasks/${taskId3}/stop`, { method: 'POST' });
    expect(stopped.status).toBe(200);
    const snap = await manager.waitFor(taskId3, (s) => s.task.status === 'STOPPED', 20_000, 'stopped');
    expect(snap.requests.every((r: any) => ['CANCELLED', 'STALE', 'EXPIRED'].includes(r.status))).toBe(true);
    expect(snap.executions.every((e: any) => e.status === 'STOPPED' || e.status === 'FAILED' || e.cleanupState === 'RELEASED')).toBe(true);

    const toolCallsBefore = snap.usage.toolCalls;
    const send = await manager.request(`/api/tasks/${taskId3}/messages`, { method: 'POST', json: { content: '继续' } });
    expect(send.status).toBe(409);
    expect(send.data.code).toBe('STOPPED');
    await sleep(800);
    const after = await manager.snapshot(taskId3);
    expect(after.usage.toolCalls).toBe(toolCallsBefore);
  });
});

describe('budget governance', () => {
  let budgetServer: TestServer;
  beforeAll(async () => {
    budgetServer = await startTestServer({ policies: { limits: { maxToolCallsPerExecution: 2 } } });
  });
  afterAll(async () => {
    await budgetServer.close();
  });

  it('blocks tool calls beyond the per-execution budget and records the denial', async () => {
    const client = budgetServer.client('user_manager');
    await client.login();
    const created = await client.createTask('额度测试任务');
    const taskId = created.task.id;
    await client.uploadSamples(taskId);
    await client.send(taskId, '根据材料生成信贷调查报告。');
    let events: any[] = [];
    for (let i = 0; i < 60; i++) {
      const res = await client.request(`/api/tasks/${taskId}/audit?type=tool.failed&limit=200`);
      events = res.data?.events ?? [];
      if (events.some((e: any) => e.payload.code === 'BUDGET_EXCEEDED')) break;
      await sleep(250);
    }
    expect(events.some((e: any) => e.payload.code === 'BUDGET_EXCEEDED')).toBe(true);
    const snap = await client.snapshot(taskId);
    expect(snap.executions.filter((e: any) => e.role !== 'main').length).toBe(0);
    expect(snap.task.status).not.toBe('DELIVERED');
    const archived = await client.request(`/api/tasks/${taskId}/archives`);
    expect(archived.data.archives.length).toBe(0);
  });
});

describe('persistence and restart', () => {
  it('keeps materials, audit, evidence and archives readable after a server restart', async () => {
    const first = await startTestServer();
    const client = first.client('user_manager');
    await client.login();
    const created = await client.createTask('重启持久化任务');
    const taskId = created.task.id;
    const { snap } = await driveToDelivered(client, taskId);
    const report = snap.artifacts.find((a: any) => a.kind === 'report');
    const versionId = report.versions[report.versions.length - 1].id;
    const dataDir = first.dataDir;
    await first.close({ keepData: true });

    const second = await startTestServer({}, dataDir);
    try {
      const client2 = second.client('user_manager');
      await client2.login();
      const restored = await client2.snapshot(taskId);
      expect(restored.task.status).toBe('DELIVERED');
      expect(restored.artifacts.find((a: any) => a.kind === 'report')).toBeTruthy();
      expect(restored.findings.length).toBeGreaterThan(0);
      const report2 = await client2.artifacts(taskId, versionId);
      expect(report2.status).toBe(200);
      expect(report2.text).toContain('13,950');
      const archives = await client2.request(`/api/tasks/${taskId}/archives`);
      expect(archives.data.archives.length).toBe(1);
      const audit = await client2.request(`/api/tasks/${taskId}/audit?limit=1000`);
      expect(audit.data.events.length).toBeGreaterThan(50);
      expect(audit.data.events.some((e: any) => e.type === 'report.archived')).toBe(true);
      // A new main execution can be started for the delivered task without
      // altering the stored report or audit history.
      const before = restored.messages.length;
      await client2.send(taskId, '这项风险依据是什么？');
      const answered = await client2.waitFor(
        taskId,
        (s) => s.messages.filter((m: any) => m.sender === 'assistant').length > 0 && s.messages.length > before,
        30_000,
        'post-restart answer',
      );
      expect(answered.task.status).toBe('DELIVERED');
    } finally {
      await second.close();
      (await import('node:fs')).rmSync(dataDir, { recursive: true, force: true });
    }
  });
});
