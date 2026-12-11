import { ExecutionWorkspace } from './ExecutionWorkspace';
import { ReportDownload } from './ReportDownload';
import { DeliveryWorkspace } from './DeliveryWorkspace';
import { AuditWorkspace } from './AuditWorkspace';
import { MaterialsWorkspace } from './MaterialsWorkspace';
import { AgentConversations } from './AgentConversations';
import { AgentColorsContext, useAgentIdentity, type AgentDisplayColors } from './agent-identity';
import { AgentLabel } from './AgentLabel';
import { memo, useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import {
  createTask,
  getMeta,
  getSession,
  getTask,
  getTaskScenarioRevisions,
  login,
  logout,
  register,
  deleteTask,
  confirmReport,
  sendMessage,
  stopTask,
  recoverTask,
  resumeStoppedTask,
  uploadMaterial,
} from './api';
import type { Meta, ScenarioRevision, Session, Snapshot, TaskView } from './types';
import { SettingsWorkspace } from './settings/SettingsWorkspace';
import { currentReport } from './report-review';
import { ReportReviewPanel } from './ReportReviewPanel';
import { Markdown } from './Markdown';
import { buildChatItems, type ChatItem } from './thinking';
import { mergeMessages } from './conversation';
import { Icon } from './settings/Icon';
import {
  ThinkingPanel,
  RequestCard,
  UsageBar,
  dateTime,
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
  { id: 'evidence', name: '交付与依据' },
  { id: 'audit', name: '审计' },
  { id: 'materials', name: '材料' },
];

const COLLAPSED_KEY = 'af.sidebar.collapsed';

export default function App() {
  const [meta, setMeta] = useState<Meta | null>(null);
  const [savedAgentColors, setSavedAgentColors] = useState<AgentDisplayColors>();
  const [session, setSession] = useState<Session | null>(null);
  const [booting, setBooting] = useState(true);
  const [taskId, setTaskId] = useState<string | null>(() => new URLSearchParams(location.search).get('task'));
  const [loaded, setSnap] = useState<TaskView | null>(null);
  const snap = loaded?.task.id === taskId ? loaded : null;
  const [auditDeliveryFocus,setAuditDeliveryFocus] = useState<{taskId:string;version:string;section?:number;token:number}>();
  const [tab, setTab] = useState<Tab>('chat');
  const [showAllTasks, setShowAllTasks] = useState(false);
  const [chatView, setChatView] = useState<'timeline' | 'agents'>('timeline');
  const [composerExpanded, setComposerExpanded] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [composer, setComposer] = useState('');
  const [targetRole, setTargetRole] = useState('main');
  const [mention, setMention] = useState<{ start: number; query: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmingReport, setConfirmingReport] = useState(false);
  const confirmInFlight = useRef(false);
  const [sendingMessage, setSendingMessage] = useState(false);
  const [stoppingTaskId, setStoppingTaskId] = useState<string | null>(null);
  const stopInFlight = useRef(new Set<string>());
  const [supersededReport, setSupersededReport] = useState<{ taskId: string; versionId: string } | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [newTaskOpen, setNewTaskOpen] = useState(false);
  const [newTaskTitle, setNewTaskTitle] = useState('');
  const [newTaskRevision, setNewTaskRevision] = useState<{ id: string; name: string; version: string } | null>(null);
  const [rerunningWithCurrentConfig, setRerunningWithCurrentConfig] = useState(false);
  const [scenarioRevisions, setScenarioRevisions] = useState<ScenarioRevision[]>([]);
  const [rerunRevisionId, setRerunRevisionId] = useState('');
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
  const refreshActive = useRef<(id: string) => void>(() => {});
  const chatRef = useRef<HTMLDivElement | null>(null);
  const chatStickRef = useRef(true);
  const chatSignalRef = useRef(0);
  const programmaticScrollRef = useRef(0);
  // Expanding an old message or selecting text is a deliberate interaction:
  // do not yank the viewport back to the bottom right after it.
  const userHoldRef = useRef(0);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const activeTaskRef = useRef(taskId);
  activeTaskRef.current = taskId;
  const scheduleRefresh = useCallback((id: string) => refreshActive.current(id), []);
  const chatScope = loaded?.task.id !== taskId || tab === 'chat';
  const taskViewScope = chatScope ? true : tab === 'evidence' ? 'summary' : tab === 'run' ? 'run' : tab === 'audit' || tab === 'materials' ? 'summary' : 'detail';
  const detailCache = useRef<Snapshot | null>(null);
  // Keep a small LRU of recently visited task chat snapshots so switching back
  // renders immediately while the background refresh validates the latest cursor.
  const chatCache = useRef(new Map<string, TaskView>());
  const pendingMessageDeltas = useRef(new Map<string, Snapshot['messages'][number]>());
  const refreshOnReconnect = useRef<() => void>(() => {});
  const [visibleLimit, setVisibleLimit] = useState(120);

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
    const url = new URL(location.href);
    if (taskId) url.searchParams.set('task', taskId); else url.searchParams.delete('task');
    history.replaceState(null, '', url);
    if (!taskId || !session) return;
    setError(null);
    chatStickRef.current = true;
    setShowChatJump(false);
    setNewWhileAway(false);
    setTab('chat');
    setTargetRole('main');
    setMention(null);
    setVisibleLimit(120);
    const cached = chatCache.current.get(taskId);
    if (cached) setSnap(cached);
  }, [taskId, session?.user.id]);

  // One live subscription per task. Switching tabs changes the HTTP projection,
  // not the event stream; reconnects trigger a fresh read without delaying initial paint.
  useEffect(() => {
    if (!taskId || !session) return;
    let active = true;
    let sawInitialReady = false;
    pendingMessageDeltas.current.clear();
    const source = new EventSource(`/api/tasks/${taskId}/events?mode=live`);
    source.addEventListener('ready', () => {
      if (!active) return;
      if (sawInitialReady) {
        refreshOnReconnect.current();
      } else {
        sawInitialReady = true;
      }
    });
    source.addEventListener('af.event', () => { if (active) scheduleRefresh(taskId); });
    // The server sends `resync` when its broadcast dropped events. The cursor
    // is advisory; authoritative state always comes from a fresh read.
    source.addEventListener('resync', () => { if (active) refreshOnReconnect.current(); });
    source.addEventListener('message.delta', event => {
      if (!active || activeTaskRef.current !== taskId) return;
      try {
        const { message } = JSON.parse((event as MessageEvent).data);
        if (message) {
          const prior = pendingMessageDeltas.current.get(message.id);
          if (!prior || (message.revision ?? 0) >= (prior.revision ?? 0)) pendingMessageDeltas.current.set(message.id, message);
          setSnap(prev => prev?.task.id === taskId
            ? { ...prev, messages: mergeMessages(prev.messages, [message]) } : prev);
        }
      } catch { /* reconnect refresh recovers persisted tokens */ }
    });
    return () => { active = false; source.close(); };
  }, [taskId, session?.user.id, scheduleRefresh]);

  useEffect(() => {
    if (!taskId || !session) return;
    const controller = new AbortController();
    const { signal } = controller;
    const current = () => !signal.aborted && activeTaskRef.current === taskId;
    let timer = 0;
    let inFlight = false;
    let dirty = false;
    const refresh = async () => {
      if (!current()) return;
      if (inFlight) { dirty = true; return; }
      inFlight = true;
      try {
        const next = await getTask(taskId, taskViewScope, signal);
        if (!current()) return;
        // Only reuse data from the identical task revision. A graph projection
        // must never be mistaken for the complete evidence or audit projection.
        const cached = detailCache.current;
        const sameRevision = cached?.task.id === taskId && cached.cursor === next.cursor;
        if (next.view !== 'chat' && !(sameRevision && next.view === 'run' && cached.view !== 'run')) {
          detailCache.current = next;
        }
        const view = next.view === 'chat' && sameRevision
          ? { ...cached, ...next, plan: cached.plan, view: cached.view } : next;
        const deltas = [...pendingMessageDeltas.current.values()];
        pendingMessageDeltas.current.clear();
        setSnap(prev => {
          if (prev?.task.id === taskId && prev.cursor > next.cursor) return prev;
          const merged = {
            ...view,
            messages: mergeMessages(
              prev?.task.id === taskId ? prev.messages : [],
              [...next.messages, ...deltas],
            ),
          };
          chatCache.current.delete(taskId);
          chatCache.current.set(taskId, merged);
          if (chatCache.current.size > 12) {
            const oldest = chatCache.current.keys().next().value;
            if (oldest) chatCache.current.delete(oldest);
          }
          return merged;
        });
        setSession(prev => prev ? {
          ...prev, tasks: prev.tasks.map(task => task.id === taskId && task.updatedAt <= next.task.updatedAt ? {
            ...task, title: next.task.title, status: next.task.status, updatedAt: next.task.updatedAt,
          } : task),
        } : prev);
        setError(null);
      } catch (err: any) {
        if (current()) setError(err.message ?? '加载失败');
      } finally {
        inFlight = false;
        if (dirty && current()) { dirty = false; schedule(); }
      }
    };
    const schedule = () => {
      if (!current() || timer) return;
      timer = window.setTimeout(() => { timer = 0; void refresh(); }, 220);
    };
    refreshActive.current = id => { if (id === taskId) schedule(); };
    refreshOnReconnect.current = () => { void refresh(); };
    // Fetch immediately on task/tab switch in parallel with EventSource instead
    // of blocking behind the SSE handshake or a 350ms fallback timer.
    void refresh();
    return () => {
      controller.abort();
      window.clearTimeout(timer);
      refreshActive.current = () => {};
      refreshOnReconnect.current = () => {};
    };
  }, [taskId, session?.user.id, taskViewScope]);


  useEffect(() => {
    setScenarioRevisions([]);
    setRerunRevisionId('');
  }, [taskId]);

  const chatSignal =
    (snap?.messages.length ?? 0) +
    (snap?.requests.length ?? 0) +
    (snap?.executions.length ?? 0) +
    (snap?.artifacts.length ?? 0) +
    (snap?.messages.reduce((sum, message) => sum + message.content.length + (message.thinking?.length ?? 0), 0) ?? 0) +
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
    if (tab !== 'chat' || chatView !== 'timeline') return;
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
  }, [tab, taskId, chatView, scrollToLatest]);

  useEffect(() => {
    if (tab !== 'chat' || chatView !== 'timeline') return;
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
  }, [chatSignal, tab, chatView, scrollToLatest]);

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
    const stick = chatView === 'timeline' ? distance <= 80 : element.scrollTop <= 48;
    // While streaming we set scrollTop every frame, which fires scroll events of
    // its own. Only treat them as the reader's intent when a real gesture
    // (wheel / pointer / touch / key) happened just before.
    const gesture = Date.now() - userHoldRef.current < 600;
    if (!gesture && Date.now() - programmaticScrollRef.current < 200) {
      return;
    }
    chatStickRef.current = stick;
    if (!stick) setComposerExpanded(false);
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
    detailCache.current = null;
    chatCache.current.clear();
  };



  const doCreateTask = async () => {
    setBusy(true);
    try {
      const title = newTaskTitle.trim() || `新任务 ${new Date().toLocaleDateString('zh-CN')}`;
      const created = await createTask(title, '用户将在对话中说明任务需求。', newTaskRevision?.id);
      setTaskId(created.task.id);
      setSnap(created);
      setNewTaskOpen(false);
      setNewTaskTitle('');
      setNewTaskRevision(null);
      setTab('chat');
      await reloadSession();
      setNotice('任务已创建，请描述需求或上传材料。');
    } catch (err: any) {
      setError(`创建任务失败：${err.message}`);
    } finally {
      setBusy(false);
    }
  };

  // Publishing can happen in another tab while this workbench stays open.
  useEffect(() => {
    if (!session) return;
    const update = () => { void getMeta().then(setMeta).catch(() => undefined); };
    update();
    window.addEventListener('focus', update);
    const timer = window.setInterval(update, 30000);
    return () => { window.removeEventListener('focus', update); window.clearInterval(timer); };
  }, [session?.user?.id, newTaskOpen]);

  const doRerunWithRevision = async (revisionId?: string) => {
    if (!snap || !meta?.scenario) return;
    const originalRequest = snap.messages.find((message) => message.sender === 'user')?.content?.trim()
      || snap.task.goal;
    if (!originalRequest) return;
    const uploadedMaterials = snap.artifacts.filter((artifact) => artifact.kind === 'material').length;
    setRerunningWithCurrentConfig(true);
    try {
      const selectedRevision = scenarioRevisions.find((revision) => revision.revisionId === revisionId);
      const versionLabel = selectedRevision
        ? `业务场景 ${selectedRevision.revisionId}`
        : '当前业务场景';
      const created = await createTask(
        `${snap.task.title}（${selectedRevision ? '指定业务场景版本' : '当前业务场景'}）`,
        originalRequest,
        revisionId,
        snap.task.id,
      );
      setTaskId(created.task.id);
      setSnap(created);
      setTab('chat');
      await reloadSession();
      if (uploadedMaterials > 0) {
        setComposer(originalRequest);
        setNotice(`已按${versionLabel}创建新案例。请重新上传原案例的 ${uploadedMaterials} 份材料后发送需求，避免缺少材料时自动执行。原任务保留。`);
      } else {
        await sendMessage(created.task.id, originalRequest);
        setNotice(`已按${versionLabel} ${created.scenario?.version || meta.scenario.version}启动新案例。原任务及其冻结版本仍保留。`);
      }
    } catch (err: any) {
      setError(`按所选业务场景版本重跑失败：${err.message}`);
    } finally {
      setRerunningWithCurrentConfig(false);
    }
  };

  const doDelete = async (targetTaskId: string) => {
    if (!window.confirm('删除后任务、对话、报告、材料和审计记录都会被永久删除，确认删除？')) return;
    setBusy(true);
    try {
      await deleteTask(targetTaskId);
      chatCache.current.delete(targetTaskId);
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
    if (!snap || !composer.trim() || busy || !canOperate || blockingCheckpoint || showStop || taskStopped) return;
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

  const doResumeTask = async () => {
    if (!snap || busy || !snap.access.permissions.includes('operate')) return;
    const resumingTaskId = snap.task.id;
    setBusy(true);
    setError(null);
    try {
      if (snap.task.status === 'STOPPED') await resumeStoppedTask(resumingTaskId);
      else await recoverTask(resumingTaskId);
      scheduleRefresh(resumingTaskId);
      await reloadSession();
      setNotice('已继续任务，已完成的内容会保留并复用；若已有交付，将回到相应的复核或完成状态。');
    } catch (err: any) {
      setError(err.message);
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

  const doStop = async () => {
    if (!snap || !canStop || !showStop || taskStopping || stopInFlight.current.has(snap.task.id)) return;
    const stoppedTaskId = snap.task.id;
    stopInFlight.current.add(stoppedTaskId);
    setStoppingTaskId(stoppedTaskId);
    setError(null);
    try {
      await stopTask(stoppedTaskId);
      detailCache.current = null;
      setSnap(prev => prev?.task.id === stoppedTaskId
        ? { ...prev, task: { ...prev.task, status: 'STOPPED' } } : prev);
      scheduleRefresh(stoppedTaskId);
      if (activeTaskRef.current === stoppedTaskId) setNotice('任务已停止，已完成的内容和记录已保留。');
      await reloadSession();
    } catch (err: any) {
      if (activeTaskRef.current === stoppedTaskId) setError(`停止失败：${err.message}。请重试。`);
    } finally {
      stopInFlight.current.delete(stoppedTaskId);
      setStoppingTaskId(current => current === stoppedTaskId ? null : current);
    }
  };

  const confirmVersion = async (versionId: string, roundScoped: boolean) => {
    if (!snap || !versionId || busy || confirmInFlight.current) return;
    // The live review card only confirms the current round's target; the
    // delivery catalog can confirm any outcome still waiting for review,
    // including one produced in an earlier round.
    if (roundScoped && !showReportReview) return;
    if (!window.confirm(roundScoped ? '确认你已复核这份报告？确认后任务标记为已交付。' : '确认这份交付已复核无误？')) return;
    const confirmingTaskId = snap.task.id;
    confirmInFlight.current = true;
    setConfirmingReport(true);
    setBusy(true);
    setError(null);
    try {
      const receipt = await confirmReport(confirmingTaskId, versionId);
      // An in-flight refresh or task switch must not replace newer data with
      // this receipt, nor turn a lightweight confirmation into a full reload.
      detailCache.current = null;
      setSnap(prev => !prev || prev.task.id !== confirmingTaskId || prev.cursor > receipt.cursor ? prev : {
        ...prev, cursor: receipt.cursor, task: { ...prev.task, ...receipt.task },
        reportReview: receipt.reportReview,
      });
      setSession(prev => prev ? { ...prev, tasks: prev.tasks.map(task =>
        task.id === confirmingTaskId && task.updatedAt <= receipt.task.updatedAt ? { ...task, ...receipt.task } : task,
      ) } : prev);
      if (activeTaskRef.current === confirmingTaskId) {
        setNotice(roundScoped && receipt.reportReview?.state === 'confirmed' && receipt.reportReview.versionId === versionId
          ? '报告已确认复核，任务标记为已交付。后续仍可继续追问或要求修改。'
          : '确认已保存，这份交付已记录为已确认。');
        scheduleRefresh(confirmingTaskId);
      }
    } catch (err: any) {
      if (activeTaskRef.current === confirmingTaskId) {
        setError(err.message);
        scheduleRefresh(confirmingTaskId);
      }
    } finally {
      confirmInFlight.current = false;
      setConfirmingReport(false);
      setBusy(false);
    }
  };
  const doConfirmReport = () => { void confirmVersion(latestReportVersion?.id ?? '', true); };
  const doConfirmDelivery = (versionId: string) => { void confirmVersion(versionId, false); };

  const chatItems = useMemo(() => snap ? buildChatItems(snap.messages, snap.requests) : [],
    [snap?.messages, snap?.requests]);

  if (booting) return <div className="boot">正在连接 AF…</div>;
  if (!session) return <Login meta={meta} onLogin={doLogin} onRegister={doRegister} busy={busy} error={error} onClearError={() => setError(null)} />;

  const visibleTasks = showAllTasks
    ? session.tasks
    : session.tasks.filter((task) => !meta?.scenario || task.scenarioId === meta.scenario.id);
  const tasks = visibleTasks;
  const canCreate = session.user.permissions.includes('task:create');
  const canOperate = snap?.access.permissions.includes('operate') ?? false;
  const canStop = snap?.access.permissions.includes('stop') ?? false;
  const taskStopped = snap?.task.status === 'STOPPED';
  const taskStopping = Boolean(snap && (stoppingTaskId === snap.task.id || snap.task.status === 'STOPPING'));
  const hasRunningExecution = Boolean(snap?.executions.some(execution => execution.runState === 'RUNNING'));
  // Judge in-flight work by the server-normalized stage, not the raw status:
  // an execution reworked in an earlier round keeps status='REWORK' forever
  // even though a newer generation replaced it (stage REWORKED / SUPERSEDED).
  const hasOpenWork = Boolean(snap && (
    hasRunningExecution
    || (snap.plan?.nodes ?? []).some(node => !['DONE', 'CANCELLED', 'SKIPPED', 'STALE'].includes(node.status))
    || snap.executions.some(execution => execution.role !== 'main'
      && !['COMPLETED', 'REWORKED', 'SKIPPED', 'SUPERSEDED', 'BLOCKED', 'MAIN_PAUSED'].includes(execution.stage))
  ));
  const showStop = Boolean(snap && !taskStopped && (taskStopping
    || (snap.task.status === 'ACTIVE' && hasOpenWork)
    || (snap.task.status !== 'DELIVERED' && hasRunningExecution)));
  const deliveryBlocker = snap?.executions.find((execution) => execution.stage === 'DELIVERY_BLOCKED');
  const dispatchBlocker = snap?.executions.find((execution) => execution.stage === 'DISPATCH_BLOCKED');
  const canAnswer = snap?.access.permissions.includes('answer') ?? false;
  const renderChatItem = (item: ChatItem) => item.type === 'request'
    ? <RequestCard key={item.data.id} request={item.data} taskId={snap!.task.id} onChanged={() => scheduleRefresh(snap!.task.id)} canAnswer={canAnswer} />
    : <MessageItem key={`${item.type}:${item.data.id}`} taskId={snap!.task.id} item={item} />;
  const pendingRequests = snap?.requests.filter((r) => r.status === 'PENDING') ?? [];
  const internalAttention = (snap?.executions ?? []).filter(
    (e) => e.role !== 'main' && ['AWAITING_REVIEW', 'FAILED', 'STALLED'].includes(e.stage),
  );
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
  const requestReportChange = (context?: string) => {
    if (context) setComposer(`请修改${context}：\n`);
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
    <AgentColorsContext.Provider value={savedAgentColors ?? meta?.agentDisplayColors ?? {}}>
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
                      <span className={`pill tone-${task.id === snap?.task.id && dispatchBlocker ? 'bad' : statusTone(task.status)}`}>{task.id === snap?.task.id && dispatchBlocker ? '提交受阻' : label(task.status)}</span>
                      <span
                        className="task-time"
                        title={`创建于 ${new Date(task.createdAt).toLocaleString('zh-CN', { hour12: false })}`}
                      >
                        {dateTime(task.createdAt)}
                      </span>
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

        {!snap && taskId ? (
          <div className="welcome" role="status">
            <h1>{tasks.find(task => task.id === taskId)?.title ?? '任务对话'}</h1>
            {error ? <button className="btn" onClick={() => scheduleRefresh(taskId)}>重新加载</button> : <p>正在加载对话…</p>}
          </div>
        ) : !snap ? (
          <div className="welcome">
            <button className="btn mobile-welcome-nav" onClick={() => { setSidebarCollapsed(false); setMobileNav(true); }}>打开任务列表与设置</button>
            <div className="welcome-mark">AF</div>
            <h1>开始一项企业研究任务</h1>
            <p>选择左侧任务，或新建任务，在主对话中描述需求、上传材料。</p>
            <button
              className="btn primary"
              onClick={() => setNewTaskOpen(true)}
              disabled={!canCreate}
              title={meta?.readiness && !meta.readiness.canCreateBusinessTask ? '请先在设置 → 业务场景中完成建设并应用' : undefined}
            >
              ＋ 新建任务
            </button>
          </div>
        ) : (
          <>
            {meta?.scenario?.revisionId && snap.task.scenarioRevisionId && meta.scenario.revisionId !== snap.task.scenarioRevisionId && (
              <div className="config-revision-notice" role="status">
                <div>
                  <strong>当前任务使用历史业务场景版本</strong>
                  <span>任务版本 {snap.scenario.version} · 当前生效 {meta.scenario.version}。任务创建时绑定的版本和设置可在业务场景的版本历史中追溯。</span>
                  {snap.artifacts.some((artifact) => artifact.kind === 'material') && (
                    <small>重跑会复制原始需求，上传材料需重新添加。</small>
                  )}
                </div>
                <button className="btn compact" onClick={() => void doRerunWithRevision()} disabled={rerunningWithCurrentConfig}>
                  {rerunningWithCurrentConfig ? '正在启动…' : '按当前业务场景重跑此案例'}
                </button>
              </div>
            )}
            <header className="task-header">
              <div className="task-heading">
                <button className="icon-button mobile-menu" onClick={() => { setSidebarCollapsed(false); setMobileNav(true); }} title="打开任务列表" aria-expanded={mobileNav}>☰</button>
                <div>
                  <div className="task-title-row">
                    <h1>{snap.task.title}</h1>
                    <span className={`pill tone-${dispatchBlocker ? 'bad' : statusTone(snap.task.status)}`}>{dispatchBlocker ? '提交受阻' : label(snap.task.status)}</span>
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
                    {item.id === 'chat' && pendingRequests.length > 0 && <span className="tab-count warn">{pendingRequests.length}</span>}
                  </button>
                ))}
              </nav>
            </header>

            {deliveryBlocker && (
              <div className="config-revision-notice" role="alert">
                <div><strong>报告生成受阻，已停止重复尝试</strong><span>{deliveryBlocker.error}</span></div>
                <button className="btn primary" onClick={() => void doResumeTask()} disabled={busy || !canOperate}>
                  {busy ? '正在恢复…' : '修复后继续'}
                </button>
              </div>
            )}
            {dispatchBlocker && (
              <div className="config-revision-notice" role="alert">
                <div>
                  <strong>任务停在结果提交阶段</strong>
                  <span>{dispatchBlocker.error}</span>
                </div>
                <button className="btn primary" onClick={() => void doResumeTask()} disabled={busy || !canOperate}>
                  {busy ? '正在恢复…' : '从中断处继续'}
                </button>
              </div>
            )}

            {snap.scenario.definition && (
              <details className="task-scenario-audit" onToggle={(event) => {
                if (event.currentTarget.open && scenarioRevisions.length === 0) {
                  void getTaskScenarioRevisions(snap.task.id).then(({ revisions }) => {
                    setScenarioRevisions(revisions);
                    setRerunRevisionId(snap.task.scenarioRevisionId ?? '');
                  }).catch((err: any) => setError(`读取业务场景版本列表失败：${err.message}`));
                }
              }}>
                <summary>查看任务绑定的业务场景版本 {snap.scenario.version}</summary>
                <div className="task-scenario-audit-body">
                  <p><strong>{snap.scenario.definition.business.name}</strong> · 保存于 {new Date(snap.scenario.definition.createdAt).toLocaleString()} · 保存人 {snap.scenario.definition.actorId}</p>
                  <dl>
                    <div><dt>业务目标</dt><dd>{snap.scenario.definition.business.goal || '未填写'}</dd></div>
                    <div><dt>业务范围</dt><dd>{snap.scenario.definition.business.scope || '未填写'}</dd></div>
                    <div><dt>范围外事项</dt><dd>{snap.scenario.definition.business.outOfScope || '未填写'}</dd></div>
                    <div><dt>交付物</dt><dd>{snap.scenario.definition.business.deliverables || '未填写'}</dd></div>
                    <div><dt>角色、职责与工具</dt><dd>{snap.scenario.definition.roles.map((role) => `${role.name || role.id}：${role.description || role.whenToUse || '未填写'}；工具 ${role.tools.join('、') || '无'}；模型 ${role.modelProfile || '项目默认'}`).join('；')}</dd></div>
                    <div><dt>交付章节与要求</dt><dd>{snap.scenario.definition.delivery.sections.map((section) => `${section.title}：${section.requirement}`).join('；') || '未定义'}</dd></div>
                    <div><dt>交付指引</dt><dd>{snap.scenario.definition.delivery.instructions || snap.scenario.definition.delivery.summary || '未填写'}{snap.scenario.definition.delivery.evidenceRequired ? '；要求证据引用' : ''}</dd></div>
                    <div><dt>知识条目</dt><dd>{snap.scenario.definition.knowledgeCount}</dd></div>
                    <div><dt>版本摘要</dt><dd><code>{snap.scenario.definition.digest}</code></dd></div>
                  </dl>
                  {snap.scenario.definition.gaps.length > 0 && <p className="task-scenario-audit-gaps">登记缺口：{snap.scenario.definition.gaps.join('；')}</p>}
                  <div className="task-scenario-rerun">
                    <label>
                      重跑版本
                      <select value={rerunRevisionId} onChange={(event) => setRerunRevisionId(event.target.value)}>
                        {scenarioRevisions.map((revision) => (
                          <option key={revision.revisionId} value={revision.revisionId}>
                            {revision.revisionId === meta?.scenario?.revisionId ? '当前生效 · ' : ''}{revision.business.name || revision.scenarioId} · {revision.revisionId}
                          </option>
                        ))}
                      </select>
                    </label>
                    <button className="btn" disabled={!canCreate || !rerunRevisionId || rerunningWithCurrentConfig} onClick={() => void doRerunWithRevision(rerunRevisionId)}>
                      {rerunningWithCurrentConfig ? '正在启动…' : '按此版本重跑此案例'}
                    </button>
                    {snap.artifacts.some((artifact) => artifact.kind === 'material') && <small>重跑会保留原任务；原任务材料需重新上传。</small>}
                  </div>
                </div>
              </details>
            )}

            {tab === 'chat' && (
              <div className="chat-layout">
                <div className="chat-view-switch" role="group" aria-label="对话视图">
                  <span className="hint">查看方式</span>
                  <button className={`btn ${chatView === 'timeline' ? 'primary' : ''}`} aria-pressed={chatView === 'timeline'} onClick={() => setChatView('timeline')}>时间顺序</button>
                  <button className={`btn ${chatView === 'agents' ? 'primary' : ''}`} aria-pressed={chatView === 'agents'} onClick={() => {
                    chatStickRef.current = false;
                    setComposerExpanded(false);
                    userHoldRef.current = Date.now();
                    setChatView('agents');
                    requestAnimationFrame(() => { if (chatRef.current) chatRef.current.scrollTop = 0; });
                  }}>按角色查看</button>
                </div>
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
                  <div className={`chat-stream${chatView === 'agents' ? ' chat-stream-agents' : ''}`}>
                    {chatView === 'timeline' ? (
                      <>
                        {chatItems.length > visibleLimit && (
                          <div className="chat-load-more" style={{ textAlign: 'center', padding: '8px 0' }}>
                            <button
                              type="button"
                              className="btn compact"
                              onClick={() => setVisibleLimit((n) => n + 150)}
                            >
                              显示更早记录（还有 {chatItems.length - visibleLimit} 条）
                            </button>
                          </div>
                        )}
                        {(chatItems.length > visibleLimit
                          ? chatItems.slice(chatItems.length - visibleLimit)
                          : chatItems
                        ).map(renderChatItem)}
                      </>
                    ) : (
                      <AgentConversations key={snap.task.id} snap={snap} items={chatItems} renderItem={renderChatItem} />
                    )}

                    {showReportReview && latestReport && latestReportVersion && (
                      <ReportReviewCard
                        snap={snap}
                        reviewer={reviewer}
                        report={latestReport}
                        version={latestReportVersion}
                        busy={busy}
                        confirming={confirmingReport}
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

                    {chatItems.length === 0 && pendingRequests.length === 0 && !latestReport && internalAttention.length === 0 && (
                      <div className="empty chat-empty">
                        {blockingCheckpoint ? '请先处理待确认事项。' : '描述你的需求，或上传材料后让主 Agent 开始。'}
                      </div>
                    )}
                  </div>
                </div>

                <div className={`composer-dock${composerExpanded ? '' : ' is-collapsed'}`}>
                  {!composerExpanded ? (
                    <div className="composer-compact" aria-label="对话操作">
                      <span className="composer-compact-state">
                        {taskStopped ? '任务已停止' : !canOperate ? '只读' : blockingCheckpoint ? '有待确认事项' : ''}
                      </span>
                      {showChatJump && chatView === 'timeline' && (
                        <button type="button" className="btn composer-jump" onClick={jumpChatToLatest}>回到最新</button>
                      )}
                      {showStop && (
                        <button type="button" className="btn danger" onClick={doStop} disabled={!canStop || taskStopping} title="停止当前任务">
                          {taskStopping ? '停止中…' : '停止'}
                        </button>
                      )}
                      {taskStopped && canOperate && (
                        <button type="button" className="btn primary" onClick={() => void doResumeTask()} disabled={busy}>
                          {busy ? '正在继续…' : '继续任务'}
                        </button>
                      )}
                      {!taskStopped && canOperate && !blockingCheckpoint && (
                        <button type="button" className="btn composer-open" aria-expanded="false" aria-controls="task-composer" onClick={() => {
                          setComposerExpanded(true);
                          requestAnimationFrame(() => composerRef.current?.focus());
                        }}>写消息</button>
                      )}
                      {blockingCheckpoint && <span className="hint">请在对话中的确认事项卡片里答复。</span>}
                    </div>
                  ) : (
                  <div className="composer">
                    {taskStopped && <div className="hint" role="status">任务已停止，已有成果保留。{canOperate && <button className="btn" onClick={() => void doResumeTask()} disabled={busy}>{busy ? '正在继续…' : '继续任务'}</button>}</div>}
                    {blockingCheckpoint && (
                      <div className="banner info composer-banner">
                        请先完成上方「{blockingCheckpoint.title}」确认卡，再发送需求。
                      </div>
                    )}
                    {!canOperate && <div className="hint">当前身份只读：不能发送消息或上传材料。</div>}
                    {targetRole !== 'main' && (
                      <div className="composer-target">
                        <AgentLabel role={targetRole}>发送给：{roleLabel(targetRole)}</AgentLabel>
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
                              <AgentLabel role={role}>{label}</AgentLabel>
                              <small>{role}</small>
                            </button>
                          ))}
                        </div>
                      )}
                      <textarea
                        id="task-composer"
                        ref={composerRef}
                        value={composer}
                        rows={2}
                        disabled={Boolean(blockingCheckpoint) || taskStopped || taskStopping}
                        placeholder={taskStopped ? '任务已停止' : blockingCheckpoint ? '请先处理上方待确认事项…'
                          : showStop ? '任务执行中，可先编辑补充要求…' : '描述需求、补充要求；输入 @ 可指定子 Agent…'}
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
                      <button type="button" className="btn composer-close" aria-expanded="true" aria-controls="task-composer" onClick={() => {
                        setComposerExpanded(false);
                        composerRef.current?.blur();
                      }}>收起</button>
                      <label className={`btn upload ${canOperate ? '' : 'disabled'}`}>
                        上传材料
                        <input type="file" multiple hidden disabled={!canOperate} onChange={(e) => void doUpload(e.target.files)} />
                      </label>
                      <button type="button" className={`btn composer-submit ${showStop ? 'danger' : 'primary'}`}
                        onClick={showStop ? doStop : doSend}
                        disabled={showStop ? !canStop || taskStopping : busy || !composer.trim() || !canOperate || Boolean(blockingCheckpoint) || taskStopped}
                        aria-busy={taskStopping}
                        title={showStop ? canStop ? '停止当前任务，保留已完成的内容和记录' : '当前账号没有停止任务的权限' : undefined}>
                        {taskStopping ? '停止中…' : showStop ? '停止' : taskStopped ? '已停止' : sendingMessage ? '发送中…' : '发送'}
                      </button>
                    </div>
                  </div>
                  )}
                </div>
                {showChatJump && composerExpanded && chatView === 'timeline' && (
                  <button type="button" className="chat-jump" onClick={jumpChatToLatest}>
                    {newWhileAway ? '有新内容 · 回到最新' : '回到最新'}
                  </button>
                )}
              </div>
            )}

            <DeliveryWorkspace key={`delivery:${session.user.id}:${snap.task.id}:${auditDeliveryFocus?.taskId===snap.task.id?auditDeliveryFocus.token:0}`} focus={auditDeliveryFocus?.taskId===snap.task.id?auditDeliveryFocus:undefined} snap={snap} active={tab === 'evidence'} canOperate={canOperate} busy={busy || sendingMessage} confirming={confirmingReport}
              onConfirm={doConfirmDelivery} onRevise={requestReportChange} onQuestions={() => setTab('chat')} onAudit={() => setTab('audit')} onMaterials={() => setTab('materials')} onExecution={() => setTab('run')} />

            <AuditWorkspace key={`audit:${session.user.id}:${snap.task.id}`} snap={snap} active={tab === 'audit'} onDelivery={(version,section) => { setAuditDeliveryFocus({taskId:snap.task.id,version:version||'',section,token:Date.now()});setTab('evidence'); }} onExecution={() => setTab('run')} onQuestions={() => setTab('chat')} />
            <MaterialsWorkspace key={`materials:${session.user.id}:${snap.task.id}`} snap={snap} active={tab === 'materials'} onDelivery={(version,section)=>{setAuditDeliveryFocus({taskId:snap.task.id,version:version||'',section,token:Date.now()});setTab('evidence');}} onQuestions={()=>setTab('chat')} onRefresh={()=>scheduleRefresh(snap.task.id)} />
            <ExecutionWorkspace key={`execution:${session.user.id}:${snap.task.id}`} snap={snap} active={tab === 'run'} reviewer={reviewer} onQuestions={() => setTab('chat')}
              reviewPanel={snap.view !== 'chat' && <ReportReviewPanel snap={snap} reviewer={reviewer} confirming={confirmingReport} busy={busy || sendingMessage} canOperate={canOperate && showReportReview}
                onConfirm={doConfirmReport} onRequestChange={requestReportChange} onEvidence={() => setTab('evidence')} />} />

          </>
        )}
      </main>

      {newTaskOpen && (
        <NewTaskDialog
          title={newTaskTitle}
          setTitle={setNewTaskTitle}
          busy={busy}
          onClose={() => { setNewTaskOpen(false); setNewTaskRevision(null); }}
          onCreate={doCreateTask}
          canCreate={canCreate}
          scenario={meta?.scenario ?? null}
          selectedRevision={newTaskRevision}
        />
      )}
      {settingsOpen && (
        <SettingsWorkspace
          canManage={session.user.permissions.includes('settings:manage')}
          onChanged={(settings) => {
            if (settings) setSavedAgentColors(settings.agentDisplayColors);
            void getMeta().then(setMeta).catch(() => undefined);
          }}
          onClose={() => setSettingsOpen(false)}
          piInstalled={meta?.piInstalled}
          piCommand={meta?.piCommand}
          onUseRevision={(revisionId, name, version) => {
            setNewTaskRevision({ id: revisionId, name, version });
            setNewTaskTitle(`${name}任务`);
            setSettingsOpen(false);
            setNewTaskOpen(true);
          }}
        />
      )}
    </div>
    </AgentColorsContext.Provider>
  );
}

