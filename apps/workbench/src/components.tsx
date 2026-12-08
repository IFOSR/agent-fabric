import { domainAdapter } from '@af/domain-adapter';
import { ReportDownload } from './ReportDownload';
import { Markdown } from './Markdown';
import { NodeResultContent } from './NodeResultContent';
import { useEffect, useMemo, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { currentReport, reviewGraphNodes, REPORT_REVIEW_NODE } from './report-review';
import type { Snapshot, TaskSpec } from './types';
import { answerRequest, getTaskThinking } from './api';
import { AuthorityTag, VerdictChips } from './DomainBand';
import { Pager, usePaged } from './paging';
import { RawJson } from './RawJson';
import { dependencyReview } from './dependency-review';
import { useAgentIdentity } from './agent-identity';
import { AgentLabel } from './AgentLabel';

const STATUS_LABEL: Record<string, string> = {
  CREATED: '已创建',
  ACTIVE: '进行中',
  REVIEWING: '待复核',
  DELIVERED: '已交付',
  STOPPING: '停止中',
  STOPPED: '已停止',
  NEEDS_ATTENTION: '需要处理',
  STARTING: '启动中',
  QUEUED: '排队中',
  SUBMITTED: '待验收',
  REWORK: '需返工',
  ACCEPTED: '已验收',
  VERIFIED: '已核验（自做）',
  FAILED: '失败',
  UNKNOWN: '待核实',
  BLOCKED: '模型调用失败',
  PENDING: '待处理',
  READY: '就绪',
  RUNNING: '进行中',
  WAITING: '等待中',
  DONE: '完成',
  CANCELLED: '已取消',
  STALE: '已过期',
  SUPERSEDED: '已替代（历史）',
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

const ROLE_LABEL: Record<string, string> = { main: '主 Agent', user: '用户', ...domainAdapter.roleLabels };

const TOOL_LABEL: Record<string, string> = {
  'af.plan': '提交任务图',
  'af.plan_update': '更新计划',
  'af.delegate': '委派子 Agent',
  'af.update_assignment': '补充任务要求',
  'af.recover_execution': '恢复子执行',
  'af.review_result': '逐项验收子结果',
  'af.submit_result': '按标准提交结果',
  'af.deliver_self': '记录自做核验',
  'af.context_read': '读取任务上下文',
  'af.context_commit': '写入共享事实',
  'af.ask_user': '向用户提问',
  'af.progress': '上报进度',
  'af.material_list': '列出材料',
  'af.material_read': '读取材料',
  'af.table_parse': '解析表格',
  'af.web_search': '公网检索',
  'af.web_fetch': '抓取公开网页/原始文档',
  'af.rag_search': '本地知识库检索',
  'af.finding_commit': '记录结论',
  'af.calculate': '按领域公式计算',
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
  if (['FAILED', 'STOPPED', 'REJECTED', 'CANCELLED', 'EXPIRED', 'NEEDS_ATTENTION', 'STALE', 'UNKNOWN', 'BLOCKED'].includes(value)) return 'bad';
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

/// Compact local timestamp for dense lists: `11-14 15:32` in the current year,
/// `2025-11-14 15:32` otherwise. Full value belongs in the element's title.
export function dateTime(value: string): string {
  try {
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return value;
    const pad = (n: number) => String(n).padStart(2, '0');
    const day = `${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
    const clock = `${pad(date.getHours())}:${pad(date.getMinutes())}`;
    const sameYear = date.getFullYear() === new Date().getFullYear();
    return sameYear ? `${day} ${clock}` : `${date.getFullYear()}-${day} ${clock}`;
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

const STAGE_LABEL: Record<string, string> = {
  NOT_STARTED: '未开始',
  QUEUED: '排队中',
  RUNNING: '执行中',
  WAITING_USER: '等待你答复',
  STALLED: '停在中途',
  AWAITING_REVIEW: '等待主 Agent 验收',
  FAILED: '等待主 Agent 处理',
  COMPLETED: '已完成',
  REWORKED: '已返工（历史）',
  SKIPPED: '已跳过',
  SUPERSEDED: '已处理（历史）',
  BLOCKED: '模型调用失败',
  MAIN_IDLE: '主 Agent 空闲',
  MAIN_BUSY: '主 Agent 处理中',
  MAIN_PENDING: '等待主 Agent 处理',
  MAIN_WAITING_SUBMISSION: '等待专业 Agent 提交',
  MAIN_PAUSED: '自动续执行已暂停',
  MAIN_INTERRUPTED: '模型输出被截断',
  MAIN_UNAVAILABLE: '主 Agent 不可用',
  COMPACTING: '正在压缩上下文',
  RECOVERY_BLOCKED: '恢复受阻',
  DELIVERY_BLOCKED: '报告生成受阻',
  DISPATCH_BLOCKED: '提交受阻',
};

const STAGE_TONE: Record<string, string> = {
  DELIVERY_BLOCKED: 'bad',
  DISPATCH_BLOCKED: 'bad',
  NOT_STARTED: 'neutral',
  QUEUED: 'warn',
  RUNNING: 'warn',
  WAITING_USER: 'warn',
  STALLED: 'neutral',
  AWAITING_REVIEW: 'warn',
  FAILED: 'bad',
  COMPLETED: 'ok',
  REWORKED: 'neutral',
  SKIPPED: 'neutral',
  SUPERSEDED: 'neutral',
  BLOCKED: 'bad',
  MAIN_IDLE: 'ok',
  MAIN_BUSY: 'warn',
  MAIN_PENDING: 'warn',
  MAIN_WAITING_SUBMISSION: 'warn',
  MAIN_PAUSED: 'bad',
  MAIN_INTERRUPTED: 'warn',
  MAIN_UNAVAILABLE: 'bad',
  COMPACTING: 'warn',
  RECOVERY_BLOCKED: 'bad',
};

const OWNER_LABEL: Record<string, string> = {
  af: 'AF',
  agent: '执行 Agent',
  main: '主 Agent',
  user: '你',
  none: '',
};

const CLEANUP_LABEL: Record<string, string> = {
  PRESENT: '占用中',
  RELEASING: '回收中',
  RELEASED: '已释放',
  ERROR: '异常',
};

export function stageLabel(value: string): string {
  return STAGE_LABEL[value] ?? label(value);
}

export function stageTone(value: string): string {
  return STAGE_TONE[value] ?? statusTone(value);
}

export function ownerLabel(value: string | null | undefined): string {
  return OWNER_LABEL[value ?? 'none'] ?? '';
}

export function cleanupLabel(value: string): string {
  return CLEANUP_LABEL[value] ?? label(value);
}

export function waitingSince(execution: { stage: string; stageSince: string; updatedAt?: string | null }): string {
  // MAIN_PENDING measures the current wait cycle, not the age of an old plan node.
  return execution.stage === 'MAIN_PENDING' && execution.updatedAt ? execution.updatedAt : execution.stageSince;
}

export function elapsedText(since: string | null | undefined, now = Date.now()): string {
  if (!since) return '';
  const ms = now - Date.parse(since);
  if (!Number.isFinite(ms) || ms < 0) return '';
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return '不到 1 分钟';
  if (minutes < 60) return `${minutes} 分钟`;
  const hours = Math.floor(minutes / 60);
  return `${hours} 小时 ${minutes % 60} 分钟`;
}

function useNow(intervalMs = 30_000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(timer);
  }, [intervalMs]);
  return now;
}

function executionDisplay(execution: Snapshot['executions'][number] | undefined): { label: string; tone: string; detail: string } {
  if (!execution) return { label: '未创建', tone: 'neutral', detail: '' };
  const stage = execution.stage ?? (execution.role === 'main' ? 'MAIN_IDLE' : 'NOT_STARTED');
  let detail = {
    NOT_STARTED: '',
    QUEUED: '等待并发名额，自动开始',
    RUNNING: '模型或工具正在处理',
    WAITING_USER: '需要你回复后才能继续',
    STALLED: 'AF 正在自动唤醒；若仍未提交，将由主 Agent 处理',
    AWAITING_REVIEW: '结果已保存，子进程已释放',
    FAILED: '执行失败或未提交，AF 已通知主 Agent 处理',
    COMPLETED: '结果已纳入任务',
    REWORKED: '已创建新的关联执行',
    SKIPPED: '该部分已取消',
    SUPERSEDED: '已有更新的执行或处理决定',
    BLOCKED: '模型/服务调用失败，任务已暂停',
    MAIN_IDLE: '可继续对话',
    MAIN_BUSY: '正在处理任务或子结果',
    MAIN_PENDING: '主 Agent 当前空闲，计划尚有未完成工作',
    MAIN_WAITING_SUBMISSION: '专业 Agent 的结果提交受阻；恢复后主 Agent 将继续验收',
    MAIN_PAUSED: '自动恢复已暂停，需新的继续指令',
    MAIN_INTERRUPTED: '模型输出达到长度上限，AF 将按检查点继续',
    MAIN_UNAVAILABLE: 'AF 正在后台恢复主执行',
    COMPACTING: 'AF 正在从持久化状态压缩上下文，完成后自动继续',
    RECOVERY_BLOCKED: '连续恢复没有新进展，AF 已停止自动重试；成果已保留',
    DELIVERY_BLOCKED: '报告生成遇到重复错误，已保留成果并暂停重试',
    DISPATCH_BLOCKED: '执行与任务步骤失去关联，需恢复派发后继续提交；已有成果保留',
  }[stage] ?? '';
  if (['FAILED', 'BLOCKED', 'MAIN_PAUSED', 'MAIN_INTERRUPTED', 'COMPACTING', 'RECOVERY_BLOCKED', 'DISPATCH_BLOCKED', 'DELIVERY_BLOCKED'].includes(stage) && execution.error) detail = humanizeError(execution.error);
  return { label: stageLabel(stage), tone: stageTone(stage), detail };
}

function executionForNode(snap: Snapshot, node: Snapshot['plan'] extends null ? never : any) {
  if (!snap.plan) return undefined;
  // A reworked node has no live execution id anymore; keep its last execution
  // visible so the return reasons and submission history are not lost.
  return snap.executions.find((e) => e.id === node.executionId)
    ?? [...snap.executions].reverse().find((e) => e.planNodeId === node.nodeId)
    ?? (node.assignee === 'main' && ['PENDING', 'READY', 'RUNNING', 'WAITING', 'FAILED'].includes(node.status) ? latestMainExecution(snap) : undefined);
}

function reportSections(snap: Snapshot): Array<{ key: string; title: string; findingIds: string[]; status: string }> {
  return currentReport(snap)?.version.meta?.sections ?? [];
}

function nodeDisplay(snap: Snapshot, node: NonNullable<Snapshot['plan']>['nodes'][number]) {
  if (node.nodeId === REPORT_REVIEW_NODE) {
    const state = currentReport(snap)?.state;
    if (['STOPPED', 'STOPPING'].includes(snap.task.status)) return { label: '已停止', tone: 'neutral', detail: '任务已停止' };
    return state === 'superseded' ? { label: '等待新版', tone: 'neutral', detail: '旧版已进入修订，不再等待确认' }
      : state === 'confirmed' ? { label: '已复核', tone: 'ok', detail: '报告已经确认' }
      : { label: '待用户复核', tone: 'warn', detail: '点击查看章节、结论与证据' };
  }
  const review = dependencyReview(snap, node);
  if (review) return { label: '待复核', tone: 'warn', detail: review };
  if (node.status === 'DONE') return { label: '已完成', tone: 'ok', detail: '' };
  if (['STOPPED','STOPPING'].includes(snap.task.status)) return { label: '已停止', tone: 'neutral', detail: '任务已停止，已有成果保留' };
  const work = nodeWork(snap,node);
  if (work.requests.length) return { label: '需要你处理', tone: 'warn', detail: work.requests[0].title };
  if (work.waiting.length && ['PENDING','READY','WAITING'].includes(node.status)) return { label: '等待前置步骤', tone: 'neutral', detail: `等待${work.waiting.map(n=>n.title).join('、')}` };
  if (work.rework && !work.execution?.error && node.status === 'RUNNING') return { label: '修订中', tone: 'warn', detail: work.rework.feedback };

  if (node.status === 'CANCELLED' || node.status === 'STALE') return { label: '已跳过', tone: 'neutral', detail: '' };
  if (node.assignee === 'main') {
    const mainExecution = latestMainExecution(snap);
    if (mainExecution && ['MAIN_PAUSED', 'MAIN_INTERRUPTED'].includes(mainExecution.stage)) return executionDisplay(mainExecution);
    if (mainExecution?.stage === 'BLOCKED') {
      return { label: '模型调用失败', tone: 'bad', detail: '主 Agent 模型调用失败，任务已暂停' };
    }
    const depsDone = node.deps.every(
      (dep: string) => snap.plan?.nodes.find((candidate) => candidate.nodeId === dep)?.status === 'DONE',
    );
    if (node.status === 'FAILED') return { label: '等待主 Agent 处理', tone: 'bad', detail: '该节点失败，等待主 Agent 重试或接管' };
    if (node.status === 'PENDING' && !depsDone) return { label: '等待前置步骤', tone: 'neutral', detail: '依赖节点尚未完成' };
    if (['PENDING', 'READY', 'RUNNING', 'WAITING'].includes(node.status)) {
      return { label: '等待主 Agent 完成', tone: 'warn', detail: '该节点由主 Agent 负责，尚未完成' };
    }
  }
  if (node.status === 'FAILED') return { label: '执行失败', tone: 'bad', detail: '' };
  if (node.status === 'PENDING' || node.status === 'READY') return { label: '未开始', tone: 'neutral', detail: '' };
  const execution = executionForNode(snap, node);
  if (execution) return executionDisplay(execution);
  return { label: label(node.status), tone: statusTone(node.status), detail: '' };
}

/* ------------------------------------------------------------------ *
 * DAG
 * ------------------------------------------------------------------ */

type WorkNode = NonNullable<Snapshot['plan']>['nodes'][number];
function nodeWork(snap: Snapshot, node: WorkNode) {
  const execution = executionForNode(snap, node);
  const history = snap.results.filter(r => r.planNodeId === node.nodeId || (!r.planNodeId && r.executionId === node.executionId));
  const latest = history.at(-1);
  const result = [...history].reverse().find(r => r.executionId === execution?.id) ?? latest;
  const accepted = result && ['ACCEPTED', 'VERIFIED'].includes(result.reviewState) && result.currentApplicable !== false;
  const rework = !accepted ? [...history].reverse().find(r => r.review?.decision === 'rework')?.review : undefined;
  const executionIds = new Set(snap.executions.filter(e => e.planNodeId === node.nodeId).map(e => e.id));
  if (node.executionId) executionIds.add(node.executionId);
  const requests = snap.requests.filter(r => r.status === 'PENDING' && executionIds.has(r.executionId));
  const findings = snap.findings.filter(f => result ? (result.findingRefs?.includes(f.id) || f.resultId === result.id)
    : f.executionId === execution?.id && f.state === 'CONFIRMED');
  const waiting = node.deps.map(id => snap.plan?.nodes.find(n => n.nodeId === id)).filter((n): n is WorkNode => !!n)
    .filter(n => n.status !== 'DONE' || !!dependencyReview(snap, n));
  return { execution, result, accepted, rework, requests, findings, waiting };
}
function workDescription(snap: Snapshot, node: WorkNode) {
  const work = nodeWork(snap, node);
  if (['STOPPED','STOPPING'].includes(snap.task.status)) return '任务已停止，已有成果保留';
  if (work.requests.length) return `需要你处理：${work.requests[0].title}`;
  const review = dependencyReview(snap, node);
  if (review) return review;
  if (node.status === 'DONE') return work.result ? '成果已验收，点击查看结论与完整内容' : '工作已完成，点击查看详情';
  if (work.waiting.length) return `等待「${work.waiting.map(n => n.title).join('」「')}」完成后继续`;
  if (work.execution?.error) return humanizeError(work.execution.error);
  if (work.rework) return work.rework.reworkItems?.[0]?.issue || work.rework.feedback || '正在按验收意见修订';
  if (work.execution?.runState === 'RUNNING') return work.execution.progress?.label || '正在开展本步骤分析';
  if (work.result?.reviewState === 'PENDING') return '成果已提交，等待主 Agent 验收';
  return node.status === 'PENDING' || node.status === 'READY' ? '等待安排本步骤工作' : '等待下一步处理';
}

export function PlanGraph({
  snap,
  reviewPanel,
  reviewer,
  onQuestions,
}: {
  snap: Snapshot;
  reviewPanel?: ReactNode;
  reviewer?: string;
  onQuestions?: () => void;
}) {
  const agentStyle = useAgentIdentity();
  const [selected, setSelected] = useState<string | null>(null);
  const reviewDetailRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (selected && selected !== REPORT_REVIEW_NODE) {
      document.getElementById('selected-work-detail')?.scrollIntoView({ block: 'nearest' });
    }
  }, [selected]);
  const selectReview = () => {
    setSelected(REPORT_REVIEW_NODE);
    window.requestAnimationFrame(() => reviewDetailRef.current?.scrollIntoView({ block: 'start' }));
  };
  const review = currentReport(snap);
  const latestMain = latestMainExecution(snap);
  const mainActive = latestMain?.stage === 'MAIN_BUSY';
  const nodes = reviewGraphNodes(snap);
  const nodeMap = new Map(nodes.map((n) => [n.nodeId, n]));
  const depthCache = new Map<string, number>();
  const depth = (id: string, stack = new Set<string>()): number => {
    if (depthCache.has(id)) return depthCache.get(id)!;
    if (stack.has(id)) return 0;
    const node = nodeMap.get(id);
    if (id === REPORT_REVIEW_NODE) {
      const level = Math.max(-1, ...nodes.filter((n) => n.nodeId !== REPORT_REVIEW_NODE).map((n) => depth(n.nodeId))) + 1;
      depthCache.set(id, level);
      return level;
    }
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
  const NW = 252;
  const NH = 142;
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
  const [fitScale, setFitScale] = useState(1);
  const [zoom, setZoom] = useState<number | null>(null);
  const scale = zoom ?? fitScale;
  const clampZoom = (value: number) => Math.max(0.3, Math.min(2.5, value));
  const zoomBy = (factor: number) => setZoom((current) => clampZoom((current ?? fitScale) * factor));
  const zoomIn = () => zoomBy(1.2);
  const zoomOut = () => zoomBy(1 / 1.2);
  const resetZoom = () => setZoom(null);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => setFitScale(Math.max(el.clientWidth < 700 ? 0.8 : 0.6, Math.min(1, (el.clientWidth - 4) / width)));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [width]);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      const factor = event.deltaY < 0 ? 1.12 : 1 / 1.12;
      setZoom((current) => clampZoom((current ?? fitScale) * factor));
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [fitScale]);

  const workNodes = nodes.filter(n => n.nodeId !== REPORT_REVIEW_NODE);
  const done = workNodes.filter(n => nodeDisplay(snap,n).label === '已完成');
  const working = workNodes.filter(n => nodeWork(snap,n).execution?.runState === 'RUNNING' && n.status !== 'DONE');
  const pending = snap.requests.filter(r => r.status === 'PENDING');
  const attention = workNodes.filter(n => dependencyReview(snap,n) || (n.status !== 'DONE' && (nodeWork(snap,n).execution?.error || nodeWork(snap,n).rework || n.status === 'FAILED')));
  if (!nodes.length) return <div className="empty">{['STOPPED','STOPPING'].includes(snap.task.status) ? '任务已停止，尚未形成工作计划。' : '正在梳理任务，工作计划形成后将在这里展示。'}</div>;

  return (
    <div className="dag-section">
      {review && <div className="review-map-notice">
        <div><strong>{review.state === 'superseded' ? '旧报告已进入修改流程，等待新版报告' : review.state === 'confirmed' ? '报告已完成用户复核' : `当前待复核：报告 v${review.version.version}`}</strong>
          <p>{review.state === 'superseded' ? '当前研究步骤由主 Agent 推进；生成新版后再由用户复核。' : `复核责任：${reviewer ?? '任务负责人及有操作权限的协作者'}。检查报告章节、关键结论和证据，再确认或提出修改。`}</p></div>
        <button className="btn" onClick={selectReview}>查看复核内容</button>
      </div>}
      <section className="work-overview" aria-label="任务进展">
        <div><span className="work-overview-label">任务进展</span><h3>{done.length} / {workNodes.length} 个步骤已完成</h3>
          <p>{['STOPPED','STOPPING'].includes(snap.task.status) ? '任务已停止，已有成果保留。'
            : done.length === workNodes.length ? review ? '分析成果已完成，报告状态见上方。' : snap.historicalGraph ? '所选执行记录中的步骤已完成。' : '各步骤已完成，等待汇总交付。'
            : working.length ? `正在进行：${working.map(n => n.title).join('、')}`
            : mainActive ? '正在协调任务、验收成果或汇总报告。' : '查看下方步骤，了解等待原因和下一步。'}</p>
        </div>
        {pending.length > 0 && (snap.historicalGraph ? <span className="hint">当时有 {pending.length} 项待答复</span> : <button className="btn primary" onClick={onQuestions}>需要你处理 {pending.length} 项</button>)}
      </section>
      {attention.length > 0 && <div className="work-attention" aria-label="需要关注的步骤">
        <strong>需要关注</strong>{attention.map(node => <button className="work-attention-item" key={node.nodeId} onClick={() => setSelected(node.nodeId)}><span>{node.title}</span><span>{clip(workDescription(snap,node),100)}</span><span aria-hidden="true">查看 →</span></button>)}
      </div>}
      <div className="dag-legend"><span>箭头表示先后依赖；点击步骤查看进展、成果和依据。</span></div>
      <div className="dag-toolbar" role="group" aria-label="执行图缩放">
        <span className="dag-zoom-label">缩放</span>
        <button
          type="button"
          className="btn compact dag-zoom-btn"
          onClick={zoomOut}
          disabled={scale <= 0.3 + 1e-9}
          aria-label="缩小执行图"
          title="缩小（Ctrl/⌘ + 滚轮）"
        >−</button>
        <button
          type="button"
          className="btn compact dag-zoom-value"
          onClick={resetZoom}
          aria-label={`当前缩放 ${Math.round(scale * 100)}%，点击恢复适应宽度`}
          title="恢复适应宽度"
        >{Math.round(scale * 100)}%</button>
        <button
          type="button"
          className="btn compact dag-zoom-btn"
          onClick={zoomIn}
          disabled={scale >= 2.5 - 1e-9}
          aria-label="放大执行图"
          title="放大（Ctrl/⌘ + 滚轮）"
        >+</button>
        <button type="button" className="btn compact" onClick={resetZoom} title="按容器宽度自动适应">适应宽度</button>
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
            const display = nodeDisplay(snap, node);
            const tone = display.tone;
            return (
              <button
                key={node.nodeId}
                className={`dag-node ${mainNode ? 'is-main' : userNode ? 'is-user' : 'is-sub'} ${selected === node.nodeId ? 'selected' : ''} tone-border-${tone}`}
                style={{ left: p.x, top: p.y, width: NW, height: NH, ...agentStyle(node.assignee) }}
                aria-expanded={selected === node.nodeId}
                aria-controls={node.nodeId !== REPORT_REVIEW_NODE ? 'selected-work-detail' : undefined}
                onClick={() => node.nodeId === REPORT_REVIEW_NODE ? selectReview() : setSelected(selected === node.nodeId ? null : node.nodeId)}
              >
                <div className="dag-node-top">
                  <span className={`dag-role${userNode ? '' : ' agent-identity'}`}>{node.nodeId === REPORT_REVIEW_NODE ? '用户复核' : roleLabel(node.assignee)}</span>
                  <span className={`pill tone-${tone}`}>{display.label}</span>
                </div>
                <div className="dag-title">{node.title}</div>
                <div className={`dag-description ${display.label === '待复核' ? 'dag-review' : ''}`} title={node.nodeId === REPORT_REVIEW_NODE ? display.detail : workDescription(snap,node)}>
                  {node.nodeId === REPORT_REVIEW_NODE ? display.detail : workDescription(snap,node)}
                </div>
              </button>
            );
          })}
        </div>
        </div>
      </div>
      {selectedNode?.nodeId === REPORT_REVIEW_NODE && <div ref={reviewDetailRef}>{reviewPanel}</div>}
      {selectedNode && selectedNode.nodeId !== REPORT_REVIEW_NODE && (
        <NodeDetail
          key={selectedNode.nodeId}
          onQuestions={onQuestions}
          snap={snap}
          node={selectedNode}
          execution={executionForNode(snap, selectedNode)}
          onClose={() => setSelected(null)}
        />
      )}
    </div>
  );
}

function standardResponseTone(status: string) {
  return status === 'met' ? 'ok' : status === 'not_applicable' ? 'neutral' : 'bad';
}

/** Assignment record is an audit record: render exactly what was stored and
 *  never infer a reason. Legacy rows without it stay “未记录”. */
export function assignmentSummary(basis: any): string {
  const record = basis?.assignment;
  const owner = typeof record?.ownerBasis === 'string' ? record.ownerBasis : '';
  const label = owner === 'specialist'
    ? '专业角色（职能匹配）'
    : owner === 'no-specialist'
      ? '无匹配专业角色，主 Agent 自做'
      : owner === 'takeover'
        ? '主 Agent 接管（已记录责任变更）'
        : '未记录';
  const available: string[] = Array.isArray(record?.specialistRolesAvailable) ? record.specialistRolesAvailable : [];
  if (!owner) return available.length ? `未记录（模块允许专业角色：${available.join('、')}）` : '未记录';
  return available.length ? `${label}；模块允许专业角色：${available.join('、')}` : label;
}

/** Takeover claims are shown with their evidence so the record can be checked:
 *  the prior owner, the reason class, the attempts and the referenced execution. */
export function takeoverSummary(basis: any): string {
  const claim = basis?.assignment?.takeover;
  if (!claim || typeof claim !== 'object') return '';
  const previous = typeof claim.previousOwner === 'string' ? claim.previousOwner : '未记录';
  const reason = claim.reason === 'failed'
    ? '执行失败且恢复无效'
    : claim.reason === 'blocked'
      ? '阻塞（缺数据/授权/业务决定）'
      : typeof claim.reason === 'string' && claim.reason
        ? claim.reason
        : '未记录';
  const attempts = typeof claim.attempts === 'string' && claim.attempts ? claim.attempts : '未记录';
  const from = typeof claim.fromExecutionId === 'string' && claim.fromExecutionId
    ? `执行 ${claim.fromExecutionId}`
    : typeof claim.fromNodeId === 'string' && claim.fromNodeId
      ? `计划节点 ${claim.fromNodeId}`
      : '未记录';
  return `接管自 ${previous}；原因：${reason}；尝试：${attempts}；前序依据：${from}`;
}

export function assignmentCandidates(basis: any): Array<{ role: string; fitLabel: string; note: string }> {
  const items = Array.isArray(basis?.assignment?.candidateRoles) ? basis.assignment.candidateRoles : [];
  return items
    .filter((item: any) => typeof item?.role === 'string' && item.role)
    .map((item: any) => ({
      role: item.role,
      fitLabel: item.fit === 'fit' ? '匹配' : item.fit === 'partial' ? '部分匹配' : item.fit === 'none' ? '不匹配' : '未标注',
      note: typeof item.note === 'string' ? item.note : '',
    }));
}

function standardResponseLabel(status: string) {
  return status === 'met' ? '已满足' : status === 'not_applicable' ? '不适用' : '未满足';
}

export function TaskContract({ spec, compact = false }: { spec: TaskSpec; compact?: boolean }) {
  const basis = spec.basis ?? {};
  const inputs = spec.inputs ?? {};
  const inputText = Object.keys(inputs).length ? JSON.stringify(inputs) : '未单独声明（按材料与任务范围）';
  const deps = Array.isArray(basis.deps) ? basis.deps as string[] : [];
  return (
    <div className={`task-contract${compact ? ' compact' : ''}`}>
      <div className="detail-meta">
        <span className={`pill tone-${spec.mode === 'self' ? 'neutral' : 'warn'}`}>{spec.mode === 'self' ? '主 Agent 自做并核验' : '委派专业角色并验收'}</span>
        <span className="hint">负责人：{roleLabel(spec.assignee)}</span>
        {spec.moduleId && <span className="hint">模块：{spec.moduleId}</span>}
        {basis.requiresIndependentReview === true && <span className="hint">要求独立复核</span>}
        <span className="hint mono" title={spec.standardDigest}>标准 v{spec.standardDigest.slice(0, 8)}…</span>
      </div>
      <div className="contract-row"><strong>范围</strong><span>{spec.scope || '未声明'}</span></div>
      <div className="contract-row"><strong>分工理由</strong><span>{typeof basis.decisionReason === 'string' && basis.decisionReason.trim() ? basis.decisionReason : '未记录'}</span></div>
      <div className="contract-row"><strong>分工记录</strong><span>{assignmentSummary(basis)}</span></div>
      {assignmentCandidates(basis).length > 0 && (
        <div className="contract-row"><strong>候选角色</strong><span>{assignmentCandidates(basis).map((candidate) => `${candidate.role}（${candidate.fitLabel}）${candidate.note ? `：${candidate.note}` : ''}`).join('；')}</span></div>
      )}
      {takeoverSummary(basis) && (
        <div className="contract-row"><strong>接管依据</strong><span>{takeoverSummary(basis)}</span></div>
      )}
      <div className="contract-row"><strong>预期输出</strong><span>{spec.expectedOutput || '未声明'}</span></div>
      {!compact && (
        <>
          <div className="contract-row"><strong>依据</strong><span>冻结版本 {spec.domainRevisionId || '—'} · 需求 v{spec.requirementVersion}{Array.isArray(basis.knowledgeRefs) && basis.knowledgeRefs.length ? ` · 知识 ${(basis.knowledgeRefs as string[]).join('、')}` : ''}{Array.isArray(basis.ruleRefs) && basis.ruleRefs.length ? ` · 规则 ${(basis.ruleRefs as string[]).join('、')}` : ''}</span></div>
          <div className="contract-row"><strong>输入</strong><span className="contract-input">{inputText}</span></div>
          <div className="contract-row"><strong>依赖</strong><span>{deps.length ? deps.join('、') : '无'}</span></div>
        </>
      )}
      <div className="contract-standards">
        <div className="detail-label">验收标准（{spec.standards.filter((s) => s.required).length} 项必需 / 共 {spec.standards.length} 项）</div>
        {spec.standards.length === 0 && <div className="hint">未声明逐项标准，按轻量核验记录。</div>}
        {spec.standards.map((standard) => (
          <div className="contract-standard" key={standard.id}>
            <span className={`pill tone-${standard.required ? 'warn' : 'neutral'}`}>{standard.required ? '必需' : '可选'}</span>
            <span className="mono">{standard.id}</span>
            <span>{standard.requirement}</span>
            {standard.detail && <span className="hint">{standard.detail}</span>}
            {standard.source && <span className="hint">来源：{standard.source === 'task' ? '本次用户要求' : standard.source}</span>}
          </div>
        ))}
      </div>
    </div>
  );
}

export function ResultAcceptance({ result }: { result: Snapshot['results'][number] }) {
  const responses = result.standardResponses ?? [];
  const review = result.review;
  const rework = (review?.reworkItems ?? []).filter((item) => item.standardId);
  return (
    <div className="result-acceptance">
      <div className="detail-meta">
        <span className="mono hint" title={`${result.id} / ${result.executionId}`}>结果 {result.id.slice(0, 12)}… · 执行 {result.executionId.slice(0, 10)}… · v{result.version ?? '?'}</span>
        {result.moduleId && <span className="pill tone-neutral">{result.moduleId}</span>}
        {result.historicalReviewMissing && <span className="pill tone-warn">历史结果 · 无逐项审核</span>}
        <span className={`pill tone-${result.deliveryMode === 'SELF' ? 'neutral' : 'warn'}`}>{result.deliveryMode === 'SELF' ? '自做核验' : '委派验收'}</span>
        {result.currentApplicable === false && <span className="pill tone-bad" title={result.notApplicableReason ?? ''}>历史结论 · 当前不可交付</span>}
        {result.currentApplicable !== false && (result.reviewState === 'ACCEPTED' || result.reviewState === 'VERIFIED') && <span className="pill tone-ok">当前适用</span>}
        {result.standardDigest && <span className="mono hint" title={result.standardDigest}>标准 v{result.standardDigest.slice(0, 8)}…</span>}
        {result.candidateDigest && <span className="mono hint" title={result.candidateDigest}>内容 {result.candidateDigest.slice(0, 12)}…</span>}
        {result.dependencyRefs && result.dependencyRefs.length > 0 && (
          <span className="hint">依赖版本：{result.dependencyRefs.map((d) => `${d.nodeId}@v${d.version}`).join('、')}</span>
        )}
      </div>
      {responses.length > 0 && (
        <div>
          <div className="detail-label">逐项回应（提交自查）</div>
          {responses.map((response) => (
            <div className="standard-line" key={response.standardId}>
              <span className={`pill tone-${standardResponseTone(response.status)}`}>{standardResponseLabel(response.status)}</span>
              <span className="mono">{response.standardId}</span>
              <span>{response.location || (response.evidenceRefs?.length ? `证据 ${response.evidenceRefs.join('、')}` : '未给位置')}</span>
              {response.note && <span className="hint">{response.note}</span>}
            </div>
          ))}
        </div>
      )}
      {review && review.standardReviews.length > 0 && (
        <div>
          <div className="detail-label">{review.decision === 'self_verify' ? '自做核验记录' : '逐项验收结论'}</div>
          {review.standardReviews.map((item) => (
            <div className="standard-line" key={`${item.standardId}-${item.verdict}`}>
              <span className={`pill tone-${item.verdict === 'pass' ? 'ok' : 'bad'}`}>{item.verdict === 'pass' ? '通过' : '未通过'}</span>
              <span className="mono">{item.standardId}</span>
              <span>{item.basis || item.note || ''}</span>
            </div>
          ))}
        </div>
      )}
      {rework.length > 0 && (
        <div>
          <div className="detail-label">退回要求（由原责任方修订）</div>
          {rework.map((item, index) => (
            <div className="rework-line" key={`${item.standardId}-${index}`}>
              <span className="pill tone-bad">{item.standardId}</span>
              <span><strong>位置：</strong>{item.location}</span>
              <span><strong>问题：</strong>{item.issue}</span>
              <span><strong>预期修改：</strong>{item.expectedChange}</span>
              {item.keep && <span className="hint"><strong>需保留：</strong>{item.keep}</span>}
            </div>
          ))}
        </div>
      )}
      {result.notApplicableReason && <div className="hint">当前不可交付原因：{result.notApplicableReason}</div>}
      {review?.bindingSource && review.bindingSource !== 'verified' && (
        <div className="hint">内容绑定：{review.bindingSource === 'migration_inferred' ? '迁移推导（不证明历史审核已阅读）' : review.bindingSource === 'legacy_content_only' ? '仅历史内容摘要' : review.bindingSource}</div>
      )}
      {review?.feedback && <div className="hint">验收意见：{review.feedback}</div>}
    </div>
  );
}

function NodeDetail({ snap, node, onClose, onQuestions }: {
  snap: Snapshot;
  node: WorkNode;
  execution?: Snapshot['executions'][number];
  onClose: () => void;
  onQuestions?: () => void;
}) {
  const { execution, result, accepted, rework, requests, findings, waiting } = nodeWork(snap,node);
  const resultIdentity = useAgentIdentity()(result?.role);
  const [expandedSummary, setExpandedSummary] = useState(false);
  // Prefer the author's explicit conclusion segment over an operational resubmission preamble.
  const summary = result?.summary?.split(/核心结论(?:不变)?[：:]/).at(-1) || result?.summary || '';

  const display = nodeDisplay(snap,node);
  const reviewNeeded = dependencyReview(snap,node);
  const description = workDescription(snap,node);
  const standards = node.spec?.standards ?? [];
  const titleFor = (id: string) => standards.find(s => s.id === id)?.requirement || '检查项';
  const sources = [...new Map(findings.flatMap(f => f.evidence ?? []).map(e => [e.id,e])).values()];
  const next = requests.length ? '请处理下面的问题，答复后继续推进。'
    : ['STOPPED','STOPPING'].includes(snap.task.status) ? '已有成果可继续查阅。'
    : reviewNeeded ? '前置结果就绪后，复核受影响内容，再继续汇总。'
    : waiting.length ? '前置步骤完成后，继续本步骤。'
    : execution?.error ? '需要处理当前阻塞；已有成果保留。'
    : accepted && node.status === 'DONE' ? '本步骤已完成，可查看成果及其依据。'
    : result?.reviewState === 'PENDING' ? '由主 Agent 核对成果并验收。'
    : rework ? '按验收意见修订后，重新提交验收。' : '完成本步骤后提交验收。';
  return <section className="node-detail work-detail" id="selected-work-detail" aria-label={`${node.title}详情`}>
    <header className="panel-head"><div><AgentLabel className="work-overview-label" role={node.assignee}>{roleLabel(node.assignee)}</AgentLabel><h3>{node.title}</h3></div><div className="work-detail-actions"><span className={`pill tone-${display.tone}`}>{display.label}</span><button className="link" onClick={onClose}>收起</button></div></header>
    <section className="work-current"><h4>{snap.historicalGraph ? '当时情况' : '当前情况'}</h4><p>{description}</p>{!snap.historicalGraph && <p className="hint">下一步：{next}</p>}
      {execution?.runState === 'RUNNING' && execution.progress?.detail && <details><summary>查看最近进展{execution.progress.at ? ` · ${time(execution.progress.at)}` : ''}</summary><Markdown text={execution.progress.detail} /></details>}
    </section>
    {requests.length > 0 && <section className="work-questions"><h4>{snap.historicalGraph?'当时待处理的问题':'需要你处理'}</h4>{requests.map(r => <div key={r.id}><strong>{r.title}</strong><Markdown text={r.body} /></div>)}{!snap.historicalGraph && <button className="btn primary" onClick={onQuestions}>前往对话处理</button>}</section>}
    {rework && <section className="work-revision"><h4>本次修订</h4>{rework.reworkItems?.length ? rework.reworkItems.map((item,index) => <div key={index}><strong>{item.location || titleFor(item.standardId)}</strong><p>问题：{item.issue}</p><p>修改要求：{item.expectedChange}</p>{item.keep && <p className="hint">保留内容：{item.keep}</p>}</div>) : <Markdown text={rework.feedback || '按验收意见修订，原有成果已保留。'} />}</section>}
    {result ? <section className={`work-result${resultIdentity ? ' agent-output' : ''}`} style={resultIdentity}>
      <div className="panel-head">
        <h4>{accepted && !reviewNeeded ? '工作成果' : '已有成果'}</h4>
        <span className="hint">{reviewNeeded || result.currentApplicable === false ? '历史成果 · 待复核' : accepted ? '已验收' : result.reviewState === 'PENDING' ? '已提交 · 待验收' : '待修订'}</span>
      </div>
      {resultIdentity && <p className="hint agent-output-byline">产出：<span className="agent-identity">{roleLabel(result.role)}</span></p>}
      <Markdown text={!expandedSummary && summary.length > 420 ? `${summary.slice(0,420)}…` : summary} />
      {summary.length > 420 && <button className="link" aria-expanded={expandedSummary} onClick={() => setExpandedSummary(!expandedSummary)}>{expandedSummary ? '收起摘要' : '展开完整摘要'}</button>}
      <NodeResultContent key={result.id} taskId={snap.task.id} resultId={result.id} />
      {!!result.unresolved?.length && <div className="work-limitations"><strong>适用限制与待补事项</strong><ul>{result.unresolved.slice(0,3).map((item,i) => <li key={i}>{item}</li>)}</ul>{result.unresolved.length > 3 && <details><summary>查看其余 {result.unresolved.length - 3} 项</summary><ul>{result.unresolved.slice(3).map((item,i)=><li key={i}>{item}</li>)}</ul></details>}</div>}
    </section> : <section className="work-result"><h4>工作成果</h4><p className="hint">{node.status === 'DONE' ? '该步骤没有单独保存的成果正文，可在报告中查看对应内容。' : '尚未提交完整成果，以下已形成的结论仍属阶段性内容。'}</p>{findings.slice(0,3).map(f => <div key={f.id}><strong>{f.title}</strong><Markdown text={f.statement} /></div>)}</section>}
    <div className="work-disclosures">
      {(result?.review || standards.length > 0) && <details><summary>检查要求与验收意见</summary>
        {result?.review?.feedback && <Markdown text={result.review.feedback} />}
        {standards.map(s => { const verdict=result?.review?.standardReviews?.find(r=>r.standardId===s.id);return <div className="work-check" key={s.id}><div><strong>{s.requirement}</strong><span className={`pill tone-${verdict?.verdict==='pass'?'ok':verdict?'warn':'neutral'}`}>{verdict?.verdict==='pass'?'验收通过':verdict?'需修订':'尚无验收记录'}</span></div>{verdict && <p>{verdict.basis || verdict.note}</p>}</div>;})}
      </details>}
      {(findings.length > 0 || sources.length > 0) && <details><summary>结论与材料依据</summary>
        {findings.map(f => <details className="work-evidence" key={f.id}><summary>{f.title}</summary><Markdown text={f.statement} />{(f.evidence ?? []).map(e=><div key={e.id}><strong>{e.materialName || '引用材料'}</strong>{e.quote && <blockquote>{e.quote}</blockquote>}{e.locator && <p className="hint">原文位置：{typeof e.locator === 'string' ? e.locator : Object.entries(e.locator).filter(([,v])=>typeof v==='string'||typeof v==='number').map(([k,v])=>`${k}：${v}`).join(' · ')}</p>}{/^https?:\/\//.test(e.sourceUrl || '') && <a href={e.sourceUrl} target="_blank" rel="noreferrer">打开来源</a>}</div>)}</details>)}
      </details>}
    </div>
  </section>;
}

/* ------------------------------------------------------------------ */

export function ExecutionList({ snap }: { snap: Snapshot }) {
  const now = useNow();
  const latestMainId = latestMainExecution(snap)?.id;
  const visibleExecutions = snap.executions.filter((e) => e.role !== 'main' || e.id === latestMainId);
  return (
    <div className="exec-list">
      {visibleExecutions.map((execution) => {
        const node = snap.plan?.nodes.find(item => item.executionId === execution.id);
        const review = node ? dependencyReview(snap, node) : null;
        const display = review ? { label: '待复核', tone: 'warn', detail: review } : executionDisplay(execution);
        const terminal = ['COMPLETED', 'REWORKED', 'SKIPPED', 'SUPERSEDED', 'BLOCKED', 'MAIN_PAUSED'].includes(execution.stage);
        return (
          <div className="exec-card" key={execution.id}>
            <div className="exec-head">
              <AgentLabel className="exec-role" role={execution.role}>{roleLabel(execution.role)}</AgentLabel>
              <span className={`pill tone-${display.tone}`}>{display.label}</span>
              <span className="hint">角色执行 {execution.generation}</span>
            </div>
            <div className="exec-meta mono">{short(execution.id, 18)}</div>
            <div className="hint">{display.detail}</div>
            {(() => {
              const binding = snap.domain?.roleBindings?.[execution.role];
              if (!binding) return null;
              return (
                <div
                  className="exec-domain hint"
                  title={
                    binding.knowledge.length
                      ? `可读知识：${binding.knowledge.join('、')}${binding.skills.length ? `\n技能：${binding.skills.join('、')}` : ''}`
                      : '该角色未绑定领域知识'
                  }
                >
                  领域包绑定：可读知识 {binding.knowledge.length} 条
                  {binding.skills.length > 0 ? ` · 技能 ${binding.skills.length} 个` : ''}
                </div>
              );
            })()}
            <div className="exec-stats">
              {execution.owner !== 'none' && <span>负责人 {ownerLabel(execution.owner)}</span>}
              {!terminal && <span>已等待 {elapsedText(waitingSince(execution), now)}</span>}
              <span>工具 {execution.toolCalls}</span>
              <span>结论 {execution.findings}</span>
              <span>环境 {cleanupLabel(execution.cleanupState)}</span>
            </div>
            {execution.error && <div className="detail-error compact">失败原因：{clip(humanizeError(execution.error), 180)}</div>}
            {execution.budget && (
              <div
                className="exec-meta mono"
                title={`输入估算 ${execution.budget.input_estimate} token · 安全余量 ${execution.budget.safety_margin} · 配置上限 ${execution.budget.configured_max_tokens}`}
              >
                请求预算：输出 {execution.budget.sent_max_tokens}/{execution.budget.target_output_tokens} · 输入 {execution.budget.input_estimate}/
                {execution.budget.context_window}
                {execution.budget.clamped ? ' · 已被运行时压缩' : ''}
              </div>
            )}
            {execution.recovery && (
              <div className="hint" title={execution.recovery.reason ?? ''}>
                最近恢复：{execution.recovery.type === 'recovery.blocked' ? '受阻' : execution.recovery.type === 'recovery.checkpoint_saved' ? '已保存检查点' : execution.recovery.type === 'recovery.compaction_requested' ? '压缩上下文' : '压缩失败'}
                {execution.recovery.reason ? ` · ${clip(execution.recovery.reason, 80)}` : ''}
              </div>
            )}
            {execution.progress && execution.runState === 'RUNNING' && (
              <div className="progress-row">
                <div className="progress-bar"><div style={{ width: `${execution.progress.percent ?? 30}%` }} /></div>
                <span>{execution.progress.label}</span>
              </div>
            )}
            {execution.progress && execution.runState !== 'RUNNING' && (
              <div className="hint">上次进度：{execution.progress.label}</div>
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
            <AgentLabel className="pill tone-neutral" role={request.role}>发起：{roleLabel(request.role)}</AgentLabel>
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
  const style = useAgentIdentity()(request.role);
  if (request.status === 'PENDING') {
    return <PendingCard request={request} taskId={taskId} onChanged={onChanged} canAnswer={canAnswer} />;
  }
  return (
    <div className={`card card-resolved${style ? ' agent-output' : ''}`} style={style}>
      <div className="card-head">
        <span className={`pill tone-${statusTone(request.status)}`}>
          {request.isCheckpoint ? '范围确认' : request.kind === 'approval' ? '审批' : '问题'} · {label(request.status)}
        </span>
        <AgentLabel className="agent-output-byline" role={request.role}>发起：{roleLabel(request.role)}</AgentLabel>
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
  const style = useAgentIdentity()(request.role);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const expires = request.expiresAt.startsWith('9999-') ? '持续等待回复' : `${new Date(request.expiresAt).toLocaleString('zh-CN', { hour12: false })} 过期`;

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
    <div data-request-id={request.id} className={`card card-pending ${request.kind === 'approval' ? 'card-approval' : ''} ${request.isCheckpoint ? 'card-checkpoint' : ''}${style ? ' agent-output' : ''}`} style={style}>
      <div className="card-head">
        <span className="pill tone-warn">{request.isCheckpoint ? '开始前需要你确认' : request.kind === 'approval' ? '等待确认' : 'Agent 需要你确认'}</span>
        <AgentLabel className="agent-output-byline" role={request.role}>发起：{roleLabel(request.role)}</AgentLabel>
        <span className="mono">{short(request.id)}</span>
        <span className="card-expiry">{expires}</span>
      </div>
      <div className="card-title">{request.title}</div>
      {request.validationDecision ? (
        <div className="decision-overview">
          <p className="decision-summary">{request.validationDecision.summary}</p>
          <dl className="decision-scope">
            <div><dt>影响范围</dt><dd>{domainAdapter.validationImpactLabel(request.validationDecision.decisionImpact)}</dd></div>
            <div><dt>涉及章节</dt><dd>{request.validationDecision.affectedSections.map(section => domainAdapter.sectionLabel(section)).join('、') || '报告'}</dd></div>
          </dl>
          <p className="hint">其他独立工作继续推进。答复后保留已验收结果，恢复相关修订；接受限制仅可形成研究结果。</p>
          <section aria-label="具体问题"><strong>具体问题</strong>
            {request.validationDecision.issues?.length ? <ul>{request.validationDecision.issues.map((issue, index) => <li key={`${issue.code}-${index}`}>{issue.message}
              {issue.excerpt && <blockquote>{issue.line != null && <strong>第 {issue.line} 行：</strong>}{issue.excerpt}</blockquote>}
              {issue.value != null && <p>核对值：{issue.value} {issue.unit}{issue.period && `（${issue.period}）`}</p>}
              {Array.isArray(issue.requiredPeriods) && issue.requiredPeriods.length > 0 && <p>需要覆盖的期间：{issue.requiredPeriods.join('、')}</p>}
              {issue.repairAction && <p className="hint">{issue.repairAction}</p>}</li>)}</ul> : <p>{request.body || '未提供具体条款，请补充需核对的原文。'}</p>}
          </section>
        </div>
      ) : <div className="card-body pre">{request.body}</div>}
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
              {request.options.map((option) => {
                const item = typeof option === 'string' ? { label: option, value: option } : option;
                const recommended = request.validationDecision?.recommendedAction === item.value
                  || request.validationDecision?.recommendedAction === item.label;
                return (
                  <button key={item.value} className={`btn ${recommended ? 'primary' : ''}`} disabled={!canAnswer || busy} onClick={() => submit({ value: item.value })}>
                    {item.label}{recommended ? '（建议）' : ''}
                  </button>
                );
              })}
            </div>
          )}
          <div className="option-row">
            <input
              className="input"
              placeholder={request.options.length ? '或输入自定义答复' : '请输入答复'}
              aria-label="业务决定答复"
              value={text}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && text.trim() && canAnswer && !busy) submit({ value: text.trim() });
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

const DELIVERY_FORM_LABEL: Record<string, string> = {
  answer: '直接答复',
  calculation: '计算结果',
  material_check: '材料检查',
  operation: '操作回执',
  document: '交付文档',
  report: '正式报告',
};

const DELIVERY_STATUS_LABEL: Record<string, string> = {
  READY: '待用户确认',
  DELIVERED: '已交付',
  NEEDS_REVIEW: '需要复核',
  SUPERSEDED: '已被替代',
};

const COMPLETION_LABEL: Record<string, string> = {
  IN_PROGRESS: '尚未交付',
  AWAITING_USER_REVIEW: '等待用户确认交付',
  STOPPED: '任务已停止',
  STOPPING: '正在停止',
  DELIVERED: '已交付',
  NEEDS_REVIEW: '交付需要复核',
};

export function DeliverablesPanel({ snap }: { snap: Snapshot }) {
  const completion = snap.completion;
  const current = snap.deliverables.filter((item) => item.status !== 'SUPERSEDED').reverse();
  return (
    <div className="deliverables-panel">
      <div className="panel-head">
        <h3>交付结果</h3>
        <span className={`pill tone-${completion.state === 'DELIVERED' ? 'ok' : completion.state === 'NEEDS_REVIEW' ? 'bad' : completion.state === 'AWAITING_USER_REVIEW' ? 'warn' : 'neutral'}`}>
          {COMPLETION_LABEL[completion.state] ?? completion.state}
        </span>
      </div>
      {(completion.blockers?.length ?? 0) > 0 && (
        <div className="deliverable-review">
          当前阻塞：
          {(completion.blockers ?? []).map((blocker, index) => (
            <span key={`${blocker.code}-${index}`}>
              {index > 0 ? '；' : ''}
              {blocker.title || blocker.code}
              {blocker.detail ? `（${String(blocker.detail)}）` : ''}
            </span>
          ))}
        </div>
      )}
      {snap.assembly?.status === 'invalidated' && (
        <div className="deliverable-review">
          组装阶段已失效：{snap.assembly.exit_reason || '需要退回责任模块修订'}
        </div>
      )}
      {current.length === 0 && (
        <div className="empty">尚无交付结果。问答、计算、检查或文档完成后会在这里展示采用的模块版本。</div>
      )}
      {current.map((item) => (
        <div className={`deliverable tone-border-${item.status === 'NEEDS_REVIEW' ? 'bad' : item.status === 'DELIVERED' || item.status === 'READY' ? 'ok' : 'neutral'}`} key={item.id}>
          <div className="deliverable-head">
            <span className="pill tone-neutral">{DELIVERY_FORM_LABEL[item.form] ?? item.form}</span>
            <strong>{item.title}</strong>
            <span className={`pill tone-${item.status === 'DELIVERED' ? 'ok' : item.status === 'NEEDS_REVIEW' ? 'bad' : 'warn'}`}>
              {DELIVERY_STATUS_LABEL[item.status] ?? item.status}
            </span>
            {item.artifactVersionId && <ReportDownload taskId={snap.task.id} versionId={item.artifactVersionId} label="下载" />}
          </div>
          {item.reviewReason && (
            <div className={`deliverable-review${item.limited ? ' tone-warn' : ''}`}>
              {item.limited ? '受限研究交付：' : '需要复核：'}{item.reviewReason}
            </div>
          )}
          {item.form === 'answer' && item.content?.text && <div className="deliverable-body">{String(item.content.text)}</div>}
          {item.form === 'calculation' && item.content?.data && (() => {
            const data = item.content.data as Record<string, unknown>;
            const metrics = Array.isArray(data.metrics) ? data.metrics as Array<Record<string, unknown>> : [];
            const scalars = Object.entries(data).filter(([key, value]) => key !== 'metrics' && (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean'));
            return (
              <div className="deliverable-detail">
                {metrics.length > 0 && (
                  <table className="deliverable-table">
                    <thead><tr><th>指标</th><th>数值</th><th>单位</th><th>期间</th><th>口径</th></tr></thead>
                    <tbody>{metrics.map((metric, index) => (
                      <tr key={index}>
                        <td>{String(metric.metric ?? '')}</td>
                        <td className="mono">{String(metric.value ?? '')}</td>
                        <td>{String(metric.unit ?? '')}</td>
                        <td>{String(metric.period ?? '')}</td>
                        <td>{String(metric.scope ?? '')}</td>
                      </tr>
                    ))}</tbody>
                  </table>
                )}
                {scalars.length > 0 && <dl className="deliverable-kv">{scalars.map(([key, value]) => <div key={key}><dt>{key}</dt><dd>{String(value)}</dd></div>)}</dl>}
                {Array.isArray(item.content.explanations) && item.content.explanations.length > 0 && (
                  <div>
                    <div className="detail-label">计算与核验依据</div>
                    {item.content.explanations.map((text: string, index: number) => <div className="deliverable-body" key={index}>{text}</div>)}
                  </div>
                )}
              </div>
            );
          })()}
          {item.form === 'material_check' && Array.isArray(item.content?.checks) && item.content.checks.length > 0 && (
            <table className="deliverable-table">
              <thead><tr><th>检查项</th><th>结论</th><th>说明</th></tr></thead>
              <tbody>{item.content.checks.map((check: any, index: number) => {
                if (typeof check === 'string') return <tr key={index}><td colSpan={3}>{check}</td></tr>;
                const conclusion = check.value ?? check.result ?? check.status ?? '';
                const detail = check.note ?? check.detail ?? (check.conclusion && check.conclusion !== conclusion ? check.conclusion : '');
                return <tr key={index}><td>{String(check.item ?? check.name ?? '检查项')}</td><td>{String(conclusion)}</td><td>{String(detail)}</td></tr>;
              })}</tbody>
            </table>
          )}
          {item.form === 'operation' && item.content?.receipt && (
            <div className="hint mono">操作回执：{item.content.receipt.toolCallId} · {item.content.receipt.state} · {item.content.receipt.operationId}</div>
          )}
          {item.resultRefs.length > 0 && (
            <div className="deliverable-adopted">
              <div className="detail-label">采用模块与版本</div>
              <table className="deliverable-table">
                <thead><tr><th>模块</th><th>交付方式</th><th>结果版本</th><th>标准版本</th></tr></thead>
                <tbody>
                  {item.resultRefs.map((ref) => (
                    <tr key={`${ref.nodeId}-${ref.resultId}`}>
                      <td>{ref.title || ref.nodeId}</td>
                      <td>{ref.deliveryMode === 'SELF' ? '主 Agent 自做核验' : '委派验收'}</td>
                      <td>v{ref.version}</td>
                      <td className="mono">{ref.standardDigest.slice(0, 10)}…</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          <div className="hint mono">交付 {item.id} · {item.digest.slice(0, 12)}… · {dateTime(item.createdAt)}{item.revisionOf ? ` · 修订自 ${item.revisionOf}` : ''}</div>
        </div>
      ))}
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function ArtifactList({ snap }: { snap: Snapshot }) {
  const artifacts = snap.artifacts.filter((a) => !['web_source', 'material'].includes(a.kind));
  const results = snap.results;
  const artifactsAnchor = useRef<HTMLDivElement>(null);
  const resultsAnchor = useRef<HTMLDivElement>(null);
  const artifactPages = usePaged(artifacts, 8);
  const resultPages = usePaged(results, 6);
  return (
    <div className="artifacts">
      <div className="panel-head" ref={artifactsAnchor}>
        <h3>交付物</h3>
        <span className="hint">版本不可覆盖；右侧标注产出 Agent</span>
      </div>
      {artifacts.length === 0 && <div className="empty">暂无产物。</div>}
      {artifactPages.slice.map((artifact) => (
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
                  <ReportDownload taskId={snap.task.id} versionId={version.id} label="下载" />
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
      <Pager
        page={artifactPages.page}
        pages={artifactPages.pages}
        total={artifactPages.total}
        pageSize={artifactPages.pageSize}
        onPage={artifactPages.setPage}
        anchor={artifactsAnchor}
        unit="个交付物"
      />
      <div className="panel-head" style={{ marginTop: 18 }} ref={resultsAnchor}>
        <h3>分项交付</h3>
        <span className="hint">每个专业 Agent 提交了什么、是否验收</span>
      </div>
      {results.length === 0 && <div className="empty">暂无子结果。</div>}
      {resultPages.slice.map((result) => (
        <div className="result" key={result.id}>
          <div className="result-head">
            <AgentLabel className="pill tone-neutral" role={result.role}>{roleLabel(result.role)}</AgentLabel>
            <span className={`pill tone-${statusTone(result.reviewState)}`}>{label(result.reviewState)}</span>
            <span className="mono">{short(result.executionId)}</span>
            <span className="hint">req v{result.requirementVersion}</span>
          </div>
          <div>{result.summary}</div>
          <ResultAcceptance result={result} />
          {result.unresolved.length > 0 && (
            <ul className="unresolved">
              {result.unresolved.slice(0, 8).map((item) => <li key={item}>{item}</li>)}
            </ul>
          )}
        </div>
      ))}
      <Pager
        page={resultPages.page}
        pages={resultPages.pages}
        total={resultPages.total}
        pageSize={resultPages.pageSize}
        onPage={resultPages.setPage}
        anchor={resultsAnchor}
        unit="个子结果"
      />
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function FindingsPanel({ snap }: { snap: Snapshot }) {
  const [expanded, setExpanded] = useState<string | null>(null);
  const sections = reportSections(snap);
  const reportVersion = currentReport(snap)?.version;
  const anchor = useRef<HTMLDivElement>(null);
  const findingPages = usePaged(snap.findings, 8);

  return (
    <div className="findings">
      <div className="panel-head" ref={anchor}>
        <h3>结论与依据</h3>
        <span className="hint">点击展开完整链条：报告章节 → 结论 → 执行者 → 证据 → 处理记录</span>
      </div>
      {snap.findings.length === 0 && <div className="empty">暂无已记录的结论。</div>}
      <div className="finding-list">
        {findingPages.slice.map((finding) => {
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
                <AgentLabel className="pill tone-neutral" role={finding.role}>{roleLabel(finding.role)}</AgentLabel>
                <span className="mono">{finding.key}</span>
                <VerdictChips verdicts={finding.verdicts} />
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
                      {(finding.claims ?? []).length > 0 && (
                        <div className="chain-claims">
                          {finding.claims.map((claim, index) => (
                            <span className="claim-chip" key={`${claim.metric}-${index}`}>
                              {claim.metric} = {claim.value}
                              {claim.unit ? ` ${claim.unit}` : ''}
                              {claim.period ? ` · ${claim.period}` : ''}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  </div>
                  <div className="chain-connector" />
                  <div className="chain-step">
                    <div className="chain-label">3. 证据 · {finding.evidence.length} 条</div>
                    <div className="chain-evidence-list">
                      {finding.evidence.map((item) => (
                        <div className="chain-evidence" key={item.id}>
                          <div className="chain-evidence-head">
                            <AuthorityTag level={item.authority} />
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
                  {finding.verdicts.length > 0 && (
                    <>
                      <div className="chain-connector" />
                      <div className="chain-step">
                        <div className="chain-label">
                          4. 领域规则校验 · {finding.verdicts.length} 条
                        </div>
                        <div className="verdict-list">
                          {finding.verdicts.map((verdict) => (
                            <div className={`verdict-row verdict-${verdict.verdict}`} key={verdict.ruleId}>
                              <code className="mono">{verdict.ruleId}</code>
                              <span className={`pill tone-${verdict.verdict === 'fail' ? 'bad' : verdict.verdict === 'pass' ? 'ok' : 'warn'}`}>
                                {verdict.verdict === 'pass' ? '通过' : verdict.verdict === 'fail' ? '未通过' : '不可判定'}
                              </span>
                              <span className="hint">{verdict.severity === 'error' ? '可阻断' : '仅提示'}</span>
                              <span className="verdict-detail">{verdict.detail}</span>
                              {verdict.businessMeaning && (
                                <span className="verdict-meaning">{verdict.businessMeaning}</span>
                              )}
                            </div>
                          ))}
                        </div>
                      </div>
                    </>
                  )}
                  <div className="chain-connector" />
                  <div className="chain-step">
                    <div className="chain-label">5. 处理与验收记录</div>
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
      <Pager
        page={findingPages.page}
        pages={findingPages.pages}
        total={findingPages.total}
        pageSize={findingPages.pageSize}
        onPage={findingPages.setPage}
        anchor={anchor}
        unit="条结论"
      />
    </div>
  );
}

/* ------------------------------------------------------------------ */

export function auditSummary(event: Snapshot['audit'][number], roleOverride?: string | null): { title: string; detail: string; tone: string } {
  const p: any = event.payload ?? {};
  const role = roleLabel(roleOverride ?? p.role);
  switch (event.type) {
    case 'execution.truncated': {
      const sent = p.sentMaxTokens ?? 0;
      const configured = p.configuredMaxTokens ?? 0;
      const classification = p.classification === 'request_budget_squeezed'
        ? `请求前预算被压缩到 ${sent} token（配置 ${configured}）`
        : p.classification === 'output_budget_exhausted'
          ? `输出达到配置预算 ${configured} token`
          : `上游提前截断（实际 ${p.outputTokens ?? '未知'} token，低于配置预算 ${configured}）`;
      return { title: '模型输出达到长度上限', detail: `${classification}；思考 ${p.thinkingChars ?? 0} 字。本轮未完成，不能视为审核或交付成功`, tone: 'warn' };
    }
    case 'execution.request_budget_squeezed':
      return { title: '请求前输出预算被压缩', detail: `实际发送 ${p.sentMaxTokens ?? '?'} token，目标 ${p.targetOutputTokens ?? '?'}，输入估算 ${p.inputEstimate ?? '?'} / 窗口 ${p.contextWindow ?? '?'}；${p.reason ?? ''}`, tone: 'warn' };
    case 'compaction.started':
      return { title: '开始压缩上下文', detail: `原因：${p.reason ?? '自动阈值'}${p.tokensBefore != null ? ` · 压缩前 ${p.tokensBefore} token` : ''}${p.willRetry ? ' · 完成后继续本轮' : ''}`, tone: 'warn' };
    case 'compaction.completed':
      return { title: '上下文压缩完成', detail: `原因：${p.reason ?? '自动阈值'}${p.tokensBefore != null ? ` · 压缩前 ${p.tokensBefore}` : ''}${p.estimatedTokensAfter != null ? ` → ${p.estimatedTokensAfter} token` : ''}${p.fromExtension ? ' · 摘要来自持久化检查点' : ''}`, tone: 'ok' };
    case 'compaction.failed':
      return { title: '上下文压缩失败', detail: `${p.reason ?? '自动阈值'}：${p.errorMessage ?? (p.aborted ? '被取消' : '未知原因')}；AF 将升级恢复策略，已有检查点保留`, tone: 'bad' };
    case 'compaction.boundary_guard':
      return { title: p.blocked ? '上下文预算仍不足' : '请求前主动压缩上下文', detail: p.blocked ? '连续边界压缩后输出预算仍不足，需要检查模型能力配置' : `输入估算 ${p.inputEstimate ?? '?'} / 窗口 ${p.contextWindow ?? '?'}，目标输出 ${p.targetOutputTokens ?? '?'}；已从检查点继续`, tone: p.blocked ? 'bad' : 'warn' };
    case 'recovery.compaction_requested':
      return { title: 'AF 请求压缩上下文', detail: p.reason ?? '', tone: 'warn' };
    case 'recovery.checkpoint_saved':
      return { title: '保存工作检查点', detail: `v${p.version ?? 1} · ${p.trigger ?? ''} · 结论 ${p.findings ?? 0} 条 · 子结果 ${p.results ?? 0} 个 · 草稿 ${p.drafts ?? 0} 段`, tone: 'neutral' };
    case 'recovery.continued':
      return { title: 'AF 恢复子执行', detail: `第 ${p.attempt ?? 1} 次 · ${p.strategy ?? ''}${p.truncated ? ' · 上次被截断' : ''}`, tone: 'warn' };
    case 'recovery.blocked':
      return { title: '自动恢复受阻', detail: `${p.reason ?? ''}；已保留已验收结果 ${p.preserved?.acceptedResults ?? 0} 个、结论 ${p.preserved?.findings ?? 0} 条`, tone: 'bad' };
    case 'execution.session_rebuilt':
      return { title: '从检查点重建会话', detail: `${p.role ?? ''} · ${p.reason ?? ''}；业务任务、计划与已验收成果保持不变`, tone: 'warn' };
    case 'main.supervision_paused':
      return { title: '自动续执行已暂停', detail: `${p.reason ?? '本轮自动恢复达到上限'}；新的用户继续指令会开启下一轮有限重试`, tone: 'bad' };
    case 'task.created':
      return { title: '创建任务', detail: `${p.title ?? ''} · 场景 ${p.scenarioId ?? ''}@${p.scenarioVersion ?? ''}`, tone: 'neutral' };
    case 'main.nudged':
      return {
        title: 'AF 监督提醒：主 Agent 空闲但计划未完成',
        detail: `第 ${p.attempt ?? 1} 次提醒${Array.isArray(p.openNodes) ? ` · 未完成 ${p.openNodes.length} 个节点` : ''}`,
        tone: 'warn',
      };
    case 'main.auto_recovered':
      return {
        title: 'AF 自动恢复主 Agent',
        detail: `空闲 ${p.idleSeconds ?? '?'} 秒且仍有 ${Array.isArray(p.openNodes) ? p.openNodes.length : '?'} 个节点未完成`,
        tone: 'warn',
      };
    case 'task.resumed':
      return { title: '任务已恢复', detail: p.reason ?? '', tone: 'warn' };
    case 'rule.evaluated':
      return {
        title: `规则判定 · ${p.ruleId ?? ''} · ${
          p.verdict === 'pass' ? '通过' : p.verdict === 'fail' ? '未通过' : '不可判定'
        }`,
        detail: `${role}${p.findingKey ? ` · 结论 ${p.findingKey}` : ''}${
          p.detail ? ` · ${clip(p.detail, 140)}` : ''
        }${p.businessMeaning ? ` · ${clip(p.businessMeaning, 120)}` : ''}`,
        tone: p.verdict === 'fail' ? 'bad' : p.verdict === 'pass' ? 'ok' : 'warn',
      };
    case 'plan.updated':
      return {
        title: p.nodeId ? `更新任务图 · ${p.nodeId}` : '提交任务图',
        detail: p.status ? `节点 → ${label(p.status)}${p.planVersion ? ` · 计划 v${p.planVersion}` : ''}` : `计划 v${p.planVersion ?? ''}`,
        tone: 'neutral',
      };
    case 'execution.created':
      return { title: '启动专业执行', detail: `${role}${p.generation ? ` · 该角色第 ${p.generation} 次执行` : ''}${p.goal ? ` · ${clip(p.goal, 100)}` : ''}`, tone: 'neutral' };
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

const AUDIT_CATEGORIES: Array<{ id: string; label: string; match: (type: string) => boolean }> = [
  { id: 'all', label: '全部', match: () => true },
  {
    id: 'domain',
    label: '领域规则',
    match: (type) => type === 'rule.evaluated' || type === 'finding.evaluated' || type.startsWith('finding.'),
  },
  {
    id: 'review',
    label: '结论与验收',
    match: (type) =>
      type.startsWith('result.') ||
      type.startsWith('execution.') ||
      type.startsWith('main.') ||
      type.startsWith('task.'),
  },
  {
    id: 'source',
    label: '材料与来源',
    match: (type) => type.startsWith('artifact.') || type.startsWith('material.'),
  },
  { id: 'report', label: '报告交付', match: (type) => type.startsWith('report.') || type.startsWith('archive.') },
];

export function AuditTimeline({ snap, onExport }: { snap: Snapshot; onExport: () => void }) {
  const [filter, setFilter] = useState('');
  const [category, setCategory] = useState('all');
  const events = [...snap.audit].reverse();
  const matcher = AUDIT_CATEGORIES.find((c) => c.id === category)?.match ?? (() => true);
  const filtered = events.filter((e) => {
    if (!matcher(e.type)) return false;
    if (!filter) return true;
    const hay = `${e.type} ${e.actor.id} ${e.executionId ?? ''} ${JSON.stringify(e.payload)}`.toLowerCase();
    return hay.includes(filter.toLowerCase());
  });
  const anchor = useRef<HTMLDivElement>(null);
  const pages = usePaged(filtered, 20);
  // A new query or category must start from the first page, otherwise the
  // current page may point past the shorter result set.
  useEffect(() => {
    pages.setPage(1);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filter, category, snap.task.id]);
  return (
    <div className="audit">
      <div className="panel-head" ref={anchor}>
        <h3>审计时间线</h3>
        <div className="option-row">
          <input className="input compact" placeholder="搜索事件 / Agent / 内容…" value={filter} onChange={(e) => setFilter(e.target.value)} />
          <button className="btn" onClick={onExport} disabled={!snap.access.permissions.includes('export')}>
            导出审计包
          </button>
        </div>
      </div>
      <div className="audit-cats">
        {AUDIT_CATEGORIES.map((item) => (
          <button
            key={item.id}
            className={`chip ${category === item.id ? 'ok' : ''}`}
            onClick={() => setCategory(item.id)}
          >
            {item.label}
          </button>
        ))}
        <span className="hint">共 {snap.audit.length} 条 · 显示 {filtered.length} 条</span>
      </div>
      <div className="audit-legend hint">服务端按 seq 追加且不可修改；点“原始字段”查看结构化数据。</div>
      <div className="timeline">
        {pages.slice.map((event) => {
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
                <RawJson value={event} />
              </div>
            </div>
          );
        })}
        {filtered.length === 0 && <div className="empty">没有匹配的事件。</div>}
      </div>
      <Pager
        page={pages.page}
        pages={pages.pages}
        total={pages.total}
        pageSize={pages.pageSize}
        onPage={pages.setPage}
        anchor={anchor}
        unit="条事件"
      />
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
        <strong>{usage.modelCalls} / {usage.limits.maxModelCalls ?? '不限'}</strong>
      </div>
      <div className="usage-item">
        <span className="hint">tokens</span>
        <strong>{tokens} / {usage.limits.maxModelTokens ?? '不限'}</strong>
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

/** Keep long histories out of the DOM and off the wire until the reader opens the panel. */
export function ThinkingPanel({
  taskId,
  segments,
  live,
}: {
  taskId: string;
  segments: Array<{ id: string; text: string | null }>;
  live: boolean;
}) {
  const [open, setOpen] = useState(false);
  const [loaded, setLoaded] = useState<Record<string, string>>({});
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState('');
  const preRef = useRef<HTMLPreElement>(null);
  const follow = useRef(true);
  const missingIds = segments
    .filter((segment) => segment.text === null && !(segment.id in loaded))
    .map((segment) => segment.id);
  const missingKey = missingIds.join(',');

  useEffect(() => {
    if (!open || !missingKey) return;
    const controller = new AbortController();
    setLoading(true);
    setLoadError('');
    const ids = missingKey.split(',');
    const chunks: string[][] = [];
    for (let i = 0; i < ids.length; i += 200) chunks.push(ids.slice(i, i + 200));
    Promise.all(chunks.map((chunk) => getTaskThinking(taskId, chunk, controller.signal)))
      .then((pages) => {
        if (controller.signal.aborted) return;
        setLoaded((prev) => {
          const next = { ...prev };
          for (const page of pages) {
            for (const [id, text] of Object.entries(page.items ?? {})) {
              next[id] = typeof text === 'string' ? text.trim() : '';
            }
          }
          return next;
        });
      })
      .catch((err: any) => {
        if (!controller.signal.aborted) setLoadError(err?.message || '读取思考过程失败');
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false);
      });
    return () => controller.abort();
  }, [open, taskId, missingKey]);

  const resolved = segments
    .map((segment) => (segment.text !== null ? segment.text : (loaded[segment.id] ?? '')))
    .filter(Boolean);
  const lastSegment = resolved[resolved.length - 1];
  useEffect(() => {
    if (open && live && follow.current && preRef.current) {
      preRef.current.scrollTop = preRef.current.scrollHeight;
    }
  }, [open, live, lastSegment, resolved.length]);

  return (
    <details
      className={`thinking-panel${live ? ' is-live' : ''}`}
      onToggle={event => {
        setOpen(event.currentTarget.open);
        if (!event.currentTarget.open) follow.current = true;
      }}
    >
      <summary>
        <span className="thinking-panel-label">{live ? '正在思考' : '思考过程'}</span>
        {segments.length > 1 && <span className="thinking-panel-meta">{segments.length} 段</span>}
      </summary>
      {open && (
        loadError ? <pre ref={preRef} tabIndex={0}>{loadError}</pre> :
        loading && resolved.length === 0 ? <pre ref={preRef} tabIndex={0}>正在加载思考过程…</pre> :
        <pre ref={preRef} tabIndex={0} onScroll={event => {
          const el = event.currentTarget;
          follow.current = el.scrollHeight - el.scrollTop - el.clientHeight <= 24;
        }}>{resolved.join('\n\n')}</pre>
      )}
    </details>
  );
}
