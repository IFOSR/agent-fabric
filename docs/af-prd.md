# AF (Agent Fabric) · 产品需求文档 PRD v1.1

> 状态：草案（架构、定位、harness 策略已定；POC 待启动）
> 定位：企业级多 Agent 协同执行引擎（Agent Orchestration Runtime）
> 一句话：**把"一件复杂的事"变成一张可编排、可干预、可审计、可私有化的执行图。**
> 文档范围：产品定位、使用场景、系统架构、核心契约、harness 与资产层策略、多租户演进、交付路线、验收标准、风险
> 非本文范围：交互终端产品形态（IM / Web / 客户端）、模型训练与微调、通用 workflow 编排（n8n/Temporal 类）、harness 协议适配的详细实现

**v1.1 变更摘要**
- 新增 §6.5 Capability Pack（资产层）：客户迁移的主路径是"导资产"而非"接协议"
- 新增 §6.6 harness 全景分类（A1/A2/B/C/D/E，按**协议面**而非品牌）
- 新增 §6.7 5 分钟客户诊断流程（把需求分流到 provider / Pack / adapter / 拒绝）
- 默认 worker runtime 定稿为 **pi only**；codex 降级为"影子实现"（季度回归），不作为编排维度
- 新增 §6.14 嵌套子 agent 边界规则、§6.15 框架纪律 D1–D5
- 沙箱由 P1 升为 **P0 强制项**（默认 pi 无 OS 级沙箱）；新增 pi 工具级审批实现路径
- 目标场景新增"国产/存量 harness 客户迁移"

---

## 0. 已确认的决策记录（ADR 摘要）

| # | 决策 | 结论 | 理由 |
|---|---|---|---|
| 1 | 产品定位 | **B2B2B 的执行内核，不是终端产品** | 现有两类 agent（个人助理类 / 办公 agent 类）都是"面向人、交互式、单次委托"的助手，缺少长任务、多 worker、可审计、可私有化的执行层 |
| 2 | 竞争位置 | 做"办公 agent / 企业 agent 平台的执行底座" | 不与 Muse/Grok bot 抢人格与入口，不与 WorkBuddy/豆包办公/千问办公抢端上交互 |
| 3 | 核心差异点（只保留 5 个） | 执行图 / 确定性上下文 / 人工插入点框架化 / 审计合规 / 私有化 | 多了就散 |
| 4 | 框架与 harness 的关系 | **框架只依赖自研 ARP 契约；harness 通过 adapter 接入** | 框架不得泄漏 harness 差异到调度逻辑 |
| 5 | **AF 的价值重心** | **企业级执行语义（执行图、黑板上下文、人工卡点、审计、沙箱、恢复）> harness 能力差异** | 客户买的是"这件事能否被可靠做完、出事能否查、能否接进他们的系统"，这些 100% 在 AF 侧 |
| 6 | **默认 worker runtime** | **v1 仅 pi**（`pi --mode rpc`） | ① AF 需要的全部企业级控制点在 pi 上都可用（RPC 双向 steer/interrupt、extension 阻塞式审批、MCP 反向通道、可编程事件）；② pi 是唯一"协议自控 + 模型 provider 中立 + 零许可成本"的选项；③ 生态碎片化到 30+ harness 时，"harness 无关 + 资产可移植"比任何单一 harness 的能力更重要 |
| 7 | **默认 ≠ 强制** | 客户可要求保留自有 harness 的行为 → 走 Capability Pack 或 adapter | 框架的价值主张是"客户带着资产与模型来，AF 负责执行与治理" |
| 8 | **多 harness 不是特性，是配置** | v1 路由**同质优先**（一个 Task 一个 harness）；`routingPolicy` 三值：`homogeneous` / `capability-mixed` / `failover` | 混编只在能力缺口 / 供应商中立冗余 / 配额仲裁三种真实情形开启 |
| 9 | **第二 adapter 的三条触发条件** | T1 客户指定 harness；T2 要求 OS 级沙箱（seatbelt/landlock）；T3 pi 不可修复的问题 | 出现任一才开工，且只作为"影子实现"用于回归，不作为编排维度 |
| 10 | **影子实现策略** | 每季度用 codex（app-server 能力最全）跑一次对照回归，验证 ARP 的 harness 无关性 | 不增加运行时复杂度，却持续防止抽象腐化 |
| 11 | **资产层与执行层解耦** | **Capability Pack（模型无关的资产与策略）≠ Harness Adapter（进程相关的协议）** | 客户迁移常态是"换 Pack 不换 adapter"；这是多 harness 时代最重要的解耦 |
| 12 | **Capability Pack 优先级高于 adapter** | P0 就做 Pack + 导入器（覆盖 claude / codex / qwen-code / codebuddy / dsh 五种来源） | 高频需求；且它大幅扩大"默认 pi"的适用范围 |
| 13 | **harness 分类轴 = 协议面，不是品牌** | 六类 A1 / A2 / B / C / D / E；同一品牌可跨类 | 品牌会同时提供 TUI 与 headless 面，按品牌分类必然失真 |
| 14 | 不可接入的硬边界 | **类 D（仅 TUI）不接入**；PTY 抓取是反模式 | 屏幕抓取极脆弱、跨平台差异大、无法结构化消费；且模型内部编排不可审计、不可幂等、不可卡点 |
| 15 | **上下文载体** | **Task 黑板（Blackboard）+ Context Brief** | 多 worker 架构下，worker 的 session 不能当上下文；跨轮跨 worker 事实只走黑板 |
| 16 | 上下文铁律 | 跨轮/跨 worker 只走 L2 黑板；L3 transcript 仅用于同一 worker 续跑 | 见 §4.1 |
| 17 | 权限模型 | 三层：工具白名单 → 沙箱策略 → 动态审批；pi 工具级审批经 **extension 的 `pi.on('tool_call')` 阻塞**实现 | pi 无原生工具审批，但 extension 可阻塞工具执行；codex exec 无人交互 → 只走静态收窄 |
| 18 | **沙箱为 P0 强制项** | 容器隔离（只读根 + cap-drop + no-new-privileges + tmpfs HOME + 默认断网 + 凭据不落盘）不可省 | 默认 pi 无 OS 级沙箱，容器层是唯一隔离边界 |
| 19 | 事件通道 | **stdout 拉取（pull）**，不用 hook 推送 | 零安装、零残留、租户天然隔离；hook 只作可选观测补充 |
| 20 | 反向通道 | **只有 MCP**（Worker Bridge） | worker→宿主的提问/上报/移交必须可阻塞、可审计 |
| 21 | **唯一编排权威** | AF 拥有编排权威（图、租约、黑板、审批、审计、沙箱）；harness 内部不得对 AF 的图做二次分解 | 否则出现两套编排权威，且模型那套会直接架空框架卡点与审计 |
| 22 | 嵌套子 agent | 仅限 attempt 内部战术；不得跨 attempt、不得碰黑板、**审批必须上浮 AF** | 审批下放会让 AF 的审批层被绕过 |
| 23 | 会话延续与交接 | `continuationToken` = harness 原生会话标识；移交传"摘要 + token + 证据路径"，不传 transcript | 长任务与失败是常态 |
| 24 | 结算语义 | `report_done` 是唯一结算入口；进程退出码不作数；超时归 `unsettled` 不计失败 | LLM agent 退出 0 但没做完是常态 |
| 25 | 多租户 | **v1 单租户**，但数据模型第一版即带 `tenant_id`、沙箱/凭据/推理走 Provider 接口 | 保留可扩展性，不提前支付复杂度 |
| 26 | 部署形态 | v1 单机 docker compose；v2 控制面无状态多副本 + 租户泳道 | |
| 27 | 框架纪律 | D1–D5（§6.15）：adapter 之外零 harness 特有代码 | 破了例，第二 harness 成本从 1 周涨到 1 个月 |
| 28 | 语言/栈 | TypeScript (Node 22) + Postgres + Redis + S3/MinIO + MCP TS SDK | pi 是 Node、codex 官方生成 TS bindings、MCP 官方 TS SDK |
| 29 | 入口 | v1 只有 CLI + HTTP API；不做聊天框、不做 IM 接入 | 定位是内核，不是产品 |
| 30 | 证据优先级 | 涉及 harness 能力时**以实测协议为准**，不以印象为准（codex `app-server` 由 `generate-ts` 实测确认） | 本 PRD 已因此修正过两次结论 |

