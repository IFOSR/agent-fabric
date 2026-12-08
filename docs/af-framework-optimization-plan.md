# AF 通用框架优化方案（演示阶段）

## 0. 文档定位

> 实施状态（2026-12-08）：F-01～F-18 全部落地。F-16 已完成模块拆分：`scenario/service`、`real/tool_data`、`api`、`real/execution`、`real/delivery_tools`、`real.rs` 均按职责拆为子模块，单文件生产代码均低于 1,000 行。验证：`cargo test` 618 项通过、`pnpm typecheck`、`pnpm build`、`scripts/check-architecture.py`。

- 目标：让 AF 通用框架在单实例演示环境下**稳定、可观测、可恢复、可维护**，且保持领域中立。
- 范围：`rust/src` 核心运行时、API、持久化、交付/回合通用机制，`apps/workbench` 公共组件，`services/rag` 通用检索服务。
- 不在本期范围：
  - 认证、注册、会话安全、多租户、高可用、独立执行沙箱（按演示阶段要求暂缓）；
  - 任何具体业务领域的知识、规则、模板与报告内容（Credit 等资产不在本文讨论）；
  - 新业务功能。
- 原则：先修框架机制，再动模块结构；先保证演示可靠，再做长期重构；每一项都有可执行的验收标准。

---

## 1. 总体判断

通用框架的基础设计是成立的：场景版本冻结、任务绑定、服务端强制治理、追加式审计、交付确认在写事务内复核。当前需要优化的是**工程实现层面的五个薄弱点**：

| 薄弱点 | 直接后果 |
| --- | --- |
| 执行并发模型 | 多任务互相排队，长操作阻塞全局 |
| DB/IO 与 async 混用 | 慢查询拖垮 SSE、工具调用和健康检查 |
| 事件与恢复语义 | 断线/事件洪峰后界面与状态长期不一致，恢复靠轮询 |
| 交付与回合模型 | 可确认性判定分散，回合归属是近似实现 |
| 边界与工程治理 | 巨型模块、默认值/测试耦合、自动化入口缺失 |

领域资产没有进入核心业务逻辑；核心中残留少量业务默认值、措辞和测试耦合，按第 6 节治理即可，不影响演示。

---

## 2. 优化项总表

优先级定义：P0 = 演示前必须处理；P1 = 演示质量与通用协议；P2 = 长期可维护性。

