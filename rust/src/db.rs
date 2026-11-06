use crate::models::{Actor, AfEvent};
use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use tokio::sync::broadcast;
use uuid::Uuid;

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn new_id(prefix: &str) -> String {
    let id = Uuid::new_v4().simple().to_string();
    format!("{}_{}", prefix, &id[..12])
}

const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS tasks (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  goal TEXT NOT NULL,
  owner_id TEXT NOT NULL,
  status TEXT NOT NULL,
  scenario_id TEXT NOT NULL,
  scenario_snapshot_id TEXT NOT NULL,
  requirement_version INTEGER NOT NULL DEFAULT 1,
  context_version INTEGER NOT NULL DEFAULT 0,
  plan_version INTEGER NOT NULL DEFAULT 0,
  event_seq INTEGER NOT NULL DEFAULT 0,
  stop_epoch INTEGER NOT NULL DEFAULT 0,
  model_profile TEXT,
  sim_state TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS task_access (
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  subject_id TEXT NOT NULL,
  permission TEXT NOT NULL,
  PRIMARY KEY (task_id, subject_id, permission)
);
CREATE INDEX IF NOT EXISTS task_access_subject ON task_access(subject_id);

CREATE TABLE IF NOT EXISTS agent_sessions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id),
  role TEXT NOT NULL,
  pi_session_id TEXT,
  session_rel_dir TEXT NOT NULL,
  execution_id TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS executions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id),
  session_id TEXT NOT NULL,
  plan_node_id TEXT,
  role TEXT NOT NULL,
  status TEXT NOT NULL,
  run_state TEXT NOT NULL,
  cleanup_state TEXT NOT NULL,
  generation INTEGER NOT NULL DEFAULT 1,
  deadline TEXT,
  predecessor_execution_id TEXT,
  progress TEXT,
  allowed_tools TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS executions_task ON executions(task_id, created_at);

CREATE TABLE IF NOT EXISTS plan_versions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  digest TEXT,
  created_by TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(task_id, version)
);
CREATE TABLE IF NOT EXISTS plan_nodes (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  plan_version INTEGER NOT NULL,
  node_id TEXT NOT NULL,
  title TEXT NOT NULL,
  assignee TEXT NOT NULL,
  status TEXT NOT NULL,
  deps TEXT NOT NULL,
  requirement_version INTEGER NOT NULL,
  execution_id TEXT,
  updated_at TEXT NOT NULL,
  UNIQUE(task_id, plan_version, node_id)
);

CREATE TABLE IF NOT EXISTS scenario_snapshots (
  id TEXT PRIMARY KEY,
  scenario_id TEXT NOT NULL,
  version TEXT NOT NULL,
  digest TEXT NOT NULL,
  manifest TEXT NOT NULL,
  root_rel_dir TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(scenario_id, digest)
);

CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  execution_id TEXT,
  sender TEXT NOT NULL,
  role TEXT NOT NULL,
  content TEXT NOT NULL,
  client_message_id TEXT,
  created_at TEXT NOT NULL,
  UNIQUE(task_id, client_message_id)
);
CREATE INDEX IF NOT EXISTS messages_task ON messages(task_id, created_at);

