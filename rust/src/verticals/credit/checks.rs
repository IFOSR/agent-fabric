use serde_json::{json, Value};
pub fn metric_aliases(metric: &str) -> Vec<&'static str> {
    let leaf = metric.rsplit('.').next().unwrap_or(metric);
    match leaf {
        "revenue" | "prior_revenue" => vec!["营业收入", "收入"],
        "operating_net" => vec!["经营活动现金流", "经营现金流"],
        "interest_coverage" => vec!["利息保障倍数", "利息覆盖"],
        "ebitda_margin" => vec!["ebitda", "息税折旧摊销前利润率"],
        "asset_liability_ratio" => vec!["资产负债率", "负债率"],
        "net_margin" => vec!["净利率", "净利润率"],
        "price_change" => vec!["售价", "价格"],
        "margin_change" => vec!["毛利率"],
        "payables_days_reduction" => vec!["账期", "应付账款"],
        "cfo_growth" => vec!["经营现金流", "现金流"],
        "logistics_cost_ratio" => vec!["履约成本占营业成本", "物流成本占比"],
        _ if metric.contains("ebitda") => vec!["ebitda", "息税折旧摊销前利润"],
        _ if metric.starts_with("sensitivity.") => vec!["售价", "价格", "敏感性", "定量敏感性"],
        _ => Vec::new(),
    }
}

pub fn presentation_issues(section: &Value, findings: &[&Value], body: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let claims = crate::report::claims(findings);
    for claim in claims {
        let metric = claim["metric"].as_str().unwrap_or("");
        if !(metric.starts_with("sensitivity.assumptions.price_change")
            || metric.starts_with("sensitivity.price."))
        {
            continue;
        }
        let has_price_conflict = body
            .split(|ch| matches!(ch, '。' | '！' | '？' | '；' | ';' | '\n' | '|'))
            .any(|clause| {
                (clause.contains("售价") || clause.contains("价格"))
                    && clause.contains("百分点")
                    && !["毛利率", "利润率", "占比", "负债率"]
                        .iter()
                        .any(|ratio| clause.contains(ratio))
            });
        if has_price_conflict {
            let mut item = crate::report::validation_issue(
                "PRICE_CHANGE_UNIT_CONFLICT",
                section,
                "售价变化是价格比例，应使用“百分之X”或“X%”；“百分点”只用于比例相减。",
            );
            item["metric"] = json!(metric);
            item["findingId"] = claim["_reportFindingId"].clone();
            out.push(item);
        }
    }
    out
}

pub fn metric_interpretation_issues(section: &Value, claims: &[Value], body: &str) -> Vec<Value> {
    let tokens = regex::Regex::new(r"\{\{claim:([^}]+)\}\}").unwrap();
    let mut out = Vec::new();
    let change_magnitude =
        regex::Regex::new(r"(?:毛利|利润|现金流)(减少|增加)\s*\{\{claim:([^}]+)\}\}").unwrap();
    for (line, text) in body.lines().enumerate() {
        for cap in change_magnitude.captures_iter(text) {
            let Ok(claim) = crate::report::resolve_claim(cap[2].trim(), &claims) else {
                continue;
            };
            let metric = claim["metric"].as_str().unwrap_or("");
            if metric.starts_with("sensitivity.")
                && metric.ends_with("_change")
                && claim["value"].as_f64().is_some_and(|v| v < 0.)
            {
                let mut item = crate::report::validation_issue("SIGNED_CHANGE_AS_MAGNITUDE",section,
                    "已带负号的情景变化值不能写成增加/减少幅度；使用“变化为”保留原值符号，或先计算有依据的正幅度，避免双重负号");
                item["line"] = json!(line + 1);
                item["excerpt"] = json!(&cap[0]);
                item["selector"] = json!(cap[2].trim());
                out.push(item);
            }
        }
    }
    // Only a single growth observation in a table row is unambiguous.
    // A policy's positive/negative orientation is not a factual trend.
    let trend = regex::Regex::new(
        r"(?:投资|资产|收入)(?:仍在|继续|持续|同比|小幅|明显|正在)?(扩张|增长|增加|收缩|下降|减少)",
    )
    .unwrap();
    for (line, text) in body
        .lines()
        .enumerate()
        .filter(|(_, t)| t.trim_start().starts_with('|'))
    {
        let refs: Vec<_> = tokens.captures_iter(text).collect();
        if refs.len() != 1 {
            continue;
        }
        let Ok(claim) = crate::report::resolve_claim(refs[0][1].trim(), &claims) else {
            continue;
        };
        let metric = claim["metric"].as_str().unwrap_or("");
        let subject = if metric.contains("asset_growth") {
            "资产"
        } else if metric.contains("revenue_growth") {
            "收入"
        } else if metric.contains("investment") && metric.ends_with("_yoy") {
            "投资"
        } else {
            continue;
        };
        if !["percent", "ratio"].contains(&crate::calculation::canonical_unit(
            claim["unit"].as_str().unwrap_or(""),
        )) {
            continue;
        }
        let Some(value) = claim["value"].as_f64() else {
            continue;
        };
        // Labels such as “销售收入增长率” name a metric, not an increase.
        let interpretation = &text[refs[0].get(0).unwrap().end()..];
        for cap in trend.captures_iter(interpretation) {
            let phrase = cap.get(0).unwrap();
            if !phrase.as_str().starts_with(subject) {
                continue;
            }
            let prefix = &interpretation[..phrase.start()];
            if ["并非", "不是", "不代表", "不能推断", "若", "假设"]
                .iter()
                .any(|p| prefix.ends_with(p))
            {
                continue;
            }
            let rising = ["扩张", "增长", "增加"].contains(&&cap[1]);
            if (rising && value <= 0.) || (!rising && value >= 0.) {
                let mut item = crate::report::validation_issue("GROWTH_DIRECTION_CONFLICT", section,
                    "同一行增长率与文字方向相反；请按已核实增长率重核变化及业务影响，不要将指标评分方向当成实际增减方向");
                item["line"] = json!(line + 1);
                item["excerpt"] = json!(text);
                item["selector"] = json!(refs[0][1].trim());
                item["value"] = json!(value);
                item["period"] = claim["period"].clone();
                out.push(item);
            }
        }
    }
    out
}
