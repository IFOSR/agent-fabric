import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { Db } from '../src/db/db';
import { Hub } from '../src/core/hub';
import { idempotent } from '../src/core/idempotency';
import { renderReport } from '../src/core/report';
import { loadScenarioBundle } from '../src/scenarios/loader';
import { PolicyEngine } from '../src/governance/policy';
import { loadConfig } from '../src/config';

const tmpDirs: string[] = [];

function tempDb(): Db {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'af-unit-'));
  tmpDirs.push(dir);
  const db = new Db(path.join(dir, 'af.sqlite'), new Hub());
  // minimal task row for audit sequences
  db.raw
    .prepare(
      `INSERT INTO tasks (id, title, goal, owner_id, status, scenario_id, scenario_snapshot_id, policy_snapshot_id,
        requirement_version, context_version, plan_version, event_seq, stop_epoch, created_at, updated_at)
       VALUES ('t1','t','g','u','ACTIVE','bank-credit','s','p',1,0,0,0,0,'now','now')`,
    )
    .run();
  return db;
}

afterEach(() => {
  for (const dir of tmpDirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

describe('audit + write queue', () => {
  it('assigns monotonic event sequence inside the same transaction and rejects mutation', async () => {
    const db = tempDb();
    const first = await db.write('t1', 'test', (tx) => {
      tx.audit({ type: 'task.updated', actor: { type: 'af', id: 'af' }, payload: { a: 1 } });
      return 'ok';
    });
    const second = await db.write('t1', 'test', (tx) => {
      tx.audit({ type: 'task.updated', actor: { type: 'af', id: 'af' }, payload: { a: 2 } });
      return 'ok';
    });
    expect(first.events[0].seq).toBe(1);
    expect(second.events[0].seq).toBe(2);
    expect((db.raw.prepare('SELECT event_seq FROM tasks WHERE id=?').get('t1') as any).event_seq).toBe(2);

    expect(() => db.raw.prepare("UPDATE audit_events SET type='tampered' WHERE seq=1").run()).toThrow(/append-only/);
    expect(() => db.raw.prepare('DELETE FROM audit_events WHERE seq=1').run()).toThrow(/append-only/);
    db.close();
  });

  it('rolls back both state and audit events when the transaction fails', async () => {
    const db = tempDb();
    await expect(
      db.write('t1', 'test', (tx) => {
        tx.audit({ type: 'task.updated', actor: { type: 'af', id: 'af' }, payload: {} });
        throw new Error('boom');
      }),
    ).rejects.toThrow('boom');
    const count = (db.raw.prepare('SELECT COUNT(*) AS n FROM audit_events').get() as any).n;
    expect(count).toBe(0);
    expect((db.raw.prepare('SELECT event_seq FROM tasks WHERE id=?').get('t1') as any).event_seq).toBe(0);
    db.close();
  });

  it('enforces idempotency key + payload matching', async () => {
    const db = tempDb();
    const run = (payload: { v: number }) =>
      db.write('t1', 'idem', (tx) =>
        idempotent(tx, 'scope', 'key-1', payload, () => {
          tx.audit({ type: 'task.updated', actor: { type: 'af', id: 'af' }, payload });
          return { value: payload.v };
        }),
      );
    const a = await run({ v: 1 });
    const b = await run({ v: 1 });
    expect(a.result.value).toEqual({ value: 1 });
    expect(b.result.replayed).toBe(true);
    await expect(run({ v: 2 })).rejects.toMatchObject({ code: 'IDEMPOTENCY_CONFLICT' });
    db.close();
  });
});

describe('report rendering guardrails', () => {
  const template = '# 报告\n\n## 企业概况 {#company}\n\n## 财务分析 {#financial}\n\n## 待补充 {#missing}\n';
  const findings = new Map([
    [
      'F1',
      {
        id: 'F1',
        key: 'fin',
        title: '营业收入',
        statement: '2024年营业收入13,950万元。',
        evidence: [
          {
            id: 'ev1',
            materialName: '2024审计报告.csv',
            locator: { type: 'table', rowNumber: 2 },
            quote: '营业收入,13950',
            digest: 'abc',
          },
        ],
      },
    ],
  ]);

  it('rejects numbers that are not covered by cited findings or evidence', () => {
    expect(() =>
      renderReport({
        template,
        title: '测试报告',
        taskTitle: '任务',
        taskId: 't1',
        generatedAt: 'now',
        reportVersion: 1,
        sections: [
          { key: 'financial', title: '财务分析', body: '营业收入9,999万元。', findingIds: ['F1'], status: 'confirmed' },
        ],
        findings,
        unresolved: [],
      }),
    ).toThrow(/without evidence/);
  });

  it('requires matching template keys and allows pending sections without findings', () => {
    const rendered = renderReport({
      template,
      title: '测试报告',
      taskTitle: '任务',
      taskId: 't1',
      generatedAt: 'now',
      reportVersion: 2,
      sections: [
        { key: 'financial', title: '财务分析', body: '2024年营业收入13,950万元。', findingIds: ['F1'], status: 'confirmed' },
        { key: 'missing', title: '待补充', body: '- 未提供担保合同', findingIds: [], status: 'pending' },
      ],
      findings,
      unresolved: [],
    });
    expect(rendered.markdown).toContain('13,950');
    expect(rendered.missingSections).toContain('企业概况');
    expect(rendered.markdown).toContain('缺失材料与待确认事项');
    expect(() =>
      renderReport({
        template,
        title: 'x',
        taskTitle: 't',
        taskId: 't1',
        generatedAt: 'now',
        reportVersion: 1,
        sections: [{ key: 'unknown', title: 'x', body: 'x', findingIds: [], status: 'confirmed' }],
        findings,
        unresolved: [],
      }),
    ).toThrow(/not part of the report template/);
  });
});

describe('scenario loading + policy intersection', () => {
  const repoRoot = path.resolve(__dirname, '../../..');

  it('loads the bank-credit scenario with a stable digest and validates resources', () => {
    const bundle = loadScenarioBundle(path.join(repoRoot, 'scenarios/bank-credit'));
    expect(bundle.manifest.roles.main.tools).toContain('af.archive_report');
    expect(bundle.digest).toMatch(/^[0-9a-f]{64}$/);
    expect(bundle.files.has('templates/report.md')).toBe(true);
    expect(bundle.files.has('samples/2024年度审计报告摘要.csv')).toBe(true);
  });

  it('loads the tender-bid example and resolves all specialist tool sets', () => {
    const tender = loadScenarioBundle(path.join(repoRoot, 'scenarios/tender-bid'));
    expect(tender.manifest.roles.main.prompt).toBe('prompts/main.md');
    expect(tender.manifest.checkpoints?.[0]?.factKey).toBe('bid_scope');
    expect(Object.keys(tender.manifest.roles)).toEqual(
      expect.arrayContaining(['main', 'technical-analyst', 'commercial-analyst', 'compliance-analyst']),
    );
    const config = loadConfig({ repoRoot });
    const policy = new PolicyEngine(config, {} as any);
    for (const role of ['technical-analyst', 'commercial-analyst', 'compliance-analyst']) {
      expect(policy.effectiveTools(role, tender.manifest, null).length).toBeGreaterThan(0);
    }
  });

  it('denies tools outside server ∩ scenario ∩ delegation and honours stricter scenario limits', () => {
    const config = loadConfig({ repoRoot });
    const policy = new PolicyEngine(config, {} as any);
    const manifest = loadScenarioBundle(path.join(repoRoot, 'scenarios/bank-credit')).manifest;
    const financialTools = policy.effectiveTools('financial', manifest, null);
    expect(financialTools).toContain('af.submit_result');
    expect(financialTools).not.toContain('af.archive_report');

    const decision = policy.decideTool({
      toolId: 'af.archive_report',
      role: 'financial',
      manifest,
      executionTools: ['af.archive_report'],
      execution: { id: 'e', task_id: 't', status: 'ACTIVE' } as any,
    });
    expect(decision.allowed).toBe(false);

    const limits = policy.limitsFor({ ...manifest, limits: { ...manifest.limits, maxParallelChildren: 99, executionTimeoutSeconds: 99, requestTimeoutSeconds: 99 } });
    expect(limits.maxParallelChildren).toBe(config.policies.limits.maxParallelChildren);
    expect(limits.executionTimeoutSeconds).toBe(99);
    expect(limits.requestTimeoutSeconds).toBe(99);
  });
});
