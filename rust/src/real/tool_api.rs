use super::*;

pub(crate) fn denied_tool(
    state: &AppState,
    identity: &ExecIdentity,
    tool: &str,
    reason: &str,
) -> ApiResult<Value> {
    state.db.write(|tx| {
        tx.audit(
            &identity.task_id,
            Some(&identity.execution_id),
            Actor::agent(&identity.execution_id, &identity.role),
            "tool.denied",
            json!({"toolId": tool, "reason": reason, "generation": identity.generation}),
        )?;
        Ok(())
    })?;
    Err(ApiError::forbidden(reason))
}

pub fn authenticate(state: &AppState, headers: &axum::http::HeaderMap) -> ApiResult<ExecIdentity> {
    let token = auth::execution_token_from_headers(headers).ok_or_else(|| {
        ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "execution token required",
        )
    })?;
    let identity = auth::parse_execution_token(&state.config, token).ok_or_else(|| {
        ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "invalid execution token",
        )
    })?;
    // A signed token is not enough: the execution must still exist, belong to
    // the same task/generation and the task must not be stopped.
    let row = state.db.read(|c| {
        get_json(
            c,
            "SELECT e.task_id, e.role, e.generation, e.status, e.cleanup_state, t.status AS task_status, COALESCE(t.kind,'business') AS task_kind
               FROM executions e JOIN tasks t ON t.id=e.task_id WHERE e.id=?",
            params![identity.execution_id],
        )
    })?;
    let Some(row) = row else {
        return Err(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "EXECUTION_REVOKED",
            "execution no longer exists",
        ));
    };
    if row["task_id"].as_str() != Some(identity.task_id.as_str())
        || row["role"].as_str() != Some(identity.role.as_str())
        || row["generation"].as_i64() != Some(identity.generation)
    {
        return Err(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "EXECUTION_MISMATCH",
            "token does not match the execution record",
        ));
    }
    if matches!(
        row["task_status"].as_str().unwrap_or(""),
        "STOPPED" | "STOPPING"
    ) {
        return Err(ApiError::conflict("EXECUTION_STOPPED", "task is stopped"));
    }
    // A released or replaced execution may keep its historical records, but its
    // token no longer authorizes tool writes.
    if matches!(
        row["status"].as_str().unwrap_or(""),
        "REWORK" | "ACCEPTED" | "FAILED" | "STOPPED" | "UNKNOWN"
    ) || row["cleanup_state"].as_str() == Some("RELEASED")
    {
        return Err(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "EXECUTION_REVOKED",
            "execution is no longer active",
        ));
    }
    Ok(identity)
}

pub fn renew(state: &AppState, headers: &axum::http::HeaderMap) -> ApiResult<Value> {
    let id = authenticate(state, headers)?;
    let token = auth::issue_execution_token(
        &state.config,
        &id.task_id,
        &id.execution_id,
        &id.role,
        id.generation,
    );
    Ok(json!({ "token": token, "ttlSeconds": 6 * 3600 }))
}

// This boundary also applies to old frozen permissions: a historical tool
// grant cannot authorize the coordinator to produce professional results.
pub(crate) fn main_coordination_tool(tool: &str) -> bool {
    tool_registry::is_main_coordination(tool)
}

pub async fn handle_tool(
    state: &AppState,
    identity: ExecIdentity,
    tool: &str,
    args: Value,
    _tool_call_id: &str,
) -> ApiResult<Value> {
    let tool = tool
        .trim_start_matches("af_")
        .trim_start_matches("af.")
        .to_string();
    let tool_id = format!("af.{}", tool);
    let task = task_row(&state.db, &identity.task_id)?;
    let blocked: bool = state.db.read(|c| c.query_row(
        "SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND role='main' AND run_state='DELIVERY_BLOCKED' AND status='BLOCKED')",
        params![identity.task_id], |r| r.get(0)))?;
    if task["status"] == "NEEDS_ATTENTION" && blocked {
        return Err(ApiError::conflict("DELIVERY_BLOCKED", "报告生成已暂停；修复后由用户从中断处继续，不能自动反复返工或绕过校验。"));
    }
    let is_builder = task["kind"].as_str() == Some(crate::scenario::service::BUILDER_TASK_KIND);
    let builder_tools = crate::scenario::service::builder_tool_names();
    let builder_only = builder_tools
        .iter()
        .any(|t| t == &tool_id && t.starts_with("af.scenario_"))
        || tool_id.starts_with("af.extension_");
    if is_builder && !builder_tools.contains(&tool_id) {
        return denied_tool(state, &identity, &tool_id, "该工具不对场景维护执行开放");
    }
    if !is_builder && builder_only {
        return denied_tool(state, &identity, &tool_id, "业务执行不能修改场景配置");
    }
    if !is_builder && identity.role == "main" {
        if !main_coordination_tool(&tool_id) {
            return denied_tool(state, &identity, &tool_id, "主 Agent 仅理解需求、分派、验收和汇总；业务执行请委派专业或兜底 Agent");
        }
        if tool == "plan" && args["nodes"].as_array().into_iter().flatten().any(|n|
            n["assignee"].as_str().unwrap_or("main") == "main" || n["mode"] == "self" || n["ownerBasis"] == "takeover") {
            return denied_tool(state, &identity, &tool_id, "业务节点不能分配给主 Agent 或接管自做；无匹配时必须委派构建指定的兜底 Agent");
        }
    }
    if identity.role=="main" && matches!(tool.as_str(),"plan"|"plan_update"|"delegate"|"recover_execution"|"apply_requirement"|"review_result"|"deliver"|"update_assignment"|"deliver_self"|"ask_user") {
        let pending=get_json(&state.db.read_conn(),"SELECT id FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.revisionContractId') IS NOT NULL LIMIT 1",params![identity.task_id])?;
        if let Some(request)=pending { return Ok(json!({"status":"REVISION_BLOCKED","requestId":request["id"],"note":"多轮修订已暂停，系统已向用户发出确认请求；请直接结束本轮等待用户答复，不要重规划、改派绕过或再次调用 af_ask_user 重复弹窗。"})); }
    }
    let execution = execution_row(&state.db, &identity.execution_id)?;
    let mut allowed: Vec<String> = execution["allowed_tools"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    apply_runtime_tool_policy(state, &identity.role, is_builder, &mut allowed);
    if !allowed.iter().any(|t| t == &tool_id) {
        return denied_tool(
            state,
            &identity,
            &tool_id,
            &format!("tool {} is not granted to this execution", tool_id),
        );
    }
    refresh_assembly_stage(state, &identity.task_id)?;
    let stage = {
        let conn = state.db.read_conn();
        assembly_stage(&conn, &identity.task_id)?
    };
    // Scope and stage rules come from one registry; never re-list tools here.
    let business_tool = tool_registry::is_business_tool(&tool_id);
    let late_write_tool = tool_registry::is_late_write_tool(&tool_id);
    if let Some(stage) = &stage {
        if (stage["status"].as_str() == Some("active")
            || stage["status"].as_str() == Some("invalidated"))
            && business_tool
        {
            return denied_tool(
                state,
                &identity,
                &tool_id,
                "组装阶段已开始：只能读取冻结候选、确认/导出；新增检索、计算、结论或模块结果必须先退回责任模块修订",
            );
        }
    }
    let call_row = new_id("tc");
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,error,created_at,completed_at)
             VALUES (?,?,?,?,?, 'RUNNING', NULL, NULL, ?, NULL)",
            params![call_row, identity.task_id, identity.execution_id, tool_id, args.to_string(), now()],
        )?;
        tx.audit(&identity.task_id, Some(&identity.execution_id), Actor::agent(&identity.execution_id, &identity.role), "tool.started", json!({ "toolCallId": call_row, "toolId": tool_id, "argsPreview": args.to_string().chars().take(500).collect::<String>() }))?;
        Ok(())
    }).map_err(ApiError::from)?;

    let result: Result<Value> = match tool.as_str() {
        "plan" => tool_plan(state, &identity, &args),
        "plan_update" => tool_plan_update(state, &identity, &args),
        "delegate" => tool_delegate(state, &identity, &args),
        "context_read" => tool_context_read(state, &identity, &args),
        "context_commit" => tool_context_commit(state, &identity, &args),
        "progress" => tool_progress(state, &identity, &args),
        "progress_snapshot" => tool_progress_snapshot(state, &identity),
        "apply_requirement" => tool_apply_requirement(state, &identity, &args),
        "ask_user" => tool_ask_user(state, &identity, &args, &call_row).await,
        "web_search" => {
            let state = state.clone();
            let identity = identity.clone();
            let args = args.clone();
            match tokio::task::spawn_blocking(move || tool_web_search(&state, &identity, &args))
                .await
            {
                Ok(result) => result,
                Err(err) => Err(anyhow!("web search task failed: {}", err)),
            }
        }
        "web_fetch" => {
            let state = state.clone();
            let identity = identity.clone();
            let args = args.clone();
            match tokio::task::spawn_blocking(move || tool_web_fetch(&state, &identity, &args))
                .await
            {
                Ok(result) => result,
                Err(err) => Err(anyhow!("web fetch task failed: {}", err)),
            }
        }
        "material_list" => tool_material_list(state, &identity),
        // PDF parsing and source verification are CPU/blocking work, not async
        // HTTP work. Multiple analyst reads must never starve login/SSE/stop.
        "material_read" | "table_parse" | "finding_commit" | "calculate" | "submit_result"
        | "review_result" | "deliver" | "report_render" | "rag_search" => {
            let state = state.clone();
            let identity = identity.clone();
            let args = args.clone();
            let tool = tool.clone();
            match tokio::task::spawn_blocking(move || match tool.as_str() {
                "material_read" => tool_material_read(&state, &identity, &args),
                "table_parse" => tool_table_parse(&state, &identity, &args),
                "finding_commit" => tool_finding_commit(&state, &identity, &args),
                "calculate" => tool_calculate(&state, &identity, &args),
                "submit_result" => tool_submit_result(&state, &identity, &args),
                "review_result" => tool_review_result(&state, &identity, &args),
                "deliver" => tool_deliver(&state, &identity, &args),
                "rag_search" => tool_rag_search(&state, &identity, &args),
                _ => tool_report_render(&state, &identity, &args),
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(anyhow!("source/report worker failed: {error}")),
            }
        }
        "archive_report" => tool_archive_report(state, &identity, &args).await,
        "update_assignment" => tool_update_assignment(state, &identity, &args),
        "recover_execution" => tool_recover_execution(state, &identity, &args),
        "scenario_read" => tool_scenario_read(state, &identity),
        "scenario_source_list" => Ok(json!({ "sources": state.scenarios.source_list()? })),
        "scenario_source_read" => tool_scenario_source_read(state, &identity, &args),
        "scenario_propose" => tool_scenario_propose(state, &identity, &args),
        "scenario_validate" => tool_scenario_validate(state, &args),
        "scenario_diff" => tool_scenario_diff(state, &args),
        "scenario_apply" => tool_scenario_apply(state, &identity, &args),
        "extension_inspect" => Ok(json!({ "extensions": state.scenarios.extension_list()? })),
        "extension_bind" => tool_extension_bind(state, &identity, &args),
        "skill_read" => tool_skill_read(state, &args),
        "knowledge_read" => tool_knowledge_read(state, &identity, &args),
        "plugin_call" => tool_plugin_call(state, &identity, &args),
        other => Err(anyhow!("unknown AF tool: {}", other)),
    };

    let mut audit_degraded = false;
    match &result {
        Ok(value) => {
            let full_json = value.to_string();
            let preview: String = full_json.chars().take(500).collect();
            // Compact oversized read-only tool replies inside SQLite so
            // repeated web_fetch / context_read calls do not bloat the DB with
            // tens of megabytes of duplicate text (evidence IDs are preserved
            // so recent-evidence checkpoint recovery keeps working).
            let stored_result = if full_json.len() > 24_000
                && matches!(
                    tool_id.as_str(),
                    "af.web_fetch" | "af.material_read" | "af.context_read" | "af.web_search"
                ) {
                let mut compact = json!({
                    "compactedInDb": true,
                    "originalBytes": full_json.len(),
                    "preview": preview,
                });
                if let Some(ev) = value.get("evidence") {
                    if let Some(arr) = ev.as_array() {
                        compact["evidence"] = json!(arr
                            .iter()
                            .take(40)
                            .map(|item| json!({"evidenceId": item["evidenceId"]}))
                            .collect::<Vec<_>>());
                    }
                }
                if let Some(eid) = value.get("evidenceId") {
                    compact["evidenceId"] = eid.clone();
                }
                if let Some(src) = value.get("sourceArtifactVersionId") {
                    compact["sourceArtifactVersionId"] = src.clone();
                }
                if let Some(cached) = value.get("cached") {
                    compact["cached"] = cached.clone();
                }
                if let Some(engine) = value.get("engine") {
                    compact["engine"] = engine.clone();
                }
                compact.to_string()
            } else {
                full_json
            };
            if let Err(error) = state.db.write(|tx| {
                if tool_id == "af.plugin_call" {
                    tx.tx.execute(
                        "UPDATE tool_calls SET extension_digest=?, operation_id=?, connection_id=? WHERE id=?",
                        params![
                            value["pluginDigest"].as_str(),
                            value["operationId"].as_str(),
                            value["connectionId"].as_str(),
                            call_row
                        ],
                    )?;
                }
                tx.tx.execute(
                    "UPDATE tool_calls SET state='COMPLETED', result=?, completed_at=? WHERE id=?",
                    params![stored_result, now(), call_row],
                )?;
                tx.audit(&identity.task_id, Some(&identity.execution_id), Actor::agent(&identity.execution_id, &identity.role), "tool.completed", json!({ "toolCallId": call_row, "toolId": tool_id, "preview": preview }))?;
                Ok(())
            }) {
                tracing::error!(tool = %tool_id, error = %error, "tool completion state/audit write failed");
                audit_degraded = true;
            }
        }
        Err(err) => {
            let text = err.to_string();
            if let Err(error) = state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE tool_calls SET state='FAILED', error=?, completed_at=? WHERE id=?",
                    params![text, now(), call_row],
                )?;
                tx.audit(
                    &identity.task_id,
                    Some(&identity.execution_id),
                    Actor::agent(&identity.execution_id, &identity.role),
                    "tool.failed",
                    json!({ "toolCallId": call_row, "toolId": tool_id, "error": text }),
                )?;
                Ok(())
            }) {
                tracing::error!(tool = %tool_id, error = %error, "tool failure state/audit write failed");
                audit_degraded = true;
            }
        }
    }
    // A completed tool whose bookkeeping could not be persisted must tell the
    // caller the audit trail is incomplete instead of looking fully recorded.
    let result = if audit_degraded {
        result.map(|mut value| {
            if let Some(map) = value.as_object_mut() {
                map.insert(
                    "auditDegraded".into(),
                    json!({ "reason": "tool state/audit write failed; rely on the returned result only" }),
                );
            }
            value
        })
    } else {
        result
    };
    if tool_id == "af.deliver" {
        if let Err(error) = &result {
            if convergence::record_delivery_failure(state, &identity, &error.to_string()).unwrap_or(false) {
                if let Some(process) = state.real.remove(&identity.execution_id) {
                    kill_and_reap(&process);
                }
            }
        }
    }
    // A business tool may have started before the stage became active (another
    // module finished concurrently) and only now returned. Any actual write
    // invalidates the stage; rejected attempts never reach this branch.
    if result.is_ok() && late_write_tool {
        let _ = refresh_assembly_stage(state, &identity.task_id);
        let _ = invalidate_assembly_stage(state, &identity.task_id, "late_business_write");
    }
    result.map_err(ApiError::from)
}

