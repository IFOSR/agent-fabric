use crate::config::Config;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::models::AgentInput;
use rusqlite::params;
use serde_json::{json, Map, Value};

pub struct SettingsService {
    pub config: Config,
    pub db: Db,
    pub scenarios: std::sync::Arc<crate::scenario::ScenarioService>,
}

impl SettingsService {
    pub fn new(
        config: Config,
        db: Db,
        scenarios: std::sync::Arc<crate::scenario::ScenarioService>,
    ) -> Self {
        Self {
            config,
            db,
            scenarios,
        }
    }

    fn get_value(&self, key: &str, fallback: Value) -> Value {
        self.db.get_setting(key).ok().flatten().unwrap_or(fallback)
    }

    fn put_value(&self, key: &str, value: &Value) -> ApiResult<()> {
        self.db
            .set_setting(
                key,
                &serde_json::to_string(value).unwrap_or_else(|_| "null".into()),
            )
            .map_err(ApiError::from)
    }

    pub fn providers(&self) -> Value {
        self.get_value("providers", json!([]))
    }

    /// Browser-safe provider list. API keys never leave the server.
    fn public_providers(&self) -> Value {
        let mut providers = self.providers();
        if let Some(arr) = providers.as_array_mut() {
            for provider in arr.iter_mut() {
                let has_key = provider["apiKey"]
                    .as_str()
                    .map(|k| !k.is_empty())
                    .unwrap_or(false);
                if let Some(obj) = provider.as_object_mut() {
                    obj.remove("apiKey");
                    obj.insert("hasApiKey".into(), json!(has_key));
                }
            }
        }
        providers
    }

