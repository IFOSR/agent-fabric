use super::*;
use rusqlite::params;
use serde_json::{json, Value};

pub fn spawn_execution(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    initial_prompt: &str,
) -> Result<()> {
    let _lifecycle = state.real.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
    crate::deletion::require_live_task(&state.db, task_id)?;
    let live_task=task_row(&state.db,task_id)?;
    let live_exec=execution_row(&state.db,execution_id)?;
    if matches!(live_task["status"].as_str(),Some("STOPPED"|"STOPPING")) || matches!(live_exec["status"].as_str(),Some("STOPPED"|"SUBMITTED")) {
        bail!("已停止或待审核的执行不能启动；继续任务须由用户显式操作，待审成果直接审核");
    }
    if state.real.is_alive(execution_id) {
        return send_prompt(state, execution_id, initial_prompt);
    }
    let task = task_row(&state.db, task_id)?;
    let exec = execution_row(&state.db, execution_id)?;
    let role = exec["role"].as_str().unwrap_or("main").to_string();
    let system_prompt = build_system_prompt(state, task_id, execution_id)?;
    let system_prompt_chars = system_prompt.chars().count();
    let is_rework = execution_has_rework(state, task_id, &exec);
    let snapshot_id = task["scenario_snapshot_id"].as_str().unwrap_or("");
    let system_rel = format!("snapshots/{}/system-{}.md", snapshot_id, execution_id);
    let system_path = state.task_fs.task_dir(task_id).join(&system_rel);
    if let Some(parent) = system_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&system_path, &system_prompt)?;
    let run_dir = state
        .task_fs
        .task_dir(task_id)
        .join("runs")
        .join(execution_id)
        .join("work");
    let session_dir = state
        .task_fs
        .task_dir(task_id)
        .join("sessions")
        .join(session_id_for(&state.db, execution_id)?);
    std::fs::create_dir_all(&run_dir)?;
    std::fs::create_dir_all(&session_dir)?;
    let extension = if std::path::Path::new(&state.config.pi.extension_path).is_absolute() {
        std::path::PathBuf::from(&state.config.pi.extension_path)
    } else {
        state.config.repo_root.join(&state.config.pi.extension_path)
    };
    if !extension.exists() {
        bail!("Pi extension not found: {}", extension.display());
    }
    let mut allowed_tools = exec["allowed_tools"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default();
    let is_builder = task["kind"].as_str() == Some(crate::scenario::service::BUILDER_TASK_KIND);
    apply_runtime_tool_policy(state, &role, is_builder, &mut allowed_tools);
    let pi_tools = allowed_tools
        .iter()
        .map(|t| t.replace('.', "_"))
        .collect::<Vec<_>>()
        .join(",");
    let (provider, model) = profile_for(state, task_id, &role);
    let mut args: Vec<String> = vec![
        "--mode".into(),
        "rpc".into(),
        "--no-extensions".into(),
        "-e".into(),
        extension.to_string_lossy().to_string(),
        "--no-skills".into(),
        "--no-context-files".into(),
        "--no-prompt-templates".into(),
        "--no-mcp".into(),
        "--no-builtin-tools".into(),
        "--no-approve".into(),
        "--tools".into(),
        pi_tools,
        "--session-dir".into(),
        session_dir.to_string_lossy().to_string(),
        "--append-system-prompt".into(),
        system_path.to_string_lossy().to_string(),
        "--provider".into(),
        provider,
        "--model".into(),
        model,
    ];
    // Pi already persists the whole conversation under --session-dir. Without
    // --continue a restarted AF (or a recovered parent process) would spawn a
    // blank session and silently lose the task's multi-turn context, so resume
    // whenever a session file is already on disk.
    let resumable = session_has_history(&session_dir);
    if resumable {
        args.push("--continue".into());
    }
    let token = auth::issue_execution_token(
        &state.config,
        task_id,
        execution_id,
        &role,
        exec["generation"].as_i64().unwrap_or(1),
    );
    let internal_url = format!("http://127.0.0.1:{}/internal", state.config.http.port);
    let mut command = Command::new(&state.config.pi.command);
    command
        .args(&args)
        .current_dir(&run_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("AF_INTERNAL_URL", internal_url)
        .env("AF_EXECUTION_TOKEN", token)
        .env(
            "AF_ALLOWED_TOOLS",
            allowed_tools
                .iter()
                .map(|t| t.replace('.', "_"))
                .collect::<Vec<_>>()
                .join(","),
        )
        .env("AF_TASK_ID", task_id)
        .env("AF_EXECUTION_ID", execution_id)
        .env("AF_ROLE", &role)
        .env("AF_IS_REWORK", if is_rework { "1" } else { "0" })
        .env(
            "AF_GENERATION",
            exec["generation"].as_i64().unwrap_or(1).to_string(),
        )
        .env("AF_SESSION_DIR", session_dir.to_string_lossy().to_string())
        .env("AF_WORK_DIR", run_dir.to_string_lossy().to_string())
        .env("AF_TASK_GOAL", task["goal"].as_str().unwrap_or(""));
    // Publish the budget policy the extension enforces before a request is
    // sent: target output, hard minimum, effective window and safety margin.
    {
        let (window, max_tokens) = profile_limits(state, task_id, &role);
        let ceiling = state.config.recovery.target_output_tokens.max(16_384);
        let target = max_tokens
            .min(ceiling)
            .max(state.config.recovery.min_output_tokens)
            .min(window);
        command
            .env("AF_CONTEXT_WINDOW", window.to_string())
            .env("AF_TARGET_OUTPUT_TOKENS", target.to_string())
            .env(
                "AF_MIN_OUTPUT_TOKENS",
                state.config.recovery.min_output_tokens.to_string(),
            )
            .env(
                "AF_SAFETY_MARGIN_TOKENS",
                state.config.recovery.safety_margin_tokens.to_string(),
            )
            .env(
                "AF_KEEP_RECENT_TOKENS",
                state.config.recovery.keep_recent_tokens.to_string(),
            );
    }
    // AF owns its Pi model directory. Providers configured in AF are written to
    // models.json here, so selecting a model in AF never mutates the user's
    // native ~/.pi configuration or depends on its model list.
    if let Some(models) = state.settings.pi_models_config() {
        let pi_dir = state.config.data_dir.join("pi-agent");
        std::fs::create_dir_all(&pi_dir)?;
        std::fs::write(
            pi_dir.join("models.json"),
            serde_json::to_vec_pretty(&models).unwrap_or_default(),
        )?;
        // Pi decides when to compact before a request. Publish AF's derived
        // reserve so the next request keeps the target output budget.
        std::fs::write(
            pi_dir.join("settings.json"),
            serde_json::to_vec_pretty(&state.settings.pi_settings_config()).unwrap_or_default(),
        )?;
        command.env("PI_CODING_AGENT_DIR", pi_dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|e| anyhow!("spawn Pi failed: {}", e))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("Pi stdin missing"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("Pi stdout missing"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("Pi stderr missing"))?;
    let process = Arc::new(PiProcess {
        stdin: Arc::new(Mutex::new(stdin)),
        child: Arc::new(Mutex::new(child)),
        run_state: Arc::new(Mutex::new("IDLE".into())),
        current_message: Arc::new(Mutex::new(None)),
    });
    state.real.put(execution_id, process.clone());
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET status='ACTIVE', run_state='RUNNING', cleanup_state='PRESENT', updated_at=? WHERE id=?",
            params![now(), execution_id],
        )?;
        tx.audit(task_id, Some(execution_id), Actor::af(), "execution.started", json!({
            "role": role,
            "runtime": "pi",
            "implementation": crate::composition::implementation(),
            "systemPromptChars": system_prompt_chars,
            "allowedToolCount": allowed_tools.len(),
            "isRework": is_rework,
        }))?;
        tx.audit(task_id, Some(execution_id), Actor::agent(execution_id, &role), "execution.running", json!({ "runtime": "pi" }))?;
        Ok(())
    })?;
    // reader
    {
        let state = state.clone();
        let execution_id = execution_id.to_string();
        let task_id = task_id.to_string();
        let process = process.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(|l| l.ok()) {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(record) = serde_json::from_str::<Value>(&line) {
                    if !state
                        .real
                        .get(&execution_id)
                        .is_some_and(|current| Arc::ptr_eq(&current, &process))
                    {
                        break;
                    }
                    on_record(&state, &task_id, &execution_id, &process, record);
                }
            }
            reap_exited_child(&process);
            if state.real.remove_if_current(&execution_id, &process) {
                on_exit_state(&state, &task_id, &execution_id);
            }
        });
    }
    {
        let execution_id = execution_id.to_string();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(|l| l.ok()) {
                if !line.trim().is_empty() {
                    tracing::debug!(execution_id = %execution_id, "pi.stderr: {}", line.chars().take(500).collect::<String>());
                }
            }
        });
    }
    send_prompt(state, execution_id, initial_prompt)?;
    Ok(())
}

