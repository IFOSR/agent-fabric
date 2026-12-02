<!--@
id: K-PV-SCORE-COMPLETENESS
title: 光伏评分、准入与额度的完整性
kind: rule
authority: B
status: confirmed
roles: [main, financial-analyst, industry-analyst, risk-analyst, credit-generalist]
sourceRef: IFOSR/credit-agent@24f13cea44b12216e359092ed28420886bae7cc5 的三份原始Excel；口径以 method/credit-method.yaml 为准
-->
已取得三份规则原件并保存在 sources，SHA-256 和仓库 commit 在 sources/inventory.json。行业 25、经营 25、财务 30、信用 10、供应链 10 的权重来自模型框架 H3:H7；I 列示例得分不得迁移。完整原件条款按 K-PV-REF-* 知识项读取，执行分段计算用 rules/reference-score.yaml。

## 已收敛的口径

此前本文件记录“原件 70/85/86 与源码 75/90 冲突”。该冲突已由用户于 2026-12-01 裁定：**采用标准报告的 75/90 分级**。原件 70/85/86 作为历史口径保留在 `method/credit-method.yaml` 的 `superseded` 中，仅用于审计追溯，不作为执行依据。运行期不得再出现第二套分数线。

| 项目 | 结论 |
|---|---|
| 准入分级 | ≥90 优先；75–90 有条件；≤75 不通过 |
| 维度汇总 | 维度得分 = 满分 − 已定义扣分；总分 = 五维之和 |
| 硬门槛 | 审批前置条件/风控底线，不否决评分与分级 |
| 缺项 | 标记 partial，不记零扣分、不折算满分；报告列出缺口 |

## 仍需取证而非改口径的部分

| 模块 | 仍需确认/获取 |
|---|---|
| 行业 | 同期七项原始统计；阈值端点等号归属 |
| 财务 | 未定义区间端点、部分周转率百分号、增长率负基值、事件累计/互斥 |
| 经营 | 同期可比样本、同分处理、完整收入权重；不能无排名给满分 |
| 信用 | 授权征信、时点、主体范围及缺项处理，不能无记录给满分 |
| 供应链 | 同期集中度数据、缓释条件 |
| 额度 | 行业/规模分类、标准适用时点、C/M 定义及授权 |

逐项计算出的扣分经规则核验后进入维度汇总；未定义端点返回 not_evaluable 并按 partial 登记。缺征信、排名或行业数据时该维度标 partial，并在报告列出缺口，不得表述为无风险。

Dm 与 Di 均是行业参数，不是借款企业自身的比率。C/M 原件未定义，禁止静默默认 1。仅在任务冻结公式 `inputSources` 明确允许时，可显式登记 C=M=1 作为理论测算假设；这不代表银行正式额度参数获批。
