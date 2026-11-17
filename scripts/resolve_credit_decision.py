#!/usr/bin/env python3
"""Resolve a credit case under the explicit conservative hard-gate policy."""
import argparse
import json
from decimal import Decimal
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CASE = {
    "entity": "隆基绿能科技股份有限公司",
    "period": "2025",
    "interestCoverageInputs": {
        "2024": {"profitBeforeTaxCny": "-10205897803.72", "interestExpenseCny": "845699084.95"},
        "2025": {"profitBeforeTaxCny": "-7561633667.41", "interestExpenseCny": "988119415.61"},
    },
    "operatingCashFlowCny": {
        "2023": "8117363683.48",
        "2024": "-4724978931.84",
        "2025": "4359382755.77",
    },
    "limitInputs": {
        "L0": "99092656484.29",
        "EQU": "54710952324.00",
        "NA": "47064961957.18",
        "Dm": "0.185918130112303",
        "Di": "0.288689867440471",
        "C": "1",
        "M": "1",
    },
    "source": {
        "annualReport": "隆基绿能科技股份有限公司2025年年度报告，巨潮资讯，2026-04-29，合并报表及财务摘要",
        "annualReportUrl": "https://static.cninfo.com.cn/finalpage/2026-04-29/1225251647.PDF",
        "annualReportPages": [8, 121, 124],
        "domainRule": "photovoltaic-credit K-POL-PV-B02、K-CALC-FIN-INTEREST、K-CALC-PV-LIMIT",
    },
}


def resolve(case):
    threshold = Decimal("1.5")
    interest_coverage = {}
    for year, values in case["interestCoverageInputs"].items():
        profit = Decimal(values["profitBeforeTaxCny"])
        interest = Decimal(values["interestExpenseCny"])
        if interest <= 0:
            raise ValueError(f"{year} 年利息费用必须大于零")
        interest_coverage[year] = (profit + interest) / interest
    interest_failures = [year for year, value in interest_coverage.items() if value < threshold]
    cfo_failures = [
        year for year, value in case["operatingCashFlowCny"].items()
        if Decimal(value) <= 0
    ]
    p = {key: Decimal(value) for key, value in case["limitInputs"].items()}
    theoretical = (
        (p["Dm"] / (Decimal(1) - p["Dm"]) - p["L0"] / p["EQU"])
        * p["NA"] + p["L0"]
    ) * p["Di"] * p["C"] * p["M"]
    hard_gate_failed = bool(interest_failures or cfo_failures)
    return {
        "entity": case["entity"],
        "period": case["period"],
        "method": "hard_gate_precedes_weighted_score",
        "decisionScope": "本次新增授信的审慎分析建议；不是银行审批或已授权政策声明",
        "interestCoverageThreshold": "1.5",
        "interestCoverage": {year: str(value.quantize(Decimal("0.0001"))) for year, value in interest_coverage.items()},
        "interestCoverageInputs": case["interestCoverageInputs"],
        "interestCoverageFailedYears": interest_failures,
        "operatingCashFlowRequiredYears": sorted(case["operatingCashFlowCny"]),
        "operatingCashFlowFailedYears": cfo_failures,
        "operatingCashFlowCny": case["operatingCashFlowCny"],
        "admission": "拒绝新增授信" if hard_gate_failed else "通过硬门槛",
        "approvedIncrementalLimitCny": "0" if hard_gate_failed else str(theoretical.quantize(Decimal("0.01"))),
        "theoreticalLimitBeforeHardGatesCny": str(theoretical.quantize(Decimal("0.01"))),
        "limitParameters": {key: str(value) for key, value in p.items()},
        "limitAssumptions": [
            "C=M=1 是本次理论上限基准情景的分析假设；领域包通用规则禁止在缺少授权时将其作为正式额度参数",
            "Dm/Di 使用光伏包大中制造业行业标准；NA=所有者权益-长期待摊费用-无形资产-递延所得税资产",
        ],
        "source": case.get("source", {}),
    }


