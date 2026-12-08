// Split from `real/execution.rs` by responsibility (F-16).
use super::*;

/// Follow the rebuild chain to a predecessor execution that was bound to the
/// same node/role and whose binding is still current. This is the only way an
/// execution with no binding of its own may recover its identity.

pub(crate) fn predecessor_binding(
    state: &AppState,
    task_id: &str,
    exec: &Value,
    current: &crate::task_contract::TaskSpec,
) -> Result<Option<(String, String)>> {
    let node_id = exec["plan_node_id"].as_str().unwrap_or("");
    let role = exec["role"].as_str().unwrap_or("");
    let mut cursor = exec["predecessor_execution_id"]
        .as_str()
        .map(str::to_string);
    let mut seen = std::collections::BTreeSet::new();
    while let Some(execution_id) = cursor {
        if !seen.insert(execution_id.clone()) || seen.len() > 8 {
            break;
        }
        let Some(row) = takeover_execution_row(&state.db.read_conn(), task_id, &execution_id)?
        else {
            break;
        };
        // Every hop must be the same node and role. A mismatch ends the chain:
        // a different role's binding is not this cargo's identity, and skipping
        // it would let an unrelated record authorize the rebuild.
        if row["plan_node_id"].as_str().unwrap_or("") != node_id
            || row["role"].as_str().unwrap_or("") != role
        {
            return Ok(None);
        }
        let contract = row["task_contract_id"].as_str().unwrap_or("");
        let digest = row["task_spec_digest"].as_str().unwrap_or("");
        if !contract.is_empty() || !digest.is_empty() {
            // A recorded binding must match the current contract. If it does
            // not, the chain is broken: do not reach further back past an
            // expired or different contract.
            let matches = if !contract.is_empty() {
                crate::task_contract::contract_is_current(current, contract, digest)
            } else {
                digest == current.standard_digest
            };
            return Ok(if matches {
                Some((contract.to_string(), digest.to_string()))
            } else {
                None
            });
        }
        cursor = row["predecessor_execution_id"].as_str().map(str::to_string);
    }
    Ok(None)
}

/// Durable half of a session rebuild: the new execution row with the inherited
/// contract identity. Shared with the rework re-dispatch entry so every path
/// binds the same contract. Separated so tests can verify the row without
/// spawning Pi.
pub(crate) fn create_respawn_execution(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    reason: &str,
    audit_type: &str,
) -> Result<String> {
    let exec = execution_row(&state.db, execution_id)?;
    if exec["task_id"].as_str() != Some(task_id) { bail!("恢复执行不属于本任务"); }
    let role = exec["role"].as_str().unwrap_or("").to_string();
    let node_id = exec["plan_node_id"].as_str().unwrap_or("").to_string();
    let generation: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COALESCE(MAX(generation),1)+1 FROM executions WHERE task_id=? AND role=?",
                params![task_id, role],
                |row| row.get(0),
            )
        })
        .unwrap_or(2);
    let allowed_tools = exec["allowed_tools"].as_str().unwrap_or("[]").to_string();
    let (contract_id, spec_digest, delivery_mode) =
        respawn_contract_binding(state, task_id, &exec)?;
    let new_execution = new_id("exec");
    let session_id = new_id("sess");
    let timestamp = now();
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO agent_sessions (id,task_id,role,pi_session_id,session_rel_dir,execution_id,created_at)
             VALUES (?,?,?,NULL,?,?,?)",
            params![session_id, task_id, role, format!("sessions/{session_id}"), new_execution, timestamp],
        )?;
        tx.tx.execute(
            "INSERT INTO executions
               (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,
                deadline,predecessor_execution_id,progress,allowed_tools,task_contract_id,task_spec_digest,delivery_mode,created_at,updated_at)
             VALUES (?,?,?,?,?, 'STARTING','IDLE','PRESENT',?,NULL,?,NULL,?,?,?,?,?,?)",
            params![
                new_execution,
                task_id,
                session_id,
                node_id,
                role,
                generation,
                execution_id,
                allowed_tools,
                contract_id,
                spec_digest,
                delivery_mode,
                timestamp,
                timestamp
            ],
        )?;
        if !node_id.is_empty() {
            // A rebuild may only re-bind the node when it is still this
            // execution's dispatch. Otherwise a stale predecessor would steal
            // the node from the execution that currently owns it.
            let current_owner: Option<String> = tx
                .tx
                .query_row(
                    "SELECT execution_id FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![task_id, node_id, task_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten();
            match current_owner.as_deref() {
                None => {}
                Some(owner) if owner == execution_id => {}
                Some(owner) => bail!(
                    "节点 {} 当前由执行 {} 负责；不能用 {} 的重建覆盖当前派发，请先处理该执行",
                    node_id,
                    owner,
                    execution_id
                ),
            }
            tx.tx.execute(
                "UPDATE plan_nodes SET execution_id=?, status='RUNNING', updated_at=?
                  WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![new_execution, timestamp, task_id, node_id, task_id],
            )?;
        }
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            audit_type,
            json!({
                "predecessor": execution_id,
                "newExecutionId": new_execution,
                "role": role,
                "planNodeId": node_id,
                "reason": reason,
                "contractId": contract_id,
                "standardDigest": spec_digest,
            }),
        )?;
        Ok(())
    })?;
    Ok(new_execution)
}

