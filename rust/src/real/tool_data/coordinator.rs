// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

pub(crate) fn tool_progress_snapshot(state: &AppState, id: &ExecIdentity) -> Result<Value> {
    if id.role != "main" {
        bail!("af_progress_snapshot is main-only");
    }
    let executions = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, role, plan_node_id, status, run_state, progress, created_at, updated_at
               FROM executions WHERE task_id=? ORDER BY created_at",
            params![id.task_id],
        )
    })?;
    let mut rows = Vec::new();
    for execution in executions {
        let exec_id = execution["id"].as_str().unwrap_or("");
        let calls: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM tool_calls WHERE execution_id=?",
                params![exec_id],
                |r| r.get(0),
            )
        })?;
        let progress = execution["progress"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        rows.push(json!({
            "executionId": exec_id,
            "role": execution["role"],
            "planNodeId": execution["plan_node_id"],
            "status": execution["status"],
            "runState": execution["run_state"],
            "progress": progress,
            "toolCalls": calls,
            "createdAt": execution["created_at"],
            "updatedAt": execution["updated_at"],
        }));
    }
    let mut plan = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT node_id,title,assignee,status,deps,execution_id FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY rowid",
            params![id.task_id, id.task_id],
        )
    })?;
    project_current_node_states(&state.db.read_conn(), &id.task_id, &mut plan)?;
    let pending_results = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT r.id AS resultId, r.plan_node_id AS nodeId, e.role, r.execution_id AS executionId, r.created_at AS createdAt
               FROM execution_results r
               LEFT JOIN executions e ON e.id=r.execution_id
              WHERE r.task_id=? AND r.review_state='PENDING'
              ORDER BY r.created_at DESC",
            params![id.task_id],
        )
    })?;
    let pending_requests = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id,execution_id,kind,title,created_at FROM human_requests WHERE task_id=? AND status='PENDING' ORDER BY created_at",
            params![id.task_id],
        )
    })?;
    Ok(json!({
        "executions": rows,
        "plan": plan,
        "pendingResults": pending_results.len(),
        "pendingResultItems": pending_results,
        "pendingRequests": pending_requests,
        "requirementVersion": task_row(&state.db, &id.task_id)?["requirement_version"],
        "planVersion": task_row(&state.db, &id.task_id)?["plan_version"],
        "currentGoal": goal_completion::context(&state.db.read_conn(), &id.task_id)?,
        "coordination": {
            "resultNotifications": "automatic",
            "pollingRequired": false,
            "instruction": "有待审结果先验收，有协调问题先处理，有就绪节点先派发；若只剩运行中的专业任务及其下游，说明进度后结束本轮等待自动通知，不要轮询。结束本轮不会完成任务。"
        },
    }))
}

pub(crate) fn tool_apply_requirement(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let content = args["content"].as_str().unwrap_or("");
    let requested: Vec<String> = args["affectedNodes"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    // An omitted affectedNodes used to mean "whole task". That made ordinary
    // recovery guidance indistinguishable from a real global requirement
    // change, and a single coordination call could invalidate every accepted
    // result. Require the caller to state the boundary explicitly.
    let scope = args["scope"].as_str().unwrap_or("").trim();
    match scope {
        "global" => {}
        "nodes" if !requested.is_empty() => {}
        "nodes" => bail!("scope=nodes 时必须提供 affectedNodes"),
        "" if !requested.is_empty() => {}
        "" => bail!(
            "af_apply_requirement 未声明影响范围：局部变更请传 affectedNodes；确认全任务需求变化请传 scope=global。仅协调既有执行阻塞时不要调用本工具"
        ),
        other => bail!("未知的 scope：{}；只允许 global 或 nodes", other),
    }
    if id.role != "main" || content.trim().is_empty() {
        bail!("仅主 Agent 可提交修订，且必须提供 content");
    }
    match args["changeKind"].as_str() {
        Some("requirement") => apply_requirement(state, id, content, &requested),
        Some("revision") if !requested.is_empty() && scope != "global" => {
            let outcome = apply_revision_plan(state, &id.task_id, content, &requested, false)?;
            Ok(json!({"planVersion":outcome.plan_version,"requirementVersion":outcome.requirement_version,
                "affectedNodes":outcome.affected,"roles":outcome.roles,
                "hint":"沿用原验收标准，直接委派受影响节点；不要重新规划或重提未受影响成果。"}))
        }
        Some("presentation") => Ok(json!({"changed":false,"hint":"排版、图表样式和显示单位由报告渲染器处理，必要时转为数据表。沿用已验收结果调用 af_deliver；不要改需求、指标名或重算数据，也不要打回下游。"})),
        _ => bail!("必须声明 changeKind：requirement 为真实需求/标准变化；revision 为原标准下的局部内容修订（需 affectedNodes）；presentation 为展示调整。仅依赖复核使用 af_review_result 退回相应结果，不调用需求变更。"),
    }
}

pub(crate) fn tool_context_commit(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_context_commit is main-only");
    }
    let key = args["key"].as_str().unwrap_or("");
    let value = args["value"].as_str().unwrap_or("");
    if key.is_empty() {
        bail!("key required");
    }
    state.db.write(|tx| {
        let version: i64 = tx.tx.query_row("SELECT COALESCE(MAX(version),0)+1 FROM context_entries WHERE task_id=? AND key=?", params![id.task_id, key], |row| row.get(0))?;
        tx.tx.execute(
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,requirement_version,created_at) VALUES (?,?,?,?,?, '[]','CONFIRMED',?,(SELECT requirement_version FROM tasks WHERE id=?),?)",
            params![new_id("ctx"), id.task_id, key, version, value, id.execution_id, id.task_id, now()],
        )?;
        tx.tx.execute("UPDATE tasks SET context_version=context_version+1, updated_at=? WHERE id=?", params![now(), id.task_id])?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "context.committed", json!({ "key": key, "value": value, "version": version }))?;
        Ok(())
    })?;
    Ok(json!({ "ok": true }))
}

