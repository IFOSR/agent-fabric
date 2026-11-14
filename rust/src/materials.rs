use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::models::Actor;
use crate::scenario::digest_text;
use crate::store::BlobStore;
use anyhow::Result;
use regex::Regex;
use rusqlite::params;
use serde_json::{json, Value};

pub fn guess_mime(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        "text/markdown"
    } else if lower.ends_with(".csv") {
        "text/csv"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".txt") {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}

#[allow(clippy::too_many_arguments)]
pub fn upload(
    db: &Db,
    blobs: &BlobStore,
    task_id: &str,
    user_id: &str,
    filename: &str,
    mime: Option<&str>,
    bytes: &[u8],
    client_material_id: Option<&str>,
    origin_url: Option<&str>,
    doc_type: Option<&str>,
) -> Result<Value> {
    upload_by_actor(db, blobs, task_id, Actor::user(user_id), filename, mime, bytes, client_material_id, origin_url, doc_type)
}

#[allow(clippy::too_many_arguments)]
pub fn upload_by_actor(
    db: &Db, blobs: &BlobStore, task_id: &str, actor: Actor,
    filename: &str, mime: Option<&str>, bytes: &[u8], client_material_id: Option<&str>,
    origin_url: Option<&str>, doc_type: Option<&str>,
) -> Result<Value> {
    let safe_name = if filename.trim().is_empty() {
        "material.bin".to_string()
    } else {
        filename.to_string()
    };
    if let Some(client_id) = client_material_id {
        if let Some(existing) = get_json(
            &db.read_conn(),
            "SELECT av.id, av.name, av.size, av.blob_digest, av.meta
               FROM artifact_versions av JOIN artifacts a ON a.id=av.artifact_id
              WHERE av.task_id=? AND a.kind='material'
                AND json_extract(av.meta,'$.clientMaterialId')=? LIMIT 1",
            params![task_id, client_id],
        )? {
            return Ok(json!({
                "materialVersionId": existing["id"],
                "name": existing["name"],
                "size": existing["size"],
                "digest": existing["blob_digest"],
            }));
        }
    }
    let (digest, size) = blobs.put_bytes(bytes)?;
    let mime = mime.unwrap_or_else(|| guess_mime(&safe_name)).to_string();
    let now = now_iso();
    let result = db.write(|tx| {
        let id = new_id("artv");
        let artifact: Option<(String, i64)> = tx
            .tx
            .query_row(
                "SELECT id, current_version FROM artifacts WHERE task_id=? AND kind='material' AND name=? LIMIT 1",
                params![task_id, safe_name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        let (artifact_id, version) = match artifact {
            Some((artifact_id, current)) => {
                let version = current + 1;
                tx.tx.execute(
                    "UPDATE artifacts SET current_version=?, name=? WHERE id=?",
                    params![version, safe_name, artifact_id],
                )?;
                (artifact_id, version)
            }
            None => {
                let artifact_id = new_id("art");
                tx.tx.execute(
                    "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'material', ?, 1, ?)",
                    params![artifact_id, task_id, safe_name, now],
                )?;
                (artifact_id, 1)
            }
        };
        // Provenance declared by the uploader: an origin URL lets the server
        // classify the document without a human (see source::authority_with).
        let meta = json!({
            "clientMaterialId": client_material_id,
            "uploadedBy": actor.id,
            "uploadedByActor": actor,
            "mime": mime,
            "originUrl": origin_url,
            "docType": doc_type,
        });
        tx.tx.execute(
            "INSERT INTO artifact_versions
              (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,?, 'material', ?,?,?,?,NULL,NULL,?,?)",
            params![
                id,
                artifact_id,
                task_id,
                version,
                safe_name,
                digest,
                mime,
                size as i64,
                serde_json::to_string(&meta)?,
                now
            ],
        )?;
        tx.audit(
            task_id,
            if actor.actor_type == "agent" { Some(actor.id.as_str()) } else { None },
            actor.clone(),
            "material.uploaded",
            json!({
                "materialVersionId": id,
                "artifactId": artifact_id,
                "name": safe_name,
                "size": size,
                "digest": digest,
                "version": version,
            }),
        )?;
        let _ = tx.audit(
            task_id,
            None,
            Actor::af(),
            "artifact.created",
            json!({
                "artifactId": artifact_id,
                "artifactVersionId": id,
                "kind": "material",
                "name": safe_name,
            }),
        )?;
        Ok(json!({
            "materialVersionId": id,
            "name": safe_name,
            "size": size,
            "digest": digest,
        }))
    })?;
    Ok(result)
}

pub fn list_materials(db: &Db, task_id: &str) -> Result<Vec<Value>> {
    let conn = db.read_conn();
    let rows = get_all_json(
        &conn,
        "SELECT av.id AS materialVersionId, av.name, av.size, av.blob_digest AS digest, av.meta
           FROM artifact_versions av JOIN artifacts a ON a.id=av.artifact_id
          WHERE av.task_id=? AND a.kind='material'
          ORDER BY av.created_at, av.rowid",
        params![task_id],
    )?;
    Ok(rows)
}

pub fn material_by_name(db: &Db, task_id: &str, pattern: &str) -> Result<Option<Value>> {
    let re = Regex::new(pattern).ok();
    Ok(list_materials(db, task_id)?.into_iter().rev().find(|m| {
        let name = m["name"].as_str().unwrap_or("");
        re.as_ref().map(|r| r.is_match(name)).unwrap_or(false) || name.contains(pattern)
    }))
}

pub fn material_text(db: &Db, blobs: &BlobStore, version_id: &str) -> Result<String> {
    let digest: String = db.read(|c| {
        c.query_row(
            "SELECT blob_digest FROM artifact_versions WHERE id=?",
            params![version_id],
            |row| row.get(0),
        )
    })?;
    let bytes = blobs.read(&digest)?;
    if bytes.starts_with(b"%PDF") {
        // PDF text extraction. Keep the raw-bytes fallback so a malformed or
        // scanned PDF still produces a readable error/evidence instead of
        // failing the whole material read.
        let extracted = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes))
            .ok()
            .and_then(Result::ok);
        if let Some(text) = extracted {
            if !text.trim().is_empty() {
                return Ok(text);
            }
        }
        anyhow::bail!(
            "PDF 未提取到可读文本：可能是扫描件、图片型 PDF 或加密文件。请上传文字版 PDF，或先 OCR 后再上传。"
        );
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

/// The A/B/C policy frozen for this task (falls back to the built-in default).
pub fn task_authority_policy(db: &Db, task_id: &str) -> crate::source::AuthorityPolicy {
    let row = get_json(
        &db.read_conn(),
        "SELECT r.effective AS effective
           FROM tasks t JOIN scenario_revisions r ON r.id=t.scenario_revision_id
          WHERE t.id=?",
        params![task_id],
    )
    .ok()
    .flatten();
    row.and_then(|row| {
        row["effective"]
            .as_str()
            .and_then(|raw| serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(raw).ok())
    })
    .map(|effective| effective.authority)
    .unwrap_or_default()
}

pub fn ensure_evidence(
    db: &Db,
    blobs: &BlobStore,
    task_id: &str,
    material_version_id: &str,
    needle: &str,
) -> Result<String> {
    let text = material_text(db, blobs, material_version_id)?;
    let (locator, quote) = locate_text(&text, needle);
    let digest = digest_text(&quote);
    let conn = db.read_conn();
    if let Some(existing) = get_json(
        &conn,
        "SELECT id FROM evidence WHERE task_id=? AND material_version_id=? AND quote=? LIMIT 1",
        params![task_id, material_version_id, quote],
    )? {
        return Ok(existing["id"].as_str().unwrap_or("").to_string());
    }
    drop(conn);
    let id = new_id("ev");
    let locator_json = serde_json::to_string(&locator)?;
    // Authority is derived from the source itself (URL/kind), never from the
    // caller. A fetched exchange filing is A even though an agent fetched it.
    let source = get_json(
        &db.read_conn(),
        "SELECT kind, name, meta FROM artifact_versions WHERE id=?",
        params![material_version_id],
    )?
    .unwrap_or_else(|| json!({}));
    let meta: Value = source["meta"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let policy = task_authority_policy(db, task_id);
    let authority = crate::source::authority_with(
        &policy,
        source["kind"].as_str().unwrap_or(""),
        &meta,
        source["name"].as_str().unwrap_or(""),
    );
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,authority,created_at)
             VALUES (?,?,?,?,?,?,?,?)",
            params![
                id,
                task_id,
                material_version_id,
                locator_json,
                quote,
                digest,
                authority,
                now_iso()
            ],
        )?;
        Ok(())
    })?;
    Ok(id)
}

