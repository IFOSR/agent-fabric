use serde_json::Value;
fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}
fn array(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array()
        .cloned()
        .unwrap_or_else(|| serde_json::from_str(v[k].as_str().unwrap_or("[]")).unwrap_or_default())
}
pub fn markdown(assurance: &Value) -> String {
    if assurance["obligationCount"].as_u64().unwrap_or(0) == 0 {
        return String::new();
    }
    let mut out = String::from("## 业务履约与决策边界\n\n");
    out.push_str(if assurance["decisionBoundary"]=="research_only" {"**当前仅可作为研究意见。关键取证或政策条件尚未闭环，不形成完整评分、正式准入或审批额度。**\n\n"} else {"**取证与交付清单已完成，仍须人工复核业务判断和审批。**\n\n"});
    out.push_str("| 必查事项 | 覆盖状态 | 责任方 | 结论影响与下一步 |\n|---|---|---|---|\n");
    for row in array(assurance, "rows") {
        let label = match text(&row, "status") {
            "supported" => "有证据支持，待业务复核",
            "policy_pending" => "已取证，政策待确认",
            "gap" => "存在明确缺口",
            "not_applicable_review" => "申请不适用，待人工确认",
            "method_not_applicable" => "原值已核实，公式不适用",
            "decision_resolved" => "已核实并纳入拒绝决策",
            _ => "尚未完成",
        };
        let a = &row["assessment"];
        let impact = crate::assurance::impact_text(a);
        let mut detail = if text(a, "reason").is_empty() {
            format!("{}；{}", impact, text(a, "nextAction"))
        } else {
            format!(
                "{}；{}；{}",
                text(a, "reason"),
                impact,
                text(a, "nextAction")
            )
        };
        if let Some(review) = a["review"].as_object() {
            for (label, value) in review {
                if let Some(value) = value.as_str() {
                    detail.push_str(&format!("；{}：{}", label, value));
                }
            }
        }
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            crate::report::cell(text(&row, "title")),
            label,
            crate::report::cell(text(&row, "ownerName")),
            crate::report::cell(&detail)
        ));
    }
    out.push_str("\n清单按本报告生成时冻结；完整规范出处、知识引用、结论和证据定位见该报告版本的审计记录。覆盖状态不等于业务评级。\n\n");
    out
}

pub fn overview(assurance: &Value) -> String {
    if assurance["obligationCount"].as_u64().unwrap_or(0) == 0 {
        return String::new();
    }
    let mut out=String::from("## 维度概览\n\n| 维度 | 已有证据支持 | 待补证或待确认 | 评分与判断边界 |\n|---|---|---|---|\n");
    let rows = array(assurance, "rows");
    for dimension in [
        "行业风险",
        "企业经营",
        "财务健康度",
        "信用行为",
        "供应链稳定性",
    ] {
        let group: Vec<_> = rows
            .iter()
            .filter(|r| r["dimension"] == dimension)
            .collect();
        let supported = group
            .iter()
            .filter(|r| r["status"] == "supported")
            .map(|r| text(r, "title"))
            .collect::<Vec<_>>()
            .join("、");
        let open = group
            .iter()
            .filter(|r| r["status"] != "supported")
            .map(|r| text(r, "title"))
            .collect::<Vec<_>>()
            .join("、");
        out.push_str(&format!(
            "| {dimension} | {} | {} | {} |\n",
            if supported.is_empty() {
                "尚无完整覆盖项"
            } else {
                &supported
            },
            if open.is_empty() {
                "清单范围内已覆盖"
            } else {
                &open
            },
            if assurance["decisionBoundary"] == "research_only" {
                "仅列已核实指标与局部试算，不形成完整维度分数"
            } else {
                "已核对交付覆盖，评级与业务审批仍待人工复核"
            }
        ));
    }
    out.push_str("\n上述为业务取证与交付状态，不是信用评分。各维度结论、趋势、风险成因与管理建议见对应章节。\n\n");
    out
}

