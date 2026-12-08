// Split from `api.rs` by resource (F-16).
use super::*;

pub(super) async fn get_settings(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let _user = require_user_async(&state, &headers).await?;
    Ok(Json(state.settings.get()))
}

pub(super) async fn put_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SettingsUpdateInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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
pub(super) struct ProviderInput {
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

pub(super) async fn add_provider(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ProviderInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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
pub(super) struct DiscoverInput {
    #[serde(rename = "baseUrl", default)]
    base_url: String,
    #[serde(rename = "apiKey", default)]
    api_key: String,
    #[serde(default)]
    api: Option<String>,
    #[serde(rename = "providerId", default)]
    provider_id: Option<String>,
}

pub(super) fn normalize_model_list(value: &Value) -> Vec<Value> {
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

pub(super) async fn discover_models(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DiscoverInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn update_provider(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ProviderInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn delete_provider(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.delete_provider(&id)?))
}

#[derive(Deserialize)]
pub(super) struct ProfileInput {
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

pub(super) async fn add_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ProfileInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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
pub(super) struct ProfileUpdateInput {
    #[serde(default)]
    name: String,
    #[serde(rename = "maxTokens", default)]
    max_tokens: Option<u32>,
    #[serde(rename = "contextWindow", default)]
    context_window: Option<u32>,
}

pub(super) async fn update_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ProfileUpdateInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn delete_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.delete_profile(&id)?))
}

pub(super) async fn create_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<AgentInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    if body.id.trim().is_empty() {
        return Err(ApiError::bad_request("agent id is required"));
    }
    body.enabled = Some(body.enabled.unwrap_or(true));
    Ok(Json(state.settings.save_agent(&user.id, body, true)?))
}

pub(super) async fn update_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(mut body): Json<AgentInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    body.id = id;
    Ok(Json(state.settings.save_agent(&user.id, body, false)?))
}

#[derive(Deserialize)]
pub(super) struct AgentDisplayColorInput {
    color: Value,
}

pub(super) async fn update_agent_display_color(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AgentDisplayColorInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn delete_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    if !user.has("settings:manage") {
        return Err(ApiError::forbidden("missing settings:manage"));
    }
    Ok(Json(state.settings.delete_agent(&user.id, &id)?))
}

/* ------------------------------------------------------------------ *
 * tasks
 * ------------------------------------------------------------------ */
