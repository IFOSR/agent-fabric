use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::error::{ApiError, ApiResult};
use crate::models::Actor;
use crate::scenario::digest_text;
use crate::store::{BlobStore, TaskFs};
use anyhow::Result;
use rusqlite::params;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

fn event_from_row(e: &Value) -> Value {
    json!({
        "recordId": e["record_id"],
        "taskId": e["task_id"],
        "seq": e["seq"],
        "executionId": e["execution_id"],
        "actor": {
            "type": e["actor_type"],
            "id": e["actor_id"],
            "role": e["actor_role"],
        },
        "type": e["type"],
        "occurredAt": e["occurred_at"],
        "causationId": e["causation_id"],
        "payload": e.get("payload").and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!({})),
        "payloadRef": e["payload_ref"],
    })
}

#[allow(clippy::too_many_arguments)]
pub fn query(
    db: &Db,
    task_id: &str,
    event_type: Option<String>,
    execution_id: Option<String>,
    actor_id: Option<String>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<Value> {
    let mut where_parts = vec!["task_id = ?".to_string()];
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(task_id.to_string())];
    if let Some(v) = event_type {
        where_parts.push("type = ?".into());
        values.push(Box::new(v));
    }
    if let Some(v) = execution_id {
        where_parts.push("execution_id = ?".into());
        values.push(Box::new(v));
    }
    if let Some(v) = actor_id {
        where_parts.push("actor_id = ?".into());
        values.push(Box::new(v));
    }
    if let Some(v) = from {
        where_parts.push("occurred_at >= ?".into());
        values.push(Box::new(v));
    }
    if let Some(v) = to {
        where_parts.push("occurred_at <= ?".into());
        values.push(Box::new(v));
    }
    let clause = where_parts.join(" AND ");
    let limit = limit.unwrap_or(200).clamp(1, 1000);
    let offset = offset.unwrap_or(0).max(0);
    let conn = db.read_conn();
    let refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|v| v.as_ref()).collect();
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM audit_events WHERE {}", clause),
        refs.as_slice(),
        |row| row.get(0),
    )?;
    let mut stmt = conn.prepare(&format!(
        "SELECT * FROM audit_events WHERE {} ORDER BY seq LIMIT ? OFFSET ?",
        clause
    ))?;
    let mut all_refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|v| v.as_ref()).collect();
    let limit_box = Box::new(limit) as Box<dyn rusqlite::ToSql>;
    let offset_box = Box::new(offset) as Box<dyn rusqlite::ToSql>;
    all_refs.push(&limit_box);
    all_refs.push(&offset_box);
    let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let rows = stmt.query_map(all_refs.as_slice(), |row| {
        let mut map = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            let value: rusqlite::types::Value = row.get(i)?;
            map.insert(name.clone(), crate::db::sql_to_json(value));
        }
        Ok(Value::Object(map))
    })?;
    let mut events = Vec::new();
    for row in rows {
        events.push(event_from_row(&row?));
    }
    Ok(json!({ "events": events, "total": total }))
}

