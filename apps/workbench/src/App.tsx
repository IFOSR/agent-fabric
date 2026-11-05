import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  createTask,
  exportAudit,
  getArchives,
  getMeta,
  getSession,
  getSettings,
  updateSettings,
  addModelProfile,
  deleteModelProfile,
  saveAgentSettings,
  createAgentSettings,
  deleteAgentSettings,
  getTask,
  login,
  recoverTask,
  recoverExecution,
  hideTask,
  unhideTask,
  confirmReport,
  sendMessage,
  stopTask,
  uploadMaterial,
} from './api';
import type { Meta, Session, SettingsData, Snapshot } from './types';
import {
  ArtifactList,
  AuditTimeline,
  ExecutionList,
  FindingsPanel,
  PlanGraph,
  RequestCard,
  UsageBar,
  humanizeError,
  label,
  toolLabel,
  permissionLabels,
  roleLabel,
  short,
  statusTone,
  time,
} from './components';

type Tab = 'chat' | 'run' | 'evidence' | 'audit' | 'materials';

const TABS: Array<{ id: Tab; name: string }> = [
  { id: 'chat', name: '对话' },
  { id: 'run', name: '执行图' },
  { id: 'evidence', name: '依据与交付' },
  { id: 'audit', name: '审计' },
  { id: 'materials', name: '材料' },
];

const COLLAPSED_KEY = 'af.sidebar.collapsed';

