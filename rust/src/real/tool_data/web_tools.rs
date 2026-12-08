// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

/// Web options for one tool call, with the DeepSeek key inherited from the
/// provider registry AF already configured for this task's model profile.
/// `web.deepseekApiKey` / `DEEPSEEK_API_KEY` still win when set explicitly.
pub(crate) fn web_options(state: &AppState, id: &ExecIdentity) -> web::WebOptions {
    let mut opts = web::WebOptions::from_config(&state.config);
    if opts.deepseek_api_key.trim().is_empty() {
        let providers = state.settings.providers();
        let providers = providers.as_array().cloned().unwrap_or_default();
        let profile_id = task_row(&state.db, &id.task_id)
            .ok()
            .and_then(|task| {
                task["model_profile"]
                    .as_str()
                    .map(str::to_string)
                    .filter(|id| !id.is_empty())
            })
            .unwrap_or_else(|| state.settings.model_profile());
        let provider_id = state
            .settings
            .profile(&profile_id)
            .and_then(|profile| profile["provider"].as_str().map(str::to_string));
        if let Some((key, base)) = web::deepseek_credentials(&providers, provider_id.as_deref()) {
            opts.deepseek_api_key = key;
            if let Some(base) = web::normalise_api_base(&base) {
                opts.deepseek_base_url = base;
            }
        }
    }
    opts
}

pub(crate) fn tool_web_search(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let query = args["query"].as_str().unwrap_or("").trim().to_string();
    if query.is_empty() {
        bail!("query required");
    }
    let opts = web_options(state, id);
    if opts.max_results == 0 {
        bail!("网页搜索不可用：web.maxResults 必须大于 0；请修正服务配置后重试");
    }
    let limit = args["limit"]
        .as_u64()
        .unwrap_or(opts.max_results as u64)
        .clamp(1, opts.max_results as u64) as usize;
    // The DeepSeek reranker accepts the user's original question to sharpen
    // intent. The agent may pass it explicitly; otherwise the task goal is a
    // faithful stand-in.
    let ori_question = args["oriQuestion"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_string)
        .or_else(|| {
            task_row(&state.db, &id.task_id)
                .ok()
                .and_then(|task| task["goal"].as_str().map(str::to_string))
        });
    let outcome = web::search(&query, limit, ori_question.as_deref(), &opts)?;
    let mut payload = json!({
        "query": query,
        "engine": outcome.engine,
        "results": outcome.results.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
    });
    if !outcome.fallbacks.is_empty() {
        if let Some(map) = payload.as_object_mut() {
            map.insert("degraded".into(), json!(true));
            map.insert("fallbacks".into(), json!(outcome.fallbacks));
        }
    }
    Ok(payload)
}

pub(crate) fn lookup_cached_web_source(
    conn: &rusqlite::Connection,
    task_id: &str,
    url: &str,
) -> rusqlite::Result<Option<Value>> {
    if let Some(exact) = get_json(
        conn,
        "SELECT id,meta,blob_digest FROM artifact_versions WHERE task_id=? AND kind='web_source' AND (json_extract(meta,'$.url')=? OR json_extract(meta,'$.requestUrl')=?) ORDER BY created_at DESC,rowid DESC LIMIT 1",
        params![task_id, url, url],
    )? {
        return Ok(Some(exact));
    }
    let Some(norm) = web::normalize_cache_url(url) else {
        return Ok(None);
    };
    if let Some(by_norm) = get_json(
        conn,
        "SELECT id,meta,blob_digest FROM artifact_versions WHERE task_id=? AND kind='web_source' AND (json_extract(meta,'$.normalizedUrl')=? OR json_extract(meta,'$.normalizedRequestUrl')=?) ORDER BY created_at DESC,rowid DESC LIMIT 1",
        params![task_id, norm, norm],
    )? {
        return Ok(Some(by_norm));
    }
    let alt = if let Some(rest) = norm.strip_prefix("https://") {
        Some(format!("http://{rest}"))
    } else {
        None
    };
    if let Some(alt_url) = alt {
        return get_json(
            conn,
            "SELECT id,meta,blob_digest FROM artifact_versions WHERE task_id=? AND kind='web_source' AND (json_extract(meta,'$.url') IN (?,?) OR json_extract(meta,'$.requestUrl') IN (?,?)) ORDER BY created_at DESC,rowid DESC LIMIT 1",
            params![task_id, norm, alt_url, norm, alt_url],
        );
    }
    Ok(None)
}

pub(crate) fn is_circuit_breaker_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("error sending request")
        || lower.contains("connection refused")
        || lower.contains("http 502")
        || lower.contains("http 503")
        || lower.contains("http 504")
        || lower.contains("http 522")
        || msg.contains("来源网站拒绝自动访问")
        || msg.contains("来源返回错误页或访问验证页")
}

