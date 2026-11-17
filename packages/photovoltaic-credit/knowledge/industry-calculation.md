<!--@
id: K-PV-IND-CALC
title: 行业七指标的数据映射与派生计算
kind: method
authority: B
status: confirmed
roles: [main, industry-analyst, financial-analyst, risk-analyst]
sourceRef: to-殷总补充得分2.xlsx / Sheet1 行3—9；同比及互补比例为数学方法，原始数据以当前任务发布机构统计为准
-->
本条确认计算方法，不确认原始评分阈值或银行准入授权。规则试算仍遵守 K-PV-REF-INDUSTRY 的 pending 状态、严格端点和版本边界。

| 输入 | 派生指标 | 计算规则 |
|---|---|---|
| 本期、上年同期全国光伏新增装机，GW | industry.metrics.new_installed_capacity_pv_yoy | K-CALC-PV-IND-PV-YOY |
| 本期、上年同期集中式光伏新增装机，GW | industry.metrics.new_installed_capacity_power_station_yoy | K-CALC-PV-IND-STATION-YOY |
| 本期、上年同期分布式光伏新增装机，GW | industry.metrics.new_installed_capacity_distributed_pv_yoy | K-CALC-PV-IND-DISTRIBUTED-YOY |
| 本期、上年同期太阳能发电量，亿千瓦时 | industry.metrics.solar_power_generation_yoy | K-CALC-PV-IND-GENERATION-YOY |
| 本期、上年同期太阳能电源投资完成额，元 | industry.metrics.solar_power_investment_completed_yoy | K-CALC-PV-IND-INVESTMENT-YOY |
| 全国光伏发电利用率，百分数 | industry.metrics.national_pv_curtailment_rate | K-CALC-PV-IND-CURTAILMENT |

同比=(本期/上年同期−1)×100。本期及上年同期原值分别使用 industry.raw 下的指标和 prior_ 指标；两者 period 都绑定当前分析期，statement/quote 注明各自实际统计区间。例如分析全年同比不能拿上年上半年作基期。实体均为同一统计区域，scope 明确发布机构、统计覆盖和交流/直流侧；国家能源局全口径发电量与统计局规模以上电厂口径不能混用。集中式“新增装机同比”不能用“累计装机容量同比”替代。

装机单位换算：一亿千瓦=一百GW，一万千瓦=百分之一GW。必须在摘录中保留实际单位，不能自行把转换结果写进quote；原文与标准单位的转换由服务端核验。发电量一万亿千瓦时=一万“亿千瓦时”，不得混用功率GW与电量GWh。

发布机构同时直接披露同比时，保存直接披露值和复算值，说明舍入、统计调整及基期可比差异；不得静默用一者覆盖另一者。两个原值已齐全时，不得以“未直接发布同比”为无法计算理由。基期为零、统计范围改变、前后机构不同或只有四舍五入后的概数时，说明局限；估算不能冒充精确值。

弃光率=100−利用率，只有发布机构的光伏发电利用率与弃光率采用相同分母/地域/期间且互补时适用。设备利用小时、制造产能利用率不是这个指标。SPI月度均值必须取得原始指数序列及发布方平均方法，不拿组件价格/其他指数替代。完整七指标及扣分都可核对后，仍须明确评分权重、累计方式及银行有效版本，才可形成正式行业分数。


### 显式来源期间（package 1.4 起的试点）

`K-CALC-REVENUE-GROWTH` 和五项 `K-CALC-PV-IND-*-YOY` 采用 `params.periodContract.version=2`。`period` 仍是分析期间；每个原值另填真实 `sourcePeriod`。例如分析 2025 年收入同比：R 为 `period=2025,sourcePeriod=2025`，P 为 `period=2025,sourcePeriod=2024`。半年/季度必须同区间比较，如 `2025-H1` 对 `2024-H1`。不得通过改写摘录或来源期间凑齐输入。其他公式和旧冻结任务未声明 v2 时继续沿用原有期间契约。

单位位于表头时，原值的 `unitEvidence={evidenceId,quote}` 必须引用同一材料快照里的真实表头证据，并加入 `evidenceRefs`。数值行 `quote` 保持连续原文，不追加虚构单位。用 `af_knowledge_read(kind="contracts")` 阅读本任务冻结方法、输入单位、期间角色和履约引用。
