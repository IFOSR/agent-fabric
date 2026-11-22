# AF · 信贷研究工作台

> 面向银行客户经理的**单人信贷调查环节**：提交标的资料，真实检索公开信息，按专业 part 拆解，
> 由主 Agent 组织多个专业 Agent 分头调查，最后汇总、review、修正成一份可追溯的信贷调查报告初稿。
>
> 底层是 Agent Fabric（AF）：真实 Pi Agent、真实模型、真实公网检索、确定性执行边界与审计。

> **Rust 重构版**：后端已在 [`rust/`](./rust/) 中重写为单一 Rust 服务（axum + rusqlite），
> 保持 REST/SSE 契约并直接服务工作台构建产物。构建、运行与端到端测试见
> [`rust/README.md`](./rust/README.md)，最新测试报告见 [`rust/TEST_REPORT.md`](./rust/TEST_REPORT.md)。
> 原 TypeScript 服务端实现已删除；项目只保留 Rust 后端 + 工作台前端 + Pi 扩展。

**本版不再把“多人审批流程”当主场景。** 旧的多用户审批链路仅保留在 `scenarios/bank-credit`
作为治理回归（simulated），不作为产品演示。

---

## 1. 一条真实的使用链路

1. 客户经理上传标的资料（授信申请说明、财务报表摘要等）。
2. 平台先给出**范围确认卡**（标的、基期、授信诉求、重点）；未确认前不启动主 Agent。
3. 主 Agent 理解需求，确认报告范围与缺口，提交任务图。
3. 主 Agent 决定哪些 part 需要专业分工，并委派：
   - `company-analyst`：主体、股权、实控人、治理
   - `industry-analyst`：行业、竞争、政策、供需
   - `financial-analyst`：财务质量、现金流、偿债
   - `risk-analyst`：诉讼、处罚、舆情、经营集中风险
4. 子 Agent 使用 **AF 公网检索工具** 搜索并抓取真实网页/公告/年报，取得 `evidenceId` 后提交结果。
5. 主 Agent 验收每个 part，指出证据不足/口径问题，要求返工或自己补做。
6. 主 Agent 做交叉核对、指标复算、授信建议，按模板渲染报告；数字必须有来源，缺口必须列出。
7. 用户在页面中查看执行图、来源、证据链、报告，提出修改；主 Agent 返工并生成新版本。
9. 全过程的查询、抓取、工具调用、验收、报告版本和修改都进入审计时间线。

### 这一版真实跑过什么

- 真实模型：`code-cli/gpt-6-astra`（通过本机 Pi 凭据，不写入场景目录）
- 真实目标：**宁德时代新能源科技股份有限公司（300750.SZ）**
- 真实外部来源：新浪财经转载的 2024 年年度报告正文、公司官网、公开新闻/行业页面等
- 真实任务：`task_9jcr8h5hvhup`
  - 主 Agent + 4 个专业子 Agent（company / industry / financial / risk）
  - 27 条来源抓取记录（3 个唯一公网页面：年报正文、SNE Research、公司官网；重复抓取复用正文）
  - 30 条带证据的 finding
  - 报告 7 个章节 + 依据附录；关键数字与来源可逐条回溯
  - 主 Agent 真实指出“年报转载不等于独立双源核验”“合并现金不等于母公司可偿债现金”等限制
  - 无审批环节，报告直接交付给客户经理复核

> 报告中的授信金额/期限/担保方式来自**演示用授信申请说明**（明确标注为演示），
> 企业公开数据与外部来源是真实的。摘要见本文第 6 节。

## 1.1 失败怎么处理（不再只有“失败”两个字）

任何专业子执行失败、失联或“结束但未提交结果”，页面顶部和「执行图 → 点击该 Agent」都会显示：

- 失败/未提交原因（例如“执行进程异常退出”“已结束但未提交结果”）；
- 已提交但未验收的结果摘要（如果有）；
- 当前负责人和已等待时长。

这些都属于内部协作状态，**不向用户弹出操作按钮**：

- 子结果提交后立即持久化并释放子进程；AF 把结果投递给主 Agent 验收。
- 子执行空闲但未提交时，AF 自动唤醒一次；仍未提交则释放并通知主 Agent。
- 失败/待验收只有主 Agent 能处理：验收、重新委派、接管或跳过（`af.review_result` / `af.recover_execution`）。
- 主 Agent 不可用时，AF 自动恢复主执行；UI 只显示“AF 正在后台恢复”。
- 模型调用失败（额度不足、鉴权/配置错误、上下文超限）会暂停任务并显示真实原因，停止自动提醒；修复后在对话中发消息即可重试。
- 取消的是 AF 平台配额（调用次数、token 预算、执行时限、检索上限）；模型自身的 context window / max output 仍是硬限制。
- 上下文靠 Pi 自动压缩（compaction）清理：`reserveTokens` 要覆盖模型最大输出预算（DeepSeek 384k 输出对应约 400k reserve），不能靠限制 `maxTokens` 或新开会话来绕过。
- **不裁剪 finding / evidence**：`af.context_read` 返回完整结论与证据原文；上下文增长由 Pi compaction 处理。
- 主执行恢复时通过已记录的 Pi session ID 继续同一 transcript，不新开 Pi。
- 用户只在明确提问、范围/审批确认、报告复核和主动停止任务时被打扰。

