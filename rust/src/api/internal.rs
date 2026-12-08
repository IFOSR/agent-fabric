// Split from `api.rs` by resource (F-16).
use super::*;

pub(super) async fn internal_health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

pub(super) async fn internal_renew(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let result = crate::real::renew(&state, &headers)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

pub(super) async fn internal_tool(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tool_name): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let identity = crate::real::authenticate(&state, &headers)?;
    let args = body.get("args").cloned().unwrap_or_else(|| json!({}));
    let tool_call_id = body["toolCallId"].as_str().unwrap_or("");
    let result = crate::real::handle_tool(&state, identity, &tool_name, args, tool_call_id).await?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

pub(super) async fn internal_request_observation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let identity = crate::real::authenticate(&state, &headers)?;
    let result = crate::real::record_request_observation(&state, &identity, &body)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

pub(super) async fn internal_compaction(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(phase): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let identity = crate::real::authenticate(&state, &headers)?;
    let result = if phase == "summary" {
        crate::real::compaction_summary(&state, &identity, &body)?
    } else {
        crate::real::record_compaction_event(&state, &identity, &phase, &body)?
    };
    Ok(Json(json!({ "ok": true, "result": result })))
}

pub(super) async fn internal_budget_guard(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let identity = crate::real::authenticate(&state, &headers)?;
    let result = crate::real::record_compaction_event(&state, &identity, "boundary", &body)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

pub(super) async fn health(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let tasks: i64 = state
        .db
        .read(|c| c.query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0)))?;
    let executions: i64 = state
        .db
        .read(|c| c.query_row("SELECT COUNT(*) FROM executions", [], |row| row.get(0)))?;
    Ok(Json(
        json!({ "ok": true, "tasks": tasks, "executions": executions, "engine": "rust" }),
    ))
}

pub(super) async fn meta(State(state): State<AppState>) -> Json<Value> {
    let active = state.settings.model_profile();
    // Read the cached probe: spawning `pi --version` on every meta request
    // would fork a process per poll and hang when the binary is unresponsive.
    let pi_probe = state.pi_probe();
    let pi_available = pi_probe["installed"].as_bool().unwrap_or(false);
    let profile = state.settings.profile(&active);
    let readiness = state.scenarios.readiness().ok();
    let effective = state.scenarios.current_effective().ok().flatten();
    let scenario = effective.as_ref().map(|scenario| {
        json!({
            "id": scenario.scenario_id,
            "version": format!("rev-{}", scenario.revision_id.trim_start_matches("rev_")),
            "digest": scenario.digest,
            "revisionId": scenario.revision_id,
            "business": scenario.business,
            "roles": scenario.roles.iter().filter(|(id, _)| !id.starts_with("af-")).map(|(id, role)| json!({
                "id": id,
                "name": role.name,
                "enabled": role.enabled,
                "tools": role.tools,
            })).collect::<Vec<_>>(),
            "approvalRequired": state.config.policies.approval_required,
            "limits": { "maxParallelChildren": state.config.policies.limits.max_parallel_children },
            "gaps": scenario.gaps,
        })
    });
    Json(json!({
        "implementation": crate::composition::implementation(),
        "projectId": state.config.project_id,
        "scenario": scenario,
        "agentDisplayColors": state.settings.agent_display_colors(),
        "readiness": readiness.as_ref().map(|r| json!({
            "state": r.state,
            "model": r.model,
            "reasons": r.reasons,
            "canCreateBusinessTask": r.can_create_business_task,
        })),
        "piInstalled": pi_available,
        "piVersion": pi_probe["version"],
        "piCommand": state.config.pi.command,
        "runtime": state.config.runtime.backend,
        "model": {
            "profile": active,
            "provider": profile.as_ref().and_then(|p| p["provider"].as_str()),
            "name": profile.as_ref().and_then(|p| p["name"].as_str()),
            "maxTokens": profile.as_ref().and_then(|p| p["maxTokens"].as_i64()),
            "credentialSource": "pi-host",
        },
        "limits": {
            "maxParallelChildren": state.config.policies.limits.max_parallel_children,
            "maxModelCalls": Value::Null,
            "maxModelTokens": Value::Null,
            "maxToolCallsPerExecution": Value::Null,
        },
        "devLogin": state.config.auth.allow_dev_login,
        "users": if state.config.auth.allow_dev_login {
            state.config.users.iter().map(|u| json!({ "id": u.id, "name": u.name, "permissions": u.permissions })).collect::<Vec<_>>()
        } else {
            vec![]
        },
    }))
}
