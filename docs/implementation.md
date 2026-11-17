# AF 首版实现说明

> 依据：[PRD v1.7](./af-prd.md) / [技术方案 v1.1](./af-technical-design.md)。
> 本文记录实际落地方式、验收对照、与设计的差异及后续工作。

## 1. 交付概览

首版是一个可运行的单进程 AF 服务，支持两种 Pi 运行时：

- **real（默认）**：真实 `pi --mode rpc` + 真实模型 + AF 扩展。Agent 的规划、工具调用、
  提问、验收、报告写作由模型真实产生；AF 只负责边界、上下文、审批、审计和生命周期。
- **simulated**：Rust 内置的确定性执行引擎（`rust/src/simulation.rs`），**仅用于自动化测试/CI/离线演示**，
  不能作为 Agent 逻辑的验收证据。

- **AF Core**：`rust/`，Rust + axum + rusqlite + 本地文件卷。
- **Pi 接入**：`rust/pi-extension`（真实 Pi 工具桥）+ Rust 确定性引擎（测试替身）。
- **工作页**：`apps/workbench`（React + Vite），构建产物由 AF 直接托管。
- **主场景**：`scenarios/bank-credit-research`，单人信贷研究：真实公网检索 + 4 个专业子 Agent
  + 主编汇总/验收/修订；`scenarios/bank-credit` 是旧审批链路，保留作治理回归。
- **公网研究**：`af.web_search` / `af.web_fetch`，由 AF 代理访问公开网页/公告/年报（HTML/PDF），
  默认走 DeepSeek Search API（`POST /v1/tools/search`），无 key 或失败时回退
  Sogou → 360 → Bing；带 SSRF 防护、响应限制、检索/抓取预算和不可变 `web_source` 证据。
- **部署**：`deploy/`，单机 Docker/本地两种运行后端、compose、备份与恢复演练脚本。

关键路径全部经过**真实边界**：用户 HTTP/SSE → AF 事务 → JSONL RPC → Pi 进程 → AF 内部工具
HTTP API → 策略/审批/审计 → 回传原 Pi 对话等待点。录制回放只替换"模型推理"这一层。

## 2. 运行时拓扑

```text
浏览器/办公入口
   │ HTTPS REST + SSE (8901)
   ▼
AF Core（单 Node 进程）
   ├─ 公共 API + 身份/task_access
   ├─ 内部工具 API (8902, 执行凭据)
   ├─ 任务/计划/执行/上下文/人工卡/审计/SQLite 单写队列
   ├─ 持久投递循环（deliveries → 主会话串行 / 子执行定向）
   └─ Pi 驱动
        ├─ 本地进程后端（开发/测试）
        └─ Docker 后端（隔离 worker，同一 LaunchSpec）
             │ stdin/stdout JSONL
             ▼
        Pi（主/子各一个进程）
             └─ AF extension → 内部 HTTP API
```

一个任务一个主逻辑会话；子执行按需启动，验收后释放。用户消息、子结果、异常都通过持久
`deliveries` 进入主会话，空闲时 `prompt`，运行中的相关上下文变更用 `steer`。

## 2.5 信贷研究场景（当前主场景）

### 目标与分工

客户经理提交一个授信标的的材料，主 Agent 先理解需求、确认范围，再把报告拆成专业 part：

| part | 典型执行者 | 专业问题 |
|---|---|---|
| 主体与股权治理 | `company-analyst` | 主体真实性、控制链、关联方、资质 |
| 行业与竞争格局 | `industry-analyst` | 行业规模/增速、份额、竞争、政策、供需 |
| 经营与商业模式 | 主 Agent 或专业 Agent | 产品/客户/产能/扩产/回款 |
| 财务质量与偿债 | `financial-analyst` | 盈利、现金流、杠杆、流动性、债务与表外 |
| 风险、舆情与合规 | `risk-analyst` | 诉讼、处罚、负面新闻、客户/海外/技术风险 |
| 汇总与授信建议 | 主 Agent | 交叉核对、复算、建议、缓释、缺口 |

子 Agent 的可用性来自 `scenario.yaml` 的 roles 与服务端 `policies.roleTools` 的交集；
角色缺失/委派被拒/并行额度耗尽时，主 Agent 兜底完成对应 part，并在报告中说明。

### 公网研究工具

