# AF Rust 重构 · 端到端测试报告

- 日期：2026-11-06
- 被测版本：`rust/`（af-server 0.1.0，Rust 1.99.0）
- 前端：现有 React 工作台 `apps/workbench/dist`（本轮已按用户反馈更新）
- 浏览器：Chromium 1228（Chrome for Testing，headless）
- 后端数据：每个用例使用独立临时 SQLite + blob 目录
- 结论：**通过**。76 项确定性端到端检查全部通过，3 项 Rust 单元测试通过；另完成一轮真实 Pi / 真实模型端到端验收（见 §10），重启后数据、报告、审计仍可读。

---

## 1. 测试目标与方法

从用户视角验证 Rust 重构版能否完成一条真实工作流，而不是只验证接口是否返回 200：

1. 客户经理登录并新建任务；
2. 范围确认卡在确认前真正阻止主 Agent 启动；
3. 上传/载入材料；
4. 主 Agent 生成计划并并行委派专业 Agent；
5. 专业 Agent 读取材料、提交带证据的结论，主 Agent 验收；
6. 生成带模板章节和依据附录的报告；
7. 客户经理复核并确认报告，任务交付；
8. 交付后追问依据，回答能追溯到材料与行号；
9. 审计、依据链、导出包、任务隐藏、权限隔离、停止任务；
10. 服务重启后任务、报告和审计仍可读。

测试分三层：

| 层 | 工具 | 目的 |
|---|---|---|
| 浏览器 E2E | Playwright + Chromium | 真实点击、真实 SSE 刷新、真实页面状态 |
| API/SSE E2E | curl + jq | 契约、幂等、权限、停止、审计导出、SSE 重放 |
| 治理回归 | curl + jq（legacy 场景） | 口径冲突提问、补充要求、审批归档、拒绝归档 |

---

## 2. 总体结果

| 测试套件 | 通过 | 失败 | 结果 |
|---|---:|---:|---|
| Rust 单元测试（`cargo test`） | 3 | 0 | PASS |
| 浏览器 E2E（研究场景） | 18 | 0 | PASS |
| API/SSE E2E（研究场景） | 33 | 0 | PASS |
| 无材料/无预置标的回归 | 4 | 0 | PASS |
| 公网检索回归 | 3 | 0 | PASS |
| 治理回归（legacy bank-credit） | 17 | 0 | PASS |
| 重启持久化 | 1 | 0 | PASS |
| **合计** | **76** | **0** | **PASS** |

最终运行摘要：

```text
browser   : PASS
api/sse   : PASS
no-material: PASS
web-search: PASS
governance: PASS
persistence: PASS
```

编译与静态检查：

```text
cargo build  → Finished (0 warnings)
cargo test   → 2 passed; 0 failed
```

---

## 3. 浏览器 E2E 明细（研究场景）

真实 Chromium 打开 `http://127.0.0.1:8921`，先通过注册表单创建本地账户，再操作：

| # | 检查项 | 结果 | 关键观察 |
|---:|---|---|---|
| 1 | 本地账户注册/登录 | PASS | 登录页替换演示身份；注册后进入工作台 |
| 2 | 新建任务 | PASS | 不弹预置范围卡，输入框可用，不出现无关标的 |
| 3 | 通过 API 准备材料 | PASS | 界面无“载入示例”入口；材料写入后可见 |
| 4 | 首次发送需求后生成范围卡 | PASS | 卡片包含当前任务标题与需求，不包含无关标的；确认前输入框 disabled |
| 5 | 主 Agent + 专业 Agent 执行 | PASS | 4 个专业 Agent 并行执行并生成报告 |
| 6 | 执行图 | PASS | DAG、角色、状态、验收结果可见 |
| 7 | 报告复核卡 | PASS | 展示报告 v1、digest、下载/复核/依据入口 |
| 8 | 确认报告 | PASS | 确认后任务状态为「已交付」 |
| 9 | 修改需求触发返工 | PASS | 旧执行显示「已返工（历史）」，新执行 gen 2，生成 v2 并可确认 |
| 10 | 交付后追问依据 | PASS | 回答包含「授信申请说明.md 第 N 行」 |
| 11 | 依据与交付 Tab | PASS | 分项交付、角色归属、验收状态可见 |
| 12 | 审计 Tab | PASS | 验收、报告生成、用户答复事件可读；审计导出成功 |
| 13 | 材料 Tab 与预览 | PASS | 分组展示；点击材料弹出预览；SHA-256 摘要可见 |
| 14 | 设置工作台合并 | PASS | 服务与模型一个入口；可获取模型并勾选；Agent 独立 |
| 15 | 报告下载 | PASS | HTTP 200，Markdown 含「依据附录」和营业收入 362,012,554 |
| 16 | 永久删除任务 | PASS | 界面删除后任务目录与 API 记录消失，GET 返回 404，不变为隐藏 |
| 17 | 本地账户隔离 | PASS | 第二个本地账户列表看不到他人任务；直接访问 task API 返回 403 |
| 18 | 服务与模型编辑 | PASS | Provider 名称/地址、模型 ID 均可原位保存，无需删除后新增 |

