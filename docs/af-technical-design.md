# AF 首版详细技术方案 v1.1

> 依据：[产品需求文档 v1.7](./af-prd.md)。
> 状态：实现设计，代码尚未建设；本文中的目录、接口和表结构为首版实施约定。
> 目标：将已有 Pi Agent 的业务能力加载到 AF，在银行信贷场景中提供可审计、可回溯、透明化、可治理的企业级服务。
> 范围：单项目、单 AF 服务进程、云端隔离执行；主/子 Agent 均使用 Pi，不建设多租户和通用工作流平台。

## 1. 设计约束与交付边界

AF 承接客户已有的提示词、skills、知识和工具，提供它们进入企业工作环境所需的执行管理。主 Agent 规划并执行，子 Agent 按需委派；银行报告是首个业务交付物。接通 RPC、生成报告和完成企业级能力必须一起验收。

| 约束 | 技术落点 |
|---|---|
| 可审计 | 用户、AF、Pi 和工具动作统一关联到任务，关键事件持久化，可授权查询和导出 |
| 可回溯 | 材料、配置、上下文和产物有版本，报告结论关联证据与处理记录 |
| 透明化 | 数据库中的执行状态与事件驱动任务图、时间线、卡片和结果展示 |
| 可治理 | 身份、工具权限、审批、停止、调用额度和隔离资源在服务端执行 |
| 持续对话 | 同一任务保留主 Pi 会话；子执行结束不改变用户对话归属 |
| 轻量实现 | 一个服务进程、SQLite、持久化文件目录和容器运行时，不依赖 Redis、消息队列或独立调度服务 |

以下规则作为实现不变量：

1. 主 Agent 决定做什么，AF 决定是否允许以及如何驱动执行，子 Agent 不能直接创建其他执行进程。
2. Agent 的状态和批准声明不构成授权，真实执行状态、审批和策略以 AF 为准。
3. 未验收的子结果不能成为共享的已确认事实；历史记录不能被新结果覆盖。
4. 卡片答复只回到原执行的原等待点，结束执行的审批不能复用于新执行。
5. 工具许可和审批在动作执行前校验；关键留痕不可用时，不放行新的受控动作。
6. 可安全重试的内部命令至少投递一次，业务动作通过数据库状态和幂等键防重；Pi 原生输入不确定是否接收时先核对，不盲目重发。
7. 子进程、工作容器和临时凭据释放后，证据、会话、审批与审计历史仍保留。

## 2. 总体架构与技术选型

### 2.1 部署拓扑

```mermaid
flowchart TB
    UI[办公入口 / AF 工作页] <-->|HTTPS REST + SSE| API[AF API 与身份校验]
    subgraph AF[AF Core：一个 Node.js 进程]
        API --> CO[任务协调器 / 主会话收件箱]
        API --> HR[问题与审批管理]
        CO --> CT[场景加载 / 上下文组装]
        CO --> PD[Pi 驱动 / 容器管理]
        PD --> EV[事件归一化 / 审计写入]
        HR --> PD
        TI[内部工具 API] --> PG[权限 / 工具代理 / 额度控制]
        PG --> EV
        MG[模型出口] --> PG
    end
    SC[银行场景配置] --> CT
    AF <--> DB[(SQLite 持久化文件)]
    AF <--> FS[持久化材料 / 会话 / 产物]
    PD <-->|容器 attach：Pi JSONL RPC| MA[主 Pi 容器]
    PD <-->|容器 attach：Pi JSONL RPC| SA[临时子 Pi 容器 × 2]
    MA & SA -->|执行身份 + 内部 HTTP| TI
    MA & SA -->|受限模型连接| MG
    MG --> MP[客户选定的模型服务]
```

首版部署在专用 Linux 云端虚拟机或银行内网服务器。AF 管理同机 Docker 容器，所有 Pi 的标准输入输出连接均由 AF 持有。用户电脑只访问入口。已有 K8s 可承载同等容器，但首版先实现 Docker 路径，不同时维护两种运行后端。

### 2.2 技术选择

| 部分 | 首版选择 | 说明 |
|---|---|---|
| AF 服务 | Rust、axum、rusqlite、serde | HTTP、SSE、内部工具 API 与后台派发循环同进程运行 |
| 数据库 | SQLite、SQL migrations、`better-sqlite3` | AF 单进程持有连接，短事务保存状态、事件、审批和持久消息 |
| 文件 | 服务端持久化文件卷 | 内容摘要寻址、版本不可覆盖；数据库保存元数据和授权关系 |
| Pi | 固定版本的 Pi CLI 与 AF extension | 主/子使用同一已测试镜像，通过原生 RPC 接入 |
| 容器 | Docker Engine API | 创建、attach、启动、停止和资源限制；容器内无 Docker socket |
| 工作页 | React + Vite | 对话、材料、执行图、时间线、卡片、依据和下载；可嵌入现有入口 |
| 模型出口 | AF 内置的流式转发与计量模块 | 首版适配客户选定的一种供应商协议和模型配置 |
| 材料工具 | 注册的 PDF 文本、CSV/XLSX 解析与报告渲染工具 | 先支持可解析样例材料，扫描件 OCR 不作为首版前提 |

不为模型推理、任务调度、审批和审计分别拆服务。模块间通过 Rust 函数调用，跨 Pi 进程才使用协议。

### 2.3 三个职责面和代码目录

```text
rust/src/
  api.rs                  # 用户 API、SSE、内部工具 API、身份与任务访问校验
  auth.rs                 # 会话签名、任务授权、执行令牌
  simulation.rs           # 确定性执行引擎（simulated）
  real.rs                 # JSONL RPC 驱动、事件映射、子进程生命周期
  scenario.rs             # 配置校验、快照、角色与资源加载
  snapshot.rs             # 任务快照、黑板与执行状态派生
  materials.rs            # 材料导入、不可覆盖文件、证据定位
  report.rs               # 报告渲染与版本
  settings.rs             # Provider、模型 profile、Agent 配置
  governance/             # 权限、策略、额度、停止、工具与模型代理
  audit.rs                # 事件、证据关系、查询与导出
  db.rs / store.rs        # SQLite schema、blob 库与文件目录
rust/pi-extension/        # AF 工具、执行钩子、原生对话桥接（Pi SDK 要求 TypeScript）
apps/workbench/           # 最小工作页（React + Vite）
scenarios/bank-credit/    # 客户业务资产
deploy/                   # 镜像、服务配置、网络与卷配置
```

资产面保持业务内容可替换；执行接入面首版只有 Pi；编排与治理面掌握任务事实和控制权。这是代码责任划分，不是微服务划分。

