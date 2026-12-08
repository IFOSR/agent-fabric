use crate::db::{get_all_json, get_json, Db};
use anyhow::Result;
use serde_json::{json, Value};

fn sanitize_artifact_name(name: &str, versions: &[Value]) -> String {
    let garbled =
        name.contains('\u{FFFD}') || name.chars().filter(|c| *c == '\u{FFFD}').count() > 1;
    if !garbled && !name.trim().is_empty() {
        return name.to_string();
    }
    let url = versions.iter().find_map(|v| {
        v.get("meta")
            .and_then(|m| m.get("url"))
            .and_then(Value::as_str)
    });
    if let Some(url) = url {
        if let Ok(parsed) = reqwest::Url::parse(url) {
            if let Some(host) = parsed.host_str() {
                return format!("公开来源 · {}", host);
            }
        }
    }
    if name.trim().is_empty() {
        "公开来源".into()
    } else {
        "公开来源（原始标题编码异常）".into()
    }
}

fn stage_child(
    status: &str,
    run_state: &str,
    cleanup_state: &str,
    updated_at: &str,
    pending_result: bool,
    pending_request_at: Option<&str>,
    is_current: bool,
) -> (&'static str, &'static str, String) {
    if status == "REWORK" {
        return ("REWORKED", "none", updated_at.into());
    }
    if status == "ACCEPTED" {
        return ("COMPLETED", "none", updated_at.into());
    }
    if !is_current {
        return ("SUPERSEDED", "none", updated_at.into());
    }
    if status == "BLOCKED" {
        return ("BLOCKED", "none", updated_at.into());
    }
    if let Some(at) = pending_request_at {
        return ("WAITING_USER", "user", at.into());
    }
    if matches!(status, "QUEUED" | "CREATED" | "STARTING") {
        return ("QUEUED", "af", updated_at.into());
    }
    if status == "ACTIVE" {
        if run_state == "RUNNING" {
            return ("RUNNING", "agent", updated_at.into());
        }
        if run_state == "COMPACTING" {
            return ("COMPACTING", "af", updated_at.into());
        }
        if run_state == "RECOVERY_BLOCKED" {
            return ("RECOVERY_BLOCKED", "user", updated_at.into());
        }
        if matches!(run_state, "WAITING_USER" | "WAITING_APPROVAL") {
            return ("WAITING_USER", "user", updated_at.into());
        }
        if pending_result {
            return ("AWAITING_REVIEW", "main", updated_at.into());
        }
        if cleanup_state == "RELEASED" {
            return ("FAILED", "main", updated_at.into());
        }
        return ("STALLED", "af", updated_at.into());
    }
    if status == "SUBMITTED" {
        if pending_result {
            return ("AWAITING_REVIEW", "main", updated_at.into());
        }
        return ("COMPLETED", "none", updated_at.into());
    }
    if matches!(status, "FAILED" | "UNKNOWN" | "STOPPED") {
        return ("FAILED", "main", updated_at.into());
    }
    ("NOT_STARTED", "af", updated_at.into())
}

pub fn report_review_state(conn: &rusqlite::Connection, task_id: &str) -> Result<Option<Value>> {
    // Only the current round's report can be the review target. A report left
    // in an earlier round stays confirmable from the delivery list, but it must
    // not surface as the live review node while a later question is running.
    // Reports with no owning deliverable are the legacy path and stay visible.
    let report = get_json(
        conn,
        "SELECT av.id, av.created_at,
                COALESCE(e.seq, (
                    SELECT ae.seq FROM audit_events ae
                     WHERE ae.task_id=av.task_id AND ae.type='report.rendered'
                       AND json_extract(ae.payload,'$.artifactVersionId')=av.id
                     ORDER BY ae.seq DESC LIMIT 1
                )) AS seq,
                av.record_id,
                json_extract(av.meta,'$.requirementVersion') AS requirement_version
           FROM artifact_versions av
           LEFT JOIN audit_events e ON e.record_id = av.record_id
          WHERE av.task_id=? AND av.kind='report'
            AND (
              NOT EXISTS (SELECT 1 FROM deliverables d
                           WHERE d.task_id=av.task_id AND d.artifact_version_id=av.id)
              OR COALESCE((
                   SELECT json_extract(d.snapshot,'$.sourceMessageId') FROM deliverables d
                    WHERE d.task_id=av.task_id AND d.artifact_version_id=av.id
                    ORDER BY d.created_at DESC, d.rowid DESC LIMIT 1
                 ), '') = COALESCE((
                   SELECT m.id FROM messages m
                    WHERE m.task_id=av.task_id AND m.sender='user'
                    ORDER BY m.created_at DESC, m.rowid DESC LIMIT 1
                 ), '')
            )
          ORDER BY av.created_at DESC, av.rowid DESC LIMIT 1",
        rusqlite::params![task_id],
    )?;
    let Some(report) = report else {
        return Ok(None);
    };
    let version_id = report["id"].as_str().unwrap_or("").to_string();
    let seq = report["seq"].as_i64();
    // The requirement version carried by the artifact is authoritative: a report
    // produced for an older requirement cannot be the current review target, no
    // matter how the audit timeline is ordered.
    let stale_requirement = conn
        .query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            rusqlite::params![task_id],
            |row| row.get::<_, i64>(0),
        )
        .ok()
        .zip(report["requirement_version"].as_i64())
        .is_some_and(|(current, artifact)| artifact < current);
    let later_message = stale_requirement
        || if let Some(seq) = seq {
            conn.query_row(
                "SELECT 1 FROM audit_events WHERE task_id=? AND type IN ('requirement.changed','plan.reworked') AND seq>? LIMIT 1",
                rusqlite::params![task_id, seq],
                |_| Ok(true),
            )
            .ok()
            .or(Some(false))
            .unwrap_or(false)
        } else {
            false
        };
    if later_message {
        return Ok(Some(
            json!({ "versionId": version_id, "state": "superseded" }),
        ));
    }
    let confirmed: bool = conn
        .query_row(
            "SELECT 1 FROM audit_events WHERE task_id=?
               AND type IN ('report.confirmed','report.archived')
               AND json_extract(payload,'$.reportVersionId')=? LIMIT 1",
            rusqlite::params![task_id, version_id],
            |_| Ok(true),
        )
        .ok()
        .or(Some(false))
        .unwrap_or(false);
    Ok(Some(json!({
        "versionId": version_id,
        "state": if confirmed { "confirmed" } else { "pending" }
    })))
}

pub fn build_snapshot(
    db: &Db,
    task_id: &str,
    subject_id: &str,
    permissions: Vec<String>,
) -> Result<Value> {
    build_task_view(db, task_id, subject_id, permissions, false)
}

// Chat shares the same ordering, execution states, permissions and report review
// as the full snapshot, but never constructs the evidence or audit histories.
pub fn build_task_view(
    db: &Db,
    task_id: &str,
    subject_id: &str,
    permissions: Vec<String>,
    chat: bool,
) -> Result<Value> {
    build_task_view_scoped(db, task_id, subject_id, permissions, chat, true)
}

/// Execution, evidence and material views do not consume the audit history.
/// Skip its SQL and JSON construction, rather than discarding it after loading.
pub fn build_task_view_scoped(
    db: &Db,
    task_id: &str,
    subject_id: &str,
    permissions: Vec<String>,
    chat: bool,
    include_audit: bool,
) -> Result<Value> {
    build_task_view_for_scope(db, task_id, subject_id, permissions, if chat { TaskViewScope::Chat } else if include_audit { TaskViewScope::Full } else { TaskViewScope::Detail })
}

#[derive(Clone, Copy)]
pub enum TaskViewScope { Chat, Summary, Graph, Detail, Full }

