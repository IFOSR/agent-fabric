#!/usr/bin/env node
/**
 * Deterministic "recorded agent" that speaks the same Pi RPC JSONL protocol as
 * `pi --mode rpc`. It exercises the real AF control plane (policy, audit,
 * context, review, approval, archival) without requiring model credentials.
 *
 * It is a test double for the *process boundary*, not a bypass: every action
 * goes through AF's internal tool API with an execution credential.
 */
import process from 'node:process';
import fs from 'node:fs';
import path from 'node:path';

const INTERNAL = process.env.AF_INTERNAL_URL ?? 'http://127.0.0.1:8788/internal';
const TOKEN = process.env.AF_EXECUTION_TOKEN ?? '';
const ROLE = process.env.AF_ROLE ?? 'main';
const SESSION_DIR = process.env.AF_SESSION_DIR ?? process.cwd();
const TASK_ID = process.env.AF_TASK_ID ?? '';
const EXECUTION_ID = process.env.AF_EXECUTION_ID ?? '';
const STATE_PATH = path.join(SESSION_DIR, 'fake-pi-state.json');

let seq = 0;
let busy = false;
let aborting = false;
const promptQueue = [];
const steerQueue = [];
const dialogs = new Map();

/* ------------------------------------------------------------------ *
 * RPC plumbing
 * ------------------------------------------------------------------ */

function emit(record) {
  process.stdout.write(`${JSON.stringify(record)}\n`);
}

function nextId(prefix) {
  seq += 1;
  return `${prefix}_${Date.now().toString(36)}_${seq}`;
}

function respond(id, command, data = {}) {
  emit({ type: 'response', id, command, success: true, data });
}

function loadState() {
  try {
    return JSON.parse(fs.readFileSync(STATE_PATH, 'utf8'));
  } catch {
    return { phase: 'new', children: {}, accepted: {}, results: {}, unresolved: {}, comparison: false };
  }
}

function saveState(state) {
  try {
    fs.mkdirSync(SESSION_DIR, { recursive: true });
    fs.writeFileSync(STATE_PATH, JSON.stringify(state, null, 2));
  } catch {
    /* state is a convenience; AF database remains authoritative */
  }
}

async function postJson(url, body) {
  const res = await fetch(url, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-af-execution-token': TOKEN,
    },
    body: JSON.stringify(body),
  });
  const text = await res.text();
  let json;
  try {
    json = text ? JSON.parse(text) : {};
  } catch {
    json = { ok: false, message: text };
  }
  return { status: res.status, json };
}

async function callTool(toolName, args = {}) {
  const toolCallId = nextId('simcall');
  emit({ type: 'tool_execution_start', toolCallId, toolName, args });
  const { status, json } = await postJson(`${INTERNAL}/tools/${toolName}`, {
    toolCallId,
    commandId: nextId('cmd'),
    args,
  });
  const ok = status < 400 && json.ok !== false;
  emit({ type: 'tool_execution_end', toolCallId, toolName, isError: !ok });
  if (!ok) {
    const err = new Error(`${toolName} failed: ${json.code ?? status} ${json.message ?? ''}`);
    err.code = json.code;
    err.details = json.details;
    throw err;
  }
  return json.result;
}

async function ackDialog(requestId, toolCallId) {
  const { status, json } = await postJson(`${INTERNAL}/dialogs/${requestId}/ack`, { toolCallId });
  if (status >= 400 || json.ok === false) throw new Error(`ack failed: ${json.message ?? status}`);
  return json;
}

function openDialog(method, title, fields) {
  return new Promise((resolve) => {
    const id = nextId('dlg');
    dialogs.set(id, resolve);
    emit({ type: 'extension_ui_request', id, method, title, ...fields });
  });
}

async function askUser(args) {
  const request = await callTool('af_ask_user', args);
  const response = await openDialog(
    request.method,
    `[af:${request.requestId}] ${request.title}`,
    request.method === 'select'
      ? { options: request.options, message: request.body }
      : { placeholder: request.body },
  );
  if (response.cancelled) throw new Error('用户取消了问题（任务可能已停止）');
  await ackDialog(request.requestId);
  return { requestId: request.requestId, value: String(response.value ?? '') };
}

