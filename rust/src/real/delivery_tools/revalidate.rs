// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

/// Any delivery adopting one of these results is no longer current. The frozen
/// deliverable and report artifacts are kept; only its status/reason change.
pub(crate) fn mark_deliveries_for_results(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    _result_ids: &[String],
    _reason: &str,
) -> Result<()> {
    revalidate_task_deliveries(tx, task_id)
}

/// Re-check every non-final delivery against the current plan, requirement
/// version and recursive module validity. A delivery remains confirmable only
/// while all adopted results are still the current applicable versions.
pub fn revalidate_task_deliveries(conn: &rusqlite::Connection, task_id: &str) -> Result<()> {
    let requirement: i64 = conn
        .query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |r| r.get(0),
        )
        .unwrap_or(1);
    let rows = goal_completion::relevant_deliveries(conn, task_id)?;
    for row in rows {
        let mut reason: Option<String> = None;
        let snapshot: Value = row["snapshot"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let delivered_requirement = snapshot["requirementVersion"]
            .as_i64()
            .unwrap_or(requirement);
        if delivered_requirement != requirement {
            reason = Some("需求已变化，交付需要按当前要求重新组装".into());
        }
        let refs: Vec<Value> = row["result_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let mut valid = Default::default();
        let mut valid_basis = Default::default();
        for reference in &refs {
            let node = reference["nodeId"].as_str().unwrap_or("");
            let result_id = reference["resultId"].as_str().unwrap_or("");
            if result_id.is_empty() {
                reason = Some("交付缺少模块版本关联".into());
                break;
            }
            if adopted_result_cached(conn, task_id, result_id, &mut valid, &mut valid_basis).is_err() {
                reason = Some(format!(
                    "模块 {} 的采用版本已失效或被替代，需要重新组装",
                    reference["title"].as_str().unwrap_or(node)
                ));
                break;
            }
        }
        if reason.is_none() {
            if let Err(error) = delivery_gate(
                conn,
                task_id,
                row["form"].as_str().unwrap_or("document"),
                &refs,
            ) {
                reason = Some(error.to_string());
            }
        }
        if let Some(reason) = reason {
            conn.execute(
                "UPDATE deliverables SET status='NEEDS_REVIEW', review_reason=? WHERE id=? AND status IN ('READY','DELIVERED')",
                params![reason, row["id"].as_str().unwrap_or("")],
            )?;
        }
    }
    refresh_task_status_from_deliveries(conn, task_id)?;
    Ok(())
}
