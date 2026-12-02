//! Scorecard aggregation from the frozen method manifest.
//!
//! The method manifest (`delivery.method`) declares the dimensions, their full
//! marks, the grade thresholds and the gate semantics. Deductions are ordinary
//! claims published by module agents (`score.deductions.*`), each rule carrying
//! its `dimension` and `base`. This module turns those claims into:
//!
//!   dimension score = base - sum(defined deductions in that dimension)
//!   total           = sum(dimension scores)
//!   grade           = threshold lookup
//!
//! A dimension whose rules lack claims is marked `partial`: the missing rule is
//! neither zero deduction nor full credit, and the gap is reported. A partial
//! dimension still contributes its computed score to the total (D3), because a
//! missing item may not silently reshape the conclusion.
use serde_json::{json, Value};

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok())
}

fn claim_key(c: &Value) -> (String, String, String) {
    (
        c["metric"].as_str().unwrap_or("").to_string(),
        c["period"].as_str().unwrap_or("").to_string(),
        crate::calculation::canonical_scope(c["scope"].as_str().unwrap_or("")).to_string(),
    )
}

/// Aggregate scores from published claims.
///
/// `facts` are confirmed, report-bound claims (already entity/scope filtered).
/// `rules` are the frozen rule set; only rules that declare a `dimension`
/// participate, so unrelated policy rules cannot leak into the total.
pub fn aggregate(method: &Value, rules: &[crate::domain::RuleDef], facts: &[Value]) -> Value {
    let Some(dimensions) = method["scorecard"]["dimensions"].as_array() else {
        return json!({"available": false, "reason": "方法清单未声明评分维度"});
    };

    // Index claims by metric so a deduction can be looked up in O(1).
    let mut by_metric: std::collections::BTreeMap<String, Vec<&Value>> =
        std::collections::BTreeMap::new();
    for c in facts {
        if let Some(metric) = c["metric"].as_str() {
            by_metric.entry(metric.to_string()).or_default().push(c);
        }
    }

    let mut rows = Vec::new();
    let mut total = 0.0f64;
    let mut any_deduction = false;
    let mut all_complete = true;
    let mut any_partial = false;

    for dim in dimensions {
        let id = dim["id"].as_str().unwrap_or("");
        let title = dim["title"].as_str().unwrap_or("");
        let full = num(&dim["full"]).unwrap_or(0.0);
        let dim_rules: Vec<&crate::domain::RuleDef> = rules
            .iter()
            .filter(|r| r.dimension == id && !r.claim.trim().is_empty())
            .collect();

        let mut deduction = 0.0f64;
        let mut hits = Vec::new();
        let mut missing = Vec::new();
        for rule in &dim_rules {
            let claim = rule.claim.as_str();
            let Some(candidates) = by_metric.get(claim) else {
                missing.push(json!({"ruleId": rule.id, "claim": claim,
                    "label": rule.business_meaning}));
                continue;
            };
            // Prefer the claim the report actually bound (newest first is the
            // caller's ordering); conflicting values are surfaced, never averaged.
            let distinct: std::collections::BTreeSet<String> = candidates
                .iter()
                .filter_map(|c| num(&c["value"]).map(|v| format!("{v}")))
                .collect();
            if distinct.len() > 1 {
                missing.push(json!({"ruleId": rule.id, "claim": claim,
                    "label": rule.business_meaning,
                    "reason": "同一扣分存在多个不同取值，需人工裁决"}));
                continue;
            }
            let (_, period, scope) = claim_key(candidates[0]);
            let value = num(&candidates[0]["value"]).unwrap_or(0.0);
            deduction += value;
            if value != 0.0 {
                any_deduction = true;
            }
            hits.push(json!({"ruleId": rule.id, "claim": claim,
                "label": rule.business_meaning, "value": value,
                "period": period, "scope": scope}));
        }

        let status = if dim_rules.is_empty() {
            "not_applicable"
        } else if missing.is_empty() {
            "complete"
        } else {
            "partial"
        };
        if status == "partial" {
            any_partial = true;
            all_complete = false;
        }
        let score = full - deduction;
        total += score;
        rows.push(json!({
            "id": id, "title": title, "full": full,
            "deduction": deduction, "score": score, "status": status,
            "hits": hits, "missing": missing,
        }));
    }

    // Without any published deduction the total would equal the full marks and
    // misrepresent an unscored case as perfect. Report it as unavailable.
    if !any_deduction && any_partial {
        return json!({
            "available": false,
            "reason": "尚无任何已发布的扣分，评分不完整",
            "dimensions": rows,
            "scoreStatus": "partial",
        });
    }

    let grade = grade_of(method, total);
    json!({
        "available": true,
        "dimensions": rows,
        "total": total,
        "totalFull": rows.iter().filter_map(|r| num(&r["full"])).sum::<f64>(),
        "scoreStatus": if all_complete { "complete" } else { "partial" },
        "grade": grade,
    })
}

