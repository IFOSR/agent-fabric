use crate::auth::{
    check_origin, create_session_token, hash_password, local_user_permissions, new_password_salt,
    permissions_for, session_user_id, verify_password,
};
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::error::{ApiError, ApiResult};
use crate::materials;
use crate::models::{
    Actor, AgentInput, AnswerInput, CreateTaskInput, MessageInput, SettingsUpdateInput, User,
};
use crate::runtime::{self, AppState};
use crate::scenario::digest_text;
use crate::snapshot::build_snapshot;
use axum::body::Body;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::Stream;
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use tower_http::services::{ServeDir, ServeFile};

fn require_user(state: &AppState, headers: &HeaderMap) -> ApiResult<User> {
    let user_id = session_user_id(&state.config, headers).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "login required",
        )
    })?;
    if let Some(user) = state.config.users.iter().find(|u| u.id == user_id) {
        return Ok(User {
            id: user.id.clone(),
            name: user.name.clone(),
            permissions: user.permissions.clone(),
        });
    }
    let local = state.db.read(|conn| {
        conn.query_row(
            "SELECT id, display_name FROM local_users WHERE id=?",
            params![user_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
    })?;
    local
        .map(|(id, name)| User {
            id,
            name,
            permissions: local_user_permissions(&state.config),
        })
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                "UNAUTHENTICATED",
                "session user no longer exists",
            )
        })
}

fn ensure_origin(headers: &HeaderMap) -> ApiResult<()> {
    if check_origin(headers) {
        Ok(())
    } else {
        Err(ApiError::forbidden("cross-origin write rejected"))
    }
}

fn require_task_perm(
    state: &AppState,
    user: &User,
    task_id: &str,
    permission: &str,
) -> ApiResult<Vec<String>> {
    if crate::deletion::retry_owner(&state.db, task_id)?.is_some() {
        return Err(ApiError::not_found("task not found"));
    }
    let Some(task) = state.db.get_task(task_id)? else {
        return Err(ApiError::not_found("task not found"));
    };
    if task["kind"].as_str() == Some("scenario_builder") {
        // The internal maintenance task is exposed only through the scenario
        // workspace API, never as a business task.
        return Err(ApiError::not_found("task not found"));
    }
    let perms = permissions_for(&state.db, user, task_id);
    if !perms.iter().any(|p| p == permission)
        && !(permission == "view" && perms.iter().any(|p| p == "audit"))
    {
        return Err(ApiError::forbidden("no access to this task"));
    }
    Ok(perms)
}

fn snapshot_for(state: &AppState, user: &User, task_id: &str) -> ApiResult<Value> {
    let perms = require_task_perm(state, user, task_id, "view")?;
    Ok(build_snapshot(&state.db, task_id, &user.id, perms)?)
}

fn json_response(value: Value) -> Response {
    Json(value).into_response()
}

/* ------------------------------------------------------------------ *
 * meta / session / settings
 * ------------------------------------------------------------------ */

async fn internal_health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn internal_renew(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let result = crate::real::renew(&state, &headers)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

async fn internal_tool(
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

async fn internal_request_observation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let identity = crate::real::authenticate(&state, &headers)?;
    let result = crate::real::record_request_observation(&state, &identity, &body)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

async fn internal_compaction(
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

async fn internal_budget_guard(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let identity = crate::real::authenticate(&state, &headers)?;
    let result = crate::real::record_compaction_event(&state, &identity, "boundary", &body)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

async fn health(State(state): State<AppState>) -> ApiResult<Json<Value>> {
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

async fn meta(State(state): State<AppState>) -> Json<Value> {
    let active = state.settings.model_profile();
    let pi_available = std::process::Command::new(&state.config.pi.command)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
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

#[derive(Deserialize, Default)]
struct IncludeHidden {
    #[serde(rename = "includeHidden", default)]
    include_hidden: Option<String>,
}

async fn session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<IncludeHidden>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    let include_hidden = q.include_hidden.as_deref() == Some("1");
    let rows = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT t.*, EXISTS(SELECT 1 FROM hidden_tasks h WHERE h.task_id=t.id AND h.subject_id=?) AS hidden
               FROM tasks t
              WHERE EXISTS(SELECT 1 FROM task_access ta WHERE ta.task_id=t.id AND ta.subject_id=?)
                AND COALESCE(t.kind,'business')='business'
                AND NOT EXISTS(SELECT 1 FROM deleted_tasks d WHERE d.task_id=t.id)
                AND (?=1 OR NOT EXISTS(SELECT 1 FROM hidden_tasks h WHERE h.task_id=t.id AND h.subject_id=?))
              ORDER BY t.updated_at DESC LIMIT 200",
            params![user.id, user.id, if include_hidden { 1 } else { 0 }, user.id],
        )
    })?;
    let tasks: Vec<Value> = rows
        .into_iter()
        .map(|t| {
            json!({
                "id": t["id"],
                "title": t["title"],
                "status": t["status"],
                "createdAt": t["created_at"],
                "updatedAt": t["updated_at"],
                "ownerId": t["owner_id"],
                "scenarioId": t["scenario_id"],
                "hidden": t["hidden"].as_i64().unwrap_or(0) != 0,
            })
        })
        .collect();
    Ok(Json(json!({
        "user": { "id": user.id, "name": user.name, "permissions": user.permissions },
        "tasks": tasks,
    })))
}

#[derive(Deserialize)]
struct LoginInput {
    #[serde(rename = "userId", default)]
    user_id: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

fn session_response(
    state: &AppState,
    user_id: &str,
    name: &str,
    permissions: &[String],
) -> Response {
    let token = create_session_token(&state.config, user_id);
    let cookie = format!(
        "af_session={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        token, state.config.auth.session_ttl_seconds
    );
    let body = json!({ "user": { "id": user_id, "name": name, "permissions": permissions } });
    let mut response = json_response(body);
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie
            .parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("")),
    );
    response
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<LoginInput>,
) -> ApiResult<Response> {
    ensure_origin(&headers)?;
    if let Some(user_id) = body.user_id.as_deref().filter(|v| !v.is_empty()) {
        if !state.config.auth.allow_dev_login {
            return Err(ApiError::forbidden("demo login is disabled"));
        }
        let user = state
            .config
            .users
            .iter()
            .find(|u| u.id == user_id)
            .ok_or_else(|| ApiError::not_found("unknown user"))?;
        return Ok(session_response(
            &state,
            &user.id,
            &user.name,
            &user.permissions,
        ));
    }
    let username = body.username.unwrap_or_default().trim().to_lowercase();
    let password = body.password.unwrap_or_default();
    if username.is_empty() || password.is_empty() {
        return Err(ApiError::bad_request("username and password are required"));
    }
    let row = state.db.read(|conn| {
        conn.query_row(
            "SELECT id, display_name, password_salt, password_hash FROM local_users WHERE username=?",
            params![username],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
    })?;
    let Some((id, name, salt, expected)) = row else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "INVALID_CREDENTIALS",
            "用户名或密码不正确",
        ));
    };
    if !verify_password(&password, &salt, &expected) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "INVALID_CREDENTIALS",
            "用户名或密码不正确",
        ));
    }
    let permissions = local_user_permissions(&state.config);
    Ok(session_response(&state, &id, &name, &permissions))
}

#[derive(Deserialize)]
struct RegisterInput {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    name: String,
}

async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RegisterInput>,
) -> ApiResult<Response> {
    ensure_origin(&headers)?;
    let username = body.username.trim().to_lowercase();
    let password = body.password;
    let name = body.name.trim().to_string();
    if username.len() < 2 || username.len() > 64 {
        return Err(ApiError::bad_request("用户名长度需要为 2-64 个字符"));
    }
    if !username
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return Err(ApiError::bad_request(
            "用户名只能包含字母、数字、下划线、连字符和点",
        ));
    }
    if password.chars().count() < 6 {
        return Err(ApiError::bad_request("密码至少需要 6 个字符"));
    }
    let name = if name.is_empty() {
        username.clone()
    } else {
        name
    };
    if name.chars().count() > 40 {
        return Err(ApiError::bad_request("显示名称不能超过 40 个字符"));
    }
    let id = new_id("user");
    let salt = new_password_salt();
    let hash = hash_password(&password, &salt);
    let created_at = now_iso();
    let permissions = local_user_permissions(&state.config);
    let result = state.db.write(|tx| {
        let local_count: i64 =
            tx.tx
                .query_row("SELECT COUNT(*) FROM local_users", [], |row| row.get(0))?;
        tx.tx.execute(
            "INSERT INTO local_users (id,username,display_name,password_salt,password_hash,created_at) VALUES (?,?,?,?,?,?)",
            params![id, username, name, salt, hash, created_at],
        )?;
        // The first local account adopts tasks that predate local registration
        // (demo or legacy work). Later accounts start isolated and only see tasks
        // they create or are explicitly granted.
        if local_count == 0 {
            let task_ids: Vec<String> = {
                let mut stmt = tx
                    .tx
                    .prepare("SELECT id FROM tasks WHERE COALESCE(kind,'business')='business'")?;
                let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for task_id in task_ids {
                for permission in &permissions {
                    tx.tx.execute(
                        "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                        params![task_id, id, permission],
                    )?;
                }
            }
        }
        Ok(())
    });
    if let Err(err) = result {
        let message = err.to_string();
        if message.contains("UNIQUE constraint failed") {
            return Err(ApiError::conflict("USERNAME_TAKEN", "这个用户名已经被注册"));
        }
        return Err(ApiError::from(err));
    }
    Ok(session_response(&state, &id, &name, &permissions))
}

async fn logout(headers: HeaderMap) -> ApiResult<Response> {
    ensure_origin(&headers)?;
    let mut response = json_response(json!({ "ok": true }));
    response.headers_mut().insert(
        header::SET_COOKIE,
        header::HeaderValue::from_static("af_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    );
    Ok(response)
}

async fn get_settings(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let _user = require_user(&state, &headers)?;
    Ok(Json(state.settings.get()))
}

async fn put_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SettingsUpdateInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(
        state
            .settings
            .update(body.model_profile, body.disabled_roles)?,
    ))
}

#[derive(Deserialize)]
struct ProviderInput {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "baseUrl", default)]
    base_url: Option<String>,
    #[serde(rename = "apiKey", default)]
    api_key: Option<String>,
    #[serde(default)]
    api: Option<String>,
    #[serde(default)]
    models: Vec<String>,
}

async fn add_provider(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ProviderInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.add_provider(
        body.id,
        body.name,
        body.base_url,
        body.api_key,
        body.api,
        body.models,
    )?))
}

#[derive(Deserialize)]
struct DiscoverInput {
    #[serde(rename = "baseUrl", default)]
    base_url: String,
    #[serde(rename = "apiKey", default)]
    api_key: String,
    #[serde(default)]
    api: Option<String>,
    #[serde(rename = "providerId", default)]
    provider_id: Option<String>,
}

fn normalize_model_list(value: &Value) -> Vec<Value> {
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    let mut models: Vec<Value> = Vec::new();
    for item in items.into_iter().flatten() {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .or_else(|| item.as_str())
            .unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let name = item
            .get("display_name")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .unwrap_or(id);
        models.push(json!({ "id": id, "name": name }));
    }
    models.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    models.dedup_by(|a, b| a["id"] == b["id"]);
    models
}

async fn discover_models(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DiscoverInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    let saved = body
        .provider_id
        .as_deref()
        .and_then(|id| state.settings.provider(id));
    let base = if body.base_url.trim().is_empty() {
        saved
            .as_ref()
            .and_then(|p| p["baseUrl"].as_str())
            .unwrap_or("")
            .to_string()
    } else {
        body.base_url.trim().to_string()
    }
    .trim_end_matches('/')
    .to_string();
    if base.is_empty() {
        return Err(ApiError::bad_request("baseUrl is required"));
    }
    let api = body
        .api
        .or_else(|| {
            saved
                .as_ref()
                .and_then(|p| p["api"].as_str())
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| "openai-completions".into());
    let key = if body.api_key.trim().is_empty() {
        saved
            .as_ref()
            .and_then(|p| p["apiKey"].as_str())
            .unwrap_or("")
            .to_string()
    } else {
        body.api_key.trim().to_string()
    };
    let candidates = if base.ends_with("/models") {
        vec![base.clone()]
    } else if base.ends_with("/v1") {
        vec![format!("{}/models", base)]
    } else {
        vec![format!("{}/models", base), format!("{}/v1/models", base)]
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let mut last_error = String::new();
        for url in candidates {
            let mut request = client.get(&url);
            if !key.is_empty() {
                if api.contains("anthropic") {
                    request = request
                        .header("x-api-key", &key)
                        .header("anthropic-version", "2023-06-01");
                } else {
                    request = request.header("authorization", format!("Bearer {}", key));
                }
            }
            match request.send() {
                Ok(response) if response.status().is_success() => {
                    let text = response.text().unwrap_or_default();
                    let value: Value = serde_json::from_str(&text)
                        .map_err(|e| format!("模型列表不是合法 JSON: {}", e))?;
                    let models = normalize_model_list(&value);
                    if models.is_empty() {
                        last_error = "服务返回了空模型列表".into();
                    } else {
                        return Ok(models);
                    }
                }
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().unwrap_or_default();
                    last_error = format!(
                        "HTTP {}: {}",
                        status,
                        text.chars().take(180).collect::<String>()
                    );
                }
                Err(err) => last_error = err.to_string(),
            }
        }
        Err(if last_error.is_empty() {
            "无法获取模型列表".into()
        } else {
            last_error
        })
    })
    .await
    .map_err(|e| ApiError::internal(format!("模型列表请求失败: {}", e)))?;
    let models = result.map_err(ApiError::bad_request)?;
    Ok(Json(json!({ "models": models })))
}

