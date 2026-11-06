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
use crate::scenario::digest_text;
use crate::simulation::{self, AppState};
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
    if state.db.get_task(task_id)?.is_none() {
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
    let roles: Vec<Value> = {
        let mut ids: Vec<String> = state.scenario.roles.keys().cloned().collect();
        ids.sort();
        ids.into_iter()
            .map(|id| {
                json!({
                    "id": id,
                    "tools": state.scenario.roles[&id].tools,
                })
            })
            .collect()
    };
    Json(json!({
        "projectId": state.config.project_id,
        "scenario": {
            "id": state.scenario.id,
            "version": state.scenario.version,
            "digest": state.scenario.digest,
            "roles": roles,
            "approvalRequired": state.scenario.approval_required,
            "limits": state.scenario.limits,
        },
        "piMode": state.config.pi.mode,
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
                let mut stmt = tx.tx.prepare("SELECT id FROM tasks")?;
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
    )?))
}

#[derive(Deserialize)]
struct ProfileUpdateInput {
    #[serde(default)]
    name: String,
    #[serde(rename = "maxTokens", default)]
    max_tokens: Option<u32>,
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
    Ok(Json(state.settings.save_agent(body, true)?))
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
    Ok(Json(state.settings.save_agent(body, false)?))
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
    Ok(Json(state.settings.delete_agent(&id)?))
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
    let title = if body.title.trim().is_empty() {
        "信贷调查报告".to_string()
    } else {
        body.title
    };
    let goal = if body.goal.trim().is_empty() {
        "根据材料生成信贷调查报告。".to_string()
    } else {
        body.goal
    };
    let request_hash = digest_text(&format!("{}:{}", title, goal));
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
    let snapshot_rel = state
        .scenario
        .materialize(&state.task_fs.task_dir(&task_id))?;
    let main_tools = state
        .scenario
        .role_tools("main", &state.settings.role_tool_map());
    let session_id = new_id("sess");
    let execution_id = new_id("exec");
    let model_profile = state.settings.default_profile_for_new_task();
    let manifest = serde_json::to_string(&state.scenario.manifest)?;
    let now = now_iso();
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT OR IGNORE INTO scenario_snapshots (id,scenario_id,version,digest,manifest,root_rel_dir,created_at)
             VALUES (?,?,?,?,?,?,?)",
            params![
                state.scenario.snapshot_id,
                state.scenario.id,
                state.scenario.version,
                state.scenario.digest,
                manifest,
                snapshot_rel,
                now
            ],
        )?;
        tx.tx.execute(
            "INSERT INTO tasks
              (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at)
             VALUES (?,?,?,?, 'CREATED', ?,?,1,0,0,0,0,?, '{}', ?,?)",
            params![
                task_id,
                title,
                goal,
                user.id,
                state.scenario.id,
                state.scenario.snapshot_id,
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
                "scenarioId": state.scenario.id,
                "scenarioVersion": state.scenario.version,
                "scenarioDigest": state.scenario.digest,
                "scenarioSnapshotId": state.scenario.snapshot_id,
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

async fn get_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_user(&state, &headers)?;
    Ok(Json(snapshot_for(&state, &user, &task_id)?))
}

fn resolve_mention(state: &AppState, content: &str) -> Option<String> {
    let trimmed = content.trim_start();
    let rest = trimmed.strip_prefix('@')?;
    let mut candidates: Vec<(String, String)> = vec![("main".into(), "主 Agent".into())];
    for (id, role) in &state.scenario.roles {
        if let Some(name) = &role.name {
            candidates.push((id.clone(), name.clone()));
            candidates.push((id.clone(), name.replace(' ', "")));
        }
        candidates.push((id.clone(), id.clone()));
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
        .or_else(|| resolve_mention(&state, &body.content));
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
                status=CASE WHEN status IN ('CREATED','NEEDS_ATTENTION') THEN 'ACTIVE' ELSE status END,
                updated_at=? WHERE id=?",
            params![body.content, now_iso(), task_id],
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
    simulation::handle_user_message_with_target(
        &state,
        &task_id,
        &body.content,
        Some(&target_role),
    )?;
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
    if !crate::real::is_real(&state) {
        return Err(ApiError::conflict(
            "SIMULATED",
            "manual rework endpoint is only available in real mode",
        ));
    }
    let result =
        crate::real::force_rework(&state, &task_id, body.content).map_err(ApiError::from)?;
    Ok(Json(result))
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
        }
    }
    let bytes = bytes.ok_or_else(|| ApiError::bad_request("multipart file field is required"))?;
    if bytes.len() > state.config.materials.max_file_bytes {
        return Err(ApiError::bad_request("file is too large"));
    }
    let uploaded = materials::upload(
        &state.db,
        &state.blobs,
        &task_id,
        &user.id,
        &filename,
        mime.as_deref(),
        &bytes,
        client_material_id.as_deref(),
    )?;
    simulation::resume_if_materials_ready(&state, &task_id)?;
    Ok(Json(uploaded))
}

