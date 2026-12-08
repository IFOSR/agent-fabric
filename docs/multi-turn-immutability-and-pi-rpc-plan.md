# 多轮问答不可变性与 Pi RPC 续传方案

- 状态：已实施（5 项改动全部落地；验证以 `cargo test --manifest-path rust/Cargo.toml` 当前输出为准）
- 适用范围：同一任务内的多轮对话、报告生成、复核确认与审计回溯

---

## 1. 当前遇到的问题

在真实运行（如 `task_918209a0281b`：轮 1 生成《光伏行业银行信贷分析报告》，随后在同一任务中追问“看一下光伏行业里面隆基绿能的信用分析情况，并生成报告”）中，系统出现了以下 5 个明确问题，直接破坏了多轮问答的独立性与历史可回溯性：

### 问题 1：发起新一轮提问后，上一轮所有已验收结果被整体作废

- **实测现象**：轮 1 已完成并验收 5 个行业模块（`industry-macro`、`industry-chain`、`industry-financial`、`industry-risk`、`industry-strategy`）；当用户在轮 2 追问隆基绿能时，轮 1 全部 6 条 `execution_results` 被批量改写成 `STALE`，对应 `findings` 也被标记为失效。
- **直接后果**：已经发生、已经验收的历史事实被后续提问篡改状态，无法保持“前序只读、可回溯”的审计底线。

### 问题 2：上一轮刚生成的报告被降级，甚至再也无法确认

- **实测现象**：轮 1 已成功生成《光伏行业银行信贷分析报告》（`dlv_8f744c2db1ba`，`artv_a8e5a32f554c`，22,292 字节，状态 `READY`）；轮 2 一启动，该报告立刻从 `READY` 被降级为 `NEEDS_REVIEW`（理由：“需求已变化，交付需要按当前要求重新组装”）。
- **直接后果**：用户如果没来得及在轮 2 提问前点确认，轮 1 的行业报告就永远无法被确认或作为有效版本使用。

### 问题 3：同一任务里的两份不同报告互相覆盖，无法并存

- **现状表现**：交付文档写入 `artifacts` 表时，写死复用该任务第一条 `kind='report'` 记录并递增版本号；同时交付替换逻辑会把前序 `NEEDS_REVIEW` 报告标成 `SUPERSEDED`。
- **直接后果**：轮 2 生成《隆基绿能信用评价分析报告》后，会顶掉轮 1 的《光伏行业银行信贷分析报告》，前端把两份完全不同对象的报告当成同一份报告的 v1/v2，用户无法在同一任务下清晰并列查看与下载多轮产出。

### 问题 4：新一轮还在执行中，执行图却混入上一轮的“用户复核交付 v1 / 待用户复核”

- **实测现象**：轮 2 隆基绿能的 7 个分析节点仍在运行中（尚未产稿），执行图末端却挂出轮 1 的“用户复核交付 v1（待用户复核）”节点。
- **直接后果**：界面把第一轮与第二轮的复核状态混在一起，给用户造成“还没跑完就让我复核”的错乱体验。

### 问题 5：服务重启或主 Agent 进程退出后，Pi RPC 续聊会丢失前序多轮上下文

- **代码核查发现**：AF 底层通过 `pi --mode rpc --session-dir <dir>` 驱动主 Agent，进程存活时可正常保持多轮上下文；但一旦 AF 服务重启或主 Agent 进程退出，再次 `spawn_execution` 启动 `pi` 时**没有传 `--continue`**，即便 `--session-dir` 里已有上一轮完整的 `*.jsonl` 会话记录，Pi 也会新建空白会话。
- **直接后果**：跨进程/重启后的后续追问会“失忆”，无法继承前序多轮对话上下文。

---

## 2. 问题根因定位

上述问题不是因为缺少复杂的多轮框架，恰恰相反：
- **底层 Pi Agent 本身已经原生支持多轮对话与上下文继承**；
- **现有数据库也已经具备按轮留痕的骨架**（`plan_versions` 已有 `source_message_id` 与 `graph_snapshot`，`deliverables.snapshot` 已有 `sourceMessageId` 与 `planVersion`，前端 `DeliveryWorkspace` 已有按 `seriesId` 并列展示“本任务全部成果”的视图）。

