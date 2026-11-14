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
  const text = typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  return { content: [{ type: 'text' as const, text }], details: { value } };
}

const Empty = Type.Object({});
const ClaimSchema = Type.Object({
  metric: Type.String(),
  value: Type.Number(),
  unit: Type.Optional(Type.String()),
  entity: Type.Optional(Type.String()),
  period: Type.Optional(Type.String()),
  scope: Type.Optional(Type.String()),
  evidenceId: Type.String(),
  quote: Type.Optional(Type.String()),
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

  const define = (name: string, description: string, parameters: any, callName = name) => {
    pi.registerTool({
      name,
      label: name,
      description,
      parameters,
      async execute(toolCallId: string, params: any) {
        if (ALLOWED.length > 0 && !ALLOWED.includes(name)) throw new Error(`tool ${name} is not enabled`);
        const response = await postJson(`/tools/${callName}`, { toolCallId, args: params ?? {} });
        return result(response.result);
      },
    });
  };

  define('af_plan', '提交任务图 DAG。仅主 Agent。nodes:[{nodeId,title,assignee,deps}]', Type.Object({
    nodes: Type.Array(Type.Object({
      nodeId: Type.String(), title: Type.String(), assignee: Type.String(),
      deps: Type.Optional(Type.Array(Type.String())),
    })),
  }));
  define('af_plan_update', '更新计划节点状态。updates:[{nodeId,status,note?}]', Type.Object({
    updates: Type.Array(Type.Object({ nodeId: Type.String(), status: Type.String(), note: Type.Optional(Type.String()) })),
  }));
  define('af_delegate', '委派专业子 Agent，立即返回 executionId。', Type.Object({
    role: Type.String(), nodeId: Type.String(), goal: Type.String(),
    acceptance: Type.Optional(Type.Array(Type.String())),
    expectedOutput: Type.Optional(Type.String()),
    materials: Type.Optional(Type.Array(Type.String())),
  }));
  define('af_update_assignment', '给运行中的子执行补充要求。', Type.Object({
    executionId: Type.String(), goal: Type.Optional(Type.String()), note: Type.Optional(Type.String()),
  }));
  define('af_recover_execution', '处理失败/停止的子执行。', Type.Object({
    executionId: Type.String(), decision: Type.String(), note: Type.Optional(Type.String()),
  }));
  define('af_context_read', '读取任务上下文。默认返回索引（事实、计划、材料、子结果、结论+指标取值+判定计数），索引按需分页。section=report_drafts 读取草稿索引，reportSection 指定章节、offset/limit 按字符分页；section=obligations 读取任务冻结的业务履约清单；section=findings|results|materials|facts|plan 单独翻页（offset/limit，可按 role 过滤）；findingId/key 读单条结论详情；claimSelector=metric@period#scope!findingId 可按已绑定 finding 精确选择，省略 findingId 时保留主体/口径冲突；inputPath=[公式变量,...] 按层展开原始计算链；resultId 读子结果详情。', Type.Object({
    section: Type.Optional(Type.String()),
    reportSection: Type.Optional(Type.String()),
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
  define('af_apply_requirement', '主 Agent 判断用户需求变更后调用。content 必填；affectedNodes 可选（节点 id 或角色名，缺省=全部专业 part）。服务端会做下游闭包、重置节点并作废旧结果。', Type.Object({
    content: Type.String(), affectedNodes: Type.Optional(Type.Array(Type.String())),
  }));
  define('af_progress', '上报进度。label, percent, detail。', Type.Object({
    label: Type.String(), percent: Type.Optional(Type.Number()), detail: Type.Optional(Type.String()),
  }));
  define('af_ask_user', '向用户提问；服务端会等待用户在 AF 卡片中答复后返回。', Type.Object({
    question: Type.String(), options: Type.Optional(Type.Array(Type.String())),
    allowText: Type.Optional(Type.Boolean()), factKey: Type.Optional(Type.String()),
    kind: Type.Optional(Type.String()), title: Type.Optional(Type.String()),
  }));
  define('af_submit_result', '提交子执行结果并等待主 Agent 验收。已有 af_calculate/af_finding_commit 结论通过 findingRefs 引用本执行 CONFIRMED findingId，不重写 claims/derivation。findings 仅提交新增结论：数字放 claims，服务端重新核算。summary 简明，未完成项放 unresolved。', Type.Object({
    summary: Type.String(),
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
  define('af_review_result', '主 Agent 验收子结果。resultId, decision:accept|rework, feedback?', Type.Object({
    resultId: Type.String(), decision: Type.String(), feedback: Type.Optional(Type.String()), allowPreviousRequirement: Type.Optional(Type.Boolean()),
  }));
  define('af_web_search', '公网检索。query, limit?, page?。结果不是证据，需 web_fetch 或材料引用。', Type.Object({
    query: Type.String(), limit: Type.Optional(Type.Number()), page: Type.Optional(Type.Number()),
  }));
  define('af_web_fetch', '抓取网页并返回正文与 evidenceId。url, focus?, maxChars?, offset?, refresh?', Type.Object({
    url: Type.String(), focus: Type.Optional(Type.Array(Type.String())),
    maxChars: Type.Optional(Type.Number()), offset: Type.Optional(Type.Number()),
    refresh: Type.Optional(Type.Boolean()),
  }));
  define('af_material_list', '列出任务材料版本。', Empty);
  define('af_material_read', '读取材料文本并返回 evidenceId。materialVersionId, offset?, maxChars?, focus?', Type.Object({
    materialVersionId: Type.String(), offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()), focus: Type.Optional(Type.Array(Type.String())),
  }));
  define('af_table_parse', '解析 CSV 表格并返回行与 evidenceId。materialVersionId', Type.Object({ materialVersionId: Type.String() }));
  define('af_calculate', '由任务冻结领域包公式计算，禁止自填结果。inputs 按公式变量提供原始 Claim 或 findingId/metric/period 引用，同主体、期间、口径及单位。情景假设输入仅限冻结公式的 sensitivity.assumptions.*：提供 metric/value/unit/entity/period/scope/assumption:{rationale,limitations}，不传 evidenceId/quote。服务器独立登记C级Agent提出的假设、原值与审计记录，不视作用户确认、历史事实或预测。财务原值不能声明为假设。规则或输入缺失须补齐，不填零。', Type.Object({
    key: Type.String(), title: Type.String(), statement: Type.String(), ruleId: Type.String(),
    inputs: Type.Record(Type.String(), Type.Union([ClaimSchema, Type.Object({findingId: Type.String(), metric: Type.String(), period: Type.Optional(Type.String())}), Type.Object({
      metric:Type.String(), value:Type.Number(), unit:Type.String(), entity:Type.String(), period:Type.String(), scope:Type.String(),
      assumption:Type.Object({rationale:Type.String(),limitations:Type.String()}),
    })])),
  }));
  define('af_finding_commit', '记录带证据与结构化 claim 的结论。数字必须放 claims 并绑定 evidenceId；citations 只作溯源，服务端自行决定必查规则。', Type.Object({
    key: Type.String(), title: Type.String(), statement: Type.String(),
    evidenceRefs: Type.Array(Type.String()),
    claims: Type.Optional(Type.Array(ClaimSchema)),
    citations: Type.Optional(Type.Array(Type.String())),
    confidence: Type.Optional(Type.String()),
  }));
  define('af_report_render', '按任务冻结交付契约渲染报告，必须覆盖必答章节。正文数字使用双花括号 {{claim:<metric>}} 引用本章 findings 的已核实指标；同指标多期间用 {{claim:metric@period}} 消歧，同期不同分部用 {{claim:metric@period#scope}}；多个确认 finding 同时提供同一指标且主体不同，用 {{claim:metric@period#scope!findingId}} 精确选择本章已绑定的 finding，服务端会把该选择冻结进审计快照。findingIds 可关联已验收结论。长报告优先 stage=true 按小节 appendBody 和逐批 assessments 保存未校验片段（同 obligationId 替换，findingIds 合并，body/charts 替换），不要一次输出整章全部评估；也可逐章 draft=true 校验保存，最后 useDraft=true、sections=[] 合成；草稿不算交付。每章必须有分析、模板必答小节、比较表；图表只用核实 metrics 或定性 flow，附解释 caption。缺材料写明缺口，不编造指标。用 af_context_read(section=obligations) 读取履约清单，每章 assessments 逐项说明分析、信用影响与后续动作；已有输入不得写无法计算。', Type.Object({
    title: Type.String(), sections: Type.Array(Type.Object({
      key: Type.String(), title: Type.Optional(Type.String()), body: Type.Optional(Type.String()),
      appendBody: Type.Optional(Type.String({ description: '仅 stage=true，向该章正文追加一个小节，与 body 不能同时使用' })),
      findingIds: Type.Optional(Type.Array(Type.String())), status: Type.Optional(Type.String()),
      replaceFindingIds: Type.Optional(Type.Boolean({ description: '仅 stage=true；默认 findingIds 追加。显式 true 时用本次数组替换绑定，用于核查后排除冲突结论；不更改历史结论或已发布报告' })),
      assessments: Type.Optional(Type.Array(Type.Object({
        obligationId: Type.String(), status: Type.Union([Type.Literal('supported'), Type.Literal('gap'), Type.Literal('not_applicable')]),
        conclusion: Type.Optional(Type.Union([Type.Literal('meets'), Type.Literal('violates'), Type.Literal('unknown'), Type.Literal('not_applicable')])),
        analysis: Type.String(), creditImpact: Type.String(), nextAction: Type.String(),
        reason: Type.Optional(Type.String()), findingIds: Type.Optional(Type.Array(Type.String())),
        review: Type.Optional(Type.Record(Type.String(), Type.String(), { description: '按义务 assessmentFields 填写逐项审查字段及允许值，包含数值/评分状态或事件观察窗口；不可省略或把未核实填为未触发' })),
      }))),
      charts: Type.Optional(Type.Array(Type.Object({
        kind: Type.Union([Type.Literal('line'), Type.Literal('bar'), Type.Literal('flow')]),
        title: Type.String(), caption: Type.String({ description: '读图结论、信用影响与局限；数字用 claim 占位符' }),
        metrics: Type.Optional(Type.Array(Type.String(), { description: '同指标不同期间的已核实 metric ID；主体、单位、口径必须一致' })),
        steps: Type.Optional(Type.Array(Type.String(), { description: 'flow 的二至六步定性路径，每步不超过四十字' })),
      }))),
    })), note: Type.Optional(Type.String()), allowUnreviewedResults: Type.Optional(Type.Boolean()),
    assessOnly: Type.Optional(Type.Boolean({ description: '仅检查领域包业务履约清单，返回可计算项、遗漏和决策边界；可在委派前调用，不生成报告' })),
    stage: Type.Optional(Type.Boolean({ description: '保存未校验的小片段，按章节合并正文与履约评估，不生成报告。最终 useDraft=true 仍全量校验' })),
    draft: Type.Optional(Type.Boolean({ description: '逐章校验并持久保存，不发布报告、不完成计划' })),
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
  define('af_knowledge_read', '读取场景知识索引或正文（行业口径、政策、规则说明）。不传 id 返回索引；传 id 分页读正文。', Type.Object({
    id: Type.Optional(Type.String()), kind: Type.Optional(Type.String()),
    offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()),
  }));
  define('af_plugin_call', '调用已绑定且连接已验证的只读插件操作。pluginId, operationId, connectionId, args。', Type.Object({
    pluginId: Type.String(), operationId: Type.String(), connectionId: Type.String(), args: Loosely,
  }));

}
