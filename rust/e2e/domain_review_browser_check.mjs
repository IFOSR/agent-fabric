// Runs on the existing service. All API calls are fixtures; no live knowledge is edited.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import fs from 'node:fs';
const { chromium } = createRequire(import.meta.url)(process.env.AF_PLAYWRIGHT_MODULE || 'playwright-core');
const browser = await chromium.launch({ executablePath: process.env.AF_CHROME, headless: true });
const base = process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
const output = process.env.AF_E2E_OUT || '/tmp/af-domain-review-browser';
fs.mkdirSync(output, { recursive: true });
try {
  for (const width of [1440, 390]) {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    const errors = [];
    page.on('pageerror', e => { errors.push(e.message); console.error(e.message); });
    const problem = { code: 'BUSINESS_ISSUE_REQUIRES_CORRECTION', severity: 'error', pointer: '/build/issues/admission', message: '准入原件与参考实现的分级阈值不一致，请统一口径。' };
    const validation = { ok: false, errorCount: 1, warningCount: 0, issues: [problem] };
    const build = { plan: { version: '1', scope: '信用分析', authorization: '业务范围', packageId: 'test', sourceFile: 'build.yaml',
      issues: [{ id: 'admission', message: problem.message, status: 'resolved', sources: ['原件第 3 条', '参考实现第 2 条'], assetRefs: ['K1'], modules: ['risk'], resolution: '此前暂不评分' }] },
      retainedModules: [{ id: 'risk', title: '财务健康度', roles: ['financial-analyst'], outputs: ['calculation'], knowledgeRefs: ['K1'], ruleRefs: ['RULE-CURRENT'], standardRefs: ['STD-CURRENT'], dependsOn: [] }], excludedModules: {}, omittedAssets: [], catalogDigest: 'source', effectiveDigest: 'effective' };
    const knowledge = [{ id: 'K1', title: '准入分级标准', text: '旧口径：75 分；另一来源为 70 分。', sourceRef: '原件第 3 条', kind: 'rule', status: 'pending', authority: 'B', roles: [], chars: 25 }];
    const rules = [{ id: 'RULE-CURRENT', businessMeaning: '流动比率', check: 'formula', expr: 'CA / CL',
      inputs: { CA: { metric: 'current.assets' }, CL: { metric: 'current.liabilities' } }, constraints: ['CL > 0'], status: 'confirmed', effectiveSeverity: 'error' }];
    const rulebook = fs.readFileSync(new URL('../../packages/photovoltaic-credit/knowledge/reference-rulebook.md', import.meta.url), 'utf8');
    const checklist = rulebook.split('\n\n').find(block => block.startsWith('| 原件行号 | 清单要求 |'));
    assert.ok(checklist);
    const options = [{ key: 'excel', title: 'Excel 原件', content: '- ≤70分：禁止准入\n- 71–85分：有条件准入\n- ≥86分：优先准入', source: '原件第 3 条' },
      { key: 'reference', title: '参考实现', content: '- ≤75：不通过\n- 75 < 分数 < 90：有条件\n- ≥90：优先', source: '分级标准' }];
    const draft = { decisionOptions: { admission: options }, draftId: 'draft-test', seq: 1, validation, preview: { draftId: 'draft-test', draftSeq: 1, previewDigest: 'digest-1', applicable: false, validation },
      editable: { buildReport: build, knowledge: [{ ...knowledge[0], text: checklist }], rules: [], delivery: { instructions: '按有效准入标准分析。' } } };
    // Unrelated domain: no hard-coded issue or asset ID can explain this discrepancy.
    build.plan.issues.push({ id:'cold-chain-window', message:'交接温控标准不一致', assetRefs:['QC-1','QC-2'], modules:[], status:'open', sources:['交接手册 §2','仓库收货标准 §4'], resolution:'', findings:[
      {subject:'冷藏交接温度',observation:'交接手册允许 2–8 ℃，仓库只接收 2–6 ℃。',question:'到货为 7 ℃ 时应接收还是退回？',source:'交接手册 §2；仓库收货标准 §4'}] });
    draft.editable.knowledge.push({id:'QC-1',title:'交接手册',text:'交接温度为 2–8 ℃。',sourceRef:'交接手册 §2'}, {id:'QC-2',title:'收货标准',text:'仓库收货温度为 2–6 ℃。',sourceRef:'仓库收货标准 §4'});
    const warning = {severity:'warning',code:'B_RULE_BLOCKING_WITHOUT_CONFIRMATION',pointer:'/rules/RULE-CURRENT',message:'来源未确认，运行时仅作提醒。'};
    draft.validation = { ...validation, issues:[problem,{severity:'error',code:'INVALID',pointer:'/knowledge/1/sourceRef',message:'请核实条款位置。'},warning], errorCount:2, warningCount:1 };
    let submissions = 0;
    let saves = 0;
    let rebuilds = 0;
    await page.route('**/api/**', async route => {
      const path = new URL(route.request().url()).pathname;
      let json = {};
      if (path === '/api/session') json = { user: { id: 'manager', name: '管理员', permissions: ['settings:manage', 'task:create'] }, tasks: [] };
      else if (path === '/api/meta') json = { users: [], scenario: null, model: {}, limits: {} };
      else if (path === '/api/settings') json = { scenarioId: 'test', roles: [], providers: [], profiles: [], availableSkills: [], availableTools: [], disabledRoles: [] };
      else if (path === '/api/scenario') json = { sources: [], revisions: [], workspace: {}, readiness: { model: { state: 'VERIFIED' } } };
      else if (path === '/api/domain') json = { revisionId: 'rev-original', packages: [{ id: 'test-package', version: '1.3.1', digest: 'fixture' }], build, counts: { knowledge: 1, rules: 1, skills: 0, pendingConfirmations: 1 },
        authority: { primaryHosts: [], nonEvidenceHosts: [], primaryDocTypes: [], materialDefault: 'C' }, knowledge, rules, skills: [], sections: [], validation,
        roles: [{ id: 'financial-analyst', name: '财务分析师' }], metrics: { 'current.assets': { description: '流动资产' }, 'current.liabilities': { description: '流动负债' } },
        standards: [{ id: 'STD-CURRENT', title: '流动性核验标准', instruction: '引用同一年度合并报表的流动资产和流动负债。', minPeriods: 1 }] };
      else if (path === '/api/domain/build') { rebuilds++; json = draft.preview; }
      else if (path === '/api/domain/review') json = draft;
      else if (path === '/api/domain/review/draft-test') {
        const body = route.request().postDataJSON();
        assert.equal(body.baseSeq, draft.seq);
        submissions++;
        const decision = body.reviews[0];
        assert.ok(decision.confirmed);
        assert.equal(decision.choice, width === 390 ? 'custom' : 'reference');
        assert.equal(decision.text, width === 390 ? '内部复核采用三档分级。' : undefined);
        assert.deepEqual(body.changes, []);
        draft.seq++;
        const valid = true;
        draft.validation = { ok: true, errorCount: 0, warningCount: 1, issues: [warning] };
        draft.editable.domainIssueReviews = { admission: { choice: decision.choice, note: decision.text || options[1].content, by: 'manager', at: 'now', digest: 'fixture' } };
        draft.preview = { ...draft.preview, draftSeq: draft.seq, previewDigest: `digest-${draft.seq}`, applicable: valid, validation: draft.validation };
        json = draft;
      } else if (path.endsWith('/apply')) {
        assert.ok(draft.validation.ok);
        assert.equal(route.request().postDataJSON().baseSeq, draft.seq);
        saves++; json = { applied: true };
      }
      await route.fulfill({ json });
    });
    await page.goto(base);
    if (width < 700) await page.getByRole('button', { name: '打开任务列表与设置' }).click();
    await page.locator('.sidebar-settings').click();
    const chapters = page.getByRole('region', { name: '章节与规则' });
    await chapters.getByText('财务健康度', { exact: true }).waitFor();
    assert.ok(!(await chapters.innerText()).includes('RULE-CURRENT'));
    assert.ok(!(await page.locator('.domain-readable').innerText()).includes('1.3.1'));
    await chapters.locator('summary').filter({ hasText: '流动比率' }).click();
    await chapters.getByText('流动资产 ÷ 流动负债', { exact: false }).waitFor();
    await chapters.locator('summary').filter({ hasText: '流动性核验标准' }).click();
    await chapters.getByText('引用同一年度合并报表的流动资产和流动负债。', { exact: true }).waitFor();
    await page.getByRole('button', { name: '待确认来源 · 1', exact: true }).click();
    const sources = page.getByRole('region', { name: '待确认来源', exact: true });
    assert.equal(await sources.locator('.domain-source-item').count(), 1);
    assert.ok(await sources.getByRole('button', { name: '确认来源并校验保存' }).isDisabled());
    await page.getByRole('button', { name: '章节与规则', exact: true }).click();
    await chapters.scrollIntoViewIfNeeded();
    assert.ok(await page.locator('.domain-readable').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.screenshot({ path: `${output}/chapters-${width}.png`, fullPage: true });
    await page.locator('.settings-scroll').evaluate(el => { el.scrollTop = 0; });
    await page.screenshot({ path: `${output}/settings-${width}.png`, fullPage: true });
    await page.getByRole('button', { name: width < 700 ? '重新构建并检查' : '检查并修订当前领域知识' }).click();
    const panel = page.getByRole('region', { name: '领域知识修订' });
    const save = panel.getByRole('button', { name: '保存新版本', exact: true });
    const select = panel.getByLabel('选择要处理的问题');
    await select.waitFor();
    assert.equal(rebuilds, width < 700 ? 1 : 0);
    assert.equal(await select.inputValue(),'admission');
    await select.selectOption('cold-chain-window');
    const evidence=panel.getByRole('region',{name:'问题依据'});
    await evidence.getByText('交接手册允许 2–8 ℃，仓库只接收 2–6 ℃。',{exact:true}).waitFor();
    await evidence.getByText(/到货为 7 ℃ 时应接收还是退回/).waitFor();
    assert.equal(await panel.getByText(warning.message,{exact:true}).count(),0);
    assert.equal(await panel.locator('summary').filter({hasText:'其他提示'}).count(),0);
    await panel.getByText('当前值：交接手册 §2',{exact:true}).waitFor();
    await panel.getByRole('button',{name:'打开相关条目'}).click();
    assert.equal(await panel.getByLabel('选择要修改的条目').inputValue(),'knowledge:QC-1');
    await select.selectOption('admission');
    await evidence.getByRole('heading',{name:'准入分级标准'}).waitFor();
    const adopt = panel.getByRole('button', { name: '采用并校验' });
    assert.ok(await adopt.isDisabled());
    assert.equal(await panel.getByRole('radio', { checked: true }).count(),0);
    assert.equal(await panel.getByRole('textbox').count(),0);
    assert.equal(await panel.getByRole('checkbox').count(),0);
    await panel.getByText(/71–85分：有条件准入/).waitFor();
    await panel.getByText(/75 < 分数 < 90：有条件/).waitFor();
    await page.screenshot({ path: `${output}/choice-${width}.png`, fullPage: true });
    await panel.getByRole('radio', {name:/以上都不对/}).check();
    assert.ok(await adopt.isDisabled());
    await panel.getByRole('textbox').fill('内部复核采用三档分级。');
    if (width !== 390) await panel.getByRole('radio',{name:/参考实现/}).check();
    assert.ok(await save.isDisabled());
    await adopt.click();
    await panel.getByText('此口径已在草稿中确认。').waitFor();
    assert.equal(submissions,1);
    assert.ok(await save.isEnabled());
    await select.selectOption('');
    await panel.getByLabel('选择要修改的条目').selectOption('knowledge:K1');
    const preview = panel.getByRole('region',{name:'知识内容',exact:true});
    await preview.getByRole('cell',{name:'行业准入正面清单（光伏允许准入）',exact:true}).waitFor();
    assert.ok(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await save.click();
    await panel.getByText('新领域知识版本已保存并生效。历史版本和旧任务保留。', { exact: true }).waitFor();
    assert.equal(saves, 1);
    assert.deepEqual(errors, []);
    await page.close();
  }
  console.log('PASS: desktop/mobile choices, custom answer, draft validation, save gate and Markdown; all API writes mocked.');
} finally { await browser.close(); }
