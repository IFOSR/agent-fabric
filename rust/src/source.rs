//! Source authority classification.
//!
//! Authority describes **provenance**, not who uploaded the file. It is derived
//! on the server from the retrieval URL (or an explicit server-side override),
//! so a fetcher can produce an A-level evidence without any human step.
//!
//!   A  primary, official, reproducible (exchange filing, regulator, statistics,
//!      government gazette, annual report hosted by the exchange/company filing
//!      system)
//!   B  secondary (media reprint, association/research report, company website,
//!      unknown non-official host)
//!   C  user-provided material, search result page, social/UGC, unknown kind

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Neutral default primary hosts when neither a domain package nor a vertical
/// adapter supplies an authority policy. Domain-specific registries (exchanges,
/// industry regulators, etc.) belong in the domain package's `authority.yaml`
/// or the selected `DomainAdapter::default_authority_policy`.
const NEUTRAL_PRIMARY_HOSTS: &[&str] = &["gov.cn"];

/// Hosts that must never be used as evidence (search results, UGC, social).
const NON_EVIDENCE_HOSTS: &[&str] = &[
    "duckduckgo.com",
    "bing.com",
    "google.com",
    "baidu.com",
    "so.com",
    "sogou.com",
    "sm.cn",
    "search.yahoo.com",
    "xueqiu.com",
    "weibo.com",
    "zhihu.com",
    "toutiao.com",
    "douyin.com",
    "baike.baidu.com",
    "wikipedia.org",
];

fn host_matches(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{}", domain))
}

fn host_of(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split('@')
        .last()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') {
        None
    } else {
        Some(host)
    }
}

/// Declarative A/B/C policy. Core ships with a neutral baseline; a domain
/// package overrides it via `assets.authority`, and a deployment may register
/// individual sources or host display labels.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorityPolicy {
    /// Hosts whose content is a primary source.
    #[serde(default = "default_primary_hosts")]
    pub primary_hosts: Vec<String>,
    /// Hosts that must never be used as evidence.
    #[serde(default = "default_non_evidence_hosts")]
    pub non_evidence_hosts: Vec<String>,
    /// Document-name keywords that are eligible for A once an origin URL is given.
    #[serde(default = "default_primary_doc_types")]
    pub primary_doc_types: Vec<String>,
    /// User uploads are leads by default; they may be elevated only with a
    /// verifiable origin or an institution registration.
    #[serde(default = "default_material_level")]
    pub material_default: String,
    /// Optional human-readable labels for known hosts (e.g. `gov.cn -> 中国政府机构`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub host_labels: BTreeMap<String, String>,
}

fn default_primary_hosts() -> Vec<String> {
    if let Some(policy) = crate::domain::adapter::active().default_authority_policy() {
        return policy.primary_hosts;
    }
    NEUTRAL_PRIMARY_HOSTS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}
pub(crate) fn default_non_evidence_hosts() -> Vec<String> {
    NON_EVIDENCE_HOSTS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}
fn default_primary_doc_types() -> Vec<String> {
    if let Some(policy) = crate::domain::adapter::active().default_authority_policy() {
        return policy.primary_doc_types;
    }
    Vec::new()
}
fn default_material_level() -> String {
    "C".into()
}
fn default_host_labels() -> BTreeMap<String, String> {
    if let Some(policy) = crate::domain::adapter::active().default_authority_policy() {
        return policy.host_labels;
    }
    let mut map = BTreeMap::new();
    map.insert("gov.cn".into(), "政府官方机构".into());
    map
}

impl Default for AuthorityPolicy {
    fn default() -> Self {
        if let Some(policy) = crate::domain::adapter::active().default_authority_policy() {
            return policy;
        }
        Self {
            primary_hosts: NEUTRAL_PRIMARY_HOSTS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            non_evidence_hosts: default_non_evidence_hosts(),
            primary_doc_types: Vec::new(),
            material_default: default_material_level(),
            host_labels: default_host_labels(),
        }
    }
}

impl AuthorityPolicy {
    /// Resolve a configured display label for `host` (exact or suffix match).
    pub fn host_label(&self, host: &str) -> Option<&str> {
        let lower = host.trim().to_ascii_lowercase();
        if let Some(label) = self.host_labels.get(&lower) {
            return Some(label.as_str());
        }
        self.host_labels
            .iter()
            .filter(|(domain, _)| host_matches(&lower, domain))
            .max_by_key(|(domain, _)| domain.len())
            .map(|(_, label)| label.as_str())
    }

    pub fn subject(&self, host: &str) -> &'static str {
        if self
            .non_evidence_hosts
            .iter()
            .any(|domain| host_matches(host, domain))
        {
            "C"
        } else if self
            .primary_hosts
            .iter()
            .any(|domain| host_matches(host, domain))
        {
            "A"
        } else {
            "B"
        }
    }

    pub fn is_primary_doc(&self, name: &str) -> bool {
        self.primary_doc_types
            .iter()
            .any(|keyword| name.contains(keyword.as_str()))
    }
}

pub fn level_of(value: &str) -> Option<&'static str> {
    match value {
        "A" => Some("A"),
        "B" => Some("B"),
        "C" => Some("C"),
        _ => None,
    }
}

/// Classify one artifact/evidence source using the frozen policy. `meta.authority` is an explicit
/// server-side override (institutional registration); it is never taken from an
/// agent request.
pub fn authority_for(kind: &str, meta: &Value, name: &str) -> &'static str {
    authority_with(&AuthorityPolicy::default(), kind, meta, name)
}

