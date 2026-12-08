// Split from `real/execution.rs` by responsibility (F-16).
use super::*;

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
                let _ = state.db.write_logged(|tx| {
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
                let _ = state.db.write_logged(|tx| {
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
            let _ = state.db.write_logged(|tx| {
                tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'", params![execution_id])?;
                Ok(())
            });
            *process
                .current_message
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            let _ = state.db.write_logged(|tx| {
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
                let _ = state.db.write_logged(|tx| {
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
                    let _ = state.db.write_logged(|tx| {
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
            let _ = state.db.write_logged(|tx| {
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
pub(crate) const PROGRESS_EVENT_TYPES: &str = "'finding.evaluated','result.submitted','plan.updated','context.committed','report.section_saved','report.fragments_staged','report.rendered','report.assessed','artifact.created','assumption.declared'";
/// Recovery actions. Counting them since the last progress event yields the
/// number of consecutive attempts that produced nothing new.
pub(crate) const RECOVERY_EVENT_TYPES: &str = "'main.nudged','main.auto_recovered','recovery.continued','recovery.compaction_requested','execution.session_rebuilt'";
