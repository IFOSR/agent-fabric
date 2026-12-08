# 任务事件流协议（SSE）

- 状态：已实施（F-04/F-14）
- 适用：`GET /api/tasks/{taskId}/events`、`GET /api/scenario/events`
- 验证：`cargo test --manifest-path rust/Cargo.toml event_protocol_tests`

## 1. 连接与事件

客户端每个任务只建立一条 `EventSource`。切换 Tab 不重建连接，只改变 HTTP 数据投影。

| 事件名 | 触发 | 载荷 | 客户端动作 |
| --- | --- | --- | --- |
| `ready` | 连接建立后立即发送 | `{ taskId, cursor }` | 记录连接已建立；重连后的第二次 `ready` 必须全量刷新 |
| `af.event`（审计权限） | 业务事件 | 完整事件对象（含 `recordId`、`seq`、`type`、`payload`） | 可直接增量更新；未知类型按需刷新 |
| `af.event`（非审计权限） | 业务事件 | `{ taskId, seq }` 占位 | **必须**按 `seq` 重新拉取快照；占位本身不含业务内容 |
| `message.delta` | 助手流式输出 | `{ message }` | 按消息 ID 与 revision 合并，旧 revision 丢弃 |
| `resync` | 服务端广播滞后丢事件 | `{ taskId, cursor, skipped, reason }` | **必须**立即全量拉取快照；`cursor` 仅用于诊断 |
| `keep-alive` | 心跳（axum 默认注释） | 空 | 忽略 |

## 2. 不可协商的规则

1. `seq` 单调递增，任务内唯一；`af.event` 的 `id` 字段即 `seq`，用于 `Last-Event-ID` 重连补齐。
2. 服务端不保证事件不丢失；保证的是**缺口可见**（`resync`）且**状态可重取**。客户端任何时候都不得把"未收到事件"解释为"没有变化"。
3. 非审计权限客户端只接收序号占位，业务内容一律通过快照接口读取。这是权限边界，不是优化选择。
4. 收到 `Lagged` 时服务端发送 `resync`；收到 `Closed` 时流结束，由浏览器重连并按 `Last-Event-ID` 补齐。
5. 审计回放上限为每连接 2000 条且仅审计权限可用；超过上限由客户端通过快照收敛。

## 3. 契约测试

- Rust：`resync_payload` 的字段与语义（`api.rs::event_protocol_tests`）。
- 工作台：`apps/workbench/src/App.tsx` 对 `af.event`、`resync`、`message.delta` 的监听；切换任务时销毁旧连接。
- 端到端：事件洪峰下最终一致（见优化方案验收清单）。