pub fn evidence_by_name(
    db: &Db,
    blobs: &BlobStore,
    task_id: &str,
    name_pattern: &str,
    needles: &[&str],
) -> Result<Option<String>> {
    let Some(material) = material_by_name(db, task_id, name_pattern)? else {
        return Ok(None);
    };
    let version_id = material["materialVersionId"].as_str().unwrap_or("");
    for needle in needles {
        let text = material_text(db, blobs, version_id)?;
        if text.contains(needle) {
            return Ok(Some(ensure_evidence(
                db, blobs, task_id, version_id, needle,
            )?));
        }
    }
    let text = material_text(db, blobs, version_id)?;
    let fallback = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("(empty material)")
        .to_string();
    Ok(Some(ensure_evidence(
        db, blobs, task_id, version_id, &fallback,
    )?))
}

pub fn locate_text(text: &str, needle: &str) -> (Value, String) {
    let mut offset = 0usize;
    for (line_no, line) in text.lines().enumerate() {
        if needle.is_empty() || line.contains(needle) {
            let quote = line.trim().chars().take(500).collect::<String>();
            return (
                json!({
                    "type": "text",
                    "line": line_no + 1,
                    "start": offset,
                    "end": offset + line.len(),
                }),
                if quote.is_empty() {
                    "(empty line)".into()
                } else {
                    quote
                },
            );
        }
        offset += line.len() + 1;
    }
    let quote = text.chars().take(300).collect::<String>();
    (json!({ "type": "text", "line": 1 }), quote)
}

