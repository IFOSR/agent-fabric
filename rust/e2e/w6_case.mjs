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
const out = process.env.AF_OUT || 'docs/validation/2026-11-19/w6-full-case/credit-case';
const caseConfig = process.env.AF_W6_CONFIG ? JSON.parse(fs.readFileSync(process.env.AF_W6_CONFIG, 'utf8')) : {};
const expectedAnswers = Array.isArray(caseConfig.expectedAnswers) ? caseConfig.expectedAnswers : [];
const expectedMetric = Number(caseConfig.expectedMetric ?? process.env.AF_EXPECTED_METRIC ?? '');
const expectedMetricText = caseConfig.expectedMetricText || process.env.AF_EXPECTED_METRIC_TEXT || '';
const mark = (name, detail = {}) => record.events.push({ name, at: new Date().toISOString(), ...detail });
const timeoutMs = Number(process.env.AF_CASE_TIMEOUT_MS || 1800000);
const pollMs = Number(process.env.AF_CASE_POLL_MS || 5000);
const resumeTask = process.env.AF_TASK_ID || '';

if (!resumeTask) {
  assert.ok(material, 'AF_MATERIAL is required');
  assert.ok(requirement, 'AF_REQUIREMENT is required');
}
fs.mkdirSync(out, { recursive: true });

const startedAt = new Date().toISOString();
const record = { base, user, title, form, material: material ? path.resolve(material) : null, requirement, startedAt, actions: [], events: [] };
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
const context = await browser.newContext({ viewport: { width: 1440, height: 1000 }, acceptDownloads: true });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('dialog', (dialog) => void dialog.accept());

const snapshot = async (id) => {
  const response = await context.request.get(`${base}/api/tasks/${id}`, { timeout: 180000 });
  assert.equal(response.status(), 200, await response.text());
  return response.json();
};

const save = (name, value) => fs.writeFileSync(path.join(out, name), typeof value === 'string' ? value : JSON.stringify(value, null, 2));

const matchExpected = (request, kind) => {
  const text = `${request?.title || ''} ${request?.question || ''}`;
  return expectedAnswers.find((item) => {
    if (kind && item.kind && item.kind !== kind) return false;
    if (item.requestId && item.requestId !== request?.id) return false;
    if (item.titlePattern && !(new RegExp(item.titlePattern).test(text))) return false;
    return Boolean(item.answer || item.allowAction);
  });
};

const actOnCard = async (request, kind) => {
  const match = matchExpected(request, kind);
  if (!match) {
    save('blocked.json', {
      reason: 'UNMATCHED_BUSINESS_REQUEST',
      request,
      kind,
      allowed: expectedAnswers,
      snapshot: await snapshot(record.taskId || ''),
    });
    throw new Error(`UNMATCHED_BUSINESS_REQUEST: ${kind} ${request?.id || ''} ${request?.title || request?.question || ''}`);
  }
  const exact = request?.id
    ? page.locator(`.card-pending[data-request-id="${request.id}"]`)
    : null;
  const byTitle = page.locator('.card-pending').filter({ hasText: request?.title || request?.question || '' });
  const exactCount = exact ? await exact.count() : 0;
  const titleCount = await byTitle.count();
  const target = exactCount === 1 ? exact : (titleCount === 1 ? byTitle : null);
  const answerValue = match.answer || match.buttonName;
  if (!target) {
    if (request?.id && answerValue) {
      const response = await context.request.post(`${base}/api/tasks/${record.taskId}/requests/${request.id}/answer`, {
        headers: { Origin: base },
        data: { value: answerValue },
      });
      if (response.status() !== 200) {
        save('blocked.json', { reason: 'REQUEST_API_ANSWER_FAILED', request, kind, status: response.status(), body: await response.text(), allowed: expectedAnswers });
        throw new Error(`REQUEST_API_ANSWER_FAILED: ${request.id}`);
      }
      await verifyAnswered(request, kind, 'api');
      mark('answered-request-api', { requestId: request.id, kind, action: match.allowAction || 'submit' });
      record.actions.push(`answered request ${request.id} via exact-ID API (${kind})`);
      return;
    }
    save('blocked.json', { reason: 'REQUEST_CARD_NOT_FOUND', request, kind, exactCount, titleCount, allowed: expectedAnswers });
    throw new Error(`REQUEST_CARD_NOT_FOUND: ${request?.id || ''}`);
  }
  if (match.answer) {
    const input = target.locator('input, textarea').first();
    if (!(await input.count())) throw new Error(`REQUEST_INPUT_NOT_FOUND: ${request?.id || ''}`);
    await input.fill(match.answer);
  }
  const action = match.allowAction || 'submit';
  const buttonPattern = action === 'confirm-scope'
    ? /^(按此范围执行|范围已确认|确认范围|^确认$)/
    : /^(提交答复|提交)$/;
  const button = match.buttonName
    ? target.getByRole('button', { name: match.buttonName, exact: true }).first()
    : target.getByRole('button', { name: buttonPattern }).first();
  if (!(await button.count())) {
    save('blocked.json', { reason: 'REQUEST_ACTION_NOT_FOUND', request, kind, action, allowed: expectedAnswers });
    throw new Error(`REQUEST_ACTION_NOT_FOUND: ${request?.id || ''} ${action}`);
  }
  await button.click();
  await verifyAnswered(request, kind, 'ui');
  mark('answered-request', { requestId: request?.id, kind, action });
  record.actions.push(`${action} request ${request?.id || ''} (${kind})`);
};

