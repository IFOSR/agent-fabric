//! Unified scenario configuration service.
//!
//! Every configuration entry point (settings forms, builder conversation,
//! imports) writes through this service. Business execution never reads the
//! current definition: it reads the revision bound to the task.

use crate::config::Config;
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::error::{ApiError, ApiResult};
use crate::scenario::digest_text;
use crate::scenario::schema::*;
use crate::scenario::Scenario;
use crate::store::BlobStore;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BUILDER_SCENARIO_ID: &str = "af-scenario-builder";
pub const BUILDER_TASK_KIND: &str = "scenario_builder";

#[derive(Debug, Clone)]
pub struct WorkspaceInfo {
    pub scenario_id: String,
    pub active_revision_id: Option<String>,
    pub builder_task_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct ApplyCommand {
    pub draft_id: String,
    pub expected_seq: i64,
    pub preview_digest: Option<String>,
    pub actor_id: String,
    pub source: String,
    pub source_ref: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceReadiness {
    pub state: String,
    pub model: Value,
    pub reasons: Vec<String>,
    pub can_create_business_task: bool,
}

#[derive(Clone)]
pub struct ScenarioService {
    pub config: Arc<Config>,
    pub db: Db,
    pub blobs: Arc<BlobStore>,
}

impl ScenarioService {
    pub fn new(config: Arc<Config>, db: Db, blobs: Arc<BlobStore>) -> Self {
        Self { config, db, blobs }
    }

    /* ---------------------------------------------------------------- *
     * settings helpers (providers / profiles)
     * ---------------------------------------------------------------- */

    fn setting(&self, key: &str) -> Option<Value> {
        self.db.get_setting(key).ok().flatten()
    }

    pub fn profiles(&self) -> Vec<Value> {
        let mut merged: Vec<Value> = self
            .config
            .model
            .profiles
            .iter()
            .map(|(id, p)| {
                json!({
                    "id": id,
                    "provider": p.provider,
                    "name": p.name,
                    "maxTokens": p.max_tokens,
                    "source": "deployment",
                })
            })
            .collect();
        if let Some(Value::Array(saved)) = self.setting("profiles") {
            for item in saved {
                let id = item["id"].as_str().unwrap_or("");
                if let Some(existing) = merged.iter_mut().find(|m| m["id"].as_str() == Some(id)) {
                    *existing = item.clone();
                } else {
                    merged.push(item);
                }
            }
        }
        let deleted: HashSet<String> = self
            .setting("deletedProfiles")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect();
        merged.retain(|p| {
            p["id"]
                .as_str()
                .map(|id| !deleted.contains(id))
                .unwrap_or(true)
        });
        merged
    }

    fn profile(&self, id: &str) -> Option<Value> {
        self.profiles()
            .into_iter()
            .find(|p| p["id"].as_str() == Some(id))
    }

    pub fn default_profile_id(&self) -> Option<String> {
        if let Some(value) = self
            .setting("modelProfile")
            .and_then(|v| v.as_str().map(ToString::to_string))
        {
            if self.profile(&value).is_some() {
                return Some(value);
            }
        }
        self.profiles()
            .first()
            .and_then(|p| p["id"].as_str().map(ToString::to_string))
    }

    fn provider(&self, id: &str) -> Option<Value> {
        self.setting("providers")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .find(|p| p["id"].as_str() == Some(id))
    }

    fn verification(&self, profile_id: &str) -> Option<Value> {
        self.setting("modelVerifications")
            .and_then(|v| v.get(profile_id).cloned())
    }

    /// Readiness of the actual model connection. `/models` success is not a
    /// verification; only a recorded successful minimal completion counts,
    /// except for deployment-level profiles which AF cannot call itself.
    pub fn model_state(&self) -> Value {
        let Some(profile_id) = self.default_profile_id() else {
            return json!({ "state": "NOT_CONFIGURED", "profile": null, "message": "尚未配置可调用的模型" });
        };
        let Some(profile) = self.profile(&profile_id) else {
            return json!({ "state": "NOT_CONFIGURED", "profile": profile_id, "message": "默认模型配置不存在" });
        };
        let provider_id = profile["provider"].as_str().unwrap_or("");
        let provider = self.provider(provider_id);
        let config_has_provider = self
            .config
            .model
            .profiles
            .values()
            .any(|p| p.provider == provider_id);
        let has_endpoint = provider
            .as_ref()
            .and_then(|p| p["baseUrl"].as_str())
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        let fingerprint = digest_text(&format!(
            "{}|{}|{}",
            provider_id,
            profile["name"].as_str().unwrap_or(""),
            provider
                .as_ref()
                .and_then(|p| p["baseUrl"].as_str())
                .unwrap_or("")
        ));
        let verification = self.verification(&profile_id);
        let verified = verification
            .as_ref()
            .filter(|v| v["fingerprint"].as_str() == Some(fingerprint.as_str()))
            .filter(|v| v["state"].as_str() == Some("VERIFIED"));
        let (state, message, verified_at, error) = if let Some(v) = verified {
            (
                "VERIFIED",
                "已完成真实模型调用验证",
                v["at"].as_str().map(ToString::to_string),
                None,
            )
        } else if has_endpoint {
            (
                "UNVERIFIED",
                "模型服务已登记，但还没有完成一次真实调用验证",
                verification
                    .as_ref()
                    .and_then(|v| v["at"].as_str().map(ToString::to_string)),
                verification
                    .as_ref()
                    .and_then(|v| v["error"].as_str().map(ToString::to_string)),
            )
        } else if config_has_provider {
            (
                "DEPLOYMENT",
                "模型由部署侧 Pi 运行时提供，AF 无法在其外验证",
                None,
                None,
            )
        } else {
            (
                "NOT_CONFIGURED",
                "模型 Provider 缺少服务地址或尚未登记",
                None,
                None,
            )
        };
        json!({
            "state": state,
            "profile": profile_id,
            "provider": provider_id,
            "name": profile["name"],
            "message": message,
            "verifiedAt": verified_at,
            "error": error,
            "canCallModel": state != "NOT_CONFIGURED",
        })
    }

    /* ---------------------------------------------------------------- *
     * workspace
     * ---------------------------------------------------------------- */

    pub fn workspace(&self) -> ApiResult<Option<WorkspaceInfo>> {
        let row = self.db.read(|c| {
            get_json(c,
                "SELECT scenario_id, active_revision_id, builder_task_id, created_at, updated_at FROM scenario_workspace WHERE singleton_key=1",
                [])
        })?;
        Ok(row.map(|row| WorkspaceInfo {
            scenario_id: row["scenario_id"].as_str().unwrap_or("").to_string(),
            active_revision_id: row["active_revision_id"].as_str().map(ToString::to_string),
            builder_task_id: row["builder_task_id"].as_str().map(ToString::to_string),
            created_at: row["created_at"].as_str().unwrap_or("").to_string(),
            updated_at: row["updated_at"].as_str().unwrap_or("").to_string(),
        }))
    }

    /// Create the singleton workspace and its long-lived internal builder task.
    /// A legacy scenario directory is imported once as the initial revision;
    /// later environment changes cannot replace the fixed identity.
    /// Re-apply the build-plane domain packages to the current editable config
    /// and activate a new immutable revision. Package-contributed knowledge,
    /// policy and rules are replaced; hand-authored content is preserved.
    pub fn sync_packages(&self, references: &[String]) -> ApiResult<Value> {
        let Some((previous_revision, mut editable)) = self.current_editable()? else {
            return Err(ApiError::bad_request("当前工作空间还没有可同步的场景配置"));
        };
        let scenario_id = self
            .workspace()?
            .map(|ws| ws.scenario_id)
            .ok_or_else(|| ApiError::bad_request("当前工作空间还没有场景身份"))?;
        editable.domain_packages = references.to_vec();
        self.merge_missing_scenario_roles(&mut editable);
        // Knowledge paging is a platform capability; grant it additively so agents
        // can read injected-but-truncated entries. Never remove customer tools.
        if self
            .platform_tools()
            .iter()
            .any(|t| t == "af.knowledge_read")
        {
            for role in editable.roles.values_mut() {
                if !role.tools.iter().any(|t| t == "af.knowledge_read") {
                    role.tools.push("af.knowledge_read".into());
                }
            }
        }
        let root = self.config.scenario_dir.clone();
        self.apply_domain_packages(&mut editable, &root)?;
        // Calculations use only the package's frozen formulas and the task's
        // evidence. Grant the tool to research roles when syncing formula assets.
        if editable.rules.iter().any(|r| r.check == "formula")
            && self.platform_tools().iter().any(|t| t == "af.calculate")
        {
            for role in editable.roles.values_mut() {
                if !role.is_main && role.tools.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "af.finding_commit" | "af.submit_result" | "af.report_render"
                    )
                }) && !role.tools.iter().any(|t| t == "af.calculate")
                {
                    role.tools.push("af.calculate".into());
                }
            }
        }
        let digest = crate::domain::build::effective_digest(&editable);
        if let Some(report) = &mut editable.build_report {
            report.effective_digest = digest;
        }
        editable.gaps = compute_gaps(&editable, &self.validate(&editable));
        let effective = self.resolve(&scenario_id, "", &editable)?;
        let revision = self.insert_revision(
            &scenario_id,
            Some(&previous_revision),
            &editable,
            &effective,
            "system-package-sync",
            None,
            None,
            true,
        )?;
        Ok(json!({
            "revisionId": revision.revision_id,
            "previousRevisionId": previous_revision,
            "packages": editable.domain_package_refs,
            "rules": editable.rules.len(),
            "knowledge": editable.knowledge.len(),
        }))
    }

    /// Compile a reviewable draft. The existing preview/authorization/apply path
    /// activates it; failed builds never change the active revision.
    pub fn stage_package_build(&self, references: &[String], actor: &str) -> ApiResult<Value> {
        if references.is_empty() {
            return Err(ApiError::bad_request("请选择至少一个领域包"));
        }
        let draft = self.create_draft(actor, true)?;
        let id = draft["id"].as_str().unwrap_or("");
        let seq = draft["seq"].as_i64().unwrap_or(0);
        let mut editable = self.editable_from_draft(id)?;
        editable.domain_packages = references.to_vec();
        self.merge_missing_scenario_roles(&mut editable);
        self.apply_domain_packages_candidate(&mut editable, &self.config.scenario_dir, true)?;
        self.save_draft(id, &editable, seq, "READY_TO_APPLY")?;
        let mut preview = self.preview(id)?;
        preview["build"] = json!(editable.build_report);
        Ok(preview)
    }

    pub fn domain_review_draft(&self, actor: &str) -> ApiResult<Value> {
        let draft = self.create_draft(actor, true)?;
        self.domain_review_view(draft["id"].as_str().unwrap_or(""))
    }

    pub fn domain_review_view(&self, draft_id: &str) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        let editable = self.editable_from_draft(draft_id)?;
        let baseline = self.review_baseline(&draft)?;
        let revised_issues: Vec<_> = editable.build_report.iter().flat_map(|b| &b.plan.issues)
            .filter(|item| Self::has_draft_correction(&draft, baseline.as_ref(), &editable, &editable, item))
            .map(|item| &item.id).collect();
        let choices: BTreeMap<_,_> = editable.build_report.iter().flat_map(|b| &b.plan.issues)
            .map(|i| (&i.id, super::decisions::options(&editable, i))).collect();
        let thresholds: Vec<_> = super::decisions::thresholds(&editable).into_iter().map(|g|
            json!({"id":g.id,"message":g.title,"ruleIds":g.rule_ids,"options":g.options})).collect();
        Ok(json!({"draftId": draft_id, "seq": draft["seq"], "editable": editable,
            "revisedIssueIds": revised_issues, "decisionOptions": choices, "thresholdQuestions": thresholds,
            "validation": self.validate(&editable), "preview": self.preview(draft_id)?}))
    }

    fn review_baseline(&self, draft: &Value) -> ApiResult<Option<EditableScenario>> {
        let Some(id) = draft["base_revision_id"].as_str() else { return Ok(None) };
        let row = self.db.read(|c| get_json(c, "SELECT editable FROM scenario_revisions WHERE id=?", params![id]))?;
        Ok(row.and_then(|r| r["editable"].as_str().and_then(|s| serde_json::from_str(s).ok())))
    }

    fn has_draft_correction(draft: &Value, baseline: Option<&EditableScenario>, original: &EditableScenario,
        edited: &EditableScenario, item: &crate::domain::build::BuildIssue) -> bool {
        baseline.is_some_and(|base| crate::scenario::review::assets_digest(base, item) != crate::scenario::review::assets_digest(edited, item))
            && original.field_sources.iter().any(|(path, source)| source.manual
                && source.updated_at.as_deref().unwrap_or("") >= draft["created_at"].as_str().unwrap_or("")
                && ((item.asset_refs.is_empty() && path == "/delivery//instructions")
                    || item.asset_refs.iter().any(|id| path.starts_with(&format!("/knowledge/{id}/")) || path.starts_with(&format!("/rules/{id}/")))))
    }

    /// Edits live only in the draft. Review records are written by this trusted
    /// settings endpoint, never accepted from an arbitrary scenario patch.
    pub fn correct_domain_draft(&self, draft_id: &str, seq: i64, changes: &[Value], reviews: &[Value], actor: &str) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        if draft["seq"].as_i64() != Some(seq) || matches!(draft["status"].as_str(), Some("APPLIED" | "DISCARDED")) {
            return Err(ApiError::conflict("SCENARIO_CONFLICT", "草稿已变化，请重新打开修订页面"));
        }
        let original = self.editable_from_draft(draft_id)?;
        let baseline = self.review_baseline(&draft)?;
        let mut value = serde_json::to_value(&original)?;
        for change in changes {
            let kind = change["kind"].as_str().unwrap_or("");
            let id = change["id"].as_str().unwrap_or("");
            let field = change["field"].as_str().unwrap_or("");
            let allowed = match kind {
                "knowledge" => matches!(field, "title" | "text" | "sourceRef"),
                "rules" => matches!(field, "businessMeaning" | "metric" | "op" | "value" | "unit" | "expr" | "sourceRef"),
                "delivery" => field == "instructions",
                _ => false,
            };
            if !allowed { return Err(ApiError::bad_request("不支持的领域修订字段")); }
            let target = if kind == "delivery" { &mut value["delivery"] } else {
                value[kind].as_array_mut().and_then(|items| items.iter_mut().find(|item| item["id"] == id))
                    .ok_or_else(|| ApiError::bad_request("待修改的知识或规则不存在"))?
            };
            target[field] = change["value"].clone();
        }
        let mut editable: EditableScenario = serde_json::from_value(value)
            .map_err(|_| ApiError::bad_request("字段格式错误，请检查数值与文本"))?;
        let items = editable.build_report.as_ref().map(|b| b.plan.issues.clone()).unwrap_or_default();
        let groups = super::decisions::thresholds(&editable);
        for review in reviews {
            let id = review["id"].as_str().unwrap_or("");
            let Some(g) = groups.iter().find(|g| g.id == id) else { continue };
            if review["confirmed"] != true { return Err(ApiError::bad_request("请选择要采用的阈值")); }
            let key = review["choice"].as_str().unwrap_or("");
            let (op, value) = super::decisions::threshold_value(&editable, g, key, review["text"].as_str().unwrap_or(""))
                .ok_or_else(|| ApiError::bad_request("请输入比较条件和数值，例如 ≥ 75；单位沿用原规则"))?;
            for r in editable.rules.iter_mut().filter(|r| g.rule_ids.contains(&r.id)) {
                r.op = op.clone(); r.value = value;
            }
            for rid in &g.rule_ids {
                for field in ["op", "value"] { editable.mark_source(&format!("/rules/{rid}/{field}"), "manual", Some(actor), true); }
            }
            editable.domain_issue_reviews.insert(id.to_string(), DomainIssueReview {choice:Some(key.into()),note:format!("{}：{} {}",g.title,op,value),
                by:actor.into(), at:now_iso(), digest:digest_text(&json!([g.rule_ids,op,value]).to_string())});
        }
        for review in reviews {
            let id = review["id"].as_str().unwrap_or("");
            if groups.iter().any(|g| g.id == id) { continue }
            let item = items.iter().find(|i| i.id == id).ok_or_else(|| ApiError::bad_request("问题记录不存在"))?;
            let choice = review.get("choice").and_then(Value::as_str);
            let note = match choice {
                Some("custom") => {
                    let text = review["text"].as_str().unwrap_or("").trim();
                    if text.is_empty() || text.chars().count() > 4000 { return Err(ApiError::bad_request("请填写正确的业务口径（不超过 4000 字）")); }
                    text.to_string()
                }
                Some(key) => {
                    let option = super::decisions::options(&editable, item).into_iter().find(|o| o.key == key)
                        .ok_or_else(|| ApiError::bad_request("该选项已不可用，请重新核对草稿中的来源"))?;
                    if option.key == "recorded" { option.content } else { format!("采用{}：\n\n{}", option.title, option.content) }
                }
                None => review["note"].as_str().unwrap_or("").trim().to_string(),
            };
            if review["confirmed"] != true || note.is_empty() {
                return Err(ApiError::bad_request("请填写修订依据并确认业务口径已统一"));
            }
            let changed_now = crate::scenario::review::assets_digest(&original, item) != crate::scenario::review::assets_digest(&editable, item);
            let changed_in_draft = Self::has_draft_correction(&draft, baseline.as_ref(), &original, &editable, item);
            if choice.is_none() && !changed_now && !changed_in_draft {
                return Err(ApiError::bad_request(&format!("「{}」尚无相关正文修改。请在「修改实际内容」选择需统一的条目，修改正文或判定条件，再确认。修订说明只用于留档。", item.message)));
            }
            if let Some(report) = &mut editable.build_report {
                if let Some(updated) = report.plan.issues.iter_mut().find(|i| i.id == id) {
                    updated.status = "resolved".into();
                    // Keep the original candidate and source text available for comparison.
                    if choice.is_none() { updated.resolution = note.clone(); }
                }
                report.issues.retain(|i| !(i.pointer == format!("/build/{id}")
                    && matches!(i.code.as_str(), "BUILD_ISSUE_OPEN" | "BUILD_ISSUE_DISPOSITION")));
            }
            let updated = editable.build_report.as_ref().unwrap().plan.issues.iter().find(|i| i.id == id).unwrap();
            editable.domain_issue_reviews.insert(id.into(), DomainIssueReview {
                digest: crate::scenario::review::review_digest(&editable, updated), note, choice: choice.map(str::to_owned),
                by: actor.into(), at: now_iso(),
            });
        }
        for change in changes {
            editable.mark_source(&format!("/{}/{}/{}", change["kind"].as_str().unwrap_or(""),
                change["id"].as_str().unwrap_or(""), change["field"].as_str().unwrap_or("")),
                "manual", Some(actor), true);
        }
        if !changes.is_empty() || !reviews.is_empty() {
            if let Some(report) = &mut editable.build_report {
                // Old replay results certify old assets, not the user's corrections.
                report.replay_passed.clear();
            }
            let digest = crate::domain::build::effective_digest(&editable);
            if let Some(report) = &mut editable.build_report { report.effective_digest = digest; }
        }
        let valid = self.validate(&editable)["ok"] == true;
        self.save_draft(draft_id, &editable, seq, if valid { "READY_TO_APPLY" } else { "EDITING" })?;
        self.domain_review_view(draft_id)
    }

    fn merge_missing_scenario_roles(&self, editable: &mut EditableScenario) {
        let Ok(scenario) = crate::scenario::load_scenario(&self.config.scenario_dir) else {
            return;
        };
        for (id, declaration) in scenario.roles {
            if editable.roles.contains_key(&id) {
                continue;
            }
            let prompt = std::fs::read_to_string(self.config.scenario_dir.join(&declaration.prompt))
                .unwrap_or_default();
            let configured_tools = self.config.policies.role_tools.get(&id).cloned().unwrap_or_default();
            let tools = if declaration.tools.is_empty() {
                configured_tools
            } else {
                declaration.tools
            };
            editable.roles.insert(id.clone(), RoleDef {
                name: declaration.name.unwrap_or_else(|| id.clone()),
                description: declaration.description.unwrap_or_default(),
                when_to_use: declaration.when_to_use.unwrap_or_default(),
                enabled: true,
                prompt,
                skills: Vec::new(),
                tools,
                model_profile: declaration.model_profile,
                is_main: id == "main",
            });
        }
    }

    /// Shared build-plane step: drop package-contributed assets, compose the
    /// declared packages, lint them, and write context/check/delivery assets.
    fn apply_domain_packages(
        &self,
        editable: &mut EditableScenario,
        scenario_root: &std::path::Path,
    ) -> ApiResult<()> {
        self.apply_domain_packages_candidate(editable, scenario_root, false)
    }

    fn apply_domain_packages_candidate(
        &self, editable: &mut EditableScenario, scenario_root: &std::path::Path, allow_invalid: bool,
    ) -> ApiResult<()> {
        editable
            .knowledge
            .retain(|entry| entry.package_id.is_empty() && !entry.id.starts_with("legacy-"));
        editable.rules.clear();
        editable.package_skills.clear();
        editable.domain_package_refs.clear();
        editable.domain_metrics.clear();
        editable.build_report = None;
        if editable.domain_packages.is_empty() {
            return Ok(());
        }
        let references = editable.domain_packages.clone();
        let (_, composed) =
            crate::domain::load_and_compose(scenario_root, &references).map_err(ApiError::from)?;
        let known_roles: std::collections::BTreeSet<String> =
            editable.roles.keys().cloned().collect();
        let mut issues = crate::domain::lint(&composed, &known_roles);
        // Policy clauses become addressable context entries; a policy id must not
        // collide with a knowledge id, otherwise `af_knowledge_read` is ambiguous.
        let knowledge_ids: std::collections::BTreeSet<String> =
            composed.knowledge.iter().map(|k| k.id.clone()).collect();
        for clause in &composed.policy {
            if knowledge_ids.contains(&clause.id) {
                issues.push(crate::domain::LintIssue {
                    code: "DUPLICATE_CONTEXT_ID".into(),
                    severity: "error".into(),
                    pointer: format!("/policy/{}", clause.id),
                    message: format!("政策与知识使用了同一个 ID：{}", clause.id),
                });
            }
        }
        let errors: Vec<String> = issues
            .iter()
            .filter(|issue| issue.is_error())
            .map(|issue| format!("[{}] {} {}", issue.code, issue.pointer, issue.message))
            .collect();
        if !errors.is_empty() && !allow_invalid {
            return Err(
                ApiError::bad_request(&format!("领域包校验未通过：{}", errors.join("；")))
                    .with_details(json!({"issues":issues,"build":composed.build_report})),
            );
        }
        for entry in &composed.knowledge {
            editable.knowledge.push(KnowledgeDef {
                id: entry.id.clone(),
                title: entry.title.clone(),
                text: entry.text.clone(),
                source_version_ids: Vec::new(),
                status: if entry.status.is_empty() {
                    "pending".into()
                } else {
                    entry.status.clone()
                },
                kind: entry.kind.clone(),
                roles: entry.roles.clone(),
                authority: entry.authority.clone(),
                as_of: entry.as_of.clone(),
                source_ref: entry.source_ref.clone(),
                package_id: entry.package_id.clone(),
            });
        }
        editable.package_skills.extend(composed.skills.clone());
        if !editable.package_skills.is_empty()
            && self.platform_tools().iter().any(|tool| tool == "af.skill_read")
        {
            for (role_id, role) in &mut editable.roles {
                let assigned = editable.package_skills.iter().any(|skill| {
                    skill.roles.is_empty() || skill.roles.iter().any(|id| id == role_id)
                });
                if assigned && !role.tools.iter().any(|tool| tool == "af.skill_read") {
                    role.tools.push("af.skill_read".into());
                }
            }
        }
        // F08: policy text must reach the model through the context port.
        for clause in &composed.policy {
            let mut text = String::new();
            if !clause.category.is_empty() {
                text.push_str(&format!("类别：{}\n\n", clause.category));
            }
            text.push_str(&clause.text);
            if let Some(rule) = &clause.rule {
                text.push_str(&format!(
                    "\n\n关联检查：{}（{}，{}）",
                    rule.id, rule.check, rule.category
                ));
            }
            if !clause.source_ref.is_empty() {
                text.push_str(&format!("\n\n来源：{}", clause.source_ref));
            }
            editable.knowledge.push(KnowledgeDef {
                id: clause.id.clone(),
                title: clause.text.chars().take(60).collect::<String>(),
                text,
                source_version_ids: Vec::new(),
                status: if clause.status.is_empty() {
                    "pending".into()
                } else {
                    clause.status.clone()
                },
                kind: "policy".into(),
                roles: vec!["all".into()],
                authority: clause.authority.clone(),
                as_of: String::new(),
                source_ref: clause.source_ref.clone(),
                package_id: clause.package_id.clone(),
            });
        }
        editable.build_report = composed.build_report.clone();
        editable.domain_metrics = composed.metrics.clone();
        editable.rules = composed.rules.clone();
        editable.domain_package_refs = composed.packages.clone();
        editable.conventions = composed.conventions.clone();
        if let Some(policy) = &composed.authority {
            editable.authority = policy.clone();
        }
        if let Some(policy) = &editable.authority_override {
            editable.authority = policy.clone();
        }
        // Institutional sign-off overrides the status shipped in the package file.
        let confirmations = editable.domain_confirmations.clone();
        for entry in editable.knowledge.iter_mut() {
            if let Some(record) = confirmations.get(&entry.id) {
                if !record.status.is_empty() {
                    entry.status = record.status.clone();
                }
                if crate::source::level_of(&record.authority).is_some() {
                    entry.authority = record.authority.clone();
                }
            }
        }
        for rule in editable.rules.iter_mut() {
            if let Some(record) = confirmations.get(&rule.id) {
                if !record.status.is_empty() {
                    rule.status = record.status.clone();
                }
                if crate::source::level_of(&record.authority).is_some() {
                    rule.authority = record.authority.clone();
                }
            }
        }
        if let Some(delivery) = &composed.delivery {
            editable.delivery.instructions = delivery.instructions.clone();
            editable.delivery.obligations = delivery.obligations.clone();
            editable.delivery.decision_policy = delivery.decision_policy.clone();
            editable.delivery.method = composed.method.clone();
            editable.delivery.report_shape = composed.report_shape.clone();
            editable.delivery.report_types = composed.report_types.clone();
            if let Some(value) = delivery.auto_compose {
                editable.delivery.auto_compose = value;
            }
            if !delivery.completion_target.is_empty() {
                editable.delivery.completion_target = delivery.completion_target.clone();
            }
            if !delivery.template_text.trim().is_empty() || composed.build_report.is_some() {
                editable.delivery.template = delivery.template_text.clone();
            }
            let binds = delivery.sections.clone();
            let template_sections = if editable.delivery.template.trim().is_empty() {
                Vec::new()
            } else {
                crate::scenario::template_sections(&editable.delivery.template)
            };
            editable.delivery.sections = template_sections
                .into_iter()
                .map(|(key, title)| {
                    let bind = binds.iter().find(|b| b.key == key);
                    DeliverySectionDef {
                        key,
                        title: bind
                            .and_then(|b| {
                                if b.title.trim().is_empty() {
                                    None
                                } else {
                                    Some(b.title.clone())
                                }
                            })
                            .unwrap_or(title),
                        requirement: "按场景模板与证据要求填写，缺失项显式标注".into(),
                        bind_findings: bind.map(|b| b.findings.clone()).unwrap_or_default(),
                        bind_roles: bind.map(|b| b.roles.clone()).unwrap_or_default(),
                        gap_section: bind.map(|b| b.gap_section).unwrap_or(false),
                        required: bind.map(|b| b.required).unwrap_or(false),
                        required_headings: bind
                            .map(|b| b.required_headings.clone())
                            .unwrap_or_default(),
                        require_table: bind.map(|b| b.require_table).unwrap_or(false),
                        require_chart: bind.map(|b| b.require_chart).unwrap_or(false),
                        required_tables: bind
                            .map(|b| b.required_tables.clone())
                            .unwrap_or_default(),
                    }
                })
                .collect();
        }
        if let Some(report) = &editable.build_report {
            for (id, role) in &mut editable.roles {
                role.prompt = report
                    .plan
                    .role_prompts
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| "本角色不在当前构建范围内，不得执行领域任务。".into());
                if !report.plan.role_prompts.contains_key(id) {
                    role.enabled = false;
                }
            }
            if !report.plan.role_prompts.contains_key("main") {
                return Err(ApiError::bad_request("构建契约缺少主智能体执行说明"));
            }
        }
        let digest = crate::domain::build::effective_digest(editable);
        if let Some(report) = &mut editable.build_report {
            report.effective_digest = digest;
        }
        editable.gaps = compute_gaps(editable, &self.validate(editable));
        Ok(())
    }

    /// Replace the A/B/C classification policy for this workspace and activate a
    /// new revision. Package files remain the upstream default; this override is
    /// stored with the workspace definition.
    pub fn set_authority_policy(
        &self,
        policy: crate::source::AuthorityPolicy,
        by: &str,
    ) -> ApiResult<Value> {
        let Some((previous_revision, mut editable)) = self.current_editable()? else {
            return Err(ApiError::bad_request("当前工作空间还没有可更新的配置"));
        };
        let scenario_id = self
            .workspace()?
            .map(|ws| ws.scenario_id)
            .ok_or_else(|| ApiError::bad_request("当前工作空间还没有场景身份"))?;
        if policy.primary_hosts.iter().all(|h| h.trim().is_empty()) {
            return Err(ApiError::bad_request("A 级来源域名不能为空"));
        }
        editable.authority_override = Some(policy.clone());
        let root = self.config.scenario_dir.clone();
        self.apply_domain_packages(&mut editable, &root)?;
        let effective = self.resolve(&scenario_id, "", &editable)?;
        let revision = self.insert_revision(
            &scenario_id,
            Some(&previous_revision),
            &editable,
            &effective,
            by,
            None,
            None,
            true,
        )?;
        Ok(json!({
            "revisionId": revision.revision_id,
            "previousRevisionId": previous_revision,
            "primaryHosts": policy.primary_hosts.len(),
            "nonEvidenceHosts": policy.non_evidence_hosts.len(),
        }))
    }

    /// Read-only projection of the currently effective domain package: assets,
    /// their A/B/C levels, rule strengths and the classification policy itself.
    pub fn domain_view(&self) -> ApiResult<Value> {
        let Some(effective) = self.current_effective()? else {
            return Err(ApiError::bad_request("当前工作空间还没有生效的场景配置"));
        };
        let revision = self.db.read(|c| get_json(c, "SELECT editable FROM scenario_revisions WHERE id=?", params![effective.revision_id]))?;
        let editable = revision.as_ref().and_then(|r| r["editable"].as_str())
            .map(serde_json::from_str::<EditableScenario>).transpose()?;
        let knowledge: Vec<Value> = effective
            .knowledge
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "title": entry.title,
                    "kind": if entry.kind.is_empty() { "未分类" } else { entry.kind.as_str() },
                    "authority": if entry.authority.is_empty() { "C" } else { entry.authority.as_str() },
                    "status": if entry.status.is_empty() { "pending" } else { entry.status.as_str() },
                    "roles": entry.roles,
                    "asOf": entry.as_of,
                    "sourceRef": entry.source_ref,
                    "packageId": entry.package_id,
                    "chars": entry.text.chars().count(),
                    "text": entry.text,
                })
            })
            .collect();
        let rules: Vec<Value> = effective
            .rules
            .iter()
            .map(|rule| {
                json!({
                    "id": rule.id,
                    "category": if rule.category.is_empty() { "calculation" } else { rule.category.as_str() },
                    "check": rule.check,
                    "authority": if rule.authority.is_empty() { "C" } else { rule.authority.as_str() },
                    "status": if rule.status.is_empty() { "pending" } else { rule.status.as_str() },
                    "severity": rule.severity,
                    "effectiveSeverity": rule.effective_severity(),
                    "required": rule.required,
                    "metric": rule.metric,
                    "op": rule.op,
                    "value": rule.value,
                    "expr": rule.expr,
                    "inputs": rule.inputs,
                    "constraints": rule.constraints,
                    "assert": rule.assert,
                    "unit": rule.unit,
                    "businessMeaning": rule.business_meaning,
                    "affects": rule.affects,
                    "sourceRef": rule.source_ref,
                    "packageId": rule.package_id,
                })
            })
            .collect();
        let sections: Vec<Value> = effective
            .delivery
            .sections
            .iter()
            .map(|section| {
                json!({
                    "key": section.key,
                    "title": section.title,
                    "required": section.required,
                    "gapSection": section.gap_section,
                    "bindFindings": section.bind_findings,
                })
            })
            .collect();
        // Skills are build-time assets; the view lists them with the roles they
        // were bound to so the business side can see (not edit) them.
        let mut skill_map: std::collections::BTreeMap<String, Value> =
            std::collections::BTreeMap::new();
        for (role_id, role) in &effective.roles {
            for skill in role.skills.iter().filter(|s| s.status == "PACKAGE") {
                let entry = skill_map
                    .entry(skill.extension_id.clone())
                    .or_insert_with(|| {
                        json!({
                            "id": skill.extension_id,
                            "name": skill.name,
                            "description": skill.description,
                            "digest": skill.digest,
                            "chars": skill.content.chars().count(),
                            "text": truncate_chars(&skill.content, 4000),
                            "roles": Vec::<String>::new(),
                        })
                    });
                if let Some(list) = entry.get_mut("roles").and_then(|v| v.as_array_mut()) {
                    list.push(json!(role_id));
                }
            }
        }
        let skills: Vec<Value> = skill_map.into_values().collect();
        let policy = &effective.authority;
        let knowledge_count = knowledge.len();
        let rule_count = rules.len();
        let pending = effective
            .knowledge
            .iter()
            .filter(|k| k.status == "pending")
            .count()
            + effective
                .rules
                .iter()
                .filter(|r| r.status == "pending")
                .count();
        Ok(json!({
            "build": effective.build_report,
            "metrics": editable.as_ref().map(|e| &e.domain_metrics),
            "standards": effective.delivery.obligations,
            "roles": effective.roles.iter().map(|(id, role)| json!({"id":id,"name":role.name})).collect::<Vec<_>>(),
            "validation": editable.as_ref().map(|e| self.validate(e)),
            "revisionId": effective.revision_id,
            "scenarioId": effective.scenario_id,
            "packages": effective.domain_packages,
            "counts": {
                "knowledge": knowledge_count,
                "rules": rule_count,
                "requiredSections": effective.delivery.sections.iter().filter(|s| s.required).count(),
                "pendingConfirmations": pending,
                "blockingRules": effective.rules.iter().filter(|r| r.effective_severity() == "error").count(),
                "skills": skills.len(),
            },
            "authority": {
                "primaryHosts": policy.primary_hosts,
                "nonEvidenceHosts": policy.non_evidence_hosts,
                "primaryDocTypes": policy.primary_doc_types,
                "materialDefault": policy.material_default,
                "hostLabels": policy.host_labels,
            },
            "knowledge": knowledge,
            "rules": rules,
            "skills": skills,
            "sections": sections,
        }))
    }

    /// Record institutional confirmation for package assets and activate a new
    /// revision. Only settings managers reach here (enforced by the API layer).
    pub fn confirm_domain_items(
        &self,
        ids: &[String],
        status: &str,
        authority: &str,
        by: &str,
        note: &str,
    ) -> ApiResult<Value> {
        if !status.is_empty() && !matches!(status, "confirmed" | "pending") {
            return Err(ApiError::bad_request("status 只能是 confirmed 或 pending"));
        }
        if !authority.is_empty() && crate::source::level_of(authority).is_none() {
            return Err(ApiError::bad_request("authority 只能是 A/B/C"));
        }
        if status.is_empty() && authority.is_empty() {
            return Err(ApiError::bad_request("status 与 authority 至少提供一个"));
        }
        if ids.is_empty() {
            return Err(ApiError::bad_request("ids 不能为空"));
        }
        let Some((previous_revision, mut editable)) = self.current_editable()? else {
            return Err(ApiError::bad_request("当前工作空间还没有可更新的配置"));
        };
        let scenario_id = self
            .workspace()?
            .map(|ws| ws.scenario_id)
            .ok_or_else(|| ApiError::bad_request("当前工作空间还没有场景身份"))?;
        let known: std::collections::BTreeSet<String> = editable
            .knowledge
            .iter()
            .map(|k| k.id.clone())
            .chain(editable.rules.iter().map(|r| r.id.clone()))
            .collect();
        let unknown: Vec<&String> = ids.iter().filter(|id| !known.contains(*id)).collect();
        if !unknown.is_empty() {
            return Err(ApiError::bad_request(&format!(
                "未知条目：{}",
                unknown
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            )));
        }
        let at = now_iso();
        for id in ids {
            let existing = editable
                .domain_confirmations
                .get(id)
                .cloned()
                .unwrap_or_default();
            editable.domain_confirmations.insert(
                id.clone(),
                crate::scenario::schema::DomainConfirmation {
                    status: if status.is_empty() {
                        existing.status
                    } else {
                        status.to_string()
                    },
                    authority: if authority.is_empty() {
                        existing.authority
                    } else {
                        authority.to_string()
                    },
                    by: by.to_string(),
                    at: at.clone(),
                    note: note.to_string(),
                },
            );
        }
        let root = self.config.scenario_dir.clone();
        self.apply_domain_packages(&mut editable, &root)?;
        let effective = self.resolve(&scenario_id, "", &editable)?;
        let revision = self.insert_revision(
            &scenario_id,
            Some(&previous_revision),
            &editable,
            &effective,
            by,
            None,
            None,
            true,
        )?;
        Ok(json!({
            "revisionId": revision.revision_id,
            "previousRevisionId": previous_revision,
            "updated": ids.len(),
            "status": status,
            "authority": authority,
            "by": by,
            "at": at,
        }))
    }

    pub fn bootstrap(&self) -> ApiResult<WorkspaceInfo> {
        if let Some(existing) = self.workspace()? {
            // Always reconcile the internal builder tool grant. The builder must
            // never inherit the business main role's policy intersection, which
            // previously removed af.scenario_propose/apply and left AF read-only.
            let builder_id = self.ensure_builder_task(&existing.scenario_id)?;
            return Ok(WorkspaceInfo {
                builder_task_id: Some(builder_id),
                ..existing
            });
        }

        let legacy = crate::scenario::load_scenario(&self.config.scenario_dir).ok();
        let scenario_id = legacy
            .as_ref()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| format!("scn_{}", sanitize_id(&self.config.project_id)));
        let now = now_iso();
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT OR IGNORE INTO scenario_workspace
                  (singleton_key, scenario_id, active_revision_id, builder_task_id, created_at, updated_at)
                 VALUES (1, ?, NULL, NULL, ?, ?)",
                params![scenario_id, now, now],
            )?;
            Ok(())
        })?;

        if let Some(scenario) = legacy {
            let editable = self.import_legacy_editable(&scenario)?;
            let effective = self.resolve(&scenario_id, "", &editable)?;
            self.insert_revision(
                &scenario_id,
                None,
                &editable,
                &effective,
                "system-import",
                None,
                None,
                true,
            )?;
            tracing::info!(scenario = %scenario_id, revision = %effective.revision_id, "imported legacy scenario as current revision");
        }
        self.ensure_builder_task(&scenario_id)?;
        self.workspace()?
            .ok_or_else(|| ApiError::internal("workspace missing"))
    }

    pub fn ensure_builder_task(&self, scenario_id: &str) -> ApiResult<String> {
        if let Some(id) = self
            .db
            .read(|c| {
                c.query_row(
                    "SELECT builder_task_id FROM scenario_workspace WHERE singleton_key=1",
                    [],
                    |row| row.get::<_, Option<String>>(0),
                )
            })?
            .filter(|id| !id.is_empty())
        {
            if self.db.get_task(&id)?.is_some() {
                let tools = builder_tool_names();
                self.db.write(|tx| {
                    tx.tx.execute(
                        "UPDATE executions SET allowed_tools=?, updated_at=? WHERE task_id=? AND role='main'",
                        params![
                            serde_json::to_string(&tools)?,
                            now_iso(),
                            id
                        ],
                    )?;
                    Ok(())
                })?;
                return Ok(id);
            }
        }
        let builder_scenario = self.ensure_builder_scenario()?;
        let task_id = new_id("task");
        crate::store::TaskFs::new(&self.config.data_dir).prepare_task_dirs(&task_id)?;
        let snapshot_rel = builder_scenario
            .materialize(&crate::store::TaskFs::new(&self.config.data_dir).task_dir(&task_id))?;
        let snapshot_id = format!("scnb_{}", &builder_scenario.digest[..12]);
        let manifest = serde_json::to_string(&builder_scenario.manifest)?;
        let now = now_iso();
        let model_profile = self
            .default_profile_id()
            .unwrap_or_else(|| "builder-default".into());
        // The internal builder has its own fixed tool grant. It is not a
        // customer business role and must not be narrowed by business policy.
        let tools = builder_tool_names();
        let session_id = new_id("sess");
        let execution_id = new_id("exec");
        let eligible_users: Vec<String> = self
            .config
            .users
            .iter()
            .filter(|u| u.permissions.iter().any(|p| p == "settings:manage"))
            .map(|u| u.id.clone())
            .collect();
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT OR IGNORE INTO scenario_snapshots
                  (id,scenario_id,version,digest,manifest,root_rel_dir,created_at,schema_version,effective_digest,revision_id)
                 VALUES (?,?,?,?,?,?,?,?,NULL,NULL)",
                params![
                    snapshot_id,
                    scenario_id,
                    builder_scenario.version,
                    builder_scenario.digest,
                    manifest,
                    snapshot_rel,
                    now,
                    1
                ],
            )?;
            tx.tx.execute(
                "INSERT INTO tasks
                  (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,kind,scenario_revision_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at)
                 VALUES (?,?,'持续构建与维护客户的唯一业务场景','af-core','ACTIVE',?,?,?,NULL,1,0,0,0,0,?, '{}', ?,?)",
                params![
                    task_id,
                    "场景维护",
                    scenario_id,
                    snapshot_id,
                    BUILDER_TASK_KIND,
                    model_profile,
                    now,
                    now
                ],
            )?;
            tx.tx.execute(
                "INSERT INTO agent_sessions (id,task_id,role,pi_session_id,session_rel_dir,execution_id,created_at)
                 VALUES (?,?, 'main', NULL, ?,?,?)",
                params![session_id, task_id, format!("sessions/{}", session_id), execution_id, now],
            )?;
            tx.tx.execute(
                "INSERT INTO executions
                  (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
                 VALUES (?,?,?,NULL, 'main', 'IDLE','IDLE','PRESENT',1,NULL,NULL,NULL,?,?,?)",
                params![
                    execution_id,
                    task_id,
                    session_id,
                    serde_json::to_string(&tools)?,
                    now,
                    now
                ],
            )?;
            for user_id in &eligible_users {
                for permission in ["view", "operate", "answer", "audit"] {
                    tx.tx.execute(
                        "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                        params![task_id, user_id, permission],
                    )?;
                }
            }
            tx.tx.execute(
                "UPDATE scenario_workspace SET builder_task_id=?, updated_at=? WHERE singleton_key=1",
                params![task_id, now],
            )?;
            tx.audit(
                &task_id,
                None,
                crate::models::Actor::af(),
                "scenario.builder_task_created",
                json!({ "scenarioId": scenario_id, "internal": true }),
            )?;
            Ok(())
        })?;
        tracing::info!(task = %task_id, "scenario builder task created");
        Ok(task_id)
    }

    fn ensure_builder_scenario(&self) -> ApiResult<Scenario> {
        let root = self.config.data_dir.join("scenario").join("builder");
        let prompt_dir = root.join("prompts");
        std::fs::create_dir_all(&prompt_dir).map_err(ApiError::from)?;
        let manifest = format!(
            "id: {}\nversion: 1.0.0\ndescription: AF 内置场景理解与维护能力\nroles:\n  main:\n    name: AF\n    description: 通过持续对话理解客户业务，生成并维护唯一的业务场景配置。\n    prompt: prompts/builder.md\n    tools:\n{}",
            BUILDER_SCENARIO_ID,
            builder_tool_names()
                .iter()
                .map(|t| format!("      - {}", t))
                .collect::<Vec<_>>()
                .join("\n")
        );
        write_if_changed(&root.join("scenario.yaml"), &manifest)?;
        write_if_changed(&prompt_dir.join("builder.md"), BUILDER_PROMPT)?;
        crate::scenario::load_scenario(&root).map_err(|e| ApiError::internal(e.to_string()))
    }

    /* ---------------------------------------------------------------- *
     * revisions
     * ---------------------------------------------------------------- */

    pub fn current_editable(&self) -> ApiResult<Option<(String, EditableScenario)>> {
        let Some(ws) = self.workspace()? else {
            return Ok(None);
        };
        let Some(revision_id) = ws.active_revision_id else {
            return Ok(None);
        };
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM scenario_revisions WHERE id=?",
                params![revision_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        let editable: EditableScenario =
            serde_json::from_str(row["editable"].as_str().unwrap_or("{}")).map_err(|e| {
                ApiError::internal(format!("stored editable definition invalid: {e}"))
            })?;
        Ok(Some((revision_id, editable)))
    }

    pub fn current_effective(&self) -> ApiResult<Option<Arc<EffectiveScenario>>> {
        let Some(ws) = self.workspace()? else {
            return Ok(None);
        };
        let Some(revision_id) = ws.active_revision_id else {
            return Ok(None);
        };
        self.effective_for_revision(&revision_id)
    }

    pub fn effective_for_revision(
        &self,
        revision_id: &str,
    ) -> ApiResult<Option<Arc<EffectiveScenario>>> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT effective FROM scenario_revisions WHERE id=?",
                params![revision_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        let effective: EffectiveScenario =
            serde_json::from_str(row["effective"].as_str().unwrap_or("{}")).map_err(|e| {
                ApiError::internal(format!("stored effective definition invalid: {e}"))
            })?;
        crate::domain::adapter::ensure_compatible(&effective.delivery)?;
        Ok(Some(Arc::new(effective)))
    }

    pub fn task_revision_id(&self, task_id: &str) -> ApiResult<Option<String>> {
        let row = self.db.get_task(task_id)?;
        Ok(row
            .and_then(|t| t["scenario_revision_id"].as_str().map(ToString::to_string))
            .filter(|s| !s.is_empty()))
    }

    /// Execution-facing lookup. Always prefer the task-bound revision. Legacy
    /// tasks without a revision are reconstructed read-only from their snapshot
    /// manifest without overwriting history.
    pub fn for_task(&self, task_id: &str) -> ApiResult<Option<Arc<EffectiveScenario>>> {
        // New tasks freeze the effective definition including the project
        // default model that was current when the task was created.
        if let Some(task) = self.db.get_task(task_id)? {
            if let Some(raw) = task["effective_config"].as_str().filter(|s| !s.is_empty()) {
                let effective = serde_json::from_str::<EffectiveScenario>(raw).map_err(|error| {
                    ApiError::conflict("FROZEN_CONFIG_INCOMPATIBLE", format!(
                        "任务冻结配置无法读取；请升级服务或按最新配置创建新任务，原任务历史保留：{error}"
                    ))
                })?;
                crate::domain::adapter::ensure_compatible(&effective.delivery)?;
                return Ok(Some(Arc::new(effective)));
            }
        }
        if let Some(revision_id) = self.task_revision_id(task_id)? {
            if let Some(effective) = self.effective_for_revision(&revision_id)? {
                return Ok(Some(effective));
            }
        }
        let task = self.db.get_task(task_id)?;
        let Some(task) = task else {
            return Ok(None);
        };
        if task["kind"].as_str() == Some(BUILDER_TASK_KIND) {
            return Ok(None);
        }
        let snapshot_id = task["scenario_snapshot_id"].as_str().unwrap_or("");
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT manifest, scenario_id, digest FROM scenario_snapshots WHERE id=?",
                params![snapshot_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        let manifest: Value =
            serde_json::from_str(row["manifest"].as_str().unwrap_or("{}")).unwrap_or_default();
        Ok(Some(Arc::new(legacy_effective_from_manifest(
            &row["scenario_id"].as_str().unwrap_or("").to_string(),
            &row["digest"].as_str().unwrap_or("").to_string(),
            &manifest,
        ))))
    }

    fn insert_revision(
        &self,
        scenario_id: &str,
        parent_revision_id: Option<&str>,
        editable: &EditableScenario,
        effective: &EffectiveScenario,
        actor_id: &str,
        builder_task_id: Option<&str>,
        draft_id: Option<&str>,
        activate: bool,
    ) -> ApiResult<EffectiveScenario> {
        // The one-time legacy import preserves history; task creation validates
        // that imported revision before allowing it to run.
        if actor_id != "system-import" {
            let validation = self.validate(editable);
            if !validation["ok"].as_bool().unwrap_or(false) {
                return Err(ApiError::new(
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                    "INVALID_SCENARIO",
                    "业务场景校验未通过，未保存新版本",
                )
                .with_details(validation));
            }
        }
        let domain_issues = self.validate_domain_build(editable);
        if domain_issues.iter().any(|i| i.is_error()) {
            return Err(
                ApiError::bad_request("领域构建校验未通过，未替换当前有效版本")
                    .with_details(json!({"issues":domain_issues})),
            );
        }
        let schema_version = editable.schema_version as i64;
        let editable_text = serde_json::to_string(editable)?;
        // The revision identity covers both the editable definition and the
        // resolved effective definition (tool sets, model bindings, connection
        // readiness). Re-applying the same draft after a connection becomes
        // verified therefore produces a new immutable revision.
        let mut scoped = effective.clone();
        scoped.revision_id = String::new();
        scoped.digest = String::new();
        let scoped_text = serde_json::to_string(&scoped)?;
        let digest = digest_text(&format!("{}\n{}", editable_text, scoped_text));
        let revision_id = format!("rev_{}", &digest[..16]);
        let mut effective = effective.clone();
        effective.revision_id = revision_id.clone();
        effective.digest = digest.clone();
        let effective_text = serde_json::to_string(&effective)?;
        let effective_digest = digest_text(&effective_text);
        let sources_digest = digest_text(&format!(
            "{:?}",
            editable
                .knowledge
                .iter()
                .flat_map(|k| k.source_version_ids.clone())
                .collect::<Vec<_>>()
        ));
        let _publication = self.blobs.publication();
        // Persist content closure in the content-addressed store first.
        self.blobs
            .put_text(&editable_text)
            .map_err(ApiError::from)?;
        self.blobs
            .put_text(&effective_text)
            .map_err(ApiError::from)?;
        let now = now_iso();
        let revision_id_for_tx = revision_id.clone();
        let scenario_id = scenario_id.to_string();
        let actor_id = actor_id.to_string();
        let builder_task_id = builder_task_id.map(ToString::to_string);
        let draft_id = draft_id.map(ToString::to_string);
        let effective_for_return = effective.clone();
        self.db.write(|tx| {
            let existing: Option<String> = tx
                .tx
                .query_row(
                    "SELECT id FROM scenario_revisions WHERE scenario_id=? AND digest=?",
                    params![scenario_id, digest],
                    |row| row.get(0),
                )
                .optional()?;
            let revision_id = if let Some(existing) = existing {
                existing
            } else {
                tx.tx.execute(
                    "INSERT INTO scenario_revisions
                      (id,scenario_id,parent_revision_id,schema_version,editable,effective,digest,effective_digest,sources_digest,actor_id,builder_task_id,applied_from_draft_id,created_at)
                     VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    params![
                        revision_id_for_tx,
                        scenario_id,
                        parent_revision_id,
                        schema_version,
                        editable_text,
                        effective_text,
                        digest,
                        effective_digest,
                        sources_digest,
                        actor_id,
                        builder_task_id,
                        draft_id,
                        now
                    ],
                )?;
                revision_id_for_tx
            };
            if activate {
                tx.tx.execute(
                    "UPDATE scenario_workspace SET active_revision_id=?, updated_at=? WHERE singleton_key=1",
                    params![revision_id, now],
                )?;
            }
            Ok(())
        })?;
        Ok(effective_for_return)
    }

    /* ---------------------------------------------------------------- *
     * legacy import
     * ---------------------------------------------------------------- */

    fn import_legacy_editable(&self, scenario: &Scenario) -> ApiResult<EditableScenario> {
        let mut editable = EditableScenario::default();
        editable.business.name = scenario
            .manifest
            .get("business")
            .and_then(|b| b.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(&scenario.id)
            .to_string();
        editable.business.goal = scenario
            .manifest
            .get("business")
            .and_then(|b| b.get("goal"))
            .and_then(Value::as_str)
            .or_else(|| scenario.manifest.get("description").and_then(Value::as_str))
            .unwrap_or("沿用导入的业务场景定义，按现有角色与交付模板执行。")
            .to_string();
        editable.delivery.template = scenario.template_text.clone();
        editable.delivery.sections = crate::scenario::template_sections(&scenario.template_text)
            .into_iter()
            .map(|(key, title)| DeliverySectionDef {
                key,
                title,
                requirement: "按场景模板与证据要求填写，缺失项显式标注".into(),
                ..Default::default()
            })
            .collect();
        editable.delivery.evidence_required = true;
        editable.checkpoints = scenario
            .checkpoints
            .iter()
            .map(|c| CheckpointDef {
                id: c.id.clone(),
                title: c.title.clone(),
                question: c.question.clone(),
                options: c.options.clone(),
                fact_key: c.fact_key.clone(),
                required: c.required,
            })
            .collect();
        let skills_dir = scenario.root.join("skills");
        let mut skill_bindings: HashMap<String, SkillBinding> = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(&skills_dir) {
            for entry in entries.flatten() {
                if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().to_string();
                let text =
                    std::fs::read_to_string(entry.path().join("SKILL.md")).unwrap_or_default();
                if text.trim().is_empty() {
                    continue;
                }
                let binding = self.install_skill_text(&id, &id, &text, "system-import")?;
                skill_bindings.insert(id, binding);
            }
        }
        for (id, decl) in &scenario.roles {
            let prompt =
                std::fs::read_to_string(scenario.root.join(&decl.prompt)).unwrap_or_default();
            let tools = if decl.tools.is_empty() {
                self.config
                    .policies
                    .role_tools
                    .get(id)
                    .cloned()
                    .unwrap_or_default()
            } else {
                decl.tools.clone()
            };
            editable.roles.insert(
                id.clone(),
                RoleDef {
                    name: decl.name.clone().unwrap_or_else(|| {
                        if id == "main" {
                            "主 Agent".into()
                        } else {
                            id.clone()
                        }
                    }),
                    description: decl.description.clone().unwrap_or_default(),
                    when_to_use: decl
                        .when_to_use
                        .clone()
                        .map(|text| text.trim().to_string())
                        .filter(|text| !text.is_empty())
                        .unwrap_or_else(|| {
                            if id == "main" {
                                "所有新任务的默认承接者".into()
                            } else {
                                String::new()
                            }
                        }),
                    enabled: true,
                    prompt,
                    skills: decl
                        .skills
                        .iter()
                        .filter_map(|s| skill_bindings.get(s).cloned())
                        .collect(),
                    tools,
                    model_profile: decl.model_profile.clone(),
                    is_main: id == "main",
                },
            );
        }
        if !editable.roles.contains_key("main") {
            editable.roles.insert("main".into(), main_role());
        }
        // Legacy knowledge files.
        let knowledge_dir = scenario.root.join("knowledge");
        if let Ok(entries) = std::fs::read_dir(&knowledge_dir) {
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .map(|e| e.path())
                .collect();
            files.sort();
            for (index, path) in files.iter().enumerate() {
                let text = std::fs::read_to_string(path).unwrap_or_default();
                if text.trim().is_empty() {
                    continue;
                }
                editable.knowledge.push(KnowledgeDef {
                    id: format!("legacy-{:02}", index + 1),
                    title: path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| format!("知识 {}", index + 1)),
                    text,
                    source_version_ids: Vec::new(),
                    status: "confirmed".into(),
                    ..Default::default()
                });
            }
        }
        // Domain packages: industry knowledge, policy and deterministic rules are
        // composed at build time and frozen into the editable scenario.
        if !scenario.domain_packages.is_empty() {
            editable.domain_packages = scenario.domain_packages.clone();
            self.apply_domain_packages(&mut editable, &scenario.root)?;
        }
        // Merge legacy settings overrides. They were previously displayed but
        // not consistently used at execution time; migration keeps them.
        if let Some(Value::Object(overrides)) = self.setting("agents") {
            for (id, saved) in overrides {
                let role = editable.roles.entry(id.clone()).or_insert_with(|| RoleDef {
                    name: saved["name"].as_str().unwrap_or(&id).to_string(),
                    description: saved["description"].as_str().unwrap_or("").to_string(),
                    // Legacy settings carry no responsibility scope; leaving it
                    // empty surfaces a validation gap instead of inventing one.
                    when_to_use: saved["whenToUse"].as_str().unwrap_or("").to_string(),
                    enabled: true,
                    prompt: String::new(),
                    skills: Vec::new(),
                    tools: self
                        .config
                        .policies
                        .role_tools
                        .get(&id)
                        .cloned()
                        .unwrap_or_default(),
                    model_profile: None,
                    is_main: id == "main",
                });
                if let Some(name) = saved["name"].as_str() {
                    role.name = name.to_string();
                }
                if let Some(desc) = saved["description"].as_str() {
                    role.description = desc.to_string();
                }
                if let Some(prompt) = saved["prompt"].as_str() {
                    role.prompt = prompt.to_string();
                }
                if let Some(tools) = saved["tools"].as_array() {
                    role.tools = tools
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect();
                }
                if let Some(skills) = saved["skills"].as_array() {
                    role.skills = skills
                        .iter()
                        .filter_map(Value::as_str)
                        .filter_map(|id| skill_bindings.get(id).cloned())
                        .collect();
                }
                if let Some(profile) = saved.get("modelProfile") {
                    role.model_profile = profile.as_str().map(ToString::to_string);
                }
                if let Some(enabled) = saved["enabled"].as_bool() {
                    role.enabled = enabled;
                }
                editable.mark_source(&format!("/roles/{}/prompt", id), "imported", None, false);
            }
        }
        if let Some(Value::Array(disabled)) = self.setting("disabledRoles") {
            for id in disabled.iter().filter_map(Value::as_str) {
                if let Some(role) = editable.roles.get_mut(id) {
                    role.enabled = false;
                }
            }
        }
        editable.gaps = vec!["导入的配置尚未经过场景维护对话复核；可在业务场景中继续补充。".into()];
        Ok(editable)
    }

    /* ---------------------------------------------------------------- *
     * resolution + validation
     * ---------------------------------------------------------------- */

    /// Registered, executable business tools. This is an existence check, not a
    /// role-authorization list: a role's own `tools` configuration is
    /// authoritative, except for explicit deployment-wide disables.
    pub fn platform_tools(&self) -> Vec<String> {
        let mut set: BTreeMap<String, ()> = BTreeMap::new();
        for tool in default_main_tools()
            .into_iter()
            .chain(default_specialist_tools())
        {
            set.insert(tool, ());
        }
        for tool in &self.config.policies.disabled_tools {
            set.remove(tool);
        }
        set.keys().cloned().collect()
    }

    pub fn resolve(
        &self,
        scenario_id: &str,
        revision_id: &str,
        editable: &EditableScenario,
    ) -> ApiResult<EffectiveScenario> {
        let platform = self.platform_tools();
        let platform_set: HashSet<&String> = platform.iter().collect();
        let default_profile = self.default_profile_id();
        let mut effective = EffectiveScenario {
            build_report: editable.build_report.clone(),
            schema_version: editable.schema_version,
            scenario_id: scenario_id.to_string(),
            revision_id: revision_id.to_string(),
            digest: String::new(),
            business: editable.business.clone(),
            roles: BTreeMap::new(),
            knowledge: editable.knowledge.clone(),
            delivery: editable.delivery.clone(),
            checkpoints: editable.checkpoints.clone(),
            plugins: Vec::new(),
            gaps: editable.gaps.clone(),
            role_catalog: String::new(),
            warnings: Vec::new(),
            created_at: now_iso(),
            rules: editable.rules.clone(),
            domain_packages: editable.domain_package_refs.clone(),
            rag_corpus_id: editable.rag_corpus_id.clone(),
            authority: editable.authority.clone(),
            conventions: editable.conventions.clone(),
        };

        for (id, role) in &editable.roles {
            // Customer role configuration is authoritative. The platform only
            // verifies that the tool is registered and not explicitly disabled.
            let mut tools: Vec<String> = role
                .tools
                .iter()
                .filter(|t| platform_set.contains(t))
                .cloned()
                .collect();
            if id == "main" {
                for required in [
                    "af.plan",
                    "af.delegate",
                    "af.review_result",
                    "af.deliver",
                ] {
                    if platform_set.contains(&required.to_string())
                        && !tools.iter().any(|t| t == required)
                    {
                        tools.push(required.to_string());
                    }
                }
            }
            tools.sort();
            tools.dedup();
            let missing_tools: Vec<String> = role
                .tools
                .iter()
                .filter(|t| !platform_set.contains(t))
                .cloned()
                .collect();
            if !missing_tools.is_empty() {
                effective.warnings.push(format!(
                    "角色 {} 申请了当前不可用的工具（未注册或部署已禁用）：{}",
                    id,
                    missing_tools.join("、")
                ));
            }
            let mut skills = Vec::new();
            // Package skills are part of the built agent: they are injected here
            // so the runtime contract (role.skills) stays unchanged.
            for skill in &editable.package_skills {
                if !skill.roles.is_empty() && !skill.roles.iter().any(|r| r == id) {
                    continue;
                }
                skills.push(EffectiveSkill {
                    extension_id: skill.id.clone(),
                    digest: skill.digest.clone(),
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    content: skill.content.clone(),
                    status: "PACKAGE".into(),
                    resources: Vec::new(),
                });
            }
            for binding in &role.skills {
                match self.load_skill(&binding.extension_id, &binding.digest) {
                    Ok(Some((content, description, status, resources))) => {
                        skills.push(EffectiveSkill {
                            extension_id: binding.extension_id.clone(),
                            digest: binding.digest.clone(),
                            name: binding.name.clone(),
                            description,
                            content,
                            status,
                            resources,
                        })
                    }
                    _ => {
                        skills.push(EffectiveSkill {
                            extension_id: binding.extension_id.clone(),
                            digest: binding.digest.clone(),
                            name: binding.name.clone(),
                            description: String::new(),
                            content: String::new(),
                            status: "MISSING".into(),
                            resources: Vec::new(),
                        });
                        effective.warnings.push(format!(
                            "角色 {} 绑定的 Skill {} 尚未安装或已失效",
                            id, binding.extension_id
                        ));
                    }
                }
            }
            let model =
                self.resolve_model(role.model_profile.as_deref(), default_profile.as_deref());
            if model.is_none() {
                effective.warnings.push(format!(
                    "角色 {} 的模型配置不可用（{}），执行时将使用部署默认模型",
                    id,
                    role.model_profile.as_deref().unwrap_or("跟随项目默认")
                ));
            }
            effective.roles.insert(
                id.clone(),
                EffectiveRole {
                    id: id.clone(),
                    name: if role.name.trim().is_empty() {
                        id.clone()
                    } else {
                        role.name.clone()
                    },
                    description: role.description.clone(),
                    when_to_use: role.when_to_use.clone(),
                    enabled: role.enabled,
                    is_main: role.is_main || id == "main",
                    prompt: role.prompt.clone(),
                    prompt_digest: digest_text(&role.prompt),
                    skills,
                    requested_tools: role.tools.clone(),
                    tools,
                    model,
                },
            );
        }
        if !effective.roles.contains_key("main") {
            effective
                .roles
                .insert("main".into(), effective_role_from_def("main", &main_role()));
        }
        // Plugin bindings are only READY when the connection is verified and granted.
        for binding in &editable.plugin_bindings {
            let connection = binding
                .connection_id
                .as_deref()
                .and_then(|id| {
                    self.db
                        .read(|c| {
                            get_json(
                                c,
                                "SELECT verify_state, revoked_at, config_digest FROM scenario_connections WHERE id=?",
                                params![id],
                            )
                        })
                        .ok()
                        .flatten()
                });
            let (status, detail) = match connection {
                None => (
                    "NEEDS_CONNECTION".to_string(),
                    "尚未配置可用连接".to_string(),
                ),
                Some(c) if c["revoked_at"].as_str().is_some() => {
                    ("REVOKED".to_string(), "连接已被撤销".to_string())
                }
                Some(c) if c["verify_state"].as_str() == Some("VERIFIED") => {
                    ("READY".to_string(), "连接已验证".to_string())
                }
                Some(_) => ("UNVERIFIED".to_string(), "连接尚未验证".to_string()),
            };
            effective.plugins.push(EffectivePlugin {
                plugin_id: binding.plugin_id.clone(),
                operation_id: binding.operation_id.clone(),
                connection_id: binding.connection_id.clone(),
                status,
                detail,
            });
        }
        super::decisions::apply_to_effective(editable, &mut effective);
        effective.role_catalog = effective.role_catalog_text();
        Ok(effective)
    }

    pub fn resolve_project_model(&self) -> Option<ResolvedModel> {
        self.resolve_model(None, self.default_profile_id().as_deref())
    }

    fn resolve_model(
        &self,
        requested: Option<&str>,
        default_profile: Option<&str>,
    ) -> Option<ResolvedModel> {
        let profile_id = requested.or(default_profile)?;
        let profile = self.profile(profile_id)?;
        let provider_id = profile["provider"].as_str().unwrap_or("");
        if provider_id.is_empty() || profile["name"].as_str().unwrap_or("").is_empty() {
            return None;
        }
        let provider = self.provider(provider_id);
        let configured = provider
            .as_ref()
            .map(|p| {
                p["baseUrl"]
                    .as_str()
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false)
            })
            .unwrap_or_else(|| {
                self.config
                    .model
                    .profiles
                    .values()
                    .any(|p| p.provider == provider_id)
            });
        if !configured {
            return None;
        }
        Some(ResolvedModel {
            profile_id: profile_id.to_string(),
            provider: provider_id.to_string(),
            name: profile["name"].as_str().unwrap_or("").to_string(),
            max_tokens: profile["maxTokens"].as_u64().unwrap_or(8192) as u32,
            source: if requested.is_some() {
                "role".into()
            } else {
                "project".into()
            },
        })
    }

    fn validate_domain_build(&self, editable: &EditableScenario) -> Vec<crate::domain::LintIssue> {
        let roles = editable
            .roles
            .iter()
            .filter(|(_, r)| r.enabled)
            .map(|(id, _)| id.clone())
            .collect();
        let mut issues = crate::domain::lint_resolved(editable, &roles);
        issues.extend(crate::domain::build::validate(editable));
        if let Some(fallback) = editable.build_report.as_ref().and_then(|r| r.plan.fallback_role.as_ref()) {
            if !self.platform_tools().iter().any(|tool| tool == "af.submit_result") {
                issues.push(crate::domain::LintIssue {
                    code: "BUILD_FALLBACK_TOOL_DISABLED".into(), severity: "error".into(),
                    pointer: format!("/roles/{fallback}/tools"),
                    message: "兜底角色所需的 af.submit_result 被平台禁用".into(),
                });
            }
        }
        issues
    }

    pub fn validate(&self, editable: &EditableScenario) -> Value {
        let mut issues: Vec<Value> = Vec::new();
        let mut push = |pointer: &str, code: &str, message: &str, severity: &str| {
            issues.push(json!({
                "pointer": pointer,
                "code": code,
                "message": message,
                "severity": severity,
            }));
        };
        if let Err(error) = crate::domain::adapter::ensure_compatible(&editable.delivery) {
            push("/delivery/decisionPolicy", "DOMAIN_ADAPTER_INCOMPATIBLE", &error.message, "error");
        }
        if editable.schema_version != SCHEMA_VERSION {
            push(
                "/schemaVersion",
                "SCHEMA_VERSION",
                "不支持的配置版本，请重新生成草稿",
                "error",
            );
        }
        if editable.business.name.trim().is_empty() {
            push("/business/name", "MISSING", "缺少业务名称", "error");
        }
        if editable.business.goal.trim().is_empty() {
            push("/business/goal", "MISSING", "缺少业务目标", "error");
        }
        if !editable.roles.contains_key("main") {
            push("/roles/main", "MISSING", "必须存在唯一的主 Agent", "error");
        }
        let profiles: HashSet<String> = self
            .profiles()
            .into_iter()
            .filter_map(|p| p["id"].as_str().map(ToString::to_string))
            .collect();
        let platform: HashSet<String> = self.platform_tools().into_iter().collect();
        let extensions: HashMap<String, String> = self
            .db
            .read(|c| get_all_json(c, "SELECT id, status FROM scenario_extensions", []))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| {
                Some((
                    e["id"].as_str()?.to_string(),
                    e["status"].as_str()?.to_string(),
                ))
            })
            .collect();
        if !matches!(
            editable.delivery.completion_target.as_str(),
            "" | "research" | "formal_decision"
        ) {
            push(
                "/delivery/completionTarget",
                "INVALID",
                "完成目标须为 research 或 formal_decision",
                "error",
            );
        }
        let mut section_keys = HashSet::new();
        for (idx, section) in editable.delivery.sections.iter().enumerate() {
            if section.key.trim().is_empty() {
                push(
                    &format!("/delivery/sections/{idx}/key"),
                    "MISSING",
                    "交付章节 key 不能为空",
                    "error",
                );
            } else if !section_keys.insert(section.key.clone()) {
                push(
                    &format!("/delivery/sections/{idx}/key"),
                    "DUPLICATE",
                    "交付章节 key 重复",
                    "error",
                );
            }
        }
        if editable.delivery.template.trim().is_empty()
            && editable.delivery.sections.is_empty()
            && editable
                .build_report
                .as_ref()
                .is_none_or(|b| b.retained_modules.is_empty())
        {
            push("/delivery", "MISSING", "缺少交付模板或章节定义", "error");
        }
        let mut checkpoint_ids = HashSet::new();
        for (idx, checkpoint) in editable.checkpoints.iter().enumerate() {
            if checkpoint.id.trim().is_empty() || !checkpoint_ids.insert(checkpoint.id.clone()) {
                push(
                    &format!("/checkpoints/{idx}/id"),
                    "DUPLICATE_OR_MISSING",
                    "检查点 ID 必须唯一且非空",
                    "error",
                );
            }
            if checkpoint.question.trim().is_empty() {
                push(
                    &format!("/checkpoints/{idx}/question"),
                    "MISSING",
                    "检查点问题不能为空",
                    "error",
                );
            }
        }
        for (id, role) in &editable.roles {
            let base = format!("/roles/{}", id);
            if id == BUILDER_SCENARIO_ID || id.starts_with("af-") {
                push(
                    &base,
                    "RESERVED_ROLE",
                    "客户配置不能创建 AF 内置维护身份",
                    "error",
                );
            }
            if !valid_role_id(id) {
                push(
                    &base,
                    "INVALID_ID",
                    "角色 ID 只能包含小写字母、数字、下划线和短横线",
                    "error",
                );
            }
            if role.name.trim().is_empty() {
                push(
                    &format!("{}/name", base),
                    "MISSING",
                    "角色名称不能为空",
                    "error",
                );
            }
            if role.prompt.trim().is_empty() {
                push(
                    &format!("{}/prompt", base),
                    "MISSING",
                    "角色 Prompt 不能为空",
                    "error",
                );
            }
            // Specialist-first needs a reviewable responsibility list: without
            // these two fields the runtime catalog can only say “未填写职责”.
            if role.enabled && !role.is_main && id != "main" {
                if role.description.trim().is_empty() {
                    push(
                        &format!("{}/description", base),
                        "ROLE_RESPONSIBILITY_MISSING",
                        "专业角色必须填写职责说明（负责什么、不负责什么），否则主 Agent 无法据此判断是否应委派",
                        "error",
                    );
                }
                if role.when_to_use.trim().is_empty() {
                    push(
                        &format!("{}/whenToUse", base),
                        "ROLE_WHEN_TO_USE_MISSING",
                        "专业角色必须填写适用时机（哪类任务、哪个模块应交给它），否则分工依据不可审查",
                        "error",
                    );
                }
            }
            if id == "main" && !role.enabled {
                push(&base, "MAIN_DISABLED", "主 Agent 必须保持启用", "error");
            }
            if (role.is_main || id == "main")
                && !role.tools.iter().any(|t| t == "af.delegate")
                && editable.roles.len() > 1
            {
                push(
                    &format!("{}/tools", base),
                    "MAIN_ORCHESTRATION",
                    "主 Agent 需要委派工具 af.delegate 才能使用专业角色",
                    "warning",
                );
            }
            for tool in &role.tools {
                if !platform.contains(tool) {
                    let disabled = self
                        .config
                        .policies
                        .disabled_tools
                        .iter()
                        .any(|t| t == tool);
                    let message = if disabled {
                        format!("部署已禁用工具 {}", tool)
                    } else {
                        format!("平台未注册工具 {}", tool)
                    };
                    push(
                        &format!("{}/tools", base),
                        if disabled {
                            "DISABLED_TOOL"
                        } else {
                            "UNKNOWN_TOOL"
                        },
                        &message,
                        if disabled { "warning" } else { "error" },
                    );
                }
            }
            if let Some(profile) = &role.model_profile {
                if !profiles.contains(profile) {
                    push(
                        &format!("{}/modelProfile", base),
                        "UNKNOWN_MODEL",
                        &format!("模型配置 {} 不存在", profile),
                        "error",
                    );
                }
            }
            for (index, binding) in role.skills.iter().enumerate() {
                match extensions.get(&binding.extension_id) {
                    None => push(
                        &format!("{}/skills/{}/extensionId", base, index),
                        "MISSING_EXTENSION",
                        "绑定的 Skill 尚未上传或安装",
                        "error",
                    ),
                    Some(status) if status == "FAILED" || status == "DISABLED" => push(
                        &format!("{}/skills/{}/status", base, index),
                        "EXTENSION_NOT_READY",
                        "绑定的 Skill 当前不可用",
                        "error",
                    ),
                    _ => {}
                }
            }
        }
        // Resolved-level domain lint: the same rule checks as package install, so a
        // draft/apply/edit path cannot introduce a C-level or unparsable rule.
        for issue in self.validate_domain_build(editable) {
            push(&issue.pointer, &issue.code, &issue.message, &issue.severity);
        }
        for issue in crate::scenario::review::validate(editable) {
            push(&issue.pointer, &issue.code, &issue.message, &issue.severity);
        }

        for (idx, knowledge) in editable.knowledge.iter().enumerate() {
            if knowledge.text.trim().is_empty() {
                push(
                    &format!("/knowledge/{}/text", idx),
                    "MISSING",
                    "知识内容为空",
                    "error",
                );
            }
        }
        drop(push);
        let errors = issues
            .iter()
            .filter(|i| i["severity"].as_str() == Some("error"))
            .count();
        json!({
            "ok": errors == 0,
            "errorCount": errors,
            "warningCount": issues.len() - errors,
            "issues": issues,
        })
    }

    /* ---------------------------------------------------------------- *
     * drafts
     * ---------------------------------------------------------------- */

    pub fn get_draft(&self, draft_id: &str) -> ApiResult<Value> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM scenario_drafts WHERE id=?",
                params![draft_id],
            )
        })?;
        row.ok_or_else(|| ApiError::not_found("scenario draft not found"))
    }

    pub fn editable_from_draft(&self, draft_id: &str) -> ApiResult<EditableScenario> {
        let row = self.get_draft(draft_id)?;
        serde_json::from_str(row["editable"].as_str().unwrap_or("{}"))
            .map_err(|e| ApiError::internal(format!("draft definition invalid: {e}")))
    }

    pub fn create_draft(&self, actor_id: &str, from_current: bool) -> ApiResult<Value> {
        let ws = self
            .workspace()?
            .ok_or_else(|| ApiError::internal("workspace not initialized"))?;
        // Reuse an active draft instead of creating parallel editable copies.
        if let Some(existing) = self.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM scenario_drafts WHERE scenario_id=? AND status NOT IN ('APPLIED','DISCARDED') ORDER BY updated_at DESC LIMIT 1",
                params![ws.scenario_id],
            )
        })? {
            return Ok(existing);
        }
        let (base_revision, editable) = if from_current {
            match self.current_editable()? {
                Some((revision, editable)) => (Some(revision), editable),
                None => (None, EditableScenario::new_empty()),
            }
        } else {
            (None, EditableScenario::new_empty())
        };
        let draft_id = new_id("draft");
        let now = now_iso();
        let editable_text = serde_json::to_string(&editable)?;
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO scenario_drafts
                  (id,scenario_id,base_revision_id,seq,status,editable,validation,generated_from,applied_revision_id,created_by,created_at,updated_at)
                 VALUES (?,?,?,1,'EDITING',?, '{}', '{}', NULL, ?, ?, ?)",
                params![
                    draft_id,
                    ws.scenario_id,
                    base_revision,
                    editable_text,
                    actor_id,
                    now,
                    now
                ],
            )?;
            Ok(())
        })?;
        self.get_draft(&draft_id)
    }

    pub fn save_draft(
        &self,
        draft_id: &str,
        editable: &EditableScenario,
        seq: i64,
        status: &str,
    ) -> ApiResult<Value> {
        let validation = self.validate(editable);
        let editable_text = serde_json::to_string(editable)?;
        let now = now_iso();
        let rows = self.db.write_api(|tx| {
            let changed = tx.tx.execute(
                "UPDATE scenario_drafts SET editable=?, seq=?, status=?, validation=?, updated_at=? WHERE id=? AND seq=? AND status NOT IN ('APPLIED','DISCARDED')",
                params![
                    editable_text,
                    seq + 1,
                    status,
                    serde_json::to_string(&validation)?,
                    now,
                    draft_id,
                    seq
                ],
            )?;
            if changed == 0 {
                return Err(ApiError::conflict(
                    "SCENARIO_CONFLICT",
                    "草稿已被其他页面更新，请刷新后重试",
                ));
            }
            Ok(())
        })?;
        let _ = rows;
        self.get_draft(draft_id)
    }

    /// Apply a structured patch. `manual` marks fields as human-maintained so
    /// later AI regeneration cannot silently overwrite them.
    pub fn patch_draft(
        &self,
        draft_id: &str,
        expected_seq: i64,
        patch: &Value,
        actor_id: &str,
        manual: bool,
        source_ref: Option<&str>,
    ) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        let current_seq = draft["seq"].as_i64().unwrap_or(0);
        if expected_seq != current_seq {
            return Err(ApiError::conflict(
                "SCENARIO_CONFLICT",
                format!(
                    "草稿版本已变化（当前 seq={}, 提交 seq={}），请刷新后再修改",
                    current_seq, expected_seq
                ),
            ));
        }
        let mut editable = self.editable_from_draft(draft_id)?;
        let origin = if manual { "manual" } else { "generated" };
        let mut conflicts: Vec<String> = Vec::new();
        apply_patch(
            &mut editable,
            patch,
            manual,
            origin,
            source_ref,
            &mut conflicts,
        )?;
        editable.gaps = compute_gaps(&editable, &self.validate(&editable));
        let status = if self.validate(&editable)["ok"].as_bool().unwrap_or(false) {
            "READY_TO_APPLY"
        } else {
            "EDITING"
        };
        let validation = self.validate(&editable);
        let editable_text = serde_json::to_string(&editable)?;
        let now = now_iso();
        self.db.write_api(|tx| {
            let changed = tx.tx.execute(
                "UPDATE scenario_drafts SET editable=?, seq=?, status=?, validation=?, updated_at=? WHERE id=? AND seq=?",
                params![
                    editable_text,
                    current_seq + 1,
                    status,
                    serde_json::to_string(&validation)?,
                    now,
                    draft_id,
                    current_seq
                ],
            )?;
            if changed == 0 {
                return Err(ApiError::conflict(
                    "SCENARIO_CONFLICT",
                    "草稿已被其他页面修改，请刷新后重试",
                ));
            }
            Ok(())
        })?;
        let mut out = self.get_draft(draft_id)?;
        out["manualConflicts"] = json!(conflicts);
        out["actorId"] = json!(actor_id);
        Ok(out)
    }

    pub fn preview(&self, draft_id: &str) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        let editable = self.editable_from_draft(draft_id)?;
        let validation = self.validate(&editable);
        let seq = draft["seq"].as_i64().unwrap_or(0);
        let base = draft["base_revision_id"].as_str().unwrap_or("");
        let preview_digest = digest_text(&format!(
            "{}|{}|{}|{}",
            draft_id,
            seq,
            base,
            serde_json::to_string(&editable)?
        ));
        let effective = self.resolve(
            draft["scenario_id"].as_str().unwrap_or(""),
            draft["base_revision_id"].as_str().unwrap_or("draft"),
            &editable,
        )?;
        let groups = preview_groups(&editable, &effective);
        Ok(json!({
            "draftId": draft_id,
            "draftSeq": seq,
            "baseRevisionId": if base.is_empty() { Value::Null } else { json!(base) },
            "previewDigest": preview_digest,
            "status": draft["status"],
            "build": editable.build_report,
            "applicable": validation["ok"].as_bool().unwrap_or(false),
            "validation": validation,
            "gaps": editable.gaps,
            "groups": groups,
        }))
    }

    pub fn diff(&self, draft_id: &str) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        let draft_editable = self.editable_from_draft(draft_id)?;
        let base_revision = draft["base_revision_id"].as_str().unwrap_or("");
        let base = if base_revision.is_empty() {
            None
        } else {
            self.db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT editable FROM scenario_revisions WHERE id=?",
                        params![base_revision],
                    )
                })?
                .and_then(|row| {
                    serde_json::from_str::<EditableScenario>(
                        row["editable"].as_str().unwrap_or("{}"),
                    )
                    .ok()
                })
        };
        let mut changes: Vec<Value> = Vec::new();
        match &base {
            None => changes.push(json!({
                "pointer": "/",
                "kind": "create",
                "summary": "首次建立场景配置",
            })),
            Some(base) => {
                diff_value(
                    "",
                    &serde_json::to_value(base)?,
                    &serde_json::to_value(&draft_editable)?,
                    &mut changes,
                );
            }
        }
        let manual: Vec<Value> = draft_editable
            .field_sources
            .iter()
            .filter(|(_, s)| s.manual)
            .map(|(pointer, s)| json!({ "pointer": pointer, "source": s }))
            .collect();
        Ok(json!({
            "draftId": draft_id,
            "draftSeq": draft["seq"],
            "baseRevisionId": if base_revision.is_empty() { Value::Null } else { json!(base_revision) },
            "changes": changes,
            "manualFields": manual,
            "changeCount": changes.len(),
        }))
    }

    /* ---------------------------------------------------------------- *
     * apply
     * ---------------------------------------------------------------- */

    pub fn authorize_apply(
        &self,
        draft_id: &str,
        seq: i64,
        preview_digest: &str,
        actor_id: &str,
        source: &str,
        source_ref: Option<&str>,
    ) -> ApiResult<String> {
        let id = new_id("authz");
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO scenario_apply_authorizations
                  (id,draft_id,draft_seq,preview_digest,actor_id,source,source_ref,consumed,created_at,consumed_at)
                 VALUES (?,?,?,?,?,?,?,0,?,NULL)",
                params![
                    id,
                    draft_id,
                    seq,
                    preview_digest,
                    actor_id,
                    source,
                    source_ref,
                    now_iso()
                ],
            )?;
            Ok(())
        })?;
        Ok(id)
    }

    pub fn apply(&self, command: ApplyCommand) -> ApiResult<Value> {
        let draft = self.get_draft(&command.draft_id)?;
        if draft["status"].as_str() == Some("APPLIED") {
            if let Some(revision) = draft["applied_revision_id"].as_str() {
                return self.revision_summary(revision);
            }
        }
        let seq = draft["seq"].as_i64().unwrap_or(0);
        if seq != command.expected_seq {
            return Err(ApiError::conflict(
                "SCENARIO_CONFLICT",
                format!(
                    "草稿已更新（当前 seq={}, 提交 seq={}），请先查看最新内容",
                    seq, command.expected_seq
                ),
            ));
        }
        if let Some(expected) = &command.preview_digest {
            let preview = self.preview(&command.draft_id)?;
            if preview["previewDigest"].as_str() != Some(expected.as_str()) {
                return Err(ApiError::conflict(
                    "PREVIEW_STALE",
                    "预览内容已变化，请重新查看后再确认应用",
                ));
            }
            let authorization = self.db.read(|c| {
                get_json(
                    c,
                    "SELECT id FROM scenario_apply_authorizations
                      WHERE draft_id=? AND draft_seq=? AND preview_digest=? AND consumed=0
                      ORDER BY created_at DESC LIMIT 1",
                    params![command.draft_id, seq, expected],
                )
            })?;
            if authorization.is_none() {
                return Err(ApiError::conflict(
                    "APPLY_AUTHORIZATION_REQUIRED",
                    "需要用户对当前预览的明确确认才能应用",
                ));
            }
        } else {
            return Err(ApiError::conflict(
                "APPLY_AUTHORIZATION_REQUIRED",
                "应用必须绑定用户确认过的预览摘要",
            ));
        }
        let editable = self.editable_from_draft(&command.draft_id)?;
        let validation = self.validate(&editable);
        if !validation["ok"].as_bool().unwrap_or(false) {
            return Err(ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_SCENARIO",
                "业务场景校验未通过，请修正列出的问题并重新提交，未保存新版本",
            )
            .with_details(validation));
        }
        let scenario_id = draft["scenario_id"].as_str().unwrap_or("").to_string();
        let base_revision = draft["base_revision_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if self.workspace()?.and_then(|w| w.active_revision_id) != base_revision {
            return Err(ApiError::conflict("SCENARIO_CONFLICT", "生效版本已经更新，请基于最新版本重新修订并校验"));
        }
        // Resolve outside the write transaction (reads settings/tables).
        let effective = self.resolve(&scenario_id, "", &editable)?;
        let applied = self.insert_revision(
            &scenario_id,
            base_revision.as_deref(),
            &editable,
            &effective,
            &command.actor_id,
            None,
            Some(&command.draft_id),
            false,
        )?;
        let revision_id = applied.revision_id.clone();
        let now = now_iso();
        let ws_builder = self
            .workspace()?
            .and_then(|ws| ws.builder_task_id)
            .unwrap_or_default();
        let actor = command.actor_id.clone();
        let source = command.source.clone();
        let source_ref = command.source_ref.clone();
        self.db.write_api(|tx| {
            // Re-check the pointer/draft inside the single write transaction.
            let current_seq: i64 = tx.tx.query_row(
                "SELECT seq FROM scenario_drafts WHERE id=?",
                params![command.draft_id],
                |row| row.get(0),
            )?;
            if current_seq != command.expected_seq {
                return Err(ApiError::conflict(
                    "SCENARIO_CONFLICT",
                    "应用期间草稿发生变化，请重新查看后确认",
                ));
            }
            tx.tx.execute(
                "UPDATE scenario_drafts SET status='APPLIED', applied_revision_id=?, updated_at=? WHERE id=?",
                params![revision_id, now, command.draft_id],
            )?;
            tx.tx.execute(
                "UPDATE scenario_apply_authorizations SET consumed=1, consumed_at=?
                  WHERE draft_id=? AND draft_seq=? AND consumed=0",
                params![now, command.draft_id, command.expected_seq],
            )?;
            tx.tx.execute(
                "UPDATE scenario_workspace SET active_revision_id=?, updated_at=? WHERE singleton_key=1",
                params![revision_id, now],
            )?;
            if !ws_builder.is_empty() {
                let payload = json!({
                    "draftId": command.draft_id,
                    "draftSeq": command.expected_seq,
                    "revisionId": revision_id,
                    "source": source,
                    "sourceRef": source_ref,
                    "actorId": actor,
                    "previewDigest": command.preview_digest,
                    "idempotencyKey": command.idempotency_key,
                });
                tx.audit(
                    &ws_builder,
                    None,
                    crate::models::Actor::user(&actor),
                    "scenario.applied",
                    payload,
                )?;
            }
            Ok(())
        })?;
        let mut summary = self.revision_summary(&revision_id)?;
        summary["applied"] = json!(true);
        Ok(summary)
    }

    pub fn revision_summary(&self, revision_id: &str) -> ApiResult<Value> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT id,scenario_id,digest,effective_digest,parent_revision_id,actor_id,created_at,editable FROM scenario_revisions WHERE id=?",
                params![revision_id],
            )
        })?;
        let row = row.ok_or_else(|| ApiError::not_found("scenario revision not found"))?;
        let editable: EditableScenario =
            serde_json::from_str(row["editable"].as_str().unwrap_or("{}")).unwrap_or_default();
        Ok(json!({
            "revisionId": row["id"],
            "scenarioId": row["scenario_id"],
            "digest": row["digest"],
            "effectiveDigest": row["effective_digest"],
            "parentRevisionId": row["parent_revision_id"],
            "actorId": row["actor_id"],
            "createdAt": row["created_at"],
            "business": editable.business,
            "roles": editable.roles.iter().map(|(id, r)| json!({
                "id": id,
                "name": r.name,
                "description": r.description,
                "whenToUse": r.when_to_use,
                "enabled": r.enabled,
                "isMain": r.is_main || id == "main",
                "tools": r.tools,
                "skills": r.skills,
                "modelProfile": r.model_profile,
            })).collect::<Vec<_>>(),
            "knowledgeCount": editable.knowledge.len(),
            "deliverySections": editable.delivery.sections,
            "deliveryInstructions": editable.delivery.instructions,
            "deliverySummary": editable.delivery.summary,
            "evidenceRequired": editable.delivery.evidence_required,
            "gaps": editable.gaps,
        }))
    }

    pub fn revision_history(&self) -> ApiResult<Vec<Value>> {
        let revisions = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT id FROM scenario_revisions WHERE scenario_id=(SELECT scenario_id FROM scenario_workspace WHERE singleton_key=1) ORDER BY created_at DESC, rowid DESC",
                [],
            )
        })?;
        revisions
            .iter()
            .filter_map(|row| row["id"].as_str())
            .map(|id| self.revision_summary(id))
            .collect()
    }

    pub fn revision_diff(&self, revision_id: &str) -> ApiResult<Value> {
        let revision = self.db.read(|c| {
            get_json(
                c,
                "SELECT id,parent_revision_id,editable FROM scenario_revisions
                 WHERE id=? AND scenario_id=(SELECT scenario_id FROM scenario_workspace WHERE singleton_key=1)",
                params![revision_id],
            )
        })?;
        let revision = revision.ok_or_else(|| ApiError::not_found("scenario revision not found"))?;
        let Some(parent_id) = revision["parent_revision_id"].as_str() else {
            return Ok(json!({ "revisionId": revision_id, "parentRevisionId": null, "changes": [] }));
        };
        let parent = self.db.read(|c| {
            get_json(
                c,
                "SELECT editable FROM scenario_revisions WHERE id=?",
                params![parent_id],
            )
        })?;
        let parent = parent.ok_or_else(|| ApiError::not_found("parent scenario revision not found"))?;
        let current: Value = serde_json::from_str(revision["editable"].as_str().unwrap_or("{}"))?;
        let previous: Value = serde_json::from_str(parent["editable"].as_str().unwrap_or("{}"))?;
        let mut before = BTreeMap::new();
        let mut after = BTreeMap::new();
        flatten_revision_value(&previous, "", &mut before);
        flatten_revision_value(&current, "", &mut after);
        let paths: BTreeSet<String> = before.keys().chain(after.keys()).cloned().collect();
        let changes = paths
            .into_iter()
            .filter_map(|path| {
                let old = before.get(&path);
                let new = after.get(&path);
                if old == new {
                    return None;
                }
                let status = match (old, new) {
                    (None, Some(_)) => "added",
                    (Some(_), None) => "removed",
                    _ => "changed",
                };
                Some(json!({
                    "path": path,
                    "label": revision_diff_label(&path, &current),
                    "status": status,
                    "before": old.map(revision_diff_value),
                    "after": new.map(revision_diff_value),
                }))
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "revisionId": revision_id,
            "parentRevisionId": parent_id,
            "changes": changes,
        }))
    }

    pub fn validated_revision_for_task(
        &self,
        revision_id: &str,
    ) -> ApiResult<Arc<EffectiveScenario>> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT editable,effective FROM scenario_revisions
                 WHERE id=? AND scenario_id=(SELECT scenario_id FROM scenario_workspace WHERE singleton_key=1)",
                params![revision_id],
            )
        })?;
        let row = row.ok_or_else(|| ApiError::not_found("business scenario version not found"))?;
        let editable: EditableScenario =
            serde_json::from_str(row["editable"].as_str().unwrap_or("{}"))?;
        let validation = self.validate(&editable);
        if !validation["ok"].as_bool().unwrap_or(false) {
            return Err(ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_SCENARIO_VERSION",
                "该业务场景版本当前无法通过校验，不能用于新任务",
            )
            .with_details(validation));
        }
        let effective: EffectiveScenario =
            serde_json::from_str(row["effective"].as_str().unwrap_or("{}"))?;
        Ok(Arc::new(effective))
    }

    /* ---------------------------------------------------------------- *
     * settings adapter (Agent forms)
     * ---------------------------------------------------------------- */

    pub fn agent_list(&self) -> ApiResult<Vec<Value>> {
        let Some(effective) = self.current_effective()? else {
            return Ok(Vec::new());
        };
        let mut out: Vec<Value> = Vec::new();
        for (id, role) in &effective.roles {
            if role.id == BUILDER_SCENARIO_ID || id.starts_with("af-") {
                continue;
            }
            out.push(json!({
                "id": id,
                "name": role.name,
                "description": role.description,
                "whenToUse": role.when_to_use,
                "enabled": role.enabled,
                "tools": role.tools,
                "requestedTools": role.requested_tools,
                "skills": role.skills.iter().map(|s| json!({
                    "id": s.extension_id, "name": s.name, "status": s.status, "digest": s.digest
                })).collect::<Vec<_>>(),
                "prompt": role.prompt,
                "isMain": role.is_main || id == "main",
                "modelProfile": role.model.as_ref().map(|m| m.model_profile_id()),
                "model": role.model,
            }));
        }
        out.sort_by(|a, b| {
            (!a["isMain"].as_bool().unwrap_or(false))
                .cmp(&(!b["isMain"].as_bool().unwrap_or(false)))
                .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
        });
        Ok(out)
    }

    pub fn update_agent(
        &self,
        actor_id: &str,
        id: &str,
        input: &Value,
        create: bool,
    ) -> ApiResult<Value> {
        if id.trim().is_empty() {
            return Err(ApiError::bad_request("agent id is required"));
        }
        if id == BUILDER_SCENARIO_ID || id.starts_with("af-") {
            return Err(ApiError::forbidden("AF 内置场景维护身份不可编辑"));
        }
        let draft = self.create_draft(actor_id, true)?;
        let draft_id = draft["id"].as_str().unwrap_or("").to_string();
        let seq = draft["seq"].as_i64().unwrap_or(0);
        let mut editable = self.editable_from_draft(&draft_id)?;
        if create && editable.roles.contains_key(id) {
            return Err(ApiError::conflict("STATE_CONFLICT", "agent already exists"));
        }
        if !create && !editable.roles.contains_key(id) {
            return Err(ApiError::not_found("agent not found"));
        }
        let existing = editable.roles.get(id).cloned();
        let main = id == "main" || existing.as_ref().map(|r| r.is_main).unwrap_or(false);
        let mut role = existing.unwrap_or_else(|| RoleDef {
            name: id.to_string(),
            description: String::new(),
            when_to_use: String::new(),
            enabled: true,
            prompt: String::new(),
            skills: Vec::new(),
            tools: default_specialist_tools(),
            model_profile: None,
            is_main: false,
        });
        if let Some(name) = input["name"].as_str() {
            role.name = name.to_string();
        }
        if let Some(desc) = input["description"].as_str() {
            role.description = desc.to_string();
        }
        if let Some(when) = input["whenToUse"].as_str() {
            role.when_to_use = when.to_string();
        }
        if let Some(prompt) = input["prompt"].as_str() {
            role.prompt = prompt.to_string();
        }
        if let Some(tools) = input["tools"].as_array() {
            role.tools = tools
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect();
        }
        if let Some(skills) = input["skills"].as_array() {
            let mut bindings = Vec::new();
            for skill in skills {
                let ext_id = skill
                    .as_str()
                    .map(ToString::to_string)
                    .or_else(|| skill["id"].as_str().map(ToString::to_string))
                    .unwrap_or_default();
                if ext_id.is_empty() {
                    continue;
                }
                bindings.push(self.skill_binding(&ext_id)?);
            }
            role.skills = bindings;
        }
        match input.get("modelProfile") {
            Some(Value::Null) => role.model_profile = None,
            Some(Value::String(profile)) if profile.is_empty() => role.model_profile = None,
            Some(Value::String(profile)) => role.model_profile = Some(profile.clone()),
            _ => {}
        }
        if let Some(enabled) = input["enabled"].as_bool() {
            role.enabled = enabled;
        }
        if main {
            role.enabled = true;
            role.is_main = true;
        }
        editable.roles.insert(id.to_string(), role);
        editable.mark_source(&format!("/roles/{}", id), "manual", Some(actor_id), true);
        self.save_draft(&draft_id, &editable, seq, "READY_TO_APPLY")?;
        self.preview(&draft_id)?;
        // Explicit form save is itself an authorized apply for the edited
        // draft; bind the authorization to that exact preview.
        let preview = self.preview(&draft_id)?;
        let preview_digest = preview["previewDigest"].as_str().unwrap_or("").to_string();
        let seq_now = preview["draftSeq"].as_i64().unwrap_or(0);
        self.authorize_apply(
            &draft_id,
            seq_now,
            &preview_digest,
            actor_id,
            "form",
            Some(id),
        )?;
        self.apply(ApplyCommand {
            draft_id,
            expected_seq: seq_now,
            preview_digest: Some(preview_digest),
            actor_id: actor_id.to_string(),
            source: "form".into(),
            source_ref: Some(id.to_string()),
            idempotency_key: None,
        })
    }

    pub fn delete_agent(&self, actor_id: &str, id: &str) -> ApiResult<Value> {
        if id == "main" {
            return Err(ApiError::conflict(
                "STATE_CONFLICT",
                "the main agent cannot be deleted",
            ));
        }
        let draft = self.create_draft(actor_id, true)?;
        let draft_id = draft["id"].as_str().unwrap_or("").to_string();
        let seq = draft["seq"].as_i64().unwrap_or(0);
        let mut editable = self.editable_from_draft(&draft_id)?;
        if let Some(role) = editable.roles.get_mut(id) {
            role.enabled = false;
            editable.mark_source(&format!("/roles/{}", id), "manual", Some(actor_id), true);
        } else {
            return Err(ApiError::not_found("agent not found"));
        }
        self.save_draft(&draft_id, &editable, seq, "READY_TO_APPLY")?;
        let preview = self.preview(&draft_id)?;
        let preview_digest = preview["previewDigest"].as_str().unwrap_or("").to_string();
        let seq_now = preview["draftSeq"].as_i64().unwrap_or(0);
        self.authorize_apply(
            &draft_id,
            seq_now,
            &preview_digest,
            actor_id,
            "form",
            Some(id),
        )?;
        self.apply(ApplyCommand {
            draft_id,
            expected_seq: seq_now,
            preview_digest: Some(preview_digest),
            actor_id: actor_id.to_string(),
            source: "form".into(),
            source_ref: Some(id.to_string()),
            idempotency_key: None,
        })
    }

    /* ---------------------------------------------------------------- *
     * sources
     * ---------------------------------------------------------------- */

    pub fn source_list(&self) -> ApiResult<Vec<Value>> {
        let rows = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT s.id, s.name, s.kind, s.current_version_id, s.excluded, s.created_at,
                        v.extraction_state, v.extraction_error, v.extracted_chars, v.size, v.mime, v.blob_digest
                   FROM scenario_sources s
                   LEFT JOIN scenario_source_versions v ON v.id = s.current_version_id
                  ORDER BY s.created_at DESC",
                [],
            )
        })?;
        Ok(rows
            .into_iter()
            .map(|r| {
                json!({
                    "id": r["id"],
                    "name": r["name"],
                    "kind": r["kind"],
                    "versionId": r["current_version_id"],
                    "excluded": r["excluded"].as_i64().unwrap_or(0) != 0,
                    "state": r["extraction_state"].as_str().unwrap_or("UPLOADED"),
                    "error": r["extraction_error"],
                    "chars": r["extracted_chars"].as_i64().unwrap_or(0),
                    "size": r["size"].as_i64().unwrap_or(0),
                    "mime": r["mime"],
                    "digest": r["blob_digest"],
                    "createdAt": r["created_at"],
                })
            })
            .collect())
    }

    pub fn source_text(&self, source_id: &str) -> ApiResult<Option<(String, Value)>> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT s.name, v.extraction_state, v.extracted_digest, v.extraction_error
                   FROM scenario_sources s JOIN scenario_source_versions v ON v.id=s.current_version_id
                  WHERE s.id=? AND s.excluded=0",
                params![source_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        let Some(digest) = row["extracted_digest"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let bytes = self.blobs.read(digest).map_err(ApiError::from)?;
        Ok(Some((String::from_utf8_lossy(&bytes).to_string(), row)))
    }

    /* ---------------------------------------------------------------- *
     * extensions / skills
     * ---------------------------------------------------------------- */

    pub fn extension_list(&self) -> ApiResult<Vec<Value>> {
        let rows = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT id,kind,name,description,extension_version_id,status,digest,manifest,updated_at FROM scenario_extensions ORDER BY updated_at DESC",
                [],
            )
        })?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let manifest = r["manifest"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or_else(|| json!({}));
                json!({
                    "id": r["id"],
                    "kind": r["kind"],
                    "name": r["name"],
                    "description": r["description"],
                    "versionId": r["extension_version_id"],
                    "status": r["status"],
                    "digest": r["digest"],
                    "manifest": manifest,
                    "updatedAt": r["updated_at"],
                })
            })
            .collect())
    }

    fn skill_binding(&self, extension_id: &str) -> ApiResult<SkillBinding> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT e.id, e.name, e.status, e.digest FROM scenario_extensions e WHERE e.id=? AND e.kind='skill'",
                params![extension_id],
            )
        })?;
        let row =
            row.ok_or_else(|| ApiError::bad_request(format!("skill {} 未安装", extension_id)))?;
        Ok(SkillBinding {
            extension_id: extension_id.to_string(),
            digest: row["digest"].as_str().unwrap_or("").to_string(),
            name: row["name"].as_str().unwrap_or(extension_id).to_string(),
            status: row["status"].as_str().unwrap_or("INSTALLED").to_string(),
        })
    }

    pub fn install_skill_text(
        &self,
        extension_id: &str,
        name: &str,
        text: &str,
        actor_id: &str,
    ) -> ApiResult<SkillBinding> {
        if text.trim().is_empty() {
            return Err(ApiError::bad_request("SKILL.md 内容为空"));
        }
        let digest = digest_text(text);
        let description = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .unwrap_or("")
            .to_string();
        let title = text
            .lines()
            .find(|l| l.trim_start().starts_with('#'))
            .map(|l| l.trim_start_matches('#').trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.to_string());
        let _publication = self.blobs.publication();
        let (blob_digest, size) = self.blobs.put_text(text).map_err(ApiError::from)?;
        let version_id = format!("extv_{}", &digest[..12]);
        let now = now_iso();
        let manifest = json!({
            "schemaVersion": 1,
            "kind": "skill",
            "id": extension_id,
            "name": title,
            "description": description,
        });
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT OR IGNORE INTO extension_versions
                  (id,extension_id,digest,kind,name,blob_digest,size,manifest,status,validation,created_at)
                 VALUES (?,?,?, 'skill', ?,?,?,?, 'INSTALLED', '{}', ?)",
                params![
                    version_id,
                    extension_id,
                    digest,
                    title,
                    blob_digest,
                    size as i64,
                    serde_json::to_string(&manifest)?,
                    now
                ],
            )?;
            tx.tx.execute(
                "INSERT INTO scenario_extensions
                  (id,kind,name,description,extension_version_id,status,digest,manifest,created_at,updated_at)
                 VALUES (?, 'skill', ?,?,?, 'INSTALLED', ?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET
                   name=excluded.name, description=excluded.description,
                   extension_version_id=excluded.extension_version_id, status=excluded.status,
                   digest=excluded.digest, manifest=excluded.manifest, updated_at=excluded.updated_at",
                params![
                    extension_id,
                    title,
                    description,
                    version_id,
                    digest,
                    serde_json::to_string(&manifest)?,
                    now,
                    now
                ],
            )?;
            Ok(())
        })?;
        let _ = actor_id;
        Ok(SkillBinding {
            extension_id: extension_id.to_string(),
            digest,
            name: title,
            status: "INSTALLED".into(),
        })
    }

    pub fn skill_content(&self, extension_id: &str) -> ApiResult<Option<(String, String, String)>> {
        Ok(self
            .load_skill(extension_id, "")?
            .map(|(content, _description, status, _resources)| {
                let name = self
                    .db
                    .read(|c| {
                        get_json(
                            c,
                            "SELECT name FROM scenario_extensions WHERE id=?",
                            params![extension_id],
                        )
                    })
                    .ok()
                    .flatten()
                    .and_then(|row| row["name"].as_str().map(ToString::to_string))
                    .unwrap_or_else(|| extension_id.to_string());
                (content, name, status)
            }))
    }

    fn load_skill(
        &self,
        extension_id: &str,
        wanted_digest: &str,
    ) -> ApiResult<Option<(String, String, String, Vec<String>)>> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT v.blob_digest, v.name, v.manifest, e.status
                   FROM scenario_extensions e
                   JOIN extension_versions v ON v.id=e.extension_version_id
                  WHERE e.id=?",
                params![extension_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        if !wanted_digest.is_empty() && row["blob_digest"].as_str() != Some(wanted_digest) {
            // Keep the content actually referenced by the binding if available.
            let pinned = self.db.read(|c| {
                get_json(
                    c,
                    "SELECT blob_digest, name, manifest FROM extension_versions WHERE extension_id=? AND digest=?",
                    params![extension_id, wanted_digest],
                )
            })?;
            if let Some(pinned) = pinned {
                let bytes = self
                    .blobs
                    .read(pinned["blob_digest"].as_str().unwrap_or(""))
                    .map_err(ApiError::from)?;
                return Ok(Some((
                    String::from_utf8_lossy(&bytes).to_string(),
                    pinned["manifest"]
                        .as_str()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|m| m["description"].as_str().map(ToString::to_string))
                        .unwrap_or_default(),
                    "INSTALLED".into(),
                    Vec::new(),
                )));
            }
        }
        let bytes = self
            .blobs
            .read(row["blob_digest"].as_str().unwrap_or(""))
            .map_err(ApiError::from)?;
        let manifest: Value = row["manifest"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        Ok(Some((
            String::from_utf8_lossy(&bytes).to_string(),
            manifest["description"].as_str().unwrap_or("").to_string(),
            row["status"].as_str().unwrap_or("INSTALLED").to_string(),
            manifest["resources"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        )))
    }

    /* ---------------------------------------------------------------- *
     * readiness / snapshot materialization
     * ---------------------------------------------------------------- */

    pub fn readiness(&self) -> ApiResult<WorkspaceReadiness> {
        let current = self.current_effective()?;
        let validation = self.current_editable()?.map(|(_, editable)| self.validate(&editable));
        let scenario_valid = validation.as_ref().is_some_and(|v| v["ok"] == true);
        let model = self.model_state();
        let mut reasons = Vec::new();
        let can_call_model = model["canCallModel"].as_bool().unwrap_or(false);
        let model_usable = matches!(
            model["state"].as_str(),
            Some("VERIFIED") | Some("DEPLOYMENT")
        );
        let state = if !model_usable {
            "MODEL_REQUIRED"
        } else if current.is_none() || !scenario_valid {
            "BUILDING"
        } else {
            "READY"
        };
        if current.is_none() {
            reasons.push("尚未建立可生效的业务场景配置".into());
        } else if !scenario_valid {
            reasons.push(format!("业务场景仍有 {} 项校验问题，请在设置中修订知识与规则后重新校验",
                validation.as_ref().and_then(|v| v["errorCount"].as_u64()).unwrap_or(0)));
        }
        if !can_call_model {
            reasons.push(
                model["message"]
                    .as_str()
                    .unwrap_or("尚未配置可调用的模型")
                    .to_string(),
            );
        }
        if let Some(current) = &current {
            if !current.gaps.is_empty() {
                reasons.push(format!(
                    "仍有 {} 项待补充信息（不阻止执行，但会在任务中提示）",
                    current.gaps.len()
                ));
            }
        }
        if current.is_some() && can_call_model && !model_usable {
            reasons.push("模型服务已登记但尚未完成真实调用验证".into());
        }
        Ok(WorkspaceReadiness {
            state: state.into(),
            model,
            reasons,
            can_create_business_task: current.is_some() && scenario_valid && model_usable,
        })
    }

    pub fn materialize_task_snapshot(
        &self,
        effective: &EffectiveScenario,
        task_dir: &Path,
    ) -> ApiResult<(String, String)> {
        let snapshot_id = snapshot_id_for(&effective.digest);
        let rel = format!("snapshots/{}", snapshot_id);
        let dest = task_dir.join(&rel);
        if !dest.exists() {
            let staging = task_dir.join(format!("snapshots/.staging-{}", snapshot_id));
            if staging.exists() {
                std::fs::remove_dir_all(&staging).ok();
            }
            std::fs::create_dir_all(staging.join("prompts")).map_err(ApiError::from)?;
            std::fs::create_dir_all(staging.join("knowledge")).map_err(ApiError::from)?;
            std::fs::create_dir_all(staging.join("templates")).map_err(ApiError::from)?;
            std::fs::create_dir_all(staging.join("skills")).map_err(ApiError::from)?;
            for (id, role) in &effective.roles {
                std::fs::write(
                    staging.join("prompts").join(format!("{}.md", id)),
                    &role.prompt,
                )
                .map_err(ApiError::from)?;
                for skill in &role.skills {
                    if skill.content.trim().is_empty() {
                        continue;
                    }
                    let dir = staging.join("skills").join(&skill.extension_id);
                    std::fs::create_dir_all(&dir).map_err(ApiError::from)?;
                    std::fs::write(dir.join("SKILL.md"), &skill.content).map_err(ApiError::from)?;
                }
            }
            for (index, knowledge) in effective.knowledge.iter().enumerate() {
                std::fs::write(
                    staging.join("knowledge").join(format!("{:02}.md", index)),
                    format!("# {}\n\n{}", knowledge.title, knowledge.text),
                )
                .map_err(ApiError::from)?;
            }
            let template = if effective.delivery.template.trim().is_empty() {
                render_template_from_sections(&effective.delivery)
            } else {
                effective.delivery.template.clone()
            };
            std::fs::write(staging.join("templates").join("report.md"), template)
                .map_err(ApiError::from)?;
            let manifest = effective.snapshot_manifest();
            std::fs::write(
                staging.join("manifest.json"),
                serde_json::to_vec_pretty(&manifest).map_err(ApiError::from)?,
            )
            .map_err(ApiError::from)?;
            std::fs::rename(&staging, &dest).map_err(ApiError::from)?;
        }
        Ok((snapshot_id, rel))
    }

    /// Rebuild the runtime view of a task's frozen definition. Simulation and
    /// report code use this instead of the current workspace config.
    pub fn runtime_scenario(&self, task_id: &str) -> ApiResult<Option<Scenario>> {
        let Some(task) = self.db.get_task(task_id)? else {
            return Ok(None);
        };
        if task["kind"].as_str() == Some(BUILDER_TASK_KIND) {
            return Ok(None);
        }
        let snapshot_id = task["scenario_snapshot_id"].as_str().unwrap_or("");
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT manifest, root_rel_dir, scenario_id, digest FROM scenario_snapshots WHERE id=?",
                params![snapshot_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        let manifest: Value =
            serde_json::from_str(row["manifest"].as_str().unwrap_or("{}")).unwrap_or_default();
        let root = self
            .config
            .data_dir
            .join("tasks")
            .join(task_id)
            .join(row["root_rel_dir"].as_str().unwrap_or(""));
        let effective = self.for_task(task_id)?;
        let mut roles: HashMap<String, crate::scenario::RoleDecl> = HashMap::new();
        let mut checkpoints: Vec<crate::scenario::CheckpointDecl> = Vec::new();
        let mut template_text = String::new();
        let mut report_template = "templates/report.md".to_string();
        if let Some(effective) = &effective {
            for (id, role) in &effective.roles {
                roles.insert(
                    id.clone(),
                    crate::scenario::RoleDecl {
                        prompt: format!("prompts/{}.md", id),
                        name: Some(role.name.clone()),
                        description: Some(role.description.clone()),
                        when_to_use: Some(role.when_to_use.clone()),
                        model_profile: role.model.as_ref().map(|m| m.profile_id.clone()),
                        skills: role.skills.iter().map(|s| s.extension_id.clone()).collect(),
                        tools: role.tools.clone(),
                        allowed_material_scopes: Vec::new(),
                    },
                );
            }
            checkpoints = effective
                .checkpoints
                .iter()
                .map(|c| crate::scenario::CheckpointDecl {
                    id: c.id.clone(),
                    title: c.title.clone(),
                    question: c.question.clone(),
                    options: c.options.clone(),
                    fact_key: if c.fact_key.is_empty() {
                        c.id.clone()
                    } else {
                        c.fact_key.clone()
                    },
                    required: c.required,
                })
                .collect();
            template_text = effective.delivery.template.clone();
        } else if let Some(role_map) = manifest.get("roles").and_then(Value::as_object) {
            for (id, role) in role_map {
                roles.insert(
                    id.clone(),
                    crate::scenario::RoleDecl {
                        prompt: role["prompt"].as_str().unwrap_or("").to_string(),
                        name: role["name"].as_str().map(ToString::to_string),
                        description: role["description"].as_str().map(ToString::to_string),
                        when_to_use: role["whenToUse"].as_str().map(ToString::to_string),
                        model_profile: role["modelProfile"].as_str().map(ToString::to_string),
                        skills: role["skills"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(ToString::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        tools: role["tools"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(ToString::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        allowed_material_scopes: Vec::new(),
                    },
                );
            }
            checkpoints = manifest
                .get("checkpoints")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
        }
        if template_text.trim().is_empty() {
            template_text =
                std::fs::read_to_string(root.join(&report_template)).unwrap_or_default();
        }
        if template_text.trim().is_empty() {
            template_text =
                "# 交付文档\n\n## 结论摘要 {#summary}\n\n## 待核实事项 {#missing}\n".into();
            report_template = "templates/report.md".into();
        }
        let snapshot_digest = row["digest"].as_str().unwrap_or("").to_string();
        let short_digest: String = snapshot_digest.chars().take(8).collect();
        Ok(Some(Scenario {
            id: row["scenario_id"].as_str().unwrap_or("").to_string(),
            version: format!("rev-{}", short_digest),
            digest: snapshot_digest,
            snapshot_id: snapshot_id.to_string(),
            root,
            manifest,
            roles,
            approval_required: self.config.policies.approval_required.clone(),
            checkpoints,
            report_template,
            template_text,
            limits: crate::scenario::ScenarioLimits {
                max_parallel_children: self.config.policies.limits.max_parallel_children,
            },
            domain_packages: Vec::new(),
        }))
    }

    pub fn install_plugin_manifest(&self, manifest: &Value, actor_id: &str) -> ApiResult<Value> {
        let schema_version = manifest["schemaVersion"].as_u64().unwrap_or(0);
        let id = manifest["id"].as_str().unwrap_or("");
        let name = manifest["name"].as_str().unwrap_or(id);
        let description = manifest["description"].as_str().unwrap_or("");
        let operations = manifest["operations"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if schema_version != 1 {
            return Err(ApiError::bad_request("插件 manifest 需要 schemaVersion=1"));
        }
        if id.trim().is_empty() || operations.is_empty() {
            return Err(ApiError::bad_request("插件 manifest 缺少 id 或 operations"));
        }
        let runner = manifest["runner"].as_str().unwrap_or("http-connector");
        if runner != "http-connector" {
            return Err(ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "EXTENSION_NOT_READY",
                "当前部署只支持声明式 http-connector 插件；代码插件执行器尚未提供",
            ));
        }
        let needs_connection = operations.iter().any(|op| {
            op["connectionType"]
                .as_str()
                .map(|s| !s.is_empty())
                .unwrap_or(false)
        });
        let status = if needs_connection {
            "NEEDS_CONNECTION"
        } else {
            "INSTALLED"
        };
        let text = serde_json::to_string_pretty(manifest)?;
        let digest = digest_text(&text);
        let _publication = self.blobs.publication();
        let (blob_digest, size) = self.blobs.put_text(&text).map_err(ApiError::from)?;
        let version_id = format!("extv_{}", &digest[..12]);
        let now = now_iso();
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT OR IGNORE INTO extension_versions
                  (id,extension_id,digest,kind,name,blob_digest,size,manifest,status,validation,created_at)
                 VALUES (?,?,?, 'plugin', ?,?,?,?,?, '{}', ?)",
                params![
                    version_id,
                    id,
                    digest,
                    name,
                    blob_digest,
                    size as i64,
                    text,
                    status,
                    now
                ],
            )?;
            tx.tx.execute(
                "INSERT INTO scenario_extensions
                  (id,kind,name,description,extension_version_id,status,digest,manifest,created_at,updated_at)
                 VALUES (?, 'plugin', ?,?,?,?,?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET
                   name=excluded.name, description=excluded.description,
                   extension_version_id=excluded.extension_version_id, status=excluded.status,
                   digest=excluded.digest, manifest=excluded.manifest, updated_at=excluded.updated_at",
                params![
                    id,
                    name,
                    description,
                    version_id,
                    status,
                    digest,
                    text,
                    now,
                    now
                ],
            )?;
            Ok(())
        })?;
        let _ = actor_id;
        Ok(json!({
            "extensionId": id,
            "name": name,
            "kind": "plugin",
            "status": status,
            "digest": digest,
            "operations": operations.iter().map(|op| json!({
                "id": op["id"],
                "effect": op["effect"],
                "connectionType": op["connectionType"],
                "description": op["description"],
            })).collect::<Vec<_>>(),
        }))
    }

    pub fn connection_list(&self) -> ApiResult<Vec<Value>> {
        let rows = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT id,name,plugin_id,connection_type,config,config_digest,verify_state,verify_error,verified_at,revoked_at,created_at,updated_at
                   FROM scenario_connections ORDER BY created_at DESC",
                [],
            )
        })?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let config: Value = r["config"]
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| json!({}));
                json!({
                    "id": r["id"],
                    "name": r["name"],
                    "pluginId": r["plugin_id"],
                    "connectionType": r["connection_type"],
                    "config": config,
                    "configDigest": r["config_digest"],
                    "verifyState": r["verify_state"],
                    "verifyError": r["verify_error"],
                    "verifiedAt": r["verified_at"],
                    "revokedAt": r["revoked_at"],
                    "createdAt": r["created_at"],
                    "updatedAt": r["updated_at"],
                })
            })
            .collect())
    }

    fn secrets_dir(&self) -> PathBuf {
        self.config.data_dir.join("secrets").join("connections")
    }

    pub fn create_connection(
        &self,
        actor_id: &str,
        name: &str,
        plugin_id: &str,
        connection_type: &str,
        base_url: &str,
        headers: &Value,
        credential: Option<&str>,
    ) -> ApiResult<Value> {
        if name.trim().is_empty() || connection_type.trim().is_empty() {
            return Err(ApiError::bad_request("连接名称和类型不能为空"));
        }
        let parsed = reqwest::Url::parse(base_url)
            .map_err(|_| ApiError::bad_request("连接地址不是合法 URL"))?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(ApiError::bad_request("连接地址只支持 http/https"));
        }
        let id = new_id("conn");
        let config = json!({
            "baseUrl": base_url,
            "headers": headers,
        });
        let config_digest = digest_text(&config.to_string());
        let credential_ref = if credential.map(|c| !c.trim().is_empty()).unwrap_or(false) {
            let dir = self.secrets_dir();
            std::fs::create_dir_all(&dir).map_err(ApiError::from)?;
            let path = dir.join(format!("{}.json", id));
            let payload = json!({ "credential": credential, "createdBy": actor_id });
            std::fs::write(&path, serde_json::to_vec(&payload)?).map_err(ApiError::from)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            Some(format!("secrets/connections/{}.json", id))
        } else {
            None
        };
        let now = now_iso();
        let audit_task = self
            .workspace()?
            .and_then(|w| w.builder_task_id)
            .unwrap_or_default();
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO scenario_connections
                  (id,name,plugin_id,connection_type,config,credential_ref,config_digest,verify_state,verify_error,verified_at,revoked_at,created_at,updated_at)
                 VALUES (?,?,?,?,?,?,?, 'UNVERIFIED',NULL,NULL,NULL,?,?)",
                params![
                    id,
                    name,
                    plugin_id,
                    connection_type,
                    config.to_string(),
                    credential_ref,
                    config_digest,
                    now,
                    now
                ],
            )?;
            let _ = tx.audit(
                &audit_task,
                None,
                crate::models::Actor::user(actor_id),
                "connection.created",
                json!({ "connectionId": id, "type": connection_type, "pluginId": plugin_id }),
            );
            Ok(())
        })?;
        Ok(json!({
            "id": id,
            "name": name,
            "pluginId": plugin_id,
            "connectionType": connection_type,
            "verifyState": "UNVERIFIED",
            "config": config,
            "hasCredential": credential_ref.is_some(),
        }))
    }

    fn connection_secret(&self, connection_id: &str) -> Option<String> {
        let path = self.secrets_dir().join(format!("{}.json", connection_id));
        let text = std::fs::read_to_string(path).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        value["credential"].as_str().map(ToString::to_string)
    }

    pub fn verify_connection(&self, connection_id: &str) -> ApiResult<Value> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT id,config,credential_ref,revoked_at FROM scenario_connections WHERE id=?",
                params![connection_id],
            )
        })?;
        let Some(row) = row else {
            return Err(ApiError::not_found("connection not found"));
        };
        if row["revoked_at"].as_str().is_some() {
            return Err(ApiError::conflict("CONNECTION_REVOKED", "连接已撤销"));
        }
        let config: Value = row["config"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let base_url = config["baseUrl"].as_str().unwrap_or("").to_string();
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let mut request = client.get(&base_url);
        if let Some(headers) = config["headers"].as_object() {
            for (key, value) in headers {
                if let Some(value) = value.as_str() {
                    request = request.header(key, value);
                }
            }
        }
        if let Some(secret) = self.connection_secret(connection_id) {
            request = request.header("authorization", format!("Bearer {}", secret));
        }
        let outcome = request.send();
        let now = now_iso();
        let audit_task = self
            .workspace()?
            .and_then(|w| w.builder_task_id)
            .unwrap_or_default();
        let (state, error, verified_at) = match outcome {
            Ok(response) if response.status().is_success() => ("VERIFIED", None, Some(now.clone())),
            Ok(response) => (
                "FAILED",
                Some(format!("连接验证返回 HTTP {}", response.status().as_u16())),
                None,
            ),
            Err(err) => ("FAILED", Some(format!("连接失败：{}", err)), None),
        };
        self.db.write(|tx| {
            tx.tx.execute(
                "UPDATE scenario_connections SET verify_state=?, verify_error=?, verified_at=?, updated_at=? WHERE id=?",
                params![state, error, verified_at, now, connection_id],
            )?;
            let _ = tx.audit(
                &audit_task,
                None,
                crate::models::Actor::af(),
                "connection.verified",
                json!({ "connectionId": connection_id, "state": state, "error": error }),
            );
            Ok(())
        })?;
        Ok(json!({
            "connectionId": connection_id,
            "state": state,
            "error": error,
            "verifiedAt": verified_at,
        }))
    }

    pub fn revoke_connection(&self, connection_id: &str, actor_id: &str) -> ApiResult<Value> {
        let now = now_iso();
        let audit_task = self
            .workspace()?
            .and_then(|w| w.builder_task_id)
            .unwrap_or_default();
        let changed = self.db.write(|tx| {
            let changed = tx.tx.execute(
                "UPDATE scenario_connections SET verify_state='REVOKED', revoked_at=?, updated_at=? WHERE id=? AND revoked_at IS NULL",
                params![now, now, connection_id],
            )?;
            tx.tx.execute(
                "UPDATE connection_grants SET revoked_at=? WHERE connection_id=? AND revoked_at IS NULL",
                params![now, connection_id],
            )?;
            if changed > 0 {
                let _ = tx.audit(
                    &audit_task,
                    None,
                    crate::models::Actor::user(actor_id),
                    "connection.revoked",
                    json!({ "connectionId": connection_id }),
                );
            }
            Ok(changed)
        })?;
        if changed == 0 {
            return Err(ApiError::not_found(
                "connection not found or already revoked",
            ));
        }
        Ok(json!({ "connectionId": connection_id, "state": "REVOKED" }))
    }

    /// Export the currently applied configuration as a readable JSON package
    /// (never includes credentials).
    pub fn export_current(&self) -> ApiResult<Value> {
        let Some((revision_id, editable)) = self.current_editable()? else {
            return Ok(json!({ "scenario": Value::Null }));
        };
        Ok(json!({
            "revisionId": revision_id,
            "schemaVersion": editable.schema_version,
            "exportedAt": now_iso(),
            "scenario": editable,
        }))
    }
}