pub fn policy_markdown(assurance: &Value) -> String {
    let rows: Vec<_> = array(assurance, "rows")
        .into_iter()
        .filter(|r| r["dimension"] == "合规准入")
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    let mut out=String::from("### 合规准入逐项核查\n\n| 条款 | 事实核查 | 政策效力 | 依据、影响与下一步 |\n|---|---|---|---|\n");
    for r in rows {
        let a = &r["assessment"];
        let conclusion = match text(a, "conclusion") {
            "meets" => "证据支持满足",
            "violates" => "证据支持不满足",
            "not_applicable" => "申请不适用，待复核",
            _ => "未核实",
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            crate::report::cell(text(&r, "title")),
            conclusion,
            if r["policyPending"] == true {
                "待授权确认"
            } else {
                "按任务冻结版本"
            },
            crate::report::cell(&format!(
                "{}；{}",
                text(a, "analysis"),
                text(a, "nextAction")
            ))
        ));
    }
    out.push_str("\n事实核查与政策效力分别记录；未知不按通过处理，满足某条正面条件也不覆盖否决项或替代正式准入。\n\n");
    out
}

use crate::calculation::canonical_unit;
pub fn display_number(claim: &Value) -> (f64, String) {
    let value = claim["value"].as_f64().unwrap_or(0.0);
    let metric = claim["metric"].as_str().unwrap_or("");
    let unit = canonical_unit(claim["unit"].as_str().unwrap_or(""));
    let percent = [
        "margin",
        "asset_liability_ratio",
        "debt_ratio",
        "equity_ratio",
        "concentration",
        "share",
        "utilization",
        "roe",
        "roa",
        "logistics_cost_ratio",
        "cash_current_liabilities_ratio",
        "asset_cash_return",
        "sensitivity.assumptions",
    ]
    .iter()
    .any(|s| metric.contains(s));
    match unit {
        "ratio"
            if metric == "sensitivity.assumptions.margin_change"
                || metric == "sensitivity.assumptions.logistics_cost_ratio_change" =>
        {
            (value * 100.0, "个百分点".into())
        }
        "ratio" if percent => (value * 100.0, "%".into()),
        "ratio" => (value, "倍（比值）".into()),
        "percent" | "%" => (value, "%".into()),
        "times" if metric.contains("_turnover.") => (value, "次/年".into()),
        "times" | "factor" => (value, "倍".into()),
        "cny" | "元" => (value / 100_000_000.0, "亿元".into()),
        "GW" | "gw" => (value, "GW".into()),
        "days" => (value, "天".into()),
        "point" if metric.starts_with("score.") => (value, "分".into()),
        "point" => (value, "点".into()),
        "celsius" | "°C" | "摄氏度" => (value, "°C".into()),
        _ if unit.is_empty() => (value, String::new()),
        _ if unit.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') => {
            (value, format!(" {}", unit))
        }
        _ => (value, unit.to_string()),
    }
}

pub fn decorate_report(
    mut markdown: String,
    assurance: &Value,
    contract: &[crate::scenario::schema::DeliverySectionDef],
    decision_complete: bool,
) -> String {
    let boundary = if decision_complete {
        "已按领域硬门槛形成未通过结论；新增建议额度为零。"
    } else if assurance["decisionBoundary"] == "research_only" {
        "关键取证或政策条件未闭环：本报告仅供研究复核，不形成完整评分、正式准入或审批额度。"
    } else {
        "履约取证与交付清单已核对；业务判断及审批仍须人工复核。"
    };
    markdown = markdown.replacen(
        "## 阅读说明",
        &format!("> **决策边界：{}**\n\n## 阅读说明", boundary),
        1,
    );
    if !decision_complete {
        if let Some(first) = contract.first() {
            let heading = format!("## {}\n", first.title);
            markdown = markdown.replacen(
                &heading,
                &format!("{}{}", crate::assurance::overview(&assurance), heading),
                1,
            );
        }
        if let Some(industry) = contract.iter().find(|s| s.key == "industry") {
            let heading = format!("## {}\n\n", industry.title);
            markdown = markdown.replacen(
                &heading,
                &format!(
                    "{}{}",
                    heading,
                    crate::assurance::policy_markdown(&assurance)
                ),
                1,
            );
        }
        markdown.push_str(&crate::assurance::markdown(&assurance));
    } else {
        markdown = markdown.replacen(
            "## 阅读说明",
            &format!(
                "{}## 阅读说明",
                crate::decision::markdown(&assurance["decision"])
            ),
            1,
        );
        markdown = markdown.replace("研究初稿 ·", "信用评审报告 ·").replace(
            "本文区分已核实事实、分析判断与适用边界。",
            "本文按已核实事实、领域规则和适用范围形成明确分析结论。",
        );
    }
    markdown
}
