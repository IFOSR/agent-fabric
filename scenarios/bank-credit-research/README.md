# 信贷研究场景（bank-credit-research）

单人使用：客户经理提交标的材料，主 Agent 拆解需求、组织专业子 Agent 做公开信息调查，
汇总成报告初稿；不包含多人审批/归档流程。

## 报告 part

| key | 章节 | 默认执行者 |
|---|---|---|
| subject | 标的主体与股权治理 | company-analyst |
| industry | 行业与竞争格局 | industry-analyst |
| operations | 经营与商业模式 | operations-analyst |
| financial | 财务质量与偿债能力 | financial-analyst |
| risk | 风险、舆情与合规 | risk-analyst |
| sensitivity | 五项定量敏感性 | financial-analyst |
| recommendation | 授信建议与风险缓释 | credit-generalist |
| missing | 决策闭环与适用范围 | credit-generalist |

## Agent 配置与兜底

- 角色与工具在 `scenario.yaml` 声明，服务端 `policies.roleTools` 做第二层白名单；
- 删除某个角色、缩小工具范围或触达并行上限，委派会失败；
- 无匹配角色的领域内工作交给 `credit-generalist`；它同时承担 recommendation 与 missing 模块，不替代其余模块指定的专业角色。主 Agent 仅负责协调、验收及汇总。
- 发布构建前检查包依赖和资产冲突、模块/标准/角色绑定、技能授权，以及领域样例回放。
- 新增角色需在 `scenario.yaml` 与服务端 roleTools 中登记，并纳入构建校验。

## 检索与证据

- `af.web_search` 找线索，`af.web_fetch` 读原文并产生 evidenceId（URL + 行号 + 原文）；
- 检索/抓取不设次数预算；支持缓存、搜索分页与长文档分页读取，按证据覆盖验收要求；
- 同一 URL + 同内容复用同一 `web_source` 版本；
- 一手来源优先：年报/公告/交易所/监管 > 官网 > 财经媒体 > 研究/新闻；
- 检索摘要不能直接当证据，重要结论尽量交叉核对。

## 样例材料

`samples/授信申请说明.md` 是**演示用申请材料**（80 亿元、3 年、拟信用为设定参数）；
`samples/2024年年度报告主要数据摘要.md` 摘自宁德时代 2024 年年度报告公开页面，
关键数字仍需与公开原文核对。外部行业/新闻/风险信息由 Agent 实时检索，不预置。
