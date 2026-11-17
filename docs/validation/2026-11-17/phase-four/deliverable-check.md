# 交付物核对表

核对对象：第四阶段真实案例的最终交付。文件位于 `cases/<domain>/<form>/`，快照与浏览器记录同目录。

## 1. 信贷限定案例

### C1 问答

- [x] 主体：华东精密制造有限公司；期间：2025-12-31；口径：合并口径。
- [x] 数值：流动比率 **1.21 倍**；分子 CA=121,000.00 万元；分母 CL=100,000.00 万元。
- [x] 单位与来源：人民币万元；材料行号和 evidenceId 可回溯。
- [x] 未扩展为评分、准入、授信；未生成报告 artifact。
- 证据：[case.json](cases/credit/answer/case.json)、[snapshot](cases/credit/answer/snapshot-final.json)。

### C2 单指标计算

- [x] 采用 `liquidity` 模块；合同 `ct_13e8d7835711d9e177ee`。
- [x] 公式 K-CALC-FIN-CURRENT（CA/CL）、输入、复算、单位、局限齐全。
- [x] 自做核验记录为 `self_verify`，不冒充独立审核；无报告 artifact。
- 证据：[case.json](cases/credit/calculation/case.json)。

### C3 材料检查

- [x] 逐项检查主体、期间、口径、单位、资产负债表项目、明细完整性与鉴证状态。
- [x] 未补造缺失数据；无报告 artifact。
- 证据：[case.json](cases/credit/material-check/case.json)。

### C4 文档（最终）

- [x] 模块：`liquidity`，合同 `ct_03e0568331f903d2b290`；`financial-analyst` 提交，主 Agent 逐项验收后组装。
- [x] 正文列出 CA=1,210,000,000.00 元、CL=1,000,000,000.00 元、CA/CL=**1.21 倍**。
- [x] 主体、2025-12-31、合并口径、人民币单位、材料定位、局限和边界声明齐全。
- [x] 采用版本：结果 v1、标准摘要 `469cc2ba952d…`、7 条证据。
- [x] Markdown 与 PDF 均可下载；PDF 头为 `%PDF-`。
- [x] 已由用户确认，completion 状态 `DELIVERED`；确认不改变文件 digest。
- 文件哈希已列入 [SHA256SUMS.txt](SHA256SUMS.txt)；当前文件：
  - `deliverable.md` `1e044a825a5a7a5d0278e9208ffc82ecb87449c32ac35a22d8bfa957c44c1958`
  - `deliverable.pdf` `98c26440064b51c382c2887634ab0ec5196f82c1c7acb3d5f8115e440bcc4944`
- 证据：[case.json](cases/credit/document-v3/case.json)、[deliverable.md](cases/credit/document-v3/deliverable.md)。

## 2. 非信贷冷链案例

### F1 材料检查

- [x] 记录编号 CC-2026-1110-01、委托方、收货方、运输日期、测量位置、单位明确。
- [x] 最高温度 **9.1°C**；规则 R-FOOD-COLD-CHAIN 判定 **超限/fail**；列出 8.4、8.8 等越限读数和缺失材料。
- [x] 明确 8°C 仅为合成演示条件，不替代主管部门标准；无报告 artifact。
- 证据：[case.json](cases/food/material-check/case.json)。

### F2 委派材料检查

- [x] `domain-reviewer` 提交，结果 `ACCEPTED`/`DELEGATED`；主 Agent 另设验收/交付节点。
- [x] 交付形式仍为 `material_check`，未生成报告。
- [x] 检查项含最高温度定位、规则 fail、材料缺口。
- 证据：[case.json](cases/food/material-check-delegated/case.json)。

### F3 文档

- [x] 正文写出最高温度 **9.1°C**，规则 R-FOOD-COLD-CHAIN 判定 fail，缺失材料逐项列出。
- [x] 主体、日期、范围、证据定位、单位说明齐全。
- [x] 采用模块 v1、标准摘要 `452eb5c36cd5…`、4 条证据；Markdown/PDF 可下载。
- [x] 用户确认后 `DELIVERED`；PDF 头为 `%PDF-`。
- [x] 正文未出现信用评分、授信、准入等信贷文案；未出现冷链规则/文案混入信贷文档。
- 文件哈希：
  - `deliverable.md` `7e04181f391b96ca7e2a02b66965d0e81efd582b210ea162808ba7029c41db19`
  - `deliverable.pdf` `4913528beee90f3d42af1143c64a9e23b1129aa03043aac9084bbcb200e9126b`
- 证据：[case.json](cases/food/document-v3/case.json)、[deliverable.md](cases/food/document-v3/deliverable.md)。

## 3. 跨领域隔离

- 信贷交付仅含流动比率，未出现“冷链/车厢/温度”。
- 冷链交付仅含运输温度验收，未出现“信用/授信/评分/准入”。
- 两个服务使用不同数据目录、端口、领域 revision；核心代码未按领域名称分支。
- 证据：[credit-domain.json](env/credit-domain.json)、[food-domain.json](env/food-domain.json)。

## 4. 未通过人工核对或明确限制

- 冷链文档 F3 正文没有重复写出阈值数字 `8`，只写“K-COLD-METHOD 演示委托条件原文阈值”并给出规则 fail；规则编号和来源可追溯。该限制已记录。
- 信贷文档 C4 的模型耗时 858 秒，包含一次因 CA/CL 双单位冲突触发的返工；不能作为无返工性能数据。
- 食品文档 v2 因正文缺少 9.1 数值被人工拒绝，未作为最终交付；v3 重做后通过。
