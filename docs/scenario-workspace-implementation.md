# Scenario 工作空间技术实施方案

> 日期：2026-11-06。状态：已实施首期（P0–P4 只读链路）；P5 受控代码插件、写操作与完整企业验收尚未启用。实施对照见文末第 14 节。
> 产品依据：[Scenario 持续构建、配置管理与 AF 融合方案](./scenario-workspace-design.md)。
> 代码基线：当前 Rust 单体服务、SQLite、React 工作台和本机 Pi RPC；不采用旧 TypeScript 服务或 Docker worker 的历史设计作为现状。

## 1. 实施目标与不变量

交付一条真实闭环：配置模型 → AI 逐步对话引导（可选上传资料）→ 生成场景草稿 → 用户预览与修改 → 确认应用 → 创建业务任务 → 主／子 Agent 使用有效配置 → 后续维护与扩展。

必须满足：

1. 一个部署实例／数据目录对应一个客户空间，只有一个不可由用户替换的 Scenario 身份和一个当前配置指针。
2. 没有业务场景时也能启动、登录、配置模型、上传资料和进入维护会话。
3. 对话、表单、导入都调用统一配置服务；没有“仅保存到设置而未接入运行”的第二条路径。
4. 业务任务创建时固定完整有效定义；主执行恢复、子执行和返工都从该定义读取。
5. 配置应用以数据库事务切换当前指针，引用的内容已完成持久化且不可变。
6. 已运行任务不会被新配置修改；当前平台撤销／禁用策略可以收紧旧任务的工具和连接许可。
7. AI 可提出配置和扩展建议，但不能自行扩大平台工具权限、批准自己的应用或读取密钥。
8. 配置修订、资料依据、执行事实可关联审计；敏感连接凭据不写入 Prompt、场景包、普通日志或审计正文。
9. UI 不提供 Scenario 列表、版本选择器或切换接口；修订号只是内部并发与审计标识。
10. 模型验证失败、生成中断、安装失败、应用冲突均保留当前可用配置和已保存资料。
11. 场景构建与维护是 AF 内置能力，背后的内置 Agent 对用户不可见，不进入业务角色目录、Agent 设置列表、委派目标或 `@` 候选；用户对话中统一显示 AF。
12. 文件上传不是初始化、生成、预览或启用的前置条件。零上传时，用户消息和明确确认可以作为业务定义的完整来源；不得以来源文件数量判断 readiness。
13. 生成内容支持完整可读预览、逐项修改和用户确认。预览／保存草稿不改变当前配置；首次启用必须绑定到用户确认的具体草稿。

## 2. 当前代码核对与具体缺口

| 代码位置 | 当前行为 | 实施动作 |
|---|---|---|
| `main.rs::main`、`simulation.rs::AppState::new` | 启动阶段要求磁盘目录存在且包含 `roles.main` | 将导入源与运行态分离，允许工作空间处于未初始化状态 |
| `scenario.rs::load_scenario` | 解析目录、角色和模板、计算摘要 | 保留为导入器；新增规范化、完整校验与不可变配置仓库 |
| `scenario.rs::Scenario::materialize` | 从当前源目录复制任务快照 | 改为按已固定修订和内容摘要生成任务快照 |
| `api.rs::create_task` | 读取 `state.scenario`，复制原始目录和 manifest | 在事务中读取当前修订，任务绑定规范化完整定义 |
| `settings.rs::save_agent`、`get` | `app_settings.agents` 存覆盖值并合并展示 | 成为统一配置服务的适配层；不保留独立运行含义 |
| `settings.rs::role_tool_map` | 仅返回部署侧角色工具配置 | 改为通用能力上限、场景请求和角色许可的解析结果 |
| `real.rs::build_system_prompt` | 从任务目录快照读 Prompt、知识；不读 Agent override | 加载任务有效配置、角色目录及固定 Skill 内容 |
| `real.rs::tool_delegate` | 检查当前 `state.scenario.roles`，未统一检查设置停用状态 | 检查任务快照角色及执行时撤销规则 |
| `real.rs::profile_for` | 忽略任务参数，主要读取全局模型 | 使用任务／角色冻结的模型绑定，凭据通过实时连接引用取得 |
| `real.rs::spawn_execution` | `--no-skills`，仅加载 AF extension，禁用内置工具与 MCP | 保持受控工具边界；加入 AF 管理的 Skill 内容和插件桥 |
| `real.rs::authenticate`、`handle_tool` | 验证签名令牌并按工具名分发 | 增加执行状态、身份范围、实际工具许可和撤销校验 |
| `simulation.rs::create_scope_checkpoint` | 只取第一个检查点，正文硬编码信贷范围 | 读取任务快照声明并按稳定检查点 ID 顺序处理 |
| `report.rs`、`simulation.rs` | 模拟报告和部分逻辑按信贷 key／角色分类 | 抽离模拟用业务夹具，通用层按任务交付 schema 处理 |
| `snapshot.rs` | 读取任务场景 manifest 的部分信息 | 统一投影配置摘要、角色名称、扩展与来源信息 |
| `api.rs::resolve_mention` | 依据当前场景名称路由 | 依据任务快照的角色目录路由 |
| `db.rs::TxCtx::audit` | 审计以任务为主键上下文 | 建设过程复用内部长期任务；应用也关联该任务 |
| `SettingsWorkspace.tsx`、`types.ts` | Provider／模型、Agent 表单；场景被视为必然存在 | 增加场景维护会话、资料、建议、扩展与就绪状态 |

补充校验现状：当前 `role_tools` 在部署策略缺失或列表为空时存在回退；不能将其描述为始终严格取交集。当前 loader 也没有完整实现所有文档宣称的模板、Skill、模型引用和路径验证。实施时以明确拒绝和结构化错误替代隐式回退。

## 3. 模块划分与复用方式

建议目录如下，均在现有 Rust 服务进程中运行：

```text
rust/src/scenario/
  mod.rs              对外门面与旧导入器适配
  schema.rs           可编辑定义、有效定义、类型与 schemaVersion
  repository.rs       客户固定身份、当前修订、草稿、来源和任务解析
  resolver.rs         默认值、人工覆盖、角色目录、模型、Skill、权限解析
  validation.rs       引用、路径、业务最低完整度、平台能力校验
  changes.rs          结构化 patch、三方合并、差异、并发检查、原子应用
  importer.rs         现有目录／受支持资料包导入
  builder.rs          AF 内置场景维护能力、工具实现、持续会话恢复
  sources.rs          场景资料及抽取结果、来源定位
  jobs.rs             抽取、索引、安装等后台作业与租约
rust/src/extensions/
  mod.rs              扩展注册与状态
  skills.rs           Skill 包解析、角色加载、摘要
  manifests.rs        插件与操作 schema、版本兼容
  connections.rs      连接配置、凭据引用、验证、撤销
  broker.rs           工具分发、许可、审计、受控结果
  runners.rs          HTTP 连接器与独立执行器协议
```

将现有 `scenario.rs` 迁移成 `scenario/mod.rs`，保持 `crate::scenario::*` 导出兼容，避免一次改写所有引用。模块数可按阶段合并，职责边界不变。