pub(crate) fn builder_only(state: &AppState, id: &ExecIdentity) -> Result<()> {
    let task = task_row(&state.db, &id.task_id)?;
    if task["kind"].as_str() != Some(crate::scenario::service::BUILDER_TASK_KIND) {
        bail!("该工具只对场景维护执行开放");
    }
    Ok(())
}

pub(crate) fn latest_builder_draft(state: &AppState) -> Result<Value> {
    let workspace = state
        .scenarios
        .workspace()
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("workspace not initialized"))?;
    if let Some(draft) = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM scenario_drafts WHERE scenario_id=? AND status NOT IN ('APPLIED','DISCARDED') ORDER BY updated_at DESC LIMIT 1",
            params![workspace.scenario_id],
        )
    })? {
        return Ok(draft);
    }
    state
        .scenarios
        .create_draft("af-core", true)
        .map_err(|e| anyhow!(e.message))
}

pub(crate) fn tool_scenario_read(state: &AppState, id: &ExecIdentity) -> Result<Value> {
    builder_only(state, id)?;
    let draft = latest_builder_draft(state)?;
    let draft_id = draft["id"].as_str().unwrap_or("").to_string();
    let editable = state
        .scenarios
        .editable_from_draft(&draft_id)
        .map_err(|e| anyhow!(e.message))?;
    let validation = state.scenarios.validate(&editable);
    let preview = state
        .scenarios
        .preview(&draft_id)
        .map_err(|e| anyhow!(e.message))?;
    let current = state
        .scenarios
        .export_current()
        .unwrap_or_else(|_| json!({}));
    Ok(json!({
        "current": current.get("scenario").cloned().unwrap_or(Value::Null),
        "currentRevisionId": current.get("revisionId").cloned().unwrap_or(Value::Null),
        "draft": {
            "id": draft_id,
            "seq": draft["seq"],
            "status": draft["status"],
            "editable": editable,
            "gaps": editable.gaps,
            "validation": validation,
            "previewDigest": preview["previewDigest"],
            "applicable": preview["applicable"],
        },
        "sources": state.scenarios.source_list().unwrap_or_default(),
        "extensions": state.scenarios.extension_list().unwrap_or_default(),
        "roleIds": editable.roles.keys().cloned().collect::<Vec<_>>(),
    }))
}

pub(crate) fn tool_scenario_source_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    builder_only(state, id)?;
    let source_id = args["sourceId"].as_str().unwrap_or("");
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let max_chars = args["maxChars"].as_u64().unwrap_or(20000).clamp(200, 60000) as usize;
    let Some((text, row)) = state
        .scenarios
        .source_text(source_id)
        .map_err(|e| anyhow!(e.message))?
    else {
        bail!("source {} 不存在、被排除或尚未完成文本抽取", source_id);
    };
    let total = text.chars().count();
    let slice: String = text.chars().skip(offset).take(max_chars).collect();
    Ok(json!({
        "sourceId": source_id,
        "name": row["name"],
        "offset": offset,
        "totalChars": total,
        "nextOffset": if offset + slice.chars().count() < total { json!(offset + slice.chars().count()) } else { Value::Null },
        "text": slice,
        "citation": format!("source:{}#chars:{}-{}", source_id, offset, offset + slice.chars().count()),
    }))
}

pub(crate) fn tool_scenario_propose(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    builder_only(state, id)?;
    let draft = latest_builder_draft(state)?;
    let draft_id = args["draftId"]
        .as_str()
        .or_else(|| draft["id"].as_str())
        .unwrap_or("")
        .to_string();
    let seq = args["draftSeq"]
        .as_i64()
        .or_else(|| draft["seq"].as_i64())
        .unwrap_or(0);
    let patch = args.get("patch").cloned().unwrap_or_else(|| json!({}));
    let manual = args["manual"].as_bool().unwrap_or(false);
    let out = state
        .scenarios
        .patch_draft(&draft_id, seq, &patch, "af-core", manual, None)
        .map_err(|e| anyhow!("{}: {}", e.code, e.message))?;
    Ok(json!({
        "draftId": out["id"],
        "seq": out["seq"],
        "status": out["status"],
        "validation": out["validation"],
        "manualConflicts": out["manualConflicts"],
    }))
}

pub(crate) fn tool_scenario_validate(state: &AppState, args: &Value) -> Result<Value> {
    let draft_id = args["draftId"].as_str().unwrap_or("");
    let editable = if draft_id.is_empty() {
        let draft = latest_builder_draft(state)?;
        state
            .scenarios
            .editable_from_draft(draft["id"].as_str().unwrap_or(""))
            .map_err(|e| anyhow!(e.message))?
    } else {
        state
            .scenarios
            .editable_from_draft(draft_id)
            .map_err(|e| anyhow!(e.message))?
    };
    Ok(json!({ "validation": state.scenarios.validate(&editable) }))
}

pub(crate) fn tool_scenario_diff(state: &AppState, args: &Value) -> Result<Value> {
    let draft_id = args["draftId"].as_str().unwrap_or("");
    let draft = if draft_id.is_empty() {
        latest_builder_draft(state)?
    } else {
        state
            .scenarios
            .get_draft(draft_id)
            .map_err(|e| anyhow!(e.message))?
    };
    Ok(state
        .scenarios
        .diff(draft["id"].as_str().unwrap_or(""))
        .map_err(|e| anyhow!(e.message))?)
}

pub(crate) fn tool_scenario_apply(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    builder_only(state, id)?;
    let draft = latest_builder_draft(state)?;
    let draft_id = args["draftId"]
        .as_str()
        .or_else(|| draft["id"].as_str())
        .unwrap_or("")
        .to_string();
    let preview = state
        .scenarios
        .preview(&draft_id)
        .map_err(|e| anyhow!(e.message))?;
    let preview_digest = preview["previewDigest"].as_str().unwrap_or("").to_string();
    let seq = preview["draftSeq"].as_i64().unwrap_or(0);
    let auth = state.db.read(|c| {
        get_json(
            c,
            "SELECT actor_id FROM scenario_apply_authorizations
              WHERE draft_id=? AND draft_seq=? AND preview_digest=? AND consumed=0
              ORDER BY created_at DESC LIMIT 1",
            params![draft_id, seq, preview_digest],
        )
    })?;
    let Some(auth) = auth else {
        bail!("APPLY_AUTHORIZATION_REQUIRED: 用户尚未确认当前预览，不能应用")
    };
    let actor = auth["actor_id"].as_str().unwrap_or("af-core").to_string();
    let applied = state
        .scenarios
        .apply(crate::scenario::ApplyCommand {
            draft_id,
            expected_seq: seq,
            preview_digest: Some(preview_digest),
            actor_id: actor,
            source: "builder_tool".into(),
            source_ref: Some(id.execution_id.clone()),
            idempotency_key: None,
        })
        .map_err(|e| anyhow!("{}: {}", e.code, e.message))?;
    Ok(json!({ "applied": true, "revision": applied }))
}

pub(crate) fn tool_extension_bind(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    builder_only(state, id)?;
    let draft = latest_builder_draft(state)?;
    let draft_id = draft["id"].as_str().unwrap_or("").to_string();
    let seq = args["draftSeq"]
        .as_i64()
        .unwrap_or_else(|| draft["seq"].as_i64().unwrap_or(0));
    let role_id = args["roleId"].as_str().unwrap_or("");
    let extension_id = args["extensionId"].as_str().unwrap_or("");
    if role_id.is_empty() || extension_id.is_empty() {
        bail!("roleId and extensionId are required");
    }
    let out = state
        .scenarios
        .patch_draft(
            &draft_id,
            seq,
            &json!({ "roles": { role_id: { "skills": [{ "extensionId": extension_id }] } } }),
            "af-core",
            false,
            None,
        )
        .map_err(|e| anyhow!("{}: {}", e.code, e.message))?;
    Ok(json!({ "draftId": out["id"], "seq": out["seq"], "validation": out["validation"] }))
}

pub(crate) fn tool_skill_read(state: &AppState, args: &Value) -> Result<Value> {
    let extension_id = args["extensionId"]
        .as_str()
        .or_else(|| args["skillId"].as_str())
        .unwrap_or("");
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let max_chars = args["maxChars"].as_u64().unwrap_or(12000).clamp(500, 40000) as usize;
    let (content, name, status) = state
        .scenarios
        .skill_content(extension_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("skill {} not installed", extension_id))?;
    let total = content.chars().count();
    let slice: String = content.chars().skip(offset).take(max_chars).collect();
    Ok(json!({
        "extensionId": extension_id,
        "name": name,
        "status": status,
        "offset": offset,
        "totalChars": total,
        "nextOffset": if offset + slice.chars().count() < total { json!(offset + slice.chars().count()) } else { Value::Null },
        "content": slice,
    }))
}

pub(crate) fn knowledge_visible(entry: &crate::scenario::schema::KnowledgeDef, role: &str) -> bool {
    if entry.roles.is_empty() {
        return true;
    }
    entry
        .roles
        .iter()
        .any(|r| r == "all" || r == role || (role == "main" && r == "main"))
}

pub(crate) fn knowledge_priority(kind: &str) -> u8 {
    match kind {
        "rule" | "metric" => 0,
        "evidence" => 1,
        "policy" => 2,
        "snapshot" => 3,
        "method" => 4,
        "meta" => 9,
        _ => 5,
    }
}

