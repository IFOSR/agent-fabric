// Read-only browser fixture on the existing service, no extra listeners.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import fs from 'node:fs';
const { chromium } = createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
const output=process.env.AF_E2E_OUT || '/tmp/af-work-graph';fs.mkdirSync(output,{recursive:true});
try {
 const page=await browser.newPage({viewport:{width:1440,height:1000}});const errors=[];page.on('pageerror',e=>errors.push(e.message));
 await page.addInitScript(()=>{window.EventSource=class{close(){} addEventListener(){}};});
 const task={id:'work-graph',title:'信贷评价工作进展',status:'ACTIVE'};
 const spec={nodeId:'risk',standards:[{id:'S',requirement:'核查信用记录与风险缓释措施',required:true}]};
 const nodes=[{nodeId:'risk',title:'信用行为与风险缓释',assignee:'risk-analyst',status:'DONE',deps:[],executionId:'risk-v2',spec},
 {nodeId:'sens',title:'敏感性分析',assignee:'financial-analyst',status:'RUNNING',deps:[],executionId:'sens-v2'},
 {nodeId:'terms',title:'授信建议',assignee:'risk-analyst',status:'PENDING',deps:['sens'],executionId:null}];
 const exec=(id,nodeId,role,stage)=>({id,planNodeId:nodeId,role,stage,status:stage==='COMPLETED'?'ACCEPTED':'ACTIVE',runState:stage==='RUNNING'?'RUNNING':'IDLE',owner:'none',generation:1,activity:[],toolCalls:50,findings:1,cleanupState:'RELEASED',createdAt:'2026-11-23T06:00:00Z'});
 const executions=[exec('risk-v1','risk','risk-analyst','SUPERSEDED'),exec('risk-v2','risk','risk-analyst','COMPLETED'),exec('sens-v2','sens','financial-analyst','RUNNING')];
 executions[2].progress={label:'核对现金流变化',detail:'正在核对两种情景的现金需求。',at:'2026-11-23T06:10:00Z'};
 const results=[{id:'r-risk',executionId:'risk-v2',planNodeId:'risk',reviewState:'ACCEPTED',currentApplicable:true,summary:'信用事项核查已完成。',findingRefs:['f-risk'],unresolved:['仍需取得企业征信授权。'],review:{decision:'accept',standardReviews:[{standardId:'S',verdict:'pass',basis:'核对了调查范围及保留事项。'}],feedback:'成果符合本步骤要求。'}},
 {id:'r-sens-old',executionId:'sens-v1',planNodeId:'sens',reviewState:'REWORK',currentApplicable:false,summary:'上一版敏感性分析。',unresolved:[],review:{decision:'rework',feedback:'修正情景引用。',reworkItems:[{standardId:'SENS',location:'现金流情景表',issue:'引用的情景不一致',expectedChange:'对齐已核验情景',keep:'原有基值与公式保持不变'}]}},
 {id:'other',executionId:'other-exec',planNodeId:'other-node',reviewState:'ACCEPTED',summary:'不属于此节点的同角色成果',unresolved:[]}];
 const snap={task,view:'detail',messages:[],scenario:{roles:[]},access:{permissions:['operate']},executions,plan:{version:1,nodes},requests:[],artifacts:[],facts:[],deliverables:[],audit:[],
 findings:[{id:'f-risk',resultId:'r-risk',executionId:'risk-v2',state:'CONFIRMED',title:'公开信息的核查范围',statement:'公开检索结果不能替代企业征信。',evidence:[{id:'ev-risk',materialName:'企业年度报告',quote:'信用事项相关原文。',locator:'风险事项章节'}],claims:[],verdicts:[],citations:[]}],results,
 usage:{modelCalls:0,inputTokens:0,outputTokens:0,toolCalls:0,limits:{}}};
 let previews=0;
 await page.route('**/api/**',route=>{
  assert.equal(route.request().method(),'GET');const path=new URL(route.request().url()).pathname;
  let json=path==='/api/tasks/work-graph'?snap:path==='/api/session'?{tasks:[task],user:{id:'u',permissions:[]}}:path==='/api/meta'?{users:[]}:{archives:[]};
  if(path.endsWith('/preview')){previews++;json={markdown:'## 信用事项分析\n\n**结论**：需取得企业征信授权。\n\n| 事项 | 状态 |\n| --- | --- |\n| 征信授权 | 待补 |'};}
  return route.fulfill({json});
 });
 const open=async()=>{await page.goto((process.env.AF_BASE_URL||'http://127.0.0.1:8901')+'/?task=work-graph');await page.getByRole('button',{name:'执行图',exact:true}).click();await page.locator('.dag-node').first().waitFor();};
 await open();
 for(const text of ['执行实例','资源与限额','领域约束与履约'])assert.equal(await page.getByRole('heading',{name:text,exact:true}).count(),0);
 assert.equal(await page.locator('.exec-list').count(),0);assert.equal(previews,0);
 await page.locator('.dag-node').filter({has:page.locator('.dag-title',{hasText:'信用行为与风险缓释'})}).click();
 const detail=page.locator('.work-detail');await detail.waitFor();
 assert.match(await detail.innerText(),/信用事项核查已完成/);
 assert.doesNotMatch(await detail.innerText(),/risk-v2|不属于此节点|SHA-256|工具 50|执行实例/);
 assert.equal(await detail.getByText('验收通过',{exact:true}).isVisible(),false);
 await detail.getByRole('button',{name:'查看完整成果',exact:true}).click();await detail.locator('table').waitFor();assert.equal(previews,1);
 await page.screenshot({path:`${output}/completed-desktop.png`,fullPage:true});
 await page.locator('.dag-node').filter({has:page.locator('.dag-title',{hasText:'敏感性分析'})}).click();
 assert.match(await detail.innerText(),/本次修订/);assert.match(await detail.innerText(),/原有基值与公式保持不变/);assert.match(await detail.innerText(),/历史成果/);
 await page.locator('.dag-node').filter({has:page.locator('.dag-title',{hasText:'授信建议'})}).click();assert.match(await detail.innerText(),/等待.*敏感性分析/);
 await page.setViewportSize({width:390,height:844});await page.waitForFunction(()=>document.querySelector('.sidebar').getBoundingClientRect().right<=1);await page.screenshot({path:`${output}/waiting-mobile.png`,fullPage:true});
 assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth <= window.innerWidth+1),'page overflow');
 snap.requests=[{id:'q1',executionId:'sens-v2',status:'PENDING',title:'选择现金流口径',body:'请选择本次分析采用的现金流口径。',options:['口径一','口径二'],kind:'question',expiresAt:'9999-12-31T23:59:59Z',createdAt:'2026-11-23T06:10:00Z'}];
 await open();await page.getByRole('button',{name:'需要你处理 1 项',exact:true}).click();await page.locator('.chat-layout').waitFor();
 assert.deepEqual(errors,[]);console.log('PASS: graph hierarchy, no execution instances, node-scoped outcomes, lazy Markdown preview, rework, dependencies, questions, desktop/mobile');
}finally{await browser.close();}
