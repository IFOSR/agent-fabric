# v4 第二阶段实施与验收记录

日期：2026-11-17。结论：**第二阶段在限定范围内验收通过**——任务契约、契约当前有效性、委派绑定、逐项提交、逐项验收、定向退回与自做核验已形成闭环；报告组装、非文档交付和跨领域实验验收未在本阶段验收。

对应 [实施方案](../../../agent-module-delivery-and-acceptance-plan-v4.md) 第10节第二阶段（第4～6节）；实现说明见 [任务标准与验收机制](../../../agent-module-phase-two-task-acceptance.md)。

本记录已按两轮独立复核修复 R1～R8、F1～F7 及静态风险后重新生成；复核报告与逐项修复见 [第一轮复核](review/review.md) / [修复](review/resolution.md)、[第二轮复核](review-followup/review.md) / [修复](review-followup/resolution.md)。

## 交付与判定

| 第二阶段完成标准 | 实施结果 | 验收证据 |
| --- | --- | --- |
| 主智能体按需自做或委派，记录负责人、范围、依据和完成标准 | `af.plan` 为每个节点冻结 `task_specs`（负责人、self/delegate、范围、依据、输入、依赖、预期输出、标准、内容摘要、`contract_id`、领域版本）；`af.deliver_self` 记录自做范围与核验 | 契约字段；`task_contract` 单测；浏览器“主 Agent 自做并核验” |
| 委派必须绑定标准版本；缺少标准不能正式派发 | 派发读取当前计划契约，校验 mode/负责人/需求版本/必需标准/依赖；执行记录 `task_spec_digest + task_contract_id`；旧契约执行不被新标准复用 | `delegation_requires_the_planned_contract_and_owner`、`plan_binds_frozen_module_standards_without_rewriting_them` |
| 契约身份稳定且区分历史/当前有效 | `contract_id` 由 task+node+完整内容摘要派生；摘要覆盖输入（主体/期间/口径）与依据；提交与验收均要求等于当前节点契约 | `inputs_and_basis_are_part_of_contract_identity`、`replan_with_changed_contract_invalidates_submission_and_acceptance`、`a_result_bound_to_an_unknown_standard_version_cannot_be_accepted` |
| 提交完整结果并逐项回应标准，必要检查前移 | `standardResponses` 覆盖全部必需项；`met` 必须绑定真实 finding/证据/交付文件/真实原文；领域指标需已确认 claim；依赖版本在提交时校验并记录 | `submission_must_answer_every_required_standard_of_the_bound_version`、`missing_deliverable_and_fake_evidence_cannot_be_accepted` |
| 主智能体按同一版本标准逐项审核；必需项未通过不能接受 | `standardReviews` 覆盖全部必需标准且 pass 才可接受；接受前重查契约、依赖版本与真实交付；拒绝旧版本、失效依赖和 fail 混入 | `acceptance_is_itemized_and_rework_states_the_standard_location_and_change`、`dependency_version_is_rechecked_at_acceptance` |
| 退回指出具体标准、位置和修改要求；自做核验与委派验收分别记录 | `reworkItems` 必填 `standardId/location/issue/expectedChange`，可带 keep；节点恢复 PENDING；自做写 `SELF/VERIFIED + self_verify`，委派写 `DELEGATED/ACCEPTED/REWORK + accept/rework` | 同一测试的退回与重新提交；`self_delivery_is_recorded_as_verification_not_independent_review`；`result_reviews` 表 |
| 完成状态由有效结果派生，依赖可跨自做/委派 | `plan_update(DONE)` 要求当前契约下 ACCEPTED/VERIFIED 结果；依赖按结果 `plan_node_id` 查询；CANCELLED 不再满足依赖 | `undelegated_or_unreviewed_node_cannot_be_marked_done`、`self_result_is_a_valid_dependency_for_self_and_delegated_downstream` |
| 需求变化局部失效，未受影响成果保留 | 受影响节点的 PENDING/ACCEPTED/VERIFIED 结果统一 STALE，只失效绑定 findings；未受影响自做模块保持 VERIFIED；重提交完整 DAG 保留未变契约的完成关联 | `affected_self_results_become_stale_without_touching_unaffected_ones`、`requirement_change_rebases_unaffected_contracts_and_drops_affected_ones`、`replan_keeps_completed_nodes_whose_contract_did_not_change` |

模块标准没有改写：`credit-build-validation` 的 `liquidity` 节点自动绑定构建契约中的 `STD-LIQUIDITY`；计划中同 id 改写会被拒绝，省略 `moduleId` 冒用同一 ID 也会被拒绝；被排除的 `score` 模块不能声明、`risk-analyst` 不能承担该模块。信用实验包、公式、阈值、排除问题和历史报告未修改。

## 复核问题修复

独立复核提出 8 个可复现问题和 1 个静态风险，修复后反例脚本全部通过（见 [probe-results-fixed.txt](review/probe-results-fixed.txt)）：

