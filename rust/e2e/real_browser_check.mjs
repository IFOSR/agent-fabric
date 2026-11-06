#!/usr/bin/env node
// Read-only browser check against a running REAL-mode AF server.
// Opens the most recent task with the given title, verifies the execution graph,
// and writes a screenshot. It does not create tasks or answer cards.
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
const require = createRequire(import.meta.url);
let playwright;
try { playwright = require('playwright-core'); } catch { playwright = require('/tmp/af-e2e/node_modules/playwright-core'); }
const { chromium } = playwright;
const BASE = process.env.AF_BASE_URL ?? 'http://127.0.0.1:8901';
const TITLE = process.env.AF_TASK_TITLE ?? '新能源行业 2025 年信贷调查';
const OUT = process.env.AF_E2E_OUT ?? path.join(process.cwd(), 'screenshots');
fs.mkdirSync(OUT, { recursive: true });
const executablePath = process.env.AF_CHROME ?? `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1228/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;
const browser = await chromium.launch({ executablePath, headless: true });
const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } });
await page.goto(BASE, { waitUntil: 'networkidle' });
await page.getByRole('button', { name: /张经理/ }).click();
await page.getByRole('button', { name: /新建任务/ }).first().waitFor({ timeout: 10000 });
const taskText = page.getByText(new RegExp(TITLE)).first();
await taskText.waitFor({ timeout: 10000 });
await taskText.click();
await page.locator('textarea').first().waitFor({ state: 'visible', timeout: 10000 });
const body = await page.locator('body').innerText();
const checks = [
  ['task title visible', body.includes(TITLE)],
  ['real agent message visible', /主 Agent|行业分析|执行/.test(body)],
  ['no simulated engine banner', !body.includes('模拟引擎')],
];
let graph = false;
const graphTab = page.locator('button.workspace-tab', { hasText: '执行图' });
if (await graphTab.count()) {
  await graphTab.click();
  await page.getByRole('heading', { name: '执行图' }).waitFor({ timeout: 10000 });
  graph = true;
  const graphBody = await page.locator('body').innerText();
  checks.push(['execution graph has roles', /行业分析 Agent|财务分析 Agent|风险|公司分析/.test(graphBody)]);
}
await page.screenshot({ path: path.join(OUT, '08-real-agent.png'), fullPage: true });
console.log(JSON.stringify({ base: BASE, title: TITLE, graph, checks }, null, 2));
await browser.close();
if (checks.some(([, ok]) => !ok)) process.exit(1);
