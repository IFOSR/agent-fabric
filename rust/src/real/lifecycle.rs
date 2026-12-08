use super::*;

pub(crate) fn latest_user_text(state: &AppState, task_id: &str) -> Option<String> {
    state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT content FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id],
            )
        })
        .ok()
        .flatten()
        .and_then(|v| v["content"].as_str().map(ToString::to_string))
}

/// Results adopted by a delivery of an earlier user request are frozen
/// history. Later rounds may read them as context, but must never rewrite,
/// downgrade or invalidate them: only the current round may be reworked.
pub(crate) fn prior_round_result_ids(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<std::collections::BTreeSet<String>> {
    let latest = goal_completion::latest_request(conn, task_id)?;
    let mut frozen = std::collections::BTreeSet::new();
    for row in deliverable_rows(conn, task_id)? {
        let snapshot: Value = row["snapshot"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        // Unbound receipts predate round tracking; they are not evidence of a
        // closed round and keep the legacy handling.
        if !snapshot["sourceMessageId"].is_string() {
            continue;
        }
        if snapshot["sourceMessageId"] == latest {
            continue;
        }
        for adopted in snapshot["adopted"].as_array().into_iter().flatten() {
            if let Some(id) = adopted["resultId"].as_str() {
                frozen.insert(id.to_string());
            }
        }
    }
    Ok(frozen)
}

pub(crate) struct ReworkOutcome {
    pub(crate) plan_version: i64,
    pub(crate) requirement_version: i64,
    pub(crate) affected: Vec<String>,
    pub(crate) roles: Vec<String>,
}

/// Apply an explicit requirement change chosen by the main agent.
/// The server validates the DAG: affected nodes and all transitive downstream nodes
/// are reset to PENDING, old executions become REWORK and old results become STALE.
fn apply_requirement_plan(
    state: &AppState,
    task_id: &str,
    content: &str,
    requested: &[String],
) -> Result<ReworkOutcome> {
    apply_revision_plan(state, task_id, content, requested, true)
}

pub(crate) fn apply_revision_plan(
    state: &AppState, task_id: &str, content: &str, requested: &[String], requirement_change: bool,
) -> Result<ReworkOutcome> {
    let task = task_row(&state.db, task_id)?;
    if matches!(
        task["status"].as_str().unwrap_or(""),
        "STOPPED" | "STOPPING"
    ) {
        bail!("不能对已停止的任务发起返工");
    }
    let plan_version = task["plan_version"].as_i64().unwrap_or(1);
    let nodes = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT * FROM plan_nodes WHERE task_id=? AND plan_version=? ORDER BY node_id",
            params![task_id, plan_version],
        )
    })?;
    if nodes.is_empty() && !requirement_change {
        bail!("局部修订需要已有计划节点");
    }
    if nodes.is_empty() {
        // A direct answer may have no DAG. Requirement versioning and delivery
        // invalidation are task-level obligations, not a plan-only feature.
        let requirement_version: i64 = state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET requirement_version=requirement_version+1, status='ACTIVE', updated_at=? WHERE id=?",
                params![now(), task_id],
            )?;
            let req: i64 = tx.tx.query_row(
                "SELECT requirement_version FROM tasks WHERE id=?",
                params![task_id],
                |row| row.get(0),
            )?;
            revalidate_task_deliveries(&tx.tx, task_id)?;
            tx.audit(&task_id, None, Actor::af(), "requirement.changed", json!({
                "content": content,
                "requirementVersion": req,
                "scope": "task",
                "affectedNodes": [],
            }))?;
            Ok(req)
        })?;
        return Ok(ReworkOutcome {
            plan_version,
            requirement_version,
            affected: Vec::new(),
            roles: Vec::new(),
        });
    }
    let mut affected = std::collections::HashSet::new();
    if requested.is_empty() {
        // No node was named: this is a scope-wide requirement change and must
        // cover self-executed work as well as delegated parts.
        for node in &nodes {
            affected.insert(node["node_id"].as_str().unwrap_or("").to_string());
        }
    } else {
        for request in requested {
            let request = request.trim();
            if request.is_empty() {
                continue;
            }
            let mut matched = false;
            for node in &nodes {
                let node_id = node["node_id"].as_str().unwrap_or("");
                let assignee = node["assignee"].as_str().unwrap_or("");
                if request == node_id || request == assignee {
                    affected.insert(node_id.to_string());
                    matched = true;
                }
            }
            if !matched {
                bail!("未知的受影响节点或角色：{}", request);
            }
        }
    }
    // Transitive downstream closure. A real requirement change invalidates the
    // whole subtree up front, because the standards themselves moved. A local
    // revision only resets the named nodes: downstream work is re-judged when
    // the revised result is accepted, against whether its business content
    // actually changed. Eagerly staling it made every wording fix reopen the
    // whole plan, and a revision that turned out equivalent still cost the
    // downstream nodes a full rerun.
    let mut downstream = std::collections::HashSet::new();
    loop {
        let mut added = false;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            if affected.contains(node_id) || downstream.contains(node_id) {
                continue;
            }
            let deps: Vec<String> = node["deps"]
                .as_str()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if deps
                .iter()
                .any(|d| affected.contains(d) || downstream.contains(d))
            {
                downstream.insert(node_id.to_string());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    // A round that already delivered is closed history. Its nodes must not be
    // reset, and their accepted results/findings must not be staled, just
    // because a later question arrived with a requirement change attached.
    // A genuinely new requirement opens a new plan instead (af_plan).
    let frozen_results = prior_round_result_ids(&state.db.read_conn(), task_id)?;
    if !frozen_results.is_empty() {
        let mut closed_nodes = std::collections::BTreeSet::new();
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            let results = get_all_json(
                &state.db.read_conn(),
                "SELECT id FROM execution_results WHERE task_id=? AND plan_node_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
                params![task_id, node_id],
            )?;
            if !results.is_empty()
                && results.iter().all(|result| {
                    result["id"]
                        .as_str()
                        .is_some_and(|result_id| frozen_results.contains(result_id))
                })
            {
                closed_nodes.insert(node_id.to_string());
            }
        }
        if !closed_nodes.is_empty() {
            affected.retain(|node| !closed_nodes.contains(node));
            downstream.retain(|node| !closed_nodes.contains(node));
            if affected.is_empty() {
                bail!(
                    "前序轮次已交付，其执行结果与结论只读，不能作废或返工；上一轮结束后用户提出新要求时请用 af_plan 开启新一轮计划"
                );
            }
        }
    }
    if affected.is_empty() {
        bail!("没有匹配到需要返工的节点");
    }
    let mut deferred_list: Vec<String> = Vec::new();
    if requirement_change {
        affected.extend(downstream.iter().cloned());
    } else {
        deferred_list = downstream.iter().cloned().collect();
        deferred_list.sort();
    }
    let mut affected_list: Vec<String> = affected.iter().cloned().collect();
    affected_list.sort();
    let mut roles = Vec::new();
    for node in &nodes {
        if affected.contains(node["node_id"].as_str().unwrap_or("")) {
            if let Some(assignee) = node["assignee"].as_str() {
                if assignee != "main" && !roles.iter().any(|r| r == assignee) {
                    roles.push(assignee.to_string());
                }
            }
        }
    }
    let new_plan_version = plan_version + 1;
    let requirement_version: i64 = state.db.write(|tx| {
        crate::execution_history::archive_current(&tx.tx, task_id, &now())?;
        tx.tx.execute(
            "UPDATE tasks SET requirement_version=requirement_version+?, plan_version=?, status='ACTIVE', updated_at=? WHERE id=?",
            params![i64::from(requirement_change), new_plan_version, now(), task_id],
        )?;
        let req: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        tx.tx.execute(
            "INSERT INTO plan_versions (id,task_id,version,digest,created_by,created_at) VALUES (?,?,?,?, 'af', ?)",
            params![
                new_id("plan"),
                task_id,
                new_plan_version,
                crate::scenario::digest_text(&format!("{}:{}:{}", task_id, new_plan_version, affected_list.join(","))),
                now()
            ],
        )?;
        crate::execution_history::record_context(&tx.tx, task_id, new_plan_version)?;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            let old_exec = node["execution_id"].as_str();
            let reset = affected.contains(node_id);
            let old_status = node["status"].as_str().unwrap_or("PENDING");
            let new_status = if reset {
                "PENDING"
            } else if matches!(old_status, "DONE" | "done") {
                "DONE"
            } else {
                old_status
            };
            tx.tx.execute(
                "INSERT INTO plan_nodes (id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at)
                 VALUES (?,?,?,?,?,?,?,?,?,?,?)",
                params![
                    new_id("node"),
                    task_id,
                    new_plan_version,
                    node_id,
                    node["title"].as_str().unwrap_or(""),
                    node["assignee"].as_str().unwrap_or("main"),
                    new_status,
                    node["deps"].as_str().unwrap_or("[]"),
                    req,
                    if reset { None } else { old_exec },
                    now()
                ],
            )?;
            if reset {
                if let Some(exec_id) = old_exec {
                    tx.tx.execute(
                        "UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                        params![now(), exec_id],
                    )?;
                }
            }
        }
        // Invalidate every result of an affected node, including self-executed
        // VERIFIED results and pending submissions. Results are located by their
        // node association, not by the main execution id.
        const NOT_REUSED: &str = "NOT EXISTS (SELECT 1 FROM execution_results r WHERE r.task_id=? AND r.review_state IN ('PENDING','ACCEPTED','VERIFIED') AND (r.id = findings.result_id OR EXISTS (SELECT 1 FROM json_each(r.finding_refs) WHERE json_each.value = findings.id)))";
        // First mark every affected result stale, then invalidate findings. If
        // findings were processed while sibling results were still valid, a
        // finding could incorrectly survive because of a result being staled
        // later in the same change.
        let mut affected_results: Vec<Value> = Vec::new();
        for node_id in &affected_list {
            let results = get_all_json(
                &tx.tx,
                "SELECT id, execution_id, finding_refs FROM execution_results WHERE task_id=? AND plan_node_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED','REWORK')",
                params![task_id, node_id],
            )?;
            for result in results {
                tx.tx.execute(
                    "UPDATE execution_results SET review_state='STALE' WHERE id=?",
                    params![result["id"].as_str().unwrap_or("")],
                )?;
                affected_results.push(result);
            }
        }
        let stale_result_ids: Vec<String> = affected_results
            .iter()
            .filter_map(|result| result["id"].as_str().map(str::to_string))
            .collect();
        if !stale_result_ids.is_empty() {
            mark_deliveries_for_results(
                &tx.tx,
                task_id,
                &stale_result_ids,
                "上游需求或数据已变化，交付需要复核",
            )?;
        }
        for result in &affected_results {
            let result_id = result["id"].as_str().unwrap_or("");
            // Findings stay valid when another still-valid result reuses the
            // same fact; the affected result's applicability is what ended.
            let sql = format!(
                "UPDATE findings SET state='STALE' WHERE task_id=? AND result_id=? AND state='CONFIRMED' AND {}",
                NOT_REUSED
            );
            tx.tx.execute(&sql, params![task_id, result_id, task_id])?;
            let refs: Vec<String> = result["finding_refs"]
                .as_str()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            let sql = format!(
                "UPDATE findings SET state='STALE' WHERE task_id=? AND id=? AND state='CONFIRMED' AND {}",
                NOT_REUSED
            );
            for fid in refs {
                tx.tx.execute(&sql, params![task_id, fid, task_id])?;
            }
        }
        // Findings produced by an affected delegated execution but not bound to
        // any affected result still belong to the replaced work.
        for node in &nodes {
            if !affected.contains(node["node_id"].as_str().unwrap_or("")) {
                continue;
            }
            let Some(exec_id) = node["execution_id"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let sql = format!(
                "UPDATE findings SET state='STALE' WHERE task_id=? AND execution_id=? AND state='CONFIRMED' AND execution_id IN (SELECT id FROM executions WHERE role<>'main') AND {}",
                NOT_REUSED
            );
            tx.tx.execute(&sql, params![task_id, exec_id, task_id])?;
        }
        // Unaffected nodes keep their standard version, re-based on the new
        // requirement version. Affected nodes lose their contract on purpose:
        // new scope/standards must be declared explicitly, not inherited.
        let old_specs = get_all_json(
            &tx.tx,
            "SELECT * FROM task_specs WHERE task_id=? AND plan_version=?",
            params![task_id, plan_version],
        )?;
        for spec_row in &old_specs {
            let node_id = spec_row["node_id"].as_str().unwrap_or("");
            if requirement_change && affected.contains(node_id) {
                continue;
            }
            // A content correction keeps the original scope and acceptance
            // standards. It must not force af.plan just to restore a contract.
            let mut spec = crate::task_contract::spec_from_row_public(spec_row)?;
            if requirement_change {
                spec.requirement_version = req;
                spec.basis["requirementVersion"] = json!(req);
                spec.standard_digest = crate::task_contract::standard_digest(&spec);
                spec.contract_id = crate::task_contract::contract_id(task_id, &spec.node_id, &spec.standard_digest);
            }
            crate::task_contract::store_spec(&tx.tx, task_id, new_plan_version, &spec, &now())?;
        }
        // Local revisions keep the requirement contract but each context entry
        // needs its own version. Reusing req here collides on the second edit.
        let context_entry_version: i64 = tx.tx.query_row(
            "SELECT COALESCE(MAX(version),0)+1 FROM context_entries WHERE task_id=? AND key='requirement_change'",
            params![task_id], |row| row.get(0),
        )?;
        tx.tx.execute(
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,requirement_version,created_at) VALUES (?,?, 'requirement_change', ?, ?, '[]', 'CONFIRMED', 'user', (SELECT requirement_version FROM tasks WHERE id=?), ?)",
            params![new_id("ctx"), task_id, context_entry_version, content, task_id, now()],
        )?;
        tx.tx.execute("UPDATE tasks SET context_version=context_version+1 WHERE id=?", params![task_id])?;
        tx.audit(
            task_id,
            None,
            Actor::user("user"),
            if requirement_change { "requirement.changed" } else { "plan.revision_requested" },
            json!({ "requirementVersion": req, "requirement": content, "planVersion": new_plan_version, "affectedNodes": affected_list }),
        )?;
        tx.audit(
            task_id,
            None,
            Actor::af(),
            "plan.reworked",
            json!({ "planVersion": new_plan_version, "affectedNodes": affected_list,
                "downstreamPending": deferred_list,
                "downstreamPolicy": if deferred_list.is_empty() { "n/a" } else { "revalidated_when_revision_accepted" },
                "roles": roles }),
        )?;
        Ok(req)
    })?;
    // Stop old live processes for affected roles if they are still running.
    for role in &roles {
        if let Ok(Some(row)) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role=? AND status IN ('STARTING','ACTIVE','SUBMITTED','WAITING_USER') ORDER BY created_at DESC LIMIT 1",
                params![task_id, role],
            )
        }) {
            if let Some(exec_id) = row["id"].as_str() {
                if let Some(process) = state.real.remove(exec_id) {
                    kill_and_reap(&process);
                }
            }
        }
    }
    Ok(ReworkOutcome {
        plan_version: new_plan_version,
        requirement_version,
        affected: affected_list,
        roles,
    })
}

