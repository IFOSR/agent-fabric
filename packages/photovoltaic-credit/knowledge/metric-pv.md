<!--@
id: K-MET-PV-01
title: 光伏新增装机容量同比（累计）
kind: metric
authority: A
status: confirmed
roles: [industry-analyst, main]
sourceRef: 国家能源局 全国电力工业统计数据
-->
- 指标：新增装机容量:光伏发电:累计同比
- 单位：percent
- 口径陷阱：「新增」与「累计」不同；集中式与分布式需分列；同比基期需一致。
- 判读：同比转负通常先于价格战恶化出现。

<!--@
id: K-MET-PV-02
title: 集中式与分布式光伏新增装机
kind: metric
authority: A
status: confirmed
roles: [industry-analyst, main]
sourceRef: 国家能源局 全国电力工业统计数据
-->
- 指标：新增装机容量:光伏电站（集中式）/ 分布式光伏
- 单位：万千瓦或 percent（同比）
- 口径陷阱：分布式统计口径（工商业/户用）各省不同，跨省比较需说明。

<!--@
id: K-MET-PV-03
title: 太阳能发电量同比
kind: metric
authority: A
status: confirmed
roles: [industry-analyst, main]
sourceRef: 国家统计局 能源生产情况
-->
- 指标：发电量:太阳能:累计同比
- 单位：percent
- 判读：发电量增速持续低于装机增速，说明利用小时数下降（消纳或资源问题）。

<!--@
id: K-MET-PV-04
title: 弃光率（光伏发电利用率）
kind: metric
authority: A
status: confirmed
roles: [industry-analyst, risk-analyst, main]
sourceRef: 全国新能源消纳监测预警中心
-->
- 公式：弃光率 = 100% − 光伏发电利用率
- 单位：percent
- 口径陷阱：全国值与重点省份值差异很大；「利用率」是官方口径，「弃光率」是折算说法，报告中须注明换算。
- 判读：弃光率上行说明消纳瓶颈，直接影响电站收益与新建项目准入。

<!--@
id: K-MET-PV-05
title: 光伏产品价格与库存
kind: metric
authority: B
status: confirmed
roles: [industry-analyst, financial-analyst, main]
sourceRef: 行业协会/第三方价格指数（整理）
-->
- 指标：多晶硅致密料价格、单晶硅片价格、电池片价格、组件价格、行业库存
- 单位：元/kg、元/片、元/W
- 口径陷阱：含税/不含税、不同尺寸（182/210）、不同技术路线报价不可混比。
- 判读：价格与库存同向上升 = 需求恶化；价格下降而库存下降 = 主动去库。
