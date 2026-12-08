// Split from `api.rs` by resource (F-16).
use super::*;

#[derive(Deserialize)]
pub(super) struct ReworkInput {
    #[serde(default)]
    content: Option<String>,
}

pub(super) async fn rework_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<ReworkInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn materials_overview(State(state):State<AppState>,headers:HeaderMap,Path(task):Path<String>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user_async(&state,&headers).await?;require_task_perm(&state,&user,&task,"view")?;
    let offset=q.get("offset").map(|v|v.parse::<i64>().ok().filter(|v|*v>=0).ok_or_else(||ApiError::bad_request("分页位置无效"))).transpose()?.unwrap_or(0);
    let filter=crate::materials_view::Filter{search:q.get("search").cloned().unwrap_or_default().chars().take(200).collect(),source:q.get("source").cloned().unwrap_or_default(),usage:q.get("usage").cloned().unwrap_or_default(),offset};
    let value=tokio::task::spawn_blocking(move ||crate::materials_view::overview(&state.db,&task,&filter)).await.map_err(|e|ApiError::internal(e.to_string()))??;Ok(Json(value))
}
pub(super) async fn material_detail(State(state):State<AppState>,headers:HeaderMap,Path((task,artifact)):Path<(String,String)>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user_async(&state,&headers).await?;require_task_perm(&state,&user,&task,"view")?;
    let value=tokio::task::spawn_blocking(move ||crate::materials_view::detail(&state.db,&task,&artifact,q.get("version").map(String::as_str))).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(|e|if e.to_string().contains("没有该"){ApiError::not_found(e.to_string())}else{ApiError::internal(e.to_string())})?;Ok(Json(value))
}

pub(super) async fn upload_material(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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
    if bytes.is_empty() {
        return Err(ApiError::bad_request("文件为空，无法作为材料上传"));
    }
    if bytes.len() > state.config.materials.max_file_bytes {
        return Err(ApiError::bad_request("文件超过大小限制"));
    }
    let uploaded=tokio::task::spawn_blocking(move || {
        require_task_perm(&state,&user,&task_id,"operate")?;
        materials::upload_target(&state.db,&state.blobs,&task_id,Actor::user(&user.id),&filename,mime.as_deref(),&bytes,client_material_id.as_deref(),origin_url.as_deref(),doc_type.as_deref(),target_artifact.as_deref()).map_err(|e|if e.to_string().contains("用户材料")||e.to_string().contains("仅用户提供"){ApiError::bad_request(e.to_string())}else{ApiError::from(e)})
    }).await.map_err(|e|ApiError::internal(e.to_string()))??;
    Ok(Json(uploaded))
}

pub(super) async fn answer_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, request_id)): Path<(String, String)>,
    Json(body): Json<AnswerInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    let perms = permissions_for(&state.db, &user, &task_id);
    let (lookup_task, lookup_request) = (task_id.clone(), request_id.clone());
    let request = state.db.read_async(move |c| {
        get_json(
            c,
            "SELECT * FROM human_requests WHERE id=? AND task_id=?",
            params![lookup_request, lookup_task],
        )
    }).await?;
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
    let answer = normalize_answer_options(
        &request,
        json!({
            "value": body.value,
            "selected": body.selected,
            "decision": body.decision,
            "note": body.note,
        }),
    );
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
            let approve_task = task_id.clone();
            state.db.write_async(move |tx| {
                tx.tx.execute(
                    "UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?",
                    params![now_iso(), approve_task],
                )?;
                tx.tx.execute(
                    "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND node_id='review'",
                    params![now_iso(), approve_task],
                )?;
                Ok(())
            }).await?;
        } else {
            runtime::audit_approval_rejected(
                &state,
                &task_id,
                &request,
                &user.id,
                body.note.as_deref(),
            )?;
            let (reject_request, reject_execution) =
                (request_id.clone(), request["execution_id"].as_str().unwrap_or("").to_string());
            state.db.write_async(move |tx| {
                tx.tx.execute(
                    "UPDATE human_requests SET status='REJECTED', answered_at=? WHERE id=?",
                    params![now_iso(), reject_request],
                )?;
                tx.tx.execute(
                    "UPDATE executions SET status='ACTIVE', run_state='IDLE', updated_at=? WHERE id=?",
                    params![now_iso(), reject_execution],
                )?;
                Ok(())
            }).await?;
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

pub(super) async fn stop_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    let perms = permissions_for(&state.db, &user, &task_id);
    if !perms.iter().any(|p| p == "stop") {
        return Err(ApiError::forbidden("missing stop permission"));
    }
    let stopped = runtime::mark_stopped(&state, &task_id)?;
    Ok(Json(
        json!({ "status": "STOPPED", "stoppedExecutions": stopped }),
    ))
}

