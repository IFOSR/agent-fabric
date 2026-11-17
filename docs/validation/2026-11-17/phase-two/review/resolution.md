# 第二阶段复核问题修复记录

日期：2026-11-17。对应 [代码与架构复核](review.md) 的 R1～R8 及复核指出的静态风险。修复后第二阶段重新验收，见 [验收记录](../acceptance.md)。

复核结论是：第二阶段的表结构、工具参数和展示已完成，但契约身份、节点完成、结果与依赖之间的状态约束未闭合。本记录逐项说明修复位置、机制和回归测试。修复没有重建框架，沿用 `task_specs`、`result_reviews` 和自做/委派区分，把原来由执行记录或裸摘要承担的身份改为不可变契约身份。

## 修复总览

核心变化：

1. **契约身份不可变且可判定当前有效**：`task_specs` 新增 `contract_id`，由 task + node + 完整内容摘要确定性派生；摘要覆盖标准、范围、输入（主体/期间/口径/共享数据）、依赖和冻结依据。重规划同样内容得到同一 `contract_id`；内容变化得到新 id。执行和结果绑定 `task_contract_id`，提交与验收都要求它等于当前计划中该节点的契约（历史契约保留用于审计，不能自动满足新计划）。
2. **结果关联节点，而不是执行**：完成判定、依赖查询、需求变更失效统一使用 `execution_results.plan_node_id`。同一主执行可以完成多个自做节点，不再假设节点与执行一一对应。
3. **完成状态由有效结果派生**：`af.plan_update(DONE)` 对自做和委派节点都要求当前契约下的 ACCEPTED/VERIFIED 结果；待验收、未派发、无结果均拒绝。依赖只接受 DONE，不再用 CANCELLED 代替有效依赖成果。
4. **提交/验收校验真实交付**：`met` 必须绑定真实交付——本执行的已确认 finding、本任务存在的 evidence、存在的交付文件，或不少于 8 字且出现在实际结果原文中的 quote；领域标准携带的指标必须有已确认 claim 且满足期间数。验收时按同一规则重新读取数据库核验，提交后才失效的内容不能通过验收。
5. **依赖版本在验收时重查**：接受前逐项核对提交记录的 `dependency_refs`：结果仍存在、属于该节点、版本/摘要一致、状态仍为 ACCEPTED/VERIFIED、且其契约仍是该节点当前契约。上游返工或换版后，下游旧提交不能通过。接受事务内再执行一次契约与依赖检查，并用 `review_state='PENDING'` 条件更新防止并发重复验收。
6. **冻结标准 ID 受保护**：任务标准不得使用当前冻结交付契约中的任何标准 ID；必须通过 `moduleId` 引用并保持原定义。省略 `moduleId` 不能再冒用或改写 `STD-LIQUIDITY` 等现有标准。
7. **需求变更局部失效**：按节点关联把 PENDING/ACCEPTED/VERIFIED 结果统一标为 STALE，并只失效这些结果绑定的 findings；不再按 main 执行整体作废，未受影响的自做模块保持 VERIFIED。
8. **重新提交计划保留未受影响完成**：`af.plan` 对契约内容未变且原节点已完成/运行中的节点，保留状态与执行关联；只有契约变化的节点重置为 PENDING。避免复核指出的“重提交完整 DAG 丢失完成关联”。

## 逐项对应

