// Real user flow: no intercepted responses, database fixtures, or direct tool calls.
// Start once; observe/finish can be rerun against the saved case without creating tasks.
import {createRequire} from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
let chromium;
try { ({chromium} = require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core')); }
catch { ({chromium} = require('/Users/yuanjubian/program/metawork/apps/desktop/node_modules/playwright-core')); }
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
const out = process.env.AF_E2E_OUT || 'docs/validation/2026-11-15/long-task-remediation/browser';
const phase = process.env.AF_CASE_PHASE || 'observe';
const chrome = process.env.AF_CHROME || path.join(process.env.HOME, 'Library/Caches/ms-playwright/chromium-1228/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing');
fs.mkdirSync(out, {recursive:true});
const caseFile = path.join(out, 'case.json');
const errors = [];
const browser = await chromium.launch({executablePath:chrome, headless:true});
const testTitle = '整改网页验收｜三年收入同比与真实缺口｜2026-11-15';
const requirement = `这是明确标注的虚构样本验收，不是真实企业授信。仅使用上传的“整改验收样本.txt”，不要联网、不要套用真实企业数据，也不需要再向我索取材料。请完成冻结光伏领域包要求的研究报告，保留八章、95项义务，资料没有的项目逐项披露缺口、影响及补证路径，不得填零、编造数字或把缺口当已核实。请由主Agent直接完成这个小样本，不必另派专业Agent。
重点核对：三年营业收入原始期间分别保留，单位表头为万元，使用冻结 K-CALC-REVENUE-GROWTH 计算两个同比；2024年应为25%，2025年应为20%。输入必须有真实 sourcePeriod，不要把前期原值改成本期。材料里的电池研发效率不能作为物流成本占比；物流成本未提供，应保留为未核实缺口。研究成果只能作为测试研究稿，不能声称正式准入、评分或额度已获授权。
按既有草稿能力增量保存，使用 useDraft=true 做完整预检，根据具体 issues 局部修复，保持同一title和候选摘要发布报告。请推进到报告供用户复核，或在真实不可解决的问题上明确阻塞，不要只给计划。`;
const material = `整改验收样本（虚构公司，仅供软件验收，不能作为真实授信依据）
主体：验收样本光伏有限公司（虚构）。范围：合并口径。币种：人民币。
以下是样本自行提供的收入汇总，并非经审计财务报表。
单位：万元
年度 | 营业收入
2023年 | 8,000.00
2024年 | 10,000.00
2025年 | 12,000.00
样本说明：上述三个完整会计年度采用一致合并口径，仅提供营业收入原值。
研发说明：2024年BC/HIBC电池研发转换效率为28.13%，2025年为28.50%。
上述研发转换效率不是物流成本占比，不得绑定到物流成本指标。
物流成本金额与物流成本占比均未提供。其他财务科目、负债、现金流、财务事件、行业排名、行业七指标、征信、政策授权与准入额度参数均未提供。
所有未提供资料需保留明确缺口，不得推断没有风险，也不得补造数据。
`;

try {
  const context = await browser.newContext({viewport:{width:1440,height:1000}, acceptDownloads:true,
    ...(process.env.AF_STORAGE_STATE ? {storageState:process.env.AF_STORAGE_STATE} : {})});
  const page = await context.newPage();
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(base);
  if (!process.env.AF_STORAGE_STATE) {
    assert.ok(process.env.AF_TEST_PASSWORD, 'AF_TEST_PASSWORD or AF_STORAGE_STATE required');
    await page.getByLabel('用户名', {exact:true}).fill(process.env.AF_TEST_USER || 'adam');
    await page.getByLabel('密码', {exact:true}).fill(process.env.AF_TEST_PASSWORD);
    await page.getByRole('button', {name:'登录',exact:true}).click();
  }
  await page.locator('.sidebar-logout').waitFor({timeout:20000});
  const session = await (await context.request.get(`${base}/api/session`)).json();
  assert.equal(session.user.name, process.env.AF_TEST_USER || 'adam');
  const snapshot = async taskId => {
    const response = await context.request.get(`${base}/api/tasks/${taskId}`);
    assert.equal(response.status(),200);
    return response.json();
  };
  const tab = async name => page.locator('button.workspace-tab').filter({hasText:name}).click();
  const shot = async name => page.screenshot({path:path.join(out,name),fullPage:false});
  const assertDirectStart = async record => {
    const snap = await snapshot(record.taskId);
    assert.ok(!snap.requests.some(r => r.status === 'PENDING' && r.checkpointId === 'scope'),
      'new requirements must not create a fixed scope confirmation');
    record.actions.push('requirement starts directly without scope confirmation');
  };

  if (phase === 'start') {
    assert.ok(!fs.existsSync(caseFile), 'Case already exists; use observe/finish instead of creating duplicates');
    await shot('01-adam-signed-in.png');
    const stoppedId = 'task_2bf5f4d3d017';
    const stopped = await snapshot(stoppedId);
    assert.equal(stopped.task.status,'STOPPED');
    await page.goto(`${base}/?task=${stoppedId}`);
    await page.locator('.chat-layout').waitFor();
    assert.match(await page.locator('body').innerText(),/已停止/);
    await shot('02-historical-task-stopped.png');
    await page.goto(base);
    await page.getByRole('button',{name:'＋ 新建任务',exact:true}).first().click();
    await page.getByLabel('任务名称').fill(testTitle);
    const created = page.waitForResponse(r=>new URL(r.url()).pathname==='/api/tasks' && r.request().method()==='POST');
    await page.getByRole('button',{name:'创建任务',exact:true}).click();
    const response = await created;
    assert.equal(response.status(),201,await response.text());
    const snap = await response.json();
    const record = {base,user:session.user.name,taskId:snap.task.id,title:testTitle,createdAt:new Date().toISOString(),
      historicalTask:{id:stoppedId,status:stopped.task.status},actions:['browser login','historical task read','create task via UI']};
    fs.writeFileSync(caseFile,JSON.stringify(record,null,2));
    await page.locator('.chat-layout').waitFor();
    fs.writeFileSync(path.join(out,'整改验收样本.txt'),material);
    const upload = page.waitForResponse(r=>r.url().endsWith(`/api/tasks/${snap.task.id}/materials`) && r.request().method()==='POST');
    await page.locator('.composer input[type=file]').setInputFiles(path.join(out,'整改验收样本.txt'));
    assert.ok((await upload).ok());
    await page.waitForTimeout(1000);
    const checkpoint = page.locator('.card-checkpoint.card-pending');
    if (await checkpoint.count()) {
      await checkpoint.locator('input').fill(requirement);
      await checkpoint.getByRole('button',{name:'提交答复',exact:true}).click();
      await page.waitForFunction(()=>!document.querySelector('.composer textarea')?.disabled);
      record.actions.push('upload sample via UI','answer scope checkpoint via UI');
    }
    const composer = page.locator('.composer textarea');
    await composer.fill(requirement);
    const sent = page.waitForResponse(r=>r.url().endsWith(`/api/tasks/${snap.task.id}/messages`) && r.request().method()==='POST');
    await page.getByRole('button',{name:'发送',exact:true}).click();
    assert.ok((await sent).ok());
    record.actions.push('send research request via UI');
    await assertDirectStart(record);
    fs.writeFileSync(caseFile,JSON.stringify(record,null,2));
    await shot('03-case-started.png');
    console.log(JSON.stringify(record,null,2));
  } else if (phase === 'scope') {
    const record=JSON.parse(fs.readFileSync(caseFile,'utf8'));
    await page.goto(`${base}/?task=${record.taskId}`);
    await assertDirectStart(record);
    fs.writeFileSync(caseFile,JSON.stringify(record,null,2));
    await shot('03-case-started.png');
    console.log(JSON.stringify(record,null,2));
  } else if (phase === 'continue') {
    const record=JSON.parse(fs.readFileSync(caseFile,'utf8'));
    await page.goto(`${base}/?task=${record.taskId}`);
    await page.locator('.chat-layout').waitFor();
    const snap=await snapshot(record.taskId);
    assert.equal(snap.task.status,'CREATED','Continue only before the request has started');
    assert.ok(snap.artifacts.some(a=>a.kind==='material'),'Previously uploaded sample must exist');
    const checkpoint=page.locator('.card-checkpoint.card-pending');
    if(await checkpoint.count()) {
      await checkpoint.locator('input').fill(requirement);
      await checkpoint.getByRole('button',{name:'提交答复',exact:true}).click();
      await page.waitForFunction(()=>!document.querySelector('.composer textarea')?.disabled);
      record.actions.push('upload sample via UI','answer scope checkpoint via UI');
    }
    await page.locator('.composer textarea').fill(requirement);
    const sent=page.waitForResponse(r=>r.url().endsWith(`/api/tasks/${record.taskId}/messages`) && r.request().method()==='POST');
    await page.getByRole('button',{name:'发送',exact:true}).click();
    assert.ok((await sent).ok());
    record.actions.push('send research request via UI');
    await assertDirectStart(record);
    fs.writeFileSync(caseFile,JSON.stringify(record,null,2));
    await shot('03-case-started.png');
    console.log(JSON.stringify(record,null,2));
  } else {
    const record=JSON.parse(fs.readFileSync(caseFile,'utf8'));
    await page.goto(`${base}/?task=${record.taskId}`);
    await page.locator('.chat-layout').waitFor();
    const snap=await snapshot(record.taskId);
    const reports=snap.artifacts.filter(a=>a.kind==='report');
    const summary={taskId:record.taskId,observedAt:new Date().toISOString(),status:snap.task.status,
      revisionId:snap.domain.revisionId,
      reports:reports.flatMap(a=>a.versions.map(v=>({id:v.id,version:v.version,assuranceDigest:v.meta?.assuranceDigest,decisionBoundary:v.meta?.assurance?.decisionBoundary}))),
      executions:snap.executions.map(e=>({id:e.id,role:e.role,stage:e.stage,runState:e.runState,error:e.error})),
      pendingRequests:snap.requests.filter(r=>r.status==='PENDING').map(r=>({id:r.id,title:r.title,kind:r.kind})),
      pageErrors:errors};
    fs.writeFileSync(path.join(out,'latest-status.json'),JSON.stringify(summary,null,2));
    fs.writeFileSync(path.join(out,'latest-page.txt'),await page.locator('body').innerText());
    await shot('04-case-current.png');
    await tab('执行图'); await shot('05-execution-graph.png');
    if(phase==='finish') {
      assert.ok(reports.length>0,'Case must produce an actual report before successful acceptance');
      assert.ok(['REVIEWING','DELIVERED'].includes(snap.task.status));
      const versions=reports.flatMap(a=>a.versions);
      assert.equal(versions.length,1,'Repeated checks must not produce duplicate report versions');
      const meta=versions[0].meta;
      assert.equal(meta.assurance.canPublish,true);
      assert.equal(meta.assurance.decisionBoundary,'research_only');
      assert.equal(meta.assurance.obligationCount,95);
      assert.equal(meta.sections.length,8);
      const referenced=new Set(meta.sections.flatMap(s=>s.findingIds||[]));
      const claims=snap.findings.filter(f=>referenced.has(f.id)).flatMap(f=>f.claims||[]);
      summary.calculations=[];
      for(const [year,expected,prior,current] of [['2024',25,80000000,100000000],['2025',20,100000000,120000000]]) {
        const claim=claims.find(c=>c.metric==='financials.metrics.revenue_growth.latest' && c.period===year && c.derivation);
        assert.ok(claim,`Actual report must reference calculated growth for ${year}`);
        assert.ok(Math.abs(claim.value-expected)<1e-8);
        assert.equal(claim.derivation.inputs.P.value,prior);
        assert.equal(claim.derivation.inputs.R.value,current);
        assert.equal(claim.derivation.inputs.P.sourcePeriod,String(Number(year)-1));
        assert.equal(claim.derivation.inputs.R.sourcePeriod,year);
        summary.calculations.push({year,value:claim.value,inputs:claim.derivation.inputs});
      }
      assert.ok(!claims.some(c=>c.metric==='operations.supply_chain.logistics_cost_ratio'),'Missing logistics ratio must not become a numeric report claim');
      summary.obligations=meta.assurance.rows.map(r=>({id:r.id,status:r.status}));
      await tab('审计');
      const assurance=page.getByRole('region',{name:'报告业务履约清单'});
      await assurance.waitFor();
      assert.match(await assurance.innerText(),/95/);
      await shot('06-report-assurance.png');
      const visibleObligations=new Set();
      let sourceTraceChecked=false;
      for(let pageNumber=1;pageNumber<=16;pageNumber++) {
        const rows=assurance.locator('tbody tr');
        for(const id of await rows.evaluateAll(trs=>trs.map(tr=>tr.querySelector('td small')?.textContent?.split(' · ')[0]))) visibleObligations.add(id);
        const logistics=rows.filter({hasText:'OB-OPS-LOGISTICS'});
        if(await logistics.count()) assert.match(await logistics.innerText(),/存在明确缺口/);
        const growth=rows.filter({hasText:'OB-PV-METRIC-16 ·'});
        if(await growth.count()) {
          await growth.locator('details > summary').first().click();
          for(const heading of await growth.locator('details > summary').filter({hasText:'结论及计算链'}).all()) await heading.click();
          for(const heading of await growth.locator('details > summary').filter({hasText:'计算规则 K-CALC-REVENUE-GROWTH'}).all()) await heading.click();
          assert.match(await growth.innerText(),/来源期间：2023/);
          assert.match(await growth.innerText(),/单位表头：单位：万元/);
          await shot('06b-source-period-and-unit.png');
          sourceTraceChecked=true;
        }
        const next=assurance.getByRole('button',{name:'下一页',exact:true});
        if(await next.isDisabled()) break;
        await next.click();
      }
      assert.equal(visibleObligations.size,95,'All 95 items must be reachable by actual page controls');
      assert.ok(sourceTraceChecked);
      summary.uiObligationCount=visibleObligations.size;
      summary.uiSourcePeriodAndUnitChecked=true;
      await tab('对话');
      await page.getByRole('button',{name:'下载报告',exact:true}).last().click();
      const dialog=page.getByRole('dialog',{name:'选择报告下载格式'});
      await dialog.waitFor();
      const download=page.waitForEvent('download');
      await dialog.getByRole('link',{name:/原生 Markdown/}).click();
      await (await download).saveAs(path.join(out,'actual-report.md'));
      await page.getByRole('button',{name:'下载报告',exact:true}).last().click();
      const pdf=page.waitForEvent('download');
      await dialog.getByRole('link',{name:/^PDF/}).click();
      await (await pdf).saveAs(path.join(out,'actual-report.pdf'));
      await page.setViewportSize({width:390,height:844});
      await page.waitForTimeout(300);
      await page.getByRole('button',{name:'下载报告',exact:true}).last().scrollIntoViewIfNeeded();
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      await shot('07-case-mobile.png');
      const historical=await snapshot(record.historicalTask.id);
      assert.equal(historical.task.status,'STOPPED');
      summary.historicalTaskStillStopped=true;
      summary.actualMarkdownDownloaded=true;
      summary.actualPdfDownloaded=true;
      assert.deepEqual(errors,[]);
      summary.result='PASS';
      fs.writeFileSync(path.join(out,'browser-results.json'),JSON.stringify(summary,null,2));
    }
    assert.deepEqual(errors,[]);
    console.log(JSON.stringify({taskId:summary.taskId,status:summary.status,result:summary.result,
      reportCount:summary.reports.length,uiObligationCount:summary.uiObligationCount,
      pageErrors:summary.pageErrors},null,2));
  }
} finally {await browser.close();}