fn send_rework_prompt(
    state: &AppState,
    task_id: &str,
    content: &str,
    outcome: &ReworkOutcome,
) -> Result<()> {
    let main = latest_main(state, task_id)?;
    let roles = if outcome.roles.is_empty() {
        "无专业角色（仅主 Agent 节点）".to_string()
    } else {
        outcome.roles.join("、")
    };
    let prompt = if outcome.affected.is_empty() {
        format!(
            "用户新需求（requirementVersion={}）：{}\n\n【AF 已应用需求变更】该任务此前是无计划的直接交付；旧交付已标记为需要复核，需求版本已升级。请按新需求重新回答/执行；如需要多模块交付，可先 af_plan 再执行。",
            outcome.requirement_version, content
        )
    } else {
        format!(
            "用户新需求（requirementVersion={}）：{}\n\n【AF 已应用需求变更】已创建 plan v{}；受影响节点：{}；需要重新委派的角色：{}。下游依赖节点已一并重置为 PENDING，受影响节点旧的标准版本已作废。\n请先用 af_plan 重新声明受影响节点的范围、依据、输入、依赖与验收标准（未受影响的有效契约沿用），再按新标准委派这些角色；委派前缺少标准会被拒绝。全部验收后按需 af_report_render，并在消息中说明改动点。",
            outcome.requirement_version,
            content,
            outcome.plan_version,
            outcome.affected.join("、"),
            roles
        )
    };
    if state.real.is_alive(&main) {
        send_prompt(state, &main, &prompt)
    } else {
        start_main(state, task_id, Some(&prompt))
    }
}

