//! Runtime state and task lifecycle.
//!
//! This module used to also host a deterministic credit simulation engine. The
//! simulated mode has been removed: AF now has a single execution path
//! (`real`), so there is no second source of business conclusions.

use crate::config::Config;
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::models::Actor;
use crate::scenario::Scenario;
use crate::settings::SettingsService;
use crate::store::{BlobStore, TaskFs};
use anyhow::{anyhow, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Db,
    pub scenario: Arc<Scenario>,
    pub scenarios: Arc<crate::scenario::ScenarioService>,
    pub settings: Arc<SettingsService>,
    pub blobs: Arc<BlobStore>,
    pub task_fs: Arc<TaskFs>,
    pub hub: broadcast::Sender<crate::models::AfEvent>,
    pub delta_hub: broadcast::Sender<Value>,
    pub real: Arc<crate::real::RealRuntime>,
    /// Wakes supervision when an execution becomes idle, so recovery does not
    /// wait for the next polling tick. Polling remains as a slow fallback.
    pub(crate) recovery_notify: Arc<tokio::sync::Notify>,
    /// Cached result of probing the Pi CLI. Probing spawns a child process and
    /// must never run on a request path.
    pi_probe: Arc<std::sync::Mutex<PiProbe>>,
}

#[derive(Clone)]
struct PiProbe {
    checked_at: std::time::Instant,
    value: Value,
}

const PI_PROBE_TTL: std::time::Duration = std::time::Duration::from_secs(600);
const PI_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

impl AppState {
    /// Supervise mains that armed down while their own plan nodes are still open.
    /// Runs off the request path; every tick is a single cheap query.
    pub fn start_supervisor(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            // Startup repair runs off the listen path and is isolated per task:
            // one broken historical task must not keep the server from starting.
            let repair = state.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(error) = reconcile_reviewing_deliveries_isolated(&repair.db) {
                    tracing::error!(error = %error, "startup delivery reconciliation could not scan tasks");
                }
            })
            .await;
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    _ = state.recovery_notify.notified() => {}
                }
                let probe = state.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::real::supervise_idle_mains(&probe);
                    if probe.pi_probe_stale() {
                        probe.refresh_pi_probe();
                    }
                })
                .await;
            }
        });
    }

    /// Ask supervision to look now instead of waiting for the next poll tick.
    pub(crate) fn notify_recovery(&self) {
        self.recovery_notify.notify_one();
    }

    pub fn pi_probe(&self) -> Value {
        self.pi_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .value
            .clone()
    }

    fn pi_probe_stale(&self) -> bool {
        self.pi_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .checked_at
            .elapsed()
            >= PI_PROBE_TTL
    }

    /// Probe `pi --version` once with a hard timeout. Never on a request path.
    pub(crate) fn refresh_pi_probe(&self) {
        let command = self.config.pi.command.clone();
        let value = probe_pi_command(&command);
        if let Ok(mut probe) = self.pi_probe.lock() {
            *probe = PiProbe {
                checked_at: std::time::Instant::now(),
                value,
            };
        }
    }

    pub fn new(config: Config) -> Result<Self> {
        let db = Db::open(&config.data_dir.join("db").join("af.sqlite"))?;
        let blobs = Arc::new(BlobStore::new(&config.data_dir));
        let task_fs = Arc::new(TaskFs::new(&config.data_dir));
        crate::deletion::resume_pending(&db, &blobs, &task_fs)?;
        crate::deletion::repair_legacy(&db, &blobs, &task_fs)?;
        retire_legacy_scope_requests(&db)?;
        // Recovery preserves every displayed token; an orphaned stream is not a
        // completed answer. Do this only at runtime startup, never on DB reads.
        db.write(|tx| {
            tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE stream_state='streaming'", [])?;
            // No Pi process survives a restart. Report those executions as idle
            // so supervision can rebuild them from their checkpoint instead of
            // waiting forever on a run state whose process no longer exists.
            let orphaned = tx.tx.execute(
                "UPDATE executions SET run_state='IDLE', updated_at=? WHERE run_state IN ('RUNNING','COMPACTING')",
                rusqlite::params![now_iso()],
            )?;
            if orphaned > 0 {
                tx.audit(
                    "runtime",
                    None,
                    Actor::af(),
                    "execution.runtime_lost",
                    json!({ "executions": orphaned, "reason": "AF restarted; runtime processes do not survive" }),
                )?;
            }
            Ok(())
        })?;
        let config_arc = Arc::new(config.clone());
        let scenarios = Arc::new(crate::scenario::ScenarioService::new(
            config_arc.clone(),
            db.clone(),
            blobs.clone(),
        ));
        // A missing business scenario must not prevent the service from
        // starting. The workspace imports the legacy directory when present and
        // otherwise starts empty, driven by the scenario builder.
        scenarios
            .bootstrap()
            .map_err(|e| anyhow!("bootstrap scenario workspace: {}", e.message))?;
        let scenario = crate::scenario::load_scenario(&config.scenario_dir)
            .unwrap_or_else(|_| fallback_scenario());
        let settings = Arc::new(SettingsService::new(
            config.clone(),
            db.clone(),
            scenarios.clone(),
        ));
        // Publish the Pi model directory at startup so a config change takes
        // effect without waiting for the next execution to spawn.
        if let Some(models) = settings.pi_models_config() {
            let pi_dir = config.data_dir.join("pi-agent");
            std::fs::create_dir_all(&pi_dir)?;
            std::fs::write(
                pi_dir.join("models.json"),
                serde_json::to_vec_pretty(&models).unwrap_or_default(),
            )?;
            std::fs::write(
                pi_dir.join("settings.json"),
                serde_json::to_vec_pretty(&settings.pi_settings_config()).unwrap_or_default(),
            )?;
        }
        std::fs::create_dir_all(config.data_dir.join("db"))?;
        let (delta_hub, _) = broadcast::channel(2048);
        let state = Self {
            hub: db.hub(),
            delta_hub,
            real: Arc::new(crate::real::RealRuntime::new()),
            config: config_arc,
            db,
            scenario: Arc::new(scenario),
            scenarios,
            settings,
            blobs,
            task_fs,
            recovery_notify: Arc::new(tokio::sync::Notify::new()),
            pi_probe: Arc::new(std::sync::Mutex::new(PiProbe {
                checked_at: std::time::Instant::now()
                    .checked_sub(PI_PROBE_TTL)
                    .unwrap_or_else(std::time::Instant::now),
                value: Value::Null,
            })),
        };
        state.refresh_pi_probe();
        Ok(state)
    }
}

