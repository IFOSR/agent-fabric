# 领域包（Domain Package）设计与接入方案

> 状态：草案 v0.1，待评审。
> 目标：让 AF 的核心架构不变，把「一个垂直领域的知识、规则、政策、交付标准」做成可安装、可版本化、可回放的**领域包**，插进 AF 的四个端口，从而以接近零改码的成本迁移到一个新的垂直领域。
> 参照对象：`harness-credit`（光伏信贷的规则与政策来源）。其公司级数据（隆基/通威）与 AF 演示案例（宁德时代）**一律视为案例**，不进入知识层。

---

## 1. 结论摘要

1. **AF 目前的领域知识通道全部是"语义通道"**：角色 Prompt、知识文本、Skill 正文、交付模板、检查点。它们只影响模型措辞，不产生确定性。
2. **AF 只有一条执行通道**：声明式插件 `http-connector`（只读）。规则恰好不在这条通道上。
3. 因此"准入类规则"的可靠性不能靠 Skill 承载，必须靠**服务端必由闸门**：Agent 是否愿意执行不影响结果。
4. 迁移一个垂直领域只需要提供**一个包**，包只碰四个端口（Context / Check / Delivery / Replay），核心代码不出现任何行业分支。
5. 领域资产分四类：**知识、政策、快照、案例**。只有前三类参与判定，案例只用于回放。
6. 每条知识/规则必须带**权威等级 A/B/C**。B 级且 `confirmed` 才允许阻断，未确认只能提示；C 级永不参与判定。

---

## 2. 两平面模型（本次澄清的核心）

### 2.1 两个平面

```
构建面（Bind & Provision）                         使用面（Run）
────────────────────────────────────              ──────────────────────────────────
行业知识 / 银行政策 / 规则 / 模板                   一次请求：标的（公司/代码）
公司案例（fixtures，仅回放）                        + 可选本次材料
数据源连接（内网接口 / 数据库 / 第三方）             + 用户诉求
角色与 Prompt / Skill
        │                                                  │
        │ 一次性配置 + 专家确认                             │ 每次执行
        ▼                                                  ▼
不可变 revision（版本钉住）  ────────────────────→  任务快照 → Agent → 闸门 → 报告
```

| 问题 | 构建面 | 使用面 |
|---|---|---|
| 谁发起 | 部署方 / 客户管理员 / AF 内置构建助手 | 客户经理 |
| 频次 | 一次性 + 后续维护 | 每笔业务 |
| 行业知识 | ✅ 在这里进 | ❌ **禁止**（不允许一次请求里临时加一条行业规则） |
| 公司资料 | 历史案例可作 fixture（只回放） | ✅ 本次标的材料 |
| 数据源对接 | ✅ 连接、授权、验证 | ❌ 只"取数"，不"配置" |
| 生效范围 | 之后新建的任务 | 仅本任务 |
| 校验 | lint + replay + 专家签字 | 两个闸门 |

### 2.2 三条不变量

1. **使用面不得修改知识与规则。** 一次请求里上传的材料只能进任务材料区，不能提升为全局知识。
2. **构建面的变更不得影响已创建任务。** 任务创建时钉住 revision 快照；后续包升级只影响新任务。
3. **数据源连接属于构建面。** 运行期只做取数调用；连接的撤销必须对旧任务即时生效（AF 已有该语义）。

### 2.3 与现有代码的对应

| 概念 | 已有实现 | 现状 |
|---|---|---|
| 构建面资料 | `scenario_sources` / `scenario_source_versions` | ✅ 已落地 |
| 使用面材料 | `artifact_versions` + `materials.rs` | ✅ 已落地 |
| 构建面连接 | `scenario_connections` + `connection_grants` + `af.plugin_call` | ✅ 已落地（只读） |
| 版本钉住 | revision / `for_task()` / 任务快照 | ✅ 已落地 |
| **领域包** | 无 | ❌ 缺 |
| **规则资产 + 闸门** | 无 | ❌ 缺 |

结论：**两平面所需的地基已经在了，缺的是"包"这一层抽象和"闸门"这一执行体。**

---

## 3. 现状审计：8 个插入点，3 个可用、5 个断裂

| # | 能力 | 现状 | 证据 | 新垂直包插入后的后果 |
|---|---|---|---|---|
| 1 | 场景包 + 不可变修订 + 任务快照 | ✅ | `service.rs:550/508` | 地基正确 |
| 2 | 角色目录自动注入 | ✅ | `schema.rs::role_catalog_text` | 新角色可被发现 |
| 3 | Skill 按角色注入 + 分页读取 | ✅ | `service.rs:2118`、`real.rs:245` | 可承载方法论 |
| 4 | 知识模型 | ❌ 纯文本块、全角色全量注入 | `schema.rs:102-114`、`real.rs:239-241, 290` | 行业知识会灌进每一个 Agent |
| 5 | 知识校验 | ❌ 只查"text 非空" | `service.rs:1256-1262` | 重复 ID / 未确认口径可进运行态 |
| 6 | 规则执行 | ❌ 无确定性校验，仅模型验收 | `real.rs:2398` | **阈值与公式无人核对** |
| 7 | 报告渲染 | ❌ 硬编码信贷章节与 finding 前缀 | `report.rs:110,124-230` | 新垂直模板章节全部退化为"待补充" |
| 8 | 确定性模拟运行时 | ❌ 硬编码信贷 | `simulation.rs`（12 处）、`material_by_name("授信申请")` | 新包没有可复现回归 |

结构性缺口三项：**无包抽象、无分层（common/family/industry）、无引用闭环（finding 不记规则 ID）**。

> 第 7、8 项已被 `scenario-workspace-implementation.md §7.4 / §14.2` 记录为已知差距，本文与其一致，不另立方案。

---

## 4. 领域资产四分法与权威等级

### 4.1 四类资产

| 类型 | 定义 | 例子 | 参与判定 | 形态 |
|---|---|---|---|---|
| **Knowledge 知识** | 相对稳定的行业口径、方法、结构性事实 | 资产负债率公式、弃光率口径、产业链位置、产业族风险因子 | ✅ | md 条目 + 稳定 ID |
| **Policy 政策** | 银行/监管对某行业的准入规则 | 光伏正面/负面清单、70% 底线、四证齐全 | ✅（须 confirmed） | yaml 条款 |
| **Snapshot 快照** | 有时效的行业数据 | 2025 新增装机 3.17 亿千瓦、弃光率 5% | ⚠️ 仅基线，须本次复核 | md + `asOf` |
| **Fixture 案例** | 具体公司的数据 | 隆基/通威财务、宁德时代演示授信诉求 | ❌ 仅回放 | json |

**判定原则：公司永远不是知识。** 一家公司的财务数字、授信诉求、评级结论，只能进 fixture 或任务材料。

### 4.2 权威等级（三问定级）

| 等级 | 三问 | 典型来源 | 产品后果 |
|---|---|---|---|
| **A** | ① 能给原始文件具体定位（URL / PDF 页 / sheet+单元格）② 第三方可独立复算 ③ 公开一手 | 年报原文、交易所公告、国家能源局/统计局、监管文书 | 可作判定依据；可作回放锚 |
| **B** | ① 只能给"文件名 + 条款/页"，原件不在库 ② 需机构确认 ③ 机构整理稿 | 银行规则整理稿、券商研报、协会报告 | 可作判定依据，**必须 `confirmed` 且标 B** |
| **C** | 三问全不过 | 演示设定、公司个案数据、AI 起草的知识 | **永不参与判定**，只做 fixture / 示例 / 方法 |

### 4.3 B 级闸门策略（决议）

| authority | status | 允许 severity | 效果 |
|---|---|---|---|
| A | confirmed | `error` | 违反 → 阻断 finding 确认 |
| A | pending | `warning` | 违反 → 提示，不阻断 |
| **B** | **confirmed** | **`error`** | **违反 → 阻断（按决议执行）** |
| B | pending/suggested | `warning` | 违反 → 仅提示 |
| C | 任意 | 禁止配置为规则 | lint 直接拒绝安装 |

---

## 5. 逻辑架构

### 5.1 分层与端口

