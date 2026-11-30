//! Deployment-selected business behavior. Core owns evidence, permissions,
//! persistence and enforcement; adapters return values, never mutate runtime state.
//! Wire contracts stay compatible with previously frozen scenarios.
use crate::domain::build::BuildIssue;
use crate::scenario::decisions::OptionText;
use crate::scenario::schema::{
    DeliveryDef, DeliverySectionDef, EditableScenario, EffectiveScenario,
};
use serde_json::Value;

pub type RoleHint = (&'static str, &'static str, &'static str, &'static str);

pub trait DomainAdapter: Sync {
    fn id(&self) -> &'static str;
    fn supports_decision_policy(&self) -> bool {
        false
    }
    fn version(&self) -> &'static str {
        "1"
    }
    fn resolve_decision(
        &self,
        _e: &EffectiveScenario,
        _findings: &[Value],
        _sections: &[Value],
    ) -> Value {
        Value::Null
    }
    fn decision_markdown(&self, _decision: &Value) -> String {
        String::new()
    }
    fn resolve_assessment(
        &self,
        _decision: &Value,
        _obligation: &crate::assurance::Obligation,
        _assessment: &Value,
        _section: Option<&Value>,
    ) -> Option<Value> {
        None
    }
    fn review_options(
        &self,
        _e: &EditableScenario,
        _issue: &BuildIssue,
    ) -> Option<Vec<OptionText>> {
        None
    }
    fn display_number(&self, claim: &Value) -> (f64, String) {
        (
            claim["value"].as_f64().unwrap_or(0.0),
            claim["unit"].as_str().unwrap_or("").to_string(),
        )
    }
    fn assurance_markdown(&self, _assurance: &Value) -> String {
        String::new()
    }
    fn assurance_overview(&self, _assurance: &Value) -> String {
        String::new()
    }
    fn policy_markdown(&self, _assurance: &Value) -> String {
        String::new()
    }
    fn decorate_report(
        &self,
        markdown: String,
        _assurance: &Value,
        _contract: &[DeliverySectionDef],
        _complete: bool,
    ) -> String {
        markdown
    }
    fn metric_aliases(&self, _metric: &str) -> Vec<&'static str> {
        Vec::new()
    }
    fn is_assumption(&self, _metric: &str) -> bool {
        false
    }
    fn is_sensitivity_metric(&self, _metric: &str) -> bool {
        false
    }
    fn is_sensitivity_claim(&self, _claim: &Value) -> bool {
        false
    }
    fn presentation_issues(
        &self,
        _section: &Value,
        _findings: &[&Value],
        _body: &str,
    ) -> Vec<Value> {
        Vec::new()
    }
    fn matches_issue_excerpt(&self, _code: &str, _text: &str) -> bool {
        true
    }
    fn metric_interpretation_issues(
        &self,
        _section: &Value,
        _claims: &[Value],
        _body: &str,
    ) -> Vec<Value> {
        Vec::new()
    }
    fn subject_aliases(&self) -> &'static [&'static str] {
        &["本主体"]
    }
    fn matches_decision_scope(
        &self,
        _o: &crate::assurance::Obligation,
        c: &Value,
        d: &Value,
    ) -> bool {
        c["entity"] == d["entity"] && c["scope"] == d["scope"]
    }
    fn business_text(&self, kind: BusinessText) -> &'static str {
        kind.generic()
    }
    /// Default section key targeted when formal-decision completion is blocked.
    fn decision_section_key(&self) -> &'static str {
        "summary"
    }
    /// Optional domain-specific formatting for a raw source URL/title (for
    /// example, extracting a filing title from an exchange mirror JSON body).
    fn format_source_label(
        &self,
        _raw_title: &str,
        _source_url: &str,
        _content: Option<&str>,
    ) -> Option<String> {
        None
    }
    /// Optional domain-specific default authority policy when no package
    /// supplies `assets.authority`. Core defaults to a neutral policy.
    fn default_authority_policy(&self) -> Option<crate::source::AuthorityPolicy> {
        None
    }
    fn role_hints(&self) -> &'static [RoleHint] {
        &[]
    }
    fn hint_keywords(&self, _text: &str) -> Vec<usize> {
        Vec::new()
    }
    fn domain(&self, _text: &str) -> &'static str {
        "generic"
    }
    fn template_conflicts(&self, _domain: &str, _template: &str) -> bool {
        false
    }
    fn delivery_for(&self, _domain: &str) -> DeliveryDef {
        let mut delivery = DeliveryDef::default();
        delivery.summary = "按业务目标输出结构化交付物，保留依据与缺口".into();
        delivery.evidence_required = true;
        delivery.sections = [
            ("summary", "结论摘要", "用可复核的事实概括处理结果"),
            ("findings", "主要发现", "逐条列出发现与依据"),
            ("risks", "风险与缺口", "列出风险和仍待确认的信息"),
            ("next_steps", "后续动作", "给出下一步建议和负责人"),
        ]
        .into_iter()
        .map(|(key, title, requirement)| DeliverySectionDef {
            key: key.into(),
            title: title.into(),
            requirement: requirement.into(),
            ..Default::default()
        })
        .collect();
        delivery.template = crate::scenario::service::render_template_from_sections(&delivery);
        delivery
    }
}