```text
af.web_search({query, limit?, oriQuestion?})  -> engine + 标题/URL/摘要/长摘要/日期/权威度/排序分（线索，不是证据）
af.web_fetch({url, focus?, maxChars?})       -> engine + 正文（Markdown/纯文本）+ evidenceId + URL/行号 + 原文
```

检索/抓取后端（`web.searchProvider` / `web.fetchProvider`，环境变量
`AF_WEB_SEARCH_PROVIDER` / `AF_WEB_FETCH_PROVIDER`）：

| 值 | 行为 |
| --- | --- |
| `auto`（默认） | 已登记 DeepSeek provider 时用 DeepSeek，否则/失败时用本地实现 |
| `deepseek` | 只用 DeepSeek API；`scrapeFallback: true` 时才回退 |
| `scrape` | 检索用 Sogou → 360 → Bing；抓取用 AF 自带的 charset-aware HTTP 抓取 |

**凭据复用**：DeepSeek Search/Fetch 与模型调用是同一个账号，因此 key 不从新配置项读取，
而是从 AF 已登记的 provider 解析（优先任务模型 profile 对应的 provider，其次任意
`deepseek` provider 的 `apiKey`/`baseUrl`），即 Pi 子进程 `models.json` 里的那把 key。
`web.deepseekApiKey` / `DEEPSEEK_API_KEY` 仅在需要单独账号或计费时才覆盖。

- DeepSeek `POST /v1/tools/search`（Bearer 鉴权，按成功请求计费，无结果不计费）：
  返回 `rerank_score`（0–3）、`summary`（600–800 字长摘要）、`site_name`、`date`、
  `authority`（0–4），并支持 `site:`/`lang:`/`after:`/`before:` 等搜索语法；
  `oriQuestion` 缺省时用任务 `goal` 作为原始问题提示重排；
- DeepSeek `POST /v1/tools/fetch` 返回服务端抽取的 Markdown，可绕开部分站点的反爬/JS 壳；
  408/429/5xx 自动重试一次；403/404 与超时不计费，直接回退本地抓取；
- PDF 不走 DeepSeek Fetch（它只返回 HTML 正文），由 AF 本地下载后用 `pdf-extract` 抽文本，
  所以 `.pdf` URL 直接走本地路径；扫描件 OCR 不在首版；
- 检索/抓取结果显式标注 `engine`（`deepseek` / `http` / `sogou` / `360` / `bing`）与
  `degraded`/`fallbacks`，回退时模型知道自己拿到的是降级结果；
- AF 进程代理公网访问，Pi 容器不需要公网；
- SSRF 防护在任何 provider 之前生效（仅 http/https、拒绝私网/loopback/云元数据、逐跳重定向校验）；
- 响应大小、超时、重定向、检索/抓取预算限制；超限返回可解释错误并留痕；
- 网页正文按内容寻址保存为 `web_source` 版本，同一 URL+内容复用以避免重复来源；
- 证据定位 `{type:'web', url, title, startLine, endLine}`，报告附录可直接回到 URL 和原文。

### 人工卡点与失败恢复

状态分层、派生阶段、负责人与超时规则见 [执行生命周期与状态-动作模型](./execution-state-model.md)。

- 场景可以声明 `checkpoints`。任务创建时 AF 生成一张**范围确认卡**；在用户答复前不启动主进程，
  卡片答复写入共享事实，然后才启动主 Agent。这样 human-in-the-loop 是平台原语，不依赖模型主动问。
- 子 Agent 的 `af.ask_user` 卡片仍走原生 Pi 对话桥；卡片显示发起者角色，答复定向回到原执行。
- 子结果提交后**持久化并立即释放子进程**，不再阻塞等待验收，因此不会出现“主 Agent 忙 →
  子执行 review timeout → FAILED”的死锁；主 Agent 忙碌时 AF 通过 steer 直接投递结果，空闲时自动验收。
- 内部状态（停在中途、待验收、失败）只在 UI 被动展示“等待谁 + 已等待多久”，不给用户操作按钮；
  AF 自动唤醒空闲子执行，仍不提交则通知主 Agent。主 Agent 不可用时 AF 自动恢复主执行。
