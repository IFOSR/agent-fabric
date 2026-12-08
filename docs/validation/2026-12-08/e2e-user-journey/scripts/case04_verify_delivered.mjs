// Case 04 verification: re-open the real two-turn task and verify the final
// delivered state from a user's seat — answers present, tabs meaningful,
// refresh keeps the state, and no duplicate delivery appears while idling.
// The earlier live run's polling mistook the previous turn's DELIVERED status
// for the new turn's completion; this pass reads timestamps to report the real
// per-turn durations instead of trusting the first stable poll.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {
  ARTIFACTS, BASE, api, clip, launch, login, save, shot, sleep, summarizeTask, waitFor,
} from './lib.mjs';

const taskId = process.env.AF_TASK_ID || 'task_8dc379653a38';
const record = { base: BASE, taskId, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 400) : detail ?? '');
};

const { browser, context, page, errors } = await launch();
try {
  await login(page);
  await page.goto(`${BASE}/?task=${taskId}`, { waitUntil: 'domcontentloaded' });
  await page.locator('.chat-layout').waitFor({ timeout: 30000 });
  await sleep(1500);
  await shot(page, 'case04v-01-reopen');

  const snap = (await api(page, `/api/tasks/${taskId}?view=full`)).json;
  record.snapshot = summarizeTask(snap);
  const messages = snap.messages || [];
  const userMessages = messages.filter((m) => m.sender === 'user');
  const assistantText = messages.filter((m) => m.sender === 'assistant' && (m.content || '').trim());
  check('任务保持已交付状态', snap.task.status === 'DELIVERED', { status: snap.task.status });
  check('两轮用户问题都被回答', userMessages.length === 2 && assistantText.length >= 6,
    { userMessages: userMessages.length, assistantMessages: assistantText.length });
  const finalAnswer = assistantText.at(-1)?.content || '';
  check('最终答复是风险清单而非过程说明', /利息|毛利率|现金流|风险/.test(finalAnswer) && finalAnswer.length > 80,
    clip(finalAnswer, 500));
  const firstAnswer = assistantText.find((m) => /核心业务/.test(m.content || '') && m.role === 'main')?.content || '';
  check('第一轮答复保留在对话中', firstAnswer.length > 80, clip(firstAnswer, 300));

  // Real per-turn durations from message timestamps.
  const firstUser = new Date(userMessages[0].createdAt).getTime();
  const secondUser = new Date(userMessages[1].createdAt).getTime();
  const firstMainAnswer = new Date(assistantText.find((m) => m.role === 'main'
    && new Date(m.createdAt).getTime() > firstUser && (m.content || '').length > 80)?.createdAt || 0).getTime();
  const secondMainAnswer = new Date(assistantText.filter((m) => m.role === 'main'
    && new Date(m.createdAt).getTime() > secondUser).at(-1)?.createdAt || 0).getTime();
  record.turnDurations = {
    firstTurnSeconds: Math.round((firstMainAnswer - firstUser) / 1000),
    secondTurnSeconds: Math.round((secondMainAnswer - secondUser) / 1000),
  };
  check('两轮都在可接受时间内交付', record.turnDurations.firstTurnSeconds > 0
    && record.turnDurations.secondTurnSeconds > 0
    && record.turnDurations.firstTurnSeconds < 600 && record.turnDurations.secondTurnSeconds < 600,
    record.turnDurations);

  // Execution graph and delivery/audit tabs.
  await page.getByRole('button', { name: '执行图', exact: true }).click();
  await page.locator('.dag-node').first().waitFor({ timeout: 20000 });
  record.graphNodes = await page.locator('.dag-node').count();
  check('执行图包含两轮的计划节点', record.graphNodes >= 2, { graphNodes: record.graphNodes });
  await shot(page, 'case04v-02-graph');

  await page.getByRole('button', { name: '交付与依据', exact: true }).click();
  await sleep(1800);
  const deliveryText = await page.locator('main').innerText();
  record.deliveryText = clip(deliveryText, 4000);
  check('交付与依据页显示两轮成果', /成果|交付|答复|结论/.test(deliveryText), clip(deliveryText, 500));
  await shot(page, 'case04v-03-delivery');

  await page.getByRole('button', { name: '审计', exact: true }).click();
  await sleep(1500);
  const auditText = await page.locator('main').innerText();
  check('审计页可追溯两轮处理', /审计|记录|验收/.test(auditText), clip(auditText, 500));
  await shot(page, 'case04v-04-audit');
  await page.getByRole('button', { name: '对话', exact: true }).click();

  // Refresh keeps the same delivered state.
  const beforeReload = summarizeTask(await (async () => (await api(page, `/api/tasks/${taskId}`)).json)());
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator('.chat-layout').waitFor({ timeout: 30000 });
  await sleep(2000);
  const afterReload = summarizeTask((await api(page, `/api/tasks/${taskId}`)).json);
  record.reload = { before: { status: beforeReload.status, messages: beforeReload.messageCount }, after: { status: afterReload.status, messages: afterReload.messageCount } };
  check('刷新后状态与消息数量不变', afterReload.status === beforeReload.status
    && afterReload.messageCount === beforeReload.messageCount, record.reload);
  await shot(page, 'case04v-05-reload');

  // Idle stability: no duplicate deliveries or rebuild while the user reads.
  const baseline = afterReload;
  await sleep(Number(process.env.AF_STABILITY_MS || 60000));
  const later = summarizeTask((await api(page, `/api/tasks/${taskId}`)).json);
  record.stability = { baseline: { status: baseline.status, messages: baseline.messageCount }, later: { status: later.status, messages: later.messageCount } };
  check('静置期间不重复交付、不重建执行', later.status === baseline.status && later.messageCount === baseline.messageCount,
    record.stability);

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case04v-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case04-live-qa-verified.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'} task=${taskId}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