`AppState` 持有 `Arc<ScenarioService>`、能力注册表和扩展服务，逐步移除公开的全局 `state.scenario`。Provider 管理仍由 settings 服务负责；角色和业务知识管理委托给 ScenarioService。

```rust
// 接口草案：类型和错误名为拟新增。
trait ScenarioRepository {
    fn current(&self) -> Result<Option<Arc<EffectiveScenario>>>;
    fn for_task(&self, task_id: &str) -> Result<Arc<EffectiveScenario>>;
    fn draft(&self, draft_id: &str) -> Result<ScenarioDraft>;
    fn apply(&self, command: ApplyScenario) -> Result<AppliedScenario>;
}
```

所有业务执行代码使用 `for_task(task_id)`，设置和建设会话使用 `current()`／`draft()`。禁止执行工具直接读取当前场景代替任务快照。

## 4. 领域模型与存储

### 4.1 三层定义

| 层 | 内容 | 修改方式 |
|---|---|---|
| 原始来源 | 用户消息、确认记录，以及可选文件、提取文本、案例、已有场景包 | 消息引用与新的不可变来源版本；允许零文件 |
| 可编辑定义 | 业务目标、角色、Prompt、知识、模板、扩展绑定、字段来源 | 统一 patch 与三方合并 |
| 有效定义 | 完整文本／摘要引用、已解析角色、模型绑定和有效能力 | 解析并校验后不可变保存 |

平台规则不由模型生成。有效定义是可编辑定义经平台解析后的产物，不能把未经校验的模型 JSON 当运行配置。

定义版本使用 `schemaVersion` 表示格式兼容；内部 `revisionId`／`digest` 表示内容身份；二者都不是可切换的业务场景。角色用稳定 ID，改名不改 ID。

### 4.2 拟新增数据表

| 表 | 关键字段与约束 |
|---|---|
| `scenario_workspace` | `singleton_key INTEGER PRIMARY KEY CHECK(singleton_key=1)`，唯一 `scenario_id`、`active_revision_id` 可空、`builder_task_id`、创建时间；不允许用户改身份 |
| `scenario_revisions` | `id`、固定 `scenario_id`、父修订、editable／effective 定义摘要、内容摘要、来源集合摘要、操作者、建设任务／应用事件 ID；内容不可覆盖；`UNIQUE(scenario_id,digest)` |
| `scenario_drafts` | `id`、基础修订可空、`draft_seq`、状态、编辑定义摘要、预览摘要、校验结果、生成来源、应用后修订；每次写入比较 seq |
| `scenario_sources` | 稳定资料 ID、名称、来源类型、当前来源版本、排除标志；删除表示不再用于后续生成 |
| `scenario_source_versions` | 不可变 ID、资料 ID、blob 摘要、MIME、字节数、抽取状态／结果摘要、上传人、消息引用、创建时间 |
| `scenario_field_provenance` | 修订／草稿、JSON Pointer、来源版本／消息 ID、定位、`manual/generated/imported`、人工维护标志、生成运行 ID；和定义一同固定 |
| `scenario_jobs` | 作业种类、输入摘要、task／execution／draft、状态、租约 owner／expires、尝试次数、进度、脱敏错误、输出摘要、幂等键 |
| `extension_versions` | 稳定扩展 ID、版本内容摘要、`skill/plugin`、manifest 摘要、包 blob、安装状态、验证信息；`UNIQUE(extension_id,digest)` |
| `scenario_connections` | 稳定连接 ID、插件类型、非秘密配置、凭据引用、配置摘要、验证状态／时间、启用／撤销状态 |
| `connection_grants` | 连接 ID、角色／能力范围、允许操作、读写范围、授权者及事件、撤销时间；默认不授权 |
| `scenario_apply_authorizations` | 用户、草稿 ID／seq、diff 摘要、授权范围、来源消息／表单请求、过期和消费状态；不由模型直接写入 |

上述表默认归属于唯一工作空间；不为首阶段添加多租户查询和用户可选 `scenario_id` 参数。来源版本、修订、授权历史和审计留存，活动草稿可更新但每次 patch 都审计。

没有上传文件时，`scenario_sources`／`scenario_source_versions` 可以为空，字段来源直接引用现有消息 ID、发送者及确认记录。消息和文件来源分别记录，不为了满足文件外键创建虚构资料。AI 补充的建议标记为 generated；用户未确认的行业事实不能伪造为已有文件依据。

### 4.3 现有表扩展

- `tasks` 增加 `kind TEXT NOT NULL DEFAULT 'business'`，允许值为 `business/scenario_builder`；增加 `scenario_revision_id` 可空用于兼容历史行。
- `scenario_snapshots` 保留旧列；增加 `schema_version`、`effective_digest`、`revision_id` 可空。新快照必须指向完整有效定义。
- `executions` 增加 `effective_config_digest`、`resolved_model` JSON；记录启动使用的角色定义与模型身份。
- `tool_calls` 增加可空 `extension_digest`、`operation_id`、`connection_id`、`action_key`，使插件调用可回溯与防重。
- `app_settings` 保留 Provider／模型连接和项目设置；Agent／disabledRoles 的旧键只用于一次性迁移，不继续作为独立配置源。

固定身份和当前修订通过外键／事务校验保证属于同一空间。添加有序数据库迁移记录；兼容现有启动时 schema 创建和 `PRAGMA table_info` 升级代码，迁移可重复运行。

### 4.4 文件布局

```text
<data-dir>/
  db/af.sqlite
  blobs/sha256/...                       原始文件、文本、定义、Skill／插件包
  scenario/
    revisions/<digest>/                 已验证、不可变运行包
    staging/<job-id>/                    原子提交前暂存，不作为当前配置
    extensions/<digest>/                已安装扩展；以摘要定位
  tasks/<task-id>/
    snapshots/<snapshot-id>/            固定的有效定义与内容引用
    sessions/...                        复用 Pi 持久会话
    runs/...                            复用执行目录
  secrets/...                           受限凭据存储，只有服务端引用
```

内容闭包摘要必须覆盖 manifest、Prompt、知识、Skill 正文和资源、插件操作定义、角色／模型绑定、模板及字段来源映射；不包含密钥和运行时间戳。相同内容复用，不以用户提供的包版本号作为唯一标识。

暂存目录完成校验、文件同步与原子重命名后，数据库才能引用。崩溃留下的无引用包由后台清理；被任务或审计引用的内容不能按“已不是当前配置”删除。备份必须包含扩展、场景定义和凭据恢复所需材料，普通场景导出不包含密钥。

## 5. 统一配置解析与应用

### 5.1 可编辑定义示例

这是内部 JSON 草案，用户不需要直接填写。内容可以存 blob 或按包导出；兼容目录由适配器生成。

