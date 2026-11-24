use crate::auth::{self, ExecIdentity};
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::error::{ApiError, ApiResult};
use crate::materials;
use crate::models::Actor;
use crate::runtime::AppState;
use crate::web;
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
mod calculation_inputs;
mod report_validation;
mod convergence;
mod scoped_work;

/// A turn has one AF identity from its first token through durable replay.
#[derive(Clone)]
pub struct LiveMessage {
    id: String,
    created_at: String,
    revision: u64,
    blocks: std::collections::BTreeMap<(usize, String), String>,
}

impl LiveMessage {
    fn new() -> Self {
        Self {
            id: new_id("msg"),
            created_at: now(),
            revision: 0,
            blocks: Default::default(),
        }
    }
    fn update(&mut self, index: usize, channel: &str, text: &str, replace: bool) {
        self.revision += 1;
        let block = self.blocks.entry((index, channel.to_string())).or_default();
        if replace {
            *block = text.to_string();
        } else {
            block.push_str(text);
        }
    }
    fn text(&self, channel: &str) -> String {
        self.blocks
            .iter()
            .filter(|((_, c), _)| c == channel)
            .map(|(_, text)| text.as_str())
            .collect()
    }
}

fn persist_live_message(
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
    pub(crate) lifecycle: Mutex<()>,
    processes: Mutex<HashMap<String, Arc<PiProcess>>>,
    delegate_lock: Mutex<()>,
    decision_resume_lock: Mutex<()>,
}

impl RealRuntime {
    pub fn new() -> Self {
        Self {
            lifecycle: Mutex::new(()),
            processes: Mutex::new(HashMap::new()),
            delegate_lock: Mutex::new(()),
            decision_resume_lock: Mutex::new(()),
        }
    }
    fn get(&self, execution_id: &str) -> Option<Arc<PiProcess>> {
        self.processes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(execution_id)
            .cloned()
    }
    fn put(&self, execution_id: &str, process: Arc<PiProcess>) {
        self.processes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(execution_id.to_string(), process);
    }
    pub fn is_running(&self, execution_id: &str) -> bool {
        self.get(execution_id).is_some()
    }
    fn remove(&self, execution_id: &str) -> Option<Arc<PiProcess>> {
        self.processes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(execution_id)
    }
    fn remove_if_current(&self, execution_id: &str, process: &Arc<PiProcess>) -> bool {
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

fn execution_row(db: &Db, execution_id: &str) -> Result<Value> {
    get_json(
        &db.read_conn(),
        "SELECT * FROM executions WHERE id=?",
        params![execution_id],
    )?
    .ok_or_else(|| anyhow!("execution not found"))
}

fn task_row(db: &Db, task_id: &str) -> Result<Value> {
    db.get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))
}

/// Persisted compatibility boundary for the itemized-contract flow. Historical
/// tasks keep their legacy path; new tasks must not fall back to it.
fn task_contract_flow(conn: &rusqlite::Connection, task_id: &str) -> Result<String> {
    Ok(conn
        .query_row(
            "SELECT COALESCE(contract_flow,'contract') FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "legacy".into()))
}

/// The current frozen contract of a plan node, if the task has a plan.
pub(crate) fn current_spec_for_node(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<crate::task_contract::TaskSpec>> {
    if node_id.is_empty() {
        return Ok(None);
    }
    let row: Option<Value> = get_json(
        conn,
        "SELECT * FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
        params![task_id, node_id, task_id],
    )?;
    row.map(|row| crate::task_contract::spec_from_row_public(&row))
        .transpose()
}

/// Whether the effective scenario references any package that declares a build
/// contract. This distinguishes "no build by design" from "build is missing".
pub(crate) fn effective_declares_build(
    state: &AppState,
    effective: &crate::scenario::schema::EffectiveScenario,
) -> Result<bool> {
    let root = state
        .config
        .scenario_dir
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| state.config.scenario_dir.clone());
    for reference in &effective.domain_packages {
        let packages = crate::domain::load_package_dir(&root, &reference.id).map_err(|error| {
            anyhow!(
                "BUILD_CONFIG_REQUIRED：无法读取构建包 {}，不能据此判定为明确无构建：{error}",
                reference.id
            )
        })?;
        if packages.iter().any(|package| package.build.is_some()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Persisted delivery path plus its provenance. `historical_compat` is derived
/// from the task's frozen effective config, never from the current active
/// revision; missing build data for a build-declared scenario is an error.
pub(crate) fn delivery_flow_for_effective(
    state: &AppState,
    effective: &crate::scenario::schema::EffectiveScenario,
) -> Result<(String, String)> {
    if effective.build_report.is_some() {
        return Ok(("module".into(), "frozen_build".into()));
    }
    if effective_declares_build(state, effective)? {
        bail!("BUILD_CONFIG_REQUIRED：场景声明了构建契约，但当前冻结配置没有有效构建结果；拒绝降级为旧交付路径");
    }
    Ok(("legacy".into(), "explicit_no_build".into()))
}

pub(crate) fn task_delivery_flow(state: &AppState, task_id: &str) -> Result<(String, String)> {
    let row = state.db.read(|c| {
        get_json(
            c,
            "SELECT delivery_flow,delivery_flow_source,effective_config FROM tasks WHERE id=?",
            params![task_id],
        )
    })?
    .ok_or_else(|| anyhow!("task not found"))?;
    let stored_flow = row["delivery_flow"].as_str().unwrap_or("legacy");
    let source = row["delivery_flow_source"].as_str().unwrap_or("historical_compat");
    if source != "historical_compat" {
        if stored_flow == "module" && row["effective_config"].as_str().is_some_and(|raw| {
            serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(raw)
                .ok()
                .and_then(|effective| effective.build_report)
                .is_none()
        }) {
            bail!("BUILD_CONFIG_REQUIRED：任务标记为模块交付，但冻结配置缺少构建结果");
        }
        return Ok((stored_flow.to_string(), source.to_string()));
    }
    let effective: crate::scenario::schema::EffectiveScenario =
        serde_json::from_str(row["effective_config"].as_str().unwrap_or("{}"))?;
    delivery_flow_for_effective(state, &effective)
}

/// Whether the persisted task/effective config is on the module delivery path.
/// An explicit legacy path stays legacy even if its frozen config still carries
/// build data; historical rows derive the path from their frozen config.
pub(crate) fn task_module_flow(conn: &rusqlite::Connection, task_id: &str) -> Result<bool> {
    let (flow, source, raw_effective): (String, String, String) = conn
        .query_row(
            "SELECT delivery_flow,delivery_flow_source,effective_config FROM tasks WHERE id=?",
            params![task_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap_or_else(|_| ("legacy".into(), "historical_compat".into(), "{}".into()));
    Ok(flow == "module"
        || (source == "historical_compat"
            && serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(
                &raw_effective,
            )
            .ok()
            .and_then(|effective| effective.build_report)
            .is_some()))
}

/// Verify that the actual Markdown blob still matches the digest frozen when the
/// deliverable was assembled. A changed artifact pointer must not confirm,
/// download or archive as the same report.
pub(crate) fn verify_report_content(
    state: &AppState,
    conn: &rusqlite::Connection,
    task_id: &str,
    deliverable_id: &str,
    artifact_id: &str,
) -> Result<String> {
    let row = get_json(
        conn,
        "SELECT d.content AS deliverable_content, av.blob_digest, av.meta
           FROM deliverables d
           JOIN artifact_versions av ON av.id=? AND av.task_id=d.task_id
          WHERE d.id=? AND d.task_id=?",
        params![artifact_id, deliverable_id, task_id],
    )?
    .ok_or_else(|| anyhow!("交付或报告版本不存在，不能核对报告正文"))?;
    let meta: Value = row["meta"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let content: Value = row["deliverable_content"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let deliverable_digest = content["markdownDigest"]
        .as_str()
        .filter(|digest| !digest.is_empty());
    let artifact_digest = meta["markdownDigest"]
        .as_str()
        .filter(|digest| !digest.is_empty());
    // The immutable deliverable record is authoritative. A mutable artifact
    // copy may confirm the same value, but must never override it. Artifact-only
    // digests remain readable as an explicit historical-compatibility path.
    let expected = match (deliverable_digest, artifact_digest) {
        (Some(deliverable), Some(artifact)) if deliverable != artifact => {
            bail!(
                "REPORT_DIGEST_MISMATCH：不可变交付摘要 {} 与报告副本摘要 {} 不一致；报告副本不能覆盖冻结交付值，拒绝确认/下载/归档",
                deliverable,
                artifact
            );
        }
        (Some(deliverable), _) => deliverable,
        (None, Some(artifact)) => artifact,
        (None, None) => {
            bail!(
                "REPORT_DIGEST_MISSING：报告缺少组装时冻结的 Markdown 摘要，不能确认/下载/归档"
            );
        }
    };
    let blob_digest = row["blob_digest"]
        .as_str()
        .filter(|digest| !digest.is_empty())
        .ok_or_else(|| anyhow!("报告正文缺失，不能确认/下载/归档"))?;
    let bytes = state
        .blobs
        .read(blob_digest)
        .map_err(|_| anyhow!("报告正文文件缺失（{blob_digest}），不能确认/下载/归档"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow!("报告正文不是有效 UTF-8，不能确认/下载/归档"))?;
    let actual = crate::scenario::digest_text(&text);
    if actual != expected {
        bail!(
            "REPORT_CONTENT_MISMATCH：实际报告正文与冻结 Markdown 摘要不一致（期望 {}，实际 {}）；报告可能已被替换，拒绝确认/下载/归档",
            expected,
            actual
        );
    }
    Ok(expected.to_string())
}

/// Confirmation/download binding for a module delivery artifact. Legacy report
/// artifacts are handled by the legacy path and are not accepted here.
pub(crate) fn verify_delivery_artifact(
    state: &AppState,
    task_id: &str,
    version_id: &str,
) -> Result<()> {
    let (flow, _) = task_delivery_flow(state, task_id)?;
    let row = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM artifact_versions WHERE id=? AND task_id=?",
            params![version_id, task_id],
        )
    })?;
    let Some(report) = row else {
        bail!("报告版本不存在");
    };
    let meta: Value = report["meta"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let deliverable_id = meta["deliverableId"].as_str();
    if flow == "module" && deliverable_id.is_none() {
        bail!("LEGACY_PATH_BLOCKED：模块交付任务不能确认/下载旧报告版本");
    }
    let Some(deliverable_id) = deliverable_id else {
        return Ok(());
    };
    let deliverable = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM deliverables WHERE id=? AND task_id=?",
                params![deliverable_id, task_id],
            )
        })?
        .ok_or_else(|| anyhow!("交付记录不存在，请重新组装"))?;
    if !matches!(
        deliverable["status"].as_str(),
        Some("READY") | Some("DELIVERED")
    ) {
        bail!(
            "该交付当前状态为 {}，不能确认或下载；请按最新模块版本重新组装",
            deliverable["status"].as_str().unwrap_or("缺失")
        );
    }
    if deliverable["artifact_version_id"].as_str() != Some(version_id) {
        bail!("报告版本不是该交付的当前版本，请刷新后重新确认");
    }
    if deliverable["form"]
        .as_str()
        .is_some_and(crate::delivery::is_document)
    {
        let conn = state.db.read_conn();
        verify_report_content(state, &conn, task_id, deliverable_id, version_id)?;
    }
    let snapshot: Value = deliverable["snapshot"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let adopted: Vec<Value> = snapshot["adopted"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if adopted.is_empty() {
        bail!("交付缺少采用模块版本，不能确认");
    }
    let conn = state.db.read_conn();
    let mut contents = Vec::new();
    // Share already-verified dependency subtrees only while holding this
    // connection. Nothing is reused by the later confirmation transaction.
    let mut valid = Default::default();
    let mut valid_basis = Default::default();
    for item in &adopted {
        let result_id = item["resultId"].as_str().unwrap_or("");
        let (_, _, content) = adopted_result_cached(&conn, task_id, result_id, &mut valid, &mut valid_basis)?;
        contents.push(content);
    }
    // Download is a normal confirmation path, not a weaker one: require the
    // stage to still be current, including its fingerprint and pending business
    // nodes, not merely "exists and is not invalidated".
    require_current_assembly(&conn, task_id)?;
    drop(conn);
    let effective = state
        .scenarios
        .for_task(task_id)
        .map_err(|error| anyhow!(error.message))?
        .ok_or_else(|| anyhow!("task scenario missing"))?;
    if deliverable["form"].as_str().is_some_and(crate::delivery::is_document) {
        verify_document_template(state, task_id, &effective, &adopted, &contents)?;
    }
    Ok(())
}

pub(crate) fn require_legacy_delivery_path(
    state: &AppState,
    task_id: &str,
    action: &str,
) -> Result<()> {
    let (flow, _) = task_delivery_flow(state, task_id)?;
    if flow != "legacy" {
        bail!(
            "LEGACY_PATH_BLOCKED：该任务使用模块化构建交付，{action}旧报告入口已停用；请使用 af_deliver 组装已验收模块"
        );
    }
    Ok(())
}

pub(crate) fn require_module_delivery_path(
    state: &AppState,
    task_id: &str,
    action: &str,
) -> Result<()> {
    let (flow, _) = task_delivery_flow(state, task_id)?;
    if flow != "module" {
        bail!("{action}需要模块化构建契约；该任务没有可用的模块交付路径");
    }
    Ok(())
}

/// Refuse the legacy path for a contract-flow task: a missing contract on its
/// execution is a defect, not a reason to downgrade.
fn require_contract_binding_for_flow(
    conn: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    action: &str,
) -> Result<()> {
    if task_contract_flow(conn, task_id)? != "contract" {
        return Ok(());
    }
    bail!(
        "执行或结果 {} 缺少契约绑定（task_contract_id/task_spec_digest 为空），不能按旧兼容路径{}；请由主 Agent 重新派发该节点",
        execution_id,
        action
    )
}

fn session_id_for(db: &Db, execution_id: &str) -> Result<String> {
    Ok(execution_row(db, execution_id)?["session_id"]
        .as_str()
        .unwrap_or("")
        .to_string())
}

fn latest_main(state: &AppState, task_id: &str) -> Result<String> {
    Ok(state.db.read(|c| {
        c.query_row(
            "SELECT id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![task_id],
            |row| row.get(0),
        )
    })?)
}

fn now() -> String {
    now_iso()
}

fn insert_message(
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
fn insert_message_with_thinking(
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

fn build_system_prompt(state: &AppState, task_id: &str, execution_id: &str) -> Result<String> {
    let task = task_row(&state.db, task_id)?;
    let exec = execution_row(&state.db, execution_id)?;
    let role = exec["role"].as_str().unwrap_or("main");
    let is_builder = task["kind"].as_str() == Some(crate::scenario::service::BUILDER_TASK_KIND);
    let mut allowed_tools = exec["allowed_tools"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default();
    if role == "main" && !is_builder {
        allowed_tools.retain(|tool| main_coordination_tool(tool));
    }
    let tool_lines = allowed_tools
        .iter()
        .map(|t| format!("- {}", t.replace('.', "_")))
        .collect::<Vec<_>>()
        .join("\n");

    let mut prompt = if is_builder {
        // The internal builder role definition comes from the AF-owned
        // bootstrap snapshot, not from customer configuration.
        let snapshot = crate::db::get_json(
            &state.db.read_conn(),
            "SELECT * FROM scenario_snapshots WHERE id=?",
            params![task["scenario_snapshot_id"].as_str().unwrap_or("")],
        )?
        .ok_or_else(|| anyhow!("builder snapshot missing"))?;
        let manifest: Value =
            serde_json::from_str(snapshot["manifest"].as_str().unwrap_or("{}")).unwrap_or_default();
        let snapshot_rel = snapshot["root_rel_dir"].as_str().unwrap_or("");
        let snapshot_dir = state.task_fs.snapshot_dir(task_id, snapshot_rel);
        let prompt_rel = manifest["roles"]["main"]["prompt"]
            .as_str()
            .unwrap_or("prompts/builder.md");
        let role_prompt =
            std::fs::read_to_string(snapshot_dir.join(prompt_rel)).unwrap_or_default();
        let workspace = state
            .scenarios
            .workspace()
            .map_err(|e| anyhow!(e.message))?
            .map(|w| w.scenario_id)
            .unwrap_or_default();
        let current = state
            .scenarios
            .export_current()
            .unwrap_or_else(|_| json!({}));
        let drafts = state
            .db
            .read(|c| {
                crate::db::get_all_json(
                    c,
                    "SELECT id,seq,status,validation FROM scenario_drafts WHERE scenario_id=? AND status NOT IN ('APPLIED','DISCARDED') ORDER BY updated_at DESC LIMIT 1",
                    params![workspace],
                )
            })
            .unwrap_or_default();
        let draft_value = drafts.first().cloned().unwrap_or(Value::Null);
        let sources = state.scenarios.source_list().unwrap_or_default();
        format!(
            "{}\n\n## AF 执行规则（Rust 服务端强制）\n\
- 你是 AF 的内置能力，对用户统一显示为 AF；不要介绍独立 Agent 名称，不要提供场景/版本选择。\n\
- 只能使用本执行被授予的 af_* 工具；不能用 bash/read/write/edit 写文件，也不能调用业务报告工具。\n\
- 配置修改只能通过 af_scenario_propose 提交结构化 patch，并带 baseRevision/draftSeq；应用只能通过 af_scenario_apply，且必须消费用户对当前预览的明确授权。\n\
- 不能自行扩大平台工具权限、批准自己的应用或读取密钥。上传资料先形成建议，未安装/未连接的扩展不能描述为可用。\n\
- 用中文简洁回复，并明确当前是草稿还是已生效配置、还缺什么、下一步可以做什么。\n\n## 本执行可用工具\n{}\n\n## 当前客户空间\nscenarioId={}\n最近草稿={}\n当前生效配置摘要={}\n可选资料={}",
            role_prompt.trim(),
            tool_lines,
            workspace,
            draft_value,
            current.get("scenario").cloned().unwrap_or(Value::Null),
            serde_json::to_string(&sources).unwrap_or_else(|_| "[]".into()),
        )
    } else {
        let effective = state
            .scenarios
            .for_task(task_id)
            .map_err(|e| anyhow!(e.message))?
            .ok_or_else(|| anyhow!("task scenario definition missing"))?;
        let role_def = effective.roles.get(role).cloned().unwrap_or_else(|| {
            crate::scenario::schema::EffectiveRole {
                id: role.to_string(),
                name: role.to_string(),
                enabled: true,
                ..Default::default()
            }
        });
        let budget = std::env::var("AF_KNOWLEDGE_BUDGET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(24_000usize);
        let mut visible: Vec<&crate::scenario::schema::KnowledgeDef> = effective
            .knowledge
            .iter()
            .filter(|entry| knowledge_visible(entry, role))
            .filter(|entry| entry.kind != "meta")
            .collect();
        visible.sort_by_key(|entry| (knowledge_priority(&entry.kind), entry.id.clone()));
        let mut knowledge = String::new();
        let mut skipped: Vec<&str> = Vec::new();
        let mut used = 0usize;
        for entry in visible {
            let block = format!(
                "\n\n### {}（{}｜{}｜{}）\n{}",
                entry.title,
                entry.id,
                if entry.kind.is_empty() {
                    "未分类"
                } else {
                    entry.kind.as_str()
                },
                if entry.authority.is_empty() {
                    "authority 未定"
                } else {
                    entry.authority.as_str()
                },
                entry.text
            );
            let len = block.chars().count();
            if used > 0 && used + len > budget {
                skipped.push(entry.id.as_str());
                continue;
            }
            used += len;
            knowledge.push_str(&block);
        }
        let mut rules_block = String::new();
        if !effective.rules.is_empty() {
            let mut lines = String::new();
            let mut count = 0usize;
            for rule in &effective.rules {
                if count >= 60 {
                    break;
                }
                let summary = if rule.check == "threshold" {
                    format!(
                        "{} {} {}",
                        rule.metric,
                        rule.op,
                        crate::domain::checker::fmt_num(rule.value)
                    )
                } else if rule.check == "formula" {
                    rule.expr.clone()
                } else {
                    rule.assert.clone()
                };
                lines.push_str(&format!(
                    "\n- `{}` [{}|{} → {}] {} — {}",
                    rule.id,
                    if rule.authority.is_empty() {
                        "?"
                    } else {
                        rule.authority.as_str()
                    },
                    if rule.status.is_empty() {
                        "pending"
                    } else {
                        rule.status.as_str()
                    },
                    rule.effective_severity(),
                    summary,
                    rule.business_meaning
                ));
                count += 1;
            }
            rules_block = format!(
                "\n\n## 可引用规则（提交 finding 时必须用 citations 引用规则 ID）\n{}\n\n\
提交 finding 时同时传 facts（指标 → 数值）与 citations（规则 ID）：服务端会复算并校验。\n\
校验不通过 → finding 落 SUGGESTED，不进报告；缺数据 → 落 UNVERIFIED 并列入缺口，不要猜数。",
                lines
            );
        }
        let mut skills = String::new();
        for skill in &role_def.skills {
            if skill.content.trim().is_empty() {
                continue;
            }
            skills.push_str(&format!(
                "\n\n## Skill：{}（{}）\n{}",
                skill.name, skill.extension_id, skill.content
            ));
        }
        let template = if role == "main" {
            if effective.delivery.template.trim().is_empty() {
                crate::scenario::service::render_template_from_sections(&effective.delivery)
            } else {
                effective.delivery.template.clone()
            }
        } else {
            String::new()
        };
        if role == "main" {
            for tool in ["af.progress_snapshot", "af.apply_requirement"] {
                if !allowed_tools.iter().any(|t| t == tool) {
                    allowed_tools.push(tool.to_string());
                }
            }
        }
        let tool_lines = allowed_tools
            .iter()
            .map(|t| format!("- {}", t.replace('.', "_")))
            .collect::<Vec<_>>()
            .join("\n");
        let mut prompt = format!(
            "{}\n\n## AF 执行规则（Rust 服务端强制）\n\
- 你只能使用本执行被授予的 af_* 工具；不要尝试 bash/read/write/edit，也不要创建子进程。\n\
- 所有数字、结论和报告正文必须来自材料或公开来源，并引用 evidenceId；没有证据的信息标记为“缺失/待确认”，禁止编造。\n\
- 数值检查通过不等于业务语义已核验。提交或验收前回查原文，分别核对主体、时间、位置、单位及范围；趋势须在同一测量序列内按时间比较，不能把不同位置或对象拼成趋势，不能把单点最大值外推为末笔最高。\n\
- 需要用户决定时使用 af_ask_user；确认业务口径时传 factKey。\n\
- 主 Agent：需要计划的任务先用 af_plan 提交 DAG，每个节点写明负责人、分工记录（ownerBasis、candidateRoles）、分工理由 decisionReason、范围、依据、输入、依赖与可验收标准；简单业务问题也可用单节点委派；模块节点用 moduleId 自动绑定冻结标准。委派节点缺少标准会被拒绝；业务节点不能由主 Agent 自做或接管；无匹配工作交给兜底专业 Agent。子结果必须按同一标准版本用 af_review_result 的 standardReviews 逐项验收；退回用 reworkItems 指明标准、位置、问题与预期修改。\n\
- 主 Agent 是所有用户消息的默认承接者。用户运行中插入的消息会以 steer 送达；你结合完整上下文判断是回答、定向补充还是需求变更，不要依赖关键词。\n\
- 进度类问题用 af_progress_snapshot 读取全局进度后汇总回答，不要向子 Agent 群发。\n\
- 专业任务已派发且暂无待审结果、协调问题或就绪节点时，说明当前进度后结束本轮，保持任务活动并等待自动通知。专业提交或协调请求会自动唤醒你；结束本轮不是完成任务，不要连续调用 af_progress_snapshot 或 af_context_read 等待结果。\n\
- 真实需求/标准变化调用 af_apply_requirement(changeKind=requirement)；原标准下局部业务修订用 changeKind=revision 并传 affectedNodes，沿用原标准直接委派，不重新规划。仅依赖复核用 af_review_result；排版、图表样式由渲染器自动修正或转数据表，不为展示问题重算、改指标名或打回下游。\n\
- 子 Agent：完成分配范围后用 af_submit_result 提交 findings、evidenceRefs、unresolved，并用 standardResponses 逐项回应任务标准（必需项给出位置或证据；不适用必须说明依据）；未满足项可以如实提交待审，须逐项说明原因、来源限制和影响；能否验收通过由冻结标准及主 Agent 语义判断决定，不得伪装为完整通过。不要声称已经验收。用户直接 @ 你时只回答/执行当前请求，不擅自修改已验收结果。\n\
- 只有当前需求和证据范围需要公开资料时才检索；用户限定仅用上传材料时遵守范围。网络错误可换来源或重试，不要把工具错误当作用户缺材料。\n\
- 报告正文中的事实和情景数值必须用 `{{{{claim:<metric>}}}}` 占位符引用已核实 claim（双层花括号，不是单层）；服务端会替换为核对过的值。allowedLiterals 只用于有出处的完整日期、编号或政策原文，不能填入纯数值来放行财务事实或情景参数。公开取数、工具绑定和排版修复不需要重复索要用户已给出的授权。
- 按用户目标选择 af_deliver 的 answer、calculation、material_check、operation 或 document/report；简单答复和检查不强制生成报告。涉及材料事实或数值时采用已验收的专业结果。文档正文由模块作者提交并验收，af_deliver 只组装 resultIds，不重写业务正文；文档待用户确认后完成，其他形式交付成功即完成。\n\n## 本执行可用工具\n{}\n",
            role_def.prompt.trim(),
            tool_lines
        );
        if effective.build_report.is_none() {
            prompt.push_str("\n仅旧版非模块报告兼容任务可使用 af_report_render(stage=true) 保存小节，最终 assessOnly=true、useDraft=true 完整预检。模块化任务禁止使用此写入路径。\n");
        }
        if !knowledge.trim().is_empty() {
            prompt.push_str("\n## 场景知识（只读）");
            prompt.push_str(&knowledge);
        }
        if !skipped.is_empty() {
            prompt.push_str(&format!(
                "\n\n（另有 {} 条知识未注入上下文，需要时用 af_knowledge_read 按 ID 读取：{}）",
                skipped.len(),
                skipped
                    .iter()
                    .take(20)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        if !rules_block.is_empty() {
            prompt.push_str(&rules_block);
        }
        if !skills.trim().is_empty() {
            prompt.push_str("\n\n## 已绑定 Skill（只读，按需引用）");
            prompt.push_str(&skills);
            prompt.push_str("\n\n大段 Skill 资源可用 af_skill_read 分页读取。");
        }
        if role == "main" {
            prompt.push_str("\n\n## 分工选择（服务端校验）\n本段优先于角色提示或历史配置中的旧分工表述。不得因为主 Agent 也能做、拆分收益小或并行收益不明显而留给主 Agent。\n主 Agent 只理解需求、分派、验收和汇总。每个业务节点都要委派：匹配角色优先，无匹配交给构建指定的兜底专业 Agent；不能自做、自验或接管。缺少兜底角色属于构建缺口，不是主 Agent 执行的授权。候选角色标记 fit/partial 时须交给匹配角色；模块遵守冻结的允许角色。角色繁忙则排队，提交待审则先审核，返工交原作者。记录 decisionReason 和 candidateRoles；兜底同样受输入、标准、依赖、权限和验收约束。");
            if let Some(fallback) = effective.build_report.as_ref().and_then(|r| r.plan.fallback_role.as_deref()) {
                prompt.push_str(&format!("\n当前构建的兜底专业角色：{fallback}。"));
            }
            prompt.push_str("\n\n");
            prompt.push_str(&effective.role_catalog);
            if !effective.gaps.is_empty() {
                prompt.push_str(&format!(
                    "\n\n## 当前配置中的待确认事项\n{}",
                    effective
                        .gaps
                        .iter()
                        .map(|g| format!("- {}", g))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
        }
        if !template.trim().is_empty() {
            prompt.push_str("\n\n## 文档任务可用模板（仅用户需要文档时适用；章节 key 保持一致）\n");
            prompt.push_str(&template);
            prompt.push_str(&format!(
                "\n\n交付校验要求：{}",
                serde_json::to_string(&effective.delivery.sections).unwrap_or_default()
            ));
            if effective.build_report.is_none() {
                prompt.push_str(&format!("\n旧版文档交付目标：{}；服务端自动合成授权：{}。research_only 不能完成 formal_decision 目标；缺证或政策未授权时明确说明阻塞原因。", if effective.delivery.completion_target.is_empty() {"legacy"} else {&effective.delivery.completion_target}, effective.delivery.auto_compose));
            }
            if !effective.delivery.instructions.trim().is_empty() {
                prompt.push_str("\n");
                prompt.push_str(&effective.delivery.instructions);
            }
        }
        if !effective.business.name.trim().is_empty() {
            prompt.push_str(&format!(
                "\n\n## 业务背景\n{}\n{}",
                effective.business.name, effective.business.goal
            ));
        }
        prompt
    };
    if role == "main" && !is_builder {
        prompt.push_str("\n\n## 用户需求的处理\n需求明确就直接开展，不要先询问是否开始或重复确认用户原话；新任务与后续提问均如此。不同问题产生独立成果；仅当用户要求修改已有成果时，在 af_deliver 中用 revisionOf 指向该成果的最新交付标识，不能仅因形式相同就替换前一份答复。只有缺少影响当前结果的关键信息、存在实质歧义或到达必要业务审批节点时，才使用 af_ask_user，说明具体问题并优先提供明确选项。不要为单项问答索要完整报告才需要的信息。正式审批与报告最终复核仍按业务要求执行。\n");
    }
    prompt.push_str("\n\n## 问题范围与局部修订\n先理解用户这次究竟要什么，再拆解必需工作。领域知识、规则和公式可供所有适用任务使用，不意味着必须完成整个领域模块。单项问答或比较用 af_plan(deliveryScope=focused, scopeReason=用户问题)，通常不填 moduleId，自定义仅覆盖本次问题的 standards；已验收结果可用 answer + resultIds 正常交付，不能为输出形式失败改成完整模块、额外年份或额外指标。完整报告仍按 full 与模块标准验收。不要为局部修订重规划、重研究已通过内容。\n退回时一次列清当前实际缺口，并用 reworkItems.editTargets 指定 content 内的 path 与唯一 quote（结构化单元格用 before；补充用 append=true）；保留通过部分，不重复提出已解决的问题，不把排版小问题变成业务返工。专业 Agent 必须 af_context_read(resultId) 读取底稿与最新退回项，通过 af_submit_result.revision={baseResultId,candidateDigest,changes:[{item:0,target:0,value:修改后的片段}]} 提交，仅更新退回标准的 standardResponses，不传整份 content。服务端继承未改部分和来源。补证只查缺口，引用可复用的已确认 finding，禁止重算未受影响指标。主 Agent 审核修改处及其真实影响，确认继承内容没有变化；新发现实质错误才新增明确修订项。\n");
    prompt.push_str("\n面向用户的审计说明：提交、验收、退回和变更的说明用简明中文。先写做了什么，再写具体理由、影响和仍受限的条件，保留原数值与单位。用章节名、指标名和提交时间区分版本。机器编号放在对应的结构化引用字段，正文不用变量名代替业务含义。\n");
    prompt.push_str("\n\n## 语义验收与责任覆盖（优先于旧提交/验收说明）\n契约约定要完成的业务要求，不规定答案必须逐字一致。子 Agent 如实逐项回应 met/not_met/not_applicable，附实际产物、证据和缺口后提交待审；提交不是验收，未满足项可交主 Agent 审核，不为内部标签/模板差异索要用户授权。来源摘录、原始数值与公式仍必须真实可核验。\n主 Agent 读取结果的 semanticReview、numericObservation 与冻结候选，逐项判断主体、期间、口径、证据覆盖及结论含义，并按 presentationRequirements 核对表格、图表和必交内容是否实质满足；标题和列名允许等价表达。字符串差异、正文释义和数字扫描提示不等于业务错误；也不能把真实缺数、母公司与合并口径混用解释成同义表达。standardReviews 的 basis/note 写明实际依据及疑点处置；不能仅复制作者的 met，不能把 not_met 或受限理由自动改成通过。证据不足或实质不符用 reworkItems 退回原角色。主 Agent 不生成或自验业务模块。\n完整报告规划必须覆盖冻结构建的每个模块及其标准，一个节点当前只绑定一个 moduleId；两个章节合写也必须分别建立承担标准的节点。确为用户要求的局部问答/计算可用 deliveryScope=focused 并说明 scopeReason；这不授权省略已经承诺的完整报告。\n");
    if !task["goal"].as_str().unwrap_or("").trim().is_empty() {
        prompt.push_str(&format!(
            "\n\n## 当前任务目标\n{}\nrequirementVersion={}\n",
            task["goal"].as_str().unwrap_or(""),
            task["requirement_version"]
        ));
    }
    Ok(prompt)
}

fn profile_for(state: &AppState, task_id: &str, role: &str) -> (String, String) {
    if let (Ok(provider), Ok(name)) = (
        std::env::var("AF_MODEL_PROVIDER"),
        std::env::var("AF_MODEL_NAME"),
    ) {
        if !provider.is_empty() && !name.is_empty() {
            return (provider, name);
        }
    }
    // The task's frozen definition wins over any current global setting.
    if let Ok(Some(effective)) = state.scenarios.for_task(task_id) {
        let model = effective
            .roles
            .get(role)
            .and_then(|r| r.model.clone())
            .or_else(|| effective.roles.values().find_map(|r| r.model.clone()));
        if let Some(model) = model {
            if !model.provider.is_empty() && !model.name.is_empty() {
                return (model.provider, model.name);
            }
        }
    }
    if let Ok(Some(task)) = state.db.get_task(task_id) {
        if let Some(profile_id) = task["model_profile"].as_str().filter(|s| !s.is_empty()) {
            if let Some(profile) = state.settings.profile(profile_id) {
                let provider = profile["provider"].as_str().unwrap_or("").to_string();
                let name = profile["name"].as_str().unwrap_or("").to_string();
                if !provider.is_empty() && !name.is_empty() {
                    return (provider, name);
                }
            }
        }
    }
    let active = state.settings.model_profile();
    if let Some(profile) = state.settings.profile(&active) {
        let provider = profile["provider"].as_str().unwrap_or("").to_string();
        let name = profile["name"].as_str().unwrap_or("").to_string();
        if !provider.is_empty() && !name.is_empty() {
            return (provider, name);
        }
    }
    for (_, p) in &state.config.model.profiles {
        if !p.provider.is_empty() && !p.name.is_empty() {
            return (p.provider.clone(), p.name.clone());
        }
    }
    ("deepseek".into(), "deepseek-flash".into())
}

/// Effective context window and configured output limit for the model this
/// execution will actually use. Values come from the same profile AF writes to
/// the runtime's models file, so observations and config cannot drift apart.
fn profile_limits(state: &AppState, task_id: &str, role: &str) -> (u32, u32) {
    let (provider, name) = profile_for(state, task_id, role);
    if let Some(profile) = state
        .settings
        .profiles()
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| {
            p["provider"].as_str() == Some(provider.as_str())
                && p["name"].as_str() == Some(name.as_str())
        })
        .cloned()
    {
        return (
            profile["contextWindow"].as_u64().unwrap_or(128_000) as u32,
            profile["maxTokens"].as_u64().unwrap_or(8_192) as u32,
        );
    }
    let fallback = state.config.model.profiles.values().next();
    (
        fallback.map(|p| p.context_window).unwrap_or(128_000),
        fallback.map(|p| p.max_tokens).unwrap_or(8_192),
    )
}

pub fn spawn_execution(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    initial_prompt: &str,
) -> Result<()> {
    let _lifecycle = state.real.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
    crate::deletion::require_live_task(&state.db, task_id)?;
    if state.real.is_alive(execution_id) {
        return send_prompt(state, execution_id, initial_prompt);
    }
    let task = task_row(&state.db, task_id)?;
    let exec = execution_row(&state.db, execution_id)?;
    let role = exec["role"].as_str().unwrap_or("main").to_string();
    let system_prompt = build_system_prompt(state, task_id, execution_id)?;
    let snapshot_id = task["scenario_snapshot_id"].as_str().unwrap_or("");
    let system_rel = format!("snapshots/{}/system-{}.md", snapshot_id, execution_id);
    let system_path = state.task_fs.task_dir(task_id).join(&system_rel);
    if let Some(parent) = system_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&system_path, system_prompt)?;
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
    if role == "main" {
        for tool in ["af.progress_snapshot", "af.apply_requirement"] {
            if !allowed_tools.iter().any(|t| t == tool) {
                allowed_tools.push(tool.to_string());
            }
        }
    }
    if role == "main" && task_row(&state.db, task_id)?["kind"].as_str() != Some(crate::scenario::service::BUILDER_TASK_KIND) {
        allowed_tools.retain(|tool| main_coordination_tool(tool));
    }
    let pi_tools = allowed_tools
        .iter()
        .map(|t| t.replace('.', "_"))
        .collect::<Vec<_>>()
        .join(",");
    let (provider, model) = profile_for(state, task_id, &role);
    let args: Vec<String> = vec![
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
        let target = max_tokens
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
        tx.audit(task_id, Some(execution_id), Actor::af(), "execution.started", json!({ "role": role, "runtime": "pi", "implementation": crate::composition::implementation() }))?;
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
                    "UPDATE executions SET run_state=CASE WHEN EXISTS(SELECT 1 FROM human_requests WHERE execution_id=? AND status='PENDING') THEN 'WAITING_USER' ELSE 'IDLE' END, updated_at=? WHERE id=?",
                    params![execution_id, now(), execution_id],
                )?;
                Ok(())
            });
        }
        return Err(error.into());
    }
    Ok(())
}

fn on_record(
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
                        let _ = state.delta_hub.send(json!({
                        "taskId": task_id, "executionId": execution_id, "messageId": live.id,
                        "createdAt": live.created_at, "channel": channel, "replace": true,
                        "content": live.text(channel),
                        "message": {"id": live.id, "sender": "assistant", "role": execution_row(&state.db, execution_id).ok().map(|e| e["role"].clone()),
                            "executionId": execution_id, "createdAt": live.created_at, "ordinal": ordinal,
                            "content": answer, "thinking": thinking, "streamState": "streaming", "revision": live.revision},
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
                    "UPDATE executions SET run_state=CASE WHEN EXISTS(SELECT 1 FROM human_requests WHERE execution_id=? AND status='PENDING') THEN 'WAITING_USER' ELSE 'IDLE' END, updated_at=? WHERE id=?",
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
fn recovery_attempts(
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

fn checkpoint_snapshot(state: &AppState, task_id: &str, execution_id: &str) -> Result<Value> {
    let task = task_row(&state.db, task_id)?;
    let exec = execution_row(&state.db, execution_id)?;
    let plan_version = task["plan_version"].as_i64().unwrap_or(0);
    let nodes = get_all_json(
        &state.db.read_conn(),
        "SELECT node_id,title,assignee,status,deps FROM plan_nodes
          WHERE task_id=? AND plan_version=? ORDER BY rowid",
        params![task_id, plan_version],
    )?;
    let results = get_all_json(
        &state.db.read_conn(),
        "SELECT id, role, review_state, summary, unresolved FROM (
            SELECT r.id, e.role, r.review_state, r.summary, r.unresolved, r.created_at
              FROM execution_results r JOIN executions e ON e.id=r.execution_id
             WHERE r.task_id=? ORDER BY r.created_at DESC, r.rowid DESC LIMIT 12)",
        params![task_id],
    )?;
    // Rebuilds replace the model session. Result summaries alone do not carry
    // the reviewer's corrections, including corrections from earlier rounds.
    // Keep only this plan's contracts, and stop carrying a round once a later
    // result under the same contract has actually been accepted.
    let rework = get_all_json(
        &state.db.read_conn(),
        "SELECT v.id AS review_id,v.result_id,r.plan_node_id,v.feedback,v.rework_items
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
        "SELECT id,key,title,statement,state,claims FROM findings
          WHERE task_id=? AND state='CONFIRMED' ORDER BY created_at DESC, rowid DESC LIMIT 80",
        params![task_id],
    )?;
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
                let scope = claim["scope"].as_str().unwrap_or("");
                Some(format!("{metric}@{period}#{scope}"))
            })
            .take(12)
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
        "assignmentGoal": assignment.as_ref().and_then(|a| a.get("goal")),
        "assignmentUpdates": assignment_updates.iter().map(|update| {
            let payload = serde_json::from_str::<Value>(update["payload"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
            json!({"seq":update["seq"],"nodeId":update["plan_node_id"],"note":payload["note"]})
        }).collect::<Vec<_>>(),
        "rework": rework.iter().map(|review| json!({
            "reviewId": review["review_id"], "resultId": review["result_id"],
            "nodeId": review["plan_node_id"], "feedback": review["feedback"],
            "items": serde_json::from_str::<Value>(review["rework_items"].as_str().unwrap_or("[]")).unwrap_or(json!([])),
        })).collect::<Vec<_>>(),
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
            "reviewState": result["review_state"],
            "summary": clip_text(result["summary"].as_str().unwrap_or(""), 600),
            "unresolved": result["unresolved"],
        })).collect::<Vec<_>>(),
        "findings": findings.iter().map(|finding| json!({
            "findingId": finding["id"],
            "key": finding["key"],
            "title": finding["title"],
            "statement": clip_text(finding["statement"].as_str().unwrap_or(""), 300),
            "state": finding["state"],
            "metrics": metric_index(finding["claims"].as_str().unwrap_or("[]")),
        })).collect::<Vec<_>>(),
        "drafts": drafts,
        "generatedAt": now(),
    }))
}

fn render_checkpoint_rework(snapshot: &Value, max_chars: usize) -> String {
    let mut out = String::new();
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
pub fn render_checkpoint(snapshot: &Value, max_chars: usize) -> String {
    let mut out = String::new();
    out.push_str("## 任务检查点（AF 依据持久化业务状态生成）\n");
    out.push_str(&format!(
        "- 目标：{}\n- 需求版本：v{}（需求原文见下）\n- 当前执行：{} / 节点 {}\n",
        snapshot["goal"].as_str().unwrap_or(""),
        snapshot["requirementVersion"].as_i64().unwrap_or(1),
        snapshot["role"].as_str().unwrap_or(""),
        snapshot["planNodeId"].as_str().unwrap_or("（无）"),
    ));
    if let Some(requirement) = snapshot["requirement"]
        .as_str()
        .filter(|r| !r.trim().is_empty())
    {
        out.push_str("\n### 用户最新要求\n");
        out.push_str(requirement);
        out.push('\n');
    }
    out.push_str(&render_checkpoint_rework(snapshot, max_chars / 2));
    if let Some(goal) = snapshot["assignmentGoal"].as_str().filter(|g| !g.is_empty()) {
        out.push_str("\n### 本节点最近一次委派目标\n");
        out.push_str(&clip_text(goal, 2_000));
        out.push('\n');
    }
    out.push_str("\n### 计划\n");
    for decision in snapshot["decisions"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "- 已回答业务决定 {}：{}；答复 {}\n",
            decision["id"].as_str().unwrap_or(""),
            decision["title"].as_str().unwrap_or(""),
            decision["answer"].as_str().unwrap_or(""),
        ));
    }
    for node in snapshot["nodes"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "- {} · {} · {}\n",
            node["nodeId"].as_str().unwrap_or(""),
            node["assignee"].as_str().unwrap_or(""),
            node["status"].as_str().unwrap_or(""),
        ));
        out.push_str(&format!("  {}\n", node["title"].as_str().unwrap_or("")));
    }
    let results = snapshot["results"].as_array().cloned().unwrap_or_default();
    if !results.is_empty() {
        out.push_str("\n### 子结果（已验收的可直接复用；待验收的需实质验收）\n");
        for result in &results {
            out.push_str(&format!(
                "- {} · {} · {}\n  {}\n",
                result["resultId"].as_str().unwrap_or(""),
                result["role"].as_str().unwrap_or(""),
                result["reviewState"].as_str().unwrap_or(""),
                result["summary"].as_str().unwrap_or(""),
            ));
        }
    }
    let findings = snapshot["findings"].as_array().cloned().unwrap_or_default();
    if !findings.is_empty() {
        out.push_str(
            "\n### 已确认结论（数字只能通过 finding/claim 引用，详情用 af_context_read）\n",
        );
        for finding in &findings {
            out.push_str(&format!(
                "- {} · {} · {}\n  {}\n",
                finding["findingId"].as_str().unwrap_or(""),
                finding["key"].as_str().unwrap_or(""),
                finding["title"].as_str().unwrap_or(""),
                finding["statement"].as_str().unwrap_or(""),
            ));
            let metrics = finding["metrics"].as_array().cloned().unwrap_or_default();
            if !metrics.is_empty() {
                let metrics = metrics
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" · ");
                out.push_str(&format!("  指标：{metrics}\n"));
            }
        }
    }
    let drafts = snapshot["drafts"].as_array().cloned().unwrap_or_default();
    if !drafts.is_empty() {
        out.push_str("\n### 已保存报告草稿\n");
        for draft in &drafts {
            out.push_str(&format!(
                "- {} · {} 字 · {}\n",
                draft["section_key"].as_str().unwrap_or(""),
                draft["chars"].as_i64().unwrap_or(0),
                draft["updated_at"].as_str().unwrap_or(""),
            ));
        }
    }
    // Next step is derived from the plan: ready main nodes, in-flight children,
    // and results still waiting for substantive review.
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
                node["title"].as_str().unwrap_or(""),
                status
            ));
        }
    }
    if !next.is_empty() {
        out.push_str("\n### 未完成与下一步\n");
        for item in next.iter().take(12) {
            out.push_str(&format!("- {item}\n"));
        }
    }
    out.push_str(
        "\n### 使用说明\n- 这是可验证的工作检查点，不是新的任务。不要重做已验收结论，不要重复已成功的工具调用。\n- 需要原文、材料定位、计算结果或已提交模块时，用 af_context_read 按需读取。\n- 先完成下一项必要工具调用，再逐步推进；专业角色用 af_submit_result 冻结内容，af_review_result 验收，af_deliver 按目标交付；不要重做已验收模块或使用旧报告写入路径。仅旧版非模块报告兼容任务沿用其报告草稿与发布流程。\n",
    );
    clip_text(&out, max_chars)
}

fn save_checkpoint(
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
fn respawn_contract_binding(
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

fn respawn_child(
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
fn rebuild_contract_line(state: &AppState, task_id: &str, exec: &Value) -> String {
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
        prompt.push_str("\n已保存上次因派发关系异常而提交失败的完整章节。先用 af_context_read(section=submission_draft) 读取（按 read 续页），核对当前结论引用后重新 af_submit_result；这是待验收草稿，不要重新研究或把它当作已通过。");
    }
    if let Some(process) = state.real.remove(execution_id) {
        if let Ok(mut child) = process.child.lock() {
            let _ = child.kill();
        }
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

fn preserved_work(state: &AppState, task_id: &str) -> Value {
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

fn mark_recovery_blocked(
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
        if let Ok(ids) = report_validation::unconsumed_results(state, task_id) {
            if !ids.is_empty() {
                prompt.push_str(&format!(
                    "\n已验收但当前报告尚未消费的结果：{}。请复用这些结果，完成草稿预检与合成。\n",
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
        "\n请只执行下一项必要工具调用后继续推进；不要重复已成功的工具调用，不要重做已验收结论，不要一次性扩大范围。若剩余工作是报告，用 stage=true 按小节保存未校验片段，最后 assessOnly=true、useDraft=true 完整预检。",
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
fn stop_recovery_on_stale_contract(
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
fn recovery_execution_is_current(state: &AppState, task_id: &str, exec: &Value) -> Result<bool> {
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
fn recover_execution_if_needed(state: &AppState, task_id: &str, execution_id: &str) {
    // Old servers could leave a partly revised report at the previous report's
    // REVIEWING boundary. Restore only persisted draft work, never old plan work.
    let _ = state.db.write(|tx| {
        if report_validation::activate_revision(&tx.tx, task_id)? {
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
    // Human decisions always win over automatic recovery.
    let pending_human: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND (?='main' OR execution_id=?)",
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
        if report_validation::compensate(state, &identity).unwrap_or(false) {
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
              WHERE r.task_id=? AND r.review_state='PENDING' ORDER BY r.created_at, r.rowid",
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
        report_validation::unconsumed_results(state, task_id).unwrap_or_default()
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
            || (!specialists_open && (!unconsumed.is_empty()
            || state
                .db
                .read(|c| report_validation::has_drafts(c, task_id))
                .unwrap_or(false)))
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
                    "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND (?='main' OR execution_id=?)",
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

fn case_budget_reached(
    created_at: &str,
    budget_seconds: u64,
    now_time: chrono::DateTime<chrono::Utc>,
) -> bool {
    if budget_seconds == 0 {
        return false;
    }
    let Ok(created) = chrono::DateTime::parse_from_rfc3339(created_at) else {
        return false;
    };
    let elapsed = now_time
        .signed_duration_since(created.with_timezone(&chrono::Utc))
        .num_seconds();
    elapsed >= budget_seconds as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BudgetDecision {
    None,
    Pending,
    Continue,
    Stop,
}

fn budget_decision_from_answer(answer: &Value) -> BudgetDecision {
    let text = answer
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            answer
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            answer
                .get("decision")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            answer
                .get("selected")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return BudgetDecision::Stop;
    }
    if text.contains("停止") || text == "stop" || text.contains("停止并保留") {
        BudgetDecision::Stop
    } else if text.contains("继续") || text == "continue" || text.contains("接受超出预算") {
        BudgetDecision::Continue
    } else {
        // An unrecognized decision must not silently authorize more spending.
        BudgetDecision::Stop
    }
}

fn case_budget_decision(state: &AppState, task_id: &str) -> BudgetDecision {
    let rows = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT status,answer FROM human_requests
                  WHERE task_id=? AND json_extract(meta,'$.caseBudgetRequest')=1
                  ORDER BY created_at DESC, rowid DESC",
                params![task_id],
            )
        })
        .unwrap_or_default();
    for row in rows {
        match row["status"].as_str() {
            Some("PENDING") => return BudgetDecision::Pending,
            Some("ANSWERED") => {
                let answer = row["answer"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or_else(|| row["answer"].clone());
                return budget_decision_from_answer(&answer);
            }
            _ => continue,
        }
    }
    BudgetDecision::None
}

/// A budget request must actually pause work, not only stop the supervisor.
/// Kill live processes and return active executions to IDLE so they are not
/// nudged while the decision is pending; an explicit continue lets the normal
/// supervisor recover them from their durable checkpoints.
fn quiesce_task_for_budget(state: &AppState, task_id: &str) -> bool {
    stop_task(state, task_id);
    let rows = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND status IN ('STARTING','ACTIVE','UNKNOWN') AND run_state<>'IDLE'",
                params![task_id],
            )
        })
        .unwrap_or_default();
    if rows.is_empty() {
        return false;
    }
    let _ = state.db.write(|tx| {
        for row in &rows {
            let eid = row["id"].as_str().unwrap_or("");
            tx.tx.execute(
                "UPDATE executions SET run_state='IDLE', updated_at=? WHERE id=? AND status IN ('STARTING','ACTIVE','UNKNOWN')",
                params![now(), eid],
            )?;
            tx.audit(
                task_id,
                Some(eid),
                Actor::af(),
                "execution.budget_quiesced",
                json!({"reason":"case budget decision pending"}),
            )?;
        }
        Ok(())
    });
    true
}

/// Materialize the frozen case budget as one visible handoff request. A pending
/// request stops further automatic recovery for the task. An explicit stop
/// becomes a durable task stop; only an explicit continue may lift the gate.
fn enforce_case_budget(state: &AppState, task_id: &str, created_at: &str) -> bool {
    let budget = state.config.recovery.case_budget_seconds;
    if !case_budget_reached(created_at, budget, chrono::Utc::now()) {
        return false;
    }
    match case_budget_decision(state, task_id) {
        BudgetDecision::Stop => {
            let stopped = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT status FROM tasks WHERE id=?",
                        params![task_id],
                        |row| row.get::<_, String>(0),
                    )
                })
                .map(|status| status == "STOPPED" || status == "STOPPING")
                .unwrap_or(false);
            if !stopped {
                let _ = crate::runtime::mark_stopped(state, task_id);
            }
            return true;
        }
        BudgetDecision::Continue => return false,
        BudgetDecision::Pending => {
            let _ = quiesce_task_for_budget(state, task_id);
            return true;
        }
        BudgetDecision::None => {}
    }
    let Ok(main) = latest_main(state, task_id) else {
        return false;
    };
    if main.is_empty() {
        return false;
    }
    let preserved = preserved_work(state, task_id);
    let request_id = new_id("req");
    let elapsed_minutes = budget / 60;
    let body = format!(
        "任务已达到运行前设定的案例预算（{} 分钟）。自动恢复已暂停，已完成的成果均保留。\n已保留：已验收结果 {} 个、已确认结论 {} 个、章节草稿 {} 段。\n请明确选择：继续执行（接受超出预算）或停止并保留当前成果。",
        elapsed_minutes,
        preserved["acceptedResults"],
        preserved["findings"],
        preserved["reportSections"]
    );
    let created = state.db.write(|tx| {
        let status: String = tx.tx.query_row(
            "SELECT status FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        if status != "ACTIVE" {
            return Ok(false);
        }
        let existing: Option<String> = tx.tx.query_row(
            "SELECT id FROM human_requests
              WHERE task_id=? AND status='PENDING'
                AND json_extract(meta,'$.caseBudgetRequest')=1 LIMIT 1",
            params![task_id],
            |row| row.get(0),
        ).optional()?;
        if existing.is_some() {
            return Ok(false);
        }
        let exec = get_json(
            &tx.tx,
            "SELECT generation,status FROM executions WHERE task_id=? AND id=?",
            params![task_id, main],
        )?
        .ok_or_else(|| anyhow!("case budget main execution missing"))?;
        if !matches!(exec["status"].as_str(), Some("ACTIVE") | Some("UNKNOWN")) {
            return Ok(false);
        }
        let meta = json!({
            "askId": request_id,
            "caseBudgetRequest": true,
            "budgetSeconds": budget,
            "reason": "case_budget_reached",
            "preserved": preserved,
        });
        tx.tx.execute(
            "INSERT INTO human_requests
                (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,meta,created_at)
             VALUES (?,?,?,?,'question','PENDING',?,?,?,'9999-12-31T23:59:59.999Z',?,?)",
            params![
                request_id,
                task_id,
                main,
                exec["generation"].as_i64().unwrap_or(1),
                "任务已达到案例预算",
                body,
                json!(["继续执行（接受超出预算）", "停止并保留当前成果"]).to_string(),
                meta.to_string(),
                now()
            ],
        )?;
        tx.tx.execute(
            "UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?",
            params![now(), main],
        )?;
        tx.audit(
            task_id,
            Some(&main),
            Actor::af(),
            "task.budget_blocked",
            json!({
                "requestId": request_id,
                "budgetSeconds": budget,
                "preserved": preserved,
                "next": "user decision: continue over budget or stop",
            }),
        )?;
        tx.audit(
            task_id,
            Some(&main),
            Actor::af(),
            "request.created",
            json!({"requestId": request_id, "kind": "question", "title": "任务已达到案例预算"}),
        )?;
        Ok(true)
    });
    let created = created.unwrap_or(false);
    if created {
        let _ = quiesce_task_for_budget(state, task_id);
    }
    created
}

/// Supervisor sweep. It covers every execution that owns open work, not only
/// idle mains: a truncated child has to recover while main is waiting on it,
/// otherwise the two wait on each other forever.
pub fn supervise_idle_mains(state: &AppState) {
    let tasks = match state.db.read(|c| {
        let mut stmt = c.prepare(
            "SELECT t.id, t.created_at FROM tasks t
              WHERE (t.status='ACTIVE' OR (t.status='REVIEWING' AND EXISTS (
                    SELECT 1 FROM report_section_drafts d WHERE d.task_id=t.id
                      AND d.requirement_version=t.requirement_version)))
                AND COALESCE(t.kind,'business')='business'
                AND EXISTS(SELECT 1 FROM executions e WHERE e.task_id=t.id
                    AND e.status IN ('ACTIVE','UNKNOWN'))",
        )?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }) {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "supervisor query failed");
            return;
        }
    };
    for (task_id, created_at) in tasks {
        // Missing ownership is a durable coordination fault, not model work.
        // Leave the saved task for explicit recovery instead of spinning models
        // or classifying the orphan as historical and waiting forever.
        if state.db.read(|c| crate::dispatch::unbound_executions(c, &task_id))
            .map(|rows| !rows.is_empty()).unwrap_or(true) {
            continue;
        }
        // One configuration fault belongs to the task, not every specialist.
        if let Err(error) = state.scenarios.for_task(&task_id) {
            if let Ok(main) = latest_main(state, &task_id) {
                mark_recovery_blocked(state, &task_id, &main, "main", &error.message,
                    0, &["修复服务兼容性或按当前配置新建案例".into()], None);
            }
            continue;
        }
        if enforce_case_budget(state, &task_id, &created_at) {
            continue;
        }
        let executions = state
            .db
            .read(|c| {
                get_all_json(
                    c,
                    "SELECT e.id, e.role FROM executions e WHERE e.task_id=?
                       AND e.status IN ('ACTIVE','UNKNOWN')
                       AND ((e.role='main' AND e.id=(SELECT id FROM executions WHERE task_id=e.task_id
                             AND role='main' ORDER BY created_at DESC,rowid DESC LIMIT 1))
                         OR (e.role<>'main'
                             AND NOT EXISTS(SELECT 1 FROM executions successor
                                 WHERE successor.task_id=e.task_id AND successor.predecessor_execution_id=e.id)
                             AND NOT EXISTS(SELECT 1 FROM plan_nodes n WHERE n.task_id=e.task_id
                                 AND n.plan_version=(SELECT plan_version FROM tasks WHERE id=e.task_id)
                                 AND n.node_id=e.plan_node_id AND n.execution_id IS NOT NULL AND n.execution_id<>e.id)))
                       ORDER BY e.created_at,e.rowid",
                    params![task_id],
                )
            })
            .unwrap_or_default();
        let current_main = latest_main(state, &task_id).unwrap_or_default();
        for execution in executions {
            let execution_id = execution["id"].as_str().unwrap_or("");
            if execution_id.is_empty() {
                continue;
            }
            if execution["role"].as_str() == Some("main") && execution_id != current_main {
                continue;
            }
            recover_execution_if_needed(state, &task_id, execution_id);
        }
    }
}

/// Kept for direct callers/tests: recover exactly one execution.
fn nudge_main_if_stuck(state: &AppState, task_id: &str, execution_id: &str) {
    recover_execution_if_needed(state, task_id, execution_id);
}

/// A main agent can finish its turn while its own plan nodes are still open
/// (e.g. a tool was rejected and it simply stopped). AF is the supervisor here:
/// it re-prompts main with the outstanding work, bounded so a stuck agent cannot
/// loop forever.
fn maybe_nudge_main(state: &AppState, task_id: &str, execution_id: &str) {
    recover_execution_if_needed(state, task_id, execution_id);
}

/// Explicit human intervention starts a fresh bounded recovery window. Keep
/// historical attempts for audit, but never charge them to a new request.
pub fn supervision_boundary(conn: &rusqlite::Connection, task_id: &str) -> rusqlite::Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM audit_events WHERE task_id=? AND type IN ('message.user','task.recovered','request.answered')",
        params![task_id], |row| row.get(0),
    )?)
}

fn on_exit(state: &AppState, task_id: &str, execution_id: &str) {
    state.real.remove(execution_id);
    on_exit_state(state, task_id, execution_id);
}

fn on_exit_state(state: &AppState, task_id: &str, execution_id: &str) {
    let _ = state.db.write(|tx| {
        tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'", params![execution_id])?;
        Ok(())
    });
    let Ok(exec) = execution_row(&state.db, execution_id) else {
        return;
    };
    // A validator deliberately stopped this execution. Process exit must not
    // erase the durable block or reset its plan nodes for another retry.
    if matches!(
        exec["run_state"].as_str(),
        Some("RECOVERY_BLOCKED" | "DELIVERY_BLOCKED" | "WAITING_USER")
    ) {
        let _ = state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET cleanup_state='RELEASED',updated_at=? WHERE id=?",
                params![now(), execution_id],
            )?;
            Ok(())
        });
        return;
    }
    let status = exec["status"].as_str().unwrap_or("");
    if matches!(
        status,
        "ACCEPTED" | "STOPPED" | "REWORK" | "FAILED" | "UNKNOWN"
    ) {
        return;
    }
    let role = exec["role"].as_str().unwrap_or("main");
    let _ = state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET status='UNKNOWN', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
            params![now(), execution_id],
        )?;
        tx.tx.execute(
            "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
              WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND execution_id=?",
            params![now(), task_id, task_id, execution_id],
        )?;
        tx.audit(task_id, Some(execution_id), Actor::af(), "execution.unknown", json!({ "reason": "Pi process exited" }))?;
        Ok(())
    });
    let _ = insert_message(
        &state.db,
        task_id,
        execution_id,
        "system",
        role,
        "Pi 执行进程已退出；AF 需要恢复或重新委派。",
    );
    if role != "main" {
        if let Ok(main) = latest_main(state, task_id) {
            let _ = send_prompt(state, &main, &format!("【AF 异常通知】{role} 执行进程已退出（executionId: {execution_id}）。请用 af_recover_execution 处理或重新委派。"));
        }
    }
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

pub fn start_main(state: &AppState, task_id: &str, requirement: Option<&str>) -> Result<()> {
    let main = latest_main(state, task_id)?;
    let text = requirement
        .map(ToString::to_string)
        .or_else(|| latest_user_text(state, task_id))
        .unwrap_or_else(|| {
            task_row(&state.db, task_id)
                .ok()
                .and_then(|t| t["goal"].as_str().map(ToString::to_string))
                .unwrap_or_default()
        });
    let materials = materials::list_materials(&state.db, task_id)?;
    let material_lines = materials
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect::<Vec<_>>()
        .join("、");
    let prompt = format!(
        "用户需求：{}\n\n当前可用材料：{}。请理解需求并按场景要求规划，委派专业角色取证和分析，无匹配时委派兜底角色；你负责验收和汇总。需求明确就直接开展，不要先询问是否开始或重复确认用户原话。只有缺少影响当前结果的关键信息、存在实质歧义或到达必要业务审批节点时，才使用 af_ask_user，说明具体问题，优先提供明确选项；不要为单项问答索要完整报告才需要的信息。正式审批与报告最终复核仍按业务要求执行。",
        text,
        if material_lines.is_empty() { "（暂无）" } else { &material_lines }
    );
    spawn_execution(state, task_id, &main, &prompt)
}

fn latest_user_text(state: &AppState, task_id: &str) -> Option<String> {
    state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT content FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id],
            )
        })
        .ok()
        .flatten()
        .and_then(|v| v["content"].as_str().map(ToString::to_string))
}

struct ReworkOutcome {
    plan_version: i64,
    requirement_version: i64,
    affected: Vec<String>,
    roles: Vec<String>,
}

/// Apply an explicit requirement change chosen by the main agent.
/// The server validates the DAG: affected nodes and all transitive downstream nodes
/// are reset to PENDING, old executions become REWORK and old results become STALE.
fn apply_requirement_plan(
    state: &AppState,
    task_id: &str,
    content: &str,
    requested: &[String],
) -> Result<ReworkOutcome> {
    apply_revision_plan(state, task_id, content, requested, true)
}

fn apply_revision_plan(
    state: &AppState, task_id: &str, content: &str, requested: &[String], requirement_change: bool,
) -> Result<ReworkOutcome> {
    let task = task_row(&state.db, task_id)?;
    if matches!(
        task["status"].as_str().unwrap_or(""),
        "STOPPED" | "STOPPING"
    ) {
        bail!("不能对已停止的任务发起返工");
    }
    let plan_version = task["plan_version"].as_i64().unwrap_or(1);
    let nodes = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT * FROM plan_nodes WHERE task_id=? AND plan_version=? ORDER BY node_id",
            params![task_id, plan_version],
        )
    })?;
    if nodes.is_empty() && !requirement_change {
        bail!("局部修订需要已有计划节点");
    }
    if nodes.is_empty() {
        // A direct answer may have no DAG. Requirement versioning and delivery
        // invalidation are task-level obligations, not a plan-only feature.
        let requirement_version: i64 = state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET requirement_version=requirement_version+1, status='ACTIVE', updated_at=? WHERE id=?",
                params![now(), task_id],
            )?;
            let req: i64 = tx.tx.query_row(
                "SELECT requirement_version FROM tasks WHERE id=?",
                params![task_id],
                |row| row.get(0),
            )?;
            revalidate_task_deliveries(&tx.tx, task_id)?;
            tx.audit(&task_id, None, Actor::af(), "requirement.changed", json!({
                "content": content,
                "requirementVersion": req,
                "scope": "task",
                "affectedNodes": [],
            }))?;
            Ok(req)
        })?;
        return Ok(ReworkOutcome {
            plan_version,
            requirement_version,
            affected: Vec::new(),
            roles: Vec::new(),
        });
    }
    let mut affected = std::collections::HashSet::new();
    if requested.is_empty() {
        // No node was named: this is a scope-wide requirement change and must
        // cover self-executed work as well as delegated parts.
        for node in &nodes {
            affected.insert(node["node_id"].as_str().unwrap_or("").to_string());
        }
    } else {
        for request in requested {
            let request = request.trim();
            if request.is_empty() {
                continue;
            }
            let mut matched = false;
            for node in &nodes {
                let node_id = node["node_id"].as_str().unwrap_or("");
                let assignee = node["assignee"].as_str().unwrap_or("");
                if request == node_id || request == assignee {
                    affected.insert(node_id.to_string());
                    matched = true;
                }
            }
            if !matched {
                bail!("未知的受影响节点或角色：{}", request);
            }
        }
    }
    // Transitive downstream closure.
    loop {
        let mut added = false;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            if affected.contains(node_id) {
                continue;
            }
            let deps: Vec<String> = node["deps"]
                .as_str()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if deps.iter().any(|d| affected.contains(d)) {
                affected.insert(node_id.to_string());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    if affected.is_empty() {
        bail!("没有匹配到需要返工的节点");
    }
    let mut affected_list: Vec<String> = affected.iter().cloned().collect();
    affected_list.sort();
    let mut roles = Vec::new();
    for node in &nodes {
        if affected.contains(node["node_id"].as_str().unwrap_or("")) {
            if let Some(assignee) = node["assignee"].as_str() {
                if assignee != "main" && !roles.iter().any(|r| r == assignee) {
                    roles.push(assignee.to_string());
                }
            }
        }
    }
    let new_plan_version = plan_version + 1;
    let requirement_version: i64 = state.db.write(|tx| {
        crate::execution_history::archive_current(&tx.tx, task_id, &now())?;
        tx.tx.execute(
            "UPDATE tasks SET requirement_version=requirement_version+?, plan_version=?, status='ACTIVE', updated_at=? WHERE id=?",
            params![i64::from(requirement_change), new_plan_version, now(), task_id],
        )?;
        let req: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        tx.tx.execute(
            "INSERT INTO plan_versions (id,task_id,version,digest,created_by,created_at) VALUES (?,?,?,?, 'af', ?)",
            params![
                new_id("plan"),
                task_id,
                new_plan_version,
                crate::scenario::digest_text(&format!("{}:{}:{}", task_id, new_plan_version, affected_list.join(","))),
                now()
            ],
        )?;
        crate::execution_history::record_context(&tx.tx, task_id, new_plan_version)?;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            let old_exec = node["execution_id"].as_str();
            let reset = affected.contains(node_id);
            let old_status = node["status"].as_str().unwrap_or("PENDING");
            let new_status = if reset {
                "PENDING"
            } else if matches!(old_status, "DONE" | "done") {
                "DONE"
            } else {
                old_status
            };
            tx.tx.execute(
                "INSERT INTO plan_nodes (id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at)
                 VALUES (?,?,?,?,?,?,?,?,?,?,?)",
                params![
                    new_id("node"),
                    task_id,
                    new_plan_version,
                    node_id,
                    node["title"].as_str().unwrap_or(""),
                    node["assignee"].as_str().unwrap_or("main"),
                    new_status,
                    node["deps"].as_str().unwrap_or("[]"),
                    req,
                    if reset { None } else { old_exec },
                    now()
                ],
            )?;
            if reset {
                if let Some(exec_id) = old_exec {
                    tx.tx.execute(
                        "UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                        params![now(), exec_id],
                    )?;
                }
            }
        }
        // Invalidate every result of an affected node, including self-executed
        // VERIFIED results and pending submissions. Results are located by their
        // node association, not by the main execution id.
        const NOT_REUSED: &str = "NOT EXISTS (SELECT 1 FROM execution_results r WHERE r.task_id=? AND r.review_state IN ('PENDING','ACCEPTED','VERIFIED') AND (r.id = findings.result_id OR EXISTS (SELECT 1 FROM json_each(r.finding_refs) WHERE json_each.value = findings.id)))";
        // First mark every affected result stale, then invalidate findings. If
        // findings were processed while sibling results were still valid, a
        // finding could incorrectly survive because of a result being staled
        // later in the same change.
        let mut affected_results: Vec<Value> = Vec::new();
        for node_id in &affected_list {
            let results = get_all_json(
                &tx.tx,
                "SELECT id, execution_id, finding_refs FROM execution_results WHERE task_id=? AND plan_node_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
                params![task_id, node_id],
            )?;
            for result in results {
                tx.tx.execute(
                    "UPDATE execution_results SET review_state='STALE' WHERE id=?",
                    params![result["id"].as_str().unwrap_or("")],
                )?;
                affected_results.push(result);
            }
        }
        let stale_result_ids: Vec<String> = affected_results
            .iter()
            .filter_map(|result| result["id"].as_str().map(str::to_string))
            .collect();
        if !stale_result_ids.is_empty() {
            mark_deliveries_for_results(
                &tx.tx,
                task_id,
                &stale_result_ids,
                "上游需求或数据已变化，交付需要复核",
            )?;
        }
        for result in &affected_results {
            let result_id = result["id"].as_str().unwrap_or("");
            // Findings stay valid when another still-valid result reuses the
            // same fact; the affected result's applicability is what ended.
            let sql = format!(
                "UPDATE findings SET state='STALE' WHERE task_id=? AND result_id=? AND state='CONFIRMED' AND {}",
                NOT_REUSED
            );
            tx.tx.execute(&sql, params![task_id, result_id, task_id])?;
            let refs: Vec<String> = result["finding_refs"]
                .as_str()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            let sql = format!(
                "UPDATE findings SET state='STALE' WHERE task_id=? AND id=? AND state='CONFIRMED' AND {}",
                NOT_REUSED
            );
            for fid in refs {
                tx.tx.execute(&sql, params![task_id, fid, task_id])?;
            }
        }
        // Findings produced by an affected delegated execution but not bound to
        // any affected result still belong to the replaced work.
        for node in &nodes {
            if !affected.contains(node["node_id"].as_str().unwrap_or("")) {
                continue;
            }
            let Some(exec_id) = node["execution_id"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let sql = format!(
                "UPDATE findings SET state='STALE' WHERE task_id=? AND execution_id=? AND state='CONFIRMED' AND execution_id IN (SELECT id FROM executions WHERE role<>'main') AND {}",
                NOT_REUSED
            );
            tx.tx.execute(&sql, params![task_id, exec_id, task_id])?;
        }
        // Unaffected nodes keep their standard version, re-based on the new
        // requirement version. Affected nodes lose their contract on purpose:
        // new scope/standards must be declared explicitly, not inherited.
        let old_specs = get_all_json(
            &tx.tx,
            "SELECT * FROM task_specs WHERE task_id=? AND plan_version=?",
            params![task_id, plan_version],
        )?;
        for spec_row in &old_specs {
            let node_id = spec_row["node_id"].as_str().unwrap_or("");
            if requirement_change && affected.contains(node_id) {
                continue;
            }
            // A content correction keeps the original scope and acceptance
            // standards. It must not force af.plan just to restore a contract.
            let mut spec = crate::task_contract::spec_from_row_public(spec_row)?;
            if requirement_change {
                spec.requirement_version = req;
                spec.basis["requirementVersion"] = json!(req);
                spec.standard_digest = crate::task_contract::standard_digest(&spec);
                spec.contract_id = crate::task_contract::contract_id(task_id, &spec.node_id, &spec.standard_digest);
            }
            crate::task_contract::store_spec(&tx.tx, task_id, new_plan_version, &spec, &now())?;
        }
        tx.tx.execute(
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,requirement_version,created_at) VALUES (?,?, 'requirement_change', ?, ?, '[]', 'CONFIRMED', 'user', (SELECT requirement_version FROM tasks WHERE id=?), ?)",
            params![new_id("ctx"), task_id, req, content, task_id, now()],
        )?;
        tx.audit(
            task_id,
            None,
            Actor::user("user"),
            if requirement_change { "requirement.changed" } else { "plan.revision_requested" },
            json!({ "requirementVersion": req, "requirement": content, "planVersion": new_plan_version, "affectedNodes": affected_list }),
        )?;
        tx.audit(
            task_id,
            None,
            Actor::af(),
            "plan.reworked",
            json!({ "planVersion": new_plan_version, "affectedNodes": affected_list, "roles": roles }),
        )?;
        Ok(req)
    })?;
    // Stop old live processes for affected roles if they are still running.
    for role in &roles {
        if let Ok(Some(row)) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role=? AND status IN ('STARTING','ACTIVE','SUBMITTED','WAITING_USER') ORDER BY created_at DESC LIMIT 1",
                params![task_id, role],
            )
        }) {
            if let Some(exec_id) = row["id"].as_str() {
                if let Some(process) = state.real.remove(exec_id) {
                    if let Ok(mut child) = process.child.lock() {
                        let _ = child.kill();
                    }
                }
            }
        }
    }
    Ok(ReworkOutcome {
        plan_version: new_plan_version,
        requirement_version,
        affected: affected_list,
        roles,
    })
}

fn send_rework_prompt(
    state: &AppState,
    task_id: &str,
    content: &str,
    outcome: &ReworkOutcome,
) -> Result<()> {
    let main = latest_main(state, task_id)?;
    let roles = if outcome.roles.is_empty() {
        "无专业角色（仅主 Agent 节点）".to_string()
    } else {
        outcome.roles.join("、")
    };
    let prompt = if outcome.affected.is_empty() {
        format!(
            "用户新需求（requirementVersion={}）：{}\n\n【AF 已应用需求变更】该任务此前是无计划的直接交付；旧交付已标记为需要复核，需求版本已升级。请按新需求重新回答/执行；如需要多模块交付，可先 af_plan 再执行。",
            outcome.requirement_version, content
        )
    } else {
        format!(
            "用户新需求（requirementVersion={}）：{}\n\n【AF 已应用需求变更】已创建 plan v{}；受影响节点：{}；需要重新委派的角色：{}。下游依赖节点已一并重置为 PENDING，受影响节点旧的标准版本已作废。\n请先用 af_plan 重新声明受影响节点的范围、依据、输入、依赖与验收标准（未受影响的有效契约沿用），再按新标准委派这些角色；委派前缺少标准会被拒绝。全部验收后按需 af_report_render，并在消息中说明改动点。",
            outcome.requirement_version,
            content,
            outcome.plan_version,
            outcome.affected.join("、"),
            roles
        )
    };
    if state.real.is_alive(&main) {
        send_prompt(state, &main, &prompt)
    } else {
        start_main(state, task_id, Some(&prompt))
    }
}

pub fn force_rework(state: &AppState, task_id: &str, content: Option<String>) -> Result<Value> {
    let text = content
        .filter(|s| !s.trim().is_empty())
        .or_else(|| latest_user_text(state, task_id))
        .unwrap_or_default();
    if text.trim().is_empty() {
        bail!("content is required");
    }
    let outcome = apply_requirement_plan(state, task_id, &text, &[])?;
    send_rework_prompt(state, task_id, &text, &outcome)?;
    Ok(json!({
        "planVersion": outcome.plan_version,
        "requirementVersion": outcome.requirement_version,
        "affectedNodes": outcome.affected,
        "roles": outcome.roles,
    }))
}

pub fn apply_requirement(
    state: &AppState,
    id: &ExecIdentity,
    content: &str,
    requested: &[String],
) -> Result<Value> {
    if id.role != "main" {
        bail!("af_apply_requirement is main-only");
    }
    if content.trim().is_empty() {
        bail!("content is required");
    }
    let outcome = apply_requirement_plan(state, &id.task_id, content, requested)?;
    Ok(json!({
        "planVersion": outcome.plan_version,
        "requirementVersion": outcome.requirement_version,
        "affectedNodes": outcome.affected,
        "roles": outcome.roles,
    }))
}

pub fn handle_user_message(
    state: &AppState,
    task_id: &str,
    content: &str,
    target_role: Option<&str>,
) -> Result<()> {
    let task = task_row(&state.db, task_id)?;
    if matches!(
        task["status"].as_str().unwrap_or(""),
        "STOPPED" | "STOPPING"
    ) {
        return Ok(());
    }
    let pending_checkpoint: i64 = state.db.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.checkpointId') IS NOT NULL",
            params![task_id],
            |row| row.get(0),
        )
    })?;
    if pending_checkpoint > 0 {
        return Ok(());
    }
    if let Some(role) = target_role
        .map(str::trim)
        .filter(|r| !r.is_empty() && *r != "main")
    {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id FROM executions WHERE task_id=? AND role=? AND status IN ('STARTING','ACTIVE','WAITING_USER','SUBMITTED','ACCEPTED') ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id, role],
            )
        })? {
            if let Some(exec_id) = row["id"].as_str() {
                if state.real.is_alive(exec_id) {
                    state.db.write(|tx| {
                        tx.audit(task_id, Some(exec_id), Actor::user("user"), "message.routed", json!({ "targetRole": role, "chars": content.chars().count() }))?;
                        Ok(())
                    })?;
                    return send_prompt(state, exec_id, content);
                }
                // The named agent is no longer running; the main agent takes over.
            }
        }
        // The named agent has no execution yet; let the main agent handle and route it.
    }
    let main = latest_main(state, task_id)?;
    if state.real.is_alive(&main) {
        send_prompt(state, &main, content)
    } else {
        start_main(state, task_id, Some(content))
    }
}

pub fn on_checkpoint_answer(state: &AppState, task_id: &str) -> Result<()> {
    let text = latest_user_text(state, task_id).unwrap_or_else(|| {
        task_row(&state.db, task_id)
            .ok()
            .and_then(|t| t["goal"].as_str().map(ToString::to_string))
            .unwrap_or_default()
    });
    start_main(state, task_id, Some(&text))
}

/// A live ask_user call returns the answer itself. A lost waiter needs an
/// explicit, durable continuation to the original execution, not the task goal.
pub fn resume_answered_question(
    state: &AppState,
    task_id: &str,
    request: &Value,
    answer: &Value,
) -> Result<()> {
    let _guard = state
        .real
        .decision_resume_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let execution_id = request["execution_id"].as_str().unwrap_or("");
    let exec = execution_row(&state.db, execution_id)?;
    if task_row(&state.db, task_id)?["status"] != "ACTIVE"
        || exec["task_id"] != task_id
        || exec["generation"] != request["generation"]
        || !matches!(exec["status"].as_str(), Some("ACTIVE" | "UNKNOWN"))
    {
        return Ok(());
    }
    if stop_recovery_on_stale_contract(state, task_id, &exec)? {
        return Ok(());
    }
    let request_id = request["id"].as_str().unwrap_or("");
    let delivered: bool = state.db.read(|c| c.query_row(
        "SELECT EXISTS(SELECT 1 FROM audit_events WHERE task_id=? AND type='request.answer_delivered' AND json_extract(payload,'$.requestId')=?)",
        params![task_id,request_id], |r| r.get(0)))?;
    if delivered {
        return Ok(());
    }
    if let Some(process) = state.real.get(execution_id) {
        let exited = process
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()?
            .is_some();
        if exited {
            state.real.remove_if_current(execution_id, &process);
        }
    }
    let meta: Value = serde_json::from_str(request["meta"].as_str().unwrap_or("{}"))?;
    let alive = state.real.is_alive(execution_id);
    if alive && meta["recoveryRequest"] != true {
        return Ok(());
    }
    let checkpoint = checkpoint_snapshot(state, task_id, execution_id)?;
    let reason = if meta["recoveryRequest"] == true {
        "【恢复请求已答复】仅恢复本执行及依赖它的下游，限定下一步工作和每次输出大小；复用已有证据、结论及草稿，不重新执行整项任务。"
    } else {
        "【用户问题已答复，恢复中断的等待】原 af_ask_user 调用因进程中断已结束，不要重复提问。"
    };
    let contract_line = rebuild_contract_line(state, task_id, &exec);
    let prompt = format!(
        "{}\nrequestId: {}\n问题：{}\n用户答复：{}\n{}\n按此答复继续相关工作，保留已确认结论、已验收结果和章节草稿。其他未答问题仍保留，可继续独立工作。答复不是数值证据，也不自动授予超出其内容的业务权限。\n\n{}",
        reason, request_id, request["body"].as_str().unwrap_or(""), answer, contract_line, render_checkpoint(&checkpoint,12_000));
    if alive {
        send_prompt(state, execution_id, &prompt)?;
    } else {
        spawn_execution(state, task_id, execution_id, &prompt)?;
    }
    state.db.write(|tx| {
        let meta:Value = serde_json::from_str(request["meta"].as_str().unwrap_or("{}"))?;
        if let Some(call_id) = meta["toolCallId"].as_str() {
            let completed = tx.tx.execute("UPDATE tool_calls SET state='COMPLETED',result=?,completed_at=?
                WHERE id=? AND task_id=? AND execution_id=? AND tool_name='af.ask_user' AND state='RUNNING'",
                params![json!({"requestId":request_id,"answer":answer,"status":"ANSWERED","delivery":"restart_continuation"}).to_string(),now(),call_id,task_id,execution_id])?;
            if completed > 0 {
                tx.audit(task_id,Some(execution_id),Actor::af(),"tool.completed",
                    json!({"toolCallId":call_id,"toolId":"af.ask_user","delivery":"restart_continuation","requestId":request_id}))?;
            }
        }
        tx.audit(task_id,Some(execution_id),Actor::af(),"request.answer_delivered",
            json!({"requestId":request_id,"mode":"restart_continuation"}))?;
        Ok(())
    })
}

/// Resume the answered dependency with its decision and durable work, rather
/// than replaying the original task. Other pending decisions remain pending.
pub fn resume_validation_decision(
    state: &AppState,
    task_id: &str,
    request: &Value,
    answer: &Value,
    meta: &Value,
) -> Result<()> {
    // API delivery and the supervisor may observe the same committed answer.
    // Serialize check/send/audit within this server process. A crash between
    // delivery and audit still requires the request ID in the recovery prompt.
    let _delivery_guard = state
        .real
        .decision_resume_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let task = task_row(&state.db, task_id)?;
    if matches!(task["status"].as_str(), Some("STOPPED" | "STOPPING")) {
        return Ok(());
    }
    let main = latest_main(state, task_id)?;
    let request_id = request["id"].as_str().unwrap_or("");
    let already_resumed: i64 = state.db.read(|conn| conn.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='report.decision_resumed' AND json_extract(payload,'$.requestId')=?",
        params![task_id, request_id], |row| row.get(0),
    ))?;
    if already_resumed > 0 {
        return Ok(());
    }
    let checkpoint = checkpoint_snapshot(state, task_id, &main)?;
    let prompt = format!(
        "【业务决定已答复】requestId: {}\n问题：{}\n用户决定：{}\n影响章节：{}\n问题明细：{}\n\n只修复本请求对应的问题和下游，复用已确认结论、已验收结果与章节草稿，不重新委派整项任务。其他尚未答复的请求继续保留；可以推进不依赖它们的工作。用户答复不是证据，不得据此捏造数值或跳过冻结的业务门禁。选择接受限制时只能保存受限研究结果，正式发布仍须满足原有要求。\n\n{}",
        request_id,
        request["body"].as_str().unwrap_or(""),
        answer,
        meta["affectedSections"],
        meta.get("issues").unwrap_or(&meta["issue"]),
        render_checkpoint(&checkpoint, 12_000),
    );
    // The answer can arrive before the terminated repair process's stdout
    // reader exits. Retire it now; its late exit must not remove the new one.
    if let Some(process) = state.real.get(&main) {
        let exited = process
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()?
            .is_some();
        if exited {
            state.real.remove_if_current(&main, &process);
        }
    }
    if state.real.is_alive(&main) {
        send_prompt(state, &main, &prompt)?;
    } else {
        spawn_execution(state, task_id, &main, &prompt)?;
    }
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(&main),
            Actor::af(),
            "report.decision_resumed",
            json!({
                "requestId": request_id,
                "affectedSections": meta["affectedSections"],
                "issueDigest": meta["issueDigest"],
                "mode": "local_repair",
            }),
        )?;
        Ok(())
    })
}

pub fn stop_task(state: &AppState, task_id: &str) {
    // Freeze the last visible tokens before terminating the process, including
    // runtimes whose descendants keep stdout open after the direct child exits.
    let _ = state.db.write(|tx| {
        tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE task_id=? AND stream_state='streaming'", params![task_id])?;
        Ok(())
    });
    let ids = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT id FROM executions WHERE task_id=?",
                params![task_id],
            )
        })
        .unwrap_or_default();
    for row in ids {
        if let Some(id) = row["id"].as_str() {
            if let Some(process) = state.real.remove(id) {
                if let Ok(mut child) = process.child.lock() {
                    #[cfg(unix)]
                    {
                        let _ = Command::new("/bin/kill")
                            .args(["-KILL", "--", &format!("-{}", child.id())])
                            .stdout(Stdio::null()).stderr(Stdio::null()).status();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal tool API
// ---------------------------------------------------------------------------

fn denied_tool(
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
fn main_coordination_tool(tool: &str) -> bool {
    matches!(tool, "af.plan" | "af.plan_update" | "af.delegate" | "af.update_assignment"
        | "af.recover_execution" | "af.review_result" | "af.deliver" | "af.context_read"
        | "af.ask_user" | "af.progress" | "af.material_list" | "af.material_read"
        | "af.knowledge_read" | "af.skill_read" | "af.progress_snapshot"
        | "af.apply_requirement" | "af.archive_report")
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
    let execution = execution_row(&state.db, &identity.execution_id)?;
    let mut allowed: Vec<String> = execution["allowed_tools"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    if identity.role == "main" && !is_builder {
        for extra in ["af.progress_snapshot", "af.apply_requirement"] {
            if !allowed.iter().any(|t| t == extra) {
                allowed.push(extra.to_string());
            }
        }
    }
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
    let business_tools = [
        "af.web_search",
        "af.web_fetch",
        "af.finding_commit",
        "af.calculate",
        "af.submit_result",
        "af.deliver_self",
        "af.material_read",
        "af.table_parse",
        "af.report_render",
    ];
    let late_write_tools = [
        "af.web_search",
        "af.web_fetch",
        "af.finding_commit",
        "af.calculate",
        "af.material_read",
        "af.table_parse",
    ];
    if let Some(stage) = &stage {
        if (stage["status"].as_str() == Some("active")
            || stage["status"].as_str() == Some("invalidated"))
            && business_tools.contains(&tool_id.as_str())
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
        | "review_result" | "deliver" | "report_render" => {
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

    match &result {
        Ok(value) => {
            let _ = state.db.write(|tx| {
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
                    params![value.to_string(), now(), call_row],
                )?;
                tx.audit(&identity.task_id, Some(&identity.execution_id), Actor::agent(&identity.execution_id, &identity.role), "tool.completed", json!({ "toolCallId": call_row, "toolId": tool_id, "preview": value.to_string().chars().take(500).collect::<String>() }))?;
                Ok(())
            });
        }
        Err(err) => {
            let text = err.to_string();
            let _ = state.db.write(|tx| {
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
            });
        }
    }
    if tool_id == "af.deliver" {
        if let Err(error) = &result {
            if convergence::record_delivery_failure(state, &identity, &error.to_string()).unwrap_or(false) {
                if let Some(process) = state.real.remove(&identity.execution_id) {
                    if let Ok(mut child) = process.child.lock() { let _ = child.kill(); }
                }
            }
        }
    }
    // A business tool may have started before the stage became active (another
    // module finished concurrently) and only now returned. Any actual write
    // invalidates the stage; rejected attempts never reach this branch.
    if result.is_ok() && late_write_tools.contains(&tool_id.as_str()) {
        let _ = refresh_assembly_stage(state, &identity.task_id);
        let _ = invalidate_assembly_stage(state, &identity.task_id, "late_business_write");
    }
    result.map_err(ApiError::from)
}

fn builder_only(state: &AppState, id: &ExecIdentity) -> Result<()> {
    let task = task_row(&state.db, &id.task_id)?;
    if task["kind"].as_str() != Some(crate::scenario::service::BUILDER_TASK_KIND) {
        bail!("该工具只对场景维护执行开放");
    }
    Ok(())
}

fn latest_builder_draft(state: &AppState) -> Result<Value> {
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

fn tool_scenario_read(state: &AppState, id: &ExecIdentity) -> Result<Value> {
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

fn tool_scenario_source_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

fn tool_scenario_propose(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

fn tool_scenario_validate(state: &AppState, args: &Value) -> Result<Value> {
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

fn tool_scenario_diff(state: &AppState, args: &Value) -> Result<Value> {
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

fn tool_scenario_apply(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

fn tool_extension_bind(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

fn tool_skill_read(state: &AppState, args: &Value) -> Result<Value> {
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

fn knowledge_visible(entry: &crate::scenario::schema::KnowledgeDef, role: &str) -> bool {
    if entry.roles.is_empty() {
        return true;
    }
    entry
        .roles
        .iter()
        .any(|r| r == "all" || r == role || (role == "main" && r == "main"))
}

fn knowledge_priority(kind: &str) -> u8 {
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

fn json_schema_validate_basic(schema: &Value, args: &Value) -> Result<()> {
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

fn tool_plugin_call(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

fn takeover_execution_row(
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
fn validate_takeover_record(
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
fn validate_takeover_claims(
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

fn tool_plan(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_plan is main-only");
    }
    let nodes = args["nodes"].as_array().cloned().unwrap_or_default();
    if nodes.is_empty() {
        bail!("nodes required");
    }
    // Validate the graph before persisting anything: duplicate ids, unknown or
    // self dependencies and cycles would otherwise surface only at delegation.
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
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let requirement = state.db.requirement_version(&id.task_id)?;
    let mut specs = Vec::new();
    for node in &nodes {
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
    // non-module/lightweight shape and is handled by the delivery gate later;
    // an all-null plan with delegated business nodes has lost its modules.
    let has_module = specs.iter().any(|spec| spec.module_id.is_some());
    let has_delegated_required = specs.iter().any(|spec| {
        spec.basis["deliveryRequired"].as_bool().unwrap_or(true) && spec.assignee != "main"
    });
    if module_flow && args["deliveryScope"] != "focused" && effective.build_report.is_some() && (has_module || has_delegated_required) {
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
    // Full-report obligations must have an explicit owner before work starts.
    // One node currently binds one module; prose mentioning another chapter
    // must never silently substitute for its frozen standards.
    let delivery_scope = args["deliveryScope"].as_str().unwrap_or("full");
    if !matches!(delivery_scope, "full" | "focused") {
        bail!("deliveryScope 必须是 full 或 focused");
    }
    let scope_reason = args["scopeReason"].as_str().unwrap_or("").trim();
    if delivery_scope == "focused" && scope_reason.is_empty() {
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
                let dep_node = module_nodes.get(dep_module).ok_or_else(|| {
                    anyhow!(
                        "模块 {} 依赖模块 {}，但计划中没有承担该模块的节点",
                        module_id,
                        dep_module
                    )
                })?;
                if !declared.contains(dep_node) {
                    bail!(
                        "节点 {} 必须声明对模块 {} 的依赖（节点 {}），不能省略冻结模块依赖",
                        spec.node_id,
                        dep_module,
                        dep_node
                    );
                }
            }
        }
    }
    // Preserve completion (and live execution links) for nodes whose contract
    // content did not change. Re-submitting the whole DAG must not silently
    // reset unrelated finished modules to PENDING.
    let (previous_specs, previous_nodes) = {
        let conn = state.db.read_conn();
        let previous_version = crate::task_contract::current_plan_version(&conn, &id.task_id);
        if previous_version <= 0 {
            (
                std::collections::BTreeMap::new(),
                std::collections::BTreeMap::new(),
            )
        } else {
            let specs = get_all_json(
                &conn,
                "SELECT * FROM task_specs WHERE task_id=? AND plan_version=?",
                params![id.task_id, previous_version],
            )?;
            let mut contracts = std::collections::BTreeMap::new();
            for spec in specs {
                let parsed = crate::task_contract::spec_from_row_public(&spec)?;
                contracts.insert(parsed.node_id.clone(), parsed);
            }
            let nodes = get_all_json(
                &conn,
                "SELECT node_id,status,execution_id FROM plan_nodes WHERE task_id=? AND plan_version=?",
                params![id.task_id, previous_version],
            )?;
            let mut by_node = std::collections::BTreeMap::new();
            for node in nodes {
                by_node.insert(
                    node["node_id"].as_str().unwrap_or("").to_string(),
                    (
                        node["status"].as_str().unwrap_or("").to_string(),
                        node["execution_id"].as_str().map(str::to_string),
                    ),
                );
            }
            (contracts, by_node)
        }
    };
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
            let carried = unchanged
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

fn dependency_blocker(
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
fn current_spec(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<crate::task_contract::TaskSpec>> {
    crate::task_contract::load_spec(conn, task_id, node_id)
}

/// A result or execution may only proceed while its bound contract content is
/// still the one the current plan holds for that node. Historical contracts are
/// kept for audit, not as a way to satisfy a newer plan.
fn require_current_contract(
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

fn result_dependency_refs(row: &Value) -> Vec<Value> {
    row["dependency_refs"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default()
}

fn result_finding_refs(row: &Value) -> Vec<String> {
    row["finding_refs"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .unwrap_or_default()
}

fn current_node_status(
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
fn verified_dependencies(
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
fn candidate_render_claims(candidate: &Value) -> Vec<Value> {
    candidate["findings"].as_array().into_iter().flatten().flat_map(|finding| {
        finding["claims"].as_array().into_iter().flatten().map(|claim| {
            let mut claim = claim.clone();
            claim["_reportFindingId"] = finding["id"].clone();
            claim
        }).collect::<Vec<_>>()
    }).collect()
}

fn result_dependencies_valid(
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

fn valid_result_for_node_guard(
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
fn valid_result_for_node(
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
fn require_current_execution(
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
fn resolve_content_claims(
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
fn rule_constant_claims(state: &AppState, task_id: &str) -> Vec<Value> {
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
fn verify_response_deliverables(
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
fn verify_module_artifacts(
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
fn has_real_deliverable(content: &Value) -> bool {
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

fn verify_content_numbers(
    state: &AppState,
    task_id: &str,
    content: &Value,
    claims: &[Value],
) -> Result<()> {
    if crate::delivery::module_markdown(content).contains("{{table:") {
        bail!("正文存在无法解析的 table 占位符，请提供对应 tables[].id 和表格内容");
    }
    crate::delivery::validate_allowed_literals(content, &[])?;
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
    let offending = crate::delivery::conflicting_numbers(content, &numeric_claims, &[]);
    if !offending.is_empty() {
        bail!(
            "模块正文/表格包含未经确认的数字：{}。请引用已确认 claim 的值，或把确有出处的日期/时间/编号加入 content.allowedLiterals（对象示例：{{\"type\":\"time\",\"value\":\"16:00\",\"source\":\"记录时间列\"}}）",
            offending.join("、")
        );
    }
    Ok(())
}

/// Re-check the dependency versions a submission was based on. An accepted
/// review must not silently point at an upstream result that was reworked or
/// replaced since submission.
fn verify_dependency_refs(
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

fn tool_plan_update(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_plan_update is main-only");
    }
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

fn tool_delegate(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_delegate is main-only");
    }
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

fn tool_context_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let mut payload = context_read_payload(state, id, args)?;
    if args["section"].is_null() {
        payload["coordinationRequests"] = json!(coordination_requests(state, id)?);
    }
    // Diagnostic pages already have a bounded, immutable paging protocol.
    if args["section"] == "report_validation" {
        return Ok(payload);
    }
    page_context_payload(payload, args)
}

fn context_read_payload(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let task_id = &id.task_id;
    if args["section"] == "submission_draft" {
        let draft = crate::dispatch::submission_draft(&state.db.read_conn(), task_id, &id.execution_id)?;
        return Ok(json!({"submissionDraft":draft.map(|mut row| {
            row["submission"] = serde_json::from_str(row["args"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
            row.as_object_mut().unwrap().remove("args");
            row
        }),"note":"提交失败的原始草稿，尚未验收；核对当前引用后重新提交"}));
    }
    if args["section"] == "coordination" {
        return Ok(json!({"requests":coordination_requests(state,id)?}));
    }

    // Progressive disclosure with paging: the answer is always small enough for
    // the model window, and `nextOffset` guarantees nothing is silently lost.
    if let Some(finding_id) = args["findingId"].as_str().or(args["key"].as_str()) {
        return context_read_finding(state, task_id, finding_id, args);
    }
    if let Some(result_id) = args["resultId"].as_str() {
        return context_read_result(state, task_id, result_id);
    }

    // A selector alone is a targeted index, never an unfiltered findings dump.
    // Keep conflicting candidates visible with their owning finding IDs so the
    // model can verify identity and revise bindings without altering history.
    if let Some(selector) = args["claimSelector"].as_str() {
        if args.get("inputPath").is_some() {
            bail!("展开计算链 inputPath 必须同时指定 findingId 或 key");
        }
        let rows=state.db.read(|c|get_all_json(c,&format!("SELECT id,key,title,state,execution_id,claims,{FINDING_SUPERSEDED_BY_SQL} AS superseded_by_finding_id FROM findings WHERE task_id=? ORDER BY created_at,rowid"),params![task_id]))?;
        let role = args["role"].as_str();
        let mut matches = Vec::new();
        for row in rows {
            if let Some(role) = role {
                let owner: Option<String> = state.db.read(|c| {
                    c.query_row(
                        "SELECT role FROM executions WHERE id=?",
                        params![row["execution_id"].as_str().unwrap_or("")],
                        |r| r.get(0),
                    )
                    .optional()
                })?;
                if owner.as_deref() != Some(role) {
                    continue;
                }
            }
            let claims = crate::report::claims(&[&row]);
            for claim in claims
                .iter()
                .filter(|c| crate::report::claim_matches(selector, c))
            {
                matches.push(json!({"findingId":row["id"],"key":row["key"],"title":row["title"],"state":row["state"],"supersededByFindingId":row["superseded_by_finding_id"],"claim":claim_summary(claim)}));
            }
        }
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = (args["limit"].as_u64().unwrap_or(10) as usize).clamp(1, 30);
        return Ok(
            json!({"claimSelector":selector,"total":matches.len(),"matches":matches.iter().skip(offset).take(limit).collect::<Vec<_>>(),"nextOffset":if offset+limit<matches.len(){Some(offset+limit)}else{None},"hint":"候选不自动合并。核查主体/期间/口径后，stage=true 且章节 replaceFindingIds=true 可替换绑定；展开计算链需 findingId+claimSelector。"}),
        );
    }

    let section = args["section"].as_str().unwrap_or("overview");
    if section == "assignment" {
        let checkpoint = checkpoint_snapshot(state, task_id, &id.execution_id)?;
        return Ok(json!({"goal":checkpoint["assignmentGoal"],
            "updates":checkpoint["assignmentUpdates"],"rework":checkpoint["rework"],
            "hint":"补充要求最新在前；用 resultId 回读各轮完整结果与审核意见，提交前落实所有未通过项。"}));
    }
    if section == "report_validation" {
        return report_validation::read_diagnostics(state, task_id, args);
    }
    if section == "published_report" {
        let report=state.db.read(|c|get_json(c,"SELECT id,version,meta FROM artifact_versions WHERE task_id=? AND kind='report' ORDER BY version DESC LIMIT 1",params![task_id]))?.ok_or_else(||anyhow!("尚无已发布报告"))?;
        let meta: Value = serde_json::from_str(report["meta"].as_str().unwrap_or("{}"))?;
        let source = meta.get("sourceSections").unwrap_or(&meta["sections"]);
        if let Some(key) = args["reportSection"].as_str() {
            let selected = source
                .as_array()
                .into_iter()
                .flatten()
                .find(|s| s["key"] == key)
                .ok_or_else(|| anyhow!("报告没有章节 {}", key))?;
            let content = selected.to_string();
            let offset = args["offset"].as_u64().unwrap_or(0) as usize;
            let limit = (args["limit"].as_u64().unwrap_or(6000) as usize).clamp(100, 12000);
            return Ok(
                json!({"artifactVersionId":report["id"],"sectionKey":key,"content":content.chars().skip(offset).take(limit).collect::<String>(),"nextOffset":if offset+limit<content.chars().count(){Some(offset+limit)}else{None},"editableSource":meta.get("sourceSections").is_some()}),
            );
        }
        return Ok(
            json!({"artifactVersionId":report["id"],"version":report["version"],"editableSource":meta.get("sourceSections").is_some(),"sections":source.as_array().into_iter().flatten().map(|s|json!({"key":s["key"],"chars":s.to_string().chars().count()})).collect::<Vec<_>>(),"hint":"修订先 stage=true、sections=[]、restorePublishedVersionId=artifactVersionId 恢复完整原稿；已有草稿保留。再按章读取 report_drafts 并 bodyEdits 局部修改，不抄写长章；仍须完整预检。"}),
        );
    }
    if section == "report_drafts" {
        let task = task_row(&state.db, task_id)?;
        let rows=state.db.read(|c|get_all_json(c,"SELECT section_key,content,updated_at FROM report_section_drafts WHERE task_id=? AND requirement_version=? ORDER BY section_key",params![task_id,task["requirement_version"].as_i64().unwrap_or(1)]))?;
        if let Some(query) = args.get("textSearch") {
            let query = query
                .as_str()
                .filter(|q| !q.is_empty())
                .ok_or_else(|| anyhow!("textSearch 必须是非空原文"))?;
            if let Some(key) = args["reportSection"].as_str() {
                if !rows.iter().any(|r| r["section_key"] == key) {
                    bail!("章节 {} 尚无已保存片段，不能将其视为正文零命中", key);
                }
            }
            let mut matches = Vec::new();
            for row in rows.iter().filter(|r| {
                args["reportSection"]
                    .as_str()
                    .is_none_or(|key| r["section_key"] == key)
            }) {
                let source: Value = serde_json::from_str(row["content"].as_str().unwrap_or(""))?;
                let body = crate::report::compile_tables(&source)?;
                for (line, text) in body.lines().enumerate() {
                    for (start, _) in text.match_indices(query) {
                        let before: String = text[..start]
                            .chars()
                            .rev()
                            .take(80)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        let after: String = text[start + query.len()..].chars().take(80).collect();
                        matches.push(json!({"sectionKey":row["section_key"],"line":line+1,
                            "excerpt":format!("{before}{query}{after}"),"updatedAt":row["updated_at"]}));
                    }
                }
            }
            let offset = args["offset"].as_u64().unwrap_or(0) as usize;
            let limit = (args["limit"].as_u64().unwrap_or(10) as usize).clamp(1, 30);
            let returned: Vec<_> = matches.iter().skip(offset).take(limit).collect();
            let next = offset.saturating_add(returned.len());
            return Ok(
                json!({"textSearch":query,"reportSection":args["reportSection"],"total":matches.len(),
                "matches":returned,"nextOffset":if next<matches.len(){Some(next)}else{None},"readOnly":true,
                "scope":"草稿正文及编译表格的原文精确搜索，不包含评估与图注，claim仍为占位符；命中ID内部数字不等于正文事实数字。零命中不修改草稿。禁止用bodyEdits或替换成X来探测文本是否存在。"}),
            );
        }
        if let Some(key) = args["reportSection"].as_str() {
            let row = rows
                .iter()
                .find(|r| r["section_key"] == key)
                .ok_or_else(|| anyhow!("章节 {} 尚无已保存片段", key))?;
            let content = row["content"].as_str().unwrap_or("");
            let offset = args["offset"].as_u64().unwrap_or(0) as usize;
            let limit = (args["limit"].as_u64().unwrap_or(6000) as usize).clamp(100, 12000);
            let total = content.chars().count();
            return Ok(
                json!({"sectionKey":key,"content":content.chars().skip(offset).take(limit).collect::<String>(),"offset":offset,"nextOffset":if offset+limit<total{Some(offset+limit)}else{None},"validated":false}),
            );
        }
        return Ok(
            json!({"sections":rows.iter().map(|r|json!({"key":r["section_key"],"chars":r["content"].as_str().unwrap_or("").chars().count(),"updatedAt":r["updated_at"]})).collect::<Vec<_>>(),"hint":"reportSection 指定章节，offset/limit 按字符分页；片段不是已发布报告。section=obligations 加 reportSection 按章读取义务与评估字段。"}),
        );
    }
    if section == "obligations" {
        let effective = state
            .scenarios
            .for_task(task_id)
            .map_err(|e| anyhow!(e.message))?
            .ok_or_else(|| anyhow!("task scenario missing"))?;
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = (args["limit"].as_u64().unwrap_or(15) as usize).clamp(1, 30);
        let role = args["role"].as_str();
        let report_section = args["reportSection"].as_str();
        if let Some(key) = report_section {
            if !effective.delivery.sections.iter().any(|s| s.key == key) {
                bail!("未知报告章节 {}", key);
            }
        }
        let items: Vec<_> = effective
            .delivery
            .obligations
            .iter()
            .filter(|o| role.is_none_or(|r| o.owner == r))
            .filter(|o| report_section.is_none_or(|key| o.section == key))
            .collect();
        return Ok(
            json!({"revisionId":effective.revision_id,"reportSection":report_section,"total":items.len(),"items":items.iter().skip(offset).take(limit).collect::<Vec<_>>(),"nextOffset":if offset.saturating_add(limit)<items.len(){Some(offset+limit)}else{None},"hint":"逐项取证/计算，knowledgeRefs 用于 finding citations；主Agent在对应章节 assessments 登记结果，发布前 assessOnly=true 核对。reportSection 按章过滤，offset/limit 对过滤后的清单分页。"}),
        );
    }
    let role = args["role"].as_str().filter(|r| !r.trim().is_empty());
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let limit = (args["limit"].as_u64().unwrap_or(25) as usize).clamp(1, 60);
    let budget = 12_000usize;

    let mut counts = serde_json::Map::new();
    let mut out = serde_json::Map::new();
    out.insert("section".into(), json!(section));

    // counts are cheap and let the caller decide what to page through next
    for (key, sql, binds_two) in [
        ("facts", "SELECT COUNT(*) FROM context_entries WHERE task_id=?", false),
        ("materials", "SELECT COUNT(*) FROM artifacts WHERE task_id=? AND kind='material'", false),
        ("results", "SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state IN ('ACCEPTED','VERIFIED')", false),
        ("findings", "SELECT COUNT(*) FROM findings WHERE task_id=? AND state='CONFIRMED'", false),
        (
            "plan",
            "SELECT COUNT(*) FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            true,
        ),
    ] {
        let n: i64 = if binds_two {
            state
                .db
                .read(|c| c.query_row(sql, params![task_id, task_id], |row| row.get(0)))
                .unwrap_or(0)
        } else {
            state
                .db
                .read(|c| c.query_row(sql, params![task_id], |row| row.get(0)))
                .unwrap_or(0)
        };
        counts.insert(key.into(), json!(n));
    }
    out.insert("counts".into(), Value::Object(counts.clone()));

    let roles: Vec<Value> = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT e.role AS role, COUNT(*) AS n FROM findings f
                   JOIN executions e ON e.id = f.execution_id
                  WHERE f.task_id=? AND f.state='CONFIRMED' GROUP BY e.role ORDER BY n DESC",
                params![task_id],
            )
        })
        .unwrap_or_default();
    out.insert("findingsByRole".into(), json!(roles));

    let with_role = |sql: &str| -> String {
        match role {
            Some(r) => format!(
                "{sql} AND execution_id IN (SELECT id FROM executions WHERE task_id='{}' AND role='{}')",
                task_id.replace('\'', "''"),
                r.replace('\'', "''")
            ),
            None => sql.to_string(),
        }
    };

    let want_findings = section == "overview" || section == "findings";
    let want_results = section == "overview" || section == "results";
    let want_materials = section == "overview" || section == "materials";
    let want_facts = section == "overview" || section == "facts";
    let want_plan = section == "overview" || section == "plan";

    let mut used = 0usize;
    let take = |items: Vec<Value>, used: &mut usize| -> Vec<Value> {
        let mut page = Vec::new();
        for item in items {
            let size = serde_json::to_string(&item).map(|s| s.len()).unwrap_or(0);
            if *used + size > budget && !page.is_empty() {
                break;
            }
            *used += size;
            page.push(item);
        }
        page
    };

    if want_facts {
        let facts = state.db.read(|c| {
            get_all_json(c, "SELECT key,value,version FROM context_entries WHERE task_id=? ORDER BY key,version DESC", params![task_id])
        })?;
        let page = take(
            facts.iter().skip(offset).take(limit).cloned().collect(),
            &mut used,
        );
        out.insert(
            "factsPage".into(),
            context_index_page(offset, page.len(), facts.len()),
        );
        out.insert("facts".into(), json!(page));
    }
    if want_plan {
        let plan = state.db.read(|c| {
            get_all_json(c, "SELECT node_id,title,assignee,status,deps FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY rowid", params![task_id, task_id])
        })?;
        let page = take(
            plan.iter().skip(offset).take(limit).cloned().collect(),
            &mut used,
        );
        out.insert(
            "planPage".into(),
            context_index_page(offset, page.len(), plan.len()),
        );
        out.insert("plan".into(), json!(page));
    }
    if want_materials {
        let all = materials::list_materials(&state.db, task_id)?;
        let materials: Vec<Value> = all.iter().cloned()
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|m| json!({ "id": m["id"], "name": m["name"], "state": m["state"], "chars": m["chars"] }))
            .collect();
        let page = take(materials, &mut used);
        out.insert(
            "materialsPage".into(),
            context_index_page(offset, page.len(), all.len()),
        );
        out.insert("materials".into(), json!(page));
    }
    if want_results {
        let sql = with_role("SELECT id, execution_id, plan_node_id, version, delivery_mode, review_state, summary, unresolved FROM execution_results WHERE task_id=? AND review_state IN ('ACCEPTED','VERIFIED')");
        let rows = state.db.read(|c| {
            get_all_json(
                c,
                &format!("{sql} ORDER BY created_at LIMIT {limit} OFFSET {offset}"),
                params![task_id],
            )
        })?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                let unresolved = r["unresolved"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                    .map(|v| v.len())
                    .unwrap_or(0);
                json!({
                    "id": r["id"],
                    "executionId": r["execution_id"],
                    "nodeId": r["plan_node_id"],
                    "version": r["version"],
                    "deliveryMode": r["delivery_mode"],
                    "reviewState": r["review_state"],
                    "summary": clip_text(r["summary"].as_str().unwrap_or(""), 300),
                    "unresolvedCount": unresolved,
                })
            })
            .collect();
        let total = state.db.read(|c| c.query_row(
            &with_role("SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state IN ('ACCEPTED','VERIFIED')"),
            params![task_id], |r| r.get::<_, i64>(0)))? as usize;
        let page = take(items, &mut used);
        out.insert(
            "resultsPage".into(),
            context_index_page(offset, page.len(), total),
        );
        out.insert("results".into(), json!(page));
    }
    if want_findings {
        let base = with_role(&format!("SELECT id, key, title, statement, state, execution_id, evidence_refs, claims, verdicts,{FINDING_SUPERSEDED_BY_SQL} AS superseded_by_finding_id FROM findings WHERE task_id=? AND state='CONFIRMED'"));
        let effective_limit = if section == "overview" { 10 } else { limit };
        let rows = state.db.read(|c| {
            get_all_json(
                c,
                &format!("{base} ORDER BY created_at,rowid LIMIT {effective_limit} OFFSET {offset}"),
                params![task_id],
            )
        })?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|f| {
                let evidence_count = f["evidence_refs"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                    .map(|v| v.len())
                    .unwrap_or(0);
                let claims: Vec<Value> = f["claims"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                    .map(|claims| {
                        claims
                            .iter()
                            .map(|c| {
                                json!({
                                    "metric": c["metric"],
                                    "value": c["value"],
                                    "unit": c["unit"],
                                    "period": c["period"],
                                    "entity": c["entity"],
                                    "scope": c["scope"],
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let (pass, fail, unknown) = verdict_counts(f["verdicts"].as_str().unwrap_or("[]"));
                json!({
                    "id": f["id"],
                    "key": f["key"],
                    "title": f["title"],
                    "statement": clip_text(f["statement"].as_str().unwrap_or(""), 300),
                    "state": f["state"],
                    "supersededByFindingId": f["superseded_by_finding_id"],
                    "executionId": f["execution_id"],
                    "evidenceCount": evidence_count,
                    "claims": claims,
                    "verdicts": { "pass": pass, "fail": fail, "notEvaluable": unknown },
                })
            })
            .collect();
        let total = state.db.read(|c| {
            c.query_row(
                &with_role("SELECT COUNT(*) FROM findings WHERE task_id=? AND state='CONFIRMED'"),
                params![task_id],
                |r| r.get::<_, i64>(0),
            )
        })? as usize;
        let kept = take(items, &mut used);
        let consumed = kept.len();
        out.insert("findings".into(), json!(kept));
        let next = offset + consumed;
        out.insert(
            "findingsPage".into(),
            json!({
                "offset": offset,
                "limit": effective_limit,
                "returned": consumed,
                "total": total,
                "nextOffset": if next < total && consumed > 0 { json!(next) } else { Value::Null },
            }),
        );
    }

    out.insert(
        "next".into(),
        json!("索引按需分页：section=findings|results|materials|facts|plan 可单独翻页（offset/limit，可按 role 过滤）；单条结论详情用 findingId 或 key；单个子结果详情用 resultId。"),
    );
    Ok(Value::Object(out))
}

fn context_index_page(offset: usize, returned: usize, total: usize) -> Value {
    let next = offset.saturating_add(returned);
    json!({"offset":offset,"returned":returned,"total":total,
        "nextOffset":if returned>0 && next<total {Some(next)} else {None}})
}

fn verdict_counts(raw: &str) -> (usize, usize, usize) {
    let mut pass = 0;
    let mut fail = 0;
    let mut unknown = 0;
    if let Ok(list) = serde_json::from_str::<Vec<Value>>(raw) {
        for verdict in list {
            match verdict["verdict"].as_str().unwrap_or("") {
                "pass" => pass += 1,
                "fail" => fail += 1,
                _ => unknown += 1,
            }
        }
    }
    (pass, fail, unknown)
}

// Keep historical findings visible for audit while exposing the same key
// supersession used by the submission gate. CONFIRMED alone is not reusable.
const FINDING_SUPERSEDED_BY_SQL: &str = "(SELECT newer.id FROM findings newer
    WHERE newer.task_id=findings.task_id AND newer.key=findings.key
      AND newer.state='CONFIRMED'
      AND (newer.created_at>findings.created_at
           OR (newer.created_at=findings.created_at AND newer.rowid>findings.rowid))
    ORDER BY newer.created_at DESC,newer.rowid DESC LIMIT 1)";

fn context_read_finding(
    state: &AppState,
    task_id: &str,
    id_or_key: &str,
    args: &Value,
) -> Result<Value> {
    let row = state.db.read(|c| {
        get_json(
            c,
            &format!("SELECT *,{FINDING_SUPERSEDED_BY_SQL} AS superseded_by_finding_id
                FROM findings WHERE task_id=? AND (id=? OR key=?)
                ORDER BY (id=?) DESC,(state='CONFIRMED') DESC,created_at DESC,rowid DESC LIMIT 1"),
            params![task_id, id_or_key, id_or_key, id_or_key],
        )
    })?;
    let Some(finding) = row else {
        bail!("找不到结论 {id_or_key}（可先用 af_context_read 查看索引里的 findingId / key）");
    };
    if let Some(selector) = args["claimSelector"].as_str() {
        let claims = crate::report::claims(&[&finding]);
        let mut claim = crate::report::resolve_claim(selector, &claims)?;
        for variable in args["inputPath"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            claim = claim["derivation"]["inputs"]
                .get(variable)
                .ok_or_else(|| anyhow!("计算链中没有输入 {}", variable))?;
        }
        return Ok(
            json!({"findingId":finding["id"],"supersededByFindingId":finding["superseded_by_finding_id"],"claim":claim_summary(claim),"inputs":claim["derivation"]["inputs"].as_object().map(|o|o.iter().map(|(k,v)|(k.clone(),claim_summary(v))).collect::<serde_json::Map<_,_>>()),"hint":"inputPath 按公式变量逐层展开；原始证据与完整计算链未省略或修改"}),
        );
    }
    let evidence_ids: Vec<String> = finding["evidence_refs"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let mut evidence = Vec::new();
    for evidence_id in evidence_ids.iter().take(12) {
        if let Some(ev) = state
            .db
            .read(|c| get_json(c, "SELECT * FROM evidence WHERE id=?", params![evidence_id]))?
        {
            let material = state.db.read(|c| {
                get_json(
                    c,
                    "SELECT name, meta FROM artifact_versions WHERE id=?",
                    params![ev["material_version_id"].as_str().unwrap_or("")],
                )
            })?;
            let meta = material
                .as_ref()
                .and_then(|m| m["meta"].as_str())
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!({}));
            evidence.push(json!({
                "evidenceId": ev["id"],
                "authority": ev["authority"],
                "materialName": material.as_ref().and_then(|m| m["name"].as_str()).unwrap_or(""),
                "sourceUrl": meta["url"],
                "locator": ev.get("locator").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
                "quote": clip_text(ev["quote"].as_str().unwrap_or(""), 500),
            }));
        }
    }
    Ok(json!({
        "finding": {
            "id": finding["id"],
            "key": finding["key"],
            "title": finding["title"],
            "statement": finding["statement"],
            "state": finding["state"],
            "supersededByFindingId": finding["superseded_by_finding_id"],
            "executionId": finding["execution_id"],
            "claims": serde_json::from_str::<Vec<Value>>(finding["claims"].as_str().unwrap_or("[]"))?.iter().map(claim_summary).collect::<Vec<_>>(),
            "verdicts": serde_json::from_str::<Vec<Value>>(finding["verdicts"].as_str().unwrap_or("[]"))?.into_iter().filter(|v|v["verdict"]!="not_applicable").collect::<Vec<_>>(),
            "citations": finding.get("citations").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
            "evaluationId": finding["evaluation_id"],
        },
        "evidence": evidence,
    }))
}

fn context_read_result(state: &AppState, task_id: &str, result_id: &str) -> Result<Value> {
    let row = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM execution_results WHERE task_id=? AND id=? LIMIT 1",
            params![task_id, result_id],
        )
    })?;
    let Some(result) = row else {
        bail!("找不到模块结果 {result_id}");
    };
    let findings = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, key, title, statement, state FROM findings WHERE task_id=? AND result_id=? ORDER BY created_at",
            params![task_id, result_id],
        )
    })?;
    let review = state.db.read(|c| {
        get_json(
            c,
            "SELECT decision, standard_digest, standard_reviews, rework_items, feedback, created_at, result_version, contract_id, module_id, candidate_digest, candidate_schema, review_scope, binding_source, revision_reason, previous_review_id FROM result_reviews WHERE result_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![result_id],
        )
    })?;
    let (current_applicable, not_applicable_reason) = {
        let conn = state.db.read_conn();
        result_applicability(&conn, task_id, result_id)
            .unwrap_or((false, Some("无法判定当前适用性".into())))
    };
    let parse = |value: &Value| -> Value {
        value
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_else(|| json!([]))
    };
    let review_view = review.map(|r| {
        json!({
            "decision": r["decision"],
            "standardDigest": r["standard_digest"],
            "standardReviews": parse(&r["standard_reviews"]),
            "reworkItems": parse(&r["rework_items"]),
            "feedback": r["feedback"],
            "createdAt": r["created_at"],
            "resultVersion": r["result_version"],
            "contractId": r["contract_id"],
            "moduleId": r["module_id"],
            "candidateDigest": r["candidate_digest"],
            "candidateSchema": r["candidate_schema"],
            "reviewScope": r["review_scope"],
            "bindingSource": r["binding_source"],
            "revisionReason": r["revision_reason"],
            "previousReviewId": r["previous_review_id"],
        })
    });
    Ok(json!({
        "result": {
            "id": result["id"],
            "executionId": result["execution_id"],
            "reviewState": result["review_state"],
            "deliveryMode": result["delivery_mode"],
            "standardDigest": result["standard_digest"],
            "contractId": result["task_contract_id"],
            "planNodeId": result["plan_node_id"],
            "findingRefs": parse(&result["finding_refs"]),
            "standardResponses": parse(&result["standard_responses"]),
            "dependencyRefs": parse(&result["dependency_refs"]),
            "version": result["version"],
            "content": parse(&result["content"]),
            "frozen": parse(&result["frozen"]),
            "semanticReview": parse(&result["frozen"])["candidate"]["semanticReview"],
            "numericObservation": parse(&result["frozen"])["candidate"]["numericObservation"],
            "revisionOf": result["revision_of"],
            "revisionReason": result["revision_reason"],
            "previousReviewId": result["previous_review_id"],
            "candidateDigest": result["candidate_digest"],
            "candidateSchema": result["candidate_schema"],
            "bindingSource": result["binding_source"],
            "currentApplicable": current_applicable,
            "notApplicableReason": not_applicable_reason,
            "supersededBy": result["superseded_by"],
            "summary": result["summary"],
            "unresolved": result.get("unresolved").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
            "artifactRefs": result.get("artifact_refs").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
            "review": review_view,
        },
        "findings": findings.into_iter().map(|f| json!({
            "id": f["id"],
            "key": f["key"],
            "title": f["title"],
            "statement": clip_text(f["statement"].as_str().unwrap_or(""), 300),
            "state": f["state"],
        })).collect::<Vec<_>>(),
    }))
}

/// Oversized context is readable in full, including a single large finding or
/// calculation chain. Character paging never pretends clipped JSON is data.
fn page_context_payload(payload: Value, args: &Value) -> Result<Value> {
    let text = serde_json::to_string(&payload)?;
    let total = text.chars().count();
    let digest = crate::scenario::digest_text(&text);
    if let Some(expected) = args["contentDigest"].as_str() {
        if expected != digest {
            bail!("上下文读取结果已变化，不能拼接不同版本；请从 contentOffset=0 重新读取，不要重做已有计算");
        }
    }
    let budget = if args["section"].is_null() || args["section"] == "overview" {
        24_000
    } else {
        16_000
    };
    if total <= budget && args.get("contentOffset").is_none() {
        return Ok(payload);
    }
    let offset = (args["contentOffset"].as_u64().unwrap_or(0) as usize).min(total);
    let limit = (args["contentLimit"].as_u64().unwrap_or(8000) as usize).clamp(1, 8000);
    let content: String = text.chars().skip(offset).take(limit).collect();
    let returned = content.chars().count();
    let next = offset + returned;
    let mut read = args.clone();
    read["contentOffset"] = json!(next);
    read["contentLimit"] = json!(limit);
    read["contentDigest"] = json!(digest);
    Ok(json!({"content":content,"encoding":"json","contentPage":{
        "offset":offset,"returned":returned,"totalChars":total,"digest":digest,
        "nextOffset":if next<total {Some(next)} else {None}},
        "read":if next<total {read} else {Value::Null},
        "hint":"完整结果可逐页读取；content 按顺序拼接后是完整 JSON，不能将单页当完整业务数据。read 为下一次 af_context_read 参数；优先 findingId+claimSelector+inputPath 定向展开计算链。"}))
}

fn clip_text(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

fn tool_progress_snapshot(state: &AppState, id: &ExecIdentity) -> Result<Value> {
    if id.role != "main" {
        bail!("af_progress_snapshot is main-only");
    }
    let executions = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, role, plan_node_id, status, run_state, progress, created_at, updated_at
               FROM executions WHERE task_id=? ORDER BY created_at",
            params![id.task_id],
        )
    })?;
    let mut rows = Vec::new();
    for execution in executions {
        let exec_id = execution["id"].as_str().unwrap_or("");
        let calls: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM tool_calls WHERE execution_id=?",
                params![exec_id],
                |r| r.get(0),
            )
        })?;
        let progress = execution["progress"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        rows.push(json!({
            "executionId": exec_id,
            "role": execution["role"],
            "planNodeId": execution["plan_node_id"],
            "status": execution["status"],
            "runState": execution["run_state"],
            "progress": progress,
            "toolCalls": calls,
            "createdAt": execution["created_at"],
            "updatedAt": execution["updated_at"],
        }));
    }
    let plan = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT node_id,title,assignee,status,deps,execution_id FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY rowid",
            params![id.task_id, id.task_id],
        )
    })?;
    let pending_results: i64 = state.db.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state='PENDING'",
            params![id.task_id],
            |r| r.get(0),
        )
    })?;
    let pending_requests = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id,execution_id,kind,title,created_at FROM human_requests WHERE task_id=? AND status='PENDING' ORDER BY created_at",
            params![id.task_id],
        )
    })?;
    Ok(json!({
        "executions": rows,
        "plan": plan,
        "pendingResults": pending_results,
        "pendingRequests": pending_requests,
        "requirementVersion": task_row(&state.db, &id.task_id)?["requirement_version"],
        "planVersion": task_row(&state.db, &id.task_id)?["plan_version"],
        "coordination": {
            "resultNotifications": "automatic",
            "pollingRequired": false,
            "instruction": "有待审结果先验收，有协调问题先处理，有就绪节点先派发；若只剩运行中的专业任务及其下游，说明进度后结束本轮等待自动通知，不要轮询。结束本轮不会完成任务。"
        },
    }))
}

fn tool_apply_requirement(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let content = args["content"].as_str().unwrap_or("");
    let requested: Vec<String> = args["affectedNodes"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    // An omitted affectedNodes used to mean "whole task". That made ordinary
    // recovery guidance indistinguishable from a real global requirement
    // change, and a single coordination call could invalidate every accepted
    // result. Require the caller to state the boundary explicitly.
    let scope = args["scope"].as_str().unwrap_or("").trim();
    match scope {
        "global" => {}
        "nodes" if !requested.is_empty() => {}
        "nodes" => bail!("scope=nodes 时必须提供 affectedNodes"),
        "" if !requested.is_empty() => {}
        "" => bail!(
            "af_apply_requirement 未声明影响范围：局部变更请传 affectedNodes；确认全任务需求变化请传 scope=global。仅协调既有执行阻塞时不要调用本工具"
        ),
        other => bail!("未知的 scope：{}；只允许 global 或 nodes", other),
    }
    if id.role != "main" || content.trim().is_empty() {
        bail!("仅主 Agent 可提交修订，且必须提供 content");
    }
    match args["changeKind"].as_str() {
        Some("requirement") => apply_requirement(state, id, content, &requested),
        Some("revision") if !requested.is_empty() && scope != "global" => {
            let outcome = apply_revision_plan(state, &id.task_id, content, &requested, false)?;
            Ok(json!({"planVersion":outcome.plan_version,"requirementVersion":outcome.requirement_version,
                "affectedNodes":outcome.affected,"roles":outcome.roles,
                "hint":"沿用原验收标准，直接委派受影响节点；不要重新规划或重提未受影响成果。"}))
        }
        Some("presentation") => Ok(json!({"changed":false,"hint":"排版、图表样式和显示单位由报告渲染器处理，必要时转为数据表。沿用已验收结果调用 af_deliver；不要改需求、指标名或重算数据，也不要打回下游。"})),
        _ => bail!("必须声明 changeKind：requirement 为真实需求/标准变化；revision 为原标准下的局部内容修订（需 affectedNodes）；presentation 为展示调整。仅依赖复核使用 af_review_result 退回相应结果，不调用需求变更。"),
    }
}

fn tool_context_commit(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_context_commit is main-only");
    }
    let key = args["key"].as_str().unwrap_or("");
    let value = args["value"].as_str().unwrap_or("");
    if key.is_empty() {
        bail!("key required");
    }
    state.db.write(|tx| {
        let version: i64 = tx.tx.query_row("SELECT COALESCE(MAX(version),0)+1 FROM context_entries WHERE task_id=? AND key=?", params![id.task_id, key], |row| row.get(0))?;
        tx.tx.execute(
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,requirement_version,created_at) VALUES (?,?,?,?,?, '[]','CONFIRMED',?,(SELECT requirement_version FROM tasks WHERE id=?),?)",
            params![new_id("ctx"), id.task_id, key, version, value, id.execution_id, id.task_id, now()],
        )?;
        tx.tx.execute("UPDATE tasks SET context_version=context_version+1, updated_at=? WHERE id=?", params![now(), id.task_id])?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "context.committed", json!({ "key": key, "value": value, "version": version }))?;
        Ok(())
    })?;
    Ok(json!({ "ok": true }))
}

fn tool_progress(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let payload = json!({
        "label": args["label"].as_str().unwrap_or("进行中"),
        "percent": args["percent"].as_i64().unwrap_or(0),
        "detail": args["detail"],
        "at": now(),
        "source": "agent"
    });
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET progress=?, updated_at=? WHERE id=?",
            params![payload.to_string(), now(), id.execution_id],
        )?;
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            "progress.updated",
            payload.clone(),
        )?;
        Ok(())
    })?;
    Ok(json!({ "ok": true }))
}

fn normalized_question_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            '％' => '%',
            '＋' => '+',
            '－' | '−' | '—' => '-',
            '．' => '.',
            '，' => ',',
            '／' => '/',
            '＊' => '*',
            '＝' => '=',
            '＜' => '<',
            '＞' => '>',
            _ => c,
        };
        // Keep numeric and operator semantics. Dropping every non-alphanumeric
        // character collapsed 1.5/15, -1/1 and 5%/5 into the same question.
        if c.is_alphanumeric() || matches!(c, '.' | ',' | '-' | '+' | '%' | '/' | '*' | '=' | '<' | '>') {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// Reuse an answer the user already gave for the same fact key or the same
/// normalized question. Asking the user to decide the same gap again is not
/// progress and wastes a full execution round.
fn reusable_question_answer(
    state: &AppState,
    task_id: &str,
    title: &str,
    body: &str,
    fact_key: Option<&str>,
) -> Result<Option<Value>> {
    if let Some(key) = fact_key.map(str::trim).filter(|key| !key.is_empty()) {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT key,value,version FROM context_entries
                  WHERE task_id=? AND key=? AND status='CONFIRMED'
                    AND requirement_version=(SELECT requirement_version FROM tasks WHERE id=?)
                  ORDER BY version DESC, rowid DESC LIMIT 1",
                params![task_id, key, task_id],
            )
        })? {
            return Ok(Some(json!({
                "requestId": Value::Null,
                "answer": { "value": row["value"], "note": "复用已确认事实" },
                "status": "ANSWERED",
                "reused": true,
                "source": "confirmed_fact",
                "factKey": row["key"],
                "factVersion": row["version"],
            })));
        }
    }
    let _ = title;
    let target_body = normalized_question_text(body);
    if target_body.is_empty() {
        return Ok(None);
    }
    let previous = get_all_json(
        &state.db.read_conn(),
        "SELECT id,title,body,answer FROM human_requests
          WHERE task_id=? AND kind='question' AND status='ANSWERED'
          ORDER BY answered_at DESC, created_at DESC, rowid DESC",
        params![task_id],
    )?;
    for row in previous {
        let previous_body = normalized_question_text(row["body"].as_str().unwrap_or(""));
        if previous_body != target_body {
            continue;
        }
        let answer = row["answer"]
            .as_str()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or_else(|| json!({}));
        return Ok(Some(json!({
            "requestId": row["id"],
            "answer": answer,
            "status": "ANSWERED",
            "reused": true,
            "source": "answered_question",
        })));
    }
    Ok(None)
}

async fn tool_ask_user(
    state: &AppState,
    id: &ExecIdentity,
    args: &Value,
    call_id: &str,
) -> Result<Value> {
    if id.role != "main" {
        let question = args["question"].as_str().unwrap_or("").trim();
        if question.is_empty() { bail!("question required"); }
        if let Some(existing) = coordination_requests(state, id)?.into_iter().find(|r| r["question"] == question && r["status"] == "PENDING") {
            return Ok(json!({"status":"ESCALATED","requestId":existing["requestId"],"reused":true,"nextAction":"继续独立工作；通过 context_read(section=coordination) 读取主 Agent 回复，不重复提问"}));
        }
        let request_id = new_id("coord");
        state.db.write(|tx| {
            tx.audit(&id.task_id,Some(&id.execution_id),Actor::agent(&id.execution_id,&id.role),"coordination.requested",
                json!({"requestId":request_id,"executionId":id.execution_id,"role":id.role,"question":question,"title":args["title"],"factKey":args["factKey"],"options":args["options"]}))?;
            Ok(())
        })?;
        if let Ok(main) = latest_main(state, &id.task_id) {
            let _ = send_prompt(state, &main, &format!("【AF 专业协调请求】{} 提问：{}。requestId={}，executionId={}。请先处理；用 af_update_assignment 携 requestId 回复。只有确需用户决策才由你 af_ask_user。",id.role,question,request_id,id.execution_id));
        }
        return Ok(json!({"status":"ESCALATED","requestId":request_id,"nextAction":"问题已持久化给主 Agent，继续不受影响的工作；需回复时读取 context_read(section=coordination)，不能擅自假定答案"}));
    }
    let title = args["title"].as_str().unwrap_or("需要你确认");
    let question = args["question"].as_str().unwrap_or("");
    let fact_key = args["factKey"].as_str();
    if let Some(reused) = reusable_question_answer(state, &id.task_id, title, question, fact_key)? {
        state.db.write(|tx| {
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::af(),
                "request.reused",
                json!({
                    "requestId": reused["requestId"],
                    "source": reused["source"],
                    "factKey": reused["factKey"],
                    "title": title,
                }),
            )?;
            Ok(())
        })?;
        return Ok(reused);
    }
    let request_id = new_id("req");
    let options = args["options"].as_array().cloned().unwrap_or_default();
    let meta = json!({ "factKey": args["factKey"], "askId": request_id, "toolCallId":call_id });
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO human_requests (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
             VALUES (?,?,?,?, 'question','PENDING',?,?,?,NULL,NULL,'9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
            params![request_id, id.task_id, id.execution_id, id.generation, title, question, serde_json::to_string(&options)?, meta.to_string(), now()],
        )?;
        tx.tx.execute("UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?", params![now(), id.execution_id])?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "request.created", json!({ "requestId": request_id, "kind": "question", "title": title }))?;
        Ok(())
    })?;
    for _ in 0..36_000 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let row = state.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM human_requests WHERE id=?",
                params![request_id],
            )
        })?;
        let Some(row) = row else {
            bail!("request disappeared")
        };
        if row["status"].as_str() != Some("PENDING") {
            state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET run_state='RUNNING', updated_at=? WHERE id=?",
                    params![now(), id.execution_id],
                )?;
                tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"request.answer_delivered",
                    json!({"requestId":request_id,"mode":"live_tool_return","status":row["status"]}))?;
                Ok(())
            })?;
            return Ok(
                json!({ "requestId": request_id, "answer": row["answer"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!({})), "status": row["status"] }),
            );
        }
        if matches!(
            task_row(&state.db, &id.task_id)?
                .get("status")
                .and_then(Value::as_str),
            Some("STOPPED") | Some("STOPPING")
        ) {
            bail!("task stopped");
        }
    }
    bail!("question timed out")
}

/// Web options for one tool call, with the DeepSeek key inherited from the
/// provider registry AF already configured for this task's model profile.
/// `web.deepseekApiKey` / `DEEPSEEK_API_KEY` still win when set explicitly.
fn web_options(state: &AppState, id: &ExecIdentity) -> web::WebOptions {
    let mut opts = web::WebOptions::from_config(&state.config);
    if opts.deepseek_api_key.trim().is_empty() {
        let providers = state.settings.providers();
        let providers = providers.as_array().cloned().unwrap_or_default();
        let profile_id = task_row(&state.db, &id.task_id)
            .ok()
            .and_then(|task| {
                task["model_profile"]
                    .as_str()
                    .map(str::to_string)
                    .filter(|id| !id.is_empty())
            })
            .unwrap_or_else(|| state.settings.model_profile());
        let provider_id = state
            .settings
            .profile(&profile_id)
            .and_then(|profile| profile["provider"].as_str().map(str::to_string));
        if let Some((key, base)) = web::deepseek_credentials(&providers, provider_id.as_deref()) {
            opts.deepseek_api_key = key;
            if let Some(base) = web::normalise_api_base(&base) {
                opts.deepseek_base_url = base;
            }
        }
    }
    opts
}

fn tool_web_search(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let query = args["query"].as_str().unwrap_or("").trim().to_string();
    if query.is_empty() {
        bail!("query required");
    }
    let opts = web_options(state, id);
    if opts.max_results == 0 {
        bail!("网页搜索不可用：web.maxResults 必须大于 0；请修正服务配置后重试");
    }
    let limit = args["limit"]
        .as_u64()
        .unwrap_or(opts.max_results as u64)
        .clamp(1, opts.max_results as u64) as usize;
    // The DeepSeek reranker accepts the user's original question to sharpen
    // intent. The agent may pass it explicitly; otherwise the task goal is a
    // faithful stand-in.
    let ori_question = args["oriQuestion"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_string)
        .or_else(|| {
            task_row(&state.db, &id.task_id)
                .ok()
                .and_then(|task| task["goal"].as_str().map(str::to_string))
        });
    let outcome = web::search(&query, limit, ori_question.as_deref(), &opts)?;
    let mut payload = json!({
        "query": query,
        "engine": outcome.engine,
        "results": outcome.results.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
    });
    if !outcome.fallbacks.is_empty() {
        if let Some(map) = payload.as_object_mut() {
            map.insert("degraded".into(), json!(true));
            map.insert("fallbacks".into(), json!(outcome.fallbacks));
        }
    }
    Ok(payload)
}

fn tool_web_fetch(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let url = args["url"].as_str().unwrap_or("");
    // Paging reads one immutable task source. Previously each offset fetched
    // and duplicated the entire annual report (dozens of network calls).
    if args["refresh"] != true {
        let cached=state.db.read(|c|get_json(c,"SELECT id,meta FROM artifact_versions WHERE task_id=? AND kind='web_source' AND (json_extract(meta,'$.url')=? OR json_extract(meta,'$.requestUrl')=?) ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id,url,url]))?;
        if let Some(cached) = cached {
            let mut read = args.clone();
            read["materialVersionId"] = cached["id"].clone();
            let mut response = tool_material_read(state, id, &read)?;
            let meta: Value = serde_json::from_str(cached["meta"].as_str().unwrap_or("{}"))?;
            response["url"] = meta["url"].clone();
            response["title"] = meta["title"].clone();
            response["engine"] = json!("task_source_cache");
            response["cached"] = json!(true);
            response["sourceArtifactVersionId"] = cached["id"].clone();
            if meta["extractionVersion"].is_null() {
                response["extractionHint"] = json!("这是旧版提取的不可变来源。若表格相邻列数字连在一起，改读原始 PDF，并用 refresh=true、offset=0 重新提取；新的 PDF 提取保留列间隔。不能拆猜数字或修改旧证据摘录。");
            }
            return Ok(response);
        }
    }
    let opts = web_options(state, id);
    let page = web::fetch(url, &opts)?;
    let title = if page.title.trim().is_empty() || page.title.contains('\u{FFFD}') {
        reqwest::Url::parse(&page.url)
            .ok()
            .and_then(|u| u.host_str().map(|h| format!("公开来源 · {}", h)))
            .unwrap_or_else(|| "公开来源".into())
    } else {
        page.title.clone()
    };
    let engine = page.engine.clone();
    let fallbacks = page.fallbacks.clone();
    let full = page.text;
    let _publication = state.blobs.publication();
    crate::deletion::require_live_task(&state.db, &id.task_id)?;
    let (digest, size) = state.blobs.put_text(&full)?;
    let version_id = new_id("artv");
    let artifact_id = new_id("art");
    let now = now();
    let meta = json!({ "url": page.url, "requestUrl":url, "title": title, "retrievedAt": now, "engine": engine, "extractionVersion":"layout-v1" });
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'web_source', ?,1,?)", params![artifact_id, id.task_id, title, now])?;
        tx.tx.execute(
            "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,1,'web_source',?,?, 'text/plain', ?,?,NULL,?,?)",
            params![version_id, artifact_id, id.task_id, title, digest, size as i64, id.execution_id, meta.to_string(), now],
        )?;
        Ok(())
    })?;
    let mut read_args = args.clone();
    read_args["materialVersionId"] = json!(version_id);
    let mut payload = tool_material_read(state, id, &read_args)?;
    payload["url"] = json!(page.url);
    payload["title"] = json!(title);
    payload["engine"] = json!(engine);
    payload["evidenceId"] = payload["evidence"]
        .as_array()
        .and_then(|items| items.first())
        .map(|v| v["evidenceId"].clone())
        .unwrap_or(Value::Null);
    payload["sourceArtifactVersionId"] = json!(version_id);
    if !fallbacks.is_empty() {
        if let Some(map) = payload.as_object_mut() {
            map.insert("degraded".into(), json!(true));
            map.insert("fallbacks".into(), json!(fallbacks));
        }
    }
    Ok(payload)
}

fn tool_material_list(state: &AppState, id: &ExecIdentity) -> Result<Value> {
    Ok(json!({ "materials": materials::list_materials(&state.db, &id.task_id)? }))
}

/// Keep a focused excerpt around the actual match, including when a PDF or
/// fetched HTML table has become a single very long line. Offsets remain in
/// original Unicode scalars; whitespace normalization is only for searching.
fn focus_excerpt_start(line: &str, focus: &[String], window: usize) -> usize {
    let mut compact = String::new();
    let mut positions = Vec::new();
    for (index, ch) in line.chars().enumerate() {
        if !ch.is_whitespace() {
            compact.push(ch);
            positions.push(index);
        }
    }
    let matched = focus
        .iter()
        .filter_map(|needle| {
            compact.find(needle).map(|byte| {
                let first = compact[..byte].chars().count();
                (
                    positions[first],
                    positions[first + needle.chars().count() - 1] + 1,
                )
            })
        })
        .min_by_key(|range| range.0);
    let Some((start, end)) = matched else {
        return 0;
    };
    if end <= window {
        0
    } else {
        start.saturating_sub(window.saturating_sub(end - start) / 2)
    }
}

fn tool_material_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let version_id = args["materialVersionId"].as_str().unwrap_or("");
    let text = materials::material_text(&state.db, &state.blobs, version_id)?;
    let chars: Vec<char> = text.chars().collect();
    let compact_focus = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let focus: Vec<String> = args["focus"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(compact_focus)
        .filter(|s| !s.is_empty())
        .collect();
    let matches = |line: &str| {
        let compact = compact_focus(line);
        focus.iter().any(|f| compact.contains(f))
    };
    let max_chars = args["maxChars"]
        .as_u64()
        .unwrap_or(12_000)
        .clamp(1, 120_000) as usize;
    // A focus-only read seeks once. Explicit pagination never searches beyond
    // the returned page, so callers can advance without rereading old matches.
    let offset = if let Some(offset) = args["offset"].as_u64() {
        usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(chars.len())
    } else if !focus.is_empty() {
        let mut position = 0;
        let mut found = None;
        for segment in text.split_inclusive('\n') {
            if matches(segment) {
                found = Some(position + focus_excerpt_start(segment, &focus, max_chars));
                break;
            }
            position += segment.chars().count();
        }
        found.unwrap_or(0)
    } else {
        0
    };
    let end = offset.saturating_add(max_chars).min(chars.len());
    let chunk: String = chars[offset..end].iter().collect();
    let mut ranges = Vec::new();
    let mut position = offset;
    for segment in chunk.split_inclusive('\n') {
        let line = segment.trim();
        let length = line.chars().count().min(500);
        let selected = if focus.is_empty() {
            ranges.is_empty() && length >= 10
        } else {
            matches(line)
        };
        if selected && length > 0 {
            let leading = segment.chars().take_while(|c| c.is_whitespace()).count();
            let local = focus_excerpt_start(line, &focus, 500);
            let length = line.chars().count().saturating_sub(local).min(500);
            ranges.push((position + leading + local, length));
        }
        position += segment.chars().count();
        if ranges.len() == 40 {
            break;
        }
    }
    let mut evidence = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let evidence_ids = materials::ensure_evidence_ranges(
        &state.db,
        &state.blobs,
        &id.task_id,
        version_id,
        &ranges,
    )?;
    for eid in evidence_ids {
        if !seen.insert(eid.clone()) {
            continue;
        }
        let located = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT quote,locator FROM evidence WHERE id=? AND task_id=?",
                    params![eid, id.task_id],
                )
            })?
            .unwrap_or_default();
        let locator: Value = serde_json::from_str(located["locator"].as_str().unwrap_or("{}"))?;
        evidence.push(json!({ "evidenceId": eid, "quote": located["quote"], "locator":locator }));
    }
    Ok(
        json!({ "text": chunk, "evidence": evidence, "offset":offset, "offsetUnit":"unicode_scalar", "totalChars":chars.len(), "nextOffset": if end < chars.len() { Some(end) } else { None } }),
    )
}

fn tool_table_parse(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let version_id = args["materialVersionId"].as_str().unwrap_or("");
    materials::parse_table(&state.db, &state.blobs, &id.task_id, version_id)
}

/// One server-side write path for every finding. Both `af_finding_commit` and
/// `af_submit_result` go through here, so no entry can skip the gate.
fn commit_finding(
    state: &AppState,
    id: &ExecIdentity,
    args: &Value,
    result_id: Option<&str>,
    dry_run: bool,
) -> Result<Value> {
    commit_finding_with_calculation(state, id, args, result_id, dry_run, None)
}

fn commit_finding_with_calculation(
    state: &AppState,
    id: &ExecIdentity,
    args: &Value,
    result_id: Option<&str>,
    dry_run: bool,
    calculated: Option<Vec<Value>>,
) -> Result<Value> {
    let key = args["key"].as_str().unwrap_or("");
    let title = args["title"].as_str().unwrap_or(key);
    let statement = args["statement"].as_str().unwrap_or("");
    if key.is_empty() || statement.is_empty() {
        bail!("key and statement required");
    }
    if args.get("facts").is_some() {
        bail!(
            "facts 已废弃：请用 claims 提交结构化事实（metric/value/unit/evidenceId），服务端只接受可追溯到证据的数字"
        );
    }
    if args.get("evidenceAuthority").is_some() {
        bail!("evidenceAuthority 由服务端按来源登记判定，不接受调用者声明");
    }
    let citations: Vec<String> = args["citations"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let evidence: Vec<String> = args["evidenceRefs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    // Evidence existence, task ownership and locator validity are invariants,
    // not optional business rules. Authority comes from the source registry.
    let verified = verify_evidence(state, id, &evidence)?;
    if verified.items.is_empty() {
        bail!("至少要引用一条可定位的证据（evidenceRefs）");
    }
    let calculated_metric = calculated
        .as_ref()
        .and_then(|claims| claims.last())
        .and_then(|claim| claim["metric"].as_str())
        .map(str::to_string);
    let mut claims = parse_claims(&args["claims"], &verified)?;
    // Check quoted passages when facts are committed, not only at publication.
    // A numeric anchor somewhere else in the document is not a valid excerpt.
    let mut source_cache = std::collections::HashMap::new();
    for claim in &claims {
        verify_declared_input_source(state, &id.task_id, &serde_json::to_value(claim)?, "")?;
        if claim.quote.trim().is_empty() {
            continue;
        }
        let evidence = verified
            .items
            .iter()
            .find(|e| e["evidenceId"] == claim.evidence_id)
            .unwrap();
        let version = evidence["materialVersionId"].as_str().unwrap_or("");
        if !source_cache.contains_key(version) {
            source_cache.insert(
                version.to_string(),
                crate::materials::material_text(&state.db, &state.blobs, version)?,
            );
        }
        crate::report::verify_source_excerpt(
            &serde_json::to_value(claim)?,
            &json!({"id":claim.evidence_id,"quote":evidence["quote"]}),
            source_cache.get(version).map(String::as_str),
        )?;
        verify_claim_sources(
            state,
            &id.task_id,
            &serde_json::to_value(claim)?,
            &[],
            &mut source_cache,
            0,
        )?;
    }
    if let Some(calculated) = calculated {
        for claim in calculated {
            claims.push(serde_json::from_value(claim)?);
        }
    }
    let facts = claims_to_facts(&claims);

    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?;
    let rules = effective
        .as_ref()
        .map(|s| s.rules.clone())
        .unwrap_or_default();
    // The server decides the rule set. `citations` only adds provenance.
    let mut verdicts = crate::domain::checker::evaluate_scoped(&rules, &facts, &verified.ctx());
    // A required rule bound to this finding's delivery section still applies
    // when its input is missing. Absence is a gap, never a way to skip a check.
    if let Some(scenario) = &effective {
        for (rule, verdict) in rules.iter().zip(verdicts.iter_mut()) {
            let bound = scenario.delivery.sections.iter().any(|section| {
                rule.affects.contains(&section.key)
                    && section
                        .bind_findings
                        .iter()
                        .any(|prefix| key.starts_with(prefix))
                    && (section.bind_roles.is_empty()
                        || section
                            .bind_roles
                            .iter()
                            .any(|role| role == "all" || role == &id.role))
            });
            if rule.required && bound && verdict.verdict == "not_applicable" {
                *verdict = crate::domain::checker::evaluate_one(rule, &facts, &verified.ctx());
            }
        }
    }
    for citation in &citations {
        let known_rule = rules.iter().any(|r| &r.id == citation);
        let known_context = effective
            .as_ref()
            .map(|s| s.knowledge.iter().any(|k| &k.id == citation))
            .unwrap_or(false);
        if !known_rule && !known_context {
            bail!("未知引用 {}：既不是已安装规则，也不是场景知识", citation);
        }
    }
    verdicts.sort_by(|a, b| a.rule_id.cmp(&b.rule_id));

    let calculation_failed: Vec<_> = verdicts
        .iter()
        .filter(|v| v.blocks_calculation())
        .cloned()
        .collect();
    let required_missing: Vec<_> = verdicts
        .iter()
        .filter(|v| v.verdict == "not_evaluable" && rules.iter().any(|r| r.id == v.rule_id && r.required
            // A verified intermediate value (e.g. net assets) is not a claim
            // that every downstream formula (e.g. credit limit) is complete.
            && calculated_metric.as_ref().is_none_or(|metric| r.check != "formula" || r.claim == *metric)))
        .cloned()
        .collect();
    let policy_hits: Vec<_> = verdicts
        .iter()
        .filter(|v| v.violates_policy())
        .cloned()
        .collect();

    let state_name = if !calculation_failed.is_empty() {
        "REJECTED"
    } else if !required_missing.is_empty() {
        "UNVERIFIED"
    } else {
        "CONFIRMED"
    };
    let decision = if !calculation_failed.is_empty() {
        "claim_rejected"
    } else if !policy_hits.is_empty() {
        // A verified fact that breaches a policy is still a fact. It stays in the
        // report and only restricts the approval decision.
        "approval_restricted"
    } else {
        "allowed"
    };

    // Re-committing the same key is a normal retry after a rejection; only a
    // confirmed conclusion is protected from silent overwrite.
    if !dry_run {
        let existing = state.db.read(|c| {
            get_json(
                c,
                "SELECT id, state FROM findings WHERE task_id=? AND execution_id=? AND key=? LIMIT 1",
                params![id.task_id, id.execution_id, key],
            )
        })?;
        if let Some(existing) = existing {
            let state_name = existing["state"].as_str().unwrap_or("");
            if state_name == "CONFIRMED" {
                bail!("结论 {key} 已确认，不能覆盖：如需修正请换一个 key 并说明与旧结论的关系");
            }
            let existing_id = existing["id"].as_str().unwrap_or("").to_string();
            state.db.write(|tx| {
                tx.tx.execute(
                    "DELETE FROM evaluation_records WHERE finding_id=?",
                    params![existing_id],
                )?;
                tx.tx
                    .execute("DELETE FROM findings WHERE id=?", params![existing_id])?;
                Ok(())
            })?;
        }
    }
    let finding_id = new_id("find");
    let evaluation_id = new_id("eval");
    let revision_id = state
        .scenarios
        .task_revision_id(&id.task_id)
        .ok()
        .flatten()
        .unwrap_or_default();
    let claims_json = serde_json::to_string(&claims)?;
    let verdicts_json = serde_json::to_string(&verdicts)?;
    let evidence_json = serde_json::to_string(&verified.snapshot())?;
    let citations_json = serde_json::to_string(&citations)?;
    if !dry_run {
        state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO findings (id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,citations,verdicts,claims,evaluation_id,created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                finding_id,
                id.task_id,
                id.execution_id,
                result_id,
                key,
                title,
                statement,
                state_name,
                serde_json::to_string(&evidence)?,
                citations_json,
                verdicts_json,
                claims_json,
                evaluation_id,
                now()
            ],
        )?;
        tx.tx.execute(
            "INSERT INTO evaluation_records (id,task_id,finding_id,revision_id,engine,claims,evidence,verdicts,decision,created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?)",
            params![
                evaluation_id,
                id.task_id,
                finding_id,
                revision_id,
                "af-domain-v1",
                claims_json,
                evidence_json,
                verdicts_json,
                decision,
                now()
            ],
        )?;
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            "finding.evaluated",
            json!({
                "findingId": finding_id,
                "evaluationId": evaluation_id,
                "key": key,
                "state": state_name,
                "decision": decision,
                "calculationFailures": calculation_failed.iter().map(|v| v.rule_id.clone()).collect::<Vec<_>>(),
                "policyHits": policy_hits.iter().map(|v| v.rule_id.clone()).collect::<Vec<_>>(),
            }),
        )?;
        // One event per rule so the audit trail answers "which rule stopped
        // which conclusion", independent of the finding payload.
        for verdict in &verdicts {
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::agent(&id.execution_id, &id.role),
                "rule.evaluated",
                json!({
                    "findingId": finding_id,
                    "findingKey": key,
                    "ruleId": verdict.rule_id,
                    "verdict": verdict.verdict,
                    "severity": verdict.severity,
                    "category": verdict.category,
                    "detail": verdict.detail,
                    "businessMeaning": verdict.business_meaning,
                }),
            )?;
        }
        Ok(())
    })?;
    }

    let guidance: Vec<String> = verdicts
        .iter()
        .filter(|v| v.verdict == "fail" || v.verdict == "not_evaluable")
        .map(|v| {
            format!(
                "{} [{}/{}] {}：{}",
                v.rule_id,
                v.category,
                v.severity,
                v.verdict,
                v.detail.clone().or(v.reason.clone()).unwrap_or_default()
            )
        })
        .collect();
    Ok(json!({
        "findingId": finding_id,
        "evaluationId": evaluation_id,
        "state": state_name,
        "decision": decision,
        "evidenceCount": evidence.len(),
        "claims": claims.len(),
        "verdicts": verdicts.iter().filter(|v|v.verdict!="not_applicable").collect::<Vec<_>>(),
        "calculationFailures": calculation_failed.iter().map(|v| &v.rule_id).collect::<Vec<_>>(),
        "policyHits": policy_hits.iter().map(|v| &v.rule_id).collect::<Vec<_>>(),
        "unverifiable": required_missing.iter().map(|v| &v.rule_id).collect::<Vec<_>>(),
        "guidance": guidance,
        "note": match state_name {
            "REJECTED" => "计算/口径校验未通过：该 claim 被拒绝，不会进入报告。",
            "UNVERIFIED" => "必需校验缺少输入：结论列为待核实，不得表述为确定事实。",
            _ if !policy_hits.is_empty() => "结论已通过服务端检查，但命中领域政策：报告会展示该风险，批准动作受限。",
            _ => "已通过服务端校验。",
        }
    }))
}

fn tool_finding_commit(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    commit_finding(state, id, args, None, false)
}

#[derive(Debug)]
struct SourceFailure(Value);
impl std::fmt::Display for SourceFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}（输入路径 {}，证据 {}）",
            self.0["message"].as_str().unwrap_or("证据校验失败"),
            self.0["inputPath"].as_str().unwrap_or("claim"),
            self.0["evidenceId"].as_str().unwrap_or("")
        )
    }
}
impl std::error::Error for SourceFailure {}

fn verify_claim_sources(
    state: &AppState,
    task_id: &str,
    claim: &Value,
    rules: &[crate::domain::RuleDef],
    cache: &mut HashMap<String, String>,
    depth: usize,
) -> Result<()> {
    verify_claim_source_path(state, task_id, claim, rules, cache, depth, "claim", "")
}

fn source_dependency_digest(
    state: &AppState,
    task_id: &str,
    claim: &Value,
    rules: &[crate::domain::RuleDef],
) -> Result<String> {
    let mut evidence = Vec::new();
    for eid in crate::calculation::evidence_ids(claim) {
        evidence.push(state.db.read(|c|get_json(c,"SELECT e.*,v.blob_digest,v.meta FROM evidence e LEFT JOIN artifact_versions v ON v.id=e.material_version_id WHERE e.task_id=? AND e.id=?",params![task_id,eid]))?);
    }
    Ok(crate::scenario::digest_text(
        &json!({"claim":claim,"rules":rules,"evidence":evidence}).to_string(),
    ))
}

fn verify_claim_source_path(
    state: &AppState,
    task_id: &str,
    claim: &Value,
    rules: &[crate::domain::RuleDef],
    cache: &mut HashMap<String, String>,
    depth: usize,
    path: &str,
    parent_rule: &str,
) -> Result<()> {
    let diagnostic = |error: anyhow::Error, code: &str, rule_id: &str| -> anyhow::Error {
        SourceFailure(json!({"code":code,"message":error.to_string(),"inputPath":path,"evidenceId":claim["evidenceId"],"metric":claim["metric"],"ruleId":rule_id,
            "dependencyDigest":source_dependency_digest(state,task_id,claim,rules).unwrap_or_default(),
            "repairAction":"核对本输入的原值、实际来源期间、连续摘录及单位表头证据"})).into()
    };
    if depth > 12 {
        return Err(diagnostic(
            anyhow!("计算依赖超过十二层，请拆分核对"),
            "DEPENDENCY_DEPTH",
            parent_rule,
        ));
    }
    if claim.get("derivation").is_some_and(|d| !d.is_null()) {
        let rule_id = claim["derivation"]["ruleId"].as_str().unwrap_or("");
        crate::calculation::verify(claim, rules)
            .map_err(|e| diagnostic(e, "CALCULATION_INVALID", rule_id))?;
        for (variable, input) in claim["derivation"]["inputs"].as_object().unwrap() {
            let input_path = if path == "claim" {
                format!("derivation.inputs.{variable}")
            } else {
                format!("{path}.derivation.inputs.{variable}")
            };
            verify_claim_source_path(
                state,
                task_id,
                input,
                rules,
                cache,
                depth + 1,
                &input_path,
                rule_id,
            )?;
        }
        let rule = rules.iter().find(|r| r.id == rule_id).unwrap();
        calculation_inputs::verify_selection_groups(
            state,
            task_id,
            rule,
            &serde_json::from_value(claim["derivation"]["inputs"].clone())?,
            &Default::default(),
        )?;
        return Ok(());
    }
    verify_declared_input_source(state, task_id, claim, parent_rule)
        .map_err(|e| diagnostic(e, "ASSUMPTION_MISMATCH", parent_rule))?;
    let eid = claim["evidenceId"].as_str().unwrap_or("");
    let evidence = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM evidence WHERE id=? AND task_id=?",
                params![eid, task_id],
            )
        })?
        .ok_or_else(|| {
            diagnostic(
                anyhow!("证据 {} 不存在或不属于本任务", eid),
                "EVIDENCE_MISSING",
                parent_rule,
            )
        })?;
    let version = evidence["material_version_id"].as_str().unwrap_or("");
    if !cache.contains_key(version) {
        cache.insert(
            version.to_string(),
            crate::materials::material_text(&state.db, &state.blobs, version)?,
        );
    }
    let source = cache.get(version).map(String::as_str).unwrap_or("");
    // Unit headers are separate, real excerpts in the same frozen material.
    // They must be explicitly cited; never append invented text to quote.
    let unit_source = if let Some(header) = claim.get("unitEvidence").filter(|h| !h.is_null()) {
        let header_id = header["evidenceId"].as_str().unwrap_or("");
        let header_row = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT material_version_id,quote FROM evidence WHERE task_id=? AND id=?",
                    params![task_id, header_id],
                )
            })?
            .ok_or_else(|| {
                diagnostic(
                    anyhow!("单位表头证据不存在"),
                    "UNIT_EVIDENCE_INVALID",
                    parent_rule,
                )
            })?;
        if header_row["material_version_id"] != evidence["material_version_id"] {
            return Err(diagnostic(
                anyhow!("单位表头与数值行不属于同一原文快照；请引用数值行所在材料的表头证据"),
                "UNIT_EVIDENCE_INVALID",
                parent_rule,
            ));
        }
        let actual = header_row["quote"].as_str().unwrap_or("");
        if let Some(supplied) = header.get("quote") {
            let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
            if supplied
                .as_str()
                .is_none_or(|q| q.trim().is_empty() || !compact(actual).contains(&compact(q)))
            {
                return Err(diagnostic(anyhow!("单位表头 quote 不在该证据中；使用原证据的连续摘录，或只传 unitEvidence.evidenceId 由服务端读取原文"),
                    "UNIT_EVIDENCE_INVALID",parent_rule));
            }
        }
        // The complete immutable evidence determines the scale, even when
        // the model provides a shorter excerpt. Never use that shorter text
        // to turn 万元 into 元 or conceal a conflicting currency/unit.
        Some(actual.to_string())
    } else {
        None
    };
    crate::calculation::verify_raw_input_with_unit(claim, source, unit_source.as_deref())
        .map_err(|e| diagnostic(e, "SOURCE_VALUE_MISMATCH", parent_rule))
}

// Assumptions are explicit Agent proposals, never issuer disclosures or user approvals.
fn verify_declared_input_source(
    state: &AppState,
    task_id: &str,
    claim: &Value,
    parent_rule: &str,
) -> Result<()> {
    let row=state.db.read(|c| get_json(c, "SELECT av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=? AND e.task_id=?", params![claim["evidenceId"].as_str().unwrap_or(""), task_id]))?;
    let meta: Value = row
        .and_then(|r| {
            r["meta"]
                .as_str()
                .and_then(|m| serde_json::from_str(m).ok())
        })
        .unwrap_or_default();
    if meta["docType"] == "scenario-assumption" {
        for field in [
            "metric",
            "value",
            "unit",
            "entity",
            "period",
            "scope",
            "sourcePeriod",
        ] {
            let same = if field == "value" {
                claim[field].as_f64() == meta["scenarioAssumption"]["claim"][field].as_f64()
            } else {
                claim[field] == meta["scenarioAssumption"]["claim"][field]
            };
            if !same {
                bail!("情景假设证据不能改作历史事实或其他口径：{} 不匹配", field);
            }
        }
    }
    if meta["docType"] == "frozen-calculation-parameter" {
        calculation_inputs::verify_parameter(state, task_id, claim, &meta, parent_rule)?;
    }
    Ok(())
}

fn record_calculation_assumption(
    state: &AppState,
    id: &ExecIdentity,
    input: &Value,
) -> Result<Value> {
    let declaration = &input["assumption"];
    for field in ["rationale", "limitations"] {
        if declaration[field].as_str().unwrap_or("").trim().is_empty() {
            bail!("情景假设必须提供 assumption.{}", field);
        }
    }
    if ["evidenceId", "findingId", "derivation", "quote"]
        .iter()
        .any(|field| input.get(*field).is_some())
    {
        bail!("独立情景假设不能借用年报 evidenceId、findingId、quote 或自填计算链");
    }
    let mut claim = input.clone();
    claim.as_object_mut().unwrap().remove("assumption");
    let proposal = json!({"status":"agent_proposed", "approvedByUser":false, "claim":claim,
        "rationale":declaration["rationale"], "limitations":declaration["limitations"], "executionId":id.execution_id, "role":id.role});
    calculation_inputs::persist(
        state,
        id,
        &claim,
        &proposal,
        "scenario-assumption",
        "scenarioAssumption",
        "情景假设（Agent提出，未经用户确认；不是历史事实或预测）",
        "assumption.declared",
    )
}

fn tool_calculate(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let rule_id = args["ruleId"].as_str().unwrap_or("");
    let rule = effective
        .rules
        .iter()
        .find(|r| r.id == rule_id)
        .ok_or_else(|| anyhow!("计算规则 {} 不在任务冻结领域包中", rule_id))?;
    let supplied = args["inputs"]
        .as_object()
        .ok_or_else(|| anyhow!("inputs 必须按公式变量提供输入"))?;
    let mut inputs = std::collections::BTreeMap::new();
    let mut cache = std::collections::HashMap::new();
    let mut parameters = std::collections::BTreeMap::new();
    // Resolve and verify every input before creating any analytical materials.
    // An invalid financial source must not leave orphan assumptions behind.
    for (variable, input) in supplied {
        let claim = if input.get("assumption").is_some() {
            calculation_inputs::validate_assumption(&effective, id, rule, variable, input)?;
            let mut preview = input.clone();
            preview.as_object_mut().unwrap().remove("assumption");
            preview["evidenceId"] = json!("pending-assumption");
            inputs.insert(variable.clone(), preview);
            continue;
        } else if input.get("parameter").is_some() {
            let (mut preview, provenance) =
                calculation_inputs::prepare_parameter(&effective, id, rule, variable, input)?;
            parameters.insert(variable.clone(), (preview.clone(), provenance));
            preview["evidenceId"] = json!("pending-parameter");
            inputs.insert(variable.clone(), preview);
            continue;
        } else if let Some(fid) = input["findingId"].as_str() {
            let finding = state.db.read(|c| get_json(c,"SELECT claims FROM findings WHERE id=? AND task_id=? AND state='CONFIRMED'",params![fid,id.task_id]))?
                .ok_or_else(|| anyhow!("输入引用 {} 不是本任务已确认的结论",fid))?;
            let all: Vec<Value> = serde_json::from_str(finding["claims"].as_str().unwrap_or("[]"))?;
            let mut selector = if let Some(period) = input["period"].as_str() {
                format!("{}@{}", input["metric"].as_str().unwrap_or(""), period)
            } else {
                input["metric"].as_str().unwrap_or("").to_string()
            };
            if let Some(scope) = input["scope"].as_str() {
                selector.push('#');
                selector.push_str(scope);
            }
            crate::report::resolve_claim(&selector, &all)?.clone()
        } else {
            if input.get("derivation").is_some() {
                bail!("派生输入请引用已确认 findingId，不能自填计算链");
            }
            input.clone()
        };
        verify_claim_sources(state, &id.task_id, &claim, &effective.rules, &mut cache, 0).map_err(
            |e| {
                anyhow!(
                    "输入 {} ({})：{}",
                    variable,
                    claim["metric"].as_str().unwrap_or(""),
                    e
                )
            },
        )?;
        inputs.insert(variable.clone(), claim);
    }
    crate::calculation::compute(rule, &inputs)?;
    calculation_inputs::verify_selection_groups(state, &id.task_id, rule, &inputs, &parameters)?;
    for (variable, input) in supplied {
        if input.get("assumption").is_some() {
            inputs.insert(
                variable.clone(),
                record_calculation_assumption(state, id, input)?,
            );
        } else if let Some((claim, provenance)) = parameters.get(variable) {
            inputs.insert(
                variable.clone(),
                calculation_inputs::register_parameter(state, id, claim, provenance)?,
            );
        }
    }
    let claim = crate::calculation::compute(rule, &inputs)?;
    verify_claim_sources(state, &id.task_id, &claim, &effective.rules, &mut cache, 0)?;
    let evidence: Vec<_> = crate::calculation::evidence_ids(&claim)
        .into_iter()
        .collect();
    let mut values: Vec<_> = inputs.values().cloned().collect();
    values.push(claim.clone());
    let commit = json!({"key":args["key"],"title":args["title"],"statement":args["statement"],"evidenceRefs":evidence,"citations":[rule_id]});
    let mut result =
        commit_finding_with_calculation(state, id, &commit, None, false, Some(values))?;
    result["claim"] = claim_summary(&claim);
    result["note"]=json!("数值由冻结公式计算，输入可以来自不同页，但主体、报告期间、口径和单位必须一致。政策待确认时，测算不等于审批结论。");
    Ok(result)
}

/// Keep full recursive provenance in the finding/audit store. Repeating it in
/// every model reply can exhaust the context before report writing starts.
fn claim_summary(claim: &Value) -> Value {
    let mut summary = claim.clone();
    if let Some(derivation) = claim.get("derivation").filter(|d| !d.is_null()) {
        summary["derivation"] = json!({"ruleId":derivation["ruleId"],"expression":derivation["expression"],"packageId":derivation["packageId"],"status":derivation["status"],"evidenceIds":crate::calculation::evidence_ids(claim),"inputCount":derivation["inputs"].as_object().map(|o|o.len()),"fullProvenanceStored":true});
    }
    summary
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Claim {
    metric: String,
    value: f64,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    entity: String,
    #[serde(default)]
    period: String,
    #[serde(
        default,
        rename = "sourcePeriod",
        skip_serializing_if = "Option::is_none"
    )]
    source_period: Option<String>,
    #[serde(
        default,
        rename = "unitEvidence",
        skip_serializing_if = "Option::is_none"
    )]
    unit_evidence: Option<Value>,
    #[serde(default)]
    scope: String,
    #[serde(rename = "evidenceId")]
    evidence_id: String,
    #[serde(default)]
    quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    derivation: Option<Value>,
}

struct VerifiedEvidence {
    items: Vec<Value>,
    authorities: Vec<String>,
    all_have_locator: bool,
}

impl VerifiedEvidence {
    fn ctx(&self) -> crate::domain::checker::EvidenceContext {
        crate::domain::checker::EvidenceContext {
            authorities: self.authorities.clone(),
            all_have_locator: self.all_have_locator,
            count: self.items.len(),
        }
    }
    fn snapshot(&self) -> Vec<Value> {
        self.items.clone()
    }
}

/// Every reference must exist for this task and carry a usable locator.
fn verify_evidence(
    state: &AppState,
    id: &ExecIdentity,
    evidence: &[String],
) -> Result<VerifiedEvidence> {
    let mut items = Vec::new();
    let mut authorities = Vec::new();
    let mut all_have_locator = true;
    for ev in evidence {
        let row = state.db.read(|c| {
            get_json(
                c,
                "SELECT e.id, e.locator, e.quote, e.material_version_id, e.authority,
                        av.kind AS material_kind, av.name AS material_name, av.meta AS material_meta
                   FROM evidence e LEFT JOIN artifact_versions av ON av.id=e.material_version_id
                  WHERE e.id=? AND e.task_id=?",
                params![ev, id.task_id],
            )
        })?;
        let Some(row) = row else {
            bail!("证据 {} 不存在或不属于本任务", ev);
        };
        let locator: Value = row["locator"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let has_locator = locator
            .get("line")
            .and_then(Value::as_i64)
            .map(|v| v > 0)
            .unwrap_or(false)
            || locator.get("page").is_some();
        if !has_locator {
            all_have_locator = false;
        }
        let meta: Value = row["material_meta"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        // Authority is stamped when the evidence is created and re-derived here
        // only as a fallback (older rows). It is never taken from the request.
        let stored = row["authority"].as_str().unwrap_or("");
        let level = if matches!(stored, "A" | "B" | "C") {
            stored.to_string()
        } else {
            crate::source::authority_for(
                row["material_kind"].as_str().unwrap_or(""),
                &meta,
                row["material_name"].as_str().unwrap_or(""),
            )
            .to_string()
        };
        authorities.push(level);
        items.push(json!({
            "evidenceId": ev,
            "materialVersionId": row["material_version_id"],
            "locator": locator,
            "quote": row["quote"],
        }));
    }
    if !all_have_locator {
        bail!("引用的证据缺少可用定位（行号/页码），不能作为结论依据");
    }
    Ok(VerifiedEvidence {
        items,
        authorities,
        all_have_locator,
    })
}

/// Claims are the only accepted numeric input. Each claim must point at a cited
/// evidence id, so the number and the source cannot drift apart.
fn parse_claims(raw: &Value, verified: &VerifiedEvidence) -> Result<Vec<Claim>> {
    let mut out = Vec::new();
    let Some(items) = raw.as_array() else {
        return Ok(out);
    };
    let cited: std::collections::BTreeSet<String> = verified
        .items
        .iter()
        .filter_map(|item| item["evidenceId"].as_str().map(ToString::to_string))
        .collect();
    for item in items {
        if item.get("derivation").is_some() {
            bail!("派生指标只能通过 af_calculate 由冻结公式计算，不能提交自填计算链");
        }
        let metric = item["metric"].as_str().unwrap_or("").trim().to_string();
        if metric.is_empty() {
            bail!("claim 缺少 metric");
        }
        let Some(value) = item["value"].as_f64() else {
            bail!("claim {} 缺少数值 value", metric);
        };
        let evidence_id = item["evidenceId"].as_str().unwrap_or("").to_string();
        if evidence_id.is_empty() || !cited.contains(&evidence_id) {
            bail!(
                "claim {} 的 evidenceId 必须出现在本次 evidenceRefs 中",
                metric
            );
        }
        if let Some(header) = item.get("unitEvidence").filter(|v| !v.is_null()) {
            if !cited.contains(header["evidenceId"].as_str().unwrap_or("")) {
                bail!(
                    "claim {} 的单位表头 evidenceId 必须出现在本次 evidenceRefs 中",
                    metric
                );
            }
        }
        out.push(Claim {
            metric,
            value,
            unit: item["unit"].as_str().unwrap_or("").to_string(),
            entity: item["entity"].as_str().unwrap_or("").to_string(),
            period: item["period"].as_str().unwrap_or("").to_string(),
            source_period: item["sourcePeriod"].as_str().map(ToString::to_string),
            unit_evidence: item.get("unitEvidence").filter(|v| !v.is_null()).cloned(),
            scope: item["scope"].as_str().unwrap_or("").to_string(),
            evidence_id,
            quote: item["quote"].as_str().unwrap_or("").to_string(),
            derivation: None,
        });
    }
    Ok(out)
}

fn claims_to_facts(claims: &[Claim]) -> crate::domain::checker::FactSet {
    let mut facts = crate::domain::checker::FactSet::default();
    for claim in claims {
        facts.values.insert(claim.metric.clone(), claim.value);
    }
    facts
}

fn tool_knowledge_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    if args["kind"] == "contracts" {
        let items =
            crate::domain::contracts::view(&effective.rules, &effective.delivery.obligations);
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = 20;
        return Ok(
            json!({"revisionId":effective.revision_id,"packages":effective.domain_packages,"total":items.len(),"items":items.iter().skip(offset).take(limit).collect::<Vec<_>>(),"nextOffset":if offset+limit<items.len(){Some(offset+limit)}else{None},"meaning":"由冻结规则和履约义务编译的只读视图；按 ruleId 显式选择方法"}),
        );
    }
    let max_chars = args["maxChars"].as_u64().unwrap_or(12000).clamp(500, 40000) as usize;
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let target = args["id"].as_str().unwrap_or("");
    if !target.is_empty() {
        if let Some(rule) = effective.rules.iter().find(|rule| rule.id == target) {
            return Ok(
                json!({"id":rule.id,"kind":"formula-rule","title":rule.business_meaning,
                "authority":rule.authority,"status":rule.status,"sourceRef":rule.source_ref,
                "rule":rule,"content":serde_json::to_string_pretty(rule)?,"nextOffset":Value::Null}),
            );
        }
        let entry = effective
            .knowledge
            .iter()
            .find(|e| e.id == target)
            .ok_or_else(|| anyhow!("知识条目 {} 不存在", target))?;
        if !knowledge_visible(entry, &id.role) {
            bail!("知识条目 {} 未对角色 {} 开放", target, id.role);
        }
        let total = entry.text.chars().count();
        let slice: String = entry.text.chars().skip(offset).take(max_chars).collect();
        return Ok(json!({
            "id": entry.id,
            "title": entry.title,
            "kind": entry.kind,
            "authority": entry.authority,
            "status": entry.status,
            "asOf": entry.as_of,
            "sourceRef": entry.source_ref,
            "offset": offset,
            "totalChars": total,
            "nextOffset": if offset + slice.chars().count() < total { json!(offset + slice.chars().count()) } else { Value::Null },
            "content": slice,
        }));
    }
    let kind_filter = args["kind"].as_str().unwrap_or("");
    let items: Vec<Value> = effective
        .knowledge
        .iter()
        .filter(|e| knowledge_visible(e, &id.role))
        .filter(|e| kind_filter.is_empty() || e.kind == kind_filter)
        .map(|e| {
            json!({
                "id": e.id,
                "title": e.title,
                "kind": e.kind,
                "authority": e.authority,
                "status": e.status,
                "asOf": e.as_of,
                "chars": e.text.chars().count(),
            })
        })
        .collect();
    Ok(json!({
        "count": items.len(),
        "items": items,
        "calculationRules": effective.rules.iter().filter(|r|r.check=="formula").map(|r|json!({"id":r.id,"title":r.business_meaning,"claim":r.claim,"status":r.status})).collect::<Vec<_>>(),
        "hint": "用 af_knowledge_read 传知识或公式规则 id 读取正文/完整输入单位契约，大段知识按 offset/maxChars 分页",
    }))
}

/// Versions of dependency results a delivery relies on. A dependency must be
/// finished and accepted/verified before dependent work can be submitted.
fn dependency_refs_for(
    state: &AppState,
    task_id: &str,
    spec: &crate::task_contract::TaskSpec,
) -> Result<Vec<Value>> {
    let deps = spec.basis["deps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    let mut out = Vec::new();
    for dep in deps {
        // The dependency must still be finished under the current plan. An old
        // accepted result of a node that was reworked since cannot justify a
        // dependent delivery.
        let status: Option<String> = state.db.read(|c| {
            c.query_row(
                "SELECT status FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![task_id, dep, task_id],
                |r| r.get(0),
            )
            .optional()
        })?;
        if !matches!(
            status.as_deref(),
            Some("DONE") | Some("done") | Some("COMPLETED") | Some("completed")
        ) {
            bail!(
                "依赖节点 {} 当前状态为 {}，尚未完成并验收；不能提交依赖它的结果",
                dep,
                status.unwrap_or_else(|| "缺失".into())
            );
        }
        // Results own their node association (`execution_results.plan_node_id`):
        // one main execution can complete several self nodes, so executions are
        // not a reliable node index.
        let row = valid_result_for_node(&state.db.read_conn(), task_id, dep)?.ok_or_else(|| {
            anyhow!(
                "依赖节点 {} 尚未完成并验收，不能提交依赖它的结果；请等待其验收或先完成该节点",
                dep
            )
        })?;
        out.push(json!({
            "nodeId": dep,
            "resultId": row["id"],
            "version": row["version"],
            "standardDigest": row["standard_digest"],
            "contractId": row["task_contract_id"],
            "reviewState": row["review_state"],
        }));
    }
    Ok(out)
}

/// Load one accepted/verified module result for a delivery, proving it is still
/// the node's current applicable version and freezing its content and versions.
fn adopted_result(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
) -> Result<(Value, Vec<Value>, Value)> {
    adopted_result_cached(conn, task_id, result_id, &mut Default::default(), &mut Default::default())
}

fn adopted_result_cached(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
    valid: &mut std::collections::HashMap<String, Value>,
    valid_basis: &mut std::collections::HashSet<String>,
) -> Result<(Value, Vec<Value>, Value)> {
    let row = get_json(
        conn,
        "SELECT * FROM execution_results WHERE id=? AND task_id=?",
        params![result_id, task_id],
    )?
    .ok_or_else(|| anyhow!("模块结果 {} 不存在", result_id))?;
    let (_, candidate_scope) = verified_candidate(conn, task_id, &row)?;
    if !matches!(
        row["review_state"].as_str(),
        Some("ACCEPTED") | Some("VERIFIED")
    ) {
        bail!(
            "模块结果 {} 当前状态为 {}，只有已验收或已核验结果可以进入交付",
            result_id,
            row["review_state"].as_str().unwrap_or("缺失")
        );
    }
    let node = row["plan_node_id"].as_str().unwrap_or("");
    let current = if node.is_empty() {
        // Lightweight self verification has no DAG node, but still has an
        // immutable result identity and a task requirement version.
        require_lightweight_self_path(conn, task_id)?;
        let requirement: i64 = conn.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |r| r.get(0),
        )?;
        if row["delivery_mode"] != "SELF"
            || row["review_state"] != "VERIFIED"
            || row["requirement_version"].as_i64() != Some(requirement)
        {
            bail!("简单任务结果 {} 已不适用于当前需求，请重新核验", result_id);
        }
        None
    } else {
        let current = current_spec(conn, task_id, node)?
            .ok_or_else(|| anyhow!("模块结果 {} 所属节点已不在当前计划中", result_id))?;
        if !crate::task_contract::contract_is_current(
            &current,
            row["task_contract_id"].as_str().unwrap_or(""),
            row["standard_digest"].as_str().unwrap_or(""),
        ) {
            bail!("模块结果 {} 基于已被替代的契约，不能进入交付", result_id);
        }
        let current_result = valid_result_for_node_guard(conn, task_id, node, &mut Default::default(), valid, valid_basis)?;
        if current_result.as_ref().and_then(|r| r["id"].as_str()) != Some(result_id) {
            bail!(
                "模块结果 {} 不是节点 {} 当前适用结果；请使用最新版本",
                result_id,
                node
            );
        }
        Some(current)
    };
    let mut finding_ids: std::collections::BTreeSet<String> = Default::default();
    finding_ids.extend(result_finding_refs(&row));
    let mut evidence_ids: std::collections::BTreeSet<String> = Default::default();
    for eid in row["evidence_refs"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .unwrap_or_default()
    {
        evidence_ids.insert(eid);
    }
    for response in row["standard_responses"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
        .unwrap_or_default()
    {
        for eid in response["evidenceRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            evidence_ids.insert(eid.to_string());
        }
    }
    let bound = get_all_json(
        conn,
        "SELECT id, claims, evidence_refs FROM findings WHERE task_id=? AND result_id=?",
        params![task_id, result_id],
    )?;
    let mut claims = Vec::new();
    for finding in bound {
        if let Some(id) = finding["id"].as_str() {
            finding_ids.insert(id.to_string());
        }
        evidence_ids.extend(
            finding["evidence_refs"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                .unwrap_or_default(),
        );
        claims.extend(
            finding["claims"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                .unwrap_or_default(),
        );
    }
    for fid in &finding_ids {
        if let Some(finding) = get_json(
            conn,
            "SELECT id,claims,state,evidence_refs FROM findings WHERE id=? AND task_id=?",
            params![fid, task_id],
        )? {
            if finding["state"].as_str() != Some("CONFIRMED") {
                bail!("模块结果 {} 引用的结论 {} 已失效", result_id, fid);
            }
            evidence_ids.extend(
                finding["evidence_refs"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                    .unwrap_or_default(),
            );
            claims.extend(
                finding["claims"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                    .unwrap_or_default(),
            );
        }
    }
    let frozen: Value =
        serde_json::from_str(row["frozen"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
    let basis = candidate_scope.as_ref().unwrap_or(&frozen);
    if let Some(candidate) = &candidate_scope {
        verify_candidate_basis(conn, task_id, candidate)?;
    }
    // Frozen evidence/artifact identities must still describe the live records;
    // otherwise the result's basis is no longer applicable even if the body matches.
    for (eid, expected) in basis["evidence"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT digest,authority FROM evidence WHERE id=? AND task_id=?",
            params![eid, task_id],
        )?;
        let Some(live) = live else {
            bail!("模块结果 {} 引用的证据 {} 已不存在", result_id, eid);
        };
        if live["digest"] != expected["digest"] || live["authority"] != expected["authority"] {
            bail!("模块结果 {} 引用的证据 {} 已被替换，需重新提交", result_id, eid);
        }
    }
    for (artifact_id, expected) in basis["artifacts"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT a.current_version, v.blob_digest
               FROM artifacts a LEFT JOIN artifact_versions v
                 ON v.artifact_id=a.id AND v.version=a.current_version
              WHERE a.id=? AND a.task_id=?",
            params![artifact_id, task_id],
        )?;
        let Some(live) = live else {
            bail!("模块结果 {} 引用的产物 {} 已不存在", result_id, artifact_id);
        };
        if live["current_version"] != expected["version"]
            || live["blob_digest"] != expected["blobDigest"]
        {
            bail!("模块结果 {} 引用的产物 {} 版本已变化，需重新提交", result_id, artifact_id);
        }
    }
    for eid in basis["evidence"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
    {
        evidence_ids.insert(eid.to_string());
    }
    // The frozen payload is the published fact source. Live findings only
    // decide whether that payload is still applicable; they must not supply a
    // different claim value at assembly time.
    let frozen_claims: Vec<Value> = basis["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|finding| {
            finding["claims"]
                .as_array()
                .cloned()
                .or_else(|| {
                    finding["claims"]
                        .as_str()
                        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                })
                .unwrap_or_default()
        })
        .collect();
    if basis["findings"].is_array() {
        claims = frozen_claims;
        if candidate_scope.is_some() {
            // v2: every adopted identifier comes from the frozen candidate; live
            // rows only decide applicability. This prevents newly-added live
            // evidence references from leaking into the published sources.
            finding_ids = basis["findings"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|finding| finding["id"].as_str().map(str::to_string))
                .collect();
            evidence_ids = basis["evidence"]
                .as_object()
                .into_iter()
                .flat_map(|map| map.keys().cloned())
                .collect();
        }
    }
    let content: Value =
        serde_json::from_str(row["content"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
    let snapshot = json!({
        "resultId": result_id,
        "nodeId": node,
        "title": current.as_ref().map(|spec| spec.scope.as_str()).unwrap_or_else(|| row["summary"].as_str().unwrap_or("自做结果")),
        "version": row["version"],
        "reviewState": row["review_state"],
        "deliveryMode": row["delivery_mode"],
        "contractId": row["task_contract_id"],
        "standardDigest": row["standard_digest"],
        "findingIds": finding_ids.iter().cloned().collect::<Vec<_>>(),
        "evidenceIds": evidence_ids.iter().cloned().collect::<Vec<_>>(),
        "claimCount": claims.len(),
        "evidenceCount": evidence_ids.len(),
        "contentDigest": crate::candidate::legacy_content_digest(&content),
        "candidateDigest": row["candidate_digest"],
        "candidateSchema": row["candidate_schema"],
        "revisionOf": row["revision_of"],
        "executionId": row["execution_id"],
        "limitedReason": frozen["limitedReason"].clone(),
        "reviewPolicy": basis["reviewPolicy"],
    });
    Ok((snapshot, claims, content))
}

/// Read-only applicability for snapshots: a historical ACCEPTED row can still
/// be shown as accepted while `currentApplicable=false` explains why it cannot
/// be delivered now. Adoption itself remains the enforcing gate.
/// Batch reads share validation of upstream subtrees, only within this call.
/// No cache is stored across snapshots, tasks or mutations.
pub(crate) fn result_applicabilities(
    conn: &rusqlite::Connection,
    task_id: &str,
    ids: &[&str],
) -> std::collections::HashMap<String, (bool, Option<String>)> {
    let mut valid = Default::default();
    let mut valid_basis = Default::default();
    ids.iter().map(|id| ((*id).to_string(),
        result_applicability_cached(conn, task_id, id, &mut valid, &mut valid_basis)
            .unwrap_or((false, Some("无法判定当前适用性".into())))
    )).collect()
}

pub(crate) fn result_applicability(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
) -> Result<(bool, Option<String>)> {
    result_applicability_cached(conn, task_id, result_id, &mut Default::default(), &mut Default::default())
}

fn result_applicability_cached(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
    valid: &mut std::collections::HashMap<String, Value>,
    valid_basis: &mut std::collections::HashSet<String>,
) -> Result<(bool, Option<String>)> {
    let state: Option<String> = conn
        .query_row(
            "SELECT review_state FROM execution_results WHERE id=? AND task_id=?",
            params![result_id, task_id],
            |row| row.get(0),
        )
        .ok();
    match state.as_deref() {
        Some("ACCEPTED") | Some("VERIFIED") => match adopted_result_cached(conn, task_id, result_id, valid, valid_basis) {
            Ok(_) => Ok((true, None)),
            Err(error) => Ok((false, Some(error.to_string()))),
        },
        Some(other) => Ok((false, Some(format!("当前状态为 {other}")))),
        None => Ok((false, Some("结果不存在".into()))),
    }
}

/// No-node verification is reserved for a task without a current DAG. It must
/// not bypass responsibility or independent-review constraints of a plan.
fn require_lightweight_self_path(conn: &rusqlite::Connection, task_id: &str) -> Result<()> {
    let (nodes, effective): (i64, String) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM plan_nodes WHERE task_id=t.id AND plan_version=t.plan_version), effective_config FROM tasks t WHERE id=?",
        params![task_id], |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if nodes > 0 {
        bail!("任务已有计划，请指定 nodeId 按当前契约核验，不能绕过计划使用无节点自做结果");
    }
    let effective: crate::scenario::schema::EffectiveScenario = serde_json::from_str(&effective)?;
    if effective.build_report.as_ref().is_some_and(|report| {
        report
            .retained_modules
            .iter()
            .any(|module| module.requires_independent_review)
    }) {
        bail!("当前构建含独立复核要求，请先规划并选择适用 moduleId，不能通过无节点自做绕过复核");
    }
    Ok(())
}

/// Enforce the frozen template's required headings/tables for module sections.
/// This is intentionally scoped to sections bound to an adopted module; legacy
/// packages without a build contract keep their existing report path.
fn markdown_fence(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") {
        Some("```")
    } else if trimmed.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn markdown_indented_code(line: &str) -> bool {
    line.starts_with("    ") || line.starts_with('\t')
}

fn markdown_heading_matches(line: &str, heading: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with('#')
        && trimmed
            .trim_start_matches('#')
            .trim_start()
            .contains(heading)
}

/// A heading only counts when it is real Markdown structure, not text inside a
/// fenced code block. Template checks must not be satisfiable by example code.
fn markdown_heading_present(markdown: &str, heading: &str) -> bool {
    let mut fence: Option<&str> = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            }
            continue;
        }
        if let Some(marker) = markdown_fence(line) {
            fence = Some(marker);
            continue;
        }
        if markdown_indented_code(line) {
            continue;
        }
        if markdown_heading_matches(line, heading) {
            return true;
        }
    }
    false
}

fn markdown_cells(line: &str) -> Vec<&str> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect()
}

fn markdown_separator(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    if !trimmed.starts_with('|') {
        return None;
    }
    let cells = markdown_cells(trimmed);
    if cells.is_empty()
        || !cells.iter().all(|cell| {
            !cell.is_empty()
                && cell.contains('-')
                && cell.chars().all(|c| c == '-' || c == ':' || c == ' ')
        })
    {
        return None;
    }
    Some(cells.len())
}

fn markdown_data_row(line: &str) -> bool {
    if !line.trim().starts_with('|') || markdown_separator(line).is_some() {
        return false;
    }
    markdown_cells(line).iter().any(|cell| {
        !cell.is_empty() && !cell.chars().all(|c| c == '-' || c == ':' || c == ' ')
    })
}

/// Find a complete GFM table under the heading: header row, its separator row,
/// and at least one data row in the same contiguous block. A line that is not
/// part of the table ends it, so prose between pipe lines cannot be mistaken
/// for table structure.
fn markdown_table_under(markdown: &str, heading: &str, columns: &[String]) -> bool {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut fence: Option<&str> = None;
    let mut in_section = false;
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            }
            index += 1;
            continue;
        }
        if let Some(marker) = markdown_fence(lines[index]) {
            fence = Some(marker);
            index += 1;
            continue;
        }
        if markdown_indented_code(lines[index]) {
            index += 1;
            continue;
        }
        if trimmed.starts_with('#') {
            in_section = markdown_heading_matches(lines[index], heading);
            index += 1;
            continue;
        }
        if in_section && trimmed.starts_with('|') {
            let header = markdown_cells(lines[index]);
            let has_columns = columns
                .iter()
                .all(|column| header.iter().any(|cell| *cell == column.trim()));
            let separator = lines
                .get(index + 1)
                .and_then(|line| markdown_separator(line));
            if has_columns && separator == Some(header.len()) {
                let mut row = index + 2;
                while row < lines.len() && lines[row].trim().starts_with('|') {
                    if markdown_data_row(lines[row]) {
                        return true;
                    }
                    row += 1;
                }
            }
            // Skip the whole pipe block so a malformed header is not retried as
            // a data row later in the same block.
            while index < lines.len() && lines[index].trim().starts_with('|') {
                index += 1;
            }
            continue;
        }
        index += 1;
    }
    false
}

fn chart_point_has_value(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::String(text) => !text.trim().is_empty(),
        Value::Object(object) => ["value", "y", "v", "amount", "count"]
            .iter()
            .any(|key| object.get(*key).is_some_and(chart_point_has_value)),
        _ => false,
    }
}

fn chart_rows_have_value(rows: &[Value]) -> bool {
    rows.iter().any(chart_point_has_value)
}

/// Data the module renderer actually publishes. Top-level `data/points/values`
/// are not rendered by `delivery::module_markdown`; accepting them here would
/// let a chart pass the gate while its numbers disappear from the document.
fn chart_has_renderable_data(content: &Value) -> bool {
    content["charts"].as_array().is_some_and(|charts| {
        charts.iter().any(|chart| {
            let steps = chart["steps"].as_array().is_some_and(|steps| {
                steps
                    .iter()
                    .any(|step| step.as_str().is_some_and(|s| !s.trim().is_empty()))
            });
            let series = chart["series"].as_array().is_some_and(|series| {
                series.iter().any(|item| {
                    item["data"]
                        .as_array()
                        .is_some_and(|rows| chart_rows_have_value(rows))
                })
            });
            (steps || series)
                && ["xAxis", "yAxis", "labels", "categories", "title"]
                    .iter()
                    .any(|key| !chart[*key].is_null())
        })
    })
}

fn verify_document_sections(
    state: &AppState,
    task_id: &str,
    effective: &crate::scenario::schema::EffectiveScenario,
    sections: &Value,
    adopted: &[Value],
) -> Result<()> {
    let Some(sections) = sections.as_array().filter(|sections| !sections.is_empty()) else {
        bail!("DOCUMENT_SECTION_EMPTY：文档至少需要一个绑定模块的章节");
    };
    let Some(report) = &effective.build_report else {
        return Ok(());
    };
    let conn = state.db.read_conn();
    let mut seen_sections = std::collections::BTreeSet::new();
    for section in sections {
        let title = section["title"].as_str().unwrap_or("").trim();
        let ids: Vec<&str> = section["resultIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if ids.is_empty() {
            bail!("DOCUMENT_SECTION_EMPTY：章节 {title} 没有绑定模块");
        }
        let mut modules = std::collections::BTreeSet::new();
        for result_id in &ids {
            let snapshot = adopted
                .iter()
                .find(|item| item["resultId"].as_str() == Some(result_id))
                .ok_or_else(|| anyhow!("章节引用的结果 {result_id} 未被采用"))?;
            let node = snapshot["nodeId"].as_str().unwrap_or("");
            let module_id = current_spec(&conn, task_id, node)?
                .and_then(|spec| spec.module_id)
                .ok_or_else(|| anyhow!("章节 {title} 引用的结果没有模块身份"))?;
            modules.insert(module_id);
        }
        if modules.len() != 1 {
            bail!("DOCUMENT_SECTION_MIXED：章节 {title} 合并了多个责任模块，必须按冻结章节分别组装");
        }
        let module_id = modules.into_iter().next().unwrap();
        let module = report
            .retained_modules
            .iter()
            .find(|module| module.id == module_id)
            .ok_or_else(|| anyhow!("章节 {title} 的模块 {module_id} 不在构建保留模块中"))?;
        let Some(frozen_section) = effective
            .delivery
            .sections
            .iter()
            .find(|item| item.key == module.section_key)
        else {
            bail!(
                "TEMPLATE_SECTION_MAPPING_UNKNOWN：模块 {module_id} 的 sectionKey {} 不在冻结章节中",
                module.section_key
            );
        };
        // Module/section identity is checked above. A human-readable title
        // need not repeat the template word for word.
        let _ = frozen_section;
        if !seen_sections.insert(module.section_key.clone()) {
            bail!("DOCUMENT_SECTION_DUPLICATE：冻结章节 {} 被重复放入文档", module.section_key);
        }
    }
    for module in &report.retained_modules {
        if !seen_sections.contains(&module.section_key) {
            bail!(
                "DOCUMENT_SECTION_MISSING：构建必需模块 {} 的冻结章节 {} 未单独成章",
                module.id,
                module.section_key
            );
        }
    }
    Ok(())
}

fn verify_document_template(
    state: &AppState,
    task_id: &str,
    effective: &crate::scenario::schema::EffectiveScenario,
    adopted: &[Value],
    contents: &[Value],
) -> Result<()> {
    let module_flow = task_delivery_flow(state, task_id)
        .map(|(flow, _)| flow == "module")
        .unwrap_or(false);
    let conn = state.db.read_conn();
    let sections = effective
        .delivery
        .sections
        .iter()
        .filter(|section| section.required);
    if module_flow {
        let Some(report) = &effective.build_report else {
            bail!("BUILD_CONFIG_REQUIRED：模块交付任务缺少构建契约，不能跳过模板门禁");
        };
        let mut covered = std::collections::BTreeSet::new();
        for module in &report.retained_modules {
            let section_key = if module.section_key.trim().is_empty() {
                bail!(
                    "TEMPLATE_SECTION_MAPPING_MISSING：模块 {} 未声明 sectionKey，不能猜测章节",
                    module.id
                );
            } else {
                module.section_key.as_str()
            };
            let Some(section) = sections.clone().find(|section| section.key == section_key) else {
                bail!(
                    "TEMPLATE_SECTION_MAPPING_UNKNOWN：模块 {} 的 sectionKey {} 不在冻结交付章节中",
                    module.id,
                    section_key
                );
            };
            covered.insert(section_key.to_string());
            let Some((snapshot, content)) = adopted.iter().zip(contents).find(|(snapshot, _)| {
                let node = snapshot["nodeId"].as_str().unwrap_or("");
                current_spec(&conn, task_id, node)
                    .ok()
                    .flatten()
                    .and_then(|spec| spec.module_id)
                    .is_some_and(|module_id| module_id == module.id)
            }) else {
                bail!(
                    "DELIVERY_MODULE_MISSING：构建必需模块 {} 没有当前有效结果被采用；不能通过标记内部步骤或遗漏节点豁免",
                    module.id
                );
            };
            if snapshot["reviewPolicy"] == "semantic-v1" {
                // The reviewer saw the frozen presentation requirements and
                // final payload. Assembly preserves that accepted payload;
                // it must not re-grade its wording with substring tests.
                if !has_real_deliverable(content) {
                    bail!("模块 {} 没有可发布内容", module.id);
                }
                continue;
            }
            let markdown = crate::delivery::module_markdown(content);
            for heading in &section.required_headings {
                if !markdown_heading_present(&markdown, heading) {
                    bail!(
                        "TEMPLATE_HEADING_MISSING：模块 {}（章节 {}）缺少冻结模板小节“{}”",
                        module.id,
                        section.key,
                        heading
                    );
                }
            }
            for (heading, columns) in &section.required_tables {
                if !markdown_heading_present(&markdown, heading)
                    || !markdown_table_under(&markdown, heading, columns)
                {
                    bail!(
                        "TEMPLATE_TABLE_INVALID：模块 {} 的冻结表格“{}”缺少必需列或有效数据行：{}",
                        module.id,
                        heading,
                        columns.join("、")
                    );
                }
            }
            if section.require_chart && !chart_has_renderable_data(content) {
                bail!(
                    "TEMPLATE_CHART_INVALID：模块 {} 要求可渲染图表，但 content.charts 没有有效数据",
                    module.id
                );
            }
        }
        for section in sections {
            if !covered.contains(&section.key) && !section.gap_section {
                bail!(
                    "TEMPLATE_SECTION_MAPPING_MISSING：必需章节 {} 没有构建模块映射，不能静默跳过",
                    section.key
                );
            }
        }
        return Ok(());
    }
    // Historical/no-build path: still use structured heading/table checks, but
    // without requiring every section to be mapped to a build module.
    for section in sections {
        let mut matched = false;
        for (snapshot, content) in adopted.iter().zip(contents) {
            let node = snapshot["nodeId"].as_str().unwrap_or("");
            let spec = current_spec(&conn, task_id, node)?;
            if spec.as_ref().and_then(|spec| spec.module_id.as_deref())
                != Some(section.key.as_str())
            {
                continue;
            }
            matched = true;
            let markdown = crate::delivery::module_markdown(content);
            for heading in &section.required_headings {
                if !markdown_heading_present(&markdown, heading) {
                    bail!(
                        "文档采用的模块 {} 缺少冻结模板小节“{}”",
                        section.key,
                        heading
                    );
                }
            }
            for (heading, columns) in &section.required_tables {
                if !markdown_table_under(&markdown, heading, columns) {
                    bail!(
                        "冻结模板表格“{}”缺少必需列或有效数据行：{}",
                        heading,
                        columns.join("、")
                    );
                }
            }
            if section.require_chart && !chart_has_renderable_data(content) {
                bail!("模块 {} 要求可渲染图表，但内容没有有效图表数据", section.key);
            }
        }
        if !matched && !section.bind_findings.is_empty() {
            bail!("文档未提供冻结模板要求的模块章节“{}”", section.key);
        }
    }
    Ok(())
}

/// A document that adopts a module must publish the module's required metric
/// values, not just a claim reference. This is a content-completeness check;
/// it does not decide whether the interpretation is professionally correct.
fn verify_document_metric_values(
    state: &AppState,
    task_id: &str,
    adopted: &[Value],
    adopted_claims: &[(String, Vec<Value>)],
    contents: &[Value],
) -> Result<()> {
    for ((snapshot, (_, claims)), content) in adopted.iter().zip(adopted_claims).zip(contents) {
        if snapshot["reviewPolicy"] == "semantic-v1" {
            continue; // Units, rounding and semantic coverage were reviewed with the frozen payload.
        }
        let node = snapshot["nodeId"].as_str().unwrap_or("");
        let conn = state.db.read_conn();
        let Some(spec) = current_spec(&conn, task_id, node)? else {
            continue;
        };
        for standard in &spec.standards {
            for metric in &standard.metrics {
                let matching: Vec<&Value> = claims
                    .iter()
                    .filter(|claim| claim["metric"].as_str() == Some(metric.as_str()))
                    .collect();
                if matching.is_empty() {
                    bail!(
                        "文档采用的模块未提供标准 {} 要求的指标 {} 的已核验结论；请补充 claim 后重新提交",
                        standard.id,
                        metric
                    );
                }
                let module_text = crate::delivery::content_text(content);
                let present = matching.iter().any(|claim| {
                    let raw = crate::domain::checker::fmt_num(
                        (claim["value"].as_f64().unwrap_or(0.0) * 10000.0).round() / 10000.0,
                    );
                    let display = crate::report::value_text(claim);
                    module_text.contains(&raw) || module_text.contains(&display)
                });
                if !present {
                    bail!(
                        "文档缺少标准 {} 的已核验指标 {} 数值；不能只引用 claim 或写“已核实”，请把数值和单位写入模块正文",
                        standard.id,
                        metric
                    );
                }
            }
        }
    }
    Ok(())
}

/// Assemble a document strictly from adopted module payloads. No business text
/// is authored here; only headings, adoption metadata and the reference index.
fn assemble_delivery_document(
    state: &AppState,
    task_id: &str,
    title: &str,
    sections_arg: &Value,
    adopted: &[Value],
    contents: &[Value],
    adopted_claims: &[(String, Vec<Value>)],
) -> Result<(String, Vec<Value>, Vec<Value>)> {
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut used: std::collections::BTreeSet<String> = Default::default();
    for section in sections_arg.as_array().into_iter().flatten() {
        let heading = section["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("document sections 每项需要 title"))?;
        let ids: Vec<String> = section["resultIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if ids.is_empty() {
            bail!("document 章节「{}」没有绑定任何已定稿模块结果", heading);
        }
        let mut body = String::new();
        for rid in &ids {
            let index = adopted
                .iter()
                .position(|item| item["resultId"].as_str() == Some(rid))
                .ok_or_else(|| anyhow!("章节引用的模块结果 {} 未被列为采用结果", rid))?;
            if !used.insert(rid.clone()) {
                bail!("模块结果 {} 被重复放入多个章节", rid);
            }
            let markdown = crate::delivery::rendered_module_markdown(&contents[index], &adopted_claims[index].1)?;
            if markdown.trim().is_empty() {
                bail!("模块结果 {} 没有正文、表格或图表，不能组装为文档", rid);
            }
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(&markdown);
        }
        sections.push((heading.to_string(), body));
    }
    if sections.is_empty() {
        // Derive one section per adopted module when the caller did not split.
        for (index, item) in adopted.iter().enumerate() {
            let markdown = crate::delivery::rendered_module_markdown(&contents[index], &adopted_claims[index].1)?;
            if markdown.trim().is_empty() {
                bail!(
                    "模块结果 {} 没有正文、表格或图表，不能组装为文档",
                    item["resultId"].as_str().unwrap_or("")
                );
            }
            used.insert(item["resultId"].as_str().unwrap_or("").to_string());
            sections.push((
                item["title"].as_str().unwrap_or("模块").to_string(),
                markdown,
            ));
        }
    }
    if used.len() != adopted.len() {
        bail!(
            "文档章节未覆盖全部采用模块：已采用 {} 个，章节引用 {} 个",
            adopted.len(),
            used.len()
        );
    }
    // References come from the adopted result's complete evidence set: direct
    // standard-response evidence, top-level refs and finding/claim evidence.
    let mut evidence_ids: std::collections::BTreeSet<String> = Default::default();
    for item in adopted {
        evidence_ids.extend(
            item["evidenceIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string),
        );
    }
    let mut references = Vec::new();
    for eid in &evidence_ids {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT e.id, e.locator, e.created_at, e.authority, av.name AS source FROM evidence e LEFT JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=? AND e.task_id=?",
                params![eid, task_id],
            )
        })? {
            references.push(json!({
                "source": row["source"],
                "authority": row["authority"],
                "date": row["created_at"].as_str().unwrap_or("").split('T').next().unwrap_or(""),
                "locator": row["locator"].as_str().unwrap_or(""),
            }));
        }
    }
    let markdown = crate::delivery::assemble_markdown(title, &sections, adopted, &references);
    Ok((markdown, adopted.to_vec(), references))
}

/// Build the default chapters from the frozen module -> section mapping. The
/// caller may omit `sections`, but omission must not bypass the frozen titles:
/// defaults go through the same verification as explicit sections.
fn default_document_sections(
    state: &AppState,
    task_id: &str,
    effective: &crate::scenario::schema::EffectiveScenario,
    adopted: &[Value],
) -> Result<Value> {
    let report = effective
        .build_report
        .as_ref()
        .ok_or_else(|| anyhow!("BUILD_CONFIG_REQUIRED：模块交付缺少构建契约，不能生成默认章节"))?;
    let conn = state.db.read_conn();
    let mut sections = Vec::new();
    for item in adopted {
        let node = item["nodeId"].as_str().unwrap_or("");
        let module_id = current_spec(&conn, task_id, node)?
            .and_then(|spec| spec.module_id)
            .ok_or_else(|| anyhow!("采用结果 {} 没有模块身份，不能生成冻结章节", item["resultId"]))?;
        let module = report
            .retained_modules
            .iter()
            .find(|module| module.id == module_id)
            .ok_or_else(|| anyhow!("模块 {module_id} 不在构建保留模块中，不能生成冻结章节"))?;
        let section = effective
            .delivery
            .sections
            .iter()
            .find(|section| section.key == module.section_key)
            .ok_or_else(|| {
                anyhow!(
                    "TEMPLATE_SECTION_MAPPING_UNKNOWN：模块 {module_id} 的 sectionKey {} 不在冻结章节中",
                    module.section_key
                )
            })?;
        sections.push(json!({
            "title": section.title,
            "resultIds": [item["resultId"].clone()],
        }));
    }
    Ok(Value::Array(sections))
}

/// Forms the frozen build contract actually permits. A build declares that
/// document assembly is *available*, not that every task must produce a report.
fn build_delivery_forms(conn: &rusqlite::Connection, task_id: &str) -> Result<Vec<String>> {
    let raw: String = conn
        .query_row(
            "SELECT effective_config FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
        .unwrap_or_default();
    let effective: crate::scenario::schema::EffectiveScenario =
        serde_json::from_str(&raw).unwrap_or_default();
    let mut forms = std::collections::BTreeSet::new();
    if let Some(report) = effective.build_report {
        for module in report.retained_modules {
            for output in module.outputs {
                match output.as_str() {
                    "answer" | "calculation" | "material_check" | "operation" => {
                        forms.insert(output);
                    }
                    "document" | "report" => {
                        forms.insert("document".to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(forms.into_iter().collect())
}

fn deliverable_rows(conn: &rusqlite::Connection, task_id: &str) -> Result<Vec<Value>> {
    Ok(get_all_json(
        conn,
        "SELECT * FROM deliverables WHERE task_id=? ORDER BY created_at, rowid",
        params![task_id],
    )?)
}

/// Derive the whole-task status from the active deliverable set. An interim
/// answer may be DELIVERED, but it cannot mask a document still waiting for the
/// user or a delivery that needs review.
pub(crate) fn refresh_task_status_from_deliveries(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<String> {
    let current: String = conn.query_row(
        "SELECT status FROM tasks WHERE id=?",
        params![task_id],
        |row| row.get(0),
    )?;
    if matches!(current.as_str(), "STOPPED" | "STOPPING") {
        return Ok(current);
    }
    let rows = get_all_json(
        conn,
        "SELECT status FROM deliverables WHERE task_id=? AND status<>'SUPERSEDED'",
        params![task_id],
    )?;
    let next = if rows
        .iter()
        .any(|row| row["status"].as_str() == Some("NEEDS_REVIEW"))
    {
        "ACTIVE"
    } else if rows
        .iter()
        .any(|row| row["status"].as_str() == Some("READY"))
    {
        "REVIEWING"
    } else if !rows.is_empty()
        && rows
            .iter()
            .all(|row| row["status"].as_str() == Some("DELIVERED"))
    {
        "DELIVERED"
    } else if rows.is_empty() {
        "ACTIVE"
    } else {
        &current
    };
    if next != current {
        conn.execute(
            "UPDATE tasks SET status=?, updated_at=? WHERE id=?",
            params![next, now(), task_id],
        )?;
    }
    Ok(next.to_string())
}

/// Main-only delivery of a completed result. This is the phase-three completion
/// path: the task is finished by a frozen deliverable, not by report publication.
/// Shared completion gate for every delivery form. A task finishes only when
/// its planned work is finished and accepted; an interim answer is a message,
/// not a task completion.
pub(crate) fn delivery_gate(
    conn: &rusqlite::Connection,
    task_id: &str,
    form: &str,
    adopted: &[Value],
) -> Result<()> {
    if adopted.is_empty() {
        let current_results: i64 = conn.query_row(
            "SELECT COUNT(*) FROM execution_results r
              WHERE r.task_id=? AND r.review_state IN ('ACCEPTED','VERIFIED')
                AND (r.plan_node_id IN (SELECT node_id FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?))
                     OR (r.plan_node_id IS NULL AND r.delivery_mode='SELF' AND r.requirement_version=(SELECT requirement_version FROM tasks WHERE id=?)))",
            params![task_id, task_id, task_id, task_id],
            |row| row.get(0),
        )?;
        if current_results > 0 && matches!(form, "answer" | "material_check" | "calculation") {
            bail!(
                "任务已有 {} 个当前有效模块结果；本次 {} 交付不能省略 resultIds，必须采用已验收模块或明确按模块修订后重新交付",
                current_results,
                form
            );
        }
    }
    // A non-document form is an output format, not permission to skip module
    // acceptance. A build task must adopt a current result of one of its frozen
    // modules even when the requested output is a short answer or check.
    if task_module_flow(conn, task_id)?
        && matches!(form, "answer" | "material_check" | "calculation")
        && !scoped_work::focused_plan(conn, task_id)?
    {
        let modules = build_required_modules(conn, task_id)?.unwrap_or_default();
        let mut adopted_module = false;
        for item in adopted {
            let node = item["nodeId"].as_str().unwrap_or("");
            if let Some(spec) = current_spec(conn, task_id, node)? {
                if spec.module_id.as_deref().is_some_and(|module_id| {
                    modules.iter().any(|module| module.id == module_id)
                }) {
                    adopted_module = true;
                    break;
                }
            }
        }
        if !adopted_module {
            bail!(
                "DELIVERY_MODULE_RESULT_REQUIRED：构建任务的 {} 交付必须采用至少一个当前有效的已验收模块结果（resultIds），不能以“任务已完成”等说明跳过模块验收；可用模块：{}",
                form,
                modules
                    .iter()
                    .map(|module| module.id.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            );
        }
    }
    if scoped_work::focused_plan(conn, task_id)? && matches!(form, "answer" | "material_check" | "calculation") {
        scoped_work::require_scoped_results(conn, task_id, adopted)?;
    }
    let pending = pending_required_nodes(conn, task_id)?;
    if !pending.is_empty() {
        bail!(
            "任务仍有未完成模块：{}。当前内容可作为对话进展，但不能作为已交付任务；请先完成并验收",
            pending
                .iter()
                .map(|n| n["title"]
                    .as_str()
                    .unwrap_or(n["node_id"].as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("、")
        );
    }
    // Only submissions belonging to the current plan can block it. A removed
    // node's historical submission is superseded (kept for audit) and must not
    // become an unreviewable global blocker.
    let pending_results: i64 = conn.query_row(
        "SELECT COUNT(*) FROM execution_results r JOIN executions e ON e.id=r.execution_id
          WHERE r.task_id=? AND r.review_state='PENDING'
            AND e.plan_node_id IN (SELECT node_id FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?))",
        params![task_id, task_id, task_id],
        |r| r.get(0),
    )?;
    if pending_results > 0 {
        bail!(
            "仍有 {} 个待验收结果，任务不能先于模块验收完成",
            pending_results
        );
    }
    let pending_questions: i64 = conn.query_row(
        "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND kind IN ('question','approval')",
        params![task_id],
        |r| r.get(0),
    )?;
    if pending_questions > 0 {
        bail!(
            "仍有 {} 个待答复的业务问题/审批，不能确认交付",
            pending_questions
        );
    }
    if crate::delivery::is_document(form) {
        // Required user-facing modules must all be adopted; a complete document
        // cannot silently omit finished but required work.
        let nodes = get_all_json(
            conn,
            "SELECT node_id,title FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND lower(status) NOT IN ('cancelled','stale') ORDER BY node_id",
            params![task_id, task_id],
        )?;
        let adopted_nodes: std::collections::BTreeSet<String> = adopted
            .iter()
            .filter_map(|item| item["nodeId"].as_str().map(str::to_string))
            .collect();
        // Dependencies are not content coverage: a conclusion depending on the
        // financial analysis does not contain every required financial section.
        // Internal steps must be explicitly marked `deliveryRequired=false`.
        let mut missing = Vec::new();
        for node in nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            let spec = current_spec(conn, task_id, node_id)?;
            let required = spec
                .as_ref()
                .map(|spec| spec.basis["deliveryRequired"].as_bool().unwrap_or(true))
                .unwrap_or(true);
            if required && !adopted_nodes.contains(node_id) {
                missing.push(node["title"].as_str().unwrap_or(node_id).to_string());
            }
        }
        if !missing.is_empty() {
            bail!(
                "文档未覆盖本次必须交付的模块：{}。请采用这些模块，或在规划时明确标记为内部步骤",
                missing.join("、")
            );
        }
    }
    Ok(())
}

/// Normalize an operation receipt. HTTP/tool completion alone is not business
/// success: the nested business payload must explicitly succeed.
fn operation_receipt(conn: &rusqlite::Connection, task_id: &str, args: &Value) -> Result<Value> {
    let tool_call_id = args["receipt"]["toolCallId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow!("operation 交付必须提供实际回执 receipt.toolCallId；说明文字不能代替执行")
        })?;
    let call = get_json(
        conn,
        "SELECT id,task_id,execution_id,tool_name,state,operation_id,connection_id,result,error FROM tool_calls WHERE id=? AND task_id=?",
        params![tool_call_id, task_id],
    )?
    .ok_or_else(|| anyhow!("操作回执 {} 不存在于本任务", tool_call_id))?;
    if call["state"].as_str() != Some("COMPLETED") {
        bail!(
            "操作回执 {} 状态为 {}，未成功完成",
            tool_call_id,
            call["state"].as_str().unwrap_or("缺失")
        );
    }
    let tool_name = call["tool_name"].as_str().unwrap_or("");
    if !tool_name.ends_with("plugin_call") {
        bail!("操作回执必须来自领域操作工具，实际为 {}", tool_name);
    }
    let envelope: Value = call["result"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let http_ok = envelope["httpStatus"]
        .as_i64()
        .map(|status| (200..300).contains(&status))
        .unwrap_or(true);
    let effect = envelope["effect"].as_str().unwrap_or("");
    let business = if envelope.get("result").is_some() {
        &envelope["result"]
    } else {
        &envelope
    };
    let failed = business["success"].as_bool() == Some(false)
        || matches!(
            business["state"]
                .as_str()
                .or_else(|| business["status"].as_str()),
            Some("FAILED") | Some("ERROR") | Some("REJECTED") | Some("UNKNOWN") | Some("DENIED")
        )
        || business.get("error").is_some_and(|e| !e.is_null());
    let succeeded = business["success"].as_bool() == Some(true)
        || matches!(
            business["state"]
                .as_str()
                .or_else(|| business["status"].as_str()),
            Some("SUCCEEDED") | Some("SUCCESS") | Some("COMPLETED") | Some("OK")
        );
    if !http_ok || failed || !succeeded {
        bail!(
            "操作回执 {} 未证明业务成功（httpStatus={}, effect={}, business={}）；失败或未知状态不能作为交付",
            tool_call_id,
            envelope["httpStatus"],
            effect,
            business
        );
    }
    if let Some(requested) = args["effect"].as_str().filter(|e| !e.is_empty()) {
        if requested != effect {
            bail!(
                "操作回执的实际类型为 {}，与请求的 {} 不一致；读取完成不能证明写入完成",
                if effect.is_empty() { "未知" } else { effect },
                requested
            );
        }
    }
    Ok(json!({
        "toolCallId": tool_call_id,
        "toolName": tool_name,
        "operationId": call["operation_id"],
        "connectionId": call["connection_id"],
        "effect": if effect.is_empty() { Value::Null } else { json!(effect) },
        "httpStatus": envelope["httpStatus"],
        "businessState": business["state"].as_str().or_else(|| business["status"].as_str()),
        "state": call["state"],
        "resultDigest": crate::scenario::digest_text(&envelope.to_string()),
    }))
}

/// Current assembly stage for a task: active (read-only) or invalidated.
fn assembly_stage(conn: &rusqlite::Connection, task_id: &str) -> Result<Option<Value>> {
    Ok(get_json(
        conn,
        "SELECT * FROM task_assembly_stages WHERE task_id=? AND status IN ('active','invalidated') ORDER BY updated_at DESC, rowid DESC LIMIT 1",
        params![task_id],
    )?)
}

fn build_required_modules(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<Option<Vec<crate::domain::build::Module>>> {
    let effective: crate::scenario::schema::EffectiveScenario = {
        let raw: String = conn
            .query_row(
                "SELECT effective_config FROM tasks WHERE id=?",
                params![task_id],
                |row| row.get(0),
            )
            .unwrap_or_default();
        serde_json::from_str(&raw).unwrap_or_default()
    };
    Ok(effective
        .build_report
        .map(|report| report.retained_modules))
}

/// Unfinished plan nodes that still require a business delivery. Nodes marked
/// `deliveryRequired=false` are internal steps or pure export/formatting steps
/// and must not block assembly or final delivery.
pub(crate) fn pending_required_nodes(conn: &rusqlite::Connection, task_id: &str) -> Result<Vec<Value>> {
    let pending = get_all_json(
        conn,
        "SELECT node_id,title,status FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND lower(status) NOT IN ('done','completed','cancelled') ORDER BY node_id",
        params![task_id, task_id],
    )?;
    let mut required = Vec::new();
    for node in pending {
        let node_id = node["node_id"].as_str().unwrap_or("");
        let is_required = current_spec(conn, task_id, node_id)?
            .as_ref()
            .map(|spec| spec.basis["deliveryRequired"].as_bool().unwrap_or(true))
            .unwrap_or(true);
        if is_required {
            required.push(node);
        }
    }
    Ok(required)
}

/// Compute the adopted set only when every build-required module has exactly
/// one current node and a current valid result. Absence means "not ready".
fn assembly_adoption(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<Option<(String, Vec<Value>)>> {
    let Some(modules) = build_required_modules(conn, task_id)? else {
        return Ok(None);
    };
    let specs = get_all_json(
        conn,
        "SELECT node_id,module_id FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY node_id",
        params![task_id, task_id],
    )?;
    let requirement: i64 = conn.query_row(
        "SELECT requirement_version FROM tasks WHERE id=?",
        params![task_id],
        |row| row.get(0),
    )?;
    let plan_version: i64 = conn.query_row(
        "SELECT plan_version FROM tasks WHERE id=?",
        params![task_id],
        |row| row.get(0),
    )?;
    let mut refs = Vec::new();
    let mut valid = Default::default();
    let mut valid_basis = Default::default();
    for module in modules {
        let nodes: Vec<&Value> = specs
            .iter()
            .filter(|spec| spec["module_id"].as_str() == Some(module.id.as_str()))
            .collect();
        if nodes.len() != 1 {
            return Ok(None);
        }
        let node = nodes[0]["node_id"].as_str().unwrap_or("");
        let Some(result) = valid_result_for_node_guard(conn, task_id, node, &mut Default::default(), &mut valid, &mut valid_basis)? else {
            return Ok(None);
        };
        refs.push(json!({
            "moduleId": module.id,
            "sectionKey": module.section_key,
            "nodeId": node,
            "resultId": result["id"],
            "version": result["version"],
            "candidateDigest": result["candidate_digest"],
            "contractId": result["task_contract_id"],
        }));
    }
    refs.sort_by(|a, b| a["moduleId"].as_str().cmp(&b["moduleId"].as_str()));
    // Build modules are not the whole plan. A synthesis or other mandatory
    // business node planned outside the build must finish before the read-only
    // assembly stage starts; otherwise it can no longer submit its result.
    // Pure export/formatting nodes are excluded explicitly with
    // `deliveryRequired=false` because they are the delivery step itself.
    if !pending_required_nodes(conn, task_id)?.is_empty() {
        return Ok(None);
    }
    let fingerprint = crate::scenario::digest_text(
        &json!({"requirement": requirement, "plan": plan_version, "refs": refs}).to_string(),
    );
    Ok(Some((fingerprint, refs)))
}

/// Enter, keep, exit or invalidate the versioned assembly stage. The stage is
/// bound to requirement/plan/adopted versions; a different fingerprint creates
/// a new stage, while an invalidated stage with the same fingerprint stays
/// invalidated until a module revision changes it.
pub(crate) fn refresh_assembly_stage(state: &AppState, task_id: &str) -> Result<()> {
    let flow = task_delivery_flow(state, task_id)?.0;
    let adoption = {
        let conn = state.db.read_conn();
        if flow == "module" {
            assembly_adoption(&conn, task_id)?
        } else {
            None
        }
    };
    state.db.write(|tx| {
        let existing = assembly_stage(&tx.tx, task_id)?;
        let requirement: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        let plan_version: i64 = tx.tx.query_row(
            "SELECT plan_version FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        match adoption {
            Some((fingerprint, refs)) => {
                if let Some(row) = &existing {
                    if row["status"].as_str() == Some("invalidated") {
                        // A late business write invalidated assembly. Merely
                        // reopening nodes, toggling their status or replanning
                        // unchanged contracts must keep that constraint. Only a
                        // different accepted module result version is a real
                        // revision and may start a fresh stage.
                        let previous: Option<Vec<Value>> = serde_json::from_str(
                            row["adopted_refs"].as_str().unwrap_or("[]"),
                        )
                        .ok();
                        if previous.as_deref() == Some(refs.as_slice()) {
                            // Keep the original invalidation time so an
                            // explicit later rework can be recognized as the
                            // revision that releases the constraint.
                            tx.tx.execute(
                                "UPDATE task_assembly_stages
                                    SET requirement_version=?,plan_version=?,fingerprint=?,adopted_refs=?
                                  WHERE id=? AND status='invalidated'",
                                params![
                                    requirement,
                                    plan_version,
                                    fingerprint,
                                    serde_json::to_string(&refs)?,
                                    row["id"].as_str().unwrap_or("")
                                ],
                            )?;
                            return Ok(());
                        }
                    } else if row["fingerprint"].as_str() == Some(fingerprint.as_str()) {
                        return Ok(());
                    }
                }
                if let Some(row) = existing {
                    tx.tx.execute(
                        "UPDATE task_assembly_stages SET status='exited',exit_reason='superseded',updated_at=? WHERE id=?",
                        params![now(), row["id"].as_str().unwrap_or("")],
                    )?;
                }
                tx.tx.execute(
                    "INSERT INTO task_assembly_stages (id,task_id,requirement_version,plan_version,fingerprint,adopted_refs,status,exit_reason,created_at,updated_at)
                     VALUES (?,?,?,?,?,?, 'active',NULL,?,?)",
                    params![new_id("asm"), task_id, requirement, plan_version, fingerprint, serde_json::to_string(&refs)?, now(), now()],
                )?;
            }
            None => {
                if let Some(row) = existing {
                    // Keep an invalidated stage visible while modules are being
                    // revised; do not turn it into "no stage" (which the next
                    // refresh would replace with an active one).
                    if row["status"].as_str() == Some("invalidated") {
                        // An explicit rework of an adopted module opens the
                        // revision path. Status toggles or unchanged replanning
                        // do not; they keep the invalidation constraint.
                        let previous: Vec<Value> = serde_json::from_str(
                            row["adopted_refs"].as_str().unwrap_or("[]"),
                        )
                        .unwrap_or_default();
                        let invalidated_at = row["updated_at"].as_str().unwrap_or("");
                        let mut revising = false;
                        for item in &previous {
                            let node = item["nodeId"].as_str().unwrap_or("");
                            if node.is_empty() {
                                continue;
                            }
                            let count: i64 = tx.tx.query_row(
                                "SELECT COUNT(*) FROM result_reviews rr
                                   JOIN execution_results r ON r.id=rr.result_id
                                  WHERE rr.task_id=? AND rr.decision='rework'
                                    AND rr.created_at>=? AND r.plan_node_id=?",
                                params![task_id, invalidated_at, node],
                                |row| row.get(0),
                            )?;
                            if count > 0 {
                                revising = true;
                                break;
                            }
                        }
                        if revising {
                            tx.tx.execute(
                                "UPDATE task_assembly_stages SET status='exited',exit_reason='module_rework',updated_at=? WHERE id=?",
                                params![now(), row["id"].as_str().unwrap_or("")],
                            )?;
                        }
                        return Ok(());
                    }
                    tx.tx.execute(
                        "UPDATE task_assembly_stages SET status='exited',exit_reason='modules_incomplete',updated_at=? WHERE id=?",
                        params![now(), row["id"].as_str().unwrap_or("")],
                    )?;
                }
            }
        }
        Ok(())
    })
}

fn invalidate_assembly_stage(state: &AppState, task_id: &str, reason: &str) -> Result<()> {
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE task_assembly_stages SET status='invalidated',exit_reason=?,updated_at=? WHERE task_id=? AND status='active'",
            params![reason, now(), task_id],
        )?;
        Ok(())
    })
}

fn require_active_assembly_stage(state: &AppState, task_id: &str, action: &str) -> Result<()> {
    let flow = task_delivery_flow(state, task_id)?.0;
    if flow != "module" {
        return Ok(());
    }
    let stage = {
        let conn = state.db.read_conn();
        assembly_stage(&conn, task_id)?
    };
    let Some(stage) = stage else {
        let conn = state.db.read_conn();
        let nodes = get_all_json(&conn,
            "SELECT node_id,title,status FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY node_id",
            params![task_id,task_id])?;
        let mut blockers = Vec::new();
        for node in nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            let spec = current_spec(&conn, task_id, node_id)?;
            if spec.as_ref().is_some_and(|s| s.basis["deliveryRequired"] == false) { continue; }
            if valid_result_for_node(&conn,task_id,node_id)?.is_none() {
                let reason = dependency_blocker(&conn,task_id,node_id)?.unwrap_or_else(||
                    "尚无当前适用的已验收结果，请核对该节点的候选、证据和依赖版本".into());
                blockers.push(format!("{}（{}）：{}", node["title"].as_str().unwrap_or(node_id),node_id,reason));
            }
        }
        if blockers.is_empty() {
            blockers.push("构建必需模块与计划映射不完整，请核对模块承接关系".into());
        }
        bail!("DELIVERY_MODULES_INCOMPLETE：{action}受阻：{}。沿用原验收标准，仅复核受影响节点；不要把依赖复核当成需求变更或重做全部成果。",blockers.join("；"));
    };
    if stage["status"].as_str() == Some("invalidated") {
        bail!(
            "ASSEMBLY_INVALIDATED：组装阶段已因新的业务写入失效（{}）；请退回责任模块修订后重新进入",
            stage["exit_reason"].as_str().unwrap_or("未知原因")
        );
    }
    Ok(())
}

/// Re-check the assembly stage inside the final write transaction. The
/// preflight check runs outside the transaction, so a late invalidation or a
/// changed adoption fingerprint must be caught again before confirmation or
/// archive is committed.
pub(crate) fn require_assembly_not_invalidated(
    conn: &rusqlite::Connection,
    task_id: &str,
    action: &str,
) -> Result<()> {
    if let Some(stage) = assembly_stage(conn, task_id)? {
        if stage["status"].as_str() == Some("invalidated") {
            bail!(
                "ASSEMBLY_INVALIDATED：组装阶段已失效（{}）；{action}前必须退回责任模块修订并重新进入组装，不能切换输出形式绕过",
                stage["exit_reason"].as_str().unwrap_or("未知原因")
            );
        }
    }
    Ok(())
}

pub(crate) fn require_current_assembly(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<()> {
    if !task_module_flow(conn, task_id)? {
        return Ok(());
    }
    let Some((fingerprint, _)) = assembly_adoption(conn, task_id)? else {
        bail!("DELIVERY_MODULES_INCOMPLETE：确认前必须以当前模块结果重新进入组装阶段");
    };
    let Some(stage) = assembly_stage(conn, task_id)? else {
        bail!("DELIVERY_MODULES_INCOMPLETE：确认前必须以当前模块结果重新进入组装阶段");
    };
    if stage["status"].as_str() == Some("invalidated") {
        bail!(
            "ASSEMBLY_INVALIDATED：组装阶段已失效（{}）；请退回责任模块修订后重新组装",
            stage["exit_reason"].as_str().unwrap_or("未知原因")
        );
    }
    if stage["fingerprint"].as_str() != Some(fingerprint.as_str()) {
        bail!("ASSEMBLY_STALE：采用模块或计划版本已变化，必须以当前版本重新组装后再确认");
    }
    Ok(())
}

fn tool_deliver(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_deliver is main-only");
    }
    let form = crate::delivery::normalize_form(args["form"].as_str().unwrap_or(""))?;
    let is_document = crate::delivery::is_document(&form);
    let delivery_flow = task_delivery_flow(state, &id.task_id)?.0;
    let focused_answer = matches!(form.as_str(), "answer" | "calculation" | "material_check")
        && scoped_work::focused_plan(&state.db.read_conn(), &id.task_id)?;
    if delivery_flow == "module" && !is_document && !focused_answer {
        let forms = build_delivery_forms(&state.db.read_conn(), &id.task_id)?;
        if !forms.iter().any(|allowed| allowed == &form) {
            bail!(
                "DELIVERY_FORM_NOT_SUPPORTED：冻结构建未允许 {} 交付；可用形式：{}。如果确实需要报告，请使用文档交付并采用已验收模块",
                form,
                forms.join(" / ")
            );
        }
    }
    refresh_assembly_stage(state, &id.task_id)?;
    if is_document {
        require_active_assembly_stage(state, &id.task_id, "文档交付")?;
    } else {
        let conn = state.db.read_conn();
        require_assembly_not_invalidated(&conn, &id.task_id, "非文档交付")?;
    }
    let title = args["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(match form.as_str() {
            "answer" => "直接答复",
            "calculation" => "计算结果",
            "material_check" => "材料检查",
            "operation" => "操作回执",
            _ => "交付文档",
        })
        .to_string();
    if title.contains('\n') || title.contains('\r') || title.chars().count() > 200 {
        bail!("交付标题必须是单行纯文本（不超过 200 字符），不能插入 Markdown 标题或业务正文");
    }
    if let Some(sections) = args["sections"].as_array() {
        for section in sections {
            if section["title"].as_str().is_some_and(|value| {
                value.contains('\n') || value.contains('\r') || value.chars().count() > 200
            }) {
                bail!("章节标题必须是单行纯文本，不能插入业务正文");
            }
        }
    }
    let result_ids: Vec<String> = args["resultIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let mut adopted = Vec::new();
    let mut contents = Vec::new();
    let mut all_claims: Vec<Value> = Vec::new();
    let mut adopted_claims: Vec<(String, Vec<Value>)> = Vec::new();
    {
        let conn = state.db.read_conn();
        let mut seen = std::collections::BTreeSet::new();
        for rid in &result_ids {
            if !seen.insert(rid.clone()) {
                bail!("resultIds 重复：{}", rid);
            }
            let (snapshot, claims, content) = adopted_result(&conn, &id.task_id, rid)?;
            all_claims.extend(claims.clone());
            adopted_claims.push((rid.clone(), claims));
            adopted.push(snapshot);
            contents.push(content);
        }
        delivery_gate(&conn, &id.task_id, &form, &adopted)?;
    }
    let conflicts = crate::delivery::claim_conflicts(&adopted_claims);
    if !conflicts.is_empty() {
        bail!(
            "组装发现跨模块业务冲突，不能以交付形式发布；请退回责任模块修订：{}",
            serde_json::to_string(&conflicts).unwrap_or_default()
        );
    }
    let limited_reasons: Vec<Value> = adopted
        .iter()
        .filter_map(|row| {
            row["limitedReason"]
                .as_str()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(|reason| {
                    json!({
                        "resultId": row["resultId"],
                        "nodeId": row["nodeId"],
                        "reason": reason,
                    })
                })
        })
        .collect();
    let limited = !limited_reasons.is_empty();
    let limited_review_reason = limited.then(|| {
        crate::domain::adapter::business_text(crate::domain::adapter::BusinessText::RestrictedDelivery).replace("{}", &limited_reasons
            .iter().filter_map(|item| item["reason"].as_str()).collect::<Vec<_>>().join("；"))
    });

    let mut content = json!({"note": args["note"]});
    let mut receipt_snapshot = Value::Null;
    match form.as_str() {
        "answer" => {
            let text = args["text"].as_str().unwrap_or("").trim();
            if text.is_empty() {
                bail!("answer 交付需要 text（直接答复内容）");
            }
            let text = crate::report::render_claim_text(text, &all_claims)?;
            // Lightweight answers use the same factual gate as module content.
            // Omitting resultIds must not allow invented business values.
            verify_content_numbers(
                state,
                &id.task_id,
                &json!({"body":text,"allowedLiterals":args["allowedLiterals"]}),
                &all_claims,
            )?;
            content["text"] = json!(text);
        }
        "calculation" => {
            let has_claim = adopted_claims.iter().any(|(_, claims)| !claims.is_empty());
            if result_ids.is_empty() || !has_claim {
                bail!(
                    "calculation 交付必须引用已验收/已核验的计算结果（含已确认指标）；不能只写说明文字"
                );
            }
            if args.get("text").is_some_and(|value| !value.is_null())
                || args.get("data").is_some_and(|value| !value.is_null())
            {
                bail!(
                    "calculation 交付从冻结结果生成，不接受另行传入 text/data；如需改变数值或解释，请修订并重新验收模块"
                );
            }
            let mut data = serde_json::Map::new();
            for item in &contents {
                if let Some(object) = item["data"].as_object() {
                    for (key, value) in object {
                        data.insert(key.clone(), value.clone());
                    }
                }
            }
            data.insert(
                "metrics".into(),
                json!(all_claims
                    .iter()
                    .map(|claim| json!({
                        "metric": claim["metric"],
                        "value": claim["value"],
                        "unit": claim["unit"],
                        "entity": claim["entity"],
                        "period": claim["period"],
                        "scope": claim["scope"],
                    }))
                    .collect::<Vec<_>>()),
            );
            content["data"] = Value::Object(data);
            // Preserve the verified explanation (formula, inputs and limits),
            // rather than reducing a calculation to an unexplained metric list.
            content["explanations"] = json!(contents
                .iter()
                .filter_map(|item| item["body"].as_str())
                .filter(|body| !body.trim().is_empty())
                .collect::<Vec<_>>());
        }
        "material_check" => {
            if !result_ids.is_empty() {
                if args["checks"]
                    .as_array()
                    .is_some_and(|checks| !checks.is_empty())
                {
                    bail!("material_check 已引用模块结果时，检查项应从模块内容生成，不接受另行传入 checks");
                }
                let mut compiled = Vec::new();
                for item in &contents {
                    for check in item["checks"].as_array().into_iter().flatten() {
                        compiled.push(check.clone());
                    }
                    if item["check"].is_object() {
                        compiled.push(item["check"].clone());
                    }
                }
                if compiled.is_empty() {
                    bail!("材料检查模块没有提交 checks/check 结果，不能作为检查交付");
                }
                content["checks"] = json!(compiled);
            } else {
                let checks = args["checks"]
                    .as_array()
                    .filter(|checks| !checks.is_empty())
                    .ok_or_else(|| {
                        anyhow!("material_check 交付必须引用已完成的检查结果或提供 checks 清单")
                    })?;
                verify_content_numbers(
                    state,
                    &id.task_id,
                    &json!({"checks":checks,"allowedLiterals":args["allowedLiterals"]}),
                    &[],
                )?;
                content["checks"] = json!(checks);
            }
        }
        "operation" => {
            let receipt = operation_receipt(&state.db.read_conn(), &id.task_id, args)?;
            receipt_snapshot = receipt.clone();
            content["receipt"] = receipt;
        }
        "document" | "report" => {
            if result_ids.is_empty() {
                bail!("{} 交付必须采用已定稿模块结果（resultIds）", form);
            }
            if args.get("text").is_some_and(|t| !t.is_null()) {
                bail!("文档交付不允许另行撰写业务正文；请把结论作为模块交付并通过 resultIds 采用");
            }
        }
        _ => unreachable!(),
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario missing"))?;
    let (markdown, sections_meta, references) = if is_document && delivery_flow == "module" {
        let explicit = args["sections"]
            .as_array()
            .is_some_and(|sections| !sections.is_empty());
        let document_sections = if explicit {
            args["sections"].clone()
        } else {
            default_document_sections(state, &id.task_id, &effective, &adopted)?
        };
        verify_document_sections(state, &id.task_id, &effective, &document_sections, &adopted)?;
        let (markdown, adopted_meta, references) = assemble_delivery_document(
            state,
            &id.task_id,
            &title,
            &document_sections,
            &adopted,
            &contents,
            &adopted_claims,
        )?;
        verify_document_metric_values(state, &id.task_id, &adopted, &adopted_claims, &contents)?;
        let sections: Vec<Value> = document_sections
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, section)| {
                let ids: Vec<String> = section["resultIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                let sections_findings: Vec<String> = adopted_meta
                    .iter()
                    .filter(|item| ids.iter().any(|id| item["resultId"].as_str() == Some(id)))
                    .flat_map(|item| {
                        item["findingIds"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|fid| fid.as_str().map(str::to_string))
                    })
                    .collect();
                json!({
                    "key": format!("m{}", index + 1),
                    "title": section["title"],
                    "status": "done",
                    "findingIds": sections_findings,
                    "resultIds": ids,
                })
            })
            .collect();
        content["sections"] = json!(sections);
        content["markdownDigest"] = json!(crate::scenario::digest_text(&markdown));
        verify_document_template(state, &id.task_id, &effective, &adopted, &contents)?;
        (markdown, sections, references)
    } else if is_document {
        let (markdown, adopted_meta, references) = assemble_delivery_document(
            state,
            &id.task_id,
            &title,
            &args["sections"],
            &adopted,
            &contents,
            &adopted_claims,
        )?;
        verify_document_metric_values(state, &id.task_id, &adopted, &adopted_claims, &contents)?;
        let sections: Vec<Value> = args["sections"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, section)| {
                let ids: Vec<String> = section["resultIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                let sections_findings: Vec<String> = adopted_meta
                    .iter()
                    .filter(|item| ids.iter().any(|id| item["resultId"].as_str() == Some(id)))
                    .flat_map(|item| {
                        item["findingIds"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|fid| fid.as_str().map(str::to_string))
                    })
                    .collect();
                json!({
                    "key": format!("m{}", index + 1),
                    "title": section["title"],
                    "status": "done",
                    "findingIds": sections_findings,
                    "resultIds": ids,
                })
            })
            .collect();
        content["sections"] = json!(sections);
        content["markdownDigest"] = json!(crate::scenario::digest_text(&markdown));
        verify_document_template(state, &id.task_id, &effective, &adopted, &contents)?;
        (markdown, sections, references)
    } else {
        (String::new(), Vec::new(), Vec::new())
    };
    if limited {
        content["limited"] = json!(true);
        content["limitedReasons"] = json!(limited_reasons);
    }
    let requirement_version = state.db.requirement_version(&id.task_id)?;
    let plan_version = task_row(&state.db, &id.task_id)?["plan_version"].clone();
    let source_message_id = state.db.read(|conn| {
        Ok(get_json(conn,"SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id])?
            .map(|row|row["id"].clone()).unwrap_or(Value::Null))
    })?;
    let snapshot = json!({
        "form": form,
        "limited": limited,
        "limitedReasons": limited_reasons,
        "adopted": adopted,
        "references": references,
        "scenario": {
            "revisionId": effective.revision_id,
            "digest": effective.digest,
            "templateDigest": crate::scenario::digest_text(&format!("{}\n{}", effective.delivery.template, effective.delivery.summary)),
        },
        "requirementVersion": requirement_version,
        "planVersion": plan_version,
        "sourceMessageId": source_message_id,
        "receipt": receipt_snapshot,
        "conflicts": [],
    });
    let digest = crate::scenario::digest_text(
        &json!({"form": form, "title": title, "content": content, "snapshot": snapshot})
            .to_string(),
    );
    let deliverable_id = new_id("dlv");
    let _publication = state.blobs.publication();
    crate::deletion::require_live_task(&state.db, &id.task_id)?;
    let artifact = if is_document {
        let (blob_digest, size) = state.blobs.put_text(&markdown)?;
        Some((blob_digest, size))
    } else {
        None
    };
    let snapshot_string = snapshot.to_string();
    let content_string = content.to_string();
    let result_refs = json!(adopted);
    state.db.write(|tx| {
        // Re-run the whole gate inside the write transaction: adoption, plan
        // completion, pending results and required coverage may have changed
        // between the read above and this write. A document must also prove
        // the assembly stage is still current before any artifact row exists.
        if is_document {
            require_current_assembly(&tx.tx, &id.task_id)?;
        } else {
            require_assembly_not_invalidated(&tx.tx, &id.task_id, "非文档交付")?;
        }
        delivery_gate(&tx.tx, &id.task_id, &form, &adopted)?;
        let current_requirement: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |r| r.get(0),
        )?;
        let current_plan: i64 = tx.tx.query_row(
            "SELECT plan_version FROM tasks WHERE id=?",
            params![id.task_id],
            |r| r.get(0),
        )?;
        if current_requirement != requirement_version
            || plan_version.as_i64() != Some(current_plan)
        {
            bail!("需求或计划在交付过程中已变化，请重新确认采用版本后重试");
        }
        for (index, rid) in result_ids.iter().enumerate() {
            let (snapshot, _, _) = adopted_result(&tx.tx, &id.task_id, rid)?;
            if snapshot["contentDigest"] != adopted[index]["contentDigest"]
                || snapshot["version"] != adopted[index]["version"]
                || snapshot["contractId"] != adopted[index]["contractId"]
            {
                bail!("模块 {} 在交付过程中发生变化，请重新确认采用版本后重试", rid);
            }
        }
        if let Some(existing) = get_json(
            &tx.tx,
            "SELECT id,form,status FROM deliverables WHERE task_id=? AND digest=? AND status IN ('READY','DELIVERED') ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![id.task_id, digest],
        )? {
            return Ok(json!({
                "deliverableId": existing["id"],
                "status": "EXISTING",
                "form": existing["form"],
                "digest": digest,
            }));
        }
        let rows = deliverable_rows(&tx.tx, &id.task_id)?;
        let explicit_revision = args.get("revisionOf").and_then(Value::as_str);
        if let Some(parent) = explicit_revision {
            if !rows.iter().any(|row| row["id"] == parent && row["status"] != "SUPERSEDED") {
                bail!("修订目标不是本任务的有效成果，请选择该成果的最新版本");
            }
        }
        // Same output format alone does not make a later question a revision.
        // Preserve existing work/review replacement semantics, while independent
        // conversational answers remain separate deliverables.
        let replaced: Vec<&Value> = rows.iter().rev().filter(|row| {
            if !matches!(row["status"].as_str(), Some("READY") | Some("DELIVERED") | Some("NEEDS_REVIEW")) {
                return false;
            }
            let old_form = row["form"].as_str().unwrap_or("");
            let old_snapshot: Value = row["snapshot"].as_str()
                .and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or(Value::Null);
            if let Some(parent) = explicit_revision { return row["id"] == parent; }
            let same_context = source_message_id.is_string() && old_snapshot["sourceMessageId"] == source_message_id;
            let shared_work = old_snapshot["adopted"].as_array().into_iter().flatten().any(|old| adopted.iter().any(|new|
                old["resultId"].is_string() && old["resultId"] == new["resultId"] ||
                old["nodeId"].is_string() && old["nodeId"] == new["nodeId"]
                    && old_snapshot["planVersion"] == plan_version));
            let legacy_context = source_message_id.is_null() && old_snapshot["sourceMessageId"].is_null();
            let replacing_invalid = row["status"] == "NEEDS_REVIEW" && old_snapshot["requirementVersion"].as_i64().is_some_and(|v|v != requirement_version);
            replacing_invalid || ((same_context || shared_work || legacy_context)
                && (old_form == form || (is_document && crate::delivery::is_document(old_form))))
        }).collect();
        let revision_of = replaced.first().and_then(|row| row["id"].as_str().map(str::to_string));
        for previous in replaced {
            tx.tx.execute(
                "UPDATE deliverables SET status='SUPERSEDED', superseded_by=? WHERE id=? AND status IN ('READY','DELIVERED','NEEDS_REVIEW')",
                params![deliverable_id, previous["id"].as_str().unwrap_or("")],
            )?;
        }
        let mut artifact_version_id = Value::Null;
        if let Some((blob_digest, size)) = &artifact {
            let version_id = new_id("artv");
            let existing: Option<(String, i64)> = tx.tx.query_row(
                "SELECT id,current_version FROM artifacts WHERE task_id=? AND kind='report' ORDER BY created_at LIMIT 1",
                params![id.task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).ok();
            let (artifact_id, version) = if let Some((aid, cur)) = existing {
                let v = cur + 1;
                tx.tx.execute("UPDATE artifacts SET current_version=?, name=? WHERE id=?", params![v, title, aid])?;
                (aid, v)
            } else {
                let aid = new_id("art");
                tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?,'report',?,1,?)", params![aid, id.task_id, title, now()])?;
                (aid, 1)
            };
            let meta = json!({
                "sections": sections_meta,
                "sourceSections": [],
                "missingSections": [],
                "requirementVersion": requirement_version,
                "presentationVersion": 5,
                "moduleAssembly": true,
                "deliverableId": deliverable_id,
                "adoptedResults": adopted,
                "candidateDigest": digest,
                "markdownDigest": crate::scenario::digest_text(&markdown),
                "assurance": {"ok": true, "mode": "finalized_modules", "adoptedCount": adopted.len()},
            });
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES (?,?,?,?, 'report', ?,?, 'text/markdown', ?,?,NULL,?,?)",
                params![version_id, artifact_id, id.task_id, version, title, blob_digest, *size as i64, id.execution_id, meta.to_string(), now()],
            )?;
            artifact_version_id = json!(version_id);
        }
        tx.tx.execute(
            "INSERT INTO deliverables (id,task_id,form,status,title,content,result_refs,snapshot,digest,revision_of,superseded_by,review_reason,artifact_version_id,created_by_execution_id,created_at,delivered_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,NULL,?,?,?,?,?)",
            params![
                deliverable_id,
                id.task_id,
                form,
                if is_document { "READY" } else { "DELIVERED" },
                title,
                content_string,
                result_refs.to_string(),
                snapshot_string,
                digest,
                revision_of,
                limited_review_reason.as_deref(),
                artifact_version_id.as_str(),
                id.execution_id,
                now(),
                if is_document { None } else { Some(now()) },
            ],
        )?;
        let task_status = refresh_task_status_from_deliveries(&tx.tx, &id.task_id)?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "delivery.created", json!({
            "deliverableId": deliverable_id,
            "form": form,
            "limited": limited,
            "limitedReasons": limited_reasons,
            "digest": digest,
            "resultRefs": adopted,
            "artifactVersionId": artifact_version_id,
            "taskStatus": task_status,
        }))?;
        if is_document {
            tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "delivery.assembled", json!({"deliverableId": deliverable_id, "sections": adopted.len()}))?;
        } else {
            tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "task.completed", json!({"deliverableId": deliverable_id, "form": form}))?;
        }
        Ok(json!({
            "deliverableId": deliverable_id,
            "form": form,
            "status": if is_document { "READY" } else { "DELIVERED" },
            "digest": digest,
            "artifactVersionId": artifact_version_id,
            "resultRefs": adopted,
            "taskStatus": task_status,
        }))
    })
}

/// A reworked or recovered execution may legitimately build on confirmed
/// conclusions produced earlier for the same plan node. Those conclusions are
/// task facts, not execution-local scratch data. Accept them only when the
/// current execution and the finding's execution share the same node, or the
/// finding belongs to a currently accepted direct dependency's frozen result.
fn reusable_confirmed_finding_in_node(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    target_node: Option<&str>,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    let exact = get_json(
        c,
        "SELECT * FROM findings
          WHERE id=? AND task_id=? AND execution_id=? AND state='CONFIRMED'",
        params![fid, task_id, execution_id],
    )?;
    if exact.is_some() {
        return Ok(exact);
    }
    let node = match target_node.map(str::trim).filter(|n| !n.is_empty()) {
        Some(node) => Some(node.to_string()),
        None => c
            .query_row(
                "SELECT plan_node_id FROM executions WHERE id=? AND task_id=?",
                params![execution_id, task_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten(),
    };
    let Some(node) = node else {
        return Ok(None);
    };
    let local = get_json(
        c,
        "SELECT f.* FROM findings f
           JOIN executions e ON e.id=f.execution_id AND e.task_id=f.task_id
          WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
            AND e.plan_node_id=?
            AND NOT EXISTS (
                SELECT 1 FROM findings newer
                 WHERE newer.task_id=f.task_id AND newer.key=f.key
                   AND newer.state='CONFIRMED'
                   AND (newer.created_at > f.created_at
                        OR (newer.created_at = f.created_at AND newer.rowid > f.rowid))
            )
          LIMIT 1",
        params![fid, task_id, node],
    )?;
    if local.is_some() {
        return Ok(local);
    }
    accepted_dependency_finding(c, task_id, &node, fid)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

/// Reuse only explicitly adopted upstream facts. A confirmed finding elsewhere
/// in the task is insufficient; upstream review, frozen membership, identity
/// and current dependency versions must all still hold.
fn accepted_dependency_finding(
    conn: &rusqlite::Connection,
    task_id: &str,
    node: &str,
    fid: &str,
) -> Result<Option<Value>> {
    let Some(spec) = current_spec(conn, task_id, node)? else { return Ok(None); };
    let Some(live) = get_json(conn,
        "SELECT f.* FROM findings f WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
         AND NOT EXISTS (SELECT 1 FROM findings n WHERE n.task_id=f.task_id AND n.key=f.key
           AND n.state='CONFIRMED' AND (n.created_at>f.created_at OR (n.created_at=f.created_at AND n.rowid>f.rowid)))",
        params![fid,task_id])? else { return Ok(None); };
    for dep in spec.basis["deps"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if current_node_status(conn, task_id, dep)?.as_deref() != Some("DONE") { continue; }
        let Some(result) = valid_result_for_node(conn, task_id, dep)? else { continue; };
        let (_, Some(candidate)) = verified_candidate(conn, task_id, &result)? else { continue; };
        let Some(frozen) = candidate["findings"].as_array().into_iter().flatten()
            .find(|finding| finding["id"].as_str() == Some(fid)) else { continue; };
        let claims: Vec<Value> = serde_json::from_str(live["claims"].as_str().unwrap_or("[]"))?;
        let projected: Vec<Value> = claims.iter().map(|claim| json!({
            "metric":claim["metric"],"value":claim["value"],"unit":claim["unit"],
            "period":claim["period"],"scope":claim["scope"],"entity":claim["entity"],
            "derivation":claim["derivation"]
        })).collect();
        if frozen["claims"] == json!(projected) && frozen["key"] == live["key"]
            && frozen["statement"] == live["statement"] && frozen["evidenceRefs"] == live["evidence_refs"] {
            return Ok(Some(live));
        }
    }
    Ok(None)
}

fn reusable_confirmed_finding(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    reusable_confirmed_finding_in_node(c, task_id, execution_id, None, fid)
}

fn validate_finding_references(
    state: &AppState,
    id: &ExecIdentity,
    references: &[String],
) -> Result<()> {
    let mut invalid = Vec::new();
    state.db.read(|c| {
        for fid in references {
            if reusable_confirmed_finding(c, &id.task_id, &id.execution_id, fid)?.is_some() {
                continue;
            }
            let latest = get_json(c,
                "SELECT latest.id,latest.key FROM findings latest
                  JOIN findings original ON original.task_id=latest.task_id AND original.key=latest.key
                 WHERE original.id=? AND original.task_id=? AND latest.state='CONFIRMED'
                 ORDER BY latest.created_at DESC,latest.rowid DESC LIMIT 1",
                params![fid,id.task_id])?;
            // Suggest only a reference that actually passes the current node's
            // gate. Never suggest cross-node or unconfirmed claims as a repair.
            let replacement = match latest.as_ref().and_then(|r| r["id"].as_str()) {
                Some(latest_id) if reusable_confirmed_finding(c, &id.task_id, &id.execution_id, latest_id)?.is_some() => Some(latest_id),
                _ => None,
            };
            invalid.push(json!({"findingId":fid,"replacementFindingId":replacement}));
        }
        Ok(())
    })?;
    if !invalid.is_empty() {
        bail!("findingRefs 必须是本任务、本节点已确认且未被替代的结论，或当前直接依赖已验收版本中冻结的结论；以下引用均未通过校验：{}。replacementFindingId 仅为有效候选，请读取并核对主体、期间、口径后修订引用；未保存本次结果", json!(invalid));
    }
    Ok(())
}

#[cfg(test)]
include!("real/legacy_self_fixture.rs");

/// Snapshot of every version a delivery depends on. Stored with the result so a
/// later data/template/domain change cannot silently reinterpret it.
/// Server-derived revision identity: the immediately preceding result of the
/// same node (including REWORK), why this submission is a revision, and the
/// review record that covered the predecessor. Call only inside the write
/// transaction so concurrent submissions cannot pick the wrong predecessor.

fn revision_context(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    node_id: Option<&str>,
    current_contract: &str,
) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let previous = get_json(
        tx,
        "SELECT id,review_record_id,task_contract_id FROM execution_results WHERE task_id=? AND plan_node_id IS ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![task_id, node_id],
    )?;
    let Some(previous) = previous else {
        return Ok((None, None, None));
    };
    let previous_id = previous["id"].as_str().map(str::to_string);
    let previous_contract = previous["task_contract_id"].as_str().unwrap_or("");
    let accepted: i64 = tx.query_row(
        "SELECT COUNT(*) FROM result_reviews WHERE result_id=? AND decision IN ('accept','self_verify')",
        params![previous_id.as_deref().unwrap_or("")],
        |row| row.get(0),
    )?;
    let previous_review = previous["review_record_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .or_else(|| {
            tx.query_row(
                "SELECT id FROM result_reviews WHERE result_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![previous_id.as_deref().unwrap_or("")],
                |row| row.get(0),
            )
            .ok()
        });
    let reason = if !current_contract.is_empty()
        && !previous_contract.is_empty()
        && current_contract != previous_contract
    {
        "replanned"
    } else if accepted > 0 {
        "post_acceptance"
    } else {
        "pre_acceptance"
    };
    Ok((previous_id, Some(reason.to_string()), previous_review))
}

#[allow(clippy::too_many_arguments)]
fn build_result_frozen(
    state: &AppState,
    task_id: &str,
    spec: Option<&crate::task_contract::TaskSpec>,
    responses: &[Value],
    dependency_refs: &[Value],
    finding_ids: &[String],
    direct_evidence: &[String],
    artifact_refs: &[String],
    summary: &str,
    unresolved: &[String],
    content: &Value,
) -> Result<Value> {
    let task = task_row(&state.db, task_id)?;
    let scenario = state.db.read(|c| {
        get_json(
            c,
            "SELECT id,digest,effective_digest FROM scenario_revisions WHERE id=?",
            params![task["scenario_revision_id"].as_str().unwrap_or("")],
        )
    })?;
    let mut findings = Vec::new();
    let mut evidence_ids: std::collections::BTreeSet<String> = Default::default();
    let mut rule_ids: std::collections::BTreeSet<String> = Default::default();
    for fid in finding_ids {
        let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id,key,statement,claims,evidence_refs,state FROM findings WHERE id=? AND task_id=?",
                params![fid, task_id],
            )
        })?
        else {
            continue;
        };
        let claims: Vec<Value> = row["claims"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        for claim in &claims {
            if let Some(rule) = claim["derivation"]["ruleId"].as_str() {
                rule_ids.insert(rule.to_string());
            }
            for eid in crate::calculation::evidence_ids(claim) {
                evidence_ids.insert(eid);
            }
        }
        for eid in row["evidence_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default()
        {
            evidence_ids.insert(eid);
        }
        findings.push(json!({
            "id": fid,
            "key": row["key"],
            "statement": row["statement"],
            "evidenceRefs": row["evidence_refs"],
            "claims": claims.iter().map(|c| json!({"metric": c["metric"], "value": c["value"], "unit": c["unit"], "period": c["period"], "scope": c["scope"], "entity": c["entity"], "derivation": c["derivation"]})).collect::<Vec<_>>(),
        }));
    }
    for eid in direct_evidence {
        evidence_ids.insert(eid.to_string());
    }
    for response in responses {
        for eid in response["evidenceRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            evidence_ids.insert(eid.to_string());
        }
    }
    let mut evidence = serde_json::Map::new();
    for eid in &evidence_ids {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id,digest,authority,created_at FROM evidence WHERE id=? AND task_id=?",
                params![eid, task_id],
            )
        })? {
            evidence.insert(
                eid.clone(),
                json!({"digest": row["digest"], "authority": row["authority"], "createdAt": row["created_at"]}),
            );
        }
    }
    let mut artifact_ids: std::collections::BTreeSet<String> =
        artifact_refs.iter().cloned().collect();
    for response in responses {
        for artifact in response["artifactRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            artifact_ids.insert(artifact.to_string());
        }
    }
    let mut artifacts = serde_json::Map::new();
    for artifact_id in &artifact_ids {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT a.id, a.kind, a.current_version,
                        v.version, v.blob_digest, v.mime, v.size
                   FROM artifacts a
                   LEFT JOIN artifact_versions v
                     ON v.artifact_id=a.id AND v.version=a.current_version
                  WHERE a.id=? AND a.task_id=?",
                params![artifact_id, task_id],
            )
        })? {
            artifacts.insert(
                artifact_id.to_string(),
                json!({
                    "version": row["current_version"],
                    "blobDigest": row["blob_digest"],
                    "kind": row["kind"],
                    "mime": row["mime"],
                    "size": row["size"],
                }),
            );
        }
    }
    let standards: Vec<Value> = spec
        .map(|spec| {
            spec.standards
                .iter()
                .map(|standard| {
                    json!({
                        "id": standard.id,
                        "digest": crate::scenario::digest_text(&serde_json::to_string(standard).unwrap_or_default()),
                        "required": standard.required,
                        "metrics": standard.metrics,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let contract = spec.map(|spec| json!({
        "id": spec.contract_id,
        "digest": spec.standard_digest,
        "moduleId": spec.module_id,
        "assignee": spec.assignee,
        "mode": spec.mode,
        "inputs": spec.inputs,
        "scope": spec.scope,
        "standards": standards,
    }));
    // The candidate snapshot is the exact material a reviewer and a delivery
    // adopt: body, tables, standard responses, unresolved items, the findings
    // and claims actually used, evidence digests and artifact versions.
    let claims: Vec<Value> = findings.iter()
        .flat_map(|f| f["claims"].as_array().into_iter().flatten().cloned()).collect();
    let review_text = format!("{}\n{}", summary, crate::delivery::content_text(content));
    let semantic_review = spec.map(|spec| {
        crate::task_contract::semantic_review_material(spec, responses, &claims, &review_text)
    }).unwrap_or_default();
    // A lexical number scan can flag headings, dates, unit conversions or real
    // unsupported assertions. Let the reviewer distinguish them; it is not a verdict.
    let numeric_observation = verify_content_numbers(state, task_id, content, &claims)
        .err().map(|error| error.to_string());
    let candidate = json!({
        "schema": crate::candidate::SCHEMA,
        "reviewPolicy": "semantic-v1",
        "semanticReview": semantic_review,
        "presentationRequirements": spec.and_then(|spec| spec.module_id.as_ref()).and_then(|module_id| {
            state.scenarios.for_task(task_id).ok().flatten().and_then(|effective| {
                let module = effective.build_report.as_ref()?.retained_modules.iter().find(|m| &m.id == module_id)?;
                let section = effective.delivery.sections.iter().find(|s| s.key == module.section_key)?;
                serde_json::to_value(section).ok()
            })
        }),
        "numericObservation": numeric_observation,
        "contract": contract,
        "summary": summary,
        "content": content,
        "standardResponses": responses,
        "unresolved": unresolved,
        "findings": findings,
        "evidence": evidence,
        "artifacts": artifacts,
        "dependencies": dependency_refs,
    });
    let mut candidate = candidate;
    let render_claims = candidate_render_claims(&candidate);
    let (_, presentation_notices) = crate::delivery::render_module(content, &render_claims)?;
    candidate["presentationDiagnostics"] = json!(presentation_notices);
    let candidate_digest = crate::candidate::digest(&candidate);
    Ok(json!({
        "contract": contract,
        "requirementVersion": task["requirement_version"],
        "planVersion": task["plan_version"],
        "scenario": scenario.map(|row| json!({"revisionId": row["id"], "digest": row["digest"], "effectiveDigest": row["effective_digest"]})),
        "findings": candidate["findings"],
        "evidence": candidate["evidence"],
        "ruleIds": rule_ids,
        "dependencies": dependency_refs,
        "contentDigest": crate::candidate::legacy_content_digest(content),
        "candidateSchema": crate::candidate::SCHEMA,
        "candidateDigest": candidate_digest,
        "candidate": candidate,
        "frozenAt": now(),
    }))
}

/// Any delivery adopting one of these results is no longer current. The frozen
/// deliverable and report artifacts are kept; only its status/reason change.
fn mark_deliveries_for_results(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    _result_ids: &[String],
    _reason: &str,
) -> Result<()> {
    revalidate_task_deliveries(tx, task_id)
}

/// Re-check every non-final delivery against the current plan, requirement
/// version and recursive module validity. A delivery remains confirmable only
/// while all adopted results are still the current applicable versions.
pub fn revalidate_task_deliveries(conn: &rusqlite::Connection, task_id: &str) -> Result<()> {
    let requirement: i64 = conn
        .query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |r| r.get(0),
        )
        .unwrap_or(1);
    let rows = get_all_json(
        conn,
        "SELECT id,status,form,result_refs,snapshot FROM deliverables WHERE task_id=? AND status IN ('READY','DELIVERED','NEEDS_REVIEW')",
        params![task_id],
    )?;
    for row in rows {
        let mut reason: Option<String> = None;
        let snapshot: Value = row["snapshot"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let delivered_requirement = snapshot["requirementVersion"]
            .as_i64()
            .unwrap_or(requirement);
        if delivered_requirement != requirement {
            reason = Some("需求已变化，交付需要按当前要求重新组装".into());
        }
        let refs: Vec<Value> = row["result_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let mut valid = Default::default();
        let mut valid_basis = Default::default();
        for reference in &refs {
            let node = reference["nodeId"].as_str().unwrap_or("");
            let result_id = reference["resultId"].as_str().unwrap_or("");
            if result_id.is_empty() {
                reason = Some("交付缺少模块版本关联".into());
                break;
            }
            if adopted_result_cached(conn, task_id, result_id, &mut valid, &mut valid_basis).is_err() {
                reason = Some(format!(
                    "模块 {} 的采用版本已失效或被替代，需要重新组装",
                    reference["title"].as_str().unwrap_or(node)
                ));
                break;
            }
        }
        if reason.is_none() {
            if let Err(error) = delivery_gate(
                conn,
                task_id,
                row["form"].as_str().unwrap_or("document"),
                &refs,
            ) {
                reason = Some(error.to_string());
            }
        }
        if let Some(reason) = reason {
            conn.execute(
                "UPDATE deliverables SET status='NEEDS_REVIEW', review_reason=? WHERE id=? AND status IN ('READY','DELIVERED')",
                params![reason, row["id"].as_str().unwrap_or("")],
            )?;
        }
    }
    refresh_task_status_from_deliveries(conn, task_id)?;
    Ok(())
}

fn tool_submit_result(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role == "main" {
        bail!("af_submit_result is for child executions");
    }
    if let Some(receipt)=scoped_work::existing_submission(&state.db.read_conn(),id)? {
        return Ok(receipt);
    }
    let mut incoming=args.clone();
    if let Some(object)=incoming.as_object_mut() {object.remove("_revisionAudit");}
    let composed=scoped_work::submission(state,id,&incoming)?;
    let args=&composed;
    let summary = args["summary"].as_str().unwrap_or("");
    let limited_reason = args["limitedReason"].as_str().unwrap_or("").trim();
    let findings = args["findings"].as_array().cloned().unwrap_or_default();
    let unresolved: Vec<String> = args["unresolved"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let evidence_refs: Vec<String> = args["evidenceRefs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let artifact_refs: Vec<String> = args["artifactRefs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    for artifact in &artifact_refs {
        if state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM artifacts WHERE id=? AND task_id=?",
                params![artifact, id.task_id],
                |r| r.get::<_, i64>(0),
            )
        })? == 0
        {
            bail!("结果引用的产物 {} 不存在或不属于本任务", artifact);
        }
    }
    let result_id = new_id("res");
    let content = args.get("content").cloned().unwrap_or_else(|| json!({}));
    if !content.is_object() {
        bail!("content 必须是对象（正文、结构化数据、表格、图表或检查结果）");
    }
    if content.to_string().chars().count() > 200_000 {
        bail!("content 超过 200000 字符上限；请拆分模块或精简正文");
    }
    let content = resolve_content_claims(state, &id.task_id, None, &content, args)?;
    let requirement = state.db.requirement_version(&id.task_id)?;
    // The execution carries the standard version it was dispatched with. A
    // submission must answer exactly that version; the same version is later
    // required at review, so neither side can silently move the bar.
    let execution = execution_row(&state.db, &id.execution_id).ok();
    let bound_digest = execution
        .as_ref()
        .and_then(|e| e["task_spec_digest"].as_str())
        .unwrap_or("")
        .to_string();
    let bound_contract = execution
        .as_ref()
        .and_then(|e| e["task_contract_id"].as_str())
        .unwrap_or("")
        .to_string();
    let execution_node = execution
        .as_ref()
        .and_then(|e| e["plan_node_id"].as_str())
        .unwrap_or("")
        .to_string();
    // The bound contract must still be the current one for this node. Merely
    // finding the old digest in history is not enough: after a re-plan with new
    // standards the old execution can neither submit nor be accepted.
    let spec = if execution.is_some() && !bound_digest.is_empty() {
        if execution_node.is_empty() {
            bail!("执行未绑定计划节点，无法确认任务标准；请由主 Agent 重新派发");
        }
        let current = {
            let conn = state.db.read_conn();
            require_current_contract(
                &conn,
                &id.task_id,
                &execution_node,
                &bound_contract,
                &bound_digest,
                "本次提交",
            )?
        };
        Some(current)
    } else {
        // Only a task persisted as the legacy flow may use the old path. For a
        // contract-flow task a missing binding is an error, not a downgrade.
        let conn = state.db.read_conn();
        require_contract_binding_for_flow(&conn, &id.task_id, &id.execution_id, "提交结果")?;
        None
    };
    if spec.is_some() {
        let conn = state.db.read_conn();
        require_current_execution(
            &conn,
            &id.task_id,
            &execution_node,
            &id.execution_id,
            "本次提交",
        )?;
    }
    let (standard_responses, standard_digest, contract_id) = match &spec {
        Some(spec) => {
            let responses =
                crate::task_contract::validate_responses_with(
                    spec,
                    &args["standardResponses"],
                    true, // Receipt for review, never an acceptance or scope waiver.
                )?;
            (
                responses,
                spec.standard_digest.clone(),
                spec.contract_id.clone(),
            )
        }
        None => (Vec::new(), String::new(), String::new()),
    };
    // Dependencies are checked at submission, not only at acceptance: work that
    // claims to build on an unfinished node cannot become a reviewable delivery.
    let dependency_refs = match &spec {
        Some(spec) => dependency_refs_for(state, &id.task_id, spec)?,
        None => Vec::new(),
    };
    let mut finding_ids: Vec<String> = findings
        .iter()
        .filter_map(|f| f["key"].as_str().map(ToString::to_string))
        .collect();
    let refs: Vec<String> = args["findingRefs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let mut all_finding_refs = refs.clone();
    for response in &standard_responses {
        for fid in response["findingRefs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !all_finding_refs.iter().any(|existing| existing == fid) {
                all_finding_refs.push(fid.to_string());
            }
        }
    }
    validate_finding_references(state, id, &all_finding_refs)?;
    let mut referenced = Vec::new();
    let mut ref_seen = std::collections::BTreeSet::new();
    for fid in &refs {
        if !ref_seen.insert(fid) {
            bail!("重复 findingRefs {}", fid);
        }
        let row=state.db.read(|c|reusable_confirmed_finding(c,&id.task_id,&id.execution_id,fid))?
            .ok_or_else(||anyhow!("findingRefs {} 必须是本任务、本节点已确认且未被替代的结论",fid))?;
        let key = row["key"].as_str().unwrap_or("").to_string();
        if finding_ids.contains(&key) {
            bail!("结论 {} 不得同时重写和引用", key);
        }
        finding_ids.push(key);
        referenced.push(row);
    }
    // Findings referenced from per-standard responses are part of the result's
    // reference graph too: bind them like top-level refs and persist the IDs so
    // invalidation and later acceptance do not depend on `finding.result_id`.
    for fid in &all_finding_refs {
        if refs.contains(fid) {
            continue;
        }
        let row=state.db.read(|c|reusable_confirmed_finding(c,&id.task_id,&id.execution_id,fid))?
            .ok_or_else(||anyhow!("standardResponses.findingRefs {} 必须是本任务、本节点已确认且未被替代的结论",fid))?;
        let key = row["key"].as_str().unwrap_or("").to_string();
        if !finding_ids.contains(&key) {
            finding_ids.push(key);
        }
    }
    // Validate every finding first; a single invalid one rejects the submission so
    // a child execution can never persist an unchecked CONFIRMED claim.
    let mut failures: Vec<String> = Vec::new();
    for f in &findings {
        if let Err(err) = commit_finding(state, id, f, Some(&result_id), true) {
            failures.push(format!("{}：{}", f["key"].as_str().unwrap_or("?"), err));
        }
    }
    if !failures.is_empty() {
        bail!("提交被拒绝，请修正后重试：{}", failures.join("；"));
    }
    // Validate evidence integrity before freezing. Business sufficiency is
    // reviewed by main from the actual candidate, not by matching input labels.
    if let Some(spec) = &spec {
        let mut claims: Vec<Value> = findings
            .iter()
            .flat_map(|finding| finding["claims"].as_array().cloned().unwrap_or_default())
            .collect();
        let mut text: Vec<String> = findings
            .iter()
            .filter_map(|finding| finding["statement"].as_str().map(str::to_string))
            .collect();
        for row in &referenced {
            claims.extend(
                row["claims"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                    .unwrap_or_default(),
            );
            text.push(row["statement"].as_str().unwrap_or("").to_string());
        }
        verify_response_deliverables(
            state,
            &id.task_id,
            &id.execution_id,
            Some(spec.node_id.as_str()),
            spec,
            &standard_responses,
            summary,
            &content,
            &claims,
            &text,
            None,
        )?;
    }
    let mut committed = Vec::new();
    for f in &findings {
        committed.push(commit_finding(state, id, f, Some(&result_id), false)?);
    }
    // Inline findings created by this submission are part of the frozen fact
    // payload too, not only findings referenced before the write.
    for item in &committed {
        if item["state"].as_str() == Some("CONFIRMED") {
            if let Some(fid) = item["findingId"].as_str() {
                if !all_finding_refs.iter().any(|existing| existing == fid) {
                    all_finding_refs.push(fid.to_string());
                }
            }
        }
    }
    let execution_node = execution
        .as_ref()
        .and_then(|e| e["plan_node_id"].as_str())
        .unwrap_or("")
        .to_string();
    let mut frozen = build_result_frozen(
        state,
        &id.task_id,
        spec.as_ref(),
        &standard_responses,
        &dependency_refs,
        &all_finding_refs,
        &evidence_refs,
        &artifact_refs,
        summary,
        &unresolved,
        &content,
    )?;
    if !limited_reason.is_empty() {
        frozen["limitedReason"] = json!(limited_reason);
    }
    if args["_revisionAudit"].is_object() {
        frozen["candidate"]["revision"]=args["_revisionAudit"].clone();
        frozen["candidateDigest"]=json!(crate::candidate::digest(&frozen["candidate"]));
    }
    state.db.write(|tx| {
        if let Some(spec) = &spec {
            require_current_contract(
                &tx.tx,
                &id.task_id,
                &spec.node_id,
                &spec.contract_id,
                &spec.standard_digest,
                "本次提交",
            )?;
            verify_dependency_refs(&tx.tx, &id.task_id, &dependency_refs)?;
        }
        let live_requirement: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        if live_requirement != requirement {
            bail!("需求在提交过程中已变化，请按当前需求重新提交");
        }
        for fid in &all_finding_refs {
            if reusable_confirmed_finding(&tx.tx, &id.task_id, &id.execution_id, fid)?.is_none() {
                bail!("findingRefs {} 在写入前已失效或被其他操作改变", fid);
            }
        }
        let version: i64 = tx.tx.query_row("SELECT COALESCE(MAX(version),0)+1 FROM execution_results WHERE execution_id=?", params![id.execution_id], |row| row.get(0))?;
        let node_param = if execution_node.is_empty() { None } else { Some(execution_node.as_str()) };
        if scoped_work::existing_submission(&tx.tx,id)?.is_some() {
            bail!("该节点已提交待审或已验收，不能并发替换底稿；请读取现有结果并等待明确退回意见");
        }
        let (revision_of, revision_reason, previous_review_id) =
            revision_context(&tx.tx, &id.task_id, node_param, &contract_id)?;
        if args["_revisionAudit"].is_object()
            && (revision_of.as_deref()!=args["_revisionAudit"]["baseResultId"].as_str()
                || previous_review_id.as_deref()!=args["_revisionAudit"]["reviewId"].as_str()) {
            bail!("修订底稿或退回意见在提交期间已变化，请读取最新版本");
        }
        let candidate_digest = frozen["candidateDigest"].as_str().unwrap_or("").to_string();
        let candidate_schema = frozen["candidateSchema"].as_str().unwrap_or("").to_string();
        tx.tx.execute(
            "INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,review_record_id,standard_digest,task_contract_id,finding_refs,content,frozen,revision_of,standard_responses,dependency_refs,delivery_mode,plan_node_id,created_at,candidate_digest,candidate_schema,binding_source,revision_reason,previous_review_id)
             VALUES (?,?,?,?,?,?,?, ?, ?, ?, 'PENDING', NULL, ?, ?, ?, ?, ?, ?, ?, ?, 'DELEGATED', ?, ?, ?, ?, 'submitted', ?, ?)",
            params![result_id, id.task_id, id.execution_id, version, requirement, summary, serde_json::to_string(&finding_ids)?, serde_json::to_string(&artifact_refs)?, serde_json::to_string(&evidence_refs)?, serde_json::to_string(&unresolved)?, standard_digest, contract_id, serde_json::to_string(&all_finding_refs)?, content.to_string(), frozen.to_string(), revision_of, serde_json::to_string(&standard_responses)?, serde_json::to_string(&dependency_refs)?, node_param, now(), candidate_digest, candidate_schema, revision_reason, previous_review_id],
        )?;
        let final_requirement: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        if final_requirement != requirement {
            bail!("需求在结果写入期间已变化，请按当前需求重新提交");
        }
        tx.tx.execute("UPDATE executions SET status='SUBMITTED', run_state='IDLE', updated_at=? WHERE id=?", params![now(), id.execution_id])?;
        // A new delivery for the same node replaces the applicability of older
        // versions; their records and reviews remain for audit.
        let superseded = get_all_json(
            &tx.tx,
            "SELECT id FROM execution_results WHERE task_id=? AND plan_node_id=? AND id<>? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
            params![id.task_id, execution.as_ref().and_then(|e| e["plan_node_id"].as_str()), result_id],
        )?;
        let superseded_ids: Vec<String> = superseded
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_string))
            .collect();
        tx.tx.execute(
            "UPDATE execution_results SET review_state='SUPERSEDED', superseded_by=? WHERE task_id=? AND plan_node_id=? AND id<>? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
            params![result_id, id.task_id, execution.as_ref().and_then(|e| e["plan_node_id"].as_str()), result_id],
        )?;
        mark_deliveries_for_results(
            &tx.tx,
            &id.task_id,
            &superseded_ids,
            "模块已提交新版本，交付需要复核",
        )?;
        for fid in &all_finding_refs {
            tx.tx.execute("UPDATE findings SET result_id=? WHERE id=? AND task_id=? AND execution_id=? AND result_id IS NULL",params![result_id,fid,id.task_id,id.execution_id])?;
        }
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "result.submitted", json!({ "resultId": result_id, "summary": summary, "unresolved": unresolved, "findingRefs": refs, "standardDigest": standard_digest, "standardResponses": standard_responses, "dependencyRefs": dependency_refs }))?;
        Ok(())
    })?;
    if let Ok(main) = latest_main(state, &id.task_id) {
        let standards = spec
            .as_ref()
            .map(|s| {
                format!(
                    "\n标准版本: {}\n标准及回应:\n{}",
                    s.standard_digest,
                    s.standards
                        .iter()
                        .map(|standard| {
                            let response = standard_responses
                                .iter()
                                .find(|r| r["standardId"] == standard.id);
                            format!(
                                "- {}（{}）：{}",
                                standard.id,
                                standard.requirement,
                                response
                                    .map(|r| format!(
                                        "{} {}",
                                        r["status"].as_str().unwrap_or(""),
                                        r["location"].as_str().unwrap_or("")
                                    ))
                                    .unwrap_or_else(|| "未回应".into())
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            })
            .unwrap_or_default();
        let _ = send_prompt(state, &main, &format!("【AF 子执行结果待验收】\nexecutionId: {}\nresultId: {}\nrole: {}\nsummary: {}\n未解决: {}{}\n请用 af_context_read 查看 findings/evidence，并按同一标准版本逐项审核后调用 af_review_result（standardReviews 必需）。", id.execution_id, result_id, id.role, summary, unresolved.join("；"), standards));
    }
    Ok(json!({
        "resultId": result_id,
        "status": "SUBMITTED",
        "next": "提交已成功。请结束本轮，等待主 Agent 验收；numericObservation 是供审核参考的提示，不是退回指令，不得据此自行重交或重写。",
        "semanticReview": frozen["candidate"]["semanticReview"],
        "numericObservation": frozen["candidate"]["numericObservation"],
        "standardDigest": standard_digest,
        "contractId": contract_id,
        "standardResponses": standard_responses,
        "dependencyRefs": dependency_refs,
        "referencedFindings": referenced.iter().map(|f|json!({"findingId":f["id"],"key":f["key"],"state":f["state"]})).collect::<Vec<_>>(),
        "findings": committed
            .iter()
            .map(|item| json!({
                "findingId": item["findingId"],
                "state": item["state"],
                "decision": item["decision"],
                "policyHits": item["policyHits"],
                "calculationFailures": item["calculationFailures"],
            }))
            .collect::<Vec<_>>(),
    }))
}

fn notify_main(state: &AppState, task_id: &str, text: &str) {
    if let Ok(main) = latest_main(state, task_id) {
        if state.real.is_alive(&main) {
            let _ = send_prompt(state, &main, text);
        } else {
            let _ = start_main(state, task_id, Some(text));
        }
    }
}

fn insert_review_record(
    state: &AppState,
    task_id: &str,
    main_execution: &str,
    result_id: &str,
    role: &str,
    decision: &str,
    feedback: &str,
) {
    let verdict = if decision == "rework" {
        "已打回（REWORK）"
    } else {
        "已通过（ACCEPTED）"
    };
    let detail = feedback.trim();
    let text = if detail.is_empty() {
        format!("【验收记录】{} 的结果 `{}` {}。", role, result_id, verdict)
    } else {
        format!(
            "【验收记录】{} 的结果 `{}` {}。\n\n验收意见：{}",
            role,
            result_id,
            verdict,
            detail.chars().take(2000).collect::<String>()
        )
    };
    let _ = insert_message(
        &state.db,
        task_id,
        main_execution,
        "assistant",
        "main",
        &text,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CandidateBinding {
    Verified,
    LegacyContentOnly,
}

impl CandidateBinding {
    fn source(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::LegacyContentOnly => "legacy_content_only",
        }
    }
}

/// Compare the stored candidate identity with the payload that would be read
/// now. Historical rows only ever prove the content body; new rows prove the
/// full basis (findings/claims, evidence digests, artifacts, responses).
fn verify_result_integrity(
    _conn: &rusqlite::Connection,
    _task_id: &str,
    row: &Value,
) -> Result<CandidateBinding> {
    let id = row["id"].as_str().unwrap_or("");
    let frozen: Value = row["frozen"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let schema = row["candidate_schema"].as_str().unwrap_or("");
    let stored = row["candidate_digest"].as_str().unwrap_or("");
    if schema == crate::candidate::SCHEMA {
        let candidate = frozen
            .get("candidate")
            .filter(|value| !value.is_null())
            .ok_or_else(|| anyhow!("CANDIDATE_INTEGRITY：结果 {id} 缺少冻结候选快照"))?;
        let computed = crate::candidate::candidate_digest(candidate);
        let frozen_digest = frozen["candidateDigest"].as_str().unwrap_or("");
        if computed != stored || (!frozen_digest.is_empty() && computed != frozen_digest) {
            bail!(
                "CANDIDATE_INTEGRITY：结果 {id} 的候选摘要与冻结依据不一致（存储 {}，重算 {}）",
                stored,
                computed
            );
        }
        let content: Value = row["content"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let responses: Value = row["standard_responses"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!([]));
        let unresolved: Value = row["unresolved"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!([]));
        let dependencies: Value = row["dependency_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!([]));
        if candidate["dependencies"] != dependencies {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的依赖引用与冻结候选不一致");
        }
        let row_findings: Vec<String> = row["finding_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let mut row_findings: Vec<String> = row_findings;
        let mut frozen_findings: Vec<String> = candidate["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|finding| finding["id"].as_str().map(str::to_string))
            .collect();
        row_findings.sort();
        frozen_findings.sort();
        if row_findings != frozen_findings {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的结论引用与冻结候选不一致");
        }
        if candidate["content"] != content
            || candidate["summary"].as_str().unwrap_or("") != row["summary"].as_str().unwrap_or("")
            || candidate["standardResponses"] != responses
            || candidate["unresolved"] != unresolved
        {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的正文/标准回应/未解决项与冻结候选不一致");
        }
        return Ok(CandidateBinding::Verified);
    }
    if schema == crate::candidate::LEGACY_SCHEMA {
        let source = row["binding_source"].as_str().unwrap_or("");
        if !matches!(source, "migration_backfill" | "migration_inferred") {
            bail!(
                "CANDIDATE_INTEGRITY：结果 {id} 的历史内容摘要缺少迁移来源标记（{source}），不能降级验收"
            );
        }
        let content: Value = row["content"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let computed = crate::candidate::legacy_content_digest(&content);
        let frozen_digest = frozen["contentDigest"].as_str().unwrap_or("");
        if (!stored.is_empty() && computed != stored)
            || (!frozen_digest.is_empty() && computed != frozen_digest)
        {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的历史内容摘要与正文不一致");
        }
        return Ok(CandidateBinding::LegacyContentOnly);
    }
    if schema.is_empty() || stored.is_empty() {
        bail!(
            "CANDIDATE_INTEGRITY：结果 {id} 缺少候选摘要或摘要版本，请重新提交后再验收"
        );
    }
    bail!("CANDIDATE_INTEGRITY：结果 {id} 的候选摘要版本未知（{schema}）")
}

/// The v2 candidate is the only business payload a reviewer or delivery may
/// consume. Legacy rows have no full snapshot and keep the historical path.
fn verified_candidate(
    conn: &rusqlite::Connection,
    task_id: &str,
    row: &Value,
) -> Result<(CandidateBinding, Option<Value>)> {
    let binding = verify_result_integrity(conn, task_id, row)?;
    if binding == CandidateBinding::LegacyContentOnly {
        return Ok((binding, None));
    }
    let frozen: Value = row["frozen"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let candidate = frozen
        .get("candidate")
        .filter(|value| !value.is_null())
        .cloned()
        .ok_or_else(|| anyhow!("CANDIDATE_INTEGRITY：结果缺少冻结候选快照"))?;
    Ok((binding, Some(candidate)))
}

/// Frozen findings/evidence/artifacts must still describe live applicability.
/// The frozen text/claims remain authoritative; these checks only decide
/// whether that frozen basis may still be used.
fn verify_candidate_basis(
    conn: &rusqlite::Connection,
    task_id: &str,
    candidate: &Value,
) -> Result<()> {
    for finding in candidate["findings"].as_array().into_iter().flatten() {
        let id = finding["id"].as_str().unwrap_or("");
        let live = get_json(
            conn,
            "SELECT state FROM findings WHERE id=? AND task_id=?",
            params![id, task_id],
        )?;
        match live {
            Some(live) if live["state"].as_str() == Some("CONFIRMED") => {}
            Some(live) => bail!(
                "结果引用的结论 {} 当前状态为 {}，已不再适用",
                id,
                live["state"].as_str().unwrap_or("缺失")
            ),
            None => bail!("结果引用的结论 {} 已不存在，不能继续采用", id),
        }
    }
    for (eid, expected) in candidate["evidence"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT digest,authority FROM evidence WHERE id=? AND task_id=?",
            params![eid, task_id],
        )?;
        let Some(live) = live else {
            bail!("结果引用的证据 {} 已不存在", eid);
        };
        if live["digest"] != expected["digest"] || live["authority"] != expected["authority"] {
            bail!("结果引用的证据 {} 已被替换，需重新提交", eid);
        }
    }
    for (artifact_id, expected) in candidate["artifacts"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT a.current_version, v.blob_digest
               FROM artifacts a LEFT JOIN artifact_versions v
                 ON v.artifact_id=a.id AND v.version=a.current_version
              WHERE a.id=? AND a.task_id=?",
            params![artifact_id, task_id],
        )?;
        let Some(live) = live else {
            bail!("结果引用的产物 {} 已不存在", artifact_id);
        };
        if live["current_version"] != expected["version"]
            || live["blob_digest"] != expected["blobDigest"]
        {
            bail!("结果引用的产物 {} 版本已变化，需重新提交", artifact_id);
        }
    }
    Ok(())
}

pub(crate) fn frozen_result_for_read(conn: &rusqlite::Connection, task_id: &str, row: &Value) -> Result<Option<Value>> {
    Ok(verified_candidate(conn, task_id, row)?.1)
}

/// Read-only preview of the exact saved result, including historical versions.
/// Does not accept a result, replace a delivery or start an execution.
pub(crate) fn preview_result(state: &AppState, task_id: &str, result_id: &str) -> Result<Value> {
    let candidate = {
        let conn = state.db.read_conn();
        let row = get_json(&conn,"SELECT * FROM execution_results WHERE task_id=? AND id=?",params![task_id,result_id])?
            .ok_or_else(|| anyhow!("本任务没有该成果"))?;
        let (_,candidate) = verified_candidate(&conn,task_id,&row)?;
        candidate.unwrap_or_else(|| json!({"content":serde_json::from_str::<Value>(row["content"].as_str().unwrap_or("{}")).unwrap_or(json!({})),"summary":row["summary"]}))
    };
    let (mut markdown, notice) = match crate::delivery::render_module(&candidate["content"],&candidate_render_claims(&candidate)) {
        Ok((markdown,_)) => (markdown,None),
        Err(_) => {
            let mut content = candidate["content"].clone();
            content["charts"] = json!([]);
            (crate::delivery::module_markdown(&content),Some("部分图表暂无法预览，以下保留已保存的正文和表格。"))
        }
    };
    if markdown.trim().is_empty() { markdown = candidate["summary"].as_str().unwrap_or("该成果未保存独立正文。").to_string(); }
    Ok(json!({"markdown":markdown,"notice":notice}))
}

fn result_basis_applicable(
    conn: &rusqlite::Connection,
    task_id: &str,
    row: &Value,
) -> Result<()> {
    let (_, candidate) = verified_candidate(conn, task_id, row)?;
    let frozen: Value = row["frozen"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let basis = candidate.as_ref().unwrap_or(&frozen);
    verify_candidate_basis(conn, task_id, basis)
}

/// Integrity failures must remain auditable even though the review write is
/// rolled back. Write this on its own transaction after the rejection.
fn audit_integrity_failure(state: &AppState, id: &ExecIdentity, result_id: &str, error: &str) {
    let _ = state.db.write(|tx| {
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            "result.integrity_failed",
            json!({"resultId": result_id, "reason": error}),
        )?;
        Ok(())
    });
}

/// Transaction-level identity checks for opening a SELF rework. A result must
/// still be the current accepted version of the same current contract; a
/// same-named node that has been replanned to another scope cannot be reset by
/// an old result id.
fn validate_self_rework_in_tx(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    result_id: &str,
    node_id: &str,
    expected_version: i64,
    bound_contract: &str,
    bound_digest: &str,
) -> Result<()> {
    let current = get_json(
        tx,
        "SELECT * FROM execution_results WHERE id=? AND task_id=?",
        params![result_id, task_id],
    )?
    .ok_or_else(|| anyhow!("结果 {} 不存在，不能打开修订", result_id))?;
    if current["plan_node_id"].as_str() != Some(node_id)
        || current["version"].as_i64() != Some(expected_version)
        || current["task_contract_id"].as_str() != Some(bound_contract)
        || current["standard_digest"].as_str() != Some(bound_digest)
    {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 的节点、版本或契约在预检后已变化（节点 {}，期望 v{}），不能重置当前节点",
            result_id,
            node_id,
            expected_version
        );
    }
    if !matches!(
        current["review_state"].as_str(),
        Some("VERIFIED") | Some("ACCEPTED")
    ) {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 当前状态为 {}，不再是可以打开修订的自做结果",
            result_id,
            current["review_state"].as_str().unwrap_or("缺失")
        );
    }
    let spec = require_current_contract(
        tx,
        task_id,
        node_id,
        bound_contract,
        bound_digest,
        "本次自做修订",
    )
    .map_err(|error| anyhow!("SELF_RESULT_STALE_CONTRACT：{error}"))?;
    if spec.mode != "self" || spec.assignee != "main" {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：节点 {} 的当前执行方式已不是主 Agent 自做，不能按 SELF 修订",
            node_id
        );
    }
    // Version identity is not the same as delivery applicability. Evidence or
    // dependency changes can make the result undeliverable while it is still the
    // latest version of the current contract; that is exactly when a revision
    // must be opened. Compare the latest row under this contract instead of
    // using valid_result_for_node, which filters by current applicability.
    let latest = get_json(
        tx,
        "SELECT id,version FROM execution_results
          WHERE task_id=? AND plan_node_id=? AND task_contract_id=? AND standard_digest=?
          ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![task_id, node_id, bound_contract, bound_digest],
    )?
    .ok_or_else(|| {
        anyhow!(
            "SELF_RESULT_STALE_CONTRACT：节点 {} 没有当前契约下的自做结果",
            node_id
        )
    })?;
    if latest["id"].as_str() != Some(result_id) {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 不是节点 {} 的当前契约最新版本（最新为 {}），不能退回旧版本",
            result_id,
            node_id,
            latest["id"].as_str().unwrap_or("缺失")
        );
    }
    verify_result_integrity(tx, task_id, &current)?;
    Ok(())
}

fn tool_review_result(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_review_result is main-only");
    }
    let result_id = args["resultId"].as_str().unwrap_or("");
    let decision = args["decision"].as_str().unwrap_or("accept");
    let feedback = args["feedback"].as_str().unwrap_or("");
    let row = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM execution_results WHERE id=? AND task_id=?",
                params![result_id, id.task_id],
            )
        })?
        .ok_or_else(|| anyhow!("result not found"))?;
    let execution_id = row["execution_id"].as_str().unwrap_or("").to_string();
    let expected_version = row["version"].as_i64().unwrap_or(0);
    let verified = {
        let conn = state.db.read_conn();
        verified_candidate(&conn, &id.task_id, &row)
    };
    let (integrity, candidate) = match verified {
        Ok(value) => value,
        Err(error) => {
            audit_integrity_failure(state, id, result_id, &error.to_string());
            return Err(error);
        }
    };
    let mut digest_errors: Vec<String> = Vec::new();
    if let Some(expected) = args["candidateDigest"].as_str() {
        let actual = row["candidate_digest"].as_str().unwrap_or("");
        if expected != actual {
            digest_errors.push(format!(
                "结果 {result_id} 的候选摘要与调用方预期不一致（预期 {expected}，当前 {actual}）"
            ));
        }
    }
    if let Some(expected) = args["contentDigest"].as_str() {
        let content: Value = row["content"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let actual = crate::candidate::legacy_content_digest(&content);
        if expected != actual {
            digest_errors.push(format!(
                "结果 {result_id} 的正文摘要与调用方预期不一致（预期 {expected}，当前 {actual}）"
            ));
        }
    }
    if !digest_errors.is_empty() {
        let error = anyhow!("CANDIDATE_INTEGRITY：{}", digest_errors.join("；"));
        audit_integrity_failure(state, id, result_id, &error.to_string());
        return Err(error);
    }
    if let Some(version) = args["resultVersion"].as_i64() {
        if version != expected_version {
            let error = anyhow!(
                "结果版本已变化（预期 v{}，当前 v{}），不能在该版本上作出验收结论",
                version,
                expected_version
            );
            audit_integrity_failure(state, id, result_id, &error.to_string());
            return Err(error);
        }
    }
    if decision != "rework" {
        let basis = {
            let conn = state.db.read_conn();
            result_basis_applicable(&conn, &id.task_id, &row)
        };
        if let Err(error) = basis {
            let error = anyhow!("CANDIDATE_INTEGRITY：{error}");
            audit_integrity_failure(state, id, result_id, &error.to_string());
            return Err(error);
        }
    }
    if row["delivery_mode"].as_str() == Some("SELF") {
        if decision != "rework" {
            bail!("这是主 Agent 自做并核验的结果，不适用委派验收；只能通过 decision=rework 打开修订，再重新自做交付并核验");
        }
        if row["review_state"].as_str() == Some("REWORK") {
            return Ok(json!({
                "status": "REWORK",
                "already": true,
                "reviewScope": "self_rework",
                "resultId": result_id,
            }));
        }
        if !matches!(
            row["review_state"].as_str(),
            Some("VERIFIED") | Some("ACCEPTED")
        ) {
            bail!(
                "结果 {} 当前状态为 {}，只有已核验的自做结果可以打开修订",
                result_id,
                row["review_state"].as_str().unwrap_or("缺失")
            );
        }
        let result_node = row["plan_node_id"].as_str().unwrap_or("").to_string();
        if result_node.is_empty() {
            bail!("无节点自做结果不能打开节点修订；请重新完成无节点自做交付");
        }
        let bound_contract = row["task_contract_id"].as_str().unwrap_or("").to_string();
        let bound_digest = row["standard_digest"].as_str().unwrap_or("").to_string();
        let spec = {
            let conn = state.db.read_conn();
            current_spec(&conn, &id.task_id, &result_node)?
        }
        .ok_or_else(|| {
            anyhow!(
                "结果 {} 绑定的节点 {} 不在当前计划中，不能打开修订",
                result_id,
                result_node
            )
        })?;
        if spec.mode != "self" || spec.assignee != "main" {
            bail!(
                "结果 {} 不是当前主 Agent 自做节点的有效结果，不能按 SELF 修订",
                result_id
            );
        }
        if !crate::task_contract::contract_is_current(&spec, &bound_contract, &bound_digest) {
            bail!(
                "SELF_RESULT_STALE_CONTRACT：结果 {} 绑定的契约已不是节点 {} 的当前契约（同名节点可能已更换范围）；旧结果不能重置当前节点",
                result_id,
                result_node
            );
        }
        let rework_items = args["reworkItems"].as_array().cloned().unwrap_or_default();
        let review_id = new_id("review");
        let previous_review_id = row["review_record_id"].as_str().unwrap_or("").to_string();
        state.db.write(|tx| {
            validate_self_rework_in_tx(
                &tx.tx,
                &id.task_id,
                result_id,
                &result_node,
                expected_version,
                &bound_contract,
                &bound_digest,
            )?;
            let changed = tx.tx.execute(
                "UPDATE execution_results
                    SET review_state='REWORK', review_record_id=?
                  WHERE id=? AND task_id=? AND review_state IN ('VERIFIED','ACCEPTED')",
                params![review_id, result_id, id.task_id],
            )?;
            if changed == 0 {
                bail!("结果 {} 的核验状态已被其他操作改变，不能打开修订", result_id);
            }
            mark_deliveries_for_results(
                &tx.tx,
                &id.task_id,
                &[result_id.to_string()],
                "主 Agent 自做结果已打开修订，交付需要重新复核",
            )?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
                  WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND node_id=?",
                params![now(), id.task_id, id.task_id, result_node],
            )?;
            tx.tx.execute(
                "INSERT INTO result_reviews
                    (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at,result_version,contract_id,module_id,candidate_digest,candidate_schema,review_scope,binding_source,revision_reason,previous_review_id)
                 VALUES (?,?,?,?, 'rework', ?, '[]', ?, ?, ?, ?, ?, ?, ?, ?, 'self_rework', 'self_rework', 'self_revision', ?)",
                params![
                    review_id,
                    id.task_id,
                    result_id,
                    id.execution_id,
                    row["standard_digest"].as_str().unwrap_or(""),
                    serde_json::to_string(&rework_items)?,
                    feedback,
                    now(),
                    expected_version,
                    row["task_contract_id"].as_str().unwrap_or(""),
                    spec.module_id.clone(),
                    row["candidate_digest"].as_str().unwrap_or(""),
                    row["candidate_schema"].as_str().unwrap_or(""),
                    previous_review_id,
                ],
            )?;
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::agent(&id.execution_id, "main"),
                "result.reviewed",
                json!({
                    "resultId": result_id,
                    "reviewId": review_id,
                    "decision": "rework",
                    "reviewScope": "self_rework",
                    "nodeId": result_node,
                    "feedback": feedback,
                    "reworkItems": rework_items,
                    "resultVersion": expected_version,
                }),
            )?;
            Ok(())
        })?;
        let _ = refresh_assembly_stage(state, &id.task_id);
        return Ok(json!({
            "status": "REWORK",
            "already": false,
            "reviewScope": "self_rework",
            "resultId": result_id,
            "nodeId": result_node,
            "note": "旧自做结果已不可交付；请重新规划为专业或兜底角色执行，由主 Agent 验收。",
        }));
    }
    if decision != "rework" && row["review_state"].as_str() == Some("ACCEPTED") {
        return Ok(json!({ "status": "ACCEPTED", "already": true }));
    }
    if decision == "rework" && row["review_state"].as_str() == Some("REWORK") {
        return Ok(json!({ "status": "REWORK", "already": true }));
    }
    if decision != "rework" && row["review_state"].as_str() != Some("PENDING") {
        match row["review_state"].as_str() {
            Some("ACCEPTED") => return Ok(json!({ "status": "ACCEPTED", "already": true })),
            other => bail!(
                "结果 {} 当前状态为 {}，只有待验收提交可以接受",
                result_id,
                other.unwrap_or("缺失")
            ),
        }
    }
    // Only the newest submission of the execution can be reviewed: an older
    // version must not be accepted while a newer one is waiting.
    let newer: Option<String> = state.db.read(|c| {
        c.query_row(
            "SELECT id FROM execution_results WHERE execution_id=? AND version>? ORDER BY version DESC LIMIT 1",
            params![execution_id, row["version"].as_i64().unwrap_or(0)],
            |r| r.get(0),
        )
        .optional()
    })?;
    if let Some(newer) = newer {
        bail!(
            "该结果不是最新提交（最新为 {}）；请按最新版本验收，不能接受旧版本",
            newer
        );
    }
    let bound_digest = row["standard_digest"].as_str().unwrap_or("").to_string();
    let bound_contract = row["task_contract_id"].as_str().unwrap_or("").to_string();
    let result_node = row["plan_node_id"].as_str().unwrap_or("").to_string();
    // Review binds to the contract the result answered AND that contract must
    // still be the current one for its node. A historical contract kept for
    // audit cannot satisfy a newer plan.
    let spec = if bound_digest.is_empty() {
        // A contract-flow task must never accept a result through the legacy
        // path; only tasks persisted as legacy may.
        let conn = state.db.read_conn();
        require_contract_binding_for_flow(&conn, &id.task_id, &execution_id, "验收该结果")?;
        None
    } else {
        if result_node.is_empty() {
            bail!("结果未绑定计划节点，无法确认当前契约；请按当前计划重新委派");
        }
        let current = {
            let conn = state.db.read_conn();
            require_current_contract(
                &conn,
                &id.task_id,
                &result_node,
                &bound_contract,
                &bound_digest,
                "该结果",
            )?
        };
        let execution = execution_row(&state.db, &execution_id)?;
        if current.assignee != execution["role"].as_str().unwrap_or("") {
            bail!(
                "结果负责人 {} 与当前契约负责人 {} 不一致，不能验收",
                execution["role"].as_str().unwrap_or(""),
                current.assignee
            );
        }
        if decision != "rework" {
            require_current_execution(
                &state.db.read_conn(),
                &id.task_id,
                &result_node,
                &execution_id,
                "该结果",
            )?;
        }
        Some(current)
    };
    let (standard_reviews, rework_items) = match &spec {
        Some(spec) => {
            let (reviews, items) = crate::task_contract::validate_review(
                spec,
                decision,
                &args["standardReviews"],
                &args["reworkItems"],
                feedback,
            )?;
            if decision=="rework" && spec.basis["revisionPolicy"]=="targeted-patch-v1" {
                scoped_work::validate_targets(&serde_json::from_str::<Value>(row["content"].as_str().unwrap_or("{}"))?,&items)?;
            }
            if decision != "rework" {
                let responses: Vec<Value> =
                    serde_json::from_str(row["standard_responses"].as_str().unwrap_or("[]"))
                        .unwrap_or_default();
                // The author's self-assessment is evidence for review, not a
                // verdict. Main must decide each requirement from the frozen
                // submission and explain why an unmet/inapplicable response can
                // or cannot satisfy it. A scope waiver cannot be inferred here.
                // Dependency versions and the actual deliverable are rechecked
                // at acceptance, not only when the result was submitted.
                let dependency_refs: Vec<Value> = candidate
                    .as_ref()
                    .and_then(|candidate| candidate["dependencies"].as_array().cloned())
                    .unwrap_or_else(|| {
                        row["dependency_refs"]
                            .as_str()
                            .and_then(|raw| serde_json::from_str(raw).ok())
                            .unwrap_or_default()
                    });
                let expected: std::collections::BTreeSet<String> = spec.basis["deps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                let recorded: std::collections::BTreeSet<String> = dependency_refs
                    .iter()
                    .filter_map(|d| d["nodeId"].as_str().map(str::to_string))
                    .collect();
                if recorded != expected {
                    bail!(
                        "结果记录的依赖版本（{}）与当前标准（{}）不一致，需要基于当前依赖重新提交",
                        recorded.iter().cloned().collect::<Vec<_>>().join("、"),
                        expected.iter().cloned().collect::<Vec<_>>().join("、")
                    );
                }
                verify_dependency_refs(&state.db.read_conn(), &id.task_id, &dependency_refs)?;
                let mut claims = Vec::new();
                let mut text = vec![row["summary"].as_str().unwrap_or("").to_string()];
                let mut seen_findings = std::collections::BTreeSet::new();
                if let Some(candidate) = &candidate {
                    // A v2 review reads exactly the frozen basis; live findings
                    // were already checked for applicability above.
                    for finding in candidate["findings"].as_array().into_iter().flatten() {
                        if let Some(id) = finding["id"].as_str() {
                            seen_findings.insert(id.to_string());
                        }
                        text.push(finding["statement"].as_str().unwrap_or("").to_string());
                        claims.extend(
                            finding["claims"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default(),
                        );
                    }
                } else {
                    let bound = state.db.read(|c| {
                        get_all_json(
                            c,
                            "SELECT id,statement,claims FROM findings WHERE task_id=? AND result_id=? AND state='CONFIRMED'",
                            params![id.task_id, result_id],
                        )
                    })?;
                    for finding in bound {
                        if let Some(id) = finding["id"].as_str() {
                            seen_findings.insert(id.to_string());
                        }
                        text.push(finding["statement"].as_str().unwrap_or("").to_string());
                        claims.extend(
                            finding["claims"]
                                .as_str()
                                .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                                .unwrap_or_default(),
                        );
                    }
                }
                // Findings referenced by this result (top-level or per-standard,
                // including unchanged facts reused from an earlier version) are
                // read from the result's own reference list.
                for fid in result_finding_refs(&row) {
                    if !seen_findings.insert(fid.clone()) {
                        continue;
                    }
                    if let Some(candidate) = &candidate {
                        let finding = candidate["findings"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|finding| finding["id"].as_str() == Some(fid.as_str()))
                            .ok_or_else(|| {
                                anyhow!("结果引用的结论 {} 不在冻结候选快照中，不能接受", fid)
                            })?;
                        text.push(finding["statement"].as_str().unwrap_or("").to_string());
                        claims.extend(finding["claims"].as_array().cloned().unwrap_or_default());
                        continue;
                    }
                    let finding = state.db.read(|c| {
                        get_json(
                            c,
                            "SELECT statement,claims,state FROM findings WHERE id=? AND task_id=?",
                            params![fid, id.task_id],
                        )
                    })?;
                    let Some(finding) = finding else {
                        bail!("结果引用的结论 {} 不存在，不能接受", fid);
                    };
                    if finding["state"].as_str() != Some("CONFIRMED") {
                        bail!(
                            "结果引用的结论 {} 当前状态为 {}，已不再有效",
                            fid,
                            finding["state"].as_str().unwrap_or("缺失")
                        );
                    }
                    text.push(finding["statement"].as_str().unwrap_or("").to_string());
                    claims.extend(
                        finding["claims"]
                            .as_str()
                            .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                            .unwrap_or_default(),
                    );
                }
                let result_content: Value =
                    serde_json::from_str(row["content"].as_str().unwrap_or("{}"))
                        .unwrap_or_else(|_| json!({}));
                if let Some(candidate) = &candidate {
                    crate::delivery::render_module(&result_content, &candidate_render_claims(candidate))?;
                }
                verify_response_deliverables(
                    state,
                    &id.task_id,
                    &execution_id,
                    Some(spec.node_id.as_str()),
                    spec,
                    &responses,
                    row["summary"].as_str().unwrap_or(""),
                    &result_content,
                    &claims,
                    &text,
                    candidate.as_ref(),
                )?;
            }
            (reviews, items)
        }
        None => (Vec::new(), Vec::new()),
    };
    let review_id = new_id("review");
    let review_module_id = spec.as_ref().and_then(|s| s.module_id.clone());
    let candidate_digest = row["candidate_digest"].as_str().unwrap_or("").to_string();
    let candidate_schema = row["candidate_schema"].as_str().unwrap_or("").to_string();
    let binding_source = integrity.source();
    let had_accept: i64 = if decision == "rework" {
        state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM result_reviews WHERE result_id=? AND decision IN ('accept','self_verify')",
                params![result_id],
                |row| row.get(0),
            )
        })?
    } else {
        0
    };
    let revision_reason = (decision == "rework").then(|| {
        if had_accept > 0 || matches!(row["review_state"].as_str(), Some("ACCEPTED") | Some("VERIFIED"))
        {
            "post_acceptance".to_string()
        } else {
            "pre_acceptance".to_string()
        }
    });
    let previous_review_id = if decision == "rework" {
        row["review_record_id"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                state
                    .db
                    .read(|c| {
                        c.query_row(
                            "SELECT id FROM result_reviews WHERE result_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                            params![result_id],
                            |row| row.get(0),
                        )
                    })
                    .ok()
            })
    } else {
        None
    };
    if decision != "rework" {
        let blocker = {
            let conn = state.db.read_conn();
            let node_id: Option<String> = conn
                .query_row(
                    "SELECT plan_node_id FROM executions WHERE id=?",
                    params![execution_id],
                    |r| r.get(0),
                )
                .ok()
                .flatten();
            match node_id {
                Some(node_id) if !node_id.is_empty() => {
                    dependency_blocker(&conn, &id.task_id, &node_id)?
                }
                _ => None,
            }
        };
        if let Some(blocker) = blocker {
            bail!("不能验收该结果：{}", blocker);
        }
    }
    if decision == "rework" {
        let outcome = state.db.write(|tx| {
            let current = get_json(
                &tx.tx,
                "SELECT * FROM execution_results WHERE id=? AND task_id=?",
                params![result_id, id.task_id],
            )?
            .ok_or_else(|| anyhow!("结果 {result_id} 不存在"))?;
            if current["version"].as_i64() != Some(expected_version) {
                bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的版本已在审核期间变化");
            }
            let recheck = verify_result_integrity(&tx.tx, &id.task_id, &current)?;
            if recheck != integrity {
                bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的候选绑定在审核期间变化");
            }
            // Change the result state first: invalidation must observe REWORK,
            // not the still-valid state from before this transaction.
            let changed = tx.tx.execute(
                "UPDATE execution_results SET review_state='REWORK', review_record_id=? WHERE id=? AND review_state IN ('PENDING','ACCEPTED')",
                params![review_id, result_id],
            )?;
            if changed == 0 {
                bail!("结果 {} 的审核状态已被其他操作改变，不能按当前判断退回", result_id);
            }
            mark_deliveries_for_results(
                &tx.tx,
                &id.task_id,
                &[result_id.to_string()],
                "已验收模块被退回，交付需要重新复核",
            )?;
            tx.tx.execute("UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?", params![now(), execution_id])?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
                  WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND execution_id=?",
                params![now(), id.task_id, id.task_id, execution_id],
            )?;
            tx.tx.execute(
                "INSERT INTO result_reviews (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at,result_version,contract_id,module_id,candidate_digest,candidate_schema,review_scope,binding_source,revision_reason,previous_review_id)
                 VALUES (?,?,?,?, 'rework', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'delegated', ?, ?, ?)",
                params![review_id, id.task_id, result_id, id.execution_id, bound_digest, serde_json::to_string(&standard_reviews)?, serde_json::to_string(&rework_items)?, feedback, now(), expected_version, bound_contract, review_module_id, candidate_digest, candidate_schema, binding_source, revision_reason, previous_review_id],
            )?;
            tx.audit(&id.task_id, Some(&execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({ "resultId": result_id, "reviewId": review_id, "decision": "rework", "feedback": feedback, "standardDigest": bound_digest, "reworkItems": rework_items, "resultVersion": expected_version, "candidateDigest": candidate_digest, "revisionReason": revision_reason }))?;
            Ok(())
        });
        if let Err(error) = &outcome {
            if error.to_string().contains("CANDIDATE_INTEGRITY") {
                audit_integrity_failure(state, id, result_id, &error.to_string());
            }
        }
        outcome?;
        let _ = refresh_assembly_stage(state, &id.task_id);
        if let Some(p) = state.real.remove(&execution_id) {
            if let Ok(mut c) = p.child.lock() {
                let _ = c.kill();
            }
        }
        let role = execution_row(&state.db, &execution_id)
            .ok()
            .and_then(|e| e["role"].as_str().map(ToString::to_string))
            .unwrap_or_else(|| "子 Agent".into());
        insert_review_record(
            state,
            &id.task_id,
            &id.execution_id,
            result_id,
            &role,
            "rework",
            feedback,
        );
        let rework_brief = if rework_items.is_empty() {
            String::new()
        } else {
            format!(
                "\n逐项退回要求：\n{}",
                rework_items
                    .iter()
                    .map(|item| format!(
                        "- 标准 {}：位置 {}；问题：{}；预期修改：{}",
                        item["standardId"].as_str().unwrap_or(""),
                        item["location"].as_str().unwrap_or(""),
                        item["issue"].as_str().unwrap_or(""),
                        item["expectedChange"].as_str().unwrap_or("")
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        notify_main(
            state,
            &id.task_id,
            &format!(
                "【AF 返工通知】结果 {} 已被打回（execution {} / role {}），计划节点已恢复为 PENDING。请立即重新委派该节点，并把下面的验收意见作为本轮要求；不要结束本轮：\n{}{}",
                result_id, execution_id, role, feedback, rework_brief
            ),
        );
        return Ok(json!({
            "status": "REWORK",
            "reviewId": review_id,
            "standardDigest": bound_digest,
            "contractId": spec.as_ref().map(|s| s.contract_id.clone()),
            "reworkItems": rework_items,
        }));
    }
    let outcome = state.db.write(|tx| {
        let current = get_json(
            &tx.tx,
            "SELECT * FROM execution_results WHERE id=? AND task_id=?",
            params![result_id, id.task_id],
        )?
        .ok_or_else(|| anyhow!("结果 {result_id} 不存在"))?;
        if current["version"].as_i64() != Some(expected_version) {
            bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的版本已在审核期间变化");
        }
        let recheck = verify_result_integrity(&tx.tx, &id.task_id, &current)?;
        if recheck != integrity {
            bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的候选绑定在审核期间变化");
        }
        result_basis_applicable(&tx.tx, &id.task_id, &current)
            .map_err(|error| anyhow!("CANDIDATE_INTEGRITY：{error}"))?;
        // Re-check the same conditions inside the write transaction: a plan or
        // upstream result may have changed between the read and this write.
        if spec.is_some() {
            require_current_contract(
                &tx.tx,
                &id.task_id,
                &result_node,
                &bound_contract,
                &bound_digest,
                "该结果",
            )?;
            let dependency_refs: Vec<Value> = row["dependency_refs"]
                .as_str()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            verify_dependency_refs(&tx.tx, &id.task_id, &dependency_refs)?;
        }
        let changed = tx.tx.execute(
            "UPDATE execution_results SET review_state='ACCEPTED', review_record_id=? WHERE id=? AND review_state='PENDING'",
            params![review_id, result_id],
        )?;
        if changed == 0 {
            bail!("结果 {} 不再是待验收状态，不能接受旧提交或重复验收", result_id);
        }
        tx.tx.execute("UPDATE executions SET status='ACCEPTED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?", params![now(), execution_id])?;
        tx.tx.execute("UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND execution_id=?", params![now(), id.task_id, execution_id])?;
        tx.tx.execute(
            "INSERT INTO result_reviews (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at,result_version,contract_id,module_id,candidate_digest,candidate_schema,review_scope,binding_source,revision_reason,previous_review_id)
             VALUES (?,?,?,?, 'accept', ?, ?, '[]', ?, ?, ?, ?, ?, ?, ?, 'delegated', ?, NULL, NULL)",
            params![review_id, id.task_id, result_id, id.execution_id, bound_digest, serde_json::to_string(&standard_reviews)?, feedback, now(), expected_version, bound_contract, review_module_id, candidate_digest, candidate_schema, binding_source],
        )?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({ "resultId": result_id, "reviewId": review_id, "decision": "accept", "feedback": feedback, "standardDigest": bound_digest, "standardReviews": standard_reviews, "resultVersion": expected_version, "candidateDigest": candidate_digest }))?;
        let accepted = get_json(&tx.tx, "SELECT * FROM execution_results WHERE id=?", params![result_id])?.unwrap();
        let previous = get_all_json(&tx.tx, "SELECT * FROM execution_results WHERE task_id=? AND plan_node_id=? AND id<>? ORDER BY created_at DESC,rowid DESC", params![id.task_id,result_node,result_id])?;
        for old in previous {
            if convergence::presentation_equivalent(&tx.tx,&id.task_id,&old,&accepted).unwrap_or(false) {
                tx.audit(&id.task_id,Some(&execution_id),Actor::af(),"result.presentation_revision",
                    json!({"resultId":result_id,"previousResultId":old["id"],"businessUnchanged":true,"reason":"服务端核对冻结正文、数据、依据、标准和依赖均一致，仅图表展示属性不同；下游可继续引用历史版本"}))?;
                break;
            }
        }
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.accepted", json!({ "resultId": result_id }))?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.released", json!({ "reason": "accepted" }))?;
        Ok(())
    });
    if let Err(error) = &outcome {
        if error.to_string().contains("CANDIDATE_INTEGRITY") {
            audit_integrity_failure(state, id, result_id, &error.to_string());
        }
    }
    outcome?;
    let _ = refresh_assembly_stage(state, &id.task_id);
    if let Some(p) = state.real.remove(&execution_id) {
        if let Ok(mut c) = p.child.lock() {
            let _ = c.kill();
        }
    }
    let role = execution_row(&state.db, &execution_id)
        .ok()
        .and_then(|e| e["role"].as_str().map(ToString::to_string))
        .unwrap_or_else(|| "子 Agent".into());
    insert_review_record(
        state,
        &id.task_id,
        &id.execution_id,
        result_id,
        &role,
        "accept",
        feedback,
    );
    // result.reviewed is durable. The existing supervisor compensates after
    // process exit or restart; no delayed in-memory notification can be lost.
    Ok(json!({
        "status": "ACCEPTED",
        "reviewId": review_id,
        "standardDigest": bound_digest,
        "contractId": spec.as_ref().map(|s| s.contract_id.clone()),
        "standardReviews": standard_reviews,
    }))
}

/// Replace `{{claim:<metric>}}` with the server-held value, then reject any other
/// numeric literal. Narrative text may describe risk; numbers must come from a
/// verified claim or be explicitly whitelisted by the caller.
fn render_claim_placeholders(
    body: &str,
    section_findings: &[&Value],
    allowed_literals: &Value,
) -> Result<String> {
    if body.contains('\u{1}') || body.contains('\u{2}') {
        bail!("报告正文含非法控制字符");
    }
    let claims = crate::report::claims(section_findings);

    // Protected spans keep substituted numbers out of the literal check.
    const OPEN: char = '\u{1}';
    const CLOSE: char = '\u{2}';
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(start) = rest.find("{{claim:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "{{claim:".len()..];
        let Some(end) = after.find("}}") else {
            bail!(
                "claim 占位符未闭合：{}",
                rest[start..].chars().take(40).collect::<String>()
            );
        };
        let metric = after[..end].trim();
        let claim = crate::report::resolve_claim(metric, &claims)?;
        out.push(OPEN);
        out.push_str(&crate::report::value_text(claim));
        for eid in crate::calculation::evidence_ids(claim) {
            out.push_str(&format!("（证据 {}）", eid));
        }
        out.push(CLOSE);
        rest = crate::report::without_repeated_unit(&after[end + 2..], claim);
    }
    out.push_str(rest);

    let allowed: std::collections::BTreeSet<String> = allowed_literals
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut offending: Vec<String> = Vec::new();
    // A permitted date, identifier or bond name applies to that exact text,
    // not to every occurrence of the digits inside it elsewhere in the report.
    let mut allowed_spans: Vec<(usize, usize)> = allowed
        .iter()
        .filter(|literal| {
            literal.chars().any(|c| c.is_ascii_digit())
                && literal.chars().any(|c| !c.is_ascii_digit() && c != '.')
        })
        .flat_map(|literal| {
            out.match_indices(literal.as_str())
                .filter_map(|(start, _)| {
                    let end = start + literal.len();
                    let numeric = |c: char| c.is_ascii_digit() || c == '.';
                    let joined_left = literal.chars().next().is_some_and(numeric)
                        && out[..start].chars().next_back().is_some_and(numeric);
                    let joined_right = literal.chars().next_back().is_some_and(numeric)
                        && out[end..].chars().next().is_some_and(numeric);
                    if joined_left || joined_right {
                        None
                    } else {
                        Some((start, end))
                    }
                })
        })
        .collect();
    // List/footnote ordinals are structure, not financial facts. Protect only
    // their digits at explicit Markdown or sentence boundaries, never another
    // occurrence of the same number or an accounting value in parentheses.
    for pattern in [
        r"(?m)^ {0,3}([1-9][0-9]{0,2})[.)、]\s+",
        r"(?m)(?:^|表注[：:]|注[：:]|[。；;]\s*)[（(]([1-9][0-9]?)[）)]",
    ] {
        for capture in regex::Regex::new(pattern).unwrap().captures_iter(&out) {
            let whole = capture.get(0).unwrap();
            let tail = out[whole.end()..].trim_start();
            if ["元", "万元", "亿元", "%", "％", "倍", "天"]
                .iter()
                .any(|u| tail.starts_with(u))
            {
                continue;
            }
            let ordinal = capture.get(1).unwrap();
            allowed_spans.push((ordinal.start(), ordinal.end()));
        }
    }
    let mut protected = false;
    let mut digits = String::new();
    let mut flush = |digits: &mut String, protected: bool, offending: &mut Vec<String>| {
        if digits.is_empty() {
            return;
        }
        // Trailing/leading dots are punctuation, not part of the number
        // ("见图 1." then "毛利率 4.5%"). Without this a bare "." was reported as
        // an unverified number and blocked the whole report.
        let literal = std::mem::take(digits).trim_matches('.').to_string();
        if literal.is_empty() || !literal.chars().any(|c| c.is_ascii_digit()) {
            return;
        }
        let is_year =
            literal.len() == 4 && (literal.starts_with("19") || literal.starts_with("20"));
        if !protected && !is_year && !allowed.contains(&literal) {
            offending.push(literal);
        }
    };
    for (offset, ch) in out.char_indices() {
        if allowed_spans
            .iter()
            .any(|(start, end)| *start <= offset && offset < *end)
        {
            flush(&mut digits, protected, &mut offending);
            continue;
        }
        match ch {
            OPEN => {
                flush(&mut digits, protected, &mut offending);
                protected = true;
            }
            CLOSE => {
                flush(&mut digits, true, &mut offending);
                protected = false;
            }
            c if c.is_ascii_digit() || c == '.' => {
                if protected {
                    continue;
                }
                digits.push(c);
            }
            _ => flush(&mut digits, protected, &mut offending),
        }
    }
    flush(&mut digits, protected, &mut offending);
    if !offending.is_empty() {
        offending.sort();
        offending.dedup();
        bail!(
            "正文包含未经核实的数字：{}。请改用 {{{{claim:<metric>}}}} 引用已核实 claim，或在 allowedLiterals 中显式列出并说明用途",
            offending.join("、")
        );
    }
    Ok(out.chars().filter(|c| *c != OPEN && *c != CLOSE).collect())
}

/// Incremental authoring is deliberately not publication or business acceptance.
/// Persist small edits so output limits do not force the model to omit analysis.
/// Apply literal edits against one saved body. All offsets refer to the same
/// original text, so one replacement cannot change another edit's target.
fn edit_report_body(body: &str, edits: &Value) -> Result<String> {
    let edits = edits
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| anyhow!("bodyEdits 必须是非空数组；未保存任何修改"))?;
    let mut spans = Vec::new();
    for edit in edits {
        let old = edit["oldText"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("bodyEdits.oldText 必须是非空原文；未保存任何修改"))?;
        let new = edit["newText"]
            .as_str()
            .ok_or_else(|| anyhow!("bodyEdits.newText 必须是文本；未保存任何修改"))?;
        let expected = match edit.get("expectedCount") {
            None => 1,
            Some(value) => value
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| anyhow!("bodyEdits.expectedCount 必须是正整数；未保存任何修改"))?,
        };
        let matches: Vec<_> = body.match_indices(old).collect();
        if matches.len() as u64 != expected {
            bail!("bodyEdits 原文匹配次数不符：期望 {}，实际 {}；请读取最新草稿并核对精确原文，未保存任何修改",expected,matches.len());
        }
        for (start, _) in matches {
            spans.push((start, start + old.len(), new));
        }
    }
    spans.sort_by_key(|s| s.0);
    if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        bail!("bodyEdits 原文范围重叠；请合并本项修改，未保存任何修改");
    }
    let mut result = String::new();
    let mut previous = 0;
    for (start, end, replacement) in spans {
        result.push_str(&body[previous..start]);
        result.push_str(replacement);
        previous = end;
    }
    result.push_str(&body[previous..]);
    Ok(result)
}

fn stage_report_sections(
    state: &AppState,
    id: &ExecIdentity,
    args: &Value,
    task: &Value,
) -> Result<Value> {
    if args["assessOnly"] == true {
        bail!("stage 与 assessOnly 不能同时使用");
    }
    if let Some(version) = args.get("restorePublishedVersionId") {
        if args["sections"].as_array().is_none_or(|s| !s.is_empty())
            || args["draft"] == true
            || args["useDraft"] == true
        {
            bail!("恢复已发布原稿须单独调用 stage=true、sections=[]，不能同时修改或发布");
        }
        let version = version
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| anyhow!("restorePublishedVersionId 必须是明确的已发布版本 id"))?;
        return restore_published_sections(state, id, version);
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario missing"))?;
    let patches = args["sections"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| anyhow!("stage 需要至少一个章节片段"))?;
    let requirement = task["requirement_version"].as_i64().unwrap_or(1);
    let mut updates = Vec::new();
    let mut baselines = Vec::new();
    let mut keys = std::collections::BTreeSet::new();
    for patch in patches {
        let key = patch["key"].as_str().unwrap_or("");
        if !effective.delivery.sections.iter().any(|s| s.key == key)
            || !keys.insert(key.to_string())
        {
            bail!("未知或重复章节 {}", key);
        }
        let saved=state.db.read(|c|get_json(c,"SELECT content FROM report_section_drafts WHERE task_id=? AND requirement_version=? AND section_key=?",params![id.task_id,requirement,key]))?;
        baselines.push(saved.as_ref().map(|s| s["content"].clone()));
        let mut section: Value = saved
            .and_then(|s| serde_json::from_str(s["content"].as_str().unwrap_or("")).ok())
            .unwrap_or_else(|| json!({"key":key}));
        for field in ["title", "body", "charts", "tables", "decisionContext"] {
            if let Some(value) = patch.get(field) {
                section[field] = value.clone();
            }
        }
        if let Some(body) = patch["appendBody"].as_str() {
            if patch.get("body").is_some() {
                bail!("body 替换与 appendBody 追加不能同时使用");
            }
            section["body"] =
                json!(format!("{}\n\n{}", section["body"].as_str().unwrap_or(""), body).trim());
        }
        if let Some(edits) = patch.get("bodyEdits") {
            if patch.get("body").is_some() || patch.get("appendBody").is_some() {
                bail!("bodyEdits 与 body/appendBody 不能同时使用；未保存任何修改");
            }
            section["body"] = json!(edit_report_body(
                section["body"].as_str().unwrap_or(""),
                edits
            )?);
        }
        if let Some(ids) = patch["findingIds"].as_array() {
            let mut all = if patch["replaceFindingIds"] == true {
                Vec::new()
            } else {
                section["findingIds"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            };
            for fid in ids {
                let valid:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM findings WHERE id=? AND task_id=? AND state='CONFIRMED'",params![fid.as_str().unwrap_or(""),id.task_id],|r|r.get(0)))?;
                if valid != 1 {
                    bail!("finding {} 不是本任务已确认结论", fid);
                }
                if !all.contains(fid) {
                    all.push(fid.clone());
                }
            }
            section["findingIds"] = json!(all);
        } else if patch["replaceFindingIds"] == true {
            bail!("replaceFindingIds=true 必须显式提供 findingIds 数组");
        }
        if let Some(items) = patch["assessments"].as_array() {
            let mut all = section["assessments"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut seen = std::collections::BTreeSet::new();
            for item in items {
                let oid = item["obligationId"].as_str().unwrap_or("");
                if !effective
                    .delivery
                    .obligations
                    .iter()
                    .any(|o| o.id == oid && o.section == key)
                    || !seen.insert(oid)
                {
                    bail!("未知、重复或章节不符的履约事项 {}", oid);
                }
                all.retain(|a| a["obligationId"] != oid);
                all.push(item.clone());
            }
            section["assessments"] = json!(all);
        }
        if let Some(literals) = patch
            .get("allowedLiterals")
            .or_else(|| args.get("allowedLiterals"))
        {
            section["allowedLiterals"] = literals.clone();
        }
        crate::report::compile_tables(&section)?;
        updates.push(section);
    }
    state.db.write(|tx| {
        // Parallel tool calls may have saved another patch after our read.
        // Check all originals before writing any chapter; never overwrite it.
        for (section, baseline) in updates.iter().zip(&baselines) {
            let current = get_json(&tx.tx,"SELECT content FROM report_section_drafts WHERE task_id=? AND requirement_version=? AND section_key=?",params![id.task_id,requirement,section["key"].as_str().unwrap_or("")])?;
            if current.map(|s|s["content"].clone()) != *baseline {
                bail!("章节 {} 已被另一调用更新，请读取最新草稿后重试本项修改；未保存任何修改",section["key"]);
            }
        }
        for section in &updates {
            tx.tx.execute("INSERT INTO report_section_drafts(task_id,requirement_version,section_key,content,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(task_id,requirement_version,section_key) DO UPDATE SET content=excluded.content,updated_at=excluded.updated_at",params![id.task_id,requirement,section["key"].as_str().unwrap_or(""),section.to_string(),now()])?;
        }
        report_validation::activate_revision(&tx.tx, &id.task_id)?;
        tx.audit(&id.task_id,Some(&id.execution_id),Actor::agent(&id.execution_id,"main"),"report.fragments_staged",json!({"sectionKeys":keys,"requirementVersion":requirement,"validated":false,"contentDigest":crate::scenario::digest_text(&serde_json::to_string(&updates)?)}))?;
        Ok(())
    })?;
    // Cheap immediate feedback stops an invalid selector surviving several
    // rounds of whole-report edits. Save first: this is not source validation,
    // publication, a retry-budget charge, or a reason to lose authored work.
    let findings = state.db.read(|c|get_all_json(c,
        "SELECT f.*,e.role AS execution_role FROM findings f LEFT JOIN executions e ON e.id=f.execution_id WHERE f.task_id=? AND f.state='CONFIRMED' ORDER BY f.created_at,f.rowid",
        params![id.task_id]))?;
    let available = crate::report::claims(&findings.iter().collect::<Vec<_>>());
    let mut issues = Vec::new();
    let mut content_issues = Vec::new();
    let mut checked = 0;
    for section in &updates {
        let spec = effective
            .delivery
            .sections
            .iter()
            .find(|s| Some(s.key.as_str()) == section["key"].as_str());
        let selected = selected_report_findings(section, &findings, spec);
        let claims = crate::report::claims(&selected);
        for selector in crate::report::metric_selectors(section) {
            checked += 1;
            if let Err(error) = crate::report::resolve_claim(&selector, &claims) {
                issues.push(report_validation::binding_issue(
                    section, &selector, &claims, &available, error,
                ));
            }
        }
        // Reuse the final renderer's cheap checks so repaired text gets fresh
        // feedback immediately, without another expensive evidence preflight.
        let body = crate::report::compile_tables(section)?;
        content_issues.extend(report_validation::semantic_issues(
            section, &selected, &body,
        ));
        match render_claim_placeholders(&body, &selected, &section["allowedLiterals"]) {
            Ok(rendered) => content_issues.extend(report_validation::presentation_issues(
                section, &selected, &rendered,
            )),
            Err(error) => content_issues.push(report_validation::issue(
                "SECTION_CONTENT_INVALID",
                section,
                error,
            )),
        }
    }
    let mut feedback = json!({"validationScope":"claim_bindings_only","checkedSelectors":checked,
        "issueCount":issues.len(),"validated":false,
        "meaning":"仅检查当前片段指标名称和引用是否可解析；不表示证据、公式、履约或业务验收通过"});
    if !issues.is_empty() {
        let details = json!({"validationScope":"claim_bindings_only","canPublish":false,"issues":issues,
            "checkedSelectors":checked,"retryBudgetCharged":false,"automaticRetryBlocked":false});
        let seq = state.db.write(|tx| {
            Ok(tx
                .audit(
                    &id.task_id,
                    Some(&id.execution_id),
                    Actor::af(),
                    "report.chapter_validation",
                    details,
                )?
                .seq)
        })?;
        feedback = report_validation::read_diagnostics(
            state,
            &id.task_id,
            &json!({"diagnosticsSeq":seq}),
        )?;
    }
    let mut content_feedback = json!({"validationScope":"chapter_numbers_and_language_only","issueCount":0,
        "validated":false,"retryBudgetCharged":false,"meaning":"仅检查本次保存章节的数字写法和确定性语义；不是来源、履约或业务验收"});
    if !content_issues.is_empty() {
        let seq = state.db.write(|tx| {
            Ok(tx
                .audit(
                    &id.task_id,
                    Some(&id.execution_id),
                    Actor::af(),
                    "report.chapter_validation",
                    json!({"validationScope":"chapter_numbers_and_language_only","canPublish":false,
                "issues":content_issues,"retryBudgetCharged":false,"automaticRetryBlocked":false}),
                )?
                .seq)
        })?;
        content_feedback = report_validation::read_diagnostics(
            state,
            &id.task_id,
            &json!({"diagnosticsSeq":seq}),
        )?;
    }
    Ok(
        json!({"status":"FRAGMENTS_STAGED","validated":false,"bindingFeedback":feedback,"contentFeedback":content_feedback,
        "sections":updates.iter().map(|s|json!({"key":s["key"],"bodyChars":s["body"].as_str().unwrap_or("").chars().count(),"findingCount":s["findingIds"].as_array().map(Vec::len).unwrap_or(0),"findingIds":s["findingIds"].as_array().cloned().unwrap_or_default(),"assessments":s["assessments"].as_array().map(Vec::len).unwrap_or(0),"assessmentProgress":crate::assurance::submission_progress(&effective.delivery.obligations,s)})).collect::<Vec<_>>(),
        "next":"片段已保存，尚未验收或发布。先处理 bindingFeedback，再看本次 contentFeedback 判断正文问题是否已消除；不要继续按旧诊断猜词修改。再处理 assessmentProgress 未提交项。最终 assessOnly=true,useDraft=true,sections=[] 仍执行全部检查。"}),
    )
}

/// Restore immutable authored sources on the server, not by asking the model
/// to copy a long report. Existing revision drafts always win. Restored content
/// is unvalidated and must pass the current full publication checks again.
fn restore_published_sections(state: &AppState, id: &ExecIdentity, version: &str) -> Result<Value> {
    state.db.write(|tx| {
        let task = get_json(&tx.tx, "SELECT status,requirement_version FROM tasks WHERE id=?", params![id.task_id])?
            .ok_or_else(|| anyhow!("task missing"))?;
        if !matches!(task["status"].as_str(), Some("ACTIVE" | "REVIEWING")) {
            bail!("任务已停止，未恢复任何草稿");
        }
        let published = get_json(&tx.tx,
            "SELECT id,meta FROM artifact_versions WHERE task_id=? AND kind='report' ORDER BY version DESC,rowid DESC LIMIT 1",
            params![id.task_id])?.ok_or_else(|| anyhow!("本任务尚无已发布报告"))?;
        if published["id"] != version {
            bail!("版本不是本任务最新报告，请读取 published_report 后重试；未恢复任何草稿");
        }
        let meta: Value = serde_json::from_str(published["meta"].as_str().unwrap_or(""))?;
        if meta["requirementVersion"] != task["requirement_version"] {
            bail!("已发布报告不属于当前需求版本，不能自动恢复旧需求草稿");
        }
        let sections = meta["sourceSections"].as_array().filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("历史报告没有可编辑 sourceSections，不能把渲染后正文当原稿恢复"))?;
        let requirement = task["requirement_version"].as_i64().unwrap_or(1);
        let mut restored = Vec::new();
        let mut preserved = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for section in sections {
            let key = section["key"].as_str().filter(|k| !k.is_empty())
                .ok_or_else(|| anyhow!("已发布原稿章节键缺失，未恢复任何草稿"))?;
            if !seen.insert(key) {bail!("已发布原稿章节重复，未恢复任何草稿");}
            crate::report::compile_tables(section)?;
            let count = tx.tx.execute(
                "INSERT INTO report_section_drafts(task_id,requirement_version,section_key,content,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(task_id,requirement_version,section_key) DO NOTHING",
                params![id.task_id,requirement,key,section.to_string(),now()])?;
            if count == 1 {restored.push(key);} else {preserved.push(key);}
        }
        if !restored.is_empty() {
            report_validation::activate_revision(&tx.tx, &id.task_id)?;
            tx.audit(&id.task_id,Some(&id.execution_id),Actor::agent(&id.execution_id,"main"),
                "report.sources_restored",json!({"artifactVersionId":version,"restoredSections":restored,"preservedSections":preserved,"requirementVersion":requirement,"validated":false}))?;
        }
        Ok(json!({"status":"SOURCES_RESTORED","artifactVersionId":version,"restoredSections":restored,
            "preservedSections":preserved,"validated":false,"retryBudgetCharged":false,
            "next":"原稿和绑定已恢复为草稿，已有修改保留。按章读取 report_drafts，用 bodyEdits 局部修订；最后完整预检，未重新验收或发布。"}))
    })
}

fn selected_report_findings<'a>(
    section: &Value,
    findings: &'a [Value],
    spec: Option<&crate::scenario::schema::DeliverySectionDef>,
) -> Vec<&'a Value> {
    findings
        .iter()
        .filter(|finding| {
            finding["state"] == "CONFIRMED"
                && if let Some(ids) = section["findingIds"].as_array() {
                    ids.contains(&finding["id"])
                } else {
                    spec.is_some_and(|s| {
                        s.bind_findings
                            .iter()
                            .any(|prefix| finding["key"].as_str().unwrap_or("").starts_with(prefix))
                            && (s.bind_roles.is_empty()
                                || s.bind_roles.iter().any(|r| {
                                    r == "all"
                                        || r == finding["execution_role"].as_str().unwrap_or("")
                                }))
                    })
                }
        })
        .collect()
}

fn tool_report_render(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    // The path comes from the frozen task flow, not from whether some module
    // spec or deliverable happens to exist yet. A build-backed new task cannot
    // use the old renderer before it has planned its modules.
    require_legacy_delivery_path(state, &id.task_id, "af_report_render")?;
    report_validation::render(state, id, &normalize_report_section_args(args)?)
}

/// Accept an unambiguous single-section legacy call without silently dropping
/// its evidence bindings. Normalize before candidate hashing or draft writes.
/// A report title and allowedLiterals remain report-level arguments.
fn normalize_report_section_args(args: &Value) -> Result<Value> {
    const FIELDS: &[&str] = &[
        "key",
        "findingIds",
        "replaceFindingIds",
        "assessments",
        "body",
        "appendBody",
        "bodyEdits",
        "charts",
        "tables",
        "decisionContext",
    ];
    let misplaced: Vec<_> = FIELDS
        .iter()
        .filter(|field| args.get(**field).is_some())
        .collect();
    if misplaced.is_empty() {
        return Ok(args.clone());
    }
    let sections = args["sections"]
        .as_array()
        .filter(|s| s.len() == 1)
        .ok_or_else(|| {
            anyhow!(
                "章节字段 {:?} 必须放在 sections[i] 内；顶层字段仅能归入唯一章节，未保存任何修改",
                misplaced
            )
        })?;
    let mut section = sections[0]
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow!("sections[0] 必须是章节对象；未保存任何修改"))?;
    for field in misplaced {
        if section
            .get(*field)
            .is_some_and(|value| value != &args[*field])
        {
            bail!(
                "顶层 {} 与 sections[0].{} 冲突；请在 sections[0] 内明确唯一值，未保存任何修改",
                field,
                field
            );
        }
        section.insert((*field).to_string(), args[*field].clone());
    }
    let mut normalized = args.clone();
    normalized["sections"] = json!([section]);
    for field in FIELDS {
        normalized.as_object_mut().unwrap().remove(*field);
    }
    Ok(normalized)
}

fn render_report_candidate(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_report_render is main-only");
    }
    let title = args["title"].as_str().unwrap_or("分析报告");
    let task = task_row(&state.db, &id.task_id)?;
    if args["stage"] == true {
        return stage_report_sections(state, id, args, &task);
    }
    let draft = args["draft"].as_bool().unwrap_or(false);
    let mut provided: Vec<Value> = if args["useDraft"].as_bool().unwrap_or(false) {
        state.db.read(|c| get_all_json(c, "SELECT content FROM report_section_drafts WHERE task_id=? AND requirement_version=? ORDER BY section_key", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1)]))?
            .iter().filter_map(|r| serde_json::from_str(r["content"].as_str().unwrap_or("")).ok()).collect()
    } else {
        Vec::new()
    };
    let mut supplied_keys = std::collections::BTreeSet::new();
    for section in args["sections"].as_array().cloned().unwrap_or_default() {
        let key = section["key"].as_str().unwrap_or("").to_string();
        if !supplied_keys.insert(key.clone()) {
            bail!("重复章节 {}", key);
        }
        provided.retain(|s| s["key"] != key);
        let mut section = section;
        if args.get("allowedLiterals").is_some() {
            section["allowedLiterals"] = args["allowedLiterals"].clone();
        }
        provided.push(section);
    }
    if provided.is_empty() {
        bail!("sections required；合成草稿时传 useDraft=true");
    }
    let (pending_nodes, pending_results) = {
        let conn = state.db.read_conn();
        let nodes = get_all_json(
            &conn,
            "SELECT node_id,title,status FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND assignee<>'main' AND lower(status) NOT IN ('done','completed','cancelled') ORDER BY node_id",
            params![id.task_id, id.task_id],
        )?;
        let results: i64 = conn.query_row(
            "SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state='PENDING'",
            params![id.task_id],
            |row| row.get(0),
        )?;
        (nodes, results)
    };
    let mut validation_errors = Vec::new();
    if !draft {
        let pending = state.db.read(|c|get_all_json(c,
            "SELECT id,title FROM human_requests WHERE task_id=? AND kind='question' AND status='PENDING' ORDER BY created_at,id",
            params![id.task_id]))?;
        if !pending.is_empty() {
            let mut waiting = report_validation::issue(
                "USER_DECISION_PENDING",
                &Value::Null,
                "已有业务问题尚未答复，不能将相关口径默认确认后发布正式报告",
            );
            waiting["requests"] = json!(pending);
            waiting["blocks"] = json!(["publication"]);
            waiting["repairAction"] = json!(
                "保留已有可回答请求并继续独立章节；答复后应用明确口径再完整预检，不创建重复问题"
            );
            validation_errors.push(waiting);
        }
    }
    if !draft && (!pending_nodes.is_empty() || pending_results > 0) {
        let names = pending_nodes
            .iter()
            .map(|n| {
                n["title"]
                    .as_str()
                    .unwrap_or(n["node_id"].as_str().unwrap_or(""))
            })
            .collect::<Vec<_>>()
            .join("；");
        let mut waiting = report_validation::issue(
            "RESULTS_PENDING",
            &Value::Null,
            format!(
                "还有专业 part 未完成或未验收，不能生成最终报告。待完成：{}；待验收结果：{}",
                if names.is_empty() { "无" } else { &names },
                pending_results
            ),
        );
        waiting["blocks"] = json!(["publication"]);
        waiting["repairAction"] = json!("等待正在执行的专业任务完成并验收；同时修复其他章节诊断。无需让用户授权等待，也不要重复委派。");
        validation_errors.push(waiting);
    }

    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let contract = effective.delivery.sections.clone();
    let strict = !contract.is_empty();
    // A full preflight must expose independent repair items together. Returning
    // after the first chapter made each repair reveal another hidden failure.
    if !effective.delivery.obligations.is_empty() {
        let mut literal_issues = Vec::new();
        for section in &provided {
            for literal in section["allowedLiterals"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if chrono::NaiveDate::parse_from_str(literal, "%Y-%m-%d").is_err()
                    && literal.chars().any(|c| c.is_ascii_digit())
                    && literal.chars().all(|c| {
                        c.is_ascii_digit() || c.is_whitespace() || ".,+-%％−()（）".contains(c)
                    })
                {
                    literal_issues.push(report_validation::issue("UNBOUND_NUMERIC_LITERAL",section,format!("业务报告不能将纯数值 {} 加入 allowedLiterals；事实和情景参数须绑定 claim，编号/政策文本须使用完整字面量并说明出处",literal)));
                }
            }
        }
        validation_errors.extend(literal_issues);
    }
    provided.sort_by_key(|s| {
        contract
            .iter()
            .position(|c| Some(c.key.as_str()) == s["key"].as_str())
            .unwrap_or(usize::MAX)
    });

    // All findings once, with their execution role so section binds can filter.
    let findings: Vec<Value> = {
        let conn = state.db.read_conn();
        get_all_json(
            &conn,
            "SELECT f.*, e.role AS execution_role FROM findings f LEFT JOIN executions e ON e.id=f.execution_id WHERE f.task_id=? ORDER BY f.created_at, f.rowid",
            params![id.task_id],
        )?
    };
    let finding_by_id = |fid: &str| findings.iter().find(|f| f["id"].as_str() == Some(fid));
    let evidence_rows = state.db.read(|c| get_all_json(c,
        "SELECT e.*, v.name AS source_title, v.meta AS source_meta, v.blob_digest AS source_digest, v.mime AS source_mime FROM evidence e LEFT JOIN artifact_versions v ON v.id=e.material_version_id WHERE e.task_id=? ORDER BY e.created_at,e.id", params![id.task_id]))?;
    let evidence_by_id: std::collections::BTreeMap<String, &Value> = evidence_rows
        .iter()
        .filter_map(|e| e["id"].as_str().map(|id| (id.to_string(), e)))
        .collect();
    let mut selected_evidence = std::collections::BTreeSet::new();
    let mut source_cache: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    // The same immutable claim is often quoted in several chapters. Verify
    // its source once per candidate, while checking every chapter binding.
    // This cache never survives a candidate/rule/source snapshot change.
    let mut verified_sources = std::collections::HashSet::new();
    // Check every section binding before verifying sources. One metric can appear
    // in several chapters; reporting only its name made agents repair the wrong
    // chapter repeatedly. Do not select candidates or change draft bindings here.
    let all_confirmed_claims = crate::report::claims(
        &findings
            .iter()
            .filter(|f| f["state"] == "CONFIRMED")
            .collect::<Vec<_>>(),
    );
    let mut binding_errors = Vec::new();
    for section in &provided {
        let spec = contract.iter().find(|s| s.key == section["key"]);
        let selected_findings = selected_report_findings(section, &findings, spec);
        let claims = crate::report::claims(&selected_findings);
        for selector in crate::report::metric_selectors(section) {
            match crate::report::resolve_claim(&selector, &claims) {
                Err(error) => {
                    binding_errors.push(report_validation::binding_issue(
                        section,
                        &selector,
                        &claims,
                        &all_confirmed_claims,
                        error,
                    ));
                }
                Ok(claim) => {
                    // Legacy raw claims without a quote still use the legacy
                    // excerpt gate; derivations always validate every leaf.
                    if claim.get("derivation").is_some_and(|d| !d.is_null())
                        || !claim["quote"].as_str().unwrap_or("").trim().is_empty()
                    {
                        let source_key = claim.to_string();
                        if verified_sources.contains(&source_key) {
                            continue;
                        }
                        if let Err(error) = verify_claim_sources(
                            state,
                            &id.task_id,
                            claim,
                            &effective.rules,
                            &mut source_cache,
                            0,
                        ) {
                            let Some(source) = error.downcast_ref::<SourceFailure>() else {
                                return Err(error);
                            };
                            let mut item = source.0.clone();
                            item["section"] = section["key"].clone();
                            item["selector"] = json!(selector);
                            item["findingId"] = claim["_reportFindingId"].clone();
                            item["obligationIds"] = json!(effective
                                .delivery
                                .obligations
                                .iter()
                                .filter(|o| o.section == section["key"].as_str().unwrap_or("")
                                    && o.metrics
                                        .iter()
                                        .any(|m| Some(m.as_str()) == claim["metric"].as_str()))
                                .map(|o| &o.id)
                                .collect::<Vec<_>>());
                            item["blocks"] = json!(["claim", "dependent_decisions"]);
                            binding_errors.push(item);
                        } else {
                            verified_sources.insert(source_key);
                        }
                    }
                }
            }
        }
    }
    validation_errors.extend(binding_errors);
    let mut raw_source_errors = Vec::new();
    for section in &provided {
        let spec = contract.iter().find(|s| s.key == section["key"]);
        let selected = section["findingIds"].as_array();
        let selected_findings: Vec<&Value> = findings
            .iter()
            .filter(|finding| {
                if finding["state"] != "CONFIRMED" {
                    return false;
                }
                if let Some(ids) = selected {
                    ids.iter().any(|fid| fid == &finding["id"])
                } else {
                    spec.is_some_and(|spec| {
                        spec.bind_findings
                            .iter()
                            .any(|prefix| finding["key"].as_str().unwrap_or("").starts_with(prefix))
                            && (spec.bind_roles.is_empty()
                                || spec.bind_roles.iter().any(|r| {
                                    r == "all"
                                        || r == finding["execution_role"].as_str().unwrap_or("")
                                }))
                    })
                }
            })
            .collect();
        let available_claims = crate::report::claims(&selected_findings);
        for selector in crate::report::metric_selectors(section) {
            let Ok(claim) = crate::report::resolve_claim(&selector, &available_claims) else {
                // Already diagnosed above. Other chapters remain checkable.
                continue;
            };
            if claim.get("derivation").is_some_and(|d| !d.is_null()) {
                selected_evidence.extend(crate::calculation::evidence_ids(claim));
                continue;
            }
            let eid = claim["evidenceId"].as_str().unwrap_or("");
            let Some(evidence) = evidence_by_id.get(eid) else {
                let mut item = report_validation::issue(
                    "SOURCE_EVIDENCE_MISSING",
                    section,
                    format!("指标 {} 的证据 {} 不存在", selector, eid),
                );
                item["selector"] = json!(selector);
                item["evidenceId"] = json!(eid);
                raw_source_errors.push(item);
                continue;
            };
            let digest = evidence["source_digest"].as_str().unwrap_or("");
            let version = evidence["material_version_id"].as_str().unwrap_or("");
            // Publication uses the same extracted source as finding_commit,
            // including PDFs. A locator may point to a table header while the
            // claim quotes its actual row in the same immutable document.
            let source = if !digest.is_empty() && !version.is_empty() {
                if !source_cache.contains_key(version) {
                    source_cache.insert(
                        version.to_string(),
                        materials::material_text(&state.db, &state.blobs, version)?,
                    );
                }
                source_cache.get(version).map(String::as_str)
            } else {
                None
            };
            let diagnostic = |code: &str, error: anyhow::Error| -> Result<Value> {
                let mut item = report_validation::issue(code, section, error);
                item["selector"] = json!(selector);
                item["findingId"] = claim["_reportFindingId"].clone();
                item["metric"] = claim["metric"].clone();
                item["inputPath"] = json!("claim");
                item["evidenceId"] = json!(eid);
                item["locator"] = evidence["locator"].clone();
                item["dependencyDigest"] = json!(source_dependency_digest(
                    state,
                    &id.task_id,
                    claim,
                    &effective.rules
                )?);
                item["obligationIds"] = json!(effective
                    .delivery
                    .obligations
                    .iter()
                    .filter(|o| o.section == section["key"].as_str().unwrap_or("")
                        && o.metrics
                            .iter()
                            .any(|m| Some(m.as_str()) == claim["metric"].as_str()))
                    .map(|o| &o.id)
                    .collect::<Vec<_>>());
                Ok(item)
            };
            if let Err(error) = crate::report::verify_source_excerpt(claim, evidence, source) {
                raw_source_errors.push(diagnostic("SOURCE_EXCERPT_INVALID", error)?);
                continue;
            }
            if !effective.delivery.obligations.is_empty()
                && claim["quote"].as_str().unwrap_or("").trim().is_empty()
            {
                let mut raw = claim.clone();
                raw["quote"] = evidence["quote"].clone();
                if let Err(error) = crate::calculation::verify_raw_input(
                    &raw,
                    source.unwrap_or(evidence["quote"].as_str().unwrap_or("")),
                ) {
                    raw_source_errors.push(diagnostic("SOURCE_VALUE_MISMATCH", error)?);
                }
            }
            selected_evidence.extend(crate::calculation::evidence_ids(claim));
        }
        for finding in selected_findings {
            let evidences = serde_json::from_str::<Vec<String>>(
                finding["evidence_refs"].as_str().unwrap_or("[]"),
            )
            .unwrap_or_default();
            let mut supporting: Vec<_> = evidences
                .into_iter()
                .filter(|eid| evidence_by_id.contains_key(eid))
                .collect();
            supporting.sort_by_key(|eid| {
                let ev = evidence_by_id[eid];
                let authority = ev["authority"].as_str().unwrap_or("C");
                let quote = ev["quote"].as_str().unwrap_or("");
                let useful = quote.chars().count() >= 12
                    && quote.chars().any(|c| c.is_ascii_digit())
                    && ![
                        "Advertisement",
                        "China 简体中文",
                        "You searched",
                        "AI/HBM/服务器",
                        "财经首页",
                        "您当前位置",
                    ]
                    .iter()
                    .any(|t| quote.starts_with(t));
                (
                    if useful { 0 } else { 1 },
                    authority.to_string(),
                    eid.clone(),
                )
            });
            selected_evidence.extend(
                supporting
                    .into_iter()
                    .filter(|eid| {
                        let quote = evidence_by_id[eid]["quote"].as_str().unwrap_or("");
                        quote.chars().count() >= 12
                            && quote.chars().any(|c| c.is_ascii_digit())
                            && ![
                                "Advertisement",
                                "China 简体中文",
                                "You searched",
                                "AI/HBM/服务器",
                                "财经首页",
                                "您当前位置",
                            ]
                            .iter()
                            .any(|t| quote.starts_with(t))
                    })
                    .take(1),
            );
        }
    }
    validation_errors.extend(raw_source_errors);
    let mut source_numbers = std::collections::BTreeMap::new();
    let mut references = std::collections::BTreeMap::new();
    for ev in &evidence_rows {
        let eid = ev["id"].as_str().unwrap_or("");
        if !selected_evidence.contains(eid) {
            continue;
        }
        let source = ev["material_version_id"]
            .as_str()
            .unwrap_or(eid)
            .to_string();
        let next = source_numbers.len() + 1;
        let number = *source_numbers.entry(source).or_insert(next);
        references.insert(eid.to_string(), number);
    }

    // Policy hits come from every CONFIRMED finding, not just bound sections, so
    // a verified risk cannot be hidden by leaving it out of the narrative.
    let policy_hits: Vec<Value> = findings
        .iter()
        .filter(|f| f["state"].as_str() == Some("CONFIRMED"))
        .flat_map(|f| {
            let verdicts: Vec<Value> = f["verdicts"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            verdicts
                .into_iter()
                .filter(|v| v["verdict"] == "fail" && v["category"] == "policy")
                .map(|v| {
                    json!({
                        "ruleId": v["ruleId"],
                        "severity": v["severity"],
                        "detail": v["detail"],
                        "finding": f["key"],
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect();

    // Validate the model's references: must exist and be CONFIRMED.
    let mut rejected: Vec<String> = Vec::new();
    for section in &provided {
        if let Some(ids) = section["findingIds"].as_array() {
            for fid in ids.iter().filter_map(Value::as_str) {
                match finding_by_id(fid) {
                    None => rejected.push(format!("{}（不存在）", fid)),
                    Some(row) if row["state"].as_str() != Some("CONFIRMED") => {
                        rejected.push(format!(
                            "{}（{} 状态 {}）",
                            row["key"].as_str().unwrap_or(fid),
                            fid,
                            row["state"].as_str().unwrap_or("?")
                        ))
                    }
                    _ => {}
                }
            }
        }
    }
    if !rejected.is_empty() {
        return Err(report_validation::failure(vec![report_validation::issue(
            "FINDING_NOT_CONFIRMED",
            &Value::Null,
            format!(
                "报告引用了未确认或未通过校验的结论：{}。请返工后重新提交 finding。",
                rejected.join("；")
            ),
        )]));
    }

    let known_keys: Vec<String> = if strict {
        contract.iter().map(|s| s.key.clone()).collect()
    } else {
        provided
            .iter()
            .filter_map(|s| s["key"].as_str().map(ToString::to_string))
            .collect()
    };
    for section in &provided {
        let key = section["key"].as_str().unwrap_or("");
        if !known_keys.iter().any(|k| k == key) {
            return Err(report_validation::failure(vec![report_validation::issue(
                "SECTION_UNKNOWN",
                section,
                format!(
                    "未知章节 {}：报告章节由场景交付契约决定，合法值：{}",
                    key,
                    known_keys.join("、")
                ),
            )]));
        }
    }

    let unresolved: Vec<String> = {
        let conn = state.db.read_conn();
        get_all_json(
            &conn,
            "SELECT unresolved FROM execution_results WHERE task_id=? AND review_state='ACCEPTED'",
            params![id.task_id],
        )?
        .into_iter()
        .flat_map(|row| {
            row.get("unresolved")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                .unwrap_or_default()
        })
        .collect()
    };

    let mut markdown = format!(
        "# {}\n\n> 研究初稿 · 生成日期 {} · 供人工复核\n\n## 阅读说明\n\n本文区分已核实事实、分析判断与适用边界。数值引文对应文末参考文献；来源等级反映取证层级，不等同于业务评级。缺失数据不按零处理，情景假设不视为预测。\n\n## 目录\n\n{}\n\n",
        title,
        &chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap()).format("%Y-%m-%d 北京时间").to_string(),
        provided.iter().map(|s| format!("- {}", contract.iter().find(|c| Some(c.key.as_str()) == s["key"].as_str()).map(|c| c.title.as_str()).unwrap_or(s["title"].as_str().unwrap_or("章节")))).collect::<Vec<_>>().join("\n")
    );
    let mut missing: Vec<String> = Vec::new();
    let mut required_missing: Vec<String> = Vec::new();
    let mut sections_out: Vec<Value> = Vec::new();
    let mut used_findings: Vec<String> = Vec::new();
    let mut semantic_errors: Vec<Value> = Vec::new();

    for section in &provided {
        let key = section["key"].as_str().unwrap_or("").to_string();
        let spec = contract.iter().find(|s| s.key == key);
        let compiled_body = match crate::report::compile_tables(section) {
            Ok(body) => body,
            Err(error) => {
                validation_errors.push(report_validation::issue("TABLE_INVALID", section, error));
                section["body"].as_str().unwrap_or("").to_string()
            }
        };
        let raw_body = compiled_body.trim();
        let model_body = spec
            .map(|s| crate::report::normalize_section(raw_body, s))
            .unwrap_or_else(|| raw_body.to_string());
        let heading = spec
            .and_then(|s| {
                if s.title.trim().is_empty() {
                    None
                } else {
                    Some(s.title.clone())
                }
            })
            .or_else(|| section["title"].as_str().map(ToString::to_string))
            .unwrap_or_else(|| key.clone());

        // Server decides which findings belong to this section.
        let mut section_findings: Vec<&Value> = Vec::new();
        if let Some(spec) = spec {
            let selected_ids = section["findingIds"].as_array();
            for finding in &findings {
                if finding["state"].as_str() != Some("CONFIRMED") {
                    continue;
                }
                let selected = if let Some(ids) = selected_ids {
                    ids.iter().any(|fid| fid == &finding["id"])
                } else {
                    let fkey = finding["key"].as_str().unwrap_or("");
                    spec.bind_findings
                        .iter()
                        .any(|prefix| fkey.starts_with(prefix.as_str()))
                        && (spec.bind_roles.is_empty()
                            || spec.bind_roles.iter().any(|r| {
                                r == "all" || r == finding["execution_role"].as_str().unwrap_or("")
                            }))
                };
                if selected {
                    section_findings.push(finding);
                }
            }
        }

        semantic_errors.extend(report_validation::semantic_issues(
            section,
            &section_findings,
            &model_body,
        ));
        let mut parts: Vec<String> = Vec::new();
        if !model_body.is_empty() {
            let rendered = match render_claim_placeholders(
                &model_body,
                &section_findings,
                &section["allowedLiterals"],
            ) {
                Ok(rendered) => rendered,
                Err(error) => {
                    // Binding failures already identify the exact selector.
                    // Keep checking all other text and chapters, but never
                    // publish this incomplete compilation.
                    if !validation_errors.iter().any(|i| {
                        i["section"] == section["key"] && i["code"] == "CLAIM_BINDING_INVALID"
                    }) {
                        validation_errors.push(report_validation::issue(
                            "SECTION_CONTENT_INVALID",
                            section,
                            error,
                        ));
                    }
                    String::new()
                }
            };
            let readable = crate::report::readable_citations(&rendered, &references);
            // Unit checks must see server-substituted values and citations.
            // A raw {{claim:...}} followed by “个百分点” has no percent sign
            // until compilation, so checking the model text alone missed it.
            semantic_errors.extend(report_validation::presentation_issues(
                section,
                &section_findings,
                &readable,
            ));
            parts.push(readable);
        }
        // Charts are generated from verified claims, never from model-provided numeric arrays.
        let mut chart_specs = section["charts"].clone();
        if let Some(charts) = chart_specs.as_array_mut() {
            for chart in charts {
                for field in ["title", "caption"] {
                    if let Some(text) = chart[field].as_str() {
                        match render_claim_placeholders(
                            text,
                            &section_findings,
                            &section["allowedLiterals"],
                        ) {
                            Ok(text) => {
                                chart[field] =
                                    json!(crate::report::readable_citations(&text, &references))
                            }
                            Err(error) => {
                                let mut item =
                                    report_validation::issue("CHART_INVALID", section, error);
                                item["field"] = json!(field);
                                validation_errors.push(item);
                            }
                        }
                    }
                }
                if let Some(steps) = chart["steps"].as_array_mut() {
                    for step in steps {
                        if let Some(text) = step.as_str() {
                            match render_claim_placeholders(
                                text,
                                &section_findings,
                                &section["allowedLiterals"],
                            ) {
                                Ok(text) => *step = json!(text),
                                Err(error) => validation_errors.push(report_validation::issue(
                                    "CHART_INVALID",
                                    section,
                                    error,
                                )),
                            }
                        }
                    }
                }
            }
        }
        let charts =
            match crate::report::charts_markdown(&chart_specs, &section_findings, &references) {
                Ok(charts) => charts,
                Err(error) => {
                    validation_errors.push(report_validation::issue(
                        "CHART_INVALID",
                        section,
                        error,
                    ));
                    String::new()
                }
            };
        if let Some(spec) = spec {
            if let Err(error) = crate::report::validate_section(
                &model_body,
                spec,
                chart_specs.as_array().map(|c| c.len()).unwrap_or(0),
            ) {
                validation_errors.push(report_validation::issue(
                    "SECTION_ANALYSIS_MISSING",
                    section,
                    error,
                ));
            }
        }
        if !charts.is_empty() {
            parts.push(charts);
        }
        let section_refs: std::collections::BTreeSet<String> = section_findings
            .iter()
            .flat_map(|f| {
                serde_json::from_str::<Vec<String>>(f["evidence_refs"].as_str().unwrap_or("[]"))
                    .unwrap_or_default()
            })
            .collect();
        if !section_refs.is_empty() {
            let numbers = section_refs
                .iter()
                .filter_map(|e| references.get(e))
                .collect::<std::collections::BTreeSet<_>>();
            parts.push(format!(
                "本章依据：{}。",
                numbers
                    .into_iter()
                    .map(|n| format!("[{n}]"))
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        if let Some(spec) = spec {
            if spec.gap_section && effective.delivery.decision_policy.is_none() {
                if !effective.delivery.obligations.is_empty() {
                    // Accepted child results are historical observations. A later
                    // calculation can resolve them without editing that result.
                    // Current gaps come from the publication-time assessments;
                    // preserve the old observations in version metadata for audit.
                    parts.push("当前待核事项见本章及文末业务履约清单。执行过程中提交的原始待核记录另存于本报告审计快照，不直接作为当前缺口；原始记录的保留不表示问题仍未解决，也不表示已经闭环。".into());
                } else if unresolved.is_empty() {
                    parts.push("本轮已验收结果未登记额外缺口；不代表材料已穷尽。请结合上述分析及原始资料复核后归档。".into());
                } else {
                    let mut seen = std::collections::BTreeSet::new();
                    let lines: Vec<String> = unresolved
                        .iter()
                        .filter(|item| seen.insert((*item).clone()))
                        .map(|item| format!("- {}", item))
                        .collect();
                    parts.push(lines.join("\n"));
                }
            }
        }
        let body = parts.join("\n\n");
        let mut status = "confirmed";
        if body.trim().is_empty() {
            // A rejected compilation is not an absent chapter. The original
            // text remains available for local repair; avoid a second,
            // misleading missing-section error for the same root cause.
            if !model_body.is_empty() {
                status = "invalid";
            } else {
                status = "pending";
                missing.push(heading.clone());
                if spec.map(|s| s.required).unwrap_or(false) {
                    required_missing.push(heading.clone());
                }
            }
            // Keep required gaps visible instead of silently omitting them.
            parts.push(format!(
                "本章节暂无已确认结论（章节 {} 必填，服务端未收集到足够证据）。",
                key
            ));
        }
        let body = parts.join("\n\n");
        for finding in &section_findings {
            if let Some(fid) = finding["id"].as_str() {
                if !used_findings.iter().any(|f| f == fid) {
                    used_findings.push(fid.to_string());
                }
            }
        }
        let ids: Vec<String> = section_findings
            .iter()
            .filter_map(|f| f["id"].as_str().map(ToString::to_string))
            .collect();
        // Freeze the exact claim-to-finding choice used by this chapter. This
        // is part of the report snapshot so a later reviewer can reproduce
        // why a particular derivation was selected when several confirmed
        // findings contain the same metric under different entity labels.
        let available_claims = crate::report::claims(&section_findings);
        let reference_bindings: Vec<Value> = crate::report::metric_selectors(section)
            .into_iter()
            .filter_map(|selector| {
                let claim = crate::report::resolve_claim(&selector, &available_claims).ok()?;
                let evidence_ids = crate::calculation::evidence_ids(claim);
                Some(json!({
                    "selector": selector,
                    "findingId": claim["_reportFindingId"],
                    "metric": claim["metric"],
                    "entity": claim["entity"],
                    "period": claim["period"],
                    "scope": claim["scope"],
                    "unit": claim["unit"],
                    "value": claim["value"],
                    "evidenceIds": evidence_ids,
                }))
            })
            .collect();
        sections_out.push(json!({
            "key": key,
            "title": heading,
            "status": status,
            "findingIds": ids,
            "referenceBindings": reference_bindings,
            "body": body,
        }));
        markdown.push_str(&format!("## {}\n\n{}\n\n", heading, body));
    }

    validation_errors.extend(semantic_errors);
    let mut assurance = crate::assurance::assess(&effective, &findings, &provided, !draft);
    if assurance["canPublish"] != true {
        validation_errors.extend(report_validation::obligation_issues(&assurance));
    }
    if !draft {
        for spec in contract.iter().filter(|spec| spec.required) {
            if !provided.iter().any(|section| section["key"] == spec.key)
                && !required_missing.iter().any(|key| key == &spec.key)
            {
                required_missing.push(if spec.title.trim().is_empty() {
                    spec.key.clone()
                } else {
                    spec.title.clone()
                });
            }
        }
        if !required_missing.is_empty() {
            validation_errors.push(report_validation::issue(
                "REQUIRED_SECTIONS_MISSING",
                &Value::Null,
                format!(
                    "必答章节缺少内容：{}。报告章节由场景交付契约决定，不能省略必答项。",
                    required_missing.join("、")
                ),
            ));
        }
    }
    // Assessments are reader-facing too: they obey the same numeric/source gate.
    for row in assurance["rows"].as_array_mut().into_iter().flatten() {
        let Some(section) = provided.iter().find(|s| s["key"] == row["section"]) else {
            continue;
        };
        let selected: Vec<&Value> = findings
            .iter()
            .filter(|f| {
                f["state"] == "CONFIRMED"
                    && sections_out
                        .iter()
                        .find(|s| s["key"] == section["key"])
                        .and_then(|s| s["findingIds"].as_array())
                        .is_some_and(|ids| ids.contains(&f["id"]))
            })
            .collect();
        let obligation_id = row["id"].clone();
        let assessment_error = |field: &str, error: anyhow::Error| {
            let mut item = report_validation::issue("ASSESSMENT_INVALID", section, error);
            item["obligationId"] = obligation_id.clone();
            item["field"] = json!(field);
            item
        };
        for field in ["analysis", "creditImpact", "nextAction", "reason"] {
            if let Some(value) = row["assessment"][field].as_str() {
                match render_claim_placeholders(value, &selected, &section["allowedLiterals"]) {
                    Ok(text) => {
                        row["assessment"][field] =
                            json!(crate::report::readable_citations(&text, &references))
                    }
                    Err(error) => validation_errors.push(assessment_error(field, error)),
                }
            }
        }
        if let Some(review) = row["assessment"]["review"].as_object_mut() {
            for (field, value) in review.iter_mut() {
                if let Some(raw) = value.as_str() {
                    match render_claim_placeholders(raw, &selected, &section["allowedLiterals"]) {
                        Ok(text) => {
                            *value = json!(crate::report::readable_citations(&text, &references))
                        }
                        Err(error) => validation_errors
                            .push(assessment_error(&format!("review.{field}"), error)),
                    }
                }
            }
        }
    }
    let decision_complete = assurance["decision"]["status"] == "declined";
    if effective.delivery.completion_target == "formal_decision"
        && effective.delivery.decision_policy.is_some()
        && !draft
    {
        if !decision_complete && assurance["decisionBoundary"] == "research_only" {
            let mut item = report_validation::issue("DECISION_NOT_RESOLVED",&Value::Null,
                "正式交付尚未形成可核验决策。按 decision.tests 定位具体门槛：缺输入先取证和计算；冲突值核查原文后用同一显式 finding 引用统一正文与决策。用户已授权的方法不需反复请求授权，真正无法取得的业务输入才询问用户。");
            item["decision"] = assurance["decision"].clone();
            validation_errors.push(item);
        }
        for section in &provided {
            let body = crate::report::compile_tables(section)
                .unwrap_or_else(|_| section["body"].as_str().unwrap_or("").to_string());
            if [
                "待确认",
                "待核实",
                "待补充",
                "待统一",
                "待明确",
                "待补证",
                "留待后续",
                "后续补做",
                "资料缺口",
                "暂不可算",
                "暂不测算",
            ]
            .iter()
            .any(|term| body.contains(term))
            {
                validation_errors.push(report_validation::issue("UNRESOLVED_REPORT_TEXT",section,
                    "正式报告正文包含未闭环占位。先取证或询问用户；已触发否决时明确记录不授信及该项目对本次拒绝的适用范围，不可宣称未调查的事实已核实。"));
            }
        }
    }
    if !validation_errors.is_empty() {
        return Err(report_validation::failure(validation_errors));
    }
    if draft {
        state.db.write(|tx| {
            report_validation::ensure_current(&tx.tx,id,args)?;
            for section in &provided {
                tx.tx.execute("INSERT INTO report_section_drafts(task_id,requirement_version,section_key,content,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(task_id,requirement_version,section_key) DO UPDATE SET content=excluded.content,updated_at=excluded.updated_at", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1), section["key"].as_str().unwrap_or(""), section.to_string(), now()])?;
            }
            report_validation::activate_revision(&tx.tx, &id.task_id)?;
            tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id,"main"), "report.section_saved", json!({"sectionKeys": provided.iter().map(|s| s["key"].clone()).collect::<Vec<_>>(), "requirementVersion": task["requirement_version"]}))?;
            Ok(())
        })?;
        let rows = state.db.read(|c| get_all_json(c, "SELECT section_key FROM report_section_drafts WHERE task_id=? AND requirement_version=?", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1)]))?;
        let saved: Vec<_> = rows
            .iter()
            .filter_map(|r| r["section_key"].as_str())
            .collect();
        return Ok(
            json!({"status":"DRAFT_SAVED", "savedSections":saved, "remainingSections":contract.iter().filter(|c| c.required && !saved.contains(&c.key.as_str())).map(|c| &c.key).collect::<Vec<_>>(), "next":"继续逐章保存；完成后用 useDraft=true、draft=false、sections=[] 合成。草稿尚未交付。"}),
        );
    }

    if decision_complete {
        if let Some(policy) = &effective.delivery.decision_policy {
            if !policy.report_groups.is_empty() {
                let intro = markdown.split("## 目录").next().unwrap_or("").to_string();
                markdown = format!(
                    "{}## 目录\n\n{}\n\n",
                    intro,
                    policy
                        .report_groups
                        .iter()
                        .map(|g| format!("- {}", g.title))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
                for group in &policy.report_groups {
                    markdown.push_str(&format!("## {}\n\n", group.title));
                    for key in &group.sections {
                        if let Some(section) = sections_out.iter().find(|s| s["key"] == *key) {
                            if group.sections.len() > 1 {
                                markdown.push_str(&format!(
                                    "### {}\n\n",
                                    section["title"].as_str().unwrap_or(key)
                                ));
                            }
                            let body = section["body"]
                                .as_str()
                                .unwrap_or("")
                                .lines()
                                .map(|l| {
                                    if l.starts_with('#') {
                                        format!("#{l}")
                                    } else {
                                        l.to_string()
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            markdown.push_str(&body);
                            markdown.push_str("\n\n");
                        }
                    }
                }
            }
        }
    }
    if assurance["obligationCount"].as_u64().unwrap_or(0) > 0 {
        let rows = assurance["rows"].as_array().cloned().unwrap_or_default();
        let audit_findings: std::collections::BTreeSet<String> = rows
            .iter()
            .flat_map(|r| r["findingIds"].as_array().cloned().unwrap_or_default())
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let audit_evidence: std::collections::BTreeSet<String> = rows
            .iter()
            .flat_map(|r| r["evidenceIds"].as_array().cloned().unwrap_or_default())
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assurance["findings"] = json!(findings
            .iter()
            .filter(|f| f["id"]
                .as_str()
                .is_some_and(|id| audit_findings.contains(id)))
            .collect::<Vec<_>>());
        assurance["evidence"] = json!(evidence_rows
            .iter()
            .filter(|e| e["id"]
                .as_str()
                .is_some_and(|id| audit_evidence.contains(id)))
            .collect::<Vec<_>>());
        assurance["requirementVersion"] = task["requirement_version"].clone();
        markdown = crate::domain::adapter::active().decorate_report(markdown, &assurance, &contract, decision_complete);
    }

    // Policy hits are appended by the server so a verified risk cannot be hidden.
    if !policy_hits.is_empty() {
        markdown.push_str("## 领域政策约束与处置要求\n\n");
        markdown.push_str("| 规则 | 级别 | 命中结论 | 关联结论 |\n|---|---|---|---|\n");
        for row in &policy_hits {
            markdown.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                row["ruleId"].as_str().unwrap_or(""),
                row["severity"].as_str().unwrap_or(""),
                row["detail"].as_str().unwrap_or(""),
                row["finding"].as_str().unwrap_or("")
            ));
        }
        markdown.push_str(if decision_complete {
            "\n上述风险已纳入拒绝决定；不以附加条件覆盖偿债否决。\n\n"
        } else {
            "\n以上风险必须纳入业务裁决，按适用政策处置。\n\n"
        });
    }

    markdown.push_str("## 参考文献与取证说明\n\n文献编号对应原始材料或公开网页，同一来源的多个取证定位合并列示；逐条证据原文仍保留在任务依据记录中。A/B/C 为领域包来源分级，不是企业业务评级。\n\n| 编号 | 来源材料 | 等级与取证日期 | 定位 |\n|---|---|---|---|\n");
    let mut bibliography: std::collections::BTreeMap<usize, Vec<&Value>> =
        std::collections::BTreeMap::new();
    for ev in &evidence_rows {
        if let Some(number) = ev["id"].as_str().and_then(|eid| references.get(eid)) {
            bibliography.entry(*number).or_default().push(ev);
        }
    }
    for (number, group) in &bibliography {
        let ev = group[0];
        let source_meta: Value =
            serde_json::from_str(ev["source_meta"].as_str().unwrap_or("{}")).unwrap_or_default();
        let raw_title = ev["source_title"].as_str().unwrap_or("来源材料");
        let title = source_meta["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .unwrap_or(raw_title);
        let digest = ev["source_digest"].as_str().unwrap_or("");
        let source_text = if digest.is_empty() {
            None
        } else {
            if !source_cache.contains_key(digest) {
                if let Ok(bytes) = state.blobs.read(digest) {
                    source_cache.insert(
                        digest.to_string(),
                        String::from_utf8_lossy(&bytes).to_string(),
                    );
                }
            }
            source_cache.get(digest).map(String::as_str)
        };
        let url = ["url", "sourceUrl", "originUrl"]
            .iter()
            .filter_map(|key| source_meta[*key].as_str())
            .map(str::trim)
            .find(|url| !url.is_empty())
            .unwrap_or("");
        let title = crate::report::source_label(title, url, source_text);
        let source = if url.starts_with("https://") || url.starts_with("http://") {
            format!(
                "[{}]({})",
                crate::report::cell(&title).replace(['[', ']'], ""),
                url.replace(')', "%29").replace(' ', "%20")
            )
        } else {
            crate::report::cell(&title)
        };
        let locations: Vec<String> = group
            .iter()
            .filter_map(|ev| {
                let locator: Value =
                    serde_json::from_str(ev["locator"].as_str().unwrap_or("{}")).ok()?;
                if let Some(page) = locator["page"].as_i64() {
                    Some(format!("第 {} 页", page))
                } else {
                    locator["line"]
                        .as_i64()
                        .or_else(|| locator["startLine"].as_i64())
                        .map(|line| format!("第 {} 行", line))
                }
            })
            .collect();
        let distinct: std::collections::BTreeSet<String> = locations.into_iter().collect();
        let locator = if distinct.is_empty() {
            "见任务依据记录".into()
        } else {
            distinct
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join("、")
        };
        markdown.push_str(&format!(
            "| [{}] | {} | {} · {} | {} |\n",
            number,
            source,
            crate::report::cell(ev["authority"].as_str().unwrap_or("C")),
            ev["created_at"]
                .as_str()
                .unwrap_or("")
                .split('T')
                .next()
                .unwrap_or("未记录"),
            crate::report::cell(&locator)
        ));
    }
    if bibliography.is_empty() {
        markdown.push_str("| - | 尚无已核实来源 | - | 需补证后形成信用判断 |\n");
    }
    let sections = sections_out;
    let report_references: Vec<Value> = sections
        .iter()
        .flat_map(|section| {
            section["referenceBindings"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    assurance["reportReferences"] = json!(report_references);

    report_validation::ensure_current(&state.db.read_conn(), id, args)?;
    if args["assessOnly"] == true {
        assurance["candidateDigest"] = args["_candidateDigest"].clone();
        assurance["validationScope"] = json!("full_publication");
        assurance["issues"] = json!([]);
        state.db.write(|tx| {
            report_validation::ensure_current(&tx.tx, id, args)?;
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::af(),
                "report.validation",
                assurance.clone(),
            )?;
            Ok(())
        })?;
        return Ok(assurance);
    }
    let assurance_digest = crate::scenario::digest_text(&assurance.to_string());
    let _publication = state.blobs.publication();
    crate::deletion::require_live_task(&state.db, &id.task_id)?;
    let (digest, size) = state.blobs.put_text(&markdown)?;
    let version_id = new_id("artv");
    let artifact_id = new_id("art");
    let now = now();
    let publication:Value = state.db.write(|tx| {
        let active:String=tx.tx.query_row("SELECT status FROM tasks WHERE id=?",params![id.task_id],|r|r.get(0))?;
        if !matches!(active.as_str(),"ACTIVE"|"REVIEWING") {return Err(report_validation::failure(vec![report_validation::issue("TASK_NOT_ACTIVE",&Value::Null,"任务已停止")]));}
        if let Some(mut existing)=get_json(&tx.tx,"SELECT id AS artifactVersionId,artifact_id AS artifactId,version,blob_digest AS digest FROM artifact_versions WHERE task_id=? AND kind='report' AND json_extract(meta,'$.candidateDigest')=? ORDER BY version DESC LIMIT 1",params![id.task_id,args["_candidateDigest"].as_str()])? {
            existing["alreadyPublished"]=json!(true);return Ok(existing);
        }
        report_validation::ensure_current(&tx.tx,id,args)?;
        let existing: Option<(String, i64)> = tx.tx.query_row("SELECT id,current_version FROM artifacts WHERE task_id=? AND kind='report' ORDER BY created_at LIMIT 1", params![id.task_id], |row| Ok((row.get(0)?, row.get(1)?))).ok();
        let (artifact_id, version) = if let Some((aid, cur)) = existing {
            let v = cur + 1;
            tx.tx.execute("UPDATE artifacts SET current_version=?, name=? WHERE id=?", params![v, title, aid])?;
            (aid, v)
        } else {
            tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?,'report',?,1,?)", params![artifact_id, id.task_id, title, now])?;
            (artifact_id.clone(), 1)
        };
        let meta = json!({ "sections": sections, "sourceSections": provided, "missingSections": missing, "requirementVersion": task["requirement_version"], "presentationVersion": 4, "candidateDigest":args["_candidateDigest"], "acceptedResultIds":report_validation::snapshot(&tx.tx,id,args)?["acceptedResultIds"], "referenceCount": bibliography.len(), "assurance": assurance, "assuranceDigest": assurance_digest, "historicalUnresolved": unresolved });
        let target_pending=effective.delivery.completion_target=="formal_decision" && assurance["decisionBoundary"]=="research_only";
        if !target_pending {
            tx.tx.execute("DELETE FROM report_section_drafts WHERE task_id=? AND requirement_version=?", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1)])?;
        }
        tx.tx.execute(
            "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,?, 'report', ?,?, 'text/markdown', ?,?,NULL,?,?)",
            params![version_id, artifact_id, id.task_id, version, title, digest, size as i64, id.execution_id, meta.to_string(), now],
        )?;
        // A rendered report completes the main-agent nodes (cross-check + report),
        // but the task is only ready for user review after every professional part
        // in the CURRENT plan version is DONE. This prevents an interim report from
        // making a rework look finished while a child is still executing.
        if !target_pending {
        tx.tx.execute(
            "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND assignee='main'",
            params![now, id.task_id, id.task_id],
        )?;
        } else {
            tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"report.completion_blocked",json!({"target":"formal_decision","actual":"research_only","reason":"研究稿可保存，正式任务仍需补证或政策授权","recoveryDigest":report_validation::recovery_digest(&tx.tx,&id.task_id)?}))?;
            tx.tx.execute("UPDATE executions SET run_state='WAITING_USER',updated_at=? WHERE id=?",params![now,id.execution_id])?;
        }
        let pending_parts: i64 = tx.tx.query_row(
            "SELECT COUNT(*) FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND assignee<>'main' AND lower(status) NOT IN ('done','completed','cancelled')",
            params![id.task_id, id.task_id],
            |row| row.get(0),
        )?;
        let ready = if pending_parts == 0 && !target_pending { "REVIEWING" } else { "ACTIVE" };
        tx.tx.execute("UPDATE tasks SET status=?, updated_at=? WHERE id=?", params![ready, now, id.task_id])?;
        let rendered = tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "report.rendered", json!({ "artifactVersionId": version_id, "version": version, "digest": digest, "missingSections": missing, "assurance": crate::assurance::summary(&assurance), "assuranceDigest": assurance_digest }))?;
        tx.tx.execute("UPDATE artifact_versions SET record_id=? WHERE id=?", params![rendered.record_id, version_id])?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "artifact.created", json!({ "artifactId": artifact_id, "artifactVersionId": version_id, "kind": "report", "name": title }))?;
        Ok(json!({ "artifactVersionId": version_id, "artifactId": artifact_id, "version": version, "digest": digest, "missingSections": missing, "assurance": crate::assurance::summary(&assurance), "assuranceDigest": assurance_digest, "completionBlocked":target_pending }))
    })?;
    if publication["completionBlocked"] == true {
        let recovery = report_validation::recovery_digest(&state.db.read_conn(), &id.task_id)
            .unwrap_or_default();
        let dependency = crate::scenario::digest_text(
            &json!({"code":"DECISION_NOT_RESOLVED","task":id.task_id,"recoveryDigest":recovery})
                .to_string(),
        );
        let details = json!({
            "candidateDigest": args["_candidateDigest"],
            "issues": [{
                "code":"DECISION_NOT_RESOLVED",
                "section":"recommendation",
                "message":"研究稿已保存，但正式授信决策仍需要补证或政策授权",
                "dependencyDigest":dependency
            }]
        });
        report_validation::validation_decision_request(state, id, &details, &recovery)?;
        let _ = insert_message(&state.db,&id.task_id,&id.execution_id,"system","af","研究报告已保存；正式授信仍需处理业务决定请求。现有证据和报告均已保留，不依赖本问题的工作继续执行，答复后恢复对应修复。");
    }
    Ok(publication)
}

async fn tool_archive_report(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_archive_report is main-only");
    }
    require_legacy_delivery_path(state, &id.task_id, "af_archive_report")?;
    let report_version_id = args["reportVersionId"].as_str().unwrap_or("");
    let request_id = new_id("req");
    let action_id = new_id("act");
    let action_hash =
        crate::scenario::digest_text(&format!("{}:{}", id.task_id, report_version_id));
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO human_requests (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
             VALUES (?,?,?,?, 'approval','PENDING','归档报告','报告已生成，是否批准归档？','[]',?,?, '9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
            params![request_id, id.task_id, id.execution_id, id.generation, action_id, action_hash, json!({ "reportVersionId": report_version_id }).to_string(), now()],
        )?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "action.prepared", json!({ "requestId": request_id, "reportVersionId": report_version_id }))?;
        Ok(())
    })?;
    for _ in 0..36_000 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let row = state.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM human_requests WHERE id=?",
                params![request_id],
            )
        })?;
        let Some(row) = row else {
            bail!("approval disappeared")
        };
        if row["status"].as_str() != Some("PENDING") {
            let answer: Value = row["answer"]
                .as_str()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({}));
            if answer["decision"].as_str() == Some("approve") {
                let archive_id = new_id("arc");
                let manifest =
                    crate::scenario::digest_text(&format!("{}:{}", id.task_id, report_version_id));
                state.db.write(|tx| {
                    tx.tx.execute("INSERT OR IGNORE INTO archives (id,task_id,report_version_id,approval_id,manifest_digest,action_key,created_at) VALUES (?,?,?,?,?,?,?)",
                        params![archive_id, id.task_id, report_version_id, request_id, manifest, format!("archive:{}", report_version_id), now()])?;
                    tx.tx.execute("UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?", params![now(), id.task_id])?;
                    tx.audit(&id.task_id, Some(&id.execution_id), Actor::user("user"), "action.approved", json!({ "requestId": request_id }))?;
                    tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "action.committed", json!({ "archiveId": archive_id }))?;
                    tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "report.archived", json!({ "archiveId": archive_id, "reportVersionId": report_version_id }))?;
                    Ok(())
                })?;
                return Ok(
                    json!({ "state": "SUCCEEDED", "archiveId": archive_id, "manifestDigest": manifest }),
                );
            }
            return Ok(json!({ "state": "REJECTED" }));
        }
    }
    bail!("approval timed out")
}

fn tool_recover_execution(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" { bail!("af_recover_execution is main-only"); }
    let target = args["executionId"].as_str().unwrap_or("");
    let decision = args["decision"].as_str().unwrap_or("");
    if !matches!(decision, "retry" | "restart" | "resume") {
        bail!("恢复动作只支持 retry|restart|resume；不能用恢复工具取消问题或接管专业执行");
    }
    let exec = execution_row(&state.db, target)?;
    if exec["task_id"].as_str() != Some(&id.task_id) || exec["role"] == "main" {
        bail!("只能恢复本任务的专业或兜底执行");
    }
    if task_row(&state.db, &id.task_id)?["status"] != "ACTIVE" {
        bail!("只能恢复执行中的任务");
    }
    if !matches!(exec["status"].as_str(), Some("FAILED" | "STOPPED" | "UNKNOWN")) {
        bail!("当前执行状态 {} 不能重启：待审先验收，已通过直接复用，运行中等待原角色", exec["status"]);
    }
    let pending: i64 = state.db.read(|c| c.query_row(
        "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND execution_id=? AND status='PENDING'",
        params![id.task_id,target], |r| r.get(0)))?;
    if pending > 0 || state.real.is_alive(target) { bail!("仍有用户问题或活动进程，不能以恢复绕过等待"); }
    respawn_contract_binding(state, &id.task_id, &exec)?;
    let new_execution = create_respawn_execution(state, &id.task_id, target, decision, "execution.recovery_requested")?;
    state.db.write(|tx| {
        tx.tx.execute("UPDATE executions SET status='REWORK',run_state='IDLE',cleanup_state='RELEASED',updated_at=? WHERE id=? AND task_id=?", params![now(),target,id.task_id])?;
        Ok(())
    })?;
    let prompt = format!("恢复原专业任务，沿用冻结契约和前序证据；不重做已验收的独立结果。{}\n{}",
        rebuild_contract_line(state, &id.task_id, &exec), args["note"].as_str().unwrap_or(""));
    if let Err(error) = spawn_execution(state, &id.task_id, &new_execution, &prompt) {
        state.db.write(|tx| {
            tx.tx.execute("UPDATE executions SET status='FAILED',run_state='IDLE',cleanup_state='RELEASED',updated_at=? WHERE id=?",params![now(),new_execution])?;
            tx.audit(&id.task_id,Some(&new_execution),Actor::af(),"execution.recovery_failed",json!({"error":error.to_string(),"predecessor":target}))?;
            Ok(())
        })?;
        return Err(error);
    }
    Ok(json!({"executionId":new_execution,"predecessorExecutionId":target,"role":exec["role"],"status":"STARTING"}))
}

// Coordination is durable and visible to both participants, without exposing
// internal role questions as user decisions or holding a long HTTP waiter.
fn coordination_requests(state: &AppState, id: &ExecIdentity) -> Result<Vec<Value>> {
    let rows = state.db.read(|c| get_all_json(c,
        "SELECT payload FROM audit_events WHERE task_id=? AND type='coordination.requested' ORDER BY seq",
        params![id.task_id]))?;
    let mut requests = Vec::new();
    for row in rows {
        let mut request: Value = serde_json::from_str(row["payload"].as_str().unwrap_or("{}"))?;
        if id.role != "main" && request["executionId"].as_str() != Some(&id.execution_id) { continue; }
        let answer = state.db.read(|c| get_json(c,
            "SELECT payload FROM audit_events WHERE task_id=? AND type='coordination.answered' AND json_extract(payload,'$.requestId')=? ORDER BY seq DESC LIMIT 1",
            params![id.task_id,request["requestId"].as_str().unwrap_or("")]))?;
        request["status"] = json!(if answer.is_some() { "ANSWERED" } else { "PENDING" });
        if let Some(answer) = answer {
            request["answer"] = serde_json::from_str::<Value>(answer["payload"].as_str().unwrap_or("{}"))?["note"].clone();
        }
        requests.push(request);
    }
    Ok(requests)
}

fn tool_update_assignment(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_update_assignment is main-only");
    }
    let execution_id = args["executionId"].as_str().unwrap_or("");
    let note = args["note"]
        .as_str()
        .or(args["goal"].as_str())
        .unwrap_or("");
    let target = execution_row(&state.db, execution_id)?;
    if target["task_id"].as_str() != Some(&id.task_id) || target["role"] == "main" {
        bail!("只能给本任务的专业执行补充要求");
    }
    if note.trim().is_empty() { bail!("补充要求或答复不能为空"); }
    let request_id = args["requestId"].as_str();
    if let Some(request_id) = request_id {
        if !coordination_requests(state,id)?.iter().any(|r| r["requestId"] == request_id && r["executionId"] == execution_id && r["status"] == "PENDING") {
            bail!("协调请求不存在、已回复或不属于目标执行");
        }
    }
    let version: i64 = state.db.write(|tx| {
        if let Some(node_id) = target["plan_node_id"].as_str().filter(|node| !node.is_empty()) {
            require_current_execution(&tx.tx, &id.task_id, node_id, execution_id, "补充要求")?;
        }
        let v: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        tx.tx.execute(
            "UPDATE executions SET updated_at=? WHERE id=?",
            params![now(), execution_id],
        )?;
        tx.audit(
            &id.task_id,
            Some(execution_id),
            Actor::agent(&id.execution_id, "main"),
            "execution.assignment_updated",
            json!({ "requirementVersion": v, "note": note }),
        )?;
        if let Some(request_id) = request_id {
            tx.audit(&id.task_id,Some(execution_id),Actor::agent(&id.execution_id,"main"),"coordination.answered",json!({"requestId":request_id,"executionId":execution_id,"note":note}))?;
        }
        Ok(v)
    })?;
    let _ = send_prompt(
        state,
        execution_id,
        &format!("【AF 补充要求】requirementVersion={}。{}", version, note),
    );
    Ok(json!({ "requirementVersion": version }))
}

#[cfg(test)]
mod scenario_runtime_tests {
    use super::*;
    use crate::scenario::schema::{DeliveryDef, DeliverySectionDef};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("af-test-{}-{}", tag, uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn task_scoped_prompt_and_plugin_call_enforce_bindings() {
        let data_dir = temp_dir("runtime");
        let config_path = data_dir.join("af.yaml");
        std::fs::write(
            &config_path,
            format!(
                "projectId: af-test\ndataDir: {}\nscenario:\n  dir: {}/missing\npolicies:\n  disabledTools: [af.web_search]\n  roleTools:\n    main: [af.plan, af.delegate, af.review_result, af.report_render, af.ask_user, af.context_read, af.progress, af.plugin_call, af.skill_read]\n    compliance: [af.context_read, af.plugin_call, af.submit_result, af.skill_read]\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\n",
                data_dir.display(),
                data_dir.display()
            ),
        )
        .unwrap();
        let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
        let state = AppState::new(config).unwrap();

        // Mock read-only HTTP connector.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(_) => return,
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = r#"{"ok":true,"cashflow":123}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });

        state
            .scenarios
            .install_plugin_manifest(
                &json!({
                    "schemaVersion": 1,
                    "id": "finance-query",
                    "name": "财务查询",
                    "runner": "http-connector",
                    "operations": [{
                        "id": "read_cashflow",
                        "effect": "read",
                        "method": "GET",
                        "connectionType": "finance-system",
                        "inputSchema": { "type": "object", "additionalProperties": false, "properties": { "companyId": { "type": "string" } } }
                    }]
                }),
                "test",
            )
            .unwrap();
        let connection = state
            .scenarios
            .create_connection(
                "test",
                "mock finance",
                "finance-query",
                "finance-system",
                &format!("http://127.0.0.1:{}/finance", port),
                &json!({}),
                None,
            )
            .unwrap();
        let connection_id = connection["id"].as_str().unwrap().to_string();
        assert_eq!(
            state.scenarios.verify_connection(&connection_id).unwrap()["state"],
            "VERIFIED"
        );
        state
            .scenarios
            .install_skill_text(
                "clause-check",
                "条款逐条核对",
                "# 条款逐条核对\n\n逐条核对强制条款。",
                "test",
            )
            .unwrap();

        let draft = state.scenarios.create_draft("test", true).unwrap();
        let draft_id = draft["id"].as_str().unwrap().to_string();
        let seq = draft["seq"].as_i64().unwrap();
        state
            .scenarios
            .patch_draft(
                &draft_id,
                seq,
                &json!({
                    "business": {"name": "设备投标响应", "goal": "生成可复核的投标响应"},
                    "roles": {
                        "main": {"prompt": "你是投标主 Agent。", "tools": ["af.plan","af.delegate","af.review_result","af.report_render","af.ask_user","af.context_read","af.progress","af.plugin_call","af.skill_read"]},
                        "compliance": {"name": "合规 Agent", "description": "核对强制条款", "whenToUse": "需要合规审查时", "prompt": "你是合规 Agent。", "tools": ["af.context_read","af.material_list","af.web_search","af.plugin_call","af.submit_result","af.skill_read"], "skills": [{"extensionId": "clause-check", "name": "条款逐条核对", "status": "INSTALLED"}]}
                    },
                    "delivery": {
                        "template": "## Technical {#technical}\n\n## Compliance {#compliance}",
                        "sections": [
                            {"key": "technical", "title": "技术响应", "requirement": "逐条响应"},
                            {"key": "compliance", "title": "合规审查", "requirement": "核对条款"}
                        ]
                    },
                    "pluginBindings": [{
                        "pluginId": "finance-query",
                        "operationId": "read_cashflow",
                        "connectionId": connection_id
                    }]
                }),
                "test",
                true,
                Some("test"),
            )
            .unwrap();
        let preview = state.scenarios.preview(&draft_id).unwrap();
        let digest = preview["previewDigest"].as_str().unwrap().to_string();
        let seq = preview["draftSeq"].as_i64().unwrap();
        state
            .scenarios
            .authorize_apply(&draft_id, seq, &digest, "test", "test", None)
            .unwrap();
        state
            .scenarios
            .apply(crate::scenario::ApplyCommand {
                draft_id,
                expected_seq: seq,
                preview_digest: Some(digest),
                actor_id: "test".into(),
                source: "test".into(),
                source_ref: None,
                idempotency_key: None,
            })
            .unwrap();
        let effective = state.scenarios.current_effective().unwrap().unwrap();
        assert!(effective.roles["compliance"].prompt.contains("合规 Agent"));
        assert_eq!(effective.roles["compliance"].skills.len(), 1);
        // Role tools are authoritative within the registered platform; an
        // unrelated business policy entry must not silently narrow them.
        assert!(effective.roles["compliance"]
            .tools
            .contains(&"af.material_list".to_string()));
        // Explicit deployment-wide disable still applies.
        assert!(!effective.roles["compliance"]
            .tools
            .contains(&"af.web_search".to_string()));
        let template = &effective.delivery;
        assert!(!template.sections.is_empty());

        // Bind a task to the applied revision.
        let task_id = "task_test";
        let execution_id = "exec_test";
        let now = now();
        state.task_fs.prepare_task_dirs(task_id).unwrap();
        let (snapshot_id, snapshot_rel) = state
            .scenarios
            .materialize_task_snapshot(&effective, &state.task_fs.task_dir(task_id))
            .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO scenario_snapshots (id,scenario_id,version,digest,manifest,root_rel_dir,created_at,schema_version,effective_digest,revision_id)
                     VALUES (?,?,?,?,?,?,?,1,?,?)",
                    params![snapshot_id, effective.scenario_id, "rev-test", effective.digest, serde_json::to_string(&effective.snapshot_manifest()).unwrap(), snapshot_rel, now, effective.digest, effective.revision_id],
                )?;
                tx.tx.execute(
                    "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,kind,scenario_revision_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at)
                     VALUES (?,?,?,?, 'ACTIVE',?,?,'business',?,1,0,0,0,0,'test','{}',?,?)",
                    params![task_id, "投标任务", "根据招标文件生成响应", "test", effective.scenario_id, snapshot_id, effective.revision_id, now, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO agent_sessions (id,task_id,role,pi_session_id,session_rel_dir,execution_id,created_at) VALUES ('sess_test',?,'main',NULL,'sessions/sess_test',?,?)",
                    params![task_id, execution_id, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_test',NULL,'main','ACTIVE','IDLE','PRESENT',1,NULL,NULL,NULL,?,?,?)",
                    params![execution_id, task_id, serde_json::to_string(&effective.roles["main"].tools).unwrap(), now, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
                     VALUES ('exec_compliance',?,'sess_test',NULL,'compliance','ACTIVE','IDLE','PRESENT',1,NULL,NULL,NULL,?,?,?)",
                    params![task_id, serde_json::to_string(&effective.roles["compliance"].tools).unwrap(), now, now],
                )?;
                Ok(())
            })
            .unwrap();

        let prompt = build_system_prompt(&state, task_id, execution_id).unwrap();
        assert!(prompt.contains("需求明确就直接开展"));
        assert!(prompt.contains("正式审批与报告最终复核仍按业务要求执行"));
        assert!(
            prompt.contains("`{{claim:<metric>}}`"),
            "Pi must receive the exact double-brace syntax accepted by report rendering"
        );
        assert!(
            prompt.contains("设备投标响应"),
            "business missing from prompt"
        );
        assert!(prompt.contains("可用专业角色目录"), "role catalog missing");
        assert!(prompt.contains("合规 Agent"), "specialist catalog missing");
        assert!(prompt.contains("技术响应"), "delivery template missing");
        assert!(prompt.contains("根据招标文件生成响应"), "task goal missing");
        let compliance_prompt = build_system_prompt(&state, task_id, "exec_compliance").unwrap();
        assert!(
            compliance_prompt.contains("条款逐条核对"),
            "skill body missing"
        );
        assert!(
            compliance_prompt.contains("合规 Agent"),
            "role prompt missing"
        );
        assert!(
            !compliance_prompt.contains("可用专业角色目录"),
            "catalog should be main-only"
        );

        let identity = ExecIdentity {
            task_id: task_id.to_string(),
            execution_id: execution_id.to_string(),
            role: "main".to_string(),
            generation: 1,
        };
        let result = tool_plugin_call(
            &state,
            &identity,
            &json!({
                "pluginId": "finance-query",
                "operationId": "read_cashflow",
                "connectionId": connection_id,
                "args": {"companyId": "A1"}
            }),
        )
        .unwrap();
        assert_eq!(result["result"]["cashflow"], 123);
        assert_eq!(result["effect"], "read");
        assert!(result["citation"]
            .as_str()
            .unwrap()
            .starts_with("plugin:finance-query"));

        let invalid = tool_plugin_call(
            &state,
            &identity,
            &json!({
                "pluginId": "finance-query",
                "operationId": "read_cashflow",
                "connectionId": connection_id,
                "args": {"companyId": "A1", "unexpected": true}
            }),
        );
        assert!(invalid.is_err(), "unknown args must be rejected");

        state
            .scenarios
            .revoke_connection(&connection_id, "test")
            .unwrap();
        let revoked = tool_plugin_call(
            &state,
            &identity,
            &json!({
                "pluginId": "finance-query",
                "operationId": "read_cashflow",
                "connectionId": connection_id,
                "args": {"companyId": "A1"}
            }),
        );
        assert!(
            revoked
                .unwrap_err()
                .to_string()
                .contains("CONNECTION_REVOKED"),
            "revocation must block an old task"
        );
        // Regression: the internal builder must keep its own write tools and
        // never be narrowed by the business main role's policy intersection.
        let builder_id = state
            .scenarios
            .workspace()
            .unwrap()
            .unwrap()
            .builder_task_id
            .unwrap();
        let builder_tools = |state: &AppState, task_id: &str| -> Vec<String> {
            state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT allowed_tools FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1",
                        params![task_id],
                    )
                })
                .unwrap()
                .and_then(|row| {
                    row["allowed_tools"]
                        .as_str()
                        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                })
                .unwrap_or_default()
        };
        let tools = builder_tools(&state, &builder_id);
        assert!(tools.contains(&"af.scenario_propose".to_string()));
        assert!(tools.contains(&"af.scenario_apply".to_string()));
        state
            .scenarios
            .ensure_builder_task(&effective.scenario_id)
            .unwrap();
        let tools_after = builder_tools(&state, &builder_id);
        assert!(tools_after.contains(&"af.scenario_propose".to_string()));
        assert!(tools_after.contains(&"af.scenario_apply".to_string()));

        let _ = server.join();
    }
}

/// End-to-end gate tests: every finding write path must go through the server
/// gate, and the report contract must be enforced by the server.
#[cfg(test)]
/// A throwaway copy of the credit scenario without the W3 build contract, used by
/// tests that pin the legacy report path. Created once per test process.
fn legacy_credit_scenario_dir() -> std::path::PathBuf {
    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let path = entry.path();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&path, &target);
            } else {
                std::fs::copy(&path, &target).unwrap();
            }
        }
    }
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("scenarios/bank-credit-research");
        // Must sit exactly two levels below the repo root: package resolution
        // walks scenario_root.parent().parent() to find repositories/packages.
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let dst = repo_root.join(".test-scenarios/legacy-credit");
        let _ = std::fs::remove_dir_all(&dst);
        copy_dir(&src, &dst);
        let yaml = std::fs::read_to_string(dst.join("scenario.yaml")).unwrap();
        let yaml = yaml.replace("  - credit-report\n", "");
        std::fs::write(dst.join("scenario.yaml"), yaml).unwrap();
        dst
    })
    .clone()
}

#[cfg(test)]
mod finding_gate_tests {
    use super::*;
    use crate::scenario::schema::EffectiveScenario;
    use rusqlite::OptionalExtension;
    use std::path::Path;

    fn repo_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .to_path_buf()
    }

    /// The web tools must bill the same DeepSeek account the agents already use:
    /// no second key in config, no env var, just the registered provider.
    #[test]
    fn web_tools_inherit_the_registered_deepseek_provider() {
        let (state, identity) = setup();
        state
            .settings
            .add_provider(
                "deepseek".into(),
                "deepseek".into(),
                Some("https://api.deepseek.com/v1".into()),
                Some("sk-provider".into()),
                None,
                vec![],
            )
            .unwrap();
        state
            .settings
            .add_profile(
                "ds-profile".into(),
                "deepseek".into(),
                "deepseek-flash".into(),
                None,
                None,
            )
            .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET model_profile='ds-profile' WHERE id=?",
                    params![identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();

        let opts = web_options(&state, &identity);
        assert_eq!(opts.deepseek_api_key, "sk-provider");
        // `https://api.deepseek.com/v1` must not become `/v1/v1/tools/search`.
        assert_eq!(opts.deepseek_base_url, "https://api.deepseek.com");
        assert!(opts.api_base().ends_with("api.deepseek.com"));
    }

    #[test]
    fn zero_search_budget_returns_configuration_error_instead_of_panicking() {
        let (mut state, identity) = setup();
        Arc::make_mut(&mut state.config).web.max_results = 0;
        let error = tool_web_search(&state, &identity, &json!({"query":"隆基绿能"})).unwrap_err();
        assert!(error.to_string().contains("web.maxResults"), "{error}");
    }

    #[test]
    fn evidence_offsets_roundtrip_material_reads_and_upgrade_legacy_locators() {
        let (state, identity) = setup();
        let text = "中文标题\r\n单位：元\r\n营业收入 123,456\r\n全国光伏发电利用率95%";
        let eid = add_web_evidence(
            &state,
            &identity.task_id,
            "https://example.com/report",
            text,
        );
        let version: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT material_version_id FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        // Exercise reuse of an evidence row saved by the previous byte-offset API.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE evidence SET locator=? WHERE id=?",
                    params![
                        json!({"type":"text","line":4,"start":text.find("全国").unwrap()})
                            .to_string(),
                        eid
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        let result = tool_material_read(
            &state,
            &identity,
            &json!({"materialVersionId":version,"focus":["全国光伏发电利用率95%"]}),
        )
        .unwrap();
        let evidence = result["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["evidenceId"] == eid)
            .unwrap();
        assert_eq!(evidence["locator"]["offsetUnit"], "unicode_scalar");
        let offset = evidence["locator"]["start"].as_u64().unwrap();
        let length = evidence["locator"]["end"].as_u64().unwrap() - offset;
        let page = tool_material_read(
            &state,
            &identity,
            &json!({"materialVersionId":version,"offset":offset,"maxChars":length}),
        )
        .unwrap();
        assert_eq!(page["text"], evidence["quote"]);
        assert_eq!(page["offsetUnit"], "unicode_scalar");
        assert_eq!(page["nextOffset"], Value::Null);
        assert_eq!(evidence["locator"]["byteStart"], text.find("全国").unwrap());
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT locator FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap(),
            evidence["locator"]
        );
    }

    #[test]
    fn material_focus_pagination_keeps_evidence_on_the_returned_page() {
        let (state, identity) = setup();
        let text = "标题🙂\r\n单位：万元\r\n营业收入 100\r\n其他章节\r\n单位：元\r\n营业收入 200\r\n全国 光伏 发电利用率 95%\r\n单位：元\r\n末页";
        let eid = add_web_evidence(&state, &identity.task_id, "https://example.com/paged", text);
        let version: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT material_version_id FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let read = |args: Value| tool_material_read(&state, &identity, &args).unwrap();
        let seek =
            read(json!({"materialVersionId":version,"focus":["全国光伏发电利用率"],"maxChars":20}));
        assert!(seek["offset"].as_u64().unwrap() > 0);
        assert!(seek["text"].as_str().unwrap().starts_with("全国"));
        assert_eq!(seek["evidence"].as_array().unwrap().len(), 1);
        let second = text[..text.find("单位：元").unwrap()].chars().count();
        let page = read(
            json!({"materialVersionId":version,"offset":second,"maxChars":16,"focus":["单位","营业收入"]}),
        );
        let entries = page["evidence"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        for ev in entries {
            let start = ev["locator"]["start"].as_u64().unwrap() as usize;
            let end = ev["locator"]["end"].as_u64().unwrap() as usize;
            assert!(start >= second && end <= second + 16);
            assert_eq!(
                text.chars()
                    .skip(start)
                    .take(end - start)
                    .collect::<String>(),
                ev["quote"].as_str().unwrap()
            );
            assert!(!ev["quote"].as_str().unwrap().contains("万元"));
        }
        let missing = read(
            json!({"materialVersionId":version,"offset":second,"maxChars":16,"focus":["全国"]}),
        );
        assert!(missing["evidence"].as_array().unwrap().is_empty());
        let repeated = text[..text.rfind("单位：元").unwrap()].chars().count();
        let last = read(
            json!({"materialVersionId":version,"offset":repeated,"maxChars":4,"focus":["单位"]}),
        );
        assert_eq!(last["evidence"][0]["locator"]["start"], repeated);
        assert_ne!(
            last["evidence"][0]["evidenceId"],
            page["evidence"][0]["evidenceId"]
        );
        let again = read(
            json!({"materialVersionId":version,"offset":repeated,"maxChars":4,"focus":["单位", "单 位"]}),
        );
        assert_eq!(last["evidence"], again["evidence"]);
        let beyond = read(json!({"materialVersionId":version,"offset":u64::MAX,"maxChars":120000}));
        assert_eq!(beyond["offset"], text.chars().count());
        assert_eq!(beyond["text"], "");
        assert_eq!(beyond["nextOffset"], Value::Null);
    }

    #[test]
    fn long_line_focus_returns_the_actual_match_with_exact_unicode_location() {
        let (state, identity) = setup();
        let text = format!(
            "{} 营业 收入 100 元 {}",
            "前🙂".repeat(800),
            "尾".repeat(700)
        );
        let eid = add_web_evidence(
            &state,
            &identity.task_id,
            "https://example.com/long-line",
            &text,
        );
        let version: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT material_version_id FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        for args in [
            json!({"materialVersionId":version,"offset":0,"maxChars":120000,"focus":["营业收入"]}),
            json!({"materialVersionId":version,"maxChars":80,"focus":["营业收入"]}),
        ] {
            let read = tool_material_read(&state, &identity, &args).unwrap();
            let ev = &read["evidence"][0];
            let quote = ev["quote"].as_str().unwrap();
            assert!(quote.contains("营业 收入 100 元"));
            assert!(quote.chars().count() <= 500);
            let start = ev["locator"]["start"].as_u64().unwrap() as usize;
            let end = ev["locator"]["end"].as_u64().unwrap() as usize;
            assert!(start >= read["offset"].as_u64().unwrap() as usize);
            assert!(
                end <= read["offset"].as_u64().unwrap() as usize
                    + read["text"].as_str().unwrap().chars().count()
            );
            assert_eq!(
                text.chars()
                    .skip(start)
                    .take(end - start)
                    .collect::<String>(),
                quote
            );
            crate::calculation::verify_raw_input(
                &json!({"value":100,"unit":"cny","quote":quote}),
                &text,
            )
            .unwrap();
        }
        let count = || {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT count(*) FROM evidence WHERE task_id=?",
                        params![identity.task_id],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap()
        };
        let before = count();
        assert!(materials::ensure_evidence_ranges(
            &state.db,
            &state.blobs,
            &identity.task_id,
            &version,
            &[(0, 10), (text.chars().count(), 1)]
        )
        .is_err());
        assert_eq!(
            count(),
            before,
            "invalid batch must not partially register evidence"
        );
    }

    #[test]
    fn report_tool_instructions_preserve_full_report_obligations() {
        let escaped = |phrase: &str| {
            phrase
                .chars()
                .map(|c| {
                    if c.is_ascii() {
                        c.to_string()
                    } else {
                        format!("\\u{:04X}", c as u32)
                    }
                })
                .collect::<String>()
        };
        for instructions in [
            include_str!("../pi-extension/af-extension.ts"),
            include_str!("../pi-extension/af-extension.cjs"),
        ] {
            for stale in ["无须手写95项assessments", "无需手写95项assessments"] {
                assert!(!instructions.contains(stale) && !instructions.contains(&escaped(stale)));
            }
            let generic = "不在工具描述里写死行业或信贷要求";
            assert!(
                instructions.contains(generic) || instructions.contains(&escaped(generic)),
                "report tool description must stay domain-neutral"
            );
        }
    }

    mod remediation_tests {
        use super::*;
        include!("real/report_validation_tests.rs");
    }

    fn setup() -> (AppState, ExecIdentity) {
        let data_dir =
            std::env::temp_dir().join(format!("af-gate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&data_dir).unwrap();
        let scenario_dir = legacy_credit_scenario_dir();
        let config_path = data_dir.join("af.yaml");
        std::fs::write(
            &config_path,
            format!(
                "projectId: af-gate\ndataDir: {data}\nscenario:\n  dir: {scenario}\npolicies:\n  roleTools:\n    main: [af.plan, af.delegate, af.review_result, af.report_render, af.finding_commit, af.knowledge_read]\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\npi:\n  mode: real\n  command: /bin/true\n  extensionPath: rust/pi-extension/af-extension.cjs\n",
                data = data_dir.display(),
                scenario = scenario_dir.display()
            ),
        )
        .unwrap();
        let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
        let state = AppState::new(config).unwrap();

        let revision: Option<String> = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT active_revision_id FROM scenario_workspace",
                    [],
                    |row| row.get(0),
                )
                .optional()
            })
            .unwrap()
            .flatten();
        let revision = revision.expect("active revision");
        let mut effective: EffectiveScenario = {
            let raw: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT effective FROM scenario_revisions WHERE id=?",
                        params![revision],
                        |row| row.get(0),
                    )
                })
                .unwrap();
            serde_json::from_str(&raw).unwrap()
        };
        assert!(
            effective.rules.iter().any(|r| r.id == "K-RULE-MET-DEBT"),
            "photovoltaic package rules must be frozen into the revision"
        );
        assert!(
            effective.delivery.sections.iter().any(|s| s.required),
            "the delivery contract must keep required sections"
        );
        assert!(
            effective
                .authority
                .primary_hosts
                .iter()
                .any(|h| h == "sse.com.cn"),
            "the A/B/C policy must be frozen with the task"
        );

        // These existing tests describe the previously frozen research contract.
        // The decision-policy tests install and verify the new contract explicitly.
        effective.delivery.decision_policy = None;
        effective.delivery.completion_target = "research".into();
        // These tests pin the legacy report path; the credit report build
        // contract is exercised by the W3 build tests instead.
        effective.build_report = None;
        let common =
            crate::domain::manifest::load_package(&repo_root().join("packages/common-credit"))
                .unwrap();
        let old = common.delivery.unwrap();
        for section in &mut effective.delivery.sections {
            if let Some(spec) = old.sections.iter().find(|x| x.key == section.key) {
                section.title = spec.title.clone();
                section.required_headings = spec.required_headings.clone();
                section.gap_section = spec.gap_section;
            }
        }
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE scenario_revisions SET effective=? WHERE id=?",
                    params![serde_json::to_string(&effective)?, revision],
                )?;
                Ok(())
            })
            .unwrap();

        let task_id = "task_gate_test".to_string();
        let now = now();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at,kind,scenario_revision_id,contract_flow)
                     VALUES (?,?,?,?, 'ACTIVE', ?,?, 1,0,0,0,0,NULL,'{}',?,?, 'business', ?, 'legacy')",
                    params![
                        task_id,
                        "gate test",
                        "gate test",
                        "user_test",
                        effective.scenario_id,
                        "scn_test",
                        now,
                        now,
                        revision
                    ],
                )?;
                tx.tx.execute(
                    "INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES (?,?,?,?,?,?,?)",
                    params![
                        "ev_gate",
                        task_id,
                        "artv_gate",
                        "{\"line\":12}",
                        "资产总计 1000，负债合计 100，资产负债率10%",
                        "digest",
                        now
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        let identity = ExecIdentity {
            task_id,
            execution_id: "exec_gate".into(),
            role: "main".into(),
            generation: 1,
        };
        (state, identity)
    }

    #[test]
    fn durable_stream_replays_all_blocks_and_history_without_truncation() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE tasks SET effective_config=(SELECT effective FROM scenario_revisions WHERE id=tasks.scenario_revision_id) WHERE id=?", params![identity.task_id])?;
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_trace','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let mut live = LiveMessage::new();
        live.update(0, "thinking", "第一段思考", false);
        live.update(1, "text", "第一段正文", false);
        live.update(2, "thinking", "第二段", false);
        live.update(2, "thinking", "第二段思考", true);
        live.update(3, "text", "第二段正文", false);
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            &live.text("thinking"),
            false,
        )
        .unwrap();
        let snapshot = || {
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap()
        };
        let during = snapshot();
        assert_eq!(during["messages"][0]["content"], "第一段正文第二段正文");
        assert_eq!(during["messages"][0]["thinking"], "第一段思考第二段思考");
        assert_eq!(during["messages"][0]["streamState"], "streaming");
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            &live.text("thinking"),
            true,
        )
        .unwrap();
        // Late frames cannot overwrite completed history.
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            "late",
            "late",
            false,
        )
        .unwrap();
        for i in 0..310 {
            insert_message_with_thinking(
                &state.db,
                &identity.task_id,
                &identity.execution_id,
                "assistant",
                if i % 2 == 0 { "main" } else { "risk-analyst" },
                &format!("record {i}"),
                Some("独立思考"),
            )
            .unwrap();
        }
        let after = snapshot();
        assert_eq!(after["messages"].as_array().unwrap().len(), 311);
        let final_message = after["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == live.id)
            .unwrap();
        for key in [
            "id",
            "content",
            "thinking",
            "createdAt",
            "ordinal",
            "executionId",
        ] {
            assert_eq!(final_message[key], during["messages"][0][key], "{key}");
        }
        assert_eq!(final_message["streamState"], "complete");
        assert!(
            final_message["revision"].as_u64().unwrap()
                > during["messages"][0]["revision"].as_u64().unwrap()
        );
        assert_eq!(after["messages"], snapshot()["messages"]);
        assert!(after["domain"]["knowledge"].as_array().unwrap().len() > 0);
        assert!(
            after["domain"]["roleBindings"]["main"]["knowledge"]
                .as_array()
                .unwrap()
                .len()
                > 0
        );
        assert!(after["audit"].as_array().unwrap().len() > 300);
    }

    fn finding_args(claim_value: f64, metric: &str) -> Value {
        json!({
            "key": "fin-debt",
            "title": "资产负债率",
            "statement": "资产负债率由负债合计与资产总计复算",
            "evidenceRefs": ["ev_gate"],
            "citations": ["K-RULE-MET-DEBT"],
            "claims": [{
                "metric": "financials.balance.total_liabilities",
                "value": 100.0,
                "unit": "cny",
                "entity": "测试主体",
                "period": "2024",
                "scope": "合并",
                "evidenceId": "ev_gate"
            }, {
                "metric": "financials.balance.total_assets",
                "value": 1000.0,
                "unit": "cny",
                "evidenceId": "ev_gate"
            }, {
                "metric": metric,
                "value": claim_value,
                "unit": "ratio",
                "evidenceId": "ev_gate"
            }]
        })
    }

    #[test]
    fn report_named_literals_do_not_whitelist_unrelated_facts() {
        let allowed = json!(["2026-04-29", "隆22转债", "K-MET-FIN-01"]);
        let text = "披露日期 2026-04-29，债券隆22转债，规范 K-MET-FIN-01。";
        assert_eq!(
            render_claim_placeholders(text, &[], &allowed).unwrap(),
            text
        );
        for invalid in [
            "隆22转债余额22亿元",
            "日期2026-04-290",
            "规范K-MET-FIN-010",
            "毛利率29%",
        ] {
            assert!(
                render_claim_placeholders(invalid, &[], &allowed).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn continuation_prompt_is_busy_until_runtime_settles() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_prompt','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let process = Arc::new(PiProcess {
            stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
            child: Arc::new(Mutex::new(child)),
            run_state: Arc::new(Mutex::new("IDLE".into())),
            current_message: Arc::new(Mutex::new(None)),
        });
        state.real.put(&identity.execution_id, process.clone());
        send_prompt(&state, &identity.execution_id, "继续").unwrap();
        assert_eq!(
            execution_row(&state.db, &identity.execution_id).unwrap()["run_state"],
            "RUNNING"
        );
        send_prompt(&state, &identity.execution_id, "补充约束").unwrap();
        let dispatched: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='execution.running'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            dispatched, 1,
            "a steering message must not start a second turn"
        );
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            json!({"type":"agent_settled"}),
        );
        assert_eq!(
            execution_row(&state.db, &identity.execution_id).unwrap()["run_state"],
            "IDLE"
        );
        let mut child = process.child.lock().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn supervisor_resumes_pending_review_without_accepting_and_respects_human_wait() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_review','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",params![identity.execution_id,identity.task_id,now(),now()])?;
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_review_child',?,'sess_child','financial-analyst','SUBMITTED','IDLE','PRESENT',1,'[]',?,?)",params![identity.task_id,now(),now()])?;
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('result_review_child',?,'exec_review_child',1,1,'需要实质验收','[]','[]','[]','[]','PENDING',?)",params![identity.task_id,now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state,&identity,&json!({"nodes":[{"nodeId":"child","title":"专业分析","assignee":"financial-analyst","deps":[],"standards":[{"id":"STD-CHILD","requirement":"按任务范围交付完整结论、依据与未解决事项"}]}]})).unwrap();
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let process = Arc::new(PiProcess {
            stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
            child: Arc::new(Mutex::new(child)),
            run_state: Arc::new(Mutex::new("IDLE".into())),
            current_message: Arc::new(Mutex::new(None)),
        });
        state.real.put(&identity.execution_id, process.clone());
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let event=state.db.read(|c|get_json(c,"SELECT payload FROM audit_events WHERE task_id=? AND type='main.nudged' ORDER BY seq DESC LIMIT 1",params![identity.task_id])).unwrap();
        let run_state =
            execution_row(&state.db, &identity.execution_id).unwrap()["run_state"].clone();
        *process.run_state.lock().unwrap() = "IDLE".into();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let count = || {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                        params![identity.task_id],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap()
        };
        let after_cooldown = count();
        state.db.write(|tx|{
            tx.audit(&identity.task_id,Some(&identity.execution_id),Actor::af(),"message.user",json!({}))?;
            tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,expires_at,created_at) VALUES ('req_review',?,?,'question','PENDING','确认政策','{}',?,?)",params![identity.task_id,identity.execution_id,now(),now()])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let after_human = count();
        let review: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT review_state FROM execution_results WHERE id='result_review_child'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let mut child = process.child.lock().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(run_state, "RUNNING");
        assert!(event.unwrap()["payload"]
            .as_str()
            .unwrap()
            .contains("result_review_child"));
        assert_eq!(
            after_cooldown, 1,
            "review reminders must remain rate limited"
        );
        assert_eq!(
            after_human, 1,
            "pending human decisions block automatic continuation"
        );
        assert_eq!(
            review, "PENDING",
            "supervision never substitutes for substantive review"
        );
    }

    fn live_process(state: &AppState, execution_id: &str) -> Arc<PiProcess> {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let process = Arc::new(PiProcess {
            stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
            child: Arc::new(Mutex::new(child)),
            run_state: Arc::new(Mutex::new("IDLE".into())),
            current_message: Arc::new(Mutex::new(None)),
        });
        state.real.put(execution_id, process.clone());
        process
    }

    fn kill_process(process: Arc<PiProcess>) {
        let mut child = process.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn first_and_followup_messages_run_without_scope_confirmation() {
        let (state, id) = setup();
        assert!(!state.scenario.checkpoints.is_empty(), "exercise the legacy scope declaration");
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,created_at,updated_at) VALUES (?,?,'sess_start','main','ACTIVE','IDLE','PRESENT',?,?)", params![id.execution_id, id.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &id.execution_id);
        for content in ["固德威的主营业务是什么？", "再说明一下其产品。"] {
            let result = crate::runtime::handle_user_message_with_target(&state, &id.task_id, content, None);
            if result.is_err() { kill_process(process.clone()); }
            result.unwrap();
            assert_eq!(execution_row(&state.db, &id.execution_id).unwrap()["run_state"], "RUNNING");
            assert_eq!(state.db.read(|c| Ok(c.query_row("SELECT COUNT(*) FROM human_requests WHERE task_id=?", params![id.task_id], |r| r.get::<_,i64>(0))?)).unwrap(), 0);
        }
        // An existing final-review gate remains blocking; removing the automatic
        // startup gate must not implicitly answer or bypass it.
        *process.run_state.lock().unwrap() = "IDLE".into();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE executions SET run_state='WAITING_USER' WHERE id=?", params![id.execution_id])?;
            tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,options,expires_at,meta,created_at) VALUES ('req_final',?,?,'question','PENDING','交付复核','确认交付内容','[]','9999-12-31','{\"checkpointId\":\"final_review\"}',?)", params![id.task_id,id.execution_id,now()])?;
            Ok(())
        }).unwrap();
        let result = crate::runtime::handle_user_message_with_target(&state, &id.task_id, "补充一句话", None);
        kill_process(process);
        result.unwrap();
        assert_eq!(execution_row(&state.db, &id.execution_id).unwrap()["run_state"], "WAITING_USER");
    }

    fn audit_event(state: &AppState, identity: &ExecIdentity, kind: &str, payload: Value) {
        state
            .db
            .write(|tx| {
                tx.audit(
                    &identity.task_id,
                    Some(&identity.execution_id),
                    Actor::af(),
                    kind,
                    payload,
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn truncation_stage_explains_real_request_budget_and_counts_do_not_pause() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_supervision','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(
            &state,
            &identity,
            &json!({"nodes":[{"nodeId":"report","title":"报告渲染","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：报告渲染步骤不属专业分析"}]}),
        )
        .unwrap();
        let snap = || {
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap()
        };
        for output in [69, 16] {
            audit_event(&state, &identity, "message.assistant", json!({}));
            audit_event(
                &state,
                &identity,
                "execution.truncated",
                json!({
                    "outputTokens": output,
                    "configuredMaxTokens": 8192,
                    "sentMaxTokens": output,
                    "inputEstimate": 123835,
                    "contextWindow": 128000,
                    "classification": "request_budget_squeezed",
                    "reason": "请求前输出预算被压缩",
                }),
            );
            let current = snap();
            assert_eq!(current["executions"][0]["stage"], "MAIN_INTERRUPTED");
            let error = current["executions"][0]["error"].as_str().unwrap();
            assert!(error.contains(&format!("{output} token")), "{error}");
            assert!(
                error.contains("压缩上下文"),
                "squeezed requests must name the budget fix: {error}"
            );
        }
        // Two truncations in one request window no longer pause the task.
        let paused: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.supervision_paused'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            paused, 0,
            "cumulative truncation count must not stop the task"
        );
    }

    #[test]
    fn recovery_does_not_revive_a_superseded_specialist() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            for (id, predecessor) in [("old_child", None), ("new_child", Some("old_child"))] {
                tx.tx.execute("INSERT INTO executions
                    (id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,
                     allowed_tools,predecessor_execution_id,created_at,updated_at)
                    VALUES (?,?,'sess_child','industry-analyst','industry','UNKNOWN','IDLE','RELEASED',1,'[]',?,?,?)",
                    params![id, identity.task_id, predecessor, now(), now()])?;
            }
            Ok(())
        }).unwrap();
        let old = execution_row(&state.db, "old_child").unwrap();
        let current = execution_row(&state.db, "new_child").unwrap();
        assert!(!recovery_execution_is_current(&state, &identity.task_id, &old).unwrap());
        assert!(recovery_execution_is_current(&state, &identity.task_id, &current).unwrap());
        nudge_main_if_stuck(&state, &identity.task_id, "old_child");
        let count: i64 = state.db.read(|c| c.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=?", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(count, 0, "historical executions must not ask the user for recovery");
    }

    #[test]
    fn invalid_frozen_configuration_cannot_fall_back_or_create_a_respawn() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?",
                params![r#"{"buildReport":true}"#, identity.task_id])?;
            Ok(())
        }).unwrap();
        let error = state.scenarios.for_task(&identity.task_id).err().unwrap();
        assert_eq!(error.code, "FROZEN_CONFIG_INCOMPATIBLE");
        assert!(respawn_child(&state, &identity.task_id, "missing_child", "resume", "test").is_err());
        let count: i64 = state.db.read(|c| c.query_row(
            "SELECT COUNT(*) FROM executions WHERE task_id=?", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(count, 0, "configuration preflight must precede execution creation");
    }

    #[test]
    fn recovery_configuration_fault_is_one_task_handoff() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?",
                params![r#"{"buildReport":true}"#, identity.task_id])?;
            for (id, role) in [(identity.execution_id.as_str(), "main"), ("child_fault", "industry-analyst")] {
                tx.tx.execute("INSERT INTO executions
                    (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                    VALUES (?,?,'sess_fault',?,'ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id, identity.task_id, role, now(), now()])?;
            }
            Ok(())
        }).unwrap();
        supervise_idle_mains(&state);
        supervise_idle_mains(&state);
        let requests=state.db.read(|c| get_all_json(c,
            "SELECT execution_id FROM human_requests WHERE task_id=?", params![identity.task_id])).unwrap();
        assert_eq!(requests.len(),1);
        assert_eq!(requests[0]["execution_id"],identity.execution_id);
    }

    #[test]
    fn no_progress_recovery_creates_one_answerable_handoff() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_block','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(
            &state,
            &identity,
            &json!({"nodes":[{"nodeId":"report","title":"报告渲染","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：报告渲染步骤不属专业分析"}]}),
        )
        .unwrap();
        let process = live_process(&state, &identity.execution_id);
        let snap = || {
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap()
        };
        // Consecutive attempts without a new finding/result/draft.
        for _ in 0..state.config.recovery.max_stalled_attempts {
            audit_event(&state, &identity, "main.nudged", json!({}));
        }
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let current = snap();
        assert_eq!(current["executions"][0]["stage"], "WAITING_USER");
        let request = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM human_requests WHERE task_id=? AND status='PENDING'",
                    params![identity.task_id],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(request["title"], "任务恢复需要处理");
        assert!(request["body"].as_str().unwrap().contains("已保留"));
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT count(*) FROM human_requests WHERE task_id=?",
                    params![identity.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            count, 1,
            "supervisor must not duplicate an unanswered handoff"
        );
        let blocked = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE task_id=? AND type='recovery.blocked' ORDER BY seq DESC LIMIT 1", params![identity.task_id])).unwrap().unwrap();
        let payload: Value = serde_json::from_str(blocked["payload"].as_str().unwrap()).unwrap();
        assert_eq!(payload["strategies"].as_array().map(Vec::len), Some(3));
        assert_eq!(payload["preserved"]["acceptedResults"], 0);
        // The bounded-attempt history remains intact after handoff.
        assert_eq!(
            state
                .db
                .read(|c| c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                    params![identity.task_id],
                    |r| r.get::<_, i64>(0)
                ))
                .unwrap(),
            i64::from(state.config.recovery.max_stalled_attempts)
        );
        kill_process(process);
    }

    #[test]
    fn idle_main_is_woken_to_dispatch_ready_specialists_only() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_dispatch','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state, &identity, &json!({"nodes":[{"nodeId":"industry","title":"行业分析","assignee":"industry-analyst","deps":[],"standards":[{"id":"STD-INDUSTRY","requirement":"交付行业指标、判断依据与来源"}]}]})).unwrap();
        let process = live_process(&state, &identity.execution_id);
        // An unmet dependency must not wake main to do specialist work itself.
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET deps='[\"upstream\"]' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let count = || state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'", params![identity.task_id], |r| r.get::<_, i64>(0))).unwrap();
        assert_eq!(count(), 0);
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET deps='[]' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(count(), 1, "ready specialist work needs dispatch by main");
        let payload: String = state.db.read(|c| c.query_row("SELECT payload FROM audit_events WHERE task_id=? AND type='main.nudged'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert!(payload.contains("industry"));
        kill_process(process);
    }

    #[test]
    fn accepted_intermediate_results_do_not_wake_main_waiting_for_specialists() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_wait','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('result_intermediate',?,?,1,1,'已通过的独立模块','[]','[]','[]','[]','ACCEPTED',?)", params![identity.task_id, identity.execution_id, now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state, &identity, &json!({"nodes":[{"nodeId":"financial","title":"财务分析","assignee":"financial-analyst","deps":[],"standards":[{"id":"STD-FIN","requirement":"复算财务指标并提交依据"}]}]})).unwrap();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET status='RUNNING', execution_id='exec_fin_wait' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &identity.execution_id);
        let count = || state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type IN ('main.nudged','recovery.compaction_requested')", params![identity.task_id], |r| r.get::<_, i64>(0))).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(count(), 0, "waiting on a specialist must not consume recovery attempts");
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET status='DONE' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(count(), 1, "completed specialist work must wake main to aggregate");
        kill_process(process);
    }

    #[test]
    fn stalled_child_recovers_while_main_waits_on_it() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state, &identity, &json!({"nodes":[{"nodeId":"industry","title":"行业分析","assignee":"industry-analyst","deps":[],"standards":[{"id":"STD-INDUSTRY","requirement":"交付行业指标、判断依据与来源"}]}]})).unwrap();
        let (contract, digest): (String, String) = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id, standard_digest FROM task_specs WHERE task_id=? AND node_id='industry' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![identity.task_id, identity.task_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .unwrap();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,task_spec_digest,delivery_mode,created_at,updated_at) VALUES ('exec_child_stalled',?,'sess_child','industry','industry-analyst','ACTIVE','IDLE','PRESENT',1,'[]',?,?, 'DELEGATED',?,?)", params![identity.task_id, contract, digest, now(), now()])?;
            tx.tx.execute("UPDATE plan_nodes SET execution_id='exec_child_stalled', status='RUNNING' WHERE task_id=? AND node_id='industry'", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        let child = live_process(&state, "exec_child_stalled");
        // The old supervision returned early whenever a child was open, which is
        // exactly the waiting loop this test pins down.
        supervise_idle_mains(&state);
        let child_events: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND execution_id='exec_child_stalled' AND type='recovery.continued'", params![identity.task_id], |r| r.get(0))).unwrap();
        let main_events: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND execution_id=? AND type='main.nudged'", params![identity.task_id, identity.execution_id], |r| r.get(0))).unwrap();
        let payload: String = state.db.read(|c| c.query_row("SELECT payload FROM audit_events WHERE task_id=? AND type='recovery.continued'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            child_events, 1,
            "the stalled child must be recovered on its own"
        );
        assert_eq!(
            main_events, 0,
            "main has no ready work while the child runs"
        );
        assert!(
            payload.contains("industry"),
            "checkpoint must carry the node: {payload}"
        );
        assert_eq!(
            execution_row(&state.db, "exec_child_stalled").unwrap()["run_state"],
            "RUNNING"
        );
        kill_process(child);
    }

    #[test]
    fn squeezed_budget_requests_compaction_instead_of_a_tiny_request() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_budget','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(
            &state,
            &identity,
            &json!({"nodes":[{"nodeId":"report","title":"报告渲染","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：报告渲染步骤不属专业分析"}]}),
        )
        .unwrap();
        let process = live_process(&state, &identity.execution_id);
        record_request_observation(
            &state,
            &identity,
            &json!({
                "requestSeq": 7,
                "contextWindow": 128000,
                "configuredMaxTokens": 8192,
                "targetOutputTokens": 8192,
                "sentMaxTokens": 69,
                "inputEstimate": 123835,
                "safetyMargin": 4096,
                "clamped": true,
                "reason": "输出预算被压缩到 69 token",
            }),
        )
        .unwrap();
        audit_event(&state, &identity, "message.assistant", json!({}));
        audit_event(
            &state,
            &identity,
            "execution.truncated",
            json!({
                "outputTokens": 69,
                "sentMaxTokens": 69,
                "configuredMaxTokens": 8192,
                "classification": "request_budget_squeezed",
            }),
        );
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let requested: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='recovery.compaction_requested'", params![identity.task_id], |r| r.get(0))).unwrap();
        let nudged: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                    params![identity.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            requested, 1,
            "AF must free context before sending another prompt"
        );
        assert_eq!(
            nudged, 0,
            "a squeezed budget must never be followed by another prompt"
        );
        let request: Value = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM request_observations WHERE execution_id=?",
                    params![identity.execution_id],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(request["sent_max_tokens"], 69);
        assert_eq!(request["clamped"], 1);
        kill_process(process);
    }

    #[test]
    fn failed_compaction_keeps_last_valid_checkpoint_and_records_reason() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_ckpt','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let checkpoint = compaction_summary(
            &state,
            &identity,
            &json!({"reason": "threshold", "tokensBefore": 123835}),
        )
        .unwrap();
        assert!(checkpoint["summary"]
            .as_str()
            .unwrap()
            .contains("任务检查点"));
        assert!(checkpoint["summary"]
            .as_str()
            .unwrap()
            .contains("af_context_read"));
        let versions: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM execution_checkpoints WHERE execution_id=?",
                    params![identity.execution_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        record_compaction_event(
            &state,
            &identity,
            "failed",
            &json!({"reason": "overflow", "willRetry": false, "errorMessage": "Summarization hit output token limit", "aborted": false}),
        )
        .unwrap();
        let after: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM execution_checkpoints WHERE execution_id=?",
                    params![identity.execution_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let failed = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE task_id=? AND type='compaction.failed' ORDER BY seq DESC LIMIT 1", params![identity.task_id])).unwrap().unwrap();
        let payload: Value = serde_json::from_str(failed["payload"].as_str().unwrap()).unwrap();
        assert_eq!(
            after, versions,
            "a failed summary must not replace the valid checkpoint"
        );
        assert_eq!(
            payload["errorMessage"],
            "Summarization hit output token limit"
        );
        assert_eq!(payload["reason"], "overflow");
    }

    #[test]
    fn truncation_event_keeps_original_and_effective_request_budget() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_obs','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &identity.execution_id);
        record_request_observation(
            &state,
            &identity,
            &json!({
                "requestSeq": 1,
                "contextWindow": 128000,
                "configuredMaxTokens": 8192,
                "targetOutputTokens": 8192,
                "sentMaxTokens": 69,
                "inputEstimate": 123835,
                "safetyMargin": 4096,
                "clamped": true,
            }),
        )
        .unwrap();
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "thinking", "thinking": "思考已保存"}],
                    "stopReason": "length",
                    "rawStopReason": "incomplete.max_output_tokens",
                    "usage": {"input": 2781, "output": 69, "cacheRead": 121472, "totalTokens": 124322},
                    "timestamp": 1,
                }
            }),
        );
        let truncated = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE task_id=? AND type='execution.truncated' ORDER BY seq DESC LIMIT 1", params![identity.task_id])).unwrap().unwrap();
        let payload: Value = serde_json::from_str(truncated["payload"].as_str().unwrap()).unwrap();
        assert_eq!(payload["classification"], "request_budget_squeezed");
        assert_eq!(payload["sentMaxTokens"], 69);
        assert_eq!(payload["configuredMaxTokens"], 8192);
        assert_eq!(payload["inputEstimate"], 123835);
        assert!(payload["reason"].as_str().unwrap().contains("69 token"));
        let checkpoints: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM execution_checkpoints WHERE execution_id=?",
                    params![identity.execution_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(checkpoints, 1, "the truncation boundary must be durable");
        kill_process(process);

        // Without an observation for this exact request (restart race), the
        // classification falls back to the configured profile limit instead of 0.
        let fallback_exec = "exec_obs_fallback";
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_obs2','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![fallback_exec, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process2 = live_process(&state, fallback_exec);
        on_record(
            &state,
            &identity.task_id,
            fallback_exec,
            &process2,
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "thinking", "thinking": "x"}],
                    "stopReason": "length",
                    "usage": {"input": 5000, "output": 8192, "cacheRead": 0},
                    "timestamp": 2,
                }
            }),
        );
        let fallback = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE execution_id=? AND type='execution.truncated' ORDER BY seq DESC LIMIT 1", params![fallback_exec])).unwrap().unwrap();
        let fallback_payload: Value =
            serde_json::from_str(fallback["payload"].as_str().unwrap()).unwrap();
        assert_eq!(fallback_payload["configuredMaxTokens"], 8192);
        assert_eq!(
            fallback_payload["classification"],
            "output_budget_exhausted"
        );
        kill_process(process2);
    }

    #[test]
    fn restart_converges_live_executions_to_idle_and_audits_it() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_restart','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let config = (*state.config).clone();
        let restarted = AppState::new(config).unwrap();
        let row = execution_row(&restarted.db, &identity.execution_id).unwrap();
        assert_eq!(row["run_state"], "IDLE", "no Pi process survives a restart");
        assert_eq!(row["status"], "ACTIVE", "recovery, not silence");
        let event: i64 = restarted
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE type='execution.runtime_lost'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(event, 1);
    }

    #[test]
    fn compaction_runtime_fallback_does_not_duplicate_extension_events() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_dup','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &identity.execution_id);
        let record = json!({
            "type": "compaction_end",
            "reason": "threshold",
            "willRetry": false,
            "result": {"tokensBefore": 105000, "estimatedTokensAfter": 32000},
        });
        // In production the extension terminal event often arrives before the
        // runtime compaction_end record. That ordering must not duplicate it.
        record_compaction_event(&state, &identity, "begin", &json!({"reason": "threshold", "willRetry": false, "tokensBefore": 105000, "fromExtension": true})).unwrap();
        record_compaction_event(&state, &identity, "complete", &json!({"reason": "threshold", "willRetry": false, "tokensBefore": 105000, "estimatedTokensAfter": 32000, "fromExtension": true})).unwrap();
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            record.clone(),
        );
        let completed: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='compaction.completed'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            completed, 1,
            "extension-managed compaction must not be duplicated"
        );
        // A begin without a terminal extension event means the HTTP lifecycle
        // report was lost; runtime end must close it with a fallback event.
        record_compaction_event(&state, &identity, "begin", &json!({"reason": "threshold", "willRetry": false, "tokensBefore": 105000, "fromExtension": true})).unwrap();
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            record,
        );
        let fallback: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='compaction.completed' AND json_extract(payload,'$.source')='runtime_fallback'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(fallback, 1);
        kill_process(process);
    }

    #[test]
    fn compaction_preserves_agent_run_state_and_idle_prompt_starts_a_turn() {
        use std::io::Read;
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_compaction_state','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        // Capture the actual RPC command, rather than only asserting DB state.
        let mut child = Command::new("head").args(["-n", "1"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut output = child.stdout.take().unwrap();
        let process = Arc::new(PiProcess {
            stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
            child: Arc::new(Mutex::new(child)),
            run_state: Arc::new(Mutex::new("IDLE".into())),
            current_message: Arc::new(Mutex::new(None)),
        });
        state.real.put(&identity.execution_id, process.clone());
        // Success and failure both preserve the state of the enclosing run.
        for initial in ["RUNNING", "IDLE"] {
            for end in [json!({"type":"compaction_end","result":{"tokensBefore":42}}),
                        json!({"type":"compaction_end","errorMessage":"Nothing to compact (session too small)"})] {
                *process.run_state.lock().unwrap() = initial.into();
                on_record(&state, &identity.task_id, &identity.execution_id, &process,
                    json!({"type":"compaction_start","reason":"manual"}));
                assert_eq!(process.run_state.lock().unwrap().as_str(), initial);
                on_record(&state, &identity.task_id, &identity.execution_id, &process, end);
                assert_eq!(process.run_state.lock().unwrap().as_str(), initial);
            }
        }
        send_prompt(&state, &identity.execution_id, "review the submitted specialist result").unwrap();
        process.child.lock().unwrap().wait().unwrap();
        let mut line = String::new();
        output.read_to_string(&mut line).unwrap();
        let command: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(command["type"], "prompt", "idle compaction must not strand messages in steer");
        assert_eq!(execution_row(&state.db, &identity.execution_id).unwrap()["run_state"], "RUNNING");
    }

    #[test]
    fn derived_compaction_reserve_keeps_the_target_output_budget() {
        let (state, _identity) = setup();
        let reserve = i64::from(state.settings.compaction_reserve_tokens(128_000, 8_192));
        let threshold = 128_000 - reserve;
        // Same clamp the runtime applies: max(4096, 15% of input).
        let margin = 4096i64.max((threshold as f64 * 0.15).ceil() as i64);
        let room = 128_000 - threshold - margin;
        assert!(
            room >= 8_192,
            "reserve={reserve} threshold={threshold} room={room}"
        );
        assert!(
            reserve >= 23_000 && reserve <= 30_000,
            "reserve must be derived, not guessed: {reserve}"
        );
        let settings = state.settings.pi_settings_config();
        assert_eq!(settings["compaction"]["enabled"], true);
        let profile = state.settings.profiles()[0].clone();
        let key = format!(
            "{}/{}",
            profile["provider"].as_str().unwrap(),
            profile["name"].as_str().unwrap()
        );
        let override_reserve = &settings["compaction"]["modelOverrides"][key]["reserveTokens"];
        let expected = i64::from(state.settings.compaction_reserve_tokens(
            profile["contextWindow"].as_u64().unwrap() as u32,
            profile["maxTokens"].as_u64().unwrap() as u32,
        ));
        assert_eq!(override_reserve.as_i64().unwrap(), expected);
    }

    #[test]
    fn stopped_stream_keeps_visible_tokens_and_refuses_late_frames() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_stop','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let mut live = LiveMessage::new();
        live.update(0, "text", "停止前已经可见的正文", false);
        live.update(1, "thinking", "停止前的思考", false);
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            &live.text("thinking"),
            false,
        )
        .unwrap();
        stop_task(&state, &identity.task_id);
        live.update(0, "text", "迟到内容", false);
        assert!(persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            "",
            false
        )
        .unwrap()
        .is_none());
        let snap =
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap();
        assert_eq!(snap["messages"][0]["content"], "停止前已经可见的正文");
        assert_eq!(snap["messages"][0]["thinking"], "停止前的思考");
        assert_eq!(snap["messages"][0]["streamState"], "interrupted");
        let mut orphan = LiveMessage::new();
        orphan.update(0, "text", "重启前已经保存", false);
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &orphan,
            &orphan.text("text"),
            "",
            false,
        )
        .unwrap();
        let config = (*state.config).clone();
        drop(state);
        let recovered = AppState::new(config).unwrap();
        let snap =
            crate::snapshot::build_snapshot(&recovered.db, &identity.task_id, "user_test", vec![])
                .unwrap();
        let restored = snap["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == orphan.id)
            .unwrap();
        assert_eq!(restored["content"], "重启前已经保存");
        assert_eq!(restored["streamState"], "interrupted");
        assert_eq!(restored["revision"], orphan.revision + 1);
    }

    #[tokio::test]
    async fn generated_industries_assemble_read_evaluate_and_audit_without_industry_code() {
        for package in ["food-cold-chain", "construction-acceptance"] {
            let data =
                std::env::temp_dir().join(format!("af-industry-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&data).unwrap();
            let config_path = data.join("af.yaml");
            std::fs::write(&config_path, format!("projectId: af-industry\ndataDir: {}\nscenario:\n  dir: {}\npolicies:\n  roleTools:\n    main: [af.plan, af.delegate, af.review_result, af.report_render, af.knowledge_read]\n    domain-reviewer: [af.context_read, af.material_list, af.material_read, af.knowledge_read, af.finding_commit, af.submit_result]\npi:\n  mode: real\n  command: /bin/true\n", data.display(), repo_root().join("scenarios").join(package).display())).unwrap();
            let config =
                crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
            let state = AppState::new(config).unwrap();
            let effective = state
                .scenarios
                .current_effective()
                .unwrap()
                .expect("assembled revision");
            assert_eq!(effective.domain_packages[0].id, package);
            assert!(effective.roles["domain-reviewer"]
                .tools
                .contains(&"af.knowledge_read".to_string()));
            assert!(!effective.roles["domain-reviewer"]
                .tools
                .contains(&"af.delegate".to_string()));
            assert!(effective.delivery.sections.iter().any(|s| s.required));
            let identity = ExecIdentity {
                task_id: "task_industry".into(),
                execution_id: "exec_industry".into(),
                role: "domain-reviewer".into(),
                generation: 1,
            };
            state.db.write(|tx| {
                tx.tx.execute("INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at,scenario_revision_id,effective_config,delivery_flow,delivery_flow_source) VALUES (?,?,'test','user_test','ACTIVE',?,'scn_industry',?,?,?,?,'legacy','explicit_no_build')", params![identity.task_id, package, effective.scenario_id, now(), now(), effective.revision_id, serde_json::to_string(&*effective)?])?;
                tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_industry',?,'ACTIVE','RUNNING','PRESENT',1,?,?,?)", params![identity.execution_id, identity.task_id, identity.role, serde_json::to_string(&effective.roles["domain-reviewer"].tools)?, now(), now()])?;
                Ok(())
            }).unwrap();
            let knowledge = &effective.knowledge[0];
            let read = handle_tool(
                &state,
                identity.clone(),
                "af.knowledge_read",
                json!({"id": knowledge.id}),
                "read",
            )
            .await
            .unwrap();
            assert_eq!(read["content"], knowledge.text);
            if effective.build_report.is_none() {
                let build_id = format!("K-AF-BUILD-{}", package.to_uppercase());
                let build = handle_tool(
                    &state,
                    identity.clone(),
                    "af.knowledge_read",
                    json!({"id": build_id}),
                    "build-contract",
                )
                .await
                .unwrap();
                let intake_manifest: Value = serde_json::from_str(
                    &std::fs::read_to_string(
                        repo_root()
                            .join("packages")
                            .join(package)
                            .join("build-manifest.json"),
                    )
                    .unwrap(),
                )
                .unwrap();
                assert!(build["content"]
                    .as_str()
                    .unwrap()
                    .contains(intake_manifest["intakeDigest"].as_str().unwrap()));
                assert!(build["content"]
                    .as_str()
                    .unwrap()
                    .contains("metric@period#scope!findingId"));
                assert!(effective.knowledge.iter().any(|k| k.id == build_id));
                let section = effective
                    .delivery
                    .sections
                    .iter()
                    .find(|s| s.key == "assessment")
                    .unwrap();
                assert!(section.require_table);
                assert_eq!(
                    section.required_tables["指标、证据与履约评价"]
                        .last()
                        .unwrap(),
                    "判断影响"
                );
            } else {
                let report = effective.build_report.as_ref().unwrap();
                assert!(report.retained_modules.iter().any(|m| m.id == "assessment"));
                assert!(!report.plan.instructions.trim().is_empty());
                assert!(effective
                    .delivery
                    .sections
                    .iter()
                    .any(|s| s.key == "assessment" && s.required));
            }
            assert!(
                handle_tool(&state, identity.clone(), "af.delegate", json!({}), "denied")
                    .await
                    .is_err()
            );
            let intake: Value = serde_json::from_str(
                &std::fs::read_to_string(
                    repo_root()
                        .join("examples/domain-intake")
                        .join(format!("{package}.json")),
                )
                .unwrap(),
            )
            .unwrap();
            let metric = intake["metrics"][0]["id"].as_str().unwrap();
            for (index, fixture) in intake["fixtures"].as_array().unwrap().iter().enumerate() {
                let material = materials::upload(
                    &state.db,
                    &state.blobs,
                    &identity.task_id,
                    "user_test",
                    &format!("case-{index}.txt"),
                    Some("text/plain"),
                    fixture.to_string().as_bytes(),
                    None,
                    None,
                    None,
                )
                .unwrap();
                let evidence = materials::ensure_evidence(
                    &state.db,
                    &state.blobs,
                    &identity.task_id,
                    material["materialVersionId"].as_str().unwrap(),
                    metric,
                )
                .unwrap();
                let claims = fixture["facts"].get(metric).map(|v| vec![json!({"metric": metric, "value": v, "unit": intake["metrics"][0]["unit"], "evidenceId": evidence, "entity":"合成验收对象", "period":"2025", "scope":format!("case-{index}")})]).unwrap_or_default();
                let finding = handle_tool(&state, identity.clone(), "af.finding_commit", json!({"key": format!("assessment-{index}"), "statement": "根据任务材料检查演示委托条件", "evidenceRefs": [evidence], "citations": [knowledge.id], "claims": claims}), "commit").await.unwrap();
                assert_eq!(
                    finding["verdicts"][0]["verdict"],
                    fixture["expect"]["verdicts"][&effective.rules[0].id]
                );
            }
            let snap =
                crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                    .unwrap();
            assert_eq!(snap["findings"].as_array().unwrap().len(), 3);
            // A structured build contract replaces the legacy build-contract
            // knowledge entry; only the business knowledge is read.
            let expected_reads = if effective.build_report.is_some() {
                1
            } else {
                2
            };
            assert_eq!(
                snap["domain"]["reads"].as_array().unwrap().len(),
                expected_reads
            );
            assert_eq!(snap["domain"]["rules"][0]["pass"], 1);
            assert_eq!(snap["domain"]["rules"][0]["fail"], 1);
            assert_eq!(snap["domain"]["rules"][0]["notEvaluable"], 1);
            assert!(snap["audit"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "tool.denied"));
            assert_eq!(
                snap["findings"][0]["evidence"][0]["materialVersionId"],
                snap["artifacts"][0]["versions"][0]["id"]
            );
            assert_eq!(effective.delivery.obligations.len(), 1);
            let main = ExecIdentity {
                role: "main".into(),
                execution_id: "exec_domain_main".into(),
                ..identity.clone()
            };
            state.db.write(|tx|{tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_domain_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",params![main.execution_id,main.task_id,now(),now()])?;Ok(())}).unwrap();
            let ids: Vec<_> = snap["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["state"] == "CONFIRMED")
                .map(|f| f["id"].clone())
                .collect();
            let finding_id = |key: &str| {
                snap["findings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["key"] == key)
                    .unwrap()["id"]
                    .as_str()
                    .unwrap()
            };
            let normal = format!(
                "{{{{claim:{metric}@2025#case-0!{}}}}}",
                finding_id("assessment-0")
            );
            let abnormal = format!(
                "{{{{claim:{metric}@2025#case-1!{}}}}}",
                finding_id("assessment-1")
            );
            let analysis = "仅核查演示委托条件，正常与异常记录分别保留，尚未取得正式放行授权；责任岗应复核原始记录与有效标准。";
            let mut report = json!({"title":"跨行业履约测试","sections":[{"key":"assessment","body":format!("正常样本 {normal}，异常样本 {abnormal}。{analysis}"),"findingIds":ids,"assessments":[{"obligationId":effective.delivery.obligations[0].id,"status":"supported","analysis":"展示正常与异常测量原值及各自证据","creditImpact":"异常需要复查，待确认政策不能直接作为正式验收结论","nextAction":"责任岗复核对象、记录及有效标准后再决策"}]}]});
            // A build contract may intentionally remove the legacy gap chapter;
            // only send it when the effective delivery still declares it.
            if effective
                .delivery
                .sections
                .iter()
                .any(|section| section.key == "missing")
            {
                report["sections"].as_array_mut().unwrap().push(json!({"key":"missing","body":"未取得正式委托标准确认与完整抽检范围，需补证复核。"}));
            }
            let before: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM artifact_versions WHERE kind='report'",
                        [],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("必答小节"), "{error}");
            report["sections"][0]["body"] = json!(format!("### 指标、证据与履约评价\n\n{analysis}\n\n正常样本 {normal}，异常样本 {abnormal}。"));
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("表"), "{error}");
            let after: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM artifact_versions WHERE kind='report'",
                        [],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(before, after, "结构不合格时不能写入已发布报告");
            let table = format!("| 指标 | 主体 | 期间 | 范围 | 数值 | 单位 | 证据 | 规则判定 | 判断影响 |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n| 观测值 | 合成验收对象 | 对应观察期 | 正常样本 | {normal} | 见指标值 | 任务原始记录 | 符合演示条件 | 待正式标准复核 |\n| 观测值 | 合成验收对象 | 对应观察期 | 异常样本 | {abnormal} | 见指标值 | 任务原始记录 | 超出委托条件 | 暂缓判断并复查 |");
            report["sections"][0]["body"] = json!(format!(
                "### 指标、证据与履约评价\n\n{analysis}\n\n{}",
                table.replace("判断影响", "备注")
            ));
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("专业分析表"), "{error}");
            report["sections"][0]["body"] =
                json!(format!("### 指标、证据与履约评价\n\n{analysis}\n\n{table}"));
            let rendered = tool_report_render(&state, &main, &report).unwrap();
            let expected_pending = if effective.rules.iter().any(|rule| rule.status == "pending") {
                1
            } else {
                0
            };
            assert_eq!(rendered["assurance"]["policyPending"], expected_pending);
            let expected_boundary = if expected_pending > 0 {
                "research_only"
            } else {
                "human_review_required"
            };
            assert_eq!(rendered["assurance"]["decisionBoundary"], expected_boundary);
            let meta: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT meta FROM artifact_versions WHERE id=?",
                        params![rendered["artifactVersionId"].as_str().unwrap()],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            let frozen: Value = serde_json::from_str(&meta).unwrap();
            assert!(!frozen["assurance"]["evidence"]
                .as_array()
                .unwrap()
                .is_empty());
            assert!(!frozen["assurance"]["reportReferences"]
                .as_array()
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn wrong_claim_is_rejected_and_verified_claim_is_confirmed() {
        let (state, identity) = setup();
        let rejected = commit_finding(
            &state,
            &identity,
            &finding_args(0.90, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();
        assert_eq!(rejected["state"], "REJECTED", "{rejected}");
        assert_eq!(rejected["decision"], "claim_rejected", "{rejected}");

        let rework = ExecIdentity {
            execution_id: "exec_gate_rework".into(),
            ..identity.clone()
        };
        let ok = commit_finding(
            &state,
            &rework,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();
        assert_eq!(ok["state"], "CONFIRMED", "{ok}");
        assert_eq!(ok["decision"], "allowed", "{ok}");
    }

    #[test]
    fn free_form_facts_and_unknown_citations_are_rejected() {
        let (state, identity) = setup();
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["facts"] = json!({ "financials.balance.total_liabilities": 1.0 });
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("claims"), "{error}");

        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["citations"] = json!(["K-NOT-IN-PACKAGE"]);
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("未知引用"), "{error}");
    }

    #[test]
    fn evidence_must_exist_and_have_a_locator() {
        let (state, identity) = setup();
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["evidenceRefs"] = json!(["ev_does_not_exist"]);
        args["claims"][0]["evidenceId"] = json!("ev_does_not_exist");
        args["claims"][1]["evidenceId"] = json!("ev_does_not_exist");
        args["claims"][2]["evidenceId"] = json!("ev_does_not_exist");
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("不存在"), "{error}");

        // A claim that points at an evidence outside evidenceRefs is rejected.
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["claims"][2]["evidenceId"] = json!("ev_other");
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("evidenceId"), "{error}");
    }

    #[test]
    fn policy_hit_keeps_the_fact_and_restricts_the_decision() {
        let (state, identity) = setup();
        let args = json!({
            "key": "gate-policy",
            "title": "盈利水平",
            "statement": "EBITDA 利润率低于政策底线",
            "evidenceRefs": ["ev_gate"],
            "claims": [{
                "metric": "financials.metrics.ebitda_margin.latest",
                "value": 0.013,
                "unit": "ratio",
                "period": "2024",
                "evidenceId": "ev_gate"
            }]
        });
        let response = commit_finding(&state, &identity, &args, None, false).unwrap();
        // B+pending is advisory, so the fact stays confirmed but the policy is recorded.
        assert_eq!(response["state"], "CONFIRMED", "{response}");
        assert_eq!(response["decision"], "approval_restricted", "{response}");
    }

    #[test]
    fn submit_result_cannot_bypass_the_gate() {
        let (state, identity) = setup();
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..identity.clone()
        };
        // Missing evidence is a hard submission error: nothing is persisted.
        let mut bad = finding_args(0.90, "financials.asset_liability_ratio.latest");
        bad["evidenceRefs"] = json!(["ev_missing"]);
        bad["claims"][0]["evidenceId"] = json!("ev_missing");
        bad["claims"][1]["evidenceId"] = json!("ev_missing");
        bad["claims"][2]["evidenceId"] = json!("ev_missing");
        let args = json!({ "summary": "子结果", "findings": [bad] });
        let error = tool_submit_result(&state, &child, &args).unwrap_err();
        assert!(error.to_string().contains("提交被拒绝"), "{error}");
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM findings WHERE task_id=?",
                    params![child.task_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 0, "invalid submission must not persist any finding");

        // A wrong number goes through the same gate: it is recorded as REJECTED,
        // never as CONFIRMED, even though it arrives via submit_result.
        let args = json!({
            "summary": "子结果",
            "findings": [finding_args(0.90, "financials.asset_liability_ratio.latest")]
        });
        let response = tool_submit_result(&state, &child, &args).unwrap();
        assert_eq!(response["findings"][0]["state"], "REJECTED", "{response}");
        let confirmed: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM findings WHERE task_id=? AND state='CONFIRMED'",
                    params![child.task_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(confirmed, 0, "no unvalidated CONFIRMED finding may exist");
    }

    // These pre-existing presentation tests also exercise compatibility with
    // reports whose frozen task predates the business-obligation contract.
    fn freeze_legacy_delivery(state: &AppState, id: &ExecIdentity) {
        let mut effective = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
        effective.delivery.obligations.clear();
        effective.delivery.auto_compose = false;
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET effective_config=? WHERE id=?",
                    params![serde_json::to_string(&effective)?, id.task_id],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn business_assurance_gates_publication_and_freezes_versioned_evidence() {
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        assert_eq!(effective.delivery.obligations.len(), 97);
        assert_eq!(
            effective
                .knowledge
                .iter()
                .find(|k| k.id == "K-POL-PV-B01")
                .unwrap()
                .package_id,
            "photovoltaic-credit"
        );
        let error =
            tool_report_render(&state, &id, &json!({"assessOnly":true,"sections":[]})).unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<crate::report::ValidationFailure>()
                .unwrap()
                .0["issues"][0]["code"],
            "EMPTY_CANDIDATE"
        );
        let page =
            tool_context_read(&state, &id, &json!({"section":"obligations","limit":10})).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 10);
        assert_eq!(page["nextOffset"], 10);
        let mut report = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        let error = tool_report_render(&state, &id, &report).unwrap_err();
        let details = &error
            .downcast_ref::<crate::report::ValidationFailure>()
            .unwrap()
            .0;
        assert_eq!(details["issues"][0]["code"], "OBLIGATION_INCOMPLETE");
        assert!(details["issues"][0]["obligationId"].is_string());
        for section in report["sections"].as_array_mut().unwrap() {
            section["assessments"]=json!(effective.delivery.obligations.iter().filter(|o|section["key"]==o.section).map(|o|json!({"obligationId":o.id,"status":"gap","reason":"合成回归未提供该事项所需原始材料","analysis":"本项尚未取证，不将未知作为零值或无风险","creditImpact":"不足以支持本项完整判断","nextAction":"由指定责任角色按冻结知识清单补证","review":o.assessment_fields.iter().map(|(field,choices)|(field.clone(),choices.iter().find(|s|["缺输入","未核实","政策待确认"].contains(&s.as_str())).cloned().unwrap_or_else(||"本次完整观察期间待确认".into()))).collect::<std::collections::BTreeMap<_,_>>()})).collect::<Vec<_>>());
        }
        let first = tool_report_render(&state, &id, &report).unwrap();
        assert_eq!(first["assurance"]["decisionBoundary"], "research_only");
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        for claim in args["claims"].as_array_mut().unwrap() {
            claim["entity"] = json!("测试主体");
            claim["period"] = json!("2025");
            claim["scope"] = json!("合并");
        }
        let finding = commit_finding(&state, &id, &args, None, false).unwrap();
        assert!(tool_report_render(&state, &id, &report)
            .unwrap_err()
            .to_string()
            .contains("已核实指标"));
        report["sections"][3]["findingIds"] = json!([finding["findingId"]]);
        let selector = format!(
            "financials.asset_liability_ratio.latest@2025#合并!{}",
            finding["findingId"].as_str().unwrap()
        );
        report["sections"][3]["body"] = json!(format!(
            "{}\n已核实资产负债率 {{{{claim:{selector}}}}}；其余年度未取证。",
            report["sections"][3]["body"].as_str().unwrap()
        ));
        let metric = report["sections"][3]["assessments"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|a| a["obligationId"] == "OB-PV-METRIC-13")
            .unwrap();
        metric["status"] = json!("supported");
        metric["review"] =
            json!({"数值状态":"已计算","评分状态":"政策待确认","条件与口径":"同一合并主体"});
        let historical_gap = "资产负债率尚未计算：这是后续取证前的历史观察";
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('result_historical_gap',?,?,1,1,'早期取证','[]','[]','[]',?,'ACCEPTED',?)",params![id.task_id,id.execution_id,json!([historical_gap]).to_string(),now()])?;
            Ok(())
        }).unwrap();
        let second = tool_report_render(&state, &id, &report).unwrap();
        assert_eq!(second["version"], 2);
        let frozen_before: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT meta FROM artifact_versions WHERE id=?",
                    params![second["artifactVersionId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let before: Value = serde_json::from_str(&frozen_before).unwrap();
        assert_eq!(before["historicalUnresolved"], json!([historical_gap]));
        let published = String::from_utf8(
            state
                .blobs
                .read(second["digest"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert!(!published.contains(historical_gap),"historical child observations must not contradict later verified calculations in the reader-facing current gap list");
        assert!(
            published.contains("合成回归未提供该事项所需原始材料"),
            "current publication-time gaps must remain visible"
        );
        assert!(published.contains("原始待核记录另存于本报告审计快照"));
        let bindings = before["sections"][3]["referenceBindings"]
            .as_array()
            .unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0]["selector"], selector);
        assert_eq!(bindings[0]["findingId"], finding["findingId"]);
        assert_eq!(bindings[0]["entity"], "测试主体");
        assert_eq!(bindings[0]["period"], "2025");
        assert_eq!(bindings[0]["scope"], "合并");
        assert_eq!(bindings[0]["value"], 0.1);
        assert_eq!(bindings[0]["unit"], "ratio");
        assert_eq!(bindings[0]["evidenceIds"], json!(["ev_gate"]));
        assert_eq!(before["assurance"]["reportReferences"], json!(bindings));
        assert_eq!(
            before["assuranceDigest"],
            crate::scenario::digest_text(&before["assurance"].to_string())
        );
        for (finding_ids, claim_selector) in [
            (json!([]), selector.clone()),
            (
                json!([finding["findingId"]]),
                "financials.asset_liability_ratio.latest@2025#合并!another-task-finding".into(),
            ),
        ] {
            let mut invalid = report.clone();
            invalid["sections"][3]["findingIds"] = finding_ids;
            invalid["sections"][3]["body"] = json!(report["sections"][3]["body"]
                .as_str()
                .unwrap()
                .replace(&selector, &claim_selector));
            assert!(
                tool_report_render(&state, &id, &invalid).is_err(),
                "an explicit selector must not bypass chapter/task binding"
            );
        }
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE evidence SET quote='后续取证变化' WHERE id='ev_gate'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT meta FROM artifact_versions WHERE id=?",
                    params![second["artifactVersionId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let frozen: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(
            stored, frozen_before,
            "later evidence or failed publication cannot rewrite an existing report snapshot"
        );
        assert_eq!(
            frozen["assurance"]["evidence"][0]["quote"],
            "资产总计 1000，负债合计 100，资产负债率10%"
        );
        assert_eq!(frozen["assurance"]["configDigest"], effective.digest);
        let exported = crate::audit::export(
            &state.db,
            &state.blobs,
            &state.task_fs,
            &id.task_id,
            "user_test",
        )
        .unwrap();
        assert_eq!(
            exported["files"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["path"].as_str().unwrap_or("").starts_with("assurance/"))
                .count(),
            2
        );
        state.db.write(|tx| {tx.tx.execute("UPDATE artifact_versions SET meta=json_set(meta,'$.assurance.decisionBoundary','forged') WHERE id=?",params![second["artifactVersionId"].as_str().unwrap()])?;Ok(())}).unwrap();
        assert!(crate::audit::export(
            &state.db,
            &state.blobs,
            &state.task_fs,
            &id.task_id,
            "user_test"
        )
        .is_err());
        let original =
            String::from_utf8(state.blobs.read(first["digest"].as_str().unwrap()).unwrap())
                .unwrap();
        assert!(original.contains("关键取证或政策条件未闭环"));
        assert!(original.contains("合规准入逐项核查"));
        assert!(!original.contains("后续取证变化"));
    }

    #[test]
    fn confirmed_findings_are_reused_only_on_the_same_node_and_not_after_supersession() {
        let (state, id) = setup();
        state.db.write(|tx| {
            for (eid, node, role) in [
                ("old_node", "company", "company-analyst"),
                ("new_node", "company", "company-analyst"),
                ("other_node", "financial", "financial-analyst"),
            ] {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_node',?,?,'ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![eid, id.task_id, node, role, now(), now()],
                )?;
            }
            Ok(())
        }).unwrap();
        let old = ExecIdentity {
            execution_id: "old_node".into(),
            role: "company-analyst".into(),
            ..id.clone()
        };
        let finding = commit_finding(
            &state,
            &old,
            &finding_args(0.1, "company.subject.boundary"),
            None,
            false,
        )
        .unwrap();
        let fid = finding["findingId"].as_str().unwrap();
        assert!(state.db.read(|c| reusable_confirmed_finding(c, &id.task_id, "new_node", fid)).unwrap().is_some());
        assert!(state.db.read(|c| reusable_confirmed_finding(c, &id.task_id, "other_node", fid)).unwrap().is_none());
        state.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO findings (id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,created_at,citations,verdicts,claims,evaluation_id)
                 SELECT 'find_newer',task_id,'new_node',result_id,key,title,statement,'CONFIRMED',evidence_refs,'2099-01-01T00:00:00.000Z',citations,verdicts,claims,evaluation_id
                   FROM findings WHERE id=?",
                params![fid],
            )?;
            Ok(())
        }).unwrap();
        assert!(state.db.read(|c| reusable_confirmed_finding(c, &id.task_id, "new_node", fid)).unwrap().is_none());

        // A key lookup must return its newest confirmed version; an explicit
        // historical ID remains readable and clearly identifies its successor.
        let actual_key: String = state.db.read(|c| c.query_row(
            "SELECT key FROM findings WHERE id=?", params![fid], |r| r.get(0))).unwrap();
        let by_key = context_read_finding(&state, &id.task_id, &actual_key, &json!({})).unwrap();
        assert_eq!(by_key["finding"]["id"], "find_newer");
        assert!(by_key["finding"]["supersededByFindingId"].is_null());
        let historical = context_read_finding(&state, &id.task_id, fid, &json!({})).unwrap();
        assert_eq!(historical["finding"]["id"], fid);
        assert_eq!(historical["finding"]["supersededByFindingId"], "find_newer");
        let index = context_read_payload(&state, &id, &json!({"section":"findings"})).unwrap();
        assert_eq!(index["findings"].as_array().unwrap().iter().find(|f| f["id"]==fid).unwrap()["supersededByFindingId"], "find_newer");
        let selected = context_read_payload(&state, &id, &json!({"claimSelector":"company.subject.boundary"})).unwrap();
        assert_eq!(selected["matches"].as_array().unwrap().iter().find(|f| f["findingId"]==fid).unwrap()["supersededByFindingId"], "find_newer");

        state.db.write(|tx| {
            for (new_id, execution, key) in [
                ("old_second", "old_node", "second"),
                ("new_second", "new_node", "second"),
                ("cross_node", "other_node", "cross"),
            ] {
                tx.tx.execute("INSERT INTO findings (id,task_id,execution_id,key,title,statement,state,evidence_refs,created_at,claims)
                    SELECT ?,task_id,?,?,title,statement,state,evidence_refs,created_at,claims FROM findings WHERE id=?",
                    params![new_id,execution,key,fid])?;
            }
            Ok(())
        }).unwrap();
        let current = ExecIdentity {execution_id:"new_node".into(),role:"company-analyst".into(),..id.clone()};
        let error = validate_finding_references(&state, &current,
            &[fid.to_string(),"old_second".into(),"cross_node".into(),"missing".into()]).unwrap_err().to_string();
        // Report every bad reference in one attempt, including an ID outside
        // the node and a missing ID. Only valid same-node successors are offered.
        for expected in [fid,"old_second","cross_node","missing","find_newer","new_second"] {
            assert!(error.contains(expected), "{error}");
        }
        assert!(error.contains("\"findingId\":\"cross_node\",\"replacementFindingId\":null"), "{error}");
        validate_finding_references(&state, &current, &["find_newer".into(),"new_second".into()]).unwrap();
    }

    #[test]
    fn child_result_references_saved_findings_without_rewriting_claims() {
        let (state, id) = setup();
        let child = ExecIdentity {
            execution_id: "child_refs".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = commit_finding(
            &state,
            &child,
            &finding_args(0.1, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();
        let fid = finding["findingId"].as_str().unwrap();
        let before: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![fid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let args = json!({"summary":"已保存的计算与取证，请按原结论验收","findingRefs":[fid],"unresolved":["尚缺未取得的期间"]});
        let other = ExecIdentity {
            execution_id: "unrelated_child".into(),
            ..child.clone()
        };
        assert!(tool_submit_result(&state, &other, &args)
            .unwrap_err()
            .to_string()
            .contains("本任务、本节点"));
        let submitted = tool_submit_result(&state, &child, &args).unwrap();
        assert_eq!(submitted["referencedFindings"][0]["findingId"], fid);
        let after: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![fid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(before, after);
        let result: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT findings FROM execution_results WHERE id=?",
                    params![submitted["resultId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert!(result.contains("fin-debt"));
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE findings SET state='UNVERIFIED' WHERE id=?",
                    params![fid],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(tool_submit_result(&state, &child, &args).is_err());
    }

    fn render_args(keys: &[&str]) -> Value {
        let package: Value = serde_yaml::from_str(
            &std::fs::read_to_string(repo_root().join("packages/common-credit/package.yaml"))
                .unwrap(),
        )
        .unwrap();
        json!({
            "title": "测试报告",
            "sections": keys.iter().map(|key| {
                let spec = package["assets"]["delivery"]["sections"].as_array().unwrap().iter().find(|s| s["key"] == *key);
                let headings = spec.and_then(|s| s["requiredHeadings"].as_array()).cloned().unwrap_or_default();
                let body = headings.iter().filter_map(Value::as_str).map(|h| {
                    let columns=spec.and_then(|s|s["requiredTables"][h].as_array()).map(|a|a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or(vec!["指标","事实","业务影响"]);
                    format!("### {}\n\n资料尚未取得；这限制了信用判断，需取得原文后核实。\n\n| {} |\n|{}|\n| {} |\n",h,columns.join(" | "),vec!["---";columns.len()].join("|"),vec!["待核实";columns.len()].join(" | "))
                }).collect::<Vec<_>>().join("\n");
                let charts = if spec.is_some_and(|s| s["requireChart"] == true) { json!([{"kind":"flow","title":"待验证的风险传导","caption":"定性假设，资料补齐后需复核传导是否成立。","steps":["资料缺口","判断受限","补证后复核"]}]) } else { json!([]) };
                json!({"key":key,"title":key,"body":body,"charts":charts})
            }).collect::<Vec<_>>()
        })
    }

    #[test]
    fn report_contract_is_enforced_by_the_server() {
        let (state, identity) = setup();
        freeze_legacy_delivery(&state, &identity);
        let material = materials::upload(
            &state.db,
            &state.blobs,
            &identity.task_id,
            "user_test",
            "年度报告",
            Some("text/plain"),
            "资产总计 1000，负债合计 100，资产负债率10%".as_bytes(),
            None,
            Some("https://example.org/annual-report.pdf"),
            None,
        )
        .unwrap();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE evidence SET material_version_id=? WHERE id='ev_gate'", params![material["materialVersionId"].as_str().unwrap()])?;
            tx.tx.execute("UPDATE artifact_versions SET meta=json_set(meta,'$.url','  ','$.sourceUrl','') WHERE id=?", params![material["materialVersionId"].as_str().unwrap()])?;
            Ok(())
        }).unwrap();
        let _ = commit_finding(
            &state,
            &identity,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();

        // Unknown section rejected.
        let error =
            tool_report_render(&state, &identity, &render_args(&["unknown-section"])).unwrap_err();
        assert!(error.to_string().contains("未知章节"), "{error}");

        // Required sections cannot be omitted.
        let error = tool_report_render(&state, &identity, &render_args(&["subject"])).unwrap_err();
        assert!(error.to_string().contains("必答章节"), "{error}");

        // Full required set renders and carries the server-computed numbers.
        let response = tool_report_render(
            &state,
            &identity,
            &render_args(&[
                "subject",
                "industry",
                "operations",
                "financial",
                "risk",
                "recommendation",
                "sensitivity",
                "missing",
            ]),
        )
        .unwrap();
        let version_id = response["artifactVersionId"].as_str().unwrap().to_string();
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT blob_digest FROM artifact_versions WHERE id=?",
                    params![version_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
        assert!(
            !markdown.contains("服务端核算数字"),
            "reader report must not dump machine metric lists"
        );
        assert!(markdown.contains("参考文献与取证说明"));
        assert!(markdown.contains("第 12 行"));
        assert!(
            markdown.contains("[年度报告](https://example.org/annual-report.pdf)"),
            "uploaded provenance must survive empty legacy URL fields"
        );

        // A repeated metric must identify every affected chapter, without
        // rewriting either the findings or the persisted report/drafts.
        let mut unbound = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        for index in [2, 3] {
            unbound["sections"][index]["findingIds"] = json!([]);
            let body = unbound["sections"][index]["body"]
                .as_str()
                .unwrap()
                .to_string();
            unbound["sections"][index]["body"] = json!(format!(
                "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}",
                body
            ));
        }
        let error = tool_report_render(&state, &identity, &unbound)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("2项")
                && error.contains("章节 operations")
                && error.contains("章节 financial"),
            "{error}"
        );
        assert_eq!(
            state
                .db
                .read(|c| c.query_row(
                    "SELECT COUNT(*) FROM report_section_drafts WHERE task_id=?",
                    params![identity.task_id],
                    |r| r.get::<_, i64>(0)
                ))
                .unwrap(),
            0
        );

        // A verified policy hit is appended by the server and cannot be omitted.
        let rework = ExecIdentity {
            execution_id: "exec_policy".into(),
            ..identity.clone()
        };
        commit_finding(
            &state,
            &rework,
            &json!({
                "key": "policy-ebitda",
                "title": "EBITDA 利润率",
                "statement": "EBITDA 利润率低于政策底线",
                "evidenceRefs": ["ev_gate"],
                "claims": [{
                    "metric": "financials.metrics.ebitda_margin.latest",
                    "value": 0.013,
                    "unit": "ratio",
                    "evidenceId": "ev_gate"
                }]
            }),
            None,
            false,
        )
        .unwrap();
        let response = tool_report_render(
            &state,
            &identity,
            &render_args(&[
                "subject",
                "industry",
                "operations",
                "financial",
                "risk",
                "recommendation",
                "sensitivity",
                "missing",
            ]),
        )
        .unwrap();
        let version_id = response["artifactVersionId"].as_str().unwrap().to_string();
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT blob_digest FROM artifact_versions WHERE id=?",
                    params![version_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
        assert!(
            markdown.contains("领域政策约束"),
            "policy hits must be appended by the server"
        );
    }

    /// Reproducible presentation acceptance using an explicitly prepared temporary
    /// SQLite/blob copy. Never opens the live workspace and never invokes a model.
    #[test]
    #[ignore = "requires AF_REPORT_REVIEW_DATA, AF_REPORT_REVIEW_INPUT and AF_REPORT_REVIEW_OUT"]
    fn export_readable_report_from_isolated_copy() {
        let data = std::path::PathBuf::from(std::env::var("AF_REPORT_REVIEW_DATA").unwrap())
            .canonicalize()
            .unwrap();
        assert!(
            data.starts_with(std::env::temp_dir().canonicalize().unwrap())
                || data.starts_with(std::path::Path::new("/tmp").canonicalize().unwrap()),
            "validation requires a temporary data copy"
        );
        assert!(data.join("ISOLATED_REPORT_VALIDATION").is_file());
        let input: Value = serde_json::from_str(
            &std::fs::read_to_string(std::env::var("AF_REPORT_REVIEW_INPUT").unwrap()).unwrap(),
        )
        .unwrap();
        let output = std::path::PathBuf::from(std::env::var("AF_REPORT_REVIEW_OUT").unwrap());
        std::fs::create_dir_all(&output).unwrap();
        let config = crate::config::load_config(None, Some(data.to_str().unwrap())).unwrap();
        let state = AppState::new(config).unwrap();
        state
            .scenarios
            .sync_packages(&["photovoltaic-credit".into()])
            .unwrap();
        let task_id = input["taskId"].as_str().unwrap();
        let effective: String = state.db.read(|c| c.query_row("SELECT effective FROM scenario_revisions WHERE id=(SELECT active_revision_id FROM scenario_workspace)",[],|r|r.get(0))).unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET effective_config=? WHERE id=?",
                    params![effective, task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let execution_id = latest_main(&state, task_id).unwrap();
        let id = ExecIdentity {
            task_id: task_id.into(),
            execution_id,
            role: "main".into(),
            generation: 1,
        };
        for section in input["sections"].as_array().unwrap() {
            let saved=tool_report_render(&state,&id,&json!({"title":input["title"],"draft":true,"sections":[section],"allowedLiterals":input["allowedLiterals"]})).unwrap();
            assert_eq!(saved["status"], "DRAFT_SAVED");
        }
        let result = tool_report_render(
            &state,
            &id,
            &json!({"title":input["title"],"useDraft":true,"sections":[]}),
        )
        .unwrap();
        let bytes = state
            .blobs
            .read(result["digest"].as_str().unwrap())
            .unwrap();
        let markdown = String::from_utf8(bytes).unwrap();
        std::fs::write(output.join("longi-credit-readable.md"), &markdown).unwrap();
        std::fs::write(
            output.join("longi-credit-readable.html"),
            crate::pdf::render_html(&markdown),
        )
        .unwrap();
        std::fs::write(
            output.join("longi-credit-readable.pdf"),
            crate::pdf::markdown_to_pdf(&markdown).unwrap(),
        )
        .unwrap();
        std::fs::write(
            output.join("render-result.json"),
            serde_json::to_vec_pretty(&result).unwrap(),
        )
        .unwrap();
        assert!(markdown.contains("参考文献"));
        assert!(markdown.matches("data:image/svg+xml,").count() >= 3);
        println!("Rendered isolated report with {} bytes", markdown.len());
    }

    #[tokio::test]
    async fn calculation_references_select_segment_scope_without_mixing_inputs() {
        let (state, id) = setup();
        freeze_legacy_delivery(&state, &id);
        let text = "组件及电池收入 1000.00 元；硅片及硅棒收入 200.00 元";
        let material = materials::upload(
            &state.db,
            &state.blobs,
            &id.task_id,
            "user_test",
            "分部收入.txt",
            Some("text/plain"),
            text.as_bytes(),
            None,
            Some("https://pdf.dfcfw.com/test.pdf"),
            Some("annual-report"),
        )
        .unwrap();
        let eid = materials::ensure_evidence(
            &state.db,
            &state.blobs,
            &id.task_id,
            material["materialVersionId"].as_str().unwrap(),
            text,
        )
        .unwrap();
        let claims = json!([
            {"metric":"operations.segment.revenue","value":1000.0,"unit":"cny","entity":"测试企业","period":"2025","scope":"组件及电池","evidenceId":eid,"quote":text},
            {"metric":"operations.segment.revenue","value":200.0,"unit":"cny","entity":"测试企业","period":"2025","scope":"硅片及硅棒","evidenceId":eid,"quote":text}
        ]);
        let finding = commit_finding(
            &state,
            &id,
            &json!({
                "key":"segment-source", "statement":"年报分部收入原值", "claims":claims,
                "evidenceRefs":[eid], "citations":[]
            }),
            None,
            false,
        )
        .unwrap();
        assert_eq!(finding["state"], "CONFIRMED");
        let mut args = json!({
            "key":"segment-price-stress", "statement":"分部售价压力测算",
            "ruleId":"K-CALC-SENS-PRICE-PROFIT", "inputs":{
                "R":{"findingId":finding["findingId"],"metric":"operations.segment.revenue","period":"2025"},
                "S":{"metric":"sensitivity.assumptions.price_change","value":-0.1,"unit":"ratio","entity":"测试企业","period":"2025","scope":"组件及电池",
                    "assumption":{"rationale":"售价下降一成","limitations":"销量和成本固定的压力假设"}}
            }
        });
        assert!(tool_calculate(&state, &id, &args)
            .unwrap_err()
            .to_string()
            .contains("冲突"));
        args["inputs"]["R"]["scope"] = json!("不存在的分部");
        assert!(tool_calculate(&state, &id, &args)
            .unwrap_err()
            .to_string()
            .contains("未核实"));
        for (scope, expected) in [("组件及电池", -100.0), ("硅片及硅棒", -20.0)] {
            args["inputs"]["R"]["scope"] = json!(scope);
            args["inputs"]["S"]["scope"] = json!(scope);
            args["key"] = json!(format!("price-{scope}"));
            let result = tool_calculate(&state, &id, &args).unwrap();
            assert_eq!(result["claim"]["value"], expected);
            assert_eq!(result["claim"]["scope"], scope);
        }
        args["inputs"]["R"]["scope"] = json!("组件及电池");
        assert!(tool_calculate(&state, &id, &args)
            .unwrap_err()
            .to_string()
            .contains("scope"));
    }

    #[tokio::test]
    async fn calculation_tool_checks_sources_and_references_and_report_recomputes() {
        let (state, main_id) = setup();
        let id = ExecIdentity {role:"financial-analyst".into(),..main_id.clone()};
        freeze_legacy_delivery(&state, &id);
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        assert!(effective.roles["financial-analyst"]
            .tools
            .contains(&"af.calculate".to_string()));
        state.db.write(|tx| {tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_calc','financial-analyst','ACTIVE','RUNNING','PRESENT',1,?,?,?)",params![id.execution_id,id.task_id,serde_json::to_string(&effective.roles["financial-analyst"].tools)?,now(),now()])?;Ok(())}).unwrap();
        let formula = handle_tool(
            &state,
            id.clone(),
            "af.knowledge_read",
            json!({"id":"K-CALC-FIN-FCF"}),
            "read-formula",
        )
        .await
        .unwrap();
        assert_eq!(formula["rule"]["params"]["inputUnits"]["CFO"], "cny");
        let input = |name: &str, text: &str, metric: &str, value: f64| {
            let material = materials::upload(
                &state.db,
                &state.blobs,
                &id.task_id,
                "user_test",
                name,
                Some("text/plain"),
                text.as_bytes(),
                None,
                Some("https://pdf.dfcfw.com/test.pdf"),
                Some("annual-report"),
            )
            .unwrap();
            let eid = materials::ensure_evidence(
                &state.db,
                &state.blobs,
                &id.task_id,
                material["materialVersionId"].as_str().unwrap(),
                text,
            )
            .unwrap();
            json!({"metric":metric,"value":value,"unit":"cny","entity":"测试企业","period":"2025","scope":"合并","evidenceId":eid,"quote":text})
        };
        let a = input(
            "合并资产页.txt",
            "合并资产总计 1000.00 元",
            "financials.balance.total_assets",
            1000.0,
        );
        let l = input(
            "合并负债页.txt",
            "合并负债合计 100.00 元",
            "financials.balance.total_liabilities",
            100.0,
        );
        let args = json!({"key":"fin-calculated-debt","title":"跨页负债率","statement":"按不同原文页的合并资产和负债计算","ruleId":"K-RULE-MET-DEBT","inputs":{"TA":a,"TL":l}});
        let result = handle_tool(
            &state,
            id.clone(),
            "af.calculate",
            args.clone(),
            "calculate-debt",
        )
        .await
        .unwrap();
        assert_eq!(result["state"], "CONFIRMED");
        assert_eq!(result["claim"]["value"], 0.1);
        assert_eq!(
            result["claim"]["derivation"]["evidenceIds"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(
            result["claim"]["derivation"]["inputs"].is_null(),
            "tool summaries do not repeat full provenance"
        );
        assert!(result["verdicts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["verdict"] != "not_applicable"));
        let detail=tool_context_read(&state,&id,&json!({"findingId":result["findingId"],"claimSelector":"financials.asset_liability_ratio.latest@2025"})).unwrap();
        assert_eq!(detail["inputs"]["TL"]["value"], 100.0);
        assert_eq!(detail["inputs"]["TA"]["value"], 1000.0);
        let raw=tool_context_read(&state,&id,&json!({"findingId":result["findingId"],"claimSelector":"financials.asset_liability_ratio.latest@2025","inputPath":["TL"]})).unwrap();
        assert_eq!(raw["claim"]["quote"], "合并负债合计 100.00 元");
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![result["findingId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let original: Vec<Value> = serde_json::from_str(&stored).unwrap();
        assert_eq!(crate::calculation::evidence_ids(&original[2]).len(), 2);
        let mut bad = args.clone();
        bad["key"] = json!("bad-number");
        bad["inputs"]["TL"]["value"] = json!(999.0);
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("数值与原文"));
        bad["inputs"]["TL"]["value"] = json!(100.0);
        bad["inputs"]["TL"]["scope"] = json!("母公司");
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("scope"));
        bad["inputs"]["TL"] = json!({"findingId":"other-task-finding","metric":"financials.balance.total_liabilities"});
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("不是本任务"));
        bad["inputs"]["TL"] = l.clone();
        bad["inputs"]["TL"]["derivation"] = json!({"ruleId":"fake"});
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("不能自填"));
        let mut referenced = args.clone();
        referenced["key"] = json!("fin-referenced-debt");
        referenced["inputs"]["TL"] = json!({"findingId":result["findingId"],"metric":"financials.balance.total_liabilities","period":"2025"});
        assert_eq!(
            tool_calculate(&state, &id, &referenced).unwrap()["state"],
            "CONFIRMED"
        );
        let revenue = input(
            "分部收入.txt",
            "测试产品分部收入 1000.00 元",
            "operations.segment.revenue",
            1000.0,
        );
        let scenario = json!({"key":"scenario-price", "title":"售价压力假设", "statement":"销量及成本固定的税前压力，不是预测", "ruleId":"K-CALC-SENS-PRICE-PROFIT",
            "inputs":{"R":revenue,"S":{"metric":"sensitivity.assumptions.price_change","value":-0.1,"unit":"ratio","entity":"测试企业","period":"2025","scope":"合并",
                "assumption":{"rationale":"检验售价下降一成的资金承压方向","limitations":"仅为Agent提出的独立压力假设，销量和成本固定，未经用户批准"}}}});
        let simulated = handle_tool(
            &state,
            id.clone(),
            "af.calculate",
            scenario.clone(),
            "scenario-assumption",
        )
        .await
        .unwrap();
        assert_eq!(simulated["state"], "CONFIRMED");
        assert_eq!(simulated["claim"]["value"], -100.0);
        let chain=tool_context_read(&state,&id,&json!({"findingId":simulated["findingId"],"claimSelector":simulated["claim"]["metric"],"inputPath":["S"]})).unwrap();
        let eid = chain["claim"]["evidenceId"].as_str().unwrap();
        let source=state.db.read(|c|get_json(c,"SELECT e.authority,av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=?",params![eid])).unwrap().unwrap();
        assert_eq!(source["authority"], "C");
        let meta: Value = serde_json::from_str(source["meta"].as_str().unwrap()).unwrap();
        assert_eq!(meta["scenarioAssumption"]["approvedByUser"], false);
        assert_eq!(meta["uploadedByActor"]["type"], "agent");
        let mut permissive = crate::source::AuthorityPolicy::default();
        permissive.material_default = "A".into();
        let mut registered = meta.clone();
        registered["authority"] = json!("A");
        assert_eq!(
            crate::source::authority_with(&permissive, "material", &registered, "情景假设"),
            "C",
            "proposed assumptions cannot be promoted by the material policy or registration"
        );
        let mut invented = chain["claim"].clone();
        invented["metric"] = json!("financials.balance.total_assets");
        assert!(verify_claim_sources(
            &state,
            &id.task_id,
            &invented,
            &effective.rules,
            &mut std::collections::HashMap::new(),
            0
        )
        .unwrap_err()
        .to_string()
        .contains("不能改作历史事实"));
        let mut invalid = scenario.clone();
        invalid["inputs"]["R"] = invalid["inputs"]["S"].clone();
        invalid["inputs"]["R"]["metric"] = json!("operations.segment.revenue");
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("财务原值必须取证"));
        let mut invalid = scenario.clone();
        invalid["inputs"]["S"]["evidenceId"] = revenue["evidenceId"].clone();
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("不能借用年报"));
        let mut report = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        report["sections"][3]["findingIds"] = json!([result["findingId"]]);
        report["sections"][3]["body"] = json!(format!(
            "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest@2025}}}}。",
            report["sections"][3]["body"].as_str().unwrap()
        ));
        let rendered = tool_report_render(&state, &main_id, &report).unwrap();
        let markdown = String::from_utf8(
            state
                .blobs
                .read(rendered["digest"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert!(markdown.contains("合并资产页"));
        assert!(markdown.contains("合并负债页"));
        // Even a storage-level alteration must be caught at report time.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE findings SET claims=json_set(claims,'$[2].value',0.9) WHERE id=?",
                    params![result["findingId"].as_str().unwrap()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(tool_report_render(&state, &main_id, &report)
            .unwrap_err()
            .to_string()
            .contains("复算不一致"));
    }

    /// External annual-report acceptance. Uses a fresh temporary database, the
    /// production upload/calculation/finding/report paths, and no live task.
    #[test]
    #[ignore = "requires AF_CREDIT_CALC_INPUT and AF_CREDIT_CALC_OUT"]
    fn export_credit_calculation_validation() {
        let input: Value = serde_json::from_str(
            &std::fs::read_to_string(std::env::var("AF_CREDIT_CALC_INPUT").unwrap()).unwrap(),
        )
        .unwrap();
        let out = std::path::PathBuf::from(std::env::var("AF_CREDIT_CALC_OUT").unwrap());
        std::fs::create_dir_all(&out).unwrap();
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        let mut sources = std::collections::BTreeMap::new();
        for source in input["sources"].as_array().unwrap() {
            let bytes = std::fs::read(source["path"].as_str().unwrap()).unwrap();
            let result = materials::upload(
                &state.db,
                &state.blobs,
                &id.task_id,
                "user_test",
                source["name"].as_str().unwrap(),
                Some("text/plain"),
                &bytes,
                None,
                source["url"].as_str(),
                Some("annual-report-extracted-text"),
            )
            .unwrap();
            sources.insert(source["id"].as_str().unwrap().to_string(), result);
        }
        let mut results = std::collections::BTreeMap::<String, Value>::new();
        let mut cache = std::collections::HashMap::new();
        for operation in input["operations"].as_array().unwrap() {
            let key = operation["key"].as_str().unwrap();
            let mut args = operation.clone();
            let raw_claims = if operation["ruleId"].is_string() {
                args["inputs"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .collect::<Vec<_>>()
            } else {
                args["claims"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .collect::<Vec<_>>()
            };
            let mut refs = Vec::new();
            for claim in raw_claims {
                if let Some(key) = claim["findingKey"].as_str().map(str::to_string) {
                    claim["findingId"] = results[&key]["findingId"].clone();
                    claim.as_object_mut().unwrap().remove("findingKey");
                    continue;
                }
                let source = &sources[claim["source"].as_str().unwrap()];
                let version = source["materialVersionId"].as_str().unwrap();
                let quote = claim["quote"].as_str().unwrap().to_string();
                let needle = quote.lines().find(|l| !l.trim().is_empty()).unwrap();
                let eid = materials::ensure_evidence(
                    &state.db,
                    &state.blobs,
                    &id.task_id,
                    version,
                    needle,
                )
                .unwrap();
                claim["evidenceId"] = json!(eid);
                claim.as_object_mut().unwrap().remove("source");
                if let Some(page) = claim["page"].as_u64() {
                    state.db.write(|tx|{tx.tx.execute("UPDATE evidence SET locator=json_set(locator,'$.page',?) WHERE id=?",params![page as i64,eid])?;Ok(())}).unwrap();
                }
                verify_claim_sources(&state, &id.task_id, claim, &effective.rules, &mut cache, 0)
                    .unwrap_or_else(|e| panic!("input {key}: {e}"));
                refs.push(eid);
            }
            for source_ref in operation["evidenceSources"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let source = &sources[source_ref["source"].as_str().unwrap()];
                let version = source["materialVersionId"].as_str().unwrap();
                let quote = source_ref["quote"].as_str().unwrap();
                let eid = materials::ensure_evidence(
                    &state.db,
                    &state.blobs,
                    &id.task_id,
                    version,
                    quote,
                )
                .unwrap();
                refs.push(eid);
            }
            let result = if operation["ruleId"].is_string() {
                tool_calculate(&state, &id, &args)
            } else {
                args["evidenceRefs"] = json!(refs);
                tool_finding_commit(&state, &id, &args)
            }
            .unwrap_or_else(|e| panic!("operation {key}: {e}"));
            assert_eq!(result["state"], "CONFIRMED", "{key}: {result}");
            results.insert(key.into(), result);
        }
        let compact_results: std::collections::BTreeMap<_, _> = results
            .iter()
            .map(|(key, result)| {
                let mut result = result.clone();
                if let Some(verdicts) = result["verdicts"].as_array_mut() {
                    verdicts.retain(|v| v["verdict"] != "not_applicable");
                }
                (key.clone(), result)
            })
            .collect();
        std::fs::write(
            out.join("calculation-results.json"),
            serde_json::to_vec_pretty(&compact_results).unwrap(),
        )
        .unwrap();
        let mut report = input["report"].clone();
        let title = report["title"].clone();
        for section in report["sections"].as_array_mut().unwrap() {
            let keys = section["findingKeys"].as_array().unwrap();
            section["findingIds"] = json!(keys
                .iter()
                .map(|key| results[key.as_str().unwrap()]["findingId"].clone())
                .collect::<Vec<_>>());
            section.as_object_mut().unwrap().remove("findingKeys");
            for a in section["assessments"].as_array_mut().into_iter().flatten() {
                if let Some(keys) = a["findingKeys"].as_array() {
                    a["findingIds"] = json!(keys
                        .iter()
                        .map(|key| results[key.as_str().unwrap()]["findingId"].clone())
                        .collect::<Vec<_>>());
                }
                a.as_object_mut().unwrap().remove("findingKeys");
            }
            let saved = tool_report_render(
                &state,
                &id,
                &json!({"title":title,"draft":true,"sections":[section]}),
            )
            .unwrap();
            assert_eq!(saved["status"], "DRAFT_SAVED");
        }
        let result = tool_report_render(
            &state,
            &id,
            &json!({"title":report["title"],"useDraft":true,"sections":[]}),
        )
        .unwrap();
        let md = String::from_utf8(
            state
                .blobs
                .read(result["digest"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        for source in input["sources"].as_array().unwrap() {
            if let Some(url) = source["url"]
                .as_str()
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
            {
                assert!(
                    md.contains(&url.replace(')', "%29").replace(' ', "%20")),
                    "bibliography lost original source URL: {url}"
                );
            }
        }
        std::fs::write(out.join("longi-credit-recalculated.md"), &md).unwrap();
        std::fs::write(
            out.join("longi-credit-recalculated.html"),
            crate::pdf::render_html(&md),
        )
        .unwrap();
        std::fs::write(
            out.join("longi-credit-recalculated.pdf"),
            crate::pdf::markdown_to_pdf(&md).unwrap(),
        )
        .unwrap();
        std::fs::write(
            out.join("render-result.json"),
            serde_json::to_vec_pretty(&result).unwrap(),
        )
        .unwrap();
        let meta: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT meta FROM artifact_versions WHERE id=?",
                    params![result["artifactVersionId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let meta: Value = serde_json::from_str(&meta).unwrap();
        std::fs::write(
            out.join("assurance.json"),
            serde_json::to_vec_pretty(&meta["assurance"]).unwrap(),
        )
        .unwrap();
        assert_eq!(
            crate::scenario::digest_text(&meta["assurance"].to_string()),
            meta["assuranceDigest"]
        );
        std::fs::write(
            out.join("render-input.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        println!(
            "{} verified operations, report {} bytes",
            results.len(),
            md.len()
        );
    }

    #[test]
    fn frozen_limit_parameters_are_explicit_traceable_and_never_financial_facts() {
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        let rule = effective
            .rules
            .iter()
            .find(|r| r.id == "K-CALC-PV-LIMIT")
            .unwrap();
        let mut inputs = serde_json::Map::new();
        for (variable, value, label) in [
            ("L0", 100.0, "负债合计"),
            ("EQU", 900.0, "所有者权益合计"),
            ("NA", 800.0, "有效净资产"),
        ] {
            let text = format!("合并口径2025年{label} {value:.2} 元");
            let material = materials::upload(
                &state.db,
                &state.blobs,
                &id.task_id,
                "user_test",
                &format!("{label}.txt"),
                Some("text/plain"),
                text.as_bytes(),
                None,
                None,
                None,
            )
            .unwrap();
            let eid = materials::ensure_evidence(
                &state.db,
                &state.blobs,
                &id.task_id,
                material["materialVersionId"].as_str().unwrap(),
                &text,
            )
            .unwrap();
            inputs.insert(variable.into(),json!({"metric":rule.inputs[variable].metric,"value":value,"unit":"cny",
                "entity":"合成测试企业","period":"2025","scope":"合并","evidenceId":eid,"quote":text}));
        }
        for variable in ["Dm", "Di"] {
            inputs.insert(variable.into(),json!({"metric":rule.inputs[variable].metric,"unit":"ratio",
                "entity":"合成测试企业","period":"2025","scope":"合并",
                "parameter":{"choice":"manufacturing_large_medium","rationale":"合成验收样本明确设为大中制造业，非真实公司事实"}}));
        }
        for variable in ["C", "M"] {
            inputs.insert(variable.into(),json!({"metric":rule.inputs[variable].metric,"value":1,"unit":"factor",
                "entity":"合成测试企业","period":"2025","scope":"合并",
                "assumption":{"rationale":"明确选择中性、不调整的理论情景基线","limitations":"仅用于理论额度，不代表银行已确认系数或批准额度"}}));
        }
        let args = json!({"key":"synthetic-theoretical-limit","title":"合成测试理论测算","statement":"仅验证参数谱系，不构成真实授信报告","ruleId":rule.id,"inputs":inputs});
        let count = || {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT count(*) FROM artifact_versions WHERE task_id=?",
                        params![id.task_id],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap()
        };
        let before = count();
        let mut invalid = args.clone();
        invalid["inputs"]["Di"]["parameter"]["choice"] = json!("manufacturing_small_micro");
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("相同分类"));
        invalid = args.clone();
        invalid["inputs"]["Dm"]["value"] = json!(0.9);
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("不能覆盖"));
        invalid = args.clone();
        invalid["inputs"]["C"]["value"] = json!(2);
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("允许范围"));
        invalid = args.clone();
        invalid["inputs"]["L0"]["value"] = json!(999);
        assert!(tool_calculate(&state, &id, &invalid).is_err());
        invalid = args.clone();
        invalid["inputs"]["Dm"]["metric"] = json!("financials.balance.total_assets");
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("不能替代公司财务原值"));
        assert_eq!(
            count(),
            before,
            "invalid requests must not create analytical materials"
        );
        let result = tool_calculate(&state, &id, &args).unwrap();
        assert_eq!(result["state"], "CONFIRMED");
        let expected =
            ((0.18591813011230299 / (1.0 - 0.18591813011230299) - 100.0 / 900.0) * 800.0 + 100.0)
                * 0.28868986744047098;
        assert!((result["claim"]["value"].as_f64().unwrap() - expected).abs() < 1e-10);
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![result["findingId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let claims: Vec<Value> = serde_json::from_str(&stored).unwrap();
        let computed = claims.last().unwrap();
        verify_claim_sources(
            &state,
            &id.task_id,
            computed,
            &effective.rules,
            &mut HashMap::new(),
            0,
        )
        .unwrap();
        let mut mixed: std::collections::BTreeMap<String, Value> =
            serde_json::from_value(computed["derivation"]["inputs"].clone()).unwrap();
        mixed
            .get_mut("Di")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("evidenceId");
        assert!(calculation_inputs::verify_selection_groups(
            &state,
            &id.task_id,
            rule,
            &mixed,
            &Default::default()
        )
        .unwrap_err()
        .to_string()
        .contains("不能混用"));
        let dm = &computed["derivation"]["inputs"]["Dm"];
        let row=state.db.read(|c|get_json(c,"SELECT e.authority,av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=?",params![dm["evidenceId"].as_str().unwrap()])).unwrap().unwrap();
        let meta: Value = serde_json::from_str(row["meta"].as_str().unwrap()).unwrap();
        assert_eq!(row["authority"], "C");
        assert_eq!(
            meta["calculationParameter"]["knowledgeId"],
            "K-PV-REF-LIMIT"
        );
        assert_eq!(
            meta["calculationParameter"]["institutionallyApproved"],
            false
        );
        assert_eq!(meta["calculationParameter"]["purpose"], "theoretical");
        let mut policy = crate::source::AuthorityPolicy::default();
        policy.material_default = "A".into();
        let mut registered = meta.clone();
        registered["authority"] = json!("A");
        assert_eq!(
            crate::source::authority_with(&policy, "material", &registered, "参数"),
            "C"
        );
        let mut tampered = dm.clone();
        tampered["metric"] = json!("financials.balance.total_assets");
        assert!(verify_claim_sources(
            &state,
            &id.task_id,
            &tampered,
            &effective.rules,
            &mut HashMap::new(),
            0
        )
        .unwrap_err()
        .to_string()
        .contains("不能改作公司事实"));
        // An old task keeps its original contract. New package declarations do
        // not grant that task hidden parameter permissions.
        let mut legacy = (*effective).clone();
        legacy
            .rules
            .iter_mut()
            .find(|r| r.id == rule.id)
            .unwrap()
            .params
            .remove("inputSources");
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET effective_config=? WHERE id=?",
                    params![serde_json::to_string(&legacy)?, id.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let mut old_args = args.clone();
        old_args["key"] = json!("legacy-limit");
        assert!(tool_calculate(&state, &id, &old_args)
            .unwrap_err()
            .to_string()
            .contains("冻结公式"));
        assert!(verify_claim_sources(
            &state,
            &id.task_id,
            computed,
            &legacy.rules,
            &mut HashMap::new(),
            0
        )
        .is_err());
    }

    #[test]
    fn staged_assessment_feedback_and_chapter_paging_use_frozen_obligations() {
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        let required: Vec<_> = effective
            .delivery
            .obligations
            .iter()
            .filter(|o| o.section == "risk" && o.metrics.is_empty())
            .collect();
        assert!(required.len() > 6, "exercise bounded feedback");
        let staged = tool_report_render(
            &state,
            &id,
            &json!({"stage":true,
            "sections":[{"key":"risk","body":"已保存的分析不应因补评估而丢失"}]}),
        )
        .unwrap();
        let progress = &staged["sections"][0]["assessmentProgress"];
        assert_eq!(progress["missingQualitativeCount"], required.len());
        assert_eq!(progress["missingQualitative"].as_array().unwrap().len(), 6);
        assert_eq!(progress["validated"], false);
        let first = tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"risk","limit":1}),
        )
        .unwrap();
        assert_eq!(first["items"][0]["section"], "risk");
        assert_eq!(first["nextOffset"], 1);
        let second = tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"risk","offset":1,"limit":1}),
        )
        .unwrap();
        assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
        assert_eq!(
            first["total"],
            effective
                .delivery
                .obligations
                .iter()
                .filter(|o| o.section == "risk")
                .count()
        );
        let owner = first["items"][0]["owner"].as_str().unwrap();
        let filtered = tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"risk","role":owner}),
        )
        .unwrap();
        assert!(filtered["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["section"] == "risk" && o["owner"] == owner));
        assert!(tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"nonexistent"})
        )
        .is_err());
        let patch = json!({"stage":true,"sections":[{"key":"risk","assessments":[{"obligationId":required[0].id,"status":"supported"}]}]});
        let saved = tool_report_render(&state, &id, &patch).unwrap();
        assert_eq!(
            saved["sections"][0]["assessmentProgress"]["qualitativeSubmitted"],
            1
        );
        assert_eq!(
            saved["sections"][0]["assessmentProgress"]["missingQualitativeCount"],
            required.len() - 1
        );
        let repeat = tool_report_render(&state, &id, &patch).unwrap();
        assert_eq!(
            repeat["sections"][0]["assessmentProgress"]["qualitativeSubmitted"],
            1
        );
        let draft = tool_context_read(
            &state,
            &id,
            &json!({"section":"report_drafts","reportSection":"risk"}),
        )
        .unwrap();
        let section: Value = serde_json::from_str(draft["content"].as_str().unwrap()).unwrap();
        assert_eq!(section["body"], "已保存的分析不应因补评估而丢失");
        let assessment = crate::assurance::assess(&effective, &[], &[section], true);
        assert_eq!(
            assessment["canPublish"], false,
            "submission is never business approval"
        );
    }

    #[test]
    fn partial_report_fragments_preserve_depth_without_bypassing_publication() {
        let (state, id) = setup();
        let first = json!({"title":"分批报告","stage":true,"sections":[{"key":"subject","body":"### 客户概要\n已写第一段。","assessments":[{"obligationId":"OB-SUBJECT","status":"gap","reason":"第一批待补证"}]}]});
        assert_eq!(
            tool_report_render(&state, &id, &first).unwrap()["status"],
            "FRAGMENTS_STAGED"
        );
        let config = (*state.config).clone();
        drop(state);
        let state = AppState::new(config).unwrap();
        let second = json!({"title":"分批报告","stage":true,"sections":[{"key":"subject","appendBody":"### 股权治理\n第二段保留，不重写第一段。","assessments":[{"obligationId":"OB-SUBJECT","status":"gap","reason":"第二批具体补证要求"}]}]});
        assert_eq!(
            tool_report_render(&state, &id, &second).unwrap()["sections"][0]["assessments"],
            1
        );
        let saved = tool_context_read(
            &state,
            &id,
            &json!({"section":"report_drafts","reportSection":"subject"}),
        )
        .unwrap();
        let content: Value = serde_json::from_str(saved["content"].as_str().unwrap()).unwrap();
        assert!(content["body"].as_str().unwrap().contains("第一段"));
        assert!(content["body"].as_str().unwrap().contains("第二段"));
        assert_eq!(content["assessments"][0]["reason"], "第二批具体补证要求");
        assert!(tool_report_render(
            &state,
            &id,
            &json!({"title":"不可发布","useDraft":true,"sections":[]})
        )
        .is_err());
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT count(*) FROM artifacts WHERE kind='report'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 0);
        assert!(tool_report_render(&state,&id,&json!({"stage":true,"sections":[{"key":"subject","assessments":[{"obligationId":"OB-NOT-DEFINED"}]}]})).is_err());
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET requirement_version=2 WHERE id=?",
                    params![id.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            tool_context_read(&state, &id, &json!({"section":"report_drafts"})).unwrap()
                ["sections"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn report_drafts_survive_restart_and_publish_only_complete_current_requirements() {
        let (state, identity) = setup();
        freeze_legacy_delivery(&state, &identity);
        let mut first = render_args(&["subject"]);
        first["draft"] = json!(true);
        let saved = tool_report_render(&state, &identity, &first).unwrap();
        assert_eq!(saved["status"], "DRAFT_SAVED");
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT count(*) FROM artifacts WHERE kind='report'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 0, "saving a chapter must not publish a report");
        let config = (*state.config).clone();
        drop(state);
        let state = AppState::new(config).unwrap();
        let final_args = json!({"title":"完整报告", "useDraft":true, "sections":[]});
        assert!(tool_report_render(&state, &identity, &final_args)
            .unwrap_err()
            .to_string()
            .contains("必答章节"));
        let mut rest = render_args(&[
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        rest["draft"] = json!(true);
        tool_report_render(&state, &identity, &rest).unwrap();
        // A requirement change cannot silently pick up chapters from the old request.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET requirement_version=2 WHERE id=?",
                    params![identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(tool_report_render(&state, &identity, &final_args)
            .unwrap_err()
            .to_string()
            .contains("sections required"));
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET requirement_version=1 WHERE id=?",
                    params![identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let result = tool_report_render(&state, &identity, &final_args).unwrap();
        assert_eq!(result["version"], 1);
        let remaining: i64 = state.db.read(|c| c.query_row("SELECT count(*) FROM report_section_drafts WHERE task_id=? AND requirement_version=1",params![identity.task_id],|r|r.get(0))).unwrap();
        assert_eq!(
            remaining, 0,
            "published drafts must not leak into the next report"
        );
    }

    #[test]
    fn report_body_numbers_must_come_from_claims() {
        let (state, identity) = setup();
        freeze_legacy_delivery(&state, &identity);
        commit_finding(
            &state,
            &identity,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();

        // A bare number in the narrative is rejected.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!(format!(
            "{}\n资产负债率达到 90%，风险很大。",
            args["sections"][3]["body"].as_str().unwrap()
        ));
        let error = tool_report_render(&state, &identity, &args).unwrap_err();
        assert!(error.to_string().contains("未经核实的数字"), "{error}");

        // Punctuation right after a number must not be read as a literal.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!(format!(
            "{}\n详见附件第 3 节.\n第二句话。",
            args["sections"][3]["body"].as_str().unwrap()
        ));
        args["allowedLiterals"] = json!(["3"]);
        tool_report_render(&state, &identity, &args).expect("a trailing dot is not a number");

        // A placeholder is substituted with the server-held value.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!(format!(
            "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}，低于底线。",
            args["sections"][3]["body"].as_str().unwrap()
        ));
        args["allowedLiterals"] = json!(["70"]);
        let response = tool_report_render(&state, &identity, &args).unwrap();
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT blob_digest FROM artifact_versions WHERE id=?",
                    params![response["artifactVersionId"].as_str().unwrap()],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
        assert!(markdown.contains("10% [1]"), "{markdown}");

        // A placeholder for a metric that is not verified in this section fails.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!("额度 {{claim:credit_limit_calculation.amount}}");
        let error = tool_report_render(&state, &identity, &args).unwrap_err();
        assert!(error.to_string().contains("未核实"), "{error}");
    }

    #[test]
    fn missing_required_inputs_mark_the_finding_unverified() {
        let (state, identity) = setup();
        let args = json!({
            "key": "gate-limit",
            "title": "授信额度",
            "statement": "额度测算",
            "evidenceRefs": ["ev_gate"],
            "claims": [{
                "metric": "credit_limit_calculation.L0_total_liabilities",
                "value": 100.0,
                "unit": "cny",
                "evidenceId": "ev_gate"
            }]
        });
        let response = commit_finding(&state, &identity, &args, None, false).unwrap();
        assert_eq!(response["state"], "UNVERIFIED", "{response}");
    }

    fn add_web_evidence(state: &AppState, task_id: &str, url: &str, text: &str) -> String {
        let (digest, size) = state.blobs.put_text(text).unwrap();
        let now = now();
        let version_id = new_id("artv");
        let artifact_id = new_id("art");
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'web_source', ?,1,?)",
                    params![artifact_id, task_id, url, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                     VALUES (?,?,?,1,'web_source',?,?, 'text/plain', ?,NULL,NULL,?,?)",
                    params![
                        version_id,
                        artifact_id,
                        task_id,
                        url,
                        digest,
                        size as i64,
                        json!({ "url": url }).to_string(),
                        now
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        crate::materials::ensure_evidence(
            &state.db,
            &state.blobs,
            task_id,
            &version_id,
            "全国光伏发电利用率95%",
        )
        .unwrap()
    }

    #[test]
    fn web_sources_are_classified_without_a_human() {
        let (state, identity) = setup();
        let official = add_web_evidence(
            &state,
            &identity.task_id,
            "http://www.nea.gov.cn/2026-01/20/c_1310780000.htm",
            "全国光伏发电利用率95%，弃光率约5%。",
        );
        let media = add_web_evidence(
            &state,
            &identity.task_id,
            "https://finance.sina.com.cn/stock/601012.html",
            "机构称全国光伏发电利用率95%，弃光率约5%。",
        );

        let args = |ev: &str| {
            json!({
                "key": format!("industry-{ev}"),
                "title": "行业数据",
                "statement": "全国光伏发电利用率 95%",
                "evidenceRefs": [ev],
                "claims": [{
                    "metric": "industry.metrics.national_pv_curtailment_rate",
                    "value": 5.0,
                    "unit": "percent",
                    "period": "2025",
                    "evidenceId": ev
                }]
            })
        };
        let official_resp =
            commit_finding(&state, &identity, &args(&official), None, false).unwrap();
        let official_verdicts = official_resp["verdicts"].as_array().unwrap();
        assert_eq!(
            official_verdicts
                .iter()
                .find(|v| v["ruleId"] == "K-ASSERT-EVD-INDUSTRY-A")
                .map(|v| v["verdict"].as_str().unwrap_or(""))
                .unwrap_or(""),
            "pass",
            "{official_resp}"
        );
        // Every rule evaluation must be addressable from the audit trail.
        let rule_events: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='rule.evaluated'",
                    params![identity.task_id],
                    |row| row.get(0),
                )
                .optional()
                .map(|v| v.unwrap_or(0))
            })
            .unwrap();
        assert!(
            rule_events >= official_verdicts.len() as i64,
            "rule.evaluated events missing: {rule_events} vs {}",
            official_verdicts.len()
        );

        let media_identity = ExecIdentity {
            execution_id: "exec_media".into(),
            ..identity.clone()
        };
        let media_resp =
            commit_finding(&state, &media_identity, &args(&media), None, false).unwrap();
        let media_verdicts = media_resp["verdicts"].as_array().unwrap();
        assert_eq!(
            media_verdicts
                .iter()
                .find(|v| v["ruleId"] == "K-ASSERT-EVD-INDUSTRY-A")
                .map(|v| v["verdict"].as_str().unwrap_or(""))
                .unwrap_or(""),
            "fail",
            "{media_resp}"
        );
    }

    #[test]
    fn uploaded_material_is_classified_from_declared_provenance() {
        let (state, identity) = setup();
        let bytes = "隆基绿能 2025 年年度报告：全国光伏发电利用率95%".as_bytes();
        let material = crate::materials::upload(
            &state.db,
            &state.blobs,
            &identity.task_id,
            "user_test",
            "隆基绿能2025年年度报告摘要.txt",
            Some("text/plain"),
            bytes,
            None,
            Some("https://static.sse.com.cn/disclosure/listedinfo/announcement/x.pdf"),
            Some("年度报告"),
        )
        .unwrap();
        let version_id = material["materialVersionId"].as_str().unwrap();
        let evidence_id = crate::materials::ensure_evidence(
            &state.db,
            &state.blobs,
            &identity.task_id,
            version_id,
            "全国光伏发电利用率95%",
        )
        .unwrap();
        let authority: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT authority FROM evidence WHERE id=?",
                    params![evidence_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            authority, "A",
            "origin URL on an exchange host upgrades the upload"
        );

        // Without provenance the same document stays a lead.
        let lead = crate::materials::upload(
            &state.db,
            &state.blobs,
            &identity.task_id,
            "user_test",
            "隆基绿能2025年年度报告摘要-副本.txt",
            Some("text/plain"),
            bytes,
            None,
            None,
            Some("年度报告"),
        )
        .unwrap();
        let lead_ev = crate::materials::ensure_evidence(
            &state.db,
            &state.blobs,
            &identity.task_id,
            lead["materialVersionId"].as_str().unwrap(),
            "全国光伏发电利用率95%",
        )
        .unwrap();
        let lead_authority: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT authority FROM evidence WHERE id=?",
                    params![lead_ev],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(lead_authority, "C");
    }

    #[test]
    fn context_index_pages_without_truncation() {
        let (state, identity) = setup();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_gate',NULL,'main','ACTIVE','IDLE','PRESENT',1,NULL,NULL,NULL,'[]','2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
                    params![identity.execution_id, identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        for i in 0..200 {
            let claims = json!([{ "metric": format!("m.{i}"), "value": i, "unit": "cny", "period": "2025", "evidenceId": "ev_gate" }]).to_string();
            let verdicts = json!([{ "ruleId": "K-RULE-FIN-INTEREST", "verdict": "fail", "severity": "error", "detail": "x", "businessMeaning": "y", "affects": [] }]).to_string();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO findings (id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,citations,verdicts,claims,evaluation_id,created_at)
                         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                        params![
                            format!("find_page_{i}"),
                            identity.task_id,
                            identity.execution_id,
                            Option::<String>::None,
                            format!("page-key-{i}"),
                            format!("结论 {i}"),
                            "一句话结论",
                            "CONFIRMED",
                            "[]",
                            "[]",
                            verdicts,
                            claims,
                            Option::<String>::None,
                            "2026-01-01T00:00:00.000Z",
                        ],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        let overview = tool_context_read(&state, &identity, &json!({})).unwrap();
        let page = &overview["findingsPage"];
        assert_eq!(page["total"], 200, "{page}");
        assert_eq!(page["returned"], 10, "overview shows a first page");
        assert_eq!(page["nextOffset"], 10);
        assert!(serde_json::to_string(&overview).unwrap().len() < 24_000);

        let selected =
            tool_context_read(&state, &identity, &json!({"claimSelector":"m.199@2025"})).unwrap();
        assert_eq!(selected["total"], 1);
        assert_eq!(selected["matches"][0]["findingId"], "find_page_199");
        assert!(
            selected.get("findings").is_none(),
            "targeted lookup must not return the full index"
        );
        assert_eq!(
            tool_context_read(&state, &identity, &json!({"claimSelector":"m.199@2024"})).unwrap()
                ["total"],
            0
        );
        assert!(tool_context_read(
            &state,
            &identity,
            &json!({"claimSelector":"m.199","inputPath":["X"]})
        )
        .is_err());
        state.db.write(|tx|{tx.tx.execute("UPDATE findings SET claims=json_set(claims,'$[0].metric','m.199') WHERE id='find_page_198'",[])?;Ok(())}).unwrap();
        let candidates = tool_context_read(
            &state,
            &identity,
            &json!({"claimSelector":"m.199@2025","limit":1}),
        )
        .unwrap();
        assert_eq!(candidates["total"], 2);
        assert_eq!(candidates["nextOffset"], 1);
        let next = tool_context_read(
            &state,
            &identity,
            &json!({"claimSelector":"m.199@2025","offset":1}),
        )
        .unwrap();
        assert_eq!(next["matches"][0]["findingId"], "find_page_199");
        let stage = |ids: Value, replace: bool| json!({"title":"修订绑定","stage":true,"sections":[{"key":"subject","findingIds":ids,"replaceFindingIds":replace}]});
        tool_report_render(&state, &identity, &stage(json!(["find_page_198"]), false)).unwrap();
        tool_report_render(&state, &identity, &stage(json!(["find_page_199"]), false)).unwrap();
        tool_report_render(&state, &identity, &stage(json!(["find_page_199"]), true)).unwrap();
        assert!(tool_report_render(
            &state,
            &identity,
            &stage(json!(["other-task-finding"]), true)
        )
        .is_err());
        let draft = tool_context_read(
            &state,
            &identity,
            &json!({"section":"report_drafts","reportSection":"subject"}),
        )
        .unwrap();
        let content: Value = serde_json::from_str(draft["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["findingIds"], json!(["find_page_199"]));
        assert_eq!(
            state
                .db
                .read(|c| c.query_row(
                    "SELECT count(*) FROM findings WHERE task_id=?",
                    params![identity.task_id],
                    |r| r.get::<_, i64>(0)
                ))
                .unwrap(),
            200,
            "replacing bindings must not alter historical findings"
        );

        // Walk every page: nothing may be lost and no page may exceed the budget.
        let mut offset = 0usize;
        let mut seen = 0usize;
        loop {
            let resp = tool_context_read(
                &state,
                &identity,
                &json!({ "section": "findings", "offset": offset, "limit": 50 }),
            )
            .unwrap();
            let items = resp["findings"].as_array().unwrap();
            assert!(!items.is_empty(), "empty page at offset {offset}");
            seen += items.len();
            assert!(
                serde_json::to_string(&resp).unwrap().len() < 24_000,
                "page at offset {offset} exceeds the budget"
            );
            match resp["findingsPage"]["nextOffset"].as_u64() {
                Some(next) => offset = next as usize,
                None => break,
            }
        }
        assert_eq!(seen, 200, "paging must cover every finding exactly once");

        // Role filter and single-finding detail stay available.
        let by_role = tool_context_read(
            &state,
            &identity,
            &json!({ "section": "findings", "role": "main", "limit": 5 }),
        )
        .unwrap();
        assert_eq!(by_role["findings"].as_array().unwrap().len(), 5);
        let detail = tool_context_read(&state, &identity, &json!({ "key": "page-key-7" })).unwrap();
        assert_eq!(detail["finding"]["claims"][0]["metric"], "m.7");
        assert_eq!(detail["finding"]["verdicts"][0]["verdict"], "fail");
    }

    #[test]
    fn extension_and_server_tool_contracts_match() {
        let source = std::fs::read_to_string(repo_root().join("rust/pi-extension/af-extension.ts"))
            .expect("read extension source");
        let mut registered = std::collections::BTreeSet::new();
        for line in source.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("define('") {
                if let Some(end) = rest.find('\'') {
                    registered.insert(rest[..end].to_string());
                }
            }
        }
        let platform: std::collections::BTreeSet<String> =
            crate::scenario::schema::default_main_tools()
                .into_iter()
                .chain(crate::scenario::schema::default_specialist_tools())
                .map(|tool| tool.replace('.', "_"))
                .collect();
        let missing: Vec<&String> = platform.difference(&registered).collect();
        assert!(
            missing.is_empty(),
            "Pi extension missing tools: {:?} (parsed={}, bytes={})",
            missing,
            registered.len(),
            source.len()
        );
        assert!(registered.contains("af_knowledge_read"));
        assert!(source.contains("claims: Type.Optional(Type.Array(ClaimSchema))"));
        assert!(source.contains("citations: Type.Optional(Type.Array(Type.String()))"));
    }
}

/// Phase two: task contracts, itemized submission and acceptance.
#[cfg(test)]
mod credit_build_tests {
    use super::*;
    include!("real/credit_build_tests.rs");
    include!("real/fallback_execution_tests.rs");
}

#[cfg(test)]
mod phase_two_tests {
    use super::*;

    include!("real/dispatch_tests.rs");
    include!("real/convergence_tests.rs");
    include!("real/execution_choice_tests.rs");
    include!("real/specialist_first_tests.rs");
    include!("real/w4_freeze_tests.rs");
    include!("real/w5_delivery_gate_tests.rs");
    include!("real/scoped_work_tests.rs");
    include!("real/semantic_review_tests.rs");
    include!("real/deletion_tests.rs");

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .to_path_buf()
    }

    fn setup(scenario: &str, task_id: &str) -> (AppState, ExecIdentity) {
        let data_dir =
            std::env::temp_dir().join(format!("af-phase2-{}", uuid::Uuid::new_v4().simple()));
        setup_in(&data_dir, scenario, task_id)
    }

    fn setup_in(
        data_dir: &std::path::Path,
        scenario: &str,
        task_id: &str,
    ) -> (AppState, ExecIdentity) {
        std::fs::create_dir_all(&data_dir).unwrap();
        let config_path = data_dir.join("af.yaml");
        std::fs::write(
            &config_path,
            format!(
                "projectId: af-phase2\ndataDir: {data}\nscenario:\n  dir: {scenario}\npolicies:\n  roleTools:\n    main: [af.plan, af.plan_update, af.delegate, af.review_result, af.deliver_self, af.report_render, af.finding_commit, af.knowledge_read]\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\npi:\n  mode: real\n  command: /bin/true\n",
                data = data_dir.display(),
                scenario = repo_root()
                    .join("scenarios")
                    .join(scenario)
                    .display()
            ),
        )
        .unwrap();
        let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
        let state = AppState::new(config).unwrap();
        let effective = state
            .scenarios
            .current_effective()
            .unwrap()
            .expect("active revision");
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at,kind,scenario_revision_id,effective_config,delivery_flow,delivery_flow_source)
                     VALUES (?,?,?,'user_test','ACTIVE',?,'scn_test',1,0,0,0,0,NULL,'{}',?,?, 'business', ?, ?, ?, ?)",
                    params![
                        task_id,
                        "phase two",
                        "phase two",
                        effective.scenario_id,
                        now(),
                        now(),
                        effective.revision_id,
                        serde_json::to_string(&*effective).unwrap(),
                        if effective.build_report.is_some() { "module" } else { "legacy" },
                        if effective.build_report.is_some() { "frozen_build" } else { "explicit_no_build" }
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        (
            state,
            ExecIdentity {
                task_id: task_id.to_string(),
                execution_id: "exec_main".into(),
                role: "main".into(),
                generation: 1,
            },
        )
    }

    fn node_standard(state: &AppState, task_id: &str, node: &str) -> String {
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT standard_digest FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![task_id, node, task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        digest
    }

    fn main_execution(state: &AppState, id: &ExecIdentity) {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id.execution_id, id.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
    }

    /// Test fixture only: a CONFIRMED finding with a evidence-backed metric.
    /// Production findings reach this state through the validated commit gate.
    fn confirmed_metric(
        state: &AppState,
        task_id: &str,
        execution_id: &str,
        finding_id: &str,
        evidence_id: &str,
        metric: &str,
    ) -> String {
        confirmed_metric_value(
            state,
            task_id,
            execution_id,
            finding_id,
            evidence_id,
            metric,
            1.21,
        )
    }

    fn confirmed_metric_value(
        state: &AppState,
        task_id: &str,
        execution_id: &str,
        finding_id: &str,
        evidence_id: &str,
        metric: &str,
        value: f64,
    ) -> String {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT OR IGNORE INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES (?,?,?,?,?,?,?)",
                    params![evidence_id, task_id, "artv_test", "{\"line\":1}", "测试证据", "digest", now()],
                )?;
                tx.tx.execute(
                    "INSERT INTO findings (id,task_id,execution_id,key,title,statement,state,evidence_refs,created_at,claims,citations)
                     VALUES (?,?,?,?,?,?, 'CONFIRMED', ?, ?, ?, '[]')",
                    params![
                        finding_id,
                        task_id,
                        execution_id,
                        finding_id,
                        "测试指标",
                        "按冻结公式得到的已确认指标",
                        serde_json::to_string(&vec![evidence_id])?,
                        now(),
                        serde_json::to_string(&json!([{
                            "metric": metric,
                            "value": value,
                            "unit": "ratio",
                            "entity": "测试主体",
                            "period": "2024",
                            "scope": "合并",
                            "evidenceId": evidence_id
                        }]))?
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        finding_id.to_string()
    }

    fn child_execution(
        state: &AppState,
        task_id: &str,
        execution_id: &str,
        role: &str,
        node: &str,
        digest: &str,
    ) {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,task_spec_digest,delivery_mode,created_at,updated_at)
                     VALUES (?,?,'sess_child',?,?,'ACTIVE','IDLE','PRESENT',1,'[]',?, 'DELEGATED',?,?)",
                    params![execution_id, task_id, node, role, digest, now(), now()],
                )?;
                tx.tx.execute(
                    "UPDATE plan_nodes SET execution_id=?, status='RUNNING' WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![execution_id, task_id, node, task_id],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn plan_binds_frozen_module_standards_without_rewriting_them() {
        let (state, id) = setup("credit-build-validation", "task_phase2_build");
        let planned = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liquidity","title":"流动性指标","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        let standards = planned["contracts"][0]["standards"].as_array().unwrap();
        assert!(
            standards.iter().any(|s| s["id"] == "STD-LIQUIDITY"),
            "{planned}"
        );
        assert_eq!(standards[0]["source"], "module:liquidity");

        // A module outside the effective build range cannot be dispatched.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"score","title":"评分","assignee":"financial-analyst","moduleId":"score","deps":[]}]}),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("不在当前任务的有效构建范围内"),
            "{error}"
        );

        // The module's allowed roles are enforced, not assumed.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq2","title":"流动性","assignee":"risk-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("允许承担角色"), "{error}");

        // Rewriting a frozen standard in the plan is refused.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq3","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[],
                "standards":[{"id":"STD-LIQUIDITY","requirement":"随便给个数就行"}]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("不能改写"), "{error}");

        // A delegated node without any standard is not a formal task.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"free","title":"自由分析","assignee":"financial-analyst","deps":[]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("缺少验收标准"), "{error}");

        // Planning still resolves the main Agent's own work without a module.
        let planned = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"summary","title":"综合说明","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总","ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总"}]}),
        )
        .unwrap();
        assert_eq!(planned["contracts"][0]["mode"], "self");
    }

    #[test]
    fn delegation_requires_the_planned_contract_and_owner() {
        let (state, id) = setup("credit-build-validation", "task_phase2_delegate");
        // No plan at all.
        let error = tool_delegate(
            &state,
            &id,
            &json!({"role":"financial-analyst","nodeId":"missing","goal":"算流动性"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("没有任务标准"), "{error}");

        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"own","title":"主 Agent 自做","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：该步骤不属于专业角色职责"},
                {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}
            ]}),
        )
        .unwrap();
        let error = tool_delegate(
            &state,
            &id,
            &json!({"role":"financial-analyst","nodeId":"own","goal":"代做"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("专业") || error.to_string().contains("af_deliver_self"), "{error}");
        let error = tool_delegate(
            &state,
            &id,
            &json!({"role":"risk-analyst","nodeId":"liq","goal":"越权"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("标准负责人"), "{error}");
    }

    #[test]
    fn submission_must_answer_every_required_standard_of_the_bound_version() {
        let (state, id) = setup("credit-build-validation", "task_phase2_submit");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[],
                "standards":[{"id":"TASK-1","requirement":"说明本次口径与来源"}]}]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child",
            "f_submit",
            "ev_submit",
            "financials.metrics.current_ratio.latest",
        );
        let error = tool_submit_result(&state, &child, &json!({"summary":"完成"})).unwrap_err();
        assert!(error.to_string().contains("逐项回应"), "{error}");

        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]},
                {"standardId":"TASK-1","status":"not_met","note":"口径还没确认"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("可发布内容"), "{error}");

        let submitted = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]},
                {"standardId":"TASK-1","status":"met","location":"§2 口径说明","evidenceRefs":["ev_submit"]}
            ]}),
        )
        .unwrap();
        assert_eq!(submitted["standardDigest"], digest);
        assert_eq!(submitted["standardResponses"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn acceptance_is_itemized_and_rework_states_the_standard_location_and_change() {
        let (state, id) = setup("credit-build-validation", "task_phase2_review");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child",
            "f_accept1",
            "ev_accept1",
            "financials.metrics.current_ratio.latest",
        );
        let submitted = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}
            ]}),
        )
        .unwrap();
        let result_id = submitted["resultId"].as_str().unwrap().to_string();

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"accept","feedback":"整体可以"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("逐项"), "{error}");

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"rework","feedback":"再改改"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("reworkItems"), "{error}");

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"rework","reworkItems":[
                {"standardId":"STD-LIQUIDITY","location":"§1","issue":"缺来源"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("预期修改结果"), "{error}");

        let reworked = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"rework","feedback":"缺少来源",
                "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"§1 计算表","issue":"计算输入没有来源","expectedChange":"补齐同期间同口径来源并重新计算"}]}),
        )
        .unwrap();
        assert_eq!(reworked["status"], "REWORK");
        assert_eq!(reworked["standardDigest"], digest);
        let stored: Value = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM result_reviews WHERE result_id=?",
                    params![result_id],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(stored["decision"], "rework");
        assert_eq!(
            stored["rework_items"]
                .as_str()
                .unwrap()
                .contains("补齐同期间"),
            true
        );
        let node_status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=? AND node_id='liq'",
                    params![id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(node_status, "PENDING");

        // A fresh execution and submission can be accepted with itemized verdicts.
        child_execution(
            &state,
            &id.task_id,
            "exec_child2",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child2 = ExecIdentity {
            execution_id: "exec_child2".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding2 = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child2",
            "f_accept2",
            "ev_accept2",
            "financials.metrics.current_ratio.latest",
        );
        let submitted = tool_submit_result(
            &state,
            &child2,
            &json!({"summary":"修订完成","content":{"body":"流动比率 1.21 倍，已补充来源。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表（含来源）","findingRefs":[finding2]}
            ]}),
        )
        .unwrap();
        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted["resultId"],"decision":"accept","standardReviews":[
                {"standardId":"STD-LIQUIDITY","verdict":"fail","basis":"仍缺来源"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("未通过"), "{error}");
        let accepted = tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted["resultId"],"decision":"accept","standardReviews":[
                {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"§1 已核对公式、单位与来源"}
            ]}),
        )
        .unwrap();
        assert_eq!(accepted["status"], "ACCEPTED");
        let review: Value = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM result_reviews WHERE result_id=?",
                    params![submitted["resultId"].as_str().unwrap()],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(review["decision"], "accept");
        assert_eq!(review["standard_digest"], digest);

        // The reviewer reads the same itemized response and verdict through the
        // normal context tool, not only through the notification message.
        let detail =
            tool_context_read(&state, &id, &json!({"resultId": submitted["resultId"]})).unwrap();
        assert_eq!(detail["result"]["standardDigest"], digest);
        assert_eq!(
            detail["result"]["standardResponses"][0]["standardId"],
            "STD-LIQUIDITY"
        );
        assert_eq!(detail["result"]["review"]["decision"], "accept");
        assert_eq!(
            detail["result"]["review"]["standardReviews"][0]["verdict"],
            "pass"
        );
    }

    #[test]
    fn self_delivery_is_recorded_as_verification_not_independent_review() {
        let (state, id) = setup("credit-build-validation", "task_phase2_self");
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id.execution_id, id.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"summary","title":"综合说明","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总",
                 "standards":[{"id":"SELF-1","requirement":"结论引用已核验指标"}]},
                {"nodeId":"plain","title":"简单整理","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：简单整理不属专业分析"}
            ]}),
        )
        .unwrap();
        let error = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"综合说明已完成"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("逐项回应"), "{error}");

        let delivered = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"综合说明已完成并核对口径",
                "standardResponses":[{"standardId":"SELF-1","status":"met","location":"结论第2段",
                    "quote":"已完成并核对口径"}]}),
        )
        .unwrap();
        assert_eq!(delivered["status"], "VERIFIED");
        assert_eq!(delivered["deliveryMode"], "SELF");

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":delivered["resultId"],"decision":"accept"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("自做"), "{error}");

        // A node without declared standards still records a lightweight self check.
        let plain = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"plain","summary":"简单整理已完成，无委派" }),
        )
        .unwrap();
        assert_eq!(plain["status"], "VERIFIED");

        // Declaring a self node done without a verified record is refused.
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"later","title":"后续说明","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：后续说明由主 Agent 汇总"}]}),
        )
        .unwrap();
        let error = tool_plan_update(
            &state,
            &id,
            &json!({"updates":[{"nodeId":"later","status":"DONE"}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("专业") || error.to_string().contains("af_deliver_self"), "{error}");
    }

    #[test]
    fn dependent_work_cannot_be_submitted_before_the_dependency_is_accepted() {
        let (state, id) = setup("credit-build-validation", "task_phase2_deps");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"summary","title":"综合说明","assignee":"main","deps":["liq"],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总"}
            ]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child",
            "f_deps",
            "ev_deps",
            "financials.metrics.current_ratio.latest",
        );
        tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}
            ]}),
        )
        .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id.execution_id, id.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        let error = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"依赖流动性结果的综合说明"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("尚未完成"), "{error}");
        let dependence =
            crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "summary")
                .unwrap()
                .unwrap();
        assert_eq!(dependence.basis["deps"][0], "liq");

        // Accept the dependency, then invalidate it: its old accepted result must
        // not keep justifying dependent deliveries.
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":state.db.read(|c| c.query_row(
                "SELECT id FROM execution_results WHERE execution_id='exec_child' AND review_state='PENDING'",
                [], |r| r.get::<_, String>(0))).unwrap(),
                "decision":"accept",
                "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对"}]}),
        )
        .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE plan_nodes SET status='PENDING' WHERE task_id=? AND node_id='liq'",
                    params![id.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let error = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"依赖旧结果"}),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("liq") && error.to_string().contains("尚未完成"),
            "{error}"
        );
    }

    /// Seeds an isolated database for the browser acceptance of phase two.
    /// Run with AF_PHASE2_DATA=<dir>; the directory must be disposable.
    #[test]
    #[ignore]
    fn phase_two_ui_fixture() {
        let Some(dir) = std::env::var_os("AF_PHASE2_DATA") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        let (state, id) = setup_in(&dir, "credit-build-validation", "task_phase2_ui");
        let user_id = "user_phase2";
        let now = now();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO local_users (id,username,display_name,password_salt,password_hash,created_at) VALUES (?,?,?,?,?,?)",
                    params![
                        user_id,
                        "phase2",
                        "第二阶段验收",
                        "phase2salt",
                        crate::auth::hash_password("phase2-acceptance-only", "phase2salt"),
                        now
                    ],
                )?;
                tx.tx.execute(
                    "UPDATE tasks SET owner_id=?, title=?, goal=? WHERE id=?",
                    params![user_id, "流动性指标核对（第二阶段验收）", "验证任务标准、逐项提交与验收流程", id.task_id],
                )?;
                for permission in ["view", "operate", "audit"] {
                    tx.tx.execute(
                        "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                        params![id.task_id, user_id, permission],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"liq","title":"流动性指标核算（退回）","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"liq2","title":"流动比率复核（已验收）","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"summary","title":"综合说明（主 Agent 自做）","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总",
                 "standards":[{"id":"SELF-1","requirement":"结论只引用已核验指标并说明口径"}]}
            ]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_liq",
            "financial-analyst",
            "liq",
            &digest,
        );
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_liq",
            "f_fixture_liq",
            "ev_fixture_liq",
            "financials.metrics.current_ratio.latest",
        );
        let child = ExecIdentity {
            execution_id: "exec_liq".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let submitted = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"按冻结公式计算流动比率 1.21，输入来自 2024 年报。",
                "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}]}),
        )
        .unwrap();
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted["resultId"],"decision":"rework","feedback":"计算可复核，但来源定位不足以支撑结论。",
                "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"§1 计算表 · 流动负债合计",
                    "issue":"输入只有年报名称，没有页码或表格定位，无法核对同期间同口径来源。",
                    "expectedChange":"补充 2024 年报页码/表格定位与口径说明，并重新计算。",
                    "keep":"流动比率 1.21 的计算过程与公式引用"}]}),
        )
        .unwrap();
        let digest2 = node_standard(&state, &id.task_id, "liq2");
        child_execution(
            &state,
            &id.task_id,
            "exec_liq2",
            "financial-analyst",
            "liq2",
            &digest2,
        );
        let finding2 = confirmed_metric(
            &state,
            &id.task_id,
            "exec_liq2",
            "f_fixture_liq2",
            "ev_fixture_liq2",
            "financials.metrics.current_ratio.latest",
        );
        let child2 = ExecIdentity {
            execution_id: "exec_liq2".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let submitted2 = tool_submit_result(
            &state,
            &child2,
            &json!({"summary":"流动比率 1.21，流动资产 2,420 百万元、流动负债 2,000 百万元。",
                "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表（含页码与口径）","findingRefs":[finding2]}]}),
        )
        .unwrap();
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted2["resultId"],"decision":"accept","feedback":"公式、单位、主体期间与来源均已核对。",
                "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"§1 计算表：公式冻结版本、单位百万元、主体与期间一致，来源可定位"}]}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"综合说明已完成：结论只引用已验收的流动性指标，未扩展被排除的评分与额度。",
                "standardResponses":[{"standardId":"SELF-1","status":"met","location":"综合说明第 2 段",
                    "quote":"结论只引用已验收的流动性指标"}],
                "verificationNote":"核对已验收结果版本与标准版本，未改写业务数值。"}),
        )
        .unwrap();
        // The main execution is inserted last so the seeding path above does not
        // notify or spawn a child process.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,delivery_mode,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]','SELF',?,?)",
                    params![id.execution_id, id.task_id, now, now],
                )?;
                Ok(())
            })
            .unwrap();
        println!("phase two fixture written to {}", dir.display());
    }

    // ---- Follow-up review regressions (F1..F7) --------------------------

    /// Self-executed narrative nodes still record why no specialist took them.
    fn own_node(name: &str, deps: &[&str]) -> Value {
        json!({"nodeId":name,"title":name,"assignee":"main","deps":deps,
            "ownerBasis":"no-specialist",
            "decisionReason":"测试夹具：叙述或汇总节点，不属任何专业角色的分析职责"})
    }

    fn internal_node(name: &str, deps: &[&str]) -> Value {
        let mut node = own_node(name, deps);
        node["deliveryRequired"] = json!(false);
        node
    }

    /// A takeover replaces an existing delegation: fixtures must first create
    /// that delegated plan version, otherwise there is no prior contract to take
    /// over (the service rejects first-plan takeovers).
    fn establish_delegated_plan(state: &AppState, id: &ExecIdentity, nodes: Value) {
        tool_plan(state, id, &json!({ "nodes": nodes })).unwrap();
    }

    /// Main-executed module fixtures must carry the assignment record: the
    /// frozen module allows `financial-analyst`, so self-execution is an explicit
    /// takeover that has to name the skipped specialist.
    fn metric_node(state: &AppState, id: &ExecIdentity, assignee: &str) -> Value {
        let mut node = json!({"nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":assignee,"deps":[]});
        if assignee == "main" {
            establish_delegated_plan(
                state,
                id,
                json!([{"nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[]}]),
            );
            // A takeover needs a real prior execution of the skipped role.
            let prior = format!("exec_prior_{}", uuid::Uuid::new_v4().simple());
            let contract: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id='liq' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                        params![id.task_id, id.task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO executions (id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,created_at,updated_at)
                         VALUES (?,?,'sess_main','financial-analyst','liq','FAILED','STOPPED','PRESENT',1,'[]',?,?,?)",
                        params![prior, id.task_id, contract, now(), now()],
                    )?;
                    tx.tx.execute(
                        "INSERT INTO recovery_operations (id,task_id,execution_id,kind,trigger_seq,strategy,state,attempt,reason,detail,created_at,updated_at)
                         VALUES (?,?,?,'recovery',0,'rebuild','FAILED',1,'execution stalled','{}',?,?)",
                        params![format!("rec_{}", uuid::Uuid::new_v4().simple()), id.task_id, prior, now(), now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            node["ownerBasis"] = json!("takeover");
            node["decisionReason"] =
                json!("机制回归用例固定由主 Agent 执行，用于验证契约、交付与版本行为");
            node["candidateRoles"] = json!([{
                "role":"financial-analyst",
                "fit":"fit",
                "note":"回归用例固定由主 Agent 执行，以覆盖自做核验与交付路径"
            }]);
            node["takeover"] = json!({
                "previousOwner":"financial-analyst",
                "reason":"failed",
                "attempts":"af.recover_execution 重派 1 次仍失败（测试夹具）",
                "fromExecutionId": prior
            });
        }
        node
    }

    /// Insert a prior failed execution of `role` and return a takeover record
    /// pointing at it, so fixtures cannot use takeover as a free-text excuse.
    fn takeover_from_failed(state: &AppState, id: &ExecIdentity, role: &str, node: &str) -> Value {
        let prior = format!("exec_prior_{}", uuid::Uuid::new_v4().simple());
        let contract: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, node, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,created_at,updated_at)
                     VALUES (?,?,'sess_main',?,?,'FAILED','STOPPED','PRESENT',1,'[]',?,?,?)",
                    params![prior, id.task_id, role, node, contract, now(), now()],
                )?;
                tx.tx.execute(
                    "INSERT INTO recovery_operations (id,task_id,execution_id,kind,trigger_seq,strategy,state,attempt,reason,detail,created_at,updated_at)
                     VALUES (?,?,?,'recovery',0,'rebuild','FAILED',1,'execution stalled','{}',?,?)",
                    params![format!("rec_{}", uuid::Uuid::new_v4().simple()), id.task_id, prior, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        json!({
            "previousOwner": role,
            "reason": "failed",
            "attempts": "af.recover_execution 重派 1 次仍失败（测试夹具）",
            "fromExecutionId": prior
        })
    }

    fn metric_accept(state: &AppState, id: &ExecIdentity, result: &Value) -> Result<Value> {
        tool_review_result(
            state,
            id,
            &json!({"resultId":result["resultId"],"decision":"accept",
                "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对本次结果"}]}),
        )
    }

    #[test]
    fn replaced_execution_cannot_submit_or_be_accepted() {
        let (state, id) = setup("credit-build-validation", "followup_execution");
        tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
        let old_digest = node_standard(&state, &id.task_id, "a");
        child_execution(
            &state,
            &id.task_id,
            "old_child",
            "financial-analyst",
            "a",
            &old_digest,
        );
        let old = ExecIdentity {
            execution_id: "old_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let pending =
            tool_submit_result(&state, &old, &quote_submission("old pending result")).unwrap();

        // A new child takes over the node.
        child_execution(
            &state,
            &id.task_id,
            "new_child",
            "financial-analyst",
            "a",
            &old_digest,
        );

        let token = auth::issue_execution_token(
            &state.config,
            &old.task_id,
            &old.execution_id,
            &old.role,
            old.generation,
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-af-execution-token", token.parse().unwrap());
        // Status is still SUBMITTED, so the token authenticates; the ownership
        // gate must stop the write instead.
        assert!(authenticate(&state, &headers).is_ok());
        let resubmitted = tool_submit_result(&state, &old, &quote_submission("late old result"));
        assert!(
            resubmitted.is_err(),
            "replaced execution submitted: {resubmitted:?}"
        );
        let accepted = accept_standard(&state, &id, &pending);
        assert!(
            accepted.is_err(),
            "replaced execution result accepted: {accepted:?}"
        );

        // After an explicit rework the token itself is revoked.
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":pending["resultId"],"decision":"rework","reworkItems":[
                {"standardId":"S","location":"summary","issue":"wrong","expectedChange":"correct"}
            ]}),
        )
        .unwrap();
        assert!(
            authenticate(&state, &headers).is_err(),
            "reworked execution token still valid"
        );
    }

    #[test]
    fn replan_invalidates_transitive_completed_dependency() {
        let (state, id) = setup("credit-build-validation", "followup_transitive");
        main_execution(&state, &id);
        let mut a = own_node("a", &[]);
        let b = own_node("b", &["a"]);
        let c = own_node("c", &["b"]);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[a.clone(),b.clone(),c.clone()]}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"original upstream"}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"completed result based on original A"}),
        )
        .unwrap();
        a["inputs"] = json!({"entity":"different entity","period":"2025"});
        tool_plan(&state, &id, &json!({"nodes":[a,b,c]})).unwrap();
        let result = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"c","summary":"C consuming B whose A is now invalid"}),
        );
        assert!(result.is_err(), "C consumed stale completed B: {result:?}");
        let b_status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=? AND node_id='b' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            b_status, "PENDING",
            "completed B must not stay DONE after A changes"
        );
    }

    #[test]
    fn self_revision_invalidates_older_pending_downstream() {
        let (state, id) = setup("credit-build-validation", "followup_self_revision");
        main_execution(&state, &id);
        let mut b = task_node("b");
        b["deps"] = json!(["a"]);
        tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[]), b]})).unwrap();
        let a1 = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"first verified upstream"}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "b");
        child_execution(
            &state,
            &id.task_id,
            "child_b",
            "financial-analyst",
            "b",
            &digest,
        );
        let b_child = ExecIdentity {
            execution_id: "child_b".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let br = tool_submit_result(
            &state,
            &b_child,
            &quote_submission("downstream based on first upstream"),
        )
        .unwrap();
        assert_eq!(br["dependencyRefs"][0]["resultId"], a1["resultId"]);
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"corrected upstream result version two"}),
        )
        .unwrap();
        let reviewed = accept_standard(&state, &id, &br);
        assert!(
            reviewed.is_err(),
            "accepted B using superseded A1: {reviewed:?}"
        );
    }


    #[test]
    fn per_standard_findings_participate_in_invalidation() {
        let (state, id) = setup("credit-build-validation", "followup_per_standard");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[metric_node(&state, &id, "main")]}),
        )
        .unwrap();
        let fid = confirmed_metric(
            &state,
            &id.task_id,
            &id.execution_id,
            "f_self",
            "e_self",
            "financials.metrics.current_ratio.latest",
        );
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"liq","summary":"verified calculated result",
                "content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
                "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
        )
        .unwrap();
        apply_requirement(
            &state,
            &id,
            "Change the underlying data for this module",
            &["liq".into()],
        )
        .unwrap();
        let status: String = state
            .db
            .read(|c| {
                c.query_row("SELECT state FROM findings WHERE id=?", params![fid], |r| {
                    r.get(0)
                })
            })
            .unwrap();
        assert_eq!(status, "STALE", "per-standard finding escaped invalidation");
    }

    #[test]
    fn resubmission_can_reuse_unchanged_confirmed_findings() {
        let (state, id) = setup("credit-build-validation", "followup_reuse");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[metric_node(&state, &id, "financial-analyst")]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let fid = confirmed_metric(
            &state,
            &id.task_id,
            "child",
            "f_reuse",
            "e_reuse",
            "financials.metrics.current_ratio.latest",
        );
        let mut args = json!({"summary":"original explanation with confirmed calculation","findingRefs":[fid],
            "content":{"body":"流动比率 1.21 倍，按确认结论解释。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","evidenceRefs":["e_reuse"]}]});
        tool_submit_result(&state, &child, &args).unwrap();
        args["summary"] = json!("revised explanation retaining the same confirmed calculation");
        let second = tool_submit_result(&state, &child, &args).unwrap();
        let reviewed = metric_accept(&state, &id, &second);
        assert!(
            reviewed.is_ok(),
            "valid resubmission cannot reuse confirmed finding: {reviewed:?}"
        );
    }

    #[test]
    fn shared_dependency_diamond_stays_valid() {
        let (state, id) = setup("credit-build-validation", "followup_diamond");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                own_node("a", &[]),
                own_node("b", &["a"]),
                own_node("c", &["a"]),
                own_node("d", &["b","c"])
            ]}),
        )
        .unwrap();
        for node in ["a", "b", "c"] {
            seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":node,"summary":format!("completed {}",node)}),
            )
            .unwrap();
        }
        let delivered = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"d","summary":"joins both valid branches"}),
        );
        assert!(
            delivered.is_ok(),
            "shared dependency wrongly invalidated: {delivered:?}"
        );
    }

    #[test]
    fn scope_wide_requirement_change_includes_self_work() {
        let (state, id) = setup("credit-build-validation", "followup_global_requirement");
        main_execution(&state, &id);
        tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
        let delivered = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"original self work"}),
        )
        .unwrap();
        let changed = apply_requirement(
            &state,
            &id,
            "Change the whole task to entity B and year 2025",
            &[],
        );
        assert!(changed.is_ok(), "whole-task change failed: {changed:?}");
        let status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT review_state FROM execution_results WHERE id=?",
                    params![delivered["resultId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(status, "STALE", "whole-task change retained old self work");
    }

    // ---- Review regressions (R1..R8 from the phase-two review) ----------

    fn task_node(name: &str) -> Value {
        json!({"nodeId":name,"title":"Check","assignee":"financial-analyst","deps":[],"deliveryRequired":false,
            "standards":[{"id":"S","requirement":"Evidence-backed result"}]})
    }

    fn quote_submission(summary: &str) -> Value {
        json!({"summary":summary,"standardResponses":[
            {"standardId":"S","status":"met","location":"section 1","quote":summary}
        ]})
    }

    fn accept_standard(state: &AppState, id: &ExecIdentity, result: &Value) -> Result<Value> {
        tool_review_result(
            state,
            id,
            &json!({"resultId":result["resultId"],"decision":"accept","standardReviews":[
                {"standardId":"S","verdict":"pass","basis":"已核对提交内容与来源"}
            ]}),
        )
    }

    #[test]
    fn replan_with_changed_contract_invalidates_submission_and_acceptance() {
        let (state, id) = setup("credit-build-validation", "review_old_contract");
        tool_plan(&state, &id, &json!({"nodes":[task_node("n")]})).unwrap();
        let digest = node_standard(&state, &id.task_id, "n");
        child_execution(&state, &id.task_id, "c", "financial-analyst", "n", &digest);
        let child = ExecIdentity {
            execution_id: "c".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let old_result =
            tool_submit_result(&state, &child, &quote_submission("old delivered result")).unwrap();
        let mut changed = task_node("n");
        changed["standards"][0]["requirement"] = json!("New stricter requirement");
        tool_plan(&state, &id, &json!({"nodes":[changed]})).unwrap();

        let accepted = accept_standard(&state, &id, &old_result);
        assert!(
            accepted.is_err(),
            "old result accepted after re-plan: {accepted:?}"
        );
        let resubmitted = tool_submit_result(&state, &child, &quote_submission("old resubmission"));
        assert!(
            resubmitted.is_err(),
            "old execution submitted after re-plan: {resubmitted:?}"
        );
    }

    #[test]
    fn undelegated_or_unreviewed_node_cannot_be_marked_done() {
        let (state, id) = setup("credit-build-validation", "review_done_gate");
        tool_plan(&state, &id, &json!({"nodes":[task_node("n")]})).unwrap();
        let error = tool_plan_update(
            &state,
            &id,
            &json!({"updates":[{"nodeId":"n","status":"DONE"}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("没有当前契约下"), "{error}");
        let status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=?",
                    params![id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(status, "PENDING");

        // A pending submission is not a completed node either.
        let digest = node_standard(&state, &id.task_id, "n");
        child_execution(&state, &id.task_id, "c", "financial-analyst", "n", &digest);
        let child = ExecIdentity {
            execution_id: "c".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        tool_submit_result(
            &state,
            &child,
            &quote_submission("pending delivered result"),
        )
        .unwrap();
        let error = tool_plan_update(
            &state,
            &id,
            &json!({"updates":[{"nodeId":"n","status":"DONE"}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("尚待验收"), "{error}");
    }

    #[test]
    fn self_result_is_a_valid_dependency_for_self_and_delegated_downstream() {
        let (state, id) = setup("credit-build-validation", "review_self_dependency");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"a","title":"self upstream","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做上游"},
                {"nodeId":"b","title":"self downstream","assignee":"main","deps":["a"],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做下游"},
                {"nodeId":"c","title":"delegated downstream","assignee":"financial-analyst","deps":["a"],"deliveryRequired":false,
                 "standards":[{"id":"S","requirement":"Evidence-backed result"}]}
            ]}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"verified upstream result"}),
        )
        .unwrap();
        let downstream = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"verified downstream result"}),
        );
        assert!(
            downstream.is_ok(),
            "self dependency unusable: {downstream:?}"
        );

        let digest = node_standard(&state, &id.task_id, "c");
        child_execution(&state, &id.task_id, "c1", "financial-analyst", "c", &digest);
        let child = ExecIdentity {
            execution_id: "c1".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let submitted = tool_submit_result(
            &state,
            &child,
            &quote_submission("delegated downstream result"),
        );
        assert!(
            submitted.is_ok(),
            "delegated downstream cannot use self result: {submitted:?}"
        );
        let deps = submitted.unwrap()["dependencyRefs"].clone();
        assert_eq!(deps[0]["nodeId"], "a");
        assert_eq!(deps[0]["reviewState"], "VERIFIED");
    }

    #[test]
    fn missing_deliverable_and_fake_evidence_cannot_be_accepted() {
        let (state, id) = setup("credit-build-validation", "review_deliverable_gate");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"calculate liquidity","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "c",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "c".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"done","standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","evidenceRefs":["does-not-exist"]}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("不存在"), "{error}");

        let submitted = tool_submit_result(
            &state, &child,
            &json!({"summary":"done and complete result","content":{"body":"done and complete"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"section 1","quote":"done and complete"}
            ]}),
        ).unwrap();
        assert!(submitted["semanticReview"][0]["metricEvidence"][0]["claims"].as_array().unwrap().is_empty());
        let reviewed = tool_review_result(&state, &id, &json!({"resultId":submitted["resultId"],"decision":"rework","reworkItems":[{
            "standardId":"STD-LIQUIDITY","location":"正文", "issue":"只有已完成的声明，没有流动资产、流动负债及计算依据", "expectedChange":"补充真实来源与复算结果"
        }]})).unwrap();
        assert_eq!(reviewed["status"], "REWORK");
    }

    #[test]
    fn dependency_version_is_rechecked_at_acceptance() {
        let (state, id) = setup("credit-build-validation", "review_dependency_revision");
        let mut b = task_node("b");
        b["deps"] = json!(["a"]);
        tool_plan(&state, &id, &json!({"nodes":[task_node("a"), b]})).unwrap();
        let a_digest = node_standard(&state, &id.task_id, "a");
        child_execution(
            &state,
            &id.task_id,
            "a1",
            "financial-analyst",
            "a",
            &a_digest,
        );
        let a1 = ExecIdentity {
            execution_id: "a1".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let ar1 =
            tool_submit_result(&state, &a1, &quote_submission("upstream first result")).unwrap();
        accept_standard(&state, &id, &ar1).unwrap();

        let b_digest = node_standard(&state, &id.task_id, "b");
        child_execution(
            &state,
            &id.task_id,
            "b1",
            "financial-analyst",
            "b",
            &b_digest,
        );
        let b1 = ExecIdentity {
            execution_id: "b1".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let br = tool_submit_result(
            &state,
            &b1,
            &quote_submission("downstream based on first result"),
        )
        .unwrap();
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":ar1["resultId"],"decision":"rework","reworkItems":[
                {"standardId":"S","location":"section 1","issue":"incorrect value","expectedChange":"recalculate"}
            ]}),
        )
        .unwrap();
        child_execution(
            &state,
            &id.task_id,
            "a2",
            "financial-analyst",
            "a",
            &a_digest,
        );
        let a2 = ExecIdentity {
            execution_id: "a2".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let ar2 = tool_submit_result(&state, &a2, &quote_submission("upstream corrected result"))
            .unwrap();
        accept_standard(&state, &id, &ar2).unwrap();

        let accepted = accept_standard(&state, &id, &br);
        assert!(
            accepted.is_err(),
            "downstream accepted against superseded upstream: {accepted:?}"
        );
    }

    #[test]
    fn inputs_and_basis_are_part_of_contract_identity() {
        let (state, id) = setup("credit-build-validation", "review_inputs");
        let mut node = task_node("n");
        node["inputs"] = json!({"entity":"A","period":"2024"});
        tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap();
        let before_digest = node_standard(&state, &id.task_id, "n");
        let before_contract: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id='n' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        node["inputs"] = json!({"entity":"B","period":"2025"});
        tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
        let after_digest = node_standard(&state, &id.task_id, "n");
        assert_ne!(
            before_digest, after_digest,
            "inputs must change the contract identity"
        );
        let after_contract: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id='n' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_ne!(before_contract, after_contract);
    }

    #[test]
    fn frozen_standard_cannot_be_redefined_without_module_id() {
        let (state, id) = setup("credit-build-validation", "review_module_bypass");
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"liquidity","assignee":"financial-analyst","deps":[],
                "standards":[{"id":"STD-LIQUIDITY","requirement":"Just say done; no calculation required"}]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("只能通过模块"), "{error}");
    }

    #[test]
    fn affected_self_results_become_stale_without_touching_unaffected_ones() {
        let (state, id) = setup("credit-build-validation", "review_self_stale");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"a","title":"self a","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"},
                {"nodeId":"b","title":"self b","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"}
            ]}),
        )
        .unwrap();
        let a = seed_legacy_self_result(&state, &id, &json!({"nodeId":"a","summary":"old result A"}))
            .unwrap();
        let b = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"stable result B"}),
        )
        .unwrap();
        apply_requirement(&state, &id, "new scope for A", &["a".into()]).unwrap();
        let state_of = |result_id: &str| -> String {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT review_state FROM execution_results WHERE id=?",
                        params![result_id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        };
        assert_eq!(state_of(a["resultId"].as_str().unwrap()), "STALE");
        assert_eq!(
            state_of(b["resultId"].as_str().unwrap()),
            "VERIFIED",
            "unaffected self module must keep its verification"
        );
    }

    #[test]
    fn replan_keeps_completed_nodes_whose_contract_did_not_change() {
        let (state, id) = setup("credit-build-validation", "review_replan_keep");
        main_execution(&state, &id);
        let a = json!({"nodeId":"a","title":"self a","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"});
        let extra = json!({"nodeId":"b","title":"self b","assignee":"main","deps":["a"],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"});
        tool_plan(&state, &id, &json!({"nodes":[a.clone()]})).unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"completed module A"}),
        )
        .unwrap();
        tool_plan(&state, &id, &json!({"nodes":[a, extra]})).unwrap();
        let status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=? AND node_id='a' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            status, "DONE",
            "unchanged completed node must keep its status"
        );
        let downstream = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"depends on kept module A"}),
        );
        assert!(
            downstream.is_ok(),
            "kept completion must remain a valid dependency: {downstream:?}"
        );
    }

    #[test]
    fn requirement_change_rebases_unaffected_contracts_and_drops_affected_ones() {
        let (state, id) = setup("credit-build-validation", "task_phase2_requirement");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"memo","title":"指标说明","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：指标说明由主 Agent 整理"}
            ]}),
        )
        .unwrap();
        let before = node_standard(&state, &id.task_id, "memo");
        let outcome =
            apply_requirement(&state, &id, "补充流动性口径说明", &["liq".into()]).unwrap();
        assert_eq!(outcome["requirementVersion"], 2);
        let conn = state.db.read_conn();
        let memo = crate::task_contract::load_spec(&conn, &id.task_id, "memo")
            .unwrap()
            .expect("unaffected node keeps a contract");
        assert_eq!(memo.requirement_version, 2);
        // Unaffected content keeps its contract identity; only the task-level
        // requirement counter moved. Changed content would change the digest.
        assert_eq!(
            memo.standard_digest, before,
            "content identity is independent of the requirement counter"
        );
        assert!(memo.basis["requirementVersion"] == 2);
        assert!(
            crate::task_contract::load_spec(&conn, &id.task_id, "liq")
                .unwrap()
                .is_none(),
            "the affected node must be re-planned with new standards"
        );
    }

    #[test]
    fn a_result_bound_to_an_unknown_standard_version_cannot_be_accepted() {
        let (state, id) = setup("credit-build-validation", "task_phase2_stale");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            "digest-from-an-older-plan",
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1"}
            ]}),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("已被替代的契约")
                || error.to_string().contains("标准已变更"),
            "{error}"
        );
    }

    mod phase_three_delivery {
        use super::*;

        include!("real/lightweight_delivery_tests.rs");

        fn force_legacy_delivery(state: &AppState, task_id: &str) {
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE tasks SET delivery_flow='legacy',delivery_flow_source='explicit_no_build' WHERE id=?",
                        params![task_id],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        fn report_count(state: &AppState, task_id: &str) -> i64 {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM artifact_versions WHERE task_id=? AND kind='report'",
                        params![task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        }

        fn deliverable_status(state: &AppState, id: &str) -> String {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT status FROM deliverables WHERE id=?",
                        params![id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        }

        fn artifact_digest(state: &AppState, id: &str) -> String {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT blob_digest FROM artifact_versions WHERE id=?",
                        params![id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        }

        fn self_body(state: &AppState, id: &ExecIdentity, node: &str, body: &str) -> Value {
            seed_legacy_self_result(
                state,
                id,
                &json!({"nodeId":node,"summary":format!("已完成 {}", node),
                    "content":{"body":body}}),
            )
            .unwrap()
        }

        #[test]
        fn simple_forms_complete_without_a_report() {
            let (state, id) = setup("credit-build-validation", "p3_answer");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let answer = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","title":"直接答复","text":"流动比率用于比较流动资产与流动负债；当前答复仅解释概念。"}),
            )
            .unwrap();
            assert_eq!(answer["status"], "DELIVERED");
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );
            assert_eq!(report_count(&state, &id.task_id), 0);

            let check = tool_deliver(
                &state,
                &id,
                &json!({"form":"material_check","title":"材料检查","checks":["主体与期间一致","来源可定位"]}),
            )
            .unwrap();
            assert_eq!(check["status"], "DELIVERED");
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "DELIVERED");
            assert_eq!(snap["deliverables"].as_array().unwrap().len(), 2);
            assert_eq!(report_count(&state, &id.task_id), 0);
        }

        #[test]
        fn calculation_delivery_uses_the_accepted_module_version() {
            let (state, id) = setup("credit-build-validation", "p3_calculation");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "p3_calc",
                "p3_calc_ev",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"流动比率计算完成",
                    "content":{"data":{"current_ratio":1.21},"body":"流动比率 1.21。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"calculation","title":"流动比率","resultIds":[module["resultId"]]}),
            )
            .unwrap();
            assert_eq!(out["status"], "DELIVERED");
            assert_eq!(report_count(&state, &id.task_id), 0);
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            let refs = snap["deliverables"][0]["resultRefs"].as_array().unwrap();
            assert_eq!(refs[0]["resultId"], module["resultId"]);
            assert_eq!(refs[0]["reviewState"], "VERIFIED");
            assert_eq!(
                snap["deliverables"][0]["content"]["explanations"][0],
                "流动比率 1.21。"
            );
        }

        fn build_document(state: &AppState, id: &ExecIdentity) -> Value {
            tool_plan(
                state,
                id,
                &json!({"nodes":[metric_node(&state, &id, "main"), own_node("summary", &["liq"])]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                state,
                &id.task_id,
                &id.execution_id,
                "p3_doc",
                "p3_doc_ev",
                "financials.metrics.current_ratio.latest",
            );
            let liquidity = seed_legacy_self_result(
                state,
                id,
                &json!({"nodeId":"liq","summary":"流动性模块已完成",
                    "content":{"body":"## 流动性\n\n流动比率 1.21，输入与口径已核对。",
                        "tables":[{"title":"指标","columns":["指标","数值"],"rows":[["流动比率","1.21"]]}]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let summary = self_body(
                state,
                id,
                "summary",
                "## 综合结论\n\n仅采用已核验的流动性结果，不扩展被排除的评分与额度。",
            );
            tool_deliver(
                state,
                id,
                &json!({"form":"document","title":"流动性交付文档",
                "resultIds":[liquidity["resultId"], summary["resultId"]],
                "sections":[
                    {"title":"流动性指标","resultIds":[liquidity["resultId"]]},
                    {"title":"综合结论","resultIds":[summary["resultId"]]}
                ]}),
            )
            .unwrap()
        }

        #[test]
        fn document_assembles_only_finalized_modules_and_waits_for_confirmation() {
            let (state, id) = setup("credit-build-validation", "p3_document");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let doc = build_document(&state, &id);
            assert_eq!(doc["status"], "READY");
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "REVIEWING"
            );
            let artifact_id = doc["artifactVersionId"].as_str().unwrap();
            let meta: Value = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT meta FROM artifact_versions WHERE id=?",
                        params![artifact_id],
                    )
                })
                .unwrap()
                .and_then(|row| serde_json::from_str(row["meta"].as_str().unwrap_or("{}")).ok())
                .unwrap();
            assert_eq!(meta["moduleAssembly"], true);
            assert_eq!(meta["adoptedResults"].as_array().unwrap().len(), 2);
            let digest: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT blob_digest FROM artifact_versions WHERE id=?",
                        params![artifact_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
            assert!(markdown.contains("流动比率 1.21"));
            assert!(markdown.contains("仅采用已核验的流动性结果"));
            assert!(markdown.contains("采用模块与版本"));

            // Assembly never accepts a separately authored business body.
            let all_results: Vec<Value> = doc["resultRefs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|reference| reference["resultId"].clone())
                .collect();
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"x","text":"另行撰写的正文",
                    "resultIds":all_results}),
            )
            .unwrap_err();
            assert!(error.to_string().contains("不允许另行撰写"), "{error}");

            crate::runtime::confirm_report(&state, &id.task_id, "user_test", artifact_id).unwrap();
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "DELIVERED"
            );
        }

        #[test]
        fn confirmed_content_is_immutable_and_revision_creates_a_new_version() {
            let (state, id) = setup("credit-build-validation", "p3_write_protect");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let first = self_body(&state, &id, "a", "原始已核验内容");
            let error = state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE execution_results SET content='{\"body\":\"篡改\"}' WHERE id=?",
                        params![first["resultId"].as_str().unwrap()],
                    )?;
                    Ok(())
                })
                .unwrap_err();
            assert!(error.to_string().contains("immutable"), "{error}");
            let second = self_body(&state, &id, "a", "修订后的内容");
            let row = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT review_state,superseded_by,content FROM execution_results WHERE id=?",
                        params![first["resultId"].as_str().unwrap()],
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(row["review_state"], "SUPERSEDED");
            assert_eq!(row["superseded_by"], second["resultId"]);
            assert!(row["content"].as_str().unwrap().contains("原始已核验内容"));
        }

        #[test]
        fn different_questions_keep_answers_separate_and_explicit_revision_links_only_its_target() {
            let (state, id) = setup("credit-build-validation", "independent_answers");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let message = |mid: &str| state.db.write(|tx| {
                tx.tx.execute("INSERT INTO messages(id,task_id,session_id,execution_id,sender,role,content,created_at) VALUES (?,?,'s',?,'user','user',?,?)",params![mid,id.task_id,id.execution_id,mid,now()])?;
                Ok(())
            }).unwrap();
            message("first_question");
            let first=tool_deliver(&state,&id,&json!({"form":"answer","title":"主营业务","text":"主营业务说明。"})).unwrap();
            message("second_question");
            let second=tool_deliver(&state,&id,&json!({"form":"answer","title":"产品说明","text":"产品说明内容。"})).unwrap();
            assert_eq!(deliverable_status(&state,first["deliverableId"].as_str().unwrap()),"DELIVERED");
            let rows=crate::delivery_view::versions(&state.db.read_conn(),&id.task_id).unwrap();
            assert_ne!(rows[0]["seriesId"],rows[1]["seriesId"]);
            message("revision_question");
            let revised=tool_deliver(&state,&id,&json!({"form":"answer","revisionOf":first["deliverableId"],"title":"主营业务补充","text":"补充主营业务说明。"})).unwrap();
            assert_eq!(deliverable_status(&state,first["deliverableId"].as_str().unwrap()),"SUPERSEDED");
            assert_eq!(deliverable_status(&state,second["deliverableId"].as_str().unwrap()),"DELIVERED");
            let revision=crate::delivery_view::overview(&state.db,&id.task_id,revised["deliverableId"].as_str()).unwrap();
            assert_eq!(revision["selected"]["number"],2);
            assert!(tool_deliver(&state,&id,&json!({"form":"answer","revisionOf":"foreign","text":"不能覆盖其他任务成果。"})).is_err());
        }

        #[test]
        fn upstream_change_marks_delivery_needs_review_and_keeps_artifact() {
            let (state, id) = setup("credit-build-validation", "p3_stale_delivery");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let doc = build_document(&state, &id);
            let artifact_id = doc["artifactVersionId"].as_str().unwrap().to_string();
            let digest = artifact_digest(&state, &artifact_id);
            apply_requirement(&state, &id, "流动性数据口径变化", &["liq".into()]).unwrap();
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            assert_eq!(
                artifact_digest(&state, &artifact_id),
                digest,
                "旧交付内容不得被改写"
            );
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "NEEDS_REVIEW");
            assert!(
                crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id)
                    .is_err(),
                "stale delivery must not be confirmed"
            );
        }

        #[test]
        fn cross_module_conflict_blocks_assembly_and_layout_revision_keeps_results() {
            let (state, id) = setup("credit-build-validation", "p3_conflict");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            establish_delegated_plan(
                &state,
                &id,
                json!([
                    {"nodeId":"a","title":"A 模块","moduleId":"liquidity","assignee":"financial-analyst","deps":[]},
                    {"nodeId":"b","title":"B 模块（内部计算）","moduleId":"liquidity","assignee":"financial-analyst","deps":[],"deliveryRequired":false}
                ]),
            );
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[
                    {"nodeId":"a","title":"A 模块","assignee":"main","moduleId":"liquidity","deps":[],
                     "ownerBasis":"takeover","decisionReason":"机制回归用例固定由主 Agent 执行",
                     "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"回归用例固定由主 Agent 执行以覆盖冲突检查"}],
                     "takeover": takeover_from_failed(&state, &id, "financial-analyst", "a")},
                    {"nodeId":"b","title":"B 模块（内部计算）","assignee":"main","moduleId":"liquidity","deps":[],"deliveryRequired":false,
                     "ownerBasis":"takeover","decisionReason":"内部计算步骤由主 Agent 执行",
                     "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"回归用例固定由主 Agent 执行以覆盖冲突检查"}],
                     "takeover": takeover_from_failed(&state, &id, "financial-analyst", "b")}
                ]}),
            )
            .unwrap();
            let f1 = confirmed_metric_value(
                &state,
                &id.task_id,
                &id.execution_id,
                "c1",
                "ce1",
                "financials.metrics.current_ratio.latest",
                1.21,
            );
            let f2 = confirmed_metric_value(
                &state,
                &id.task_id,
                &id.execution_id,
                "c2",
                "ce2",
                "financials.metrics.current_ratio.latest",
                1.30,
            );
            let a = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"a","summary":"A 模块","content":{"body":"流动比率 1.21"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[f1]}]}),
            )
            .unwrap();
            let b = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"b","summary":"B 模块","content":{"body":"流动比率 1.30"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[f2]}]}),
            )
            .unwrap();
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"冲突文档","resultIds":[a["resultId"], b["resultId"]]}),
            )
            .unwrap_err();
            assert!(error.to_string().contains("业务冲突"), "{error}");

            let first = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"单模块文档","resultIds":[a["resultId"]]}),
            )
            .unwrap();
            let second = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"单模块文档（排版修订）","resultIds":[a["resultId"]]}),
            )
            .unwrap();
            assert_ne!(first["deliverableId"], second["deliverableId"]);
            assert_eq!(
                deliverable_status(&state, first["deliverableId"].as_str().unwrap()),
                "SUPERSEDED"
            );
            let second_row = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT revision_of,result_refs FROM deliverables WHERE id=?",
                        params![second["deliverableId"].as_str().unwrap()],
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(second_row["revision_of"], first["deliverableId"]);
            assert_eq!(
                second_row["result_refs"],
                first["resultRefs"].to_string().as_str().replace("\"", "\"")
            );
            assert_eq!(second["resultRefs"][0]["resultId"], a["resultId"]);
        }

        #[test]
        fn operation_delivery_requires_a_real_completed_receipt() {
            let (state, id) = setup("credit-build-validation", "p3_operation");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"operation","title":"提交申请","receipt":{"toolCallId":"fake"}}),
            )
            .unwrap_err();
            assert!(error.to_string().contains("不存在"), "{error}");
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,created_at,completed_at)
                         VALUES ('tc_receipt',?,'exec_main','af.plugin_call','{}','COMPLETED',?,?,?)",
                        params![
                            id.task_id,
                            json!({"state":"SUCCEEDED","operationId":"op-1"}).to_string(),
                            now(),
                            now()
                        ],
                    )?;
                    tx.tx.execute(
                        "UPDATE tool_calls SET operation_id='op-1', connection_id='conn-1' WHERE id='tc_receipt'",
                        [],
                    )?;
                    Ok(())
                })
                .unwrap();
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"operation","title":"提交申请","receipt":{"toolCallId":"tc_receipt"}}),
            )
            .unwrap();
            assert_eq!(out["status"], "DELIVERED");
            let content: Value = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT content FROM deliverables WHERE id=?",
                        params![out["deliverableId"].as_str().unwrap()],
                    )
                })
                .unwrap()
                .and_then(|row| serde_json::from_str(row["content"].as_str().unwrap_or("{}")).ok())
                .unwrap();
            assert_eq!(content["receipt"]["toolCallId"], "tc_receipt");
            assert_eq!(content["receipt"]["state"], "COMPLETED");
        }

        #[test]
        fn review_allowed_literals_cannot_exempt_business_numbers() {
            let (state, id) = setup("credit-build-validation", "p3_review_allowlist");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_allow",
                "ev_allow",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 999。","allowedLiterals":["999"]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(
                module.is_err(),
                "pure numeric allowedLiterals exempted a business value: {module:?}"
            );
            let clean = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 1.21。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let answer = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","title":"答复","text":"流动比率为 999。",
                    "allowedLiterals":["999"],"resultIds":[clean["resultId"]]}),
            );
            assert!(
                answer.is_err(),
                "answer allowedLiterals exempted an unverified value: {answer:?}"
            );
        }

        #[test]
        fn module_claim_placeholders_resolve_before_publication() {
            let (state, id) = setup("credit-build-validation", "p3_claim_placeholder");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_placeholder",
                "ev_placeholder",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 {{claim:financials.metrics.current_ratio.latest}}。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[module["resultId"]]}),
            )
            .unwrap();
            let text = document_text(&state, &doc);
            assert!(text.contains("1.21"), "resolved value missing: {text}");
            assert!(
                !text.contains("{{claim:"),
                "placeholder leaked into document: {text}"
            );

            let bad = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 {{claim:missing.metric}}。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(bad.is_err(), "unresolved placeholder was accepted: {bad:?}");
        }

        #[test]
        fn review_allowed_literals_are_typed_and_sourced() {
            let (state, id) = setup("credit-build-validation", "p3_review_sentence_literal");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_sentence",
                "ev_sentence",
                "financials.metrics.current_ratio.latest",
            );
            let sentence = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 999。","allowedLiterals":["流动比率为 999"]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(
                sentence.is_err(),
                "business sentence exempted an unverified value: {sentence:?}"
            );
            let missing_source = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 1.21。","allowedLiterals":[{"type":"date","value":"2024-01-01"}]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(
                missing_source.is_err(),
                "structured literal without provenance accepted: {missing_source:?}"
            );

            // Typed, sourced date/identifier exemptions remain usable.
            let (state, id) = setup("credit-build-validation", "p3_review_typed_literal");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_typed",
                "ev_typed",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"报告日期 2024-01-01，编号 HK-2024-7。流动比率为 1.21。",
                        "allowedLiterals":[
                            {"type":"date","value":"2024-01-01","source":"年报封面"},
                            {"type":"identifier","value":"HK-2024-7","source":"材料第 3 页"}
                        ]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[module["resultId"]]}),
            )
            .unwrap();
            let text = document_text(&state, &doc);
            assert!(text.contains("2024-01-01"));
            assert!(text.contains("HK-2024-7"));
            assert!(text.contains("1.21"));
        }

        #[test]
        fn document_must_include_required_metric_value() {
            let (state, id) = setup("credit-build-validation", "p3_document_metric");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_doc_metric",
                "ev_doc_metric",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算，见证据",
                    "content":{"body":"指标已核算，结论见证据引用。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[module["resultId"]]}),
            );
            assert!(
                out.is_err(),
                "document omitted the required metric value: {out:?}"
            );
            assert!(out.unwrap_err().to_string().contains("已核验指标"));
        }

        #[test]
        fn review_dependency_is_not_content_coverage() {
            let (state, id) = setup("credit-build-validation", "p3_review_coverage");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("a", &[]), own_node("b", &["a"])]}),
            )
            .unwrap();
            let a = self_body(&state, &id, "a", "必须交付的财务分析正文");
            let b = self_body(&state, &id, "b", "依赖财务分析的综合结论");
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[b["resultId"]]}),
            );
            assert!(
                out.is_err(),
                "dependency silently replaced required content coverage: {out:?} (a={})",
                a["resultId"]
            );

            // A separate task can explicitly declare the upstream as internal.
            let (state, id) = setup("credit-build-validation", "p3_review_coverage_internal");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut a = own_node("a", &[]);
            a["deliveryRequired"] = json!(false);
            tool_plan(&state, &id, &json!({"nodes":[a, own_node("b", &["a"])]})).unwrap();
            self_body(&state, &id, "a", "内部财务计算步骤");
            let b = self_body(&state, &id, "b", "仅综合结论作为交付正文");
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[b["resultId"]]}),
            );
            assert!(
                out.is_ok(),
                "explicitly internal upstream should not be required in the document: {out:?}"
            );
        }

        fn document_text(state: &AppState, doc: &Value) -> String {
            String::from_utf8(
                state
                    .blobs
                    .read(&artifact_digest(
                        state,
                        doc["artifactVersionId"].as_str().unwrap(),
                    ))
                    .unwrap(),
            )
            .unwrap()
        }

        fn metric_result(state: &AppState, id: &ExecIdentity, body: &str) -> Result<Value> {
            tool_plan(
                state,
                id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                state,
                &id.task_id,
                &id.execution_id,
                "f_review",
                "ev_review",
                "financials.metrics.current_ratio.latest",
            );
            seed_legacy_self_result(
                state,
                id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":body,"data":{"current_ratio":1.21}},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
        }

        #[test]
        fn review_non_document_must_not_finish_pending_work() {
            let (state, id) = setup("credit-build-validation", "p3_review_pending");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut required = task_node("required_analysis");
            required["deliveryRequired"] = json!(true);
            tool_plan(&state, &id, &json!({"nodes":[required]})).unwrap();
            let delivered = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","text":"任务已完成，可以交付"}),
            );
            let status = task_row(&state.db, &id.task_id).unwrap()["status"].clone();
            assert!(
                delivered.is_err() || status != "DELIVERED",
                "pending delegated work was skipped: {delivered:?}; task={status}"
            );
        }

        #[test]
        fn review_calculation_cannot_replace_verified_value_at_delivery() {
            let (state, id) = setup("credit-build-validation", "p3_review_calc_override");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let module = metric_result(&state, &id, "流动比率为 1.21。").unwrap();
            let delivered = tool_deliver(
                &state,
                &id,
                &json!({"form":"calculation","resultIds":[module["resultId"]],
                    "text":"流动比率为 999，已核验无误。","data":{"current_ratio":999}}),
            );
            assert!(delivered.is_err(), "unverified 999 accepted: {delivered:?}");
        }

        #[test]
        fn review_document_must_not_omit_required_completed_module() {
            let (state, id) = setup("credit-build-validation", "p3_review_omit");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("a", &[]), own_node("b", &[])]}),
            )
            .unwrap();
            let a = self_body(&state, &id, "a", "第一项必需交付正文");
            self_body(&state, &id, "b", "第二项必需交付正文");
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[a["resultId"]]}),
            );
            assert!(
                out.is_err(),
                "document omitted a required completed module: {out:?}"
            );
        }

        #[test]
        fn review_module_body_must_match_confirmed_calculation() {
            let (state, id) = setup("credit-build-validation", "p3_review_bad_body");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let module = metric_result(&state, &id, "流动比率为 999，数据已核验。");
            assert!(
                module.is_err(),
                "unchecked body contradicted verified claim: {module:?}"
            );
        }

        #[test]
        fn review_quote_in_actual_module_body_must_be_usable() {
            let (state, id) = setup("credit-build-validation", "p3_review_content_quote");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut node = own_node("a", &[]);
            node["standards"] = json!([{"id":"S","requirement":"说明实际材料检查结论"}]);
            tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
            let result = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"a","summary":"检查已完成",
                    "content":{"body":"本次已核对全部材料主体和期间一致。"},
                    "standardResponses":[{"standardId":"S","status":"met","location":"正文","quote":"本次已核对全部材料主体和期间一致。"}]}),
            );
            assert!(
                result.is_ok(),
                "actual content body quote rejected: {result:?}"
            );
        }

        #[test]
        fn review_upstream_revision_must_block_confirmation_of_downstream_document() {
            let (state, id) = setup("credit-build-validation", "p3_review_transitive");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut a = own_node("a", &[]);
            a["deliveryRequired"] = json!(false);
            tool_plan(&state, &id, &json!({"nodes":[a, own_node("b", &["a"])]})).unwrap();
            self_body(&state, &id, "a", "第一版基础数据");
            let b = self_body(&state, &id, "b", "基于第一版基础数据形成的最终说明");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[b["resultId"]]}),
            )
            .unwrap();
            self_body(&state, &id, "a", "已纠正基础数据的第二版");
            assert!(
                valid_result_for_node(&state.db.read_conn(), &id.task_id, "b")
                    .unwrap()
                    .is_none()
            );
            let status = deliverable_status(&state, doc["deliverableId"].as_str().unwrap());
            let confirmed = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            );
            assert!(
                status == "NEEDS_REVIEW" && confirmed.is_err(),
                "invalid dependent module can still be confirmed: status={status}, confirm={confirmed:?}"
            );
        }

        #[test]
        fn review_replan_must_invalidate_previously_assembled_document() {
            let (state, id) = setup("credit-build-validation", "p3_review_replan");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut a = own_node("a", &[]);
            tool_plan(&state, &id, &json!({"nodes":[a.clone()]})).unwrap();
            let r = self_body(&state, &id, "a", "原有主体的交付内容");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[r["resultId"]]}),
            )
            .unwrap();
            a["inputs"] = json!({"entity":"另一主体","period":"2025"});
            tool_plan(&state, &id, &json!({"nodes":[a]})).unwrap();
            let confirmed = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            );
            assert!(
                confirmed.is_err(),
                "document using replaced contract can still be confirmed: {confirmed:?}"
            );
        }

        #[test]
        fn review_nested_business_failure_is_not_successful_operation() {
            let (state, id) = setup("credit-build-validation", "p3_review_operation");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let receipt = json!({"pluginId":"p","operationId":"lookup","connectionId":"c","httpStatus":200,
                "effect":"read","result":{"state":"FAILED","success":false,"error":"business rejected"},"digest":"fixture"});
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,created_at,completed_at) VALUES ('tc_bad',?,?,'af.plugin_call','{}','COMPLETED',?,?,?)",
                        params![id.task_id, id.execution_id, receipt.to_string(), now(), now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            let delivered = tool_deliver(
                &state,
                &id,
                &json!({"form":"operation","title":"操作成功回执","receipt":{"toolCallId":"tc_bad"}}),
            );
            assert!(
                delivered.is_err(),
                "HTTP completion was mistaken for business success: {delivered:?}"
            );
        }

        #[test]
        fn review_evidence_only_module_must_keep_reference_index() {
            let (state, id) = setup("credit-build-validation", "p3_review_evidence");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut node = own_node("a", &[]);
            node["standards"] = json!([{"id":"S","requirement":"说明材料核查依据"}]);
            tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES ('ev_only',?,'artv_test','page 1','材料来源原文','frozen-digest',?)",
                        params![id.task_id, now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            let r = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"a","summary":"完成材料核对","content":{"body":"根据材料来源完成核查。"},
                    "standardResponses":[{"standardId":"S","status":"met","evidenceRefs":["ev_only"]}]}),
            )
            .unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[r["resultId"]]}),
            )
            .unwrap();
            let text = document_text(&state, &doc);
            assert!(
                !text.contains("本次交付未引用外部材料"),
                "real frozen evidence omitted from reference index: {text}"
            );
        }

        #[test]
        fn review_reverting_title_must_not_return_superseded_delivery() {
            let (state, id) = setup("credit-build-validation", "p3_review_idempotence");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let r = self_body(&state, &id, "a", "已核验的模块正文");
            let args = json!({"form":"document","title":"原始标题","resultIds":[r["resultId"]]});
            let first = tool_deliver(&state, &id, &args).unwrap();
            tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"另一个标题","resultIds":[r["resultId"]]}),
            )
            .unwrap();
            let third = tool_deliver(&state, &id, &args).unwrap();
            let status = deliverable_status(&state, third["deliverableId"].as_str().unwrap());
            assert!(
                matches!(status.as_str(), "READY" | "DELIVERED"),
                "reverting title returned unusable superseded delivery {} (original {}), status={status}",
                third["deliverableId"],
                first["deliverableId"]
            );
        }

        /// Seeds an isolated database for the phase-three browser acceptance.
        /// Run with AF_PHASE3_DATA=<disposable dir>.
        #[test]
        #[ignore]
        fn phase_three_ui_fixture() {
            let Some(dir) = std::env::var_os("AF_PHASE3_DATA") else {
                return;
            };
            let dir = std::path::PathBuf::from(dir);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).unwrap();
            }
            let (state, id) = setup_in(&dir, "credit-build-validation", "task_phase3_ui");
            force_legacy_delivery(&state, &id.task_id);
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE tasks SET title=?, goal=? WHERE id=?",
                        params![
                            "流动性交付（文档）",
                            "验证只组装已定稿模块的交付",
                            id.task_id
                        ],
                    )?;
                    Ok(())
                })
                .unwrap();
            main_execution(&state, &id);
            let doc = build_document(&state, &id);
            assert_eq!(doc["status"], "READY");
            drop(state);

            let (state, answer_id) =
                setup_in(&dir, "credit-build-validation", "task_phase3_answer");
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE tasks SET title=?, goal=? WHERE id=?",
                        params![
                            "单指标直接答复",
                            "验证非文档交付不生成报告",
                            answer_id.task_id
                        ],
                    )?;
                    Ok(())
                })
                .unwrap();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                         VALUES ('exec_main_answer',?,'sess_main_answer','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                        params![answer_id.task_id, now(), now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            let answer_identity = ExecIdentity {
                execution_id: "exec_main_answer".into(),
                ..answer_id.clone()
            };
            tool_deliver(
                &state,
                &answer_identity,
                &json!({"form":"answer","title":"直接答复","text":"本次仅解释流动比率的计算方法，不提供企业指标或生成报告。"}),
            )
            .unwrap();
            let now = now();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO local_users (id,username,display_name,password_salt,password_hash,created_at) VALUES (?,?,?,?,?,?)",
                        params![
                            "user_phase3",
                            "phase3",
                            "第三阶段验收",
                            "phase3salt",
                            crate::auth::hash_password("phase3-acceptance-only", "phase3salt"),
                            now
                        ],
                    )?;
                    for task in [&id.task_id, &answer_id.task_id] {
                        tx.tx.execute(
                            "UPDATE tasks SET owner_id='user_phase3' WHERE id=?",
                            params![task],
                        )?;
                        for permission in ["view", "operate", "audit"] {
                            tx.tx.execute(
                                "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                                params![task, "user_phase3", permission],
                            )?;
                        }
                    }
                    Ok(())
                })
                .unwrap();
            println!("phase three fixture written to {}", dir.display());
        }

        #[test]
        fn delivery_survives_restart_and_is_idempotent() {
            let dir = std::env::temp_dir()
                .join(format!("af-p3-restart-{}", uuid::Uuid::new_v4().simple()));
            let (state, id) = setup_in(&dir, "credit-build-validation", "p3_restart");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let args =
                json!({"form":"answer","title":"重启验收","text":"这是一份重启后仍应存在的交付。"});
            let first = tool_deliver(&state, &id, &args).unwrap();
            let deliverable_id = first["deliverableId"].as_str().unwrap().to_string();
            drop(state);

            let config =
                crate::config::load_config(Some(dir.join("af.yaml").to_str().unwrap()), None)
                    .unwrap();
            let state = AppState::new(config).unwrap();
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "DELIVERED");
            assert_eq!(snap["deliverables"].as_array().unwrap().len(), 1);
            let again = tool_deliver(&state, &id, &args).unwrap();
            assert_eq!(again["status"], "EXISTING");
            assert_eq!(again["deliverableId"], deliverable_id);
            let count: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM deliverables WHERE task_id=?",
                        params![id.task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(count, 1, "restart must not duplicate a delivery");
        }

        #[test]
        fn review_confirm_requires_current_plan_and_no_business_question() {
            let (state, id) = setup("credit-build-validation", "sr_fix_confirm");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let result = self_body(&state, &id, "a", "已核验正文");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("a", &[]), own_node("new_required", &[])]}),
            )
            .unwrap();
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            let error = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("未完成模块")
                    || error.to_string().contains("NEEDS_REVIEW")
                    || error.to_string().contains("需要复核")
                    || error.to_string().contains("当前状态"),
                "{error}"
            );
            assert_ne!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );

            let (state, id) = setup("credit-build-validation", "sr_fix_question");

            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let result = self_body(&state, &id, "a", "已核验正文");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            state.db.write(|tx| { tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,expires_at,created_at) VALUES ('sr_q',?,?,'question','PENDING','确认口径','未确认',?,?)", params![id.task_id,id.execution_id,now(),now()])?; Ok(()) }).unwrap();
            let error = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            )
            .unwrap_err();
            assert!(error.to_string().contains("待答复"), "{error}");
        }

        #[test]
        fn review_rework_updates_delivery_and_task_before_revalidation() {
            let (state, id) = setup("credit-build-validation", "sr_fix_rework");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
            let digest = node_standard(&state, &id.task_id, "a");
            child_execution(
                &state,
                &id.task_id,
                "child",
                "financial-analyst",
                "a",
                &digest,
            );
            let child = ExecIdentity {
                execution_id: "child".into(),
                role: "financial-analyst".into(),
                ..id.clone()
            };
            let mut submission = quote_submission("完整的已核验业务正文");
            submission["content"] = json!({"body":"已核验正文"});
            let result = tool_submit_result(&state, &child, &submission).unwrap();
            accept_standard(&state, &id, &result).unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            )
            .unwrap();
            tool_review_result(&state, &id, &json!({"resultId":result["resultId"],"decision":"rework","reworkItems":[{"standardId":"S","location":"正文","issue":"判断错误","expectedChange":"修订"}]})).unwrap();
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            assert_ne!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );
            assert!(crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap()
            )
            .is_err());
        }

        #[test]
        fn review_replan_supersedes_removed_pending_result() {
            let (state, id) = setup("credit-build-validation", "sr_fix_replan");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
            let digest = node_standard(&state, &id.task_id, "a");
            child_execution(
                &state,
                &id.task_id,
                "old_child",
                "financial-analyst",
                "a",
                &digest,
            );
            let child = ExecIdentity {
                execution_id: "old_child".into(),
                role: "financial-analyst".into(),
                ..id.clone()
            };
            let mut submission = quote_submission("旧计划提交正文已完成");
            submission["content"] = json!({"body":"旧计划提交"});
            let pending = tool_submit_result(&state, &child, &submission).unwrap();
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("replacement", &[])]}),
            )
            .unwrap();
            let replacement = self_body(&state, &id, "replacement", "替代计划已核验");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[replacement["resultId"]]}),
            )
            .unwrap();
            assert_eq!(doc["status"], "READY");
            let review: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT review_state FROM execution_results WHERE id=?",
                        params![pending["resultId"].as_str().unwrap()],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(review, "SUPERSEDED");
            assert!(tool_review_result(
                &state,
                &id,
                &json!({"resultId":pending["resultId"],"decision":"accept"})
            )
            .is_err());
        }

        #[test]
        fn review_material_revision_invalidates_results_and_delivery() {
            let (state, id) = setup("credit-build-validation", "sr_fix_material");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let upload = |body: &str| {
                crate::materials::upload(
                    &state.db,
                    &state.blobs,
                    &id.task_id,
                    "user_test",
                    "source.txt",
                    Some("text/plain"),
                    body.as_bytes(),
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            let original = upload("流动比率 1.21");
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            state.db.write(|tx| { tx.tx.execute("UPDATE evidence SET material_version_id=?, quote='流动比率 1.21' WHERE id='e'", params![original["materialVersionId"].as_str().unwrap()])?; Ok(()) }).unwrap();
            let result = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            upload("更正后流动比率 9.99");
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            assert!(crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap()
            )
            .is_err());
        }

        #[test]
        fn review_structured_signed_and_unit_values_are_checked() {
            let (state, id) = setup("credit-build-validation", "sr_fix_numbers");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            let response =
                json!([{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]);
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍","checks":[{"item":"流动比率","value":999}]},"standardResponses":response})).is_err());
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍","data":{"currentRatio":999}},"standardResponses":response})).is_err());
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 -1.21%，收入 1.21 元"},"standardResponses":response})).is_err());
            assert!(!crate::delivery::conflicting_numbers(
                &json!({"body":"营业收入 2025 元"}),
                &[],
                &[]
            )
            .is_empty());
            let c = |value: f64, unit: &str| json!({"metric":"revenue","value":value,"unit":unit,"period":"2025","entity":"A","scope":"合并"});
            assert!(!crate::delivery::claim_conflicts(&[
                ("a".into(), vec![c(1.0, "cny")]),
                ("b".into(), vec![c(1.0, "cny_10k")])
            ])
            .is_empty());
            assert!(crate::delivery::claim_conflicts(&[
                ("a".into(), vec![c(10000.0, "cny")]),
                ("b".into(), vec![c(1.0, "cny_10k")])
            ])
            .is_empty());
        }

        #[test]
        fn review_adoption_is_required_once_modules_exist() {
            let (state, id) = setup("credit-build-validation", "sr_fix_adopt");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
            assert!(tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","text":"流动比率 999 倍"})
            )
            .is_err());
            assert!(tool_deliver(
                &state,
                &id,
                &json!({"form":"material_check","checks":[{"item":"比率","value":999}]})
            )
            .is_err());
        }

        #[test]
        fn review_titles_multi_metrics_and_module_constraints_are_enforced() {
            let (state, id) = setup("credit-build-validation", "sr_fix_binding");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            let result = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
            let legacy = tool_report_render(&state, &id, &json!({"title":"旧报告","sections":[]}))
                .unwrap_err();
            assert!(
                legacy.to_string().contains("模块化")
                    || legacy.to_string().contains("LEGACY_PATH_BLOCKED")
                    || legacy.to_string().contains("sections required"),
                "{legacy}"
            );
            assert!(tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"标题\n## 注入","resultIds":[result["resultId"]]})
            )
            .is_err());

            let node = json!({"nodeId":"both","title":"两指标","assignee":"main","ownerBasis":"no-specialist",
                "decisionReason":"测试夹具：自定标准的指标核对不属模块专业分析",
                "standards":[{"id":"BOTH","requirement":"必须提供两个指标","metrics":["financials.metrics.current_ratio.latest","financials.revenue"]}]});
            tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"both","summary":"只有一个指标","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"BOTH","status":"met","findingRefs":[fid]}]})).is_err());

            let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
            let mut dependent = (*effective).clone();
            dependent.build_report.as_mut().unwrap().retained_modules[0].depends_on =
                vec!["upstream".into()];
            assert!(crate::task_contract::build_spec(
                &dependent,
                &id.task_id,
                &metric_node(&state, &id, "main"),
                1
            )
            .is_err());
            let mut changed = (*effective).clone();
            changed.build_report.as_mut().unwrap().retained_modules[0]
                .requires_independent_review = true;
            assert!(crate::task_contract::build_spec(&changed, &id.task_id, &json!({"nodeId":"custom","assignee":"main","standards":[{"id":"MY","requirement":"自定义"}]}), 1).is_err());
        }

        #[test]
        fn review_no_plan_requirement_and_delivery_status_aggregate() {
            let (state, id) = setup("credit-build-validation", "sr_fix_direct");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let answer =
                tool_deliver(&state, &id, &json!({"form":"answer","text":"原答复"})).unwrap();
            apply_requirement(&state, &id, "更改主体和期间", &[]).unwrap();
            assert_eq!(state.db.requirement_version(&id.task_id).unwrap(), 2);
            assert_eq!(
                deliverable_status(&state, answer["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );

            let (state, id) = setup("credit-build-validation", "sr_fix_mask");

            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let result = self_body(&state, &id, "a", "正文");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "REVIEWING"
            );
            let _ = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","text":"文档已准备好","resultIds":[result["resultId"]]}),
            );
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "READY"
            );
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "REVIEWING"
            );
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "AWAITING_USER_REVIEW");
        }

        #[test]
        fn review_concurrent_requirement_change_blocks_result_write() {
            let (state, id) = setup("credit-build-validation", "sr_fix_concurrent");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
            let digest = node_standard(&state, &id.task_id, "a");
            child_execution(
                &state,
                &id.task_id,
                "child_concurrent",
                "financial-analyst",
                "a",
                &digest,
            );
            let child = ExecIdentity {
                execution_id: "child_concurrent".into(),
                role: "financial-analyst".into(),
                ..id.clone()
            };
            state.db.write(|tx| {
                tx.tx.execute(
                    "CREATE TRIGGER sr_bump_requirement BEFORE INSERT ON execution_results
                     BEGIN UPDATE tasks SET requirement_version=requirement_version+1 WHERE id=NEW.task_id; END",
                    [],
                )?;
                Ok(())
            }).unwrap();
            let mut submission = quote_submission("完整的已核验业务正文");
            submission["content"] = json!({"body":"完整的已核验业务正文"});
            let error = tool_submit_result(&state, &child, &submission).unwrap_err();
            assert!(
                error.to_string().contains("需求在结果写入期间已变化"),
                "{error}"
            );
            let count: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM execution_results WHERE task_id=?",
                        params![id.task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(count, 0, "the whole result write must roll back");
        }

        #[test]
        fn review_document_must_satisfy_frozen_template() {
            let (state, id) = setup("food-cold-chain", "sr_fix_template");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            establish_delegated_plan(
                &state,
                &id,
                json!([{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]}]),
            );
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"main","deps":[],
                    "ownerBasis":"takeover","decisionReason":"机制回归用例固定由主 Agent 执行",
                    "candidateRoles":[{"role":"domain-reviewer","fit":"fit","note":"回归用例固定由主 Agent 执行以覆盖模板校验"}],
                    "takeover": takeover_from_failed(&state, &id, "domain-reviewer", "assessment")}]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_template",
                "e_template",
                "coldchain.temperature.max",
            );
            let result = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"assessment","summary":"温度验收完成",
                    "content":{"body":"最高温度 {{claim:coldchain.temperature.max}}，规则判定 fail。"},
                    "standardResponses":[{"standardId":"OB-FOOD-COLD-CHAIN","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("冻结模板") || error.to_string().contains("模板表格"),
                "{error}"
            );
        }

        #[test]
        fn review_chart_definition_renders_a_data_table() {
            let markdown = crate::delivery::module_markdown(
                &json!({"charts":[{"title":"趋势图","metrics":["ratio"],"series":[{"name":"比率","data":[1.21,2.34]}]}]}),
            );
            assert!(markdown.contains("| 系列 | 序号 | 值 |"));
            assert!(markdown.contains("| 比率 | 1 | 1.21 |"));
            assert!(markdown.contains("| 比率 | 2 | 2.34 |"));
        }
    }
}
