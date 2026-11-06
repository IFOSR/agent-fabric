import { z } from 'zod';
import {
  AF_TOOLS,
  FindingInputSchema,
  ReportRenderInputSchema,
  SubmitResultInputSchema,
  type AfToolId,
} from '@af/contracts';
import type { ExecutionRow } from '../core/auth';
import type { Services } from '../services';
import { AfError } from '../util/errors';

const Empty = z.object({}).default({});

const PlanSchema = z.object({
  nodes: z
    .array(
      z.object({
        nodeId: z.string().min(1),
        title: z.string().min(1),
        assignee: z.string().min(1),
        deps: z.array(z.string()).default([]),
      }),
    )
    .min(1),
});

const PlanUpdateSchema = z.object({
  updates: z
    .array(
      z.object({
        nodeId: z.string().min(1),
        status: z.enum(['READY', 'DONE', 'FAILED', 'CANCELLED', 'STALE']),
        note: z.string().optional(),
      }),
    )
    .min(1),
});

const DelegateSchema = z.object({
  role: z.string().min(1),
  nodeId: z.string().min(1),
  goal: z.string().min(1),
  materials: z.array(z.string()).default([]),
  acceptance: z.array(z.string()).default([]),
  expectedOutput: z.string().optional(),
});

const UpdateAssignmentSchema = z.object({
  executionId: z.string().min(1),
  goal: z.string().optional(),
  note: z.string().optional(),
});

const ContextCommitSchema = z.object({
  key: z.string().min(1),
  value: z.string().min(1),
  sourceRefs: z.array(z.string()).default([]),
  baseContextVersion: z.number().int().nonnegative().optional(),
});

const ProgressSchema = z.object({
  label: z.string().min(1),
  percent: z.number().min(0).max(100).optional(),
  detail: z.string().optional(),
});

const AskUserSchema = z.object({
  question: z.string().min(1),
  options: z.array(z.string()).default([]),
  allowText: z.boolean().default(false),
  factKey: z.string().optional(),
  title: z.string().optional(),
});

const ReviewResultSchema = z.object({
  resultId: z.string().optional(),
  executionId: z.string().optional(),
  decision: z.enum(['accept', 'rework']),
  feedback: z.string().optional(),
  allowPreviousRequirement: z.boolean().default(false),
});

const RecoverExecutionSchema = z.object({
  executionId: z.string().min(1),
  decision: z.enum(['redelegate', 'takeover', 'skip']),
  note: z.string().optional(),
});

const MaterialRefSchema = z.object({ materialVersionId: z.string().min(1) });
const DocumentPageFields = { offset: z.number().int().nonnegative().optional(), maxChars: z.number().int().min(1000).max(120000).optional(), focus: z.array(z.string()).optional() };
const MaterialReadSchema = MaterialRefSchema.extend(DocumentPageFields);

const WebSearchSchema = z.object({
  query: z.string().min(1),
  limit: z.number().int().min(1).max(50).optional(),
  page: z.number().int().min(1).optional(),
});

const WebFetchSchema = z.object({
  url: z.string().url(),
  ...DocumentPageFields,
  refresh: z.boolean().optional(),
});

const ArchiveSchema = z.object({
  reportVersionId: z.string().min(1),
  note: z.string().optional(),
});

export const TOOL_SCHEMAS: Record<AfToolId, z.ZodTypeAny> = {
  [AF_TOOLS.plan]: PlanSchema,
  [AF_TOOLS.planUpdate]: PlanUpdateSchema,
  [AF_TOOLS.delegate]: DelegateSchema,
  [AF_TOOLS.updateAssignment]: UpdateAssignmentSchema,
  [AF_TOOLS.recoverExecution]: RecoverExecutionSchema,
  [AF_TOOLS.contextRead]: Empty,
  [AF_TOOLS.contextCommit]: ContextCommitSchema,
  [AF_TOOLS.progress]: ProgressSchema,
  [AF_TOOLS.askUser]: AskUserSchema,
  [AF_TOOLS.submitResult]: SubmitResultInputSchema,
  [AF_TOOLS.reviewResult]: ReviewResultSchema,
  [AF_TOOLS.webSearch]: WebSearchSchema,
  [AF_TOOLS.webFetch]: WebFetchSchema,
  [AF_TOOLS.materialList]: Empty,
  [AF_TOOLS.materialRead]: MaterialReadSchema,
  [AF_TOOLS.tableParse]: MaterialRefSchema,
  [AF_TOOLS.findingCommit]: FindingInputSchema,
  [AF_TOOLS.reportRender]: ReportRenderInputSchema,
  [AF_TOOLS.archiveReport]: ArchiveSchema,
};

/**
 * Maps AF tool ids to coordinator operations. The internal HTTP layer does
 * authentication, policy checks and audit recording before/after this call.
 */
export class ToolRegistry {
  constructor(private readonly services: Services) {}

  validate(toolId: string, args: unknown): { toolId: AfToolId; args: any } {
    const schema = TOOL_SCHEMAS[toolId as AfToolId];
    if (!schema) throw new AfError('INVALID_INPUT', `unknown AF tool ${toolId}`);
    const parsed = schema.safeParse(args ?? {});
    if (!parsed.success) {
      throw new AfError('INVALID_INPUT', `invalid arguments for ${toolId}: ${parsed.error.issues.map((i) => `${i.path.join('.')} ${i.message}`).join('; ')}`);
    }
    return { toolId: toolId as AfToolId, args: parsed.data };
  }

  async invoke(execution: ExecutionRow, toolId: string, args: any): Promise<unknown> {
    const { coordinator } = this.services;
    switch (toolId) {
      case AF_TOOLS.plan:
        return coordinator.commitPlan(execution, args);
      case AF_TOOLS.planUpdate:
        return coordinator.updatePlanNodes(execution, args);
      case AF_TOOLS.delegate:
        return coordinator.delegate(execution, args);
      case AF_TOOLS.updateAssignment:
        return coordinator.updateAssignment(execution, args);
      case AF_TOOLS.recoverExecution:
        return coordinator.recoverExecutionByMain(execution, args);
      case AF_TOOLS.contextRead:
        return coordinator.readContext(execution);
      case AF_TOOLS.contextCommit:
        return coordinator.commitContext(execution, args);
      case AF_TOOLS.progress:
        return coordinator.reportProgress(execution, args);
      case AF_TOOLS.askUser:
        return coordinator.createQuestion(execution, args);
      case AF_TOOLS.submitResult:
        return coordinator.submitResult(execution, args);
      case AF_TOOLS.reviewResult:
        return coordinator.reviewResult(execution, args);
      case AF_TOOLS.webSearch:
        return this.services.web.search(execution, args);
      case AF_TOOLS.webFetch:
        return this.services.web.fetch(execution, args);
      case AF_TOOLS.materialList:
        return {
          materials: coordinator.listMaterials(execution).map((m) => ({
            materialVersionId: m.id,
            name: m.name,
            mime: m.mime,
            size: m.size,
            digest: m.blob_digest,
          })),
        };
      case AF_TOOLS.materialRead:
        return coordinator.readMaterial(execution, args.materialVersionId, args);
      case AF_TOOLS.tableParse:
        return coordinator.parseTable(execution, args.materialVersionId);
      case AF_TOOLS.findingCommit:
        return coordinator.commitFinding(execution, args);
      case AF_TOOLS.reportRender:
        return coordinator.renderReport(execution, args);
      case AF_TOOLS.archiveReport:
        return coordinator.prepareArchive(execution, args);
      default:
        throw new AfError('INVALID_INPUT', `unsupported AF tool ${toolId}`);
    }
  }
}