def render_report(result):
    cfo = result["operatingCashFlowCny"]
    inputs = result["limitParameters"]
    yuan = lambda value: f"{Decimal(value) / Decimal('100000000'):.4f} 亿元"
    rows = "\n".join(
        f"| {year} | {value} | {yuan(value)} | {'不满足（非正）' if year in result['operatingCashFlowFailedYears'] else '满足（正）'} |"
        for year, value in cfo.items()
    )
    return f'''# 隆基绿能科技股份有限公司新增授信审慎评审结论

**评审期间：** 2025 年度（使用 2023—2025 三个完整年度现金流）  
**结论：拒绝新增授信；本次新增可批额度为 0 元。**

本结论按用户授权采用的审慎分析口径形成：明确的偿债硬门槛优先于参考报告的加权评分。该结论是本次分析建议，不代表银行已批准或替代银行审批。

## 决策依据

领域材料列明的偿债底线为利息保障倍数不低于 1.5 倍、经营现金流持续为正。按合并口径年度报告和领域公式复算：

| 指标 | 期间 | 结果 | 门槛 | 判定 |
|---|---:|---:|---:|---|
| 利息保障倍数 | 2024 | {result['interestCoverage']['2024']} 倍 | ≥1.5 倍 | 不满足 |
| 利息保障倍数 | 2025 | {result['interestCoverage']['2025']} 倍 | ≥1.5 倍 | 不满足 |

利息保障倍数公式为`(利润总额 + 利息费用) / 利息费用`。2024 年使用利润总额 {result['interestCoverageInputs']['2024']['profitBeforeTaxCny']} 元、利息费用 {result['interestCoverageInputs']['2024']['interestExpenseCny']} 元；2025 年使用利润总额 {result['interestCoverageInputs']['2025']['profitBeforeTaxCny']} 元、利息费用 {result['interestCoverageInputs']['2025']['interestExpenseCny']} 元。两年结果均低于准入门槛。

| 年度 | 合并经营活动现金流量净额（元） | 折合人民币 | 判定 |
|---|---:|---:|---|
{rows}

2024 年经营现金流为负，因此三年持续为正的条件不成立。两个偿债门槛均已触发否决条件；其他正面因素或参考评分不能覆盖该结果。

## 额度结果

**本次新增可批额度：0 元。**额度公式不产生对硬门槛的豁免。

为便于复核，以下只展示硬门槛前的理论测算情景，不是批准额度或可提款额度：

`T=[(Dm/(1-Dm)-L0/EQU)×NA+L0]×Di×C×M`

| 参数 | 取值 | 口径 |
|---|---:|---|
| L0 | {inputs['L0']} 元 | 2025 年末合并总负债 |
| EQU | {inputs['EQU']} 元 | 2025 年末合并所有者权益 |
| NA | {inputs['NA']} 元 | 所有者权益扣除长期待摊费用、无形资产、递延所得税资产 |
| Dm | {inputs['Dm']} | 光伏包大中制造业行业资产负债率标准 |
| Di | {inputs['Di']} | 光伏包大中制造业行业带息负债率标准 |
| C、M | 1、1 | 本次理论测算采用的中性基准假设；领域通用规则不允许将缺省 1 当作正式授权参数 |
| 理论测算值 | {yuan(result['theoreticalLimitBeforeHardGatesCny'])} | 仅用于展示公式计算，不构成授信 |

## 裁决规则

1. 任一偿债硬门槛失败，即拒绝新增授信，新增可批额度为 0。
2. 参考生产报告中的 89.41 分和“有条件准入”不覆盖已触发的偿债底线；本报告不沿用与硬门槛冲突的准入结论。
3. C/M 中性假设只用于计算理论情景。正式额度仍为 0，不依赖 C/M 的实际审批取值。

## 来源

- 隆基绿能《2025 年年度报告》，巨潮资讯，2026-04-29，合并财务摘要第 8 页、合并资产负债表第 121 页、合并利润表及现金流量表第 124 页：[年度报告 PDF]({result['source'].get('annualReportUrl', '')})。
- 光伏领域包：`K-POL-PV-B02`（偿债底线）、`K-CALC-FIN-INTEREST`（利息保障倍数公式）、`K-CALC-PV-LIMIT`（额度公式）及大中制造业行业参数表。
- 参考报告内部的行业比例存在约 100 倍单位冲突，因此其 89.41 分和有条件准入只作为对照内容，不作为本次硬门槛裁决的输入。
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, help="case JSON; defaults to the audited Longi regression case")
    parser.add_argument("--out", type=Path, help="write result JSON instead of stdout")
    parser.add_argument("--report", type=Path, help="write a decision report in Markdown")
    args = parser.parse_args()
    case = json.loads(args.input.read_text()) if args.input else CASE
    result = json.dumps(resolve(case), ensure_ascii=False, indent=2) + "\n"
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(result)
    else:
        print(result, end="")
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(render_report(resolve(json.loads(args.input.read_text()) if args.input else CASE)), encoding="utf-8")


if __name__ == "__main__":
    main()