pub(crate) fn tool_progress(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let payload = json!({
        "label": args["label"].as_str().unwrap_or("进行中"),
        "percent": args["percent"].as_i64().unwrap_or(0),
        "detail": args["detail"],
        "at": now(),
        "source": "agent"
    });
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET progress=?, updated_at=? WHERE id=?",
            params![payload.to_string(), now(), id.execution_id],
        )?;
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            "progress.updated",
            payload.clone(),
        )?;
        Ok(())
    })?;
    Ok(json!({ "ok": true }))
}

pub(crate) fn normalized_question_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            '％' => '%',
            '＋' => '+',
            '－' | '−' | '—' => '-',
            '．' => '.',
            '，' => ',',
            '／' => '/',
            '＊' => '*',
            '＝' => '=',
            '＜' => '<',
            '＞' => '>',
            _ => c,
        };
        // Keep numeric and operator semantics. Dropping every non-alphanumeric
        // character collapsed 1.5/15, -1/1 and 5%/5 into the same question.
        if c.is_alphanumeric() || matches!(c, '.' | ',' | '-' | '+' | '%' | '/' | '*' | '=' | '<' | '>') {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// Reuse an answer the user already gave for the same fact key or the same
/// normalized question. Asking the user to decide the same gap again is not
/// progress and wastes a full execution round.
pub(crate) fn reusable_question_answer(
    state: &AppState,
    task_id: &str,
    title: &str,
    body: &str,
    fact_key: Option<&str>,
) -> Result<Option<Value>> {
    if let Some(key) = fact_key.map(str::trim).filter(|key| !key.is_empty()) {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT key,value,version FROM context_entries
                  WHERE task_id=? AND key=? AND status='CONFIRMED'
                    AND requirement_version=(SELECT requirement_version FROM tasks WHERE id=?)
                  ORDER BY version DESC, rowid DESC LIMIT 1",
                params![task_id, key, task_id],
            )
        })? {
            return Ok(Some(json!({
                "requestId": Value::Null,
                "answer": { "value": row["value"], "note": "复用已确认事实" },
                "status": "ANSWERED",
                "reused": true,
                "source": "confirmed_fact",
                "factKey": row["key"],
                "factVersion": row["version"],
            })));
        }
    }
    let _ = title;
    let target_body = normalized_question_text(body);
    if target_body.is_empty() {
        return Ok(None);
    }
    let previous = get_all_json(
        &state.db.read_conn(),
        "SELECT id,title,body,answer FROM human_requests
          WHERE task_id=? AND kind='question' AND status='ANSWERED'
          ORDER BY answered_at DESC, created_at DESC, rowid DESC",
        params![task_id],
    )?;
    for row in previous {
        let previous_body = normalized_question_text(row["body"].as_str().unwrap_or(""));
        if previous_body != target_body {
            continue;
        }
        let answer = row["answer"]
            .as_str()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or_else(|| json!({}));
        return Ok(Some(json!({
            "requestId": row["id"],
            "answer": answer,
            "status": "ANSWERED",
            "reused": true,
            "source": "answered_question",
        })));
    }
    Ok(None)
}

