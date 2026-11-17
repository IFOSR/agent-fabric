// End-to-end recovery observation: log in as the real user in a browser,
// open the task that hit the 69-token truncation, and record what AF shows and
// does. No fixtures: this page talks to the live server.
import { createRequire } from 'node:module';
import fs from 'node:fs';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const { chromium } = require('/Users/yuanjubian/program/metawork/apps/desktop/node_modules/playwright-core');
const CHROME = '/Users/yuanjubian/Library/Caches/ms-playwright/chromium-1228/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing';
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
const task = process.env.AF_TASK_ID || 'task_2bf5f4d3d017';
const out = process.env.AF_E2E_OUT || '/tmp/af-e2e-recovery';
const waitSeconds = Number(process.env.AF_E2E_WAIT || 30);
fs.mkdirSync(out, { recursive: true });

const browser = await chromium.launch({ executablePath: process.env.AF_CHROME || CHROME, headless: true });
try {
  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));

  await page.goto(base);
  await page.getByRole('heading', { name: '登录工作台' }).waitFor();
  await page.getByLabel('用户名').fill('adam');
  await page.getByLabel('密码').fill('adam123456');
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.chat-layout, .task-list, .app-shell').first().waitFor({ timeout: 15000 });
  await page.screenshot({ path: `${out}/01-signed-in.png`, fullPage: true });

  await page.goto(`${base}/?task=${task}`);
  await page.locator('.chat-layout').waitFor({ timeout: 20000 });

  const snapshot = async () => (await context.request.get(`${base}/api/tasks/${task}`)).json();
  const stageText = async () => {
    const status = page.locator('.internal-status');
    return (await status.count()) ? (await status.innerText()).replace(/\s+/g, ' ') : '';
  };

  let snap = await snapshot();
  const live = snap.executions.filter((execution) => ['RUNNING', 'MAIN_BUSY', 'COMPACTING'].includes(execution.stage));
  assert.ok(live.length > 0, 'the task must be executing after the fix, not paused or idle-waiting for the user');
  assert.ok(!snap.executions.some((execution) => execution.stage === 'MAIN_PAUSED'), 'no paused-for-continue stage');
  assert.ok(snap.executions.every((execution) => !execution.stage || !['RECOVERY_BLOCKED'].includes(execution.stage)), 'recovery must not be blocked while work is progressing');

  // Real request budget is visible on the recovered executions.
  const withBudget = snap.executions.filter((execution) => execution.budget);
  assert.ok(withBudget.length > 0, 'request budgets must be persisted');
  for (const execution of withBudget) {
    const budget = execution.budget;
    assert.equal(budget.context_window, 128000);
    assert.ok(budget.sent_max_tokens >= Math.min(budget.target_output_tokens, 8192), `sent ${budget.sent_max_tokens} must reach the target budget`);
    assert.equal(budget.clamped, 0);
  }

  const beforeText = await stageText();
  await page.screenshot({ path: `${out}/02-task-running.png`, fullPage: true });

  // Observe for a while: progress must be real, not just status churn.
  const started = Date.now();
  let watched = 0;
  let sawCompaction = false;
  while (Date.now() - started < waitSeconds * 1000) {
    await page.waitForTimeout(5000);
    snap = await snapshot();
    watched += 1;
    const compactionEvents = (snap.audit || []).filter((event) => ['compaction.started', 'compaction.completed', 'recovery.continued', 'execution.session_rebuilt', 'recovery.checkpoint_saved'].includes(event.type));
    if (compactionEvents.some((event) => event.type === 'compaction.started')) sawCompaction = true;
    const blockage = snap.executions.filter((execution) => execution.stage === 'RECOVERY_BLOCKED');
    assert.equal(blockage.length, 0, `recovery must not block while progressing: ${JSON.stringify(blockage.map((b) => b.error))}`);
  }
  await page.screenshot({ path: `${out}/03-after-watch.png`, fullPage: true });

  // Progress evidence: new findings/tool successes/plan updates during the watch.
  const progressAudit = (snap.audit || []).filter((event) => ['finding.evaluated', 'result.submitted', 'plan.updated', 'report.section_saved', 'tool.completed'].includes(event.type));
  assert.ok(progressAudit.length > 0, 'executions must keep producing work while recovering');

  const afterText = await stageText();
  fs.writeFileSync(`${out}/report.json`, JSON.stringify({
    task,
    watchedSamples: watched,
    sawCompaction,
    stageBefore: beforeText,
    stageAfter: afterText,
    executions: snap.executions.map((execution) => ({
      id: execution.id,
      role: execution.role,
      stage: execution.stage,
      error: execution.error,
      budget: execution.budget,
      recovery: execution.recovery,
    })),
    recoveryEvents: (snap.audit || []).filter((event) => /^(compaction|recovery|execution\.session_rebuilt|execution\.request_budget)/.test(event.type)).map((event) => ({ type: event.type, at: event.at, payload: event.payload })),
    errors,
  }, null, 2));
  assert.deepEqual(errors, [], 'no page errors');
  console.log('PASS live recovery UI', JSON.stringify({ watched, sawCompaction, stageBefore: beforeText, stageAfter: afterText }));
} finally {
  await browser.close();
}
