// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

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

}
