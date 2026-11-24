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
    json!({"status":if conflict{"conflicting_evidence"}else if rejected{"declined"}else{"needs_full_assessment"},"policyRef":policy.knowledge_ref,
        "entity":entity,"period":period,"scope":scope,"tests":tests,
        "conclusion":if rejected{"本次申请未通过"}else{""},"incrementalLimitCny":if rejected{json!(0)}else{Value::Null},
        "meaning":"授信分析建议，不代表银行已完成审批；已通过的单项条件不能替代完整准入审查"})
}

pub fn markdown(d: &Value) -> String {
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
