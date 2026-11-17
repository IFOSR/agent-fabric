# 执行生命周期与状态-动作模型

> 目标：让执行图上的每个状态都对应一个明确的负责人、自动动作和超时；用户只在需要决策或授权时被打扰。

> 截断专项方案：[模型截断与长任务持续执行](./model-truncation-recovery-design.md)（2026-11-14，已实施）。
> 本文中的“累计两次截断暂停”规则已被替换：现在按**连续无进展恢复次数**判断空转，
> 并以 `RECOVERY_BLOCKED` 展示原因与已保留成果；`MAIN_PAUSED` 仅保留用于解释历史事件。
> 主子恢复已统一：子执行不再依赖主执行空闲。

## 1. 原则

1. **Agent 之间能闭环的，用户不参与。** 子 Agent 的继续、返工、重新委派、接管、跳过都由 AF 或主 Agent 处理。
2. **状态必须对应动作。** 没有负责人、没有超时、没有下一步的状态不允许存在。
3. **对外只展示一个派生阶段。** 数据库里的任务/节点/执行/结果/请求状态仍分层保存，但 UI 只消费服务端派生的 `stage + owner + stageSince`。
4. **用户打扰白名单。** 只有以下情况出现可操作卡片或阻塞提示：
   - Agent 明确提出、需要用户补充信息的问题（`af.ask_user`）；
   - 范围确认、审批授权（checkpoint / approval）；
   - 报告复核、确认、要求修改；
   - 用户主动发起的操作（停止任务等）。
5. **内部状态只做被动展示。** 待验收、失败、停在中途等只在界面上显示“等待谁 + 已等待多久”，不出现“继续执行/让主 Agent 验收/重新委派”等按钮。
6. **“在线待命”只属于主 Agent。** 子 Agent 空闲但未提交结果不是待命，而是“停在中途”，必须被自动催办或升级给主 Agent。

## 2. 分层事实

| 层 | 来源 | 说明 |
|---|---|---|
| 任务 | `tasks.status` | created / active / reviewing / needs_attention / delivered / stopping / stopped |
| 计划节点 | `plan_nodes.status` | pending / ready / running / waiting / done / failed / cancelled / stale |
| 执行生命周期 | `executions.status` | queued / starting / active / submitted / rework / accepted / failed / unknown / stopped |
| 执行运行态 | `executions.run_state` | idle / running / waiting_user / waiting_approval |
| 执行环境 | `executions.cleanup_state` | present / releasing / released / error |
| 结果验收 | `execution_results.review_state` | pending / accepted / rework / stale |
| 人工请求 | `human_requests.status` | pending / answered / rejected / expired / cancelled / stale |

这些字段不能直接拼成用户看到的标签。例如截图中的：

- 节点 `RUNNING` → “节点状态 进行中”
- 执行 `ACTIVE + IDLE` → “在线待命”
- 环境 `PRESENT` → “环境 运行中”

三层都真实，但拼在一起会让人误以为“子 Agent 正在等我给它任务”。对外必须只输出一个派生阶段。

## 3. 派生阶段

服务端在任务快照中为每个执行返回：

- `stage`：唯一展示阶段；
- `owner`：当前负责人（`af` / `agent` / `main` / `user` / `none`）；
- `stageSince`：进入该阶段的时间，用于展示“已等待 x 分钟”。

### 3.1 子执行

| stage | 判定 | owner | 默认自动动作 | 用户可操作 |
|---|---|---|---|---|
| `QUEUED` | QUEUED / CREATED / STARTING | af | 自动启动 | 否 |
| `RUNNING` | ACTIVE + RUNNING | agent | 无进展看门狗 | 否 |
| `WAITING_USER` | 存在待答复请求，或 run_state 为 waiting_user/approval | user | 提醒 / 按策略过期 | 是（答复卡片） |
| `STALLED` | ACTIVE + IDLE + PRESENT，节点未完成，无待验收结果，无待答复请求 | af → main | 自动唤醒 1 次；仍不提交则通知主 Agent | 否 |
| `AWAITING_REVIEW` | SUBMITTED + 有待验收结果 | main | 投递主 Agent 验收 | 否 |
| `FAILED` | FAILED / UNKNOWN / STOPPED，任务未停止 | main | 通知主 Agent 处理 | 否 |
| `COMPLETED` | ACCEPTED / 节点 DONE | none | — | 否 |
| `REWORKED` | REWORK（旧执行，仅历史） | none | — | 否 |
| `SKIPPED` | CANCELLED / STALE | none | — | 否 |
| `SUPERSEDED` | 已被新执行/主 Agent 接管/跳过取代的旧执行 | none | — | 否 |
| `BLOCKED` | 模型/服务调用失败（额度、鉴权、配置等） | none | 暂停，不再自动提醒；用户可在修复后发消息重试 | 否 |
| `COMPACTING` | 最近 `compaction.started` 晚于 completed/failed 且未超时 | af | 等待压缩完成并重算预算，完成后自动继续 | 否 |
| `RECOVERY_BLOCKED` | `recovery.blocked`：连续无进展恢复达到上限 | user | 展示原因、尝试过的策略与已保留成果；修复后新消息开启新窗口 | 是（说明卡） |

