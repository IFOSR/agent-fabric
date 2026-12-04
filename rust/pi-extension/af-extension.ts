/**
 * Minimal AF bridge for the Rust server.
 *
 * Tools call the Rust internal tool API with a short-lived execution token.
 * ask_user / archive_report are blocking on the server side (the AF UI card is
 * the dialog), so this extension does not need Pi's native UI dialogs.
 */
import http from 'node:http';
import { Type } from 'typebox';

const INTERNAL_URL = process.env.AF_INTERNAL_URL ?? 'http://127.0.0.1:8901/internal';
let TOKEN = process.env.AF_EXECUTION_TOKEN ?? '';
const ALLOWED = (process.env.AF_ALLOWED_TOOLS ?? '').split(',').map((s) => s.trim()).filter(Boolean);
const ROLE = process.env.AF_ROLE ?? '';
const IS_REWORK = process.env.AF_IS_REWORK === '1';

// Request-budget policy published by AF. The runtime clamps the output limit to
// `window - input - max(4096, 15% of input)`; these values let the extension
// detect a request that would be squeezed below a usable output budget before
// it is sent, and let AF persist the real numbers.
const TARGET_OUTPUT_TOKENS = Number(process.env.AF_TARGET_OUTPUT_TOKENS ?? 0) || 8192;
const MIN_OUTPUT_TOKENS = Number(process.env.AF_MIN_OUTPUT_TOKENS ?? 0) || 2048;
const CONTEXT_WINDOW = Number(process.env.AF_CONTEXT_WINDOW ?? 0) || 0;
const SAFETY_MARGIN_TOKENS = Number(process.env.AF_SAFETY_MARGIN_TOKENS ?? 0) || 4096;
const KEEP_RECENT_TOKENS = Number(process.env.AF_KEEP_RECENT_TOKENS ?? 0) || 4000;

interface PiLike {
  registerTool(def: Record<string, unknown>): void;
  on(event: string, handler: (event: any, ctx: any) => unknown): void;
}

function postJson(path: string, body: unknown, timeoutMs = 2 * 60 * 60 * 1000): Promise<any> {
  const url = new URL(`${INTERNAL_URL}${path}`);
  const payload = Buffer.from(JSON.stringify(body ?? {}), 'utf8');
  return new Promise((resolve, reject) => {
    const req = http.request({
      hostname: url.hostname,
      port: url.port,
      path: `${url.pathname}${url.search}`,
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        'content-length': payload.length,
        'x-af-execution-token': TOKEN,
      },
      timeout: timeoutMs,
    }, (res) => {
      const chunks: Buffer[] = [];
      res.on('data', (c) => chunks.push(Buffer.from(c)));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let parsed: any;
        try { parsed = text ? JSON.parse(text) : {}; } catch {
          reject(new Error(`AF returned non-JSON (${res.statusCode}): ${text.slice(0, 300)}`));
          return;
        }
        if ((res.statusCode ?? 500) >= 400 || parsed.ok === false) {
          const err: any = new Error(`AF ${parsed.code ?? res.statusCode}: ${parsed.message ?? 'request failed'}`);
          err.code = parsed.code;
          err.details = parsed.details;
          reject(err);
          return;
        }
        resolve(parsed);
      });
    });
    req.on('timeout', () => req.destroy(new Error('AF request timed out')));
    req.on('error', reject);
    req.write(payload);
    req.end();
  });
}

function result(value: unknown) {
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  return { content: [{ type: 'text' as const, text }], details: { value } };
}

function estimateTokens(value: unknown): number {
  try {
    const text = typeof value === 'string' ? value : JSON.stringify(value ?? '');
    // CJK text tokenizes much denser (~1.6 chars/token) than ASCII (~3.5 chars/token).
    // Counting non-ASCII separately prevents Chinese conversations from silently
    // overshooting keepRecentTokens / safety margins by 2x.
    let nonAscii = 0;
    for (let i = 0; i < text.length; i += 1) {
      if (text.charCodeAt(i) > 0x7f) nonAscii += 1;
    }
    const ascii = text.length - nonAscii;
    return Math.ceil(nonAscii / 1.6 + ascii / 3.5);
  } catch {
    return 0;
  }
}

/** Input tokens as far as the extension can tell: the provider payload plus the runtime's own estimate. */
function estimateInputTokens(payload: any, usageTokens: number | null | undefined): number {
  const payloadParts = [
    payload?.instructions,
    payload?.system,
    payload?.input,
    payload?.messages,
    payload?.tools,
  ].filter((part) => part !== undefined && part !== null);
  const fromPayload = payloadParts.reduce<number>((sum, part) => sum + estimateTokens(part), 0);
  return Math.max(fromPayload, usageTokens ?? 0);
}

/** The output limit actually serialized into the provider request. */
function sentMaxTokens(payload: any): number {
  const direct = [
    payload?.max_output_tokens,
    payload?.max_completion_tokens,
    payload?.max_tokens,
    payload?.maxOutputTokens,
    payload?.generationConfig?.maxOutputTokens,
    payload?.inferenceConfig?.maxTokens,
    payload?.options?.max_tokens,
  ].find((value) => typeof value === 'number' && Number.isFinite(value));
  return typeof direct === 'number' ? direct : 0;
}

