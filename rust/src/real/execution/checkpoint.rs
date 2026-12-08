// Split from `real/execution.rs` by responsibility (F-16).
use super::*;

/// Human/model readable checkpoint built from persisted business state. It is
/// also the compaction summary: AF never asks the model to summarize an almost
/// full window, because that request is the one that fails.
///
/// Sections use explicit character budgets so verbose goal metadata or stale
/// historical results can never crowd out active rework instructions, confirmed
/// findings, or freshly fetched evidence from the current execution.

pub fn render_checkpoint(snapshot: &Value, max_chars: usize) -> String {
    let mut out = String::new();
    out.push_str("## 任务检查点（AF 依据持久化业务状态生成）\n");
    out.push_str(&format!(
        "- 目标：{}\n- 需求版本：v{}（需求原文见下）\n- 当前执行：{} / 节点 {}\n",
        clip_text(snapshot["goal"].as_str().unwrap_or(""), 200),
        snapshot["requirementVersion"].as_i64().unwrap_or(1),
        snapshot["role"].as_str().unwrap_or(""),
        snapshot["planNodeId"].as_str().unwrap_or("（无）"),
    ));
    if let Some(requirement) = snapshot["requirement"]
        .as_str()
        .filter(|r| !r.trim().is_empty())
    {
        out.push_str("\n### 用户最新要求\n");
        out.push_str(&clip_text(requirement, 600));
        out.push('\n');
    }
    if let Some(goal) = snapshot.get("currentGoal").filter(|g| !g.is_null()) {
        let mut goal_lines = Vec::new();
        if let Some(deliveries) = goal["deliveries"].as_array().filter(|d| !d.is_empty()) {
            let items: Vec<String> = deliveries
                .iter()
                .take(4)
                .map(|d| {
                    format!(
                        "{}({}/{})",
                        d["id"].as_str().unwrap_or(""),
                        d["form"].as_str().unwrap_or(""),
                        d["status"].as_str().unwrap_or("")
                    )
                })
                .collect();
            goal_lines.push(format!("- 当前交付回执：{}", items.join("；")));
        }
        if let Some(criteria) = goal["successCriteria"].as_array().filter(|c| !c.is_empty()) {
            let summary: Vec<String> = criteria
                .iter()
                .take(10)
                .map(|c| {
                    let nid = c["nodeId"].as_str().unwrap_or("");
                    let cnt = c["standardCount"]
                        .as_u64()
                        .or_else(|| c["standards"].as_array().map(|a| a.len() as u64))
                        .unwrap_or(0);
                    format!("{nid}({cnt}项标准)")
                })
                .collect();
            goal_lines.push(format!("- 当前目标验收节点：{}", summary.join("、")));
        }
        if !goal_lines.is_empty() {
            out.push_str("\n### 当前目标与交付状态\n");
            for line in goal_lines {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    let rework_budget = (max_chars / 3).max(1_500);
    out.push_str(&render_checkpoint_rework(snapshot, rework_budget));
    if let Some(goal) = snapshot["assignmentGoal"].as_str().filter(|g| !g.is_empty()) {
        out.push_str("\n### 本节点最近一次委派目标\n");
        out.push_str(&clip_text(goal, 1_000));
        out.push('\n');
    }
    out.push_str("\n### 计划\n");
    for decision in snapshot["decisions"].as_array().into_iter().flatten().take(8) {
        out.push_str(&format!(
            "- 已回答业务决定 {}：{}；答复 {}\n",
            decision["id"].as_str().unwrap_or(""),
            clip_text(decision["title"].as_str().unwrap_or(""), 60),
            clip_text(decision["answer"].as_str().unwrap_or(""), 100),
        ));
    }
    for node in snapshot["nodes"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "- {} · {} · {}：{}\n",
            node["nodeId"].as_str().unwrap_or(""),
            node["assignee"].as_str().unwrap_or(""),
            node["status"].as_str().unwrap_or(""),
            clip_text(node["title"].as_str().unwrap_or(""), 60),
        ));
    }
    let is_main = snapshot["role"].as_str() == Some("main");
    let mut seen_result_nodes = std::collections::HashSet::new();
    let active_results: Vec<&Value> = snapshot["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| {
            let st = r["reviewState"].as_str().unwrap_or("");
            if matches!(st, "STALE" | "SUPERSEDED") {
                return false;
            }
            if !is_main && st == "REWORK" {
                return false;
            }
            let node = r["nodeId"].as_str().unwrap_or("");
            if !node.is_empty() && matches!(st, "ACCEPTED" | "VERIFIED" | "PENDING") {
                return seen_result_nodes.insert(node.to_string());
            }
            true
        })
        .collect();
    if !active_results.is_empty() {
        let mut res_block = String::from("\n### 有效子结果（已验收可直接复用；待验收需实质验收）\n");
        let res_budget = if is_main {
            (max_chars / 5).max(1_000)
        } else {
            (max_chars / 10).max(500)
        };
        let summary_cap = if is_main { 120 } else { 70 };
        for result in &active_results {
            let line = format!(
                "- {} · {} · {}：{}\n",
                result["resultId"].as_str().unwrap_or(""),
                result["role"].as_str().unwrap_or(""),
                result["reviewState"].as_str().unwrap_or(""),
                clip_text(result["summary"].as_str().unwrap_or(""), summary_cap),
            );
            if res_block.chars().count() + line.chars().count() > res_budget {
                break;
            }
            res_block.push_str(&line);
        }
        out.push_str(&res_block);
    }
    let recent_mats = snapshot["recentMaterials"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !recent_mats.is_empty() {
        out.push_str("\n### 本执行已读材料（直接 af_material_read，无需重调 af_material_list）\n");
        for m in recent_mats.iter().take(8) {
            out.push_str(&format!(
                "- {} · {}\n",
                m["materialVersionId"].as_str().unwrap_or(""),
                m["name"].as_str().unwrap_or(""),
            ));
        }
    }
    let recent_calcs = snapshot["recentCalculations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !recent_calcs.is_empty() {
        out.push_str("\n### 本执行已完成的计算（优先复用，不要重算）\n");
        for calc in recent_calcs.iter().take(10) {
            let value = calc["value"]
                .as_f64()
                .map(|v| crate::domain::checker::fmt_num(v))
                .unwrap_or_else(|| calc["value"].to_string());
            out.push_str(&format!(
                "- {}|{} = {}{}（{}；{}）\n",
                calc["key"].as_str().unwrap_or(""),
                clip_text(
                    calc["title"]
                        .as_str()
                        .or_else(|| calc["metric"].as_str())
                        .unwrap_or(""),
                    30
                ),
                value,
                calc["unit"].as_str().unwrap_or(""),
                calc["period"].as_str().unwrap_or(""),
                calc["ruleId"].as_str().unwrap_or(""),
            ));
        }
    }
    // Allocate remaining space explicitly between findings and this execution's
    // freshly fetched evidence so neither starves the other.
    let footer = "\n### 使用说明\n- 这是工作检查点，不要重做已确认结论或重复调用 af_material_list / af_context_read；按需用 af_context_read 读取详情。\n- 专业角色用 af_submit_result 冻结内容，主 Agent 用 af_review_result 验收、af_deliver 按目标交付。\n";
    let mut next_block = String::new();
    let drafts = snapshot["drafts"].as_array().cloned().unwrap_or_default();
    if !drafts.is_empty() {
        next_block.push_str("\n### 已保存报告草稿\n");
        for draft in &drafts {
            next_block.push_str(&format!(
                "- {} · {} 字 · {}\n",
                draft["section_key"].as_str().unwrap_or(""),
                draft["chars"].as_i64().unwrap_or(0),
                draft["updated_at"].as_str().unwrap_or(""),
            ));
        }
    }
    let mut next = Vec::new();
    for node in snapshot["nodes"].as_array().into_iter().flatten() {
        let status = node["status"].as_str().unwrap_or("");
        if matches!(status, "DONE" | "CANCELLED" | "STALE") {
            continue;
        }
        if node["assignee"].as_str() == snapshot["role"].as_str()
            || snapshot["role"].as_str() == Some("main")
        {
            next.push(format!(
                "{} · {} · {}",
                node["nodeId"].as_str().unwrap_or(""),
                clip_text(node["title"].as_str().unwrap_or(""), 50),
                status
            ));
        }
    }
    if !next.is_empty() {
        next_block.push_str("\n### 未完成与下一步\n");
        for item in next.iter().take(12) {
            next_block.push_str(&format!("- {item}\n"));
        }
    }
    let reserved_tail = next_block.chars().count() + footer.chars().count();
    let remaining = max_chars.saturating_sub(out.chars().count() + reserved_tail);
    let recent_ev = snapshot["recentEvidence"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let findings = snapshot["findings"].as_array().cloned().unwrap_or_default();
    let ev_budget = if recent_ev.is_empty() {
        0
    } else if findings.is_empty() {
        remaining
    } else {
        (remaining * 3 / 10).max(700).min(1_800).min(remaining)
    };
    let findings_budget = remaining.saturating_sub(ev_budget);

    if !findings.is_empty() && findings_budget > 80 {
        let mut f_block = String::from(
            "\n### 已确认结论（本执行优先；紧凑索引，引用 findingId 即可，无需整页重读）\n",
        );
        let mut omitted = 0usize;
        for finding in &findings {
            let own = finding["ownExecution"].as_bool().unwrap_or(false);
            if !is_main && !own && findings.len() > 25 {
                // For high-finding specialist runs, prioritize listing all own
                // findings cleanly before spending budget on other nodes.
                omitted += 1;
                continue;
            }
            let metrics = finding["metrics"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(2)
                .collect::<Vec<_>>()
                .join(",");
            let line = if metrics.is_empty() {
                format!(
                    "- {}|{}|{}\n",
                    finding["findingId"].as_str().unwrap_or(""),
                    finding["key"].as_str().unwrap_or(""),
                    clip_text(finding["title"].as_str().unwrap_or(""), 30),
                )
            } else {
                format!(
                    "- {}|{} [{}]\n",
                    finding["findingId"].as_str().unwrap_or(""),
                    finding["key"].as_str().unwrap_or(""),
                    clip_text(&metrics, 65),
                )
            };
            if f_block.chars().count() + line.chars().count() + 40 > findings_budget {
                omitted += 1;
                continue;
            }
            f_block.push_str(&line);
        }
        if omitted > 0 {
            f_block.push_str(&format!(
                "- （其余 {omitted} 条已确认结论请用 af_context_read(section=findings) 读取）\n"
            ));
        }
        out.push_str(&f_block);
    }
    if !recent_ev.is_empty() && ev_budget > 80 {
        let mut e_block = String::from(
            "\n### 本执行已抓取原文摘录（尚未入库的事实勿遗忘，可直接引用 evidenceId 登记 finding）\n",
        );
        let mut omitted = 0usize;
        for ev in &recent_ev {
            let loc = ev["line"]
                .as_i64()
                .map(|l| format!(" L{l}"))
                .unwrap_or_default();
            let line = format!(
                "- {} [{}级 {}{}] {}\n",
                ev["evidenceId"].as_str().unwrap_or(""),
                ev["authority"].as_str().unwrap_or(""),
                ev["source"].as_str().unwrap_or(""),
                loc,
                clip_text(ev["quote"].as_str().unwrap_or(""), 100),
            );
            if e_block.chars().count() + line.chars().count() + 40 > ev_budget {
                omitted += 1;
                continue;
            }
            e_block.push_str(&line);
        }
        if omitted > 0 {
            e_block.push_str(&format!("- （本执行另有 {omitted} 条已抓取摘录）\n"));
        }
        out.push_str(&e_block);
    }
    out.push_str(&next_block);
    out.push_str(footer);
    clip_text(&out, max_chars)
}

pub(crate) fn save_checkpoint(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    trigger: &str,
) -> Result<Value> {
    let snapshot = checkpoint_snapshot(state, task_id, execution_id)?;
    let summary = render_checkpoint(&snapshot, state.config.recovery.checkpoint_max_chars);
    let state_text = serde_json::to_string(&snapshot).unwrap_or_default();
    let digest = digest_hex(&state_text);
    let version: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COALESCE(MAX(version),0)+1 FROM execution_checkpoints WHERE execution_id=?",
                params![execution_id],
                |row| row.get(0),
            )
        })
        .unwrap_or(1);
    let checkpoint_id = new_id("ckpt");
    let session_id = session_id_for(&state.db, execution_id).unwrap_or_default();
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO execution_checkpoints
               (id,task_id,execution_id,session_id,version,trigger,state,summary,digest,created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?)",
            params![
                checkpoint_id,
                task_id,
                execution_id,
                session_id,
                version,
                trigger,
                state_text,
                summary,
                digest,
                now()
            ],
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "recovery.checkpoint_saved",
            json!({
                "checkpointId": checkpoint_id,
                "version": version,
                "trigger": trigger,
                "digest": digest,
                "summaryChars": summary.chars().count(),
                "findings": snapshot["findings"].as_array().map(Vec::len).unwrap_or(0),
                "results": snapshot["results"].as_array().map(Vec::len).unwrap_or(0),
                "drafts": snapshot["drafts"].as_array().map(Vec::len).unwrap_or(0),
            }),
        )?;
        Ok(())
    })?;
    Ok(json!({
        "checkpointId": checkpoint_id,
        "version": version,
        "digest": digest,
        "summary": summary,
    }))
}

