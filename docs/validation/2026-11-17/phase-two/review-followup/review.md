# 第二阶段修复后的再次复核

日期：2026-11-17。范围：R1～R8 修复、重规划保留逻辑，以及自做/委派分工补充的兼容性。本次仅审查；没有修改业务实现、运行服务或日常数据库。

> 复核后状态（2026-11-17）：F1～F7 已修复并纳入常规回归；逐项修复见 [resolution.md](resolution.md)，反例修复后输出见 [probe-results-fixed.txt](probe-results-fixed.txt) 与 [original-probe-results-fixed.txt](original-probe-results-fixed.txt)，重新验收见 [acceptance.md](../acceptance.md)。本报告保留原始复核结论与证据。

结论：原始 8 个反例确实已经修复到通过，但仍有 7 个可复现的遗漏，主要在执行实例的有效性、依赖结果换版和结论引用关系。建议继续在第二阶段补齐后重新验收，不能仅凭原始反例通过认定闭环已经完整。

## 验证结果

| 检查 | 本次实际结果 |
| --- | --- |
| 当前常规 Rust 测试 | 248 passed / 0 failed / 7 ignored |
| 原始复核的 8 个反例重跑 | 8 passed / 0 failed |
| 本次新增 7 个反例（按应有行为断言） | 0 passed / 7 failed，均在目标行为断言处失败 |
| git diff --check | 通过 |

证据：[常规测试](baseline-tests.txt)、[原始反例重跑](original-probes.txt)、[新增反例输出](probe-results.txt)、[新增反例源码](probes.rs)。临时测试挂载已经移除，未把失败测试接入常规测试。反例调用实际工具函数，使用既有隔离测试数据库；指标测试复用既有 CONFIRMED finding 夹具，验证引用和范围门禁，不宣称覆盖真实取证计算过程。本次没有重跑浏览器，也没有调用真实模型。

## F1 · P1：被替换的旧执行仍可提交并被接受

位置：`rust/src/real.rs:3461` authenticate、`:7140` 提交契约检查、`:7434` 审核负责人检查。

契约相同只能说明工作要求相同，不能说明执行实例仍有权提交。当前身份验证只检查任务是否停止及 token 与执行记录是否匹配；提交没有检查执行已 REWORK/RELEASED，也没有检查其是否仍为当前节点的 execution_id。审核检查当前角色与契约，未检查当前派发绑定。

复现：旧执行提交 → 逐项退回 → 同节点交由新执行 → 旧执行 token 仍通过 authenticate → 旧执行再次提交 → 主 Agent 接受旧执行结果，返回 ACCEPTED。此时节点仍由新执行负责。该情况不需要变更标准，所以 contract_id 无法阻止。

建议：区分不可变工作契约与当前派发实例/世代。提交、审核及其事务写入检查当前有效执行绑定；撤销/替换后拒绝旧执行的写入。保留原责任角色不等于允许所有历史执行继续提交。

测试：`followup_replaced_execution_must_not_submit_or_be_accepted`。

## F2 · P1：上游契约变化后，已完成的下游仍能支撑后续交付

位置：`rust/src/real.rs:4297` 重规划保留、`:4428` valid_result_for_node。

保留逻辑只比较节点自己的 contract_id。B 的 deps 只有 A 的节点 ID；A 换主体/期间后，B 自己的契约不变，所以仍被保留为 DONE。valid_result_for_node 也只核对 B 的契约与完成状态，没有核对 B 结果保存的 dependency_refs 是否仍有效。

复现：A → B → C，A、B 均已自做完成 → af.plan 改 A 的 inputs → A 为 PENDING，B 仍 DONE → C 引用 B 成功 VERIFIED。C 间接使用了已经失效的 A。

建议：重规划、返工、换版共用下游依赖失效规则；只有自身契约与实际依赖结果都仍适用的节点才能保留完成。统一有效结果查询须验证依赖有效性，避免只有待验收结果才检查、已完成结果永远有效。

测试：`followup_replan_must_invalidate_transitive_completed_dependency`。

## F3 · P1：自做结果修订后，引用旧版本的待验收结果仍被接受

位置：`rust/src/real.rs:7041` 自做交付事务、`:4553` verify_dependency_refs。

自做同一节点再次交付会插入新 VERIFIED 版本，但旧版本仍为 VERIFIED。依赖校验核对引用的旧记录自身版本、状态与契约，它们都未改变；没有确认该记录是否仍是当前适用的结果版本。

复现：A1 自做完成 → B 引用 A1 提交 → A2 修正 A 的结果并自做核验 → B 仍引用 A1，却返回 ACCEPTED。原 R5 测试只覆盖“旧结果已经显式 REWORK”，没有覆盖自做修订。

建议：明确节点当前采用的结果版本；修订后对旧结果的适用性和下游引用进行失效/待复核处理。若允许兼容复用旧版，必须有明确核验记录，不能只因旧记录仍保留 VERIFIED 就自动有效。

测试：`followup_self_revision_must_invalidate_pending_downstream`。

## F4 · P1：已确认指标未匹配任务输入主体与期间

