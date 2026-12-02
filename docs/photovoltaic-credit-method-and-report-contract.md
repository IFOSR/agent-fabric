# 光伏信贷：方法与报告形态整改方案

- 状态：已实施（P0、P1 与 P2-1 已落地；P2-2 部分补做，逐项见 §10）
- 适用范围：`packages/photovoltaic-credit`、`packages/common-credit`、报告交付链路
- 确认日期：2026-12-01（本次运行 `task_7b1260eec1c3` 当天）
- 依据：本次隆基绿能 2025 年信用分析运行复盘 + 标准报告《隆基绿能科技股份有限公司信用评价分析报告》

---

## 0. 摘要

本次运行耗时 52.8 分钟、生成报告与标准报告存在结构与结论差异，根因不在模型能力，而在**领域资产内部存在六处互相否定的口径**：

1. 硬门槛是"一票否决"还是"审批前提"；
2. 是否允许计算五维总分；
3. 准入分数线是 70/85/86 还是 75/90；
4. 报告结构是七章还是五大节；
5. 模板存在两份互不一致的版本；
6. 合规准入已归属 risk 模块，但报告章节合同里没有它的位置。

本方案按四层收敛：**领域资产单一事实源 → 报告形态语义契约 → 交付润色保真 → 运行层压缩与预检**。不改代码，先改资产与契约，再补校验。

---

## 1. 复盘：这次运行暴露了什么

### 1.1 运行事实（`task_7b1260eec1c3`）

| 指标 | 数值 |
|---|---|
| 端到端耗时 | 52.8 分钟（09:01:17 → 09:54:04） |
| 模型调用 | 681 次 |
| 输入 / 输出 token | 3.66M / 1.52M |
| 工具总耗时 | 约 238 秒（占 7%） |
| `af_submit_result` 失败 | 41 / 52（79%） |
| `af_calculate` 失败 | 19 次 |
| 上下文压缩 | industry 16 次、operations 10 次、financial 6 次、risk 5 次 |
| 同材料重复读取 | 13%–40% |
| 关键路径 | financial（4 轮，36 分钟）→ sensitivity（2 轮，10 分钟）→ recommendation（4 分钟） |
| 交付方式 | 主 Agent 一次性重写 7 个已验收模块，`report_section_drafts` 为 0 行 |

### 1.2 六处口径冲突

| # | 冲突 | 资产位置 | 运行表现 |
|---|---|---|---|
| 1 | 硬门槛语义 | `package.yaml` `decisionPolicy.gates`（veto） vs 标准报告（有条件准入 + 前提条件） | 结论由"有条件准入 89.41 分 / 71.01 亿"变为"拒绝新增授信 / 0 元" |
| 2 | 五维总分是否可算 | `knowledge/decision-resolution.md`（测试授权：不算总分） vs `STD-RECOMMENDATION`（汇总五维评分） | 《维度概览》整表缺失 |
| 3 | 准入分数线 | `knowledge/scorecard-completeness.md` 自述"原件 70/85/86 与源码 75/90 冲突" | 阈值不可判定，进一步放弃总分 |
| 4 | 报告结构 | `package.yaml` 的 `sections`（七章） vs `reportGroups`（五大节） | "七、敏感性"排在"六、授信方案"之前 |
| 5 | 模板版本 | `delivery/report.md`（七章） vs `delivery/templates/enterprise-credit.md`（五大节 + 六小节 + 附件） | 终稿两者都不等，缺《维度概览》《合规准入》《附件》 |
| 6 | 合规准入落点 | `STD-RISK-POLICY` 属 risk 模块，但章节合同无独立位置 | 四类清单在 risk 内已产出，终稿压成一句话 |

### 1.3 根因归纳

- **方法层**：同一业务问题存在多个"权威"答案，运行期由 Agent 现场裁决，裁决结果因任务而异。
- **结构层**：章节结构由多个字段各自定义，没有单一结构源；编号由模型手写，顺序由模块完成先后决定。
- **交付层**：润色阶段没有"必需要素清单"，信息可以整节丢失。
- **运行层**：压缩窗口过小导致工作记忆反复清空；提交校验事后惩罚导致 79% 返工。

