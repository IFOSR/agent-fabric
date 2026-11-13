# 场景接入指南：把一个垂类接到 AF

> 文档定位（2026-11-06）：本文是开发者维护场景目录的历史接入参考，不是客户日常操作流程。客户“唯一 Scenario、持续对话建设、上传资料与扩展、设置统一生效”的目标方案见 [融合方案](./scenario-workspace-design.md) 和 [技术实施方案](./scenario-workspace-implementation.md)，两者已完成首期实施（P0–P4 只读链路；P5 未启用）。本文关于设置回写文件、Skill 加载和工具权限交集的部分描述与当前 Rust 代码存在差异；业务角色工具现已改为“角色配置 ∩ 平台注册 − 显式禁用”，不再与 `roleTools` 取交集，准确现状及修复点见技术实施方案第 2 节；下文“切换”仅是旧部署操作，不代表新方案允许用户切换 Scenario。

本文回答三个问题：

1. 一个新垂类（投标、保函、贷后检查、供应链审查……）要改哪些文件？
2. 行业知识和角色能力放在哪里？
3. 如何从现有示例快速复制、校验、切换，而不修改 AF 核心？

可直接参考的完整示例：[`scenarios/tender-bid`](../scenarios/tender-bid/README.md)（投标文件初稿）。
当前默认场景是 [`scenarios/bank-credit-research`](../scenarios/bank-credit-research/scenario.yaml)（信贷研究）。

---

## 1. 三个平面：什么该改，什么不该改

| 平面 | 内容 | 迁移垂类时 |
|---|---|---|
| 资产面（场景包） | 角色提示词、skills、知识、报告模板、检查点、工具声明、限额、模型 profile | **改这里** |
| 协议面（Pi 接入） | `pi --mode rpc` 驱动、AF extension、工具桥、执行身份 | 通常不改 |
| 编排与治理面（AF Core） | 任务图、委派、验收、人工卡、审计、失败恢复、额度、停止 | **不改** |

三个平面在代码中的位置：

```text
scenarios/<your-scenario>/       ← 业务资产（本指南的主角）
rust/src/runtime.rs             ← 状态与任务生命周期（single real path）
rust/src/real.rs                 ← Pi RPC 驱动（real）
rust/src/api.rs                  ← 通用 AF 工具实现（/internal/tools/*）
rust/pi-extension/               ← 暴露给 Pi 的工具
deploy/af.config.yaml            ← 项目级角色工具白名单、限额、当前场景、模型 profile
```

> 核心原则：**场景只能使用并收紧服务端已经允许的能力，不能自行赋权。**
> 最终工具 = 服务端 `policies.roleTools` ∩ 场景 `roles[].tools` ∩ 本次委派 allowedTools。

---

## 2. 场景包的目录约定

```text
scenarios/<id>/
  scenario.yaml
  prompts/
    main.md                 # 主 Agent：接需求、拆解、主做、验收、汇总
    <specialist>.md         # 每个专业角色的工作方法
  skills/                   # 可选：Pi skill 目录，按角色加载
    <skill>/SKILL.md
  knowledge/                # 行业知识、口径、检索要求
    *.md
  templates/
    report.md               # 报告模板，章节 key 必须稳定
  samples/                  # 演示/测试材料，不进入生产
```

### `scenario.yaml` 字段

```yaml
id: tender-bid                 # 小写字母/数字/连字符
version: 1.0.0                 # 内容变化时提升；相同 version 不同内容会被拒绝覆盖
runtime: pi
modelProfile: bank-default     # 必须存在于 deploy/af.config.yaml 的 model.profiles

roles:
  main:
    prompt: prompts/main.md
    tools: [af.plan, af.delegate, ...]
  technical-analyst:
    prompt: prompts/technical.md
    skills: [skills/technical-writing]   # 可选
    tools: [af.context_read, af.material_read, af.web_search, af.ask_user, af.progress, af.submit_result]
    allowedMaterialScopes: []           # 可选：按文件名限定材料
  # 需要几个专业角色就声明几个

knowledge:
  - knowledge/tender-rules.md
  - knowledge/evaluation-criteria.md

reportTemplate: templates/report.md
approvalRequired: []            # 旧审批链路使用；研究场景通常为空

checkpoints:                    # 任务创建时由 AF 生成的范围确认卡
  - id: bid_scope
    title: 确认投标范围
    question: 请确认招标人、标段、截止时间、联合体、交付范围。
    options: [按当前材料生成初稿, 我需要先补充/调整范围]
    factKey: bid_scope
    required: true

limits:                         # 只能比服务端更严格
  maxParallelChildren: 3
  executionTimeoutSeconds: 2400
  requestTimeoutSeconds: 1200
```

---

## 3. 具体迁移步骤

### 步骤 1：创建场景骨架

```bash
./rust/target/debug/af-server --new-scenario=bank-guarantee --name="银行保函审查"
```