async fn update_provider(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ProviderInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    let existing = state
        .settings
        .provider(&id)
        .ok_or_else(|| ApiError::not_found("provider not found"))?;
    Ok(Json(
        state.settings.update_provider(
            &id,
            if body.name.trim().is_empty() {
                existing["name"].as_str().unwrap_or(&id).to_string()
            } else {
                body.name
            },
            body.base_url
                .unwrap_or_else(|| existing["baseUrl"].as_str().unwrap_or("").to_string()),
            body.api.unwrap_or_else(|| {
                existing["api"]
                    .as_str()
                    .unwrap_or("openai-completions")
                    .to_string()
            }),
            body.api_key,
        )?,
    ))
}

async fn delete_provider(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.delete_provider(&id)?))
}

#[derive(Deserialize)]
struct ProfileInput {
    #[serde(default)]
    id: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "maxTokens", default)]
    max_tokens: Option<u32>,
    #[serde(rename = "contextWindow", default)]
    context_window: Option<u32>,
}

async fn add_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ProfileInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.add_profile(
        body.id,
        body.provider,
        body.name,
        body.max_tokens,
        body.context_window,
    )?))
}

#[derive(Deserialize)]
struct ProfileUpdateInput {
    #[serde(default)]
    name: String,
    #[serde(rename = "maxTokens", default)]
    max_tokens: Option<u32>,
    #[serde(rename = "contextWindow", default)]
    context_window: Option<u32>,
}

async fn update_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ProfileUpdateInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    let existing = state
        .settings
        .profile(&id)
        .ok_or_else(|| ApiError::not_found("model profile not found"))?;
    let name = if body.name.trim().is_empty() {
        existing["name"].as_str().unwrap_or("").to_string()
    } else {
        body.name
    };
    Ok(Json(state.settings.update_profile(
        &id,
        name,
        body.max_tokens,
        body.context_window,
    )?))
}

async fn delete_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.delete_profile(&id)?))
}

async fn create_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<AgentInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    if body.id.trim().is_empty() {
        return Err(ApiError::bad_request("agent id is required"));
    }
    body.enabled = Some(body.enabled.unwrap_or(true));
    Ok(Json(state.settings.save_agent(&user.id, body, true)?))
}

async fn update_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(mut body): Json<AgentInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    body.id = id;
    Ok(Json(state.settings.save_agent(&user.id, body, false)?))
}

#[derive(Deserialize)]
struct AgentDisplayColorInput {
    color: Value,
}

async fn update_agent_display_color(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AgentDisplayColorInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    let color = match &body.color {
        Value::Null => None,
        Value::String(color) => Some(color.as_str()),
        _ => return Err(ApiError::bad_request("请选择预设的 Agent 显示颜色")),
    };
    Ok(Json(state.settings.set_agent_display_color(&id, color)?))
}

async fn delete_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.delete_agent(&user.id, &id)?))
}

/* ------------------------------------------------------------------ *
 * tasks
 * ------------------------------------------------------------------ */

fn task_create_idempotent(
    db: &Db,
    scope: &str,
    key: &str,
    request_hash: &str,
) -> ApiResult<Option<Value>> {
    let row = db.read(|c| {
        get_json(
            c,
            "SELECT request_hash, response FROM idempotency_keys WHERE scope=? AND key=?",
            params![scope, key],
        )
    })?;
    match row {
        None => Ok(None),
        Some(row) => {
            if row["request_hash"].as_str() != Some(request_hash) {
                return Err(ApiError::conflict(
                    "IDEMPOTENCY_CONFLICT",
                    "idempotency key was reused with a different request",
                ));
            }
            Ok(row["response"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok()))
        }
    }
}

async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateTaskInput>,
) -> ApiResult<Response> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if !user.has("task:create") {
        return Err(ApiError::forbidden(
            "missing project permission: task:create",
        ));
    }
    if let Some(source_task_id) = body.rerun_of_task_id.as_deref() {
        require_task_perm(&state, &user, source_task_id, "view")?;
    }
    let readiness = state.scenarios.readiness()?;
    let historical_revision = body.scenario_revision_id.is_some();
    let can_run_selected_revision = matches!(
        readiness.model["state"].as_str(),
        Some("VERIFIED") | Some("DEPLOYMENT")
    );
    if (historical_revision && !can_run_selected_revision)
        || (!historical_revision && !readiness.can_create_business_task)
    {
        let (code, message) = match readiness.model["state"].as_str() {
            Some("UNVERIFIED") => (
                "MODEL_NOT_VERIFIED",
                "模型服务已登记但未完成真实调用验证；请先在设置 → 服务与模型中验证",
            ),
            Some("NOT_CONFIGURED") => (
                "MODEL_NOT_CONFIGURED",
                "请先在设置中配置并验证可调用的模型，再创建业务任务",
            ),
            _ => (
                "SCENARIO_NOT_READY",
                "业务场景尚未通过校验；请在设置 → 业务场景中修订知识与规则、重新校验并保存",
            ),
        };
        return Err(ApiError::conflict(code, message).with_details(json!({
            "readiness": readiness.state,
            "model": readiness.model,
            "reasons": readiness.reasons,
        })));
    }
    let mut effective = if let Some(revision_id) = body.scenario_revision_id.as_deref() {
        (*state.scenarios.validated_revision_for_task(revision_id)?).clone()
    } else {
        (*state
            .scenarios
            .current_effective()?
            .ok_or_else(|| ApiError::conflict("SCENARIO_NOT_READY", "尚未有生效的业务场景版本"))?)
        .clone()
    };
    // Project-default models are resolved at task creation; role-specific
    // models stay frozen. Existing tasks never read a newer global default.
    if !historical_revision {
        if let Some(project_model) = state.scenarios.resolve_project_model() {
            for role in effective.roles.values_mut() {
                if role
                    .model
                    .as_ref()
                    .map(|m| m.source == "project")
                    .unwrap_or(true)
                {
                    role.model = Some(project_model.clone());
                }
            }
        }
    }
    let effective = std::sync::Arc::new(effective);
    let title = if body.title.trim().is_empty() {
        format!(
            "{}任务",
            if effective.business.name.trim().is_empty() {
                "业务"
            } else {
                &effective.business.name
            }
        )
    } else {
        body.title
    };
    let goal = if body.goal.trim().is_empty() {
        "用户将在对话中说明任务需求。".to_string()
    } else {
        body.goal
    };
    let request_hash = digest_text(&format!(
        "{}:{}:{}:{}",
        title,
        goal,
        body.scenario_revision_id.as_deref().unwrap_or("current"),
        body.rerun_of_task_id.as_deref().unwrap_or("")
    ));
    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    if let Some(key) = &idempotency_key {
        if let Some(existing) = task_create_idempotent(
            &state.db,
            &format!("create-task:{}", user.id),
            key,
            &request_hash,
        )? {
            return Ok((StatusCode::CREATED, Json(existing)).into_response());
        }
    }
    let task_id = new_id("task");
    state.task_fs.prepare_task_dirs(&task_id)?;
    let (snapshot_id, snapshot_rel) = state
        .scenarios
        .materialize_task_snapshot(&effective, &state.task_fs.task_dir(&task_id))?;
    let main_tools = effective
        .enabled_role("main")
        .map(|r| r.tools.clone())
        .unwrap_or_default();
    let session_id = new_id("sess");
    let execution_id = new_id("exec");
    let model_profile = effective
        .roles
        .get("main")
        .and_then(|r| r.model.as_ref())
        .map(|m| m.profile_id.clone())
        .or_else(|| Some(state.settings.default_profile_for_new_task()));
    let manifest = serde_json::to_string(&effective.snapshot_manifest())?;
    let (delivery_flow, delivery_flow_source) =
        crate::real::delivery_flow_for_effective(&state, effective.as_ref())?;
    let effective_override = serde_json::to_string(effective.as_ref())?;
    let revision_id = effective.revision_id.clone();
    let scenario_id = effective.scenario_id.clone();
    let scenario_digest = effective.digest.clone();
    let effective_digest = {
        let text = serde_json::to_string(effective.as_ref())?;
        crate::scenario::digest_text(&text)
    };
    let scenario_version = format!("rev-{}", revision_id.trim_start_matches("rev_"));
    let now = now_iso();
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT OR IGNORE INTO scenario_snapshots
              (id,scenario_id,version,digest,manifest,root_rel_dir,created_at,schema_version,effective_digest,revision_id)
             VALUES (?,?,?,?,?,?,?,?,?,?)",
            params![
                snapshot_id,
                scenario_id,
                scenario_version,
                scenario_digest,
                manifest,
                snapshot_rel,
                now,
                1,
                effective_digest,
                revision_id
            ],
        )?;
        tx.tx.execute(
            "INSERT INTO tasks
              (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,kind,scenario_revision_id,effective_config,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at,contract_flow,delivery_flow,delivery_flow_source)
             VALUES (?,?,?,?, 'CREATED', ?,?,'business',?,?,1,0,0,0,0,?, '{}', ?,?, 'contract', ?, ?)",
            params![
                task_id,
                title,
                goal,
                user.id,
                scenario_id,
                snapshot_id,
                revision_id,
                effective_override,
                model_profile,
                now,
                now,
                delivery_flow,
                delivery_flow_source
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
             VALUES (?,?,?,NULL, 'main', 'CREATED','IDLE','PRESENT',1,NULL,NULL,NULL,?,?,?)",
            params![
                execution_id,
                task_id,
                session_id,
                serde_json::to_string(&main_tools)?,
                now,
                now
            ],
        )?;
        for permission in &state.config.policies.grant_creator_permissions {
            tx.tx.execute(
                "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                params![task_id, user.id, permission],
            )?;
        }
        tx.audit(
            &task_id,
            None,
            Actor::user(&user.id),
            "task.created",
            json!({
                "title": title,
                "goal": goal,
                "scenarioId": scenario_id,
                "scenarioVersion": scenario_version,
                "scenarioDigest": scenario_digest,
                "scenarioRevisionId": revision_id,
                "scenarioSnapshotId": snapshot_id,
                "rerunOfTaskId": body.rerun_of_task_id,
                "implementation": crate::composition::implementation(),
            }),
        )?;
        tx.audit(
            &task_id,
            Some(&execution_id),
            Actor::af(),
            "execution.created",
            json!({ "role": "main", "generation": 1, "allowedTools": main_tools }),
        )?;
        tx.audit(
            &task_id,
            None,
            Actor::af(),
            "permission.granted",
            json!({ "subjectId": user.id, "permissions": state.config.policies.grant_creator_permissions }),
        )?;
        Ok(())
    })?;
    let snapshot = build_snapshot(
        &state.db,
        &task_id,
        &user.id,
        permissions_for(&state.db, &user, &task_id),
    )?;
    if let Some(key) = &idempotency_key {
        let _ = state.db.write(|tx| {
            tx.tx.execute(
                "INSERT OR REPLACE INTO idempotency_keys (scope,key,request_hash,response,created_at) VALUES (?,?,?,?,?)",
                params![
                    format!("create-task:{}", user.id),
                    key,
                    request_hash,
                    serde_json::to_string(&snapshot)?,
                    now_iso()
                ],
            )?;
            Ok(())
        });
    }
    Ok((StatusCode::CREATED, Json(snapshot)).into_response())
}

async fn get_task_thinking(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let ids: Vec<String> = query
        .get("ids")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(400)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Ok(Json(json!({ "items": {} })));
    }
    let items = tokio::task::spawn_blocking(move || -> anyhow::Result<serde_json::Map<String, Value>> {
        let conn = state.db.read_conn();
        let rows = crate::db::get_all_json(
            &conn,
            "SELECT id, thinking FROM messages
              WHERE task_id=? AND id IN (SELECT value FROM json_each(?))",
            params![task_id, serde_json::to_string(&ids)?],
        )?;
        let mut map = serde_json::Map::new();
        for row in rows {
            if let Some(id) = row["id"].as_str() {
                map.insert(id.to_string(), row["thinking"].clone());
            }
        }
        Ok(map)
    })
    .await
    .map_err(|error| ApiError::internal(format!("读取思考过程失败：{error}")))??;
    Ok(Json(json!({ "items": items })))
}

