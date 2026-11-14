import { useState } from 'react';
import type { Snapshot } from './types';
import { AuthorityTag } from './DomainBand';

type Artifact = Snapshot['artifacts'][number];
export function sourceHost(value?: string): string {
  try { return new URL(value ?? '').hostname; } catch { return '来源地址待核实'; }
}
export function materialTitle(artifact: Artifact): string {
  const version = artifact.versions.at(-1);
  const candidates = [version?.meta?.title, version?.meta?.pageTitle, artifact.name];
  for (const value of candidates) {
    if (typeof value === 'string' && value.trim() && !/^https?:\/\//i.test(value) && !/^[a-f\d]{32,}(\.[a-z]+)?$/i.test(value)) return value;
  }
  const url = artifact.sourceUrl || version?.meta?.url;
  if (url) return `公开资料 · ${sourceHost(url)}`;
  return artifact.kind === 'report' ? '分析报告' : '执行材料';
}
const verdictLabel: Record<string, string> = { pass: '通过', fail: '冲突', not_evaluable: '不可判定', not_applicable: '不适用' };
function FrozenPackages({ snap }: { snap: Snapshot }) {
  return <div className="frozen-packages">{snap.domain?.packages?.map(p => <span className="chip" key={p.id}>{p.id} · v{p.version}<small title={p.digest}> {p.digest?.slice(0, 12)}</small></span>)}<span className="hint">任务冻结版本 · {snap.domain?.revisionId || '未记录'}<br />配置摘要：{snap.domain?.digest || '未记录'}</span></div>;
}
export function AgentGovernance({ snap, role, executionId }: { snap: Snapshot; role: string; executionId?: string }) {
  const binding = snap.domain?.roleBindings?.[role];
  const knowledge = (snap.domain?.knowledge ?? []).filter(k => binding?.knowledge?.includes(k.id));
  const reads = (snap.domain?.reads ?? []).filter(r => executionId && r.executionId === executionId);
  const findings = snap.findings.filter(f => executionId && f.executionId === executionId);
  const execution = snap.executions.find(e => e.id === executionId);
  const tools = execution?.allowedTools ?? binding?.tools ?? [];
  const successful = (id: string) => reads.filter(r => r.state === 'COMPLETED' && [r.args.id, r.args.extensionId, r.args.skillId].includes(id));
  const verdicts = findings.flatMap(f => f.verdicts.map(v => ({ ...v, finding: f })));
  const applicable = verdicts.filter(v => v.verdict !== 'not_applicable');
  const inapplicable = verdicts.filter(v => v.verdict === 'not_applicable');
  return <section className="governance agent-governance" aria-label="Agent 领域履约">
    <div className="panel-head"><h3>领域约束与履约</h3><span className="hint">{binding?.name || role}</span></div>
    <FrozenPackages snap={snap} />
    <p className="hint">绑定表示可用约束；读取记录表示已调用读取工具；判定记录表示规则已执行。三者分别保留，配置本身不证明合规。</p>
    {!!snap.domain?.delivery?.obligations?.filter(o => o.owner === role).length && <details open><summary>本角色业务验收清单</summary>{snap.domain.delivery.obligations.filter(o => o.owner === role).map(o => <div className="governance-entry" key={o.id}><strong>{o.title}</strong><p>{o.instruction}</p><div className="hint">{o.id} · 交付章节 {o.section} · {o.packageId}<br />{o.sourceRef}<br />知识依据：{o.knowledgeRefs.join('、')}</div></div>)}</details>}
    <details><summary>职责与工具边界 · {tools.length} 项授权</summary><p>{binding?.description || '未记录职责描述'}</p><div className="governance-tags">{tools.map(t => <code key={t}>{t}</code>)}</div>{binding?.prompt && <details><summary>任务冻结的角色指令</summary><pre className="governance-text">{binding.prompt}</pre></details>}</details>
    <details open><summary>知识、政策与规则依据 · {knowledge.length} 项绑定</summary>
      {knowledge.length === 0 && <p className="hint">该角色没有记录可见领域知识。</p>}
      {knowledge.map(k => <div className="governance-entry" key={k.id}>
        <div className="governance-entry-head"><strong>{k.title || k.id}</strong><AuthorityTag level={k.authority} /><span className="pill tone-neutral">{k.kind}</span><span className={`pill tone-${successful(k.id).length ? 'ok' : 'neutral'}`}>{successful(k.id).length ? `有读取记录 ${successful(k.id).length} 次` : '未记录工具读取'}</span></div>
        <div className="hint">{k.packageId || '场景配置'} / {k.id} · {k.status === 'confirmed' ? '已确认' : '待确认'}{k.asOf ? ` · 生效日期 ${k.asOf}` : ''}</div>
        {k.sourceRef && <div className="hint">规范出处：{k.sourceRef}</div>}
        <details><summary>查看冻结原文及读取记录</summary><pre className="governance-text">{k.text}</pre>{successful(k.id).map(r => <p className="hint" key={r.id}>{r.at} · 调用 {r.id} · 起始 {r.args.offset ?? 0}（调用成功不代表通读全部原文）</p>)}</details>
      </div>)}
    </details>
    {(binding?.skillDetails?.length ?? 0) > 0 && <details><summary>执行方法 · {binding!.skillDetails.length} 项</summary>{binding!.skillDetails.map(s => <div className="governance-entry" key={s.extensionId}><strong>{s.name || s.extensionId}</strong><span className="hint"> · {successful(s.extensionId).length ? '有读取记录' : '未记录读取'}</span><pre className="governance-text">{s.content}</pre></div>)}</details>}
    <details open><summary>实际规则判定 · {applicable.length} 条适用</summary>{applicable.length === 0 ? <p className="hint">尚无该执行实例的适用规则判定，不能据此认定已履约。</p> : applicable.map((v, i) => <div className="governance-entry" key={`${v.finding.id}-${v.ruleId}-${i}`}><strong>{v.ruleId} · {verdictLabel[v.verdict] || v.verdict}</strong><div>{v.detail || v.reason}</div><div className="hint">结论：{v.finding.title} · 依据：{v.sourceRef || snap.domain.rules.find(r => r.id === v.ruleId)?.sourceRef || '未记录'}</div></div>)}</details>
    {inapplicable.length > 0 && <details><summary>不适用记录 · {inapplicable.length} 条（不计为通过）</summary>{inapplicable.map((v,i) => <p className="hint" key={i}>{v.ruleId} · {v.finding.title} · {v.reason || '本次结论未涉及该规则输入'}</p>)}</details>}
    {snap.results.filter(r => r.executionId === executionId).flatMap(r => r.unresolved).map((u, i) => <p className="governance-gap" key={i}>待闭环：{u}</p>)}
  </section>;
}

export function SourceRelations({ snap }: { snap: Snapshot }) {
  const sources = snap.artifacts.filter(a => ['material', 'web_source'].includes(a.kind));
  const knowledge = snap.domain?.knowledge ?? [];
  return <section className="governance source-relations"><div className="panel-head"><h3>来源与领域依据</h3><span className="hint">{sources.reduce((n, a) => n + a.versions.length, 0)} 个不可覆盖的来源版本</span></div>
    <p className="hint">A 一手/权威来源 · B 二手/待核实来源 · C 检索线索。等级按任务冻结的来源政策判定，不等于事实已核实；每个版本单独关联。</p>
    {!sources.length && <div className="empty">尚无来源材料。领域配置本身不替代业务证据。</div>}
    <div className="source-grid">{sources.flatMap(a => a.versions.map(v => {
      const findings = snap.findings.filter(f => f.evidence.some(e => e.materialVersionId === v.id));
      const declared = knowledge.filter(k => (k.sourceVersionIds ?? []).includes(v.id));
      const cited = knowledge.filter(k => findings.some(f => f.citations.includes(k.id) || f.verdicts.some(r => r.verdict !== 'not_applicable' && (r.sourceRef || snap.domain.rules.find(rule => rule.id === r.ruleId)?.sourceRef || '').includes(k.id))));
      const entries = [...new Map([...declared, ...cited].map(k => [k.id, k])).values()];
      const rules = snap.domain?.rules.filter(r => findings.some(f => f.verdicts.some(v => v.ruleId === r.id && v.verdict !== 'not_applicable'))) ?? [];
      const sections = snap.domain?.delivery?.sections?.filter(s => findings.some(f =>
        s.bindFindings?.some(prefix => f.key.startsWith(prefix)) &&
        (!s.bindRoles?.length || s.bindRoles.includes('all') || s.bindRoles.includes(f.role || '')))) ?? [];
      const url = v.meta?.url || a.sourceUrl;
      return <article className="source-card" key={v.id}>
        <div className="governance-entry-head"><AuthorityTag level={v.authority || a.authority} /><span className="hint">{a.kind === 'web_source' ? '公开来源' : '上传材料'} · v{v.version}</span></div>
        <h4>{materialTitle({...a, versions: [v]})}</h4>{url && <a className="link" href={url} target="_blank" rel="noreferrer">{sourceHost(url)} ↗</a>}
        <details><summary>来源分级依据</summary><p className="hint">使用任务冻结的领域包组合来源政策（{snap.domain?.revisionId || '未记录版本'}）。{a.kind === 'material' && !url ? `无可核验来源地址的上传件，默认 ${snap.domain?.authority?.materialDefault || 'C'} 级。` : `来源域名：${sourceHost(url)}；A 级域名清单：${snap.domain?.authority?.primaryHosts?.join('、') || '未记录'}；线索域名清单：${snap.domain?.authority?.nonEvidenceHosts?.join('、') || '未记录'}。`}完整政策随审计包导出。</p></details>
        <div className="source-mapping"><strong>领域 package 对应关系</strong>{entries.map(k => <div key={k.id}>{k.packageId || '场景知识'} / {k.id} · {k.title}<small>{declared.some(d => d.id === k.id) ? '来源直接绑定的知识' : '通过引用此材料的结论关联'}</small></div>)}
        {rules.filter(r => !entries.some(k => k.packageId === r.packageId)).map(r => <div key={r.id}>{r.packageId || '场景规则'} / {r.id} · 规则判定关联</div>)}
        {!entries.length && !rules.length && <p className="governance-gap">未记录与领域 package 的对应关系，需补充知识引用或受规则判定的证据结论。</p>}</div>
        <div className="hint">用于 {findings.length} 条结论{sections.length ? ` · 交付章节：${sections.map(s => s.title).join('、')}` : ' · 尚无交付章节关联'}</div>
        {findings.map(f => <details key={f.id}><summary>{f.title}</summary>{f.evidence.filter(e => e.materialVersionId === v.id).map(e => <div key={e.id}><p>{e.quote}</p><code>{typeof e.locator === 'string' ? e.locator : JSON.stringify(e.locator)}</code></div>)}</details>)}
        <div className="source-footer"><span className="mono hint" title={v.digest}>SHA-256 {v.digest.slice(0, 12)}…</span><a className="link" href={`/api/tasks/${snap.task.id}/artifacts/${v.id}`}>下载快照</a></div>
      </article>;
    }))}</div>
  </section>;
}

type FrozenClaim = { metric?: string; value?: number; unit?: string; entity?: string; period?: string; scope?: string; evidenceId?: string; derivation?: { ruleId?: string; packageId?: string; expression?: string; status?: string; sourceRef?: string; inputs?: Record<string, FrozenClaim> } };
function CalculationTrace({ claim, depth = 0 }: { claim: FrozenClaim; depth?: number }) {
  const d = claim.derivation;
  return <div className="governance-entry"><strong>{claim.metric} · {claim.value} {claim.unit}</strong><small>{claim.entity} · {claim.period} · {claim.scope}</small>{d ? <details><summary>计算规则 {d.ruleId} · {d.status === 'confirmed' ? '方法已确认' : '政策待确认'}</summary><p>{d.expression}</p><small>{d.packageId} / {d.sourceRef}</small>{depth < 12 && Object.entries(d.inputs || {}).map(([variable, input]) => <div key={variable}><small>输入 {variable}</small><CalculationTrace claim={input} depth={depth + 1} /></div>)}</details> : <small>原值证据：{claim.evidenceId || '见关联依据'}</small>}</div>;
}
type AssuranceRow = { id: string; title: string; owner: string; ownerName?: string; section: string; status: string; packageId: string; sourceRef: string; knowledgeRefs: string[]; findingIds: string[]; evidenceIds: string[]; reportedPeriods: number; requiredPeriods: number; metrics: string[]; assessment: { analysis?: string; reason?: string; creditImpact?: string; nextAction?: string; review?: Record<string, string> } };
function ReportAssurance({ snap }: { snap: Snapshot }) {
  const reports = snap.artifacts.filter(a => a.kind === 'report').flatMap(a => a.versions).sort((a,b) => b.createdAt.localeCompare(a.createdAt));
  const [chosen, setChosen] = useState('');
  const report = reports.find(r => r.id === chosen) || reports[0];
  const assurance = report?.meta?.assurance?.obligationCount > 0 ? report.meta.assurance : null;
  const labels: Record<string,string> = { supported: '有证据支持，待业务复核', policy_pending: '已取证，政策待确认', gap: '存在明确缺口', not_applicable_review: '不适用申请待复核', unaddressed: '尚未完成' };
  return <section aria-label="报告业务履约清单">
    <div className="panel-head"><h3>报告业务履约与决策边界</h3>{reports.length > 0 && <label className="hint">报告版本 <select value={report?.id || ''} onChange={e => setChosen(e.target.value)}>{reports.map(r => <option value={r.id} key={r.id}>v{r.version} · {r.createdAt.slice(0, 16)}</option>)}</select></label>}</div>
    {!assurance ? <p className="governance-gap">{report ? '该历史报告没有业务履约快照；保留原始记录，不能用当前规则补写为已合规。' : '尚未交付报告。下列冻结清单将用于逐章验收；尚无记录不表示已通过。'}</p> : <>
      <p className="governance-gap">{assurance.decisionBoundary === 'research_only' ? '仅供研究复核：关键取证或政策条件未闭环，不形成完整评分、正式准入或审批额度。' : '清单已核对；业务判断和授信决定仍须人工复核。'}</p>
      <p className="hint">此清单冻结于报告 v{report.version}，后续取证与规则升级不会改写本版。需求版本 {assurance.requirementVersion} · 配置 {assurance.revisionId} · 报告摘要 {report.digest.slice(0, 12)}</p>
      <div className="audit-scorecards"><div><strong>{assurance.supported}</strong><span>有证据支持</span></div><div><strong>{assurance.gaps}</strong><span>明确缺口</span></div><div><strong>{assurance.policyPending}</strong><span>政策待确认</span></div><div><strong>{assurance.criticalOpenItems.length}</strong><span>关键条件未闭环</span></div></div>
      <div className="governance-table-wrap"><table className="governance-table"><thead><tr><th>业务必查事项</th><th>覆盖与责任</th><th>结论影响及闭环动作</th><th>规范和证据追溯</th></tr></thead><tbody>{(assurance.rows as AssuranceRow[]).map(row => <tr key={row.id}><td data-label="业务必查事项"><strong>{row.title}</strong><small>{row.id} · {row.section}</small></td><td data-label="覆盖与责任">{labels[row.status] || row.status}<small>责任：{row.ownerName || row.owner}</small>{row.metrics.length > 0 && <small>同口径期间：{row.reportedPeriods} / {row.requiredPeriods}</small>}</td><td data-label="结论影响及闭环动作">{Object.entries(row.assessment.review || {}).map(([label, value]) => <p key={label}><strong>{label}：</strong>{value}</p>)}{row.assessment.reason && <p>{row.assessment.reason}</p>}<p>{row.assessment.creditImpact}</p><p>{row.assessment.nextAction}</p></td><td data-label="规范和证据追溯"><details><summary>查看依据、分析与证据</summary><p>{row.assessment.analysis}</p><small>{row.packageId} / {row.sourceRef}</small><small>知识：{row.knowledgeRefs.join('、')}</small><small>结论：{row.findingIds.join('、') || '尚无'}</small>{row.findingIds.map(id => {
        const f = (assurance.findings || []).find((f: {id: string}) => f.id === id);
        if (!f) return null;
        let claims: FrozenClaim[] = [];
        try { claims = typeof f.claims === 'string' ? JSON.parse(f.claims) : f.claims || []; } catch { /* legacy malformed claims remain visible in the audit export */ }
        return <details key={id}><summary>{f.title} · 结论及计算链</summary><p>{f.statement}</p><small>执行：{f.execution_id} · {f.created_at}</small>{claims.filter(c => !row.metrics.length || row.metrics.includes(c.metric || '')).map((c, i) => <CalculationTrace key={i} claim={c} />)}</details>;
      })}{row.evidenceIds.map(id => {
        const e = (assurance.evidence || []).find((e: {id: string}) => e.id === id);
        return <div className="governance-entry" key={id}><strong>{e?.source_title || id}</strong><p>{e?.quote || '定位见原始依据记录'}</p><small>{e?.authority} · SHA-256 {e?.source_digest}</small><small>{typeof e?.locator === 'string' ? e.locator : JSON.stringify(e?.locator)}</small></div>;
      })}</details></td></tr>)}</tbody></table></div>
    </>}
    {!assurance && !!snap.domain?.delivery?.obligations?.length && <details><summary>任务冻结的业务清单 · {snap.domain.delivery.obligations.length} 项</summary>{snap.domain.delivery.obligations.map(o => <div className="governance-entry" key={o.id}><strong>{o.title}</strong><p>{o.instruction}</p><small>{o.owner} · {o.sourceRef}</small></div>)}</details>}
  </section>;
}

export function GovernanceAudit({ snap }: { snap: Snapshot }) {
  const rules = snap.domain?.rules ?? [];
  const untouched = rules.filter(r => r.required && r.pass + r.fail + r.notEvaluable === 0);
  const conflicts = snap.findings.flatMap(f => f.verdicts.filter(v => ['fail', 'not_evaluable'].includes(v.verdict)).map(v => ({ f, v })));
  const exceptions = snap.audit.filter(e => /denied|reject|rework|approval|requirement|permission\.|request\.answered|result\.reviewed|report\.(confirm|supersed)|failed|model_error|truncated|supervision_paused/.test(e.type));
  const pending = snap.requests.filter(r => r.status === 'PENDING');
  return <section className="governance governance-audit"><div className="panel-head"><h3>领域履约审计</h3><span className="pill tone-neutral">记录核查 · 非合规认证</span></div><FrozenPackages snap={snap} />
    <div className="audit-scorecards"><div><strong>{untouched.length}</strong><span>必检规则尚未判定</span></div><div><strong>{conflicts.length}</strong><span>冲突 / 不可判定记录</span></div><div><strong>{pending.length}</strong><span>待人工处理</span></div><div><strong>{exceptions.length}</strong><span>决策 / 授权 / 异常事件</span></div></div>
    <p className="hint">审计关注：采用哪版规范、哪些规则实际执行、哪里未闭环、谁批准变更、交付引用了哪些证据。统计覆盖所有历史判定，旧冲突需要结合返工与验收记录追踪。</p>
    <ReportAssurance snap={snap} />
    <details open><summary>规则覆盖与例外台账 · {rules.length} 项</summary><div className="governance-table-wrap"><table className="governance-table"><thead><tr><th>规范及出处</th><th>执行约束</th><th>判定覆盖</th><th>审计关注</th></tr></thead><tbody>{rules.map(r => <tr key={r.id}><td data-label="规范及出处"><strong>{r.id}</strong><small>{r.packageId} / {r.sourceRef || '未注明出处'}</small><AuthorityTag level={r.authority} /></td><td data-label="执行约束">{r.businessMeaning}<small>{r.status === 'confirmed' ? '已确认' : '待确认'} · 生效强度 {r.effectiveSeverity} · {r.required ? '必检' : '按需'} · {r.metric || r.check}</small></td><td data-label="判定覆盖">通过 {r.pass}<br />冲突 {r.fail}<br />不可判定 {r.notEvaluable}<br />不适用 {r.notApplicable ?? 0}</td><td data-label="审计关注">{r.fail ? '存在冲突，核对处置与验收' : r.notEvaluable ? '缺材料或口径，不能据此放行' : r.pass ? '有通过记录；仍需核对证据与适用范围' : r.notApplicable ? '仅有不适用记录，尚未覆盖该规则适用范围' : '未执行判定，不能视为通过'}</td></tr>)}</tbody></table></div>{!rules.length && <p className="governance-gap">没有冻结规则记录，无法开展规则覆盖审计。</p>}</details>
    <details><summary>冲突与不可判定明细 · {conflicts.length} 条</summary>{conflicts.map(({f,v}, i) => <div className="governance-entry" key={i}><strong>{v.ruleId} · {verdictLabel[v.verdict]}</strong><p>{v.detail || v.reason}</p><div className="hint">结论 {f.title} · Agent {f.role} · 执行 {f.executionId} · 依据 {v.sourceRef || rules.find(r => r.id === v.ruleId)?.sourceRef || '未记录'}</div></div>)}</details>
    <details><summary>授权、人工决策与变更链 · {exceptions.length} 条</summary>{exceptions.map(e => <div className="governance-entry" key={e.recordId}><strong>#{e.seq} {e.type}</strong><div className="hint">{e.actor.id} · {e.occurredAt}</div><pre className="governance-text">{JSON.stringify(e.payload, null, 2)}</pre></div>)}</details>
  </section>;
}
