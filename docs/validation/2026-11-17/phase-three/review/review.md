# 第三阶段代码与架构复核

日期：2026-11-17。范围：v4 第7～9节及第10节第三阶段，固定版本、写保护、交付形式、完成判定、组装、失效及恢复。

> 复核后状态（2026-11-17）：T1～T8 已修复并纳入常规回归；逐项修复见 [resolution.md](resolution.md)，反例修复后输出见 [probe-results-fixed.txt](probe-results-fixed.txt)，重新验收见 [acceptance.md](../acceptance.md)。本报告保留原始复核结论与证据。

结论：独立 deliverables、模块 content/frozen 和修订链的方向合理，但最终输出与被核验内容、当前有效版本之间的强关联尚不完整。发现 8 组问题，10 个隔离反例全部复现；建议修复后重新验收第三阶段。

## 验证与边界

- 重跑当前常规 Rust 测试：267 passed / 0 failed / 8 ignored，见 [baseline-tests.txt](baseline-tests.txt)。
- 新增 10 个反例，断言应有行为：0 passed / 10 failed，均在目标行为断言处失败，见 [probe-results.txt](probe-results.txt)。
- [probes.rs](probes.rs) 调用实际服务端工具函数及确认接口函数，使用既有隔离数据库夹具。指标直接复用既有 CONFIRMED finding 夹具；操作测试按真实 plugin_call 返回结构构造 HTTP 成功但业务失败的回执，不调用外部系统。
- 未修改业务实现、运行服务或日常数据库；临时测试挂载已移除，仅保留审查证据。
- 本次未重跑浏览器或调用真实模型；顺序反例不需要并发条件即可复现。未把第四阶段的真实案例或性能测试缺失计为本次缺陷。

## T1 · P1：非文档交付可以直接跳过未完成任务