CREATE TABLE IF NOT EXISTS human_requests (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  generation INTEGER NOT NULL DEFAULT 1,
  kind TEXT NOT NULL,
  status TEXT NOT NULL,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  options TEXT NOT NULL DEFAULT '[]',
  action_id TEXT,
  action_hash TEXT,
  expires_at TEXT NOT NULL,
  answer TEXT,
  answered_by TEXT,
  answered_at TEXT,
  meta TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS human_requests_task ON human_requests(task_id, created_at);

CREATE TABLE IF NOT EXISTS tool_calls (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  tool_name TEXT NOT NULL,
  args TEXT NOT NULL DEFAULT '{}',
  state TEXT NOT NULL,
  result TEXT,
  error TEXT,
  created_at TEXT NOT NULL,
  completed_at TEXT
);

CREATE TABLE IF NOT EXISTS artifacts (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  current_version INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS artifact_versions (
  id TEXT PRIMARY KEY,
  artifact_id TEXT NOT NULL REFERENCES artifacts(id),
  task_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  blob_digest TEXT NOT NULL,
  mime TEXT NOT NULL,
  size INTEGER NOT NULL,
  created_by_execution_id TEXT,
  record_id TEXT,
  meta TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  UNIQUE(artifact_id, version)
);
CREATE INDEX IF NOT EXISTS artifact_versions_task ON artifact_versions(task_id);

CREATE TABLE IF NOT EXISTS evidence (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  material_version_id TEXT NOT NULL,
  locator TEXT NOT NULL,
  quote TEXT NOT NULL,
  digest TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS evidence_task ON evidence(task_id);

CREATE TABLE IF NOT EXISTS findings (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  result_id TEXT,
  key TEXT NOT NULL,
  title TEXT NOT NULL,
  statement TEXT NOT NULL,
  state TEXT NOT NULL,
  evidence_refs TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(task_id, execution_id, key)
);
CREATE INDEX IF NOT EXISTS findings_task ON findings(task_id);

CREATE TABLE IF NOT EXISTS execution_results (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  requirement_version INTEGER NOT NULL,
  summary TEXT NOT NULL,
  findings TEXT NOT NULL,
  artifact_refs TEXT NOT NULL,
  evidence_refs TEXT NOT NULL,
  unresolved TEXT NOT NULL,
  review_state TEXT NOT NULL,
  review_record_id TEXT,
  created_at TEXT NOT NULL,
  UNIQUE(execution_id, version)
);

CREATE TABLE IF NOT EXISTS audit_events (
  record_id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  execution_id TEXT,
  actor_type TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  actor_role TEXT,
  type TEXT NOT NULL,
  occurred_at TEXT NOT NULL,
  payload TEXT NOT NULL,
  payload_ref TEXT,
  causation_id TEXT,
  UNIQUE(task_id, seq)
);
CREATE INDEX IF NOT EXISTS audit_events_task ON audit_events(task_id, seq);
CREATE TRIGGER IF NOT EXISTS audit_events_no_update
BEFORE UPDATE ON audit_events
BEGIN
  SELECT RAISE(ABORT, 'audit_events are append-only');
END;
CREATE TRIGGER IF NOT EXISTS audit_events_no_delete
BEFORE DELETE ON audit_events
BEGIN
  SELECT RAISE(ABORT, 'audit_events are append-only');
END;

CREATE TABLE IF NOT EXISTS context_entries (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  key TEXT NOT NULL,
  version INTEGER NOT NULL,
  value TEXT NOT NULL,
  source_refs TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL,
  committed_by TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(task_id, key, version)
);
CREATE TABLE IF NOT EXISTS context_snapshots (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  context_version INTEGER NOT NULL,
  requirement_version INTEGER NOT NULL,
  brief TEXT NOT NULL,
  digest TEXT NOT NULL,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS archives (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  report_version_id TEXT NOT NULL,
  approval_id TEXT NOT NULL,
  manifest_digest TEXT NOT NULL,
  action_key TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(action_key)
);

CREATE TABLE IF NOT EXISTS hidden_tasks (
  task_id TEXT NOT NULL,
  subject_id TEXT NOT NULL,
  hidden_at TEXT NOT NULL,
  PRIMARY KEY (task_id, subject_id)
);

CREATE TABLE IF NOT EXISTS local_users (
  id TEXT PRIMARY KEY,
  username TEXT NOT NULL UNIQUE,
  display_name TEXT NOT NULL,
  password_salt TEXT NOT NULL,
  password_hash TEXT NOT NULL,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS usage_ledger (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  model_call_id TEXT NOT NULL,
  state TEXT NOT NULL,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  cost REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS idempotency_keys (
  scope TEXT NOT NULL,
  key TEXT NOT NULL,
  request_hash TEXT NOT NULL,
  response TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY(scope, key)
);
"#;

pub struct Db {
    conn: std::sync::Arc<Mutex<Connection>>,
    hub: broadcast::Sender<AfEvent>,
}

impl Clone for Db {
    fn clone(&self) -> Self {
        Self {
            conn: self.conn.clone(),
            hub: self.hub.clone(),
        }
    }
}

pub struct TxCtx<'a> {
    pub tx: rusqlite::Transaction<'a>,
    pub events: Vec<AfEvent>,
}

impl<'a> TxCtx<'a> {
    pub fn audit(
        &mut self,
        task_id: &str,
        execution_id: Option<&str>,
        actor: Actor,
        event_type: &str,
        payload: Value,
    ) -> Result<AfEvent> {
        let seq: i64 = self
            .tx
            .query_row(
                "SELECT COALESCE(MAX(seq),0)+1 FROM audit_events WHERE task_id=?",
                params![task_id],
                |row| row.get(0),
            )
            .context("audit seq")?;
        let record_id = new_id("evt");
        let occurred_at = now_iso();
        self.tx.execute(
            "INSERT INTO audit_events (record_id, task_id, seq, execution_id, actor_type, actor_id, actor_role, type, occurred_at, payload)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                record_id,
                task_id,
                seq,
                execution_id,
                actor.actor_type,
                actor.id,
                actor.role,
                event_type,
                occurred_at,
                serde_json::to_string(&payload)?,
            ],
        )?;
        self.tx.execute(
            "UPDATE tasks SET event_seq=?, updated_at=? WHERE id=?",
            params![seq, occurred_at, task_id],
        )?;
        let event = AfEvent {
            record_id,
            task_id: task_id.to_string(),
            seq,
            execution_id: execution_id.map(ToString::to_string),
            actor,
            event_type: event_type.to_string(),
            occurred_at,
            causation_id: None,
            payload,
            payload_ref: None,
        };
        self.events.push(event.clone());
        Ok(event)
    }
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).context("open sqlite")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 10_000)?;
        conn.execute_batch(MIGRATIONS)
            .context("schema migrations")?;
        let has_review_record: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('execution_results') WHERE name='review_record_id'",
            [],
            |row| row.get(0),
        )?;
        if has_review_record == 0 {
            conn.execute(
                "ALTER TABLE execution_results ADD COLUMN review_record_id TEXT",
                [],
            )?;
        }
        let (hub, _) = broadcast::channel(4096);
        Ok(Self {
            conn: std::sync::Arc::new(Mutex::new(conn)),
            hub,
        })
    }

    pub fn hub(&self) -> broadcast::Sender<AfEvent> {
        self.hub.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.lock();
        Ok(f(&conn)?)
    }

    pub fn read_conn(&self) -> MutexGuard<'_, Connection> {
        self.lock()
    }

    pub fn write<T>(&self, f: impl FnOnce(&mut TxCtx<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.lock();
        let tx = conn.transaction().context("begin transaction")?;
        let mut ctx = TxCtx {
            tx,
            events: Vec::new(),
        };
        let out = f(&mut ctx)?;
        let TxCtx { tx, events } = ctx;
        tx.commit().context("commit transaction")?;
        for event in events {
            let _ = self.hub.send(event);
        }
        Ok(out)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.write(|tx| {
            tx.tx.execute(
                "INSERT INTO app_settings (key,value,updated_at) VALUES (?,?,?)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                params![key, value, now_iso()],
            )?;
            Ok(())
        })
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<Value>> {
        let raw: Option<String> = self.read(|c| {
            c.query_row(
                "SELECT value FROM app_settings WHERE key=?",
                params![key],
                |row| row.get(0),
            )
            .optional()
        })?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn get_task(&self, task_id: &str) -> Result<Option<Value>> {
        self.read(|c| {
            c.query_row("SELECT * FROM tasks WHERE id=?", params![task_id], |row| {
                let mut map = serde_json::Map::new();
                for (i, name) in row.as_ref().column_names().enumerate() {
                    let value: rusqlite::types::Value = row.get(i)?;
                    map.insert(name.to_string(), sql_to_json(value));
                }
                Ok(Value::Object(map))
            })
            .optional()
        })
    }

    pub fn requirement_version(&self, task_id: &str) -> Result<i64> {
        Ok(self.read(|c| {
            c.query_row(
                "SELECT requirement_version FROM tasks WHERE id=?",
                params![task_id],
                |row| row.get(0),
            )
        })?)
    }

    pub fn sim_state(&self, task_id: &str) -> Result<Value> {
        let raw: Option<String> = self.read(|c| {
            c.query_row(
                "SELECT sim_state FROM tasks WHERE id=?",
                params![task_id],
                |row| row.get(0),
            )
            .optional()
        })?;
        Ok(raw
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({})))
    }

    pub fn set_sim_state(&self, task_id: &str, patch: Value) -> Result<()> {
        self.write(|tx| {
            let raw: String = tx.tx.query_row(
                "SELECT sim_state FROM tasks WHERE id=?",
                params![task_id],
                |row| row.get(0),
            )?;
            let mut current: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            if let (Some(obj), Some(patch)) = (current.as_object_mut(), patch.as_object()) {
                for (k, v) in patch {
                    obj.insert(k.clone(), v.clone());
                }
            }
            tx.tx.execute(
                "UPDATE tasks SET sim_state=?, updated_at=? WHERE id=?",
                params![serde_json::to_string(&current)?, now_iso(), task_id],
            )?;
            Ok(())
        })
    }

    pub fn grants(&self, task_id: &str, subject_id: &str) -> Result<Vec<String>> {
        self.read(|c| {
            let mut stmt =
                c.prepare("SELECT permission FROM task_access WHERE task_id=? AND subject_id=?")?;
            let rows =
                stmt.query_map(params![task_id, subject_id], |row| row.get::<_, String>(0))?;
            rows.collect()
        })
    }
}

pub fn sql_to_json(value: rusqlite::types::Value) -> Value {
    use rusqlite::types::Value as V;
    match value {
        V::Null => Value::Null,
        V::Integer(i) => json!(i),
        V::Real(f) => json!(f),
        V::Text(t) => Value::String(t),
        V::Blob(b) => Value::String(hex::encode(b)),
    }
}

pub fn get_json(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Value>> {
    Ok(conn
        .query_row(sql, params, |row| {
            let mut map = serde_json::Map::new();
            for (i, name) in row.as_ref().column_names().enumerate() {
                let value: rusqlite::types::Value = row.get(i)?;
                map.insert(name.to_string(), sql_to_json(value));
            }
            Ok(Value::Object(map))
        })
        .optional()?)
}

pub fn get_all_json(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(sql)?;
    let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let rows = stmt.query_map(params, |row| {
        let mut map = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            let value: rusqlite::types::Value = row.get(i)?;
            map.insert(name.clone(), sql_to_json(value));
        }
        Ok(Value::Object(map))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}
