// Case 02b: task access isolation and explicit sharing.
// A second registered colleague must not see or open the owner's task. The
// owner can grant the configured no-permission user read-only access; that user
// can then read the task but still cannot post messages. Granting to a locally
// registered colleague is also probed, because the UI copy says collaborators
// with task permission can confirm deliveries.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {
  ARTIFACTS, BASE, SHOTS, api, clip, launch, login, save, shot, sleep,
} from './lib.mjs';

const case04 = JSON.parse(fs.readFileSync(`${ARTIFACTS}/case04-live-qa.json`, 'utf8'));
const taskId = process.env.AF_TASK_ID || case04.taskId;
const colleague = process.env.AF_USER_B || 'e2e_qa_b_1208';
const colleaguePassword = process.env.AF_PASSWORD_B || 'e2e-pass-b-1208';
const record = { base: BASE, taskId, colleague, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 350) : detail ?? '');
};
const { browser, context, page, errors } = await launch();
try {
  // Colleague B: cannot see the task in the list nor open it.
  await login(page, colleague, colleaguePassword);
  const colleagueSession = (await api(page, '/api/session')).json;
  check('同事任务列表不包含负责人任务', !(colleagueSession.tasks || []).some((t) => t.id === taskId),
    { tasks: (colleagueSession.tasks || []).map((t) => t.id) });
  const colleagueGet = await api(page, `/api/tasks/${taskId}`);
  check('同事直接读取任务被拒绝', colleagueGet.status === 403,
    { status: colleagueGet.status, body: clip(colleagueGet.text, 300) });
  await page.goto(`${BASE}/?task=${taskId}`, { waitUntil: 'domcontentloaded' });
  await page.waitForTimeout(2500);
  const deniedText = await page.locator('body').innerText();
  record.deniedText = clip(deniedText, 1200);
  const deniedVisible = /no access|没有权限|无权限|无权|forbidden|permission/i.test(deniedText);
  if (/no access to this task/i.test(deniedText)) {
    record.bugs.push({
      id: 'UI-02',
      severity: 'P3',
      title: '无任务权限时界面直接显示英文服务端错误 no access to this task',
      detail: { visibleText: clip(deniedText, 500), expected: '中文业务提示，如“你没有此任务的访问权限”' },
    });
  }
  check('同事用任务链接打开时看到无权限提示', deniedVisible, clip(deniedText, 500));
  await shot(page, 'case02-01-colleague-denied');

  // Owner A grants the configured no-permission user read-only access.
  await login(page);
  const ownerSession = (await api(page, '/api/session')).json;
  check('负责人自己能看到该任务', (ownerSession.tasks || []).some((t) => t.id === taskId), { taskId });
  const grant = await api(page, `/api/tasks/${taskId}/access`, {
    method: 'POST',
    data: { subjectId: 'user_outsider', permissions: ['view', 'audit'] },
  });
  check('负责人可显式授予只读协作者', grant.status === 200, { status: grant.status, body: clip(grant.text, 300) });
  save('case02-grant.json', grant.json);

  // Granting to a locally registered colleague is a separate probe.
  const grantLocal = await api(page, `/api/tasks/${taskId}/access`, {
    method: 'POST',
    data: { subjectId: colleague, permissions: ['view'] },
  });
  if (grantLocal.status !== 200) {
    record.bugs.push({
      id: 'ACCESS-01',
      severity: 'P2',
      title: '任务协作授权只能授予配置用户，无法授予本地注册同事',
      detail: { colleague, status: grantLocal.status, body: grantLocal.json, note: 'UI 文案提到“有任务操作权限的协作者也可确认”，但本地注册账户无法被授权。' },
    });
  }
  check('本地注册同事可被授权（已知限制见 bugs）', grantLocal.status === 200,
    { status: grantLocal.status, body: clip(grantLocal.text, 300), recordedAsBug: grantLocal.status !== 200 });

  // The granted user can read but not operate.
  const outsider = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
  const outsiderPage = await outsider.newPage();
  const outsiderLogin = await outsiderPage.request.post(`${BASE}/api/session/login`, {
    data: { userId: 'user_outsider' },
    headers: { origin: BASE },
  });
  check('无权限用户仍可建立只读会话', outsiderLogin.status() === 200, { status: outsiderLogin.status() });
  const outsiderGet = await outsiderPage.request.get(`${BASE}/api/tasks/${taskId}`);
  check('被授权后只读用户可读取任务', outsiderGet.status() === 200, { status: outsiderGet.status() });
  const outsiderPost = await outsiderPage.request.post(`${BASE}/api/tasks/${taskId}/messages`, {
    data: { content: '只读用户不应能发送消息' },
    headers: { origin: BASE },
  });
  check('被授权只读用户仍不能发送消息', outsiderPost.status() === 403,
    { status: outsiderPost.status(), body: clip(await outsiderPost.text(), 300) });
  await outsiderPage.goto(`${BASE}/?task=${taskId}`, { waitUntil: 'domcontentloaded' });
  await outsiderPage.waitForTimeout(2500);
  const readOnlyText = await outsiderPage.locator('body').innerText();
  record.readOnlyText = clip(readOnlyText, 1500);
  const sendDisabled = await outsiderPage.getByRole('button', { name: '发送', exact: true }).isDisabled().catch(() => null);
  const readOnlyHint = /当前身份只读|没有操作权限/.test(readOnlyText);
  check('只读用户在界面上不能发送消息', sendDisabled !== false || readOnlyHint, { sendDisabled, readOnlyHint, text: clip(readOnlyText, 400) });
  await outsiderPage.screenshot({ path: `${SHOTS}/case02-02-outsider-readonly.png`, fullPage: true });
  await outsider.close();

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed || c.detail?.recordedAsBug);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case02-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case02-access-control.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