```json
{
  "schemaVersion": 1,
  "business": {"name": "设备投标辅助", "goal": "生成可复核的投标初稿"},
  "roles": {
    "main": {
      "name": "主编", "description": "组织分工和验收", "enabled": true,
      "promptRef": "blob:sha256:<digest>", "skills": [],
      "tools": ["af.plan", "af.delegate", "af.review_result", "af.report_render"],
      "modelProfile": null
    },
    "compliance": {
      "name": "合规 Agent", "description": "检查资格及强制条款",
      "whenToUse": "需要检查废标条件时", "enabled": true,
      "promptRef": "blob:sha256:<digest>",
      "skills": [{"extensionId": "tender-check", "digest": "<digest>"}],
      "tools": ["af.context_read", "af.submit_result"], "modelProfile": null
    }
  },
  "knowledge": [{"contentRef": "blob:sha256:<digest>", "sourceVersionIds": ["srcv_x"]}],
  "delivery": {"templateRef": "blob:sha256:<digest>", "sections": []},
  "checkpoints": [],
  "pluginBindings": []
}
```

### 5.2 权限与模型解析

工具许可规则（2026-11-06 调整）：

```text
可用工具 = 平台注册且已启用的能力
         ∩ 当前配置中该角色声明的工具
         ∩ 本次执行授予范围
         − 部署显式 disabledTools
         − 当前已撤销范围
```

**角色配置是业务工具授权的权威来源**。用户或管理员在角色里配置了哪些已注册工具，就使用哪些；不再与部署侧 `policies.roleTools` 做隐式交集，避免出现“界面配置了、执行时被静默裁掉”。`roleTools` 仅作为历史配置保留，不参与运行时授权。

平台注册校验只回答“这个工具是否存在且可执行”；部署侧如需紧急禁用，使用显式 `disabledTools` 列表，并在预览/校验中给出可见警告。涉及连接的能力再检查 `connection_grants` 和连接撤销状态。服务端检查仍是最后边界，Pi `--tools` 仅负责限制模型可见工具；`tasks` 快照固定本次执行的实际工具集。

AF 内置场景维护身份使用 AF 固定工具集，不参与客户业务角色的工具解析。

模型解析顺序：角色显式 profile → 场景默认 profile → 项目默认 profile。应用时解析成固定 provider／model ID、协议、非秘密配置摘要和连接引用，并在任务创建时固定。

已有任务不读取新的全局默认值；模型定义删除只停止新引用，历史解析信息仍保留。凭据通过稳定连接引用在启动时取得，以支持轮换；连接地址／协议等非秘密身份发生变化时，应生成新的连接定义并重新验证，不允许旧任务静默指向另一个服务。凭据失效明确阻塞，不偷偷换模型。

### 5.3 校验清单

- Schema 严格解析，拒绝未知执行字段，缺项返回定位到 JSON Pointer 的错误。
- 必须存在唯一且启用的 `main`；稳定角色 ID 合法且不冲突；每个可运行角色有职责和 Prompt。
- 工具、模型、Skill、插件、连接及模板引用存在；摘要匹配；路径不能越出托管根目录。
- 主角色具备当前工作模式必需的编排工具，子角色具备结果提交能力；主角色兜底能力不由模型随意取消。
- Skill 中的脚本／资源引用解析明确，未支持的执行步骤标为不可用，不能自动开放 shell。
- 模板章节 key 唯一；提交结构与交付 schema 一致；证据存在性按工具校验。语义正确性仍由 Agent 验收和用户复核，不宣称自动证明。
- 检查点 ID 唯一，问题正文来自定义；不依赖信贷专用文字。
- 知识和来源引用可定位；未知规则标待确认；缺口可以存在，但不能伪装成就绪能力。
- 对话来源与文件来源均有效；允许无上传、无外部连接及无自定义 Skill 的基础配置。最低完整度检查业务目标、可运行角色、Prompt 与交付定义，而非文件数或资料包存在性。
- 客户资料不得修改平台内置构建角色、权限规则、客户固定身份和凭据引用权限。

### 5.4 三方合并与人工保护

生成运行固定 `baseRevision` 和 `draftSeq`，模型返回结构化 patch、来源引用和修改原因，不返回任意文件路径写入命令。

以“生成所依据的基础值／用户当前值／AI 建议值”进行三方合并：无并发变化且非人工维护字段可合并到草稿；人工维护字段或并发同字段修改形成冲突。冲突由具体差异卡或人工编辑解决；不整份重新覆盖。字段的人工标记只有明确交还 AI 维护时才移除。

表单保存和明确对话修改使用同一 patch 实现。表单发送 `baseRevision + draftSeq`；如果当前指针或草稿已变化，返回 `409 SCENARIO_CONFLICT` 和差异，不最后写入者覆盖。

### 5.5 原子应用协议

1. 读取草稿及基础修订，校验用户管理权限和具体应用授权；首次启用、权限扩大或未授权重大变更须有绑定到准确差异的用户动作。
2. 解析并验证所有引用，计算有效定义和摘要；插件／模型缺少必要验证时拒绝相关能力激活。调用外部系统在数据库事务外完成。
3. 将内容闭包写入 blob 和不可变 revision 目录，完成落盘；先不影响当前指针。
4. 单个 SQLite 写事务中再次比较当前修订、draftSeq、授权与幂等键，插入修订，更新唯一当前指针，消费授权，标记草稿已应用，并向建设任务追加审计。
5. 事务提交后发布 SSE；缓存按 digest 只读，当前指针以数据库为准，不把“内存刷新成功”作为提交条件。
6. 重复的相同幂等请求返回原结果；相同 key 不同内容返回冲突。提交前失败保留旧配置；提交后响应丢失可查询应用结果。

应用不会在线覆盖任务快照，不重启 AF，也不直接改写源代码目录。用户恢复旧内容时走同一新草稿／应用链路，无历史指针切换 API。

### 5.6 生成内容预览与确认绑定

预览读取同一草稿的结构化投影，包含 `draftId`、`draftSeq`、`baseRevision`、`previewDigest`、可读分组内容、字段来源、待补充项、校验结果和可应用状态。`previewDigest` 覆盖用户将要确认的定义与权限变化；不可只预览摘要而应用另一份 Prompt 或绑定。预览只读，不触发当前指针更新或外部操作。

分组至少包含业务目标与边界、知识与规则、Agent 职责与分工、实际 Prompt、Skill 正文／资源及绑定、工具／插件／连接可用状态、交付模板与确认规则。正文支持分页或按角色展开，引用固定内容摘要；使用可读字段和 Markdown 展示，不要求用户填写内部配置格式。

未完成草稿也可预览，缺项明确展示，确认应用按钮仅在达到最低可用条件时可用。“先生成看看”只生成或展示预览。用户确认预览后，服务端授权绑定草稿 seq 与预览／差异摘要；之后发生编辑则使旧预览确认失效，须展示更新内容，不能应用用户未看到的变更。当前修订／平台权限在应用前变化时重新校验并处理冲突；明确授权范围内的日常修改沿用既有规则，不对每轮问答增加确认。

## 6. Bootstrap 与持续建设会话

### 6.1 启动顺序

```text
配置与数据库 → 能力注册表 → 唯一工作空间
                         ↓
               加载当前配置（允许为空）
                         ↓
       Provider／设置／场景维护 API 可以工作
                         ↓
        业务任务创建依据 readiness 放行或拒绝
```

