/**
 * AF bridge for Pi. Loaded with `pi -e packages/pi-extension/src/index.ts`.
 *
 * Every model-visible capability is an AF tool. All actions go through the AF
 * internal HTTP API with a short-lived execution credential, so policy,
 * approvals and audit records are produced by the server, never by the model.
 * Pi native dialogs are used to carry question/approval cards, bound to the
 * AF requestId through a machine marker in the dialog title.
 */
import http from 'node:http';
import { Type } from 'typebox';

const INTERNAL_URL = process.env.AF_INTERNAL_URL ?? 'http://127.0.0.1:8788/internal';
let TOKEN = process.env.AF_EXECUTION_TOKEN ?? '';
const ALLOWED = (process.env.AF_ALLOWED_TOOLS ?? '')
  .split(',')
  .map((s) => s.trim())
  .filter(Boolean);

interface PiLike {
  registerTool(def: Record<string, unknown>): void;
  on(event: string, handler: (event: any, ctx: any) => unknown): void;
}

interface InternalResponse {
  ok?: boolean;
  result?: any;
  code?: string;
  message?: string;
  details?: unknown;
}

function postJson(path: string, body: unknown, timeoutMs = 30 * 60 * 1000): Promise<InternalResponse> {
  const url = new URL(`${INTERNAL_URL}${path}`);
  const payload = Buffer.from(JSON.stringify(body ?? {}), 'utf8');
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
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
      },
      (res) => {
        const chunks: Buffer[] = [];
        res.on('data', (c) => chunks.push(Buffer.from(c)));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let parsed: InternalResponse;
          try {
            parsed = text ? JSON.parse(text) : {};
          } catch {
            reject(new Error(`AF returned non-JSON response (${res.statusCode}): ${text.slice(0, 300)}`));
            return;
          }
          if ((res.statusCode ?? 500) >= 400 || parsed.ok === false) {
            const err = new Error(`AF ${parsed.code ?? res.statusCode}: ${parsed.message ?? 'request failed'}`);
            (err as any).code = parsed.code;
            (err as any).details = parsed.details;
            reject(err);
            return;
          }
          resolve(parsed);
        });
      },
    );
    req.on('timeout', () => req.destroy(new Error('AF request timed out')));
    req.on('error', reject);
    req.write(payload);
    req.end();
  });
}

function toolResult(value: unknown, summary?: string) {
  const text = typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  return {
    content: [{ type: 'text' as const, text: summary ? `${summary}\n\n${text}` : text }],
    details: { value },
  };
}

function requireTool(name: string): string {
  if (ALLOWED.length > 0 && !ALLOWED.includes(name)) {
    throw new Error(`AF tool ${name} is not enabled for this execution`);
  }
  return name;
}

async function invokeTool(toolName: string, toolCallId: string, args: unknown): Promise<any> {
  const name = requireTool(toolName);
  const response = await postJson(`/tools/${name}`, {
    toolCallId,
    commandId: `${toolCallId}:${Date.now()}`,
    args: args ?? {},
  });
  return response.result;
}

const Empty = Type.Object({});