```
╔══════════════════════════════════════════════════════════════════════════════╗
║  L0  平台层（不变，不认识任何行业）                                           ║
║  plan / delegate / review_result / audit / quota / recover / session         ║
║  唯一新增认知：四个端口，核心代码不含 industry 分支                             ║
╚═══════════╤══════════════════════════════════════════════════════════════════╝
            │ ① 任务创建：把领域包解析为不可变快照
╔═══════════▼══════════════════════════════════════════════════════════════════╗
║  L1  包注册与解析层  Package Loader + resolve()                              ║
║  ┌────────────────────────────────────────────────────────────────────┐      ║
║  │ package.yaml                                                        │      ║
║  │   layers: [common-credit, family:new-energy, industry:photovoltaic]  │      ║
║  │   assets: knowledge / policy / snapshot / rules / delivery / fixtures│      ║
║  └────────────────────────────────────────────────────────────────────┘      ║
║  能力：分层合成（下层 override 上层）、lint 静态校验、来源与 authority 检查     ║
║  产出：EffectiveScenario（不可变，钉在 revision 上）                          ║
╚═══════════╤══════════════════════════════════════════════════════════════════╝
            │
   ┌────────┴──────────┬──────────────────┬──────────────────┐
   │ P1 ContextPort    │ P2 CheckPort     │ P3 DeliveryPort  │ P4 ReplayPort
   ▼                   ▼                  ▼                  ▼
╔══════════════╗ ╔════════════════╗ ╔══════════════╗ ╔════════════════╗
║ L2 上下文层  ║ ║ L4 闸门层      ║ ║ L3 交付层    ║ ║ L5 回放层      ║
║ 角色过滤+预算║ ║ 服务端必由执行 ║ ║ 章节→结论绑定║ ║ fixture 比对   ║
║ 索引+按需读  ║ ║ 纯函数、三态   ║ ║ 由包声明     ║ ║ + 差异归因     ║
╚══════╤═══════╝ ╚═══════╤════════╝ ╚══════╤═══════╝ ╚═══════╤════════╝
       │                 │                 │                │
       ▼                 │                 │                │
╔══════════════╗         │                 │                │
║ L6 执行层    ║─────────┘                 │                │
║ Pi Agent     ║  finding 提交时被核对      │                │
║ 检索/取证    ║  结论无法绕过             │                │
╚══════╤═══════╝                           │                │
       ▼                                   ▼                ▼
╔══════════════════════════════════════════════════════════════════════╗
║  L7  产物与审计层                                                     ║
║  findings(+citations K-ID) / evidence(+locator) / report / audit      ║
║  每次判定记录：规则 ID + 包版本 + 三态 + 输入字段                       ║
╚══════════════════════════════════════════════════════════════════════╝
```

### 5.2 四端口职责

| 端口 | 领域提供 | 通用机制 | 执行者 | 确定性 | 能否绕过 | 可承载 |
|---|---|---|---|---|---|---|
| **P1 Context** | knowledge / policy / snapshot | 按角色过滤 + token 预算 + 索引；大文件走 `af.knowledge_read` | 服务端注入 | 确定 | Agent 可不读 | 方法论、判断口径 |
| **P2 Check** | rules（threshold / formula / assert） | 新增 checker，挂 `af_finding_commit`、`af_report_render` | 服务端 | **完全确定** | **不能** | 准入、底线、额度、证据完整性 |
| **P3 Delivery** | delivery 模板 + `sections[].bind` | 替换 `report.rs` 硬编码为声明式匹配 | 服务端 | 完全确定 | **不能** | 报告结构、必答章节 |
| **P4 Replay** | fixtures | replay 命令 + 差异归因 | 服务端 | 完全确定 | 不适用 | 包自身的验收 |

### 5.3 四端口与资产映射

```
knowledge ─→ P1（正文 + 索引）
policy    ─→ P1（正文）+ P2（可判定条款）
snapshot  ─→ P1（带 asOf，标注"需复核"）
rules     ─→ P2
delivery  ─→ P3
fixtures  ─→ P4
```

---

## 6. 请求时序与两个闸门

```
用户提交（标的 + 可选材料 + 诉求）
   │
   ├─① 任务创建 → 读 revision → 解析包 → 不可变快照
   │       （规则集 / 知识切片 / 章节绑定 / 数据源连接，全部钉版本）
   │
   ├─② 主 Agent 规划 → 委派子 Agent
   │       （Prompt + 知识索引 + 本角色可见的规则摘要）
   │
   ├─③ 子 Agent 检索公开信息 / 调已授权数据源 / 读本次材料 → 产出 finding
   │       │
   │       └─④ 【闸门 1】af_finding_commit
   │            · finding 引用的 K-RULE-* 逐条求值
   │            · pass          → CONFIRMED
   │            · fail(error)   → SUGGESTED（进不了报告）+ 可读原因
   │            · fail(warning) → CONFIRMED + 校验提示
   │            · not_evaluable → UNVERIFIED（列入缺口，不下结论）
   │
   ├─⑤ 主 Agent 验收（review_result，仍是模型判断）
   │
   ├─⑥ 【闸门 2】af_report_render
   │            · 每个数字可追到 CONFIRMED finding + 证据 locator
   │            · 章节绑定由包声明；缺失章节标 pending
   │            · 未通过 → 拒绝渲染该章节，而不是补一段话
   │
   └─⑦ 报告 + 证据链 + 审计（规则 ID / 包版本 / 三态 / 输入字段）
```

**④ 与 ⑥ 是物理上无法绕过的两个点。** Skill 参与不了，因为它的内容只存在于 ③ 的上下文里。

### 6.1 为什么必须是闸门而不是 Skill/Tool

| | Skill | 可调用 Tool/插件 | **闸门** |
|---|---|---|---|
| 谁决定执行 | Agent | Agent | **服务端** |
| 能否跳过 | 能 | 能 | **不能** |
| 结果形态 | 上下文文本 | 工具返回，可转述 | 结构化判定，直接改写 finding/报告状态 |
| 审计 | 无 | 有调用痕迹 | 判定痕迹 + 规则版本 |
| 适用 | 方法论 | 取数、辅助计算 | 准入、底线、额度、必答项 |

可靠性四要素，缺一即退化为建议：**必由路径 + 服务端执行 + 三态判定 + 不可协商且可回放**。

---

## 7. 领域包契约

### 7.1 目录布局

```
packages/photovoltaic-credit/
  package.yaml
  knowledge/            # 行业知识与方法（md，条目化）
  policy/               # 银行政策条款（yaml）
  snapshot/             # 时效数据（md，必带 asOf）
  rules/                # 可判定规则（yaml）
  delivery/report.md    # 模板 + 章节绑定
  fixtures/             # 公司案例（json，仅回放）
```

分层通过 `layers` 声明，包本身可以只提供"差量"：

```
common-credit            # 通用信贷：财务口径、证据规则、准入分级、报告骨架
  └ new-energy           # 产业族：产能周期、政策依赖、技术迭代、原材料波动、出口
      ├ photovoltaic     # 光伏插件
      └ battery-storage  # 电池储能插件
```

### 7.2 package.yaml

```yaml
apiVersion: af.domain/v1
id: photovoltaic-credit
version: 2.3.0
requires:
  af: ">=1.5"
  packages: [common-credit@^1.0, new-energy@^1.0]
layers: [common-credit, new-energy, photovoltaic]

assets:
  knowledge:
    - id: K-MET-FIN-01
      file: knowledge/metric-financial.md
      kind: metric              # metric | method | rule | evidence | meta
      roles: [financial-analyst, main]
      authority: A
      status: confirmed
      sourceRef: "企业会计准则 / 年报合并报表口径"
  policy:
    - id: K-POL-PV-B03
      file: policy/photovoltaic.yaml
      authority: B
      status: confirmed
      sourceRef: "光伏滤网规则更新-0413.xlsx / 准入底线"
  snapshot:
    - id: K-SNAP-PV-2025
      file: snapshot/photovoltaic-2025.md
      asOf: 2025-12
      authority: A
      status: confirmed
  rules:
    - id: K-RULE-FIN-01
      file: rules/financial.yaml
  delivery:
    template: delivery/report.md
    sections:
      - key: industry
        bind: { findings: ["industry-*", "main-industry"], roles: [industry-analyst] }
        required: true
  fixtures:
    - case: longi-2025
      file: fixtures/longi-2025.json
```