- 返工不复活已释放的进程：创建关联 `predecessorExecutionId` 的新执行，旧结果标记 REWORK。
- 失败/待验收本身不会静默变成成功；报告渲染有未验收结果守卫。
- 主 Agent 通过 `af.recover_execution` 对失败/超时子执行做重新委派、接管或跳过；用户侧保留
  服务端恢复接口 `POST /api/tasks/:id/executions/:execId/recover` 供运维/兼容使用，不在工作台暴露按钮。
- 失败原因来自审计 `execution.failed`（取最早根因），并显示对应的待验收结果，不再只显示
  “execution is FAILED”。

### 研究预算（防止“无限爬取”）

默认 `web.maxSearchesPerExecution=15`、`maxFetchesPerExecution=10`、
`maxSearchesPerTask=60`、`maxFetchesPerTask=50`。提示词同时要求每个 part 控制在
5–6 次检索/6–8 次抓取，证据足够就提交，其余列 unresolved。

### 真实运行结果

`task_9jcr8h5hvhup`（宁德时代，2024 基期）：

- 主 Agent + company/industry/financial/risk 四个子执行；
- 35 次 web 事件（27 条来源记录、3 个唯一公网页面；同源重复抓取复用正文）、30 条 finding、7 章报告；
- 全部子执行验收后释放；报告 v1 可下载，关键数字带 evidenceId；
- 主 Agent 明确标注“年报转载未独立双源核验”“合并现金不等于母公司可偿债现金”等限制；
- 无审批环节，报告直接交客户经理复核。

## 3. 核心实现点

### 3.1 事务、事件与写队列

- 所有领域命令经 `Db.write(taskId, label)` 串行进入 `BEGIN IMMEDIATE` 短事务。
- 同一事务内：校验 → 更新领域表 → 递增 `tasks.event_seq` → 追加 `audit_events` → 插入投递。
- 事务提交后才向 SSE 发布事件并唤醒派发循环。回调内禁止 `await`，避免持有写锁。
- `audit_events` 触发器拒绝 UPDATE/DELETE；历史修正只能追加 correction 事件（首版无此 API）。
- 幂等：用户消息 `clientMessageId`、卡片答复 `answerId`、归档 `idempotencyKey` 都在事务内
  比对 payload hash；相同键不同内容返回 `IDEMPOTENCY_CONFLICT`。

### 3.2 文件与版本

- `blobs/sha256/<前两位>/<digest>`：先写临时文件、fsync、原子 rename；同 digest 不覆盖。
- 材料、报告、归档 manifest 都以不可变版本引用；数据库保存元数据与授权关系。
- 任务目录：`tasks/<taskId>/snapshots`（场景快照 + ContextBrief + system prompt）、
  `materials`、`archive`、`exports`；执行目录：`runs/<executionId>/{input,work,output}`。
- 导入只接受普通文件，拒绝符号链接、路径逃逸与超限；读取时校验 digest。

### 3.3 场景加载与快照

- `scenario.yaml` 通过 Zod 校验；引用路径必须在场景目录内；拒绝符号链接逃逸。
- 场景 digest = 排序后的 `相对路径 + 文件 SHA-256`。任务创建时把整个场景复制到任务目录，
  数据库记录 `scenario_snapshots`；后续改模板/提示词只影响新任务。
- 角色工具 = **服务端 `policies.roleTools` ∩ 场景 role.tools ∩ 本次委派 allowedTools**。
- 服务端强制审批（`policies.approvalRequired`）不能被场景配置取消；场景只能收紧限制。

### 3.4 上下文（任务黑板）

- `context_entries` 按 `(key, version)` 追加，当前版本取 MAX(version)。主 Agent 用
  `baseContextVersion` 做乐观并发；冲突返回 409 和当前版本。
- 用户卡片答复若声明 `factKey`，AF 直接把答复写成已确认事实（来源 = requestId），
  并向其它活跃执行投递 context note；写入黑板不会自动进入模型上下文。
- 每次委派生成不可变 `ContextBrief`（目标、已确认事实、材料版本、已验收结果、验收要求、
  允许工具），保存 JSON + Markdown 与 digest；子执行只能看到委派范围内的材料。
- ContextBrief 与实际注入文本同源；`context_snapshots` 记录版本与 digest。

### 3.5 委派、提交与验收

