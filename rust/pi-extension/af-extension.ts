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

// Request-budget policy published by AF. The runtime clamps the output limit to
// `window - input - max(4096, 15% of input)`; these values let the extension
// detect a request that would be squeezed below a usable output budget before
// it is sent, and let AF persist the real numbers.
const TARGET_OUTPUT_TOKENS = Number(process.env.AF_TARGET_OUTPUT_TOKENS ?? 0) || 8192;
const MIN_OUTPUT_TOKENS = Number(process.env.AF_MIN_OUTPUT_TOKENS ?? 0) || 2048;
const CONTEXT_WINDOW = Number(process.env.AF_CONTEXT_WINDOW ?? 0) || 0;
const SAFETY_MARGIN_TOKENS = Number(process.env.AF_SAFETY_MARGIN_TOKENS ?? 0) || 4096;
const KEEP_RECENT_TOKENS = Number(process.env.AF_KEEP_RECENT_TOKENS ?? 0) || 20_000;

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
  period: Type.Optional(Type.String({ description: '分析期间；v2 公式同时要求 sourcePeriod 指明事实实际期间' })),
  sourcePeriod: Type.Optional(Type.String({ description: '真实来源期间，YYYY / YYYY-H1 / YYYY-Q1；期初余额为对应期初日期 YYYY-MM-DD，不得改写成分析期间' })),
  unitEvidence: Type.Optional(Type.Object({ evidenceId: Type.String(), quote: Type.Optional(Type.String()) }, { description: '数值行未带单位时，引用同一原文快照的表头 evidenceId，服务端读取完整原文校验倍率；可省略 quote，若提供必须是该证据的真实连续摘录，不能改写单位' })),
  scope: Type.Optional(Type.String()),
  evidenceId: Type.String(),
  quote: Type.Optional(Type.String()),
});
// Calculation inputs have a stricter context contract than general findings.
// Expose the server's required fields up front instead of teaching them through
// repeated rejected model calls. Existing finding references inherit context.
const CalculationClaimSchema = Type.Object({
  ...ClaimSchema.properties,
  unit: Type.String(),
  entity: Type.String(),
  period: Type.String({ description: '分析期间；v2 公式还须提供 sourcePeriod 指明事实实际期间' }),
  scope: Type.String({ description: '真实统计口径；分部数据使用 分部:实际分部名称' }),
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

  // AF builds the summary from durable state. This keeps compaction working
  // even when the conversation itself is too large to summarize.
  pi.on('session_before_compact', async (event: any) => {
    const info = compactionInfo(event);
    await observe('/compaction/begin', info);
    try {
      const summary = await afSummary(info);
      if (summary) {
        return {
          compaction: {
            summary,
            firstKeptEntryId: event?.preparation?.firstKeptEntryId,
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
          const args = name === 'af_plan' ? { ...params, workProtocol: 'scoped-v1' } : params ?? {};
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

  define('af_plan', '主 Agent 按用户问题拆解工作，不按完整领域模板扩展范围。局部问答用 focused 与问题专属 standards，通常不填 moduleId；仍使用相关领域知识、公式和证据校验。仅用户要求完整模块评价时才用 moduleId 引入整套标准。不能为交付形式错误扩展任务，也不能为局部修订重规划已验收节点。局部需求变更后可只提交受影响节点的定义（或对未受影响节点设 keepExisting=true），服务端自动保留未受影响节点的契约与完成状态。每个节点委派专业或兜底角色，主 Agent 验收。', Type.Object({
    deliveryScope: Type.Optional(Type.Union([Type.Literal('full'), Type.Literal('focused')], { description: '默认 full：完整构建的模块全部落实；局部问答/计算选择 focused，不能据此缩减已承诺报告' })),
    scopeReason: Type.Optional(Type.String({ description: 'focused 必填：本次用户目标及限定范围，写入任务契约' })),
    nodes: Type.Array(Type.Object({
      nodeId: Type.String(),
      keepExisting: Type.Optional(Type.Boolean({ description: '局部需求变更后保留该未受影响节点的现有契约与完成状态；设为 true 时无需重复填写其他字段' })),
      title: Type.Optional(Type.String()), assignee: Type.Optional(Type.String()),
      deps: Type.Optional(Type.Array(Type.String())),
      moduleId: Type.Optional(Type.String({ description: '当前有效构建中的模块；自动绑定该模块的冻结标准并校验允许角色' })),
      mode: Type.Optional(Type.Literal('delegate')),
      decisionReason: Type.Optional(Type.String({ minLength: 1, description: '为何由该负责人承担：角色职责与适用时机、权限、依赖；不要只写“任务复杂”' })),
      ownerBasis: Type.Optional(Type.Literal('specialist', { description: '专业或兜底角色执行，主 Agent 验收' })),
      candidateRoles: Type.Optional(Type.Array(Type.Object({
        role: Type.String({ description: '场景中已启用的专业角色 ID' }),
        fit: Type.Optional(Type.String({ description: 'fit|partial|none：与本次任务的职能匹配程度' })),
        note: Type.Optional(Type.String({ description: '选择或排除依据；兜底选择须说明专属角色为何不匹配' })),
      }), { description: '候选专业角色与选择依据；无匹配模块的兜底委派必填' })),
      scope: Type.Optional(Type.String({ description: '做什么：范围、必答问题与交付内容' })),
      inputs: Type.Optional(Type.Record(Type.String(), Type.Any(), { description: '用什么输入：材料范围、主体、期间、口径与共享数据' })),
      expectedOutput: Type.Optional(Type.String({ description: '结果形式与交付位置；仅文档任务要求章节' })),
      deliveryRequired: Type.Optional(Type.Boolean({ description: '当前交付是否必须采用该节点结果；默认 true，答案、计算和文档均适用。focused 问答的专业结果保持 true；仅不承担用户验收目标的内部协调步骤可 false' })),
      standards: Type.Optional(Type.Array(Type.Object({
        id: Type.String({ description: '不得使用当前冻结领域的已有标准 ID；领域标准只能通过 moduleId 引用' }), requirement: Type.String(),
        detail: Type.Optional(Type.String()),
        required: Type.Optional(Type.Boolean({ description: '默认必需；不能把已冻结的领域标准改成可选' })),
        source: Type.Optional(Type.String()),
        metrics: Type.Optional(Type.Array(Type.String(), { description: '仅自定义标准的可选指标；领域指标由模块标准带入，不能借此冒用' })),
        minPeriods: Type.Optional(Type.Integer({ minimum: 1 })),
      }), { description: '本次用户要求形成的可验收条件；输入主体/期间/口径变化会形成新的契约版本' })),
    })),
  }));
  define('af_plan_update', '更新计划节点状态。updates:[{nodeId,status,note?}]', Type.Object({
    updates: Type.Array(Type.Object({ nodeId: Type.String(), status: Type.String(), note: Type.Optional(Type.String()) })),
  }));
  define('af_delegate', '委派专业子 Agent，立即返回 executionId。必须已有 af_plan 声明的节点契约（范围/依据/输入/依赖/标准），标准版本随任务下发；缺少标准或角色不符会被拒绝。acceptance/expectedOutput 仅为兼容字段，不能替代计划中的标准。', Type.Object({
    role: Type.String(), nodeId: Type.String(), goal: Type.String(),
    acceptance: Type.Optional(Type.Array(Type.String())),
    expectedOutput: Type.Optional(Type.String()),
    materials: Type.Optional(Type.Array(Type.String())),
  }));
  const RevisionItem = Type.Object({
    standardId: Type.String(), location: Type.String(), issue: Type.String(), expectedChange: Type.String(),
    keep: Type.Optional(Type.String()),
    editTargets: Type.Array(Type.Object({
      path: Type.String({description:'content 内具体 JSON Pointer；表格下标从 0 开始，必须核对实际行列'}),
      quote: Type.Optional(Type.String({description:'字符串中唯一的完整待替换片段'})),
      before: Type.Optional(Type.Any({description:'原值；删除条目提供完整原值，整行替换提供原行数组'})),
      rowLabel: Type.Optional(Type.Any({description:'表格单元格必填：该行标签实际值；默认第一列，用 rowLabelColumn 可选择指标名称列，避免相同原值导致定位错行'})),
      rowLabelColumn: Type.Optional(Type.Integer({minimum:0,description:'行标签所在列，从 0 开始，默认 0'})),
      columnLabel: Type.Optional(Type.Any({description:'表格单元格必填：该列实际表头'})),
      append: Type.Optional(Type.Boolean()), remove: Type.Optional(Type.Boolean({description:'删除该对象属性或数组元素；不与 quote/append 混用'})),
    })),
    checks: Type.Optional(Type.Array(Type.Object({
      path: Type.String(), kind: Type.Union([Type.Literal('equals'),Type.Literal('contains'),Type.Literal('notContains'),Type.Literal('absent')]),
      value: Type.Optional(Type.Any()),
    }),{description:'合并后的可验证完成条件。检查旧说法残留、值/状态一致或属性删除；业务正确性仍由主 Agent 审核'})),
  });
  define('af_update_assignment', '给本任务专业执行补充要求或答复内部协调请求；回复时携 requestId，内容以 note 保存。漏授权位置用 revisionScope 在同一轮追加，避免重交和重派；需读取最新 review.id 与 scopeDigest。', Type.Object({
    executionId: Type.String(), requestId: Type.Optional(Type.String()), goal: Type.Optional(Type.String()), note: Type.Optional(Type.String()),
    revisionScope: Type.Optional(Type.Object({baseResultId:Type.String(),candidateDigest:Type.String(),reviewId:Type.String(),scopeDigest:Type.String(),items:Type.Array(RevisionItem)})),
  }));
  define('af_recover_execution', '恢复本任务失败/停止/状态不明的专业执行，沿用原角色和契约。decision=retry|restart|resume；待审须先审核，不能接管或取消用户问题。', Type.Object({
    executionId: Type.String(), decision: Type.String(), note: Type.Optional(Type.String()),
  }));
  define('af_context_read', '读取任务上下文。默认返回索引（事实、计划、材料、子结果、结论+指标取值+判定计数），索引按需分页；超大单项结果返回 contentPage 和 read，按 read 参数续读，拼接 content 后得到完整 JSON，contentDigest 防止跨版本拼接，不要重复计算。section=report_validation 按 diagnosticsSeq 读取不可变完整预检诊断，reportSection 按章过滤，offset/limit 按条分页；detailPaged 项以 issueIndex 加 offset/limit 按字符读取，翻页无需重新预检；section=assignment 读取本节点委派目标、补充纠正与最新合并后的 rework（含 reviewId、scopeDigest 与完整 editTargets）；section=published_report 读取最新已发布报告以复用修订；section=report_drafts 读取草稿索引，reportSection 指定章节、offset/limit 按字符分页；section=obligations 读取任务冻结的业务履约清单，reportSection 按章过滤后按 offset/limit 分页；section=findings|results|materials|facts|plan 单独翻页（offset/limit，可按 role 过滤）；findingId/key 读单条结论详情；claimSelector=metric@period#scope!findingId 可按已绑定 finding 精确选择，省略 findingId 时保留主体/口径冲突；inputPath=[公式变量,...] 按层展开原始计算链；resultId 读子结果详情（默认精简省略冗长 frozen，可通过 view=review|content|semantic_review|frozen 定向读取）。', Type.Object({
    section: Type.Optional(Type.String()),
    view: Type.Optional(Type.Union([Type.Literal('default'), Type.Literal('review'), Type.Literal('content'), Type.Literal('semantic_review'), Type.Literal('frozen')])),
    reportSection: Type.Optional(Type.String()),
    textSearch: Type.Optional(Type.String({ minLength: 1, description: '仅 section=report_drafts：只读搜索草稿正文的精确原文，可按 reportSection 过滤；返回命中次数、行号和上下文，offset/limit 按命中条目分页。检查旧错误是否残留用此字段，不要用 bodyEdits 或替换为 X 试探。' })),
    diagnosticsSeq: Type.Optional(Type.Integer({ minimum: 1 })),
    issueIndex: Type.Optional(Type.Integer({ minimum: 0 })),
    contentOffset: Type.Optional(Type.Integer({ minimum: 0, description: '超大上下文结果的字符分页起点；按返回 read 继续，不与条目 offset 混用' })),
    contentLimit: Type.Optional(Type.Integer({ minimum: 1, maximum: 24000 })),
    contentDigest: Type.Optional(Type.String({ description: '续读时使用返回的摘要，防止拼接不同版本；发生变化时从首片重新读取' })),
    role: Type.Optional(Type.String()),
    offset: Type.Optional(Type.Number()),
    limit: Type.Optional(Type.Number()),
    findingId: Type.Optional(Type.String()),
    claimSelector: Type.Optional(Type.String({ description: 'metric@period#scope 或 metric@period#scope!findingId；单独使用列出匹配候选与findingId，保留主体/口径冲突，不自动选最新；!findingId 只能选择本任务已绑定 finding，结合 findingId 读取计算链' })),
    inputPath: Type.Optional(Type.Array(Type.String())),
    key: Type.Optional(Type.String()),
    resultId: Type.Optional(Type.String()),
  }));
  define('af_context_commit', '提交共享事实。', Type.Object({
    key: Type.String(), value: Type.String(), sourceRefs: Type.Optional(Type.Array(Type.String())), baseContextVersion: Type.Optional(Type.Number()),
  }));
  define('af_progress_snapshot', '读取当前任务所有执行、计划节点、待验收结果与待答复请求；用于回答进度问题。', Empty);
  define('af_apply_requirement', '必须区分 changeKind：requirement=需求/标准改变；revision=原标准下局部内容修订，保留验收标准，不需重新规划；presentation=展示调整，不重置任何成果。仅依赖复核用 af_review_result。content 必填；局部变更传 affectedNodes（节点 id 或角色名），确认全任务变化必须显式传 scope="global"；仅协调既有执行阻塞时不要调用。服务端会做下游闭包、重置节点、作废旧结果与失效引用。', Type.Object({
    changeKind: Type.Union([Type.Literal('requirement'), Type.Literal('revision'), Type.Literal('presentation')]),
    content: Type.String(), affectedNodes: Type.Optional(Type.Array(Type.String())),
    scope: Type.Optional(Type.Union([Type.Literal('global'), Type.Literal('nodes')])),
  }));
  define('af_progress', '上报进度。label, percent, detail。', Type.Object({
    label: Type.String(), percent: Type.Optional(Type.Number()), detail: Type.Optional(Type.String()),
  }));
  define('af_ask_user', '主 Agent 向用户异步提问并立即返回 WAITING_USER_ASYNC（不阻塞其他并发节点的验收与派发）；blocking="task" 表示全任务前置阻塞，blocking="advisory"（默认）表示局部缺口/征询不阻塞其他节点与预交付。用户答复后系统自动唤醒主 Agent。专业 Agent 调用时只把问题交给主 Agent，返回 ESCALATED，通过 context_read(section=coordination) 读取协调回复。', Type.Object({
    question: Type.String(), options: Type.Optional(Type.Array(Type.String())),
    allowText: Type.Optional(Type.Boolean()), factKey: Type.Optional(Type.String()),
    kind: Type.Optional(Type.String()), title: Type.Optional(Type.String()),
    blocking: Type.Optional(Type.Union([Type.Literal('advisory'), Type.Literal('task')])),
  }));
  define('af_submit_result', '返工必须读取原稿和最新退回意见，使用 revision 提交局部补丁，不传 content，不重写全文；未被退回的标准回应、正文、表格和来源由服务端继承。提交子执行结果并等待主 Agent 验收。必须按任务下发的当前契约逐项回应 standardResponses（met 绑定真实 finding/证据/文件或结果原文；指标引用已确认 claim 或实际证据，覆盖是否充分交主 Agent 审核；not_applicable 说明依据）；契约被重规划替代后旧执行不能再提交。未满足项也可提交待审，必须如实说明原因和影响；提交不等于通过或授权缩减范围。期间/口径文字、回应释义由主 Agent 结合冻结证据语义审核，不为内部表达差异向用户索要授权。content 是模块最终发布载荷（body/tables/charts/data/checks），正文数字必须来自已确认 claim；allowedLiterals 仅接受带出处的日期/时间/编号对象，不接受业务语句。已有 af_calculate/af_finding_commit 结论通过 findingRefs 引用本执行 CONFIRMED findingId，不重写 claims/derivation。findings 仅提交新增结论：数字放 claims，服务端重新核算。summary 简明，未完成项放 unresolved。', Type.Object({
    summary: Type.String(),
    previewOnly: Type.Optional(Type.Boolean({description:'仅合并局部修订并检查完成条件，返回合并稿；不保存结果、不触发审核。正式提交仍校验证据和契约'})),
    revision: Type.Optional(Type.Object({
      baseResultId: Type.String(), candidateDigest: Type.String(), scopeDigest: Type.Optional(Type.String({description:'最新 review.scopeDigest；同轮补充修改范围后必填，防止按旧范围提交'})),
      changes: Type.Array(Type.Object({item: Type.Integer({minimum:0}),target: Type.Integer({minimum:0}),value:Type.Optional(Type.Any())}), {description:'item 为最新 reworkItems 下标，target 为该项 editTargets 下标，均从 0 开始。一次提交全部指定替换位置，正文、表格同时同步；仅传该位置的新片段或单元格值。纯补证且没有替换位置时可传空数组。其余内容继承原稿'}),
      findingReplacements: Type.Optional(Type.Array(Type.Object({from:Type.String(),to:Type.String()}),{description:'只替换退回标准使用的错误结论，to 为已核实的新 findingId；其他来源自动保留'})),
    })),
    limitedReason: Type.Optional(Type.String({ description: '用户已明确授权限定范围时必填；说明授权来源、未满足标准、资料限制和交付影响。仅用于受限研究结果，不得视为完整通过' })),
    content: Type.Optional(Type.Record(Type.String(), Type.Any(), { description: '模块最终内容：body、tables、charts、data、checks；allowedLiterals 仅用于带 source/evidenceId 的日期/时间/编号对象（type=date|time|identifier|code，时间 HH:MM[:SS]，支持普通/新能源车牌）' })),
    standardResponses: Type.Optional(Type.Array(Type.Object({
      standardId: Type.String(),
      status: Type.Union([Type.Literal('met'), Type.Literal('not_met'), Type.Literal('not_applicable')]),
      location: Type.Optional(Type.String({ description: '对应交付内容的位置（章节、段落、表格或计算结果）' })),
      findingRefs: Type.Optional(Type.Array(Type.String(), { description: '本执行已确认的 findingId；标准要求指标时必须有对应 claim' })),
      evidenceRefs: Type.Optional(Type.Array(Type.String(), { description: '本任务已存在的 evidenceId；不存在的引用会被拒绝' })),
      artifactRefs: Type.Optional(Type.Array(Type.String(), { description: '本任务已存在的交付文件 id' })),
      quote: Type.Optional(Type.String({ description: '本次结果的一段真实原文（不少于 8 字），必须出现在 summary 或引用结论中' })),
      note: Type.Optional(Type.String({ description: 'not_met / not_applicable 必须说明原因与依据' })),
    }), { description: '逐项回应任务标准；met 必须绑定真实交付（finding/证据/文件/真实原文），初次提交必需标准不得遗漏，未满足项如实标 not_met；revision 时仅传退回标准的更新，其余自动继承' })),
    findingRefs: Type.Optional(Type.Array(Type.String(), { description: '本任务、本执行已保存且 CONFIRMED 的 findingId；完整计算链由服务端关联' })),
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
  }));
  define('af_review_result', '主 Agent 按结果的当前有效契约逐项验收。契约已被重规划替代、依赖结果版本已失效或提交引用不实，均不能接受。读取 semanticReview、numericObservation 和冻结候选，按业务含义核实期间、口径与证据覆盖；不以字面一致代替判断，也不把作者的 met 当作通过。accept 必须为每条必需标准记录 pass 与具体依据和疑点处置；rework 必须逐条指出标准、位置、问题与预期修改结果，由原责任方修订，不能代替改写。', Type.Object({
    previewOnly: Type.Optional(Type.Boolean({description:'先校验完整修改要求并返回实际行列上下文，不执行退回、不创建新一轮'})),
    resultId: Type.String(), decision: Type.String(), feedback: Type.Optional(Type.String()), allowPreviousRequirement: Type.Optional(Type.Boolean()),
    resultVersion: Type.Optional(Type.Number({ description: '审核对应的结果版本；与当前版本不一致时拒绝，避免旧版本被误审' })),
    candidateDigest: Type.Optional(Type.String({ description: '使用 af_context_read(resultId) 的 result.candidateDigest 或分页外层 resultIdentity.candidateDigest；不要用翻页的 contentPage.digest。与冻结候选不一致时拒绝' })),
    contentDigest: Type.Optional(Type.String({ description: '预期正文摘要（历史兼容）；与结果正文不一致时拒绝' })),
    standardReviews: Type.Optional(Type.Array(Type.Object({
      standardId: Type.String(), verdict: Type.Union([Type.Literal('pass'), Type.Literal('fail')]),
      basis: Type.Optional(Type.String({ description: '判断依据：核对的数值、来源、解释或依赖结果' })),
      note: Type.Optional(Type.String()),
    }), { description: 'accept 时必须覆盖全部必需标准且全部 pass' })),
    reworkItems: Type.Optional(Type.Array(RevisionItem, {description:'一次列出当前候选全部实质问题、完整修改范围和完成条件'})),
  }));
  define('af_web_search', '公网检索（默认 DeepSeek 搜索 API，失败回退 HTML 引擎）。query, limit?, oriQuestion?。返回 engine、results[title,url,snippet,summary?,siteName?,date?,authority?,rerankScore?]。结果不是证据，需 web_fetch 或材料引用。', Type.Object({
    query: Type.String(), limit: Type.Optional(Type.Number()), oriQuestion: Type.Optional(Type.String()), page: Type.Optional(Type.Number()),
  }));
  define('af_web_fetch', '抓取网页并返回正文 Markdown/纯文本与 evidenceId（默认 DeepSeek Fetch API，失败/PDF 回退 AF 本地抓取；同任务自动复用规范化 URL 与内容去重缓存）。长文档建议先传 mode="locate" + focus 一次获取所有关键词偏移索引，再按 offset 用 mode="read" 精准读取；或传 offset + focus + seekNext=true 跳到下一个命中处。返回 engine、degraded?、fallbacks?', Type.Object({
    url: Type.String(), focus: Type.Optional(Type.Array(Type.String())),
    maxChars: Type.Optional(Type.Number()), offset: Type.Optional(Type.Number()),
    refresh: Type.Optional(Type.Boolean()),
    mode: Type.Optional(Type.Union([Type.Literal('read'), Type.Literal('locate')])),
    seekNext: Type.Optional(Type.Boolean()),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100 })),
  }));
  define('af_material_list', '列出任务材料版本及已抓取的公开网页缓存（materials 为上传件，webSources 为本任务已缓存公开来源并含 authority）。两者均可通过 materialVersionId 用 af_material_read 读取，已缓存来源无需重复 af_web_fetch。', Empty);
  define('af_material_read', '读取材料或已缓存公开来源的文本并返回带精确位置的 evidenceId。offset 为 Unicode 字符偏移；长文档可先用 mode="locate" + focus 一次检索全部命中偏移与预览，再用 mode="read" 读取目标页；需一次读取多个非连续片段时传 ranges（最多 8 段，每段 {offset,maxChars?}）；指定 offset 时默认仅在本页查找，传 seekNext=true 可从 offset 向后跳至下一个 focus 命中处。maxChars 控制正文长度。', Type.Object({
    materialVersionId: Type.String(), offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()), focus: Type.Optional(Type.Array(Type.String())),
    mode: Type.Optional(Type.Union([Type.Literal('read'), Type.Literal('locate')])),
    seekNext: Type.Optional(Type.Boolean()),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100 })),
    ranges: Type.Optional(Type.Array(Type.Object({
      offset: Type.Integer({ minimum: 0 }),
      maxChars: Type.Optional(Type.Integer({ minimum: 1, maximum: 120000 })),
    }), { minItems: 1, maxItems: 8, description: '一次读取多个非连续窗口（最多 8 段）；各段独立返回 offset/nextOffset/evidence，不可拼接为连续正文' })),
  }));
  define('af_table_parse', '解析 CSV 表格并返回行与 evidenceId。materialVersionId', Type.Object({ materialVersionId: Type.String() }));
  const CalcItemSchema = Type.Object({
    key: Type.String(), title: Type.String(), statement: Type.String(), ruleId: Type.String(),
    inputs: Type.Record(Type.String(), Type.Union([CalculationClaimSchema, Type.Object({findingId: Type.String(), metric: Type.String({description:'指标名；期间与分部口径分别填写 period、scope'}), period: Type.Optional(Type.String()), scope: Type.Optional(Type.String({description:'同年多个分部时必填，精确选择已有 claim 口径；不改变原始口径'}))}), Type.Object({
      metric:Type.String(), value:Type.Number(), unit:Type.String(), entity:Type.String(), period:Type.String(), scope:Type.String(),
      assumption:Type.Object({rationale:Type.String(),limitations:Type.String()}),
    }), Type.Object({
      metric:Type.String(), unit:Type.String(), entity:Type.String(), period:Type.String(), scope:Type.String(),
      parameter:Type.Object({choice:Type.String(),rationale:Type.String()}),
    })])),
  });
  define('af_calculate', '由任务冻结领域包公式计算，禁止自填结果。支持单次提交（传 key/title/statement/ruleId/inputs）或一次批量提交多项（传 items=[{key,title,statement,ruleId,inputs},...]，最多 30 项，单条失败不影响其他项）。先 af_knowledge_read(id=ruleId) 读取 inputs/inputUnits/params.inputSources。inputs 按公式变量提供原始 Claim 或 findingId/metric/period 引用，同主体、期间及规定单位。未声明 scopeContract 时各输入须同口径；声明后逐变量遵守其口径角色，分部以 分部:实际分部名称 标记，不能把合并与母公司混用。数值行未带单位时 unitEvidence 引用同一原文快照的真实表头 evidenceId（可直接复用 material_read/web_fetch 返回的 unitHeaderEvidence.evidenceId），可省略 quote 由服务端读取，不得跨快照套用表头。规则参数仅限冻结 inputSources 的 knowledge_parameter：提供 metric/unit/entity/period/scope/parameter:{choice,rationale}，值由冻结分类生成。情景假设限冻结 inputSources 的 scenario_assumption 允许值或 sensitivity.assumptions.*：提供 metric/value/unit/entity/period/scope/assumption:{rationale,limitations}。参数与假设不传 evidenceId/quote；服务器独立登记C级分析输入、冻结知识谱系与审计，不视作银行审批、用户确认或公司事实。不同取值的已登记情景假设及对应计算结果可以并列比较；每档保留独立 key 和真实引用，不要改造公式指标名或删掉一档来规避冲突。财务原值必须取证。旧冻结契约没有声明时，不重复尝试同一输入；补真实资料或提出具体用户请求。', Type.Object({
    key: Type.Optional(Type.String()), title: Type.Optional(Type.String()), statement: Type.Optional(Type.String()), ruleId: Type.Optional(Type.String()),
    inputs: Type.Optional(Type.Record(Type.String(), Type.Union([CalculationClaimSchema, Type.Object({findingId: Type.String(), metric: Type.String({description:'指标名；期间与分部口径分别填写 period、scope'}), period: Type.Optional(Type.String()), scope: Type.Optional(Type.String({description:'同年多个分部时必填，精确选择已有 claim 口径；不改变原始口径'}))}), Type.Object({
      metric:Type.String(), value:Type.Number(), unit:Type.String(), entity:Type.String(), period:Type.String(), scope:Type.String(),
      assumption:Type.Object({rationale:Type.String(),limitations:Type.String()}),
    }), Type.Object({
      metric:Type.String(), unit:Type.String(), entity:Type.String(), period:Type.String(), scope:Type.String(),
      parameter:Type.Object({choice:Type.String(),rationale:Type.String()}),
    })]))),
    items: Type.Optional(Type.Array(CalcItemSchema, { minItems: 1, maxItems: 30, description: '批量计算项列表（最多 30 项）；与顶层单条参数二选一' })),
  }));
  define('af_finding_commit', '记录带证据与结构化 claim 的结论。数字必须放 claims 并绑定 evidenceId；citations 只作溯源，服务端自行决定必查规则。', Type.Object({
    key: Type.String(), title: Type.String(), statement: Type.String(),
    evidenceRefs: Type.Array(Type.String()),
    claims: Type.Optional(Type.Array(ClaimSchema)),
    citations: Type.Optional(Type.Array(Type.String())),
    confidence: Type.Optional(Type.String()),
  }));
  define('af_deliver', '交付已完成结果并冻结采用版本。form=answer|calculation|material_check|operation|document|report。answer 需 text；calculation/material_check 必须引用已验收/已核验结果（任务已有有效模块时不能省略 resultIds）；operation 必须提供实际成功回执 receipt.toolCallId 和 effect（说明文字不能代替执行）；document/report 只组装已定稿模块 resultIds，禁止另写业务正文，标题必须单行，跨模块数值冲突会退回。非文档交付不单独宣布整任务完成，文档待用户确认。', Type.Object({
    form: Type.String({ description: 'answer|calculation|material_check|operation|document|report' }),
    title: Type.Optional(Type.String()),
    text: Type.Optional(Type.String({ description: '仅 answer 使用的直接答复内容' })),
    checks: Type.Optional(Type.Array(Type.Any(), { description: '材料检查项；任务已有有效模块时必须通过 resultIds 采用' })),
    allowedLiterals: Type.Optional(Type.Array(Type.Any(), { description: 'answer/material_check 的日期/时间/编号豁免；仅结构化 {type:date|time|identifier|code,value,source|evidenceId}；时间 HH:MM[:SS]，支持普通/新能源车牌；不接受字符串或业务数值' })),
    receipt: Type.Optional(Type.Object({ toolCallId: Type.String(), effect: Type.Optional(Type.String()) }, { description: '领域操作的实际回执；必须是本任务已完成的 plugin_call' })),
    effect: Type.Optional(Type.String({ description: '本次操作要求的业务效果（read/write/...），必须与回执一致' })),
    resultIds: Type.Optional(Type.Array(Type.String(), { description: '采用的已验收/已核验模块结果 ID；必须是当前适用版本' })),
    revisionOf: Type.Optional(Type.String({ description: '仅修订已有成果时填写本任务该成果最新 deliverableId；独立的新问题不填，不因交付形式相同而替换旧答复。' })),
    sections: Type.Optional(Type.Array(Type.Object({
      title: Type.String(),
      resultIds: Type.Array(Type.String()),
    }), { description: '仅文档：按章节分组模块结果，不提供则每个模块一章；未传顶层 resultIds 时采用各章节 resultIds 的并集，全部仍须当前有效且已验收' })),
    note: Type.Optional(Type.String()),
  }));
  define('af_report_render', '按任务冻结的交付契约渲染文档：严格使用冻结模板、标准、证据和已确认 claim；正文数字用双花括号 {{claim:<metric>}} 引用，不能自造数值。必答章节、表格、图表和评估项由当前领域契约决定，不在工具描述里写死行业或信贷要求。支持 stage/appendBody/bodyEdits 分段保存，最终 useDraft=true 合成；草稿不作交付。缺失事实先取证或集中询问用户，不把未闭环占位写入正式文档。', Type.Object({
    title: Type.String(), sections: Type.Array(Type.Object({
      key: Type.String(), title: Type.Optional(Type.String()), body: Type.Optional(Type.String()),
      decisionContext: Type.Optional(Type.Object({entity:Type.String(),period:Type.String(),scope:Type.String()},{description:'正式报告在 subject 章填写评价主体、最近完整年度和合并口径；服务端据核实事实裁决偿债门槛'})),
      appendBody: Type.Optional(Type.String({ description: '仅 stage=true，向该章正文追加一个小节，与 body 不能同时使用' })),
      bodyEdits: Type.Optional(Type.Array(Type.Object({
        oldText: Type.String({ minLength: 1 }), newText: Type.String(),
        expectedCount: Type.Optional(Type.Integer({ minimum: 1, description: '原文预期出现次数，默认 1；多处替换必须显式填写' })),
      }), { description: '仅 stage=true，精确替换已保存正文中的引用或段落，无需重写整章。oldText 必须与最新草稿一致；所有修改基于同一原文，不可重叠。次数不符或并发更新则整体拒绝，保留原稿。不能与 body/appendBody 同用。' })),
      findingIds: Type.Optional(Type.Array(Type.String())), status: Type.Optional(Type.String()),
      allowedLiterals: Type.Optional(Type.Array(Type.String(), { description: '本章节完整日期或编号字面量；优先于顶层，空数组显式清除旧值。不能用于放行未经核实的财务数字。' })),
      replaceFindingIds: Type.Optional(Type.Boolean({ description: '仅 stage=true；默认 findingIds 追加。显式 true 时用本次数组替换绑定，用于核查后排除冲突结论；不更改历史结论或已发布报告' })),
      tables: Type.Optional(Type.Array(Type.Object({
        id: Type.String(), title: Type.Optional(Type.String()),
        columns: Type.Array(Type.String()),
        rows: Type.Array(Type.Array(Type.Union([
          Type.Object({ text: Type.String() }, { additionalProperties: false }),
          Type.Object({ claim: Type.String() }, { additionalProperties: false }),
        ]))),
      }), { description: '结构化表格；正文用 {{table:id}} 定位一次。每行与 columns 列数一致，数值格只填 {claim:"metric@period#scope!findingId"}，解释格填 {text:"分析"}，不手写数值或重复单位。服务端统一替换确认值、单位和引文，执行原有证据及覆盖校验。stage 时 tables 整体替换，省略保留旧表。' })),
      assessments: Type.Optional(Type.Array(Type.Object({
        obligationId: Type.String(), status: Type.Union([Type.Literal('supported'), Type.Literal('gap'), Type.Literal('not_applicable')]),
        conclusion: Type.Optional(Type.Union([Type.Literal('meets'), Type.Literal('violates'), Type.Literal('unknown'), Type.Literal('not_applicable')])),
        analysis: Type.String(),
        impact: Type.Optional(Type.String({ description: '该项核查/缺口对当前业务结论的影响（通用字段；兼容旧字段 creditImpact）' })),
        creditImpact: Type.Optional(Type.String({ description: '兼容别名：等价于 impact，新领域请优先使用 impact' })),
        nextAction: Type.String(),
        reason: Type.Optional(Type.String()), findingIds: Type.Optional(Type.Array(Type.String())),
        review: Type.Optional(Type.Record(Type.String(), Type.String(), { description: '按义务 assessmentFields 填写逐项审查字段及允许值，包含数值/评分状态或事件观察窗口；不可省略或把未核实填为未触发' })),
      }))),
      charts: Type.Optional(Type.Array(Type.Object({
        kind: Type.Union([Type.Literal('line'), Type.Literal('bar'), Type.Literal('flow')]),
        title: Type.String(), caption: Type.String({ description: '读图结论、业务影响与局限；数字用 claim 占位符' }),
        metrics: Type.Optional(Type.Array(Type.String(), { description: '同指标不同期间的已核实 metric ID；主体、单位、口径必须一致' })),
        steps: Type.Optional(Type.Array(Type.String(), { description: 'flow 的二至六步定性路径，每步不超过四十字' })),
      }))),
    })), note: Type.Optional(Type.String()), allowUnreviewedResults: Type.Optional(Type.Boolean()),
    assessOnly: Type.Optional(Type.Boolean({ description: '完整发布预检，复用发布的全部校验；必须显式提交章节或 useDraft=true 读取当前草稿。返回 canPublish、snapshot 和逐项 issues；契约允许时通过即自动发布，需只读预检须同时 autoCompose=false' })),
    autoCompose: Type.Optional(Type.Boolean({ description: 'assessOnly=true 时显式 false 只做完整预检不自动发布；省略时按冻结交付契约自动合成。true 不能覆盖未授权契约或未答复业务问题。' })),
    expectedCandidateDigest: Type.Optional(Type.String({ description: '预检通过后的 snapshot.candidateDigest；发布时校验候选未变化' })),
    stage: Type.Optional(Type.Boolean({ description: '保存未校验的小片段，按章节合并正文与履约评估，不生成报告。最终 useDraft=true 仍全量校验' })),
    restorePublishedVersionId: Type.Optional(Type.String({ description: '修订已发布报告时，先从 published_report 取得最新 artifactVersionId，再单独调用 stage=true、sections=[]、本字段。服务端恢复同需求版本完整 sourceSections（含引用、评估、图表）；已有修订草稿原样保留。无需模型抄写长报告，恢复不等于验收，仍需完整预检。' })),
    draft: Type.Optional(Type.Boolean({ description: '逐章校验并保存；失败时保留为 validated=false 的未验收片段并返回 validation.issues，最终预检仍须通过。不会发布或完成计划' })),
    useDraft: Type.Optional(Type.Boolean({ description: '合并本需求版本已保存章节；sections 可为空，最终合成仍完整校验' })),
    allowedLiterals: Type.Optional(Type.Array(Type.String(), { description: '确需出现的完整日期、证券/政策编号或政策原文字面量，在 note 说明出处。业务报告禁止纯数值白名单；事实和情景参数必须用 claim。' })),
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
