// Split from `real/execution.rs` by responsibility (F-16).
use super::*;

pub(crate) fn recovery_prompt(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    role: &str,
    strategy: &str,
    attempt: i64,
    truncation: Option<&Value>,
    review_lines: &[String],
    open_nodes: &[String],
) -> String {
    let summary = save_checkpoint(state, task_id, execution_id, "recovery")
        .ok()
        .and_then(|checkpoint| checkpoint["summary"].as_str().map(ToString::to_string))
        .unwrap_or_default();
    let truncation_hint = truncation
        .map(|event| {
            let payload = event["payload"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .unwrap_or_else(|| json!({}));
            format!(
                "上一次模型请求的输出预算被压缩到 {} token（配置输出上限 {}，输入 {}，原因：{}）。",
                payload["outputTokens"].as_i64().unwrap_or(0),
                payload["configuredMaxTokens"].as_i64().unwrap_or(0),
                payload["inputEstimate"]
                    .as_i64()
                    .unwrap_or(payload["inputTokens"].as_i64().unwrap_or(0)),
                payload["reason"].as_str().unwrap_or("模型输出达到长度上限"),
            )
        })
        .unwrap_or_default();
    let mut prompt = format!(
        "【AF 自动恢复】{}{} 本轮采用“{strategy}”策略（第 {attempt} 次恢复，真实进展按新证据/新结论/新草稿计算）。\n\n{summary}",
        truncation_hint,
        if role == "main" { "主执行" } else { "子执行" },
    );
    if role == "main" {
        if let Ok(ids) = goal_completion::unconsumed_results(state, task_id) {
            if !ids.is_empty() {
                prompt.push_str(&format!(
                    "\n当前用户目标尚未交付的已验收结果：{}。请复用这些结果，按用户需要答复、计算、核对或交付操作结果；仅用户要求文档时才生成文档。\n",
                    ids.join("、")
                ));
            }
        }
    }
    if !review_lines.is_empty() {
        prompt.push_str(&format!(
            "\n待验收子结果（必须用 af_context_read(resultId=...) 实质核查后 af_review_result，不能把提醒当作已验收）：\n{}\n",
            review_lines.join("\n")
        ));
    }
    if !open_nodes.is_empty() {
        prompt.push_str(&format!(
            "\n计划中仍开放的节点：\n{}\n",
            open_nodes.join("\n")
        ));
    }
    prompt.push_str(
        "\n请只执行下一项必要工具调用后继续推进；不要重复已成功的工具调用，不要重做已验收结论，不要一次性扩大范围。按当前用户问题及其冻结验收标准检查剩余工作；答案、计算、材料核对、操作回执均可完成相应目标。只在用户需要文档时走文档流程，不因没有报告文件而继续执行。",
    );
    prompt
}

pub(crate) fn send_prompt_guarded(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    text: &str,
    reason: &str,
) -> Result<bool> {
    if let Some(pressure) = budget_pressure(state, execution_id) {
        if request_runtime_compaction(
            state,
            task_id,
            execution_id,
            pressure["reason"].as_str().unwrap_or(reason),
        )? {
            return Ok(false);
        }
    }
    send_prompt(state, execution_id, text)?;
    Ok(true)
}

/// Durable recovery state. One row per execution/kind/window survives restarts
/// so a duplicated or late trigger cannot start a second recovery action.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_recovery_operation(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    kind: &str,
    trigger_seq: i64,
    strategy: &str,
    op_state: &str,
    attempt: i64,
    reason: &str,
    detail: Value,
) {
    let _ = state.db.write_logged(|tx| {
        tx.tx.execute(
            "INSERT INTO recovery_operations
               (id,task_id,execution_id,kind,trigger_seq,strategy,state,attempt,reason,detail,created_at,updated_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(task_id,execution_id,kind,trigger_seq) DO UPDATE SET
               strategy=excluded.strategy, state=excluded.state, attempt=excluded.attempt,
               reason=excluded.reason, detail=excluded.detail, updated_at=excluded.updated_at",
            params![
                new_id("rec"),
                task_id,
                execution_id,
                kind,
                trigger_seq,
                strategy,
                op_state,
                attempt,
                reason,
                detail.to_string(),
                now(),
                now()
            ],
        )?;
        Ok(())
    });
}

/// Stop recovery when the node's contract was superseded. Recovery may not copy
/// an old contract forward: the work has to be re-planned and re-dispatched.
/// Returns true when the execution was stopped for this reason.
pub(crate) fn stop_recovery_on_stale_contract(
    state: &AppState,
    task_id: &str,
    execution: &Value,
) -> Result<bool> {
    let execution_id = execution["id"].as_str().unwrap_or("");
    let node_id = execution["plan_node_id"].as_str().unwrap_or("");
    let bound_contract = execution["task_contract_id"].as_str().unwrap_or("");
    let bound_digest = execution["task_spec_digest"].as_str().unwrap_or("");
    if node_id.is_empty() {
        return Ok(false);
    }
    let current = {
        let conn = state.db.read_conn();
        // Legacy tasks predate itemized contracts: their recovery keeps the old
        // behaviour and is never blocked by this check.
        if task_contract_flow(&conn, task_id)? == "legacy" {
            return Ok(false);
        }
        current_spec_for_node(&conn, task_id, node_id)?
    };
    let stale = match &current {
        Some(current) => {
            if !bound_contract.is_empty() {
                !crate::task_contract::contract_is_current(current, bound_contract, bound_digest)
            } else if !bound_digest.is_empty() {
                // A digest-only record must match the contract it claims.
                bound_digest != current.standard_digest
            } else {
                // No binding at all: only a verifiable predecessor may restore
                // the work identity; guessing from the node id is not allowed.
                predecessor_binding(state, task_id, execution, current)?.is_none()
            }
        }
        None => true,
    };
    if !stale {
        return Ok(false);
    }
    let current_contract = current
        .as_ref()
        .map(|c| c.contract_id.clone())
        .unwrap_or_default();
    let notify = state.db.write(|tx| {
        let changed = tx.tx.execute(
            "UPDATE executions SET status='STOPPED', run_state='IDLE', cleanup_state='RELEASED', updated_at=?
              WHERE id=? AND status NOT IN ('STOPPED','ACCEPTED','REWORK','RELEASED','BLOCKED')",
            params![now(), execution_id],
        )?;
        if changed == 0 {
            // Recovery may race or be retried after the execution was already
            // stopped. Do not append another notification event for that row.
            return Ok(false);
        }
        let already_notified: i64 = tx.tx.query_row(
            "SELECT COUNT(*) FROM audit_events
              WHERE task_id=? AND type='execution.recovery_blocked_contract'
                AND json_extract(payload,'$.nodeId')=?
                AND json_extract(payload,'$.boundContractId')=?
                AND COALESCE(json_extract(payload,'$.currentContractId'),'')=?",
            params![task_id, node_id, bound_contract, current_contract],
            |row| row.get(0),
        )?;
        let notify_main = already_notified == 0;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "execution.recovery_blocked_contract",
            json!({
                "nodeId": node_id,
                "role": execution["role"],
                "boundContractId": bound_contract,
                "boundDigest": bound_digest,
                "currentContractId": if current_contract.is_empty() { Value::Null } else { json!(current_contract) },
                "action": if notify_main { "stopped; replan required" } else { "stopped; duplicate notification suppressed" },
                "notifyMain": notify_main,
            }),
        )?;
        Ok(notify_main)
    })?;
    if notify {
        if let Ok(main) = latest_main(state, task_id) {
            let _ = send_prompt(
                state,
                &main,
                &format!(
                    "【AF】节点 {} 的契约已失效或无法确认（记录契约 {}），恢复已停止；旧执行不能再提交或验收。请重新规划该节点并按当前标准派发。",
                    node_id,
                    if bound_contract.is_empty() { "无" } else { bound_contract }
                ),
            );
        }
    }
    Ok(true)
}

