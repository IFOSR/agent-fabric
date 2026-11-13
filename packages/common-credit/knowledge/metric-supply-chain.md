<!--@
id: K-MET-SC-01
title: 前五大供应商集中度
kind: metric
authority: A
status: confirmed
roles: [risk-analyst, main]
sourceRef: 年报「主要供应商情况」披露
-->
- 公式：前五名供应商合计采购额 ÷ 年度采购总额
- 口径陷阱：年报常以「占采购总额比例」披露；未披露采购总额时只能给区间或标注不可得。
- 判读：单一供应商依赖需要看是否同时存在议价权下降、账期拉长、替代难度。

<!--@
id: K-MET-SC-02
title: 应付账款周转天数
kind: metric
authority: B
status: confirmed
roles: [financial-analyst, risk-analyst, main]
sourceRef: 银行供应链评估口径（整理）
-->
- 公式：平均应付账款 ÷ 营业成本 × 365
- 判读：周转天数持续拉长说明对上游账期占用增强，短期有利现金流，但可能反映付款能力或供应商关系紧张。
- 口径陷阱：票据结算（应付票据）是否并入应付账款需统一，否则同业不可比。

<!--@
id: K-MET-SC-03
title: 物流及履约成本占比
kind: metric
authority: B
status: confirmed
roles: [financial-analyst, main]
sourceRef: 年报「营业成本构成」履约成本项目（代理口径）
-->
- 公式：运输/仓储/质保等履约成本 ÷ 营业成本
- 口径陷阱：多数年报不单独披露物流成本，只能用「履约成本」作为代理口径，必须在报告中说明代理关系。
- 判读：占比连续上升说明海外交付、运费或质保压力侵蚀毛利。
