// Existing-account check of report exports and Agent conversation panes.
import {createRequire} from 'node:module';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import crypto from 'node:crypto';

const require = createRequire(import.meta.url);
const {chromium} = require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const taskId = process.env.AF_TASK_ID;
assert.ok(taskId, 'AF_TASK_ID required');
const browser = await chromium.launch({executablePath: process.env.AF_CHROME, headless: true});
const output = process.env.AF_E2E_OUT;
if (output) fs.mkdirSync(output, {recursive: true});
const results = [];
try {
  for (const width of [1440, 390]) {
    const context = await browser.newContext({storageState: process.env.AF_STORAGE_STATE, viewport: {width, height: 900}, acceptDownloads: true});
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    const base = process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
    await page.goto(`${base}/?task=${taskId}`);
    if (!process.env.AF_STORAGE_STATE) {
      assert.ok(process.env.AF_TEST_PASSWORD, 'AF_TEST_PASSWORD required without AF_STORAGE_STATE');
      await page.getByLabel('用户名', {exact: true}).fill(process.env.AF_TEST_USER || 'adam');
      await page.locator('input[type=password]').fill(process.env.AF_TEST_PASSWORD);
      await page.getByRole('button', {name: '登录', exact: true}).click();
    }
    await page.locator('.chat-layout').waitFor();
    await page.getByRole('button', {name: '按 Agent 分块'}).click();
    const focus = page.getByRole('group', {name: '协作视图'});
    const top = await focus.evaluate(node => node.getBoundingClientRect().top);
    await page.locator('.chat-scroll').evaluate(node => { node.scrollTop = Math.min(800, node.scrollHeight); });
    assert.equal(await focus.evaluate(node => node.getBoundingClientRect().top), top);
    assert.ok(await focus.isVisible());
    const panes = page.locator('.agent-conversation');
    await panes.first().waitFor();
    assert.ok(await panes.count() > 1);
    await panes.first().locator('.agent-pane-toggle').click();
    assert.equal(await page.locator('.agent-conversation:visible').count(), 1);
    await panes.first().locator('.agent-pane-toggle').click();
    assert.ok(await page.locator('.agent-conversation:visible').count() > 1);
    await page.getByRole('button', {name: '时序瀑布', exact: true}).click();
    await page.getByRole('button', {name: '下载报告', exact: true}).last().click();
    const dialog = page.getByRole('dialog', {name: '选择报告下载格式'});
    await dialog.waitFor();
    assert.equal(await dialog.getByRole('link').count(), 2);
    const links = await dialog.getByRole('link').evaluateAll(nodes => nodes.map(node => node.href));
    const markdown = await context.request.get(links.find(url => url.includes('format=md')));
    assert.equal(markdown.status(), 200);
    assert.match(markdown.headers()['content-type'], /text\/markdown/);
    const pdf = await context.request.get(links.find(url => url.includes('format=pdf')));
    assert.equal(pdf.status(), 200);
    assert.equal((await pdf.body()).subarray(0, 4).toString(), '%PDF');
    const snapshot = await (await context.request.get(`${base}/api/tasks/${taskId}`)).json();
    const versionId = new URL(links[0]).pathname.split('/').at(-1);
    const version = snapshot.artifacts.flatMap(item => item.versions).find(item => item.id === versionId);
    assert.equal(crypto.createHash('sha256').update(await markdown.body()).digest('hex'), version.digest);
    await page.reload(); await page.locator('.chat-layout').waitFor();
    const reloaded=await (await context.request.get(`${base}/api/tasks/${taskId}`)).json();
    const sameVersion=reloaded.artifacts.flatMap(item=>item.versions).find(item=>item.id===versionId);
    assert.equal(sameVersion.digest,version.digest);
    assert.equal(sameVersion.meta?.assuranceDigest,version.meta?.assuranceDigest);
    await page.getByRole('button',{name:'下载报告',exact:true}).last().click();
    if (output) await page.screenshot({path: `${output}/download-${width}.png`});
    const mdDownload = page.waitForEvent('download');
    await dialog.getByRole('link', {name: /原生 Markdown/}).click();
    assert.match((await mdDownload).suggestedFilename(), /\.md$/);
    await page.getByRole('button', {name: '下载报告', exact: true}).last().click();
    const pdfDownload = page.waitForEvent('download');
    await dialog.getByRole('link', {name: /^PDF/}).click();
    assert.match((await pdfDownload).suggestedFilename(), /\.pdf$/);
    await page.locator('button.workspace-tab').filter({hasText: '材料'}).click();
    const report = page.locator('.material-group-final .material.clickable').first();
    await report.getByRole('button', {name: '下载', exact: true}).click();
    await page.getByRole('dialog', {name: '选择报告下载格式'}).waitFor();
    assert.equal(await page.locator('.preview-backdrop').count(), 0, 'download must not open material preview');
    await page.keyboard.press('Escape');
    // Exercise the native report preview with a controlled sample response.
    // No report versions or historical records are modified by this fixture.
    const actual=process.env.AF_ACTUAL_REPORT==='1';
    const sample = actual ? (await markdown.body()).toString() : fs.readFileSync(process.env.AF_REPORT_SAMPLE || new URL('../../docs/validation/2026-11-14/report-readability/longi-credit-readable.md', import.meta.url), 'utf8');
    const expectedCharts = actual ? (sample.match(/!\[[^\]]*\]\(data:image\/svg\+xml,/g)||[]).length : Number(process.env.AF_REPORT_CHARTS || 5);
    const expectedTables = actual ? (sample.match(/^\|[\s:|\-]*---[\s:|\-]*\|$/gm)||[]).length : Number(process.env.AF_REPORT_TABLES || 21);
    if(!actual) await page.route(`**/api/tasks/${taskId}/artifacts/*?inline=1`, route => route.fulfill({status: 200, contentType: 'text/plain; charset=utf-8', body: sample}));
    if(actual && output && width===1440) {fs.writeFileSync(`${output}/actual-report.md`,await markdown.body());fs.writeFileSync(`${output}/actual-report.pdf`,await pdf.body());}
    await report.click();
    await page.locator('.preview-body').waitFor();
    if(expectedCharts>0) await page.locator('.md-report-chart').first().waitFor({state: 'attached'});
    if(expectedTables>0) await page.locator('.preview-body .md-table-wrap').first().waitFor({state: 'attached'});
    const charts = page.locator('.md-report-chart');
    assert.equal(await charts.count(), expectedCharts);
    await page.waitForFunction(() => [...document.querySelectorAll('.md-report-chart')].every(img => img.complete && img.naturalWidth > 0));
    assert.ok(!(await page.locator('.preview-body').innerText()).includes('data:image/svg+xml,'));
    assert.equal(await page.locator('.preview-body .md-table-wrap').count(), expectedTables);
    if(expectedCharts>0) await charts.first().scrollIntoViewIfNeeded();
    if (output) await page.screenshot({path: `${output}/preview-${width}.png`});
    if(expectedCharts>0) assert.ok(await page.locator('.md-chart-wrap').first().evaluate(wrapper => wrapper.getBoundingClientRect().right <= innerWidth));
    assert.ok(await page.locator('.preview-body').evaluate(body => body.scrollWidth <= body.clientWidth), 'Report preview must wrap prose and keep wide charts/tables in their own scroll regions');
    assert.ok(await page.locator('.preview-body .md-chart-wrap, .preview-body .md-table-wrap').evaluateAll(wrappers => wrappers.every(wrapper => {
      const rect = wrapper.getBoundingClientRect();
      return rect.left >= 0 && rect.right <= innerWidth;
    })), 'Every chart and table must stay within the viewport');
    await page.locator('.preview-head').getByRole('button', {name: '下载报告', exact: true}).click();
    await page.getByRole('dialog', {name: '选择报告下载格式'}).waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('.preview-backdrop').count(), 1, 'Escape closes format chooser before report preview');
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    assert.deepEqual(errors, []);
    results.push({width, fixedViewSwitcher: true, agentPaneExpansion: true, markdownDigest: true, refreshPreservesDigests:true, actualDownloads: ['md', 'pdf'], reportPreview: {mode:actual?'actual task report':'controlled response fixture',charts: expectedCharts, tables: expectedTables}, pageErrors: errors});
    console.log(`PASS ${width}px: Agent panes, MD/PDF downloads, ${expectedCharts} charts, ${expectedTables} tables, no browser errors`);
    await context.close();
  }
  if (output) fs.writeFileSync(`${output}/browser-results.json`, JSON.stringify(results, null, 2));
} finally {
  await browser.close();
}