## 3. 领域对象、身份与状态

### 3.1 必须区分的对象

| 对象 | 含义与关系 |
|---|---|
| Task | 用户的一项业务工作，拥有主会话、执行图、材料和报告 |
| AgentSession | Pi 的逻辑会话，含 Pi sessionId 与持久化会话文件；一个 Task 有一个主会话和多个子会话 |
| Execution | 一次运行实例，关联容器、角色、会话、权限和时限；重启或重新委派产生新 executionId |
| PlanNode | 工作步骤，执行者可为主 Agent、子 Agent、用户或 AF；不是每个节点都创建容器 |
| Request | 一张问题/审批卡，绑定具体执行及 Pi 对话 id |
| ArtifactVersion / Evidence | 材料与产物版本，以及文件内可定位的证据 |
| AuditEvent | 已发生动作或状态变化的持久记录，拥有稳定 recordId |

所有标识使用服务端生成的 UUID。Pi sessionId、toolCallId 和对话 id 作为外部标识映射，不与 taskId 混用。每条记录带 taskId；属于某次执行的记录再带 executionId，重试记录额外带 predecessorExecutionId。

用户身份来自入口认证；执行身份是 AF 为一个 Execution 签发的受限凭据。内部 API 从凭据推导执行者、任务和角色，拒绝请求体伪造的身份。AF Core、Pi 驱动和工具代理各自记录实际动作来源，不能把所有日志都记成“主 Agent”。

### 3.2 状态模型

任务业务状态：`CREATED → ACTIVE → REVIEWING → DELIVERED`。用户修改报告可使 `REVIEWING / DELIVERED → ACTIVE`，保留已归档版本。停止经过 `STOPPING → STOPPED`；故障进入 `NEEDS_ATTENTION`。交付完成后，主会话仍可回答依据类追问，不自动开启新的报告版本。

执行生命周期：

```mermaid
stateDiagram-v2
    [*] --> CREATED
    CREATED --> STARTING
    STARTING --> ACTIVE
    ACTIVE --> SUBMITTED: 子执行提交结果
    SUBMITTED --> ACTIVE: 要求原执行补充
    SUBMITTED --> ACCEPTED: 验收通过
    CREATED --> STOPPED
    STARTING --> FAILED
    ACTIVE --> FAILED
    ACTIVE --> STOPPED
    SUBMITTED --> STOPPED
    ACTIVE --> UNKNOWN: 失联或结果无法确认
    SUBMITTED --> FAILED
    SUBMITTED --> UNKNOWN
```

`ACTIVE` 内另存 `runState = IDLE / RUNNING / WAITING_USER / WAITING_APPROVAL`；容器清理另存 `cleanupState = PRESENT / RELEASING / RELEASED / ERROR`。这样可以保留“已验收，但回收失败”等事实。主执行在交互期间保持 ACTIVE，回复一轮后只变成 IDLE；子执行才进入提交、验收和释放流程。

计划节点保存 `PENDING / READY / RUNNING / WAITING / DONE / FAILED / CANCELLED / STALE`。只有依赖已完成且当前需求版本有效的节点才能开始。AF 检查 DAG 无环、节点引用有效，禁止改写已完成节点的历史；更新计划创建新 planVersion，未完成部分可替换或取消。

卡片状态分为 `PENDING / ANSWERED / REJECTED / EXPIRED / CANCELLED / STALE`；答复投递状态独立保存。批准不等于动作已完成，受控动作另有 `PENDING / RUNNING / SUCCEEDED / FAILED / UNKNOWN`。

## 4. 行业资产加载与已有 Pi 接入

### 4.1 场景目录与声明

```text
scenarios/bank-credit/
  scenario.yaml
  prompts/main.md
  prompts/financial.md
  prompts/business-risk.md
  skills/financial-review/SKILL.md
  knowledge/credit-guidelines.md
  knowledge/financial-definitions.md
  templates/report.md
```

场景清单示例，字段由 AF 定义：

```yaml
id: bank-credit
version: 1.0.0
runtime: pi
modelProfile: bank-default
roles:
  main:
    prompt: prompts/main.md
    tools: [af.plan, af.delegate, af.update_assignment, af.review_result,
            af.context_read, af.context_commit, af.ask_user,
            af.progress, af.material_read, af.report_render, af.archive_report]
  financial:
    prompt: prompts/financial.md
    skills: [skills/financial-review]
    tools: [af.context_read, af.material_read, af.table_parse,
            af.ask_user, af.progress, af.submit_result]
  business-risk:
    prompt: prompts/business-risk.md
    tools: [af.context_read, af.material_read, af.ask_user,
            af.progress, af.submit_result]
knowledge: [knowledge/credit-guidelines.md, knowledge/financial-definitions.md]
reportTemplate: templates/report.md
approvalRequired: [af.archive_report]
limits:
  maxParallelChildren: 2
  executionTimeoutSeconds: 1800
  requestTimeoutSeconds: 900
```

模型地址、密钥、身份权限、全局工具清单和资源上限在服务端管理配置中，不接受业务文件直接赋权。最终权限取“服务端角色许可 ∩ 场景声明 ∩ 本次委派范围”，任何一层拒绝都不放行。场景只能收紧限制，不能取消服务端强制审批。

### 4.2 加载过程

1. 校验 YAML schema、资源路径、角色与工具是否登记。拒绝路径越界、符号链接逃逸和未批准扩展。
2. 将清单、提示词、skills、知识、模板及工具版本清单复制为只读快照，计算 manifest 摘要；相同 version 对应不同内容时拒绝覆盖发布。
3. 创建 Task 时固定 scenarioSnapshotId、policySnapshotId、模型配置和镜像 digest。后续改配置只影响新任务；紧急撤销权限可即时阻断旧任务，并记录策略变化。
4. 初始化主 Pi：加载主角色和 AF extension，知识以只读文件提供；必要规则注入系统提示，任务事实通过上下文说明注入。
5. 委派子 Pi 时沿用任务快照，加载对应角色和授权材料子集，不能沿用客户机器上的全局自动发现配置。

客户已有 Pi 提示词和 skills 可按上述目录加载；已有自定义工具需要接入 AF 的审计与授权钩子，或者改由工具代理执行。使用固定启动配置，关闭隐式扩展加载，仅加载审核清单中的扩展。具体 CLI 参数以选定 Pi 版本为准，并纳入启动契约测试。

加载完成的标准包括业务可用、关键动作可记录、越权可阻断、审批与停止有效、产物可溯源。首版接管的是云端托管的 Pi 执行，不接管用户电脑上已经运行的任意进程。

## 5. 数据模型与存储事务

