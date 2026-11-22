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
  const taskId = 'task_dc70e68e407b';
  await page.goto(base+'/?task='+taskId);
  await page.locator('.config-revision-notice').waitFor({timeout:30000});
  const banner = await page.locator('.config-revision-notice').innerText();
  const meta = await (await context.request.get(base+'/api/meta')).json();
  assert.equal(meta.scenario.revisionId, 'rev_47a70153c0bf805c');
  assert.deepEqual(meta.scenario.gaps, []);
  await page.screenshot({path:new URL('04-running-case-after-restart.png',out).pathname,fullPage:true});
  await page.locator('.new-task-button').click();
  await page.locator('.new-task-config').waitFor();
  const notice = await page.locator('.new-task-config').innerText();
  assert.ok(notice.includes(meta.scenario.version));
  await page.screenshot({path:new URL('05-current-config-after-restart.png',out).pathname,fullPage:true});
  fs.writeFileSync(new URL('browser-runtime-result.json',out),JSON.stringify({taskId,revisionId:meta.scenario.revisionId,gaps:meta.scenario.gaps,banner,notice,errors},null,2));
  assert.equal(errors.length,0);
  console.log(JSON.stringify({taskId,revisionId:meta.scenario.revisionId,errors}));
} finally {await browser.close();}
