import { useEffect, useState } from 'react';
import {
  getScenario,
  readScenarioSource,
  type ScenarioSourceView,
} from '../api';
import type { ScenarioWorkspaceState } from '../types';
import { DomainKnowledge } from '../DomainKnowledge';

type Tab = 'assets' | 'sources';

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
}: {
  canManage: boolean;
  onOpenProviders?: () => void;
  onChanged: () => void;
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
          <DomainKnowledge canManage={canManage} />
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
    </div>
  );
}