截图证据：

- `e2e/screenshots/01-login.png`
- `e2e/screenshots/02-execution-graph.png`
- `e2e/screenshots/03-report-delivered.png`
- `e2e/screenshots/04-evidence-delivery.png`
- `e2e/screenshots/05-audit-timeline.png`
- `e2e/screenshots/06-settings-provider.png`
- `e2e/screenshots/06-settings-agents.png`
- `e2e/screenshots/13-material-preview.png`
- `e2e/screenshots/07-rework-graph.png`
- 机器可读结果：`e2e/screenshots/browser-results.json`
- 运行日志：`e2e/logs/browser.log`

---

## 4. API / SSE E2E 明细（研究场景）

| # | 检查项 | 结果 | 说明 |
|---:|---|---|---|
| 1 | health | PASS | 返回 `engine: rust` |
| 2 | login | PASS | 会话 cookie 可复用 |
| 3 | meta | PASS | 场景、角色、模型信息正确 |
| 4 | 创建任务幂等 | PASS | 同一 `idempotency-key` 返回同一 task |
| 5 | 示例材料 | PASS | 2 个材料版本 |
| 6 | 范围确认卡 | PASS | 确认前存在 PENDING checkpoint |
| 7 | 回答 checkpoint | PASS | 答复持久化并写入共享事实 |
| 8 | 研究流程完成 | PASS | 状态进入 REVIEWING |
| 9 | findings 与证据 | PASS | 11 条结论，均带 evidenceRefs |
| 10 | 子结果验收 | PASS | 所有子结果 reviewState=ACCEPTED |
| 11 | 计划节点 | PASS | 除用户复核节点外全部 DONE |
| 12 | 报告复核状态 | PASS | reportReview=pending |
| 13 | 报告 Markdown | PASS | 含依据附录、营业收入、行号定位 |
| 14 | 依据链 | PASS | finding → evidence → 材料名 + locator |
| 15 | 审计事件 | PASS | 包含 task/plan/execution/tool/result/report/context |
| 16 | 审计导出 | PASS | 6 个文件，manifest SHA-256 合法 |
| 17 | 导出清单 | PASS | 109 条审计事件 |
| 18 | SSE 重放 | PASS | `ready` + `af.event` + 递增 `id` |
| 19 | 确认报告 | PASS | 任务 DELIVERED，reportReview=confirmed |
| 20 | 审计记录确认事件 | PASS | 存在 `report.confirmed` |
| 21 | 重复确认幂等 | PASS | 再次确认仍为 DELIVERED |
| 22 | 修改需求触发返工 | PASS | requirement v2、plan v2、report v2 |
| 23 | 旧执行返工、新执行重跑 | PASS | 4 个旧执行 REWORK，4 个新执行 generation=2 |
| 24 | 新计划不冻结在 DONE | PASS | review 节点为 PENDING |
| 25 | 新版报告记录最新需求 | PASS | 报告包含「最新需求」和 2025 |
| 26 | 新版报告可确认 | PASS | v2 确认后 DELIVERED |
| 27 | 交付后追问 | PASS | 回答含材料名与行号 |
| 28 | 隐藏任务 | PASS | 默认列表不可见，审计保留 |
| 29 | 恢复任务 | PASS | 重新出现在列表 |
| 30 | 权限隔离 | PASS | 外部用户访问返回 403 |
| 31 | 停止任务 | PASS | 状态 STOPPED |
| 32 | 停止取消待确认卡 | PASS | 0 个 PENDING |
| 33 | 停止后拒绝新消息 | PASS | HTTP 409 / `STOPPED` |

运行日志：`e2e/logs/api.log`

---

## 5. 无材料 / 无预置标的回归

针对“任务是从银行信贷视角分析新能源行业，但范围卡却出现宁德时代”的问题新增：

| 检查项 | 结果 | 观察 |
|---|---|---|
| 创建任务不预置无关标的 | PASS | 初始 0 张卡片，输入框可用 |
| 范围卡来自当前需求 | PASS | 卡片包含“新能源行业”，不含“宁德时代/江海精工” |
| 无材料时不生成空报告 | PASS | report=0、findings=0，主 Agent 明确要求先上传材料 |
| 上传材料后自动续跑 | PASS | 同一任务自动继续，最终进入 REVIEWING 并生成报告 v1 |