function budgetFor(inputTokens: number, window: number) {
  const margin = Math.max(SAFETY_MARGIN_TOKENS, Math.ceil(inputTokens * 0.15));
  const room = window - inputTokens - margin;
  return { margin, room };
}

/**
 * Cut point for a boundary compaction. A single delegated run can be one long
 * user turn with hundreds of tool results; cutting only at user messages would
 * keep all of it and free nothing. Cut at assistant/custom entries as well,
 * never at a tool result (it must stay with its call).
 */
function firstKeptEntryId(ctx: any, keepRecentTokens: number): string | null {
  try {
    const branch: any[] = ctx?.sessionManager?.getBranch?.() ?? [];
    if (!Array.isArray(branch) || branch.length === 0) return null;
    let accumulated = 0;
    let earliest = branch.length - 1;
    for (let i = branch.length - 1; i >= 0; i -= 1) {
      accumulated += estimateTokens(branch[i]);
      earliest = i;
      if (accumulated >= keepRecentTokens) break;
    }
    const isCutPoint = (entry: any) => {
      if (!entry) return false;
      if (entry.type === 'message') {
        const role = entry.message?.role;
        return role === 'user' || role === 'assistant';
      }
      return ['custom_message', 'branch_summary', 'compaction'].includes(entry.type);
    };
    for (let i = earliest; i < branch.length; i += 1) {
      if (isCutPoint(branch[i]) && typeof branch[i].id === 'string') return branch[i].id;
    }
    for (let i = branch.length - 1; i >= 0; i -= 1) {
      if (isCutPoint(branch[i]) && typeof branch[i].id === 'string') return branch[i].id;
    }
    return null;
  } catch {
    return null;
  }
}

const Empty = Type.Object({});
const ClaimSchema = Type.Object({
  metric: Type.String(),
  value: Type.Number(),
  unit: Type.Optional(Type.String()),
  entity: Type.Optional(Type.String()),
  period: Type.Optional(Type.String()),
  sourcePeriod: Type.Optional(Type.String({ description: '真实期间 YYYY/YYYY-H1/YYYY-Q1 或期初 YYYY-MM-DD' })),
  unitEvidence: Type.Optional(Type.Object({ evidenceId: Type.String(), quote: Type.Optional(Type.String()) }, { description: '同行无单位时引用同快照表头 evidenceId' })),
  scope: Type.Optional(Type.String()),
  evidenceId: Type.String(),
  quote: Type.Optional(Type.String()),
});
// Unified flat calculation input object: accepts raw Claim (with evidenceId),
// finding ref ({findingId, metric, period?, scope?}), frozen knowledge parameter
// ({..., parameter:{choice,rationale}}), or scenario assumption ({..., assumption:{rationale,limitations}}).
// Server validates each variant strictly and returns exact guidance on mismatch,
// avoiding a 4-branch Union duplicated across inputs and items[].inputs.
const CalcInputSchema = Type.Object({
  findingId: Type.Optional(Type.String()),
  metric: Type.String(),
  value: Type.Optional(Type.Number()),
  unit: Type.Optional(Type.String()),
  entity: Type.Optional(Type.String()),
  period: Type.Optional(Type.String()),
  sourcePeriod: Type.Optional(Type.String()),
  scope: Type.Optional(Type.String()),
  evidenceId: Type.Optional(Type.String()),
  quote: Type.Optional(Type.String()),
  unitEvidence: Type.Optional(Type.Object({ evidenceId: Type.String(), quote: Type.Optional(Type.String()) })),
  assumption: Type.Optional(Type.Object({ rationale: Type.String(), limitations: Type.String() })),
  parameter: Type.Optional(Type.Object({ choice: Type.String(), rationale: Type.String() })),
});
const Loosely = Type.Object({}, { additionalProperties: true });

