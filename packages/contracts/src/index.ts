import { z } from 'zod';

/* ------------------------------------------------------------------ *
 * Identifiers and state machines
 * ------------------------------------------------------------------ */

export const TaskStatus = z.enum([
  'CREATED',
  'ACTIVE',
  'REVIEWING',
  'DELIVERED',
  'STOPPING',
  'STOPPED',
  'NEEDS_ATTENTION',
]);
export type TaskStatus = z.infer<typeof TaskStatus>;

export const ExecutionStatus = z.enum([
  'CREATED',
  'QUEUED',
  'STARTING',
  'ACTIVE',
  'SUBMITTED',
  'REWORK',
  'ACCEPTED',
  'FAILED',
  'STOPPED',
  'UNKNOWN',
  'BLOCKED',
]);
export type ExecutionStatus = z.infer<typeof ExecutionStatus>;

export const RunState = z.enum(['IDLE', 'RUNNING', 'WAITING_USER', 'WAITING_APPROVAL']);
export type RunState = z.infer<typeof RunState>;

export const CleanupState = z.enum(['PRESENT', 'RELEASING', 'RELEASED', 'ERROR']);
export type CleanupState = z.infer<typeof CleanupState>;

/**
 * User-facing execution stage. Derived on the server from the raw execution
 * status, run state, cleanup state, pending result and pending request. UI
 * components must render this instead of stitching raw statuses together.
 */
export const ExecutionStage = z.enum([
  'NOT_STARTED',
  'QUEUED',
  'RUNNING',
  'WAITING_USER',
  'STALLED',
  'AWAITING_REVIEW',
  'FAILED',
  'COMPLETED',
  'REWORKED',
  'SKIPPED',
  'SUPERSEDED',
  'BLOCKED',
  'MAIN_IDLE',
  'MAIN_BUSY',
  'MAIN_PENDING',
  'MAIN_UNAVAILABLE',
]);
export type ExecutionStage = z.infer<typeof ExecutionStage>;

export const StageOwner = z.enum(['af', 'agent', 'main', 'user', 'none']);
export type StageOwner = z.infer<typeof StageOwner>;

export const PlanNodeStatus = z.enum([
  'PENDING',
  'READY',
  'RUNNING',
  'WAITING',
  'DONE',
  'FAILED',
  'CANCELLED',
  'STALE',
]);
export type PlanNodeStatus = z.infer<typeof PlanNodeStatus>;

export const RequestStatus = z.enum([
  'PENDING',
  'ANSWERED',
  'REJECTED',
  'EXPIRED',
  'CANCELLED',
  'STALE',
]);
export type RequestStatus = z.infer<typeof RequestStatus>;

export const DeliveryState = z.enum(['PENDING', 'SENDING', 'SENT', 'ACCEPTED', 'APPLIED', 'UNKNOWN', 'FAILED']);
export type DeliveryState = z.infer<typeof DeliveryState>;

export const ActionState = z.enum(['PENDING', 'RUNNING', 'SUCCEEDED', 'FAILED', 'REJECTED', 'UNKNOWN']);
export type ActionState = z.infer<typeof ActionState>;

export const ArtifactKind = z.enum(['material', 'report', 'result', 'export', 'archive-manifest', 'web_source']);
export type ArtifactKind = z.infer<typeof ArtifactKind>;

export const FindingState = z.enum(['SUGGESTED', 'CONFIRMED', 'DISPUTED', 'STALE']);
export type FindingState = z.infer<typeof FindingState>;

/* ------------------------------------------------------------------ *
 * Roles / tools
 * ------------------------------------------------------------------ */

export const MAIN_ROLE = 'main';

/**
 * Canonical AF tool ids. Pi tool names replace "." with "_" (af.plan -> af_plan)
 * because provider tool naming restricts the character set.
 */
export const AF_TOOLS = {
  plan: 'af.plan',
  planUpdate: 'af.plan_update',
  delegate: 'af.delegate',
  updateAssignment: 'af.update_assignment',
  recoverExecution: 'af.recover_execution',
  contextRead: 'af.context_read',
  contextCommit: 'af.context_commit',
  progress: 'af.progress',
  askUser: 'af.ask_user',
  submitResult: 'af.submit_result',
  reviewResult: 'af.review_result',
  webSearch: 'af.web_search',
  webFetch: 'af.web_fetch',
  materialList: 'af.material_list',
  materialRead: 'af.material_read',
  tableParse: 'af.table_parse',
  findingCommit: 'af.finding_commit',
  reportRender: 'af.report_render',
  archiveReport: 'af.archive_report',
} as const;

