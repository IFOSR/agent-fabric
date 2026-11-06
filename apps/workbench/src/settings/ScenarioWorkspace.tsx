import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import {
  answerScenarioRequest,
  applyScenarioDraft,
  createScenarioConnection,
  excludeScenarioSource,
  getScenario,
  getScenarioDiff,
  getScenarioPreview,
  patchScenarioDraft,
  recoverScenario,
  revokeScenarioConnection,
  sendScenarioMessage,
  uploadScenarioExtension,
  uploadScenarioSource,
  verifyModelProfile,
  verifyScenarioConnection,
} from '../api';
import type { ScenarioPreview, ScenarioWorkspaceState } from '../types';
import { Markdown } from '../Markdown';
import { groupThinkingMessages } from '../thinking';
import { Icon } from './Icon';

type Tab = 'chat' | 'preview' | 'sources' | 'extensions';

const STATUS_LABEL: Record<string, string> = {
  MODEL_REQUIRED: '需要先配置模型',
  BUILDING: '正在建设场景',
  READY: '已可使用',
};
const MODEL_LABEL: Record<string, string> = {
  NOT_CONFIGURED: '未配置模型',
  UNVERIFIED: '模型待验证',
  VERIFIED: '模型已验证',
  DEPLOYMENT: '部署侧模型',
};
const DRAFT_LABEL: Record<string, string> = {
  EDITING: '草稿编辑中',
  NEEDS_INPUT: '草稿待补充',
  VALIDATING: '正在校验',
  READY_TO_APPLY: '草稿可应用',
  APPLIED: '已应用',
  DISCARDED: '已丢弃',
};