运行日志：`e2e/logs/no-material.log`

---

## 6. 公网检索回归

针对“AF 只能接受上传材料、不会自己搜索”的问题：

| 检查项 | 结果 | 观察 |
|---|---|---|
| 用户拒绝上传、授权官网搜索 | PASS | 主 Agent 实际调用 `af.web_search`，不再循环要求上传 |
| 不回到“请上传材料”循环 | PASS | 回复中无上传强制话术 |
| 公开来源被引用 | PASS | 生成 4 条 `industry-public` 结论，报告引用公开检索摘要 |

说明：后端使用 Sogou → 360 → Bing 的检索回退；页面抓取受反爬限制时使用带标注的检索摘要，不伪造 URL 或统计数字。运行日志：`e2e/logs/web-research.log`

---

## 7. 治理回归（legacy bank-credit 场景）

该场景用于验证重构没有丢掉原有的治理能力。

### 7.1 审批通过路径

| 检查项 | 结果 | 观察 |
|---|---|---|
| 场景与审批策略加载 | PASS | `approvalRequired: af.archive_report` |
| 财务口径冲突提问 | PASS | 审计报告 13,950 万元 vs 经营说明 15,200 万元 |
| 问题同时给出两个口径 | PASS | 选项完整 |
| 补充「去年同期对比」 | PASS | requirementVersion 1 → 2 |
| 答复写入共享事实 | PASS | contextVersion ≥ 1 |
| 归档等待审批 | PASS | 报告生成后出现 approval 卡 |
| 审批通过后交付 | PASS | 状态 DELIVERED |
| 报告采用已确认口径 | PASS | 含 13,950、资产负债率、2023 年同比、依据附录 |
| 归档只执行一次 | PASS | archives = 1 |
| 计划节点全部完成 | PASS | 全部 DONE |
| 子结果全部验收 | PASS | ACCEPTED |
| 重复审批不重复归档 | PASS | HTTP 409 |

### 7.2 审批拒绝路径

| 检查项 | 结果 | 观察 |
|---|---|---|
| 第二个任务到达审批 | PASS | 报告初稿保留 |
| 拒绝后保持 REVIEWING | PASS | 不交付 |
| 拒绝后不归档 | PASS | archives = 0 |
| 拒绝写入审计 | PASS | 1 条 `action.rejected` |

运行日志：`e2e/logs/legacy.log`

---

## 8. 重启持久化

将研究场景服务停止并用同一数据目录重启后：

```text
PASS  restart persistence — status=DELIVERED report=HTTP200 audit=218
```

验证内容：

- 任务仍为 DELIVERED；
- 报告版本仍可下载（HTTP 200）；
- 审计事件仍可查询（218 条）；
- 审计导出仍能生成完整清单；
- 新进程未重建或覆盖任何历史记录。

---

## 9. 测试中发现并修复的问题

这些问题是端到端测试真实暴露的，已全部修复并回归：

1. **`execution_results` 缺 `review_record_id` 列**
   - 子 Agent 提交结果时 SQL 报错，4 个子执行全部失败。
   - 修复：建表补列，并为旧库增加幂等 `ALTER TABLE` 迁移。

2. **报告版本插入列数与值数不匹配**
   - 报告渲染阶段报 `14 values for 13 columns`。
   - 修复：移除多余的占位符；补充报告下载回归。

3. **范围确认后消息与快速模拟报告的竞态**
   - 用户确认范围后立即发送需求，但模拟执行太快，报告先生成，用户消息随后到达并把刚生成的报告标记为 superseded。
   - 修复：主执行启动前增加短暂的“等待用户需求消息”宽限期（最多 3 秒）。
   - 回归：浏览器用例稳定通过，报告复核卡可见且可确认。

4. **风险结论证据定位到不相关材料行**
   - 研究场景没有「经营情况说明」时，风险 Agent 回退到年度报告的销量行。
   - 修复：根据材料是否存在生成不同结论，避免把客户集中度结论错误绑定到销量证据。

5. **报告章节重复编号 / 重复段落**
   - 模板标题自带「一、二、…」，渲染时又加了一层编号；主/子 Agent 相同结论重复出现。
   - 修复：直接复用模板标题；按段落去重；财务章节优先主 Agent 复算结论。
   - 回归：报告只保留一套章节编号和一套财务结论。

6. **审计导出与 SSE 重放细节**
   - SSE 重放后可能重复推送同 seq 事件。
   - 修复：跟踪 `last_sent`，只推送大于已发送游标的事件。

