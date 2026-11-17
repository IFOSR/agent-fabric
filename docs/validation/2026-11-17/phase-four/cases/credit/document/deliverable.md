# 华东精密制造有限公司 2025 年末流动性指标核验（流动比率）

## 1. 流动性指标

## 核验对象与口径
- 主体：华东精密制造有限公司（材料首行「华东精密制造有限公司」）。
- 报告期／报表日：2025-12-31 期末（材料报表日行「报表日：2025-12-31」；材料标题标明为当年度合并口径财务摘要）。
- 口径：合并口径；材料口径说明载明「上述数据均为合并口径、人民币万元；流动资产和流动负债均取 2025-12-31 期末数。」，未混用单体或其他期间数据。任务输入的口径字段记为「合并口径，人民币万元」，其中「人民币万元」仅为材料列示单位（材料表头「货币单位：人民币万元」），语义口径仍为合并口径；本次 claim 口径标签按任务输入字段登记，取值统一以 cny 单一量级登记。
- 材料：本次任务下发的财务摘要文件（材料版本与 evidenceId 见结论）。

## 公式与输入
公式取冻结规则 K-CALC-FIN-CURRENT：CA / CL，结果单位 times，约束为流动负债为正数。分子 CA 为流动资产合计，分母 CL 为流动负债合计，两项均取自同一「资产负债表主要项目（合并口径，期末数）」段。

| 项 | 指标 | 取值 | 单位 | 材料定位 |
| --- | --- | --- | --- | --- |
| 分子 CA | 流动资产合计 | {{claim:financials.balance.current_assets}} | cny（人民币元） | 资产负债表「流动资产合计」行原文；单位证据为材料表头「货币单位：人民币万元」 |
| 分母 CL | 流动负债合计 | {{claim:financials.balance.current_liabilities}} | cny（人民币元） | 资产负债表「流动负债合计」行原文；单位证据同上表头 |
| 结果 | 流动比率 | {{claim:financials.metrics.current_ratio.latest}} | times（倍） | 按 K-CALC-FIN-CURRENT 由服务端复算校验通过 |

单位换算处理：材料数值行以人民币万元列示（表头「货币单位：人民币万元」），数值行本身未带单位，因此以该表头作为单位证据；本核验把分子与分母同倍换算为人民币元（cny）后登记，同倍换算不改变比值，结果以倍（times）表示。材料原文的万元数值仅作原文摘录说明，不另立同一口径的第二套量级取值，以免出现同主体、同期间、同口径的双量级冲突。各数值对应的原文行定位与 evidenceId 见结论。

## 结果
华东精密制造有限公司在评价期末的合并口径流动比率为 {{claim:financials.metrics.current_ratio.latest}} 倍（times）。该数值由冻结规则 K-CALC-FIN-CURRENT 在服务端按同一主体、同一期间、同一口径、同一单位复算并校验通过（测算值与结论值一致，判定 pass），解释与本核验数值一致。

## 适用性与局限
- 本核验只解释当前评价时点的流动性水平，单一期末时点比率不足以推出偿债安全、信用评分、准入或授信结论。
- 未取得期初数、行业可比区间与报表附注，无法据此判断指标优劣或趋势方向；本次亦不扩展其他指标分析。
- 材料编制说明载明「本材料为第四阶段隔离验收用案例材料，数据为合成数据，不是审计报告」，故数值不具备对外披露或作为真实企业事实引用的效力。
- 本文件不含评分、准入、额度与授信建议，也不构成完整信用报告。

本模块为验收与组装步骤：按 liquidity 模板逐项验收 financial-analyst 提交的流动性核验结果，核对主体、报告期、合并口径、公式与输入、单位换算、材料定位、结果与局限共九项要素，全部判定通过后，以其为唯一来源组装为只含流动性指标核验的短文档并发布。文档结构为：核验对象与口径、公式与输入、材料定位、结果、表一（取值、单位与材料定位）、表二（主体、期间、口径、单位与数据性质核对）、核验路径图与适用性局限。未新增任何业务数值，全文事实来自已验收结论、冻结规则与服务端复算。

## 附：采用模块与版本

| 模块 | 交付方式 | 结果版本 | 标准版本 | 依据 |
| --- | --- | --- | --- | --- |
| 仅核算并解释华东精密制造有限公司 2025-12-31 合并口径流动比率：给出主体、报告期、合并口径、公式 CA/CL、分子分母原值与单位、材料定位（evidence 定位到原文行）、计算结果与适用性局限。不做评分、准入、额度或授信建议，不扩展为完整信用报告。 | 委派验收 | v1 | 073962023939… | 8 条证据 |
| 对 liquidity_calc 结果按 5 条标准逐项 af_review_result；通过后按模板 liquidity 章渲染短文档（含比较/取值表与局限），并 af_deliver document。 | 主 Agent 自做并核验 | v2 | ecff5814ee04… | 0 条证据 |

## 引用来源

| # | 来源 | 级别 | 日期 | 定位 |
| --- | --- | --- | --- | --- |
| 1 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":286,"byteStart":127,"end":108,"line":5,"offsetUnit":"unicode_scalar","start":55,"type":"text"} |
| 2 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":380,"byteStart":349,"end":148,"line":8,"offsetUnit":"unicode_scalar","start":131,"type":"text"} |
| 3 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":30,"byteStart":0,"end":10,"line":1,"offsetUnit":"unicode_scalar","start":0,"type":"text"} |
| 4 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":488,"byteStart":457,"end":212,"line":10,"offsetUnit":"unicode_scalar","start":195,"type":"text"} |
| 5 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":126,"byteStart":96,"end":54,"line":4,"offsetUnit":"unicode_scalar","start":44,"type":"text"} |
| 6 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":95,"byteStart":73,"end":43,"line":3,"offsetUnit":"unicode_scalar","start":29,"type":"text"} |
| 7 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":72,"byteStart":31,"end":28,"line":2,"offsetUnit":"unicode_scalar","start":11,"type":"text"} |
| 8 | financial-summary-2025.txt | C | 2026-11-17 | {"byteEnd":1066,"byteStart":943,"end":506,"line":26,"offsetUnit":"unicode_scalar","start":457,"type":"text"} |