const verifyAnswered = async (request, kind, via) => {
  if (!request?.id || !record.taskId) return;
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const current = (await snapshot(record.taskId)).requests?.find((item) => item.id === request.id);
    if (current && current.status !== 'PENDING') {
      mark('answer-verified', { requestId: request.id, kind, via, status: current.status });
      return;
    }
    await page.waitForTimeout(250);
  }
  save('blocked.json', { reason: 'ANSWER_NOT_PERSISTED', request, kind, via });
  throw new Error(`ANSWER_NOT_PERSISTED: ${request.id}`);
};

const answerPending = async (snap, index = 0) => {
  const pending = (snap.requests || []).filter((item) => item.status === 'PENDING');
  if (!pending.length) return false;
  await actOnCard(pending[index], pending[index].kind || 'request');
  return true;
};

const handleCheckpoint = async () => {
  const card = page.locator('.card-checkpoint.card-pending');
  if (!(await card.count())) return false;
  const title = (await card.innerText()).slice(0, 500);
  const match = expectedAnswers.find((item) => item.kind === 'checkpoint' && (!item.titlePattern || new RegExp(item.titlePattern).test(title)));
  // If no checkpoint-specific action is configured, leave the card to the
  // normal request loop, which still requires an exact expected answer.
  if (!match) return false;
  if (match.answer) {
    const input = card.locator('input, textarea').first();
    if (!(await input.count())) throw new Error('CHECKPOINT_INPUT_NOT_FOUND');
    await input.fill(match.answer);
  }
  const action = match.allowAction || 'confirm-scope';
  const buttonPattern = action === 'confirm-scope'
    ? /^(按此范围执行|范围已确认|确认范围|^确认$)/
    : /^(提交答复|提交)$/;
  const button = match.buttonName
    ? card.getByRole('button', { name: match.buttonName, exact: true }).first()
    : card.getByRole('button', { name: buttonPattern }).first();
  if (!(await button.count())) throw new Error(`CHECKPOINT_ACTION_NOT_FOUND: ${action}`);
  await button.click();
  mark('answered-checkpoint', { action });
  record.actions.push(`${action} checkpoint`);
  return true;
};

try {
  await page.goto(base);
  await page.getByLabel('用户名', { exact: true }).fill(user);
  await page.getByLabel('密码', { exact: true }).fill(password);
  await page.getByRole('button', { name: '登录', exact: true }).click();
  await page.locator('.sidebar-logout').waitFor();
  record.actions.push('login via UI'); mark('login');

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
    record.actions.push('created task via UI'); mark('task-created', { taskId });
    await page.locator('.chat-layout').waitFor();

    const upload = page.waitForResponse((item) => item.url().endsWith(`/api/tasks/${taskId}/materials`) && item.request().method() === 'POST');
    await page.locator('.composer input[type=file]').setInputFiles(path.resolve(material));
    const uploadResponse = await upload;
    assert.equal(uploadResponse.status(), 200, await uploadResponse.text());
    record.actions.push(`uploaded material via UI: ${path.basename(material)}`); mark('material-uploaded');
    await page.waitForTimeout(1000);

    // Some scenarios ask for scope before the first message; answer it if present.
    await handleCheckpoint();

    await page.waitForFunction(() => !document.querySelector('.composer textarea')?.disabled);
    await page.locator('.composer textarea').fill(requirement);
    await page.getByRole('button', { name: '发送', exact: true }).click();
    record.actions.push('sent requirement via UI'); mark('requirement-sent');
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
    assert.ok(Number.isFinite(expectedMetric), 'AF_W6_CONFIG.expectedMetric is required for calculation');
    assert.ok(active?.content?.data?.metrics?.some(item => item.value === expectedMetric), 'verified calculation value missing');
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
    record.actions.push('downloaded Markdown and PDF via UI'); mark('downloads-complete');
    const md = fs.readFileSync(path.join(out, 'deliverable.md'), 'utf8');
    assert.ok(md.length > 100, 'document is empty');
    assert.ok(!/\{\{(?:claim|table):/.test(md), 'unresolved content placeholder in downloaded document');
    assert.ok(!md.includes('{"text":'), 'table cell JSON wrapper leaked');
    if (expectedMetricText) assert.ok(md.includes(expectedMetricText), `verified metric text missing: ${expectedMetricText}`);
    if (expectedMetric) assert.ok(md.includes(String(expectedMetric)), `verified metric missing: ${expectedMetric}`);
    if (process.env.AF_EXPECT_FLOW_TEXT) assert.ok(md.includes(process.env.AF_EXPECT_FLOW_TEXT), 'frozen flow content omitted');
    assert.ok(!/1210000000(?:\.0)?\s*\|[^\n]*万元/.test(md), 'yuan input mislabeled as 万元');

    assert.ok(fs.readFileSync(path.join(out, 'deliverable.pdf')).subarray(0, 5).equals(Buffer.from('%PDF-')), 'PDF is not a PDF');

    if (snap.completion?.state !== 'DELIVERED') {
      await page.getByRole('button', { name: '执行图', exact: true }).click();
      const dag = page.locator('.dag-section');
      await dag.getByText(/用户复核交付/).click();
      await page.getByRole('button', { name: '确认交付无误', exact: true }).click();
      await page.getByText(/报告已确认复核/).waitFor();
      record.actions.push('confirmed delivery via UI'); mark('delivery-confirmed');
    } else {
      const response = await context.request.post(`${base}/api/tasks/${taskId}/report/confirm`, {
        headers: { Origin: base }, data: { reportVersionId: snap.completion.artifactVersionId },
      });
      assert.equal(response.status(), 200, await response.text());
      record.actions.push('already confirmed delivery revalidated by idempotent confirmation API'); mark('delivery-confirmed-idempotent');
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
  mark('case-complete', { elapsedSeconds: record.elapsedSeconds, completionState: record.completion?.state });
  save('case.json', record);
  save('timing.json', { startedAt, finishedAt: record.finishedAt, elapsedSeconds: record.elapsedSeconds, events: record.events });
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
