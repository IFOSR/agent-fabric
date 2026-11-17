# 第四阶段案例与反例矩阵

每个必需项至少对应一个真实浏览器案例或一个可重复执行的回归测试。真实案例的完整证据见 `cases/`；测试输出见 `rust-tests.txt`、`edge/targeted-tests.txt` 和第三阶段复核目录。

## 1. 真实案例范围

| 编号 | 领域 | 交付形式 | 任务 ID | 结果 | 主要证据 |
|---|---|---|---|---|---|
| C1 | 信贷限定（liquidity） | 问答（修复后） | `task_28638557010f` | DELIVERED，1.21 倍 | [cases/credit/answer-fixed](cases/credit/answer-fixed/) |
| C2 | 信贷限定 | 单指标计算（修复后） | `task_da0128156dc1` | DELIVERED，1.21 倍，SELF | [cases/credit/calculation-fixed](cases/credit/calculation-fixed/) |
| C3 | 信贷限定 | 材料检查（修复后） | `task_ade8815a1760` | DELIVERED | [cases/credit/material-check-fixed](cases/credit/material-check-fixed/) |
| C4 | 信贷限定 | 文档（修复后） | `task_764a20b16afe` | DELIVERED；模板/数值检查通过 | [cases/credit/document-fixed](cases/credit/document-fixed/) |
| C5 | 信贷限定 | 文档前置试验 | `task_61c672b3ebee` | 早期返工/占位符问题证据，不纳入最终 | [cases/credit/document](cases/credit/document/) |
| F1 | 食品冷链 | 材料检查（修复后） | `task_4bb8327fc08e` | DELIVERED，9.1°C > 8°C | [cases/food/material-check-fixed](cases/food/material-check-fixed/) |
| F2 | 食品冷链 | 材料检查（委派，修复后） | `task_b57ea4e6784d` | DELIVERED；domain-reviewer 一次返工后 ACCEPTED | [cases/food/material-check-delegated-fixed](cases/food/material-check-delegated-fixed/) |
| F3 | 食品冷链 | 文档（修复后） | `task_5e64b3fa86bb` | DELIVERED，9.1°C，模板小节/表格检查通过 | [cases/food/document-fixed](cases/food/document-fixed/) |
| F4 | 食品冷链 | 文档 + 显式接管 | `task_1b9b8117e2a4` | DELIVERED，计划 v2 记录接管原因 | [cases/food/document](cases/food/document/) |

## 2. 方案第 10 节反例覆盖

| # | 要求 | 覆盖方式 | 结果 |
|---|---|---|---|
| 1 | 构建规则冲突不能启用，修订/排除后重新校验 | `domain::build::tests::formula_conflict_reports_both_definitions_and_sources`、`open_issue_and_unexplained_exclusion_block_build`；信贷构建 `score/limit` 被 `EXP-ADMISSION-VERSION` 排除 | 通过 |
| 2 | 缺验收标准不能派发 | `real::phase_two_tests::delegation_requires_the_planned_contract_and_owner`、`undelegated_or_unreviewed_node_cannot_be_marked_done`；`build_spec` 对 delegate 空标准直接拒绝 | 通过 |
| 3 | 数据正确但解释错误应退回责任方 | `real::phase_two_tests::acceptance_is_itemized_and_rework_states_the_standard_location_and_change`；C4 同结果双单位冲突触发 `decision=rework`，退回 financial-analyst | 通过 |
| 4 | 已接受内容不能原地改写 | `internal audit trigger` + `confirmed_content_is_immutable_and_revision_creates_a_new_version`；修订生成新版本 | 通过 |
| 5 | 上游变化使直接/间接依赖失效，旧文件不改 | `upstream_change_marks_delivery_needs_review_and_keeps_artifact`、`self_revision_invalidates_older_pending_downstream`、`per_standard_findings_participate_in_invalidation` | 通过 |
| 6 | 组装冲突退回模块；排版不触发研究 | C4 的单位冲突在组装时被拒绝并 rework；`cross_module_conflict_blocks_assembly_and_layout_revision_keeps_results` | 通过 |
| 7 | 截断、重启、等待用户后继续 | `restart_converges_live_executions_to_idle_and_audits_it`、`report_drafts_survive_restart_and_publish_only_complete_current_requirements`、`ordinary_question_answer_recovers_after_restart_once_despite_other_pending_question`；两个隔离服务在案例之间重启后任务/交付仍可读取，F1–F4 均完成 | 通过 |
| 8 | 简单任务直接完成，自做核验不冒充独立审核 | C1（无计划、无子执行）、C2（单节点 self）；`self_delivery_is_recorded_as_verification_not_independent_review` | 通过 |
| 9 | 混合任务逐项验收，不能漏审 | C4：`financial-analyst` 提交，`af.review_result` 接受后才组装；F2：domain-reviewer 提交并 ACCEPTED | 通过 |
| 10 | 专业未达标不能借汇总改写；接管要留责任记录 | F4：原文记录“原委派执行长时间无 result 返回”，主 Agent 在计划 v2 中写明接管理由并改由 main 自做；旧契约提交被拒绝（审计 `tool.failed`） | 通过（记录了未完成的独立结果级验收） |
| 11 | 不同领域不串规则、提示词、文案 | 两个独立数据目录/端口/领域快照；信贷只有 STD-LIQUIDITY，冷链只有 OB-FOOD-COLD-CHAIN；`distinct_domain_uses_same_compiler_without_credit_assets` | 通过 |
| 12 | 构建问题不导致重复生成；冻结规则前后一致 | 信贷 `score/limit` 排除；`experimental_scope_is_closed_traceable_and_preserves_originals`；任务快照固定 revision/digest | 通过 |
| 13 | 同一垂类完成问答、计算、材料检查、文档 | C1–C4；前三者无报告 artifact | 通过 |
| 14 | 非报告任务委派仍按原标准验收 | F2：`n1-review` 委派、`n2-accept-deliver` 组装；results 中 `n1-review` 为 DELEGATED/ACCEPTED | 通过 |
| 15 | 工具授权、成功/失败/未知状态；不以“将执行”代替成功 | `operation_delivery_requires_a_real_completed_receipt`；`tool_denied` 审计（domain-reviewer 调用 delegate 被拒）；本轮案例没有业务写入型操作工具，**未做真实写操作授权端到端验收** | 部分覆盖（明确边界） |

## 3. 交付形式核对

| 形式 | 是否生成报告 | 关键核对 |
|---|---|---|
| answer | 否 | C1：回答 1.21 倍并列出分子分母/单位/证据；无 report artifact |
| calculation | 否 | C2：引用已验收结果，公式、输入、复算、标准响应齐全；无 report artifact |
| material_check | 否 | C3/F1/F2：检查项和缺口；无 report artifact |
| document/report | 是 | C4/F3/F4：模块模板组装、Markdown/PDF 可下载、用户确认后 DELIVERED |

## 4. 未覆盖/限制

- 没有真实业务写入工具（如付款、下单、外部系统提交）可测，因此第 15 项只覆盖了授权拒绝、回执状态和无回执不得成功的框架测试。
- 未做多用户并发确认竞争；幂等、重复确认由 `delivery_survives_restart_and_is_idempotent` 覆盖。
- 真实案例材料为隔离验收用合成材料；不是上市公司披露或监管事实。
- 食品文档 F3 的规则阈值在正文以规则编号引用，未重复写出 `8`；指标值 9.1°C 已写出。该限制不影响“9.1 > 8 判定 fail”的可追溯性，但读者需查 R-FOOD-COLD-CHAIN。