### 5.1 主要表

| 表 | 主要字段与约束 |
|---|---|
| `tasks` | id、ownerId、status、scenarioSnapshotId、policySnapshotId、requirementVersion、contextVersion、planVersion、eventSeq、stopEpoch |
| `task_access` | taskId、subjectId、permission；唯一 `(taskId, subjectId, permission)` |
| `agent_sessions` | id、taskId、role、piSessionId、sessionFileRef；每任务最多一个主逻辑会话 |
| `executions` | id、taskId、sessionId、planNodeId、role、status、runState、cleanupState、containerId、generation、contextSnapshotId、deadline、predecessorExecutionId；同主会话最多一个存活执行 |
| `plan_versions / plan_nodes` | taskId、version、节点内容/依赖/执行者、状态；节点实例保留对应执行和需求版本 |
| `scenario_snapshots / policy_snapshots` | id、配置版本、manifestRef、digest、创建时间 |
| `context_entries` | id、taskId、key、version、valueRef、sourceRefs、状态、提交者；已确认事实逐版追加 |
| `context_snapshots` | id、taskId、contextVersion、requirementVersion、briefRef、材料/事实引用、digest |
| `messages` | id、taskId、sessionId、sender、内容引用、clientMessageId、deliveryState；用户幂等键唯一 |
| `deliveries` | id、taskId、executionId、kind、payloadRef、dedupeKey、state、attempts；持久收件箱/待投递消息 |
| `human_requests` | id、taskId、executionId、generation、toolCallId、piDialogId、kind、status、bodyRef、answerRef、approverId、expiresAt、actionHash |
| `tool_calls` | id、executionId、piToolCallId、toolName、argsHash、argsRef、policyVersion、approvalId、state、resultRef；唯一 `(executionId, piToolCallId)` |
| `controlled_actions` | id、taskId、executionId、requestId、actionHash、idempotencyKey、state、resultRef；动作键唯一 |
| `artifacts / artifact_versions` | 逻辑文件 id、taskId、版本、blobDigest、类型、创建执行/recordId、可见范围；已发布版本不可覆盖 |
| `evidence / findings` | 材料版本和定位、抽取记录、结论内容、evidenceRefs、resultRef、确认状态 |
| `execution_results` | id、executionId、version、requirementVersion、产物/结论引用、unresolved、reviewState、reviewRecordId |
| `audit_events` | recordId、taskId、seq、executionId、actor、type、occurredAt、payloadRef、causationId；唯一 `(taskId, seq)` |
| `usage_ledger` | executionId、modelCallId、状态、预留额度、实际 token/费用、结算信息；模型调用键唯一 |
| `archives` | taskId、reportVersionId、approvalId、manifestDigest、createdAt；归档动作键唯一 |

可变业务结构使用 TEXT 列保存 JSON，通过 Zod 与 `CHECK(json_valid(...))` 校验；身份、状态、关联键、版本和时间用独立列并建立索引。首版不为每个行业字段建表。外键和服务层共同校验同任务归属，不能仅检查一个引用 id 是否存在。

### 5.2 原子状态变更与顺序

一次业务命令在同一数据库事务内完成：

```text
校验请求格式与身份 → 进入写队列 → BEGIN IMMEDIATE
→ 核对权限、幂等键、stopEpoch / 版本 / 原状态
→ 更新领域记录 → 增加 task.eventSeq → 追加 audit_event
→ 插入需要的 delivery → 提交事务 → 通知内存派发循环
```

AF 内部统一写队列串行提交短事务，SQLite 以数据库级单写者机制协调写入，不使用行锁。`eventSeq` 在同一写事务中分配，使同一任务的提交顺序与事件顺序一致；普通更新不能直接改写事件表。事务提交之前不向入口发布“已成功”，不向 Pi 发放工具许可。等待模型、容器、文件处理或用户期间不持有数据库事务，事务回调不得跨异步等待。

派发循环读取已提交的 deliveries，使用数据库条件更新认领，成功后记录投递状态。进程内通知只负责降低延迟，定时扫描负责补偿，不另设消息中间件。原生 RPC 的 command id 只关联响应，不具备业务去重能力；不确定是否已接收的输入按第 12 节处理。

### 5.3 文件布局与一致性

```text
/var/lib/af/
  db/af.sqlite                         # AF 独占访问；运行时同目录有 -wal / -shm
  blobs/sha256/<digest>                 # 原材料、已收集产物、配置快照内容
  tasks/<taskId>/snapshots/              # 上下文说明与归档清单的只读视图
  sessions/<sessionId>/                 # Pi 会话文件；不挂载给其他执行
  runs/<executionId>/input/             # 本次允许的只读材料
  runs/<executionId>/work/              # 本次可写草稿
  runs/<executionId>/output/            # 待导入产物
```

文件先写临时路径、计算 SHA-256、落盘后原子改名为不可覆盖 blob，再提交数据库引用。事务失败产生的无引用 blob 由延后清理处理；禁止先发布数据库引用、再异步补写文件。导入只接受工作目录内的普通文件，拒绝路径逃逸、符号链接和超限文件。

归档保存不可变报告版本和关联清单，数据库中的 archives 是归档事实；供下载的目录视图可重建。工作容器只写草稿，没有 blob、数据库和归档目录写权限。备份覆盖数据库、blob 与会话目录，并记录备份对应的时间点。

### 5.4 SQLite 运行约定与容量边界

只有 AF 数据访问模块打开数据库，主/子 Agent 通过内部 API 使用黑板和记录。首版使用一个写连接与统一写队列，需要一致性快照的查询在短读事务中完成；SSE 长连接不持有读事务，查询结果读取后立即结束事务，避免阻碍 WAL 回收。

