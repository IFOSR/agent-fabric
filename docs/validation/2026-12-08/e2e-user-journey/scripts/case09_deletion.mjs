// Case 09: create a task, confirm it shows up, delete it from the sidebar and
// verify the task and its dependent records are gone while other tasks remain.
import assert from 'node:assert/strict';
import {
  BASE, api, clip, launch, login, save, shot, sleep,
} from './lib.mjs';

const record = { base: BASE, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 350) : detail ?? '');
};

const { browser, context, page, errors } = await launch();
try {
  await login(page);
  const title = `E2E删除验证 ${new Date().toISOString().slice(11, 16)}`;
  const created = await api(page, '/api/tasks', { method: 'POST', data: { title, goal: '删除流程验证' } });
  assert.ok([200, 201].includes(created.status), created.text);
  const taskId = created.json.task.id;
  record.taskId = taskId;
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator('.sidebar-logout').waitFor({ timeout: 20000 });
  const sidebarBefore = await page.locator('.sidebar').innerText();
  check('新建任务出现在任务列表', sidebarBefore.includes(title), { title });
  const before = (await api(page, '/api/session')).json;
  const countBefore = (before.tasks || []).length;

  page.once('dialog', async (dialog) => {
    record.confirmText = dialog.message();
    await dialog.accept();
  });
  const row = page.locator('.task-item-wrap').filter({ hasText: title }).first();
  await row.hover();
  await row.locator('.task-delete').click();
  await page.getByText(title).waitFor({ state: 'detached', timeout: 30000 }).catch(() => undefined);
  await sleep(1200);
  const sidebarAfter = await page.locator('.sidebar').innerText();
  check('删除后任务从列表消失', !sidebarAfter.includes(title), { title });
  const after = (await api(page, '/api/session')).json;
  check('删除只影响目标任务', (after.tasks || []).length === countBefore - 1,
    { before: countBefore, after: (after.tasks || []).length });
  const gone = await api(page, `/api/tasks/${taskId}`);
  check('直接读取已删除任务返回不存在', gone.status === 404, { status: gone.status, body: clip(gone.text, 200) });
  const goneMessages = await api(page, `/api/tasks/${taskId}/messages`, { method: 'POST', data: { content: 'probe' } });
  check('已删除任务不再接受消息', goneMessages.status >= 400, { status: goneMessages.status });
  await shot(page, 'case09-after-delete');
  record.confirmDialogShown = Boolean(record.confirmText);
  check('删除前有二次确认', Boolean(record.confirmText), record.confirmText);

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case09-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case09-deletion.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
