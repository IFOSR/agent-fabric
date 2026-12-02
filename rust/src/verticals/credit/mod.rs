//! Existing credit behavior, extracted without changing rules or rendered output.
mod assessment;
mod builder;
mod checks;
mod decision;
mod presentation;
mod review;
mod scorecard;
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
        BusinessText::UnresolvedReportText => "正式报告正文包含未闭环占位。先取证或询问用户；已触发否决时明确记录不授信及该项目对本次拒绝的适用范围，不可宣称未调查的事实已核实。",
        BusinessText::PolicyRejectionFootnote => "\n上述风险已纳入拒绝决定；不以附加条件覆盖偿债否决。\n\n",
        BusinessText::DecisionNotResolvedMessage => "研究稿已保存，但正式授信决策仍需要补证或政策授权",
        BusinessText::DecisionNotResolvedNotice => "研究报告已保存；正式授信仍需处理业务决定请求。现有证据和报告均已保留，不依赖本问题的工作继续执行，答复后恢复对应修复。",
    }
    }
    fn decision_section_key(&self) -> &'static str {
        "recommendation"
    }
    fn format_source_label(
        &self,
        _raw_title: &str,
        source_url: &str,
        content: Option<&str>,
    ) -> Option<String> {
        let parsed = reqwest::Url::parse(source_url).ok()?;
        let host = parsed.host_str()?;
        if !host.contains("eastmoney.com") {
            return None;
        }
        if let Some(raw) = content {
            if let Ok(doc) = serde_json::from_str::<Value>(raw) {
                if let Some(title) = doc["data"]["notice_title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                {
                    let page = parsed
                        .query_pairs()
                        .find(|(k, _)| k == "page_index")
                        .map(|(_, v)| v.into_owned());
                    return Some(format!(
                        "{}{}（东方财富公告镜像）",
                        title,
                        page.map(|p| format!(" · 分页 {}", p)).unwrap_or_default()
                    ));
                }
            }
        }
        Some("东方财富公开数据或公告镜像".into())
    }
    fn default_authority_policy(&self) -> Option<crate::source::AuthorityPolicy> {
        Some(crate::source::AuthorityPolicy {
            primary_hosts: [
                "sse.com.cn",
                "szse.cn",
                "cninfo.com.cn",
                "bse.cn",
                "neeq.com.cn",
                "chinaclear.cn",
                "gov.cn",
                "pbc.gov.cn",
                "nfra.gov.cn",
                "csrc.gov.cn",
                "ndrc.gov.cn",
                "stats.gov.cn",
                "nea.gov.cn",
                "miit.gov.cn",
                "mof.gov.cn",
                "customs.gov.cn",
                "samr.gov.cn",
                "chinabond.com.cn",
                "sec.gov",
                "federalregister.gov",
                "europa.eu",
                "ecb.europa.eu",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            non_evidence_hosts: crate::source::default_non_evidence_hosts(),
            primary_doc_types: [
                "年度报告",
                "年报",
                "审计报告",
                "招股说明书",
                "公告",
                "监管处罚",
                "行政处罚",
                "统计公报",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            material_default: "C".into(),
            host_labels: [
                ("sse.com.cn", "上海证券交易所"),
                ("szse.cn", "深圳证券交易所"),
                ("cninfo.com.cn", "巨潮资讯网"),
                ("bse.cn", "北京证券交易所"),
                ("neeq.com.cn", "全国股转系统"),
                ("chinaclear.cn", "中国结算"),
                ("gov.cn", "中国政府机构"),
                ("pbc.gov.cn", "中国人民银行"),
                ("nfra.gov.cn", "国家金融监督管理总局"),
                ("csrc.gov.cn", "中国证监会"),
                ("ndrc.gov.cn", "国家发展改革委"),
                ("stats.gov.cn", "国家统计局"),
                ("nea.gov.cn", "国家能源局"),
                ("miit.gov.cn", "工业和信息化部"),
                ("mof.gov.cn", "财政部"),
                ("customs.gov.cn", "海关总署"),
                ("samr.gov.cn", "国家市场监督管理总局"),
                ("chinabond.com.cn", "中国债券信息网"),
                ("sec.gov", "美国证券交易委员会"),
                ("federalregister.gov", "美国联邦公报"),
                ("europa.eu", "欧盟机构"),
                ("ecb.europa.eu", "欧洲中央银行"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        })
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
