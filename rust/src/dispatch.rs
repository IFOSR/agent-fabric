//! Reconcile missing dispatch ownership without reviving historical work.
use crate::db::{get_all_json, get_json};
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection};
use serde_json::Value;

pub fn unbound_executions(conn: &Connection, task_id: &str) -> rusqlite::Result<Vec<Value>> {
    Ok(get_all_json(conn,
        "SELECT e.id, e.plan_node_id, n.title FROM executions e
         JOIN tasks t ON t.id=e.task_id
         JOIN plan_nodes n ON n.task_id=t.id AND n.plan_version=t.plan_version AND n.node_id=e.plan_node_id
         WHERE e.task_id=? AND e.role<>'main'
           AND e.status IN ('STARTING','ACTIVE','UNKNOWN','WAITING_USER','SUBMITTED')
           AND n.execution_id IS NULL AND n.status IN ('PENDING','RUNNING','WAITING','SUBMITTED')
           AND NOT EXISTS(SELECT 1 FROM executions s WHERE s.task_id=e.task_id AND s.predecessor_execution_id=e.id)
         ORDER BY e.created_at,e.rowid", params![task_id])?)
}

/// A rejected submission is a draft, never an accepted result. Preserve it
/// across session rebuilds, restricted to the same node, role and contract.
pub fn submission_draft(conn: &Connection, task_id: &str, execution_id: &str) -> Result<Option<Value>> {
    Ok(get_json(conn,
        "WITH RECURSIVE lineage(id,predecessor_execution_id,plan_node_id,role,task_contract_id,task_spec_digest) AS (
           SELECT id,predecessor_execution_id,plan_node_id,role,task_contract_id,task_spec_digest
           FROM executions WHERE task_id=?1 AND id=?2
           UNION
           SELECT e.id,e.predecessor_execution_id,e.plan_node_id,e.role,e.task_contract_id,e.task_spec_digest
           FROM executions e JOIN lineage l ON e.id=l.predecessor_execution_id
           WHERE e.task_id=?1 AND e.plan_node_id=l.plan_node_id AND e.role=l.role
             AND (e.task_contract_id IS l.task_contract_id OR COALESCE(e.task_contract_id,'')='')
             AND e.task_spec_digest IS l.task_spec_digest
         )
         SELECT tc.id AS toolCallId,tc.args,tc.error,tc.created_at AS createdAt
         FROM tool_calls tc JOIN lineage l ON l.id=tc.execution_id
         WHERE tc.task_id=?1 AND tc.tool_name='af.submit_result' AND tc.state='FAILED'
           AND tc.error LIKE '%当前派发%'
         ORDER BY tc.created_at DESC,tc.rowid DESC LIMIT 1", params![task_id,execution_id])?)
}

/// Caller owns the transaction and records an audit event if this returns true.
pub fn restore_binding(conn: &Connection, task_id: &str, execution_id: &str, at: &str) -> Result<bool> {
    let exec = get_json(conn, "SELECT * FROM executions WHERE id=? AND task_id=?",
        params![execution_id, task_id])?.ok_or_else(|| anyhow!("执行不存在或不属于本任务"))?;
    let node_id = exec["plan_node_id"].as_str().unwrap_or("");
    let node = get_json(conn,
        "SELECT n.* FROM plan_nodes n JOIN tasks t ON t.id=n.task_id AND t.plan_version=n.plan_version
         WHERE n.task_id=? AND n.node_id=?", params![task_id, node_id])?
        .ok_or_else(|| anyhow!("执行对应的节点已不在当前计划中"))?;
    let spec = crate::task_contract::load_spec(conn, task_id, node_id)?
        .ok_or_else(|| anyhow!("节点没有当前任务标准，请重新规划"))?;
    let requirement: i64 = conn.query_row("SELECT requirement_version FROM tasks WHERE id=?",
        params![task_id], |r| r.get(0))?;
    if spec.mode != "delegate" || exec["role"].as_str() != Some(spec.assignee.as_str())
        || node["assignee"].as_str() != Some(spec.assignee.as_str())
        || spec.requirement_version != requirement
        || !crate::task_contract::contract_is_current(&spec,
            exec["task_contract_id"].as_str().unwrap_or(""),
            exec["task_spec_digest"].as_str().unwrap_or(""))
    {
        bail!("节点 {} 的执行与当前任务标准不一致，不能恢复旧派发", node_id);
    }
    if !matches!(exec["status"].as_str(), Some("STARTING" | "ACTIVE" | "UNKNOWN" | "WAITING_USER" | "SUBMITTED"))
        || !matches!(node["status"].as_str(), Some("PENDING" | "RUNNING" | "WAITING" | "SUBMITTED"))
    {
        bail!("节点 {} 或执行已结束，不能恢复旧派发", node_id);
    }
    let superseded: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND predecessor_execution_id=?)",
        params![task_id, execution_id], |r| r.get(0))?;
    if superseded { bail!("执行已有后继，不能恢复历史派发"); }
    if let Some(owner) = node["execution_id"].as_str() {
        if owner != execution_id { bail!("节点 {} 当前由其他执行负责，不能覆盖派发", node_id); }
        return Ok(false);
    }
    let competing: i64 = conn.query_row(
        "SELECT COUNT(*) FROM executions e WHERE e.task_id=? AND e.plan_node_id=? AND e.id<>?
         AND e.status IN ('STARTING','ACTIVE','UNKNOWN','WAITING_USER','SUBMITTED')
         AND NOT EXISTS(SELECT 1 FROM executions s WHERE s.task_id=e.task_id AND s.predecessor_execution_id=e.id)",
        params![task_id, node_id, execution_id], |r| r.get(0))?;
    if competing > 0 { bail!("节点 {} 存在多个未结束的执行，不能自动选择负责人", node_id); }
    conn.execute(
        "UPDATE plan_nodes SET execution_id=?, status='RUNNING', updated_at=?
         WHERE task_id=? AND node_id=? AND execution_id IS NULL
           AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
        params![execution_id, at, task_id, node_id, task_id])?;
    Ok(true)
}
