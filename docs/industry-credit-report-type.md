# 光伏行业信贷报告：类型、形态与构建契约

- 状态：已实施（领域资产与场景配置已落地并通过校验；线上 21:05 实盘草稿回放需在生产库回放）
- 范围：`packages/photovoltaic-credit`、`scenarios/bank-credit-research` 的行业报告资产
- 依赖：框架侧的“报告类型注册与选择机制”（见 `docs/intent-routing-and-delivery-contract.md` §3.7）与“确定性装配”（§5.4）
- 不含：框架代码改动、窗口配置（单独处理）、企业信用报告形态调整

---

## 0. 摘要

当前领域包只声明了一种报告形态（企业信用评价），行业模板虽然存在，但没有对应的形态、构建和章节契约。结果是：独立的行业报告被企业五维契约拒绝，模型只能把行业内容并入企业报告，最终产出“隆基报告 + 四章行业专题”，标题、模板、下载版本都不是行业报告。

本方案为领域包增加第二种报告类型 `industry-credit`，并补齐它的形态、模板锚点、构建模块、章节与义务。框架只负责按类型选择，行业语义全部留在资产里。

---

## 1. 现状与问题

### 1.1 现状

- `packages/photovoltaic-credit/package.yaml` 只有 `reportShape: delivery/report-shape.yaml`；
- 该形态是企业信用版式：五维评分概览、合规准入、财务三表、敏感性等；
- `delivery/templates/industry-credit.md` 已存在，包含行业宏观、产业链、竞争格局、风险预警、趋势研判、信贷审批建议等章节；
- 但没有 `industry-credit` 的形态契约、构建模块、章节锚点和义务清单。

### 1.2 运行表现

- 21:05 尝试交付独立行业报告，被拒：缺少“五维评分概览（行业风险/企业经营/财务健康度/信用行为/供应链）”；
- 模型改为把行业内容并入企业报告，产出 11 章：m1 客户概要、m2 行业风险、m3–m6 行业专题、m7–m11 企业经营到敏感性；
- 第二份交付物标题仍是“隆基绿能信用分析报告”，行业内容只是其中几章；
- 用户下载到的是已交付的第一份（7 章企业报告），第二份处于 READY 未确认。

### 1.3 结论

不是模板写错了，是**领域包没有声明“行业报告”这一类型**，框架只能套用唯一的企业形态。行业报告需要自己的类型、形态和构建，而不是被企业契约裁剪。

---

## 2. 报告类型注册

领域包声明两种报告类型；框架按主 Agent 声明的 `reportType` 选择模板、形态和构建。

```yaml
reportTypes:
  - id: enterprise-credit
    title: <企业全称>信用评价分析报告
    appliesTo: 单一借款主体的企业信用评价
    template: delivery/templates/enterprise-credit.md
    shape: delivery/report-shape.yaml
    build: ../credit-report/build.yaml

  - id: industry-credit
    title: <行业名称>银行信贷分析报告
    appliesTo: 行业整体信贷环境、产业链、竞争格局与授信策略
    template: delivery/templates/industry-credit.md
    shape: delivery/report-shape-industry.yaml
    build: delivery/build-industry.yaml
```

说明：

- 文件名可按实现调整，框架只要求“类型 → 模板/形态/构建”的映射；
- 企业类型保持现有资产不变；
- 行业类型不要求五维评分、合规准入、财务三表；
- 类型缺失或无法匹配时，主 Agent 先澄清，或按答疑/研究笔记交付，不静默套用企业形态。

---

## 3. 行业报告形态契约

新增 `delivery/report-shape-industry.yaml`，按语义校验，不逐字套模板。

### 3.1 章节顺序

```yaml
sequence:
  - industry-conclusion
  - industry-macro
  - industry-chain
  - competition
  - risk-warning
  - trend
  - credit-strategy
  - appendix
```

### 3.2 意图（intent）