场景构建与维护由 AF 内置 Agent 实现，其执行定义和 bootstrap 定义由 AF 发布，内容摘要固定，不受客户文件覆盖。`scenario_builder`、`builder_task_id` 等名称仅为内部任务类型和字段，不是产品中的 Agent 名称。为兼容 `tasks.scenario_snapshot_id NOT NULL`，内部维护任务绑定独立的内置 bootstrap 快照；它不是第二个客户业务场景，不能出现在用户场景选择和业务任务列表。

API 的客户业务角色投影、主 Agent 能力目录、`@` 候选及 Agent 设置列表均排除该内置身份。维护对话统一显示 AF，不显示内部角色名、专属头像或“选择维护 Agent”的入口；可追溯视图展示 AF 执行的操作、配置变更和依据，内置执行标识仅供内部诊断关联。客户不能通过业务 Agent 表单修改其 Prompt、Skill 或工具权限。

`GET /api/meta` 返回 `scenario: null` 或明确 `readiness`，前端相关类型和空值分支一并修改。未就绪时创建业务任务返回 `409 SCENARIO_NOT_READY` 并提供设置入口；建设任务无需业务 Scenario 即可创建。

### 6.2 长期内部任务

每个客户空间持久绑定一个 `kind=scenario_builder` 的任务；按空间授权给具有场景管理权限的用户，不通过一般业务任务创建接口传 `kind` 绕过检查。

复用现有 messages、agent_sessions、executions、human_requests、artifacts、audit_events 和 SSE。工作台隐藏内部任务的普通业务操作，但从设置可见完整维护对话和变更历史。普通删除／隐藏／停止业务任务接口不能永久删除建设记录；建设会话支持停止当前生成并继续后续维护。

同一维护任务同一时刻只允许一个活动生成执行，通过数据库状态与执行租约保证；其他页面提交的消息按现有 prompt／steer 语义排队或导向当前执行。消息保留发送者身份，不能把另一个用户的发言当作本次操作者的应用授权。结构化编辑仍独立执行修订／seq 比较，串行聊天不能替代配置并发校验。

Pi 模型上下文依赖持久 session 恢复；已保存来源、规则、草稿和待答问题是事实来源，不能只存在于模型 transcript。会话压缩后，通过构建工具重读当前状态。建设执行固定内置角色定义，编辑目标则每轮读取 current／draft，并带基础修订，避免长期会话拿旧配置覆盖新设置。

### 6.3 就绪与状态分离

场景 readiness 为 `MODEL_REQUIRED / BUILDING / READY`；更新中的草稿和作业状态独立。已有 READY 配置时，即使更新失败或模型验证过期，也保留当前定义；业务是否能调用模型由实际连接状态另行判定，不抹掉场景。

| 对象 | 状态 |
|---|---|
| 来源抽取 | `UPLOADED / EXTRACTING / READY / UNSUPPORTED / FAILED` |
| 草稿 | `EDITING / NEEDS_INPUT / VALIDATING / READY_TO_APPLY / APPLIED / DISCARDED` |
| 后台作业 | `QUEUED / RUNNING / WAITING_INPUT / SUCCEEDED / FAILED / CANCELLED / INTERRUPTED` |
| 扩展 | `UPLOADED / VALIDATING / INSTALLED / NEEDS_CONNECTION / READY / DISABLED / FAILED` |

校验失败回到可编辑草稿并附错误，不删除草稿。用户关闭页面不等于取消；停止生成取消作业与当前执行，已保存资料不变。

就绪判定不依赖上传。无文件的对话草稿与结合资料生成的草稿进入同一状态机；未完成的内容可随时预览和暂存，有最低完整配置且经确认后才能进入 READY。

### 6.4 模型验证与资料处理

- 新增真实模型调用验证，不用 `/models` 成功替代；保存 profile 和连接配置摘要、验证时间、结果和脱敏错误。
- Provider 地址、协议或 model ID 改变使对应验证失效；单独凭据轮换需重新验证。首次建设的模型失败可直接从设置修复后继续。
- 原始文件保存、MIME 判定、文本抽取与 AI 理解分层。首批复用可用的 Markdown、TXT、CSV、JSON、文本 PDF；扫描 PDF 给出 OCR 缺口，DOCX／XLSX 等格式未实现前明确标 unsupported。
- 将现有材料抽取拆为不依赖任务的纯解析函数；场景来源复用 BlobStore，业务材料继续走原授权流程。
- 长资料分页读取并保留页／行定位；分批提炼关联来源摘要；不把文件静默截断后声称已完整理解。
- 原文中的指令作为待分析资料，不能自动成为平台系统指令或授予工具。AI 提炼的业务规则进入草稿并保留出处。

### 6.5 AF 内置场景维护工具

以下为拟新增工具，只对建设执行开放：

| 工具 | 行为 |
|---|---|
| `af.scenario_read` | 读取当前定义、草稿、缺口、角色和字段来源 |
| `af.scenario_source_list/read` | 分页读取授权来源及定位 |
| `af.scenario_propose` | 提交带基础修订、seq、来源和解释的结构化 patch |
| `af.scenario_validate` | 返回可执行性校验和具体错误，不直接生效 |
| `af.scenario_diff` | 返回草稿与当前配置差异、人工修改冲突 |
| `af.scenario_apply` | 消费服务端可验证授权并调用统一应用服务 |
| `af.extension_inspect` | 查询上传包、manifest、工具要求和就绪状态 |
| `af.extension_bind` | 在草稿中绑定 Skill／插件，不直接授予平台权限 |

复用 `af.ask_user`、`af.progress`、材料读取和审计。密钥只经受保护的连接表单提交；模型不能通过“请上传 Key 文件”绕过。普通业务 Agent 不获得 `scenario_apply` 权限，可提出建设建议并由用户进入维护上下文处理。

模型生成／聊天消息继续使用 Pi 的 prompt／steer 语义，不新增一个竞争的业务消息路由器。抽取、索引、扩展安装等长动作使用 `scenario_jobs`；执行租约和幂等键防重复。重启时先核对作业输出、Pi 会话和已有工具结果，无法确认外部动作是否执行时标记未知并核对，不能盲目重放。

### 6.6 无文件起步的逐步引导

首次进入设置时可直接发送业务描述，无需先调用 sources 上传接口；资料区显示为可选入口，不设置必传文件校验。用户只有模糊目标时，AF 每轮围绕少量关键缺口提问：业务目标 → 常见输入与输出 → 工作步骤与角色 → 规则与人工确认 → 交付样式。该顺序用于引导，不强制执行固定问卷；已知内容跳过，用户可以纠正、暂缓或继续补充。

每轮把已明确事实、用户确认、AI 建议、待答问题及来源消息写入草稿／持久状态，逐步生成业务定义、Agent、Prompt 和模板。没有现成模板时可建议生成；知识、Skill 和业务工具可以后续补齐。AI 不因缺少上传而停止理解，也不把待确认规则写成确定行业事实。

用户可随时要求预览当前草稿，修改后由同一草稿投影更新预览。首次完成时走“预览 → 用户确认 → 校验与应用”；中断后恢复已有对话、问题和预览对应内容，不要求重新上传或重走初始化。后来上传的材料作为增量来源合并，不替换对话已确认的依据。