    /// Write the Pi models file from AF's own provider configuration. This keeps
    /// AF model choices independent from the user's native Pi config directory.
    pub fn pi_models_config(&self) -> Option<Value> {
        let providers = self.providers();
        let profiles = self.profiles();
        let mut result = Map::new();
        for provider in providers.as_array().into_iter().flatten() {
            let id = provider["id"].as_str().unwrap_or("");
            let base_url = provider["baseUrl"].as_str().unwrap_or("");
            if id.is_empty() || base_url.is_empty() {
                continue;
            }
            let models: Vec<Value> = profiles
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["provider"].as_str() == Some(id))
                .filter_map(|p| {
                    let name = p["name"].as_str()?;
                    let mut model = Map::new();
                    model.insert("id".into(), json!(name));
                    model.insert("name".into(), json!(name));
                    // Pi needs the window and the output budget; without them it
                    // assumes 128k/16k and the compaction threshold is guessed.
                    let max_tokens = p["maxTokens"].as_u64().unwrap_or(16_384);
                    model.insert("maxTokens".into(), json!(max_tokens));
                    let context_window = p["contextWindow"].as_u64().unwrap_or(128_000);
                    model.insert("contextWindow".into(), json!(context_window));
                    Some(Value::Object(model))
                })
                .collect();
            if models.is_empty() {
                continue;
            }
            let mut entry = Map::new();
            entry.insert(
                "name".into(),
                json!(provider["name"].as_str().unwrap_or(id)),
            );
            entry.insert("baseUrl".into(), json!(base_url));
            if let Some(api) = provider["api"].as_str().filter(|v| !v.is_empty()) {
                entry.insert("api".into(), json!(api));
            }
            if let Some(key) = provider["apiKey"].as_str().filter(|v| !v.is_empty()) {
                entry.insert("apiKey".into(), json!(key));
            }
            entry.insert("models".into(), json!(models));
            result.insert(id.to_string(), Value::Object(entry));
        }
        if result.is_empty() {
            None
        } else {
            Some(
                json!({ "$schema": "https://pi.dev/schemas/models.schema.json", "providers": result }),
            )
        }
    }

    /// Output budget AF expects to be usable after a compaction. This mirrors
    /// the runtime's own clamp rule (`max(4096, 15% of input)` held back from
    /// the window) so the reserve below is derived, not guessed.
    ///
    /// Cap the routine compaction reserve target at 16,384 tokens even when a
    /// model advertises a 32k/64k maxTokens ceiling: typical tool turns emit
    /// 300-2,000 tokens and even full chapter submissions stay below 16k, while
    /// reserving 32k+ plus safety margin shrinks a 128k window to ~81k and
    /// causes continuous compaction thrashing. The turn_end budget_guard still
    /// protects rare oversized outputs.
    pub fn target_output_tokens(&self, profile: Option<&Value>) -> u32 {
        let configured = profile
            .and_then(|p| p["maxTokens"].as_u64())
            .map(|v| v as u32)
            .unwrap_or(self.config.recovery.target_output_tokens);
        let ceiling = self.config.recovery.target_output_tokens.max(16_384);
        configured
            .min(ceiling)
            .max(self.config.recovery.min_output_tokens)
            .max(1)
    }

    /// Compaction reserve for one model: keep enough context free that after
    /// Pi's own safety clamp the request still has the target output budget.
    /// Solves `window - input - max(4096, 0.15*input) >= target` for input and
    /// turns it into the reserve Pi compares against.
    pub fn compaction_reserve_tokens(&self, context_window: u32, target_output: u32) -> u32 {
        if context_window == 0 {
            return 0;
        }
        let window = f64::from(context_window);
        let target = f64::from(target_output.min(context_window));
        let ratio_safe_input = ((window - target) / 1.15).max(0.0);
        // Address the fixed 4k clamp margin as well: input may not exceed
        // window - target - 4096 even when the ratio margin is smaller.
        let fixed_safe_input = (window - target - 4096.0).max(0.0);
        let safe_input = ratio_safe_input.min(fixed_safe_input).max(0.0);
        let reserve = (window - safe_input).ceil() as u64 + 1024;
        // Never starve a small window: compaction cannot keep more than half of
        // it verbatim, so a larger reserve would only thrash.
        reserve.min(u64::from(context_window / 2)).max(1) as u32
    }

    /// Pi settings for AF's dedicated agent directory. Pi decides when to
    /// compact before a request; AF therefore has to publish a reserve that
    /// accounts for the output budget instead of Pi's 16k default.
    pub fn pi_settings_config(&self) -> Value {
        let profiles = self.profiles();
        let mut overrides = Map::new();
        let mut ordinary: Option<u32> = None;
        for profile in profiles.as_array().into_iter().flatten() {
            let Some(provider_id) = profile["provider"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            let Some(name) = profile["name"].as_str().filter(|name| !name.is_empty()) else {
                continue;
            };
            let window = profile["contextWindow"].as_u64().unwrap_or(128_000) as u32;
            let target = self.target_output_tokens(Some(profile));
            let reserve = self.compaction_reserve_tokens(window, target);
            overrides.insert(
                format!("{provider_id}/{name}"),
                json!({ "reserveTokens": reserve }),
            );
            ordinary = Some(ordinary.map_or(reserve, |current| current.min(reserve)));
        }
        let mut compaction = Map::new();
        compaction.insert("enabled".into(), json!(true));
        compaction.insert(
            "reserveTokens".into(),
            json!(ordinary.unwrap_or_else(|| {
                self.compaction_reserve_tokens(128_000, self.config.recovery.target_output_tokens)
            })),
        );
        compaction.insert(
            "keepRecentTokens".into(),
            json!(self.config.recovery.keep_recent_tokens),
        );
        if !overrides.is_empty() {
            compaction.insert("modelOverrides".into(), Value::Object(overrides));
        }
        json!({ "compaction": Value::Object(compaction) })
    }

    pub fn profiles(&self) -> Value {
        let from_config: Vec<Value> = {
            let mut items: Vec<_> = self.config.model.profiles.iter().collect();
            items.sort_by_key(|(id, _)| id.to_string());
            items
                .into_iter()
                .map(|(id, p)| {
                    json!({
                        "id": id,
                        "provider": p.provider,
                        "name": p.name,
                        "maxTokens": p.max_tokens,
                        "contextWindow": p.context_window,
                    })
                })
                .collect()
        };
        let mut merged = from_config;
        if let Some(saved) = self.db.get_setting("profiles").ok().flatten() {
            if let Some(arr) = saved.as_array() {
                for item in arr {
                    let id = item["id"].as_str().unwrap_or("");
                    if let Some(existing) = merged.iter_mut().find(|m| m["id"].as_str() == Some(id))
                    {
                        *existing = item.clone();
                    } else {
                        merged.push(item.clone());
                    }
                }
            }
        }
        let deleted: Vec<String> = self
            .get_value("deletedProfiles", json!([]))
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        merged.retain(|p| {
            p["id"]
                .as_str()
                .map(|id| !deleted.contains(&id.to_string()))
                .unwrap_or(true)
        });
        Value::Array(merged)
    }

    pub fn model_profile(&self) -> String {
        self.get_value("modelProfile", json!(self.default_profile()))
            .as_str()
            .map(ToString::to_string)
            .unwrap_or_else(|| self.default_profile())
    }

    fn default_profile(&self) -> String {
        let profiles = self.profiles();
        if let Some(arr) = profiles.as_array() {
            if arr
                .iter()
                .any(|p| p["id"].as_str() == Some("deepseek-flash"))
            {
                return "deepseek-flash".into();
            }
            if let Some(id) = arr.first().and_then(|p| p["id"].as_str()) {
                return id.to_string();
            }
        }
        "deepseek-flash".into()
    }

    pub fn profile(&self, id: &str) -> Option<Value> {
        self.profiles()
            .as_array()?
            .iter()
            .find(|p| p["id"].as_str() == Some(id))
            .cloned()
    }

    fn agent_overrides(&self) -> Map<String, Value> {
        self.get_value("agents", json!({}))
            .as_object()
            .cloned()
            .unwrap_or_default()
    }

    pub fn agent_display_colors(&self) -> Value {
        self.get_value("agentDisplayColors", json!({}))
    }

    pub fn set_agent_display_color(&self, id: &str, color: Option<&str>) -> ApiResult<Value> {
        if let Some(color) = color {
            if !matches!(color, "blue" | "violet" | "teal" | "ochre" | "berry" | "olive" | "slate" | "green" | "clay" | "steel" | "cyan") {
                return Err(ApiError::bad_request("请选择预设的 Agent 显示颜色"));
            }
        }
        if !self.scenarios.agent_list()?.iter().any(|role| role["id"] == id) {
            return Err(ApiError::not_found("agent not found"));
        }

        // Apply only this role's preference, so concurrent edits to other roles merge.
        let patch = json!({ (id): color }).to_string();
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO app_settings (key,value,updated_at) VALUES ('agentDisplayColors',json_patch('{}',?),?)
                 ON CONFLICT(key) DO UPDATE SET value=json_patch(app_settings.value,?), updated_at=excluded.updated_at",
                params![patch, crate::db::now_iso(), patch],
            )?;
            Ok(())
        })?;
        Ok(self.get())
    }

    pub fn get(&self) -> Value {
        let effective = self.scenarios.current_effective().ok().flatten();
        let workspace = self.scenarios.workspace().ok().flatten();
        let roles: Vec<Value> = self
            .scenarios
            .agent_list()
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                let skills: Vec<Value> = r["skills"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| s["id"].as_str().map(|id| json!(id)))
                            .collect()
                    })
                    .unwrap_or_default();
                json!({
                    "id": r["id"],
                    "name": r["name"],
                    "description": r["description"],
                    "whenToUse": r["whenToUse"],
                    "enabled": r["enabled"],
                    "tools": r["tools"],
                    "skills": skills,
                    "prompt": r["prompt"],
                    "isMain": r["isMain"],
                    "modelProfile": r["modelProfile"],
                    "model": r["model"],
                })
            })
            .collect();
        let available_skills: Vec<Value> = self
            .scenarios
            .extension_list()
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e["kind"].as_str() == Some("skill"))
            .map(|e| {
                json!({
                    "id": e["id"],
                    "name": e["name"],
                    "description": e["description"],
                    "status": e["status"],
                })
            })
            .collect();
        let disabled: Vec<String> = roles
            .iter()
            .filter(|r| !r["enabled"].as_bool().unwrap_or(true))
            .filter_map(|r| r["id"].as_str().map(ToString::to_string))
            .collect();
        let mut tools = self.scenarios.platform_tools();
        tools.sort();
        json!({
            "scenarioId": workspace.as_ref().map(|w| w.scenario_id.clone()).unwrap_or_default(),
            "scenarioVersion": effective
                .as_ref()
                .map(|e| format!("rev-{}", e.revision_id.trim_start_matches("rev_")))
                .unwrap_or_else(|| "—".into()),
            "readiness": self.scenarios.readiness().ok().map(|r| json!({
                "state": r.state,
                "model": r.model,
                "canCreateBusinessTask": r.can_create_business_task,
            })),
            "modelProfile": self.model_profile(),
            "disabledRoles": disabled,
            "providers": self.public_providers(),
            "availableSkills": available_skills,
            "profiles": self.profiles(),
            "roles": roles,
            "agentDisplayColors": self.agent_display_colors(),
            "availableTools": tools,
        })
    }

    pub fn update(
        &self,
        model_profile: Option<String>,
        disabled_roles: Option<Vec<String>>,
    ) -> ApiResult<Value> {
        if let Some(profile) = model_profile {
            if self.profile(&profile).is_none() {
                return Err(ApiError::bad_request(format!(
                    "unknown model profile: {}",
                    profile
                )));
            }
            self.put_value("modelProfile", &json!(profile))?;
        }
        if let Some(roles) = disabled_roles {
            self.put_value("disabledRoles", &json!(roles))?;
        }
        Ok(self.get())
    }

    pub fn provider(&self, id: &str) -> Option<Value> {
        self.providers()
            .as_array()?
            .iter()
            .find(|p| p["id"].as_str() == Some(id))
            .cloned()
    }

    pub fn update_provider(
        &self,
        id: &str,
        name: String,
        base_url: String,
        api: String,
        api_key: Option<String>,
    ) -> ApiResult<Value> {
        if name.trim().is_empty() {
            return Err(ApiError::bad_request("provider name is required"));
        }
        let mut providers = self.providers();
        let arr = providers
            .as_array_mut()
            .ok_or_else(|| ApiError::internal("bad providers"))?;
        let provider = arr
            .iter_mut()
            .find(|p| p["id"].as_str() == Some(id))
            .ok_or_else(|| ApiError::not_found("provider not found"))?;
        let obj = provider
            .as_object_mut()
            .ok_or_else(|| ApiError::internal("bad provider"))?;
        obj.insert("name".into(), json!(name));
        obj.insert("baseUrl".into(), json!(base_url));
        obj.insert("api".into(), json!(api));
        if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
            obj.insert("apiKey".into(), json!(key));
        }
        self.put_value("providers", &providers)?;
        self.put_value("modelVerifications", &json!({}))?;
        Ok(self.get())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_provider(
        &self,
        id: String,
        name: String,
        base_url: Option<String>,
        api_key: Option<String>,
        api: Option<String>,
        models: Vec<String>,
    ) -> ApiResult<Value> {
        if id.trim().is_empty() || name.trim().is_empty() {
            return Err(ApiError::bad_request("provider id and name are required"));
        }
        let mut providers = self.providers();
        let arr = providers
            .as_array_mut()
            .ok_or_else(|| ApiError::internal("bad providers"))?;
        if arr.iter().any(|p| p["id"].as_str() == Some(&id)) {
            return Err(ApiError::conflict(
                "STATE_CONFLICT",
                "provider already exists",
            ));
        }
        let mut provider = json!({
            "id": id,
            "name": name,
            "baseUrl": base_url.unwrap_or_default(),
            "apiKey": api_key.unwrap_or_default(),
            "api": api.unwrap_or_else(|| "openai-completions".into()),
        });
        if let Some(obj) = provider.as_object_mut() {
            obj.insert("models".into(), json!(models.clone()));
        }
        arr.push(provider);
        self.put_value("providers", &providers)?;
        self.put_value("modelVerifications", &json!({}))?;
        let mut first_profile: Option<String> = None;
        for model in models {
            let model = model.trim();
            if model.is_empty() {
                continue;
            }
            let profile_id = format!("{}::{}", id, model);
            if first_profile.is_none() {
                first_profile = Some(profile_id.clone());
            }
            if self.profile(&profile_id).is_none() {
                self.add_profile(
                    profile_id.clone(),
                    id.clone(),
                    model.to_string(),
                    None,
                    None,
                )?;
            }
        }
        if let Some(first) = first_profile {
            let current_provider = self
                .profile(&self.model_profile())
                .and_then(|p| p["provider"].as_str().map(ToString::to_string));
            let current_is_configured = current_provider
                .as_deref()
                .map(|provider_id| {
                    let saved_provider =
                        self.providers().as_array().into_iter().flatten().any(|p| {
                            p["id"].as_str() == Some(provider_id)
                                && p["baseUrl"]
                                    .as_str()
                                    .map(|v| !v.is_empty())
                                    .unwrap_or(false)
                        });
                    let deployment_provider = self
                        .config
                        .model
                        .profiles
                        .values()
                        .any(|p| p.provider == provider_id);
                    saved_provider || deployment_provider
                })
                .unwrap_or(false);
            if !current_is_configured {
                self.put_value("modelProfile", &json!(first))?;
            }
        }
        Ok(self.get())
    }

    pub fn delete_provider(&self, id: &str) -> ApiResult<Value> {
        let profiles = self.profiles();
        let provider_profiles: Vec<String> = profiles
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["provider"].as_str() == Some(id))
            .filter_map(|p| p["id"].as_str().map(ToString::to_string))
            .collect();
        let mut remaining = profiles.as_array().cloned().unwrap_or_default();
        remaining.retain(|p| p["provider"].as_str() != Some(id));
        for profile in &provider_profiles {
            if self.model_profile() == *profile {
                if let Some(next) = remaining.first().and_then(|p| p["id"].as_str()) {
                    self.put_value("modelProfile", &json!(next))?;
                }
            }
            for (role_id, agent) in self.agent_overrides() {
                if agent["modelProfile"].as_str() == Some(profile) {
                    let mut next = agent.clone();
                    if let Some(obj) = next.as_object_mut() {
                        obj.remove("modelProfile");
                    }
                    let mut overrides = self.agent_overrides();
                    overrides.insert(role_id, next);
                    self.put_value("agents", &Value::Object(overrides))?;
                }
            }
        }
        self.put_value("profiles", &Value::Array(remaining))?;
        self.put_value("modelVerifications", &json!({}))?;
        let mut providers = self.providers();
        if let Some(arr) = providers.as_array_mut() {
            arr.retain(|p| p["id"].as_str() != Some(id));
        }
        self.put_value("providers", &providers)?;
        Ok(self.get())
    }

    pub fn add_profile(
        &self,
        id: String,
        provider: String,
        name: String,
        max_tokens: Option<u32>,
        context_window: Option<u32>,
    ) -> ApiResult<Value> {
        if id.trim().is_empty() || name.trim().is_empty() {
            return Err(ApiError::bad_request("profile id and name are required"));
        }
        if self.profile(&id).is_some() {
            return Err(ApiError::conflict(
                "STATE_CONFLICT",
                "profile already exists",
            ));
        }
        let mut profiles = self.get_value("profiles", json!([]));
        let arr = profiles
            .as_array_mut()
            .ok_or_else(|| ApiError::internal("bad profiles"))?;
        arr.push(json!({
            "id": id,
            "provider": provider,
            "name": name,
            "maxTokens": max_tokens.unwrap_or(8192),
            "contextWindow": context_window.unwrap_or(128_000),
        }));
        self.put_value("profiles", &profiles)?;
        self.put_value("modelVerifications", &json!({}))?;
        Ok(self.get())
    }

    pub fn update_profile(
        &self,
        id: &str,
        name: String,
        max_tokens: Option<u32>,
        context_window: Option<u32>,
    ) -> ApiResult<Value> {
        if name.trim().is_empty() {
            return Err(ApiError::bad_request("model name is required"));
        }
        let existing = self
            .profile(id)
            .ok_or_else(|| ApiError::not_found("model profile not found"))?;
        let updated = json!({
            "id": id,
            "provider": existing["provider"],
            "name": name,
            "maxTokens": max_tokens.unwrap_or_else(|| existing["maxTokens"].as_u64().unwrap_or(8192) as u32),
            "contextWindow": context_window
                .or_else(|| existing["contextWindow"].as_u64().map(|v| v as u32))
                .unwrap_or(128_000),
        });
        let mut profiles = self.get_value("profiles", json!([]));
        let arr = profiles
            .as_array_mut()
            .ok_or_else(|| ApiError::internal("bad profiles"))?;
        if let Some(existing) = arr.iter_mut().find(|p| p["id"].as_str() == Some(id)) {
            *existing = updated;
        } else {
            arr.push(updated);
        }
        self.put_value("profiles", &profiles)?;
        self.put_value("modelVerifications", &json!({}))?;
        Ok(self.get())
    }

    pub fn delete_profile(&self, id: &str) -> ApiResult<Value> {
        let config_ids: Vec<String> = self.config.model.profiles.keys().cloned().collect();
        if config_ids.contains(&id.to_string()) {
            // Delete by shadowing: store a tombstone list.
        }
        if self.model_profile() == id {
            return Err(ApiError::conflict(
                "STATE_CONFLICT",
                "profile is the project default; select another default first",
            ));
        }
        for (role_id, agent) in self.agent_overrides() {
            if agent["modelProfile"].as_str() == Some(id) {
                return Err(ApiError::conflict(
                    "STATE_CONFLICT",
                    format!("profile is referenced by agent {}", role_id),
                ));
            }
        }
        let mut profiles = self.get_value("profiles", json!([]));
        if let Some(arr) = profiles.as_array_mut() {
            arr.retain(|p| p["id"].as_str() != Some(id));
        }
        self.put_value("profiles", &profiles)?;
        let mut deleted = self.get_value("deletedProfiles", json!([]));
        if let Some(arr) = deleted.as_array_mut() {
            arr.push(json!(id));
        }
        self.put_value("deletedProfiles", &deleted)?;
        Ok(self.get())
    }

    pub fn save_agent(&self, actor_id: &str, input: AgentInput, create: bool) -> ApiResult<Value> {
        let mut body = json!({
            "name": input.name,
            "description": input.description,
            "whenToUse": input.when_to_use,
            "prompt": input.prompt,
            "tools": input.tools,
            "skills": input.skills,
            "modelProfile": input.model_profile,
            "enabled": input.enabled,
        });
        if let Some(obj) = body.as_object_mut() {
            obj.retain(|_, v| !v.is_null());
        }
        self.scenarios
            .update_agent(actor_id, &input.id, &body, create)?;
        Ok(self.get())
    }

    pub fn delete_agent(&self, actor_id: &str, id: &str) -> ApiResult<Value> {
        self.scenarios.delete_agent(actor_id, id)?;
        Ok(self.get())
    }

    pub fn enabled_roles(&self) -> Vec<String> {
        self.scenarios
            .current_effective()
            .ok()
            .flatten()
            .map(|e| {
                e.roles
                    .iter()
                    .filter(|(_, r)| r.enabled)
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    pub fn default_profile_for_new_task(&self) -> String {
        self.model_profile()
    }
}

/// A real, minimal model call. Listing models is not verification: the provider
/// must answer this completion. Only sanitized metadata is persisted.
pub fn verify_model_profile(
    settings: &SettingsService,
    profile_id: &str,
    prompt: &str,
) -> ApiResult<serde_json::Value> {
    let profile = settings
        .profile(profile_id)
        .ok_or_else(|| ApiError::not_found("model profile not found"))?;
    let provider_id = profile["provider"].as_str().unwrap_or("");
    let provider = settings
        .provider(provider_id)
        .ok_or_else(|| ApiError::bad_request("该模型所属 Provider 尚未登记"))?;
    let base_url = provider["baseUrl"]
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_end_matches('/');
    if base_url.is_empty() {
        return Err(ApiError::bad_request("Provider 缺少服务地址"));
    }
    let api_key = provider["apiKey"].as_str().unwrap_or("");
    let api = provider["api"].as_str().unwrap_or("openai-completions");
    let model = profile["name"].as_str().unwrap_or("");
    let anthropic = api.contains("anthropic");
    let url = if base_url.ends_with("/chat/completions") || base_url.ends_with("/messages") {
        base_url.to_string()
    } else if anthropic {
        format!("{}/v1/messages", base_url)
    } else {
        format!("{}/chat/completions", base_url)
    };
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let started = std::time::Instant::now();
    let request = if anthropic {
        client
            .post(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": model,
                "max_tokens": 16,
                "messages": [{ "role": "user", "content": prompt }]
            }))
    } else {
        let mut req = client.post(&url).json(&json!({
            "model": model,
            "messages": [{ "role": "user", "content": prompt }],
            "max_tokens": 16,
            "temperature": 0,
            "stream": false
        }));
        if !api_key.is_empty() {
            req = req.bearer_auth(api_key);
        }
        req
    };
    let response = request.send().map_err(|e| {
        ApiError::new(
            axum::http::StatusCode::BAD_GATEWAY,
            "MODEL_NOT_VERIFIED",
            format!("模型调用失败：{}", e),
        )
    })?;
    let status = response.status();
    let body = response.text().unwrap_or_default();
    let fingerprint =
        crate::scenario::digest_text(&format!("{}|{}|{}", provider_id, model, base_url));
    if !status.is_success() {
        let message = format!(
            "模型调用返回 HTTP {}：{}",
            status.as_u16(),
            body.chars().take(300).collect::<String>()
        );
        let mut verifications = settings
            .db
            .get_setting("modelVerifications")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        if let Some(obj) = verifications.as_object_mut() {
            obj.insert(
                profile_id.to_string(),
                json!({
                    "state": "FAILED",
                    "at": crate::db::now_iso(),
                    "fingerprint": fingerprint,
                    "error": message.chars().take(300).collect::<String>(),
                }),
            );
        }
        let _ = settings
            .db
            .set_setting("modelVerifications", &verifications.to_string());
        return Err(ApiError::new(
            axum::http::StatusCode::BAD_GATEWAY,
            "MODEL_NOT_VERIFIED",
            message,
        ));
    }
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
    let reply = parsed["choices"][0]["message"]["content"]
        .as_str()
        .or_else(|| parsed["content"][0]["text"].as_str())
        .unwrap_or("");
    let latency = started.elapsed().as_millis() as i64;
    let result = json!({
        "state": "VERIFIED",
        "profile": profile_id,
        "provider": provider_id,
        "name": model,
        "at": crate::db::now_iso(),
        "fingerprint": fingerprint,
        "latencyMs": latency,
        "replyChars": reply.chars().count(),
    });
    let mut verifications = settings
        .db
        .get_setting("modelVerifications")
        .ok()
        .flatten()
        .unwrap_or_else(|| json!({}));
    if let Some(obj) = verifications.as_object_mut() {
        obj.insert(profile_id.to_string(), result.clone());
    }
    settings
        .db
        .set_setting("modelVerifications", &verifications.to_string())
        .map_err(ApiError::from)?;
    Ok(result)
}
