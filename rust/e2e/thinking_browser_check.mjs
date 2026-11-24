// Run against a built workbench preview. API fixtures keep the check read-only.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  const errors = [];
  page.on('pageerror', err => errors.push(err.message));
  await page.addInitScript(() => {
    window.EventSource = class extends EventTarget {
      constructor() { super(); window.testEvents = this; }
      close() {}
    };
  });
  const task = { id: 'test', title: '信用评价', status: 'RUNNING' };
  const messages = Array.from({ length: 8 }, (_, i) => ({
    id: 'm' + i, role: 'credit-generalist', sender: 'assistant', executionId: 'e',
    ordinal: i, streamState: i === 7 ? 'streaming' : 'complete', revision: 1,
    createdAt: new Date(1700000000000 + i * 1000).toISOString(), content: '', thinking: '核对材料 ' + (i + 1),
  }));
  const snap = { task, messages, scenario: { roles: [] }, access: { permissions: ['operate'] },
    executions: [{ id: 'e', role: messages[0].role, generation: 1, status: 'RUNNING' }],
    requests: [], artifacts: [] };
  await page.route('**/api/**', route => {
    const path = new URL(route.request().url()).pathname;
    const json = path === '/api/tasks/test' ? snap : path === '/api/session' ? { tasks: [task], user: { id: 'u', permissions: [] } }
      : path === '/api/meta' ? { users: [] } : { archives: [] };
    return route.fulfill({ json });
  });
  const base = process.env.AF_BASE_URL ?? 'http://127.0.0.1:4173';
  await page.goto(base + '/?task=test');
  const panel = page.locator('.thinking-panel');
  await panel.getByText('正在思考').waitFor();
  assert.equal(await panel.count(), 1);
  assert.equal(await panel.locator('pre').count(), 0);
  assert.equal(await page.locator('.msg-body').count(), 0);
  await panel.locator('summary').focus();
  await page.keyboard.press('Enter');
  await panel.locator('pre').waitFor();
  assert.equal(await panel.locator('pre').textContent(), messages.map(m => m.thinking).join('\n\n'));

  const reply = '已完成信用评价，请查阅报告。';
  Object.assign(messages[7], { revision: 2, content: reply, streamState: 'complete' });
  await page.evaluate(message => window.testEvents.dispatchEvent(new MessageEvent('message.delta', {
    data: JSON.stringify({ message }),
  })), messages[7]);
  await page.locator('.msg-body').getByText(reply).waitFor();
  assert.equal(await panel.getAttribute('open'), '');
  assert.equal(await panel.getByText('思考过程').count(), 1);
  assert.equal(await page.locator('.msg-body .thinking-panel').count(), 0);

  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 });
    for (const view of ['时序瀑布', '按 Agent 分块']) {
      await page.getByRole('button', { name: view, exact: true }).click();
      await panel.getByText('8 段').waitFor();
      assert.equal(await panel.count(), 1);
      assert.equal(await page.locator('.msg-body').allTextContents().then(x => x.join('')), reply);
      if (view === '按 Agent 分块') await page.getByText('2 条记录').waitFor();
      for (const open of [false, true]) {
        if ((await panel.getAttribute('open') !== null) !== open) await panel.locator('summary').click();
        const aligned = await panel.evaluate(el => {
          const bounds = el.getBoundingClientRect();
          const body = document.querySelector('.msg-body').getBoundingClientRect();
          const column = el.closest('.agent-execution, .chat-stream');
          const style = getComputedStyle(column);
          const available = column.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
          return Math.abs(bounds.left - body.left) <= 1 && Math.abs(bounds.right - body.right) <= 1
            && Math.abs(bounds.width - available) <= 1 && el.scrollWidth <= el.clientWidth + 1
            && bounds.right <= innerWidth;
        });
        assert.ok(aligned, view + ' at ' + width + ', open=' + open);
      }
    }
  }
  await page.reload();
  await panel.getByText('8 段').waitFor();
  assert.equal(await panel.getAttribute('open'), null);
  assert.equal(await page.locator('.msg-body').allTextContents().then(x => x.join('')), reply);
  assert.deepEqual(errors, []);
  console.log('PASS: eight thoughts, streaming reply, keyboard disclosure, replay, both views at desktop and mobile widths');
} finally {
  await browser.close();
}
