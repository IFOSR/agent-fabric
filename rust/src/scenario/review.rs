//! Business issue reviews are distinct from a package author's disposition notes.
//! Static checks identify machine-checkable errors; humans correct and confirm semantics.
use super::{digest_text, schema::EditableScenario};
use crate::domain::{build::BuildIssue, LintIssue};
use serde_json::json;

pub fn assets_digest(editable: &EditableScenario, item: &BuildIssue) -> String {
    digest_text(&json!({
        "knowledge": editable.knowledge.iter().filter(|k| item.asset_refs.contains(&k.id))
            .map(|k| (&k.id, &k.text)).collect::<Vec<_>>(),
        "rules": editable.rules.iter().filter(|r| item.asset_refs.contains(&r.id))
            .map(|r| (&r.id, &r.business_meaning, &r.metric, &r.op, r.value, &r.unit, &r.expr, &r.inputs, &r.constraints)).collect::<Vec<_>>(),
        "instructions": if item.asset_refs.is_empty() { &editable.delivery.instructions } else { "" },
    }).to_string())
}

pub fn review_digest(editable: &EditableScenario, item: &BuildIssue) -> String {
    digest_text(&json!({"issue": item, "assets": assets_digest(editable, item),
        "delivery": editable.delivery, "roles": editable.roles,
        "packages": editable.domain_package_refs}).to_string())
}

pub fn validate(editable: &EditableScenario) -> Vec<LintIssue> {
    let mut issues = Vec::new();
    if let Some(build) = &editable.build_report {
        for item in &build.plan.issues {
            // A problem wholly outside the compiled scope is provenance only.
            if item.status == "excluded"
                && !item.asset_refs.iter().any(|id| editable.knowledge.iter().any(|k| &k.id == id)
                    || editable.rules.iter().any(|r| &r.id == id))
                && !item.modules.iter().any(|id| build.retained_modules.iter().any(|m| &m.id == id)) {
                continue;
            }
            let reviewed = editable.domain_issue_reviews.get(&item.id).is_some_and(|r|
                !r.note.trim().is_empty() && !r.by.is_empty() && !r.at.is_empty()
                && r.digest == review_digest(editable, item));
            if !reviewed {
                issues.push(LintIssue {
                    code: "BUSINESS_ISSUE_REQUIRES_CORRECTION".into(), severity: "error".into(),
                    pointer: format!("/build/issues/{}", item.id),
                    message: format!("{}。请修改涉及的知识或规则，说明统一后的口径并确认，再提交校验。涉及：{}；来源：{}",
                        item.message, item.asset_refs.join("、"), item.sources.join("；")),
                });
            }
        }
    }
    // Rules with the same meaning, metric and applicability cannot silently
    // declare two different thresholds. Different business meanings remain valid.
    for (i, a) in editable.rules.iter().enumerate().filter(|(_, r)| r.check == "threshold") {
        for b in editable.rules.iter().skip(i + 1).filter(|r| r.check == "threshold") {
            if a.metric == b.metric && a.unit == b.unit && a.business_meaning == b.business_meaning
                && !a.business_meaning.trim().is_empty() && a.affects == b.affects
                && a.category == b.category && (a.op != b.op || a.value != b.value) {
                issues.push(LintIssue { code: "BUSINESS_THRESHOLD_CONFLICT".into(), severity: "error".into(),
                    pointer: format!("/rules/{}", a.id),
                    message: format!("规则「{}」与「{}」对同一事项「{}」使用不同阈值（{} {} / {} {}）。请统一阈值或明确各自适用范围。",
                        a.id, b.id, a.business_meaning, a.op, a.value, b.op, b.value), });
            }
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::build::BuildReport;
    use crate::scenario::schema::{DomainIssueReview, KnowledgeDef};
    #[test]
    fn legacy_resolved_and_stale_confirmation_do_not_clear_business_issues() {
        let mut editable = EditableScenario::default();
        let item = BuildIssue { id: "conflict".into(), message: "两份来源阈值不一致".into(),
            status: "resolved".into(), resolution: "暂不计算".into(), asset_refs: vec!["K1".into()], ..Default::default() };
        editable.build_report = Some(BuildReport::default());
        editable.build_report.as_mut().unwrap().plan.issues.push(item.clone());
        editable.knowledge.push(KnowledgeDef { id: "K1".into(), text: "阈值 70".into(), ..Default::default() });
        assert_eq!(validate(&editable).len(), 1);
        editable.knowledge[0].text = "经原件核对，统一阈值为 75".into();
        editable.domain_issue_reviews.insert(item.id.clone(), DomainIssueReview {
            choice: None, digest: review_digest(&editable, &item), note: "已核对生效原件并统一".into(), by: "manager".into(), at: "now".into() });
        assert!(validate(&editable).is_empty());
        editable.knowledge[0].text = "阈值 90".into();
        assert_eq!(validate(&editable).len(), 1);
    }
    #[test]
    fn conflicting_thresholds_still_block_without_issue_ledger() {
        let mut editable = EditableScenario::default();
        let a = crate::domain::RuleDef { id: "a".into(), check: "threshold".into(), metric: "score".into(),
            business_meaning: "准入下限".into(), op: ">=".into(), value: 75.0, ..Default::default() };
        let mut b = a.clone(); b.id = "b".into(); b.value = 90.0;
        editable.rules = vec![a, b];
        assert_eq!(validate(&editable)[0].code, "BUSINESS_THRESHOLD_CONFLICT");
        editable.rules[1].value = 75.0;
        assert!(validate(&editable).is_empty());
    }
}
