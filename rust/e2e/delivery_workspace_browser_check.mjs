// Existing service, read-only mocked business data. No extra listener.
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
const {chromium}=createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
try {
 const page=await browser.newPage({viewport:{width:1440,height:1000}});const errors=[];const reads=[];
 page.on('pageerror',e=>{errors.push(e.message);console.error(e.stack);});
 await page.addInitScript(()=>{window.EventSource=class extends EventTarget{constructor(){super();window.taskEvents=this;setTimeout(()=>this.dispatchEvent(new Event('ready')),30);}close(){}};});
 const task={id:'delivery-test',title:'交付验收任务',status:'REVIEWING',ownerId:'u'};
 const versions=[1,2].map(n=>({id:`v${n}`,title:`测试报告第${n}版`,form:'report',status:n===2?'READY':'SUPERSEDED',createdAt:`2026-11-${20+n}T00:00:00Z`,artifactVersionId:`av${n}`}));
 let cursor=1;let failBasis=true;let basisReads=0;let reportReads=0;let releaseOld;
 let delayOld=false;
 const overview=n=>({cursor,goal:'核对主体与偿债能力',versions,currentId:'v2',selected:{...versions[n-1],number:n,reviewState:n===2?'pending':'unconfirmed',summary:`第${n}版：核查发现偿债压力，建议审慎评估。`,requirementVersion:n,scenarioName:'信贷评估',scenarioVersion:n,basisAvailable:true},
   sections:[{index:0,key:'risk',title:'偿债能力',status:'done',accepted:true,conclusion:n===1?'旧版结论':'当前结论',owners:['财务分析 Agent'],limitationCount:1,findingCount:1,change:n===2?'content':null}],requests:cursor>1?[{id:'q',title:'补充授权文件',body:'缺少征信授权，无法核查信用记录；请补充授权或明确本次仅限公开资料。'}]:[],previousNumber:n===2?1:null,changes:n===2?[{title:'偿债能力',kind:'content',before:'旧版结论',after:'当前结论'}]:[]});
 await page.route('**/api/**',async route=>{
  assert.equal(route.request().method(),'GET');const url=new URL(route.request().url());reads.push(url.pathname+url.search);
  if(url.pathname.endsWith('/deliveries/overview')){const n=url.searchParams.get('version')==='v1'?1:2;if(n===1&&delayOld)await new Promise(resolve=>releaseOld=resolve);return route.fulfill({json:overview(n)});}
  if(url.pathname.endsWith('/deliveries/basis')){basisReads++;if(failBasis){failBasis=false;return route.fulfill({status:500,json:{message:'temporary'}});}const n=url.searchParams.get('version')==='v1'?1:2;return route.fulfill({json:{title:'偿债能力',notices:[],modules:[{id:`r${n}`,owner:'财务分析 Agent',requirement:'核对偿债指标及原文',limitations:['征信授权尚缺，不能得出无信用风险的结论。'],review:{reviewer:'主 Agent',at:'2026-11-22',feedback:'核对了数字与适用边界。'}}],findings:[{id:'f',statement:`第${n}版结论原文`,claims:[{metric:'financials.metrics.interest_coverage',value:n,unit:'times',period:'2025',scope:'合并'}],evidence:[{id:'e',name:`第${n}版年报`,quote:`第${n}版证据原文`,authority:'A',locator:{page:12},sourceUrl:'https://sse.com.cn',materialVersionId:'material'}]}],rules:[{id:'RULE',title:'利息保障倍数不得低于一倍',check:'compare',metric:'financials.metrics.interest_coverage',op:'>=',value:1,unit:'倍',sourceTitle:'偿债能力规则',sourceText:'**本版规则正文**'}],authority:{primaryHosts:['sse.com.cn'],nonEvidenceHosts:['bing.com'],materialDefault:'C'}}});}
  if(url.pathname.includes('/artifacts/')){reportReads++;return route.fulfill({contentType:'text/plain',body:'## 报告正文\n\n**结论**：应谨慎使用。\n\n| 指标 | 结果 |\n| --- | --- |\n| 利息保障倍数 | 2 倍 |'});}
  if(url.pathname==='/api/tasks/delivery-test'){return route.fulfill({json:{view:'chat',task,cursor,messages:[],requests:[],executions:[],plan:null,scenario:{roles:[]},reportReview:{versionId:'av2',state:'pending'},artifacts:[{id:'a',kind:'report',name:'测试报告',versions:[{id:'av2',name:'测试报告',digest:'fixture-digest',version:2,createdAt:'2026-11-22',meta:{}}]}],access:{permissions:['view','operate']}}});}
  return route.fulfill({json:url.pathname==='/api/session'?{tasks:[task],user:{id:'u',name:'负责人',permissions:[]}}:url.pathname==='/api/meta'?{users:[]}:[]});
 });
 await page.goto((process.env.AF_BASE_URL||'http://127.0.0.1:8901')+'/?task=delivery-test');await page.locator('.chat-layout').waitFor();
 await page.getByRole('button',{name:'交付与依据',exact:true}).click();await page.locator('.delivery-section').waitFor();
 assert.equal(basisReads,0);assert.equal(reportReads,0);assert.ok(!reads.some(p=>p.includes('view=detail')));
 assert.equal(await page.getByRole('region',{name:'需要你处理',exact:true}).count(),0);
 await page.locator('.delivery-section-toggle').click();await page.locator('.delivery-basis').getByRole('alert').waitFor();
 await page.locator('.delivery-basis').getByRole('button',{name:'重新加载'}).click();await page.locator('.delivery-finding').waitFor();
 await page.locator('.delivery-finding>summary').click();await page.getByText('第2版证据原文',{exact:true}).waitFor();
 await page.getByText('本章记录的业务规则 · 1 条',{exact:true}).click();await page.getByText('利息保障倍数不得低于一倍',{exact:true}).waitFor();
 await page.getByText('查看规则原文',{exact:true}).click();await page.locator('.delivery-rule strong',{hasText:'本版规则正文'}).waitFor();
 await page.getByText('如何理解 A / B / C 级来源',{exact:true}).click();await page.getByText('sse.com.cn',{exact:true}).waitFor();
 await page.getByRole('button',{name:'阅读成果',exact:true}).click();await page.locator('.delivery-report table').waitFor();assert.equal(reportReads,1);
 await page.getByLabel('交付版本',{exact:true}).selectOption('v1');await page.getByRole('heading',{name:'测试报告第1版',exact:true}).waitFor();
 assert.equal(await page.getByRole('button',{name:'确认交付无误'}).count(),0);assert.equal(await page.getByRole('button',{name:'提出修改',exact:true}).count(),0);
 assert.equal(await page.locator('.delivery-report').count(),0);
 await page.locator('.delivery-section-toggle').click();await page.locator('.delivery-finding').waitFor();await page.locator('.delivery-finding>summary').click();await page.getByText('第1版证据原文',{exact:true}).waitFor();assert.equal(await page.getByText('第2版证据原文',{exact:true}).count(),0);
 await page.getByRole('button',{name:'返回本成果最新版',exact:true}).click();await page.getByRole('heading',{name:'测试报告第2版',exact:true}).waitFor();
 // A late historical response must never replace the selected current version.
 delayOld=true;await page.getByLabel('交付版本',{exact:true}).selectOption('v1');
 // The historical response can be cached, so advancing the revision forces a read.
 cursor++;await page.evaluate(()=>window.taskEvents.dispatchEvent(new Event('af.event')));await page.waitForTimeout(600);
 await page.getByLabel('交付版本',{exact:true}).selectOption('v2');await page.getByRole('heading',{name:'测试报告第2版',exact:true}).waitFor();
 if(releaseOld)releaseOld();delayOld=false;
 await page.getByRole('region',{name:'需要你处理',exact:true}).waitFor();await page.waitForTimeout(100);assert.equal(await page.getByRole('heading',{name:'测试报告第1版',exact:true}).count(),0);
 await page.locator('.delivery-section-toggle').click();await page.locator('.delivery-finding').waitFor();
 await page.getByRole('button',{name:'对本章提出修改',exact:true}).click();await page.locator('.composer textarea').waitFor();assert.match(await page.locator('.composer textarea').inputValue(),/偿债能力/);
 await page.getByRole('button',{name:'交付与依据',exact:true}).click();await page.locator('.delivery-section').waitFor();
 await page.setViewportSize({width:390,height:844});await page.waitForTimeout(200);assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
 assert.deepEqual(errors,[]);console.log('PASS: lazy delivery/basis/report, retry, historical isolation, version race, rules Markdown, ABC detail, live requests, contextual revision, mobile');
}finally{await browser.close();}