### 7.3 三个建设面的输入来源

| 构建面输入 | 来源 | 落地资产 | 校验 |
|---|---|---|---|
| 行业报告、协会数据 | 上传 / 检索 | knowledge、snapshot | authority 判定 + asOf |
| 银行规则文件 | 上传 | policy、rules | 专家确认 → `confirmed` |
| 内网数据接口 | 连接配置 | `scenario_connections` | 连接验证 + 授权 |
| 历史案例 | 上传 | fixtures | 只回放，不判定 |

---

## 8. 规则 DSL 与三态判定

只做三类检查，不引入通用规则引擎、不执行任意代码。

### 8.1 threshold

```yaml
- id: K-RULE-FIN-01
  authority: B
  status: confirmed
  check: threshold
  metric: financials.metrics.ebitda_margin.latest
  op: "<"
  value: 0.10
  unit: ratio
  severity: error
  on_fail: downgrade_finding     # downgrade_finding | mark_section
  businessMeaning: EBITDA 利润率低于 10%，盈利现金化能力不足
  affects: [risk_admission_advice, detailed_analysis]
  sourceRef: "光伏滤网规则更新-0413.xlsx / 风险评估-客户 / EBITDA利润率"
```

### 8.2 formula

```yaml
- id: K-CALC-LIMIT-01
  authority: B
  status: confirmed
  check: formula
  expr: "((Dm/(1-Dm) - L0/EQU) * NA + L0) * Di * C * M"
  inputs:
    L0:  { metric: credit_limit_calculation.L0_total_liabilities }
    EQU: { metric: credit_limit_calculation.EQU_owner_equity }
    NA:  { metric: credit_limit_calculation.NA_effective_net_assets }
    Dm:  { metric: credit_limit_calculation.Dm_asset_liability_ratio }
    Di:  { metric: credit_limit_calculation.Di_interest_bearing_debt_ratio }
    C:   { metric: credit_limit_calculation.C_adjustment_factor }
    M:   { metric: credit_limit_calculation.M_adjustment_factor }
  constraints: ["EQU != 0", "0 <= Dm < 1"]
  tolerance: { absolute: 1.0, unit: cny }
```

### 8.3 assert

```yaml
- id: K-ASSERT-EVD-01
  check: assert
  when: finding.cites_industry_data
  require: evidence.any(authority == A)
  severity: warning
  businessMeaning: 行业结论至少需要一条 A 级一手来源
```

### 8.4 三态语义

| 结果 | 触发条件 | finding 状态 | 报告表现 |
|---|---|---|---|
| `pass` | 满足 | CONFIRMED | 正常渲染 |
| `fail` (error) | 违反且 severity=error | **SUGGESTED** | 不进报告；章节标"未通过校验" |
| `fail` (warning) | 违反但 severity=warning | CONFIRMED + 标注 | 渲染 + 校验提示 |
| `not_evaluable` | 输入缺失 / 口径未确认 | **UNVERIFIED** | 列入缺口，不下结论 |

**缺数据必须是第三态，不能判 fail。**（参照 harness-credit 的 `coverageGaps` / `needs_facts` 语义。）

---

## 9. 校验门禁

### 9.1 lint（静态，安装时）

拒绝条件（error 级）：

1. ID 重复或不符合 `K-<CLASS>-<SUBJECT>-<NN>`；
2. `authority` 缺失或为 C 却配置为 rule；
3. `rules.inputs` 引用的 metric 不在 knowledge/snapshot 中声明；
4. threshold 缺 `unit` 或 `op`；formula 缺 `constraints`；
5. `delivery.sections[].key` 与模板 `{#key}` 不一致，或 key 重复；
6. `roles` 引用了包内/场景内不存在的角色；
7. `fixtures` 引用的 case 文件缺失；
8. 分层依赖（`requires.packages`）不存在或版本不满足。

警告（warning 级）：`pending` 条目占比超过阈值（默认 20%）、snapshot 缺 `asOf`、method 类知识无 `sourceRef`。

### 9.2 replay（动态，发布时）

```
fixture 输入 → 生成事实 → 执行规则 → 比对 expectations
差异必须归因到某个 K-ID 或某条 fixture 字段，归因不到即为"包缺陷"
```

**replay 只能证明内部自洽**（同一套输入下结论可复现）；**外部正确性**必须靠人工抽样回到原文（A 级来源）。两者不得混称"验收通过"。

### 9.3 audit

- 每次判定记录：`ruleId + packageVersion + verdict + inputs + findingId`；
- finding 增加 `citations: [K-*]`；
- 报告附录可展开"结论 → 规则 → 来源"三级链。

---

## 10. 改造清单

| 端口/层 | 改动 | 位置 | 估算 | 兼容性 |
|---|---|---|---|---|
| P1 Context | `KnowledgeDef` 增 `kind/roles/authority/asOf/status/sourceRef`；注入过滤与预算；新增 `af.knowledge_read` | `schema.rs:102`、`real.rs:239-292` | ~180 行 | 加字段，默认值兼容 |
| P2 Check | 新增 `rules/checker.rs`（三类检查 + 三态）；挂 `finding_commit`、`report_render`；findings 加 citations | 新文件 + `real.rs:2398` | ~350 行 | 新增参数可选 |
| P3 Delivery | 删除信贷章节硬编码与免责声明，改声明式绑定 | `report.rs:110,124-230` | ~150 行（**净减**） | 旧模板需补 bind，加迁移兜底 |
| P4 Replay | replay 命令 + 差异归因 | 新文件 | ~200 行 | 新增 |
| L1 包层 | `package.yaml` 解析、分层合成、lint、install/preview/apply | `service.rs` 新增 | ~300 行 | 复用现有 revision/apply |
| 前端 | 包预览、lint 结果、replay 结果 | `apps/workbench` | ~300 行 | 新面板 |

合计约 **1200 行 Rust**，`report.rs` 为净减法。**不改编排逻辑、不换执行模型、不引入第二个服务。**

---

## 11. 分期与验收

| 期 | 内容 | 验收（可演示） | 估时 |
|---|---|---|---|
| **P0 止血** | `report.rs` 声明式化；知识按角色过滤；validate 增 5 条 lint | 投标模板 7 章不再全部"待补充"；某角色 prompt 不含他人知识；重复 ID 被拦 | 2–3 天 |
| **P1 包与两平面** | `package.yaml` + install/preview/apply；分层合成；`af.knowledge_read`；构建面资料/连接归位 | 装一个包不改 Rust 即生效；卸载后旧任务快照不变；运行期无法新增行业规则 | 3–4 天 |
| **P2 闸门** | checker（threshold/formula/assert）+ 两个闸门 + citations + 三态 | 故意写错阈值/数字 → 被拦并给出可读原因；缺数据落 `not_evaluable` | 3 天 |
| **P3 回放** | replay + 差异归因 + A 级 fixture（取自年报原文） | 内部自洽 100%；抽样 5 条可回到原文页 | 2 天 |
| **P4 双包验证** | `common-credit` + `new-energy` + `photovoltaic` + `battery-storage` | 两个同族包共用通用层；光伏规则不出现在电池包；错配被拦 | 2 天 |
| P5（可延后） | `simulation.rs` 去信贷化，改用 fixture 驱动 | 确定性回归不依赖信贷 | 4–5 天 |

**P0 独立成立，不依赖任何新概念。**

---

## 12. 非目标

1. 不做通用规则引擎，不执行任意代码（L3 受控执行器属 P5，且仅限 AF 自发布函数）。
2. 核心代码不出现行业分支（不写 `if industry == ...`）。
3. 公司级数据不进入知识层（只能是 fixture 或任务材料）。
4. 不引入第二个服务/进程；checker 为进程内纯函数。
5. 不承诺"报告结论正确"，只承诺"数字可核、越线可拦、来源可溯"。