/// The contract identity a rebuilt session must keep answering. Recovery text
/// must name it so the model cannot silently continue under another version.
pub(crate) fn rebuild_contract_line(state: &AppState, task_id: &str, exec: &Value) -> String {
    let node_id = exec["plan_node_id"].as_str().unwrap_or("");
    if node_id.is_empty() {
        return String::new();
    }
    let current = {
        let conn = state.db.read_conn();
        current_spec_for_node(&conn, task_id, node_id)
    };
    let Ok(Some(spec)) = current else {
        return String::new();
    };
    format!(
        "\n本执行仍绑定节点 {node_id} 的冻结契约：契约 {}、标准摘要 {}、负责人 {}、执行方式 {}；提交与验收都按这一版本，不得换用其他版本。",
        spec.contract_id, spec.standard_digest, spec.assignee, spec.mode
    )
}

/// Rebuild a session from the durable checkpoint. This keeps the business task,
/// its requirement version, the plan and all accepted work; only the model
/// context is replaced. It is not a new business task.
pub(crate) fn rebuild_from_checkpoint(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    reason: &str,
) -> Result<Option<String>> {
    if !state.config.recovery.rebuild_sessions {
        return Ok(None);
    }
    let exec = execution_row(&state.db, execution_id)?;
    let role = exec["role"].as_str().unwrap_or("").to_string();
    if matches!(
        exec["status"].as_str().unwrap_or(""),
        "ACCEPTED" | "STOPPED" | "REWORK" | "RELEASED"
    ) {
        return Ok(None);
    }
    if !recovery_execution_is_current(state, task_id, &exec)?
        || stop_recovery_on_stale_contract(state, task_id, &exec)? {
        return Ok(None);
    }
    state.scenarios.for_task(task_id).map_err(|e| anyhow!(e.message))?;
    let checkpoint = save_checkpoint(state, task_id, execution_id, "rebuild")?;
    let summary = checkpoint["summary"].as_str().unwrap_or("").to_string();
    let hint = if role == "main" {
        "这是同一业务任务的会话重建（不是新任务）。请按计划继续：先看“未完成与下一步”，先完成下一项必要工具调用；已验收结果直接复用，不要重新规划或重做已验收部分。"
    } else {
        "这是同一业务任务的子执行重建（不是新任务）。请继续完成本节点，先执行下一项必要工具调用；已完成并保存的结论直接复用，完成后用 af_submit_result 提交。"
    };
    let contract_line = rebuild_contract_line(state, task_id, &exec);
    let mut prompt = format!(
        "【AF 会话重建】上一次会话因{}无法继续，AF 已从持久化状态重建上下文。\n{}{}\n\n{}",
        reason, hint, contract_line, summary
    );
    if crate::dispatch::submission_draft(&state.db.read_conn(), task_id, execution_id)?.is_some() {
        prompt.push_str("\n已保存上次因校验失败而未能通过的完整提交草稿。先用 af_context_read(section=submission_draft) 读取（按 read 续页），只修正报错指出的问题后重新 af_submit_result；不要重新研究、重新生成整份内容，也不要把它当作已通过。");
    }
    if let Some(process) = state.real.remove(execution_id) {
        kill_and_reap(&process);
    }
    if role == "main" {
        if let Ok(latest) = latest_main(state, task_id) {
            if latest != execution_id && state.real.is_alive(&latest) {
                return Ok(None);
            }
        }
        state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET status='UNKNOWN', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now(), execution_id],
            )?;
            tx.tx.execute(
                "UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'",
                params![execution_id],
            )?;
            Ok(())
        })?;
        crate::runtime::resume_main(state, task_id, &prompt)?;
        Ok(Some("main".into()))
    } else {
        state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET status='UNKNOWN', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now(), execution_id],
            )?;
            Ok(())
        })?;
        respawn_child(state, task_id, execution_id, &prompt, reason).map(Some)
    }
}

