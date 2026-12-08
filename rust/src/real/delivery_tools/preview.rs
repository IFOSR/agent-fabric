// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

pub(crate) fn frozen_result_for_read(conn: &rusqlite::Connection, task_id: &str, row: &Value) -> Result<Option<Value>> {
    Ok(verified_candidate(conn, task_id, row)?.1)
}

/// Read-only preview of the exact saved result, including historical versions.
/// Does not accept a result, replace a delivery or start an execution.
pub(crate) fn preview_result(state: &AppState, task_id: &str, result_id: &str) -> Result<Value> {
    let candidate = {
        let conn = state.db.read_conn();
        let row = get_json(&conn,"SELECT * FROM execution_results WHERE task_id=? AND id=?",params![task_id,result_id])?
            .ok_or_else(|| anyhow!("本任务没有该成果"))?;
        let (_,candidate) = verified_candidate(&conn,task_id,&row)?;
        candidate.unwrap_or_else(|| json!({"content":serde_json::from_str::<Value>(row["content"].as_str().unwrap_or("{}")).unwrap_or(json!({})),"summary":row["summary"]}))
    };
    let (mut markdown, notice) = match crate::delivery::render_module(&candidate["content"],&candidate_render_claims(&candidate)) {
        Ok((markdown,_)) => (markdown,None),
        Err(_) => {
            let mut content = candidate["content"].clone();
            content["charts"] = json!([]);
            (crate::delivery::module_markdown(&content),Some("部分图表暂无法预览，以下保留已保存的正文和表格。"))
        }
    };
    if markdown.trim().is_empty() { markdown = candidate["summary"].as_str().unwrap_or("该成果未保存独立正文。").to_string(); }
    Ok(json!({"markdown":markdown,"notice":notice}))
}

pub(crate) fn result_basis_applicable(
    conn: &rusqlite::Connection,
    task_id: &str,
    row: &Value,
) -> Result<()> {
    let (_, candidate) = verified_candidate(conn, task_id, row)?;
    let frozen: Value = row["frozen"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let basis = candidate.as_ref().unwrap_or(&frozen);
    verify_candidate_basis(conn, task_id, basis)
}

/// Integrity failures must remain auditable even though the review write is
/// rolled back. Write this on its own transaction after the rejection.
pub(crate) fn audit_integrity_failure(state: &AppState, id: &ExecIdentity, result_id: &str, error: &str) {
    let _ = state.db.write_logged(|tx| {
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            "result.integrity_failed",
            json!({"resultId": result_id, "reason": error}),
        )?;
        Ok(())
    });
}

/// Transaction-level identity checks for opening a SELF rework. A result must
/// still be the current accepted version of the same current contract; a
/// same-named node that has been replanned to another scope cannot be reset by
/// an old result id.
pub(crate) fn validate_self_rework_in_tx(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    result_id: &str,
    node_id: &str,
    expected_version: i64,
    bound_contract: &str,
    bound_digest: &str,
) -> Result<()> {
    let current = get_json(
        tx,
        "SELECT * FROM execution_results WHERE id=? AND task_id=?",
        params![result_id, task_id],
    )?
    .ok_or_else(|| anyhow!("结果 {} 不存在，不能打开修订", result_id))?;
    if current["plan_node_id"].as_str() != Some(node_id)
        || current["version"].as_i64() != Some(expected_version)
        || current["task_contract_id"].as_str() != Some(bound_contract)
        || current["standard_digest"].as_str() != Some(bound_digest)
    {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 的节点、版本或契约在预检后已变化（节点 {}，期望 v{}），不能重置当前节点",
            result_id,
            node_id,
            expected_version
        );
    }
    if !matches!(
        current["review_state"].as_str(),
        Some("VERIFIED") | Some("ACCEPTED")
    ) {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 当前状态为 {}，不再是可以打开修订的自做结果",
            result_id,
            current["review_state"].as_str().unwrap_or("缺失")
        );
    }
    let spec = require_current_contract(
        tx,
        task_id,
        node_id,
        bound_contract,
        bound_digest,
        "本次自做修订",
    )
    .map_err(|error| anyhow!("SELF_RESULT_STALE_CONTRACT：{error}"))?;
    if spec.mode != "self" || spec.assignee != "main" {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：节点 {} 的当前执行方式已不是主 Agent 自做，不能按 SELF 修订",
            node_id
        );
    }
    // Version identity is not the same as delivery applicability. Evidence or
    // dependency changes can make the result undeliverable while it is still the
    // latest version of the current contract; that is exactly when a revision
    // must be opened. Compare the latest row under this contract instead of
    // using valid_result_for_node, which filters by current applicability.
    let latest = get_json(
        tx,
        "SELECT id,version FROM execution_results
          WHERE task_id=? AND plan_node_id=? AND task_contract_id=? AND standard_digest=?
          ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![task_id, node_id, bound_contract, bound_digest],
    )?
    .ok_or_else(|| {
        anyhow!(
            "SELF_RESULT_STALE_CONTRACT：节点 {} 没有当前契约下的自做结果",
            node_id
        )
    })?;
    if latest["id"].as_str() != Some(result_id) {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 不是节点 {} 的当前契约最新版本（最新为 {}），不能退回旧版本",
            result_id,
            node_id,
            latest["id"].as_str().unwrap_or("缺失")
        );
    }
    verify_result_integrity(tx, task_id, &current)?;
    Ok(())
}
