// Existing service; mocked APIs never mutate a real task.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1440, height: 960 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => { window.EventSource = class { close() {} addEventListener() {} }; });
  const node = (id, title, deps = []) => ({ nodeId: id, title, deps, status: 'DONE', executionId: id, assignee: 'financial-analyst' });
  const nodes = [node('a', '敏感性分析'), node('b', '授信方案', ['a']), node('c', '决策闭环', ['b']), node('d', '独立分析')];
  const result = (id, nodeId, refs = []) => ({
    id, planNodeId: nodeId, executionId: nodeId, version: 1, reviewState: 'ACCEPTED',
    dependencyRefs: refs.map(([nodeId, resultId]) => ({ nodeId, resultId, version: 1 })),
  });
  const task = { id: 'dependency-test', title: '依赖复核验证', status: 'ACTIVE' };
  const snap = {
    task, messages: [], scenario: { roles: [] }, access: { permissions: ['operate'] },
    executions: nodes.map(n => ({ id: n.nodeId, planNodeId: n.nodeId, role: n.assignee, stage: 'COMPLETED', owner: 'none', status: 'ACCEPTED', generation: 1, activity: [], toolCalls: 0, findings: 0 })),
    plan: { version: 1, nodes }, requests: [], artifacts: [], findings: [], facts: [], deliverables: [],
    results: [result('a1', 'a'), result('b1', 'b', [['a', 'a1']]), result('c1', 'c', [['b', 'b1']]), result('d1', 'd')],
    usage: { modelCalls: 0, inputTokens: 0, outputTokens: 0, toolCalls: 0, limits: {} },
  };
  await page.route('**/api/**', route => {
    assert.equal(route.request().method(), 'GET');
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ json: path === '/api/tasks/dependency-test' ? snap
      : path === '/api/session' ? { tasks: [task], user: { id: 'u', permissions: [] } }
      : path === '/api/meta' ? { users: [] } : { archives: [] } });
  });
  const refresh = async () => {
    await page.goto((process.env.AF_BASE_URL || 'http://127.0.0.1:8901') + '/?task=dependency-test');
    await page.getByRole('button', { name: '执行图', exact: true }).click();
    await page.locator('.dag-node').first().waitFor();
  };
  const check = async (title, label) => {
    const card = page.locator('.dag-node').filter({ has: page.locator('.dag-title', { hasText: title }) });
    assert.equal(await card.locator('.pill').textContent(), label, title);
    return card;
  };
  nodes[0].status = 'RUNNING';
  snap.executions[0].stage = 'RUNNING';
  await refresh();
  await check('敏感性分析', '执行中');
  await check('授信方案', '待复核');
  const closure = await check('决策闭环', '待复核');
  assert.match(await closure.locator('.dag-review').textContent(), /敏感性分析/);
  await check('独立分析', '已完成');
  assert.equal(await page.getByRole('heading', { name: '执行实例', exact: true }).count(), 0);
  await page.setViewportSize({ width: 390, height: 844 });
  await check('决策闭环', '待复核');
  nodes[0].status = 'DONE';
  snap.executions[0].stage = 'COMPLETED';
  snap.results.push(result('a2', 'a'));
  await refresh();
  await check('敏感性分析', '已完成');
  await check('授信方案', '待复核');
  await check('决策闭环', '待复核');
  snap.results.push(result('b2', 'b', [['a', 'a2']]));
  await refresh();
  await check('授信方案', '已完成');
  await check('决策闭环', '待复核');
  snap.results.push(result('c2', 'c', [['b', 'b2']]));
  await refresh();
  await check('决策闭环', '已完成');
  snap.results.at(-1).currentApplicable = false;
  await refresh();
  await check('决策闭环', '待复核');
  await check('独立分析', '已完成');
  // Server-verified cosmetic equivalence retains historical dependency refs.
  snap.results.at(-1).currentApplicable = true;
  snap.results.push(result('a3', 'a'));
  snap.results.find(r => r.id === 'b2').currentApplicable = true;
  await refresh();
  await check('授信方案', '已完成');
  await check('决策闭环', '已完成');
  snap.executions.push({ id: 'main', role: 'main', stage: 'DELIVERY_BLOCKED', status: 'BLOCKED', owner: 'none', generation: 1, error: '报告生成受阻：同一问题连续重试，成果已保存', activity: [], toolCalls: 0, findings: 0 });
  task.status = 'NEEDS_ATTENTION';
  await refresh();
  await page.getByRole('button', { name: '修复后继续', exact: true }).waitFor();
  assert.equal(await page.getByText('报告生成受阻，已停止重复尝试', { exact: true }).count(), 1);
  assert.equal(await page.getByText('模型调用失败', { exact: true }).count(), 0);
  assert.deepEqual(errors, []);
  console.log('PASS: direct and transitive dependency review, version replacement, staged re-acceptance, applicability and independent branches, desktop/mobile');
} finally {
  await browser.close();
}