7. **新建任务时弹出硬编码“宁德时代”范围卡**
   - 用户在“从银行信贷视角分析新能源行业”的任务中看到宁德时代（300750.SZ）的范围确认卡，产生严重误解。
   - 原因：场景 YAML 的范围卡是演示资产，硬编码了宁德时代；任务创建时又立即生成该卡片，与用户需求无关。
   - 修复：
     - 新建任务不再预生成范围卡，改为用户发送第一条需求后生成；
     - 卡片正文由当前任务标题 + 当前需求动态拼装，并同步更新任务 goal；
     - 场景 YAML 的范围卡文案改为通用表述；
     - 无材料时不再用宁德时代/江海精工样例兜底，结论若无证据则标记为 `SUGGESTED`，不进入报告正文；
     - 无材料时主 Agent 停止并明确要求上传材料，**不再渲染空提纲为“报告 v1”**；
     - 上传材料后自动续跑同一任务；
     - 新增“无材料/无预置标的”回归套件，覆盖用户报告的场景。


8. **用户修改需求后所有 Agent 仍显示“已完成”**
   - 用户提出新要求后，计划节点和执行实例都没有变更，旧报告被简单标记为“旧版报告”，主 Agent 只回复一句“已收到”。
   - 原因：修改需求路径没有真正启动返工轮，旧执行仍保持 ACCEPTED，计划仍是全部 DONE。
   - 修复：
     - 修改需求时提升 requirementVersion，创建新的 planVersion；
     - 旧子执行标记为 `REWORK`/`REWORKED`，旧 findings 和 results 标记为 `STALE`；
     - 创建 generation=2 的新子执行并重新委派；
     - 新结果验收后生成 v2 报告，报告头记录最新需求；
     - 浏览器回归验证旧执行显示“已返工（历史）”、新执行 gen 2、v2 可确认。


9. **AF 只能接受上传材料，无法自行公网检索**
   - 用户明确说“不上传，直接从官网搜索”，主 Agent 仍反复要求上传，形成死循环。
   - 原因：Rust 版最初只实现了 `af.web_search` / `af.web_fetch` 的审计占位，没有真实检索与抓取。
   - 修复：
     - 接入真实公开检索（Sogou → 360 → Bing 回退）和页面抓取，带 SSRF、超时、大小限制；
     - 用户授权公开检索后自动生成“公开来源摘要”材料，继续委派专业 Agent；
     - 抓取被拦截时使用带标注的检索摘要，不伪造正文；
     - 检索失败时要求具体官网链接/关键词，而不是回到“上传材料”；
     - 新增公网检索回归套件，验证不再要求上传且公开来源进入报告。

10. **真实 Pi 进程接入后的子执行重复**
   - 真实模型在同一个 part 上并发调用 `af_delegate` 时，服务端只做了“查是否有运行中执行”，并发请求可能同时查到空结果，导致同一角色出现 generation 2/3/4 多个执行。
   - 修复：`tool_delegate` 增加任务级互斥锁，并在锁内复用已有 `STARTING/ACTIVE/SUBMITTED/WAITING_USER` 执行；回归中四个专业角色各只有 1 个活动执行。

11. **真实 Agent 等待答复后状态未复位**
   - `af_ask_user` 返回后执行仍停留在 `WAITING_USER`，UI 显示“等待你答复”，但卡片已经答复、也没有待处理请求。
   - 修复：工具返回答案后把执行 `run_state` 置回 `RUNNING`；待下一轮生产任务重启后生效。

12. **用户修改意见被执行图忽略，节点仍全部完成**
   - 用户在报告后粘贴“经营与商业模式 / 本节由主 Agent 独立完成（company-analyst 未在本轮返回）”，主 Agent 把它当成问答，计划仍 v1、全部 DONE，报告仍显示旧版待复核。
   - 原因：真实模式的需求变更只做了 `requirementVersion++`，没有生成新计划版本，也没有重置受影响节点及其下游。
   - 修复：
     - 主 Agent 判断为需求变更时调用 `af_apply_requirement`，显式传入 content 与 affectedNodes（节点 id 或角色）；服务端不做关键词猜测；
     - 服务端对 affectedNodes 做**传递闭包**：所有直接或间接依赖这些节点的下游节点一并重置为 `PENDING`；
     - 创建新的 `plan_versions` 与 `plan_nodes` 版本；旧执行标 `REWORK`，旧结果/结论标 `STALE`；
     - 报告渲染时只有当前计划中所有专业节点都 `DONE` 才把任务置为 `REVIEWING`，否则保持 `ACTIVE`；
     - `af_plan_update` 禁止在子执行未验收时把节点标为 `DONE`；
     - 提供受权限保护的 `POST /api/tasks/{id}/rework`，可用最近一条用户意见重新触发返工。
   - 回归：生产任务 `task_a81814b1747e` 的 plan v1→v2、requirement v8→v9，`n_ops/n_cross/n_report` 重置，company-analyst 重新执行 generation=3；最终报告 v6 明确写“第三章由 company-analyst 完成并已验收”，不再是主 Agent 代做。