---

## 2. 已确认的口径（锁定为实现基线）

以下四条已经用户确认，实施时不得再作为可选方案讨论：

### D1. 硬门槛的效力：审批前提，不是否决

利息保障倍数、经营现金流连续为正等硬门槛，命中即写入**风控底线清单**与**审批前置条件**，**不推翻**五维加权总分与准入分级。

> 依据：标准报告"综合评分 89.41 分，基础测算授信金额 71.01 亿元；准入依据为 75 分＜综合分＜90 分，需以盈利修复、现金流闭环和担保缓释作为审批前提。"

### D2. 准入分数线：75 / 90

- `total >= 90` → 优先准入
- `75 < total < 90` → 有条件准入
- `total <= 75` → 不通过

弃用原件 70/85/86，保留变更记录与弃用理由。

### D3. 缺项评分：不计扣分，标注未取得

- 缺项**不作为零扣分**，也**不折算满分**，按"未取得"处理并在正文标注取数路径；
- 每个维度增加 `scoreStatus: complete | partial`：任一扣分规则输入缺失即为 `partial`；
- 维度得分 = 满分 − 已定义扣分；`partial` 维度照此计算，并在报告中显式标注；
- 总分 = 五维得分之和；`partial` 维度照常计入总分，缺项不阻断总分与分级；
- 报告须列出所有 `partial` 维度及其缺口，便于读者判断结论稳健性；
- 但正文**不得**声称"无风险""已满足"。

### D4. 报告结构：以标准报告为唯一结构

采用《企业信用评价分析报告》结构：维度概览 → 一、客户概要 → 二、风险评价 → 三、分项分析（六小节）→ 四、风险提示与授信建议 → 五、敏感性分析 → 附件一/二/三。

`package.yaml` 中七章式 `sections` 废弃。

---

## 3. 方案 A：领域资产单一事实源

### 3.1 新增方法清单

新增 `packages/photovoltaic-credit/method/credit-method.yaml`，把散落在 5 个文件中的判断收敛为一份：

```yaml
apiVersion: af.domain.method/v1
id: pv-credit-method
version: 1.0.0

scorecard:
  dimensions:
    - { id: industry,   title: 行业风险,     full: 25 }
    - { id: operations, title: 企业经营,     full: 25 }
    - { id: financial,  title: 财务健康度,   full: 30 }
    - { id: credit,     title: 信用行为,     full: 10 }
    - { id: supply,     title: 供应链稳定性, full: 10 }
  ruleSet: rules/reference-score.yaml
  aggregation: dimension_sum          # 由 partial_only 升级为可汇总
  missingInput:
    deduction: none                   # D3
    label: 未取得
    forbidClaims: [无风险, 已满足, 已核实无异常]

grades:                               # D2
  - { id: preferred,   label: 优先准入,   when: "total >= 90" }
  - { id: conditional, label: 有条件准入, when: "75 < total < 90" }
  - { id: rejected,    label: 不通过,     when: "total <= 75" }

gates:                                # D1
  semantics: condition
  items:
    - { id: interest-coverage, label: 利息保障倍数不低于 1.5 倍,
        metric: financials.metrics.interest_coverage.latest, rule: ">= 1.5", years: 1 }
    - { id: cfo-positive, label: 经营现金流连续三年为正,
        metric: financials.cashflow.operating_net, rule: "> 0", years: 3 }
  onFailure:
    writeTo: [风控底线清单, 审批前置条件]
    affectGrade: false

limit:
  rule: K-CALC-PV-LIMIT
  cmPolicy: theoretical_only          # C=M=1 仅作理论假设
  display: 与建议额度分列
```

报告须记录 `methodVersion` 与 `scorecardVersion`，用于审计追溯与回归对比。

### 3.2 评分可汇总化

`rules/reference-score.yaml`：

- 每条扣分规则补齐 `dimension`（industry / operations / financial / credit / supply）与 `base`；
- `aggregation` 由 `partial_only` 改为 `dimension_sum`；
- 新增派生项：`score.dimension.<id>`、`score.total`、`score.grade`；
- 未定义端点仍返回 `not_evaluable`，按 D3 记"未取得"。