async fn get_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    let perms = require_task_perm(&state, &user, &task_id, "view")?;
    use crate::snapshot::TaskViewScope;
    let scope = match query.get("view").map(String::as_str) {
        Some("chat") => TaskViewScope::Chat,
        Some("summary") => TaskViewScope::Summary,
        Some("run") => TaskViewScope::Graph,
        Some("detail") => TaskViewScope::Detail,
        _ => TaskViewScope::Full,
    };
    let snapshot = tokio::task::spawn_blocking(move || {
        crate::snapshot::build_task_view_for_scope(&state.db, &task_id, &user.id, perms, scope)
    }).await.map_err(|error| ApiError::internal(format!("读取任务失败：{error}")))??;
    Ok(Json(snapshot))
}

async fn delivery_overview(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
    Query(query): Query<HashMap<String,String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let value = tokio::task::spawn_blocking(move || {
        let mut value = crate::delivery_view::overview(&state.db, &task_id, query.get("version").map(String::as_str))?;
        if let Some(actor) = value["selected"]["confirmedBy"]["actorId"].as_str().map(str::to_string) {
            value["selected"]["confirmedBy"]["name"] = json!(state.config.users.iter().find(|u|u.id==actor).map(|u|u.name.as_str()).unwrap_or("任务复核人"));
        }
        Ok::<_,anyhow::Error>(value)
    })
        .await.map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|e| if e.to_string().contains("版本不存在") { ApiError::not_found("交付版本不存在") } else { ApiError::internal(e.to_string()) })?;
    Ok(Json(value))
}

async fn execution_history(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
    Query(query): Query<HashMap<String,String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let version = query.get("version").map(|v|v.parse::<i64>().ok().filter(|v|*v>0)
        .ok_or_else(||ApiError::bad_request("请选择有效的执行记录"))).transpose()?;
    let value = tokio::task::spawn_blocking(move || match version {
        Some(version) => crate::execution_history::graph(&state.db,&task_id,version),
        None => crate::execution_history::index(&state.db,&task_id),
    }).await.map_err(|e|ApiError::internal(e.to_string()))?
        .map_err(|e|if e.to_string().contains("不存在"){ApiError::not_found("执行记录不存在")}else{ApiError::internal(e.to_string())})?;
    Ok(Json(value))
}

async fn delivery_basis(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
    Query(query): Query<HashMap<String,String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let version = query.get("version").cloned().ok_or_else(|| ApiError::not_found("请选择交付版本"))?;
    let section = query.get("section").and_then(|s|s.parse::<usize>().ok()).ok_or_else(|| ApiError::not_found("请选择本版章节"))?;
    let value = tokio::task::spawn_blocking(move || crate::delivery_view::basis(&state.db, &task_id, &version, section))
        .await.map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|e| if e.to_string().contains("版本不存在") || e.to_string().contains("本版没有") { ApiError::not_found("本版没有该交付或章节") } else { ApiError::internal(e.to_string()) })?;
    Ok(Json(value))
}

async fn result_preview(
    State(state): State<AppState>, headers: HeaderMap,
    Path((task_id, result_id)): Path<(String,String)>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state,&headers)?;
    require_task_perm(&state,&user,&task_id,"view")?;
    let exists: bool = state.db.read(|conn| conn.query_row("SELECT EXISTS(SELECT 1 FROM execution_results WHERE task_id=? AND id=?)",params![task_id,result_id],|row|row.get(0)))?;
    if !exists { return Err(ApiError::new(StatusCode::NOT_FOUND,"RESULT_NOT_FOUND","本任务没有该成果")); }
    let value = tokio::task::spawn_blocking(move || crate::real::preview_result(&state,&task_id,&result_id))
        .await.map_err(|error| ApiError::internal(format!("读取成果失败：{error}")))??;
    Ok(Json(value))
}

fn resolve_mention(state: &AppState, task_id: &str, content: &str) -> Option<String> {
    let trimmed = content.trim_start();
    let rest = trimmed.strip_prefix('@')?;
    let mut candidates: Vec<(String, String)> = vec![("main".into(), "主 Agent".into())];
    if let Ok(Some(effective)) = state.scenarios.for_task(task_id) {
        for (id, role) in &effective.roles {
            if !role.enabled || id.starts_with("af-") {
                continue;
            }
            candidates.push((id.clone(), role.name.clone()));
            candidates.push((id.clone(), role.name.replace(' ', "")));
            candidates.push((id.clone(), id.clone()));
        }
    }
    candidates.sort_by(|a, b| b.1.chars().count().cmp(&a.1.chars().count()));
    for (id, label) in candidates {
        if rest.starts_with(&label)
            && rest[label.len()..]
                .chars()
                .next()
                .map(|c| c.is_whitespace())
                .unwrap_or(true)
        {
            return Some(id);
        }
    }
    None
}

async fn add_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<MessageInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if body.content.trim().is_empty() {
        return Err(ApiError::bad_request("content is required"));
    }
    require_task_perm(&state, &user, &task_id, "operate")?;
    let task = state
        .db
        .get_task(&task_id)?
        .ok_or_else(|| ApiError::not_found("task not found"))?;
    if matches!(
        task["status"].as_str().unwrap_or(""),
        "STOPPED" | "STOPPING"
    ) {
        return Err(ApiError::conflict("STOPPED", "task is stopped"));
    }
    let requested_target = body
        .target_role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| resolve_mention(&state, &task_id, &body.content));
    let mut target_role = requested_target.unwrap_or_else(|| "main".into());
    let target_execution: Option<String> = if target_role == "main" {
        None
    } else {
        state.db.read(|c| {
            get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id, target_role],
            )
        })?.and_then(|row| row["id"].as_str().map(ToString::to_string))
    };
    if target_execution.is_none() {
        // A mention without an existing execution falls back to the main Agent.
        target_role = "main".into();
    }
    let main_execution: String = state.db.read(|c| {
        c.query_row(
            "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![task_id],
            |row| row.get(0),
        )
    })?;
    let message_execution = target_execution.unwrap_or_else(|| main_execution.clone());
    let session_id: String = state.db.read(|c| {
        c.query_row(
            "SELECT session_id FROM executions WHERE id=?",
            params![message_execution],
            |row| row.get(0),
        )
    })?;
    let message_id = new_id("msg");
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,client_message_id,created_at)
             VALUES (?,?,?,?, 'user','user',?,?,?)",
            params![
                message_id,
                task_id,
                session_id,
                message_execution,
                body.content,
                body.client_message_id,
                now_iso()
            ],
        )?;
        tx.tx.execute(
            "UPDATE tasks SET goal=CASE WHEN goal='' OR goal='用户将在对话中说明任务需求。' THEN ? ELSE goal END,
                status=CASE WHEN status IN ('CREATED','NEEDS_ATTENTION') OR (?='main' AND status IN ('DELIVERED','REVIEWING')) THEN 'ACTIVE' ELSE status END,
                updated_at=? WHERE id=?",
            params![body.content, target_role, now_iso(), task_id],
        )?;
        tx.audit(
            &task_id,
            Some(&message_execution),
            Actor::user(&user.id),
            "message.user",
            json!({ "messageId": message_id, "chars": body.content.chars().count(), "targetRole": target_role }),
        )?;
        Ok(())
    })?;
    runtime::handle_user_message_with_target(&state, &task_id, &body.content, Some(&target_role))?;
    let cursor = state
        .db
        .get_task(&task_id)?
        .map(|t| t["event_seq"].as_i64().unwrap_or(0))
        .unwrap_or(0);
    Ok(Json(json!({ "messageId": message_id, "cursor": cursor })))
}

#[derive(Deserialize)]
struct ReworkInput {
    #[serde(default)]
    content: Option<String>,
}

async fn rework_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<ReworkInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    let task = state
        .db
        .get_task(&task_id)?
        .ok_or_else(|| ApiError::not_found("task not found"))?;
    if matches!(
        task["status"].as_str().unwrap_or(""),
        "STOPPED" | "STOPPING"
    ) {
        return Err(ApiError::conflict("STOPPED", "task is stopped"));
    }
    let result =
        crate::real::force_rework(&state, &task_id, body.content).map_err(ApiError::from)?;
    Ok(Json(result))
}

async fn materials_overview(State(state):State<AppState>,headers:HeaderMap,Path(task):Path<String>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user(&state,&headers)?;require_task_perm(&state,&user,&task,"view")?;
    let offset=q.get("offset").map(|v|v.parse::<i64>().ok().filter(|v|*v>=0).ok_or_else(||ApiError::bad_request("分页位置无效"))).transpose()?.unwrap_or(0);
    let filter=crate::materials_view::Filter{search:q.get("search").cloned().unwrap_or_default().chars().take(200).collect(),source:q.get("source").cloned().unwrap_or_default(),usage:q.get("usage").cloned().unwrap_or_default(),offset};
    let value=tokio::task::spawn_blocking(move ||crate::materials_view::overview(&state.db,&task,&filter)).await.map_err(|e|ApiError::internal(e.to_string()))??;Ok(Json(value))
}
async fn material_detail(State(state):State<AppState>,headers:HeaderMap,Path((task,artifact)):Path<(String,String)>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user(&state,&headers)?;require_task_perm(&state,&user,&task,"view")?;
    let value=tokio::task::spawn_blocking(move ||crate::materials_view::detail(&state.db,&task,&artifact,q.get("version").map(String::as_str))).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(|e|if e.to_string().contains("没有该"){ApiError::not_found(e.to_string())}else{ApiError::internal(e.to_string())})?;Ok(Json(value))
}

async fn upload_material(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    let mut filename = String::new();
    let mut mime: Option<String> = None;
    let mut bytes: Option<Vec<u8>> = None;
    let mut client_material_id: Option<String> = None;
    let mut origin_url: Option<String> = None;
    let mut doc_type: Option<String> = None;
    let mut target_artifact:Option<String>=None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?
    {
        let name = field.name().unwrap_or("").to_string();
        if name == "file" {
            filename = field.file_name().unwrap_or("material.bin").to_string();
            mime = field.content_type().map(ToString::to_string);
            bytes = Some(
                field
                    .bytes()
                    .await
                    .map_err(|e| ApiError::bad_request(e.to_string()))?
                    .to_vec(),
            );
        } else if name == "clientMaterialId" {
            client_material_id = Some(
                field
                    .text()
                    .await
                    .map_err(|e| ApiError::bad_request(e.to_string()))?,
            );
        } else if name == "originUrl" {
            origin_url = Some(
                field
                    .text()
                    .await
                    .map_err(|e| ApiError::bad_request(e.to_string()))?,
            );
        } else if name == "targetArtifactId" {
            target_artifact=Some(field.text().await.map_err(|e|ApiError::bad_request(e.to_string()))?);
        } else if name == "docType" {
            doc_type = Some(
                field
                    .text()
                    .await
                    .map_err(|e| ApiError::bad_request(e.to_string()))?,
            );
        }
    }
    let bytes = bytes.ok_or_else(|| ApiError::bad_request("multipart file field is required"))?;
    if bytes.len() > state.config.materials.max_file_bytes {
        return Err(ApiError::bad_request("file is too large"));
    }
    let uploaded=tokio::task::spawn_blocking(move || {
        require_task_perm(&state,&user,&task_id,"operate")?;
        materials::upload_target(&state.db,&state.blobs,&task_id,Actor::user(&user.id),&filename,mime.as_deref(),&bytes,client_material_id.as_deref(),origin_url.as_deref(),doc_type.as_deref(),target_artifact.as_deref()).map_err(|e|if e.to_string().contains("用户材料")||e.to_string().contains("仅用户提供"){ApiError::bad_request(e.to_string())}else{ApiError::from(e)})
    }).await.map_err(|e|ApiError::internal(e.to_string()))??;
    Ok(Json(uploaded))
}

async fn answer_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, request_id)): Path<(String, String)>,
    Json(body): Json<AnswerInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    let perms = permissions_for(&state.db, &user, &task_id);
    let request = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM human_requests WHERE id=? AND task_id=?",
            params![request_id, task_id],
        )
    })?;
    let request = request.ok_or_else(|| ApiError::not_found("request not found"))?;
    let kind = request["kind"].as_str().unwrap_or("question");
    if kind == "approval" {
        if !perms.iter().any(|p| p == "approve") {
            return Err(ApiError::forbidden(
                "missing approve permission for this task",
            ));
        }
    } else if !perms.iter().any(|p| p == "answer") {
        return Err(ApiError::forbidden(
            "missing answer permission for this task",
        ));
    }
    if request["status"].as_str() != Some("PENDING") {
        return Err(ApiError::conflict(
            "STATE_CONFLICT",
            "request is no longer pending",
        ));
    }
    let answer = json!({
        "value": body.value,
        "selected": body.selected,
        "decision": body.decision,
        "note": body.note,
    });
    let answered_at = now_iso();
    state.db.write_api(|tx| {
        let changed = tx.tx.execute(
            "UPDATE human_requests SET status='ANSWERED', answer=?, answered_by=?, answered_at=? WHERE id=? AND status='PENDING'",
            params![serde_json::to_string(&answer)?, user.id, answered_at, request_id],
        )?;
        if changed == 0 {
            return Err(ApiError::conflict("STATE_CONFLICT", "request is no longer pending"));
        }
        tx.audit(
            &task_id,
            request["execution_id"].as_str(),
            Actor::user(&user.id),
            "request.answered",
            json!({ "requestId": request_id, "kind": kind, "answer": answer }),
        )?;
        Ok(())
    })?;
    if kind == "approval" {
        if body.decision.as_deref() == Some("approve") {
            runtime::archive_approved(&state, &task_id, &request, &user.id)?;
            state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?",
                    params![now_iso(), task_id],
                )?;
                tx.tx.execute(
                    "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND node_id='review'",
                    params![now_iso(), task_id],
                )?;
                Ok(())
            })?;
        } else {
            runtime::audit_approval_rejected(
                &state,
                &task_id,
                &request,
                &user.id,
                body.note.as_deref(),
            )?;
            state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE human_requests SET status='REJECTED', answered_at=? WHERE id=?",
                    params![now_iso(), request_id],
                )?;
                tx.tx.execute(
                    "UPDATE executions SET status='ACTIVE', run_state='IDLE', updated_at=? WHERE id=?",
                    params![now_iso(), request["execution_id"].as_str().unwrap_or("")],
                )?;
                Ok(())
            })?;
        }
    } else {
        runtime::answer_request_side_effects(&state, &task_id, &request, &answer)?;
    }
    let snapshot = snapshot_for(&state, &user, &task_id)?;
    let updated = snapshot["requests"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"].as_str() == Some(&request_id)))
        .cloned()
        .unwrap_or_else(|| json!({}));
    Ok(Json(json!({
        "request": updated,
        "factCommitted": body.value.is_some(),
        "replayed": false,
    })))
}

