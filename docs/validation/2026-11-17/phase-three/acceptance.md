# v4 第三阶段实施与验收记录

日期：2026-11-17。结论：**第三阶段在限定范围内验收通过**——结果定稿、写保护与显式修订、按目标交付、统一完成判定、仅由定稿模块组装文档、局部复核和交付页面/恢复已打通；跨领域真实案例、从零完整流程和耗时评估留待第四阶段。

对应 [实施方案](../../../agent-module-delivery-and-acceptance-plan-v4.md) 第7～9节及第10节第三阶段；实现说明见 [结果确认与多形式交付](../../../agent-module-phase-three-delivery.md)。

> 第四阶段补充：真实案例暴露 claim 占位符泄漏、文档缺少标准指标数值、温度单位显示和构建章节绑定问题，已在[第四阶段问题记录](../phase-four/issues.md)中修复并回归。全量测试当前为 **294 passed**；本页表格保留第三阶段验收时的 282 项历史计数。

## 交付与判定

| 第三阶段要求 | 实施结果 | 验收证据 |
| --- | --- | --- |
| 固定已确认结果版本：正文、结构化数据、表格图表、标准/证据/规则/依赖版本 | `execution_results.content/frozen` 随提交冻结；含契约与标准摘要、需求/计划版本、场景 revision、finding/claim、证据摘要、规则 ID、依赖结果版本 | `calculation_delivery_uses_the_accepted_module_version`；交付采用模块表展示版本与标准摘要 |
| 写保护与显式修订 | 数据库触发器禁止改写已确认内容；新提交/自做交付创建新版本并把旧版本标 SUPERSEDED；旧版本、旧审核保留 | `confirmed_content_is_immutable_and_revision_creates_a_new_version` |
| 按目标选择交付形式 | `af.deliver` 支持 answer/calculation/material_check/operation/document/report；问答、计算、检查不生成报告；操作必须有实际成功回执 | `simple_forms_complete_without_a_report`、`operation_delivery_requires_a_real_completed_receipt` |
| 统一任务完成判定 | 非文档交付创建即 `DELIVERED`；文档交付先 `REVIEWING` 再确认；快照 `completion` 与页面一致，不要求发布报告 | `simple_forms_complete_without_a_report`、`document_assembles_only_finalized_modules_and_waits_for_confirmation` |
| 报告只组装有效定稿模块 | 采用结果必须当前有效且递归依赖有效；文档禁止另写正文；跨模块数值冲突拒绝并退回；生成采用版本表与引用索引 | `document_assembles_only_finalized_modules_and_waits_for_confirmation`、`cross_module_conflict_blocks_assembly_and_layout_revision_keeps_results` |
| 最终检查与局部修订 | 组装前检查计划完成、无待验收、结果有效与冲突；上游变化/模块退回把交付标 NEEDS_REVIEW，旧文件字节不变；重新组装只采用受影响模块的新版本 | `upstream_change_marks_delivery_needs_review_and_keeps_artifact`、`cross_module_conflict_blocks_assembly_and_layout_revision_keeps_results` |
| 交付页面与恢复 | “依据与交付”展示完成状态、形式、采用版本、核验来源、待复核原因和下载；重启后状态一致；相同内容幂等不重复 | `delivery_survives_restart_and_is_idempotent`；浏览器验收 |

## 复核问题修复

独立复核提出 8 组问题、10 个反例，修复后全部通过（[probe-results-fixed.txt](review/probe-results-fixed.txt)）：