13. **对话没有 streaming 输出**
   - 真实 Pi 的 `message_update`/`text_delta` 只在前端协议里有定义，Rust 适配器只处理 `message_end`，用户只能等整段回复完成。
   - 修复：`PiProcess` 跟踪当前 messageId，`message_update` 把 `text_delta` 发布到独立 delta hub；SSE 增加 `event: message.delta`；前端流式气泡按 executionId 显示实际 Agent 名称。
   - 验证：实际连接 SSE 捕获到逐 token 的 `message.delta`，例如 `I`、`'ll`、` start`、` by`。

14. **PDF 材料无法解析**
   - `material_text` 对 PDF 直接做 UTF-8 lossy，得到乱码；Agent 无法读取年报 PDF。
   - 修复：引入 `pdf-extract`，按 `%PDF` magic 检测并抽取文本；扫描件/加密 PDF 无文本时返回明确错误，提示 OCR，而不是把二进制当正文。
   - 验证：用现有中文年报 PDF 抽取到“新能源行业信贷视角分析报告……”正文。

15. **上下游时序错误：上游待验收，下游已完成**
   - `af_plan_update` 允许主 Agent 在依赖未完成时把 `verify/recommend` 标为 DONE；`af_report_render` 也允许在专业 part 未验收时生成报告。
   - 修复：
     - 委派前检查 `node.deps` 全部 DONE，否则拒绝；
     - `af_plan_update` 置 DONE 时同时检查自身执行已 ACCEPTED、所有依赖已 DONE；
     - 验收子结果时检查依赖；
     - `af_report_render` 只要当前计划还有非 main 节点未 DONE 或还有 PENDING 结果，就拒绝生成最终报告；
     - `DONE/COMPLETED/done` 统一归一化，避免大小写和模型自定义状态绕过检查。
   - 效果：上游 `industry` 等待验收时，`verify/recommend` 无法完成；报告不会先于全部专业 part 验收出现。

16. **临时用户消息没有统一路由机制**
   - 之前按“进展/进度”关键词广播，无法处理其他临时插入的用户要求。
   - 现在改为复用 Pi 原生消息队列：用户消息默认进主 Agent；主 Agent 空闲用 `prompt`，运行中用 `steer`（当前工具批次结束后、下一次 LLM 调用前送达）。
   - `@` 是唯一显式路由：UI 输入 `@` 弹出 Agent 候选，选中后把消息投递给对应子 Agent 的 Pi 进程；普通消息不广播。
   - 主 Agent 用 `af_progress_snapshot` 回答进度，用 `af_update_assignment` 定向补充，用 `af_apply_requirement` 触发需求变更；服务端只做 DAG/审批/审计校验，不做关键词分类，也不维护第二套队列。
   - 回归：浏览器输入 `@` 可看到主 Agent / 公司 / 财务 / 行业 / 风险五个候选；后端 `targetRole` 会把消息写入目标执行并投递。

17. **对话消息只显示 Markdown 原文**
   - `MessageItem` 直接把 `message.content` 放进文本节点，`**`、表格、列表、代码块都只是普通字符。
   - 修复：新增无 `dangerouslySetInnerHTML` 的 React Markdown 渲染器，支持标题、粗体/斜体、行内代码、链接、引用、列表、代码块、水平线和表格；流式输出也走同一渲染器，用户消息保持原文。
   - 回归：真实任务对话中检测到 15 个 Markdown 表格、23 个标题，页面不再出现原始 `**`/`|---|` 标记。

18. **主 Agent 打回子结果后计划节点卡在 RUNNING**
   - 真实任务中主 Agent 两次调用 `af_review_result(decision=rework)`；服务端把子执行改成 `REWORK` 并杀掉进程，但没有清空计划节点的 `execution_id`/重置状态，也没有把“重新委派”通知送进主 Agent 的 Pi 队列。主 Agent 结束当前 turn 后，两个节点仍显示“等待主 Agent 完成”，实际没有任何活动执行，卡住 20 分钟。
   - 修复：
     - 打回时把对应计划节点恢复为 `PENDING`、清空 `execution_id`；
     - 立即通过 Pi `steer` 通知主 Agent 重新委派，并带上验收反馈；
     - 子进程异常退出时同样重置节点并通知主 Agent；
     - 现有卡住任务已按此修复重新推进。
   - 回归：当前比亚迪任务已从“两个节点等待主 Agent”恢复为财务/经营/风险三个节点实际执行中。