pub fn lineage(db: &Db, task_id: &str, finding_id: &str) -> ApiResult<Value> {
    let conn = db.read_conn();
    let finding = get_json(
        &conn,
        "SELECT * FROM findings WHERE task_id=? AND id=?",
        params![task_id, finding_id],
    )?
    .ok_or_else(|| ApiError::not_found("finding not found"))?;
    let evidence_ids: Vec<String> = finding
        .get("evidence_refs")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let mut evidence = Vec::new();
    for id in &evidence_ids {
        if let Some(ev) = get_json(
            &conn,
            "SELECT * FROM evidence WHERE task_id=? AND id=?",
            params![task_id, id],
        )? {
            let material = get_json(
                &conn,
                "SELECT * FROM artifact_versions WHERE id=?",
                params![ev["material_version_id"].as_str().unwrap_or("")],
            )?;
            evidence.push(json!({
                "evidenceId": ev["id"],
                "locator": ev.get("locator").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!({})),
                "quote": ev["quote"],
                "digest": ev["digest"],
                "material": material.map(|m| json!({
                    "materialVersionId": m["id"],
                    "name": m["name"],
                    "digest": m["blob_digest"],
                    "size": m["size"],
                    "createdAt": m["created_at"],
                    "meta": m.get("meta").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!({})),
                    "url": Value::Null,
                })),
            }));
        } else {
            evidence.push(json!({ "evidenceId": id, "missing": true }));
        }
    }
    let result = if let Some(result_id) = finding["result_id"].as_str() {
        get_json(
            &conn,
            "SELECT * FROM execution_results WHERE id=?",
            params![result_id],
        )?
    } else {
        None
    };
    let execution = get_json(
        &conn,
        "SELECT * FROM executions WHERE id=?",
        params![finding["execution_id"].as_str().unwrap_or("")],
    )?;
    let tool_calls = get_all_json(
        &conn,
        "SELECT id, tool_name, state, created_at, completed_at, result FROM tool_calls WHERE execution_id=? ORDER BY created_at",
        params![finding["execution_id"].as_str().unwrap_or("")],
    )?
    .into_iter()
    .map(|t| {
        json!({
            "id": t["id"],
            "tool": t["tool_name"],
            "state": t["state"],
            "createdAt": t["created_at"],
            "completedAt": t["completed_at"],
            "result": t.get("result").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()),
        })
    })
    .collect::<Vec<_>>();
    let review_event = if let Some(result) = &result {
        if let Some(record_id) = result["review_record_id"].as_str() {
            get_json(
                &conn,
                "SELECT * FROM audit_events WHERE record_id=?",
                params![record_id],
            )?
            .map(|e| event_from_row(&e))
        } else {
            None
        }
    } else {
        None
    };
    Ok(json!({
        "finding": {
            "id": finding["id"],
            "key": finding["key"],
            "title": finding["title"],
            "statement": finding["statement"],
            "state": finding["state"],
            "createdAt": finding["created_at"],
        },
        "evidence": evidence,
        "result": result.map(|r| json!({
            "id": r["id"],
            "version": r["version"],
            "requirementVersion": r["requirement_version"],
            "reviewState": r["review_state"],
            "summary": r["summary"],
            "unresolved": r.get("unresolved").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!([])),
            "createdAt": r["created_at"],
        })),
        "execution": execution.map(|e| json!({
            "id": e["id"],
            "role": e["role"],
            "status": e["status"],
            "generation": e["generation"],
            "contextSnapshotId": Value::Null,
            "createdAt": e["created_at"],
        })),
        "reviewEvent": review_event,
        "toolCalls": tool_calls,
        "reportVersions": get_all_json(
            &conn,
            "SELECT * FROM artifact_versions WHERE task_id=? AND kind='report' ORDER BY created_at",
            params![task_id]
        )?.into_iter().map(|v| json!({
            "artifactVersionId": v["id"],
            "version": v["version"],
            "name": v["name"],
            "digest": v["blob_digest"],
            "createdAt": v["created_at"],
        })).collect::<Vec<_>>(),
        "archives": get_all_json(
            &conn,
            "SELECT * FROM archives WHERE task_id=? ORDER BY created_at",
            params![task_id]
        )?,
    }))
}

pub fn archives(db: &Db, task_id: &str) -> ApiResult<Vec<Value>> {
    let conn = db.read_conn();
    Ok(get_all_json(
        &conn,
        "SELECT * FROM archives WHERE task_id=? ORDER BY created_at",
        params![task_id],
    )?)
}

fn write_file_bytes(files: &mut Vec<Value>, dir: &Path, rel: &str, bytes: &[u8]) -> Result<()> {
    use sha2::{Digest, Sha256};
    let abs = dir.join(rel);
    if let Some(parent) = abs.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&abs, bytes)?;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    files.push(json!({
        "path": rel,
        "sha256": hex::encode(hasher.finalize()),
        "size": bytes.len(),
    }));
    Ok(())
}

