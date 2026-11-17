// Phase two acceptance (task contract, itemized submission and acceptance).
// Runs against an isolated server seeded by the Rust fixture:
//   AF_PHASE2_DATA=/tmp/af-phase2-ui cargo test ... phase_two_ui_fixture -- --ignored
//   rust/target/debug/af-server --config /tmp/af-phase2-ui/af.yaml --port 18921
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:18921';
const taskId = process.env.AF_TASK_ID || 'task_phase2_ui';
const out = process.env.AF_E2E_OUT || 'docs/validation/2026-11-17/phase-two/browser';
fs.mkdirSync(out, { recursive: true });

const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
const errors = [];
try {
  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
  const page = await context.newPage();
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(base);
  await page.getByLabel('用户名', { exact: true }).fill(process.env.AF_USER || 'phase2');
  await page.getByLabel('密码', { exact: true }).fill(process.env.AF_PASSWORD || 'phase2-acceptance-only');
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.sidebar-logout').waitFor();
  await page.goto(`${base}/?task=${taskId}`);
  await page.getByRole('heading', { name: '流动性指标核对（第二阶段验收）' }).waitFor();

  // Run tab: graph carries the frozen contract for every node.
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  const dag = page.locator('.dag-section');
  await dag.waitFor();
  await dag.getByText('委派 · 1 项必需标准').first().waitFor();
  await dag.getByText('主 Agent 自做 · 1 项必需标准').waitFor();

  // Delegated node with an accepted result: contract + itemized verdicts.
  await dag.getByText('流动比率复核（已验收）').click();
  const detail = page.locator('.node-detail');
  await detail.getByText('委派专业角色并验收').waitFor();
  await detail.getByText('验收标准（1 项必需 / 共 1 项）').waitFor();
  await detail.getByText('STD-LIQUIDITY').first().waitFor();
  await detail.getByText('逐项回应（提交自查）').waitFor();
  await detail.getByText('逐项验收结论').waitFor();
  await detail.getByText('通过', { exact: true }).waitFor();
  await page.screenshot({ path: path.join(out, 'accepted-node.png'), fullPage: true });

  // Reworked node: the return states standard, location, issue and expected change.
  await dag.getByText('流动性指标核算（退回）').click();
  await detail.getByText('退回要求（由原责任方修订）').waitFor();
  await detail.getByText(/§1 计算表 · 流动负债合计/).waitFor();
  await detail.getByText(/输入只有年报名称/).waitFor();
  await detail.getByText(/补充 2024 年报页码/).waitFor();
  await page.screenshot({ path: path.join(out, 'rework-node.png'), fullPage: true });

  // Self-executed node: verification record is explicitly not an independent review.
  await dag.getByText('综合说明（主 Agent 自做）').click();
  await detail.getByText('主 Agent 自做并核验').waitFor();
  await detail.getByText('自做核验记录').waitFor();
  await page.screenshot({ path: path.join(out, 'self-verified-node.png'), fullPage: true });

  // Evidence tab shows the same facts, not a second definition of "done".
  await page.getByRole('button', { name: '依据与交付', exact: true }).click();
  await page.getByText('文件与归档记录', { exact: true }).click();
  const results = page.locator('.artifacts');
  await results.getByText('已核验（自做）').first().waitFor();
  await results.getByText('委派验收').first().waitFor();

  // Narrow viewport must not overflow the page.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  await dag.waitFor();
  const width = await page.evaluate(() => ({ viewport: innerWidth, document: document.documentElement.scrollWidth }));
  assert.ok(width.document <= width.viewport, JSON.stringify(width));
  await page.screenshot({ path: path.join(out, 'mobile-run.png'), fullPage: true });

  // The same frozen standard version is what the API exposes to the UI.
  const snapshot = await (await context.request.get(`${base}/api/tasks/${taskId}`)).json();
  const digests = new Set((snapshot.results || []).map((r) => r.standardDigest).filter(Boolean));
  assert.equal(digests.size, 3, 'each delivery keeps the digest it was judged against');
  const rework = snapshot.results.find((r) => r.reviewState === 'REWORK');
  assert.equal(rework.review.decision, 'rework');
  assert.equal(rework.review.reworkItems[0].standardId, 'STD-LIQUIDITY');
  const verified = snapshot.results.find((r) => r.reviewState === 'VERIFIED');
  assert.equal(verified.deliveryMode, 'SELF');
  assert.equal(verified.review.decision, 'self_verify');
  assert.deepEqual(errors, []);
  fs.writeFileSync(
    path.join(out, 'acceptance.json'),
    JSON.stringify(
      {
        ok: true,
        taskId,
        nodeContracts: snapshot.plan.nodes.map((n) => ({ nodeId: n.nodeId, mode: n.spec?.mode, standards: (n.spec?.standards || []).map((s) => s.id) })),
        resultStates: snapshot.results.map((r) => ({ id: r.id, reviewState: r.reviewState, deliveryMode: r.deliveryMode, standardDigest: r.standardDigest, decision: r.review?.decision })),
        reworkItem: rework.review.reworkItems[0],
        selfVerification: { decision: verified.review.decision, note: verified.review.feedback },
        mobileWidth: width,
        pageErrors: errors,
      },
      null,
      2
    )
  );
  console.log('Phase two browser acceptance passed');
} finally {
  await browser.close();
}
