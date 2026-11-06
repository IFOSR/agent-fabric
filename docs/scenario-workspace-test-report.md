# Scenario 工作空间测试报告

> 测试日期：2026-11-06  
> 代码基线：`3150112` + 本轮工作区改动（Rust 单体服务 / React 工作台）  
> 报告范围：`docs/scenario-workspace-design.md`、`docs/scenario-workspace-implementation.md` 首期落地（P0–P4 只读链路）  
> 结论：**首期闭环通过。111 项 E2E 断言 + 2 项重启持久化 + 10 项 Rust 单元/集成测试全部通过；P5 受控代码插件与写操作未启用。**

## 1. 测试目标

从用户视角验证同一条真实链路：

```text
配置模型并验证
  → 空数据目录启动
  → 与 AF 多轮对话（零上传）
  → 可选上传资料 / Skill / 插件
  → 生成草稿、预览、人工修改
  → 绑定预览并原子应用
  → 创建业务任务并绑定固定配置
  → 主/子 Agent 使用任务快照
  → 重启后继续
  → 旧任务不受新配置影响，撤销权限即时生效
```

同时回归原有信贷场景的浏览器、API/SSE、治理和持久化用例，确认没有把已有能力改坏。

## 2. 测试环境

| 项 | 值 |
|---|---|
| 操作系统 | macOS（darwin） |
| 后端 | Rust `af-server`（debug build） |
| 前端 | React + Vite 生产构建 |
| 数据库 | SQLite WAL |
| 自动化浏览器 | Chromium 1228（playwright-core） |
| 场景建设引擎 | 模拟模式：确定性 builder（调用同一 ScenarioService） |
| 真实运行时验证 | 受控 fake `pi` 可执行文件，记录 CLI 参数与 system prompt |
| 模型验证 | 受控 mock OpenAI-compatible HTTP 服务（真实最小 completion） |

说明：模拟 builder 只证明协议、状态机、权限和持久化，不证明模型理解质量；真实 Pi 运行时通过 fake runtime 验证 Prompt/工具/模型装配，模型调用通过受控 HTTP 服务验证。两者分开记录，未把模拟结果包装成真实模型效果。

## 3. 自动化结果总览

执行命令：

```bash
cargo test --manifest-path rust/Cargo.toml
pnpm typecheck
pnpm build
./rust/e2e/run_all.sh
```

| 套件 | 断言数 | 结果 | 日志 |
|---|---:|---|---|
| Rust 单元 / 集成测试 | 10 | PASS | `cargo test` 输出 |
| 浏览器工作台回归（信贷场景） | 18 | PASS | `rust/e2e/logs/browser.log` |
| API / SSE 回归 | 33 | PASS | `rust/e2e/logs/api.log` |
| 无材料路径 | 4 | PASS | `rust/e2e/logs/no-material.log` |
| 公网检索路径 | 3 | PASS | `rust/e2e/logs/web-research.log` |
| **场景工作空间（新）** | **17** | **PASS** | `rust/e2e/logs/scenario.log` |
| **真实运行时 Prompt 装配 + 流式输出/思考（新）** | **14** | **PASS** | `rust/e2e/logs/real-prompt.log` |
| **模型验证 / 就绪拦截（新）** | **5** | **PASS** | `rust/e2e/logs/model-verify.log` |
| 旧场景治理（legacy） | 17 | PASS | `rust/e2e/logs/legacy.log` |
| 重启持久化（任务） | 1 | PASS | `run_all.sh` 输出 |
| **重启持久化（场景工作空间）** | **1** | **PASS** | `run_all.sh` 输出 |

`run_all.sh` 最终摘要：

```text
browser    : PASS
api/sse    : PASS
no-material: PASS
web-search : PASS
scenario   : PASS
real-prompt: PASS
model      : PASS
governance : PASS
persistence: PASS
exit=0
```

截图：`rust/e2e/screenshots/scenario-01…06*.png`。

## 4. 场景工作空间 E2E（17/17）

文件：`rust/e2e/scenario_workspace_test.mjs`  
环境：全新临时数据目录，`AF_SCENARIO_DIR` 指向不存在的目录。