async fn stop_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    let perms = permissions_for(&state.db, &user, &task_id);
    if !perms.iter().any(|p| p == "stop") {
        return Err(ApiError::forbidden("missing stop permission"));
    }
    let stopped = runtime::mark_stopped(&state, &task_id)?;
    Ok(Json(
        json!({ "status": "STOPPED", "stoppedExecutions": stopped }),
    ))
}

async fn resume_stopped_task(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user=require_user(&state,&headers)?;
    require_task_perm(&state,&user,&task_id,"operate")?;
    runtime::resume_stopped(&state,&task_id,&user.id).map_err(|e|ApiError::conflict("STATE_CONFLICT",e.to_string()))?;
    Ok(Json(snapshot_for(&state,&user,&task_id)?))
}

async fn recover_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    if let Err(err) = runtime::recover_main(&state, &task_id, &user.id) {
        return Err(ApiError::conflict("STATE_CONFLICT", err.to_string()));
    }
    Ok(Json(snapshot_for(&state, &user, &task_id)?))
}

async fn recover_execution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, execution_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    let mode = body["mode"].as_str().unwrap_or("main");
    if mode == "main" {
        if let Err(err) = runtime::recover_main(&state, &task_id, &user.id) {
            return Err(ApiError::conflict("STATE_CONFLICT", err.to_string()));
        }
    } else {
        let role: String = state.db.read(|c| {
            c.query_row(
                "SELECT role FROM executions WHERE id=?",
                params![execution_id],
                |row| row.get(0),
            )
        })?;
        state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now_iso(), execution_id],
            )?;
            tx.audit(
                &task_id,
                Some(&execution_id),
                Actor::user(&user.id),
                "execution.rework_requested",
                json!({ "mode": mode }),
            )?;
            Ok(())
        })?;
        let new_exec = runtime::spawn_rework(&state, &task_id, &role, &execution_id)?;
        let _ = new_exec;
    }
    Ok(Json(snapshot_for(&state, &user, &task_id)?))
}

async fn delete_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    if let Some(requested_by) = crate::deletion::retry_owner(&state.db, &task_id)? {
        if requested_by != user.id {
            return Err(ApiError::not_found("task not found"));
        }
    } else {
        require_task_perm(&state, &user, &task_id, "operate")?;
    }
    crate::deletion::delete(&state, &task_id, &user.id).map_err(|e| {
        ApiError::internal(format!("删除未完成，请重试：{:#}", e))
    })?;
    Ok(Json(json!({ "ok": true, "deleted": task_id })))
}

async fn hide_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT OR IGNORE INTO hidden_tasks (task_id,subject_id,hidden_at) VALUES (?,?,?)",
            params![task_id, user.id, now_iso()],
        )?;
        tx.audit(
            &task_id,
            None,
            Actor::user(&user.id),
            "task.updated",
            json!({ "action": "hide_from_list" }),
        )?;
        Ok(())
    })?;
    Ok(Json(json!({ "ok": true })))
}

async fn unhide_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    state.db.write(|tx| {
        tx.tx.execute(
            "DELETE FROM hidden_tasks WHERE task_id=? AND subject_id=?",
            params![task_id, user.id],
        )?;
        tx.audit(
            &task_id,
            None,
            Actor::user(&user.id),
            "task.updated",
            json!({ "action": "show_in_list" }),
        )?;
        Ok(())
    })?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct ConfirmInput {
    #[serde(rename = "reportVersionId", default)]
    report_version_id: String,
}

async fn confirm_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<ConfirmInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    if body.report_version_id.is_empty() {
        return Err(ApiError::bad_request(
            "请指定要确认的报告版本，并刷新页面后重试",
        ));
    }
    let receipt = tokio::task::spawn_blocking(move || -> ApiResult<Value> {
        if let Err(err) = runtime::confirm_report(&state, &task_id, &user.id, &body.report_version_id) {
            let message = err.to_string();
            let code = if message.contains("版本") {
                "VERSION_CONFLICT"
            } else if message.contains("stopped") {
                "STOPPED"
            } else {
                "STATE_CONFLICT"
            };
            return Err(ApiError::conflict(code, message));
        }
        Ok(runtime::report_confirmation_receipt(&state, &task_id)?)
    }).await.map_err(|error| ApiError::internal(format!("确认报告失败：{error}")))??;
    Ok(Json(receipt))
}

async fn grant_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    let owner: String = state.db.read(|c| {
        c.query_row(
            "SELECT owner_id FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
    })?;
    if owner != user.id {
        return Err(ApiError::forbidden("only the task owner can grant access"));
    }
    let subject_id = body["subjectId"]
        .as_str()
        .ok_or_else(|| ApiError::bad_request("subjectId and permissions are required"))?;
    let permissions: Vec<String> = body["permissions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !state.config.users.iter().any(|u| u.id == subject_id) {
        return Err(ApiError::not_found("unknown user"));
    }
    state.db.write(|tx| {
        for permission in &permissions {
            tx.tx.execute(
                "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                params![task_id, subject_id, permission],
            )?;
        }
        tx.audit(
            &task_id,
            None,
            Actor::user(&user.id),
            "permission.granted",
            json!({ "subjectId": subject_id, "permissions": permissions }),
        )?;
        Ok(())
    })?;
    Ok(Json(json!({ "ok": true, "permissions": permissions })))
}

/* ------------------------------------------------------------------ *
 * events / artifacts / audit
 * ------------------------------------------------------------------ */

async fn events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let user = require_user(&state, &headers)?;
    let perms = require_task_perm(&state, &user, &task_id, "view")?;
    let can_audit = perms.iter().any(|p|p=="audit");
    let cursor_only = q.get("mode").map(String::as_str) == Some("live");
    let after: i64 = q.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut rx = state.hub.subscribe();
    let mut delta_rx = state.delta_hub.subscribe();
    // Snapshot consumers subscribe first and fetch authoritative state on ready.
    // Other consumers retain the replay contract.
    let history = if !can_audit || cursor_only {
        Vec::new()
    } else {
        state.db.read(|c| get_all_json(
            c,
            "SELECT * FROM audit_events WHERE task_id=? AND seq>? ORDER BY seq LIMIT 2000",
            params![task_id, after],
        ))?
    };
    let task = task_id.clone();
    let mut last_sent = history
        .iter()
        .filter_map(|row| row["seq"].as_i64())
        .max()
        .unwrap_or(after);
    let stream = async_stream::stream! {
        yield Ok(Event::default().event("ready").data(json!({ "cursor": after, "taskId": task }).to_string()));
        for row in history {
            let seq = row["seq"].as_i64().unwrap_or(0);
            let payload = audit_row_to_event(&row);
            yield Ok(Event::default().event("af.event").id(seq.to_string()).data(payload.to_string()));
        }
        loop {
            tokio::select! {
                event = rx.recv() => match event {
                    Ok(ev) if ev.task_id == task => {
                        if ev.seq > last_sent {
                            last_sent = ev.seq;
                            let public_event = if can_audit && !cursor_only { serde_json::to_value(&ev).unwrap_or(Value::Null) } else { json!({"taskId":ev.task_id,"seq":ev.seq}) };
                            if let Ok(text) = serde_json::to_string(&public_event) {
                                yield Ok(Event::default().event("af.event").id(ev.seq.to_string()).data(text));
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                delta = delta_rx.recv() => match delta {
                    Ok(delta) if delta["taskId"].as_str() == Some(task.as_str()) => {
                        yield Ok(Event::default().event("message.delta").data(delta.to_string()));
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

fn audit_row_to_event(row: &Value) -> Value {
    json!({
        "recordId": row["record_id"],
        "taskId": row["task_id"],
        "seq": row["seq"],
        "executionId": row["execution_id"],
        "actor": { "type": row["actor_type"], "id": row["actor_id"], "role": row["actor_role"] },
        "type": row["type"],
        "occurredAt": row["occurred_at"],
        "payload": row.get("payload").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!({})),
        "causationId": row["causation_id"],
        "payloadRef": row["payload_ref"],
    })
}

async fn artifact_download(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, version_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let version = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM artifact_versions WHERE id=? AND task_id=?",
            params![version_id, task_id],
        )
    })?;
    let version = version.ok_or_else(|| ApiError::not_found("artifact version not found"))?;
    let digest = version["blob_digest"].as_str().unwrap_or("");
    let mut bytes = state
        .blobs
        .read(digest)
        .map_err(|_| ApiError::not_found("blob not found"))?;
    let mut name = version["name"].as_str().unwrap_or("download").to_string();
    let is_report = version["kind"].as_str() == Some("report");
    if is_report && crate::real::task_delivery_flow(&state, &task_id)?.0 == "module" {
        crate::real::verify_delivery_artifact(&state, &task_id, &version_id)?;
    }
    let wants_pdf = is_report
        && query
            .get("format")
            .map(|f| f.eq_ignore_ascii_case("pdf"))
            .unwrap_or(false);
    let mut mime = version["mime"]
        .as_str()
        .unwrap_or("application/octet-stream")
        .to_string();
    if wants_pdf {
        let markdown = String::from_utf8_lossy(&bytes).to_string();
        bytes = crate::pdf::markdown_to_pdf(&markdown)
            .map_err(|e| ApiError::internal(format!("PDF export failed: {}", e)))?;
        if !name.to_lowercase().ends_with(".pdf") {
            name.push_str(".pdf");
        }
        mime = "application/pdf".into();
    } else if is_report && !name.to_lowercase().ends_with(".md") {
        name.push_str(".md");
    }
    // Old web artifacts may still be stored in the source page's charset. Inline
    // previews are served as UTF-8 so the browser does not render mojibake.
    let inline = query
        .get("inline")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if inline
        && !mime.starts_with("application/pdf")
        && (mime.starts_with("text/") || mime.contains("json") || mime.contains("xml"))
    {
        let decoded = crate::web::decode_html_bytes(&bytes, &mime);
        bytes = decoded.into_bytes();
        mime = "text/plain; charset=utf-8".into();
    }
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded = percent_encode(&name);
    let disposition = format!(
        "{}; filename=\"{}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        ascii,
        encoded
    );
    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        mime.parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        disposition
            .parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("attachment")),
    );
    Ok(response)
}

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

async fn lineage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, finding_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    Ok(Json(crate::audit::lineage(
        &state.db,
        &task_id,
        &finding_id,
    )?))
}

fn audit_read_error(error: anyhow::Error) -> ApiError {
    let message=error.to_string();
    if message.contains("版本不存在") || message.contains("没有该记录") {ApiError::not_found(message)} else {ApiError::internal(message)}
}

fn audit_filter(q: &HashMap<String,String>) -> ApiResult<crate::audit_view::Filter> {
    let number = |key: &str| -> ApiResult<Option<i64>> {
        q.get(key).map(|s|s.parse::<i64>().ok().filter(|v|*v>=0).ok_or_else(||ApiError::bad_request(format!("{key} 必须是非负整数")))).transpose()
    };
    let date = |key: &str| -> ApiResult<String> {
        let value=q.get(key).cloned().unwrap_or_default();
        if value.is_empty() { return Ok(value); }
        let parsed=chrono::DateTime::parse_from_rfc3339(&value).map_err(|_|ApiError::bad_request("时间格式无效"))?;
        Ok(parsed.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis,true))
    };
    Ok(crate::audit_view::Filter { version:q.get("version").filter(|s|!s.is_empty()).cloned(), upper:number("through")?, offset:number("offset")?.unwrap_or(0), category:q.get("category").cloned().unwrap_or_default(), search:q.get("search").cloned().unwrap_or_default().chars().take(200).collect(), actor:q.get("actor").cloned().unwrap_or_default(), from:date("from")?,to:date("to")? })
}
async fn audit_overview(State(state):State<AppState>,headers:HeaderMap,Path(task):Path<String>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user(&state,&headers)?;
    require_task_perm(&state,&user,&task,"audit")?;
    let filter=audit_filter(&q)?;
    let value=tokio::task::spawn_blocking(move || crate::audit_view::overview(&state.db,&task,filter.version.as_deref(),&state.config.users)).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(audit_read_error)?;
    Ok(Json(value))
}
async fn audit_records(State(state):State<AppState>,headers:HeaderMap,Path(task):Path<String>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user(&state,&headers)?;
    require_task_perm(&state,&user,&task,"audit")?;
    let filter=audit_filter(&q)?;
    let value=tokio::task::spawn_blocking(move || crate::audit_view::events(&state.db,&task,&filter,&state.config.users)).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(audit_read_error)?;
    Ok(Json(value))
}
async fn audit_record(State(state):State<AppState>,headers:HeaderMap,Path((task,id)):Path<(String,String)>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user(&state,&headers)?;
    require_task_perm(&state,&user,&task,"audit")?;
    let filter=audit_filter(&q)?;
    let value=tokio::task::spawn_blocking(move || crate::audit_view::detail(&state.db,&task,&id,filter.version.as_deref(),filter.upper,&state.config.users)).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(audit_read_error)?;
    Ok(Json(value))
}

async fn audit_query(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "audit")?;
    Ok(Json(crate::audit::query(
        &state.db,
        &task_id,
        q.get("type").cloned(),
        q.get("executionId").cloned(),
        q.get("actorId").cloned(),
        q.get("from").cloned(),
        q.get("to").cloned(),
        q.get("limit").and_then(|v| v.parse().ok()),
        q.get("offset").and_then(|v| v.parse().ok()),
    )?))
}