export type AfToolId = (typeof AF_TOOLS)[keyof typeof AF_TOOLS];

export const ALL_AF_TOOLS: AfToolId[] = Object.values(AF_TOOLS);

export function piToolName(toolId: string): string {
  return toolId.replace(/\./g, '_');
}

const PI_TOOL_TO_ID = new Map(ALL_AF_TOOLS.map((toolId) => [piToolName(toolId), toolId]));

export function fromPiToolName(name: string): string | null {
  return PI_TOOL_TO_ID.get(name) ?? null;
}

/** Runtime control entries that are not model-selectable tools. */
export const RUNTIME_COMMANDS = {
  authorizeTool: 'authorize_tool',
  completeTool: 'complete_tool',
  registerDialog: 'register_dialog',
  ackDialog: 'ack_dialog',
  ackContext: 'ack_context',
  commitAction: 'commit_action',
} as const;

/* ------------------------------------------------------------------ *
 * Permission + access
 * ------------------------------------------------------------------ */

export const PERMISSIONS = [
  'view',
  'operate',
  'answer',
  'approve',
  'stop',
  'audit',
  'export',
] as const;
export type Permission = (typeof PERMISSIONS)[number];

export const AuditEventType = z.enum([
  'task.created',
  'task.updated',
  'task.stopped',
  'task.recovered',
  'task.needs_attention',
  'message.user',
  'message.assistant',
  'delivery.queued',
  'delivery.sent',
  'delivery.applied',
  'delivery.unknown',
  'plan.updated',
  'progress.updated',
  'context.committed',
  'context.delivered',
  'context.acknowledged',
  'execution.created',
  'execution.started',
  'execution.idle',
  'execution.idle_wake',
  'execution.incomplete',
  'execution.model_error',
  'execution.running',
  'execution.waiting_user',
  'execution.waiting_approval',
  'execution.submitted',
  'execution.accepted',
  'execution.rework_requested',
  'execution.failed',
  'execution.stopped',
  'execution.unknown',
  'execution.released',
  'execution.recovered',
  'tool.started',
  'tool.completed',
  'tool.failed',
  'tool.denied',
  'policy.denied',
  'request.created',
  'request.answered',
  'request.rejected',
  'request.expired',
  'request.cancelled',
  'request.stale',
  'dialog.bound',
  'dialog.acknowledged',
  'action.prepared',
  'action.approved',
  'action.rejected',
  'action.committed',
  'action.failed',
  'action.unknown',
  'finding.created',
  'result.submitted',
  'result.reviewed',
  'artifact.created',
  'report.rendered',
  'report.archived',
  'report.confirmed',
  'material.uploaded',
  'web.search',
  'web.fetched',
  'usage.recorded',
  'usage.blocked',
  'audit.exported',
  'permission.granted',
  'integrity.violation',
]);
export type AuditEventType = z.infer<typeof AuditEventType>;

export const ActorType = z.enum(['user', 'af', 'agent', 'tool', 'runtime']);
export type ActorType = z.infer<typeof ActorType>;

export interface AuditActor {
  type: ActorType;
  id: string;
  role?: string;
}

/* ------------------------------------------------------------------ *
 * AF event envelope (SSE + persisted audit event)
 * ------------------------------------------------------------------ */

export const AuditEventSchema = z.object({
  recordId: z.string(),
  taskId: z.string(),
  seq: z.number().int().nonnegative(),
  executionId: z.string().nullable().optional(),
  actor: z.object({
    type: ActorType,
    id: z.string(),
    role: z.string().optional(),
  }),
  type: AuditEventType,
  occurredAt: z.string(),
  causationId: z.string().nullable().optional(),
  payload: z.record(z.unknown()).default({}),
  payloadRef: z.string().nullable().optional(),
});
export type AuditEvent = z.infer<typeof AuditEventSchema>;

export interface SseEvent {
  /** persisted task seq, absent for ephemeral deltas */
  seq?: number;
  type: 'af.event' | 'message.delta' | 'heartbeat';
  data: unknown;
}

/* ------------------------------------------------------------------ *
 * Errors
 * ------------------------------------------------------------------ */