| # | 用户动作 | 观察结果 |
|---:|---|---|
| 1 | 注册并登录客户账户 | 进入工作台 |
| 2 | 未完成场景时创建业务任务 | `409 SCENARIO_NOT_READY`，提示先去业务场景 |
| 3 | 打开设置 | 默认进入“业务场景”，显示“尚未完成业务定义”，无需上传文件 |
| 4 | 输入“我们做设备招投标…” | AF 回复草稿摘要，自动生成技术/商务/合规三个专业角色和交付结构 |
| 5 | 补充报价口径、Markdown、人工确认 | 草稿推进；确认点携带“人工确认”问题；“报价以材料为准”进入不承诺事项 |
| 6 | 点击“预览草稿” | 展示实际 Prompt 正文、工具状态、交付模板 |
| 7 | 人工修改技术 Agent Prompt 并保存 | 草稿更新；diff 记录人工维护字段 `/roles/technical…` |
| 8 | 用旧 seq 再次写入 | `409 SCENARIO_CONFLICT`，后写者不能覆盖 |
| 9 | 预览后继续编辑，再用旧 previewDigest 应用 | `409`，旧预览确认失效 |
| 10 | 重新查看当前预览并点击“确认应用” | 原子应用；`readiness.canCreateBusinessTask=true`，draft 标记 APPLIED |
| 11 | 查看 Agent 设置列表 | 只有 `main / commercial / compliance / technical`，无 AF 内置维护身份 |
| 12 | 直接访问维护任务 | 通过业务任务 API 返回 404，任务列表不出现 |
| 13 | 上传 `tender-spec.md` | 原文保存、文本抽取 READY，37 字可读 |
| 14 | 上传 `SKILL.md` 并绑定给 compliance | Skill 安装 INSTALLED，绑定写入草稿 |
| 15 | 再次应用 | Skill 进入当前生效配置；业务任务快照可回溯 |
| 16 | 创建业务任务 | 成功；任务快照角色包含 technical、compliance、main |
| 17 | 检查浏览器运行期异常 | `pageerror` 为 0 |

补充自动化（`run_all.sh`）：

- 重启场景服务器后使用同一账户登录：`activeRevisionId`、消息数、Skill 数均保留。
- 业务任务重启后仍为 DELIVERED，报告下载 HTTP 200，审计 218 条。

## 5. 真实运行时 Prompt 装配、流式输出与思考过程（14/14）

文件：`rust/e2e/real_prompt_test.sh`  
方法：真实 `af-server` + 真实 Pi 启动链路 + 受控 fake `pi`，记录 `--tools/--provider/--model` 与 `--append-system-prompt` 文件。

| 断言 | 结果 |
|---|---|
| 场景应用成功 | PASS |
| 创建业务任务 | PASS |
| 执行使用任务绑定的 `mock/mock-1` | PASS |
| system prompt 含业务名称“设备投标响应” | PASS |
| system prompt 含任务目标“根据招标文件生成响应” | PASS |
| system prompt 含自动生成的“可用专业角色目录” | PASS |
| system prompt 含 compliance 角色 | PASS |
| system prompt 含绑定 Skill 正文“条款逐条核对” | PASS |
| system prompt 含交付模板“技术响应” | PASS |
| 启动参数包含已授权 AF 工具 | PASS |
| 场景维护对话通过 `/api/scenario/events` 输出 `message.delta` 文本增量 | PASS |
| 思考过程通过 `thinking` 通道增量输出（与正文区分） | PASS |
| 流式完成后推送持久化的 `message.assistant` 事件 | PASS |
| 思考内容随消息持久化，刷新后仍可展开查看 | PASS |

这证明：业务执行读取的是任务快照/有效定义，而不是全局 `state.scenario`；Skill 正文、角色目录、模板和模型绑定真实进入 Pi 上下文。场景维护对话通过 SSE 增量输出，并在完成后以持久消息校准最终内容。

## 6. 模型验证与就绪拦截（5/5）

文件：`rust/e2e/model_verify_test.sh`  
方法：mock OpenAI-compatible 服务，先返回成功，再停止服务返回失败。