export default function afExtension(pi: PiLike) {
  // Refresh independently of model turns, including while a human dialog waits.
  let renewalStopped = false;
  let renewalTimer: ReturnType<typeof setTimeout> | undefined;
  const renew = async () => {
    let delay = 30_000;
    try {
      const response = await postJson('/credentials/renew', {}, 15_000);
      TOKEN = response.result.token;
      delay = Math.max(1000, response.result.ttlSeconds * 1000 / 3);
    } catch { /* A temporary server outage must not end the model turn. */ }
    if (renewalStopped) return;
    renewalTimer = setTimeout(() => void renew(), delay);
    renewalTimer.unref();
  };
  void renew();
  pi.on('session_shutdown', () => { renewalStopped = true; if (renewalTimer) clearTimeout(renewalTimer); });

  const define = (name: string, description: string, parameters: any, execute: (toolCallId: string, params: any, ctx: any) => Promise<any>) => {
    pi.registerTool({
      name,
      label: name,
      description,
      parameters,
      async execute(toolCallId: string, params: any, _signal: unknown, _onUpdate: unknown, ctx: any) {
        return execute(toolCallId, params ?? {}, ctx);
      },
    });
  };

  define(
    'af_plan',
    '提交任务图（DAG）。仅主 Agent 可用；节点包含 nodeId、title、assignee、deps。',
    Type.Object({
      nodes: Type.Array(
        Type.Object({
          nodeId: Type.String(),
          title: Type.String(),
          assignee: Type.String(),
          deps: Type.Optional(Type.Array(Type.String())),
        }),
      ),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_plan', toolCallId, params), '任务图已提交'),
  );

  define(
    'af_plan_update',
    '更新当前计划节点状态（仅主 Agent）。运行中的节点由验收流程完成。',
    Type.Object({
      updates: Type.Array(
        Type.Object({
          nodeId: Type.String(),
          status: Type.Union([
            Type.Literal('READY'),
            Type.Literal('DONE'),
            Type.Literal('FAILED'),
            Type.Literal('CANCELLED'),
            Type.Literal('STALE'),
          ]),
          note: Type.Optional(Type.String()),
        }),
      ),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_plan_update', toolCallId, params), '计划已更新'),
  );

  define(
    'af_delegate',
    '委派子 Agent。立即返回 executionId，不等待子任务完成。仅主 Agent 可用。',
    Type.Object({
      role: Type.String(),
      nodeId: Type.String(),
      goal: Type.String(),
      materials: Type.Optional(Type.Array(Type.String())),
      acceptance: Type.Optional(Type.Array(Type.String())),
      expectedOutput: Type.Optional(Type.String()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_delegate', toolCallId, params), '已提交委派'),
  );

  define(
    'af_update_assignment',
    '给运行中的子执行补充目标或要求；会提升 requirementVersion 并定向投递。仅主 Agent 可用。',
    Type.Object({
      executionId: Type.String(),
      goal: Type.Optional(Type.String()),
      note: Type.Optional(Type.String()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_update_assignment', toolCallId, params), '要求已更新'),
  );

  define(
    'af_recover_execution',
    '处理失败/未知/停止的子执行：重新委派、由主 Agent 接管或跳过该部分。仅主 Agent 可用。',
    Type.Object({
      executionId: Type.String(),
      decision: Type.Union([Type.Literal('redelegate'), Type.Literal('takeover'), Type.Literal('skip')]),
      note: Type.Optional(Type.String()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_recover_execution', toolCallId, params), '恢复动作已执行'),
  );

  define('af_context_read', '读取本执行可见的已确认事实、材料、已验收结果与 finding。', Empty, async (toolCallId) =>
    toolResult(await invokeTool('af_context_read', toolCallId, {})),
  );

  define(
    'af_context_commit',
    '提交已确认的共享事实（仅主 Agent）。baseContextVersion 用于并发冲突检测。',
    Type.Object({
      key: Type.String(),
      value: Type.String(),
      sourceRefs: Type.Optional(Type.Array(Type.String())),
      baseContextVersion: Type.Optional(Type.Number()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_context_commit', toolCallId, params), '共享事实已提交'),
  );

  define(
    'af_progress',
    '上报进度。直接展示给用户，不触发主 Agent 推理。',
    Type.Object({
      label: Type.String(),
      percent: Type.Optional(Type.Number()),
      detail: Type.Optional(Type.String()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_progress', toolCallId, params), '进度已上报'),
  );

  define(
    'af_ask_user',
    '向用户提问并阻塞等待答复。options 非空时展示为选项；factKey 会把答复写成共享事实。',
    Type.Object({
      question: Type.String(),
      options: Type.Optional(Type.Array(Type.String())),
      allowText: Type.Optional(Type.Boolean()),
      factKey: Type.Optional(Type.String()),
      title: Type.Optional(Type.String()),
    }),
    async (toolCallId, params, ctx) => {
      const request = await invokeTool('af_ask_user', toolCallId, params);
      const title = `[af:${request.requestId}] ${request.title}`;
      let answer: string | undefined;
      if (request.method === 'select') {
        answer = await ctx.ui.select(title, request.options ?? []);
      } else {
        answer = await ctx.ui.input(title, request.body);
      }
      if (!answer) throw new Error('用户未回答，问题卡仍在等待或被取消');
      await postJson(`/dialogs/${request.requestId}/ack`, { toolCallId });
      return toolResult({ requestId: request.requestId, answer }, '用户已答复');
    },
  );

  define(
    'af_submit_result',
    '提交结构化结果并等待主 Agent 验收。通过后被释放；返工则继续执行。',
    Type.Object({
      summary: Type.String(),
      findings: Type.Optional(
        Type.Array(
          Type.Object({
            key: Type.String(),
            title: Type.String(),
            statement: Type.String(),
            evidenceRefs: Type.Array(Type.String()),
            confidence: Type.Optional(Type.String()),
          }),
        ),
      ),
      artifactRefs: Type.Optional(Type.Array(Type.String())),
      evidenceRefs: Type.Optional(Type.Array(Type.String())),
      unresolved: Type.Optional(Type.Array(Type.String())),
      requirementVersion: Type.Optional(Type.Number()),
    }),
    async (toolCallId, params) => {
      const result = await invokeTool('af_submit_result', toolCallId, params);
      const summary =
        result.status === 'SUBMITTED'
          ? '结果已持久化并提交，等待主 Agent 验收；AF 会释放本次执行，主 Agent 的验收不会阻塞你继续推理'
          : result.decision === 'accept'
            ? '结果已通过验收'
            : `主 Agent 要求返工：${result.feedback ?? ''}`;
      return { ...toolResult(result, summary), terminate: true };
    },
  );

  define(
    'af_review_result',
    '验收子结果：accept 接受并释放执行，rework 要求返工。仅主 Agent 可用。',
    Type.Object({
      resultId: Type.Optional(Type.String()),
      executionId: Type.Optional(Type.String()),
      decision: Type.Union([Type.Literal('accept'), Type.Literal('rework')]),
      feedback: Type.Optional(Type.String()),
      allowPreviousRequirement: Type.Optional(Type.Boolean()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_review_result', toolCallId, params), '验收已记录'),
  );

  define(
    'af_web_search',
    '公网检索。返回标题、URL、摘要；检索结果本身不是证据，必须用 af_web_fetch 获取原文并引用 evidenceId。',
    Type.Object({
      query: Type.String(),
      limit: Type.Optional(Type.Number()),
      page: Type.Optional(Type.Number()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_web_search', toolCallId, params)),
  );

  define(
    'af_web_fetch',
    '抓取公网网页/PDF，复用一天内的缓存。用 offset/nextOffset 翻页，focus 定位关键词，refresh=true 强制更新；返回 sourceArtifactVersionId 可交给 af_material_read 继续读。',
    Type.Object({
      url: Type.String(),
      focus: Type.Optional(Type.Array(Type.String())),
      maxChars: Type.Optional(Type.Number()),
      offset: Type.Optional(Type.Number()),
      refresh: Type.Optional(Type.Boolean()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_web_fetch', toolCallId, params)),
  );

  define('af_material_list', '列出本任务材料版本。', Empty, async (toolCallId) =>
    toolResult(await invokeTool('af_material_list', toolCallId, {})),
  );

  define(
    'af_material_read',
    '分页读取上传材料或缓存网页/PDF全文。materialVersionId 可使用抓取返回的 sourceArtifactVersionId；用 nextOffset 继续读取。',
    Type.Object({ materialVersionId: Type.String(), offset: Type.Optional(Type.Number()), maxChars: Type.Optional(Type.Number()), focus: Type.Optional(Type.Array(Type.String())) }),
    async (toolCallId, params) => toolResult(await invokeTool('af_material_read', toolCallId, params)),
  );

  define(
    'af_table_parse',
    '解析 CSV 表格，返回表头、行与单元格 evidenceId。',
    Type.Object({ materialVersionId: Type.String() }),
    async (toolCallId, params) => toolResult(await invokeTool('af_table_parse', toolCallId, params)),
  );

  define(
    'af_finding_commit',
    '记录带来源的结论（仅主 Agent）。结论需引用 evidenceId。',
    Type.Object({
      key: Type.String(),
      title: Type.String(),
      statement: Type.String(),
      evidenceRefs: Type.Array(Type.String()),
      confidence: Type.Optional(Type.String()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_finding_commit', toolCallId, params), '结论已记录'),
  );

  define(
    'af_report_render',
    '按场景模板渲染不可变报告版本。章节必须匹配模板 key；非待确认章节需引用 finding。',
    Type.Object({
      title: Type.String(),
      sections: Type.Array(
        Type.Object({
          key: Type.String(),
          title: Type.String(),
          body: Type.String(),
          findingIds: Type.Array(Type.String()),
          status: Type.Optional(Type.Union([Type.Literal('confirmed'), Type.Literal('pending')])),
        }),
      ),
      note: Type.Optional(Type.String()),
      allowUnreviewedResults: Type.Optional(Type.Boolean()),
    }),
    async (toolCallId, params) => toolResult(await invokeTool('af_report_render', toolCallId, params), '报告版本已生成'),
  );

  define(
    'af_archive_report',
    '申请归档报告版本。创建审批卡等待用户确认；确认后由 AF 再校验并执行一次归档。',
    Type.Object({ reportVersionId: Type.String(), note: Type.Optional(Type.String()) }),
    async (toolCallId, params, ctx) => {
      const request = await invokeTool('af_archive_report', toolCallId, params);
      const ok = await ctx.ui.confirm(`[af:${request.requestId}] ${request.title}`, request.body);
      if (ok === undefined) throw new Error('审批卡未完成，归档未执行');
      await postJson(`/dialogs/${request.requestId}/ack`, { toolCallId });
      if (!ok) return toolResult({ state: 'REJECTED' }, '用户拒绝归档，初稿保留');
      const commit = await postJson('/tools/af_archive_report/commit', {
        actionId: request.actionId,
        requestId: request.requestId,
        toolCallId: `${toolCallId}:commit`,
      });
      return toolResult(commit.result, '归档结果');
    },
  );

  /**
   * Governance hook: anything that is not an AF tool is blocked. Pi is launched
   * without built-in tools, but this also catches stale or injected tool calls.
   */
  pi.on('tool_call', async (event: any) => {
    const name = String(event?.toolName ?? '');
    if (name.startsWith('af_')) return;
    return { block: true, reason: `AF only permits registered af_* tools (blocked: ${name})` };
  });
}
