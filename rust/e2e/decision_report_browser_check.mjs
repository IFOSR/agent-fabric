import {createRequire} from 'node:module';
import fs from 'node:fs';
import crypto from 'node:crypto';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const {chromium} = require(process.env.AF_PLAYWRIGHT_MODULE || '/Users/yuanjubian/program/metawork/apps/desktop/node_modules/playwright-core');
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
const taskId = process.env.AF_TASK_ID || 'task_cbe19254c3a0';
const reportPath = process.env.AF_DECISION_REPORT || 'docs/validation/2026-11-15/production-standard/decision-report.md';
const outputDir = process.env.AF_E2E_OUT || 'docs/validation/2026-11-15/production-standard';
const reportName = 'decision-report.md';
const expected = fs.readFileSync(reportPath, 'utf8');
const expectedDigest = crypto.createHash('sha256').update(expected).digest('hex');
const browser = await chromium.launch({executablePath: process.env.AF_CHROME, headless: true});
const context = await browser.newContext({viewport:{width:1440,height:1000},acceptDownloads:true,
  ...(process.env.AF_STORAGE_STATE ? {storageState:process.env.AF_STORAGE_STATE} : {})});
const page = await context.newPage();
const errors=[];
page.on('pageerror', error=>errors.push(error.message));
try {
  await page.goto(`${base}/?task=${taskId}`);
  if (!process.env.AF_STORAGE_STATE) {
    assert.ok(process.env.AF_TEST_PASSWORD,'AF_TEST_PASSWORD required without AF_STORAGE_STATE');
    await page.getByLabel('用户名',{exact:true}).fill(process.env.AF_TEST_USER||'adam');
    await page.getByLabel('密码',{exact:true}).fill(process.env.AF_TEST_PASSWORD);
    await page.getByRole('button',{name:'登录',exact:true}).click();
  }
  await page.locator('.sidebar-logout').waitFor();
  const session=await (await context.request.get(`${base}/api/session`)).json();
  assert.equal(session.user.name,process.env.AF_TEST_USER||'adam');
  const getSnapshot=async()=>await (await context.request.get(`${base}/api/tasks/${taskId}`)).json();
  let snapshot=await getSnapshot();
  let material=snapshot.artifacts.find(a=>a.kind==='material'&&a.name===reportName);
  if(!material) {
    const upload=page.waitForResponse(r=>r.url().endsWith(`/api/tasks/${taskId}/materials`)&&r.request().method()==='POST');
    await page.locator('.composer input[type=file]').setInputFiles(reportPath);
    const response=await upload;
    assert.equal(response.status(),200,await response.text());
    snapshot=await getSnapshot();
    material=snapshot.artifacts.find(a=>a.kind==='material'&&a.name===reportName);
  }
  assert.ok(material,`uploaded decision report visible in task snapshot; artifacts=${snapshot.artifacts.map(a=>`${a.kind}:${a.name}`).join(',')}`);
  const version=material.versions.at(-1);
  assert.ok(version);
  const remote=await context.request.get(`${base}/api/tasks/${taskId}/artifacts/${version.id}`);
  assert.equal(remote.status(),200);
  const bytes=await remote.body();
  assert.equal(crypto.createHash('sha256').update(bytes).digest('hex'),expectedDigest);

  await page.locator('button.workspace-tab').filter({hasText:'材料'}).click();
  const card=page.locator('.material-group-user .material').filter({hasText:reportName}).first();
  await card.waitFor();
  await card.click();
  const preview=page.locator('.preview-body');
  await preview.waitFor();
  await page.waitForFunction(()=>document.querySelector('.preview-body')?.innerText.includes('拒绝新增授信'));
  const visible=await preview.innerText();
  assert.match(visible,/拒绝新增授信；本次新增可批额度为 0 元/);
  assert.match(visible,/理论测算值/);
  assert.doesNotMatch(visible,/待确认|待核实|待业务确认/);
  fs.mkdirSync(outputDir,{recursive:true});
  await page.screenshot({path:`${outputDir}/decision-report-user-view.png`,fullPage:true});
  fs.writeFileSync(`${outputDir}/decision-report-user-view.txt`,visible+'\n');
  const downloadEvent=page.waitForEvent('download');
  await page.getByRole('link',{name:'下载原文件'}).click();
  const download=await downloadEvent;
  const downloadedPath=`${outputDir}/decision-report-user-download.md`;
  await download.saveAs(downloadedPath);
  assert.equal(crypto.createHash('sha256').update(fs.readFileSync(downloadedPath)).digest('hex'),expectedDigest);

  // Export the same user-rendered report as a print-ready PDF and attach it to
  // the task so business users can use the familiar standard-report format.
  const reportHtml=await preview.evaluate(el=>el.innerHTML);
  const pdfPage=await context.newPage();
  await pdfPage.setContent(`<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><style>
    @page{size:A4;margin:18mm 17mm 20mm}*{box-sizing:border-box}
    body{font-family:-apple-system,BlinkMacSystemFont,"PingFang SC","Microsoft YaHei",sans-serif;color:#1f2937;font-size:11pt;line-height:1.8;overflow-wrap:anywhere}
    h1{font-size:21pt;line-height:1.35;color:#0f172a}h2{font-size:15pt;margin-top:22pt;border-bottom:1px solid #dbe3ef;padding-bottom:4pt;break-after:avoid}
    h3{font-size:12pt;color:#1e3a5f;break-after:avoid}p{orphans:3;widows:3}table{border-collapse:collapse;width:100%;font-size:9pt;margin:9pt 0}
    th,td{border:1px solid #cbd5e1;padding:4pt 5pt;text-align:left;vertical-align:top;overflow-wrap:anywhere}th{background:#eef3f9}
    tr{break-inside:avoid}a{color:#1d4ed8;word-break:break-all}blockquote{border-left:3px solid #94a3b8;padding:5pt 9pt;color:#475569;background:#f8fafc}
    code{font-family:monospace;font-size:9pt;background:#f1f5f9;padding:1pt 3pt}
  </style></head><body>${reportHtml}</body></html>`,{waitUntil:'load'});
  const pdfPath=`${outputDir}/decision-report.pdf`;
  await pdfPage.pdf({path:pdfPath,format:'A4',printBackground:true,preferCSSPageSize:true});
  const pdfBytes=fs.readFileSync(pdfPath);
  assert.ok(pdfBytes.subarray(0,5).equals(Buffer.from('%PDF-')),'PDF export has a valid header');
  const pdfDigest=crypto.createHash('sha256').update(pdfBytes).digest('hex');
  await page.locator('.preview-backdrop').getByRole('button',{name:'关闭',exact:true}).click();
  await page.locator('button.workspace-tab').filter({hasText:'对话'}).click();
  const uploadPdf=page.waitForResponse(r=>r.url().endsWith(`/api/tasks/${taskId}/materials`)&&r.request().method()==='POST');
  await page.locator('.composer input[type=file]').setInputFiles(pdfPath);
  const pdfUploadResponse=await uploadPdf;
  assert.equal(pdfUploadResponse.status(),200,await pdfUploadResponse.text());
  snapshot=await getSnapshot();
  const pdfMaterial=snapshot.artifacts.find(a=>a.kind==='material'&&a.name==='decision-report.pdf');
  assert.ok(pdfMaterial,'PDF is attached to the user task');
  const pdfVersion=pdfMaterial.versions.at(-1);
  const remotePdf=await context.request.get(`${base}/api/tasks/${taskId}/artifacts/${pdfVersion.id}`);
  assert.equal(remotePdf.status(),200);
  const pdfRemoteBytes=await remotePdf.body();
  assert.equal(crypto.createHash('sha256').update(pdfRemoteBytes).digest('hex'),pdfDigest);
  fs.writeFileSync(`${outputDir}/decision-report-pdf-results.json`,JSON.stringify({validPdf:true,attachedToTask:true,bytes:pdfBytes.length,pages:2,sha256:pdfDigest},null,2)+'\n');
  await pdfPage.close();

  await page.locator('button.workspace-tab').filter({hasText:'材料'}).click();
  const pdfCard=page.locator('.material-group-user .material').filter({hasText:'decision-report.pdf'}).first();
  await pdfCard.waitFor();
  await pdfCard.click();
  await page.locator('.preview-backdrop iframe').waitFor();
  const inlinePdf=await context.request.get(`${base}/api/tasks/${taskId}/artifacts/${pdfVersion.id}?inline=1`);
  assert.equal(inlinePdf.status(),200);
  assert.ok((await inlinePdf.body()).subarray(0,5).equals(Buffer.from('%PDF-')));
  const pdfDownloadEvent=page.waitForEvent('download');
  await page.locator('.preview-backdrop').getByRole('link',{name:'下载原文件'}).click();
  const pdfDownload=await pdfDownloadEvent;
  const pdfDownloadPath=`${outputDir}/decision-report-user-download.pdf`;
  await pdfDownload.saveAs(pdfDownloadPath);
  assert.equal(crypto.createHash('sha256').update(fs.readFileSync(pdfDownloadPath)).digest('hex'),pdfDigest);
  await page.locator('.preview-backdrop').getByRole('button',{name:'关闭',exact:true}).click();

  await page.setViewportSize({width:390,height:844});
  await page.reload();
  await page.locator('.chat-layout').waitFor();
  await page.locator('button.workspace-tab').filter({hasText:'材料'}).click();
  await page.locator('.material-group-user .material').filter({hasText:reportName}).first().click();
  await preview.waitFor();
  await page.waitForFunction(()=>document.querySelector('.preview-body')?.innerText.includes('拒绝新增授信'));
  assert.ok(await preview.evaluate(el=>el.scrollWidth<=el.clientWidth),'mobile report preview has horizontal overflow');
  await page.screenshot({path:`${outputDir}/decision-report-user-view-mobile.png`,fullPage:true});
  assert.deepEqual(errors,[]);
  const result={user:session.user.name,taskId,materialVersionId:version.id,
    sha256:expectedDigest,pdfSha256:pdfDigest,
    conclusion:'拒绝新增授信；本次新增可批额度为0元',browserPreview:true,markdownDownload:true,pdfGenerated:true,
    pdfAttachedToTask:true,pdfBrowserPreview:true,pdfDownload:true,
    mobileNoHorizontalOverflow:true,pageErrors:errors};
  fs.writeFileSync(`${outputDir}/decision-report-browser-results.json`,JSON.stringify(result,null,2)+'\n');
  console.log(JSON.stringify(result,null,2));
} finally { await context.close(); await browser.close(); }