> 第三阶段更新（2026-11-17）：已验收模块带 `content/frozen` 定稿；`af.deliver` 支持问答、计算、检查、操作回执和仅采用定稿模块的文档交付；非文档任务不再要求发布报告。详见 [结果确认与多形式交付](agent-module-phase-three-delivery.md)。
>
> 第二阶段更新（2026-11-17）：规划时冻结每个节点的范围、依据、输入、依赖和逐项标准；
> 派发、提交、验收共同绑定同一 `standard_digest`。提交必须逐项回应必需标准，验收必须逐项记录
> 结论，退回必须给出标准、位置、问题与预期修改。主 Agent 自做通过 `af.deliver_self` 记录核验，
> 不冒充独立审核。详见 [任务标准与验收机制](agent-module-phase-two-task-acceptance.md)。
> 以下为原有机制说明，仍然适用。

- `af.delegate` 在事务内校验：主角色、当前 plan 节点、依赖完成、并行上限（含等待验收/回收中的
  执行），立即返回 `executionId`，不阻塞主会话。
- 子执行完成后 `af.submit_result`：校验 evidence 归属、artifact 归属、需求版本；
  写入结果与 findings（`SUGGESTED`），执行进入 `SUBMITTED`，通知主会话，**立即释放子进程**，
  结果进入持久待验收队列；主 Agent 空闲时自动验收，忙碌时通过 steer 直接投递。内部状态只在
  UI 被动展示，不升级为用户操作卡；主 Agent 不可用时由 AF 自动恢复并重新投递。
  报告渲染默认拒绝存在未验收结果的任务（除非显式 `allowUnreviewedResults` 并列为缺口）。
- 主 Agent `af_review_result`：
  - accept → 结果 `ACCEPTED`、findings `CONFIRMED`、节点 `DONE`、执行释放；
  - rework → 结果 `REWORK`、执行回到 `ACTIVE`，工具调用带着反馈返回，原 Pi 继续执行。
  - 需求版本变化时默认拒绝；主 Agent 必须显式 `allowPreviousRequirement=true` 才能确认旧版本
    结果仍适用，审计会记录该判断。
- 验收后迁移 `cleanup_state` → `RELEASED`，保留材料、结果、审批与审计。

### 3.6 问题卡与审批卡

```text
AF tool af_ask_user
  → 创建 human_requests(requestId)，执行 runState=WAITING_USER
  → extension ctx.ui.select/input，标题携带 [af:<requestId>]
  → Pi 发出 extension_ui_request
  → AF 驱动校验 marker、executionId、pending 状态，绑定 piDialogId
  → 用户 HTTP 答复：保存 answer（answerId 幂等），再写回原 RPC
  → extension ack_dialog，工具取得答复继续执行
```

- 未登记 marker、跨执行、已过期/已取消的对话直接被拒绝（cancelled）并记录 integrity 事件。
- 审批卡额外绑定 `controlled_actions`：actionHash 覆盖报告版本、digest、requirementVersion、
  executionId、generation；批准只表示"允许尝试一次该动作"。
- 归档 `commit` 阶段再校验：审批状态、approver、actionHash、报告仍是最新版本、stopEpoch、
  执行仍存活；`archives.action_key` 唯一，重复提交返回原归档，不会二次执行。
- 拒绝归档保留初稿与 REPORTING 状态；再次归档必须重新渲染版本并重新审批。

### 3.7 停止与额度

- 停止：短事务置 `STOPPING`、`stop_epoch + 1`、取消待投递与待处理卡片 → 中止/回收 Pi →
  执行与任务置 `STOPPED`。工具 API、模型计量和归档提交都重新检查 stopEpoch。
- 额度：并行子执行数、执行时限、每执行/每任务工具调用数、模型调用数/token 数。
  超限时受控动作被拒绝，并写入 `policy.denied` + `tool.failed` 审计。
- 模型用量：Pi `message_update/message_end` 的 usage 记入 `usage_ledger`；
  不做供应商流式代理，因此没有预扣/金额硬封顶（见"差异"）。

### 3.8 审计、依据与导出

- 每事件含 `recordId/taskId/seq/executionId/actor/type/occurredAt/payload(/payloadRef)`；
  工具参数与结果超限时存 blob，事件只保留摘要与引用。
- finding → evidence → 材料版本 + 定位（行号/单元格/文本块）+ 原文摘要 + digest；
  `GET /api/tasks/:id/findings/:findingId/lineage` 同时返回执行、上下文快照、验收事件与工具调用。
- 报告渲染强制：章节必须匹配模板；非 `pending` 章节必须引用 finding；正文数字必须出现在
  所引 finding 的结论或证据原文中，否则拒绝渲染。
