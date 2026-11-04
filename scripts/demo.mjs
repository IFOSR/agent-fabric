#!/usr/bin/env node
/**
 * End-to-end demo of the AF bank-credit flow using the deterministic
 * simulated Pi runtime. Starts its own AF server on a throw-away data dir,
 * then drives the whole user journey over the public HTTP API.
 *
 *   pnpm demo            # run and clean up
 *   AF_KEEP=1 pnpm demo  # keep var-demo for inspection
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const BASE = process.env.AF_BASE ?? 'http://127.0.0.1:8901';
const DATA_DIR = process.env.AF_DEMO_DATA ?? 'var-demo';
const SAMPLES = path.join(ROOT, 'scenarios', 'bank-credit', 'samples');

let cookie = '';

const log = (...args) => console.log(...args);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function parseSetCookie(res) {
  const raw = res.headers.getSetCookie?.() ?? [];
  for (const item of raw) {
    const [pair] = item.split(';');
    if (pair.startsWith('af_session=')) cookie = pair;
  }
}

async function api(pathname, options = {}) {
  const res = await fetch(`${BASE}${pathname}`, {
    method: options.method ?? 'GET',
    headers: {
      ...(options.body !== undefined ? { 'content-type': 'application/json' } : {}),
      ...(cookie ? { cookie } : {}),
      ...(options.headers ?? {}),
    },
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });
  parseSetCookie(res);
  const text = await res.text();
  let json;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = text;
  }
  if (!res.ok && !options.allowError) {
    throw new Error(`${options.method ?? 'GET'} ${pathname} -> ${res.status}: ${json?.message ?? text}`);
  }
  return { status: res.status, data: json };
}

async function login(userId) {
  await api('/api/session/login', { method: 'POST', body: { userId } });
}

async function upload(taskId, filename) {
  const buffer = fs.readFileSync(path.join(SAMPLES, filename));
  const form = new FormData();
  form.append('file', new Blob([buffer]), filename);
  form.append('clientMaterialId', filename);
  const res = await fetch(`${BASE}/api/tasks/${taskId}/materials`, {
    method: 'POST',
    headers: { cookie },
    body: form,
  });
  const json = await res.json();
  if (!res.ok) throw new Error(`upload ${filename} failed: ${JSON.stringify(json)}`);
  return json;
}

async function snapshot(taskId) {
  const { data } = await api(`/api/tasks/${taskId}`);
  return data;
}

async function waitFor(taskId, predicate, timeoutMs, label) {
  const started = Date.now();
  let last;
  while (Date.now() - started < timeoutMs) {
    last = await snapshot(taskId);
    if (predicate(last)) return last;
    await sleep(400);
  }
  throw new Error(`timeout waiting for ${label}; task status=${last?.task?.status}`);
}

function pending(snap, kind) {
  return (snap.requests ?? []).find((r) => r.status === 'PENDING' && r.kind === kind);
}

function lastAuditSeq(snap) {
  return snap.audit?.length ? snap.audit[snap.audit.length - 1].seq : 0;
}

async function main() {
  const dataDir = path.join(ROOT, DATA_DIR);
  if (!process.env.AF_BASE) {
    fs.rmSync(dataDir, { recursive: true, force: true });
    log(`▶ starting AF server (data: ${DATA_DIR}, simulated Pi runtime)`);
    const child = spawn('pnpm', ['--filter', '@af/server', 'exec', 'tsx', 'src/index.ts'], {
      cwd: ROOT,
      env: { ...process.env, AF_DATA_DIR: DATA_DIR, AF_PI_MODE: 'simulated', AF_SCENARIO_DIR: 'scenarios/bank-credit' },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    child.stdout.on('data', (d) => process.stderr.write(d));
    child.stderr.on('data', (d) => process.stderr.write(d));
    process.on('exit', () => child.kill('SIGTERM'));
    let ready = false;
    for (let i = 0; i < 80; i++) {
      try {
        const res = await fetch(`${BASE}/api/health`);
        if (res.ok) { ready = true; break; }
      } catch {
        /* not up yet */
      }
      await sleep(300);
    }
    if (!ready) {
      child.kill('SIGTERM');
      throw new Error(`AF server did not become ready at ${BASE}. Check the log above (port in use?).`);
    }
    globalThis.__afChild = child;
  }

  log('▶ login as 张经理 (客户经理)');
  await login('user_manager');

  log('▶ create task');
  const created = await api('/api/tasks', {
    method: 'POST',
    body: { title: '江海精工制造有限公司信贷调查报告', goal: '根据材料为企业整理信贷调查报告，重点说明经营情况、偿债能力和风险。' },
    headers: { 'idempotency-key': 'demo-task-1' },
  });
  const taskId = created.data.task.id;
  log(`  taskId=${taskId} scenario=${created.data.scenario.id}@${created.data.scenario.version}`);

  log('▶ upload sample materials');
  for (const name of ['企业基本资料.md', '2023年度审计报告摘要.csv', '2024年度审计报告摘要.csv', '2024年经营情况说明.md']) {
    const material = await upload(taskId, name);
    log(`  + ${name} (${material.materialVersionId})`);
  }

  log('▶ user request');
  await api(`/api/tasks/${taskId}/messages`, {
    method: 'POST',
    body: { content: '根据这些材料，为江海精工制造有限公司整理一份信贷调查报告，重点说明经营情况、偿债能力和风险。', clientMessageId: 'msg-1' },
  });

  let snap = await waitFor(taskId, (s) => (s.plan?.nodes?.length ?? 0) > 0, 30_000, 'plan');
  log(`▶ plan v${snap.plan.version}: ${snap.plan.nodes.map((n) => `${n.nodeId}(${n.assignee})`).join(' → ')}`);

  snap = await waitFor(taskId, (s) => (s.executions ?? []).filter((e) => e.role !== 'main').length >= 2, 30_000, 'two child executions');
  log(`▶ delegated: ${snap.executions.filter((e) => e.role !== 'main').map((e) => `${e.role}=${e.id}`).join(', ')}`);

  // Mid-execution follow-up demonstrates main-agent steering of a running child.
  snap = await waitFor(taskId, (s) => Boolean(pending(s, 'question')), 30_000, 'financial question');
  const question = pending(snap, 'question');
  log(`▶ question card: ${question.title}`);
  log(`  ${question.body}`);

  log('▶ user follow-up: 请增加去年同期对比 (sent while children are running)');
  await api(`/api/tasks/${taskId}/messages`, {
    method: 'POST',
    body: { content: '请在财务分析中增加去年同期对比。', clientMessageId: 'msg-2' },
  });
  await sleep(1500);

  log('▶ answer question: 采用审计报告');
  await api(`/api/tasks/${taskId}/requests/${question.id}/answer`, {
    method: 'POST',
    body: { answerId: 'ans-revenue-1', value: '采用审计报告（13,950万元）' },
  });

  const duplicated = await api(`/api/tasks/${taskId}/requests/${question.id}/answer`, {
    method: 'POST',
    body: { answerId: 'ans-revenue-1', value: '采用审计报告（13,950万元）' },
    allowError: true,
  });
  log(`▶ duplicate answer replayed=${Boolean(duplicated.data?.replayed)} (no second side effect)`);

  snap = await waitFor(taskId, (s) => Boolean(pending(s, 'approval')), 90_000, 'approval card');
  const approval = pending(snap, 'approval');
  log(`▶ approval card: ${approval.title}`);
  log(`  ${approval.body.split('\n').slice(0, 3).join('\n  ')}`);

  log('▶ approve archive');
  await api(`/api/tasks/${taskId}/requests/${approval.id}/answer`, {
    method: 'POST',
    body: { answerId: 'ans-archive-1', decision: 'approve', note: '复核通过' },
  });

  snap = await waitFor(taskId, (s) => s.task.status === 'DELIVERED', 60_000, 'delivered');
  const archives = await api(`/api/tasks/${taskId}/archives`);
  log(`▶ delivered. archives=${archives.data.archives.length} archiveId=${archives.data.archives[0]?.id}`);

  const report = (snap.artifacts ?? []).find((a) => a.kind === 'report');
  const reportVersion = report?.versions?.[report.versions.length - 1];
  log(`▶ report v${reportVersion?.version} ${reportVersion?.digest?.slice(0, 12)} sections=${Object.keys(reportVersion?.meta?.sections ?? {}).length}`);
  const download = await fetch(`${BASE}/api/tasks/${taskId}/artifacts/${reportVersion.id}`, { headers: { cookie } });
  const markdown = await download.text();
  log('\n──── report preview ────');
  log(markdown.split('\n').slice(0, 28).join('\n'));
  log('…');

  log('\n▶ lineage: report finding → evidence → material version');
  const riskFinding = (snap.findings ?? []).find((f) => /risk-guarantee|担保/.test(`${f.key} ${f.title}`)) ?? snap.findings?.[0];
  const lineage = await api(`/api/tasks/${taskId}/findings/${riskFinding.id}/lineage`);
  log(`  finding: ${lineage.data.finding.title}`);
  log(`  evidence: ${lineage.data.evidence[0]?.material?.name} @ ${JSON.stringify(lineage.data.evidence[0]?.locator)}`);
  log(`  quote: ${String(lineage.data.evidence[0]?.quote).slice(0, 80)}…`);

  log('\n▶ audit export');
  const exported = await api(`/api/tasks/${taskId}/audit-exports`, { method: 'POST' });
  log(`  exportId=${exported.data.exportId} files=${exported.data.files.length} manifest=${exported.data.manifestDigest.slice(0, 16)}`);

  log('\n▶ follow-up after delivery: 这项风险依据是什么');
  const before = snap.messages.filter((m) => m.sender === 'assistant').length;
  await api(`/api/tasks/${taskId}/messages`, {
    method: 'POST',
    body: { content: '这项风险依据是什么？', clientMessageId: 'msg-3' },
  });
  snap = await waitFor(taskId, (s) => s.messages.filter((m) => m.sender === 'assistant').length > before, 30_000, 'follow-up answer');
  const answer = snap.messages.filter((m) => m.sender === 'assistant').slice(-1)[0];
  log(`  assistant: ${answer.content.slice(0, 400)}`);

  log('\n▶ unauthorized user checks');
  await login('user_outsider');
  const forbidden = await api(`/api/tasks/${taskId}`, { allowError: true });
  const forbiddenApprove = await api(`/api/tasks/${taskId}/requests/${approval.id}/answer`, {
    method: 'POST',
    body: { answerId: 'ans-forbidden', decision: 'approve' },
    allowError: true,
  });
  log(`  outsider view -> ${forbidden.status} ${forbidden.data?.code}`);
  log(`  outsider approve -> ${forbiddenApprove.status} ${forbiddenApprove.data?.code}`);

  const auditTypes = new Set(snap.audit.map((e) => e.type));
  log('\n──────── summary ────────');
  log(`task status          : ${snap.task.status}`);
  log(`plan / executions    : v${snap.plan.version} / ${snap.executions.length}`);
  log(`messages             : ${snap.messages.length} (assistant ${snap.messages.filter((m) => m.sender === 'assistant').length})`);
  log(`requests             : ${snap.requests.length} (answered ${snap.requests.filter((r) => r.status === 'ANSWERED').length})`);
  log(`findings             : ${snap.findings.length}`);
  log(`tool calls           : ${snap.usage.toolCalls}`);
  log(`files in export      : ${exported.data.files.length}`);
  log(`audit event types    : ${auditTypes.size}`);
  log(`workspace            : ${dataDir}`);

  if (!process.env.AF_KEEP && globalThis.__afChild) {
    globalThis.__afChild.kill('SIGTERM');
  }
}

main().catch((err) => {
  console.error('\n✖ demo failed:', err.stack ?? err.message);
  if (globalThis.__afChild) globalThis.__afChild.kill('SIGTERM');
  process.exit(1);
});