/// Compaction summary endpoint. Also stores the checkpoint so a failed summary
/// can never overwrite the last valid working state.
pub fn compaction_summary(
    state: &AppState,
    identity: &ExecIdentity,
    body: &Value,
) -> Result<Value> {
    let trigger = body["reason"].as_str().unwrap_or("compaction");
    let checkpoint = save_checkpoint(state, &identity.task_id, &identity.execution_id, trigger)?;
    Ok(json!({
        "summary": checkpoint["summary"],
        "checkpointId": checkpoint["checkpointId"],
        "checkpointVersion": checkpoint["version"],
        "digest": checkpoint["digest"],
        "tokensBefore": body["tokensBefore"],
    }))
}

/// Persist compaction lifecycle events, including the runtime's exact failure
/// message. Without this the recovery path is unexplainable after the fact.
pub fn record_compaction_event(
    state: &AppState,
    identity: &ExecIdentity,
    phase: &str,
    body: &Value,
) -> Result<Value> {
    let event_type = match phase {
        "begin" => "compaction.started",
        "complete" => "compaction.completed",
        "failed" => "compaction.failed",
        "boundary" => "compaction.boundary_guard",
        other => other,
    };
    let budget = last_request_budget(state, &identity.execution_id);
    let payload = json!({
        "reason": body["reason"],
        "willRetry": body["willRetry"],
        "fromExtension": body["fromExtension"],
        "aborted": body["aborted"],
        "errorMessage": body["errorMessage"],
        "tokensBefore": body["tokensBefore"],
        "estimatedTokensAfter": body["estimatedTokensAfter"],
        "usage": body["usage"],
        "inputEstimate": body["inputEstimate"],
        "contextWindow": body["contextWindow"],
        "room": body["room"],
        "attempts": body["attempts"],
        "blocked": body["blocked"],
        "sentMaxTokens": budget.as_ref().and_then(|b| b["sent_max_tokens"].as_i64()),
        "targetOutputTokens": budget.as_ref().and_then(|b| b["target_output_tokens"].as_i64()),
        "squeezedInputEstimate": budget.as_ref().and_then(|b| b["input_estimate"].as_i64()),
    });
    state.db.write(|tx| {
        tx.audit(
            &identity.task_id,
            Some(&identity.execution_id),
            Actor::af(),
            event_type,
            payload.clone(),
        )?;
        Ok(())
    })?;
    let (op_state, strategy) = match phase {
        "begin" => ("RUNNING", "compact"),
        "complete" => ("COMPLETED", "compact"),
        "failed" => ("FAILED", "compact"),
        "boundary" => (
            if body["blocked"].as_bool().unwrap_or(false) {
                "BLOCKED"
            } else {
                "COMPLETED"
            },
            "boundary_compact",
        ),
        _ => ("OBSERVED", "compact"),
    };
    record_recovery_operation(
        state,
        &identity.task_id,
        &identity.execution_id,
        "compaction",
        0,
        strategy,
        op_state,
        body["attempts"].as_i64().unwrap_or(0),
        body["errorMessage"]
            .as_str()
            .or(body["reason"].as_str())
            .unwrap_or(""),
        json!({
            "reason": body["reason"],
            "tokensBefore": body["tokensBefore"],
            "estimatedTokensAfter": body["estimatedTokensAfter"],
            "inputEstimate": body["inputEstimate"],
            "contextWindow": body["contextWindow"],
            "room": body["room"],
            "blocked": body["blocked"],
        }),
    );
    // A failed summary must not replace the last valid checkpoint. The business
    // state is still the source of truth and a rebuild derives a fresh
    // checkpoint from it when needed.
    Ok(json!({ "ok": true, "recorded": event_type }))
}

