import { useMemo, useState } from 'react';
import type { Snapshot } from './types';

const VERDICT_LABEL: Record<string, string> = {
  pass: '通过',
  fail: '未通过',
  not_evaluable: '不可判定',
};

/**
 * Shows which domain package version the task ran under and which rules it
 * actually evaluated. Every tab renders this so the reader never has to guess
 * whether the package is in effect.
 */
export function DomainBand({
  snap,
  variant,
}: {
  snap: Snapshot;
  variant?: 'run' | 'evidence' | 'audit' | 'materials';
}) {
  const [expanded, setExpanded] = useState(false);
  const domain = snap.domain;

  const totals = useMemo(() => {
    let pass = 0;
    let fail = 0;
    let unknown = 0;
    let untouched = 0;
    for (const rule of domain?.rules ?? []) {
      pass += rule.pass;
      fail += rule.fail;
      unknown += rule.notEvaluable;
      if (rule.pass + rule.fail + rule.notEvaluable === 0) untouched += 1;
    }
    return { pass, fail, unknown, untouched };
  }, [domain]);

  const levels = useMemo(() => {
    const counts: Record<string, number> = { A: 0, B: 0, C: 0 };
    for (const artifact of snap.artifacts) {
      const level = artifact.authority ?? 'C';
      counts[level] = (counts[level] ?? 0) + 1;
    }
    return counts;
  }, [snap.artifacts]);

  if (!domain || !domain.revisionId) {
    return (
      <div className="domain-band muted">
        本任务没有冻结的领域包（历史任务）。新建任务后会绑定生效版本。
      </div>
    );
  }

  const blocking = domain.rules.filter((rule) => rule.effectiveSeverity === 'error').length;
  const packages = domain.packages.map((pkg) => pkg.id).join(' · ') || '未安装领域包';

  return (
    <section className="domain-band">
      <div className="domain-band-row">
        <span className="domain-band-tag">领域包</span>
        <code className="mono">{domain.revisionId.slice(0, 12)}</code>
        <span className="hint">{packages}</span>
        <span className="domain-band-sep" />
        <span>知识 <strong>{domain.knowledgeCount}</strong></span>
        <span>技能 <strong>{domain.skillCount}</strong></span>
        <span>
          规则 <strong>{domain.rules.length}</strong>
          <span className="hint">（可阻断 {blocking}）</span>
        </span>
        <button className="link domain-band-toggle" onClick={() => setExpanded(!expanded)}>
          {expanded ? '收起规则' : '查看规则'}
        </button>
      </div>

      <div className="domain-band-row">
        <span className="domain-band-tag">本次命中</span>
        <span className="chip ok">通过 {totals.pass}</span>
        <span className={`chip ${totals.fail > 0 ? 'bad' : ''}`}>未通过 {totals.fail}</span>
        <span className={`chip ${totals.unknown > 0 ? 'warn' : ''}`}>不可判定 {totals.unknown}</span>
        <span className="chip">未触发 {totals.untouched}</span>
        {variant === 'materials' && (
          <>
            <span className="domain-band-sep" />
            <span className="domain-band-tag">来源等级</span>
            <span className="chip ok">A {levels.A ?? 0}</span>
            <span className="chip">B {levels.B ?? 0}</span>
            <span className="chip muted">C {levels.C ?? 0}</span>
          </>
        )}
        {variant === 'evidence' && (
          <>
            <span className="domain-band-sep" />
            <span className="hint">
              报告中的每个数字都要绑定证据；等级决定它能支撑结论、只能提示、还是仅作线索。
            </span>
          </>
        )}
        {variant === 'audit' && (
          <>
            <span className="domain-band-sep" />
            <span className="hint">
              规则判定与等级确认会写入审计；改变等级生成新版本，只影响之后新建的任务。
            </span>
          </>
        )}
      </div>

      {expanded && (
        <div className="domain-band-rules">
          {domain.rules.map((rule) => {
            const state =
              rule.fail > 0 ? 'bad' : rule.pass > 0 ? 'ok' : rule.notEvaluable > 0 ? 'warn' : 'idle';
            return (
              <div className={`domain-rule-row state-${state}`} key={rule.id}>
                <code className="mono">{rule.id}</code>
                <span className={`pill tone-${state === 'bad' ? 'bad' : state === 'ok' ? 'ok' : state === 'warn' ? 'warn' : 'neutral'}`}>
                  {rule.category === 'policy' ? '政策' : '计算'} · {rule.effectiveSeverity === 'error' ? '可阻断' : '仅提示'}
                </span>
                <span className="domain-rule-counts">
                  {rule.fail > 0 && <span className="chip bad">未通过 {rule.fail}</span>}
                  {rule.pass > 0 && <span className="chip ok">通过 {rule.pass}</span>}
                  {rule.notEvaluable > 0 && <span className="chip warn">不可判定 {rule.notEvaluable}</span>}
                  {rule.pass + rule.fail + rule.notEvaluable === 0 && (
                    <span className="chip muted">本次未触发</span>
                  )}
                </span>
                <span className="domain-rule-meaning">{rule.businessMeaning}</span>
                <span className="hint mono">{rule.authority} 级</span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}

export function VerdictChips({ verdicts }: { verdicts: Snapshot['findings'][number]['verdicts'] }) {
  if (!verdicts?.length) return null;
  return (
    <span className="verdict-chips">
      {verdicts.map((verdict) => {
        const tone =
          verdict.verdict === 'fail' ? 'bad' : verdict.verdict === 'pass' ? 'ok' : 'warn';
        return (
          <span
            className={`verdict-chip tone-${tone}`}
            key={`${verdict.ruleId}-${verdict.verdict}`}
            title={`${verdict.businessMeaning}\n${verdict.detail}`}
          >
            {verdict.verdict === 'pass' ? '✓' : verdict.verdict === 'fail' ? '✕' : '?'}
            {' '}
            {verdict.ruleId}
            <em>{VERDICT_LABEL[verdict.verdict] ?? verdict.verdict}</em>
          </span>
        );
      })}
    </span>
  );
}

export function AuthorityTag({ level }: { level?: string }) {
  const value = level ?? 'C';
  const hint =
    value === 'A'
      ? '一手可复核（原始发布机构/监管/官方披露平台）'
      : value === 'B'
        ? '机构整理或媒体转述，需确认后才可阻断'
        : '线索：搜索引擎/社区/未声明来源，永不参与阻断';
  return (
    <span className={`authority-tag level-${value.toLowerCase()}`} title={hint}>
      {value}
    </span>
  );
}

/** Report numbers must come from claims; show whether this task actually did. */
export function ClaimContractCard({ snap }: { snap: Snapshot }) {
  const claims = snap.findings.flatMap((f) =>
    (f.claims ?? []).map((claim) => ({ ...claim, findingId: f.id, findingKey: f.key })),
  );
  const metrics = new Set(claims.map((claim) => claim.metric));
  const confirmed = snap.findings.filter((f) => f.state === 'CONFIRMED').length;
  const evaluationIds = new Set(snap.findings.map((f) => f.evaluationId).filter(Boolean));

  return (
    <div className="claim-card">
      <div className="claim-card-head">
        <strong>数字契约</strong>
        <span className="hint">
          报告正文里的每个数字都必须引用一次核对过的取值（claims），不能裸写
        </span>
      </div>
      <div className="claim-card-stats">
        <span className="chip">结论 {snap.findings.length}</span>
        <span className="chip ok">已确认 {confirmed}</span>
        <span className={`chip ${claims.length ? 'ok' : 'warn'}`}>绑定数字 {claims.length}</span>
        <span className="chip">指标 {metrics.size}</span>
        <span className="chip">评估快照 {evaluationIds.size}</span>
      </div>
      {claims.length === 0 ? (
        <p className="claim-card-note">
          本任务没有数字契约记录——它生成于闸门上线之前，正文数字无法逐项回溯到证据。
          新建任务会强制走这条路径（计算错误 → 拒绝提交；缺输入 → 标记未核实）。
        </p>
      ) : (
        <div className="claim-card-list">
          {[...metrics].slice(0, 12).map((metric) => {
            const items = claims.filter((claim) => claim.metric === metric);
            const last = items[items.length - 1];
            return (
              <span className="claim-chip" key={metric} title={`${items.length} 次取值`}>
                {metric} = {last.value}
                {last.unit ? ` ${last.unit}` : ''}
              </span>
            );
          })}
          {metrics.size > 12 && <span className="hint">还有 {metrics.size - 12} 个指标…</span>}
        </div>
      )}
    </div>
  );
}
