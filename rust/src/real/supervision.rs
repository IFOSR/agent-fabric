use super::*;

pub(crate) fn case_budget_reached(
    created_at: &str,
    budget_seconds: u64,
    now_time: chrono::DateTime<chrono::Utc>,
) -> bool {
    if budget_seconds == 0 {
        return false;
    }
    let Ok(created) = chrono::DateTime::parse_from_rfc3339(created_at) else {
        return false;
    };
    let elapsed = now_time
        .signed_duration_since(created.with_timezone(&chrono::Utc))
        .num_seconds();
    elapsed >= budget_seconds as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BudgetDecision {
    None,
    Pending,
    Continue,
    Stop,
}

pub(crate) fn budget_decision_from_answer(answer: &Value) -> BudgetDecision {
    let text = answer
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            answer
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            answer
                .get("decision")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            answer
                .get("selected")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return BudgetDecision::Stop;
    }
    if text == "stop" || text.contains("停止") || text.contains("停止并保留") {
        BudgetDecision::Stop
    } else if text == "continue" || text.contains("继续") || text.contains("接受超出预算") {
        BudgetDecision::Continue
    } else {
        // An unrecognized decision must not silently authorize more spending.
        BudgetDecision::Stop
    }
}

pub(crate) fn case_budget_decision(state: &AppState, task_id: &str) -> BudgetDecision {
    let rows = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT status,answer FROM human_requests
                  WHERE task_id=? AND json_extract(meta,'$.caseBudgetRequest')=1
                  ORDER BY created_at DESC, rowid DESC",
                params![task_id],
            )
        })
        .unwrap_or_default();
    for row in rows {
        match row["status"].as_str() {
            Some("PENDING") => return BudgetDecision::Pending,
            Some("ANSWERED") => {
                let answer = row["answer"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or_else(|| row["answer"].clone());
                return budget_decision_from_answer(&answer);
            }
            _ => continue,
        }
    }
    BudgetDecision::None
}

/// A budget request must actually pause work, not only stop the supervisor.
/// Kill live processes and return active executions to IDLE so they are not
/// nudged while the decision is pending; an explicit continue lets the normal
/// supervisor recover them from their durable checkpoints.
pub(crate) fn quiesce_task_for_budget(state: &AppState, task_id: &str) -> bool {
    stop_task(state, task_id);
    let rows = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND status IN ('STARTING','ACTIVE','UNKNOWN') AND run_state<>'IDLE'",
                params![task_id],
            )
        })
        .unwrap_or_default();
    if rows.is_empty() {
        return false;
    }
    let _ = state.db.write_logged(|tx| {
        for row in &rows {
            let eid = row["id"].as_str().unwrap_or("");
            tx.tx.execute(
                "UPDATE executions SET run_state='IDLE', updated_at=? WHERE id=? AND status IN ('STARTING','ACTIVE','UNKNOWN')",
                params![now(), eid],
            )?;
            tx.audit(
                task_id,
                Some(eid),
                Actor::af(),
                "execution.budget_quiesced",
                json!({"reason":"case budget decision pending"}),
            )?;
        }
        Ok(())
    });
    true
}