/// Older runtimes could reopen a module without invalidating its READY report.
/// Reconcile those persisted states before supervision decides what to resume.
pub(crate) fn reconcile_reviewing_deliveries(conn: &rusqlite::Connection) -> Result<()> {
    let tasks = get_all_json(conn,
        "SELECT id FROM tasks WHERE status='REVIEWING' AND EXISTS (
            SELECT 1 FROM deliverables d WHERE d.task_id=tasks.id
                AND d.status IN ('READY','DELIVERED','NEEDS_REVIEW'))", [])?;
    for task in tasks {
        crate::real::revalidate_task_deliveries(conn, task["id"].as_str().unwrap_or(""))?;
    }
    Ok(())
}

/// Startup repair with per-task isolation: a task that cannot be reconciled is
/// reported and skipped, never allowed to abort startup or the other tasks.
pub(crate) fn reconcile_reviewing_deliveries_isolated(db: &Db) -> Result<()> {
    let tasks = db.read(|conn| {
        get_all_json(conn,
            "SELECT id FROM tasks WHERE status='REVIEWING' AND EXISTS (
                SELECT 1 FROM deliverables d WHERE d.task_id=tasks.id
                    AND d.status IN ('READY','DELIVERED','NEEDS_REVIEW'))", [])
    })?;
    for task in tasks {
        let task_id = task["id"].as_str().unwrap_or("").to_string();
        if task_id.is_empty() {
            continue;
        }
        let result = db.write(|tx| crate::real::revalidate_task_deliveries(&tx.tx, &task_id));
        if let Err(error) = result {
            tracing::error!(task_id = %task_id, error = %error, "delivery reconciliation failed; task isolated");
            let task = task_id.clone();
            let message = error.to_string();
            let _ = db.write(|tx| {
                tx.audit(
                    &task,
                    None,
                    Actor::af(),
                    "delivery.reconcile_failed",
                    json!({
                        "reason": "startup reconciliation failed; task left for operator repair",
                        "error": message,
                    }),
                )?;
                Ok(())
            });
        }
    }
    Ok(())
}

/// Probe the Pi CLI with a hard timeout so a hung binary cannot block startup.
fn probe_pi_command(command: &str) -> Value {
    use std::sync::mpsc;
    let command = command.to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let output = std::process::Command::new(&command).arg("--version").output();
        let _ = tx.send(output);
    });
    match rx.recv_timeout(PI_PROBE_TIMEOUT) {
        Ok(Ok(output)) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
            json!({ "installed": true, "version": version })
        }
        _ => json!({ "installed": false, "version": Value::Null }),
    }
}

fn fallback_scenario() -> Scenario {
    use std::collections::HashMap;
    let mut roles = HashMap::new();
    roles.insert(
        "main".to_string(),
        crate::scenario::RoleDecl {
            prompt: String::new(),
            name: Some("主 Agent".into()),
            description: Some("承接业务任务并组织交付".into()),
            when_to_use: Some("所有新任务的默认承接者".into()),
            model_profile: None,
            skills: Vec::new(),
            tools: Vec::new(),
            allowed_material_scopes: Vec::new(),
        },
    );
    Scenario {
        id: "scn_uninitialized".into(),
        version: "0.0.0".into(),
        digest: "".into(),
        snapshot_id: "scn_uninitialized".into(),
        root: std::path::PathBuf::from("."),
        manifest: json!({ "id": "scn_uninitialized", "roles": { "main": { "name": "主 Agent" } } }),
        roles,
        approval_required: Vec::new(),
        checkpoints: Vec::new(),
        report_template: "templates/report.md".into(),
        template_text: "# 交付文档\n\n## 结论摘要 {#summary}\n\n## 待核实事项 {#missing}\n".into(),
        limits: crate::scenario::ScenarioLimits {
            max_parallel_children: 10,
        },
        domain_packages: Vec::new(),
    }
}

/* ------------------------------------------------------------------ *
 * small helpers shared by the lifecycle functions
 * ------------------------------------------------------------------ */