位置：[tool_deliver 形式分支](../../../../../rust/src/real.rs#L7453)、[任务完成写入](../../../../../rust/src/real.rs#L7659)。

answer 只要求非空 text，material_check 可直接提供 checks；无未完成节点、待验收结果等检查。只有 document/report 分支检查计划进度。随后非文档分支无条件把 tasks.status 写为 DELIVERED。

反例：创建有必需验收标准的委派节点，完全未执行；调用 af.deliver(form=answer,text="任务已完成，可以交付")，成功返回 DELIVERED，整个任务完成。

建议：将业务完成判定置于共同交付门禁，与文件生成解耦。有计划的任务需要覆盖当前必需工作及验收；无计划简单答复仍保留轻量路径。中途答复应是消息或部分交付，不能自动结束整个任务；改变目标/范围须显式更新契约。

测试：`p3_review_non_document_must_not_finish_pending_work`。

## T2 · P1：失效没有完整传播到交付，确认接口也不重查实际模块

位置：[mark_deliveries_for_results](../../../../../rust/src/real.rs#L8142)、[重规划保留及复验](../../../../../rust/src/real.rs#L4387)、[confirm_report](../../../../../rust/src/runtime.rs#L553)。

交付失效只匹配 result_refs 中直接采用的 resultId。A 更新导致 B 的依赖无效时，如果文档只直接采用 B，文档仍 READY。af.plan 替换契约时也没有使已生成交付失效。确认接口只检查交付行是否 READY，没有调用当前契约/递归有效结果检查。

两个反例：

1. A → B，文档采用 B；A 自做修订后，valid_result_for_node(B) 已经返回 None，但文档仍 READY，用户确认成功。
2. 生成文档后 af.plan 修改其采用节点的主体/期间；旧文档仍可确认。

建议：复用第二阶段统一有效性判定，对所有受影响交付做直接和间接依赖复验；覆盖新提交、自做修订、返工、重规划与需求变化。确认事务内再次检查所采用结果、契约及依赖，不能把 READY 标签作为完整证明。已确认后再次调用确认的幂等分支也应先检查当前适用性。

测试：`p3_review_upstream_revision_must_block_confirmation_of_downstream_document`、`p3_review_replan_must_invalidate_previously_assembled_document`。

## T3 · P1：计算交付允许用未核验 data/text 替换已核验内容

位置：[交付内容赋值](../../../../../rust/src/real.rs#L7445)、[calculation 分支](../../../../../rust/src/real.rs#L7459)。

calculation 只确认采用结果含 claim，却把调用方传入的 data/text 原样作为交付。没有从冻结结果生成数据，也不比较所交付值与冻结指标。

反例：模块已核验流动比率 1.21，调用 af.deliver 引用该模块，同时传 data.current_ratio=999、text="流动比率为 999，已核验无误"。成功交付，快照/界面结构化结果实际保存并展示 999。

建议：结构化计算交付从所采用版本的冻结 claim/content 编译，或要求传入内容经过同一模块核验。解释或综合判断若改变业务含义，先作为结果修订再交付；不能只附一个已验收 resultId 就为任意内容背书。answer/checks 的同类旁路应一并收口。

测试：`p3_review_calculation_cannot_replace_verified_value_at_delivery`。

## T4 · P1：新 content 没有接入提交和验收检查，检查对象与发布对象分离

位置：[自做校验调用](../../../../../rust/src/real.rs#L7902)、[委派提交校验](../../../../../rust/src/real.rs#L8372)、[审核校验](../../../../../rust/src/real.rs#L8745)、[正文渲染](../../../../../rust/src/delivery.rs#L47)。

新 content 只检查类型及长度。verify_response_deliverables 接收到的文本仍是 summary 与 finding.statement，没有 content.body/tables/charts。文档组装却直接发布 content，未复用既有数值绑定/正文一致性检查。

两个反例：

1. CONFIRMED 指标为 1.21，content.body 写“流动比率为 999，数据已核验”。自做核验通过，文档成功发布错误数值。
2. 逐项回应 quote 精确引用 content.body 中超过8字的真实原文，但 summary 不含该句；自做交付被拒绝，报 quote 不在实际内容中。

建议：建立统一模块有效载荷，提交、核验、审核、冻结和渲染都引用同一份内容。将已有确定性正文/数值/表格引用检查前移到模块验收，不另建较弱的最终检查；表格和图表按冻结 claim 引用生成。业务语义判断仍由主 Agent 负责，不要求程序理解任意自然语言。

测试：`p3_review_module_body_must_match_confirmed_calculation`、`p3_review_quote_in_actual_module_body_must_be_usable`。

## T5 · P1：文档只检查“选中的模块”，没有检查交付覆盖

位置：[document/report 前置检查](../../../../../rust/src/real.rs#L7513)、[assemble_delivery_document](../../../../../rust/src/real.rs#L7274)。

前置检查保证计划节点已完成；章节检查只保证覆盖调用方传入的 adopted 列表。没有把本次文档必需交付项、模板要求与 resultIds 对齐。完成了全部工作不等于最终文件包含全部必需内容。

反例：计划 A、B 两项均为应交付正文且已完成；只传 A 的 resultId，文档省略 B，仍 READY 且用户确认成功。

建议：显式区分内部取证/计算步骤和面向用户的必需输出，按本次交付契约及适用模板校验覆盖。不能机械地把所有节点都写进文档，也不能任由 resultIds 决定哪些必答内容可被省略。部分文档须有明确范围，不能冒充完整任务交付。

测试：`p3_review_document_must_not_omit_required_completed_module`。

## T6 · P1：操作回执把 HTTP 完成误判为业务成功

位置：[plugin_call 实际返回封装](../../../../../rust/src/real.rs#L4192)、[operation 成功判定](../../../../../rust/src/real.rs#L7482)。

真实 plugin_call 把业务响应放在返回值的 result 字段；operation 交付却只检查最外层 result["state"] 是否为 FAILED。tool_calls.state=COMPLETED 只表示工具调用正常返回，并不保证业务操作成功。

反例：回执为真实返回形状 `{httpStatus:200,effect:"read",result:{state:"FAILED",success:false,error:"business rejected"}}`，tool_call 记录 COMPLETED。af.deliver(operation) 仍返回 DELIVERED。

此外当前 plugin_call 服务端只允许 effect=read，测试中的 SUCCEEDED 写操作回执是直接数据库夹具，不能证明真实写操作已经支持。一个读取成功回执也不能证明用户要求的写操作完成。

建议：由工具适配层规范化可信业务状态、操作类型、目标和实际回执，失败/未知不能宣称成功；交付验证它匹配本次目标及授权。保持现有只读限制，不能为通过交付测试临时开放写权限。

测试：`p3_review_nested_business_failure_is_not_successful_operation`。

## T7 · P2：引用索引漏掉直接证据，错误显示“未引用外部材料”

位置：[adopted_result](../../../../../rust/src/real.rs#L7149)、[引用来源收集](../../../../../rust/src/real.rs#L7344)。

结果冻结会收集 standardResponses[].evidenceRefs，但文档采用摘要及引用索引只沿 finding 找 evidence。合法的直接证据引用因此丢失；尤其材料核查和定性模块不一定产生指标 finding。

反例：标准回应直接引用本任务存在的 ev_only，核验并生成文档；采用表显示0条证据，引用来源写“本次交付未引用外部材料”。

建议：规范化结果的全部证据来源，组装从该结果冻结快照生成引用索引；包含逐项回应、顶层证据及 finding/claim 来源。缺失来源元数据应显示真实缺口，不伪称没有引用。冻结快照与导出所用来源应是同一版本。

测试：`p3_review_evidence_only_module_must_keep_reference_index`。

## T8 · P2：幂等查重返回已被替代的交付，阻止合法恢复原版

位置：[按 digest 查重](../../../../../rust/src/real.rs#L7624)、[唯一键](../../../../../rust/src/db.rs#L325)。

查重只看 task_id+digest，不看交付是否 SUPERSEDED/NEEDS_REVIEW。相同内容的历史交付存在时，直接返回 EXISTING，不生成新的适用交付或切换当前采用版本。

反例：以标题 A 组装 → 改标题 B 组装，A 变 SUPERSEDED → 再改回 A。返回最初的 A，但其状态仍 SUPERSEDED，不能作为当前交付确认；B 仍是当前版本。

建议：区分内容去重与交付生命周期。对当前有效交付可以幂等返回；恢复历史内容应建立新的交付修订/采用记录，文件 blob 可去重，但不能复活或改写旧历史。唯一约束需配合该语义调整。

测试：`p3_review_reverting_title_must_not_return_superseded_delivery`。

## 其他静态风险及架构判断

1. 验收记录称“交付与确认在事务内重查状态”，但 tool_deliver 的采用结果、计划完成、待验收和冲突检查都发生在写事务之前；写事务只查既有交付并写文件版本/交付/任务状态。confirm_report 在事务内只校验交付 READY，没有重查所采用结果。顺序失效已由 T2 复现；并发 TOCTOU 仍需事务/版本条件保护，本次未用并发测试断言。
2. 既有 af.report_render 在当前主 Agent 的工具及运行提示中仍可用，没有按任务或新交付契约限制到历史任务。文档注明旧路径兼容，但目前不能据此宣称所有新文档任务都只能组装定稿模块。建议明确选择新旧路径的任务级依据，避免两套完成/发布判定并存；本项为静态发现，未另做绕过发布反例。
3. adopted_result 与引用索引仍从实时 findings/evidence 表取值，而不是以 result.frozen 为来源。已冻结快照应成为输出依据，实时状态用于判断是否需要复核；不要把实时查询结果与旧正文混成新的版本证明。本次没有构造任意 SQL 篡改来声称公开工具能改写受保护数据。

建议保持现有表与工具方向，按三个共同入口收口：

- 同一份可验证模块内容贯穿提交、验收、冻结与渲染，消除 summary/finding/content/data 各自独立的检查与输出。
- 所有交付形式共用目标完成与输出覆盖判定；非文档无需报告，但仍必须满足任务要求。
- 交付生成和用户确认共用当前有效版本检查，失效覆盖间接依赖及重规划，并在写入事务中保证一致性。

之后补操作回执规范化、完整来源索引及幂等生命周期，并将本次反例纳入常规回归。无需提前开展第四阶段或重建整套框架。

## 复现

```sh
python3 docs/validation/2026-11-17/phase-three/review/reproduce.py
```

当前实现预期非零退出，10条失败断言表示应有行为尚未满足。脚本仅临时挂载测试，运行结束恢复；检测到并行修改时只移除本次挂载。