export function ScenarioWorkspace({
  canManage,
  onOpenProviders,
  onChanged,
}: {
  canManage: boolean;
  onOpenProviders: () => void;
  onChanged: () => void;
}) {
  const [data, setData] = useState<ScenarioWorkspaceState | null>(null);
  const [preview, setPreview] = useState<ScenarioPreview | null>(null);
  const [tab, setTab] = useState<Tab>('chat');
  const [input, setInput] = useState('');
  const [sending, setSending] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; error: boolean } | null>(null);
  const [streaming, setStreaming] = useState<{ messageId: string; text: string; thinking: string } | null>(
    null,
  );
  const [requestAnswers, setRequestAnswers] = useState<Record<string, string>>({});
  const [diff, setDiff] = useState<any[] | null>(null);
  const [form, setForm] = useState({ name: '', goal: '', scope: '', outOfScope: '', deliverables: '' });
  const [expandedRole, setExpandedRole] = useState<string | null>(null);
  const [roleDraft, setRoleDraft] = useState<{ name: string; description: string; whenToUse: string; prompt: string; tools: string[] } | null>(null);
  const [templateDraft, setTemplateDraft] = useState<string | null>(null);
  const [bindRole, setBindRole] = useState('main');
  const [bindSkill, setBindSkill] = useState('');
  const [connectionForm, setConnectionForm] = useState({ name: '', baseUrl: '', credential: '', connectionType: 'finance-system', pluginId: '' });
  const chatRef = useRef<HTMLDivElement | null>(null);
  const chatStickRef = useRef(true);
  const chatSignalRef = useRef(0);
  const [showJump, setShowJump] = useState(false);
  const [newWhileAway, setNewWhileAway] = useState(false);
  const sourceRef = useRef<HTMLInputElement | null>(null);
  const extensionRef = useRef<HTMLInputElement | null>(null);

  const load = useCallback(
    async (withPreview = false) => {
      try {
        const next = await getScenario();
        setData(next);
        setForm({
          name: next.current?.business.name ?? '',
          goal: next.current?.business.goal ?? '',
          scope: next.current?.business.scope ?? '',
          outOfScope: next.current?.business.outOfScope ?? '',
          deliverables: next.current?.business.deliverables ?? '',
        });
        if (withPreview && next.draft && next.draft.status !== 'APPLIED') {
          try {
            setPreview(await getScenarioPreview(next.draft.id));
          } catch {
            setPreview(null);
          }
        }
      } catch (err) {
        setFeedback({ text: err instanceof Error ? err.message : '加载业务场景失败', error: true });
      } finally {
        setLoading(false);
      }
    },
    [],
  );

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    if (!data?.building) return;
    const timer = window.setInterval(() => void load(true), 1800);
    return () => window.clearInterval(timer);
  }, [data?.building, load]);
  useEffect(() => {
    if (tab === 'preview' && data?.draft && !preview) void openPreview();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, data?.draft?.id]);
  useEffect(() => {
    const taskId = data?.workspace.builderTaskId;
    if (!taskId) return;
    const source = new EventSource('/api/scenario/events');
    source.addEventListener('message.delta', (event) => {
      try {
        const payload = JSON.parse((event as MessageEvent).data);
        if (payload.taskId !== taskId) return;
        const channel = payload.channel === 'thinking' ? 'thinking' : 'text';
        const value = payload.replace ? payload.content : payload.delta;
        if (!value) return;
        setStreaming((current) => {
          const base =
            current && current.messageId === payload.messageId
              ? current
              : { messageId: payload.messageId, text: '', thinking: '' };
          return channel === 'thinking'
            ? { ...base, thinking: payload.replace ? value : base.thinking + value }
            : { ...base, text: payload.replace ? value : base.text + value };
        });
      } catch {
        /* ignore malformed delta */
      }
    });
    source.addEventListener('af.event', (event) => {
      try {
        const payload = JSON.parse((event as MessageEvent).data);
        const type = String(payload.type ?? '');
        if (
          type === 'message.assistant' ||
          type.startsWith('scenario.') ||
          type === 'execution.started' ||
          type === 'execution.settled' ||
          type === 'execution.running' ||
          type.startsWith('request.') ||
          type === 'tool.started' ||
          type === 'tool.completed'
        ) {
          void load(type !== 'message.assistant' && type !== 'scenario.draft_patched').then(() => {
            if (type === 'message.assistant') setStreaming(null);
          });
        }
      } catch {
        /* ignore malformed event */
      }
    });
    return () => source.close();
  }, [data?.workspace.builderTaskId, load]);
  const chatSignal =
    (data?.messages.length ?? 0) +
    (data?.requests.length ?? 0) +
    (streaming?.text.length ?? 0) +
    (streaming?.thinking.length ?? 0) +
    (sending ? 1 : 0);
  useEffect(() => {
    const element = chatRef.current;
    const changed = chatSignal !== chatSignalRef.current;
    chatSignalRef.current = chatSignal;
    if (!element) return;
    if (chatStickRef.current) {
      element.scrollTop = element.scrollHeight;
      setShowJump(false);
      setNewWhileAway(false);
    } else if (changed) {
      setShowJump(true);
      setNewWhileAway(true);
    }
  }, [chatSignal]);
  const jumpToLatest = () => {
    const element = chatRef.current;
    if (!element) return;
    element.scrollTop = element.scrollHeight;
    chatStickRef.current = true;
    setShowJump(false);
    setNewWhileAway(false);
  };
  const handleChatScroll = () => {
    const element = chatRef.current;
    if (!element) return;
    const distance = element.scrollHeight - element.scrollTop - element.clientHeight;
    const stick = distance <= 80;
    chatStickRef.current = stick;
    if (stick) {
      setShowJump(false);
      setNewWhileAway(false);
    } else {
      setShowJump(true);
    }
  };
  useEffect(() => {
    if (!preview) return;
    const business = preview.groups.find((g) => g.key === 'business');
    if (business?.items) {
      const value = (label: string) => business.items?.find((i) => i.label === label)?.value ?? '';
      setForm({
        name: value('业务名称'),
        goal: value('业务目标'),
        scope: value('范围'),
        outOfScope: value('不承诺事项'),
        deliverables: value('交付要求'),
      });
    }
    const delivery = preview.groups.find((g) => g.key === 'delivery');
    setTemplateDraft(delivery?.template ?? '');
  }, [preview?.draftId, preview?.draftSeq]);

  const run = async (operation: () => Promise<unknown>, success: string, withPreview = true) => {
    if (busy) return;
    setBusy(true);
    setFeedback(null);
    try {
      await operation();
      setFeedback({ text: success, error: false });
      await load(withPreview);
      onChanged();
    } catch (err) {
      setFeedback({ text: err instanceof Error ? err.message : '操作失败', error: true });
    } finally {
      setBusy(false);
    }
  };

  const send = async (event?: FormEvent) => {
    event?.preventDefault();
    const content = input.trim();
    if (!content || sending) return;
    setSending(true);
    setStreaming(null);
    setInput('');
    setFeedback(null);
    chatStickRef.current = true;
    setShowJump(false);
    setNewWhileAway(false);
    try {
      const result: any = await sendScenarioMessage(content);
      await load(Boolean(result?.turn?.applied || result?.queued));
      onChanged();
    } catch (err) {
      setFeedback({ text: err instanceof Error ? err.message : '发送失败', error: true });
      setInput(content);
    } finally {
      setSending(false);
    }
  };

  const openPreview = async () => {
    if (!data?.draft) {
      setFeedback({ text: '还没有草稿。先向 AF 描述业务，会自动生成草稿。', error: true });
      return;
    }
    setBusy(true);
    setFeedback(null);
    try {
      setPreview(await getScenarioPreview(data.draft.id));
    } catch (err) {
      setFeedback({ text: err instanceof Error ? err.message : '读取预览失败', error: true });
    } finally {
      setBusy(false);
    }
  };

  const saveBusiness = async () => {
    if (!data?.draft) return;
    await run(
      () =>
        patchScenarioDraft(data.draft!.id, data.draft!.seq, {
          business: {
            name: form.name,
            goal: form.goal,
            scope: form.scope,
            outOfScope: form.outOfScope,
            deliverables: form.deliverables,
          },
        }),
      '业务定义已保存到草稿（尚未生效）',
    );
  };

  const saveRole = async (roleId: string) => {
    if (!data?.draft || !roleDraft) return;
    await run(
      () =>
        patchScenarioDraft(data.draft!.id, data.draft!.seq, {
          roles: {
            [roleId]: {
              name: roleDraft.name,
              description: roleDraft.description,
              whenToUse: roleDraft.whenToUse,
              prompt: roleDraft.prompt,
              tools: roleDraft.tools,
            },
          },
        }),
      'Agent 配置已保存到草稿（尚未生效）',
    );
  };

  const saveTemplate = async () => {
    if (!data?.draft || templateDraft === null) return;
    await run(
      () => patchScenarioDraft(data.draft!.id, data.draft!.seq, { delivery: { template: templateDraft } }),
      '交付模板已保存到草稿（尚未生效）',
    );
  };

  const apply = async () => {
    if (!data?.draft) return;
    setBusy(true);
    setFeedback(null);
    try {
      const current = preview ?? (await getScenarioPreview(data.draft.id));
      if (!current.applicable) {
        setFeedback({ text: '配置尚未达到可应用条件，请先修复校验问题。', error: true });
        setPreview(current);
        return;
      }
      await applyScenarioDraft(current.draftId, current.draftSeq, current.previewDigest);
      setFeedback({ text: '已应用为当前配置。新业务任务将使用这份配置，已有任务保持原定义。', error: false });
      setPreview(null);
      await load();
      onChanged();
    } catch (err) {
      setFeedback({ text: err instanceof Error ? err.message : '应用失败', error: true });
      await load(true);
    } finally {
      setBusy(false);
    }
  };

  const answerBuilderRequest = async (
    requestId: string,
    body: { value?: string; selected?: string[]; note?: string },
  ) => {
    if (!canManage || busy) return;
    setBusy(true);
    setFeedback(null);
    try {
      await answerScenarioRequest(requestId, body);
      setRequestAnswers((current) => ({ ...current, [requestId]: '' }));
      await load(true);
    } catch (err) {
      setFeedback({ text: err instanceof Error ? err.message : '提交确认失败', error: true });
    } finally {
      setBusy(false);
    }
  };

  const bindSkillToRole = async () => {
    const extension = data?.extensions.find((e) => e.id === bindSkill);
    const role = preview?.groups.find((g) => g.key === 'roles')?.roles?.find((r) => r.id === bindRole);
    if (!data?.draft || !extension || !role) {
      setFeedback({ text: '请选择角色和已安装的 Skill', error: true });
      return;
    }
    const existing = role.skills.map((s) => ({ extensionId: s.id, digest: s.digest, name: s.name, status: s.status }));
    await run(
      () =>
        patchScenarioDraft(data.draft!.id, data.draft!.seq, {
          roles: { [bindRole]: { skills: [...existing, { extensionId: extension.id, digest: extension.digest, name: extension.name }] } },
        }),
      'Skill 已绑定到草稿中的角色（应用后对新任务生效）',
    );
  };

  const bindConnectionToPlugin = async (connectionId: string) => {
    const plugin = data?.extensions.find((e) => e.kind === 'plugin');
    if (!data?.draft || !plugin) {
      setFeedback({ text: '先上传插件 manifest，再绑定连接', error: true });
      return;
    }
    const operations = (plugin.manifest?.operations ?? []) as Array<{ id: string }>;
    const bindings = operations.map((op) => ({
      pluginId: plugin.id,
      operationId: op.id,
      connectionId,
      status: 'NEEDS_CONNECTION',
    }));
    await run(
      () => patchScenarioDraft(data.draft!.id, data.draft!.seq, { pluginBindings: bindings }),
      '插件操作已写入草稿，请先验证连接后再应用',
    );
  };

  const chatMessages = useMemo(
    () => groupThinkingMessages(data?.messages ?? []),
    [data?.messages],
  );
  const roleGroup = preview?.groups.find((g) => g.key === 'roles');
  const deliveryGroup = preview?.groups.find((g) => g.key === 'delivery');
  const skillOptions = useMemo(
    () => (data?.extensions ?? []).filter((e) => e.kind === 'skill' && e.status === 'INSTALLED'),
    [data?.extensions],
  );
  const editable = Boolean(canManage && !busy);
  const draftStatus = data?.draft?.status ?? '';
  const applied = Boolean(data?.current);
  const state = data?.readiness.state ?? 'BUILDING';

  if (loading && !data) {
    return (
      <div className="settings-skeleton" role="status" aria-label="正在加载业务场景">
        <div />
        <div />
        <span>正在读取业务场景…</span>
      </div>
    );
  }

  return (
    <div className="scenario-workspace" data-busy={busy ? '1' : '0'}>
      <input
        ref={sourceRef}
        type="file"
        hidden
        accept=".md,.markdown,.txt,.csv,.json,.pdf"
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.currentTarget.value = '';
          if (file) {
            void run(async () => {
              await uploadScenarioSource(file);
              await sendScenarioMessage(`我上传了资料「${file.name}」，请结合它理解业务；如果与当前规则冲突请指出。`);
            }, `资料「${file.name}」已保存`);
          }
        }}
      />
      {feedback && (
        <div className={'settings-feedback ' + (feedback.error ? 'is-error' : 'is-success')} role={feedback.error ? 'alert' : 'status'}>
          <Icon name={feedback.error ? 'info' : 'check'} />
          <span>{feedback.text}</span>
          <button className="settings-icon-btn" aria-label="关闭提示" onClick={() => setFeedback(null)}>
            <Icon name="close" size={16} />
          </button>
        </div>
      )}

      <section className="scenario-status" aria-label="场景状态">
        <div className="scenario-status-main">
          <span className={'scenario-pill ' + (state === 'READY' ? 'is-ready' : state === 'MODEL_REQUIRED' ? 'is-warning' : 'is-building')}>
            {STATUS_LABEL[state] ?? state}
          </span>
          <div>
            <strong>{data?.current?.business.name || '尚未完成业务定义'}</strong>
            <p>
              {data?.current
                ? `当前生效修订 ${data.current.revisionId} · ${data.current.roles.filter((r) => r.enabled).length} 个角色`
                : '从对话开始即可。不需要上传文件，也不需要填写技术表单。'}
            </p>
          </div>
        </div>
        <div className="scenario-status-side">
          <span className={'scenario-model-chip ' + (data?.readiness.model.state === 'VERIFIED' ? 'is-ok' : '')}>
            <Icon name="model" size={15} />
            {MODEL_LABEL[data?.readiness.model.state ?? 'NOT_CONFIGURED']}
            {data?.readiness.model.name ? ` · ${data.readiness.model.name}` : ''}
          </span>
          {canManage && data?.readiness.model.state !== 'VERIFIED' && (
            <button
              className="btn"
              disabled={busy || data?.readiness.model.state === 'NOT_CONFIGURED'}
              onClick={() => {
                const profile = data?.readiness.model.profile;
                if (profile) void run(() => verifyModelProfile(profile), '模型已完成真实调用验证');
                else onOpenProviders();
              }}
            >
              {data?.readiness.model.state === 'NOT_CONFIGURED' ? '去配置模型' : '验证模型'}
            </button>
          )}
          {data?.draft && (
            <span className="scenario-draft-chip">
              {DRAFT_LABEL[draftStatus] ?? draftStatus} · seq {data.draft.seq}
            </span>
          )}
        </div>
      </section>

      {(state === 'MODEL_REQUIRED' || !applied) && (
        <div className="settings-notice">
          <Icon name="info" />
          <div>
            {state === 'MODEL_REQUIRED' ? (
              <>
                <strong>还没有可调用的模型</strong>
                <p>可以先上传资料和描述业务；AI 理解与生成需要先配置并验证模型。文件保存和文本抽取不依赖模型。</p>
                <button className="btn" style={{ marginTop: 8 }} onClick={onOpenProviders}>
                  打开服务与模型
                </button>
              </>
            ) : (
              <>
                <strong>当前是草稿，尚未生效</strong>
                <p>对话、预览和保存草稿都不会改变当前配置。只有你点击“确认应用”或明确说“确认应用”后，新业务任务才会使用这份配置。</p>
              </>
            )}
          </div>
        </div>
      )}

      {data?.stalled && (
        <div className="settings-notice is-warning">
          <Icon name="info" />
          <div>
            <strong>上一次处理被中断了</strong>
            <p>
              AF 在等待确认时服务重启，原执行进程已结束。你的对话、草稿和已答确认都已保存，可以继续上次的处理。
            </p>
            <button
              className="btn"
              style={{ marginTop: 8 }}
              disabled={!canManage || busy}
              onClick={() => void run(() => recoverScenario(), '已从上次中断处继续')}
            >
              继续上次处理
            </button>
          </div>
        </div>
      )}
      {data?.building && !data?.stalled && (
        <div className="scenario-working" role="status">
          <span className="scenario-working-dot" />
          {data?.requests.some((request) => request.status === 'PENDING')
            ? 'AF 正在等待你的确认…'
            : 'AF 正在处理…'}
        </div>
      )}
      <div className="scenario-tabs" role="tablist" aria-label="业务场景视图">
        {[
          ['chat', '与 AF 对话'],
          ['preview', '预览与修改'],
          ['sources', `资料${data?.sources.length ? ` · ${data.sources.length}` : ''}`],
          ['extensions', `扩展与连接${data?.extensions.length ? ` · ${data.extensions.length}` : ''}`],
        ].map(([id, label]) => (
          <button
            key={id}
            role="tab"
            aria-selected={tab === id}
            className={tab === id ? 'is-active' : ''}
            onClick={() => {
              setTab(id as Tab);
              if (id === 'preview') void openPreview();
            }}
          >
            {label}
          </button>
        ))}
      </div>

      {tab === 'chat' && (
        <section className="scenario-chat" role="tabpanel">
          <div className="scenario-chat-log" ref={chatRef} onScroll={handleChatScroll}>
            {!data?.messages.length && (
              <div className="scenario-empty">
                <Icon name="agent" size={26} />
                <h3>直接告诉 AF 你要做什么</h3>
                <p>例如：“我们做设备招投标，希望根据招标文件生成技术和商务响应，合规检查要单独做。”</p>
                <p>AF 会每轮只问少量关键问题，并从对话逐步生成业务定义、团队分工、Prompt 和交付模板。资料上传是可选的。</p>
              </div>
            )}
            {chatMessages.map((message) => (
              <article key={message.id} className={'scenario-message ' + (message.sender === 'user' ? 'is-user' : 'is-af')}>
                <span className="scenario-message-meta">
                  {message.sender === 'user' ? '你' : 'AF'} · {new Date(message.createdAt).toLocaleString()}
                </span>
                {message.thinking && message.sender !== 'user' && (
                  <details className="scenario-thinking-history">
                    <summary>
                      思考过程
                      {message.thinkingCount && message.thinkingCount > 1
                        ? ` · ${message.thinkingCount} 段`
                        : ''}
                      {' · '}
                      {message.thinking.length} 字
                    </summary>
                    <pre>{message.thinking}</pre>
                  </details>
                )}
                {message.sender === 'user' ? <p className="scenario-user-text">{message.content}</p> : <Markdown text={message.content} />}
              </article>
            ))}
            {(data?.requests ?? [])
              .filter((request) => request.status === 'PENDING')
              .map((request) => (
                <article className="scenario-request" key={request.id}>
                  <span className="scenario-request-eyebrow">
                    <Icon name="info" size={14} /> 需要你确认
                  </span>
                  <strong>{request.title}</strong>
                  <p>{request.body}</p>
                  {request.options.length > 0 && (
                    <div className="scenario-request-options">
                      {request.options.map((option) => (
                        <button
                          key={option}
                          className="btn"
                          disabled={!editable}
                          onClick={() => void answerBuilderRequest(request.id, { value: option, selected: [option] })}
                        >
                          {option}
                        </button>
                      ))}
                    </div>
                  )}
                  <div className="scenario-request-note">
                    <textarea
                      rows={2}
                      placeholder="也可以补充你的判断或调整意见…"
                      value={requestAnswers[request.id] ?? ''}
                      disabled={!editable}
                      onChange={(e) =>
                        setRequestAnswers((current) => ({ ...current, [request.id]: e.target.value }))
                      }
                    />
                    <button
                      className="btn primary"
                      disabled={!editable || !(requestAnswers[request.id] ?? '').trim()}
                      onClick={() =>
                        void answerBuilderRequest(request.id, {
                          value: (requestAnswers[request.id] ?? '').trim(),
                          note: (requestAnswers[request.id] ?? '').trim(),
                        })
                      }
                    >
                      提交确认
                    </button>
                  </div>
                </article>
              ))}
            {streaming?.text && (
              <article className="scenario-message is-af is-streaming">
                <span className="scenario-message-meta">AF · 正在回复</span>
                {streaming.thinking && (
                  <div className="scenario-thinking-live">
                    <span className="scenario-thinking-label">正在思考</span>
                    <pre>{streaming.thinking}</pre>
                  </div>
                )}
                {streaming.text ? <Markdown text={streaming.text} /> : null}
                <span className="scenario-caret" aria-hidden="true" />
              </article>
            )}
            {sending && !streaming?.text && (
              <div className="scenario-typing">AF 正在整理你的说明…</div>
            )}
            {!sending &&
              !streaming?.text &&
              data?.building &&
              !(data?.requests ?? []).some((request) => request.status === 'PENDING') && (
                <div className="scenario-typing">AF 正在处理…</div>
              )}
            {showJump && (
              <button type="button" className="scenario-jump" onClick={jumpToLatest}>
                {newWhileAway ? '有新内容 · 回到最新' : '回到最新'}
              </button>
            )}
          </div>
          {data?.sources.some((s) => !s.excluded && s.state === 'READY') && (
            <p className="scenario-hint">
              <Icon name="skill" size={14} /> 已结合 {data.sources.filter((s) => !s.excluded && s.state === 'READY').length} 份资料理解；你可以随时继续补充。
            </p>
          )}
          <form className="scenario-composer" onSubmit={send}>
            <textarea
              aria-label="给 AF 描述业务或提出修改"
              placeholder={canManage ? '描述业务、回答追问，或说“预览一下”“把合规独立成一个角色”“确认应用”…' : '当前身份只能查看'}
              value={input}
              disabled={!canManage || sending}
              onChange={(e) => setInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) void send();
              }}
            />
            <div className="scenario-composer-actions">
              <div>
                <button type="button" className="btn" disabled={!canManage || busy} onClick={() => sourceRef.current?.click()}>
                  <Icon name="plus" size={15} /> 上传资料（可选）
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={!canManage || busy || !data?.draft}
                  onClick={() => {
                    setTab('preview');
                    void openPreview();
                  }}
                >
                  预览草稿
                </button>
              </div>
              <button className="btn primary" type="submit" disabled={!canManage || sending || !input.trim()}>
                {sending ? '整理中…' : '发送'}
              </button>
            </div>
          </form>
          <div className="scenario-quick">
            {['预览一下当前草稿', '把合规检查独立成一个角色', '还需要补充哪些信息？', '确认应用'].map((text) => (
              <button key={text} disabled={!canManage || sending} onClick={() => { setInput(text); }}>
                {text}
              </button>
            ))}
          </div>
        </section>
      )}

      {tab === 'preview' && (
        <section className="scenario-preview" role="tabpanel">
          {!preview && (
            <div className="scenario-empty">
              <Icon name="edit" size={26} />
              <h3>还没有可预览的草稿</h3>
              <p>先在对话中描述业务，AF 会生成草稿；只预览不会生效。</p>
              <button className="btn primary" onClick={() => setTab('chat')}>去对话</button>
            </div>
          )}
          {preview && (
            <>
              <div className="scenario-preview-head">
                <div>
                  <strong>草稿预览 · seq {preview.draftSeq}</strong>
                  <p>下面是实际会生效的内容。修改后需要重新查看，确认应用会绑定当前预览。</p>
                </div>
                <div className="scenario-inline-actions">
                  <button
                    className="btn"
                    disabled={busy}
                    onClick={() =>
                      void run(async () => {
                        const result: any = await getScenarioDiff(preview.draftId);
                        setDiff(result.changes ?? []);
                      }, '差异已更新', false)
                    }
                  >
                    查看差异
                  </button>
                  <button className="btn primary" disabled={!editable || !preview.applicable} onClick={() => void apply()}>
                    确认应用
                  </button>
                </div>
              </div>
              {!preview.applicable && (
                <div className="settings-notice is-warning">
                  <Icon name="info" />
                  <div>
                    <strong>还不能应用</strong>
                    <p>{preview.validation.issues.filter((i) => i.severity === 'error').map((i) => i.message).join('；') || '请补齐必要信息'}</p>
                  </div>
                </div>
              )}
              {preview.gaps.length > 0 && (
                <div className="scenario-gaps">
                  <strong>待补充</strong>
                  <ul>{preview.gaps.map((gap) => <li key={gap}>{gap}</li>)}</ul>
                </div>
              )}
              {diff && (
                <div className="scenario-diff">
                  <div className="scenario-diff-head">
                    <strong>与当前生效配置的差异 · {diff.length} 项</strong>
                    <button className="link" onClick={() => setDiff(null)}>收起</button>
                  </div>
                  {diff.length === 0 && <p className="settings-muted">草稿与当前配置一致。</p>}
                  {diff.slice(0, 60).map((change, index) => (
                    <div className="scenario-diff-row" key={`${change.pointer}-${index}`}>
                      <code>{change.pointer}</code>
                      <span>{change.kind === 'create' ? change.summary : `${String(change.before ?? '')} → ${String(change.after ?? '')}`}</span>
                    </div>
                  ))}
                </div>
              )}

              <article className="scenario-card">
                <h3>业务目标与边界</h3>
                <div className="scenario-form-grid">
                  {([
                    ['name', '业务名称'],
                    ['goal', '业务目标'],
                    ['scope', '范围'],
                    ['outOfScope', '不能承诺 / 禁止事项'],
                    ['deliverables', '交付要求'],
                  ] as const).map(([key, label]) => (
                    <label key={key} className={key === 'goal' || key === 'outOfScope' ? 'is-wide' : ''}>
                      <span>{label}</span>
                      {key === 'goal' || key === 'outOfScope' || key === 'deliverables' ? (
                        <textarea
                          value={form[key]}
                          disabled={!editable}
                          rows={key === 'goal' ? 3 : 2}
                          onChange={(e) => setForm({ ...form, [key]: e.target.value })}
                        />
                      ) : (
                        <input value={form[key]} disabled={!editable} onChange={(e) => setForm({ ...form, [key]: e.target.value })} />
                      )}
                    </label>
                  ))}
                </div>
                <div className="scenario-card-actions">
                  <span className="settings-muted">人工修改会标记为人工维护，后续 AI 重新整理不会静默覆盖。</span>
                  <button className="btn" disabled={!editable} onClick={() => void saveBusiness()}>保存到草稿</button>
                </div>
              </article>

              <article className="scenario-card">
                <h3>Agent 职责与分工</h3>
                {(roleGroup?.roles ?? []).map((role) => (
                  <div className={'scenario-role ' + (expandedRole === role.id ? 'is-open' : '')} key={role.id}>
                    <button
                      className="scenario-role-head"
                      onClick={() => {
                        if (expandedRole === role.id) {
                          setExpandedRole(null);
                          setRoleDraft(null);
                        } else {
                          setExpandedRole(role.id);
                          setRoleDraft({
                            name: role.name,
                            description: role.description,
                            whenToUse: role.whenToUse,
                            prompt: role.prompt,
                            tools: role.tools,
                          });
                        }
                      }}
                    >
                      <span>
                        <strong>{role.name}</strong>
                        <code>{role.id}</code>
                        {role.isMain && <small className="settings-badge">主 Agent</small>}
                        {!role.enabled && <small className="settings-badge">已停用</small>}
                      </span>
                      <span className="scenario-role-summary">{role.description || '未填写职责'}</span>
                      <Icon name="chevron" size={16} />
                    </button>
                    {expandedRole === role.id && roleDraft && (
                      <div className="scenario-role-body">
                        <div className="scenario-form-grid">
                          <label>
                            <span>名称</span>
                            <input value={roleDraft.name} disabled={!editable} onChange={(e) => setRoleDraft({ ...roleDraft, name: e.target.value })} />
                          </label>
                          <label>
                            <span>适用时机</span>
                            <input value={roleDraft.whenToUse} disabled={!editable} onChange={(e) => setRoleDraft({ ...roleDraft, whenToUse: e.target.value })} />
                          </label>
                          <label className="is-wide">
                            <span>职责</span>
                            <textarea rows={2} value={roleDraft.description} disabled={!editable} onChange={(e) => setRoleDraft({ ...roleDraft, description: e.target.value })} />
                          </label>
                          <label className="is-wide">
                            <span>实际 Prompt（执行时使用）</span>
                            <textarea rows={9} value={roleDraft.prompt} disabled={!editable} onChange={(e) => setRoleDraft({ ...roleDraft, prompt: e.target.value })} />
                          </label>
                        </div>
                        <div className="scenario-chip-list">
                          <strong>工具</strong>
                          {role.tools.map((tool) => <code key={tool}>{tool}</code>)}
                          {!role.tools.length && <span className="settings-muted">无可用工具</span>}
                        </div>
                        {role.requestedTools.some((t) => !role.tools.includes(t)) && (
                          <p className="scenario-warning">
                            平台未授予：{role.requestedTools.filter((t) => !role.tools.includes(t)).join('、')}
                          </p>
                        )}
                        <div className="scenario-chip-list">
                          <strong>Skill</strong>
                          {role.skills.map((skill) => (
                            <span key={skill.id} className={'scenario-skill ' + (skill.status === 'INSTALLED' ? '' : 'is-off')}>
                              {skill.name} · {skill.status}
                            </span>
                          ))}
                          {!role.skills.length && <span className="settings-muted">未绑定</span>}
                        </div>
                        {role.model && (
                          <p className="settings-muted">模型：{role.model.name} · {role.model.provider}</p>
                        )}
                        <div className="scenario-card-actions">
                          <span className="settings-muted">保存到草稿后，仍需“确认应用”才对新的业务任务生效。</span>
                          <button className="btn" disabled={!editable} onClick={() => void saveRole(role.id)}>保存此角色到草稿</button>
                        </div>
                      </div>
                    )}
                  </div>
                ))}
              </article>

              <article className="scenario-card">
                <h3>知识与规则</h3>
                {(preview.groups.find((g) => g.key === 'knowledge')?.knowledge ?? []).map((knowledge) => (
                  <div className="scenario-knowledge" key={knowledge.id}>
                    <strong>{knowledge.title}</strong>
                    <span>{knowledge.status === 'confirmed' ? '已确认' : 'AI 建议 / 待确认'} · {knowledge.chars} 字</span>
                  </div>
                ))}
                {!(preview.groups.find((g) => g.key === 'knowledge')?.knowledge ?? []).length && (
                  <p className="settings-muted">暂无资料知识。可上传规范、样例或模板作为可选补充。</p>
                )}
              </article>

              <article className="scenario-card">
                <h3>工具、插件与连接状态</h3>
                <div className="scenario-tool-table">
                  {(preview.groups.find((g) => g.key === 'tools')?.tools ?? []).map((row) => (
                    <div key={row.roleId}>
                      <code>{row.roleId}</code>
                      <span>{row.tools.length ? row.tools.join('、') : '无'}</span>
                    </div>
                  ))}
                </div>
                {(preview.groups.find((g) => g.key === 'tools')?.plugins ?? []).length > 0 && (
                  <div className="scenario-plugin-list">
                    {(preview.groups.find((g) => g.key === 'tools')?.plugins ?? []).map((plugin) => (
                      <div key={`${plugin.pluginId}-${plugin.operationId}`}>
                        <strong>{plugin.pluginId} / {plugin.operationId}</strong>
                        <span className={'scenario-skill ' + (plugin.status === 'READY' ? '' : 'is-off')}>
                          {plugin.status} · {plugin.detail}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
                {(preview.groups.find((g) => g.key === 'tools')?.warnings ?? []).map((warning) => (
                  <p className="scenario-warning" key={warning}>{warning}</p>
                ))}
              </article>

              <article className="scenario-card">
                <h3>交付模板与确认规则</h3>
                <div className="scenario-section-list">
                  {(deliveryGroup?.sections ?? []).map((section) => (
                    <div key={section.key}>
                      <code>{section.key}</code>
                      <strong>{section.title}</strong>
                      <span>{section.requirement}</span>
                    </div>
                  ))}
                </div>
                <label className="scenario-template">
                  <span>模板正文</span>
                  <textarea
                    rows={12}
                    value={templateDraft ?? deliveryGroup?.template ?? ''}
                    disabled={!editable}
                    onChange={(e) => setTemplateDraft(e.target.value)}
                  />
                </label>
                <div className="scenario-card-actions">
                  <span className="settings-muted">章节 key 会影响报告结构；应用前由 AF 校验唯一性与完整性。</span>
                  <button className="btn" disabled={!editable || templateDraft === null} onClick={() => void saveTemplate()}>保存模板到草稿</button>
                </div>
                <div className="scenario-checkpoints">
                  <strong>人工确认规则</strong>
                  <ul>
                    {(deliveryGroup?.checkpoints ?? []).map((checkpoint) => (
                      <li key={checkpoint.id}><strong>{checkpoint.title}</strong>：{checkpoint.question}</li>
                    ))}
                    {!(deliveryGroup?.checkpoints ?? []).length && <li className="settings-muted">尚未设置确认点。</li>}
                  </ul>
                </div>
              </article>
            </>
          )}
        </section>
      )}

      {tab === 'sources' && (
        <section className="scenario-sources" role="tabpanel">
          <div className="settings-notice">
            <Icon name="info" />
            <div>
              <strong>资料是可选的补充，不是初始化前置条件</strong>
              <p>上传后先保存原文和文本抽取结果；AI 理解失败或服务重启都不会丢掉资料。任务资料不会自动变成全局知识。</p>
            </div>
          </div>
          <div className="scenario-source-actions">
            <button className="btn primary" disabled={!canManage || busy} onClick={() => sourceRef.current?.click()}>
              <Icon name="plus" size={15} /> 上传资料
            </button>
            <span className="settings-muted">支持 Markdown、TXT、CSV、JSON、文字版 PDF。</span>
          </div>
          <div className="settings-records">
            {(data?.sources ?? []).map((source) => (
              <article className="scenario-source" key={source.id}>
                <div>
                  <strong>{source.name}</strong>
                  <span>
                    {source.state === 'READY' ? `已抽取 ${source.chars} 字` : source.error || source.state}
                    {source.excluded ? ' · 已从后续生成排除' : ''}
                  </span>
                </div>
                <button
                  className="btn"
                  disabled={!canManage || busy}
                  onClick={() =>
                    void run(
                      () => excludeScenarioSource(source.id, !source.excluded),
                      source.excluded ? '已恢复该资料' : '该资料已从后续生成排除（历史引用保留）',
                    )
                  }
                >
                  {source.excluded ? '恢复使用' : '排除'}
                </button>
              </article>
            ))}
            {!(data?.sources ?? []).length && (
              <div className="scenario-empty">
                <Icon name="skill" size={24} />
                <h3>还没有上传资料</h3>
                <p>不上传任何文件也可以完成基础配置；后续随时可以补充。</p>
              </div>
            )}
          </div>
        </section>
      )}

      {tab === 'extensions' && (
        <section className="scenario-extensions" role="tabpanel">
          <div className="settings-notice">
            <Icon name="info" />
            <div>
              <strong>安装、连接、绑定、可用是四种不同状态</strong>
              <p>Skill 提供工作方法；插件提供可调用操作；连接保存地址和凭据。未安装或缺少连接的扩展不会显示成已可用。</p>
            </div>
          </div>
          <div className="scenario-source-actions">
            <input
              ref={extensionRef}
              type="file"
              hidden
              accept=".md,.json"
              onChange={(e) => {
                const file = e.target.files?.[0];
                e.currentTarget.value = '';
                if (file) {
                  void run(() => uploadScenarioExtension(file), `扩展「${file.name}」已上传并解析`);
                }
              }}
            />
            <button className="btn primary" disabled={!canManage || busy} onClick={() => extensionRef.current?.click()}>
              <Icon name="plus" size={15} /> 上传 Skill 或插件
            </button>
            <span className="settings-muted">首期支持单个 SKILL.md 与声明式插件 manifest（.json）。</span>
          </div>
          <div className="settings-records">
            {(data?.extensions ?? []).map((extension) => (
              <article className="scenario-extension" key={extension.id}>
                <div className="scenario-extension-head">
                  <span className="settings-entity-icon"><Icon name={extension.kind === 'skill' ? 'skill' : 'tool'} /></span>
                  <div>
                    <strong>{extension.name}</strong>
                    <code>{extension.id}</code>
                  </div>
                  <span className={'scenario-skill ' + (extension.status === 'INSTALLED' || extension.status === 'READY' ? '' : 'is-off')}>
                    {extension.status}
                  </span>
                </div>
                <p>{extension.description || '未提供说明'}</p>
                {extension.kind === 'plugin' && extension.manifest?.operations && (
                  <div className="scenario-chip-list">
                    <strong>操作</strong>
                    {(extension.manifest.operations as any[]).map((op) => (
                      <code key={op.id}>{op.id}{op.effect ? ` · ${op.effect}` : ''}{op.connectionType ? ` · 需要 ${op.connectionType}` : ''}</code>
                    ))}
                  </div>
                )}
              </article>
            ))}
          </div>
          <article className="scenario-card">
            <h3>把 Skill 绑定给角色</h3>
            <div className="scenario-form-grid">
              <label>
                <span>角色</span>
                <select value={bindRole} disabled={!canManage} onChange={(e) => setBindRole(e.target.value)}>
                  {(roleGroup?.roles ?? data?.current?.roles ?? []).filter((r) => r.enabled).map((role) => (
                    <option key={role.id} value={role.id}>{role.name}</option>
                  ))}
                </select>
              </label>
              <label>
                <span>已安装 Skill</span>
                <select value={bindSkill} disabled={!canManage} onChange={(e) => setBindSkill(e.target.value)}>
                  <option value="">选择 Skill</option>
                  {skillOptions.map((skill) => <option key={skill.id} value={skill.id}>{skill.name}</option>)}
                </select>
              </label>
            </div>
            <div className="scenario-card-actions">
              <span className="settings-muted">绑定写入草稿；应用后对新的业务任务生效，旧任务保留原定义。</span>
              <button className="btn" disabled={!canManage || busy || !bindSkill} onClick={() => void bindSkillToRole()}>绑定到草稿</button>
            </div>
          </article>

          <article className="scenario-card">
            <h3>数据连接</h3>
            {(data?.connections ?? []).map((connection) => (
              <div className="scenario-connection" key={connection.id}>
                <div>
                  <strong>{connection.name}</strong>
                  <code>{connection.connectionType} · {connection.config?.baseUrl}</code>
                  <span className={connection.verifyState === 'VERIFIED' ? 'scenario-skill' : 'scenario-skill is-off'}>
                    {connection.verifyState}{connection.verifyError ? ` · ${connection.verifyError}` : ''}
                  </span>
                </div>
                <div className="scenario-inline-actions">
                  <button className="btn" disabled={!canManage || busy || Boolean(connection.revokedAt)} onClick={() => void run(() => verifyScenarioConnection(connection.id), '连接已完成最小验证')}>验证</button>
                  <button className="btn" disabled={!editable || connection.verifyState !== 'VERIFIED'} onClick={() => void bindConnectionToPlugin(connection.id)}>绑定到插件草稿</button>
                  <button className="btn danger" disabled={!canManage || busy} onClick={() => void run(() => revokeScenarioConnection(connection.id), '连接已撤销，后续调用将被拒绝')}>撤销</button>
                </div>
              </div>
            ))}
            <div className="scenario-form-grid">
              <label><span>连接名称</span><input value={connectionForm.name} disabled={!editable} onChange={(e) => setConnectionForm({ ...connectionForm, name: e.target.value })} /></label>
              <label><span>类型</span><input value={connectionForm.connectionType} disabled={!editable} onChange={(e) => setConnectionForm({ ...connectionForm, connectionType: e.target.value })} /></label>
              <label className="is-wide"><span>服务地址（内网地址需由管理员登记）</span><input value={connectionForm.baseUrl} disabled={!editable} placeholder="https://internal.example/api" onChange={(e) => setConnectionForm({ ...connectionForm, baseUrl: e.target.value })} /></label>
              <label className="is-wide"><span>凭据（服务端保存，不进入 Prompt、日志或导出）</span><input type="password" value={connectionForm.credential} disabled={!editable} onChange={(e) => setConnectionForm({ ...connectionForm, credential: e.target.value })} /></label>
            </div>
            <div className="scenario-card-actions">
              <span className="settings-muted">保存后仍需点击“验证”，只有真实连接成功才显示为已验证。</span>
              <button
                className="btn"
                disabled={!editable || !connectionForm.name || !connectionForm.baseUrl}
                onClick={() =>
                  void run(async () => {
                    const plugin = data?.extensions.find((e) => e.kind === 'plugin');
                    await createScenarioConnection({
                      name: connectionForm.name,
                      pluginId: plugin?.id ?? '',
                      connectionType: connectionForm.connectionType,
                      baseUrl: connectionForm.baseUrl,
                      credential: connectionForm.credential || undefined,
                    });
                    setConnectionForm({ name: '', baseUrl: '', credential: '', connectionType: connectionForm.connectionType, pluginId: '' });
                    await sendScenarioMessage(`我新增了连接「${connectionForm.name}」，请说明它和哪个插件操作相关，以及还需要验证什么。`);
                  }, '连接已保存（尚未验证）')
                }
              >
                保存连接
              </button>
            </div>
          </article>
        </section>
      )}
    </div>
  );
}
