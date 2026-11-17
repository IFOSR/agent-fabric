import { useCallback, useEffect, useMemo, useState } from 'react';
import { confirmDomainItems, getDomain, setDomainPolicy } from './api';
import { Markdown } from './Markdown';
import type { DomainView } from './types';
import { roleLabel } from './components';
import { DomainBuildPanel } from './DomainBuildPanel';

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

const AUTHORITY_HINT: Record<string, string> = {
  A: '一手可复核：交易所/监管/政府统计/年报披露平台，或声明了一手来源链接的上传件',
  B: '机构整理/媒体/协会/公司官网：可溯源到文件与条款，需人工确认后才可阻断',
  C: '线索：搜索页、社区、客户上传件（无来源声明）；永不参与阻断',
};

function AuthorityBadge({ level }: { level: string }) {
  return (
    <span className={`authority-badge level-${level.toLowerCase()}`} title={AUTHORITY_HINT[level] ?? ''}>
      {level} 级
    </span>
  );
}

export function DomainKnowledge({ canManage }: { canManage: boolean }) {
  const [data, setData] = useState<DomainView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<'all' | 'knowledge' | 'rule' | 'policy'>('knowledge');
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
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
      if (filter === 'rule') return false;
      if (!query.trim()) return true;
      const q = query.trim().toLowerCase();
      return (
        k.id.toLowerCase().includes(q) ||
        k.title.toLowerCase().includes(q) ||
        (k.sourceRef ?? '').toLowerCase().includes(q)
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
      return k.id.toLowerCase().includes(q) || k.title.toLowerCase().includes(q);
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

  const selectedIds = Object.keys(selected).filter((id) => selected[id]);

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

  const setAuthority = async (ids: string[], authority: 'A' | 'B' | 'C') => {
    if (!ids.length) return;
    setBusy(true);
    setNotice(null);
    try {
      const result = await confirmDomainItems(ids, { authority });
      setNotice(`已将 ${result.updated} 条改为 ${authority} 级，新版本 ${result.revisionId}`);
      setSelected({});
      await load();
    } catch (err: any) {
      setError(err.message ?? '更新等级失败');
    } finally {
      setBusy(false);
    }
  };

  const confirm = async (status: 'confirmed' | 'pending') => {
    if (!selectedIds.length) return;
    setBusy(true);
    setNotice(null);
    try {
      const result = await confirmDomainItems(selectedIds, { status });
      setNotice(
        `已${status === 'confirmed' ? '确认' : '退回'} ${result.updated} 条，新版本 ${result.revisionId}（旧任务不受影响）`,
      );
      setSelected({});
      await load();
    } catch (err: any) {
      setError(err.message ?? '更新失败');
    } finally {
      setBusy(false);
    }
  };

  const ruleSummary = (rule: DomainView['rules'][number]) => {
    if (rule.check === 'threshold') {
      return `${rule.metric} ${rule.op} ${rule.value}${rule.unit ? ` ${rule.unit}` : ''}`;
    }
    if (rule.check === 'formula') return rule.expr || '公式复算';
    return rule.assert === 'evidence_locator' ? '证据必须带原文定位' : '证据等级不得低于要求';
  };

  if (error) return <div className="empty">{error}</div>;
  if (!data) return <div className="empty">正在加载领域知识…</div>;

  return (
    <div className="domain-page">
      <header className="domain-overview">
        <div className="domain-overview-main">
          <span className="domain-overview-eyebrow">当前业务场景</span>
          <h2>领域资产</h2>
          <p>查看当前任务会使用的知识、规则与政策。调整后只影响新建任务。</p>
          <div className="domain-overview-version">
            <span>生效版本</span>
            <code>{data.revisionId.slice(0, 12)}</code>
            <span className="domain-overview-packages">{data.packages.map((p) => `${p.id} ${p.version}`).join(' · ') || '未安装领域包'}</span>
          </div>
        </div>
        <div className="domain-stats">
        <div className="domain-stat">
          <span>知识</span>
          <strong>{data.counts.knowledge}</strong>
          <em>可检索与追溯</em>
        </div>
        <div className="domain-stat">
          <span>规则</span>
          <strong>{data.counts.rules}</strong>
          <em>其中可阻断 {data.counts.blockingRules} 条</em>
        </div>
        <div className="domain-stat">
          <span>技能</span>
          <strong>{data.counts.skills}</strong>
          <em>按角色绑定，构建期确定</em>
        </div>
        <div className="domain-stat">
          <span>待确认</span>
          <strong>{data.counts.pendingConfirmations}</strong>
          <em>需要管理员复核</em>
        </div>
        </div>
      </header>

      <DomainBuildPanel build={data.build} packages={data.packages.map(p => p.id)} canManage={canManage} onApplied={load} />

      <details className="domain-explainer">
        <summary>A / B / C 来源等级说明与管理员权限</summary>
        <p className="domain-explainer-lead">
          等级描述的是「这条信息能不能被独立复核」，不是「文件重不重要」。判定由服务端按来源自动完成，
          并随任务快照冻结；升级领域包不会改变已创建任务的等级。
        </p>
        <table className="domain-table">
          <thead>
            <tr>
              <th>等级</th>
              <th>含义</th>
              <th>判定方式</th>
              <th>能否作为结论依据</th>
              <th>能否阻断授信动作</th>
            </tr>
          </thead>
          <tbody>
            <tr>
              <td><AuthorityBadge level="A" /></td>
              <td>一手、可复核</td>
              <td>交易所/监管/政府统计/年报披露平台域名；或上传件声明了这些域名下的来源链接</td>
              <td>可以</td>
              <td>可以（仍需状态为「已确认」）</td>
            </tr>
            <tr>
              <td><AuthorityBadge level="B" /></td>
              <td>机构整理/转述</td>
              <td>媒体转载、行业协会、券商研究、公司官网、未知站点</td>
              <td>可以，但必须标注来源与日期</td>
              <td>仅在管理员确认后可以</td>
            </tr>
            <tr>
              <td><AuthorityBadge level="C" /></td>
              <td>线索</td>
              <td>搜索结果页、社区/百科、客户上传且未声明来源的文件</td>
              <td>不可以，只能作为线索</td>
              <td>永不阻断</td>
            </tr>
          </tbody>
        </table>
        <div className="domain-policy-grid">
          <div>
            <h4>A 级来源域名（{data.authority.primaryHosts.length}）</h4>
            <div className="domain-chips">
              {data.authority.primaryHosts.map((host) => (
                <code key={host}>{host}</code>
              ))}
            </div>
            <p className="hint">
              只有下列域名默认按 A 级采信；其余来源一律按 B 级整理稿或 C 级线索处理。
            </p>
          </div>
          <div>
            <h4>一手文件类型</h4>
            <div className="domain-chips">
              {data.authority.primaryDocTypes.map((type) => (
                <code key={type}>{type}</code>
              ))}
            </div>
            <p className="hint">
              上传这类文件时，只有同时提供原始来源链接才会升为 A；否则仍按
              「{data.authority.materialDefault} 级线索」处理，避免无法验证的复印件被当成一手证据。
            </p>
          </div>
          <div>
            <h4>权限</h4>
            <p className="hint">
              {canManage
                ? '你是管理员：可以确认/退回知识、规则与政策条款；确认后会生成新的场景版本，只影响之后创建的任务。'
                : '普通成员：可以查看与使用全部知识、规则和政策，但不能修改领域包。需要调整请联系场景管理员。'}
            </p>
          </div>
        </div>
      </details>

      {canManage && (
        <details className="domain-admin">
          <summary><strong>管理员复核</strong><span className="hint">已选 {selectedIds.length} 条 · 确认后 B 级规则才会阻断</span></summary>
          <div className="domain-admin-body">
          <div className="domain-admin-actions">
            <button className="btn" disabled={busy || !selectedIds.length} onClick={() => void confirm('confirmed')}>
              标记为已确认
            </button>
            <button className="btn" disabled={busy || !selectedIds.length} onClick={() => void confirm('pending')}>
              退回待确认
            </button>
            <select
              className="domain-select"
              disabled={busy || !selectedIds.length}
              defaultValue=""
              onChange={(event) => {
                const value = event.target.value as 'A' | 'B' | 'C';
                if (value) void setAuthority(selectedIds, value);
                event.target.value = '';
              }}
            >
              <option value="">调整等级…</option>
              <option value="A">设为 A 级</option>
              <option value="B">设为 B 级</option>
              <option value="C">设为 C 级</option>
            </select>
            <button className="btn ghost" disabled={busy} onClick={openPolicy}>
              编辑判定规则
            </button>
            <button className="btn ghost" disabled={busy} onClick={() => void load()}>
              刷新
            </button>
          </div>
          </div>
        </details>
      )}
      {notice && <div className="banner info">{notice}</div>}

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

      <div className="domain-toolbar">
        {(['knowledge', 'rule', 'policy', 'all'] as const).map((item) => (
          <button
            key={item}
            className={`domain-filter ${filter === item ? 'active' : ''}`}
            onClick={() => setFilter(item)}
          >
            {item === 'knowledge' ? '知识与口径' : item === 'rule' ? '规则' : item === 'policy' ? '政策条款' : '全部资产'}
          </button>
        ))}
        <input
          aria-label="搜索领域资产"
          className="domain-search"
          placeholder="搜索 ID / 标题 / 指标 / 来源"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
      </div>

      {knowledgeGroups.map(([kind, items]) => (
        <details className="domain-group" key={kind}>
          <summary>
            <span>{KIND_LABEL[kind] ?? kind}</span>
            <span className="domain-group-count">{items.length} 条</span>
            <span className="domain-group-hint">展开查看内容</span>
          </summary>
          <div className="domain-cards">
            {items.map((item) => (
              <details className="domain-card" key={item.id}>
                <summary>
                  <span className="domain-card-title">{item.title || item.id}</span>
                  <AuthorityBadge level={item.authority} />
                  <span className={`status-chip ${item.status === 'confirmed' ? 'ok' : 'warn'}`}>
                    {item.status === 'confirmed' ? '已确认' : '待确认'}
                  </span>
                  <code className="domain-id">{item.id}</code>
                  {item.roles.length > 0 && (
                    <span className="hint">{item.roles.map((role) => roleLabel(role)).join('、')}</span>
                  )}
                </summary>
                <div className="domain-card-text">
                  <Markdown text={item.text} />
                </div>
                <div className="domain-card-meta">
                  <span>来源：{item.sourceRef || '未标注'}</span>
                  {item.asOf && <span>时效：{item.asOf}</span>}
                  {item.packageId && <span>包：{item.packageId}</span>}
                  <span>{item.chars} 字</span>
                </div>
                {canManage && <div className="domain-card-admin">
                  <label><input type="checkbox" checked={Boolean(selected[item.id])} onChange={(event) => setSelected((prev) => ({ ...prev, [item.id]: event.target.checked }))} /> 加入批量复核</label>
                  <label>来源等级<select className="domain-select" value={item.authority} disabled={busy} onChange={(event) => void setAuthority([item.id], event.target.value as 'A' | 'B' | 'C')}><option value="A">A 级</option><option value="B">B 级</option><option value="C">C 级</option></select></label>
                </div>}
              </details>
            ))}
          </div>
        </details>
      ))}

      {policies.length > 0 && (
        <details className="domain-group">
          <summary><span>政策条款</span><span className="domain-group-count">{policies.length} 条</span><span className="domain-group-hint">展开查看内容</span></summary>
          <div className="domain-cards">
            {policies.map((item) => (
              <details className="domain-card" key={item.id}>
                <summary>
                  <span className="domain-card-title">{item.title}</span>
                  <AuthorityBadge level={item.authority} />
                  <span className={`status-chip ${item.status === 'confirmed' ? 'ok' : 'warn'}`}>
                    {item.status === 'confirmed' ? '已确认' : '待确认'}
                  </span>
                  <code className="domain-id">{item.id}</code>
                </summary>
                <div className="domain-card-text">
                  <Markdown text={item.text} />
                </div>
                <div className="domain-card-meta">
                  <span>来源：{item.sourceRef || '未标注'}</span>
                  {item.packageId && <span>包：{item.packageId}</span>}
                </div>
                {canManage && <div className="domain-card-admin">
                  <label><input type="checkbox" checked={Boolean(selected[item.id])} onChange={(event) => setSelected((prev) => ({ ...prev, [item.id]: event.target.checked }))} /> 加入批量复核</label>
                  <label>来源等级<select className="domain-select" value={item.authority} disabled={busy} onChange={(event) => void setAuthority([item.id], event.target.value as 'A' | 'B' | 'C')}><option value="A">A 级</option><option value="B">B 级</option><option value="C">C 级</option></select></label>
                </div>}
              </details>
            ))}
          </div>
        </details>
      )}

      {data.skills.length > 0 && <details className="domain-technical">
        <summary>技能 <span>{data.skills.length} 项 · 按角色绑定</span></summary>
      {
        <section className="domain-section">
          <h3>
            技能 <span className="hint">{data.skills.length} 个 · 与角色绑定，构建期确定，此处只读</span>
          </h3>
          <div className="domain-cards">
            {data.skills.map((skill) => (
              <details className="domain-card" key={skill.id}>
                <summary>
                  <span className="domain-card-title">{skill.name}</span>
                  <code className="domain-id">{skill.id}</code>
                  {skill.roles.length === 0 ? (
                    <span className="status-chip">全部角色</span>
                  ) : (
                    skill.roles.map((role) => (
                      <span className="domain-role" key={role}>
                        {roleLabel(role)}
                      </span>
                    ))
                  )}
                </summary>
                {skill.description && <p className="domain-card-desc">{skill.description}</p>}
                <div className="domain-card-text">
                  <Markdown text={skill.text} />
                </div>
                <div className="domain-card-meta">
                  <span className="domain-digest">{skill.digest}</span>
                  <span>{skill.chars} 字</span>
                </div>
              </details>
            ))}
          </div>
        </section>
      }
      </details>}

      {rules.length > 0 && (
        <details className="domain-group">
          <summary><span>规则清单</span><span className="domain-group-count">{rules.length} 条 · {rules.filter((r) => r.effectiveSeverity === 'error').length} 条可阻断</span><span className="domain-group-hint">展开查看检查条件</span></summary>
          <div className="domain-table-wrap">
            <table className="domain-table">
              <thead>
                <tr>
                  <th />
                  <th>规则</th>
                  <th>检查内容</th>
                  <th>类型</th>
                  <th>等级 / 状态</th>
                  <th>实际强度</th>
                  <th>影响章节</th>
                </tr>
              </thead>
              <tbody>
                {rules.map((rule) => (
                  <tr key={rule.id}>
                    <td>
                      {canManage && (
                        <input
                          type="checkbox"
                          checked={Boolean(selected[rule.id])}
                          onChange={(event) =>
                            setSelected((prev) => ({ ...prev, [rule.id]: event.target.checked }))
                          }
                        />
                      )}
                    </td>
                    <td>
                      <strong>{rule.id}</strong>
                      <div className="hint">{rule.businessMeaning}</div>
                    </td>
                    <td className="domain-rule-check">{ruleSummary(rule)}</td>
                    <td>
                      {rule.category === 'policy' ? '准入政策' : '计算/口径'}
                      {rule.required ? ' · 必需' : ''}
                    </td>
                    <td>
                      <AuthorityBadge level={rule.authority} />
                      <span className={`status-chip ${rule.status === 'confirmed' ? 'ok' : 'warn'}`}>
                        {rule.status === 'confirmed' ? '已确认' : '待确认'}
                      </span>
                      {canManage && (
                        <select
                          className="domain-select inline"
                          value={rule.authority}
                          disabled={busy}
                          onChange={(event) =>
                            void setAuthority([rule.id], event.target.value as 'A' | 'B' | 'C')
                          }
                        >
                          <option value="A">A</option>
                          <option value="B">B</option>
                          <option value="C">C</option>
                        </select>
                      )}
                    </td>
                    <td>
                      <span className={`status-chip ${rule.effectiveSeverity === 'error' ? 'danger' : 'warn'}`}>
                        {rule.effectiveSeverity === 'error' ? '可阻断' : '仅提示'}
                      </span>
                    </td>
                    <td className="hint">{rule.affects?.join('、') || '—'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      )}

      {(data.sections.length > 0 || data.packages.length > 0) && <details className="domain-technical">
      <summary>交付与版本 <span>报告章节与已安装领域包</span></summary>
      <section className="domain-section">
        <h3>
          交付契约 <span className="hint">报告章节由这里决定，服务端强制必答项</span>
        </h3>
        <div className="domain-sections">
          {data.sections.map((section) => (
            <div className="domain-section-chip" key={section.key}>
              <strong>{section.title || section.key}</strong>
              <span className={`status-chip ${section.required ? 'danger' : 'warn'}`}>
                {section.required ? '必答' : '选答'}
              </span>
              {section.gapSection && <span className="status-chip ok">缺口章节</span>}
            </div>
          ))}
        </div>
      </section>

      <section className="domain-section">
        <h3>已安装领域包</h3>
        <div className="domain-packages">
          {data.packages.map((pack) => (
            <div className="domain-package" key={pack.id}>
              <strong>{pack.id}</strong>
              <span>v{pack.version}</span>
              <code>{pack.digest.slice(0, 12)}</code>
              <span className="hint">{pack.layers.join(' → ')}</span>
            </div>
          ))}
        </div>
      </section>
      </details>}
    </div>
  );
}