### 3.3 合规准入归属

- 归属不变：`STD-RISK-POLICY`，owner `risk-analyst`；
- risk 模块的结果契约中增加结构化块 `compliance.admission`，包含四类清单（支持类 / 限制类 / 风控底线 / 投向建议），每项含 `item / verdict / basis / evidenceId`；
- 报告结构中该块对应 `三、分项分析（二）合规准入`，不得被压缩为正文一句。

### 3.4 文件级改动

| 文件 | 动作 |
|---|---|
| `method/credit-method.yaml` | 新增 |
| `package.yaml` | `decisionPolicy` 改为引用 method；`gates` 改 `condition`；废弃七章 `sections`，改引用 `delivery/report-shape.yaml` |
| `knowledge/decision-resolution.md` | 删除 2026-11-20 测试授权中"不算总分、硬门槛否决"条款；保留 C=M=1 理论边界 |
| `docs/photovoltaic-credit-test-adjudication.md` | 标记 superseded，指向本方案 |
| `knowledge/scorecard-completeness.md` | 阈值收敛为 75/90；保留原件 70/85/86 的变更记录 |
| `rules/reference-score.yaml` | 补 `dimension` / `base`；`aggregation: dimension_sum` |
| `delivery/report.md` | 并入 `delivery/templates/enterprise-credit.md`，保留一份 |
| `delivery/obligations.yaml` | `STD-RISK-POLICY` 增加 `reportAnchor: 三、分项分析（二）合规准入` |
| `knowledge/report-templates.md` | 由版式描述升级为形态契约说明 |

### 3.5 验收

- 用隆基 2025 复算：行业 20.50 / 经营 21.41 / 财务 27.50 / 信用 10.00 / 供应链 10.00 → **总分 89.41**，分级"有条件准入"，基础测算 71.01 亿；
- 全库检索"版本冲突""不采用五维总分""不计算总分"，命中应为 0；
- 构建期 lint 若发现同一方法存在两个阈值或两个分级来源，直接失败，不得留到运行期裁决。

---

## 4. 方案 B：报告形态契约（语义校准）

模板校准按**语义**而非字面：看这一节在不在、该有的要素有没有、结论对不对，允许标题措辞与小节合并差异。

### 4.1 唯一结构（D4）

模块是数据来源，章节是读者视角，映射固定：

| 报告章节 | 数据来源 |
|---|---|
| 维度概览（五维 + 得分） | scorecard |
| 一、客户概要 | subject（`STD-SUBJECT`） |
| 二、风险评价（分级 + 管理建议） | scorecard + decision |
| 三、分项分析（一）行业风险 | industry |
| 三、分项分析（二）**合规准入** | **risk（`STD-RISK-POLICY`）** |
| 三、分项分析（三）企业经营 | operations |
| 三、分项分析（四）财务健康度 | financial |
| 三、分项分析（五）信用行为 | risk（`STD-RISK-CREDIT`） |
| 三、分项分析（六）供应链稳定性 | operations（`STD-OPS-SUPPLY`） |
| 四、风险提示与授信建议 | recommendation |
| 五、敏感性分析 | sensitivity |
| 附件一/二/三 | 取证与口径汇编 |

此映射同时消除"章节编号错乱"与"合规准入消失"，不再依赖模块完成顺序。

### 4.2 契约的三层定义

新增 `delivery/report-shape.yaml`：

**第一层：意图（intent）** —— 只约束"讲到没有"，不约束标题文字。

```yaml
- id: compliance-admission
  intent: 按支持类/限制类/风控底线/投向建议四类逐项判定
  mustCover: [四类清单, 每项通过与否, 判定依据]
  synonyms: [合规准入, 准入合规, 准入清单, 四类清单, 信贷投向]
```

**第二层：要件（artifact）** —— 约束"表/图/评分块在不在"，按列的语义角色匹配。

