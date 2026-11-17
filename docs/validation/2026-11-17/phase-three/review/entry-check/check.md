# 第四阶段启动前定向核对

日期：2026-11-17。本次仅核对 T9/T10，未开展新一轮全量审查。

> 复核后状态：T9 剩余漏洞已修复（类型化白名单 + 出处约束），T10 回归保持通过。修复见 [../resolution.md](../resolution.md)，修复后输出见 [probe-results-fixed.txt](probe-results-fixed.txt)，重新验收见 [../../acceptance.md](../../acceptance.md)。

结果：依赖不等于内容覆盖、纯数字白名单拒绝两项回归通过；新增业务语句白名单反例失败。当前全量日志记录281 passed，本次没有重跑全量。

P1：T9尚未完全关闭。`rust/src/delivery.rs` 的 validate_allowed_literals 只拒绝纯数字，包含任意非数字字符的业务语句仍可作为白名单；conflicting_numbers 随后整段豁免。

复现：已确认流动比率1.21，content.body为“流动比率为 999。”，allowedLiterals=[“流动比率为 999”]。自做核验和文档组装均成功，错误数值999进入文档。这不需要修改任何证据或已确认claim。

建议：白名单使用明确的字面量类型及证据定位，验证允许的日期/标识格式和实际出处；业务值与业务判断不能通过调用方自由文本获豁免。也应拒绝百分号、单位、正负号等包装的业务数值；不要仅扩大字符黑名单。此项仍属第三阶段修复，不新增阶段。

第四阶段案例选择、材料准备和隔离环境搭建可以开始；正式从零验收前应关闭此门禁并固定基线。修复记录 resolution.md 的 T5 旧描述已在复核修复中统一为“依赖关系不作为内容覆盖豁免”。

证据：[测试输出](probe-results.txt)、[反例源码](probes.rs)。复现：`python3 docs/validation/2026-11-17/phase-three/review/entry-check/reproduce.py`。

临时测试挂载已移除；本次未修改业务实现、运行服务或日常数据库。