- 导出包：`audit.jsonl`、`findings.json`、`evidence.json`、`artifacts.json`、`archives.json`、
  报告文件、`manifest.json`（文件 SHA-256 / 大小 / 统计 / 场景快照）。创建与下载都需
  `export` 权限并留痕。

### 3.9 重启与恢复

- 启动扫描：把当前进程不持有的 `CREATED/STARTING/ACTIVE/SUBMITTED` 执行标为 `UNKNOWN`，
  主执行相关任务标 `NEEDS_ATTENTION`，未完成卡片置 `STALE`（不复用旧 Pi dialog id）。
- 授权用户 `POST /recover`：新 Execution 复用会话目录、显式关联 predecessor、追加恢复说明与
  最新事实；旧执行历史保留。首版不承诺"恰好一次"地重放中断前的模型输入或动作。
- 历史、报告、证据、审批、归档在重启后均可读取（端到端测试覆盖）。

## 4. API 摘要

公共（8901，cookie 会话 + task_access）：

```text
POST /api/session/login | POST /api/session/logout | GET /api/session
POST /api/tasks                         GET  /api/tasks/:id
POST /api/tasks/:id/materials           POST /api/tasks/:id/samples   (演示/示例材料)
POST /api/tasks/:id/messages            GET  /api/tasks/:id/events    (SSE, Last-Event-ID)
POST /api/tasks/:id/requests/:rid/answer
POST /api/tasks/:id/stop                POST /api/tasks/:id/recover
POST /api/tasks/:id/access
GET  /api/tasks/:id/artifacts/:versionId
GET  /api/tasks/:id/findings/:fid/lineage
GET  /api/tasks/:id/audit               POST /api/tasks/:id/audit-exports
GET  /api/tasks/:id/exports/:exportId[/files/*]
GET  /api/tasks/:id/archives            GET  /api/tasks/:id/context
GET  /api/health                        GET  /api/meta
```

内部（8902，执行凭据 + 存活/角色校验）：

```text
POST /internal/tools/:toolName          (授权 + 执行 + 记录，工具调用幂等)
POST /internal/tools/af_archive_report/commit
POST /internal/dialogs/:requestId/ack
POST /internal/context/:deliveryId/ack
GET  /internal/health
```

AF 工具（Pi 侧工具名把 `.` 换成 `_`）：

```text
af.plan  af.plan_update  af.delegate  af.update_assignment
af.context_read  af.context_commit  af.progress
af.ask_user  af.submit_result  af.review_result  af.deliver_self  af.deliver
af.material_list  af.material_read  af.table_parse
af.web_search  af.web_fetch
af.finding_commit  af.report_render  af.archive_report(旧场景)
```

## 4.5 真实模型验收记录（含旧审批链路）

以下任务使用真实模型（`code-cli/gpt-6-astra`，通过 Pi 的 `~/.pi/agent` 凭据）完成，不是确定性引擎：

| 任务 | 结果 | 证据 |
|---|---|---|
| **`task_9jcr8h5hvhup`** | **当前主场景：主 Agent + 4 个专业子 Agent，真实公网检索（3 个唯一页面/27 条来源记录）、30 条 finding、7 章报告；无审批** | 报告 v1 `artv_fckhrpy8maj0`；web 事件 35；任务详情见 UI |
| `task_oz6jajut8f53` | 旧审批链路：主 Agent 自行完成经营分析、委派 financial 子执行；真实问题卡、验收、报告、归档 | 报告 v1 digest `04c26db42814…`；archive `arc_fj62110mwtmy` |
| `task_1dh2yc81ng91` | 主 Agent 并行委派 financial + business-risk 两个真实子 Agent；用户中途要求同比；财务因 requirementVersion 变化先触发 `VERSION_CONFLICT` 后重提；报告渲染因未溯源数字被 AF 拒绝后模型自行修正；最终由**另一个用户** `user_approver` 审批归档 | 报告 v1 digest `762f3075f949…`；archive `arc_2ycpou9ytp14`；审计 `action.approved` actor = `user:user_approver` |

真实运行的观察：

- 主/子 Agent 是独立 Pi 进程，拥有独立会话目录、执行凭据和工具范围；子执行验收后释放。
- 模型会真实遇到并处理 AF 的治理反馈：`VERSION_CONFLICT`、`af.report_render` 未溯源数字拒绝、
  `af.review_result` 在子结果尚未提交时返回 `NOT_FOUND`。