```yaml
artifacts:
  - id: dimension-overview
    type: score-block
    mustShow: [五个维度, 满分, 得分]

  - id: financial-solvency
    type: table
    columnRoles: [指标, 期间值(3年), 同业或基准, 变化与原因, 风险评价]
    # 「行业均值 / 同业均值 / 基准 / 对标」均映射到 同业或基准

  - id: compliance-lists
    type: checklists
    mustShow: [支持类, 限制类, 风控底线, 投向建议]
    verdicts: ["✅", "❌"]
```

**第三层：保真（fidelity）** —— 唯一硬阻断。

- 正文所有数值必须可回溯到已验收 claim，不得出现来源不明的数字；
- 结论方向必须与已验收模块一致；
- 禁止内部标识符：`find_*`、`ev_*`、`artv_*`、`OB-*`、`STD-*`、`K-*`、`not_evaluable`；
- 必需 intent 不得缺失。

### 4.3 校验流程

| 层级 | 手段 | 结果 |
|---|---|---|
| 结构锚点 | 确定性检查（章节树、表列角色、评分块、顺序） | 缺失或错序 → 阻断 |
| 语义覆盖 | 规则锚点（关键词/同义词/章节位置）判定 intent 是否覆盖；LLM rubric 仅作辅助复核 | 规则锚点缺失 → 阻断；LLM 结论默认 advisory，不单独阻断 |
| 事实保真 | 数值集合比对、结论极性比对、标识符扫描 | 不符 → 阻断 |
| 版式风格 | 仅给建议 | 不阻断 |

说明：LLM rubric 只用于"规则锚点拿不准"的边界情况，且必须双跑一致才可作为阻断依据；其余情况一律以确定性检查为准，避免增加模型调用与判定抖动。

### 4.4 容忍与阻断清单

容忍（明确写进契约，防止退化为逐字比对）：

- 标题措辞、副标题层级可不同；
- 小节可合并或拆分，只要 intent 全覆盖且顺序不乱；
- 表格列顺序可调整，列角色齐全即可；
- 可增加额外分析，但不得挤掉必需项。

阻断：

- 必需 intent 缺失；
- 数值不可回溯或结论与模块冲突；
- 出现内部标识符；
- 章节顺序与契约冲突（如敏感性排在授信建议之前）。

### 4.5 验收

以本次生成报告回放，应精确报出四类阻断：

1. 缺 `dimension-overview`；
2. 缺 `compliance-admission`；
3. 章节顺序错误（七在六前）；
4. 财务表缺"变化与原因""风险评价"两个列角色。

而"客户概要与评价摘要"这类改名**不得**判错。

---

## 5. 方案 C：交付润色保真

保留主 Agent 单次润色，保证阅读连贯；在其前后加两道保险，不改变写作方式。

1. **输入**：已验收章节草稿 + claim 包（数值、期间、口径、来源）。
2. **输出**：报告正文。覆盖关系由校验器从正文与 claim 绑定反推，**不由模型自述**。
3. **事后校验**：intent 覆盖、数值子集、结论极性、必需小节。
4. **失败处理**：只给定点修复指令（例："合规准入整节缺失，请从 risk 模块 5.x 补入四类清单"），不整篇重写。

润色红线（写入 `formal-instructions.md`）：

- 允许：改写、合并同义段、调整叙述顺序、压缩重复；
- 禁止：增删事实、修改数值、改变结论方向、丢失必需小节。

---

## 6. 方案 D：运行层

### 6.1 压缩与记忆

#### 6.1.1 事实核对

| 结论 | 依据 |
|---|---|
| 压缩本身几乎不耗时 | `compaction.started → completed` 实测 5–15ms |
| 摘要不是模型生成 | `compaction_summary()` → `save_checkpoint()` → `checkpoint_snapshot()` + `render_checkpoint()`，SQLite 直读，无模型调用 |
| 摘要上限 8000 字符 | `config.rs` `default_checkpoint_chars()` |
| 触发点是窗口减 reserve | reserve 31967 / 128K → 约 96K 触发 |
| 真正的膨胀源是工具结果 | industry 2.3M 字符、operations 1.87M、financial 0.77M；按中文约 1.6 字符/token ≈ 1.4M token，96K 一个周期 → 约 16 次，与实测吻合 |

由此得到两个结论：

