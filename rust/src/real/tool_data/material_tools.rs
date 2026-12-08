// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

pub(crate) fn tool_material_list(state: &AppState, id: &ExecIdentity) -> Result<Value> {
    // Uploaded materials and already-fetched web pages are both readable by
    // materialVersionId. Keep the webSources list compact and prioritize
    // sources created by this execution plus high-authority sources so a heavy
    // multi-agent task never dumps 15KB of unrelated URLs into every turn.
    let all_sources = materials::list_web_sources(&state.db, &id.task_id)?;
    let total_sources = all_sources.len();
    let web_sources: Vec<Value> = all_sources
        .into_iter()
        .take(25)
        .map(|mut item| {
            if let Some(title) = item["title"].as_str() {
                item["title"] = json!(clip_text(title, 60));
            }
            if let Some(url) = item["url"].as_str() {
                if url.chars().count() > 140 {
                    item["url"] = json!(clip_text(url, 140));
                }
            }
            if let Some(obj) = item.as_object_mut() {
                obj.remove("retrievedAt");
            }
            item
        })
        .collect();
    let mut payload = json!({
        "materials": materials::list_materials(&state.db, &id.task_id)?,
        "webSources": web_sources,
        "webSourcesTotal": total_sources,
    });
    payload["hint"] = json!("materials 为上传件，webSources 为本任务已缓存公开来源（含 authority）；已缓存来源不要重复 af.web_fetch，直接用 materialVersionId 调 af_material_read。");
    Ok(payload)
}

/// Keep a focused excerpt around the actual match, including when a PDF or
/// fetched HTML table has become a single very long line. Offsets remain in
/// original Unicode scalars; whitespace normalization is only for searching.
pub(crate) fn focus_excerpt_start(line: &str, focus: &[String], window: usize) -> usize {
    let mut compact = String::new();
    let mut positions = Vec::new();
    for (index, ch) in line.chars().enumerate() {
        if !ch.is_whitespace() {
            compact.push(ch);
            positions.push(index);
        }
    }
    let matched = focus
        .iter()
        .filter_map(|needle| {
            compact.find(needle).map(|byte| {
                let first = compact[..byte].chars().count();
                (
                    positions[first],
                    positions[first + needle.chars().count() - 1] + 1,
                )
            })
        })
        .min_by_key(|range| range.0);
    let Some((start, end)) = matched else {
        return 0;
    };
    if end <= window {
        0
    } else {
        start.saturating_sub(window.saturating_sub(end - start) / 2)
    }
}

