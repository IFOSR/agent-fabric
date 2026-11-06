import { afterEach, describe, expect, it, vi } from 'vitest';
import { startTestServer, type TestServer } from './helpers';
import { loadConfig } from '../src/config';
import { documentPage } from '../src/web/document-page';
import * as network from '../src/web/ssrf';
import { searchWeb } from '../src/web/search';
import path from 'node:path';

let server: TestServer | undefined;
afterEach(async () => { vi.restoreAllMocks(); await server?.close(); server = undefined; });

async function task() {
  server = await startTestServer();
  const client = server.client();
  await client.login();
  const snapshot = await client.createTask();
  await client.uploadSamples(snapshot.task.id);
  return { server, client, taskId: snapshot.task.id, main: server.services.coordinator.latestMainExecution(snapshot.task.id)! };
}

describe('research without lifetime quotas', () => {
  it('discards old numeric budgets and ignores old scenario caps', () => {
    const config = loadConfig({ repoRoot: path.resolve(__dirname, '../../..'), overrides: {
      policies: { limits: { maxModelCallsPerTask: 1, maxModelTokensPerTask: 1, maxToolCallsPerExecution: 1, maxToolCallsPerTask: 1, executionTimeoutSeconds: 1, requestTimeoutSeconds: 1 } },
      web: { maxSearchesPerExecution: 1, maxFetchesPerExecution: 1, maxSearchesPerTask: 1, maxFetchesPerTask: 1 },
    } as any });
    expect(config.policies.limits).toMatchObject({ maxParallelChildren: 10, maxModelCallsPerTask: null, maxModelTokensPerTask: null, maxToolCallsPerExecution: null, maxToolCallsPerTask: null, executionTimeoutSeconds: null, requestTimeoutSeconds: null });
    expect(config.web).toMatchObject({ maxSearchesPerExecution: null, maxFetchesPerExecution: null, maxSearchesPerTask: null, maxFetchesPerTask: null });
  });

  it('records large token usage without aborting and accepts tools past an old deadline', async () => {
    const { server, main } = await task();
    const abort = vi.spyOn(server.services.runtime, 'abort');
    await server.services.coordinator.onUsage(main.id, { input: 10_000_000, output: 100_000, cost: 1 }, 'large-call');
    expect(abort).not.toHaveBeenCalled();
    await server.services.db.write(main.task_id, 'test.old-deadline', (tx) => {
      server.services.policy.assertToolBudget(tx, { ...main, deadline: '2000-01-01T00:00:00.000Z' }, server!.config.policies.limits);
    });
    expect(server.services.usage.counts(main.task_id).inputTokens).toBe(10_000_000);
  });
});

describe('document access', () => {
  it('can reconstruct long lines and Unicode documents without missing a suffix', () => {
    const text = 'A'.repeat(120_003) + '😀'.repeat(3001) + '\n母公司指标：123456\n' + 'Z'.repeat(9000);
    let offset = 0;
    let reconstructed = '';
    do {
      const page = documentPage(text, { offset, maxChars: 1001 });
      expect(page.chunks.map((chunk) => chunk.quote).join('')).toBe(page.excerpt);
      reconstructed += page.excerpt;
      if (page.nextOffset === null) break;
      expect(page.nextOffset).toBeGreaterThan(offset);
      offset = page.nextOffset;
    } while (true);
    expect(reconstructed).toBe(text);
    const focused = documentPage(text, { focus: ['母公司指标'], maxChars: 1000 });
    expect(focused.excerpt).toContain('123456');
    expect(focused.returnedChars).toBeLessThanOrEqual(1000);
  });

  it('reuses web downloads, reads the full cached tail with evidence, and refreshes explicitly', async () => {
    const { server, main, client } = await task();
    const text = '年报正文\n' + Array.from({ length: 30_000 }, (_, i) => `年度经营情况 ${i}\n`).join('') + '母公司净利润：123456';
    const fetch = vi.spyOn(network, 'safeFetch').mockResolvedValue({ finalUrl: 'https://example.com/annual', bytes: Buffer.from(text), contentType: 'text/plain', status: 200 });
    const first = await server.services.web.fetch(main, { url: 'https://example.com/annual', maxChars: 1000 });
    const second = await server.services.web.fetch(main, { url: 'https://example.com/annual', focus: ['母公司净利润'] });
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(second.cached).toBe(true);
    expect(second.sourceArtifactVersionId).toBe(first.sourceArtifactVersionId);
    expect(second.excerpt).toContain('123456');
    const tail = await server.services.coordinator.readMaterial(main, first.sourceArtifactVersionId, { offset: text.length - 30 });
    expect(tail.text).toBe(text.slice(text.length - 30));
    expect(tail.nextOffset).toBeNull();
    expect(tail.evidence.at(-1)?.quote).toContain('123456');
    const updated = await server.services.web.fetch(main, { url: 'https://example.com/annual', refresh: true });
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(updated.sourceArtifactVersionId).not.toBe(first.sourceArtifactVersionId);
    const other = await client.createTask('另一任务');
    const otherMain = server.services.coordinator.latestMainExecution(other.task.id)!;
    expect(() => server.services.coordinator.readMaterial(otherMain, first.sourceArtifactVersionId)).toThrow('another task');
  });

  it('exposes search pages with distinct provider offsets', async () => {
    const fetch = vi.spyOn(network, 'safeFetch').mockResolvedValue({ finalUrl: 'https://www.bing.com', bytes: Buffer.from('<li class="b_algo"><h2><a href="https://example.com">source</a></h2></li>'), contentType: 'text/html', status: 200 });
    const result = await searchWeb('annual report', { limit: 20, page: 3, timeoutMs: 1000, maxBytes: 10_000 });
    const url = new URL(fetch.mock.calls[0][0]);
    expect(url.searchParams.get('first')).toBe('41');
    expect(url.searchParams.get('count')).toBe('20');
    expect(result[0].rank).toBe(41);
  });
});