| 项 | 问题 | 修复 | 回归测试 |
| --- | --- | --- | --- |
| R1 | 重规划后旧契约仍可提交/验收 | 执行与结果绑定 `contract_id`，提交/验收要求当前契约 | `replan_with_changed_contract_invalidates_submission_and_acceptance` |
| R2 | 未派发/未提交节点可直接 DONE | DONE 必须有当前契约下的有效结果；待验收单独拒绝 | `undelegated_or_unreviewed_node_cannot_be_marked_done` |
| R3 | 自做结果不能作为依赖 | 依赖按结果节点关联查询，统一自做/委派 | `self_result_is_a_valid_dependency_for_self_and_delegated_downstream` |
| R4 | 无交付、假证据也能验收 | 真实引用与指标覆盖校验，提交和验收各执行一次 | `missing_deliverable_and_fake_evidence_cannot_be_accepted` |
| R5 | 上游换版后下游旧提交仍可接受 | 接受前重查依赖结果版本/摘要/状态/当前契约 | `dependency_version_is_rechecked_at_acceptance` |
| R6 | 输入变化不改变契约摘要 | 摘要纳入完整 inputs 与 basis；新增 `contract_id` | `inputs_and_basis_are_part_of_contract_identity` |
| R7 | 省略 moduleId 可重定义冻结标准 | 冻结标准 ID 只能通过 moduleId 引用 | `frozen_standard_cannot_be_redefined_without_module_id` |
| R8 | 需求变化后自做旧结果仍 VERIFIED | 按节点失效 PENDING/ACCEPTED/VERIFIED；不误伤未受影响自做结果 | `affected_self_results_become_stale_without_touching_unaffected_ones` |
| 静态风险 | 重提交完整 DAG 丢失完成关联 | 契约未变节点保留状态与执行关联，保留后复验依赖 | `replan_keeps_completed_nodes_whose_contract_did_not_change` |

第二轮复核确认上述修复通过，但提出执行实例、结果适用性和引用关系的遗漏。修复后 7 个新反例全部通过（见 [probe-results-fixed.txt](review-followup/probe-results-fixed.txt)）：

| 项 | 问题 | 修复 | 回归测试 |
| --- | --- | --- | --- |
| F1 | 被替换的旧执行仍可提交并验收 | 提交/验收要求执行是节点当前派发实例；失效 token 被吊销 | `replaced_execution_cannot_submit_or_be_accepted` |
| F2 | 重规划保留已失效的传递完成 | 有效结果递归校验依赖；保留后复验，失效节点回 PENDING | `replan_invalidates_transitive_completed_dependency`、`shared_dependency_diamond_stays_valid` |
| F3 | 自做修订后旧结果仍支撑下游 | 新版本把旧 PENDING/ACCEPTED/VERIFIED 标为 SUPERSEDED；依赖要求当前适用结果 | `self_revision_invalidates_older_pending_downstream` |
| F4 | 指标未匹配主体/期间/口径 | 按契约 inputs 过滤 claim，范围不符不计数 | `metric_claim_must_match_contract_input_scope` |
| F5 | 逐项回应 finding 不参与失效 | 结果持久化 `finding_refs` 引用图，按图失效且不误伤复用 | `per_standard_findings_participate_in_invalidation` |
| F6 | 重提复用 finding 时验收误报缺指标 | 验收读取结果 `finding_refs`，不依赖单一 result_id | `resubmission_can_reuse_unchanged_confirmed_findings` |
| F7 | 全局需求变更漏掉自做节点 | 缺省 affectedNodes 纳入全部业务节点 | `scope_wide_requirement_change_includes_self_work` |

## 自动检查

| 检查 | 结果 |
| --- | --- |
| `cargo test --manifest-path rust/Cargo.toml --bin af-server --no-fail-fast` | **256 passed / 0 failed / 7 ignored**；忽略项为原有联网类测试与本阶段浏览器 fixture |
| 第一轮复核反例 `python3 docs/validation/2026-11-17/phase-two/review/reproduce.py` | 8 passed / 0 failed |
| 第二轮复核反例 `python3 docs/validation/2026-11-17/phase-two/review-followup/reproduce.py` | 7 passed / 0 failed |
| `af-server --domain-lint=credit-build-validation` | 通过，0 errors / 1 warning（`SECTION_WITHOUT_BINDING`，与第一阶段相同，未静默修改） |
| `pnpm --filter @af/workbench exec tsc --noEmit` | 通过，无诊断 |
| `pnpm --filter @af/workbench build` | 通过 |
| `git diff --check` | 通过 |

本阶段新增 27 项常规测试（2 项契约单测 + 25 项阶段二工具/状态测试，其中 17 项来自两轮复核反例与静态风险），另有 1 项浏览器 fixture（默认忽略）。

覆盖内容：

- 标准回应覆盖、真实引用、指标期间覆盖、not_met/not_applicable 语义。
- 冻结构建标准绑定、排除模块/越权角色/改写标准/无标准委派拒绝、省略 moduleId 冒用拒绝。
- 契约内容摘要与 `contract_id`：输入变化、重规划替换、历史契约失效。
- 派发/提交/验收的当前契约一致性，旧执行不可提交、旧结果不可验收。
- 完成状态门禁：未派发、待验收、无有效结果不能 DONE；依赖只接受 DONE。
- 自做→自做、自做→委派依赖；依赖结果版本在验收时重查。
- 退回逐项要求、重新提交后按同版本验收。
- 需求变更局部失效与未受影响成果保留；完整 DAG 重提交保留完成关联并复验依赖。
- 被替换执行不能写入、失效 token 被吊销；结果版本 SUPERSEDED 与递归依赖适用性。
- 指标主体/期间/口径匹配；结果 finding 引用图持久化、复用与失效；全局变更覆盖自做节点。

