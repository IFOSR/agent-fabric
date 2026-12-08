// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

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


    pub(crate) fn ensure_builder_scenario(&self) -> ApiResult<Scenario> {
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


    pub(crate) fn insert_revision(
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


    pub(crate) fn import_legacy_editable(&self, scenario: &Scenario) -> ApiResult<EditableScenario> {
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

}