async function requestArchive(args) {
  const request = await callTool('af_archive_report', args);
  const response = await openDialog('confirm', `[af:${request.requestId}] ${request.title}`, { message: request.body });
  if (response.cancelled) return { state: 'REJECTED', reason: 'cancelled' };
  await ackDialog(request.requestId);
  if (!response.confirmed) return { state: 'REJECTED', reason: 'rejected' };
  const { status, json } = await postJson(`${INTERNAL}/tools/af_archive_report/commit`, {
    actionId: request.actionId,
    requestId: request.requestId,
    toolCallId: nextId('commit'),
  });
  if (status >= 400 || json.ok === false) throw new Error(`archive commit failed: ${json.message ?? status}`);
  return json.result;
}

/* ------------------------------------------------------------------ *
 * Material helpers
 * ------------------------------------------------------------------ */

async function listMaterials() {
  const res = await callTool('af_material_list', {});
  return res.materials ?? [];
}

function findMaterial(materials, pattern) {
  const found = materials.find((m) => pattern.test(m.name));
  if (!found) throw new Error(`material not found: ${pattern}`);
  return found;
}

async function readMaterial(materials, pattern) {
  const material = findMaterial(materials, pattern);
  const res = await callTool('af_material_read', { materialVersionId: material.materialVersionId });
  return { ...res, material };
}

async function parseTable(materials, pattern) {
  const material = findMaterial(materials, pattern);
  const res = await callTool('af_table_parse', { materialVersionId: material.materialVersionId });
  return { ...res, material };
}

function evidenceFor(textResult, needles) {
  const list = textResult.evidence ?? [];
  if (list.length === 0) throw new Error('material produced no evidence chunks');
  for (const needle of needles) {
    const hit = list.find((ev) => ev.quote.includes(needle));
    if (hit) return hit.evidenceId;
  }
  return list[list.length - 1].evidenceId;
}

function tableValue(parsed, label) {
  const row = parsed.rows.find((r) => String(r.values[0] ?? '').trim() === label);
  if (!row) throw new Error(`table row not found: ${label}`);
  const value = Number(String(row.values[1] ?? '').replace(/,/g, '').trim());
  if (!Number.isFinite(value)) throw new Error(`invalid number for ${label}: ${row.values[1]}`);
  return { value, evidenceId: row.evidenceId, row };
}

function fmt(n) {
  return Number(n).toLocaleString('en-US');
}

function pct(numerator, denominator) {
  return ((numerator / denominator) * 100).toFixed(1);
}

/* ------------------------------------------------------------------ *
 * Role: financial
 * ------------------------------------------------------------------ */