| ID | 优化项 | 主要位置 | 现状问题 | 目标 |
| --- | --- | --- | --- | --- |
| F-01 | 启动修复容错 | `runtime.rs:56-81`、`134-143` | 任一任务数据异常会让服务启动失败 | 脏数据隔离，服务可用 |
| F-02 | 按任务分片执行锁 | `real/execution.rs:5-11`、`runtime.rs:455-457`、`961-963` | 全局 `lifecycle` 锁串行化所有任务 | 任务级并发，锁内无重 IO |
| F-03 | 异步 DB 访问层 | `api.rs` 44 处直接调用；`db.rs:1331` | 同步 rusqlite 跑在 async 线程 | 统一走 `spawn_blocking`/写线程 |
| F-04 | SSE 缺口重同步 | `api.rs:1911-1962` | `Lagged` 静默丢弃事件 | 客户端收到 `resync` 并收敛 |
| F-05 | 审计写入失败可见 | `real/tool_api.rs:335,357` 等 | `let _ = db.write(...)` 静默失败 | 失败记录并回传降级状态 |
| F-06 | `/api/meta` 探测缓存 | `api.rs:186-196` | 每次请求同步执行 `pi --version` | 启动探测一次，带 TTL |
| F-07 | RAG 健康检查与索引原子性 | `services/rag/store.py:236,270`、`server.py:68` | `/health` 全表扫描；文档更新先删后加 | 增量统计；更新可回滚 |
| F-08 | 上传体积配置一致 | `api.rs:3612-3615` | BodyLimit 32MB 与配置 128MB 冲突 | 由配置统一推导 |
| F-09 | 恢复事件化 | `runtime.rs:36-49` | 20 秒轮询，最坏延迟 20s | 状态变更驱动，轮询兜底 |
| F-10 | 交付可确认性单一判定 | `runtime.rs:537-687`、`snapshot.rs:90-174` | 四处判定口径，入口易漏 | 一个 `DeliveryEligibility` 服务 |
| F-11 | 回合模型正式化 | `goal_completion.rs:5-45`、`delivery_tools.rs:470-540` | 用最新消息 ID 近似回合 | 显式 `turns`/`report_specs` 或正式契约 |
| F-12 | 结构化选项值 | `runtime.rs:424-426`、`real/supervision.rs:39-63` | 服务端匹配中文文本 | 只认稳定 `value` |
| F-13 | 工具注册表集中 | `real/tool_api.rs:100-205`、`real/session.rs:286-312` | 工具清单与策略分散手工维护 | 单张注册表驱动权限与提示 |
| F-14 | 事件协议与契约测试 | `api.rs:1943`、`App.tsx:160-189` | 「收到序号即重取」是隐式约定 | 写入接口文档并测试覆盖 |
| F-15 | 测试入口与 CI 门禁 | `package.json`、`rust/e2e/run_all.sh` | 浏览器回归不在自动入口，无 CI | 一条命令跑核心回归 |
| F-16 | 巨型模块拆分 | `scenario/service.rs`、`real/tool_data.rs`、`api.rs`、`real.rs` | 单文件 3k–5k 行 | 按职责拆分，软上限 1,000 行 |
| F-17 | 领域边界治理 | `real.rs:140-175`、`main.rs:279`、`composition.rs`、共享 UI | 业务默认值、措辞、测试耦合 | 核心保持领域中立 |
| F-18 | 文档状态治理 | `docs/` | 状态与实现漂移，测试数字不一致 | 每份文档标注状态与验证命令 |

---

## 3. P0 专项方案

### F-01 启动修复容错

**问题。** 启动时在单个事务里遍历所有 `REVIEWING` 任务并重验交付（`runtime.rs:56-81`、`134-143`）。任一任务异常都会让 `AppState::new` 失败，服务无法启动。

**方案。**
1. 每个任务独立事务；失败记录任务 ID、异常摘要与时间，继续处理下一个。
2. 失败任务进入隔离状态（可复用 `NEEDS_ATTENTION` 或新增字段），启动后在 UI 与日志中可见。
3. 修复过程移到后台任务，服务先监听端口可用，再逐步完成修复。
4. 增加运维命令：`--check`（只检查不修复）与 `--repair`（显式修复）。

**验收。** 注入一条脏 `REVIEWING` 任务，服务仍能启动；该任务被隔离并产生告警；其余任务状态不变。

### F-02 按任务分片执行锁

**问题。** `RealRuntime.lifecycle` 是进程级 `Mutex<()>`；`spawn_execution` 在锁内做文件写入、数据库读取和子进程启动（`real/execution.rs:5-120`），`mark_stopped`、`prepare_stopped_resume`、审计导出也持同一把锁。多任务并发时互相等待。

**方案。**
1. 改为按 `task_id` 分片锁（固定桶或 `DashMap<String, Arc<Mutex<()>>>`），同一任务仍串行，不同任务互不影响。
2. 锁内只做状态校验与最小状态写入；文件准备、会话目录创建、进程 `spawn` 移到锁外。
3. 采用两阶段启动：`STARTING` 占位（锁内）→ 准备资源（锁外）→ 绑定进程（锁内），失败回写 `FAILED`。
4. 明确并文档化锁顺序：任务锁 → DB 写锁；禁止反向获取。
5. 审计导出等只读长操作不再使用执行锁。

**验收。** 同时启动/停止 10 个任务，控制操作耗时不随任务数线性增长；压力下无死锁；同一任务不会出现两个并发启动。

### F-03 异步 DB 访问层

**问题。** rusqlite 是同步 API，但大量 handler 直接在 async 函数里调用（`api.rs` 44 处，仅 17 处 `spawn_blocking`）。`create_task`（`api.rs:925-1180`）在 async 线程内做快照物化、文件写入和大事务；报告确认、审计导出同理。慢查询会占住 tokio worker，拖慢 SSE、工具调用和健康检查。

