import { useEffect, useId, useState } from 'react';
import { ApiError, applyScenarioDraft, correctDomainReview, openDomainReview, stageDomainBuild } from './api';
import { Markdown } from './Markdown';
import { DomainIssueDetails, ValidationDetails } from './DomainIssueDetails';
import { domainAdapter } from '@af/domain-adapter';
const ScoreGapGuide = domainAdapter.ScoreGapGuide;
import type { DomainAnswer, DomainDecisionOption, DomainFieldChange, DomainReviewDraft, ScenarioPreview } from './types';

function MarkdownField({ label, value, changed, busy, update }: {
  label: string; value: string; changed: boolean; busy: boolean; update: (value: string) => void;
}) {
  const [editing, setEditing] = useState(false);
  const labelId = useId();
  return <div className="domain-review-field domain-markdown-field">
    <div className="domain-markdown-toolbar">
      <span id={labelId}>{label}</span>{changed && <span className="domain-review-changed">已修改</span>}
      <button className="btn" type="button" disabled={busy} onClick={() => setEditing(v => !v)}>
        {editing ? '查看排版' : '编辑原文'}
      </button>
    </div>
    {editing
      ? <textarea aria-labelledby={labelId} rows={10} disabled={busy} value={value} onChange={e => update(e.target.value)} />
      : <div role="region" aria-labelledby={labelId} className="domain-markdown-preview" tabIndex={0}>
        {value.trim() ? <Markdown text={value} /> : <p className="hint">暂无内容，可点击「编辑原文」补充。</p>}
      </div>}
  </div>;
}

function DecisionQuestion({ title, options, answer, recorded, busy, onAnswer, threshold, scoreEvidence, details }: {
  title: string; options: DomainDecisionOption[]; answer?: DomainAnswer; recorded?: { choice?: string; note: string };
  threshold?: boolean; busy: boolean; onAnswer: (a: DomainAnswer) => void;
  details: React.ReactNode; scoreEvidence?: DomainReviewDraft['editable']['knowledge'];
}) {
  const name = useId();
  const prior = recorded?.choice;
  const selected = answer?.choice ?? prior ?? '';
  const custom = answer?.text ?? (prior === 'custom' ? recorded?.note : '') ?? '';
  return <fieldset className="domain-choice" disabled={busy}><legend>{title}</legend>
    {scoreEvidence && <ScoreGapGuide entries={scoreEvidence} />}
    {details}
    <p>{options.length ? '选择本场景采用的口径。' : '请直接填写本场景采用的口径。'}</p>
    {options.map((opt, idx) => <div key={opt.key} className="domain-choice-row">
      <input id={`${name}-${idx}`} type="radio" name={name} value={opt.key} checked={selected === opt.key} onChange={() => onAnswer({ choice: opt.key, text: custom })} />
      <div className="domain-choice-body"><label htmlFor={`${name}-${idx}`}><strong>{opt.title}</strong></label>
        <Markdown text={scoreEvidence && opt.key === 'recorded' ? opt.content.replaceAll('not_evaluable', '无法判定').replaceAll('相应边界 fixture 固定验证无法判定。', '边界测试也按“无法判定”检查。') : opt.content} />{opt.source && <small>来源：{opt.source}</small>}</div>
    </div>)}
    {options.length > 0 && <label className="domain-choice-row"><input type="radio" name={name} checked={selected === 'custom'} onChange={() => onAnswer({ choice: 'custom', text: custom })} />
      <strong>{options.length > 1 ? '以上都不对，我来填写' : '使用其他口径'}</strong></label>}
    {(!options.length || selected === 'custom') && <label className="domain-review-field">正确口径<textarea rows={3} maxLength={4000} value={custom}
      placeholder={scoreEvidence ? "写明要补的指标、具体条件和处理方式。若只补一项，也请说明其他缺口是否继续暂不评分。" : threshold ? "例如：≥ 75（单位沿用原规则）" : "直接写出应采用的规则或适用条件。"} onChange={e => onAnswer({ choice: 'custom', text: e.target.value })} /></label>}
    {recorded && !answer && <p className="hint">此口径已在草稿中确认。</p>}
  </fieldset>;
}