async fn audit_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "export")?;
    let result = tokio::task::spawn_blocking(move || {
        let _lifecycle = state.real.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        require_task_perm(&state, &user, &task_id, "export")?;
        crate::audit::export(&state.db, &state.blobs, &state.task_fs, &task_id, &user.id)
    }).await.map_err(|e|ApiError::internal(e.to_string()))??;
    Ok(Json(result))
}

async fn export_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, export_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "export")?;
    let path = state
        .task_fs
        .exports_dir(&task_id)
        .join(&export_id)
        .join("manifest.json");
    let text =
        std::fs::read_to_string(&path).map_err(|_| ApiError::not_found("export not found"))?;
    let value: Value = serde_json::from_str(&text)?;
    Ok(Json(value))
}

async fn export_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, export_id, rel)): Path<(String, String, String)>,
) -> ApiResult<Response> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "export")?;
    let root = state.task_fs.exports_dir(&task_id).join(&export_id);
    let root = root
        .canonicalize()
        .map_err(|_| ApiError::not_found("export not found"))?;
    let candidate = root.join(&rel);
    let candidate = candidate
        .canonicalize()
        .map_err(|_| ApiError::not_found("export file not found"))?;
    if !candidate.starts_with(&root) {
        return Err(ApiError::not_found("export file not found"));
    }
    let bytes = std::fs::read(&candidate)?;
    let mime = materials::guess_mime(&rel);
    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        mime.parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
    );
    Ok(response)
}

async fn archive_deliverable(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, deliverable_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "approve")?;
    Ok(Json(crate::runtime::archive_deliverable(
        &state,
        &task_id,
        &deliverable_id,
        &user.id,
    )?))
}

async fn archives(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    Ok(Json(crate::audit::read_archives(&state.db, &task_id)?))
}

async fn context(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let entries = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT * FROM context_entries WHERE task_id=? ORDER BY created_at, rowid",
            params![task_id],
        )
    })?;
    let snapshots = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, execution_id, context_version, requirement_version, digest, created_at FROM context_snapshots WHERE task_id=? ORDER BY created_at",
            params![task_id],
        )
    })?;
    Ok(Json(json!({ "entries": entries, "snapshots": snapshots })))
}

/* ------------------------------------------------------------------ *
 * router
 * ------------------------------------------------------------------ */

/* ------------------------------------------------------------------ *
 * scenario workspace API
 * ------------------------------------------------------------------ */

async fn get_domain(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let _user = require_user(&state, &headers)?;
    Ok(Json(state.scenarios.domain_view()?))
}

#[derive(Deserialize)]
struct DomainBuildInput {
    packages: Vec<String>,
}

async fn open_domain_review(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    Ok(Json(state.scenarios.domain_review_draft(&user.id)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DomainCorrectionInput {
    base_seq: i64,
    changes: Vec<Value>,
    reviews: Vec<Value>,
}

async fn correct_domain_review(
    State(state): State<AppState>, headers: HeaderMap, Path(draft_id): Path<String>,
    Json(body): Json<DomainCorrectionInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    Ok(Json(state.scenarios.correct_domain_draft(&draft_id, body.base_seq, &body.changes, &body.reviews, &user.id)?))
}

async fn stage_domain_build(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DomainBuildInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    Ok(Json(
        state
            .scenarios
            .stage_package_build(&body.packages, &user.id)?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomainConfirmInput {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    authority: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

async fn confirm_domain(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DomainConfirmInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let status = body.status.unwrap_or_default();
    let authority = body.authority.unwrap_or_default();
    let note = body.note.unwrap_or_default();
    let result = state
        .scenarios
        .confirm_domain_items(&body.ids, &status, &authority, &user.id, &note)?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomainPolicyInput {
    #[serde(default)]
    primary_hosts: Vec<String>,
    #[serde(default)]
    non_evidence_hosts: Vec<String>,
    #[serde(default)]
    primary_doc_types: Vec<String>,
    #[serde(default)]
    material_default: Option<String>,
    #[serde(default)]
    host_labels: Option<std::collections::BTreeMap<String, String>>,
}

async fn set_domain_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DomainPolicyInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let clean = |items: Vec<String>| -> Vec<String> {
        items
            .into_iter()
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect()
    };
    let current = state.scenarios.current_effective()?;
    let fallback = current
        .map(|effective| effective.authority.clone())
        .unwrap_or_default();
    let policy = crate::source::AuthorityPolicy {
        primary_hosts: if body.primary_hosts.is_empty() {
            fallback.primary_hosts
        } else {
            clean(body.primary_hosts)
        },
        non_evidence_hosts: if body.non_evidence_hosts.is_empty() {
            fallback.non_evidence_hosts
        } else {
            clean(body.non_evidence_hosts)
        },
        primary_doc_types: if body.primary_doc_types.is_empty() {
            fallback.primary_doc_types
        } else {
            clean(body.primary_doc_types)
        },
        material_default: body
            .material_default
            .filter(|v| crate::source::level_of(v).is_some())
            .unwrap_or(fallback.material_default),
        host_labels: body.host_labels.unwrap_or(fallback.host_labels),
    };
    Ok(Json(
        state.scenarios.set_authority_policy(policy, &user.id)?,
    ))
}

fn require_settings_user(state: &AppState, headers: &HeaderMap) -> ApiResult<User> {
    ensure_origin(headers)?;
    let user = require_user(state, headers)?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(user)
}

fn builder_messages(state: &AppState, task_id: &str) -> ApiResult<Vec<Value>> {
    let rows = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, sender, role, content, thinking, created_at FROM messages WHERE task_id=? ORDER BY created_at DESC, rowid DESC LIMIT 120",
            params![task_id],
        )
    })?;
    Ok(rows
        .into_iter()
        .rev()
        .map(|m| {
            json!({
                "id": m["id"],
                "sender": m["sender"],
                "role": m["role"],
                "content": m["content"],
                "thinking": m["thinking"],
                "createdAt": m["created_at"],
            })
        })
        .collect())
}

fn builder_activity(
    pending_request: bool,
    status: &str,
    run_state: &str,
    live: bool,
) -> (bool, bool) {
    let busy = status == "STARTING" || run_state == "RUNNING" || run_state == "WAITING_USER";
    // A live Pi RPC process may remain alive while idle after a completed turn.
    // Only RUNNING/STARTING/WAITING_USER means AF is still working.
    (
        pending_request || (busy && live),
        !pending_request && busy && !live,
    )
}

fn scenario_state(state: &AppState) -> ApiResult<Value> {
    let workspace = state
        .scenarios
        .workspace()?
        .ok_or_else(|| ApiError::internal("workspace not initialized"))?;
    let builder_task_id = workspace.builder_task_id.clone().unwrap_or_default();
    let readiness = state.scenarios.readiness()?;
    let current = match workspace.active_revision_id.as_deref() {
        Some(revision) => Some(state.scenarios.revision_summary(revision)?),
        None => None,
    };
    let draft = state.db.read(|c| {
        get_json(
            c,
            "SELECT id,seq,status,base_revision_id,validation,generated_from,applied_revision_id,updated_at FROM scenario_drafts
              WHERE scenario_id=? AND status NOT IN ('DISCARDED') ORDER BY updated_at DESC LIMIT 1",
            params![workspace.scenario_id],
        )
    })?;
    let (draft, preview) = match draft {
        Some(draft) if draft["status"].as_str() != Some("APPLIED") => {
            let id = draft["id"].as_str().unwrap_or("");
            let preview = state.scenarios.preview(id).ok();
            (Some(draft), preview)
        }
        Some(draft) => (Some(draft), None),
        None => (None, None),
    };
    let messages = if builder_task_id.is_empty() {
        Vec::new()
    } else {
        builder_messages(state, &builder_task_id)?
    };
    let requests: Vec<Value> = if builder_task_id.is_empty() {
        Vec::new()
    } else {
        state
            .db
            .read(|c| {
                get_all_json(
                    c,
                    "SELECT id, execution_id, kind, status, title, body, options, answer, created_at, answered_at
                       FROM human_requests WHERE task_id=? ORDER BY created_at DESC LIMIT 20",
                    params![builder_task_id],
                )
            })?
            .into_iter()
            .rev()
            .map(|r| {
                json!({
                    "id": r["id"],
                    "executionId": r["execution_id"],
                    "kind": r["kind"],
                    "status": r["status"],
                    "title": r["title"],
                    "body": r["body"],
                    "options": r["options"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!([])),
                    "answer": r["answer"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()),
                    "createdAt": r["created_at"],
                    "answeredAt": r["answered_at"],
                })
            })
            .collect()
    };
    let latest_execution: Option<Value> = if builder_task_id.is_empty() {
        None
    } else {
        state.db.read(|c| {
            get_json(
                c,
                "SELECT id, status, run_state FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![builder_task_id],
            )
        })?
    };
    let pending_request = requests
        .iter()
        .any(|r| r["status"].as_str() == Some("PENDING"));
    let execution_id = latest_execution
        .as_ref()
        .and_then(|row| row["id"].as_str())
        .unwrap_or("");
    let status = latest_execution
        .as_ref()
        .and_then(|row| row["status"].as_str())
        .unwrap_or("");
    let run_state = latest_execution
        .as_ref()
        .and_then(|row| row["run_state"].as_str())
        .unwrap_or("");
    let live = !execution_id.is_empty() && state.real.is_alive(execution_id);
    let (building, stalled) = builder_activity(pending_request, status, run_state, live);
    Ok(json!({
        "workspace": {
            "scenarioId": workspace.scenario_id,
            "activeRevisionId": workspace.active_revision_id,
            "builderTaskId": workspace.builder_task_id,
            "createdAt": workspace.created_at,
            "updatedAt": workspace.updated_at,
        },
        "readiness": {
            "state": readiness.state,
            "model": readiness.model,
            "reasons": readiness.reasons,
            "canCreateBusinessTask": readiness.can_create_business_task,
        },
        "current": current,
        "revisions": state.scenarios.revision_history()?,
        "draft": draft,
        "preview": preview,
        "messages": messages,
        "requests": requests,
        "building": building,
        "stalled": stalled,
        "sources": state.scenarios.source_list()?,
        "extensions": state.scenarios.extension_list()?,
        "connections": state.scenarios.connection_list()?,
    }))
}

async fn scenario_events(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let _user = require_settings_user(&state, &headers)?;
    let task_id = state
        .scenarios
        .workspace()?
        .and_then(|w| w.builder_task_id)
        .ok_or_else(|| ApiError::internal("builder task missing"))?;
    let mut rx = state.hub.subscribe();
    let mut delta_rx = state.delta_hub.subscribe();
    let task = task_id.clone();
    let stream = async_stream::stream! {
        yield Ok(Event::default().event("ready").data(json!({ "taskId": task }).to_string()));
        loop {
            tokio::select! {
                event = rx.recv() => match event {
                    Ok(ev) if ev.task_id == task => {
                        if let Ok(text) = serde_json::to_string(&ev) {
                            yield Ok(Event::default().event("af.event").id(ev.seq.to_string()).data(text));
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                delta = delta_rx.recv() => match delta {
                    Ok(delta) if delta["taskId"].as_str() == Some(task.as_str()) => {
                        yield Ok(Event::default().event("message.delta").data(delta.to_string()));
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn get_scenario(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    Ok(Json(scenario_state(&state)?))
}

async fn get_scenario_revision_diff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(revision_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    Ok(Json(state.scenarios.revision_diff(&revision_id)?))
}

async fn task_scenario_revisions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "view")?;
    Ok(Json(json!({ "revisions": state.scenarios.revision_history()? })))
}

async fn create_scenario_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    let workspace = state.scenarios.bootstrap()?;
    Ok(Json(json!({
        "scenarioId": workspace.scenario_id,
        "builderTaskId": workspace.builder_task_id,
    })))
}

#[derive(Deserialize)]
struct ScenarioMessageInput {
    #[serde(default)]
    content: String,
    #[serde(default, rename = "clientMessageId")]
    client_message_id: Option<String>,
}

async fn post_scenario_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ScenarioMessageInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let content = body.content.trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad_request("content is required"));
    }
    let workspace = state.scenarios.bootstrap()?;
    let task_id = workspace
        .builder_task_id
        .clone()
        .ok_or_else(|| ApiError::internal("builder task missing"))?;
    let readiness = state.scenarios.readiness()?;
    {
        match readiness.model["state"].as_str() {
            Some("NOT_CONFIGURED") => {
                return Err(ApiError::conflict(
                    "MODEL_NOT_CONFIGURED",
                    "请先配置可调用的模型，再开始场景理解",
                ))
            }
            Some("UNVERIFIED") => {
                return Err(ApiError::conflict(
                    "MODEL_NOT_VERIFIED",
                    "模型服务已登记但未完成真实调用验证；请先在设置中验证",
                ))
            }
            _ => {}
        }
    }
    if let Some(client_id) = &body.client_message_id {
        if let Some(existing) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id FROM messages WHERE task_id=? AND client_message_id=?",
                params![task_id, client_id],
            )
        })? {
            return Ok(Json(json!({
                "messageId": existing["id"],
                "deduplicated": true,
                "state": scenario_state(&state)?,
            })));
        }
    }
    let session_id: String = state.db.read(|c| {
        c.query_row(
            "SELECT session_id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1",
            params![task_id],
            |row| row.get(0),
        )
    })?;
    let execution_id: Option<String> = state.db.read(|c| {
        crate::db::get_json(
            c,
            "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1",
            params![task_id],
        )
    }).ok().flatten().and_then(|r| r["id"].as_str().map(ToString::to_string));
    let message_id = new_id("msg");
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,client_message_id,created_at)
             VALUES (?,?,?,?, 'user','user',?,?,?)",
            params![
                message_id,
                task_id,
                session_id,
                execution_id,
                content,
                body.client_message_id,
                now_iso()
            ],
        )?;
        tx.audit(
            &task_id,
            execution_id.as_deref(),
            Actor::user(&user.id),
            "scenario.message",
            json!({ "messageId": message_id, "chars": content.chars().count() }),
        )?;
        Ok(())
    })?;
    // An explicit "确认应用" message is a user action that can authorize the
    // exact current draft preview. The model still cannot fabricate this
    // authorization; af_scenario_apply consumes the server-side record.
    if crate::scenario::builder::is_apply_intent(&content) {
        if let Ok(draft) = state.scenarios.create_draft(&user.id, true) {
            let draft_id = draft["id"].as_str().unwrap_or("");
            if let Ok(preview) = state.scenarios.preview(draft_id) {
                let seq = preview["draftSeq"].as_i64().unwrap_or(0);
                if preview["applicable"].as_bool().unwrap_or(false) {
                    if let Some(digest) = preview["previewDigest"].as_str() {
                        let _ = state.scenarios.authorize_apply(
                            draft_id,
                            seq,
                            digest,
                            &user.id,
                            "message",
                            Some(&message_id),
                        );
                    }
                }
            }
        }
    }
    crate::real::handle_user_message(&state, &task_id, &content, Some("main"))
        .map_err(ApiError::from)?;
    Ok(Json(json!({
        "messageId": message_id,
        "queued": true,
        "state": scenario_state(&state)?,
    })))
}