**方案。**
1. 在 `Db` 上增加 `read_async` / `write_async`，内部统一 `spawn_blocking`；或使用专用写线程 + channel，避免阻塞 runtime。
2. 所有 handler 禁止直接调用 `state.db.read/write/read_conn/write_conn`；`require_user` 等公共路径一并改造。
3. 大查询保持现有 `view=run/summary` 投影，并给快照、审计、导出增加分页与字段裁剪。
4. 写事务保持短小；文件写入（blob、快照）放在事务外，先写文件后落库，失败可清理。

**验收。** `tokio-console` 下无长任务占用 worker；10 个任务并发时 P99 请求延迟稳定；SSE 心跳不受长查询影响。

### F-04 SSE 缺口重同步

**问题。** 广播 `Lagged` 时直接 `continue`（`api.rs:1950,1958`），不发任何缺口信号；`hub` 容量 4096 被所有任务共享；审计回放上限 2000 且仅审计权限用户可用。事件洪峰下浏览器可能永久错过交付、确认等关键事件。

**方案。**
1. `Lagged` 时发送 `event: resync`，携带当前最新 `seq`；客户端收到后重新拉取快照。
2. 保持 `Last-Event-ID` 重连语义；重连成功后同样触发一次全量刷新。
3. 广播按 `task_id` 分 topic，或在发送前过滤，避免无关任务占用容量。
4. 把「非审计用户只收到序号、收到即重取」写成协议（见 F-14）。

**验收。** 将 channel 容量临时降为 1，制造 1000 条突发事件；客户端最终状态与数据库一致，且无静默丢失。

### F-05 审计写入失败可见

**问题。** 工具完成/失败后的 `tool_calls` 更新与 `tool.completed` / `tool.failed` 审计用 `let _ = state.db.write(...)` 忽略错误（`real/tool_api.rs:335,357`）。数据库繁忙或约束冲突时，Agent 已拿到结果，但审计与工具状态缺失。

**方案。**
1. 消除静默丢弃：至少 `tracing::error!`，并在工具返回体标注 `auditDegraded`。
2. 关键路径（结果提交、交付、确认）采用「业务写 + 事件写」同事务；失败则不向 Agent 返回成功。
3. 增加启动时的一致性检查：`tool_calls` 中 `RUNNING` 超时的记录标记为 `UNKNOWN` 并审计。

**验收。** 人为让审计写入失败，工具返回可识别的降级错误；不存在"成功但无审计"的记录。

### F-06 `/api/meta` 探测缓存

**问题。** 每次请求同步执行 `pi --version`（`api.rs:186-196`），fork/exec 并等待退出；`pi` 挂起时请求也挂起。

**方案。** 启动时探测一次，缓存结果（含版本、时间戳）；提供 TTL 与显式刷新接口；探测本身加超时。`/api/meta` 只读缓存。

**验收。** 连续调用 100 次 `/api/meta` 不产生子进程；`pi` 不可用时接口在 1 秒内返回。

### F-07 RAG 健康检查与索引原子性

**问题。**
- `/health` 调用 `corpus_stats()`，用 `limit(1_000_000)` 把整表读入内存聚合（`store.py:270`、`server.py:68`）。
- 单文档更新先 `delete` 再 `add`（`store.py:236`），中途失败会丢失该文档全部分块。
- 灌库与在线查询没有协调，`--rebuild` 期间可能读到空/半量语料。

**方案。**
1. `/health` 只返回 `ok` 与轻量状态；统计拆到 `/v1/stats`，按需计算或维护增量计数。
2. 文档更新改为「写新版本 → 原子切换」；LanceDB 可用 `merge_insert`，否则按 `doc_id + version` 写入后删除旧版本。
3. 灌库加读写锁或维护 `corpus_version`，查询只读已完成版本；重建使用临时表后切换。
4. Rust 端调用统一超时、错误码与重试策略。

