use crate::config::Config;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::models::AgentInput;
use crate::scenario::Scenario;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub struct SettingsService {
    pub config: Config,
    pub db: Db,
    pub scenario: Scenario,
}

impl SettingsService {
    pub fn new(config: Config, db: Db, scenario: Scenario) -> Self {
        Self {
            config,
            db,
            scenario,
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
                .filter_map(|p| p["name"].as_str())
                .map(|name| json!({ "id": name, "name": name }))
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

    fn disabled_roles(&self) -> Vec<String> {
        self.get_value("disabledRoles", json!([]))
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn agent_overrides(&self) -> Map<String, Value> {
        self.get_value("agents", json!({}))
            .as_object()
            .cloned()
            .unwrap_or_default()
    }

    pub fn get(&self) -> Value {
        let disabled = self.disabled_roles();
        let overrides = self.agent_overrides();
        let skills_dir = self.scenario.root.join("skills");
        let available_skills = scan_skills(&skills_dir);
        let mut roles: Vec<Value> = Vec::new();
        let mut ids: Vec<String> = self.scenario.roles.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let decl = &self.scenario.roles[&id];
            let prompt =
                std::fs::read_to_string(self.scenario.root.join(&decl.prompt)).unwrap_or_default();
            let override_val = overrides.get(&id).cloned().unwrap_or_else(|| json!({}));
            let mut role = json!({
                "id": id,
                "name": decl.name.clone().unwrap_or_else(|| if id == "main" { "主 Agent".into() } else { id.clone() }),
                "description": decl.description.clone().unwrap_or_default(),
                "enabled": !disabled.contains(&id),
                "tools": decl.tools,
                "skills": decl.skills,
                "prompt": prompt,
                "isMain": id == "main",
                "modelProfile": decl.model_profile,
            });
            if let Value::Object(obj) = &mut role {
                if let Some(Value::Object(saved)) =
                    override_val.as_object().map(|o| Value::Object(o.clone()))
                {
                    for (k, v) in saved {
                        if k == "id" || k == "isMain" {
                            continue;
                        }
                        obj.insert(k.clone(), v);
                    }
                }
                if disabled.contains(&id) {
                    obj.insert("enabled".into(), json!(false));
                }
            }
            roles.push(role);
        }
        for (id, saved) in &overrides {
            if self.scenario.roles.contains_key(id) {
                continue;
            }
            let mut role = json!({
                "id": id,
                "name": saved.get("name").and_then(Value::as_str).unwrap_or(id),
                "description": saved.get("description").and_then(Value::as_str).unwrap_or(""),
                "enabled": saved.get("enabled").and_then(Value::as_bool).unwrap_or(true) && !disabled.contains(id),
                "tools": saved.get("tools").cloned().unwrap_or_else(|| json!([])),
                "skills": saved.get("skills").cloned().unwrap_or_else(|| json!([])),
                "prompt": saved.get("prompt").and_then(Value::as_str).unwrap_or(""),
                "isMain": false,
                "modelProfile": saved.get("modelProfile").cloned().unwrap_or(Value::Null),
            });
            if let Value::Object(obj) = &mut role {
                obj.insert("id".into(), json!(id));
            }
            roles.push(role);
        }
        let mut tools: Vec<String> = self
            .config
            .policies
            .role_tools
            .values()
            .flatten()
            .cloned()
            .collect();
        for role in self.scenario.roles.values() {
            tools.extend(role.tools.clone());
        }
        tools.sort();
        tools.dedup();

        json!({
            "scenarioId": self.scenario.id,
            "scenarioVersion": self.scenario.version,
            "modelProfile": self.model_profile(),
            "disabledRoles": disabled,
            "providers": self.public_providers(),
            "availableSkills": available_skills,
            "profiles": self.profiles(),
            "roles": roles,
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
                self.add_profile(profile_id.clone(), id.clone(), model.to_string(), None)?;
            }
        }
        if let Some(first) = first_profile {
            let current_provider = self
                .profile(&self.model_profile())
                .and_then(|p| p["provider"].as_str().map(ToString::to_string));
            let current_is_configured = current_provider
                .as_deref()
                .map(|provider_id| {
                    self.providers().as_array().into_iter().flatten().any(|p| {
                        p["id"].as_str() == Some(provider_id)
                            && p["baseUrl"]
                                .as_str()
                                .map(|v| !v.is_empty())
                                .unwrap_or(false)
                    })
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
        }));
        self.put_value("profiles", &profiles)?;
        Ok(self.get())
    }

    pub fn update_profile(
        &self,
        id: &str,
        name: String,
        max_tokens: Option<u32>,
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

    #[allow(clippy::too_many_arguments)]
    pub fn save_agent(&self, input: AgentInput, create: bool) -> ApiResult<Value> {
        if input.id.trim().is_empty() {
            return Err(ApiError::bad_request("agent id is required"));
        }
        let mut overrides = self.agent_overrides();
        if create && overrides.contains_key(&input.id) {
            return Err(ApiError::conflict("STATE_CONFLICT", "agent already exists"));
        }
        let decl = self.scenario.roles.get(&input.id);
        if !create && decl.is_none() && !overrides.contains_key(&input.id) {
            return Err(ApiError::not_found("agent not found"));
        }
        let existing = overrides.get(&input.id).cloned().unwrap_or_else(|| {
            let decl = decl.cloned().unwrap_or_default();
            json!({
                "id": input.id,
                "name": decl.name.unwrap_or_else(|| input.id.clone()),
                "description": decl.description.unwrap_or_default(),
                "prompt": std::fs::read_to_string(self.scenario.root.join(&decl.prompt)).unwrap_or_default(),
                "tools": decl.tools,
                "skills": decl.skills,
                "modelProfile": decl.model_profile,
                "enabled": true,
            })
        });
        let mut merged = existing.as_object().cloned().unwrap_or_default();
        if let Some(name) = input.name {
            merged.insert("name".into(), json!(name));
        }
        if let Some(desc) = input.description {
            merged.insert("description".into(), json!(desc));
        }
        if let Some(prompt) = input.prompt {
            merged.insert("prompt".into(), json!(prompt));
        }
        if let Some(tools) = input.tools {
            merged.insert("tools".into(), json!(tools));
        }
        if let Some(skills) = input.skills {
            merged.insert("skills".into(), json!(skills));
        }
        if let Some(profile) = input.model_profile {
            merged.insert("modelProfile".into(), json!(profile));
        }
        if let Some(enabled) = input.enabled {
            merged.insert("enabled".into(), json!(enabled));
        }
        merged.insert("id".into(), json!(input.id));
        overrides.insert(input.id.clone(), Value::Object(merged));
        self.put_value("agents", &Value::Object(overrides))?;
        if let Some(enabled) = input.enabled {
            let mut disabled = self.disabled_roles();
            disabled.retain(|r| r != &input.id);
            if !enabled {
                disabled.push(input.id);
            }
            self.put_value("disabledRoles", &json!(disabled))?;
        }
        Ok(self.get())
    }

    pub fn delete_agent(&self, id: &str) -> ApiResult<Value> {
        if id == "main" {
            return Err(ApiError::conflict(
                "STATE_CONFLICT",
                "the main agent cannot be deleted",
            ));
        }
        if self.scenario.roles.contains_key(id) {
            // Hiding a built-in scenario role is a disable, not a destructive delete.
            let mut disabled = self.disabled_roles();
            if !disabled.contains(&id.to_string()) {
                disabled.push(id.to_string());
            }
            self.put_value("disabledRoles", &json!(disabled))?;
        }
        let mut overrides = self.agent_overrides();
        overrides.remove(id);
        self.put_value("agents", &Value::Object(overrides))?;
        Ok(self.get())
    }

    pub fn enabled_roles(&self) -> Vec<String> {
        let disabled = self.disabled_roles();
        let mut roles: Vec<String> = self
            .scenario
            .roles
            .keys()
            .filter(|r| !disabled.contains(r))
            .cloned()
            .collect();
        for (id, saved) in self.agent_overrides() {
            let enabled = saved
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if enabled && !self.scenario.roles.contains_key(&id) {
                roles.push(id);
            }
        }
        roles.sort();
        roles.dedup();
        roles
    }

    pub fn role_tool_map(&self) -> HashMap<String, Vec<String>> {
        self.config.policies.role_tools.clone()
    }

    pub fn default_profile_for_new_task(&self) -> String {
        self.model_profile()
    }
}

fn scan_skills(dir: &std::path::Path) -> Vec<Value> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            let text = std::fs::read_to_string(entry.path().join("SKILL.md")).unwrap_or_default();
            let description = text
                .lines()
                .find(|l| !l.trim().is_empty() && !l.starts_with('#'))
                .unwrap_or("")
                .trim()
                .to_string();
            let name = text
                .lines()
                .find(|l| l.starts_with('#'))
                .map(|l| l.trim_start_matches('#').trim().to_string())
                .unwrap_or_else(|| id.clone());
            out.push(json!({ "id": id, "name": name, "description": description }));
        }
    }
    out
}