| 断言 | 结果 |
|---|---|
| Provider 与 profile 保存成功 | PASS |
| 真实最小 completion 后标记 `VERIFIED` | PASS（latency≈2ms） |
| readiness 报告 `VERIFIED` 及模型名 | PASS |
| 服务不可达时返回 502 且不标记已验证 | PASS |
| 未验证模型阻止业务任务创建，返回 `MODEL_NOT_VERIFIED` | PASS |

覆盖了文档中的“`/models` 成功不代表模型可用”与“模型验证失败保留当前配置”口径。

## 7. Rust 单元 / 集成测试（10/10）

| 测试 | 覆盖点 |
|---|---|
| `scenario_runtime_tests::task_scoped_prompt_and_plugin_call_enforce_bindings` | 任务绑定有效定义；主/子 Prompt；角色目录；Skill 注入；交付模板；插件只读调用；输入 schema 拒绝多余参数；连接撤销后旧任务调用返回 `CONNECTION_REVOKED` |
| `scenario::sources::tests::extracts_utf8_text` | 文本资料抽取 |
| `scenario::sources::tests::rejects_unknown_binary` | 不支持格式明确拒绝 |
| `scenario::tests::parses_template_section_keys` | 模板章节 key |
| `scenario::tests::digest_is_stable_and_content_sensitive` | 内容摘要稳定性 |
| `web::tests::decodes_gbk_html_without_header_charset` | 既有网页解码回归 |
| `api::builder_activity_tests::*` | 4 个状态组合：Pi 进程空闲、运行中、进程丢失、等待确认；防止“已完成仍显示正在处理”回归 |

## 8. 额外受控验证（人工执行，结果已复核）

| 项 | 方法 | 结果 |
|---|---|---|
| 空数据目录启动 | `AF_SCENARIO_DIR=/tmp/none` 启动 | 服务正常；`/api/meta.scenario=null`；readiness=BUILDING/MODEL_REQUIRED |
| 零上传多轮建设 | 浏览器 + API | 两轮对话生成 3 角色、交付模板、确认点；无上传请求 |
| 资料增量合并 | 上传规范后继续对话 | 进入草稿知识（status=suggested），既有对话确认内容不被替换 |
| Skill 进入快照 | 检查任务快照目录 | `snapshots/scn_*/skills/<id>/SKILL.md` 存在；模块化 Prompt 存在 |
| 插件连接 | mock HTTP 服务 | 上传 manifest → NEEDS_CONNECTION → 创建连接 → 验证 VERIFIED → 预览 READY → 撤销后 REVOKED |
| 任务级模型冻结 | 创建任务 A → 切换默认模型 → 创建任务 B | A 冻结 `gpt-6-astra`；B 使用 `model-b`；旧任务不漂移 |
| 场景重启 | 重启后登录 | 修订、消息、资料、Skill 全部保留 |
| 场景维护流式输出 | 真实 Pi RPC delta + 设置页 SSE | 正文与思考过程分通道增量显示；完成后以持久消息替换，重启可恢复 |
| 思考过程展示 | 真实 Pi `thinking_delta` | 设置页用等宽字体、灰底区块显示“正在思考”；完成后折叠为“思考过程”可展开 |
| 连续思考合并 | 历史消息分组 | 工具调用之间连续多个“只有思考、没有正文”的 assistant turn 合并为一个“思考过程 · N 段”；紧跟正文的思考附到正文消息，不再出现连续空思考气泡 |
| 场景维护问题卡 | 真实 Pi `af_ask_user` → 待答请求 | 设置页显示“需要你确认”卡片、A/B/C 选项和补充输入；提交后请求变为 ANSWERED，事实写入 context |
| 重启后卡住恢复 | `stalled` 检测 + `/api/scenario/recover` | 执行进程丢失时不再永久显示“正在处理”；显示“继续上次处理”，并用最近确认事实恢复 |
| 内置 builder 写入链路 | 真实模型 + 修复后的工具授权 | `af.scenario_read → propose(seq=3) → validate(ok) → diff(11 项) → ask_user(确认生效)` 全部成功；问题卡确认后生成 apply 授权并恢复执行 |
| 待答时用户感知 | 检查执行状态 | 执行处于 `WAITING_USER`；界面显示问题卡而不是静默等待 |
| 阅读旧内容不被拉回底部 | Playwright：滚动到中部后由另一页面新增消息 | 场景对话与业务聊天均保持原 scrollTop；显示“有新内容 · 回到最新”；点击后才回到底部 |
| 旧场景迁移 | 既有 `scenarios/bank-credit-research` | 自动导入为唯一当前修订；旧浏览器/API/治理用例全通过 |
| 维护任务隔离 | 首个本地账户注册 | 不再把内部维护任务授予业务列表；业务任务接口返回 404 |

