use super::*;

pub(crate) fn persist_live_message(
    db: &Db,
    task_id: &str,
    execution_id: &str,
    live: &LiveMessage,
    text: &str,
    thinking: &str,
    complete: bool,
) -> Result<Option<i64>> {
    let exec = execution_row(db, execution_id)?;
    db.write(|tx| {
        let changed = tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,thinking,created_at,stream_state,stream_revision)
             VALUES (?,?,?,?,'assistant',?,?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET content=excluded.content,thinking=excluded.thinking,stream_state=excluded.stream_state,stream_revision=excluded.stream_revision
             WHERE messages.stream_state='streaming'",
            params![live.id, task_id, exec["session_id"].as_str().unwrap_or(""), execution_id,
                exec["role"].as_str().unwrap_or("main"), text, thinking, live.created_at,
                if complete { "complete" } else { "streaming" }, (live.revision + u64::from(complete)) as i64],
        )?;
        if complete && changed > 0 {
            tx.audit(task_id, Some(execution_id), Actor::agent(execution_id, exec["role"].as_str().unwrap_or("main")),
                "message.assistant", json!({"messageId": live.id, "chars": text.chars().count(), "thinkingChars": thinking.chars().count()}))?;
        }
        if changed == 0 { return Ok(None); }
        Ok(Some(tx.tx.query_row("SELECT rowid FROM messages WHERE id=?", params![live.id], |r| r.get(0))?))
    })
}

pub struct PiProcess {
    pub stdin: Arc<Mutex<ChildStdin>>,
    pub child: Arc<Mutex<Child>>,
    pub run_state: Arc<Mutex<String>>,
    pub current_message: Arc<Mutex<Option<LiveMessage>>>,
}

pub struct RealRuntime {
    /// Sharded task lifecycle locks. One bucket per hash of `task_id`, so live
    /// tasks never serialize each other's start/stop/recovery control paths.
    /// Lock order is always: task lifecycle lock -> database write lock.
    lifecycle: Vec<Mutex<()>>,
    processes: Mutex<HashMap<String, Arc<PiProcess>>>,
    pub(crate) delegate_lock: Mutex<()>,
    pub(crate) decision_resume_lock: Mutex<()>,
    /// Per-(task_id, host) consecutive network/anti-bot failure count so a dead
    /// or blocked host trips fast instead of stalling repeated fetches.
    host_failures: Mutex<HashMap<(String, String), u32>>,
}

/// Fixed shard count: enough parallelism for a single-instance demo without
/// unbounded lock storage. Collisions only make two tasks wait for each other.
const LIFECYCLE_SHARDS: usize = 64;

impl RealRuntime {
    pub fn new() -> Self {
        Self {
            lifecycle: (0..LIFECYCLE_SHARDS).map(|_| Mutex::new(())).collect(),
            processes: Mutex::new(HashMap::new()),
            delegate_lock: Mutex::new(()),
            decision_resume_lock: Mutex::new(()),
            host_failures: Mutex::new(HashMap::new()),
        }
    }

    /// Serializes control operations for one task only. Different tasks map to
    /// different shards and proceed concurrently.
    pub(crate) fn lifecycle_guard<'a>(&'a self, task_id: &str) -> std::sync::MutexGuard<'a, ()> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        task_id.hash(&mut hasher);
        let index = (hasher.finish() as usize) % self.lifecycle.len();
        self.lifecycle[index]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
    pub(crate) fn record_host_failure(&self, task_id: &str, host: &str) -> u32 {
        let mut map = self.host_failures.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .entry((task_id.to_string(), host.to_ascii_lowercase()))
            .or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }
    pub(crate) fn reset_host_failure(&self, task_id: &str, host: &str) {
        let mut map = self.host_failures.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&(task_id.to_string(), host.to_ascii_lowercase()));
    }
    pub(crate) fn is_host_tripped(&self, task_id: &str, host: &str) -> bool {
        let map = self.host_failures.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&(task_id.to_string(), host.to_ascii_lowercase()))
            .copied()
            .unwrap_or(0)
            >= 2
    }
    pub(crate) fn clear_task_host_failures(&self, task_id: &str) {
        let mut map = self.host_failures.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|(tid, _), _| tid != task_id);
    }
    pub(crate) fn get(&self, execution_id: &str) -> Option<Arc<PiProcess>> {
        self.processes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(execution_id)
            .cloned()
    }
    pub(crate) fn put(&self, execution_id: &str, process: Arc<PiProcess>) {
        self.processes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(execution_id.to_string(), process);
    }
    pub fn is_running(&self, execution_id: &str) -> bool {
        self.get(execution_id).is_some()
    }
    pub(crate) fn remove(&self, execution_id: &str) -> Option<Arc<PiProcess>> {
        self.processes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(execution_id)
    }
    pub(crate) fn remove_if_current(&self, execution_id: &str, process: &Arc<PiProcess>) -> bool {
        let mut processes = self.processes.lock().unwrap_or_else(|e| e.into_inner());
        if processes
            .get(execution_id)
            .is_some_and(|current| Arc::ptr_eq(current, process))
        {
            processes.remove(execution_id);
            true
        } else {
            false
        }
    }
    pub fn is_alive(&self, execution_id: &str) -> bool {
        self.get(execution_id).is_some()
    }
}

/// Kill a child process (and its process group on Unix) and reap it so
/// terminated executions never accumulate as `<defunct>` zombies.

pub(crate) fn session_id_for(db: &Db, execution_id: &str) -> Result<String> {
    Ok(execution_row(db, execution_id)?["session_id"]
        .as_str()
        .unwrap_or("")
        .to_string())
}