| id | 意图 | 必须覆盖 | 同义词示例 |
|---|---|---|---|
| industry-conclusion | 行业评级与审批速览 | 行业评级、核心判断、审批含义 | 核心结论、审批速览、行业评级 |
| industry-macro | 行业宏观与政策环境 | 市场规模、增长、生命周期、政策 | 行业宏观、行业定义、政策环境 |
| industry-chain | 产业链结构与供需 | 产业链结构、产能/需求、价格与利润池 | 产业链、供需、产能过剩 |
| competition | 竞争格局与头部企业 | 集中度、头部企业财务与信用、客户梯队 | 竞争格局、头部企业、集中度 |
| risk-warning | 风险识别与预警 | 周期/产能过剩、价格、政策、贸易、信用传导、技术、账期 | 风险预警、风险识别、预警分级 |
| trend | 趋势研判与情景 | 技术路线、市场趋势、三情景 | 趋势、情景推演、压力测试 |
| credit-strategy | 信贷审批建议 | 行业评级与总量、细分准入、客户分层、授信结构、贷后监控 | 授信策略、审批建议、客户分层 |
| appendix | 口径、样本与参考文献 | 口径说明、样本边界、参考文献 | 附件、口径、参考文献 |

### 3.3 要件（artifact）

| id | 类型 | 必须展示 |
|---|---|---|
| industry-rating | 评分/评级块 | 行业评级（绿/黄/橙/红）、信用周期阶段、审批含义 |
| supply-demand | 表 | 各环节产能、需求、过剩率、开工率 |
| peer-financial | 表 | 头部企业营收、归母净利、负债率、经营现金流、现金储备 |
| risk-warning | 表 | 风险类型、触发条件、影响、预警等级、授信动作 |
| customer-tier | 表 | A/B/C/D 客户标准与分层依据 |
| scenario | 表 | 基准/悲观/乐观情景及关键假设 |

### 3.4 保真

- 正文不得出现内部标识（`find_*`、`ev_*`、`OB-*`、`STD-*`、`K-*`、`not_evaluable`）；
- 数值必须可回溯到已验收 claim、知识库或公开统计原文；
- 结论方向必须与行业评级、授信策略一致；
- 不要求五维评分概览、合规准入四类清单、财务三表。

### 3.5 容忍

- 标题措辞可不同；
- 小节可合并或拆分，只要意图齐全、顺序不乱；
- 表格列顺序可调整；
- 可增加额外分析，但不得挤掉必需项。

---

## 4. 行业构建与章节

### 4.1 模块

新增行业构建契约（如 `delivery/build-industry.yaml`），模块建议：

| 模块 | sectionKey | 职责 |
|---|---|---|
| industry-macro | industry-macro | 行业定义、规模、增长、生命周期、政策 |
| industry-chain | industry-chain | 产业链结构、供需、产能、价格与利润池 |
| competition | competition | 集中度、头部企业财务与信用、客户梯队 |
| risk-warning | risk-warning | 周期、价格、政策、贸易、信用传导、技术、账期 |
| trend | trend | 技术路线、市场趋势、三情景 |
| credit-strategy | credit-strategy | 行业评级、总量策略、细分准入、客户分层、授信结构、贷后监控 |

`industry-conclusion` 可由 `credit-strategy` 汇总生成，或单独设一个摘要模块；具体由主 Agent 编排决定，不强制。

### 4.2 模板锚点

`delivery/templates/industry-credit.md` 目前只有章节标题，没有内部锚点。需要为每个 `sectionKey` 增加锚点，例如：

```markdown
## 一、行业宏观分析 {#industry-macro}
## 二、产业链分析 {#industry-chain}
## 三、竞争格局分析 {#competition}
## 四、风险识别与预警 {#risk-warning}
## 五、趋势研判 {#trend}
## 六、信贷审批建议 {#credit-strategy}
### 核心结论摘要（审批速览） {#industry-conclusion}
## 附件 {#appendix}
```

锚点只用于装配和校验，不进入最终正文。

