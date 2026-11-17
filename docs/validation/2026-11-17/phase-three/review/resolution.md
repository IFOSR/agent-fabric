# 第三阶段复核问题修复记录（T1～T8）

日期：2026-11-17。对应 [第三阶段复核报告](review.md) 的 T1～T8 及静态风险。修复后重新验收，见 [验收记录](../acceptance.md)。

复核结论正确：交付机制已有独立表、冻结内容与修订链，但“提交/验收/发布共用同一份内容”“所有交付形式共用完成判定”“生成与确认重查当前有效版本”三条主线尚未闭合。修复没有重建框架，而是在现有交付层补齐共同门禁与统一内容检查。

## 修复总览

| 项 | 问题 | 修复 | 回归测试 |
| --- | --- | --- | --- |
| T1 | 非文档交付跳过未完成任务 | 所有交付形式共用 `delivery_gate`：当前计划无未完成节点、无待验收结果后才允许交付；中途内容只能作为对话进展 | `review_non_document_must_not_finish_pending_work` |
| T2 | 失效不传播、确认不重查 | `revalidate_task_deliveries` 每次按当前契约/递归有效结果重验全部交付，覆盖直接与间接依赖、重规划、需求变化；`confirm_report` 在事务内重验后才可确认，已确认幂等路径同样重验 | `review_upstream_revision_must_block_confirmation_of_downstream_document`、`review_replan_must_invalidate_previously_assembled_document` |
| T3 | 计算交付可替换已核验数值 | `calculation` 不再接受调用方 `text/data`，结构化结果由冻结 claim/content 生成；answer 采用模块时数字必须与已核验 claim 一致 | `review_calculation_cannot_replace_verified_value_at_delivery` |
| T4 | 检查对象与发布 content 分离 | 提交/自做/验收统一把 `content.body/tables/charts` 纳入 quote 与数字检查；未确认数字必须列入 `content.allowedLiterals` | `review_module_body_must_match_confirmed_calculation`、`review_quote_in_actual_module_body_must_be_usable` |
| T5 | 文档可漏掉必需模块 | 计划节点支持 `deliveryRequired`（默认 true）；文档必须覆盖所有必需节点；依赖关系不作为内容覆盖豁免，内部步骤需规划显式 `false` | `review_document_must_not_omit_required_completed_module`、`review_dependency_is_not_content_coverage` |
| T6 | HTTP 完成误判为业务成功 | 操作回执读取嵌套业务结果，要求 httpStatus 2xx、无失败标记、显式成功；读取回执不能冒充写入；保留只读限制 | `review_nested_business_failure_is_not_successful_operation` |
| T7 | 直接证据漏出引用索引 | 采用模块的 evidenceIds 汇总顶层/逐项回应/finding/frozen 来源，文档引用索引统一使用 | `review_evidence_only_module_must_keep_reference_index` |
| T8 | 幂等返回已替代交付 | 内容摘要与生命周期分离：只有当前 READY/DELIVERED 可幂等返回；恢复历史内容创建新交付修订，旧记录保持 SUPERSEDED | `review_reverting_title_must_not_return_superseded_delivery` |
| T9 | `allowedLiterals` 放行业务数值/业务语句 | 白名单只接受**明确类型和出处**：每项必须 `type=date/identifier/code`、值格式合法并提供 `source` 或 `evidenceId`。业务语句、单位包装、百分号、纯数值、无出处的裸字符串全部拒绝；业务值只能来自 claim | `review_allowed_literals_cannot_exempt_business_numbers`、`review_allowed_literals_are_typed_and_sourced` |
| T10 | 依赖关系替代内容覆盖 | 移除传递依赖豁免；文档必须采用全部 `deliveryRequired` 模块；内部步骤需规划显式 false | `review_dependency_is_not_content_coverage` |

## 关键语义

- **同一份内容**：`content` 是模块唯一发布载荷；提交、核验、验收、冻结、引用索引和文档组装都围绕它，不再各自检查 summary/finding。
- **所有形式共用完成门禁**：有计划的任务必须完成并验收全部节点；非文档交付只是不生成文件，不等于可以跳过工作。无计划的简单问答仍走轻量路径。
- **当前有效版本**：交付生成、装配写事务、用户确认都重查采用结果、契约、递归依赖与需求/计划版本；`READY` 标签不再是充分证明。
- **必需覆盖**：`deliveryRequired=false` 仅用于明确的内部步骤；被采用模块的上游依赖由该结果代表，独立必需模块必须出现在交付中。
- **操作回执**：工具调用完成只代表请求返回；以嵌套业务状态为准，失败/未知/仅读取均不能冒充目标操作成功。
- **引用索引**：直接标准证据也是交付来源，不再只沿 finding 收集。
- **幂等与生命周期**：相同内容可复用当前交付；历史内容重新采用时创建新版本，不复活旧记录。

## 复核反例

- 10 个复核反例修复后全部通过：[probe-results-fixed.txt](probe-results-fixed.txt)
- 启动前定向核对 3 个反例修复后全部通过：[entry-check/probe-results-fixed.txt](entry-check/probe-results-fixed.txt)
- 补充反例（类型化白名单、依赖≠覆盖）已纳入常规回归。
- 常规回归：[rust-tests.txt](../rust-tests.txt)（282 passed）
- 已确认内容与交付内容的数据库触发器保护保持有效。

## 备注

- 本轮仍未做并发压测；交付写事务内已重查计划、需求版本、采用结果与依赖，并拒绝过程中变化的版本，但不宣称所有并发路径已证明。
- 旧 `af.report_render` 仍保留兼容；本阶段验收的模块化组装路径是 `af.deliver`，没有把旧路径追认为满足新约束。