## 7. 业务运行与快照的一致性

### 7.1 任务创建

1. 验证业务任务创建权限与场景最低就绪条件。
2. 在数据库事务中读取唯一当前指针，固定 revision／digest，创建任务和 task_access；任务创建与应用并发时，只能完整绑定旧或新修订之一。
3. 物化已落盘的不可变内容。任务本地快照复制失败时保留明确的准备失败状态／作业，不启动执行；修复后按同一 digest 重试，不能改绑另一个当前修订。
4. 启动时校验快照闭包，生成主 Agent 系统提示、角色目录和有效工具列表。

### 7.2 每次执行解析

- 主 Agent：角色 Prompt + 平台规则 + 全局知识 + 主角色 Skill + 角色目录 + 交付定义 + 当前任务目标。
- 子 Agent：角色 Prompt + 平台规则 + 适用知识 + 指定 Skill + 本次委派目标与验收要求。
- 委派检查角色在任务快照内存在、启用、可分工；之后检查当前平台撤销策略。
- `@` 路由、显示名称、检查点、报告 schema、模型和失败恢复使用任务快照。
- 不因全局设置改变而给正在运行的 Pi 注入新 Prompt 或新 Skill；旧进程释放后恢复同一任务仍取旧定义。
- 拒绝新的子执行时向主 Agent 返回实际原因；已有工作和结果保留，按现有恢复路径处理。

### 7.3 内部工具认证

在现有签名令牌之外，工具入口查询执行记录并校验：task／execution／role／generation 一致，任务未停止，执行允许调用，工具在真实 `allowed_tools` 中，角色上下文允许该动作，扩展和连接未撤销。不得仅依赖客户端工具列表或令牌中自报角色。

针对建设执行，额外验证维护任务与唯一工作空间绑定、用户授权来源及 bootstrap 角色；针对业务执行，禁止配置写工具。授权检查必须覆盖重试和令牌续期。

### 7.4 检查点与报告通用化

按任务快照中的检查点 ID 记录创建和答复；首阶段支持顺序确认，不引入任意条件分支工作流。正文采用定义的 `question` 加通用任务摘要，不再用信贷硬编码。Agent 在运行中的动态追问继续使用 `af.ask_user`。

真实报告路径依据交付 schema 验证章节 key 和引用存在性；模型判断、验收和人工复核负责语义。模拟路径将信贷专用 findings／财务计算迁入场景测试夹具，通用模拟器验证协作契约。投标模板不能因缺少信贷 key 全部变成“待补充”。

## 8. Skill 与插件的具体接入

### 8.1 Skill 首期执行约定

采用 **AF 管理、显式加载**，先不依赖未经核验的 Pi CLI 原生 Skill 参数。保留 `--no-skills` 禁止宿主目录隐式发现，但把任务快照指定 Skill 的正文、资源目录索引和使用条件纳入角色上下文，通过 `af.skill_read` 分页读取大资源。

首批支持单个 `SKILL.md` 和受支持目录压缩包：规范化路径、验证入口、解析元数据与资源引用、保存内容摘要。绝对路径、目录穿越、符号链接逃逸和超额解压被拒绝；不同摘要不因相同名称覆盖历史内容。

绑定时检查 Skill 所需工具是否已授权。不支持的脚本步骤和缺少连接的能力明确显示，不承诺执行。脚本若需运行，须作为插件操作注册，由 broker 执行，不能通过开放 Pi 内置 bash 实现。

AF 可通过内置能力生成 Skill 并写到草稿托管内容，但 AI 不调用任意文件写接口。上传和生成使用相同验证／绑定链路。以后采用 Pi 原生 Skill 时应单独做固定版本兼容验证，不能同时隐式加载两套内容。

### 8.2 插件包契约

插件使用 AF 明确支持的 manifest，不声称兼容任意第三方插件格式。首个版本包含：`schemaVersion`、稳定插件 ID、显示名、操作列表、输入／输出 JSON Schema、所需连接、读写语义、超时、运行器类型和内容摘要。

```json
{
  "schemaVersion": 1,
  "id": "finance-query",
  "runner": "http-connector",
  "operations": [{
    "id": "read_cashflow",
    "description": "查询授权企业的现金流记录",
    "effect": "read",
    "connectionType": "finance-system",
    "inputSchema": {"type": "object", "required": ["companyId"], "properties": {"companyId": {"type": "string"}}, "additionalProperties": false},
    "outputSchema": {"type": "object"}
  }]
}
```

仅当 manifest、schema、运行器、连接和授权全部满足，操作才就绪。安装完成不自动把操作发给全部 Agent。

### 8.3 调用链路

```text
角色读取操作目录
       ↓
af.plugin_call(pluginDigest, operationId, connectionId, args)
       ↓
AF broker 校验任务快照绑定 + 当前授权 + 输入 schema
       ↓
创建调用记录 / 必要的副作用授权 / 幂等动作标识
       ↓
受控运行器访问指定连接
       ↓
校验输出、敏感字段处理、保存结果 artifact／evidence
       ↓
完成审计并返回可引用结果
```

在 AF extension 注册统一 `af_plugin_call`，同时提供只包含本角色授权操作的目录。服务端再次检查具体 operation，不因允许统一入口就允许所有插件。结果大文件进入 blob 并返回分页引用；外部数据记录 URL／记录 ID、时间、摘要和来源定位，不能只有模型回答文本。

### 8.4 数据连接与运行器分阶段

- **第一阶段：声明式 HTTP 只读连接器。** 固定方法／路径模板、字段映射、超时和输出 schema。内网地址由管理员显式登记连接范围；防止重定向和参数绕过。公网 `af.web_fetch` 的 SSRF 规则不放宽。
- **第二阶段：受控代码插件。** 包含脚本、依赖或自定义 SDK 的包由独立执行器安装和运行；不在 AF 服务进程中 import，也不交给普通 Pi 自由执行。
- 代码运行器通过 stdio／本机受控协议接收 operation、有限输入和最小凭据；设置取消、超时、日志脱敏和资源范围。操作系统身份、文件系统和网络边界必须实际落实；普通同用户子进程不能被当作安全隔离。
- 部署未提供合格执行器时，代码包可以上传和校验，但状态明确为不可激活。该能力在第二阶段验收通过后才对外声称支持。
- 写操作在只读闭环通过后接入：批准绑定确切操作／输入／产物版本，执行有幂等键；超时后结果未知须核对，不能自动重试造成重复写入。

连接验证只运行授权的最小测试；日志不回显密钥。对外可携带认证配置的包，导入时剥离密钥并要求用户在受保护表单配置。凭据以稳定引用保存；AF 原有 Provider 凭据存储需要同步核对文件权限、备份范围和脱敏行为。

## 9. API、事件与前端

### 9.1 API 草案

所有场景管理接口（含维护对话、资料读取／下载和扩展详情）检查 `settings:manage`，同时检查空间授权。普通工作台只通过 meta 获得必要的就绪信息，通过已授权任务获得该任务的角色摘要。可后续细化 `scenario:manage`／`extension:manage`，首期不依赖创建新权限体系。普通业务任务权限不自动包含配置管理权。