fn task_status(state: &AppState, task_id: &str) -> Result<String> {
    Ok(state.db.read(|c| {
        c.query_row(
            "SELECT status FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
    })?)
}

fn latest_main_execution(state: &AppState, task_id: &str) -> Result<String> {
    Ok(state.db.read(|c| {
        c.query_row(
            "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![task_id],
            |row| row.get(0),
        )
    })?)
}

fn commit_fact(
    state: &AppState,
    task_id: &str,
    key: &str,
    value: &str,
    execution_id: Option<&str>,
) -> Result<()> {
    state.db.write(|tx| {
        let version: i64 = tx
            .tx
            .query_row(
                "SELECT COALESCE(MAX(version),0)+1 FROM context_entries WHERE task_id=? AND key=?",
                params![task_id, key],
                |row| row.get(0),
            )
            .unwrap_or(1);
        tx.tx.execute(
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,requirement_version,created_at)
             VALUES (?,?,?,?,?, '[]', 'CONFIRMED', 'user', (SELECT requirement_version FROM tasks WHERE id=?), ?)",
            params![new_id("ctx"), task_id, key, version, value, task_id, now_iso()],
        )?;
        tx.tx.execute(
            "UPDATE tasks SET context_version=context_version+1, updated_at=? WHERE id=?",
            params![now_iso(), task_id],
        )?;
        tx.audit(
            task_id,
            execution_id,
            Actor::af(),
            "context.committed",
            json!({ "key": key, "value": value, "version": version }),
        )?;
        Ok(())
    })
}

/* ------------------------------------------------------------------ *
 * lifecycle
 * ------------------------------------------------------------------ */

/// Retire only the old, automatically created scope gate. Never record a user
/// answer or touch genuine Agent questions, approvals or final-review gates.
/// This startup repair is idempotent and does not start any execution.
fn retire_legacy_scope_requests(db: &Db) -> Result<()> {
    db.write(|tx| {
        let requests = get_all_json(
            &tx.tx,
            "SELECT r.id, r.task_id, r.execution_id FROM human_requests r
             JOIN executions e ON e.id=r.execution_id AND e.role='main'
             WHERE r.status='PENDING' AND r.kind='question' AND r.action_id IS NULL
               AND json_extract(r.meta,'$.checkpointId')='scope'
               AND json_extract(r.meta,'$.askId') IS NULL
               AND json_extract(r.meta,'$.validationDecision') IS NULL",
            [],
        )?;
        for request in requests {
            let request_id = request["id"].as_str().unwrap_or("");
            let task_id = request["task_id"].as_str().unwrap_or("");
            let execution_id = request["execution_id"].as_str().unwrap_or("");
            tx.tx.execute(
                "UPDATE human_requests SET status='CANCELLED', answered_at=?,
                    meta=json_set(meta,'$.cancellationReason','automatic_scope_gate_removed')
                 WHERE id=? AND status='PENDING'",
                params![now_iso(), request_id],
            )?;
            tx.tx.execute(
                "UPDATE executions SET run_state='IDLE', updated_at=?
                 WHERE id=? AND run_state='WAITING_USER'
                   AND NOT EXISTS (SELECT 1 FROM human_requests WHERE execution_id=? AND status='PENDING')",
                params![now_iso(), execution_id, execution_id],
            )?;
            tx.audit(task_id, Some(execution_id), Actor::af(), "request.cancelled",
                json!({"requestId": request_id, "reason": "取消固定的任务启动范围确认；未代替用户作答，其他业务确认保留。"}))?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod scope_retirement_tests {
    use super::*;

    #[test]
    fn retires_only_pending_automatic_scope_requests_without_fabricating_answers() {
        let dir = std::env::temp_dir().join(format!("af-scope-retire-{}", uuid::Uuid::new_v4()));
        let db = Db::open(&dir.join("af.sqlite")).unwrap();
        db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES ('task_scope','test','test','u','ACTIVE','s','snap',?,?)", params![now_iso(),now_iso()])?;
            for (id, kind, status, meta) in [
                ("automatic", "question", "PENDING", json!({"checkpointId":"scope","factKey":"credit_scope"})),
                ("answered", "question", "ANSWERED", json!({"checkpointId":"scope"})),
                ("approval", "approval", "PENDING", json!({"checkpointId":"scope"})),
                ("question", "question", "PENDING", json!({"checkpointId":"scope","askId":"ask_1"})),
                ("validation", "question", "PENDING", json!({"checkpointId":"scope","validationDecision":true})),
                ("final", "question", "PENDING", json!({"checkpointId":"final_review"})),
            ] {
                tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,created_at,updated_at) VALUES (?,'task_scope','sess','main','ACTIVE','WAITING_USER','PRESENT',?,?)",params![id,now_iso(),now_iso()])?;
                tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,options,expires_at,answer,answered_by,meta,created_at) VALUES (?,'task_scope',?,?,?,'原始问题','原始需求','[]','9999-12-31',?,?,?,?)", params![id,id,kind,status,if status=="ANSWERED" {Some("已确认")} else {None},if status=="ANSWERED" {Some("u")} else {None},meta.to_string(),now_iso()])?;
            }
            Ok(())
        }).unwrap();
        let rows = || db.read(|c| get_all_json(c,"SELECT * FROM human_requests ORDER BY id",[])).unwrap();
        let before = rows();
        retire_legacy_scope_requests(&db).unwrap();
        let after = rows();
        for row in &after {
            if row["id"] == "automatic" {
                assert_eq!(row["status"], "CANCELLED");
                assert!(row["answer"].is_null());
                assert!(row["answered_by"].is_null());
                assert_eq!(row["body"], "原始需求");
            } else {
                assert_eq!(Some(row), before.iter().find(|r| r["id"] == row["id"]));
            }
        }
        let run_state: String = db.read(|c| Ok(c.query_row("SELECT run_state FROM executions WHERE id='automatic'",[],|r|r.get(0))?)).unwrap();
        assert_eq!(run_state,"IDLE");
        assert_eq!(db.read(|c| Ok(c.query_row("SELECT COUNT(*) FROM context_entries",[],|r|r.get::<_,i64>(0))?)).unwrap(),0);
        retire_legacy_scope_requests(&db).unwrap();
        assert_eq!(after, rows(), "startup repair must be idempotent");
        assert_eq!(db.read(|c| Ok(c.query_row("SELECT COUNT(*) FROM audit_events WHERE type='request.cancelled'",[],|r|r.get::<_,i64>(0))?)).unwrap(),1);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn retiring_scope_does_not_release_other_pending_questions_on_the_execution() {
        let dir = std::env::temp_dir().join(format!("af-scope-other-{}", uuid::Uuid::new_v4()));
        let db = Db::open(&dir.join("af.sqlite")).unwrap();
        db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES ('t','test','test','u','ACTIVE','s','snap',?,?)",params![now_iso(),now_iso()])?;
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,created_at,updated_at) VALUES ('e','t','s','main','ACTIVE','WAITING_USER','PRESENT',?,?)",params![now_iso(),now_iso()])?;
            for (id,meta) in [("scope",json!({"checkpointId":"scope"})),("real",json!({"askId":"q"}))] {
                tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,options,expires_at,meta,created_at) VALUES (?,'t','e','question','PENDING','question','question','[]','9999',?,?)",params![id,meta.to_string(),now_iso()])?;
            }
            Ok(())
        }).unwrap();
        retire_legacy_scope_requests(&db).unwrap();
        assert_eq!(db.read(|c| Ok(c.query_row("SELECT run_state FROM executions WHERE id='e'",[],|r|r.get::<_,String>(0))?)).unwrap(),"WAITING_USER");
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

