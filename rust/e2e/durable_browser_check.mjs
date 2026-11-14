// Controlled Pi fixture prepared by prepare_durable_browser.py; credentials only via environment.
import {createRequire} from 'node:module';import fs from 'node:fs';import assert from 'node:assert/strict';
const require=createRequire(import.meta.url);const {chromium}=require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
try {
 const context=await browser.newContext({viewport:{width:1440,height:1000}});const page=await context.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));
 const base=process.env.AF_BASE_URL || 'http://127.0.0.1:8956';const gate=process.env.AF_STREAM_DIR;assert.ok(gate,'AF_STREAM_DIR required');const out=process.env.AF_E2E_OUT || 'docs/validation/2026-11-13';fs.mkdirSync(out,{recursive:true});await page.goto(base);await page.getByLabel('用户名',{exact:true}).fill('adam');await page.locator('input[type=password]').fill(process.env.AF_TEST_PASSWORD);await page.getByRole('button',{name:'登录',exact:true}).click();await page.locator('.sidebar-logout').waitFor();
 async function task(title){
  const response=await context.request.post(base+'/api/tasks',{data:{title,goal:'验证流式记录可回溯'}});const data=await response.json();assert.ok(response.ok(),JSON.stringify(data));const id=data.task.id;
  await page.goto(base+'/?task='+id);await page.locator('.chat-layout').waitFor();
  const sent=await context.request.post(base+'/api/tasks/'+id+'/messages',{data:{content:'请开始验证'}});assert.ok(sent.ok(),await sent.text());
  const snap=await(await context.request.get(base+'/api/tasks/'+id)).json();
  for(const r of snap.requests.filter(r=>r.status==='PENDING')) {const answer=await context.request.post(base+'/api/tasks/'+id+'/requests/'+r.id+'/answer',{data:{value:r.options[0]||'确认',decision:'approve',answerId:'test-'+Date.now()}});assert.ok(answer.ok(),await answer.text());}

  await page.locator('[data-message-id]').filter({hasText:'第一段正文：已保存。'}).waitFor({timeout:20000});return id;
 }
 async function stored(id){const snap=await(await context.request.get(base+'/api/tasks/'+id)).json();return snap.messages.filter(m=>m.sender==='assistant');}
 async function displayed(){return page.locator('[data-message-id].assistant').evaluateAll(ns=>ns.map(n=>({id:n.dataset.messageId,text:n.innerText})));}
 const id=await task('流式刷新验收（隔离副本）');const during=await stored(id);assert.equal(during.length,1);assert.equal(during[0].streamState,'streaming');
 const visible=await displayed();await page.reload();await page.getByText('第一段正文：已保存。',{exact:true}).waitFor();assert.deepEqual(await displayed(),visible);assert.deepEqual(await stored(id),during);
 fs.writeFileSync(gate+'/'+id+'.next','');await page.getByText('第一段正文：已保存。第二段正文：继续执行。',{exact:true}).waitFor();
 const multi=await stored(id);assert.equal(multi.length,1);assert.equal(multi[0].thinking,'读取领域规范，核对出处。第二段思考：保留证据版本。');assert.equal(multi[0].id,during[0].id);
 fs.writeFileSync(gate+'/'+id+'.finish','');await page.waitForFunction(()=>![...document.querySelectorAll('[data-message-id]')].some(e=>e.textContent.includes('正在输出')));await page.waitForTimeout(500);
 const complete=await stored(id);assert.equal(complete[0].streamState,'complete');for(const key of ['id','createdAt','content','thinking','ordinal'])assert.equal(complete[0][key],multi[0][key]);
 const finalText=await displayed();await page.reload();await page.getByText('第一段正文：已保存。第二段正文：继续执行。',{exact:true}).waitFor();assert.deepEqual(await displayed(),finalText);
 await page.locator('.thinking-panel summary').first().click();await page.screenshot({path:out+'/11-live-replay.png'});
 const stopped=await task('流式停止验收（隔离副本）');const beforeStop=await stored(stopped);const response=await context.request.post(base+'/api/tasks/'+stopped+'/stop');assert.ok(response.ok());await page.waitForTimeout(500);await page.reload();await page.getByText('第一段正文：已保存。',{exact:true}).waitFor();const afterStop=await stored(stopped);assert.equal(afterStop[0].streamState,'interrupted');for(const key of ['id','createdAt','content','thinking','ordinal'])assert.equal(afterStop[0][key],beforeStop[0][key]);assert.deepEqual(errors,[]);
 const result={user:'adam',environment:'isolated SQLite copy; controlled Pi RPC; real AF persistence/SSE/HTTP/UI',midstreamRefresh:'PASS',multiBlockIdentity:'PASS',completionRefresh:'PASS',stopRefresh:'PASS',pageErrors:errors};fs.writeFileSync(out+'/stream-results.json',JSON.stringify(result,null,2));console.log(result);
}finally{await browser.close();}
