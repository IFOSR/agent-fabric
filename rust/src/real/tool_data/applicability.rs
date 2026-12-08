// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

/// Versions of dependency results a delivery relies on. A dependency must be
/// finished and accepted/verified before dependent work can be submitted.
pub(crate) fn dependency_refs_for(
    state: &AppState,
    task_id: &str,
    spec: &crate::task_contract::TaskSpec,
) -> Result<Vec<Value>> {
    let deps = spec.basis["deps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    let mut out = Vec::new();
    for dep in deps {
        // The dependency must still be finished under the current plan. An old
        // accepted result of a node that was reworked since cannot justify a
        // dependent delivery.
        let status: Option<String> = state.db.read(|c| {
            c.query_row(
                "SELECT status FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![task_id, dep, task_id],
                |r| r.get(0),
            )
            .optional()
        })?;
        if !matches!(
            status.as_deref(),
            Some("DONE") | Some("done") | Some("COMPLETED") | Some("completed")
        ) {
            bail!(
                "依赖节点 {} 当前状态为 {}，尚未完成并验收；不能提交依赖它的结果",
                dep,
                status.unwrap_or_else(|| "缺失".into())
            );
        }
        // Results own their node association (`execution_results.plan_node_id`):
        // one main execution can complete several self nodes, so executions are
        // not a reliable node index.
        let row = valid_result_for_node(&state.db.read_conn(), task_id, dep)?.ok_or_else(|| {
            anyhow!(
                "依赖节点 {} 尚未完成并验收，不能提交依赖它的结果；请等待其验收或先完成该节点",
                dep
            )
        })?;
        out.push(json!({
            "nodeId": dep,
            "resultId": row["id"],
            "version": row["version"],
            "standardDigest": row["standard_digest"],
            "contractId": row["task_contract_id"],
            "reviewState": row["review_state"],
        }));
    }
    Ok(out)
}

/// Load one accepted/verified module result for a delivery, proving it is still
/// the node's current applicable version and freezing its content and versions.
pub(crate) fn adopted_result(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
) -> Result<(Value, Vec<Value>, Value)> {
    adopted_result_cached(conn, task_id, result_id, &mut Default::default(), &mut Default::default())
}

pub(crate) fn adopted_result_cached(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
    valid: &mut std::collections::HashMap<String, Value>,
    valid_basis: &mut std::collections::HashSet<String>,
) -> Result<(Value, Vec<Value>, Value)> {
    let row = get_json(
        conn,
        "SELECT * FROM execution_results WHERE id=? AND task_id=?",
        params![result_id, task_id],
    )?
    .ok_or_else(|| anyhow!("模块结果 {} 不存在", result_id))?;
    let (_, candidate_scope) = verified_candidate(conn, task_id, &row)?;
    if !matches!(
        row["review_state"].as_str(),
        Some("ACCEPTED") | Some("VERIFIED")
    ) {
        bail!(
            "模块结果 {} 当前状态为 {}，只有已验收或已核验结果可以进入交付",
            result_id,
            row["review_state"].as_str().unwrap_or("缺失")
        );
    }
    let node = row["plan_node_id"].as_str().unwrap_or("");
    let current = if node.is_empty() {
        // Lightweight self verification has no DAG node, but still has an
        // immutable result identity and a task requirement version.
        require_lightweight_self_path(conn, task_id)?;
        let requirement: i64 = conn.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |r| r.get(0),
        )?;
        if row["delivery_mode"] != "SELF"
            || row["review_state"] != "VERIFIED"
            || row["requirement_version"].as_i64() != Some(requirement)
        {
            bail!("简单任务结果 {} 已不适用于当前需求，请重新核验", result_id);
        }
        None
    } else {
        let current = current_spec(conn, task_id, node)?
            .ok_or_else(|| anyhow!("模块结果 {} 所属节点已不在当前计划中", result_id))?;
        if !crate::task_contract::contract_is_current(
            &current,
            row["task_contract_id"].as_str().unwrap_or(""),
            row["standard_digest"].as_str().unwrap_or(""),
        ) {
            bail!("模块结果 {} 基于已被替代的契约，不能进入交付", result_id);
        }
        let current_result = valid_result_for_node_guard(conn, task_id, node, &mut Default::default(), valid, valid_basis)?;
        if current_result.as_ref().and_then(|r| r["id"].as_str()) != Some(result_id) {
            // A result accepted by an earlier round stays valid for that
            // round's report and review even after a later round reworked the
            // same node. Frozen history is never re-judged by current work.
            if !prior_round_result_ids(conn, task_id)?.contains(result_id) {
                bail!(
                    "模块结果 {} 不是节点 {} 当前适用结果；请使用最新版本",
                    result_id,
                    node
                );
            }
        }
        Some(current)
    };
    let mut finding_ids: std::collections::BTreeSet<String> = Default::default();
    finding_ids.extend(result_finding_refs(&row));
    let mut evidence_ids: std::collections::BTreeSet<String> = Default::default();
    for eid in row["evidence_refs"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .unwrap_or_default()
    {
        evidence_ids.insert(eid);
    }
    for response in row["standard_responses"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
        .unwrap_or_default()
    {
        for eid in response["evidenceRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            evidence_ids.insert(eid.to_string());
        }
    }
    // Use exactly the basis reviewed by main. result_id also links rejected
    // diagnostic attempts and is not, by itself, an adoption relation.
    // Older results without a frozen candidate retain their confirmed bindings.
    let bound = if let Some(candidate) = &candidate_scope {
        finding_ids.extend(candidate["findings"].as_array().into_iter().flatten()
            .filter_map(|finding| finding["id"].as_str().map(str::to_string)));
        Vec::new()
    } else {
        get_all_json(
            conn,
            "SELECT id, claims, evidence_refs FROM findings WHERE task_id=? AND result_id=? AND state='CONFIRMED'",
            params![task_id, result_id],
        )?
    };
    let mut claims = Vec::new();
    for finding in bound {
        if let Some(id) = finding["id"].as_str() {
            finding_ids.insert(id.to_string());
        }
        evidence_ids.extend(
            finding["evidence_refs"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                .unwrap_or_default(),
        );
        claims.extend(
            finding["claims"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                .unwrap_or_default(),
        );
    }
    for fid in &finding_ids {
        let finding = get_json(
            conn,
            "SELECT id,claims,state,evidence_refs FROM findings WHERE id=? AND task_id=?",
            params![fid, task_id],
        )?.ok_or_else(|| anyhow!("模块结果 {} 引用的结论 {} 已不存在", result_id, fid))?;
        {
            if finding["state"].as_str() != Some("CONFIRMED") {
                bail!("模块结果 {} 引用的结论 {} 已失效", result_id, fid);
            }
            evidence_ids.extend(
                finding["evidence_refs"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                    .unwrap_or_default(),
            );
            claims.extend(
                finding["claims"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                    .unwrap_or_default(),
            );
        }
    }
    let frozen: Value =
        serde_json::from_str(row["frozen"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
    let basis = candidate_scope.as_ref().unwrap_or(&frozen);
    if let Some(candidate) = &candidate_scope {
        verify_candidate_basis(conn, task_id, candidate)?;
    }
    // Frozen evidence/artifact identities must still describe the live records;
    // otherwise the result's basis is no longer applicable even if the body matches.
    for (eid, expected) in basis["evidence"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT digest,authority FROM evidence WHERE id=? AND task_id=?",
            params![eid, task_id],
        )?;
        let Some(live) = live else {
            bail!("模块结果 {} 引用的证据 {} 已不存在", result_id, eid);
        };
        if live["digest"] != expected["digest"] || live["authority"] != expected["authority"] {
            bail!("模块结果 {} 引用的证据 {} 已被替换，需重新提交", result_id, eid);
        }
    }
    for (artifact_id, expected) in basis["artifacts"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT a.current_version, v.blob_digest
               FROM artifacts a LEFT JOIN artifact_versions v
                 ON v.artifact_id=a.id AND v.version=a.current_version
              WHERE a.id=? AND a.task_id=?",
            params![artifact_id, task_id],
        )?;
        let Some(live) = live else {
            bail!("模块结果 {} 引用的产物 {} 已不存在", result_id, artifact_id);
        };
        if live["current_version"] != expected["version"]
            || live["blob_digest"] != expected["blobDigest"]
        {
            bail!("模块结果 {} 引用的产物 {} 版本已变化，需重新提交", result_id, artifact_id);
        }
    }
    for eid in basis["evidence"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
    {
        evidence_ids.insert(eid.to_string());
    }
    // The frozen payload is the published fact source. Live findings only
    // decide whether that payload is still applicable; they must not supply a
    // different claim value at assembly time.
    let frozen_claims: Vec<Value> = basis["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|finding| {
            finding["claims"]
                .as_array()
                .cloned()
                .or_else(|| {
                    finding["claims"]
                        .as_str()
                        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                })
                .unwrap_or_default()
        })
        .collect();
    if basis["findings"].is_array() {
        claims = frozen_claims;
        if candidate_scope.is_some() {
            // v2: every adopted identifier comes from the frozen candidate; live
            // rows only decide applicability. This prevents newly-added live
            // evidence references from leaking into the published sources.
            finding_ids = basis["findings"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|finding| finding["id"].as_str().map(str::to_string))
                .collect();
            evidence_ids = basis["evidence"]
                .as_object()
                .into_iter()
                .flat_map(|map| map.keys().cloned())
                .collect();
        }
    }
    let content: Value =
        serde_json::from_str(row["content"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
    let snapshot = json!({
        "resultId": result_id,
        "nodeId": node,
        "title": current.as_ref().map(|spec| spec.scope.as_str()).unwrap_or_else(|| row["summary"].as_str().unwrap_or("自做结果")),
        "version": row["version"],
        "reviewState": row["review_state"],
        "deliveryMode": row["delivery_mode"],
        "contractId": row["task_contract_id"],
        "standardDigest": row["standard_digest"],
        "findingIds": finding_ids.iter().cloned().collect::<Vec<_>>(),
        "evidenceIds": evidence_ids.iter().cloned().collect::<Vec<_>>(),
        "claimCount": claims.len(),
        "evidenceCount": evidence_ids.len(),
        "contentDigest": crate::candidate::legacy_content_digest(&content),
        "candidateDigest": row["candidate_digest"],
        "candidateSchema": row["candidate_schema"],
        "revisionOf": row["revision_of"],
        "executionId": row["execution_id"],
        "limitedReason": frozen["limitedReason"].clone(),
        "reviewPolicy": basis["reviewPolicy"],
    });
    Ok((snapshot, claims, content))
}

/// Read-only applicability for snapshots: a historical ACCEPTED row can still
/// be shown as accepted while `currentApplicable=false` explains why it cannot
/// be delivered now. Adoption itself remains the enforcing gate.
/// Batch reads share validation of upstream subtrees, only within this call.
/// No cache is stored across snapshots, tasks or mutations.
pub(crate) fn result_applicabilities(
    conn: &rusqlite::Connection,
    task_id: &str,
    ids: &[&str],
) -> std::collections::HashMap<String, (bool, Option<String>)> {
    let mut valid = Default::default();
    let mut valid_basis = Default::default();
    ids.iter().map(|id| ((*id).to_string(),
        result_applicability_cached(conn, task_id, id, &mut valid, &mut valid_basis)
            .unwrap_or((false, Some("无法判定当前适用性".into())))
    )).collect()
}

/// Re-judge the nodes downstream of `origin_node` after its result was
/// accepted, and invalidate only those whose recorded basis no longer holds.
/// Equivalence is decided by the frozen business candidate, so a revision that
/// restores the same numbers, evidence and standards leaves downstream work
/// untouched instead of forcing a full rerun. Dependency cycles are impossible
/// here because the closure is computed from plan `deps` edges only, and a node
/// is visited at most once per call.
pub(crate) fn cascade_inapplicable_dependents(
    tx: &mut crate::db::TxCtx<'_>,
    task_id: &str,
    origin_node: &str,
) -> Result<Vec<Value>> {
    if origin_node.is_empty() {
        return Ok(Vec::new());
    }
    let conn: &rusqlite::Connection = &tx.tx;
    let mut audits: Vec<(String, Value)> = Vec::new();
    const NOT_REUSED: &str = "NOT EXISTS (SELECT 1 FROM execution_results r WHERE r.task_id=? AND r.review_state IN ('PENDING','ACCEPTED','VERIFIED') AND (r.id = findings.result_id OR EXISTS (SELECT 1 FROM json_each(r.finding_refs) WHERE json_each.value = findings.id)))";
    let plan_version: i64 = conn.query_row(
        "SELECT plan_version FROM tasks WHERE id=?",
        params![task_id],
        |row| row.get(0),
    )?;
    let nodes = get_all_json(
        conn,
        "SELECT node_id,status,assignee,execution_id,deps FROM plan_nodes WHERE task_id=? AND plan_version=? ORDER BY node_id",
        params![task_id, plan_version],
    )?;
    let deps_of = |node: &Value| -> Vec<String> {
        node["deps"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default()
    };
    let mut watch: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        let mut added = false;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            if node_id == origin_node || watch.contains(node_id) {
                continue;
            }
            if deps_of(node)
                .iter()
                .any(|dep| dep == origin_node || watch.contains(dep))
            {
                watch.insert(node_id.to_string());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    let mut cascaded = Vec::new();
    // Resetting a node makes the next one inapplicable, so keep sweeping until
    // a full pass finds nothing to invalidate.
    loop {
        let mut changed = false;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            if !watch.contains(node_id) {
                continue;
            }
            if cascaded
                .iter()
                .any(|item: &Value| item["nodeId"].as_str() == Some(node_id))
            {
                continue;
            }
            let results = get_all_json(
                conn,
                "SELECT id FROM execution_results WHERE task_id=? AND plan_node_id=? AND review_state IN ('ACCEPTED','VERIFIED')",
                params![task_id, node_id],
            )?;
            if results.is_empty() {
                continue;
            }
            let mut reason = None;
            for result in &results {
                let result_id = result["id"].as_str().unwrap_or("");
                match result_applicability(conn, task_id, result_id)? {
                    (true, _) => continue,
                    (false, why) => {
                        reason = Some(why.unwrap_or_else(|| "依赖依据已变化".into()));
                        break;
                    }
                }
            }
            let Some(reason) = reason else { continue };
            let ids: Vec<String> = results
                .iter()
                .filter_map(|result| result["id"].as_str().map(str::to_string))
                .collect();
            for result_id in &ids {
                conn.execute(
                    "UPDATE execution_results SET review_state='STALE' WHERE id=?",
                    params![result_id],
                )?;
                let sql = format!(
                    "UPDATE findings SET state='STALE' WHERE task_id=? AND result_id=? AND state='CONFIRMED' AND {}",
                    NOT_REUSED
                );
                conn.execute(&sql, params![task_id, result_id, task_id])?;
            }
            conn.execute(
                "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?",
                params![now(), task_id, plan_version, node_id],
            )?;
            if let Some(execution_id) = node["execution_id"].as_str().filter(|e| !e.is_empty()) {
                conn.execute(
                    "UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                    params![now(), execution_id],
                )?;
            }
            audits.push((
                node_id.to_string(),
                json!({"nodeId": node_id, "resultIds": ids, "reason": reason,
                    "policy": "content_changed_after_revision"}),
            ));
            cascaded.push(json!({
                "nodeId": node_id,
                "assignee": node["assignee"],
                "resultIds": ids,
                "reason": reason,
            }));
            changed = true;
        }
        if !changed {
            break;
        }
    }
    if !cascaded.is_empty() {
        revalidate_task_deliveries(conn, task_id)?;
    }
    for (node_id, payload) in audits {
        tx.audit(
            task_id,
            None,
            Actor::af(),
            &format!("plan.downstream_invalidated:{node_id}"),
            payload,
        )?;
    }
    Ok(cascaded)
}

pub(crate) fn result_applicability(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
) -> Result<(bool, Option<String>)> {
    result_applicability_cached(conn, task_id, result_id, &mut Default::default(), &mut Default::default())
}

pub(crate) fn result_applicability_cached(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
    valid: &mut std::collections::HashMap<String, Value>,
    valid_basis: &mut std::collections::HashSet<String>,
) -> Result<(bool, Option<String>)> {
    let state: Option<String> = conn
        .query_row(
            "SELECT review_state FROM execution_results WHERE id=? AND task_id=?",
            params![result_id, task_id],
            |row| row.get(0),
        )
        .ok();
    match state.as_deref() {
        Some("ACCEPTED") | Some("VERIFIED") => match adopted_result_cached(conn, task_id, result_id, valid, valid_basis) {
            Ok(_) => Ok((true, None)),
            Err(error) => Ok((false, Some(error.to_string()))),
        },
        Some(other) => Ok((false, Some(format!("当前状态为 {other}")))),
        None => Ok((false, Some("结果不存在".into()))),
    }
}



pub(crate) async fn tool_archive_report(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_archive_report is main-only");
    }
    require_legacy_delivery_path(state, &id.task_id, "af_archive_report")?;
    let report_version_id = args["reportVersionId"].as_str().unwrap_or("");
    let request_id = new_id("req");
    let action_id = new_id("act");
    let action_hash =
        crate::scenario::digest_text(&format!("{}:{}", id.task_id, report_version_id));
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO human_requests (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
             VALUES (?,?,?,?, 'approval','PENDING','归档报告','报告已生成，是否批准归档？','[]',?,?, '9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
            params![request_id, id.task_id, id.execution_id, id.generation, action_id, action_hash, json!({ "reportVersionId": report_version_id }).to_string(), now()],
        )?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "action.prepared", json!({ "requestId": request_id, "reportVersionId": report_version_id }))?;
        Ok(())
    })?;
    for _ in 0..36_000 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let row = state.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM human_requests WHERE id=?",
                params![request_id],
            )
        })?;
        let Some(row) = row else {
            bail!("approval disappeared")
        };
        if row["status"].as_str() != Some("PENDING") {
            let answer: Value = row["answer"]
                .as_str()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({}));
            if answer["decision"].as_str() == Some("approve") {
                let archive_id = new_id("arc");
                let manifest =
                    crate::scenario::digest_text(&format!("{}:{}", id.task_id, report_version_id));
                state.db.write(|tx| {
                    tx.tx.execute("INSERT OR IGNORE INTO archives (id,task_id,report_version_id,approval_id,manifest_digest,action_key,created_at) VALUES (?,?,?,?,?,?,?)",
                        params![archive_id, id.task_id, report_version_id, request_id, manifest, format!("archive:{}", report_version_id), now()])?;
                    tx.tx.execute("UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?", params![now(), id.task_id])?;
                    tx.audit(&id.task_id, Some(&id.execution_id), Actor::user("user"), "action.approved", json!({ "requestId": request_id }))?;
                    tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "action.committed", json!({ "archiveId": archive_id }))?;
                    tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "report.archived", json!({ "archiveId": archive_id, "reportVersionId": report_version_id }))?;
                    Ok(())
                })?;
                return Ok(
                    json!({ "state": "SUCCEEDED", "archiveId": archive_id, "manifestDigest": manifest }),
                );
            }
            return Ok(json!({ "state": "REJECTED" }));
        }
    }
    bail!("approval timed out")
}

