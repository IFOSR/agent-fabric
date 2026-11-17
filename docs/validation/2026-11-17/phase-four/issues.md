# 第四阶段问题与修复回归

本阶段不把“测试通过”当作业务内容正确。以下问题均在真实案例或常规回归中暴露，修复后重新执行受影响场景。

## P4-1 claim 占位符泄漏到最终文档

- 现象：信贷文档首轮模块正文写了 `{{claim:...}}`，验收通过后组装文档仍显示占位符，未替换为已核验数值。
- 原因：占位符只在旧 `report_render` 路径替换；模块 `content` 作为最终发布载荷直接进入组装。
- 修复：`report::render_claim_text` 在模块提交/自做核验时解析 `content` 中的 claim 占位符；无法解析的占位符直接拒绝，不写入结果。`af.deliver` 的 answer 文本同样解析。
- 回归：`module_claim_placeholders_resolve_before_publication`；信贷文档 v2/v3 均不再出现 `{{claim:`。
- 证据：[cases/credit/document](cases/credit/document/)（首轮问题）、[cases/credit/document-v3](cases/credit/document-v3/)（修复后）。

## P4-2 温度单位显示为 `9.1celsius`

- 现象：冷链文档把服务端 claim 的 `unit=celsius` 直接拼成 `9.1celsius`。
- 原因：`display_number` 的未知单位回退没有人类可读映射。
- 修复：`report::display_number` 将 `celsius/°C/摄氏度` 显示为 `°C`；未知英文单位保留空格，中文单位不额外加空格。
- 回归：`report::tests::readable_units_do_not_turn_coverage_ratios_into_percentages` 增加 `9.1°C` 与 `widgets` 断言。
- 证据：[cases/food/document-v3/deliverable.md](cases/food/document-v3/deliverable.md)。

## P4-3 文档可只写“已核实”而省略指标数值

- 现象：冷链文档 v2 正文只写“最高记录温度由服务端规则复算确认”，没有写出 9.1°C；主 Agent 审核仍接受。信贷文档 v2 也没有重复 CA/CL 原值。
- 原因：交付门禁检查了指标 claim 是否存在，但没有检查文档正文是否出现该指标值。
- 修复：`verify_document_metric_values` 在文档组装后，对每个被采用模块标准要求的指标，检查组装文本是否包含 claim 数值（原始数值或显示值）；只引用 claim 编号、只写“已核实”会被拒绝。
- 回归：`document_must_include_required_metric_value`。
- 重验：信贷文档 v3 明确写出 CA=1,210,000,000 元、CL=1,000,000,000 元、1.21 倍；冷链文档 v3 写出 9.1°C。
- 残余：该检查只能验证“标准指标值是否存在”，不能证明所有输入原值、解释方向或专业判断正确；这些仍由主 Agent 逐项验收。

## P4-4 构建收窄模块范围时丢失章节证据绑定

- 现象：为冷链新增 `build.yaml` 后，全量回归中构建后的 `assessment` 章节丢失 `bindFindings`/`requiredTables`，缺材料规则不再产生 `not_evaluable`。
- 原因：`domain/build.rs` 用模块模板重建 `delivery.sections` 时只保留 key/title/roles，覆盖了包原有的证据绑定。
- 修复：按 section key 合并原绑定，只覆盖模块范围相关的 title/roles/required；保留 finding 前缀、必需表格/标题。
- 回归：全量测试 + `phase_one` 生成行业测试；`formula_conflict...`、`open_issue...` 继续通过。

## P4-5 冷链缺少可执行的构建契约

- 现象：冷链包有 obligations/rules，但没有 `build.yaml`，新版 `moduleId` 契约无法绑定；若只靠任务内联标准，会绕开冻结构建。
- 修复：新增 `packages/food-cold-chain/build.yaml`，只保留 `assessment` 模块，引用 `K-COLD-METHOD`、`R-FOOD-COLD-CHAIN`、`OB-FOOD-COLD-CHAIN`；`package.yaml` 声明 `build`。
- 实验确认：为通过构建要求，冷链演示知识/规则状态标为 `confirmed`，并保留“合成演示条件、非法律/行业标准”的文字。该确认仅用于隔离验收，不构成机构批准。
- 说明：`build-manifest.json` 是旧版 provenance 文件，不参与新版运行时构建；本阶段以场景 revision、`build.effectiveDigest` 和包文件哈希为基线，未把旧 manifest 当作有效构建记录。
- 回归：`--domain-lint=food-cold-chain` 通过；`domain::build::tests` 全绿。

## P4-6 旧测试对“构建契约替代 meta 知识”的假设

- 现象：冷链有了结构化构建后，`K-AF-BUILD-FOOD-COLD-CHAIN` meta 知识不再进入有效上下文，旧测试按固定数量读取失败；确认规则后 `policyPending`/`decisionBoundary` 也变化。
- 处理：测试改为：有 `build_report` 时验证构建模块与 `build.instructions`，无构建时保留旧 meta 读取；`policyPending` 和决策边界按实际规则状态断言；gap 章节只在有效交付声明时发送。
- 说明：这是测试假设更新，不是放宽业务校验；全量 293 项仍通过。

## P4-7 真实案例暴露的审核宽松

- 现象：冷链文档 v2 数值缺失、信贷文档 v2 CA/CL 原值缺失，均被主 Agent 接受；这是审核判断不足，不是服务端绕过。
- 处理：P4-3 增加确定性数值存在检查；v2 不作为最终验收证据，重跑 v3。冷链 v2 的缺失值由人工验收拒绝；信贷 v3 重跑后包含完整原值。
- 残余：解释方向、专业含义仍由主 Agent 判断，无法完全自动化。

## P4-8 基线尚未提交

- 代码 HEAD 为 `f3594a9...`，工作区仍有 119 个未提交文件；本阶段只能给出候选基线。
- 正式冻结前必须提交、重跑 `rust-tests`/两个浏览器验收/领域 lint，并更新 [baseline.md](baseline.md) 的 HEAD 与哈希。