pub fn send_prompt(state: &AppState, execution_id: &str, text: &str) -> Result<()> {
    let Some(process) = state.real.get(execution_id) else {
        bail!("no live Pi process for {}", execution_id);
    };
    let mut run_state = process.run_state.lock().unwrap_or_else(|e| e.into_inner());
    let running = run_state.as_str() == "RUNNING";
    // Pi's own queue semantics: idle prompts start a turn; messages sent during
    // a run use steer, delivered after the current tool batch and before the next
    // LLM call. AF does not maintain a second queue.
    let record = json!({
        "type": if running { "steer" } else { "prompt" },
        "id": new_id("cmd"),
        "message": text,
    });
    if !running {
        let exec = execution_row(&state.db, execution_id)?;
        state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET run_state='RUNNING', updated_at=? WHERE id=?",
                params![now(), execution_id],
            )?;
            tx.audit(
                exec["task_id"].as_str().unwrap_or(""),
                Some(execution_id),
                Actor::af(),
                "execution.running",
                json!({"reason":"prompt dispatched"}),
            )?;
            Ok(())
        })?;
        *run_state = "RUNNING".into();
    }
    let mut stdin = process.stdin.lock().unwrap_or_else(|e| e.into_inner());
    let sent = writeln!(stdin, "{}", record).and_then(|_| stdin.flush());
    if let Err(error) = sent {
        if !running {
            *run_state = "IDLE".into();
            let _ = state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET run_state=CASE WHEN EXISTS(SELECT 1 FROM human_requests WHERE execution_id=? AND status='PENDING' AND COALESCE(json_extract(meta,'$.blocking'),'task')<>'advisory') THEN 'WAITING_USER' ELSE 'IDLE' END, updated_at=? WHERE id=?",
                    params![execution_id, now(), execution_id],
                )?;
                Ok(())
            });
        }
        return Err(error.into());
    }
    Ok(())
}