async function runFinancial(say) {
  const state = loadState();
  await callTool('af_progress', { label: '读取财务材料', percent: 10 });
  const materials = await listMaterials();
  const audit2024 = await parseTable(materials, /2024.*审计报告/);
  const audit2023 = await parseTable(materials, /2023.*审计报告/);
  const ops = await readMaterial(materials, /经营情况说明/);
  const context = await callTool('af_context_read', {});

  const revenue2024 = tableValue(audit2024, '营业收入');
  const revenue2023 = tableValue(audit2023, '营业收入');
  const netProfit = tableValue(audit2024, '净利润');
  const assets = tableValue(audit2024, '资产总额');
  const liabilities = tableValue(audit2024, '负债总额');
  const currentAssets = tableValue(audit2024, '流动资产');
  const currentLiabilities = tableValue(audit2024, '流动负债');
  await callTool('af_progress', { label: '核对报表与经营说明口径', percent: 40 });

  const opsRevenueMatch = /营业收入\s*([\d,]+)\s*万元/.exec(ops.text);
  const opsRevenue = opsRevenueMatch ? Number(opsRevenueMatch[1].replace(/,/g, '')) : null;
  const conflict = opsRevenue !== null && opsRevenue !== revenue2024.value;

  let chosenRevenue = revenue2024.value;
  let chosenBasis = '审计报告';
  if (conflict) {
    const answer = await askUser({
      title: '营业收入口径确认',
      question: `2024年营业收入存在两个口径：审计报告 ${fmt(revenue2024.value)} 万元，经营情况说明 ${fmt(opsRevenue)} 万元。请确认本次报告采用哪一个？`,
      options: [
        `采用审计报告（${fmt(revenue2024.value)}万元）`,
        `采用经营情况说明（${fmt(opsRevenue)}万元）`,
      ],
      factKey: 'revenue_2024_basis',
    });
    if (answer.value.includes('审计') || answer.value.includes(fmt(revenue2024.value))) {
      chosenBasis = '审计报告';
      chosenRevenue = revenue2024.value;
    } else {
      chosenBasis = '经营情况说明';
      chosenRevenue = opsRevenue;
    }
    await callTool('af_progress', { label: `已确认营业收入口径：${chosenBasis}`, percent: 60 });
  }

  const comparison = steerQueue.some((msg) => /去年同期|2023|同比/.test(msg)) || state.comparison === true;
  state.comparison = comparison;
  saveState(state);

  const growth = pct(chosenRevenue - revenue2023.value, revenue2023.value);
  const debtRatio = pct(liabilities.value, assets.value);
  const currentRatio = (currentAssets.value / currentLiabilities.value).toFixed(2);

  const findings = [
    {
      key: 'fin-revenue',
      title: '营业收入与同比',
      statement: `2024年营业收入${fmt(chosenRevenue)}万元（${chosenBasis}口径）${
        comparison ? `，2023年营业收入${fmt(revenue2023.value)}万元，同比增长约${growth}%` : ''
      }。`,
      evidenceRefs: comparison ? [revenue2024.evidenceId, revenue2023.evidenceId] : [revenue2024.evidenceId],
      confidence: 'high',
    },
    {
      key: 'fin-solvency',
      title: '盈利与偿债指标',
      statement: `2024年净利润${fmt(netProfit.value)}万元，资产总额${fmt(assets.value)}万元，负债总额${fmt(liabilities.value)}万元，资产负债率${debtRatio}%，流动比率${currentRatio}。`,
      evidenceRefs: [netProfit.evidenceId, assets.evidenceId, liabilities.evidenceId, currentAssets.evidenceId, currentLiabilities.evidenceId],
      confidence: 'high',
    },
  ];
  if (conflict) {
    findings.push({
      key: 'fin-conflict',
      title: '营业收入口径冲突',
      statement: `经营情况说明披露营业收入${fmt(opsRevenue)}万元，审计报告为${fmt(revenue2024.value)}万元，两者相差${fmt(Math.abs(opsRevenue - revenue2024.value))}万元；经用户确认采用${chosenBasis}口径。`,
      evidenceRefs: [evidenceFor(ops, ['营业收入']), revenue2024.evidenceId],
      confidence: 'high',
    });
  }

  await callTool('af_progress', { label: '整理结论与来源', percent: 90 });
  let decision = await callTool('af_submit_result', {
    summary: `财务数据核验完成：营业收入${fmt(chosenRevenue)}万元（${chosenBasis}），资产负债率${debtRatio}%，流动比率${currentRatio}${conflict ? '；已按用户确认口径处理营业收入冲突' : ''}。`,
    findings,
    unresolved: [],
  });
  if (decision.status === 'SUBMITTED') {
    say(
      `财务核验完成并提交（${chosenBasis}口径）：2024年营业收入 ${fmt(chosenRevenue)} 万元，2023年 ${fmt(revenue2023.value)} 万元；` +
        `资产负债率 ${debtRatio}%，流动比率 ${currentRatio}。共 ${findings.length} 条带来源的结论，等待主 Agent 验收。`,
    );
    return;
  }
  if (decision.decision === 'rework') {
    say(`主 Agent 要求返工：${decision.feedback ?? '请补充说明'}`);
    await callTool('af_submit_result', {
      summary: `已根据返工意见补充：${decision.feedback ?? ''}；关键数字与来源保持不变。`,
      findings,
      unresolved: [],
    });
  }
  say(`财务核验结果已提交（${chosenBasis}口径），等待主 Agent 验收。`);
  if (conflict) say(`口径处理：经营说明 ${fmt(opsRevenue)} 万元与审计报告 ${fmt(revenue2024.value)} 万元不一致，已按用户确认采用${chosenBasis}。`);
}

