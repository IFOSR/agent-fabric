import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  createTask,
  exportAudit,
  getArchives,
  getMeta,
  getSession,
  getTask,
  login,
  hideTask,
  unhideTask,
  confirmReport,
  sendMessage,
  stopTask,
  uploadMaterial,
} from './api';
import type { Meta, Session, Snapshot } from './types';
import { SettingsWorkspace } from './settings/SettingsWorkspace';
import { currentReport } from './report-review';
import { ReportReviewPanel } from './ReportReviewPanel';
import { Icon } from './settings/Icon';
import {
  ArtifactList,
  AuditTimeline,
  ExecutionList,
  FindingsPanel,
  PlanGraph,
  RequestCard,
  UsageBar,
  elapsedText,
  humanizeError,
  label,
  permissionLabels,
  roleLabel,
  short,
  statusTone,
  time,
  waitingSince,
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
  const [targetRole, setTargetRole] = useState('main');
  const [mention, setMention] = useState<{ start: number; query: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [sendingMessage, setSendingMessage] = useState(false);
  const [supersededReport, setSupersededReport] = useState<{ taskId: string; versionId: string } | null>(null);
  const [exportFiles, setExportFiles] = useState<Array<{ path: string; url: string; sha256: string; size: number }> | null>(null);
  const [archives, setArchives] = useState<any[]>([]);
  const [settingsOpen, setSettingsOpen] = useState(false);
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
    setTargetRole('main');
    setMention(null);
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
    if (!snap || !composer.trim() || busy || !canOperate || blockingCheckpoint) return;
    const content = composer.trim();
    setComposer('');
    setBusy(true);
    setSendingMessage(true);
    try {
      await sendMessage(snap.task.id, content, targetRole);
      setTargetRole('main');
      if (latestReportVersion) setSupersededReport({ taskId: snap.task.id, versionId: latestReportVersion.id });
      scheduleRefresh(snap.task.id);
    } catch (err: any) {
      setError(err.message);
      setComposer(content);
    } finally {
      setBusy(false);
      setSendingMessage(false);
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

  const doConfirmReport = async () => {
    if (!snap || !latestReportVersion || !showReportReview || busy) return;
    if (!window.confirm('确认你已复核这份报告？确认后任务标记为已交付。')) return;
    setBusy(true);
    try {
      const next = await confirmReport(snap.task.id, latestReportVersion.id);
      setSnap(next);
      setNotice('报告已确认复核，任务标记为已交付。后续仍可继续追问或要求修改。');
      await reloadSession();
    } catch (err: any) {
      setError(err.message);
      scheduleRefresh(snap.task.id);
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
  const internalAttention = (snap?.executions ?? []).filter(
    (e) => e.role !== 'main' && ['AWAITING_REVIEW', 'FAILED', 'STALLED'].includes(e.stage),
  );
  const materialCount = snap?.artifacts.filter((a) => a.kind === 'material').length ?? 0;
  const mentionRoles = new Set<string>(['main']);
  for (const role of snap?.scenario.roles ?? []) mentionRoles.add(role);
  for (const execution of snap?.executions ?? []) mentionRoles.add(execution.role);
  const mentionCandidates = Array.from(mentionRoles).map((role) => ({ role, label: roleLabel(role) }));
  const mentionMatches = mention
    ? mentionCandidates.filter(({ role, label }) => {
        const query = mention.query.toLowerCase();
        return !query || role.toLowerCase().includes(query) || label.toLowerCase().includes(query);
      }).slice(0, 8)
    : [];
  const chooseMention = (role: string) => {
    if (!mention) return;
    const label = roleLabel(role);
    const textarea = composerRef.current;
    const caret = textarea?.selectionStart ?? composer.length;
    const next = `${composer.slice(0, mention.start)}@${label} ${composer.slice(caret).replace(/^\s*/, '')}`;
    setComposer(next);
    setTargetRole(role);
    setMention(null);
    window.setTimeout(() => {
      if (!textarea) return;
      const pos = mention.start + label.length + 2;
      textarea.focus();
      textarea.setSelectionRange(pos, pos);
    }, 0);
  };
  const blockingCheckpoint = snap?.requests.find((r) => r.status === 'PENDING' && r.isCheckpoint) ?? null;
  const currentReview = snap ? currentReport(snap) : null;
  const latestReport = currentReview?.report;
  const latestReportVersion = currentReview?.version;
  const reportSuperseded = currentReview?.state === 'superseded';
  const reviewer = meta?.users.find((user) => user.id === snap?.task.ownerId)?.name ?? (snap?.task.ownerId === session.user.id ? session.user.name : snap?.task.ownerId ?? '任务负责人');
  const requestReportChange = () => {
    setTab('chat');
    setNotice('在下方说明要修改的章节与意见；主 Agent 会按你的要求修订并生成新版本。');
    window.setTimeout(() => composerRef.current?.focus(), 0);
  };
  const showReportReview = Boolean(latestReportVersion && !sendingMessage && !reportSuperseded &&
    !(supersededReport?.taskId === snap?.task.id && supersededReport?.versionId === latestReportVersion.id) &&
    !['STOPPING', 'STOPPED'].includes(snap?.task.status ?? ''));




  const openSettings = () => {
    setMobileNav(false);
    setSettingsOpen(true);
  };

  return (
    <div className={`app ${collapsed ? 'sidebar-collapsed' : ''} ${mobileNav ? 'mobile-nav-open' : ''}`}>
      {mobileNav && <button className="mobile-nav-backdrop" aria-label="关闭任务列表" onClick={() => setMobileNav(false)} />}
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
            <button className="icon-button" title="设置" onClick={openSettings} aria-label="设置"><Icon name="settings" /></button>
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
                <span className="sidebar-settings-label"><Icon name="settings" /> 设置</span>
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
            <button className="btn mobile-welcome-nav" onClick={() => { setSidebarCollapsed(false); setMobileNav(true); }}>打开任务列表与设置</button>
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
                          <span className="msg-role">
                            {roleLabel(
                              snap?.executions.find((execution) => execution.id === streaming.executionId)?.role,
                            )}
                          </span>
                          <span className="hint">正在输出</span>
                        </div>
                        <div className="msg-body">
                          {streaming.text}
                          <span className="caret" />
                        </div>
                      </div>
                    )}

                    {showReportReview && latestReport && latestReportVersion && (
                      <ReportReviewCard
                        snap={snap}
                        reviewer={reviewer}
                        report={latestReport}
                        version={latestReportVersion}
                        busy={busy}
                        canOperate={canOperate}
                        onEvidence={() => setTab('evidence')}
                        onReview={() => setTab('run')}
                        onConfirm={doConfirmReport}
                        onRequestChange={requestReportChange}
                      />
                    )}

                    <InternalAttentionStrip snap={snap} onOpenRun={() => setTab('run')} />

                    {pendingRequests.map((request) => (
                      <RequestCard
                        key={request.id}
                        request={request}
                        taskId={snap.task.id}
                        onChanged={() => scheduleRefresh(snap.task.id)}
                        canAnswer={canAnswer}
                      />
                    ))}

                    {chatItems.length === 0 && pendingRequests.length === 0 && !streaming && !latestReport && internalAttention.length === 0 && (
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
                    {targetRole !== 'main' && (
                      <div className="composer-target">
                        发送给：{roleLabel(targetRole)}
                        <button type="button" onClick={() => setTargetRole('main')} aria-label="改回主 Agent">×</button>
                      </div>
                    )}
                    <div className="composer-input-wrap">
                      {mention && mentionMatches.length > 0 && (
                        <div className="mention-popover" role="listbox" aria-label="选择 Agent">
                          {mentionMatches.map(({ role, label }) => (
                            <button
                              type="button"
                              key={role}
                              className={`mention-option ${targetRole === role ? 'active' : ''}`}
                              onMouseDown={(event) => {
                                event.preventDefault();
                                chooseMention(role);
                              }}
                            >
                              <span>{label}</span>
                              <small>{role}</small>
                            </button>
                          ))}
                        </div>
                      )}
                      <textarea
                        ref={composerRef}
                        value={composer}
                        rows={2}
                        disabled={Boolean(blockingCheckpoint)}
                        placeholder={blockingCheckpoint ? '请先确认调查范围…' : '描述需求、补充要求；输入 @ 可指定子 Agent…'}
                        onChange={(e) => {
                          const value = e.target.value;
                          setComposer(value);
                          const caret = e.target.selectionStart ?? value.length;
                          const before = value.slice(0, caret);
                          const found = /(?:^|\s)@([^\s@]*)$/.exec(before);
                          if (found) setMention({ start: caret - found[1].length - 1, query: found[1] });
                          else setMention(null);
                        }}
                        onKeyDown={(e) => {
                          if (mention && mentionMatches.length > 0 && (e.key === 'Enter' || e.key === 'Tab')) {
                            e.preventDefault();
                            chooseMention(mentionMatches[0].role);
                            return;
                          }
                          if (e.key === 'Escape' && mention) {
                            e.preventDefault();
                            setMention(null);
                            return;
                          }
                          if (e.key === 'Enter' && !e.shiftKey) {
                            e.preventDefault();
                            void doSend();
                          }
                        }}
                      />
                    </div>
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
                      <PlanGraph key={snap.task.id} snap={snap} reviewer={reviewer}
                        reviewPanel={<ReportReviewPanel snap={snap} reviewer={reviewer} busy={busy || sendingMessage} canOperate={canOperate && showReportReview}
                          onConfirm={doConfirmReport} onRequestChange={requestReportChange} onEvidence={() => setTab('evidence')} />} />
                      <div className="tab-section-head">
                        <div>
                          <h2>执行实例</h2>
                          <p>进程释放后历史仍可查看；失败/待验收可在这里处理。</p>
                        </div>
                      </div>
                      <ExecutionList snap={snap} />
                      <div className="tab-section-head">
                        <div>
                          <h2>资源与限额</h2>
                        </div>
                      </div>
                      <div className="limits">
                        <div>工具 / 执行：{snap.usage.limits.maxToolCallsPerExecution ?? '不限'}</div>
                        <div>模型调用：{snap.usage.modelCalls}/{snap.usage.limits.maxModelCalls ?? '不限'}</div>
                        <div>tokens：{snap.usage.inputTokens + snap.usage.outputTokens}/{snap.usage.limits.maxModelTokens ?? '不限'}</div>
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
        <SettingsWorkspace
          canManage={session.user.permissions.includes('settings:manage')}
          onChanged={() => { void getMeta().then(setMeta).catch(() => undefined); }}
          onClose={() => setSettingsOpen(false)}
        />
      )}
    </div>
  );
}

function MessageItem({ message }: { message: Snapshot['messages'][number] }) {
  const sender = message.sender === 'user' ? '您' : message.sender === 'system' ? 'AF' : message.role === 'main' ? '主 Agent' : roleLabel(message.role);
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
  reviewer,
  report,
  version,
  busy,
  canOperate,
  onEvidence,
  onReview,
  onConfirm,
  onRequestChange,
}: {
  snap: Snapshot;
  reviewer: string;
  report: any;
  version: any;
  busy: boolean;
  canOperate: boolean;
  onEvidence: () => void;
  onReview: () => void;
  onConfirm: () => void;
  onRequestChange: () => void;
}) {
  return (
    <div className="card report-review-panel">
      <div className="card-head">
        <span className={`pill tone-${snap.task.status === 'DELIVERED' ? 'ok' : 'warn'}`}>
          {snap.task.status === 'DELIVERED' ? '报告已复核交付' : '报告已生成，等待你复核'}
        </span>
        <span className="hint">复核责任：{reviewer} · 报告 v{version.version}</span>
      </div>
      <div className="card-title">{report.name}</div>
      <p className="hint">请核对主体与期间口径、关键数字和证据、风险建议及待补充事项。执行图中的“用户复核报告”节点提供逐章复核内容。</p>
      <div className="hint">
        生成时间 {new Date(version.createdAt).toLocaleString('zh-CN')} · digest {version.digest.slice(0, 16)}…
        {version.meta?.missingSections?.length ? ` · ${version.meta.missingSections.length} 个章节待补充` : ''}
      </div>
      <div className="option-row">
        <a className="btn" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}`} target="_blank" rel="noreferrer">下载报告</a>
        <button className="btn" onClick={onReview}>逐项复核</button>
        <button className="btn" onClick={onEvidence}>查看依据</button>
        {snap.task.status !== 'DELIVERED' && (
          <button className="btn primary" onClick={onConfirm} disabled={busy || !canOperate}>确认报告无误</button>
        )}
        <button className="btn" onClick={onRequestChange} disabled={busy || !canOperate}>要求修改</button>
      </div>
    </div>
  );
}

function InternalAttentionStrip({
  snap,
  onOpenRun,
}: {
  snap: Snapshot;
  onOpenRun: () => void;
}) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  const attention = snap.executions.filter(
    (e) => e.role !== 'main' && ['AWAITING_REVIEW', 'FAILED', 'STALLED'].includes(e.stage),
  );
  const main = [...snap.executions].reverse().find((e) => e.role === 'main');
  const openMainNodes = (snap.plan?.nodes ?? []).filter(
    (node) => node.assignee === 'main' && !['DONE', 'CANCELLED'].includes(node.status),
  );
  const blocked = snap.executions.filter((e) => e.stage === 'BLOCKED');
  const mainPending = main?.stage === 'MAIN_PENDING' && openMainNodes.length > 0;
  const mainUnavailable = main?.stage === 'MAIN_UNAVAILABLE';
  if (attention.length === 0 && !mainPending && !mainUnavailable && blocked.length === 0) return null;
  const awaiting = attention.filter((e) => e.stage === 'AWAITING_REVIEW');
  const failed = attention.filter((e) => e.stage === 'FAILED');
  const stalled = attention.filter((e) => e.stage === 'STALLED');
  const parts: string[] = [];
  if (awaiting.length > 0) parts.push(`${awaiting.length} 个子结果等待主 Agent 验收`);
  if (failed.length > 0) parts.push(`${failed.length} 个子执行等待主 Agent 处理`);
  if (stalled.length > 0) parts.push(`${stalled.length} 个子执行 AF 正在自动唤醒`);
  if (mainPending) parts.push(`${openMainNodes.length} 个计划节点等待主 Agent 完成`);
  if (mainUnavailable) parts.push('主 Agent 不可用，AF 正在后台恢复');
  if (blocked.length > 0) parts.push(blocked.some((e) => e.role === 'main') ? '主 Agent 模型调用失败，任务已暂停' : `${blocked.length} 个执行模型调用失败，已暂停`);
  const oldest = [
    ...attention.map((e) => e.stageSince),
    ...(mainPending && main ? [waitingSince(main)] : []),
    ...(mainUnavailable && main ? [main.stageSince] : []),
    ...blocked.map((e) => e.stageSince),
  ].sort()[0];
  const blockedError = blocked.find((e) => e.error)?.error;
  return (
    <div className="internal-status" role="status">
      <span className="internal-status-mark">AF</span>
      <span className="internal-status-text">{parts.join(' · ')}</span>
      {blockedError && (
        <span className="hint" title={blockedError}>
          {String(blockedError).replace(/\s+/g, ' ').slice(0, 180)}
        </span>
      )}
      {oldest && <span className="hint">{blocked.length > 0 ? '已暂停' : '已等待'} {elapsedText(oldest, now)}</span>}
      <button className="link internal-status-link" onClick={onOpenRun}>查看执行图</button>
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