### 3.2 主执行

| stage | 判定 | owner | 说明 |
|---|---|---|---|
| `MAIN_BUSY` | ACTIVE + RUNNING | agent | 正在处理 |
| `WAITING_USER` | run_state 为 waiting_user / approval | user | 等待用户答复 |
| `MAIN_PENDING` | IDLE + 存在待处理子结果/失败/停在中途，或主 Agent 负责的计划节点未完成 | main | 主 Agent 有事要做，不是“在线待命” |
| `MAIN_IDLE` | IDLE + 无内部待办 | user | 空闲，可继续对话 |
| `BLOCKED` | 模型/服务调用失败，任务已暂停 | none | 不自动重试、不继续提醒 |
| `MAIN_UNAVAILABLE` | cleanup RELEASED 或 FAILED/UNKNOWN/STOPPED，任务仍活跃 | af | AF 从检查点重建或恢复 |
| `COMPACTING` | 压缩在途（事件推导） | af | 展示“正在压缩上下文”，完成后自动继续 |
| `RECOVERY_BLOCKED` | 连续无进展恢复达到上限 | user | 展示失败原因与已保留成果，不再自动重复同一请求 |

### 3.3 无执行的计划节点

- `PENDING` / `READY`（非主 Agent 负责）→ `NOT_STARTED`
- `PENDING` / `READY`（主 Agent 负责）→ “等待前置步骤”或“等待主 Agent 完成”
- `DONE` → `COMPLETED`
- `CANCELLED` / `STALE` → `SKIPPED`
- `FAILED` → `FAILED`

## 4. 自动动作与升级

### 4.1 子执行空闲未提交（停在中途）

1. 进入 `ACTIVE + IDLE` 且节点未完成、无待验收结果、无待答复请求时，等待 10 秒宽限。
2. AF 自动向**同一个执行**投递一次收尾提示：
   > 上一轮已结束，但任务尚未提交结果。不要重复已完成的工作：若已完成，立即调用 `af_submit_result`；若未完成，继续完成；若被阻塞，调用 `af_ask_user` 说明缺口。
3. 若该轮提交结果 → 进入 `AWAITING_REVIEW`。
4. 若 60 秒后仍未提交：
   - 释放子进程；
   - 执行标记为 `FAILED`，原因 `execution settled without submitting result`；
   - 节点标记为 `FAILED`；
   - 通知主 Agent，附上最后一条助手输出、工具次数、耗时，便于主 Agent 判断重新委派/接管/跳过。
5. 不对用户展示“继续执行”按钮。用户没有足够依据判断该继续还是停止。

### 4.2 待验收

1. 子结果提交时立即投递主 Agent（主 Agent 运行中则 steer，空闲则 prompt）。
2. UI 只显示“等待主 Agent 验收 · 已等待 x 分钟”。
3. 主 Agent 未处理时，60 秒后开始提醒，最多 4 次，间隔 5 分钟。
4. 主 Agent 不可用时，AF 自动恢复主 Agent，再投递提醒；不向用户弹操作卡。

### 4.3 子执行失败

1. 立即通知主 Agent，附失败原因和已有结果（如有）。
2. UI 只显示“等待主 Agent 处理 · 已等待 x 分钟”。
3. 主 Agent 可验收已有结果、重新委派、接管或跳过；这些动作通过主 Agent 工具完成。
4. 用户不看到内部恢复按钮。

### 4.4 主 Agent 负责的节点未完成

