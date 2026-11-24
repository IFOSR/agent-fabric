// Existing service only; all API requests are fixtures, including recovery.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => { window.EventSource = class { close() {} addEventListener() {} }; });
  const task = { id: 'dispatch-test', title: '敏感性分析恢复验证', status: 'ACTIVE' };
  const snap = {
    task, messages: [], scenario: { roles: [] }, access: { permissions: ['operate'] },
    executions: [{
      id: 'child', role: 'financial-analyst', generation: 1, status: 'ACTIVE',
      stage: 'DISPATCH_BLOCKED', owner: 'user', planNodeId: 'sensitivity',
      error: '「敏感性分析」的执行与任务步骤失去关联，结果暂时无法提交。已有成果已保留；点击“从中断处继续”校验并恢复派发后重试。',
      activity: [], toolCalls: 4, findings: 12,
    }],
    requests: [], artifacts: [], findings: [], results: [], facts: [], deliverables: [],
    plan: { version: 1, nodes: [{ nodeId: 'sensitivity', title: '敏感性分析', assignee: 'financial-analyst', status: 'RUNNING', executionId: null, deps: [] }] },
    usage: { modelCalls: 1, inputTokens: 1, outputTokens: 1, toolCalls: 4, limits: {} },
  };
  let posts = 0;
  let reject = true;
  await page.route('**/api/**', route => {
    const path = new URL(route.request().url()).pathname;
    if (route.request().method() === 'POST') {
      assert.equal(path, '/api/tasks/dispatch-test/recover');
      posts++;
      if (reject) return route.fulfill({ status: 409, json: { error: { code: 'STATE_CONFLICT', message: '任务标准已变化，恢复失败' } } });
      snap.executions[0].stage = 'RUNNING';
      snap.executions[0].error = null;
      return route.fulfill({ json: snap });
    }
    const json = path === '/api/tasks/dispatch-test' ? snap
      : path === '/api/session' ? { tasks: [task], user: { id: 'u', permissions: [] } }
      : path === '/api/meta' ? { users: [] } : { archives: [] };
    return route.fulfill({ json });
  });
  await page.goto((process.env.AF_BASE_URL || 'http://127.0.0.1:8901') + '/?task=dispatch-test');
  const resume = page.getByRole('button', { name: '从中断处继续', exact: true });
  await resume.waitFor();
  assert.equal(posts, 0, 'opening the task must not resume it');
  assert.equal(await page.locator('.task-title-row .pill').textContent(), '提交受阻');
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 900 });
    assert.ok(await resume.isEnabled());
    assert.ok(await page.locator('[role=alert]').evaluate(el => el.getBoundingClientRect().right <= innerWidth));
  }
  await resume.click();
  await page.locator('.banner.error').waitFor();
  assert.ok(await resume.isEnabled(), 'failed recovery stays retryable');
  assert.equal(posts, 1);
  reject = false;
  await resume.click();
  await page.getByText('已恢复派发，正在从中断处继续；已完成的分析会保留并复用。', { exact: true }).waitFor();
  await resume.waitFor({ state: 'detached' });
  assert.equal(posts, 2);
  assert.deepEqual(errors, []);
  console.log('PASS: visible blockage, no automatic resume, responsive button, failure and success recovery (mock API only)');
} finally {
  await browser.close();
}