/* ------------------------------------------------------------------ *
 * Role: business-risk
 * ------------------------------------------------------------------ */

async function runBusinessRisk(say) {
  await callTool('af_progress', { label: '读取企业资料与经营说明', percent: 20 });
  const materials = await listMaterials();
  const basic = await readMaterial(materials, /企业基本资料/);
  const ops = await readMaterial(materials, /经营情况说明/);
  await callTool('af_progress', { label: '整理经营与风险事项', percent: 60 });

  const concentrationEvidence = evidenceFor(ops, ['前五大客户']);
  const guaranteeEvidence = evidenceFor(basic, ['担保', '尚未提供', '材料清单']);

  const findings = [
    {
      key: 'risk-concentration',
      title: '客户集中度',
      statement: '前五大客户销售占比约68%，其中第一大客户占比31%；前三大供应商采购占比约45%，客户与供应商集中度较高。',
      evidenceRefs: [concentrationEvidence],
      confidence: 'medium',
    },
    {
      key: 'risk-guarantee',
      title: '担保与第二还款来源',
      statement: '本次材料未包含担保及抵押合同、抵押物权证，第二还款来源无法核实。',
      evidenceRefs: [guaranteeEvidence],
      confidence: 'high',
    },
  ];
  const unresolved = [
    '未提供担保及抵押合同与权证，第二还款来源无法核实',
    '未提供2022年度审计报告，无法进行三年趋势分析',
    '未提供最新企业征信报告与主要客户购销合同',
  ];
  await callTool('af_progress', { label: '提交风险清单', percent: 90 });
  let decision = await callTool('af_submit_result', {
    summary: '经营与风险材料整理完成：客户与供应商集中度较高，担保材料缺失，第二还款来源无法核实。',
    findings,
    unresolved,
  });
  if (decision.status === 'SUBMITTED') {
    say(
      `经营与风险整理完成并提交：前五大客户占比约68%、第一大客户31%，集中度较高；` +
        `材料未包含担保与抵押文件，第二还款来源无法核实；另有 3 项材料缺失已列出。等待主 Agent 验收。`,
    );
    return;
  }
  if (decision.decision === 'rework') {
    say(`主 Agent 要求返工：${decision.feedback ?? '请补充说明'}`);
    await callTool('af_submit_result', {
      summary: `已按返工意见补充说明：${decision.feedback ?? ''}；风险结论与缺失材料清单保持不变。`,
      findings,
      unresolved,
    });
  }
  say('经营与风险结果已提交，等待主 Agent 验收。');
}

/* ------------------------------------------------------------------ *
 * Role: main
 * ------------------------------------------------------------------ */

async function runMain(say) {
  return handleMainPrompt(currentPrompt, say);
}

let currentPrompt = '';