连接初始化并校验以下配置；foreign_keys、synchronous 和 busy_timeout 对每个连接生效：

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 1000;
```

写事务只包含必要查询、校验和更新。出现 SQLITE_BUSY 时先回滚，以有限次数退避重新提交完整的幂等业务命令；耗尽重试后明确返回可重试错误，不静默丢弃审计或审批记录。同步驱动的 SQL、批量写入和查询均限制规模，避免长时间阻塞 Node.js 事件循环；监控写队列积压、事务耗时、忙错误和 WAL 大小。

逐 token 增量按第 6.3 节仅走 SSE，持久化完整消息、关键状态与审计事件。普通进度合并后保存，受控动作与审批事件不得采样或省略。大文件和模型输入输出正文存文件，数据库只保存元数据及引用。

SQL migrations 在接收请求前单独运行并记录 schemaVersion。数据库访问集中在存储模块，领域层不依赖 SQLite 特有 SQL；未来需要多个 AF 实例共同写入，或经测量确认单写者吞吐成为瓶颈时，再单独设计迁移至 Postgres，首版不同时维护两种数据库实现。

## 6. 通信协议与 API

### 6.1 通信边界

| 通道 | 协议 | 服务端处理 |
|---|---|---|
| 用户 → AF | HTTPS REST，JSON / multipart | 验证用户和任务访问范围，幂等保存命令 |
| AF → 用户 | SSE | 持久事件与回复增量，按用户可见范围过滤 |
| AF ↔ Pi | 非 TTY 的 stdin/stdout JSONL | prompt、steer、abort、事件及原生对话请求/答复 |
| Pi extension → AF | 内部 HTTP JSON，执行凭据 | 业务工具、授权、审计、上下文和受控动作 |
| Pi → 模型 | 通过 AF 模型出口 | 模型许可、调用前预算预留、流式转发与用量结算 |

主 Agent 与子 Agent 没有直连连接。主 Agent 的 `af.delegate` 调 AF 内部 API，AF 启动子 Pi 并通过其 RPC 下发输入；子结果写回 AF，再由 AF 送入主 Pi 原会话。

### 6.2 用户 API

| 方法与路径 | 用途 |
|---|---|
| `POST /api/tasks` | 创建任务，固定场景快照；支持 Idempotency-Key |
| `GET /api/tasks/:id` | 返回任务、图、卡片、产物和一致性游标快照 |
| `POST /api/tasks/:id/materials` | 上传材料并生成不可变材料版本 |
| `POST /api/tasks/:id/messages` | 持久保存普通用户消息，返回 messageId 与已接收状态 |
| `GET /api/tasks/:id/events` | SSE，支持 Last-Event-ID |
| `POST /api/tasks/:id/requests/:requestId/answer` | 在原卡片答复问题或批准/拒绝动作 |
| `POST /api/tasks/:id/stop` | 校验停止权限，设置停止屏障并取消执行 |
| `POST /api/tasks/:id/recover` | 授权恢复或重新委派，显式关联原失效执行 |
| `GET /api/tasks/:id/artifacts/:versionId` | 授权查看或下载指定版本 |
| `GET /api/tasks/:id/findings/:findingId/lineage` | 查询结论的依据链 |
| `GET /api/tasks/:id/audit` | 按类型、执行者和时间分页查询审计 |
| `POST /api/tasks/:id/audit-exports` | 生成带清单的审计导出包，创建与下载都留痕 |

普通消息带 clientMessageId；卡片提交带 answerId。相同幂等键、相同内容返回原结果；相同键、不同内容返回 `409 IDEMPOTENCY_CONFLICT`。越权返回 403；过期或原执行已结束返回 `409 REQUEST_STALE`，不悄悄新建执行。

### 6.3 SSE 与断线重连

持久事件提交后以 `id: <taskSeq>`、`event: <AF事件类型>` 推送。客户端先取一致性快照及其 cursor，再订阅 cursor 之后的事件；服务端采用同一数据库快照读取状态和游标，避免中间遗漏。

回复 token 增量用 `message.delta`，可以合并推送，不为每个 token 写审计事件，也不赋持久事件 id。完整 assistant message 落盘后发送带游标的 `message.completed`。断线后以已保存消息和任务快照恢复，未完成的临时增量可重新渲染；不能承诺逐 token 原样重放。

游标已超出保留范围时返回需重取快照的错误。SSE 订阅、文件下载、审计查询均再次校验访问范围；订阅期间权限撤销则关闭连接。页面关闭只断开展示通道，不停止任务。

### 6.4 内部 API 与工具契约

所有内部命令带 `commandId`，以执行凭据绑定 executionId；重放同命令返回已保存结果。内部 API 使用独立监听地址和执行身份校验，不暴露在用户入口反向代理下，也不开放浏览器 CORS。工具结构由 Zod schema 校验，以下为首版能力：

| AF 工具 / 内部入口 | 权限与行为 |
|---|---|
| `af.plan` | 主角色；提交新 planVersion 和依赖，AF 验证图 |
| `af.delegate` | 主角色；提交 role、nodeId、goal、materialRefs、factRefs、outputSchema、acceptance；立即返回 executionId |
| `af.update_assignment` | 主角色；更新目标/范围，记录需求变化并定向投递 |
| `af.context_read` | 返回本执行可见的当前事实、材料和已验收结果 |
| `af.context_commit` | 主角色；以 baseContextVersion 提交已确认事实变更和依据 |
| `af.progress` | 只更新自身执行进度，不能自行宣称审批通过或任务完成 |
| `af.ask_user` | 创建问题并进入原生 Pi 对话等待，带选项或文本输入 schema |
| `af.submit_result` | 子角色；提交结构化结果和产物引用，进入 SUBMITTED |
| `af.review_result` | 主角色；接受或返工；AF 检查来源、需求版本与审批关联后改变生命周期 |
| `af.material_read / af.table_parse` | 按已授权材料版本读取或解析，返回内容与 evidenceId |
| `af.report_render` | 主角色；按固定模板与结论引用渲染不可变报告版本 |
| `af.archive_report` | 主角色；申请版本绑定审批，通过后调用 AF 执行归档 |

运行时另有非模型可选的控制入口：`authorize_tool`、`complete_tool`、`register_dialog`、`ack_dialog`、`ack_context`。由 extension 的执行钩子调用，负责在动作前后留痕和确认上下文应用；不能依赖模型主动调用这些入口来保证记录完整。

## 7. Pi 驱动与 AF extension

### 7.1 启动与 RPC framing

AF 创建容器时准备只读输入、工作目录、单独会话目录和短期执行凭据。先 attach 标准输入输出、安装读取器，再启动 Pi，避免遗漏早期事件。容器关闭 TTY，保留 stdin；Docker 多路输出先解复用再分别处理 stdout 与 stderr。

Pi 以 `pi --mode rpc` 启动，模型、会话目录、角色提示词和 extension 路径由受控启动配置注入。不能使用 `--no-session` 丢弃需要持久保存的主会话。

stdout 只解析 LF 分隔的完整 JSON 对象，处理 UTF-8 分片、反压与最大记录大小；日志单独处理 stderr。写入完整 JSON 后补 LF，commandId 与 response 关联。错误记录、未知事件、非法 JSON 和容器退出都有明确处理，不能解释为正常完成。

```jsonl
{"id":"cmd_01","type":"prompt","message":"<AF 任务上下文与本轮输入>"}
{"id":"cmd_02","type":"steer","message":"<已保存的范围变更与引用>"}
{"id":"cmd_03","type":"abort"}
```

`prompt` 的成功响应仅表示接受或排队。Pi 的回复/工具/运行事件归一化为 AF 事件；本轮推理结束也不表示子任务已经验收。固定版本的 Pi 必须通过事件、停止、队列和对话契约测试，才能进入镜像。

### 7.2 主会话串行收件箱

每个主逻辑会话只有一个 AF dispatcher。普通用户消息、子结果和需要主 Agent 决策的异常先落 deliveries，再进入同一主会话；主 Pi 空闲时用 prompt 送入。主 Pi 正在运行时普通消息保留在收件箱，明确的中途调整才用 steer，按 Pi 下一支持的处理点生效。

`af.delegate` 在委派提交并登记后立即返回，不等待子结果。主 Pi 可以完成当前回复并进入 IDLE，后台子 Pi 继续执行，用户追问因此无需等待所有子任务完成。

若主 Pi 自己阻塞在问题/审批工具中，普通聊天不能开启第二个推理回合；用户通过原卡片答复，或取消等待后再处理新指令。steer 不保证打断正在执行的工具，也不能撤销已经发生的动作。

### 7.3 工具执行钩子

对所有已加载工具，AF extension 在执行前把 toolCallId、工具名、参数摘要和输入引用送到 `authorize_tool`。AF 检查执行状态、当前策略、额度、参数和审批，持久保存 tool_call 与审计记录后返回许可；失败则拒绝执行。执行后把结果引用和错误写入 `complete_tool`，重复上报同一调用幂等合并。

对于 af.archive_report 这类自己需要发起审批的工具，分为 prepare 和 commit 两个阶段。前置钩子只授权准备动作和创建卡片；真正归档在 commit 阶段重新验证批准与当前策略。不能因尚无审批而阻止创建审批，也不能把准备阶段的许可用于直接执行动作。

涉及外部作用的工具由 AF 代理执行，执行许可不能当成可反复使用的通用令牌。原始工具 args/result 含敏感内容时保存在授权文件中，事件只存引用与脱敏摘要。

Pi 原生运行事件用于展示和交叉检查，钩子和代理提供可靠的业务记录。发现未经登记的工具、未授权的原生调用或采集链断开时，AF 将执行标记异常并停止后续动作。

### 7.4 原生对话与问题卡绑定

AF 工具调用 Pi extension 的 `ctx.ui.input / select / confirm`。在 RPC 模式，它们产生 `extension_ui_request`，等待相同 id 的 `extension_ui_response`。桥接步骤如下：

1. extension 先通过内部 API 注册 human_request，带执行代次、toolCallId、选项或动作引用，获得 requestId。
2. extension 在对话 title 中放入机器标记 `[af:<requestId>]`，其余对用户可读内容由 AF 存储的卡片体提供；不扩展 Pi 原生 JSON 字段。
3. Pi 驱动读取对话请求，校验标记指向本执行、方法与预登记内容相符，保存 piDialogId。未登记对话不转换成可授权审批。
4. 用户在卡片提交，AF 验证身份、卡片状态、执行代次与期限，先持久保存答复和待投递消息，再写回原 RPC。
5. extension 得到答案后通过 ack_dialog 确认已取得答复，工具继续执行。原生 response 本身没有业务完成确认，AF 不把“已写 stdin”当成动作成功。

```jsonl
{"type":"extension_ui_response","id":"<原Pi对话id>","value":"采用审计报告"}
{"type":"extension_ui_response","id":"<原Pi对话id>","confirmed":true}
```

第一个用于 input/select，第二个用于 confirm。AF extension 串行化同一执行的阻塞对话；其他执行的卡片互不阻塞。任意 Pi 原生确认消息都不能替代数据库中针对具体动作的批准。

卡片有效期和原生对话超时使用同一截止时间。超时与用户答复在数据库中用状态条件更新竞争，只有一方成功；过期或取消按原生协议回传 cancelled，清理原工具等待。用户已批准但原执行已失效时保留批准历史，动作不再执行。

## 8. 主/子 Agent 编排与上下文协作

### 8.1 委派、提交和验收

```mermaid
sequenceDiagram
    participant U as 用户
    participant AF as AF Core
    participant M as 主 Pi
    participant C as 子 Pi
    U->>AF: 提交材料和报告要求
    AF->>AF: 固定快照、保存指令与事件
    AF->>M: RPC prompt
    M->>AF: af.plan / af.delegate
    AF->>AF: 验证依赖、权限、并行额度；保存执行与上下文
    AF-->>M: 返回 executionId，不等待子结果
    AF->>C: 启动并 RPC prompt
    C->>AF: 进度 / 问题 / 结果
    AF-->>U: SSE 直接展示进度和卡片
    C->>AF: af.submit_result
    AF->>M: 原主会话接收结果通知
    M->>AF: af.review_result
    AF->>AF: 检查依据与版本；保存验收
    AF->>C: 关闭进程并回收容器
    M->>AF: 渲染报告与申请归档审批
    AF-->>U: 展示报告、依据和审批卡
