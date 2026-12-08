# 设计文档索引

状态约定：**已实施** = 代码与验证命令都在当前提交中；**部分实施** = 主路径可用，列出未完成项；**草案** = 未开始或仅供评审。

| 文档 | 状态 | 说明 | 验证 |
| --- | --- | --- | --- |
| [af-framework-optimization-plan.md](./af-framework-optimization-plan.md) | 已实施 | 通用框架优化方案；F-01～F-18 全部落地，含 F-16 模块拆分 | `cargo test --manifest-path rust/Cargo.toml`；`python3 scripts/check-architecture.py`；`pnpm typecheck` |
| [event-protocol.md](./event-protocol.md) | 已实施 | 任务事件流协议（含 resync） | `cargo test --manifest-path rust/Cargo.toml event_protocol_tests` |
| [round-contract.md](./round-contract.md) | 已实施 | 回合契约（最新用户消息为当前轮） | `cargo test --manifest-path rust/Cargo.toml rounds::tests` |
| [intent-routing-and-delivery-contract.md](./intent-routing-and-delivery-contract.md) | 部分实施 | §12 的 turns/report_specs 表结构未建；当前以 sourceMessageId 回合契约实现（见 round-contract.md） | 见上述两份文档 |
| [multi-turn-immutability-and-pi-rpc-plan.md](./multi-turn-immutability-and-pi-rpc-plan.md) | 已实施 | 多轮不可变性与 Pi RPC 续传 | `cargo test --manifest-path rust/Cargo.toml` |
| [execution-graph-performance.md](./execution-graph-performance.md) | 已实施 | 执行图切换性能 | 浏览器回归 |
| [delivery-workspace.md](./delivery-workspace.md) | 已实施 | 交付与依据工作区 | 浏览器回归 |
| [audit-workspace.md](./audit-workspace.md) | 已实施 | 审计工作区 | 浏览器回归 |
| [domain-adapter-architecture.md](./domain-adapter-architecture.md) | 已实施 | 领域适配边界 | `python3 scripts/check-architecture.py` |
| [scenario-onboarding.md](./scenario-onboarding.md) | 已实施 | 场景接入 | `af-server --validate` |
| 其余领域资产文档（光伏、行业报告等） | 领域专用 | 不描述通用框架行为，随领域包维护 | 领域包 `--domain-lint` |

## 维护规则

1. 新增设计文档必须包含状态行与验证命令，并在本索引登记。
2. 状态变化时同时更新索引与文档头部，避免"设计完成/已实施"并存。
3. 测试数量、端点清单等易漂移信息以脚本输出为准，不在文档中硬编码。