- 一次完整真实流程约 6–10 分钟、40–50 次模型调用（取决于供应商延迟与模型重试），
  首版额度（200 次模型调用 / 40 次工具调用每执行）足够但不宽裕。
- 真实模型首轮曾把经营分析留给自己；已在场景主提示词中明确本场景要求两个子执行，
  这是**业务配置**约束，不是 AF 核心写死的流程。

## 4.6 交互层验收

- 内容优先布局：左侧任务列表可收起；主区域以「对话 / 执行图 / 依据与交付 / 审计 / 材料」Tab 组织；
  头部只保留任务标题、任务状态和权限，技术标识移入设置。
- 对话卡点内联：范围确认、子 Agent 问题、报告复核卡跟随对话流滚动；已答复卡片按时间归位，
  不再固定占用聊天窗口高度。输入栏固定在底部。
- 新建任务只输入名称；需求描述和材料上传在主对话中完成，左侧只承担任务导航。
- 执行图：分层 DAG，自动缩放；节点显示角色/状态/工具数/结论数；点击查看步骤与失败处理。
  主 Agent 状态收敛为「在线待命 / 正在执行 / 等待确认 / 会话已释放」，进度只在实际运行时显示进度条。
- 依据链：报告章节 → 结论 → 执行者/验收 → 证据 → 处理记录，原地展开。
- 审计：事件中文摘要、执行者显示为角色、关键验收意见/失败原因内联；原始 JSON 折叠。
- 交付归属：artifact/result/finding 都带产出角色；公开来源按 URL 聚合。
- human-in-the-loop：范围确认卡 + 子 Agent 问题卡 + 主 Agent 追问，发起者与答复路径可见。
- 设置：模型 Profile 新增/删除/切换；场景 Agent 新增/删除/编辑（名称、说明、提示词、工具）；
  凭据仍由服务端 Pi/部署环境管理；
  身份不可在页内自行切换；侧栏收起、任务隐藏属于页面/任务操作，不放进设置。
- 模型 Profile 选择记录在任务上，只影响新任务；角色禁用只影响后续委派，主 Agent 会兜底。
- 任务隐藏是软删除：从列表移除，审计、报告、证据保留并可恢复。

### 复核与列表管理

- `af.report_render` 后任务进入 REVIEWING；页面报告复核卡显示复核人（当前用户）、报告版本、
  下载、依据链、确认报告、要求修改。`POST /api/tasks/:id/report/confirm` 将任务置 DELIVERED
  并记录 `report.confirmed`（单人研究流程，无多人审批）。
- 主执行超时/失联只恢复主执行；恢复后若已有报告，任务回到 REVIEWING，不重跑已验收子结果。
- 失败/未提交子执行由主 Agent 通过 `af.review_result` / `af.recover_execution` 做 part 级验收、重新委派、接管或跳过；UI 不再向用户暴露这些内部按钮。
- 任务列表支持按用户隐藏（`hidden_tasks` 表，软删除）；审计与证据保留，可恢复显示。

### 模型上下文与输出预算

AF 取消的是**平台配额**（工具调用次数、模型调用次数、累计 token、执行时限、检索/抓取上限），
不是模型提供方的物理限制。以下两类限制仍然存在，AF 无法取消：

- **context window**：模型单次请求能容纳的输入 + 输出 token 上限；
- **max output tokens**：模型单次响应的最大输出预算。

运行时在发送请求前按 `max(4096, 15% × 输入)` 扣安全余量再压缩输出上限。若 Pi 仍按默认
`reserveTokens=16384` 触发压缩，输入接近窗口时输出会被静默压到几十 token（
`task_2bf5f4d3d017` 的 69-token 事件）。因此 AF 不再依赖手工修改本机
`~/.pi/agent/settings.json`，而是：

1. **派生压缩预留**（`SettingsService::compaction_reserve_tokens`）：
   解 `window - input - max(4096, 0.15×input) ≥ 目标输出`，把结果写入 AF 自己的
   `<dataDir>/pi-agent/settings.json` 的 `compaction.modelOverrides`。`maxTokens=8192`、
   `contextWindow=128000` 时预留 24,844，压缩阈值 103,156，输出预算不再被挤占。