/// Materialize the frozen case budget as one visible handoff request. A pending
/// request stops further automatic recovery for the task. An explicit stop
/// becomes a durable task stop; only an explicit continue may lift the gate.
fn enforce_case_budget(state: &AppState, task_id: &str, created_at: &str) -> bool {
    let budget = state.config.recovery.case_budget_seconds;
    if !case_budget_reached(created_at, budget, chrono::Utc::now()) {
        return false;
    }
    match case_budget_decision(state, task_id) {
        BudgetDecision::Stop => {
            let stopped = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT status FROM tasks WHERE id=?",
                        params![task_id],
                        |row| row.get::<_, String>(0),
                    )
                })
                .map(|status| status == "STOPPED" || status == "STOPPING")
                .unwrap_or(false);
            if !stopped {
                let _ = crate::runtime::mark_stopped(state, task_id);
            }
            return true;
        }
        BudgetDecision::Continue => return false,
        BudgetDecision::Pending => {
            let _ = quiesce_task_for_budget(state, task_id);
            return true;
        }
        BudgetDecision::None => {}
    }
    let Ok(main) = latest_main(state, task_id) else {
        return false;
    };
    if main.is_empty() {
        return false;
    }
    let preserved = preserved_work(state, task_id);
    let request_id = new_id("req");
    let elapsed_minutes = budget / 60;
    let body = format!(
        "任务已达到运行前设定的案例预算（{} 分钟）。自动恢复已暂停，已完成的成果均保留。\n已保留：已验收结果 {} 个、已确认结论 {} 个、章节草稿 {} 段。\n请明确选择：继续执行（接受超出预算）或停止并保留当前成果。",
        elapsed_minutes,
        preserved["acceptedResults"],
        preserved["findings"],
        preserved["reportSections"]
    );
    let created = state.db.write(|tx| {
        let status: String = tx.tx.query_row(
            "SELECT status FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        if status != "ACTIVE" {
            return Ok(false);
        }
        let existing: Option<String> = tx.tx.query_row(
            "SELECT id FROM human_requests
              WHERE task_id=? AND status='PENDING'
                AND json_extract(meta,'$.caseBudgetRequest')=1 LIMIT 1",
            params![task_id],
            |row| row.get(0),
        ).optional()?;
        if existing.is_some() {
            return Ok(false);
        }
        let exec = get_json(
            &tx.tx,
            "SELECT generation,status FROM executions WHERE task_id=? AND id=?",
            params![task_id, main],
        )?
        .ok_or_else(|| anyhow!("case budget main execution missing"))?;
        if !matches!(exec["status"].as_str(), Some("ACTIVE") | Some("UNKNOWN")) {
            return Ok(false);
        }
        let meta = json!({
            "askId": request_id,
            "caseBudgetRequest": true,
            "budgetSeconds": budget,
            "reason": "case_budget_reached",
            "preserved": preserved,
        });
        tx.tx.execute(
            "INSERT INTO human_requests
                (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,meta,created_at)
             VALUES (?,?,?,?,'question','PENDING',?,?,?,'9999-12-31T23:59:59.999Z',?,?)",
            params![
                request_id,
                task_id,
                main,
                exec["generation"].as_i64().unwrap_or(1),
                "任务已达到案例预算",
                body,
                json!([
                    {"label": "继续执行（接受超出预算）", "value": "continue"},
                    {"label": "停止并保留当前成果", "value": "stop"}
                ]).to_string(),
                meta.to_string(),
                now()
            ],
        )?;
        tx.tx.execute(
            "UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?",
            params![now(), main],
        )?;
        tx.audit(
            task_id,
            Some(&main),
            Actor::af(),
            "task.budget_blocked",
            json!({
                "requestId": request_id,
                "budgetSeconds": budget,
                "preserved": preserved,
                "next": "user decision: continue over budget or stop",
            }),
        )?;
        tx.audit(
            task_id,
            Some(&main),
            Actor::af(),
            "request.created",
            json!({"requestId": request_id, "kind": "question", "title": "任务已达到案例预算"}),
        )?;
        Ok(true)
    });
    let created = created.unwrap_or(false);
    if created {
        let _ = quiesce_task_for_budget(state, task_id);
    }
    created
}

/// Supervisor sweep. It covers every execution that owns open work, not only
/// idle mains: a truncated child has to recover while main is waiting on it,
/// otherwise the two wait on each other forever.
pub fn supervise_idle_mains(state: &AppState) {
    let tasks = match state.db.read(|c| {
        let mut stmt = c.prepare(
            "SELECT t.id, t.created_at FROM tasks t
              WHERE (t.status='ACTIVE' OR (t.status='REVIEWING' AND EXISTS (
                    SELECT 1 FROM report_section_drafts d WHERE d.task_id=t.id
                      AND d.requirement_version=t.requirement_version)))
                AND COALESCE(t.kind,'business')='business'
                AND EXISTS(SELECT 1 FROM executions e WHERE e.task_id=t.id
                    AND e.status IN ('ACTIVE','UNKNOWN'))",
        )?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }) {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "supervisor query failed");
            return;
        }
    };
    for (task_id, created_at) in tasks {
        // Missing ownership is a durable coordination fault, not model work.
        // Leave the saved task for explicit recovery instead of spinning models
        // or classifying the orphan as historical and waiting forever.
        if state.db.read(|c| crate::dispatch::unbound_executions(c, &task_id))
            .map(|rows| !rows.is_empty()).unwrap_or(true) {
            continue;
        }
        // One configuration fault belongs to the task, not every specialist.
        if let Err(error) = state.scenarios.for_task(&task_id) {
            if let Ok(main) = latest_main(state, &task_id) {
                mark_recovery_blocked(state, &task_id, &main, "main", &error.message,
                    0, &["修复服务兼容性或按当前配置新建案例".into()], None);
            }
            continue;
        }
        if enforce_case_budget(state, &task_id, &created_at) {
            continue;
        }
        let executions = state
            .db
            .read(|c| {
                get_all_json(
                    c,
                    "SELECT e.id, e.role FROM executions e WHERE e.task_id=?
                       AND e.status IN ('ACTIVE','UNKNOWN')
                       AND ((e.role='main' AND e.id=(SELECT id FROM executions WHERE task_id=e.task_id
                             AND role='main' ORDER BY created_at DESC,rowid DESC LIMIT 1))
                         OR (e.role<>'main'
                             AND NOT EXISTS(SELECT 1 FROM executions successor
                                 WHERE successor.task_id=e.task_id AND successor.predecessor_execution_id=e.id)
                             AND NOT EXISTS(SELECT 1 FROM plan_nodes n WHERE n.task_id=e.task_id
                                 AND n.plan_version=(SELECT plan_version FROM tasks WHERE id=e.task_id)
                                 AND n.node_id=e.plan_node_id AND n.execution_id IS NOT NULL AND n.execution_id<>e.id)))
                       ORDER BY e.created_at,e.rowid",
                    params![task_id],
                )
            })
            .unwrap_or_default();
        let current_main = latest_main(state, &task_id).unwrap_or_default();
        for execution in executions {
            let execution_id = execution["id"].as_str().unwrap_or("");
            if execution_id.is_empty() {
                continue;
            }
            if execution["role"].as_str() == Some("main") && execution_id != current_main {
                continue;
            }
            recover_execution_if_needed(state, &task_id, execution_id);
        }
    }
}

