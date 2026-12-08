# Agent Fabric 用户视角端到端验证（2026-12-08）

本次验证不修改仓库代码，只从业务用户/复核人的真实操作路径出发，覆盖登录、任务、材料、执行、交付、审计、业务场景与权限边界。所有脚本、截图和原始记录都在本目录，可复核。

> **2026-12-08 晚更新**：第一轮报告的问题已在现场实例修复并完成第二轮复测，见
> [`../e2e-user-journey-r2/README.md`](../e2e-user-journey-r2/README.md)。
> P0、UI-01、UI-02、MAT-01、REL-01、OBS-01 复测通过；`ACCESS-01` 需更正为
> “授权接口要求内部用户 ID，第一轮传登录名属测试输入错误；仍缺少协作授权界面”。

## 一句话结论（第一轮、修复前）

- **第一轮验证时，工作区构建（`127.0.0.1:8901`）无法创建任何任务**：`rust/src/api/tasks.rs` 的 3 条 SQL 把列名 `task_id` 误写成 Rust 变量名 `task_id_for_write`，接口返回 500，新建任务对话框直接报错。这是 P0 阻断问题，详见[发现 1](#发现-1p0当前构建无法创建任务)。
- 当时在仅修正这 3 处列名的隔离副本上（`127.0.0.1:8931`，仓库代码未动），8 组用户旅程共 **77 项检查**：74 项直接通过，3 项以“已知问题”记录；累计发现 6 个问题（1 个 P0、1 个 P1、1 个 P2、3 个 P3）+ 1 个口径观察。
- 主要流程（登录、隔离、材料、两轮真实问答、报告下载与审计导出、场景版本、停止/继续、删除）可用；最需要优先处理的是 P0 建任务错误，以及 P1 的轻量问题被规划成完整报告、反复校验重试导致约 30 分钟才交付。

## 验证环境

| 环境 | 用途 | 说明 |
| --- | --- | --- |
| `http://127.0.0.1:8901` | 复现问题 | 工作区当前代码的 debug 构建；只做只读检查，未写入业务数据 |
| `http://127.0.0.1:8931` | 全流程验证 | 工作区代码的临时副本 `/tmp/af-e2e-fix`；**仅**把 `rust/src/api/tasks.rs` 中 3 处错误列名改回 `task_id`，其余未动；数据为 `var-rust` 的一致性快照 |

- 模型：`deepseek-flash`，Pi host 凭据，真实调用；未使用模拟引擎或 mock 模型。
- 浏览器：Google Chrome headless + 已安装的 `playwright-core`；视口 1440×1000；SSE 为真实 `EventSource`。
- 账号：`e2e_qa_1208`（负责人）、`e2e_qa_b_1208`（第二同事，本地注册）、`user_manager`（历史任务复核人，通过 `allowDevLogin` 的 userId 登录）、`user_outsider`（配置的无权限用户）。
- 详细环境记录：[`artifacts/environment.txt`](./artifacts/environment.txt)。

> 为什么用副本：P0 阻断导致“真实模型 + 任务”路径在当前构建上无法开始。为了继续验证其余功能，只能在副本里修掉 3 个字符级列名错误；问题本身仍按现场构建记录，仓库文件没有改动。

## 用例设计与结果总览

| 用例 | 用户故事 | 覆盖点 | 检查 | 结果 | 证据 |
| --- | --- | --- | --- | --- | --- |
| 01 登录与账户 | 新同事第一次进入系统 | 登录页、错误密码、注册校验、重复用户名、注册后进入、刷新保持、退出 | 12 | 11 通过，1 个已知问题（UI-01） | [`case01-02-auth-permission.json`](./artifacts/case01-02-auth-permission.json) |
| 02 权限与共享 | 两个同事互不越权；负责人给外部复核人只读权限 | 任务列表隔离、直链拒绝、显式授权、只读用户不能发言、英文报错 | 10 | 9 通过，2 个问题（ACCESS-01、UI-02） | [`case02-access-control.json`](./artifacts/case02-access-control.json) |
| 03 材料 | 用户上传原件、重复上传、预览、下载核对 | 重复上传幂等、PDF、文本预览、摘要一致、空文件/缺文件 | 7 | 6 通过，1 个问题（MAT-01） | [`case03-materials.json`](./artifacts/case03-materials.json) |
| 04 真实两轮问答 | 用户提问“核心业务”，再追问“主要风险” | 建任务、上传 PDF、执行图、交付、追问上下文、刷新、静置不重复交付 | 10 | 全部通过（首轮 114s，追问 179s） | [`case04-live-qa-verified.json`](./artifacts/case04-live-qa-verified.json) |
| 05/07 报告与审计 | 复核人打开历史报告，下载两种格式并导出审计包 | 报告 MD/PDF、摘要一致、材料页、审计概览、导出清单完整性、失效版本拒绝确认 | 13 | 全部通过 | [`case05-07-report-audit.json`](./artifacts/case05-07-report-audit.json) |
| 06 业务场景 | 场景维护者核对知识规则与历史版本 | 7 章节、来源、54 个版本、版本差异、按历史版本建任务、草稿校验且不保存 | 10 | 全部通过 | [`case06-scenario-settings.json`](./artifacts/case06-scenario-settings.json) |
| 08 可靠性与停止/继续 | 长耗时任务被用户停止，再继续 | 30 分钟长耗时记录、停止、静置无新消息、拒绝新消息、继续后恢复推进、再次停止 | 9 | 全部通过，1 个问题（REL-01） | [`case08-reliability.json`](./artifacts/case08-reliability.json) |
| 09 删除 | 用户删除一个不再需要的任务 | 二次确认、列表消失、其他任务不受影响、API 404、不再接受消息 | 6 | 全部通过 | [`case09-deletion.json`](./artifacts/case09-deletion.json) |

合计 **77 项检查**：74 项一次达到预期，3 项按已知问题记录（UI-01、ACCESS-01、MAT-01）。

## 发现的问题

### 发现 1（P0）当前构建无法创建任务

现场实例 `8901` 上，无论从界面还是 API，创建任务都返回 500：

```text
POST /api/tasks
500 {"code":"INTERNAL","message":"table agent_sessions has no column named task_id_for_write"}
```

界面表现见 `screenshots/live-task-create-bug.png`：新建任务对话框输入名称后点击“创建任务”，顶部红条显示同一错误，任务没有创建。

- **位置**：未提交的拆分文件 `rust/src/api/tasks.rs`（当前工作区构建使用它），第 215、221、234 行：
  - `INSERT INTO agent_sessions (id,task_id_for_write,...)`
  - `INSERT INTO executions (id,task_id_for_write,...)`
  - `INSERT OR IGNORE INTO task_access (task_id_for_write,...)`
- **根因**：SQL 列名被替换成了同名 Rust 变量 `task_id_for_write`。数据库实际列名是 `task_id`（`pragma table_info(agent_sessions)` 已核对）。
- **对照**：HEAD 的 `rust/src/api.rs` 同一语句使用的是 `(id,task_id,...)`；这是 F-16 api 拆分时引入的复制错误。
- **影响**：任务、材料、执行、交付、审计的**所有**新业务入口被阻断；读取历史任务不受影响（已单独验证，见 `artifacts/live-instance-readonly.json`）。
- **证据**：`artifacts/live-task-create-bug.txt`。
- **修复建议**：把 3 处 SQL 列名改为 `task_id`，并增加一个“创建任务后能读到 agent_sessions/executions/task_access”的回归测试；这是本次唯一需要立即处理的阻断项。

### 发现 2（P1）轻量事实问题被规划为完整报告，反复校验重试约 30 分钟才交付

同一天两次运行同一个问题“隆基绿能的核心业务是什么？请用 3 句话概括。”：

| 运行 | 任务 | 结果 | 耗时 |
| --- | --- | --- | --- |
| 第一次 | `task_8dc379653a38` | 正常答案交付，两轮追问均成功 | 首轮 114s，追问 179s |
| 第二次 | `task_2073a14bffdc` | 先规划为完整模块（单节点），提交反复被 claim/引用校验拒绝，最终仍以 answer 交付 | **约 1797s（30 分钟）** |

- **证据**：`artifacts/case08-stuck-task-snapshot.json`、`artifacts/case08-server-log.txt`、`screenshots/rel-01-stuck-graph.png`、`screenshots/rel-01-stuck-chat.png`。
- **典型错误链**：节点没有任务标准 → 派发失败；`findingRefs` 未通过校验；单位/摘录不一致；`allowedLiterals` 类型或格式不合法（例如把日期 `2025-12-31` 当作 time 提交）→ 反复重试。
- **影响**：用户侧表现为长时间“思考/处理中”，没有明确的“受阻原因/下一步”提示；同类问题结果不可预期（有时 2 分钟，有时 30 分钟）。
- **建议**：轻量问答不应进入完整报告模块流；把“无任务标准”“引用校验失败”“allowedLiterals 格式”转成可见的受阻提示与可恢复动作，而不是仅在后端日志记录。

### 发现 3（P2，第二轮已更正）任务协作授权无法授予本地注册同事

> 第二轮复测更正：接口现在接受本地注册用户的内部 ID。第一轮复现时传的是登录名，
> 因此返回 404 属于测试输入错误；用内部 ID 授权已通过。仍然缺少面向用户的共享入口。
> 详见 [`../e2e-user-journey-r2/README.md`](../e2e-user-journey-r2/README.md)。


负责人可以显式授权配置用户（如 `user_outsider`），但把任务授予本地注册的同事 `e2e_qa_b_1208` 会返回：

```text
404 {"code":"NOT_FOUND","message":"unknown user"}
```

- **原因**：`grant_access` 只允许 `config.users` 中的用户，而界面允许注册本地账户；界面文案又提示“有任务操作权限的协作者也可确认”。
- **影响**：单机部署下无法把任务交给另一位本地同事复核，协作路径与文案不一致。
- **证据**：`artifacts/case02-access-control.json` 中的 `ACCESS-01`。

### 发现 4（P3）切换登录/注册后旧错误提示未清空

在登录页输错密码后切到“注册”，顶部仍显示上次的“用户名或密码不正确”。重复注册已有用户名时错误会正确更新，但旧错误在切换时没有清除，容易让人误以为注册失败原因就是密码问题。

- 证据：`artifacts/case01-02-auth-permission.json` 中的 `UI-01`。

### 发现 5（P3）无任务权限时界面直接显示英文服务端错误

同事用直链打开负责人的任务时，页面显示 `no access to this task`（英文内部 message），而不是中文业务提示“你没有此任务的访问权限”。

- 证据：`screenshots/case02-01-colleague-denied.png`、`UI-02`。

### 发现 6（P3）空文件被接受为材料

0 字节文件通过上传接口被登记为材料版本（`size: 0`，`digest: e3b0c44…`），后续读取必然失败，用户也没有“文件为空”的即时提示。

- 证据：`artifacts/case03-materials.json` 中的 `MAT-01`。

### 观察（非缺陷）：已交付任务的完成信息仍列出未规划模块

两轮问答任务均返回 `completion.state=DELIVERED`、`taskStatus=DELIVERED`，但 `blockers` 里仍有 7 条 `MODULE_NOT_PLANNED`（subject/industry/...）。如果这是 answer 表单的预期行为，建议把 `blockers` 改名为“未规划模块/可选模块”，或仅在文档交付时填充，避免 API/界面读者误判任务尚未完成。

## 各用例的实际过程

### 01 登录与账户

1. 未登录访问 `/` 显示登录页，不泄露任务数据。
2. 错误密码停留在登录页，提示“用户名或密码不正确”。
3. 注册表单前端拦截过短用户名/密码；后端对重复用户名返回“这个用户名已经被注册”。
4. 注册 `e2e_qa_b_1208` 后直接进入工作台，侧栏显示“第二验证员”。
5. 刷新仍保持登录；退出后刷新仍在登录页。
6. 会话任务列表为空，证明新同事看不到其他账户任务。

### 02 权限与共享

1. 同事 `e2e_qa_b_1208` 的 `/api/session` 任务列表为空；直接 `GET` 负责人任务返回 403。
2. 同事用 `?task=` 直链打开，界面显示拒绝提示（但为英文，见 UI-02）。
3. 负责人用 `POST /api/tasks/{id}/access` 授予 `user_outsider` `view,audit`，授权成功。
4. `user_outsider` 用 dev-login 建立会话后可读取该任务，但 `POST /messages` 返回 403；界面“发送”按钮禁用并显示只读提示。
5. 尝试把任务授权给本地注册同事，返回 404 unknown user（见 ACCESS-01）。

### 03 材料

1. 新建任务后上传同一文本文件两次：材料列表只有 1 个材料、1 个版本，说明按 `clientMaterialId` 幂等。
2. 上传 1.3MB PDF，材料页显示“用户提供/C 级来源/第 1 版/1.3 MB”。
3. 打开文本材料，点击“预览本版原件”看到原文；点击“下载本版原件”，下载文件 147 字节，sha256 与材料版本 digest 完全一致。
4. 0 字节文件被接受（MAT-01）；缺少 `file` 字段的真实 multipart 请求返回 400 `multipart file field is required`。

### 04 真实两轮问答（核心端到端）

任务 `task_8dc379653a38`：

1. 从“新建任务”对话框创建，显示“当前业务场景 · rev-3a7384547bd1e1eb / 创建后版本固定”。
2. 通过对话输入框上传信用评价报告 PDF，提示“已上传 1 份材料”。
3. 发送“隆基绿能的核心业务是什么？请用 3 句话概括。”，执行图出现“核心业务事实取证与概括”，公司分析 Agent 执行、主 Agent 验收。
4. 首轮 114 秒交付，答案保留收入占比（组件 85.18%、硅片 9.30%、电站 3.05%、其他 2.48%）。
5. 同一任务追问“它面临的主要风险有哪些？再简要列 3 条。”，上下文正确衔接，第二轮 179 秒交付三条风险。
6. 执行图有 2 个计划节点；交付与依据显示 2 份成果；审计页可追溯。
7. 刷新后状态仍为 DELIVERED，51 条消息不变；静置 60 秒无重复交付、无重建。
8. 首轮运行时的轮询脚本曾把上一轮的 DELIVERED 误判为新一轮完成（148ms），这是测试脚本的竞态，不是产品状态错误；本用例改用消息时间戳计算真实耗时，并在 20 秒静默窗口后才认定交付。

### 05/07 报告与审计

任务 `task_22e8da01b500`（历史复核中任务）：

1. 复核人打开任务，执行图含 8 个节点。
2. 交付与依据显示报告成果、版本、复核状态。
3. 从“下载成果”选择“原生 Markdown”：34,175 字节，sha256 `19c090d1…` 与报告版本 digest 完全一致。
4. 选择 PDF：1,564,636 字节，文件头 `%PDF-`。
5. 材料页显示 112 份任务材料、68 份被成果采用。
6. 审计页导出完整审计包：140 个文件，`filesComplete: true`，无缺失/摘要不一致；清单与 `messages.json`（1.2MB）均可下载。
7. 用不存在的报告版本调用确认接口，返回 409 `VERSION_CONFLICT`“报告版本不存在”，未写入状态。

### 06 业务场景

1. 设置 → 业务场景显示 37 条知识、76 条规则、0 项待确认来源；提示“更新只用于新任务，已有任务保留原版本”。
2. 7 个章节，每章显示负责角色、知识依据、检查规则、验收要求。
3. 原始资料页可看来源状态与摘要入口。
4. 版本历史 54 个版本；选中历史版本后展示业务定义、执行角色、相对上一版本差异。
5. 点击“按此版本新建任务”，弹窗显示“指定业务场景 · rev-xxx”“任务将固定使用这个历史版本”，随后取消，没有创建任务。
6. 创建草稿并调用校验：`ok: true`、无 issue；校验前后当前生效版本都是 `rev_3a7384547bd1e1eb`，说明“仅校验不保存”不会改动生产版本。

### 08 可靠性与停止/继续

第一部分是发现 2 的长耗时任务（`task_2073a14bffdc`，约 30 分钟）。第二部分新任务 `task_36c6039ec358`：

1. 发送“请生成隆基绿能2025年信用评价报告…”，任务进入 ACTIVE 并生成计划。
2. 点击“停止”，进入 STOPPED；20 秒内消息数保持 1 条不变。
3. 停止后 `POST /messages` 返回 409 `STOPPED`。
4. 点击“继续任务”，状态回到 ACTIVE；30 秒内消息由 1 增至 5，执行恢复推进。
5. 再次停止，稳定在 STOPPED。

### 09 删除

1. 新建“E2E删除验证”任务，列表可见。
2. 点击删除，弹出二次确认“删除后任务、对话、报告、材料和审计记录都会被永久删除，确认删除？”。
3. 确认后任务从列表消失，总数 6→5，其他任务不受影响。
4. `GET /api/tasks/{id}` 返回 404 `task not found`；再发消息也返回 404。

## 未覆盖与限制

- 报告**成功确认**路径未执行（只验证了失效版本被拒绝、复核入口可见）；确认会改变历史任务状态，留在副本中未做破坏性验证。
- 业务场景只做了“草稿校验”，没有执行“保存新版本”与“应用”；避免污染当前生效版本。草稿仍留在隔离副本中。
- 未覆盖多用户并发、服务重启恢复、移动端布局、超大文件（>128MB）、真实外部检索（配置 `web.enabled=false`）。
- 真实模型只有 `deepseek-flash` 一个；REL-01 的触发与模型规划差异有关，不能证明其他模型同样表现。
- 副本只修正了 3 处 SQL 列名；因此除“创建任务”外的结果可以视为当前工作区功能的验证，但**不能**把副本结果当作现场构建整体通过。
- 现场实例只做了读取验证（历史任务、交付、报告下载、审计），没有创建任务或改变任何业务状态。

## 复现方式

```bash
# 1) 现场问题（只读）
curl -s -b /tmp/cookie -X POST http://127.0.0.1:8901/api/tasks \
  -H 'origin: http://127.0.0.1:8901' -H 'content-type: application/json' \
  -d '{"title":"probe","goal":"probe"}'

# 2) 隔离副本
rsync -a --exclude var-rust --exclude var --exclude target --exclude node_modules \
  --exclude .git --exclude '*.pdf' ./ /tmp/af-e2e-fix/
# 仅修正 rust/src/api/tasks.rs 中 3 处 task_id_for_write -> task_id
cd /tmp/af-e2e-fix/rust && cargo build
./rust/target/debug/af-server --config deploy/af.config.yaml \
  --data-dir /tmp/af-e2e-data --port 8931

# 3) 执行用例（在仓库根目录）
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case01_auth_permission.mjs
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case02_access_control.mjs
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case03_materials.mjs
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case04_verify_delivered.mjs
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case05_report_audit.mjs
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case06_scenario_settings.mjs
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case08_stop_resume.mjs
AF_BASE_URL=http://127.0.0.1:8931 node docs/validation/2026-12-08/e2e-user-journey/scripts/case09_deletion.mjs
```

`case04_live_qa.mjs` 是发起真实两轮问答的脚本，依赖实际模型与新的任务，未在最终清单中作为通过依据；第一次运行的轮询记录保留在 `artifacts/case04-attempt1-polling.json`，第二次运行保留在 `artifacts/case04-attempt2-stuck.json`，即 REL-01 的 30 分钟任务。

脚本使用环境变量：

- `AF_BASE_URL`：服务地址（默认 `http://127.0.0.1:8901`）
- `AF_USER` / `AF_PASSWORD`：负责人（默认 `e2e_qa_1208` / `e2e-pass-1208`）
- `AF_USER_B` / `AF_PASSWORD_B`：第二同事（默认 `e2e_qa_b_1208` / `e2e-pass-b-1208`）
- `AF_PLAYWRIGHT_MODULE`、`AF_CHROME`：复用本机浏览器与 playwright-core
- `AF_STABILITY_MS`：静置窗口（默认 60–90 秒）

## 文件清单

```text
README.md                         本文档
scripts/lib.mjs                   登录/截图/API 等公共方法
scripts/case01_auth_permission.mjs
scripts/case02_access_control.mjs
scripts/case03_materials.mjs
scripts/case04_live_qa.mjs        真实两轮问答发起脚本（保留）
scripts/case04_verify_delivered.mjs
scripts/case05_report_audit.mjs
scripts/case06_scenario_settings.mjs
scripts/case08_stop_resume.mjs
scripts/case09_deletion.mjs
artifacts/*.json                  每项检查的原始结果
artifacts/case05-report.md/.pdf   实际下载的报告
artifacts/case08-*.json/.txt      REL-01 的任务快照与服务端错误链
artifacts/live-task-create-bug.txt、live-instance-readonly.json
artifacts/environment.txt、validation-env-patch.diff（隔离副本相对仓库的唯一差异）
screenshots/*.png                 关键界面
```

本次只新增了本目录下的验证文档、脚本与截图；仓库运行时代码、场景资产和现场数据库均未修改。全流程验证使用隔离副本与数据快照，现场实例只做读取检查。