export default function App() {
  const [meta, setMeta] = useState<Meta | null>(null);
  const [session, setSession] = useState<Session | null>(null);
  const [booting, setBooting] = useState(true);
  const [taskId, setTaskId] = useState<string | null>(null);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [tab, setTab] = useState<Tab>('chat');
  const [showAllTasks, setShowAllTasks] = useState(false);
  const [showHidden, setShowHidden] = useState(false);
  const [streaming, setStreaming] = useState<{ messageId: string; text: string; executionId: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [composer, setComposer] = useState('');
  const [busy, setBusy] = useState(false);
  const [exportFiles, setExportFiles] = useState<Array<{ path: string; url: string; sha256: string; size: number }> | null>(null);
  const [archives, setArchives] = useState<any[]>([]);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsData, setSettingsData] = useState<SettingsData | null>(null);
  const [settingsLoading, setSettingsLoading] = useState(false);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [newTaskOpen, setNewTaskOpen] = useState(false);
  const [newTaskTitle, setNewTaskTitle] = useState('');
  const [collapsed, setCollapsed] = useState(() => {
    try {
      return localStorage.getItem(COLLAPSED_KEY) === '1';
    } catch {
      return false;
    }
  });
  const [mobileNav, setMobileNav] = useState(false);
  const refreshTimer = useRef<number | null>(null);
  const chatRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);

  const refresh = useCallback(async (id: string) => {
    try {
      const next = await getTask(id);
      setSnap(next);
      setError(null);
      getArchives(id).then((res) => setArchives(res.archives ?? [])).catch(() => undefined);
    } catch (err: any) {
      console.error('[af] refresh failed', err);
      setError(err.message ?? '加载失败');
    }
  }, []);

  const scheduleRefresh = useCallback(
    (id: string) => {
      if (refreshTimer.current) window.clearTimeout(refreshTimer.current);
      refreshTimer.current = window.setTimeout(() => void refresh(id), 220);
    },
    [refresh],
  );

  useEffect(() => {
    (async () => {
      try {
        setMeta(await getMeta());
        setSession(await getSession());
      } catch {
        /* not logged in */
      } finally {
        setBooting(false);
      }
    })();
  }, []);

  useEffect(() => {
    if (!taskId) return;
    setSnap(null);
    setExportFiles(null);
    setTab('chat');
    void refresh(taskId);
    const source = new EventSource(`/api/tasks/${taskId}/events`);
    source.addEventListener('af.event', (event) => {
      try {
        const parsed = JSON.parse((event as MessageEvent).data);
        if (parsed.type === 'message.assistant') setStreaming(null);
      } catch {
        /* ignore */
      }
      scheduleRefresh(taskId);
    });
    source.addEventListener('message.delta', (event) => {
      try {
        const delta = JSON.parse((event as MessageEvent).data);
        setStreaming((prev) =>
          prev && prev.messageId === delta.messageId
            ? { ...prev, text: prev.text + delta.delta }
            : { messageId: delta.messageId, text: delta.delta, executionId: delta.executionId },
        );
      } catch {
        /* ignore */
      }
    });
    return () => source.close();
  }, [taskId, refresh, scheduleRefresh]);

  useEffect(() => {
    if (tab !== 'chat' || !chatRef.current) return;
    chatRef.current.scrollTop = chatRef.current.scrollHeight;
  }, [tab, snap?.messages.length, snap?.requests.length, snap?.executions.length, snap?.artifacts.length, streaming?.text]);

  const setSidebarCollapsed = (value: boolean) => {
    setCollapsed(value);
    try {
      localStorage.setItem(COLLAPSED_KEY, value ? '1' : '0');
    } catch {
      /* ignore */
    }
  };

  const reloadSession = async (includeHidden = showHidden) => {
    try {
      setSession(await getSession(includeHidden));
    } catch {
      /* ignore */
    }
  };

  const doLogin = async (userId: string) => {
    setBusy(true);
    try {
      await login(userId);
      setSession(await getSession(showHidden));
      setError(null);
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };



  const doCreateTask = async () => {
    setBusy(true);
    try {
      const title = newTaskTitle.trim() || `新任务 ${new Date().toLocaleDateString('zh-CN')}`;
      const created = await createTask(title, '用户将在对话中说明任务需求。');
      setTaskId(created.task.id);
      setSnap(created);
      setNewTaskOpen(false);
      setNewTaskTitle('');
      setTab('chat');
      await reloadSession();
      setNotice('任务已创建。请先完成范围确认，然后在对话框描述需求或上传材料。');
    } catch (err: any) {
      setError(`创建任务失败：${err.message}`);
    } finally {
      setBusy(false);
    }
  };

  const doHide = async (targetTaskId: string, hidden: boolean) => {
    try {
      if (hidden) await unhideTask(targetTaskId);
      else await hideTask(targetTaskId);
      if (!hidden && targetTaskId === taskId) {
        setTaskId(null);
        setSnap(null);
      }
      await reloadSession();
      setNotice(hidden ? '任务已恢复显示' : '任务已从列表隐藏；审计与历史仍保留');
    } catch (err: any) {
      setError(err.message);
    }
  };

  const toggleHiddenTasks = async () => {
    const next = !showHidden;
    setShowHidden(next);
    await reloadSession(next);
  };

  const doSend = async () => {
    if (!snap || !composer.trim()) return;
    const content = composer.trim();
    setComposer('');
    setBusy(true);
    try {
      await sendMessage(snap.task.id, content);
      scheduleRefresh(snap.task.id);
    } catch (err: any) {
      setError(err.message);
      setComposer(content);
    } finally {
      setBusy(false);
    }
  };

  const doUpload = async (files: FileList | null) => {
    if (!snap || !files) return;
    setBusy(true);
    try {
      for (const file of Array.from(files)) await uploadMaterial(snap.task.id, file);
      setNotice(`已上传 ${files.length} 份材料，可在「材料」Tab 中查看`);
      scheduleRefresh(snap.task.id);
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doLoadSamples = async () => {
    if (!snap) return;
    setBusy(true);
    try {
      const res = await fetch(`/api/tasks/${snap.task.id}/samples`, { method: 'POST' });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.message ?? '载入示例材料失败');
      const count = Array.isArray(data.uploaded) ? data.uploaded.length : 0;
      setNotice(`已载入 ${count} 份示例材料，可在「材料」Tab 中查看；现在可以描述你的需求。`);
      scheduleRefresh(snap.task.id);
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doExport = async () => {
    if (!snap) return;
    setBusy(true);
    try {
      const result = await exportAudit(snap.task.id);
      setExportFiles(result.files);
      setNotice(`审计导出完成：${result.files.length} 个文件`);
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doStop = async () => {
    if (!snap) return;
    if (!window.confirm('停止后 AF 会取消等待、终止相关 Pi 执行并保留已完成的记录。确认停止？')) return;
    setBusy(true);
    try {
      await stopTask(snap.task.id);
      scheduleRefresh(snap.task.id);
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doRecover = async () => {
    if (!snap) return;
    setBusy(true);
    try {
      await recoverTask(snap.task.id);
      scheduleRefresh(snap.task.id);
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doRecoverExecution = async (executionId: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => {
    if (!snap) return;
    setBusy(true);
    try {
      await recoverExecution(snap.task.id, executionId, mode);
      setNotice(
        mode === 'review'
          ? '已请主 Agent 复核已有结果；请关注后续消息。'
          : mode === 'redelegate'
            ? '已创建新的子执行，旧执行与审计保留。'
            : mode === 'main'
              ? '已将该部分切换为主 Agent 接管。'
              : '已跳过该部分，报告缺口会保留。',
      );
      scheduleRefresh(snap.task.id);
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doConfirmReport = async () => {
    if (!snap) return;
    if (!window.confirm('确认你已复核这份报告？确认后任务标记为已交付。')) return;
    setBusy(true);
    try {
      const next = await confirmReport(snap.task.id);
      setSnap(next);
      setNotice('报告已确认复核，任务标记为已交付。后续仍可继续追问或要求修改。');
      await reloadSession();
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const chatItems = useMemo(() => {
    if (!snap) return [] as Array<{ type: 'message' | 'request'; at: string; id: string; data: any }>;
    const historyRequests = snap.requests.filter((r) => r.status !== 'PENDING');
    return [
      ...snap.messages.map((m) => ({ type: 'message' as const, at: m.createdAt, id: m.id, data: m })),
      ...historyRequests.map((r) => ({ type: 'request' as const, at: r.createdAt, id: r.id, data: r })),
    ].sort((a, b) => a.at.localeCompare(b.at));
  }, [snap]);

  if (booting) return <div className="boot">正在连接 AF…</div>;
  if (!session) return <Login meta={meta} onLogin={doLogin} busy={busy} error={error} />;

  const visibleTasks = showAllTasks
    ? session.tasks
    : session.tasks.filter((task) => !meta?.scenario.id || task.scenarioId === meta.scenario.id);
  const tasks = visibleTasks;
  const canCreate = session.user.permissions.includes('task:create');
  const canOperate = snap?.access.permissions.includes('operate') ?? false;
  const canAnswer = snap?.access.permissions.includes('answer') ?? false;
  const pendingRequests = snap?.requests.filter((r) => r.status === 'PENDING') ?? [];
  const failedExecutions = (snap?.executions ?? []).filter(
    (e) => e.role !== 'main' && ['FAILED', 'UNKNOWN', 'STOPPED'].includes(e.status),
  );
  const pendingReviews = (snap?.executions ?? []).filter(
    (e) => e.role !== 'main' && e.status === 'SUBMITTED' && e.pendingResultId,
  );
  const materialCount = snap?.artifacts.filter((a) => a.kind === 'material').length ?? 0;
  const blockingCheckpoint = snap?.requests.find((r) => r.status === 'PENDING' && r.isCheckpoint) ?? null;
  const latestMain = snap ? [...snap.executions].filter((e) => e.role === 'main').slice(-1)[0] : undefined;
  const mainUnavailable = Boolean(
    latestMain && (latestMain.cleanupState === 'RELEASED' || ['FAILED', 'UNKNOWN', 'STOPPED'].includes(latestMain.status)),
  );
  const latestReport = snap?.artifacts.filter((a) => a.kind === 'report').slice(-1)[0];
  const latestReportVersion = latestReport?.versions[latestReport.versions.length - 1];



  const openSettings = async () => {
    setMobileNav(false);
    setSettingsOpen(true);
    setSettingsLoading(true);
    setSettingsError(null);
    try {
      setSettingsData(await getSettings());
    } catch (err: any) {
      setSettingsError(err.message);
    } finally {
      setSettingsLoading(false);
    }
  };

  const withSettings = async (fn: () => Promise<SettingsData>, success: string) => {
    setSettingsLoading(true);
    setSettingsError(null);
    try {
      const next = await fn();
      setSettingsData(next);
      setNotice(success);
      setMeta(await getMeta());
      return next;
    } catch (err: any) {
      setSettingsError(err.message);
      return null;
    } finally {
      setSettingsLoading(false);
    }
  };

  const saveSettings = (patch: { modelProfile?: string; disabledRoles?: string[] }) =>
    withSettings(() => updateSettings(patch), '设置已保存；新的任务/委派会使用新配置。');

  const addProfile = (body: { id: string; provider: string; name: string; maxTokens?: number }) =>
    withSettings(() => addModelProfile(body), '模型 Profile 已添加。');

  const removeProfile = (id: string) => withSettings(() => deleteModelProfile(id), '模型 Profile 已删除。');

  const saveAgent = (id: string, body: { name?: string; description?: string; prompt?: string; tools?: string[] }) =>
    withSettings(() => saveAgentSettings(id, body), 'Agent 配置已保存；新任务会使用新的场景快照。');

  const createAgent = (body: { id: string; name?: string; description?: string; prompt: string; tools: string[] }) =>
    withSettings(() => createAgentSettings(body), 'Agent 已添加；请同时在主 Agent 提示词中说明何时调用它。');

  const removeAgent = (id: string) => withSettings(() => deleteAgentSettings(id), 'Agent 已删除；已有任务仍使用旧快照。');

  return (
    <div className={`app ${collapsed ? 'sidebar-collapsed' : ''} ${mobileNav ? 'mobile-nav-open' : ''}`}>
      <aside className="sidebar">
        <div className="sidebar-brand-row">
          <button className="brand brand-button" onClick={() => setSidebarCollapsed(!collapsed)} title={collapsed ? '展开任务列表' : '收起任务列表'}>
            <span className="brand-mark">AF</span>
            {!collapsed && (
              <span className="brand-copy">
                <span className="brand-name">Agent Fabric</span>
                <span className="brand-sub">企业研究工作台</span>
              </span>
            )}
          </button>
          <button className="sidebar-toggle" onClick={() => setSidebarCollapsed(!collapsed)} title={collapsed ? '展开' : '收起'}>
            {collapsed ? '›' : '‹'}
          </button>
        </div>

        {collapsed ? (
          <div className="sidebar-icons">
            <button className="icon-button" title="展开任务列表" onClick={() => setSidebarCollapsed(false)}>»</button>
            <button className="icon-button" title="新建任务" onClick={() => setNewTaskOpen(true)} disabled={!canCreate}>＋</button>
            <button className="icon-button" title="设置" onClick={openSettings}>⚙</button>
          </div>
        ) : (
          <>
            <button className="btn primary block new-task-button" onClick={() => setNewTaskOpen(true)} disabled={!canCreate}>
              ＋ 新建任务
            </button>

            <div className="task-list-head">
              <span>任务</span>
              <div className="task-list-actions">
                <button className="link" onClick={() => setShowAllTasks((v) => !v)}>
                  {showAllTasks ? '当前场景' : `全部 (${session.tasks.length})`}
                </button>
                <button className="link" onClick={toggleHiddenTasks}>{showHidden ? '隐藏' : '已隐藏'}</button>
              </div>
            </div>
            <div className="task-list">
              {tasks.map((task) => (
                <div className={`task-item-wrap ${task.hidden ? 'is-hidden' : ''}`} key={task.id}>
                  <button
                    className={`task-item ${task.id === taskId ? 'active' : ''}`}
                    onClick={() => {
                      setTaskId(task.id);
                      setMobileNav(false);
                    }}
                  >
                    <span className="task-title">{task.title}</span>
                    <span className="task-meta">
                      <span className={`pill tone-${statusTone(task.status)}`}>{label(task.status)}</span>
                      {task.hidden && <span className="pill tone-neutral">已隐藏</span>}
                    </span>
                  </button>
                  <button
                    className="task-hide"
                    title={task.hidden ? '恢复显示（保留审计）' : '从列表隐藏（保留审计）'}
                    onClick={(e) => {
                      e.stopPropagation();
                      void doHide(task.id, task.hidden);
                    }}
                  >
                    {task.hidden ? '恢复' : '隐藏'}
                  </button>
                </div>
              ))}
              {tasks.length === 0 && <div className="empty small">还没有任务</div>}
            </div>

            <div className="sidebar-bottom">
              <button className="sidebar-settings" onClick={openSettings}>
                <span>设置</span>
                <span className="hint">{session.user.name}</span>
              </button>
            </div>
          </>
        )}
      </aside>

      <main className="main">
        {error && (
          <div className="banner error global">
            <span>{error}</span>
            <button className="link" onClick={() => setError(null)}>关闭</button>
          </div>
        )}
        {notice && (
          <div className="banner info global">
            <span>{notice}</span>
            <button className="link" onClick={() => setNotice(null)}>关闭</button>
          </div>
        )}

        {!snap ? (
          <div className="welcome">
            <div className="welcome-mark">AF</div>
            <h1>开始一项企业研究任务</h1>
            <p>选择左侧任务，或新建任务，在主对话中描述需求、上传材料。</p>
            <button className="btn primary" onClick={() => setNewTaskOpen(true)} disabled={!canCreate}>＋ 新建任务</button>
          </div>
        ) : (
          <>
            <header className="task-header">
              <div className="task-heading">
                <button className="icon-button mobile-menu" onClick={() => setMobileNav(true)} title="打开任务列表">☰</button>
                <div>
                  <div className="task-title-row">
                    <h1>{snap.task.title}</h1>
                    <span className={`pill tone-${statusTone(snap.task.status)}`}>{label(snap.task.status)}</span>
                  </div>
                  <div className="task-subline">
                    <span className="pill tone-neutral" title="当前登录身份在该任务上的权限">
                      我的权限：{permissionLabels(snap.access.permissions)}
                    </span>
                    {pendingRequests.length > 0 && <span className="pill tone-warn">{pendingRequests.length} 个待确认</span>}
                  </div>
                </div>
              </div>
              <div className="task-actions">
                <button className="btn danger" onClick={doStop} disabled={busy || !snap.access.permissions.includes('stop') || snap.task.status === 'STOPPED'}>
                  停止
                </button>
              </div>
            </header>

            <nav className="workspace-tabs">
              {TABS.map((item) => (
                <button key={item.id} className={`workspace-tab ${tab === item.id ? 'active' : ''}`} onClick={() => setTab(item.id)}>
                  {item.name}
                  {item.id === 'materials' && materialCount > 0 && <span className="tab-count">{materialCount}</span>}
                  {item.id === 'chat' && pendingRequests.length > 0 && <span className="tab-count warn">{pendingRequests.length}</span>}
                </button>
              ))}
            </nav>

            {tab === 'chat' && (
              <div className="chat-layout">
                <div className="chat-scroll" ref={chatRef}>
                  <div className="chat-stream">
                    {chatItems.map((item) =>
                      item.type === 'message' ? (
                        <MessageItem key={item.id} message={item.data} />
                      ) : (
                        <RequestCard
                          key={item.id}
                          request={item.data}
                          taskId={snap.task.id}
                          onChanged={() => scheduleRefresh(snap.task.id)}
                          canAnswer={canAnswer}
                        />
                      ),
                    )}
                    {streaming && (
                      <div className="msg assistant streaming">
                        <div className="msg-head">
                          <span className="msg-role">主 Agent</span>
                          <span className="hint">正在输出</span>
                        </div>
                        <div className="msg-body">
                          {streaming.text}
                          <span className="caret" />
                        </div>
                      </div>
                    )}

                    {latestReport && latestReportVersion && (
                      <ReportReviewCard
                        snap={snap}
                        session={session}
                        report={latestReport}
                        version={latestReportVersion}
                        busy={busy}
                        canOperate={canOperate}
                        mainUnavailable={mainUnavailable}
                        onEvidence={() => setTab('evidence')}
                        onConfirm={doConfirmReport}
                        onRecover={doRecover}
                        onRequestChange={() => {
                          setNotice('在下方说明要修改的章节与意见；主 Agent 会按你的要求修订并生成新版本。');
                          composerRef.current?.focus();
                        }}
                      />
                    )}

                    {pendingReviews.length > 0 && (
                      <PendingReviewCard snap={snap} executions={pendingReviews} busy={busy} onRecover={doRecoverExecution} />
                    )}
                    {failedExecutions.length > 0 && (
                      <FailureCard executions={failedExecutions} busy={busy} onRecover={doRecoverExecution} />
                    )}

                    {pendingRequests.map((request) => (
                      <RequestCard
                        key={request.id}
                        request={request}
                        taskId={snap.task.id}
                        onChanged={() => scheduleRefresh(snap.task.id)}
                        canAnswer={canAnswer}
                      />
                    ))}

                    {chatItems.length === 0 && pendingRequests.length === 0 && !streaming && !latestReport && failedExecutions.length === 0 && pendingReviews.length === 0 && (
                      <div className="empty chat-empty">
                        {blockingCheckpoint ? '请先完成范围确认。' : '描述你的需求，或上传材料后让主 Agent 开始。'}
                      </div>
                    )}
                  </div>
                </div>

                <div className="composer-dock">
                  <div className="composer">
                    {blockingCheckpoint && (
                      <div className="banner info composer-banner">
                        请先完成上方「{blockingCheckpoint.title}」确认卡，再发送需求。
                      </div>
                    )}
                    {!canOperate && <div className="hint">当前身份只读：不能发送消息或上传材料。</div>}
                    <textarea
                      ref={composerRef}
                      value={composer}
                      rows={2}
                      disabled={Boolean(blockingCheckpoint)}
                      placeholder={blockingCheckpoint ? '请先确认调查范围…' : '描述需求、补充要求，或要求修改报告…'}
                      onChange={(e) => setComposer(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && !e.shiftKey) {
                          e.preventDefault();
                          void doSend();
                        }
                      }}
                    />
                    <div className="composer-actions">
                      <label className={`btn upload ${canOperate ? '' : 'disabled'}`}>
                        上传材料
                        <input type="file" multiple hidden disabled={!canOperate} onChange={(e) => void doUpload(e.target.files)} />
                      </label>
                      {meta?.scenario && meta.devLogin && (
                        <button className="btn" onClick={doLoadSamples} disabled={busy || !canOperate}>载入示例</button>
                      )}
                      {materialCount > 0 && <span className="hint material-count">材料 {materialCount}</span>}
                      <button className="btn primary" onClick={doSend} disabled={busy || !composer.trim() || !canOperate || Boolean(blockingCheckpoint)}>
                        发送
                      </button>
                    </div>
                  </div>
                </div>
              </div>
            )}

            {tab !== 'chat' && (
              <div className="tab-scroll">
                <div className="tab-inner">
                  {tab === 'run' && (
                    <>
                      <div className="tab-section-head">
                        <div>
                          <h2>执行图</h2>
                          <p>步骤、执行者、依赖和当前状态。</p>
                        </div>
                        <UsageBar snap={snap} />
                      </div>
                      <PlanGraph snap={snap} onRecover={doRecoverExecution} onRecoverTask={doRecover} />
                      <div className="tab-section-head">
                        <div>
                          <h2>执行实例</h2>
                          <p>进程释放后历史仍可查看；失败/待验收可在这里处理。</p>
                        </div>
                      </div>
                      <ExecutionList snap={snap} onRecover={doRecoverExecution} onRecoverTask={doRecover} />
                      <div className="tab-section-head">
                        <div>
                          <h2>资源与限额</h2>
                        </div>
                      </div>
                      <div className="limits">
                        <div>工具 / 执行：{snap.usage.limits.maxToolCallsPerExecution}</div>
                        <div>模型调用：{snap.usage.modelCalls}/{snap.usage.limits.maxModelCalls}</div>
                        <div>tokens：{snap.usage.inputTokens + snap.usage.outputTokens}/{snap.usage.limits.maxModelTokens}</div>
                        <div>工具调用总数：{snap.usage.toolCalls}</div>
                      </div>
                    </>
                  )}
                  {tab === 'evidence' && (
                    <>
                      <div className="tab-section-head">
                        <div>
                          <h2>依据与交付</h2>
                          <p>每个 Agent 的产出、公开来源和可展开的依据链。</p>
                        </div>
                      </div>
                      <ArtifactList snap={snap} />
                      {archives.length > 0 && (
                        <div className="archive-box">
                          <div className="panel-head"><h3>归档记录</h3></div>
                          {archives.map((archive) => (
                            <div className="mono hint" key={archive.id}>
                              {archive.id} · 报告版本 {short(archive.report_version_id, 14)} · 批准 {short(archive.approval_id, 14)}
                            </div>
                          ))}
                          {exportFiles && (
                            <div className="export-list">
                              {exportFiles.map((file) => (
                                <a className="link" key={file.path} href={file.url} target="_blank" rel="noreferrer">{file.path}</a>
                              ))}
                            </div>
                          )}
                        </div>
                      )}
                      <FindingsPanel snap={snap} />
                    </>
                  )}
                  {tab === 'audit' && (
                    <>
                      <div className="tab-section-head">
                        <div>
                          <h2>审计</h2>
                          <p>谁在什么时候做了什么、结果和意见是什么。</p>
                        </div>
                      </div>
                      <AuditTimeline snap={snap} onExport={doExport} />
                    </>
                  )}
                  {tab === 'materials' && (
                    <>
                      <div className="tab-section-head">
                        <div>
                          <h2>材料</h2>
                          <p>材料按版本保存；子 Agent 只能读取委派范围内的内容。</p>
                        </div>
                        {meta?.devLogin && (
                          <button className="btn" onClick={doLoadSamples} disabled={busy || !canOperate}>载入示例材料</button>
                        )}
                      </div>
                      <MaterialsPanel snap={snap} />
                    </>
                  )}
                </div>
              </div>
            )}
          </>
        )}
      </main>

      {newTaskOpen && (
        <NewTaskDialog
          title={newTaskTitle}
          setTitle={setNewTaskTitle}
          busy={busy}
          onClose={() => setNewTaskOpen(false)}
          onCreate={doCreateTask}
          canCreate={canCreate}
        />
      )}
      {settingsOpen && (
        <SettingsDialog
          data={settingsData}
          loading={settingsLoading}
          error={settingsError}
          canManage={session.user.permissions.includes('settings:manage')}
          onSave={saveSettings}
          onAddProfile={addProfile}
          onDeleteProfile={removeProfile}
          onSaveAgent={saveAgent}
          onCreateAgent={createAgent}
          onDeleteAgent={removeAgent}
          onClose={() => setSettingsOpen(false)}
        />
      )}
    </div>
  );
}

function MessageItem({ message }: { message: Snapshot['messages'][number] }) {
  const sender = message.sender === 'user' ? '您' : message.role === 'main' ? '主 Agent' : roleLabel(message.role);
  return (
    <div className={`msg ${message.sender}`}>
      <div className="msg-head">
        <span className="msg-role">{sender}</span>
        <span className="hint">{time(message.createdAt)}</span>
      </div>
      <div className="msg-body">{message.content}</div>
    </div>
  );
}

function ReportReviewCard({
  snap,
  session,
  report,
  version,
  busy,
  canOperate,
  mainUnavailable,
  onEvidence,
  onConfirm,
  onRecover,
  onRequestChange,
}: {
  snap: Snapshot;
  session: Session;
  report: any;
  version: any;
  busy: boolean;
  canOperate: boolean;
  mainUnavailable: boolean;
  onEvidence: () => void;
  onConfirm: () => void;
  onRecover: () => void;
  onRequestChange: () => void;
}) {
  return (
    <div className="card report-review-panel">
      <div className="card-head">
        <span className={`pill tone-${snap.task.status === 'DELIVERED' ? 'ok' : 'warn'}`}>
          {snap.task.status === 'DELIVERED' ? '报告已复核交付' : '报告已生成，等待你复核'}
        </span>
        <span className="hint">复核人：{session.user.name} · 报告 v{version.version}</span>
      </div>
      <div className="card-title">{report.name}</div>
      <div className="hint">
        生成时间 {new Date(version.createdAt).toLocaleString('zh-CN')} · digest {version.digest.slice(0, 16)}…
        {version.meta?.missingSections?.length ? ` · ${version.meta.missingSections.length} 个章节待补充` : ''}
      </div>
      <div className="option-row">
        <a className="btn" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}`} target="_blank" rel="noreferrer">下载报告</a>
        <button className="btn" onClick={onEvidence}>查看依据</button>
        {snap.task.status !== 'DELIVERED' && (
          <button className="btn primary" onClick={onConfirm} disabled={busy || !canOperate}>确认报告无误</button>
        )}
        {mainUnavailable && snap.task.status !== 'DELIVERED' && (
          <button className="btn" onClick={onRecover} disabled={busy || !canOperate}>唤醒主 Agent 继续修订</button>
        )}
        <button className="btn" onClick={onRequestChange}>要求修改</button>
      </div>
    </div>
  );
}

function PendingReviewCard({
  snap,
  executions,
  busy,
  onRecover,
}: {
  snap: Snapshot;
  executions: Snapshot['executions'];
  busy: boolean;
  onRecover: (id: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => void;
}) {
  return (
    <div className="card review-panel">
      <div className="card-head">
        <span className="pill tone-warn">{executions.length} 个子结果待主 Agent 验收</span>
        <span className="hint">结果已保存、子进程已释放；验收不会因为主 Agent 忙而丢失</span>
      </div>
      {executions.map((execution) => {
        const result = snap.results.find((r) => r.executionId === execution.id);
        return (
          <div className="failure-row" key={execution.id}>
            <div className="failure-main">
              <strong>{roleLabel(execution.role)}</strong>
              <span className="hint"> · {result?.summary?.slice(0, 160) ?? '等待验收'}</span>
              <div className="hint mono">{short(execution.id, 16)}</div>
            </div>
            <div className="option-row">
              <button className="btn primary compact" disabled={busy} onClick={() => window.confirm('让主 Agent 现在验收这个结果？') && onRecover(execution.id, 'review')}>让主 Agent 验收</button>
              <button className="btn compact" disabled={busy} onClick={() => window.confirm('重新委派该部分？会创建新的子执行。') && onRecover(execution.id, 'redelegate')}>重新委派</button>
              <button className="btn danger compact" disabled={busy} onClick={() => window.confirm('跳过该部分？报告会把它列为缺口。') && onRecover(execution.id, 'skip')}>跳过</button>
            </div>
          </div>
        );
      })}
    </div>
  );
}

function FailureCard({
  executions,
  busy,
  onRecover,
}: {
  executions: Snapshot['executions'];
  busy: boolean;
  onRecover: (id: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => void;
}) {
  return (
    <div className="card failure-panel">
      <div className="card-head">
        <span className="pill tone-bad">{executions.length} 个执行需要处理</span>
        <span className="hint">失败不会自动当作完成；请选择处理方式</span>
      </div>
      {executions.map((execution) => (
        <div className="failure-row" key={execution.id}>
          <div className="failure-main">
            <strong>{roleLabel(execution.role)}</strong>
            <span className="hint"> · {humanizeError(execution.error)}</span>
            <div className="hint mono">{short(execution.id, 16)}</div>
          </div>
          <div className="option-row">
            {execution.pendingResultId && (
              <button className="btn primary compact" disabled={busy} onClick={() => window.confirm('让主 Agent 复核该执行已有结果？') && onRecover(execution.id, 'review')}>复核已有结果</button>
            )}
            <button className="btn compact" disabled={busy} onClick={() => window.confirm('重新委派该部分？会创建新的子执行。') && onRecover(execution.id, 'redelegate')}>重新委派</button>
            <button className="btn compact" disabled={busy} onClick={() => window.confirm('让主 Agent 接管该部分？') && onRecover(execution.id, 'main')}>主 Agent 接管</button>
            <button className="btn danger compact" disabled={busy} onClick={() => window.confirm('跳过该部分？报告会把它列为缺口。') && onRecover(execution.id, 'skip')}>跳过</button>
          </div>
        </div>
      ))}
    </div>
  );
}

function NewTaskDialog({
  title,
  setTitle,
  busy,
  onClose,
  onCreate,
  canCreate,
}: {
  title: string;
  setTitle: (value: string) => void;
  busy: boolean;
  onClose: () => void;
  onCreate: () => void;
  canCreate: boolean;
}) {
  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-card">
        <div className="modal-head">
          <div>
            <h2>新建任务</h2>
            <p className="hint">创建后，在对话中描述需求、上传材料；系统会先确认调查范围。</p>
          </div>
          <button className="link" onClick={onClose}>关闭</button>
        </div>
        <label className="field-label">
          任务名称
          <input
            className="input"
            autoFocus
            value={title}
            placeholder="例如：隆基绿能信贷调查报告"
            onChange={(e) => setTitle(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') onCreate();
            }}
          />
        </label>
        <div className="modal-actions">
          <button className="btn" onClick={onClose}>取消</button>
          <button className="btn primary" disabled={busy || !canCreate} onClick={onCreate}>{busy ? '创建中…' : '创建任务'}</button>
        </div>
      </div>
    </div>
  );
}

function SettingsDialog({
  data,
  loading,
  error,
  canManage,
  onSave,
  onAddProfile,
  onDeleteProfile,
  onSaveAgent,
  onCreateAgent,
  onDeleteAgent,
  onClose,
}: {
  data: SettingsData | null;
  loading: boolean;
  error: string | null;
  canManage: boolean;
  onSave: (patch: { modelProfile?: string; disabledRoles?: string[] }) => void;
  onAddProfile: (body: { id: string; provider: string; name: string; maxTokens?: number }) => void;
  onDeleteProfile: (id: string) => void;
  onSaveAgent: (id: string, body: { name?: string; description?: string; prompt?: string; tools?: string[] }) => void;
  onCreateAgent: (body: { id: string; name?: string; description?: string; prompt: string; tools: string[] }) => void;
  onDeleteAgent: (id: string) => void;
  onClose: () => void;
}) {
  const [section, setSection] = useState<'models' | 'agents'>('models');
  const [modelProfile, setModelProfile] = useState(data?.modelProfile ?? '');
  const [disabledRoles, setDisabledRoles] = useState<string[]>(data?.disabledRoles ?? []);
  const [profileDraft, setProfileDraft] = useState({ id: '', provider: '', name: '', maxTokens: '8192' });
  const [editingId, setEditingId] = useState<string | null>(null);
  const [agentDraft, setAgentDraft] = useState({ name: '', description: '', prompt: '', tools: [] as string[] });
  const [newAgent, setNewAgent] = useState({ id: '', name: '', description: '', prompt: '', tools: [] as string[] });
  const [showNewAgent, setShowNewAgent] = useState(false);

  useEffect(() => {
    if (!data) return;
    setModelProfile(data.modelProfile);
    setDisabledRoles(data.disabledRoles);
  }, [data]);

  const selectedProfile = data?.profiles.find((p) => p.id === modelProfile);
  const toggleRole = (role: string, enabled: boolean) => {
    setDisabledRoles((prev) => (enabled ? prev.filter((r) => r !== role) : Array.from(new Set([...prev, role]))));
  };
  const startEdit = (role: NonNullable<SettingsData['roles']>[number]) => {
    setEditingId(role.id);
    setAgentDraft({ name: role.name, description: role.description, prompt: role.prompt, tools: role.tools });
    setShowNewAgent(false);
  };
  const toggleTool = (tool: string, target: 'agent' | 'new') => {
    if (target === 'agent') {
      setAgentDraft((d) => ({ ...d, tools: d.tools.includes(tool) ? d.tools.filter((t) => t !== tool) : [...d.tools, tool] }));
    } else {
      setNewAgent((d) => ({ ...d, tools: d.tools.includes(tool) ? d.tools.filter((t) => t !== tool) : [...d.tools, tool] }));
    }
  };

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-card settings-card">
        <div className="modal-head">
          <div>
            <h2>设置</h2>
            <p className="hint">当前场景的模型、Provider 和专业 Agent。保存后对新任务和新的委派生效。</p>
          </div>
          <button className="link" onClick={onClose}>关闭</button>
        </div>

        <div className="settings-tabs">
          <button className={`settings-tab ${section === 'models' ? 'active' : ''}`} onClick={() => setSection('models')}>模型与 Provider</button>
          <button className={`settings-tab ${section === 'agents' ? 'active' : ''}`} onClick={() => setSection('agents')}>场景 Agent</button>
        </div>

        {loading && !data && <div className="empty">正在读取项目配置…</div>}
        {error && <div className="form-error">{error}</div>}

        {data && section === 'models' && (
          <div className="settings-body">
            <div className="settings-note">
              当前模型凭据由服务端 Pi/部署环境管理，不会进入浏览器或仓库。这里管理可选的 Profile；Provider 和模型 ID 必须已在该 Pi 宿主上可用。
            </div>
            <div className="profile-list">
              {data.profiles.map((profile) => (
                <div className={`profile-row ${profile.id === modelProfile ? 'active' : ''}`} key={profile.id}>
                  <label className="profile-choice">
                    <input
                      type="radio"
                      name="model-profile"
                      checked={profile.id === modelProfile}
                      disabled={!canManage}
                      onChange={() => setModelProfile(profile.id)}
                    />
                    <span className="profile-id">{profile.id}</span>
                    <span className="hint">{profile.provider}/{profile.name}</span>
                  </label>
                  <span className="hint">max {profile.maxTokens}</span>
                  <button
                    className="link"
                    disabled={!canManage || data.profiles.length <= 1 || loading}
                    title={data.profiles.length <= 1 ? '至少保留一个 Profile' : '删除 Profile'}
                    onClick={() => {
                      if (window.confirm(`删除模型 Profile「${profile.id}」？`)) onDeleteProfile(profile.id);
                    }}
                  >
                    删除
                  </button>
                </div>
              ))}
            </div>

            <div className="settings-subhead">添加模型 Profile</div>
            <div className="profile-form">
              <input className="input" placeholder="profile id，例如 bank-fast" value={profileDraft.id} disabled={!canManage} onChange={(e) => setProfileDraft({ ...profileDraft, id: e.target.value })} />
              <input className="input" placeholder="provider，例如 openai" value={profileDraft.provider} disabled={!canManage} onChange={(e) => setProfileDraft({ ...profileDraft, provider: e.target.value })} />
              <input className="input" placeholder="model id" value={profileDraft.name} disabled={!canManage} onChange={(e) => setProfileDraft({ ...profileDraft, name: e.target.value })} />
              <input className="input" placeholder="max tokens" value={profileDraft.maxTokens} disabled={!canManage} onChange={(e) => setProfileDraft({ ...profileDraft, maxTokens: e.target.value })} />
              <button
                className="btn"
                disabled={!canManage || loading || !profileDraft.id.trim() || !profileDraft.provider.trim() || !profileDraft.name.trim()}
                onClick={() => {
                  onAddProfile({ ...profileDraft, maxTokens: Number(profileDraft.maxTokens) || 8192 });
                  setProfileDraft({ id: '', provider: '', name: '', maxTokens: '8192' });
                }}
              >
                添加 Profile
              </button>
            </div>
            {selectedProfile && (
              <div className="settings-inline">
                <span>当前 Provider <strong>{selectedProfile.provider}</strong></span>
                <span>Model <strong>{selectedProfile.name}</strong></span>
                <span>max tokens <strong>{selectedProfile.maxTokens}</strong></span>
              </div>
            )}
            {!canManage && <div className="hint">当前身份没有项目设置权限，只能查看。</div>}
          </div>
        )}

        {data && section === 'agents' && (
          <div className="settings-body">
            <div className="settings-note">
              每个 Agent 的能力来自：名称/说明、提示词（擅长什么、何时被调用、如何处理边界）和可用工具。
              关闭角色后主 Agent 不能委派它，会自己兜底。
            </div>
            <div className="agent-settings-list">
              {data.roles.map((role) => (
                <div className="agent-settings-row" key={role.id}>
                  <label className="agent-enable">
                    <input
                      type="checkbox"
                      checked={!disabledRoles.includes(role.id)}
                      disabled={!canManage || role.isMain}
                      onChange={(e) => toggleRole(role.id, e.target.checked)}
                    />
                  </label>
                  <div className="agent-settings-main">
                    <div className="agent-settings-head">
                      <strong>{role.name}</strong>
                      <span className="hint mono">{role.id}</span>
                      {role.isMain && <span className="pill tone-neutral">主角色</span>}
                    </div>
                    <div className="hint">{role.description || '未填写说明'}</div>
                    <div className="hint">{role.tools.length} 个工具 · {role.skills.length} 个 skill</div>
                  </div>
                  <div className="agent-settings-actions">
                    <button className="btn compact" disabled={!canManage} onClick={() => startEdit(role)}>编辑</button>
                    {!role.isMain && (
                      <button className="btn danger compact" disabled={!canManage} onClick={() => { if (window.confirm(`删除 Agent「${role.name}」？已有任务仍使用旧快照。`)) onDeleteAgent(role.id); }}>删除</button>
                    )}
                  </div>
                </div>
              ))}
            </div>

            {editingId && (
              <div className="agent-editor">
                <div className="settings-subhead">编辑 Agent · {editingId}</div>
                <div className="agent-form-grid">
                  <label className="field-label">名称<input className="input" value={agentDraft.name} disabled={!canManage} onChange={(e) => setAgentDraft({ ...agentDraft, name: e.target.value })} /></label>
                  <label className="field-label">说明<input className="input" value={agentDraft.description} disabled={!canManage} onChange={(e) => setAgentDraft({ ...agentDraft, description: e.target.value })} placeholder="擅长什么、何时使用" /></label>
                </div>
                <label className="field-label">角色提示词（能力、调用条件、输出要求、禁止事项）
                  <textarea className="input" rows={9} value={agentDraft.prompt} disabled={!canManage} onChange={(e) => setAgentDraft({ ...agentDraft, prompt: e.target.value })} />
                </label>
                <div className="field-label">可用工具</div>
                <div className="tool-picker">
                  {data.availableTools.map((tool) => (
                    <label className={`tool-chip ${agentDraft.tools.includes(tool) ? 'selected' : ''}`} key={tool}>
                      <input type="checkbox" checked={agentDraft.tools.includes(tool)} disabled={!canManage} onChange={() => toggleTool(tool, 'agent')} />
                      {toolLabel(tool)}
                    </label>
                  ))}
                </div>
                <div className="modal-actions">
                  <button className="btn" onClick={() => setEditingId(null)}>取消</button>
                  <button className="btn primary" disabled={!canManage || loading} onClick={() => onSaveAgent(editingId, agentDraft)}>保存 Agent</button>
                </div>
              </div>
            )}

            {showNewAgent ? (
              <div className="agent-editor">
                <div className="settings-subhead">添加 Agent</div>
                <div className="agent-form-grid">
                  <label className="field-label">Agent ID（小写/连字符）<input className="input" value={newAgent.id} disabled={!canManage} onChange={(e) => setNewAgent({ ...newAgent, id: e.target.value })} placeholder="例如 tax-analyst" /></label>
                  <label className="field-label">名称<input className="input" value={newAgent.name} disabled={!canManage} onChange={(e) => setNewAgent({ ...newAgent, name: e.target.value })} /></label>
                </div>
                <label className="field-label">说明<input className="input" value={newAgent.description} disabled={!canManage} onChange={(e) => setNewAgent({ ...newAgent, description: e.target.value })} /></label>
                <label className="field-label">角色提示词<textarea className="input" rows={7} value={newAgent.prompt} disabled={!canManage} onChange={(e) => setNewAgent({ ...newAgent, prompt: e.target.value })} /></label>
                <div className="field-label">可用工具</div>
                <div className="tool-picker">
                  {data.availableTools.map((tool) => (
                    <label className={`tool-chip ${newAgent.tools.includes(tool) ? 'selected' : ''}`} key={tool}>
                      <input type="checkbox" checked={newAgent.tools.includes(tool)} disabled={!canManage} onChange={() => toggleTool(tool, 'new')} />
                      {toolLabel(tool)}
                    </label>
                  ))}
                </div>
                <div className="hint">添加后还需要在「主 Agent」提示词中写明：什么情况下调用这个 Agent。可以直接编辑主 Agent 的角色提示词。</div>
                <div className="modal-actions">
                  <button className="btn" onClick={() => setShowNewAgent(false)}>取消</button>
                  <button
                    className="btn primary"
                    disabled={!canManage || loading || !newAgent.id.trim() || !newAgent.prompt.trim()}
                    onClick={() => onCreateAgent(newAgent)}
                  >
                    添加 Agent
                  </button>
                </div>
              </div>
            ) : (
              <button className="btn" onClick={() => { setShowNewAgent(true); setEditingId(null); }} disabled={!canManage}>＋ 添加 Agent</button>
            )}
          </div>
        )}

        <div className="modal-actions settings-actions">
          <span className="hint">场景 {data?.scenarioId}@{data?.scenarioVersion} · Agent/模板变更只影响新任务</span>
          {data && section === 'models' ? (
            <button className="btn primary" disabled={!canManage || loading} onClick={() => onSave({ modelProfile, disabledRoles })}>
              {loading ? '保存中…' : '保存模型设置'}
            </button>
          ) : (
            <button className="btn primary" disabled={!canManage || loading} onClick={() => onSave({ modelProfile, disabledRoles })}>
              {loading ? '保存中…' : '保存角色启停'}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

function MaterialsPanel({ snap }: { snap: Snapshot }) {
  const materials = snap.artifacts.filter((a) => a.kind === 'material');
  return (
    <div>
      <div className="hint" style={{ marginBottom: 12 }}>
        共 {materials.length} 份材料。材料按版本保存并计算 SHA-256；子执行只能读取委派范围内的内容。
      </div>
      {materials.length === 0 && <div className="empty">尚未上传材料。</div>}
      <div className="material-grid">
        {materials.map((artifact) => {
          const version = artifact.versions[artifact.versions.length - 1];
          return (
            <div className="material" key={artifact.id}>
              <div className="material-name">{artifact.name}</div>
              <div className="hint mono">{version?.digest.slice(0, 16)}…</div>
              <div className="hint">{version?.size} bytes · {new Date(artifact.versions[0].createdAt).toLocaleDateString('zh-CN')}</div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function Login({
  meta,
  onLogin,
  busy,
  error,
}: {
  meta: Meta | null;
  onLogin: (id: string) => void;
  busy: boolean;
  error: string | null;
}) {
  return (
    <div className="login">
      <div className="login-card">
        <div className="brand">
          <div className="brand-mark">AF</div>
          <div>
            <div className="brand-name">Agent Fabric</div>
            <div className="brand-sub">企业研究工作台</div>
          </div>
        </div>
        <h2>选择演示身份</h2>
        {error && <div className="form-error">{error}</div>}
        <p className="hint">首版由可信办公入口签发会话；此处为本地演示登录。</p>
        <div className="login-users">
          {(meta?.users ?? []).map((user) => (
            <button key={user.id} className="login-user" disabled={busy} onClick={() => onLogin(user.id)}>
              <span className="login-user-name">{user.name}</span>
              <span className="hint mono">{user.id}</span>
              <span className="hint">{user.permissions.join(' · ') || '无项目权限'}</span>
            </button>
          ))}
        </div>
        <div className="login-foot hint">
          场景 {meta?.scenario.id}@{meta?.scenario.version} · 运行时 {meta?.piMode}
        </div>
      </div>
    </div>
  );
}
