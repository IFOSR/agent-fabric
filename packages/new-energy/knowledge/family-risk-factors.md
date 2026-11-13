<!--@
id: K-IND-FAM-01
title: 产业族风险因子词表
kind: method
authority: B
status: confirmed
roles: [industry-analyst, financial-analyst, risk-analyst, main]
sourceRef: harness-credit 行业迁移架构 §8.2（整理）
-->
不同新能源子行业的具体指标不同，但风险因子是共通的。行业插件必须把自身指标映射到下列因子，报告按因子组织结论，而不是按指标罗列：

| 风险因子 | 含义 | 典型观测 |
|---|---|---|
| raw_material_volatility | 原材料价格波动 | 硅料、碳酸锂、正负极材料价格 |
| capacity_utilization | 产能利用率 | 开工率、在手订单覆盖 |
| shipment_growth | 出货/装机增长 | 出货量同比、新增装机同比 |
| inventory_pressure | 库存压力 | 存货周转、组件/电芯库存 |
| technology_obsolescence | 技术迭代 | N 型/BC、固态电池、大容量电芯 |
| policy_dependency | 政策依赖 | 补贴、消纳、准入目录、关税 |
| export_trade_risk | 出口与贸易壁垒 | 海外收入占比、关税、双反 |
| customer_concentration | 客户集中 | 前五大客户占比 |
| supplier_concentration | 供应商集中 | 前五大供应商占比 |
| cashflow_pressure | 现金流压力 | 经营现金流/净利润、自由现金流 |

<!--@
id: K-IND-FAM-02
title: 产业族共性判读原则
kind: method
authority: B
status: confirmed
roles: [industry-analyst, main]
sourceRef: harness-credit 架构文档（整理）
-->
1. **周期位置优先于单期数字**：产能扩张期与出清期的同一指标含义相反。
2. **价格与量的背离必须解释**：量增价减通常是价格战，量价齐跌是需求问题。
3. **政策依赖度决定外部风险**：补贴退坡、消纳红线、关税变化要单列影响路径。
4. **技术迭代期不给长期结论**：只给「当前代际下的竞争位置」。
5. **同业对标必须同口径**：不同技术路线、不同垂直一体化程度的公司不可直接比毛利率。
