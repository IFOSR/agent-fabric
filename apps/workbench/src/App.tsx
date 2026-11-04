import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  createTask,
  exportAudit,
  getArchives,
  getMeta,
  getSession,
  getTask,
  login,
  logout,
  recoverTask,
  recoverExecution,
  hideTask,
  unhideTask,
  confirmReport,
  sendMessage,
  stopTask,
  uploadMaterial,
} from './api';
import type { Meta, Session, Snapshot } from './types';
import { ArtifactList, AuditTimeline, ExecutionList, FindingsPanel, PlanGraph, RequestCards, UsageBar, humanizeError, label, permissionLabels, roleLabel, short, statusTone, time } from './components';

type Tab = 'run' | 'evidence' | 'audit' | 'materials';

const TABS: Array<{ id: Tab; name: string }> = [
  { id: 'run', name: '执行图' },
  { id: 'evidence', name: '依据与交付' },
  { id: 'audit', name: '审计时间线' },
  { id: 'materials', name: '材料' },
];

export default function App() {
  const [meta, setMeta] = useState<Meta | null>(null);
  const [session, setSession] = useState<Session | null>(null);
  const [booting, setBooting] = useState(true);
  const [taskId, setTaskId] = useState<string | null>(null);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [tab, setTab] = useState<Tab>('run');
  const [showAllTasks, setShowAllTasks] = useState(false);
  const [showHidden, setShowHidden] = useState(false);
  const [streaming, setStreaming] = useState<{ messageId: string; text: string; executionId: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [composer, setComposer] = useState('');
  const [busy, setBusy] = useState(false);
  const [exportFiles, setExportFiles] = useState<Array<{ path: string; url: string; sha256: string; size: number }> | null>(null);
  const [archives, setArchives] = useState<any[]>([]);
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
    source.onerror = () => {
      /* EventSource reconnects automatically using Last-Event-ID */
    };
    return () => source.close();
  }, [taskId, refresh, scheduleRefresh]);

  useEffect(() => {
    if (!chatRef.current) return;
    chatRef.current.scrollTop = chatRef.current.scrollHeight;
  }, [snap?.messages.length, streaming?.text, snap?.requests.length]);

  const doLogin = async (userId: string) => {
    setBusy(true);
    try {
      await login(userId);
      setSession(await getSession(showHidden));
      setError(null);
    } catch (err: any) {
      console.error('[af] create task failed', err);
      setError(`创建任务失败：${err.message}`);
    } finally {
      setBusy(false);
    }
  };

  const reloadSession = async (includeHidden = showHidden) => {
    try {
      setSession(await getSession(includeHidden));
    } catch {
      /* ignore */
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

  const doLogout = async () => {
    await logout();
    setSession(null);
    setTaskId(null);
    setSnap(null);
  };

  const doCreate = async (title: string, goal: string): Promise<boolean> => {
    setBusy(true);
    try {
      const created = await createTask(title, goal);
      setTaskId(created.task.id);
      setSnap(created);
      setSession(await getSession(showHidden));
      setTab('run');
      setNotice('任务已创建。接下来可以载入示例材料，或上传你自己的材料。');
      return true;
    } catch (err: any) {
      console.error('[af] create task failed', err);
      setError(`创建任务失败：${err.message}`);
      return false;
    } finally {
      setBusy(false);
    }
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
      setNotice(`已上传 ${files.length} 份材料`);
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
      setNotice(`已载入 ${count} 份示例材料，右侧「材料」标签可查看；现在可以直接向主 Agent 发送报告需求。`);
      setTab('materials');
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
      setNotice(`审计导出完成：${result.files.length} 个文件，manifest ${result.manifestDigest.slice(0, 12)}…`);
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

  const doRecoverExecution = async (executionId: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => {
    if (!snap) return;
    setBusy(true);
    try {
      await recoverExecution(snap.task.id, executionId, mode);
      setNotice(
        mode === 'review'
          ? '已请主 Agent 复核该执行已有结果；请关注主 Agent 的后续消息。'
          : mode === 'redelegate'
            ? '已创建新的子执行，旧执行与审计记录保留。'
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

  if (booting) return <div className="boot">正在连接 AF…</div>;
  if (!session) return <Login meta={meta} onLogin={doLogin} busy={busy} error={error} />;

  const visibleTasks = showAllTasks
    ? session.tasks
    : session.tasks.filter((task) => !meta?.scenario.id || task.scenarioId === meta.scenario.id);
  const tasks = visibleTasks;
  const canCreate = session.user.permissions.includes('task:create');
  const canOperate = snap?.access.permissions.includes('operate') ?? false;
  const canAnswer = snap?.access.permissions.includes('answer') ?? false;
  const pendingCount = snap?.requests.filter((r) => r.status === 'PENDING').length ?? 0;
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
    latestMain &&
      (latestMain.cleanupState === 'RELEASED' ||
        ['FAILED', 'UNKNOWN', 'STOPPED'].includes(latestMain.status)),
  );
  const latestReport = snap?.artifacts.filter((a) => a.kind === 'report').slice(-1)[0];
  const latestReportVersion = latestReport?.versions[latestReport.versions.length - 1];

  return (
    <div className="app">
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark">AF</div>
          <div>
            <div className="brand-name">Agent Fabric</div>
            <div className="brand-sub">企业级执行工作台</div>
          </div>
        </div>

        <div className="user-box">
          <div className="user-name">{session.user.name}</div>
          <div className="hint mono">{session.user.id}</div>
          <button className="link" onClick={doLogout}>
            切换用户
          </button>
        </div>

        {canCreate ? (
          <NewTaskForm onCreate={doCreate} busy={busy} />
        ) : (
          <div className="hint side-note">当前身份没有创建任务的权限，只能查看/审批已有任务。</div>
        )}

        <div className="task-list-head">
          <span>我的任务</span>
          <div className="option-row">
            <button className="link task-filter" onClick={() => setShowAllTasks((v) => !v)}>
              {showAllTasks ? '只看当前场景' : `全部场景 (${session.tasks.length})`}
            </button>
            <button className="link task-filter" onClick={toggleHiddenTasks}>
              {showHidden ? '隐藏已隐藏' : '显示隐藏'}
            </button>
          </div>
        </div>
        <div className="task-list">
          {tasks.map((task) => (
            <div className={`task-item-wrap ${task.hidden ? 'is-hidden' : ''}`} key={task.id}>
              <button
                className={`task-item ${task.id === taskId ? 'active' : ''}`}
                onClick={() => setTaskId(task.id)}
              >
                <div className="task-title">{task.title}</div>
                <div className="task-meta">
                  <span className={`pill tone-${statusTone(task.status)}`}>{label(task.status)}</span>
                  {task.hidden && <span className="pill tone-neutral">已隐藏</span>}
                  <span className="hint mono">{short(task.id)}</span>
                </div>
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
          {tasks.length === 0 && <div className="empty small">还没有任务。创建一个任务开始。</div>}
        </div>

        <div className="side-foot">
          <div className="hint">场景 {meta?.scenario.id}@{meta?.scenario.version}</div>
          <div className="hint">运行时 Pi · {meta?.piMode === 'simulated' ? '录制回放' : '真实模型'}</div>
          <div className="hint mono">digest {meta?.scenario.digest.slice(0, 10)}…</div>
        </div>
      </aside>

      <main className="main">
        {error && (
          <div className="banner error global">
            <span>{error}</span>
            <button className="link" onClick={() => setError(null)}>
              关闭
            </button>
          </div>
        )}
        {notice && (
          <div className="banner info global">
            <span>{notice}</span>
            <button className="link" onClick={() => setNotice(null)}>
              关闭
            </button>
          </div>
        )}
        {!snap && (
          <div className="welcome">
            <h2>选择一个任务，或创建新的信贷调查任务</h2>
            <p>AF 负责执行编排、上下文、审计与治理；Agent 负责理解与写作。</p>
          </div>
        )}

        {snap && (
          <>
            <header className="topbar">
              <div className="topbar-title">
                <h1>{snap.task.title}</h1>
                <div className="topbar-meta">
                  <span className={`pill tone-${statusTone(snap.task.status)}`}>{label(snap.task.status)}</span>
                  <span className="mono">{snap.task.id}</span>
                  <span className="hint">需求 v{snap.task.requirementVersion}</span>
                  <span className="hint">上下文 v{snap.task.contextVersion}</span>
                  <span className="hint">计划 v{snap.task.planVersion}</span>
                  <span className="pill tone-neutral" title="当前登录身份在该任务上的权限">
                    我的权限：{permissionLabels(snap.access.permissions)}
                  </span>
                  {pendingCount > 0 && <span className="pill tone-warn">{pendingCount} 张待处理卡片</span>}
                </div>
              </div>
              <div className="topbar-actions">
                {(snap.task.status === 'NEEDS_ATTENTION' ||
                  snap.task.status === 'STOPPED' ||
                  (mainUnavailable && !latestReport && snap.task.status !== 'DELIVERED')) && (
                  <button className="btn" onClick={doRecover} disabled={busy || !canOperate}>
                    {snap.task.status === 'STOPPED' ? '恢复任务' : '唤醒主 Agent'}
                  </button>
                )}
                <button className="btn danger" onClick={doStop} disabled={busy || !snap.access.permissions.includes('stop') || snap.task.status === 'STOPPED'}>
                  停止任务
                </button>
              </div>
            </header>

            <div className="workspace">
              <section className="chat-panel">
                <div className="chat-head">
                  <div>
                    <h2>与主 Agent 对话</h2>
                    <div className="hint">用户消息进入原主会话；卡片答复定向回到发起它的执行。</div>
                  </div>
                  <UsageBar snap={snap} />
                </div>

                {latestReport && latestReportVersion && (
                  <div className="card report-review-panel">
                    <div className="card-head">
                      <span className={`pill tone-${snap.task.status === 'DELIVERED' ? 'ok' : 'warn'}`}>
                        {snap.task.status === 'DELIVERED' ? '报告已复核交付' : '报告已生成，等待你复核'}
                      </span>
                      <span className="hint">复核人：{session.user.name}（当前登录身份）</span>
                      <span className="hint">报告 v{latestReportVersion.version}</span>
                    </div>
                    <div className="card-title">{latestReport.name}</div>
                    <div className="hint">
                      生成时间 {new Date(latestReportVersion.createdAt).toLocaleString('zh-CN')} · digest {latestReportVersion.digest.slice(0, 16)}…
                      {latestReportVersion.meta?.missingSections?.length ? ` · ${latestReportVersion.meta.missingSections.length} 个章节待补充` : ''}
                    </div>
                    <div className="option-row">
                      <a className="btn" href={`/api/tasks/${snap.task.id}/artifacts/${latestReportVersion.id}`} target="_blank" rel="noreferrer">
                        下载报告
                      </a>
                      <button className="btn" onClick={() => setTab('evidence')}>
                        查看依据与交付
                      </button>
                      {snap.task.status !== 'DELIVERED' && (
                        <button className="btn primary" onClick={doConfirmReport} disabled={busy || !canOperate}>
                          确认报告无误
                        </button>
                      )}
                      {mainUnavailable && snap.task.status !== 'DELIVERED' && (
                        <button className="btn" onClick={doRecover} disabled={busy || !canOperate}>
                          唤醒主 Agent 继续修订
                        </button>
                      )}
                      <button
                        className="btn"
                        onClick={() => {
                          setNotice('请在下方输入要修改的章节与意见；主 Agent 会按你的要求修订并生成新版本。');
                          composerRef.current?.focus();
                        }}
                      >
                        要求修改
                      </button>
                    </div>
                  </div>
                )}
                {pendingReviews.length > 0 && (
                  <div className="card review-panel">
                    <div className="card-head">
                      <span className="pill tone-warn">{pendingReviews.length} 个子结果待主 Agent 验收</span>
                      <span className="hint">结果已保存、子进程已释放；验收不会因为主 Agent 忙而丢失</span>
                    </div>
                    {pendingReviews.map((execution) => {
                      const result = snap.results.find((r) => r.executionId === execution.id);
                      return (
                        <div className="failure-row" key={execution.id}>
                          <div className="failure-main">
                            <strong>{roleLabel(execution.role)}</strong>
                            <span className="hint"> · {result?.summary?.slice(0, 160) ?? '等待验收'}</span>
                            <div className="hint mono">{short(execution.id, 16)}</div>
                          </div>
                          <div className="option-row">
                            <button
                              className="btn primary compact"
                              disabled={busy}
                              onClick={() => {
                                if (window.confirm('让主 Agent 现在验收这个结果？')) void doRecoverExecution(execution.id, 'review');
                              }}
                            >
                              让主 Agent 验收
                            </button>
                            <button
                              className="btn compact"
                              disabled={busy}
                              onClick={() => {
                                if (window.confirm('重新委派该部分？会创建新的子执行。')) void doRecoverExecution(execution.id, 'redelegate');
                              }}
                            >
                              重新委派
                            </button>
                            <button
                              className="btn danger compact"
                              disabled={busy}
                              onClick={() => {
                                if (window.confirm('跳过该部分？报告会把它列为缺口。')) void doRecoverExecution(execution.id, 'skip');
                              }}
                            >
                              跳过
                            </button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
                {failedExecutions.length > 0 && (
                  <div className="card failure-panel">
                    <div className="card-head">
                      <span className="pill tone-bad">{failedExecutions.length} 个执行需要处理</span>
                      <span className="hint">失败不会自动当作完成；请选择处理方式</span>
                    </div>
                    {failedExecutions.map((execution) => (
                      <div className="failure-row" key={execution.id}>
                        <div className="failure-main">
                          <strong>{roleLabel(execution.role)}</strong>
                          <span className="hint"> · {humanizeError(execution.error)}</span>
                          <div className="hint mono">{short(execution.id, 16)}</div>
                        </div>
                        <div className="option-row">
                          {execution.pendingResultId && (
                            <button
                              className="btn primary compact"
                              disabled={busy}
                              onClick={() => {
                                if (window.confirm('让主 Agent 复核该执行已有结果？')) void doRecoverExecution(execution.id, 'review');
                              }}
                            >
                              复核已有结果
                            </button>
                          )}
                          <button
                            className="btn compact"
                            disabled={busy}
                            onClick={() => {
                              if (window.confirm('重新委派该部分？会创建新的子执行。')) void doRecoverExecution(execution.id, 'redelegate');
                            }}
                          >
                            重新委派
                          </button>
                          <button
                            className="btn compact"
                            disabled={busy}
                            onClick={() => {
                              if (window.confirm('让主 Agent 接管该部分？')) void doRecoverExecution(execution.id, 'main');
                            }}
                          >
                            主 Agent 接管
                          </button>
                          <button
                            className="btn danger compact"
                            disabled={busy}
                            onClick={() => {
                              if (window.confirm('跳过该部分？报告会把它列为缺口。')) void doRecoverExecution(execution.id, 'skip');
                            }}
                          >
                            跳过
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
                <RequestCards snap={snap} onChanged={() => scheduleRefresh(snap.task.id)} canAnswer={canAnswer} />

                <div className="chat" ref={chatRef}>
                  {snap.messages.map((message) => (
                    <div className={`msg ${message.sender}`} key={message.id}>
                      <div className="msg-head">
                        <span className="msg-role">
                          {message.sender === 'user' ? '您' : message.role === 'main' ? '主 Agent' : message.role}
                        </span>
                        <span className="hint">{time(message.createdAt)}</span>
                      </div>
                      <div className="msg-body">{message.content}</div>
                    </div>
                  ))}
                  {streaming && (
                    <div className="msg assistant streaming">
                      <div className="msg-head">
                        <span className="msg-role">主 Agent</span>
                        <span className="hint">正在输出…</span>
                      </div>
                      <div className="msg-body">
                        {streaming.text}
                        <span className="caret" />
                      </div>
                    </div>
                  )}
                  {snap.messages.length === 0 && !streaming && <div className="empty">上传材料后，向主 Agent 说明你的报告需求。</div>}
                </div>

                <div className="composer">
                  <textarea
                    ref={composerRef}
                    value={composer}
                    rows={2}
                    disabled={Boolean(blockingCheckpoint)}
                    placeholder={blockingCheckpoint ? '请先在上方确认调查范围…' : '向主 Agent 提问、补充要求，或要求修改某个报告部分…'}
                    onChange={(e) => setComposer(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' && !e.shiftKey) {
                        e.preventDefault();
                        void doSend();
                      }
                    }}
                  />
                  {blockingCheckpoint && (
                    <div className="banner info composer-banner">
                      请先完成上方「{blockingCheckpoint.title}」确认卡，再发送报告需求。Agent 会根据你的确认口径组织调查。
                    </div>
                  )}
                  {!canOperate && (
                    <div className="hint">当前身份是只读视角：不能发送消息或上传材料，但可以查看执行过程与审计。</div>
                  )}
                  <div className="composer-actions">
                    <label className={`btn upload ${canOperate ? '' : 'disabled'}`}>
                      上传材料
                      <input type="file" multiple hidden disabled={!canOperate} onChange={(e) => void doUpload(e.target.files)} />
                    </label>
                    {meta?.scenario && meta.devLogin && (
                      <button className="btn" onClick={doLoadSamples} disabled={busy || !canOperate}>
                        载入示例材料
                      </button>
                    )}
                    {materialCount > 0 && <span className="hint material-count">材料 {materialCount} 份</span>}
                    <button className="btn primary" onClick={doSend} disabled={busy || !composer.trim() || !canOperate || Boolean(blockingCheckpoint)}>
                      发送
                    </button>
                  </div>
                </div>
              </section>

              <section className="insight-panel">
                <nav className="tabs">
                  {TABS.map((item) => (
                    <button key={item.id} className={`tab ${tab === item.id ? 'active' : ''}`} onClick={() => setTab(item.id)}>
                      {item.name}
                      {item.id === 'materials' && materialCount > 0 && <span className="tab-count">{materialCount}</span>}
                    </button>
                  ))}
                </nav>
                <div className="tab-body">
                  {tab === 'run' && (
                    <>
                      <div className="panel-head">
                        <h3>任务图</h3>
                        <span className="hint">步骤 / 执行者 / 依赖 / 状态</span>
                      </div>
                      <PlanGraph snap={snap} onRecover={doRecoverExecution} />
                      <div className="panel-head" style={{ marginTop: 20 }}>
                        <h3>执行实例</h3>
                        <span className="hint">进程释放后历史仍可查看</span>
                      </div>
                      <ExecutionList snap={snap} onRecover={doRecoverExecution} />
                      <div className="panel-head" style={{ marginTop: 20 }}>
                        <h3>资源与额度</h3>
                      </div>
                      <div className="limits">
                        <div>工具/执行：{snap.usage.limits.maxToolCallsPerExecution}</div>
                        <div>模型调用：{snap.usage.modelCalls}/{snap.usage.limits.maxModelCalls}</div>
                        <div>tokens：{snap.usage.inputTokens + snap.usage.outputTokens}/{snap.usage.limits.maxModelTokens}</div>
                        <div>工具调用总数：{snap.usage.toolCalls}</div>
                      </div>
                    </>
                  )}
                  {tab === 'evidence' && (
                    <>
                      <ArtifactList snap={snap} />
                      {archives.length > 0 && (
                        <div className="archive-box">
                          <div className="panel-head">
                            <h3>归档记录</h3>
                          </div>
                          {archives.map((archive) => (
                            <div className="mono hint" key={archive.id}>
                              {archive.id} · 报告版本 {short(archive.report_version_id, 14)} · 批准 {short(archive.approval_id, 14)}
                            </div>
                          ))}
                          {exportFiles && (
                            <div className="export-list">
                              {exportFiles.map((file) => (
                                <a className="link" key={file.path} href={file.url} target="_blank" rel="noreferrer">
                                  {file.path}
                                </a>
                              ))}
                            </div>
                          )}
                        </div>
                      )}
                      <FindingsPanel snap={snap} />
                    </>
                  )}
                  {tab === 'audit' && <AuditTimeline snap={snap} onExport={doExport} />}
                  {tab === 'materials' && (
                    <MaterialsPanel snap={snap} onLoadSamples={doLoadSamples} busy={busy} showSamples={Boolean(meta?.devLogin)} />
                  )}
                </div>
              </section>
            </div>
          </>
        )}
      </main>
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
            <div className="brand-sub">银行信贷调查 · 企业级执行工作台</div>
          </div>
        </div>
        <h2>选择演示身份</h2>
        {error && <div className="form-error">{error}</div>}
        <p className="hint">首版由可信办公入口签发会话；此处为本地演示登录。不同身份拥有不同的任务与审批权限。</p>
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
          场景 {meta?.scenario.id}@{meta?.scenario.version} · 数据目录 var/ · 运行时 {meta?.piMode}
        </div>
      </div>
    </div>
  );
}

function NewTaskForm({
  onCreate,
  busy,
}: {
  onCreate: (title: string, goal: string) => Promise<boolean>;
  busy: boolean;
}) {
  const [open, setOpen] = useState(false);
  const [title, setTitle] = useState('江海精工制造有限公司信贷调查报告');
  const [goal, setGoal] = useState('根据材料为企业整理信贷调查报告，重点说明经营情况、偿债能力和风险。');
  const submit = async () => {
    const ok = await onCreate(title, goal);
    if (ok) setOpen(false);
  };
  if (!open) {
    return (
      <button className="btn primary block" onClick={() => setOpen(true)}>
        + 新建任务
      </button>
    );
  }
  return (
    <div className="new-task">
      <input className="input" value={title} onChange={(e) => setTitle(e.target.value)} placeholder="任务标题" />
      <textarea className="input" rows={3} value={goal} onChange={(e) => setGoal(e.target.value)} placeholder="任务目标" />
      <div className="option-row">
        <button className="btn primary" disabled={busy || !goal.trim()} onClick={() => void submit()}>
          {busy ? '创建中…' : '创建'}
        </button>
        <button className="btn" onClick={() => setOpen(false)}>
          取消
        </button>
      </div>
    </div>
  );
}

function MaterialsPanel({
  snap,
  onLoadSamples,
  busy,
  showSamples,
}: {
  snap: Snapshot;
  onLoadSamples: () => void;
  busy: boolean;
  showSamples: boolean;
}) {
  const materials = snap.artifacts.filter((a) => a.kind === 'material');
  return (
    <div>
      <div className="panel-head">
        <h3>任务材料</h3>
        {showSamples && (
          <button className="btn" onClick={onLoadSamples} disabled={busy}>
            载入示例材料
          </button>
        )}
      </div>
      <div className="hint" style={{ marginBottom: 10 }}>
        共 {materials.length} 份材料。材料按版本保存并计算 SHA-256；子执行只能读取委派范围内的材料。
      </div>
      {materials.length === 0 && <div className="empty">尚未上传材料。</div>}
      {materials.map((artifact) => (
        <div className="material" key={artifact.id}>
          <div className="material-name">{artifact.name}</div>
          <div className="hint mono">{artifact.versions[artifact.versions.length - 1]?.digest.slice(0, 16)}…</div>
          <div className="hint">{artifact.versions[artifact.versions.length - 1]?.size} bytes</div>
        </div>
      ))}
    </div>
  );
}
