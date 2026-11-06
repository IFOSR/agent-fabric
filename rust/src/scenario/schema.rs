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
}

fn default_pending() -> String {
    "pending".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeliverySectionDef {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub requirement: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryDef {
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
}

fn schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for EditableScenario {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            business: BusinessDef::default(),
            roles: BTreeMap::new(),
            knowledge: Vec::new(),
            delivery: DeliveryDef::default(),
            checkpoints: Vec::new(),
            plugin_bindings: Vec::new(),
            source_ids: Vec::new(),
            gaps: Vec::new(),
            field_sources: BTreeMap::new(),
        }
    }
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

    pub fn mark_source(&mut self, pointer: &str, kind: &str, source_ref: Option<&str>, manual: bool) {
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
        "af.report_render",
        "af.archive_report",
        "af.skill_read",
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
}

impl Default for EffectiveScenario {
    fn default() -> Self {
        Self {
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
                    "未填写职责"
                } else {
                    &role.description
                },
                if role.when_to_use.is_empty() {
                    "由主 Agent 按任务判断"
                } else {
                    &role.when_to_use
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
                "## 可用专业角色目录（由当前生效配置自动生成）\n{}\n\n主 Agent 必须据此发现角色，而不是要求用户手工修改 Prompt。",
                lines.join("\n")
            )
        }
    }
}