pub(crate) fn tool_web_fetch(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let url = args["url"].as_str().unwrap_or("");
    // Paging reads one immutable task source. Previously each offset fetched
    // and duplicated the entire document (dozens of network calls).
    if args["refresh"] != true {
        let cached = state.db.read(|c| lookup_cached_web_source(c, &id.task_id, url))?;
        if let Some(cached) = cached {
            let bytes = state.blobs.read(cached["blob_digest"].as_str().unwrap_or(""))?;
            web::validate_source_text(&String::from_utf8_lossy(&bytes))?;
            let mut read = args.clone();
            read["materialVersionId"] = cached["id"].clone();
            let mut response = tool_material_read(state, id, &read)?;
            let meta: Value = serde_json::from_str(cached["meta"].as_str().unwrap_or("{}"))?;
            response["url"] = meta["url"].clone();
            response["title"] = meta["title"].clone();
            response["engine"] = json!("task_source_cache");
            response["cached"] = json!(true);
            response["sourceArtifactVersionId"] = cached["id"].clone();
            response["authority"] = json!(crate::source::authority_with(
                &materials::task_authority_policy(&state.db, &id.task_id),
                "web_source",
                &meta,
                meta["title"].as_str().unwrap_or(""),
            ));
            if meta["extractionVersion"].is_null() {
                response["extractionHint"] = json!("这是旧版提取的不可变来源。若表格相邻列数字连在一起，改读原始 PDF，并用 refresh=true、offset=0 重新提取；新的 PDF 提取保留列间隔。不能拆猜数字或修改旧证据摘录。");
            }
            return Ok(response);
        }
    }
    let host = web::url_host(url);
    if args["refresh"] != true {
        if let Some(ref h) = host {
            if state.real.is_host_tripped(&id.task_id, h) {
                bail!(
                    "域名 {} 在本任务中已连续多次超时或拒绝自动访问，已触发快速熔断跳过；请直接换用其他可访问来源（如需强制重试可传 refresh=true）",
                    h
                );
            }
        }
    }
    let opts = web_options(state, id);
    let page = match web::fetch(url, &opts) {
        Ok(page) => {
            if let Some(ref h) = host {
                state.real.reset_host_failure(&id.task_id, h);
            }
            page
        }
        Err(err) => {
            if let Some(ref h) = host {
                if is_circuit_breaker_error(&err.to_string()) {
                    state.real.record_host_failure(&id.task_id, h);
                }
            }
            return Err(err);
        }
    };
    let title = if page.title.trim().is_empty() || page.title.contains('\u{FFFD}') {
        reqwest::Url::parse(&page.url)
            .ok()
            .and_then(|u| u.host_str().map(|h| format!("公开来源 · {}", h)))
            .unwrap_or_else(|| "公开来源".into())
    } else {
        page.title.clone()
    };
    let engine = page.engine.clone();
    let fallbacks = page.fallbacks.clone();
    let full = page.text;
    let _publication = state.blobs.publication();
    crate::deletion::require_live_task(&state.db, &id.task_id)?;
    let (digest, size) = state.blobs.put_text(&full)?;
    // If another mirror URL in this task already materialized the exact same
    // extracted text blob, reuse that immutable artifact version instead of
    // storing duplicate copies and splitting evidence across mirrors.
    let existing_same_blob = if args["refresh"] != true {
        state.db.read(|c| {
            get_json(
                c,
                "SELECT id, meta FROM artifact_versions WHERE task_id=? AND kind='web_source' AND blob_digest=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![id.task_id, digest],
            )
        })?
    } else {
        None
    };
    let (version_id, reused_blob) = if let Some(existing) = existing_same_blob {
        (
            existing["id"].as_str().unwrap_or("").to_string(),
            true,
        )
    } else {
        let version_id = new_id("artv");
        let artifact_id = new_id("art");
        let now = now();
        let meta = json!({
            "url": page.url,
            "requestUrl": url,
            "normalizedUrl": web::normalize_cache_url(&page.url),
            "normalizedRequestUrl": web::normalize_cache_url(url),
            "title": title,
            "retrievedAt": now,
            "engine": engine,
            "extractionVersion": "layout-v1"
        });
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'web_source', ?,1,?)", params![artifact_id, id.task_id, title, now])?;
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES (?,?,?,1,'web_source',?,?, 'text/plain', ?,?,NULL,?,?)",
                params![version_id, artifact_id, id.task_id, title, digest, size as i64, id.execution_id, meta.to_string(), now],
            )?;
            Ok(())
        })?;
        (version_id, false)
    };
    let mut read_args = args.clone();
    read_args["materialVersionId"] = json!(version_id);
    let mut payload = tool_material_read(state, id, &read_args)?;
    payload["url"] = json!(page.url);
    payload["title"] = json!(title);
    payload["engine"] = json!(if reused_blob { "task_source_dedup" } else { engine.as_str() });
    if reused_blob {
        payload["cached"] = json!(true);
        payload["deduplicatedByContent"] = json!(true);
    }
    payload["evidenceId"] = payload["evidence"]
        .as_array()
        .and_then(|items| items.first())
        .map(|v| v["evidenceId"].clone())
        .unwrap_or(Value::Null);
    payload["sourceArtifactVersionId"] = json!(version_id);
    // The tier decides how much weight a citation may carry, so the reader must
    // see it at fetch time instead of guessing from the host name.
    payload["authority"] = json!(crate::source::authority_with(
        &materials::task_authority_policy(&state.db, &id.task_id),
        "web_source",
        &json!({"url": payload["url"], "title": payload["title"]}),
        payload["title"].as_str().unwrap_or(""),
    ));
    if !fallbacks.is_empty() {
        if let Some(map) = payload.as_object_mut() {
            map.insert("degraded".into(), json!(true));
            map.insert("fallbacks".into(), json!(fallbacks));
        }
    }
    Ok(payload)
}