位置：`rust/src/task_contract.rs:702` verify_deliverables。

新门禁只按 metric 名称和不同 period 的数量匹配 claim，没有检查声明的 inputs.entity/period/scope。将输入纳入摘要能区分任务，却不能保证提交的数据属于这个任务输入范围。

复现：冻结 STD-LIQUIDITY 节点明确 inputs 为“目标企业 B / 2025 / 合并”，提交本执行中“测试主体 / 2024 / 合并”的 CONFIRMED 指标；提交及主 Agent pass 后返回 ACCEPTED。

建议：对已明确的结构化输入约束校验主体、期间、口径及所需期间集合，复用既有领域检查器。无法解析或未声明的输入不能假装已自动核验；业务解释仍由主 Agent 判断。无需把所有自然语言要求变成自动规则。

测试：`followup_metric_claim_must_match_contract_input_scope`。

## F5 · P1：逐项回应引用的 finding 没有进入结果关联和失效处理

位置：`rust/src/real.rs:4455` 引用检查、`:7063` 自做绑定、`:3055` 需求变更失效。

standardResponses[].findingRefs 是合法且会用于通过指标检查的引用，但持久化时只遍历顶层 findingRefs；仅在逐项回应中提供的 finding 不会绑定 result_id。需求变化按 result_id 失效，因而漏掉这些实际支撑结果的结论。

复现：自做流动性节点，只在 standardResponses 中引用本执行 CONFIRMED finding → VERIFIED → 对该节点 apply_requirement → 旧结果 STALE，但该 finding 仍 CONFIRMED。

建议：所有层级的结果引用统一规范化并持久化；失效按完整结果引用图处理，不要求调用者在两个位置重复填写相同引用。共享结论需区分事实本身失效与某一结果的适用关系失效，避免误伤其他有效结果。

测试：`followup_per_standard_findings_must_participate_in_invalidation`。

## F6 · P1：合法重提复用已有结论时，验收误报缺少指标

位置：`rust/src/real.rs:7262` 结论绑定、`:7495` 验收读结论。

finding 只有单一 result_id，且仅在为空时绑定。第二次提交通过顶层 findingRefs 复用同一份已确认计算结果，提交时能读到 claim，但 finding 仍关联第一次提交；第二次验收按第二个 result_id 查询，无法读取该计算结果。

复现：第一次提交引用已确认流动比率，逐项回应引用真实证据 → 审核前修改文字并第二次提交，仍引用同一 finding → 第二次提交成功 → 验收报“没有对应 claim”。计算结果未失效、未改动，不应要求重新计算或伪造新 finding。

建议：结果保存明确的 finding ID/版本关联，允许多版本结果复用未变化的事实；验收读取结果实际绑定的引用，不能只从 finding.result_id 反查。单纯把 result_id 改绑到最新结果会破坏历史追溯，也不是完整修复。

测试：`followup_resubmission_can_reuse_unchanged_confirmed_findings`。

## F7 · P2：未指定受影响节点的全局需求变更漏掉自做节点

位置：`rust/src/real.rs:2924` 默认 affected 集合。

requested 为空时默认只加入 assignee != main 的节点，再做下游闭包。纯自做任务的集合为空，直接报“没有匹配到需要返工的节点”；混合任务中的独立自做分支也不会被默认纳入。

复现：只有一个自做已完成节点，调用 apply_requirement 更改整个任务的主体和期间、不传 affectedNodes；调用失败，旧结果仍 VERIFIED。

建议：明确空 affectedNodes 的语义。若代表全局变更，应纳入全部业务节点；若要求调用者明确指定，工具契约应直接要求并说明，不能保留“只改专业节点”的旧默认行为。

测试：`followup_scope_wide_requirement_change_must_include_self_work`。

## 架构判断与下一步

已有修复方向正确：当前契约与历史区分、输入纳入内容身份、结果直接关联节点，以及正文/证据存在性检查均有效；本次重跑确认原始 8 个反例全部通过。分工决策补充的兼容性测试也在常规回归中通过。

仍需明确三个不同概念：

1. 工作契约：这个节点要做什么。contract_id 可以按内容稳定复用。
2. 当前执行与当前适用结果：谁仍有权提交、哪个版本仍可供依赖。不能只用契约相同判定。
3. 结果引用关系：一份结果包含或依赖哪些 finding 和上游结果版本。不是 finding.result_id 的一对一反向归属。

建议依次收口执行有效性、结果及依赖失效、统一引用关联，再补输入范围核验与全局需求变更默认语义。上述均属于第二阶段任务/提交/验收及其复核修复，不需要提前实施第三阶段报告组装或多形式交付。

本轮只验证了顺序执行反例，没有用并发压测证明所有检查与写入的原子性；修复时应把执行绑定、最新结果、依赖和交付引用的一致性纳入同一事务或版本条件，避免仅在事务外预读。

## 复现

```sh
python3 docs/validation/2026-11-17/phase-two/review-followup/reproduce.py
```

当前实现预期返回非零，7 条失败断言表达应有行为。脚本临时挂载测试，结束后恢复；如检测到并行修改，仅移除本次挂载，保留其他修改。
