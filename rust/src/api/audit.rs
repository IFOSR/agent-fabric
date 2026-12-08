// Split from `api.rs` by resource (F-16).
use super::*;

pub(super) async fn artifact_download(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, version_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let (download_task, download_version) = (task_id.clone(), version_id.clone());
    let version = state.db.read_async(move |c| {
        get_json(
            c,
            "SELECT * FROM artifact_versions WHERE id=? AND task_id=?",
            params![download_version, download_task],
        )
    }).await?;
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

/// Map a submitted label back to the option's stable value. Requests created
/// before options carried values keep their labels, so both forms are accepted;
/// business decisions never depend on display text when a value exists.
pub(crate) fn normalize_answer_options(request: &Value, mut answer: Value) -> Value {
    let options: Vec<Value> = request["options"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    let mut labels: HashMap<String, String> = HashMap::new();
    for option in &options {
        if let (Some(label), Some(value)) = (option["label"].as_str(), option["value"].as_str()) {
            labels.insert(label.to_string(), value.to_string());
        }
    }
    if labels.is_empty() {
        return answer;
    }
    for key in ["value", "decision"] {
        if let Some(text) = answer[key].as_str() {
            if let Some(value) = labels.get(text) {
                answer[key] = json!(value);
            }
        }
    }
    if let Some(selected) = answer["selected"].as_array_mut() {
        for item in selected.iter_mut() {
            if let Some(text) = item.as_str() {
                if let Some(value) = labels.get(text) {
                    *item = json!(value);
                }
            }
        }
    }
    answer
}

pub(super) fn percent_encode(input: &str) -> String {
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

pub(super) async fn lineage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, finding_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    Ok(Json(crate::audit::lineage(
        &state.db,
        &task_id,
        &finding_id,
    )?))
}

pub(super) fn audit_read_error(error: anyhow::Error) -> ApiError {
    let message=error.to_string();
    if message.contains("版本不存在") || message.contains("没有该记录") {ApiError::not_found(message)} else {ApiError::internal(message)}
}

pub(super) fn audit_filter(q: &HashMap<String,String>) -> ApiResult<crate::audit_view::Filter> {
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
pub(super) async fn audit_overview(State(state):State<AppState>,headers:HeaderMap,Path(task):Path<String>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user_async(&state,&headers).await?;
    require_task_perm(&state,&user,&task,"audit")?;
    let filter=audit_filter(&q)?;
    let value=tokio::task::spawn_blocking(move || crate::audit_view::overview(&state.db,&task,filter.version.as_deref(),&state.config.users)).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(audit_read_error)?;
    Ok(Json(value))
}
pub(super) async fn audit_records(State(state):State<AppState>,headers:HeaderMap,Path(task):Path<String>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user_async(&state,&headers).await?;
    require_task_perm(&state,&user,&task,"audit")?;
    let filter=audit_filter(&q)?;
    let value=tokio::task::spawn_blocking(move || crate::audit_view::events(&state.db,&task,&filter,&state.config.users)).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(audit_read_error)?;
    Ok(Json(value))
}
pub(super) async fn audit_record(State(state):State<AppState>,headers:HeaderMap,Path((task,id)):Path<(String,String)>,Query(q):Query<HashMap<String,String>>) -> ApiResult<Json<Value>> {
    let user=require_user_async(&state,&headers).await?;
    require_task_perm(&state,&user,&task,"audit")?;
    let filter=audit_filter(&q)?;
    let value=tokio::task::spawn_blocking(move || crate::audit_view::detail(&state.db,&task,&id,filter.version.as_deref(),filter.upper,&state.config.users)).await.map_err(|e|ApiError::internal(e.to_string()))?.map_err(audit_read_error)?;
    Ok(Json(value))
}

pub(super) async fn audit_query(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn audit_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "export")?;
    let result = tokio::task::spawn_blocking(move || {
        // Audit export is a read-only projection: it must not serialize with
        // live task control paths.
        require_task_perm(&state, &user, &task_id, "export")?;
        crate::audit::export(&state.db, &state.blobs, &state.task_fs, &task_id, &user.id)
    }).await.map_err(|e|ApiError::internal(e.to_string()))??;
    Ok(Json(result))
}

pub(super) async fn export_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, export_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn export_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, export_id, rel)): Path<(String, String, String)>,
) -> ApiResult<Response> {
    let user = require_user_async(&state, &headers).await?;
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

pub(super) async fn archive_deliverable(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((task_id, deliverable_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "approve")?;
    Ok(Json(crate::runtime::archive_deliverable(
        &state,
        &task_id,
        &deliverable_id,
        &user.id,
    )?))
}

pub(super) async fn archives(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    Ok(Json(crate::audit::read_archives(&state.db, &task_id)?))
}

pub(super) async fn context(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_user_async(&state, &headers).await?;
    require_task_perm(&state, &user, &task_id, "view")?;
    let context_task = task_id.clone();
    let entries = state.db.read_async(move |c| {
        get_all_json(
            c,
            "SELECT * FROM context_entries WHERE task_id=? ORDER BY created_at, rowid",
            params![context_task],
        )
    }).await?;
    let snapshot_task = task_id.clone();
    let snapshots = state.db.read_async(move |c| {
        get_all_json(
            c,
            "SELECT id, execution_id, context_version, requirement_version, digest, created_at FROM context_snapshots WHERE task_id=? ORDER BY created_at",
            params![snapshot_task],
        )
    }).await?;
    Ok(Json(json!({ "entries": entries, "snapshots": snapshots })))
}

/* ------------------------------------------------------------------ *
 * router
 * ------------------------------------------------------------------ */

/* ------------------------------------------------------------------ *
 * scenario workspace API
 * ------------------------------------------------------------------ */