---

## 13. 待确认事项

| # | 事项 | 现状 | 建议 |
|---|---|---|---|
| 1 | A 级锚来源 | 暂无银行确认的真实规则文件 | 若无 A 级，规则停在 B+`pending`，产品叙事改为"复核清单"而非"授信建议" |
| 2 | 规则执行强度 | 已定：B+confirmed 允许 error | 需确认"降级 finding"是否等于"该章节不出报告" |
| 3 | 双包最小集合 | 建议 common + new-energy + photovoltaic + battery-storage | 待确认是否本期就做两个插件 |
| 4 | replay 通过标准 | 内部自洽 + 人工抽样 5 条 | 待确认抽样是否足够作为发布门禁 |

---

## 附录 A：harness-credit 资产映射

| 源（harness-credit） | 资产类型 | 端口 | 权威 | 备注 |
|---|---|---|---|---|
| 评分维度与权重（25/25/30/10/10） | policy | P1/P2 | B | 需银行确认 |
| EBITDA<10%、利息保障<1.5 等 9 条规则 | rules | P2 | B | 阈值 + 扣分 + 影响章节 |
| 额度公式 `T=[(Dm/(1-Dm)-L0/EQU)*NA+L0]*Di*C*M` | rules(formula) | P2 | B | C/M 系数缺失，标 pending |
| 行业预警 5 指标（装机/发电量/弃光率） | snapshot + rules | P1/P2 | A/B | 数字入 snapshot，阈值入 rules |
| 15 条政策条款（正/负/底线/投向） | policy | P1/P2 | B | 5 条底线可判定 |
| 11 财务 + 3 供应链 + 5 行业指标口径 | knowledge | P1 | A/B | 公式为 A，阈值 B |
| 证据采信（4 项校验 + 6 档来源分级） | knowledge(method) + rules(assert) | P1/P2 | A | 可直接落地 |
| 5 章节报告结构 + 敏感性/贷后监控 | delivery | P3 | B | 需与 AF 模板 key 对齐 |
| 3 层继承 + 10 风险因子 + 迁移流程 | knowledge(meta) | P1 | B | 不进 Agent，给维护者 |
| 隆基/通威财务夹具 | fixture | P4 | A（数字）/C（结论） | 只回放 |
| 宁德时代演示授信（80 亿/3 年） | fixture | P4（负样本） | C | 用于"错配必须被拦"的反例 |

## 附录 B：术语

| 术语 | 含义 |
|---|---|
| 构建面 | 配置行业知识、规则、数据源、角色的一次性建设过程 |
| 使用面 | 每次业务请求的执行过程 |
| 领域包 | 承载一个垂直领域资产的可安装单元（manifest + 资产） |
| 端口 | 平台定义的抽象接口，包提供实现；核心只认端口不认行业 |
| 闸门 | 服务端在必由路径上执行的确定性检查，Agent 无法绕过 |
| 三态 | `pass` / `fail` / `not_evaluable` |
| authority | A/B/C 权威等级，决定规则能否阻断 |

---

## 14. 实施状态（v0.2）

### 14.1 已落地

| 能力 | 位置 | 说明 |
|---|---|---|
| 领域包解析/合成/lint | `rust/src/domain/manifest.rs` | 元数据块 `<!--@ ... -->` 支持单文件多条目；分层合成按声明顺序后者覆盖前者 |
| 规则求值（三态） | `rust/src/domain/checker.rs` | `threshold` / `formula` / `assert`；`pass/fail/not_evaluable`；B 级未确认自动降级为 warning |
| 表达式求值 | `rust/src/domain/checker.rs` | 自研递归下降，支持 `+ - * / ( )` 与 `!= == < <= > >=`，无第三方依赖 |
| 回放 | `rust/src/domain/replay.rs` | fixture → verdicts/computed 比对，支持逐规则容差 |
| 包装载与依赖 | `rust/src/domain/mod.rs` | `requires.packages` 递归解析，common → family → plugin |
| 构建面接线 | `rust/src/scenario/service.rs::import_legacy_editable` | `domainPackages` 在导入时合成进 revision；lint 有 error 则拒绝导入 |
| 知识分层注入 | `rust/src/real.rs` | 按 `roles` 过滤 + kind 优先级 + token 预算（`AF_KNOWLEDGE_BUDGET`，默认 24000） |
| 规则清单注入 | `rust/src/real.rs` | 每个角色 prompt 附「可引用规则」列表（含 authority/status/有效严重度） |
| 按需读取 | `af.knowledge_read` | 传 `id` 读正文（分页），不传则列索引；跨角色不开放的知识拒绝返回 |
| **闸门 1** | `real.rs::tool_finding_commit` | 服务端复算 `facts` + `citations`；error 级失败 → `SUGGESTED` 不进报告；缺输入 → `UNVERIFIED` |
| **闸门 2** | `real.rs::tool_report_render` | 引用未确认 / 未通过校验的 finding → 拒绝渲染并列出原因 |
| 交付声明式绑定 | `report.rs` + `DeliverySectionDef.bind_*` | 有 bind 走通用匹配；无 bind 保留旧信贷映射（兼容） |
| 去信贷硬编码 | `report.rs` | 删除 `goal.contains("信贷")` 分支，改用 `deliverySummary` |
| 审计 | `db.rs` findings + audit | findings 增 `citations`/`verdicts`；审计记录 blockingRules |
| CLI | `af-server --domain-lint=` / `--domain-replay=` | 安装前校验与回放 |

### 14.2 已交付的领域包

```
packages/common-credit/        通用信贷：证据规则 3、财务指标 5、供应链 3、评分/准入 3、报告契约 2；规则 6
packages/new-energy/           产业族：10 个风险因子 + 共性判读；规则 2
packages/photovoltaic-credit/  光伏插件：产业链/风险 2、指标 5、2025 快照 1、政策 15、规则 4；fixture 2（隆基/通威）
packages/battery-storage/      电池储能插件：产业链/指标 4、政策 9、规则 2；fixture 1（宁德时代 2024）
```

基线证据：

```bash
cargo run --bin af-server -- --domain-lint=photovoltaic-credit   # OK，0 error
cargo run --bin af-server -- --domain-replay=photovoltaic-credit # longi 12/12，tongwei 7/7
cargo run --bin af-server -- --domain-replay=battery-storage     # catl 7/7
```

启动后 revision 实测：`knowledge=24, rules=10, packages=[common-credit,new-energy,battery-storage]`，8 个章节全部拿到绑定。

### 14.3 换行业（一行改动）

```yaml
# scenarios/bank-credit-research/scenario.yaml
domainPackages:
  - battery-storage     # 改成 photovoltaic-credit 即为光伏；不改任何 Rust 代码
```

### 14.4 未完成 / 下一步

1. **真实模型端到端演示闸门**：当前闸门逻辑已有单元/审计/DB 覆盖，但尚未跑一次真实 `pi` 执行来录制「模型写错数字被拦」的完整时间线。
2. **工作台 UI**：包预览、lint 结果、replay 结果尚未进 `apps/workbench`（接口已可用）。
3. **交付章节正文仍由主 Agent 撰写**：`af_report_render` 接收模型给的分节正文，服务端只做引用校验。若要服务端按绑定自动组稿，需要把 `report.rs` 的通用路径接进真实渲染链路。
4. **`simulation.rs` 去信贷化**：确定性模拟仍硬编码信贷文案，新垂直包的自动化回归依赖真实模型；建议下一期迁出。
5. **B 级政策确认流程**：包内 41 条 B 级条目全部 `pending`，需要业务方逐条签字后才会升级为可阻断（当前只提示）。

### 14.5 首次真实运行（隆基绿能，2026-11-12）

- 构建面：`scenario.yaml → domainPackages: [photovoltaic-credit]`，`af-server --sync-packages` 激活
  `rev_81340e6f353ec93b`（common-credit + new-energy + photovoltaic-credit，26 条知识、12 条规则、8 个章节绑定）；
  旧的手写 `legacy-*` 知识已清除，26 条包知识共 4822 字，全部注入无截断。
