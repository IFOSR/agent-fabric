// Split from `api.rs` by resource (F-16).
use super::*;

pub(super) fn task_create_idempotent(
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

pub(super) async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateTaskInput>,
) -> ApiResult<Response> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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
    let task_id_for_write = task_id.clone();
    let user_id_for_write = user.id.clone();
    let grant_permissions = state.config.policies.grant_creator_permissions.clone();
    let rerun_of = body.rerun_of_task_id.clone();
    let main_tools_for_audit = main_tools.clone();
    state.db.write_async(move |tx| {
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
                task_id_for_write,
                title,
                goal,
                user_id_for_write,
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
            params![session_id, task_id_for_write, format!("sessions/{}", session_id), execution_id, now],
        )?;
        tx.tx.execute(
            "INSERT INTO executions
              (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
             VALUES (?,?,?,NULL, 'main', 'CREATED','IDLE','PRESENT',1,NULL,NULL,NULL,?,?,?)",
            params![
                execution_id,
                task_id_for_write,
                session_id,
                serde_json::to_string(&main_tools)?,
                now,
                now
            ],
        )?;
        for permission in &grant_permissions {
            tx.tx.execute(
                "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                params![task_id_for_write, user_id_for_write, permission],
            )?;
        }
        tx.audit(
            &task_id_for_write,
            None,
            Actor::user(&user_id_for_write),
            "task.created",
            json!({
                "title": title,
                "goal": goal,
                "scenarioId": scenario_id,
                "scenarioVersion": scenario_version,
                "scenarioDigest": scenario_digest,
                "scenarioRevisionId": revision_id,
                "scenarioSnapshotId": snapshot_id,
                "rerunOfTaskId": rerun_of,
                "implementation": crate::composition::implementation(),
            }),
        )?;
        tx.audit(
            &task_id_for_write,
            Some(&execution_id),
            Actor::af(),
            "execution.created",
            json!({ "role": "main", "generation": 1, "allowedTools": main_tools_for_audit }),
        )?;
        tx.audit(
            &task_id_for_write,
            None,
            Actor::af(),
            "permission.granted",
            json!({ "subjectId": user_id_for_write, "permissions": grant_permissions }),
        )?;
        Ok(())
    }).await?;
    let snapshot = build_snapshot(
        &state.db,
        &task_id,
        &user.id,
        permissions_for(&state.db, &user, &task_id),
    )?;
    if let Some(key) = &idempotency_key {
        let _ = state.db.write_logged(|tx| {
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

pub(super) async fn get_task_thinking(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn get_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn delivery_overview(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
    Query(query): Query<HashMap<String,String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn execution_history(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
    Query(query): Query<HashMap<String,String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn delivery_basis(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
    Query(query): Query<HashMap<String,String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let version = query.get("version").cloned().ok_or_else(|| ApiError::not_found("请选择交付版本"))?;
    let section = query.get("section").and_then(|s|s.parse::<usize>().ok()).ok_or_else(|| ApiError::not_found("请选择本版章节"))?;
    let value = tokio::task::spawn_blocking(move || crate::delivery_view::basis(&state.db, &task_id, &version, section))
        .await.map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|e| if e.to_string().contains("版本不存在") || e.to_string().contains("本版没有") { ApiError::not_found("本版没有该交付或章节") } else { ApiError::internal(e.to_string()) })?;
    Ok(Json(value))
}

pub(super) async fn result_preview(
    State(state): State<AppState>, headers: HeaderMap,
    Path((task_id, result_id)): Path<(String,String)>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state,&headers).await?;
    require_task_perm(&state,&user,&task_id,"view")?;
    let exists: bool = state.db.read(|conn| conn.query_row("SELECT EXISTS(SELECT 1 FROM execution_results WHERE task_id=? AND id=?)",params![task_id,result_id],|row|row.get(0)))?;
    if !exists { return Err(ApiError::new(StatusCode::NOT_FOUND,"RESULT_NOT_FOUND","本任务没有该成果")); }
    let value = tokio::task::spawn_blocking(move || crate::real::preview_result(&state,&task_id,&result_id))
        .await.map_err(|error| ApiError::internal(format!("读取成果失败：{error}")))??;
    Ok(Json(value))
}

pub(super) fn resolve_mention(state: &AppState, task_id: &str, content: &str) -> Option<String> {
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

pub(super) async fn add_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<MessageInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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
        let (probe_task, probe_role) = (task_id.clone(), target_role.clone());
        state.db.read_async(move |c| {
            get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![probe_task, probe_role],
            )
        }).await?.and_then(|row| row["id"].as_str().map(ToString::to_string))
    };
    if target_execution.is_none() {
        // A mention without an existing execution falls back to the main Agent.
        target_role = "main".into();
    }
    let main_task = task_id.clone();
    let main_execution: String = state.db.read_async(move |c| {
        c.query_row(
            "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![main_task],
            |row| row.get(0),
        )
    }).await?;
    let message_execution = target_execution.unwrap_or_else(|| main_execution.clone());
    let session_probe = message_execution.clone();
    let session_id: String = state.db.read_async(move |c| {
        c.query_row(
            "SELECT session_id FROM executions WHERE id=?",
            params![session_probe],
            |row| row.get(0),
        )
    }).await?;
    let message_id = new_id("msg");
    let (write_task, write_session, write_execution) =
        (task_id.clone(), session_id.clone(), message_execution.clone());
    let (write_user, write_target) = (user.id.clone(), target_role.clone());
    let (write_content, write_client_id) = (body.content.clone(), body.client_message_id.clone());
    let write_message_id = message_id.clone();
    let round_intent = crate::intent::classify(&body.content).as_str().to_string();
    state.db.write_async(move |tx| {
        tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,client_message_id,created_at)
             VALUES (?,?,?,?, 'user','user',?,?,?)",
            params![
                write_message_id,
                write_task,
                write_session,
                write_execution,
                write_content,
                write_client_id,
                now_iso()
            ],
        )?;
        tx.tx.execute(
            "UPDATE tasks SET goal=CASE WHEN goal='' OR goal='用户将在对话中说明任务需求。' THEN ? ELSE goal END,
                status=CASE WHEN status IN ('CREATED','NEEDS_ATTENTION') OR (?='main' AND status IN ('DELIVERED','REVIEWING')) THEN 'ACTIVE' ELSE status END,
                round_intent=?, round_intent_message_id=?, updated_at=? WHERE id=?",
            params![write_content, write_target, round_intent, write_message_id, now_iso(), write_task],
        )?;
        tx.audit(
            &write_task,
            Some(&write_execution),
            Actor::user(&write_user),
            "message.user",
            json!({ "messageId": write_message_id, "chars": write_content.chars().count(), "targetRole": write_target }),
        )?;
        Ok(())
    }).await?;
    runtime::handle_user_message_with_target(&state, &task_id, &body.content, Some(&target_role))?;
    let cursor = state
        .db
        .get_task(&task_id)?
        .map(|t| t["event_seq"].as_i64().unwrap_or(0))
        .unwrap_or(0);
    Ok(Json(json!({ "messageId": message_id, "cursor": cursor })))
}