pub fn export(
    db: &Db,
    blobs: &BlobStore,
    task_fs: &TaskFs,
    task_id: &str,
    user_id: &str,
) -> ApiResult<Value> {
    let conn = db.read_conn();
    let task = get_json(&conn,"SELECT * FROM tasks WHERE id=?",params![task_id])?
        .ok_or_else(|| ApiError::not_found("task not found"))?;
    let export_id = new_id("exp");
    let dir = task_fs.exports_dir(task_id).join(&export_id);
    fs::create_dir_all(&dir)?;
    let audit_events = get_all_json(
        &conn,
        "SELECT * FROM audit_events WHERE task_id=? ORDER BY seq",
        params![task_id],
    )?;
    let findings = get_all_json(
        &conn,
        "SELECT * FROM findings WHERE task_id=? ORDER BY created_at",
        params![task_id],
    )?;
    let evidence = get_all_json(
        &conn,
        "SELECT * FROM evidence WHERE task_id=? ORDER BY created_at",
        params![task_id],
    )?;
    let artifact_versions = get_all_json(
        &conn,
        "SELECT * FROM artifact_versions WHERE task_id=? ORDER BY created_at",
        params![task_id],
    )?;
    let archive_rows = get_all_json(
        &conn,
        "SELECT * FROM archives WHERE task_id=? ORDER BY created_at",
        params![task_id],
    )?;
    let scenario = get_json(
        &conn,
        "SELECT * FROM scenario_snapshots WHERE id=?",
        params![task["scenario_snapshot_id"].as_str().unwrap_or("")],
    )?;
    let mut trace_files = Vec::new();
    for (name, table) in [
        ("messages.json", "messages"),
        ("evaluations.json", "evaluation_records"),
        ("tool-calls.json", "tool_calls"),
        ("executions.json", "executions"),
        ("requests.json", "human_requests"),
        ("results.json", "execution_results"),
        ("result-reviews.json", "result_reviews"),
        ("deliverables.json", "deliverables"),
        ("plan-versions.json", "plan_versions"),
        ("plan-nodes.json", "plan_nodes"),
        ("task-specifications.json", "task_specs"),
        ("task-permissions.json", "task_access"),
    ] {
        let rows = get_all_json(
            &conn,
            &format!("SELECT * FROM {} WHERE task_id=? ORDER BY rowid", table),
            params![task_id],
        )?;
        trace_files.push((name, serde_json::to_vec_pretty(&rows)?));
    }
    trace_files.push((
        "effective-domain.json",
        task["effective_config"]
            .as_str()
            .unwrap_or("{}")
            .as_bytes()
            .to_vec(),
    ));
    trace_files.push(("task.json", serde_json::to_vec_pretty(&task)?));
    trace_files.push(("scenario-snapshot.json", serde_json::to_vec_pretty(&scenario)?));
    let revisions=get_all_json(&conn,"SELECT * FROM scenario_revisions WHERE id IN (
        SELECT scenario_revision_id FROM tasks WHERE id=?
        UNION SELECT domain_revision_id FROM task_specs WHERE task_id=?
        UNION SELECT json_extract(snapshot,'$.scenario.revisionId') FROM deliverables WHERE task_id=?
        UNION SELECT json_extract(meta,'$.assurance.revisionId') FROM artifact_versions WHERE task_id=?
    ) ORDER BY created_at", params![task_id,task_id,task_id,task_id])?;
    trace_files.push(("scenario-revisions.json",serde_json::to_vec_pretty(&revisions)?));
    drop(conn);

    let mut omissions=Vec::new();
    let audit_json = audit_events
        .iter()
        .map(|e| serde_json::to_string(&event_from_row(e)).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    let mut files = Vec::new();
    for (name, bytes) in trace_files {
        write_file_bytes(&mut files, &dir, name, &bytes)?;
    }
    write_file_bytes(
        &mut files,
        &dir,
        "audit.jsonl",
        format!("{}\n", audit_json).as_bytes(),
    )?;
    write_file_bytes(
        &mut files,
        &dir,
        "findings.json",
        serde_json::to_string_pretty(&findings)?.as_bytes(),
    )?;
    write_file_bytes(
        &mut files,
        &dir,
        "evidence.json",
        serde_json::to_string_pretty(&evidence)?.as_bytes(),
    )?;
    write_file_bytes(
        &mut files,
        &dir,
        "artifacts.json",
        serde_json::to_string_pretty(&artifact_versions)?.as_bytes(),
    )?;
    write_file_bytes(
        &mut files,
        &dir,
        "archives.json",
        serde_json::to_string_pretty(&archive_rows)?.as_bytes(),
    )?;
    for version in &artifact_versions {
        if version["kind"] == "report" {
            let meta: Value =
                serde_json::from_str(version["meta"].as_str().unwrap_or("{}")).unwrap_or_default();
            if meta["assurance"].is_object() {
                let actual = digest_text(&meta["assurance"].to_string());
                if meta["assuranceDigest"].as_str().is_some_and(|d|d != actual) {
                    return Err(ApiError::conflict(
                        "ASSURANCE_DIGEST_MISMATCH",
                        "报告履约快照摘要不一致，不能作为完整审计包导出",
                    ));
                }
                let rel = format!(
                    "assurance/v{}-{}.json",
                    version["version"].as_i64().unwrap_or(0),
                    version["id"].as_str().unwrap_or("")
                );
                write_file_bytes(
                    &mut files,
                    &dir,
                    &rel,
                    &serde_json::to_vec_pretty(
                        &json!({"reportVersionId":version["id"],"reportDigest":version["blob_digest"],"assuranceDigest":actual,"assurance":meta["assurance"]}),
                    )?,
                )?;
            }
        }
        let digest = version["blob_digest"].as_str().unwrap_or("");
        let blob=if digest.len()==64 && digest.bytes().all(|b|b.is_ascii_hexdigit()) {blobs.read(digest)} else {Err(anyhow::anyhow!("invalid digest"))};
        match blob {
          Ok(bytes) => {
            use sha2::{Digest,Sha256};
            let actual=hex::encode(Sha256::digest(&bytes));
            if actual != digest { omissions.push(json!({"artifactVersionId":version["id"],"name":version["name"],"reason":"文件内容与留存摘要不一致","expected":digest,"actual":actual})); }
            let rel = if version["kind"].as_str() == Some("report") {
                format!(
                    "reports/v{}-{}.md",
                    version["version"].as_i64().unwrap_or(0),
                    version["id"].as_str().unwrap_or("")
                )
            } else {
                format!("sources/{}.bin", version["id"].as_str().unwrap_or(""))
            };
            write_file_bytes(&mut files, &dir, &rel, &bytes)?;
          },
          Err(_) => omissions.push(json!({"artifactVersionId":version["id"],"name":version["name"],"reason":"留存文件无法读取","expected":digest})),
        }
    }
    let completeness=json!({"filesComplete":omissions.is_empty(),"issues":omissions,"note":"已检查登记材料和交付文件的可读取性与内容摘要；不代表业务合规或所有依据完整。"});
    let manifest = json!({
        "exportId": export_id,
        "scope":"whole_task_all_versions",
        "throughSequence":task["event_seq"],
        "completeness":completeness,
        "taskId": task_id,
        "exportedBy": user_id,
        "exportedAt": now_iso(),
        "scenario": scenario.map(|s| json!({
            "snapshotId": s["id"],
            "scenarioId": s["scenario_id"],
            "version": s["version"],
            "digest": s["digest"],
        })),
        "auditEvents": audit_events.len(),
        "findings": findings.len(),
        "evidence": evidence.len(),
        "artifactVersions": artifact_versions.len(),
        "archives": archive_rows.len(),
        "files": files,
    });
    let manifest_digest = digest_text(&serde_json::to_string(&files)?);
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    db.write(|tx| {
        tx.audit(
            task_id,
            None,
            Actor::user(user_id),
            "audit.exported",
            json!({ "exportId": export_id, "manifestDigest": manifest_digest, "files": files.iter().map(|f| f["path"].clone()).collect::<Vec<_>>() }),
        )?;
        Ok(())
    })?;
    Ok(json!({
        "exportId": export_id,
        "manifestDigest": manifest_digest,
        "manifestUrl":format!("/api/tasks/{}/exports/{}",task_id,export_id),
        "completeness":completeness,
        "files": files.iter().map(|file| {
            let mut file = file.clone();
            file["url"] = json!(format!("/api/tasks/{}/exports/{}/files/{}", task_id, export_id, file["path"].as_str().unwrap_or("")));
            file
        }).collect::<Vec<_>>(),
        "dir": dir.to_string_lossy(),
    }))
}

pub fn read_archives(db: &Db, task_id: &str) -> ApiResult<Value> {
    Ok(json!({ "archives": archives(db, task_id)? }))
}
