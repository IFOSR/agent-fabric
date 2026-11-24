use crate::assurance::Obligation;
use serde_json::{json, Value};
fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}
fn array(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array()
        .cloned()
        .unwrap_or_else(|| serde_json::from_str(v[k].as_str().unwrap_or("[]")).unwrap_or_default())
}
pub fn resolve(
    decision: &Value,
    o: &Obligation,
    assessment: &Value,
    section: Option<&Value>,
) -> Option<Value> {
    if decision["status"] == "declined"
        && !o.metrics.is_empty()
        && text(&assessment, "status") != "not_applicable"
    {
        return Some(json!({"obligationId":o.id,"status":"decision_resolved",
                "analysis":"按已核验偿债底线作出拒绝决定；本项不用于推导无风险事实或完整评分",
                "creditImpact":"不得覆盖已触发的偿债否决条件",
                "nextAction":"本次新增申请拒绝；存量按原合同管理；新的申请另行完整审查",
                "findingIds":section.map(|s|array(s,"findingIds")).unwrap_or_default(),
                "resolutionPolicy":decision["policyRef"],"decisionProof":decision["tests"]}));
    }
    None
}