该命令会复制 `scenarios/tender-bid` 到 `scenarios/bank-guarantee`，替换 `id`，并打印需要登记到
`policies.roleTools` 的角色工具片段。也可以手动：

```bash
cp -R scenarios/tender-bid scenarios/bank-guarantee
```

### 步骤 2：改 `scenario.yaml`

至少修改：

- `id`、`version`；
- `roles`：主角色 + 专业角色；
- 每个角色的 `prompt`、`tools`、可选 `skills`、`allowedMaterialScopes`；
- `knowledge`、`reportTemplate`；
- `checkpoints`（这个垂类必须让用户确认什么）；
- `limits`。

**主角色必须有 `af.plan` / `af.delegate` / `af.review_result` / `af.report_render`，
否则主 Agent 无法拆解/委派/验收/交付。**

### 步骤 3：写主提示词与专业提示词

`prompts/main.md` 必须说明：

- 这个垂类要交付什么；
- 报告/交付物拆成哪些 part；
- 哪些 part 优先交给哪个已配置角色；
- **角色缺失、委派被拒时主 Agent 必须自己兜底**；
- 验收标准（证据、来源、缺失项、口径）；
- 不能编造什么、不能承诺什么。

`prompts/<specialist>.md` 必须说明：

- 它负责哪一部分；
- 必须回答的专业问题；
- 必须使用哪些来源/工具；
- 输出 findings / evidenceRefs / unresolved 的要求；
- 哪些信息必须反问用户（human-in-the-loop）。

示例：

| 场景 | 主 Agent | 专业角色 |
|---|---|---|
| 信贷研究 | 材料、交叉核对、授信建议、报告 | company / industry / financial / risk |
| 投标 | 招标要求、汇总、偏离表 | technical / commercial / compliance |
| 保函审查 | 申请、条款、额度、报告 | legal / financial / operations |
| 贷后检查 | 预警、访谈、整改建议 | financial / operations / early-warning |

### 步骤 4：放知识、技能和模板

- `knowledge/*.md`：行业规则、口径、检索方法、合规要求；启动 Pi 时注入该角色的系统提示。
- `skills/<name>/SKILL.md`：Pi 原生 skill，按角色启动参数加载。
- `templates/report.md`：报告章节，用 `{#key}` 标记：

```md
## 一、项目与投标范围 {#overview}
## 二、资格与强制性要求响应 {#qualification}
```

模板 key 会参与渲染校验：`af.report_render` 的 section key 必须与模板一致；
非 `pending` 章节必须引用 finding，且正文里的数字必须能在证据原文中找到。

### 步骤 4.5：也可以从设置页完成 Agent / 模型配置

运行中的工作台「设置」支持（需要 `settings:manage` 权限）：

- 模型 Profile：新增、删除、切换当前 Profile；Profile 只包含 provider/model/maxTokens，
  凭据仍来自 Pi 宿主的 provider 配置；
- 场景 Agent：新增、删除、编辑名称、说明、角色提示词和可用工具；
  保存会更新当前场景源文件与角色工具白名单，并生成新的场景 digest；
- Agent 的“擅长什么、何时调用、能用哪些工具”由说明 + 提示词 + 工具白名单表达；
  新增 Agent 后，需要同时在主 Agent 提示词中说明何时调用它；
- 修改只影响新任务；已有任务继续使用创建时的场景快照。

设置页不是 Provider 凭据管理器：接入一个全新的 provider（baseUrl/API 类型/API Key）仍属于
部署/服务端配置，需要后续补 per-execution Pi provider 配置；当前改动的是已配置 provider 上的模型 Profile。

### 步骤 5：登记服务端角色工具（最容易漏）

在 `deploy/af.config.yaml` 添加：

```yaml
policies:
  roleTools:
    technical-analyst:
      - af.context_read
      - af.material_list
      - af.material_read
      - af.web_search
      - af.web_fetch
      - af.ask_user
      - af.progress
      - af.submit_result
    commercial-analyst: [...]
    compliance-analyst: [...]
```

规则：

- **场景工具和服务端 roleTools 是交集**；漏登记 → 该角色有效工具为空 → 委派被拒/主 Agent 兜底。
- 角色工具不能超过服务端全局允许的工具。
- 新角色名必须同时在 `scenario.yaml` 和 `roleTools` 出现。
- `main` 角色也要检查；不要只登记专业角色。

### 步骤 6：校验，不改运行中的服务

```bash
./rust/target/debug/af-server --validate --config deploy/af.config.yaml
```

输出会列出：

- scenario id/version/digest；
- 每个角色的声明工具数、有效工具数；
- report template 章节；
- checkpoints；
- 缺失的 roleTools、未知工具、空工具角色、模板错误。

**`errors` 为空再继续。** 这一步不需要重启 AF。

### 步骤 7：切换当前场景并重启