1. **压缩不是耗时来源，而是记忆丢失来源**；
2. **调大 `keepRecentTokens` 会让压缩更频繁**（压缩后基线更大，距触发点更近），方向相反，不应采用。

#### 6.1.2 首要修正：窗口配置与模型能力不一致

| 来源 | contextWindow | maxTokens |
|---|---|---|
| `var-rust/pi-agent/models-store.json`（模型真实能力） | **1,000,000** | 384,000 |
| `app_settings.profiles`（AF 实际使用） | **128,000** | 32,768 |
| `var-rust/pi-agent/models.json`（下发 Pi） | 128,000 | 32,768 |

扩展的 `AF_CONTEXT_WINDOW` 取自 profile，因此压缩阈值被压到约 96K，模型 87% 的窗口未被使用。

按窗口修正后的阈值：

| 窗口 | reserve | 触发点 |
|---|---|---|
| 128K（现状） | 31,967 | ≈96K |
| 256K | 48,663 | ≈207K |
| 1M（模型真实值） | 145,706 | ≈854K |

仅此一项，industry 模块的压缩次数从 16 次降到约 2 次。**本方案不更换模型**，而是把 profile 的 `contextWindow` 配置成模型真实值。

附带核对：模型库声明 `api: openai-completions`，AF 下发 `api: openai-responses`，二者需统一。

#### 6.1.3 三层记忆

即使窗口修正后，工具结果体积和重复读仍需治理。按三层组织：

**L1 会话上下文（压小）**

- `af.material_read` 单次返回设上限（8–12K 字符），超出走分页；
- 优先 `af.table_parse`：本次运行 0 次调用，而它能直接返回结构化表，比整段范围读省一个数量级；
- 提交失败只重发差异（targeted-patch 已有机制），不整篇重发。

**L2 任务工作记忆（留住）**

- 新增 `execution_scratch`：`{锚点 → 值/单位/来源/是否已提交}`，由工具在抽取和计算时**自动写入**，不依赖模型自觉；
- 现状只保留"已确认 findings + 工具返回的 evidence 数组"，模型算出但尚未提交的中间值在压缩时直接丢失，这是重复读年报的直接原因；
- checkpoint 预算从 8K 提到 16K，并按优先级分配：**未提交事实 > 已验收结论 > 复审意见 > 历史结果**，超长先丢最后一级。

**L3 事实库（按需取）**

- `af_context_read` 返回需精简（当前会返回整章 body）；
- 压缩后的提示改为"先用 selector 校验关键值，再决定是否回读原文"。

#### 6.1.4 读账本

新增 `material_read_ledger`：同一 `materialVersionId + range` 二次请求时，直接返回"已读过，锚点是 X，提取值为 Y"，并要求说明重读理由。本次重复率 13%–40%，该项可直接消除大部分无效往返。

#### 6.1.5 参数建议

| 参数 | 现状 | 建议 |
|---|---|---|
| `contextWindow` | 128K | **改为模型真实值 1M（必做）** |
| `maxTokens` | 32K | 与模型能力对齐（输出目标仍按 16K 上限控制） |
| `keepRecentTokens` | 4K | **保持 4K，或降到 2–3K**（调大反而增加压缩频率） |
| `checkpoint_max_chars` | 8K | **16K + 优先级预算** |
| `target_output_tokens` | 16K | 8K（可选，窗口可用输入增加约 7K） |
| 模型选择 | deepseek-flash | **不更换** |

验收：每模块压缩 ≤ 3 次（窗口修正后预期 ≤ 2）；重复读率 < 10%。

### 6.2 提交预检

52 次提交失败 41 次（79%），失败类型均为机械错误：单位未标注、quote 非连续原文、指标键冲突、`findingRefs` 未绑定。

改动：

- 提交前批量预检，一次返回全部错误；
- 错误信息给出"改哪里、改成什么形态"；
- 目标失败率 < 10%。

### 6.3 DAG 编排边界

不改动主 Agent 的编排决策权。方案只提供准确的依赖与并行能力信息（哪些义务可并行、哪些必须串行），由主 Agent 自行决定，不预设"敏感性并入财务"等结构调整。

### 6.4 取数

`locate` 常返回空，Agent 只能猜 offset 扫读。三项改动：