async fn answer_scenario_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(body): Json<AnswerInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let workspace = state.scenarios.bootstrap()?;
    let task_id = workspace
        .builder_task_id
        .ok_or_else(|| ApiError::internal("builder task missing"))?;
    let request = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM human_requests WHERE id=? AND task_id=?",
            params![request_id, task_id],
        )
    })?;
    let request = request.ok_or_else(|| ApiError::not_found("request not found"))?;
    if request["status"].as_str() != Some("PENDING") {
        return Err(ApiError::conflict(
            "STATE_CONFLICT",
            "request is no longer pending",
        ));
    }
    let answer = json!({
        "value": body.value,
        "selected": body.selected,
        "decision": body.decision,
        "note": body.note,
    });
    let answered_at = now_iso();
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE human_requests SET status='ANSWERED', answer=?, answered_by=?, answered_at=? WHERE id=? AND status='PENDING'",
            params![
                serde_json::to_string(&answer)?,
                user.id,
                answered_at,
                request_id
            ],
        )?;
        tx.audit(
            &task_id,
            request["execution_id"].as_str(),
            Actor::user(&user.id),
            "request.answered",
            json!({ "requestId": request_id, "kind": request["kind"], "answer": answer }),
        )?;
        Ok(())
    })?;
    runtime::answer_request_side_effects(&state, &task_id, &request, &answer)
        .map_err(ApiError::from)?;
    // A user answer that explicitly confirms "apply/write" authorizes the exact
    // current draft preview, so the builder's af_scenario_apply can consume a
    // server-verifiable user action instead of self-approving.
    let answer_text = answer["value"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| answer["note"].as_str())
        .unwrap_or("");
    let meta = request["meta"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    let fact_key = meta["factKey"].as_str().unwrap_or("");
    let options_text = request["options"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .join(" ");
    let apply_question = fact_key.to_lowercase().contains("apply")
        || request["title"].as_str().unwrap_or("").contains("生效")
        || request["title"].as_str().unwrap_or("").contains("写入")
        || request["body"].as_str().unwrap_or("").contains("写入")
        || options_text.contains("确认生效")
        || options_text.contains("确认应用");
    let confirms = answer_text.contains("确认")
        || answer_text.contains("写入")
        || answer_text.contains("生效");
    let cancels = answer_text.contains("先不要")
        || answer_text.contains("需要调整")
        || answer_text.contains("我要先改");
    if apply_question && confirms && !cancels {
        if let Ok(draft) = state.scenarios.create_draft(&user.id, true) {
            let draft_id = draft["id"].as_str().unwrap_or("");
            if let Ok(preview) = state.scenarios.preview(draft_id) {
                if preview["applicable"].as_bool().unwrap_or(false) {
                    if let Some(digest) = preview["previewDigest"].as_str() {
                        let _ = state.scenarios.authorize_apply(
                            draft_id,
                            preview["draftSeq"].as_i64().unwrap_or(0),
                            digest,
                            &user.id,
                            "answer",
                            Some(&request_id),
                        );
                    }
                }
            }
        }
    }
    // If the service restarted while AF was waiting for this answer, the
    // original Pi process is gone. Resume from the persisted answer instead of
    // leaving the UI on a permanent "正在处理".
    {
        let execution_id = request["execution_id"].as_str().unwrap_or("");
        if !state.real.is_alive(execution_id) {
            let answer_text = answer["value"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| answer["note"].as_str().filter(|s| !s.trim().is_empty()))
                .unwrap_or("已确认，请继续");
            let fact_key = request["meta"]
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|m| m["factKey"].as_str().map(ToString::to_string))
                .unwrap_or_default();
            let fact_note = if fact_key.is_empty() {
                String::new()
            } else {
                format!("该确认已写入共享事实 `{}`，", fact_key)
            };
            let prompt = format!(
                "用户已确认：{}。{}请直接基于该确认继续场景维护，不要重复询问已经确认的内容。",
                answer_text, fact_note
            );
            crate::real::start_main(&state, &task_id, Some(&prompt)).map_err(ApiError::from)?;
        }
    }
    Ok(Json(scenario_state(&state)?))
}

async fn recover_scenario(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    let workspace = state.scenarios.bootstrap()?;
    let task_id = workspace
        .builder_task_id
        .ok_or_else(|| ApiError::internal("builder task missing"))?;
    let latest: Option<String> = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id],
            )
        })?
        .and_then(|row| row["id"].as_str().map(ToString::to_string));
    if latest
        .as_deref()
        .map(|id| state.real.is_alive(id))
        .unwrap_or(false)
    {
        return Ok(Json(scenario_state(&state)?));
    }
    let last_answer_row: Option<Value> = state.db.read(|c| {
        get_json(
            c,
            "SELECT answer, meta, title FROM human_requests WHERE task_id=? AND status='ANSWERED' ORDER BY answered_at DESC LIMIT 1",
            params![task_id],
        )
    })?;
    let last_answer: Option<Value> = last_answer_row.as_ref().and_then(|row| {
        row["answer"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
    });
    let last_fact_key = last_answer_row
        .as_ref()
        .and_then(|row| row["meta"].as_str())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|m| m["factKey"].as_str().map(ToString::to_string))
        .unwrap_or_default();
    let answer_text = last_answer
        .as_ref()
        .and_then(|a| {
            a["value"]
                .as_str()
                .or_else(|| a["note"].as_str())
                .map(ToString::to_string)
        })
        .unwrap_or_default();
    let last_title = last_answer_row
        .as_ref()
        .and_then(|row| row["title"].as_str())
        .unwrap_or("");
    if (last_title.contains("生效")
        || last_title.contains("写入")
        || last_fact_key.contains("apply"))
        && (answer_text.contains("确认")
            || answer_text.contains("写入")
            || answer_text.contains("生效"))
    {
        if let Ok(draft) = state.scenarios.create_draft("af-core", true) {
            let draft_id = draft["id"].as_str().unwrap_or("");
            if let Ok(preview) = state.scenarios.preview(draft_id) {
                if preview["applicable"].as_bool().unwrap_or(false) {
                    if let Some(digest) = preview["previewDigest"].as_str() {
                        let _ = state.scenarios.authorize_apply(
                            draft_id,
                            preview["draftSeq"].as_i64().unwrap_or(0),
                            digest,
                            "af-core",
                            "recovery",
                            Some("recover"),
                        );
                    }
                }
            }
        }
    }
    let prompt = if answer_text.trim().is_empty() {
        "上一次场景维护处理被服务重启或中断。请读取当前草稿、资料、待确认事项和最近对话，从上次中断处继续；不要重复已经确认的内容。".to_string()
    } else if last_fact_key.is_empty() {
        format!(
            "用户最近的确认是：{}。上一次处理被服务重启或中断，请基于该确认从上次中断处继续场景维护，不要重复询问已确认的内容。",
            answer_text
        )
    } else {
        format!(
            "用户最近的确认是：{}，且已写入共享事实 `{}`。上一次处理被服务重启或中断，请直接使用该事实继续场景维护，不要重复询问已确认的内容。",
            answer_text, last_fact_key
        )
    };
    crate::real::start_main(&state, &task_id, Some(&prompt)).map_err(ApiError::from)?;
    Ok(Json(scenario_state(&state)?))
}

async fn upload_scenario_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let mut filename = String::new();
    let mut mime: Option<String> = None;
    let mut bytes: Option<Vec<u8>> = None;
    let mut client_ref: Option<String> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?
    {
        match field.name().unwrap_or("") {
            "file" => {
                filename = field.file_name().unwrap_or("资料").to_string();
                mime = field.content_type().map(ToString::to_string);
                bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| ApiError::bad_request(e.to_string()))?
                        .to_vec(),
                );
            }
            "clientSourceId" => {
                client_ref = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| ApiError::bad_request(e.to_string()))?,
                );
            }
            _ => {}
        }
    }
    let bytes = bytes.ok_or_else(|| ApiError::bad_request("multipart file field is required"))?;
    let uploaded = crate::scenario::sources::upload(
        &state.scenarios,
        &user.id,
        &filename,
        mime.as_deref(),
        &bytes,
        client_ref.as_deref(),
    )?;
    Ok(Json(uploaded))
}

async fn list_scenario_sources(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    Ok(Json(json!({ "sources": state.scenarios.source_list()? })))
}

#[derive(Deserialize, Default)]
struct SourceQuery {
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default, rename = "maxChars")]
    max_chars: Option<usize>,
}

async fn read_scenario_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(source_id): Path<String>,
    Query(q): Query<SourceQuery>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    let Some((text, row)) = state.scenarios.source_text(&source_id)? else {
        return Err(ApiError::not_found("source not found or not extracted"));
    };
    let offset = q.offset.unwrap_or(0);
    let max_chars = q.max_chars.unwrap_or(20000).clamp(200, 60000);
    let total = text.chars().count();
    let slice: String = text.chars().skip(offset).take(max_chars).collect();
    Ok(Json(json!({
        "sourceId": source_id,
        "name": row["name"],
        "offset": offset,
        "totalChars": total,
        "nextOffset": if offset + slice.chars().count() < total { json!(offset + slice.chars().count()) } else { Value::Null },
        "text": slice,
    })))
}

#[derive(Deserialize)]
struct ExcludeInput {
    #[serde(default = "default_true_value")]
    excluded: bool,
}
fn default_true_value() -> bool {
    true
}

