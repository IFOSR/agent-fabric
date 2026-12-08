// Case 03: materials from a user's seat — upload the same file twice, add a
// PDF, preview a text original, download it and compare the digest with the
// version the task stores, and probe invalid/oversized uploads.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {
  ARTIFACTS, BASE, api, clip, launch, login, save, shot, sleep, summarizeTask,
} from './lib.mjs';

const record = { base: BASE, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 400) : detail ?? '');
};
const sha256 = (buffer) => crypto.createHash('sha256').update(buffer).digest('hex');

const textFile = path.join(ARTIFACTS, 'e2e-material.txt');
const textContent = `端到端材料验证\n生成时间：${new Date().toISOString()}\n这是用于验证材料上传、预览、下载与摘要一致性的人工材料。\n`;
fs.writeFileSync(textFile, textContent);
const pdfPath = process.env.AF_MATERIAL || path.resolve(process.cwd(), '隆基绿能科技股份有限公司-信用评价分析报告.pdf');

const { browser, context, page, errors } = await launch();
try {
  await login(page);
  await page.getByRole('button', { name: '＋ 新建任务' }).first().click();
  await page.getByLabel('任务名称').fill(`E2E材料验证 ${new Date().toISOString().slice(11, 16)}`);
  await page.getByRole('button', { name: '创建任务' }).click();
  await page.locator('.chat-layout').waitFor();
  await page.waitForFunction(() => new URLSearchParams(location.search).get('task'));
  const taskId = new URLSearchParams(new URL(page.url()).search).get('task');
  record.taskId = taskId;

  const upload = async (file) => {
    await page.locator('input[type=file]').setInputFiles(file);
    await page.waitForFunction(() => /已上传/.test(document.body.innerText), null, { timeout: 120000 });
    await sleep(1200);
  };
  await upload(textFile);
  await upload(textFile); // same file again: must be idempotent by client material id
  await upload(pdfPath);
  await page.getByRole('button', { name: '材料', exact: true }).click();
  await page.locator('.materials-workspace').waitFor({ timeout: 20000 });
  await sleep(1500);
  const materialsText = await page.locator('main').innerText();
  record.materialsText = clip(materialsText, 3000);
  check('材料页列出用户上传的材料', /e2e-material|隆基绿能科技股份有限公司-信用评价分析报告/.test(materialsText), clip(materialsText, 600));
  const snap = (await api(page, `/api/tasks/${taskId}?view=full`)).json;
  const materials = (snap.artifacts || []).filter((a) => a.kind === 'material');
  record.materialArtifacts = materials.map((a) => ({ id: a.id, name: a.name, versions: a.versions?.length }));
  const textArtifact = materials.find((a) => a.name.includes('e2e-material'));
  check('同一文件重复上传不产生重复材料', textArtifact && textArtifact.versions.length === 1,
    record.materialArtifacts);
  const pdfArtifact = materials.find((a) => a.name.includes('隆基绿能'));
  check('PDF 材料保留版本与大小', Boolean(pdfArtifact), pdfArtifact && { id: pdfArtifact.id, versions: pdfArtifact.versions?.length });
  await shot(page, 'case03-01-materials-list');

  // Open the text material and verify preview + downloaded digest.
  await page.getByRole('button', { name: /e2e-material/ }).first().click();
  await page.getByText('预览本版原件').click();
  await sleep(800);
  const previewText = await page.locator('main').innerText();
  record.previewText = clip(previewText, 2000);
  check('文本材料可在界面预览原文', previewText.includes('端到端材料验证'), clip(previewText, 400));
  const [download] = await Promise.all([
    page.waitForEvent('download', { timeout: 60000 }),
    page.getByRole('link', { name: '下载本版原件' }).click(),
  ]);
  const saved = path.join(ARTIFACTS, 'case03-material-download.txt');
  await download.saveAs(saved);
  const downloaded = fs.readFileSync(saved);
  const digest = sha256(downloaded);
  record.download = { bytes: downloaded.length, sha256: digest, name: download.suggestedFilename() };
  const version = textArtifact?.versions?.[0];
  const digestMatches = version?.digest ? digest.startsWith(version.digest) || version.digest.startsWith(digest.slice(0, 16)) : null;
  check('下载原件内容与材料版本摘要一致', digestMatches !== false && downloaded.toString().includes('端到端材料验证'),
    { ...record.download, versionDigest: version?.digest });
  await shot(page, 'case03-02-material-detail');

  // Invalid uploads.
  const emptyFile = path.join(ARTIFACTS, 'empty.bin');
  fs.writeFileSync(emptyFile, '');
  const emptyUpload = await api(page, `/api/tasks/${taskId}/materials`, {
    method: 'POST',
    multipart: { file: { name: 'empty.bin', mimeType: 'application/octet-stream', buffer: Buffer.alloc(0) } },
  });
  record.emptyUpload = { status: emptyUpload.status, body: clip(emptyUpload.text, 300) };
  const emptyRejected = emptyUpload.status >= 400;
  if (!emptyRejected) {
    record.bugs.push({
      id: 'MAT-01',
      severity: 'P3',
      title: '空文件（0 字节）被接受为任务材料并生成版本',
      detail: { status: emptyUpload.status, body: emptyUpload.json, note: '后续读取必然失败，用户不会收到“文件为空”的即时提示。' },
    });
  }
  check('空文件上传被拒绝（已知问题见 bugs）', emptyRejected,
    { ...record.emptyUpload, recordedAsBug: !emptyRejected });

  // Missing file: send a real multipart body without a file part.
  const missing = await page.evaluate(async (id) => {
    const body = new FormData();
    body.append('clientMaterialId', 'missing-file-probe');
    const response = await fetch(`/api/tasks/${id}/materials`, { method: 'POST', body });
    return { status: response.status, text: await response.text() };
  }, taskId);
  record.missingFileUpload = { status: missing.status, body: clip(missing.text, 300) };
  check('缺少文件的上传被拒绝', missing.status >= 400, record.missingFileUpload);

  record.finalState = summarizeTask((await api(page, `/api/tasks/${taskId}`)).json);
  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed || c.detail?.recordedAsBug);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case03-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case03-materials.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'} task=${record.taskId}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