describe('durable child queue', () => {
  it('runs ten children, queues the eleventh, and frees released historical slots', async () => {
    const { server, main, taskId } = await task();
    const coordinator = server.services.coordinator;
    const originalDrain = coordinator.drainExecutionQueue.bind(coordinator);
    vi.spyOn(coordinator, 'drainExecutionQueue').mockResolvedValue();
    const start = vi.spyOn(server.services.runtime, 'startExecution').mockResolvedValue();
    await coordinator.commitPlan(main, { nodes: Array.from({ length: 11 }, (_, i) => ({ nodeId: `node-${i}`, title: `part ${i}`, assignee: 'financial', deps: [] })) });
    const children: string[] = [];
    for (let i = 0; i < 11; i++) children.push((await coordinator.delegate(main, { nodeId: `node-${i}`, role: 'financial', goal: 'review financial evidence' })).executionId);
    await originalDrain();
    expect(start).toHaveBeenCalledTimes(10);
    expect(coordinator.loadExecution(children[10]).status).toBe('QUEUED');
    await server.services.db.write(taskId, 'test.accept', (tx) => {
      tx.db.prepare("UPDATE executions SET status='ACCEPTED', cleanup_state='RELEASED' WHERE id=?").run(children[0]);
    });
    await originalDrain();
    expect(start).toHaveBeenCalledTimes(11);
    expect(coordinator.loadExecution(children[10]).status).toBe('ACTIVE');
    expect(server.services.db.read((db) => db.prepare('SELECT COUNT(*) AS n FROM execution_queue').get())).toEqual({ n: 0 });
  });

  it('preserves queued work over startup recovery and cancels it when the task stops', async () => {
    const { server, main, client, taskId } = await task();
    const coordinator = server.services.coordinator;
    const originalDrain = coordinator.drainExecutionQueue.bind(coordinator);
    vi.spyOn(coordinator, 'drainExecutionQueue').mockResolvedValue();
    const start = vi.spyOn(server.services.runtime, 'startExecution').mockResolvedValue();
    await coordinator.commitPlan(main, { nodes: [{ nodeId: 'queued', title: 'queued', assignee: 'financial', deps: [] }] });
    const child = await coordinator.delegate(main, { nodeId: 'queued', role: 'financial', goal: 'review' });
    await server.services.recoverOnBoot();
    expect(coordinator.loadExecution(child.executionId).status).toBe('QUEUED');
    expect(server.services.db.read((db) => db.prepare('SELECT initial_prompt FROM execution_queue WHERE execution_id=?').get(child.executionId))).toBeTruthy();
    const stop = await client.request(`/api/tasks/${taskId}/stop`, { method: 'POST' });
    expect(stop.status).toBe(200);
    await originalDrain();
    expect(start).not.toHaveBeenCalled();
    expect(coordinator.loadExecution(child.executionId).status).toBe('STOPPED');
  });

  it('does not consume delivery retries while a target is waiting in the queue', async () => {
    const { server, main } = await task();
    const coordinator = server.services.coordinator;
    vi.spyOn(coordinator, 'drainExecutionQueue').mockResolvedValue();
    await coordinator.commitPlan(main, { nodes: [{ nodeId: 'queued', title: 'queued', assignee: 'financial', deps: [] }] });
    const child = await coordinator.delegate(main, { nodeId: 'queued', role: 'financial', goal: 'review' });
    await coordinator.updateAssignment(main, { executionId: child.executionId, note: 'check parent-only statements' });
    for (let i = 0; i < 30; i++) await server.services.dispatcher.tick();
    const rows = server.services.db.read((db) => db.prepare('SELECT state, attempts FROM deliveries WHERE execution_id=?').all(child.executionId)) as any[];
    expect(rows.length).toBeGreaterThan(0);
    expect(rows.every((row) => row.state === 'PENDING' && row.attempts === 0)).toBe(true);
  });
});