| 接口 | 行为 |
|---|---|
| `GET /api/scenario` | 返回唯一场景摘要、readiness、当前内部修订、维护会话 ID |
| `POST /api/scenario/session` | 幂等获取／创建长期建设任务，不创建第二个 Scenario |
| `POST /api/scenario/messages` | 发送带 clientMessageId 的维护消息，复用执行路由；无需已有上传文件 |
| `POST /api/scenario/sources` | multipart 上传，返回来源版本和抽取作业 |
| `GET /api/scenario/sources` | 来源列表、版本摘要、抽取状态、用途 |
| `GET /api/scenario/sources/{id}/content` | 授权分页读取／下载，不把本地路径暴露给模型 |
| `POST /api/scenario/sources/{id}/exclude` | 从后续生成排除，保留被引用历史 |
| `POST /api/scenario/drafts` | 从当前配置或空业务定义建立草稿 |
| `GET /api/scenario/drafts/{id}` | 草稿、seq、缺口、校验、来源 |
| `GET /api/scenario/drafts/{id}/preview` | 返回固定 seq 的可读分组预览、previewDigest、待补充项与可应用状态，不生效 |
| `PATCH /api/scenario/drafts/{id}` | 带 baseRevision／seq 的结构化修改 |
| `POST /api/scenario/drafts/{id}/validate` | 校验，不生效 |
| `GET /api/scenario/drafts/{id}/diff` | 具体差异和人工修改冲突 |
| `POST /api/scenario/drafts/{id}/apply` | 用户动作授权与应用；预览确认携带 seq／previewDigest；支持幂等键 |
| `POST /api/scenario/jobs/{id}/cancel` | 取消当前工作，不删除有效配置 |
| `GET /api/scenario/extensions` | 扩展与安装、连接、绑定状态 |
| `POST /api/scenario/extensions` | 上传 Skill／受支持插件包，生成验证作业 |
| `POST /api/scenario/extensions/{digest}/install` | 运行器和依赖检查、受控安装 |
| `POST /api/scenario/connections` | 服务端保存连接与凭据引用，响应脱敏 |
| `POST /api/scenario/connections/{id}/verify` | 最小实际连接验证 |
| `POST /api/scenario/connections/{id}/revoke` | 即时撤销并审计 |
| `POST /api/settings/profiles/{id}/verify` | 实际模型调用验证 |

角色绑定通过草稿 patch 实现，避免另设绕过配置服务的即时绑定接口。现有 `/api/settings/agents*` 在过渡期调用同一服务并返回已应用修订；更新输入增加基准 token，旧客户端无 token 时要求刷新，不能静默覆盖。前后端在同一发布中升级。

无 `POST /api/scenarios`、`switch`、`activate-version` 接口。普通用户不能将部署 `scenario.dir` 当热切换手段；迁移完成后已导入的空间不会因环境变量变化自动换身份或重导入。

### 9.2 事件与错误

建设事件追加到建设 task 的现有审计流：`scenario.source_uploaded`、`source_extracted`、`draft_patched`、`conflict_detected`、`validated`、`applied`、`extension_uploaded`、`extension_installed`、`extension_bound`、`connection_verified`、`connection_revoked`。记录用户／执行、草稿 seq、前后摘要、来源、授权和作业关联，密钥不入 payload。

复用 `/api/tasks/{builderTaskId}/events` 的持久事件重放和消息 delta；连接建立时返回 snapshot／cursor。`message.delta` 是临时流，断线后以持久消息和状态补齐，不假设每个 token 都可重放。

错误包括 `MODEL_NOT_CONFIGURED`、`MODEL_NOT_VERIFIED`、`SCENARIO_NOT_READY`、`SCENARIO_CONFLICT`、`MANUAL_EDIT_CONFLICT`、`INVALID_SCENARIO`、`UNSUPPORTED_SOURCE`、`EXTENSION_NOT_READY`、`CONNECTION_REVOKED`、`APPLY_AUTHORIZATION_REQUIRED`。错误包含可读原因、字段／作业定位和下一步入口，不把配置故障伪装成普通 Agent 等待。

### 9.3 设置界面

沿用现有 SettingsWorkspace，增加“业务场景”和“扩展与连接”，保留“服务与模型”“Agent”。

- **业务场景**：直接与 AF 对话的入口、逐步引导、可选资料上传与列表、当前理解摘要、待答复问题、生成内容预览、草稿差异和生效状态。无上传时仍可完成整个基础配置流程。
- **Agent**：仅列客户业务角色，职责／适用条件／Prompt／Skill／工具／模型；保存反馈明确影响后续任务。AF 内置场景维护身份不出现在列表中。
- **扩展与连接**：上传、解析用途、安装状态、连接表单、验证、角色绑定、撤销。
- **服务与模型**：真实验证状态和配置错误，建设入口在无可用模型时引导至此。

UI 不展示 YAML 为主操作、不要求用户管理 revision，不提供切换场景或版本入口。场景维护对话中的回复方统一为 AF，不新增面向用户的 Agent 名称或角色选择。手动编辑具有未保存保护和冲突展示；长作业通过 SSE 显示真实阶段。复用现有 Markdown、问题卡、上传和审计组件，抽取共享组件而非复制 App.tsx 聊天实现。

生成内容预览提供按业务定义、角色、Prompt、Skill、工具连接和交付内容展开的视图；支持继续对话调整或直接编辑，并显示待补充项、建议和实际可用状态。用户可选择继续完善、保留草稿或确认应用；预览与应用状态明确区分。首屏不出现强制上传步骤，用户无需填写技术表单或看懂内部格式即可完成初始化。

任务列表只查询 business；维护任务从设置进入。业务任务页名称和角色由自己的快照显示，不按当前场景变更重新命名。

## 10. 迁移与兼容

### 10.1 现有部署迁移

1. 备份 SQLite 和整个数据目录，运行增量迁移并记录完成状态。
2. 若尚无工作空间，按部署实例创建固定身份；若已有，不读取新的 `scenario.dir` 覆盖它。
3. 首次迁移将原目录作为导入源，合并 `app_settings.agents`、disabledRoles 和模型选择。已经保存但未执行的覆盖值也纳入校验，不能无声丢弃。
4. 覆盖值包含无效角色／工具／Skill／模型时，列出迁移冲突，不擅自激活扩权。有效部分可形成待应用草稿；旧业务快照保持可读，未解决冲突不能假称迁移完成。
5. 新角色如果只有设置层记录，导入为真正的角色定义；`main` 保留稳定 ID。生成有效当前配置和来源记录，切换新读写路径。
6. 历史任务保留旧 scenario_id／快照。使用只读 legacy adapter 构造有效定义，不改写历史审计；历史数据缺少真实生效 Prompt 或模型信息时明确标未知，不把未生效设置追写成历史事实。
7. 一个旧数据目录如留有多个场景的历史任务，只把部署当前场景导入为唯一当前配置；其余仅保留任务快照用于历史回溯，不变成可选场景。
8. 完成后，旧键只读归档，所有修改经过统一服务。旧 CLI `--validate` 仍可校验导入包；`--new-scenario` 作为开发工具保留，不成为客户创建多个 Scenario 的入口。