/// Kept for direct callers/tests: recover exactly one execution.
pub(crate) fn nudge_main_if_stuck(state: &AppState, task_id: &str, execution_id: &str) {
    recover_execution_if_needed(state, task_id, execution_id);
}

/// A main agent can finish its turn while its own plan nodes are still open
/// (e.g. a tool was rejected and it simply stopped). AF is the supervisor here:
/// it re-prompts main with the outstanding work, bounded so a stuck agent cannot
/// loop forever.
pub(crate) fn maybe_nudge_main(state: &AppState, task_id: &str, execution_id: &str) {
    recover_execution_if_needed(state, task_id, execution_id);
}

/// Explicit human intervention starts a fresh bounded recovery window. Keep
/// historical attempts for audit, but never charge them to a new request.
pub fn supervision_boundary(conn: &rusqlite::Connection, task_id: &str) -> rusqlite::Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM audit_events WHERE task_id=? AND type IN ('message.user','task.recovered','request.answered')",
        params![task_id], |row| row.get(0),
    )?)
}

pub(crate) fn on_exit(state: &AppState, task_id: &str, execution_id: &str) {
    state.real.remove(execution_id);
    on_exit_state(state, task_id, execution_id);
}

pub(crate) fn on_exit_state(state: &AppState, task_id: &str, execution_id: &str) {
    let _ = state.db.write_logged(|tx| {
        tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'", params![execution_id])?;
        Ok(())
    });
    let Ok(exec) = execution_row(&state.db, execution_id) else {
        return;
    };
    // A validator deliberately stopped this execution. Process exit must not
    // erase the durable block or reset its plan nodes for another retry.
    if matches!(
        exec["run_state"].as_str(),
        Some("RECOVERY_BLOCKED" | "DELIVERY_BLOCKED" | "WAITING_USER")
    ) {
        let _ = state.db.write_logged(|tx| {
            tx.tx.execute(
                "UPDATE executions SET cleanup_state='RELEASED',updated_at=? WHERE id=?",
                params![now(), execution_id],
            )?;
            Ok(())
        });
        return;
    }
    let status = exec["status"].as_str().unwrap_or("");
    if matches!(
        status,
        "ACCEPTED" | "STOPPED" | "REWORK" | "FAILED" | "UNKNOWN"
    ) {
        return;
    }
    let role = exec["role"].as_str().unwrap_or("main");
    let _ = state.db.write_logged(|tx| {
        tx.tx.execute(
            "UPDATE executions SET status='UNKNOWN', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
            params![now(), execution_id],
        )?;
        tx.tx.execute(
            "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
              WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND execution_id=?",
            params![now(), task_id, task_id, execution_id],
        )?;
        tx.audit(task_id, Some(execution_id), Actor::af(), "execution.unknown", json!({ "reason": "Pi process exited" }))?;
        Ok(())
    });
    let _ = insert_message(
        &state.db,
        task_id,
        execution_id,
        "system",
        role,
        "Pi 执行进程已退出；AF 需要恢复或重新委派。",
    );
    if role != "main" {
        if let Ok(main) = latest_main(state, task_id) {
            let _ = send_prompt(state, &main, &format!("【AF 异常通知】{role} 执行进程已退出（executionId: {execution_id}）。请用 af_recover_execution 处理或重新委派。"));
        }
    }
    // An exited execution is an idle task that may need rebuilding now, not at
    // the next polling tick.
    state.notify_recovery();
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

pub fn start_main(state: &AppState, task_id: &str, requirement: Option<&str>) -> Result<()> {
    let main = latest_main(state, task_id)?;
    let text = requirement
        .map(ToString::to_string)
        .or_else(|| latest_user_text(state, task_id))
        .unwrap_or_else(|| {
            task_row(&state.db, task_id)
                .ok()
                .and_then(|t| t["goal"].as_str().map(ToString::to_string))
                .unwrap_or_default()
        });
    let materials = materials::list_materials(&state.db, task_id)?;
    let material_lines = materials
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect::<Vec<_>>()
        .join("、");
    let prompt = format!(
        "用户需求：{}\n\n当前可用材料：{}。请理解需求并按场景要求规划，委派专业角色取证和分析，无匹配时委派兜底角色；你负责验收和汇总。需求明确就直接开展，不要先询问是否开始或重复确认用户原话。只有缺少影响当前结果的关键信息、存在实质歧义或到达必要业务审批节点时，才使用 af_ask_user，说明具体问题，优先提供明确选项；不要为单项问答索要完整报告才需要的信息。正式审批与报告最终复核仍按业务要求执行。",
        text,
        if material_lines.is_empty() { "（暂无）" } else { &material_lines }
    );
    spawn_execution(state, task_id, &main, &prompt)
}

