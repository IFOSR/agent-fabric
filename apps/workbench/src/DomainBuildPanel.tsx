import { useState } from 'react';
import { ApiError, applyScenarioDraft, stageDomainBuild } from './api';
import type { DomainBuild, ScenarioPreview } from './types';

type Problem = { code: string; pointer: string; message: string; severity: string };
const outputLabels: Record<string, string> = { answer: '问答', calculation: '计算', material_check: '材料检查', document: '文档', analysis: '分析' };

export function DomainBuildPanel({ build, packages, canManage, onApplied }: {
  build?: DomainBuild | null; packages: string[]; canManage: boolean; onApplied: () => Promise<void>;
}) {
  const [references, setReferences] = useState(packages.join(', '));
  const [preview, setPreview] = useState<ScenarioPreview | null>(null);
  const [failedBuild, setFailedBuild] = useState<DomainBuild | null>(null);
  const [issues, setIssues] = useState<Problem[]>([]);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const shown = failedBuild ?? preview?.build ?? build;
  async function prepare() {
    setBusy(true); setMessage(''); setPreview(null); setFailedBuild(null); setIssues([]);
    try {
      const result = await stageDomainBuild(references.split(/[,，\n]/).map(s => s.trim()).filter(Boolean));
      setPreview(result); setIssues(result.validation.issues);
      setMessage(result.applicable ? '预检通过，草稿等待启用。当前生效版本尚未改变。' : '预检未通过，请处理下列问题后重新构建。当前生效版本保持有效。');
    } catch (err) {
      if (err instanceof ApiError && err.details && typeof err.details === 'object') {
        const detail = err.details as { build?: DomainBuild; issues?: Problem[] };
        setFailedBuild(detail.build ?? null); setIssues(detail.issues ?? []);
      }
      setMessage(err instanceof Error ? err.message : '构建失败，请重试');
    } finally { setBusy(false); }
  }
  async function apply() {
    if (!preview?.applicable) return;
    setBusy(true);
    try {
      await applyScenarioDraft(preview.draftId, preview.draftSeq, preview.previewDigest);
      setPreview(null); setFailedBuild(null); setIssues([]);
      setMessage('新构建已启用；已有任务继续使用原冻结版本。');
      await onApplied();
    } catch (err) { setMessage(err instanceof Error ? err.message : '启用失败，请重新预检'); }
    finally { setBusy(false); }
  }
  return <section className="domain-section domain-build-panel" aria-label="构建依据与问题处理">
    <h3>构建依据与问题处理</h3>
    {shown ? <>
      <p><strong>{failedBuild ? '未通过的候选构建' : preview ? '待启用草稿' : '已冻结的有效范围'} · {shown.plan.version}</strong></p>
      <p>{shown.plan.scope}</p>
      <div className="domain-table-wrap"><table className="domain-table">
        <thead><tr><th>保留模块</th><th>可承担角色 / 能力</th><th>规则与验收依据</th></tr></thead>
        <tbody>{shown.retainedModules.map(m => <tr key={m.id}>
          <td>{m.title}<br /><code>{m.id}</code></td>
          <td>{m.roles.join('、')}{m.requiresIndependentReview && <><br />要求独立复核</>}<br />{m.outputs.map(o => outputLabels[o] ?? o).join('、')}</td>
          <td>{[...m.knowledgeRefs, ...m.ruleRefs, ...m.standardRefs].join('、')}<br />依赖：{m.dependsOn.join('、') || '无'}</td>
        </tr>)}</tbody>
      </table></div>
      {shown.plan.issues.map(item => <details className="domain-build-issue" key={item.id}>
        <summary><strong>{({ open: '待处理', excluded: '已排除', resolved: '已修订' } as Record<string, string>)[item.status] ?? item.status}</strong> · {item.message}</summary>
        <p>问题：{item.id} · 涉及模块：{item.modules.join('、')} · 资产：{item.assetRefs.join('、')}</p>
        <p>出处：{item.sources.join('；')}</p>
        <p>处置：{item.resolution || '尚未处理，不能启用'}</p>
      </details>)}
      {Object.keys(shown.excludedModules).length > 0 && <p>排除模块：{Object.entries(shown.excludedModules).map(([id, reason]) => `${id}（${reason}）`).join('；')}</p>}
      <details><summary>范围授权、原始资产与版本追溯</summary>
        <p>{shown.plan.authorization}</p>
        <p>构建定义：<code>packages/{shown.plan.packageId}/{shown.plan.sourceFile}</code></p>
        <p>来源摘要：<code>{shown.catalogDigest}</code></p>
        <p>有效依据摘要：<code>{shown.effectiveDigest || '候选尚未冻结'}</code></p>
        <p>{shown.omittedAssets.length} 项原始资产保留于构建记录，本次不启用。</p>
        <ul>{shown.omittedAssets.map((a, i) => <li key={`${a.kind}-${a.asset.id}-${i}`}>{a.asset.id} · {a.asset.packageId} · {a.asset.sourceRef || a.reason}</li>)}</ul>
      </details>
    </> : <p>当前版本尚未采用模块构建契约。可通过领域包构建范围明确的新版本。</p>}
    {canManage && <details>
      <summary>重新构建与启用</summary>
      <p>修订来源包中的规则或 build.yaml 问题记录后重新预检。排除需填写状态 excluded、原因与范围授权；有依赖的模块、模板和标准会同步退出有效范围。预检不会启用新版本。</p>
      <label htmlFor="domain-build-packages">领域包（多个包用逗号分隔）</label>
      <input id="domain-build-packages" className="domain-search" value={references} disabled={busy} onChange={e => { setReferences(e.target.value); setPreview(null); }} />
      <div className="domain-admin-actions">
        <button className="btn" type="button" disabled={busy || !references.trim()} onClick={() => void prepare()}>{busy ? '处理中…' : '构建预检'}</button>
        {preview?.applicable && <button className="btn primary" type="button" disabled={busy} onClick={() => void apply()}>启用已预检版本</button>}
      </div>
    </details>}
    {message && <p role="status">{message}</p>}
    {issues.length > 0 && <ul>{issues.map((item, i) => <li key={i}>{item.severity === 'error' ? '阻止启用' : '提示'} · {item.message} <code>{item.pointer}</code> [{item.code}]</li>)}</ul>}
  </section>;
}
