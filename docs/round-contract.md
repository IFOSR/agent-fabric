# 回合契约

- 状态：已实施（F-11 方案 B）
- 适用：同一任务内的多轮问答、报告交付、确认与审计
- 验证：`cargo test --manifest-path rust/Cargo.toml rounds::tests`

## 1. 定义

**当前轮**是任务最新的用户消息所开启的工作范围。实现只有一处：`rust/src/rounds.rs::latest_user_message_id`。

先前轮次是冻结历史：

- 已交付的报告、答案、计算回执仍然可复核、可下载；
- 后续提问不得改写先前轮次的 `review_state`、交付状态或审计记录；
- 后续轮次不因先前轮次的组装阶段失效或被替换而阻塞。

## 2. 数据约束

| 约束 | 实现 |
| --- | --- |
| 交付绑定写入即冻结 | `deliverables.snapshot.sourceMessageId` 由 `deliverables_immutable` 触发器保护，不可更新 |
| 未绑定交付视为当前轮 | `rounds::is_current_source(None) = true`，保证历史可达 |
| 当前轮判定唯一 | 所有入口调用 `rounds` 模块，不再各自写 SQL |
| 回合内失效只作用于本回合 | 重新组装只把当前轮次的交付置为 `NEEDS_REVIEW`/`SUPERSEDED` |

## 3. 与 turns/report_specs 的关系

`docs/intent-routing-and-delivery-contract.md` §12 提出显式 `turns`/`report_specs` 实体。当前采用方案 B：以消息绑定为回合契约，不做表结构迁移。升级路径：

1. 新建 `turns` 与 `report_specs` 表，写入时回填 `sourceMessageId`；
2. 所有写路径改为按 OPEN 轮校验；
3. 迁移完成后，`rounds` 模块改为读取 `turns`，调用方不变。

在此之前，禁止新增依赖"消息时间顺序"之外推断回合的逻辑。
