// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

/// A reworked or recovered execution may legitimately build on confirmed
/// conclusions produced earlier for the same plan node. Those conclusions are
/// task facts, not execution-local scratch data. Accept them only when the
/// current execution and the finding's execution share the same node, or the
/// finding belongs to a currently accepted direct dependency's frozen result.
pub(crate) fn reusable_confirmed_finding_in_node(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    target_node: Option<&str>,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    let exact = get_json(
        c,
        "SELECT * FROM findings
          WHERE id=? AND task_id=? AND execution_id=? AND state='CONFIRMED'",
        params![fid, task_id, execution_id],
    )?;
    if exact.is_some() {
        return Ok(exact);
    }
    let node = match target_node.map(str::trim).filter(|n| !n.is_empty()) {
        Some(node) => Some(node.to_string()),
        None => c
            .query_row(
                "SELECT plan_node_id FROM executions WHERE id=? AND task_id=?",
                params![execution_id, task_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten(),
    };
    let Some(node) = node else {
        return Ok(None);
    };
    let local = get_json(
        c,
        "SELECT f.* FROM findings f
           JOIN executions e ON e.id=f.execution_id AND e.task_id=f.task_id
          WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
            AND e.plan_node_id=?
            AND NOT EXISTS (
                SELECT 1 FROM findings newer
                 WHERE newer.task_id=f.task_id AND newer.key=f.key
                   AND newer.state='CONFIRMED'
                   AND (newer.created_at > f.created_at
                        OR (newer.created_at = f.created_at AND newer.rowid > f.rowid))
            )
          LIMIT 1",
        params![fid, task_id, node],
    )?;
    if local.is_some() {
        return Ok(local);
    }
    accepted_dependency_finding(c, task_id, &node, fid)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

/// Reuse only explicitly adopted upstream facts. A confirmed finding elsewhere
/// in the task is insufficient; upstream review, frozen membership, identity
/// and current dependency versions must all still hold.
pub(crate) fn accepted_dependency_finding(
    conn: &rusqlite::Connection,
    task_id: &str,
    node: &str,
    fid: &str,
) -> Result<Option<Value>> {
    let Some(spec) = current_spec(conn, task_id, node)? else { return Ok(None); };
    let Some(live) = get_json(conn,
        "SELECT f.* FROM findings f WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
         AND NOT EXISTS (SELECT 1 FROM findings n WHERE n.task_id=f.task_id AND n.key=f.key
           AND n.state='CONFIRMED' AND (n.created_at>f.created_at OR (n.created_at=f.created_at AND n.rowid>f.rowid)))",
        params![fid,task_id])? else { return Ok(None); };
    for dep in spec.basis["deps"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if current_node_status(conn, task_id, dep)?.as_deref() != Some("DONE") { continue; }
        let Some(result) = valid_result_for_node(conn, task_id, dep)? else { continue; };
        let (_, Some(candidate)) = verified_candidate(conn, task_id, &result)? else { continue; };
        let Some(frozen) = candidate["findings"].as_array().into_iter().flatten()
            .find(|finding| finding["id"].as_str() == Some(fid)) else { continue; };
        let claims: Vec<Value> = serde_json::from_str(live["claims"].as_str().unwrap_or("[]"))?;
        let projected: Vec<Value> = claims.iter().map(|claim| json!({
            "metric":claim["metric"],"value":claim["value"],"unit":claim["unit"],
            "period":claim["period"],"scope":claim["scope"],"entity":claim["entity"],
            "derivation":claim["derivation"]
        })).collect();
        if frozen["claims"] == json!(projected) && frozen["key"] == live["key"]
            && frozen["statement"] == live["statement"] && frozen["evidenceRefs"] == live["evidence_refs"] {
            return Ok(Some(live));
        }
    }
    Ok(None)
}

pub(crate) fn reusable_confirmed_finding(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    reusable_confirmed_finding_in_node(c, task_id, execution_id, None, fid)
}

/// Pre-verified lookup table of direct upstream dependency findings for one
/// submission check pass. Prevents O(N_refs * M_deps) repeated deserialization
/// and SHA-256 candidate verification inside the DB lock.
pub(crate) struct DependencyFindingCache {
    node: String,
    /// finding_id -> frozen finding snapshot from verified direct dependency
    by_id: HashMap<String, Value>,
}

impl DependencyFindingCache {
    pub(crate) fn build(conn: &rusqlite::Connection, task_id: &str, node: &str) -> Result<Self> {
        let mut by_id = HashMap::new();
        if let Some(spec) = current_spec(conn, task_id, node)? {
            for dep in spec.basis["deps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if current_node_status(conn, task_id, dep)?.as_deref() != Some("DONE") {
                    continue;
                }
                let Some(result) = valid_result_for_node(conn, task_id, dep)? else {
                    continue;
                };
                let (_, Some(candidate)) = verified_candidate(conn, task_id, &result)? else {
                    continue;
                };
                for finding in candidate["findings"].as_array().into_iter().flatten() {
                    if let Some(fid) = finding["id"].as_str() {
                        by_id.entry(fid.to_string()).or_insert_with(|| finding.clone());
                    }
                }
            }
        }
        Ok(Self {
            node: node.to_string(),
            by_id,
        })
    }

    pub(crate) fn verify_live(&self, conn: &rusqlite::Connection, task_id: &str, fid: &str) -> Result<Option<Value>> {
        let Some(frozen) = self.by_id.get(fid) else {
            return Ok(None);
        };
        let Some(live) = get_json(
            conn,
            "SELECT f.* FROM findings f WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
             AND NOT EXISTS (SELECT 1 FROM findings n WHERE n.task_id=f.task_id AND n.key=f.key
               AND n.state='CONFIRMED' AND (n.created_at>f.created_at OR (n.created_at=f.created_at AND n.rowid>f.rowid)))",
            params![fid, task_id],
        )? else {
            return Ok(None);
        };
        let claims: Vec<Value> = serde_json::from_str(live["claims"].as_str().unwrap_or("[]"))?;
        let projected: Vec<Value> = claims
            .iter()
            .map(|claim| {
                json!({
                    "metric": claim["metric"],
                    "value": claim["value"],
                    "unit": claim["unit"],
                    "period": claim["period"],
                    "scope": claim["scope"],
                    "entity": claim["entity"],
                    "derivation": claim["derivation"]
                })
            })
            .collect();
        if frozen["claims"] == json!(projected)
            && frozen["key"] == live["key"]
            && frozen["statement"] == live["statement"]
            && frozen["evidenceRefs"] == live["evidence_refs"]
        {
            return Ok(Some(live));
        }
        Ok(None)
    }
}

pub(crate) fn reusable_confirmed_finding_cached(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    cache: Option<&DependencyFindingCache>,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    let exact = get_json(
        c,
        "SELECT * FROM findings
          WHERE id=? AND task_id=? AND execution_id=? AND state='CONFIRMED'",
        params![fid, task_id, execution_id],
    )?;
    if exact.is_some() {
        return Ok(exact);
    }
    let Some(cache) = cache else {
        return reusable_confirmed_finding(c, task_id, execution_id, fid);
    };
    let local = get_json(
        c,
        "SELECT f.* FROM findings f
           JOIN executions e ON e.id=f.execution_id AND e.task_id=f.task_id
          WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
            AND e.plan_node_id=?
            AND NOT EXISTS (
                SELECT 1 FROM findings newer
                 WHERE newer.task_id=f.task_id AND newer.key=f.key
                   AND newer.state='CONFIRMED'
                   AND (newer.created_at > f.created_at
                        OR (newer.created_at = f.created_at AND newer.rowid > f.rowid))
            )
          LIMIT 1",
        params![fid, task_id, cache.node],
    )?;
    if local.is_some() {
        return Ok(local);
    }
    cache
        .verify_live(c, task_id, fid)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

pub(crate) fn build_dep_finding_cache(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
) -> Result<Option<DependencyFindingCache>> {
    let node: Option<String> = c
        .query_row(
            "SELECT plan_node_id FROM executions WHERE id=? AND task_id=?",
            params![execution_id, task_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let Some(node) = node.filter(|n| !n.trim().is_empty()) else {
        return Ok(None);
    };
    Ok(Some(DependencyFindingCache::build(c, task_id, &node)?))
}
