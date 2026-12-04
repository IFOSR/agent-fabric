//! Editable and effective scenario definitions.
//!
//! `EditableScenario` is what users (through conversation or forms) change.
//! `EffectiveScenario` is the platform-resolved, validated product of that
//! definition. It is persisted immutably and bound to new business tasks.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BusinessDef {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub out_of_scope: String,
    #[serde(default)]
    pub deliverables: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillBinding {
    #[serde(default)]
    pub extension_id: String,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub name: String,
    /// Explicit status derived from extension installation. Never assume ready.
    #[serde(default = "default_status")]
    pub status: String,
}

fn default_status() -> String {
    "INSTALLED".into()
}

impl Default for SkillBinding {
    fn default() -> Self {
        Self {
            extension_id: String::new(),
            digest: String::new(),
            name: String::new(),
            status: default_status(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleDef {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub when_to_use: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub skills: Vec<SkillBinding>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub model_profile: Option<String>,
    #[serde(default)]
    pub is_main: bool,
}

fn default_true() -> bool {
    true
}

impl Default for RoleDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            when_to_use: String::new(),
            enabled: true,
            prompt: String::new(),
            skills: Vec::new(),
            tools: Vec::new(),
            model_profile: None,
            is_main: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeDef {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub source_version_ids: Vec<String>,
    /// confirmed | suggested | pending
    #[serde(default = "default_pending")]
    pub status: String,
    /// metric | method | rule | policy | snapshot | evidence | meta | "" (legacy)
    #[serde(default)]
    pub kind: String,
    /// empty = visible to every role
    #[serde(default)]
    pub roles: Vec<String>,
    /// A | B | C | "" (legacy)
    #[serde(default)]
    pub authority: String,
    #[serde(default)]
    pub as_of: String,
    #[serde(default)]
    pub source_ref: String,
    #[serde(default)]
    pub package_id: String,
}

fn default_pending() -> String {
    "pending".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeliverySectionDef {
    #[serde(default)]
    pub required_tables: std::collections::BTreeMap<String, Vec<String>>,
    /// Reader-facing subsections and presentation requirements, frozen with the domain package.
    #[serde(default)]
    pub required_headings: Vec<String>,
    #[serde(default)]
    pub require_table: bool,
    #[serde(default)]
    pub require_chart: bool,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub requirement: String,
    /// finding key prefixes bound to this section (empty = legacy mapping)
    #[serde(default)]
    pub bind_findings: Vec<String>,
    /// restrict to findings produced by these roles
    #[serde(default)]
    pub bind_roles: Vec<String>,
    /// rendered from unresolved gaps instead of findings
    #[serde(default)]
    pub gap_section: bool,
    /// required sections are enforced by the server-side report gate
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryDef {
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub decision_policy: Option<crate::decision::DecisionPolicy>,
    /// Single-source method manifest (scorecard/grades/gate semantics). Skipped
    /// when absent so serialized digests of legacy scenarios stay unchanged and
    /// recorded business reviews remain valid across the upgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<serde_json::Value>,
    /// Semantic report shape contract (intents/artifacts/fidelity).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_shape: Option<serde_json::Value>,
    /// Declared report types (type -> template/shape/build). Empty keeps the
    /// legacy single report shape behavior.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub report_types: Vec<crate::domain::manifest::ReportTypeDef>,
    /// Explicit authorization for supervisor composition; legacy tasks stay manual.
    #[serde(default)]
    pub auto_compose: bool,
    /// Empty is legacy report delivery; formal_decision cannot finish on research.
    #[serde(default)]
    pub completion_target: String,
    #[serde(default)]
    pub obligations: Vec<crate::assurance::Obligation>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub sections: Vec<DeliverySectionDef>,
    #[serde(default)]
    pub evidence_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointDef {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub fact_key: String,
    #[serde(default = "default_true")]
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginBinding {
    #[serde(default)]
    pub plugin_id: String,
    #[serde(default)]
    pub operation_id: String,
    #[serde(default)]
    pub connection_id: Option<String>,
    #[serde(default = "default_unavailable")]
    pub status: String,
}

fn default_unavailable() -> String {
    "UNAVAILABLE".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FieldSource {
    /// message | source | generated | manual | imported
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub source_ref: Option<String>,
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditableScenario {
    /// Human corrections bound to the exact reviewed business assets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub domain_issue_reviews: BTreeMap<String, DomainIssueReview>,
    #[serde(default)]
    pub domain_metrics: BTreeMap<String, crate::domain::manifest::MetricDef>,
    #[serde(default)]
    pub build_report: Option<crate::domain::build::BuildReport>,
    #[serde(default = "schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub business: BusinessDef,
    #[serde(default)]
    pub roles: BTreeMap<String, RoleDef>,
    #[serde(default)]
    pub knowledge: Vec<KnowledgeDef>,
    #[serde(default)]
    pub delivery: DeliveryDef,
    #[serde(default)]
    pub checkpoints: Vec<CheckpointDef>,
    #[serde(default)]
    pub plugin_bindings: Vec<PluginBinding>,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub gaps: Vec<String>,
    #[serde(default)]
    pub field_sources: BTreeMap<String, FieldSource>,
    /// domain package references (scenario- or repo-relative)
    #[serde(default)]
    pub domain_packages: Vec<String>,
    /// Offline RAG corpus bound to this scenario (domain asset declares it).
    #[serde(default)]
    pub rag_corpus_id: String,
    /// deterministic rules contributed by domain packages
    #[serde(default)]
    pub rules: Vec<crate::domain::RuleDef>,
    /// Skills shipped by domain packages; bound to roles at resolve time.
    #[serde(default)]
    pub package_skills: Vec<crate::domain::PackageSkill>,
    /// packaged composition identity (id/version/digest) for audit
    #[serde(default)]
    pub domain_package_refs: Vec<crate::domain::PackageRef>,
    /// A/B/C classification policy frozen with this definition
    #[serde(default)]
    pub authority: crate::source::AuthorityPolicy,
    /// Domain-declared unit scales, identifier regexes, and scope aliases
    #[serde(default)]
    pub conventions: crate::domain::DomainConventions,
    /// Institutional confirmations/overrides for package assets (id -> record).
    #[serde(default)]
    pub domain_confirmations: BTreeMap<String, DomainConfirmation>,
    /// Deployment-level override of the package A/B/C policy (UI editable).
    #[serde(default)]
    pub authority_override: Option<crate::source::AuthorityPolicy>,
}

fn schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for EditableScenario {
    fn default() -> Self {
        Self {
            domain_issue_reviews: BTreeMap::new(),
            build_report: None,
            schema_version: SCHEMA_VERSION,
            domain_metrics: BTreeMap::new(),
            business: BusinessDef::default(),
            roles: BTreeMap::new(),
            knowledge: Vec::new(),
            delivery: DeliveryDef::default(),
            checkpoints: Vec::new(),
            plugin_bindings: Vec::new(),
            source_ids: Vec::new(),
            gaps: Vec::new(),
            field_sources: BTreeMap::new(),
            domain_packages: Vec::new(),
            rag_corpus_id: String::new(),
            rules: Vec::new(),
            package_skills: Vec::new(),
            domain_package_refs: Vec::new(),
            authority: Default::default(),
            conventions: Default::default(),
            domain_confirmations: BTreeMap::new(),
            authority_override: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainIssueReview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    pub digest: String,
    pub note: String,
    pub by: String,
    pub at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainConfirmation {
    /// confirmed | pending (empty = keep the package value)
    #[serde(default)]
    pub status: String,
    /// A | B | C (empty = keep the package value)
    #[serde(default)]
    pub authority: String,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub note: String,
}

impl EditableScenario {
    pub fn new_empty() -> Self {
        let mut editable = Self::default();
        editable.roles.insert("main".into(), main_role());
        editable
    }

    /// Fields the user (or a deterministic builder) marked as manually
    /// maintained. Regeneration must never silently overwrite these.
    pub fn is_manual(&self, pointer: &str) -> bool {
        self.field_sources
            .get(pointer)
            .map(|s| s.manual)
            .unwrap_or(false)
    }

    pub fn mark_source(
        &mut self,
        pointer: &str,
        kind: &str,
        source_ref: Option<&str>,
        manual: bool,
    ) {
        self.field_sources.insert(
            pointer.to_string(),
            FieldSource {
                kind: kind.to_string(),
                source_ref: source_ref.map(ToString::to_string),
                manual,
                updated_at: Some(crate::db::now_iso()),
            },
        );
    }
}

pub fn main_role() -> RoleDef {
    RoleDef {
        name: "主 Agent".into(),
        description: "承接用户任务，发现可用角色、组织分工、验收子结果并汇总交付。".into(),
        when_to_use: "所有新任务的默认承接者".into(),
        enabled: true,
        prompt: "你是业务主 Agent。先理解用户当前任务目标，读取可用角色目录后决定分工，\
使用 AF 编排工具制定计划、委派专业 Agent、验收结果并汇总交付。不要编造材料中没有的事实；\
涉及业务口径和对外承诺时先询问用户。"
            .into(),
        skills: Vec::new(),
        tools: default_main_tools(),
        model_profile: None,
        is_main: true,
    }
}

pub fn default_main_tools() -> Vec<String> {
    [
        "af.plan",
        "af.plan_update",
        "af.delegate",
        "af.update_assignment",
        "af.recover_execution",
        "af.review_result",
        "af.deliver",
        "af.context_read",
        "af.context_commit",
        "af.ask_user",
        "af.progress",
        "af.progress_snapshot",
        "af.apply_requirement",
        "af.material_list",
        "af.material_read",
        "af.table_parse",
        "af.web_search",
        "af.web_fetch",
        "af.finding_commit",
        "af.calculate",
        "af.report_render",
        "af.archive_report",
        "af.skill_read",
        "af.knowledge_read",
        "af.plugin_call",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub fn default_specialist_tools() -> Vec<String> {
    [
        "af.context_read",
        "af.material_list",
        "af.material_read",
        "af.table_parse",
        "af.web_search",
        "af.web_fetch",
        "af.ask_user",
        "af.progress",
        "af.submit_result",
        "af.skill_read",
        "af.knowledge_read",
        "af.plugin_call",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveSkill {
    #[serde(default)]
    pub extension_id: String,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub resources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedModel {
    #[serde(default)]
    pub profile_id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub max_tokens: u32,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveRole {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub when_to_use: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub is_main: bool,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub prompt_digest: String,
    #[serde(default)]
    pub skills: Vec<EffectiveSkill>,
    #[serde(default)]
    pub requested_tools: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub model: Option<ResolvedModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EffectivePlugin {
    #[serde(default)]
    pub plugin_id: String,
    #[serde(default)]
    pub operation_id: String,
    #[serde(default)]
    pub connection_id: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveScenario {
    #[serde(default)]
    pub build_report: Option<crate::domain::build::BuildReport>,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub scenario_id: String,
    #[serde(default)]
    pub revision_id: String,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub business: BusinessDef,
    #[serde(default)]
    pub roles: BTreeMap<String, EffectiveRole>,
    #[serde(default)]
    pub knowledge: Vec<KnowledgeDef>,
    #[serde(default)]
    pub delivery: DeliveryDef,
    #[serde(default)]
    pub checkpoints: Vec<CheckpointDef>,
    #[serde(default)]
    pub plugins: Vec<EffectivePlugin>,
    #[serde(default)]
    pub gaps: Vec<String>,
    /// Human-readable catalog injected into the main Agent's system prompt.
    #[serde(default)]
    pub role_catalog: String,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    /// deterministic rules frozen into the task snapshot
    #[serde(default)]
    pub rules: Vec<crate::domain::RuleDef>,
    /// installed domain packages (id/version/digest) for audit
    #[serde(default)]
    pub domain_packages: Vec<crate::domain::PackageRef>,
    /// Offline RAG corpus this scenario binds to (frozen per task).
    #[serde(default)]
    pub rag_corpus_id: String,
    /// A/B/C classification policy (frozen per task)
    #[serde(default)]
    pub authority: crate::source::AuthorityPolicy,
    /// Domain-declared unit scales, identifier regexes, and scope aliases (frozen per task)
    #[serde(default)]
    pub conventions: crate::domain::DomainConventions,
}

impl Default for EffectiveScenario {
    fn default() -> Self {
        Self {
            build_report: None,
            schema_version: SCHEMA_VERSION,
            scenario_id: String::new(),
            revision_id: String::new(),
            digest: String::new(),
            business: BusinessDef::default(),
            roles: BTreeMap::new(),
            knowledge: Vec::new(),
            delivery: DeliveryDef::default(),
            checkpoints: Vec::new(),
            plugins: Vec::new(),
            gaps: Vec::new(),
            role_catalog: String::new(),
            warnings: Vec::new(),
            created_at: String::new(),
            rules: Vec::new(),
            domain_packages: Vec::new(),
            rag_corpus_id: String::new(),
            authority: Default::default(),
            conventions: Default::default(),
        }
    }
}

impl EffectiveScenario {
    pub fn enabled_role(&self, id: &str) -> Option<&EffectiveRole> {
        self.roles.get(id).filter(|r| r.enabled)
    }

    /// Manifest shape consumed by the existing snapshot/report/real runtime.
    pub fn snapshot_manifest(&self) -> Value {
        let mut roles = serde_json::Map::new();
        for (id, role) in &self.roles {
            roles.insert(
                id.clone(),
                serde_json::json!({
                    "name": role.name,
                    "description": role.description,
                    "whenToUse": role.when_to_use,
                    "enabled": role.enabled,
                    "prompt": format!("prompts/{}.md", id),
                    "skills": role.skills.iter().map(|s| s.extension_id.clone()).collect::<Vec<_>>(),
                    "tools": role.tools,
                    "modelProfile": role.model.as_ref().map(|m| m.profile_id.clone()),
                    "isMain": role.is_main,
                }),
            );
        }
        serde_json::json!({
            "id": self.scenario_id,
            "version": format!("rev-{}", &self.revision_id.replace("rev_", "")),
            "digest": self.digest,
            "schemaVersion": self.schema_version,
            "business": self.business,
            "roles": roles,
            "knowledge": self.knowledge.iter().enumerate()
                .map(|(i, _)| format!("knowledge/{:02}.md", i)).collect::<Vec<_>>(),
            "reportTemplate": "templates/report.md",
            "deliverySections": self.delivery.sections,
            "deliverySummary": self.delivery.summary,
            "rules": self.rules,
            "domainPackages": self.domain_packages,
            "ragCorpusId": self.rag_corpus_id,
            "authority": self.authority,
            "conventions": self.conventions,
            "checkpoints": self.checkpoints,
            "approvalRequired": [],
            "limits": { "maxParallelChildren": 10 },
            "roleCatalog": self.role_catalog,
            "gaps": self.gaps,
        })
    }

    pub fn role_catalog_text(&self) -> String {
        let mut lines = Vec::new();
        for (id, role) in &self.roles {
            if !role.enabled || role.is_main || id == "main" {
                continue;
            }
            lines.push(format!(
                "- `{}`（{}）：{}；适用时机：{}；工具：{}",
                id,
                role.name,
                if role.description.is_empty() {
                    "职责未配置（需先补齐职责清单）"
                } else {
                    role.description.trim_end_matches(['。', '；', ';']).trim()
                },
                if role.when_to_use.is_empty() {
                    "适用时机未配置（不能据此判断是否委派）"
                } else {
                    role.when_to_use.trim_end_matches(['。', '；', ';']).trim()
                },
                if role.tools.is_empty() {
                    "无".into()
                } else {
                    role.tools.join("、")
                }
            ));
        }
        if lines.is_empty() {
            "当前没有已启用的专业角色。主 Agent 需要独立完成或先向用户确认分工。".into()
        } else {
            format!(
                "## 可用专业角色目录（由当前生效配置自动生成）\n{}\n\n主 Agent 必须据此发现角色，而不是要求用户手工修改 Prompt。存在职能匹配角色时应委派（ownerBasis=specialist）；职责或适用时机未配置时不得默认为“无匹配角色”，应报配置缺口并请用户确认。",
                lines.join("\n")
            )
        }
    }
}

#[cfg(test)]
mod frozen_config_compatibility_tests {
    use super::EffectiveScenario;
    use serde_json::json;

    #[test]
    fn reads_persisted_build_fields_used_by_the_active_revision() {
        let module = json!({
            "id": "subject",
            "title": "客户概要",
            "sectionKey": "subject",
            "roles": ["company-analyst"],
            "outputs": ["document"],
            "knowledgeRefs": ["K-RPT-01"],
            "standardRefs": ["OB-SUBJECT"]
        });
        let stored = json!({
            "revisionId": "rev_907b3177d88e8f11",
            "buildReport": {
                "plan": {
                    "version": "1.3.1",
                    "scope": "credit report",
                    "authorization": "test authorization",
                    "modules": [module.clone()],
                    "skillRefs": ["SKILL-EVIDENCE-CITE"],
                    "fallbackRole": "credit-generalist",
                    "rolePrompts": {},
                    "instructions": "execute the frozen build"
                },
                "retainedModules": [module],
                "excludedModules": {},
                "omittedAssets": [],
                "catalogDigest": "catalog",
                "effectiveDigest": "effective"
            }
        });

        let effective: EffectiveScenario = serde_json::from_value(stored).unwrap();
        let report = effective.build_report.unwrap();
        assert_eq!(report.plan.skill_refs, ["SKILL-EVIDENCE-CITE"]);
        assert_eq!(report.plan.fallback_role.as_deref(), Some("credit-generalist"));
        assert_eq!(report.retained_modules[0].section_key, "subject");
    }
}