- 运行面：`task_3d15b05ae217`（REVIEWING），66 条 finding，报告 v2（188 KB）。
- 闸门实测：8 条 finding 带 `citations`；命中 6 条规则违规，全部为 B 级 pending → `warning`，
  未阻断（`K-RULE-FIN-EBITDA` 1.33%<10%、`K-RULE-FIN-INTEREST` -10.76<1.5、
  `K-RULE-PV-ALERT-MARGIN` 3.05%<5%、`K-RULE-PV-ALERT-CURTAIL` 5%≥5%、
  `K-RULE-PV-ALERT-CAPACITY` -66%<0、`K-RULE-FAM-UTIL` 59.67%<60%、`K-RULE-FAM-EXPORT` 44.75%>30%）。
  `K-RULE-MET-DEBT`（A 级）复算 0.672052 与结论 0.672 一致 → pass；缺输入的规则落 `not_evaluable`。
- 运行中发现并修复两处缺陷：
  1. `evidence_locator` 断言在"定位齐全"时详情文案反了（"全部缺少"）；
  2. `evidence_authority_min` 用字符串比较（`"B" >= "A"` 为真），已改为 A>B>C 等级比较。
  两者均补了回归测试；`real::finding_gate_tests` 用真实 revision 证明"错误数字被拦成 SUGGESTED、
  正确数字放行 CONFIRMED、缺输入不误判"。
- 运维命令：`af-server --data-dir <dir> --sync-packages [--packages=a,b]` 用于在既有工作空间重放包。

---

## 15. 评审响应（2026-11-13，针对 `domain-package-review.md`）

### 15.1 逐项处理

| 编号 | 问题 | 处理 | 证据 |
|---|---|---|---|
| **F01** | 子 Agent 提交绕过闸门 | `af_finding_commit` 与 `af_submit_result` 共用 `commit_finding()`；submit 先 dry-run 全量校验，任一硬错误整笔拒绝，不做部分写入 | `real.rs::commit_finding`；测试 `submit_result_cannot_bypass_the_gate` |
| **F02** | 报告不传 findingIds 即可绕过；必答章节缺失仍成功 | 章节集合、必答项、绑定一律由任务冻结的 delivery 契约决定；未知章节拒绝；必答章节缺失拒绝；服务端追加「核算数字」与「政策命中」 | `real.rs::tool_report_render`；测试 `report_contract_is_enforced_by_the_server` |
| **F03** | citations 可关闭规则 / 未知引用不拒绝 | 规则集合由服务端按 finding 携带的 claims 决定（`evaluate_scoped`）；不适用→`not_applicable`，必需缺输入→`UNVERIFIED`；未知引用直接拒绝 | `domain/checker.rs::evaluate_scoped`；测试 `free_form_facts_and_unknown_citations_are_rejected` |
| **F04** | facts 与正文/证据不绑定 | 废弃自由 `facts`；改为 `claims[{metric,value,unit,entity,period,scope,evidenceId}]`，每个 claim 必须指向本次 evidenceRefs；报告数字由服务端格式化 | 同上 + 报告测试断言「服务端核算数字」 |
| **F05** | 证据计数与权威自报 | 证据必须存在于本任务且带可用定位，否则整笔拒绝；authority 由材料登记（`meta.authority`）或材料类型推导，**拒绝 `evidenceAuthority` 入参** | `real.rs::verify_evidence`；测试 `evidence_must_exist_and_have_a_locator` |
| **F06** | Pi 工具协议未同步 | extension 注册 `af_knowledge_read`；finding/submit 参数改为 claims+citations；新增「服务端工具集 = extension 注册集」契约测试 | `rust/pi-extension/af-extension.ts`；测试 `extension_and_server_tool_contracts_match` |
| **F07** | 首次导入/通用 validate 不跑 lint | 首次导入、`--sync-packages`、`validate()` 共用 `apply_domain_packages` + `lint_resolved`；C 级/不可解析规则在三条路径都被拒绝 | `service.rs::apply_domain_packages` / `lint_resolved` |
| **F08** | 政策正文未注入 | 政策条款转为 `kind: policy` 的 ContextPort 条目（本次 15 条），可按 ID 读取 | `service.rs::apply_domain_packages`；修订后知识 41 条 |
| **F09** | 依赖/版本/循环形同虚设 | 明确 DAG：缺失依赖、版本范围不满足、循环、层级超限均为错误；共享依赖识别为已解析而非循环 | `domain/mod.rs::load_recursive`；测试 `dependency_tests::*` |
| **F10** | 重复 ID 被 compose 覆盖 | 单包内重复 ID 报错；跨包覆盖必须 `overrides` 显式声明，否则 `CROSS_PACKAGE_OVERRIDE_UNDECLARED` | `domain/manifest.rs`；测试 `duplicate_rule_inside_one_package_is_an_error` / `cross_package_override_must_be_declared` |
| **F11** | lint 不校验语法与指标 | 新增 `assets.metrics` 指标契约；校验枚举、比较符、断言类型、表达式/条件可解析、指标与 claim 是否声明 | 同上 + `dsl_typos_are_rejected_at_install_time` |
| **F12** | A+pending 仍阻断 | 显式决策表：仅 `A/B + confirmed + error` 可阻断；其余降级 warning | `RuleDef::effective_severity`；测试 `severity_decision_table` |
| **F13** | 中文表达式 panic / 文档示例不可执行 | 按字符边界切分；支持链式比较 `0 <= Dm < 1`；非法输入返回错误不 panic | 测试 `chained_comparisons_work` / `non_ascii_conditions_do_not_panic` |
| **F14** | 空回放成功、覆盖不足仍报绿 | 空期望判失败；阻断规则必须有期望，或显式 `allowUncovered`；CLI 以 `report.ok()` 为失败依据 | `domain/replay.rs`、`main.rs`；测试 `coverage_tests::*` |
| **F15** | 判定输入未持久化 | 新增 `evaluation_records`（revision、claims、evidence 快照、verdicts、decision），findings 增 `claims`/`evaluation_id` | `db.rs`、`real.rs::commit_finding` |

### 15.2 语义拆分（评审 §3.1）

`RuleDef.category ∈ {calculation, policy}`，判定结果拆成三层：

| 情形 | finding 状态 | 决策 | 报告 |
|---|---|---|---|
| 计算/口径错误（error） | `REJECTED` | `claim_rejected` | 不进入报告 |
| 必需校验缺输入 | `UNVERIFIED` | — | 列为待核实 |
| 事实正确但命中政策 | `CONFIRMED` | `approval_restricted` | **必须展示**，并追加「授信政策命中」表 |
| 全部通过 | `CONFIRMED` | `allowed` | 正常 |

规则清单（光伏包）中 8 条准入底线标为 `policy`，`K-CALC-PV-LIMIT` 标为 `required: true`（涉及额度就必须可复算）。

### 15.3 仍未闭合的边界（如实声明）

1. **正文数字仍由模型撰写**：服务端只保证「核算数字表」与「政策命中表」由服务端生成、不可编辑；叙述性文字里的数字没有逐字核对。要彻底闭合需让正文只引用 claim ID，属下一阶段。
2. **simulated 路径**仍直接写 findings（确定性引擎，不经模型），闸门只覆盖 real 路径。
3. **`requires.af`** 未校验（平台尚无版本常量），仅在文档层面声明。
4. ~~A 级来源需人工登记~~ → 已改为**服务端按来源自动判定**（见 §17）。
5. 结构契约变化（`claims` 取代 `facts`）是破坏性变更：旧客户端会被明确拒绝，不会静默降级。

### 15.4 验证

```
cargo test --bin af-server            52 passed
--domain-lint=photovoltaic-credit      0 error / 10 warning
--domain-replay=photovoltaic-credit   longi 12/12 · tongwei 7/7（含阻断规则覆盖检查）
--domain-lint=battery-storage          0 error / 8 warning
--domain-replay=battery-storage       catl 7/7
pnpm typecheck / build                通过
sync 后 revision                      41 条知识（26 + 15 政策）、12 条规则、5 个必答章节
```

---

## 16. 第二阶段：删除 simulated、claim 引用式正文、异构垂类验证（2026-11-13）

