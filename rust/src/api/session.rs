// Split from `api.rs` by resource (F-16).
use super::*;

#[derive(Deserialize, Default)]
pub(super) struct IncludeHidden {
    #[serde(rename = "includeHidden", default)]
    include_hidden: Option<String>,
}

pub(super) async fn session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<IncludeHidden>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
    let include_hidden = q.include_hidden.as_deref() == Some("1");
    let session_user = user.id.clone();
    let rows = state.db.read_async(move |c| {
        get_all_json(
            c,
            "SELECT t.*, EXISTS(SELECT 1 FROM hidden_tasks h WHERE h.task_id=t.id AND h.subject_id=?) AS hidden
               FROM tasks t
              WHERE EXISTS(SELECT 1 FROM task_access ta WHERE ta.task_id=t.id AND ta.subject_id=?)
                AND COALESCE(t.kind,'business')='business'
                AND NOT EXISTS(SELECT 1 FROM deleted_tasks d WHERE d.task_id=t.id)
                AND (?=1 OR NOT EXISTS(SELECT 1 FROM hidden_tasks h WHERE h.task_id=t.id AND h.subject_id=?))
              ORDER BY t.updated_at DESC LIMIT 200",
            params![session_user, session_user, if include_hidden { 1 } else { 0 }, session_user],
        )
    }).await?;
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
pub(super) struct LoginInput {
    #[serde(rename = "userId", default)]
    user_id: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

pub(super) fn session_response(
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

pub(super) async fn login(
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
    let row = state.db.read_async(move |conn| {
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
    }).await?;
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
pub(super) struct RegisterInput {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    name: String,
}

pub(super) async fn register(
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
    let (row_id, row_username, row_name, row_salt, row_hash) =
        (id.clone(), username.clone(), name.clone(), salt.clone(), hash.clone());
    let row_permissions = permissions.clone();
    let result = state.db.write_async(move |tx| {
        let local_count: i64 =
            tx.tx
                .query_row("SELECT COUNT(*) FROM local_users", [], |row| row.get(0))?;
        tx.tx.execute(
            "INSERT INTO local_users (id,username,display_name,password_salt,password_hash,created_at) VALUES (?,?,?,?,?,?)",
            params![row_id, row_username, row_name, row_salt, row_hash, created_at],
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
                for permission in &row_permissions {
                    tx.tx.execute(
                        "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                        params![task_id, row_id, permission],
                    )?;
                }
            }
        }
        Ok(())
    }).await;
    if let Err(err) = result {
        let message = err.to_string();
        if message.contains("UNIQUE constraint failed") {
            return Err(ApiError::conflict("USERNAME_TAKEN", "这个用户名已经被注册"));
        }
        return Err(ApiError::from(err));
    }
    Ok(session_response(&state, &id, &name, &permissions))
}

pub(super) async fn logout(headers: HeaderMap) -> ApiResult<Response> {
    ensure_origin(&headers)?;
    let mut response = json_response(json!({ "ok": true }));
    response.headers_mut().insert(
        header::SET_COOKIE,
        header::HeaderValue::from_static("af_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    );
    Ok(response)
}
