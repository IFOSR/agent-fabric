import { useCallback, useEffect, useRef, useState, type CSSProperties, type FormEvent, type ReactNode } from 'react';
import {
  addModelProfile,
  addProvider,
  createAgentSettings,
  clientId,
  deleteAgentSettings,
  deleteModelProfile,
  deleteProvider,
  discoverModels,
  updateModelProfile,
  updateProvider,
  getSettings,
  saveAgentDisplayColor,
  saveAgentSettings,
  updateSettings,
  verifyModelProfile,
} from '../api';
import type { AgentSettingsInput, SettingsData } from '../types';
import { agentColors, agentColorPreset, agentIdentityStyle } from '../agent-identity';
import { toolLabel } from '../components';
import { Icon } from './Icon';
import { ScenarioWorkspace } from './ScenarioWorkspace';
import './settings.css';

type Section = 'scenario' | 'providers' | 'models' | 'agents';
type Editor = { kind: 'provider'; id?: string } | { kind: 'model'; provider?: string; id?: string } | { kind: 'agent'; id?: string } | null;
type Confirmation = {
  title: string;
  description: string;
  label: string;
  danger?: boolean;
  action: () => void | Promise<void>;
};
type Mutation = (operation: () => Promise<SettingsData>, success: string) => Promise<boolean>;
const sections = [
  { id: 'scenario', title: '业务场景', subtitle: '查看当前领域资产与原始资料，管理场景复核', icon: 'agent' },
  { id: 'providers', title: '服务与模型', subtitle: '连接模型服务并选择要启用的模型', icon: 'provider' },
  { id: 'agents', title: 'Agent', subtitle: '定义角色、能力与工具', icon: 'agent' },
] as const;

function Dialog({
  children,
  onClose,
  titleId,
  className = '',
}: {
  children: ReactNode;
  onClose: () => void;
  titleId: string;
  className?: string;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current!;
    const active = document.activeElement as HTMLElement | null;
    dialog.showModal();
    return () => {
      dialog.close();
      active?.focus();
    };
  }, []);
  return (
    <dialog
      ref={ref}
      className={className}
      aria-labelledby={titleId}
      onCancel={(event) => {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }}
    >
      {children}
    </dialog>
  );
}

function Empty({ title, children, action }: { title: string; children: ReactNode; action?: ReactNode }) {
  return (
    <div className="settings-empty">
      <Icon name="search" size={28} />
      <h3>{title}</h3>
      <p>{children}</p>
      {action}
    </div>
  );
}

