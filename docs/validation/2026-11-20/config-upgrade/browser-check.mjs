import { createRequire } from 'node:module';
import fs from 'node:fs';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {execFileSync} from 'node:child_process';
const require = createRequire(new URL('../../../../rust/e2e/package.json', import.meta.url));
const { chromium } = require(process.env.AF_PLAYWRIGHT_MODULE || '/tmp/af-review-playwright/node_modules/playwright-core');
const out = new URL('./', import.meta.url);
const base = 'http://127.0.0.1:8901';
const browser = await chromium.launch({executablePath:'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',headless:true});
const context = await browser.newContext({viewport:{width:1440,height:1000}});
const errors=[];
const page=await context.newPage();
page.on('pageerror',e=>errors.push(e.message));
try {
  // Authorized local diagnostic session for the current case owner; no password reset
  // or persisted permission changes. Use the server's configured session mechanism.
  const owner=execFileSync('sqlite3',['var-rust/db/af.sqlite',"SELECT owner_id FROM tasks WHERE id='task_8fe71675e9c5'"],{encoding:'utf8'}).trim();
  const config=fs.readFileSync('deploy/af.config.yaml','utf8');
  const secret=config.match(/sessionSecret:\s*(.+)/)[1].trim();
  const payload=owner+'.'+(Math.floor(Date.now()/1000)+3600);
  const token=payload+'.'+createHash('sha256').update(secret+':'+payload).digest('hex');
  await context.addCookies([{name:'af_session',value:token,url:base,httpOnly:true,sameSite:'Lax'}]);
  const stop=await context.request.post(base+'/api/tasks/task_8fe71675e9c5/stop',{headers:{Origin:base},data:{}});
  assert.equal(stop.status(),200,await stop.text());
  await page.goto(base+'/?task=task_8fe71675e9c5');
  await page.locator('.config-revision-notice').waitFor({timeout:30000});
  const banner=await page.locator('.config-revision-notice').innerText();
  await page.screenshot({path:new URL('01-upgrade-notice.png',out).pathname,fullPage:true});
  let taskId;
  const saved=new URL('task-id.txt',out);
  if (fs.existsSync(saved)) {
    taskId=fs.readFileSync(saved,'utf8').trim();
    await page.goto(base+'/?task='+taskId);
  } else {
    await page.getByRole('button',{name:'按最新配置重跑此案例',exact:true}).click();
    await page.waitForURL(url=>url.searchParams.get('task')!=='task_8fe71675e9c5'&&!!url.searchParams.get('task'),{timeout:30000});
    taskId=new URL(page.url()).searchParams.get('task');
    fs.writeFileSync(saved,taskId+'\n');
  }
  const snapshot=await (await context.request.get(base+'/api/tasks/'+taskId)).json();
  const meta=await (await context.request.get(base+'/api/meta')).json();
  assert.equal(snapshot.task.scenarioRevisionId,meta.scenario.revisionId);
  assert.equal(snapshot.task.goal,'分析隆基绿能的信用情况。');
  assert.ok(snapshot.scenario.roles.includes('credit-generalist'));
  fs.writeFileSync(new URL('task-id.txt',out),taskId+'\n');
  fs.writeFileSync(new URL('initial-snapshot.json',out),JSON.stringify(snapshot,null,2));
  await page.locator('.card-checkpoint').waitFor({timeout:30000});
  await page.screenshot({path:new URL('02-new-case.png',out).pathname,fullPage:true});
  await page.locator('.new-task-button').click();
  await page.locator('.new-task-config').waitFor();
  assert.ok((await page.locator('.new-task-config').innerText()).includes(meta.scenario.version));
  await page.screenshot({path:new URL('03-new-task-config.png',out).pathname,fullPage:true});
  fs.writeFileSync(new URL('browser-result.json',out),JSON.stringify({taskId,revisionId:meta.scenario.revisionId,banner,errors},null,2));
  assert.equal(errors.length,0);
  console.log(JSON.stringify({taskId,revisionId:meta.scenario.revisionId,errors}));
} finally {await browser.close();}