pub fn force_rework(state: &AppState, task_id: &str, content: Option<String>) -> Result<Value> {
    let text = content
        .filter(|s| !s.trim().is_empty())
        .or_else(|| latest_user_text(state, task_id))
        .unwrap_or_default();
    if text.trim().is_empty() {
        bail!("content is required");
    }
    let outcome = apply_requirement_plan(state, task_id, &text, &[])?;
    send_rework_prompt(state, task_id, &text, &outcome)?;
    Ok(json!({
        "planVersion": outcome.plan_version,
        "requirementVersion": outcome.requirement_version,
        "affectedNodes": outcome.affected,
        "roles": outcome.roles,
    }))
}

pub fn apply_requirement(
    state: &AppState,
    id: &ExecIdentity,
    content: &str,
    requested: &[String],
) -> Result<Value> {
    if id.role != "main" {
        bail!("af_apply_requirement is main-only");
    }
    if content.trim().is_empty() {
        bail!("content is required");
    }
    let outcome = apply_requirement_plan(state, &id.task_id, content, requested)?;
    let hint = if requested.is_empty() {
        "全局需求已更新，请调用 af_plan 重新声明受影响节点的范围、依据、输入、依赖和验收标准，再委派执行。"
    } else {
        "局部需求已更新：未受影响节点的契约与完成状态已保留。调用 af_plan 时只需提交受影响节点的定义（或对未受影响节点传 keepExisting=true），服务端会自动保留并合并未受影响节点。"
    };
    Ok(json!({
        "planVersion": outcome.plan_version,
        "requirementVersion": outcome.requirement_version,
        "affectedNodes": outcome.affected,
        "roles": outcome.roles,
        "hint": hint,
    }))
}

