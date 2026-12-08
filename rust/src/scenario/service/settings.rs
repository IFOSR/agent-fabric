// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

    pub fn new(config: Arc<Config>, db: Db, blobs: Arc<BlobStore>) -> Self {
        Self { config, db, blobs }
    }

    /* ---------------------------------------------------------------- *
     * settings helpers (providers / profiles)
     * ---------------------------------------------------------------- */


    pub(crate) fn setting(&self, key: &str) -> Option<Value> {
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


    pub(crate) fn profile(&self, id: &str) -> Option<Value> {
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


    pub(crate) fn provider(&self, id: &str) -> Option<Value> {
        self.setting("providers")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .find(|p| p["id"].as_str() == Some(id))
    }


    pub(crate) fn verification(&self, profile_id: &str) -> Option<Value> {
        self.setting("modelVerifications")
            .and_then(|v| v.get(profile_id).cloned())
    }

    /// Readiness of the actual model connection. `/models` success is not a
    /// verification; only a recorded successful minimal completion counts,
    /// except for deployment-level profiles which AF cannot call itself.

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
        crate::scenario::decisions::apply_to_effective(editable, &mut effective);
        effective.role_catalog = effective.role_catalog_text();
        Ok(effective)
    }


    pub fn resolve_project_model(&self) -> Option<ResolvedModel> {
        self.resolve_model(None, self.default_profile_id().as_deref())
    }


    pub(crate) fn resolve_model(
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

}