pub fn active() -> &'static dyn DomainAdapter {
    crate::composition::domain_adapter()
}

/// Neutral implementation for a framework-only build; has no business policy.
pub struct GenericAdapter;
impl DomainAdapter for GenericAdapter {
    fn id(&self) -> &'static str {
        "generic"
    }
}

#[derive(Clone, Copy)]
pub enum BusinessText {
    ObservationWindow,
    MissingCoverage,
    FormalImpact,
    RestrictedDelivery,
    UnresolvedReportText,
    PolicyRejectionFootnote,
    DecisionNotResolvedMessage,
    DecisionNotResolvedNotice,
}
impl BusinessText {
    fn generic(self) -> &'static str {
        match self {
        Self::ObservationWindow => "月均指标被标成单日/期末时点；必须取得真实同口径月均及来源后更新claim，不能只改表头或用少数周点位代替月均",
        Self::MissingCoverage => "完整报告仍缺少必需的数据或测算。请补充下列资料或明确可采用的口径，答复后继续相关章节。",
        Self::FormalImpact => "正式业务结论与发布",
        Self::RestrictedDelivery => "受限研究交付：{}。不得作为完整标准通过或正式审批依据。",
        Self::UnresolvedReportText => "正式报告正文包含未闭环占位。先取证或询问用户；已触发否决时明确记录拒绝结论及该项目对本次拒绝的适用范围，不可宣称未调查的事实已核实。",
        Self::PolicyRejectionFootnote => "\n上述风险已纳入拒绝决定；不以附加条件覆盖已触发的底线否决。\n\n",
        Self::DecisionNotResolvedMessage => "研究稿已保存，但正式业务决策仍需要补证或规则授权",
        Self::DecisionNotResolvedNotice => "研究报告已保存；正式业务决策仍需处理业务决定请求。现有证据和报告均已保留，不依赖本问题的工作继续执行，答复后恢复对应修复。",
    }
    }
}
pub fn business_text(kind: BusinessText) -> &'static str {
    active().business_text(kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn generic_adapter_has_no_business_decision_or_inferred_metric_format() {
        let adapter = GenericAdapter;
        assert!(adapter
            .resolve_decision(&EffectiveScenario::default(), &[], &[])
            .is_null());
        assert_eq!(
            adapter
                .display_number(&json!({"metric":"customer.margin","unit":"ratio","value":0.42})),
            (0.42, "ratio".into())
        );
        assert!(adapter.metric_aliases("customer.revenue").is_empty());
        assert!(adapter
            .review_options(&EditableScenario::default(), &BuildIssue::default())
            .is_none());
        assert_eq!(
            adapter.decorate_report("original".into(), &Value::Null, &[], false),
            "original"
        );
        assert!(adapter.delivery_for("generic").evidence_required);
        #[cfg(not(feature = "vertical-credit"))]
        {
            let mut delivery = DeliveryDef::default();
            assert!(ensure_compatible(&delivery).is_ok());
            delivery.decision_policy = Some(Default::default());
            assert!(ensure_compatible(&delivery).is_err());
        }
    }
}

/// Refuse unsupported business policy rather than silently omitting it in a core build.
pub fn ensure_compatible(delivery: &DeliveryDef) -> crate::error::ApiResult<()> {
    if delivery.decision_policy.is_some() && !active().supports_decision_policy() {
        return Err(crate::error::ApiError::conflict(
            "DOMAIN_ADAPTER_INCOMPATIBLE",
            "当前部署的领域适配器不支持此业务决策协议，请使用对应的垂类构建产物",
        ));
    }
    Ok(())
}