**验收。** 100 万行语料下 `/health` 响应 < 50ms；灌库过程中查询始终返回完整语料；kill 灌库进程后旧语料仍可查。

### F-08 上传体积配置一致

**问题。** 路由层 `DefaultBodyLimit::max(32MB)`（`api.rs:3612-3615`）先于配置 `materials.maxFileBytes`（默认 128MB）生效，配置形同虚设。

**方案。** BodyLimit 从配置推导（预留 multipart 开销），前后端提示共用同一上限；超限返回结构化错误码。

**验收。** 配置 128MB 时可上传 64MB 文件；超过配置值时返回可读错误。

---

## 4. P1 专项方案

### F-09 恢复事件化

**问题。** supervisor 每 20 秒轮询 `supervise_idle_mains`（`runtime.rs:36-49`），任务越多扫描越重，崩溃恢复最坏延迟 20 秒。

**方案。** 执行进入 `IDLE`/`FAILED`/进程退出时投递恢复任务（内存队列 + 持久化 `recovery_operations` 去重）；轮询降频为兜底；恢复操作必须有幂等键与尝试上限。

**验收。** 杀掉主进程后，恢复在秒级发生且只发生一次；轮询关闭时仍能恢复。

### F-10 交付可确认性单一判定

**问题。** 报告「能否确认」同时由 `deliverables.status`、`artifact_versions.meta.requirementVersion`、审计事件位置、`sourceMessageId` 四处判定（`runtime.rs:537-687`、`snapshot.rs:90-174`）。确认、下载、归档、审计导出各自重复校验，新增入口容易漏。

**方案。** 抽出 `DeliveryEligibility`：输入任务、交付、版本、当前需求，输出 `{confirmable, state, reason, chain}`；所有入口只消费该结果；状态转换集中为显式转移表并加属性测试。

**验收。** 四个入口对同一交付给出一致结论；构造失效/替换/跨轮场景，全部按预期拒绝或放行。

### F-11 回合模型正式化

**问题。** 目前用「最新一条用户消息 ID」近似回合（`goal_completion.rs:5`），交付快照绑定 `sourceMessageId`（`delivery_tools.rs:470-540`）。没有 `turns`/`report_specs` 实体，无法表达同轮多报告、新轮引用旧结果；判定依赖消息时间顺序。

**方案（二选一）。**
- A. 落地 `turns` + `report_specs` 与 `turn_id` 归属列，写路径强制当前 OPEN 轮，`sourceMessageId` 保留为兼容列。
- B. 短期不做表结构：把 `sourceMessageId` 近似写成正式契约，补唯一约束、不可变约束和跨轮只读规则，并在文档中明确边界。

建议演示前选 B，演示后按 A 迁移。

**验收。** 同一轮两份报告并存且各有版本链；新轮不改写上一轮任何行；补录消息不会改变回合归属。

### F-12 结构化选项值

**问题。** 服务端用中文字符串判断用户选择（`runtime.rs:424-426` 的「先停止」、`real/supervision.rs:39-63` 的「停止/继续」）。文案、语言或前端调整都会让判断失效。

**方案。** 所有人工请求 options 增加稳定 `value`（如 `stop` / `continue` / `revise`）；服务端只认 `value`，自然语言仅展示；兼容期做旧文本映射并记录告警。

**验收。** 修改展示文案后流程不受影响；非法/缺失 `value` 被拒绝并提示。

### F-13 工具注册表集中

**问题。** 工具白名单、主 Agent 协调工具、业务工具、晚写工具、运行期策略分散在 `handle_tool`（`real/tool_api.rs:100-205`）与 `apply_runtime_tool_policy`（`real/session.rs:286-312`）多处，新增工具需要同步修改多个列表，容易漏权限或漏暴露。

**方案。** 定义一张工具注册表：`id`、`scopes`（main/specialist/builder）、`writes`（是否业务写）、`requires`（权限/阶段）、`promptSection`；权限判断、工具清单、提示词生成全部由注册表派生。

**验收。** 新增一个工具只改注册表一处；越权/阶段限制有表驱动测试。

### F-14 事件协议与契约测试