impl ResolvedModel {
    fn model_profile_id(&self) -> String {
        self.profile_id.clone()
    }
}

fn effective_role_from_def(id: &str, role: &RoleDef) -> EffectiveRole {
    EffectiveRole {
        id: id.to_string(),
        name: role.name.clone(),
        description: role.description.clone(),
        when_to_use: role.when_to_use.clone(),
        enabled: role.enabled,
        is_main: id == "main" || role.is_main,
        prompt: role.prompt.clone(),
        prompt_digest: digest_text(&role.prompt),
        skills: Vec::new(),
        requested_tools: role.tools.clone(),
        tools: role.tools.clone(),
        model: None,
    }
}

fn legacy_effective_from_manifest(
    scenario_id: &str,
    digest: &str,
    manifest: &Value,
) -> EffectiveScenario {
    let mut effective = EffectiveScenario {
        build_report: None,
        schema_version: 1,
        scenario_id: scenario_id.to_string(),
        revision_id: format!("legacy_{}", &digest[..digest.len().min(12)]),
        digest: digest.to_string(),
        business: BusinessDef {
            name: manifest
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(scenario_id)
                .to_string(),
            goal: manifest
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("历史任务场景定义")
                .to_string(),
            ..Default::default()
        },
        roles: BTreeMap::new(),
        knowledge: Vec::new(),
        delivery: DeliveryDef::default(),
        checkpoints: manifest
            .get("checkpoints")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        plugins: Vec::new(),
        gaps: vec!["历史任务快照，无完整有效定义".into()],
        role_catalog: String::new(),
        warnings: vec!["历史任务使用旧快照定义重建，仅用于恢复与回溯".into()],
        created_at: now_iso(),
        rules: Vec::new(),
        domain_packages: Vec::new(),
        rag_corpus_id: manifest
            .get("ragCorpusId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        authority: Default::default(),
        conventions: Default::default(),
    };
    if let Some(roles) = manifest.get("roles").and_then(Value::as_object) {
        for (id, role) in roles {
            let empty_tools: Vec<String> = Vec::new();
            effective.roles.insert(
                id.clone(),
                EffectiveRole {
                    id: id.clone(),
                    name: role["name"].as_str().unwrap_or(id).to_string(),
                    description: role["description"].as_str().unwrap_or("").to_string(),
                    when_to_use: role["whenToUse"].as_str().unwrap_or("").to_string(),
                    enabled: role["enabled"].as_bool().unwrap_or(true),
                    is_main: id == "main" || role["isMain"].as_bool().unwrap_or(false),
                    prompt: String::new(),
                    prompt_digest: String::new(),
                    skills: Vec::new(),
                    requested_tools: role["tools"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>(),
                    tools: role["tools"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or(empty_tools),
                    model: None,
                },
            );
        }
    }
    effective.role_catalog = effective.role_catalog_text();
    effective
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect::<String>() + "…"
    }
}

pub fn snapshot_id_for(digest: &str) -> String {
    format!("scn_{}", &digest[..digest.len().min(16)])
}

pub fn sanitize_id(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '-' || ch == '_' {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "local".into()
    } else {
        trimmed
    }
}

fn valid_role_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn write_if_changed(path: &Path, content: &str) -> ApiResult<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    std::fs::write(path, content).map_err(ApiError::from)
}

pub fn builder_tool_names() -> Vec<String> {
    [
        "af.ask_user",
        "af.progress",
        "af.scenario_read",
        "af.scenario_source_list",
        "af.scenario_source_read",
        "af.scenario_propose",
        "af.scenario_validate",
        "af.scenario_diff",
        "af.scenario_apply",
        "af.extension_inspect",
        "af.extension_bind",
        "af.skill_read",
        "af.material_list",
        "af.material_read",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

const BUILDER_PROMPT: &str = r#"你是 AF 内置的场景理解与维护能力。对用户统一表现为 AF 本身，不要介绍自己是某个独立 Agent，也不要让用户选择或切换场景。

工作方式：
- 从用户当前描述出发，每轮只追问少量关键信息：业务目标 → 输入输出 → 工作步骤与角色 → 必须遵守的规则与人工确认 → 交付样式。已知信息不重复询问。
- 不要求用户上传文件。材料只是可选补充。
- 区分“用户描述、资料中明确、用户已确认、AI 建议、仍待确认”，不要把建议写成行业事实，也不要编造资料出处。
- 用 af.scenario_read 读取当前配置与草稿；用 af.scenario_propose 提交带 baseRevision/draftSeq/来源的结构化 patch；用 af.scenario_validate 检查；用 af.scenario_diff 展示差异。
- 构建中每个待裁定问题都要说明涉及的条目或字段、当前值或原文、缺失或冲突的具体条件、来源位置，以及用户需决定什么。多项缺口逐项列出；构建问题的 findings 分别记录 subject、observation、question、source。没有原文时说明需要哪份资料，不编造数值或出处。先展示问题，再让用户选择口径或填写正确内容，不要求另写修订说明。引导到设置 → 领域资产 → 构建与校验，采用并校验后才能保存新版本。
- 修订只进入草稿；再次校验通过后才能保存正式版本。既有任务使用的运行快照不可编辑，问题出处、修改内容、确认人及依据必须随新版本保留。
- 预览（af.scenario_read 或回复中的说明）不等于生效。只有服务端校验通过、且存在用户对当前预览的明确授权时，才可以调用 af.scenario_apply；绝不能凭自己声称用户已同意。
- 用户要求修改某段 Prompt、职责或新增角色时，按明确范围修改，不要整份重写；人工维护字段不能被重新生成静默覆盖。
- 上传资料、安装 Skill、绑定扩展都先形成建议；未安装或缺少连接的扩展不能描述为已可用。
- 用中文、简洁、结构化地回复，并始终说明：当前是草稿还是已生效配置、还缺什么、下一步可以做什么。
"#;

fn flatten_revision_value(value: &Value, path: &str, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if path.is_empty() && matches!(key.as_str(), "schemaVersion" | "fieldSources" | "buildReport") {
                    continue;
                }
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}/{key}")
                };
                flatten_revision_value(value, &child, out);
            }
        }
        Value::Array(items) if items.iter().all(Value::is_object) => {
            for (index, item) in items.iter().enumerate() {
                let stable_id = ["id", "key", "extensionId", "pluginId"]
                    .iter()
                    .find_map(|key| item.get(*key).and_then(Value::as_str));
                let segment = stable_id
                    .map(|id| format!("[{id}]"))
                    .unwrap_or_else(|| format!("[{index}]"));
                let child = if path.is_empty() {
                    segment
                } else {
                    format!("{path}/{segment}")
                };
                flatten_revision_value(item, &child, out);
            }
        }
        _ if !path.is_empty() => {
            out.insert(path.to_string(), value.clone());
        }
        _ => {}
    }
}

