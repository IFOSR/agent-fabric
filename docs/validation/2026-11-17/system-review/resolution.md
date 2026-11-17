# 系统复核问题修复记录

日期：2026-11-17。复核原始报告见 [review.md](review.md)，原始反例见 [probes.rs](probes.rs)。

反例脚本语义：原始测试断言“缺陷可复现”。修复后重新执行：

- 原始复核：17 passed（17 个缺陷均复现）
- 修复后：[probe-results-fixed.txt](probe-results-fixed.txt) **0 passed / 17 failed**
- 这里的 `failed` 表示原断言不再成立，即缺陷不再复现，不是测试失败未处理。
- 常规回归：**295 passed / 0 failed / 8 ignored**

## P1 修复

| 编号 | 修复 | 回归 |
|---|---|---|
| R01 | 生成、重规划复验、用户确认共用 `delivery_gate`；确认时重查当前计划全部节点、当前计划待验收结果和待答复业务问题 | `review_confirm_requires_current_plan_and_no_business_question`；SR01/SR13 不再复现 |
| R02 | 退回事务先改结果状态为 REWORK，再传播交付失效；交付/任务状态同步更新 | `review_rework_updates_delivery_and_task_before_revalidation`；SR17 不再复现 |
| R03 | 重规划前把被移除/契约改变的 PENDING 结果标 SUPERSEDED；完成门禁只统计当前计划提交 | `review_replan_supersedes_removed_pending_result`；SR09 不再复现 |
| R04 | 同名材料新版本且 digest 变化时，按证据→结果→交付传播失效；旧文件与历史值保留 | `review_material_revision_invalidates_results_and_delivery`；SR16 不再复现 |
| R05 | `content_text` 纳入 `data/checks/check` 的结构化叶子值；提交、验收、交付共用同一文本 | `review_structured_signed_and_unit_values_are_checked`；SR02/SR03 不再复现 |
| R06 | 任务已有当前有效模块时，answer/material_check/calculation 不得省略 resultIds | `review_adoption_is_required_once_modules_exist`；SR05 不再复现 |
| R07 | 数字检查读取符号、单位、日期上下文；金额单位归一化；冲突检查比较归一化值和单位 | `review_structured_signed_and_unit_values_are_checked`；SR04/SR14 不再复现 |
| R08 | 交付/章节标题必须是单行纯文本；文档指标覆盖只检查被渲染的模块内容，不检查标题 | `review_titles_multi_metrics_and_module_constraints_are_enforced`；SR06 不再复现 |
| R09 | 标准 metrics 改为 ALL 语义；文档覆盖逐指标检查，缺少任一指标直接拒绝 | 同上；SR11 不再复现 |
| R10 | 构建模块 dependsOn 必须在计划中声明对应节点依赖；含独立复核模块时，主 Agent 不能用自定义标准替代模块能力 | 同上；SR07/SR08 不再复现 |
| R11 | 无计划的直接交付也支持需求版本升级和交付失效，不再要求 DAG | `review_no_plan_requirement_and_delivery_status_aggregate`；SR12 不再复现 |
| R12 | 任务状态从活动交付集合派生：任 READY→REVIEWING，任 NEEDS_REVIEW→ACTIVE，全部 DELIVERED→DELIVERED；completion 优先显示待确认/待复核 | 同上；SR15 不再复现 |
| R13 | 图表把 series/data 渲染为数据表，不再只留文字标签 | `review_chart_definition_renders_a_data_table`；SR10 不再复现 |

## 架构收尾进展

| 编号 | 状态 | 说明 |
|---|---|---|
| A01 | 模块化任务已收口 | 模块化任务的旧报告确认路径已停用；`af_report_render` 对带模块契约的任务直接拒绝，必须走 `af_deliver` 与“依据与交付”。纯旧任务保留读取/兼容写入，不能宣称历史路径已迁移。 |
| A02 | 基本完成 | 决策引擎更名为 `decision`；核心恢复提示、assurance 文案、旧报告说明和 Pi 报告工具描述改为通用领域/业务语义，不再写死三年财务、五项敏感性、授信额度等要求。`creditImpact` 等历史 API 字段保留兼容，旧报告/历史数据仍可能含信贷文案。 |
| A03 | 已修复 | 新文档组装按冻结交付章节检查 `required_headings` 和 `requiredTables`（含必需列）；缺少模板小节/表格时拒绝交付。回归：`review_document_must_satisfy_frozen_template`。旧案例需按新模板重跑。 |
| A04 | 已修复 | `adopted_result` 优先使用 `frozen.findings` 的 claims 和 `frozen.evidence`，live findings 只用于判断是否仍适用；提交内联确认 findings、顶层 evidenceRefs 和标准 evidenceRefs 均补入 frozen 集合。 |
| A05 | 已修复 | Pi `af_deliver` 删除未使用的 `data`，补 `allowedLiterals`、回执 `effect`，描述改为“有模块时不得省略 resultIds”；计算结果显示指标表/键值，材料检查显示检查项表，不再直接展示原始 JSON。 |
| A06 | 已修复屏障检查 | `af_deliver_self`/`af_submit_result` 的写事务内重查当前契约、依赖、需求版本、finding 有效性和写入后的需求版本；新增 `review_concurrent_requirement_change_blocks_result_write` 用触发器制造写入期间需求变化，验证结果整体回滚。仍未做生产并发压测，不宣称所有并发路径已验证。 |

## 第四阶段证据缺口

修复后检查更严格：旧第四阶段案例中的结构化 `checks` 含未 claim 的明细数值（如合计、单条读数），在 R05/R07 下会被拒绝，因此旧案例不能直接作为修复后代码的通过证据，必须重跑。这一点也是本轮不冻结基线的原因之一。

本轮没有新增真实验收案例来覆盖：main 自己完成实质业务模块并验收其他模块、数字正确但解释方向错误的完整退回、真实强杀/并发、切换领域后旧任务继续、长文长表图表 PDF 阅读。上述仍是发布前待补案例。

## 结论

R01—R13 的已复现缺陷已修复并纳入常规回归；不再把“17 个反例通过”当作系统合格，而是以“17 个缺陷均不再复现 + 常规回归通过”记录。由于 A01—A06 和第四阶段证据缺口仍在，**仍不能认定整个升级完成**，也暂不冻结基线。