/// The graph shares all status/acceptance logic, but omits unrelated history.
pub fn build_task_view_for_scope(
    db: &Db,
    task_id: &str,
    subject_id: &str,
    permissions: Vec<String>,
    scope: TaskViewScope,
) -> Result<Value> {
    let chat = matches!(scope, TaskViewScope::Chat | TaskViewScope::Summary);
    let graph = matches!(scope, TaskViewScope::Graph);
    let include_audit = matches!(scope, TaskViewScope::Full) && permissions.iter().any(|p| p == "audit");
    let include_messages = !matches!(scope, TaskViewScope::Graph | TaskViewScope::Summary);
    let conn = db.read_conn();
    let task = get_json(
        &conn,
        "SELECT * FROM tasks WHERE id=?",
        rusqlite::params![task_id],
    )?
    .ok_or_else(|| anyhow::anyhow!("task not found"))?;
    let frozen: Value = task
        .get("effective_config")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let authority_policy: crate::source::AuthorityPolicy =
        serde_json::from_value(frozen["authority"].clone()).unwrap_or_default();
    let scenario_row = get_json(
        &conn,
        "SELECT * FROM scenario_snapshots WHERE id=?",
        rusqlite::params![task["scenario_snapshot_id"].as_str().unwrap_or("")],
    )?
    .unwrap_or_else(|| json!({}));
    let scenario_revision = get_json(
        &conn,
        "SELECT id,actor_id,created_at,digest,effective_digest,parent_revision_id,editable
           FROM scenario_revisions WHERE id=?",
        rusqlite::params![task["scenario_revision_id"].as_str().unwrap_or("")],
    )?;
    let scenario_definition = scenario_revision.as_ref().map(|revision| {
        let editable: Value = revision["editable"]
            .as_str()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_else(|| json!({}));
        let role_details = editable["roles"]
            .as_object()
            .map(|roles| {
                roles
                    .iter()
                    .map(|(id, role)| json!({
                        "id": id,
                        "name": role["name"],
                        "description": role["description"],
                        "whenToUse": role["whenToUse"],
                        "enabled": role["enabled"],
                        "isMain": role["isMain"],
                        "tools": role["tools"],
                        "skills": role["skills"],
                        "modelProfile": role["modelProfile"],
                    }))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        json!({
            "revisionId": revision["id"],
            "actorId": revision["actor_id"],
            "createdAt": revision["created_at"],
            "digest": revision["digest"],
            "effectiveDigest": revision["effective_digest"],
            "parentRevisionId": revision["parent_revision_id"],
            "business": editable["business"],
            "roles": role_details,
            "delivery": {
                "instructions": editable["delivery"]["instructions"],
                "summary": editable["delivery"]["summary"],
                "evidenceRequired": editable["delivery"]["evidenceRequired"],
                "sections": editable["delivery"]["sections"],
            },
            "knowledgeCount": editable["knowledge"].as_array().map(Vec::len).unwrap_or(0),
            "gaps": editable["gaps"],
        })
    });
    let manifest: Value = scenario_row
        .get("manifest")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let mut roles: Vec<String> = manifest
        .get("roles")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    roles.sort();

    let plan_row = get_json(
        &conn,
        "SELECT * FROM plan_versions WHERE task_id=? ORDER BY version DESC LIMIT 1",
        rusqlite::params![task_id],
    )?;
    let plan = if let Some(plan_row) = &plan_row {
        let version = plan_row["version"].as_i64().unwrap_or(0);
        let mut nodes = get_all_json(
            &conn,
            "SELECT * FROM plan_nodes WHERE task_id=? AND plan_version=? ORDER BY rowid",
            rusqlite::params![task_id, version],
        )?;
        // Chat/summary projections only need node/execution status, not full
        // multi-MB frozen-candidate SHA-256 re-verification on every switch.
        // Graph/detail/full views still run the full integrity projection.
        if !chat {
            crate::real::project_current_node_states(&conn, task_id, &mut nodes)?;
        }
        let spec_rows = if chat {
            Vec::new()
        } else {
            get_all_json(
                &conn,
                "SELECT * FROM task_specs WHERE task_id=? AND plan_version=? ORDER BY rowid",
                rusqlite::params![task_id, version],
            )?
        };
        let specs: std::collections::HashMap<String, Value> = spec_rows
            .iter()
            .map(|s| {
                (
                    s["node_id"].as_str().unwrap_or("").to_string(),
                    json!({
                        "nodeId": s["node_id"],
                        "moduleId": s["module_id"],
                        "assignee": s["assignee"],
                        "mode": s["mode"],
                        "scope": s["scope"],
                        "basis": parse_json(s.get("basis").and_then(Value::as_str).unwrap_or("{}"), json!({})),
                        "inputs": parse_json(s.get("inputs").and_then(Value::as_str).unwrap_or("{}"), json!({})),
                        "expectedOutput": s["expected_output"],
                        "standards": parse_json(s.get("standards").and_then(Value::as_str).unwrap_or("[]"), json!([])),
                        "standardDigest": s["standard_digest"],
                        "contractId": s["contract_id"],
                        "requirementVersion": s["requirement_version"],
                        "domainRevisionId": s["domain_revision_id"],
                    }),
                )
            })
            .collect();
        Some(json!({
            "taskId": task_id,
            "version": version,
            "nodes": nodes.iter().map(|n| json!({
                "nodeId": n["node_id"],
                "title": n["title"],
                "assignee": n["assignee"],
                "status": n["status"],
                "reviewReason": n["reviewReason"],
                "deps": parse_json(n.get("deps").and_then(Value::as_str).unwrap_or("[]"), json!([])),
                "executionId": n["execution_id"],
                "requirementVersion": n["requirement_version"],
                "spec": specs.get(n["node_id"].as_str().unwrap_or("")).cloned(),
            })).collect::<Vec<_>>()
        }))
    } else {
        None
    };

    let execution_rows = get_all_json(
        &conn,
        "SELECT * FROM executions WHERE task_id=? ORDER BY created_at, rowid",
        rusqlite::params![task_id],
    )?;
    let pending_requests = get_all_json(
        &conn,
        "SELECT execution_id, MIN(created_at) AS at FROM human_requests
          WHERE task_id=? AND status='PENDING'
            AND COALESCE(json_extract(meta,'$.blocking'),'task')<>'advisory'
          GROUP BY execution_id",
        rusqlite::params![task_id],
    )?;
    let pending_request_map: std::collections::HashMap<String, String> = pending_requests
        .iter()
        .map(|r| {
            (
                r["execution_id"].as_str().unwrap_or("").to_string(),
                r["at"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let current_child_ids: std::collections::HashSet<String> = plan
        .as_ref()
        .and_then(|p| p.get("nodes"))
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|n| n["executionId"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    let latest_main = execution_rows
        .iter()
        .filter(|e| e["role"].as_str() == Some("main"))
        .last()
        .and_then(|e| e["id"].as_str())
        .map(ToString::to_string);

    let unbound = crate::dispatch::unbound_executions(&conn, task_id)?;
    let dispatch_error = |title: &str| format!(
        "「{title}」的执行与任务步骤失去关联，结果暂时无法提交。已有成果已保留；点击“从中断处继续”校验并恢复派发后重试。"
    );
    let mut executions = Vec::new();
    for e in &execution_rows {
        let id = e["id"].as_str().unwrap_or("");
        let role = e["role"].as_str().unwrap_or("");
        let updated_at = e["updated_at"].as_str().unwrap_or("");
        let tool_calls: i64 = conn.query_row(
            "SELECT COUNT(*) FROM tool_calls WHERE execution_id=?",
            rusqlite::params![id],
            |row| row.get(0),
        )?;
        let findings: i64 = conn.query_row(
            "SELECT COUNT(*) FROM findings WHERE execution_id=?",
            rusqlite::params![id],
            |row| row.get(0),
        )?;
        let pending_result = get_json(
            &conn,
            "SELECT id FROM execution_results WHERE execution_id=? AND review_state='PENDING' ORDER BY version DESC LIMIT 1",
            rusqlite::params![id],
        )?
        .and_then(|v| v["id"].as_str().map(ToString::to_string));
        let failure = get_json(
            &conn,
            "SELECT payload FROM audit_events WHERE execution_id=? AND type IN ('execution.failed','execution.model_error') ORDER BY seq ASC LIMIT 1",
            rusqlite::params![id],
        )?
        .and_then(|v| v.get("payload").and_then(Value::as_str).map(ToString::to_string))
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
        // What the last request actually asked for: configured budget, target,
        // final sent limit and the input estimate used to clamp it.
        let budget = get_json(
            &conn,
            "SELECT context_window,input_estimate,configured_max_tokens,target_output_tokens,sent_max_tokens,safety_margin,clamped,reason,created_at
               FROM request_observations WHERE execution_id=? ORDER BY request_seq DESC, rowid DESC LIMIT 1",
            rusqlite::params![id],
        )?;
        let recovery = get_json(
            &conn,
            "SELECT type, occurred_at, payload FROM audit_events
              WHERE task_id=? AND execution_id=?
                AND type IN ('recovery.checkpoint_saved','recovery.compaction_requested','compaction.failed','recovery.blocked')
              ORDER BY seq DESC LIMIT 1",
            rusqlite::params![task_id, id],
        )?;
        // A session rebuilt from the checkpoint supersedes its predecessor; the
        // old execution is historical, not a failure the user must handle.
        let successor = get_json(
            &conn,
            "SELECT id FROM executions WHERE predecessor_execution_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
            rusqlite::params![id],
        )?
        .and_then(|row| row["id"].as_str().map(ToString::to_string));
        let activity = if chat || graph {
            Vec::new()
        } else {
            get_all_json(
                &conn,
                "SELECT tool_name, state, created_at, error, result FROM tool_calls WHERE execution_id=? ORDER BY created_at DESC LIMIT 30",
                rusqlite::params![id],
            )?
            .into_iter()
            .map(|t| {
                let preview = t
                    .get("result")
                    .and_then(Value::as_str)
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|v| {
                        v.get("preview")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    });
                json!({
                    "toolId": t["tool_name"],
                    "state": t["state"],
                    "at": t["created_at"],
                    "error": t["error"],
                    "preview": preview,
                })
            })
            .collect::<Vec<_>>()
        };
        let is_current = if role == "main" {
            latest_main.as_deref() == Some(id)
        } else {
            current_child_ids.contains(id)
        };
        let pending_at = pending_request_map.get(id).map(String::as_str);
        let (stage, owner, stage_since) = if role == "main" {
            // Main stages are refined below.
            ("MAIN_IDLE", "user", updated_at.to_string())
        } else {
            stage_child(
                e["status"].as_str().unwrap_or(""),
                e["run_state"].as_str().unwrap_or(""),
                e["cleanup_state"].as_str().unwrap_or(""),
                updated_at,
                pending_result.is_some(),
                pending_at,
                is_current,
            )
        };
        let error = if successor.is_some() {
            None
        } else if matches!(
            e["status"].as_str().unwrap_or(""),
            "FAILED" | "UNKNOWN" | "STOPPED" | "BLOCKED"
        ) {
            failure
                .as_ref()
                .and_then(|f| f.get("reason").or_else(|| f.get("error")))
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .or_else(|| Some("执行失败".into()))
        } else {
            None
        };
        let mut allowed_tools: Vec<String> =
            serde_json::from_str(e["allowed_tools"].as_str().unwrap_or("[]")).unwrap_or_default();
        if role == "main"
            && task["kind"].as_str() != Some(crate::scenario::service::BUILDER_TASK_KIND)
        {
            // Match the two framework capabilities granted by handle_tool.
            for tool in ["af.progress_snapshot", "af.apply_requirement"] {
                if !allowed_tools.iter().any(|granted| granted == tool) {
                    allowed_tools.push(tool.to_string());
                }
            }
        }
        executions.push(json!({
            "id": id,
            "taskId": e["task_id"],
            "sessionId": e["session_id"],
            "planNodeId": e["plan_node_id"],
            "role": role,
            "status": e["status"],
            "runState": e["run_state"],
            "cleanupState": e["cleanup_state"],
            "stage": stage,
            "owner": owner,
            "stageSince": stage_since,
            "generation": e["generation"],
            "deadline": e["deadline"],
            "progress": e.get("progress").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()),
            "createdAt": e["created_at"],
            "updatedAt": e["updated_at"],
            "predecessorExecutionId": e["predecessor_execution_id"],
            "allowedTools": allowed_tools,
            "toolCalls": tool_calls,
            "findings": findings,
            "error": error,
            "pendingResultId": pending_result,
            "successorExecutionId": successor,
            "activity": activity,
            "budget": budget,
            "recovery": recovery.map(|row| {
                let payload = row["payload"].as_str().and_then(|raw| serde_json::from_str::<Value>(raw).ok()).unwrap_or_else(|| json!({}));
                json!({"type": row["type"], "at": row["occurred_at"], "reason": payload["reason"], "attempts": payload["attempts"], "strategy": payload["strategy"], "checkpointVersion": payload["version"], "preserved": payload["preserved"]})
            }),
        }));
        if let Some(orphan) = unbound.iter().find(|row| row["id"].as_str() == Some(id)) {
            let row = executions.last_mut().unwrap();
            row["stage"] = json!("DISPATCH_BLOCKED");
            row["owner"] = json!("user");
            row["error"] = json!(dispatch_error(orphan["title"].as_str().unwrap_or("未完成步骤")));
        }
    }

    let task_status = task["status"].as_str().unwrap_or("");
    let task_active = !matches!(task_status, "STOPPED" | "STOPPING" | "DELIVERED");
    let pending_child_count = executions
        .iter()
        .filter(|e| {
            e["role"].as_str() != Some("main")
                && matches!(
                    e["stage"].as_str().unwrap_or(""),
                    "AWAITING_REVIEW" | "FAILED" | "STALLED"
                )
        })
        .count();
    let open_main_nodes: i64 = if let Some(plan) = &plan {
        conn.query_row(
            "SELECT COUNT(*) FROM plan_nodes WHERE task_id=? AND plan_version=? AND assignee='main' AND status NOT IN ('DONE','CANCELLED')",
            rusqlite::params![task_id, plan["version"].as_i64().unwrap_or(0)],
            |row| row.get(0),
        )?
    } else {
        0
    };
    // Main work that can actually start now (dependencies finished). A main
    // waiting on running children is not interrupted work.
    let ready_main_nodes: i64 = if let Some(plan) = &plan {
        let nodes = plan["nodes"].as_array().cloned().unwrap_or_default();
        let done = |node_id: &str| {
            nodes.iter().any(|node| {
                node["nodeId"].as_str() == Some(node_id)
                    && matches!(
                        node["status"].as_str().unwrap_or(""),
                        "DONE" | "CANCELLED" | "STALE"
                    )
            })
        };
        nodes
            .iter()
            .filter(|node| {
                node["assignee"].as_str() == Some("main")
                    && !matches!(
                        node["status"].as_str().unwrap_or(""),
                        "DONE" | "CANCELLED" | "STALE"
                    )
                    && node["deps"]
                        .as_array()
                        .map(|deps| deps.iter().filter_map(Value::as_str).all(done))
                        .unwrap_or(false)
            })
            .count() as i64
    } else {
        0
    };
    let pending_work = pending_child_count > 0 || open_main_nodes > 0;
    let supervision_boundary = crate::real::supervision_boundary(&conn, task_id)?;
    let stale_cutoff = (chrono::Utc::now() - chrono::Duration::seconds(600)).to_rfc3339();
    let pause = get_json(&conn,
        "SELECT occurred_at, payload FROM audit_events WHERE task_id=? AND type='main.supervision_paused' AND seq>? ORDER BY seq DESC LIMIT 1",
        rusqlite::params![task_id, supervision_boundary])?;
    for execution in executions.iter_mut() {
        if execution["role"].as_str() != Some("main") {
            continue;
        }
        let status = execution["status"].as_str().unwrap_or("");
        let run_state = execution["runState"].as_str().unwrap_or("");
        let cleanup = execution["cleanupState"].as_str().unwrap_or("");
        let updated_at = execution["updatedAt"].as_str().unwrap_or("").to_string();
        let unavailable =
            cleanup == "RELEASED" || matches!(status, "FAILED" | "UNKNOWN" | "STOPPED");
        let truncation = get_json(&conn,
            "SELECT seq, occurred_at, payload FROM audit_events WHERE task_id=? AND execution_id=? AND type='execution.truncated' AND seq>? AND seq>(SELECT COALESCE(MAX(seq),0) FROM audit_events WHERE task_id=? AND execution_id=? AND type='message.assistant') ORDER BY seq DESC LIMIT 1",
            rusqlite::params![task_id, execution["id"].as_str().unwrap_or(""), supervision_boundary, task_id, execution["id"].as_str().unwrap_or("")])?;
        // Recovery visibility is event-sourced: a compaction in flight and a
        // blocked recovery must be shown as what they are, not as an idle main.
        let execution_key = execution["id"].as_str().unwrap_or("").to_string();
        let compaction_open = get_json(&conn,
            "SELECT occurred_at FROM audit_events WHERE task_id=? AND execution_id=? AND type='compaction.started'
               AND seq > (SELECT COALESCE(MAX(seq),0) FROM audit_events WHERE task_id=? AND execution_id=? AND type IN ('compaction.completed','compaction.failed'))
               AND occurred_at > ? ORDER BY seq DESC LIMIT 1",
            rusqlite::params![task_id, execution_key, task_id, execution_key, stale_cutoff])?;
        // A human continuation opens a new recovery window; a blocked state
        // recorded before that request no longer describes the task.
        let blocked = get_json(&conn,
            "SELECT occurred_at, payload FROM audit_events WHERE task_id=? AND execution_id=? AND type='recovery.blocked' AND seq>? ORDER BY seq DESC LIMIT 1",
            rusqlite::params![task_id, execution_key, supervision_boundary])?;
        let (stage, owner, since) = if !is_current_main(&execution["id"], &latest_main) {
            ("SUPERSEDED", "none", updated_at.clone())
        } else if !unbound.is_empty() && task_active {
            execution["error"] = json!("专业 Agent 的结果提交受阻；从中断处继续后，主 Agent 将接收结果并继续验收。");
            ("MAIN_WAITING_SUBMISSION", "user", updated_at.clone())
        } else if run_state == "DELIVERY_BLOCKED" && status == "BLOCKED" {
            let error = get_json(&conn, "SELECT payload FROM audit_events WHERE task_id=? AND execution_id=? AND type='delivery.blocked' ORDER BY seq DESC LIMIT 1", rusqlite::params![task_id,execution_key])?;
            execution["error"] = error.and_then(|row| serde_json::from_str::<Value>(row["payload"].as_str().unwrap_or("{}")).ok()).map(|payload| payload["reason"].clone()).unwrap_or(json!("报告生成受阻，成果已保留"));
            ("DELIVERY_BLOCKED", "none", updated_at.clone())
        } else if status == "BLOCKED" {
            ("BLOCKED", "none", updated_at.clone())
        } else if pending_request_map.contains_key(execution["id"].as_str().unwrap_or("")) {
            (
                "WAITING_USER",
                "user",
                pending_request_map
                    .get(execution["id"].as_str().unwrap_or(""))
                    .cloned()
                    .unwrap_or_else(|| updated_at.clone()),
            )
        } else if run_state == "RUNNING" {
            ("MAIN_BUSY", "agent", updated_at.clone())
        } else if compaction_open.is_some() {
            execution["error"] =
                json!("正在压缩上下文并重算请求预算；压缩完成后会自动继续，不需重新发送指令");
            (
                "COMPACTING",
                "af",
                compaction_open
                    .as_ref()
                    .and_then(|c| c["occurred_at"].as_str())
                    .unwrap_or(&updated_at)
                    .to_string(),
            )
        } else if run_state == "RECOVERY_BLOCKED" && blocked.is_some() {
            let (reason, preserved) = blocked
                .as_ref()
                .map(|row| {
                    let payload = parse_json(row["payload"].as_str().unwrap_or("{}"), json!({}));
                    (
                        payload["reason"]
                            .as_str()
                            .unwrap_or("自动恢复已停止")
                            .to_string(),
                        payload["preserved"].clone(),
                    )
                })
                .unwrap_or_else(|| ("自动恢复已停止".into(), Value::Null));
            execution["error"] = json!(format!("{reason}。已保留的成果：已验收结果 {} 个、已确认结论 {} 个、报告草稿 {} 段。修复后发送新的继续指令即可恢复。",
                preserved["acceptedResults"].as_i64().unwrap_or(0),
                preserved["findings"].as_i64().unwrap_or(0),
                preserved["reportSections"].as_i64().unwrap_or(0)));
            (
                "RECOVERY_BLOCKED",
                "user",
                blocked
                    .as_ref()
                    .and_then(|row| row["occurred_at"].as_str())
                    .unwrap_or(&updated_at)
                    .to_string(),
            )
        } else if matches!(run_state, "WAITING_USER" | "WAITING_APPROVAL") {
            ("WAITING_USER", "user", updated_at.clone())
        } else if pending_work && task_active && pause.is_some() {
            let pause = pause.as_ref().unwrap();
            let payload = parse_json(pause["payload"].as_str().unwrap_or("{}"), json!({}));
            execution["error"] = json!(format!(
                "{}。发送新的继续指令会开启新一轮有上限的恢复。",
                payload["reason"].as_str().unwrap_or("自动续执行已暂停")
            ));
            (
                "MAIN_PAUSED",
                "user",
                pause["occurred_at"]
                    .as_str()
                    .unwrap_or(&updated_at)
                    .to_string(),
            )
        } else if pending_work
            && task_active
            && truncation.is_some()
            && ready_main_nodes == 0
            && pending_request_map.is_empty()
        {
            // Main is only waiting on children; its own truncated turn has a
            // saved checkpoint and will resume when there is reviewable work.
            execution["error"] = json!(
                "主执行上次回合被截断，检查点已保存；当前在等待子执行完成，完成后会自动恢复继续。"
            );
            ("MAIN_PENDING", "main", updated_at.clone())
        } else if pending_work && task_active && truncation.is_some() {
            let truncation = truncation.as_ref().unwrap();
            let payload = parse_json(truncation["payload"].as_str().unwrap_or("{}"), json!({}));
            let sent = payload["sentMaxTokens"].as_i64().unwrap_or(0);
            let configured = payload["configuredMaxTokens"].as_i64().unwrap_or(0);
            let classification = payload["classification"]
                .as_str()
                .unwrap_or("provider_truncated");
            let detail = if configured == 0 && sent == 0 {
                "本次截断发生在请求预算记录启用之前：没有保存实际发送的输出上限，不能据此断定上下文溢出；AF 已保存检查点并按保守策略继续。".to_string()
            } else {
                match classification {
                "request_budget_squeezed" => format!(
                    "请求前输出预算被压缩到 {sent} token（配置 {configured}），上下文挤占了输出空间；AF 会先压缩上下文再继续，已有成果保留。"
                ),
                "output_budget_exhausted" => format!(
                    "模型输出达到配置预算 {configured} token（推理与工具参数共用额度）；AF 会按检查点缩小单步范围后继续。"
                ),
                _ => format!(
                    "上游提前截断：实际输出 {} token，低于配置预算 {configured}；AF 已记录真实请求预算和原始停止原因，不会误判为上下文溢出。",
                    payload["outputTokens"].as_i64().unwrap_or(0)
                ),
            }
            };
            execution["error"] = json!(detail);
            (
                "MAIN_INTERRUPTED",
                "af",
                truncation["occurred_at"]
                    .as_str()
                    .unwrap_or(&updated_at)
                    .to_string(),
            )
        } else if unavailable && task_active {
            ("MAIN_UNAVAILABLE", "af", updated_at.clone())
        } else if pending_work {
            ("MAIN_PENDING", "main", updated_at.clone())
        } else {
            ("MAIN_IDLE", "user", updated_at.clone())
        };
        execution["stage"] = json!(stage);
        execution["owner"] = json!(owner);
        execution["stageSince"] = json!(since);
    }

    // Chat view omits historical thinking bodies (often 3–6 MB across hundreds
    // of folded reasoning steps) and returns only `hasThinking: true` so the
    // UI keeps exact panel grouping/counts and fetches thinking text on demand
    // when the user opens a ThinkingPanel. Streaming messages keep live thinking.
    let messages = if !include_messages {
        Vec::new()
    } else if chat {
        get_all_json(
            &conn,
            "SELECT rowid AS ordinal, id, stream_state, stream_revision, sender, role, content,
                    CASE WHEN stream_state='streaming' THEN thinking ELSE NULL END AS thinking,
                    CASE WHEN length(trim(coalesce(thinking,''))) > 0 THEN 1 ELSE 0 END AS has_thinking,
                    created_at, execution_id
               FROM messages WHERE task_id=? ORDER BY created_at, rowid",
            rusqlite::params![task_id],
        )?
    } else {
        get_all_json(
            &conn,
            "SELECT rowid AS ordinal, id, stream_state, stream_revision, sender, role, content, thinking,
                    CASE WHEN length(trim(coalesce(thinking,''))) > 0 THEN 1 ELSE 0 END AS has_thinking,
                    created_at, execution_id
               FROM messages WHERE task_id=? ORDER BY created_at, rowid",
            rusqlite::params![task_id],
        )?
    }
    .into_iter()
    .map(|m| {
        let has_thinking = m["has_thinking"].as_i64().unwrap_or(0) != 0;
        let mut message = json!({
            "id": m["id"],
            "ordinal": m["ordinal"],
            "streamState": m["stream_state"],
            "revision": m["stream_revision"],
            "sender": m["sender"],
            "role": m["role"],
            "content": m["content"],
            "thinking": m["thinking"],
            "hasThinking": has_thinking,
            "createdAt": m["created_at"],
            "executionId": m["execution_id"],
        });
        crate::answer_presentation::project_message(&conn, task_id, &mut message);
        message
    })
    .collect::<Vec<_>>();

    let role_by_execution: std::collections::HashMap<String, String> = execution_rows
        .iter()
        .filter_map(|e| {
            Some((
                e["id"].as_str()?.to_string(),
                e["role"].as_str()?.to_string(),
            ))
        })
        .collect();

    let requests = get_all_json(
        &conn,
        "SELECT * FROM human_requests WHERE task_id=? ORDER BY created_at, rowid",
        rusqlite::params![task_id],
    )?
    .into_iter()
    .map(|r| {
        let meta: Value = r
            .get("meta")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        json!({
            "id": r["id"],
            "taskId": r["task_id"],
            "executionId": r["execution_id"],
            "role": role_by_execution.get(r["execution_id"].as_str().unwrap_or("")),
            "generation": r["generation"],
            "kind": r["kind"],
            "status": r["status"],
            "title": r["title"],
            "body": r["body"],
            "options": parse_json(r.get("options").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "actionId": r["action_id"],
            "actionHash": r["action_hash"],
            "isCheckpoint": meta.get("checkpointId").is_some(),
            "checkpointId": meta.get("checkpointId"),
            "validationDecision": if meta["validationDecision"] == true { meta.clone() } else { Value::Null },
            "expiresAt": r["expires_at"],
            "createdAt": r["created_at"],
            "answeredAt": r["answered_at"],
            "answeredBy": r["answered_by"],
            "answer": r.get("answer").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()),
        })
    })
    .collect::<Vec<_>>();

    // Chat/summary views only display report review cards and whether uploaded
    // materials exist; web_source artifacts (often 80–200+ rows) are served by
    // the dedicated MaterialsWorkspace endpoint instead of every chat switch.
    let artifact_rows = if chat {
        get_all_json(
            &conn,
            "SELECT * FROM artifacts WHERE task_id=? AND kind <> 'web_source' ORDER BY created_at, rowid",
            rusqlite::params![task_id],
        )?
    } else {
        get_all_json(
            &conn,
            "SELECT * FROM artifacts WHERE task_id=? ORDER BY created_at, rowid",
            rusqlite::params![task_id],
        )?
    };
    let mut versions_by_artifact: std::collections::HashMap<String, Vec<Value>> =
        std::collections::HashMap::new();
    let version_rows = if chat {
        get_all_json(
            &conn,
            "SELECT * FROM artifact_versions WHERE task_id=? AND kind <> 'web_source' ORDER BY artifact_id, version",
            rusqlite::params![task_id],
        )?
    } else {
        get_all_json(
            &conn,
            "SELECT * FROM artifact_versions WHERE task_id=? ORDER BY artifact_id, version",
            rusqlite::params![task_id],
        )?
    };
    for v in version_rows {
        let aid = v["artifact_id"].as_str().unwrap_or("").to_string();
        versions_by_artifact.entry(aid).or_default().push(v);
    }
    let mut artifacts = Vec::new();
    for a in artifact_rows {
        let aid = a["id"].as_str().unwrap_or("");
        let versions: Vec<Value> = versions_by_artifact
            .remove(aid)
            .unwrap_or_default()
            .into_iter()
            .map(|v| {
            let created_by = v["created_by_execution_id"].as_str();
            let meta = parse_json(v.get("meta").and_then(Value::as_str).unwrap_or("{}"), json!({}));
            json!({
                "authority": crate::source::authority_with(&authority_policy, v["kind"].as_str().unwrap_or(""), &meta, v["name"].as_str().unwrap_or("")),
                "id": v["id"],
                "artifactId": v["artifact_id"],
                "version": v["version"],
                "kind": v["kind"],
                "name": v["name"],
                "digest": v["blob_digest"],
                "mime": v["mime"],
                "size": v["size"],
                "createdAt": v["created_at"],
                "createdByExecutionId": v["created_by_execution_id"],
                "createdByRole": created_by.and_then(|id| role_by_execution.get(id)),
                "meta": meta,
            })
        }).collect();
        let artifact_name = sanitize_artifact_name(a["name"].as_str().unwrap_or(""), &versions);
        let versions: Vec<Value> = versions
            .into_iter()
            .map(|mut v| {
                let clean = sanitize_artifact_name(v["name"].as_str().unwrap_or(""), &[v.clone()]);
                v["name"] = json!(clean);
                v
            })
            .collect();
        let latest = versions.last().cloned().unwrap_or_else(|| json!({}));
        let artifact_authority = crate::source::authority_with(
            &authority_policy,
            a["kind"].as_str().unwrap_or(""),
            &latest["meta"].clone(),
            latest["name"].as_str().unwrap_or(""),
        );
        artifacts.push(json!({
            "id": a["id"],
            "kind": a["kind"],
            "authority": artifact_authority,
            "sourceUrl": latest["meta"]["url"].clone(),
            "name": artifact_name,
            "currentVersion": a["current_version"],
            "versions": versions,
        }));
    }

    let mut snapshot = json!({
        "reportReview": report_review_state(&conn, task_id)?,
        "task": {
            "id": task["id"],
            "title": task["title"],
            "goal": task["goal"],
            "ownerId": task["owner_id"],
            "scenarioRevisionId": task["scenario_revision_id"],
            "status": task["status"],
            "scenarioId": task["scenario_id"],
            "requirementVersion": task["requirement_version"],
            "contextVersion": task["context_version"],
            "planVersion": task["plan_version"],
            "stopEpoch": task["stop_epoch"],
            // Persisted compatibility boundary: legacy tasks keep the old
            // acceptance path; contract tasks require itemized standards.
            "contractFlow": task["contract_flow"],
            "deliveryFlow": task["delivery_flow"],
            "deliveryFlowSource": task["delivery_flow_source"],
            "createdAt": task["created_at"],
            "updatedAt": task["updated_at"],
        },
        "scenario": {
            "id": scenario_row.get("scenario_id").cloned().unwrap_or(json!("")),
            "version": scenario_row.get("version").cloned().unwrap_or(json!("")),
            "digest": scenario_row.get("digest").cloned().unwrap_or(json!("")),
            "roles": roles,
            "definition": scenario_definition,
        },
        "plan": plan,
        "executions": executions,
        "messages": messages,
        "requests": requests,
        "artifacts": artifacts,
        "cursor": task["event_seq"],
        "access": { "subjectId": subject_id, "permissions": permissions },
    });
    if chat {
        snapshot["view"] = json!("chat");
        return Ok(snapshot);
    }

    let finding_rows = get_all_json(
        &conn,
        if graph {
            "SELECT id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,evaluation_id,created_at FROM findings WHERE task_id=? ORDER BY created_at,rowid"
        } else { "SELECT * FROM findings WHERE task_id=? ORDER BY created_at, rowid" },
        rusqlite::params![task_id],
    )?;
    let mut findings = Vec::new();
    for f in finding_rows {
        let ids: Vec<String> = serde_json::from_str(
            f.get("evidence_refs")
                .and_then(Value::as_str)
                .unwrap_or("[]"),
        )
        .unwrap_or_default();
        let mut evidence = Vec::new();
        for id in &ids {
            if let Some(ev) = get_json(
                &conn,
                "SELECT * FROM evidence WHERE id=?",
                rusqlite::params![id],
            )? {
                let material = get_json(
                    &conn,
                    "SELECT name, meta FROM artifact_versions WHERE id=?",
                    rusqlite::params![ev["material_version_id"].as_str().unwrap_or("")],
                )?;
                let meta = material
                    .as_ref()
                    .and_then(|m| m["meta"].as_str())
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or_else(|| json!({}));
                evidence.push(json!({
                    "id": ev["id"],
                    "materialVersionId": ev["material_version_id"],
                    "materialName": material.as_ref().and_then(|m| m["name"].as_str()).unwrap_or("(unknown)"),
                    "locator": parse_json(ev.get("locator").and_then(Value::as_str).unwrap_or("{}"), json!({})),
                    "quote": ev["quote"],
                    "digest": ev["digest"],
                    "authority": ev.get("authority").and_then(Value::as_str).unwrap_or("C"),
                    "sourceUrl": meta.get("url").and_then(Value::as_str).unwrap_or(""),
                }));
            }
        }
        findings.push(json!({
            "id": f["id"],
            "taskId": f["task_id"],
            "executionId": f["execution_id"],
            "resultId": f["result_id"],
            "key": f["key"],
            "title": f["title"],
            "statement": f["statement"],
            "state": f["state"],
            "evidenceRefs": ids,
            "verdicts": parse_json(f.get("verdicts").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "claims": parse_json(f.get("claims").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "citations": parse_json(f.get("citations").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "evaluationId": f["evaluation_id"],
            "createdAt": f["created_at"],
            "role": role_by_execution.get(f["execution_id"].as_str().unwrap_or("")),
            "evidence": evidence,
        }));
    }

    let domain = if graph { Value::Null } else {
        let frozen_rules: Vec<crate::domain::RuleDef> = frozen
            .get("rules")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut verdict_counts: std::collections::BTreeMap<String, (usize, usize, usize, usize)> =
            std::collections::BTreeMap::new();
        for finding in &findings {
            if let Some(list) = finding["verdicts"].as_array() {
                for verdict in list {
                    let id = verdict["ruleId"].as_str().unwrap_or("").to_string();
                    if id.is_empty() {
                        continue;
                    }
                    let entry = verdict_counts.entry(id).or_default();
                    match verdict["verdict"].as_str().unwrap_or("") {
                        "pass" => entry.0 += 1,
                        "fail" => entry.1 += 1,
                        "not_evaluable" => entry.2 += 1,
                        "not_applicable" => entry.3 += 1,
                        _ => {}
                    }
                }
            }
        }
        let domain_rules: Vec<Value> = frozen_rules
            .iter()
            .map(|rule| {
                let (pass, fail, unknown, not_applicable) = verdict_counts.get(&rule.id).copied().unwrap_or((0, 0, 0, 0));
                json!({
                    "id": rule.id,
                    "category": if rule.category.is_empty() { "calculation" } else { rule.category.as_str() },
                    "severity": rule.severity,
                    "effectiveSeverity": rule.effective_severity(),
                    "check": rule.check,
                    "metric": rule.metric,
                    "affects": rule.affects,
                    "authority": rule.authority,
                    "status": rule.status,
                    "required": rule.required,
                    "businessMeaning": rule.business_meaning,
                    "sourceRef": rule.source_ref,
                    "packageId": rule.package_id,
                    "pass": pass,
                    "fail": fail,
                    "notEvaluable": unknown,
                    "notApplicable": not_applicable,
                })
            })
            .collect();
        let untouched: Vec<String> = domain_rules
            .iter()
            .filter(|r| {
                r["pass"].as_u64().unwrap_or(0) == 0
                    && r["fail"].as_u64().unwrap_or(0) == 0
                    && r["notEvaluable"].as_u64().unwrap_or(0) == 0
            })
            .filter_map(|r| r["id"].as_str().map(|s| s.to_string()))
            .collect();
        let mut skill_ids = std::collections::BTreeSet::new();
        if let Some(roles) = frozen["roles"].as_object() {
            for (_, role) in roles {
                if let Some(list) = role["skills"].as_array() {
                    for skill in list {
                        if let Some(id) = skill["extensionId"].as_str() {
                            if !skill["content"].as_str().unwrap_or("").trim().is_empty() {
                                skill_ids.insert(id.to_string());
                            }
                        }
                    }
                }
            }
        }
        let mut role_bindings = serde_json::Map::new();
        if let Some(roles) = frozen["roles"].as_object() {
            for (role_id, role) in roles {
                let knowledge: Vec<String> = frozen["knowledge"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter(|entry| match entry["roles"].as_array() {
                                Some(roles) => {
                                    roles.is_empty()
                                        || roles.iter().any(|r| {
                                            r.as_str() == Some("all")
                                                || r.as_str() == Some(role_id.as_str())
                                        })
                                }
                                None => true,
                            })
                            .filter_map(|entry| entry["id"].as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let skills: Vec<String> = role["skills"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(|skill| skill["extensionId"].as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                role_bindings.insert(
                    role_id.clone(),
                    json!({ "knowledge": knowledge, "skills": skills, "name": role["name"], "description": role["description"], "prompt": role["prompt"], "promptDigest": role["promptDigest"], "tools": role["tools"], "skillDetails": role["skills"] }),
                );
            }
        }
        let reads = get_all_json(&conn,
            "SELECT * FROM tool_calls WHERE task_id=? AND tool_name IN ('af.knowledge_read','af.skill_read') ORDER BY created_at, rowid",
            rusqlite::params![task_id])?.into_iter().map(|row| json!({
                "id": row["id"], "executionId": row["execution_id"], "toolId": row["tool_name"],
                "state": row["state"], "args": parse_json(row["args"].as_str().unwrap_or("{}"), json!({})), "at": row["created_at"],
            })).collect::<Vec<_>>();
        json!({
            "reads": reads,
            "roleBindings": Value::Object(role_bindings),
            "knowledge": frozen["knowledge"],
            "delivery": frozen["delivery"],
            "revisionId": frozen["revisionId"],
            "digest": frozen["digest"],
            "packages": frozen["domainPackages"].clone(),
            "knowledgeCount": frozen["knowledge"].as_array().map(|v| v.len()).unwrap_or(0),
            "skillCount": skill_ids.len(),
            "rules": domain_rules,
            "authority": frozen["authority"].clone(),
            "untouched": untouched,
        })
    };

    // Keep the result shown for each node and its latest rework instructions.
    // History stays in the detail/audit views; each retained result still goes
    // through the exact same integrity and dependency checks as a full view.
    let graph_ids = if graph { graph_result_ids(&conn, task_id, plan.as_ref(), &execution_rows)? } else { Vec::new() };
    let result_rows = if graph { get_all_json(
        &conn,
        "SELECT * FROM execution_results WHERE task_id=? AND id IN (SELECT value FROM json_each(?)) ORDER BY created_at,rowid",
        rusqlite::params![task_id, serde_json::to_string(&graph_ids)?],
    )? } else { get_all_json(
        &conn,
        "SELECT * FROM execution_results WHERE task_id=? ORDER BY created_at, rowid",
        rusqlite::params![task_id],
    )? };
    let applicability = crate::real::result_applicabilities(&conn, task_id,
        &result_rows.iter().filter_map(|r| r["id"].as_str()).collect::<Vec<_>>());
    let results = result_rows.into_iter()
    .map(|r| {
        let review = get_json(
            &conn,
            "SELECT * FROM result_reviews WHERE result_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
            rusqlite::params![r["id"].as_str().unwrap_or("")],
        )
        .unwrap_or(None)
        .map(|v| json!({
            "id": v["id"],
            "reviewerExecutionId": v["reviewer_execution_id"],
            "decision": v["decision"],
            "standardDigest": v["standard_digest"],
            "standardReviews": parse_json(v.get("standard_reviews").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "reworkItems": parse_json(v.get("rework_items").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "feedback": v["feedback"],
            "createdAt": v["created_at"],
            "resultVersion": v["result_version"],
            "contractId": v["contract_id"],
            "moduleId": v["module_id"],
            "candidateDigest": v["candidate_digest"],
            "candidateSchema": v["candidate_schema"],
            "reviewScope": v["review_scope"],
            "bindingSource": v["binding_source"],
            "revisionReason": v["revision_reason"],
            "previousReviewId": v["previous_review_id"],
        }));
        let (current_applicable, not_applicable_reason) =
            applicability.get(r["id"].as_str().unwrap_or("")).cloned()
                .unwrap_or((false, Some("无法判定当前适用性".into())));
        let module_id: Option<String> = r["plan_node_id"]
            .as_str()
            .and_then(|node| {
                conn.query_row(
                    "SELECT module_id FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    rusqlite::params![task_id, node, task_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten()
            });
        let historical_review_missing = review.is_none()
            && matches!(
                r["review_state"].as_str(),
                Some("ACCEPTED") | Some("VERIFIED")
            );
        json!({
            "id": r["id"],
            "executionId": r["execution_id"],
            "version": r["version"],
            "requirementVersion": r["requirement_version"],
            "summary": r["summary"],
            "findings": parse_json(r.get("findings").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "artifactRefs": parse_json(r.get("artifact_refs").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "evidenceRefs": parse_json(r.get("evidence_refs").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "unresolved": parse_json(r.get("unresolved").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "reviewState": r["review_state"],
            "standardDigest": r["standard_digest"],
            "contractId": r["task_contract_id"],
            "findingRefs": parse_json(r.get("finding_refs").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "standardResponses": parse_json(r.get("standard_responses").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "dependencyRefs": parse_json(r.get("dependency_refs").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "deliveryMode": r["delivery_mode"],
            "planNodeId": r["plan_node_id"],
            "review": review,
            "createdAt": r["created_at"],
            "moduleId": module_id,
            "historicalReviewMissing": historical_review_missing,
            "candidateDigest": r["candidate_digest"],
            "candidateSchema": r["candidate_schema"],
            "bindingSource": r["binding_source"],
            "revisionOf": r["revision_of"],
            "revisionReason": r["revision_reason"],
            "previousReviewId": r["previous_review_id"],
            "currentApplicable": current_applicable,
            "notApplicableReason": not_applicable_reason,
            "role": role_by_execution.get(r["execution_id"].as_str().unwrap_or("")),
        })
    })
    .collect::<Vec<_>>();

    let audit_rows = if include_audit { get_all_json(
        &conn,
        "SELECT * FROM audit_events WHERE task_id=? ORDER BY seq",
        rusqlite::params![task_id],
    )? } else { Vec::new() };
    let audit = audit_rows
    .into_iter()
    .map(|e| {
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
            "payload": parse_json(e.get("payload").and_then(Value::as_str).unwrap_or("{}"), json!({})),
            "payloadRef": e["payload_ref"],
        })
    })
    .collect::<Vec<_>>();

    let model_calls: i64 = conn.query_row(
        "SELECT COUNT(*) FROM usage_ledger WHERE task_id=?",
        rusqlite::params![task_id],
        |row| row.get(0),
    )?;
    let (input_tokens, output_tokens, cost): (i64, i64, f64) = conn.query_row(
        "SELECT COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(SUM(cost),0) FROM usage_ledger WHERE task_id=?",
        rusqlite::params![task_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let tool_calls: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tool_calls WHERE task_id=?",
        rusqlite::params![task_id],
        |row| row.get(0),
    )?;

    let deliverables: Vec<Value> = get_all_json(
        &conn,
        "SELECT * FROM deliverables WHERE task_id=? ORDER BY created_at, rowid",
        rusqlite::params![task_id],
    )?
    .into_iter()
    .map(|row| {
        let content = parse_json(row.get("content").and_then(Value::as_str).unwrap_or("{}"), json!({}));
        let snapshot = parse_json(row.get("snapshot").and_then(Value::as_str).unwrap_or("{}"), json!({}));
        let limited = snapshot["limited"].as_bool().unwrap_or(false)
            || content["limited"].as_bool().unwrap_or(false);
        json!({
            "id": row["id"],
            "form": row["form"],
            "status": row["status"],
            "title": row["title"],
            "content": content,
            "resultRefs": parse_json(row.get("result_refs").and_then(Value::as_str).unwrap_or("[]"), json!([])),
            "snapshot": snapshot,
            "limited": limited,
            "digest": row["digest"],
            "revisionOf": row["revision_of"],
            "supersededBy": row["superseded_by"],
            "reviewReason": row["review_reason"],
            "artifactVersionId": row["artifact_version_id"],
            "createdByExecutionId": row["created_by_execution_id"],
            "createdAt": row["created_at"],
            "deliveredAt": row["delivered_at"],
        })
    })
    .collect::<Vec<_>>();
    let relevant_delivery_ids: std::collections::BTreeSet<String> = crate::real::goal_completion::relevant_deliveries(&conn, task_id)?
        .iter().filter_map(|r| r["id"].as_str().map(str::to_owned)).collect();
    let current_deliverables: Vec<&Value> = deliverables.iter().filter(|r| r["id"].as_str().is_some_and(|id| relevant_delivery_ids.contains(id))).collect();
    let latest_delivery = current_deliverables
        .iter()
        .rev()
        .find(|row| row["status"].as_str() == Some("NEEDS_REVIEW"))
        .or_else(|| {
            current_deliverables
                .iter()
                .rev()
                .find(|row| row["status"].as_str() == Some("READY"))
        })
        .or_else(|| {
            current_deliverables
                .iter()
                .rev()
                .find(|row| row["status"].as_str() != Some("SUPERSEDED"))
        });
    let mut completion = match latest_delivery {
        None => json!({"state": "IN_PROGRESS", "deliverableId": Value::Null}),
        Some(row) => json!({
            "state": match row["status"].as_str().unwrap_or("") {
                "DELIVERED" => "DELIVERED",
                "READY" => "AWAITING_USER_REVIEW",
                "NEEDS_REVIEW" => "NEEDS_REVIEW",
                _ => "IN_PROGRESS",
            },
            "deliverableId": row["id"],
            "form": row["form"],
            "title": row["title"],
            "artifactVersionId": row["artifactVersionId"],
            "taskStatus": task["status"],
        }),
    };
    let mut blockers: Vec<Value> = Vec::new();
    // An answer round has no document obligation, so retained build modules
    // are not "missing work"; listing them made completed Q&A look unfinished.
    let round_intent = crate::intent::round_intent(&conn, task_id)
        .unwrap_or(crate::intent::RoundIntent::Unclear);
    for node in crate::real::pending_required_nodes(&conn, task_id)? {
        blockers.push(json!({"code":"MODULE_INCOMPLETE","nodeId":node["node_id"],"title":node["title"],"detail":node["status"]}));
    }
    if round_intent != crate::intent::RoundIntent::Answer
        && plan_row.is_some()
        && !crate::real::scoped_work::focused_plan(&conn, task_id)?
    {
        if let Some(modules) = frozen
            .get("buildReport")
            .and_then(|report| report.get("retainedModules"))
            .and_then(Value::as_array)
        {
            let cancelled = crate::real::cancelled_module_ids(&conn, task_id)?;
            let planned: std::collections::BTreeSet<String> = get_all_json(
                &conn,
                "SELECT module_id FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND module_id IS NOT NULL",
                rusqlite::params![task_id, task_id],
            )?
            .into_iter()
            .filter_map(|row| row["module_id"].as_str().map(str::to_string))
            .collect();
            for module in modules {
                let module_id = module["id"].as_str().unwrap_or("");
                if cancelled.contains(module_id) {
                    continue;
                }
                if !planned.contains(module_id) {
                    blockers.push(json!({
                        "code":"MODULE_NOT_PLANNED",
                        "moduleId":module_id,
                        "sectionKey":module["sectionKey"],
                        "detail":"构建必需模块尚未规划节点"
                    }));
                }
            }
        }
    }
    let pending_results: i64 = conn.query_row(
        "SELECT COUNT(*) FROM execution_results r JOIN tasks t ON t.id=r.task_id WHERE r.task_id=? AND r.review_state='PENDING' AND (r.plan_node_id IS NULL OR EXISTS(SELECT 1 FROM plan_nodes n WHERE n.task_id=t.id AND n.plan_version=t.plan_version AND n.node_id=r.plan_node_id AND n.execution_id=r.execution_id AND n.status NOT IN ('CANCELLED','STALE')))",
        rusqlite::params![task_id],
        |row| row.get(0),
    )?;
    if pending_results > 0 {
        blockers.push(json!({"code":"RESULT_PENDING_REVIEW","count":pending_results,"detail":"仍有待验收结果"}));
    }
    for limited in get_all_json(
        &conn,
        "SELECT id,plan_node_id,json_extract(frozen,'$.limitedReason') AS reason
           FROM execution_results
          WHERE task_id=? AND review_state IN ('ACCEPTED','VERIFIED')
            AND COALESCE(json_extract(frozen,'$.limitedReason'),'')<>''",
        rusqlite::params![task_id],
    )? {
        blockers.push(json!({
            "code":"LIMITED_RESULT",
            "resultId":limited["id"],
            "nodeId":limited["plan_node_id"],
            "detail":limited["reason"],
        }));
    }
    for request in get_all_json(
        &conn,
        "SELECT id,kind,title FROM human_requests WHERE task_id=? AND status='PENDING' ORDER BY created_at",
        rusqlite::params![task_id],
    )? {
        blockers.push(json!({"code":"USER_DECISION_PENDING","requestId":request["id"],"kind":request["kind"],"title":request["title"]}));
    }
    if let Some(stage) = get_json(
        &conn,
        "SELECT status,exit_reason,updated_at FROM task_assembly_stages WHERE task_id=? ORDER BY updated_at DESC, rowid DESC LIMIT 1",
        rusqlite::params![task_id],
    )? {
        if stage["status"].as_str() == Some("invalidated") {
            blockers.push(json!({"code":"ASSEMBLY_INVALIDATED","detail":stage["exit_reason"]}));
        }
    }
    if let Some(row) = &latest_delivery {
        if row["status"].as_str() == Some("NEEDS_REVIEW") {
            blockers.push(json!({"code":"DELIVERY_NEEDS_REVIEW","deliverableId":row["id"],"detail":row["reviewReason"]}));
        }
        if row["limited"].as_bool().unwrap_or(false) {
            blockers.push(json!({
                "code":"LIMITED_DELIVERY",
                "deliverableId":row["id"],
                "detail":row["reviewReason"],
            }));
        }
    }
    if matches!(task["status"].as_str(), Some("STOPPED" | "STOPPING")) {
        completion["state"] = task["status"].clone();
    }
    completion["blockers"] = json!(blockers);
    completion["deliveryFlow"] = json!(task["delivery_flow"]);
    completion["deliveryFlowSource"] = json!(task["delivery_flow_source"]);
    let assembly = get_json(
        &conn,
        "SELECT id,status,exit_reason,requirement_version,plan_version,adopted_refs,created_at,updated_at FROM task_assembly_stages WHERE task_id=? ORDER BY updated_at DESC, rowid DESC LIMIT 1",
        rusqlite::params![task_id],
    )?;
    drop(conn);

    let detail = json!({
        "deliverables": deliverables,
        "completion": completion,
        "assembly": assembly,
        "findings": findings,
        "results": results,
        "usage": {
            "modelCalls": model_calls,
            "inputTokens": input_tokens,
            "outputTokens": output_tokens,
            "cost": cost,
            "toolCalls": tool_calls,
            "limits": {
                "maxModelCalls": Value::Null,
                "maxModelTokens": Value::Null,
                "maxToolCallsPerExecution": Value::Null,
                "maxParallelChildren": 10,
            }
        },
        "domain": domain,
        "audit": audit,
    });
    if let Value::Object(fields) = detail {
        snapshot.as_object_mut().unwrap().extend(fields);
    }
    if graph {
        snapshot["view"] = json!("run");
    } else if !include_audit {
        snapshot["view"] = json!("detail");
    }
    Ok(snapshot)
}

fn graph_result_ids(
    conn: &rusqlite::Connection,
    task_id: &str,
    plan: Option<&Value>,
    executions: &[Value],
) -> Result<Vec<String>> {
    let rows = get_all_json(conn,
        "SELECT r.id,r.plan_node_id,r.execution_id,
          (SELECT decision FROM result_reviews WHERE result_id=r.id ORDER BY created_at DESC,rowid DESC LIMIT 1) AS decision
         FROM execution_results r WHERE task_id=? ORDER BY created_at,rowid",
        rusqlite::params![task_id])?;
    Ok(select_graph_results(&rows, plan, executions))
}

fn select_graph_results(rows: &[Value], plan: Option<&Value>, executions: &[Value]) -> Vec<String> {
    let mut selected = std::collections::BTreeSet::new();
    if let Some(nodes) = plan.and_then(|p| p["nodes"].as_array()) {
        for node in nodes {
            let bound = node["executionId"].as_str();
            let execution = executions.iter().find(|e| bound.is_some() && e["id"].as_str() == bound)
                .or_else(|| executions.iter().rev().find(|e| e["plan_node_id"] == node["nodeId"]))
                .or_else(|| {
                    (node["assignee"] == "main" && matches!(node["status"].as_str(), Some("PENDING" | "READY" | "RUNNING" | "WAITING" | "FAILED")))
                        .then(|| executions.iter().rev().find(|e| e["role"] == "main")).flatten()
                });
            let history: Vec<_> = rows.iter().filter(|r| r["plan_node_id"] == node["nodeId"]
                || (r["plan_node_id"].is_null() && bound.is_some() && r["execution_id"].as_str() == bound)).collect();
            let current = history.iter().rev().find(|r| execution.is_some_and(|e| e["id"] == r["execution_id"]));
            let rework = history.iter().rev().find(|r| r["decision"] == "rework");
            // Keep latest as well as current-execution result: dependency checks
            // and in-flight rework use these different identities.
            for row in [history.last(), current, rework].into_iter().flatten() {
                if let Some(id) = row["id"].as_str() { selected.insert(id.to_string()); }
            }
        }
    }
    selected.into_iter().collect()
}

fn is_current_main(id: &Value, latest_main: &Option<String>) -> bool {
    id.as_str() == latest_main.as_deref()
}

fn parse_json(text: &str, fallback: Value) -> Value {
    serde_json::from_str(text).unwrap_or(fallback)
}

#[cfg(test)]
mod graph_view_tests {
    use super::*;

    #[test]
    fn graph_keeps_current_fallback_and_rework_without_cross_node_results() {
        let rows = json!([
            {"id":"obsolete","plan_node_id":"a","execution_id":"a1","decision":"accept"},
            {"id":"rework","plan_node_id":"a","execution_id":"a1","decision":"rework"},
            {"id":"current","plan_node_id":"a","execution_id":"a2","decision":"accept"},
            {"id":"historical","plan_node_id":"b","execution_id":"b1","decision":"accept"},
            {"id":"legacy","plan_node_id":null,"execution_id":"legacy-exec"},
            {"id":"unrelated","plan_node_id":"removed","execution_id":"removed-exec"}
        ]);
        let plan = json!({"nodes":[
            {"nodeId":"a","executionId":"a2"},
            {"nodeId":"b","executionId":"b2"},
            {"nodeId":"legacy-node","executionId":"legacy-exec"}
        ]});
        let executions = json!([
            {"id":"a2","plan_node_id":"a"},
            {"id":"b2","plan_node_id":"b"},
            {"id":"legacy-exec","plan_node_id":null}
        ]);
        let selected = select_graph_results(rows.as_array().unwrap(), Some(&plan), executions.as_array().unwrap());
        assert_eq!(selected, vec!["current", "historical", "legacy", "rework"]);
        assert!(select_graph_results(rows.as_array().unwrap(), None, &[]).is_empty());
    }

    #[test]
    fn chat_view_omits_completed_thinking_and_web_sources_while_keeping_streaming_thinking() {
        let dir = std::env::temp_dir().join(format!("af-chat-view-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("af.sqlite")).unwrap();
        let now = "2026-11-30T00:00:00Z";
        db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,sim_state,created_at,updated_at)
                 VALUES ('t1','demo','goal','u1','ACTIVE','sc','snap',1,0,0,5,0,'{}',?,?)",
                rusqlite::params![now, now],
            )?;
            tx.tx.execute(
                "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,thinking,stream_state,stream_revision,created_at)
                 VALUES ('m_done','t1','s1','e1','assistant','main','done reply','long historical reasoning','complete',1,?)",
                rusqlite::params![now],
            )?;
            tx.tx.execute(
                "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,thinking,stream_state,stream_revision,created_at)
                 VALUES ('m_live','t1','s1','e1','assistant','main','','live reasoning','streaming',2,?)",
                rusqlite::params![now],
            )?;
            tx.tx.execute(
                "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at)
                 VALUES ('a_web','t1','web_source','page.html',1,?),('a_rep','t1','report','report.md',1,?)",
                rusqlite::params![now, now],
            )?;
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,meta,created_at)
                 VALUES ('av_web','a_web','t1',1,'web_source','page.html','d1','text/plain',10,'{}',?),
                        ('av_rep','a_rep','t1',1,'report','report.md','d2','text/markdown',20,'{}',?)",
                rusqlite::params![now, now],
            )?;
            Ok(())
        })
        .unwrap();

        let chat = build_task_view_for_scope(&db, "t1", "u1", vec!["view".into()], TaskViewScope::Chat).unwrap();
        let msgs = chat["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["id"], "m_done");
        assert!(msgs[0]["thinking"].is_null());
        assert_eq!(msgs[0]["hasThinking"], true);
        assert_eq!(msgs[1]["id"], "m_live");
        assert_eq!(msgs[1]["thinking"], "live reasoning");
        assert_eq!(msgs[1]["hasThinking"], true);
        let arts = chat["artifacts"].as_array().unwrap();
        assert_eq!(arts.len(), 1);
        assert_eq!(arts[0]["kind"], "report");

        let detail = build_task_view_for_scope(&db, "t1", "u1", vec!["view".into()], TaskViewScope::Detail).unwrap();
        assert_eq!(detail["messages"][0]["thinking"], "long historical reasoning");
        assert_eq!(detail["artifacts"].as_array().unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
