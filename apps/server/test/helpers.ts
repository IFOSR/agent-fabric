import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { loadConfig, type AfConfig } from '../src/config';
import { Services } from '../src/services';
import { createApps } from '../src/app';

export interface TestServer {
  baseUrl: string;
  services: Services;
  config: AfConfig;
  dataDir: string;
  close(opts?: { keepData?: boolean }): Promise<void>;
  client(userId?: string): Client;
}

export async function startTestServer(overrides: Record<string, unknown> = {}, existingDataDir?: string): Promise<TestServer> {
  const repoRoot = path.resolve(__dirname, '../../..');
  const ownsDataDir = !existingDataDir;
  const dataDir = existingDataDir ?? fs.mkdtempSync(path.join(os.tmpdir(), 'af-test-'));
  const config = loadConfig({
    repoRoot,
    overrides: {
      dataDir,
      http: { host: '127.0.0.1', port: 0, internalPort: 0 },
      auth: { allowDevLogin: true },
      scenario: { dir: 'scenarios/bank-credit' },
      pi: { mode: 'simulated' },
      ...overrides,
    } as any,
  });
  const services = new Services(config);
  const { publicApp, internalApp } = await createApps(services);
  await internalApp.listen({ port: 0, host: '127.0.0.1' });
  const internalAddress = internalApp.server.address();
  if (!internalAddress || typeof internalAddress === 'string') throw new Error('internal listen failed');
  // The runtime builds AF_INTERNAL_URL from the config at launch time.
  (config.http as any).internalPort = internalAddress.port;
  await publicApp.listen({ port: 0, host: '127.0.0.1' });
  const address = publicApp.server.address();
  if (!address || typeof address === 'string') throw new Error('public listen failed');
  services.start();
  const baseUrl = `http://127.0.0.1:${address.port}`;
  return {
    baseUrl,
    services,
    config,
    dataDir,
    async close(opts: { keepData?: boolean } = {}) {
      await publicApp.close();
      await internalApp.close();
      await services.shutdown();
      if (ownsDataDir && !opts.keepData) fs.rmSync(dataDir, { recursive: true, force: true });
    },
    client(userId = 'user_manager') {
      return new Client(baseUrl, userId);
    },
  };
}

export class Client {
  cookie = '';
  constructor(
    private readonly baseUrl: string,
    public readonly userId: string,
  ) {}

  async login(): Promise<void> {
    const res = await fetch(`${this.baseUrl}/api/session/login`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ userId: this.userId }),
    });
    if (!res.ok) throw new Error(`login failed: ${res.status}`);
    const cookies = res.headers.getSetCookie?.() ?? [];
    for (const item of cookies) {
      const [pair] = item.split(';');
      if (pair.startsWith('af_session=')) this.cookie = pair;
    }
  }

  async request(pathname: string, init: { method?: string; json?: unknown; form?: FormData } = {}): Promise<{ status: number; data: any }> {
    const res = await fetch(`${this.baseUrl}${pathname}`, {
      method: init.method ?? 'GET',
      headers: {
        ...(this.cookie ? { cookie: this.cookie } : {}),
        ...(init.json !== undefined ? { 'content-type': 'application/json' } : {}),
      },
      body: init.form ?? (init.json !== undefined ? JSON.stringify(init.json) : undefined),
    });
    const text = await res.text();
    let data: any;
    try {
      data = text ? JSON.parse(text) : null;
    } catch {
      data = text;
    }
    return { status: res.status, data };
  }

  async createTask(title = '测试信贷调查', goal = '根据材料整理信贷调查报告，说明经营情况、偿债能力和风险。'): Promise<any> {
    const res = await this.request('/api/tasks', {
      method: 'POST',
      json: { title, goal },
    });
    if (res.status !== 201) throw new Error(`create task failed: ${JSON.stringify(res.data)}`);
    return res.data;
  }

  async uploadSamples(taskId: string): Promise<void> {
    const res = await this.request(`/api/tasks/${taskId}/samples`, { method: 'POST' });
    if (res.status !== 200) throw new Error(`sample upload failed: ${JSON.stringify(res.data)}`);
  }

  async send(taskId: string, content: string): Promise<void> {
    const res = await this.request(`/api/tasks/${taskId}/messages`, { method: 'POST', json: { content } });
    if (res.status !== 200) throw new Error(`send failed: ${JSON.stringify(res.data)}`);
  }

  async snapshot(taskId: string): Promise<any> {
    const res = await this.request(`/api/tasks/${taskId}`);
    if (res.status !== 200) throw new Error(`snapshot failed: ${res.status} ${JSON.stringify(res.data)}`);
    return res.data;
  }

  async waitFor(taskId: string, predicate: (snap: any) => boolean, timeoutMs = 30_000, label = 'condition'): Promise<any> {
    const started = Date.now();
    let last: any;
    while (Date.now() - started < timeoutMs) {
      last = await this.snapshot(taskId);
      if (predicate(last)) return last;
      await sleep(250);
    }
    throw new Error(`timeout waiting for ${label}; status=${last?.task?.status}`);
  }

  async pending(taskId: string, kind: 'question' | 'approval'): Promise<any> {
    const snap = await this.waitFor(taskId, (s) => (s.requests ?? []).some((r: any) => r.status === 'PENDING' && r.kind === kind), 30_000, `${kind} card`);
    return snap.requests.find((r: any) => r.status === 'PENDING' && r.kind === kind);
  }

  async answer(taskId: string, requestId: string, body: Record<string, unknown>, answerId = `ans-${Math.random()}`) {
    return this.request(`/api/tasks/${taskId}/requests/${requestId}/answer`, {
      method: 'POST',
      json: { ...body, answerId },
    });
  }

  async artifacts(taskId: string, versionId: string): Promise<{ status: number; text: string }> {
    const res = await fetch(`${this.baseUrl}/api/tasks/${taskId}/artifacts/${versionId}`, { headers: { cookie: this.cookie } });
    return { status: res.status, text: await res.text() };
  }
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export async function driveToDelivered(client: Client, taskId: string, opts: { followUp?: boolean } = {}): Promise<{ snap: any; question: any; approval: any; archiveAnswer: any }> {
  await client.uploadSamples(taskId);
  await client.send(taskId, '根据这些材料，为江海精工制造有限公司整理一份信贷调查报告，重点说明经营情况、偿债能力和风险。');
  const question = await client.pending(taskId, 'question');
  if (opts.followUp) {
    await client.send(taskId, '请在财务分析中增加去年同期对比。');
    await sleep(1200);
  }
  const answer = await client.answer(taskId, question.id, { value: '采用审计报告（13,950万元）' }, 'ans-revenue');
  if (answer.status !== 200) throw new Error(`answer failed: ${JSON.stringify(answer.data)}`);
  const approval = await client.pending(taskId, 'approval');
  const archiveAnswer = await client.answer(taskId, approval.id, { decision: 'approve', note: '复核通过' }, 'ans-archive');
  if (archiveAnswer.status !== 200) throw new Error(`archive approval failed: ${JSON.stringify(archiveAnswer.data)}`);
  const snap = await client.waitFor(taskId, (s) => s.task.status === 'DELIVERED', 60_000, 'delivered');
  return { snap, question, approval, archiveAnswer };
}