pub(super) async fn resume_stopped_task(
    State(state): State<AppState>, headers: HeaderMap, Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user=require_user_async(&state,&headers).await?;
    require_task_perm(&state,&user,&task_id,"operate")?;
    runtime::resume_stopped(&state,&task_id,&user.id).map_err(|e|ApiError::conflict("STATE_CONFLICT",e.to_string()))?;
    Ok(Json(snapshot_for(&state,&user,&task_id)?))
}

pub(super) async fn recover_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    if let Err(err) = runtime::recover_main(&state, &task_id, &user.id) {
        return Err(ApiError::conflict("STATE_CONFLICT", err.to_string()));
    }
    Ok(Json(snapshot_for(&state, &user, &task_id)?))
}

pub(super) async fn recover_execution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, execution_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "operate")?;
    let mode = body["mode"].as_str().unwrap_or("main").to_string();
    if mode == "main" {
        if let Err(err) = runtime::recover_main(&state, &task_id, &user.id) {
            return Err(ApiError::conflict("STATE_CONFLICT", err.to_string()));
        }
    } else {
        let probe_execution = execution_id.clone();
        let role: String = state.db.read_async(move |c| {
            c.query_row(
                "SELECT role FROM executions WHERE id=?",
                params![probe_execution],
                |row| row.get(0),
            )
        }).await?;
        let (write_task, write_execution, write_user) =
            (task_id.clone(), execution_id.clone(), user.id.clone());
        let write_role = role.clone();
        state.db.write_async(move |tx| {
            tx.tx.execute(
                "UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now_iso(), write_execution],
            )?;
            tx.audit(
                &write_task,
                Some(&write_execution),
                Actor::user(&write_user),
                "execution.rework_requested",
                json!({ "mode": mode }),
            )?;
            Ok(())
        }).await?;
        let new_exec = runtime::spawn_rework(&state, &task_id, &role, &execution_id)?;
        let _ = new_exec;
    }
    Ok(Json(snapshot_for(&state, &user, &task_id)?))
}

pub(super) async fn delete_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn hide_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let (hide_task, hide_user) = (task_id.clone(), user.id.clone());
    state.db.write_async(move |tx| {
        tx.tx.execute(
            "INSERT OR IGNORE INTO hidden_tasks (task_id,subject_id,hidden_at) VALUES (?,?,?)",
            params![hide_task, hide_user, now_iso()],
        )?;
        tx.audit(
            &hide_task,
            None,
            Actor::user(&hide_user),
            "task.updated",
            json!({ "action": "hide_from_list" }),
        )?;
        Ok(())
    }).await?;
    Ok(Json(json!({ "ok": true })))
}

pub(super) async fn unhide_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let (show_task, show_user) = (task_id.clone(), user.id.clone());
    state.db.write_async(move |tx| {
        tx.tx.execute(
            "DELETE FROM hidden_tasks WHERE task_id=? AND subject_id=?",
            params![show_task, show_user],
        )?;
        tx.audit(
            &show_task,
            None,
            Actor::user(&show_user),
            "task.updated",
            json!({ "action": "show_in_list" }),
        )?;
        Ok(())
    }).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(super) struct ConfirmInput {
    #[serde(rename = "reportVersionId", default)]
    report_version_id: String,
}

pub(super) async fn confirm_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<ConfirmInput>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn grant_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    let owner_task = task_id.clone();
    let owner: String = state.db.read_async(move |c| {
        c.query_row(
            "SELECT owner_id FROM tasks WHERE id=?",
            params![owner_task],
            |row| row.get(0),
        )
    }).await?;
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
    let configured = state.config.users.iter().any(|u| u.id == subject_id);
    let local_subject = subject_id.to_string();
    let registered = if configured {
        false
    } else {
        state
            .db
            .read_async(move |c| {
                c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM local_users WHERE id=?)",
                    params![local_subject],
                    |row| row.get::<_, i64>(0),
                )
            })
            .await?
            != 0
    };
    if !configured && !registered {
        return Err(ApiError::not_found("用户不存在"));
    }
    let (grant_task, grant_subject) = (task_id.clone(), subject_id.to_string());
    let grant_permissions = permissions.clone();
    let grant_user = user.id.clone();
    state.db.write_async(move |tx| {
        for permission in &grant_permissions {
            tx.tx.execute(
                "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                params![grant_task, grant_subject, permission],
            )?;
        }
        tx.audit(
            &grant_task,
            None,
            Actor::user(&grant_user),
            "permission.granted",
            json!({ "subjectId": grant_subject, "permissions": grant_permissions }),
        )?;
        Ok(())
    }).await?;
    Ok(Json(json!({ "ok": true, "permissions": permissions })))
}

/* ------------------------------------------------------------------ *
 * events / artifacts / audit
 * ------------------------------------------------------------------ */
