use super::*;
use rusqlite::params;
use serde_json::{json, Value};

pub fn spawn_execution(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    initial_prompt: &str,
) -> Result<()> {
    let _lifecycle = state.real.lifecycle_guard(task_id);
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
            let _ = state.db.write_logged(|tx| {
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


// F-16: one module per lifecycle concern. Items stay in the same crate
// module tree, so privacy and call sites are unchanged.
mod checkpoint;
mod observation;
mod records;
mod recovery;
mod resume;
pub(crate) use checkpoint::*;
pub(crate) use observation::*;
pub(crate) use records::*;
pub(crate) use recovery::*;
pub(crate) use resume::*;