2. **请求观测**（`request_observations`）：扩展在每个请求前记录配置上限、目标预算、实际发送上限、
   输入估算与安全余量；被压缩到可执行下限以下时写入 `execution.request_budget_squeezed`。
3. **请求前守卫**：扩展在 `turn_end` 计算下一请求预算；不足时用 AF 检查点摘要做边界压缩
   （`compaction.boundary_guard`），再继续同一回合。AF 在发送监督提示前也会复检预算，
   不足则先请求运行时压缩（`recovery.compaction_requested`）。
4. **AF 提供压缩摘要**（`session_before_compact`）：摘要由持久化业务状态生成（目标、需求、
   计划、已验收结果、结论与指标、草稿、下一步），不再让模型总结一个已经装满的窗口——那正是
   压缩失败的根因。摘要完整落库后才更新有效检查点。
5. **不伪造配置**：不得虚增 `contextWindow`，也不在没有能力依据时提高 `maxTokens`；
   无法达到目标预算时升级为恢复/重建，并给出具体原因。

### 模型截断与恢复

详见 [模型截断与长任务持续执行](./model-truncation-recovery-design.md)。实现要点：

- **主子统一恢复**：巡检覆盖所有持有未完成工作的执行，子执行不再依赖主执行空闲；
  子执行独立从自己的检查点恢复，主执行不会因等待子执行而进入等待闭环。
- **取消累计截断暂停**：不再按用户请求窗口内累计两次截断暂停。以“连续无进展恢复次数”
  判断空转（新增结论/结果/草稿/计划更新才算进展），有进展即重置；任务费用单独累计。
- **策略升级**：继续执行（限定下一步）→ 压缩上下文后继续 → 从持久化检查点重建会话；
  达到 `maxStalledAttempts` 后写入 `recovery.blocked`，展示原因、尝试过的策略与已保留成果。
- **检查点**（`execution_checkpoints`）：目标、需求版本、计划、子结果、结论（含指标索引）、
  报告草稿、下一步；截断、压缩、重建时保存。失败或截断的摘要不覆盖上一份有效检查点。
- **持久化与幂等**（`recovery_operations`）：恢复动作有持久化状态与尝试次数；服务重启后
  仍在 `RUNNING` 的记录会被收敛为 `IDLE`（进程不会存活），由巡检按检查点续接；
  压缩在途时 AF 不重复发送提示或启动新会话。
- **观测**：`compaction.started/completed/failed`、`recovery.*`、`execution.session_rebuilt`
  均落审计；快照暴露 `budget` 与最近恢复事件，界面显示“正在压缩上下文 / 恢复受阻”和具体原因。

## 5. 验收对照（PRD 第 8 节）

| 验收项 | 实现与验证 |
|---|---|
| 已有 Pi 企业级接入 | 真实 Pi 以 `-ne -e <bundle>` 加载扩展（已验证可启动并 `get_state`）；工具事件经内部 API 入审计；`tool_call` 钩子阻断非 AF 工具；服务端三重工具交集 + 角色校验 |
| 可审计 | 追加式事件、事务内 seq、`policy.denied`/`tool.*`/`request.*`/`action.*` 全链；`rust/e2e/run_all.sh` 覆盖事件类型；导出包含 manifest 与摘要 |
| 可回溯 | finding → evidence → 材料版本/定位/原文/digest；报告附录；lineage API；修订/重试保留历史；归档保存报告版本、批准人与 manifest |
| 透明化 | 工作页执行图/执行实例/进度/卡片/依据链/时间线/额度；SSE 按 seq 续传；关闭页面不停止任务 |
| 可治理 | task_access 越权 403、审批权限、未登记工具拒绝、审批两阶段复核、停止屏障、工具/模型/并行额度（测试覆盖越权、停止、额度、拒批） |
| 云端执行 | AF 与 Pi 均在服务端；工作页只走 HTTP/SSE；重启后历史与产物可读（测试覆盖） |
| 场景加载 | 目录校验 + digest 快照 + 任务固定快照；改模板/提示词只影响新任务；服务端不可被场景取消审批 |
| Pi 通信链路 | JSONL 分帧（StringDecoder、LF、超长/非法记录处理）、command id 关联、prompt 接收≠完成、steer/abort、原生对话回传、stderr 分离 |
| 主 Agent 既规划又执行 | 主 Agent 检查材料、提交任务图、验收子结果、自行补充分析与撰写报告；简单追问不新建执行器 |
| 上下文补齐 | 委派 ContextBrief + 用户确认事实写黑板 + 定向投递 + 新执行读取已确认事实/已验收结果 |
| 并行与持续交互 | 两个子执行后台运行；主会话可继续处理用户追问与补充要求 |
| 答复定向返回 | requestId 绑定执行与 piDialogId；答复写回原 RPC；重复答复幂等（测试） |
| 人工审批 | 未批准不归档；拒绝保留初稿；批准只归档一次（测试覆盖） |
| 进度展示 | `af.progress` 只更新状态并发事件，不唤醒主模型 |
| 结果验收与释放 | submit 阻塞 → review accept/rework → 容器/进程释放，结果与依据保留 |
| 报告交付与追问 | 模板 5 章节、关键数字带 finding/证据、缺失材料单列、可下载；交付后仍可依据追问（测试） |