真正导致问题的，是下面 **1 处 RPC 断档 + 4 处任务级覆盖逻辑**：

| # | 对应问题 | 代码位置 | 根因说明 |
|---|---|---|---|
| **R1** | 问题 1 | `rust/src/real.rs`（`apply_revision_plan` / `tool_apply_requirement` / `tool_plan`） | 轮 2 启动时主 Agent 调用 `af_apply_requirement(scope=global)`，`apply_revision_plan` 把全任务节点重置并把所有历史 `execution_results` / `findings` 改写为 `STALE`；`tool_plan` 还会尝试继承上一版节点，导致轮次混杂。 |
| **R2** | 问题 2 | `rust/src/real.rs`（`revalidate_task_deliveries`）与 `rust/src/real/goal_completion.rs`（`relevant_deliveries`） | `revalidate_task_deliveries` 用全任务唯一的 `tasks.requirement_version` 去重检历史交付，只要版本递增就把前序 `READY`/`DELIVERED` 交付全部降级为 `NEEDS_REVIEW`；`relevant_deliveries` 又把前序未确认文档拖进当前轮完成判定。 |
| **R3** | 问题 3 | `rust/src/real.rs`（`tool_deliver` 写 `artifacts` 与 `replaced` 逻辑） | 写死 `SELECT id, current_version FROM artifacts WHERE task_id=? AND kind='report' ORDER BY created_at LIMIT 1`，强制同一任务所有报告共享一个 `artifact_id`；且新交付会把前序 `NEEDS_REVIEW` 交付标为 `SUPERSEDED`。 |
| **R4** | 问题 2、4 | `rust/src/snapshot.rs`（`report_review_state`）、`rust/src/runtime.rs`（`confirm_report`）、`rust/src/delivery_view.rs` | `report_review_state` 只查全任务最新一份 `report` 产物，不区分是否属于当前轮；`confirm_report` 确认历史报告前会调用全局 `revalidate_task_deliveries`，被当前轮版本拦截。 |
| **R5** | 问题 5 | `rust/src/real.rs`（`spawn_execution`） | 重启拉起主 Agent 的 `pi --mode rpc` 时仅传 `--session-dir`，未在已有 `.jsonl` 会话文件时传 `--continue`。 |

---

## 3. 设计原则与边界

1. **充分发挥 Pi Agent 原生能力，不重复造轮子**
   - 多轮对话与前序上下文继承直接交给 Pi Agent 的 RPC 会话机制，AF 不另造上下文拼接器，也不新建冗余的回合管理系统。
   - AF 专注在 Pi Agent 之上把企业级能力守住：**可管理、可审计、可观测、可回溯**。
2. **前序只读，多轮严格隔离**
   - 后续问答可以把前序问答和成果作为上下文参考，但**绝不允许修改、覆盖、降级或作废**前序任何已验收结果、已确认结论和已生成报告。
   - 每一轮问答独立产生自己的计划、结果与交付记录，彼此互不干扰。
3. **轮次边界明确**
   - **暂不考虑运行中插话**（steer 场景不作为轮次切分场景）。
   - **澄清不算新轮**：当前表述不清时通过 `af_ask_user` 发起的 `human_requests` 澄清问答留在当前轮内，不开启新轮。
   - **上一轮结束后再发起提问才算新轮**：上一轮完成交付（`REVIEWING` / `DELIVERED`）后，用户再发送新消息即开启新一轮。
4. **最小改动边界**
   - **0 张新表、0 次数据库迁移**：完全复用现有表与字段。
   - **不做双路径开关**：统一行为，不增加额外维护分支。

---

## 4. 解决方案

对应 R1–R5，实施 5 项精准改动：

### 改动 1：补齐 Pi RPC 会话续传（解决 R5 / 问题 5）

- 文件：`rust/src/real.rs`（`spawn_execution`）
- 做法：拼装 `pi` 参数前检查 `session_dir` 是否已存在任意 `.jsonl` 会话文件；若存在，在启动参数中追加 `"--continue"`。
- 效果：进程存活时沿用现有 `send_prompt` 持续多轮对话；即使服务重启或进程退出后再次唤醒，Pi Agent 也能无缝接着之前的 `.jsonl` 会话继续聊，不丢上下文。（子 Agent 每次使用新建空目录，不受影响。）

