// Serve existing assets; every API write is intercepted. Never confirm a real report.
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
const {chromium}=createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE||'playwright-core');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
try {
 const page=await browser.newPage(),errors=[];
 page.on('pageerror',e=>errors.push(e.message));
 page.on('dialog',d=>void d.accept());
 await page.addInitScript(()=>{window.EventSource=class extends EventTarget{close(){}};});
 const task={id:'confirm-test',title:'确认性能测试',status:'REVIEWING',ownerId:'u',updatedAt:'2026-11-23T00:00:00Z'};
 let cursor=1,confirmed=false,posts=0,sessions=0,releaseSave,releaseOverview,releaseRefresh;
 let afterSave=false,fail=true;
 const version={id:'d',title:'测试报告',form:'report',status:'READY',createdAt:'2026-11-22',artifactVersionId:'av'};
 const snapshot=()=>({view:'chat',task:{...task},cursor,messages:[],requests:[],executions:[],plan:null,scenario:{roles:[]},
   reportReview:{versionId:'av',state:confirmed?'confirmed':'pending'},
   artifacts:[{id:'a',kind:'report',name:'测试报告',versions:[{id:'av',name:'测试报告',digest:'test-digest',version:1,createdAt:'2026-11-22',meta:{}}]}],access:{permissions:['view','operate']}});
 await page.route('**/api/**',async route=>{
  const url=new URL(route.request().url());
  if(url.pathname.endsWith('/report/confirm')){
   posts++;assert.equal(route.request().method(),'POST');assert.deepEqual(route.request().postDataJSON(),{reportVersionId:'av'});
   await new Promise(r=>releaseSave=r);
   if(fail){fail=false;return route.fulfill({status:409,json:{message:'报告版本已更新，请刷新后复核最新版本',code:'VERSION_CONFLICT'}});}
   confirmed=true;cursor=3;task.status='DELIVERED';task.updatedAt='2026-11-23T01:00:00Z';afterSave=true;
   return route.fulfill({json:{task,cursor,reportReview:{versionId:'av',state:'confirmed'}}});
  }
  assert.equal(route.request().method(),'GET');
  if(url.pathname.endsWith('/deliveries/overview')){
   if(afterSave)await new Promise(r=>releaseOverview=r);
   return route.fulfill({json:{cursor,versions:[version],currentId:'d',selected:{...version,number:1,reviewState:confirmed?'confirmed':'pending'},sections:[],requests:[]}});
  }
  if(url.pathname==='/api/tasks/confirm-test'){
   if(afterSave)await new Promise(r=>releaseRefresh=r);
   return route.fulfill({json:snapshot()});
  }
  if(url.pathname==='/api/session')sessions++;
  return route.fulfill({json:url.pathname==='/api/session'?{tasks:[task],user:{id:'u',name:'负责人',permissions:[]}}:url.pathname==='/api/meta'?{users:[]}:[]});
 });
 await page.goto((process.env.AF_BASE_URL||'http://127.0.0.1:8901')+'/?task=confirm-test');
 await page.locator('.chat-layout').waitFor();
 await page.getByRole('button',{name:'交付与依据',exact:true}).click();
 const confirm=()=>page.getByRole('button',{name:'确认交付无误',exact:true});
 await confirm().click();await page.getByRole('button',{name:'正在保存确认…',exact:true}).waitFor();
 assert.equal(await page.getByRole('button',{name:'正在保存确认…'}).isDisabled(),true);
 assert.equal(posts,1);releaseSave();
 await page.getByText('报告版本已更新，请刷新后复核最新版本',{exact:true}).waitFor();
 assert.equal(await page.getByText('用户已确认',{exact:true}).count(),0);
 await confirm().click();await page.getByRole('button',{name:'正在保存确认…',exact:true}).waitFor();
 assert.equal(posts,2);const before=sessions;releaseSave();
 // Persisted receipt must be visible even while both detail refreshes are blocked.
 await page.getByText('用户已确认',{exact:true}).waitFor({timeout:3000});
 await page.getByText(/报告已确认复核，任务标记为已交付/).waitFor();
 assert.equal(sessions,before);assert.equal(await confirm().count(),0);
 afterSave=false;releaseOverview?.();releaseRefresh?.();
 assert.deepEqual(errors,[]);console.log('PASS: pending/duplicate protection, failed confirmation, committed receipt renders before refresh, no full session reload');
}finally{await browser.close();}
