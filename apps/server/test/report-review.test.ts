import fs from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { startTestServer, type TestServer } from './helpers';

let server: TestServer;
const retainedDirs: string[] = [];
beforeEach(async () => {
  server = await startTestServer();
  // Exercise real message persistence while controlling when the next report is produced.
  vi.spyOn(server.services.dispatcher, 'tick').mockResolvedValue();
});
afterEach(async () => {
  await server.close();
  vi.restoreAllMocks();
  for (const dir of retainedDirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

async function setupReport() {
  const client = server.client();
  await client.login();
  const task = await client.createTask();
  const taskId = task.task.id;
  const render = async () => {
    const main = (await client.snapshot(taskId)).executions.filter((e: any) => e.role === 'main').at(-1);
    return server.services.coordinator.renderReport(server.services.coordinator.loadExecution(main.id), {
      title: '复核流程测试报告',
      sections: [{ key: 'missing', title: '待补充', body: '需补充完整年度资料。', findingIds: [], status: 'pending' }],
      allowUnreviewedResults: false,
    });
  };
  const first = await render();
  const confirm = (versionId: string) => client.request('/api/tasks/' + taskId + '/report/confirm', {
    method: 'POST', json: { reportVersionId: versionId },
  });
  return { client, taskId, render, first, confirm };
}

describe('report review lifecycle', () => {
  it('retires the old review on new feedback, survives a restart, and reopens only for a new version', async () => {
    const { client, taskId, first, confirm } = await setupReport();
    expect((await client.snapshot(taskId)).reportReview).toEqual({ versionId: first.artifactVersionId, state: 'pending' });
    await client.send(taskId, '请按 2025 年重新评估');
    const reviewing = await client.snapshot(taskId);
    expect(reviewing.task.status).toBe('ACTIVE');
    expect(reviewing.reportReview).toEqual({ versionId: first.artifactVersionId, state: 'superseded' });
    const rejected = await confirm(first.artifactVersionId);
    expect(rejected.status).toBe(409);
    expect(rejected.data.code).toBe('STATE_CONFLICT');
    expect((await client.artifacts(taskId, first.artifactVersionId)).status).toBe(200);

    const dataDir = server.dataDir;
    retainedDirs.push(dataDir);
    await server.close({ keepData: true });
    server = await startTestServer({}, dataDir);
    vi.spyOn(server.services.dispatcher, 'tick').mockResolvedValue();
    const restoredClient = server.client(); await restoredClient.login();
    expect((await restoredClient.snapshot(taskId)).reportReview.state).toBe('superseded');
    // The old client points at the previous port; render through the restored service.
    const main = (await restoredClient.snapshot(taskId)).executions.filter((e: any) => e.role === 'main').at(-1);
    const next = await server.services.coordinator.renderReport(server.services.coordinator.loadExecution(main.id), {
      title: '2025 年修订版', sections: [], allowUnreviewedResults: false,
    });
    expect((await restoredClient.snapshot(taskId)).reportReview).toEqual({ versionId: next.artifactVersionId, state: 'pending' });
    expect((await restoredClient.request('/api/tasks/' + taskId + '/report/confirm', {
      method: 'POST', json: { reportVersionId: first.artifactVersionId },
    })).status).toBe(409);
    expect((await restoredClient.request('/api/tasks/' + taskId + '/report/confirm', {
      method: 'POST', json: { reportVersionId: next.artifactVersionId },
    })).status).toBe(200);

  });

  it('binds confirmation to a version and treats repeated confirmation idempotently', async () => {
    const { client, taskId, first, confirm, render } = await setupReport();
    expect((await client.request('/api/tasks/' + taskId + '/report/confirm', { method: 'POST' })).status).toBe(400);
    expect((await confirm(first.artifactVersionId)).status).toBe(200);
    expect((await confirm(first.artifactVersionId)).status).toBe(200);
    const confirmed = await client.snapshot(taskId);
    expect(confirmed.reportReview.state).toBe('confirmed');
    expect(confirmed.audit.filter((e: any) => e.type === 'report.confirmed')).toHaveLength(1);
    await client.send(taskId, '再补充一个年度对比');
    expect((await confirm(first.artifactVersionId)).status).toBe(409);
    const next = await render();
    expect((await confirm(first.artifactVersionId)).data.code).toBe('VERSION_CONFLICT');
    expect((await confirm(next.artifactVersionId)).status).toBe(200);
  });

  it('does not retire a report on rejected input, and uses event ordering when timestamps match', async () => {
    const { client, taskId, first, confirm } = await setupReport();
    expect((await client.request('/api/tasks/' + taskId + '/messages', { method: 'POST', json: { content: '' } })).status).toBe(400);
    expect((await client.snapshot(taskId)).reportReview.state).toBe('pending');
    await client.send(taskId, '修改意见');
    server.services.db.raw.prepare(
      "UPDATE messages SET created_at=(SELECT created_at FROM artifact_versions WHERE id=?) WHERE task_id=? AND sender='user'",
    ).run(first.artifactVersionId, taskId);
    expect((await client.snapshot(taskId)).reportReview.state).toBe('superseded');
    expect((await confirm(first.artifactVersionId)).status).toBe(409);
  });
});

describe('review status reconciliation', () => {
  it('does not restore REVIEWING from an obsolete report when the main agent is recovered', async () => {
    const { client, taskId } = await setupReport();
    await client.send(taskId, '根据 2025 年重新评估');
    vi.spyOn(server.services.runtime, 'startExecution').mockResolvedValue();
    const response = await client.request(`/api/tasks/${taskId}/recover`, { method: 'POST' });
    expect(response.status).toBe(200);
    expect((await client.snapshot(taskId)).task.status).toBe('ACTIVE');
    expect((await client.snapshot(taskId)).reportReview.state).toBe('superseded');
  });

  it('repairs historical stale review badges without reopening or confirming a report', async () => {
    const { client, taskId } = await setupReport();
    await client.send(taskId, '修改期间');
    server.services.db.raw.prepare("UPDATE tasks SET status='REVIEWING' WHERE id=?").run(taskId);
    const { reconcileReportReviewStatuses } = await import('../src/core/report-review');
    await reconcileReportReviewStatuses(server.services.db);
    const snapshot = await client.snapshot(taskId);
    expect(snapshot.task.status).not.toBe('REVIEWING');
    expect(snapshot.reportReview.state).toBe('superseded');
    expect(snapshot.audit.some((event: any) => event.type === 'report.confirmed')).toBe(false);
    const count = snapshot.audit.length;
    await reconcileReportReviewStatuses(server.services.db);
    expect((await client.snapshot(taskId)).audit.length).toBe(count);
  });
});
