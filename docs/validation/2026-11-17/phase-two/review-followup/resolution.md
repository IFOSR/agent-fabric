# 第二阶段再次复核问题修复记录（F1～F7）

日期：2026-11-17。对应 [再次复核报告](review.md) 的 F1～F7。修复后第二阶段重新验收，见 [验收记录](../acceptance.md)。

本轮复核确认原始 R1～R8 已修复，但指出三个仍未闭合的概念：**工作契约**、**当前执行与当前适用结果**、**结果引用关系**。修复沿用原有表结构，补齐执行实例有效性、依赖/结果适用性、引用关联与输入范围校验。

## 修复总览

| 项 | 问题 | 修复机制 | 回归测试 |
| --- | --- | --- | --- |
| F1 | 被替换的旧执行仍可提交并被接受 | 新增 `require_current_execution`：提交与验收要求执行仍是节点当前 `plan_nodes.execution_id`，且执行状态仍可写；`authenticate` 对 REWORK/ACCEPTED/FAILED/RELEASED 执行直接吊销 token | `replaced_execution_cannot_submit_or_be_accepted` |
| F2 | 重规划保留已失效的下游完成 | 有效结果改为递归判定：结果自身契约当前有效，且每条 `dependency_refs` 仍指向依赖节点的当前适用结果；`af.plan` 保留完成后统一复验，失效节点回到 PENDING | `replan_invalidates_transitive_completed_dependency`、`shared_dependency_diamond_stays_valid` |
| F3 | 自做修订后旧版本仍可支撑下游 | 同一节点新的提交/自做交付把旧的 PENDING/ACCEPTED/VERIFIED 结果标为 `SUPERSEDED`；依赖校验要求引用的是依赖节点当前适用结果，而不只是历史状态仍为 VERIFIED | `self_revision_invalidates_older_pending_downstream` |
| F4 | 已确认指标可能属于错误主体/期间 | 指标覆盖按契约 `inputs` 中的主体/期间/口径过滤 claim（支持数组与中英文键）；范围不符的 claim 不计数 | `metric_claim_must_match_contract_input_scope` |
| F5 | 仅逐项回应中的 finding 不参与失效 | 结果新增 `finding_refs`，把顶层与各标准回应中的 finding 引用统一持久化；失效按完整引用图处理，并保留被其他有效结果复用的结论 | `per_standard_findings_participate_in_invalidation` |
| F6 | 合法重提复用旧 finding 时验收误报缺指标 | 验收读取结果自身 `finding_refs` 中的已确认结论，不再只按 `findings.result_id` 反查；`result_id` 仅作为历史首次绑定 | `resubmission_can_reuse_unchanged_confirmed_findings` |
| F7 | 全局需求变更默认漏掉自做节点 | `affectedNodes` 缺省改为全部业务节点（含主 Agent 自做），再做下游闭包 | `scope_wide_requirement_change_includes_self_work` |

## 关键语义

- **契约相同 ≠ 执行仍有效**：`contract_id` 表示工作要求；`plan_nodes.execution_id`、执行状态与 token 决定谁还能写。
- **结果当前适用性**：节点采用的结果版本由 `ACCEPTED/VERIFIED` 中契约匹配、依赖递归有效且未被 `SUPERSEDED` 的最新记录决定。历史记录、审核记录保留。
- **引用关系显式化**：`execution_results.finding_refs` 保存结果实际引用的 finding ID（顶层与逐项回应合并），验收与失效都以它为准；`findings.result_id` 不再承担一对一归属。
- **失效不误伤复用**：标记 finding STALE 前检查是否还有 PENDING/ACCEPTED/VERIFIED 结果引用同一结论；共享事实因其他有效结果仍然有效时保留。
- **输入范围**：只对契约中明确声明的维度做确定性校验；未声明的主体/期间/口径不推断，业务语义仍由主 Agent 判断。
- **全局变更**：不指定 `affectedNodes` 即全任务变更；需要局部返工时必须显式列出节点或角色。

## 回归证据

- 再次复核 7 个反例修复后全部通过：[probe-results-fixed.txt](probe-results-fixed.txt)
- 原始复核 8 个反例仍通过：[original-probe-results-fixed.txt](original-probe-results-fixed.txt)
- 常规测试：[rust-tests.txt](../rust-tests.txt)
- 本轮新增 8 项常规测试（F1～F7 各一项，另加依赖菱形复用），已并入 `phase_two_tests`。

修复仍限定在第二阶段；未实现第三阶段的已接受内容写保护、多形式交付和报告定稿组装。再次复核提到的并发原子性：验收事务内已重查契约与依赖，并以 `review_state='PENDING'` 条件更新；未做并发压测，不声称已证明所有并发路径。