pub fn parse_table(db: &Db, blobs: &BlobStore, task_id: &str, version_id: &str) -> Result<Value> {
    let text = material_text(db, blobs, version_id)?;
    let mut rows = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || !trimmed.contains(',') {
            continue;
        }
        let cells: Vec<String> = trimmed
            .split(',')
            .map(|c| c.trim().trim_matches('"').to_string())
            .collect();
        if cells.len() < 2 || cells[0].starts_with("项目") || cells[0].starts_with("---") {
            continue;
        }
        let evidence_id = ensure_evidence(db, blobs, task_id, version_id, trimmed)?;
        rows.push(json!({
            "values": cells,
            "locator": { "type": "table", "row": line_no + 1 },
            "evidenceId": evidence_id,
        }));
    }
    Ok(json!({ "rows": rows, "materialVersionId": version_id }))
}

pub fn read_table_value(rows: &[Value], label: &str) -> Option<(f64, String)> {
    let row = rows.iter().find(|r| {
        r["values"]
            .as_array()
            .and_then(|v| v.first())
            .and_then(Value::as_str)
            .map(|v| v.trim() == label)
            .unwrap_or(false)
    })?;
    let raw = row["values"].as_array()?.get(1)?.as_str()?.replace(',', "");
    let value: f64 = raw.trim().parse().ok()?;
    Some((value, row["evidenceId"].as_str()?.to_string()))
}

/// One-off repair: `evidence.authority` is derived data, but rows written before
/// the classifier existed are stuck at `C`. Recompute from the frozen source
/// metadata so historical tasks report the same A/B/C the rule engine used.
pub fn repair_evidence_authority(db: &Db) -> Result<usize> {
    let rows = get_all_json(
        &db.read_conn(),
        "SELECT e.id, e.task_id, e.authority, av.kind, av.name, av.meta
           FROM evidence e JOIN artifact_versions av ON av.id = e.material_version_id",
        params![],
    )?;
    let mut policies: std::collections::HashMap<String, crate::source::AuthorityPolicy> =
        std::collections::HashMap::new();
    let mut fixed = 0usize;
    for row in rows {
        let task_id = row["task_id"].as_str().unwrap_or("").to_string();
        let policy = policies
            .entry(task_id.clone())
            .or_insert_with(|| task_authority_policy(db, &task_id))
            .clone();
        let meta = row["meta"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        let derived = crate::source::authority_with(
            &policy,
            row["kind"].as_str().unwrap_or(""),
            &meta,
            row["name"].as_str().unwrap_or(""),
        );
        let stored = row["authority"].as_str().unwrap_or("");
        if stored != derived {
            db.write(|tx| {
                tx.tx.execute(
                    "UPDATE evidence SET authority=? WHERE id=?",
                    params![derived, row["id"].as_str().unwrap_or("")],
                )?;
                Ok(())
            })?;
            fixed += 1;
        }
    }
    Ok(fixed)
}
