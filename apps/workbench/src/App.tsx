import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import {
  createTask,
  exportAudit,
  getArchives,
  getMeta,
  getSession,
  getTask,
  login,
  logout,
  register,
  deleteTask,
  confirmReport,
  sendMessage,
  stopTask,
  uploadMaterial,
} from './api';
import type { Meta, Session, Snapshot } from './types';
import { SettingsWorkspace } from './settings/SettingsWorkspace';
import { currentReport } from './report-review';
import { ReportReviewPanel } from './ReportReviewPanel';
import { AuthorityTag, ClaimContractCard, DomainBand } from './DomainBand';
import { Markdown } from './Markdown';
import { groupThinkingMessages } from './thinking';
import { Icon } from './settings/Icon';
import {
  ArtifactList,
  ThinkingPanel,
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

const RUNNING_STAGES = new Set(['RUNNING', 'STARTING', 'DELEGATED']);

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
  // Several executions stream at the same time (main + delegated analysts), so
  // each message keeps its own buffer; a single shared slot made the panel
  // flicker between agents and lose whatever it was showing.
  const [streams, setStreams] = useState<
    Record<string, { messageId: string; text: string; thinking: string; executionId: string; at: number }>
  >({});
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
  const [showChatJump, setShowChatJump] = useState(false);
  const [newWhileAway, setNewWhileAway] = useState(false);
  const refreshTimer = useRef<number | null>(null);
  const chatRef = useRef<HTMLDivElement | null>(null);
  const chatStickRef = useRef(true);
  const chatSignalRef = useRef(0);
  const programmaticScrollRef = useRef(0);
  // Expanding an old message or selecting text is a deliberate interaction:
  // do not yank the viewport back to the bottom right after it.
  const userHoldRef = useRef(0);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const textBufRef = useRef<Record<string, { executionId: string; text: string }>>({});
  const thinkBufRef = useRef<Record<string, { executionId: string; thinking: string }>>({});
  const streamTimerRef = useRef<number | null>(null);

  // Reasoning and answer deltas are merged and flushed ~5 times per second.
  // Rendering every token is what made the panel flicker.
  const flushStream = useCallback(() => {
    streamTimerRef.current = null;
    const textBuf = textBufRef.current;
    const thinkBuf = thinkBufRef.current;
    textBufRef.current = {};
    thinkBufRef.current = {};
    const ids = new Set([...Object.keys(textBuf), ...Object.keys(thinkBuf)]);
    if (ids.size === 0) return;
    const now = Date.now();
    setStreams((prev) => {
      const next = { ...prev };
      for (const messageId of ids) {
        const base = next[messageId] ?? {
          messageId,
          text: '',
          thinking: '',
          executionId: textBuf[messageId]?.executionId ?? thinkBuf[messageId]?.executionId ?? '',
          at: now,
        };
        next[messageId] = {
          ...base,
          text: base.text + (textBuf[messageId]?.text ?? ''),
          thinking: base.thinking + (thinkBuf[messageId]?.thinking ?? ''),
          at: now,
        };
      }
      // Drop streams that stopped producing output long ago.
      for (const [id, entry] of Object.entries(next)) {
        if (now - entry.at > 15 * 60_000) delete next[id];
      }
      return next;
    });
  }, []);

  const scheduleStreamFlush = useCallback(() => {
    if (streamTimerRef.current != null) return;
    streamTimerRef.current = window.setTimeout(flushStream, 200);
  }, [flushStream]);

  /**
   * The persisted message has landed in the snapshot: retire the streams that
   * existed when it finished. Anything newer belongs to the next message of the
   * same execution, so it must survive the drop.
   */
  const dropStream = useCallback((executionId?: string | null, cutoff?: number) => {
    if (!executionId) return;
    const limit = cutoff ?? Number.POSITIVE_INFINITY;
    setStreams((prev) => {
      const next = { ...prev };
      for (const [id, entry] of Object.entries(next)) {
        if (entry.executionId === executionId && entry.at <= limit) {
          delete next[id];
          delete thinkBufRef.current[id];
          delete textBufRef.current[id];
        }
      }
      return next;
    });
  }, []);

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
        setSession(await getSession(true));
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
    setStreams({});
    chatStickRef.current = true;
    setShowChatJump(false);
    setNewWhileAway(false);
    setExportFiles(null);
    setTab('chat');
    setTargetRole('main');
    setMention(null);
    void refresh(taskId);
    const source = new EventSource(`/api/tasks/${taskId}/events`);
    source.addEventListener('af.event', (event) => {
      let finished: string | null = null;
      try {
        const parsed = JSON.parse((event as MessageEvent).data);
        if (parsed.type === 'message.assistant') finished = parsed.executionId ?? null;
      } catch {
        /* ignore */
      }
      // Refresh first, then retire the live bubble: otherwise the stream is
      // removed before the persisted message is in the snapshot and the text
      // visibly disappears.
      if (finished) {
        const cutoff = Date.now();
        void refresh(taskId).then(() => dropStream(finished, cutoff));
      } else {
        scheduleRefresh(taskId);
      }
    });
    source.addEventListener('message.delta', (event) => {
      try {
        const delta = JSON.parse((event as MessageEvent).data);
        const isThinking = delta.channel === 'thinking';
        const value = delta.replace ? delta.content : delta.delta;
        if (!value) return;
        if (delta.replace) {
          // `*_end` carries the full text: apply it directly and drop buffers.
          if (isThinking) delete thinkBufRef.current[delta.messageId];
          else delete textBufRef.current[delta.messageId];
          setStreams((prev) => {
            const base = prev[delta.messageId] ?? {
              messageId: delta.messageId,
              text: '',
              thinking: '',
              executionId: delta.executionId,
              at: Date.now(),
            };
            return {
              ...prev,
              [delta.messageId]: isThinking
                ? { ...base, thinking: value, at: Date.now() }
                : { ...base, text: value, at: Date.now() },
            };
          });
          return;
        }
        if (isThinking) {
          const buffered = thinkBufRef.current[delta.messageId];
          if (buffered) buffered.thinking += value;
          else
            thinkBufRef.current[delta.messageId] = {
              executionId: delta.executionId,
              thinking: value,
            };
        } else {
          const buffered = textBufRef.current[delta.messageId];
          if (buffered) buffered.text += value;
          else
            textBufRef.current[delta.messageId] = {
              executionId: delta.executionId,
              text: value,
            };
        }
        scheduleStreamFlush();
      } catch {
        /* ignore */
      }
    });
    return () => {
      source.close();
      if (streamTimerRef.current != null) {
        window.clearTimeout(streamTimerRef.current);
        streamTimerRef.current = null;
      }
    };
  }, [taskId, refresh, scheduleRefresh, dropStream, scheduleStreamFlush]);

  const chatSignal =
    (snap?.messages.length ?? 0) +
    (snap?.requests.length ?? 0) +
    (snap?.executions.length ?? 0) +
    (snap?.artifacts.length ?? 0) +
    Object.values(streams).reduce((sum, s) => sum + s.text.length + s.thinking.length, 0) +
    (sendingMessage ? 1 : 0);

  /** Scroll to the newest content unless the reader deliberately scrolled away. */
  const scrollToLatest = useCallback((smooth = false) => {
    const element = chatRef.current;
    if (!element) return;
    // Our own scroll fires a scroll event; do not read it as "user left the bottom".
    programmaticScrollRef.current = Date.now();
    if (smooth) {
      element.scrollTo({ top: element.scrollHeight, behavior: 'smooth' });
    } else {
      element.scrollTop = element.scrollHeight;
    }
  }, []);

  // Any growth in the conversation (new message, streaming text, expanded
  // thinking, images, markdown) must pull the viewport down when it is pinned.
  useEffect(() => {
    if (tab !== 'chat') return;
    const element = chatRef.current;
    if (!element) return;
    const stream = element.firstElementChild ?? element;
    let frame = 0;
    const pin = () => {
      if (!chatStickRef.current) return;
      if (Date.now() - userHoldRef.current < 1200) return;
      if (frame) return;
      frame = window.requestAnimationFrame(() => {
        frame = 0;
        scrollToLatest();
      });
    };
    const observer = new MutationObserver(pin);
    observer.observe(stream, { childList: true, subtree: true, characterData: true });
    const resize =
      typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(pin);
    resize?.observe(stream);
    window.addEventListener('resize', pin);
    pin();
    return () => {
      if (frame) window.cancelAnimationFrame(frame);
      observer.disconnect();
      resize?.disconnect();
      window.removeEventListener('resize', pin);
    };
  }, [tab, taskId, scrollToLatest]);

  useEffect(() => {
    if (tab !== 'chat') return;
    const changed = chatSignal !== chatSignalRef.current;
    chatSignalRef.current = chatSignal;
    if (chatStickRef.current) {
      scrollToLatest();
      setShowChatJump(false);
      setNewWhileAway(false);
    } else if (changed) {
      setShowChatJump(true);
      setNewWhileAway(true);
    }
  }, [chatSignal, tab, scrollToLatest]);

  // A stream is only "live" while its execution is. Once the execution finishes
  // (or is superseded), the bubble must disappear even if its last delta landed
  // after the completion event — otherwise chat says "正在输出" while the graph
  // already says 已完成.
  const snapRef = useRef<Snapshot | null>(null);
  snapRef.current = snap;

  const pruneStreams = useCallback(() => {
    const current = snapRef.current;
    if (!current) return;
    const live = new Set(
      current.executions
        .filter(
          (execution) =>
            execution.runState === 'RUNNING' || RUNNING_STAGES.has(execution.stage),
        )
        .map((execution) => execution.id),
    );
    setStreams((prev) => {
      const now = Date.now();
      let changed = false;
      const next: typeof prev = {};
      for (const [id, entry] of Object.entries(prev)) {
        // Three silent minutes means the process stopped talking to us.
        if (live.has(entry.executionId) && now - entry.at < 180_000) {
          next[id] = entry;
        } else {
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, []);

  useEffect(() => {
    pruneStreams();
  }, [snap, pruneStreams]);

  // The execution state can change without an event we listen to; converge on a
  // timer so a finished agent never keeps showing "正在输出".
  useEffect(() => {
    const timer = window.setInterval(pruneStreams, 4000);
    return () => window.clearInterval(timer);
  }, [pruneStreams]);

  const jumpChatToLatest = () => {
    scrollToLatest(true);
    chatStickRef.current = true;
    setShowChatJump(false);
    setNewWhileAway(false);
  };
  const handleChatScroll = () => {
    const element = chatRef.current;
    if (!element) return;
    const distance = element.scrollHeight - element.scrollTop - element.clientHeight;
    const stick = distance <= 80;
    // While streaming we set scrollTop every frame, which fires scroll events of
    // its own. Only treat them as the reader's intent when a real gesture
    // (wheel / pointer / touch / key) happened just before.
    const gesture = Date.now() - userHoldRef.current < 600;
    if (!gesture && Date.now() - programmaticScrollRef.current < 200) {
      return;
    }
    chatStickRef.current = stick;
    if (stick) {
      setShowChatJump(false);
      setNewWhileAway(false);
    } else {
      setShowChatJump(true);
    }
  };

  const setSidebarCollapsed = (value: boolean) => {
    setCollapsed(value);
    try {
      localStorage.setItem(COLLAPSED_KEY, value ? '1' : '0');
    } catch {
      /* ignore */
    }
  };

  const reloadSession = async () => {
    try {
      setSession(await getSession(true));
    } catch {
      /* ignore */
    }
  };

  const finishAuth = async () => {
    setSession(await getSession(true));
    setError(null);
  };

  const doLogin = async (input: { username: string; password: string }) => {
    setBusy(true);
    try {
      await login(input);
      await finishAuth();
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doRegister = async (input: { username: string; password: string; name?: string }) => {
    setBusy(true);
    try {
      await register(input);
      await finishAuth();
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doLogout = async () => {
    await logout().catch(() => undefined);
    setSession(null);
    setSnap(null);
    setTaskId(null);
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

  const doDelete = async (targetTaskId: string) => {
    if (!window.confirm('删除后任务、对话、报告、材料和审计记录都会被永久删除，确认删除？')) return;
    setBusy(true);
    try {
      await deleteTask(targetTaskId);
      if (targetTaskId === taskId) {
        setTaskId(null);
        setSnap(null);
      }
      await reloadSession();
      setNotice('任务已删除');
    } catch (err: any) {
      setError(err.message);
    } finally {
      setBusy(false);
    }
  };

  const doSend = async () => {
    if (!snap || !composer.trim() || busy || !canOperate || blockingCheckpoint) return;
    const content = composer.trim();
    setComposer('');
    setBusy(true);
    setSendingMessage(true);
    chatStickRef.current = true;
    setShowChatJump(false);
    setNewWhileAway(false);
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
    const messages = groupThinkingMessages(snap.messages);
    return [
      ...messages.map((m) => ({ type: 'message' as const, at: m.createdAt, id: m.id, data: m })),
      ...historyRequests.map((r) => ({ type: 'request' as const, at: r.createdAt, id: r.id, data: r })),
    ].sort((a, b) => a.at.localeCompare(b.at));
  }, [snap]);

  if (booting) return <div className="boot">正在连接 AF…</div>;
  if (!session) return <Login meta={meta} onLogin={doLogin} onRegister={doRegister} busy={busy} error={error} />;

  const visibleTasks = showAllTasks
    ? session.tasks
    : session.tasks.filter((task) => !meta?.scenario || task.scenarioId === meta.scenario.id);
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
                    </span>
                  </button>
                  <button
                    className="task-delete"
                    title="永久删除任务"
                    onClick={(e) => {
                      e.stopPropagation();
                      void doDelete(task.id);
                    }}
                  >
                    删除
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
              <button className="sidebar-logout" onClick={() => void doLogout()}>退出登录</button>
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
            <button
              className="btn primary"
              onClick={() => setNewTaskOpen(true)}
              disabled={!canCreate}
              title={meta?.readiness && !meta.readiness.canCreateBusinessTask ? '请先在设置 → 业务场景中完成配置并应用' : undefined}
            >
              ＋ 新建任务
            </button>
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
                    {pendingRequests.length > 0 && <span className="pill tone-warn">{pendingRequests.length} 个待确认</span>}
                  </div>
                </div>
              </div>
              <nav className="workspace-tabs" aria-label="任务视图">
                {TABS.map((item) => (
                  <button key={item.id} className={`workspace-tab ${tab === item.id ? 'active' : ''}`} onClick={() => setTab(item.id)}>
                    {item.name}
                    {item.id === 'materials' && materialCount > 0 && <span className="tab-count">{materialCount}</span>}
                    {item.id === 'chat' && pendingRequests.length > 0 && <span className="tab-count warn">{pendingRequests.length}</span>}
                  </button>
                ))}
              </nav>
            </header>

            {tab === 'chat' && (
              <div className="chat-layout">
                <div
                  className="chat-scroll"
                  ref={chatRef}
                  onScroll={handleChatScroll}
                  onPointerDown={() => {
                    userHoldRef.current = Date.now();
                  }}
                  onWheel={() => {
                    userHoldRef.current = Date.now();
                  }}
                  onTouchStart={() => {
                    userHoldRef.current = Date.now();
                  }}
                  onKeyDown={() => {
                    userHoldRef.current = Date.now();
                  }}
                >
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
                    {Object.values(streams)
                      .sort((a, b) => a.at - b.at)
                      .map((stream) => (
                        <div
                          key={stream.messageId}
                          className={`msg assistant streaming agent-${
                            snap?.executions.find((execution) => execution.id === stream.executionId)?.role ??
                            'unknown'
                          }`}
                        >
                          <div className="msg-head">
                            <span className="msg-role">
                              {roleLabel(
                                snap?.executions.find((execution) => execution.id === stream.executionId)?.role,
                              )}
                            </span>
                            <span className="hint">正在输出</span>
                          </div>
                          <div className="msg-body">
                            <ThinkingPanel text={stream.thinking} live defaultOpen />
                            {stream.text ? (
                              <>
                                <Markdown text={stream.text} />
                                <span className="caret" />
                              </>
                            ) : (
                              <span className="stream-wait" aria-label="正在生成回答">
                                <i />
                                <i />
                                <i />
                              </span>
                            )}
                          </div>
                        </div>
                      ))}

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

                    {chatItems.length === 0 && pendingRequests.length === 0 && Object.keys(streams).length === 0 && !latestReport && internalAttention.length === 0 && (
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
                      {materialCount > 0 && <span className="hint material-count">材料 {materialCount}</span>}
                      <button className="btn primary" onClick={doSend} disabled={busy || !composer.trim() || !canOperate || Boolean(blockingCheckpoint)}>
                        发送
                      </button>
                    </div>
                  </div>
                </div>
                {showChatJump && (
                  <button type="button" className="chat-jump" onClick={jumpChatToLatest}>
                    {newWhileAway ? '有新内容 · 回到最新' : '回到最新'}
                  </button>
                )}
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
                      <DomainBand snap={snap} variant="run" />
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
                      <DomainBand snap={snap} variant="evidence" />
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
                      <ClaimContractCard snap={snap} />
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
                      <DomainBand snap={snap} variant="audit" />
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
                      </div>
                      <DomainBand snap={snap} variant="materials" />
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
          piInstalled={meta?.piInstalled}
          piCommand={meta?.piCommand}
        />
      )}
    </div>
  );
}

function MessageItem({
  message,
}: {
  message: Snapshot['messages'][number] & { thinkingCount?: number };
}) {
  const sender = message.sender === 'user' ? '您' : message.sender === 'system' ? 'AF' : message.role === 'main' ? '主 Agent' : roleLabel(message.role);
  return (
    <div className={`msg ${message.sender} agent-${message.role ?? 'unknown'}`}>
      <div className="msg-head">
        <span className="msg-role">{sender}</span>
        <span className="hint">{time(message.createdAt)}</span>
      </div>
      <div className="msg-body">
        {message.sender !== 'user' && (
          <ThinkingPanel
            text={message.thinking}
            label="思考过程"
            count={message.thinkingCount}
            // A turn that produced no answer is *only* reasoning: keep it open,
            // otherwise the bubble looks empty and the work seems to vanish.
            defaultOpen={!message.content.trim()}
          />
        )}
        {message.sender === 'user' ? message.content : <Markdown text={message.content} />}
      </div>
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
  const [downloadOpen, setDownloadOpen] = useState(false);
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
        <div className="download-control">
          <button className="btn" type="button" onClick={() => setDownloadOpen((open) => !open)} aria-haspopup="menu" aria-expanded={downloadOpen}>
            下载报告
          </button>
          {downloadOpen && (
            <div className="download-menu" role="menu">
              <a role="menuitem" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}`} target="_blank" rel="noreferrer" onClick={() => setDownloadOpen(false)}>
                <span>Markdown</span><small>.md</small>
              </a>
              <a role="menuitem" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}?format=pdf`} target="_blank" rel="noreferrer" onClick={() => setDownloadOpen(false)}>
                <span>PDF</span><small>.pdf</small>
              </a>
            </div>
          )}
        </div>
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
  const [preview, setPreview] = useState<{ artifact: Snapshot['artifacts'][number]; version: Snapshot['artifacts'][number]['versions'][number] } | null>(null);
  const [expandedIntermediate, setExpandedIntermediate] = useState(false);
  const groups = [
    {
      id: 'user',
      title: '用户上传',
      description: '你提供给 Agent 的原始材料，按版本保存。',
      items: snap.artifacts.filter((a) => a.kind === 'material'),
    },
    {
      id: 'intermediate',
      title: 'Agent 中间产物',
      description: '研究过程中抓取的公开资料和工作文件，可能仍在更新。',
      items: snap.artifacts.filter((a) => a.kind !== 'material' && a.kind !== 'report'),
    },
    {
      id: 'final',
      title: '最终交付',
      description: '通过验收后生成的报告与可交付文件。',
      items: snap.artifacts.filter((a) => a.kind === 'report'),
    },
  ];
  return (
    <div className="materials-view">
      <div className="hint materials-summary">
        共 {snap.artifacts.length} 个文件，分为用户上传、Agent 中间产物和最终交付。所有文件按版本保存并计算
        SHA-256；等级 A/B/C 描述来源权威性，由服务端按域名与文件类型判定，不由 Agent 声明。
      </div>
      {snap.artifacts.length === 0 && <div className="empty">尚未上传材料，Agent 也还没有生成中间文件。</div>}
      {groups.map((group) => (
        <section className={`material-group material-group-${group.id}`} key={group.id}>
          <div className="material-group-head">
            <div>
              <h3>{group.title}<span className="material-group-count">{group.items.length}</span></h3>
              <p className="hint">{group.description}</p>
            </div>
          </div>
          {group.items.length === 0 ? (
            <div className="empty small">{group.id === 'user' ? '还没有上传材料' : group.id === 'intermediate' ? '还没有生成中间产物' : '还没有生成最终报告'}</div>
          ) : (
            <>
            <div className="material-grid">
              {(group.id === 'intermediate' && !expandedIntermediate ? group.items.slice(0, 24) : group.items).map((artifact) => {
                const version = artifact.versions[artifact.versions.length - 1];
                if (!version) return null;
                return (
                  <div className="material clickable" key={artifact.id} role="button" tabIndex={0}
                    onClick={() => setPreview({ artifact, version })}
                    onKeyDown={(event) => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); setPreview({ artifact, version }); } }}>
                    <div className="material-topline">
                      <span className={`pill tone-${group.id === 'final' ? 'ok' : group.id === 'user' ? 'neutral' : 'info'}`}>{group.title}</span>
                      <AuthorityTag level={artifact.authority} />
                      <span className="hint">v{version.version}</span>
                    </div>
                    <div className="material-name">{artifact.name}</div>
                    <div className="hint material-meta">
                      {formatBytes(version.size)} · {new Date(version.createdAt).toLocaleString('zh-CN')}
                      {version.createdByRole ? ` · ${version.createdByRole === 'main' ? '主 Agent' : roleLabel(version.createdByRole)}` : ''}
                    </div>
                    <div className="material-actions">
                      <span className="hint mono">{version.digest.slice(0, 12)}…</span>
                      <a className="link" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}`} onClick={(event) => event.stopPropagation()}>下载</a>
                    </div>
                  </div>
                );
              })}
            </div>
            {group.id === 'intermediate' && group.items.length > 24 && (
              <button className="btn material-expand" onClick={() => setExpandedIntermediate((value) => !value)}>
                {expandedIntermediate ? '收起中间产物' : `显示全部 ${group.items.length} 个中间产物`}
              </button>
            )}
            </>
          )}
        </section>
      ))}
      {preview && <MaterialPreview snap={snap} artifact={preview.artifact} version={preview.version} onClose={() => setPreview(null)} />}
    </div>
  );
}

function formatBytes(size: number) {
  if (!Number.isFinite(size)) return '—';
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`;
  return `${(size / 1024 / 1024).toFixed(1)} MB`;
}

function MaterialPreview({ snap, artifact, version, onClose }: {
  snap: Snapshot;
  artifact: Snapshot['artifacts'][number];
  version: Snapshot['artifacts'][number]['versions'][number];
  onClose: () => void;
}) {
  const [text, setText] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const url = `/api/tasks/${snap.task.id}/artifacts/${version.id}?inline=1`;
  const mime = version.mime || '';
  const isText = mime.startsWith('text/') || /json|xml|javascript|csv|markdown/.test(mime) || /\.(md|txt|csv|json|html?|xml|log)$/i.test(artifact.name);
  const isPdf = mime === 'application/pdf' || /\.pdf$/i.test(artifact.name);
  const isImage = mime.startsWith('image/') || /\.(png|jpe?g|gif|webp)$/i.test(artifact.name);
  useEffect(() => {
    if (!isText) return;
    let cancelled = false;
    fetch(url)
      .then(async (response) => {
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        return response.text();
      })
      .then((value) => { if (!cancelled) setText(value); })
      .catch((err) => { if (!cancelled) setError(err.message); });
    return () => { cancelled = true; };
  }, [url, isText]);
  return (
    <div className="preview-backdrop" role="dialog" aria-modal="true" aria-label={`预览 ${artifact.name}`} onClick={onClose}>
      <div className="preview-modal" onClick={(event) => event.stopPropagation()}>
        <div className="preview-head">
          <div>
            <div className="preview-title">{artifact.name}</div>
            <div className="hint">v{version.version} · {formatBytes(version.size)} · {version.digest.slice(0, 16)}…</div>
          </div>
          <div className="preview-actions">
            <a className="btn" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}`}>下载原文件</a>
            <button className="btn" onClick={onClose}>关闭</button>
          </div>
        </div>
        <div className="preview-body">
          {isPdf ? (
            <iframe className="preview-frame" src={url} title={artifact.name} />
          ) : isImage ? (
            <img className="preview-image" src={url} alt={artifact.name} />
          ) : isText ? (
            error ? <div className="empty">无法预览：{error}</div> :
            text === null ? <div className="empty">正在加载…</div> :
            /\.md$/i.test(artifact.name) || mime.includes('markdown') ? <Markdown text={text} /> : <pre className="preview-text">{text}</pre>
          ) : (
            <div className="empty">此文件类型暂不支持内嵌预览，请下载后查看。</div>
          )}
        </div>
      </div>
    </div>
  );
}
function Login({
  meta,
  onLogin,
  onRegister,
  busy,
  error,
}: {
  meta: Meta | null;
  onLogin: (input: { username: string; password: string }) => void;
  onRegister: (input: { username: string; password: string; name?: string }) => void;
  busy: boolean;
  error: string | null;
}) {
  const [mode, setMode] = useState<'login' | 'register'>('login');
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [name, setName] = useState('');
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (mode === 'login') onLogin({ username: username.trim(), password });
    else onRegister({ username: username.trim(), password, name: name.trim() || undefined });
  };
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
        <div className="login-tabs" role="tablist" aria-label="登录或注册">
          <button type="button" role="tab" aria-selected={mode === 'login'} className={mode === 'login' ? 'active' : ''} onClick={() => setMode('login')}>登录</button>
          <button type="button" role="tab" aria-selected={mode === 'register'} className={mode === 'register' ? 'active' : ''} onClick={() => setMode('register')}>注册</button>
        </div>
        <h2>{mode === 'login' ? '登录工作台' : '创建本地账户'}</h2>
        {error && <div className="form-error">{error}</div>}
        <p className="hint">{mode === 'login' ? '使用你自己的账户继续；注册后的账户拥有本机全部任务与设置权限。' : '这是本地单用户部署，不需要邀请码或角色审批。'}</p>
        <form className="login-form" onSubmit={submit}>
          <label className="settings-field">
            <span>用户名</span>
            <input className="input" value={username} onChange={(event) => setUsername(event.target.value)} autoComplete="username" required minLength={2} maxLength={64} placeholder="例如 zhangsan" />
          </label>
          {mode === 'register' && (
            <label className="settings-field">
              <span>显示名称</span>
              <input className="input" value={name} onChange={(event) => setName(event.target.value)} maxLength={40} placeholder="例如 张三" />
            </label>
          )}
          <label className="settings-field">
            <span>密码</span>
            <input className="input" type="password" value={password} onChange={(event) => setPassword(event.target.value)} autoComplete={mode === 'login' ? 'current-password' : 'new-password'} required minLength={6} placeholder="至少 6 个字符" />
          </label>
          <button className="btn primary block" type="submit" disabled={busy || !username.trim() || password.length < 6}>
            {busy ? '请稍候…' : mode === 'login' ? '登录' : '注册并进入'}
          </button>
        </form>
        <div className="login-foot hint">
          场景 {meta?.scenario ? `${meta.scenario.id}@${meta.scenario.version}` : '尚未初始化'} · 运行时 {meta?.piMode}
        </div>
      </div>
    </div>
  );
}