/// Canonical identity for a material read request. Two calls with the same
/// version and the same window are the same read, even if the model wrapped the
/// request differently (single page vs one-element `ranges`, whitespace in focus).
pub(crate) fn material_read_signature(args: &Value) -> String {
    let ranges: Vec<Value> = args["ranges"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|spec| {
                    json!({
                        "offset": spec["offset"].as_u64(),
                        "maxChars": spec["maxChars"].as_u64(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let focus: Vec<String> = args["focus"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    json!({
        "materialVersionId": args["materialVersionId"].as_str().unwrap_or(""),
        "offset": args["offset"].as_u64(),
        "maxChars": args["maxChars"].as_u64(),
        "seekNext": args["seekNext"] == true,
        "ranges": ranges,
        "focus": focus,
    })
    .to_string()
}

/// L2 read ledger: within one execution, an identical second read returns the
/// earlier evidence anchors instead of the same page again. Re-reading costs a
/// full page of context and is the main source of duplicate round trips. The
/// model can force a fresh read with `rereadReason` when the earlier excerpt is
/// genuinely insufficient (for example after a compaction).
pub(crate) fn prior_material_read(
    state: &AppState,
    id: &ExecIdentity,
    signature: &str,
) -> Result<Option<Value>> {
    let rows = get_all_json(
        &state.db.read_conn(),
        "SELECT id,args,result,created_at FROM tool_calls
          WHERE task_id=? AND tool_name='af.material_read'
            AND state='COMPLETED'
          ORDER BY created_at DESC, rowid DESC LIMIT 200",
        params![&id.task_id],
    )?;
    for row in rows {
        let args: Value =
            serde_json::from_str(row["args"].as_str().unwrap_or("{}")).unwrap_or_default();
        if material_read_signature(&args) != signature {
            continue;
        }
        let result: Value =
            serde_json::from_str(row["result"].as_str().unwrap_or("{}")).unwrap_or_default();
        let evidence: Vec<Value> = result["evidence"]
            .as_array()
            .map(|list| {
                list.iter()
                    .map(|e| {
                        json!({
                            "evidenceId": e["evidenceId"],
                            "locator": e["locator"],
                            "excerpt": clip_text(e["quote"].as_str().unwrap_or(""), 120),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Ok(Some(json!({
            "toolCallId": row["id"],
            "readAt": row["created_at"],
            "offset": result["offset"],
            "nextOffset": result["nextOffset"],
            "totalChars": result["totalChars"],
            "evidence": evidence,
        })));
    }
    Ok(None)
}

pub(crate) fn tool_material_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let version_id = args["materialVersionId"].as_str().unwrap_or("");
    let text = materials::material_text(&state.db, &state.blobs, version_id)?;
    let chars: Vec<char> = text.chars().collect();
    let compact_focus = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let raw_focus: Vec<String> = args["focus"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let focus: Vec<String> = raw_focus
        .iter()
        .map(|s| compact_focus(s))
        .filter(|s| !s.is_empty())
        .collect();
    let mode = args["mode"].as_str().unwrap_or("read").trim();
    if mode == "locate" {
        if focus.is_empty() {
            bail!("mode=locate 需要提供至少一个 focus 关键词");
        }
        let start_from = args["offset"]
            .as_u64()
            .map(|o| usize::try_from(o).unwrap_or(usize::MAX).min(chars.len()))
            .unwrap_or(0);
        let limit = (args["limit"].as_u64().unwrap_or(40) as usize).clamp(1, 100);
        let total_chars = chars.len();
        let mut hits = Vec::new();
        let mut total_matches: usize = 0;
        let mut position: usize = 0;
        let mut line_no: usize = 0;
        for segment in text.split_inclusive('\n') {
            line_no += 1;
            let seg_len = segment.chars().count();
            let seg_end = position + seg_len;
            if seg_end > start_from {
                let compact = compact_focus(segment);
                let matched_keywords: Vec<&str> = raw_focus
                    .iter()
                    .zip(focus.iter())
                    .filter(|(_, f)| compact.contains(f.as_str()))
                    .map(|(raw, _)| raw.as_str())
                    .collect();
                if !matched_keywords.is_empty() {
                    let hit_offset = position + focus_excerpt_start(segment, &focus, 160);
                    if hit_offset >= start_from {
                        total_matches += 1;
                        if hits.len() < limit {
                            let preview_end = hit_offset.saturating_add(160).min(total_chars);
                            let preview: String = chars[hit_offset..preview_end]
                                .iter()
                                .collect::<String>()
                                .replace(['\r', '\n'], " ");
                            let pct = if total_chars > 0 {
                                ((hit_offset as f64 / total_chars as f64) * 1000.0).round() / 10.0
                            } else {
                                0.0
                            };
                            hits.push(json!({
                                "offset": hit_offset,
                                "line": line_no,
                                "positionPercent": pct,
                                "keywords": matched_keywords,
                                "preview": preview.trim(),
                            }));
                        }
                    }
                }
            }
            position = seg_end;
        }
        return Ok(json!({
            "mode": "locate",
            "materialVersionId": version_id,
            "offsetUnit": "unicode_scalar",
            "totalChars": total_chars,
            "totalMatches": total_matches,
            "returned": hits.len(),
            "truncated": total_matches > hits.len(),
            "matches": hits,
            "hint": "以上为全文关键词定位索引（不生成证据）。请选择目标段落的 offset 再用 mode=\"read\" 读取正文并生成 evidenceId。",
        }));
    }
    let reread_reason = args["rereadReason"].as_str().unwrap_or("").trim();
    if reread_reason.is_empty() {
        if let Some(prior) = prior_material_read(state, id, &material_read_signature(args))? {
            return Ok(json!({
                "mode": "read",
                "materialVersionId": version_id,
                "alreadyRead": true,
                "reused": prior,
                "hint": "本任务已读过同一材料区间，上方 evidence 是该区间的证据锚点，可直接引用，不必重复读取。如确需回看正文（例如压缩后原文已丢失），请传 rereadReason 说明理由并尽量缩小 offset/maxChars。",
            }));
        }
    }
    let max_chars = args["maxChars"]
        .as_u64()
        .unwrap_or(12_000)
        .clamp(1, 120_000) as usize;
    let seek_next = args["seekNext"] == true;
    if let Some(requested) = args["ranges"].as_array().filter(|list| !list.is_empty()) {
        // One call, several windows: a document that needs a cover page, a
        // table and a footnote used to cost three round trips of the agent's
        // context, and a mid-sequence failure could lose the earlier reads.
        if requested.len() > 8 {
            bail!("ranges 一次最多读取 8 段；更多段落请分批读取");
        }
        let mut segments = Vec::with_capacity(requested.len());
        for spec in requested {
            let offset = spec["offset"]
                .as_u64()
                .ok_or_else(|| anyhow!("ranges[].offset 必填，单位为 unicode 字符"))?;
            let limit = spec["maxChars"]
                .as_u64()
                .map(|value| value.clamp(1, 120_000) as usize)
                .unwrap_or(max_chars);
            let mut page = material_read_page(
                state,
                id,
                version_id,
                &chars,
                &text,
                &focus,
                Some(offset),
                limit,
                false,
            )?;
            page["requestedOffset"] = json!(offset);
            segments.push(page);
        }
        return Ok(json!({
            "mode": "read",
            "batched": true,
            "materialVersionId": version_id,
            "offsetUnit": "unicode_scalar",
            "totalChars": chars.len(),
            "segments": segments,
            "hint": "segments 按请求顺序返回，各自带 offset/nextOffset/evidence；不同段落之间不连续，不能拼成一段正文。",
        }));
    }
    material_read_page(
        state,
        id,
        version_id,
        &chars,
        &text,
        &focus,
        args["offset"].as_u64(),
        max_chars,
        seek_next,
    )
}


/// Read one immutable material window. Kept separate from the tool entry so a
/// single call can serve several non-contiguous windows with the same offset
/// semantics, evidence binding and unit-header lookup.
pub(crate) fn material_read_page(
    state: &AppState,
    id: &ExecIdentity,
    version_id: &str,
    chars: &[char],
    text: &str,
    focus: &[String],
    offset_arg: Option<u64>,
    max_chars: usize,
    seek_next: bool,
) -> Result<Value> {
    let compact_focus = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let matches = |line: &str| {
        let compact = compact_focus(line);
        focus.iter().any(|f| compact.contains(f))
    };
    // A focus-only read seeks once. Explicit pagination never searches beyond
    // the returned page unless seekNext=true is explicitly requested.
    let offset = if let Some(offset) = offset_arg {
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(chars.len());
        if seek_next && !focus.is_empty() {
            let mut position = 0;
            let mut found = None;
            for segment in text.split_inclusive('\n') {
                let seg_len = segment.chars().count();
                if position + seg_len > start && matches(segment) {
                    let hit = position + focus_excerpt_start(segment, &focus, max_chars);
                    if hit >= start {
                        found = Some(hit);
                        break;
                    }
                }
                position += seg_len;
            }
            found.unwrap_or(start)
        } else {
            start
        }
    } else if !focus.is_empty() {
        let mut position = 0;
        let mut found = None;
        for segment in text.split_inclusive('\n') {
            if matches(segment) {
                found = Some(position + focus_excerpt_start(segment, &focus, max_chars));
                break;
            }
            position += segment.chars().count();
        }
        found.unwrap_or(0)
    } else {
        0
    };
    let end = offset.saturating_add(max_chars).min(chars.len());
    let chunk: String = chars[offset..end].iter().collect();
    let mut ranges = Vec::new();
    let mut position = offset;
    for segment in chunk.split_inclusive('\n') {
        let line = segment.trim();
        let length = line.chars().count().min(500);
        let selected = if focus.is_empty() {
            ranges.is_empty() && length >= 10
        } else {
            matches(line)
        };
        if selected && length > 0 {
            let leading = segment.chars().take_while(|c| c.is_whitespace()).count();
            let local = focus_excerpt_start(line, &focus, 500);
            let length = line.chars().count().saturating_sub(local).min(500);
            ranges.push((position + leading + local, length));
        }
        position += segment.chars().count();
        if ranges.len() == 40 {
            break;
        }
    }
    let mut evidence = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let evidence_ids = materials::ensure_evidence_ranges(
        &state.db,
        &state.blobs,
        &id.task_id,
        version_id,
        &ranges,
    )?;
    for eid in evidence_ids {
        if !seen.insert(eid.clone()) {
            continue;
        }
        let located = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT quote,locator FROM evidence WHERE id=? AND task_id=?",
                    params![eid, id.task_id],
                )
            })?
            .unwrap_or_default();
        let locator: Value = serde_json::from_str(located["locator"].as_str().unwrap_or("{}"))?;
        evidence.push(json!({ "evidenceId": eid, "quote": located["quote"], "locator":locator }));
    }
    let unit_header_evidence = nearest_unit_header_range(&chars, offset, end).and_then(|range| {
        let ids = materials::ensure_evidence_ranges(
            &state.db,
            &state.blobs,
            &id.task_id,
            version_id,
            &[range],
        )
        .ok()?;
        let eid = ids.into_iter().next()?;
        let located = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT quote,locator FROM evidence WHERE id=? AND task_id=?",
                    params![eid, id.task_id],
                )
            })
            .ok()??;
        let locator: Value = serde_json::from_str(located["locator"].as_str().unwrap_or("{}")).ok()?;
        Some(json!({ "evidenceId": eid, "quote": located["quote"], "locator": locator }))
    });
    let mut reply = json!({
        "text": chunk,
        "evidence": evidence,
        "offset": offset,
        "offsetUnit": "unicode_scalar",
        "totalChars": chars.len(),
        "nextOffset": if end < chars.len() { Some(end) } else { None }
    });
    if let Some(uhe) = unit_header_evidence {
        reply["unitHeaderEvidence"] = uhe;
    }
    Ok(reply)
}
