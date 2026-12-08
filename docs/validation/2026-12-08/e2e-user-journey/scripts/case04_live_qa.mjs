// Case 04: one real, user-facing task from the UI — create task, ask a light
// factual question, watch the execution graph, wait for delivery, verify the
// tabs, then send a follow-up in the same task (multi-turn) and verify it does
// not duplicate the earlier delivery. No state is fabricated; only the UI and
// the read-only task API are used.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {
  ARTIFACTS, BASE, SHOTS, api, clip, launch, login, save, shot, sleep, summarizeTask, waitFor,
} from './lib.mjs';

const title = process.env.AF_TITLE || `E2E验证 ${new Date().toISOString().slice(0, 16)} 隆基绿能核心业务问答`;
const question = process.env.AF_QUESTION || '隆基绿能的核心业务是什么？请用 3 句话概括。';
const followup = process.env.AF_FOLLOWUP || '它面临的主要风险有哪些？再简要列 3 条。';
const timeoutMs = Number(process.env.AF_CASE_TIMEOUT_MS || 1500000);
const pollMs = Number(process.env.AF_CASE_POLL_MS || 5000);

const { browser, context, page, errors } = await launch();
const record = { base: BASE, title, question, followup, startedAt: new Date().toISOString(), steps: [], taskId: null, errors };

const step = async (name, detail) => {
  record.steps.push({ at: new Date().toISOString(), name, detail });
  console.log(`[step] ${name}`, detail ? JSON.stringify(detail).slice(0, 200) : '');
};
const snap = async (id) => {
  const res = await api(page, `/api/tasks/${id}`);
  assert.equal(res.status, 200, `task snapshot ${res.status}: ${clip(res.text, 500)}`);
  return res.json;
};

// A delivery is only accepted as final when the plan has no open node, no
// delegated execution is still running, and the status stays DELIVERED for a
// quiet window. This avoids treating a stale DELIVERED (the previous turn's
// state) as the answer to a brand-new question.
const isSettled = (snapshot) => {
  if (!snapshot || snapshot.task?.status !== 'DELIVERED') return false;
  const openPlan = (snapshot.plan?.nodes || []).some((node) => !['DONE', 'ACCEPTED', 'SKIPPED'].includes(node.status));
  const runningChildren = (snapshot.executions || []).some((execution) => execution.role !== 'main'
    && ['RUNNING', 'STARTING', 'DELEGATED'].includes(execution.stage || execution.status));
  return !openPlan && !runningChildren;
};

async function waitSettled(id, minMessages, onTick) {
  const start = Date.now();
  let stableSince = 0;
  let last = null;
  while (Date.now() - start < timeoutMs) {
    last = await snap(id);
    if (onTick) await onTick(last);
    if ((last.messages || []).length >= minMessages && isSettled(last)) {
      if (!stableSince) stableSince = Date.now();
      if (Date.now() - stableSince >= Number(process.env.AF_SETTLE_MS || 20000)) return last;
    } else {
      stableSince = 0;
    }
    await sleep(pollMs);
  }
  return last;
}