```yaml
# deploy/af.config.yaml
scenario:
  dir: scenarios/bank-guarantee
```

```bash
# 重启 AF 服务（示例）
kill $(cat var-rust-server.pid)
nohup env AF_DATA_DIR=var-rust AF_PI_MODE=real ./rust/target/release/af-server >var-rust-server.log 2>&1 &
echo $! > var-rust-server.pid
```

行为：

- **新任务**使用新场景快照；
- 已有任务继续使用创建时的旧快照，不受影响；
- 场景内容/digest 会记录在任务和审计中；
- 改角色/模板/知识只影响新任务，除非新建任务。

### 步骤 8：跑一条真实任务验证

1. 新建任务 → 上传你的样例材料；
2. 回答场景定义的 checkpoint（例如“确认投标范围”）；
3. 发送需求；
4. 观察任务图：主 Agent + 你配置的专业角色；
5. 打开「依据与交付」检查每个 Agent 的交付与证据；
6. 收报告 → 确认或要求修改。

---

## 4. 什么时候需要改代码？

大多数垂类**不需要**改 AF Core。只有以下情况需要：

### 4.1 需要新的业务工具

例如标书要导出 DOCX、算评分、生成偏离表：

1. `rust/src/api.rs`（内部工具 API）：增加工具 id/schema 与 handler；
2. `rust/pi-extension/af-extension.ts`：注册工具并转发到 AF 内部 API；
3. `deploy/af.config.yaml` 的 `roleTools` 与场景 `roles[].tools` 声明使用。

工具的实现仍走 AF 的鉴权、审计、幂等、额度、停止检查，不要绕过。

### 4.2 需要新的通用生命周期能力

例如“多场景并发选择”“按角色不同模型”“真正的知识库检索”——这些属于 AF Core 扩展，
不属于某个场景包。当前首版明确未实现。

### 4.3 模型/凭据

改 `model.profiles`，不要把模型密钥放进场景目录。当前一个场景使用一个 `modelProfile`；
按角色分模型需要后续扩展。

---

## 5. 当前限制（重要）

**当前 AF 配置是单活动场景**：`deploy/af.config.yaml` 只有一个 `scenario.dir`。
切换场景 = 改配置 + 重启；已有任务的快照不受影响。

数据库已经为每个任务保存 `scenario_id` / `scenario_snapshot_id` / digest，因此扩展成
“多场景同时在线、创建任务时选择场景”并不需要改数据模型：

1. 配置增加 `scenarios: [{id, dir}]`；
2. `ScenarioRegistry` 变成按 id 的 map；
3. `POST /api/tasks` 增加 `scenarioId`；
4. 工作页新建任务增加场景选择。

这是后续增强，不在首版内；首版采用单活动场景以避免多场景并发带来的运维复杂度。

---

## 6. 常见错误

| 现象 | 原因 | 处理 |
|---|---|---|
| 子 Agent 一启动就 `tool not enabled` | 服务端 `roleTools` 漏登记 | 补 `policies.roleTools`，重启 |
| 主 Agent 不委派，自己全做 | 主提示词没写角色分工，或角色不存在 | 改 `prompts/main.md`，检查 `scenario.yaml` roles |
| `scenario.yaml failed validation` | 字段/路径/工具名错误 | 运行 `scenario:validate` 看具体错误 |
| 报告渲染报 section 不匹配 | 模板 key 与 `af_report_render` sections 不一致 | 对齐 `templates/report.md` 与主提示词 |
| 报告渲染报数字无证据 | 正文数字不在引用 finding/证据原文中 | 补 finding 或把内容标为 pending |
| 改完模板旧任务没变化 | 任务使用创建时快照 | 新建任务验证；不要改旧任务快照 |
| 改知识后新任务没变化 | 场景未被重新加载 | 重启 AF；确认 `scenario.dir` 指向正确目录 |
| 迁移后角色能委派但工具为空 | 交集为零 | 同时检查 scenario 与 roleTools |

---

## 7. 迁移清单（复制到 PR/交付物）

- [ ] 新建 `scenarios/<id>/`，从示例复制
- [ ] `scenario.yaml` id/version/roles/tools/knowledge/template/checkpoints/limits
- [ ] `prompts/main.md` 写清 part 拆解、角色分工、兜底、验收标准
- [ ] `prompts/<specialist>.md` 写清专业问题、来源要求、输出格式
- [ ] `knowledge/`、`skills/`、`templates/`、`samples/`
- [ ] `deploy/af.config.yaml` 的 `policies.roleTools` 登记所有角色
- [ ] `af-server --validate --config deploy/af.config.yaml` → errors 为空
- [ ] 切换 `scenario.dir` 并重启
- [ ] 新建任务、回答 checkpoint、跑通真实任务
- [ ] 检查报告、依据链、审计、失败/待验收入口
- [ ] 更新项目 README / 场景 README / 部署配置