1. 材料大纲接口（标题/表格索引），让读取从"扫读"变为"按锚点取块"；
2. **`af.table_parse` 设为首选路径**，原始范围读取作为兜底；本次运行该工具 0 次调用；
3. `material_read_ledger` 去重（见 6.1.4）。

### 6.5 运行度量

每次任务输出一份运行报告：调用数、输出 token、校验失败数、压缩次数、重复读数、各阶段耗时。用于回归对比，不进入交付正文。

---

## 7. 实施顺序

| 阶段 | 内容 | 依赖 |
|---|---|---|
| P0-1 | 方法清单 + 评分可汇总（方案 A） | 无 |
| P0-2 | 窗口配置修正（6.1.2） | 无，可独立先做 |
| P0-3 | 下游包引用检查与迁移（旧七章结构） | 依赖 A 的结构定义 |
| P1-1 | 报告形态契约 + 三层校验（方案 B） | 依赖 A 的结构定义 |
| P1-2 | 压缩与记忆：三层记忆 + 读账本（6.1.3–6.1.5） | 依赖 P0-2 |
| P1-3 | 润色保真（方案 C） | 依赖 B 的 intent 清单 |
| P2-1 | 提交预检（6.2） | 无 |
| P2-2 | 取数与度量（6.4 / 6.5） | 无 |

P0 完成前不改动任何运行逻辑，避免口径未收敛时引入新回归。

---

## 8. 回归用例与验收基线

### 8.1 数值回归

隆基 2025 年案：

- 五维：20.50 / 21.41 / 27.50 / 10.00 / 10.00；
- 总分 89.41 → 有条件准入；
- 基础测算 71.01 亿元（3 年期循环）；
- 硬门槛两项失败 → 写入风控底线与审批前置条件，不改变分级。

来源标注：以上数值取自标准报告《隆基绿能科技股份有限公司信用评价分析报告》，定位为"复现基线"。若复算结果与基线不一致，须先定位口径差异并记录，不得直接修改基线。

### 8.2 结构回归

报告须包含：维度概览、客户概要、风险评价、分项分析六小节（含合规准入）、风险提示与授信建议、敏感性分析、附件一/二/三。

### 8.3 语义回归

对同一份报告，以下变异应**通过**：标题改名、小节合并、表格列换序、增加补充分析。
以下变异应**阻断**：删除合规准入、删除维度概览、调整章节顺序、替换任一数值、改写结论方向。

### 8.4 效率回归

| 指标 | 现状 | 目标 |
|---|---|---|
| 端到端耗时 | 52.8 分钟 | 25–30 分钟 |
| 提交失败率 | 79% | < 10% |
| 每模块压缩次数 | 5–16 | ≤ 3 |
| 同材料重复读 | 13%–40% | < 10% |
| 报告阻断项 | 4 类 | 0 |

---

## 9. 风险与回滚

- **结论变化风险**：D1 使同类客户从"拒绝 0 元"变为"有条件准入 + 测算额度 + 前置条件"。属业务口径确认结果，报告须显式记录 `methodVersion` 与 `scorecardVersion`。
- **资产兼容风险**：`credit-report`、`bank-credit`、`bank-credit-research` 等包可能引用旧七章结构或旧分数线，需列入 P0-3 做全量引用检查，并给出逐包迁移清单。
- **窗口配置风险**：`deploy/af.config.yaml` 中"不得虚增 contextWindow"的约束仍然有效；本次调整为模型真实值，须保留能力证明（`models-store.json`）与变更记录，避免被误判为绕过检查。
- **回滚方式**：方法清单、形态契约与 profile 配置均为独立资产，出问题时可整体回退到上一版本，不影响运行代码。

---

## 10. 落地记录（实施状态）

### 10.1 已完成