## 9. 测试中发现并修复的问题

| 问题 | 影响 | 修复 |
|---|---|---|
| 首个本地账户注册时继承了所有任务，包括内部维护任务 | 维护任务可能出现在业务任务接口/列表 | 只继承 `kind='business'`；业务任务接口显式拒绝 `scenario_builder` |
| 预览按钮加载后强制切回预览标签 | 用户切换标签会被异步请求拉回，导致控件被卸载/操作失效 | 移除 `openPreview` 内的强制 `setTab`，由入口控制导航 |
| 模型验证在异步 handler 中直接使用 `reqwest::blocking` | runtime drop panic，验证请求崩溃 | 改为 `tokio::task::spawn_blocking`；连接验证同样处理 |
| 添加新 Provider 时默认模型被意外切走 | 已配置的部署模型被新 Provider 覆盖，后续任务被未验证模型阻塞 | 部署侧 profile 也视为已配置，不再自动改默认 |
| 业务创建只要求“有模型配置”，未区分未验证 | 未验证模型也可创建任务 | readiness 要求 `VERIFIED` 或 `DEPLOYMENT`；未验证返回 `MODEL_NOT_VERIFIED` |
| 任务创建读当前有效定义的模型，默认模型变化会影响新任务/旧任务边界不清 | 新旧任务模型漂移 | 任务创建时解析项目默认模型并写入 `tasks.effective_config`；旧任务永远读自己的冻结定义 |
| 资料知识默认标记“已确认” | 上传被误读为用户确认业务规则 | 标记为 `suggested`，应用动作才使其进入生效配置 |
| 旧场景样例材料不在新快照中 | legacy 浏览器/API 回归失败 | 示例材料回退到部署侧 `samples/`（仅开发/演示夹具） |
| 场景维护身份可能出现在 `@` 或委派目标 | 违反“单一内置能力不可见” | 角色投影、`@`、委派、Agent 设置统一排除 `af-*` / builder |
| 插件调用未校验输入 schema 和撤销 | 旧任务可绕过撤销 | 调用时实时检查绑定、连接状态、schema；撤销优先于历史快照 |
| 场景维护对话的 `af_ask_user` 问题卡未在设置页渲染 | AF 实际已创建待答问题并进入 `WAITING_USER`，但用户只看到自己的消息，误以为 AF 没有工作 | `/api/scenario` 返回维护任务的 `requests`；新增 `/api/scenario/requests/{id}/answer`；设置页渲染确认卡、选项与补充输入，并订阅 `request.*` 事件刷新 |
| 服务重启发生在 `ask_user` 等待期间，答完后执行进程已不存在 | 界面永久显示“AF 正在处理”，实际没有任何进程 | 回答/恢复时检测无 live Pi，自动带最近确认事实重新启动；新增 `stalled` 状态和“继续上次处理”入口 |
| 内置 builder 的工具按业务主角色策略取交集，`af.scenario_propose/apply` 被裁掉 | AF 能理解需求但无法写草稿/应用，只能回复“拿到写入工具后…” | 内置 builder 使用固定工具集；业务角色也不再与 `roleTools` 取交集，改为“角色配置的工具 ∩ 平台注册 − 显式禁用”；每次 bootstrap/ensure 校正历史维护执行的 `allowed_tools`；新增 Rust 回归断言 |
| 用户通过问题卡选择“确认生效”后没有生成应用授权 | builder 即使有 apply 工具也会被 `APPLY_AUTHORIZATION_REQUIRED` 拒绝 | 回答“确认/写入/生效”类问题时，为当前草稿 seq/previewDigest 生成服务端授权；恢复流程同样处理；已验证授权记录与执行恢复 |
| 每个只思考、未输出正文的 assistant turn 都渲染成独立“思考过程”气泡 | 连续出现多个空思考卡片，阅读噪音大 | 前端按连续消息分组：连续 thinking-only 合并为一个“思考过程 · N 段”，其后紧跟正文时并入正文消息；后端消息与审计仍逐条保留 |
| Pi RPC 进程在空闲时仍存活，被误判为“正在处理” | 已处理完成后仍永久显示“AF 正在处理…” | 工作状态改为看 `run_state`：只有 `RUNNING/STARTING/WAITING_USER` 才算处理中；`IDLE` 即使进程存活也不显示；新增 4 个 Rust 状态回归测试 |

