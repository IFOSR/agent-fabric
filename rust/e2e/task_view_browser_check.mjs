// Existing service, mocked read-only APIs. Verify scope and cache invalidation.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  const errors = [];
  page.on('pageerror', error => { errors.push(error.message); console.error(error.message); });
  await page.addInitScript(() => {
    window.EventSource = class extends EventTarget {
      constructor() { super(); window.taskEvents = this; window.streamCount = (window.streamCount || 0) + 1; }
      close() {}
    };
  });
  const task = { id: 'view-test', title: '视图加载验证', status: 'ACTIVE' };
  const base = {
    task, cursor: 1, messages: [], scenario: { roles: [] }, access: { permissions: ['operate'] },
    executions: [{ id: 'e', role: 'financial-analyst', planNodeId: 'n', stage: 'RUNNING', status: 'ACTIVE', activity: [], generation: 1 }],
    requests: [], artifacts: [],
    plan: { version: 1, nodes: [{ nodeId: 'n', title: '分析步骤', assignee: 'financial-analyst', status: 'RUNNING', executionId: 'e', deps: [] }] },
  };
  const detail = { findings: [], results: [], deliverables: [], audit: [], completion: { state: 'IN_PROGRESS', blockers: [] },
    usage: { modelCalls: 0, inputTokens: 0, outputTokens: 0, toolCalls: 0, limits: {} } };
  const views = [];
  let delayDetails = false;
  let releaseDetails;
  await page.route('**/api/**', async route => {
    assert.equal(route.request().method(), 'GET');
    const url = new URL(route.request().url());
    if (url.pathname === '/api/tasks/view-test') {
      const view = url.searchParams.get('view') || 'full';
      views.push(view);
      if (views.length === 1) {
        // A token can arrive after the server read, before the initial HTTP
        // response. It must survive even when no snapshot is mounted yet.
        await page.evaluate(() => window.taskEvents.dispatchEvent(new MessageEvent('message.delta', {
          data: JSON.stringify({ message: { id: 'streamed', sender: 'user', role: 'user',
            content: '加载过程中收到的新消息', revision: 2, createdAt: '2026-11-23T00:00:00Z' } }),
        })));
      }
      if (!['chat','summary'].includes(view) && delayDetails) await new Promise(resolve => { releaseDetails = resolve; });
      return route.fulfill({ json: ['chat','summary'].includes(view) ? { ...base, view: 'chat' } : { ...base, ...detail, view } });
    }
    if (url.pathname.endsWith('/deliveries/overview')) return route.fulfill({ json: {cursor:base.cursor,goal:'',versions:[],selected:null,sections:[],requests:[]} });
    return route.fulfill({ json: url.pathname === '/api/session' ? { tasks: [task], user: { id: 'u', permissions: [] } }
      : url.pathname === '/api/meta' ? { users: [] } : { archives: [] } });
  });
  await page.goto((process.env.AF_BASE_URL || 'http://127.0.0.1:8901') + '/?task=view-test');
  await page.locator('.chat-layout').waitFor();
  await page.getByText('加载过程中收到的新消息', { exact: true }).waitFor();
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  await page.locator('.dag-node').waitFor();
  assert.ok(views.includes('run'));
  assert.ok(!views.includes('detail'), 'graph must not request domain or historical details');
  assert.ok(!views.includes('full'), 'execution graph must not request audit history');

  await page.getByRole('button', { name: '对话', exact: true }).click();
  await page.waitForResponse(r => r.url().endsWith('?view=chat'));
  await page.getByText('加载过程中收到的新消息', { exact: true }).waitFor();
  delayDetails = true;
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  await page.locator('.dag-node').waitFor();
  assert.equal(await page.getByText('正在加载任务详情…', { exact: true }).count(), 0, 'same-revision cached graph stays visible');
  await page.waitForTimeout(500);
  releaseDetails();
  delayDetails = false;

  await page.getByRole('button', { name: '交付与依据', exact: true }).click();
  await page.getByRole('heading', { name: '交付与依据', exact: true }).waitFor();
  await page.getByRole('heading', { name: '成果尚未生成', exact: true }).waitFor();
  assert.ok(!views.includes('detail'), 'delivery overview never loads the full detail projection');

  await page.getByRole('button', { name: '审计', exact: true }).click();
  await page.getByRole('heading', {name:'当前账号没有审计权限'}).waitFor();
  assert.ok(!views.includes('full'), 'audit tab must not retrieve full task history');
  await page.getByRole('button', { name: '对话', exact: true }).click();
  await page.waitForResponse(r => r.url().endsWith('?view=chat'));
  base.cursor++;
  base.plan.nodes[0].status = 'DONE';
  await page.evaluate(() => window.taskEvents.dispatchEvent(new Event('af.event')));
  await page.waitForResponse(r => r.url().endsWith('?view=chat'));
  delayDetails = true;
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  await page.getByText('正在加载任务详情…', { exact: true }).waitFor();
  assert.equal(await page.locator('.dag-node').count(), 0, 'changed revisions cannot display stale detailed results');
  await page.waitForTimeout(500);
  releaseDetails();
  await page.locator('.dag-node').waitFor();
  assert.equal(await page.locator('.dag-node .pill').textContent(), '已完成');
  assert.equal(await page.evaluate(() => window.streamCount), 1, 'tabs reuse one event stream');
  assert.deepEqual(errors, []);
  console.log('PASS: scoped graph requests, audit loading, unchanged-revision cache and live-update invalidation');
} finally { await browser.close(); }