fn pending_checkpoint_count(state: &AppState, task_id: &str) -> Result<i64> {
    Ok(state.db.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.checkpointId') IS NOT NULL",
            params![task_id],
            |row| row.get(0),
        )
    })?)
}

pub fn start_main_if_needed(state: &AppState, task_id: &str) -> Result<bool> {
    let task = state
        .db
        .get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))?;
    let status = task["status"].as_str().unwrap_or("");
    if matches!(status, "STOPPED" | "STOPPING") {
        return Ok(false);
    }
    if pending_checkpoint_count(state, task_id)? > 0 {
        return Ok(false);
    }
    let main_execution = latest_main_execution(state, task_id)?;
    // Real executions are tracked by execution ID, not the legacy simulated
    // engine's `main:<task>` key. An idle live process can receive a prompt;
    // a running one must not receive a second copy of the original task.
    if state.real.is_alive(&main_execution) {
        return Ok(false);
    }
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(&main_execution),
            Actor::af(),
            "execution.recovered",
            json!({ "reason": "human checkpoint answered; starting main agent" }),
        )?;
        Ok(())
    })?;
    crate::real::start_main(state, task_id, None)?;
    Ok(true)
}

pub fn handle_user_message_with_target(
    state: &AppState,
    task_id: &str,
    content: &str,
    target_role: Option<&str>,
) -> Result<()> {
    let task = state
        .db
        .get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))?;
    let status = task["status"].as_str().unwrap_or("");
    if matches!(status, "STOPPED" | "STOPPING") {
        return Ok(());
    }
    if pending_checkpoint_count(state, task_id)? > 0 {
        return Ok(());
    }
    // The first user message is an instruction, not a request to create another
    // confirmation. The main Agent asks only when the actual work needs input.
    crate::real::handle_user_message(state, task_id, content, target_role)
}

pub fn answer_request_side_effects(
    state: &AppState,
    task_id: &str,
    request: &Value,
    answer: &Value,
) -> Result<()> {
    let meta: Value = request
        .get("meta")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    // Stable option values are authoritative; the label match only keeps
    // requests created before options carried values answerable.
    let chose_revision_stop = ["value", "decision"].iter().any(|key|
        matches!(answer[*key].as_str(), Some("stop" | "先停止，检查修改要求" | "先停止")))
        || answer["selected"].as_array().is_some_and(|values| values.iter().any(|v|
            matches!(v.as_str(), Some("stop" | "先停止，检查修改要求"))));
    if meta.get("revisionContractId").is_some() && chose_revision_stop {
        mark_stopped(state,task_id)?;
        return Ok(());
    }
    if let Some(fact_key) = meta.get("factKey").and_then(Value::as_str) {
        let value = answer
            .get("value")
            .and_then(Value::as_str)
            .or_else(|| answer.get("decision").and_then(Value::as_str))
            .unwrap_or("");
        commit_fact(
            state,
            task_id,
            fact_key,
            value,
            request["execution_id"].as_str(),
        )?;
    }
    if meta.get("validationDecision").and_then(Value::as_bool) == Some(true) {
        crate::real::resume_validation_decision(state, task_id, request, answer, &meta)?;
    } else if meta.get("checkpointId").is_some() {
        start_main_if_needed(state, task_id)?;
    } else if meta.get("askId").and_then(Value::as_str).is_some() {
        crate::real::resume_answered_question(state, task_id, request, answer)?;
    }
    Ok(())
}

