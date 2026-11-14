#!/usr/bin/env node
// Existing-account UI validation. Only the explicit audit export writes data.
// AF_TEST_PASSWORD is required unless AF_STORAGE_STATE points to a login session.
import { createRequire } from 'node:module';
import fs from 'node:fs';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
const out = process.env.AF_E2E_OUT || 'docs/validation/2026-11-13';
fs.mkdirSync(out,{recursive:true});
const browser = await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
try {
 const context = await browser.newContext({viewport:{width:1440,height:1000},storageState:process.env.AF_STORAGE_STATE});
 const page = await context.newPage(); const errors=[]; page.on('pageerror',e=>errors.push(e.message));
 await page.goto(base);
 if (!process.env.AF_STORAGE_STATE) {
  await page.getByLabel('用户名',{exact:true}).fill(process.env.AF_TEST_USER || 'adam');
  await page.locator('input[type=password]').fill(process.env.AF_TEST_PASSWORD);
  await page.getByRole('button',{name:'登录',exact:true}).click();
  await page.locator('.sidebar-logout').waitFor();
 }
 const session = await (await context.request.get(base+'/api/session')).json();
 assert.equal(session.user.name, process.env.AF_TEST_USER || 'adam');
 const task = process.env.AF_TASK_ID ? session.tasks.find(t=>t.id===process.env.AF_TASK_ID) : session.tasks[0];
 assert.ok(task, `Task ${process.env.AF_TASK_ID || '(first task)'} is not visible to the signed-in user`);
 await page.goto(base+'/?task='+task.id); await page.locator('[data-message-id]').first().waitFor();
 const messages = ()=>page.locator('[data-message-id]').evaluateAll(ns=>ns.map(n=>({id:n.dataset.messageId,text:n.innerText})));
 const before=await messages(); await page.reload(); await page.locator('[data-message-id]').first().waitFor(); assert.deepEqual(await messages(),before);
 await page.locator('.chat-scroll').evaluate(e=>e.scrollTop=0); await page.waitForTimeout(300);
 await page.screenshot({path:out+'/01-chat-desktop.png'});
 await page.getByRole('button',{name:'按 Agent 分块',exact:true}).click(); await page.waitForTimeout(300);
 assert.equal(await page.locator('.chat-scroll').evaluate(e=>e.scrollTop),0);
 const groupCount=await page.locator('.agent-conversation').count(); assert.ok(groupCount>1);
 await page.screenshot({path:out+'/02-agents-desktop.png'});
 await page.locator('.agent-focus button').nth(2).click(); assert.equal(await page.locator('.agent-conversation').count(),1);
 await page.screenshot({path:out+'/08-agent-focus.png'});
 const tab = async name=>{await page.locator('button.workspace-tab').filter({hasText:name}).click(); await page.waitForTimeout(300);};
 await tab('执行图'); await page.screenshot({path:out+'/03-graph-desktop.png'});
 await page.locator('.dag-node.is-sub').first().click();
 const governance=page.locator('.node-detail .agent-governance');
 const detail = await governance.count() ? governance : page.locator('.agent-governance').last();
 await detail.evaluate(e=>e.scrollIntoView({block:'start'}));await page.waitForTimeout(200); assert.ok((await detail.innerText()).includes('知识、政策与规则依据'));
 assert.ok(await detail.locator('.governance-entry').count()>0); await page.screenshot({path:out+'/09-agent-governance.png'});
 await tab('依据与交付'); const snap=await (await context.request.get(base+'/api/tasks/'+task.id)).json();
 const sourceCount=snap.artifacts.filter(a=>['material','web_source'].includes(a.kind)).reduce((n,a)=>n+a.versions.length,0);
 assert.equal(await page.locator('.source-card').count(),sourceCount);
 assert.equal(await page.locator('.source-card .authority-tag').count(),sourceCount);
 const mapped=page.locator('.source-card').filter({has:page.locator('.source-mapping > div')}); const mappedCount=await mapped.count(); assert.ok(mappedCount>0);
 await mapped.first().scrollIntoViewIfNeeded(); await page.screenshot({path:out+'/04-evidence-desktop.png'});
 await tab('审计'); assert.equal(await page.locator('details').filter({has:page.locator('summary').filter({hasText:'规则覆盖与例外台账'})}).locator('tbody tr').count(),snap.domain.rules.length);
 await page.screenshot({path:out+'/05-audit-desktop.png'});
 const exportResponse=page.waitForResponse(r=>r.url().includes('/audit-exports') && r.request().method()==='POST');
 await page.getByRole('button',{name:'导出审计包'}).click(); const exported=await (await exportResponse).json(); assert.ok(exported.files?.length);
 for(const name of ['messages.json','evaluations.json','tool-calls.json','executions.json','requests.json','effective-domain.json']) assert.ok(exported.files.some(f=>f.path===name));
 for(const file of exported.files){const response=await context.request.get(base+file.url); assert.ok(response.ok(),file.path); const bytes=await response.body(); if(file.sha256) assert.equal(crypto.createHash('sha256').update(bytes).digest('hex'),file.sha256,file.path);}
 await tab('材料'); const titles=await page.locator('.material-name').allTextContents(); assert.ok(titles.every(t=>!/^https?:/.test(t)));
 await page.screenshot({path:out+'/06-materials-desktop.png'});
 const card=page.locator('.material.clickable').first(); await card.focus(); await page.keyboard.press('Enter');
 await page.getByRole('dialog').waitFor(); await page.locator('.preview-text').waitFor();
 await page.screenshot({path:out+'/10-material-preview.png'}); await page.keyboard.press('Escape'); assert.equal(await page.getByRole('dialog').count(),0);
 assert.equal(await card.evaluate(e=>e===document.activeElement),true);
 await page.setViewportSize({width:390,height:844}); await page.waitForTimeout(350);
 assert.ok(await page.locator('.sidebar').evaluate(e=>e.getBoundingClientRect().right<=1));
 await page.screenshot({path:out+'/07-materials-mobile.png'});
 for(const name of ['对话','执行图','依据与交付','审计','材料']){await tab(name); assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false,name);}
 await page.getByTitle('打开任务列表',{exact:true}).click(); await page.getByRole('button',{name:'关闭任务列表',exact:true}).click(); await page.waitForTimeout(350);
 assert.ok(await page.locator('.sidebar').evaluate(e=>e.getBoundingClientRect().right<=1));
 assert.deepEqual(errors,[]);
 const result={user:session.user.name,taskId:task.id,messages:before.length,agentGroups:groupCount,sourceVersions:sourceCount,mappedSources:mappedCount,auditExportFiles:exported.files.length,desktop:'1440x1000',mobile:'390x844',pageErrors:errors,result:'PASS'};
 fs.writeFileSync(out+'/browser-results.json',JSON.stringify(result,null,2)); console.log(JSON.stringify(result,null,2));
} finally {await browser.close();}
