//! Completion follows the current user request and its accepted work, not the
//! presence of a report file. Historical answers remain immutable history.
use super::*;

pub(crate) fn latest_request(conn: &rusqlite::Connection, task: &str) -> Result<Value> {
    Ok(get_json(conn, "SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1", params![task])?
        .map(|r| r["id"].clone()).unwrap_or(Value::Null))
}

pub(crate) fn relevant_deliveries(conn: &rusqlite::Connection, task: &str) -> Result<Vec<Value>> {
    let request = latest_request(conn, task)?;
    Ok(deliverable_rows(conn, task)?
        .into_iter()
        .filter(|row| {
            if row["status"] == "SUPERSEDED" {
                return false;
            }
            let snapshot: Value =
                serde_json::from_str(row["snapshot"].as_str().unwrap_or("{}")).unwrap_or_default();
            // Completion, revalidation and task status describe the current
            // round only. A document left READY/NEEDS_REVIEW by an earlier
            // request stays confirmable there and is never dragged into, or
            // degraded by, a later question.
            if snapshot["sourceMessageId"].is_string() {
                request == snapshot["sourceMessageId"]
            } else {
                // Old unbound receipts have no round to belong to; they cannot
                // be silently discarded.
                true
            }
        })
        .collect())
}

pub(super) fn unconsumed_results(state: &AppState, task: &str) -> Result<Vec<String>> {
    unconsumed_results_conn(&state.db.read_conn(), task)
}

pub(super) fn unconsumed_results_conn(
    conn: &rusqlite::Connection,
    task: &str,
) -> Result<Vec<String>> {
    let legacy = conn.query_row(
        "SELECT delivery_flow FROM tasks WHERE id=?",
        params![task],
        |r| r.get::<_, String>(0),
    )? == "legacy";
    {
        // A result referenced by any non-superseded READY/DELIVERED delivery is
        // already delivered, whichever round produced it. Round scoping still
        // decides status and review; it must not turn earlier delivered work
        // back into an outstanding obligation for a later question.
        let deliveries = deliverable_rows(conn, task)?;
        let mut consumed = std::collections::BTreeSet::new();
        for row in deliveries
            .iter()
            .filter(|r| matches!(r["status"].as_str(), Some("READY" | "DELIVERED")))
        {
            let refs: Vec<Value> =
                serde_json::from_str(row["result_refs"].as_str().unwrap_or("[]"))?;
            for item in refs {
                if let Some(id) = item["resultId"].as_str() {
                    consumed.insert(id.to_owned());
                }
            }
        }
        if legacy {
            if let Some(report) = get_json(conn,"SELECT meta FROM artifact_versions WHERE task_id=? AND kind='report' AND json_extract(meta,'$.requirementVersion')=(SELECT requirement_version FROM tasks WHERE id=?) ORDER BY created_at DESC,rowid DESC LIMIT 1",params![task,task])? {
                let meta: Value = serde_json::from_str(report["meta"].as_str().unwrap_or("{}"))?;
                consumed.extend(meta["acceptedResultIds"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
            }
        }
        let rows = get_all_json(conn,"SELECT r.id FROM execution_results r JOIN tasks t ON t.id=r.task_id WHERE r.task_id=? AND r.requirement_version=t.requirement_version AND r.review_state IN ('ACCEPTED','VERIFIED') AND r.superseded_by IS NULL AND ((t.delivery_flow='legacy' AND r.plan_node_id IS NULL AND r.created_at>=COALESCE((SELECT created_at FROM messages WHERE task_id=t.id AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1),'')) OR EXISTS(SELECT 1 FROM plan_nodes n WHERE n.task_id=t.id AND n.plan_version=t.plan_version AND n.node_id=r.plan_node_id AND n.status NOT IN ('CANCELLED','STALE')) OR (r.plan_node_id IS NULL AND r.delivery_mode='SELF' AND r.created_at>=COALESCE((SELECT created_at FROM messages WHERE task_id=t.id AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1),''))) ORDER BY r.id",params![task])?;
        let mut pending = Vec::new();
        for row in rows {
            let id = row["id"].as_str().unwrap_or("");
            if !consumed.contains(id) && (legacy || adopted_result(conn, task, id).is_ok()) {
                pending.push(id.to_owned());
            }
        }
        Ok(pending)
    }
}

/// Give the coordinator the actual user request, frozen success criteria and
/// current receipts together. Domain packages supply criteria, never lifecycle.
pub(super) fn context(conn: &rusqlite::Connection, task: &str) -> Result<Value> {
    let request = get_json(conn,"SELECT id,content FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![task])?.unwrap_or(Value::Null);
    let specs = get_all_json(conn,"SELECT node_id,scope,basis,standards,expected_output FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY rowid",params![task,task])?;
    let parse = |row: &Value, key: &str| {
        serde_json::from_str::<Value>(row[key].as_str().unwrap_or("null")).unwrap_or(Value::Null)
    };
    let deliveries = relevant_deliveries(conn, task)?;
    Ok(json!({
        "sourceMessageId":request["id"], "userRequest":request["content"],
        "successCriteria":specs.iter().map(|r| {
            let standards = parse(r, "standards");
            let std_ids: Vec<String> = standards
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s["id"].as_str().map(str::to_string))
                .collect();
            json!({
                "nodeId": r["node_id"],
                "scope": clip_text(parse(r, "scope").as_str().unwrap_or(""), 160),
                "scopeReason": clip_text(parse(r, "basis")["scopeReason"].as_str().unwrap_or(""), 160),
                "standardCount": std_ids.len(),
                "standardIds": std_ids,
                "expectedOutput": clip_text(parse(r, "expected_output").as_str().unwrap_or(""), 160),
            })
        }).collect::<Vec<_>>(),
        "deliveries":deliveries.iter().map(|r|json!({"id":r["id"],"form":r["form"],"status":r["status"],"reviewReason":r["review_reason"]})).collect::<Vec<_>>(),
        "completionRule":"按当前用户要求与冻结验收标准交付。没有文件不代表未完成；答案、计算、核对、操作回执均是有效交付形式。只处理剩余义务，不重复提交已交付成果。"
    }))
}