const MessageItem = memo(function MessageItem({ taskId, item }: { taskId: string; item: Exclude<ChatItem, { type: 'request' }> }) {
  const message = item.data;
  const isAgent = message.sender === 'assistant';
  const agentStyle = useAgentIdentity();
  const identity = isAgent ? agentStyle(message.role) : undefined;
  const sender = message.sender === 'user' ? '您' : message.sender === 'system' ? 'AF' : message.role === 'main' ? '主 Agent' : roleLabel(message.role);
  const interrupted = item.type === 'thinking' ? item.interrupted : message.streamState === 'interrupted';
  return (
    <div
      data-message-id={item.type === 'message' ? message.id : undefined}
      data-execution-id={message.executionId ?? ''}
      className={`msg ${message.sender}${isAgent ? ' agent-output' : ''}${item.type === 'thinking' ? ' is-thinking' : ''}`}
      style={identity}
    >
      <div className="msg-head">
        <span className={isAgent ? 'msg-role agent-identity' : 'msg-role'}>
          {sender}
        </span>
        {isAgent && item.type === 'message' && <span className="msg-kind">回复</span>}
        <span className="hint">{time(message.createdAt)}</span>
        {item.type === 'message' && message.streamState === 'streaming' && <span className="hint">正在输出</span>}
        {interrupted && <span className="pill tone-warn">输出中断 · 已保存</span>}
      </div>
      {item.type === 'thinking' ? <ThinkingPanel taskId={taskId} segments={item.segments} live={item.live} /> : (
        message.content.trim() && <div className="msg-body">
          {message.sender === 'user' ? message.content : <Markdown text={message.content} />}
        </div>
      )}
    </div>
  );
});

