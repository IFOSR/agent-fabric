import { useCallback, useEffect, useMemo, useState } from 'react';
import { confirmDomainItems, getDomain, setDomainPolicy } from './api';
import { Markdown } from './Markdown';
import { DomainBasis, domainNames, domainRole, readableText } from './domain-presentation';
import type { DomainView } from './types';
import { DomainBuildPanel } from './DomainBuildPanel';
import { DomainReviewPanel } from './DomainReviewPanel';
import { DomainSourceGuide } from './DomainSourceGuide';

const KIND_LABEL: Record<string, string> = {
  metric: '指标口径',
  method: '方法',
  rule: '规则说明',
  policy: '政策条款',
  snapshot: '时效数据',
  evidence: '证据规则',
  meta: '元知识',
  未分类: '未分类',
};

export function DomainKnowledge({ canManage, onDirty }: { canManage: boolean; onDirty?: (dirty: boolean) => void }) {
  const [data, setData] = useState<DomainView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<'all' | 'knowledge' | 'rule' | 'policy'>('knowledge');
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [view, setView] = useState<'chapters' | 'catalog' | 'sources'>('chapters');
  const [reviewNote, setReviewNote] = useState('');
  const [sourceChecked, setSourceChecked] = useState(false);
  const [maintenanceId, setMaintenanceId] = useState('');
  const [maintenanceAuthority, setMaintenanceAuthority] = useState<'A' | 'B' | 'C'>('B');
  const [maintenanceNote, setMaintenanceNote] = useState('');
  const [policyOpen, setPolicyOpen] = useState(false);
  const [policyDraft, setPolicyDraft] = useState<{
    primaryHosts: string;
    nonEvidenceHosts: string;
    primaryDocTypes: string;
    materialDefault: string;
  } | null>(null);

  const load = useCallback(async () => {
    try {
      setData(await getDomain());
      setError(null);
    } catch (err: any) {
      setError(err.message ?? '加载领域知识失败');
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const knowledge = useMemo(() => {
    if (!data) return [];
    const items = data.knowledge.filter((k) => k.kind !== 'policy');
    return items.filter((k) => {
      if (filter === 'rule' || filter === 'policy') return false;
      if (!query.trim()) return true;
      const q = query.trim().toLowerCase();
      return (
        k.id.toLowerCase().includes(q) ||
        k.title.toLowerCase().includes(q) ||
        (k.sourceRef ?? '').toLowerCase().includes(q) || k.text.toLowerCase().includes(q)
      );
    });
  }, [data, filter, query]);

  const policies = useMemo(() => {
    if (!data) return [];
    return data.knowledge.filter((k) => {
      if (k.kind !== 'policy') return false;
      if (filter === 'knowledge' || filter === 'rule') return false;
      if (!query.trim()) return true;
      const q = query.trim().toLowerCase();
      return k.id.toLowerCase().includes(q) || k.title.toLowerCase().includes(q) || k.text.toLowerCase().includes(q);
    });
  }, [data, filter, query]);

  const rules = useMemo(() => {
    if (!data) return [];
    return data.rules.filter((r) => {
      if (filter === 'knowledge' || filter === 'policy') return false;
      if (!query.trim()) return true;
      const q = query.trim().toLowerCase();
      return (
        r.id.toLowerCase().includes(q) ||
        (r.businessMeaning ?? '').toLowerCase().includes(q) ||
        (r.metric ?? '').toLowerCase().includes(q)
      );
    });
  }, [data, filter, query]);

  const knowledgeGroups = useMemo(() => {
    const groups = new Map<string, typeof knowledge>();
    for (const item of knowledge) {
      const key = item.kind || '未分类';
      groups.set(key, [...(groups.get(key) ?? []), item]);
    }
    return [...groups.entries()];
  }, [knowledge]);


  const openPolicy = () => {
    if (!data) return;
    setPolicyDraft({
      primaryHosts: data.authority.primaryHosts.join('\n'),
      nonEvidenceHosts: data.authority.nonEvidenceHosts.join('\n'),
      primaryDocTypes: data.authority.primaryDocTypes.join('\n'),
      materialDefault: data.authority.materialDefault,
    });
    setPolicyOpen(true);
  };

  const savePolicy = async () => {
    if (!policyDraft) return;
    setBusy(true);
    setNotice(null);
    try {
      const split = (text: string) =>
        text.split(/[\n,，]/).map((item) => item.trim()).filter(Boolean);
      const result = await setDomainPolicy({
        primaryHosts: split(policyDraft.primaryHosts),
        nonEvidenceHosts: split(policyDraft.nonEvidenceHosts),
        primaryDocTypes: split(policyDraft.primaryDocTypes),
        materialDefault: policyDraft.materialDefault,
      });
      setNotice(`判定规则已更新：A ${result.primaryHosts} 个 / 不可作证据 ${result.nonEvidenceHosts} 个，新版本 ${result.revisionId}`);
      setPolicyOpen(false);
      await load();
    } catch (err: any) {
      setError(err.message ?? '更新判定规则失败');
    } finally {
      setBusy(false);
    }
  };

  const confirm = async (status: 'confirmed' | 'pending') => {
    if (!selectedIds.length) return;
    setBusy(true);
    setNotice(null);
    try {
      const result = await confirmDomainItems(selectedIds, { status, note: reviewNote.trim() });
      setNotice(
        `已${status === 'confirmed' ? '确认' : '退回'} ${result.updated} 条，新版本 ${result.revisionId}（旧任务不受影响）`,
      );
      setSelected({});
      setSourceChecked(false);
      setReviewNote('');
      await load();
    } catch (err: any) {
      setError(err.message ?? '更新失败');
    } finally {
      setBusy(false);
    }
  };

  const maintainSource = async (patch: { authority?: 'A' | 'B' | 'C'; status?: 'pending' }) => {
    if (!maintenanceId || !maintenanceNote.trim()) return;
    setBusy(true); setNotice(null);
    try {
      await confirmDomainItems([maintenanceId], { ...patch, note: maintenanceNote.trim() });
      setNotice('来源状态已更新并保存为新版本。');
      setMaintenanceNote(''); await load();
    } catch (err) { setError(err instanceof Error ? err.message : '来源更新失败'); }
    finally { setBusy(false); }
  };

  if (!data) return <div className="empty">{error || '正在加载领域知识…'}</div>;
  const names = domainNames(data);
  const pendingItems = [
    ...data.knowledge.filter(k => k.status === 'pending').map(k => ({ id: k.id, title: k.title, category: k.kind === 'policy' ? '政策条款' : '知识依据', source: k.sourceRef })),
    ...data.rules.filter(r => r.status === 'pending').map(r => ({ id: r.id, title: r.businessMeaning || '未命名规则', category: '检查规则', source: r.sourceRef })),
  ];
  const selectedIds = pendingItems.filter(item => selected[item.id]).map(item => item.id);
  const allSelected = pendingItems.length > 0 && selectedIds.length === pendingItems.length;
  return <div className="domain-page domain-readable">
    <header className="domain-intro">
      <h2>领域资产</h2>
      <p>这里保存业务场景使用的知识、规则和交付要求。可以按章节查看依据，修改并校验内容，或核对尚未确认的来源。</p>
      <div className="domain-intro-facts"><span>{data.counts.knowledge} 条知识</span><span>{data.counts.rules} 条规则</span><span>{pendingItems.length} 项来源待确认</span><span>更新只用于新任务，已有任务保留原版本</span></div>
      <DomainSourceGuide authority={data.authority} canManage={canManage} />
    </header>
    {error && <div className="banner error" role="alert">{error}<p>请在「构建与校验」中查看问题、修订并重新提交。</p></div>}
    {notice && <div className="banner info" role="status">{notice}</div>}
    <DomainReviewPanel canManage={canManage} request={0} onSaved={load} onDirty={onDirty}
      packages={data.packages.map(p => p.id)} initialValidation={data.validation} />
    <nav className="domain-content-nav" aria-label="领域资产内容">
      {([['chapters', '章节与规则'], ['catalog', '知识与规则目录'], ['sources', `待确认来源 · ${pendingItems.length}`]] as const).map(([id, name]) =>
        <button type="button" key={id} className={view === id ? 'is-active' : ''} aria-pressed={view === id} onClick={() => { setView(id); setSelected({}); setSourceChecked(false); }}>{name}</button>)}
    </nav>
    {view === 'chapters' && <DomainBuildPanel data={data} />}
    {view === 'catalog' && <section className="domain-section" aria-label="知识与规则目录">
      <h3>知识与规则目录</h3><p className="hint">这是全部可查阅内容，不表示每项都需要管理员复核。需要核对来源的条目集中在「待确认来源」。</p>
      <div className="domain-toolbar">
        {(['knowledge', 'rule', 'policy', 'all'] as const).map(item => <button key={item} className={`domain-filter ${filter === item ? 'active' : ''}`} onClick={() => setFilter(item)}>{item === 'knowledge' ? '知识与口径' : item === 'rule' ? '检查规则' : item === 'policy' ? '政策条款' : '全部内容'}</button>)}
        <input aria-label="搜索领域资产" className="domain-search" placeholder="搜索名称、业务内容或来源" value={query} onChange={e => setQuery(e.target.value)} />
      </div>
      {knowledgeGroups.map(([kind, items]) => <section className="domain-catalog-group" key={kind}><h4>{KIND_LABEL[kind] || kind}<span>{items.length} 条</span></h4>{items.map(k => <DomainBasis key={k.id} id={k.id} data={data} category="知识" />)}</section>)}
      {policies.length > 0 && <section className="domain-catalog-group"><h4>政策条款<span>{policies.length} 条</span></h4>{policies.map(k => <DomainBasis key={k.id} id={k.id} data={data} category="政策" />)}</section>}
      {rules.length > 0 && <section className="domain-catalog-group"><h4>检查规则<span>{rules.length} 条</span></h4>{rules.map(r => <DomainBasis key={r.id} id={r.id} data={data} category="规则" />)}</section>}
      {!knowledge.length && !policies.length && !rules.length && <p className="empty">没有找到匹配内容，请尝试其他关键词。</p>}
      {data.skills.length > 0 && <details className="domain-explainer"><summary>执行技能 · {data.skills.length} 项</summary><p className="hint">供执行角色使用的工作方法，通常无需逐项进行来源确认。</p>{data.skills.map(skill => <details className="domain-basis" key={skill.id}><summary>{skill.name}</summary><div className="domain-basis-body"><p>{skill.description}</p><p>使用角色：{skill.roles.map(r => domainRole(data, r)).join('、') || '全部角色'}</p><Markdown text={readableText(skill.text, names)} /></div></details>)}</details>}
    </section>}
    {view === 'sources' && <section className="domain-section" aria-label="待确认来源">
      <h3>待确认来源</h3>
      <p>请核对下列条目的原始文件是否真实、引用版本是否有效、条款是否适用于当前业务。展开名称可查看内容和出处，再勾选已核对的条目。</p>
      <p className="hint">若发现阈值或业务口径冲突，先到「构建与校验」修订内容。不能通过来源确认绕过校验。</p>
      {pendingItems.length === 0 && <p className="empty">当前没有待确认的来源。</p>}
      {canManage && pendingItems.length > 0 && <div className="domain-source-bulk">
        <label className="domain-source-select"><input type="checkbox" checked={allSelected} disabled={busy}
          ref={el => { if (el) el.indeterminate = selectedIds.length > 0 && !allSelected; }}
          onChange={e => {
            setSelected(e.target.checked ? Object.fromEntries(pendingItems.map(item => [item.id, true])) : {});
            setSourceChecked(false);
          }} />全选待确认来源</label>
        <span role="status">已选 {selectedIds.length} / {pendingItems.length} 项</span>
      </div>}
      {pendingItems.map(item => <article className="domain-source-item" key={item.id}>
        {canManage && <label className="domain-source-select"><input type="checkbox" disabled={busy} aria-label={`选择${item.title}`} checked={!!selected[item.id]} onChange={e => { const checked = e.target.checked; setSelected(v => ({ ...v, [item.id]: checked })); setSourceChecked(false); }} />核对后选择</label>}
        <DomainBasis id={item.id} data={data} category={item.category} />
        <p className="hint">来源：{readableText(item.source || '未登记来源，需补充后再确认', names)}</p>
      </article>)}
      {canManage && pendingItems.length > 0 && <div className="domain-source-confirm">
        <h4>记录来源确认 · 已选 {selectedIds.length} 项</h4>
        <label className="domain-review-field">确认依据<textarea aria-label="确认依据" rows={3} value={reviewNote} placeholder="填写核对过的文件、有效版本、条款位置及适用范围。" onChange={e => { setReviewNote(e.target.value); setSourceChecked(false); }} /></label>
        <label className="domain-review-confirm"><input type="checkbox" checked={sourceChecked} disabled={!selectedIds.length || !reviewNote.trim()} onChange={e => setSourceChecked(e.target.checked)} />已核对所选条目的来源、版本及适用范围</label>
        <div className="domain-admin-actions"><button className="btn primary" disabled={busy || !sourceChecked || !selectedIds.length || !reviewNote.trim()} onClick={() => void confirm('confirmed')}>确认来源并校验保存</button></div>
        <p className="hint">服务端仍会检查业务一致性；通过后生成新版本，已有任务保留原来的来源状态。</p>
      </div>}
      {canManage && <details className="domain-explainer"><summary>来源等级判定设置</summary><p>调整一手来源域名、文件类型与上传材料默认等级。修改需要通过同一版本校验。</p><button className="btn" onClick={openPolicy}>编辑来源判定规则</button></details>}
      {canManage && <details className="domain-explainer"><summary>更正条目来源等级或退回待确认</summary>
        <p>发现已登记的来源等级或确认状态有误时，在这里记录更正依据。修改仍需通过业务场景校验。</p>
        <label className="domain-review-field">选择条目<select value={maintenanceId} onChange={e => setMaintenanceId(e.target.value)}><option value="">请选择知识或规则</option>{[...data.knowledge.map(k => ({ id: k.id, title: k.title })), ...data.rules.map(r => ({ id: r.id, title: r.businessMeaning || '未命名规则' }))].map(item => <option key={item.id} value={item.id}>{item.title}</option>)}</select></label>
        {maintenanceId && <DomainBasis id={maintenanceId} data={data} category="条目" />}
        <label className="domain-review-field">更正依据<textarea aria-label="更正依据" value={maintenanceNote} onChange={e => setMaintenanceNote(e.target.value)} rows={3} /></label>
        <label className="domain-review-field">新的来源等级<select value={maintenanceAuthority} onChange={e => setMaintenanceAuthority(e.target.value as 'A' | 'B' | 'C')}><option value="A">A 级 · 一手来源</option><option value="B">B 级 · 整理来源</option><option value="C">C 级 · 线索</option></select></label>
        <div className="domain-admin-actions"><button className="btn" disabled={busy || !maintenanceId || !maintenanceNote.trim()} onClick={() => void maintainSource({ authority: maintenanceAuthority })}>更正等级并校验保存</button><button className="btn" disabled={busy || !maintenanceId || !maintenanceNote.trim()} onClick={() => void maintainSource({ status: 'pending' })}>退回待确认并校验保存</button></div>
      </details>}
      {canManage && policyOpen && policyDraft && (
        <section className="domain-section domain-policy-editor">
          <h3>
            编辑 A/B/C 判定规则 <span className="hint">每行一个；保存后生成新版本，只影响之后创建的任务</span>
          </h3>
          <div className="domain-policy-form">
            <label>
              <span>A 级来源域名</span>
              <textarea
                rows={7}
                value={policyDraft.primaryHosts}
                onChange={(event) =>
                  setPolicyDraft({ ...policyDraft, primaryHosts: event.target.value })
                }
              />
            </label>
            <label>
              <span>不可作为证据的域名</span>
              <textarea
                rows={7}
                value={policyDraft.nonEvidenceHosts}
                onChange={(event) =>
                  setPolicyDraft({ ...policyDraft, nonEvidenceHosts: event.target.value })
                }
              />
            </label>
            <label>
              <span>一手文件类型（关键词）</span>
              <textarea
                rows={4}
                value={policyDraft.primaryDocTypes}
                onChange={(event) =>
                  setPolicyDraft({ ...policyDraft, primaryDocTypes: event.target.value })
                }
              />
            </label>
            <label>
              <span>普通上传材料默认等级</span>
              <select
                value={policyDraft.materialDefault}
                onChange={(event) =>
                  setPolicyDraft({ ...policyDraft, materialDefault: event.target.value })
                }
              >
                <option value="A">A</option>
                <option value="B">B</option>
                <option value="C">C</option>
              </select>
            </label>
          </div>
          <div className="domain-admin-actions">
            <button className="btn primary" disabled={busy} onClick={() => void savePolicy()}>
              保存判定规则
            </button>
            <button className="btn ghost" disabled={busy} onClick={() => setPolicyOpen(false)}>
              取消
            </button>
          </div>
        </section>
      )}

    </section>}
    <details className="domain-trace">
      <summary>版本与来源追溯</summary>
      <p>业务场景保存版本：<code>{data.revisionId}</code>。每次校验通过并保存后生成；完整历史在「版本历史」中查看。</p>
      {data.build && <>
        <p>构建方案版本：{data.build.plan.version}。标识来源包的构建方案，不是领域知识的保存版本。</p>
        <details><summary>来源方案说明与历史处置记录</summary><p>{data.build.plan.scope}</p><p>{data.build.plan.authorization}</p><p className="hint">以下是来源包的历史处理说明，是否允许保存以当前校验结果为准。</p>
          {data.build.plan.issues.map(item => <details className="domain-basis" key={item.id}><summary>{item.message}</summary><div className="domain-basis-body"><p>历史说明：{readableText(item.resolution || '尚无处理记录', names)}</p><p>出处：{item.sources.join('；')}</p><code>{item.id}</code></div></details>)}
        </details>
      </>}
      <h4>来源领域包</h4><ul>{data.packages.map(p => <li key={p.id}><code>{p.id}</code> · {p.version}<details><summary>来源摘要</summary><code>{p.digest}</code></details></li>)}</ul>
    </details>
  </div>;
}