pub(crate) fn latest_main(state: &AppState, task_id: &str) -> Result<String> {
    Ok(state.db.read(|c| {
        c.query_row(
            "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![task_id],
            |row| row.get(0),
        )
    })?)
}

pub(crate) fn now() -> String {
    now_iso()
}

pub(crate) fn insert_message(
    db: &Db,
    task_id: &str,
    execution_id: &str,
    sender: &str,
    role: &str,
    content: &str,
) -> Result<()> {
    insert_message_with_thinking(db, task_id, execution_id, sender, role, content, None).map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_message_with_thinking(
    db: &Db,
    task_id: &str,
    execution_id: &str,
    sender: &str,
    role: &str,
    content: &str,
    thinking: Option<&str>,
) -> Result<String> {
    let session_id = session_id_for(db, execution_id)?;
    let message_id = new_id("msg");
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,thinking,client_message_id,created_at)
             VALUES (?,?,?,?,?,?,?,?,NULL,?)",
            params![
                message_id,
                task_id,
                session_id,
                execution_id,
                sender,
                role,
                content,
                thinking.filter(|t| !t.trim().is_empty()),
                now()
            ],
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            if sender == "assistant" {
                Actor::agent(execution_id, role)
            } else {
                Actor::af()
            },
            if sender == "assistant" { "message.assistant" } else { "task.updated" },
            json!({
                "chars": content.chars().count(),
                "thinkingChars": thinking.map(|t| t.chars().count()).unwrap_or(0),
            }),
        )?;
        Ok(())
    })?;
    Ok(message_id)
}

pub(crate) fn strip_decision_overlay(text: &str) -> (Option<&str>, &str) {
    const PREFIX: &str = "## 本场景采用的口径\n\n";
    const SEP: &str = "\n\n---\n\n";
    if let Some(rest) = text.strip_prefix(PREFIX) {
        if let Some(idx) = rest.find(SEP) {
            let overlay = rest[..idx].trim();
            let body = rest[idx + SEP.len()..].trim();
            return (Some(overlay), body);
        }
    }
    (None, text.trim())
}

pub(crate) fn split_overlay_blocks(overlay: &str) -> Vec<&str> {
    let body = overlay
        .strip_suffix("以上口径用于解释下列资料中的对应分歧，不改变原件的来源等级、审批权限或其他条件。")
        .unwrap_or(overlay)
        .trim();
    body.split("\n\n**")
        .enumerate()
        .map(|(i, part)| {
            let trimmed = part.trim();
            if i == 0 {
                trimmed
            } else {
                // Keep exact substring slice starting at "**" by stepping back 2 bytes.
                let start = part.as_ptr() as usize - body.as_ptr() as usize - 2;
                body[start..start + 2 + part.len()].trim()
            }
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) fn execution_has_rework(state: &AppState, task_id: &str, exec: &Value) -> bool {
    let node_id = exec["plan_node_id"].as_str().unwrap_or("");
    let contract_id = exec["task_contract_id"].as_str().unwrap_or("");
    if node_id.is_empty() || contract_id.is_empty() {
        return false;
    }
    state
        .db
        .read(|c| {
            c.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM result_reviews v
                    JOIN execution_results r ON r.id=v.result_id AND r.task_id=v.task_id
                   WHERE v.task_id=? AND v.decision='rework'
                     AND r.plan_node_id=? AND r.task_contract_id=?
                )",
                params![task_id, node_id, contract_id],
                |row| row.get::<_, i64>(0),
            )
        })
        .unwrap_or(0)
        > 0
}

pub(crate) fn rule_relevant_to_execution(
    rule: &crate::domain::RuleDef,
    role: &str,
    contract_metrics: &std::collections::HashSet<String>,
    contract_rule_ids: &std::collections::HashSet<String>,
) -> bool {
    if !contract_rule_ids.is_empty() && contract_rule_ids.contains(&rule.id) {
        return true;
    }
    if !contract_metrics.is_empty() {
        if !rule.claim.is_empty() && contract_metrics.contains(&rule.claim) {
            return true;
        }
        if !rule.metric.is_empty() && contract_metrics.contains(&rule.metric) {
            return true;
        }
        if rule
            .inputs
            .values()
            .any(|inp| contract_metrics.contains(&inp.metric))
        {
            return true;
        }
        return false;
    }
    role == "main" || rule.check != "formula"
}

pub(crate) fn apply_runtime_tool_policy(
    state: &AppState,
    role: &str,
    is_builder: bool,
    allowed_tools: &mut Vec<String>,
) {
    let had_web_tools = allowed_tools
        .iter()
        .any(|tool| tool == "af.web_search" || tool == "af.web_fetch");
    if !state.config.web.enabled {
        allowed_tools.retain(|tool| tool != "af.web_search" && tool != "af.web_fetch");
    }
    if !state.config.rag.enabled {
        allowed_tools.retain(|tool| tool != "af.rag_search");
    } else if !is_builder
        && role != "main"
        && (had_web_tools || allowed_tools.iter().any(|tool| tool == "af.material_read"))
        && !allowed_tools.iter().any(|tool| tool == "af.rag_search")
    {
        allowed_tools.push("af.rag_search".into());
    }
    if role == "main" && !is_builder {
        for tool in ["af.progress_snapshot", "af.apply_requirement"] {
            if !allowed_tools.iter().any(|t| t == tool) {
                allowed_tools.push(tool.to_string());
            }
        }
        allowed_tools.retain(|tool| main_coordination_tool(tool));
    }
}


pub(crate) fn session_has_history(session_dir: &std::path::Path) -> bool {
    std::fs::read_dir(session_dir)
        .map(|entries| {
            entries.flatten().any(|entry| {
                entry.path().is_file()
                    && entry
                        .path()
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            })
        })
        .unwrap_or(false)
}



