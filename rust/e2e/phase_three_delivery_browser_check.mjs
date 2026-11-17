// Phase three acceptance: frozen delivery, module-only assembly, user confirmation
// and non-document delivery. Runs against a seeded isolated server.
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:18922';
const documentTask = process.env.AF_DOCUMENT_TASK || 'task_phase3_ui';
const answerTask = process.env.AF_ANSWER_TASK || 'task_phase3_answer';
const out = process.env.AF_E2E_OUT || 'docs/validation/2026-11-17/phase-three/browser';
fs.mkdirSync(out, { recursive: true });

const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
const errors = [];
try {
  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
  const page = await context.newPage();
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('dialog', (dialog) => void dialog.accept());
  await page.goto(base);
  await page.getByLabel('用户名', { exact: true }).fill(process.env.AF_USER || 'phase3');
  await page.getByLabel('密码', { exact: true }).fill(process.env.AF_PASSWORD || 'phase3-acceptance-only');
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.sidebar-logout').waitFor();

  // Document delivery: assembled from finalized modules, waiting for user review.
  await page.goto(`${base}/?task=${documentTask}`);
  await page.getByRole('heading', { name: '流动性交付（文档）' }).waitFor();
  await page.getByRole('button', { name: '依据与交付', exact: true }).click();
  const panel = page.locator('.deliverables-panel');
  await panel.getByRole('heading', { name: '交付结果' }).waitFor();
  await panel.getByText('等待用户确认交付').waitFor();
  await panel.getByText('交付文档', { exact: true }).waitFor();
  await panel.getByText('待用户确认', { exact: true }).waitFor();
  await panel.getByText('采用模块与版本').waitFor();
  const rows = panel.locator('.deliverable-table tbody tr');
  assert.equal(await rows.count(), 2, 'two adopted modules must be shown');
  await panel.getByRole('button', { name: '下载', exact: true }).click();
  const download = page.locator('dialog[aria-label="选择报告下载格式"]');
  await download.getByRole('link', { name: /PDF/ }).waitFor();
  assert.ok((await download.getByRole('link', { name: /PDF/ }).getAttribute('href')).includes('format=pdf'));
  assert.ok((await download.getByRole('link', { name: /原生 Markdown/ }).getAttribute('href')).includes('format=md'));
  await download.getByRole('button', { name: '关闭下载选择' }).click();
  await page.screenshot({ path: path.join(out, 'delivery-ready.png'), fullPage: true });

  const snapshotBefore = await (await context.request.get(`${base}/api/tasks/${documentTask}`)).json();
  assert.equal(snapshotBefore.completion.state, 'AWAITING_USER_REVIEW');
  assert.equal(snapshotBefore.deliverables[0].status, 'READY');
  assert.equal(snapshotBefore.deliverables[0].resultRefs.length, 2);
  const reportVersionsBefore = snapshotBefore.artifacts
    .filter((artifact) => artifact.kind === 'report')
    .flatMap((artifact) => artifact.versions);
  assert.ok(reportVersionsBefore.length >= 1, 'assembled document has a downloadable version');
  const artifactDigest = reportVersionsBefore.at(-1).digest;

  // Confirm the delivery from the review node.
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  const dag = page.locator('.dag-section');
  await dag.getByText(/用户复核交付/).click();
  await page.getByRole('button', { name: '确认交付无误', exact: true }).click();
  await page.getByText(/报告已确认复核/).waitFor();
  await page.getByRole('button', { name: '依据与交付', exact: true }).click();
  await panel.getByText('已交付', { exact: true }).first().waitFor();
  await page.screenshot({ path: path.join(out, 'delivery-confirmed.png'), fullPage: true });

  const snapshotAfter = await (await context.request.get(`${base}/api/tasks/${documentTask}`)).json();
  assert.equal(snapshotAfter.completion.state, 'DELIVERED');
  assert.equal(snapshotAfter.deliverables[0].status, 'DELIVERED');
  assert.equal(snapshotAfter.task.status, 'DELIVERED');
  const versionsAfter = snapshotAfter.artifacts
    .filter((artifact) => artifact.kind === 'report')
    .flatMap((artifact) => artifact.versions);
  assert.equal(versionsAfter.at(-1).digest, artifactDigest, 'confirmation must not change content');
  const meta = versionsAfter.at(-1).meta;
  assert.equal(meta.moduleAssembly, true);
  assert.equal(meta.adoptedResults.length, 2);
  assert.ok(meta.adoptedResults.every((item) => item.resultId && item.standardDigest && item.version));

  // Non-document delivery: answer, completed without a report artifact.
  await page.goto(`${base}/?task=${answerTask}`);
  await page.getByRole('heading', { name: '单指标直接答复' }).waitFor();
  await page.getByRole('button', { name: '依据与交付', exact: true }).click();
  const answerPanel = page.locator('.deliverables-panel');
  await answerPanel.getByText('直接答复', { exact: true }).first().waitFor();
  await answerPanel.getByText(/流动比率为 1.21/).waitFor();
  await answerPanel.getByText('已交付', { exact: true }).first().waitFor();
  assert.equal(await answerPanel.getByRole('button', { name: '下载', exact: true }).count(), 0, 'a direct answer has no report download');
  const answerSnapshot = await (await context.request.get(`${base}/api/tasks/${answerTask}`)).json();
  assert.equal(answerSnapshot.completion.state, 'DELIVERED');
  assert.equal(
    answerSnapshot.artifacts.filter((artifact) => artifact.kind === 'report').length,
    0,
    'non-document delivery must not create a report artifact'
  );

  // Narrow viewport must not overflow the page.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${base}/?task=${documentTask}`);
  await page.getByRole('button', { name: '依据与交付', exact: true }).click();
  await page.locator('.deliverables-panel').waitFor();
  const width = await page.evaluate(() => ({ viewport: innerWidth, document: document.documentElement.scrollWidth }));
  assert.ok(width.document <= width.viewport, JSON.stringify(width));
  await page.screenshot({ path: path.join(out, 'delivery-mobile.png'), fullPage: true });

  assert.deepEqual(errors, []);
  fs.writeFileSync(
    path.join(out, 'acceptance.json'),
    JSON.stringify(
      {
        ok: true,
        documentTask,
        answerTask,
        completionBefore: snapshotBefore.completion,
        completionAfter: snapshotAfter.completion,
        adoptions: meta.adoptedResults.map((item) => ({
          nodeId: item.nodeId,
          resultId: item.resultId,
          version: item.version,
          deliveryMode: item.deliveryMode,
          standardDigest: item.standardDigest,
        })),
        artifactDigest,
        answerDelivery: answerSnapshot.completion,
        answerReportVersions: answerSnapshot.artifacts.filter((artifact) => artifact.kind === 'report').length,
        mobileWidth: width,
        pageErrors: errors,
      },
      null,
      2
    )
  );
  console.log('Phase three browser acceptance passed');
} finally {
  await browser.close();
}