export function SettingsWorkspace({
  canManage,
  onClose,
  onChanged,
  onUseRevision,
  piInstalled,
  piCommand,
}: {
  canManage: boolean;
  onClose: () => void;
  onChanged: (settings?: SettingsData) => void;
  onUseRevision: (revisionId: string, scenarioName: string, version: string) => void;
  piInstalled?: boolean;
  piCommand?: string;
}) {
  const [data, setData] = useState<SettingsData | null>(null);
  const [section, setSection] = useState<Section>('scenario');
  const [editor, setEditor] = useState<Editor>(null);
  const [search, setSearch] = useState('');
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; error: boolean } | null>(null);
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const saving = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const feedbackRef = useRef<HTMLDivElement>(null);
  const load = useCallback(async () => {
    setLoading(true);
    setFeedback(null);
    try {
      setData(await getSettings());
    } catch (err) {
      setFeedback({ text: err instanceof Error ? err.message : '加载失败，请重试', error: true });
    } finally {
      setLoading(false);
    }
  }, []);
  useEffect(() => {
    void load();
  }, [load]);
  useEffect(() => {
    if (!dirty) return;
    const handler = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = '';
    };
    window.addEventListener('beforeunload', handler);
    return () => window.removeEventListener('beforeunload', handler);
  }, [dirty]);
  useEffect(() => {
    heading.current?.focus();
  }, [section, editor]);
  useEffect(() => {
    if (feedback?.error) feedbackRef.current?.focus();
  }, [feedback]);
  const run: Mutation = async (operation, success) => {
    if (saving.current) return false;
    saving.current = true;
    setBusy(true);
    setFeedback(null);
    try {
      const next = await operation();
      setData(next);
      setFeedback({ text: success, error: false });
      onChanged(next);
      return true;
    } catch (err) {
      setFeedback({ text: err instanceof Error ? err.message : '保存失败，请重试', error: true });
      return false;
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };
  const guard = (action: () => void) => {
    if (busy) return;
    if (dirty)
      setConfirmation({
        title: '放弃未保存的修改？',
        description: '当前内容还没有保存。返回编辑可以继续修改，离开后将丢弃本次输入。',
        label: '放弃修改',
        danger: true,
        action: () => {
          setDirty(false);
          action();
        },
      });
    else action();
  };
  const navigate = (next: Section) =>
    guard(() => {
      setSection(next);
      setEditor(null);
      setSearch('');
      setFeedback(null);
    });
  const openEditor = (next: Editor) =>
    guard(() => {
      setEditor(next);
      setFeedback(null);
    });
  const finish = () => {
    setDirty(false);
    setEditor(null);
  };
  const matches = (...parts: string[]) => parts.join(' ').toLowerCase().includes(search.trim().toLowerCase());
  const sectionCount = (id: Section): string | number => {
    if (!data) return '—';
    if (id === 'providers') return data.providers.length;
    if (id === 'models') return data.profiles.length;
    if (id === 'agents') return data.roles.length;
    return 'AF';
  };
  const activeProfile = data?.profiles.find((p) => p.id === data.modelProfile);
  const sectionInfo = sections.find((item) => item.id === section)!;
  const title =
    editor?.kind === 'provider'
      ? editor.id
        ? '编辑服务与模型'
        : '添加服务与模型'
      : editor?.kind === 'model'
        ? editor.id
          ? '编辑模型'
          : '添加模型'
        : editor?.kind === 'agent'
          ? editor.id
            ? data?.roles.find((r) => r.id === editor.id)?.name || editor.id
            : '创建 Agent'
          : sectionInfo.title;

  return (
    <Dialog className="settings-workspace" titleId="settings-title" onClose={() => guard(onClose)}>
      <aside className="settings-nav">
        <button className="settings-return" onClick={() => guard(onClose)} disabled={busy}>
          <Icon name="back" /> 返回工作台
        </button>
        <div className="settings-brand">
          <span className="settings-brand-mark">AF</span>
          <div>
            <strong>工作台设置</strong>
            <span>Workspace settings</span>
          </div>
        </div>
        <div className="settings-nav-label">项目配置</div>
        <nav aria-label="设置导航">
          {sections.map((item) => (
            <button
              key={item.id}
              className={'settings-nav-item ' + (section === item.id ? 'selected' : '')}
              aria-current={section === item.id ? 'page' : undefined}
              onClick={() => navigate(item.id)}
              disabled={busy}
            >
              <Icon name={item.icon} />
              <span>{item.title}</span>
              <small>
                {data ? sectionCount(item.id) : '—'}
              </small>
            </button>
          ))}
        </nav>
        <div className="settings-nav-bottom">
          <span className="status-dot" />
          <span>
            {canManage ? '项目管理员' : '只读访问'}
            <small>{data?.scenarioId ?? '正在读取场景'}</small>
          </span>
        </div>
      </aside>
      <div className="settings-main">
        <header className="settings-topbar">
          <span>
            设置 <Icon name="chevron" size={14} /> {sectionInfo.title}
            {editor && (
              <>
                <Icon name="chevron" size={14} /> <span>{editor.kind === 'agent' && editor.id ? '编辑' : '新增'}</span>
              </>
            )}
          </span>
          <button className="settings-icon-btn" aria-label="关闭设置" onClick={() => guard(onClose)} disabled={busy}>
            <Icon name="close" />
          </button>
        </header>
        <div className="settings-scroll">
          <div className="settings-content">
            <div className="settings-page-head">
              <div>
                {editor && (
                  <button className="settings-back-link" onClick={() => guard(finish)} disabled={busy}>
                    <Icon name="back" size={16} /> 返回{sectionInfo.title}列表
                  </button>
                )}
                <h1 id="settings-title" ref={heading} tabIndex={-1}>
                  {title}
                </h1>
                <p>
                  {editor
                    ? editor.kind === 'agent' ? '在这里设置职责、能力和工作台中的显示颜色。' : '清晰定义配置，保存后用于新任务。已有任务保留原场景快照。'
                    : section === 'scenario' ? '查看章节依据，修订知识与规则，校验并保存可追溯的业务场景版本。' : sectionInfo.subtitle + '。所有配置集中管理，按需分配给 Agent。'}
                </p>
              </div>
              {!editor && data && canManage && section !== 'scenario' && (
                <button
                  className="btn primary"
                  disabled={busy}
                  onClick={() =>
                    openEditor(
                      section === 'providers'
                        ? { kind: 'provider' }
                        : section === 'models'
                          ? { kind: 'model' }
                          : { kind: 'agent' },
                    )
                  }
                >
                  <Icon name="plus" size={17} />
                  {section === 'providers' ? '添加服务与模型' : section === 'models' ? '添加模型' : '创建 Agent'}
                </button>
              )}
            </div>
            {!canManage && (
              <div className="settings-notice">
                <Icon name="info" />
                当前身份只能查看配置，请使用有项目设置权限的身份进行修改。
              </div>
            )}
            {feedback && (
              <div
                ref={feedbackRef}
                tabIndex={-1}
                className={'settings-feedback ' + (feedback.error ? 'is-error' : 'is-success')}
                role={feedback.error ? 'alert' : 'status'}
              >
                <Icon name={feedback.error ? 'info' : 'check'} />
                <span>{feedback.text}</span>
                <button className="settings-icon-btn" aria-label="关闭提示" onClick={() => setFeedback(null)}>
                  <Icon name="close" size={16} />
                </button>
              </div>
            )}
            {loading && !data && (
              <div className="settings-skeleton" role="status" aria-label="正在加载设置">
                <div />
                <div />
                <div />
                <span>正在读取项目配置…</span>
              </div>
            )}
            {!loading && !data && (
              <Empty
                title="暂时无法加载设置"
                action={
                  <button className="btn" onClick={load}>
                    重新加载
                  </button>
                }
              >
                请检查服务连接后重试。
              </Empty>
            )}
            {data && !editor && section === 'scenario' && (
              <ScenarioWorkspace
                canManage={canManage}
                onOpenProviders={() => navigate('providers')}
                onChanged={onChanged}
                onUseRevision={onUseRevision}
                onDirty={setDirty}
              />
            )}
            {data && editor?.kind === 'provider' && (
              <ProviderForm
                provider={editor.id ? data.providers.find((item) => item.id === editor.id) : undefined}
                busy={busy}
                canManage={canManage}
                run={run}
                onDone={finish}
                onCancel={() => guard(finish)}
                onDirty={setDirty}
              />
            )}
            {data && editor?.kind === 'model' && (
              <ModelForm
                data={data}
                provider={editor.provider}
                profile={editor.id ? data.profiles.find((item) => item.id === editor.id) : undefined}
                busy={busy}
                canManage={canManage}
                run={run}
                onDone={finish}
                onCancel={() => guard(finish)}
                onDirty={setDirty}
              />
            )}
            {data && editor?.kind === 'agent' && (
              <AgentForm
                key={editor.id ?? 'new'}
                data={data}
                agentId={editor.id}
                busy={busy}
                canManage={canManage}
                run={run}
                onDone={finish}
                onCancel={() => guard(finish)}
                onDirty={setDirty}
                onDelete={() => {
                  if (!editor.id) return;
                  const id = editor.id;
                  setConfirmation({
                    title: '删除这个 Agent？',
                    description:
                      '「' + title + '」将从当前场景移除，之后的新任务无法再委派它。已有任务保留原场景快照。',
                    label: '删除 Agent',
                    danger: true,
                    action: async () => {
                      if (await run(() => deleteAgentSettings(id), 'Agent 已删除')) finish();
                    },
                  });
                }}
              />
            )}
            {data && !editor && section !== 'scenario' && (
              <>
                {section === 'providers' && piInstalled === false && (
                  <div className="settings-notice is-warning">
                    <Icon name="info" />
                    <div>
                      <strong>未检测到 Pi 运行时</strong>
                      <p>
                        AF 需要 Pi 来启动 Agent。请在终端执行 <code>npm install -g @earendil-works/pi-coding-agent</code>，
                        然后确认 <code>{piCommand || 'pi'} --version</code> 可用；安装完成后刷新本页。
                      </p>
                    </div>
                  </div>
                )}
                {(section === 'models' || section === 'providers') && (
                  <div className="settings-default">
                    <div className="settings-entity-icon">
                      <Icon name="model" size={22} />
                    </div>
                    <div>
                      <span className="settings-eyebrow">当前默认模型</span>
                      <strong>{activeProfile?.name ?? '未设置'}</strong>
                      <span>{activeProfile?.provider} · 未单独指定模型的 Agent 将使用此配置</span>
                    </div>
                    <div className="settings-inline-actions">
                      <span
                        className={
                          'settings-badge ' +
                          (data.readiness?.model.state === 'VERIFIED' ? 'positive' : '')
                        }
                      >
                        {data.readiness?.model.state === 'VERIFIED'
                          ? '已验证'
                          : data.readiness?.model.state === 'DEPLOYMENT'
                            ? '部署侧模型'
                            : data.readiness?.model.state === 'UNVERIFIED'
                              ? '待验证'
                              : '未配置'}
                      </span>
                      {data.readiness?.model.state === 'UNVERIFIED' && activeProfile && (
                        <button
                          className="btn"
                          disabled={!canManage || busy}
                          onClick={() =>
                            void run(
                              async () => {
                                await verifyModelProfile(activeProfile.id);
                                return getSettings();
                              },
                              '模型已完成真实调用验证',
                            )
                          }
                        >
                          验证模型
                        </button>
                      )}
                      {data.readiness?.model.state !== 'VERIFIED' &&
                        data.readiness?.model.error && (
                          <span className="settings-muted" title={data.readiness.model.error}>
                            上次验证失败
                          </span>
                        )}
                    </div>
                  </div>
                )}
                <div className="settings-list-toolbar">
                  <span>
                    {section === 'providers'
                      ? '已登记的服务商'
                      : section === 'models'
                        ? '可用模型'
                        : '场景中的 Agent'}
                    <small>
                      {section === 'providers'
                        ? data.providers.length
                        : section === 'models'
                          ? data.profiles.length
                          : data.roles.length}
                    </small>
                  </span>
                  <label className="settings-search">
                    <Icon name="search" size={17} />
                    <input
                      aria-label="搜索设置"
                      placeholder={section === 'agents' ? '搜索名称、能力或 ID' : '搜索名称或 ID'}
                      value={search}
                      onChange={(e) => setSearch(e.target.value)}
                    />
                  </label>
                </div>
                {section === 'providers' && (
                  <div className="settings-records">
                    {data.providers
                      .filter((p) => matches(p.id, p.name))
                      .map((provider) => {
                        const profiles = data.profiles.filter((p) => p.provider === provider.id);
                        return (
                          <article className="provider-record" key={provider.id}>
                            <div className="settings-record-heading">
                              <div className="settings-entity-icon provider-letter">
                                {provider.name.slice(0, 1).toUpperCase()}
                              </div>
                              <div className="settings-record-title">
                                <h2>{provider.name}</h2>
                                <code>{provider.id}</code>
                              </div>
                              <span className="settings-badge">{profiles.length} 个模型</span>
                            </div>
                            <div className="provider-endpoint">
                              <code>{provider.baseUrl || '未设置服务地址'}</code>
                              <span>{provider.api || 'openai-completions'} · {provider.hasApiKey ? '已保存 API Key' : '未设置 API Key'}</span>
                            </div>
                            <div className="provider-models">
                              {profiles.length ? (
                                profiles.map((p) => {
                                  const isDefault = p.id === data.modelProfile;
                                  const assigned = data.roles.filter((r) => r.modelProfile === p.id);
                                  return (
                                    <span key={p.id} className={isDefault ? 'is-default' : ''}>
                                      <span className="provider-model-name">{p.name}{isDefault && <small>默认</small>}</span>
                                      <span className="provider-model-actions">
                                        <button type="button" className="link" disabled={!canManage || busy}
                                          onClick={() => openEditor({ kind: 'model', provider: provider.id, id: p.id })}>
                                          编辑
                                        </button>
                                        {!isDefault && (
                                          <button type="button" className="link" disabled={!canManage || busy}
                                            onClick={() => void run(() => updateSettings({ modelProfile: p.id }), '默认模型已更新')}>
                                            设为默认
                                          </button>
                                        )}
                                        <button type="button" className="link danger-text" disabled={!canManage || busy || isDefault || assigned.length > 0 || data.profiles.length <= 1}
                                          title={isDefault ? '默认模型不可删除' : assigned.length ? '正在被 Agent 使用' : '删除模型'}
                                          onClick={() => setConfirmation({
                                            title: '删除模型？',
                                            description: '移除「' + p.name + '」后，新任务将无法选择这个模型。',
                                            label: '删除模型',
                                            danger: true,
                                            action: async () => { await run(() => deleteModelProfile(p.id), '模型已删除'); },
                                          })}>
                                          删除
                                        </button>
                                      </span>
                                    </span>
                                  );
                                })
                              ) : (
                                <span className="settings-muted">尚未选择模型，添加后即可分配给 Agent</span>
                              )}
                            </div>
                            <div className="settings-record-footer">
                              <span>{profiles.length} 个可用模型</span>
                              <div className="settings-inline-actions">
                                <button
                                  className="btn"
                                  disabled={!canManage || busy}
                                  onClick={() => openEditor({ kind: 'provider', id: provider.id })}
                                >
                                  <Icon name="edit" size={15} />
                                  编辑
                                </button>
                                <button
                                  className="btn"
                                  disabled={!canManage || busy}
                                  onClick={() => openEditor({ kind: 'model', provider: provider.id })}
                                >
                                  <Icon name="plus" size={15} />
                                  添加模型
                                </button>
                                <button
                                  className="settings-icon-btn danger-text"
                                  aria-label={'删除 Provider ' + provider.name}
                                  title={profiles.length ? '先移除此 Provider 下的模型' : '删除 Provider'}
                                  disabled={!canManage || busy || profiles.length > 0}
                                  onClick={() =>
                                    setConfirmation({
                                      title: '删除 Provider？',
                                      description:
                                        '将从项目中移除「' + provider.name + '」的登记，不会删除服务端凭据。',
                                      label: '删除 Provider',
                                      danger: true,
                                      action: async () => {
                                        await run(() => deleteProvider(provider.id), 'Provider 已删除');
                                      },
                                    })
                                  }
                                >
                                  <Icon name="trash" size={17} />
                                </button>
                              </div>
                            </div>
                            {profiles.length > 0 && (
                              <p className="settings-delete-hint">删除前需先移除其下的模型配置。</p>
                            )}
                          </article>
                        );
                      })}
                    {!data.providers.some((p) => matches(p.id, p.name)) && (
                      <Empty title={search ? '没有匹配的 Provider' : '添加你的第一个 Provider'}>
                        {search ? '试试其他名称或清空搜索。' : '登记服务商后，继续添加模型。'}
                      </Empty>
                    )}
                  </div>
                )}
                {section === 'models' && (
                  <div className="settings-records">
                    {data.profiles
                      .filter((p) => matches(p.id, p.name, p.provider))
                      .map((profile) => {
                        const assigned = data.roles.filter((r) => r.modelProfile === profile.id);
                        const isDefault = profile.id === data.modelProfile;
                        const deletionReason = isDefault
                          ? '默认模型不可删除，请先切换默认模型。'
                          : assigned.length
                            ? '正在被 ' + assigned.map((r) => r.name).join('、') + ' 使用，请先更换 Agent 的模型。'
                            : '';
                        return (
                          <article className="model-record" key={profile.id}>
                            <div className="settings-record-heading">
                              <div className="settings-entity-icon">
                                <Icon name="model" />
                              </div>
                              <div className="settings-record-title">
                                <h2>{profile.name}</h2>
                                <code>
                                  {profile.provider} / {profile.id}
                                </code>
                              </div>
                              {isDefault && <span className="settings-badge positive">默认模型</span>}
                            </div>
                            <div className="model-record-meta">
                              <span>
                                Token 预算 <strong>{profile.maxTokens.toLocaleString()}</strong>
                              </span>
                              <span>
                                上下文窗口{' '}
                                <strong>{((profile as any).contextWindow ?? 128000).toLocaleString()}</strong>
                              </span>
                              <span>
                                独立指定 <strong>{assigned.length} 个 Agent</strong>
                              </span>
                            </div>
                            <div className="settings-record-footer">
                              <span>{deletionReason || '可为 Agent 独立指定，也可设为项目默认'}</span>
                              <div className="settings-inline-actions">
                                {!isDefault && (
                                  <button
                                    className="btn"
                                    disabled={!canManage || busy}
                                    onClick={() => {
                                      void run(
                                        () => updateSettings({ modelProfile: profile.id }),
                                        '默认模型已更新，将用于新任务',
                                      );
                                    }}
                                  >
                                    设为默认
                                  </button>
                                )}
                                <button
                                  className="settings-icon-btn danger-text"
                                  aria-label={'删除模型 ' + profile.id}
                                  title={deletionReason || '删除模型'}
                                  disabled={!canManage || busy || !!deletionReason || data.profiles.length <= 1}
                                  onClick={() =>
                                    setConfirmation({
                                      title: '删除模型？',
                                      description: '移除「' + profile.name + '」后，新任务将无法选择这个配置。',
                                      label: '删除模型',
                                      danger: true,
                                      action: async () => {
                                        await run(() => deleteModelProfile(profile.id), '模型已删除');
                                      },
                                    })
                                  }
                                >
                                  <Icon name="trash" size={17} />
                                </button>
                              </div>
                            </div>
                          </article>
                        );
                      })}
                    {!data.profiles.some((p) => matches(p.id, p.name, p.provider)) && (
                      <Empty title="没有匹配的模型">试试其他模型名称、Provider 或配置 ID。</Empty>
                    )}
                  </div>
                )}
                {section === 'agents' && (
                  <>
                    <div className="agent-card-grid">
                      {data.roles
                        .filter((r) => matches(r.name, r.description, r.id))
                        .map((role) => {
                          const profile = data.profiles.find((p) => p.id === (role.modelProfile ?? data.modelProfile));
                          return (
                            <button
                              key={role.id}
                              className={'agent-config-card ' + (!role.enabled ? 'is-paused' : '')}
                              onClick={() => openEditor({ kind: 'agent', id: role.id })}
                            >
                              <span className="agent-card-top">
                                <span className={'settings-entity-icon ' + (role.isMain ? 'is-main' : '')}>
                                  <Icon name="agent" size={22} />
                                </span>
                                <span className={'settings-badge ' + (role.enabled ? 'positive' : '')}>
                                  {role.isMain ? '主 Agent' : role.enabled ? '已启用' : '已停用'}
                                </span>
                              </span>
                              <strong className="agent-identity" style={agentIdentityStyle(role.id, data.agentDisplayColors?.[role.id])}>{role.name}</strong>
                              <code>{role.id}</code>
                              <p>{role.description || '尚未填写能力说明，可在配置中添加职责与调用边界。'}</p>
                              <span className="agent-card-capabilities">
                                <span>
                                  <Icon name="tool" size={14} />
                                  {role.tools.length} 个工具
                                </span>
                                <span>
                                  <Icon name="skill" size={14} />
                                  {role.skills.length} 个 Skill
                                </span>
                              </span>
                              <span className="agent-card-bottom">
                                <span>
                                  {role.modelProfile ? '独立模型' : '跟随默认'}
                                  <strong>{profile?.name ?? '未配置'}</strong>
                                </span>
                                <Icon name="chevron" size={17} />
                              </span>
                            </button>
                          );
                        })}
                    </div>
                    {!data.roles.some((r) => matches(r.name, r.description, r.id)) && (
                      <Empty title="没有匹配的 Agent">试试其他名称、能力或 ID。</Empty>
                    )}
                    <div className="settings-footnote">
                      <Icon name="info" size={15} />主 Agent 负责任务协调，必须保持启用；专业 Agent 可以按需启停。
                    </div>
                  </>
                )}
              </>
            )}
            <div className="settings-page-footer">
              Agent Fabric{' '}
              <span>
                项目配置 · {data?.scenarioId ?? '—'}
                {data && ' / v' + data.scenarioVersion}
              </span>
            </div>
          </div>
        </div>
      </div>
      {confirmation && (
        <Dialog
          className="settings-confirm"
          titleId="confirm-title"
          onClose={() => {
            if (!busy) setConfirmation(null);
          }}
        >
          <span className="settings-confirm-icon">
            <Icon name="info" size={24} />
          </span>
          <h2 id="confirm-title">{confirmation.title}</h2>
          <p>{confirmation.description}</p>
          <div className="settings-inline-actions">
            <button className="btn" disabled={busy} onClick={() => setConfirmation(null)}>
              返回
            </button>
            <button
              className={'btn ' + (confirmation.danger ? 'danger' : 'primary')}
              disabled={busy}
              onClick={async () => {
                const current = confirmation;
                setConfirmation(null);
                await current.action();
              }}
            >
              {confirmation.label}
            </button>
          </div>
        </Dialog>
      )}
    </Dialog>
  );
}

