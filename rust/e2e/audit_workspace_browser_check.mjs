// Uses the existing service for assets; all task mutations are mocked.
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
const {chromium}=createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE||'playwright-core');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
try {
 const page=await browser.newPage({viewport:{width:1440,height:1000}}),errors=[],reads=[];
 page.on('pageerror',e=>errors.push(e.message));
 await page.addInitScript(()=>{window.EventSource=class extends EventTarget{constructor(){super();window.taskEvents=this;}close(){}};});
 const task={id:'audit-test',title:'审计验收任务',status:'REVIEWING',ownerId:'u'};
 let cursor=9,permissions=['view','audit','export'],delayOld=false,releaseOld,failDetail=true,detailsRead=0;
 const row=(id='record-current')=>({id,seq:9,at:'2026-11-22T03:00:00Z',actor:'主 Agent',title:'退回成果修订',subject:'偿债能力',summary:'需要核对原文口径',status:'后续修订版已验收'});
 const overview=old=>({cursor:old?3:cursor,historical:old,at:'2026-11-22T03:00:00Z',startedAt:'2026-11-21T00:00:00Z',taskTitle:old?'历史范围':'当前范围',delivery:{id:old?'v1':'v2',number:old?1:2,title:'分析报告',reviewState:old?'at_creation':'pending'},versions:[{id:'v1',title:'报告1',createdAt:'2026-11-21T00:00:00Z'},{id:'v2',title:'报告2',createdAt:'2026-11-22T00:00:00Z'}],sectionCount:8,reviewedCount:8,limitedSections:1,missingCount:0,attention:[{id:'limit',kind:'limitation',title:'偿债能力',state:'本版保留限制',detail:'征信授权范围尚缺，仅采用公开资料。',owner:['财务 Agent'],section:0,action:'查看具体限制与依据'}],eventCount:40974,keyCount:244,actors:[{id:'u',name:'任务负责人'}],recordNote:'记录存在性已核对。'});
 await page.route('**/api/**',async route=>{
  const url=new URL(route.request().url());reads.push(url.pathname+url.search);
  if(url.pathname.endsWith('/audit/overview')){const old=url.searchParams.get('version')==='v1';if(old&&delayOld)await new Promise(r=>releaseOld=r);return route.fulfill({json:overview(old)});}
  if(url.pathname.endsWith('/audit/records')){assert.ok(url.searchParams.has('through'));const offset=Number(url.searchParams.get('offset'));return route.fulfill({json:{items:[row(url.searchParams.has('search')?'found':offset?'record-page2':'record-current')],total:41,offset,pageSize:20,cursor}});}
  if(url.pathname.includes('/audit/records/')){detailsRead++;if(failDetail){failDetail=false;return route.fulfill({status:500,json:{message:'读取失败'}});}return route.fulfill({json:{event:row(),fields:[{label:'验收或退回意见',text:'**口径问题**：请补充原件页码。'}],related:[row()],raw:{resultId:'result-internal-id',decision:'rework'},type:'result.reviewed',note:'以实际记录为准。'}});}
  if(url.pathname.endsWith('/audit-exports')){assert.equal(route.request().method(),'POST');return route.fulfill({json:{files:[{path:'results.json',url:'/fixture-file'}],manifestUrl:'/fixture-manifest',completeness:{filesComplete:false,issues:[{name:'年报',reason:'留存文件无法读取'}]}}});}
  assert.equal(route.request().method(),'GET');
  if(url.pathname.endsWith('/deliveries/overview')){assert.equal(url.searchParams.get('version'),'v1');return route.fulfill({json:{cursor,goal:'要求',versions:[],selected:null,sections:[],requests:[]}});}
  if(url.pathname==='/api/tasks/audit-test')return route.fulfill({json:{view:'chat',task,cursor,messages:[],requests:[],executions:[],plan:null,scenario:{roles:[]},artifacts:[],access:{permissions}}});
  return route.fulfill({json:url.pathname==='/api/session'?{tasks:[task],user:{id:'u',name:'负责人',permissions:[]}}:url.pathname==='/api/meta'?{users:[]}:[]});
 });
 const base=process.env.AF_BASE_URL||'http://127.0.0.1:8901';await page.goto(base+'/?task=audit-test');await page.locator('.chat-layout').waitFor();
 await page.getByRole('button',{name:'审计',exact:true}).click();await page.locator('.audit-record').waitFor();
 assert.equal(detailsRead,0);assert.ok(!reads.some(p=>p==='/api/tasks/audit-test'||p.includes('view=detail')));await page.getByText('8 / 8',{exact:true}).waitFor();
 await page.locator('.audit-record-head').click();await page.locator('.audit-record-detail [role=alert]').waitFor();await page.getByRole('button',{name:'重试',exact:true}).click();await page.locator('.audit-detail-field strong',{hasText:'口径问题'}).waitFor();assert.equal(await page.getByText('result-internal-id',{exact:true}).count(),0);
 await page.getByText('查看原始记录数据',{exact:true}).click();assert.ok((await page.locator('.audit-raw pre').textContent()).includes('result-internal-id'));
 await page.getByRole('button',{name:'下一页',exact:true}).click();await page.getByText('第 2 / 3 页 · 共 41 条',{exact:true}).waitFor();assert.equal(await page.locator('.audit-record-detail').count(),0);
 await page.getByLabel('关键词',{exact:true}).fill('原件');await page.waitForResponse(r=>r.url().includes('search=')&&r.url().includes('/records?'));assert.ok(reads.some(p=>p.includes('offset=0')&&p.includes('search=')));
 await page.getByRole('button',{name:'导出完整任务审计包',exact:true}).click();await page.getByRole('heading',{name:'完整任务审计包已生成'}).waitFor();await page.getByText(/发现留存文件缺失或摘要不一致/).waitFor();
 delayOld=true;await page.getByLabel('审计版本').selectOption('v1');await page.waitForTimeout(100);await page.getByLabel('审计版本').selectOption('');releaseOld();delayOld=false;await page.locator('.audit-scope small').filter({hasText:'当前记录'}).waitFor();
 const before=reads.filter(p=>p.includes('/audit/')).length;await page.getByRole('button',{name:'对话',exact:true}).click();await page.getByRole('button',{name:'审计',exact:true}).click();await page.locator('.audit-scope small').filter({hasText:'当前记录'}).waitFor();assert.equal(reads.filter(p=>p.includes('/audit/')).length,before,'unchanged task uses mounted cache');
 await page.setViewportSize({width:760,height:900});await page.screenshot({path:'/tmp/af-audit-mobile-fixture.png',fullPage:true});assert.ok(await page.locator('.audit-workspace').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
 await page.getByLabel('审计版本').selectOption('v1');await page.locator('.audit-scope small').filter({hasText:'截至第 1 版'}).waitFor();await page.locator('.audit-attention>summary').click();await page.locator('.audit-attention-disclosure>summary').click();await page.getByRole('button',{name:'查看具体限制与依据'}).click();await page.getByRole('heading',{name:'成果尚未生成'}).waitFor();
 permissions=['view'];cursor++;await page.reload();await page.locator('.chat-layout').waitFor();const deniedBefore=reads.filter(p=>p.includes('/audit/')).length;await page.getByRole('button',{name:'审计',exact:true}).click();await page.getByRole('heading',{name:'当前账号没有审计权限'}).waitFor();assert.equal(reads.filter(p=>p.includes('/audit/')).length,deniedBefore);
 assert.deepEqual(errors,[]);console.log('PASS: audit lazy detail/retry, SQL paging filters, scope/races, cache, export status, historical delivery link, permissions, responsive layout');
}finally{await browser.close();}
