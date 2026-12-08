// Round 2 / Case 3: the same material gets a new version from the UI.
// Verifies the version history is preserved, the old version is still
// downloadable with its original digest, and the new version has a new digest.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {
  ARTIFACTS, BASE, api, clip, launch, login, save, shot, sleep,
} from './lib.mjs';

const prior = JSON.parse(fs.readFileSync(`${ARTIFACTS}/r2-02-live-qa-sse.json`, 'utf8'));
const taskId = process.env.AF_TASK_ID || prior.taskId;
const record = { base: BASE, taskId, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 450) : detail ?? '');
};
const sha256 = (buf) => crypto.createHash('sha256').update(buf).digest('hex');

const original = process.env.AF_MATERIAL || '隆基绿能科技股份有限公司-信用评价分析报告.pdf';
const v2Name = '隆基绿能科技股份有限公司-信用评价分析报告-v2.pdf';
const v2Path = path.join(ARTIFACTS, v2Name);
if (!fs.existsSync(v2Path)) {
  const buf = fs.readFileSync(original);
  fs.writeFileSync(v2Path, Buffer.concat([buf, Buffer.from('\n% AF E2E material version 2 comment\n')]));
}

const { browser, context, page, errors } = await launch();
try {
  await login(page);
  await page.goto(`${BASE}/?task=${taskId}`, { waitUntil: 'domcontentloaded' });
  await page.locator('.chat-layout').waitFor({ timeout: 30000 });
  const before = (await api(page, `/api/tasks/${taskId}?view=full`)).json;
  const artifact = (before.artifacts || []).find((a) => a.kind === 'material' && a.name.includes('隆基绿能'));
  assert.ok(artifact, 'PDF material should exist');
  record.material = { id: artifact.id, name: artifact.name, versions: artifact.versions.length, v1: artifact.versions[0] };

  await page.getByRole('button', { name: '材料', exact: true }).click();
  await page.locator('.materials-workspace').waitFor({ timeout: 20000 });
  await page.getByRole('button', { name: new RegExp(artifact.name.slice(0, 12)) }).first().click();
  await page.getByRole('dialog', { name: '材料详情' }).waitFor({ timeout: 15000 });
  await sleep(800);
  const detailBefore = await page.getByRole('dialog', { name: '材料详情' }).innerText();
  check('材料详情显示当前版本与原件入口', /材料版本|下载本版原件/.test(detailBefore), clip(detailBefore, 500));
  await shot(page, 'r2-13-material-v1');

  // Open the new-version dialog and upload a changed file (idempotent: a
  // re-run on the same task only verifies the versions that already exist).
  const alreadyTwo = artifact.versions.length >= 2;
  if (!alreadyTwo) {
    await page.getByRole('button', { name: '上传新版本' }).click();
    await page.getByRole('dialog', { name: '上传材料新版本' }).waitFor({ timeout: 15000 });
    const uploadDialog = page.getByRole('dialog', { name: '上传材料新版本' });
    const dialogText = await uploadDialog.innerText();
    check('上传新版本前提示旧版与引用保留', /旧版及其引用会保留/.test(dialogText), clip(dialogText, 400));
    await uploadDialog.locator('input[type=file]').setInputFiles(v2Path);
    await uploadDialog.getByRole('button', { name: '保存新版本' }).click();
    await page.getByText(/已保存 1 份材料/).waitFor({ timeout: 120000 }).catch(async () => {
      await page.getByRole('dialog', { name: '上传材料新版本' }).waitFor({ state: 'detached', timeout: 120000 });
    });
    await sleep(2000);
  } else {
    check('上传新版本前提示旧版与引用保留（复用已有第 2 版）', true, { versions: artifact.versions.length });
  }
  const after = (await api(page, `/api/tasks/${taskId}?view=full`)).json;
  const updated = (after.artifacts || []).find((a) => a.id === artifact.id);
  record.materialAfter = { versions: updated.versions.length, v1: updated.versions[0], v2: updated.versions[1] };
  check('同一材料新增第 2 版且旧版保留', updated.versions.length === 2
    && updated.versions[0].digest === artifact.versions[0].digest, record.materialAfter);
  const v2Digest = sha256(fs.readFileSync(v2Path));
  check('新版本摘要与上传文件一致', (updated.versions[1].digest || '').startsWith(v2Digest.slice(0, 16)),
    { serverDigest: updated.versions[1].digest, fileDigest: v2Digest });

  // Re-open the detail and switch between versions; download both.
  await page.getByRole('button', { name: '关闭', exact: true }).first().click().catch(() => undefined);
  await page.getByRole('button', { name: new RegExp(artifact.name.slice(0, 12)) }).first().click();
  const detail = page.getByRole('dialog', { name: '材料详情' });
  await detail.waitFor({ timeout: 15000 });
  const select = detail.getByLabel('材料版本');
  const options = await select.locator('option').allInnerTexts();
  record.versionOptions = options;
  check('版本下拉列出第 1 版与第 2 版', options.length === 2 && options.some((o) => /第 1 版/.test(o)) && options.some((o) => /第 2 版/.test(o)), options);

  const downloadVersion = async (versionId, label) => {
    await select.selectOption(versionId);
    await sleep(1200);
    const [d] = await Promise.all([
      page.waitForEvent('download', { timeout: 60000 }),
      detail.getByRole('link', { name: '下载本版原件' }).click(),
    ]);
    const file = path.join(ARTIFACTS, `r2-material-${label}.bin`);
    await d.saveAs(file);
    return { bytes: fs.statSync(file).size, sha256: sha256(fs.readFileSync(file)), name: d.suggestedFilename() };
  };
  const v1Download = await downloadVersion(updated.versions[0].id, 'v1');
  const v2Download = await downloadVersion(updated.versions[1].id, 'v2');
  record.downloads = { v1: v1Download, v2: v2Download };
  check('第 1 版原件仍按原摘要下载', v1Download.sha256 === artifact.versions[0].digest,
    { expected: artifact.versions[0].digest, actual: v1Download.sha256 });
  check('第 2 版原件按新摘要下载', v2Download.sha256 === v2Digest && v2Download.sha256 !== v1Download.sha256,
    { expected: v2Digest, actual: v2Download.sha256 });
  await shot(page, 'r2-14-material-v2');

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'r2-03-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('r2-03-material-versions.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'} task=${taskId}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