### 改动 2：新轮次独立开计划，严禁把前序已完成轮次标 `STALE`（解决 R1 / 问题 1）

- 文件：`rust/src/real.rs`（`add_message` 配合 `tool_plan`、`apply_revision_plan`、主 Agent 提示词）
- 做法：
  1. 当任务在上一轮已交付（`REVIEWING` / `DELIVERED`）后收到新用户消息，即进入新一轮请求（以新 `message_id` 为当前轮锚点）；
  2. 新一轮允许主 Agent 直接调 `af_plan` 生成新 `plan_version`（同时经 `execution_history::archive_current` 自动归档上一轮执行图快照），新轮计划从干净节点集开始，不自动把上一轮的已完成节点混入本轮；
  3. 收紧 `apply_revision_plan`：严禁把**前序已完成交付轮次**的 `execution_results` 改写为 `STALE`、严禁把其 `findings` 改写为 `STALE`；仅允许在当前轮未交付前对本轮节点做轮内返工；
  4. 更新主 Agent 系统提示词：上一轮结束后用户提出新问题时，直接基于 Pi 上下文按需答疑或 `af_plan` 开新轮，不要调用 `af_apply_requirement(scope=global)` 作废前序成果。

### 改动 3：交付重检与任务完成判定只看当前轮（解决 R2 / 问题 2）

- 文件：`rust/src/real/goal_completion.rs`、`rust/src/real.rs`
- 做法：
  1. `goal_completion::relevant_deliveries` 只返回**当前用户请求（`sourceMessageId == latest_request`）**对应的交付物，不再把上一轮未确认的 `READY` 文档拖进当前轮状态计算；
  2. `revalidate_task_deliveries` 只重检当前轮交付物；前序轮次已生成的 `READY` / `DELIVERED` 报告状态永久冻结，不再因后续轮次提问而被降级为 `NEEDS_REVIEW`；
  3. `tasks.status` 只反映当前轮的运行与交付状态，绝不回头篡改历史轮交付状态。

### 改动 4：每份独立报告建立独立 `artifacts` 身份（解决 R3 / 问题 3）

- 文件：`rust/src/real.rs`（`tool_deliver`）
- 做法：
  1. 写 `artifacts` 表时，**仅在显式传入 `revisionOf`**（明确修订某份已有报告）的情况下，查找被修订交付物对应的 `artifact_id` 并递增 `current_version`；
  2. 新一轮生成的新报告直接创建新的 `artifacts` 行（`version = 1`），并在 `artifact_versions.meta` 中写入 `reportType` 与 `sourceMessageId`；
  3. 标记 `SUPERSEDED` 仅针对显式 `revisionOf` 目标或**同一轮（同 `sourceMessageId`）内**的重出版本，严禁跨轮把前序报告标成 `SUPERSEDED`。
- 效果：前端 `DeliveryWorkspace` 已有的“本任务全部成果”列表（按 `seriesId` 分组）会自动将第 1 轮《光伏行业银行信贷分析报告》与第 2 轮《隆基绿能信用评价分析报告》并列展示，各自独立版本链、独立阅读与下载。

### 改动 5：每份报告按所属轮独立复核与确认（解决 R4 / 问题 2、4）

- 文件：`rust/src/runtime.rs`、`rust/src/snapshot.rs`、`rust/src/delivery_view.rs`
- 做法：
  1. `runtime::confirm_report(task_id, user_id, version_id)`：按该 `version_id` 对应交付物自身的 `result_refs` 与内容独立校验，不再调用全局 `revalidate_task_deliveries` 拿当前轮版本去拦截前序轮次的确认；确认后将其更新为 `DELIVERED` 并写确认审计事件，仅当它属于当前轮时才同步更新 `tasks.status = 'DELIVERED'`；
  2. `snapshot::report_review_state`：只取**当前轮（`sourceMessageId == latest_request`）**的报告版本；若当前轮正在分析尚未出报告，返回 `None`，执行图不再把前轮报告误挂成“用户复核交付 v1 / 待用户复核”；
  3. `delivery_view::overview`：每份成果的 `reviewState` 按各自 `artifactVersionId` 是否存在 `report.confirmed` 审计事件独立计算，用户在轮 2 进行中或完成后，均可切回轮 1 成果独立查看、确认与下载。

