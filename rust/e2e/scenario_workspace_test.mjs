#!/usr/bin/env node
/**
 * End-to-end test for the AF scenario workspace.
 *
 * Prereqs:
 *   - AF (Rust) is running in simulated mode with an empty/uninitialized data dir
 *     (AF_SCENARIO_DIR points at a nonexistent directory).
 *   - playwright-core is available (see browser_test.mjs).
 *
 * Run:
 *   AF_BASE_URL=http://127.0.0.1:8932 node rust/e2e/scenario_workspace_test.mjs
 */
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';

const require = createRequire(import.meta.url);
let playwright;
try {
  playwright = require('playwright-core');
} catch {
  playwright = require('/tmp/af-e2e/node_modules/playwright-core');
}
const { chromium } = playwright;

const BASE = process.env.AF_BASE_URL ?? 'http://127.0.0.1:8932';
const OUT = process.env.AF_E2E_OUT ?? path.join(process.cwd(), 'rust', 'e2e', 'screenshots');
fs.mkdirSync(OUT, { recursive: true });
const executablePath =
  process.env.AF_CHROME ??
  `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1228/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;

const results = [];
function record(name, ok, detail = '') {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? ` — ${detail}` : ''}`);
}
async function check(name, fn) {
  try {
    const detail = await fn();
    record(name, true, detail ?? '');
    return true;
  } catch (err) {
    record(name, false, err?.message ?? String(err));
    return false;
  }
}
function assert(condition, message) {
  if (!condition) throw new Error(message);
}
async function api(page, url, init) {
  return page.evaluate(
    async ({ url, init }) => {
      const response = await fetch(url, init ?? {});
      return { status: response.status, body: await response.json().catch(() => null) };
    },
    { url, init },
  );
}

const browser = await chromium.launch({ executablePath, headless: true });
const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
const page = await context.newPage();
page.on('dialog', (dialog) => dialog.accept());
const pageErrors = [];
page.on('pageerror', (err) => pageErrors.push(err.message));

const stamp = Date.now().toString(36);
const username = `scenario_${stamp}`;
let draftId = '';
let businessTaskId = '';
let stateBuilderTask = '';

await page.goto(BASE, { waitUntil: 'networkidle' });
await page.screenshot({ path: path.join(OUT, 'scenario-01-login.png'), fullPage: true });

await check('注册并登录客户账户', async () => {
  await page.getByRole('tab', { name: '注册' }).click();
  await page.getByLabel('用户名').fill(username);
  await page.getByLabel('显示名称').fill('场景工作台测试');
  await page.getByLabel('密码').fill('scenario-password');
  await page.getByRole('button', { name: '注册并进入' }).click();
  await page.getByRole('button', { name: /新建任务/ }).first().waitFor({ timeout: 15000 });
  return username;
});

await check('未完成场景时业务任务创建被明确拒绝', async () => {
  const result = await api(page, '/api/tasks', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ title: '未配置场景任务', goal: '测试' }),
  });
  assert(result.status === 409, `expected 409, got ${result.status}`);
  assert(result.body?.code === 'SCENARIO_NOT_READY', `expected SCENARIO_NOT_READY, got ${result.body?.code}`);
  return result.body.message.slice(0, 40);
});

await check('设置页默认进入“业务场景”，显示未初始化状态', async () => {
  await page.locator('.sidebar-settings').click();
  await page.getByRole('heading', { name: '业务场景', exact: true }).waitFor({ timeout: 10000 });
  const body = await page.locator('.scenario-workspace').innerText();
  assert(body.includes('直接告诉 AF 你要做什么'), 'missing zero-upload onboarding copy');
  assert(body.includes('尚未完成业务定义'), 'missing uninitialized state');
  await page.screenshot({ path: path.join(OUT, 'scenario-02-empty-workspace.png'), fullPage: true });
  return '无需上传文件即可开始对话';
});

