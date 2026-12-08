// Case 01: account entry, registration and session behavior from the login
// screen. Case 02: two colleagues on the same deployment cannot see each
// other's tasks, and the configured no-permission user cannot create tasks.
import assert from 'node:assert/strict';
import {
  BASE, PASSWORD, USER, api, clip, launch, login, save, shot, sleep,
} from './lib.mjs';

const record = { base: BASE, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, detail ?? '');
};

const { browser, context, page, errors } = await launch();
try {
  // 1.1 Unauthenticated entry shows the login screen, not the workspace.
  await page.goto(BASE + '/', { waitUntil: 'networkidle' });
  assert.ok(await page.locator('.login-card').isVisible());
  check('未登录访问显示登录页', true, await page.locator('.login-card h2').innerText());
  await shot(page, 'case01-01-login');

  // 1.2 Wrong password keeps the user on the login screen with an explicit error.
  await page.getByLabel('用户名').fill(USER);
  await page.locator('input[type=password]').fill('definitely-wrong');
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.form-error').waitFor({ timeout: 10000 });
  const badLoginText = await page.locator('.form-error').innerText();
  assert.match(badLoginText, /用户名或密码不正确/);
  assert.ok(await page.locator('.login-card').isVisible());
  check('错误密码提示明确且不进入工作台', true, badLoginText);
  await shot(page, 'case01-02-wrong-password');

  // 1.3 Invalid registration input is rejected with a concrete reason.
  await page.getByRole('tab', { name: '注册' }).click();
  const staleError = (await page.locator('.form-error').count()) ? await page.locator('.form-error').innerText() : '';
  if (staleError) {
    record.bugs.push({ id: 'UI-01', severity: 'P3', title: '切换登录/注册 Tab 后旧错误提示未清空', detail: { staleError } });
  }
  check('切换登录/注册后旧错误提示是否清空（已知问题见 bugs）', staleError === '', { staleError, recordedAsBug: Boolean(staleError) });
  await page.getByLabel('用户名').fill('a');
  await page.getByLabel('显示名称').fill('短名');
  await page.locator('input[type=password]').fill('123');
  const registerButton = page.getByRole('button', { name: '注册并进入' });
  const disabled = await registerButton.isDisabled();
  check('注册表单前端拦截过短密码/用户名', disabled, { buttonDisabled: disabled });
  if (!disabled) {
    await registerButton.click();
    await sleep(800);
    check('注册前端未拦截时后端返回原因', (await page.locator('.form-error').count()) > 0,
      (await page.locator('.form-error').count()) ? await page.locator('.form-error').innerText() : '无错误提示');
  }

  // 1.4 Registering an existing username must not silently log in.
  await page.getByLabel('用户名').fill(USER);
  await page.getByLabel('显示名称').fill('重复用户');
  await page.locator('input[type=password]').fill('another-pass');
  await page.getByRole('button', { name: '注册并进入' }).click();
  await page.waitForFunction(() => /已经被注册|已存在/.test(document.querySelector('.form-error')?.textContent || ''), null, { timeout: 10000 });
  const dupText = await page.locator('.form-error').innerText();
  assert.match(dupText, /已经被注册|已存在/);
  check('重复用户名注册被拒绝', true, dupText);

  // 1.5 Register the second colleague account used for the access-isolation case.
  const colleague = process.env.AF_USER_B || 'e2e_qa_b_1208';
  const colleaguePassword = process.env.AF_PASSWORD_B || 'e2e-pass-b-1208';
  await page.getByLabel('用户名').fill(colleague);
  await page.getByLabel('显示名称').fill('第二验证员');
  await page.locator('input[type=password]').fill(colleaguePassword);
  await page.getByRole('button', { name: '注册并进入' }).click();
  const registered = await page.locator('.sidebar-logout').waitFor({ timeout: 15000 }).then(() => true).catch(() => false);
  if (!registered) {
    // Re-run on the same environment: the colleague account already exists.
    assert.match(await page.locator('.form-error').innerText(), /已经被注册|已存在/);
    await page.getByRole('tab', { name: '登录', exact: true }).click();
    await page.getByLabel('用户名').fill(colleague);
    await page.locator('input[type=password]').fill(colleaguePassword);
    await page.getByRole('button', { name: '登录', exact: true }).click();
    await page.locator('.sidebar-logout').waitFor({ timeout: 15000 });
  }
  const sidebar = await page.locator('.sidebar').innerText();
  assert.match(sidebar, /第二验证员/);
  check('注册后直接进入工作台并显示姓名（重复运行时改为登录）', true, { colleague, registeredNow: registered });
  await shot(page, 'case01-03-colleague-workspace');

  // 1.6 Session survives a refresh and an explicit logout.
  await page.reload({ waitUntil: 'networkidle' });
  await page.locator('.sidebar-logout').waitFor({ timeout: 15000 });
  check('刷新后登录态保持', true);
  await page.getByRole('button', { name: '退出登录' }).click();
  await page.locator('.login-card').waitFor({ timeout: 15000 });
  await page.reload({ waitUntil: 'networkidle' });
  assert.ok(await page.locator('.login-card').isVisible());
  check('退出登录后刷新仍停留在登录页', true);
  await shot(page, 'case01-04-after-logout');

  // 2.1 Colleague's task list is empty on a shared deployment.
  await login(page, colleague, colleaguePassword);
  const emptySidebar = await page.locator('.sidebar').innerText();
  check('新同事看不到其他账户的任务', !/E2E验证|隆基绿能/.test(emptySidebar), clip(emptySidebar, 300));
  const sessionB = (await api(page, '/api/session')).json;
  check('同事会话任务列表为空', (sessionB.tasks || []).length === 0, { tasks: sessionB.tasks?.length });
  save('case01-session-colleague.json', sessionB);

  // 2.2 The no-permission user can authenticate only for the demo, but cannot create tasks.
  const outsider = await api(page, '/api/session/login', {
    method: 'POST',
    data: { userId: 'user_outsider' },
  });
  assert.equal(outsider.status, 200);
  check('无权限用户可登录但不具备业务权限', (outsider.json?.user?.permissions || []).length === 0, outsider.json);
  const outsiderCreate = await api(page, '/api/tasks', {
    method: 'POST',
    data: { title: '越权测试', goal: 'should fail' },
  });
  check('无 task:create 权限创建任务被拒绝', outsiderCreate.status === 403,
    { status: outsiderCreate.status, body: clip(outsiderCreate.text, 300) });
  save('case02-permission-checks.json', {
    colleagueSession: sessionB,
    outsiderLogin: outsider.json,
    outsiderCreate: { status: outsiderCreate.status, body: outsiderCreate.json },
  });

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed || c.detail?.recordedAsBug);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case01-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case01-02-auth-permission.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