失败/待验收不会被自动当作完成；执行环境释放后审计与结果仍保留。验收要求返工时，系统会以
`rework` 关联旧执行创建新的子执行，而不是假装已释放的进程还能继续。

## 1.2 页面交互

- **执行图是 DAG**：主 Agent 与四个专业 Agent 的节点、依赖/委派箭头、状态、进度同屏；
  自动缩放适配右侧面板；点击任意节点查看该执行的工具步骤、结果、问题卡、当前负责人和等待时长。
- **依据链是展开式链条**：报告章节 → 结论 → 执行者/验收 → 证据（URL/行号/原文/digest）→ 处理记录，
  在当前页面逐层展开，不跳转、不丢失上下文。
- **审计时间线给人看**：事件被翻译为“公网检索 / 抓取公开来源 / 提交结果 / 验收通过或返工 /
  执行失败原因”等可读动作，默认不展示 JSON；原始字段折叠在每条事件下。
- **交付物标注归属**：报告、材料、每个 part 的提交都显示由哪个 Agent 产出；公开来源按页面去重聚合。

## 1.3 复核、恢复与任务列表

- 报告生成后任务进入「待复核」，页面顶部出现**报告复核卡**：复核人就是当前登录客户经理，
  可下载报告、查看依据链、确认报告无误（任务标记为已交付）、或要求修改。
- 复核确认不是多人审批；单人可以完成。需要修改时直接在对话框说明，AF 会按需**唤醒主 Agent**
  （原会话已释放也能从持久会话/上下文恢复），子 Agent 的已验收结果不会重跑。
- 主 Agent 超时/失联只需要恢复主执行，不需要整个任务重跑；专业 part 失败才做 part 级重新委派。
- 任务列表支持**隐藏**（软删除）：从当前用户列表移除，审计、报告、证据全部保留；
  点「显示隐藏」可恢复。审计不可硬删除，这是企业审计边界。

## 2. 真实模型 vs 确定性回放

| 模式 | 说明 | 用途 |
|---|---|---|
| **real（默认）** | 真实 `pi --mode rpc` + 真实模型 + AF 扩展；Agent 的规划、检索、工具调用、验收、写作都是模型产生的 | 业务使用与验收 |
| `simulated` | Rust 内置确定性执行引擎，不调用模型 | 自动化测试 / 离线链路回归 |

```bash
# 真实模式（需要本机 Pi 已配置 provider/model 凭据）
pnpm install          # 只装工作台与 Pi 扩展的构建依赖
pnpm build            # Pi 扩展 bundle + 工作台 dist
cargo build --manifest-path rust/Cargo.toml
./rust/target/debug/af-server --data-dir var-rust --port 8901

# 确定性回归
cd rust/e2e && ./run_all.sh
```

本机配置在 `deploy/af.config.yaml`：

```yaml
pi:
  mode: real
model:
  profiles:
    bank-default: { provider: code-cli, name: gpt-6-astra }
```

更换模型只改 profile；模型凭据仍由 Pi 安装/部署环境持有，不进入场景目录。

### 2.1 Rust 版（当前 8901 运行版）

Rust 重写版在 `rust/`，保持同一 REST/SSE 契约并直接服务现有前端构建产物。默认真实模式：

```bash
cd rust
cargo build
# 真实 Pi + 真实模型；模型默认 deepseek/deepseek-flash
./target/debug/af-server --data-dir ../var-rust --port 8901

# 确定性回归（不调用模型）
AF_PI_MODE=simulated ./target/debug/af-server --data-dir /tmp/af --port 8921
```

真实模式的 Pi 扩展需先构建一次（修改 `rust/pi-extension/af-extension.ts` 后也要重建）：

```bash
pnpm --filter @af/pi-extension build    # 产出 rust/pi-extension/af-extension.cjs
```

模型可用 `AF_MODEL_PROVIDER` / `AF_MODEL_NAME` 覆盖，或在设置页切换 profile。
完整说明与验收结果见 `rust/README.md`、`rust/TEST_REPORT.md`。

## 3. 报告 part 与 Agent 配置

场景目录：`scenarios/bank-credit-research/`

