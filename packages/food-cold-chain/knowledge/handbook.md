<!--@
{
  "kind": "policy",
  "authority": "B",
  "status": "confirmed",
  "roles": [
    "all"
  ],
  "id": "K-COLD-METHOD",
  "title": "委托验收条件与证据边界",
  "sourceRef": "合成演示委托书 §2 / 2026-11-13"
}
-->
最高记录温度不得超过演示委托条件 8°C。本条件为构建测试用合成材料，并非法律或行业强制标准；不得替代主管部门标准。核对任务适用范围和日期后由用户确认。保留原始记录、检测对象、测量单位与定位，缺失不得默认合格。

<!--@
{
  "id": "K-AF-BUILD-FOOD-COLD-CHAIN",
  "title": "领域包构建及报告引用契约",
  "kind": "meta",
  "roles": [
    "all"
  ],
  "authority": "C",
  "status": "confirmed",
  "sourceRef": "intake.json SHA-256:db82c6d4f1b4e5757bd5936a1a94bfd664f0dce2278f0f7ae176194f0b976fac / 构建规范 1.1"
}
-->
构建记录不表示机构批准。以下契约随任务 revision 冻结：
```json
{
  "provenance": {
    "specVersion": "1.1",
    "id": "food-cold-chain",
    "packageVersion": "0.2.0",
    "intakeDigest": "db82c6d4f1b4e5757bd5936a1a94bfd664f0dce2278f0f7ae176194f0b976fac",
    "previousIntakeDigest": "ef2be3fe29200c7572c2da42248dfce99487eff768845044acd5731c9e969730",
    "knowledge": [
      {
        "id": "K-COLD-METHOD",
        "sourceRef": "合成演示委托书 §2 / 2026-11-13",
        "contentDigest": "04820bc0b666d68786a6a309d486e69aa3298f61f8f867fbab3837f67a3491cb",
        "reviewedBy": null,
        "status": "confirmed"
      }
    ],
    "rules": [
      {
        "id": "R-FOOD-COLD-CHAIN",
        "sourceRef": "K-COLD-METHOD",
        "contentDigest": "a11417a0cf308062490025c31a56678d893ee1d18dfb33389ce62cc131687b17",
        "reviewedBy": null,
        "status": "confirmed"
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
    "coldchain.temperature.max": {
      "entity": true,
      "period": true,
      "scope": true,
      "unit": true,
      "evidence": true
    }
  }
}
```