pub(crate) fn request_runtime_compaction(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    reason: &str,
) -> Result<bool> {
    let Some(process) = state.real.get(execution_id) else {
        return Ok(false);
    };
    let record = json!({ "type": "compact", "id": new_id("cmd") });
    {
        let mut stdin = process.stdin.lock().unwrap_or_else(|e| e.into_inner());
        writeln!(stdin, "{}", record)?;
        stdin.flush()?;
    }
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "recovery.compaction_requested",
            json!({ "reason": reason }),
        )?;
        Ok(())
    })?;
    Ok(true)
}

/// Last plan node id and role for an execution (used when rebuilding a child).
/// What contract a rebuilt execution must carry. Recovery binds to the node's
/// current frozen contract and refuses a stale one: a superseded contract must
/// go back to planning instead of being copied forward.
pub(crate) fn respawn_contract_binding(
    state: &AppState,
    task_id: &str,
    exec: &Value,
) -> Result<(String, String, Option<String>)> {
    let execution_id = exec["id"].as_str().unwrap_or("");
    let role = exec["role"].as_str().unwrap_or("");
    let node_id = exec["plan_node_id"].as_str().unwrap_or("");
    let bound_contract = exec["task_contract_id"].as_str().unwrap_or("").to_string();
    let bound_digest = exec["task_spec_digest"].as_str().unwrap_or("").to_string();
    let bound_mode = exec["delivery_mode"].as_str().map(str::to_string);
    let current = {
        let conn = state.db.read_conn();
        current_spec_for_node(&conn, task_id, node_id)?
    };
    let refuse = |why: &str, detail: Value| -> Result<(String, String, Option<String>)> {
        state.db.write(|tx| {
            tx.audit(
                task_id,
                Some(execution_id),
                Actor::af(),
                "execution.respawn_refused",
                json!({
                    "nodeId": node_id,
                    "role": role,
                    "reason": why,
                    "detail": detail,
                }),
            )?;
            Ok(())
        })?;
        bail!(
            "节点 {} 的执行 {} 不能恢复：{}；请由主 Agent 按当前契约重新派发",
            node_id,
            execution_id,
            why
        )
    };
    let Some(current) = &current else {
        // No current contract for this node. Legacy tasks predate itemized
        // contracts and keep the historical rebuild behaviour; a contract-flow
        // task must go back to planning instead of inventing a binding.
        let legacy = {
            let conn = state.db.read_conn();
            task_contract_flow(&conn, task_id)? == "legacy"
        };
        if legacy || node_id.is_empty() {
            return Ok((bound_contract, bound_digest, bound_mode));
        }
        return refuse(
            "节点已没有当前契约",
            json!({"boundContractId": bound_contract, "boundDigest": bound_digest}),
        );
    };
    // Never infer the work identity from the node id: a recorded contract or
    // digest must match the current one, and a completely unbound execution may
    // only inherit from a verifiable predecessor attempt.
    if !bound_contract.is_empty() {
        if !crate::task_contract::contract_is_current(current, &bound_contract, &bound_digest) {
            return refuse(
                "原契约已被替换",
                json!({
                    "boundContractId": bound_contract,
                    "boundDigest": bound_digest,
                    "currentContractId": current.contract_id,
                    "currentDigest": current.standard_digest,
                }),
            );
        }
    } else if !bound_digest.is_empty() {
        if bound_digest != current.standard_digest {
            return refuse(
                "记录的标准摘要与当前契约不一致",
                json!({
                    "boundDigest": bound_digest,
                    "currentContractId": current.contract_id,
                    "currentDigest": current.standard_digest,
                }),
            );
        }
    } else if predecessor_binding(state, task_id, exec, current)?.is_none() {
        return refuse(
            "执行没有任何契约绑定，也没有可验证的前序执行可继承",
            json!({"currentContractId": current.contract_id}),
        );
    }
    // The rebuilt execution always carries the *complete* current binding, even
    // when the predecessor only recorded a contract id or a digest.
    Ok((
        current.contract_id.clone(),
        current.standard_digest.clone(),
        Some(if role == "main" {
            "SELF".into()
        } else {
            "DELEGATED".into()
        }),
    ))
}

pub(crate) fn respawn_child(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    prompt: &str,
    reason: &str,
) -> Result<String> {
    // Validate before creating another durable execution in a broken lineage.
    state.scenarios.for_task(task_id).map_err(|e| anyhow!(e.message))?;
    let new_execution = create_respawn_execution(
        state,
        task_id,
        execution_id,
        reason,
        "execution.session_rebuilt",
    )?;
    spawn_execution(state, task_id, &new_execution, prompt)?;
    Ok(new_execution)
}
