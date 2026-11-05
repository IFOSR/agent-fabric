import { useEffect, useMemo, useRef, useState } from 'react';
import type { Snapshot } from './types';
import { answerRequest } from './api';

const STATUS_LABEL: Record<string, string> = {
  CREATED: '已创建',
  ACTIVE: '进行中',
  REVIEWING: '待复核',
  DELIVERED: '已交付',
  STOPPING: '停止中',
  STOPPED: '已停止',
  NEEDS_ATTENTION: '需要处理',
  STARTING: '启动中',
  SUBMITTED: '待验收',
  REWORK: '需返工',
  ACCEPTED: '已验收',
  FAILED: '失败',
  UNKNOWN: '待核实',
  PENDING: '待处理',
  READY: '就绪',
  RUNNING: '进行中',
  WAITING: '等待中',
  DONE: '完成',
  CANCELLED: '已取消',
  STALE: '已过期',
  ANSWERED: '已答复',
  REJECTED: '已拒绝',
  EXPIRED: '已过期',
  IDLE: '空闲',
  WAITING_USER: '等待用户',
  WAITING_APPROVAL: '等待确认',
  PRESENT: '运行中',
  RELEASING: '回收中',
  RELEASED: '已释放',
  COMPLETED: '完成',
  RUNNING_TOOL: '执行中',
};

const ROLE_LABEL: Record<string, string> = {
  main: '主 Agent',
  'company-analyst': '公司分析 Agent',
  'industry-analyst': '行业分析 Agent',
  'financial-analyst': '财务分析 Agent',
  'risk-analyst': '风险分析 Agent',
  financial: '财务 Agent',
  'business-risk': '经营风险 Agent',
  user: '用户',
};

const TOOL_LABEL: Record<string, string> = {
  'af.plan': '提交任务图',
  'af.plan_update': '更新计划',
  'af.delegate': '委派子 Agent',
  'af.update_assignment': '补充任务要求',
  'af.review_result': '验收子结果',
  'af.submit_result': '提交结果',
  'af.context_read': '读取任务上下文',
  'af.context_commit': '写入共享事实',
  'af.ask_user': '向用户提问',
  'af.progress': '上报进度',
  'af.material_list': '列出材料',
  'af.material_read': '读取材料',
  'af.table_parse': '解析表格',
  'af.web_search': '公网检索',
  'af.web_fetch': '抓取网页/年报',
  'af.finding_commit': '记录结论',
  'af.report_render': '渲染报告',
  'af.archive_report': '申请归档',
};

export const PERMISSION_LABELS: Record<string, string> = {
  view: '查看',
  operate: '操作',
  answer: '答复',
  approve: '确认',
  stop: '停止',
  audit: '审计',
  export: '导出',
};

export function permissionLabels(permissions: string[]): string {
  return permissions.map((p) => PERMISSION_LABELS[p] ?? p).join(' / ');
}

export function label(value: string): string {
  return STATUS_LABEL[value] ?? value;
}

export function roleLabel(role: string | null | undefined): string {
  if (!role) return '未指派';
  return ROLE_LABEL[role] ?? role;
}

export function toolLabel(tool: string): string {
  return TOOL_LABEL[tool] ?? tool;
}

export function statusTone(value: string): string {
  if (['DELIVERED', 'DONE', 'ACCEPTED', 'ANSWERED', 'COMPLETED', 'SUCCEEDED', 'RELEASED'].includes(value)) return 'ok';
  if (['FAILED', 'STOPPED', 'REJECTED', 'CANCELLED', 'EXPIRED', 'NEEDS_ATTENTION', 'STALE', 'UNKNOWN'].includes(value)) return 'bad';
  if (['WAITING_USER', 'WAITING_APPROVAL', 'WAITING', 'SUBMITTED', 'REVIEWING', 'STOPPING', 'RUNNING', 'STARTING'].includes(value)) return 'warn';
  return 'neutral';
}

export function time(value: string): string {
  try {
    return new Date(value).toLocaleTimeString('zh-CN', { hour12: false });
  } catch {
    return value;
  }
}

export function short(id: string | null | undefined, len = 10): string {
  if (!id) return '—';
  return id.length > len ? `${id.slice(0, len)}…` : id;
}

export function humanizeError(value: string | null | undefined): string {
  if (!value) return '';
  const map: Record<string, string> = {
    'review timeout': '等待主 Agent 验收超时（结果仍在，可复核或重新委派）',
    'execution deadline exceeded': '执行超过时限',
    'Pi process exited unexpectedly': 'Pi 进程异常退出',
    'failed to start': '执行启动失败',
  };
  return map[value] ?? value;
}

function clip(value: unknown, max = 180): string {
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  return text.length > max ? `${text.slice(0, max)}…` : text;
}

function hostOf(url?: string | null): string {
  if (!url) return '';
  try {
    return new URL(url).hostname;
  } catch {
    return url;
  }
}

function latestMainExecution(snap: Snapshot) {
  return [...snap.executions].filter((e) => e.role === 'main').slice(-1)[0];
}

function executionDisplay(execution: Snapshot['executions'][number] | undefined): { label: string; tone: string; detail: string } {
  if (!execution) return { label: '未创建', tone: 'neutral', detail: '' };
  if (execution.role === 'main') {
    if (execution.cleanupState === 'RELEASED' && execution.runState === 'IDLE') {
      return { label: '会话已释放', tone: 'neutral', detail: '需要继续时由 AF 从持久会话恢复' };
    }
    if (execution.runState === 'RUNNING') {
      return { label: '正在执行', tone: 'warn', detail: '模型或工具正在处理' };
    }
    if (execution.runState === 'WAITING_USER' || execution.runState === 'WAITING_APPROVAL') {
      return { label: '等待你确认', tone: 'warn', detail: '处理已暂停，等待卡片答复' };
    }
    if (execution.status === 'FAILED' || execution.status === 'UNKNOWN') {
      return { label: '主会话异常', tone: 'bad', detail: execution.error ?? '需要唤醒或恢复' };
    }
    return { label: '在线待命', tone: 'ok', detail: '主会话保持在线，等待你的下一条消息' };
  }
  if (execution.status === 'SUBMITTED') return { label: '待主 Agent 验收', tone: 'warn', detail: '结果已保存，子进程已释放' };
  if (execution.status === 'REWORK') return { label: '需返工', tone: 'bad', detail: '等待创建新的关联执行' };
  if (execution.status === 'ACCEPTED') return { label: '已验收', tone: 'ok', detail: '执行结果已纳入任务' };
  if (execution.status === 'FAILED' || execution.status === 'UNKNOWN') {
    return { label: '执行失败', tone: 'bad', detail: execution.error ?? '需要恢复' };
  }
  if (execution.runState === 'WAITING_USER' || execution.runState === 'WAITING_APPROVAL') {
    return { label: '等待用户', tone: 'warn', detail: '该执行正在等待你的卡片答复' };
  }
  if (execution.runState === 'RUNNING') return { label: '执行中', tone: 'warn', detail: '模型或工具正在处理' };
  if (execution.status === 'ACTIVE') return { label: '在线待命', tone: 'neutral', detail: '等待下一步任务' };
  return { label: label(execution.status), tone: statusTone(execution.status), detail: '' };
}