/// Historical executions must never reclaim work already handed to a successor.
/// A null node owner is allowed: process-exit recovery can clear that binding.
pub(crate) fn recovery_execution_is_current(state: &AppState, task_id: &str, exec: &Value) -> Result<bool> {
    let execution_id = exec["id"].as_str().unwrap_or("");
    if exec["role"].as_str() == Some("main") {
        return Ok(latest_main(state, task_id)? == execution_id);
    }
    state.db.read(|conn| {
        let superseded: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND predecessor_execution_id=?)
             OR EXISTS(SELECT 1 FROM plan_nodes WHERE task_id=?
                 AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND node_id=?
                 AND execution_id IS NOT NULL AND execution_id<>?)",
            params![task_id, execution_id, task_id, task_id,
                exec["plan_node_id"].as_str().unwrap_or(""), execution_id],
            |row| row.get(0),
        )?;
        Ok(!superseded)
    }).map_err(Into::into)
}

/// Unified recovery for mains and children. Role only changes the prompt and
/// where the result flows; the control loop is identical.
pub(crate) fn recover_execution_if_needed(state: &AppState, task_id: &str, execution_id: &str) {
    // Old servers could leave a partly revised report at the previous report's
    // REVIEWING boundary. Restore only persisted draft work, never old plan work.
    let legacy_report = task_delivery_flow(state, task_id).is_ok_and(|flow| flow.0 == "legacy");
    let _ = state.db.write_logged(|tx| {
        if legacy_report && report_validation::activate_revision(&tx.tx, task_id)? {
            tx.audit(
                task_id,
                Some(execution_id),
                Actor::af(),
                "report.revision_resumed",
                json!({"reason":"当前需求仍有未发布的章节草稿；继续修订，保留已发布版本"}),
            )?;
        }
        Ok(())
    });
    let Ok(Some(task)) = state.db.read(|c| {
        get_json(
            c,
            "SELECT status, plan_version, requirement_version, kind FROM tasks WHERE id=?",
            params![task_id],
        )
    }) else {
        return;
    };
    // REVIEWING without revision drafts means publication has finished and the next decision belongs
    // to the user. Legacy reports lack acceptedResultIds; that absence must
    // not turn their previously accepted results into automatic rework.
    if task["status"] != "ACTIVE" {
        return;
    }
    let Ok(exec) = execution_row(&state.db, execution_id) else {
        return;
    };
    if !recovery_execution_is_current(state, task_id, &exec).unwrap_or(false) {
        return;
    }
    if let Ok(true) = stop_recovery_on_stale_contract(state, task_id, &exec) {
        return;
    }
    let role = exec["role"].as_str().unwrap_or("main").to_string();
    let status = exec["status"].as_str().unwrap_or("");
    let run_state = exec["run_state"].as_str().unwrap_or("");
    if matches!(
        status,
        "ACCEPTED" | "STOPPED" | "REWORK" | "BLOCKED" | "SUBMITTED" | "RELEASED"
    ) {
        return;
    }
    // An ordinary ask_user waiter is in memory. After a restart its answer is
    // durable but the waiter no longer exists; deliver it before stall logic,
    // even if an unrelated question is still pending.
    let unanswered_delivery = state.db.read(|conn| {
        get_json(
            conn,
            "SELECT r.* FROM human_requests r WHERE r.task_id=? AND r.execution_id=?
         AND r.generation=? AND r.status='ANSWERED' AND json_extract(r.meta,'$.askId')=r.id
         AND NOT EXISTS (SELECT 1 FROM audit_events a WHERE a.task_id=r.task_id
             AND a.type='request.answer_delivered' AND json_extract(a.payload,'$.requestId')=r.id)
         ORDER BY r.answered_at,r.rowid LIMIT 1",
            params![
                task_id,
                execution_id,
                exec["generation"].as_i64().unwrap_or(1)
            ],
        )
    });
    if let Ok(Some(request)) = unanswered_delivery {
        if let Ok(answer) = serde_json::from_str(request["answer"].as_str().unwrap_or("{}")) {
            if let Err(error) = resume_answered_question(state, task_id, &request, &answer) {
                tracing::warn!(task_id, request_id=?request["id"], %error, "question answer delivery remains pending");
            }
        }
        return;
    }
    if role == "main" {
        // The answer commits before process delivery. Recover that gap after a
        // crash or spawn failure, even when another request is still pending.
        let outstanding = state.db.read(|conn| get_json(conn,
            "SELECT r.* FROM human_requests r WHERE r.task_id=? AND r.status='ANSWERED'
             AND json_extract(r.meta,'$.validationDecision')=1
             AND NOT EXISTS (SELECT 1 FROM audit_events a WHERE a.task_id=r.task_id
                 AND a.type='report.decision_resumed' AND json_extract(a.payload,'$.requestId')=r.id)
             ORDER BY r.answered_at,r.rowid LIMIT 1", params![task_id],
        ));
        if let Ok(Some(request)) = outstanding {
            let answer = serde_json::from_str(request["answer"].as_str().unwrap_or("{}"));
            let meta = serde_json::from_str(request["meta"].as_str().unwrap_or("{}"));
            if let (Ok(answer), Ok(meta)) = (answer, meta) {
                if let Err(error) =
                    resume_validation_decision(state, task_id, &request, &answer, &meta)
                {
                    tracing::warn!(task_id, request_id = ?request["id"], %error, "decision delivery remains pending for supervisor retry");
                }
            }
            return;
        }
    }
    if run_state == "RUNNING" && state.real.is_alive(execution_id) {
        // A long reasoning turn is real work, not a stall. A RUNNING record
        // without a live process (lost child, restart edge case) is recovered.
        return;
    }
    if role == "main" && !legacy_report {
        // Reconcile persisted old-server ACTIVE states before deciding to wake
        // a coordinator. Revalidation uses the current request, not all history.
        // Emit a status-reconciled audit event whenever status transitions so
        // live SSE subscribers immediately refresh out of the "stop" state.
        let reconciled = state.db.write(|tx| {
            let before: String = tx.tx.query_row(
                "SELECT status FROM tasks WHERE id=?",
                params![task_id],
                |r| r.get(0),
            )?;
            revalidate_task_deliveries(&tx.tx, task_id)?;
            let after: String = tx.tx.query_row(
                "SELECT status FROM tasks WHERE id=?",
                params![task_id],
                |r| r.get(0),
            )?;
            if after != before {
                tx.audit(
                    task_id,
                    Some(execution_id),
                    Actor::af(),
                    "task.status_reconciled",
                    json!({ "from": before, "to": after }),
                )?;
            }
            Ok(after)
        });
        if reconciled.is_ok_and(|status| status != "ACTIVE") { return; }
    }
    if report_validation::retry_blocked(state, task_id, execution_id).unwrap_or(true) {
        return;
    }
    // A child that already handed in a result is waiting for review, not
    // stalled; nudging it would duplicate work.
    if role != "main" {
        let submitted: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM execution_results WHERE execution_id=? AND review_state IN ('PENDING','ACCEPTED')",
                    params![execution_id],
                    |row| row.get(0),
                )
            })
            .unwrap_or(0);
        if submitted > 0 {
            return;
        }
    }
    // Blocking human decisions always win over automatic recovery; advisory
    // questions let main keep reviewing and dispatching independent work.
    let pending_human: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND (?='main' OR execution_id=?) AND COALESCE(json_extract(meta,'$.blocking'),'task')<>'advisory'",
                params![task_id, role, execution_id],
                |row| row.get(0),
            )
        })
        .unwrap_or(0);
    if pending_human > 0 {
        return;
    }
    if role == "main" {
        let identity = ExecIdentity {
            task_id: task_id.into(),
            execution_id: execution_id.into(),
            role: "main".into(),
            generation: exec["generation"].as_i64().unwrap_or(1),
        };
        if legacy_report && report_validation::compensate(state, &identity).unwrap_or(false) {
            return;
        }
        // Compensation can itself reach the validation retry limit. Do not
        // immediately bypass that block with a model recovery in this tick.
        if report_validation::retry_blocked(state, task_id, execution_id).unwrap_or(true) {
            return;
        }
    }
    let plan_version = task["plan_version"].as_i64().unwrap_or(0);
    let node = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT node_id, title, status FROM plan_nodes WHERE task_id=? AND plan_version=? AND execution_id=? LIMIT 1",
                params![task_id, plan_version, execution_id],
            )
        })
        .ok()
        .flatten();
    let pending_reviews: Vec<String> = state
        .db
        .read(|c| {
            let mut stmt = c.prepare(
            "SELECT r.id, e.role FROM execution_results r JOIN executions e ON e.id=r.execution_id
              WHERE r.task_id=? AND r.review_state='PENDING' AND (e.plan_node_id IS NULL OR EXISTS(SELECT 1 FROM plan_nodes n JOIN tasks t ON t.id=n.task_id AND t.plan_version=n.plan_version WHERE n.task_id=r.task_id AND n.node_id=e.plan_node_id AND n.execution_id=e.id AND n.status NOT IN ('CANCELLED','STALE'))) ORDER BY r.created_at, r.rowid",
        )?;
            let rows = stmt
                .query_map(params![task_id], |row| {
                    Ok(format!(
                        "- resultId: {} · {}",
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default();
    let actionable_nodes: Vec<Value> = if role == "main" {
        state
            .db
            .read(|c| {
                let mut stmt = c.prepare(
                    "SELECT node_id, title, status, deps FROM plan_nodes
                      WHERE task_id=? AND plan_version=?
                        AND status NOT IN ('DONE','CANCELLED','STALE')
                        AND (assignee='main' OR (status='PENDING' AND execution_id IS NULL))",
                )?;
                let rows = stmt
                    .query_map(params![task_id, plan_version], |row| {
                        Ok(json!({
                            "nodeId": row.get::<_, String>(0)?,
                            "title": row.get::<_, String>(1)?,
                            "status": row.get::<_, String>(2)?,
                            "deps": row.get::<_, String>(3)?,
                        }))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let all_nodes: Vec<Value> = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT node_id, status, assignee FROM plan_nodes WHERE task_id=? AND plan_version=?",
                params![task_id, plan_version],
            )
        })
        .unwrap_or_default();
    let node_done = |node_id: &str| {
        all_nodes.iter().any(|candidate| {
            candidate["node_id"].as_str() == Some(node_id)
                && matches!(
                    candidate["status"].as_str().unwrap_or(""),
                    "DONE" | "CANCELLED" | "STALE"
                )
        })
    };
    // Main must also dispatch ready, unassigned specialist nodes. Already
    // running specialists and nodes with unfinished dependencies need no nudge.
    let ready_nodes: Vec<String> = actionable_nodes
        .iter()
        .filter(|node| {
            let deps: Vec<String> =
                serde_json::from_str(node["deps"].as_str().unwrap_or("[]")).unwrap_or_default();
            deps.iter().all(|dep| node_done(dep))
        })
        .map(|node| {
            format!(
                "- {} · {} · {}",
                node["nodeId"].as_str().unwrap_or(""),
                node["title"].as_str().unwrap_or(""),
                node["status"].as_str().unwrap_or("")
            )
        })
        .collect();
    let unconsumed = if role == "main" {
        goal_completion::unconsumed_results(state, task_id).unwrap_or_default()
    } else {
        Vec::new()
    };
    // Accepted intermediate results remain unconsumed until publication. They
    // are not stalled main work while specialists (or their dependencies) are
    // still open. Reviews and ready dispatches remain immediately actionable.
    let specialists_open = all_nodes.iter().any(|node| {
        node["assignee"] != "main"
            && !matches!(node["status"].as_str().unwrap_or(""), "DONE" | "CANCELLED" | "STALE")
    });
    let has_work = if role == "main" {
        !ready_nodes.is_empty()
            || !pending_reviews.is_empty()
            || pending_current_coordination(state, task_id).is_ok_and(|requests| !requests.is_empty())
            || (!specialists_open && (!unconsumed.is_empty()
            || (legacy_report && state
                .db
                .read(|c| report_validation::has_drafts(c, task_id))
                .unwrap_or(false))))
    } else {
        node.as_ref()
            .map(|node| {
                !matches!(
                    node["status"].as_str().unwrap_or(""),
                    "DONE" | "CANCELLED" | "STALE"
                )
            })
            .unwrap_or(false)
    };
    if !has_work {
        return;
    }
    if compaction_in_flight(&state.db, task_id, execution_id) {
        return;
    }
    let boundary = state
        .db
        .read(|conn| supervision_boundary(conn, task_id))
        .unwrap_or(0);
    let progress = progress_seq(&state.db, task_id, execution_id);
    let lower = boundary.max(progress);
    let (attempts, last_attempt) = recovery_attempts(&state.db, task_id, execution_id, lower);
    let truncation = latest_truncation(&state.db, task_id, execution_id, lower);
    let compaction_failed = latest_event(&state.db, task_id, execution_id, "'compaction.failed'")
        .filter(|event| event["seq"].as_i64().unwrap_or(0) > lower);
    let alive = state.real.is_alive(execution_id);
    let strategies: Vec<String> = vec![
        "继续执行（限定下一步）".into(),
        "压缩上下文后继续".into(),
        "从持久化检查点重建会话".into(),
    ];
    let max_attempts = i64::from(state.config.recovery.max_stalled_attempts).max(1);
    let hard_cap = i64::from(state.config.recovery.max_recovery_attempts).max(max_attempts);
    if attempts >= max_attempts || attempts >= hard_cap {
        let reason = truncation
            .as_ref()
            .map(|event| {
                let payload = event["payload"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or_else(|| json!({}));
                format!(
                    "连续 {} 次恢复没有产生新证据或新结论（最近一次输出 {} token，输入 {}）",
                    attempts,
                    payload["outputTokens"].as_i64().unwrap_or(0),
                    payload["inputTokens"].as_i64().unwrap_or(0),
                )
            })
            .unwrap_or_else(|| format!("连续 {attempts} 次自动恢复没有产生新进展"));
        mark_recovery_blocked(
            state,
            task_id,
            execution_id,
            &role,
            &reason,
            attempts,
            &strategies,
            budget_pressure(state, execution_id).as_ref(),
        );
        return;
    }
    if let Some(at) = last_attempt.as_deref() {
        let compaction_just_finished =
            latest_event(&state.db, task_id, execution_id, "'compaction.completed'")
                .map(|event| event["occurred_at"].as_str().unwrap_or("") > at)
                .unwrap_or(false);
        if now_seconds_since(at) < state.config.recovery.retry_backoff_seconds as i64
            && !compaction_just_finished
        {
            return;
        }
    }
    // Cheap revalidation right before acting: a stop, a new human request or a
    // new requirement version must win over a recovery decided a moment ago.
    let (task_status, pending_now, boundary_now): (String, i64, i64) = state
        .db
        .read(|c| {
            Ok((
                c.query_row(
                    "SELECT status FROM tasks WHERE id=?",
                    params![task_id],
                    |row| row.get(0),
                )?,
                c.query_row(
                    "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND (?='main' OR execution_id=?) AND COALESCE(json_extract(meta,'$.blocking'),'task')<>'advisory'",
                    params![task_id, role, execution_id],
                    |row| row.get(0),
                )?,
                supervision_boundary(c, task_id)?,
            ))
        })
        .unwrap_or((String::new(), 1, boundary));
    if !matches!(task_status.as_str(), "ACTIVE" | "REVIEWING")
        || pending_now > 0
        || boundary_now > boundary
    {
        return;
    }
    let strategy = if !alive {
        "rebuild"
    } else if attempts == 0 {
        "nudge"
    } else if attempts == 1 && compaction_failed.is_none() {
        "compact"
    } else {
        "rebuild"
    };
    let truncation_reason = truncation
        .as_ref()
        .map(|_| "模型输出达到长度上限")
        .unwrap_or("执行停顿");
    record_recovery_operation(
        state,
        task_id,
        execution_id,
        "recovery",
        boundary,
        strategy,
        "RUNNING",
        attempts + 1,
        truncation_reason,
        json!({
            "budget": budget_pressure(state, execution_id),
            "truncated": truncation.is_some(),
            "compactionFailed": compaction_failed.is_some(),
            "openNodes": ready_nodes,
            "pendingReviews": pending_reviews,
        }),
    );
    let action = match strategy {
        "nudge" => {
            let prompt = recovery_prompt(
                state,
                task_id,
                execution_id,
                &role,
                "nudge",
                attempts + 1,
                truncation.as_ref(),
                &pending_reviews,
                &ready_nodes,
            );
            match send_prompt_guarded(state, task_id, execution_id, &prompt, truncation_reason) {
                Ok(true) => "nudge",
                Ok(false) => "compact",
                Err(error) => {
                    tracing::warn!(execution = execution_id, %error, "recovery prompt failed");
                    return;
                }
            }
        }
        "compact" => {
            match request_runtime_compaction(state, task_id, execution_id, truncation_reason) {
                Ok(true) => "compact",
                Ok(false) => "rebuild",
                Err(error) => {
                    tracing::warn!(execution = execution_id, %error, "compaction request failed");
                    return;
                }
            }
        }
        _ => "rebuild",
    };
    if action == "rebuild" {
        match rebuild_from_checkpoint(state, task_id, execution_id, truncation_reason) {
            Ok(Some(_)) => {}
            Ok(None) => {
                mark_recovery_blocked(
                    state,
                    task_id,
                    execution_id,
                    &role,
                    "会话重建不可用或已存在更新的执行",
                    attempts,
                    &strategies,
                    budget_pressure(state, execution_id).as_ref(),
                );
                return;
            }
            Err(error) => {
                tracing::warn!(execution = execution_id, %error, "session rebuild failed");
                mark_recovery_blocked(
                    state,
                    task_id,
                    execution_id,
                    &role,
                    &format!("会话重建失败：{error}"),
                    attempts,
                    &strategies,
                    budget_pressure(state, execution_id).as_ref(),
                );
                return;
            }
        }
    }
    // Compaction requests and session rebuilds already wrote their own audit
    // event; recording a nudge as well would double-count the same attempt.
    if action != "nudge" {
        record_recovery_operation(
            state,
            task_id,
            execution_id,
            "recovery",
            boundary,
            action,
            if action == "compact" {
                "COMPACTING"
            } else {
                "REBUILT"
            },
            attempts + 1,
            truncation_reason,
            json!({ "budget": budget_pressure(state, execution_id) }),
        );
        return;
    }
    let event_type = if role == "main" {
        "main.nudged"
    } else {
        "recovery.continued"
    };
    // Read the budget before opening the write transaction: the database lock is
    // not re-entrant.
    let budget = budget_pressure(state, execution_id);
    let _ = state.db.write_logged(|tx| {
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            event_type,
            json!({
                "attempt": attempts + 1,
                "strategy": action,
                "role": role,
                "truncated": truncation.is_some(),
                "openNodes": ready_nodes,
                "pendingReviews": pending_reviews,
                "budget": budget,
                "compactionFailed": compaction_failed.is_some(),
            }),
        )?;
        Ok(())
    });
}
