//! Scenario-level source materials (optional inputs to business understanding).
//!
//! Files are stored as immutable blob versions. Text extraction is separate
//! from AI understanding and never depends on a model being configured.

use crate::db::{new_id, now_iso};
use crate::error::{ApiError, ApiResult};
use crate::scenario::schema::{EditableScenario, KnowledgeDef};
use crate::scenario::ScenarioService;
use rusqlite::params;
use serde_json::{json, Value};

fn detect_kind(filename: &str, mime: &str) -> &'static str {
    let lower = filename.to_lowercase();
    if lower.ends_with(".pdf") || mime == "application/pdf" {
        "pdf"
    } else if lower.ends_with(".md") || lower.ends_with(".markdown") {
        "markdown"
    } else if lower.ends_with(".csv") {
        "csv"
    } else if lower.ends_with(".json") {
        "json"
    } else if lower.ends_with(".txt") || mime.starts_with("text/") {
        "text"
    } else {
        "binary"
    }
}

pub fn extract_text(filename: &str, mime: &str, bytes: &[u8]) -> Result<String, String> {
    match detect_kind(filename, mime) {
        "pdf" => {
            let extracted = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes))
                .ok()
                .and_then(Result::ok);
            match extracted {
                Some(text) if !text.trim().is_empty() => Ok(text),
                _ => Err("PDF 未提取到可读文本：可能是扫描件、图片型 PDF 或加密文件。".into()),
            }
        }
        "text" | "markdown" | "csv" | "json" => {
            let (text, _, _) = encoding_rs::UTF_8.decode(bytes);
            let text = text.to_string();
            if text.trim().is_empty() {
                Err("文件没有可读文本".into())
            } else {
                Ok(text)
            }
        }
        _ => Err("暂不支持该文件格式；可先用 Markdown、TXT、CSV、JSON 或文字版 PDF。".into()),
    }
}

pub fn upload(
    service: &ScenarioService,
    user_id: &str,
    filename: &str,
    mime: Option<&str>,
    bytes: &[u8],
    client_ref: Option<&str>,
) -> ApiResult<Value> {
    if bytes.is_empty() {
        return Err(ApiError::bad_request("文件为空"));
    }
    if bytes.len() > service.config.materials.max_file_bytes {
        return Err(ApiError::bad_request("文件超过大小限制"));
    }
    let name = if filename.trim().is_empty() {
        "资料".to_string()
    } else {
        filename.to_string()
    };
    let mime = mime
        .filter(|m| !m.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| crate::materials::guess_mime(&name).to_string());
    let _publication = service.blobs.publication();
    let (blob_digest, size) = service.blobs.put_bytes(bytes).map_err(ApiError::from)?;

    // Idempotent retry: the same content under the same name is the same source.
    if let Some(existing) = service.db.read(|c| {
        crate::db::get_json(
            c,
            "SELECT s.id, s.name, v.id AS version_id, v.extraction_state
               FROM scenario_sources s JOIN scenario_source_versions v ON v.id=s.current_version_id
              WHERE s.name=? AND v.blob_digest=? ORDER BY v.created_at DESC LIMIT 1",
            params![name, blob_digest],
        )
    })? {
        return Ok(json!({
            "sourceId": existing["id"],
            "versionId": existing["version_id"],
            "name": existing["name"],
            "size": size,
            "digest": blob_digest,
            "state": existing["extraction_state"],
            "reused": true,
        }));
    }

    let extraction = extract_text(&name, &mime, bytes);
    let (state, extracted_digest, chars, error) = match &extraction {
        Ok(text) => {
            let (digest, _) = service.blobs.put_text(text).map_err(ApiError::from)?;
            ("READY", Some(digest), text.chars().count() as i64, None)
        }
        Err(message) => {
            let unsupported = detect_kind(&name, &mime) == "binary";
            (
                if unsupported { "UNSUPPORTED" } else { "FAILED" },
                None,
                0,
                Some(message.clone()),
            )
        }
    };
    let now = now_iso();
    let source_id = new_id("src");
    let version_id = new_id("srcv");
    service.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO scenario_sources (id,name,kind,current_version_id,excluded,created_at,updated_at)
             VALUES (?,?,?,?,0,?,?)",
            params![source_id, name, detect_kind(&name, &mime), version_id, now, now],
        )?;
        tx.tx.execute(
            "INSERT INTO scenario_source_versions
              (id,source_id,blob_digest,mime,size,extraction_state,extracted_digest,extracted_chars,extraction_error,uploaded_by,message_ref,created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                version_id,
                source_id,
                blob_digest,
                mime,
                size as i64,
                state,
                extracted_digest,
                chars,
                error,
                user_id,
                client_ref,
                now
            ],
        )?;
        Ok(())
    })?;
    Ok(json!({
        "sourceId": source_id,
        "versionId": version_id,
        "name": name,
        "size": size,
        "digest": blob_digest,
        "state": state,
        "chars": chars,
        "error": error,
    }))
}

pub fn set_excluded(service: &ScenarioService, source_id: &str, excluded: bool) -> ApiResult<()> {
    let changed = service.db.write_api(|tx| {
        tx.tx
            .execute(
                "UPDATE scenario_sources SET excluded=?, updated_at=? WHERE id=?",
                params![if excluded { 1 } else { 0 }, now_iso(), source_id],
            )
            .map_err(ApiError::from)
    })?;
    if changed == 0 {
        return Err(ApiError::not_found("source not found"));
    }
    Ok(())
}

/// Merge active scenario sources into the draft as knowledge entries. Existing
/// manually-maintained knowledge is never overwritten; sources only add or
/// refresh entries that are themselves source-derived.
pub fn sync_knowledge(service: &ScenarioService, editable: &mut EditableScenario) -> ApiResult<()> {
    let sources = service.source_list()?;
    for source in sources {
        if source["excluded"].as_bool().unwrap_or(false) {
            continue;
        }
        if source["state"].as_str() != Some("READY") {
            continue;
        }
        let id = source["id"].as_str().unwrap_or("");
        if !editable.source_ids.iter().any(|s| s == id) {
            editable.source_ids.push(id.to_string());
        }
        let Some((text, row)) = service.source_text(id)? else {
            continue;
        };
        let version_id = source["versionId"].as_str().unwrap_or("").to_string();
        let title = source["name"].as_str().unwrap_or("业务资料").to_string();
        let knowledge_id = format!("src-{}", id);
        let entry = KnowledgeDef {
            id: knowledge_id.clone(),
            title: title.clone(),
            text,
            source_version_ids: if version_id.is_empty() {
                Vec::new()
            } else {
                vec![version_id]
            },
            status: "suggested".into(),
            kind: "method".into(),
            authority: "C".into(),
            ..Default::default()
        };
        let pointer = format!("/knowledge/{}", knowledge_id);
        if editable.is_manual(&pointer) {
            continue;
        }
        if let Some(existing) = editable.knowledge.iter_mut().find(|k| k.id == knowledge_id) {
            if existing.source_version_ids != entry.source_version_ids {
                *existing = entry;
                editable.mark_source(&pointer, "source", Some(id), false);
            }
        } else {
            editable.knowledge.push(entry);
            editable.mark_source(&pointer, "source", Some(id), false);
        }
        let _ = row;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_utf8_text() {
        let text = extract_text("a.md", "text/markdown", "# 标题\n\n业务规则".as_bytes()).unwrap();
        assert!(text.contains("业务规则"));
    }

    #[test]
    fn rejects_unknown_binary() {
        let err = extract_text("a.exe", "application/octet-stream", &[0, 1, 2]).unwrap_err();
        assert!(err.contains("暂不支持"));
    }
}