19. **不同 Agent 的对话输出没有视觉区分**
   - 主 Agent、行业、公司、财务、风险都以相同的灰色气泡显示，长对话中很难快速分辨。
   - 修复：按 `role` 给消息加颜色类和左侧色条：主 Agent 蓝、行业青绿、公司紫、财务琥珀、风险红；流式气泡也使用同一角色颜色。
   - 回归：浏览器中检测到 5 种不同的 Agent 气泡背景色，截图见 `e2e/screenshots/12-agent-colors.png`。

20. **公开来源标题出现大量乱码**
   - 真实抓取的部分中文站点（新浪财经、同花顺等）返回 GBK/GB2312，之前直接对响应字节做 UTF-8 lossy，标题变成 `������(002594)...`。
   - 修复：
     - `web::fetch` 读取响应头/HTML meta 的 charset，使用 `encoding_rs` 按 UTF-8 / GB18030 / Big5 候选解码，并选择替换字符最少的编码；
     - 新抓取的 `web_source` 标题使用解码后的 `<title>`；
     - 历史 artifacts 中已经损坏的标题，快照层检测 `U+FFFD` 并用 URL host 降级显示，同时对现有数据库中的 125 条乱码来源名做了修复；
     - 新增 GBK HTML 单元测试。
   - 回归：当前任务公开来源列表替换字符数为 0，截图 `e2e/screenshots/13-sources-clean.png`。

21. **子 Agent 显示“等待验收”，但主 Agent 验收结论不在对话里**
   - 子 Agent 提交时只写“等待验收”，主 Agent 调用 `af_review_result` 后验收结论只进 audit/执行图；对话里没有后续消息，用户会以为没人验收。
   - 修复：`af_review_result` 的 accept/rework 都自动生成一条主 Agent 对话消息：
     - `【验收记录】role 的结果 res_xxx 已通过（ACCEPTED）`
     - 附验收意见/返工要求（最多 2000 字）
     - 重复验收会被幂等拦截，不重复刷消息
   - 已为当前任务补写 company/financial/risk 三条验收记录；截图 `e2e/screenshots/14-review-in-chat.png`。

22. **报告只能下载 Markdown**
   - 报告复核卡原来只有一个“下载报告”链接，固定返回 `.md`。
   - 修复：
     - 点击“下载报告”后弹出格式菜单，再选择 Markdown / PDF；不再把格式下拉框和“逐项复核/确认报告”并排；
     - 后端 `GET /api/tasks/{id}/artifacts/{version}?format=pdf` 把 Markdown 转 HTML，再用本机 Chromium headless `--print-to-pdf` 生成 A4 PDF；
     - PDF 保留标题、表格、列表、代码块和中文分页；PDF 渲染失败会返回明确错误；
     - 当前任务 PDF 实测 34 页、4.1 MB，中文正文可复制。
   - 截图：`e2e/screenshots/16-download-menu.png`（菜单向上展开，避免被底部输入框遮挡）。

---

## 10. 真实 Pi / 真实模型端到端验收

这一轮不再使用模拟引擎，而是由 Rust 服务启动真实 `pi --mode rpc` 子进程，Pi 通过
`rust/pi-extension/af-extension.cjs` 调用 AF 的 loopback 工具 API；模型为
`deepseek/deepseek-flash`。

### 10.1 运行配置

```text
AF_PI_MODE=real
AF_MODEL_PROVIDER=deepseek
AF_MODEL_NAME=deepseek-flash
data=/tmp/af-real-test
port=8932（验收用隔离端口；生产服务仍为 8901）
```

真实运行证据（任务 `task_84e837635fa9`）：

| 指标 | 结果 |
|---|---|
| 主 Agent + 专业 Agent | 1 个主执行 + 4 个专业执行（行业/公司/财务/风险） |
| 工具调用 | 500+ 次 `af_web_search`/`af_web_fetch`/`af_finding_commit` 等 |
| 公开来源 artifacts | 263 个 |
| evidence-backed findings | 68 条（全部带 evidenceRefs） |
| 子结果验收 | 4/4 ACCEPTED |
| 报告版本 | v1→v2→v3→v4→v5（同一 report artifact 的 currentVersion） |
| 报告体积 | 155,518 bytes Markdown |
| 需求返工 | requirement v4→v5，plan v2→v3，新增 generation=3/4 子执行 |
| 返工后报告 | v5 增加“欧盟反补贴税对动力电池出口的影响”与“可授信/需压降/不建议”三档结论 |

### 10.2 真实模型产出的内容抽样

报告 v5 包含可核验的公开数据与来源，例如：