---

## 1. 背景与问题定义

### 1.1 市面上已有的两类 agent

| | **个人助理类**（Meta Muse / X Grok bot） | **办公 agent 类**（腾讯 WorkBuddy / 豆包办公 / 千问办公） |
|---|---|---|
| 交互模型 | 对话为主，高频连续 | 端上/IM 触发，中低频 |
| 任务时长 | 秒级 | 分钟级 |
| agent 数量 | 1 个为主 | 1–3 个，编排轻 |
| 上下文 | 对话历史 + 个人记忆 | 对话历史 + 文档/表格上下文 |
| 载体 | 聊天窗口 | PC 客户端、IM、浏览器 |
| 卖点 | 人格、主动性、跨应用操作、记忆 | 多模态操作文档/表格/浏览器、零门槛、与办公套件捆绑 |
| 部署 | 公有云 SaaS | 公有云 SaaS（少数有企业版） |
| 风险容忍 | 高（用户自己的数据） | 中 |
| 商业形态 | 消费订阅 / 平台流量 | 消费订阅 / 企业席位 |

**共同点：都是"面向人、交互式、单次委托"的数字助手。**

### 1.2 harness 生态现状（必须承认的现实）

IDE/编排类产品的 harness 注册表动辄 30+ 个，实测（orca 的 TUI agent 表）包括：

```
claude, codebuddy(腾讯), openclaude, codex, autohand, ante, opencode, opencode2,
mimo-code, pi, omp, prime-agent, qoder, qoder-cn, gemini, antigravity, aider,
goose, amp, kilo, crush, cline, freebuff, codebuff, cursor, droid, qwen-code(阿里),
hermes, openclaw, copilot, grok, muse(Meta), dsh(DeepSeek Harness), zcode, devin, jcode
```

**"客户已经在用某个 harness"是主流现状，不是边缘情况。** 典型国产 harness（如 DeepSeek Harness / DeepSeek Build、CodeBuddy、Qwen Code、Qoder）已提供 headless 一次性调用、结构化输出、session resume、sandbox 与工具白名单参数 —— 即它们**大多落在类 B（可接入，但无 steer 与运行时审批）**。

因此 AF 的策略必须回答两个问题：**默认用哪个 harness？客户指定别的 harness 能不能快速对接？**

### 1.3 未被覆盖的需求（AF 的存在理由）

需要"执行型 agent"的市场空位：

- 任务粒度是"一件事"而非"一句话"；时长 30 分钟 ~ 数小时，跨天亦可；
- 需要拆成有依赖的子任务，多角色/多工具/多系统并行；
- 需要在执行中插入人工（审批、补充信息、接管）；
- 需要确定性上下文（不能只靠对话历史）；
- 需要留痕、可追责、可回放；
- 需要私有化 / 内网 / 离线 / 数据不出域；
- 需要失败可恢复（中断、续跑、交接），而不是整轮重做。

现有两类产品都不提供这些；而企业（金融、医疗、政务、法务、研发、投研）恰恰只有这类需求。

### 1.4 现状做法会怎么坏

| 现状做法 | 失败模式 |
|---|---|
| 一个大 prompt 让单个 agent 干到底 | 上下文溢出、中途无法纠偏、失败即全废、无法追责 |
| 用 shell 脚本把几个 CLI 串起来 | 无依赖图、无上下文传递（worker B 拿不到 worker A 的结论）、无审批点、无审计 |
| 让 agent 自己循环调用另一个 agent（prompt 约定） | 权威漂移、重复执行、无幂等、无法观测 |
| 上重量级 workflow 引擎（Airflow/Temporal） | 节点是确定性的任务，不是"会思考的 agent"；上下文与干预无处安放 |
| 每家客户自带 harness 直接对接 | 协议面碎片化（A1~D 五类），集成成本不可控 |

---

## 2. 产品定义

### 2.1 定位陈述

> **AF 是企业级多 Agent 协同执行引擎。**
> 它把"一件复杂的事"变成一张可编排、可干预、可审计、可私有化的**执行图**。
> **它不是产品，是产品的内核。**

三句话对外版：

1. **对谁**：企业 IT / 平台团队；要私有化落地 agent 的集成商；要给办公 agent 做内网版的厂商。**不是终端用户。**
2. **替代什么**：替代"用 prompt 串起来的一次性 agent 脚本"，以及"每家厂商各写一套多 agent 编排"。
3. **不替代什么**：不替代办公 agent 的交互入口与文档能力；不替代个人助理的人格与记忆；不替代模型；**也不替代客户已有的提示词、skills 与工具资产**（这些通过 Capability Pack 接入）。

### 2.2 目标用户与角色

| 角色 | 诉求 | AF 提供的 |
|---|---|---|
| 企业平台/IT 团队 | agent 要能上生产：权限、审计、隔离、成本可控 | 沙箱、审批、审计链、配额、凭据代理 |
| Agent 应用开发者 | 要快速搭复杂 agent，不想重写编排 | ARP、adapter、Planner、Worker Bridge、黑板、Capability Pack |
| 已有 harness 存量的客户 | 不愿推翻现有提示词/工具/审计体系 | Pack 导入器（导资产不导协议）；必要时 adapter |
| 合规/安全 | 谁做的、依据什么授权、动过什么 | 全链路事件与授权记录，可回放 |
| 业务负责人 | 任务要有明确交付物和责任人 | `report_done` + artifact + 验收规则 |

### 2.3 非目标（明确不做）

- ❌ 不做终端入口（IM / 桌面客户端 / 聊天框）
- ❌ 不做人格、长期记忆、用户画像
- ❌ 不做通用 workflow 编排（n8n / Airflow / Temporal 的定位）
- ❌ 不做模型训练、微调、模型网关（模型由 harness 自带 provider 接入）
- ❌ 不做文档编辑器 / 表格 / 浏览器操作能力
- ❌ **不做 PTY/屏幕抓取驱动**（明确拒绝类 D harness 的原因）
- ❌ 不做"多 harness 协同编排"作为产品特性（多 harness 只是 adapter 层的可替换实现）
- ❌ v1 不做多租户、SSO、计费、跨区域

### 2.4 成功指标

| 指标 | POC 目标 | v2 目标 |
|---|---|---|
| 上下文有效性 | turn B 的 Context Brief 非空且引用 turn A 的 finding | 上下文相关问题工单 < 5% |
| 人工介入可用性 | worker 能阻塞提问并拿到答复 | 审批往返成功率 ≥ 99% |
| 中途干预 | `steer` 下一轮生效 | 同左 |
| 可恢复性 | 中断后可续跑，产物不丢 | 断点续跑成功率 ≥ 95% |
| 审计完整率 | 每个结论可回指 recordId + evidence | 100% |
| 存量迁移成本 | 客户资产 → Pack ≤ 1 天 | 覆盖 5 种主流 harness 配置来源 |
| 单位任务成本 | 可归集到 task/turn/model | 可归集到租户/部门/项目 |

---

## 3. 目标使用场景

### 3.1 适配判断标准（三条同时满足）

1. 任务时长 ≥ 30 分钟，能拆成有依赖的子任务；
2. 需要多角色 / 多工具 / 多系统参与；
3. 需要留痕、可审计、可插人工、可接管。

### 3.2 场景清单

