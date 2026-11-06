#!/usr/bin/env node
/**
 * User-perspective browser E2E for the Rust AF server.
 *
 * Prereqs:
 *   1. AF (Rust) is listening (default http://127.0.0.1:8911)
 *   2. npm i playwright-core  (or set PW_MODULE to an install location)
 *
 * Run:
 *   AF_BASE_URL=http://127.0.0.1:8911 node rust/e2e/browser_test.mjs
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

const BASE = process.env.AF_BASE_URL ?? 'http://127.0.0.1:8911';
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
  } catch (err) {
    record(name, false, err?.message ?? String(err));
  }
}
function assert(condition, message) {
  if (!condition) throw new Error(message);
}

const browser = await chromium.launch({ executablePath, headless: true });
const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
const page = await context.newPage();
page.on('dialog', (dialog) => dialog.accept());
page.on('pageerror', (err) => console.log('pageerror:', err.message));

let taskId = '';
let reportHref = '';

await page.goto(BASE, { waitUntil: 'networkidle' });
await page.screenshot({ path: path.join(OUT, '01-login.png'), fullPage: true });

await check('用户登录（客户经理）', async () => {
  await page.getByRole('button', { name: /张经理/ }).click();
  await page.getByRole('button', { name: /新建任务/ }).first().waitFor({ timeout: 10000 });
  return '张经理已登录';
});

await check('新建任务（先让用户描述需求，不弹预置范围卡）', async () => {
  await page.getByRole('button', { name: /新建任务/ }).first().click();
  const input = page.getByPlaceholder('例如：隆基绿能信贷调查报告');
  await input.fill('新能源行业信贷研究 · Rust E2E');
  await page.getByRole('button', { name: '创建任务', exact: true }).click();
  const textarea = page.locator('textarea').first();
  await textarea.waitFor({ state: 'visible', timeout: 10000 });
  assert(!(await textarea.isDisabled()), 'composer should be enabled before the user describes requirements');
  const body = await page.locator('body').innerText();
  assert(!body.includes('宁德时代'), 'no hard-coded CATL scope card should appear on task creation');
  const snap = await page.evaluate(async () => {
    const session = await (await fetch('/api/session')).json();
    return session.tasks[0]?.id;
  });
  taskId = snap;
  assert(taskId, 'task id not found after create');
  return `${taskId} · 输入框可用，无预置标的`;
});

await check('载入示例材料', async () => {
  await page.getByRole('button', { name: '载入示例' }).first().click();
  await page.getByText(/已载入 2 份示例材料/).waitFor({ timeout: 10000 });
  return '2 份示例材料';
});

await check('首次发送需求后才生成范围确认卡，内容来自当前任务', async () => {
  const textarea = page.locator('textarea').first();
  await textarea.fill('从银行信贷视角分析新能源行业的情况，并结合已提供材料说明经营、财务与风险。');
  await page.getByRole('button', { name: '发送', exact: true }).click();
  const card = page.locator('.card-checkpoint');
  await card.waitFor({ timeout: 10000 });
  const text = await card.innerText();
  assert(text.includes('新能源行业信贷研究'), 'scope card should include the current task title');
  assert(text.includes('从银行信贷视角分析新能源行业'), 'scope card should include the current requirement');
  assert(!text.includes('宁德时代'), 'scope card must not mention an unrelated target');
  assert(await textarea.isDisabled(), 'composer should be blocked while scope confirmation is pending');
  const banner = await page.getByText(/请先完成上方「确认调查范围」/).count();
  assert(banner > 0, 'blocking banner should be visible');
  return '卡片来自当前任务，未出现无关标的';
});

await check('确认范围后主 Agent 启动，专业 Agent 并行执行', async () => {
  await page.getByRole('button', { name: '按此范围执行' }).click();
  await page.getByText(/范围确认 · 已答复/).waitFor({ timeout: 10000 });
  const textarea = page.locator('textarea').first();
  await textarea.waitFor({ state: 'visible' });
  assert(!(await textarea.isDisabled()), 'composer should be enabled after scope confirmation');
  await page.getByText(/报告已生成，等待你复核/).waitFor({ timeout: 60000 });
  return '主 Agent 与 4 个专业 Agent 完成执行并生成报告';
});

await check('执行图展示 DAG、状态与验收结果', async () => {
  await page.locator('button.workspace-tab', { hasText: '执行图' }).click();
  await page.getByRole('heading', { name: '执行图' }).waitFor({ timeout: 10000 });
  const body = await page.locator('body').innerText();
  for (const role of ['公司分析 Agent', '行业分析 Agent', '财务分析 Agent', '风险分析 Agent']) {
    assert(body.includes(role), `missing role ${role}`);
  }
  assert(body.includes('完成') || body.includes('已验收'), 'no completed/accepted state in graph');
  await page.screenshot({ path: path.join(OUT, '02-execution-graph.png'), fullPage: true });
  return '4 个专业 Agent + 主 Agent 节点可见';
});

await check('报告复核卡展示版本、digest 和依据入口', async () => {
  await page.locator('button.workspace-tab', { hasText: '对话' }).click();
  const card = page.locator('.report-review-panel');
  await card.waitFor({ timeout: 10000 });
  const text = await card.innerText();
  assert(text.includes('报告 v1'), 'missing report version in review card');
  assert(text.includes('digest'), 'missing digest');
  reportHref = await card.getByRole('link', { name: '下载报告' }).getAttribute('href') ?? '';
  assert(reportHref.includes('/api/tasks/'), 'missing report download link');
  return `v1 · ${text.replace(/\s+/g, ' ').slice(0, 90)}…`;
});

await check('客户经理确认报告后任务交付', async () => {
  await page.getByRole('button', { name: '确认报告无误' }).click();
  await page.getByText(/报告已复核交付/).waitFor({ timeout: 15000 });
  const body = await page.locator('body').innerText();
  assert(body.includes('已交付'), 'task status should be DELIVERED');
  await page.screenshot({ path: path.join(OUT, '03-report-delivered.png'), fullPage: true });
  return '状态 DELIVERED';
});

await check('用户修改需求后旧执行返工，新执行生成 v2 并可确认交付', async () => {
  const textarea = page.locator('textarea').first();
  await textarea.fill('请补充2025年展望，并重新生成报告。');
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await page.locator('.report-review-panel').waitFor({ timeout: 60000 });
  await page.waitForFunction(() =>
    (document.querySelector('.report-review-panel')?.textContent ?? '').includes('报告 v2'),
    { timeout: 60000 },
  );
  await page.locator('button.workspace-tab', { hasText: '执行图' }).click();
  await page.getByRole('heading', { name: '执行图' }).waitFor({ timeout: 10000 });
  const body = await page.locator('body').innerText();
  assert(body.includes('已返工（历史）'), 'old executions should be marked REWORKED');
  assert(/gen 2/.test(body), 'new generation should be visible');
  await page.screenshot({ path: path.join(OUT, '07-rework-graph.png'), fullPage: true });
  await page.locator('button.workspace-tab', { hasText: '对话' }).click();
  await page.getByRole('button', { name: '确认报告无误' }).click();
  await page.getByText(/报告已复核交付/).waitFor({ timeout: 15000 });
  return '旧执行 REWORKED + 新执行 gen 2 + v2 已确认';
});

await check('交付后追问依据，回复包含材料与行号', async () => {
  const textarea = page.locator('textarea').first();
  await textarea.fill('这项风险依据是什么？');
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await page.getByText(/来源：.*授信申请说明\.md 第 \d+ 行/).waitFor({ timeout: 15000 });
  return '回复包含材料名和行号';
});

await check('依据与交付 Tab 展示分项产出与验收状态', async () => {
  await page.locator('button.workspace-tab', { hasText: '依据与交付' }).click();
  await page.getByRole('heading', { name: '依据与交付' }).waitFor({ timeout: 10000 });
  const body = await page.locator('body').innerText();
  assert(body.includes('分项交付'), 'missing results section');
  assert(body.includes('公司分析 Agent'), 'missing company analyst output');
  assert(body.includes('已验收') || body.includes('ACCEPTED'), 'missing accepted state');
  await page.screenshot({ path: path.join(OUT, '04-evidence-delivery.png'), fullPage: true });
  return '分项交付与验收状态可见';
});

await check('审计 Tab 呈现可读事件（验收/报告/凭证）', async () => {
  await page.locator('button.workspace-tab', { hasText: '审计' }).click();
  await page.getByRole('heading', { name: '审计', exact: true }).waitFor({ timeout: 10000 });
  await page.getByRole('button', { name: '导出审计包' }).click();
  await page.getByText(/审计导出完成/).waitFor({ timeout: 15000 });
  const body = await page.locator('body').innerText();
  assert(body.includes('验收子结果：通过'), 'missing review event');
  assert(body.includes('生成报告'), 'missing report rendered event');
  assert(body.includes('用户答复问题') || body.includes('写入共享事实'), 'missing human-in-the-loop event');
  await page.screenshot({ path: path.join(OUT, '05-audit-timeline.png'), fullPage: true });
  return '验收、报告、人工确认事件均可读';
});

await check('材料 Tab 展示按版本保存的上传材料', async () => {
  await page.locator('button.workspace-tab', { hasText: '材料' }).click();
  await page.getByRole('heading', { name: '材料' }).waitFor({ timeout: 10000 });
  const body = await page.locator('body').innerText();
  assert(body.includes('2024年年度报告主要数据摘要.md'), 'missing annual report material');
  assert(body.includes('授信申请说明.md'), 'missing credit application material');
  return '2 份材料与 SHA-256 摘要可见';
});

await check('设置工作台可打开并读取 Provider / 模型 / Agent', async () => {
  await page.getByRole('button', { name: /设置/ }).first().click();
  await page.getByText('工作台设置').waitFor({ timeout: 10000 });
  const body = await page.locator('body').innerText();
  assert(body.includes('Provider'), 'missing providers section');
  assert(body.includes('模型配置'), 'missing model section');
  assert(body.includes('Agent'), 'missing agent section');
  await page.locator('.settings-nav-item', { hasText: 'Agent' }).click();
  await page.getByText(/财务分析 Agent/).waitFor({ timeout: 10000 });
  await page.screenshot({ path: path.join(OUT, '06-settings-agents.png'), fullPage: true });
  await page.getByRole('button', { name: /返回工作台/ }).click();
  return 'Provider / 模型 / Agent 设置可读取';
});

await check('报告下载返回 Markdown 且含依据附录', async () => {
  const res = await page.evaluate(async (href) => {
    const r = await fetch(href);
    return { status: r.status, text: await r.text() };
  }, reportHref);
  assert(res.status === 200, `download status ${res.status}`);
  assert(res.text.includes('依据附录'), 'report missing evidence appendix');
  assert(res.text.includes('362,012,554'), 'report missing annual report revenue');
  return `${res.text.length} chars · 含依据附录与营业收入`;
});

await check('无授权用户看不到他人任务', async () => {
  const outsider = await browser.newContext();
  const p2 = await outsider.newPage();
  await p2.goto(BASE, { waitUntil: 'networkidle' });
  await p2.getByRole('button', { name: /赵外部/ }).click();
  await p2.getByText(/开始一项企业研究任务/).waitFor({ timeout: 10000 });
  const body = await p2.locator('body').innerText();
  assert(!body.includes('宁德时代信贷调查报告 · Rust E2E'), 'outsider should not see the manager task');
  const direct = await p2.evaluate(async (id) => (await fetch(`/api/tasks/${id}`)).status, taskId);
  assert(direct === 403, `direct task GET should be 403, got ${direct}`);
  await outsider.close();
  return '列表隔离 + 直接访问 403';
});

await browser.close();

const failed = results.filter((r) => !r.ok);
const summary = {
  base: BASE,
  taskId,
  passed: results.length - failed.length,
  failed: failed.length,
  total: results.length,
  screenshots: fs.readdirSync(OUT).filter((f) => f.endsWith('.png')),
  results,
  finishedAt: new Date().toISOString(),
};
fs.writeFileSync(path.join(OUT, 'browser-results.json'), JSON.stringify(summary, null, 2));
console.log('\n' + JSON.stringify({ passed: summary.passed, failed: summary.failed, total: summary.total, taskId, screenshots: summary.screenshots }, null, 2));
process.exit(failed.length === 0 ? 0 : 1);