export const ERROR_CODES = {
  UNAUTHENTICATED: 401,
  FORBIDDEN: 403,
  NOT_FOUND: 404,
  IDEMPOTENCY_CONFLICT: 409,
  REQUEST_STALE: 409,
  VERSION_CONFLICT: 409,
  STATE_CONFLICT: 409,
  LIMIT_EXCEEDED: 429,
  BUDGET_EXCEEDED: 429,
  TOOL_DENIED: 403,
  STOPPED: 409,
  INVALID_INPUT: 400,
  INTEGRITY: 500,
  INTERNAL: 500,
} as const;
export type ErrorCode = keyof typeof ERROR_CODES;

/* ------------------------------------------------------------------ *
 * Scenario manifest
 * ------------------------------------------------------------------ */

const RoleDecl = z.object({
  prompt: z.string(),
  /** Optional human-readable label/description for settings UI. */
  name: z.string().optional(),
  description: z.string().optional(),
  modelProfile: z.string().optional(),
  skills: z.array(z.string()).default([]),
  tools: z.array(z.string()).default([]),
  allowedMaterialScopes: z.array(z.string()).default([]),
});

export const ScenarioManifestSchema = z.object({
  id: z.string().regex(/^[a-z0-9][a-z0-9-]*$/),
  version: z.string().min(1),
  runtime: z.literal('pi'),
  modelProfile: z.string().default('default'),
  roles: z.record(RoleDecl).refine((roles) => Boolean(roles.main), 'scenario roles.main is required'),
  knowledge: z.array(z.string()).default([]),
  reportTemplate: z.string(),
  approvalRequired: z.array(z.string()).default([]),
  checkpoints: z
    .array(
      z.object({
        id: z.string().min(1),
        title: z.string().min(1),
        question: z.string().min(1),
        options: z.array(z.string()).default([]),
        factKey: z.string().min(1),
        required: z.boolean().default(true),
      }),
    )
    .default([]),
  limits: z
    .object({
      maxParallelChildren: z.number().int().positive().default(10),
      executionTimeoutSeconds: z.number().int().positive().nullable().default(null),
      requestTimeoutSeconds: z.number().int().positive().nullable().default(null),
    })
    .default({}),
});
export type ScenarioManifest = z.infer<typeof ScenarioManifestSchema>;

export interface ScenarioSnapshotInfo {
  id: string;
  scenarioId: string;
  version: string;
  digest: string;
  manifest: ScenarioManifest;
  /** task-relative snapshot directory containing prompts/, knowledge/, ... */
  snapshotRelDir: string;
}

/* ------------------------------------------------------------------ *
 * Structured results / report
 * ------------------------------------------------------------------ */

export const EvidenceRefSchema = z.object({
  evidenceId: z.string(),
  label: z.string().optional(),
});
export type EvidenceRef = z.infer<typeof EvidenceRefSchema>;

export const FindingInputSchema = z.object({
  key: z.string().min(1),
  title: z.string().min(1),
  statement: z.string().min(1),
  evidenceRefs: z.array(z.string()).min(1, 'every finding needs at least one evidence reference'),
  confidence: z.enum(['low', 'medium', 'high']).default('medium'),
});
export type FindingInput = z.infer<typeof FindingInputSchema>;

export const SubmitResultInputSchema = z.object({
  summary: z.string().min(1),
  findings: z.array(FindingInputSchema).default([]),
  artifactRefs: z.array(z.string()).default([]),
  evidenceRefs: z.array(z.string()).default([]),
  unresolved: z.array(z.string()).default([]),
  requirementVersion: z.number().int().positive().optional(),
});
export type SubmitResultInput = z.infer<typeof SubmitResultInputSchema>;

export const ReportSectionInputSchema = z.object({
  key: z.string().min(1),
  title: z.string().min(1),
  body: z.string().default(''),
  findingIds: z.array(z.string()).default([]),
  status: z.enum(['confirmed', 'pending']).default('confirmed'),
});
export type ReportSectionInput = z.infer<typeof ReportSectionInputSchema>;

export const ReportRenderInputSchema = z.object({
  title: z.string().min(1),
  sections: z.array(ReportSectionInputSchema).min(1),
  note: z.string().optional(),
  allowUnreviewedResults: z.boolean().default(false),
});
export type ReportRenderInput = z.infer<typeof ReportRenderInputSchema>;

/* ------------------------------------------------------------------ *
 * API shapes
 * ------------------------------------------------------------------ */

export const CreateTaskInputSchema = z.object({
  title: z.string().min(1).default('信贷调查报告'),
  goal: z.string().min(1),
});
export type CreateTaskInput = z.infer<typeof CreateTaskInputSchema>;