pub(crate) fn preserved_work(state: &AppState, task_id: &str) -> Value {
    let count = |sql: &str| -> i64 {
        state
            .db
            .read(|c| c.query_row(sql, params![task_id], |row| row.get(0)))
            .unwrap_or(0)
    };
    json!({
        "acceptedResults": count("SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state='ACCEPTED'"),
        "findings": count("SELECT COUNT(*) FROM findings WHERE task_id=? AND state='CONFIRMED'"),
        "reportSections": count("SELECT COUNT(*) FROM report_section_drafts WHERE task_id=?"),
        "doneNodes": count("SELECT COUNT(*) FROM plan_nodes WHERE task_id=? AND status='DONE'"),
    })
}

pub(crate) fn mark_recovery_blocked(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    role: &str,
    reason: &str,
    attempts: i64,
    strategies: &[String],
    budget: Option<&Value>,
) {
    let boundary = state
        .db
        .read(|conn| supervision_boundary(conn, task_id))
        .unwrap_or(0);
    let preserved = preserved_work(state, task_id);
    let request_id = new_id("req");
    let body = format!(
        "任务的自动恢复连续尝试后仍未产生新进展，需要选择下一步。已完成的分析和草稿均已保留，不需要重做整项任务。\n已保留：已验收结果 {} 个、已确认结论 {} 个、章节草稿 {} 段。\n可按已保存进度继续并缩小每次输出；若已调整模型配置，也可继续恢复。其他不依赖本项的工作可以继续。\n\n执行：{}\n原因：{}",
        preserved["acceptedResults"], preserved["findings"], preserved["reportSections"], role, reason);
    let created = state.db.write(|tx| {
        let existing = get_json(&tx.tx,
            "SELECT id FROM human_requests WHERE task_id=? AND execution_id=? AND status='PENDING'
             AND json_extract(meta,'$.recoveryRequest')=1 LIMIT 1", params![task_id,execution_id])?;
        if existing.is_some() { return Ok(false); }
        let exec = get_json(&tx.tx,"SELECT generation,status FROM executions WHERE task_id=? AND id=?",params![task_id,execution_id])?
            .ok_or_else(||anyhow!("recovery execution missing"))?;
        let task_status: String = tx.tx.query_row("SELECT status FROM tasks WHERE id=?",params![task_id],|r|r.get(0))?;
        if task_status != "ACTIVE" || !matches!(exec["status"].as_str(),Some("ACTIVE"|"UNKNOWN")) {
            return Ok(false);
        }
        // Reuse ordinary question delivery and its restart compensation. There
        // is no in-memory waiter for this system-created recovery request.
        let meta = json!({"askId":request_id,"recoveryRequest":true,"reason":reason,
            "preserved":preserved,"attempts":attempts,"strategies":strategies,"budget":budget});
        tx.tx.execute("INSERT INTO human_requests
            (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,meta,created_at)
            VALUES (?,?,?,?,'question','PENDING',?,?,?,'9999-12-31T23:59:59.999Z',?,?)",
            params![request_id,task_id,execution_id,exec["generation"].as_i64().unwrap_or(1),
                "任务恢复需要处理",body,json!(["从已保存进度继续，缩小每次输出","模型配置已调整，按已有进度继续"]).to_string(),meta.to_string(),now()])?;
        tx.tx.execute("UPDATE executions SET run_state='WAITING_USER',updated_at=? WHERE id=?",params![now(),execution_id])?;
        tx.audit(task_id,Some(execution_id),Actor::af(),"request.created",
            json!({"requestId":request_id,"kind":"question","title":"任务恢复需要处理"}))?;
        // Keep the existing audit type readable by historical clients, but the
        // actual state is a visible answerable handoff, never RECOVERY_BLOCKED.
        tx.audit(task_id,Some(execution_id),Actor::af(),"recovery.blocked",
            json!({"requestId":request_id,"reason":reason,"role":role,"attempts":attempts,
                "strategies":strategies,"budget":budget,"preserved":preserved,"next":"答复恢复请求后从已有进度继续"}))?;
        Ok(true)
    });
    match created {
        Ok(false) => return,
        Err(error) => {
            // No request means no waiting state or completed handoff marker.
            // The supervisor must retry creation instead of silently stopping.
            tracing::error!(task_id, execution_id, %error, "recovery handoff creation failed; remains retryable");
            return;
        }
        Ok(true) => {}
    }
    record_recovery_operation(
        state,
        task_id,
        execution_id,
        "recovery",
        boundary,
        "handoff",
        "WAITING_USER",
        attempts,
        reason,
        json!({"requestId":request_id,"strategies":strategies,"budget":budget}),
    );
    if role != "main" {
        if let Ok(main) = latest_main(state, task_id) {
            let _ = send_prompt(state,&main,
                &format!("【AF 恢复已交接】{role}（executionId: {execution_id}）恢复未取得进展，已创建可回答请求 {request_id}。已有成果保留；继续不依赖本项的工作，可复用已保存结论。不要因本项等待而重做整项任务。"));
        }
    }
}