1. 计划节点 assignee 为 main，且状态不是 DONE/CANCELLED 时，属于主 Agent 的待办。
2. 主 Agent 空闲超过 60 秒时，AF 发送“计划中仍有主 Agent 负责的节点未完成”的提醒。
3. 提醒最多 4 次，间隔 5 分钟；每轮都要求主 Agent 执行工具调用或标记节点 DONE。
4. 主 Agent 正在运行或等待用户答复时不打断。

### 4.5 模型/服务调用失败

1. 模型返回错误（额度不足、鉴权失败、配置错误等）时，执行标记为 `BLOCKED`，任务标记为 `NEEDS_ATTENTION`。
2. AF 记录脱敏后的错误原因、写入一条 AF 系统消息，并暂停该执行。
3. **停止自动提醒和自动恢复**，避免对同一个额度/配置问题反复调用模型。
4. 修复额度/配置后，用户在对话中发送消息即可恢复主执行并重试；子执行由主 Agent 通过 `af.recover_execution` 重新委派/接管/跳过。
5. 这类错误属于部署/账号问题，不应伪装成 Agent 空闲或“在线待命”。

### 4.6 主 Agent 不可用

1. AF 自动尝试恢复主执行（有界重试 + 审计）。
2. 恢复成功后，把待办摘要重新投递给新的主执行。
3. UI 显示“主 Agent 不可用，AF 正在后台恢复”，不弹用户卡片。
4. 任务停止由用户主动发起（授权类操作）。

## 5. 服务端实现映射

### 5.1 快照派生

`TaskSnapshot.executions[]` 增加：

```ts
stage: ExecutionStage;
owner: 'af' | 'agent' | 'main' | 'user' | 'none';
stageSince: string;
```

派生逻辑集中在 `rust/src/snapshot.rs`，`api.rs` 只负责组装。UI 不再自行拼接节点状态和执行状态。

### 5.2 生命周期巡检

`Coordinator.sweepLifecycle()` 每 5 秒运行一次：

- 找出需要唤醒的子执行；
- 投递一次性 `continuation` 消息；
- 超时未提交则标记未完成并通知主 Agent；
- 找出主 Agent 不可用但仍有内部待办的任务，自动恢复主执行；
- 对待验收/失败/未完成主节点，60 秒后开始按轮次提醒（最多 4 次，间隔 5 分钟）。

巡检是幂等的：用 `deliveries.dedupe_key` 保证同一执行只唤醒一次、同一批待办只提醒一次。

### 5.3 主 Agent 的恢复能力

主 Agent 需要能执行它被要求做的决策：

- 继续同一子执行：`af.update_assignment`
- 验收/返工：`af.review_result`
- 重新委派 / 接管 / 跳过：`af.recover_execution`

`af.recover_execution({ executionId, decision: "redelegate" | "takeover" | "skip", note? })` 只允许主角色对失败/未知/停止的子执行调用。它提供与用户恢复接口等价的语义，但动作发起者记为主 Agent。

## 6. UI 规则

1. 每个节点/执行只显示一个 pill，来自 `stage`。
2. pill 后显示负责人：`等待主 Agent 验收` / `等待你答复` / `AF 正在催办` / `已完成`。
3. “已等待 x 分钟”每 30 秒刷新；终态不显示。
4. 环境状态（占用/已释放）只放在详情里，不作为主状态。
5. 内部状态不出现操作按钮；聊天区用一条不可点击的状态栏汇总，例如：
   > 2 个子结果等待主 Agent 验收 · 已等待 3 分钟 · 查看执行图
   > 1 个计划节点等待主 Agent 完成 · 已等待 3 分钟 · 查看执行图
6. 用户可操作入口只保留：问题答复、范围/审批确认、报告复核与修改、停止任务。
7. 旧执行显示为“历史”：已验收/已返工/已跳过，不参与当前阶段判断。

## 7. 超时默认值

| 场景 | 默认 |
|---|---|
| 子执行空闲未提交 | 10 秒后自动唤醒 1 次 |
| 唤醒后仍未提交 | 60 秒后标记未完成并通知主 Agent |
| 待验收/失败/主节点提醒 | 60 秒后开始提醒，最多 4 次，间隔 5 分钟 |
| 主 Agent 不可用 | 巡检每 5 秒检查，恢复成功后重新投递待办 |
| 模型/服务错误 | 立即暂停，不自动重试；用户发消息后重试 |
| UI 等待时长刷新 | 30 秒 |

以上均为默认值，后续可按场景/部署配置调整。