pub(crate) fn json_schema_validate_basic(schema: &Value, args: &Value) -> Result<()> {
    if schema.is_null() || schema.as_object().map(|o| o.is_empty()).unwrap_or(true) {
        return Ok(());
    }
    if let Some(required) = schema["required"].as_array() {
        for key in required.iter().filter_map(Value::as_str) {
            if args.get(key).is_none() {
                bail!("缺少必填参数 {}", key);
            }
        }
    }
    if schema["type"].as_str() == Some("object") {
        if !args.is_object() {
            bail!("参数必须是 JSON 对象");
        }
        if schema["additionalProperties"].as_bool() == Some(false) {
            if let Some(props) = schema["properties"].as_object() {
                for key in args
                    .as_object()
                    .map(|o| o.keys().cloned().collect::<Vec<_>>())
                    .unwrap_or_default()
                {
                    if !props.contains_key(&key) {
                        bail!("不允许的参数 {}", key);
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn tool_plugin_call(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let plugin_id = args["pluginId"].as_str().unwrap_or("");
    let operation_id = args["operationId"].as_str().unwrap_or("");
    let connection_id = args["connectionId"].as_str().unwrap_or("");
    if plugin_id.is_empty() || operation_id.is_empty() || connection_id.is_empty() {
        bail!("pluginId, operationId and connectionId are required");
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let binding = effective
        .plugins
        .iter()
        .find(|p| {
            p.plugin_id == plugin_id
                && p.operation_id == operation_id
                && p.connection_id.as_deref() == Some(connection_id)
        })
        .ok_or_else(|| anyhow!("该操作未绑定到当前任务"))?;
    if binding.status == "REVOKED" {
        bail!("CONNECTION_REVOKED: 连接已撤销");
    }
    if binding.status != "READY" {
        bail!("EXTENSION_NOT_READY: 当前绑定状态为 {}", binding.status);
    }
    // Revocation and verification are checked live, so an old task cannot keep
    // using a permission that was withdrawn after it was created.
    let connection = state.db.read(|c| {
        get_json(
            c,
            "SELECT id, config, credential_ref, verify_state, revoked_at FROM scenario_connections WHERE id=?",
            params![connection_id],
        )
    })?
    .ok_or_else(|| anyhow!("连接不存在"))?;
    if connection["revoked_at"].as_str().is_some() {
        bail!("CONNECTION_REVOKED: 连接已撤销");
    }
    if connection["verify_state"].as_str() != Some("VERIFIED") {
        bail!("EXTENSION_NOT_READY: 连接尚未验证");
    }
    let version = state.db.read(|c| {
        get_json(
            c,
            "SELECT v.digest, v.manifest FROM scenario_extensions e JOIN extension_versions v ON v.id=e.extension_version_id WHERE e.id=?",
            params![plugin_id],
        )
    })?
    .ok_or_else(|| anyhow!("插件未安装"))?;
    let manifest: Value = version["manifest"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let operation = manifest["operations"]
        .as_array()
        .and_then(|a| a.iter().find(|op| op["id"].as_str() == Some(operation_id)))
        .cloned()
        .ok_or_else(|| anyhow!("插件未声明该操作"))?;
    let call_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
    json_schema_validate_basic(&operation["inputSchema"], &call_args)?;
    let config: Value = connection["config"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let base_url = config["baseUrl"].as_str().unwrap_or("");
    let path = operation["path"].as_str().unwrap_or("");
    let url = if path.is_empty() {
        base_url.to_string()
    } else if path.starts_with("http") {
        path.to_string()
    } else {
        format!("{}{}", base_url.trim_end_matches('/'), path)
    };
    if url.is_empty() {
        bail!("连接缺少服务地址");
    }
    let method = operation["method"].as_str().unwrap_or("GET").to_uppercase();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(
            operation["timeoutSeconds"].as_u64().unwrap_or(30).min(120),
        ))
        .build()
        .map_err(|e| anyhow!("http client: {}", e))?;
    let mut request = match method.as_str() {
        "GET" => {
            let query: Vec<(String, String)> = call_args
                .as_object()
                .map(|o| {
                    o.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                v.as_str()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| v.to_string()),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            client.get(&url).query(&query)
        }
        "POST" => client.post(&url).json(&call_args),
        other => bail!("首期只支持只读 GET/POST 连接器调用，收到 {}", other),
    };
    if operation["effect"].as_str().unwrap_or("read") != "read" {
        bail!("写操作需要单独的副作用授权，当前未开放");
    }
    if let Some(headers) = config["headers"].as_object() {
        for (key, value) in headers {
            if let Some(value) = value.as_str() {
                request = request.header(key, value);
            }
        }
    }
    if let Some(secret_ref) = connection["credential_ref"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        let path = state.config.data_dir.join(secret_ref);
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(secret) = serde_json::from_str::<Value>(&text) {
                if let Some(token) = secret["credential"].as_str() {
                    request = request.header("authorization", format!("Bearer {}", token));
                }
            }
        }
    }
    let response = request.send().map_err(|e| anyhow!("插件连接失败：{}", e))?;
    let status = response.status().as_u16();
    let body = response.text().unwrap_or_default();
    if !(200..300).contains(&status) {
        bail!("插件返回 HTTP {}", status);
    }
    let parsed: Value = serde_json::from_str(&body)
        .unwrap_or_else(|_| json!({ "text": body.chars().take(20000).collect::<String>() }));
    let result_text = parsed.to_string();
    let digest = crate::scenario::digest_text(&result_text);
    let truncated = result_text.chars().count() > 20000;
    Ok(json!({
        "pluginId": plugin_id,
        "pluginDigest": version["digest"],
        "operationId": operation_id,
        "connectionId": connection_id,
        "httpStatus": status,
        "effect": "read",
        "result": if truncated { json!({ "text": result_text.chars().take(20000).collect::<String>() }) } else { parsed },
        "digest": digest,
        "truncated": truncated,
        "citation": format!("plugin:{}:{}#{}", plugin_id, operation_id, &digest[..12]),
        "retrievedAt": now(),
    }))
}

/// A takeover is only credible when the previous owner's execution actually
/// ended without delivering. Values that mean "a submission exists" (`SUBMITTED`,
/// `REWORK`) or "still running/accepted" are explicitly excluded: those go to
/// review, back to the author, or are reused.
const TAKEOVER_FAILED_STATUSES: [&str; 4] = ["FAILED", "STOPPED", "DENIED", "UNKNOWN"];

pub(crate) fn takeover_execution_row(
    conn: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
) -> Result<Option<Value>> {
    Ok(get_json(
        conn,
        "SELECT id,role,status,plan_node_id,created_at,task_contract_id,task_spec_digest,predecessor_execution_id FROM executions WHERE id=? AND task_id=?",
        params![execution_id, task_id],
    )?)
}

/// Validate one takeover record against the real execution history.
///
/// `node_id` is the plan node being taken over (`None` for a plan-less delivery).
/// A takeover must resolve to the previous owner's own execution on that cargo,
/// in a state that proves it did not deliver, with recovery/re-dispatch evidence,
/// and with no pending review or accepted result that should be handled instead.
pub(crate) fn validate_takeover_record(
    state: &AppState,
    task_id: &str,
    node_id: Option<&str>,
    node_label: &str,
    assignment: &Value,
    previous_nodes: &std::collections::BTreeMap<String, String>,
    work_identity: Option<&str>,
) -> Result<()> {
    let Some(claim) = crate::task_contract::takeover_claim(assignment) else {
        return Ok(());
    };
    let previous_owner = claim["previousOwner"].as_str().unwrap_or("");
    let reason = claim["reason"].as_str().unwrap_or("");
    let from_execution = claim["fromExecutionId"].as_str();
    let from_node = claim["fromNodeId"].as_str();
    let conn = state.db.read_conn();

    // 1. Resolve the referenced node to a real prior execution.
    let execution_id = match (from_execution, from_node) {
        (Some(execution_id), maybe_node) => {
            if let Some(from_node) = maybe_node {
                if Some(from_node) != node_id {
                    bail!(
                        "{}：takeover.fromNodeId {} 不是被接管节点 {}；接管只能针对同一节点",
                        node_label,
                        from_node,
                        node_id.unwrap_or("（无节点）")
                    );
                }
            }
            execution_id.to_string()
        }
        (None, Some(from_node)) => {
            if Some(from_node) != node_id {
                bail!(
                    "{}：takeover.fromNodeId {} 必须是被接管节点本身；不能借其他节点的记录接管",
                    node_label,
                    from_node
                );
            }
            // The node must have been delegated to this owner in the plan version
            // being replaced. A node created in this submission proves nothing.
            match previous_nodes.get(from_node) {
                Some(owner) if owner == previous_owner => {}
                Some(owner) => bail!(
                    "{}：上一计划中节点 {} 由 {} 负责，不是 {}；接管依据不成立",
                    node_label,
                    from_node,
                    owner,
                    previous_owner
                ),
                None => bail!(
                    "{}：节点 {} 不是上一计划版本中的委派节点（本次新建的节点不能证明此前已尝试失败）",
                    node_label,
                    from_node
                ),
            }
            let row: Option<String> = conn
                .query_row(
                    "SELECT id FROM executions WHERE task_id=? AND plan_node_id=? AND role=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    params![task_id, from_node, previous_owner],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(row) = row else {
                bail!(
                    "{}：节点 {} 没有任何该角色的实际执行记录，不能作为接管依据；请先真实派发并处理失败",
                    node_label,
                    from_node
                );
            };
            row
        }
        (None, None) => bail!(
            "{}：takeover 缺少前序依据（fromExecutionId 或 fromNodeId），不能把首次自做记录为接管",
            node_label
        ),
    };

    // 2. The execution must belong to this owner, this cargo, and a state that
    //    proves it did not deliver.
    let Some(execution) = takeover_execution_row(&conn, task_id, &execution_id)? else {
        bail!(
            "{}：takeover 引用的执行 {} 不是本任务的历史执行",
            node_label,
            execution_id
        );
    };
    let role = execution["role"].as_str().unwrap_or("");
    let status = execution["status"].as_str().unwrap_or("");
    let execution_node = execution["plan_node_id"].as_str();
    if role != previous_owner {
        bail!(
            "{}：接管前序执行 {} 的角色是 {}，不是 {}；接管依据不成立",
            node_label,
            execution_id,
            role,
            previous_owner
        );
    }
    if execution_node != node_id {
        bail!(
            "{}：接管前序执行属于节点 {}，不是被接管节点 {}；一次失败不能授权其他节点接管",
            node_label,
            execution_node.unwrap_or("（无节点）"),
            node_id.unwrap_or("（无节点）")
        );
    }
    // The execution must belong to the professional contract being replaced.
    // A same-named node whose scope changed is a different job: its old failure
    // cannot authorize the new takeover.
    if let Some(expected) = work_identity {
        let contract_id = execution["task_contract_id"].as_str().unwrap_or("");
        let standard_digest = execution["task_spec_digest"].as_str().unwrap_or("");
        let prior_spec = {
            let row: Option<Value> = if !contract_id.is_empty() {
                get_json(
                    &conn,
                    "SELECT * FROM task_specs WHERE task_id=? AND contract_id=? ORDER BY plan_version DESC LIMIT 1",
                    params![task_id, contract_id],
                )?
            } else if !standard_digest.is_empty() {
                get_json(
                    &conn,
                    "SELECT * FROM task_specs WHERE task_id=? AND standard_digest=? ORDER BY plan_version DESC LIMIT 1",
                    params![task_id, standard_digest],
                )?
            } else {
                None
            };
            row.map(|row| crate::task_contract::spec_from_row_public(&row))
                .transpose()?
        };
        let Some(prior_spec) = prior_spec else {
            bail!(
                "{}：无法确认失败执行 {} 绑定的是哪份契约（没有契约记录）；请按当前契约重新委派并处理异常",
                node_label,
                execution_id
            );
        };
        if crate::task_contract::work_digest(&prior_spec) != expected {
            bail!(
                "{}：失败执行 {} 属于另一份工作范围（契约 {}），不能授权当前接管；同名节点换了范围请重新委派",
                node_label,
                execution_id,
                prior_spec.contract_id
            );
        }
    }

    if reason == "failed" {
        if !TAKEOVER_FAILED_STATUSES.contains(&status) {
            bail!(
                "{}：接管前序执行 {} 的状态是 {}；只有失败、停止或状态不明（{:?}）的执行才能接管。已提交待审请先审核，退回中请由原作者修订，已完成请直接复用",
                node_label,
                execution_id,
                status,
                TAKEOVER_FAILED_STATUSES
            );
        }
        // Recovery/re-dispatch evidence, not free text.
        let recovered: i64 = conn.query_row(
            "SELECT COUNT(*) FROM recovery_operations WHERE task_id=? AND execution_id=?",
            params![task_id, execution_id],
            |r| r.get(0),
        )?;
        let attempts: i64 = conn.query_row(
            "SELECT COUNT(*) FROM executions WHERE task_id=? AND role=? AND plan_node_id IS ?",
            params![task_id, previous_owner, node_id],
            |r| r.get(0),
        )?;
        if recovered == 0 && attempts < 2 {
            bail!(
                "{}：执行 {} 没有任何恢复或重派记录；请先 af_recover_execution 恢复或重新派发，再考虑接管",
                node_label,
                execution_id
            );
        }
    } else if reason == "blocked" {
        if status != "BLOCKED" {
            bail!(
                "{}：blocked 接管要求前序执行处于 BLOCKED（已向用户提交阻塞请求），当前为 {}；若已提交结果请走审核",
                node_label,
                status
            );
        }
        let requests: i64 = conn.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND execution_id=?",
            params![task_id, execution_id],
            |r| r.get(0),
        )?;
        if requests == 0 {
            bail!(
                "{}：blocked 接管缺少用户决策请求记录（human_requests，执行 {}）；请先记录阻塞并请用户决定",
                node_label,
                execution_id
            );
        }
    } else {
        bail!("{}：takeover.reason 只能是 failed 或 blocked", node_label);
    }

    // 3. The referenced attempt must be the current end of the dispatch chain.
    //    A later rework or submission means the earlier failure is history.
    let latest: Option<(String, String)> = conn
        .query_row(
            "SELECT id,status FROM executions WHERE task_id=? AND role=? AND plan_node_id IS ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![task_id, previous_owner, node_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((latest_id, latest_status)) = latest {
        if latest_id != execution_id {
            let detail = match latest_status.as_str() {
                "REWORK" => {
                    "该节点有退回原作者修订的执行；历史失败不能授权接管，请由原作者修订或按标准验收"
                }
                "SUBMITTED" => "该节点已有新的提交待审核；先审核或退回原作者",
                "ACTIVE" => "该节点仍有进行中的执行；先处理该执行",
                "ACCEPTED" => "该节点已有已验收成果；直接复用或由原作者修订",
                _ => "引用的执行不是该节点该角色的最近一次执行；请按当前执行链处理",
            };
            bail!(
                "{}：{}（最近一次执行 {} 状态 {}）",
                node_label,
                detail,
                latest_id,
                latest_status
            );
        }
    }
    // Anything already submitted belongs to review first. Accepted work of the
    // previous owner itself must be reused or revised by that owner.
    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM execution_results WHERE task_id=? AND plan_node_id IS ? AND review_state='PENDING'",
        params![task_id, node_id],
        |r| r.get(0),
    )?;
    let accepted: i64 = conn.query_row(
        "SELECT COUNT(*) FROM execution_results r JOIN executions e ON e.id=r.execution_id
          WHERE r.task_id=? AND r.plan_node_id IS ? AND e.role=? AND r.review_state IN ('ACCEPTED','VERIFIED')",
        params![task_id, node_id, previous_owner],
        |r| r.get(0),
    )?;
    if pending > 0 {
        bail!(
            "{}：该节点已有提交待审核；请先审核或按标准退回原作者，不能跳过审核直接接管",
            node_label
        );
    }
    if accepted > 0 {
        bail!(
            "{}：该节点已有已验收成果；请直接复用，或由原作者显式发起修订，不能接管重做",
            node_label
        );
    }
    Ok(())
}

/// Validate the takeover evidence of every node in a submitted plan.
///
/// A submission inherits a previously validated takeover record only when both
/// the contract identity and the assignment record are unchanged (an identical
/// re-plan). Anything else — new owner, new scope, new standards, new evidence —
/// is validated again against the real execution history.
pub(crate) fn validate_takeover_claims(
    state: &AppState,
    task_id: &str,
    specs: &[crate::task_contract::TaskSpec],
    previous_specs: &std::collections::BTreeMap<String, crate::task_contract::TaskSpec>,
) -> Result<()> {
    let previous: std::collections::BTreeMap<String, String> = previous_specs
        .iter()
        .map(|(node_id, spec)| (node_id.clone(), spec.assignee.clone()))
        .collect();
    for spec in specs {
        if crate::task_contract::takeover_claim(&spec.basis["assignment"]).is_none() {
            continue;
        }
        let inherited = previous_specs.get(&spec.node_id).is_some_and(|previous| {
            previous.contract_id == spec.contract_id
                && previous.basis["assignment"] == spec.basis["assignment"]
        });
        if inherited {
            continue;
        }
        // Taking over different work is not taking over the previous owner's job.
        match previous_specs.get(&spec.node_id) {
            Some(previous)
                if crate::task_contract::work_digest(previous)
                    == crate::task_contract::work_digest(spec) => {}
            Some(_) => bail!(
                "节点 {}：本次的工作范围、输入或标准与上一版契约不一致；旧执行不能授权新范围接管，请按新范围重新委派并处理异常",
                spec.node_id
            ),
            None => bail!(
                "节点 {}：上一计划版本中没有可接管的前序契约（首次计划不能声明接管）",
                spec.node_id
            ),
        }
        let label = format!("节点 {}", spec.node_id);
        let work_identity = crate::task_contract::work_digest(spec);
        validate_takeover_record(
            state,
            task_id,
            Some(spec.node_id.as_str()),
            &label,
            &spec.basis["assignment"],
            &previous,
            Some(&work_identity),
        )?;
    }
    Ok(())
}

pub(crate) fn tool_plan(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_plan is main-only");
    }
    crate::intent::guard_report_flow(state, id, "af_plan")?;
    let raw_nodes = args["nodes"].as_array().cloned().unwrap_or_default();
    if raw_nodes.is_empty() {
        bail!("nodes required");
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let requirement = state.db.requirement_version(&id.task_id)?;
    // Load the previous contract before rebuilding specs. Main-agent replans
    // often repeat the same stable node ids while omitting moduleId, and after
    // a partial requirement change only affected nodes lose their task_specs:
    // unaffected locked nodes can be inherited verbatim (either via explicit
    // keepExisting=true or by omitting them when partial pending specs exist).
    let (previous_specs, previous_nodes, previous_node_rows, starts_new_round) = {
        let conn = state.db.read_conn();
        let previous_version = crate::task_contract::current_plan_version(&conn, &id.task_id);
        if previous_version <= 0 {
            (
                std::collections::BTreeMap::new(),
                std::collections::BTreeMap::new(),
                Vec::new(),
                false,
            )
        } else {
            // The plan version this task is running belongs to the user request
            // that opened it. Once a later request arrives, the previous round
            // is history: carry nothing over and let the new plan stand alone.
            let latest_request = goal_completion::latest_request(&conn, &id.task_id)?;
            let bound_request: Option<String> = conn
                .query_row(
                    "SELECT source_message_id FROM plan_versions WHERE task_id=? AND version=?",
                    params![id.task_id, previous_version],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            let starts_new_round = latest_request.is_string()
                && bound_request.is_some_and(|bound| bound != latest_request.as_str().unwrap_or(""));
            let rows = get_all_json(
                &conn,
                "SELECT * FROM task_specs WHERE task_id=? AND plan_version=?",
                params![id.task_id, previous_version],
            )?;
            let mut contracts = std::collections::BTreeMap::new();
            for row in rows {
                let parsed = crate::task_contract::spec_from_row_public(&row)?;
                contracts.insert(parsed.node_id.clone(), parsed);
            }
            let rows = get_all_json(
                &conn,
                "SELECT node_id,title,assignee,status,deps,execution_id FROM plan_nodes WHERE task_id=? AND plan_version=? ORDER BY rowid",
                params![id.task_id, previous_version],
            )?;
            let mut by_node = std::collections::BTreeMap::new();
            for row in &rows {
                by_node.insert(
                    row["node_id"].as_str().unwrap_or("").to_string(),
                    (
                        row["status"].as_str().unwrap_or("").to_string(),
                        row["execution_id"].as_str().map(str::to_string),
                    ),
                );
            }
            (contracts, by_node, rows, starts_new_round)
        }
    };
    let mut seen_input_ids = std::collections::BTreeSet::new();
    for node in &raw_nodes {
        let node_id = node["nodeId"].as_str().unwrap_or("").trim();
        if node_id.is_empty() {
            bail!("计划节点缺少 nodeId");
        }
        if !seen_input_ids.insert(node_id.to_string()) {
            bail!("计划节点 {} 重复", node_id);
        }
    }
    let has_pending_spec_nodes = !previous_specs.is_empty()
        && previous_node_rows.iter().any(|row| {
            let nid = row["node_id"].as_str().unwrap_or("");
            !previous_specs.contains_key(nid)
        });
    let mut nodes: Vec<Value> = Vec::new();
    let mut preserved_specs: std::collections::BTreeMap<String, crate::task_contract::TaskSpec> =
        std::collections::BTreeMap::new();
    let mut preserved_ids = std::collections::BTreeSet::new();
    let keep_node_json = |row: &Value, spec: &crate::task_contract::TaskSpec| -> Value {
        let deps: Value = row["deps"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!([]));
        let mut obj = json!({
            "nodeId": spec.node_id,
            "title": row["title"].as_str().unwrap_or(&spec.node_id),
            "assignee": spec.assignee,
            "deps": deps,
            "keepExisting": true,
        });
        if let Some(module_id) = &spec.module_id {
            obj["moduleId"] = json!(module_id);
        }
        obj
    };
    // When a partial requirement change left unaffected nodes with frozen specs
    // and cleared only affected nodes' specs, auto-inherit omitted unaffected
    // nodes in their original order so the caller does not have to re-dictate
    // locked contracts (which would drift digests or hit TASK_SCOPE_LOCKED).
    if has_pending_spec_nodes && !starts_new_round {
        for row in &previous_node_rows {
            let nid = row["node_id"].as_str().unwrap_or("");
            if !seen_input_ids.contains(nid) {
                if let Some(prev_spec) = previous_specs.get(nid) {
                    let mut inherited = prev_spec.clone();
                    inherited.requirement_version = requirement;
                    inherited.basis["requirementVersion"] = json!(requirement);
                    nodes.push(keep_node_json(row, &inherited));
                    preserved_specs.insert(nid.to_string(), inherited);
                    preserved_ids.insert(nid.to_string());
                }
            }
        }
    }
    for mut node in raw_nodes {
        let node_id = node["nodeId"].as_str().unwrap_or("").trim().to_string();
        if node["keepExisting"].as_bool() == Some(true) {
            let Some(prev_spec) = previous_specs.get(&node_id) else {
                bail!(
                    "节点 {} 没有可沿用的当前契约，不能设置 keepExisting=true；请完整声明该节点的范围、依据、输入、依赖和验收标准",
                    node_id
                );
            };
            let row = previous_node_rows
                .iter()
                .find(|r| r["node_id"].as_str() == Some(node_id.as_str()));
            let mut inherited = prev_spec.clone();
            inherited.requirement_version = requirement;
            inherited.basis["requirementVersion"] = json!(requirement);
            let node_json = if let Some(row) = row {
                keep_node_json(row, &inherited)
            } else {
                let mut obj = json!({
                    "nodeId": inherited.node_id,
                    "title": node["title"].as_str().unwrap_or(&inherited.node_id),
                    "assignee": inherited.assignee,
                    "deps": inherited.basis["deps"].clone(),
                    "keepExisting": true,
                });
                if let Some(module_id) = &inherited.module_id {
                    obj["moduleId"] = json!(module_id);
                }
                obj
            };
            nodes.push(node_json);
            preserved_specs.insert(node_id.clone(), inherited);
            preserved_ids.insert(node_id);
            continue;
        }
        let omitted_module = node
            .as_object()
            .is_some_and(|object| !object.contains_key("moduleId"));
        if omitted_module {
            if let Some(module_id) = previous_specs
                .get(&node_id)
                .and_then(|previous| previous.module_id.as_deref())
            {
                node["moduleId"] = json!(module_id);
            }
        }
        nodes.push(node);
    }
    // Validate the merged graph before persisting anything: duplicate ids,
    // unknown or self dependencies and cycles would otherwise surface only at
    // delegation.
    let mut node_ids = std::collections::BTreeSet::new();
    for node in &nodes {
        let node_id = node["nodeId"].as_str().unwrap_or("").trim();
        if node_id.is_empty() {
            bail!("计划节点缺少 nodeId");
        }
        if !node_ids.insert(node_id.to_string()) {
            bail!("计划节点 {} 重复", node_id);
        }
    }
    for node in &nodes {
        let node_id = node["nodeId"].as_str().unwrap_or("");
        for dep in node["deps"].as_array().into_iter().flatten() {
            let dep = dep.as_str().unwrap_or("");
            if dep == node_id {
                bail!("计划节点 {} 不能依赖自身", node_id);
            }
            if !node_ids.contains(dep) {
                bail!("计划节点 {} 依赖了不存在的节点 {}", node_id, dep);
            }
        }
    }
    fn has_cycle(
        node: &str,
        graph: &std::collections::BTreeMap<String, Vec<String>>,
        visiting: &mut std::collections::BTreeSet<String>,
        done: &mut std::collections::BTreeSet<String>,
    ) -> bool {
        if done.contains(node) {
            return false;
        }
        if !visiting.insert(node.to_string()) {
            return true;
        }
        for dep in graph.get(node).into_iter().flatten() {
            if has_cycle(dep, graph, visiting, done) {
                return true;
            }
        }
        visiting.remove(node);
        done.insert(node.to_string());
        false
    }
    let graph: std::collections::BTreeMap<String, Vec<String>> = nodes
        .iter()
        .map(|node| {
            (
                node["nodeId"].as_str().unwrap_or("").to_string(),
                node["deps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
            )
        })
        .collect();
    let mut visiting = std::collections::BTreeSet::new();
    let mut done = std::collections::BTreeSet::new();
    for node_id in graph.keys() {
        if has_cycle(node_id, &graph, &mut visiting, &mut done) {
            bail!("计划依赖存在循环，涉及节点 {}", node_id);
        }
    }
    let mut specs = Vec::new();
    for node in &nodes {
        let node_id = node["nodeId"].as_str().unwrap_or("");
        if let Some(inherited) = preserved_specs.get(node_id) {
            specs.push(inherited.clone());
            continue;
        }
        if node.get("moduleIds").is_some() {
            bail!("节点 {} 当前只支持一个 moduleId；承担多个模块时请拆分节点，各自绑定标准与依赖", node["nodeId"]);
        }
        let mut spec =
            crate::task_contract::build_spec(&effective, &id.task_id, node, requirement)?;
        // Dependency versions are part of what this delivery is judged against.
        spec.basis["deps"] = node["deps"].clone();
        spec.standard_digest = crate::task_contract::standard_digest(&spec);
        spec.contract_id =
            crate::task_contract::contract_id(&id.task_id, &spec.node_id, &spec.standard_digest);
        specs.push(spec);
    }
    // A required business node on a build task must have a deliverable module
    // and a frozen section mapping. Otherwise its result can finish review but
    // can never be adopted into the final document. Reject it at planning time
    // instead of discovering the dead end after the work is done.
    let module_flow = {
        let conn = state.db.read_conn();
        task_module_flow(&conn, &id.task_id)?
    };
    // Enforce module binding for every required node when the plan is actually
    // a module plan. An all-null plan with only main-agent narrative steps is a
    // Only enforce full-coverage module binding when the frozen build explicitly
    // declares `coverage == "full"` and the plan is not narrowed. Under module-
    // scoped or demand-driven plans, `moduleId` is an optional preset shortcut
    // so custom topic nodes (e.g. industry reports, cross-entity comparisons)
    // can be planned, executed and delivered without forcing unrelated modules.
    let explicit_full_coverage = effective
        .build_report
        .as_ref()
        .is_some_and(|report| report.plan.coverage == "full");
    let has_module = specs.iter().any(|spec| spec.module_id.is_some());
    let has_delegated_required = specs.iter().any(|spec| {
        spec.basis["deliveryRequired"].as_bool().unwrap_or(true) && spec.assignee != "main"
    });
    if module_flow && explicit_full_coverage && args["deliveryScope"] != "focused" && (has_module || has_delegated_required) {
        if let Some(report) = effective.build_report.as_ref() {
            for spec in &specs {
                let required = spec.basis["deliveryRequired"].as_bool().unwrap_or(true);
                if !required {
                    continue;
                }
                let Some(module_id) = spec.module_id.as_deref() else {
                    bail!(
                        "PLAN_NODE_WITHOUT_DELIVERY_MODULE：节点 {} 需要交付，但未绑定构建模块，无法生成冻结章节。请选择保留模块，或明确标记 deliveryRequired=false 作为内部步骤",
                        spec.node_id
                    );
                };
                if !report
                    .retained_modules
                    .iter()
                    .any(|module| module.id == module_id)
                {
                    bail!(
                        "PLAN_NODE_MODULE_NOT_RETAINED：节点 {} 绑定的模块 {} 不在当前构建保留模块中，无法交付；请改用保留模块或标记为内部步骤",
                        spec.node_id,
                        module_id
                    );
                }
            }
        }
    }
    // Validate any explicit `moduleId` that was chosen as a preset shortcut.
    if let Some(report) = effective.build_report.as_ref() {
        for spec in &specs {
            if let Some(module_id) = spec.module_id.as_deref() {
                if !report
                    .retained_modules
                    .iter()
                    .any(|module| module.id == module_id)
                {
                    let valid = report
                        .retained_modules
                        .iter()
                        .map(|m| m.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    bail!(
                        "PLAN_NODE_MODULE_NOT_RETAINED：节点 {} 绑定的模块 {} 不在当前构建保留模块中（可选预设：{}）",
                        spec.node_id,
                        module_id,
                        valid
                    );
                }
            }
        }
    }
    // Keep `deliveryScope` purely for backward compatibility with legacy tests
    // and full-coverage builds; new plans default to demand-driven without
    // requiring the coordinator to classify full vs focused.
    let explicit_scope = args["deliveryScope"].as_str();
    if let Some(scope) = explicit_scope {
        if !matches!(scope, "full" | "focused") {
            bail!("deliveryScope 必须是 full 或 focused");
        }
    }
    let delivery_scope = explicit_scope.unwrap_or("full");
    let scope_reason = args["scopeReason"].as_str().unwrap_or("").trim();
    if explicit_scope == Some("focused") && scope_reason.is_empty() {
        bail!("限定任务范围须填写 scopeReason，说明本次用户目标；不能借此省略已承诺完整报告的要求");
    }
    if let Some(report) = &effective.build_report {
        if report.plan.coverage == "full" && delivery_scope == "full" {
            let mut gaps = Vec::new();
            for module in &report.retained_modules {
                let owners: Vec<_> = specs.iter().filter(|spec| {
                    spec.module_id.as_deref() == Some(module.id.as_str())
                        && spec.basis["deliveryRequired"].as_bool().unwrap_or(true)
                }).collect();
                if owners.len() != 1 {
                    gaps.push(format!("{}（{}）：需要一个负责节点，实际 {}；标准 {}",
                        module.id, module.title, owners.len(), module.standard_refs.join("、")));
                }
            }
            if !gaps.is_empty() {
                bail!("PLAN_COVERAGE_INCOMPLETE：完整交付的责任覆盖不全：{}。每个节点当前只支持一个 moduleId；合写章节不能替代标准绑定，请拆为分别绑定模块的节点并保留冻结依赖。", gaps.join("；"));
            }
        }
    }
    for spec in &mut specs {
        if preserved_ids.contains(&spec.node_id) {
            continue;
        }
        spec.basis["deliveryScope"] = json!(delivery_scope);
        spec.basis["scopeReason"] = json!(scope_reason);
        // Protocol negotiation keeps old clients/contracts readable. The shipped
        // bridge always requests v1; an established v1 plan cannot downgrade.
        if args["workProtocol"]=="scoped-v1" {
            spec.basis["revisionPolicy"] = json!("targeted-patch-v1");
        }
        spec.standard_digest = crate::task_contract::standard_digest(spec);
        spec.contract_id = crate::task_contract::contract_id(&id.task_id, &spec.node_id, &spec.standard_digest);
    }
    // A frozen module dependency must be represented in the plan as a real
    // dependency on the node that carries that module. Build-time closure alone
    // is not enough: execution must know the upstream result it is based on.
    let module_nodes: std::collections::BTreeMap<String, String> = nodes
        .iter()
        .filter_map(|node| {
            Some((
                node["moduleId"].as_str()?.to_string(),
                node["nodeId"].as_str()?.to_string(),
            ))
        })
        .collect();
    if let Some(report) = effective.build_report.as_ref() {
        let mut dependency_gaps = Vec::new();
        for spec in &specs {
            let Some(module_id) = spec.module_id.as_deref() else {
                continue;
            };
            let Some(module) = report.retained_modules.iter().find(|m| m.id == module_id) else {
                continue;
            };
            let declared: Vec<String> = spec.basis["deps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            for dep_module in &module.depends_on {
                let Some(dep_node) = module_nodes.get(dep_module) else {
                    dependency_gaps.push(format!(
                        "模块 {} 依赖模块 {}，但计划中没有承担该模块的节点",
                        module_id,
                        dep_module
                    ));
                    continue;
                };
                if !declared.contains(dep_node) {
                    dependency_gaps.push(format!(
                        "节点 {} 必须声明对模块 {} 的依赖（节点 {}），不能省略冻结模块依赖",
                        spec.node_id,
                        dep_module,
                        dep_node
                    ));
                }
            }
        }
        if !dependency_gaps.is_empty() {
            bail!("PLAN_DEPENDENCIES_INCOMPLETE：{}", dependency_gaps.join("；"));
        }
    }
    // Preserve completion (and live execution links) for nodes whose contract
    // content did not change. Re-submitting the whole DAG must not silently
    // reset unrelated finished modules to PENDING.
    // A takeover record is only credible with a real prior owner and the same
    // work: an identical re-plan inherits the validated record, anything else is
    // checked against the execution history.
    validate_takeover_claims(&state, &id.task_id, &specs, &previous_specs)?;

    let spec_by_node: std::collections::BTreeMap<String, String> = specs
        .iter()
        .map(|spec| (spec.node_id.clone(), spec.contract_id.clone()))
        .collect();
    let now = now();
    let mut carried_done: Vec<String> = Vec::new();
    let version: i64 = state.db.write(|tx| {
        scoped_work::preserve_question_scope(&tx.tx,&id.task_id,&specs)?;
        crate::execution_history::archive_current(&tx.tx, &id.task_id, &now)?;
        let version: i64 = tx.tx.query_row(
            "SELECT COALESCE(MAX(version),0)+1 FROM plan_versions WHERE task_id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        tx.tx.execute(
            "INSERT INTO plan_versions (id,task_id,version,digest,created_by,created_at) VALUES (?,?,?,?, 'main', ?)",
            params![new_id("plan"), id.task_id, version, crate::scenario::digest_text(&serde_json::to_string(&nodes)?), now],
        )?;
        crate::execution_history::record_context(&tx.tx, &id.task_id, version)?;
        for node in &nodes {
            let node_id = node["nodeId"].as_str().unwrap_or("");
            let deps = node["deps"].as_array().cloned().unwrap_or_default();
            let unchanged = previous_specs
                .get(node_id)
                .map(|previous| &previous.contract_id)
                .zip(spec_by_node.get(node_id))
                .is_some_and(|(old, new)| old == new);
            let previous = previous_nodes.get(node_id);
            let carried = !starts_new_round
                && unchanged
                && previous.is_some_and(|(status, _)| {
                    matches!(
                        status.as_str(),
                        "DONE" | "done" | "COMPLETED" | "completed" | "RUNNING" | "WAITING" | "SUBMITTED"
                    )
                });
            let (status, execution_id) = if carried {
                let (status, execution_id) = previous.unwrap();
                if matches!(status.as_str(), "DONE" | "done" | "COMPLETED" | "completed") {
                    carried_done.push(node_id.to_string());
                }
                (status.clone(), execution_id.clone())
            } else {
                ("PENDING".to_string(), None)
            };
            tx.tx.execute(
                "INSERT INTO plan_nodes (id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at)
                 VALUES (?,?,?,?,?,?,?,?, (SELECT requirement_version FROM tasks WHERE id=?), ?, ?)",
                params![new_id("node"), id.task_id, version, node_id, node["title"].as_str().unwrap_or(node_id), node["assignee"].as_str().unwrap_or("main"), status, serde_json::to_string(&deps)?, id.task_id, execution_id, now],
            )?;
        }
        for spec in &specs {
            crate::task_contract::store_spec(&tx.tx, &id.task_id, version, spec, &now)?;
        }
        tx.tx.execute("UPDATE tasks SET plan_version=?, updated_at=? WHERE id=?", params![version, now, id.task_id])?;
        // A carried completion remains valid only if its own contract AND its
        // recorded dependency results are still applicable under this plan.
        for node_id in &carried_done {
            if valid_result_for_node(&tx.tx, &id.task_id, node_id)?.is_none() {
                tx.tx.execute(
                    "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?",
                    params![now, id.task_id, version, node_id],
                )?;
            }
        }
        // Close the review lifecycle of submissions that belonged to removed or
        // re-contracted nodes. They remain in the audit trail as SUPERSEDED and
        // can no longer block or be accepted by the current plan.
        tx.tx.execute(
            "UPDATE execution_results SET review_state='SUPERSEDED'
              WHERE task_id=? AND review_state='PENDING'
                AND plan_node_id IS NOT NULL
                AND (plan_node_id NOT IN (SELECT node_id FROM plan_nodes WHERE task_id=? AND plan_version=?)
                     OR task_contract_id IS NOT (SELECT contract_id FROM task_specs s WHERE s.task_id=? AND s.plan_version=? AND s.node_id=execution_results.plan_node_id))",
            params![id.task_id, id.task_id, version, id.task_id, version],
        )?;
        // Replacing a contract can invalidate an already assembled delivery even
        // when no result row changed yet.
        revalidate_task_deliveries(&tx.tx, &id.task_id)?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "plan.updated", json!({ "version": version, "nodes": nodes, "contracts": specs.iter().map(|s| json!({"nodeId": s.node_id, "mode": s.mode, "assignee": s.assignee, "decisionReason": s.basis["decisionReason"], "assignment": s.basis["assignment"], "standardDigest": s.standard_digest, "contractId": s.contract_id, "standards": s.standards.iter().map(|x| x.id.clone()).collect::<Vec<_>>()})).collect::<Vec<_>>() }))?;
        Ok(version)
    })?;
    Ok(json!({
        "version": version,
        "nodes": nodes,
        "contracts": specs.iter().map(|s| json!({
            "nodeId": s.node_id,
            "mode": s.mode,
            "assignee": s.assignee,
            "decisionReason": s.basis["decisionReason"],
            "assignment": s.basis["assignment"],
            "assignmentSummary": crate::task_contract::assignment_summary(&s.basis),
            "standardDigest": s.standard_digest,
            "standards": s.standards,
        })).collect::<Vec<_>>(),
        "hint": "委派使用当前标准版本：提交需逐项回应必需标准，验收需按同一版本逐项记录结论。"
    }))
}

pub(crate) fn dependency_blocker(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<String>> {
    let deps: Option<String> = conn
        .query_row(
            "SELECT deps FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![task_id, node_id, task_id],
            |row| row.get(0),
        )
        .ok();
    let Some(deps) = deps else {
        return Ok(Some(format!("节点 {} 不在当前计划中", node_id)));
    };
    let deps: Vec<String> = serde_json::from_str(&deps).unwrap_or_default();
    for dep in deps {
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![task_id, dep, task_id],
                |row| row.get(0),
            )
            .ok();
        // Only a completed node satisfies a dependency. Cancelling or skipping
        // work does not create a valid dependency result; re-plan the dependent
        // node instead of silently accepting a missing upstream delivery.
        if !matches!(
            status.as_deref(),
            Some("DONE") | Some("done") | Some("COMPLETED") | Some("completed")
        ) {
            return Ok(Some(format!(
                "依赖节点 {} 尚未完成（{}）",
                dep,
                status.unwrap_or_else(|| "缺失".into())
            )));
        }
    }
    Ok(None)
}

/// Current contract of a node (current plan version). `None` means the node is
/// not part of the current plan, so any earlier contract of it is superseded.
pub(crate) fn current_spec(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<crate::task_contract::TaskSpec>> {
    crate::task_contract::load_spec(conn, task_id, node_id)
}

/// A result or execution may only proceed while its bound contract content is
/// still the one the current plan holds for that node. Historical contracts are
/// kept for audit, not as a way to satisfy a newer plan.
pub(crate) fn require_current_contract(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
    contract_id: &str,
    digest: &str,
    what: &str,
) -> Result<crate::task_contract::TaskSpec> {
    let current = current_spec(conn, task_id, node_id)?.ok_or_else(|| {
        anyhow!(
            "{}绑定的节点 {} 已不在当前计划中，旧契约已失效；请按当前计划重新规划并下发",
            what,
            node_id
        )
    })?;
    if !crate::task_contract::contract_is_current(&current, contract_id, digest) {
        bail!(
            "{}基于已被替代的契约（{}），当前契约为 {}；旧结果不能提交或验收，请按当前标准重新执行",
            what,
            if contract_id.is_empty() {
                digest.chars().take(12).collect::<String>()
            } else {
                contract_id.chars().take(16).collect::<String>()
            },
            current.contract_id.chars().take(16).collect::<String>()
        );
    }
    Ok(current)
}

pub(crate) fn result_dependency_refs(row: &Value) -> Vec<Value> {
    row["dependency_refs"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default()
}

pub(crate) fn result_finding_refs(row: &Value) -> Vec<String> {
    row["finding_refs"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .unwrap_or_default()
}

pub(crate) fn current_node_status(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT status FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![task_id, node_id, task_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Dependencies come from the verified frozen candidate for v2 rows; the live
/// column is only an identity copy whose equality was checked by integrity.
pub(crate) fn verified_dependencies(
    conn: &rusqlite::Connection,
    task_id: &str,
    row: &Value,
) -> Result<Vec<Value>> {
    let (_, candidate) = verified_candidate(conn, task_id, row)?;
    if let Some(candidate) = candidate {
        return Ok(candidate["dependencies"]
            .as_array()
            .cloned()
            .unwrap_or_default());
    }
    Ok(result_dependency_refs(row))
}

/// A result is applicable only while every upstream result it recorded is still
/// the node's current applicable version. This makes completed work stop
/// justifying downstream deliveries as soon as an upstream module is replaced.
pub(crate) fn candidate_render_claims(candidate: &Value) -> Vec<Value> {
    candidate["findings"].as_array().into_iter().flatten().flat_map(|finding| {
        finding["claims"].as_array().into_iter().flatten().map(|claim| {
            let mut claim = claim.clone();
            claim["_reportFindingId"] = finding["id"].clone();
            claim
        }).collect::<Vec<_>>()
    }).collect()
}

pub(crate) fn candidate_conflict_claims(candidate: &Value) -> Vec<Value> {
    let mut claims = candidate_render_claims(candidate);
    for claim in &mut claims {
        claim["_reviewStandardIds"] = json!(candidate["standardResponses"].as_array()
            .into_iter().flatten().filter(|response| response["findingRefs"].as_array()
                .is_some_and(|refs| refs.contains(&claim["_reportFindingId"])))
            .filter_map(|response| response["standardId"].as_str()).collect::<Vec<_>>());
    }
    claims
}

pub(crate) fn verify_candidate_claim_consistency(
    conn: &rusqlite::Connection, task_id: &str, result_id: &str, candidate: &Value,
) -> Result<()> {
    let assumptions = registered_calculation_assumptions(conn, task_id)?;
    let conflicts = crate::delivery::claim_conflicts_with_assumptions(
        &[(result_id.to_owned(), candidate_conflict_claims(candidate))], &assumptions,
    );
    if !conflicts.is_empty() {
        bail!("RESULT_CLAIM_CONFLICT：同一候选包含互相矛盾的有效结论，不能验收。按 findingId 与 standardIds 一次退回所有受影响标准；修订时用 revision.findingReplacements 替换旧引用，并同步正文和表格：{}", serde_json::to_string(&conflicts)?);
    }
    Ok(())
}

pub(crate) fn result_dependencies_valid(
    conn: &rusqlite::Connection,
    task_id: &str,
    row: &Value,
    visited: &mut std::collections::BTreeSet<String>,
    valid: &mut std::collections::HashMap<String, Value>,
    valid_basis: &mut std::collections::HashSet<String>,
) -> Result<bool> {
    let dependencies = match verified_dependencies(conn, task_id, row) {
        Ok(dependencies) => dependencies,
        Err(_) => return Ok(false),
    };
    for dep in dependencies {
        let node = dep["nodeId"].as_str().unwrap_or("");
        let result_id = dep["resultId"].as_str().unwrap_or("");
        if node.is_empty() || result_id.is_empty() {
            return Ok(false);
        }
        let Some(dep_row) = get_json(
            conn,
            "SELECT * FROM execution_results WHERE id=? AND task_id=?",
            params![result_id, task_id],
        )?
        else {
            return Ok(false);
        };
        if dep_row["plan_node_id"].as_str() != Some(node)
            || dep_row["version"].as_i64() != dep["version"].as_i64()
            || dep_row["standard_digest"].as_str() != dep["standardDigest"].as_str()
        {
            return Ok(false);
        }
        if !matches!(
            current_node_status(conn, task_id, node)?.as_deref(),
            Some("DONE") | Some("done") | Some("COMPLETED") | Some("completed")
        ) {
            return Ok(false);
        }
        // A downstream result is only applicable while the upstream frozen
        // basis (integrity, evidence digest, artifact version) is still valid.
        if !valid_basis.contains(result_id) {
            if result_basis_applicable(conn, task_id, &dep_row).is_err() {
                return Ok(false);
            }
            valid_basis.insert(result_id.to_string());
        }
        let current = valid_result_for_node_guard(conn, task_id, node, visited, valid, valid_basis)?;
        let Some(current) = current else { return Ok(false); };
        if current["id"].as_str() != Some(result_id)
            && !convergence::presentation_equivalent(conn, task_id, &dep_row, &current)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn valid_result_for_node_guard(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
    visiting: &mut std::collections::BTreeSet<String>,
    valid: &mut std::collections::HashMap<String, Value>,
    valid_basis: &mut std::collections::HashSet<String>,
) -> Result<Option<Value>> {
    // Cache only successfully checked subtrees during this one read. Shared
    // dependencies need not rehash their frozen candidates on every DAG path.
    // Cycle-dependent failures are never cached, and no cache survives a write.
    if visiting.contains(node_id) {
        return Ok(None);
    }
    if let Some(row) = valid.get(node_id) {
        return Ok(Some(row.clone()));
    }
    visiting.insert(node_id.to_string());
    let result = (|| -> Result<Option<Value>> {
        let Some(current) = current_spec(conn, task_id, node_id)? else {
            return Ok(None);
        };
        let rows = get_all_json(
            conn,
            "SELECT * FROM execution_results
              WHERE task_id=? AND plan_node_id=? AND review_state IN ('ACCEPTED','VERIFIED')
              ORDER BY created_at DESC, rowid DESC",
            params![task_id, node_id],
        )?;
        for row in rows {
            if !crate::task_contract::contract_is_current(
                &current,
                row["task_contract_id"].as_str().unwrap_or(""),
                row["standard_digest"].as_str().unwrap_or(""),
            ) {
                continue;
            }
            let result_id = row["id"].as_str().unwrap_or("");
            if !valid_basis.contains(result_id) {
                if result_basis_applicable(conn, task_id, &row).is_err() {
                    continue;
                }
                valid_basis.insert(result_id.to_string());
            }
            if result_dependencies_valid(conn, task_id, &row, visiting, valid, valid_basis)? {
                return Ok(Some(row));
            }
        }
        Ok(None)
    })();
    visiting.remove(node_id);
    if let Ok(Some(row)) = &result { valid.insert(node_id.to_string(), row.clone()); }
    result
}

/// The valid completed result of a node under its current contract, including
/// recursively valid dependency versions, if any.
pub(crate) fn valid_result_for_node(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<Value>> {
    valid_result_for_node_guard(
        conn,
        task_id,
        node_id,
        &mut std::collections::BTreeSet::new(),
        &mut std::collections::HashMap::new(),
        &mut std::collections::HashSet::new(),
    )
}

/// The execution must still own the node's current dispatch. A rework or a new
/// delegation replaces the owner: the old execution's token and results remain
/// historical, but it can no longer write or be accepted for that node.
pub(crate) fn require_current_execution(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
    execution_id: &str,
    what: &str,
) -> Result<()> {
    // The node may be planned but not dispatched yet: its execution id is NULL,
    // which must read as "no current dispatch", not as a column-type error.
    let bound: Option<String> = conn
        .query_row(
            "SELECT execution_id FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![task_id, node_id, task_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    match bound.as_deref() {
        Some(current) if current == execution_id => {}
        Some(current) => bail!(
            "{}所属执行 {} 已被替换：节点 {} 当前由 {} 负责，旧执行不能再提交或验收",
            what,
            execution_id,
            node_id,
            current
        ),
        None => bail!(
            "{}所属执行 {} 不再是节点 {} 的当前派发（可能已退回或改派），不能再提交或验收",
            what,
            execution_id,
            node_id
        ),
    }
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM executions WHERE id=? AND task_id=?",
            params![execution_id, task_id],
            |r| r.get(0),
        )
        .optional()?;
    if !matches!(
        status.as_deref(),
        Some("STARTING") | Some("ACTIVE") | Some("SUBMITTED") | Some("WAITING_USER")
    ) {
        bail!(
            "{}所属执行 {} 状态为 {}，已不能继续提交或接受",
            what,
            execution_id,
            status.unwrap_or_else(|| "缺失".into())
        );
    }
    Ok(())
}

/// Verify that a submission's per-standard references point at real, task-owned
/// deliverables, then apply the deterministic coverage checks (metrics, quote).
/// Resolve claim placeholders in a module's final content before validation and
/// storage. A placeholder that cannot be resolved from a confirmed finding is an
/// error, never a literal string to be published.
pub(crate) fn resolve_content_claims(
    state: &AppState,
    task_id: &str,
    target_node: Option<&str>,
    content: &Value,
    args: &Value,
) -> Result<Value> {
    let rows = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT * FROM findings WHERE task_id=? AND state='CONFIRMED' ORDER BY created_at,rowid",
            params![task_id],
        )
    })?;
    let referenced: std::collections::BTreeSet<&str> = args["findingRefs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(
            args["standardResponses"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|response| response["findingRefs"].as_array().into_iter().flatten())
                .filter_map(Value::as_str),
        )
        .collect();
    // A task may retain several findings for the same metric (e.g. corrected
    // inputs or different modules). Resolve against this submission's declared
    // facts, rather than unrelated historical findings from the whole task.
    let inline = args["findings"].as_array().cloned().unwrap_or_default();
    let findings: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            (referenced.is_empty() && inline.is_empty())
                || row["id"].as_str().is_some_and(|id| referenced.contains(id))
        })
        .collect();
    let mut claims = crate::report::claims(&findings);
    // Inline findings are validated by the submission gate before freezing.
    // Resolve their placeholders too; they do not exist in the database yet.
    claims.extend(
        inline
            .iter()
            .flat_map(|finding| finding["claims"].as_array().into_iter().flatten().cloned()),
    );
    fn walk(value: &mut Value, claims: &[Value]) -> Result<()> {
        match value {
            Value::String(text) => {
                if text.contains("{{claim:") {
                    *text = crate::report::render_claim_text(text, claims)?;
                }
                Ok(())
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, claims)?;
                }
                Ok(())
            }
            Value::Object(object) => {
                if object.len() == 1 {
                    if let Some(selector) = object.get("claim").and_then(Value::as_str) {
                        let claim = crate::report::resolve_claim(selector, claims)?;
                        *value = claim["value"].clone();
                        return Ok(());
                    }
                }
                for item in object.values_mut() {
                    walk(item, claims)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    let mut resolved = content.clone();
    walk(&mut resolved, &claims)?;
    Ok(resolved)
}

/// Frozen rule thresholds are constants, not business claims. They may appear
/// in prose/structured checks when tied to the active rule, but they are not
/// added to the result's stored claims.
pub(crate) fn rule_constant_claims(state: &AppState, task_id: &str) -> Vec<Value> {
    let Ok(Some(effective)) = state.scenarios.for_task(task_id) else {
        return Vec::new();
    };
    effective
        .rules
        .iter()
        .filter(|rule| rule.check == "threshold")
        .map(|rule| {
            json!({
                "metric": rule.id,
                "value": rule.value,
                "unit": rule.unit,
                "entity": "",
                "period": "",
                "scope": "",
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_response_deliverables(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    target_node: Option<&str>,
    spec: &crate::task_contract::TaskSpec,
    responses: &[Value],
    summary: &str,
    content: &Value,
    extra_claims: &[Value],
    extra_text: &[String],
    candidate: Option<&Value>,
) -> Result<()> {
    let mut claims = extra_claims.to_vec();
    let mut text = summary.to_string();
    for part in extra_text {
        text.push('\n');
        text.push_str(part);
    }
    // The text published by document assembly is the same text checked here.
    text.push('\n');
    text.push_str(&crate::delivery::content_text(content));
    for response in responses {
        let id = response["standardId"].as_str().unwrap_or("");
        for evidence in response["evidenceRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(candidate) = candidate {
                if candidate["evidence"].get(evidence).is_none() {
                    bail!("标准 {} 引用的证据 {} 不在冻结候选快照中", id, evidence);
                }
                continue;
            }
            let exists: i64 = state.db.read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM evidence WHERE id=? AND task_id=?",
                    params![evidence, task_id],
                    |r| r.get(0),
                )
            })?;
            if exists == 0 {
                bail!("标准 {} 引用的证据 {} 不存在或不属于本任务", id, evidence);
            }
        }
        for finding_id in response["findingRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(candidate) = candidate {
                let row = candidate["findings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|row| row["id"].as_str() == Some(finding_id))
                    .ok_or_else(|| {
                        anyhow!(
                            "标准 {} 引用的结论 {} 不在冻结候选快照中",
                            id,
                            finding_id
                        )
                    })?;
                text.push('\n');
                text.push_str(row["statement"].as_str().unwrap_or(""));
                claims.extend(row["claims"].as_array().cloned().unwrap_or_default());
                continue;
            }
            let row = state.db.read(|c| {
                reusable_confirmed_finding_in_node(
                    c,
                    task_id,
                    execution_id,
                    target_node,
                    finding_id,
                )
            })?;
            let Some(row) = row else {
                bail!(
                    "标准 {} 引用的结论 {} 不存在、不属于本任务、不在同一节点或已被替代",
                    id,
                    finding_id
                );
            };
            text.push('\n');
            text.push_str(row["statement"].as_str().unwrap_or(""));
            let finding_claims: Vec<Value> = row["claims"]
                .as_str()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            claims.extend(finding_claims);
        }
        for artifact in response["artifactRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(candidate) = candidate {
                if candidate["artifacts"].get(artifact).is_none() {
                    bail!(
                        "标准 {} 引用的交付文件 {} 不在冻结候选快照中",
                        id,
                        artifact
                    );
                }
                continue;
            }
            let exists: i64 = state.db.read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM artifacts WHERE id=? AND task_id=?",
                    params![artifact, task_id],
                    |r| r.get(0),
                )
            })?;
            if exists == 0 {
                bail!(
                    "标准 {} 引用的交付文件 {} 不存在或不属于本任务",
                    id,
                    artifact
                );
            }
        }
    }
    verify_module_artifacts(state, task_id, spec, content)?;
    // Source/claim validation above is mechanical. Scope labels, response
    // paraphrases and business coverage belong to the recorded semantic review.
    Ok(())
}

/// A module that promises a document/report/analysis cannot complete with an
/// empty payload. This closes the case where an empty `content` was verified as
/// a finished module; template-level tables/charts/citations still gate the
/// assembled document.
pub(crate) fn verify_module_artifacts(
    state: &AppState,
    task_id: &str,
    spec: &crate::task_contract::TaskSpec,
    content: &Value,
) -> Result<()> {
    let Some(module_id) = spec.module_id.as_deref() else {
        return Ok(());
    };
    let effective = state
        .scenarios
        .for_task(task_id)
        .map_err(|e| anyhow!(e.message))?;
    let Some(effective) = effective else {
        return Ok(());
    };
    let Some(module) = effective
        .build_report
        .as_ref()
        .and_then(|report| report.retained_modules.iter().find(|m| m.id == module_id))
    else {
        return Ok(());
    };
    let wants_document = module
        .outputs
        .iter()
        .any(|output| matches!(output.as_str(), "document" | "report" | "analysis"));
    if !wants_document {
        return Ok(());
    }
    if !has_real_deliverable(content) {
        bail!(
            "模块 {}（{}）要求交付正文或分析内容，但 content 没有可发布内容（没有正文、有效表格或图表数据；只有标题/占位文字不算交付）",
            module_id,
            module.title
        );
    }
    for (index, table) in content["tables"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let columns = table["columns"].as_array().map(Vec::len).unwrap_or(0);
        if columns == 0 {
            bail!(
                "模块 {} 的第 {} 个表格缺少 columns，不能作为交付内容",
                module_id,
                index + 1
            );
        }
        if table["rows"].as_array().map(Vec::len).unwrap_or(0) == 0 {
            bail!(
                "模块 {} 的第 {} 个表格没有数据行，不能作为交付内容",
                module_id,
                index + 1
            );
        }
    }
    Ok(())
}

/// Real deliverable content, judged on structure rather than rendered text. A
/// chart with only a default title renders placeholder text and is not a
/// deliverable; it needs series data, steps or a description.
pub(crate) fn has_real_deliverable(content: &Value) -> bool {
    fn meaningful_text(value: &Value) -> bool {
        value
            .as_str()
            .map(str::trim)
            .is_some_and(|text| !text.is_empty())
    }
    fn meaningful_cell(cell: &Value) -> bool {
        cell.as_f64().is_some()
            || meaningful_text(cell)
            || cell.get("text").map(meaningful_text).unwrap_or(false)
            || cell.get("value").and_then(Value::as_f64).is_some()
    }
    fn meaningful_point(point: &Value) -> bool {
        point.as_f64().is_some()
            || point.get("value").and_then(Value::as_f64).is_some()
            || meaningful_text(point)
    }
    let body = !crate::delivery::body_markdown(&content["body"]).is_empty();
    let tables = content["tables"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|table| {
            let columns = table["columns"]
                .as_array()
                .map(|columns| columns.iter().any(meaningful_text))
                .unwrap_or(false);
            let rows = table["rows"]
                .as_array()
                .map(|rows| {
                    rows.iter().any(|row| {
                        row.as_array()
                            .map(|cells| cells.iter().any(meaningful_cell))
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);
            columns && rows
        });
    let charts = content["charts"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|chart| {
            let series = chart["series"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| {
                    item["data"]
                        .as_array()
                        .map(|points| points.iter().any(meaningful_point))
                        .unwrap_or(false)
                });
            let steps = chart["steps"]
                .as_array()
                .map(|steps| steps.iter().any(meaningful_text))
                .unwrap_or(false);
            let description = chart["description"]
                .as_str()
                .map(str::trim)
                .is_some_and(|text| !text.is_empty());
            series || steps || description
        });
    body || tables || charts
}

pub(crate) fn verify_content_numbers(
    state: &AppState,
    task_id: &str,
    content: &Value,
    claims: &[Value],
) -> Result<()> {
    if crate::delivery::module_markdown(content).contains("{{table:") {
        bail!("正文存在无法解析的 table 占位符，请提供对应 tables[].id 和表格内容");
    }
    let conventions = state
        .scenarios
        .for_task(task_id)
        .ok()
        .flatten()
        .map(|effective| effective.conventions.clone())
        .unwrap_or_default();
    crate::delivery::validate_allowed_literals_with(content, &[], &conventions)?;
    for evidence in crate::delivery::allowed_literal_evidence_ids(content) {
        let exists: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM evidence WHERE id=? AND task_id=?",
                params![evidence, task_id],
                |r| r.get(0),
            )
        })?;
        if exists == 0 {
            bail!(
                "allowedLiterals 引用的出处 {} 不存在或不属于本任务",
                evidence
            );
        }
    }
    let mut numeric_claims = claims.to_vec();
    numeric_claims.extend(rule_constant_claims(state, task_id));
    let offending =
        crate::delivery::conflicting_numbers_with(content, &numeric_claims, &[], &conventions);
    if !offending.is_empty() {
        // 只报“这些数字不能用”会把修一轮变成七八轮：多数被拦下的数字其实已经
        // 是确认 claim，缺的只是占位符映射。直接把映射写进错误里。
        let hints = claim_placeholder_hints(&offending, &numeric_claims);
        let hint = if hints.is_empty() {
            String::new()
        } else {
            format!("其中可直接替换为占位符：{}。", hints.join("；"))
        };
        bail!(
            "模块正文/表格包含未经确认的数字：{}。{hint}请引用已确认 claim 的值，或把确有出处的日期/时间/编号加入 content.allowedLiterals（对象示例：{{\"type\":\"time\",\"value\":\"16:00\",\"source\":\"记录时间列\"}}）",
            offending.join("、")
        );
    }
    Ok(())
}

/// Match a rejected literal back to the confirmed claim it came from, so the
/// error names the placeholder instead of only complaining.
pub(crate) fn claim_placeholder_hints(offending: &[String], claims: &[Value]) -> Vec<String> {
    let mut hints: Vec<String> = Vec::new();
    for token in offending {
        let cleaned: String = token
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        let Ok(value) = cleaned.parse::<f64>() else {
            continue;
        };
        for claim in claims {
            let Some(claim_value) = claim["value"].as_f64() else {
                continue;
            };
            let metric = claim["metric"]
                .as_str()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or("指标");
            let close = (value - claim_value).abs() <= 1e-9 * claim_value.abs().max(1.0)
                || (claim_value != 0.0
                    && (value - claim_value * 100.0).abs() <= 1e-9 * (claim_value * 100.0).abs())
                || (claim_value != 0.0
                    && (value - claim_value / 100.0).abs() <= 1e-9 * claim_value.abs());
            if close {
                let hint = format!("{} → {{{{claim:{}}}}}", token, metric);
                if !hints.contains(&hint) {
                    hints.push(hint);
                }
                break;
            }
        }
        if hints.len() >= 6 {
            break;
        }
    }
    hints
}

/// Re-check the dependency versions a submission was based on. An accepted
/// review must not silently point at an upstream result that was reworked or
/// replaced since submission.
pub(crate) fn verify_dependency_refs(
    conn: &rusqlite::Connection,
    task_id: &str,
    deps: &[Value],
) -> Result<()> {
    for dep in deps {
        let node = dep["nodeId"].as_str().unwrap_or("");
        let result_id = dep["resultId"].as_str().unwrap_or("");
        let row = get_json(
            conn,
            "SELECT * FROM execution_results WHERE id=? AND task_id=?",
            params![result_id, task_id],
        )?;
        let Some(row) = row else {
            bail!(
                "依赖结果 {}（节点 {}）不存在，不能按旧依赖通过验收",
                result_id,
                node
            );
        };
        if row["plan_node_id"].as_str() != Some(node) {
            bail!(
                "依赖结果 {} 不属于节点 {}（实际 {}），依赖版本已不一致",
                result_id,
                node,
                row["plan_node_id"].as_str().unwrap_or("缺失")
            );
        }
        if row["version"].as_i64() != dep["version"].as_i64() {
            bail!(
                "依赖节点 {} 的结果版本已变化（提交 v{}，当前 v{}），需要基于新版本重新提交",
                node,
                dep["version"].as_i64().unwrap_or(0),
                row["version"].as_i64().unwrap_or(0)
            );
        }
        if row["standard_digest"].as_str() != dep["standardDigest"].as_str() {
            bail!(
                "依赖节点 {} 的标准版本已变化，需要重新核验依赖并重新提交",
                node
            );
        }
        let current_result = valid_result_for_node(conn, task_id, node)?;
        let equivalent = match &current_result {
            Some(current) if current["id"].as_str() != Some(result_id) =>
                convergence::presentation_equivalent(conn, task_id, &row, current)?,
            _ => false,
        };
        result_basis_applicable(conn, task_id, &row)?;
        if !matches!(
            row["review_state"].as_str(),
            Some("ACCEPTED") | Some("VERIFIED")
        ) && !equivalent {
            bail!(
                "依赖节点 {} 的结果 {} 当前状态为 {}，已不再有效；请先重新验收上游或重新提交依赖它的结果",
                node,
                result_id,
                row["review_state"].as_str().unwrap_or("缺失")
            );
        }
        if !matches!(
            current_node_status(conn, task_id, node)?.as_deref(),
            Some("DONE") | Some("done") | Some("COMPLETED") | Some("completed")
        ) {
            bail!("依赖节点 {} 当前未完成，不能作为有效依赖", node);
        }
        let current = current_spec(conn, task_id, node)?;
        let Some(current) = current else {
            bail!("依赖节点 {} 已不在当前计划中，不能作为有效依赖", node);
        };
        if !crate::task_contract::contract_is_current(
            &current,
            row["task_contract_id"].as_str().unwrap_or(""),
            row["standard_digest"].as_str().unwrap_or(""),
        ) {
            bail!(
                "依赖节点 {} 的结果 {} 基于已被替代的契约，不能支撑本次验收",
                node,
                result_id
            );
        }
        // The referenced record must also be the node's current applicable
        // version, not merely still marked VERIFIED/ACCEPTED historically.
        if current_result.as_ref().and_then(|r| r["id"].as_str()) != Some(result_id) && !equivalent {
            bail!(
                "依赖节点 {} 已有更新的适用结果版本（提交 {}，当前 {}），需要按新版本重新提交",
                node,
                result_id,
                current_result
                    .as_ref()
                    .and_then(|r| r["id"].as_str())
                    .unwrap_or("无")
            );
        }
    }
    Ok(())
}

pub(crate) fn tool_plan_update(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_plan_update is main-only");
    }
    crate::intent::guard_report_flow(state, id, "af_plan_update")?;
    let updates = args["updates"].as_array().cloned().unwrap_or_default();
    state.db.write(|tx| {
        for update in &updates {
            let node_id = update["nodeId"].as_str().unwrap_or("");
            let raw_status = update["status"].as_str().unwrap_or("DONE");
            let status = match raw_status.to_ascii_lowercase().as_str() {
                "done" | "completed" | "complete" => "DONE",
                "in_progress" | "running" => "RUNNING",
                "waiting" => "WAITING",
                "pending" => "PENDING",
                _ => raw_status,
            };
            if status.eq_ignore_ascii_case("done") {
                let node: Option<Value> = get_json(
                    &tx.tx,
                    "SELECT execution_id, assignee FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, node_id, id.task_id],
                )?;
                let node = node.ok_or_else(|| anyhow!("节点 {} 不在当前计划中", node_id))?;
                let current = crate::task_contract::load_spec(&tx.tx, &id.task_id, node_id)?;
                if current.is_some() {
                    // Completion is derived from a valid result under the current
                    // contract, for both delegated and self-executed nodes. A
                    // node that was never dispatched or has only a pending
                    // submission cannot be marked done directly.
                    if valid_result_for_node(&tx.tx, &id.task_id, node_id)?.is_none() {
                        let pending: Option<String> = get_json(
                            &tx.tx,
                            "SELECT id FROM execution_results WHERE task_id=? AND plan_node_id=? AND review_state='PENDING' ORDER BY created_at DESC, rowid DESC LIMIT 1",
                            params![id.task_id, node_id],
                        )?
                        .and_then(|r| r["id"].as_str().map(ToString::to_string));
                        if let Some(result_id) = pending {
                            bail!(
                                "节点 {} 的结果 {} 尚待验收，不能标记完成；请按当前标准逐项验收或退回",
                                node_id,
                                result_id
                            );
                        }
                        bail!(
                            "节点 {} 没有当前契约下通过核验或验收的结果，不能标记完成；委派节点需提交并验收，历史自做节点须重新规划为专业角色执行",
                            node_id
                        );
                    }
                } else if let Some(exec_id) = node["execution_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    // Legacy plan without a frozen contract keeps the old check.
                    let exec_status: String = tx.tx.query_row(
                        "SELECT status FROM executions WHERE id=?",
                        params![exec_id],
                        |row| row.get(0),
                    )?;
                    if exec_status != "ACCEPTED" {
                        bail!("节点 {} 的执行尚未验收（{}），不能标记完成", node_id, exec_status);
                    }
                }
                if let Some(blocker) = dependency_blocker(&tx.tx, &id.task_id, node_id)? {
                    bail!("不能标记 {} 完成：{}", node_id, blocker);
                }
            }
            tx.tx.execute(
                "UPDATE plan_nodes SET status=?, updated_at=? WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![status, now(), id.task_id, node_id, id.task_id],
            )?;
        }
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "plan.updated", json!({ "updates": updates }))?;
        // Reopening a node also reopens the task. Otherwise a READY report
        // leaves it REVIEWING and restart supervision skips the new dispatch.
        revalidate_task_deliveries(&tx.tx, &id.task_id)?;
        Ok(())
    })?;
    refresh_assembly_stage(state, &id.task_id)?;
    Ok(json!({ "ok": true }))
}

pub(crate) fn tool_delegate(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_delegate is main-only");
    }
    crate::intent::guard_report_flow(state, id, "af_delegate")?;
    let _delegate_guard = state
        .real
        .delegate_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let role = args["role"].as_str().unwrap_or("");
    if role.is_empty() || role == "main" {
        bail!("role required and must not be main");
    }
    let node_id = args["nodeId"].as_str().unwrap_or("");
    if node_id.is_empty() {
        bail!("nodeId required");
    }
    // A formal dispatch is only possible against a frozen, complete task
    // contract. No contract or a stale digest means re-plan, not guesswork.
    let spec = {
        let conn = state.db.read_conn();
        crate::task_contract::load_spec(&conn, &id.task_id, node_id)?
    }
    .ok_or_else(|| {
        anyhow!(
            "节点 {} 没有任务标准，不能正式派发。请先调用 af_plan 声明范围、依据、输入、依赖和可验收标准",
            node_id
        )
    })?;
    if spec.mode != "delegate" {
        bail!(
            "节点 {} 的执行方式是 {}（负责人 {}），不能作为委派下发；请重新规划为专业或兜底角色负责的委派节点",
            node_id,
            spec.mode,
            spec.assignee
        );
    }
    if spec.assignee != role {
        bail!(
            "节点 {} 的标准负责人是 {}，不能委派给 {}",
            node_id,
            spec.assignee,
            role
        );
    }
    if spec.standards.iter().all(|s| !s.required) {
        bail!("节点 {} 没有必需标准，不能正式派发", node_id);
    }
    let current_requirement = state.db.requirement_version(&id.task_id)?;
    if spec.requirement_version != current_requirement {
        bail!(
            "节点 {} 的标准属于需求版本 {}，当前为 {}；需求已变更，请重新规划并下发新版本标准",
            node_id,
            spec.requirement_version,
            current_requirement
        );
    }
    let blocker = {
        let conn = state.db.read_conn();
        dependency_blocker(&conn, &id.task_id, node_id)?
    };
    if let Some(blocker) = blocker {
        bail!("不能委派 {}：{}", node_id, blocker);
    }
    if let Some(result)=valid_result_for_node(&state.db.read_conn(),&id.task_id,node_id)? {
        return Ok(json!({"reused":true,"resultId":result["id"],"executionId":result["execution_id"],"note":"该工作已验收，直接采用现有结果；只有明确退回的缺口才需修订，不重复研究"}));
    }
    if let Some(previous) = state.db.read(|conn| get_json(conn,
        "SELECT id,review_state FROM execution_results WHERE task_id=? AND plan_node_id=? AND task_contract_id=? ORDER BY created_at DESC,rowid DESC LIMIT 1",
        params![id.task_id,node_id,spec.contract_id]))? {
        if previous["review_state"] == "ACCEPTED" {
            bail!("RESULT_REWORK_REQUIRED：节点 {node_id} 的旧结果 {} 已不适用于当前证据或依赖版本；先用 af_review_result decision=rework 指明原标准下的局部复核要求，再委派。直接重派不会更新已冻结结果", previous["id"].as_str().unwrap_or(""));
        }
    }
    // One live execution per role. A model may call delegate twice for the same
    // part while the first child is still searching; reuse it instead of paying
    // for duplicate generations.
    if let Some(existing) = state.db.read(|c| {
        get_json(
            c,
            "SELECT id, status, task_contract_id, task_spec_digest FROM executions WHERE task_id=? AND role=? AND plan_node_id=? AND status IN ('STARTING','ACTIVE','SUBMITTED','WAITING_USER') ORDER BY created_at DESC LIMIT 1",
            params![id.task_id, role, node_id],
        )
    })? {
        if let Some(eid) = existing["id"].as_str() {
            let same_contract = crate::task_contract::contract_is_current(
                &spec,
                existing["task_contract_id"].as_str().unwrap_or(""),
                existing["task_spec_digest"].as_str().unwrap_or(""),
            );
            if !same_contract {
                bail!(
                    "节点 {} 已有按旧契约运行或待验收的执行 {}；不能把新标准交给旧执行，请先处理该执行（退回/停止）或保持同一契约",
                    node_id,
                    eid
                );
            }
            let restored = state.db.write(|tx| {
                let restored = crate::dispatch::restore_binding(&tx.tx, &id.task_id, eid, &now())?;
                if restored {
                    tx.audit(&id.task_id, Some(eid), Actor::af(), "execution.dispatch_restored",
                        json!({"nodeId":node_id,"executionId":eid,"source":"delegate"}))?;
                }
                Ok(restored)
            })?;
            return Ok(json!({ "executionId": eid, "reused": true, "bindingRestored": restored,
                "note": "已核验当前节点与执行的派发关系；复用原执行，已有成果保留" }));
        }
    }
    let role = args["role"].as_str().unwrap_or("");
    let task = task_row(&state.db, &id.task_id)?;
    if task["kind"].as_str() == Some(crate::scenario::service::BUILDER_TASK_KIND) {
        bail!("内置维护执行不能委派业务角色");
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let role_def = effective
        .enabled_role(role)
        .ok_or_else(|| anyhow!("unknown or disabled role {}", role))?;
    if role.starts_with("af-") {
        bail!("内置身份不能作为业务角色被委派");
    }
    let node_id = args["nodeId"].as_str().unwrap_or("");
    let goal = args["goal"].as_str().unwrap_or("");
    let tools = role_def.tools.clone();
    let execution_id = new_id("exec");
    let session_id = new_id("sess");
    let now = now();
    let generation: i64 = state.db.read(|c| {
        c.query_row(
            "SELECT COALESCE(MAX(generation),1)+1 FROM executions WHERE task_id=? AND role=?",
            params![id.task_id, role],
            |row| row.get::<_, i64>(0),
        )
    })?;
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO agent_sessions (id,task_id,role,pi_session_id,session_rel_dir,execution_id,created_at) VALUES (?,?,?,NULL,?,?,?)",
            params![session_id, id.task_id, role, format!("sessions/{}", session_id), execution_id, now],
        )?;
        tx.tx.execute(
            "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,task_spec_digest,task_contract_id,delivery_mode,created_at,updated_at)
             VALUES (?,?,?,?,?, 'STARTING','IDLE','PRESENT',?,NULL,NULL,NULL,?,?,?, 'DELEGATED',?,?)",
            params![execution_id, id.task_id, session_id, node_id, role, generation, serde_json::to_string(&tools)?, spec.standard_digest, spec.contract_id, now, now],
        )?;
        tx.tx.execute(
            "UPDATE plan_nodes SET execution_id=?, status='RUNNING', updated_at=? WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![execution_id, now, id.task_id, node_id, id.task_id],
        )?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.created", json!({ "role": role, "generation": generation, "goal": goal, "allowedTools": tools, "standardDigest": spec.standard_digest }))?;
        Ok(())
    })?;
    let prompt = format!(
        "你是 {role}。以下是本次任务的冻结标准，提交和验收都按这一版本：\n{}\n\n委派目标：{}\nrequirementVersion={}。\n请使用 af_* 工具读取材料/检索公开来源。提交前逐项自查，用 af_submit_result 的 standardResponses 逐条回应必需标准（给出位置或证据）；未满足项可以如实提交待审，说明缺项、影响和补查记录；提交不等于验收通过。专业问题先用 af_ask_user 交主 Agent 协调。",
        crate::task_contract::delegation_brief(&spec),
        goal,
        state.db.requirement_version(&id.task_id).unwrap_or(1)
    );
    let checkpoint = checkpoint_snapshot(state, &id.task_id, &execution_id)?;
    let prompt = format!("{}\n{}", prompt, render_checkpoint_rework(&checkpoint, 6_000));
    spawn_execution(state, &id.task_id, &execution_id, &prompt)?;
    Ok(json!({
        "executionId": execution_id,
        "standardDigest": spec.standard_digest,
        "contractId": spec.contract_id,
        "standards": spec.standards.iter().map(|s| json!({"id": s.id, "requirement": s.requirement, "required": s.required})).collect::<Vec<_>>(),
    }))
}