| 场景 | AF 的执行图 |
|---|---|
| 投研 / 尽调报告 | 并行取数（网页/库/内部系统）→ 交叉校验 → 撰写 → 合规检查 → 人工复核 |
| 代码库大规模迁移 | 按模块切图并行改 → 静态检查 → 回归测试 worker → 失败自动重派 → 合并仲裁 |
| 合规审计与整改 | 扫描取证 → 问题清单 → 整改方案 → 执行 → 复核 → 留痕报告 |
| 招投标 / 申报材料生成 | 素材收集 → 多版本撰写 → 事实与数据交叉核对 → 格式校验 → 终稿 |
| 跨系统运维变更 | 变更编排 + 审批注入 + 逐步执行 + 回滚预案 + 全程审计 |
| 企业流程自动化（替代 RPA） | agent 执行步骤，异常向人提问，产出物结构化归档 |
| **存量 harness 客户迁移** | 导入客户资产为 Capability Pack → 换成 AF 执行与治理 → 原 harness 降级为可选 adapter |

### 3.3 不适配场景（明确排除）

- ❌ 单轮问答、写作润色、翻译 → 直接调模型
- ❌ 高频短交互对话式助理 → 助理类产品赛道
- ❌ 纯数据搬运 ETL → Airflow/DolphinScheduler
- ❌ 需要人盯屏幕逐步看的场景 → IDE/TUI 产品
- ❌ 通用流程编排 → n8n/Temporal
- ❌ **发散型/超短任务**（< 2 分钟）→ 优先交给 harness 原生并行能力，不值得上 AF

---

## 4. 核心概念模型

### 4.1 三层上下文（不可混用）

| 层 | 名称 | 存哪 | 谁读 | 生命周期 |
|---|---|---|---|---|
| **L1** | 对话上下文 | 控制面 Conversation 状态 | Planner（永远可见全部） | 整个 Task |
| **L2** | **工作黑板 Blackboard** | Postgres（tenant 隔离）+ 对象存储引用 | Planner + 所有 worker（只读本 Task） | 整个 Task，跨轮跨 worker |
| **L3** | worker 本地 transcript | worker 自己的 session | 仅它自己 | 该 worker 的 session |

> **铁律：跨轮、跨 worker 的上下文只走 L2；L3 只用于"同一 worker 继续上次"。**

### 4.2 实体

```ts
Task        // 用户交付的"一件事"，跨多轮对话、跨多 worker
 └ Turn     // 一次用户交互；Planner 每次生成一张 DAG
    └ Subtask// DAG 节点，有依赖边、有验收标准、有 requiredCapabilities
       └ Dispatch  // 某 Subtask 的一次权威尝试（lease / idempotency / 快照版本）
          └ Attempt // 一次 worker 执行（= 一个沙箱 + 一个 harness 会话）
             └ WorkerSession // harness 原生 session/thread（continuationToken）
```

关键字段：
- `Dispatch`：`leaseToken`、`idempotencyKey`、`dispatchId`、`blackboardVersion`（读快照版本）、`requiredCapabilities`、`packRef`、`routingPolicy`
- `Attempt`：`harness`、`model`、`sessionId`、`contextRefs`、`degraded`、`startedAt/endedAt`、`terminalReason`

### 4.3 编排权威归属（不可协商）

| 层级 | 拥有什么 | 是否可做 |
|---|---|---|
| **AF** | Task 图、依赖边、租约、黑板写入裁决、审批、审计、沙箱、计量、结算 | ✅ 唯一权威 |
| **harness** | 单个 attempt 内部的执行：把 prompt 变成工具调用回合 | ❌ 不得对 AF 的图做二次分解 |
| **harness 原生子 agent** | attempt 内部战术并行 | ⚠️ 受 §6.14 六条边界约束 |
| **模型** | 决定"这一步该做什么" | ❌ 不拥有编排权威 |

> **一个 Task 只能有一个编排权威。** 若允许 harness 内部再分解任务，则出现两套权威，且模型那套直接控制工具调用，会架空框架的审批与审计。

### 4.4 结算语义（不可协商）

```
attempt 结束 ≠ 任务结束
attempt 结束 → unsettled → { report_done 到达 ? 进入验收 : 超时/失败 }
结算 = 验收(acceptance) 通过 + report_done 存在 + artifact 可读
```

失败终态（五态必须区分，混为一谈会导致统计失真）：
`timeout` / `aborted` / `crashed` / `budget_exhausted` / `harness_unavailable`，以及非失败的 `unsettled`。

---

## 5. 系统架构

### 5.1 三层架构

```
┌──────────────────────────────────────────────────────────────────────┐
│ 控制面 Control Plane                                                  │
│  API Gateway(认证) │ Planner/DAG │ Dispatcher(队列/租约/预算)          │
│  Harness Registry & 能力路由 │ Delivery 邮箱 │ Blackboard(唯一写者)   │
│  ContextCompiler │ Pack Registry │ Usage 计量 │ Event Log │ Audit    │
└───────────────┬──────────────────────────────────────────────────────┘
                │ 派发 (Task, Dispatch, lease, idempotency, budget, packRef)
                ▼
┌──────────────────────────────────────────────────────────────────────┐
│ 执行面 Execution Plane（每 worker 一个隔离沙箱，无共享进程）           │
│  SandboxRunner(SandboxProvider)                                      │
│  ├ Harness Adapter（v1: PiRpcAdapter；降级: CliAdapter）             │
│  ├ Worker Bridge（MCP：ask/report/publish/blackboard_query/handoff）  │
│  └ Artifact Collector（git diff / 产出文件 / 事件快照）               │
└──────────────────────────────────────────────────────────────────────┘

资产面 Asset Plane（与执行面解耦）
  Capability Pack Registry：systemPrompt / skills / tools 白名单 / MCP / 模型 provider / 审批策略 / 沙箱策略
  Importers：claude · codex · qwen-code · codebuddy · dsh
```

### 5.2 三个平面的职责边界（关键设计）

| 平面 | 回答的问题 | 客户能否替换 |
|---|---|---|
| **资产面 Pack** | "用什么知识、什么工具、什么模型、什么策略" | ✅ **最常被替换（客户迁移的主路径）** |
| **协议面 Adapter** | "怎么驱动这个进程" | ⚠️ 少被替换（仅 T1/T2/T3 触发） |
| **编排面 AF Core** | "谁做什么、何时停、怎么审计" | ❌ 不替换（这是 AF 的价值） |

### 5.3 v1 组件清单

| 组件 | 职责 |
|---|---|
| `af-server` | 单进程承载 Planner / Coordinator / Blackboard / ContextCompiler / PackRegistry / SandboxRunner / Adapters / Usage |
| `BlackboardStore` | typed records 存储、版本、supersedes 链、租户隔离 |
| `ContextCompiler` | 生成 Context Brief（抽取器 + 廉价模型），强制上限与裁剪记录 |
| `Coordinator` | 唯一写者：裁决入册、版本推进、冲突处理、迟到推送、结算 |
| `PackRegistry` | Capability Pack 存储、解析、注入到 attempt runtime |
| `SandboxRunner` | `SandboxProvider` 抽象 + Docker 实现 |
| `Adapters` | PiRpcAdapter（v1 唯一正式实现）+ CliAdapter（降级兜底） |
| `AdapterKit` | 启动器 / 声明式事件与控制映射 / 能力探测 / 契约测试生成器 |
| `Worker Bridge` | 跑在容器内的 MCP server，只听 127.0.0.1，token 随 worker 生命周期失效 |

部署：`docker compose up`（server + postgres + minio + sandbox host）。**v1 单租户、单区域、单机可跑。**

---

## 6. 核心契约

### 6.1 ARP（Agent Runtime Protocol）——框架的心脏

框架**只**依赖 ARP；任何 harness 的原生协议都不得泄漏到调度逻辑。