| 项 | 问题 | 修复 | 回归测试 |
| --- | --- | --- | --- |
| T1 | 非文档交付跳过未完成任务 | 所有形式共用完成门禁：无未完成节点、无待验收结果 | `review_non_document_must_not_finish_pending_work` |
| T2 | 失效不传播、确认不重查 | 交付/确认按当前契约与递归依赖重验；重规划与上游修订均使交付失效 | `review_upstream_revision_must_block_confirmation_of_downstream_document`、`review_replan_must_invalidate_previously_assembled_document` |
| T3 | 计算交付替换已核验数值 | 计算结果由冻结 claim/content 生成，拒绝另行 data/text；answer 数字须匹配已核验值 | `review_calculation_cannot_replace_verified_value_at_delivery` |
| T4 | 检查对象与发布 content 分离 | 正文/表格/图表统一纳入 quote 与数字检查 | `review_module_body_must_match_confirmed_calculation`、`review_quote_in_actual_module_body_must_be_usable` |
| T5 | 文档漏掉必需模块 | `deliveryRequired` + 必需覆盖检查；依赖关系不作为豁免 | `review_document_must_not_omit_required_completed_module` |
| T6 | HTTP 完成误判业务成功 | 读取嵌套业务状态，失败/未知/读取不冒充写入 | `review_nested_business_failure_is_not_successful_operation` |
| T7 | 直接证据漏出引用索引 | 采用模块 evidenceIds 统一进入引用索引 | `review_evidence_only_module_must_keep_reference_index` |
| T8 | 幂等返回已替代交付 | 仅当前 READY/DELIVERED 可幂等；恢复历史内容创建新修订 | `review_reverting_title_must_not_return_superseded_delivery` |
| T9 | `allowedLiterals` 可放行业务数值/语句 | 白名单要求明确类型和出处：每项必须 `type+value+source/evidenceId`；纯数值、业务语句、单位/百分号包装、无出处裸字符串全部拒绝 | `review_allowed_literals_cannot_exempt_business_numbers`、`review_allowed_literals_are_typed_and_sourced` |
| T10 | 依赖关系被当作内容覆盖 | 移除传递依赖豁免；必需模块必须显式采用，内部步骤需 `deliveryRequired=false` | `review_dependency_is_not_content_coverage` |

## 验收场景对应

| 方案要求场景 | 结果 |
| --- | --- |
| 简单问答、单指标计算、材料检查完成不产生无关报告 | 三种形式均直接 `DELIVERED`，`artifact_versions.kind='report'` 计数为 0 |
| 自做与委派混合任务可追溯每个模块有效版本 | 文档交付 `adoptedResults` 记录 nodeId/resultId/version/contractId/standardDigest/deliveryMode；页面展示采用模块表 |
| 修改已确认内容被拒绝；修订后重新验收 | 直接更新已确认 content 被数据库触发器拒绝；新版本创建后旧版本 SUPERSEDED，新版本可继续交付/验收 |
| 上游数据变化，受影响交付待复核，旧报告内容保持原样 | `apply_requirement` 后交付 `NEEDS_REVIEW`、任务回到 ACTIVE；旧 artifact digest 不变；确认接口拒绝过期交付 |
| 组装业务冲突退回模块；排版修订不触发重新研究 | 不同数值冲突使组装失败并列出结果；同一模块换标题重新组装只产生新交付版本，resultRefs 不变 |
| 重启后继续交付，结果与版本关联一致 | 使用同一数据目录重建 AppState，交付/完成状态一致；重复交付返回 EXISTING 同一 ID，不重复记录 |

## 自动检查

| 检查 | 结果 |
| --- | --- |
| `cargo test --manifest-path rust/Cargo.toml --bin af-server --no-fail-fast` | **282 passed / 0 failed / 8 ignored** |
| 第三阶段复核反例 `python3 docs/validation/2026-11-17/phase-three/review/reproduce.py` | 10 passed / 0 failed |
| `pnpm --filter @af/workbench exec tsc --noEmit` | 通过 |
| `pnpm --filter @af/workbench build` | 通过 |
| `cargo run -- --domain-lint=credit-build-validation` | 通过，0 errors / 1 warning（既有提示） |
| `git diff --check` | 通过 |

新增 26 项测试：