async fn load_samples(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    if !state.config.auth.allow_dev_login {
        return Err(ApiError::forbidden(
            "sample materials are only available in demo mode",
        ));
    }
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    let result = simulation::sample_materials(&state, &task_id, &user.id)?;
    simulation::resume_if_materials_ready(&state, &task_id)?;
    Ok(Json(result))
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
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE human_requests SET status='ANSWERED', answer=?, answered_by=?, answered_at=? WHERE id=? AND status='PENDING'",
            params![serde_json::to_string(&answer)?, user.id, answered_at, request_id],
        )?;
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
            simulation::archive_approved(&state, &task_id, &request, &user.id)?;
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
            state
                .db
                .set_sim_state(&task_id, json!({ "phase": "delivered" }))?;
        } else {
            simulation::audit_approval_rejected(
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
        simulation::answer_request_side_effects(&state, &task_id, &request, &answer)?;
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
    let stopped = simulation::mark_stopped(&state, &task_id)?;
    Ok(Json(
        json!({ "status": "STOPPED", "stoppedExecutions": stopped }),
    ))
}

async fn recover_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user(&state, &headers)?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    if let Err(err) = simulation::recover_main(&state, &task_id, &user.id) {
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
        if let Err(err) = simulation::recover_main(&state, &task_id, &user.id) {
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
        let new_exec = simulation::spawn_rework(&state, &task_id, &role, &execution_id)?;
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
    require_task_perm(&state, &user, &task_id, "operate")?;
    crate::real::stop_task(&state, &task_id);
    let task_dir = state.task_fs.task_dir(&task_id);
    state.db.write(|tx| {
        for table in [
            "artifact_versions",
            "artifacts",
            "evidence",
            "findings",
            "execution_results",
            "tool_calls",
            "human_requests",
            "messages",
            "context_entries",
            "context_snapshots",
            "plan_nodes",
            "plan_versions",
            "executions",
            "agent_sessions",
            "archives",
            "hidden_tasks",
            "usage_ledger",
            "task_access",
        ] {
            tx.tx.execute(
                &format!("DELETE FROM {} WHERE task_id=?", table),
                params![task_id],
            )?;
        }
        tx.tx
            .execute("DELETE FROM tasks WHERE id=?", params![task_id])?;
        Ok(())
    })?;
    let _ = std::fs::remove_dir_all(&task_dir);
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
    if let Err(err) =
        simulation::confirm_report(&state, &task_id, &user.id, &body.report_version_id)
    {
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
    Ok(Json(snapshot_for(&state, &user, &task_id)?))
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
    require_task_perm(&state, &user, &task_id, "view")?;
    let after: i64 = q.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let history = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT * FROM audit_events WHERE task_id=? AND seq>? ORDER BY seq LIMIT 2000",
            params![task_id, after],
        )
    })?;
    let mut rx = state.hub.subscribe();
    let mut delta_rx = state.delta_hub.subscribe();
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
                            if let Ok(text) = serde_json::to_string(&ev) {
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
    let result = crate::audit::export(&state.db, &state.blobs, &state.task_fs, &task_id, &user.id)?;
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

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/internal/health", get(internal_health))
        .route("/internal/credentials/renew", post(internal_renew))
        .route("/internal/tools/{tool_name}", post(internal_tool))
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
        .route(
            "/api/settings/agents/{agent_id}",
            put(update_agent).delete(delete_agent),
        )
        .route("/api/tasks", post(create_task))
        .route("/api/tasks/{task_id}", get(get_task))
        .route("/api/tasks/{task_id}/materials", post(upload_material))
        .route("/api/tasks/{task_id}/samples", post(load_samples))
        .route("/api/tasks/{task_id}/messages", post(add_message))
        .route("/api/tasks/{task_id}/rework", post(rework_task))
        .route(
            "/api/tasks/{task_id}/requests/{request_id}/answer",
            post(answer_request),
        )
        .route("/api/tasks/{task_id}/stop", post(stop_task))
        .route("/api/tasks/{task_id}/recover", post(recover_task))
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
        .route("/api/tasks/{task_id}/context", get(context))
        .with_state(state.clone());

    let dist = state.config.workbench_dist.clone();
    if dist.exists() {
        let index = dist.join("index.html");
        Router::new()
            .merge(api)
            .fallback_service(ServeDir::new(dist).not_found_service(ServeFile::new(index)))
    } else {
        api.fallback(|| async {
            Json(json!({
                "service": "agent-fabric",
                "message": "workbench is not built; run pnpm --filter @af/workbench build",
                "engine": "rust",
            }))
        })
    }
}
