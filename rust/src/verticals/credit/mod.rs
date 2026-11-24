//! Existing credit behavior, extracted without changing rules or rendered output.
mod assessment;
mod builder;
mod checks;
mod decision;
mod presentation;
mod review;
use crate::domain::adapter::{BusinessText, DomainAdapter, RoleHint};
use crate::domain::build::BuildIssue;
use crate::scenario::decisions::OptionText;
use crate::scenario::schema::{
    DeliveryDef, DeliverySectionDef, EditableScenario, EffectiveScenario,
};
use serde_json::Value;

pub struct CreditAdapter;
impl DomainAdapter for CreditAdapter {
    fn supports_decision_policy(&self) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "credit"
    }
    fn resolve_decision(&self, e: &EffectiveScenario, f: &[Value], s: &[Value]) -> Value {
        decision::resolve(e, f, s)
    }
    fn decision_markdown(&self, d: &Value) -> String {
        decision::markdown(d)
    }
    fn resolve_assessment(
        &self,
        d: &Value,
        o: &crate::assurance::Obligation,
        a: &Value,
        s: Option<&Value>,
    ) -> Option<Value> {
        assessment::resolve(d, o, a, s)
    }
    fn review_options(&self, e: &EditableScenario, i: &BuildIssue) -> Option<Vec<OptionText>> {
        review::options(e, i)
    }
    fn display_number(&self, c: &Value) -> (f64, String) {
        presentation::display_number(c)
    }
    fn assurance_markdown(&self, a: &Value) -> String {
        presentation::markdown(a)
    }
    fn assurance_overview(&self, a: &Value) -> String {
        presentation::overview(a)
    }
    fn policy_markdown(&self, a: &Value) -> String {
        presentation::policy_markdown(a)
    }
    fn decorate_report(
        &self,
        m: String,
        a: &Value,
        c: &[DeliverySectionDef],
        complete: bool,
    ) -> String {
        presentation::decorate_report(m, a, c, complete)
    }
    fn metric_aliases(&self, m: &str) -> Vec<&'static str> {
        checks::metric_aliases(m)
    }
    fn is_assumption(&self, m: &str) -> bool {
        m.starts_with("sensitivity.assumptions.")
    }
    fn is_sensitivity_metric(&self, m: &str) -> bool {
        m.starts_with("sensitivity.")
    }
    fn is_sensitivity_claim(&self, c: &Value) -> bool {
        self.is_sensitivity_metric(c["metric"].as_str().unwrap_or(""))
            || c.get("derivation")
                .is_some_and(|v| v["ruleId"].as_str().unwrap_or("").contains("SENS"))
    }
    fn presentation_issues(&self, s: &Value, f: &[&Value], b: &str) -> Vec<Value> {
        checks::presentation_issues(s, f, b)
    }
    fn matches_issue_excerpt(&self, code: &str, text: &str) -> bool {
        code != "PRICE_CHANGE_UNIT_CONFLICT" || text.contains("售价") || text.contains("价格")
    }
    fn metric_interpretation_issues(&self, s: &Value, c: &[Value], b: &str) -> Vec<Value> {
        checks::metric_interpretation_issues(s, c, b)
    }
    fn subject_aliases(&self) -> &'static [&'static str] {
        &["本公司", "本企业", "本主体", "借款人"]
    }
    fn matches_decision_scope(
        &self,
        o: &crate::assurance::Obligation,
        c: &Value,
        d: &Value,
    ) -> bool {
        (o.section == "industry" || c["entity"] == d["entity"])
            && (!matches!(o.section.as_str(), "financial" | "recommendation")
                || crate::calculation::canonical_scope(c["scope"].as_str().unwrap_or(""))
                    == d["scope"].as_str().unwrap_or("").trim())
    }
    fn business_text(&self, kind: BusinessText) -> &'static str {
        match kind {
        BusinessText::ObservationWindow => "月均指标被标成单日/期末时点；必须取得真实同口径月均及来源后更新claim，不能只改表头、用少数周点位代替月均或以准入否决豁免此要求",
        BusinessText::MissingCoverage => "授信结论已有依据，但完整报告仍缺少必需的数据或测算。请补充下列资料或明确可采用的口径，答复后继续相关章节。",
        BusinessText::FormalImpact => "正式授信结论与发布",
        BusinessText::RestrictedDelivery => "受限研究交付：{}。不得作为完整标准通过、正式审批或新增授信依据。",
    }
    }
    fn role_hints(&self) -> &'static [RoleHint] {
        builder::ROLE_HINTS
    }
    fn hint_keywords(&self, t: &str) -> Vec<usize> {
        builder::hint_keywords(t)
    }
    fn domain(&self, t: &str) -> &'static str {
        builder::domain(t)
    }
    fn delivery_for(&self, d: &str) -> DeliveryDef {
        builder::delivery_for(d)
    }
    fn template_conflicts(&self, d: &str, t: &str) -> bool {
        builder::template_conflicts(d, t)
    }
}