```ts
export interface HarnessCapabilities {
  steerMidRun: boolean;      // 运行中插话
  interrupt: boolean;        // 中止
  dynamicApproval: boolean;  // 运行时审批往返
  workerAsk: boolean;        // worker 反向提问（阻塞）
  resumeSession: boolean;    // 会话续跑
  forkSession: boolean;
  compact: boolean;
  mcpClient: boolean;        // 作为 MCP client 主动调宿主
  structuredEvents: boolean; // 是否有结构化事件流
  structuredOutput: boolean; // 一次性模式是否有结构化最终输出
}

export type WorkerEvent =
  | { t:'session.started';  harness:string; sessionId?:string; model?:string }
  | { t:'turn.started';     turnId:string }
  | { t:'text.delta';       turnId:string; text:string }
  | { t:'reasoning.delta';  turnId:string; text:string }
  | { t:'tool.started';     turnId:string; toolId:string; name:string; args:unknown }
  | { t:'tool.completed';   turnId:string; toolId:string; ok:boolean; result:unknown }
  | { t:'approval.requested'; turnId:string; requestId:string; kind:string; payload:unknown }
  | { t:'approval.resolved';  requestId:string; decision:'allow'|'deny'|'ask_user' }
  | { t:'ask.raised';       turnId:string; question:string }
  | { t:'ask.answered';     question:string; answer:string }
  | { t:'usage';            turnId:string; inputTokens?:number; outputTokens?:number;
                            cacheRead?:number; costUsd?:number }
  | { t:'turn.completed';   turnId:string; stopReason:string }
  | { t:'session.ended';    reason:'completed'|'aborted'|'timeout'|'crashed'
                                  |'budget_exhausted'|'harness_unavailable' }
  | { t:'error';            code:string; message:string; fatal:boolean };

export interface HarnessAdapter {
  readonly name: string;
  probe(): Promise<{ok:boolean; version?:string}>;
  capabilities(): HarnessCapabilities;
  start(ctx: WorkerContext): Promise<WorkerSession>;
}
export interface WorkerSession {
  readonly sessionId: string;
  prompt(text:string, opts?:{images?:string[]}): Promise<void>;
  steer(text:string): Promise<void>;      // capabilities.steerMidRun=false 时 throw
  interrupt(): Promise<void>;
  approve(requestId:string, decision:'allow'|'deny'): Promise<void>;
  on(ev:(e:WorkerEvent)=>void): ()=>void;
  dispose(): Promise<void>;
}
```

### 6.2 Adapter 合同与 v1 实现

| Adapter | 底层 | 生命周期 | 状态 |
|---|---|---|---|
| `PiRpcAdapter` | `pi --mode rpc`（stdio JSONL） | 长驻，session 可续 | **v1 唯一正式实现** |
| `CliAdapter` | 任意 CLI 的 `--json`/`--print` + resume | 一次性 + resume 模拟多轮 | 降级兜底（pi 不可用时） |
| `CodexAppServerAdapter` | `codex app-server --listen stdio://` | 长驻，thread 可 resume/fork/compact | **影子实现**（季度回归），非编排维度 |

**PiRpcAdapter 映射**：`prompt/steer/follow_up/abort/compact/get_state/get_messages` 直通；`extension_ui_request` → `approval.requested` 往返；extension 的 `pi.on('tool_call')` 阻塞 → `approval.requested`（工具级审批路径）。

**降级阶梯（故障策略，不是选择题）**

```
PiRpcAdapter 启动失败 / 健康检查不通过
   → 探测 pi 是否可降级（--mode json）
      → 可用：落到 CliAdapter（能力降级：steer=false、approval=false）
        → 派发记录标 degraded:true，Planner 与用户可见提示"本任务不支持中途干预"
      → 不可用：终态 harness_unavailable（不是"失败"）
```

**路由策略（v1 默认同质）**

```
routingPolicy:
  homogeneous      (v1 默认)  一个 Task 内所有 subtask 同一 harness
  capability-mixed (触发 T1/T2 时) 按 requiredCapabilities 逐 subtask 选 harness
  failover         (触发 T3 时) 主 harness 不可用时切备用
```

**多 harness 混合只在三种真实情形开启**：

| 情形 | 说明 | 举例 |
|---|---|---|
| 能力缺口 | 某 subtask 需要的工具面/沙箱策略单 harness 给不了 | 一步需要 OS 级沙箱 shell，一步需要自定义研究扩展 |
| 供应商中立/冗余 | 内网只有本地推理，需要故障域隔离 | 两个 harness 指向同一内网 vLLM（注意：**同模型 ≠ 换脑子**） |
| 配额/成本仲裁 | 某 provider 限流、涨价、欠费 | 路由器选当前可用的最便宜合格 harness |

### 6.3 Adapter Kit（让"快速对接"成为可能）

> 目标不是"每个 harness 写 200 行"，而是"每个 harness 写一份映射配置 + 一个薄壳"。

| 组件 | 作用 |
|---|---|
| `launcher` | 拉起进程、管理 stdio 双向、心跳、超时、优雅关闭、退出码归一 |
| `event-mapper` | **声明式**把 harness 事件映射为 ARP 事件（harness event name → ARP 事件 + 字段提取表达式） |
| `control-mapper` | 声明式把 ARP 控制操作映射到 harness 命令（ARP `steer` → codex `turn/steer` / pi `steer`） |
| `capability-probe` | 启动时自检能力并上报 `HarnessCapabilities`（不靠人工填表） |
| `contract-test` | 用录制的真实事件流生成 golden transcripts，跑"harness 事件 → ARP 事件"一致性断言 |

### 6.4 契约测试套件

```
fixtures/
  pi/      golden-events.jsonl  golden-commands.jsonl
  cli/     ...
  codex/   ...（影子实现时新增）
```

必须断言的语义：

- harness `tool.start` → ARP 恰好一个 `tool.started`（含 `toolId`、`name`）
- harness `done` → ARP 一个 `turn.completed` + 一个 `session.ended`
- 进程非零退出 → ARP `session.ended{reason:'crashed'}` + `error{fatal:true}`，**不得**误判为 `completed`
- 断流/超时 → `session.ended{reason:'timeout'}`，**不得**计入失败统计
- 审批请求 → 恰好一个 `approval.requested`，且能往返 `approval.resolved`

**这套测试同时是 AF 的回归护栏**：它证明"换 harness 不影响黑板/审批/结算语义"。

### 6.5 Capability Pack（资产层）—— 客户迁移的主路径

> **Pack 与 Adapter 严格分离：Pack 是"喂给 worker 的东西"（模型无关），Adapter 是"怎么驱动进程"（进程相关）。**

```
capability-packs/
  deepseek-default/
    pack.yaml            # model/provider、tools 白名单、mcpServers、审批策略、sandbox、输出格式
    prompts/system.md    # 系统提示词
    skills/              # 技能目录（与 pi/claude/codex 的 skills 目录同构）
    mcp.json             # MCP 服务器配置
  codebuddy-internal/
  qwen-code-standard/
```

```yaml
# pack.yaml（示意）
version: 1
model: { provider: deepseek, id: deepseek-chat, baseUrl: "https://api.deepseek.com/v1" }
systemPrompt: prompts/system.md
skills: [skills/]
tools: { allow: [read, bash, edit, write], deny: [] }
mcpServers: [mcp.json]
approval: { mode: dynamic, escalateTo: coordinator, timeoutSec: 900 }
sandbox: { provider: docker, network: egress-proxy, profile: standard }
output: { format: json, artifactRoot: /workspace/out }
```

**导入器（v1 交付，优先级高于 adapter）**：扫描客户现有 harness 的配置目录 → 生成 Pack。覆盖来源：

| 来源 | 采集内容 |
|---|---|
| `~/.claude` | settings.json、skills/、agents/、hooks、CLAUDE.md |
| `~/.codex` | config.toml、AGENTS.md、skills/、plugins/、hooks.json |
| `~/.qwen`（Qwen Code） | 配置、skills、rules |
| CodeBuddy 配置目录 | 提示词、skills、插件配置 |
| DSH / DSB 导出 | `--system-prompt` / `--rules` / `--agents` / skills / config |

导入后，**AF 侧只替换执行与治理，客户的行为资产保留**。

### 6.6 harness 全景分类（按协议面，不按品牌）