async function handleMainPrompt(prompt, say) {
  const state = loadState();

  if (prompt.includes('【AF 子执行结果待验收】')) {
    await handleChildResult(prompt, say, state);
    return;
  }
  if (prompt.includes('【AF 共享事实更新】')) {
    const fact = prompt.split('\n').filter((line) => line.startsWith('- ')).join('；');
    say(`已接收共享事实更新：${fact || '（无明细）'}。后续分析与报告将按该口径执行。`);
    return;
  }
  if (prompt.includes('【AF 异常通知】')) {
    say(`已收到异常通知，我会评估是否重新委派。\n${prompt.slice(0, 400)}`);
    return;
  }
  if (/依据|来源|追溯/.test(prompt) && state.phase !== 'new') {
    const ctx = await callTool('af_context_read', {});
    const riskFindings = (ctx.findings ?? []).filter((f) => /risk|风险/.test(f.key) || /风险/.test(f.title));
    if (riskFindings.length === 0) {
      say('当前没有已确认的风险结论。');
      return;
    }
    for (const finding of riskFindings) {
      const evidence = (finding.evidence ?? [])
        .map((ev) => `${ev.materialName} ${JSON.stringify(ev.locator)}：“${ev.quote.slice(0, 80)}…”`)
        .join('；');
      say(`【${finding.title}】${finding.statement}\n来源：${evidence || '（见证据附录）'}`);
    }
    return;
  }
  if (/去年同期|同比/.test(prompt) && state.phase === 'delegated') {
    const financialId = state.children.financial;
    if (financialId) {
      try {
        const res = await callTool('af_update_assignment', {
          executionId: financialId,
          goal: '在财务分析中增加 2023 年同期数据与同比分析',
          note: '用户要求增加去年同期对比，请补充 2023 年营业收入与同比增长。',
        });
        state.comparison = true;
        saveState(state);
        say(`已把“增加去年同期对比”的要求转给财务子 Agent（requirementVersion ${res.requirementVersion}），财务结果会包含 2023 年数据；报告也会体现同比。`);
        return;
      } catch (err) {
        say(`财务子执行当前状态无法接收补充要求（${err.message}），我会在报告中自行补充 2023 年同期对比。`);
        state.comparison = true;
        saveState(state);
        return;
      }
    }
  }

  if (state.phase === 'new') {
    await startPlan(prompt, say, state);
    return;
  }
  say('我会继续处理当前任务，可随时向我追问进度或结论依据。');
}

async function startPlan(prompt, say, state) {
  const materials = await listMaterials();
  const materialNames = materials.map((m) => m.name).join('、');
  const plan = await callTool('af_plan', {
    nodes: [
      { nodeId: 'check-materials', title: '确认材料清单与报告范围', assignee: 'main', deps: [] },
      { nodeId: 'financial', title: '提取并核验财务数据', assignee: 'financial', deps: ['check-materials'] },
      { nodeId: 'business-risk', title: '整理经营情况与风险事项', assignee: 'business-risk', deps: ['check-materials'] },
      { nodeId: 'report', title: '汇总结论并生成报告初稿', assignee: 'main', deps: ['financial', 'business-risk'] },
      { nodeId: 'review', title: '用户复核与确认归档', assignee: 'user', deps: ['report'] },
    ],
  });
  await callTool('af_plan_update', { updates: [{ nodeId: 'check-materials', status: 'DONE' }] });
  const financial = await callTool('af_delegate', {
    role: 'financial',
    nodeId: 'financial',
    goal: '提取 2023/2024 年度财务报表数据，核对口径，计算偿债指标，并说明关键数字来源。',
    acceptance: ['关键数字有材料定位', '说明口径冲突与处理方式', '计算指标写明公式'],
    expectedOutput: '结构化财务结论与 evidenceRefs',
  });
  const business = await callTool('af_delegate', {
    role: 'business-risk',
    nodeId: 'business-risk',
    goal: '整理企业经营情况、客户与供应商集中度、担保与诉讼等风险事项，明确缺失材料。',
    acceptance: ['风险结论有材料原文依据', '缺失材料列入 unresolved'],
    expectedOutput: '风险清单与缺失材料清单',
  });
  state.children = { financial: financial.executionId, business: business.executionId };
  state.phase = 'delegated';
  saveState(state);
  say(
    `已确认报告范围并生成任务图（planVersion ${plan.version}）。材料：${materialNames}。\n` +
      `已并行委派：财务数据核验（${financial.executionId}）、经营与风险整理（${business.executionId}）。` +
      `两个子 Agent 在后台执行，期间您可以继续追问或补充要求。`,
  );
}