| 复核项 | 修复机制 | 代码 | 回归测试 |
| --- | --- | --- | --- |
| R1 重规划后旧契约仍可提交/验收 | 执行与结果绑定 `task_contract_id`；提交/验收调用 `require_current_contract` 校验当前计划契约；派发复用时契约不同直接拒绝 | `rust/src/real.rs` `require_current_contract`、`tool_submit_result`、`tool_review_result`、`tool_delegate` | `replan_with_changed_contract_invalidates_submission_and_acceptance`、`a_result_bound_to_an_unknown_standard_version_cannot_be_accepted` |
| R2 未派发/未提交节点可 DONE | 完成前要求 `valid_result_for_node` 返回当前契约下 ACCEPTED/VERIFIED 结果；待验收结果单独提示；依赖只接受 DONE | `tool_plan_update`、`valid_result_for_node`、`dependency_blocker` | `undelegated_or_unreviewed_node_cannot_be_marked_done` |
| R3 自做结果不能作为依赖 | 依赖查询改用 `valid_result_for_node`（按 `plan_node_id` + 当前契约），统一自做/委派 | `dependency_refs_for` | `self_result_is_a_valid_dependency_for_self_and_delegated_downstream` |
| R4 无交付/假证据也能验收 | `met` 要求真实引用或原文；提交校验 evidence 存在、finding 属于本执行且 CONFIRMED、artifact 存在；指标标准要求已确认 claim；验收再核验一次 | `task_contract::validate_responses`、`verify_deliverables`、`verify_response_deliverables`、`tool_review_result` | `missing_deliverable_and_fake_evidence_cannot_be_accepted` |
| R5 上游换版后下游旧提交仍可接受 | 接受前 `verify_dependency_refs` 核对 resultId/节点/版本/摘要/状态/当前契约 | `verify_dependency_refs`、`tool_review_result` | `dependency_version_is_rechecked_at_acceptance` |
| R6 输入变化不改变契约摘要 | 摘要纳入完整 `inputs` 与 `basis`（去除仅作说明的 requirementVersion/decisionReason）；新增确定性 `contract_id` | `task_contract::standard_digest`、`contract_id` | `inputs_and_basis_are_part_of_contract_identity` |
| R7 省略 moduleId 可重定义冻结标准 | 冻结标准目录检查：任何冻结 ID 必须有对应 moduleId 绑定，否则拒绝 | `task_contract::build_spec` | `frozen_standard_cannot_be_redefined_without_module_id` |
| R8 需求变化后自做旧结果仍 VERIFIED | 按节点失效 PENDING/ACCEPTED/VERIFIED 结果及绑定 findings；只处理受影响节点 | `apply_requirement_plan` | `affected_self_results_become_stale_without_touching_unaffected_ones` |
| 静态风险：重提交完整 DAG 丢完成关联 | `af.plan` 按契约 id 判断是否保留原状态/执行关联 | `tool_plan`、`replan_keeps_completed_nodes_whose_contract_did_not_change` | 同名测试 |

## 语义说明

- **历史与当前**：旧契约、旧结果、旧审核记录全部保留。历史摘要“存在”不等于“当前有效”；有效性由当前计划节点的 `contract_id` 决定。
- **需求版本与契约身份**：任务级 `requirementVersion` 变化本身不改变未受影响节点的契约内容，这是保留未受影响完成结果所必需的。受影响节点会被重新规划为新契约或作废旧契约。范围、标准、输入、依赖、冻结依据变化都会改变契约。
- **自做与委派一致**：完成、依赖、失效、交付校验使用同一套函数；区别只在结果来源（VERIFIED + self_verify / ACCEPTED + accept）。
- **简单任务**：无标准的自做交付仍可轻量记录；一旦声明标准，`met` 同样必须绑定真实交付，不因“简单”降低引用真实性要求。
- **测试数据说明**：回归中的“已确认 finding”直接写入隔离数据库，以单独验证标准覆盖与引用门禁；生产路径仍必须经过 `af_finding_commit` / `af_calculate` 的公式、证据与单位校验，本修复没有放宽该入口。

## 回归证据

- 复核脚本（8 个反例，按应有行为断言）修复后全部通过：[probe-results-fixed.txt](probe-results-fixed.txt)
- 原有与新增常规测试：[rust-tests.txt](../rust-tests.txt)
- 反例源码保留：[probes.rs](probes.rs)；复现入口：[reproduce.py](reproduce.py)
- 浏览器验收：[acceptance.json](../browser/acceptance.json)

修复没有改变第三阶段范围：已接受内容的写保护、多形式终态、报告只组装定稿模块仍未实现。
