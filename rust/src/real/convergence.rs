//! Report failures must not trigger unlimited business rework.
use super::*;

/// Conservative projection: only explicitly cosmetic chart properties are
/// ignored. Text, labels, units, points, references, evidence, standards and
/// dependencies must still be byte-for-byte equivalent JSON values.
pub(super) fn business_candidate(candidate: &Value) -> Value {
    let mut projected = candidate.clone();
    if let Some(object) = projected.as_object_mut() {
        for key in [
            "presentationDiagnostics",
            "semanticReview",
            "numericObservation",
        ] {
            object.remove(key);
        }
    }
    if let Some(charts) = projected["content"]["charts"].as_array_mut() {
        for chart in charts {
            let qualitative =
                chart["kind"] == "flow" || chart["type"] == "flow" || chart["steps"].is_array();
            if let Some(object) = chart.as_object_mut() {
                for key in [
                    "width",
                    "height",
                    "color",
                    "colors",
                    "fontSize",
                    "legendPosition",
                ] {
                    object.remove(key);
                }
                if !qualitative {
                    object.remove("type");
                    object.remove("kind");
                }
            }
        }
    }
    projected
}

pub(super) fn presentation_equivalent(
    conn: &rusqlite::Connection,
    task: &str,
    old: &Value,
    current: &Value,
) -> Result<bool> {
    if old["plan_node_id"] != current["plan_node_id"]
        || old["task_contract_id"] != current["task_contract_id"]
    {
        return Ok(false);
    }
    let accepted: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM result_reviews WHERE task_id=? AND result_id=? AND decision IN ('accept','self_verify'))",
        params![task,old["id"].as_str().unwrap_or("")], |r| r.get(0))?;
    if !accepted
        || !matches!(
            current["review_state"].as_str(),
            Some("ACCEPTED" | "VERIFIED")
        )
    {
        return Ok(false);
    }
    let (_, Some(a)) = verified_candidate(conn, task, old)? else {
        return Ok(false);
    };
    let (_, Some(b)) = verified_candidate(conn, task, current)? else {
        return Ok(false);
    };
    // Never equate legacy or empty candidates by accident.
    if a["schema"] != crate::candidate::SCHEMA || b["schema"] != crate::candidate::SCHEMA {
        return Ok(false);
    }
    Ok(business_candidate(&a) == business_candidate(&b))
}

/// Only deterministic delivery validation failures count. Infrastructure errors
/// keep their normal recovery path. The fingerprint ignores style and result
/// ids, so resubmitting unchanged content cannot reset the retry budget.
pub(super) fn record_delivery_failure(
    state: &AppState,
    id: &ExecIdentity,
    error: &str,
) -> Result<bool> {
    if ![
        "REPORT_DATA_INVALID",
        "DELIVERY_MODULES_INCOMPLETE",
        "ASSEMBLY_INVALIDATED",
        "图表",
        "文档",
    ]
    .iter()
    .any(|prefix| error.starts_with(prefix))
    {
        return Ok(false);
    }
    let (boundary, basis) = {
        let conn = state.db.read_conn();
        let rows = get_all_json(&conn,
            "SELECT r.* FROM execution_results r WHERE r.task_id=? AND r.plan_node_id IN (SELECT node_id FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)) ORDER BY r.plan_node_id,r.created_at DESC,r.rowid DESC",
            params![id.task_id,id.task_id,id.task_id])?;
        let mut seen = std::collections::BTreeSet::new();
        let mut basis = Vec::new();
        for row in rows {
            if !seen.insert(row["plan_node_id"].clone().to_string()) {
                continue;
            }
            let frozen: Value = serde_json::from_str(row["frozen"].as_str().unwrap_or("{}"))?;
            basis.push(json!({"node":row["plan_node_id"],"business":business_candidate(&frozen["candidate"])}));
        }
        (supervision_boundary(&conn, &id.task_id)?, basis)
    };
    let error_class = if error.starts_with("图表") {
        "chart"
    } else if error.starts_with("文档") {
        "document"
    } else {
        error.split(['：', ':']).next().unwrap_or(error)
    };
    let fingerprint =
        crate::scenario::digest_text(&json!({"basis":basis,"errorClass":error_class}).to_string());
    state.db.write(|tx| {
        let active: bool = tx.tx.query_row("SELECT status='ACTIVE' FROM tasks WHERE id=?", params![id.task_id], |r| r.get(0))?;
        if !active { return Ok(false); }
        let prior: i64 = tx.tx.query_row(
            "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='delivery.attempt_failed' AND seq>? AND json_extract(payload,'$.fingerprint')=?",
            params![id.task_id,boundary,fingerprint], |r| r.get(0))?;
        tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"delivery.attempt_failed",json!({"fingerprint":fingerprint,"reason":error,"attempt":prior+1}))?;
        if prior == 0 { return Ok(false); }
        let reason = format!("报告生成受阻：针对同一份内容的修复重试仍未通过。已保存全部分析成果，停止自动重试，待修复后从此处继续。具体问题：{error}");
        tx.tx.execute("UPDATE tasks SET status='NEEDS_ATTENTION',updated_at=? WHERE id=? AND status='ACTIVE'",params![now(),id.task_id])?;
        tx.tx.execute("UPDATE executions SET status='BLOCKED',run_state='DELIVERY_BLOCKED',cleanup_state='RELEASED',updated_at=? WHERE id=?",params![now(),id.execution_id])?;
        tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"delivery.blocked",json!({"reason":reason,"fingerprint":fingerprint,"attempts":prior+1}))?;
        Ok(true)
    })
}