async function handleChildResult(prompt, say, state) {
  const resultId = /resultId: (\S+)/.exec(prompt)?.[1];
  const executionId = /executionId: (\S+)/.exec(prompt)?.[1];
  const unresolved = prompt
    .split('\n')
    .filter((line) => line.startsWith('未解决:'))
    .map((line) => line.slice('未解决:'.length).trim())[0];
  if (!resultId || !executionId) {
    say('收到子结果通知，但缺少必要标识，无法验收。');
    return;
  }
  const role = Object.entries(state.children).find(([, id]) => id === executionId)?.[0] ?? 'unknown';
  try {
    await callTool('af_review_result', { resultId, decision: 'accept' });
  } catch (err) {
    if (err.code === 'VERSION_CONFLICT') {
      await callTool('af_review_result', { resultId, decision: 'accept', allowPreviousRequirement: true });
    } else if (err.code === 'STATE_CONFLICT' && /STALE|REWORK/.test(err.message)) {
      say(`子结果 ${resultId} 已被标记为需要复核，我会要求重新提交。`);
      return;
    } else {
      throw err;
    }
  }
  state.accepted[role] = resultId;
  if (unresolved) state.unresolved[role] = unresolved.split('；').filter(Boolean);
  saveState(state);
  say(`已验收 ${role} 子结果（${resultId}），来源与缺失项检查通过。`);

  if (state.accepted.financial && state.accepted.business && state.phase !== 'reported') {
    await generateReport(say, state);
  }
}

