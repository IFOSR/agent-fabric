import {createRequire} from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
const require=createRequire(import.meta.url);
const {chromium}=require('/Users/yuanjubian/program/metawork/apps/desktop/node_modules/playwright-core');
const base=process.env.AF_BASE_URL||'http://127.0.0.1:8901';
const out=process.env.AF_E2E_OUT||'docs/validation/2026-11-15/formal-e2e';
const phase=process.env.AF_CASE_PHASE||'observe';
fs.mkdirSync(out,{recursive:true});
const file=path.join(out,'case.json');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME||`${process.env.HOME}/Library/Caches/ms-playwright/chromium-1228/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`,headless:true});
const context=await browser.newContext({viewport:{width:1440,height:1000},acceptDownloads:true});
const page=await context.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));
const requirement='请生成隆基绿能科技股份有限公司2025年度的完整信用评价分析报告，以2025年年报为基期并分析近三年趋势。采用光伏领域包，正式报告包含客户概要、风险评价、分项分析、授信建议和敏感性分析，分项分析涵盖行业、企业经营、财务、信用行为和供应链。评分和准入方法由你依据规则选择，我已授权你使用额度公式。必须给出明确准入结论及确切额度，不能出现待确认、待核实、缺口、暂不测算等悬而未决的内容；公开数据自行补充检索，真正需要我决定的事项在生成过程中集中提问。不能为匹配样板结论忽略风险，也不能用两页结论摘要替代完整报告。上传的是公开披露的2025年度报告，请核对合并口径、单位、年度与原始数值。';
try {
  await page.goto(base);await page.getByLabel('用户名',{exact:true}).fill('adam');await page.getByLabel('密码',{exact:true}).fill(process.env.AF_TEST_PASSWORD);await page.getByRole('button',{name:'登录',exact:true}).click();await page.locator('.sidebar-logout').waitFor();
  const session=await(await context.request.get(`${base}/api/session`)).json();assert.equal(session.user.name,'adam');
  const snapshot=async id=>{const r=await context.request.get(`${base}/api/tasks/${id}`);assert.equal(r.status(),200);return r.json()};
  let record;
  if(phase==='start'||phase==='resume_start') {
    if(phase==='start') {
    assert.ok(!fs.existsSync(file),'Case exists; use observe/finish');
    await page.getByRole('button',{name:'＋ 新建任务',exact:true}).first().click();
    await page.getByLabel('任务名称').fill('隆基绿能｜正式报告端到端验收');
    const created=page.waitForResponse(r=>new URL(r.url()).pathname==='/api/tasks'&&r.request().method()==='POST');
    await page.getByRole('button',{name:'创建任务',exact:true}).click();const response=await created;assert.equal(response.status(),201);
    const snap=await response.json();record={taskId:snap.task.id,createdAt:new Date().toISOString(),user:session.user.name,requirement,actions:['login via UI','create via UI']};
    fs.writeFileSync(file,JSON.stringify(record,null,2));
    } else {record=JSON.parse(fs.readFileSync(file));await page.goto(`${base}/?task=${record.taskId}`);}
    await page.locator('.chat-layout').waitFor();
    const upload=page.waitForResponse(r=>r.url().endsWith(`/api/tasks/${record.taskId}/materials`)&&r.request().method()==='POST');
    await page.locator('.composer input[type=file]').setInputFiles(path.join(out,'sources/隆基绿能2025年年度报告.pdf'));
    const uploadResponse=await upload;assert.equal(uploadResponse.status(),200,await uploadResponse.text());record.actions.push('upload annual report PDF via UI');
    await page.waitForTimeout(600);
    const checkpoint=page.locator('.card-checkpoint.card-pending');
    if(await checkpoint.count()) {
      const input=checkpoint.locator('input');if(await input.count()) {await input.fill(requirement);await checkpoint.getByRole('button',{name:'提交答复',exact:true}).click();}
    }
    await page.waitForFunction(()=>!document.querySelector('.composer textarea')?.disabled);
    await page.locator('.composer textarea').fill(requirement);await page.getByRole('button',{name:'发送',exact:true}).click();record.actions.push('send full report request via UI');
    const started = await (await context.request.get(`${base}/api/tasks/${record.taskId}`)).json();
    assert.ok(!started.requests.some(r => r.status === 'PENDING' && r.checkpointId === 'scope'), 'report requests also start without a fixed scope confirmation');
    record.actions.push('requirement starts directly without scope confirmation');
    fs.writeFileSync(file,JSON.stringify(record,null,2));
  } else {
    record=JSON.parse(fs.readFileSync(file));await page.goto(`${base}/?task=${record.taskId}`);await page.locator('.chat-layout').waitFor();
  }
  if(phase==='answer') {
    const card=page.locator('.card-pending').filter({hasText:process.env.AF_QUESTION_TITLE});await card.waitFor();
    await card.locator('input').fill(process.env.AF_CASE_MESSAGE);await card.getByRole('button',{name:'提交答复',exact:true}).click();
    record.actions.push('answer through UI: '+process.env.AF_CASE_MESSAGE);fs.writeFileSync(file,JSON.stringify(record,null,2));
  }
  if(phase==='message') {
    assert.ok(process.env.AF_CASE_MESSAGE);await page.locator('.composer textarea').fill(process.env.AF_CASE_MESSAGE);await page.getByRole('button',{name:'发送',exact:true}).click();record.actions.push('user clarification: '+process.env.AF_CASE_MESSAGE);fs.writeFileSync(file,JSON.stringify(record,null,2));
  }
  if(phase==='stop') {
    const stopped=await context.request.post(`${base}/api/tasks/${record.taskId}/stop`);
    assert.equal(stopped.status(),200,await stopped.text());
    record.actions.push('stop superseded isolated validation via authenticated API; preserve drafts and evidence');
    fs.writeFileSync(file,JSON.stringify(record,null,2));
    await page.reload();await page.locator('.chat-layout').waitFor();
  }
  const snap=await snapshot(record.taskId);const reports=snap.artifacts.filter(a=>a.kind==='report').flatMap(a=>a.versions);
  const summary={taskId:record.taskId,status:snap.task.status,createdAt:record.createdAt,observedAt:new Date().toISOString(),revisionId:snap.domain?.revisionId,
    executions:snap.executions.map(e=>({id:e.id,role:e.role,stage:e.stage,runState:e.runState,error:e.error})),findings:snap.findings.length,
    reports:reports.map(v=>({id:v.id,assurance:v.meta?.assurance?.decisionBoundary,decision:v.meta?.assurance?.decision})),
    pendingRequests:snap.requests.filter(r=>r.status==='PENDING').map(r=>({id:r.id,title:r.title,question:r.question,kind:r.kind})),pageErrors:errors};
  fs.writeFileSync(path.join(out,'latest-status.json'),JSON.stringify(summary,null,2));
  fs.writeFileSync(path.join(out,'latest-page.txt'),await page.locator('body').innerText());
  await page.screenshot({path:path.join(out,'user-task.png'),fullPage:false});
  if(phase==='request_review') {
    const card=page.locator('.card-pending').filter({hasText:process.env.AF_QUESTION_TITLE||'SPI'});
    assert.equal(await card.count(),1,'one answerable SPI decision card');
    await card.scrollIntoViewIfNeeded();
    await card.screenshot({path:path.join(out,'spi-decision-card.png')});
    assert.ok(summary.pendingRequests.some(r=>(r.title+' '+r.question).includes('SPI')));
    assert.ok(await card.locator('input,button,textarea').count(),'request must offer a response control');
    assert.deepEqual(errors,[]);
    fs.writeFileSync(path.join(out,'spi-request-browser-results.json'),JSON.stringify({...summary,result:'PASS',validationScope:'answerable_business_decision_visible_in_browser',businessAcceptance:'pending SPI data or explicit scope decision'},null,2));
  }
  if(phase==='finish') {
    if(process.env.AF_MIN_REPORT_VERSION) assert.ok(reports.some(v=>Number(v.version)>=Number(process.env.AF_MIN_REPORT_VERSION)),'requested report revision is not published');
    assert.ok(['REVIEWING','DELIVERED'].includes(snap.task.status));assert.ok(reports.length>0,'must be a server generated report, not uploaded material');
    const last=reports.at(-1);assert.equal(last.meta.assurance.canPublish,true);assert.equal(last.meta.assurance.decisionBoundary,'decision_complete');
    assert.equal(last.meta.assurance.decision.status,'declined');assert.equal(last.meta.assurance.decision.incrementalLimitCny,0);
    await page.locator('button.workspace-tab').filter({hasText:'对话'}).click();
    for(const [pattern,name] of [[/原生 Markdown/,'actual-report.md'],[/^PDF/,'actual-report.pdf']]) {
      await page.getByRole('button',{name:'下载报告',exact:true}).last().click();const dialog=page.getByRole('dialog',{name:'选择报告下载格式'});await dialog.waitFor();
      const download=page.waitForEvent('download');await dialog.getByRole('link',{name:pattern}).click();await(await download).saveAs(path.join(out,name));
    }
    const md=fs.readFileSync(path.join(out,'actual-report.md'),'utf8');
    for(const title of ['一、客户概要','二、风险评价','三、分项分析','四、授信建议','五、敏感性分析'])assert.ok(md.includes('## '+title),title);
    assert.match(md,/拒绝新增授信/);assert.match(md,/新增建议额度为 0 元/);assert.doesNotMatch(md,/待确认|待核实|待补充|资料缺口|暂不可算|暂不测算/);
    assert.ok(md.length>6000,'full business report, not a short summary');assert.ok(fs.readFileSync(path.join(out,'actual-report.pdf')).subarray(0,5).equals(Buffer.from('%PDF-')));
    for(const tab of ['依据与交付','审计','材料','执行图']) {await page.locator('button.workspace-tab').filter({hasText:tab}).click();await page.screenshot({path:path.join(out,`tab-${tab}.png`),fullPage:false});}
    await page.setViewportSize({width:390,height:844});assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    assert.deepEqual(errors,[]);summary.result='PASS';summary.validationScope='login_upload_publication_download_ui';summary.businessAcceptance='requires separate content review; publication is not business approval';summary.characters=md.length;summary.markdownDownload=true;summary.pdfDownload=true;summary.elapsedSeconds=(Date.now()-Date.parse(record.createdAt))/1000;
    fs.writeFileSync(path.join(out,'browser-results.json'),JSON.stringify(summary,null,2));
  }
  console.log(JSON.stringify(summary,null,2));
} finally {await context.close();await browser.close();}
