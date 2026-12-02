use crate::scenario::schema::EffectiveScenario;
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn array(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array()
        .cloned()
        .unwrap_or_else(|| serde_json::from_str(v[k].as_str().unwrap_or("[]")).unwrap_or_default())
}

/// Only facts explicitly bound to this report and its chosen subject/year/scope
/// count. The renderer independently revalidates their source and calculation.
pub fn resolve(e: &EffectiveScenario, findings: &[Value], sections: &[Value]) -> Value {
    let Some(policy) = &e.delivery.decision_policy else {
        return Value::Null;
    };
    let context = sections.iter().find_map(|s| s.get("decisionContext"));
    let Some(context) = context else {
        return json!({"status":"needs_context","nextAction":"在 subject 章节提交 decisionContext: entity/period/scope，先按该主体最近完整年度计算偿债底线。"});
    };
    let entity = context["entity"].as_str().unwrap_or("");
    let period = context["period"].as_str().unwrap_or("");
    let scope = crate::calculation::canonical_scope(context["scope"].as_str().unwrap_or(""));
    let Ok(year) = period.parse::<i32>() else {
        return json!({"status":"invalid_context"});
    };
    if entity.is_empty() || scope.is_empty() || !(1900..=2100).contains(&year) || period.len() != 4
    {
        return json!({"status":"invalid_context"});
    }
    let ids: BTreeSet<String> = sections
        .iter()
        .flat_map(|s| array(s, "findingIds"))
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect();
    let facts: Vec<Value> = findings
        .iter()
        .filter(|f| {
            f["state"] == "CONFIRMED" && f["id"].as_str().is_some_and(|id| ids.contains(id))
        })
        .flat_map(|f| {
            array(f, "claims").into_iter().map(|mut c| {
                c["findingId"] = f["id"].clone();
                c["_reportFindingId"] = f["id"].clone();
                c
            })
        })
        .filter(|c| {
            c["entity"] == entity
                && crate::calculation::canonical_scope(c["scope"].as_str().unwrap_or("")) == scope
        })
        .collect();
    let mut tests = Vec::new();
    let mut conflict = false;
    for gate in &policy.gates {
        for y in (year - gate.years as i32 + 1)..=year {
            let mut candidates: Vec<_> = facts
                .iter()
                .filter(|c| {
                    c["metric"] == gate.metric
                        && c["period"] == y.to_string()
                        && crate::calculation::canonical_unit(c["unit"].as_str().unwrap_or(""))
                            == crate::calculation::canonical_unit(&gate.unit)
                        && !crate::calculation::evidence_ids(c).is_empty()
                })
                .collect();
            // Report references can explicitly choose a verified source when
            // rounded disclosures and exact financial statements coexist.
            // Use that same choice for the decision; never silently prefer a
            // source by insertion order. Conflicting explicit choices still
            // fail below, and the renderer validates every selector separately.
            let selections: Vec<String> = sections
                .iter()
                .flat_map(crate::report::metric_selectors)
                .filter(|selector| selector.contains('!'))
                .filter(|selector| {
                    candidates.iter().any(|claim| {
                        let unbound = selector.rsplit_once('!').unwrap().0;
                        crate::report::claim_matches(unbound, claim)
                    })
                })
                .collect();
            if !selections.is_empty() {
                candidates.retain(|claim| {
                    selections
                        .iter()
                        .any(|selector| crate::report::claim_matches(selector, claim))
                });
            }
            let Some(c) = candidates.first() else {
                tests
                    .push(json!({"gate":gate.id,"period":y.to_string(),"status":"needs_evidence"}));
                continue;
            };
            let Some(value) = c["value"].as_f64().filter(|v| v.is_finite()) else {
                conflict = true;
                continue;
            };
            if candidates
                .iter()
                .any(|c| c["value"].as_f64() != Some(value))
            {
                conflict = true;
                tests.push(json!({"gate":gate.id,"metric":gate.metric,"period":y.to_string(),
                    "status":"conflicting_evidence","candidates":candidates.iter().map(|c|json!({
                        "findingId":c["findingId"],"value":c["value"],"unit":c["unit"],"evidenceIds":crate::calculation::evidence_ids(c)
                    })).collect::<Vec<_>>()}));
                continue;
            }
            let fails = if gate.exclusive {
                value <= gate.minimum
            } else {
                value < gate.minimum
            };
            tests.push(json!({"gate":gate.id,"metric":gate.metric,"period":y.to_string(),"value":value,"unit":gate.unit,"minimum":gate.minimum,"exclusive":gate.exclusive,
                "status":if fails{"failed"}else{"passed"},"findingId":c["findingId"],"evidenceIds":crate::calculation::evidence_ids(c)}));
        }
    }
    let rejected = !conflict && tests.iter().any(|t| t["status"] == "failed");
    if let Some(method) = e.delivery.method.as_ref() {
        return resolve_by_method(
            e, method, findings, sections, &facts, entity, period, &scope, year, conflict,
        );
    }
    json!({"status":if conflict{"conflicting_evidence"}else if rejected{"declined"}else{"needs_full_assessment"},"policyRef":policy.knowledge_ref,
        "entity":entity,"period":period,"scope":scope,"tests":tests,
        "conclusion":if rejected{"本次申请未通过"}else{""},"incrementalLimitCny":if rejected{json!(0)}else{Value::Null},
        "meaning":"授信分析建议，不代表银行已完成审批；已通过的单项条件不能替代完整准入审查"})
}