## 10. 未覆盖与限制（必须明确）

1. **P5 未实现**：独立代码执行器、依赖安装、写操作授权/幂等/未知结果核对、操作系统级隔离。代码插件上传会明确拒绝，不显示为可用。
2. **扩展包格式**：仅支持单个 `SKILL.md` 与插件 manifest JSON；`.zip`、DOCX/XLSX 未实现，返回明确 unsupported。
3. **插件授权粒度**：`connection_grants` 表已建立，但首期调用条件是“草稿已绑定 + 连接已验证 + 未撤销”，尚未提供按角色/操作细分的授权 UI。
4. **凭据备份**：普通备份不包含 `secrets/`；恢复连接凭据需要单独的安全备份流程（尚未演练）。
5. **真实模型理解质量**：本轮使用受控 mock / fake runtime 验证协议与装配；不同供应商真实模型的业务理解效果需要部署侧凭据验收。
6. **多租户**：仍为单部署实例／单数据目录对应一个客户空间；未实现租户隔离。
7. **扫描 PDF/OCR**：明确提示缺口，不做伪装成功。

## 11. 复现方式

```bash
# 1. 静态检查与单元测试
cargo test --manifest-path rust/Cargo.toml
pnpm typecheck
pnpm build

# 2. 完整 E2E（自动启动 3 个隔离服务 + 1 个真实运行时 fake Pi）
./rust/e2e/run_all.sh

# 3. 单独跑场景工作空间
AF_PI_MODE=simulated AF_SCENARIO_DIR=/tmp/none \
  ./rust/target/debug/af-server --data-dir /tmp/af-scenario-test --port 8933 &
AF_BASE_URL=http://127.0.0.1:8933 \
  node rust/e2e/scenario_workspace_test.mjs
```

产物：

- 测试日志：`rust/e2e/logs/{browser,api,no-material,web-research,scenario,real-prompt,model-verify,legacy}.log`
- 场景测试结构化结果：`rust/e2e/screenshots/scenario-results.json`
- 截图：`rust/e2e/screenshots/scenario-01-login.png` … `scenario-06-business-task.png`

## 12. 验收结论

- 业务角色配置的工具是运行时权威来源；平台只做注册/可用性校验，部署侧仅保留显式 `disabledTools` 紧急禁用，不再静默裁剪角色工具。
- 用户可以从空数据目录、零上传开始，仅靠对话完成业务定义、角色、Prompt、Skill 绑定和交付模板，并预览、修改、确认应用。
- 聊天区贴底时自动跟随；用户上翻阅读后，新消息和流式内容不会把视野拉回底部，只有回到底部或点击“回到最新”才恢复跟随。
- 用户始终只有一个固定 Scenario 身份；没有场景选择/切换入口；AF 内置维护身份不出现在业务角色、`@`、委派或 Agent 设置中。
- 表单与对话共用同一配置服务；应用是原子的，预览/草稿不生效，过期确认和并发写入被拒绝。
- 新任务绑定完整有效定义，旧任务不因当前配置或全局模型变化而漂移；撤销连接会即时阻断旧任务的新调用。
- 场景资料、Skill、只读插件连接均可上传、解析、绑定并真实进入执行上下文；未就绪状态不会被伪装成可用。
- 原有信贷场景的浏览器、API/SSE、治理、公网检索、无材料路径和重启持久化全部通过，没有发现回归。

首期目标（P0–P4 只读链路）达成。P5（受控代码插件、写操作、企业级隔离与完整备份恢复演练）仍需后续阶段实施。