**问题。** 非审计用户只收到 `{taskId, seq}`（`api.rs:1943`），前端必须"收到即重取"（`App.tsx:160-189`）。这是隐式契约，没有文档与测试，新客户端容易实现错误。

**方案。** 在选择 F-04 方案的同时固定协议：事件类型、是否携带内容、客户端必须执行的动作、重连与 `resync` 语义；用契约测试覆盖「序号事件 → 重取 → 收敛」。

**验收。** 协议文档与实现一致；契约测试覆盖普通用户与审计用户两种权限。

### F-15 测试入口与 CI 门禁

**问题。** `pnpm test` 只运行 `real_prompt_test.sh` 与 `model_verify_test.sh`；`rust/e2e/` 下 20+ 浏览器回归脚本没有自动入口；仓库没有 CI 配置。

**方案。**
1. 保留快速单测入口；新增 `test:browser`（先接执行图、交付、审计、报告确认四类）。
2. CI 顺序：`cargo fmt --check` → `cargo clippy -- -D warnings` → `cargo test` → `pnpm typecheck` → `pnpm build` → `check-architecture.py` → RAG `pytest` → 核心浏览器回归。
3. 浏览器回归统一服务启动/清理与数据目录隔离。

**验收。** 新提交在 CI 中自动跑完上述门禁；任一失败阻止合并。

---

## 5. P2：可维护性

### F-16 巨型模块拆分（已完成）

| 文件 | 非测试行数 | 建议拆分 |
| --- | ---: | --- |
| `scenario/service.rs` | 4,957 | 设置/Provider、场景校验、草稿与差异、应用与发布、来源、连接、导出 |
| `real/tool_data.rs` | 4,159 | 材料读取、表格解析、联网检索、RAG、计算输入、结论提交 |
| `api.rs` | 3,880 | 按资源分组：tasks、delivery、audit、settings、scenario |
| `real.rs` | 3,785 | 运行时装配、进程管理、流式事件、恢复、测试装配分离 |
| `real/delivery_tools.rs` | 3,115 | 交付门槛、装配、版本链、报告渲染 |
| `real/execution.rs` | 3,039 | 进程启动、检查点、压缩、恢复操作 |

拆分原则：先补测试与契约，再纯移动代码；每步保持行为不变；软上限 1,000 行/文件。

实际落地结果：

- `scenario/service.rs` → `settings` / `domain` / `workspace` / `validation` / `drafts` / `revisions` / `agents` / `sources` / `connections` / `helpers` / `phase_one_tests`
- `real/tool_data.rs` → `context_tools` / `coordinator` / `web_tools` / `material_tools` / `rag_tools` / `findings` / `evidence` / `applicability`
- `api.rs` → `internal` / `session` / `settings` / `tasks` / `actions` / `events` / `audit` / `domain` / `scenario` / `verify`
- `real/execution.rs` → `records` / `observation` / `checkpoint` / `recovery` / `resume`
- `real/delivery_tools.rs` → `delivery` / `findings` / `results` / `revalidate` / `submit` / `review` / `preview` / `self_review`
- `real.rs` 的内联测试模块移至 `real/phase_two_tests.rs`

### F-17 领域边界治理

通用框架应保持领域中立。当前存在的耦合与处理：

| 类型 | 位置 | 处理 |
| --- | --- | --- |
| 测试辅助编进发布二进制 | `real.rs:140-175` | 加 `#[cfg(test)]` 或移入测试支持模块 |
| 核心默认指向业务场景 | `main.rs:279` | scaffold 默认改为必填参数或空模板；业务默认只留在 composition/feature |
| 通用消息含业务措辞 | `decision.rs`、`calculation.rs`、`real/calculation_inputs.rs` | 措辞由领域包/适配器注入，核心使用中性表述 |
| 共享 UI 含业务字段 | `apps/workbench/src/Governance.tsx` | 适配器返回统一字段，删除业务专用回退 |

**新增规则（写入 `check-architecture.py`）：** core 源码（排除测试）不得出现 `packages/`、`scenarios/` 字面量；领域回放测试放 `tests/` 并按 feature 标记，保证 `--no-default-features` 可独立验证。