全量回归没有降低任何既有门禁：原有 finding/claim/公式/报告检查保持不变；仅对“无任务契约的历史任务”保留兼容路径，并明确该路径不享有新保障。

Rust 仍有仓库现存的 unused/dead-code 警告，不影响本轮通过；没有进行无关清理。

## 浏览器验收

使用 Rust fixture 写入独立数据目录 `/tmp/af-phase2-ui`，启动 `127.0.0.1:18921` 服务，通过本地账户登录、真实 HTTP 与页面操作验收；没有拦截接口或直接注入前端状态。fixture 通过真实工具路径生成“受理/退回/自做核验”数据，其中已确认 finding 为隔离测试夹具，用于验证标准覆盖与引用门禁。

脚本：[phase_two_acceptance_browser_check.mjs](../../../../rust/e2e/phase_two_acceptance_browser_check.mjs)。fixture：`real::phase_two_tests::phase_two_ui_fixture`（`AF_PHASE2_DATA` 指定目录，不进入常规回归）。

验收内容：

1. 执行图三个节点分别显示“委派 · 1 项必需标准”和“主 Agent 自做 · 1 项必需标准”。
2. 已验收节点展示委派/自做方式、标准版本、范围/依据/输入/依赖、逐项回应、逐项验收结论与 pass 依据。
3. 退回节点展示退回要求：标准 `STD-LIQUIDITY`、位置“§1 计算表 · 流动负债合计”、问题依据、预期修改与需保留内容；已退回节点仍保留最后一次执行与结果。
4. 自做节点展示“主 Agent 自做并核验”“自做核验记录”，不显示为独立验收。
5. “依据与交付”展示“已核验（自做）”与委派验收结果，来自同一快照。
6. 390px 窄屏无页面横向溢出；无 JavaScript `pageerror`。
7. API 返回的三条结果各自保留提交时的 `standardDigest`，退回项与自做核验记录与页面一致。

截图与结果：

- [已验收节点](browser/accepted-node.png)
- [退回节点](browser/rework-node.png)
- [自做核验节点](browser/self-verified-node.png)
- [窄屏执行图](browser/mobile-run.png)
- [浏览器断言结果](browser/acceptance.json)

## 复现

```sh
cargo test --manifest-path rust/Cargo.toml --bin af-server --no-fail-fast
python3 docs/validation/2026-11-17/phase-two/review/reproduce.py
python3 docs/validation/2026-11-17/phase-two/review-followup/reproduce.py
cargo run --manifest-path rust/Cargo.toml --bin af-server -- --domain-lint=credit-build-validation
pnpm --filter @af/workbench exec tsc --noEmit
pnpm --filter @af/workbench build
```

`reproduce.py` 会临时挂载复核反例到测试模块并在退出时移除；不修改生产服务或日常数据库。

浏览器复现：

```sh
AF_PHASE2_DATA=/tmp/af-phase2-ui cargo test --manifest-path rust/Cargo.toml --bin af-server phase_two_ui_fixture -- --ignored --nocapture
rust/target/debug/af-server --config /tmp/af-phase2-ui/af.yaml --port 18921
AF_PLAYWRIGHT_MODULE=<playwright-core> AF_CHROME=<chrome> AF_BASE_URL=http://127.0.0.1:18921 \
  node rust/e2e/phase_two_acceptance_browser_check.mjs
```

fixture 使用固定测试账户（`phase2` / 仅用于隔离数据目录），不能指向正式工作区。验收服务完成后停止。

机器证据：

- [完整测试输出](rust-tests.txt)
- [第一轮复核反例修复后输出](review/probe-results-fixed.txt)
- [第二轮复核反例修复后输出](review-followup/probe-results-fixed.txt) / [原始反例复跑](review-followup/original-probe-results-fixed.txt)
- [领域包校验](domain-lint.txt)
- [类型检查](typecheck.txt) / [工作台构建](workbench-build.txt)
- [fixture 服务日志](server.log)

## 验收边界

- 没有调用真实模型从零完成任务；fixture 用服务端工具按真实校验路径生成数据，浏览器只读取展示。模型是否遵守提示不在本阶段自动证明，服务端门禁已强制。
- 未实现第三阶段能力：已接受内容的写保护、按需求直接回答/结构化结果/操作回执、报告只组装已定稿模块、跨模块冲突定位与恢复检查点。本轮没有把这些写成已完成。
- 未改变信用实验包范围；没有补齐评分、准入和额度规则。
- 自做核验是同一负责人按标准检查，不是独立审核；领域要求独立复核时仍须按该要求安排。
- 历史任务（无 `task_specs`）继续走兼容路径，不会被追认为已满足本阶段标准。