pub fn handle_user_message(
    state: &AppState,
    task_id: &str,
    content: &str,
    target_role: Option<&str>,
) -> Result<()> {
    let task = task_row(&state.db, task_id)?;
    if matches!(
        task["status"].as_str().unwrap_or(""),
        "STOPPED" | "STOPPING"
    ) {
        return Ok(());
    }
    let pending_checkpoint: i64 = state.db.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.checkpointId') IS NOT NULL",
            params![task_id],
            |row| row.get(0),
        )
    })?;
    if pending_checkpoint > 0 {
        return Ok(());
    }
    if let Some(role) = target_role
        .map(str::trim)
        .filter(|r| !r.is_empty() && *r != "main")
    {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role=? AND status IN ('STARTING','ACTIVE','WAITING_USER','SUBMITTED','ACCEPTED') ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id, role],
            )
        })? {
            if let Some(exec_id) = row["id"].as_str() {
                if state.real.is_alive(exec_id) {
                    state.db.write(|tx| {
                        tx.audit(task_id, Some(exec_id), Actor::user("user"), "message.routed", json!({ "targetRole": role, "chars": content.chars().count() }))?;
                        Ok(())
                    })?;
                    return send_prompt(state, exec_id, content);
                }
                // The named agent is no longer running; the main agent takes over.
            }
        }
        // The named agent has no execution yet; let the main agent handle and route it.
    }
    let main = latest_main(state, task_id)?;
    if state.real.is_alive(&main) {
        send_prompt(state, &main, content)
    } else {
        start_main(state, task_id, Some(content))
    }
}