pub(crate) async fn tool_ask_user(
    state: &AppState,
    id: &ExecIdentity,
    args: &Value,
    call_id: &str,
) -> Result<Value> {
    if id.role != "main" {
        let question = args["question"].as_str().unwrap_or("").trim();
        if question.is_empty() { bail!("question required"); }
        if let Some(existing) = coordination_requests(state, id)?.into_iter().find(|r| r["question"] == question && r["status"] == "PENDING") {
            if latest_main(state,&id.task_id).is_ok_and(|main| !state.real.is_alive(&main)) {
                notify_main(state,&id.task_id,"存在未处理的专业协调请求。请读取 context_read(section=coordination)，先回复当前执行的阻塞，再继续当前用户目标。");
            }
            return Ok(json!({"status":"ESCALATED","requestId":existing["requestId"],"reused":true,"nextAction":"继续独立工作；通过 context_read(section=coordination) 读取主 Agent 回复，不重复提问"}));
        }
        let request_id = new_id("coord");
        state.db.write(|tx| {
            tx.audit(&id.task_id,Some(&id.execution_id),Actor::agent(&id.execution_id,&id.role),"coordination.requested",
                json!({"requestId":request_id,"executionId":id.execution_id,"role":id.role,"question":question,"title":args["title"],"factKey":args["factKey"],"options":args["options"]}))?;
            Ok(())
        })?;
        notify_main(state, &id.task_id, &format!("【AF 专业协调请求】{} 提问：{}。requestId={}，executionId={}。请先处理；用 af_update_assignment 携 requestId 回复。只有确需用户决策才由你 af_ask_user。",id.role,question,request_id,id.execution_id));
        return Ok(json!({"status":"ESCALATED","requestId":request_id,"nextAction":"问题已持久化给主 Agent，继续不受影响的工作；需回复时读取 context_read(section=coordination)，不能擅自假定答案"}));
    }
    let title = args["title"].as_str().unwrap_or("需要你确认");
    let question = args["question"].as_str().unwrap_or("");
    let fact_key = args["factKey"].as_str();
    if let Some(reused) = reusable_question_answer(state, &id.task_id, title, question, fact_key)? {
        state.db.write(|tx| {
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::af(),
                "request.reused",
                json!({
                    "requestId": reused["requestId"],
                    "source": reused["source"],
                    "factKey": reused["factKey"],
                    "title": title,
                }),
            )?;
            Ok(())
        })?;
        return Ok(reused);
    }
    let blocking = match args["blocking"].as_str().unwrap_or("advisory").trim() {
        "task" => "task",
        _ => "advisory",
    };
    // Deduplicate against still-PENDING questions on this task so repeated model
    // retries cannot pile up identical open human_requests or stall delivery.
    let target_body = normalized_question_text(question);
    let target_key = fact_key.map(str::trim).filter(|k| !k.is_empty());
    if !target_body.is_empty() || target_key.is_some() {
        let pending_rows = get_all_json(
            &state.db.read_conn(),
            "SELECT id,body,meta FROM human_requests
              WHERE task_id=? AND kind='question' AND status='PENDING'
              ORDER BY created_at DESC, rowid DESC",
            params![id.task_id],
        )?;
        for row in pending_rows {
            let meta: Value = row["meta"]
                .as_str()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));
            let same_key = target_key.is_some()
                && meta["factKey"]
                    .as_str()
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    == target_key;
            let same_body = !target_body.is_empty()
                && normalized_question_text(row["body"].as_str().unwrap_or("")) == target_body;
            if same_key || same_body {
                let existing_id = row["id"].as_str().unwrap_or("").to_string();
                let existing_blocking = match meta["blocking"].as_str().unwrap_or("task") {
                    "advisory" => "advisory",
                    _ => "task",
                };
                if existing_blocking == "task" {
                    state.db.write(|tx| {
                        tx.tx.execute(
                            "UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?",
                            params![now(), id.execution_id],
                        )?;
                        Ok(())
                    })?;
                }
                let next_action = if existing_blocking == "task" {
                    "同一问题已处于待用户答复状态，未重复创建。请直接结束本轮，等待用户答复后自动唤醒。"
                } else {
                    "同一异步问题已处于待用户答复状态，未重复创建。请继续其他不依赖该问题的工作，或结束本轮等待通知。"
                };
                return Ok(json!({
                    "requestId": existing_id,
                    "status": "WAITING_USER_ASYNC",
                    "blocking": existing_blocking,
                    "reused": true,
                    "deduplicatedPending": true,
                    "nextAction": next_action,
                }));
            }
        }
    }
    let request_id = new_id("req");
    let options = args["options"].as_array().cloned().unwrap_or_default();
    let meta = json!({
        "factKey": args["factKey"],
        "askId": request_id,
        "toolCallId": call_id,
        "asyncAsk": true,
        "blocking": blocking,
    });
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO human_requests (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
             VALUES (?,?,?,?, 'question','PENDING',?,?,?,NULL,NULL,'9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
            params![request_id, id.task_id, id.execution_id, id.generation, title, question, serde_json::to_string(&options)?, meta.to_string(), now()],
        )?;
        if blocking == "task" {
            tx.tx.execute("UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?", params![now(), id.execution_id])?;
        }
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "request.created", json!({ "requestId": request_id, "kind": "question", "title": title, "blocking": blocking, "asyncAsk": true }))?;
        Ok(())
    })?;
    let next_action = if blocking == "task" {
        "问题已发送给用户并暂停等待。请直接结束本轮，用户答复后系统会自动唤醒你继续执行，不要重复提问。"
    } else {
        "问题已异步发送给用户（非阻塞）。你可以继续验收已完成结果或派发不依赖该问题的其他工作；若当前无其他独立工作可做，请直接结束本轮等待通知或用户答复，不要重复提问。"
    };
    Ok(json!({
        "requestId": request_id,
        "status": "WAITING_USER_ASYNC",
        "blocking": blocking,
        "nextAction": next_action,
    }))
}
