// Existing service only; all task APIs are mocked, no customer/model mutations.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {createRequire} from 'node:module';
const {chromium}=createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE||'playwright-core');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
const out=process.env.AF_E2E_OUT||'/tmp/af-task-history-browser';fs.mkdirSync(out,{recursive:true});
try {
 const page=await browser.newPage({viewport:{width:1440,height:1000}}),errors=[],reads=[];
 page.on('pageerror',e=>{errors.push(e.message);console.error(e.message);});
 await page.addInitScript(()=>{window.EventSource=class extends EventTarget{constructor(){super();window.taskEvents=this;}close(){}};});
 const task={id:'history',title:'企业研究',status:'ACTIVE',ownerId:'u'};
 const plan=v=>({version:v,nodes:[{nodeId:'same',title:v<3?'主营业务核实':'盈利分析',assignee:'financial-analyst',status:v===4?'RUNNING':'DONE',deps:[],executionId:`e${v}`} ]});
 const result=v=>({id:`r${v}`,executionId:`e${v}`,planNodeId:'same',reviewState:'ACCEPTED',currentApplicable:true,summary:`第${v}次留存结论`,findingRefs:[],unresolved:[]});
 const base={task,view:'run',cursor:1,messages:[],requests:[],executions:[],plan:plan(4),scenario:{roles:[]},access:{permissions:['view','operate']},artifacts:[],results:[result(4)],findings:[]};
 const history={currentVersion:4,plans:[1,2,3,4].map(v=>({version:v,createdAt:`2026-11-${20+v}T00:00:00Z`,messageId:v<3?'m1':'m2',question:v<3?'主营业务是什么？':'分析盈利能力：它今年的营收相对于另一家企业是否更有优势？利润表现、主营产品和经营现金流分别有什么变化？请结合已提供的材料说明。',messageAt:'2026-11-20T00:00:00Z',association:v===1?'time_inferred':'recorded_context',nodeCount:1,doneCount:v===4?0:1}))};
 const versions=[{id:'a',seriesId:'a',seriesCurrentId:'a2',number:1,title:'主营业务介绍',form:'answer',status:'SUPERSEDED',createdAt:'2026-11-20'},
  {id:'b',seriesId:'b',seriesCurrentId:'b',number:1,title:'盈利能力分析',form:'answer',status:'DELIVERED',createdAt:'2026-11-21'},
  {id:'a2',seriesId:'a',seriesCurrentId:'a2',number:2,title:'主营业务介绍（补充）',form:'answer',status:'DELIVERED',createdAt:'2026-11-22'}];
 let failOld=true,releaseSlow,oldServer=true;const graphReads=[];
 await page.route('**/api/**',async route=>{
  assert.equal(route.request().method(),'GET');const url=new URL(route.request().url());reads.push(url.pathname+url.search);
  if(url.pathname.endsWith('/execution-history')){
   if(oldServer)return route.fulfill({status:404,body:''});
   const v=Number(url.searchParams.get('version'));if(!v)return route.fulfill({json:history});graphReads.push(v);
   if(v===1&&failOld){failOld=false;return route.fulfill({status:500,json:{message:'历史读取失败'}});}
   if(v===3)await new Promise(resolve=>releaseSlow=resolve);
   return route.fulfill({json:{plan:plan(v),executions:[],results:[result(v)],findings:[],requests:[],artifacts:[],reportReview:null,captured:v!==1,asOf:'2026-11-24T00:00:00Z'}});
  }
  if(url.pathname.endsWith('/deliveries/overview')){
   const selected=versions.find(v=>v.id===(url.searchParams.get('version')||'a2'));
   return route.fulfill({json:{cursor:base.cursor,goal:'介绍主营业务',versions,currentId:'a2',selected:{...selected,text:selected.title,reviewState:'unconfirmed',basisAvailable:false},sections:[],requests:[],changes:selected.id==='a2'?[{title:'主营业务',kind:'content',before:'旧内容',after:'补充内容'}]:[],previousNumber:selected.id==='a2'?1:null}});
  }
  if(url.pathname.includes('/preview'))return route.fulfill({json:{markdown:`## 留存正文\n\n${url.pathname.includes('/r1/')?'第一轮原文':'其他轮原文'}`}});
  if(url.pathname==='/api/tasks/history')return route.fulfill({json:base});
  return route.fulfill({json:url.pathname==='/api/session'?{tasks:[task],user:{id:'u',permissions:[]}}:url.pathname==='/api/meta'?{users:[]}:{archives:[]}});
 });
 await page.goto((process.env.AF_BASE_URL||'http://127.0.0.1:8901')+'/?task=history');await page.locator('.chat-layout').waitFor();
 await page.getByRole('button',{name:'执行图',exact:true}).click();await page.locator('.dag-node').waitFor();
 await page.getByText(/历史执行记录暂未就绪/).waitFor();
 assert.equal(await page.getByText('HTTP 404',{exact:true}).count(),0);
 assert.equal(await page.getByRole('button',{name:'选择提问',exact:true}).count(),0,'unavailable history must not offer an unusable selector');
 oldServer=false;
 await page.waitForResponse(r=>r.url().endsWith('/execution-history')&&r.status()===200,{timeout:20000});
 const choice=page.getByRole('button',{name:'选择提问',exact:true});
 await choice.waitFor();await choice.click();
 assert.equal(graphReads.length,0,'no eager historical graph reads');
 const menu=page.getByRole('listbox',{name:'任务中的提问'});
 assert.equal(await menu.getByRole('option').count(),2,'one item per question, not per internal plan');
 assert.equal(await menu.getByText(/次安排|步骤完成/).count(),0);
 await page.screenshot({path:out+'/question-picker-desktop.png',fullPage:true});
 await page.getByRole('heading',{name:'执行图',exact:true}).click();assert.equal(await choice.getAttribute('aria-expanded'),'false','outside click closes the menu');
 await choice.click();
 await page.keyboard.press('Escape');assert.equal(await choice.getAttribute('aria-expanded'),'false');
 await choice.press('ArrowDown');await page.keyboard.press('End');await page.keyboard.press('Enter');
 await page.locator('.dag-node').waitFor();
 assert.ok(graphReads.includes(2),'choosing a question opens its latest execution');
 await page.getByText('查看此提问的历史执行图',{exact:true}).click();
 await page.locator('.execution-adjustments button').last().click();await page.getByRole('alert').waitFor();assert.equal(await page.locator('.dag-node').count(),0,'never show current graph as selected history');
 await page.getByRole('button',{name:'重新加载',exact:true}).click();await page.locator('.dag-node').waitFor();await page.locator('.dag-node').click();
 await page.getByText('第1次留存结论',{exact:true}).waitFor();assert.equal(await page.getByText('第4次留存结论',{exact:true}).count(),0);
 assert.equal(await page.getByText('当时情况',{exact:true}).count(),1);
 await page.getByRole('button',{name:'查看完整成果',exact:true}).click();await page.getByText('第一轮原文',{exact:true}).waitFor();
 await page.screenshot({path:out+'/history-desktop.png',fullPage:true});
 // Stale responses may not replace a newer selection.
 await choice.click();await menu.getByRole('option',{name:/分析盈利能力/}).click();
 await page.getByText('查看此提问的历史执行图',{exact:true}).click();
 await page.locator('.execution-adjustments button').last().click();await page.waitForTimeout(150);
 await choice.click();await menu.getByRole('option',{name:/主营业务是什么/}).click();await page.locator('.dag-node').waitFor();
 releaseSlow();await page.locator('.dag-node').click();await page.getByText('第2次留存结论',{exact:true}).waitFor();await page.waitForTimeout(150);
 assert.equal(await page.getByText('第3次留存结论',{exact:true}).count(),0);
 await page.getByRole('button',{name:'交付与依据',exact:true}).click();await page.getByRole('heading',{name:'本任务全部成果',exact:true}).waitFor();
 assert.equal(await page.locator('.task-delivery-item').count(),2,'two products, not three unrelated editions');
 await page.locator('.task-delivery-item').filter({hasText:'盈利能力分析'}).click();await page.locator('.delivery-hero h3',{hasText:'盈利能力分析'}).waitFor();
 assert.equal(await page.getByLabel('交付版本',{exact:true}).locator('option').count(),1);
 assert.equal(await page.getByText(/相对第/).count(),0,'independent delivery has no unrelated diff');
 await page.locator('.task-delivery-item').filter({hasText:'主营业务介绍'}).click();await page.locator('.delivery-hero h3',{hasText:'主营业务介绍（补充）'}).waitFor();
 await page.getByLabel('交付版本',{exact:true}).selectOption('a');await page.locator('.delivery-hero h3',{hasText:'主营业务介绍'}).waitFor();
 assert.equal(await page.getByRole('button',{name:'返回本成果最新版',exact:true}).count(),1);
 await page.screenshot({path:out+'/deliveries-desktop.png',fullPage:true});
 await page.getByRole('button',{name:'执行图',exact:true}).click();await page.locator('.dag-node').waitFor();assert.match(await choice.innerText(),/主营业务是什么/,'selection survives task-wide tab navigation');
 assert.equal(graphReads.filter(v=>v===2).length,1,'historical graph cache is reused');
 base.cursor++;base.plan=plan(5);history.currentVersion=5;history.plans.push({...history.plans.at(-1),version:5});
 await page.evaluate(()=>window.taskEvents.dispatchEvent(new Event('af.event')));await page.waitForTimeout(500);assert.match(await choice.innerText(),/主营业务是什么/,'new activity must not hijack historical selection');
 await page.setViewportSize({width:390,height:844});await page.waitForTimeout(250);
 await choice.click();await page.screenshot({path:out+'/question-picker-mobile.png',fullPage:true});
 await page.keyboard.press('Escape');await page.screenshot({path:out+'/history-mobile.png',fullPage:true});
 assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
 await page.getByRole('button',{name:'返回当前执行',exact:true}).click();assert.match(await choice.innerText(),/分析盈利能力/);
 assert.deepEqual(errors,[]);console.log('PASS: task-wide outcomes, independent revision chains, lazy historical graphs, retry, race, cache, retained selection and mobile');
}finally{await browser.close();}