```

委派使用数据库事务验证 PlanNode 依赖和 maxParallelChildren。排队委派不占用容器，进入 STARTING 才占名额；等待用户、待验收和回收未完成的容器仍占名额，防止通过状态切换绕过上限。

子结果至少包含 summary、findings、artifactRefs、evidenceRefs、unresolved 和 requirementVersion。AF 做结构、引用归属、文件存在、来源完整性与版本校验；主 Agent 做业务覆盖度和合理性检查。自动校验保证引用成立，结论事实正确性仍由材料核验和人工复核共同保证。

验收通过时，结果、验收事件、PlanNode 状态和主会话通知在一个事务中提交，再开始清理。结果未通过可发回原执行补充；原执行已失效则建立关联旧执行的新实例，不修改旧结果来伪装成功。

为防止提交结果后继续产生推理和副作用，af.submit_result 保存结果后在 extension 内等待 review 决定，不立即把工具调用返回给模型。extension 通过带超时、可重连的内部等待接口取得决定；AF 的 RPC 读取器仍持续工作。返工时恢复 ACTIVE，等待工具返回补充要求；接受后模型出口拒绝新推理，AF 结束进程并回收。待验收同样受执行总时限约束，超时明确失败，不能无限占用资源。

### 8.2 任务黑板与上下文说明

黑板是任务下的已确认事实、版本化计划、材料目录和已验收结果，不是所有 Agent 可随意编辑的一份共享聊天记录。

每次委派生成不可变 ContextBrief：

```json
{
  "taskId":"task_01",
  "executionId":"exec_fin_01",
  "scenarioSnapshotId":"scenario_01",
  "requirementVersion":2,
  "contextVersion":5,
  "goal":"核对财务数据并说明偿债能力",
  "confirmedFacts":[{"entryId":"fact_01","version":2,"value":"收入采用审计报告口径","sourceRefs":["request_01"]}],
  "materials":[{"artifactVersionId":"mat_audit_v1","scope":"pages:1-20"}],
  "acceptedResultRefs":[],
  "expectedOutput":"financial-result-v1",
  "acceptance":["关键数字有材料定位","列出冲突与缺失信息"],
  "allowedTools":["af.material_read","af.table_parse","af.ask_user","af.submit_result"]
}
```

保存实际注入的说明文件及摘要，模型获得的文本和引用能被追溯。材料不会仅因存在于任务中就全部下发；按角色、委派引用和已授权范围选择，超出模型窗口时先保留目标、已确认事实与来源目录，材料正文按需读取。

主 Agent 以 baseContextVersion 提交共享口径，AF 在短写事务内读取任务并比较版本。冲突返回当前版本和变更摘要，不能采用最后写入覆盖。子 Agent 只提交建议或自己的结果；用户卡片答复由 AF 直接保存为有来源的确认记录。

### 8.3 执行中变更

普通进度不增加 contextVersion。用户修改交付范围才增加 requirementVersion；已确认事实变化增加 contextVersion，并记录影响的材料或节点。

AF 将相关变更保存为 delivery，原执行空闲用 prompt，运行中按指定策略用 steer，等待卡片的执行通过原对话答复送达。写入数据库不等于模型已经看到，deliveryState 区分 PENDING、SENT、ACCEPTED、APPLIED 和 UNKNOWN：原生命令响应表示 ACCEPTED；extension 在模型输入钩子中通过 ack_context 登记待应用的上下文凭据，模型出口实际收到请求后才关联 modelCallId 并标记 APPLIED。

AF 控制输入带 deliveryId 和快照引用，extension 在输入钩子中核对最终上下文包含的相关片段；压缩上下文后必要时重注入当前简要说明。每执行仅允许一个模型请求在途，模型出口按次序消费上下文凭据，保存受限的模型输入引用供核对。提交结果的版本由 extension 附加，AF 与已保存的应用记录核对，不能采信模型自行填写的“已读最新版本”。问题答复先由 ack_dialog 确认工具取得，再关联其后实际进入的模型调用；只有排队接收、尚未应用的变更不能作为验收依据。

首版由主 Agent 判断哪些节点受范围变化影响；AF 先将尚未完成的结果标为待复核，只有主 Agent 显式确认仍适用或完成补充后，才允许用新版本验收。等待影响判定期间不放行最终归档。普通进度或无关材料更新不应使所有子结果失效。

## 9. 审批与受控动作

### 9.1 动作身份与失效条件

审批绑定 actionType、规范化参数、reportVersionId、内容摘要、requirementVersion、executionId、generation 和有效期，生成 actionHash。审批人来自当前登录身份，不能从 Agent 请求中指定“已批准”。

参数、目标、报告内容、需求版本或发起执行变化后，原批准不再适用。有效权限在执行时重新检查，因此审批后撤权或停止任务仍能阻止动作。问题答复只形成事实，不自动授权其他动作。

### 9.2 银行报告归档流程

1. 主 Pi 调用 af.archive_report，AF 固定待归档报告版本，注册动作与审批请求；extension 进入原生 confirm 等待。
2. 用户通过审批卡查看报告版本、归档目标和具体动作，批准/拒绝写入数据库并留痕。
3. 原 extension 得到答复后请求执行；AF 再检查身份、actionHash、报告版本、当前策略、stopEpoch 和执行是否存活。
4. AF 在同一数据库事务中消费批准、创建唯一 archive、记录动作成功与审计事件。归档只引用已落盘的不可变 blob，不在事务内调用不可靠外部系统。
5. 重复执行相同动作键返回原 archive。拒绝保留草稿，修改报告后新建版本和审批。

同一动作键唯一并发执行，不能以“先查询不存在，再插入”的方式防重。审批状态、动作结果和答复投递分开管理，防止 UI 把已批准错误展示成已归档。

如果将来接外部交易系统，需另行定义该系统的幂等与结果核对；首版不自动扩展本地归档的事务保证。

## 10. 审计、依据链与过程展示

### 10.1 事件结构与采集来源

```json
{
  "recordId":"rec_01",
  "taskId":"task_01",
  "seq":42,
  "executionId":"exec_fin_01",
  "actor":{"type":"agent","id":"exec_fin_01"},
  "type":"tool.completed",
  "occurredAt":"2026-11-04T04:00:00Z",
  "causationId":"rec_tool_started",
  "payload":{"toolCallId":"call_01","resultRef":"artifact_parse_v1","evidenceRefs":["ev_01"]}
}
```

occurredAt 为 AF 接收/提交的服务端时间；Pi 自报时间只作附加信息。commandId、toolCallId 和 requestId 保存在对应事件中供关联。

| 事件类别 | 权威采集点 |
|---|---|
| 用户指令、卡片答复、访问与导出 | AF API 在认证后记录 |
| 计划、事实、委派、验收 | AF 领域事务记录 |
| 模型调用、用量 | AF 模型出口记录 |
| 工具开始、结束、拒绝 | extension 执行钩子与 AF 工具代理记录 |
| 容器启动、退出、失联、回收 | Pi 驱动与容器管理记录 |
| 结论、来源和报告版本 | 结果导入、渲染、验收与归档记录 |

工具返回中的普通日志可截断展示，完整输出存受限附件。模型的回复和必要输入保存为会话与上下文记录；执行事实不依赖模型重新解释日志。

### 10.2 证据与结论关联

```mermaid
flowchart LR
    R[报告版本 / 结论 id] --> F[已验收 finding]
    F --> E[evidence id]
    E --> V[原始材料版本 + 页码 / 单元格]
    F --> X[抽取 / 计算的 tool_call 与 recordId]
    F --> C[执行与上下文快照]
    R --> A[验收 / 审批 / 归档记录]