async fn exclude_scenario_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(source_id): Path<String>,
    Json(body): Json<ExcludeInput>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    crate::scenario::sources::set_excluded(&state.scenarios, &source_id, body.excluded)?;
    Ok(Json(
        json!({ "ok": true, "sources": state.scenarios.source_list()? }),
    ))
}

async fn create_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let draft = state.scenarios.create_draft(&user.id, true)?;
    Ok(Json(draft))
}

async fn get_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    let draft = state.scenarios.get_draft(&draft_id)?;
    let editable = state.scenarios.editable_from_draft(&draft_id)?;
    Ok(Json(json!({
        "draft": draft,
        "editable": editable,
        "validation": state.scenarios.validate(&editable),
    })))
}

async fn preview_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    Ok(Json(state.scenarios.preview(&draft_id)?))
}

#[derive(Deserialize)]
struct DraftPatchInput {
    #[serde(rename = "baseSeq", default)]
    base_seq: Option<i64>,
    #[serde(default)]
    patch: Value,
    #[serde(default)]
    manual: Option<bool>,
}

async fn patch_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
    Json(body): Json<DraftPatchInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let draft = state.scenarios.get_draft(&draft_id)?;
    let seq = body
        .base_seq
        .unwrap_or_else(|| draft["seq"].as_i64().unwrap_or(0));
    let out = state.scenarios.patch_draft(
        &draft_id,
        seq,
        &body.patch,
        &user.id,
        body.manual.unwrap_or(true),
        Some("form"),
    )?;
    Ok(Json(out))
}

async fn validate_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    let editable = state.scenarios.editable_from_draft(&draft_id)?;
    Ok(Json(json!({
        "draftId": draft_id,
        "validation": state.scenarios.validate(&editable),
        "preview": state.scenarios.preview(&draft_id)?,
    })))
}

async fn diff_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    Ok(Json(state.scenarios.diff(&draft_id)?))
}

#[derive(Deserialize)]
struct ApplyDraftInput {
    #[serde(default, rename = "baseSeq")]
    base_seq: Option<i64>,
    #[serde(default, rename = "previewDigest")]
    preview_digest: Option<String>,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: Option<String>,
}

async fn apply_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
    Json(body): Json<ApplyDraftInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let preview = state.scenarios.preview(&draft_id)?;
    let seq = body
        .base_seq
        .unwrap_or_else(|| preview["draftSeq"].as_i64().unwrap_or(0));
    let preview_digest = body
        .preview_digest
        .clone()
        .unwrap_or_else(|| preview["previewDigest"].as_str().unwrap_or("").to_string());
    // An authenticated settings manager pressing Apply is the user action that
    // authorizes exactly this preview. AI executions cannot call this endpoint.
    state.scenarios.authorize_apply(
        &draft_id,
        seq,
        &preview_digest,
        &user.id,
        "ui",
        Some("apply-button"),
    )?;
    let applied = state.scenarios.apply(crate::scenario::ApplyCommand {
        draft_id,
        expected_seq: seq,
        preview_digest: Some(preview_digest),
        actor_id: user.id,
        source: "ui".into(),
        source_ref: Some("apply-button".into()),
        idempotency_key: body.idempotency_key,
    })?;
    Ok(Json(json!({
        "applied": true,
        "revision": applied,
        "state": scenario_state(&state)?,
    })))
}

async fn upload_scenario_extension(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let mut filename = String::new();
    let mut bytes: Option<Vec<u8>> = None;
    let mut explicit_id: Option<String> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?
    {
        match field.name().unwrap_or("") {
            "file" => {
                filename = field.file_name().unwrap_or("SKILL.md").to_string();
                bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| ApiError::bad_request(e.to_string()))?
                        .to_vec(),
                );
            }
            "id" => {
                explicit_id = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| ApiError::bad_request(e.to_string()))?,
                );
            }
            _ => {}
        }
    }
    let bytes = bytes.ok_or_else(|| ApiError::bad_request("multipart file field is required"))?;
    let lower = filename.to_lowercase();
    if lower.ends_with(".zip") {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "UNSUPPORTED_EXTENSION",
            "暂不支持压缩包扩展；首期请上传单个 SKILL.md 或插件 manifest JSON",
        ));
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    if lower.ends_with(".json") {
        let manifest: Value = serde_json::from_str(&text)
            .map_err(|e| ApiError::bad_request(format!("插件 manifest 不是合法 JSON: {e}")))?;
        let installed = state
            .scenarios
            .install_plugin_manifest(&manifest, &user.id)?;
        return Ok(Json(installed));
    }
    let fallback_id = std::path::Path::new(&filename)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "skill".into());
    let id = explicit_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_id);
    let id = crate::scenario::service::sanitize_id(&id);
    let binding = state
        .scenarios
        .install_skill_text(&id, &filename, &text, &user.id)?;
    Ok(Json(json!({
        "extension": binding,
        "extensions": state.scenarios.extension_list()?,
    })))
}

async fn list_scenario_extensions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    Ok(Json(json!({
        "extensions": state.scenarios.extension_list()?,
        "connections": state.scenarios.connection_list()?,
    })))
}

#[derive(Deserialize)]
struct ConnectionInput {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "pluginId")]
    plugin_id: String,
    #[serde(default, rename = "connectionType")]
    connection_type: String,
    #[serde(default, rename = "baseUrl")]
    base_url: String,
    #[serde(default)]
    headers: Value,
    #[serde(default)]
    credential: Option<String>,
}

async fn create_scenario_connection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ConnectionInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let connection = state.scenarios.create_connection(
        &user.id,
        &body.name,
        &body.plugin_id,
        &body.connection_type,
        &body.base_url,
        &body.headers,
        body.credential.as_deref(),
    )?;
    Ok(Json(connection))
}

async fn verify_scenario_connection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(connection_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    let service = state.scenarios.clone();
    let result = tokio::task::spawn_blocking(move || service.verify_connection(&connection_id))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(result))
}

async fn revoke_scenario_connection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(connection_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    Ok(Json(
        state
            .scenarios
            .revoke_connection(&connection_id, &user.id)?,
    ))
}

async fn export_scenario(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user(&state, &headers)?;
    Ok(Json(state.scenarios.export_current()?))
}

#[derive(Deserialize, Default)]
struct VerifyInput {
    #[serde(default)]
    prompt: Option<String>,
}

async fn verify_model_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(profile_id): Path<String>,
    Json(body): Json<VerifyInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user(&state, &headers)?;
    let settings = state.settings.clone();
    let prompt = body
        .prompt
        .clone()
        .unwrap_or_else(|| "请只回复 OK".to_string());
    let profile_for_verify = profile_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::settings::verify_model_profile(&settings, &profile_for_verify, &prompt)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    let audit_task = state
        .scenarios
        .workspace()?
        .and_then(|w| w.builder_task_id)
        .unwrap_or_default();
    state.db.write(|tx| {
        let _ = tx.audit(
            &audit_task,
            None,
            Actor::user(&user.id),
            "model.verified",
            json!({
                "profile": profile_id,
                "state": result["state"],
                "latencyMs": result["latencyMs"],
            }),
        );
        Ok(())
    })?;
    Ok(Json(result))
}

/// Hashed assets can be cached forever; index.html must always revalidate so a
/// rebuilt workbench is picked up without a manual hard refresh.
async fn static_cache_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;
    if path.starts_with("/api/") {
        return response;
    }
    let value = if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache, must-revalidate"
    };
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static(value),
    );
    response
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/internal/health", get(internal_health))
        .route("/internal/credentials/renew", post(internal_renew))
        .route("/internal/tools/{tool_name}", post(internal_tool))
        .route(
            "/internal/observations/request",
            post(internal_request_observation),
        )
        .route("/internal/compaction/{phase}", post(internal_compaction))
        .route(
            "/internal/recovery/budget-guard",
            post(internal_budget_guard),
        )
        .route("/api/health", get(health))
        .route("/api/meta", get(meta))
        .route("/api/session", get(session))
        .route("/api/session/login", post(login))
        .route("/api/session/register", post(register))
        .route("/api/session/logout", post(logout))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/settings/providers", post(add_provider))
        .route("/api/settings/providers/discover", post(discover_models))
        .route(
            "/api/settings/providers/{provider_id}",
            put(update_provider).delete(delete_provider),
        )
        .route("/api/settings/profiles", post(add_profile))
        .route(
            "/api/settings/profiles/{profile_id}",
            put(update_profile).delete(delete_profile),
        )
        .route("/api/settings/agents", post(create_agent))
        .route("/api/settings/agents/{agent_id}/color", put(update_agent_display_color))
        .route(
            "/api/settings/agents/{agent_id}",
            put(update_agent).delete(delete_agent),
        )
        .route("/api/domain", get(get_domain))
        .route("/api/domain/build", post(stage_domain_build))
        .route("/api/domain/confirm", post(confirm_domain))
        .route("/api/domain/review", post(open_domain_review))
        .route("/api/domain/review/{draft_id}", axum::routing::patch(correct_domain_review))
        .route("/api/domain/policy", post(set_domain_policy))
        .route("/api/scenario", get(get_scenario))
        .route(
            "/api/scenario/revisions/{revision_id}/diff",
            get(get_scenario_revision_diff),
        )
        .route("/api/scenario/events", get(scenario_events))
        .route("/api/scenario/session", post(create_scenario_session))
        .route("/api/scenario/messages", post(post_scenario_message))
        .route(
            "/api/scenario/requests/{request_id}/answer",
            post(answer_scenario_request),
        )
        .route("/api/scenario/recover", post(recover_scenario))
        .route(
            "/api/scenario/sources",
            get(list_scenario_sources)
                .post(upload_scenario_source)
                .layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/scenario/sources/{source_id}",
            get(read_scenario_source),
        )
        .route(
            "/api/scenario/sources/{source_id}/exclude",
            post(exclude_scenario_source),
        )
        .route("/api/scenario/drafts", post(create_scenario_draft))
        .route(
            "/api/scenario/drafts/{draft_id}",
            get(get_scenario_draft).patch(patch_scenario_draft),
        )
        .route(
            "/api/scenario/drafts/{draft_id}/preview",
            get(preview_scenario_draft),
        )
        .route(
            "/api/scenario/drafts/{draft_id}/validate",
            post(validate_scenario_draft),
        )
        .route(
            "/api/scenario/drafts/{draft_id}/diff",
            get(diff_scenario_draft),
        )
        .route(
            "/api/scenario/drafts/{draft_id}/apply",
            post(apply_scenario_draft),
        )
        .route(
            "/api/scenario/extensions",
            get(list_scenario_extensions).post(upload_scenario_extension),
        )
        .route(
            "/api/scenario/connections",
            post(create_scenario_connection),
        )
        .route(
            "/api/scenario/connections/{connection_id}/verify",
            post(verify_scenario_connection),
        )
        .route(
            "/api/scenario/connections/{connection_id}/revoke",
            post(revoke_scenario_connection),
        )
        .route("/api/scenario/export", get(export_scenario))
        .route(
            "/api/settings/profiles/{profile_id}/verify",
            post(verify_model_profile),
        )
        .route("/api/tasks", post(create_task))
        .route(
            "/api/tasks/{task_id}/scenario-revisions",
            get(task_scenario_revisions),
        )
        .route("/api/tasks/{task_id}", get(get_task))
        .route("/api/tasks/{task_id}/thinking", get(get_task_thinking))
        .route("/api/tasks/{task_id}/execution-history", get(execution_history))
        .route("/api/tasks/{task_id}/results/{result_id}/preview", get(result_preview))
        .route("/api/tasks/{task_id}/materials/overview", get(materials_overview))
        .route("/api/tasks/{task_id}/materials/{artifact_id}", get(material_detail))
        .route("/api/tasks/{task_id}/deliveries/overview", get(delivery_overview))
        .route("/api/tasks/{task_id}/deliveries/basis", get(delivery_basis))
        .route(
            "/api/tasks/{task_id}/materials",
            post(upload_material).layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route("/api/tasks/{task_id}/messages", post(add_message))
        .route("/api/tasks/{task_id}/rework", post(rework_task))
        .route(
            "/api/tasks/{task_id}/requests/{request_id}/answer",
            post(answer_request),
        )
        .route("/api/tasks/{task_id}/stop", post(stop_task))
        .route("/api/tasks/{task_id}/recover", post(recover_task))
        .route("/api/tasks/{task_id}/resume", post(resume_stopped_task))
        .route(
            "/api/tasks/{task_id}/executions/{execution_id}/recover",
            post(recover_execution),
        )
        .route("/api/tasks/{task_id}", delete(delete_task))
        .route("/api/tasks/{task_id}/hide", post(hide_task))
        .route("/api/tasks/{task_id}/unhide", post(unhide_task))
        .route("/api/tasks/{task_id}/report/confirm", post(confirm_report))
        .route("/api/tasks/{task_id}/access", post(grant_access))
        .route("/api/tasks/{task_id}/events", get(events))
        .route(
            "/api/tasks/{task_id}/artifacts/{version_id}",
            get(artifact_download),
        )
        .route(
            "/api/tasks/{task_id}/findings/{finding_id}/lineage",
            get(lineage),
        )
        .route("/api/tasks/{task_id}/audit", get(audit_query))
        .route("/api/tasks/{task_id}/audit/overview", get(audit_overview))
        .route("/api/tasks/{task_id}/audit/records", get(audit_records))
        .route("/api/tasks/{task_id}/audit/records/{record_id}", get(audit_record))
        .route("/api/tasks/{task_id}/audit-exports", post(audit_export))
        .route(
            "/api/tasks/{task_id}/exports/{export_id}",
            get(export_manifest),
        )
        .route(
            "/api/tasks/{task_id}/exports/{export_id}/files/{*rel}",
            get(export_file),
        )
        .route("/api/tasks/{task_id}/archives", get(archives))
        .route(
            "/api/tasks/{task_id}/deliverables/{deliverable_id}/archive",
            post(archive_deliverable),
        )
        .route("/api/tasks/{task_id}/context", get(context))
        .with_state(state.clone());

    let dist = state.config.workbench_dist.clone();
    let app = if dist.exists() {
        let index = dist.join("index.html");
        Router::new()
            .merge(api)
            .fallback_service(ServeDir::new(dist).not_found_service(ServeFile::new(index)))
            .layer(axum::middleware::from_fn(static_cache_headers))
    } else {
        api.fallback(|| async {
            Json(json!({
                "service": "agent-fabric",
                "message": "workbench is not built; run pnpm --filter @af/workbench build",
                "engine": "rust",
            }))
        })
    };
    // Compress JSON/text responses, but never buffer text/event-stream (SSE).
    use tower_http::compression::Predicate as _;
    let compress_predicate = tower_http::compression::DefaultPredicate::new()
        .and(tower_http::compression::predicate::NotForContentType::new(
            "text/event-stream",
        ));
    app.layer(
        tower_http::compression::CompressionLayer::new()
            .gzip(true)
            .quality(tower_http::CompressionLevel::Fastest)
            .compress_when(compress_predicate),
    )
}

