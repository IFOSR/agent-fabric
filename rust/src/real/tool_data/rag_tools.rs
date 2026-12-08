// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

/// Offline hybrid retrieval that signs block-level evidence in one round trip.
/// Supports either a single `query` or a batch `queries` (up to 6 items) so
/// multi-entity or multi-topic lookups complete in one model turn.
pub(crate) fn tool_rag_search(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if !state.config.rag.enabled {
        bail!("离线 RAG 检索未启用（rag.enabled=false）");
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|error| anyhow!(error.message))?
        .ok_or_else(|| anyhow!("task scenario missing"))?;
    let corpus_id = effective.rag_corpus_id.trim().to_string();
    if corpus_id.is_empty() {
        bail!("当前任务的冻结场景未声明 ragCorpusId，不能使用离线检索；请在领域资产/场景中配置语料库");
    }
    let default_expand = args["expandNeighbors"].as_bool().unwrap_or(true);
    let client = crate::rag::RagClient::new(&state.config.rag);

    let run_one = |query: &str, filters: &Value, top_k: u32, expand: bool| -> Result<Vec<Value>> {
        let hits = client.search(&corpus_id, query, filters, top_k, expand)?;
        let mut enriched = Vec::new();
        for hit in hits {
            match sign_rag_hit(state, id, &corpus_id, &client, &hit) {
                Ok(mut value) => {
                    value["content"] = hit["content"].clone();
                    value["docTitle"] = hit["docTitle"].clone();
                    value["sectionPath"] = hit["sectionPath"].clone();
                    value["sourceLevel"] = hit["sourceLevel"].clone();
                    value["lineStart"] = hit["lineStart"].clone();
                    value["lineEnd"] = hit["lineEnd"].clone();
                    value["unitHeader"] = hit["unitHeader"].clone();
                    value["score"] = hit["score"].clone();
                    enriched.push(value);
                }
                Err(error) => enriched.push(json!({
                    "docId": hit["docId"],
                    "docTitle": hit["docTitle"],
                    "sectionPath": hit["sectionPath"],
                    "lineStart": hit["lineStart"],
                    "lineEnd": hit["lineEnd"],
                    "content": hit["content"],
                    "error": error.to_string(),
                    "note": "命中文档已返回，但证据签发失败；可改用 af_material_read 按原文复核"
                })),
            }
        }
        Ok(enriched)
    };

    if let Some(batch) = args.get("queries").and_then(Value::as_array) {
        if batch.is_empty() {
            bail!("queries 不能为空");
        }
        if batch.len() > 6 {
            bail!("单次批量检索最多支持 6 组 queries，请分批调用");
        }
        let mut results = Vec::with_capacity(batch.len());
        for (index, item) in batch.iter().enumerate() {
            let q = item["query"]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| anyhow!("queries[{index}] 缺少非空 query"))?;
            let top_k = item["topK"]
                .as_u64()
                .unwrap_or(4)
                .clamp(1, 8) as u32;
            let filters = item.get("filters").cloned().unwrap_or_else(|| json!({}));
            let expand = item["expandNeighbors"].as_bool().unwrap_or(default_expand);
            match run_one(q, &filters, top_k, expand) {
                Ok(hits) => results.push(json!({
                    "index": index,
                    "query": q,
                    "filters": filters,
                    "hits": hits,
                })),
                Err(err) => results.push(json!({
                    "index": index,
                    "query": q,
                    "error": err.to_string(),
                    "hits": [],
                })),
            }
        }
        return Ok(json!({
            "corpusId": corpus_id,
            "batched": true,
            "results": results,
            "note": "每条命中已自动扩展同章节邻块并直接签发 evidenceId；引用数字时直接把 evidenceId 传入 af_calculate / af_finding_commit。"
        }));
    }

    let query = args["query"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("rag_search 需要非空 query 或 queries"))?;
    let top_k = args["topK"]
        .as_u64()
        .unwrap_or(state.config.rag.default_top_k as u64)
        .clamp(1, 12) as u32;
    let filters = args.get("filters").cloned().unwrap_or_else(|| json!({}));
    let enriched = run_one(query, &filters, top_k, default_expand)?;
    Ok(json!({
        "corpusId": corpus_id,
        "query": query,
        "hits": enriched,
        "note": "每条命中已自动扩展同章节邻块并直接签发 evidenceId；引用数字时把 evidenceId 传入 af_calculate / af_finding_commit，数值仍以 content 原文为准。"
    }))
}