/// Method-driven decision (D1/D2/D3).
///
/// The frozen method manifest makes the weighted score the admission basis.
/// Gates are approval preconditions: a failed gate is written to the risk-floor
/// checklist and the approval conditions, but it never overwrites the score,
/// the grade, or the calculated limit. A score that cannot be assembled is
/// reported as `needs_full_assessment`, never silently promoted.
#[allow(clippy::too_many_arguments)]
fn resolve_by_method(
    e: &EffectiveScenario,
    method: &Value,
    _findings: &[Value],
    _sections: &[Value],
    facts: &[Value],
    entity: &str,
    period: &str,
    scope: &str,
    year: i32,
    conflict: bool,
) -> Value {
    let policy_ref = e
        .delivery
        .decision_policy
        .as_ref()
        .map(|p| p.knowledge_ref.clone())
        .unwrap_or_default();
    let score = super::scorecard::aggregate(method, &e.rules, facts);
    let gates = super::scorecard::gate_conditions(method, facts, year);

    let conditions: Vec<Value> = gates["failed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| {
            json!({
                "kind": "approval_precondition",
                "gate": g["id"],
                "label": g["label"],
                "rule": g["rule"],
                "checks": g["checks"],
            })
        })
        .collect();

    let grade_id = score["grade"]["id"].as_str().unwrap_or("");
    let status = if conflict {
        "conflicting_evidence"
    } else if score["available"] != true {
        "needs_full_assessment"
    } else {
        match grade_id {
            "rejected" => "declined",
            "preferred" => "preferred",
            "conditional" => "conditional",
            _ => "needs_full_assessment",
        }
    };

    json!({
        "status": status,
        "policyRef": policy_ref,
        "entity": entity,
        "period": period,
        "scope": scope,
        "method": method["id"],
        "methodVersion": method["version"],
        "score": score,
        "grade": score["grade"],
        "gates": gates,
        "conditions": conditions,
        // Legacy `tests` stays populated so existing reviewers keep working.
        "tests": gates["items"].as_array().into_iter().flatten().flat_map(|g| {
            g["checks"].as_array().cloned().unwrap_or_default().into_iter().map(move |c| {
                json!({"gate": g["id"], "metric": g["metric"], "period": c["period"],
                    "value": c["value"], "unit": g["unit"], "rule": g["rule"],
                    "status": match c["status"].as_str() {
                        Some("needs_evidence") => "needs_evidence",
                        _ => if c["pass"] == true { "passed" } else { "failed" },
                    },
                    "findingId": c["findingId"], "evidenceIds": c["evidenceIds"]})
            })
        }).collect::<Vec<_>>(),
        "conclusion": match status {
            "preferred" => "优先准入",
            "conditional" => "有条件准入",
            "declined" => "不通过",
            _ => "",
        },
        "incrementalLimitCny": Value::Null,
        "meaning": "五维加权评分决定准入分级；硬门槛以审批前置条件与风控底线清单呈现，不覆盖评分。授信分析建议，不代表银行已完成审批。"
    })
}