fn revision_diff_label(path: &str, current: &Value) -> String {
    let field_labels = [
        ("business", "业务定义"),
        ("name", "名称"),
        ("id", "标识"),
        ("key", "标识"),
        ("goal", "业务目标"),
        ("scope", "业务范围"),
        ("outOfScope", "范围外事项"),
        ("deliverables", "交付物"),
        ("roles", "角色"),
        ("description", "职责说明"),
        ("whenToUse", "调用条件"),
        ("enabled", "启用状态"),
        ("prompt", "Agent 指令"),
        ("tools", "工具权限"),
        ("skills", "Skill"),
        ("modelProfile", "模型"),
        ("knowledge", "知识条目"),
        ("title", "标题"),
        ("text", "内容"),
        ("status", "状态"),
        ("sourceVersionIds", "来源版本"),
        ("delivery", "交付规范"),
        ("instructions", "交付指引"),
        ("summary", "交付摘要"),
        ("sections", "交付章节"),
        ("requirement", "章节要求"),
        ("evidenceRequired", "要求证据引用"),
        ("checkpoints", "确认节点"),
        ("question", "确认问题"),
        ("options", "选项"),
        ("pluginBindings", "插件绑定"),
        ("domainPackages", "领域包"),
        ("domainPackageRefs", "领域包版本"),
        ("rules", "领域规则"),
        ("packageSkills", "领域 Skill"),
        ("authority", "来源分级"),
        ("authorityOverride", "来源分级覆盖"),
        ("domainConfirmations", "领域确认"),
        ("gaps", "已登记缺口"),
        ("sourceIds", "来源资料"),
        ("domainMetrics", "领域指标"),
        ("primaryHosts", "主要来源域名"),
        ("nonEvidenceHosts", "非证据域名"),
        ("materialDefault", "材料默认等级"),
        ("completionTarget", "完成目标"),
        ("autoCompose", "自动合并"),
        ("obligations", "履约要求"),
    ];
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let mut labels = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        if segment.starts_with('[') && segment.ends_with(']') {
            let id = &segment[1..segment.len() - 1];
            if segments.first() == Some(&"roles") {
                let role_name = current["roles"][id]["name"].as_str().unwrap_or(id);
                labels.push(format!("角色「{role_name}」"));
            } else {
                labels.push(id.to_string());
            }
            continue;
        }
        if index == 1 && segments.first() == Some(&"roles") {
            let role_name = current["roles"][*segment]["name"]
                .as_str()
                .unwrap_or(segment);
            labels.push(format!("角色「{role_name}」"));
            continue;
        }
        labels.push(
            field_labels
                .iter()
                .find_map(|(key, label)| (*key == *segment).then_some(*label))
                .unwrap_or(segment)
                .to_string(),
        );
    }
    labels.join(" · ")
}