### 16.1 删除确定性模拟引擎

- `rust/src/simulation.rs`（4052 行）删除，拆成 `rust/src/runtime.rs`：只保留 `AppState` + 任务生命周期（checkpoint、作答副作用、停止、复核确认、归档、返工、恢复）。
- `rust/src/report.rs` 删除（仅被模拟引擎使用；其中的信贷章节硬编码随之消失）。
- `pi.mode` / `AF_PI_MODE` / `is_real` 全部移除：**只剩一条执行路径**（`pi --mode rpc` + 真实模型）。
- `/api/tasks/{id}/samples` 演示材料接口与工作台「载入示例材料」按钮删除。
- `scenario/builder.rs::run_deterministic_turn` 删除；构建会话只走真实模型。
- `Db::sim_state / set_sim_state` 删除（历史列保留在 schema 中，不再读写）。
- E2E：删除 6 个依赖模拟引擎的脚本（api / legacy / no_material / web_research / browser / scenario_workspace），`run_all.sh` 只保留真实路径回归：`real_prompt_test`（fake pi 校验提示装配）+ `model_verify_test`（mock 端点校验 readiness）。

结果：`cargo test` 51 passed；`./rust/e2e/run_all.sh` 两套 19 项全绿。

### 16.2 正文数字改为 claim 引用式（评审 §6.2 第 2 步）

报告正文不再允许自由数字：

- 正文写 `{{claim:<metric>}}`，服务端替换为 claim 值 + 单位 + 证据 ID；
- 引用本章未核实的 metric → 拒绝；
- 替换后扫描剩余数字：只允许年份（19xx/20xx）或调用方在 `allowedLiterals` 显式列出的字面值，其余一律拒绝并列出违规数字；
- 报告仍由服务端追加「核算数字表」「授信政策命中表」，主 Agent 无法省略。

测试：`report_body_numbers_must_come_from_claims`（裸数字拒绝 / 占位符替换 / 未核实占位符拒绝）。

### 16.3 异构垂类包：公开招投标

新增 `packages/public-tender/`（**不依赖任何信贷包**）：

| 资产 | 内容 |
|---|---|
| 指标契约 | 剩余天数、报价、限价、报价比、偏离条数、资格缺项数 |
| 知识 | 投标响应方法、报价与限价、投标文件结构、偏离表写法 |
| 政策 | 5 条否决项（签字盖章、超限价、资格材料、逾期、关键负偏离） |
| 规则 | 证据定位断言、逾期、资格缺项、偏离、报价比复算（required） |
| 交付 | 7 章模板 + 绑定，5 章必答 |
| 回放 | `tender-demo`（报价 1080 万 vs 限价 1000 万） |

验证：`--domain-lint=public-tender` 0 error；`--domain-replay=public-tender` 5/5；用 `AF_SCENARIO_DIR=scenarios/tender-bid` 启动后首次导入成功，revision 含 9 条上下文（4 知识 + 5 政策）、5 条规则、5 个必答章节——**核心代码没有任何投标分支**。

这证明了「四端口 + 领域包」不是信贷专用；也说明评审 §3.3 的边界成立：可零改码迁移的前提是平台已有能力（文本材料、公开检索、报告交付）能覆盖该垂类。

---

## 17. 证据权威等级改为服务端自动判定（2026-11-13）

「A 级来源要人工给」是上一版的实现缺陷，不是设计前提。抓取到的**交易所公告、监管文书、政府统计、
年报披露平台原文本身就是一手来源**，系统应当自动识别，而不是因为"由 Agent 抓取"就降级为 B。

### 17.1 判定规则

新增 `rust/src/source.rs`，按来源本身（URL 主机 + 文档类型）判定，在**创建 evidence 时**固化到
`evidence.authority`，之后只读。判定标准本身是**数据**（包内 `authority/authority.yaml`），不是代码常量：

| 等级 | 判定 | 示例 |
|---|---|---|
| **A** | 主机属于一手来源白名单 | `*.sse.com.cn`、`*.szse.cn`、`*.cninfo.com.cn`、`*.gov.cn`（含 `nea/stats/ndrc/pbc/nfra/csrc/miit/mof` 等）、`*.sec.gov`、`*.federalregister.gov`、`*.europa.eu` |
| **B** | 其他网页（媒体转载、行业协会、公司官网、未知站点） | `finance.sina.com.cn`、`company.com`、`cpia.org.cn` |
| **C** | 搜索/社区/百科等不可作证据的页面，以及客户上传材料 | `duckduckgo.com`、`xueqiu.com`、`baike.baidu.com`、上传的 xlsx/docx |

- 后缀匹配带边界（`fakegov.cn`、`sse.com.cn.evil.example` 不会误判为 A）；
- `artifact_versions.meta.authority` 仅作为**管理员登记覆盖**（如机构盖章件），不接受 Agent 传入；
- `verify_evidence` 读取已固化的 `evidence.authority`，缺失时回退重算——同一份证据在报告、审计、
  回放中等级一致。

### 17.2 效果

- 抓取国家能源局 → `A` → `K-ASSERT-EVD-INDUSTRY-A` 通过；
- 抓取新浪财经转载 → `B` → 该断言不通过（warning）；
- 客户上传的财务摘要 → `C`，只能作为线索，不能作为独立来源；
- 报告依据附录直接标注「N 级来源」，无需人工维护。

测试：`source::tests::*`（6 项）+ `finding_gate_tests::web_sources_are_classified_without_a_human`
（同一条规则对官方域名 pass、对媒体转载 fail）。

### 17.3 仍需人工的只有一种情形

银行内部文件（盖章批复、内部评级、行内政策原件）本身不在公网上，抓不到；这类来源由管理员把
`meta.authority` 登记为 A 即可，属于**机构确权**，不是抓取能力缺失。

---

## 18. A/B/C 判定变成可配置策略（2026-11-13）

### 18.1 判定标准放在哪里

```
packages/common-credit/authority/authority.yaml   ← 规则本体（数据）
  primaryHosts:      [sse.com.cn, szse.cn, cninfo.com.cn, gov.cn, ...]   → A
  nonEvidenceHosts:  [duckduckgo.com, xueqiu.com, baike.baidu.com, ...] → C
  primaryDocTypes:   [年度报告, 审计报告, 公告, 统计公报, ...]
  materialDefault:   C
```

- 加载顺序：内置默认 → `common-credit` → 产业族 → 行业插件，**后者整体替换前者**（与知识/规则同一套分层语义）。
- 解析结果冻结进 `EffectiveScenario.authority`，任务快照里带一份（`manifest.json → authority`），
  因此升级策略不影响已创建任务。
- 改完执行 `af-server --data-dir <dir> --sync-packages` 生效；CLI lint 会校验域名格式与等级取值。
- 部署不需要改代码就能加银行自己的源（例如把 `bank.example.com` 加进 A 列表）。
- 只有**机构登记覆盖**（`artifact_versions.meta.authority`）仍是人工动作，且只允许服务端写入。

### 18.2 用户给的资料怎么自动归类

| 用户给的 | 判定 |
|---|---|
| 直接说"看这个网页/公告"，Agent 抓取 | 按 URL 主机：交易所/监管/政府 → **A**；媒体/协会/公司官网/未知 → **B**；搜索/社区/百科 → **C** |
| 上传文件 + 声明来源链接（`originUrl`） | 来源主机为 A → 文件证据 **A**（记录 `authorityBasis=origin_url`）；B 主机 → B；否则按 `materialDefault` |
| 上传文件，未声明来源 | **C（线索）**；即使文件名是"年度报告"也不升 A |
| 行内盖章件/评级/批复（公网没有） | 管理员登记 `meta.authority` → A |

> 为什么"看起来像年报"不能直接判 A：等级描述的是**能不能独立复核**，不是文件像不像。
> 无法验证出处的高等级复印件，恰恰是信贷里最常见的造假形态。正确做法是：文件当线索（C），
> 让 Agent 去 A 级站点取同一事实并引用那条证据——报告里显示的是可复核的那一条。

### 18.3 已验证

