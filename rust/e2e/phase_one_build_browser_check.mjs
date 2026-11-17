// Build-plane acceptance only; run against an isolated server and candidate package copy.
import {createRequire} from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
const require=createRequire(import.meta.url);
const {chromium}=require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const base=process.env.AF_BASE_URL || 'http://127.0.0.1:18917';
const candidate=process.env.AF_BUILD_CANDIDATE;
assert.ok(candidate, 'AF_BUILD_CANDIDATE must be an isolated copy of credit-build-validation');
const out=process.env.AF_E2E_OUT || 'docs/validation/2026-11-17/phase-one/browser';
fs.mkdirSync(out,{recursive:true});
const file=path.join(candidate,'build.yaml');
const original=fs.readFileSync(file,'utf8');
const browser=await chromium.launch({executablePath:process.env.AF_CHROME,headless:true});
const errors=[];
try {
  const context=await browser.newContext({viewport:{width:1440,height:1000}});
  const page=await context.newPage();
  page.on('pageerror',e=>errors.push(e.message));
  await page.goto(base);
  await page.getByRole('tab',{name:'注册',exact:true}).click();
  await page.getByLabel('用户名',{exact:true}).fill(`build${Date.now()}`);
  await page.getByLabel('密码',{exact:true}).fill('local-build-acceptance-only');
  await page.getByRole('button',{name:'注册并进入',exact:true}).click();
  await page.locator('.sidebar-logout').waitFor();
  await page.locator('.sidebar-settings').click();
  const panel=page.getByRole('region',{name:'构建依据与问题处理'});
  await panel.getByRole('heading',{name:'构建依据与问题处理'}).waitFor();
  const snapshot=async()=>{const r=await context.request.get(`${base}/api/domain`);assert.equal(r.status(),200);return r.json();};
  const before=await snapshot();
  assert.equal(before.build.retainedModules.length,1);
  assert.equal(before.rules.length,1);
  await panel.getByText('重新构建与启用',{exact:true}).click();
  await panel.getByLabel('领域包（多个包用逗号分隔）').fill(candidate);
  await page.keyboard.press('Tab');
  assert.equal(await page.locator(':focus').innerText(), '构建预检');
  fs.writeFileSync(file,original.replace('status: excluded','status: open'));
  await panel.getByRole('button',{name:'构建预检',exact:true}).click();
  await panel.getByText('未通过的候选构建 · 1.0.0',{exact:true}).waitFor();
  assert.ok(await panel.getByText(/BUILD_ISSUE_OPEN/).count());
  assert.equal(await panel.getByRole('button',{name:'启用已预检版本'}).count(),0);
  assert.equal((await snapshot()).revisionId,before.revisionId);
  await panel.locator('.domain-build-issue summary').first().click();
  await panel.getByText(/出处：photovoltaic-credit\/knowledge\/scorecard-completeness.md/).first().waitFor();
  await page.screenshot({path:path.join(out,'blocked-build.png'),fullPage:true});
  fs.writeFileSync(file,original.replace('version: 1.0.0','version: 1.0.1'));
  await panel.getByRole('button',{name:'构建预检',exact:true}).click();
  const apply=panel.getByRole('button',{name:'启用已预检版本',exact:true});
  await apply.waitFor();
  assert.equal((await snapshot()).revisionId,before.revisionId,'preview must not activate');
  await page.screenshot({path:path.join(out,'reviewable-build.png'),fullPage:true});
  await apply.click();
  await panel.getByText('新构建已启用；已有任务继续使用原冻结版本。',{exact:true}).waitFor();
  const after=await snapshot();
  assert.notEqual(after.revisionId,before.revisionId);
  assert.equal(after.build.plan.version,'1.0.1');
  assert.equal(after.rules.length,1);
  assert.equal(after.sections.length,1);
  await page.screenshot({path:path.join(out,'active-build.png'),fullPage:true});
  await page.setViewportSize({width:390,height:844});
  await panel.scrollIntoViewIfNeeded();
  const width=await page.evaluate(()=>({viewport:innerWidth,document:document.documentElement.scrollWidth}));
  assert.ok(width.document<=width.viewport,JSON.stringify(width));
  await page.screenshot({path:path.join(out,'mobile-build.png'),fullPage:true});
  // Management authorization is enforced by the API as well as the UI.
  const viewer=await browser.newContext();
  const login=await viewer.request.post(`${base}/api/session/login`,{data:{userId:'build-viewer'}});
  assert.equal(login.status(),200);
  const denied=await viewer.request.post(`${base}/api/domain/build`,{data:{packages:['credit-build-validation']}});
  assert.equal(denied.status(),403);
  await viewer.close();
  assert.deepEqual(errors,[]);
  fs.writeFileSync(path.join(out,'acceptance.json'),JSON.stringify({ok:true,beforeRevision:before.revisionId,afterRevision:after.revisionId,
    blockedBuildPreservedRevision:true,previewDidNotActivate:true,explicitApplyActivated:true,viewerCannotBuild:true,keyboardAccessible:true,
    retainedModules:after.build.retainedModules,excludedModules:after.build.excludedModules,sourceDigest:after.build.catalogDigest,
    effectiveDigest:after.build.effectiveDigest,mobileWidth:width,pageErrors:errors},null,2));
  console.log('Phase one browser acceptance passed');
} finally {fs.writeFileSync(file,original);await browser.close();}
