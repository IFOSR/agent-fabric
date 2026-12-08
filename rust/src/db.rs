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
  updated_at TEXT NOT NULL,
  contract_flow TEXT NOT NULL DEFAULT 'contract'
);

-- No business payload: durable stop fence and retryable erasure manifest.
CREATE TABLE IF NOT EXISTS deleted_tasks (
  task_id TEXT PRIMARY KEY,
  requested_by TEXT NOT NULL,
  blob_digests TEXT NOT NULL DEFAULT '[]',
  completed INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS report_section_drafts (
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  requirement_version INTEGER NOT NULL,
  section_key TEXT NOT NULL,
  content TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY(task_id, requirement_version, section_key)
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

-- Immutable record of what the gate actually evaluated for one finding.
CREATE TABLE IF NOT EXISTS evaluation_records (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  finding_id TEXT NOT NULL,
  revision_id TEXT NOT NULL,
  engine TEXT NOT NULL,
  claims TEXT NOT NULL,
  evidence TEXT NOT NULL,
  verdicts TEXT NOT NULL,
  decision TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS evaluation_task ON evaluation_records(task_id);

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
  standard_digest TEXT,
  finding_refs TEXT NOT NULL DEFAULT '[]',
  content TEXT NOT NULL DEFAULT '{}',
  frozen TEXT NOT NULL DEFAULT '{}',
  revision_of TEXT,
  superseded_by TEXT,
  standard_responses TEXT NOT NULL DEFAULT '[]',
  dependency_refs TEXT NOT NULL DEFAULT '[]',
  delivery_mode TEXT NOT NULL DEFAULT 'DELEGATED',
  plan_node_id TEXT,
  created_at TEXT NOT NULL,
  UNIQUE(execution_id, version)
);

/* Versioned assembly stage: once every build-required module has a current
 * valid result, the task enters a read-only assembly phase bound to the
 * requirement/plan and the adopted result versions. Rework, replan, requirement
 * change or a late business write exits/invalidates it. */
CREATE TABLE IF NOT EXISTS task_assembly_stages (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  requirement_version INTEGER NOT NULL,
  plan_version INTEGER NOT NULL,
  fingerprint TEXT NOT NULL,
  adopted_refs TEXT NOT NULL,
  status TEXT NOT NULL,
  exit_reason TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS task_assembly_stages_task ON task_assembly_stages(task_id, status);

/* One record per plan node: the scope, basis, inputs, output form and the
 * versioned standards a delivery is judged against. Standards are frozen with
 * the plan version so later edits create a new contract, not a retroactive one. */
CREATE TABLE IF NOT EXISTS task_specs (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  plan_version INTEGER NOT NULL,
  node_id TEXT NOT NULL,
  module_id TEXT,
  assignee TEXT NOT NULL,
  mode TEXT NOT NULL,
  scope TEXT NOT NULL,
  basis TEXT NOT NULL,
  inputs TEXT NOT NULL,
  expected_output TEXT NOT NULL,
  standards TEXT NOT NULL,
  standard_digest TEXT NOT NULL,
  contract_id TEXT,
  requirement_version INTEGER NOT NULL,
  domain_revision_id TEXT,
  created_at TEXT NOT NULL,
  UNIQUE(task_id, plan_version, node_id)
);

/* Explicit, itemized acceptance history. Delegated results are accepted by the
 * main Agent; self-executed results are verified by the same owner. The record
 * keeps the standard version so it can never be reinterpreted by a newer one. */
CREATE TABLE IF NOT EXISTS result_reviews (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  result_id TEXT NOT NULL,
  reviewer_execution_id TEXT NOT NULL,
  decision TEXT NOT NULL,
  standard_digest TEXT NOT NULL,
  standard_reviews TEXT NOT NULL,
  rework_items TEXT NOT NULL,
  feedback TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS result_reviews_result ON result_reviews(result_id);

/* A delivery is the user-facing result of a task: an answer, calculation,
 * material check, operation receipt or a document assembled from finalized
 * modules. Its content is frozen; revisions create a new row. */
CREATE TABLE IF NOT EXISTS deliverables (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  form TEXT NOT NULL,
  status TEXT NOT NULL,
  title TEXT NOT NULL,
  content TEXT NOT NULL,
  result_refs TEXT NOT NULL,
  snapshot TEXT NOT NULL,
  digest TEXT NOT NULL,
  revision_of TEXT,
  superseded_by TEXT,
  review_reason TEXT,
  artifact_version_id TEXT,
  created_by_execution_id TEXT NOT NULL,
  created_at TEXT NOT NULL,
  delivered_at TEXT
);
CREATE INDEX IF NOT EXISTS deliverables_task ON deliverables(task_id);
CREATE INDEX IF NOT EXISTS deliverables_digest ON deliverables(task_id,digest);
CREATE TRIGGER IF NOT EXISTS deliverables_immutable
BEFORE UPDATE OF form,title,content,result_refs,snapshot,digest ON deliverables
BEGIN
  SELECT RAISE(ABORT, 'deliverable content is immutable; create a revision');
END;

-- Confirmed result content is immutable. Review/state transitions may still
-- update review_state and review records, but not the accepted payload.
CREATE TRIGGER IF NOT EXISTS execution_result_content_immutable
BEFORE UPDATE OF content,frozen,findings,evidence_refs,standard_responses,dependency_refs,task_contract_id,standard_digest ON execution_results
WHEN OLD.review_state IN ('ACCEPTED','VERIFIED','SUPERSEDED','STALE','REWORK')
BEGIN
  SELECT RAISE(ABORT, 'confirmed result content is immutable; submit a new version');
END;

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
-- Confirmation and audit projections locate business events by task and type.
CREATE INDEX IF NOT EXISTS audit_events_task_type ON audit_events(task_id, type, seq);
-- Execution snapshots and recovery inspect individual histories. Without these
-- indexes, opening a task with many rebuilds scans the entire audit per row.
CREATE INDEX IF NOT EXISTS audit_events_execution_type ON audit_events(execution_id, type, seq);
CREATE INDEX IF NOT EXISTS audit_events_task_execution ON audit_events(task_id, execution_id, seq);
CREATE INDEX IF NOT EXISTS tool_calls_execution ON tool_calls(execution_id, created_at);
CREATE INDEX IF NOT EXISTS findings_execution ON findings(execution_id);
CREATE INDEX IF NOT EXISTS execution_results_execution_review ON execution_results(execution_id, review_state, version);
CREATE INDEX IF NOT EXISTS executions_predecessor ON executions(predecessor_execution_id, created_at);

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
  requirement_version INTEGER NOT NULL DEFAULT 0,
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

-- Request-time context budget: config vs. target vs. actually sent output
-- limit, with the input estimate used by the runtime. Kept out of the audit
-- stream so ordinary requests do not flood it; only squeezes are audited.
CREATE TABLE IF NOT EXISTS request_observations (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  request_seq INTEGER NOT NULL,
  provider TEXT,
  model TEXT,
  api TEXT,
  context_window INTEGER NOT NULL DEFAULT 0,
  configured_max_tokens INTEGER NOT NULL DEFAULT 0,
  target_output_tokens INTEGER NOT NULL DEFAULT 0,
  sent_max_tokens INTEGER NOT NULL DEFAULT 0,
  input_estimate INTEGER NOT NULL DEFAULT 0,
  safety_margin INTEGER NOT NULL DEFAULT 0,
  clamped INTEGER NOT NULL DEFAULT 0,
  reason TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS request_observations_execution ON request_observations(execution_id, request_seq);

-- One durable row per recovery attempt so retries are idempotent across
-- restarts and the UI can show the strategy actually in flight.
CREATE TABLE IF NOT EXISTS recovery_operations (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  trigger_seq INTEGER NOT NULL DEFAULT 0,
  strategy TEXT NOT NULL,
  state TEXT NOT NULL,
  attempt INTEGER NOT NULL DEFAULT 1,
  reason TEXT,
  detail TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(task_id, execution_id, kind, trigger_seq)
);
CREATE INDEX IF NOT EXISTS recovery_operations_execution ON recovery_operations(execution_id, updated_at);

-- Durable working state used to rebuild a session or to answer a compaction
-- without re-summarizing a full window with the model.
CREATE TABLE IF NOT EXISTS execution_checkpoints (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  trigger TEXT NOT NULL,
  state TEXT NOT NULL,
  summary TEXT NOT NULL,
  digest TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS execution_checkpoints_execution ON execution_checkpoints(execution_id, version);

-- ------------------------------------------------------------------
-- Scenario workspace (one immutable identity per data directory)
-- ------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS scenario_workspace (
  singleton_key INTEGER PRIMARY KEY CHECK(singleton_key=1),
  scenario_id TEXT NOT NULL UNIQUE,
  active_revision_id TEXT,
  builder_task_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS scenario_revisions (
  id TEXT PRIMARY KEY,
  scenario_id TEXT NOT NULL,
  parent_revision_id TEXT,
  schema_version INTEGER NOT NULL,
  editable TEXT NOT NULL,
  effective TEXT NOT NULL,
  digest TEXT NOT NULL,
  effective_digest TEXT NOT NULL,
  sources_digest TEXT NOT NULL DEFAULT '',
  actor_id TEXT NOT NULL,
  builder_task_id TEXT,
  applied_from_draft_id TEXT,
  created_at TEXT NOT NULL,
  UNIQUE(scenario_id, digest)
);
CREATE INDEX IF NOT EXISTS scenario_revisions_scenario ON scenario_revisions(scenario_id, created_at);

CREATE TABLE IF NOT EXISTS scenario_drafts (
  id TEXT PRIMARY KEY,
  scenario_id TEXT NOT NULL,
  base_revision_id TEXT,
  seq INTEGER NOT NULL,
  status TEXT NOT NULL,
  editable TEXT NOT NULL,
  validation TEXT NOT NULL DEFAULT '{}',
  generated_from TEXT NOT NULL DEFAULT '{}',
  applied_revision_id TEXT,
  created_by TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS scenario_drafts_scenario ON scenario_drafts(scenario_id, updated_at);

CREATE TABLE IF NOT EXISTS scenario_sources (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'file',
  current_version_id TEXT,
  excluded INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS scenario_source_versions (
  id TEXT PRIMARY KEY,
  source_id TEXT NOT NULL,
  blob_digest TEXT NOT NULL,
  mime TEXT NOT NULL,
  size INTEGER NOT NULL,
  extraction_state TEXT NOT NULL,
  extracted_digest TEXT,
  extracted_chars INTEGER NOT NULL DEFAULT 0,
  extraction_error TEXT,
  uploaded_by TEXT NOT NULL,
  message_ref TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS scenario_source_versions_source ON scenario_source_versions(source_id, created_at);

CREATE TABLE IF NOT EXISTS scenario_field_provenance (
  id TEXT PRIMARY KEY,
  owner_kind TEXT NOT NULL,
  owner_id TEXT NOT NULL,
  pointer TEXT NOT NULL,
  source_kind TEXT NOT NULL,
  source_ref TEXT,
  manual INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  UNIQUE(owner_kind, owner_id, pointer)
);

CREATE TABLE IF NOT EXISTS scenario_jobs (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  status TEXT NOT NULL,
  task_id TEXT,
  execution_id TEXT,
  draft_id TEXT,
  input_digest TEXT,
  progress TEXT NOT NULL DEFAULT '{}',
  output_digest TEXT,
  error TEXT,
  lease_owner TEXT,
  lease_expires_at TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  idempotency_key TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(kind, idempotency_key)
);

CREATE TABLE IF NOT EXISTS scenario_apply_authorizations (
  id TEXT PRIMARY KEY,
  draft_id TEXT NOT NULL,
  draft_seq INTEGER NOT NULL,
  preview_digest TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  source TEXT NOT NULL DEFAULT 'ui',
  source_ref TEXT,
  consumed INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  consumed_at TEXT
);
CREATE INDEX IF NOT EXISTS scenario_apply_auth_draft ON scenario_apply_authorizations(draft_id, draft_seq);

CREATE TABLE IF NOT EXISTS scenario_extensions (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  extension_version_id TEXT,
  status TEXT NOT NULL,
  digest TEXT NOT NULL,
  manifest TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS extension_versions (
  id TEXT PRIMARY KEY,
  extension_id TEXT NOT NULL,
  digest TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  blob_digest TEXT NOT NULL,
  size INTEGER NOT NULL,
  manifest TEXT NOT NULL DEFAULT '{}',
  status TEXT NOT NULL,
  validation TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  UNIQUE(extension_id, digest)
);

CREATE TABLE IF NOT EXISTS scenario_connections (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  plugin_id TEXT NOT NULL,
  connection_type TEXT NOT NULL,
  config TEXT NOT NULL DEFAULT '{}',
  credential_ref TEXT,
  config_digest TEXT NOT NULL,
  verify_state TEXT NOT NULL DEFAULT 'UNVERIFIED',
  verify_error TEXT,
  verified_at TEXT,
  revoked_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS connection_grants (
  id TEXT PRIMARY KEY,
  connection_id TEXT NOT NULL,
  role_id TEXT,
  operations TEXT NOT NULL DEFAULT '[]',
  granted_by TEXT NOT NULL,
  source_ref TEXT,
  revoked_at TEXT,
  created_at TEXT NOT NULL
);
"#;

/// Explicit, persisted compatibility boundary between itemized-contract tasks and
/// historical tasks. Never derived from "contract fields are empty" on a single
/// execution; migration reads persisted evidence (was a plan with itemized specs
/// ever stored for the task) and relabels nothing else.
pub fn backfill_contract_flow(conn: &Connection) -> Result<()> {
    let has_flow: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name='contract_flow'",
        [],
        |row| row.get(0),
    )?;
    if has_flow > 0 {
        return Ok(());
    }
    conn.execute(
        "ALTER TABLE tasks ADD COLUMN contract_flow TEXT NOT NULL DEFAULT 'contract'",
        [],
    )
    .context("add tasks.contract_flow")?;
    conn.execute(
        "UPDATE tasks SET contract_flow = CASE WHEN EXISTS (SELECT 1 FROM task_specs s WHERE s.task_id = tasks.id) THEN 'contract' ELSE 'legacy' END",
        [],
    )
    .context("backfill tasks.contract_flow")?;
    Ok(())
}

/// Candidate-content binding for historical rows. The migration records the
/// observed baseline and labels it as such: it can never prove what a past
/// reviewer actually read.
pub fn backfill_candidate_binding(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS execution_result_content_immutable;
         DROP TRIGGER IF EXISTS result_reviews_no_update;
         DROP TRIGGER IF EXISTS result_reviews_no_delete;",
    )?;
    let rows = conn
        .prepare("SELECT id,content,frozen FROM execution_results WHERE candidate_digest='' AND binding_source NOT IN ('submitted') AND candidate_schema<>'af.candidate.v2' AND NOT EXISTS (SELECT 1 FROM deleted_tasks d WHERE d.task_id=execution_results.task_id)")
        .context("prepare candidate backfill")?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for (id, content, frozen) in rows {
        let content: serde_json::Value =
            serde_json::from_str(&content).unwrap_or(serde_json::Value::Null);
        let frozen: serde_json::Value =
            serde_json::from_str(&frozen).unwrap_or(serde_json::Value::Null);
        let legacy = frozen["contentDigest"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| crate::candidate::legacy_content_digest(&content));
        conn.execute(
            "UPDATE execution_results SET candidate_digest=?,candidate_schema=?,binding_source='migration_backfill' WHERE id=? AND candidate_digest='' AND binding_source NOT IN ('submitted') AND candidate_schema<>'af.candidate.v2'",
            params![legacy, crate::candidate::LEGACY_SCHEMA, id],
        )?;
    }
    // Review rows: fill only empty fields, from the result they reviewed. The
    // binding is marked as migration-inferred, not as a verified review.
    conn.execute(
        "UPDATE result_reviews
            SET result_version = COALESCE(result_version, (SELECT r.version FROM execution_results r WHERE r.id=result_reviews.result_id)),
                contract_id = COALESCE(contract_id, (SELECT r.task_contract_id FROM execution_results r WHERE r.id=result_reviews.result_id)),
                candidate_digest = COALESCE(candidate_digest, (SELECT r.candidate_digest FROM execution_results r WHERE r.id=result_reviews.result_id)),
                candidate_schema = COALESCE(candidate_schema, (SELECT r.candidate_schema FROM execution_results r WHERE r.id=result_reviews.result_id)),
                review_scope = COALESCE(review_scope, CASE WHEN decision='self_verify' THEN 'self_verify' ELSE 'delegated' END),
                binding_source = CASE WHEN binding_source='unknown' THEN 'migration_inferred' ELSE binding_source END
          WHERE (binding_source='unknown' OR result_version IS NULL OR candidate_digest IS NULL) AND NOT EXISTS (SELECT 1 FROM deleted_tasks d WHERE d.task_id=result_reviews.task_id)",
        [],
    )?;
    // Module must come from the result's own historical contract, never from
    // the task's current plan. Ambiguous or missing history stays NULL.
    conn.execute(
        "UPDATE result_reviews
            SET module_id = (
                SELECT CASE WHEN COUNT(DISTINCT s.module_id)=1 THEN MAX(s.module_id) ELSE NULL END
                  FROM execution_results r
                  JOIN task_specs s
                    ON s.task_id=r.task_id AND s.node_id=r.plan_node_id
                   AND ((r.task_contract_id<>'' AND s.contract_id=r.task_contract_id)
                     OR (r.task_contract_id='' AND r.standard_digest<>'' AND s.standard_digest=r.standard_digest))
                 WHERE r.id=result_reviews.result_id
            )
          WHERE binding_source='migration_inferred' AND NOT EXISTS (SELECT 1 FROM deleted_tasks d WHERE d.task_id=result_reviews.task_id)",
        [],
    )?;
    Ok(())
}

/// Result payloads are immutable once submitted; only lifecycle pointers may
/// move. Review records are append-only after the migration has labelled the
/// historical rows.
pub fn ensure_result_guards(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS execution_result_content_immutable;
         CREATE TRIGGER execution_result_content_immutable
         BEFORE UPDATE OF id,task_id,execution_id,plan_node_id,version,requirement_version,delivery_mode,revision_of,revision_reason,previous_review_id,binding_source,created_at,summary,findings,artifact_refs,evidence_refs,unresolved,content,frozen,finding_refs,standard_responses,dependency_refs,task_contract_id,standard_digest,candidate_digest,candidate_schema ON execution_results
         WHEN OLD.review_state IN ('PENDING','ACCEPTED','VERIFIED','SUPERSEDED','STALE','REWORK','REJECTED')
         BEGIN
           SELECT RAISE(ABORT, 'confirmed result content is immutable; submit a new version');
         END;
         DROP TRIGGER IF EXISTS result_reviews_no_update;
         CREATE TRIGGER result_reviews_no_update
         BEFORE UPDATE ON result_reviews
         BEGIN
           SELECT RAISE(ABORT, 'result reviews are append-only');
         END;
         DROP TRIGGER IF EXISTS result_reviews_no_delete;
         CREATE TRIGGER result_reviews_no_delete
         BEFORE DELETE ON result_reviews
         WHEN NOT EXISTS (SELECT 1 FROM deleted_tasks WHERE task_id=OLD.task_id)
         BEGIN
           SELECT RAISE(ABORT, 'result reviews are append-only');
         END;",
    )?;
    Ok(())
}

pub struct Db {
    conn: std::sync::Arc<Mutex<Connection>>,
    read_pool: std::sync::Arc<Vec<Mutex<Connection>>>,
    read_rr: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    hub: broadcast::Sender<AfEvent>,
}

impl Clone for Db {
    fn clone(&self) -> Self {
        Self {
            conn: self.conn.clone(),
            read_pool: self.read_pool.clone(),
            read_rr: self.read_rr.clone(),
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
        for (table, column, decl) in [
            ("plan_versions", "source_message_id", "ALTER TABLE plan_versions ADD COLUMN source_message_id TEXT"),
            ("plan_versions", "graph_snapshot", "ALTER TABLE plan_versions ADD COLUMN graph_snapshot TEXT"),
            (
                "execution_results",
                "review_record_id",
                "ALTER TABLE execution_results ADD COLUMN review_record_id TEXT",
            ),
            (
                "tasks",
                "kind",
                "ALTER TABLE tasks ADD COLUMN kind TEXT NOT NULL DEFAULT 'business'",
            ),
            (
                "tasks",
                "scenario_revision_id",
                "ALTER TABLE tasks ADD COLUMN scenario_revision_id TEXT",
            ),
            (
                "tasks",
                "effective_config",
                "ALTER TABLE tasks ADD COLUMN effective_config TEXT",
            ),
            (
                "scenario_snapshots",
                "schema_version",
                "ALTER TABLE scenario_snapshots ADD COLUMN schema_version INTEGER",
            ),
            (
                "scenario_snapshots",
                "effective_digest",
                "ALTER TABLE scenario_snapshots ADD COLUMN effective_digest TEXT",
            ),
            (
                "scenario_snapshots",
                "revision_id",
                "ALTER TABLE scenario_snapshots ADD COLUMN revision_id TEXT",
            ),
            (
                "executions",
                "effective_config_digest",
                "ALTER TABLE executions ADD COLUMN effective_config_digest TEXT",
            ),
            (
                "executions",
                "task_spec_digest",
                "ALTER TABLE executions ADD COLUMN task_spec_digest TEXT",
            ),
            (
                "executions",
                "task_contract_id",
                "ALTER TABLE executions ADD COLUMN task_contract_id TEXT",
            ),
            (
                "executions",
                "delivery_mode",
                "ALTER TABLE executions ADD COLUMN delivery_mode TEXT",
            ),
            (
                "execution_results",
                "standard_digest",
                "ALTER TABLE execution_results ADD COLUMN standard_digest TEXT",
            ),
            (
                "execution_results",
                "standard_responses",
                "ALTER TABLE execution_results ADD COLUMN standard_responses TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "execution_results",
                "dependency_refs",
                "ALTER TABLE execution_results ADD COLUMN dependency_refs TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "execution_results",
                "delivery_mode",
                "ALTER TABLE execution_results ADD COLUMN delivery_mode TEXT NOT NULL DEFAULT 'DELEGATED'",
            ),
            (
                "execution_results",
                "plan_node_id",
                "ALTER TABLE execution_results ADD COLUMN plan_node_id TEXT",
            ),
            (
                "execution_results",
                "task_contract_id",
                "ALTER TABLE execution_results ADD COLUMN task_contract_id TEXT",
            ),
            (
                "execution_results",
                "finding_refs",
                "ALTER TABLE execution_results ADD COLUMN finding_refs TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "execution_results",
                "content",
                "ALTER TABLE execution_results ADD COLUMN content TEXT NOT NULL DEFAULT '{}'",
            ),
            (
                "execution_results",
                "frozen",
                "ALTER TABLE execution_results ADD COLUMN frozen TEXT NOT NULL DEFAULT '{}'",
            ),
            (
                "execution_results",
                "revision_of",
                "ALTER TABLE execution_results ADD COLUMN revision_of TEXT",
            ),
            (
                "execution_results",
                "superseded_by",
                "ALTER TABLE execution_results ADD COLUMN superseded_by TEXT",
            ),
            (
                "task_specs",
                "contract_id",
                "ALTER TABLE task_specs ADD COLUMN contract_id TEXT",
            ),
            (
                "executions",
                "resolved_model",
                "ALTER TABLE executions ADD COLUMN resolved_model TEXT",
            ),
            (
                "tool_calls",
                "extension_digest",
                "ALTER TABLE tool_calls ADD COLUMN extension_digest TEXT",
            ),
            (
                "tool_calls",
                "operation_id",
                "ALTER TABLE tool_calls ADD COLUMN operation_id TEXT",
            ),
            (
                "tool_calls",
                "connection_id",
                "ALTER TABLE tool_calls ADD COLUMN connection_id TEXT",
            ),
            (
                "tool_calls",
                "action_key",
                "ALTER TABLE tool_calls ADD COLUMN action_key TEXT",
            ),
            (
                "context_entries",
                "requirement_version",
                "ALTER TABLE context_entries ADD COLUMN requirement_version INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "messages",
                "thinking",
                "ALTER TABLE messages ADD COLUMN thinking TEXT",
            ),
            (
                "messages",
                "stream_state",
                "ALTER TABLE messages ADD COLUMN stream_state TEXT NOT NULL DEFAULT 'complete'",
            ),
            (
                "messages",
                "stream_revision",
                "ALTER TABLE messages ADD COLUMN stream_revision INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "findings",
                "citations",
                "ALTER TABLE findings ADD COLUMN citations TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "findings",
                "verdicts",
                "ALTER TABLE findings ADD COLUMN verdicts TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "evidence",
                "authority",
                "ALTER TABLE evidence ADD COLUMN authority TEXT NOT NULL DEFAULT 'C'",
            ),
            (
                "findings",
                "claims",
                "ALTER TABLE findings ADD COLUMN claims TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "findings",
                "evaluation_id",
                "ALTER TABLE findings ADD COLUMN evaluation_id TEXT",
            ),
            (
                "tasks",
                "delivery_flow",
                "ALTER TABLE tasks ADD COLUMN delivery_flow TEXT NOT NULL DEFAULT 'legacy'",
            ),
            (
                "tasks",
                "round_intent",
                "ALTER TABLE tasks ADD COLUMN round_intent TEXT NOT NULL DEFAULT 'unclear'",
            ),
            (
                "tasks",
                "round_intent_message_id",
                "ALTER TABLE tasks ADD COLUMN round_intent_message_id TEXT",
            ),
            (
                "tasks",
                "delivery_flow_source",
                "ALTER TABLE tasks ADD COLUMN delivery_flow_source TEXT NOT NULL DEFAULT 'historical_compat'",
            ),
            (
                "execution_results",
                "candidate_digest",
                "ALTER TABLE execution_results ADD COLUMN candidate_digest TEXT NOT NULL DEFAULT ''",
            ),
            (
                "execution_results",
                "candidate_schema",
                "ALTER TABLE execution_results ADD COLUMN candidate_schema TEXT NOT NULL DEFAULT ''",
            ),
            (
                "execution_results",
                "binding_source",
                "ALTER TABLE execution_results ADD COLUMN binding_source TEXT NOT NULL DEFAULT 'unknown'",
            ),
            (
                "execution_results",
                "revision_reason",
                "ALTER TABLE execution_results ADD COLUMN revision_reason TEXT",
            ),
            (
                "execution_results",
                "previous_review_id",
                "ALTER TABLE execution_results ADD COLUMN previous_review_id TEXT",
            ),
            (
                "result_reviews",
                "result_version",
                "ALTER TABLE result_reviews ADD COLUMN result_version INTEGER",
            ),
            (
                "result_reviews",
                "contract_id",
                "ALTER TABLE result_reviews ADD COLUMN contract_id TEXT",
            ),
            (
                "result_reviews",
                "module_id",
                "ALTER TABLE result_reviews ADD COLUMN module_id TEXT",
            ),
            (
                "result_reviews",
                "candidate_digest",
                "ALTER TABLE result_reviews ADD COLUMN candidate_digest TEXT",
            ),
            (
                "result_reviews",
                "candidate_schema",
                "ALTER TABLE result_reviews ADD COLUMN candidate_schema TEXT",
            ),
            (
                "result_reviews",
                "review_scope",
                "ALTER TABLE result_reviews ADD COLUMN review_scope TEXT",
            ),
            (
                "result_reviews",
                "binding_source",
                "ALTER TABLE result_reviews ADD COLUMN binding_source TEXT NOT NULL DEFAULT 'unknown'",
            ),
            (
                "result_reviews",
                "revision_reason",
                "ALTER TABLE result_reviews ADD COLUMN revision_reason TEXT",
            ),
            (
                "result_reviews",
                "previous_review_id",
                "ALTER TABLE result_reviews ADD COLUMN previous_review_id TEXT",
            ),
        ] {
            let exists: i64 = conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?) WHERE name=?",
                params![table, column],
                |row| row.get(0),
            )?;
            if exists == 0 {
                conn.execute(decl, [])
                    .with_context(|| format!("add {}.{}", table, column))?;
            }
        }
        conn.execute_batch("CREATE TRIGGER IF NOT EXISTS plan_graph_snapshot_immutable
            BEFORE UPDATE OF graph_snapshot ON plan_versions
            WHEN OLD.graph_snapshot IS NOT NULL AND NEW.graph_snapshot IS NOT OLD.graph_snapshot
            BEGIN SELECT RAISE(ABORT, 'historical execution graph is immutable'); END;")?;
        backfill_contract_flow(&conn)?;
        backfill_candidate_binding(&conn)?;
        ensure_result_guards(&conn)?;
        // Phase-three review: content digest and delivery lifecycle are
        // separate. An old UNIQUE(task_id,digest) prevented recreating a
        // previously superseded version. Rebuild that table once.
        let legacy_unique: bool = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='deliverables'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|sql| sql.contains("UNIQUE(task_id, digest)"))
            .unwrap_or(false);
        if legacy_unique {
            conn.execute_batch(
                "ALTER TABLE deliverables RENAME TO deliverables_legacy;
                 CREATE TABLE deliverables (
                   id TEXT PRIMARY KEY,
                   task_id TEXT NOT NULL,
                   form TEXT NOT NULL,
                   status TEXT NOT NULL,
                   title TEXT NOT NULL,
                   content TEXT NOT NULL,
                   result_refs TEXT NOT NULL,
                   snapshot TEXT NOT NULL,
                   digest TEXT NOT NULL,
                   revision_of TEXT,
                   superseded_by TEXT,
                   review_reason TEXT,
                   artifact_version_id TEXT,
                   created_by_execution_id TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   delivered_at TEXT
                 );
                 INSERT INTO deliverables SELECT * FROM deliverables_legacy;
                 DROP TABLE deliverables_legacy;
                 DROP TRIGGER IF EXISTS deliverables_immutable;
                 CREATE TRIGGER deliverables_immutable
                 BEFORE UPDATE OF form,title,content,result_refs,snapshot,digest ON deliverables
                 BEGIN
                   SELECT RAISE(ABORT, 'deliverable content is immutable; create a revision');
                 END;
                 CREATE INDEX IF NOT EXISTS deliverables_task ON deliverables(task_id);
                 CREATE INDEX IF NOT EXISTS deliverables_digest ON deliverables(task_id,digest);",
            )
            .context("rebuild deliverables without content uniqueness")?;
        }
        crate::deletion::ensure_guards(&conn)?;
        // Open a small pool of read-only connections on the same WAL database so
        // concurrent context_read / UI snapshot / polling queries do not stall
        // behind write transactions.
        let mut readers = Vec::new();
        for _ in 0..4 {
            if let Ok(rc) = Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_URI
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) {
                let _ = rc.pragma_update(None, "busy_timeout", 10_000);
                let _ = rc.pragma_update(None, "query_only", "ON");
                readers.push(Mutex::new(rc));
            }
        }
        let (hub, _) = broadcast::channel(4096);
        Ok(Self {
            conn: std::sync::Arc::new(Mutex::new(conn)),
            read_pool: std::sync::Arc::new(readers),
            read_rr: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            hub,
        })
    }

    pub fn hub(&self) -> broadcast::Sender<AfEvent> {
        self.hub.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_reader(&self) -> MutexGuard<'_, Connection> {
        if self.read_pool.is_empty() {
            return self.lock();
        }
        let n = self.read_pool.len();
        let start = self
            .read_rr
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            % n;
        for i in 0..n {
            if let Ok(guard) = self.read_pool[(start + i) % n].try_lock() {
                return guard;
            }
        }
        self.read_pool[start]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.lock_reader();
        Ok(f(&conn)?)
    }

    /// Async wrapper for request handlers: rusqlite is blocking, so every call
    /// from an async context must move to the blocking pool instead of holding
    /// a Tokio worker hostage behind the database lock.
    pub async fn read_async<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.clone();
        match tokio::task::spawn_blocking(move || db.read(f)).await {
            Ok(result) => result,
            Err(error) => Err(anyhow::anyhow!("database read task failed: {error}")),
        }
    }

    /// Async wrapper for write transactions used from request handlers. The
    /// closure must own everything it reads; keep transactions short.
    pub async fn write_async<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut TxCtx<'_>) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.clone();
        match tokio::task::spawn_blocking(move || db.write(f)).await {
            Ok(result) => result,
            Err(error) => Err(anyhow::anyhow!("database write task failed: {error}")),
        }
    }

    pub fn read_conn(&self) -> MutexGuard<'_, Connection> {
        self.lock_reader()
    }

    /// The writable connection, for maintenance and fixture code that must
    /// mutate rows. Regular queries must keep using `read_conn`: those pooled
    /// connections are opened read-only on purpose, so a stray write fails
    /// loudly instead of taking the single write lock away from live work.
    pub fn write_conn(&self) -> MutexGuard<'_, Connection> {
        self.lock()
    }

    /// Best-effort variant for background repairs and lifecycle bookkeeping.
    /// The caller cannot act on the error, but it must not disappear: every
    /// failure is logged so "silent" write loss is observable in operations.
    pub fn write_logged<T>(
        &self,
        f: impl FnOnce(&mut TxCtx<'_>) -> Result<T>,
    ) -> Result<T> {
        let result = self.write(f);
        if let Err(error) = &result {
            tracing::warn!(error = %error, "background database write failed");
        }
        result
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

    /// Transactional write whose closure may return a structured API error
    /// (conflict codes etc.). Used by the scenario configuration service.
    /// Async variant of `write_api` for request handlers.
    pub async fn write_api_async<T, F>(&self, f: F) -> crate::error::ApiResult<T>
    where
        F: FnOnce(&mut TxCtx<'_>) -> crate::error::ApiResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.clone();
        match tokio::task::spawn_blocking(move || db.write_api(f)).await {
            Ok(result) => result,
            Err(error) => Err(crate::error::ApiError::internal(format!(
                "database write task failed: {error}"
            ))),
        }
    }

    pub fn write_api<T>(
        &self,
        f: impl FnOnce(&mut TxCtx<'_>) -> crate::error::ApiResult<T>,
    ) -> crate::error::ApiResult<T> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(crate::error::ApiError::from)?;
        let mut ctx = TxCtx {
            tx,
            events: Vec::new(),
        };
        let out = f(&mut ctx)?;
        let TxCtx { tx, events } = ctx;
        tx.commit().map_err(crate::error::ApiError::from)?;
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

#[cfg(test)]
mod finding_gate_tests {
    use super::*;

    /// The rule gate writes citations/verdicts on every finding; keep the schema
    /// and the statement in sync with `real::tool_finding_commit`.
    #[test]
    fn findings_accept_citations_and_verdicts() {
        let dir =
            std::env::temp_dir().join(format!("af-db-findings-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("af.sqlite")).unwrap();
        db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO findings (id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,citations,verdicts,created_at)
                 VALUES (?,?,?,NULL,?,?,?,?,?,?,?,?)",
                params![
                    "find_1",
                    "task_1",
                    "exec_1",
                    "ledger",
                    "资产负债率",
                    "资产负债率 65.24%",
                    "SUGGESTED",
                    "[]",
                    "[\"K-RULE-MET-DEBT\"]",
                    "[{\"ruleId\":\"K-RULE-MET-DEBT\",\"verdict\":\"fail\"}]",
                    now_iso()
                ],
            )?;
            Ok(())
        })
        .unwrap();
        let row = db
            .read(|c| {
                get_json(
                    c,
                    "SELECT citations, verdicts FROM findings WHERE id=?",
                    params!["find_1"],
                )
            })
            .unwrap()
            .expect("finding row");
        assert!(row["citations"]
            .as_str()
            .unwrap()
            .contains("K-RULE-MET-DEBT"));
        assert!(row["verdicts"].as_str().unwrap().contains("fail"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