function executionForNode(snap: Snapshot, node: Snapshot['plan'] extends null ? never : any) {
  if (!snap.plan) return undefined;
  return snap.executions.find((e) => e.id === node.executionId) ?? (node.assignee === 'main' ? latestMainExecution(snap) : undefined);
}

function reportSections(snap: Snapshot): Array<{ key: string; title: string; findingIds: string[]; status: string }> {
  const report = snap.artifacts.find((a) => a.kind === 'report');
  if (!report) return [];
  const latest = report.versions[report.versions.length - 1];
  const sections = latest?.meta?.sections;
  if (!Array.isArray(sections)) return [];
  const labels: Record<string, string> = {
    subject: '标的主体与股权治理',
    industry: '行业与竞争格局',
    operations: '经营与商业模式',
    financial: '财务质量与偿债能力',
    risk: '风险、舆情与合规',
    recommendation: '授信建议与风险缓释',
    missing: '待核实事项与材料缺口',
    company: '企业概况',
    business: '经营情况',
    risks: '风险事项',
  };
  return sections.map((s: any) => ({ ...s, title: s.title ?? labels[s.key] ?? s.key }));
}

/* ------------------------------------------------------------------ *
 * DAG
 * ------------------------------------------------------------------ */

export function PlanGraph({
  snap,
  onRecover,
  onRecoverTask,
}: {
  snap: Snapshot;
  onRecover?: (executionId: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => Promise<void>;
  onRecoverTask?: () => void;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  if (!snap.plan) return <div className="empty">主 Agent 尚未提交任务图。</div>;

  const nodes = snap.plan.nodes;
  const nodeMap = new Map(nodes.map((n) => [n.nodeId, n]));
  const depthCache = new Map<string, number>();
  const depth = (id: string, stack = new Set<string>()): number => {
    if (depthCache.has(id)) return depthCache.get(id)!;
    if (stack.has(id)) return 0;
    const node = nodeMap.get(id);
    if (!node || node.deps.length === 0) {
      depthCache.set(id, 0);
      return 0;
    }
    stack.add(id);
    const value = Math.max(...node.deps.map((dep) => depth(dep, stack) + 1));
    stack.delete(id);
    depthCache.set(id, value);
    return value;
  };
  const layers = new Map<number, typeof nodes>();
  for (const node of nodes) {
    const d = depth(node.nodeId);
    if (!layers.has(d)) layers.set(d, []);
    layers.get(d)!.push(node);
  }
  const NW = 230;
  const NH = 126;
  const GX = 72;
  const GY = 24;
  const PAD = 16;
  const maxLayer = Math.max(0, ...Array.from(layers.keys()));
  const maxRows = Math.max(1, ...Array.from(layers.values()).map((l) => l.length));
  const width = PAD * 2 + (maxLayer + 1) * NW + maxLayer * GX;
  const height = PAD * 2 + maxRows * NH + (maxRows - 1) * GY;
  const pos = new Map<string, { x: number; y: number }>();
  for (const [layer, list] of layers) {
    const offset = ((maxRows - list.length) * (NH + GY)) / 2;
    list.forEach((node, idx) => {
      pos.set(node.nodeId, { x: PAD + layer * (NW + GX), y: PAD + offset + idx * (NH + GY) });
    });
  }
  const selectedNode = selected ? nodeMap.get(selected) : null;
  const scrollRef = useRef<HTMLDivElement>(null);
  const [scale, setScale] = useState(1);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => setScale(Math.max(0.45, Math.min(1.3, (el.clientWidth - 4) / width)));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [width]);

  return (
    <div className="dag-section">
      <div className="dag-legend">
        <span><i className="dot dot-main" /> 主 Agent</span>
        <span><i className="dot dot-sub" /> 专业 Agent</span>
        <span><i className="dot dot-user" /> 用户确认</span>
        <span className="hint">箭头表示依赖 / 委派关系；点击节点查看该执行步骤</span>
      </div>
      <div className="dag-scroll" ref={scrollRef}>
        <div className="dag-viewport" style={{ width: width * scale, height: height * scale }}>
        <div className="dag-canvas" style={{ width, height, transform: `scale(${scale})`, transformOrigin: 'top left' }}>
          <svg className="dag-edges" width={width} height={height} aria-hidden="true">
            <defs>
              <marker id="dag-arrow" markerWidth="8" markerHeight="8" refX="7" refY="4" orient="auto">
                <path d="M0,0 L8,4 L0,8 z" fill="#98a2b3" />
              </marker>
            </defs>
            {nodes.flatMap((node) =>
              node.deps.map((dep) => {
                const a = pos.get(dep);
                const b = pos.get(node.nodeId);
                if (!a || !b) return null;
                const x1 = a.x + NW;
                const y1 = a.y + NH / 2;
                const x2 = b.x;
                const y2 = b.y + NH / 2;
                const mid = (x1 + x2) / 2;
                return (
                  <path
                    key={`${dep}-${node.nodeId}`}
                    d={`M ${x1} ${y1} C ${mid} ${y1}, ${mid} ${y2}, ${x2 - 4} ${y2}`}
                    fill="none"
                    stroke="#98a2b3"
                    strokeWidth="1.4"
                    markerEnd="url(#dag-arrow)"
                  />
                );
              }),
            )}
          </svg>
          {nodes.map((node) => {
            const p = pos.get(node.nodeId)!;
            const execution = executionForNode(snap, node);
            const userNode = node.assignee === 'user';
            const mainNode = node.assignee === 'main';
            const display = executionDisplay(execution);
            const tone = display.tone;
            return (
              <button
                key={node.nodeId}
                className={`dag-node ${mainNode ? 'is-main' : userNode ? 'is-user' : 'is-sub'} ${selected === node.nodeId ? 'selected' : ''} tone-border-${tone}`}
                style={{ left: p.x, top: p.y, width: NW, height: NH }}
                onClick={() => setSelected(selected === node.nodeId ? null : node.nodeId)}
              >
                <div className="dag-node-top">
                  <span className="dag-role">{roleLabel(node.assignee)}</span>
                  <span className={`pill tone-${tone}`}>{display.label}</span>
                </div>
                <div className="dag-title">{node.title}</div>
                <div className="dag-meta">
                  {execution ? (
                    <>
                      <span>{execution.toolCalls} 次工具</span>
                      <span>{execution.findings} 条结论</span>
                    </>
                  ) : (
                    <span>{node.deps.length ? `依赖 ${node.deps.length} 步` : '起始步骤'}</span>
                  )}
                </div>
                {execution?.progress && execution.runState === 'RUNNING' && (
                  <div className="dag-progress">
                    <div className="progress-bar"><div style={{ width: `${execution.progress.percent ?? 30}%` }} /></div>
                    <span>{execution.progress.label}</span>
                  </div>
                )}
                {execution?.progress && execution.runState !== 'RUNNING' && (
                  <div className="dag-last">上次进度：{execution.progress.label}</div>
                )}
                {execution?.error && <div className="dag-error">失败：{clip(humanizeError(execution.error), 42)}</div>}
              </button>
            );
          })}
        </div>
        </div>
      </div>
      {selectedNode && (
        <NodeDetail
          snap={snap}
          node={selectedNode}
          execution={executionForNode(snap, selectedNode)}
          onRecover={onRecover}
          onRecoverTask={onRecoverTask}
          onClose={() => setSelected(null)}
        />
      )}
    </div>
  );
}

function NodeDetail({
  snap,
  node,
  execution,
  onRecover,
  onRecoverTask,
  onClose,
}: {
  snap: Snapshot;
  node: any;
  execution: Snapshot['executions'][number] | undefined;
  onRecover?: (executionId: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => Promise<void>;
  onRecoverTask?: () => void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const result = execution ? snap.results.find((r) => r.executionId === execution.id) : undefined;
  const requests = execution ? snap.requests.filter((r) => r.executionId === execution.id) : [];
  const pendingRequests = requests.filter((r) => r.status === 'PENDING');
  const findings = execution ? snap.findings.filter((f) => f.executionId === execution.id) : [];
  const display = executionDisplay(execution);
  const canRecover = Boolean(
    execution &&
      execution.role !== 'main' &&
      (['FAILED', 'UNKNOWN', 'STOPPED'].includes(execution.status) ||
        (['SUBMITTED', 'REWORK'].includes(execution.status) && execution.pendingResultId)) &&
      onRecover,
  );
  const act = async (mode: 'review' | 'redelegate' | 'main' | 'skip') => {
    if (!execution || !onRecover) return;
    const text = {
      review: '让主 Agent 复核该执行已有的待验收结果？',
      redelegate: '重新委派该部分？会创建新的子执行，旧记录保留。',
      main: '让主 Agent 接管该部分？',
      skip: '跳过该部分？报告会把它列入缺口。',
    }[mode];
    if (!window.confirm(text)) return;
    setBusy(true);
    try {
      await onRecover(execution.id, mode);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="node-detail">
      <div className="panel-head">
        <div>
          <h3>{node.title}</h3>
          <div className="hint">
            {roleLabel(node.assignee)} · 节点状态 {label(node.status)} · 依赖 {node.deps.length ? node.deps.join(', ') : '无'}
          </div>
        </div>
        <button className="link" onClick={onClose}>收起</button>
      </div>
      {execution ? (
        <>
          <div className="detail-meta">
            <span className="mono">{execution.id}</span>
            <span className={`pill tone-${display.tone}`}>{display.label}</span>
            <span className="hint">{display.detail}</span>
            <span>工具 {execution.toolCalls}</span>
            <span>结论 {execution.findings}</span>
            <span>环境 {label(execution.cleanupState)}</span>
          </div>
          {execution.progress && execution.runState === 'RUNNING' && (
            <div className="progress-row detail-progress">
              <div className="progress-bar"><div style={{ width: `${execution.progress.percent ?? 30}%` }} /></div>
              <span>{execution.progress.label}</span>
            </div>
          )}
          {execution.progress && execution.runState !== 'RUNNING' && (
            <div className="hint">上次进度：{execution.progress.label}</div>
          )}
          {execution.error && (
            <div className="detail-error">
              <strong>执行失败：</strong>{humanizeError(execution.error)}
              <div className="hint">失败后不会自动当作完成。请选择下面的处理方式，或让主 Agent 复核已有结果。</div>
            </div>
          )}
          {result && (
            <div className="detail-result">
              <div className="detail-label">结果摘要 · {label(result.reviewState)}</div>
              <div>{result.summary}</div>
              {result.unresolved.length > 0 && (
                <ul className="unresolved">{result.unresolved.slice(0, 6).map((u) => <li key={u}>{u}</li>)}</ul>
              )}
            </div>
          )}
          {pendingRequests.length > 0 && (
            <div className="detail-requests">
              <div className="detail-label">该执行正在等待用户</div>
              {pendingRequests.map((r) => (
                <div key={r.id} className="detail-request">
                  <strong>{r.title}</strong>
                  <div className="hint">{clip(r.body, 300)}</div>
                </div>
              ))}
            </div>
          )}
          {findings.length > 0 && (
            <div className="detail-findings">
              <div className="detail-label">已产生的结论</div>
              {findings.slice(0, 8).map((f) => (
                <div key={f.id} className="detail-finding">· {f.title}</div>
              ))}
            </div>
          )}
          {execution.activity.length > 0 && (
            <details className="detail-steps" open>
              <summary>执行步骤（最近 {Math.min(execution.activity.length, 12)} 次工具调用）</summary>
              <div className="step-list">
                {execution.activity.slice(0, 12).map((step, idx) => (
                  <div className="step-row" key={`${step.at}-${idx}`}>
                    <span className="step-time">{time(step.at)}</span>
                    <span className={`pill tone-${step.state === 'COMPLETED' ? 'ok' : step.state === 'RUNNING' ? 'warn' : 'bad'}`}>{label(step.state)}</span>
                    <span>{toolLabel(step.toolId)}</span>
                    {step.preview && <span className="hint step-preview">{clip(step.preview, 110)}</span>}
                    {step.error && <span className="step-error">原因：{clip(step.error, 240)}</span>}
                  </div>
                ))}
              </div>
            </details>
          )}
          {execution.role === 'main' &&
            onRecoverTask &&
            (execution.cleanupState === 'RELEASED' || ['FAILED', 'UNKNOWN', 'STOPPED'].includes(execution.status)) && (
              <div className="recovery-actions">
                <div className="detail-label">主会话当前已释放</div>
                <div className="option-row">
                  <button className="btn primary" disabled={busy} onClick={() => { if (window.confirm('唤醒主 Agent 继续处理这个任务？')) onRecoverTask(); }}>
                    唤醒主 Agent
                  </button>
                </div>
                <div className="hint">AF 会从持久会话和任务上下文恢复主执行；子 Agent 的已验收结果不会重跑。</div>
              </div>
            )}
          {canRecover && (
            <div className="recovery-actions">
              <div className="detail-label">
                {execution.status === 'SUBMITTED' ? '子结果已提交，等待主 Agent 验收' : '这一步失败了，你想怎么处理？'}
              </div>
              <div className="option-row">
                {execution.pendingResultId && (
                  <button className="btn primary" disabled={busy} onClick={() => act('review')}>复核已有结果</button>
                )}
                <button className="btn" disabled={busy} onClick={() => act('redelegate')}>重新委派</button>
                <button className="btn" disabled={busy} onClick={() => act('main')}>主 Agent 接管</button>
                <button className="btn danger" disabled={busy} onClick={() => act('skip')}>跳过此部分</button>
              </div>
              <div className="hint">
                复核：让主 Agent 判断已有结果是否可用；重新委派：新建子执行；主 Agent 接管：由主 Agent 自己补做；跳过：报告列为缺口。
              </div>
            </div>
          )}
        </>
      ) : (
        <div className="empty">该步骤尚未创建执行实例，等待主 Agent 推进。</div>
      )}
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function ExecutionList({
  snap,
  onRecover,
  onRecoverTask,
}: {
  snap: Snapshot;
  onRecover?: (executionId: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => Promise<void>;
  onRecoverTask?: () => void;
}) {
  const [busy, setBusy] = useState<string | null>(null);
  const act = async (executionId: string, mode: 'review' | 'redelegate' | 'main' | 'skip') => {
    if (!onRecover) return;
    if (!window.confirm('确认执行该恢复操作？')) return;
    setBusy(executionId);
    try {
      await onRecover(executionId, mode);
    } finally {
      setBusy(null);
    }
  };
  const latestMainId = latestMainExecution(snap)?.id;
  const visibleExecutions = snap.executions.filter((e) => e.role !== 'main' || e.id === latestMainId);
  return (
    <div className="exec-list">
      {visibleExecutions.map((execution) => {
        const recoverable =
          execution.role !== 'main' &&
          (['FAILED', 'UNKNOWN', 'STOPPED'].includes(execution.status) ||
            (execution.status === 'SUBMITTED' && Boolean(execution.pendingResultId)));
        return (
          <div className="exec-card" key={execution.id}>
            <div className="exec-head">
              <span className="exec-role">{roleLabel(execution.role)}</span>
              <span className={`pill tone-${executionDisplay(execution).tone}`}>{executionDisplay(execution).label}</span>
              <span className="hint">gen {execution.generation}</span>
            </div>
            <div className="exec-meta mono">{short(execution.id, 18)}</div>
            <div className="hint">{executionDisplay(execution).detail}</div>
            <div className="exec-stats">
              <span>工具 {execution.toolCalls}</span>
              <span>结论 {execution.findings}</span>
              <span>环境 {label(execution.cleanupState)}</span>
            </div>
            {execution.error && <div className="detail-error compact">失败原因：{clip(humanizeError(execution.error), 180)}</div>}
            {execution.progress && execution.runState === 'RUNNING' && (
              <div className="progress-row">
                <div className="progress-bar"><div style={{ width: `${execution.progress.percent ?? 30}%` }} /></div>
                <span>{execution.progress.label}</span>
              </div>
            )}
            {execution.progress && execution.runState !== 'RUNNING' && (
              <div className="hint">上次进度：{execution.progress.label}</div>
            )}
            {execution.role === 'main' &&
              onRecoverTask &&
              (execution.cleanupState === 'RELEASED' || ['FAILED', 'UNKNOWN', 'STOPPED'].includes(execution.status)) && (
                <div className="exec-actions">
                  <button className="btn primary compact" disabled={busy === execution.id} onClick={() => { if (window.confirm('唤醒主 Agent 继续处理这个任务？')) onRecoverTask(); }}>
                    唤醒主 Agent
                  </button>
                  <span className="hint">从持久会话恢复，不重跑已验收子 Agent</span>
                </div>
              )}
            {recoverable && onRecover && (
              <div className="exec-actions">
                {execution.pendingResultId && (
                  <button className="btn primary compact" disabled={busy === execution.id} onClick={() => act(execution.id, 'review')}>复核已有结果</button>
                )}
                <button className="btn compact" disabled={busy === execution.id} onClick={() => act(execution.id, 'redelegate')}>重新委派</button>
                <button className="btn compact" disabled={busy === execution.id} onClick={() => act(execution.id, 'main')}>主 Agent 接管</button>
                <button className="btn danger compact" disabled={busy === execution.id} onClick={() => act(execution.id, 'skip')}>跳过</button>
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function RequestCards({
  snap,
  onChanged,
  canAnswer,
}: {
  snap: Snapshot;
  onChanged: () => void;
  canAnswer: boolean;
}) {
  const pending = snap.requests.filter((r) => r.status === 'PENDING');
  const resolved = snap.requests.filter((r) => r.status !== 'PENDING').slice(0, 6);
  return (
    <div className="cards">
      {pending.length === 0 && resolved.length === 0 && <div className="empty">暂无待处理的卡片。</div>}
      {pending.map((request) => (
        <PendingCard key={request.id} request={request} taskId={snap.task.id} onChanged={onChanged} canAnswer={canAnswer} />
      ))}
      {resolved.map((request) => (
        <div className="card card-resolved" key={request.id}>
          <div className="card-head">
            <span className={`pill tone-${statusTone(request.status)}`}>
              {request.isCheckpoint ? '范围确认' : request.kind === 'approval' ? '审批' : '问题'} · {label(request.status)}
            </span>
            <span className="pill tone-neutral">发起：{roleLabel(request.role)}</span>
            <span className="mono">{short(request.id)}</span>
          </div>
          <div className="card-title">{request.title}</div>
          <div className="card-body">{request.body}</div>
          {request.answer && (
            <div className="card-answer">
              答复：{request.answer.value ?? (request.answer.decision === 'approve' ? '确认' : '拒绝')}
              {request.answer.note ? `（${request.answer.note}）` : ''}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

export function RequestCard({
  request,
  taskId,
  onChanged,
  canAnswer,
}: {
  request: Snapshot['requests'][number];
  taskId: string;
  onChanged: () => void;
  canAnswer: boolean;
}) {
  if (request.status === 'PENDING') {
    return <PendingCard request={request} taskId={taskId} onChanged={onChanged} canAnswer={canAnswer} />;
  }
  return (
    <div className="card card-resolved" key={request.id}>
      <div className="card-head">
        <span className={`pill tone-${statusTone(request.status)}`}>
          {request.isCheckpoint ? '范围确认' : request.kind === 'approval' ? '审批' : '问题'} · {label(request.status)}
        </span>
        <span className="pill tone-neutral">发起：{roleLabel(request.role)}</span>
        <span className="mono">{short(request.id)}</span>
      </div>
      <div className="card-title">{request.title}</div>
      <div className="card-body">{request.body}</div>
      {request.answer && (
        <div className="card-answer">
          答复：{request.answer.value ?? (request.answer.decision === 'approve' ? '确认' : '拒绝')}
          {request.answer.note ? `（${request.answer.note}）` : ''}
        </div>
      )}
    </div>
  );
}

function PendingCard({
  request,
  taskId,
  onChanged,
  canAnswer,
}: {
  request: Snapshot['requests'][number];
  taskId: string;
  onChanged: () => void;
  canAnswer: boolean;
}) {
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const expires = new Date(request.expiresAt).toLocaleTimeString('zh-CN', { hour12: false });

  const submit = async (body: { value?: string; decision?: 'approve' | 'reject'; note?: string }) => {
    setBusy(true);
    setError(null);
    try {
      await answerRequest(taskId, request.id, body);
      onChanged();
    } catch (err: any) {
      setError(err.message ?? '提交失败');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className={`card card-pending ${request.kind === 'approval' ? 'card-approval' : ''} ${request.isCheckpoint ? 'card-checkpoint' : ''}`}>
      <div className="card-head">
        <span className="pill tone-warn">{request.isCheckpoint ? '开始前需要你确认' : request.kind === 'approval' ? '等待确认' : 'Agent 需要你确认'}</span>
        <span className="pill tone-neutral">发起：{roleLabel(request.role)}</span>
        <span className="mono">{short(request.id)}</span>
        <span className="card-expiry">{expires} 过期</span>
      </div>
      <div className="card-title">{request.title}</div>
      <div className="card-body pre">{request.body}</div>
      {!canAnswer && <div className="hint card-readonly">当前身份没有该任务的答复权限，卡片为只读。</div>}
      {request.kind === 'approval' ? (
        <div className="card-actions">
          <button className="btn primary" disabled={!canAnswer || busy} onClick={() => submit({ decision: 'approve', note: text || undefined })}>
            确认
          </button>
          <button className="btn danger" disabled={!canAnswer || busy} onClick={() => submit({ decision: 'reject', note: text || undefined })}>
            拒绝
          </button>
          <input className="input" placeholder="备注（可选）" value={text} onChange={(e) => setText(e.target.value)} />
        </div>
      ) : (
        <div className="card-actions column">
          {request.options.length > 0 && (
            <div className="option-row">
              {request.options.map((option) => (
                <button key={option} className="btn" disabled={!canAnswer || busy} onClick={() => submit({ value: option })}>
                  {option}
                </button>
              ))}
            </div>
          )}
          <div className="option-row">
            <input
              className="input"
              placeholder={request.options.length ? '或输入自定义答复' : '请输入答复'}
              value={text}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && text.trim()) submit({ value: text.trim() });
              }}
            />
            <button className="btn primary" disabled={!canAnswer || busy || !text.trim()} onClick={() => submit({ value: text.trim() })}>
              提交答复
            </button>
          </div>
        </div>
      )}
      {error && <div className="form-error">{error}</div>}
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function ArtifactList({ snap }: { snap: Snapshot }) {
  const artifacts = snap.artifacts.filter((a) => a.kind !== 'web_source');
  const webSources = Array.from(
    snap.artifacts
      .filter((a) => a.kind === 'web_source')
      .reduce((map, artifact) => {
        const version = artifact.versions[artifact.versions.length - 1];
        const url = version?.meta?.url ?? artifact.id;
        const existing = map.get(url);
        if (existing) existing.count += 1;
        else map.set(url, { url, title: artifact.name, count: 1, version });
        return map;
      }, new Map<string, { url: string; title: string; count: number; version: any }>())
      .values(),
  );
  const results = snap.results;
  return (
    <div className="artifacts">
      <div className="panel-head">
        <h3>交付物</h3>
        <span className="hint">版本不可覆盖；右侧标注产出 Agent</span>
      </div>
      {artifacts.length === 0 && <div className="empty">暂无产物。</div>}
      {artifacts.map((artifact) => (
        <div className="artifact" key={artifact.id}>
          <div className="artifact-head">
            <span className={`pill tone-${artifact.kind === 'report' ? 'ok' : artifact.kind === 'web_source' ? 'warn' : 'neutral'}`}>
              {artifact.kind === 'report' ? '报告' : artifact.kind === 'web_source' ? '公开来源' : '材料'}
            </span>
            <span className="artifact-name">{artifact.name}</span>
            <span className="hint">v{artifact.currentVersion}</span>
          </div>
          <div className="artifact-versions">
            {[...artifact.versions].reverse().map((version) => (
              <div className="artifact-version" key={version.id}>
                <span className="mono">v{version.version}</span>
                <span className="pill tone-neutral">
                  {version.createdByRole ? roleLabel(version.createdByRole) : artifact.kind === 'material' ? '用户上传' : '—'}
                </span>
                <span className="mono hint">{version.digest.slice(0, 12)}…</span>
                <span className="hint">{new Date(version.createdAt).toLocaleString('zh-CN')}</span>
                {version.kind === 'report' && (
                  <a className="link" href={`/api/tasks/${snap.task.id}/artifacts/${version.id}`} target="_blank" rel="noreferrer">
                    下载
                  </a>
                )}
                {version.kind === 'web_source' && version.meta?.url && (
                  <a className="link" href={version.meta.url} target="_blank" rel="noreferrer">
                    打开来源
                  </a>
                )}
              </div>
            ))}
          </div>
        </div>
      ))}
      {webSources.length > 0 && (
        <>
          <div className="panel-head" style={{ marginTop: 18 }}>
            <h3>公开来源</h3>
            <span className="hint">{webSources.length} 个页面</span>
          </div>
          <div className="web-sources">
            {webSources.map((source) => (
              <div className="web-source" key={source.url}>
                <div className="web-source-title">{source.title}</div>
                <div className="web-source-meta">
                  <a className="link mono" href={source.url} target="_blank" rel="noreferrer">
                    {hostOf(source.url)}
                  </a>
                  {source.count > 1 && <span className="hint">抓取 {source.count} 次（复用正文）</span>}
                  <span className="hint mono">{(source.version?.digest ?? '').slice(0, 10)}…</span>
                </div>
              </div>
            ))}
          </div>
        </>
      )}
      <div className="panel-head" style={{ marginTop: 18 }}>
        <h3>分项交付</h3>
        <span className="hint">每个专业 Agent 提交了什么、是否验收</span>
      </div>
      {results.length === 0 && <div className="empty">暂无子结果。</div>}
      {results.map((result) => (
        <div className="result" key={result.id}>
          <div className="result-head">
            <span className="pill tone-neutral">{roleLabel(result.role)}</span>
            <span className={`pill tone-${statusTone(result.reviewState)}`}>{label(result.reviewState)}</span>
            <span className="mono">{short(result.executionId)}</span>
            <span className="hint">req v{result.requirementVersion}</span>
          </div>
          <div>{result.summary}</div>
          {result.unresolved.length > 0 && (
            <ul className="unresolved">
              {result.unresolved.slice(0, 8).map((item) => <li key={item}>{item}</li>)}
            </ul>
          )}
        </div>
      ))}
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function FindingsPanel({ snap }: { snap: Snapshot }) {
  const [expanded, setExpanded] = useState<string | null>(null);
  const sections = reportSections(snap);
  const report = snap.artifacts.find((a) => a.kind === 'report');
  const reportVersion = report?.versions[report.versions.length - 1];

  return (
    <div className="findings">
      <div className="panel-head">
        <h3>结论与依据</h3>
        <span className="hint">点击展开完整链条：报告章节 → 结论 → 执行者 → 证据 → 处理记录</span>
      </div>
      {snap.findings.length === 0 && <div className="empty">暂无已记录的结论。</div>}
      <div className="finding-list">
        {snap.findings.map((finding) => {
          const isOpen = expanded === finding.id;
          const citedSections = sections.filter((s) => (s.findingIds ?? []).includes(finding.id));
          const result = snap.results.find((r) => r.id === finding.resultId);
          const review = snap.audit
            .filter((e) => e.type === 'result.reviewed' && e.payload?.resultId === finding.resultId)
            .slice(-1)[0];
          const execution = snap.executions.find((e) => e.id === finding.executionId);
          return (
            <div className={`finding ${isOpen ? 'open' : ''}`} key={finding.id}>
              <button className="finding-head finding-toggle" onClick={() => setExpanded(isOpen ? null : finding.id)}>
                <span className={`pill tone-${finding.state === 'CONFIRMED' ? 'ok' : 'neutral'}`}>{finding.state === 'CONFIRMED' ? '已确认' : '待验收'}</span>
                <span className="finding-title">{finding.title}</span>
                <span className="pill tone-neutral">{roleLabel(finding.role)}</span>
                <span className="mono">{finding.key}</span>
                <span className="finding-chevron">{isOpen ? '收起' : '展开依据链'}</span>
              </button>
              <div className="finding-statement">{finding.statement}</div>
              {isOpen && (
                <div className="chain">
                  <div className="chain-step">
                    <div className="chain-label">1. 报告位置</div>
                    {citedSections.length > 0 ? (
                      <div className="chain-chips">
                        {citedSections.map((s) => <span className="pill tone-ok" key={s.key}>{s.title}</span>)}
                      </div>
                    ) : (
                      <div className="hint">尚未被报告版本引用（可能是草稿结论或待验收项）</div>
                    )}
                  </div>
                  <div className="chain-connector" />
                  <div className="chain-step">
                    <div className="chain-label">2. 结论与执行者</div>
                    <div className="chain-card">
                      <div>{finding.statement}</div>
                      <div className="chain-meta">
                        <span>{roleLabel(finding.role)}</span>
                        <span className="mono">{short(finding.executionId, 16)}</span>
                        {result && <span className={`pill tone-${statusTone(result.reviewState)}`}>结果 {label(result.reviewState)}</span>}
                        {!result && <span className="hint">主 Agent 直接记录</span>}
                      </div>
                    </div>
                  </div>
                  <div className="chain-connector" />
                  <div className="chain-step">
                    <div className="chain-label">3. 证据 · {finding.evidence.length} 条</div>
                    <div className="chain-evidence-list">
                      {finding.evidence.map((item) => (
                        <div className="chain-evidence" key={item.id}>
                          <div className="chain-evidence-head">
                            <span className="chain-source-name">{item.materialName}</span>
                            {item.locator?.type === 'web' && item.locator?.url ? (
                              <a className="link mono" href={item.locator.url} target="_blank" rel="noreferrer">
                                {hostOf(item.locator.url)}
                              </a>
                            ) : (
                              <span className="hint">{typeof item.locator === 'object' ? JSON.stringify(item.locator) : String(item.locator)}</span>
                            )}
                            <span className="hint mono">sha256 {item.digest.slice(0, 12)}…</span>
                          </div>
                          <blockquote className="chain-quote">{item.quote}</blockquote>
                        </div>
                      ))}
                    </div>
                  </div>
                  <div className="chain-connector" />
                  <div className="chain-step">
                    <div className="chain-label">4. 处理与验收记录</div>
                    <div className="chain-card">
                      {review ? (
                        <div>
                          <div>
                            验收：<strong>{review.payload?.decision === 'accept' ? '通过' : '要求返工'}</strong>
                            {review.payload?.feedback ? ` — ${review.payload.feedback}` : ''}
                          </div>
                          <div className="hint">
                            {time(review.occurredAt)} · {review.actor?.type}:{short(review.actor?.id, 14)}
                            {review.payload?.acceptedPreviousRequirement ? ' · 已显式确认旧需求版本仍适用' : ''}
                          </div>
                        </div>
                      ) : (
                        <div className="hint">主 Agent 直接记录，未经过子结果验收。</div>
                      )}
                      {execution && (
                        <div className="chain-tools">
                          {execution.activity.slice(0, 5).map((step, idx) => (
                            <span className="chain-tool" key={`${step.at}-${idx}`}>
                              {toolLabel(step.toolId)} · {label(step.state)}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  </div>
                  {reportVersion && (
                    <div className="hint chain-report">
                      报告版本：v{reportVersion.version} · {reportVersion.digest.slice(0, 12)}… · 生成于 {time(reportVersion.createdAt)}
                    </div>
                  )}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function auditSummary(event: Snapshot['audit'][number], roleOverride?: string | null): { title: string; detail: string; tone: string } {
  const p: any = event.payload ?? {};
  const role = roleLabel(roleOverride ?? p.role);
  switch (event.type) {
    case 'task.created':
      return { title: '创建任务', detail: `${p.title ?? ''} · 场景 ${p.scenarioId ?? ''}@${p.scenarioVersion ?? ''}`, tone: 'neutral' };
    case 'plan.updated':
      return {
        title: p.nodeId ? `更新任务图 · ${p.nodeId}` : '提交任务图',
        detail: p.status ? `节点 → ${label(p.status)}${p.planVersion ? ` · 计划 v${p.planVersion}` : ''}` : `计划 v${p.planVersion ?? ''}`,
        tone: 'neutral',
      };
    case 'execution.created':
      return { title: '启动专业执行', detail: `${role}${p.generation ? ` · 第 ${p.generation} 代` : ''}${p.goal ? ` · ${clip(p.goal, 100)}` : ''}`, tone: 'neutral' };
    case 'execution.started':
      return { title: '执行启动', detail: role, tone: 'neutral' };
    case 'execution.running':
      return { title: '执行中', detail: `${role}${p.role ? '' : ''}${p.assignmentGoal ? ` · ${clip(p.assignmentGoal, 90)}` : ''}`, tone: 'warn' };
    case 'execution.idle':
      return { title: '执行告一段落', detail: `${role} 空闲${p.aborted ? ' · 已中止' : ''}`, tone: 'neutral' };
    case 'execution.failed':
      return { title: '执行失败', detail: `${role} · ${p.reason ?? p.error ?? '未知原因'}`, tone: 'bad' };
    case 'execution.stopped':
      return { title: '执行停止', detail: `${role}${p.reason ? ` · ${p.reason}` : ''}`, tone: 'bad' };
    case 'execution.accepted':
      return { title: '子结果验收通过', detail: `${role} · 已释放该执行`, tone: 'ok' };
    case 'execution.rework_requested':
      return { title: '要求返工', detail: `${role} · ${clip(p.feedback ?? '', 160)}`, tone: 'warn' };
    case 'execution.waiting_user':
      return { title: '等待用户确认', detail: `${role} · 提问卡已发出`, tone: 'warn' };
    case 'result.submitted':
      return { title: '提交子结果', detail: `${role} · ${clip(p.summary ?? '', 160)}`, tone: 'neutral' };
    case 'result.reviewed':
      return {
        title: p.decision === 'accept' ? '验收子结果：通过' : p.decision === 'rework' ? '验收子结果：返工' : '验收记录',
        detail: `${role}${p.feedback ? ` · 意见：${clip(p.feedback, 180)}` : ''}${p.acceptedPreviousRequirement ? ' · 已确认旧需求版本仍适用' : ''}`,
        tone: p.decision === 'accept' ? 'ok' : 'warn',
      };
    case 'tool.started':
      return { title: `开始调用工具 · ${toolLabel(p.toolId)}`, detail: `${role}${p.argsPreview ? ` · ${clip(p.argsPreview, 100)}` : ''}`, tone: 'neutral' };
    case 'tool.completed': {
      let detail = role;
      const preview = typeof p.preview === 'string' ? p.preview : '';
      if (p.toolId === 'af.progress') {
        try {
          const parsed = JSON.parse(preview);
          detail += ` · ${parsed.label ?? ''}${parsed.percent ? ` (${parsed.percent}%)` : ''}`;
        } catch {
          detail += preview ? ` · ${clip(preview, 100)}` : '';
        }
      } else if (p.toolId === 'af.plan' || p.toolId === 'af.plan_update') {
        detail += ' · 任务图已更新';
      } else if (p.toolId === 'af.delegate') {
        detail += ' · 子任务已提交';
      } else if (p.toolId === 'af.submit_result') {
        detail += ' · 结果已提交，等待主 Agent 验收';
      } else if (p.toolId === 'af.review_result') {
        detail += ' · 验收记录已写入';
      } else if (p.toolId === 'af.report_render') {
        detail += ' · 报告版本已生成';
      } else if (p.toolId === 'af.finding_commit') {
        detail += ' · 结论已记录';
      } else if (p.toolId === 'af.ask_user') {
        detail += ' · 已向用户发出确认卡';
      } else if (p.toolId === 'af.web_search' || p.toolId === 'af.web_fetch' || p.toolId === 'af.material_read' || p.toolId === 'af.material_list') {
        detail += '';
      } else {
        detail += preview ? ` · ${clip(preview, 110)}` : '';
      }
      return { title: `工具完成 · ${toolLabel(p.toolId)}`, detail, tone: 'ok' };
    }
    case 'tool.failed':
      return { title: `工具失败 · ${toolLabel(p.toolId)}`, detail: `${role} · ${p.code ?? ''} ${clip(p.error ?? '', 160)}`, tone: 'bad' };
    case 'tool.denied':
      return { title: '工具被策略拒绝', detail: `${role} · ${clip(p.reason ?? '', 160)}`, tone: 'bad' };
    case 'policy.denied':
      return { title: '策略拦截', detail: `${role} · ${clip(p.reason ?? p.code ?? '', 160)}`, tone: 'bad' };
    case 'finding.created':
      return { title: '记录结论', detail: `${role} · ${p.title ?? p.key ?? ''}`, tone: 'ok' };
    case 'web.search':
      return { title: '公网检索', detail: `${role} · ${clip(p.query ?? '', 120)} · ${p.resultCount ?? 0} 条结果`, tone: 'neutral' };
    case 'web.fetched':
      return { title: '抓取公开来源', detail: `${role} · ${clip(p.title ?? p.url ?? '', 120)}${p.reused ? ' · 复用正文' : ''}`, tone: 'neutral' };
    case 'report.rendered':
      return { title: `生成报告 v${p.version ?? ''}`, detail: `${role} · ${p.missingSections?.length ? `缺口 ${p.missingSections.length} 个` : '章节完整'}`, tone: 'ok' };
    case 'report.archived':
      return { title: '归档报告', detail: p.reportVersionId ?? '', tone: 'ok' };
    case 'report.confirmed':
      return { title: '客户经理已复核报告', detail: `${p.confirmedBy ?? ''} · 报告 v${p.version ?? ''}`, tone: 'ok' };
    case 'request.created':
      return { title: '向用户发出确认卡', detail: `${role} · ${p.title ?? p.kind ?? ''}`, tone: 'warn' };
    case 'request.answered':
      return { title: '用户答复问题', detail: `${clip(p.value ?? '', 160)}`, tone: 'ok' };
    case 'request.expired':
      return { title: '确认卡过期', detail: p.requestId ?? '', tone: 'bad' };
    case 'request.cancelled':
      return { title: '确认卡取消', detail: p.reason ?? '', tone: 'bad' };
    case 'context.committed':
      return { title: '写入共享事实', detail: `${p.key ?? ''} = ${clip(p.value ?? '', 100)}`, tone: 'neutral' };
    case 'message.user':
      return { title: '用户消息', detail: `字符 ${p.chars ?? ''}`, tone: 'neutral' };
    case 'message.assistant':
      return { title: 'Agent 回复', detail: clip(p.preview ?? '', 160), tone: 'neutral' };
    case 'action.approved':
      return { title: '用户批准动作', detail: `${p.decision ?? ''} ${p.note ? `· ${clip(p.note, 120)}` : ''}`, tone: 'ok' };
    case 'action.rejected':
      return { title: '用户拒绝动作', detail: `${clip(p.note ?? '', 120)}`, tone: 'bad' };
    case 'action.prepared':
      return { title: '准备受控动作', detail: p.requestId ?? '', tone: 'warn' };
    case 'action.committed':
      return { title: '受控动作已执行', detail: p.archiveId ?? '', tone: 'ok' };
    case 'execution.released':
      return { title: '释放执行环境', detail: `${role}${p.reason ? ` · ${translateReason(p.reason)}` : ''}`, tone: 'ok' };
    case 'task.updated':
      return { title: '任务更新', detail: p.action ? `${p.action} ${p.nodeId ?? p.role ?? ''}` : p.status ?? '', tone: 'neutral' };
    case 'task.needs_attention':
      return { title: '任务需要人工处理', detail: p.reason ?? '', tone: 'bad' };
    case 'artifact.created':
      return { title: '生成交付物', detail: `${p.kind === 'report' ? '报告' : p.kind === 'web_source' ? '公开来源' : '材料'} · ${p.name ?? ''}`, tone: 'ok' };
    case 'delivery.queued':
      return { title: '投递已排队', detail: `${role} · ${p.kind ?? ''}`, tone: 'neutral' };
    case 'delivery.sent':
      return { title: '投递已送达', detail: `${role} · ${p.kind ?? ''}`, tone: 'neutral' };
    case 'execution.unknown':
      return { title: '执行状态待核实', detail: `${role} · ${p.reason ?? ''}`, tone: 'bad' };
    default:
      return { title: event.type, detail: clip(p, 160), tone: statusTone(event.type) };
  }
}

function actorDisplay(event: Snapshot['audit'][number], snap: Snapshot): string {
  if (event.actor.type === 'user') {
    return event.actor.id === 'user_manager' ? '张经理' : event.actor.id;
  }
  if (event.actor.type === 'agent') {
    const execution = snap.executions.find((e) => e.id === event.actor.id);
    return execution ? `${roleLabel(execution.role)} · ${short(event.actor.id, 12)}` : short(event.actor.id, 14);
  }
  if (event.actor.type === 'af') return 'AF Core';
  if (event.actor.type === 'runtime') return 'Pi 运行时';
  return `${event.actor.type}:${event.actor.id}`;
}

function translateReason(reason: string): string {
  const map: Record<string, string> = {
    'process stopped intentionally': '执行进程按预期停止',
    'result accepted': '结果验收通过',
    'task stopped': '任务停止',
    'execution deadline exceeded': '执行超时',
    'review timeout': '等待主 Agent 验收超时',
    'shutdown': '服务关闭',
  };
  return map[reason] ?? reason;
}

export function AuditTimeline({ snap, onExport }: { snap: Snapshot; onExport: () => void }) {
  const [filter, setFilter] = useState('');
  const events = [...snap.audit].reverse();
  const filtered = events.filter((e) => {
    if (!filter) return true;
    const hay = `${e.type} ${e.actor.id} ${e.executionId ?? ''} ${JSON.stringify(e.payload)}`.toLowerCase();
    return hay.includes(filter.toLowerCase());
  });
  return (
    <div className="audit">
      <div className="panel-head">
        <h3>审计时间线</h3>
        <div className="option-row">
          <input className="input compact" placeholder="搜索事件 / Agent / 内容…" value={filter} onChange={(e) => setFilter(e.target.value)} />
          <button className="btn" onClick={onExport} disabled={!snap.access.permissions.includes('export')}>
            导出审计包
          </button>
        </div>
      </div>
      <div className="audit-legend hint">最近 {snap.audit.length} 条，服务端按 seq 追加且不可修改；点“原始字段”查看结构化数据。</div>
      <div className="timeline">
        {filtered.map((event) => {
          const info = auditSummary(event, snap.executions.find((x) => x.id === event.executionId)?.role);
          return (
            <div className={`timeline-item tone-${info.tone}`} key={event.recordId}>
              <div className="timeline-seq">#{event.seq}</div>
              <div className="timeline-body">
                <div className="timeline-head">
                  <span className="event-title">{info.title}</span>
                  <span className="hint">{time(event.occurredAt)}</span>
                  <span className="hint">{actorDisplay(event, snap)}</span>
                  {event.executionId && <span className="pill tone-neutral">{roleLabel(snap.executions.find((e) => e.id === event.executionId)?.role)}</span>}
                </div>
                {info.detail && <div className="timeline-detail">{info.detail}</div>}
                <details className="timeline-raw">
                  <summary>原始字段</summary>
                  <pre>{JSON.stringify(event, null, 2)}</pre>
                </details>
              </div>
            </div>
          );
        })}
        {filtered.length === 0 && <div className="empty">没有匹配的事件。</div>}
      </div>
    </div>
  );
}

export function UsageBar({ snap }: { snap: Snapshot }) {
  const { usage } = snap;
  const tokens = usage.inputTokens + usage.outputTokens;
  return (
    <div className="usage">
      <div className="usage-item">
        <span className="hint">模型调用</span>
        <strong>{usage.modelCalls}/{usage.limits.maxModelCalls}</strong>
      </div>
      <div className="usage-item">
        <span className="hint">tokens</span>
        <strong>{tokens}/{usage.limits.maxModelTokens}</strong>
      </div>
      <div className="usage-item">
        <span className="hint">工具调用</span>
        <strong>{usage.toolCalls}</strong>
      </div>
      <div className="usage-item">
        <span className="hint">并行上限</span>
        <strong>{usage.limits.maxParallelChildren}</strong>
      </div>
    </div>
  );
}