pub fn mark_stopped(state: &AppState, task_id: &str) -> Result<Vec<String>> {
    let _lifecycle = state.real.lifecycle_guard(task_id);
    crate::real::stop_task(state, task_id);
    let now = now_iso();
    // Only live work gets stopped. A reviewed execution keeps its outcome:
    // 'REWORK' is the verdict of a past round and stays on the old row after a
    // successor takes over, so rewriting it would erase the review history and
    // write bogus execution.stopped audit events for finished work.
    let execs = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, role, status FROM executions WHERE task_id=?
               AND status IN ('STARTING','ACTIVE','WAITING_USER','SUBMITTED','BLOCKED','UNKNOWN')",
            params![task_id],
        )
    })?;
    let mut stopped = Vec::new();
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE tasks SET status='STOPPED', stop_epoch=stop_epoch+1, updated_at=? WHERE id=?",
            params![now, task_id],
        )?;
        tx.tx.execute(
            "UPDATE human_requests SET status='CANCELLED', answered_at=? WHERE task_id=? AND status='PENDING'",
            params![now, task_id],
        )?;
        for exec in &execs {
            let id = exec["id"].as_str().unwrap_or("");
            tx.tx.execute(
                "UPDATE executions SET status='STOPPED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now, id],
            )?;
            tx.audit(
                task_id,
                Some(id),
                Actor::af(),
                "execution.stopped",
                json!({ "reason": "stopped by user" }),
            )?;
            tx.audit(
                task_id,
                Some(id),
                Actor::af(),
                "execution.released",
                json!({ "reason": "task stopped" }),
            )?;
            stopped.push(id.to_string());
        }
        tx.audit(
            task_id,
            None,
            Actor::af(),
            "task.stopped",
            json!({ "stoppedExecutions": stopped }),
        )?;
        Ok(())
    })?;
    Ok(stopped)
}