await check('从模糊描述开始多轮对话并生成草稿', async () => {
  const box = page.locator('.scenario-composer textarea');
  await box.fill('我们做设备招投标，希望根据招标文件生成技术和商务响应，合规检查要单独做。');
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await page.getByText(/我已把这次说明整理进草稿/).waitFor({ timeout: 15000 });
  const body = await page.locator('.scenario-chat-log').innerText();
  assert(body.includes('技术响应 Agent'), 'technical role missing from AF reply');
  assert(body.includes('商务响应 Agent'), 'commercial role missing from AF reply');
  assert(body.includes('合规与法务 Agent'), 'compliance role missing from AF reply');
  assert(body.includes('草稿不会生效'), 'draft is not clearly distinguished from applied config');
  await page.screenshot({ path: path.join(OUT, 'scenario-03-conversation.png'), fullPage: true });
  return '生成 3 个专业角色与交付结构';
});

await check('补充规则后草稿更新，并记录人工确认与报价口径', async () => {
  const box = page.locator('.scenario-composer textarea');
  await box.fill('报价以本次任务上传的材料为准，不要从网上找价格。交付用 Markdown，关键条款必须人工确认。');
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await page.getByText(/seq=3/).waitFor({ timeout: 15000 });
  const state = await api(page, '/api/scenario');
  assert(state.body?.draft?.seq >= 3, 'draft seq did not advance');
  const preview = await api(page, `/api/scenario/drafts/${state.body.draft.id}/preview`);
  const delivery = preview.body.groups.find((g) => g.key === 'delivery');
  assert(delivery.checkpoints.length > 0, 'manual confirmation checkpoint missing');
  assert(delivery.checkpoints[0].question.includes('人工确认'), 'checkpoint does not carry the user rule');
  const business = preview.body.groups.find((g) => g.key === 'business');
  const outOfScope = business.items.find((i) => i.label === '不承诺事项')?.value ?? '';
  assert(outOfScope.includes('材料为准'), 'quote rule was not kept as an explicit boundary');
  draftId = state.body.draft.id;
  return `seq=${state.body.draft.seq}`;
});

await check('预览展示实际 Prompt、工具状态和交付模板', async () => {
  await page.getByRole('button', { name: '预览草稿', exact: true }).click();
  await page.getByText(/草稿预览 · seq/).waitFor({ timeout: 10000 });
  await page.getByRole('button', { name: /技术响应 Agent/ }).first().click();
  const prompt = await page.locator('.scenario-role-body textarea').nth(1).inputValue();
  assert(prompt.includes('技术响应'), 'role prompt not visible in preview');
  const body = await page.locator('.scenario-preview').innerText();
  assert(body.includes('工具') && body.includes('交付模板'), 'preview groups missing');
  await page.screenshot({ path: path.join(OUT, 'scenario-04-preview.png'), fullPage: true });
  return 'Prompt 正文与工具/交付均可见';
});

await check('在预览中人工修改职责与 Prompt，保存为人工维护字段', async () => {
  const roleTextarea = page.locator('.scenario-role-body textarea');
  await roleTextarea.nth(1).fill('你是技术响应 Agent。必须逐条列出技术参数、响应值、偏离方向和证据，不能只写总结。');
  await page.getByRole('button', { name: '保存此角色到草稿' }).click();
  await page.getByText(/Agent 配置已保存到草稿/).waitFor({ timeout: 10000 });
  const state = await api(page, '/api/scenario');
  const diff = await api(page, `/api/scenario/drafts/${state.body.draft.id}/diff`);
  assert(diff.body.manualFields.some((f) => f.pointer.startsWith('/roles/technical')), 'manual field provenance not recorded');
  return `${diff.body.changeCount} 项差异，人工字段已记录`;
});

await check('旧 seq 写入返回 409，不覆盖其他页面修改', async () => {
  const state = await api(page, '/api/scenario');
  const seq = state.body.draft.seq;
  // Advance once with a valid patch, then replay the stale seq.
  const first = await api(page, `/api/scenario/drafts/${state.body.draft.id}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ baseSeq: seq, manual: true, patch: { business: { scope: '设备采购投标响应' } } }),
  });
  assert(first.status === 200, `first patch failed ${first.status}`);
  const stale = await api(page, `/api/scenario/drafts/${state.body.draft.id}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ baseSeq: seq, manual: true, patch: { business: { scope: '被覆盖的范围' } } }),
  });
  assert(stale.status === 409 && stale.body?.code === 'SCENARIO_CONFLICT', `expected SCENARIO_CONFLICT, got ${stale.status} ${stale.body?.code}`);
  return '旧页面修改被拒绝';
});

