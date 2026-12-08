// Split from `real/execution.rs` by responsibility (F-16).
use super::*;

pub(crate) fn digest_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub(crate) fn now_seconds_since(at: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| {
            chrono::Utc::now()
                .signed_duration_since(at.with_timezone(&chrono::Utc))
                .num_seconds()
        })
        .unwrap_or(999)
}

/// Last audit sequence for one execution that represents new work product.
pub(crate) fn progress_seq(db: &Db, task_id: &str, execution_id: &str) -> i64 {
    let sql = format!(
        "SELECT COALESCE(MAX(seq),0) FROM audit_events
          WHERE task_id=? AND execution_id=? AND type IN ({PROGRESS_EVENT_TYPES})"
    );
    db.read(|c| c.query_row(&sql, params![task_id, execution_id], |row| row.get(0)))
        .unwrap_or(0)
}

/// Consecutive recovery attempts (and the last one's timestamp) since a lower
/// bound that is raised by every real progress event.
pub(crate) fn recovery_attempts(
    db: &Db,
    task_id: &str,
    execution_id: &str,
    after: i64,
) -> (i64, Option<String>) {
    let sql = format!(
        "SELECT COUNT(*), MAX(occurred_at) FROM audit_events
          WHERE task_id=? AND seq>? AND type IN ({RECOVERY_EVENT_TYPES})
            AND (execution_id=? OR type='main.auto_recovered')"
    );
    db.read(|c| {
        c.query_row(&sql, params![task_id, after, execution_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
    })
    .unwrap_or((0, None))
}

pub(crate) fn latest_event(db: &Db, task_id: &str, execution_id: &str, types: &str) -> Option<Value> {
    let sql = format!(
        "SELECT seq, occurred_at, payload, type FROM audit_events
          WHERE task_id=? AND execution_id=? AND type IN ({types})
          ORDER BY seq DESC LIMIT 1"
    );
    get_json(&db.read_conn(), &sql, params![task_id, execution_id])
        .ok()
        .flatten()
}

/// The latest truncation that has not been superseded by a completed assistant
/// message. A later visible answer means the execution moved past it.
pub(crate) fn latest_truncation(db: &Db, task_id: &str, execution_id: &str, after: i64) -> Option<Value> {
    let sql = "SELECT seq, occurred_at, payload FROM audit_events
                WHERE task_id=? AND execution_id=? AND type='execution.truncated' AND seq>?
                  AND seq>(SELECT COALESCE(MAX(seq),0) FROM audit_events
                            WHERE task_id=? AND execution_id=? AND type='message.assistant')
                ORDER BY seq DESC LIMIT 1";
    get_json(
        &db.read_conn(),
        sql,
        params![task_id, execution_id, after, task_id, execution_id],
    )
    .ok()
    .flatten()
}

/// A compaction that started but has not completed is owned by the runtime.
/// AF must not send prompts or start another recovery for the same event.
pub(crate) fn compaction_in_flight(db: &Db, task_id: &str, execution_id: &str) -> bool {
    let started = latest_event(db, task_id, execution_id, "'compaction.started'");
    let finished = latest_event(
        db,
        task_id,
        execution_id,
        "'compaction.completed','compaction.failed'",
    );
    let Some(started) = started else {
        return false;
    };
    let started_seq = started["seq"].as_i64().unwrap_or(0);
    let finished_seq = finished
        .as_ref()
        .and_then(|value| value["seq"].as_i64())
        .unwrap_or(0);
    if started_seq <= finished_seq {
        return false;
    }
    now_seconds_since(started["occurred_at"].as_str().unwrap_or("")) < 300
}

/// Whether the extension has already recorded a terminal event for the most
/// recent compaction. Runtime `compaction_end` often follows this HTTP event;
/// checking only "in flight" at that point creates duplicate audit entries.
pub(crate) fn extension_compaction_finished(db: &Db, task_id: &str, execution_id: &str) -> bool {
    let Some(started) = latest_event(db, task_id, execution_id, "'compaction.started'") else {
        return false;
    };
    let started_seq = started["seq"].as_i64().unwrap_or(0);
    latest_event(
        db,
        task_id,
        execution_id,
        "'compaction.completed','compaction.failed'",
    )
    .is_some_and(|finished| {
        let payload = serde_json::from_str::<Value>(finished["payload"].as_str().unwrap_or("{}"))
            .unwrap_or_default();
        finished["seq"].as_i64().unwrap_or(0) > started_seq && payload["fromExtension"] == true
    })
}

/// Official record of the last request budget. A request whose serialized
/// output limit fell below the usable minimum is precisely the failure this
/// recovery path exists for.
pub(crate) fn last_request_budget(state: &AppState, execution_id: &str) -> Option<Value> {
    let row = get_json(
        &state.db.read_conn(),
        "SELECT * FROM request_observations WHERE execution_id=?
          ORDER BY request_seq DESC, rowid DESC LIMIT 1",
        params![execution_id],
    )
    .ok()
    .flatten()?;
    // An observation from before the last successful compaction describes a
    // context that no longer exists.
    if let Some(completed) = latest_event(
        &state.db,
        row["task_id"].as_str().unwrap_or(""),
        execution_id,
        "'compaction.completed'",
    ) {
        let observed = row["created_at"].as_str().unwrap_or("");
        let compacted = completed["occurred_at"].as_str().unwrap_or("");
        if compacted > observed {
            return None;
        }
    }
    Some(row)
}

pub(crate) fn budget_pressure(state: &AppState, execution_id: &str) -> Option<Value> {
    let row = last_request_budget(state, execution_id)?;
    let window = row["context_window"].as_i64().unwrap_or(0);
    let sent = row["sent_max_tokens"].as_i64().unwrap_or(0);
    let target = row["target_output_tokens"].as_i64().unwrap_or(0);
    let input = row["input_estimate"].as_i64().unwrap_or(0);
    let min_output = i64::from(state.config.recovery.min_output_tokens);
    let margin = row["safety_margin"]
        .as_i64()
        .unwrap_or(i64::from(state.config.recovery.safety_margin_tokens))
        .max(i64::from(state.config.recovery.safety_margin_tokens));
    let room = window - input - margin;
    let squeezed = sent > 0 && sent < min_output.min(if target > 0 { target } else { min_output });
    let tight = input > 0 && room < min_output;
    if !squeezed && !tight {
        return None;
    }
    Some(json!({
        "inputEstimate": input,
        "contextWindow": window,
        "sentMaxTokens": sent,
        "targetOutputTokens": target,
        "safetyMargin": margin,
        "room": room,
        "squeezed": squeezed,
        "reason": if squeezed {
            format!("上一请求的输出预算被压缩到 {sent} token（目标 {target}），无法形成有效推理或工具调用")
        } else {
            format!("上下文仅剩 {room} token 可用输出，低于可执行下限 {min_output}")
        },
    }))
}

pub fn record_request_observation(
    state: &AppState,
    identity: &ExecIdentity,
    body: &Value,
) -> Result<Value> {
    let window = body["contextWindow"].as_i64().unwrap_or(0);
    let configured = body["configuredMaxTokens"].as_i64().unwrap_or(0);
    let target = body["targetOutputTokens"].as_i64().unwrap_or(0);
    let sent = body["sentMaxTokens"].as_i64().unwrap_or(0);
    let input = body["inputEstimate"].as_i64().unwrap_or(0);
    let margin = body["safetyMargin"].as_i64().unwrap_or(0);
    let min_output = i64::from(state.config.recovery.min_output_tokens);
    let clamped = body["clamped"].as_bool().unwrap_or(false)
        || (sent > 0 && sent < min_output.min(if target > 0 { target } else { min_output }));
    let reason = body["reason"].as_str().map(ToString::to_string);
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO request_observations
               (id,task_id,execution_id,request_seq,provider,model,api,context_window,
                configured_max_tokens,target_output_tokens,sent_max_tokens,input_estimate,
                safety_margin,clamped,reason,created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                new_id("req"),
                identity.task_id,
                identity.execution_id,
                body["requestSeq"].as_i64().unwrap_or(0),
                body["provider"].as_str(),
                body["model"].as_str(),
                body["api"].as_str(),
                window,
                configured,
                target,
                sent,
                input,
                margin,
                i64::from(clamped),
                reason,
                now(),
            ],
        )?;
        if clamped {
            tx.audit(
                &identity.task_id,
                Some(&identity.execution_id),
                Actor::af(),
                "execution.request_budget_squeezed",
                json!({
                    "sentMaxTokens": sent,
                    "targetOutputTokens": target,
                    "configuredMaxTokens": configured,
                    "inputEstimate": input,
                    "contextWindow": window,
                    "safetyMargin": margin,
                    "reason": reason,
                }),
            )?;
        }
        Ok(())
    })?;
    Ok(json!({ "ok": true, "clamped": clamped, "minOutputTokens": min_output }))
}