---

## 5. 企业级四性对照

| 维度 | 保障方式 |
|---|---|
| **可管理** | 每轮请求对应独立的 `plan_version`（绑定 `source_message_id`）与独立的 `artifacts` 成果系列；支持独立确认、独立修订（显式 `revisionOf`）、独立导出。 |
| **可审计** | `audit_events` 全程 append-only；前序轮次的 `execution_results`、`findings`、`deliverables`、`artifact_versions` 永不被后续轮次改写，审计链条完整不断裂。 |
| **可观测** | `execution_history` 为每一轮固化独立执行图快照（`graph_snapshot`），当前轮执行图只展示本轮节点，不再混入前轮节点或前轮复核状态。 |
| **可回溯** | 任意历史轮次均完整保留：`用户消息 → plan_version 执行图 → 已验收 execution_results → findings → evidence → 报告原文与下载文件`，后续再问多少轮都不会改变前序记录。 |

---

## 6. 改动文件清单

| 文件 | 改动摘要 |
|---|---|
| `rust/src/real.rs` | `spawn_execution` 自动追加 `--continue`；新轮 `af_plan` 独立起计划、禁止跨轮标 `STALE`；`revalidate_task_deliveries` 仅校验当前轮；`tool_deliver` 独立建 `artifacts` 行、仅同轮/显式 `revisionOf` 才 `SUPERSEDED`；更新主 Agent 提示词。 |
| `rust/src/real/goal_completion.rs` | `relevant_deliveries` 与 `unconsumed_results_conn` 按当前轮（`sourceMessageId` / 当前 `plan_version`）过滤。 |
| `rust/src/runtime.rs` | `confirm_report` 按目标 `version_id` 所属交付物独立校验与确认。 |
| `rust/src/snapshot.rs` | `report_review_state` 仅针对当前轮报告返回复核状态。 |
| `rust/src/delivery_view.rs` | `overview` 中各成果 `reviewState` 按各自 `artifactVersionId` 独立计算。 |
| `rust/src/real/w5_delivery_gate_tests.rs` | 新增多轮不可变性、独立确认、独立 `artifacts`、以及 `--continue` 续传测试。 |

---

## 7. 验收标准

| 编号 | 验收场景 | 必须通过的断言 |
|---|---|---|
| **V1** | 同一任务内：轮 1 生成《光伏行业银行信贷分析报告》（READY）→ 轮 2 追问生成《隆基绿能信用评价分析报告》 | ① 轮 1 所有 `execution_results` 保持 `ACCEPTED`（0 条 `STALE`）；② 轮 1 所有 `findings` 保持 `CONFIRMED`；③ 轮 1 报告保持 `READY`（非 `NEEDS_REVIEW`、非 `SUPERSEDED`）；④ 两份报告拥有不同的 `artifact_id`，在“本任务全部成果”中并列展示且均可独立下载。 |
| **V2** | 轮 2 执行期间查看执行图 | 执行图只显示轮 2 节点，不出现轮 1 的“用户复核交付 v1 / 待用户复核”节点。 |
| **V3** | 轮 2 开启后或完成后，回头确认轮 1 报告 | `confirm_report(轮 1 versionId)` 成功，轮 1 变为 `DELIVERED`，不影响轮 2 状态与报告。 |
| **V4** | 轮 2 之后再发起答疑追问 | 走轻量 `answer` 交付，不开新计划、不修改轮 1 与轮 2 的任何结果和报告。 |
| **V5** | 显式修订某份已有报告（传 `revisionOf`） | 仅在目标报告的 `artifact_id` 下生成 v2 并将该报告 v1 标为 `SUPERSEDED`；另一份报告不受影响。 |
| **V6** | 服务重启后在同一任务继续追问 | `spawn_execution` 自动带 `--continue` 拉起主 Agent，Pi Agent 保留前序上下文。 |
| **V7** | 全量回归 | `cargo test --bin af-server` 全量通过；单轮企业报告与单轮行业报告行为无回退。 |