| 阶段 | 落地内容 | 验证 |
|---|---|---|
| P0-1 | `method/credit-method.yaml` 成为方法单一事实源；`reference-score.yaml` 每条扣分规则补 `dimension`/`base` 并改为 `dimension_sum`；新增 `verticals/credit/scorecard.rs`（五维汇总、`partial` 语义、75/90 分级、门槛按条件输出）；`decision.rs` 走 `resolve_by_method`；两处知识文件改写，旧裁定标记 superseded | scorecard 5 项测试；隆基基线 89.41 → 有条件准入 |
| P0-2 | 运行库 `app_settings.profiles` 已为 `contextWindow=1,000,000`、`maxTokens=384,000`；`keepRecentTokens` 保持 4K；checkpoint 预算 8K→16K | 运行库实查；全量测试 |
| P0-3 | 光伏包章节去编号、删除 `reportGroups`、交付模板合并为 `templates/enterprise-credit.md`；`credit-report` 模块标题去编号并改述为 D4 映射；`credit-build-validation` 的旧阈值 issue 改为已裁决 | domain 54 项测试；全量 603 项测试 |
| P1-1 | 新增 `delivery/report-shape.yaml`（11 个意图、artifact 列角色、fidelity 禁止项）与 `report_shape.rs` 确定性校验，接入 `af.deliver`；标题措辞、合并拆分、列换序均容忍 | report_shape 4 项测试 |
| P1-2 | `af.material_read` 增加读账本：同一执行内相同材料区间二次读取只返回回执与证据锚点，`rereadReason` 可强制回看；checkpoint 增加本执行已完成计算（`recentCalculations`），未提交中间值不再随压缩丢失 | 全量测试 |
| P1-3 | 润色红线与“不得整篇重写/定点补全”写入正式指令 | 包 lint |
| P2-1 | `af.submit_result(precheck=true)` 只读预检：缺单位、同期间同口径取值冲突一次返回 | 全量测试 |
| P2-2（部分） | 指令明确 `af.table_parse` / `locate` 优先、禁止整份扫读；读账本已落地 | 包 lint |

结构校验的两处配套调整：

- 声明了 `reportShape` 的包不再要求交付模板内嵌全部章节锚点（结构由形态契约负责）；
- `template_sections` 在模板存在显式锚点时按锚点（任意标题层级）识别交付单元，未锚定的章节标题只作阅读结构，不再被误当作取数章节。

### 10.2 逐包迁移清单（P0-3）

| 对象 | 旧结构引用 | 处理 |
|---|---|---|
| `packages/photovoltaic-credit/package.yaml` | 七章 `sections` + `reportGroups` | 章节去编号；删除 `reportGroups`；`template` 指向 `delivery/templates/enterprise-credit.md` |
| `packages/photovoltaic-credit/delivery/report.md` | 七章模板 | 删除，只保留 `templates/enterprise-credit.md` 一份 |
| `packages/photovoltaic-credit/delivery/templates/enterprise-credit.md` | 无内部锚点 | 在 D4 章节/小节补 8 个内部锚点（subject/industry/risk/operations/financial/recommendation/sensitivity/missing），锚点不进入正文 |
| `packages/credit-report/build.yaml` | 模块标题带七章编号 | 标题去编号，scope 改为 D4 章节映射；模块 ID、`sectionKey`、13 条标准不变，DAG 不受影响 |
| `packages/credit-build-validation/build.yaml` | “70/85/86 与 75/90 未裁决” | 更新为已裁决 75/90（引用方法清单）；仍排除评分与额度模块 |
| `packages/common-credit/package.yaml` | 一~八章 `sections` | 未迁移：作为其他行业包的共享基座，光伏包已整包覆盖；待其他行业包采用 D4 时同步 |
| `scenarios/bank-credit-research/templates/report.md` | 七章场景模板 | 未改：仅用于首次导入，运行期由领域包模板覆盖 |

### 10.3 尚待补做

- 运行库包同步与重启：`af-server --config deploy/af.config.yaml --sync-packages` 需先停止当前 debug server（其持有数据目录锁）。
- `openai-responses`（AF 下发）与 `openai-completions`（`models-store.json`）的 API 兼容性核对；当前运行可用，未改动连接配置。
- 材料大纲接口（标题/表格索引）与 6.5 的运行度量报告尚未实现；本轮先以读账本与指令约束降低重复读。
- 下一次隆基回归需对比：端到端耗时、提交失败率、每模块压缩次数、同材料重复读、报告阻断项。