/// Look the total up against the method's grade bands.
pub fn grade_of(method: &Value, total: f64) -> Value {
    let Some(grades) = method["grades"].as_array() else {
        return json!({"id": null, "label": null});
    };
    for g in grades {
        let when = g["when"].as_str().unwrap_or("");
        if eval_band(when, total) {
            return json!({"id": g["id"], "label": g["label"]});
        }
    }
    json!({"id": null, "label": null})
}

/// Band expressions are of the form `total >= 90`, `75 < total < 90`,
/// `total <= 75`. Only these three shapes are supported, so no value is
/// silently attributed to an undocumented band.
fn eval_band(expr: &str, total: f64) -> bool {
    let expr = expr.trim();
    let parts: Vec<&str> = expr.split_whitespace().collect();
    let cmp = |op: &str, v: f64| match op {
        ">=" => total >= v,
        ">" => total > v,
        "<=" => total <= v,
        "<" => total < v,
        _ => false,
    };
    match parts.as_slice() {
        // total OP value
        [_, op, value] => value.parse::<f64>().map(|v| cmp(op, v)).unwrap_or(false),
        // value OP total OP value
        [low, op1, _, op2, high] => {
            let (Ok(low), Ok(high)) = (low.parse::<f64>(), high.parse::<f64>()) else {
                return false;
            };
            // For `75 < total < 90`, op1 is `<` (low bound) and op2 is `<` (high bound).
            let low_ok = cmp(flip(op1), low);
            let high_ok = cmp(op2, high);
            low_ok && high_ok
        }
        _ => false,
    }
}

/// In a two-sided band the first operator reads against the lower bound, so
/// `75 < total` means `total > 75`.
fn flip(op: &str) -> &str {
    match op {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        other => other,
    }
}

/// Evaluate the method's gates as *conditions*, never as a veto (D1).
///
/// A failed gate is recorded with its evidence so the report can write it into
/// the risk-floor checklist and the approval preconditions. It does not change
/// the grade.
pub fn gate_conditions(
    method: &Value,
    facts: &[Value],
    year: i32,
) -> Value {
    let Some(items) = method["gates"]["items"].as_array() else {
        return json!({"semantics": "condition", "items": []});
    };
    let semantics = method["gates"]["semantics"].as_str().unwrap_or("condition");
    let mut results = Vec::new();
    for gate in items {
        let metric = gate["metric"].as_str().unwrap_or("");
        let unit = gate["unit"].as_str().unwrap_or("");
        let rule = gate["rule"].as_str().unwrap_or("");
        let years = gate["years"].as_u64().unwrap_or(1) as i32;
        let (op, threshold) = parse_rule(rule);
        let mut checks = Vec::new();
        let mut failed = false;
        let mut unevaluable = false;
        for y in (year - years + 1)..=year {
            let candidate = facts.iter().find(|c| {
                c["metric"].as_str() == Some(metric)
                    && c["period"].as_str() == Some(y.to_string().as_str())
                    && crate::calculation::canonical_unit(c["unit"].as_str().unwrap_or(""))
                        == crate::calculation::canonical_unit(unit)
                    && !crate::calculation::evidence_ids(c).is_empty()
            });
            match candidate.and_then(|c| num(&c["value"]).map(|v| (v, c))) {
                Some((value, c)) => {
                    let pass = compare(value, op, threshold);
                    if !pass {
                        failed = true;
                    }
                    checks.push(json!({
                        "period": y.to_string(), "value": value, "unit": unit,
                        "pass": pass, "findingId": c["findingId"],
                        "evidenceIds": crate::calculation::evidence_ids(c),
                    }));
                }
                None => {
                    unevaluable = true;
                    checks.push(json!({"period": y.to_string(), "status": "needs_evidence"}));
                }
            }
        }
        let status = if failed {
            "failed"
        } else if unevaluable {
            "needs_evidence"
        } else {
            "passed"
        };
        results.push(json!({
            "id": gate["id"], "label": gate["label"],
            "rule": rule, "metric": metric, "unit": unit,
            "status": status, "checks": checks,
        }));
    }
    json!({
        "semantics": semantics,
        "items": results,
        "failed": results.iter().filter(|r| r["status"] == "failed").cloned().collect::<Vec<_>>(),
        "pending": results.iter().filter(|r| r["status"] == "needs_evidence").cloned().collect::<Vec<_>>(),
    })
}

fn parse_rule(rule: &str) -> (&str, f64) {
    for op in [">=", "<=", ">", "<", "=="] {
        if let Some(rest) = rule.trim().strip_prefix(op) {
            if let Ok(v) = rest.trim().parse::<f64>() {
                return (op, v);
            }
        }
    }
    (">=", 0.0)
}

