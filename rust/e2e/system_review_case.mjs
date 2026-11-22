#!/usr/bin/env node
// System review: user flow with artifact content and live status assertions. Creates a task, uploads
// material, sends the requirement, handles checkpoints/questions, waits for
// delivery, downloads document artifacts and confirms a document delivery.
// All state is read back from the API snapshot for evidence.
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:18930';
const user = process.env.AF_USER || 'phase4credit';
const password = process.env.AF_PASSWORD || 'phase4-credit-only';
const material = process.env.AF_MATERIAL;
const requirement = process.env.AF_REQUIREMENT;
const title = process.env.AF_TITLE || '第四阶段真实案例';
const form = process.env.AF_FORM || 'answer';
const expectMixed = process.env.AF_EXPECT_MIXED === '1';
const out = process.env.AF_OUT || 'docs/validation/2026-11-17/phase-four/cases/credit/answer';
const timeoutMs = Number(process.env.AF_CASE_TIMEOUT_MS || 1800000);
const pollMs = Number(process.env.AF_CASE_POLL_MS || 5000);
const resumeTask = process.env.AF_TASK_ID || '';

if (!resumeTask) {
  assert.ok(material, 'AF_MATERIAL is required');
  assert.ok(requirement, 'AF_REQUIREMENT is required');
}
fs.mkdirSync(out, { recursive: true });

const startedAt = new Date().toISOString();
const record = { base, user, title, form, material: material ? path.resolve(material) : null, requirement, startedAt, actions: [] };
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
const context = await browser.newContext({ viewport: { width: 1440, height: 1000 }, acceptDownloads: true });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('dialog', (dialog) => void dialog.accept());

const snapshot = async (id) => {
  const response = await context.request.get(`${base}/api/tasks/${id}`);
  assert.equal(response.status(), 200, await response.text());
  return response.json();
};

const save = (name, value) => fs.writeFileSync(path.join(out, name), typeof value === 'string' ? value : JSON.stringify(value, null, 2));

const answerPending = async (snap, index = 0) => {
  const pending = (snap.requests || []).filter((item) => item.status === 'PENDING');
  if (!pending.length) return false;
  const request = pending[index];
  const card = page.locator('.card-pending').filter({ hasText: request.title || request.question || '' });
  if (!(await card.count())) {
    // Fall back to the first pending card; the title may be rendered differently.
    const first = page.locator('.card-pending').first();
    if (!(await first.count())) return false;
    const input = first.locator('input, textarea').first();
    if (await input.count()) {
      await input.fill('请按已上传材料继续；不要补充未提供的假设。若材料不足，请明确列出缺口。');
      const submit = first.getByRole('button', { name: /提交答复|提交/ }).first();
      if (await submit.count()) { await submit.click(); record.actions.push(`answered pending request ${request.id}`); return true; }
    }
    return false;
  }
  const input = card.locator('input, textarea').first();
  if (await input.count()) {
    await input.fill('请按已上传材料继续；不要补充未提供的假设。若材料不足，请明确列出缺口。');
    await card.getByRole('button', { name: /提交答复|提交/ }).first().click();
    record.actions.push(`answered pending request ${request.id}`);
    return true;
  }
  const proceed = card.getByRole('button', { name: /按此范围执行|按当前材料生成初稿|确认/ }).first();
  if (await proceed.count()) {
    await proceed.click();
    record.actions.push(`confirmed checkpoint ${request.id}`);
    return true;
  }
  return false;
};

const handleCheckpoint = async () => {
  const card = page.locator('.card-checkpoint.card-pending');
  if (!(await card.count())) return false;
  const proceed = card.getByRole('button', { name: /按此范围执行|按当前材料生成初稿|确认/ }).first();
  if (await proceed.count()) {
    await proceed.click();
    record.actions.push('confirmed scope checkpoint via UI');
    return true;
  }
  const input = card.locator('input, textarea').first();
  if (await input.count()) {
    const existing = await input.inputValue();
    if (!existing.trim()) await input.fill(requirement);
    await card.getByRole('button', { name: /提交答复|提交/ }).first().click();
    record.actions.push('answered scope checkpoint via UI');
    return true;
  }
  return false;
};

