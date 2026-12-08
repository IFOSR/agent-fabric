// Split from `api.rs` by resource (F-16).
use super::*;

pub(super) async fn scenario_events(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let _user = require_settings_user_async(&state, &headers).await?;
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
        let mut last_sent = 0i64;
        loop {
            tokio::select! {
                event = rx.recv() => match event {
                    Ok(ev) if ev.task_id == task => {
                        if ev.seq > last_sent { last_sent = ev.seq; }
                        if let Ok(text) = serde_json::to_string(&ev) {
                            yield Ok(Event::default().event("af.event").id(ev.seq.to_string()).data(text));
                        }
                    }
                    Ok(_) => {}
                    // A dropped event is a gap, not a no-op: tell the client so it
                    // refetches authoritative state instead of silently diverging.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        let payload = resync_payload(&task, last_sent, skipped);
                        yield Ok(Event::default().event("resync").data(payload.to_string()));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                delta = delta_rx.recv() => match delta {
                    Ok(delta) if delta["taskId"].as_str() == Some(task.as_str()) => {
                        yield Ok(Event::default().event("message.delta").data(delta.to_string()));
                    }
                    Ok(_) => {}
                    // A dropped event is a gap, not a no-op: tell the client so it
                    // refetches authoritative state instead of silently diverging.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        let payload = resync_payload(&task, last_sent, skipped);
                        yield Ok(Event::default().event("resync").data(payload.to_string()));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

pub(super) async fn get_scenario(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(scenario_state_async(&state).await?))
}

pub(super) async fn get_scenario_revision_diff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(revision_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(state.scenarios.revision_diff(&revision_id)?))
}

pub(super) async fn task_scenario_revisions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    Ok(Json(json!({ "revisions": scenario_revisions_async(&state).await? })))
}

pub(super) async fn create_scenario_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    let workspace = state.scenarios.bootstrap()?;
    Ok(Json(json!({
        "scenarioId": workspace.scenario_id,
        "builderTaskId": workspace.builder_task_id,
    })))
}

#[derive(Deserialize)]
pub(super) struct ScenarioMessageInput {
    #[serde(default)]
    content: String,
    #[serde(default, rename = "clientMessageId")]
    client_message_id: Option<String>,
}

pub(super) async fn post_scenario_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ScenarioMessageInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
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
    if let Some(client_id) = body.client_message_id.clone() {
        let dedupe_task = task_id.clone();
        if let Some(existing) = state.db.read_async(move |c| {
            get_json(
                c,
                "SELECT id FROM messages WHERE task_id=? AND client_message_id=?",
                params![dedupe_task, client_id],
            )
        }).await? {
            return Ok(Json(json!({
                "messageId": existing["id"],
                "deduplicated": true,
                "state": scenario_state_async(&state).await?,
            })));
        }
    }
    let session_task = task_id.clone();
    let session_id: String = state.db.read_async(move |c| {
        c.query_row(
            "SELECT session_id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1",
            params![session_task],
            |row| row.get(0),
        )
    }).await?;
    let execution_task = task_id.clone();
    let execution_id: Option<String> = state
        .db
        .read_async(move |c| {
            crate::db::get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1",
                params![execution_task],
            )
        })
        .await
        .ok()
        .flatten()
        .and_then(|r| r["id"].as_str().map(ToString::to_string));
    let message_id = new_id("msg");
    let (write_msg, write_task, write_session, write_execution) =
        (message_id.clone(), task_id.clone(), session_id.clone(), execution_id.clone());
    let (write_content, write_client, write_user) =
        (content.clone(), body.client_message_id.clone(), user.id.clone());
    state.db.write_async(move |tx| {
        tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,client_message_id,created_at)
             VALUES (?,?,?,?, 'user','user',?,?,?)",
            params![
                write_msg,
                write_task,
                write_session,
                write_execution,
                write_content,
                write_client,
                now_iso()
            ],
        )?;
        tx.audit(
            &write_task,
            write_execution.as_deref(),
            Actor::user(&write_user),
            "scenario.message",
            json!({ "messageId": write_msg, "chars": write_content.chars().count() }),
        )?;
        Ok(())
    }).await?;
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
        "state": scenario_state_async(&state).await?,
    })))
}