function ReportReviewCard({
  snap,
  reviewer,
  report,
  version,
  busy,
  confirming,
  canOperate,
  onEvidence,
  onReview,
  onConfirm,
  onRequestChange,
}: {
  snap: Pick<Snapshot, 'task'>;
  reviewer: string;
  report: Snapshot['artifacts'][number];
  version: Snapshot['artifacts'][number]['versions'][number];
  busy: boolean;
  confirming: boolean;
  canOperate: boolean;
  onEvidence: () => void;
  onReview: () => void;
  onConfirm: () => void;
  onRequestChange: () => void;
}) {
  const style = useAgentIdentity()(version.createdByRole);
  return (
    <div className={`card report-review-panel${style ? ' agent-output' : ''}`} style={style}>
      <div className="card-head">
        {style && <span className="agent-identity agent-output-byline">生成：{roleLabel(version.createdByRole)}</span>}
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
        <ReportDownload taskId={snap.task.id} versionId={version.id} />
        <button className="btn" onClick={onReview}>逐项复核</button>
        <button className="btn" onClick={onEvidence}>查看依据</button>
        {snap.task.status !== 'DELIVERED' && (
          <button className="btn primary" onClick={onConfirm} disabled={busy || !canOperate}>{confirming ? '正在保存确认…' : '确认报告无误'}</button>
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
  snap: Pick<Snapshot, 'task' | 'executions' | 'plan'>;
  onOpenRun: () => void;
}) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  if (['STOPPED', 'STOPPING', 'DELIVERED'].includes(snap.task.status)) return null;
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
  const mainInterrupted = main && ['MAIN_PAUSED', 'MAIN_INTERRUPTED'].includes(main.stage);
  const mainCompacting = main?.stage === 'COMPACTING';
  const mainRecoveryBlocked = main?.stage === 'RECOVERY_BLOCKED';
  if (attention.length === 0 && !mainPending && !mainUnavailable && !mainInterrupted && !mainCompacting && !mainRecoveryBlocked && blocked.length === 0) return null;
  const awaiting = attention.filter((e) => e.stage === 'AWAITING_REVIEW');
  const failed = attention.filter((e) => e.stage === 'FAILED');
  const stalled = attention.filter((e) => e.stage === 'STALLED');
  const parts: string[] = [];
  if (awaiting.length > 0) parts.push(`${awaiting.length} 个子结果等待主 Agent 验收`);
  if (failed.length > 0) parts.push(`${failed.length} 个子执行等待主 Agent 处理`);
  if (stalled.length > 0) parts.push(`${stalled.length} 个子执行 AF 正在自动唤醒`);
  if (mainPending) parts.push(`${openMainNodes.length} 个计划节点等待主 Agent 完成`);
  if (mainUnavailable) parts.push('主 Agent 不可用，AF 正在后台恢复');
  if (mainInterrupted) parts.push(main.error || (main.stage === 'MAIN_PAUSED' ? '自动续执行已暂停，请发送新的继续指令' : '主 Agent 输出被截断，AF 将按检查点继续'));
  if (mainCompacting) parts.push(main.error || '正在压缩上下文并重算请求预算，完成后会自动继续');
  if (mainRecoveryBlocked) parts.push(main.error || '连续恢复没有新进展，自动重试已停止；成果已保留，修复后可发送继续指令');
  if (blocked.length > 0) parts.push(blocked.some((e) => e.role === 'main') ? '主 Agent 模型调用失败，任务已暂停' : `${blocked.length} 个执行模型调用失败，已暂停`);
  const oldest = [
    ...attention.map((e) => e.stageSince),
    ...(mainPending && main ? [waitingSince(main)] : []),
    ...(mainUnavailable && main ? [main.stageSince] : []),
    ...(mainCompacting && main ? [main.stageSince] : []),
    ...(mainRecoveryBlocked && main ? [main.stageSince] : []),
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
  scenario,
  selectedRevision,
}: {
  title: string;
  setTitle: (value: string) => void;
  busy: boolean;
  onClose: () => void;
  onCreate: () => void;
  canCreate: boolean;
  scenario: Meta['scenario'];
  selectedRevision: { id: string; name: string; version: string } | null;
}) {
  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        className="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="new-task-title"
        onKeyDown={(e) => e.key === 'Escape' && onClose()}
      >
        <div className="modal-head">
          <div>
            <h2 id="new-task-title">新建任务</h2>
            <p className="hint">创建后，在对话中描述需求或上传材料，Agent 会直接处理；仅在缺少关键信息时向你提问。</p>
          </div>
          <button type="button" className="link" onClick={onClose}>关闭</button>
        </div>
        {(selectedRevision || scenario) && (
          <div className="new-task-config" role="status">
            <strong>{selectedRevision ? `指定业务场景 · ${selectedRevision.version}` : `当前业务场景 · ${scenario?.version}`}</strong>
            <span>{selectedRevision ? `${selectedRevision.name}，任务将固定使用这个历史版本。` : '新任务使用当前生效版本；创建后版本固定，后续更新不会改写此任务。'}</span>
          </div>
        )}
        <label className="field-label">
          任务名称
          <input
            className="input"
            autoFocus
            value={title}
            placeholder={
              scenario?.business?.name
                ? `例如：${scenario.business.name}任务`
                : '请输入本次任务名称'
            }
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

function Login({
  meta,
  onLogin,
  onRegister,
  busy,
  error,
  onClearError,
}: {
  meta: Meta | null;
  onLogin: (input: { username: string; password: string }) => void;
  onRegister: (input: { username: string; password: string; name?: string }) => void;
  busy: boolean;
  error: string | null;
  onClearError?: () => void;
}) {
  const [mode, setMode] = useState<'login' | 'register'>('login');
  const switchMode = (next: 'login' | 'register') => {
    setMode(next);
    onClearError?.();
  };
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
          <button type="button" role="tab" aria-selected={mode === 'login'} className={mode === 'login' ? 'active' : ''} onClick={() => switchMode('login')}>登录</button>
          <button type="button" role="tab" aria-selected={mode === 'register'} className={mode === 'register' ? 'active' : ''} onClick={() => switchMode('register')}>注册</button>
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