#[cfg(test)]
mod builder_activity_tests {
    use super::builder_activity;

    #[test]
    fn idle_live_process_is_not_reported_as_working() {
        assert_eq!(
            builder_activity(false, "ACTIVE", "IDLE", true),
            (false, false)
        );
    }

    #[test]
    fn running_live_process_is_working() {
        assert_eq!(
            builder_activity(false, "ACTIVE", "RUNNING", true),
            (true, false)
        );
    }

    #[test]
    fn running_without_process_is_stalled() {
        assert_eq!(
            builder_activity(false, "ACTIVE", "RUNNING", false),
            (false, true)
        );
    }

    #[test]
    fn pending_question_is_working_even_without_process() {
        assert_eq!(
            builder_activity(true, "ACTIVE", "WAITING_USER", false),
            (true, false)
        );
    }
}

#[cfg(test)]
mod task_deletion_api_tests {
    use super::*;

    #[tokio::test]
    async fn deletion_checks_permissions_and_is_idempotent_without_exposing_deleted_task() {
        let dir = std::env::temp_dir().join(format!("af-delete-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("af.yaml");
        std::fs::write(&config_path, format!("projectId: deletion-test\ndataDir: {}\nscenario:\n  dir: {}\n", dir.display(), dir.join("no-import").display())).unwrap();
        let config = crate::config::load_config(Some(config_path.to_str().unwrap()),None).unwrap();
        let state = AppState::new(config).unwrap();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES ('task_api_delete','delete','delete','user_manager','ACTIVE','s','s','now','now')", [])?;
            for permission in ["view","operate"] {
                tx.tx.execute("INSERT INTO task_access VALUES ('task_api_delete','user_manager',?)",params![permission])?;
            }
            Ok(())
        }).unwrap();
        let headers_for = |user| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE,format!("af_session={}",create_session_token(&state.config,user)).parse().unwrap());
            headers
        };
        let read_chat = |user| get_task(
            State(state.clone()), headers_for(user), Path("task_api_delete".into()),
            Query(HashMap::from([("view".into(), "chat".into())])),
        );
        assert_eq!(read_chat("user_outsider").await.unwrap_err().status, StatusCode::FORBIDDEN);
        let chat = read_chat("user_manager").await.unwrap().0;
        assert_eq!(chat["view"], "chat");
        let full = get_task(
            State(state.clone()), headers_for("user_manager"), Path("task_api_delete".into()),
            Query(HashMap::new()),
        ).await.unwrap().0;
        for key in ["messages", "requests", "task", "cursor", "access", "reportReview"] {
            assert_eq!(chat[key], full[key]);
        }
        for key in ["audit", "domain", "results", "findings", "deliverables"] {
            assert!(chat.get(key).is_none() && full.get(key).is_some());
        }
        let detail = get_task(
            State(state.clone()), headers_for("user_manager"), Path("task_api_delete".into()),
            Query(HashMap::from([("view".into(), "detail".into())])),
        ).await.unwrap().0;
        assert_eq!(detail["view"], "detail");
        assert!(detail["audit"].as_array().unwrap().is_empty());
        for (key, value) in full.as_object().unwrap() {
            if key != "view" && key != "audit" { assert_eq!(&detail[key], value, "{key}"); }
        }
        let denied_detail = get_task(
            State(state.clone()), headers_for("user_outsider"), Path("task_api_delete".into()),
            Query(HashMap::from([("view".into(), "detail".into())])),
        ).await.unwrap_err();
        assert_eq!(denied_detail.status, StatusCode::FORBIDDEN);
        let read_graph = |user| get_task(
            State(state.clone()), headers_for(user), Path("task_api_delete".into()),
            Query(HashMap::from([("view".into(), "run".into())])),
        );
        assert_eq!(read_graph("user_outsider").await.unwrap_err().status, StatusCode::FORBIDDEN);
        let graph = read_graph("user_manager").await.unwrap().0;
        assert_eq!(graph["view"], "run");
        assert!(graph["messages"].as_array().unwrap().is_empty());
        assert!(graph["domain"].is_null());
        for key in ["task", "plan", "requests", "cursor", "access", "reportReview", "completion"] {
            assert_eq!(graph[key], full[key], "{key}");
        }
        assert_eq!(delivery_overview(State(state.clone()),headers_for("user_outsider"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap_err().status,StatusCode::FORBIDDEN);
        assert_eq!(delivery_basis(State(state.clone()),headers_for("user_outsider"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap_err().status,StatusCode::FORBIDDEN);
        let overview=delivery_overview(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap().0;
        assert!(overview["selected"].is_null());
        let missing=delivery_basis(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::from([("version".into(),"foreign".into()),("section".into(),"0".into())]))).await.unwrap_err();
        assert_eq!(missing.status,StatusCode::NOT_FOUND);
        let summary=get_task(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::from([("view".into(),"summary".into())]))).await.unwrap().0;
        assert_eq!(summary["view"],"chat");
        for key in ["task","reportReview","requests","artifacts","cursor"] { assert_eq!(summary[key],chat[key]); }
        assert!(full["audit"].as_array().unwrap().is_empty(),"view-only users cannot fetch raw audit history");
        assert_eq!(audit_overview(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap_err().status,StatusCode::FORBIDDEN);
        assert_eq!(audit_records(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap_err().status,StatusCode::FORBIDDEN);
        assert_eq!(audit_record(State(state.clone()),headers_for("user_manager"),Path(("task_api_delete".into(),"record".into())),Query(HashMap::new())).await.unwrap_err().status,StatusCode::FORBIDDEN);
        // Live notifications keep the task cursor usable without exposing payloads.
        use futures_util::StreamExt;
        let sse=events(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap();
        let mut stream=sse.into_response().into_body().into_data_stream();
        assert!(String::from_utf8_lossy(&stream.next().await.unwrap().unwrap()).contains("ready"));
        state.db.write(|tx|{tx.audit("task_api_delete",None,Actor::user("user_manager"),"permission.granted",json!({"private":"audit-only-payload"}))?;Ok(())}).unwrap();
        let frame=tokio::time::timeout(std::time::Duration::from_secs(2),stream.next()).await.unwrap().unwrap().unwrap();
        let frame=String::from_utf8_lossy(&frame);assert!(frame.contains("af.event"));assert!(!frame.contains("audit-only-payload"));assert!(!frame.contains("permission.granted"));drop(stream);
        let view_only=get_task(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap().0;
        assert!(view_only["audit"].as_array().unwrap().is_empty());
        let mutation_view=snapshot_for(&state,&require_user(&state,&headers_for("user_manager")).unwrap(),"task_api_delete").unwrap();assert!(mutation_view["audit"].as_array().unwrap().is_empty());
        state.db.write(|tx|{tx.tx.execute("INSERT INTO task_access VALUES ('task_api_delete','user_manager','audit')",[])?;Ok(())}).unwrap();
        let projected=audit_overview(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap().0;assert_eq!(projected["eventCount"],1);
        assert_eq!(audit_record(State(state.clone()),headers_for("user_manager"),Path(("task_api_delete".into(),"foreign".into())),Query(HashMap::new())).await.unwrap_err().status,StatusCode::NOT_FOUND);
        let denied_preview = result_preview(State(state.clone()),headers_for("user_outsider"),Path(("task_api_delete".into(),"missing_result".into()))).await.unwrap_err();
        assert_eq!(denied_preview.status,StatusCode::FORBIDDEN);
        let missing_preview = result_preview(State(state.clone()),headers_for("user_manager"),Path(("task_api_delete".into(),"missing_result".into()))).await.unwrap_err();
        assert_eq!(missing_preview.status,StatusCode::NOT_FOUND);
        let denied = delete_task(State(state.clone()),headers_for("user_outsider"),Path("task_api_delete".into())).await.unwrap_err();
        assert_eq!(denied.status,StatusCode::FORBIDDEN);
        assert!(state.db.get_task("task_api_delete").unwrap().is_some());
        for _ in 0..2 {
            let response = delete_task(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into())).await.unwrap();
            assert_eq!(response.0["ok"],true);
        }
        let missing = get_task(State(state.clone()),headers_for("user_manager"),Path("task_api_delete".into()),Query(HashMap::new())).await.unwrap_err();
        assert_eq!(missing.status,StatusCode::NOT_FOUND);
        let denied_retry = delete_task(State(state.clone()),headers_for("user_outsider"),Path("task_api_delete".into())).await.unwrap_err();
        assert_eq!(denied_retry.status,StatusCode::NOT_FOUND);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod followup_goal_tests {
    use super::*;

    #[tokio::test]
    async fn new_main_message_reopens_goal_before_planning_and_keeps_pending_review() {
        let dir = std::env::temp_dir().join(format!("af-followup-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("af.yaml");
        std::fs::write(&config_path, format!("projectId: followup-test\ndataDir: {}\nscenario:\n  dir: {}\n", dir.display(), dir.join("no-import").display())).unwrap();
        let config = crate::config::load_config(Some(config_path.to_str().unwrap()),None).unwrap();
        let state = AppState::new(config).unwrap();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES ('followup','followup','original goal','user_manager','DELIVERED','s','s','now','now')", [])?;
            for permission in ["view","operate"] {
                tx.tx.execute("INSERT INTO task_access VALUES ('followup','user_manager',?)",params![permission])?;
            }
            tx.tx.execute("INSERT INTO executions(id,task_id,session_id,role,status,run_state,cleanup_state,created_at,updated_at) VALUES ('main','followup','s','main','ACTIVE','IDLE','PRESENT','now','now')", [])?;
            // An unresolved review must survive the new goal. It also prevents
            // this API regression from starting an external model process.
            tx.tx.execute("INSERT INTO human_requests(id,task_id,execution_id,kind,status,title,body,expires_at,meta,created_at) VALUES ('review','followup','main','checkpoint','PENDING','review','review','future','{\"checkpointId\":\"review\"}','now')", [])?;
            Ok(())
        }).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE,format!("af_session={}",create_session_token(&state.config,"user_manager")).parse().unwrap());
        for status in ["DELIVERED", "REVIEWING"] {
            state.db.write(|tx| {tx.tx.execute("UPDATE tasks SET status=? WHERE id='followup'",params![status])?;Ok(())}).unwrap();
            let _ = add_message(State(state.clone()),headers.clone(),Path("followup".into()),Json(MessageInput {content:"新的用户问题".into(),client_message_id:None,target_role:None})).await.unwrap();
            assert_eq!(state.db.get_task("followup").unwrap().unwrap()["status"], "ACTIVE");
            assert_eq!(state.db.read_conn().query_row("SELECT status FROM human_requests WHERE id='review'",[],|r|r.get::<_,String>(0)).unwrap(), "PENDING");
        }
        state.db.write(|tx| {tx.tx.execute("UPDATE tasks SET status='STOPPED' WHERE id='followup'",[])?;Ok(())}).unwrap();
        let error = add_message(State(state.clone()),headers,Path("followup".into()),Json(MessageInput {content:"不能恢复已停止任务".into(),client_message_id:None,target_role:None})).await.unwrap_err();
        assert_eq!(error.status,StatusCode::CONFLICT);
        assert_eq!(state.db.get_task("followup").unwrap().unwrap()["status"], "STOPPED");
    }
}