| 类 | 协议面 | 代表 | AF 策略 | 成本 |
|---|---|---|---|---|
| **A1** | 长驻双向 + steer/interrupt + 审批往返 | pi RPC、codex app-server、claude Agent SDK、（DSH 若有交互式协议） | 正式支持 | 3–5 天实现 + 2 天契约测试 |
| **A2** | 长驻，只出事件流（无审批往返） | 部分 IDE 内置 agent server | 支持，控制面降级（无动态审批） | 3 天 |
| **B** | 一次性 headless + 结构化输出 + session resume | **DSH / DSB**（按其 flags 判断）、codex exec、claude -p、qwen-code -p、codebuddy CLI、aider/goose/cline print 模式 | 支持，无 steer（能力显式降级） | 2–3 天 |
| **C** | 一次性但无结构化输出 | 少数纯文本 CLI | 有限支持（只有最终文本，进度/用量全丢）→ 不推荐 | 1 天 |
| **D** | 仅 TUI | dsh-tui、muse、trae、antigravity、amp、droid、cursor-agent、copilot、grok、devin、qoder | **不接入** | — |
| **E** | 仅资产（模型/API/提示词/skills/MCP） | DeepSeek API、Qwen API、Muse、CodeBuddy 模型服务、各家 skills 生态 | **无需 adapter，走 Pack + provider** | 分钟级 |

说明：
- 同一品牌可跨类（claude/codex/dsh 同时有 TUI 与 headless 面），因此分类轴必须是协议面。
- **DSH 的判定基于 orca 的探测逻辑与命令解析（`dsb` 的 headless flags 列表），未取得官方协议文档**；按现有证据归为类 B，正式接入前须向上游索取协议规范，若另有事件流/交互协议则升 A1。**这类不确定性正是 Adapter Kit + 能力探测必须存在的原因** —— 让框架在接入时自探，而不是提前猜。

### 6.7 5 分钟客户诊断流程（可做成售前工具）

```
Q1 你们要的是「DeepSeek 这个模型的能力」，还是「DeepSeek Harness 这个 agent 的行为」
   （提示词、工具、审计、编排）？
     → 只要模型                ⇒ 路线 A：pi + provider（当天可用）
     → 要行为                  ⇒ 走 Q2

Q2 你们沉淀的资产（系统提示词 / skills / MCP 工具 / 规则文件）能否以文件形式导出？
     → 能导出                  ⇒ 路线 B：pi + Capability Pack 导入（1–2 天）
     → 不能/不便               ⇒ 走 Q3

Q3 是否必须由 AF 驱动你们自己的 agent 进程？
     → 必须，且有脚本化接口      ⇒ 路线 C：写 adapter（A1 1 周 / A2·B 3 天 / C 1 天），
       （headless JSON / 事件流 / RPC）      能力降级显式标注
     → 必须，但只有交互 TUI      ⇒ 路线 D：不接入。提供"外部执行器"降级方案
       （AF 下发脚本 → 客户侧执行 → 回传结构化结果），明确不具备 steer 与运行时审批
```

### 6.8 Worker Bridge（worker → 宿主唯一反向通道，MCP）

跑在沙箱内，Streamable HTTP，只绑 127.0.0.1，token 由控制面签发、随 worker 生命周期失效。

| 工具 | 语义 | 阻塞 | 对应 ARP |
|---|---|---|---|
| `ask_coordinator(question, context)` | 向协调者提问并等答复 | 是（长轮询，有超时） | `ask.raised` → `ask.answered` |
| `report_progress(state, summary, next_step)` | 汇报中间状态 | 否 | progress 事件 |
| `publish_finding(claim, evidence[], confidence)` | 提交事实声明 | 否 | 待 Coordinator 裁决入册 |
| `publish_decision(option, rationale, rejected[])` | 提交决策 | 否 | 同上 |
| `blackboard_query(scope)` | 受控读取本 Task 黑板（只读、限本 Task、有配额） | 否 | 拉取式上下文 |
| `handoff(target_role, payload, reason, continuationToken?)` | 移交未完成部分 | 否 | 触发新 Dispatch |
| `report_done(outcome, summary, artifacts[])` | **宣告本次委派完成** | 否 | 结算唯一入口 |

**规则：只有 Coordinator 能写黑板。** worker 提交的是"声明"，由协调者裁决入册 —— 避免两个 worker 互相矛盾的事实同时在册。

### 6.9 Blackboard 数据模型

```ts
export type BlackboardRecord =
  | { kind:'finding';      claim:string; evidence:ArtifactRef[]; confidence:'high'|'medium'|'low';
                        scope:'fact'|'hypothesis' }
  | { kind:'decision';     option:string; rationale:string;
                        rejected:Array<{option:string; why:string}>; supersedes?:string }
  | { kind:'artifact';     ref:ArtifactRef; mime:string; summary:string }
  | { kind:'open_question'; question:string; blocking:boolean; owner?:string; answeredBy?:string }
  | { kind:'plan';         dag:DagSnapshot; openItems:string[] }
  | { kind:'turn_brief';   turnId:string; goal:string; outcome:'succeeded'|'failed'|'partial';
                        summary:string; next:string }
  | { kind:'handoff';      fromWorker:string; toRole:string; summary:string;
                        continuationToken?:string; refs:string[] };
```

**没有原始 transcript 记录。** transcript 留在 worker 侧，仅在取证时按需拉取（`ArtifactRef` 指向）。

### 6.10 Context Brief 编译规则（写进 ADR，实现不得自由发挥）

```
Context Brief（框架生成，机器可校验，worker 不可改写）
──────────────────────────────────────────────────────────────
[TASK]       目标（一句话）+ 验收标准
[STATE]      已确认事实（finding，去重、按 confidence 排序、每条 ≤2 行）
[DECISIONS]  已做决策 + 被否决方案（避免重走弯路）
[OPEN]       未决问题（blocking 的排最前）
[ARTIFACTS]  产出清单（路径 + 一行摘要，不贴全文）
[NEXT]       本 subtask 做什么 + 明确的"不要重做"清单
[REFS]       可用 continuationToken（若可续跑同一 worker）
```

- **Rule 1**：Task 已有历史轮次时，subtask prompt **必须**携带非空 Context Brief；为空 → 派发器 fail-fast，不静默派发。
- **Rule 2**：Brief 只含摘要与指针，不含完整 transcript；细节用 `blackboard_query` 拉取。注入上限默认 **8KB / 20 条记录**，超出按 confidence + 轮次近度裁剪，裁剪项在决策记录里标注。
- **Rule 3**：Brief 由**廉价模型或确定性抽取器**生成（不占主力模型 token），生成物本身入黑板（`kind:'turn_brief'`），可审计。
- **Rule 4**：Brief 中每条事实带 `recordId`，worker 引用结论时可回指 → 审计链闭合。

### 6.11 轮次状态机与边界条件

**默认屏障**：Turn N+1 开始前，Turn N 的所有 worker 必须 settle。

屏障超时（默认 5 分钟，可配）→ 不阻塞用户：
- Turn N+1 以 `degraded=true` 启动，Context Brief 明确标注"某子任务尚未完成，以下结论缺失"；
- 迟到结果到达走**推送路径**，不静默丢弃；
- 对应 `open_question` 保持 blocking，直到真实答案入册。

**迟到结果推送**（不轮询）：

```
迟到 finding 入册 → Coordinator 判定落在某个 running subtask 的 contextRefs 内
   ├─ worker 仍在跑 → 通过其控制通道推送：
   │     pi    → steer("新事实已入册：…（recordId=f9），请据此调整")
   │     codex → turn/steer(同上)
   │     cli   → 只能记入黑板 + 标记该 subtask 需复评（降级，如实标注）
   └─ worker 已结束 → 该 subtask 产物标 stale，由 Coordinator 决定是否重跑
```

**快照过期防护（乐观并发）**：每个 subtask 派发记录固化 `blackboardVersion`。
- 执行前检查：黑板版本已变 → **强制重编译 Brief**，再决定是否重派；
- `contextRefs` 指向的记录被 supersede → 旧引用作废 → 标 `needsReplan` 交回 Planner；
- **绝不静默使用过期上下文。**

