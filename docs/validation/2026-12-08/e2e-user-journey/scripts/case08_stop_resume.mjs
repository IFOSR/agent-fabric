// Case 08: reliability observation + stop/resume.
// Part A records a real run where the same light question took ~30 minutes
// because it was planned as a full report module and retried against claim
// validation. Part B creates a heavier task and exercises the user-visible
// stop, message rejection and resume controls.
import assert from 'node:assert/strict';
import {
  BASE, api, clip, launch, login, save, shot, sleep, summarizeTask,
} from './lib.mjs';

const stuckTaskId = process.env.AF_STUCK_TASK || 'task_2073a14bffdc';
const record = { base: BASE, startedAt: new Date().toISOString(), stuckTaskId, checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 500) : detail ?? '');
};

let snapOf;
const { browser, context, page, errors } = await launch();
snapOf = async (id) => (await api(page, `/api/tasks/${id}?view=full`)).json;

async function stopViaUi() {
  const button = page.getByRole('button', { name: '停止', exact: true });
  await button.waitFor({ timeout: 30000 });
  await button.click();
  await page.locator('.composer').getByText('任务已停止', { exact: false }).waitFor({ timeout: 60000 });
}

try {
  await login(page);

  // ---- Part A: the 30-minute light-question run -------------------------
  await page.goto(`${BASE}/?task=${stuckTaskId}`, { waitUntil: 'domcontentloaded' });
  await page.locator('.chat-layout').waitFor({ timeout: 30000 });
  await sleep(2000);
  const stuck = await snapOf(stuckTaskId);
  const summary = summarizeTask(stuck);
  record.stuckRun = {
    status: summary.status,
    userMessages: summary.userMessages,
    elapsed: summary.userMessages?.length && summary.assistantTail?.length
      ? (new Date(summary.assistantTail.at(-1).createdAt || 0) - new Date(summary.userMessages[0].createdAt)) / 1000
      : null,
    completion: stuck.completion,
    plan: summary.plan,
  };
  const firstUserAt = new Date(stuck.messages.find((m) => m.sender === 'user')?.createdAt || 0).getTime();
  const answers = stuck.messages.filter((m) => m.sender === 'assistant' && (m.content || '').trim());
  const firstAnswerAt = new Date(answers.at(-1)?.createdAt || 0).getTime();
  record.stuckRun.durationSeconds = Math.round((firstAnswerAt - firstUserAt) / 1000);
  const moduleBlockers = (stuck.completion?.blockers || []).filter((b) => b.code === 'MODULE_NOT_PLANNED');
  record.bugs.push({
    id: 'REL-01',
    severity: 'P1',
    title: '轻量事实问题被规划为完整报告模块，反复提交校验失败，约 30 分钟才交付',
    detail: {
      taskId: stuckTaskId,
      durationSeconds: record.stuckRun.durationSeconds,
      deliveryFlow: stuck.completion?.deliveryFlow,
      form: stuck.completion?.form,
      moduleBlockers: moduleBlockers.length,
      sameQuestionEarlier: 'task_8dc379653a38 相同问题 114 秒交付',
      note: '交付为 answer，但仍保留 7 条“构建必需模块尚未规划节点”阻塞项，完成状态与阻塞列表口径不一致。',
    },
  });
  check('记录轻量问题走完整模块流导致的长耗时', record.stuckRun.durationSeconds > 600,
    { durationSeconds: record.stuckRun.durationSeconds, moduleBlockers: moduleBlockers.length });
  check('已交付任务的完成信息仍列出未规划模块阻塞', stuck.task.status === 'DELIVERED' && moduleBlockers.length > 0,
    { status: stuck.task.status, blockers: moduleBlockers.length });
  await page.getByRole('button', { name: '交付与依据', exact: true }).click();
  await sleep(1500);
  await shot(page, 'case08-01-long-run-delivery');

  // ---- Part B: stop / reject / resume -----------------------------------
  await page.getByRole('button', { name: '＋ 新建任务' }).first().click();
  await page.getByLabel('任务名称').fill(`E2E停止继续验证 ${new Date().toISOString().slice(11, 16)}`);
  await page.getByRole('button', { name: '创建任务' }).click();
  await page.locator('.chat-layout').waitFor();
  await page.waitForFunction(() => new URLSearchParams(location.search).get('task'));
  const taskId = new URLSearchParams(new URL(page.url()).search).get('task');
  record.taskId = taskId;
  const requirement = process.env.AF_STOP_REQUIREMENT
    || '请生成隆基绿能2025年信用评价报告，需包含财务分析与风险分析，并给出授信建议。';
  await page.locator('#task-composer').fill(requirement);
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await page.getByText(requirement, { exact: true }).waitFor({ timeout: 30000 });
  await page.waitForFunction(async (id) => {
    const response = await fetch(`/api/tasks/${id}?view=summary`);
    const data = await response.json();
    return data.task?.status === 'ACTIVE' && (data.plan?.nodes || []).length > 0;
  }, taskId, { timeout: 90000 }).catch(() => undefined);
  const running = await snapOf(taskId);
  record.running = summarizeTask(running);
  check('重任务开始执行并生成计划', running.task.status === 'ACTIVE'
    && ((running.plan?.nodes || []).length > 0 || (running.executions || []).length > 0),
    { status: running.task.status, plan: (running.plan?.nodes || []).map((n) => n.status) });

  await stopViaUi();
  const stopped = await snapOf(taskId);
  check('用户点击停止后任务为已停止', stopped.task.status === 'STOPPED', { status: stopped.task.status });
  await shot(page, 'case08-02-stopped');
  await sleep(15000);
  const afterStop = await snapOf(taskId);
  check('停止后静置不产生新消息', (afterStop.messages || []).length === (stopped.messages || []).length,
    { before: (stopped.messages || []).length, after: (afterStop.messages || []).length });
  const rejected = await api(page, `/api/tasks/${taskId}/messages`, {
    method: 'POST',
    data: { content: '停止后不应被接受的消息' },
  });
  check('已停止任务拒绝新消息', rejected.status === 409, { status: rejected.status, body: clip(rejected.text, 200) });

  await page.getByRole('button', { name: '继续任务', exact: true }).first().click();
  const resumed = await page.waitForFunction(async (id) => {
    const response = await fetch(`/api/tasks/${id}?view=summary`);
    const data = await response.json();
    return data.task?.status === 'ACTIVE';
  }, taskId, { timeout: 60000 }).then(() => true).catch(() => false);
  check('从界面继续任务恢复为处理中', resumed, { resumed });
  const resumedSnap = await snapOf(taskId);
  record.resume = summarizeTask(resumedSnap);
  await shot(page, 'case08-03-resumed');
  await sleep(30000);
  const progressed = await snapOf(taskId);
  check('继续后有新的执行进展', (progressed.messages || []).length > (resumedSnap.messages || []).length
    || progressed.task.status !== resumedSnap.task.status,
    { messagesBefore: (resumedSnap.messages || []).length, messagesAfter: (progressed.messages || []).length, status: progressed.task.status });

  await stopViaUi();
  const finalState = await snapOf(taskId);
  record.finalState = summarizeTask(finalState);
  check('再次停止后稳定在已停止状态', finalState.task.status === 'STOPPED', { status: finalState.task.status });
  await shot(page, 'case08-04-final-stopped');

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed || c.detail?.recordedAsBug);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case08-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case08-reliability.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'} task=${record.taskId || 'none'}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
