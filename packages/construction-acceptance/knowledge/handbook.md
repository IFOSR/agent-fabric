<!--@
{
  "kind": "policy",
  "authority": "B",
  "status": "pending",
  "roles": [
    "all"
  ],
  "id": "K-BUILD-METHOD",
  "title": "委托验收条件与证据边界",
  "sourceRef": "合成演示委托书 §2 / 2026-11-13"
}
-->
演示委托约定关键缺陷数应为零。本条件为构建测试用合成材料，并非法律或行业强制标准；不得替代主管部门标准。核对任务适用范围和日期后由用户确认。保留原始记录、检测对象、测量单位与定位，缺失不得默认合格。

<!--@
{
  "id": "K-AF-BUILD-CONSTRUCTION-ACCEPTANCE",
  "title": "领域包构建及报告引用契约",
  "kind": "meta",
  "roles": [
    "all"
  ],
  "authority": "C",
  "status": "pending",
  "sourceRef": "intake.json SHA-256:c3f362115e065c7d3f2f1f23c3140a413c407de02e1a1772e05fc7f89c3f5bb0 / 构建规范 1.1"
}
-->
构建记录不表示机构批准。以下契约随任务 revision 冻结：
```json
{
  "provenance": {
    "specVersion": "1.1",
    "id": "construction-acceptance",
    "packageVersion": "0.2.0",
    "intakeDigest": "c3f362115e065c7d3f2f1f23c3140a413c407de02e1a1772e05fc7f89c3f5bb0",
    "previousIntakeDigest": "797c47f61a8769abc3ab2fdbb5bb5d1a7337913801dc4615b3db73ad6d628fd0",
    "knowledge": [
      {
        "id": "K-BUILD-METHOD",
        "sourceRef": "合成演示委托书 §2 / 2026-11-13",
        "contentDigest": "9f339c6965a23ef17e854390accfbc3dd4bfac87e0fbee2e140cafeac40d755e",
        "reviewedBy": null,
        "status": "pending"
      }
    ],
    "rules": [
      {
        "id": "R-CONSTRUCTION-ACCEPTANCE",
        "sourceRef": "K-BUILD-METHOD",
        "contentDigest": "a49e035cb295e35be0fa86cb0769aa03118205bbd17a1d3876f59f7468cd6365",
        "reviewedBy": null,
        "status": "pending"
      }
    ]
  },
  "reportContract": {
    "entity": true,
    "period": true,
    "scope": true,
    "unit": true,
    "evidence": true,
    "gap": true,
    "referenceSyntax": "metric@period#scope!findingId"
  },
  "requiredTables": {
    "assessment": {
      "指标、证据与履约评价": [
        "指标",
        "主体",
        "期间",
        "范围",
        "数值",
        "单位",
        "证据",
        "规则判定",
        "判断影响"
      ]
    }
  },
  "metricContracts": {
    "construction.defects.critical": {
      "entity": true,
      "period": true,
      "scope": true,
      "unit": true,
      "evidence": true
    }
  }
}
```