pub(crate) fn tool_recover_execution(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" { bail!("af_recover_execution is main-only"); }
    let target = args["executionId"].as_str().unwrap_or("");
    let decision = args["decision"].as_str().unwrap_or("");
    if !matches!(decision, "retry" | "restart" | "resume") {
        bail!("恢复动作只支持 retry|restart|resume；不能用恢复工具取消问题或接管专业执行");
    }
    let exec = execution_row(&state.db, target)?;
    if exec["task_id"].as_str() != Some(&id.task_id) || exec["role"] == "main" {
        bail!("只能恢复本任务的专业或兜底执行");
    }
    if task_row(&state.db, &id.task_id)?["status"] != "ACTIVE" {
        bail!("只能恢复执行中的任务");
    }
    if !matches!(exec["status"].as_str(), Some("FAILED" | "STOPPED" | "UNKNOWN")) {
        bail!("当前执行状态 {} 不能重启：待审先验收，已通过直接复用，运行中等待原角色", exec["status"]);
    }
    let pending: i64 = state.db.read(|c| c.query_row(
        "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND execution_id=? AND status='PENDING'",
        params![id.task_id,target], |r| r.get(0)))?;
    if pending > 0 || state.real.is_alive(target) { bail!("仍有用户问题或活动进程，不能以恢复绕过等待"); }
    respawn_contract_binding(state, &id.task_id, &exec)?;
    let new_execution = create_respawn_execution(state, &id.task_id, target, decision, "execution.recovery_requested")?;
    state.db.write(|tx| {
        tx.tx.execute("UPDATE executions SET status='REWORK',run_state='IDLE',cleanup_state='RELEASED',updated_at=? WHERE id=? AND task_id=?", params![now(),target,id.task_id])?;
        Ok(())
    })?;
    let prompt = format!("恢复原专业任务，沿用冻结契约和前序证据；不重做已验收的独立结果。{}\n{}",
        rebuild_contract_line(state, &id.task_id, &exec), args["note"].as_str().unwrap_or(""));
    if let Err(error) = spawn_execution(state, &id.task_id, &new_execution, &prompt) {
        state.db.write(|tx| {
            tx.tx.execute("UPDATE executions SET status='FAILED',run_state='IDLE',cleanup_state='RELEASED',updated_at=? WHERE id=?",params![now(),new_execution])?;
            tx.audit(&id.task_id,Some(&new_execution),Actor::af(),"execution.recovery_failed",json!({"error":error.to_string(),"predecessor":target}))?;
            Ok(())
        })?;
        return Err(error);
    }
    Ok(json!({"executionId":new_execution,"predecessorExecutionId":target,"role":exec["role"],"status":"STARTING"}))
}