/// A delivery belongs to the round opened by the user request that produced it.
/// Anything bound to an earlier request is frozen history: it stays reviewable
/// and downloadable, but never blocks or is blocked by the current round.
pub(crate) fn round_is_current(
    conn: &rusqlite::Connection,
    task_id: &str,
    deliverable_id: Option<&str>,
) -> Result<bool> {
    let Some(deliverable_id) = deliverable_id else {
        // Legacy reports carry no round binding; keep their existing path.
        return Ok(true);
    };
    let bound: Option<String> = conn
        .query_row(
            "SELECT json_extract(snapshot,'$.sourceMessageId') FROM deliverables WHERE id=? AND task_id=?",
            params![deliverable_id, task_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let latest = crate::real::goal_completion::latest_request(conn, task_id)?;
    Ok(match bound {
        None => true,
        Some(bound) => latest.as_str() == Some(bound.as_str()),
    })
}

pub fn confirm_report(
    state: &AppState,
    task_id: &str,
    user_id: &str,
    version_id: &str,
) -> Result<()> {
    let legacy_delivery = crate::real::task_delivery_flow(state, task_id)?.0 == "legacy";
    crate::real::verify_delivery_artifact(state, task_id, version_id)?;
    state.db.write(|tx| {
        let task_status: String = tx
            .tx
            .query_row("SELECT status FROM tasks WHERE id=?", params![task_id], |row| {
                row.get(0)
            })?;
        if matches!(task_status.as_str(), "STOPPED" | "STOPPING") {
            return Err(anyhow!("task is stopped"));
        }
        // One evaluator owns every preflight condition (adopted modules,
        // assembly currency, dependency revalidation, artifact binding,
        // document content, delivery gate). Confirmation only applies the
        // lifecycle transition on top of its verdict.
        let eligibility = crate::delivery_eligibility::evaluate(
            state,
            &tx.tx,
            task_id,
            version_id,
            legacy_delivery,
        )?;
        if let Some(deliverable_id) = eligibility.module_delivery.as_deref() {
            match eligibility.status.as_str() {
                "READY" => {
                    tx.tx.execute(
                        "UPDATE deliverables SET status='DELIVERED', delivered_at=?, review_reason=NULL WHERE id=? AND status='READY'",
                        params![now_iso(), deliverable_id],
                    )?;
                    tx.audit(
                        task_id,
                        None,
                        Actor::user(user_id),
                        "delivery.confirmed",
                        serde_json::json!({
                            "deliverableId": deliverable_id,
                            "artifactVersionId": version_id,
                            "confirmedBy": user_id,
                        }),
                    )?;
                    crate::real::refresh_task_status_from_deliveries(&tx.tx, task_id)?;
                }
                "DELIVERED" => {
                    // Idempotent confirmation: the same current artifact/task
                    // already completed; never append another report.confirmed.
                    return Ok(());
                }
                other => {
                    return Err(anyhow!(
                        "该交付当前状态为 {}，已不能确认；请按最新模块版本重新组装",
                        if other.is_empty() { "缺失" } else { other }
                    ));
                }
            }
        }
        if eligibility.current_round {
            let review = crate::snapshot::report_review_state(&tx.tx, task_id)?
                .ok_or_else(|| anyhow!("report not found"))?;
            if review["versionId"].as_str() != Some(version_id) {
                return Err(anyhow!("报告版本已更新，请刷新后复核最新版本"));
            }
            if review["state"].as_str() == Some("superseded") {
                return Err(anyhow!("已收到新的意见，请等待新版本报告生成后再复核"));
            }
            if review["state"].as_str() == Some("confirmed") && eligibility.module_delivery.is_none() {
                return Ok(());
            }
            tx.tx.execute(
                "UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?",
                params![now_iso(), task_id],
            )?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND node_id='review'",
                params![now_iso(), task_id],
            )?;
        }
        let confirmed_report = get_json(
            &tx.tx,
            "SELECT blob_digest, version FROM artifact_versions WHERE id=? AND task_id=?",
            params![version_id, task_id],
        )?
        .ok_or_else(|| anyhow!("report version not found"))?;
        tx.audit(
            task_id,
            None,
            Actor::user(user_id),
            "report.confirmed",
            json!({
                "reportVersionId": version_id,
                "digest": confirmed_report["blob_digest"],
                "version": confirmed_report["version"],
                "confirmedBy": user_id,
                "confirmedAt": now_iso(),
            }),
        )?;
        Ok(())
    })?;
    Ok(())
}

/// Return only committed confirmation state, never rebuild the task's entire
/// history. Read the cursor and review state in one database snapshot.
pub fn report_confirmation_receipt(state: &AppState, task_id: &str) -> Result<Value> {
    let conn = state.db.read_conn();
    let tx = conn.unchecked_transaction()?;
    let task = get_json(&tx,
        "SELECT id,status,updated_at AS updatedAt,event_seq AS cursor FROM tasks WHERE id=?",
        params![task_id])?.ok_or_else(|| anyhow!("task not found"))?;
    let review = crate::snapshot::report_review_state(&tx, task_id)?;
    Ok(json!({"task":{"id":task["id"],"status":task["status"],"updatedAt":task["updatedAt"]},
        "cursor":task["cursor"],"reportReview":review}))
}

/// Archive a confirmed module delivery by deliverableId. All checks run in
/// the final write transaction; an artifact change invalidates the request.
pub fn archive_deliverable(
    state: &AppState,
    task_id: &str,
    deliverable_id: &str,
    user_id: &str,
) -> Result<Value> {
    let artifact_id: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT artifact_version_id FROM deliverables WHERE id=? AND task_id=? AND status='DELIVERED'",
                params![deliverable_id, task_id],
                |row| row.get(0),
            )
        })
        .ok()
        .ok_or_else(|| anyhow!("交付尚未确认或不存在，不能归档"))?;
    crate::real::verify_delivery_artifact(state, task_id, &artifact_id)?;
    state.db.write(|tx| {
        // Archiving an earlier round's confirmed report is history
        // maintenance; only the current round must be revalidated against the
        // live assembly stage. The same evaluator used by confirmation decides
        // that, so the two entry points can never disagree.
        let eligibility = crate::delivery_eligibility::evaluate(
            state,
            &tx.tx,
            task_id,
            &artifact_id,
            false,
        )?;
        if eligibility.module_delivery.as_deref() != Some(deliverable_id) {
            return Err(anyhow!("交付记录不存在"));
        }
        if eligibility.status != "DELIVERED" {
            return Err(anyhow!("交付未确认，不能归档"));
        }
        let markdown_digest = if eligibility.is_document() {
            crate::real::verify_report_content(
                state,
                &tx.tx,
                task_id,
                deliverable_id,
                &artifact_id,
            )?
        } else {
            String::new()
        };
        let action_key = format!("delivery-archive:{}:{}", deliverable_id, artifact_id);
        let archive_id = new_id("arc");
        let manifest = crate::scenario::digest_text(&format!(
            "{}:{}:{}:{}",
            task_id, deliverable_id, artifact_id, markdown_digest
        ));
        tx.tx.execute(
            "INSERT OR IGNORE INTO archives (id,task_id,report_version_id,approval_id,manifest_digest,action_key,created_at)
             VALUES (?,?,?,?,?,?,?)",
            params![archive_id, task_id, artifact_id, user_id, manifest, action_key, now_iso()],
        )?;
        let saved: Value = get_json(
            &tx.tx,
            "SELECT * FROM archives WHERE action_key=?",
            params![action_key],
        )?
        .ok_or_else(|| anyhow!("归档写入失败"))?;
        tx.audit(
            task_id,
            None,
            Actor::user(user_id),
            "delivery.archived",
            serde_json::json!({
                "deliverableId": deliverable_id,
                "artifactVersionId": artifact_id,
                "archiveId": saved["id"],
                "manifestDigest": manifest,
                "markdownDigest": markdown_digest,
            }),
        )?;
        Ok(serde_json::json!({
            "state":"SUCCEEDED",
            "archiveId": saved["id"],
            "deliverableId": deliverable_id,
            "artifactVersionId": artifact_id,
            "manifestDigest": manifest,
        }))
    })
}