**防重复劳动 / 防矛盾**：`decision.rejected` 与已完成 subtask 摘要进入 `NEXT` 段的"不要重做清单"；同一 `claim` 的两条 `finding` 由 Coordinator 裁决（更新 confidence / 标 superseded / 升级为 `open_question` 交 Planner 复判），**冲突不会被静默保留两份**。

### 6.12 会话延续与交接

- `continuationToken` = harness 原生 session/thread id（pi: session id；codex: thread id），落库。
- 恢复：pi 复用同一 `PI_CODING_AGENT_SESSION_DIR` 以 `pi --mode rpc` 续跑；类 B harness 用其 `--resume/--session-id` 语义。
- **移交时传"交接摘要 + continuationToken + 证据路径"，不传整段 transcript。**

### 6.13 权限与审批（三层，不混）

| 层 | 机制 | 覆盖 |
|---|---|---|
| 1 工具白名单 | Pack 的 `tools.allow/deny` → pi `--tools` / codex `--allowedTools` | 静态 |
| 2 沙箱策略 | 容器（只读根、cap-drop、no-new-privileges）+ 网络策略 + 凭据不落盘 | 静态 |
| 3 动态审批 | pi：extension `pi.on('tool_call')` 阻塞 → AF `approval.requested` → 宿主应答<br>codex app-server：`execCommandApproval` / `applyPatchApproval` / `item/permissions/requestApproval`<br>类 B：静态收窄 + `request_capability` 升级到 Coordinator | 运行时 |

**硬规则**：需要人在回路逐条审批的活，派给支持 `dynamicApproval` 的 harness；不需要的，派给类 B。派发时**不允许静默降级审批能力**（除非记录 `degraded:true` 并让用户可见）。

### 6.14 嵌套子 agent 边界（六条，写进 ADR）

| # | 边界 | 原因 |
|---|---|---|
| 1 | 子 agent 生命周期 ≤ 该 attempt | 不得跨越 attempt 边界 |
| 2 | 子 agent **不得访问黑板**（连只读也不行） | 绕过 Coordinator 的唯一写者与裁决 |
| 3 | 子 agent 产出必须由该 worker **汇总后**以 finding/artifact 入黑板 | 保持审计链单一入口 |
| 4 | 子 agent 权限不得超出该 attempt 的沙箱与工具白名单 | 不产生"第二套权限体系" |
| 5 | **子 agent 的审批请求必须上浮到 AF** | 允许子 agent 自行放行 = 审批层被绕过 |
| 6 | 子 agent 事件折叠进父 worker 的事件流，不单独出现在用户可见进度里 | 避免进度噪声与重复计量 |

**subtask 粒度规则**：subtask 的边界对齐"**可独立验收、可独立审计**"，而不是"最小可分工作"。一个 subtask 内部完全可以使用 harness 原生并行能力（发散方案、并行读文件）—— 那是原生能力成本最低、最自然的地方。

### 6.15 框架纪律 D1–D5（必须可验证）

| 纪律 | 要求 | 验证方式 |
|---|---|---|
| **D1 无 harness 分支** | 路由/黑板/审批/审计/沙箱/计量层**不允许**出现 `if (harness === 'pi')` | CI 静态检查：业务层文件禁止出现 harness 字面量 |
| **D2 能力优先于身份** | 所有降级与路由按 `HarnessCapabilities` 判断，不按名字 | 单测：伪造 capabilities 的假 adapter 可跑通全流程 |
| **D3 ARP 纯净** | ARP 事件/控制不含 harness 私有字段；私有信息进 `meta:{harnessSpecific}` | schema 校验 + lint |
| **D4 特性不出 adapter** | pi 的 extension 机制、`pi.on('tool_call')`、session 目录语义**只在 adapter 内**使用 | adapter 目录之外的代码不得 import pi 包 |
| **D5 内部事件统一走 ARP** | 上层不消费 harness 原始事件 | 架构测试：核心包依赖图中不出现 harness 类型 |

> **破例一次（为赶工在 Coordinator 里判 `harness==='codex'`），第二 harness 的接入成本会从 1 周涨到 1 个月。**

---

## 7. 沙箱方案（不自研，且为 P0 强制项）

### 7.1 现成方案清单

| 方案 | 形态 | 隔离什么 | 凭据处理 | 适配度 |
|---|---|---|---|---|
| **Docker（rootless / OrbStack / TKE）** | 容器 | 进程、文件系统、网络 | 需自己处理 | ★★★★★ **v1 默认** |
| **Docker Sandboxes（`sbx`）** | 托管沙箱 | 整个 agent 进程 + 工具 | **凭据留宿主机，proxy 替换** | ★★★★★ 专治"模型 key 不进沙箱" |
| **NVIDIA OpenShell** | 本地/远程 | fs / process / network / **credential / inference 路由** | 策略化 | ★★★★☆ 内网 + 离线推理的现成答案 |
| **codex 自带 sandbox**（seatbelt/landlock） | 进程内 | 命令执行 | — | ★★★★☆ 容器内第二层；也是 T2 触发时的解法 |
| **Gondolin（pi extension）** | micro-VM | 工具执行 | pi 凭据留宿主 | ★★★☆☆ 仅第二层 |
| **E2B / Modal / Daytona / Fly / K8s Sandbox Pod** | 托管 microVM | 强隔离 + 弹性 | 各有机制 | ★★★☆☆ v2 弹性扩容接入 |

### 7.2 v1 定稿（P0，不可省）

> **每 worker 一个 Docker 容器 + 独立 worktree + 只读根文件系统 + tmpfs HOME + 默认断网。**
> 之所以不可省：**默认 harness（pi）没有 OS 级沙箱，容器层是唯一隔离边界。**

```bash
docker run --rm --init \
  --read-only --tmpfs /tmp:rw,noexec,nosuid,size=512m \
  --cap-drop=ALL --security-opt=no-new-privileges \
  --network=none --pids-limit=256 --memory=4g --cpus=2 \
  -v "$WORKTREE:/workspace:rw" \
  -e HOME=/tmp/home -e PI_CODING_AGENT_DIR=/tmp/home/.pi -e CODEX_HOME=/tmp/home/.codex \
  "$IMAGE" pi --mode rpc
```

要点：只挂一个 worktree；`HOME`/`PI_CODING_AGENT_DIR`/`CODEX_HOME` 落在 tmpfs → worker 结束即销毁（**天然消除"安装脚本污染用户 HOME"问题**）；默认断网，需要联网时切 `egress-proxy`；codex 可再叠一层 `--sandbox`。

### 7.3 接口

```ts
export interface SandboxProvider {
  readonly name: string;                       // 'docker' | 'sbx' | 'openshell' | 'e2b'
  create(spec: SandboxSpec): Promise<SandboxHandle>;
}
export interface SandboxSpec {
  image: string;                               // 预置 pi + 工具链
  workspace: { repo:string; worktree:string }; // 只挂这一处，rw
  network: 'none' | 'egress-proxy' | 'allowlist';
  limits: { cpu:number; memoryMb:number; pids:number; timeoutMs:number };
  credentials: { kind:'none'|'host-proxy'|'inject'; refs:string[] };
  env: Record<string,string>;                  // 白名单，默认空
}
```

**AF 自己只写 `DockerSandboxProvider`（200–300 行）。不写 seccomp profile、不写镜像构建器、不自研容器运行时。**

---

## 8. 多租户演进（v1 单租户，留缝）

### 8.1 v1 就要写进去的四条缝