try {
  await page.goto(base);
  await page.getByLabel('用户名', { exact: true }).fill(user);
  await page.getByLabel('密码', { exact: true }).fill(password);
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.sidebar-logout').waitFor();
  record.actions.push('login via UI');

  let taskId;
  let previousDelivery = '';
  if (resumeTask) {
    taskId = resumeTask;
    record.taskId = taskId;
    record.actions.push(`resumed existing task ${taskId} via UI`);
    await page.goto(`${base}/?task=${taskId}`);
    await page.locator('.chat-layout').waitFor();
    if (process.env.AF_FOLLOWUP) {
      previousDelivery = (await snapshot(taskId)).completion?.deliverableId || '';
      await page.waitForFunction(() => !document.querySelector('.composer textarea')?.disabled);
      await page.locator('.composer textarea').fill(process.env.AF_FOLLOWUP);
      await page.getByRole('button', { name: '发送', exact: true }).click();
      record.actions.push('sent formatting revision request via UI');
    }
  } else {
    await page.getByRole('button', { name: '＋ 新建任务', exact: true }).first().click();
    await page.getByLabel('任务名称').fill(title);
    const created = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/tasks' && response.request().method() === 'POST');
    await page.getByRole('button', { name: '创建任务', exact: true }).click();
    const response = await created;
    assert.equal(response.status(), 201, await response.text());
    const initial = await response.json();
    taskId = initial.task.id;
    record.taskId = taskId;
    record.actions.push('created task via UI');
    await page.locator('.chat-layout').waitFor();

    const upload = page.waitForResponse((item) => item.url().endsWith(`/api/tasks/${taskId}/materials`) && item.request().method() === 'POST');
    await page.locator('.composer input[type=file]').setInputFiles(path.resolve(material));
    const uploadResponse = await upload;
    assert.equal(uploadResponse.status(), 200, await uploadResponse.text());
    record.actions.push(`uploaded material via UI: ${path.basename(material)}`);
    await page.waitForTimeout(1000);

    // Some scenarios ask for scope before the first message; answer it if present.
    await handleCheckpoint();

    await page.waitForFunction(() => !document.querySelector('.composer textarea')?.disabled);
    await page.locator('.composer textarea').fill(requirement);
    await page.getByRole('button', { name: '发送', exact: true }).click();
    record.actions.push('sent requirement via UI');
    await page.waitForTimeout(1500);
    await handleCheckpoint();
  }

  let snap = await snapshot(taskId);
  const deadline = Date.now() + timeoutMs;
  let lastPending = '';
  let screenshotAt = 0;
  while (Date.now() < deadline) {
    snap = await snapshot(taskId);
    const state = snap.completion?.state || '';
    record.observedState = state;
    record.lastTaskStatus = snap.task?.status;
    if (['FAILED', 'CANCELLED'].includes(snap.task?.status)) {
      throw new Error(`task ended in ${snap.task.status}: ${JSON.stringify(snap.task)}`);
    }
    const isNewDelivery = !previousDelivery || snap.completion?.deliverableId !== previousDelivery;
    if (state === 'DELIVERED' && isNewDelivery) break;
    if (form === 'document' && state === 'AWAITING_USER_REVIEW' && isNewDelivery) break;
    const pending = (snap.requests || []).filter((item) => item.status === 'PENDING');
    const pendingKey = pending.map((item) => item.id).join(',');
    if (pending.length && pendingKey !== lastPending) {
      lastPending = pendingKey;
      await page.waitForTimeout(500);
      for (let i = 0; i < pending.length; i += 1) {
        if (await answerPending(snap, i)) await page.waitForTimeout(1000);
      }
    }
    if (Date.now() - screenshotAt > 60000) {
      screenshotAt = Date.now();
      await page.screenshot({ path: path.join(out, 'progress.png'), fullPage: false });
      save('progress-snapshot.json', snap);
    }
    await page.waitForTimeout(pollMs);
  }
  snap = await snapshot(taskId);
  save('snapshot-before-confirm.json', snap);
  if (!['DELIVERED', 'AWAITING_USER_REVIEW'].includes(snap.completion?.state)) {
    throw new Error(`timed out in ${snap.completion?.state || 'unknown'} after ${timeoutMs}ms`);
  }

  const isDocumentDelivery = form === 'document';
  const deliverables = snap.deliverables || [];
  record.deliverables = deliverables.map((item) => ({
    id: item.id,
    form: item.form,
    status: item.status,
    title: item.title,
    resultRefs: item.resultRefs,
    artifactId: item.artifactId,
  }));
  if (isDocumentDelivery) {
    assert.ok(deliverables.some((item) => ['document', 'report'].includes(item.form)), 'document delivery missing');
  } else {
    assert.ok(deliverables.some((item) => item.form === form), `delivery form ${form} missing`);
    assert.equal((snap.artifacts || []).filter((artifact) => artifact.kind === 'report').length, 0, 'non-document form created a report');
  }

  await page.getByRole('button', { name: '依据与交付', exact: true }).click();
  const panel = page.locator('.deliverables-panel');
  await panel.getByRole('heading', { name: '交付结果' }).waitFor();
  if (form === 'calculation') {
    const active = deliverables.find(item => item.id === snap.completion?.deliverableId);
    assert.ok(active?.content?.data?.metrics?.some(item => item.value === 1.21), 'verified calculation value missing');
    assert.ok(active?.content?.explanations?.length, 'frozen calculation explanation missing');
    await panel.getByText('计算与核验依据', { exact: true }).waitFor();
  }
  if (process.env.AF_EXPECT_VISIBLE_TEXT) {
    const snippets = JSON.parse(process.env.AF_EXPECT_VISIBLE_TEXT);
    const visibleText = await panel.innerText();
    for (const snippet of snippets) assert.ok(visibleText.includes(snippet), `visible delivery text missing: ${snippet}`);
    record.visibleTextAssertions = snippets;
  }
  await page.screenshot({ path: path.join(out, 'delivery.png'), fullPage: true });

  if (isDocumentDelivery) {
    if (expectMixed) {
      const active = deliverables.filter(item => ['READY', 'DELIVERED'].includes(item.status));
      const refs = active.flatMap(item => item.resultRefs || []);
      assert.ok(refs.some(item => item.deliveryMode === 'SELF' && item.reviewState === 'VERIFIED'), 'substantive self module missing');
      assert.ok(refs.some(item => item.deliveryMode !== 'SELF' && item.reviewState === 'ACCEPTED'), 'accepted delegated module missing: takeover does not satisfy mixed case');
    }
    for (const [pattern, name] of [[/原生 Markdown/, 'deliverable.md'], [/^PDF/, 'deliverable.pdf']]) {
      await panel.getByRole('button', { name: '下载', exact: true }).click();
      const dialog = page.locator('dialog[open][aria-label="选择报告下载格式"]').last();
      await dialog.waitFor();
      const download = page.waitForEvent('download');
      await dialog.getByRole('link', { name: pattern }).click();
      await (await download).saveAs(path.join(out, name));
      if (await dialog.getByRole('button', { name: '关闭下载选择' }).count()) {
        await dialog.getByRole('button', { name: '关闭下载选择' }).click().catch(() => {});
      }
    }
    record.actions.push('downloaded Markdown and PDF via UI');
    const md = fs.readFileSync(path.join(out, 'deliverable.md'), 'utf8');
    assert.ok(md.length > 100, 'document is empty');
    assert.ok(!/\{\{(?:claim|table):/.test(md), 'unresolved content placeholder in downloaded document');
    assert.ok(!md.includes('{"text":'), 'table cell JSON wrapper leaked');
    assert.ok(md.includes('1.21'), 'verified metric missing');
    if (process.env.AF_EXPECT_FLOW_TEXT) assert.ok(md.includes(process.env.AF_EXPECT_FLOW_TEXT), 'frozen flow content omitted');
    assert.ok(!/1210000000(?:\.0)?\s*\|[^\n]*万元/.test(md), 'yuan input mislabeled as 万元');

    assert.ok(fs.readFileSync(path.join(out, 'deliverable.pdf')).subarray(0, 5).equals(Buffer.from('%PDF-')), 'PDF is not a PDF');

    if (snap.completion?.state !== 'DELIVERED') {
      await page.getByRole('button', { name: '执行图', exact: true }).click();
      const dag = page.locator('.dag-section');
      await dag.getByText(/用户复核交付/).click();
      await page.getByRole('button', { name: '确认交付无误', exact: true }).click();
      await page.getByText(/报告已确认复核/).waitFor();
      record.actions.push('confirmed delivery via UI');
    } else {
      const response = await context.request.post(`${base}/api/tasks/${taskId}/report/confirm`, {
        headers: { Origin: base }, data: { reportVersionId: snap.completion.artifactVersionId },
      });
      assert.equal(response.status(), 200, await response.text());
      record.actions.push('already confirmed delivery revalidated by idempotent confirmation API');
    }
    await page.waitForTimeout(800);
    snap = await snapshot(taskId);
    assert.equal(snap.completion?.state, 'DELIVERED');
    assert.equal(snap.deliverables.find(item => item.id === snap.completion?.deliverableId)?.status, 'DELIVERED');
  }

  const executions = snap.executions || [];
  const planNodes = (snap.plan?.nodes) || [];
  record.plan = planNodes.map((node) => ({
    nodeId: node.nodeId,
    title: node.title,
    assignee: node.assignee,
    mode: node.spec?.mode || null,
    status: node.status,
    moduleId: node.moduleId,
    decisionReason: node.decisionReason,
    spec: node.spec ? { contractId: node.spec.contractId, standards: node.spec.standards, expectedOutput: node.spec.expectedOutput } : null,
  }));
  record.executions = executions.map((execution) => ({
    id: execution.id,
    role: execution.role,
    mode: execution.mode,
    stage: execution.stage,
    runState: execution.runState,
    resultId: execution.resultId,
  }));
  record.results = (snap.results || []).map((result) => ({
    resultId: result.id || result.resultId,
    nodeId: result.planNodeId || result.nodeId,
    role: result.role,
    status: result.reviewState || result.status,
    deliveryMode: result.deliveryMode,
    contractId: result.contractId,
    summary: result.summary,
    review: result.review,
    standardResponses: result.standardResponses,
    findingRefs: result.findingRefs,
  }));
  record.completion = snap.completion;
  record.artifacts = (snap.artifacts || []).map((artifact) => ({
    id: artifact.id,
    kind: artifact.kind,
    title: artifact.title,
    versions: (artifact.versions || []).map((version) => ({ id: version.id, version: version.version, digest: version.digest, meta: version.meta })),
  }));
  record.elapsedSeconds = (Date.now() - Date.parse(startedAt)) / 1000;
  await page.locator('.task-item.active .pill').filter({ hasText: '已交付' }).waitFor();
  record.actions.push('live sidebar status reached delivered before reload');
  await page.reload();
  await page.locator('.chat-layout').waitFor();
  await page.locator('.task-item.active .pill').filter({ hasText: '已交付' }).waitFor();
  record.actions.push('reload preserved delivery and sidebar status');
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: '依据与交付', exact: true }).click();
  await page.locator('.deliverables-panel').waitFor();
  await page.screenshot({ path: path.join(out, 'mobile.png'), fullPage: true });
  const widths = await page.evaluate(() => ({ viewport: innerWidth, document: document.documentElement.scrollWidth }));
  assert.ok(widths.document <= widths.viewport + 1, `mobile page overflows: ${JSON.stringify(widths)}`);
  record.mobileWidths = widths;
  record.actions.push('390px delivery UI has no document overflow');
  record.pageErrors = errors;
  record.finishedAt = new Date().toISOString();
  save('case.json', record);
  save('snapshot-final.json', snap);
  await page.screenshot({ path: path.join(out, 'final.png'), fullPage: true });
  assert.deepEqual(errors, []);
  console.log(JSON.stringify({
    ok: true,
    taskId,
    form,
    elapsedSeconds: record.elapsedSeconds,
    completion: record.completion,
    plan: record.plan,
    executions: record.executions,
    deliverables: record.deliverables,
  }, null, 2));
} catch (error) {
  save('failure.json', { error: String(error?.stack || error), record, errors });
  await page.screenshot({ path: path.join(out, 'failure.png'), fullPage: true }).catch(() => {});
  throw error;
} finally {
  await context.close();
  await browser.close();
}