- 4 项交付纯函数单测（形式规范化、冲突检测、模块正文组装、正文数字必须来自已确认 claim）。
- 8 项阶段三工具/状态测试：简单形式不生成报告；计算结果采用当前模块；文档只组装定稿模块并需用户确认；已确认内容不可改写与修订链；上游变化局部复核；跨模块冲突与排版修订；操作回执真实性；重启与幂等。
- 10 项复核反例：完成门禁、失效传播、数值替换、正文/quote 一致性、必需覆盖、嵌套业务失败、证据索引、幂等生命周期。
- 4 项补充反例：纯数值白名单、业务语句白名单、类型化日期/编号与出处、依赖不等于内容覆盖（含显式内部步骤的正例）。

## 浏览器验收

fixture：`real::phase_two_tests::phase_three_delivery::phase_three_ui_fixture`（`AF_PHASE3_DATA` 指定一次性目录）。脚本：[phase_three_delivery_browser_check.mjs](../../../../rust/e2e/phase_three_delivery_browser_check.mjs)。

使用隔离服务 `127.0.0.1:18922`、真实登录与页面操作：

1. 文档任务“依据与交付”显示完成状态“等待用户确认交付”、形式“交付文档”、状态“待用户确认”、2 个采用模块与标准版本、下载入口。
2. 执行图显示“用户复核交付 v1”；“确认交付无误”后任务与交付变为已交付；报告版本 digest 与确认前一致，meta 记录 `moduleAssembly` 与两个采用结果。
3. 直接答复任务显示“直接答复”、答复正文与“已交付”，无报告下载，API 中报告 artifact 数量为 0。
4. 390px 窄屏无横向溢出，无 JavaScript `pageerror`。

截图与断言：

- [待确认交付](browser/delivery-ready.png)
- [确认后的交付](browser/delivery-confirmed.png)
- [窄屏交付](browser/delivery-mobile.png)
- [浏览器断言结果](browser/acceptance.json)

## 复现

```sh
cargo test --manifest-path rust/Cargo.toml --bin af-server --no-fail-fast
python3 docs/validation/2026-11-17/phase-three/review/reproduce.py
pnpm --filter @af/workbench exec tsc --noEmit
pnpm --filter @af/workbench build
```

浏览器：

```sh
AF_PHASE3_DATA=/tmp/af-phase3-ui cargo test --manifest-path rust/Cargo.toml --bin af-server phase_three_ui_fixture -- --ignored --nocapture
rust/target/debug/af-server --config /tmp/af-phase3-ui/af.yaml --port 18922
AF_PLAYWRIGHT_MODULE=<playwright-core> AF_CHROME=<chrome> AF_BASE_URL=http://127.0.0.1:18922 \
  node rust/e2e/phase_three_delivery_browser_check.mjs
```

fixture 使用固定测试账户（`phase3` / 仅用于隔离目录），不能指向正式工作区。浏览器脚本会确认交付，重复运行前需重新生成 fixture。

机器证据：

- [完整测试输出](rust-tests.txt)
- [复核反例修复后输出](review/probe-results-fixed.txt)
- [启动前定向核对输出](review/entry-check/probe-results-fixed.txt)
- [领域校验](domain-lint.txt) / [类型检查](typecheck.txt) / [工作台构建](workbench-build.txt)
- [fixture 服务日志](server.log)

## 验收边界

- 没有调用真实模型从零完成任务；fixture 通过真实工具与数据库路径生成定稿模块与交付，浏览器只读取和确认。
- 第三阶段只完成结果确认与交付机制；跨领域真实案例、完整从零流程、真实耗时评估不在本轮。
- 旧场景仍可使用既有 `af.report_render`；本阶段没有把旧报告路径追溯为“仅组装定稿模块”。
- 跨模块检查是确定性检查；专业解释与结论是否成立仍由主 Agent 按标准判断并记录依据。
- 未进行并发压测；交付与确认在事务内重查状态，但不宣称所有并发路径已证明。
- 未修改信用实验包规则、阈值、排除范围和历史报告。