```
cargo test --bin af-server                         62 passed
source::tests::policy_is_configurable              加一个 A 主机后，该主机变 A，其他仍是 B
domain::authority_policy_tests::*                  策略来自包文件；同一 URL 在默认策略下是 B
finding_gate_tests::uploaded_material_is_classified_from_declared_provenance
  + originUrl=static.sse.com.cn → evidence.authority = A
  同文件无 originUrl            → evidence.authority = C
sync 后 revision rev_216018bb4ef588aa              22 个 A 主机 / 15 个 C 主机 / materialDefault=C
```

---

## 19. 领域知识页与确认权限（2026-11-13）

### 19.1 页面布局（设置 → 业务场景 → 领域资产）

领域资产属于**整个 AF 垂类智能体**，不隶属于任何单个任务，因此入口在设置里，而不是任务页签。

```
┌ 生效版本 · 知识 N · 规则 M（可阻断 X）· 待确认 P ────────────────┐
├ A/B/C 等级怎么判定（默认展开，可收起） ────────────────────────┤
│  表：等级 / 含义 / 判定方式 / 能否作结论 / 能否阻断               │
│  四块策略：A 域名白名单 · 不可作证据域名 · 一手文件类型 · 权限说明 │
├ [管理员] 已选 N 条 · 标记已确认 · 退回待确认 · 刷新 ────────────┤
├ 过滤：全部 / 知识与口径 / 规则 / 政策条款        [搜索 ID/标题/来源] │
├ 知识与口径（按 kind 分组：指标口径｜方法｜证据规则｜规则说明｜时效数据）│
│   每条：标题 + A/B/C 徽章 + 状态 + ID + 适用角色 + 正文/来源/包    │
├ 政策条款（kind=policy，按条展示） ─────────────────────────────┤
├ 规则表：规则 / 检查内容 / 类型 / 等级·状态 / 实际强度 / 影响章节   │
├ 交付契约：必答/选答/缺口章节 ──────────────────────────────────┤
└ 已安装领域包（id · 版本 · digest · 分层链） ─────────────────────┘
```

为什么这样排：

1. **先讲判定标准，再列资产**。用户第一眼要知道"A 是什么、B 为什么不能阻断"，否则看到 28 条待确认只会困惑。
2. **知识按 kind 分组、规则用表格**。知识是阅读型（可展开正文），规则是比对型（要横向看到阈值/等级/实际强度）。
3. **"实际强度"单列**。等级（A/B）和能否阻断不是一回事，列出来才不会误以为 B 级已经在拦人。
4. **交付契约单独一块**。报告章节不是模型自由发挥，用户需要知道哪些章节必答。

### 19.2 权限

| 角色 | 查看 | 确认/退回 | 更新领域包 |
|---|---|---|---|
| 普通成员 | ✅ | ❌ | ❌（`missing settings:manage`） |
| 场景管理员（`settings:manage`） | ✅ | ✅ | ✅（确认动作 + `--sync-packages`） |

- `GET /api/domain`：登录即可读。
- `POST /api/domain/confirm`：需要 `settings:manage`；写入 `DomainConfirmation{status,by,at,note}`，
  重新解析并生成**新的不可变 revision**，旧任务不受影响。
- 实测：`user_outsider` GET 200 / POST 403；管理员确认后 `K-RULE-PV-ALERT-CURTAIL` 由
  `B/pending/warning` 变为 `B/confirmed/error`（可阻断规则 2 → 3），退回后恢复。

### 19.3 接口

```
GET  /api/domain          → revisionId, packages[], counts{}, authority{primaryHosts,nonEvidenceHosts,primaryDocTypes,materialDefault}, knowledge[], rules[], sections[]
POST /api/domain/confirm  → { ids: [...], status: "confirmed"|"pending", note? }
```

---

## 20. 等级可改 + 正文渲染（2026-11-13）

### 20.1 A/B/C 可以改，改在哪一层

| 改动 | 谁可以 | 如何生效 |
|---|---|---|
| 单条知识 / 规则 / 政策的 A/B/C | 管理员（`settings:manage`） | 页面下拉选择 → 生成新 revision；`effectiveSeverity` 立即按新等级计算 |
| 单条状态的确认/退回 | 管理员 | 页面按钮 → 新 revision；B 级确认后才可阻断 |
| 判定规则本身（A 域名、不可作证据域名、一手文件类型、上传默认等级） | 管理员 | 页面「编辑判定规则」→ `POST /api/domain/policy` → 新 revision |
| 包的原始默认值 | 包作者 | 改 `authority/authority.yaml` / 条目声明 + `--sync-packages` |

优先级：**机构覆盖 > 包内声明 > 内置默认**。覆盖记录在 `EditableScenario`（
`domainConfirmations[id].authority/status`、`authorityOverride`），任务快照冻结，旧任务不受影响。

实测：

```
K-RULE-FIN-EBITDA  B/pending  →  A/pending      effectiveSeverity=warning（A 未确认仍只提示）
                                 →  A/confirmed    effectiveSeverity=error（可阻断 2→3）
判定规则 +bank.example.com     →  A 域名 23 个，页面与报告判定立即生效
回退                           →  恢复 22 个域名 / B+pending / 2 条可阻断
```

### 20.2 正文按 Markdown 渲染

知识与政策卡片原先用 `<pre>` 平铺 Markdown 源码，现改为复用 `Markdown` 组件：

- 卡片内是滚动区域（`max-height: 260px`），表格、列表、引用、加粗、代码块按主题样式渲染；
- 字号按 12px 收敛，表格缩到 11px，避免正文撑破卡片；
- 规则表仍是表格（比对型信息），业务含义以纯文本显示。

### 20.3 接口补充

```
POST /api/domain/confirm  { ids, status?, authority?, note? }   两者至少一个
POST /api/domain/policy   { primaryHosts?, nonEvidenceHosts?, primaryDocTypes?, materialDefault? }
```

---

## 21. 边界收敛：设置只放业务信息（2026-11-13）

### 21.1 为什么删掉对话/预览/扩展

领域资产是**构建期固定**的（`scenario.yaml` + 领域包 + `--sync-packages`），业务人员不该在运行时
通过对话改规则。设置是业务可见面，只应出现"跟业务有关的事实与规则"，不能出现"智能体怎么造出来"。

因此从 设置 → 业务场景 移除了：

- 与 AF 对话（构建期能力）
- 配置预览 / 草稿 / 应用 / 回滚（构建期能力）
- 扩展与连接（插件、内网连接配置，构建期能力）
- 上传 / 新增 / 删除任何知识、规则、资料

对应后端接口仍保留给开发期与 CLI 使用，只是不再有业务界面入口。

### 21.2 现在只有两块

| 区块 | 业务人员 | 管理员 |
|---|---|---|
| 领域资产 | 只读 | 确认/退回、改 A/B/C、改判定规则；**正文只读** |
| 原始资料 | 只读（原件 + 摘要） | 只读（构建期写入） |

正文不允许管理员直接改：正文属于包，改了会与包版本/来源脱节，要改就改包 + `--sync-packages`，
留痕可审计。管理员的动作只有三类：确认/退回、改等级、改判定规则。

### 21.3 技能并入领域包

技能是"跟智能体绑定"的构建期资产，不再是设置里的"扩展"：

```yaml
# package.yaml
assets:
  skills:
    - id: SKILL-FIN-VERIFY
      file: skills/financial-verification.md
      name: 财务交叉核验方法
      roles: [financial-analyst]   # 空 = 全部角色
```

- `LoadedPackage.skills` / `ComposedPackage.skills` 参与 compose 与 `overrides` 检查；
- 冻结进 `EditableScenario.package_skills`，`resolve()` 时按角色注入 `role.skills`
  （`status = "PACKAGE"`，digest 为文件内容 sha256）；
- `af_knowledge_read` / 快照落盘沿用既有机制，运行期契约不变；
- `GET /api/domain` 返回 `skills[]`（含绑定角色、摘要、digest），页面只读展示。

已随 `common-credit` 落地两个技能：`SKILL-FIN-VERIFY`（财务交叉核验，绑财务分析角色）、
`SKILL-EVIDENCE-CITE`（证据引用规范，全部角色）。

