//! Deterministic, evidence-bound admission decisions. Never promotes missing
//! observations to facts or treats a passed gate as an approved credit facility.
use crate::scenario::schema::EffectiveScenario;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DecisionPolicy {
    pub knowledge_ref: String,
    pub gates: Vec<Gate>,
    /// Metrics that must still be presented in a full report after rejection.
    #[serde(default)]
    pub required_metrics: Vec<String>,
    #[serde(default)]
    pub report_groups: Vec<ReportGroup>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportGroup {
    pub title: String,
    pub sections: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gate {
    pub id: String,
    pub metric: String,
    pub unit: String,
    pub minimum: f64,
    #[serde(default)]
    pub exclusive: bool,
    pub years: u32,
}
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decision_table_formats_actual_and_threshold_in_the_same_reader_unit() {
        let decision = json!({"status":"declined","tests":[
            {"gate":"cash","period":"2024","metric":"financials.cashflow.operating_net","value":-4724978931.84,"unit":"cny","minimum":0,"exclusive":true,"status":"failed"},
            {"gate":"interest","period":"2025","metric":"financials.interest_coverage","value":-6.6526,"unit":"times","minimum":1.5,"status":"failed"}
        ]});
        let text = markdown(&decision);
        assert!(text.contains("-47.2498亿元 | > 0亿元"), "{text}");
        assert!(text.contains("-6.6526倍 | ≥ 1.5倍"), "{text}");
        assert!(!text.contains("cny") && !text.contains("times"));
        assert_eq!(decision["tests"][0]["value"], -4724978931.84);
    }
    fn case() -> (EffectiveScenario, Vec<Value>, Vec<Value>) {
        let mut e = EffectiveScenario::default();
        e.delivery.decision_policy = Some(DecisionPolicy {
            knowledge_ref: "policy".into(),
            gates: vec![
                Gate {
                    id: "interest".into(),
                    metric: "interest".into(),
                    unit: "times".into(),
                    minimum: 1.5,
                    exclusive: false,
                    years: 1,
                },
                Gate {
                    id: "cash".into(),
                    metric: "cash".into(),
                    unit: "cny".into(),
                    minimum: 0.,
                    exclusive: true,
                    years: 3,
                },
            ],
            ..Default::default()
        });
        let f = vec![
            json!({"id":"f","state":"CONFIRMED","claims":[{"metric":"interest","value":1.49,"unit":"times","entity":"company","period":"2025","scope":"合并","evidenceId":"ev"}]}),
        ];
        let s = vec![
            json!({"key":"subject","findingIds":["f"],"decisionContext":{"entity":"company","period":"2025","scope":"consolidated"}}),
        ];
        (e, f, s)
    }
    #[test]
    fn rejection_needs_proof_but_not_irrelevant_positive_score_inputs() {
        let (e, f, s) = case();
        let d = resolve(&e, &f, &s);
        assert_eq!(d["status"], "declined");
        assert_eq!(d["incrementalLimitCny"], 0);
        assert_eq!(d["tests"][0]["findingId"], "f");
        assert!(markdown(&d).contains("0 元"));
        let mut f = f;
        f[0]["claims"][0]["value"] = json!(1.5);
        assert_ne!(resolve(&e, &f, &s)["status"], "declined");
        f[0]["claims"][0]["metric"] = json!("cash");
        f[0]["claims"][0]["unit"] = json!("cny");
        f[0]["claims"][0]["value"] = json!(0);
        assert_eq!(resolve(&e, &f, &s)["status"], "declined");
    }
    #[test]
    fn other_subject_scope_period_and_unbound_or_unconfirmed_fact_cannot_deny() {
        let (e, f, s) = case();
        for (field, value) in [
            ("entity", "other"),
            ("scope", "parent"),
            ("period", "2024"),
            ("unit", "percent"),
            ("evidenceId", ""),
        ] {
            let mut changed = f.clone();
            changed[0]["claims"][0][field] = json!(value);
            assert_ne!(resolve(&e, &changed, &s)["status"], "declined", "{field}");
        }
        let mut f = f;
        f[0]["state"] = json!("STALE");
        assert_ne!(resolve(&e, &f, &s)["status"], "declined");
        f[0]["state"] = json!("CONFIRMED");
        let mut s = s;
        s[0]["findingIds"] = json!([]);
        assert_ne!(resolve(&e, &f, &s)["status"], "declined");
    }
    #[test]
    fn conflicting_values_block_instead_of_cherry_picking() {
        let (e, mut f, s) = case();
        let mut alternate = f[0]["claims"][0].clone();
        alternate["value"] = json!(2.0);
        f[0]["claims"].as_array_mut().unwrap().push(alternate);
        let d = resolve(&e, &f, &s);
        assert_eq!(d["status"], "conflicting_evidence");
        assert_eq!(d["tests"][0]["status"], "conflicting_evidence");
        assert_eq!(d["tests"][0]["candidates"].as_array().unwrap().len(), 2);
        assert!(d["incrementalLimitCny"].is_null());
    }
    #[test]
    fn explicit_report_source_selection_is_shared_with_decision() {
        let (e, mut f, mut s) = case();
        f.push(json!({"id":"rounded","state":"CONFIRMED","claims":[
            {"metric":"interest","value":1.50,"unit":"times","entity":"company","period":"2025","scope":"合并","evidenceId":"ev-rounded"}
        ]}));
        s[0]["findingIds"] = json!(["f", "rounded"]);
        assert_eq!(resolve(&e, &f, &s)["status"], "conflicting_evidence");
        s[0]["body"] = json!("核验后采用 {{claim:interest@2025#合并!f}}。");
        let d = resolve(&e, &f, &s);
        assert_eq!(d["status"], "declined");
        assert_eq!(d["tests"][0]["findingId"], "f");
        s[0]["body"] = json!("采用 {{claim:interest@2025#合并!rounded}}。");
        assert_eq!(resolve(&e, &f, &s)["status"], "needs_full_assessment");
        s[0]["body"] =
            json!("{{claim:interest@2025#合并!f}} 与 {{claim:interest@2025#合并!rounded}}");
        assert_eq!(resolve(&e, &f, &s)["status"], "conflicting_evidence");
        s[0]["body"] = json!("{{claim:interest@2025#合并!missing}}");
        assert_eq!(resolve(&e, &f, &s)["tests"][0]["status"], "needs_evidence");
        s[0]["body"] = json!("{{claim:interest@2025#母公司!f}}");
        assert_eq!(resolve(&e, &f, &s)["status"], "conflicting_evidence");
    }
    #[test]
    fn all_gates_pass_does_not_invent_a_score_or_approval() {
        let (e, mut f, s) = case();
        f[0]["claims"][0]["value"] = json!(2.0);
        for year in [2023, 2024, 2025] {
            f[0]["claims"].as_array_mut().unwrap().push(json!({"metric":"cash","value":100,"unit":"cny","entity":"company","period":year.to_string(),"scope":"合并","evidenceId":"ev"}));
        }
        let d = resolve(&e, &f, &s);
        assert_eq!(d["status"], "needs_full_assessment");
        assert!(d["incrementalLimitCny"].is_null());
    }
}