async function generateReport(say, state) {
  const ctx = await callTool('af_context_read', {});
  const materials = await listMaterials();
  const basic = await readMaterial(materials, /企业基本资料/);
  const ops = await readMaterial(materials, /经营情况说明/);
  const audit2024 = await parseTable(materials, /2024.*审计报告/);
  const audit2023 = await parseTable(materials, /2023.*审计报告/);

  const revenue2024 = tableValue(audit2024, '营业收入');
  const revenue2023 = tableValue(audit2023, '营业收入');
  const netProfit = tableValue(audit2024, '净利润');
  const assets = tableValue(audit2024, '资产总额');
  const liabilities = tableValue(audit2024, '负债总额');
  const currentAssets = tableValue(audit2024, '流动资产');
  const currentLiabilities = tableValue(audit2024, '流动负债');
  const opsRevenueMatch = /营业收入\s*([\d,]+)\s*万元/.exec(ops.text);
  const opsRevenue = opsRevenueMatch ? Number(opsRevenueMatch[1].replace(/,/g, '')) : revenue2024.value;

  // Confirmed business fact decides which revenue basis the report uses.
  const fact = (ctx.facts ?? []).find((f) => f.key === 'revenue_2024_basis');
  const useAudit = !fact || /审计|13,950|13950/.test(fact.value);
  const chosenRevenue = useAudit ? revenue2024.value : opsRevenue;
  const chosenBasis = useAudit ? '审计报告' : '经营情况说明';
  const growth = pct(chosenRevenue - revenue2023.value, revenue2023.value);
  const debtRatio = pct(liabilities.value, assets.value);
  const currentRatio = (currentAssets.value / currentLiabilities.value).toFixed(2);

  const findingByKey = new Map((ctx.findings ?? []).map((f) => [f.key, f]));

  const commitFinding = async (key, title, statement, evidenceRefs) => {
    const existing = findingByKey.get(key);
    if (existing) return existing;
    const res = await callTool('af_finding_commit', { key, title, statement, evidenceRefs, confidence: 'high' });
    return { findingId: res.findingId ?? res.id, key, title, statement, evidenceRefs };
  };

  const company = await commitFinding(
    'main-company',
    '企业概况',
    '江海精工制造有限公司成立于2008年3月18日，注册资本5,000万元，员工620人，主营业务为精密机械零部件与工业自动化模组。',
    [evidenceFor(basic, ['注册资本']), evidenceFor(basic, ['员工人数', '主营业务'])],
  );
  const business = await commitFinding(
    'main-business',
    '经营与客户结构',
    '2024年前五大客户销售占比约68%，第一大客户占比31%；前三大供应商采购占比约45%，存在一定的客户与供应商集中风险。',
    [evidenceFor(ops, ['前五大客户'])],
  );
  const trend = await commitFinding(
    'main-trend',
    '营业收入与同比',
    `2024年营业收入${fmt(chosenRevenue)}万元（${chosenBasis}口径），2023年营业收入${fmt(revenue2023.value)}万元，营业收入同比增长约${growth}%。`,
    [revenue2024.evidenceId, revenue2023.evidenceId],
  );
  const solvency = await commitFinding(
    'main-solvency',
    '盈利与偿债能力',
    `2024年净利润${fmt(netProfit.value)}万元，资产总额${fmt(assets.value)}万元，负债总额${fmt(liabilities.value)}万元，资产负债率${debtRatio}%，流动比率${currentRatio}。`,
    [netProfit.evidenceId, assets.evidenceId, liabilities.evidenceId, currentAssets.evidenceId, currentLiabilities.evidenceId],
  );
  const conflict = await commitFinding(
    'main-conflict',
    '营业收入口径说明',
    `经营情况说明披露营业收入${fmt(opsRevenue)}万元，审计报告为${fmt(revenue2024.value)}万元，两者相差${fmt(Math.abs(opsRevenue - revenue2024.value))}万元；经用户确认采用${chosenBasis}口径。`,
    [evidenceFor(ops, ['营业收入']), revenue2024.evidenceId],
  );

  const childFinRevenue = findingByKey.get('fin-revenue');
  const childFinSolvency = findingByKey.get('fin-solvency');
  const childFinConflict = findingByKey.get('fin-conflict');
  const riskConcentration = findingByKey.get('risk-concentration');
  const riskGuarantee = findingByKey.get('risk-guarantee');

  const missingItems = [
    ...(state.unresolved.business ?? []),
    ...((ctx.results ?? []).flatMap((r) => r.unresolved ?? [])),
  ].filter((item, idx, arr) => item && arr.indexOf(item) === idx);
  const missingBody =
    missingItems.length > 0
      ? missingItems.map((item) => `- ${item}`).join('\n')
      : '- 暂无缺失材料\n- 报告结论需人工复核后归档';

  const sections = [
    { key: 'company', title: '企业概况', body: company.statement, findingIds: [company.findingId] },
    {
      key: 'business',
      title: '经营情况',
      body: [business.statement, riskConcentration?.statement].filter(Boolean).join('\n\n'),
      findingIds: [business.findingId, riskConcentration?.findingId].filter(Boolean),
    },
    {
      key: 'financial',
      title: '财务分析',
      body: [trend.statement, solvency.statement, conflict.statement, childFinRevenue?.statement, childFinSolvency?.statement, childFinConflict?.statement]
        .filter(Boolean)
        .join('\n\n'),
      findingIds: [trend.findingId, solvency.findingId, conflict.findingId, childFinRevenue?.findingId, childFinSolvency?.findingId, childFinConflict?.findingId].filter(Boolean),
    },
    {
      key: 'risks',
      title: '风险事项',
      body: [riskConcentration?.statement, riskGuarantee?.statement].filter(Boolean).join('\n\n'),
      findingIds: [riskConcentration?.findingId, riskGuarantee?.findingId].filter(Boolean),
    },
    { key: 'missing', title: '待补充材料与待确认事项', body: missingBody, findingIds: [], status: 'pending' },
  ];

  const rendered = await callTool('af_report_render', {
    title: '江海精工制造有限公司信贷调查报告',
    sections,
    note: '依据用户上传材料生成，待人工复核。',
  });
  say(
    `报告初稿已生成（v${rendered.version}，digest ${rendered.digest.slice(0, 12)}）。` +
      `已按模板输出 5 个章节，关键数字均带 findingId 与材料位置。`,
  );
  if (rendered.missingSections?.length) say(`待补充章节：${rendered.missingSections.join('、')}`);

  await callTool('af_plan_update', {
    updates: [{ nodeId: 'report', status: 'DONE', note: '报告初稿已生成，等待人工复核' }],
  });
  state.phase = 'reported';
  state.reportVersionId = rendered.artifactVersionId;
  saveState(state);

  const archive = await requestArchive({
    reportVersionId: rendered.artifactVersionId,
    note: '用户已在报告中确认定稿。',
  });
  if (archive.state === 'SUCCEEDED') {
    state.phase = 'archived';
    state.archiveId = archive.archiveId;
    saveState(state);
    say(
      `审批通过，AF 已归档报告（archiveId ${archive.archiveId}，manifest ${String(archive.manifestDigest).slice(0, 12)}）。` +
        `归档只执行了一次；如后续修改报告，需要重新渲染并重新审批。`,
    );
  } else {
    say('归档请求未获批准；报告初稿已保留在工作区，可继续修改后重新申请。');
  }
}

