/**
 * SQL migrations. Kept as TS strings so the compiled server never depends on
 * copying .sql assets at build time. Each entry runs exactly once and is
 * recorded in schema_migrations.
 */
export interface Migration {
  version: number;
  name: string;
  sql: string;
}

export const MIGRATIONS: Migration[] = [
  {
    version: 1,
    name: 'init',
    sql: `
CREATE TABLE tasks (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  goal TEXT NOT NULL,
  owner_id TEXT NOT NULL,
  status TEXT NOT NULL,
  scenario_id TEXT NOT NULL,
  scenario_snapshot_id TEXT NOT NULL,
  policy_snapshot_id TEXT NOT NULL,
  requirement_version INTEGER NOT NULL DEFAULT 1,
  context_version INTEGER NOT NULL DEFAULT 0,
  plan_version INTEGER NOT NULL DEFAULT 0,
  event_seq INTEGER NOT NULL DEFAULT 0,
  stop_epoch INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE task_access (
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  subject_id TEXT NOT NULL,
  permission TEXT NOT NULL,
  PRIMARY KEY (task_id, subject_id, permission)
);
CREATE INDEX task_access_subject ON task_access(subject_id);

CREATE TABLE agent_sessions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id),
  role TEXT NOT NULL,
  pi_session_id TEXT,
  session_rel_dir TEXT NOT NULL,
  execution_id TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE executions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id),
  session_id TEXT NOT NULL REFERENCES agent_sessions(id),
  plan_node_id TEXT,
  role TEXT NOT NULL,
  status TEXT NOT NULL,
  run_state TEXT NOT NULL,
  cleanup_state TEXT NOT NULL,
  container_id TEXT,
  generation INTEGER NOT NULL DEFAULT 1,
  context_snapshot_id TEXT,
  deadline TEXT,
  predecessor_execution_id TEXT,
  parent_execution_id TEXT,
  progress TEXT,
  allowed_tools TEXT,
  material_refs TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX executions_task ON executions(task_id, created_at);

CREATE TABLE plan_versions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  digest TEXT,
  created_by TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(task_id, version)
);

CREATE TABLE plan_nodes (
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

CREATE TABLE scenario_snapshots (
  id TEXT PRIMARY KEY,
  scenario_id TEXT NOT NULL,
  version TEXT NOT NULL,
  digest TEXT NOT NULL,
  manifest TEXT NOT NULL,
  root_rel_dir TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(scenario_id, digest)
);

CREATE TABLE policy_snapshots (
  id TEXT PRIMARY KEY,
  digest TEXT NOT NULL,
  config TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(digest)
);

CREATE TABLE context_entries (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  key TEXT NOT NULL,
  version INTEGER NOT NULL,
  value TEXT NOT NULL,
  source_refs TEXT NOT NULL,
  status TEXT NOT NULL,
  committed_by TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(task_id, key, version)
);
CREATE INDEX context_entries_latest ON context_entries(task_id, key, version DESC);

CREATE TABLE context_snapshots (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  context_version INTEGER NOT NULL,
  requirement_version INTEGER NOT NULL,
  brief TEXT NOT NULL,
  digest TEXT NOT NULL,
  created_at TEXT NOT NULL
);

CREATE TABLE messages (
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

CREATE TABLE deliveries (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  dedupe_key TEXT NOT NULL,
  state TEXT NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  last_error TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(dedupe_key)
);
CREATE INDEX deliveries_pending ON deliveries(state, created_at);

CREATE TABLE human_requests (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  generation INTEGER NOT NULL,
  tool_call_id TEXT,
  pi_dialog_id TEXT,
  kind TEXT NOT NULL,
  status TEXT NOT NULL,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  body_ref TEXT,
  options TEXT NOT NULL,
  action_id TEXT,
  action_hash TEXT,
  approver_id TEXT,
  expires_at TEXT NOT NULL,
  answer TEXT,
  answered_by TEXT,
  answered_at TEXT,
  delivery_state TEXT NOT NULL DEFAULT 'PENDING',
  created_at TEXT NOT NULL
);
CREATE INDEX human_requests_task ON human_requests(task_id, created_at);

CREATE TABLE tool_calls (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  pi_tool_call_id TEXT NOT NULL,
  tool_name TEXT NOT NULL,
  args_hash TEXT NOT NULL,
  args TEXT NOT NULL,
  policy_version TEXT NOT NULL,
  approval_id TEXT,
  state TEXT NOT NULL,
  result TEXT,
  error TEXT,
  created_at TEXT NOT NULL,
  completed_at TEXT,
  UNIQUE(execution_id, pi_tool_call_id)
);
CREATE INDEX tool_calls_task ON tool_calls(task_id, created_at);

CREATE TABLE controlled_actions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  request_id TEXT,
  action_type TEXT NOT NULL,
  action_hash TEXT NOT NULL,
  idempotency_key TEXT NOT NULL,
  state TEXT NOT NULL,
  result TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(idempotency_key)
);

CREATE TABLE artifacts (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  current_version INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

CREATE TABLE artifact_versions (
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
  meta TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(artifact_id, version)
);
CREATE INDEX artifact_versions_task ON artifact_versions(task_id);

CREATE TABLE evidence (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  material_version_id TEXT NOT NULL,
  locator TEXT NOT NULL,
  quote TEXT NOT NULL,
  digest TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX evidence_task ON evidence(task_id);

CREATE TABLE findings (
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
CREATE INDEX findings_task ON findings(task_id);

CREATE TABLE execution_results (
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
CREATE INDEX audit_events_task ON audit_events(task_id, seq);

CREATE TRIGGER audit_events_no_update
BEFORE UPDATE ON audit_events
BEGIN
  SELECT RAISE(ABORT, 'audit_events are append-only');
END;

CREATE TRIGGER audit_events_no_delete
BEFORE DELETE ON audit_events
BEGIN
  SELECT RAISE(ABORT, 'audit_events are append-only');
END;

CREATE TABLE usage_ledger (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  execution_id TEXT NOT NULL,
  model_call_id TEXT NOT NULL,
  state TEXT NOT NULL,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  cost REAL NOT NULL DEFAULT 0,
  reserved INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  UNIQUE(execution_id, model_call_id)
);

CREATE TABLE archives (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  report_version_id TEXT NOT NULL,
  approval_id TEXT NOT NULL,
  manifest_digest TEXT NOT NULL,
  action_key TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(action_key)
);

CREATE TABLE idempotency_keys (
  scope TEXT NOT NULL,
  key TEXT NOT NULL,
  request_hash TEXT NOT NULL,
  response TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY(scope, key)
);
`,
  },
  {
    version: 2,
    name: 'human-request-meta',
    sql: `ALTER TABLE human_requests ADD COLUMN meta TEXT NOT NULL DEFAULT '{}';`,
  },
  {
    version: 3,
    name: 'hidden-tasks',
    sql: `CREATE TABLE IF NOT EXISTS hidden_tasks (
      task_id TEXT NOT NULL,
      subject_id TEXT NOT NULL,
      hidden_at TEXT NOT NULL,
      PRIMARY KEY (task_id, subject_id)
    );`,
  },
  {
    version: 4,
    name: 'project-settings',
    sql: `ALTER TABLE tasks ADD COLUMN model_profile TEXT;
      CREATE TABLE IF NOT EXISTS app_settings (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL,
        updated_at TEXT NOT NULL
      );`,
  },
  {
    version: 5,
    name: 'durable-execution-queue-and-delivery-backoff',
    sql: `CREATE TABLE execution_queue (
      execution_id TEXT PRIMARY KEY REFERENCES executions(id),
      initial_prompt TEXT NOT NULL,
      created_at TEXT NOT NULL
    );
    ALTER TABLE deliveries ADD COLUMN next_attempt_at TEXT;
    UPDATE executions SET deadline=NULL;
    UPDATE human_requests SET expires_at='9999-12-31T23:59:59.999Z' WHERE kind='question' AND status='PENDING';`,
  },
];