### 21.4 原始资料

资料降级为"原件 + 摘要"，只用于审计与溯源，不再承担"抽取成知识"的职责：

- 页面只读：列表（文件名 / 状态 / 摘要字数 / 登记时间）+ 「查看摘要」分页读取；
- 不提供上传、排除、删除；写入只发生在构建期。

---

## 22. 让四个 Tab 与领域包一一对应（2026-11-13）

### 22.1 任务快照新增 `domain` 区块

`GET /api/tasks/{id}` 现在返回：

```jsonc
"domain": {
  "revisionId": "rev_…", "digest": "…",
  "packages": [{ "id": "common-credit", "version": "1.0.0", "digest": "…" }],
  "knowledgeCount": 26, "skillCount": 2,
  "rules": [{ "id": "K-RULE-FIN-EBITDA", "category": "calculation",
              "effectiveSeverity": "error", "authority": "A", "status": "confirmed",
              "businessMeaning": "…", "pass": 0, "fail": 1, "notEvaluable": 3 }],
  "roleBindings": { "financial-analyst": { "knowledge": ["K-METRIC-…"], "skills": ["SKILL-FIN-VERIFY"] } },
  "untouched": []            // 本次没有任何判定的规则
}
```

findings 增 `verdicts` / `claims` / `citations` / `evaluationId`；evidence 与 artifacts 增
`authority` / `sourceUrl`。这些字段之前都在库里，只是没进快照，所以界面看不到。

### 22.2 「领域包」横条（四个 Tab 统一）

```
领域包 rev_… · common-credit · new-energy · photovoltaic
       知识 26  技能 2  规则 12（可阻断 1）                [查看规则]
本次命中 通过 12  冲突 9  不可判定 31  未触发 0
```

- 「查看规则」展开逐条：规则、计算/政策、可阻断/仅提示、命中次数、业务含义、规则自身等级；
- 材料页额外显示来源等级分布 `A / B / C`；
- 历史任务若没有冻结 `domain`，横条会说明"本任务没有冻结的领域包"。

### 22.3 各 Tab 的对应关系

| Tab | 领域包对应 |
|---|---|
| 执行图 | 横条 + 每个执行卡显示「领域包绑定：可读知识 N 条 · 技能 M 个」（悬停看 ID 列表） |
| 依据与交付 | 横条 + 数字契约卡 + 每条结论的判定徽章 + 展开后的「领域规则校验」步骤 + 证据 A/B/C 标签 |
| 审计 | 横条 + 规则判定事件 + 分类筛选（领域规则/结论与验收/材料与来源/报告交付） |
| 材料 | 横条（含等级分布）+ 每个文件的 A/B/C 标签 |

### 22.4 规则判定写入审计

`finding_commit` / `submit_result` 落库时，每条判定写一条 `rule.evaluated`：

```jsonc
{ "type": "rule.evaluated",
  "payload": { "findingId": "find_…", "findingKey": "…", "ruleId": "K-RULE-FIN-INTEREST",
               "verdict": "fail", "severity": "error", "category": "calculation",
               "detail": "利息保障倍数 -10.76 < 1.5", "businessMeaning": "…" } }
```

- 审计页可直接按「领域规则」筛选；
- 测试 `finding_gate_tests::web_sources_are_classified_without_a_human` 断言事件数 ≥ 判定数。

### 22.5 数字契约卡

依据与交付顶部显示：结论数、已确认数、绑定数字数、指标数、评估快照数。
`claims = 0` 的历史任务会明确提示"生成于闸门上线之前，正文数字无法逐项回溯"，
而不是假装合规。

### 22.6 证据等级的一次性修复

`evidence.authority` 是派生数据，早期写入路径把等级留成了 `C`。服务启动时
（`materials::repair_evidence_authority`）按冻结的来源元数据重算并回写：

```
本任务 224 条证据：A 5 / B 187 / C 32（修复前全部是 C）
```

修复是幂等的：等级只由 `artifact_version.meta`（URL / 原件来源 / 机构登记）决定，
不接受 Agent 请求里的值。

---

## 23. 上下文分层：索引 + 按需详情（2026-11-13）

### 23.1 问题

`af_context_read` 曾把整个任务一次性序列化：facts、每条子结果的原始 JSON、每条 finding 的完整
claims/verdicts/evidence。单次返回 90 万字符（≈17 万 token），超过 128k 窗口后模型每次都只能
返回 `stopReason=length` + 16 token；压缩无法切除单条工具结果，于是陷入死循环。

### 23.2 分层协议

| 调用 | 返回 | 上限 |
|---|---|---|
| `af_context_read` | 索引：事实全量；材料（id/name/state/chars）；子结果（摘要 + 未解决数）；结论（标题 + 300 字摘要 + **指标取值** + 判定计数 pass/fail/未判定 + 证据数）；计划节点 | 24k 字符 |
| `af_context_read {findingId\|key}` | 单条结论的完整记录：claims、逐条 verdict（含 detail/业务含义）、citations、evaluationId，外加最多 12 条证据（A/B/C、来源 URL、locator、500 字原文） | 16k 字符 |
| `af_context_read {resultId}` | 某个子结果的完整摘要、未解决项、产物列表，以及它产出的全部结论 | 16k 字符 |

原则：**信息不丢，只分页**。索引足以判断"有哪些结论、值是多少、哪条被规则判失败、证据够不够"；
逐字引用、来源 URL、单条规则明细这些只在写报告附录或复核证据时才需要，按需拉取。

### 23.3 为什么索引里保留指标取值

报告正文用 `{{claim:<metric>}}` 占位，服务端替换为已核实的数字，所以模型不需要"抄数字"；
但判断"利息保障倍数为负""毛利率跌破 5%"需要看到值本身。索引因此保留 `metric/value/unit/period`，
去掉的是证据原文与规则明细。

---

## 24. 上下文索引分页（2026-11-13）

`af_context_read` 的索引不再"一次给完、超了截断"，而是**分页 + 预算感知**：

```jsonc
af_context_read({ section?, role?, offset?, limit?, findingId?, key?, resultId? })
```

| 参数 | 作用 |
|---|---|
| `section` | `overview`（默认）/ `facts` / `plan` / `materials` / `results` / `findings` |
| `role` | 只返回某角色产出的结论/子结果 |
| `offset` / `limit` | 分页；`limit` 上限 60，默认 25（overview 的结论首屏 10 条） |
| `findingId` / `key` | 单条结论详情（claims、逐条 verdict、citations、≤12 条证据） |
| `resultId` | 单个子结果的完整摘要、未解决项、产物与它产出的结论 |

响应固定带 `counts`、`findingsByRole`、`findingsPage{offset,limit,returned,total,nextOffset}`，
并且**按预算装页**：即使 `limit` 很大，也只装到 24k 字符为止，`nextOffset` 指向下一批，
不会出现"截断成预览、后面全丢"。

测试 `finding_gate_tests::context_index_pages_without_truncation` 插入 200 条结论，逐页读完：

- 每页 < 24k 字符；
- `nextOffset` 串起来恰好覆盖 200 条，不重不漏；
- `role` 过滤与 `findingId` 详情可用。

### 端到端验证（2026-11-13 13:56–14:00）

用修复后的代码真实跑了一笔任务（隆基绿能资产负债率与利息保障倍数）：

| 指标 | 结果 |
|---|---|
| 耗时 | 3 分 58 秒 |
| 终态 | `REVIEWING`（报告 v1 已生成，等待人工复核） |
| 结论 / 规则判定 | 11 条 / 132 次 |
| 单次最大输入 | **5,411 token**（修复前 176,246） |
| `execution.truncated` | **0** |
| 工具失败 | 12 次 web_fetch（外部 403/404/内容过短）、2 次报告数字校验（按设计拒绝后自行修正）、1 次 key 重复（已改为可重试） |

### 顺带修复：结论 key 重复

同一执行重复提交相同 key 视为重试：旧结论若未确认则被替换，若已 `CONFIRMED` 则拒绝并提示换 key，
避免 `UNIQUE constraint failed` 直接打断主 Agent。
