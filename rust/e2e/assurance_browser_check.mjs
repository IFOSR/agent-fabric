// Version-scoped report assurance UI. Optional fixtures are presentation checks only.
import {createRequire} from 'node:module';
import fs from 'node:fs';
import assert from 'node:assert/strict';
const require=createRequire(import.meta.url);
const {chromium}=require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const task=process.env.AF_TASK_ID;assert.ok(task);
const out=process.env.AF_E2E_OUT;fs.mkdirSync(out,{recursive:true});
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
const results=[];
try {
 for(const width of [1440,390]) {
  const context=await browser.newContext({storageState:process.env.AF_STORAGE_STATE,viewport:{width,height:1000}});
  const page=await context.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));
  const base=process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
  const snapshot=await(await context.request.get(`${base}/api/tasks/${task}`)).json();
  let expectedRows;
  if(process.env.AF_ASSURANCE_FIXTURE) {
   const assurance=JSON.parse(fs.readFileSync(process.env.AF_ASSURANCE_FIXTURE,'utf8'));
   expectedRows=assurance.obligationCount;
   snapshot.artifacts.push({id:'presentation-fixture',kind:'report',name:'领域履约呈现验收',currentVersion:2,versions:[{id:'fixture-old',version:1,name:'旧版呈现夹具',kind:'report',createdAt:'2026-11-14T00:00:00Z',digest:'old-version',meta:{}},{id:'fixture-new',version:2,name:'新版呈现夹具',kind:'report',createdAt:'2026-11-14T01:00:00Z',digest:'isolated-validation',meta:{assurance}}]});
   await page.route(`**/api/tasks/${task}`,route=>route.fulfill({status:200,contentType:'application/json',body:JSON.stringify(snapshot)}));
  } else {
   const report=snapshot.artifacts.filter(a=>a.kind==='report').at(-1);
   const version=report?.versions.find(v=>v.version===report.currentVersion);
   expectedRows=version?.meta?.assurance?.obligationCount;
  }
  assert.ok(Number.isInteger(expectedRows) && expectedRows>0,'Selected report must contain a frozen assurance snapshot');
  await page.goto(`${base}/?task=${task}`);await page.locator('.chat-layout').waitFor();
  await page.locator('button.workspace-tab').filter({hasText:'审计'}).click();
  const region=page.getByRole('region',{name:'报告业务履约清单'});await region.waitFor();
  await region.scrollIntoViewIfNeeded();
  assert.equal(await region.locator('tbody tr').count(),expectedRows);
  assert.ok((await region.innerText()).includes('关键取证或政策条件未闭环'));
  assert.ok((await region.innerText()).includes('政策待确认'));
  if(width<600) {
   const cells=await region.locator('tbody tr').first().locator('td').evaluateAll(nodes=>nodes.map(node=>({label:node.dataset.label,left:node.getBoundingClientRect().left,right:node.getBoundingClientRect().right,width:node.getBoundingClientRect().width})));
   assert.equal(cells.length,4);
   assert.ok(cells.every(cell=>cell.label && cell.left>=0 && cell.right<=width && cell.width>width/2),'Every audit field must fit as a labelled card on mobile, without horizontal navigation');
  }
  await page.screenshot({path:`${out}/assurance-${width}.png`});
  const policyRow=region.locator('tr').filter({hasText:'OB-K-POL-PV-B01'});
  await policyRow.locator('summary').first().click();
  assert.ok((await policyRow.innerText()).includes('word/document.xml'));
  const policyHasEvidence=(await policyRow.innerText()).includes('SHA-256');
  if(process.env.AF_ASSURANCE_FIXTURE) assert.ok(policyHasEvidence);
  const calculatedRow=region.locator('tr').filter({hasText:'OB-FIN-FCF'});
  await calculatedRow.locator('summary').first().click();
  await calculatedRow.locator('summary').filter({hasText:'结论及计算链'}).first().click();
  assert.ok((await calculatedRow.innerText()).includes('K-CALC-FIN-FCF'));
  await calculatedRow.locator('summary').filter({hasText:'计算规则 K-CALC-FIN-FCF'}).first().click();
  assert.ok((await calculatedRow.innerText()).includes('输入 CFO'));
  assert.ok((await calculatedRow.innerText()).includes('输入 CAPEX'));
  assert.ok((await calculatedRow.innerText()).includes('SHA-256'));
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  if(process.env.AF_ASSURANCE_FIXTURE){
   await region.getByRole('combobox').selectOption('fixture-old');
   assert.ok((await region.innerText()).includes('历史报告没有业务履约快照'));
   assert.equal(await region.locator('tbody tr').count(),0);
   await region.getByRole('combobox').selectOption('fixture-new');
   assert.equal(await region.locator('tbody tr').count(),expectedRows);
  }
  assert.deepEqual(errors,[]);
  results.push({width,mode:process.env.AF_ASSURANCE_FIXTURE?'controlled snapshot presentation':'actual task report',rows:expectedRows,policyProvenance:true,sourceSnapshot:true,pageErrors:errors});
  await context.close();
 }
 fs.writeFileSync(`${out}/results.json`,JSON.stringify(results,null,2));console.log(JSON.stringify(results));
} finally {await browser.close();}
