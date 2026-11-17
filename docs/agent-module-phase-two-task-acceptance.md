# v4 第二阶段：任务标准、逐项提交与验收

日期：2026-11-17。对应 [v4 方案第10节第二阶段](agent-module-delivery-and-acceptance-plan-v4.md)，落实第4～6节。

本阶段打通“规划 → 按需自做或委派 → 完整提交 → 逐项审核 → 定向退回”的主链路。交付范围是任务契约、标准版本绑定、统一提交/验收记录和工作台展示；报告组装、非文档交付和跨领域实验验收仍属第三、四阶段。

## 1. 一句话结论

- 委派节点在规划时冻结“负责人、范围、依据、输入、依赖、完成标准”，派发必须命中该版本；没有标准不能正式派发。
- 提交必须逐项回应必需标准；未满足的必需项不能作为待验收交付。
- 验收必须按同一标准版本逐项记录结论；退回必须指出标准、位置、问题和预期修改。
- 主 Agent 自做同样记录范围、依据与标准并核验，记录明确标注“自做核验”，不伪称独立审核。

## 2. 任务契约（plan 时冻结）

新表 `task_specs`，按 `task_id + plan_version + node_id` 唯一。每条记录保存：

| 字段 | 回答的问题 |
| --- | --- |
| `assignee` / `mode` | 谁负责；主 Agent 自做（self）还是委派（delegate） |
| `scope` | 做什么：范围与交付内容 |
| `basis` | 依据什么：需求版本、冻结 revision、模块知识/规则引用、依赖节点 |
| `inputs` | 用什么输入：材料范围、主体/期间/口径、共享数据 |
| `expected_output` | 结果形式与交付位置（仅文档任务要求章节） |
| `standards` | 可验收条件：`id / requirement / detail / required / source`；领域标准另带 `metrics / minPeriods / knowledgeRefs` |
| `standard_digest` | 契约内容的规范摘要（标准、范围、输入、依赖、冻结依据） |
| `contract_id` | 由 task + node + 摘要确定性派生的不可变契约身份 |
| `domain_revision_id` | 该标准所属的冻结领域版本 |

规则（`rust/src/task_contract.rs`，领域无关）：

- `assignee=main` 默认 `self`，其他角色默认 `delegate`；`self` 只能由 main 承担。
- 声明 `moduleId` 时，模块必须存在于当前任务冻结构建的 `retainedModules`；自动绑定该模块 `standardRefs` 对应的 `Obligation`，并校验 `roles` 是否允许该负责人。被排除模块、未知标准、越权角色都会被拒绝。
- 任务可以补充本次用户要求的额外标准，但不能用相同 `id` 改写模块冻结标准的文字、详情或必需性。**冻结契约中已有的标准 ID 只能通过 `moduleId` 引用**；省略 `moduleId` 直接使用同名 ID 会被拒绝。
- 契约摘要覆盖完整输入（主体、期间、口径、共享数据）、依赖和冻结依据；输入变化会产生新的 `contract_id`。任务级 `requirementVersion` 与仅作说明的 `decisionReason` 不进入内容摘要，避免无关变化使未受影响成果失效。
- 重规划相同内容得到同一 `contract_id`；内容变化得到新 id。旧契约保留历史，但不再“当前有效”。
- **工作契约与派发实例分开**：`contract_id` 只说明节点要做什么；`plan_nodes.execution_id`、执行状态和 token 决定当前谁还能提交。被退回或改派后，旧执行仍在产物历史中，但不能再写、其 token 也不能续用。
- 委派节点必须至少有一条必需标准；同一个业务要求只保留一份权威定义：模块标准来自构建契约，任务标准只做补充。

计划本身也做了结构校验：节点 ID 唯一、依赖存在、不能自依赖、不能有环。

重新提交完整 DAG 时，契约内容未变且原节点已完成/运行中的节点保留状态和执行关联；只有契约变化的节点回到 PENDING。保留后会再做一次递归有效性检查：如果某个已完成节点记录的上游依赖结果已不再适用，该节点也回到 PENDING，不能继续支撑下游。

## 3. 派发：标准版本随任务下发

`af_delegate` 现在要求：

1. 当前计划版本中存在该节点的契约，`mode=delegate`，`assignee` 与委派角色一致。
2. 契约的需求版本等于任务当前 `requirementVersion`；需求已变更但未重新规划时拒绝派发。
3. 依赖节点已完成（且完成由当前契约下的有效结果支持）。
4. 子执行记录 `task_spec_digest`、`task_contract_id` 与 `delivery_mode='DELEGATED'`。
5. 若同节点同角色已有运行/待验收执行，只有契约身份相同才复用；旧契约执行不会被新标准接管。
6. 改派或退回后，节点只认新的 `execution_id`；旧执行的提交、重新提交和验收都会被拒绝。