```text
scenario.yaml
prompts/main.md            # 接需求、拆解、主做、验收、汇总
prompts/company.md         # 主体与股权治理
prompts/industry.md        # 行业与竞争
prompts/financial.md       # 财务与偿债
prompts/risk.md            # 风险、舆情与合规
knowledge/                 # 信贷调查要求、检索方法、财务口径
templates/report.md        # 7 个章节
samples/                   # 演示用授信申请 + 公开财报摘要（真实数字）
```

**规则：子 Agent 能力来自配置，不写死在 AF 核心里。**

- 场景配置了 `company-analyst` 等角色，主 Agent 就能委派；
- 如果某个角色被删掉、委派被拒绝或超过并行上限，主 Agent 必须**兜底自己完成**该 part；
- 主提示词明确要求：重要的专业 part 优先交给专属 Agent，主 Agent 只做材料、验收、交叉核对、
  建议与汇总，不把所有判断外包。

报告 part：

1. 标的主体与股权治理
2. 行业与竞争格局
3. 经营与商业模式
4. 财务质量与偿债能力
5. 风险、舆情与合规
6. 授信建议与风险缓释
7. 待核实事项与材料缺口

## 4. 真实公网检索工具

Pi 进程本身不直连公网；检索由 AF 代理执行，因此每次查询、抓取和证据都可被记录与追溯：

| 工具 | 行为 |
|---|---|
| `af.web_search` | Bing 公网检索，支持 `page` 分页，每页 1–50 条；检索结果不是证据 |
| `af.web_fetch` | 抓取网页/公告/年报（HTML/PDF），抽取正文；支持 `focus` 定位与 `offset` 分页，返回 `nextOffset`、`sourceArtifactVersionId`、`evidenceId` 与原文 |

安全与治理：

- SSRF 防护：仅 http/https，拒绝 localhost/私网/云元数据地址，重定向逐跳复核；
- 响应大小/超时/重定向次数限制；
- 不设检索、抓取、工具调用、模型调用与累计 token 硬上限，保留用量统计；旧配置的对应字段归一为 `null`；
- 网页正文按内容寻址保存为不可变 `web_source` 版本，证据定位到 URL + 行号 + 原文；
- 一天内相同 URL 优先直接读缓存；`refresh: true` 强制重新抓取；`af.material_read` 可按来源版本 ID 分页读取缓存全文；
- HTML/普通响应默认 32 MiB、PDF 与上传文件默认 128 MiB，可配置；抓取单次超时 120 秒，瞬时网络错误最多重试两次；
- 正文不再静默裁剪至前 200 万字符，单次读取最多 120,000 字符，可通过 `nextOffset` 继续；
- 抓取内容仅限于公开可访问页面，不绕过登录/付费墙。

## 5. 可观测、可回溯、可治理

- **执行图**：每一步的 owner（主 Agent/子 Agent）、依赖、状态和真实进度
- **执行实例**：主/子 Pi 进程、工具次数、finding 数、验收后释放
- **问题卡**：范围、口径、冲突等需要用户确认的节点；答复回到原执行
- **依据链**：报告结论 → finding → evidence → 材料版本/网页 URL + 行号 + 原文 + digest
- **审计**：检索、抓取、工具调用、验收、报告版本、修订全部追加记录；支持导出
- **额度**：工具调用、模型调用、token、并行子 Agent、检索/抓取、执行时限
- **停止**：中止所有子执行、取消等待、保留已完成结果与审计

## 6. 已验证的真实报告（摘要）

当前工作台里还保留了一个 **待你确认范围** 的任务（`task_0kz...`），用于体验 human-in-the-loop；
以及 `task_9jcr8h5hvhup` 的真实报告。`task_9jcr8h5hvhup` 的真实报告包含：

- 主体：股票代码、设立/上市沿革、实控人曾毓群、主要股东与关联交易；
- 行业：2024 年全球动力电池使用量、储能出货量、份额（明确标注“年报引用第三方，未独立核验”）；
- 经营：产品收入结构、475GWh 销量、676GWh 产能、利用率、客户/供应商集中度；
- 财务：2024 年收入 3,620.13 亿元（-9.70%）、归母净利 507.45 亿元（+15.01%）、
  经营现金流 969.90 亿元、资产负债率 65.24%、流动比率 1.61、速动比率 1.42；
- 风险：境外收入 30.48%、诉讼/担保/减值、预计负债、客户集中、质保与合规缺口；
- 建议：**不足以确认 80 亿元足额信用授信的合理性**，给出提款条件、补充调查和复审触发条件；
- 缺口：母公司可用现金、债务到期表、项目订单与资本金、原始 PDF、独立行业统计等。

报告可下载，证据附录逐条给出 finding、材料/网页、行号、原文摘要和 digest。

## 7. 工作台