/// Register the offline source document as a task artifact (idempotent) and
/// sign the exact chunk range plus its unit-header line as evidence.
pub(crate) fn sign_rag_hit(
    state: &AppState,
    id: &ExecIdentity,
    corpus_id: &str,
    client: &crate::rag::RagClient,
    hit: &Value,
) -> Result<Value> {
    let doc_id = hit["docId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("检索命中缺少 docId"))?;
    let (version_id, text) = ensure_rag_document(state, id, corpus_id, client, hit)?;
    let char_start = hit["charStart"].as_u64().unwrap_or(0) as usize;
    let char_end = hit["charEnd"].as_u64().unwrap_or(0) as usize;
    if char_end <= char_start {
        bail!("检索命中缺少有效的 charStart/charEnd");
    }
    let ids = materials::ensure_evidence_ranges(
        &state.db,
        &state.blobs,
        &id.task_id,
        &version_id,
        &[(char_start, char_end - char_start)],
    )?;
    let evidence_id = ids
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("未能签发 chunk 证据"))?;
    let chars: Vec<char> = text.chars().collect();
    let mut value = json!({
        "docId": doc_id,
        "evidenceId": evidence_id,
        "materialVersionId": version_id,
    });
    if let Some(range) = nearest_unit_header_range(&chars, char_start, char_end.min(chars.len())) {
        if let Ok(ids) = materials::ensure_evidence_ranges(
            &state.db,
            &state.blobs,
            &id.task_id,
            &version_id,
            &[range],
        ) {
            if let Some(header) = ids.into_iter().next() {
                value["unitHeaderEvidenceId"] = json!(header);
            }
        }
    }
    Ok(value)
}

pub(crate) fn ensure_rag_document(
    state: &AppState,
    id: &ExecIdentity,
    corpus_id: &str,
    client: &crate::rag::RagClient,
    hit: &Value,
) -> Result<(String, String)> {
    let doc_id = hit["docId"].as_str().unwrap_or("");
    let existing = state.db.read(|conn| {
        get_json(
            conn,
            "SELECT id FROM artifact_versions WHERE task_id=? AND kind='rag_document' \
             AND json_extract(meta,'$.docId')=? AND json_extract(meta,'$.corpusId')=? \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![id.task_id, doc_id, corpus_id],
        )
    })?;
    if let Some(row) = existing {
        let version_id = row["id"].as_str().unwrap_or("").to_string();
        let text = materials::material_text(&state.db, &state.blobs, &version_id)?;
        return Ok((version_id, text));
    }
    let document = client.document(corpus_id, doc_id)?;
    let text = document["content"]
        .as_str()
        .ok_or_else(|| anyhow!("RAG 文档缺少正文"))?
        .to_string();
    let (digest, size) = state.blobs.put_text(&text)?;
    let version_id = new_id("artv");
    let artifact_id = new_id("art");
    let now = now();
    let title = hit["docTitle"].as_str().unwrap_or(doc_id).to_string();
    let meta = json!({
        "docId": doc_id,
        "corpusId": corpus_id,
        "title": title,
        "category": hit["category"],
        "sourceLevel": hit["sourceLevel"],
        "entity": hit["entity"],
        "entityCode": hit["entityCode"],
        "period": hit["period"],
        "extractionVersion": "rag-offline-v1"
    });
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'rag_document', ?,1,?)",
            params![artifact_id, id.task_id, title, now],
        )?;
        tx.tx.execute(
            "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,1,'rag_document',?,?, 'text/markdown', ?,?,NULL,?,?)",
            params![version_id, artifact_id, id.task_id, title, digest, size as i64, id.execution_id, meta.to_string(), now],
        )?;
        Ok(())
    })?;
    Ok((version_id, text))
}

/// Find the nearest preceding unit-header line (within a bounded lookback
/// window) in the same immutable document so tabular numbers can reference a
/// real server-verified `unitEvidence` without extra paging round-trips.
pub(crate) fn nearest_unit_header_range(chars: &[char], page_offset: usize, page_end: usize) -> Option<(usize, usize)> {
    let window_start = page_offset.saturating_sub(2_000);
    let prefix: String = chars[window_start..page_end.min(chars.len())].iter().collect();
    let is_unit_line = |line: &str| {
        let trimmed = line.trim();
        let len = trimmed.chars().count();
        if len < 3 || len > 120 {
            return false;
        }
        let lower = trimmed.to_ascii_lowercase();
        let has_marker = trimmed.contains("单位")
            || trimmed.contains("币种")
            || lower.contains("unit:")
            || lower.contains("in millions")
            || lower.contains("in thousands");
        let has_unit = trimmed.contains('元')
            || trimmed.contains('%')
            || trimmed.contains('％')
            || trimmed.contains("千瓦")
            || trimmed.contains("吨")
            || lower.contains("usd")
            || lower.contains("cny")
            || lower.contains("rmb")
            || lower.contains("gw")
            || lower.contains("mw");
        has_marker && has_unit
    };
    let mut best: Option<(usize, usize)> = None;
    let mut pos = window_start;
    for segment in prefix.split_inclusive('\n') {
        let seg_len = segment.chars().count();
        let trimmed = segment.trim();
        if is_unit_line(trimmed) {
            let leading = segment.chars().take_while(|c| c.is_whitespace()).count();
            let length = trimmed.chars().count().min(200);
            best = Some((pos + leading, length));
            if pos >= page_offset {
                break;
            }
        }
        pos += seg_len;
    }
    best
}

pub(crate) fn tool_table_parse(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let version_id = args["materialVersionId"].as_str().unwrap_or("");
    materials::parse_table(&state.db, &state.blobs, &id.task_id, version_id)
}
