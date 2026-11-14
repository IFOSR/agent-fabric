// Read-only UI state regression: paused/truncated snapshots are intercepted fixtures; final page is live.
import {createRequire} from 'node:module';import fs from 'node:fs';import assert from 'node:assert/strict';
const require=createRequire(import.meta.url);const {chromium}=require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
try{
const context=await browser.newContext({storageState:process.env.AF_STORAGE_STATE,viewport:{width:1440,height:1000}});const page=await context.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));
const base=process.env.AF_BASE_URL || 'http://127.0.0.1:8901', task=process.env.AF_TASK_ID;assert.ok(task,'AF_TASK_ID required');
const response=await context.request.get(base+'/api/tasks/'+task);assert.ok(response.ok());const snap=await response.json();
const out=process.env.AF_E2E_OUT || 'docs/validation/2026-11-14';fs.mkdirSync(out,{recursive:true});
for(const [stage,reason] of [['MAIN_PAUSED','自动提醒次数已达上限，AF 不再唤醒主 Agent。发送新的继续指令会开启新一轮有上限的恢复。'],['MAIN_INTERRUPTED','模型输出达到长度上限（输出 8192 token），本轮未完成；AF 将有限重试，已有内容和已验收结果均保留。']]){
const fixture=structuredClone(snap);fixture.task.status='ACTIVE';const openNode=fixture.plan?.nodes.filter(n=>n.assignee==='main').at(-1);assert.ok(openNode);openNode.status='PENDING';const main=fixture.executions.filter(e=>e.role==='main').at(-1);main.stage=stage;main.error=reason;main.runState='IDLE';
await page.route('**/api/tasks/'+task,route=>route.fulfill({json:fixture}));await page.route('**/api/tasks/'+task+'/events',route=>route.abort());
await page.goto(base+'/?task='+task);await page.locator('.internal-status').filter({hasText:reason}).waitFor();
await page.screenshot({path:out+'/'+stage.toLowerCase()+'.png'});
await page.getByRole('button',{name:'执行图',exact:true}).click();assert.ok((await page.locator('.exec-list').innerText()).includes(reason));
await page.unroute('**/api/tasks/'+task);await page.unroute('**/api/tasks/'+task+'/events');
}
await page.goto(base+'/?task='+task);await page.locator('.chat-layout').waitFor();await page.screenshot({path:out+'/live-recovery.png'});assert.deepEqual(errors,[]);console.log('PASS paused and interrupted labels, execution detail, actual adam task loads; pageerrors=0');
}finally{await browser.close();}