pub(crate) fn on_record(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    process: &Arc<PiProcess>,
    record: Value,
) {
    let kind = record["type"].as_str().unwrap_or("");
    match kind {
        // Compaction is an independent lifecycle: manual compaction on an idle
        // session emits no agent_settled. Marking it RUNNING would route the next
        // prompt to Pi's steer queue without starting a turn. During automatic
        // compaction the enclosing agent run already owns the RUNNING state.
        "agent_start" | "turn_start" => {
            *process.run_state.lock().unwrap_or_else(|e| e.into_inner()) = "RUNNING".into();
        }
        // The extension reports compaction over the internal API with the exact
        // failure text. These runtime records are the fallback when the
        // extension could not report (older bundle, HTTP outage).
        "compaction_end" => {
            // The extension's terminal HTTP event can arrive before Pi emits
            // compaction_end. Suppress the fallback only when that same
            // compaction already has an extension-managed terminal event.
            // A begin without a terminal event means the HTTP report failed,
            // so the runtime record must close the lifecycle instead.
            let reported = extension_compaction_finished(&state.db, task_id, execution_id);
            if !reported {
                let failed = record.get("errorMessage").is_some() || record["result"].is_null();
                let event_type = if failed {
                    "compaction.failed"
                } else {
                    "compaction.completed"
                };
                let _ = state.db.write(|tx| {
                    tx.audit(
                        task_id,
                        Some(execution_id),
                        Actor::af(),
                        event_type,
                        json!({
                            "reason": record["reason"],
                            "willRetry": record["willRetry"],
                            "aborted": record["aborted"],
                            "errorMessage": record["errorMessage"],
                            "tokensBefore": record["result"]["tokensBefore"],
                            "estimatedTokensAfter": record["result"]["estimatedTokensAfter"],
                            "source": "runtime_fallback",
                        }),
                    )?;
                    Ok(())
                });
            }
        }
        "message_start" => {
            if record["message"]["role"].as_str() == Some("assistant") {
                let _ = state.db.write(|tx| {
                    tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'", params![execution_id])?;
                    Ok(())
                });
                *process
                    .current_message
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(LiveMessage::new());
            }
        }
        "message_update" => {
            let delta = &record["assistantMessageEvent"];
            let event_type = delta["type"].as_str().unwrap_or("");
            let (channel, payload) = match event_type {
                "text_delta" => ("text", delta["delta"].as_str()),
                "thinking_delta" => ("thinking", delta["delta"].as_str()),
                "text_end" => ("text", delta["content"].as_str()),
                "thinking_end" => ("thinking", delta["content"].as_str()),
                _ => ("", None),
            };
            if let Some(text) = payload {
                let mut current = process
                    .current_message
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let live = current.get_or_insert_with(LiveMessage::new);
                let index = delta["contentIndex"].as_u64().unwrap_or(0) as usize;
                live.update(index, channel, text, event_type.ends_with("_end"));
                let answer = live.text("text");
                let thinking = live.text("thinking");
                // Commit before publishing: refreshing after a visible token can
                // always recover it. Full channel values make reconnect idempotent.
                match persist_live_message(
                    &state.db,
                    task_id,
                    execution_id,
                    live,
                    &answer,
                    &thinking,
                    false,
                ) {
                    Ok(Some(ordinal)) => {
                        let mut message = json!({"id": live.id, "sender": "assistant", "role": execution_row(&state.db, execution_id).ok().map(|e| e["role"].clone()),
                            "executionId": execution_id, "createdAt": live.created_at, "ordinal": ordinal,
                            "content": answer, "thinking": thinking, "streamState": "streaming", "revision": live.revision});
                        crate::answer_presentation::project_message(&state.db.read_conn(), task_id, &mut message);
                        let _ = state.delta_hub.send(json!({
                        "taskId": task_id, "executionId": execution_id, "messageId": live.id,
                        "createdAt": live.created_at, "channel": channel, "replace": true,
                        "content": if channel == "text" { message["content"].clone() } else { json!(thinking) },
                        "message": message,
                    }));
                    }
                    Ok(None) => {} // A stopped/completed record cannot publish late tokens.
                    Err(error) => tracing::error!(%error, "failed to persist streamed message"),
                }
            }
        }
        "agent_settled" => {
            *process.run_state.lock().unwrap_or_else(|e| e.into_inner()) = "IDLE".into();
            let _ = state.db.write(|tx| {
                tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'", params![execution_id])?;
                Ok(())
            });
            *process
                .current_message
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            let _ = state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET run_state=CASE WHEN EXISTS(SELECT 1 FROM human_requests WHERE execution_id=? AND status='PENDING' AND COALESCE(json_extract(meta,'$.blocking'),'task')<>'advisory') THEN 'WAITING_USER' ELSE 'IDLE' END, updated_at=? WHERE id=?",
                    params![execution_id, now(), execution_id],
                )?;
                tx.audit(
                    task_id,
                    Some(execution_id),
                    Actor::af(),
                    "execution.idle",
                    json!({ "runtime": "pi" }),
                )?;
                Ok(())
            });
            maybe_nudge_main(state, task_id, execution_id);
        }
        "message_end" => {
            let message = &record["message"];
            let role = message["role"].as_str().unwrap_or("assistant");
            if role != "assistant" {
                return;
            }
            let mut text = String::new();
            let mut thinking = String::new();
            if let Some(items) = message["content"].as_array() {
                for item in items {
                    match item["type"].as_str() {
                        Some("text") => {
                            if let Some(t) = item["text"].as_str() {
                                text.push_str(t);
                            }
                        }
                        Some("thinking") => {
                            if let Some(t) = item["thinking"].as_str() {
                                thinking.push_str(t);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let live = process
                .current_message
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_else(LiveMessage::new);
            // Some runtimes emit an empty end frame after cancellation. Preserve
            // the last durable channel rather than erasing visible output.
            if text.is_empty() {
                text = live.text("text");
            }
            if thinking.is_empty() {
                thinking = live.text("thinking");
            }
            if !text.is_empty() || !thinking.is_empty() || !live.blocks.is_empty() {
                if let Err(error) = persist_live_message(
                    &state.db,
                    task_id,
                    execution_id,
                    &live,
                    &text,
                    &thinking,
                    true,
                ) {
                    tracing::error!(%error, "failed to finalize assistant message");
                }
            }
            if message.get("stopReason").and_then(Value::as_str) == Some("length") {
                // The model hit the output budget (or the request exceeded the
                // window): the turn ends without a tool call and looks "idle".
                // Record the exact request budget next to the raw stop reason so
                // a later reader can tell a squeezed request from a provider
                // truncation instead of guessing "the model thought too long".
                let usage = message.get("usage").cloned().unwrap_or_else(|| json!({}));
                let budget = last_request_budget(state, execution_id);
                let output = usage["output"].as_i64().unwrap_or(0);
                let configured = budget
                    .as_ref()
                    .and_then(|b| b["configured_max_tokens"].as_i64())
                    .filter(|value| *value > 0)
                    // No observation for this exact request (for example a
                    // restart race): fall back to the profile limit so the
                    // classification still uses a real capability value.
                    .unwrap_or_else(|| {
                        let role = execution_row(&state.db, execution_id)
                            .ok()
                            .and_then(|exec| exec["role"].as_str().map(ToString::to_string))
                            .unwrap_or_else(|| "main".into());
                        i64::from(profile_limits(state, task_id, &role).1)
                    });
                let sent = budget
                    .as_ref()
                    .and_then(|b| b["sent_max_tokens"].as_i64())
                    .unwrap_or(0);
                let min_output = i64::from(state.config.recovery.min_output_tokens);
                let (classification, reason) = if sent > 0 && sent < min_output {
                    (
                        "request_budget_squeezed",
                        format!(
                            "请求前输出预算被压缩到 {sent} token（配置 {configured}），上下文挤占了输出空间"
                        ),
                    )
                } else if configured > 0 && output >= configured {
                    (
                        "output_budget_exhausted",
                        format!("输出达到配置预算 {configured} token，推理与工具参数共用该额度"),
                    )
                } else {
                    (
                        "provider_truncated",
                        format!("上游提前截断：输出 {output} token，低于配置预算 {configured}"),
                    )
                };
                let _ = state.db.write(|tx| {
                    tx.audit(
                        task_id,
                        Some(execution_id),
                        Actor::af(),
                        "execution.truncated",
                        json!({
                            "inputTokens": usage["input"],
                            "outputTokens": usage["output"],
                            "cacheRead": usage["cacheRead"],
                            "thinkingChars": thinking.chars().count(),
                            "rawStopReason": message.get("rawStopReason"),
                            "normalizedStopReason": "length",
                            "configuredMaxTokens": configured,
                            "sentMaxTokens": sent,
                            "targetOutputTokens": budget.as_ref().and_then(|b| b["target_output_tokens"].as_i64()),
                            "inputEstimate": budget.as_ref().and_then(|b| b["input_estimate"].as_i64()),
                            "contextWindow": budget.as_ref().and_then(|b| b["context_window"].as_i64()),
                            "safetyMargin": budget.as_ref().and_then(|b| b["safety_margin"].as_i64()),
                            "classification": classification,
                            "reason": reason,
                        }),
                    )?;
                    Ok(())
                });
                // Persist the working state at the truncation boundary; the
                // checkpoint is derived from business data, not from the
                // partial reply.
                let _ = save_checkpoint(state, task_id, execution_id, "truncation");
            }
            if let Some(usage) = message.get("usage") {
                let input = usage["input"].as_i64().unwrap_or(0);
                let output = usage["output"].as_i64().unwrap_or(0);
                let cost = usage["cost"]["total"].as_f64().unwrap_or(0.0);
                if input > 0 || output > 0 || cost > 0.0 {
                    let call_id = format!(
                        "{}-{}",
                        execution_id,
                        record["message"]["timestamp"].as_i64().unwrap_or(0)
                    );
                    let _ = state.db.write(|tx| {
                        tx.tx.execute(
                            "INSERT INTO usage_ledger (id,task_id,execution_id,model_call_id,state,input_tokens,output_tokens,cost,created_at) VALUES (?,?,?,?, 'SETTLED', ?,?,?,?)",
                            params![new_id("usage"), task_id, execution_id, call_id, input, output, cost, now()],
                        )?;
                        tx.audit(task_id, Some(execution_id), Actor::af(), "model.usage", json!({ "inputTokens": input, "outputTokens": output, "cost": cost }))?;
                        Ok(())
                    });
                }
            }
            *process
                .current_message
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
        "error" | "model_error" => {
            let reason = record["errorMessage"]
                .as_str()
                .or(record["message"].as_str())
                .unwrap_or("model call failed")
                .to_string();
            let _ = state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET status='BLOCKED', run_state='IDLE', cleanup_state='RELEASING', updated_at=? WHERE id=?",
                    params![now(), execution_id],
                )?;
                tx.audit(task_id, Some(execution_id), Actor::af(), "execution.model_error", json!({ "reason": reason }))?;
                Ok(())
            });
        }
        _ => {}
    }
}

/// Event types that count as real progress for stall detection. Token growth,
/// repeated prompts and repeated invalid tool calls deliberately do not count.
const PROGRESS_EVENT_TYPES: &str = "'finding.evaluated','result.submitted','plan.updated','context.committed','report.section_saved','report.fragments_staged','report.rendered','report.assessed','artifact.created','assumption.declared'";
/// Recovery actions. Counting them since the last progress event yields the
/// number of consecutive attempts that produced nothing new.
const RECOVERY_EVENT_TYPES: &str = "'main.nudged','main.auto_recovered','recovery.continued','recovery.compaction_requested','execution.session_rebuilt'";

fn digest_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

fn now_seconds_since(at: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| {
            chrono::Utc::now()
                .signed_duration_since(at.with_timezone(&chrono::Utc))
                .num_seconds()
        })
        .unwrap_or(999)
}