pub(crate) fn checkpoint_snapshot(state: &AppState, task_id: &str, execution_id: &str) -> Result<Value> {
    let task = task_row(&state.db, task_id)?;
    let exec = execution_row(&state.db, execution_id)?;
    let plan_version = task["plan_version"].as_i64().unwrap_or(0);
    let mut nodes = get_all_json(
        &state.db.read_conn(),
        "SELECT node_id,title,assignee,status,deps FROM plan_nodes
          WHERE task_id=? AND plan_version=? ORDER BY rowid",
        params![task_id, plan_version],
    )?;
    project_current_node_states(&state.db.read_conn(), task_id, &mut nodes)?;
    let results = get_all_json(
        &state.db.read_conn(),
        "SELECT id, role, plan_node_id, review_state, summary, unresolved FROM (
            SELECT r.id, e.role, r.plan_node_id, r.review_state, r.summary, r.unresolved, r.created_at
              FROM execution_results r JOIN executions e ON e.id=r.execution_id
             WHERE r.task_id=? AND r.review_state NOT IN ('STALE','SUPERSEDED')
             ORDER BY r.created_at DESC, r.rowid DESC LIMIT 12)",
        params![task_id],
    )?;
    // Rebuilds replace the model session. Result summaries alone do not carry
    // the reviewer's corrections, including corrections from earlier rounds.
    // Keep only this plan's contracts, and stop carrying a round once a later
    // result under the same contract has actually been accepted.
    let rework = get_all_json(
        &state.db.read_conn(),
        "SELECT v.id AS review_id,v.result_id,r.plan_node_id,r.candidate_digest,v.feedback,v.rework_items
         FROM result_reviews v JOIN execution_results r ON r.id=v.result_id AND r.task_id=v.task_id
         JOIN task_specs s ON s.task_id=r.task_id AND s.node_id=r.plan_node_id
           AND s.contract_id=r.task_contract_id AND s.plan_version=?
         WHERE v.task_id=? AND v.decision='rework' AND (?='main' OR r.plan_node_id=?)
           AND (COALESCE(json_extract(s.basis,'$.revisionPolicy'),'')<>'targeted-patch-v1'
             OR NOT EXISTS (SELECT 1 FROM result_reviews newer JOIN execution_results nr ON nr.id=newer.result_id
               WHERE newer.task_id=r.task_id AND nr.plan_node_id=r.plan_node_id AND nr.task_contract_id=r.task_contract_id
                 AND newer.rowid>v.rowid))
           AND NOT EXISTS (SELECT 1 FROM execution_results accepted
             WHERE accepted.task_id=r.task_id AND accepted.plan_node_id=r.plan_node_id
               AND accepted.task_contract_id=r.task_contract_id AND accepted.review_state IN ('ACCEPTED','VERIFIED')
               AND (accepted.created_at>r.created_at OR
                    (accepted.created_at=r.created_at AND accepted.rowid>r.rowid)))
         ORDER BY v.created_at DESC,v.rowid DESC",
        params![plan_version, task_id, exec["role"].as_str().unwrap_or(""),
            exec["plan_node_id"].as_str().unwrap_or("")],
    )?;
    let rework_views: Vec<Value> = {
        let conn = state.db.read_conn();
        rework
            .iter()
            .map(|review| {
                let review_for_effective = json!({
                    "id": review["review_id"],
                    "rework_items": review["rework_items"],
                });
                let effective = scoped_work::effective_items(&conn, task_id, &review_for_effective)
                    .unwrap_or_else(|_| {
                        serde_json::from_str::<Vec<Value>>(
                            review["rework_items"].as_str().unwrap_or("[]"),
                        )
                        .unwrap_or_default()
                    });
                let scope_digest = crate::candidate::digest(&json!(effective));
                json!({
                    "reviewId": review["review_id"],
                    "resultId": review["result_id"],
                    "baseResultId": review["result_id"],
                    "candidateDigest": review["candidate_digest"],
                    "scopeDigest": scope_digest,
                    "nodeId": review["plan_node_id"],
                    "feedback": review["feedback"],
                    "items": effective,
                })
            })
            .collect()
    };
    let assignment = get_json(
        &state.db.read_conn(),
        "SELECT a.payload FROM audit_events a JOIN executions e ON e.id=a.execution_id AND e.task_id=a.task_id
         WHERE a.task_id=? AND a.type='execution.created' AND e.plan_node_id=?
           AND e.role=? AND e.task_contract_id=?
         ORDER BY a.seq DESC LIMIT 1",
        params![task_id,exec["plan_node_id"].as_str().unwrap_or(""),
            exec["role"].as_str().unwrap_or(""),exec["task_contract_id"].as_str().unwrap_or("")],
    )?.and_then(|row| serde_json::from_str::<Value>(row["payload"].as_str().unwrap_or("{}")).ok());
    let assignment_updates = get_all_json(
        &state.db.read_conn(),
        "SELECT a.seq,a.payload,e.plan_node_id FROM audit_events a
         JOIN executions e ON e.id=a.execution_id AND e.task_id=a.task_id
         JOIN task_specs s ON s.task_id=e.task_id AND s.node_id=e.plan_node_id
           AND s.contract_id=e.task_contract_id AND s.plan_version=?
         WHERE a.task_id=? AND a.type='execution.assignment_updated'
           AND (?='main' OR e.plan_node_id=?) ORDER BY a.seq DESC",
        params![plan_version,task_id,exec["role"].as_str().unwrap_or(""),
            exec["plan_node_id"].as_str().unwrap_or("")],
    )?;
    let findings = get_all_json(
        &state.db.read_conn(),
        "SELECT id,key,title,statement,state,claims,execution_id FROM findings
          WHERE task_id=? AND state='CONFIRMED'
          ORDER BY CASE WHEN execution_id=? THEN 0 ELSE 1 END, created_at DESC, rowid DESC LIMIT 120",
        params![task_id, execution_id],
    )?;
    // L2 execution scratch: values this execution already calculated but may not
    // have written into a section yet. Before this, compaction kept only submitted
    // findings, so in-flight intermediate values were lost and recalculated.
    let recent_calculations: Vec<Value> = get_all_json(
        &state.db.read_conn(),
        "SELECT args,result,created_at FROM tool_calls
          WHERE task_id=? AND execution_id=? AND state='COMPLETED'
            AND tool_name='af.calculate'
          ORDER BY created_at DESC, rowid DESC LIMIT 12",
        params![task_id, execution_id],
    )?
    .into_iter()
    .filter_map(|call| {
        let result: Value =
            serde_json::from_str(call["result"].as_str().unwrap_or("{}")).ok()?;
        let claim = result.get("claim")?;
        let args: Value =
            serde_json::from_str(call["args"].as_str().unwrap_or("{}")).ok()?;
        Some(json!({
            "key": args["key"],
            "title": clip_text(args["title"].as_str().unwrap_or(""), 40),
            "metric": claim["metric"],
            "value": claim["value"],
            "unit": claim["unit"],
            "period": claim["period"],
            "scope": claim["scope"],
            "ruleId": claim["derivation"]["ruleId"],
            "at": call["created_at"],
        }))
    })
    .collect();
    // Collect recent A/B-grade evidence AND material versions touched by THIS
    // execution only, so routine compaction never wipes freshly fetched facts
    // or forces repeated af_material_list dumps. Strictly execution-scoped.
    let (recent_evidence, recent_materials): (Vec<Value>, Vec<Value>) = {
        let conn = state.db.read_conn();
        let calls = get_all_json(
            &conn,
            "SELECT result, args FROM tool_calls
              WHERE task_id=? AND execution_id=? AND state='COMPLETED'
                AND tool_name IN ('af.web_fetch','af.material_read')
              ORDER BY created_at DESC, rowid DESC LIMIT 40",
            params![task_id, execution_id],
        )?;
        let mut seen_ids = std::collections::BTreeSet::new();
        let mut ordered_ids: Vec<String> = Vec::new();
        let mut seen_mats = std::collections::BTreeSet::new();
        let mut ordered_mats: Vec<String> = Vec::new();
        for call in calls {
            if let Some(raw_args) = call["args"].as_str() {
                if let Ok(parsed_args) = serde_json::from_str::<Value>(raw_args) {
                    if let Some(mid) = parsed_args["materialVersionId"].as_str() {
                        if !mid.is_empty() && seen_mats.insert(mid.to_string()) {
                            ordered_mats.push(mid.to_string());
                        }
                    }
                }
            }
            let Some(raw) = call["result"].as_str() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(raw) else { continue };
            if let Some(mid) = parsed["materialVersionId"].as_str() {
                if !mid.is_empty() && seen_mats.insert(mid.to_string()) {
                    ordered_mats.push(mid.to_string());
                }
            }
            if let Some(arr) = parsed["evidence"].as_array() {
                for item in arr {
                    if let Some(eid) = item["evidenceId"].as_str() {
                        if seen_ids.insert(eid.to_string()) {
                            ordered_ids.push(eid.to_string());
                        }
                    }
                }
            }
            if let Some(eid) = parsed["evidenceId"].as_str() {
                if seen_ids.insert(eid.to_string()) {
                    ordered_ids.push(eid.to_string());
                }
            }
            if ordered_ids.len() >= 48 {
                break;
            }
        }
        let mut out_ev = Vec::new();
        for eid in ordered_ids {
            if let Ok(Some(row)) = get_json(
                &conn,
                "SELECT e.id, e.authority, e.quote, e.locator, a.name AS source_name
                   FROM evidence e
                   LEFT JOIN artifact_versions av ON av.id=e.material_version_id
                   LEFT JOIN artifacts a ON a.id=av.artifact_id
                  WHERE e.task_id=? AND e.id=?",
                params![task_id, eid],
            ) {
                let auth = row["authority"].as_str().unwrap_or("C");
                if !matches!(auth, "A" | "B") {
                    continue;
                }
                let quote = row["quote"].as_str().unwrap_or("").trim();
                // Skip trivial header-only lines that carry no substantive fact.
                if quote.chars().count() < 8 {
                    continue;
                }
                let line = row["locator"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|v| v["line"].as_i64());
                out_ev.push(json!({
                    "evidenceId": row["id"],
                    "authority": auth,
                    "source": clip_text(row["source_name"].as_str().unwrap_or(""), 36),
                    "line": line,
                    "quote": clip_text(quote, 100),
                }));
                if out_ev.len() >= 18 {
                    break;
                }
            }
        }
        let mut out_mats = Vec::new();
        for mid in ordered_mats.into_iter().take(12) {
            if let Ok(Some(row)) = get_json(
                &conn,
                "SELECT av.id, av.name, av.size FROM artifact_versions av
                  WHERE av.task_id=? AND av.id=?",
                params![task_id, mid],
            ) {
                out_mats.push(json!({
                    "materialVersionId": row["id"],
                    "name": clip_text(row["name"].as_str().unwrap_or(""), 40),
                    "size": row["size"],
                }));
            }
        }
        (out_ev, out_mats)
    };
    let drafts = get_all_json(
        &state.db.read_conn(),
        "SELECT section_key, length(content) AS chars, updated_at FROM report_section_drafts
          WHERE task_id=? AND requirement_version=? ORDER BY section_key",
        params![task_id, task["requirement_version"].as_i64().unwrap_or(1)],
    )?;
    let decisions = get_all_json(
        &state.db.read_conn(),
        "SELECT id,title,answer,meta FROM human_requests WHERE task_id=? AND status='ANSWERED' AND json_extract(meta,'$.validationDecision')=1 ORDER BY answered_at DESC,rowid DESC LIMIT 20",
        params![task_id],
    )?;
    let requirement = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT content FROM messages WHERE task_id=? AND sender='user'
                  ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id],
                |row| row.get::<_, String>(0),
            )
        })
        .ok()
        .unwrap_or_default();
    let metric_index = |claims: &str| -> Vec<String> {
        serde_json::from_str::<Value>(claims)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|claim| {
                let metric = claim["metric"].as_str()?;
                let period = claim["period"].as_str().unwrap_or("");
                let val = claim["value"]
                    .as_f64()
                    .map(|v| format!("={}", crate::domain::checker::fmt_num(v)))
                    .unwrap_or_default();
                if period.is_empty() {
                    Some(format!("{metric}{val}"))
                } else {
                    Some(format!("{metric}@{period}{val}"))
                }
            })
            .take(4)
            .collect()
    };
    Ok(json!({
        "taskId": task_id,
        "executionId": execution_id,
        "role": exec["role"],
        "planNodeId": exec["plan_node_id"],
        "goal": task["goal"],
        "requirementVersion": task["requirement_version"],
        "requirement": clip_text(&requirement, 2_000),
        "currentGoal": goal_completion::context(&state.db.read_conn(), task_id)?,
        "pendingCoordination": pending_current_coordination(state, task_id)?,
        "assignmentGoal": assignment.as_ref().and_then(|a| a.get("goal")),
        "assignmentUpdates": assignment_updates.iter().map(|update| {
            let payload = serde_json::from_str::<Value>(update["payload"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
            json!({"seq":update["seq"],"nodeId":update["plan_node_id"],"note":payload["note"]})
        }).collect::<Vec<_>>(),
        "rework": rework_views,
        "decisions": decisions,
        "planVersion": plan_version,
        "nodes": nodes.iter().map(|node| json!({
            "nodeId": node["node_id"],
            "title": node["title"],
            "assignee": node["assignee"],
            "status": node["status"],
            "deps": node["deps"],
        })).collect::<Vec<_>>(),
        "results": results.iter().map(|result| json!({
            "resultId": result["id"],
            "role": result["role"],
            "nodeId": result["plan_node_id"],
            "reviewState": result["review_state"],
            "summary": clip_text(result["summary"].as_str().unwrap_or(""), 220),
            "unresolved": result["unresolved"],
        })).collect::<Vec<_>>(),
        "findings": findings.iter().map(|finding| json!({
            "findingId": finding["id"],
            "key": finding["key"],
            "title": finding["title"],
            "statement": clip_text(finding["statement"].as_str().unwrap_or(""), 160),
            "state": finding["state"],
            "ownExecution": finding["execution_id"].as_str() == Some(execution_id),
            "metrics": metric_index(finding["claims"].as_str().unwrap_or("[]")),
        })).collect::<Vec<_>>(),
        "recentEvidence": recent_evidence,
        "recentMaterials": recent_materials,
        "recentCalculations": recent_calculations,
        "drafts": drafts,
        "generatedAt": now(),
    }))
}

pub(crate) fn render_checkpoint_rework(snapshot: &Value, max_chars: usize) -> String {
    let mut out = String::new();
    let coordination = snapshot["pendingCoordination"].as_array().cloned().unwrap_or_default();
    if snapshot["role"] == "main" && !coordination.is_empty() {
        out.push_str("\n### 待处理的专业协调\n先用 af_context_read(section=coordination) 读取当前执行的请求，按 requestId 用 af_update_assignment 回复；子执行正在运行不代表无需主 Agent 协调。\n");
        for request in coordination.iter().take(4) {
            out.push_str(&format!("- {} · {}：{}\n",request["requestId"],request["executionId"],clip_text(request["question"].as_str().unwrap_or(""),300)));
        }
    }
    let updates = snapshot["assignmentUpdates"].as_array().cloned().unwrap_or_default();
    if !updates.is_empty() {
        out.push_str("\n### 主 Agent 补充与纠正（最新在前，与原返工要求一并执行）\n");
        let per_note = (max_chars / 3 / updates.len().min(4)).max(100);
        for update in updates.iter().take(4) {
            out.push_str(&format!("- 节点 {} · 审计 {}：{}\n",
                update["nodeId"].as_str().unwrap_or(""), update["seq"],
                clip_text(update["note"].as_str().unwrap_or(""), per_note)));
        }
        out.push_str("补充要求全文可用 af_context_read(section=assignment) 分页读取，不得因摘要截断而忽略。\n");
    }
    // Put the correction index ahead of the (potentially long) finding list.
    // Detailed reviews remain available by resultId even if the excerpt is cut.
    let rework = snapshot["rework"].as_array().cloned().unwrap_or_default();
    if !rework.is_empty() {
        out.push_str("\n### 当前待修订要求\n用 af_context_read(resultId=...) 读取原稿与 review.reworkItems。仅修订本次列明的缺口，其他正文、表格、结论和来源保留；不能凭摘要重写全文或重做已完成研究。targeted-patch-v1 契约通过 af_submit_result.revision 提交局部修改，服务端继承原稿。历史退回记录供追溯，不是重复执行的任务清单。\n");
        for review in &rework {
            let ids = review["items"].as_array().into_iter().flatten()
                .filter_map(|item| item["standardId"].as_str()).collect::<Vec<_>>().join("、");
            out.push_str(&format!("- 节点 {} · 结果 {} · 退回标准 {}\n",
                review["nodeId"].as_str().unwrap_or(""),review["resultId"].as_str().unwrap_or(""),ids));
        }
        let detail_budget = max_chars.saturating_sub(out.chars().count()) / 3;
        let mut details = String::new();
        for review in &rework {
            details.push_str(&format!("结果 {}：{}\n",review["resultId"].as_str().unwrap_or(""),
                review["feedback"].as_str().unwrap_or("")));
            for item in review["items"].as_array().into_iter().flatten() {
                details.push_str(&format!("  {} · {}：{}；修改：{}；保留：{}\n",
                    item["standardId"].as_str().unwrap_or(""),item["location"].as_str().unwrap_or(""),
                    item["issue"].as_str().unwrap_or(""),item["expectedChange"].as_str().unwrap_or(""),
                    item["keep"].as_str().unwrap_or("")));
            }
        }
        out.push_str(&clip_text(&details, detail_budget));
        out.push('\n');
    }
    clip_text(&out, max_chars)
}