export function DomainReviewPanel({ canManage, request, onSaved, onDirty, packages = [], initialValidation }: {
  canManage: boolean; request: number; onSaved: () => Promise<void>; onDirty?: (dirty: boolean) => void;
  packages?: string[]; initialValidation?: ScenarioPreview['validation'] | null;
}) {
  const [draft, setDraft] = useState<DomainReviewDraft | null>(null);
  const [changes, setChanges] = useState<Record<string, DomainFieldChange>>({});
  const [answers, setAnswers] = useState<Record<string, DomainAnswer>>({});
  const [validation, setValidation] = useState<ScenarioPreview['validation'] | null>(null);
  const [selectedIssue, setSelectedIssue] = useState('');
  const [asset, setAsset] = useState('delivery:');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  const dirty = Object.keys(changes).length > 0 || Object.keys(answers).length > 0;
  async function rebuild() {
    setBusy(true); setError(''); setMessage('');
    try {
      await stageDomainBuild(packages);
      startReview(await openDomainReview());
      setMessage('已从更新后的来源生成修订草稿并完成检查。请在下方处理问题，通过校验后再保存。');
    } catch (err) { setError(err instanceof Error ? err.message : '构建失败'); }
    finally { setBusy(false); }
  }
  useEffect(() => { onDirty?.(dirty); return () => onDirty?.(false); }, [dirty, onDirty]);
  function receive(result: DomainReviewDraft) {
    setDraft(result); setValidation(result.validation); setChanges({});
  }
  function startReview(result: DomainReviewDraft) {
    receive(result); setAnswers({});
    const problems = result.editable.buildReport?.plan.issues ?? [];
    const first = problems.find(p => result.validation.issues.some(e => e.severity === 'error' && e.pointer === `/build/issues/${p.id}`));
    setSelectedIssue(first?.id ?? result.thresholdQuestions?.[0]?.id ?? '');
    const k = result.editable.knowledge.find(k => first?.assetRefs.includes(k.id));
    const r = result.editable.rules.find(r => first?.assetRefs.includes(r.id));
    setAsset(k ? `knowledge:${k.id}` : r ? `rules:${r.id}` : 'delivery:');
  }
  async function open() {
    setBusy(true); setError(''); setMessage('');
    try { startReview(await openDomainReview()); }
    catch (err) { setError(err instanceof Error ? err.message : '无法打开修订草稿'); }
    finally { setBusy(false); }
  }
  useEffect(() => { if (request > 0) void open(); }, [request]);
  async function validate() {
    if (!draft) return;
    setBusy(true); setError(''); setMessage('');
    try {
      const result = await correctDomainReview(draft.draftId, draft.seq, Object.values(changes),
        Object.entries(answers).map(([id, a]) => ({ id, choice: a.choice, text: a.choice === 'custom' ? a.text.trim() : undefined, confirmed: true })));
      receive(result); setAnswers({});
      const next = result.editable.buildReport?.plan.issues.find(i => result.validation.issues.some(e => e.pointer === `/build/issues/${i.id}` && e.severity === 'error'));
      if (next || result.thresholdQuestions?.length) setSelectedIssue(next?.id ?? result.thresholdQuestions![0].id);
      else if (result.thresholdQuestions?.every(g => g.id !== selectedIssue) && !result.editable.buildReport?.plan.issues.some(i => i.id === selectedIssue)) setSelectedIssue('');
      setMessage(result.validation.ok ? '校验通过，可以保存新版本。' : next ? '选择已记入草稿，请继续处理待确认的问题。' : '草稿已校验，请处理剩余问题。');
    } catch (err) { setError(err instanceof Error ? err.message : '校验失败'); }
    finally { setBusy(false); }
  }
  async function save() {
    if (!draft || dirty || !validation?.ok) return;
    setBusy(true); setError('');
    try {
      await applyScenarioDraft(draft.draftId, draft.seq, draft.preview.previewDigest);
      setDraft(null); setValidation(null); setMessage('新领域知识版本已保存并生效。历史版本和旧任务保留。');
      await onSaved();
    } catch (err) {
      setError(err instanceof Error ? err.message : '保存失败');
      if (err instanceof ApiError && err.details && typeof err.details === 'object' && 'issues' in err.details) {
        setValidation(err.details as ScenarioPreview['validation']);
      }
    } finally { setBusy(false); }
  }
  const items = draft?.editable.buildReport?.plan.issues ?? [];
  const thresholds = draft?.thresholdQuestions ?? [];
  const threshold = thresholds.find(i => i.id === selectedIssue);
  const questions = [...items, ...thresholds];
  const issue = questions.find(i => i.id === selectedIssue);
  const assets = draft ? [
    { key: 'delivery:', label: '交付指引', id: '' },
    ...draft.editable.knowledge.map(k => ({ key: `knowledge:${k.id}`, label: k.title, id: k.id })),
    ...draft.editable.rules.map(r => ({ key: `rules:${r.id}`, label: r.businessMeaning || r.id, id: r.id })),
  ] : [];
  const incomplete = Object.values(answers).some(a => a.choice === 'custom' && !a.text.trim());
  const [kind, ...idParts] = asset.split(':');
  const id = idParts.join(':');
  const record = kind === 'knowledge' ? draft?.editable.knowledge.find(k => k.id === id)
    : kind === 'rules' ? draft?.editable.rules.find(r => r.id === id) : draft?.editable.delivery;
  const fields = kind === 'knowledge' ? [['title', '名称'], ['text', '知识内容'], ['sourceRef', '来源与条款']]
    : kind === 'rules' ? [['businessMeaning', '业务含义与适用范围'], ['sourceRef', '来源与条款'],
      ...(record && 'check' in record && record.check === 'threshold' ? [['metric', '指标'], ['op', '比较条件'], ['value', '阈值'], ['unit', '单位']] : []),
      ...(record && 'check' in record && record.check === 'formula' ? [['expr', '计算公式']] : [])]
    : [['instructions', '交付指引']];
  const errors = validation?.issues.filter(i => i.severity === 'error') ?? [];
  const otherErrors = errors.filter(e => !items.some(i => e.pointer === `/build/issues/${i.id}`)
    && !(e.code === 'BUSINESS_THRESHOLD_CONFLICT' && thresholds.some(g => g.ruleIds.some(r => e.pointer === `/rules/${r}`))));
  const editDiagnostic = (assetKey:string) => {
    setSelectedIssue(''); setAsset(assetKey);
    requestAnimationFrame(()=>document.querySelector<HTMLElement>('.domain-review-step select')?.focus());
  };
  const readyToSave = !dirty && !!validation?.ok;
  const recordedReview = issue && !errors.some(e => e.pointer === `/build/issues/${issue.id}`) ? draft?.editable.domainIssueReviews?.[issue.id] : undefined;
  return <section className="domain-section domain-review" aria-label="领域知识修订">
    <div className="domain-section-heading"><h3>构建与校验</h3><span>修订 → 校验 → 保存版本</span></div>
    <p>修改现有知识或规则后，先核对业务口径，再提交校验。只有校验通过的内容才能保存为新版本。</p>
    {!draft && initialValidation && !initialValidation.ok && <p className="domain-review-status has-errors" role="status">当前有 {initialValidation.errorCount} 项问题需要处理。打开修订后可查看原因、涉及内容和修改位置。</p>}
    {!draft && canManage && <div className="domain-workflow-start">
      <div><h4>修改现有知识与规则</h4><p>直接修订当前内容，或继续上次尚未保存的草稿。</p><button className="btn primary" disabled={busy} onClick={() => void open()}>{busy ? '正在检查…' : '检查并修订当前领域知识'}</button></div>
      <div><h4>来源资料更新后重新构建</h4><p>仅在来源领域包已更新、需要重新生成知识与规则时使用。构建完成后立即进入同一校验流程。</p><button className="btn" disabled={busy || !packages.length} onClick={() => void rebuild()}>重新构建并检查</button></div>
    </div>}
    {!canManage && <p className="hint">发现业务口径问题请联系场景管理员修订并校验。</p>}
    {message && <p role="status">{message}</p>}
    {error && <p className="banner error" role="alert">{error}</p>}
    {draft && <>
      <div className={`domain-review-status ${dirty || errors.length ? 'has-errors' : ''}`} role="status">
        <strong>{dirty ? '内容已修改，需要重新校验' : errors.length ? `校验未通过 · ${errors.length} 项问题` : '校验通过'}</strong>
        <span>当前为修订草稿，尚未生成正式版本。</span>
      </div>
      {otherErrors.length > 0 && <ValidationDetails errors={otherErrors} e={draft.editable} onEdit={editDiagnostic} />}
      {questions.length > 0 && <label className="domain-review-field">选择要处理的问题
        <select disabled={busy} value={selectedIssue} onChange={e => { setSelectedIssue(e.target.value); setError(''); }}>
          <option value="">浏览或编辑全部内容</option>{questions.map(i => <option key={i.id} value={i.id}>{i.message}</option>)}
        </select></label>}
      {issue ? <DecisionQuestion key={issue.id} title={issue.message} threshold={!!threshold} options={threshold?.options ?? draft.decisionOptions?.[issue.id] ?? []}
        details={<DomainIssueDetails issue={issue} e={draft.editable} />}
        scoreEvidence={'assetRefs' in issue && domainAdapter.isScoreIssue(issue.id)
          ? draft.editable.knowledge.filter(k => issue.assetRefs.includes(k.id)) : undefined}
        busy={busy} answer={answers[issue.id]} recorded={threshold ? undefined : recordedReview} onAnswer={a => { setAnswers(prev => ({ ...prev, [issue.id]: a })); setMessage(''); setError(''); }} />
        : <section className="domain-review-step"><h4>修改实际内容</h4>
      <label className="domain-review-field">选择要修改的条目
        <select disabled={busy} value={asset} onChange={e => setAsset(e.target.value)}>{assets.map(a => <option key={a.key} value={a.key}>{a.label}</option>)}</select>
      </label>
      {record && fields.map(([field, label]) => {
        const key = `${asset}:${field}`;
        const original = (record as unknown as Record<string, string | number>)[field] ?? '';
        const value = changes[key]?.value ?? original;
        const update = (next: string) => {
          const converted = field === 'value' ? Number(next) : next;
          setChanges(v => { const copy = { ...v }; if (converted === original) delete copy[key]; else copy[key] = { kind: kind as DomainFieldChange['kind'], id, field, value: converted }; return copy; });
          setMessage(''); setError('');
          setAnswers(v => Object.fromEntries(Object.entries(v).filter(([issueId]) =>
            kind !== 'delivery' && !items.some(i => i.id === issueId && i.assetRefs.includes(id)) && !thresholds.some(g => g.id === issueId && g.ruleIds.includes(id)))));
        };
        if (field === 'text' || field === 'instructions') {
          return <MarkdownField key={key} label={label} value={String(value)} changed={!!changes[key]} busy={busy} update={update} />;
        }
        return <label className="domain-review-field" key={key}>{label}{changes[key] && <span className="domain-review-changed">已修改</span>}
          {field === 'businessMeaning'
            ? <textarea aria-label={label} disabled={busy} rows={3} value={value} onChange={e => update(e.target.value)} />
            : <input aria-label={label} disabled={busy} type={field === 'value' ? 'number' : 'text'} step={field === 'value' ? 'any' : undefined} value={value} onChange={e => update(e.target.value)} />}
        </label>;
      })}</section>}
      <section className="domain-review-step"><h4>校验与保存</h4>
        <p className="hint">{readyToSave ? '草稿已通过校验。保存后生成新版本，已有任务仍保留原版本。'
          : issue ? '选择只写入草稿；全部问题校验通过后，可以保存新版本。' : '提交校验只更新草稿。'}</p>
        <div className="domain-review-actions">
          <button className={readyToSave ? 'btn' : 'btn primary'} disabled={busy || incomplete || (!!issue && !dirty)} onClick={() => void validate()}>{issue ? '采用并校验' : '提交修改并重新校验'}</button>
          <button className={readyToSave ? 'btn primary' : 'btn'} disabled={busy || !readyToSave} onClick={() => void save()}>保存新版本</button>
        </div>
      </section>
    </>}
  </section>;
}