pub fn on_checkpoint_answer(state: &AppState, task_id: &str) -> Result<()> {
    let text = latest_user_text(state, task_id).unwrap_or_else(|| {
        task_row(&state.db, task_id)
            .ok()
            .and_then(|t| t["goal"].as_str().map(ToString::to_string))
            .unwrap_or_default()
    });
    start_main(state, task_id, Some(&text))
}

/// A live ask_user call returns the answer itself. A lost waiter needs an
/// explicit, durable continuation to the original execution, not the task goal.
pub fn resume_answered_question(
    state: &AppState,
    task_id: &str,
    request: &Value,
    answer: &Value,
) -> Result<()> {
    let _guard = state
        .real
        .decision_resume_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let execution_id = request["execution_id"].as_str().unwrap_or("");
    let exec = execution_row(&state.db, execution_id)?;
    if task_row(&state.db, task_id)?["status"] != "ACTIVE"
        || exec["task_id"] != task_id
        || exec["generation"] != request["generation"]
        || !matches!(exec["status"].as_str(), Some("ACTIVE" | "UNKNOWN"))
    {
        return Ok(());
    }
    if stop_recovery_on_stale_contract(state, task_id, &exec)? {
        return Ok(());
    }
    let request_id = request["id"].as_str().unwrap_or("");
    let delivered: bool = state.db.read(|c| c.query_row(
        "SELECT EXISTS(SELECT 1 FROM audit_events WHERE task_id=? AND type='request.answer_delivered' AND json_extract(payload,'$.requestId')=?)",
        params![task_id,request_id], |r| r.get(0)))?;
    if delivered {
        return Ok(());
    }
    if let Some(process) = state.real.get(execution_id) {
        let exited = process
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()?
            .is_some();
        if exited {
            state.real.remove_if_current(execution_id, &process);
        }
    }
    let meta: Value = serde_json::from_str(request["meta"].as_str().unwrap_or("{}"))?;
    let alive = state.real.is_alive(execution_id);
    // Legacy synchronous ask_user calls stay live inside tool_ask_user waiting
    // for the DB row; async ask_user calls and recovery requests returned
    // immediately and must be delivered to the live execution via prompt/steer.
    let async_ask = meta["asyncAsk"] == true;
    if alive && meta["recoveryRequest"] != true && !async_ask {
        return Ok(());
    }
    let checkpoint = checkpoint_snapshot(state, task_id, execution_id)?;
    let reason = if meta["recoveryRequest"] == true {
        "【恢复请求已答复】仅恢复本执行及依赖它的下游，限定下一步工作和每次输出大小；复用已有证据、结论及草稿，不重新执行整项任务。"
    } else if async_ask {
        "【用户问题已答复】请根据用户答复继续推进相关工作，保留已有进度，不要重复提问。"
    } else {
        "【用户问题已答复，恢复中断的等待】原 af_ask_user 调用因进程中断已结束，不要重复提问。"
    };
    let contract_line = rebuild_contract_line(state, task_id, &exec);
    let prompt = format!(
        "{}\nrequestId: {}\n问题：{}\n用户答复：{}\n{}\n按此答复继续相关工作，保留已确认结论、已验收结果和章节草稿。其他未答问题仍保留，可继续独立工作。答复不是数值证据，也不自动授予超出其内容的业务权限。\n\n{}",
        reason, request_id, request["body"].as_str().unwrap_or(""), answer, contract_line, render_checkpoint(&checkpoint,12_000));
    if alive {
        send_prompt(state, execution_id, &prompt)?;
    } else {
        spawn_execution(state, task_id, execution_id, &prompt)?;
    }
    let delivery_mode = if async_ask {
        "async_continuation"
    } else {
        "restart_continuation"
    };
    state.db.write(|tx| {
        let meta:Value = serde_json::from_str(request["meta"].as_str().unwrap_or("{}"))?;
        if let Some(call_id) = meta["toolCallId"].as_str() {
            let completed = tx.tx.execute("UPDATE tool_calls SET state='COMPLETED',result=?,completed_at=?
                WHERE id=? AND task_id=? AND execution_id=? AND tool_name='af.ask_user' AND state='RUNNING'",
                params![json!({"requestId":request_id,"answer":answer,"status":"ANSWERED","delivery":delivery_mode}).to_string(),now(),call_id,task_id,execution_id])?;
            if completed > 0 {
                tx.audit(task_id,Some(execution_id),Actor::af(),"tool.completed",
                    json!({"toolCallId":call_id,"toolId":"af.ask_user","delivery":delivery_mode,"requestId":request_id}))?;
            }
        }
        tx.audit(task_id,Some(execution_id),Actor::af(),"request.answer_delivered",
            json!({"requestId":request_id,"mode":delivery_mode}))?;
        Ok(())
    })
}