pub fn markdown(d: &Value) -> String {
    // Method-driven decisions render the scorecard grade first (D1/D2), then
    // the gates as approval preconditions. Legacy decisions keep the old text.
    if d["method"].is_string() || d["score"].is_object() {
        return method_markdown(d);
    }
    if d["status"] != "declined" {
        return String::new();
    }
    let mut out=String::from("## 决策结论\n\n**本次申请未通过；新增建议额度为 0 元。**\n\n采用领域包的硬门槛优先方法。以下已核验事实触发否决，评分和理论额度不能覆盖该结果。该结论是业务分析建议。\n\n| 决策门槛 | 年度 | 实际值 | 最低条件 | 判定 |\n|---|---|---|---|---|\n");
    for t in d["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["status"] == "failed")
    {
        out.push_str(&format!(
            "| {} | {} | {} | {} {} | 不满足，拒绝 |\n",
            t["gate"].as_str().unwrap_or(""),
            t["period"].as_str().unwrap_or(""),
            crate::report::value_text(t),
            if t["exclusive"] == true { ">" } else { "≥" },
            crate::report::value_text(
                &json!({"metric":t["metric"],"unit":t["unit"],"value":t["minimum"]})
            )
        ));
    }
    out.push_str("\n本次不设新增提款、期限、利率或担保条件；已拒绝的新增申请不通过附加条件变为批准。存量授信按原合同管理。未来重新申请时须以新的期间数据重新完成准入审查。完整取证、计算链及各项处置记录保存在本报告审计快照中。\n\n");
    out
}

/// Render the method-driven decision: scorecard first, gates as conditions.
fn method_markdown(d: &Value) -> String {
    let mut out = String::from("## 决策结论\n\n");
    let grade = d["grade"]["label"].as_str().unwrap_or("");
    let total = d["score"]["total"].as_f64();
    out.push_str(&format!(
        "**准入判定：{}**{}。\n\n",
        if grade.is_empty() { "待定" } else { grade },
        match total {
            Some(t) => format!("，综合评分 {t:.2} 分"),
            None => "（评分尚未完整，见下方缺口）".into(),
        }
    ));

    if let Some(dims) = d["score"]["dimensions"].as_array() {
        out.push_str("| 维度 | 满分 | 扣分 | 得分 | 状态 |\n|---|---|---|---|---|\n");
        for r in dims {
            let status = match r["status"].as_str().unwrap_or("") {
                "partial" => "部分（缺项未计入扣分）",
                "not_applicable" => "不适用",
                _ => "完整",
            };
            out.push_str(&format!(
                "| {} | {:.2} | {:.2} | {:.2} | {} |\n",
                r["title"].as_str().unwrap_or(""),
                r["full"].as_f64().unwrap_or(0.0),
                r["deduction"].as_f64().unwrap_or(0.0),
                r["score"].as_f64().unwrap_or(0.0),
                status
            ));
        }
        let total_full = d["score"]["totalFull"].as_f64().unwrap_or(0.0);
        let total_value = total.unwrap_or(0.0);
        out.push_str(&format!(
            "| **合计** | {total_full:.2} | | **{total_value:.2}** | {} |\n",
            if d["score"]["scoreStatus"] == "partial" { "部分" } else { "完整" }
        ));
    }

    if let Some(failed) = d["conditions"].as_array().filter(|c| !c.is_empty()) {
        out.push_str("\n### 审批前置条件（风控底线）\n\n");
        out.push_str("下列硬门槛未满足，须作为审批前置条件处理；它们不推翻评分分级，但不满足前不得放款：\n\n");
        out.push_str("| 门槛 | 条件 | 实测 |\n|---|---|---|\n");
        for c in failed {
            let actual = c["checks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| k["value"].as_f64().map(|v| format!("{v}")))
                .collect::<Vec<_>>()
                .join(" / ");
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                c["label"].as_str().unwrap_or(""),
                c["rule"].as_str().unwrap_or(""),
                if actual.is_empty() { "未取得".into() } else { actual }
            ));
        }
    }

    if let Some(pending) = d["gates"]["pending"].as_array().filter(|c| !c.is_empty()) {
        out.push_str("\n### 待补证门槛\n\n");
        for p in pending {
            out.push_str(&format!(
                "- {}：{}（取数未完成，不得视为满足）\n",
                p["label"].as_str().unwrap_or(""),
                p["rule"].as_str().unwrap_or("")
            ));
        }
    }

    out.push_str("\n本结论为业务分析建议，不代表银行已完成审批。理论额度与建议新增额度分列，C=M=1 仅为理论测算假设。\n\n");
    out
}