pub fn authority_with(
    policy: &AuthorityPolicy,
    kind: &str,
    meta: &Value,
    name: &str,
) -> &'static str {
    if meta["docType"] == "scenario-assumption" || meta["docType"] == "frozen-calculation-parameter"
    {
        return "C";
    }
    // Institution registration wins (admin sets this, never an agent request).
    if let Some(level) = meta
        .get("authority")
        .and_then(Value::as_str)
        .and_then(level_of)
    {
        return level;
    }
    match kind {
        "web_source" => {
            let url = meta
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(name);
            match host_of(url) {
                None => "C",
                Some(host) => policy.subject(&host),
            }
        }
        "rag_document" => {
            // The offline corpus declares a source level in its profile. It is
            // recorded for provenance only; it never rejects a valid finding.
            meta.get("sourceLevel")
                .and_then(Value::as_str)
                .and_then(level_of)
                .unwrap_or("C")
        }
        "material" => {
            // A user upload can be elevated when the uploader declares a
            // verifiable origin on a primary host. Without it the file is a lead.
            let origin = meta
                .get("originUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !origin.is_empty() {
                if let Some(host) = host_of(origin) {
                    let level = policy.subject(&host);
                    if level == "A" {
                        return "A";
                    }
                    if level == "B" {
                        return "B";
                    }
                }
            }
            let declared = meta.get("docType").and_then(Value::as_str).unwrap_or("");
            let eligible = policy.is_primary_doc(declared) || policy.is_primary_doc(name);
            if eligible {
                // Still C: eligibility needs an origin or institutional sign-off.
                return "C";
            }
            level_of(&policy.material_default).unwrap_or("C")
        }
        _ => "C",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn web(url: &str) -> &'static str {
        authority_for("web_source", &json!({ "url": url }), url)
    }

    #[test]
    fn policy_is_configurable() {
        let mut policy = AuthorityPolicy::default();
        policy.primary_hosts.push("bank.example.com".into());
        assert_eq!(
            authority_with(
                &policy,
                "web_source",
                &json!({ "url": "https://bank.example.com/a" }),
                ""
            ),
            "A"
        );
        // Non-primary hosts still fall back to B.
        assert_eq!(
            authority_with(
                &policy,
                "web_source",
                &json!({ "url": "https://other.example.com/a" }),
                ""
            ),
            "B"
        );
    }

    #[test]
    fn host_labels_resolve_by_exact_or_suffix_match() {
        let mut policy = AuthorityPolicy::default();
        policy
            .host_labels
            .insert("inspection.example.org".into(), "特种设备检验平台".into());
        assert_eq!(
            policy.host_label("static.inspection.example.org"),
            Some("特种设备检验平台")
        );
        assert_eq!(policy.host_label("unknown.example.net"), None);
    }

    #[test]
    fn uploads_are_elevated_only_with_a_primary_origin() {
        let mut policy = AuthorityPolicy::default();
        if !policy.primary_hosts.iter().any(|h| h == "gov.cn") {
            policy.primary_hosts.push("gov.cn".into());
        }
        let upload =
            |meta: serde_json::Value| authority_with(&policy, "material", &meta, "官方批文.pdf");
        assert_eq!(upload(json!({})), "C");
        assert_eq!(
            upload(json!({ "originUrl": "https://www.stats.gov.cn/x.pdf" })),
            "A"
        );
        assert_eq!(
            upload(json!({ "originUrl": "https://media.example.com/x.html" })),
            "B"
        );
        assert_eq!(
            upload(json!({ "authority": "A" })),
            "A",
            "institution registration wins"
        );
    }

    #[cfg(feature = "vertical-credit")]
    #[test]
    fn exchange_and_regulator_pages_are_primary() {
        assert_eq!(
            web("https://static.sse.com.cn/disclosure/listedinfo/announcement/c/new/2026-04-29/601012_20260429_9H2T.pdf"),
            "A"
        );
        assert_eq!(
            web("https://www.cninfo.com.cn/new/disclosure/detail?stockCode=601012"),
            "A"
        );
        assert_eq!(
            web("http://www.nea.gov.cn/2026-01/20/c_1310780000.htm"),
            "A"
        );
        assert_eq!(
            web("https://www.stats.gov.cn/sj/zxfb/202601/t20260120_1.html"),
            "A"
        );
        assert_eq!(web("https://www.sec.gov/Archives/edgar/data/1/x.htm"), "A");
    }

    #[test]
    fn media_and_company_sites_are_secondary() {
        assert_eq!(web("https://finance.sina.com.cn/stock/601012.html"), "B");
        assert_eq!(web("https://www.longi.com/cn/news/1.html"), "B");
        assert_eq!(web("https://www.cpia.org.cn/news/1.html"), "B");
    }

    #[test]
    fn search_and_social_pages_are_not_evidence() {
        assert_eq!(web("https://duckduckgo.com/?q=%E9%9A%86%E5%9F%BA"), "C");
        assert_eq!(web("https://xueqiu.com/S/SH601012"), "C");
        assert_eq!(web("https://baike.baidu.com/item/x"), "C");
    }

    #[test]
    fn lookalike_domains_do_not_pass_suffix_check() {
        assert_eq!(web("https://fakegov.cn/a"), "B");
        assert_eq!(web("https://ssse.com.cn.evil.example/a"), "B");
    }

    #[test]
    fn uploads_are_leads_not_primary_sources() {
        assert_eq!(authority_for("material", &json!({}), "年报摘要.xlsx"), "C");
    }

    #[test]
    fn explicit_registration_override_wins() {
        assert_eq!(
            authority_for("material", &json!({ "authority": "A" }), "银行盖章件.pdf"),
            "A"
        );
    }
}