- 内容优先布局：左侧任务列表可收起；主区域以「对话 / 执行图 / 依据与交付 / 审计 / 材料」Tab 组织
- 对话 Tab 占满主区域，问题卡/范围确认卡/报告复核卡跟随对话滚动，不再挤压聊天窗口
- 头部只显示任务标题、状态和当前身份权限；Task ID、需求/上下文版本、场景信息收进「设置」
- 设置工作台分为 Provider、模型配置、Agent 三个区域，统一搜索、表单、保存反馈、未保存保护和删除确认；支持窄屏与键盘操作
- Provider：登记/删除服务商，按服务商添加模型；API Key 与服务地址仍由 Pi 宿主管理，登记不代表连接已验证
- 模型配置：添加/删除 Profile、切换项目默认模型；默认模型或被 Agent 指定的模型需先解除引用再删除
- Agent：新增/删除/启停角色，独立编辑能力提示词、分组工具权限、场景内已安装的 Skills，以及跟随默认或单独指定模型
- Agent 模型选择写入场景快照并传递给 Pi 启动参数，新任务使用新配置；删除模型时保留历史定义供已有任务使用。Token 预算目前为配置元数据，实际生成上限由 Pi 宿主控制
- Agent 的“擅长什么、何时调用、能用哪些工具”直接编辑 prompt 与工具白名单，不需要打开配置文件
- 身份由登录/办公入口决定，登录后不提供自行切换用户；任务隐藏、侧栏收起等操作在任务列表和页面入口完成
- 新建任务只填任务名称；需求、材料上传和后续修改都在主对话框完成
- 执行图：DAG（角色、依赖、状态、上次进度）、执行实例与失败/待验收恢复入口
- 依据与交付：Agent 归属、报告、公开来源、分项交付与可展开依据链
- 审计：人类可读事件、验收意见/失败原因，原始 JSON 折叠
- 审计导出、报告复核、停止任务、任务隐藏（软删除，保留审计）

## 8. 代码结构

```text
rust/src/
  api.rs           公共 REST/SSE + 内部工具 API
  simulation.rs   确定性执行引擎（simulated 模式）
  real.rs          真实 Pi JSONL RPC 驱动（real 模式，子进程生命周期）
  scenario.rs      场景 YAML 校验、内容摘要、不可变快照
  config.rs        配置加载与环境变量覆盖
  auth.rs          会话签名、按任务授权、执行令牌
  db.rs            SQLite WAL、追加式审计触发器、幂等键
  materials.rs     材料与证据（SHA-256 blob 库、版本化定位）
  report.rs        报告渲染（模板章节、依据附录、缺口章节）
  settings.rs      Provider / 模型 profile / Agent 配置
  snapshot.rs      任务快照与用户可见执行状态
  audit.rs         审计查询、依据链、归档与可验证导出
  web.rs           公网检索、抓取、SSRF 防护
  store.rs         blob 库与任务文件目录
  bin/af-backup.rs 数据目录备份与恢复演练
rust/pi-extension/   Pi 扩展（真实工具桥，TypeScript，Pi SDK 要求）
rust/e2e/            端到端套件（浏览器 + API/SSE + 治理 + 持久化）
apps/workbench/      React 工作页（前端，唯一保留的前端源码）
scenarios/bank-credit-research/   本版主场景
scenarios/bank-credit/            旧审批链路（治理回归）
deploy/                  配置、容器、部署说明
```

## 9. 测试与回归

```bash
cd rust/e2e && ./run_all.sh   # 浏览器 + API/SSE + 无材料 + 联网检索 + 治理 + 重启持久化
pnpm build                    # Pi 扩展 bundle + 工作台 dist
cargo build --manifest-path rust/Cargo.toml
```

测试中的端到端使用 simulated，保证可重复；真实模型的验收证据来自实际任务与审计记录，
而不是测试替身。

## 10. 首版边界

- 公网检索依赖 Bing HTML 与公开网页，可能受反爬/改版影响；失败会保留缺口，不伪造来源。
- 未接内网 API（征信、核心信贷、工商内部数据）；该能力需要后续以受控工具代理接入。
- PDF 文本抽取可用，但扫描件 OCR 不在首版；部分网站需要登录/付费墙时不抓取。
- 证据链保证“引用存在且可定位”，但不等于自动验证语义正确性；报告仍由客户经理复核。
- 单机部署、SQLite、单 AF 进程；不做多租户/计费/多人审批流。
- 真实模型一次 4-part 调查约 6–12 分钟、约 100 次工具调用；可通过提示词/任务分工/模型调整。

## 11. 文档

- [场景包接入指南](./docs/scenario-onboarding.md)（开发者目录导入参考，部分说明待按当前 Rust 实现修订）
- [可复制示例：投标场景](./scenarios/tender-bid/README.md)
- [部署、隔离、备份与运维](./deploy/README.md)

## License

Apache-2.0