### 4.3 义务

行业报告使用自己的义务清单，不复用企业五维相关义务：

- 可复用：`STD-IND-MACRO`（行业供需、政策与竞争定性判断）；
- 新增建议：`STD-IND-CHAIN`、`STD-IND-COMPETITION`、`STD-IND-RISK`、`STD-IND-TREND`、`STD-IND-STRATEGY`、`STD-IND-APPENDIX`；
- 不复用：`STD-RECOMMENDATION`（五维评分汇总）、`STD-FIN-*`、`STD-RISK-POLICY` 等企业主体义务；
- `STD-IND-SCORE`（企业行业维度五项扣分）可以作为行业量化参考，但不作为行业报告的强制项；行业报告的核心评级应由行业评级方法决定。

---

## 5. 标题、文件名与版本

- 标题从 `reportSpec` 派生：`<行业名称>银行信贷分析报告`，不继承客户名称；
- 文件名：`<行业名称>银行信贷分析报告-<基期>-<版本>`；
- 同一任务同时存在企业报告和行业报告时，报告列表按类型展示，互不覆盖；
- 行业报告交付后，旧版本标记 SUPERSEDED；企业报告不受影响。

---

## 6. 意图映射

| 用户表达 | 判定 | 动作 |
|---|---|---|
| “光伏行业信贷情况怎么样？” | 报告类，行业类型（若只要一段回答则答疑） | 生成行业报告；不清楚时澄清 |
| “生成一份光伏行业信贷分析报告” | 报告类，行业类型 | 直接生成行业报告 |
| “把行业内容并入隆基报告” | 报告类，企业类型（修订） | 企业报告增加行业章节，不生成行业报告 |
| “这份行业报告为什么给红色评级？” | 答疑类 | 解释行业评级依据 |
| “分析一下光伏行业” | 先答疑；用户要文档再转行业报告 | 不默认启动完整行业报告 |

关键点：**行业报告和企业报告是两种产物**。把行业内容并入企业报告是“企业报告修订”，不是“行业报告”。

---

## 7. 验收

- 21:05 的行业报告草稿回放，能通过行业形态校验，不再报“缺五维评分概览”；
- 行业报告标题、文件名、类型正确；
- 企业报告基线（89.41 分 / 71.01 亿元）与形态校验不变；
- 行业报告不要求企业五维、合规准入、财务三表；
- 数据缺失标注“未取得”，不补零、不虚构；
- 同一任务中两种报告并存，互不覆盖，下载版本与类型一致。

---

## 8. 依赖与实施顺序

1. 先落框架 F2（类型注册）与 F3（确定性装配）；
2. 领域侧并行准备：行业形态、模板锚点、构建模块、义务清单；
3. 注册 `industry-credit` 类型；
4. 用 21:05 草稿回放行业形态；
5. 更新 `scenarios/bank-credit-research` 的报告类型配置；
6. 回归企业报告，确认无变化。

行业资产可以与框架改造并行准备，但上线依赖框架的类型选择能力。

---

## 9. 边界

- 本文件不改框架代码；
- 不调整企业信用报告形态；
- 不包含窗口配置；
- 不把行业评级方法写进框架；行业评级规则属于领域资产（方法清单/规则/知识）。

---

## 10. 实施记录