export const AnswerRequestInputSchema = z.object({
  answerId: z.string().min(1).optional(),
  value: z.string().optional(),
  selected: z.array(z.string()).optional(),
  decision: z.enum(['approve', 'reject']).optional(),
  note: z.string().optional(),
});
export type AnswerRequestInput = z.infer<typeof AnswerRequestInputSchema>;

export interface TaskSnapshot {
  reportReview: { versionId: string; state: 'pending' | 'superseded' | 'confirmed' } | null;
  task: TaskView;
  scenario: { id: string; version: string; digest: string; roles: string[] };
  plan: PlanView | null;
  executions: ExecutionView[];
  messages: MessageView[];
  requests: RequestView[];
  artifacts: ArtifactView[];
  findings: FindingView[];
  results: ResultView[];
  usage: UsageView;
  audit: AuditEvent[];
  cursor: number;
  access: { subjectId: string; permissions: Permission[] };
}

export interface TaskView {
  id: string;
  title: string;
  goal: string;
  ownerId: string;
  status: TaskStatus;
  scenarioId: string;
  requirementVersion: number;
  contextVersion: number;
  planVersion: number;
  stopEpoch: number;
  createdAt: string;
  updatedAt: string;
}

export interface ExecutionView {
  id: string;
  taskId: string;
  sessionId: string;
  planNodeId: string | null;
  role: string;
  status: ExecutionStatus;
  runState: RunState;
  cleanupState: CleanupState;
  stage: ExecutionStage;
  owner: StageOwner;
  stageSince: string;
  generation: number;
  deadline: string | null;
  progress: null | {
    percent?: number;
    label: string;
    detail?: string;
    at: string;
    source: 'runtime' | 'agent';
  };
  createdAt: string;
  updatedAt: string;
  predecessorExecutionId: string | null;
  toolCalls: number;
  findings: number;
  error: string | null;
  pendingResultId: string | null;
  activity: Array<{ toolId: string; state: string; at: string; error: string | null; preview: string | null }>;
}

export interface PlanView {
  taskId: string;
  version: number;
  nodes: PlanNodeView[];
}

export interface PlanNodeView {
  nodeId: string;
  title: string;
  assignee: string;
  status: PlanNodeStatus;
  deps: string[];
  executionId: string | null;
  requirementVersion: number;
}

export interface MessageView {
  id: string;
  sender: 'user' | 'assistant' | 'system';
  role: string;
  content: string;
  createdAt: string;
  executionId: string | null;
}

export interface RequestView {
  id: string;
  taskId: string;
  executionId: string;
  role: string | null;
  generation: number;
  kind: 'question' | 'approval';
  status: RequestStatus;
  title: string;
  body: string;
  options: string[];
  actionId: string | null;
  actionHash: string | null;
  isCheckpoint: boolean;
  checkpointId: string | null;
  expiresAt: string;
  createdAt: string;
  answeredAt: string | null;
  answeredBy: string | null;
  answer: null | { value?: string; selected?: string[]; decision?: 'approve' | 'reject'; note?: string };
}

export interface ArtifactView {
  id: string;
  kind: ArtifactKind;
  name: string;
  currentVersion: number;
  versions: ArtifactVersionView[];
}

export interface ArtifactVersionView {
  id: string;
  artifactId: string;
  version: number;
  kind: ArtifactKind;
  name: string;
  digest: string;
  mime: string;
  size: number;
  createdAt: string;
  createdByExecutionId: string | null;
  createdByRole: string | null;
  meta: Record<string, unknown>;
}

export interface FindingView {
  id: string;
  taskId: string;
  executionId: string;
  resultId: string | null;
  key: string;
  title: string;
  statement: string;
  state: FindingState;
  evidenceRefs: string[];
  createdAt: string;
  role: string | null;
  evidence: EvidenceView[];
}

export interface EvidenceView {
  id: string;
  materialVersionId: string;
  materialName: string;
  locator: Record<string, unknown>;
  quote: string;
  digest: string;
}

export interface ResultView {
  id: string;
  executionId: string;
  version: number;
  requirementVersion: number;
  summary: string;
  findings: string[];
  artifactRefs: string[];
  evidenceRefs: string[];
  unresolved: string[];
  reviewState: 'PENDING' | 'ACCEPTED' | 'REWORK' | 'STALE';
  createdAt: string;
  role: string | null;
}

export interface UsageView {
  modelCalls: number;
  inputTokens: number;
  outputTokens: number;
  cost: number;
  toolCalls: number;
  limits: {
    maxModelCalls: number | null;
    maxModelTokens: number | null;
    maxToolCallsPerExecution: number | null;
    maxParallelChildren: number;
  };
}
