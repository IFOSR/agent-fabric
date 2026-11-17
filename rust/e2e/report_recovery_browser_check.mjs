import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

// Run against an isolated server; never put credentials in this file.
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.AF_PLAYWRIGHT || '/Users/yuanjubian/program/metawork/apps/desktop/node_modules/playwright-core');
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:8916';
const taskId = process.env.AF_TASK_ID;
const out = process.env.AF_E2E_OUT || 'docs/validation/2026-11-16/report-quality';
const executionRecovery = process.env.AF_RECOVERY_KIND === 'execution';
assert.ok(taskId && process.env.AF_TEST_PASSWORD);
assert.equal(new URL(base).hostname, '127.0.0.1', 'fault recovery verification requires an isolated local server');
fs.mkdirSync(out, { recursive: true });
const browser = await chromium.launch({
  executablePath: process.env.AF_CHROME || `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1228/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`,
  headless: true,
});
const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
const page = await context.newPage();
const pageErrors = [];
page.on('pageerror', error => pageErrors.push(error.message));
try {
  await page.goto(base);
  await page.getByLabel('用户名', { exact: true }).fill('adam');
  await page.getByLabel('密码', { exact: true }).fill(process.env.AF_TEST_PASSWORD);
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.sidebar-logout').waitFor();
  await page.goto(`${base}/?task=${taskId}`);
  const card = page.locator('.card-pending').filter({ hasText: executionRecovery ? '任务恢复需要处理' : '报告需要业务决定' });
  await card.waitFor();
  await card.scrollIntoViewIfNeeded();
  if (executionRecovery) {
    await card.getByRole('button', { name: '从已保存进度继续，缩小每次输出', exact: true }).waitFor();
    assert.match(await card.innerText(), /不需要重做整项任务[\s\S]*已保留/);
  } else {
    await card.locator('.decision-overview').waitFor();
    await card.getByRole('button', { name: /补充或修正本项证据后继续/ }).waitFor();
    assert.match(await card.innerText(), /影响范围[\s\S]*涉及章节/);
  }
  await page.screenshot({ path: path.join(out, 'decision-desktop.png') });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.waitForFunction(() => {
    const sidebar = document.querySelector('.sidebar');
    return sidebar && sidebar.getBoundingClientRect().right <= 0;
  });
  await card.scrollIntoViewIfNeeded();
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'mobile document overflows');
  const bounds = await card.boundingBox();
  assert.ok(bounds && bounds.x >= 0 && bounds.x + bounds.width <= 391, 'decision card must fit mobile viewport');
  await page.screenshot({ path: path.join(out, 'decision-mobile.png') });
  await page.setViewportSize({ width: 1440, height: 1000 });
  const before = await (await context.request.get(`${base}/api/tasks/${taskId}`)).json();
  const request = before.requests.find(r => r.status === 'PENDING' && (executionRecovery ? r.title === '任务恢复需要处理' : r.validationDecision));
  assert.ok(request);
  if (executionRecovery) {
    assert.equal(before.executions.find(e => e.id === request.executionId)?.runState, 'WAITING_USER');
    assert.ok(!before.executions.some(e => e.stage === 'RECOVERY_BLOCKED'));
  }
  let answered = false;
  if (process.env.AF_RECOVERY_ANSWER) {
    await card.getByLabel('业务决定答复').fill(process.env.AF_RECOVERY_ANSWER);
    const submitted = page.waitForResponse(r => r.url().includes(`/requests/${request.id}/answer`) && r.request().method() === 'POST');
    await card.getByRole('button', { name: '提交答复', exact: true }).click();
    const response = await submitted;
    assert.equal(response.status(), 200, await response.text());
    await card.waitFor({ state: 'detached' });
    answered = true;
    await page.screenshot({ path: path.join(out, 'decision-resumed.png') });
  }
  const after = await (await context.request.get(`${base}/api/tasks/${taskId}`)).json();
  if (answered) {
    assert.equal(after.requests.find(r => r.id === request.id)?.status, 'ANSWERED');
    if (executionRecovery) {
      assert.equal(after.executions.find(e => e.id === request.executionId)?.runState, 'RUNNING');
      assert.deepEqual(after.findings.map(f => f.id), before.findings.map(f => f.id));
      assert.deepEqual(after.executions.filter(e => e.id !== request.executionId).map(e => [e.id, e.stage]),
        before.executions.filter(e => e.id !== request.executionId).map(e => [e.id, e.stage]));
    }
  }
  assert.deepEqual(pageErrors, []);
  const result = {
    result: 'PASS', scope: `isolated historical-task ${executionRecovery ? 'execution recovery exhaustion' : 'report validation'} fault handoff and browser response; not fresh report acceptance`,
    taskId, requestId: request.id, login: true, desktop: true, mobile: true, answered,
    requestStatus: after.requests.find(r => r.id === request.id)?.status,
    executions: after.executions.map(e => ({ id: e.id, role: e.role, runState: e.runState, stage: e.stage })),
    pageErrors, observedAt: new Date().toISOString(),
  };
  fs.writeFileSync(path.join(out, 'recovery-browser-results.json'), JSON.stringify(result, null, 2));
  if (answered && process.env.AF_STOP_AFTER_RECOVERY === '1') {
    const stopped = await context.request.post(`${base}/api/tasks/${taskId}/stop`, { headers: { Origin: base } });
    assert.equal(stopped.status(), 200, await stopped.text());
  }
  console.log(JSON.stringify(result, null, 2));
} finally {
  await context.close();
  await browser.close();
}