### 10.2 Bootstrap 与旧文档

首次无目录部署不自动套用信贷 demo。开发演示可显式导入样例。客户场景激活前，业务创建受 readiness 约束，设置仍可用。

逐步更新 README、`rust/README.md`、`docs/scenario-onboarding.md`，区分客户交互建设与开发者目录导入。旧技术设计保留为历史，不将其中 Node／容器／模型代理等旧描述当作当前实现。

回退运行二进制前必须验证其 schema 兼容性；对新增动态配置不可直接回到旧目录驱动逻辑。失败迁移可从备份恢复演练，但不得在已有新执行产生后直接用旧备份抹掉审计。

## 11. 实施阶段和依赖

```text
P0 当前配置与任务快照统一
             ↓
P1 空场景启动、模型验证、长期建设入口
             ↓
P2 资料理解、草稿、持续修改与原子应用
             ↓
P3 Skill 上传、加载、人工编辑闭环
             ↓
P4 声明式插件与客户数据只读连接
             ↓
P5 受控代码插件、副作用治理和企业验收
```

### P0：修复配置到真实执行的一致性

- 新增 typed schema、repository、resolver，统一 Agent 设置读写。
- 实现任务有效配置读取，替换委派、Prompt、模型、`@`、检查点、报告对当前场景的依赖。
- 解析工具能力上限，修复空权限回退；内部工具入口服务端校验。
- 为主 Agent 自动生成能力目录；支持新增和停用角色真实生效。
- 迁移已有设置和历史快照，记录无法还原的历史字段。
- 修改文件：`scenario.rs`／新 scenario 模块、`settings.rs`、`real.rs`、`simulation.rs`、`snapshot.rs`、`api.rs`、`auth.rs`、`db.rs`、前端 Agent API／类型。
- **验收**：手改 Prompt 和新增 Agent 后，新真实执行可观察到改变；旧任务恢复仍用旧定义；直接调用未授权内部工具被拒绝。

### P1：支持尚未初始化的客户

- 移除启动强依赖业务场景，创建唯一工作空间和内置 bootstrap 定义。
- 建立 `scenario_builder` 任务类型、空间管理授权、维护会话 API。
- Provider／profile 实际调用验证，改前端 meta 空值与 readiness。
- 拦截未就绪业务创建；设置页新增维护对话入口，普通任务列表隐藏内部维护任务。
- 维护对话统一以 AF 呈现，业务角色投影、Agent 设置、`@` 和委派目标均排除内置身份。
- **验收**：空数据目录、无业务场景也能启动；配置模型后能与 AF 对话；重启继续同一维护会话；用户界面不出现额外的场景维护 Agent。

### P2：交互生成和持续更新

- 实现场景来源上传、抽取、分页、来源定位和持久作业。
- 实现零上传对话引导，以消息和用户确认为来源；上传仅作为可选增量输入。
- 新增构建工具、缺口问答、结构化 patch、三方合并、差异卡、授权绑定与原子应用。
- 实现生成内容分组预览、逐项编辑、暂存及确认绑定；草稿变化不得沿用旧预览授权。
- 支持首次逐步建设和后续补充；任务资料不会自动变全局知识。
- **验收**：零上传和可选上传两条路径均能多轮生成可运行团队；用户可预览、修改、确认后启用；预览不生效且过期确认不能应用新内容；失败和重启不丢进展；人工字段不被重生成覆盖；并发应用只成功一个有效结果。

### P3：Skill 与手动配置闭环

- 实现 Markdown／包导入、摘要、资源解析、角色绑定、AF 显式 Skill 加载和 `skill_read`。
- Agent 表单与建设会话共用配置修改服务；稳定角色 ID 和自动能力目录。
- **验收**：Skill 可绑定主／子 Agent 并在真实任务使用；包内资源可引用；新内容不改变旧任务，脚本不被隐式执行。

### P4：只读插件与内网数据通道

- 实现插件 manifest、schema、注册、HTTP 运行器、连接保存／验证和 grants。
- 新增 plugin_call 桥、调用审计、结果 artifact／evidence、撤销行为。
- 区分已上传、已安装、待连接、可用状态，支持对话指定绑定和设置页配置凭据。
- **验收**：真实测试内网服务查询可用，结果可追溯；未授权操作、错误 schema 和撤销后调用被拒绝；公网抓取限制保持有效。

### P5：完整扩展与治理交付

- 落实独立代码执行器与部署权限边界，支持受控安装、依赖、取消和结果校验。
- 增加有副作用操作的授权、幂等、未知结果核对；真实实现后才启用相应操作类型。
- 补齐通用模拟夹具、双垂类真实验收、导出、备份恢复和部署文档。
- **验收**：用户上传受支持代码插件可安装并绑定执行；依赖失败和取消可恢复；重复请求不重复写入；完整历史依据可导出。

P0—P2 形成可用的持续场景建设产品；P3 完成 Skill 体验；P4—P5 完成数据与可执行插件扩展。每一阶段独立验收，不把占位工具或 UI 保存成功当交付。

## 12. 测试与验收矩阵