pub fn archive_approved(
    state: &AppState,
    task_id: &str,
    request: &Value,
    user_id: &str,
) -> Result<()> {
    crate::real::require_legacy_delivery_path(state, task_id, "归档旧报告")?;
    let meta: Value = request
        .get("meta")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let report_version_id = meta
        .get("reportVersionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let request_id = request["id"].as_str().unwrap_or("");
    state.db.write(|tx| {
        let existing: Option<String> = tx
            .tx
            .query_row(
                "SELECT id FROM archives WHERE task_id=? AND report_version_id=?",
                params![task_id, report_version_id],
                |row| row.get(0),
            )
            .ok();
        if existing.is_some() {
            return Ok(());
        }
        let archive_id = new_id("arc");
        let manifest_digest =
            crate::scenario::digest_text(&format!("{}:{}:{}", task_id, report_version_id, request_id));
        tx.tx.execute(
            "INSERT INTO archives (id,task_id,report_version_id,approval_id,manifest_digest,action_key,created_at)
             VALUES (?,?,?,?,?,?,?)",
            params![
                archive_id,
                task_id,
                report_version_id,
                request_id,
                manifest_digest,
                format!("archive:{}", report_version_id),
                now_iso()
            ],
        )?;
        tx.audit(
            task_id,
            request["execution_id"].as_str(),
            Actor::user(user_id),
            "action.approved",
            json!({ "requestId": request_id, "reportVersionId": report_version_id }),
        )?;
        tx.audit(
            task_id,
            request["execution_id"].as_str(),
            Actor::af(),
            "action.committed",
            json!({ "archiveId": archive_id }),
        )?;
        tx.audit(
            task_id,
            request["execution_id"].as_str(),
            Actor::af(),
            "report.archived",
            json!({ "archiveId": archive_id, "reportVersionId": report_version_id, "manifestDigest": manifest_digest }),
        )?;
        Ok(())
    })?;
    Ok(())
}

pub fn audit_approval_rejected(
    state: &AppState,
    task_id: &str,
    request: &Value,
    user_id: &str,
    note: Option<&str>,
) -> Result<()> {
    state.db.write(|tx| {
        tx.audit(
            task_id,
            request["execution_id"].as_str(),
            Actor::user(user_id),
            "action.rejected",
            json!({ "requestId": request["id"], "note": note }),
        )?;
        Ok(())
    })?;
    Ok(())
}

/// Spawn a replacement execution for one role after a rework decision.
///
/// Re-dispatch is a recovery entry: it must reuse the same contract binding and
/// stale checks as any other rebuild, never create an unbound execution.
pub fn spawn_rework(
    state: &AppState,
    task_id: &str,
    role: &str,
    predecessor: &str,
) -> Result<String> {
    let execution_id = crate::real::create_respawn_execution(
        state,
        task_id,
        predecessor,
        "rework",
        "execution.created",
    )?;
    crate::real::spawn_execution(
        state,
        task_id,
        &execution_id,
        &format!("你是 {role}。按返工意见重新完成本专业 part，并重新提交结果。"),
    )?;
    Ok(execution_id)
}

/// Restart main with an explicit continuation prompt. Used by the supervisor when
/// the process is gone (restart, crash) but the plan still has main work left.
pub fn resume_main(state: &AppState, task_id: &str, prompt: &str) -> Result<()> {
    let status = task_status(state, task_id)?;
    if matches!(status.as_str(), "STOPPED" | "STOPPING" | "DELIVERED") {
        return Err(anyhow!("task {task_id} cannot be resumed from {status}"));
    }
    state.db.write(|tx| {
        // Retire the dead main so supervision sees exactly one live main.
        tx.tx.execute(
            "UPDATE executions SET status='UNKNOWN', run_state='IDLE', cleanup_state='RELEASED', updated_at=?
              WHERE task_id=? AND role='main' AND status='ACTIVE'
                AND id <> (SELECT id FROM executions WHERE task_id=? AND role='main'
                            ORDER BY created_at DESC, rowid DESC LIMIT 1)",
            params![now_iso(), task_id, task_id],
        )?;
        tx.tx.execute(
            "UPDATE tasks SET status='ACTIVE', updated_at=? WHERE id=?",
            params![now_iso(), task_id],
        )?;
        tx.audit(
            task_id,
            None,
            Actor::af(),
            "task.resumed",
            json!({ "reason": "supervisor rebuilding idle main for remaining current-request work" }),
        )?;
        let main: String = tx.tx.query_row("SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![task_id],|r|r.get(0))?;
        tx.audit(task_id, Some(&main), Actor::af(), "execution.session_rebuilt",
            json!({"role":"main","reason":"automatic recovery of remaining current-request work"}))?;
        Ok(())
    })?;
    crate::real::start_main(state, task_id, Some(prompt))
}

/// Only the authenticated user endpoint may lift STOPPED. Fresh execution
/// identity keeps every pre-stop token revoked, including delayed callbacks.
pub(crate) fn prepare_stopped_resume(state: &AppState, task_id: &str, user_id: &str) -> Result<String> {
    let _lifecycle = state.real.lifecycle_guard(task_id);
    state.db.write(|tx| {
        let changed=tx.tx.execute("UPDATE tasks SET status='ACTIVE',updated_at=? WHERE id=? AND status='STOPPED'",params![now_iso(),task_id])?;
        if changed!=1 { return Err(anyhow!("只有已停止的任务可显式继续；请刷新当前状态")); }
        let old=get_json(&tx.tx,"SELECT * FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![task_id])?.ok_or_else(||anyhow!("主执行不存在"))?;
        let execution=new_id("exec"); let session=new_id("sess"); let at=now_iso();
        let generation:i64=tx.tx.query_row("SELECT COALESCE(MAX(generation),0)+1 FROM executions WHERE task_id=? AND role='main'",params![task_id],|r|r.get(0))?;
        tx.tx.execute("INSERT INTO agent_sessions(id,task_id,role,session_rel_dir,execution_id,created_at) VALUES(?,?,'main',?,?,?)",params![session,task_id,format!("sessions/{session}"),execution,at])?;
        tx.tx.execute("INSERT INTO executions(id,task_id,session_id,role,status,run_state,cleanup_state,generation,predecessor_execution_id,allowed_tools,created_at,updated_at) VALUES(?,?,?,'main','ACTIVE','IDLE','PRESENT',?,?,?,?,?)",params![execution,task_id,session,generation,old["id"].as_str().unwrap_or(""),old["allowed_tools"].as_str().unwrap_or("[]"),at,at])?;
        // A frozen pending submission can still be reviewed without restarting
        // its author. Keep RELEASED so all of that author's tokens stay revoked.
        let pending=get_all_json(&tx.tx,"SELECT e.id,e.plan_node_id,r.task_contract_id,r.standard_digest FROM executions e JOIN plan_nodes n ON n.execution_id=e.id AND n.task_id=e.task_id JOIN tasks t ON t.id=e.task_id AND t.plan_version=n.plan_version JOIN execution_results r ON r.execution_id=e.id AND r.task_id=e.task_id WHERE e.task_id=? AND e.status='STOPPED' AND r.review_state='PENDING' AND r.superseded_by IS NULL",params![task_id])?;
        for row in pending {
            if let Some(spec)=crate::task_contract::load_spec(&tx.tx,task_id,row["plan_node_id"].as_str().unwrap_or(""))? {
                if crate::task_contract::contract_is_current(&spec,row["task_contract_id"].as_str().unwrap_or(""),row["standard_digest"].as_str().unwrap_or("")) {
                    tx.tx.execute("UPDATE executions SET status='SUBMITTED',cleanup_state='RELEASED',run_state='IDLE',updated_at=? WHERE id=?",params![at,row["id"].as_str().unwrap_or("")])?;
                    tx.audit(task_id,row["id"].as_str(),Actor::user(user_id),"execution.review_restored",json!({"reason":"继续审核冻结结果，原执行权限保持撤销"}))?;
                }
            }
        }
        // Revalidate real receipts against the current goal before scheduling
        // anything. A ready report returns to review, an answer to delivered.
        crate::real::revalidate_task_deliveries(&tx.tx,task_id)?;
        let status:String=tx.tx.query_row("SELECT status FROM tasks WHERE id=?",params![task_id],|r|r.get(0))?;
        tx.audit(task_id,Some(&execution),Actor::user(user_id),"task.user_resumed",json!({"previousExecutionId":old["id"],"executionId":execution,"status":status,"reason":"用户显式继续，复用已有成果"}))?;
        Ok(status)
    })
}

pub fn resume_stopped(state: &AppState, task_id: &str, user_id: &str) -> Result<()> {
    let status=prepare_stopped_resume(state,task_id,user_id)?;
    if status=="ACTIVE" {
        crate::real::start_main(state,task_id,Some("【用户继续】只完成当前用户目标尚未完成的工作。先读取最新计划、待审结果、已验收成果和取消的用户问题；复用已有证据与成果，不重复取证、计算或交付。原停止前的执行保持失效；有待审结果先审核，未完成节点按原契约继续。先前取消的问题只有仍影响当前目标才重新提出。"))?;
    }
    Ok(())
}

pub fn recover_main(state: &AppState, task_id: &str, user_id: &str) -> Result<()> {
    let status = task_status(state, task_id)?;
    if status == "STOPPED" {
        return Err(anyhow!("stopped tasks cannot be recovered"));
    }
    state.db.write(|tx| {
        // Repair only unambiguous owners under the frozen contract. Transaction
        // rollback keeps both the task and its dispatches unchanged on failure.
        for execution in crate::dispatch::unbound_executions(&tx.tx, task_id)? {
            let execution_id = execution["id"].as_str().unwrap_or("");
            if crate::dispatch::restore_binding(&tx.tx, task_id, execution_id, &now_iso())? {
                tx.audit(task_id, Some(execution_id), Actor::user(user_id),
                    "execution.dispatch_restored",
                    json!({"nodeId":execution["plan_node_id"],"executionId":execution_id,"source":"task_recovery"}))?;
            }
        }
        tx.tx.execute(
            "UPDATE tasks SET status='ACTIVE', updated_at=? WHERE id=?",
            params![now_iso(), task_id],
        )?;
        tx.audit(
            task_id,
            None,
            Actor::user(user_id),
            "task.recovered",
            json!({ "reason": "authorized recovery by user" }),
        )?;
        Ok(())
    })?;
    crate::real::start_main(state, task_id, Some(
        "【AF 人工恢复】用户要求继续未完成的工作。先读当前用户目标、冻结验收标准和交付回执，只处理尚未完成的义务。复用已验收结果，不重复取证、计算或交付，也不重新规划已完成部分。按目标使用 af_deliver 交付答案、计算、核对结果、操作回执或文档；只有明确的旧版文档流程才用旧报告工具。模块化文档采用已验收 resultIds，按原标准组装，等待用户确认。仅依赖复核时按原标准局部退回，不调用需求变更。必要输入不可得时明确缺口及影响，需要用户决策时集中提问；调用失败只修正具体问题。",
    ))
}