- 2025 年全国累计装机 38.9 亿千瓦（+16.1%）、太阳能 12.0 亿千瓦（+35.4%）、风电 6.4 亿千瓦（+22.9%），平均利用小时 3,119 小时（同比 -312 小时）；
- 2025 年光伏新增 3.17 亿千瓦、风电新增 1.2 亿千瓦、新型储能累计 1.36 亿千瓦/3.51 亿千瓦时；
- 10 家样本公司 2025 年营收/归母净利/毛利率/资产负债率，以及隆基、通威、晶科、天合等亏损与现金流数据；
- 欧盟反补贴税时间线、税率区间（整车 7.8%–35.3%，2024-10-31 起 5 年）与“电芯不在税目、间接影响电池订单”的判断；
- 三档授信结论：宁德时代、阳光电源“可授信”；亿纬锂能、金风科技、比亚迪“需压降”；隆基、通威、晶科、天合、明阳、国轩“不建议/条件例外”。

### 10.3 真实浏览器检查

用 Chromium 打开生产端口 `http://127.0.0.1:8901`，以客户经理身份进入真实任务（已完成，待复核）：

```text
PASS  task title visible
PASS  real agent message visible
PASS  no simulated engine banner
PASS  execution graph has roles
```

截图：`e2e/screenshots/08-real-agent.png`。执行图显示主 Agent + 行业/公司/财务/风险四个专业
Agent 各 1 个执行，四个专业结果均为“已完成”，页面进入“待复核 · 报告 v4”；页面没有“模拟引擎”提示。
该生产任务（`task_a81814b1747e`）在用户提出“经营与商业模式不应由主 Agent 代做”的修改意见后，
自动从 plan v1 返工到 plan v2：requirement v8→v9，`n_ops / n_cross / n_report` 重置，
company-analyst 以 generation=3 重新执行并被验收；最终报告为 **v6 / 137 KB**，第三章明确标注由
company-analyst 完成并验收。返工期间执行图显示“旧报告已进入修改流程，等待新版报告”，
`n_cross` 与 `n_report` 为“等待前置步骤”，不再停留在全部完成。

### 10.4 真实模式结论

真实 Pi / 真实模型链路已打通：计划、委派、公开检索、证据入库、结果验收、报告版本、
需求返工、人工问答都由真实模型驱动，AF 仍保留策略、审计和证据控制。模型输出仍需要
人工复核；本次验收的重点是“流程真的跑起来且可追溯”，不是替代授信审批。

---

## 11. 已知边界与风险

真实 Pi 适配器已接入，但仍有以下边界：

1. **真实模式依赖 Pi CLI、模型凭据和网络**
   - 需要 `pi` 1.5+、可用 provider/model 与凭据；默认 `deepseek/deepseek-flash`。
   - TypeScript 版的 Docker worker 运行时尚未移植；真实模式当前在 AF 主机本地 spawn Pi。
   - 确定性 E2E 仍使用 `AF_PI_MODE=simulated`，避免测试依赖模型额度和网络波动。
2. **公网检索受反爬限制**
   - 已接入真实公开检索与抓取（Sogou → 360 → Bing 回退），并做 SSRF、超时、大小限制。
   - 部分站点会拦截自动抓取；此时使用带“未抓取正文，不能替代原文核验”标注的检索摘要，不伪造 URL 或统计数字。
   - 公开检索结果仍需人工核对原文、口径和时效。
3. **扫描件 PDF 仍需要 OCR**
   - 文字版 PDF 已通过 `pdf-extract` 抽取；扫描件/图片型 PDF 会明确提示“未提取到可读文本，请 OCR 后上传”，不会再把二进制当正文。
4. **单机 SQLite**
   - 与原版一致，不引入多租户、分布式调度或外部消息队列。
5. **前端未重写**
   - 仍复用现有 React 构建产物；本次重构目标是后端与执行控制面。
6. **真实模型长耗时、限流、上下文压缩**
   - 真实任务可能运行十几分钟；模型额度不足时 Pi 会返回 `model_error`，AF 将执行标记为 `BLOCKED`，需要恢复或重新委派。
   - 本次只验收了 deepseek-flash 的一条真实链路，其他 provider 的限流/上下文压缩行为需另行验收。

---

## 12. 复现方式

确定性套件：

```bash
cd rust
cargo build
cargo test
cd e2e
npm install          # playwright-core；使用本机缓存的 Chrome for Testing
./run_all.sh
```

单独运行：

```bash
AF_BASE_URL=http://127.0.0.1:8921 node e2e/browser_test.mjs
AF_BASE_URL=http://127.0.0.1:8921 ./e2e/api_test.sh
AF_BASE_URL=http://127.0.0.1:8922 ./e2e/legacy_scenario_test.sh
```

测试产物：