// Coordination is durable and visible to both participants, without exposing
// internal role questions as user decisions or holding a long HTTP waiter.
pub(crate) fn pending_current_coordination(state: &AppState, task_id: &str) -> Result<Vec<Value>> {
    let rows = state.db.read(|conn| get_all_json(conn,
        "SELECT a.payload FROM audit_events a
         JOIN executions e ON e.id=json_extract(a.payload,'$.executionId') AND e.task_id=a.task_id
         JOIN tasks t ON t.id=a.task_id
         JOIN plan_nodes n ON n.task_id=t.id AND n.plan_version=t.plan_version AND n.execution_id=e.id
         WHERE a.task_id=? AND a.type='coordination.requested'
           AND n.status NOT IN ('DONE','CANCELLED','STALE')
           AND NOT EXISTS(SELECT 1 FROM audit_events reply WHERE reply.task_id=a.task_id
             AND reply.type='coordination.answered'
             AND json_extract(reply.payload,'$.requestId')=json_extract(a.payload,'$.requestId'))
         ORDER BY a.seq", params![task_id]))?;
    rows.into_iter().map(|row| serde_json::from_str(row["payload"].as_str().unwrap_or("{}")).map_err(Into::into)).collect()
}

pub(crate) fn coordination_requests(state: &AppState, id: &ExecIdentity) -> Result<Vec<Value>> {
    let rows = state.db.read(|c| get_all_json(c,
        "SELECT payload FROM audit_events WHERE task_id=? AND type='coordination.requested' ORDER BY seq",
        params![id.task_id]))?;
    let mut requests = Vec::new();
    for row in rows {
        let mut request: Value = serde_json::from_str(row["payload"].as_str().unwrap_or("{}"))?;
        if id.role != "main" && request["executionId"].as_str() != Some(&id.execution_id) { continue; }
        let answer = state.db.read(|c| get_json(c,
            "SELECT payload FROM audit_events WHERE task_id=? AND type='coordination.answered' AND json_extract(payload,'$.requestId')=? ORDER BY seq DESC LIMIT 1",
            params![id.task_id,request["requestId"].as_str().unwrap_or("")]))?;
        request["status"] = json!(if answer.is_some() { "ANSWERED" } else { "PENDING" });
        if let Some(answer) = answer {
            request["answer"] = serde_json::from_str::<Value>(answer["payload"].as_str().unwrap_or("{}"))?["note"].clone();
        }
        requests.push(request);
    }
    Ok(requests)
}

pub(crate) fn tool_update_assignment(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_update_assignment is main-only");
    }
    let execution_id = args["executionId"].as_str().unwrap_or("");
    let note = args["note"]
        .as_str()
        .or(args["goal"].as_str())
        .unwrap_or("");
    let target = execution_row(&state.db, execution_id)?;
    if target["task_id"].as_str() != Some(&id.task_id) || target["role"] == "main" {
        bail!("只能给本任务的专业执行补充要求");
    }
    if note.trim().is_empty() { bail!("补充要求或答复不能为空"); }
    let request_id = args["requestId"].as_str();
    if let Some(request_id) = request_id {
        if !coordination_requests(state,id)?.iter().any(|r| r["requestId"] == request_id && r["executionId"] == execution_id && r["status"] == "PENDING") {
            bail!("协调请求不存在、已回复或不属于目标执行");
        }
    }
    let (version, extended_scope): (i64, Option<(String, usize)>) = state.db.write(|tx| {
        if let Some(node_id) = target["plan_node_id"].as_str().filter(|node| !node.is_empty()) {
            require_current_execution(&tx.tx, &id.task_id, node_id, execution_id, "补充要求")?;
        }
        let extended = if args["revisionScope"].is_object() {
            let (normalized_scope, new_digest, item_count) =
                scoped_work::extend_scope(&tx.tx, id, &target, &args["revisionScope"])?;
            tx.audit(&id.task_id,Some(execution_id),Actor::agent(&id.execution_id,"main"),"revision.scope_extended",normalized_scope)?;
            Some((new_digest, item_count))
        } else {
            None
        };
        let v: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        tx.tx.execute(
            "UPDATE executions SET updated_at=? WHERE id=?",
            params![now(), execution_id],
        )?;
        tx.audit(
            &id.task_id,
            Some(execution_id),
            Actor::agent(&id.execution_id, "main"),
            "execution.assignment_updated",
            json!({ "requirementVersion": v, "note": note }),
        )?;
        if let Some(request_id) = request_id {
            tx.audit(&id.task_id,Some(execution_id),Actor::agent(&id.execution_id,"main"),"coordination.answered",json!({"requestId":request_id,"executionId":execution_id,"note":note}))?;
        }
        Ok((v, extended))
    })?;
    let scope_notice = match &extended_scope {
        Some((new_digest, item_count)) => format!(
            "\n本轮修订范围已补齐（最新 scopeDigest=\"{}\"，共 {} 项）。可直接用 af_context_read(section=\"assignment\") 或 af_context_read(resultId={}, view=\"review\") 读取完整 reworkItems 与目标下标，沿用当前执行修完再提交。",
            new_digest,
            item_count,
            args["revisionScope"]["baseResultId"]
        ),
        None => String::new(),
    };
    let _ = send_prompt(
        state,
        execution_id,
        &format!("【AF 补充要求】requirementVersion={}。{}{}", version, note, scope_notice),
    );
    let mut reply = json!({ "requirementVersion": version });
    if let Some((new_digest, item_count)) = extended_scope {
        reply["scopeDigest"] = json!(new_digest);
        reply["reworkItemCount"] = json!(item_count);
    }
    Ok(reply)
}