/// Resume the answered dependency with its decision and durable work, rather
/// than replaying the original task. Other pending decisions remain pending.
pub fn resume_validation_decision(
    state: &AppState,
    task_id: &str,
    request: &Value,
    answer: &Value,
    meta: &Value,
) -> Result<()> {
    // API delivery and the supervisor may observe the same committed answer.
    // Serialize check/send/audit within this server process. A crash between
    // delivery and audit still requires the request ID in the recovery prompt.
    let _delivery_guard = state
        .real
        .decision_resume_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let task = task_row(&state.db, task_id)?;
    if matches!(task["status"].as_str(), Some("STOPPED" | "STOPPING")) {
        return Ok(());
    }
    let main = latest_main(state, task_id)?;
    let request_id = request["id"].as_str().unwrap_or("");
    let already_resumed: i64 = state.db.read(|conn| conn.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='report.decision_resumed' AND json_extract(payload,'$.requestId')=?",
        params![task_id, request_id], |row| row.get(0),
    ))?;
    if already_resumed > 0 {
        return Ok(());
    }
    let checkpoint = checkpoint_snapshot(state, task_id, &main)?;
    let prompt = format!(
        "【业务决定已答复】requestId: {}\n问题：{}\n用户决定：{}\n影响章节：{}\n问题明细：{}\n\n只修复本请求对应的问题和下游，复用已确认结论、已验收结果与章节草稿，不重新委派整项任务。其他尚未答复的请求继续保留；可以推进不依赖它们的工作。用户答复不是证据，不得据此捏造数值或跳过冻结的业务门禁。选择接受限制时只能保存受限研究结果，正式发布仍须满足原有要求。\n\n{}",
        request_id,
        request["body"].as_str().unwrap_or(""),
        answer,
        meta["affectedSections"],
        meta.get("issues").unwrap_or(&meta["issue"]),
        render_checkpoint(&checkpoint, 12_000),
    );
    // The answer can arrive before the terminated repair process's stdout
    // reader exits. Retire it now; its late exit must not remove the new one.
    if let Some(process) = state.real.get(&main) {
        let exited = process
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()?
            .is_some();
        if exited {
            state.real.remove_if_current(&main, &process);
        }
    }
    if state.real.is_alive(&main) {
        send_prompt(state, &main, &prompt)?;
    } else {
        spawn_execution(state, task_id, &main, &prompt)?;
    }
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(&main),
            Actor::af(),
            "report.decision_resumed",
            json!({
                "requestId": request_id,
                "affectedSections": meta["affectedSections"],
                "issueDigest": meta["issueDigest"],
                "mode": "local_repair",
            }),
        )?;
        Ok(())
    })
}

pub fn stop_task(state: &AppState, task_id: &str) {
    // Freeze the last visible tokens before terminating the process, including
    // runtimes whose descendants keep stdout open after the direct child exits.
    let _ = state.db.write_logged(|tx| {
        tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE task_id=? AND stream_state='streaming'", params![task_id])?;
        Ok(())
    });
    let ids = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT id FROM executions WHERE task_id=?",
                params![task_id],
            )
        })
        .unwrap_or_default();
    state.real.clear_task_host_failures(task_id);
    for row in ids {
        if let Some(id) = row["id"].as_str() {
            if let Some(process) = state.real.remove(id) {
                kill_and_reap(&process);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal tool API
// ---------------------------------------------------------------------------



