// Round 2 / Case 4: a maintainer picks an older scenario revision, starts a
// task from that fixed version from the version history, verifies the task is
// bound to that revision (banner + API), then deletes the throwaway task.
import assert from 'node:assert/strict';
import {
  BASE, api, clip, launch, login, save, shot, sleep,
} from './lib.mjs';

const record = { base: BASE, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 450) : detail ?? '');
};
const norm = (v) => String(v || '').replace(/^rev[_-]/, '').replace(/[_-]/g, '').toLowerCase();

const { browser, context, page, errors } = await launch();
try {
  await login(page);
  await page.getByRole('button', { name: '设置' }).first().click();
  await page.getByText('业务场景', { exact: true }).first().waitFor({ timeout: 20000 });
  await page.getByText(/版本历史/).first().click();
  await sleep(1500);
  const rows = page.locator('.scenario-version-row');
  const rowCount = await rows.count();
  check('版本历史可打开', rowCount > 1, { rowCount });
  const target = rows.nth(1);
  await target.click();
  await page.locator('.scenario-version-detail').waitFor({ timeout: 15000 });
  await sleep(800);
  const chosen = (await page.locator('.scenario-version-row.is-selected code').innerText()).trim();
  record.chosenRevision = chosen;
  const current = (await api(page, '/api/scenario')).json;
  record.currentRevision = current?.workspace?.activeRevisionId || current?.revisionId;
  await shot(page, 'r2-15-historical-version');

  const title = `R2历史版本任务 ${new Date().toISOString().slice(11, 16)}`;
  await page.getByRole('button', { name: '按此版本新建任务' }).click();
  const dialog = page.getByRole('dialog', { name: '新建任务' });
  await dialog.waitFor({ timeout: 15000 });
  const dialogText = await dialog.innerText();
  record.dialogText = clip(dialogText, 600);
  check('新建任务对话框固定所选历史版本', /指定业务场景/.test(dialogText) && norm(dialogText).includes(norm(chosen)),
    { chosen, dialogText: clip(dialogText, 400) });
  await page.getByLabel('任务名称').fill(title);
  await page.getByRole('button', { name: '创建任务' }).click();
  await page.locator('.chat-layout').waitFor({ timeout: 20000 });
  await page.waitForFunction(() => new URLSearchParams(location.search).get('task'));
  const taskId = new URLSearchParams(new URL(page.url()).search).get('task');
  record.taskId = taskId;
  await sleep(1200);
  const taskHeader = await page.locator('main').innerText();
  const snap = (await api(page, `/api/tasks/${taskId}?view=full`)).json;
  record.taskScenario = snap.scenario && { id: snap.scenario.id, version: snap.scenario.version, revisionId: snap.scenario.revisionId };
  check('任务绑定到所选历史版本', norm(snap.scenario?.revisionId || snap.scenario?.version) === norm(chosen),
    { chosen, taskScenario: record.taskScenario });
  check('界面提示任务使用历史版本', /历史业务场景版本|任务版本/.test(taskHeader), clip(taskHeader, 500));
  await shot(page, 'r2-16-historical-task');

  // Clean up this throwaway task from the sidebar (also verifies delete again).
  page.once('dialog', (dialog) => void dialog.accept());
  const row = page.locator('.task-item-wrap').filter({ hasText: title }).first();
  await row.hover();
  await row.locator('.task-delete').click();
  await page.getByText(title).waitFor({ state: 'detached', timeout: 30000 }).catch(() => undefined);
  const gone = await api(page, `/api/tasks/${taskId}`);
  check('历史版本新建的测试任务可删除', gone.status === 404, { status: gone.status });

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'r2-04-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('r2-04-historical-scenario-task.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'} task=${record.taskId || 'none'}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