```

PDF 证据保存页码、文本片段及片段摘要；表格证据保存工作表和单元格范围。计算结果保存输入 evidenceRefs、公式/工具版本与输出引用。结论引用其他结论时保留关系，禁止环状依据。

报告渲染要求关键数字与风险结论带 findingId，导出时生成对应来源附录。没有足够依据的内容标记待确认，不能经格式渲染自动变成已确认结论。修改结论、材料或报告创建新版本，归档始终指向当时已批准的版本。

### 10.3 记录保护与导出

SQLite 不提供数据库账号级的表权限。AF 只暴露追加审计事件的仓储接口，并为 audit_events 设置拒绝普通 UPDATE / DELETE 的触发器；历史修正追加 correction 事件。数据库目录仅 AF 的操作系统用户和授权维护人员可访问，不挂载给 Agent 容器。文件管理员可以修改数据库及触发器，因此首版的审计保护以应用控制和主机权限为信任边界，不宣称能够抵御主机管理员篡改。

保留期清理由独立授权的离线维护流程执行：停止 AF、备份、核对关联保留策略，再通过受控维护迁移临时解除删除保护，记录清理清单并恢复触发器。普通应用接口不能执行该流程。

导出包包含审计 JSONL、任务与配置 manifest、证据索引、产物清单及 SHA-256 校验值；原始敏感材料是否包含取决于导出权限。归档和导出清单固定版本，可核对内容完整性。首版采用应用层追加记录和权限隔离，备份与保留策略由部署配置落实。

### 10.4 页面投影与模型唤醒

Pi 启动、处理数量、工具状态、等待和文件生成事件直接更新页面，不启动主 Agent 推理。卡片直接由 human_requests 展示。只有子结果提交、无法自行解决的异常、范围冲突和普通用户新指令进入主会话收件箱。

技术错误码映射成具体状态，例如“等待财务口径确认”“材料解析失败”“资源额度已用尽”；审计详情保留原错误与引用。显示“完成”需要对应的提交/验收/归档事实，不能根据自然语言中的“已经完成”判断。

结构化进度保存上报来源：工具或运行时确认的步骤与 Agent 自报的估计进度分别展示，不能把估计进度当成验收状态。

## 11. 权限、隔离与资源治理

### 11.1 单项目身份与访问

首版由可信办公入口或服务端登录签发会话，身份不从未认证请求头直接采信。使用 HttpOnly、Secure、SameSite cookie；写请求校验 Origin 与 CSRF token。集成办公入口时由服务端验证签名或交换凭据。

权限以 task_access 显式授予：查看/操作任务、回答问题、批准归档、查看审计、导出、停止与恢复。任务创建者不自动拥有所有管理权限；审批人是否允许为创建者由项目策略配置，首版不强制多级审批。

执行凭据绑定 taskId、executionId、generation、角色和权限摘要，短期有效，可服务端撤销。每次内部调用都检查执行仍存活及 stopEpoch；不能只验证签名就永久放行。主 Agent 自己执行时与子 Agent 使用相同治理入口。

### 11.2 容器与工具边界

容器使用非 root 用户、只读基础文件系统、独立可写 work/output、受限 CPU/内存/PID，无特权能力、无宿主网络、无 Docker socket。只挂载获准材料和该会话目录，不能读取其他执行的 work。AF 容器管理权限仅在专用受信宿主服务中使用。

网络仅放行 AF 内部工具/模型出口和项目明确允许的工具代理，不提供任意外网直连。真正的模型/业务凭据由服务端持有，Pi 只获得有执行范围的代理凭据。服务端不接受客户端任意指定的转发地址、模型密钥或文件绝对路径。

银行首版默认不开通任意 bash 和可执行动态扩展；文件读取、表格处理和报告生成走已登记工具。需要保留客户 shell 工具时，审核后按独立权限开放并记录完整命令；该调用只能访问沙箱资源，涉及外部业务动作仍必须走代理。普通容器日志不等同于对所有系统调用的业务审计。

### 11.3 额度与模型出口

并行子数在任务事务内认领，容器确认释放后归还；宿主级容器总数另设上限，覆盖多个任务及常驻主 Pi。executionDeadline、requestDeadline、工具调用计数和 CPU/内存限制由 AF 与容器运行时执行，提示词只解释规则。

模型出口只接受已登记 executionId 的调用，限制模型、上下文长度和最大输出 token。转发前在 usage_ledger 预留本次最大允许消耗，结尾按供应商 usage 结算；并行请求共享同一任务账本。发生断线或缺失 usage 时保留保守预留并标记待核对，不以零用量释放额度。

费用上界根据固定价格版本、已知模型计量方式及输入/最大输出上限计算。无法可靠计算费用上界的模型配置只启用已实现的调用数/token 上限和消费记录，不对外宣称严格金额封顶；需要金额硬限制的配置必须先通过供应商计量契约测试。额度不足拒绝后续请求，保留已生成结果并提示用户处理。

### 11.4 停止与竞争处理

停止操作在短写事务内增加 stopEpoch 并设置 STOPPING，撤销未使用的动作许可，取消待派发与等待卡片。工具代理、模型出口和归档事务都重新检查当前 epoch；已在事务中成功提交的动作保留真实结果。

AF 对 Pi 发 abort，超出停止宽限期则停止/终止容器。网络代理关闭未结束流，持久保存已知用量和动作状态；确认所有容器清理后标记 STOPPED。不能确认的动作标记 UNKNOWN，不展示为已撤销。

## 12. 超时、故障与恢复

| 情况 | 首版处理 |
|---|---|
| 用户页面断开 | Pi 在服务端继续执行；重连读取快照和事件 |
| 子 Pi 退出或运行超时 | 标记失败，过期原卡片，保存 stderr/结果，回收环境，通知主会话 |
| 等待用户超时 | 将卡片标为 EXPIRED，取消原等待并停止该子执行；后续按新执行重新委派 |
| 结果不合格 | 原执行仍在时返工；已结束则创建关联旧执行的新实例 |
| 数据库或关键审计写入失败 | 内部授权和模型出口拒绝新动作；保留待收集输出，状态可用后进行核对 |
| 模型连接中断 | 记录已知输出与用量，标记本轮失败；不能以重新调用伪装同一成功记录 |
| 动作结果不确定 | 标记 UNKNOWN，暂停依赖节点与归档，人工核实后追加处理记录 |
| 容器回收失败 | 保留清理告警与占用额度，后台重复回收，不删除执行历史 |
| 存储或配置摘要不符 | 拒绝使用该材料/快照并显示完整性异常 |

首版不实现跨服务重启的透明执行续接。AF 启动时扫描自己标记管理的容器，阻断遗留执行凭据，终止未受当前进程控制的执行并核对输出；相关任务标记 NEEDS_ATTENTION，失去确认的执行标记 UNKNOWN，原未完成卡片作废。不会把旧 Pi dialog id 绑定到新进程。

授权恢复时可使用原主 Pi 会话文件建立新的 Execution，追加恢复说明、最新事实与未完成事项，保留逻辑对话归属。新子执行从已确认上下文和材料重新开始。已发送但未确认的 prompt、可能执行过的工具或已批准动作不能盲目自动重发；模型输入不存在跨进程恰好一次保证，恢复界面需呈现待核实项。

计划内关闭先停止接收新任务，尝试结束当前回合并保存状态；达到关闭时限仍未完成的执行按中断处理。主会话在任务交互期常驻，显式结束或服务重启后才释放；下一次访问从持久会话和任务事实恢复，不需要保留旧子进程。

## 13. 云端部署与运维

首版采用一台专用执行主机，运行一个 AF 服务进程和隔离 Pi 容器，SQLite 文件与材料目录放在持久卷，临时执行目录分开。数据库使用本地文件系统或单机挂载的持久化块存储，不放在 NFS 等共享网络文件系统，也不允许多个 AF 实例共同写入。对外只开放入口 HTTPS；内部工具 API、模型出口与容器管理接口仅在受限服务网络可达，SQLite 不开放网络端口。TLS 和 SSE 的反向代理关闭响应缓冲，并设置合适的长连接超时。

项目配置包括认证来源、用户权限、Pi 镜像 digest、场景目录、允许工具/模型、审批规则、时限/额度、保留期及备份路径。镜像不内置模型密钥；服务端密钥由部署环境挂载。材料和模型的网络出口遵循项目内网部署配置。

观测指标至少包括：执行与容器数量、等待/过期卡片、收件箱积压、RPC 解析错误、授权拒绝、审计写入失败、回收失败、工具/模型耗时与用量。告警面向服务运行状态，业务时间线仍从数据库读取。日志统一带 taskId、executionId 和 recordId，默认脱敏。

数据库通过 SQLite Online Backup API 生成一致性快照，不直接复制运行中的 af.sqlite 主文件，也不把 WAL checkpoint 当作备份。备份期间暂停材料清理，随后复制快照所引用的不可变 blob；会话文件在相关 Pi 停止写入后复制，或在维护窗口统一停止写入后备份。备份清单记录时间、数据库快照和文件摘要。

备份与恢复必须做一次实测：在独立目录恢复数据库和配套文件，执行 integrity_check、foreign_key_check，核对报告版本、证据链接、审批历史和导出摘要。持久化记录恢复和运行中的 Agent 自动续接是两个独立能力，首版交付前者。

## 14. 实现顺序与测试验收

### 14.1 开发顺序

| 阶段 | 可交付结果 | 完成条件 |
|---|---|---|
| 1. 企业执行底座 | 数据模型、事务事件、认证/执行身份、文件版本、工具许可与审计 | 未授权调用能拒绝并留痕，关键状态与事件一致 |
| 2. Pi 托管接入 | 固定镜像、RPC 驱动、AF extension、模型出口、独立主会话 | 已有 Pi 配置可加载，工具与模型调用可计量、限制、追溯 |
| 3. 协作与人工介入 | DAG、轻量黑板、两个子执行、卡片与原等待点路由 | 主会话持续交互，结果有验收，卡片不串执行，审批不能绕过 |
| 4. 银行业务交付 | 材料解析、结论与依据、模板报告、审批归档 | 完成企业报告并能追到原材料及处理记录 |
| 5. 故障与交付验收 | 工作页、审计导出、停止/额度、故障核对、部署与备份 | PRD 全部必需项通过，形成可部署版本 |

每阶段都包含对应的审计和治理，不把它们推迟到“业务链路跑完之后再补”。不以固定周数替代完成条件。

### 14.2 必须覆盖的测试

| 类别 | 重点用例 |
|---|---|
| Pi 契约 | JSONL 分片/反压、command 关联、成功接收与推理结束区分、steer/abort、原生对话回传、stderr 分离 |
| 事务与幂等 | 并行委派上限、重复消息/答复/归档、状态与事件回滚、事件提交顺序、版本冲突、写队列与 SQLITE_BUSY 处理 |
| 访问与工具 | 跨任务材料 id、伪造 executionId、撤权、未登记工具、审批绕过、路径/网络越界、主角色同等约束 |
| 审批竞争 | 批准后改报告、批准后停止、卡片过期、进程替换、拒绝、双击、RPC 断开后延迟答复 |
| 上下文 | 财务口径确认传回原子执行，新委派仍收到事实；过期结果不能直接归档；无关进度不使结果失效 |
| 追溯 | 报告结论 → finding → evidence → 原材料/处理记录；修订、重试和容器回收不破坏旧版本 |
| 故障 | 授权后进程退出、结果写入前断线、数据库故障、WAL 崩溃恢复、配套备份恢复、AF 重启、usage 丢失、回收失败、未知动作核对 |
| 额度与停止 | 并行模型预算预留、超时、工具次数、容器资源、停止后禁止新动作 |
| 展示与成本 | 进度直接推送不唤醒主模型，主 Pi 空闲时子执行仍工作，SSE 重连不丢持久状态 |

单元测试验证领域事务、策略与状态迁移；集成测试使用真实 SQLite 文件、文件卷和容器，覆盖连接配置、审计保护触发器与备份恢复；Pi 契约测试以固定 Pi 镜像为准。可用录制的模型/工具响应稳定复现失败竞争，最终再跑客户选定模型和银行样例材料的端到端验收。

### 14.3 PRD 对照

| PRD 要求 | 本文落点 |
|---|---|
| 已有 Pi 加载、行业信息独立 | 第 4、7 节 |
| 主/子 Agent、DAG、持续对话 | 第 3、7、8 节 |
| 云端隔离、终端访问 | 第 2、11、13 节 |
| 问题/审批原路答复 | 第 6、7、9 节 |
| 黑板与上下文补齐 | 第 5、8 节 |
| 可审计、可回溯 | 第 5、10、12 节 |
| 透明化、进度不额外推理 | 第 6、10 节 |
| 可治理、停止与额度 | 第 9、11、12 节 |
| 银行报告交付与企业级验收 | 第 8、9、10、14 节 |

## 15. 实现前固定项与参考

开始编码时固定 Pi 包版本、镜像 digest、Node、SQLite 引擎及 better-sqlite3 版本和供应商模型配置，写入依赖锁文件及部署清单。Pi RPC、extension hooks、原生对话、会话恢复与供应商 usage 的具体行为必须先通过第 14 节契约测试；如选定版本不支持某项能力，应先调整 AF 桥接实现并记录兼容结论，不能静默取消 PRD 能力。

本文依据 PRD 已确定的 Pi JSONL RPC 与原生 extension UI 机制设计，版本相关 API 以固定镜像的契约测试结果为准。实现参考：

- [Pi RPC](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/rpc.md)
- [Pi RPC 扩展交互](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/rpc-extension-ui.md)
- [Pi extensions](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/extensions.md)
- [AF PRD](./af-prd.md)