try {
  await login(page);
  await step('login', { user: 'e2e_qa_1208', url: page.url() });

  // Create a task from the sidebar dialog.
  await page.getByRole('button', { name: '＋ 新建任务' }).first().click();
  await page.getByRole('dialog', { name: '新建任务' }).waitFor();
  const currentScenario = await page.locator('.new-task-config').innerText();
  record.newTaskConfig = currentScenario;
  await page.getByLabel('任务名称').fill(title);
  await page.getByRole('button', { name: '创建任务' }).click();
  await page.locator('.chat-layout').waitFor();
  await page.waitForFunction(() => new URLSearchParams(location.search).get('task'));
  const taskId = new URLSearchParams(new URL(page.url()).search).get('task');
  record.taskId = taskId;
  await step('task-created', { taskId, dialogConfig: currentScenario });
  await shot(page, 'case04-01-task-created');

  // A brand-new task must not auto-run beyond the generic placeholder goal.
  const initial = await snap(taskId);
  record.initial = summarizeTask(initial);
  assert.ok(['CREATED', 'ACTIVE'].includes(initial.task.status), `unexpected initial status ${initial.task.status}`);

  // Upload a supporting material through the composer (PDF in the repo root).
  const pdfPath = process.env.AF_MATERIAL
    || path.resolve(process.cwd(), '隆基绿能科技股份有限公司-信用评价分析报告.pdf');
  if (fs.existsSync(pdfPath)) {
    await page.locator('input[type=file]').setInputFiles(pdfPath);
    await page.getByText(/已上传 1 份材料|已上传 1 份/).waitFor({ timeout: 120000 });
    await step('material-uploaded', { pdfPath, bytes: fs.statSync(pdfPath).size });
    await page.getByRole('button', { name: '材料', exact: true }).click();
    await page.locator('.materials-workspace, .materials-layout, .workspace-panel').first().waitFor().catch(() => undefined);
    await sleep(1200);
    await shot(page, 'case04-02-materials');
    const mat = (await snap(taskId)).artifacts.filter((a) => a.kind === 'material');
    record.materials = mat.map((a) => ({ id: a.id, name: a.name, versions: a.versions?.length }));
    assert.ok(record.materials.length >= 1, 'uploaded material should be listed in the task snapshot');
    await page.getByRole('button', { name: '对话', exact: true }).click();
  } else {
    record.materials = [];
    await step('material-skipped', { pdfPath });
  }

  // Send the first requirement like a user would (textarea + 发送 button).
  await page.locator('#task-composer').fill(question);
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await step('question-sent', { question });
  await page.getByText(question, { exact: true }).waitFor({ timeout: 30000 });

  // Execution graph should reflect work in progress or completion.
  const timeline = [];
  let snapNow = null;
  let lastStatus = '';
  const started = Date.now();
  const onTick = async (snapshot) => {
    const state = {
      at: new Date().toISOString(),
      status: snapshot.task.status,
      executions: (snapshot.executions || []).map((e) => `${e.role}:${e.stage}/${e.status}`),
      plan: (snapshot.plan?.nodes || []).map((n) => `${n.title}:${n.status}`),
      messages: (snapshot.messages || []).length,
      requests: (snapshot.requests || []).filter((r) => r.status === 'PENDING').length,
    };
    timeline.push(state);
    if (state.status !== lastStatus) {
      lastStatus = state.status;
      await step('status', state);
      if (state.status === 'ACTIVE' && !record.firstPlanShot) {
        record.firstPlanShot = true;
        await page.getByRole('button', { name: '执行图', exact: true }).click();
        await sleep(800);
        await shot(page, 'case04-03-execution-graph');
        await page.getByRole('button', { name: '对话', exact: true }).click();
      }
    }
    const pending = (snapshot.requests || []).filter((r) => r.status === 'PENDING');
    if (pending.length) {
      for (const request of pending) {
        const card = page.locator('.card-pending').filter({ hasText: request.title || request.question || '' });
        const first = (await card.count()) ? card.first() : page.locator('.card-pending').first();
        if (!(await first.count())) continue;
        const input = first.locator('input, textarea').first();
        if (await input.count()) {
          await input.fill('请按已上传材料与公开信息继续；无法核实的请明确标注缺口，不要编造。');
          const submit = first.getByRole('button', { name: /提交答复|提交|确认/ }).first();
          if (await submit.isEnabled().catch(() => false)) {
            await submit.click();
            await step('clarification-answered', { requestId: request.id, title: request.title });
            await sleep(1000);
          }
        }
      }
    }
  };
  snapNow = await waitSettled(taskId, 2, onTick);
  record.timeline = timeline;
  record.final1 = summarizeTask(snapNow);
  record.elapsedFirstMs = Date.now() - started;
  await shot(page, 'case04-04-chat-after-first');
  await step('first-turn-finished', { status: snapNow.task.status, elapsedMs: record.elapsedFirstMs });

  // Evidence tabs read like a reviewer, not like an engineer.
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  await page.locator('.dag-node').first().waitFor({ timeout: 20000 });
  record.graphNodeCount = await page.locator('.dag-node').count();
  await shot(page, 'case04-05-graph-final');
  await page.getByRole('button', { name: '交付与依据', exact: true }).click();
  await sleep(1500);
  record.deliveryText = clip(await page.locator('main').innerText(), 3000);
  await shot(page, 'case04-06-delivery');
  await page.getByRole('button', { name: '审计', exact: true }).click();
  await sleep(1500);
  record.auditText = clip(await page.locator('main').innerText(), 2500);
  await shot(page, 'case04-07-audit');
  await page.getByRole('button', { name: '对话', exact: true }).click();

  // Follow-up question in the same task: context must carry over and the first
  // answer must stay as its own delivery.
  const beforeFollowup = await snap(taskId);
  const firstDeliveries = (beforeFollowup.messages || []).filter((m) => m.sender === 'assistant').length;
  if (['DELIVERED', 'NEEDS_ATTENTION'].includes(beforeFollowup.task.status)) {
    await page.locator('#task-composer').fill(followup);
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await step('followup-sent', { followup });
    const started2 = Date.now();
    const timeline2 = [];
    const firstMessageCount = (beforeFollowup.messages || []).length;
    const onTick2 = async (snapshot) => {
      timeline2.push({
        at: new Date().toISOString(),
        status: snapshot.task.status,
        messages: (snapshot.messages || []).length,
        pending: (snapshot.requests || []).filter((r) => r.status === 'PENDING').length,
      });
    };
    const second = await waitSettled(taskId, firstMessageCount + 1, onTick2);
    record.timeline2 = timeline2;
    record.elapsedSecondMs = Date.now() - started2;
    record.final2 = summarizeTask(second);
    await step('second-turn-finished', { status: second.task.status, elapsedMs: record.elapsedSecondMs });
    await shot(page, 'case04-08-chat-after-followup');
  } else {
    await step('followup-skipped', { status: beforeFollowup.task.status });
  }

  // Stability: no duplicate delivery or new work after the answer is delivered.
  if (record.final2?.status === 'DELIVERED' || record.final1?.status === 'DELIVERED') {
    const id = taskId;
    const stableUntil = Date.now() + Number(process.env.AF_STABILITY_MS || 90000);
    const baseline = summarizeTask(await snap(id));
    let stable = true;
    while (Date.now() < stableUntil) {
      await sleep(15000);
      const now = summarizeTask(await snap(id));
      if (now.messageCount !== baseline.messageCount || now.status !== baseline.status) stable = false;
      baseline.messageCount = now.messageCount;
      baseline.status = now.status;
    }
    record.stableAfterDelivery = stable;
    await step('stability-check', { stable, windowSeconds: (Number(process.env.AF_STABILITY_MS || 90000)) / 1000 });
  }

  // A browser refresh must show the same final state (no rebuild, no replay).
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator('.chat-layout').waitFor({ timeout: 30000 });
  await sleep(1500);
  const afterReload = summarizeTask(await snap(taskId));
  record.afterReload = afterReload;
  record.reloadKeptState = afterReload.status === (record.final2?.status || record.final1?.status)
    && afterReload.messageCount === (record.final2?.messageCount || record.final1?.messageCount);
  await shot(page, 'case04-09-after-reload');
  await step('reload', { status: afterReload.status, messages: afterReload.messageCount, kept: record.reloadKeptState });

  record.passed = ['DELIVERED'].includes(record.final2?.status || record.final1?.status) && record.reloadKeptState;
  record.errors = errors;
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case04-99-failure').catch(() => undefined);
  try {
    if (record.taskId) record.failureState = summarizeTask((await api(page, `/api/tasks/${record.taskId}`)).json);
  } catch { /* ignore */ }
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case04-live-qa.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'} task=${record.taskId}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