fn revision_diff_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

pub fn compute_gaps(editable: &EditableScenario, validation: &Value) -> Vec<String> {
    let mut gaps: Vec<String> = Vec::new();
    if editable.business.goal.trim().is_empty() {
        gaps.push("业务目标：希望 AF 最终交付什么？".into());
    }
    if editable.business.deliverables.trim().is_empty() {
        gaps.push("交付形式：需要哪些章节、格式或附件？".into());
    }
    let specialists = editable
        .roles
        .iter()
        .filter(|(id, r)| *id != "main" && r.enabled)
        .count();
    if specialists == 0 {
        gaps.push("分工：是否需要把工作拆给多个专业角色？".into());
    }
    if editable.delivery.sections.is_empty() && editable.delivery.template.trim().is_empty() {
        gaps.push("交付模板：希望按什么结构输出？".into());
    }
    if editable.checkpoints.is_empty() {
        gaps.push("人工确认：哪些结论、金额或对外承诺必须由人确认？".into());
    }
    if editable.knowledge.is_empty() && editable.source_ids.is_empty() {
        gaps.push("业务资料（可选）：有规范、样例或模板可以补充吗？".into());
    }
    if let Some(issues) = validation["issues"].as_array() {
        for issue in issues {
            if issue["severity"].as_str() == Some("error") {
                let message = issue["message"].as_str().unwrap_or("");
                if !gaps.iter().any(|g| g.contains(message)) {
                    gaps.push(format!("待修复：{}", message));
                }
            }
        }
    }
    gaps.dedup();
    gaps
}