子执行启动提示直接使用 `delegation_brief` 渲染的同一份标准（编号、必需性、要求、依赖、标准版本），并说明提交时必须逐项回应。`acceptance`/`expectedOutput` 等旧参数仅为兼容，不再作为验收依据。

## 4. 提交：必要检查前移

`af_submit_result` 新增 `standardResponses`：

| 状态 | 约束 |
| --- | --- |
| `met` | 必须绑定真实交付：本执行已确认的 `findingRefs`、本任务存在的 `evidenceRefs`、存在的 `artifactRefs`，或不少于 8 字且出现在实际结果原文中的 `quote`；位置用于定位 |
| `not_met` | 必需项不得以此状态提交为待验收交付；可选标准必须说明原因 |
| `not_applicable` | 必须说明不适用依据 |

服务端校验：

- 每条必需标准都必须有回应；不能遗漏、重复或引用未下发的标准。
- 提交时确认执行绑定的 `task_contract_id` 仍是该节点当前契约；重规划替换契约后，旧执行既不能提交也不能验收。
- 引用的 finding 必须属于本执行且状态为 CONFIRMED；证据、交付文件必须存在于本任务。领域标准携带的指标（如 `financials.metrics.current_ratio.latest`）必须由已确认 claim 覆盖，并满足 `minPeriods`。
- 指标 claim 还必须符合契约声明的主体、期间和口径（`inputs.entity/period/scope`，支持数组及中英文键）；范围不符的 claim 不参与覆盖。
- 顶层与各 `standardResponses[].findingRefs` 统一收集并写入 `execution_results.finding_refs`，作为该结果的引用图。
- 依赖节点必须先有当前契约下的 ACCEPTED/VERIFIED 结果；提交把 `nodeId/resultId/version/standardDigest/contractId/reviewState` 写入 `dependency_refs`。
- 原有 finding/claim/证据/公式校验保持不变，仍然在持久化任何结论前执行。

提交返回标准版本、逐项回应和依赖版本，并通知主 Agent 按同版本审核。

## 5. 验收与退回

`af_review_result` 新增 `standardReviews` 与 `reworkItems`：

- **accept**：必须覆盖全部必需标准，逐条 `verdict=pass` 并给出判断依据；提交中必需标准不能是缺失或未满足状态；存在更新版本的结果时拒绝接受旧版本。
- **accept 前重新核验**：结果当前契约仍有效；执行仍是节点当前派发实例且未释放；`dependency_refs` 覆盖当前依赖并逐项确认结果存在、版本/摘要一致、状态未失效、是依赖节点当前适用结果；提交中的真实交付引用仍有效（finding 未失效、证据/文件仍存在、指标 claim 仍在）。
- **结果版本适用性**：同一节点新提交或新自做交付会把旧的 PENDING/ACCEPTED/VERIFIED 结果标为 `SUPERSEDED`；历史与审核记录保留，但旧版本不能再支撑下游或通过验收。
- **验收读取引用图**：指标与原文核验从结果自身 `finding_refs` 读取，不再只按 `findings.result_id` 反查；因此复用未变化事实的新版本可以正常验收。
- **rework**：必须给出逐项退回要求，每项包含 `standardId/location/issue/expectedChange`（可带 `keep` 说明需保留内容）；至少一项，引用未下发标准会被拒绝。
- 自做结果（`delivery_mode=SELF`）不能走委派验收工具。

每次决策写入 `result_reviews`（`decision / standard_digest / standard_reviews / rework_items / feedback`），并回填 `execution_results.review_record_id`；审计事件同时记录 `standardDigest` 与逐项内容。退回后节点恢复 PENDING，返工通知包含逐项要求；重新委派时仍使用当前计划的标准版本。

## 6. 主 Agent 自做：核验而非“独立审核”

新工具 `af.deliver_self`：

- 仅 main 可调用；可绑定当前计划中 `mode=self` 的节点，也可省略 `nodeId` 表示简单任务（轻量记录，不建立报告）。
- 有标准时逐项回应并按与委派相同的真实交付规则校验；无标准的自做节点只记录范围与结果。依赖必须先完成，且由当前契约下的有效结果支持。
- 写入 `execution_results`：`delivery_mode='SELF'`、`review_state='VERIFIED'`，并写入 `result_reviews`（`decision='self_verify'`）与必需标准通过记录；同一节点再次交付会把旧版本标为 `SUPERSEDED`。
- 绑定节点时把节点标记 DONE。`af_plan_update` 不能在没有自做核验记录时把 main 节点标为 DONE。
- 自做与委派共用标准、检查和冻结机制；区别只在来源记录，绝不把自做描述为“另一名 Agent 已验收”。

