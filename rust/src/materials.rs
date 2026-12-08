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
    upload_by_actor(
        db,
        blobs,
        task_id,
        Actor::user(user_id),
        filename,
        mime,
        bytes,
        client_material_id,
        origin_url,
        doc_type,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn upload_by_actor(
    db: &Db,
    blobs: &BlobStore,
    task_id: &str,
    actor: Actor,
    filename: &str,
    mime: Option<&str>,
    bytes: &[u8],
    client_material_id: Option<&str>,
    origin_url: Option<&str>,
    doc_type: Option<&str>,
) -> Result<Value> {
    upload_target(db,blobs,task_id,actor,filename,mime,bytes,client_material_id,origin_url,doc_type,None)
}

#[allow(clippy::too_many_arguments)]
pub fn upload_target(
    db:&Db,blobs:&BlobStore,task_id:&str,actor:Actor,filename:&str,mime:Option<&str>,bytes:&[u8],
    client_material_id:Option<&str>,origin_url:Option<&str>,doc_type:Option<&str>,target:Option<&str>,
)->Result<Value>{
    anyhow::ensure!(!bytes.is_empty(), "文件为空，无法作为材料上传");
    let target_row=if let Some(target)=target {
        let row=get_json(&db.read_conn(),"SELECT a.name,v.meta FROM artifacts a JOIN artifact_versions v ON v.artifact_id=a.id AND v.task_id=a.task_id AND v.version=a.current_version WHERE a.task_id=? AND a.id=? AND a.kind='material'",params![task_id,target])?.ok_or_else(||anyhow::anyhow!("本任务没有可更新的用户材料"))?;
        let meta:Value=serde_json::from_str(row["meta"].as_str().unwrap_or("{}"))?;
        anyhow::ensure!(meta["uploadedByActor"]["type"]=="user" || (meta["uploadedByActor"]["type"].is_null()&&meta["uploadedBy"].is_string()),"仅用户提供的材料可以上传新版本；Agent 假设与公开原件请另行补充材料");
        Some(row)
    }else{None};
    let incoming_name=filename;
    let filename=target_row.as_ref().and_then(|r|r["name"].as_str()).unwrap_or(filename);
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
                AND json_extract(av.meta,'$.clientMaterialId')=? AND (? IS NULL OR a.id=?) LIMIT 1",
            params![task_id, client_id,target,target],
        )? {
            return Ok(json!({
                "materialVersionId": existing["id"],
                "name": existing["name"],
                "size": existing["size"],
                "digest": existing["blob_digest"],
            }));
        }
    }
    let _publication = blobs.publication();
    crate::deletion::require_live_task(db, task_id)?;
    let (digest, size) = blobs.put_bytes(bytes)?;
    let mime = mime.unwrap_or_else(|| guess_mime(&safe_name)).to_string();
    let now = now_iso();
    let result = db.write(|tx| {
        // Re-check deduplication under the write lock for concurrent retries.
        if let Some(key)=client_material_id {
            if let Some(existing)=get_json(&tx.tx,"SELECT id,name,size,blob_digest FROM artifact_versions WHERE task_id=? AND kind='material' AND json_extract(meta,'$.clientMaterialId')=? AND (? IS NULL OR artifact_id=?) LIMIT 1",params![task_id,key,target,target])? {
                return Ok(json!({"materialVersionId":existing["id"],"name":existing["name"],"size":existing["size"],"digest":existing["blob_digest"]}));
            }
        }
        let id=new_id("artv");
        // Keep independent user and Agent originals even if their filenames coincide.
        let artifact=get_json(&tx.tx,"SELECT a.id,a.current_version FROM artifacts a JOIN artifact_versions v ON v.artifact_id=a.id AND v.task_id=a.task_id AND v.version=a.current_version WHERE a.task_id=? AND a.kind='material' AND ((? IS NOT NULL AND a.id=?) OR (? IS NULL AND a.name=?)) AND COALESCE(json_extract(v.meta,'$.uploadedByActor.type'),CASE WHEN json_extract(v.meta,'$.uploadedBy') IS NOT NULL THEN 'user' END)=? ORDER BY a.rowid DESC LIMIT 1",params![task_id,target,target,target,safe_name,actor.actor_type])?.map(|r|(r["id"].as_str().unwrap().to_string(),r["current_version"].as_i64().unwrap()));
        anyhow::ensure!(target.is_none()||artifact.is_some(),"本任务没有可更新的用户材料");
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
            "filename":incoming_name,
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
        // A revised source is not a silent replacement of the old one. Findings,
        // results and deliveries that cited an earlier version become stale /
        // need review; the historical file and its values remain untouched.
        let previous_digest: Option<String> = tx.tx.query_row(
            "SELECT blob_digest FROM artifact_versions WHERE artifact_id=? AND id<>? ORDER BY version DESC LIMIT 1",
            params![artifact_id, id],
            |row| row.get(0),
        ).ok();
        let mut affected_results=0usize;
        let mut affected_findings=0usize;
        if previous_digest.as_deref() != Some(digest.as_str()) {
            let evidence = get_all_json(
                &tx.tx,
                "SELECT e.id FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id
                  WHERE e.task_id=? AND av.artifact_id=? AND e.material_version_id<>?",
                params![task_id, artifact_id, id],
            )?;
            for item in &evidence {
                let evidence_id = item["id"].as_str().unwrap_or("");
                let result_nodes = get_all_json(
                    &tx.tx,
                    "SELECT DISTINCT plan_node_id, execution_id FROM execution_results
                      WHERE task_id=? AND plan_node_id IS NOT NULL AND review_state IN ('PENDING','ACCEPTED','VERIFIED')
                        AND (EXISTS (SELECT 1 FROM json_each(evidence_refs) WHERE value=?) OR frozen LIKE ?)",
                    params![task_id, evidence_id, format!("%{}%", evidence_id)],
                )?;
                for node in result_nodes {
                    affected_results += tx.tx.execute(
                        "UPDATE execution_results SET review_state='REWORK'
                          WHERE task_id=? AND plan_node_id=? AND execution_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')
                            AND (EXISTS (SELECT 1 FROM json_each(evidence_refs) WHERE value=?) OR frozen LIKE ?)",
                        params![task_id, node["plan_node_id"].as_str().unwrap_or(""), node["execution_id"].as_str().unwrap_or(""), evidence_id, format!("%{}%", evidence_id)],
                    )?;
                    // Invalidate only the dispatch that produced the affected
                    // result. A newly delegated revision may already own this
                    // node and must retain its right to submit.
                    tx.tx.execute(
                        "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
                          WHERE task_id=? AND node_id=? AND execution_id=?
                            AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                        params![now, task_id, node["plan_node_id"].as_str().unwrap_or(""), node["execution_id"].as_str().unwrap_or(""), task_id],
                    )?;
                }
                affected_findings += tx.tx.execute(
                    "UPDATE findings SET state='STALE'
                      WHERE task_id=? AND state='CONFIRMED' AND (evidence_refs LIKE ? OR claims LIKE ?)",
                    params![task_id, format!("%{}%", evidence_id), format!("%{}%", evidence_id)],
                )?;
                // Lightweight self results have no plan node, but their input
                // evidence is subject to the same revision invalidation.
                affected_results += tx.tx.execute(
                    "UPDATE execution_results SET review_state='REWORK'
                      WHERE task_id=? AND plan_node_id IS NULL AND review_state IN ('PENDING','ACCEPTED','VERIFIED')
                        AND (EXISTS (SELECT 1 FROM json_each(evidence_refs) WHERE value=?) OR frozen LIKE ?)",
                    params![task_id, evidence_id, format!("%{}%", evidence_id)],
                )?;
            }
            if affected_results > 0 || affected_findings > 0 {
                crate::real::revalidate_task_deliveries(&tx.tx, task_id)?;
            }
            let _ = tx.audit(
                task_id,
                None,
                Actor::af(),
                "material.revised",
                json!({
                    "artifactId": artifact_id,
                    "previousDigest": previous_digest,
                    "newMaterialVersionId": id,
                    "newDigest": digest,
                    "affectedResults": affected_results,
                    "affectedFindings": affected_findings,
                }),
            )?;
        }
        Ok(json!({
            "materialVersionId": id,
            "name": safe_name,
            "version":version,
            "affectedResults":affected_results,
            "affectedFindings":affected_findings,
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

/// List cached public web sources already retrieved during this task, deduplicated
/// by blob digest so parallel executions can reuse them via `af_material_read`
/// instead of searching and downloading duplicate mirrors.
pub fn list_web_sources(db: &Db, task_id: &str) -> Result<Vec<Value>> {
    let policy = task_authority_policy(db, task_id);
    let conn = db.read_conn();
    let rows = get_all_json(
        &conn,
        "SELECT av.id AS materialVersionId, av.name, av.size, av.blob_digest AS digest, av.meta, av.created_at
           FROM artifact_versions av JOIN artifacts a ON a.id=av.artifact_id
          WHERE av.task_id=? AND a.kind='web_source'
          ORDER BY av.created_at DESC, av.rowid DESC",
        params![task_id],
    )?;
    let mut seen_digests = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let digest = row["digest"].as_str().unwrap_or("").to_string();
        if !digest.is_empty() && !seen_digests.insert(digest) {
            continue;
        }
        let meta: Value = row["meta"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let name = row["name"].as_str().unwrap_or("");
        let authority = crate::source::authority_with(&policy, "web_source", &meta, name);
        out.push(json!({
            "materialVersionId": row["materialVersionId"],
            "title": meta["title"].as_str().filter(|s| !s.is_empty()).unwrap_or(name),
            "url": meta["url"],
            "authority": authority,
            "size": row["size"],
            "retrievedAt": meta["retrievedAt"],
        }));
        if out.len() >= 60 {
            break;
        }
    }
    Ok(out)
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
    // Focused evidence reads reuse extraction/decoding of the same immutable
    // material (both PDF and plain text/web_source) so repeated paged reads do
    // not hit disk on every call.
    static TEXT_CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::VecDeque<(String, String)>>,
    > = std::sync::OnceLock::new();
    let cache = TEXT_CACHE.get_or_init(Default::default);
    if let Ok(entries) = cache.lock() {
        if let Some((_, text)) = entries.iter().find(|(key, _)| key == &digest) {
            return Ok(text.clone());
        }
    }
    let cache_put = |digest: &str, text: &str| {
        if text.len() <= 16 * 1024 * 1024 {
            if let Ok(mut entries) = cache.lock() {
                entries.retain(|(key, _)| key != digest);
                while entries.len() >= 16 {
                    entries.pop_front();
                }
                entries.push_back((digest.to_string(), text.to_string()));
            }
        }
    };
    let bytes = blobs.read(&digest)?;
    if bytes.starts_with(b"%PDF") {
        // PDF text extraction. Keep the raw-bytes fallback so a malformed or
        // scanned PDF still produces a readable error/evidence instead of
        // failing the whole material read.
        let extracted = crate::pdf_text::extract(&bytes).ok();
        if let Some(text) = extracted {
            if !text.trim().is_empty() {
                cache_put(&digest, &text);
                return Ok(text);
            }
        }
        anyhow::bail!(
            "PDF 未提取到可读文本：可能是扫描件、图片型 PDF 或加密文件。请上传文字版 PDF，或先 OCR 后再上传。"
        );
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    cache_put(&digest, &text);
    Ok(text)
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
        row["effective"].as_str().and_then(|raw| {
            serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(raw).ok()
        })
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
    persist_evidence(db, task_id, material_version_id, locator, quote, false)
}

/// Register exactly the excerpt returned by a paged read. Repeated table
/// headings must retain their own location instead of resolving to page one.
pub fn ensure_evidence_ranges(
    db: &Db,
    blobs: &BlobStore,
    task_id: &str,
    material_version_id: &str,
    ranges: &[(usize, usize)],
) -> Result<Vec<String>> {
    // Read and index the immutable material once for the whole page, rather
    // than rereading/scanning a full annual report for every evidence excerpt.
    let text = material_text(db, blobs, material_version_id)?;
    let mut byte_offsets = Vec::new();
    let mut line_numbers = Vec::new();
    let mut line = 1;
    for (byte, ch) in text.char_indices() {
        byte_offsets.push(byte);
        line_numbers.push(line);
        if ch == '\n' {
            line += 1;
        }
    }
    byte_offsets.push(text.len());
    line_numbers.push(line);
    // Reject the entire batch before persisting anything.
    for &(start, length) in ranges {
        anyhow::ensure!(
            length > 0 && start.saturating_add(length) < byte_offsets.len(),
            "证据摘录范围超出材料正文"
        );
    }
    ranges
        .iter()
        .map(|&(start, length)| {
            let end = start + length;
            let quote = text[byte_offsets[start]..byte_offsets[end]].to_string();
            let locator = json!({
                "type":"text", "line":line_numbers[start],
                "start":start, "end":end, "offsetUnit":"unicode_scalar",
                "byteStart":byte_offsets[start], "byteEnd":byte_offsets[end]
            });
            persist_evidence(db, task_id, material_version_id, locator, quote, true)
        })
        .collect()
}

fn persist_evidence(
    db: &Db,
    task_id: &str,
    material_version_id: &str,
    locator: Value,
    quote: String,
    exact_location: bool,
) -> Result<String> {
    let digest = digest_text(&quote);
    let conn = db.read_conn();
    let existing = get_all_json(
        &conn,
        "SELECT id,locator FROM evidence WHERE task_id=? AND material_version_id=? AND quote=? ORDER BY rowid",
        params![task_id, material_version_id, quote],
    )?;
    for existing in existing {
        let id = existing["id"].as_str().unwrap_or("").to_string();
        let old: Value = serde_json::from_str(existing["locator"].as_str().unwrap_or("{}"))?;
        if exact_location {
            let same_start = if old["offsetUnit"] == "unicode_scalar" {
                old["start"] == locator["start"]
            } else {
                old["byteStart"].as_u64().or_else(|| old["start"].as_u64())
                    == locator["byteStart"].as_u64()
            };
            if !same_start || old["type"] != "text" {
                continue;
            }
        }
        if old["type"] == "text"
            && (old["offsetUnit"] != "unicode_scalar" || (exact_location && old != locator))
        {
            // Locators are derived from immutable text. Upgrade reused legacy
            // byte offsets too, keeping the evidence ID, quote and digest.
            drop(conn);
            db.write(|tx| {
                tx.tx.execute(
                    "UPDATE evidence SET locator=? WHERE id=?",
                    params![locator.to_string(), id],
                )?;
                Ok(())
            })?;
        }
        return Ok(id);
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
    let mut byte_offset = 0usize;
    for (line_no, segment) in text.split_inclusive('\n').enumerate() {
        let line = segment.trim_end_matches('\n').trim_end_matches('\r');
        if needle.is_empty() || line.contains(needle) {
            let quote = line.trim().chars().take(500).collect::<String>();
            return (
                json!({
                    "type": "text",
                    "line": line_no + 1,
                    "start": offset,
                    "end": offset + line.chars().count(),
                    "offsetUnit": "unicode_scalar",
                    "byteStart": byte_offset,
                    "byteEnd": byte_offset + line.len(),
                }),
                if quote.is_empty() {
                    "(empty line)".into()
                } else {
                    quote
                },
            );
        }
        offset += segment.chars().count();
        byte_offset += segment.len();
    }
    let quote = text.chars().take(300).collect::<String>();
    (
        json!({ "type": "text", "line": 1, "start":0, "end":quote.chars().count(), "offsetUnit":"unicode_scalar", "byteStart":0, "byteEnd":quote.len() }),
        quote,
    )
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