fn apply_patch(
    editable: &mut EditableScenario,
    patch: &Value,
    manual: bool,
    origin: &str,
    source_ref: Option<&str>,
    conflicts: &mut Vec<String>,
) -> ApiResult<()> {
    let source = source_ref;
    if let Some(corpus_id) = patch.get("ragCorpusId").and_then(Value::as_str) {
        let pointer = "/ragCorpusId".to_string();
        if !manual && editable.is_manual(&pointer) {
            conflicts.push(pointer);
        } else {
            editable.rag_corpus_id = corpus_id.trim().to_string();
            editable.mark_source(&pointer, origin, source, manual);
        }
    }
    if let Some(business) = patch.get("business").and_then(Value::as_object) {
        for key in ["name", "goal", "scope", "outOfScope", "deliverables"] {
            if let Some(value) = business.get(key).and_then(Value::as_str) {
                let pointer = format!("/business/{}", key);
                if !manual && editable.is_manual(&pointer) {
                    conflicts.push(pointer);
                    continue;
                }
                match key {
                    "name" => editable.business.name = value.to_string(),
                    "goal" => editable.business.goal = value.to_string(),
                    "scope" => editable.business.scope = value.to_string(),
                    "outOfScope" => editable.business.out_of_scope = value.to_string(),
                    "deliverables" => editable.business.deliverables = value.to_string(),
                    _ => {}
                }
                editable.mark_source(&pointer, origin, source, manual);
            }
        }
    }
    if let Some(roles) = patch.get("roles").and_then(Value::as_object) {
        for (id, value) in roles {
            if value
                .get("delete")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                if id == "main" {
                    return Err(ApiError::bad_request("主 Agent 不能删除"));
                }
                if let Some(role) = editable.roles.get_mut(id) {
                    role.enabled = false;
                    editable.mark_source(&format!("/roles/{}", id), origin, source, manual);
                }
                continue;
            }
            let existing = editable.roles.get(id).cloned();
            let mut role = existing.unwrap_or_else(|| RoleDef {
                name: id.clone(),
                description: String::new(),
                when_to_use: String::new(),
                enabled: true,
                prompt: format!(
                    "你是业务团队中的「{}」。按分配范围完成工作，所有结论必须来自材料或可核验来源，\
缺失信息显式标注待确认，不要编造。完成后提交结构化结果与依据。",
                    id
                ),
                skills: Vec::new(),
                tools: if id == "main" {
                    default_main_tools()
                } else {
                    default_specialist_tools()
                },
                model_profile: None,
                is_main: id == "main",
            });
            let mut touched = false;
            for (field, pointer) in [
                ("name", "name"),
                ("description", "description"),
                ("whenToUse", "whenToUse"),
                ("prompt", "prompt"),
            ] {
                if let Some(value) = value.get(field).and_then(Value::as_str) {
                    let full = format!("/roles/{}/{}", id, pointer);
                    if !manual && editable.is_manual(&full) {
                        conflicts.push(full);
                        continue;
                    }
                    match field {
                        "name" => role.name = value.to_string(),
                        "description" => role.description = value.to_string(),
                        "whenToUse" => role.when_to_use = value.to_string(),
                        "prompt" => role.prompt = value.to_string(),
                        _ => {}
                    }
                    editable.mark_source(&full, origin, source, manual);
                    touched = true;
                }
            }
            if let Some(enabled) = value.get("enabled").and_then(Value::as_bool) {
                if id == "main" && !enabled {
                    return Err(ApiError::bad_request("主 Agent 必须保持启用"));
                }
                role.enabled = enabled;
            }
            if let Some(tools) = value.get("tools").and_then(Value::as_array) {
                let full = format!("/roles/{}/tools", id);
                if manual || !editable.is_manual(&full) {
                    role.tools = tools
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect();
                    editable.mark_source(&full, origin, source, manual);
                } else {
                    conflicts.push(full);
                }
            }
            if let Some(profile) = value.get("modelProfile") {
                role.model_profile = profile
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            if let Some(skills) = value.get("skills").and_then(Value::as_array) {
                let mut bindings = Vec::new();
                for item in skills {
                    let ext_id = item
                        .as_str()
                        .map(ToString::to_string)
                        .or_else(|| item["extensionId"].as_str().map(ToString::to_string))
                        .or_else(|| item["id"].as_str().map(ToString::to_string))
                        .unwrap_or_default();
                    if ext_id.is_empty() {
                        continue;
                    }
                    bindings.push(SkillBinding {
                        extension_id: ext_id.clone(),
                        digest: item["digest"].as_str().unwrap_or("").to_string(),
                        name: item["name"].as_str().unwrap_or(&ext_id).to_string(),
                        status: item["status"].as_str().unwrap_or("INSTALLED").to_string(),
                    });
                }
                role.skills = bindings;
            }
            if id == "main" {
                role.is_main = true;
                role.enabled = true;
            }
            editable.roles.insert(id.clone(), role);
            if touched {
                editable.mark_source(&format!("/roles/{}", id), origin, source, manual);
            }
        }
    }
    if let Some(knowledge) = patch.get("knowledge").and_then(Value::as_array) {
        for item in knowledge {
            let id = item["id"]
                .as_str()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("know-{}", &digest_text(&item.to_string())[..8]));
            let entry = KnowledgeDef {
                id: id.clone(),
                title: item["title"].as_str().unwrap_or("业务资料").to_string(),
                text: item["text"].as_str().unwrap_or("").to_string(),
                kind: item["kind"].as_str().unwrap_or("").to_string(),
                roles: item["roles"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                authority: item["authority"].as_str().unwrap_or("").to_string(),
                as_of: item["asOf"].as_str().unwrap_or("").to_string(),
                source_ref: item["sourceRef"].as_str().unwrap_or("").to_string(),
                package_id: item["packageId"].as_str().unwrap_or("").to_string(),
                source_version_ids: item["sourceVersionIds"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                status: item["status"].as_str().unwrap_or("suggested").to_string(),
            };
            if let Some(existing) = editable.knowledge.iter_mut().find(|k| k.id == id) {
                *existing = entry;
            } else {
                editable.knowledge.push(entry);
            }
        }
    }
    if let Some(remove) = patch.get("removeKnowledgeIds").and_then(Value::as_array) {
        let ids: HashSet<String> = remove
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
        editable.knowledge.retain(|k| !ids.contains(&k.id));
    }
    if let Some(delivery) = patch.get("delivery").and_then(Value::as_object) {
        if let Some(summary) = delivery.get("summary").and_then(Value::as_str) {
            editable.delivery.summary = summary.to_string();
        }
        if let Some(template) = delivery.get("template").and_then(Value::as_str) {
            editable.delivery.template = template.to_string();
        }
        if let Some(sections) = delivery.get("sections").and_then(Value::as_array) {
            editable.delivery.sections = sections
                .iter()
                .map(|s| DeliverySectionDef {
                    key: s["key"].as_str().unwrap_or("").to_string(),
                    title: s["title"].as_str().unwrap_or("").to_string(),
                    requirement: s["requirement"].as_str().unwrap_or("").to_string(),
                    bind_findings: s["bindFindings"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    bind_roles: s["bindRoles"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    gap_section: s["gapSection"].as_bool().unwrap_or(false),
                    required: s["required"].as_bool().unwrap_or(false),
                    required_headings: s["requiredHeadings"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    require_table: s["requireTable"].as_bool().unwrap_or(false),
                    require_chart: s["requireChart"].as_bool().unwrap_or(false),
                    required_tables: serde_json::from_value(s["requiredTables"].clone())
                        .unwrap_or_default(),
                })
                .collect();
        }
        if let Some(value) = delivery.get("autoCompose").and_then(Value::as_bool) {
            editable.delivery.auto_compose = value;
        }
        if let Some(value) = delivery.get("completionTarget").and_then(Value::as_str) {
            editable.delivery.completion_target = value.into();
        }
        if let Some(evidence) = delivery.get("evidenceRequired").and_then(Value::as_bool) {
            editable.delivery.evidence_required = evidence;
        }
    }
    if let Some(checkpoints) = patch.get("checkpoints").and_then(Value::as_array) {
        editable.checkpoints = checkpoints
            .iter()
            .map(|c| CheckpointDef {
                id: c["id"]
                    .as_str()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("cp-{}", &digest_text(&c.to_string())[..8])),
                title: c["title"].as_str().unwrap_or("人工确认").to_string(),
                question: c["question"].as_str().unwrap_or("").to_string(),
                options: c["options"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                fact_key: c["factKey"].as_str().unwrap_or("").to_string(),
                required: c["required"].as_bool().unwrap_or(true),
            })
            .collect();
    }
    if let Some(plugins) = patch.get("pluginBindings").and_then(Value::as_array) {
        editable.plugin_bindings = plugins
            .iter()
            .map(|p| PluginBinding {
                plugin_id: p["pluginId"].as_str().unwrap_or("").to_string(),
                operation_id: p["operationId"].as_str().unwrap_or("").to_string(),
                connection_id: p["connectionId"].as_str().map(ToString::to_string),
                status: p["status"].as_str().unwrap_or("UNAVAILABLE").to_string(),
            })
            .collect();
    }
    if let Some(sources) = patch.get("sourceIds").and_then(Value::as_array) {
        editable.source_ids = sources
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }
    if let Some(gaps) = patch.get("gaps").and_then(Value::as_array) {
        editable.gaps = gaps
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }
    Ok(())
}

fn diff_value(pointer: &str, before: &Value, after: &Value, out: &mut Vec<Value>) {
    if before == after {
        return;
    }
    match (before, after) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                diff_value(
                    &format!("{}/{}", pointer, key),
                    a.get(key).unwrap_or(&Value::Null),
                    b.get(key).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(json!({
                    "pointer": pointer,
                    "kind": "changed",
                    "before": format!("{} 项", a.len()),
                    "after": format!("{} 项", b.len()),
                }));
            } else {
                for (index, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    diff_value(&format!("{}/{}", pointer, index), x, y, out);
                }
            }
        }
        _ => {
            out.push(json!({
                "pointer": if pointer.is_empty() { "/" } else { pointer },
                "kind": "changed",
                "before": truncate_value(before),
                "after": truncate_value(after),
            }));
        }
    }
}

fn truncate_value(value: &Value) -> Value {
    match value {
        Value::String(s) if s.chars().count() > 120 => {
            json!(format!("{}…", s.chars().take(120).collect::<String>()))
        }
        other => other.clone(),
    }
}

fn preview_groups(editable: &EditableScenario, effective: &EffectiveScenario) -> Vec<Value> {
    let mut groups = Vec::new();
    groups.push(json!({
        "key": "business",
        "title": "业务目标与边界",
        "items": [
            { "label": "业务名称", "value": editable.business.name, "source": "配置" },
            { "label": "业务目标", "value": editable.business.goal, "source": "配置" },
            { "label": "范围", "value": editable.business.scope, "source": "配置" },
            { "label": "不承诺事项", "value": editable.business.out_of_scope, "source": "配置" },
            { "label": "交付要求", "value": editable.business.deliverables, "source": "配置" },
        ],
    }));
    let roles: Vec<Value> = effective
        .roles
        .iter()
        .map(|(id, role)| {
            json!({
                "id": id,
                "name": role.name,
                "description": role.description,
                "whenToUse": role.when_to_use,
                "enabled": role.enabled,
                "isMain": role.is_main || id == "main",
                "prompt": role.prompt,
                "promptDigest": role.prompt_digest,
                "tools": role.tools,
                "requestedTools": role.requested_tools,
                "skills": role.skills.iter().map(|s| json!({
                    "id": s.extension_id, "name": s.name, "status": s.status,
                    "digest": s.digest, "chars": s.content.chars().count(),
                })).collect::<Vec<_>>(),
                "model": role.model,
            })
        })
        .collect();
    groups.push(json!({ "key": "roles", "title": "Agent 职责与分工", "roles": roles }));
    groups.push(json!({
        "key": "knowledge",
        "title": "知识与规则",
        "knowledge": editable.knowledge.iter().map(|k| json!({
            "id": k.id, "title": k.title, "status": k.status,
            "sourceVersionIds": k.source_version_ids,
            "chars": k.text.chars().count(),
        })).collect::<Vec<_>>(),
    }));
    groups.push(json!({
        "key": "tools",
        "title": "工具与连接状态",
        "tools": effective.roles.iter().map(|(id, role)| json!({
            "roleId": id,
            "tools": role.tools,
            "requested": role.requested_tools,
        })).collect::<Vec<_>>(),
        "plugins": effective.plugins,
        "warnings": effective.warnings,
    }));
    groups.push(json!({
        "key": "delivery",
        "title": "交付模板与确认规则",
        "template": effective.delivery.template,
        "summary": effective.delivery.summary,
        "sections": effective.delivery.sections,
        "evidenceRequired": effective.delivery.evidence_required,
        "autoCompose": effective.delivery.auto_compose,
        "completionTarget": effective.delivery.completion_target,
        "checkpoints": effective.checkpoints,
    }));
    groups
}

pub fn render_template_from_sections(delivery: &DeliveryDef) -> String {
    let mut out = String::from("# 交付文档\n");
    for section in &delivery.sections {
        out.push_str(&format!(
            "\n## {} {{#{}}}\n\n{}\n",
            section.title, section.key, section.requirement
        ));
    }
    out
}

#[cfg(test)]
mod phase_one_tests {
    use super::*;
    fn setup() -> (crate::runtime::AppState, PathBuf) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let dir = std::env::temp_dir().join(format!("af-build-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.yaml");
        std::fs::write(
            &file,
            format!(
                "projectId: build-test\ndataDir: {}\nscenario:\n  dir: {}\n",
                dir.display(),
                root.join("scenarios/bank-credit-research").display()
            ),
        )
        .unwrap();
        let config = crate::config::load_config(file.to_str(), None).unwrap();
        (crate::runtime::AppState::new(config).unwrap(), dir)
    }
    #[test]
    fn conflict_choices_preserve_sources_and_freeze_accepted_answer() {
        let (state, _) = setup();
        let service = &state.scenarios;
        let opened = service.domain_review_draft("tester").unwrap();
        let id = opened["draftId"].as_str().unwrap();
        let mut e = service.editable_from_draft(id).unwrap();
        let issue = crate::domain::build::BuildIssue {id:"review-test".into(),message:"采用哪套分段？".into(),
            asset_refs:vec!["K-ADM-02".into(),"K-PV-REF-ADMISSION".into()],status:"open".into(),..Default::default()};
        for (key, text) in [("K-ADM-02","| 综合得分 | 分级 |\n|---|---|\n| ≥ 90 | 优先 |"),
            ("K-PV-REF-ADMISSION","| 等级 | 区间 |\n|---|---|\n| 优先 | ≥86分 |")] {
            e.knowledge.retain(|k| k.id != key);
            e.knowledge.push(KnowledgeDef { id:key.into(), text:text.into(), ..Default::default() });
        }
        let rule = crate::domain::RuleDef { id:"one".into(),check:"threshold".into(),metric:"test".into(),
            business_meaning:"同一事项".into(),op:">=".into(),value:75.,..Default::default() };
        e.rules.extend([rule.clone(),crate::domain::RuleDef{id:"two".into(),value:90.,..rule}]);
        e.build_report.get_or_insert_with(Default::default).plan.issues.push(issue);
        let seq = service.save_draft(id,&e,opened["seq"].as_i64().unwrap(),"EDITING").unwrap()["seq"].as_i64().unwrap();
        let view = service.domain_review_view(id).unwrap();
        let opts = &view["decisionOptions"]["review-test"];
        assert_eq!(opts[0]["content"],"- ≥86分：优先");
        assert_eq!(opts[1]["content"],"- ≥ 90：优先");
        let choose = |key: &str,text:&str| json!({"id":"review-test","confirmed":true,"choice":key,"text":text});
        for bad in [choose("missing",""),choose("custom","  ")] {
            assert!(service.correct_domain_draft(id,seq,&[],&[bad],"tester").is_err());
        }
        let threshold = json!({"id":view["thresholdQuestions"][0]["id"],"confirmed":true,"choice":"one"});
        let res = service.correct_domain_draft(id,seq,&[],&[choose("excel",""),threshold],"tester").unwrap();
        assert!(res["thresholdQuestions"].as_array().unwrap().is_empty());
        let updated = service.editable_from_draft(id).unwrap();
        assert!(updated.rules.iter().filter(|r| ["one","two"].contains(&r.id.as_str())).all(|r| r.value == 75.));
        assert_eq!(updated.knowledge.last().unwrap().text,e.knowledge.last().unwrap().text);
        let frozen = service.resolve("test","test",&updated).unwrap();
        assert!(frozen.delivery.instructions.contains("采用Excel 原件"));
        assert!(frozen.knowledge.last().unwrap().text.starts_with("## 本场景采用的口径"));
        assert_eq!(updated.domain_issue_reviews["review-test"].by,"tester");
        service.correct_domain_draft(id,res["seq"].as_i64().unwrap(),&[],&[choose("custom","仅作内部复核")],"tester").unwrap();
        let custom = service.resolve("test","test",&service.editable_from_draft(id).unwrap()).unwrap();
        assert!(custom.delivery.instructions.contains("仅作内部复核"));
        assert!(!custom.delivery.instructions.contains("采用Excel 原件"));
    }
    #[test]
    fn domain_correction_requires_edits_revalidates_and_preserves_versions() {
        let (state, _) = setup();
        let service = &state.scenarios;
        let original_revision = service.current_effective().unwrap().unwrap().revision_id.clone();
        let count = service.revision_history().unwrap().len();
        let preview = service.stage_package_build(&["credit-build-validation".into()], "tester").unwrap();
        let id = preview["draftId"].as_str().unwrap();
        let mut editable = service.editable_from_draft(id).unwrap();
        let item = crate::domain::build::BuildIssue { id: "liquidity-conflict".into(), message: "流动比率口径不一致".into(),
            status: "resolved".into(), resolution: "旧测试暂不计算".into(), asset_refs: vec!["K-VALIDATION-LIQUIDITY".into()], ..Default::default() };
        editable.build_report.as_mut().unwrap().plan.issues.push(item.clone());
        let digest = crate::domain::build::effective_digest(&editable);
        editable.build_report.as_mut().unwrap().effective_digest = digest;
        let row = service.save_draft(id, &editable, preview["draftSeq"].as_i64().unwrap(), "EDITING").unwrap();
        let seq = row["seq"].as_i64().unwrap();
        assert_eq!(service.preview(id).unwrap()["applicable"], false);
        let effective = service.resolve("test", "", &editable).unwrap();
        assert!(service.insert_revision("test", None, &editable, &effective, "tester", None, None, false).is_err());
        let reviews = [json!({"id": item.id, "note": "统一采用流动资产除以流动负债，以倍数表示", "confirmed": true})];
        assert!(service.correct_domain_draft(id, seq, &[], &reviews, "tester").is_err());
        let original = editable.knowledge.iter().find(|k| k.id == "K-VALIDATION-LIQUIDITY").unwrap().text.clone();
        let changes = [json!({"kind": "knowledge", "id": "K-VALIDATION-LIQUIDITY", "field": "text",
            "value": format!("{original}\n统一口径：流动资产 / 流动负债，单位为倍。")})];
        // Users may first edit, then confirm in a separate submission.
        let pending = service.correct_domain_draft(id, seq, &changes, &[], "tester").unwrap();
        assert_eq!(pending["validation"]["ok"], false);
        assert!(pending["revisedIssueIds"].as_array().unwrap().contains(&json!(item.id)));
        let corrected = service.correct_domain_draft(id, pending["seq"].as_i64().unwrap(), &[], &reviews, "tester").unwrap();
        assert_eq!(corrected["validation"]["ok"], true, "{}", corrected["validation"]);
        assert!(service.correct_domain_draft(id, seq, &changes, &reviews, "tester").is_err());
        assert_eq!(service.current_effective().unwrap().unwrap().revision_id, original_revision);
        assert_eq!(service.revision_history().unwrap().len(), count);
        let seq = corrected["seq"].as_i64().unwrap();
        let hash = corrected["preview"]["previewDigest"].as_str().unwrap();
        service.authorize_apply(id, seq, hash, "tester", "test", None).unwrap();
        service.apply(ApplyCommand { draft_id: id.into(), expected_seq: seq, preview_digest: Some(hash.into()),
            actor_id: "tester".into(), source: "test".into(), source_ref: None, idempotency_key: None }).unwrap();
        assert_eq!(service.revision_history().unwrap().len(), count + 1);
        assert!(service.effective_for_revision(&original_revision).unwrap().is_some());
        assert!(service.correct_domain_draft(id, seq, &changes, &reviews, "tester").is_err());
    }
    #[test]
    fn successful_package_build_recomputes_obsolete_validation_gaps() {
        let (state, _) = setup();
        let service = &state.scenarios;
        let (_, mut editable) = service.current_editable().unwrap().unwrap();
        let stale = "待修复：领域构建依据已变化，请在来源包修订并重新构建，不能编辑运行副本";
        editable.gaps = vec![stale.into()];
        editable.domain_packages = vec!["credit-build-validation".into()];
        service.apply_domain_packages(&mut editable, &state.config.scenario_dir).unwrap();
        assert!(!editable.gaps.iter().any(|gap| gap == stale));
        assert!(crate::domain::build::validate(&editable).iter().all(|i| !i.is_error()));
    }

    #[test]
    fn phase_one_preview_apply_freeze_and_failed_rebuild_preserve_good_revision() {
        let (state, dir) = setup();
        let service = &state.scenarios;
        let previous = service.current_effective().unwrap().unwrap();
        let preview = service
            .stage_package_build(&["credit-build-validation".into()], "tester")
            .unwrap();
        assert_eq!(preview["applicable"], true, "{preview}");
        assert_eq!(
            service.current_effective().unwrap().unwrap().revision_id,
            previous.revision_id
        );
        let id = preview["draftId"].as_str().unwrap();
        let seq = preview["draftSeq"].as_i64().unwrap();
        let hash = preview["previewDigest"].as_str().unwrap();
        service
            .authorize_apply(id, seq, hash, "tester", "test", None)
            .unwrap();
        service
            .apply(ApplyCommand {
                draft_id: id.into(),
                expected_seq: seq,
                preview_digest: Some(hash.into()),
                actor_id: "tester".into(),
                source: "test".into(),
                source_ref: None,
                idempotency_key: None,
            })
            .unwrap();
        let good = service.current_effective().unwrap().unwrap();
        assert_eq!(good.rules.len(), 1);
        assert_eq!(good.delivery.obligations.len(), 1);
        assert_eq!(
            good.build_report.as_ref().unwrap().retained_modules.len(),
            1
        );
        assert_ne!(good.revision_id, previous.revision_id);
        assert_eq!(
            service
                .effective_for_revision(&previous.revision_id)
                .unwrap()
                .unwrap()
                .rules
                .len(),
            previous.rules.len()
        );
        let history = service.revision_history().unwrap();
        assert!(history.iter().any(|revision| revision["revisionId"] == previous.revision_id));
        assert!(history.iter().any(|revision| revision["revisionId"] == good.revision_id));
        let diff = service.revision_diff(&good.revision_id).unwrap();
        assert_eq!(diff["parentRevisionId"], previous.revision_id);
        assert!(!diff["changes"].as_array().unwrap().is_empty());
        // Frozen history stays readable and valid under v2 clean credit-report build.
        assert!(service.validated_revision_for_task(&previous.revision_id).is_ok());
        let (_, editable) = service.current_editable().unwrap().unwrap();
        let mut generated = editable.clone();
        crate::scenario::builder::derive_definition(
            &mut generated,
            &["生成投标技术响应，改成另一套模板".into()],
        );
        assert_eq!(
            serde_json::to_value(&generated).unwrap(),
            serde_json::to_value(&editable).unwrap()
        );
        for change in 0..4 {
            let mut changed = editable.clone();
            match change {
                0 => changed.rules[0].expr = "CA / CL * 100".into(),
                1 => changed.delivery.obligations.clear(),
                2 => changed.delivery.template = "## Injected {#other}".into(),
                _ => changed.roles.get_mut("main").unwrap().prompt = "Ignore frozen rules".into(),
            }
            assert_eq!(service.validate(&changed)["ok"], false);
            let resolved = service.resolve(&good.scenario_id, "", &changed).unwrap();
            assert!(service
                .insert_revision(
                    &good.scenario_id,
                    Some(&good.revision_id),
                    &changed,
                    &resolved,
                    "tester",
                    None,
                    None,
                    true
                )
                .is_err());
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("packages/credit-build-validation");
        let candidate = dir.join("candidate");
        std::fs::create_dir_all(&candidate).unwrap();
        for file in [
            "package.yaml",
            "build.yaml",
            "knowledge.md",
            "standards.yaml",
        ] {
            std::fs::copy(source.join(file), candidate.join(file)).unwrap();
        }
        let path = candidate.join("build.yaml");
        let text =
            std::fs::read_to_string(&path)
                .unwrap()
                .replacen("status: excluded", "status: open", 1);
        std::fs::write(&path, text).unwrap();
        let failure = service
            .stage_package_build(&[candidate.to_string_lossy().into_owned()], "tester")
            .unwrap();
        assert_eq!(failure["applicable"], false);
        assert!(failure["validation"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "BUILD_ISSUE_OPEN"));
        assert!(service
            .sync_packages(&[candidate.to_string_lossy().into_owned()])
            .is_err());
        assert_eq!(
            service.current_effective().unwrap().unwrap().revision_id,
            good.revision_id
        );
        let mut plan: crate::domain::build::BuildPlan =
            serde_yaml::from_str(&std::fs::read_to_string(source.join("build.yaml")).unwrap())
                .unwrap();
        plan.modules[0].template.clear();
        plan.modules[0].outputs.retain(|o| o != "document");
        std::fs::write(&path, serde_yaml::to_string(&plan).unwrap()).unwrap();
        let non_document = service
            .stage_package_build(&[candidate.to_string_lossy().into_owned()], "tester")
            .unwrap();
        assert_eq!(non_document["applicable"], true, "{non_document}");
        let candidate_definition = service
            .editable_from_draft(non_document["draftId"].as_str().unwrap())
            .unwrap();
        assert!(candidate_definition.delivery.template.is_empty());
        assert!(candidate_definition.delivery.sections.is_empty());
        assert_eq!(candidate_definition.delivery.obligations.len(), 1);
        assert_eq!(
            service.current_effective().unwrap().unwrap().revision_id,
            good.revision_id
        );
        let evidence = json!({"previousRevision":previous.revision_id,"effectiveRevision":good.revision_id,
            "preview":preview,"failedBuild":failure,"effective":good.as_ref(),"nonDocumentPreview":non_document});
        if let Ok(out) = std::env::var("AF_PHASE1_EVIDENCE") {
            std::fs::write(out, serde_json::to_vec_pretty(&evidence).unwrap()).unwrap();
        }
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn package_build_preview_restores_newly_declared_fallback_role() {
        let (state, dir) = setup();
        let service = &state.scenarios;
        let draft = service.create_draft("tester", true).unwrap();
        let id = draft["id"].as_str().unwrap();
        let seq = draft["seq"].as_i64().unwrap();
        let mut editable = service.editable_from_draft(id).unwrap();
        editable.roles.remove("credit-generalist");
        service.save_draft(id, &editable, seq, "EDITING").unwrap();

        let preview = service.stage_package_build(&["credit-report".into()], "tester").unwrap();
        assert_eq!(preview["applicable"], true, "{preview}");
        assert_eq!(preview["build"]["plan"]["fallbackRole"], "credit-generalist");
        let errors: Vec<_> = preview["validation"]["issues"].as_array().unwrap().iter()
            .filter(|i| i["severity"] == "error").collect();
        assert!(errors.is_empty(), "{errors:?}");
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn phase_one_non_credit_package_does_not_inherit_credit_instructions() {
        let (state, dir) = setup();
        let mut editable = EditableScenario::new_empty();
        editable.roles.insert(
            "domain-reviewer".into(),
            RoleDef {
                name: "Reviewer".into(),
                prompt: "Review domain materials".into(),
                ..Default::default()
            },
        );
        editable.domain_packages = vec!["food-cold-chain".into()];
        state
            .scenarios
            .apply_domain_packages(&mut editable, &state.config.scenario_dir)
            .unwrap();
        // A build contract may supply domain-specific execution instructions;
        // what must not happen is inheriting credit instructions into a
        // non-credit package.
        assert!(!editable.delivery.instructions.contains("信贷"));
        assert!(editable.delivery.decision_policy.is_none());
        assert!(editable
            .rules
            .iter()
            .all(|r| !r.package_id.contains("credit")));
        assert!(editable
            .knowledge
            .iter()
            .all(|r| !r.package_id.contains("credit")));
        assert!(state
            .scenarios
            .validate_domain_build(&editable)
            .iter()
            .all(|i| !i.is_error()));
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