| 项 | 落点 | 说明 |
|---|---|---|
| 报告类型注册表 | `packages/photovoltaic-credit/delivery/report-types.yaml`、`packages/photovoltaic-credit/package.yaml` | 注册 `enterprise-credit` 与 `industry-credit` 两种类型；企业资产保持不变 |
| 行业报告形态契约 | `packages/photovoltaic-credit/delivery/report-shape-industry.yaml` | 8 章顺序、语义意图、6 类要件表/评级块、保真禁词与容忍规则 |
| 行业模板锚点 | `packages/photovoltaic-credit/delivery/templates/industry-credit.md` | 补齐 8 个 `{#sectionKey}` 内部锚点（与 `sequence` 一一对应） |
| 行业构建契约 | `packages/photovoltaic-credit/delivery/build-industry.yaml` | 6 个核心行业模块与角色提示，不复用企业五维评分与单一主体财务三表 |
| 行业义务清单 | `packages/photovoltaic-credit/delivery/obligations-industry.yaml` | `STD-IND-MACRO` + 新增 6 条行业义务（`CHAIN/COMPETITION/RISK/TREND/STRATEGY/APPENDIX`） |
| 版式与提示词对齐 | `packages/photovoltaic-credit/knowledge/report-templates.md`、`delivery/formal-instructions.md`、`scenarios/bank-credit-research/{scenario.yaml,prompts/main.md,README.md}` | 明确按意图选择 `reportType`、标题派生与双报告并存规则 |

验证：

- `af-server --domain-lint=photovoltaic-credit`：0 error（33 warning，与既有 pending 规则基线一致）；
- `af-server --domain-replay=photovoltaic-credit`：10/10 fixture 全部通过；
- `cargo test --bin af-server`：全量 605 passed / 0 failed（含 `reportTypes` 加载、行业模板锚点解析、无五维概览行业草稿通过行业形态校验且不误通过企业形态校验、`bank-credit-research` 场景冻结与 `apply_report_type("industry-credit")` / `apply_report_type("enterprise-credit")` 回归）。

### 10.1 交付路径统一化（取消报告类型特判）

首个真实行业任务（`task_546e6add7c35`）暴露出：交付校验把「构建模块的 sectionKey」与「模板章节 key」绑成强等式，一旦换模板就必然报 `TEMPLATE_SECTION_MAPPING_UNKNOWN`；顺序校验靠正文同义词猜章节位置，误杀成熟草稿。修复原则是**删除耦合，而不是按类型加分支**：

| 删除项 | 原因 |
|---|---|
| `verify_document_sections` 的模块→章节映射、`DOCUMENT_SECTION_MIXED`、`DOCUMENT_SECTION_DUPLICATE` | 章节只需绑定已验收结果；哪个构建模块产出属于规划信息，不是交付约束 |
| `verify_document_template` 的模块→章节存在性与 `TEMPLATE_SECTION_MAPPING_*` | 同一错误耦合；表现要求只在模板确有该章节时适用 |
| `default_document_sections` 的模块映射报错 | 取不到模板标题时改用节点标题 |
| `report_shape` 的顺序硬阻断 | 顺序由模板锚点保证；同义词命中正文不能证明章节移动，降为提示 |
| 同一结果被多章引用即拒收 | 正文只出现一次，审计绑定保留 |
| 空章节即拒收 | 空绑定章节在装配时丢弃，不影响正文 |
| 同值不同 scope 措辞判冲突 | 值/单位/期间/主体相同则读者看到同一数字，不算冲突 |

结果：交付路径只剩四条与类型无关的规则（章节绑定已验收结果、结果有可发布正文、正文无内部标识、形态契约必需内容齐全），报告类型只影响 `template` / `shape` / `build` 三项配置。

### 10.2 端到端验证

- 回放：上一轮真实任务 35 份草稿（含 12.5k 字成熟稿）→ 32 份通过行业形态；剩余 3 份真实缺章。
- 全链路回放测试 `replay_real_industry_run_delivers_the_saved_draft`：真实草稿 + 真实 8 章绑定（含重复引用）+ 7 节点（5 个挂企业预设模块）→ 成功生成可下载文档。
- 真实运行 `task_22e8da01b500`（2026-12-03 07:35 → 08:04，约 29 分钟）：7 个节点全部验收，**首次 `af_deliver` 即成功**（1 次尝试），产出 `光伏行业银行信贷分析报告`（34,175 字节 Markdown，8 章，artifact `artv_26eeb18fffdc`），状态 READY 待业务确认；企业基线任务 `task_fab8c197972e` 仍为 DELIVERED，全量测试 610 passed。
