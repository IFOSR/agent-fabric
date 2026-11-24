// Existing service; all APIs mocked. No customer tasks or model calls.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  const errors = [], sent = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => {
    window.EventSource = class extends EventTarget {
      constructor() { super(); window.taskEvents = this; }
      close() {}
    };
  });
  const task = { id: 'direct-start', title: '直接问答验证', status: 'ACTIVE' };
  const snap = { task, cursor: 1, view: 'chat', messages: [], scenario: { roles: [] },
    access: { permissions: ['operate', 'answer'] }, executions: [], requests: [], artifacts: [],
    plan: { version: 0, nodes: [] } };
  await page.route('**/api/**', async route => {
    const request = route.request(), url = new URL(request.url());
    if (request.method() === 'POST') {
      assert.equal(url.pathname, '/api/tasks/direct-start/messages', 'no automatic confirmation API call');
      const body = request.postDataJSON(); sent.push(body.content);
      snap.messages.push({ id: `m${sent.length}`, sender: 'user', role: 'user', content: body.content, createdAt: new Date().toISOString() });
      snap.cursor++;
      return route.fulfill({ json: { messageId: `m${sent.length}`, cursor: snap.cursor } });
    }
    assert.equal(request.method(), 'GET');
    return route.fulfill({ json: url.pathname === '/api/tasks/direct-start' ? snap
      : url.pathname === '/api/session' ? { tasks: [task], user: { id: 'u', name: '测试用户', permissions: [] } }
      : url.pathname === '/api/meta' ? { users: [] } : { archives: [] } });
  });
  await page.goto((process.env.AF_BASE_URL || 'http://127.0.0.1:8901') + '/?task=direct-start');
  const composer = page.locator('.composer textarea');
  await composer.waitFor();
  for (const content of ['固德威的主营业务是什么？', '再介绍一下其主要产品。']) {
    assert.equal(await composer.isEnabled(), true);
    await composer.fill(content);
    const posted = page.waitForResponse(r => r.request().method() === 'POST');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    assert.equal((await posted).status(), 200);
    await page.getByText(content, { exact: true }).waitFor();
    assert.equal(await page.locator('.card-checkpoint.card-pending').count(), 0);
  }
  assert.equal(sent.length, 2);
  // Real clarification remains actionable.
  snap.requests = [{ id: 'q', kind: 'question', status: 'PENDING', title: '需要分析哪个年度？',
    body: '年度会影响分析结果，请选择。', options: ['2024年', '2025年'], role: 'main',
    createdAt: new Date().toISOString(), expiresAt: '9999-12-31', isCheckpoint: false }];
  snap.cursor++;
  await page.evaluate(() => window.taskEvents.dispatchEvent(new Event('af.event')));
  await page.getByRole('button', { name: '2025年', exact: true }).waitFor();
  assert.equal(await composer.isEnabled(), true);
  // An explicit final-review checkpoint is not bypassed by this change.
  snap.requests = [{ ...snap.requests[0], id: 'final', title: '交付前复核', isCheckpoint: true, checkpointId: 'final_review' }];
  snap.cursor++;
  await page.evaluate(() => window.taskEvents.dispatchEvent(new Event('af.event')));
  await page.getByPlaceholder('请先处理上方待确认事项…').waitFor();
  assert.equal(await composer.isDisabled(), true);
  assert.deepEqual(errors, []);
  console.log('PASS: first question and follow-up send directly; specific clarification and final review remain available');
} finally { await browser.close(); }
