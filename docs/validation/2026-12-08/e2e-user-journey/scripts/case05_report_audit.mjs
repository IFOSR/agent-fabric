// Case 05 + 07: a reviewer opens a delivered/reviewing historical task —
// reads the delivery and basis, downloads both report formats, checks the
// digest, opens materials, exports the full audit package and verifies its
// completeness manifest. Also checks that a stale report version is refused.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {
  ARTIFACTS, BASE, api, clip, launch, save, shot, sleep,
} from './lib.mjs';

const taskId = process.env.AF_REPORT_TASK || 'task_22e8da01b500';
const record = { base: BASE, taskId, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 300) : detail ?? '');
};
const sha256 = (buffer) => crypto.createHash('sha256').update(buffer).digest('hex');

const { browser, context, page, errors } = await launch();
try {
  // Reviewer identity is one of the configured users; the UI password login is
  // not provisioned for it, so the harness uses the documented dev-login entry
  // and then drives the UI exactly like the reviewer.
  const loginRes = await api(page, '/api/session/login', { method: 'POST', data: { userId: 'user_manager' } });
  assert.equal(loginRes.status, 200, loginRes.text);
  await page.goto(`${BASE}/?task=${taskId}`, { waitUntil: 'domcontentloaded' });
  await page.locator('.chat-layout').waitFor({ timeout: 20000 });
  const headerText = await page.locator('main').innerText();
  check('复核人可打开历史任务', headerText.includes('用例A') || headerText.includes('光伏行业银行信贷分析报告'),
    { taskTitleHead: headerText.slice(0, 200) });
  await shot(page, 'case05-01-task-open');

  // Execution graph for the historical task.
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  await page.locator('.dag-node').first().waitFor({ timeout: 20000 });
  const nodeCount = await page.locator('.dag-node').count();
  check('执行图展示历史步骤与责任 Agent', nodeCount > 0, { nodeCount });
  await shot(page, 'case05-02-execution-graph');

  // Delivery workspace.
  await page.getByRole('button', { name: '交付与依据', exact: true }).click();
  await page.getByRole('heading', { name: '交付与依据', exact: true }).waitFor({ timeout: 20000 });
  await sleep(1500);
  const deliveryText = await page.locator('main').innerText();
  record.deliveryText = clip(deliveryText, 6000);
  check('交付页显示报告成果与复核状态', /报告|成果|复核/.test(deliveryText), clip(deliveryText, 800));
  await shot(page, 'case05-03-delivery');

  // The snapshot tells us which report version the UI is showing.
  const full = (await api(page, `/api/tasks/${taskId}?view=full`)).json;
  const report = (full.artifacts || []).find((a) => a.kind === 'report');
  const version = report?.versions?.at(-1);
  record.report = report ? { id: report.id, name: report.name, version: version?.version, versionId: version?.id, digest: version?.digest } : null;
  assert.ok(report, 'task should have a report artifact');

  // Download the report in both formats from the same version.
  const downloadButton = page.getByRole('button', { name: /下载成果|下载报告/ }).first();
  await downloadButton.click();
  await page.getByRole('dialog', { name: '选择报告下载格式' }).waitFor();
  const [mdDownload] = await Promise.all([
    page.waitForEvent('download', { timeout: 120000 }),
    page.locator('.report-format-options a').filter({ hasText: '原生 Markdown' }).click(),
  ]);
  const mdPath = path.join(ARTIFACTS, 'case05-report.md');
  await mdDownload.saveAs(mdPath);
  const md = fs.readFileSync(mdPath);
  record.markdown = { bytes: md.length, sha256: sha256(md), suggested: mdDownload.suggestedFilename(), head: md.toString('utf8').slice(0, 400) };
  check('下载报告 Markdown 成功且非空', md.length > 1000, record.markdown);
  if (report?.versions?.at(-1)?.digest) {
    record.digestMatches = sha256(md).startsWith(report.versions.at(-1).digest) || report.versions.at(-1).digest.startsWith(sha256(md).slice(0, 16));
    check('下载内容摘要与报告版本摘要一致', record.digestMatches, { versionDigest: report.versions.at(-1).digest, fileSha256: sha256(md) });
  }

  await downloadButton.click();
  await page.getByRole('dialog', { name: '选择报告下载格式' }).waitFor();
  const [pdfDownload] = await Promise.all([
    page.waitForEvent('download', { timeout: 120000 }).catch(() => null),
    page.locator('.report-format-options a').filter({ hasText: 'PDF' }).click(),
  ]);
  if (pdfDownload) {
    const pdfPath = path.join(ARTIFACTS, 'case05-report.pdf');
    await pdfDownload.saveAs(pdfPath);
    const pdf = fs.readFileSync(pdfPath);
    record.pdf = { bytes: pdf.length, header: pdf.subarray(0, 5).toString() };
    check('下载报告 PDF 成功且文件头有效', pdf.length > 1000 && pdf.subarray(0, 4).toString() === '%PDF', record.pdf);
  } else {
    check('下载报告 PDF 成功且文件头有效', false, '浏览器未产生下载事件');
  }
  await shot(page, 'case05-04-report-downloaded');

  // Materials: overview, preview and original file.
  await page.getByRole('button', { name: '材料', exact: true }).click();
  await sleep(1800);
  const materialsText = await page.locator('main').innerText();
  record.materialsText = clip(materialsText, 4000);
  check('材料页区分来源并列出材料', /材料|上传|公开|工作文件/.test(materialsText), clip(materialsText, 700));
  await shot(page, 'case05-05-materials');

  // Audit: key records and a complete export package.
  await page.getByRole('button', { name: '审计', exact: true }).click();
  await page.getByRole('heading', { name: '审计', exact: true }).waitFor({ timeout: 20000 });
  await sleep(1500);
  const auditText = await page.locator('main').innerText();
  record.auditText = clip(auditText, 5000);
  check('审计页显示任务决定与记录', /审计|记录|验收|决定/.test(auditText), clip(auditText, 700));
  await page.getByRole('button', { name: '导出完整任务审计包' }).click();
  await page.locator('.audit-export-result').waitFor({ timeout: 180000 });
  const exportText = await page.locator('.audit-export-result').innerText();
  record.exportText = clip(exportText, 3000);
  check('审计包导出成功并给出完整性结论', /完整性/.test(exportText), clip(exportText, 700));
  await shot(page, 'case05-06-audit-export');

  const manifestHref = await page.locator('.audit-export-result a', { hasText: '查看导出清单' }).getAttribute('href');
  assert.ok(manifestHref, 'export manifest link');
  const manifestUrl = manifestHref.startsWith('http') ? manifestHref : BASE + manifestHref;
  const manifestRes = await page.request.get(manifestUrl);
  const manifestText = await manifestRes.text();
  record.manifest = { status: manifestRes.status(), bytes: manifestText.length, sample: clip(manifestText, 800) };
  check('导出清单可下载', manifestRes.status() === 200 && manifestText.length > 100, record.manifest);
  let manifest = null;
  try { manifest = JSON.parse(manifestText); } catch { /* maybe wrapped */ }
  if (manifest) {
    const complete = manifest.completeness?.filesComplete ?? manifest.filesComplete;
    record.completeness = manifest.completeness || null;
    check('导出清单报告文件完整', complete !== false, record.completeness);
    const firstFile = (manifest.files || []).find((f) => f.path && !f.missing);
    if (firstFile) {
      const fileHref = firstFile.url || `/api/tasks/${taskId}/exports/${manifest.exportId || manifest.id}/files/${firstFile.path}`;
      const fileRes = await page.request.get(fileHref.startsWith('http') ? fileHref : BASE + fileHref);
      record.exportedFile = { path: firstFile.path, status: fileRes.status(), bytes: (await fileRes.body()).length };
      check('审计包内单个文件可下载且非空', fileRes.status() === 200 && record.exportedFile.bytes > 0, record.exportedFile);
    }
  }

  // Report confirmation guard: a stale/unknown version must be refused before
  // any state is written. This is a read-only safety check.
  const guard = await api(page, `/api/tasks/${taskId}/report/confirm`, {
    method: 'POST',
    data: { reportVersionId: 'artv_does_not_exist' },
  });
  check('使用失效报告版本确认被拒绝', guard.status >= 400 && guard.status < 500, { status: guard.status, body: clip(guard.text, 300) });
  record.guard = { status: guard.status, body: guard.json };

  // The report review panel itself must explain what the reviewer is checking.
  const reviewEntry = page.getByRole('button', { name: '查看报告复核' }).or(page.getByText('报告已生成，等待你复核')).first();
  if (await reviewEntry.count()) {
    record.reviewPanelPresent = true;
    check('交付页提供报告复核入口', true, '复核卡片/入口可见');
  }

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case05-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case05-07-report-audit.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