interface FormProps {
  busy: boolean;
  canManage: boolean;
  run: Mutation;
  onDone: () => void;
  onCancel: () => void;
  onDirty: (dirty: boolean) => void;
}
function Field({ label, help, children }: { label: string; help?: string; children: ReactNode }) {
  return (
    <label className="settings-field">
      <span>{label}</span>
      {children}
      {help && <small>{help}</small>}
    </label>
  );
}
function FormActions({
  busy,
  disabled,
  label = '保存配置',
  onCancel,
  children,
}: {
  busy: boolean;
  disabled: boolean;
  label?: string;
  onCancel: () => void;
  children?: ReactNode;
}) {
  return (
    <div className="settings-savebar">
      <span>{children || '保存后对新任务生效'}</span>
      <div className="settings-inline-actions">
        <button type="button" className="btn" onClick={onCancel} disabled={busy}>
          取消
        </button>
        <button type="submit" className="btn primary" disabled={disabled || busy}>
          {busy ? '正在保存…' : label}
        </button>
      </div>
    </div>
  );
}
function ProviderForm({
  provider,
  busy,
  canManage,
  run,
  onDone,
  onCancel,
  onDirty,
}: FormProps & { provider?: SettingsData['providers'][number] }) {
  const editing = !!provider;
  const [baseUrl, setBaseUrl] = useState(provider?.baseUrl ?? '');
  const [apiKey, setApiKey] = useState('');
  const [api, setApi] = useState(provider?.api || 'openai-completions');
  const [available, setAvailable] = useState<Array<{ id: string; name: string }>>([]);
  const [selected, setSelected] = useState<string[]>([]);
  const [manual, setManual] = useState('');
  const [discovering, setDiscovering] = useState(false);
  const [discoverError, setDiscoverError] = useState('');
  const discover = async () => {
    if (!baseUrl.trim() && !editing) {
      setDiscoverError('请先填写服务地址');
      return;
    }
    setDiscovering(true);
    setDiscoverError('');
    try {
      const result = await discoverModels({
        baseUrl: baseUrl.trim(),
        apiKey,
        api,
        providerId: provider?.id,
      });
      setAvailable(result.models);
      setSelected(result.models.map((m) => m.id));
      onDirty(true);
      if (!result.models.length) setDiscoverError('服务返回空模型列表，可以手动填写模型 ID');
    } catch (err) {
      setDiscoverError(err instanceof Error ? err.message : '无法获取模型列表，可以手动填写模型 ID');
    } finally {
      setDiscovering(false);
    }
  };
  const toggle = (id: string) => {
    setSelected((current) => current.includes(id) ? current.filter((item) => item !== id) : [...current, id]);
    onDirty(true);
  };
  const addManual = () => {
    const id = manual.trim();
    if (!id) return;
    if (!available.some((m) => m.id === id)) setAvailable((current) => [...current, { id, name: id }]);
    if (!selected.includes(id)) setSelected((current) => [...current, id]);
    setManual('');
    onDirty(true);
  };
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const name = String(form.get('name')).trim();
    if (editing) {
      if (
        await run(
          () =>
            updateProvider(provider.id, {
              name,
              baseUrl: baseUrl.trim(),
              apiKey: apiKey.trim() || undefined,
              api,
            }),
          '服务配置已更新，将在新启动的 Agent 中生效',
        )
      )
        onDone();
      return;
    }
    const chosen = Array.from(new Set([...selected, ...available.filter((m) => selected.includes(m.id)).map((m) => m.id)]));
    if (
      await run(
        () =>
          addProvider({
            id: String(form.get('id')).trim(),
            name,
            baseUrl: baseUrl.trim(),
            apiKey: apiKey.trim() || undefined,
            api,
            models: chosen,
          }),
        '服务与模型已保存，主 Agent 将直接使用选中的模型',
      )
    )
      onDone();
  };
  return (
    <form className="settings-form" onSubmit={submit} onChange={() => onDirty(true)}>
      <fieldset disabled={busy || !canManage}>
        <section className="settings-form-section">
          <h2>{editing ? '编辑模型服务' : '连接模型服务'}</h2>
          <p>{editing ? '修改服务地址、接口类型或凭据；模型可在服务卡片中逐个编辑、添加或删除。' : '先填写服务地址和凭据，再获取该服务下的模型并勾选启用。配置保存在 AF 内，不会写入本机 Pi。'}</p>
          <div className="settings-form-grid">
            <Field label="显示名称" help="用于列表中识别服务商。">
              <input className="input" name="name" required defaultValue={provider?.name ?? ''} placeholder="例如：团队模型服务" maxLength={100} />
            </Field>
            <Field label="Provider ID" help={editing ? '创建后不可修改。' : '用于区分服务商，建议使用 openai、deepseek 或自定义名称。'}>
              <input
                className="input mono"
                name="id"
                required
                defaultValue={provider?.id ?? ''}
                disabled={editing}
                pattern="[a-zA-Z0-9][a-zA-Z0-9._\-]*"
                placeholder="例如：team-gateway"
                maxLength={100}
              />
            </Field>
            <Field label="服务地址" help={editing ? '修改后，后续新启动的 Agent 会使用新地址。' : 'OpenAI 兼容服务通常以 /v1 结尾；AF 会自动尝试 /models。'}>
              <input
                className="input mono"
                value={baseUrl}
                onChange={(event) => { setBaseUrl(event.target.value); onDirty(true); }}
                required={!editing}
                placeholder="https://api.example.com/v1"
                maxLength={500}
              />
            </Field>
            <Field label="API Key" help={editing ? `留空表示保留现有 Key${provider?.hasApiKey ? '（已保存）' : ''}；填写则替换。` : '只保存在 AF 服务端，不会回显到浏览器。'}>
              <input
                className="input mono"
                type="password"
                value={apiKey}
                onChange={(event) => { setApiKey(event.target.value); onDirty(true); }}
                placeholder={editing ? '留空保留现有 Key' : 'sk-…'}
                autoComplete="new-password"
                maxLength={1000}
              />
            </Field>
            <Field label="接口类型" help="服务端需要支持对应的请求格式。">
              <select className="input" value={api} onChange={(event) => { setApi(event.target.value); onDirty(true); }}>
                <option value="openai-completions">OpenAI 兼容 · Chat Completions</option>
                <option value="openai-responses">OpenAI · Responses</option>
                <option value="anthropic-messages">Anthropic Messages</option>
                <option value="google-generative-ai">Google Generative AI</option>
              </select>
            </Field>
          </div>
          {editing ? (
            <p className="hint">返回列表后，可在服务卡片的模型行继续编辑、添加或删除模型。</p>
          ) : (
            <>
              <div className="provider-discover">
                <button type="button" className="btn" onClick={() => void discover()} disabled={busy || discovering}>
                  {discovering ? '正在获取…' : '获取模型列表'}
                </button>
                <span className="hint">获取后勾选真正要启用的模型；也可以手动填写模型 ID。</span>
              </div>
              {discoverError && <div className="settings-feedback is-error">{discoverError}</div>}
              {available.length > 0 && (
                <div className="model-picker" role="group" aria-label="选择要启用的模型">
                  {available.map((model) => (
                    <label className="model-option" key={model.id}>
                      <input type="checkbox" checked={selected.includes(model.id)} onChange={() => toggle(model.id)} />
                      <span>
                        <strong>{model.name}</strong>
                        {model.name !== model.id && <code>{model.id}</code>}
                      </span>
                    </label>
                  ))}
                </div>
              )}
              <div className="model-manual">
                <input
                  className="input mono"
                  value={manual}
                  onChange={(event) => setManual(event.target.value)}
                  placeholder="手动填写模型 ID，例如 deepseek-chat"
                  maxLength={200}
                />
                <button type="button" className="btn" onClick={addManual} disabled={!manual.trim()}>添加模型</button>
              </div>
            </>
          )}
        </section>
        {!editing && (
          <div className="settings-notice">
            <Icon name="info" />
            <div>
              <strong>独立于本机 Pi</strong>
              <p>
                AF 会为每个任务使用自己的模型配置。你不需要先打开 Pi 设置模型；在 AF 中选中的模型会直接提供给 Agent。
              </p>
            </div>
          </div>
        )}
      </fieldset>
      <FormActions busy={busy} disabled={!canManage} label={editing ? '保存服务修改' : '保存服务与模型'} onCancel={onCancel} />
    </form>
  );
}
function ModelForm({
  data,
  provider,
  profile,
  busy,
  canManage,
  run,
  onDone,
  onCancel,
  onDirty,
}: FormProps & {
  data: SettingsData;
  provider?: string;
  profile?: SettingsData['profiles'][number];
}) {
  const editing = !!profile;
  const [profileId] = useState(() => profile?.id ?? clientId('model'));
  const [selectedProvider, setSelectedProvider] = useState(profile?.provider ?? provider ?? data.providers[0]?.id ?? '');
  const [modelName, setModelName] = useState(profile?.name ?? '');
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [loadingSuggestions, setLoadingSuggestions] = useState(false);
  useEffect(() => {
    let cancelled = false;
    const known = data.profiles
      .filter((item) => item.provider === selectedProvider)
      .map((item) => item.name)
      .filter(Boolean);
    if (profile?.name) known.push(profile.name);
    setSuggestions(Array.from(new Set(known)));
    if (!selectedProvider) return;
    setLoadingSuggestions(true);
    discoverModels({ providerId: selectedProvider })
      .then((result) => {
        if (cancelled) return;
        setSuggestions((current) => Array.from(new Set([...current, ...result.models.map((item) => item.id)])));
      })
      .catch(() => undefined)
      .finally(() => {
        if (!cancelled) setLoadingSuggestions(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedProvider, data.profiles, profile?.name]);
  const chooseModel = (name: string) => {
    setModelName(name);
    setPickerOpen(false);
    onDirty(true);
  };
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const name = modelName.trim();
    if (!name) return;
    const form = new FormData(event.currentTarget);
    const maxTokensRaw = String(form.get('maxTokens') ?? '').trim();
    const maxTokens = maxTokensRaw ? Number(maxTokensRaw) : undefined;
    if (maxTokens !== undefined && (!Number.isFinite(maxTokens) || maxTokens < 1)) return;
    const contextWindowRaw = String(form.get('contextWindow') ?? '').trim();
    const contextWindow = contextWindowRaw ? Number(contextWindowRaw) : undefined;
    if (contextWindow !== undefined && (!Number.isFinite(contextWindow) || contextWindow < 1000)) return;
    if (editing) {
      if (
        await run(
          () => updateModelProfile(profile.id, { name, maxTokens, contextWindow }),
          '模型已更新，后续新启动的 Agent 将使用新的模型名称',
        )
      )
        onDone();
      return;
    }
    if (
      await run(
        () =>
          addModelProfile({
            id: profileId,
            provider: selectedProvider,
            name,
            maxTokens,
            contextWindow,
          }),
        '模型已添加，可在服务卡片中设为默认或分配给 Agent',
      )
    )
      onDone();
  };
  return (
    <form className="settings-form" onSubmit={submit} onChange={() => onDirty(true)}>
      <fieldset disabled={busy || !canManage}>
        <section className="settings-form-section">
          <h2>{editing ? '编辑模型' : '模型信息'}</h2>
          <p>{editing ? '修改模型名称或 Token 预算，不会改变它所属的服务。' : '选择服务，然后从服务模型列表中选择，或直接手动填写模型 ID。'}</p>
          <div className="settings-form-grid">
            <Field label="服务" help={editing ? '模型所属服务创建后不可修改；如需更换，请添加新模型。' : undefined}>
              <select
                className="input"
                name="provider"
                required
                value={selectedProvider}
                disabled={editing}
                onChange={(event) => { setSelectedProvider(event.target.value); onDirty(true); }}
              >
                <option value="" disabled>
                  选择已登记的 Provider
                </option>
                {data.providers.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name} · {p.id}
                  </option>
                ))}
              </select>
            </Field>
            <Field label="模型 ID" help="可手动填写，也可点击右侧箭头从该服务已获取的模型中选择。">
              <div className="model-id-combo" onBlur={() => window.setTimeout(() => setPickerOpen(false), 120)}>
                <input
                  className="input mono"
                  name="name"
                  required
                  value={modelName}
                  onChange={(event) => { setModelName(event.target.value); onDirty(true); }}
                  placeholder="模型名称或部署 ID"
                  maxLength={200}
                  autoComplete="off"
                />
                <button
                  type="button"
                  className="model-id-toggle"
                  aria-label="选择模型"
                  aria-haspopup="listbox"
                  aria-expanded={pickerOpen}
                  onClick={() => setPickerOpen((open) => !open)}
                >
                  ▾
                </button>
                {pickerOpen && (
                  <div className="model-id-menu" role="listbox" aria-label="该服务可用的模型">
                    {suggestions.map((name) => {
                      const duplicate = !editing && data.profiles.some((item) => item.provider === selectedProvider && item.name === name);
                      return (
                        <button
                          key={name}
                          type="button"
                          role="option"
                          aria-selected={modelName === name}
                          className={modelName === name ? 'selected' : ''}
                          disabled={duplicate}
                          onMouseDown={(event) => event.preventDefault()}
                          onClick={() => chooseModel(name)}
                        >
                          <span>{name}</span>
                          {duplicate && <small>已添加</small>}
                        </button>
                      );
                    })}
                    {loadingSuggestions && <div className="model-id-empty">正在获取模型列表…</div>}
                    {!loadingSuggestions && suggestions.length === 0 && (
                      <div className="model-id-empty">该服务暂无模型列表，可直接手动填写模型 ID。</div>
                    )}
                  </div>
                )}
              </div>
            </Field>
            <Field label="Token 预算" help="单次执行的最大输出 token；留空使用默认值 8192。">
              <input className="input mono" name="maxTokens" type="number" min={1} defaultValue={profile?.maxTokens ?? ''} placeholder="8192" />
            </Field>
            <Field
              label="上下文窗口"
              help="模型的真实上下文长度（token）。Pi 用它计算压缩阈值，填错会导致该压缩时不压缩、或压缩过早。"
            >
              <input
                className="input mono"
                name="contextWindow"
                type="number"
                min={1000}
                defaultValue={(profile as any)?.contextWindow ?? ''}
                placeholder="128000"
              />
            </Field>
          </div>
        </section>
      </fieldset>
      <FormActions busy={busy} disabled={!canManage || (!editing && !data.providers.length)} label={editing ? '保存模型修改' : '添加模型'} onCancel={onCancel} />
    </form>
  );
}
const toolGroups = [
  {
    title: '研究与材料',
    description: '获取资料、读取材料、整理研究依据',
    ids: [
      'af.material_list',
      'af.material_read',
      'af.table_parse',
      'af.web_search',
      'af.web_fetch',
      'af.finding_commit',
    ],
  },
  {
    title: '协作与任务',
    description: '制定计划、委派执行、提交与验收结果',
    ids: [
      'af.plan',
      'af.plan_update',
      'af.delegate',
      'af.update_assignment',
      'af.review_result',
      'af.submit_result',
      'af.progress',
    ],
  },
  {
    title: '上下文与交付',
    description: '共享信息、向用户确认、生成报告',
    ids: ['af.context_read', 'af.context_commit', 'af.ask_user', 'af.report_render', 'af.archive_report'],
  },
];
function AgentForm({
  data,
  agentId,
  busy,
  canManage,
  run,
  onDone,
  onCancel,
  onDirty,
  onDelete,
}: FormProps & { data: SettingsData; agentId?: string; onDelete: () => void }) {
  const [savedId, setSavedId] = useState(agentId);
  const role = data.roles.find((r) => r.id === savedId);
  const [id, setId] = useState(agentId ?? '');
  const savedColor = savedId ? data.agentDisplayColors?.[savedId] ?? '' : '';
  const [color, setColor] = useState(savedColor);
  const defaultColor = agentColorPreset(id.trim());
  const colorPreview = { '--agent-ink': agentColorPreset(id.trim(), color).ink } as CSSProperties;
  const validationRef = useRef<HTMLDivElement>(null);
  const [draft, setDraft] = useState<AgentSettingsInput>(() => ({
    name: role?.name ?? '',
    description: role?.description ?? '',
    whenToUse: role?.whenToUse ?? '',
    prompt: role?.prompt ?? '',
    tools: role?.tools ?? [],
    skills: role?.skills ?? [],
    modelProfile: role?.modelProfile ?? null,
    enabled: role?.enabled ?? true,
  }));
  const [tab, setTab] = useState<'identity' | 'tools' | 'skills' | 'model'>('identity');
  const [filter, setFilter] = useState('');
  const [invalid, setInvalid] = useState('');
  const [baseline, setBaseline] = useState(() => JSON.stringify({ id, draft }));
  const draftKey = JSON.stringify({ id, draft });
  const configChanged = !savedId || draftKey !== baseline;
  const colorChanged = color !== savedColor;
  const changed = draftKey !== baseline || colorChanged;
  useEffect(() => {
    onDirty(changed);
  }, [changed, onDirty]);
  const update = <K extends keyof AgentSettingsInput>(key: K, value: AgentSettingsInput[K]) =>
    setDraft((prev) => ({ ...prev, [key]: value }));
  const toggle = (key: 'tools' | 'skills', value: string) =>
    update(key, draft[key].includes(value) ? draft[key].filter((v) => v !== value) : [...draft[key], value]);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy || !canManage) return;
    if (!configChanged) {
      if (savedId && colorChanged && await run(() => saveAgentDisplayColor(savedId, color || null), '显示颜色已保存')) onDone();
      return;
    }
    const isMainAgent = savedId === 'main' || !!role?.isMain;
    if (!/^[a-z0-9][a-z0-9-]*$/.test(id.trim()) || !draft.name.trim() || !draft.prompt.trim()) {
      setInvalid('请填写名称、有效的 Agent ID 和能力提示词。');
      setTab('identity');
      return;
    }
    if (!isMainAgent && (!draft.description.trim() || !draft.whenToUse.trim())) {
      setInvalid('专业 Agent 必须填写职责说明和适用时机，否则主 Agent 无法据此判断是否委派。');
      setTab('identity');
      return;
    }
    if (!savedId && data.roles.some((r) => r.id === id.trim())) {
      setInvalid('Agent ID 已存在，请换一个 ID。');
      setTab('identity');
      return;
    }
    setInvalid('');
    const body = {
      ...draft,
      name: draft.name.trim(),
      description: draft.description.trim(),
      whenToUse: draft.whenToUse.trim(),
    };
    const roleId = savedId ?? id.trim();
    const saved = await run(
      () => (savedId ? saveAgentSettings(roleId, body) : createAgentSettings({ ...body, id: roleId })),
      savedId ? 'Agent 配置已保存，新任务将使用新的场景快照' : 'Agent 已创建',
    );
    if (!saved) return;
    setSavedId(roleId);
    setBaseline(draftKey);
    if (colorChanged && !await run(() => saveAgentDisplayColor(roleId, color || null), 'Agent 配置与显示颜色已保存')) return;
    onDone();
  };
  useEffect(() => {
    if (invalid) validationRef.current?.focus();
  }, [invalid]);
  const tabs = [
    { id: 'identity', name: '基本信息与能力', count: null },
    { id: 'tools', name: '工具权限', count: draft.tools.length },
    { id: 'skills', name: 'Skills', count: draft.skills.length },
    { id: 'model', name: '模型', count: null },
  ] as const;
  const groups = [
    ...toolGroups,
    {
      title: '其他可用工具',
      description: '当前场景提供的其他能力',
      ids: data.availableTools.filter((t) => !toolGroups.some((g) => g.ids.includes(t))),
    },
  ];
  return (
    <form className="settings-form" onSubmit={submit} noValidate>
      <div className="agent-edit-summary">
        <div className="settings-entity-icon is-main">
          <Icon name="agent" size={24} />
        </div>
        <div>
          <strong className="agent-identity" style={colorPreview}>{draft.name || '未命名 Agent'}</strong>
          <span>{role?.isMain ? '主 Agent · 协调与决策' : '专业 Agent · 按需参与任务'}</span>
        </div>
        <label className="settings-toggle">
          <input
            type="checkbox"
            role="switch"
            checked={draft.enabled}
            disabled={busy || !canManage || role?.isMain}
            onChange={(e) => update('enabled', e.target.checked)}
          />
          <span className="toggle-track" />
          <span>{draft.enabled ? '已启用' : '已停用'}</span>
        </label>
      </div>
      <div className="agent-editor-tabs" role="tablist" aria-label="Agent 配置">
        {tabs.map((item, index) => (
          <button
            key={item.id}
            type="button"
            id={'agent-tab-' + item.id}
            role="tab"
            aria-selected={tab === item.id}
            aria-controls={'agent-panel-' + item.id}
            tabIndex={tab === item.id ? 0 : -1}
            onClick={() => setTab(item.id)}
            onKeyDown={(event) => {
              let next = index;
              if (event.key === 'ArrowRight') next = (index + 1) % tabs.length;
              else if (event.key === 'ArrowLeft') next = (index + tabs.length - 1) % tabs.length;
              else if (event.key === 'Home') next = 0;
              else if (event.key === 'End') next = tabs.length - 1;
              else return;
              event.preventDefault();
              setTab(tabs[next].id);
              document.getElementById('agent-tab-' + tabs[next].id)?.focus();
            }}
          >
            {item.name}
            {item.count !== null && <small>{item.count}</small>}
          </button>
        ))}
      </div>
      {invalid && (
        <div id="agent-validation" ref={validationRef} tabIndex={-1} className="settings-feedback is-error" role="alert">
          {invalid}
        </div>
      )}
      <fieldset disabled={busy || !canManage}>
        <section
          className="settings-form-section"
          role="tabpanel"
          id="agent-panel-identity"
          aria-labelledby="agent-tab-identity"
          hidden={tab !== 'identity'}
        >
          <h2>角色与职责</h2>
          <p>让主 Agent 知道它擅长什么、何时调用，以及有哪些边界。</p>
          <div className="settings-form-grid">
            <Field label="Agent 名称 *">
              <input
                className="input"
                value={draft.name}
                onChange={(e) => update('name', e.target.value)}
                placeholder="例如：财务分析 Agent"
                maxLength={100}
                aria-describedby={invalid ? 'agent-validation' : undefined}
                aria-invalid={!!invalid && !draft.name.trim()}
              />
            </Field>
            <Field label="Agent ID *" help={savedId ? '创建后不可修改。' : '小写字母、数字或连字符，用于任务委派。'}>
              <input
                className="input mono"
                value={id}
                disabled={!!savedId}
                onChange={(e) => setId(e.target.value)}
                placeholder="例如：financial-analyst"
                maxLength={80}
                aria-describedby={invalid ? 'agent-validation' : undefined}
                aria-invalid={!!invalid && !/^[a-z0-9][a-z0-9-]*$/.test(id)}
              />
            </Field>
          </div>
          <div className="settings-agent-color">
            <label className="settings-field" htmlFor="agent-display-color">
              <span>显示颜色</span>
              <span className="settings-agent-color-control">
                <span className="settings-agent-color-swatch" style={colorPreview} aria-hidden="true" />
                <select id="agent-display-color" className="input" value={color} onChange={(event) => setColor(event.target.value)} aria-describedby="agent-display-color-help">
                  <option value="">系统默认（{defaultColor.name}）</option>
                  {Object.entries(agentColors).map(([value, preset]) => <option key={value} value={value}>{preset.name}</option>)}
                </select>
              </span>
              <small id="agent-display-color-help">保存后，已有和新任务中的此 Agent 都会使用这个颜色。</small>
            </label>
          </div>
          <Field
            label={role?.isMain || savedId === 'main' ? '能力说明' : '职责说明 *'}
            help={
              role?.isMain || savedId === 'main'
                ? '简要介绍这个 Agent 的职责，会展示在列表中。'
                : '负责什么、不负责什么。专业 Agent 必填，主 Agent 据此判断是否应委派。'
            }
          >
            <textarea
              className="input"
              rows={2}
              value={draft.description}
              onChange={(e) => update('description', e.target.value)}
              placeholder="分析财务报表，评估偿债能力与现金流质量。"
              aria-invalid={!role?.isMain && savedId !== 'main' && !draft.description.trim()}
            />
          </Field>
          {!(role?.isMain || savedId === 'main') && (
            <Field
              label="适用时机 *"
              help="哪类任务、哪类模块应交给这个 Agent；与职责说明一同进入运行时的专业角色目录。"
            >
              <textarea
                className="input"
                rows={2}
                value={draft.whenToUse}
                onChange={(e) => update('whenToUse', e.target.value)}
                placeholder="任务涉及财务指标核验、报表复算或偿债分析时委派。"
              />
            </Field>
          )}
          <Field label="能力提示词 *" help="说明目标、工作方法、输出要求，以及何时需要向用户确认。">
            <textarea
              className="input settings-prompt"
              rows={12}
              value={draft.prompt}
              onChange={(e) => update('prompt', e.target.value)}
              placeholder="描述 Agent 的职责、工作步骤与输出要求…"
              aria-describedby={invalid ? 'agent-validation' : undefined}
              aria-invalid={!!invalid && !draft.prompt.trim()}
            />
          </Field>
        </section>
        <section
          className="settings-form-section"
          role="tabpanel"
          id="agent-panel-tools"
          aria-labelledby="agent-tab-tools"
          hidden={tab !== 'tools'}
        >
          <h2>
            工具权限 <span className="settings-badge">已选 {draft.tools.length}</span>
          </h2>
          <p>按职责授予所需工具。选择工具后，Agent 才能在任务中调用对应能力。</p>
          <label className="settings-search full">
            <Icon name="search" size={17} />
            <input
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder="搜索工具名称或 ID"
              aria-label="搜索工具"
            />
          </label>
          {groups.map((group) => {
            const ids = group.ids.filter(
              (t) => data.availableTools.includes(t) && (toolLabel(t) + t).toLowerCase().includes(filter.toLowerCase()),
            );
            if (!ids.length) return null;
            return (
              <div className="settings-tool-group" key={group.title}>
                <div className="settings-group-heading">
                  <div>
                    <h3>{group.title}</h3>
                    <p>{group.description}</p>
                  </div>
                  <button
                    className="settings-text-btn"
                    type="button"
                    onClick={() =>
                      update(
                        'tools',
                        ids.every((t) => draft.tools.includes(t))
                          ? draft.tools.filter((t) => !ids.includes(t))
                          : Array.from(new Set([...draft.tools, ...ids])),
                      )
                    }
                  >
                    {ids.every((t) => draft.tools.includes(t)) ? '取消本组' : '选择本组'}
                  </button>
                </div>
                <div className="settings-choice-grid">
                  {ids.map((tool) => (
                    <label
                      key={tool}
                      className={'settings-choice ' + (draft.tools.includes(tool) ? 'is-selected' : '')}
                    >
                      <input
                        type="checkbox"
                        checked={draft.tools.includes(tool)}
                        onChange={() => toggle('tools', tool)}
                      />
                      <span>
                        <strong>{toolLabel(tool)}</strong>
                        <code>{tool}</code>
                      </span>
                    </label>
                  ))}
                </div>
              </div>
            );
          })}
          {!data.availableTools.some((t) => (toolLabel(t) + t).toLowerCase().includes(filter.toLowerCase())) && (
            <Empty title="没有匹配的工具">尝试其他关键词。</Empty>
          )}
        </section>
        <section
          className="settings-form-section"
          role="tabpanel"
          id="agent-panel-skills"
          aria-labelledby="agent-tab-skills"
          hidden={tab !== 'skills'}
        >
          <h2>
            专业 Skills <span className="settings-badge">已选 {draft.skills.length}</span>
          </h2>
          <p>Skill 提供专业方法与工作规范，工具权限仍需在「工具权限」中单独配置。</p>
          {data.availableSkills.length ? (
            <div className="settings-skill-list">
              {data.availableSkills.map((skill) => (
                <label
                  className={'settings-choice skill-choice ' + (draft.skills.includes(skill.id) ? 'is-selected' : '')}
                  key={skill.id}
                >
                  <input
                    type="checkbox"
                    checked={draft.skills.includes(skill.id)}
                    onChange={() => toggle('skills', skill.id)}
                  />
                  <Icon name="skill" />
                  <span>
                    <strong>{skill.name}</strong>
                    {skill.description && <span>{skill.description}</span>}
                    <code>{skill.id}</code>
                  </span>
                </label>
              ))}
            </div>
          ) : (
            <Empty title="当前场景还没有可用 Skill">
              请在场景目录中添加包含 SKILL.md 的 Skill 文件夹，重载服务后即可在这里选择。
            </Empty>
          )}
          <div className="settings-footnote">
            <Icon name="info" size={15} />
            仅展示当前场景已安装的 Skill，选中后随新任务的场景快照加载。
          </div>
        </section>
        <section
          className="settings-form-section"
          role="tabpanel"
          id="agent-panel-model"
          aria-labelledby="agent-tab-model"
          hidden={tab !== 'model'}
        >
          <h2>模型选择</h2>
          <p>统一使用项目默认模型，或为这个 Agent 指定一个更适合它的模型。</p>
          <label className={'settings-choice model-choice ' + (!draft.modelProfile ? 'is-selected' : '')}>
            <input
              type="radio"
              name="agent-model-mode"
              checked={!draft.modelProfile}
              onChange={() => update('modelProfile', null)}
            />
            <span>
              <strong>跟随项目默认</strong>
              <span>新任务使用创建时的默认配置</span>
              <code>{data.profiles.find((p) => p.id === data.modelProfile)?.name}</code>
            </span>
            <span className="settings-badge">推荐</span>
          </label>
          <label className={'settings-choice model-choice ' + (draft.modelProfile ? 'is-selected' : '')}>
            <input
              type="radio"
              name="agent-model-mode"
              checked={!!draft.modelProfile}
              disabled={!data.profiles.length}
              onChange={() => update('modelProfile', data.modelProfile)}
            />
            <span>
              <strong>单独指定模型</strong>
              <span>该 Agent 使用独立配置，不跟随项目默认模型。</span>
            </span>
          </label>
          {draft.modelProfile && (
            <Field label="选择模型配置">
              <select
                className="input"
                value={draft.modelProfile}
                onChange={(e) => update('modelProfile', e.target.value)}
              >
                {data.providers.map((p) => (
                  <optgroup key={p.id} label={p.name}>
                    {data.profiles
                      .filter((m) => m.provider === p.id)
                      .map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.name} · {m.id}
                        </option>
                      ))}
                  </optgroup>
                ))}
              </select>
            </Field>
          )}
          <div className="settings-notice">
            <Icon name="info" />
            模型选择会写入场景配置，并在新任务启动 Agent 时生效。
          </div>
        </section>
      </fieldset>
      <FormActions
        busy={busy}
        disabled={!canManage || (!!savedId && !changed)}
        label={savedId ? '保存修改' : '创建 Agent'}
        onCancel={onCancel}
      >
        <span className={changed ? 'unsaved-indicator' : ''}>{changed ? '有未保存的修改' : '配置已同步'}</span>
      </FormActions>
      {agentId && !role?.isMain && (
        <div className="settings-danger-zone">
          <div>
            <strong>删除 Agent</strong>
            <p>从当前场景移除，已有任务的场景快照不受影响。</p>
          </div>
          <button type="button" className="btn danger" disabled={busy || !canManage} onClick={onDelete}>
            <Icon name="trash" size={16} />
            删除 Agent
          </button>
        </div>
      )}
    </form>
  );
}