pub(super) async fn answer_scenario_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(body): Json<AnswerInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    let workspace = state.scenarios.bootstrap()?;
    let task_id = workspace
        .builder_task_id
        .ok_or_else(|| ApiError::internal("builder task missing"))?;
    let (lookup_task, lookup_request) = (task_id.clone(), request_id.clone());
    let request = state.db.read_async(move |c| {
        get_json(
            c,
            "SELECT * FROM human_requests WHERE id=? AND task_id=?",
            params![lookup_request, lookup_task],
        )
    }).await?;
    let request = request.ok_or_else(|| ApiError::not_found("request not found"))?;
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
    let (write_answer_id, write_user, write_at) =
        (request_id.clone(), user.id.clone(), answered_at.clone());
    let write_answer = answer.clone();
    let (audit_task, audit_user, audit_answer) = (task_id.clone(), user.id.clone(), answer.clone());
    let audit_execution = request["execution_id"].as_str().unwrap_or("").to_string();
    let audit_kind = request["kind"].clone();
    state.db.write_async(move |tx| {
        tx.tx.execute(
            "UPDATE human_requests SET status='ANSWERED', answer=?, answered_by=?, answered_at=? WHERE id=? AND status='PENDING'",
            params![
                serde_json::to_string(&write_answer)?,
                write_user,
                write_at,
                write_answer_id
            ],
        )?;
        tx.audit(
            &audit_task,
            Some(&audit_execution),
            Actor::user(&audit_user),
            "request.answered",
            json!({ "requestId": write_answer_id, "kind": audit_kind, "answer": audit_answer }),
        )?;
        Ok(())
    }).await?;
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
    Ok(Json(scenario_state_async(&state).await?))
}

pub(super) async fn recover_scenario(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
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
        return Ok(Json(scenario_state_async(&state).await?));
    }
    let answer_task = task_id.clone();
    let last_answer_row: Option<Value> = state.db.read_async(move |c| {
        get_json(
            c,
            "SELECT answer, meta, title FROM human_requests WHERE task_id=? AND status='ANSWERED' ORDER BY answered_at DESC LIMIT 1",
            params![answer_task],
        )
    }).await?;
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
    Ok(Json(scenario_state_async(&state).await?))
}

pub(super) async fn upload_scenario_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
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

pub(super) async fn list_scenario_sources(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(json!({ "sources": scenario_sources_async(&state).await? })))
}

#[derive(Deserialize, Default)]
pub(super) struct SourceQuery {
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default, rename = "maxChars")]
    max_chars: Option<usize>,
}

pub(super) async fn read_scenario_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(source_id): Path<String>,
    Query(q): Query<SourceQuery>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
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
pub(super) struct ExcludeInput {
    #[serde(default = "default_true_value")]
    excluded: bool,
}
pub(super) fn default_true_value() -> bool {
    true
}

pub(super) async fn exclude_scenario_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(source_id): Path<String>,
    Json(body): Json<ExcludeInput>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    crate::scenario::sources::set_excluded(&state.scenarios, &source_id, body.excluded)?;
    Ok(Json(
        json!({ "ok": true, "sources": scenario_sources_async(&state).await? }),
    ))
}

pub(super) async fn create_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    let draft = state.scenarios.create_draft(&user.id, true)?;
    Ok(Json(draft))
}

pub(super) async fn get_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    let draft = state.scenarios.get_draft(&draft_id)?;
    let editable = state.scenarios.editable_from_draft(&draft_id)?;
    Ok(Json(json!({
        "draft": draft,
        "editable": editable,
        "validation": state.scenarios.validate(&editable),
    })))
}

pub(super) async fn preview_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(state.scenarios.preview(&draft_id)?))
}

#[derive(Deserialize)]
pub(super) struct DraftPatchInput {
    #[serde(rename = "baseSeq", default)]
    base_seq: Option<i64>,
    #[serde(default)]
    patch: Value,
    #[serde(default)]
    manual: Option<bool>,
}

pub(super) async fn patch_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
    Json(body): Json<DraftPatchInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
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

pub(super) async fn validate_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    let editable = state.scenarios.editable_from_draft(&draft_id)?;
    Ok(Json(json!({
        "draftId": draft_id,
        "validation": state.scenarios.validate(&editable),
        "preview": state.scenarios.preview(&draft_id)?,
    })))
}

pub(super) async fn diff_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(state.scenarios.diff(&draft_id)?))
}

#[derive(Deserialize)]
pub(super) struct ApplyDraftInput {
    #[serde(default, rename = "baseSeq")]
    base_seq: Option<i64>,
    #[serde(default, rename = "previewDigest")]
    preview_digest: Option<String>,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: Option<String>,
}

pub(super) async fn apply_scenario_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(draft_id): Path<String>,
    Json(body): Json<ApplyDraftInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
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
        "state": scenario_state_async(&state).await?,
    })))
}

pub(super) async fn upload_scenario_extension(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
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
        "extensions": scenario_extensions_async(&state).await?,
    })))
}

pub(super) async fn list_scenario_extensions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(json!({
        "extensions": scenario_extensions_async(&state).await?,
        "connections": scenario_connections_async(&state).await?,
    })))
}

#[derive(Deserialize)]
pub(super) struct ConnectionInput {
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

pub(super) async fn create_scenario_connection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ConnectionInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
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

pub(super) async fn verify_scenario_connection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(connection_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    let service = state.scenarios.clone();
    let result = tokio::task::spawn_blocking(move || service.verify_connection(&connection_id))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(result))
}

pub(super) async fn revoke_scenario_connection(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(connection_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(
        state
            .scenarios
            .revoke_connection(&connection_id, &user.id)?,
    ))
}

pub(super) async fn export_scenario(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(state.scenarios.export_current()?))
}
