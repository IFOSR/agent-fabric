<!--@
id: K-MET-FIN-01
title: 资产负债率
kind: metric
authority: A
status: confirmed
roles: [financial-analyst, main, risk-analyst]
sourceRef: 企业会计准则 / 合并资产负债表
-->
- 公式：负债总额 ÷ 资产总额 × 100%
- 单位：ratio（0–1）或百分比，报告内必须统一
- 口径陷阱：合并口径与母公司单体口径不可混用；含永续债、明股实债时需要说明调整口径。
- 复算要求：给出分子与分母原值，任何第三方可复算。

<!--@
id: K-MET-FIN-02
title: 流动比率与速动比率
kind: metric
authority: A
status: confirmed
roles: [financial-analyst, main]
sourceRef: 企业会计准则合并资产负债表
-->
- 流动比率 = 流动资产 ÷ 流动负债
- 速动比率 = （流动资产 − 存货）÷ 流动负债
- 口径陷阱：需区分受限货币资金；存货占比高的行业速动比率更关键。

<!--@
id: K-MET-FIN-03
title: 盈利质量三件套
kind: metric
authority: A
status: confirmed
roles: [financial-analyst, main]
sourceRef: 合并利润表 / 合并现金流量表
-->
- 净利率 = 净利润 ÷ 营业收入
- 扣非归母净利率 = 扣除非经常性损益后的归母净利润 ÷ 营业收入
- 经营现金流/净利润 = 经营活动现金流量净额 ÷ 净利润
- 口径陷阱：区分归母净利润与合并净利润；经营现金流长期显著低于净利润（比值 < 1）必须给出解释（应收、存货、票据结算）。

<!--@
id: K-MET-FIN-04
title: EBITDA 利润率与利息保障倍数
kind: metric
authority: B
status: confirmed
roles: [financial-analyst, main]
sourceRef: 银行信贷评估通用口径
-->
- EBITDA 利润率 = （利润总额 + 利息支出 + 折旧摊销）÷ 营业收入
- 利息保障倍数 = EBIT ÷ 利息支出（利润口径）；现金流口径 = 经营活动现金流 ÷ 利息支出
- 口径陷阱：费用化利息与现金实际付息口径不可混用；亏损年份仍计算并展示负的利润口径利息保障倍数，解释为利润不覆盖利息，同时补充现金流口径。
- 说明：具体计算细则以银行确认的规则文件为准（本条为整理口径，判定用 B 级规则）。

<!--@
id: K-MET-FIN-05
title: 收入增长率与口径变化
kind: metric
authority: A
status: confirmed
roles: [financial-analyst, main]
sourceRef: 合并利润表
-->
- 收入增长率 =（本期营业收入 − 上期）÷ 上期
- 口径陷阱：并购、并表范围变化、会计政策变更必须单列说明，否则趋势判断失真。
- 金额单位必须统一（元/千元/万元/亿元）并在报告中注明换算。