fn compare(value: f64, op: &str, threshold: f64) -> bool {
    match op {
        ">=" => value >= threshold,
        ">" => value > threshold,
        "<=" => value <= threshold,
        "<" => value < threshold,
        "==" => (value - threshold).abs() < f64::EPSILON,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn method() -> Value {
        json!({
            "scorecard": {"dimensions": [
                {"id":"industry","title":"行业风险","full":25},
                {"id":"operations","title":"企业经营","full":25},
                {"id":"financial","title":"财务健康度","full":30},
                {"id":"credit","title":"信用行为","full":10},
                {"id":"supply","title":"供应链稳定性","full":10},
            ]},
            "grades": [
                {"id":"preferred","label":"优先准入","when":"total >= 90"},
                {"id":"conditional","label":"有条件准入","when":"75 < total < 90"},
                {"id":"rejected","label":"不通过","when":"total <= 75"},
            ],
            "gates": {"semantics":"condition","items":[
                {"id":"interest-coverage","label":"利息保障倍数","metric":"ic","unit":"times","rule":">= 1.5","years":1},
            ]},
        })
    }

    fn rule(id: &str, claim: &str, dim: &str) -> crate::domain::RuleDef {
        let mut r = crate::domain::RuleDef::default();
        r.id = id.into();
        r.claim = claim.into();
        r.dimension = dim.into();
        r
    }

    #[test]
    fn dimensions_sum_to_reference_total() {
        let m = method();
        let rules = vec![
            rule("r1", "score.deductions.ind_1", "industry"),
            rule("r2", "score.deductions.ind_2", "industry"),
            rule("r3", "score.deductions.ranking", "operations"),
            rule("r4", "score.deductions.fin_5", "financial"),
            rule("r5", "score.deductions.fin_8", "financial"),
        ];
        let facts = vec![
            json!({"metric":"score.deductions.ind_1","value":3.0,"period":"2025","scope":"合并"}),
            json!({"metric":"score.deductions.ind_2","value":1.5,"period":"2025","scope":"合并"}),
            json!({"metric":"score.deductions.ranking","value":3.59,"period":"2025","scope":"合并"}),
            json!({"metric":"score.deductions.fin_5","value":1.0,"period":"2025","scope":"合并"}),
            json!({"metric":"score.deductions.fin_8","value":1.5,"period":"2025","scope":"合并"}),
        ];
        let s = aggregate(&m, &rules, &facts);
        // industry 25-4.5=20.5, operations 25-3.59=21.41, financial 30-2.5=27.5,
        // credit 10, supply 10 => 89.41
        assert_eq!(s["dimensions"][0]["score"].as_f64().unwrap(), 20.5);
        assert_eq!(s["dimensions"][1]["score"].as_f64().unwrap(), 21.41);
        assert_eq!(s["dimensions"][2]["score"].as_f64().unwrap(), 27.5);
        assert!((s["total"].as_f64().unwrap() - 89.41).abs() < 1e-9);
        assert_eq!(s["grade"]["id"], "conditional");
    }

    #[test]
    fn missing_deduction_marks_partial_and_does_not_inflate() {
        let m = method();
        let rules = vec![
            rule("r1", "score.deductions.ind_1", "industry"),
            rule("r2", "score.deductions.ind_2", "industry"),
        ];
        let facts = vec![json!({"metric":"score.deductions.ind_1","value":3.0})];
        let s = aggregate(&m, &rules, &facts);
        assert_eq!(s["dimensions"][0]["status"], "partial");
        // 25 - 3 = 22, not 25 and not "missing treated as full deduction"
        assert_eq!(s["dimensions"][0]["score"].as_f64().unwrap(), 22.0);
        assert_eq!(s["dimensions"][0]["missing"][0]["ruleId"], "r2");
    }

    #[test]
    fn no_published_deduction_is_unavailable_not_perfect() {
        let m = method();
        let rules = vec![rule("r1", "score.deductions.ind_1", "industry")];
        let s = aggregate(&m, &rules, &[]);
        assert_eq!(s["available"], false);
    }

    #[test]
    fn gate_failure_is_a_condition_not_a_veto() {
        let m = method();
        let facts = vec![json!({"metric":"ic","value":-6.65,"unit":"times","period":"2025",
            "evidenceId":"ev1","findingId":"f1"})];
        let g = gate_conditions(&m, &facts, 2025);
        assert_eq!(g["items"][0]["status"], "failed");
        // Aggregation is unaffected by gate state.
        let s = aggregate(&m, &[rule("r1","score.deductions.ind_1","industry")],
            &[json!({"metric":"score.deductions.ind_1","value":0.5})]);
        assert!(s["grade"]["id"].is_string());
    }

    #[test]
    fn band_two_sided_reads_lower_bound_correctly() {
        assert!(eval_band("75 < total < 90", 89.41));
        assert!(!eval_band("75 < total < 90", 75.0));
        assert!(!eval_band("75 < total < 90", 90.0));
        assert!(eval_band("total >= 90", 90.0));
        assert!(eval_band("total <= 75", 75.0));
    }
}
