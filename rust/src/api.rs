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

/// Async guard for request handlers: the session lookup and local-user query
/// run on the blocking pool, never on a Tokio worker.
async fn require_user_async(state: &AppState, headers: &HeaderMap) -> ApiResult<User> {
    let state = state.clone();
    let headers = headers.clone();
    tokio::task::spawn_blocking(move || require_user(&state, &headers))
        .await
        .map_err(|error| ApiError::internal(format!("session task failed: {error}")))?
}

async fn require_settings_user_async(state: &AppState, headers: &HeaderMap) -> ApiResult<User> {
    let state = state.clone();
    let headers = headers.clone();
    tokio::task::spawn_blocking(move || require_settings_user(&state, &headers))
        .await
        .map_err(|error| ApiError::internal(format!("session task failed: {error}")))?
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
        return Err(ApiError::forbidden("没有此任务的访问权限"));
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

/// Run a synchronous service call on the blocking pool. Scenario and delivery
/// projections read SQLite and the filesystem; they must not occupy a Tokio
/// worker while a request waits for them.
async fn blocking_api<T: Send + 'static>(
    f: impl FnOnce() -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|error| ApiError::internal(format!("blocking task failed: {error}")))?
}

async fn scenario_state_async(state: &AppState) -> ApiResult<Value> {
    let state = state.clone();
    blocking_api(move || scenario_state(&state)).await
}

async fn scenario_sources_async(state: &AppState) -> ApiResult<Vec<Value>> {
    let scenarios = state.scenarios.clone();
    blocking_api(move || scenarios.source_list()).await
}

async fn scenario_extensions_async(state: &AppState) -> ApiResult<Vec<Value>> {
    let scenarios = state.scenarios.clone();
    blocking_api(move || scenarios.extension_list()).await
}

async fn scenario_connections_async(state: &AppState) -> ApiResult<Vec<Value>> {
    let scenarios = state.scenarios.clone();
    blocking_api(move || scenarios.connection_list()).await
}

async fn scenario_revisions_async(state: &AppState) -> ApiResult<Vec<Value>> {
    let scenarios = state.scenarios.clone();
    blocking_api(move || scenarios.revision_history()).await
}

async fn domain_view_async(state: &AppState) -> ApiResult<Value> {
    let scenarios = state.scenarios.clone();
    blocking_api(move || scenarios.domain_view()).await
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


// F-16: handlers are grouped by resource; the router keeps one entry point.
mod actions;
mod audit;
mod domain;
mod events;
mod internal;
mod scenario;
mod session;
mod settings;
mod tasks;
mod verify;
use actions::*;
use audit::*;
use domain::*;
use events::*;
use internal::*;
use scenario::*;
use session::*;
use settings::*;
use tasks::*;
use verify::*;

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
    // One limit for every multipart endpoint: the deployment ceiling plus room
    // for multipart headers, so `materials.maxFileBytes` is not silently
    // pre-empted by a smaller framework default.
    let upload_limit = state
        .config
        .materials
        .max_file_bytes
        .saturating_add(4 * 1024 * 1024)
        .max(1024 * 1024);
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
                .layer(axum::extract::DefaultBodyLimit::max(upload_limit)),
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
            post(upload_material).layer(axum::extract::DefaultBodyLimit::max(upload_limit)),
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
mod event_protocol_tests {
    use super::resync_payload;

    #[test]
    fn lag_notice_names_task_cursor_and_lost_count() {
        let payload = resync_payload("task_x", 41, 7);
        assert_eq!(payload["taskId"], "task_x");
        assert_eq!(payload["cursor"], 41);
        assert_eq!(payload["skipped"], 7);
        assert_eq!(payload["reason"], "lagged");
    }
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
