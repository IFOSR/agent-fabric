# 当前用户目标完成逻辑复核

2026-11-25 重新检查工作区现有修复，并实际运行验证；本次未修改运行时代码或领域资产。

## 六项问题

| 问题 | 当前实现与验证 |
| --- | --- |
| 历史回答阻塞当前任务 | `real/goal_completion.rs::relevant_deliveries` 按来源用户消息限定当前交付；已完成的历史独立回答不参与当前完成判断。尚未履行的文档及复核义务保留。两轮问题回归同时模拟旧服务遗留的 `NEEDS_REVIEW`。 |
| 已交付答案被当成未使用成果 | `unconsumed_results_conn` 读取有效交付的结果引用，限定当前需求、计划和结果适用性；答案、计算、核对均无需报告文件。报告 artifact 消费兼容只用于 legacy 流程。 |
| 主会话重建不计入重试 | `runtime::resume_main` 在恢复事务中记录 `execution.session_rebuilt`；`recovery_attempts` 将其计入连续无进展预算。实际恢复入口计数回归和既有预算阻断回归通过。 |
| 完成事件与整体状态不一致 | `tool_deliver` 仅在汇总状态为 `DELIVERED` 时发送 `task.completed`。文档待确认时提交答案不得发送该事件，已有回归覆盖。 |
| 换措辞产生重复交付 | 非文档交付按来源消息、需求/计划版本、形式、采用结果及操作回执复用交付；明确 `revisionOf` 仍允许修订。两轮问答回归验证改写复用同一交付标识。 |
| 恢复原因误称存在未完成节点 | 主恢复事件不再声称一定存在开放节点；恢复提示提供当前目标、验收标准、交付回执与未交付结果，恢复操作另存开放节点和待审项。 |

1、2 是本次重复交付链路的根因，3、5 是阻止失控的保障，4、6 保证状态和解释可信。完成规则是当前用户目标及必需验收条件是否满足，文件存在与否不是通用完成标准。主 Agent 的提示、计划范围约束、交付校验和恢复判定共同落实这一点；测试不意味着模型对任意自然语言需求都能零误解。

## 本次验证结果

- `cargo test --manifest-path rust/Cargo.toml`：547 passed，0 failed，12 ignored。
- 原任务 `task_2bfde5ade1f5` 只读重放：1 passed；一个当前有效交付，没有尚未采用的当前结果，任务仍为 `STOPPED`。
- 原任务数据库只读检查：停止后没有 `task.resumed`、`execution.session_rebuilt`、`delivery.created`、`tool.started` 或 `execution.running`。
- `python3 scripts/check-architecture.py`：通过。
- `cargo check --manifest-path rust/Cargo.toml --no-default-features`：通过，框架可在不启用信贷实现时编译。
- `pnpm typecheck`：扩展与工作台均通过。

日志：`/tmp/af-goal-audit-tests.log`、`/tmp/af-goal-audit-replay.log`、`/tmp/af-goal-audit-neutral.log`、`/tmp/af-goal-audit-typecheck.log`。

框架负责目标范围、结果关联、生命周期、幂等性和恢复预算；领域资产提供专业标准、知识、公式与模板。此次检查没有把公司、金融指标或报告章节写入通用完成逻辑。

## 运行状态边界

旧验证目录中的两轮答案实测确实到达 `DELIVERED`；该实测任务后来收到新的报告生成和修订请求，目前数据库状态为 `NEEDS_ATTENTION`，不能把它描述成目前仍已完成，也不能把新请求后的执行算作答案完成后的异常恢复。

本次访问配置中的 `http://127.0.0.1:8901/api/health` 连接失败。源码验证不等于运行版本验证；没有重启服务、启动模型或改写任务数据，尚未确认该端口正在提供本版服务。