| 缝 | v1 做法 | 未来改造成本 |
|---|---|---|
| 数据模型 | 所有表第一版即带 `tenant_id`（单租户恒为 `'default'`），所有查询走统一 `TenantScope` 抽象层（禁止每个 DAO 手写 where） | 加租户 = 加过滤 + RLS 策略，不重写查询 |
| 沙箱 | `SandboxProvider` + `SandboxProfile` 存 DB（镜像/网络/配额/挂载/凭据引用） | 换 E2B/OpenShell = 加实现 |
| 凭据 | `CredentialProvider` 接口；v1 = 本地文件 + env；worker 只拿引用或短时效 token | 换 KMS/凭据代理 = 换实现 |
| 推理接入 | 模型与 provider 由 Pack 配置（pi `models.json` / codex `model_providers`） | 内网 vLLM 只改 Pack |

**v1 明确不做**：SSO / 租户管理 UI / 计费 / 配额 / 跨区域 / 审计导出面板（只留表与 API）。

### 8.2 v2 多租户隔离面（验收表）

| 隔离面 | 机制 |
|---|---|
| 进程/运行时 | 每 worker 一个容器（gVisor/seatbelt 可选）；**进程池只在租户内复用**，绝不跨租户共享常驻进程 |
| 文件系统 | 每 worker 独立 worktree + 独立临时 HOME；base image 只读 |
| 凭据 | 控制面签发短时效 token；provider key 由凭据代理在请求时注入，不落盘 |
| 网络 | 每租户 egress 策略（白名单/代理/审计），出网流量带 tenant 标签；内网场景整体封网 |
| 配额/成本 | 每租户并发上限 + token/时长/金额预算；耗尽 → `session.ended(budget_exhausted)` |
| 数据/审计 | Postgres 按 tenant_id RLS；事件日志按租户分区 + 留存策略；对象存储租户前缀 + 租户密钥 |
| 上下文隔离 | `blackboard_query` 强制注入 taskId scope，跨 Task/跨 Tenant 直接拒绝并记审计事件 |
| 资产隔离 | Capability Pack 按 tenant + project 归属，跨租户引用需显式授权 |

### 8.3 多租户下的四条禁令

- ❌ 跨租户共享常驻 daemon / 进程池
- ❌ 向共享 HOME 安装任何东西（hook、全局 MCP 配置）
- ❌ 跨租户共享 git 仓库/worktree
- ❌ 原始 stdout 直接给租户用户（先脱敏再投影）

### 8.4 黑板与上下文的租户约束

- 黑板是 Task 级 + Tenant 级隔离；worker 只读本 Task 黑板。
- Context Brief 内容进 prompt 前必须过脱敏，避免敏感字段经上下文扩散。
- artifact 只在 Brief 里出现逻辑引用，不下发可直连签名 URL。

---

## 9. 可靠性、审计、计量、成本

### 9.1 幂等与权威

- `Dispatch` 是权威：`dispatchId` + `leaseToken` + `idempotencyKey`；租约过期可回收。
- `report_done` 恰好一次生效；重复上报不重复结算（按 idempotencyKey 去重）。
- 权威来自派发记录，**不来自终端标题、文件名、可见面板或 transcript**。

### 9.2 harness 健康检查与降级（单 harness 策略的必要补偿）

由于 v1 只用 pi，**没有 harness 层面的冗余**，AF 必须自己扛住 harness 故障：

```
每次 attempt 启动后：探活（RPC 握手 + 首个事件超时）
  ├─ 正常         → 正常执行
  ├─ 启动失败     → 降级 CliAdapter（标 degraded）
  ├─ 运行中崩溃   → session.ended{crashed} → 按策略重派（幂等保证）
  ├─ 心跳丢失     → session.ended{timeout} → unsettled（不计失败）
  └─ pi 完全不可用 → session.ended{harness_unavailable} → 任务显式挂起并告警
```

### 9.3 审计链（每个结论可回指）

```
用户指令 → Planner 计划(plan record) → Dispatch → Attempt
        → WorkerEvent 序列 → publish_finding(声明) → Coordinator 裁决 → Blackboard record
        → report_done + artifacts → 验收结论
```

每个 Blackboard record 带 `producerWorkerId / turnId / recordId / version / supersedes`。

### 9.4 计量

`usage` 事件带 `tenant / task / subtask / dispatch / worker / harness / model / turn` 全维归集 → 可按任务归因到具体 agent 与具体 turn。成本熔断：`budget_exhausted` 是**正常终态**，不是错误。

### 9.5 观测

OpenTelemetry：一次 subtask = 一条 trace，turn 为 span 子节点；事件日志进 Loki/ClickHouse；关键告警：worker 存活但无进展、审批等待超时、预算消耗速率异常、harness 不可用率。

---

## 10. 接口表面（v1）

```
afctl task create --objective "..." --workspace ./repo      # 创建 Task
afctl task plan   <taskId>                                   # 生成 DAG 并派发
afctl task turn   <taskId> --message "先实现第二步"          # 新一轮交互
afctl task status <taskId> [--json]                          # 任务/子任务/黑板摘要
afctl blackboard show <taskId> [--json]                      # 黑板记录
afctl approve <requestId> --allow|--deny                     # 人工审批卡点
afctl mailbox list <taskId>                                  # Delivery 邮箱
afctl usage <taskId>                                         # 用量与成本
afctl audit export <taskId> --out file.jsonl                 # 审计导出

afctl pack import --from claude|codex|qwen-code|codebuddy|dsh --dir <path> --name <pack>
afctl pack list                                               # 能力包清单
afctl harness probe                                           # 能力探测（输出 HarnessCapabilities）
```

HTTP API（内部/上层集成）：`POST /tasks`、`POST /tasks/{id}/turns`、`GET /tasks/{id}`、`GET /tasks/{id}/events`（SSE）、`POST /approvals/{id}`、`POST /blackboard/query`、`GET /packs`。

---

## 11. 交付路线

### P0 · 契约 + 资产层先行（3 周）

ARP（事件/控制/能力）、Adapter 接口、Worker Bridge 七工具、状态模型（Task/Dispatch/Attempt/lease/idempotency/report_done）、Blackboard、ContextCompiler、Coordinator 写入裁决、失败五态分类、continuationToken 打通、**Capability Pack schema + 导入器（claude/codex/qwen-code/codebuddy/dsh 五来源）**、**沙箱强制项（只读根/cap-drop/tmpfs HOME/默认断网）**。

**验收**：
- 假 adapter 跑通"派发 → 事件流 → report_done → 结算"；
- 重复 `report_done` 不重复结算；超时归 `unsettled` 不计失败；
- Task 已有历史轮次时，空 Context Brief 的派发被拒绝；
- 从客户任一现有 harness 配置导入出 Pack，pi 能按该 Pack 运行并保持其提示词/工具行为；
- 沙箱内无凭据落盘，容器销毁后无残留。

### P1 · 打通 pi + 审批 + 工具链（3 周）

PiRpcAdapter（`pi --mode rpc`）、**pi 工具级审批打通（extension `pi.on('tool_call')` 阻塞 → AF `approval.requested`）**、DockerSandboxProvider、镜像预置 pi + 工具链、Artifact Collector、事件归一、**Adapter Kit（launcher/event-mapper/control-mapper/capability-probe）+ 契约测试框架**、**CliAdapter 降级路径**。

**验收**：
- pi 可 steer / interrupt / 动态审批（工具级）/ resume；
- 审批被拒绝时 agent 能自行降级并继续；
- 契约测试套件存在并对 PiRpcAdapter 通过；
- pi 不可用时自动降级 CliAdapter 并标记 degraded。

### P2 · 多 agent 协同（3–4 周）

Delivery 邮箱（ack/重放）、Planner/DAG、能力路由（同质优先）、Context Brief 注入、`blackboard_query`、交接摘要与 handoff、轮次屏障与迟到推送、快照版本校验、嵌套子 agent 边界落地。

**验收**：
- worker 阻塞提问 → 协调者答复 → worker 继续；
- handoff 后接手方拿到摘要 + continuationToken 并能续跑；
- turn B 的 worker 正确引用 turn A 的 finding/decision；
- 重复投递不产生重复副作用。

### P3 · 多租户与运营（4–6 周）

tenant RLS + 存储前缀 + 凭据代理 + egress 策略 + 配额熔断 + 审计导出 + 事件总线驱动控制台 + **季度影子实现回归机制**（codex 对照）。

