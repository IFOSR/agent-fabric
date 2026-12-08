// Case 06: a scenario maintainer opens 设置 → 业务场景, checks the frozen
// knowledge/rules and version history, opens a historical revision and starts
// the "new task with this version" dialog, and validates a fresh draft before
// anything is saved. No revision is applied in this case.
import assert from 'node:assert/strict';
import {
  BASE, api, clip, launch, save, shot, sleep,
} from './lib.mjs';

const record = { base: BASE, startedAt: new Date().toISOString(), checks: [], bugs: [], errors: [] };
const check = (name, passed, detail) => {
  record.checks.push({ at: new Date().toISOString(), name, passed, detail });
  console.log(`${passed ? 'PASS' : 'FAIL'} ${name}`, typeof detail === 'object' ? clip(detail, 400) : detail ?? '');
};

const { browser, context, page, errors } = await launch();
try {
  await api(page, '/api/session/login', { method: 'POST', data: { userId: 'user_manager' } });
  await page.goto(BASE + '/', { waitUntil: 'domcontentloaded' });
  await page.getByRole('button', { name: '设置' }).first().click();
  await page.getByText('业务场景', { exact: true }).first().waitFor({ timeout: 20000 });
  await sleep(1200);
  const settingsText = await page.locator('body').innerText();
  record.settingsText = clip(settingsText, 5000);
  check('设置 → 业务场景展示知识与规则概况', /条款|知识|规则/.test(settingsText), clip(settingsText, 600));
  check('业务场景显示版本固定提示', /已有任务保留原版本|后续更新不会改写/.test(settingsText), clip(settingsText, 300));
  await shot(page, 'case06-01-scenario-overview');

  // Chapters and rules.
  const chapters = await page.locator('.chapter-card, [class*=chapter]').count();
  record.chapterCards = chapters;
  check('按报告章节展示负责角色与验收要求', /客户概要与评价摘要|行业风险与竞争地位|财务健康度/.test(settingsText) && /负责角色|验收要求/.test(settingsText), { chapterCards: chapters });

  // Sources tab.
  await page.getByText('原始资料', { exact: true }).click();
  await sleep(800);
  const sourcesText = await page.locator('body').innerText();
  record.sourcesText = clip(sourcesText, 2500);
  check('原始资料页可查看来源状态与摘要入口', /来源|原始|状态|查看摘要/.test(sourcesText), clip(sourcesText, 500));
  await shot(page, 'case06-02-sources');

  // Version history + diff.
  await page.getByText(/版本历史/).first().click();
  await sleep(1200);
  const versionRows = page.locator('.scenario-version-row');
  const rowCount = await versionRows.count();
  check('版本历史列出已保存版本', rowCount > 0, { rowCount });
  // Prefer a really historical entry (the list is newest-first).
  const targetRow = rowCount > 1 ? versionRows.nth(1) : versionRows.first();
  await targetRow.click();
  await page.locator('.scenario-version-detail').waitFor({ timeout: 15000 });
  await sleep(1200);
  const detailText = await page.locator('.scenario-version-detail').innerText();
  record.versionDetail = clip(detailText, 4000);
  check('选中版本显示业务定义、角色与差异', /业务目标|执行角色|相对上一版本/.test(detailText), clip(detailText, 700));
  await shot(page, 'case06-03-version-detail');

  // "按此版本新建任务" must pre-select that fixed revision, not the current one.
  const useButton = page.getByRole('button', { name: '按此版本新建任务' });
  if (await useButton.isEnabled()) {
    const chosenRevision = await page.locator('.scenario-version-row.is-selected code').innerText();
    await useButton.click();
    await page.getByRole('dialog', { name: '新建任务' }).waitFor();
    const dialogText = await page.getByRole('dialog', { name: '新建任务' }).innerText();
    record.historicalDialog = dialogText;
    const norm = (v) => v.replace(/^rev[_-]/, '').replace(/[_-]/g, '').toLowerCase();
    check('按历史版本新建任务时固定该版本',
      dialogText.includes('指定业务场景') && dialogText.toLowerCase().includes(norm(chosenRevision)),
      { chosenRevision, dialogText: clip(dialogText, 400) });
    await page.getByRole('button', { name: '关闭', exact: true }).click();
  } else {
    check('按历史版本新建任务时固定该版本', false, '按钮不可用：' + await useButton.getAttribute('title'));
  }

  // Draft validation: create a draft from the active revision, validate it,
  // and confirm the active revision did not change.
  const before = (await api(page, '/api/scenario')).json;
  const beforeActive = before?.workspace?.activeRevisionId || before?.revisionId || before?.activeRevisionId;
  const draftRes = await api(page, '/api/scenario/drafts', { method: 'POST', data: {} });
  check('可创建待校验草稿', draftRes.status === 200, { status: draftRes.status, body: clip(draftRes.text, 300) });
  const draftId = draftRes.json?.draft?.id || draftRes.json?.id || draftRes.json?.draftId;
  assert.ok(draftId, `draft id missing: ${clip(draftRes.text, 500)}`);
  const validationRes = await api(page, `/api/scenario/drafts/${draftId}/validate`, { method: 'POST', data: {} });
  const validation = validationRes.json?.validation;
  record.draftValidation = validation;
  check('草稿保存前可通过业务校验', validationRes.status === 200 && validation?.ok !== false,
    { status: validationRes.status, ok: validation?.ok, issues: (validation?.issues || []).slice(0, 3) });
  const after = (await api(page, '/api/scenario')).json;
  const afterActive = after?.workspace?.activeRevisionId || after?.revisionId || after?.activeRevisionId;
  check('仅校验未保存时当前生效版本不变', beforeActive === afterActive, { beforeActive, afterActive });
  save('case06-scenario-api.json', { beforeActive, afterActive, draftId, draftValidation: validation });

  record.errors = errors;
  record.passed = record.checks.every((c) => c.passed);
} catch (error) {
  record.passed = false;
  record.failure = { message: error.message, stack: error.stack };
  await shot(page, 'case06-99-failure').catch(() => undefined);
  console.error(error);
} finally {
  record.finishedAt = new Date().toISOString();
  save('case06-scenario-settings.json', record);
  console.log(`\nRESULT ${record.passed ? 'PASS' : 'FAIL'}`);
  await browser.close();
  process.exit(record.passed ? 0 : 1);
}