/* ------------------------------------------------------------------ *
 * Turn handling
 * ------------------------------------------------------------------ */

async function runTurn(promptText) {
  if (aborting) return;
  emit({ type: 'agent_start' });
  const messageId = nextId('simmsg');
  let text = '';
  let wroteAny = false;
  emit({ type: 'message_start', message: { id: messageId, role: 'assistant', content: [] } });
  const say = (chunk) => {
    const prefix = wroteAny ? '\n\n' : '';
    text += prefix + chunk;
    wroteAny = true;
    emit({
      type: 'message_update',
      assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: prefix + chunk },
    });
  };
  try {
    if (ROLE === 'main') {
      currentPrompt = promptText;
      await runMain(say);
    } else if (ROLE === 'financial') {
      await runFinancial(say);
    } else if (ROLE === 'business-risk') {
      await runBusinessRisk(say);
    } else {
      say(`未知角色 ${ROLE}`);
    }
  } catch (err) {
    if (!aborting) say(`执行失败：${err.message}`);
  }
  emit({
    type: 'message_end',
    message: { id: messageId, role: 'assistant', content: [{ type: 'text', text }] },
    usage: { input: 900 + text.length, output: Math.max(64, Math.ceil(text.length / 2)), cost: { total: 0.0015 } },
  });
  emit({ type: 'agent_end', messages: [] });
  emit({ type: 'agent_settled', aborted: aborting });
}

function scheduleTurn(promptText) {
  if (busy) {
    promptQueue.push(promptText);
    return;
  }
  busy = true;
  void runTurn(promptText).finally(() => {
    busy = false;
    const next = promptQueue.shift();
    if (next && !aborting) scheduleTurn(next);
  });
}

/* ------------------------------------------------------------------ *
 * stdin loop
 * ------------------------------------------------------------------ */

let buffer = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  buffer += chunk;
  let idx;
  while ((idx = buffer.indexOf('\n')) !== -1) {
    let line = buffer.slice(0, idx);
    buffer = buffer.slice(idx + 1);
    if (line.endsWith('\r')) line = line.slice(0, -1);
    if (!line.trim()) continue;
    let record;
    try {
      record = JSON.parse(line);
    } catch {
      emit({ type: 'response', command: 'parse', success: false, error: 'failed to parse command' });
      continue;
    }
    handleCommand(record);
  }
});

function handleCommand(record) {
  switch (record.type) {
    case 'prompt': {
      respond(record.id, 'prompt', { disposition: 'started' });
      scheduleTurn(String(record.message ?? ''));
      return;
    }
    case 'steer': {
      respond(record.id, 'steer', { disposition: 'queued' });
      steerQueue.push(String(record.message ?? ''));
      return;
    }
    case 'follow_up': {
      respond(record.id, 'follow_up', { disposition: 'queued' });
      promptQueue.push(String(record.message ?? ''));
      return;
    }
    case 'abort': {
      respond(record.id, 'abort', {});
      aborting = true;
      for (const [id, resolve] of dialogs) {
        dialogs.delete(id);
        resolve({ cancelled: true });
      }
      emit({ type: 'agent_settled', aborted: true });
      setTimeout(() => process.exit(0), 30);
      return;
    }
    case 'get_state': {
      respond(record.id, 'get_state', {
        sessionId: `pi-sim-${TASK_ID}-${ROLE}`,
        executionId: EXECUTION_ID,
        role: ROLE,
        model: 'simulated',
        messageCount: 0,
        isStreaming: busy,
      });
      return;
    }
    case 'extension_ui_response': {
      const resolve = dialogs.get(record.id);
      if (resolve) {
        dialogs.delete(record.id);
        resolve(record);
      }
      return;
    }
    default: {
      if (record.id) respond(record.id, record.type ?? 'unknown', {});
    }
  }
}

process.on('SIGTERM', () => process.exit(0));
process.on('SIGINT', () => process.exit(0));