export default function afExtension(pi: PiLike) {
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const renew = async () => {
    let delay = 30_000;
    try {
      const response = await postJson('/credentials/renew', {}, 15_000);
      TOKEN = response.result.token;
      delay = Math.max(1000, (response.result.ttlSeconds * 1000) / 3);
    } catch { /* transient outage */ }
    if (stopped) return;
    timer = setTimeout(() => void renew(), delay);
    timer.unref();
  };
  void renew();
  pi.on('session_shutdown', () => { stopped = true; if (timer) clearTimeout(timer); });

  /* ------------------------------------------------------------------ *
   * Request budget, compaction and recovery observation.
   *
   * AF owns the durable business state. It therefore builds compaction
   * summaries from persisted checkpoints instead of asking the model to
   * summarize an almost-full window (which is exactly what fails when the
   * window is exhausted). The guards below only use public extension hooks.
   * ------------------------------------------------------------------ */
  const observe = (path: string, body: unknown, timeoutMs = 10_000): Promise<any> =>
    postJson(path, body, timeoutMs).catch(() => undefined);

  let requestSeq = 0;
  let boundaryCompactions = 0;
  let squeezedSinceLastTurn = false;

  const compactionInfo = (event: any) => ({
    reason: event?.reason ?? '',
    willRetry: Boolean(event?.willRetry),
    fromExtension: Boolean(event?.fromExtension),
    aborted: Boolean(event?.aborted),
    errorMessage: event?.errorMessage ?? undefined,
    tokensBefore: event?.preparation?.tokensBefore ?? event?.compactionEntry?.tokensBefore ?? undefined,
    estimatedTokensAfter: event?.result?.estimatedTokensAfter ?? undefined,
    usage: event?.usage ?? event?.result?.usage ?? undefined,
  });

  const afSummary = async (info: Record<string, unknown>): Promise<string> => {
    const response = await postJson('/compaction/summary', info, 20_000);
    return String(response?.result?.summary ?? '').trim();
  };

  pi.on('before_provider_request', async (event, ctx) => {
    try {
      const payload: any = (event as any)?.payload ?? {};
      const usage = typeof ctx?.getContextUsage === 'function' ? ctx.getContextUsage() : undefined;
      const window = CONTEXT_WINDOW || usage?.contextWindow || 0;
      const input = estimateInputTokens(payload, usage?.tokens ?? null);
      const sent = sentMaxTokens(payload);
      const target = TARGET_OUTPUT_TOKENS;
      const { margin } = budgetFor(input, window || target + input + SAFETY_MARGIN_TOKENS);
      const squeezed = sent > 0 && sent < Math.min(MIN_OUTPUT_TOKENS, target);
      if (squeezed) squeezedSinceLastTurn = true;
      requestSeq += 1;
      // Persist before the request is sent so the truncation record can always
      // be joined with the budget that produced it. Loopback latency is ~1ms.
      await observe('/observations/request', {
        requestSeq,
        provider: (ctx as any)?.model?.provider ?? payload?.model ?? undefined,
        model: (ctx as any)?.model?.id ?? payload?.model ?? undefined,
        api: (ctx as any)?.model?.api ?? undefined,
        contextWindow: window,
        configuredMaxTokens: (ctx as any)?.model?.maxTokens ?? target,
        targetOutputTokens: target,
        sentMaxTokens: sent,
        inputEstimate: input,
        safetyMargin: margin,
        clamped: squeezed,
        reason: squeezed ? `输出预算被压缩到 ${sent} token（目标 ${target}）` : undefined,
      }, 2_000);
    } catch {
      // Observation must never break a model request.
    }
    return undefined;
  });

  // AF builds the summary from durable state. Always compute a CJK-aware cut
  // point so Pi's ~4 chars/token estimator never keeps 35k+ chars of Chinese
  // JSON and immediately re-triggers compaction.
  pi.on('session_before_compact', async (event: any, ctx: any) => {
    const info = compactionInfo(event);
    await observe('/compaction/begin', info);
    try {
      const summary = await afSummary(info);
      if (summary) {
        const cjkCut = firstKeptEntryId(ctx, KEEP_RECENT_TOKENS);
        return {
          compaction: {
            summary,
            firstKeptEntryId: cjkCut ?? event?.preparation?.firstKeptEntryId,
            tokensBefore: event?.preparation?.tokensBefore,
          },
        };
      }
    } catch {
      // Fall back to the runtime summarizer; AF already has the failure record.
    }
    return undefined;
  });

  pi.on('session_compact', (event: any) => {
    boundaryCompactions = 0;
    void observe('/compaction/complete', compactionInfo(event));
  });

  pi.on('session_compact_failed', (event: any) => {
    void observe('/compaction/failed', compactionInfo(event));
  });

  // Before the next request in this run: if the window cannot hold the target
  // output budget, compact now and continue from the durable checkpoint. This
  // is the last line before the runtime silently clamps to a few dozen tokens.
  pi.on('turn_end', async (event: any, ctx) => {
    try {
      const message = event?.message;
      const stop = message?.stopReason;
      if (stop === 'aborted' || stop === 'error') return;
      const usage = typeof ctx?.getContextUsage === 'function' ? ctx.getContextUsage() : undefined;
      const window = usage?.contextWindow || CONTEXT_WINDOW;
      if (!window || !usage?.tokens) {
        squeezedSinceLastTurn = false;
        return;
      }
      const input = usage.tokens;
      const target = TARGET_OUTPUT_TOKENS;
      const { margin, room } = budgetFor(input, window);
      const squeeze = squeezedSinceLastTurn;
      squeezedSinceLastTurn = false;
      const nextRequestSqueezed = room < MIN_OUTPUT_TOKENS;
      // A normal `length` stop with a healthy budget is a task-progress issue,
      // not a context issue: leave it to AF's staged continuation.
      const budgetPressure = squeeze || (stop !== 'length' && nextRequestSqueezed);
      if (!budgetPressure) return;
      if (boundaryCompactions >= 3) {
        void observe('/recovery/budget-guard', {
          blocked: true,
          inputEstimate: input,
          contextWindow: window,
          room,
          margin,
          targetOutputTokens: target,
          attempts: boundaryCompactions,
          reason: '边界压缩连续执行后仍无法为输出预算腾出空间',
        });
        return;
      }
      const info = {
        reason: 'budget_guard',
        willRetry: true,
        tokensBefore: input,
        inputEstimate: input,
        contextWindow: window,
        room,
        margin,
        targetOutputTokens: target,
        stopReason: stop,
        squeezed: squeeze,
      };
      let summary = '';
      try {
        summary = await afSummary(info);
      } catch {
        return;
      }
      if (!summary) return;
      boundaryCompactions += 1;
      void observe('/recovery/budget-guard', { ...info, attempts: boundaryCompactions });
      const kept = firstKeptEntryId(ctx, KEEP_RECENT_TOKENS);
      return {
        entries: [
          ...((event as any)?.entries ?? []),
          { type: 'compaction', summary, firstKeptEntryId: kept },
          {
            type: 'custom_message',
            customType: 'af-budget-recovery',
            display: false,
            content:
              '【AF 上下文预算恢复】上面的检查点摘要由 AF 依据持久化任务状态生成，较早的工具结果已移出上下文。' +
              '请从检查点里的“下一步”继续：先执行下一项必要工具调用，再用 af_context_read 按需读取结论、材料定位与报告草稿，' +
              '不要重做已验收工作，不要重复已成功的工具调用。',
          },
        ],
        continue: true,
      };
    } catch {
      return;
    }
  });

  const define = (name: string, description: string, parameters: any, callName = name) => {
    pi.registerTool({
      name,
      label: name,
      description,
      parameters,
      async execute(toolCallId: string, params: any) {
        if (ALLOWED.length > 0 && !ALLOWED.includes(name)) throw new Error(`tool ${name} is not enabled`);
        try {
          const args = params ?? {};
          const response = await postJson(`/tools/${callName}`, { toolCallId, args });
          return result(response.result);
        } catch (error: any) {
          if (error?.details && error?.code === 'REPORT_VALIDATION_FAILED') {
            return { ...result({ code: error.code, message: error.message, ...error.details }), isError: true };
          }
          throw error;
        }
      },
    });
  };

  define('af_plan', '按用户真实需求拆解子任务节点并匹配专业 Agent。moduleId 为可选的领域标准快捷预设（恰好对口时选用，不对口时不填并自定义 scope 与 standards）；局部需求变更可用 keepExisting=true 保留未受影响节点。', Type.Object({
    nodes: Type.Array(Type.Object({
      nodeId: Type.String(),
      keepExisting: Type.Optional(Type.Boolean({ description: '保留该节点原契约与完成状态' })),
      title: Type.Optional(Type.String()), assignee: Type.Optional(Type.String()),
      deps: Type.Optional(Type.Array(Type.String())),
      moduleId: Type.Optional(Type.String({ description: '可选：引用冻结领域标准预设；非预设任务不填' })),
      mode: Type.Optional(Type.Literal('delegate')),
      decisionReason: Type.Optional(Type.String({ minLength: 1 })),
      ownerBasis: Type.Optional(Type.Literal('specialist')),
      candidateRoles: Type.Optional(Type.Array(Type.Object({
        role: Type.String(),
        fit: Type.Optional(Type.String({ description: 'fit|partial|none' })),
        note: Type.Optional(Type.String()),
      }))),
      scope: Type.Optional(Type.String()),
      inputs: Type.Optional(Type.Record(Type.String(), Type.Any())),
      expectedOutput: Type.Optional(Type.String()),
      deliveryRequired: Type.Optional(Type.Boolean()),
      standards: Type.Optional(Type.Array(Type.Object({
        id: Type.String(), requirement: Type.String(),
        detail: Type.Optional(Type.String()),
        required: Type.Optional(Type.Boolean()),
        source: Type.Optional(Type.String()),
        metrics: Type.Optional(Type.Array(Type.String())),
        minPeriods: Type.Optional(Type.Integer({ minimum: 1 })),
      }))),
    })),
  }));
  define('af_plan_update', '更新计划节点状态。', Type.Object({
    updates: Type.Array(Type.Object({ nodeId: Type.String(), status: Type.String(), note: Type.Optional(Type.String()) })),
  }));
  define('af_delegate', '按已规划契约委派专业子 Agent，返回 executionId。', Type.Object({
    role: Type.String(), nodeId: Type.String(), goal: Type.String(),
    acceptance: Type.Optional(Type.Array(Type.String())),
    expectedOutput: Type.Optional(Type.String()),
    materials: Type.Optional(Type.Array(Type.String())),
  }));
  const RevisionItem = Type.Object({
    standardId: Type.String(), location: Type.String(), issue: Type.String(), expectedChange: Type.String(),
    keep: Type.Optional(Type.String()),
    editTargets: Type.Optional(Type.Array(Type.Object({
      path: Type.String({ description: 'JSON Pointer（表格行列从0起）' }),
      quote: Type.Optional(Type.String({ description: '待替换唯一原文' })),
      before: Type.Optional(Type.Any({ description: '原单元格/行/待删值' })),
      rowLabel: Type.Optional(Type.Any({ description: '表格必填：行标签值' })),
      rowLabelColumn: Type.Optional(Type.Integer({ minimum: 0 })),
      columnLabel: Type.Optional(Type.Any({ description: '表格必填：列表头' })),
      append: Type.Optional(Type.Boolean()), remove: Type.Optional(Type.Boolean()),
    }))),
    checks: Type.Optional(Type.Array(Type.Object({
      path: Type.String(), kind: Type.Union([Type.Literal('equals'),Type.Literal('contains'),Type.Literal('notContains'),Type.Literal('absent')]),
      value: Type.Optional(Type.Any()),
    }))),
  });
  define('af_update_assignment', '向子执行补充要求、答复协调（带 requestId），或用 revisionScope 追加同轮退回范围。', Type.Object({
    executionId: Type.String(), requestId: Type.Optional(Type.String()), goal: Type.Optional(Type.String()), note: Type.Optional(Type.String()),
    revisionScope: Type.Optional(Type.Object({baseResultId:Type.String(),candidateDigest:Type.String(),reviewId:Type.String(),scopeDigest:Type.String(),items:Type.Array(RevisionItem)})),
  }));
  define('af_recover_execution', '恢复异常/停止的专业执行。decision=retry|restart|resume。', Type.Object({
    executionId: Type.String(), decision: Type.String(), note: Type.Optional(Type.String()),
  }));
  const contextReadParams = ROLE === 'main' ? Type.Object({
    section: Type.Optional(Type.String({ description: 'overview|assignment|plan|findings|results|materials|facts|obligations|coordination|report_validation|report_drafts|published_report' })),
    view: Type.Optional(Type.Union([Type.Literal('default'), Type.Literal('review'), Type.Literal('content'), Type.Literal('semantic_review'), Type.Literal('frozen')])),
    reportSection: Type.Optional(Type.String()),
    textSearch: Type.Optional(Type.String({ minLength: 1 })),
    diagnosticsSeq: Type.Optional(Type.Integer({ minimum: 1 })),
    issueIndex: Type.Optional(Type.Integer({ minimum: 0 })),
    contentOffset: Type.Optional(Type.Integer({ minimum: 0 })),
    contentLimit: Type.Optional(Type.Integer({ minimum: 1, maximum: 24000 })),
    contentDigest: Type.Optional(Type.String()),
    role: Type.Optional(Type.String()),
    offset: Type.Optional(Type.Number()),
    limit: Type.Optional(Type.Number()),
    findingId: Type.Optional(Type.String()),
    claimSelector: Type.Optional(Type.String({ description: 'metric@period#scope[!findingId]' })),
    inputPath: Type.Optional(Type.Array(Type.String())),
    key: Type.Optional(Type.String()),
    resultId: Type.Optional(Type.String()),
  }) : Type.Object({
    section: Type.Optional(Type.String({ description: 'overview|assignment|plan|findings|results|materials|facts|obligations|coordination|submission_draft' })),
    view: Type.Optional(Type.Union([Type.Literal('default'), Type.Literal('review'), Type.Literal('content'), Type.Literal('semantic_review'), Type.Literal('frozen')])),
    reportSection: Type.Optional(Type.String()),
    contentOffset: Type.Optional(Type.Integer({ minimum: 0 })),
    contentLimit: Type.Optional(Type.Integer({ minimum: 1, maximum: 24000 })),
    contentDigest: Type.Optional(Type.String()),
    role: Type.Optional(Type.String()),
    offset: Type.Optional(Type.Number()),
    limit: Type.Optional(Type.Number()),
    findingId: Type.Optional(Type.String()),
    claimSelector: Type.Optional(Type.String({ description: 'metric@period#scope[!findingId]' })),
    inputPath: Type.Optional(Type.Array(Type.String())),
    key: Type.Optional(Type.String()),
    resultId: Type.Optional(Type.String()),
  });
  define('af_context_read', '读取任务上下文。支持按 section 分页、按 findingId/key/resultId（可选 view）或 claimSelector 精查；超大结果按返回的 contentOffset+contentDigest 续读。', contextReadParams);
  define('af_context_commit', '提交共享事实。', Type.Object({
    key: Type.String(), value: Type.String(), sourceRefs: Type.Optional(Type.Array(Type.String())), baseContextVersion: Type.Optional(Type.Number()),
  }));
  define('af_progress_snapshot', '读取全局进度、节点、待审结果与待答复请求。', Empty);
  define('af_apply_requirement', '变更需求或发起局部修订。changeKind=requirement|revision|presentation；局部传 affectedNodes，全局传 scope="global"。', Type.Object({
    changeKind: Type.Union([Type.Literal('requirement'), Type.Literal('revision'), Type.Literal('presentation')]),
    content: Type.String(), affectedNodes: Type.Optional(Type.Array(Type.String())),
    scope: Type.Optional(Type.Union([Type.Literal('global'), Type.Literal('nodes')])),
  }));
  define('af_progress', '上报进度。', Type.Object({
    label: Type.String(), percent: Type.Optional(Type.Number()), detail: Type.Optional(Type.String()),
  }));
  define('af_ask_user', '主 Agent 向用户异步提问（blocking=advisory|task）；专业 Agent 调用则向主 Agent 发起协调（通过 section=coordination 读取回复）。', Type.Object({
    question: Type.String(), options: Type.Optional(Type.Array(Type.String())),
    allowText: Type.Optional(Type.Boolean()), factKey: Type.Optional(Type.String()),
    kind: Type.Optional(Type.String()), title: Type.Optional(Type.String()),
    blocking: Type.Optional(Type.Union([Type.Literal('advisory'), Type.Literal('task')])),
  }));
  const submitResultProps: Record<string, any> = {
    summary: Type.String(),
    content: Type.Optional(Type.Record(Type.String(), Type.Any(), { description: '模块载荷：body、tables、charts、data、checks；allowedLiterals 仅限日期/时间/编号对象' })),
    standardResponses: Type.Optional(Type.Array(Type.Object({
      standardId: Type.String(),
      status: Type.Union([Type.Literal('met'), Type.Literal('not_met'), Type.Literal('not_applicable')]),
      location: Type.Optional(Type.String()),
      findingRefs: Type.Optional(Type.Array(Type.String())),
      evidenceRefs: Type.Optional(Type.Array(Type.String())),
      artifactRefs: Type.Optional(Type.Array(Type.String())),
      quote: Type.Optional(Type.String()),
      note: Type.Optional(Type.String()),
    }), { description: '逐项回应必需标准；met 绑 finding/证据，未满足标 not_met 并写 note' })),
    findingRefs: Type.Optional(Type.Array(Type.String(), { description: '引用本执行已确认 findingId 或 key' })),
    findings: Type.Optional(Type.Array(Type.Object({
      key: Type.String(), title: Type.String(), statement: Type.String(),
      evidenceRefs: Type.Array(Type.String()),
      claims: Type.Optional(Type.Array(ClaimSchema)),
      citations: Type.Optional(Type.Array(Type.String())),
      confidence: Type.Optional(Type.String()),
    }))),
    artifactRefs: Type.Optional(Type.Array(Type.String())),
    evidenceRefs: Type.Optional(Type.Array(Type.String())),
    unresolved: Type.Optional(Type.Array(Type.String())),
    limitedReason: Type.Optional(Type.String()),
  };
  define('af_submit_result', IS_REWORK
    ? '返工重交：按退回意见修订后直接传完整 summary、content（正文数字用 {{claim:...}}）、findingRefs（复用已有已确认结论，不重做未受影响计算）与 standardResponses。'
    : '提交模块结果待验收：传 summary、content（正文数字用 {{claim:...}}）、findingRefs（引用已确认结论）、standardResponses（逐项回应必需标准，缺项标 not_met）与 unresolved。',
    Type.Object(submitResultProps));
  define('af_review_result', '主 Agent 按业务语义逐项验收（accept 需全量 standardReviews=pass）或退回（rework 传 reworkItems 写清 standardId/location/issue/expectedChange，原角色直接修订重交）。', Type.Object({
    previewOnly: Type.Optional(Type.Boolean()),
    resultId: Type.String(), decision: Type.String({ description: 'accept|rework' }), feedback: Type.Optional(Type.String()), allowPreviousRequirement: Type.Optional(Type.Boolean()),
    resultVersion: Type.Optional(Type.Number()),
    candidateDigest: Type.Optional(Type.String({ description: '使用 result.candidateDigest 或 resultIdentity.candidateDigest' })),
    contentDigest: Type.Optional(Type.String()),
    standardReviews: Type.Optional(Type.Array(Type.Object({
      standardId: Type.String(), verdict: Type.Union([Type.Literal('pass'), Type.Literal('fail')]),
      basis: Type.Optional(Type.String()), note: Type.Optional(Type.String()),
    }))),
    reworkItems: Type.Optional(Type.Array(RevisionItem)),
  }));
  define('af_web_search', '公网检索（结果非证据，需 af_web_fetch 取证）。', Type.Object({
    query: Type.String(), limit: Type.Optional(Type.Number()), oriQuestion: Type.Optional(Type.String()), page: Type.Optional(Type.Number()),
  }));
  define('af_web_fetch', '抓取网页/PDF 并缓存返回 evidenceId；长文档先 mode="locate"+focus 定位再按 offset 读取。', Type.Object({
    url: Type.String(), focus: Type.Optional(Type.Array(Type.String())),
    maxChars: Type.Optional(Type.Number()), offset: Type.Optional(Type.Number()),
    refresh: Type.Optional(Type.Boolean()),
    mode: Type.Optional(Type.Union([Type.Literal('read'), Type.Literal('locate')])),
    seekNext: Type.Optional(Type.Boolean()),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100 })),
  }));
  define('af_rag_search', '离线混合检索（BM25+向量+RRF）：支持单条 query 或批量 queries（最多6组）；默认自动扩展同章节相邻块以返回完整表格/段落并直接签发 evidenceId。filters 支持 entity/entityCode/period/category。', Type.Object({
    query: Type.Optional(Type.String({ description: '单条检索问题或关键词组合' })),
    filters: Type.Optional(Type.Record(Type.String(), Type.String(), { description: '通用元数据过滤：entity/entityCode/period/category' })),
    topK: Type.Optional(Type.Integer({ minimum: 1, maximum: 12 })),
    expandNeighbors: Type.Optional(Type.Boolean({ description: '默认 true：自动合并同章节前后相邻块，一次给齐完整表格/段落' })),
    queries: Type.Optional(Type.Array(Type.Object({
      query: Type.String(),
      filters: Type.Optional(Type.Record(Type.String(), Type.String())),
      topK: Type.Optional(Type.Integer({ minimum: 1, maximum: 8 })),
      expandNeighbors: Type.Optional(Type.Boolean()),
    }), { minItems: 1, maxItems: 6, description: '批量并发检索（最多6组），一次获取多主体/多主题证据' })),
  }));
  define('af_material_list', '列出上传材料与已缓存公开来源（含 authority）；已缓存来源直接用 materialVersionId 调 af_material_read。', Empty);
  define('af_material_read', '读取材料或已缓存公开来源并返回 evidenceId；长文档先 mode="locate"+focus 定位，或用 ranges 一次读最多 8 段。', Type.Object({
    materialVersionId: Type.String(), offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()), focus: Type.Optional(Type.Array(Type.String())),
    mode: Type.Optional(Type.Union([Type.Literal('read'), Type.Literal('locate')])),
    seekNext: Type.Optional(Type.Boolean()),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100 })),
    ranges: Type.Optional(Type.Array(Type.Object({
      offset: Type.Integer({ minimum: 0 }),
      maxChars: Type.Optional(Type.Integer({ minimum: 1, maximum: 120000 })),
    }), { minItems: 1, maxItems: 8 })),
  }));
  define('af_table_parse', '解析 CSV 表格并返回行与 evidenceId。', Type.Object({ materialVersionId: Type.String() }));
  const CalcItemSchema = Type.Object({
    key: Type.String(), title: Type.String(), statement: Type.String(), ruleId: Type.String(),
    inputs: Type.Record(Type.String(), CalcInputSchema),
  });
  define('af_calculate', '按冻结领域公式计算（支持单条 key/title/statement/ruleId/inputs 或批量 items 最多30条）。先 af_knowledge_read(id=ruleId) 核对输入名与单位；inputs 支持原始 Claim（绑 evidenceId，缺单位传 unitEvidence）、已有 finding 引用（findingId+metric+period?+scope?）或冻结允许的 parameter/assumption。', Type.Object({
    key: Type.Optional(Type.String()), title: Type.Optional(Type.String()), statement: Type.Optional(Type.String()), ruleId: Type.Optional(Type.String()),
    inputs: Type.Optional(Type.Record(Type.String(), CalcInputSchema)),
    items: Type.Optional(Type.Array(CalcItemSchema, { minItems: 1, maxItems: 30 })),
  }));
  define('af_finding_commit', '记录带证据与结构化 claim 的结论（数字放 claims 并绑 evidenceId）。', Type.Object({
    key: Type.String(), title: Type.String(), statement: Type.String(),
    evidenceRefs: Type.Array(Type.String()),
    claims: Type.Optional(Type.Array(ClaimSchema)),
    citations: Type.Optional(Type.Array(Type.String())),
    confidence: Type.Optional(Type.String()),
  }));
  define('af_deliver', '交付已完成结果并冻结版本。form=answer|calculation|material_check|operation|document|report；document/report 只组装已验收 resultIds，须另传 polishedMarkdown 面向业务读者的润色总稿（数字用 {{claim:...}}，禁止任何内部/知识/规则 ID；摘要放 note，不要传 text）。答疑（answer/calculation/material_check）走轻量交付：至少引用一个已验收结果即可，不要求绑定全部模块，也不做报告形态校验。文档交付可传 reportType 选择领域包声明的报告类型。', Type.Object({
    form: Type.String(), title: Type.Optional(Type.String()), text: Type.Optional(Type.String()),
    reportType: Type.Optional(Type.String({ description: '领域包声明的报告类型（如 enterprise-credit / industry-credit）；仅文档交付使用，答疑不需要' })),
    polishedMarkdown: Type.Optional(Type.String({ description: '面向人类读者的润色总稿；须绑定已验收 resultIds，正文禁止 find_*/ev_*/OB-*/STD-*/K-* 等任何内部标识，长段拆分为要点列表，说明性内容归入文末附件' })),
    checks: Type.Optional(Type.Array(Type.Any())),
    allowedLiterals: Type.Optional(Type.Array(Type.Any())),
    receipt: Type.Optional(Type.Object({ toolCallId: Type.String(), effect: Type.Optional(Type.String()) })),
    effect: Type.Optional(Type.String()),
    resultIds: Type.Optional(Type.Array(Type.String())),
    revisionOf: Type.Optional(Type.String()),
    sections: Type.Optional(Type.Array(Type.Object({ title: Type.String(), resultIds: Type.Array(Type.String()) }))),
    note: Type.Optional(Type.String()),
  }));
  define('af_report_render', '按任务冻结契约渲染旧版非模块文档：正文数字用 {{claim:<metric>}}；必答章节与评估由冻结契约决定，不在工具描述里写死行业或信贷要求。支持 stage/draft/assessOnly/useDraft。报告类型用 reportType 选择领域包声明的模板与形态；未传时沿用旧版单一形态。', Type.Object({
    title: Type.String(), reportType: Type.Optional(Type.String({ description: '领域包声明的报告类型；不传则沿用旧版单一形态' })), sections: Type.Array(Type.Object({
      key: Type.String(), title: Type.Optional(Type.String()), body: Type.Optional(Type.String()),
      decisionContext: Type.Optional(Type.Object({ entity: Type.String(), period: Type.String(), scope: Type.String() })),
      appendBody: Type.Optional(Type.String()),
      bodyEdits: Type.Optional(Type.Array(Type.Object({
        oldText: Type.String({ minLength: 1 }), newText: Type.String(),
        expectedCount: Type.Optional(Type.Integer({ minimum: 1 })),
      }))),
      findingIds: Type.Optional(Type.Array(Type.String())), status: Type.Optional(Type.String()),
      allowedLiterals: Type.Optional(Type.Array(Type.String())),
      replaceFindingIds: Type.Optional(Type.Boolean()),
      tables: Type.Optional(Type.Array(Type.Object({
        id: Type.String(), title: Type.Optional(Type.String()),
        columns: Type.Array(Type.String()),
        rows: Type.Array(Type.Array(Type.Union([
          Type.Object({ text: Type.String() }, { additionalProperties: false }),
          Type.Object({ claim: Type.String() }, { additionalProperties: false }),
        ]))),
      }))),
      assessments: Type.Optional(Type.Array(Type.Object({
        obligationId: Type.String(), status: Type.Union([Type.Literal('supported'), Type.Literal('gap'), Type.Literal('not_applicable')]),
        conclusion: Type.Optional(Type.Union([Type.Literal('meets'), Type.Literal('violates'), Type.Literal('unknown'), Type.Literal('not_applicable')])),
        analysis: Type.String(),
        impact: Type.Optional(Type.String()), creditImpact: Type.Optional(Type.String()),
        nextAction: Type.String(), reason: Type.Optional(Type.String()),
        findingIds: Type.Optional(Type.Array(Type.String())),
        review: Type.Optional(Type.Record(Type.String(), Type.String())),
      }))),
      charts: Type.Optional(Type.Array(Type.Object({
        kind: Type.Union([Type.Literal('line'), Type.Literal('bar'), Type.Literal('flow')]),
        title: Type.String(), caption: Type.String(),
        metrics: Type.Optional(Type.Array(Type.String())),
        steps: Type.Optional(Type.Array(Type.String())),
      }))),
    })), note: Type.Optional(Type.String()), allowUnreviewedResults: Type.Optional(Type.Boolean()),
    assessOnly: Type.Optional(Type.Boolean()), autoCompose: Type.Optional(Type.Boolean()),
    expectedCandidateDigest: Type.Optional(Type.String()),
    stage: Type.Optional(Type.Boolean()), restorePublishedVersionId: Type.Optional(Type.String()),
    draft: Type.Optional(Type.Boolean()), useDraft: Type.Optional(Type.Boolean()),
    allowedLiterals: Type.Optional(Type.Array(Type.String())),
  }));
  define('af_archive_report', '申请归档报告；服务端等待用户审批后执行。', Type.Object({
    reportVersionId: Type.String(), note: Type.Optional(Type.String()),
  }));

  // AF built-in scenario builder tools (never granted to business executions).
  define('af_scenario_read', '读取当前场景、草稿、缺口、角色、来源和扩展状态。', Empty);
  define('af_scenario_source_list', '列出客户空间的可选业务资料及抽取状态。', Empty);
  define('af_scenario_source_read', '分页读取一份业务资料并返回定位。sourceId, offset?, maxChars?', Type.Object({
    sourceId: Type.String(), offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()),
  }));
  define('af_scenario_propose', '提交场景草稿的结构化 patch。patch, draftSeq?, draftId?, manual?', Type.Object({
    patch: Loosely, draftId: Type.Optional(Type.String()), draftSeq: Type.Optional(Type.Number()), manual: Type.Optional(Type.Boolean()),
  }));
  define('af_scenario_validate', '校验当前草稿或指定草稿，不生效。', Type.Object({ draftId: Type.Optional(Type.String()) }));
  define('af_scenario_diff', '返回草稿与当前生效配置的差异和人工维护字段。', Type.Object({ draftId: Type.Optional(Type.String()) }));
  define('af_scenario_apply', '应用用户已确认的当前草稿预览；必须有服务端可验证的用户授权。', Type.Object({
    draftId: Type.Optional(Type.String()),
  }));
  define('af_extension_inspect', '查询已上传扩展、Skill、插件和安装/连接状态。', Empty);
  define('af_extension_bind', '在草稿中把 Skill 绑定到角色。roleId, extensionId, draftSeq?', Type.Object({
    roleId: Type.String(), extensionId: Type.String(), draftSeq: Type.Optional(Type.Number()),
  }));
  define('af_skill_read', '分页读取已安装 Skill 正文。extensionId, offset?, maxChars?', Type.Object({
    extensionId: Type.String(), offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()),
  }));
  define('af_knowledge_read', '读取场景知识索引或正文（行业口径、政策、规则说明）。不传 id 返回索引；kind=contracts 读取冻结指标→方法→履约视图；传 id 分页读正文。', Type.Object({
    id: Type.Optional(Type.String()), kind: Type.Optional(Type.String()),
    offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()),
  }));
  define('af_plugin_call', '调用已绑定且连接已验证的只读插件操作。pluginId, operationId, connectionId, args。', Type.Object({
    pluginId: Type.String(), operationId: Type.String(), connectionId: Type.String(), args: Loosely,
  }));

}