/// Last audit sequence for one execution that represents new work product.
fn progress_seq(db: &Db, task_id: &str, execution_id: &str) -> i64 {
    let sql = format!(
        "SELECT COALESCE(MAX(seq),0) FROM audit_events
          WHERE task_id=? AND execution_id=? AND type IN ({PROGRESS_EVENT_TYPES})"
    );
    db.read(|c| c.query_row(&sql, params![task_id, execution_id], |row| row.get(0)))
        .unwrap_or(0)
}

/// Consecutive recovery attempts (and the last one's timestamp) since a lower
/// bound that is raised by every real progress event.
pub(crate) fn recovery_attempts(
    db: &Db,
    task_id: &str,
    execution_id: &str,
    after: i64,
) -> (i64, Option<String>) {
    let sql = format!(
        "SELECT COUNT(*), MAX(occurred_at) FROM audit_events
          WHERE task_id=? AND seq>? AND type IN ({RECOVERY_EVENT_TYPES})
            AND (execution_id=? OR type='main.auto_recovered')"
    );
    db.read(|c| {
        c.query_row(&sql, params![task_id, after, execution_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
    })
    .unwrap_or((0, None))
}

fn latest_event(db: &Db, task_id: &str, execution_id: &str, types: &str) -> Option<Value> {
    let sql = format!(
        "SELECT seq, occurred_at, payload, type FROM audit_events
          WHERE task_id=? AND execution_id=? AND type IN ({types})
          ORDER BY seq DESC LIMIT 1"
    );
    get_json(&db.read_conn(), &sql, params![task_id, execution_id])
        .ok()
        .flatten()
}

/// The latest truncation that has not been superseded by a completed assistant
/// message. A later visible answer means the execution moved past it.
fn latest_truncation(db: &Db, task_id: &str, execution_id: &str, after: i64) -> Option<Value> {
    let sql = "SELECT seq, occurred_at, payload FROM audit_events
                WHERE task_id=? AND execution_id=? AND type='execution.truncated' AND seq>?
                  AND seq>(SELECT COALESCE(MAX(seq),0) FROM audit_events
                            WHERE task_id=? AND execution_id=? AND type='message.assistant')
                ORDER BY seq DESC LIMIT 1";
    get_json(
        &db.read_conn(),
        sql,
        params![task_id, execution_id, after, task_id, execution_id],
    )
    .ok()
    .flatten()
}

/// A compaction that started but has not completed is owned by the runtime.
/// AF must not send prompts or start another recovery for the same event.
fn compaction_in_flight(db: &Db, task_id: &str, execution_id: &str) -> bool {
    let started = latest_event(db, task_id, execution_id, "'compaction.started'");
    let finished = latest_event(
        db,
        task_id,
        execution_id,
        "'compaction.completed','compaction.failed'",
    );
    let Some(started) = started else {
        return false;
    };
    let started_seq = started["seq"].as_i64().unwrap_or(0);
    let finished_seq = finished
        .as_ref()
        .and_then(|value| value["seq"].as_i64())
        .unwrap_or(0);
    if started_seq <= finished_seq {
        return false;
    }
    now_seconds_since(started["occurred_at"].as_str().unwrap_or("")) < 300
}

/// Whether the extension has already recorded a terminal event for the most
/// recent compaction. Runtime `compaction_end` often follows this HTTP event;
/// checking only "in flight" at that point creates duplicate audit entries.
fn extension_compaction_finished(db: &Db, task_id: &str, execution_id: &str) -> bool {
    let Some(started) = latest_event(db, task_id, execution_id, "'compaction.started'") else {
        return false;
    };
    let started_seq = started["seq"].as_i64().unwrap_or(0);
    latest_event(
        db,
        task_id,
        execution_id,
        "'compaction.completed','compaction.failed'",
    )
    .is_some_and(|finished| {
        let payload = serde_json::from_str::<Value>(finished["payload"].as_str().unwrap_or("{}"))
            .unwrap_or_default();
        finished["seq"].as_i64().unwrap_or(0) > started_seq && payload["fromExtension"] == true
    })
}

/// Official record of the last request budget. A request whose serialized
/// output limit fell below the usable minimum is precisely the failure this
/// recovery path exists for.
fn last_request_budget(state: &AppState, execution_id: &str) -> Option<Value> {
    let row = get_json(
        &state.db.read_conn(),
        "SELECT * FROM request_observations WHERE execution_id=?
          ORDER BY request_seq DESC, rowid DESC LIMIT 1",
        params![execution_id],
    )
    .ok()
    .flatten()?;
    // An observation from before the last successful compaction describes a
    // context that no longer exists.
    if let Some(completed) = latest_event(
        &state.db,
        row["task_id"].as_str().unwrap_or(""),
        execution_id,
        "'compaction.completed'",
    ) {
        let observed = row["created_at"].as_str().unwrap_or("");
        let compacted = completed["occurred_at"].as_str().unwrap_or("");
        if compacted > observed {
            return None;
        }
    }
    Some(row)
}

fn budget_pressure(state: &AppState, execution_id: &str) -> Option<Value> {
    let row = last_request_budget(state, execution_id)?;
    let window = row["context_window"].as_i64().unwrap_or(0);
    let sent = row["sent_max_tokens"].as_i64().unwrap_or(0);
    let target = row["target_output_tokens"].as_i64().unwrap_or(0);
    let input = row["input_estimate"].as_i64().unwrap_or(0);
    let min_output = i64::from(state.config.recovery.min_output_tokens);
    let margin = row["safety_margin"]
        .as_i64()
        .unwrap_or(i64::from(state.config.recovery.safety_margin_tokens))
        .max(i64::from(state.config.recovery.safety_margin_tokens));
    let room = window - input - margin;
    let squeezed = sent > 0 && sent < min_output.min(if target > 0 { target } else { min_output });
    let tight = input > 0 && room < min_output;
    if !squeezed && !tight {
        return None;
    }
    Some(json!({
        "inputEstimate": input,
        "contextWindow": window,
        "sentMaxTokens": sent,
        "targetOutputTokens": target,
        "safetyMargin": margin,
        "room": room,
        "squeezed": squeezed,
        "reason": if squeezed {
            format!("上一请求的输出预算被压缩到 {sent} token（目标 {target}），无法形成有效推理或工具调用")
        } else {
            format!("上下文仅剩 {room} token 可用输出，低于可执行下限 {min_output}")
        },
    }))
}

pub fn record_request_observation(
    state: &AppState,
    identity: &ExecIdentity,
    body: &Value,
) -> Result<Value> {
    let window = body["contextWindow"].as_i64().unwrap_or(0);
    let configured = body["configuredMaxTokens"].as_i64().unwrap_or(0);
    let target = body["targetOutputTokens"].as_i64().unwrap_or(0);
    let sent = body["sentMaxTokens"].as_i64().unwrap_or(0);
    let input = body["inputEstimate"].as_i64().unwrap_or(0);
    let margin = body["safetyMargin"].as_i64().unwrap_or(0);
    let min_output = i64::from(state.config.recovery.min_output_tokens);
    let clamped = body["clamped"].as_bool().unwrap_or(false)
        || (sent > 0 && sent < min_output.min(if target > 0 { target } else { min_output }));
    let reason = body["reason"].as_str().map(ToString::to_string);
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO request_observations
               (id,task_id,execution_id,request_seq,provider,model,api,context_window,
                configured_max_tokens,target_output_tokens,sent_max_tokens,input_estimate,
                safety_margin,clamped,reason,created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                new_id("req"),
                identity.task_id,
                identity.execution_id,
                body["requestSeq"].as_i64().unwrap_or(0),
                body["provider"].as_str(),
                body["model"].as_str(),
                body["api"].as_str(),
                window,
                configured,
                target,
                sent,
                input,
                margin,
                i64::from(clamped),
                reason,
                now(),
            ],
        )?;
        if clamped {
            tx.audit(
                &identity.task_id,
                Some(&identity.execution_id),
                Actor::af(),
                "execution.request_budget_squeezed",
                json!({
                    "sentMaxTokens": sent,
                    "targetOutputTokens": target,
                    "configuredMaxTokens": configured,
                    "inputEstimate": input,
                    "contextWindow": window,
                    "safetyMargin": margin,
                    "reason": reason,
                }),
            )?;
        }
        Ok(())
    })?;
    Ok(json!({ "ok": true, "clamped": clamped, "minOutputTokens": min_output }))
}