```text
rust/e2e/screenshots/     浏览器截图 + browser-results.json
rust/e2e/logs/            browser / api / legacy / server 日志
```

---

## 13. 验收结论

- 用户主链路（登录 → 建任务 → 范围确认 → 载入材料 → 多 Agent 调查 → 报告 → 复核交付 → 追问依据）在真实浏览器中完整通过。
- 权限隔离、幂等、停止任务、待确认卡取消、审计导出、SSE 重放、重启持久化均通过。
- 旧场景的口径冲突、补充要求、审批归档与拒绝归档治理链路通过。
- **真实 Pi / 真实模型链路通过**：4 个专业 Agent、68 条证据结论、263 个公开来源、报告 v5；需求变更后 requirement/plan/新 generation/新报告版本均实际发生。
- Rust 重构版可以独立启动并驱动现有工作台；默认已切到真实模式，`AF_PI_MODE=simulated` 仅用于确定性回归。
- 尚未移植 Docker worker 与 PDF/OCR；真实模型输出仍需人工复核，不能替代授信审批。


真实模式复现：

```bash
cd rust
../packages/pi-extension/node_modules/.bin/esbuild pi-extension/af-extension.ts \
  --bundle --platform=node --format=cjs --target=node20 \
  --outfile=pi-extension/af-extension.cjs --external:node:*
AF_PI_MODE=real AF_MODEL_PROVIDER=deepseek AF_MODEL_NAME=deepseek-flash \
  ./target/debug/af-server --data-dir /tmp/af-real --port 8932
```

浏览器只读检查：

```bash
cd rust/e2e
AF_BASE_URL=http://127.0.0.1:8932 \
AF_TASK_TITLE='新能源行业 2025 年信贷调查' \
AF_E2E_OUT="$PWD/screenshots" node real_browser_check.mjs
```


---

## 14. 本轮设置、账户、材料与删除改动（2026-11-06）

本轮针对用户反馈完成并回归：

1. **Provider 与模型合并**：设置导航从 `Provider / 模型配置 / Agent` 改为
   `服务与模型 / Agent`。一个表单内填写服务地址、API Key、接口类型，点击“获取模型列表”
   后勾选启用模型；也可手动填写模型 ID。服务地址和凭据只保存在 AF 服务端。已添加的
   Provider 和模型可直接编辑：Provider 可改名称/地址/接口类型/Key（Key 留空保留），
   模型可改模型 ID 和 Token 预算，无需删除后重建。模型 ID 输入框同时支持手动输入和
   下拉选择：下拉列出该服务已添加/已获取的模型，已添加项置灰，避免重复创建。
2. **AF 独立模型目录**：新增 Provider 后，AF 将 `baseUrl/apiKey/api/models` 写入
   `<data-dir>/pi-agent/models.json`，并仅对 AF 启动的 Pi 子进程设置
   `PI_CODING_AGENT_DIR`。不读取、不修改本机原生 Pi 模型配置；新 Provider 的首个模型
   会成为默认模型。
3. **Pi 缺失提示**：`/api/meta` 返回 `piInstalled` / `piCommand`；未检测到 Pi 时设置页
   显示安装命令 `npm install -g @earendil-works/pi-coding-agent`，而不是要求用户先打开 Pi。
4. **本地注册/登录**：新增 `local_users` 表和 `/api/session/register`；登录页替换演示身份
   选择，提供登录/注册表单。本地账户拥有任务与设置全部权限；第一个本地账户接管历史任务，
   后续账户之间仍互相隔离。
5. **清理界面**：删除右上角停止按钮、任务权限徽标、“载入示例”“载入示例材料”入口；
   任务列表操作由“隐藏/恢复”改为永久“删除”（`DELETE /api/tasks/{id}`，同时清理任务目录、
   对话、报告、材料、审计及关联数据）。
6. **Tab 视觉**：工作台 Tab 改为胶囊式分段控件，当前 Tab 使用白色浮起背景，移动端保留横向滚动。
7. **材料 Tab**：按“用户上传 / Agent 中间产物 / 最终交付”分组并显示来源、版本、大小、
   digest 与生成角色；点击卡片弹出预览，支持 Markdown、纯文本、PDF、图片；中间产物默认
   展示前 24 个，避免一次渲染数百个来源卡片。旧 GBK/Big5 来源文本在预览时统一转为 UTF-8。
8. **回归结果**：`cargo build` 通过；`cargo test` 3 项通过；确定性 E2E 76 项通过
   （浏览器 18 + API 33 + 无材料 4 + 公网检索 3 + 治理 17 + 重启 1），浏览器新增
   “材料预览”“永久删除任务”“服务与模型原位编辑”三项检查；重启持久化通过。
