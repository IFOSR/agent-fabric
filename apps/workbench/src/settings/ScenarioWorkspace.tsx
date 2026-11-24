import { useEffect, useState } from 'react';
import {
  getScenario,
  getScenarioRevisionDiff,
  readScenarioSource,
  type ScenarioSourceView,
} from '../api';
import type { ScenarioRevisionDiff, ScenarioWorkspaceState } from '../types';
import { DomainKnowledge } from '../DomainKnowledge';

type Tab = 'assets' | 'sources' | 'versions';

/**
 * Settings → 业务场景.
 *
 * This surface is business-facing: it shows the domain assets the vertical agent
 * was built with, plus the raw source documents kept for traceability. Building
 * or changing those assets happens at build time (`scenario.yaml` + domain
 * packages + `--sync-packages`), so there is deliberately no chat, no draft
 * preview, no upload path and no extension management here.
 */
export function ScenarioWorkspace({
  canManage,
  onChanged,
  onUseRevision,
  onDirty,
}: {
  canManage: boolean;
  onOpenProviders?: () => void;
  onChanged: () => void;
  onUseRevision: (revisionId: string, scenarioName: string, version: string) => void;
  onDirty?: (dirty: boolean) => void;
}) {
  const [data, setData] = useState<ScenarioWorkspaceState | null>(null);
  const [tab, setTab] = useState<Tab>('assets');
  const [error, setError] = useState<string | null>(null);
  const [openSource, setOpenSource] = useState<{
    id: string;
    name: string;
    text: string;
    totalChars: number;
  } | null>(null);
  const [loadingSource, setLoadingSource] = useState(false);
  const [selectedRevisionId, setSelectedRevisionId] = useState<string | null>(null);
  const [revisionDiff, setRevisionDiff] = useState<ScenarioRevisionDiff | null>(null);
  const [loadingDiff, setLoadingDiff] = useState(false);

  const load = async () => {
    try {
      setData(await getScenario());
      setError(null);
    } catch (err: any) {
      setError(err.message ?? '读取业务场景失败');
    }
  };

  useEffect(() => {
    void load();
    onChanged();
  }, []);

  const sources: ScenarioSourceView[] = data?.sources ?? [];
  const revisions = data?.revisions ?? [];
  const selectedRevision = revisions.find((revision) => revision.revisionId === selectedRevisionId) ?? revisions[0];
  const canRunSelectedRevision = ['VERIFIED', 'DEPLOYMENT'].includes(data?.readiness.model.state ?? '');

  useEffect(() => {
    if (tab !== 'versions' || !selectedRevision) return;
    let active = true;
    setLoadingDiff(true);
    setRevisionDiff(null);
    getScenarioRevisionDiff(selectedRevision.revisionId)
      .then((diff) => { if (active) setRevisionDiff(diff); })
      .catch((err: any) => { if (active) setError(err.message ?? '读取版本差异失败'); })
      .finally(() => { if (active) setLoadingDiff(false); });
    return () => { active = false; };
  }, [tab, selectedRevision?.revisionId]);

  const previewSource = async (source: ScenarioSourceView) => {
    setLoadingSource(true);
    try {
      const text = await readScenarioSource(source.id, 0, 6000);
      setOpenSource({
        id: source.id,
        name: text.name || source.name,
        text: text.text,
        totalChars: text.totalChars,
      });
    } catch (err: any) {
      setError(err.message ?? '读取原始资料失败');
    } finally {
      setLoadingSource(false);
    }
  };

  return (
    <div className="scenario-workspace">
      <div className="scenario-tabs" role="tablist" aria-label="业务场景视图">
        {[
          ['assets', '领域资产'],
          ['sources', `原始资料${sources.length ? ` · ${sources.length}` : ''}`],
          ['versions', `版本历史${revisions.length ? ` · ${revisions.length}` : ''}`],
        ].map(([id, label]) => (
          <button
            key={id}
            role="tab"
            aria-selected={tab === id}
            className={tab === id ? 'is-active' : ''}
            onClick={() => setTab(id as Tab)}
          >
            {label}
          </button>
        ))}
      </div>

      {error && <div className="banner error">{error}</div>}

      {tab === 'assets' && (
        <section className="scenario-assets" role="tabpanel">
          <DomainKnowledge canManage={canManage} onDirty={onDirty} />
        </section>
      )}

      {tab === 'sources' && (
        <section className="scenario-sources" role="tabpanel">
          <div className="tab-section-head">
            <div>
              <h2>原始资料</h2>
              <p>
                原件与摘要，用于审计与溯源。资料由构建期写入，此处只读——不提供上传、补充或删除。
              </p>
            </div>
          </div>
          {sources.length === 0 ? (
            <div className="empty">当前业务场景还没有登记原始资料。</div>
          ) : (
            <table className="table">
              <thead>
                <tr>
                  <th>文件</th>
                  <th>状态</th>
                  <th>摘要字数</th>
                  <th>登记时间</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {sources.map((source) => (
                  <tr key={source.id}>
                    <td>
                      <strong>{source.name}</strong>
                    </td>
                    <td>
                      <span
                        className={`status-chip ${
                          source.state === 'READY' ? 'ok' : source.state === 'FAILED' ? 'bad' : 'warn'
                        }`}
                      >
                        {source.state}
                      </span>
                    </td>
                    <td>{source.chars.toLocaleString()}</td>
                    <td>{new Date(source.createdAt).toLocaleString()}</td>
                    <td>
                      <button
                        className="btn ghost"
                        disabled={loadingSource || source.state !== 'READY'}
                        onClick={() => void previewSource(source)}
                      >
                        查看摘要
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          {openSource && (
            <div className="source-preview" role="dialog" aria-label={openSource.name}>
              <header>
                <div>
                  <strong>{openSource.name}</strong>
                  <span className="hint">
                    摘要前 {openSource.text.length.toLocaleString()} /{' '}
                    {openSource.totalChars.toLocaleString()} 字
                  </span>
                </div>
                <button className="btn ghost" onClick={() => setOpenSource(null)}>
                  关闭
                </button>
              </header>
              <div className="source-preview-body">{openSource.text}</div>
            </div>
          )}
        </section>
      )}

      {tab === 'versions' && (
        <section className="scenario-versions" role="tabpanel">
          <div className="tab-section-head">
            <div>
              <h2>业务场景版本</h2>
              <p>每次通过校验并保存的版本都会保留。任务绑定创建时选用的版本，后续更新不会改写历史任务。</p>
            </div>
          </div>
          {revisions.length === 0 ? (
            <div className="empty">还没有已保存的业务场景版本。</div>
          ) : (
            <div className="scenario-version-layout">
              <div className="scenario-version-list" aria-label="业务场景版本列表">
                {revisions.map((revision) => {
                  const active = revision.revisionId === data?.workspace.activeRevisionId;
                  const selected = revision.revisionId === selectedRevision?.revisionId;
                  return (
                    <button
                      key={revision.revisionId}
                      className={`scenario-version-row${selected ? ' is-selected' : ''}`}
                      aria-pressed={selected}
                      onClick={() => setSelectedRevisionId(revision.revisionId)}
                    >
                      <span className="scenario-version-row-title">
                        <strong>{revision.business.name || revision.scenarioId}</strong>
                        {active && <span className="status-chip ok">当前生效</span>}
                      </span>
                      <code>{revision.revisionId}</code>
                      <span className="hint">{new Date(revision.createdAt).toLocaleString()}</span>
                    </button>
                  );
                })}
              </div>
              {selectedRevision && (
                <article className="scenario-version-detail">
                  <div className="scenario-version-detail-head">
                    <div>
                      <span className="hint">{selectedRevision.revisionId === data?.workspace.activeRevisionId ? '当前生效版本' : '历史版本'}</span>
                      <h3>{selectedRevision.business.name || selectedRevision.scenarioId}</h3>
                    </div>
                    <button
                      className="btn primary"
                      disabled={!canRunSelectedRevision}
                      title={!canRunSelectedRevision ? data?.readiness.model.message || '请先配置并验证可调用的模型' : undefined}
                      onClick={() => onUseRevision(
                        selectedRevision.revisionId,
                        selectedRevision.business.name || selectedRevision.scenarioId,
                        `rev-${selectedRevision.revisionId.replace(/^rev_/, '')}`,
                      )}
                    >
                      按此版本新建任务
                    </button>
                  </div>
                  <div className="scenario-version-meta">
                    <span><strong>版本</strong><code>{selectedRevision.revisionId}</code></span>
                    <span><strong>保存时间</strong>{new Date(selectedRevision.createdAt).toLocaleString()}</span>
                    <span><strong>保存人</strong>{selectedRevision.actorId}</span>
                  </div>

                  <section className="scenario-version-diff" aria-labelledby="scenario-diff-title">
                    <div className="scenario-version-section-head">
                      <h4 id="scenario-diff-title">相对上一版本的差异</h4>
                      {revisionDiff?.parentRevisionId && <code>比较对象：{revisionDiff.parentRevisionId}</code>}
                    </div>
                    {loadingDiff ? <p className="hint">正在读取差异…</p> : !revisionDiff ? <p className="hint">差异暂不可用。</p> : revisionDiff.parentRevisionId === null ? (
                      <p className="scenario-diff-empty">这是初始版本，没有上一版本可比较。</p>
                    ) : revisionDiff.changes.length === 0 ? (
                      <p className="scenario-diff-empty">与上一版本相比，业务场景内容没有变化。</p>
                    ) : (
                      <div className="scenario-diff-list">
                        {revisionDiff.changes.map((change) => (
                          <article key={change.path} className={`scenario-diff-item is-${change.status}`}>
                            <div className="scenario-diff-item-head">
                              <span className={`scenario-diff-mark is-${change.status}`}>
                                {change.status === 'added' ? '新增' : change.status === 'removed' ? '移除' : '修改'}
                              </span>
                              <strong>{change.label}</strong>
                            </div>
                            {change.before !== null && (
                              <div className="scenario-diff-value">
                                <span>上一版本</span>
                                <pre>{change.before}</pre>
                              </div>
                            )}
                            {change.after !== null && (
                              <div className="scenario-diff-value is-current">
                                <span>此版本</span>
                                <pre>{change.after}</pre>
                              </div>
                            )}
                          </article>
                        ))}
                      </div>
                    )}
                  </section>

                  <section className="scenario-version-section">
                    <h4>业务定义</h4>
                    <dl className="scenario-version-facts">
                      <div><dt>业务目标</dt><dd>{selectedRevision.business.goal || '未填写'}</dd></div>
                      <div><dt>业务范围</dt><dd>{selectedRevision.business.scope || '未填写'}</dd></div>
                      <div><dt>范围外事项</dt><dd>{selectedRevision.business.outOfScope || '未填写'}</dd></div>
                      <div><dt>交付物</dt><dd>{selectedRevision.business.deliverables || '未填写'}</dd></div>
                    </dl>
                  </section>

                  <section className="scenario-version-section">
                    <h4>执行角色</h4>
                    {selectedRevision.roles.length === 0 ? <p className="hint">没有角色定义。</p> : (
                      <div className="scenario-version-roles">
                        {selectedRevision.roles.map((role) => (
                          <article key={role.id}>
                            <div className="scenario-role-head">
                              <strong>{role.name || role.id}</strong>
                              <span className="hint">{role.isMain ? '主 Agent' : role.enabled ? '已启用' : '已停用'}</span>
                            </div>
                            <p>{role.description || '未填写职责说明'}</p>
                            <dl className="scenario-version-facts">
                              <div><dt>调用条件</dt><dd>{role.whenToUse || '未填写'}</dd></div>
                              <div><dt>工具权限</dt><dd>{role.tools.join('、') || '无'}</dd></div>
                              <div><dt>模型</dt><dd>{role.modelProfile || '项目默认'}</dd></div>
                              <div><dt>Skill</dt><dd>{role.skills.map((skill) => typeof skill === 'string' ? skill : skill.name || skill.extensionId).join('、') || '无'}</dd></div>
                            </dl>
                          </article>
                        ))}
                      </div>
                    )}
                  </section>

                  <section className="scenario-version-section">
                    <h4>交付规范</h4>
                    <dl className="scenario-version-facts">
                      <div><dt>交付指引</dt><dd>{selectedRevision.deliveryInstructions || selectedRevision.deliverySummary || '未填写'}</dd></div>
                      <div><dt>证据要求</dt><dd>{selectedRevision.evidenceRequired ? '必须引用证据' : '未设为必需'}</dd></div>
                      <div><dt>章节要求</dt><dd>{selectedRevision.deliverySections.length === 0 ? '未定义' : (
                        <ul className="scenario-version-sections">
                          {selectedRevision.deliverySections.map((section) => <li key={section.key}><strong>{section.title}</strong><span>{section.requirement || '未填写要求'}</span></li>)}
                        </ul>
                      )}</dd></div>
                      <div><dt>知识条目</dt><dd>{selectedRevision.knowledgeCount}</dd></div>
                    </dl>
                  </section>

                  {selectedRevision.gaps.length > 0 && (
                    <div className="scenario-version-gaps">
                      <strong>已登记缺口</strong>
                      {selectedRevision.gaps.map((gap) => <p key={gap}>{gap}</p>)}
                    </div>
                  )}
                  <div className="scenario-version-digest"><span>版本摘要</span><code>{selectedRevision.digest}</code></div>
                </article>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