### F-18 文档状态治理

- 每份设计文档头部维护：状态、对应提交、验证命令。
- 测试数量、端点清单等易漂移信息由脚本生成或校验。
- 归档已完成的方案文档，避免"设计完成/已实施"并存。

---

## 6. 实施顺序

| 阶段 | 内容 | 预计 | 依赖 |
| --- | --- | --- | --- |
| 第一阶段 | F-01、F-02、F-03、F-05、F-06、F-08 | 3–5 天 | 无 |
| 第二阶段 | F-04、F-14、F-07、F-09、F-10 | 1–2 周 | F-03 完成 |
| 第三阶段 | F-11、F-12、F-13、F-15 | 1–2 周 | 与第二阶段并行 |
| 第四阶段 | F-16、F-17、F-18 | 持续 | 前三阶段稳定后 |

演示前建议至少完成第一阶段与 F-04；其余按时间安排。

---

## 7. 验收清单

| 场景 | 验证方式 | 通过标准 |
| --- | --- | --- |
| 启动容错 | 注入脏 `REVIEWING` 任务 | 服务启动，脏任务被隔离并告警 |
| 任务并发 | 同时创建/停止 10 个任务 | 无排队叠加、无死锁 |
| 慢查询 | 并发发起快照/审计导出，同时观察 SSE | SSE 心跳正常，P99 稳定 |
| 事件洪峰 | channel 容量降为 1，突发 1000 事件 | 客户端收到 `resync` 并最终一致 |
| 审计可靠性 | 人为让审计写失败 | 工具返回降级错误，无静默断链 |
| 恢复 | 杀掉执行进程 | 秒级恢复且只恢复一次 |
| 交付判定 | 失效/替换/跨轮场景 | 四个入口结论一致 |
| 多轮 | 两轮报告并存 | 各自版本链，互不改写 |
| 上传 | 64MB / 超限文件 | 与配置一致，错误可读 |
| 浏览器回归 | `pnpm test:browser` | 四类核心回归通过 |

---

## 8. 暂缓项（演示阶段不做）

- 认证、注册、会话安全、登录限流；
- 多租户、高可用、独立执行沙箱；
- 具体业务领域的知识、规则、模板与报告内容调整；
- 存储引擎替换（当前单写 SQLite 在单实例演示下可用，先做异步封装即可）。

---

## 9. 关键证据索引

| 主题 | 文件:行 |
| --- | --- |
| 启动修复 | `rust/src/runtime.rs:56-81`、`134-143` |
| 全局执行锁 | `rust/src/real/execution.rs:5-11`、`rust/src/runtime.rs:455-457`、`961-963` |
| 同步 DB 调用 | `rust/src/api.rs:44-66`、`925-1180`；`rust/src/db.rs:1331` |
| SSE 事件循环 | `rust/src/api.rs:1911-1962` |
| 前端事件处理 | `apps/workbench/src/App.tsx:160-189` |
| 审计静默失败 | `rust/src/real/tool_api.rs:335,357` |
| `/api/meta` 探测 | `rust/src/api.rs:186-196` |
| 上传体积 | `rust/src/api.rs:3612-3615` |
| 恢复轮询 | `rust/src/runtime.rs:36-49` |
| 交付确认 | `rust/src/runtime.rs:537-687`、`rust/src/snapshot.rs:90-174` |
| 回合近似 | `rust/src/real/goal_completion.rs:5-45`、`rust/src/real/delivery_tools.rs:470-540` |
| 中文选项判断 | `rust/src/runtime.rs:424-426`、`rust/src/real/supervision.rs:39-63` |
| 工具清单 | `rust/src/real/tool_api.rs:100-205`、`rust/src/real/session.rs:286-312` |
| RAG 健康检查/更新 | `services/rag/store.py:236,270`、`services/rag/server.py:68-84` |
| 测试入口 | `package.json`、`rust/e2e/run_all.sh` |
| 领域边界 | `rust/src/real.rs:140-175`、`rust/src/main.rs:279`、`rust/src/composition.rs` |