describe('persistent human questions and renewable execution credentials', () => {
  it('keeps questions answerable after a day and a service restart', async () => {
    const fixture = await task();
    const { main, taskId } = fixture;
    await fixture.server.services.db.write(taskId, 'test.active', (tx) => { tx.db.prepare("UPDATE tasks SET status='ACTIVE' WHERE id=?").run(taskId); });
    const request = await fixture.server.services.coordinator.createQuestion(main, { question: '确认母公司口径？', factKey: 'borrower_entity' });
    expect(request.expiresAt).toMatch(/^9999-/);
    expect(await fixture.server.services.human.expireDue(new Date(Date.now() + 86400_000))).toEqual([]);
    const dataDir = fixture.server.dataDir;
    await fixture.server.close({ keepData: true });
    server = undefined;
    try {
      server = await startTestServer({}, dataDir);
      await server.services.recoverOnBoot();
      const client = server.client();
      await client.login();
      const pending = server.services.human.get(request.requestId)!;
      expect(pending.status).toBe('PENDING');
      expect(pending.pi_dialog_id).toBeNull();
      const answer = await client.answer(taskId, request.requestId, { value: '母公司单体' });
      expect(answer.status).toBe(200);
      expect(server.services.context.latestFacts(taskId).find((fact) => fact.key === 'borrower_entity')?.value).toBe('母公司单体');
      const deliveries = server.services.db.read((db) => db.prepare("SELECT payload FROM deliveries WHERE task_id=? AND kind='context_note'").all(taskId)) as any[];
      expect(deliveries.some((row) => row.payload.includes('母公司单体'))).toBe(true);
    } finally {
      await server?.close(); server = undefined;
      const fs = await import('node:fs'); fs.rmSync(dataDir, { recursive: true, force: true });
    }
  });

  it('renews authenticated live credentials and still rejects released executions', async () => {
    const { server, main } = await task();
    await server.services.db.write(main.task_id, 'test.live', (tx) => {
      tx.db.prepare("UPDATE executions SET status='ACTIVE', cleanup_state='PRESENT' WHERE id=?").run(main.id);
    });
    const token = server.services.auth.issueExecutionToken({ taskId: main.task_id, executionId: main.id, generation: main.generation, role: main.role });
    const renew = () => fetch(`http://127.0.0.1:${server.config.http.internalPort}/internal/credentials/renew`, { method: 'POST', headers: { 'content-type': 'application/json', 'x-af-execution-token': token }, body: '{}' });
    const response = await renew();
    expect(response.status).toBe(200);
    const body = await response.json() as any;
    expect(server.services.auth.verifyExecutionToken(body.result.token).executionId).toBe(main.id);
    await server.services.db.write(main.task_id, 'test.release', (tx) => {
      tx.db.prepare("UPDATE executions SET cleanup_state='RELEASED' WHERE id=?").run(main.id);
    });
    expect((await renew()).status).toBe(409);
  });
});

describe('uploaded annual reports', () => {
  it('extracts uploaded PDFs and caches the parsed text for later pages', async () => {
    const { server, main, taskId } = await task();
    const stream = 'BT /F1 12 Tf 30 100 Td (Parent company net profit 123456) Tj ET';
    const objects = [
      '<< /Type /Catalog /Pages 2 0 R >>',
      '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
      '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>',
      '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
      `<< /Length ${stream.length} >>\nstream\n${stream}\nendstream`,
    ];
    let pdf = '%PDF-1.4\n';
    const offsets = [0];
    for (const [index, object] of objects.entries()) { offsets.push(Buffer.byteLength(pdf)); pdf += `${index + 1} 0 obj\n${object}\nendobj\n`; }
    const xref = Buffer.byteLength(pdf);
    pdf += `xref\n0 6\n0000000000 65535 f \n${offsets.slice(1).map((offset) => `${String(offset).padStart(10, '0')} 00000 n \n`).join('')}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF`;
    const material = await server.services.materials.upload({ taskId, userId: 'user_manager', filename: 'annual.pdf', mime: 'application/pdf', buffer: Buffer.from(pdf) });
    const page = await server.services.coordinator.readMaterial(main, material.id);
    expect(page.text).toContain('Parent company net profit 123456');
    expect(page.evidence.some((e) => e.quote.includes('123456'))).toBe(true);
    expect(JSON.parse(server.services.materials.get(taskId, material.id).meta).textDigest).toBeTruthy();
    const tail = await server.services.coordinator.readMaterial(main, material.id, { offset: 10 });
    expect(tail.text).toBe(page.text.slice(10));
  });
});