## 6. 与设计方案的差异 / 简化

1. **模型出口**：未实现供应商流式代理与调用前预算预留；当前从 Pi usage 事件计量并限制调用数/
   token 数，金额硬上限不可保证。设计 11.3 的代理是后续工作。
2. **容器契约测试**：Docker 后端按设计实现了只读根、用户、资源限制、挂载与网络隔离，
   并有 compose 配置；CI 只跑本地进程后端。上线前必须在目标宿主机做容器契约与回收演练。
3. **执行身份**：使用 HMAC 签名、绑定 task/execution/generation/role 的短期 token，
   每次调用重新校验执行存活、状态与 stopEpoch；未做密钥轮换/KMS。
4. **PDF/OCR**：网页抓取支持 PDF 文本层（pdf-parse）；扫描件 OCR 未纳入首版，
   上传材料的 PDF 解析仍建议先转文本/CSV。
5. **审批人策略**：首版由项目配置授予 creator 审批权限，未强制"创建者不可自批"；
   `requireCreatorApprover` 配置项已保留，便于后续切换为双人复核。
6. **单人研究优先**：当前主场景不含多人审批/归档；旧审批链路保留在 `scenarios/bank-credit`
   作为治理回归，不作为业务主流程。
7. **公网检索质量**：Bing HTML 与公开页面可能被反爬/改版，失败时任务保留缺口而不是伪造来源；
   证据链保证引用可定位，不自动验证语义正确性，仍需客户经理复核。
8. **保留期清理**：只提供配置与离线流程说明，未提供在线清理接口；触发器保护优先。
7. **恢复**：不保证中断前模型输入的"恰好一次"重放；恢复到新 Execution，旧记录保留。

## 7. 扩展方式

- **换业务场景**：复制 `scenarios/bank-credit-research`，修改角色提示词、知识、模板与工具声明；
  服务端只需在 `policies.roleTools` 注册工具。AF 核心不感知行业字段。
- **加业务工具**：在 `rust/src/api.rs` 的内部工具 API 增加工具 id 与 handler，在
  `rust/pi-extension/af-extension.ts` 注册工具，并在场景与服务端白名单声明；
  服务端 HTTP 边界自动获得授权、审计、幂等与额度。
- **换模型/供应商**：改 `model.profiles` 与 Pi 启动参数；长期应接入模型出口代理。
- **换运行后端**：实现 `RuntimeBackend`（spawn/stop），保持 `LaunchSpec` 与 JSONL 协议；
  K8s 可按同一接口扩展，不需要改编排与治理层。
- **接真实入口**：关闭 dev login，在 `/api/session/login` 处替换为办公入口票据校验或 OIDC，
  保留 `AuthService` 签发会话与 `task_access` 授权模型。

## 8. 验证命令

```bash
pnpm build                              # pi-extension bundle + workbench dist
cargo build --manifest-path rust/Cargo.toml
cd rust/e2e && ./run_all.sh             # 浏览器 + API/SSE + 联网检索 + 治理 + 持久化
cargo run --manifest-path rust/Cargo.toml --bin af-backup -- backup \
  --data-dir var-rust --out backups/check
cargo run --manifest-path rust/Cargo.toml --bin af-backup -- verify --backup backups/check

# 真实模型（需要 Pi 已配置 provider/model 凭据）
./rust/target/debug/af-server --config deploy/af.config.yaml --data-dir var-rust
```