**验收**：
- 租户 A 配额打满不影响 B；A 的数据不可被 B 查询；
- 可按租户导出完整链路与账单；
- codex 影子实现跑通同一批任务的对照回归。

### 3 周 POC（先于 P0 验证核心假设）

| 天 | 内容 |
|---|---|
| 1–3 | docker compose 起 af-server + postgres + minio；实现 DockerSandboxProvider；镜像预置 pi + 工具链 |
| 4–8 | PiRpcAdapter 跑通一条链路：派发 → 事件流 → report_done → 结算 |
| 9–12 | Capability Pack（最小 schema）+ 从一份真实客户配置导入的验证 |
| 13–17 | 黑板 + ContextCompiler + Context Brief；跑 3 子任务 / 2 轮交互的任务 |
| 18–21 | Worker Bridge + 人工审批卡点（含 pi 工具级审批） |

**POC 三条硬指标**：
1. turn B 的 subtask prompt 中 Context Brief 非空且含 turn A 的 finding/decision 引用；
2. worker 主动 `ask_coordinator` 能阻塞等待并拿到答复；
3. 任一 worker 被 `steer` 后在下一轮生效。

---

## 12. 风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| **两层编排**（worker 内部用原生 subagent 自行扩大任务范围） | 越界产出、审计失真 | §6.14 六条边界；subtask 的 goal/acceptance 注入；越界产出在结算时被拒 |
| **单 harness 单点故障**（v1 只用 pi） | 全部任务受影响 | 健康检查 + CliAdapter 降级 + `harness_unavailable` 明确终态 + 季度影子实现回归 |
| **上游 harness 协议变更 / 无公开文档**（如 DSH 类） | adapter 失效或接错 | adapter 边界 + 能力探测 + 事件录制 + 契约测试兜底；接入前索取官方协议规范 |
| **客户要求完整保留自有 agent 行为** | 集成范围膨胀 | Pack 优先 → adapter 次之 → TUI-only 明确拒绝；能力边界写入合同 |
| **客户资产无法导出**（闭源配置） | 迁移成本高 | 提供 Pack 手工编写 + 走 adapter 路线；售前明确评估 |
| `codex app-server` 标记 experimental | 影子实现可能失效 | bindings 进仓 + 契约测试；影子实现仅用于回归，不进生产路径 |
| `pi --mode rpc` 协议随版本演进 | pi 通道不兼容 | adapter + 契约测试 + `--mode json` 降级路径 |
| Context Brief 抽取质量不稳 | 上下文缺失/失真 | 抽取器确定性优先 + 廉价模型兜底；Brief 可审计可修订；Rule 1 fail-fast |
| Context 膨胀 | token 成本失控 | 注入上限（8KB/20 条）+ `blackboard_query` 按需拉取 + 裁剪记录 |
| 多 worker 重复劳动 / 决策矛盾 | 产出质量与成本 | `decision.rejected` 进"不要重做清单"；Coordinator 裁决 supersede |
| 沙箱逃逸 / 凭据泄漏 | 安全事故 | 只读根 + cap-drop + no-new-privileges + tmpfs HOME + 凭据代理不落盘 + 默认断网 |
| worker 挂死 | 任务卡死 | 心跳 + 超时 + 进程组回收 + 幂等重派；`unsettled` 不计失败 |
| 审批阻塞无人处理 | 任务停摆 | 审批超时默认 deny（fail-safe）+ 显式告警 + 可降级为"该分支失败" |
| 与通用 workflow 引擎定位混淆 | 销售/产品失焦 | 对外坚持"agent 执行图"；DAG 节点是 agent 而非确定性任务 |
| 目标客户要求成品交互界面 | 交付超载 | 明确不做；入口层由客户或合作方完成 |

---

## 13. 待决问题（Open Questions）

1. Planner 用哪个模型？（建议：主模型做规划，便宜模型做 Brief 抽取；模型由 Pack 配置）
2. `report_done` 的验收规则由谁定义？（客户 DSL / 简单 JSON Schema / 复用任务系统 acceptance 字段）
3. Delivery 邮箱是否复用现成消息系统（Redis Streams / NATS / Postgres LISTEN-NOTIFY）？
4. Capability Pack 是否需要标准化为公开格式（便于客户与生态互换）？谁维护 schema 版本？
5. 多租户后配额与计费的粒度：按 token / 按 seat / 按任务包？
6. 导入器的第一版是否需要覆盖"闭源配置"场景（手工 Pack 编辑器）？
7. 是否需要支持"人接管 worker"（人在 worker 沙箱内交互）—— 属 v2 之后的增强。
8. artifact 存储是否需要客户自带 S3 兼容存储？

---

## 附录 A. 术语表

| 术语 | 含义 |
|---|---|
| Task | 用户交付的"一件事"，跨多轮对话、跨多 worker |
| Turn | 一次用户交互；Planner 每次生成一张 DAG |
| Subtask | DAG 节点，有依赖边、验收标准、所需能力 |
| Dispatch | 某 Subtask 的一次权威尝试（lease / idempotency / 快照版本） |
| Attempt | 一次 worker 执行 = 一个沙箱 + 一个 harness 会话 |
| Worker | 被 AF 委派的执行体（由某个 harness 驱动） |
| ARP | Agent Runtime Protocol，框架与 harness 之间的唯一契约 |
| **Capability Pack** | 模型无关的资产与策略包（提示词/skills/工具/MCP/模型/审批/沙箱） |
| Adapter | 驱动 harness 进程的协议实现（进程相关） |
| Adapter Kit | 加速新 adapter 的工具包（启动器/映射/探测/契约测试） |
| Blackboard | Task 级共享工作状态（L2），typed records + 版本 + supersedes |
| Context Brief | 派发时注入 prompt 的确定性上下文包（事实/决策/未决/产出/不要重做） |
| Worker Bridge | 沙箱内的 MCP server，worker 提问/上报/移交的唯一通道 |
| continuationToken | harness 原生会话标识，用于续跑与交接 |
| degraded | 能力降级标记（如 harness 不支持 steer/动态审批） |
| 影子实现 | 仅用于季度对照回归的第二 adapter，不进生产编排路径 |

## 附录 B. 与既有实践的关系

- **借鉴 orca**：Run/Task/Dispatch 权威模型、心跳 vs 完成区分、ack 重放、超时是 checkpoint 不是失败、"不要编码偏好"（不做 PTY 抓取、不做 hook 推送）、harness 清单的广度认知。
- **不借鉴 orca**：交互式 TUI + 屏幕抓取驱动层；跨租户共享 hook 安装目录；共享常驻 daemon。
- **借鉴 metawork**：capability broker（MCP + bearer token）演进为 Worker Bridge；租约/幂等标签体系；失败分类与用量事件抽取；工作区隔离与 worktree 复用。
- **借鉴 Claude Code / Codex / DSH 等**：skills 目录结构（Pack 兼容）、`AGENTS.md`/rules 体系（导入 Pack）、headless + session resume 模式（类 B 接入）。

## 附录 C. harness 全景速查（按协议面）

```
A1 长驻双向+审批  : pi RPC · codex app-server · claude Agent SDK
A2 长驻事件流      : 部分 IDE 内置 agent server
B  一次性+结构化   : DSH/DSB · codex exec · claude -p · qwen-code -p · codebuddy · aider/goose/cline(print)
C  一次性纯文本    : 少数 CLI（不推荐，进度与用量全丢）
D  仅 TUI          : dsh-tui · muse · trae · antigravity · amp · droid · cursor-agent · copilot · grok · devin · qoder  → 不接入
E  仅资产          : DeepSeek API · Qwen API · 各家 skills/MCP/提示词 → 走 Pack + provider，无需 adapter
```

**同品牌可跨类**：claude/codex/dsh 同时具备 TUI 与 headless 面；分类必须按协议面判断，能力由 `capability-probe` 在接入时实测确定，不靠人工填表、不靠提前猜测。