await check('预览后继续编辑会使旧预览确认失效', async () => {
  const state = await api(page, '/api/scenario');
  const stalePreview = await api(page, `/api/scenario/drafts/${state.body.draft.id}/preview`);
  const patch = await api(page, `/api/scenario/drafts/${state.body.draft.id}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ baseSeq: state.body.draft.seq, manual: true, patch: { business: { deliverables: 'Markdown 文档 + 偏离清单' } } }),
  });
  assert(patch.status === 200, 'patch failed');
  const staleApply = await api(page, `/api/scenario/drafts/${state.body.draft.id}/apply`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ baseSeq: stalePreview.body.draftSeq, previewDigest: stalePreview.body.previewDigest }),
  });
  assert(staleApply.status === 409, `expected 409, got ${staleApply.status}`);
  assert(
    staleApply.body?.code === 'SCENARIO_CONFLICT' || staleApply.body?.code === 'PREVIEW_STALE',
    `unexpected code ${staleApply.body?.code}`,
  );
  return staleApply.body.code;
});

await check('用户确认当前预览后原子应用，状态变为 READY', async () => {
  await page.reload({ waitUntil: 'networkidle' });
  await page.locator('.sidebar-settings').click();
  await page.locator('dialog.settings-workspace').waitFor({ state: 'visible', timeout: 10000 });
  await page.getByRole('heading', { name: '业务场景', exact: true }).waitFor({ timeout: 10000 });
  await page.getByRole('tab', { name: '预览与修改', exact: true }).click();
  await page.locator('.scenario-preview-head').waitFor({ timeout: 15000 });
  await page.getByRole('button', { name: '确认应用', exact: true }).click();
  await page.getByText(/已应用为当前配置/).waitFor({ timeout: 15000 });
  const state = await api(page, '/api/scenario');
  assert(state.body?.current, 'current revision missing after apply');
  assert(state.body.readiness.canCreateBusinessTask === true, 'workspace not ready after apply');
  assert(state.body.draft === null || state.body.draft.status === 'APPLIED', 'draft not marked applied');
  await page.screenshot({ path: path.join(OUT, 'scenario-05-applied.png'), fullPage: true });
  return state.body.current.revisionId;
});

await check('业务角色列表不包含 AF 内置维护身份', async () => {
  const settings = await api(page, '/api/settings');
  const ids = settings.body.roles.map((r) => r.id);
  assert(!ids.includes('af-scenario-builder'), 'builder identity leaked into Agent settings');
  assert(!ids.some((id) => id.startsWith('af-')), 'internal role leaked into Agent settings');
  const tasks = await api(page, '/api/session');
  assert(!tasks.body.tasks.some((t) => t.id === stateBuilderTask), 'builder task leaked into task list');
  return ids.join(', ');
});

await check('维护任务不出现在业务任务列表', async () => {
  const state = await api(page, '/api/scenario');
  stateBuilderTask = state.body.workspace.builderTaskId;
  assert(stateBuilderTask, 'builder task missing');
  const tasks = await api(page, '/api/session');
  assert(!tasks.body.tasks.some((t) => t.id === stateBuilderTask), 'builder task leaked into task list');
  const detail = await api(page, `/api/tasks/${stateBuilderTask}`);
  assert(detail.status === 403 || detail.status === 404, `builder task should not be reachable as a business task (got ${detail.status})`);
  return stateBuilderTask;
});

await check('上传可选业务资料并显示抽取状态', async () => {
  await page.getByRole('tab', { name: /资料/ }).click();
  await page.locator('input[type=file]').first().setInputFiles({
    name: 'tender-spec.md',
    mimeType: 'text/markdown',
    buffer: Buffer.from('# 投标规范\n\n所有技术条款必须逐条响应。\n报价只使用任务材料中的清单。\n'),
  });
  await page.getByText('tender-spec.md').first().waitFor({ timeout: 15000 });
  const state = await api(page, '/api/scenario');
  const source = state.body.sources.find((s) => s.name === 'tender-spec.md');
  assert(source?.state === 'READY', `source state ${source?.state}`);
  assert(source.chars > 10, 'source text not extracted');
  return `${source.chars} 字已抽取`;
});

await check('上传 Skill 并绑定到角色（写入草稿）', async () => {
  await page.getByRole('tab', { name: /扩展与连接/ }).click();
  await page.locator('input[type=file]').last().setInputFiles({
    name: 'SKILL.md',
    mimeType: 'text/markdown',
    buffer: Buffer.from('# 条款逐条核对\n\n1. 提取强制条款。\n2. 逐条核对响应。\n3. 输出偏离清单。\n'),
  });
  await page.getByText('条款逐条核对').first().waitFor({ timeout: 15000 });
  await page.getByRole('tab', { name: '预览与修改', exact: true }).click();
  await page.locator('.scenario-preview-head').waitFor({ timeout: 15000 });
  // Binding requires the preview role list; select compliance + skill.
  const selects = page.locator('.scenario-extensions select');
  await page.getByRole('tab', { name: /扩展与连接/ }).click();
  await selects.nth(0).waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForFunction(() => {
    const element = document.querySelector('.scenario-extensions select');
    return element instanceof HTMLSelectElement && !element.disabled;
  }, { timeout: 10000 });
  await selects.nth(0).selectOption('compliance');
  await selects.nth(1).selectOption({ label: '条款逐条核对' });
  await page.waitForFunction(() => {
    const button = [...document.querySelectorAll('button')].find((b) => b.textContent?.includes('绑定到草稿'));
    return button instanceof HTMLButtonElement && !button.disabled;
  }, undefined, { timeout: 10000 });
  await page.getByRole('button', { name: '绑定到草稿' }).click();
  await page.getByText(/Skill 已绑定到草稿中的角色/).waitFor({ timeout: 10000 });
  return 'compliance ← 条款逐条核对';
});

await check('再次应用后 Skill 进入生效配置', async () => {
  await page.getByRole('tab', { name: '预览与修改', exact: true }).click();
  await page.locator('.scenario-preview-head').waitFor({ timeout: 15000 });
  await page.getByRole('button', { name: '确认应用', exact: true }).click();
  await page.getByText(/已应用为当前配置/).waitFor({ timeout: 15000 });
  const state = await api(page, '/api/scenario');
  const compliance = state.body.current.roles.find((r) => r.id === 'compliance');
  assert(compliance.skills.some((s) => s.name === '条款逐条核对'), 'skill missing from applied role');
  return compliance.skills.map((s) => s.name).join(',');
});

await check('应用后可创建业务任务，任务绑定当前修订', async () => {
  const settingsDialog = page.locator('dialog.settings-workspace');
  await page.getByRole('button', { name: '关闭设置' }).click().catch(() => undefined);
  if (await settingsDialog.isVisible().catch(() => false)) {
    await page.keyboard.press('Escape');
  }
  await page.getByRole('button', { name: /新建任务/ }).first().click();
  await page.getByPlaceholder('例如：隆基绿能信贷调查报告').fill('某设备采购投标响应');
  await page.getByRole('button', { name: '创建任务', exact: true }).click();
  await page.locator('textarea').first().waitFor({ state: 'visible', timeout: 15000 });
  const session = await api(page, '/api/session');
  businessTaskId = session.body.tasks[0]?.id;
  assert(businessTaskId, 'business task not created');
  const snap = await api(page, `/api/tasks/${businessTaskId}`);
  assert(snap.body.scenario.roles.includes('technical'), 'task snapshot missing technical role');
  assert(snap.body.scenario.roles.includes('compliance'), 'task snapshot missing compliance role');
  const state = await api(page, '/api/scenario');
  assert(state.body.current.revisionId, 'applied revision missing');
  await page.screenshot({ path: path.join(OUT, 'scenario-06-business-task.png'), fullPage: true });
  return `${businessTaskId} · roles=${snap.body.scenario.roles.join(',')}`;
});

await check('页面无运行期异常', async () => {
  assert(pageErrors.length === 0, pageErrors.join(' | '));
  return 'no pageerror';
});

await browser.close();
fs.writeFileSync(path.join(OUT, 'scenario-results.json'), JSON.stringify({ base: BASE, username, draftId, businessTaskId, results }, null, 2));
const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
if (failed.length) process.exit(1);