pub(super) fn checkpoint_snapshot(state: &AppState, task_id: &str, execution_id: &str) -> Result<Value> {
    let task = task_row(&state.db, task_id)?;
    let exec = execution_row(&state.db, execution_id)?;
    let plan_version = task["plan_version"].as_i64().unwrap_or(0);
    let mut nodes = get_all_json(
        &state.db.read_conn(),
        "SELECT node_id,title,assignee,status,deps FROM plan_nodes
          WHERE task_id=? AND plan_version=? ORDER BY rowid",
        params![task_id, plan_version],
    )?;
    project_current_node_states(&state.db.read_conn(), task_id, &mut nodes)?;
    let results = get_all_json(
        &state.db.read_conn(),
        "SELECT id, role, plan_node_id, review_state, summary, unresolved FROM (
            SELECT r.id, e.role, r.plan_node_id, r.review_state, r.summary, r.unresolved, r.created_at
              FROM execution_results r JOIN executions e ON e.id=r.execution_id
             WHERE r.task_id=? AND r.review_state NOT IN ('STALE','SUPERSEDED')
             ORDER BY r.created_at DESC, r.rowid DESC LIMIT 12)",
        params![task_id],
    )?;
    // Rebuilds replace the model session. Result summaries alone do not carry
    // the reviewer's corrections, including corrections from earlier rounds.
    // Keep only this plan's contracts, and stop carrying a round once a later
    // result under the same contract has actually been accepted.
    let rework = get_all_json(
        &state.db.read_conn(),
        "SELECT v.id AS review_id,v.result_id,r.plan_node_id,r.candidate_digest,v.feedback,v.rework_items
         FROM result_reviews v JOIN execution_results r ON r.id=v.result_id AND r.task_id=v.task_id
         JOIN task_specs s ON s.task_id=r.task_id AND s.node_id=r.plan_node_id
           AND s.contract_id=r.task_contract_id AND s.plan_version=?
         WHERE v.task_id=? AND v.decision='rework' AND (?='main' OR r.plan_node_id=?)
           AND (COALESCE(json_extract(s.basis,'$.revisionPolicy'),'')<>'targeted-patch-v1'
             OR NOT EXISTS (SELECT 1 FROM result_reviews newer JOIN execution_results nr ON nr.id=newer.result_id
               WHERE newer.task_id=r.task_id AND nr.plan_node_id=r.plan_node_id AND nr.task_contract_id=r.task_contract_id
                 AND newer.rowid>v.rowid))
           AND NOT EXISTS (SELECT 1 FROM execution_results accepted
             WHERE accepted.task_id=r.task_id AND accepted.plan_node_id=r.plan_node_id
               AND accepted.task_contract_id=r.task_contract_id AND accepted.review_state IN ('ACCEPTED','VERIFIED')
               AND (accepted.created_at>r.created_at OR
                    (accepted.created_at=r.created_at AND accepted.rowid>r.rowid)))
         ORDER BY v.created_at DESC,v.rowid DESC",
        params![plan_version, task_id, exec["role"].as_str().unwrap_or(""),
            exec["plan_node_id"].as_str().unwrap_or("")],
    )?;
    let rework_views: Vec<Value> = {
        let conn = state.db.read_conn();
        rework
            .iter()
            .map(|review| {
                let review_for_effective = json!({
                    "id": review["review_id"],
                    "rework_items": review["rework_items"],
                });
                let effective = scoped_work::effective_items(&conn, task_id, &review_for_effective)
                    .unwrap_or_else(|_| {
                        serde_json::from_str::<Vec<Value>>(
                            review["rework_items"].as_str().unwrap_or("[]"),
                        )
                        .unwrap_or_default()
                    });
                let scope_digest = crate::candidate::digest(&json!(effective));
                json!({
                    "reviewId": review["review_id"],
                    "resultId": review["result_id"],
                    "baseResultId": review["result_id"],
                    "candidateDigest": review["candidate_digest"],
                    "scopeDigest": scope_digest,
                    "nodeId": review["plan_node_id"],
                    "feedback": review["feedback"],
                    "items": effective,
                })
            })
            .collect()
    };
    let assignment = get_json(
        &state.db.read_conn(),
        "SELECT a.payload FROM audit_events a JOIN executions e ON e.id=a.execution_id AND e.task_id=a.task_id
         WHERE a.task_id=? AND a.type='execution.created' AND e.plan_node_id=?
           AND e.role=? AND e.task_contract_id=?
         ORDER BY a.seq DESC LIMIT 1",
        params![task_id,exec["plan_node_id"].as_str().unwrap_or(""),
            exec["role"].as_str().unwrap_or(""),exec["task_contract_id"].as_str().unwrap_or("")],
    )?.and_then(|row| serde_json::from_str::<Value>(row["payload"].as_str().unwrap_or("{}")).ok());
    let assignment_updates = get_all_json(
        &state.db.read_conn(),
        "SELECT a.seq,a.payload,e.plan_node_id FROM audit_events a
         JOIN executions e ON e.id=a.execution_id AND e.task_id=a.task_id
         JOIN task_specs s ON s.task_id=e.task_id AND s.node_id=e.plan_node_id
           AND s.contract_id=e.task_contract_id AND s.plan_version=?
         WHERE a.task_id=? AND a.type='execution.assignment_updated'
           AND (?='main' OR e.plan_node_id=?) ORDER BY a.seq DESC",
        params![plan_version,task_id,exec["role"].as_str().unwrap_or(""),
            exec["plan_node_id"].as_str().unwrap_or("")],
    )?;
    let findings = get_all_json(
        &state.db.read_conn(),
        "SELECT id,key,title,statement,state,claims,execution_id FROM findings
          WHERE task_id=? AND state='CONFIRMED'
          ORDER BY CASE WHEN execution_id=? THEN 0 ELSE 1 END, created_at DESC, rowid DESC LIMIT 120",
        params![task_id, execution_id],
    )?;
    // L2 execution scratch: values this execution already calculated but may not
    // have written into a section yet. Before this, compaction kept only submitted
    // findings, so in-flight intermediate values were lost and recalculated.
    let recent_calculations: Vec<Value> = get_all_json(
        &state.db.read_conn(),
        "SELECT args,result,created_at FROM tool_calls
          WHERE task_id=? AND execution_id=? AND state='COMPLETED'
            AND tool_name='af.calculate'
          ORDER BY created_at DESC, rowid DESC LIMIT 12",
        params![task_id, execution_id],
    )?
    .into_iter()
    .filter_map(|call| {
        let result: Value =
            serde_json::from_str(call["result"].as_str().unwrap_or("{}")).ok()?;
        let claim = result.get("claim")?;
        let args: Value =
            serde_json::from_str(call["args"].as_str().unwrap_or("{}")).ok()?;
        Some(json!({
            "key": args["key"],
            "title": clip_text(args["title"].as_str().unwrap_or(""), 40),
            "metric": claim["metric"],
            "value": claim["value"],
            "unit": claim["unit"],
            "period": claim["period"],
            "scope": claim["scope"],
            "ruleId": claim["derivation"]["ruleId"],
            "at": call["created_at"],
        }))
    })
    .collect();
    // Collect recent A/B-grade evidence AND material versions touched by THIS
    // execution only, so routine compaction never wipes freshly fetched facts
    // or forces repeated af_material_list dumps. Strictly execution-scoped.
    let (recent_evidence, recent_materials): (Vec<Value>, Vec<Value>) = {
        let conn = state.db.read_conn();
        let calls = get_all_json(
            &conn,
            "SELECT result, args FROM tool_calls
              WHERE task_id=? AND execution_id=? AND state='COMPLETED'
                AND tool_name IN ('af.web_fetch','af.material_read')
              ORDER BY created_at DESC, rowid DESC LIMIT 40",
            params![task_id, execution_id],
        )?;
        let mut seen_ids = std::collections::BTreeSet::new();
        let mut ordered_ids: Vec<String> = Vec::new();
        let mut seen_mats = std::collections::BTreeSet::new();
        let mut ordered_mats: Vec<String> = Vec::new();
        for call in calls {
            if let Some(raw_args) = call["args"].as_str() {
                if let Ok(parsed_args) = serde_json::from_str::<Value>(raw_args) {
                    if let Some(mid) = parsed_args["materialVersionId"].as_str() {
                        if !mid.is_empty() && seen_mats.insert(mid.to_string()) {
                            ordered_mats.push(mid.to_string());
                        }
                    }
                }
            }
            let Some(raw) = call["result"].as_str() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(raw) else { continue };
            if let Some(mid) = parsed["materialVersionId"].as_str() {
                if !mid.is_empty() && seen_mats.insert(mid.to_string()) {
                    ordered_mats.push(mid.to_string());
                }
            }
            if let Some(arr) = parsed["evidence"].as_array() {
                for item in arr {
                    if let Some(eid) = item["evidenceId"].as_str() {
                        if seen_ids.insert(eid.to_string()) {
                            ordered_ids.push(eid.to_string());
                        }
                    }
                }
            }
            if let Some(eid) = parsed["evidenceId"].as_str() {
                if seen_ids.insert(eid.to_string()) {
                    ordered_ids.push(eid.to_string());
                }
            }
            if ordered_ids.len() >= 48 {
                break;
            }
        }
        let mut out_ev = Vec::new();
        for eid in ordered_ids {
            if let Ok(Some(row)) = get_json(
                &conn,
                "SELECT e.id, e.authority, e.quote, e.locator, a.name AS source_name
                   FROM evidence e
                   LEFT JOIN artifact_versions av ON av.id=e.material_version_id
                   LEFT JOIN artifacts a ON a.id=av.artifact_id
                  WHERE e.task_id=? AND e.id=?",
                params![task_id, eid],
            ) {
                let auth = row["authority"].as_str().unwrap_or("C");
                if !matches!(auth, "A" | "B") {
                    continue;
                }
                let quote = row["quote"].as_str().unwrap_or("").trim();
                // Skip trivial header-only lines that carry no substantive fact.
                if quote.chars().count() < 8 {
                    continue;
                }
                let line = row["locator"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|v| v["line"].as_i64());
                out_ev.push(json!({
                    "evidenceId": row["id"],
                    "authority": auth,
                    "source": clip_text(row["source_name"].as_str().unwrap_or(""), 36),
                    "line": line,
                    "quote": clip_text(quote, 100),
                }));
                if out_ev.len() >= 18 {
                    break;
                }
            }
        }
        let mut out_mats = Vec::new();
        for mid in ordered_mats.into_iter().take(12) {
            if let Ok(Some(row)) = get_json(
                &conn,
                "SELECT av.id, av.name, av.size FROM artifact_versions av
                  WHERE av.task_id=? AND av.id=?",
                params![task_id, mid],
            ) {
                out_mats.push(json!({
                    "materialVersionId": row["id"],
                    "name": clip_text(row["name"].as_str().unwrap_or(""), 40),
                    "size": row["size"],
                }));
            }
        }
        (out_ev, out_mats)
    };
    let drafts = get_all_json(
        &state.db.read_conn(),
        "SELECT section_key, length(content) AS chars, updated_at FROM report_section_drafts
          WHERE task_id=? AND requirement_version=? ORDER BY section_key",
        params![task_id, task["requirement_version"].as_i64().unwrap_or(1)],
    )?;
    let decisions = get_all_json(
        &state.db.read_conn(),
        "SELECT id,title,answer,meta FROM human_requests WHERE task_id=? AND status='ANSWERED' AND json_extract(meta,'$.validationDecision')=1 ORDER BY answered_at DESC,rowid DESC LIMIT 20",
        params![task_id],
    )?;
    let requirement = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT content FROM messages WHERE task_id=? AND sender='user'
                  ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id],
                |row| row.get::<_, String>(0),
            )
        })
        .ok()
        .unwrap_or_default();
    let metric_index = |claims: &str| -> Vec<String> {
        serde_json::from_str::<Value>(claims)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|claim| {
                let metric = claim["metric"].as_str()?;
                let period = claim["period"].as_str().unwrap_or("");
                let val = claim["value"]
                    .as_f64()
                    .map(|v| format!("={}", crate::domain::checker::fmt_num(v)))
                    .unwrap_or_default();
                if period.is_empty() {
                    Some(format!("{metric}{val}"))
                } else {
                    Some(format!("{metric}@{period}{val}"))
                }
            })
            .take(4)
            .collect()
    };
    Ok(json!({
        "taskId": task_id,
        "executionId": execution_id,
        "role": exec["role"],
        "planNodeId": exec["plan_node_id"],
        "goal": task["goal"],
        "requirementVersion": task["requirement_version"],
        "requirement": clip_text(&requirement, 2_000),
        "currentGoal": goal_completion::context(&state.db.read_conn(), task_id)?,
        "pendingCoordination": pending_current_coordination(state, task_id)?,
        "assignmentGoal": assignment.as_ref().and_then(|a| a.get("goal")),
        "assignmentUpdates": assignment_updates.iter().map(|update| {
            let payload = serde_json::from_str::<Value>(update["payload"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
            json!({"seq":update["seq"],"nodeId":update["plan_node_id"],"note":payload["note"]})
        }).collect::<Vec<_>>(),
        "rework": rework_views,
        "decisions": decisions,
        "planVersion": plan_version,
        "nodes": nodes.iter().map(|node| json!({
            "nodeId": node["node_id"],
            "title": node["title"],
            "assignee": node["assignee"],
            "status": node["status"],
            "deps": node["deps"],
        })).collect::<Vec<_>>(),
        "results": results.iter().map(|result| json!({
            "resultId": result["id"],
            "role": result["role"],
            "nodeId": result["plan_node_id"],
            "reviewState": result["review_state"],
            "summary": clip_text(result["summary"].as_str().unwrap_or(""), 220),
            "unresolved": result["unresolved"],
        })).collect::<Vec<_>>(),
        "findings": findings.iter().map(|finding| json!({
            "findingId": finding["id"],
            "key": finding["key"],
            "title": finding["title"],
            "statement": clip_text(finding["statement"].as_str().unwrap_or(""), 160),
            "state": finding["state"],
            "ownExecution": finding["execution_id"].as_str() == Some(execution_id),
            "metrics": metric_index(finding["claims"].as_str().unwrap_or("[]")),
        })).collect::<Vec<_>>(),
        "recentEvidence": recent_evidence,
        "recentMaterials": recent_materials,
        "recentCalculations": recent_calculations,
        "drafts": drafts,
        "generatedAt": now(),
    }))
}

pub(super) fn render_checkpoint_rework(snapshot: &Value, max_chars: usize) -> String {
    let mut out = String::new();
    let coordination = snapshot["pendingCoordination"].as_array().cloned().unwrap_or_default();
    if snapshot["role"] == "main" && !coordination.is_empty() {
        out.push_str("\n### 待处理的专业协调\n先用 af_context_read(section=coordination) 读取当前执行的请求，按 requestId 用 af_update_assignment 回复；子执行正在运行不代表无需主 Agent 协调。\n");
        for request in coordination.iter().take(4) {
            out.push_str(&format!("- {} · {}：{}\n",request["requestId"],request["executionId"],clip_text(request["question"].as_str().unwrap_or(""),300)));
        }
    }
    let updates = snapshot["assignmentUpdates"].as_array().cloned().unwrap_or_default();
    if !updates.is_empty() {
        out.push_str("\n### 主 Agent 补充与纠正（最新在前，与原返工要求一并执行）\n");
        let per_note = (max_chars / 3 / updates.len().min(4)).max(100);
        for update in updates.iter().take(4) {
            out.push_str(&format!("- 节点 {} · 审计 {}：{}\n",
                update["nodeId"].as_str().unwrap_or(""), update["seq"],
                clip_text(update["note"].as_str().unwrap_or(""), per_note)));
        }
        out.push_str("补充要求全文可用 af_context_read(section=assignment) 分页读取，不得因摘要截断而忽略。\n");
    }
    // Put the correction index ahead of the (potentially long) finding list.
    // Detailed reviews remain available by resultId even if the excerpt is cut.
    let rework = snapshot["rework"].as_array().cloned().unwrap_or_default();
    if !rework.is_empty() {
        out.push_str("\n### 当前待修订要求\n用 af_context_read(resultId=...) 读取原稿与 review.reworkItems。仅修订本次列明的缺口，其他正文、表格、结论和来源保留；不能凭摘要重写全文或重做已完成研究。targeted-patch-v1 契约通过 af_submit_result.revision 提交局部修改，服务端继承原稿。历史退回记录供追溯，不是重复执行的任务清单。\n");
        for review in &rework {
            let ids = review["items"].as_array().into_iter().flatten()
                .filter_map(|item| item["standardId"].as_str()).collect::<Vec<_>>().join("、");
            out.push_str(&format!("- 节点 {} · 结果 {} · 退回标准 {}\n",
                review["nodeId"].as_str().unwrap_or(""),review["resultId"].as_str().unwrap_or(""),ids));
        }
        let detail_budget = max_chars.saturating_sub(out.chars().count()) / 3;
        let mut details = String::new();
        for review in &rework {
            details.push_str(&format!("结果 {}：{}\n",review["resultId"].as_str().unwrap_or(""),
                review["feedback"].as_str().unwrap_or("")));
            for item in review["items"].as_array().into_iter().flatten() {
                details.push_str(&format!("  {} · {}：{}；修改：{}；保留：{}\n",
                    item["standardId"].as_str().unwrap_or(""),item["location"].as_str().unwrap_or(""),
                    item["issue"].as_str().unwrap_or(""),item["expectedChange"].as_str().unwrap_or(""),
                    item["keep"].as_str().unwrap_or("")));
            }
        }
        out.push_str(&clip_text(&details, detail_budget));
        out.push('\n');
    }
    clip_text(&out, max_chars)
}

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

fn request_runtime_compaction(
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
pub(super) fn respawn_contract_binding(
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

/// Follow the rebuild chain to a predecessor execution that was bound to the
/// same node/role and whose binding is still current. This is the only way an
/// execution with no binding of its own may recover its identity.
fn predecessor_binding(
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
pub(super) fn rebuild_contract_line(state: &AppState, task_id: &str, exec: &Value) -> String {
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
fn rebuild_from_checkpoint(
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

pub(super) fn preserved_work(state: &AppState, task_id: &str) -> Value {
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

pub(super) fn mark_recovery_blocked(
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

fn recovery_prompt(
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

fn send_prompt_guarded(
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
fn record_recovery_operation(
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
    let _ = state.db.write(|tx| {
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
pub(super) fn stop_recovery_on_stale_contract(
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
pub(super) fn recover_execution_if_needed(state: &AppState, task_id: &str, execution_id: &str) {
    // Old servers could leave a partly revised report at the previous report's
    // REVIEWING boundary. Restore only persisted draft work, never old plan work.
    let legacy_report = task_delivery_flow(state, task_id).is_ok_and(|flow| flow.0 == "legacy");
    let _ = state.db.write(|tx| {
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
    let _ = state.db.write(|tx| {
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