## 7. 需求变化与标准版本

`af.apply_requirement` / 任务返工沿用原有下游闭包重置，并新增：

- 未受影响节点：把契约复制到新计划版本，更新 `requirementVersion`；内容摘要与 `contract_id` 不变，完成结果继续有效。
- 受影响节点：不复制契约，旧标准随之作废；按 `plan_node_id` 把该节点的 PENDING/ACCEPTED/VERIFIED 结果统一标为 STALE。失效 findings 时同时处理 `result_id` 绑定的结论与结果 `finding_refs` 引用图；被其他有效结果复用的结论不误伤。必须由主 Agent 用 `af_plan` 重新声明后才能派发。
- 不指定 `affectedNodes` 表示全任务变更，包含主 Agent 自做节点；局部返工必须显式列出节点或角色。
- 不使用 main 执行整体作废：同一主 Agent 完成的其他未受影响自做模块保持 VERIFIED。
- 旧结果、旧审核记录保留；旧结果不会因为新计划而变成满足新标准。

## 8. 展示

工作台从同一份快照读取契约与记录，不另建进度定义：

- 执行图节点显示 `主 Agent 自做 · N 项必需标准` 或 `委派 · N 项必需标准`。
- 节点详情展示范围、依据、输入、依赖、预期输出、逐项标准及标准版本摘要。
- 结果区展示提交自查（逐项回应与位置/证据）、逐项验收结论，或退回要求（标准、位置、问题、预期修改、需保留内容）。
- 自做结果显示“已核验（自做）”和“自做核验记录”。
- 已退回节点保留最后一次执行与结果，避免历史被隐藏。

## 9. 兼容与边界

- 没有任务契约的历史任务继续使用原提交/验收路径；新契约不存在时不做逐项校验，也不宣称获得新保障。
- `af_plan_update(DONE)` 对自做与委派节点都要求当前契约下的有效结果；CANCELLED 不再被视为满足依赖。
- 服务端做确定性检查（标准覆盖、真实引用、指标范围与覆盖、依赖版本与递归适用性、当前执行实例、契约当前有效性、状态一致性）。解释是否有依据、结论是否成立仍由主 Agent 按标准判断并记录依据。
- 并发原子性：验收在写事务内重查契约与依赖，并以 `review_state='PENDING'` 条件更新；未做并发压测，不声称已验证所有并发路径。
- 本轮未实现：定稿后不可原地改写、按目标选择非文档交付、报告只组装已定稿模块、运行恢复后的逐模块检查点。这些属于第三阶段。
- 信用实验包未改动规则、阈值、排除范围和历史报告；实验排除项仍由第一阶段构建契约控制。
- `SECTION_WITHOUT_BINDING` 提示保持不变，自动报告组装仍不在本阶段验收范围。

## 10. 代码落点

| 位置 | 责任 |
| --- | --- |
| `rust/src/task_contract.rs` | 任务契约、内容摘要与 `contract_id`、冻结标准保护、提交回应、真实交付与审核校验（无领域分支） |
| `rust/src/real.rs` | `af.plan`、`af.plan_update`、`af.delegate`、`af.submit_result`、`af.review_result`、`af.deliver_self`、需求变更复制规则 |
| `rust/src/db.rs` | `task_specs`、`result_reviews`、执行/结果版本列及迁移 |
| `rust/src/snapshot.rs` | 计划节点契约、结果回应/依赖/审核记录快照 |
| `rust/src/scenario/schema.rs`、`service.rs` | main 默认与必需工具包含 `af.deliver_self` |
| `rust/pi-extension/af-extension.ts`（`.cjs`） | 工具参数与使用约束说明 |
| `apps/workbench/src/components.tsx`、`types.ts`、`styles.css` | 契约、逐项回应、验收与退回展示 |
| `scenarios/*/scenario.yaml` | main 工具显式授予 `af.deliver_self` |

验收证据见 [第二阶段验收记录](validation/2026-11-17/phase-two/acceptance.md)；独立复核问题与修复对应见 [复核修复记录](validation/2026-11-17/phase-two/review/resolution.md)。

第二阶段增量补充见 [自做与委派选择依据](agent-module-execution-choice-supplement.md)：统一分工原则、记录 `decisionReason`、校验可选独立复核约束。该补充不改变四阶段实施顺序，原验收记录不自动证明新增能力已通过。
