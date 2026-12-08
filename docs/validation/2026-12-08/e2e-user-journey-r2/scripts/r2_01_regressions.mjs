// Round 2 / Case 1: regression of the five issues reported in the first
// user-journey pass, all exercised through the real UI and the live server.
// - P0: create task (UI + DB rows for session/execution/access)
// - UI-01: login error cleared when switching tabs
// - UI-02 / ACCESS-01: Chinese denial, local-colleague share now allowed
// - MAT-01: empty file rejected
// The created task is left in place for the live Q&A case.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { execFileSync } from 'node:child_process';
import {
  ARTIFACTS, BASE, PASSWORD, USER, api, clip, launch, login, save, shot, sleep,
} from './lib.mjs';

const colleague = process.env.AF_USER_B || 'e2e_qa_b_1208';
const colleaguePassword = process.env.AF_PASSWORD_B || 'e2e-pass-b-1208';
const title = `R2回归任务 ${new Date().toISOString().slice(11, 16)}`;
const record = { base: BASE, title, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 450) : detail ?? '');
};
const db = (sql) => execFileSync('sqlite3', [process.env.AF_DB || 'var-rust/db/af.sqlite', sql], { encoding: 'utf8' }).trim();

const { browser, context, page, errors } = await launch();
try {
  // --- P0: create a task from the dialog ---------------------------------
  await login(page);
  await page.getByRole('button', { name: '＋ 新建任务' }).first().click();
  await page.getByRole('dialog', { name: '新建任务' }).waitFor();
  await page.getByLabel('任务名称').fill(title);
  await page.getByRole('button', { name: '创建任务' }).click();
  await page.locator('.chat-layout').waitFor({ timeout: 20000 });
  await page.waitForFunction(() => new URLSearchParams(location.search).get('task'));
  const taskId = new URLSearchParams(new URL(page.url()).search).get('task');
  record.taskId = taskId;
  const created = await api(page, `/api/tasks/${taskId}?view=summary`);
  check('P0 创建任务成功（不再 500）', created.status === 200 && created.json?.task?.id === taskId,
    { status: created.status, task: created.json?.task?.id });
  const rows = {
    sessions: db(`SELECT COUNT(*) FROM agent_sessions WHERE task_id='${taskId}'`),
    executions: db(`SELECT COUNT(*) FROM executions WHERE task_id='${taskId}'`),
    access: db(`SELECT COUNT(*) FROM task_access WHERE task_id='${taskId}'`),
  };
  record.dbRows = rows;
  check('P0 任务会话/执行/权限记录已写入', rows.sessions === '1' && Number(rows.executions) >= 1 && Number(rows.access) >= 1, rows);
  await shot(page, 'r2-01-task-created');

  // --- UI-01: switching login modes clears the stale error --------------
  await page.getByRole('button', { name: '退出登录' }).click();
  await page.locator('.login-card').waitFor({ timeout: 15000 });
  await page.getByLabel('用户名').fill(USER);
  await page.locator('input[type=password]').fill('definitely-wrong');
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.form-error').waitFor({ timeout: 10000 });
  const loginError = await page.locator('.form-error').innerText();
  await page.getByRole('tab', { name: '注册' }).click();
  await page.waitForTimeout(400);
  const afterSwitch = await page.locator('.form-error').count();
  check('UI-01 切换登录/注册后旧错误已清空', loginError.includes('用户名或密码不正确') && afterSwitch === 0,
    { loginError, errorNodesAfterSwitch: afterSwitch });
  await shot(page, 'r2-02-login-error-cleared');

  // --- UI-02 / ACCESS-01: colleague cannot open, then is granted access ---
  await login(page, colleague, colleaguePassword);
  const denied = await api(page, `/api/tasks/${taskId}`);
  check('UI-02 无权限读取返回中文提示', denied.status === 403 && /没有此任务的访问权限/.test(denied.text),
    { status: denied.status, body: clip(denied.text, 200) });
  await page.goto(`${BASE}/?task=${taskId}`, { waitUntil: 'domcontentloaded' });
  await page.waitForTimeout(2000);
  const deniedText = await page.locator('body').innerText();
  check('UI-02 界面显示中文无权限提示', /没有此任务的访问权限/.test(deniedText), clip(deniedText, 300));
  await shot(page, 'r2-03-colleague-chinese-denial');

  await login(page);
  // The access API takes the internal user id, not the login username. The UI
  // has no collaborator picker, so this is an admin/API-level sharing path.
  const colleagueId = db(`SELECT id FROM local_users WHERE username='${colleague}'`);
  record.colleagueId = colleagueId;
  const grant = await api(page, `/api/tasks/${taskId}/access`, {
    method: 'POST',
    data: { subjectId: colleagueId, permissions: ['view', 'audit'] },
  });
  check('ACCESS-01 本地注册同事可按用户 ID 被授权', grant.status === 200, { status: grant.status, body: clip(grant.text, 250) });
  await login(page, colleague, colleaguePassword);
  const colleagueSession = (await api(page, '/api/session')).json;
  check('被授权同事在任务列表看到该任务', (colleagueSession.tasks || []).some((t) => t.id === taskId),
    { tasks: (colleagueSession.tasks || []).map((t) => t.id) });
  const read = await api(page, `/api/tasks/${taskId}`);
  check('被授权同事可读取任务', read.status === 200, { status: read.status });
  const write = await api(page, `/api/tasks/${taskId}/messages`, { method: 'POST', data: { content: '只读账号不应发送' } });
  check('只读同事不能发送消息', write.status === 403, { status: write.status, body: clip(write.text, 200) });
  await page.goto(`${BASE}/?task=${taskId}`, { waitUntil: 'domcontentloaded' });
  await page.locator('.chat-layout').waitFor({ timeout: 20000 });
  await page.waitForTimeout(1200);
  const sendDisabled = await page.getByRole('button', { name: '发送', exact: true }).isDisabled().catch(() => null);
  check('只读同事界面不能发送', sendDisabled === true, { sendDisabled });
  await shot(page, 'r2-04-colleague-readonly');

  // --- MAT-01: empty file must be rejected -------------------------------
  await login(page);
  const emptyUpload = await api(page, `/api/tasks/${taskId}/materials`, {
    method: 'POST',
    multipart: { file: { name: 'empty.bin', mimeType: 'application/octet-stream', buffer: Buffer.alloc(0) } },
  });
  record.emptyUpload = { status: emptyUpload.status, body: clip(emptyUpload.text, 300) };
  check('MAT-01 空文件被拒绝且提示明确', emptyUpload.status >= 400 && /文件为空/.test(emptyUpload.text),
    record.emptyUpload);

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'r2-01-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('r2-01-regressions.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'} task=${record.taskId}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