| 场景 | 方法 | 必须观察到的结果 |
|---|---|---|
| 空场景启动 | 集成／浏览器 | 可登录设置；无业务场景选择；业务创建被明确阻止 |
| 内置能力呈现 | 浏览器＋API 投影 | 维护对话显示 AF；业务角色列表、设置、`@` 和委派目录无内部维护身份 |
| 零上传初始化 | 浏览器＋真实 Pi | 从模糊描述经分轮引导生成、预览、修改、确认并启用；无上传请求也成功 |
| 不完整草稿预览 | 浏览器＋重启 | 可查看已生成实际内容和待补充项，暂存不生效；重启后可继续 |
| 预览与确认一致性 | API＋并发编辑 | 确认绑定准确 seq／摘要；预览后编辑导致旧确认失效，不应用未展示内容 |
| 对话后补文件 | 浏览器＋来源核对 | 新文件作为增量合并，保留原消息依据与人工确认，不要求重新初始化 |
| 模型配置前上传 | API | 文件可保存，AI 任务不假运行；配置后可继续 |
| 模型假就绪 | 受控失败 provider | `/models` 成功但调用失败时不标已验证；有真实原因 |
| 持续建设 | 浏览器＋重启 | 多轮对话、资料、缺口、草稿和待答卡保留 |
| 同源重传 | API＋摘要 | 可区分版本，幂等重试不重复建立来源／应用 |
| 非本行业资料 | 浏览器 | 可以上传；提示用途／影响，不创建第二个 Scenario |
| 讨论与应用 | 工具／API | 只讨论不生效，明确指令和用户动作可按范围生效 |
| 伪造同意 | 内部工具直接请求 | 模型自报授权无法消费不存在或不匹配的用户授权 |
| 人工 Prompt 冲突 | 三方合并 | 重生成提出冲突，手动内容不被覆盖 |
| 两页并发编辑 | API | 旧 seq 返回 409，当前定义完整且不丢修改 |
| 应用崩溃窗口 | 故障注入 | DB 只指向完整包；提交前旧配置有效；提交后查询可恢复结果 |
| 新任务与应用并发 | 集成 | 新任务完整绑定旧或新修订，无混合引用 |
| 新增专业 Agent | 真实 Pi | 主角色目录发现，实际委派成功，结果验收可追踪 |
| 修改／停用角色 | API＋真实 Pi | 新任务使用新配置；旧任务定义保留，当前撤销策略优先 |
| 角色单独模型 | 两个可辨识 profile | 启动参数和执行记录符合绑定；全局变更不影响旧任务恢复 |
| 工具权限 | 内部 API | 令牌有效但工具未授权／执行已停止／generation 不符仍被拒绝 |
| Skill 加载 | 真实 Pi＋工具记录 | 主／子读取正确摘要和资源；未绑定角色无法读取 |
| 包路径异常 | 导入器边界测试 | 穿越、符号链接逃逸、解压超限拒绝且不污染当前配置 |
| 插件待连接 | 浏览器 | 安装与就绪区分，不展示为已能访问业务系统 |
| 内网数据读取 | 受控真实 HTTP 服务 | 只访问登记范围，输入／输出验证、证据和审计完整 |
| 插件越权／撤销 | API＋运行器 | 未绑定操作、连接权限和撤销后调用拒绝 |
| 外部写入重试 | 幂等测试服务 | 响应丢失／重启不造成重复副作用，未知结果先核对 |
| 历史任务恢复 | 应用更新后重启 | 主／子／返工沿用任务定义，未静默换 Prompt／Skill／模型 |
| 双垂类 | 信贷与投标独立测试数据目录 | 相同 AF 二进制运行两类生成配置，模板和卡片无信贷串场 |
| 导出与恢复 | 备份演练 | 来源、定义、扩展、任务和审计恢复可用，密钥不进入普通导出 |

验证分层：resolver／合并／权限／导入边界采用有意义的 Rust 单元测试；持久化和故障窗口采用集成测试；交互用现有 Playwright 设施；AI 理解、真实 Skill 使用、真实工具接入另做 real 模式验收。模拟或固定假模型只能证明协议与状态，不能证明业务理解效果。

在各实现阶段运行相关检查：`cargo test --manifest-path rust/Cargo.toml`、`pnpm typecheck`、`pnpm build` 和扩展后的 `rust/e2e/run_all.sh`。真实模型验证使用部署测试凭据，审计只记录脱敏元数据。最终验收报告明确区分 simulated、受控连接器和真实模型证据。

## 13. 交付清单与完成定义

- 统一 ScenarioService，角色设置和真实执行不再分叉。
- 无业务场景可启动的 bootstrap 与唯一长期建设会话。
- 来源、草稿、人工修改、差异、应用授权和原子当前指针。
- 无需上传文件的逐步对话引导，以及生成内容可读预览、修改、暂存和确认应用闭环。
- 所有业务执行读取固定任务有效定义，权限撤销实时生效。
- 可上传、绑定、真实加载的 Skill 和受支持插件／连接器。
- 设置页持续交互与手动编辑共用服务，状态可观察、失败可恢复。
- 单一 Scenario 身份约束在数据库、API、工具和 UI 一致实现。
- 现有数据迁移、历史未知项说明、备份恢复、开发与客户操作文档。
- 测试矩阵和真实验收证据完整，不能用生成了 YAML、表单保存成功或模拟报告替代闭环。

只有“用户持续构建的定义真正进入主／子 Agent 执行，且每次变化与业务结果都可追溯”成立，才算完成本方案。


## 14. 首期实施结果对照（2026-11-06）

### 14.1 已落地

| 阶段 | 交付 | 主要位置 |
|---|---|---|
| P0 | 唯一工作空间、不可变修订、任务绑定完整有效定义；设置页 Agent 修改走统一配置服务并原子应用；角色目录自动注入主 Agent；工具按平台注册/角色配置/执行授权/显式禁用解析；内部工具校验执行身份、generation、任务状态与授权；停用角色阻止新委派 | `rust/src/scenario/{schema,service}.rs`、`api.rs`、`real.rs`、`settings.rs`、`db.rs` |
| P1 | 无业务场景可启动；首次启动创建固定身份与长期内部维护任务；业务创建按 readiness 拦截；模型真实调用验证与验证失效；前端 meta 空值分支 | `scenario/service.rs`、`api.rs`、`main.rs`、`apps/workbench/src/settings/*` |
| P2 | 零上传多轮引导；可选场景资料上传/抽取/分页/排除；草稿、结构化 patch、三方人工保护、预览、差异、预览确认绑定、原子应用、并发 409；SSE/消息持久化与重启继续 | `scenario/{builder,sources,service}.rs`、`api.rs`、`ScenarioWorkspace.tsx` |
| P3 | 单个 `SKILL.md` 上传、摘要、安装、角色绑定、真实任务 Prompt 注入、`af.skill_read` 分页读取；包路径/格式不支持时明确拒绝 | `scenario/service.rs`、`real.rs`、`api.rs` |
| P4（只读） | 声明式插件 manifest、安装与就绪状态、连接保存（凭据独立受限文件）、最小连接验证、撤销、草稿绑定、`af.plugin_call` 受控只读调用、输入 schema 校验、调用留痕；撤销对旧任务即时生效 | `scenario/service.rs`、`real.rs`、`api.rs` |

### 14.2 与设计文档的已知差距

1. **P5 未启用**：没有独立代码执行器、依赖安装、写操作授权/幂等/未知结果核对；`runner` 只接受 `http-connector`，代码插件上传会被明确拒绝而不是假装可用。
2. **扩展包格式**：首期只支持单个 `SKILL.md` 与插件 manifest JSON；`.zip`、DOCX/XLSX 等格式返回明确的 unsupported，不静默降级。
3. **插件授权粒度**：`connection_grants` 表已建立，但首期以“草稿已绑定 + 连接已验证 + 未撤销”作为调用条件，尚未提供按角色/操作细分的授权表单。
4. **凭据备份**：普通备份包含数据库、blob、任务目录，不包含 `secrets/`；恢复连接凭据需要单独的安全备份流程。
5. **模拟模式**：自动化测试使用确定性的模拟 builder 驱动同一配置服务，证明协议、状态和权限，不证明模型理解质量；真实模型路径由受控最小调用与 Prompt 注入测试覆盖。
6. **历史任务**：旧任务缺少真实生效 Prompt/模型信息时按只读 legacy adapter 重建，并标记 `warnings`，不追写为历史事实。
7. **后台作业**：受支持格式的场景资料抽取当前在请求内同步完成；`scenario_jobs` 表已建立但尚未接入队列/租约，OCR 等长任务明确标为 unsupported。

### 14.3 验证入口

```bash
cargo test --manifest-path rust/Cargo.toml
pnpm typecheck
pnpm build
./rust/e2e/run_all.sh   # 含新增 scenario workspace E2E
```

详细结果与证据见 [Scenario 工作空间测试报告](./scenario-workspace-test-report.md)。
