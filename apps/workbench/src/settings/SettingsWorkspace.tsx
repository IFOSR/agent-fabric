import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import {
  addModelProfile,
  addProvider,
  createAgentSettings,
  clientId,
  deleteAgentSettings,
  deleteModelProfile,
  deleteProvider,
  getSettings,
  saveAgentSettings,
  updateSettings,
} from '../api';
import type { AgentSettingsInput, SettingsData } from '../types';
import { toolLabel } from '../components';
import { Icon } from './Icon';
import './settings.css';

type Section = 'providers' | 'models' | 'agents';
type Editor = { kind: 'provider' } | { kind: 'model'; provider?: string } | { kind: 'agent'; id?: string } | null;
type Confirmation = {
  title: string;
  description: string;
  label: string;
  danger?: boolean;
  action: () => void | Promise<void>;
};
type Mutation = (operation: () => Promise<SettingsData>, success: string) => Promise<boolean>;
const sections = [
  { id: 'providers', title: 'Provider', subtitle: '管理模型服务来源', icon: 'provider' },
  { id: 'models', title: '模型配置', subtitle: '选择默认模型与参数', icon: 'model' },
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
}: {
  canManage: boolean;
  onClose: () => void;
  onChanged: () => void;
}) {
  const [data, setData] = useState<SettingsData | null>(null);
  const [section, setSection] = useState<Section>('providers');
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
      onChanged();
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
  const activeProfile = data?.profiles.find((p) => p.id === data.modelProfile);
  const sectionInfo = sections.find((item) => item.id === section)!;
  const title =
    editor?.kind === 'provider'
      ? '添加 Provider'
      : editor?.kind === 'model'
        ? '添加模型'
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
                {data
                  ? item.id === 'providers'
                    ? data.providers.length
                    : item.id === 'models'
                      ? data.profiles.length
                      : data.roles.length
                  : '—'}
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
                    ? '清晰定义配置，保存后用于新任务。已有任务保留原场景快照。'
                    : sectionInfo.subtitle + '。所有配置集中管理，按需分配给 Agent。'}
                </p>
              </div>
              {!editor && data && canManage && (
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
                  {section === 'providers' ? '添加 Provider' : section === 'models' ? '添加模型' : '创建 Agent'}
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
            {data && editor?.kind === 'provider' && (
              <ProviderForm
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
            {data && !editor && (
              <>
                {section === 'models' && (
                  <div className="settings-default">
                    <div className="settings-entity-icon">
                      <Icon name="model" size={22} />
                    </div>
                    <div>
                      <span className="settings-eyebrow">当前默认模型</span>
                      <strong>{activeProfile?.name ?? '未设置'}</strong>
                      <span>{activeProfile?.provider} · 未单独指定模型的 Agent 将使用此配置</span>
                    </div>
                    <span className="settings-badge positive">默认</span>
                  </div>
                )}
                {section === 'providers' && (
                  <div className="settings-notice">
                    <Icon name="info" />
                    <div>
                      <strong>连接由 Pi 宿主提供</strong>
                      <p>
                        在此登记 Provider 并管理它的模型。API Key 和服务地址继续由服务端配置；已登记不代表已验证连接。
                      </p>
                    </div>
                  </div>
                )}
                <div className="settings-list-toolbar">
                  <span>
                    {section === 'providers'
                      ? '已登记的服务商'
                      : section === 'models'
                        ? '可用模型配置'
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
                            <div className="provider-models">
                              {profiles.length ? (
                                profiles.map((p) => (
                                  <span key={p.id}>
                                    {p.name}
                                    {p.id === data.modelProfile && <small>默认</small>}
                                  </span>
                                ))
                              ) : (
                                <span className="settings-muted">尚未添加模型，添加后即可分配给 Agent</span>
                              )}
                            </div>
                            <div className="settings-record-footer">
                              <span>凭据由服务端管理</span>
                              <div className="settings-inline-actions">
                                <button
                                  className="btn"
                                  disabled={!canManage || busy}
                                  onClick={() => {
                                    setSection('models');
                                    openEditor({ kind: 'model', provider: provider.id });
                                  }}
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
                        {search ? '试试其他名称或清空搜索。' : '登记服务商后，继续添加模型配置。'}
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
                                      title: '删除模型配置？',
                                      description: '移除「' + profile.name + '」后，新任务将无法选择这个配置。',
                                      label: '删除模型',
                                      danger: true,
                                      action: async () => {
                                        await run(() => deleteModelProfile(profile.id), '模型配置已删除');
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
                              <strong>{role.name}</strong>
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
function ProviderForm({ busy, canManage, run, onDone, onCancel, onDirty }: FormProps) {
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    if (
      await run(
        () => addProvider({ id: String(form.get('id')).trim(), name: String(form.get('name')).trim() }),
        'Provider 已添加，接下来可以为它添加模型',
      )
    )
      onDone();
  };
  return (
    <form className="settings-form" onSubmit={submit} onChange={() => onDirty(true)}>
      <fieldset disabled={busy || !canManage}>
        <section className="settings-form-section">
          <h2>服务商信息</h2>
          <p>使用与 Pi 宿主一致的 Provider ID，确保模型能被正确调用。</p>
          <div className="settings-form-grid">
            <Field label="显示名称" help="用于列表中识别服务商。">
              <input className="input" name="name" required placeholder="例如：团队模型服务" maxLength={100} />
            </Field>
            <Field label="Provider ID" help="字母、数字、点、下划线或连字符；例如 openai、anthropic。">
              <input
                className="input mono"
                name="id"
                required
                pattern="[a-zA-Z0-9][a-zA-Z0-9._\-]*"
                placeholder="与服务端注册 ID 一致"
                maxLength={100}
              />
            </Field>
          </div>
        </section>
        <div className="settings-notice">
          <Icon name="info" />
          <div>
            <strong>服务端连接配置</strong>
            <p>
              此操作登记服务商，不会创建远程连接。请先在 Pi 宿主配置 API Key
              与服务地址，再添加可用模型。凭据不会发送到浏览器。
            </p>
          </div>
        </div>
      </fieldset>
      <FormActions busy={busy} disabled={!canManage} label="添加 Provider" onCancel={onCancel} />
    </form>
  );
}
function ModelForm({
  data,
  provider,
  busy,
  canManage,
  run,
  onDone,
  onCancel,
  onDirty,
}: FormProps & { data: SettingsData; provider?: string }) {
  const [profileId] = useState(() => clientId('model'));
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    if (
      await run(
        () =>
          addModelProfile({
            id: profileId,
            provider: String(form.get('provider')),
            name: String(form.get('name')).trim(),
          }),
        '模型已添加，可在模型列表设为默认或分配给 Agent',
      )
    )
      onDone();
  };
  return (
    <form className="settings-form" onSubmit={submit} onChange={() => onDirty(true)}>
      <fieldset disabled={busy || !canManage}>
        <section className="settings-form-section">
          <h2>模型信息</h2>
          <p>选择 Provider，填写要使用的模型名称。</p>
          <div className="settings-form-grid">
            <Field label="Provider">
              <select className="input" name="provider" required defaultValue={provider ?? ''}>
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
            <Field label="模型 ID" help="填写服务端可用的精确模型名称。">
              <input className="input mono" name="name" required placeholder="模型名称或部署 ID" maxLength={200} />
            </Field>
          </div>
        </section>
      </fieldset>
      <FormActions busy={busy} disabled={!canManage || !data.providers.length} label="添加模型" onCancel={onCancel} />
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
  const role = data.roles.find((r) => r.id === agentId);
  const [id, setId] = useState(agentId ?? '');
  const validationRef = useRef<HTMLDivElement>(null);
  const [draft, setDraft] = useState<AgentSettingsInput>(() => ({
    name: role?.name ?? '',
    description: role?.description ?? '',
    prompt: role?.prompt ?? '',
    tools: role?.tools ?? [],
    skills: role?.skills ?? [],
    modelProfile: role?.modelProfile ?? null,
    enabled: role?.enabled ?? true,
  }));
  const [tab, setTab] = useState<'identity' | 'tools' | 'skills' | 'model'>('identity');
  const [filter, setFilter] = useState('');
  const [invalid, setInvalid] = useState('');
  const baseline = useRef(JSON.stringify({ id, draft }));
  const changed = JSON.stringify({ id, draft }) !== baseline.current;
  useEffect(() => {
    onDirty(changed);
  }, [changed, onDirty]);
  const update = <K extends keyof AgentSettingsInput>(key: K, value: AgentSettingsInput[K]) =>
    setDraft((prev) => ({ ...prev, [key]: value }));
  const toggle = (key: 'tools' | 'skills', value: string) =>
    update(key, draft[key].includes(value) ? draft[key].filter((v) => v !== value) : [...draft[key], value]);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!/^[a-z0-9][a-z0-9-]*$/.test(id.trim()) || !draft.name.trim() || !draft.prompt.trim()) {
      setInvalid('请填写名称、有效的 Agent ID 和能力提示词。');
      setTab('identity');
      return;
    }
    if (!agentId && data.roles.some((r) => r.id === id.trim())) {
      setInvalid('Agent ID 已存在，请换一个 ID。');
      setTab('identity');
      return;
    }
    setInvalid('');
    const body = { ...draft, name: draft.name.trim(), description: draft.description.trim() };
    if (
      await run(
        () => (agentId ? saveAgentSettings(agentId, body) : createAgentSettings({ ...body, id: id.trim() })),
        agentId ? 'Agent 配置已保存，新任务将使用新的场景快照' : 'Agent 已创建；请在主 Agent 提示词中说明何时委派它',
      )
    )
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
          <strong>{draft.name || '未命名 Agent'}</strong>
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
            <Field label="Agent ID *" help={agentId ? '创建后不可修改。' : '小写字母、数字或连字符，用于任务委派。'}>
              <input
                className="input mono"
                value={id}
                disabled={!!agentId}
                onChange={(e) => setId(e.target.value)}
                placeholder="例如：financial-analyst"
                maxLength={80}
                aria-describedby={invalid ? 'agent-validation' : undefined}
                aria-invalid={!!invalid && !/^[a-z0-9][a-z0-9-]*$/.test(id)}
              />
            </Field>
          </div>
          <Field label="能力说明" help="简要介绍这个 Agent 的职责，会展示在列表中。">
            <textarea
              className="input"
              rows={2}
              value={draft.description}
              onChange={(e) => update('description', e.target.value)}
              placeholder="分析财务报表，评估偿债能力与现金流质量。"
            />
          </Field>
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
        disabled={!canManage || (agentId ? !changed : false)}
        label={agentId ? '保存修改' : '创建 Agent'}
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
