//! Deterministic, evidence-bound admission decisions. Never promotes missing
//! observations to facts or treats a passed gate as an approved credit facility.
use crate::scenario::schema::EffectiveScenario;
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DecisionPolicy {
    pub knowledge_ref: String,
    /// How failed gates are treated: `veto` (legacy) or `condition` (approval
    /// precondition that does not override the scorecard grade). Skipped when
    /// unset so legacy delivery digests and recorded reviews stay valid.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub semantics: String,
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
/// Dispatch through the deployment's adapter; retain the historical wire schema.
pub fn resolve(e: &EffectiveScenario, findings: &[Value], sections: &[Value]) -> Value {
    crate::domain::adapter::active().resolve_decision(e, findings, sections)
}
pub fn markdown(decision: &Value) -> String {
    crate::domain::adapter::active().decision_markdown(decision)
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
