// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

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
            .map(|i| (&i.id, crate::scenario::decisions::options(&editable, i))).collect();
        let thresholds: Vec<_> = crate::scenario::decisions::thresholds(&editable).into_iter().map(|g|
            json!({"id":g.id,"message":g.title,"ruleIds":g.rule_ids,"options":g.options})).collect();
        Ok(json!({"draftId": draft_id, "seq": draft["seq"], "editable": editable,
            "revisedIssueIds": revised_issues, "decisionOptions": choices, "thresholdQuestions": thresholds,
            "validation": self.validate(&editable), "preview": self.preview(draft_id)?}))
    }


    pub(crate) fn review_baseline(&self, draft: &Value) -> ApiResult<Option<EditableScenario>> {
        let Some(id) = draft["base_revision_id"].as_str() else { return Ok(None) };
        let row = self.db.read(|c| get_json(c, "SELECT editable FROM scenario_revisions WHERE id=?", params![id]))?;
        Ok(row.and_then(|r| r["editable"].as_str().and_then(|s| serde_json::from_str(s).ok())))
    }


    pub(crate) fn has_draft_correction(draft: &Value, baseline: Option<&EditableScenario>, original: &EditableScenario,
        edited: &EditableScenario, item: &crate::domain::build::BuildIssue) -> bool {
        baseline.is_some_and(|base| crate::scenario::review::assets_digest(base, item) != crate::scenario::review::assets_digest(edited, item))
            && original.field_sources.iter().any(|(path, source)| source.manual
                && source.updated_at.as_deref().unwrap_or("") >= draft["created_at"].as_str().unwrap_or("")
                && ((item.asset_refs.is_empty() && path == "/delivery//instructions")
                    || item.asset_refs.iter().any(|id| path.starts_with(&format!("/knowledge/{id}/")) || path.starts_with(&format!("/rules/{id}/")))))
    }

    /// Edits live only in the draft. Review records are written by this trusted
    /// settings endpoint, never accepted from an arbitrary scenario patch.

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
        let groups = crate::scenario::decisions::thresholds(&editable);
        for review in reviews {
            let id = review["id"].as_str().unwrap_or("");
            let Some(g) = groups.iter().find(|g| g.id == id) else { continue };
            if review["confirmed"] != true { return Err(ApiError::bad_request("请选择要采用的阈值")); }
            let key = review["choice"].as_str().unwrap_or("");
            let (op, value) = crate::scenario::decisions::threshold_value(&editable, g, key, review["text"].as_str().unwrap_or(""))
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
                    let option = crate::scenario::decisions::options(&editable, item).into_iter().find(|o| o.key == key)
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


    pub(crate) fn merge_missing_scenario_roles(&self, editable: &mut EditableScenario) {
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

    /// Shared build-plane step: drop package-contributed assets, compose the
    /// declared packages, lint them, and write context/check/delivery assets.
    pub(crate) fn apply_domain_packages(
        &self,
        editable: &mut EditableScenario,
        scenario_root: &std::path::Path,
    ) -> ApiResult<()> {
        self.apply_domain_packages_candidate(editable, scenario_root, false)
    }


    pub(crate) fn apply_domain_packages_candidate(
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

}
