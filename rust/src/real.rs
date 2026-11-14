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
        Self { id: new_id("msg"), created_at: now(), revision: 0, blocks: Default::default() }
    }
    fn update(&mut self, index: usize, channel: &str, text: &str, replace: bool) {
        self.revision += 1;
        let block = self.blocks.entry((index, channel.to_string())).or_default();
        if replace { *block = text.to_string(); } else { block.push_str(text); }
    }
    fn text(&self, channel: &str) -> String {
        self.blocks.iter().filter(|((_, c), _)| c == channel)
            .map(|(_, text)| text.as_str()).collect()
    }
}

fn persist_live_message(db: &Db, task_id: &str, execution_id: &str, live: &LiveMessage,
    text: &str, thinking: &str, complete: bool) -> Result<Option<i64>> {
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
    processes: Mutex<HashMap<String, Arc<PiProcess>>>,
    delegate_lock: Mutex<()>,
}

impl RealRuntime {
    pub fn new() -> Self {
        Self {
            processes: Mutex::new(HashMap::new()),
            delegate_lock: Mutex::new(()),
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
        let current = state.scenarios.export_current().unwrap_or_else(|_| json!({}));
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
        let role_def = effective
            .roles
            .get(role)
            .cloned()
            .unwrap_or_else(|| crate::scenario::schema::EffectiveRole {
                id: role.to_string(),
                name: role.to_string(),
                enabled: true,
                ..Default::default()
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
                if entry.kind.is_empty() { "未分类" } else { entry.kind.as_str() },
                if entry.authority.is_empty() { "authority 未定" } else { entry.authority.as_str() },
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
                    if rule.authority.is_empty() { "?" } else { rule.authority.as_str() },
                    if rule.status.is_empty() { "pending" } else { rule.status.as_str() },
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
- 需要用户决定时使用 af_ask_user；确认业务口径时传 factKey。\n\
- 主 Agent：先用 af_plan 提交 DAG，再用 af_delegate 委派专业 Agent；子结果用 af_review_result 验收；最后用 af_report_render 渲染报告。\n\
- 主 Agent 是所有用户消息的默认承接者。用户运行中插入的消息会以 steer 送达；你结合完整上下文判断是回答、定向补充还是需求变更，不要依赖关键词。\n\
- 进度类问题用 af_progress_snapshot 读取全局进度后汇总回答，不要向子 Agent 群发。\n\
- 判断为需求变更时调用 af_apply_requirement：content 必填，affectedNodes 传受影响节点或角色；服务端会做下游闭包和返工。不要只口头答应。\n\
- 子 Agent：完成分配范围后用 af_submit_result 提交 findings、evidenceRefs 和 unresolved；不要声称已经验收。用户直接 @ 你时只回答/执行当前请求，不擅自修改已验收结果。\n\
- 公开年报和公开数据要主动检索；网络错误可换来源或重试，不要要求用户补件。\n\
- 报告正文中的数字必须用 `{{{{claim:<metric>}}}}` 占位符引用已核实 claim（双层花括号，不是单层）；服务端会替换为核对过的值并在替换后拒绝任何其他数字（年份除外）。确有必须出现的字面数字，用 allowedLiterals 显式列出。
- 对话进度简洁；报告须充分论证，包含比较表、图注和局限，不可用摘要代替完整分析。长报告逐章 af_report_render(draft=true) 保存，最后 useDraft=true、sections=[] 合成；图用 charts 的核实 metrics 或定性 flow。\n\n## 本执行可用工具\n{}\n",
            role_def.prompt.trim(),
            tool_lines
        );
        if !knowledge.trim().is_empty() {
            prompt.push_str("\n## 场景知识（只读）");
            prompt.push_str(&knowledge);
        }
        if !skipped.is_empty() {
            prompt.push_str(&format!(
                "\n\n（另有 {} 条知识未注入上下文，需要时用 af_knowledge_read 按 ID 读取：{}）",
                skipped.len(),
                skipped.iter().take(20).cloned().collect::<Vec<_>>().join("、")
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
            prompt.push_str("\n\n## 报告模板（章节 key 必须一致）\n");
            prompt.push_str(&template);
            prompt.push_str(&format!("\n\n交付校验要求：{}", serde_json::to_string(&effective.delivery.sections).unwrap_or_default()));
            if !effective.delivery.obligations.is_empty() { prompt.push_str("\n业务履约清单由领域包冻结。先用 af_context_read(section=obligations) 分页读取，按 owner 委派。长章用 af_report_render(stage=true) 按小节 appendBody、逐批 assessments 保存未校验片段，最后 useDraft=true 全量校验发布，避免长输出截断。每章 assessments 逐项提交 obligationId/status/analysis/creditImpact/nextAction，缺口必须有 reason；清单声明 assessmentFields 时必须按允许值填写 review；未核实的数值或事件不能标 supported。定性事项附 findingIds 且引用规定知识。已有结果必须写入正文，已有输入必须完成计算。af_report_render(assessOnly=true,title=预检,sections=[]) 可检查未闭环事项，不生成报告。"); }
        }
        if !effective.business.name.trim().is_empty() {
            prompt.push_str(&format!(
                "\n\n## 业务背景\n{}\n{}",
                effective.business.name, effective.business.goal
            ));
        }
        prompt
    };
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

pub fn spawn_execution(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    initial_prompt: &str,
) -> Result<()> {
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
        command.env("PI_CODING_AGENT_DIR", pi_dir);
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
        tx.audit(task_id, Some(execution_id), Actor::af(), "execution.started", json!({ "role": role, "runtime": "pi" }))?;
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
                    on_record(&state, &task_id, &execution_id, &process, record);
                }
            }
            on_exit(&state, &task_id, &execution_id);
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
    let mut run_state = process
        .run_state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
            tx.tx.execute("UPDATE executions SET run_state='RUNNING', updated_at=? WHERE id=?", params![now(), execution_id])?;
            tx.audit(exec["task_id"].as_str().unwrap_or(""), Some(execution_id), Actor::af(), "execution.running", json!({"reason":"prompt dispatched"}))?;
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
                tx.tx.execute("UPDATE executions SET run_state='IDLE', updated_at=? WHERE id=?", params![now(), execution_id])?;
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
        "agent_start" | "turn_start" | "compaction_start" => {
            *process.run_state.lock().unwrap_or_else(|e| e.into_inner()) = "RUNNING".into();
        }
        "message_start" => {
            if record["message"]["role"].as_str() == Some("assistant") {
                let _ = state.db.write(|tx| {
                    tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'", params![execution_id])?;
                    Ok(())
                });
                *process.current_message.lock().unwrap_or_else(|e| e.into_inner()) = Some(LiveMessage::new());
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
                let mut current = process.current_message.lock().unwrap_or_else(|e| e.into_inner());
                let live = current.get_or_insert_with(LiveMessage::new);
                let index = delta["contentIndex"].as_u64().unwrap_or(0) as usize;
                live.update(index, channel, text, event_type.ends_with("_end"));
                let answer = live.text("text");
                let thinking = live.text("thinking");
                // Commit before publishing: refreshing after a visible token can
                // always recover it. Full channel values make reconnect idempotent.
                match persist_live_message(&state.db, task_id, execution_id, live, &answer, &thinking, false) {
                    Ok(Some(ordinal)) => { let _ = state.delta_hub.send(json!({
                        "taskId": task_id, "executionId": execution_id, "messageId": live.id,
                        "createdAt": live.created_at, "channel": channel, "replace": true,
                        "content": live.text(channel),
                        "message": {"id": live.id, "sender": "assistant", "role": execution_row(&state.db, execution_id).ok().map(|e| e["role"].clone()),
                            "executionId": execution_id, "createdAt": live.created_at, "ordinal": ordinal,
                            "content": answer, "thinking": thinking, "streamState": "streaming", "revision": live.revision},
                    })); }
                    Ok(None) => {}, // A stopped/completed record cannot publish late tokens.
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
                    "UPDATE executions SET run_state='IDLE', updated_at=? WHERE id=?",
                    params![now(), execution_id],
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
            let live = process.current_message.lock().unwrap_or_else(|e| e.into_inner())
                .clone().unwrap_or_else(LiveMessage::new);
            // Some runtimes emit an empty end frame after cancellation. Preserve
            // the last durable channel rather than erasing visible output.
            if text.is_empty() { text = live.text("text"); }
            if thinking.is_empty() { thinking = live.text("thinking"); }
            if !text.is_empty() || !thinking.is_empty() || !live.blocks.is_empty() {
                if let Err(error) = persist_live_message(&state.db, task_id, execution_id, &live, &text, &thinking, true) {
                    tracing::error!(%error, "failed to finalize assistant message");
                }
            }
            if message.get("stopReason").and_then(Value::as_str) == Some("length") {
                // The model hit the output budget (or the request exceeded the
                // window): the turn ends without a tool call and looks "idle".
                // Record it so the UI and the supervisor can tell the difference
                // between "finished" and "truncated".
                let usage = message.get("usage").cloned().unwrap_or_else(|| json!({}));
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
                        }),
                    )?;
                    Ok(())
                });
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

/// Supervisor sweep: catch mains that armed their turn down while their own plan
/// nodes are still open (server restart, lost settle event, tool rejection).
pub fn supervise_idle_mains(state: &AppState) {
    let tasks = match state.db.read(|c| {
        let mut stmt = c.prepare(
            "SELECT t.id, e.id FROM tasks t
               JOIN executions e ON e.task_id = t.id AND e.role = 'main'
              WHERE t.status = 'ACTIVE' AND t.kind = 'business'
                AND e.status = 'ACTIVE' AND e.run_state = 'IDLE'
                AND e.id = (SELECT id FROM executions WHERE task_id = t.id AND role = 'main'
                             ORDER BY created_at DESC, rowid DESC LIMIT 1)",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }) {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "supervisor query failed");
            return;
        }
    };
    for (task_id, execution_id) in tasks {
        nudge_main_if_stuck(state, &task_id, &execution_id);
    }
}

/// A main agent can finish its turn while its own plan nodes are still open
/// (e.g. a tool was rejected and it simply stopped). AF is the supervisor here:
/// it re-prompts main with the outstanding work, bounded so a stuck agent cannot
/// loop forever.
fn maybe_nudge_main(state: &AppState, task_id: &str, execution_id: &str) {
    let Ok(Some(exec)) = state.db.read(|c| {
        get_json(c, "SELECT role, status FROM executions WHERE id=?", params![execution_id])
    }) else {
        return;
    };
    if exec["role"].as_str() != Some("main") {
        return;
    }
    nudge_main_if_stuck(state, task_id, execution_id);
}

/// Explicit human intervention starts a fresh bounded recovery window. Keep
/// historical attempts for audit, but never charge them to a new request.
pub fn supervision_boundary(conn: &rusqlite::Connection, task_id: &str) -> rusqlite::Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM audit_events WHERE task_id=? AND type IN ('message.user','task.recovered','request.answered')",
        params![task_id], |row| row.get(0),
    )?)
}

fn nudge_main_if_stuck(state: &AppState, task_id: &str, execution_id: &str) {
    let boundary = state.db.read(|conn| supervision_boundary(conn, task_id)).unwrap_or(0);
    let Ok(Some(task)) = state.db.read(|c| {
        get_json(
            c,
            "SELECT status, plan_version, stop_epoch FROM tasks WHERE id=?",
            params![task_id],
        )
    }) else {
        return;
    };
    if matches!(
        task["status"].as_str().unwrap_or(""),
        "STOPPING" | "STOPPED" | "DELIVERED"
    ) {
        return;
    }
    // Human decisions must remain blocking. Child review is main's work: the
    // initial notification may have been lost, or main may have settled before
    // reviewing it. Recover that work with the same bounded supervision window.
    let pending: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING'",
                params![task_id],
                |row| row.get(0),
            )
        })
        .unwrap_or(0);
    if pending > 0 {
        return;
    }
    let pending_reviews: Vec<String> = state.db.read(|c| {
        let mut stmt=c.prepare("SELECT r.id,e.role FROM execution_results r JOIN executions e ON e.id=r.execution_id WHERE r.task_id=? AND r.review_state='PENDING' ORDER BY r.created_at,r.rowid")?;
        let rows=stmt.query_map(params![task_id],|row|Ok(format!("- resultId: {} · {}",row.get::<_,String>(0)?,row.get::<_,String>(1)?)))?.collect::<std::result::Result<Vec<_>,_>>()?;
        Ok(rows)
    }).unwrap_or_default();
    let plan_version = task["plan_version"].as_i64().unwrap_or(0);
    // Children still working means main is legitimately idle; only step in when
    // main is the last thing between the plan and the report.
    let children_open: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM plan_nodes
                  WHERE task_id=? AND plan_version=? AND assignee<>'main'
                    AND status NOT IN ('DONE','CANCELLED')",
                params![task_id, plan_version],
                |row| row.get(0),
            )
        })
        .unwrap_or(0);
    if children_open > 0 && pending_reviews.is_empty() {
        return;
    }
    let open_nodes: Vec<String> = state
        .db
        .read(|c| {
            let mut stmt = c.prepare(
                "SELECT node_id, title FROM plan_nodes
                  WHERE task_id=? AND plan_version=? AND assignee='main'
                    AND status NOT IN ('DONE','CANCELLED')",
            )?;
            let rows = stmt
                .query_map(params![task_id, plan_version], |row| {
                    let id: String = row.get(0)?;
                    let title: String = row.get(1)?;
                    Ok(format!("- {} · {}", id, title))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default();
    if open_nodes.is_empty() && pending_reviews.is_empty() {
        return;
    }
    let review_prompt=if pending_reviews.is_empty(){String::new()}else{format!("\n待主 Agent 实质验收的子结果：\n{}\n先用 af_context_read(resultId=...) 核查证据和结论，再调用 af_review_result 接受或返工；不能把提醒视为已验收，也不要在待验收时发布报告。",pending_reviews.join("\n"))};
    // stopReason=length means an output budget was exhausted; it does not prove
    // the input exceeded the context window. Allow one focused continuation,
    // then pause repeated truncation within this human-request window.
    let truncated: i64 = state.db.read(|c| {
        c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND execution_id=? AND type='execution.truncated' AND seq>?", params![task_id, execution_id, boundary], |row| row.get(0))
    }).unwrap_or(0);
    if truncated >= 2 {
        let paused: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.supervision_paused' AND seq>?",
                    params![task_id, boundary],
                    |row| row.get(0),
                )
            })
            .unwrap_or(0);
        if paused == 0 {
            let _ = state.db.write(|tx| {
                tx.audit(
                    task_id,
                    Some(execution_id),
                    Actor::af(),
                    "main.supervision_paused",
                    json!({
                        "reason": "本轮模型输出两次达到长度上限，自动续执行已暂停；请缩小本轮交付范围或调整模型输出预算后继续",
                        "truncatedTurns": truncated,
                    }),
                )?;
                Ok(())
            });
        }
        return;
    }
    let (attempts, last_nudge): (i64, Option<String>) = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*), MAX(occurred_at) FROM audit_events WHERE task_id=? AND type='main.nudged' AND seq>?",
                params![task_id, boundary],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap_or((0, None));
    if attempts >= 10 {
        let paused: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.supervision_paused' AND seq>?",
                    params![task_id, boundary],
                    |row| row.get(0),
                )
            })
            .unwrap_or(0);
        if paused == 0 {
            let _ = state.db.write(|tx| {
                tx.audit(
                    task_id,
                    Some(execution_id),
                    Actor::af(),
                    "main.supervision_paused",
                    json!({ "reason": "自动提醒次数已达上限，AF 不再唤醒主 Agent", "attempts": attempts }),
                )?;
                Ok(())
            });
        }
        return;
    }
    // One nudge per two minutes: a settled agent usually needs a moment to start
    // the next turn, and piling prompts on it only derails the work.
    if let Some(at) = last_nudge.as_deref() {
        let recent = chrono::DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|at| {
                chrono::Utc::now().signed_duration_since(at.with_timezone(&chrono::Utc)).num_seconds()
            })
            .unwrap_or(999);
        if recent < 120 {
            return;
        }
    }
    // After a restart the pi process is gone; re-prompting it is impossible, so
    // recover main (new execution, same frozen scenario) instead of giving up.
    if !state.real.is_running(execution_id) {
        let stale_for = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT updated_at FROM executions WHERE id=?",
                    params![execution_id],
                    |row| row.get::<_, String>(0),
                )
            })
            .ok()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(&at).ok())
            .map(|at| chrono::Utc::now().signed_duration_since(at.with_timezone(&chrono::Utc)))
            .map(|d| d.num_seconds())
            .unwrap_or(0);
        let (recovered, last_recovery): (i64, Option<String>) = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*), MAX(occurred_at) FROM audit_events WHERE task_id=? AND type='main.auto_recovered' AND seq>?",
                    params![task_id, boundary],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap_or((0, None));
        let since_recovery = last_recovery
            .as_deref()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .map(|at| {
                chrono::Utc::now()
                    .signed_duration_since(at.with_timezone(&chrono::Utc))
                    .num_seconds()
            })
            .unwrap_or(999);
        if stale_for > 60 && since_recovery > 180 && recovered < 6 {
            let prompt = format!(
                "【AF 恢复】你上一次的回答中断了。计划里还有 {} 个主 Agent 节点未完成：\n{}\n\n请先用 af_context_read / af_plan_update 了解当前进度，再继续完成剩余节点（必要时调用 af_report_render 生成报告）。任务已完成的部分不要重做。",
                open_nodes.len(),
                format!("{}{}",open_nodes.join("\n"),review_prompt)
            );
            match crate::runtime::resume_main(state, task_id, &prompt) {
                Err(err) => tracing::warn!(task = task_id, error = %err, "supervisor failed to resume main"),
                Ok(()) => {
                let _ = state.db.write(|tx| {
                    tx.audit(
                        task_id,
                        None,
                        Actor::af(),
                        "main.auto_recovered",
                        json!({ "openNodes": open_nodes, "pendingReviews":pending_reviews,"idleSeconds": stale_for }),
                    )?;
                    Ok(())
                });
                }
            }
        }
        return;
    }
    let mut text = format!(
        "【AF 监督提醒】计划里还有 {} 个主 Agent 节点未完成：\n{}\n\n         直接继续执行，不要重新读取上下文或进度（你已经读过）。\n         如果剩余节点是报告渲染：立即调用 af_report_render，长报告可逐章 draft=true 保存，最后 useDraft=true、sections=[] 合成；必须覆盖交付契约全部章节，不能压缩必答分析。正文数字只能用 {{{{claim:<metric>}}}} 引用；         如果上次调用被拒绝，按错误信息修正参数后重试。\n         只有确实需要用户决策时才用 af_ask_user，否则不要结束回合。",
        open_nodes.len(),
        open_nodes.join("\n")
    );
    text.push_str(&review_prompt);
    if truncated > 0 {
        text.push_str("\n上次模型输出达到长度上限，思考已保存但未形成下一次工具调用。这不表示审核完成，也不证明输入超出上下文。请缩小单次动作：只完成下一项必要工具调用，然后逐项推进；复用已验收结论，不重做分析、不一次新增大量指标，不以没有依据的数字填补缺口。");
    }

    if send_prompt(state, execution_id, &text).is_ok() {
        let _ = state.db.write(|tx| {
            tx.audit(
                task_id,
                Some(execution_id),
                Actor::af(),
                "main.nudged",
                json!({ "attempt": attempts + 1, "openNodes": open_nodes,"pendingReviews":pending_reviews }),
            )?;
            Ok(())
        });
    }
}

fn on_exit(state: &AppState, task_id: &str, execution_id: &str) {
    state.real.remove(execution_id);
    let _ = state.db.write(|tx| {
        tx.tx.execute("UPDATE messages SET stream_state='interrupted', stream_revision=stream_revision+1 WHERE execution_id=? AND stream_state='streaming'", params![execution_id])?;
        Ok(())
    });
    let Ok(exec) = execution_row(&state.db, execution_id) else {
        return;
    };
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
        "用户需求：{}\n\n当前可用材料：{}。请先阅读材料和/或使用 af_web_search/af_web_fetch 获取公开来源，然后按场景要求规划并执行。需要用户确认时使用 af_ask_user。",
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
    if nodes.is_empty() {
        bail!("当前任务没有可返工的计划");
    }
    let mut affected = std::collections::HashSet::new();
    if requested.is_empty() {
        // The main agent did not name nodes: re-run every professional part. This is
        // the safe default for a scope-wide requirement change.
        for node in &nodes {
            if node["assignee"].as_str() != Some("main") {
                affected.insert(node["node_id"].as_str().unwrap_or("").to_string());
            }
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
        tx.tx.execute(
            "UPDATE tasks SET requirement_version=requirement_version+1, plan_version=?, status='ACTIVE', updated_at=? WHERE id=?",
            params![new_plan_version, now(), task_id],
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
                    tx.tx.execute(
                        "UPDATE execution_results SET review_state='STALE' WHERE execution_id=? AND review_state='ACCEPTED'",
                        params![exec_id],
                    )?;
                    tx.tx.execute(
                        "UPDATE findings SET state='STALE' WHERE execution_id=? AND state='CONFIRMED'",
                        params![exec_id],
                    )?;
                }
            }
        }
        tx.tx.execute(
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,created_at) VALUES (?,?, 'requirement_change', ?, ?, '[]', 'CONFIRMED', 'user', ?)",
            params![new_id("ctx"), task_id, req, content, now()],
        )?;
        tx.audit(
            task_id,
            None,
            Actor::user("user"),
            "requirement.changed",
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
    let prompt = format!(
        "用户新需求（requirementVersion={}）：{}\n\n【AF 已应用需求变更】已创建 plan v{}；受影响节点：{}；需要重新委派的角色：{}。下游依赖节点已一并重置为 PENDING。\n请直接按新需求委派这些角色；全部验收后用 af_report_render 生成新报告版本，并在消息中说明改动点。",
        outcome.requirement_version,
        content,
        outcome.plan_version,
        outcome.affected.join("、"),
        roles
    );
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
                    let _ = child.kill();
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal tool API
// ---------------------------------------------------------------------------

fn denied_tool(state: &AppState, identity: &ExecIdentity, tool: &str, reason: &str) -> ApiResult<Value> {
    state.db.write(|tx| {
        tx.audit(&identity.task_id, Some(&identity.execution_id), Actor::agent(&identity.execution_id, &identity.role),
            "tool.denied", json!({"toolId": tool, "reason": reason, "generation": identity.generation}))?;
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
            "SELECT e.task_id, e.role, e.generation, e.status, t.status AS task_status, COALESCE(t.kind,'business') AS task_kind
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
        return denied_tool(state, &identity, &tool_id, &format!(
            "tool {} is not granted to this execution",
            tool_id
        ));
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
        "ask_user" => tool_ask_user(state, &identity, &args).await,
        "web_search" => {
            let state = state.clone();
            let args = args.clone();
            match tokio::task::spawn_blocking(move || tool_web_search(&state, &args)).await {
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
        "material_read" => tool_material_read(state, &identity, &args),
        "table_parse" => tool_table_parse(state, &identity, &args),
        "finding_commit" => tool_finding_commit(state, &identity, &args),
        "calculate" => tool_calculate(state, &identity, &args),
        "submit_result" => tool_submit_result(state, &identity, &args),
        "review_result" => tool_review_result(state, &identity, &args),
        "report_render" => tool_report_render(state, &identity, &args),
        "archive_report" => tool_archive_report(state, &identity, &args).await,
        "update_assignment" => tool_update_assignment(state, &identity, &args),
        "recover_execution" => Ok(json!({ "ok": true, "message": "recovery handled by AF" })),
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
    let current = state.scenarios.export_current().unwrap_or_else(|_| json!({}));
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
    let seq = args["draftSeq"].as_i64().unwrap_or_else(|| draft["seq"].as_i64().unwrap_or(0));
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
    let extension_id = args["extensionId"].as_str().or_else(|| args["skillId"].as_str()).unwrap_or("");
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
                for key in args.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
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
    if let Some(secret_ref) = connection["credential_ref"].as_str().filter(|s| !s.is_empty()) {
        let path = state.config.data_dir.join(secret_ref);
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(secret) = serde_json::from_str::<Value>(&text) {
                if let Some(token) = secret["credential"].as_str() {
                    request = request.header("authorization", format!("Bearer {}", token));
                }
            }
        }
    }
    let response = request
        .send()
        .map_err(|e| anyhow!("插件连接失败：{}", e))?;
    let status = response.status().as_u16();
    let body = response.text().unwrap_or_default();
    if !(200..300).contains(&status) {
        bail!("插件返回 HTTP {}", status);
    }
    let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({ "text": body.chars().take(20000).collect::<String>() }));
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

fn tool_plan(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_plan is main-only");
    }
    let nodes = args["nodes"].as_array().cloned().unwrap_or_default();
    if nodes.is_empty() {
        bail!("nodes required");
    }
    let now = now();
    let version: i64 = state.db.write(|tx| {
        let version: i64 = tx.tx.query_row(
            "SELECT COALESCE(MAX(version),0)+1 FROM plan_versions WHERE task_id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        tx.tx.execute(
            "INSERT INTO plan_versions (id,task_id,version,digest,created_by,created_at) VALUES (?,?,?,?, 'main', ?)",
            params![new_id("plan"), id.task_id, version, crate::scenario::digest_text(&serde_json::to_string(&nodes)?), now],
        )?;
        for node in &nodes {
            let node_id = node["nodeId"].as_str().unwrap_or("");
            let deps = node["deps"].as_array().cloned().unwrap_or_default();
            tx.tx.execute(
                "INSERT INTO plan_nodes (id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at)
                 VALUES (?,?,?,?,?,?, 'PENDING', ?, (SELECT requirement_version FROM tasks WHERE id=?), NULL, ?)",
                params![new_id("node"), id.task_id, version, node_id, node["title"].as_str().unwrap_or(node_id), node["assignee"].as_str().unwrap_or("main"), serde_json::to_string(&deps)?, id.task_id, now],
            )?;
        }
        tx.tx.execute("UPDATE tasks SET plan_version=?, updated_at=? WHERE id=?", params![version, now, id.task_id])?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "plan.updated", json!({ "version": version, "nodes": nodes }))?;
        Ok(version)
    })?;
    Ok(json!({ "version": version, "nodes": nodes }))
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
        if !matches!(
            status.as_deref(),
            Some("DONE")
                | Some("done")
                | Some("COMPLETED")
                | Some("completed")
                | Some("CANCELLED")
                | Some("cancelled")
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
                    "SELECT execution_id FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, node_id, id.task_id],
                )?;
                if let Some(exec_id) = node
                    .as_ref()
                    .and_then(|n| n["execution_id"].as_str())
                    .filter(|s| !s.is_empty())
                {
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
        Ok(())
    })?;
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
    let blocker = {
        let conn = state.db.read_conn();
        dependency_blocker(&conn, &id.task_id, node_id)?
    };
    if let Some(blocker) = blocker {
        bail!("不能委派 {}：{}", node_id, blocker);
    }
    // One live execution per role. A model may call delegate twice for the same
    // part while the first child is still searching; reuse it instead of paying
    // for duplicate generations.
    if let Some(existing) = state.db.read(|c| {
        get_json(
            c,
            "SELECT id, status FROM executions WHERE task_id=? AND role=? AND plan_node_id=? AND status IN ('STARTING','ACTIVE','SUBMITTED','WAITING_USER') ORDER BY created_at DESC LIMIT 1",
            params![id.task_id, role, node_id],
        )
    })? {
        if let Some(eid) = existing["id"].as_str() {
            return Ok(json!({ "executionId": eid, "reused": true, "note": "该角色已有运行中的执行；已复用，未重复启动" }));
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
            "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
             VALUES (?,?,?,?,?, 'STARTING','IDLE','PRESENT',?,NULL,NULL,NULL,?,?,?)",
            params![execution_id, id.task_id, session_id, node_id, role, generation, serde_json::to_string(&tools)?, now, now],
        )?;
        tx.tx.execute(
            "UPDATE plan_nodes SET execution_id=?, status='RUNNING', updated_at=? WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![execution_id, now, id.task_id, node_id, id.task_id],
        )?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.created", json!({ "role": role, "generation": generation, "goal": goal, "allowedTools": tools }))?;
        Ok(())
    })?;
    let prompt = format!(
        "你是 {role}。委派目标：{goal}\n验收标准：{}\n预期输出：{}\nrequirementVersion={}。\n请使用 af_* 工具读取材料/检索公开来源，完成后用 af_submit_result 提交。",
        args["acceptance"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("；")).unwrap_or_default(),
        args["expectedOutput"].as_str().unwrap_or("结构化结论与 evidenceRefs"),
        state.db.requirement_version(&id.task_id).unwrap_or(1)
    );
    spawn_execution(state, &id.task_id, &execution_id, &prompt)?;
    Ok(json!({ "executionId": execution_id }))
}

fn tool_context_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let task_id = &id.task_id;
    // Progressive disclosure with paging: the answer is always small enough for
    // the model window, and `nextOffset` guarantees nothing is silently lost.
    if let Some(finding_id) = args["findingId"].as_str().or(args["key"].as_str()) {
        return context_read_finding(state, task_id, finding_id, args)
            .map(|v| bounded_tool_payload(v, 16_000));
    }
    if let Some(result_id) = args["resultId"].as_str() {
        return context_read_result(state, task_id, result_id)
            .map(|v| bounded_tool_payload(v, 16_000));
    }

    // A selector alone is a targeted index, never an unfiltered findings dump.
    // Keep conflicting candidates visible with their owning finding IDs so the
    // model can verify identity and revise bindings without altering history.
    if let Some(selector) = args["claimSelector"].as_str() {
        if args.get("inputPath").is_some() { bail!("展开计算链 inputPath 必须同时指定 findingId 或 key"); }
        let rows=state.db.read(|c|get_all_json(c,"SELECT id,key,title,state,execution_id,claims FROM findings WHERE task_id=? ORDER BY created_at,id",params![task_id]))?;
        let role=args["role"].as_str();
        let mut matches=Vec::new();
        for row in rows {
            if let Some(role)=role {
                let owner:Option<String>=state.db.read(|c|c.query_row("SELECT role FROM executions WHERE id=?",params![row["execution_id"].as_str().unwrap_or("")],|r|r.get(0)).optional())?;
                if owner.as_deref()!=Some(role) { continue; }
            }
            let claims=crate::report::claims(&[&row]);
            for claim in claims.iter().filter(|c|crate::report::claim_matches(selector,c)) {
                matches.push(json!({"findingId":row["id"],"key":row["key"],"title":row["title"],"state":row["state"],"claim":claim_summary(claim)}));
            }
        }
        let offset=args["offset"].as_u64().unwrap_or(0) as usize;
        let limit=(args["limit"].as_u64().unwrap_or(10) as usize).clamp(1,30);
        return Ok(json!({"claimSelector":selector,"total":matches.len(),"matches":matches.iter().skip(offset).take(limit).collect::<Vec<_>>(),"nextOffset":if offset+limit<matches.len(){Some(offset+limit)}else{None},"hint":"候选不自动合并。核查主体/期间/口径后，stage=true 且章节 replaceFindingIds=true 可替换绑定；展开计算链需 findingId+claimSelector。"}));
    }

    let section = args["section"].as_str().unwrap_or("overview");
    if section == "report_drafts" {
        let task=task_row(&state.db,task_id)?;
        let rows=state.db.read(|c|get_all_json(c,"SELECT section_key,content,updated_at FROM report_section_drafts WHERE task_id=? AND requirement_version=? ORDER BY section_key",params![task_id,task["requirement_version"].as_i64().unwrap_or(1)]))?;
        if let Some(key)=args["reportSection"].as_str() {
            let row=rows.iter().find(|r|r["section_key"]==key).ok_or_else(||anyhow!("章节 {} 尚无已保存片段",key))?;
            let content=row["content"].as_str().unwrap_or("");
            let offset=args["offset"].as_u64().unwrap_or(0) as usize;
            let limit=(args["limit"].as_u64().unwrap_or(6000) as usize).clamp(100,12000);
            let total=content.chars().count();
            return Ok(json!({"sectionKey":key,"content":content.chars().skip(offset).take(limit).collect::<String>(),"offset":offset,"nextOffset":if offset+limit<total{Some(offset+limit)}else{None},"validated":false}));
        }
        return Ok(json!({"sections":rows.iter().map(|r|json!({"key":r["section_key"],"chars":r["content"].as_str().unwrap_or("").chars().count(),"updatedAt":r["updated_at"]})).collect::<Vec<_>>(),"hint":"reportSection 指定章节，offset/limit 按字符分页；片段不是已发布报告"}));
    }
    if section == "obligations" {
        let effective = state.scenarios.for_task(task_id).map_err(|e|anyhow!(e.message))?.ok_or_else(||anyhow!("task scenario missing"))?;
        let offset=args["offset"].as_u64().unwrap_or(0) as usize;
        let limit=(args["limit"].as_u64().unwrap_or(15) as usize).clamp(1,30);
        let role=args["role"].as_str();
        let items: Vec<_>=effective.delivery.obligations.iter().filter(|o|role.is_none_or(|r|o.owner==r)).collect();
        return Ok(json!({"revisionId":effective.revision_id,"total":items.len(),"items":items.iter().skip(offset).take(limit).collect::<Vec<_>>(),"nextOffset":if offset+limit<items.len(){Some(offset+limit)}else{None},"hint":"逐项取证/计算，knowledgeRefs 用于 finding citations；主Agent在对应章节 assessments 登记结果，发布前 assessOnly=true 核对。"}));
    }
    let role = args["role"].as_str().filter(|r| !r.trim().is_empty());
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let limit = (args["limit"].as_u64().unwrap_or(25) as usize).clamp(1, 60);
    let budget = 24_000usize;

    let mut counts = serde_json::Map::new();
    let mut out = serde_json::Map::new();
    out.insert("section".into(), json!(section));

    // counts are cheap and let the caller decide what to page through next
    for (key, sql, binds_two) in [
        ("facts", "SELECT COUNT(*) FROM context_entries WHERE task_id=?", false),
        ("materials", "SELECT COUNT(*) FROM artifacts WHERE task_id=? AND kind='material'", false),
        ("results", "SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state='ACCEPTED'", false),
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
        let page = take(facts.clone(), &mut used);
        out.insert("facts".into(), json!(page));
        if page.len() < facts.len() {
            out.insert("factsTruncated".into(), json!(true));
        }
    }
    if want_plan {
        let plan = state.db.read(|c| {
            get_all_json(c, "SELECT node_id,title,assignee,status,deps FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY rowid", params![task_id, task_id])
        })?;
        out.insert("plan".into(), json!(take(plan, &mut used)));
    }
    if want_materials {
        let materials: Vec<Value> = materials::list_materials(&state.db, task_id)?
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|m| json!({ "id": m["id"], "name": m["name"], "state": m["state"], "chars": m["chars"] }))
            .collect();
        out.insert("materials".into(), json!(take(materials, &mut used)));
    }
    if want_results {
        let sql = with_role("SELECT id, execution_id, review_state, summary, unresolved FROM execution_results WHERE task_id=? AND review_state='ACCEPTED'");
        let rows = state.db.read(|c| get_all_json(c, &format!("{sql} ORDER BY created_at LIMIT {limit} OFFSET {offset}"), params![task_id]))?;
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
                    "reviewState": r["review_state"],
                    "summary": clip_text(r["summary"].as_str().unwrap_or(""), 300),
                    "unresolvedCount": unresolved,
                })
            })
            .collect();
        let total = counts.get("results").and_then(Value::as_u64).unwrap_or(0) as usize;
        out.insert("results".into(), json!(take(items, &mut used)));
        out.insert("resultsPage".into(), json!({ "offset": offset, "limit": limit, "total": total,
            "nextOffset": if offset + limit < total { json!(offset + limit) } else { Value::Null } }));
    }
    if want_findings {
        let base = with_role("SELECT id, key, title, statement, state, execution_id, evidence_refs, claims, verdicts FROM findings WHERE task_id=? AND state='CONFIRMED'");
        let effective_limit = if section == "overview" { 10 } else { limit };
        let rows = state.db.read(|c| {
            get_all_json(c, &format!("{base} ORDER BY created_at LIMIT {effective_limit} OFFSET {offset}"), params![task_id])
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
                            .map(|c| json!({
                                "metric": c["metric"],
                                "value": c["value"],
                                "unit": c["unit"],
                                "period": c["period"],
                                "entity": c["entity"],
                                "scope": c["scope"],
                            }))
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
                    "executionId": f["execution_id"],
                    "evidenceCount": evidence_count,
                    "claims": claims,
                    "verdicts": { "pass": pass, "fail": fail, "notEvaluable": unknown },
                })
            })
            .collect();
        let total = counts.get("findings").and_then(Value::as_u64).unwrap_or(0) as usize;
        let kept = take(items, &mut used);
        let consumed = kept.len();
        out.insert("findings".into(), json!(kept));
        let next = offset + consumed;
        out.insert("findingsPage".into(), json!({
            "offset": offset,
            "limit": effective_limit,
            "returned": consumed,
            "total": total,
            "nextOffset": if next < total && consumed > 0 { json!(next) } else { Value::Null },
        }));
    }

    out.insert(
        "next".into(),
        json!("索引按需分页：section=findings|results|materials|facts|plan 可单独翻页（offset/limit，可按 role 过滤）；单条结论详情用 findingId 或 key；单个子结果详情用 resultId。"),
    );
    Ok(bounded_tool_payload(Value::Object(out), budget))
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

fn context_read_finding(state: &AppState, task_id: &str, id_or_key: &str, args: &Value) -> Result<Value> {
    let row = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM findings WHERE task_id=? AND (id=? OR key=?) LIMIT 1",
            params![task_id, id_or_key, id_or_key],
        )
    })?;
    let Some(finding) = row else {
        bail!("找不到结论 {id_or_key}（可先用 af_context_read 查看索引里的 findingId / key）");
    };
    if let Some(selector)=args["claimSelector"].as_str() {
        let claims=crate::report::claims(&[&finding]);
        let mut claim=crate::report::resolve_claim(selector,&claims)?;
        for variable in args["inputPath"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            claim=claim["derivation"]["inputs"].get(variable).ok_or_else(||anyhow!("计算链中没有输入 {}",variable))?;
        }
        return Ok(json!({"findingId":finding["id"],"claim":claim_summary(claim),"inputs":claim["derivation"]["inputs"].as_object().map(|o|o.iter().map(|(k,v)|(k.clone(),claim_summary(v))).collect::<serde_json::Map<_,_>>()),"hint":"inputPath 按公式变量逐层展开；原始证据与完整计算链未省略或修改"}));
    }
    let evidence_ids: Vec<String> = finding["evidence_refs"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let mut evidence = Vec::new();
    for evidence_id in evidence_ids.iter().take(12) {
        if let Some(ev) = state.db.read(|c| {
            get_json(c, "SELECT * FROM evidence WHERE id=?", params![evidence_id])
        })? {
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
        bail!("找不到子结果 {result_id}");
    };
    let findings = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, key, title, statement, state FROM findings WHERE task_id=? AND result_id=? ORDER BY created_at",
            params![task_id, result_id],
        )
    })?;
    Ok(json!({
        "result": {
            "id": result["id"],
            "executionId": result["execution_id"],
            "reviewState": result["review_state"],
            "summary": result["summary"],
            "unresolved": result.get("unresolved").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
            "artifactRefs": result.get("artifact_refs").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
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

/// A tool result that is too large cannot be compacted away by Pi: it sits in the
/// conversation as one block. Keep every tool answer inside a fixed budget.
fn bounded_tool_payload(payload: Value, limit: usize) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_default();
    if text.chars().count() <= limit {
        return payload;
    }
    json!({
        "truncated": true,
        "reason": format!("结果超过 {} 字符已截断；请使用筛选参数或按需读取", limit),
        "preview": clip_text(&text, limit),
    })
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
    apply_requirement(state, id, content, &requested)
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
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,created_at) VALUES (?,?,?,?,?, '[]','CONFIRMED',?,?)",
            params![new_id("ctx"), id.task_id, key, version, value, id.execution_id, now()],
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

async fn tool_ask_user(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let request_id = new_id("req");
    let title = args["title"].as_str().unwrap_or("需要你确认");
    let question = args["question"].as_str().unwrap_or("");
    let options = args["options"].as_array().cloned().unwrap_or_default();
    let meta = json!({ "factKey": args["factKey"], "askId": request_id });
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
            let _ = state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET run_state='RUNNING', updated_at=? WHERE id=?",
                    params![now(), id.execution_id],
                )?;
                Ok(())
            });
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

fn tool_web_search(state: &AppState, args: &Value) -> Result<Value> {
    let query = args["query"].as_str().unwrap_or("");
    if query.is_empty() {
        bail!("query required");
    }
    let opts = web::WebOptions::from_config(&state.config);
    let limit = args["limit"]
        .as_u64()
        .unwrap_or(opts.max_results as u64)
        .min(opts.max_results as u64) as usize;
    let results = web::search(query, limit, &opts)?;
    Ok(
        json!({ "query": query, "results": results.iter().map(|r| json!({ "title": r.title, "url": r.url, "snippet": r.snippet })).collect::<Vec<_>>() }),
    )
}

fn tool_web_fetch(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let url = args["url"].as_str().unwrap_or("");
    let opts = web::WebOptions::from_config(&state.config);
    let page = web::fetch(url, &opts)?;
    let title = if page.title.contains('\u{FFFD}') {
        reqwest::Url::parse(&page.url)
            .ok()
            .and_then(|u| u.host_str().map(|h| format!("公开来源 · {}", h)))
            .unwrap_or_else(|| "公开来源".into())
    } else {
        page.title.clone()
    };
    let full = page.text;
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let max_chars = args["maxChars"]
        .as_u64()
        .unwrap_or(opts.max_fetch_chars as u64)
        .min(opts.max_fetch_chars as u64) as usize;
    let chars: Vec<char> = full.chars().collect();
    let end = (offset + max_chars).min(chars.len());
    let chunk: String = chars[offset.min(chars.len())..end].iter().collect();
    let needle = chunk
        .lines()
        .find(|l| l.trim().chars().count() >= 10)
        .unwrap_or("")
        .trim()
        .to_string();
    let (digest, size) = state.blobs.put_text(&full)?;
    let version_id = new_id("artv");
    let artifact_id = new_id("art");
    let now = now();
    let meta = json!({ "url": page.url, "title": title, "retrievedAt": now });
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'web_source', ?,1,?)", params![artifact_id, id.task_id, title, now])?;
        tx.tx.execute(
            "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,1,'web_source',?,?, 'text/plain', ?,?,NULL,?,?)",
            params![version_id, artifact_id, id.task_id, title, digest, size as i64, id.execution_id, meta.to_string(), now],
        )?;
        Ok(())
    })?;
    let evidence_id = if needle.is_empty() {
        None
    } else {
        Some(materials::ensure_evidence(
            &state.db,
            &state.blobs,
            &id.task_id,
            &version_id,
            &needle,
        )?)
    };
    Ok(json!({
        "url": page.url,
        "title": page.title,
        "text": chunk,
        "evidenceId": evidence_id,
        "nextOffset": if end < chars.len() { Some(end) } else { None },
        "sourceArtifactVersionId": version_id
    }))
}

fn tool_material_list(state: &AppState, id: &ExecIdentity) -> Result<Value> {
    Ok(json!({ "materials": materials::list_materials(&state.db, &id.task_id)? }))
}

fn tool_material_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let version_id = args["materialVersionId"].as_str().unwrap_or("");
    let text = materials::material_text(&state.db, &state.blobs, version_id)?;
    let chars: Vec<char> = text.chars().collect();
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let max_chars = args["maxChars"].as_u64().unwrap_or(12_000).min(120_000) as usize;
    let end = (offset + max_chars).min(chars.len());
    let chunk: String = chars[offset.min(chars.len())..end].iter().collect();
    let needle = chunk
        .lines()
        .find(|l| l.trim().chars().count() >= 10)
        .unwrap_or("")
        .trim()
        .to_string();
    let evidence = if needle.is_empty() {
        None
    } else {
        let eid =
            materials::ensure_evidence(&state.db, &state.blobs, &id.task_id, version_id, &needle)?;
        Some(json!({ "evidenceId": eid, "quote": needle }))
    };
    Ok(
        json!({ "text": chunk, "evidence": evidence.into_iter().collect::<Vec<_>>(), "nextOffset": if end < chars.len() { Some(end) } else { None } }),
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
    state: &AppState, id: &ExecIdentity, args: &Value,
    result_id: Option<&str>, dry_run: bool, calculated: Option<Vec<Value>>,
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
    let calculated_metric = calculated.as_ref().and_then(|claims| claims.last()).and_then(|claim| claim["metric"].as_str()).map(str::to_string);
    let mut claims = parse_claims(&args["claims"], &verified)?;
    // Check quoted passages when facts are committed, not only at publication.
    // A numeric anchor somewhere else in the document is not a valid excerpt.
    let mut source_cache = std::collections::HashMap::new();
    for claim in &claims {
        verify_assumption_source(state, &id.task_id, &serde_json::to_value(claim)?)?;
        if claim.quote.trim().is_empty() { continue; }
        let evidence = verified.items.iter().find(|e| e["evidenceId"] == claim.evidence_id).unwrap();
        let version = evidence["materialVersionId"].as_str().unwrap_or("");
        if !source_cache.contains_key(version) {
            source_cache.insert(version.to_string(), crate::materials::material_text(&state.db, &state.blobs, version)?);
        }
        crate::report::verify_source_excerpt(&serde_json::to_value(claim)?, &json!({"id":claim.evidence_id,"quote":evidence["quote"]}), source_cache.get(version).map(String::as_str))?;
        crate::calculation::verify_raw_input(&serde_json::to_value(claim)?, source_cache.get(version).map(String::as_str).unwrap_or(""))?;
    }
    if let Some(calculated) = calculated { for claim in calculated { claims.push(serde_json::from_value(claim)?); } }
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
            let bound = scenario.delivery.sections.iter().any(|section|
                rule.affects.contains(&section.key)
                && section.bind_findings.iter().any(|prefix| key.starts_with(prefix))
                && (section.bind_roles.is_empty() || section.bind_roles.iter().any(|role| role == "all" || role == &id.role)));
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
                bail!(
                    "结论 {key} 已确认，不能覆盖：如需修正请换一个 key 并说明与旧结论的关系"
                );
            }
            let existing_id = existing["id"].as_str().unwrap_or("").to_string();
            state.db.write(|tx| {
                tx.tx.execute("DELETE FROM evaluation_records WHERE finding_id=?", params![existing_id])?;
                tx.tx.execute("DELETE FROM findings WHERE id=?", params![existing_id])?;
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

fn verify_claim_sources(state: &AppState, task_id: &str, claim: &Value, rules: &[crate::domain::RuleDef], cache: &mut std::collections::HashMap<String, String>, depth: usize) -> Result<()> {
    if depth > 12 { bail!("计算依赖超过十二层，请拆分核对"); }
    if claim.get("derivation").is_some_and(|d| !d.is_null()) {
        crate::calculation::verify(claim, rules)?;
        for input in claim["derivation"]["inputs"].as_object().unwrap().values() {
            verify_claim_sources(state, task_id, input, rules, cache, depth + 1)?;
        }
        return Ok(());
    }
    verify_assumption_source(state, task_id, claim)?;
    let eid = claim["evidenceId"].as_str().unwrap_or("");
    let evidence = state.db.read(|c| get_json(c, "SELECT * FROM evidence WHERE id=? AND task_id=?", params![eid,task_id]))?
        .ok_or_else(|| anyhow!("证据 {} 不存在或不属于本任务", eid))?;
    let version = evidence["material_version_id"].as_str().unwrap_or("");
    if !cache.contains_key(version) {
        cache.insert(version.to_string(), crate::materials::material_text(&state.db, &state.blobs, version)?);
    }
    crate::calculation::verify_raw_input(claim, cache.get(version).map(String::as_str).unwrap_or(""))
}

// Assumptions are explicit Agent proposals, never issuer disclosures or user approvals.
fn verify_assumption_source(state: &AppState, task_id: &str, claim: &Value) -> Result<()> {
    let row=state.db.read(|c| get_json(c, "SELECT av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=? AND e.task_id=?", params![claim["evidenceId"].as_str().unwrap_or(""), task_id]))?;
    let meta: Value=row.and_then(|r| r["meta"].as_str().and_then(|m|serde_json::from_str(m).ok())).unwrap_or_default();
    if meta["docType"] == "scenario-assumption" {
        for field in ["metric", "value", "unit", "entity", "period", "scope"] {
            if claim[field] != meta["scenarioAssumption"]["claim"][field] {
                bail!("情景假设证据不能改作历史事实或其他口径：{} 不匹配", field);
            }
        }
    }
    Ok(())
}

fn record_calculation_assumption(state: &AppState, id: &ExecIdentity, input: &Value) -> Result<Value> {
    let declaration=&input["assumption"];
    for field in ["rationale", "limitations"] {
        if declaration[field].as_str().unwrap_or("").trim().is_empty() { bail!("情景假设必须提供 assumption.{}",field); }
    }
    if ["evidenceId", "findingId", "derivation", "quote"].iter().any(|field| input.get(*field).is_some()) {
        bail!("独立情景假设不能借用年报 evidenceId、findingId、quote 或自填计算链");
    }
    let mut claim=input.clone();claim.as_object_mut().unwrap().remove("assumption");
    let proposal=json!({"status":"agent_proposed", "approvedByUser":false, "claim":claim,
        "rationale":declaration["rationale"], "limitations":declaration["limitations"], "executionId":id.execution_id, "role":id.role});
    let text=format!("情景假设（Agent提出，未经用户确认；不是历史事实或预测）\n{}",serde_json::to_string_pretty(&proposal)?);
    let client_id=format!("scenario-assumption:{}",crate::scenario::digest_text(&text));
    let material=materials::upload_by_actor(&state.db,&state.blobs,&id.task_id,Actor::agent(&id.execution_id,&id.role),
        &format!("情景假设 · {}.txt",input["metric"].as_str().unwrap_or("")),Some("text/plain"),text.as_bytes(),Some(&client_id),None,Some("scenario-assumption"))?;
    let version=material["materialVersionId"].as_str().unwrap();
    state.db.write(|tx| {
        tx.tx.execute("UPDATE artifact_versions SET meta=json_set(meta,'$.scenarioAssumption',json(?)) WHERE id=?",params![proposal.to_string(),version])?;
        tx.audit(&id.task_id,Some(&id.execution_id),Actor::agent(&id.execution_id,&id.role),"assumption.declared",
            json!({"materialVersionId":version,"proposal":proposal,"authority":"C"}))?;
        Ok(())
    })?;
    claim["evidenceId"]=json!(materials::ensure_evidence(&state.db,&state.blobs,&id.task_id,version,&text)?);
    claim["quote"]=json!(text);
    Ok(claim)
}

fn tool_calculate(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let effective = state.scenarios.for_task(&id.task_id).map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let rule_id = args["ruleId"].as_str().unwrap_or("");
    let rule = effective.rules.iter().find(|r| r.id == rule_id)
        .ok_or_else(|| anyhow!("计算规则 {} 不在任务冻结领域包中",rule_id))?;
    let supplied = args["inputs"].as_object().ok_or_else(|| anyhow!("inputs 必须按公式变量提供输入"))?;
    let mut inputs = std::collections::BTreeMap::new();
    let mut cache = std::collections::HashMap::new();
    // Check the frozen formula contract before creating any proposed-assumption material.
    let has_assumptions=supplied.values().any(|input| input.get("assumption").is_some());
    if has_assumptions {
        let mut preview=std::collections::BTreeMap::new();
        for (variable,input) in supplied {
            let mut claim=input.clone();
            if input.get("assumption").is_some() {
                if !input["metric"].as_str().unwrap_or("").starts_with("sensitivity.assumptions.") || rule.inputs.get(variable).map(|i|i.metric.as_str()) != input["metric"].as_str() {
                    bail!("只有冻结公式声明的 sensitivity.assumptions 输入可登记为情景假设；财务原值必须取证");
                }
                claim["evidenceId"]=json!("pending-assumption");
            } else if let Some(fid)=input["findingId"].as_str() {
                let finding=state.db.read(|c|get_json(c,"SELECT claims FROM findings WHERE id=? AND task_id=? AND state='CONFIRMED'",params![fid,id.task_id]))?.ok_or_else(||anyhow!("输入引用 {} 不是本任务已确认的结论",fid))?;
                let claims:Vec<Value>=serde_json::from_str(finding["claims"].as_str().unwrap_or("[]"))?;
                let selector=if let Some(period)=input["period"].as_str(){format!("{}@{}",input["metric"].as_str().unwrap_or(""),period)}else{input["metric"].as_str().unwrap_or("").to_string()};
                claim=crate::report::resolve_claim(&selector,&claims)?.clone();
            }
            preview.insert(variable.clone(),claim);
        }
        crate::calculation::compute(rule,&preview)?;
    }
    for (variable, input) in supplied {
        let claim = if input.get("assumption").is_some() {
            record_calculation_assumption(state,id,input)?
        } else if let Some(fid) = input["findingId"].as_str() {
            let finding = state.db.read(|c| get_json(c,"SELECT claims FROM findings WHERE id=? AND task_id=? AND state='CONFIRMED'",params![fid,id.task_id]))?
                .ok_or_else(|| anyhow!("输入引用 {} 不是本任务已确认的结论",fid))?;
            let all: Vec<Value> = serde_json::from_str(finding["claims"].as_str().unwrap_or("[]"))?;
            let selector = if let Some(period) = input["period"].as_str() { format!("{}@{}",input["metric"].as_str().unwrap_or(""),period) }
                else { input["metric"].as_str().unwrap_or("").to_string() };
            crate::report::resolve_claim(&selector,&all)?.clone()
        } else {
            if input.get("derivation").is_some() { bail!("派生输入请引用已确认 findingId，不能自填计算链"); }
            input.clone()
        };
        verify_claim_sources(state,&id.task_id,&claim,&effective.rules,&mut cache,0)
            .map_err(|e|anyhow!("输入 {} ({})：{}",variable,claim["metric"].as_str().unwrap_or(""),e))?;
        inputs.insert(variable.clone(),claim);
    }
    let claim = crate::calculation::compute(rule,&inputs)?;
    let evidence: Vec<_> = crate::calculation::evidence_ids(&claim).into_iter().collect();
    let mut values: Vec<_> = inputs.values().cloned().collect();
    values.push(claim.clone());
    let commit = json!({"key":args["key"],"title":args["title"],"statement":args["statement"],"evidenceRefs":evidence,"citations":[rule_id]});
    let mut result = commit_finding_with_calculation(state,id,&commit,None,false,Some(values))?;
    result["claim"]=claim_summary(&claim);
    result["note"]=json!("数值由冻结公式计算，输入可以来自不同页，但主体、报告期间、口径和单位必须一致。政策待确认时，测算不等于审批结论。");
    Ok(result)
}

/// Keep full recursive provenance in the finding/audit store. Repeating it in
/// every model reply can exhaust the context before report writing starts.
fn claim_summary(claim: &Value) -> Value {
    let mut summary=claim.clone();
    if let Some(derivation)=claim.get("derivation").filter(|d|!d.is_null()) {
        summary["derivation"]=json!({"ruleId":derivation["ruleId"],"expression":derivation["expression"],"packageId":derivation["packageId"],"status":derivation["status"],"evidenceIds":crate::calculation::evidence_ids(claim),"inputCount":derivation["inputs"].as_object().map(|o|o.len()),"fullProvenanceStored":true});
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
        if item.get("derivation").is_some() { bail!("派生指标只能通过 af_calculate 由冻结公式计算，不能提交自填计算链"); }
        let metric = item["metric"].as_str().unwrap_or("").trim().to_string();
        if metric.is_empty() {
            bail!("claim 缺少 metric");
        }
        let Some(value) = item["value"].as_f64() else {
            bail!("claim {} 缺少数值 value", metric);
        };
        let evidence_id = item["evidenceId"].as_str().unwrap_or("").to_string();
        if evidence_id.is_empty() || !cited.contains(&evidence_id) {
            bail!("claim {} 的 evidenceId 必须出现在本次 evidenceRefs 中", metric);
        }
        out.push(Claim {
            metric,
            value,
            unit: item["unit"].as_str().unwrap_or("").to_string(),
            entity: item["entity"].as_str().unwrap_or("").to_string(),
            period: item["period"].as_str().unwrap_or("").to_string(),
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
    let max_chars = args["maxChars"].as_u64().unwrap_or(12000).clamp(500, 40000) as usize;
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let target = args["id"].as_str().unwrap_or("");
    if !target.is_empty() {
        if let Some(rule) = effective.rules.iter().find(|rule| rule.id == target) {
            return Ok(json!({"id":rule.id,"kind":"formula-rule","title":rule.business_meaning,
                "authority":rule.authority,"status":rule.status,"sourceRef":rule.source_ref,
                "rule":rule,"content":serde_json::to_string_pretty(rule)?,"nextOffset":Value::Null}));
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

fn tool_submit_result(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role == "main" {
        bail!("af_submit_result is for child executions");
    }
    let summary = args["summary"].as_str().unwrap_or("");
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
    let result_id = new_id("res");
    let requirement = state.db.requirement_version(&id.task_id)?;
    let mut finding_ids: Vec<String> = findings
        .iter()
        .filter_map(|f| f["key"].as_str().map(ToString::to_string))
        .collect();
    let refs: Vec<String> = args["findingRefs"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    let mut referenced = Vec::new();
    let mut ref_seen=std::collections::BTreeSet::new();
    for fid in &refs {
        if !ref_seen.insert(fid) { bail!("重复 findingRefs {}",fid); }
        let row=state.db.read(|c|get_json(c,"SELECT * FROM findings WHERE id=? AND task_id=? AND execution_id=? AND state='CONFIRMED'",params![fid,id.task_id,id.execution_id]))?
            .ok_or_else(||anyhow!("findingRefs {} 必须是本任务、本执行已确认的结论",fid))?;
        let key=row["key"].as_str().unwrap_or("").to_string();
        if finding_ids.contains(&key) { bail!("结论 {} 不得同时重写和引用",key); }
        finding_ids.push(key);
        referenced.push(row);
    }
    // Validate every finding first; a single invalid one rejects the submission so
    // a child execution can never persist an unchecked CONFIRMED claim.
    let mut failures: Vec<String> = Vec::new();
    for f in &findings {
        if let Err(err) = commit_finding(state, id, f, Some(&result_id), true) {
            failures.push(format!(
                "{}：{}",
                f["key"].as_str().unwrap_or("?"),
                err
            ));
        }
    }
    if !failures.is_empty() {
        bail!("提交被拒绝，请修正后重试：{}", failures.join("；"));
    }
    let mut committed = Vec::new();
    for f in &findings {
        committed.push(commit_finding(state, id, f, Some(&result_id), false)?);
    }
    state.db.write(|tx| {
        let version: i64 = tx.tx.query_row("SELECT COALESCE(MAX(version),0)+1 FROM execution_results WHERE execution_id=?", params![id.execution_id], |row| row.get(0))?;
        tx.tx.execute(
            "INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,review_record_id,created_at)
             VALUES (?,?,?,?,?,?,?, '[]', ?, ?, 'PENDING', NULL, ?)",
            params![result_id, id.task_id, id.execution_id, version, requirement, summary, serde_json::to_string(&finding_ids)?, serde_json::to_string(&evidence_refs)?, serde_json::to_string(&unresolved)?, now()],
        )?;
        tx.tx.execute("UPDATE executions SET status='SUBMITTED', run_state='IDLE', updated_at=? WHERE id=?", params![now(), id.execution_id])?;
        for fid in &refs {
            tx.tx.execute("UPDATE findings SET result_id=? WHERE id=? AND task_id=? AND execution_id=? AND result_id IS NULL",params![result_id,fid,id.task_id,id.execution_id])?;
        }
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "result.submitted", json!({ "resultId": result_id, "summary": summary, "unresolved": unresolved, "findingRefs": refs }))?;
        Ok(())
    })?;
    if let Ok(main) = latest_main(state, &id.task_id) {
        let _ = send_prompt(state, &main, &format!("【AF 子执行结果待验收】\nexecutionId: {}\nresultId: {}\nrole: {}\nsummary: {}\n未解决: {}\n请用 af_context_read 查看 findings/evidence，并用 af_review_result 验收。", id.execution_id, result_id, id.role, summary, unresolved.join("；")));
    }
    Ok(json!({
        "resultId": result_id,
        "status": "SUBMITTED",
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
    if decision != "rework" && row["review_state"].as_str() == Some("ACCEPTED") {
        return Ok(json!({ "status": "ACCEPTED", "already": true }));
    }
    if decision == "rework" && row["review_state"].as_str() == Some("REWORK") {
        return Ok(json!({ "status": "REWORK", "already": true }));
    }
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
        state.db.write(|tx| {
            tx.tx.execute("UPDATE execution_results SET review_state='REWORK' WHERE id=?", params![result_id])?;
            tx.tx.execute("UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?", params![now(), execution_id])?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
                  WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND execution_id=?",
                params![now(), id.task_id, id.task_id, execution_id],
            )?;
            tx.audit(&id.task_id, Some(&execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({ "resultId": result_id, "decision": "rework", "feedback": feedback }))?;
            Ok(())
        })?;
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
        notify_main(
            state,
            &id.task_id,
            &format!(
                "【AF 返工通知】结果 {} 已被打回（execution {} / role {}），计划节点已恢复为 PENDING。请立即重新委派该节点，并把下面的验收意见作为本轮要求；不要结束本轮：\n{}",
                result_id, execution_id, role, feedback
            ),
        );
        return Ok(json!({ "status": "REWORK" }));
    }
    state.db.write(|tx| {
        tx.tx.execute("UPDATE execution_results SET review_state='ACCEPTED' WHERE id=?", params![result_id])?;
        tx.tx.execute("UPDATE executions SET status='ACCEPTED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?", params![now(), execution_id])?;
        tx.tx.execute("UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND execution_id=?", params![now(), id.task_id, execution_id])?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({ "resultId": result_id, "decision": "accept", "feedback": feedback }))?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.accepted", json!({ "resultId": result_id }))?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.released", json!({ "reason": "accepted" }))?;
        Ok(())
    })?;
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
    // If this was the last outstanding result and the report predates it, wake main to render a new version.
    {
        let state = state.clone();
        let task_id = id.task_id.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(8));
            let pending: i64 = state.db.read(|c| {
                c.query_row("SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state='PENDING'", params![task_id], |row| row.get(0))
            }).unwrap_or(0);
            if pending > 0 {
                return;
            }
            let report_at: Option<String> = state.db.read(|c| {
                c.query_row("SELECT MAX(created_at) FROM artifact_versions WHERE task_id=? AND kind='report'", params![task_id], |row| row.get::<_, Option<String>>(0))
            }).ok().flatten();
            let accepted_at: Option<String> = state.db.read(|c| {
                c.query_row("SELECT MAX(created_at) FROM execution_results WHERE task_id=? AND review_state='ACCEPTED'", params![task_id], |row| row.get::<_, Option<String>>(0))
            }).ok().flatten();
            let stale = match (&report_at, &accepted_at) {
                (Some(r), Some(a)) => r < a,
                (None, Some(_)) => true,
                _ => false,
            };
            if stale {
                if let Ok(main) = latest_main(&state, &task_id) {
                    let _ = send_prompt(&state, &main, "【AF】所有子结果已验收，当前报告版本早于最新验收结果。请立即用 af_report_render 基于已验收 findings 生成新版本（版本号递增），并说明本轮更新点；不要停留在旧报告。");
                }
            }
        });
    }
    Ok(json!({ "status": "ACCEPTED" }))
}

/// Replace `{{claim:<metric>}}` with the server-held value, then reject any other
/// numeric literal. Narrative text may describe risk; numbers must come from a
/// verified claim or be explicitly whitelisted by the caller.
fn render_claim_placeholders(
    body: &str,
    section_findings: &[&Value],
    allowed_literals: &Value,
) -> Result<String> {
    if body.contains('\u{1}') || body.contains('\u{2}') { bail!("报告正文含非法控制字符"); }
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
            bail!("claim 占位符未闭合：{}", &rest[start..(start + 40).min(rest.len())]);
        };
        let metric = after[..end].trim();
        let claim = crate::report::resolve_claim(metric, &claims)?;
        out.push(OPEN);
        out.push_str(&crate::report::value_text(claim));
        for eid in crate::calculation::evidence_ids(claim) { out.push_str(&format!("（证据 {}）", eid)); }
        out.push(CLOSE);
        rest = &after[end + 2..];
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
    let allowed_spans: Vec<(usize, usize)> = allowed.iter()
        .filter(|literal| literal.chars().any(|c| c.is_ascii_digit()) && literal.chars().any(|c| !c.is_ascii_digit() && c != '.'))
        .flat_map(|literal| out.match_indices(literal.as_str()).filter_map(|(start, _)| {
            let end = start + literal.len();
            let numeric = |c: char| c.is_ascii_digit() || c == '.';
            let joined_left = literal.chars().next().is_some_and(numeric) && out[..start].chars().next_back().is_some_and(numeric);
            let joined_right = literal.chars().next_back().is_some_and(numeric) && out[end..].chars().next().is_some_and(numeric);
            if joined_left || joined_right { None } else { Some((start, end)) }
        })).collect();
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
        let is_year = literal.len() == 4
            && (literal.starts_with("19") || literal.starts_with("20"));
        if !protected && !is_year && !allowed.contains(&literal) {
            offending.push(literal);
        }
    };
    for (offset, ch) in out.char_indices() {
        if allowed_spans.iter().any(|(start, end)| *start <= offset && offset < *end) {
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
fn stage_report_sections(state: &AppState, id: &ExecIdentity, args: &Value, task: &Value) -> Result<Value> {
    if args["assessOnly"] == true { bail!("stage 与 assessOnly 不能同时使用"); }
    let effective = state.scenarios.for_task(&id.task_id).map_err(|e|anyhow!(e.message))?.ok_or_else(||anyhow!("task scenario missing"))?;
    let patches = args["sections"].as_array().filter(|a|!a.is_empty()).ok_or_else(||anyhow!("stage 需要至少一个章节片段"))?;
    let requirement=task["requirement_version"].as_i64().unwrap_or(1);
    let mut updates=Vec::new();
    let mut keys=std::collections::BTreeSet::new();
    for patch in patches {
        let key=patch["key"].as_str().unwrap_or("");
        if !effective.delivery.sections.iter().any(|s|s.key==key) || !keys.insert(key.to_string()) { bail!("未知或重复章节 {}",key); }
        let saved=state.db.read(|c|get_json(c,"SELECT content FROM report_section_drafts WHERE task_id=? AND requirement_version=? AND section_key=?",params![id.task_id,requirement,key]))?;
        let mut section:Value=saved.and_then(|s|serde_json::from_str(s["content"].as_str().unwrap_or("")).ok()).unwrap_or_else(||json!({"key":key}));
        for field in ["title","body","charts"] { if let Some(value)=patch.get(field) { section[field]=value.clone(); } }
        if let Some(body)=patch["appendBody"].as_str() {
            if patch.get("body").is_some() { bail!("body 替换与 appendBody 追加不能同时使用"); }
            section["body"]=json!(format!("{}\n\n{}",section["body"].as_str().unwrap_or(""),body).trim());
        }
        if let Some(ids)=patch["findingIds"].as_array() {
            let mut all=if patch["replaceFindingIds"] == true { Vec::new() } else { section["findingIds"].as_array().cloned().unwrap_or_default() };
            for fid in ids {
                let valid:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM findings WHERE id=? AND task_id=? AND state='CONFIRMED'",params![fid.as_str().unwrap_or(""),id.task_id],|r|r.get(0)))?;
                if valid!=1 { bail!("finding {} 不是本任务已确认结论",fid); }
                if !all.contains(fid) { all.push(fid.clone()); }
            }
            section["findingIds"]=json!(all);
        } else if patch["replaceFindingIds"] == true {
            bail!("replaceFindingIds=true 必须显式提供 findingIds 数组");
        }
        if let Some(items)=patch["assessments"].as_array() {
            let mut all=section["assessments"].as_array().cloned().unwrap_or_default();
            let mut seen=std::collections::BTreeSet::new();
            for item in items {
                let oid=item["obligationId"].as_str().unwrap_or("");
                if !effective.delivery.obligations.iter().any(|o|o.id==oid && o.section==key) || !seen.insert(oid) { bail!("未知、重复或章节不符的履约事项 {}",oid); }
                all.retain(|a|a["obligationId"]!=oid); all.push(item.clone());
            }
            section["assessments"]=json!(all);
        }
        if let Some(literals)=args.get("allowedLiterals") { section["allowedLiterals"]=literals.clone(); }
        updates.push(section);
    }
    state.db.write(|tx| {
        for section in &updates {
            tx.tx.execute("INSERT INTO report_section_drafts(task_id,requirement_version,section_key,content,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(task_id,requirement_version,section_key) DO UPDATE SET content=excluded.content,updated_at=excluded.updated_at",params![id.task_id,requirement,section["key"].as_str().unwrap_or(""),section.to_string(),now()])?;
        }
        tx.audit(&id.task_id,Some(&id.execution_id),Actor::agent(&id.execution_id,"main"),"report.fragments_staged",json!({"sectionKeys":keys,"requirementVersion":requirement,"validated":false,"contentDigest":crate::scenario::digest_text(&serde_json::to_string(&updates)?)}))?;
        Ok(())
    })?;
    Ok(json!({"status":"FRAGMENTS_STAGED","validated":false,"sections":updates.iter().map(|s|json!({"key":s["key"],"bodyChars":s["body"].as_str().unwrap_or("").chars().count(),"assessments":s["assessments"].as_array().map(Vec::len).unwrap_or(0)})).collect::<Vec<_>>(),"next":"片段已保存，尚未验收或发布。继续 stage=true 按小节 appendBody/逐批 assessments；同 obligationId 替换。af_context_read(section=report_drafts) 可读取。最终 useDraft=true,sections=[] 仍执行所有证据/计算/结构/履约检查。"}))
}

fn tool_report_render(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_report_render is main-only");
    }
    let title = args["title"].as_str().unwrap_or("分析报告");
    let task = task_row(&state.db, &id.task_id)?;
    if args["stage"] == true { return stage_report_sections(state, id, args, &task); }
    let draft = args["draft"].as_bool().unwrap_or(false);
    let mut provided: Vec<Value> = if args["useDraft"].as_bool().unwrap_or(false) {
        state.db.read(|c| get_all_json(c, "SELECT content FROM report_section_drafts WHERE task_id=? AND requirement_version=? ORDER BY section_key", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1)]))?
            .iter().filter_map(|r| serde_json::from_str(r["content"].as_str().unwrap_or("")).ok()).collect()
    } else { Vec::new() };
    let mut supplied_keys = std::collections::BTreeSet::new();
    for section in args["sections"].as_array().cloned().unwrap_or_default() {
        let key = section["key"].as_str().unwrap_or("").to_string();
        if !supplied_keys.insert(key.clone()) { bail!("重复章节 {}", key); }
        provided.retain(|s| s["key"] != key);
        let mut section = section;
        section["allowedLiterals"] = args["allowedLiterals"].clone();
        provided.push(section);
    }
    if provided.is_empty() && args["assessOnly"] != true { bail!("sections required；合成草稿时传 useDraft=true"); }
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
    if args["assessOnly"] != true && (!pending_nodes.is_empty() || pending_results > 0) {
        let names = pending_nodes
            .iter()
            .map(|n| {
                n["title"]
                    .as_str()
                    .unwrap_or(n["node_id"].as_str().unwrap_or(""))
            })
            .collect::<Vec<_>>()
            .join("；");
        bail!(
            "还有专业 part 未完成或未验收，不能生成最终报告。待完成：{}；待验收结果：{}",
            if names.is_empty() { "无" } else { &names },
            pending_results
        );
    }

    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    let contract = effective.delivery.sections.clone();
    let strict = !contract.is_empty();
    if !effective.delivery.obligations.is_empty() {
        for section in &provided {
            for literal in section["allowedLiterals"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if literal.chars().any(|c|c.is_ascii_digit()) && literal.chars().all(|c|c.is_ascii_digit() || c.is_whitespace() || ".,+-%％−()（）".contains(c)) {
                    bail!("业务报告不能将纯数值 {} 加入 allowedLiterals；事实和情景参数须绑定 claim，编号/政策文本须使用完整字面量并说明出处",literal);
                }
            }
        }
    }
    provided.sort_by_key(|s| contract.iter().position(|c| Some(c.key.as_str()) == s["key"].as_str()).unwrap_or(usize::MAX));

    // All findings once, with their execution role so section binds can filter.
    let findings: Vec<Value> = {
        let conn = state.db.read_conn();
        get_all_json(
            &conn,
            "SELECT f.*, e.role AS execution_role FROM findings f LEFT JOIN executions e ON e.id=f.execution_id WHERE f.task_id=? ORDER BY f.created_at, f.rowid",
            params![id.task_id],
        )?
    };
    if args["assessOnly"] == true {
        let assessment = crate::assurance::assess(&effective, &findings, &provided, true);
        state.db.write(|tx| { tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "report.assessed", json!({"revisionId":effective.revision_id,"requirementVersion":task["requirement_version"],"obligationCount":assessment["obligationCount"],"criticalOpenItems":assessment["criticalOpenItems"],"canPublish":assessment["canPublish"]}))?; Ok(()) })?;
        return Ok(assessment);
    }
    let finding_by_id = |fid: &str| findings.iter().find(|f| f["id"].as_str() == Some(fid));
    let evidence_rows = state.db.read(|c| get_all_json(c,
        "SELECT e.*, v.name AS source_title, v.meta AS source_meta, v.blob_digest AS source_digest, v.mime AS source_mime FROM evidence e LEFT JOIN artifact_versions v ON v.id=e.material_version_id WHERE e.task_id=? ORDER BY e.created_at,e.id", params![id.task_id]))?;
    let evidence_by_id: std::collections::BTreeMap<String, &Value> = evidence_rows.iter().filter_map(|e| e["id"].as_str().map(|id| (id.to_string(),e))).collect();
    let mut selected_evidence = std::collections::BTreeSet::new();
    let mut source_cache: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // Check every section binding before verifying sources. One metric can appear
    // in several chapters; reporting only its name made agents repair the wrong
    // chapter repeatedly. Do not select candidates or change draft bindings here.
    let mut binding_errors = Vec::new();
    for section in &provided {
        let spec = contract.iter().find(|s| s.key == section["key"]);
        let selected = section["findingIds"].as_array();
        let selected_findings: Vec<&Value> = findings.iter().filter(|finding| {
            if finding["state"] != "CONFIRMED" { return false; }
            if let Some(ids) = selected { ids.iter().any(|fid| fid == &finding["id"]) }
            else { spec.is_some_and(|spec| spec.bind_findings.iter().any(|prefix| finding["key"].as_str().unwrap_or("").starts_with(prefix)) && (spec.bind_roles.is_empty() || spec.bind_roles.iter().any(|r| r == "all" || r == finding["execution_role"].as_str().unwrap_or("")))) }
        }).collect();
        let claims = crate::report::claims(&selected_findings);
        for selector in crate::report::metric_selectors(section) {
            if let Err(error) = crate::report::resolve_claim(&selector, &claims) {
                binding_errors.push(format!("章节 {}（{}）：{}", section["key"].as_str().unwrap_or(""), section["title"].as_str().unwrap_or(""), error));
            }
        }
    }
    if !binding_errors.is_empty() {
        bail!("报告逐章证据绑定检查未通过（{}项）；请分别核实每章引用，保留本章其他指标的完整绑定，不能以单条替换整章：\n{}", binding_errors.len(), binding_errors.join("\n"));
    }
    for section in &provided {
        let spec = contract.iter().find(|s| s.key == section["key"]);
        let selected = section["findingIds"].as_array();
        let selected_findings: Vec<&Value> = findings.iter().filter(|finding| {
            if finding["state"] != "CONFIRMED" { return false; }
            if let Some(ids) = selected { ids.iter().any(|fid| fid == &finding["id"]) }
            else { spec.is_some_and(|spec| spec.bind_findings.iter().any(|prefix| finding["key"].as_str().unwrap_or("").starts_with(prefix)) && (spec.bind_roles.is_empty() || spec.bind_roles.iter().any(|r| r == "all" || r == finding["execution_role"].as_str().unwrap_or("")))) }
        }).collect();
        let available_claims = crate::report::claims(&selected_findings);
        for selector in crate::report::metric_selectors(section) {
            let claim = crate::report::resolve_claim(&selector, &available_claims)?;
            if claim.get("derivation").is_some_and(|d| !d.is_null()) {
                verify_claim_sources(state, &id.task_id, claim, &effective.rules, &mut source_cache, 0)?;
                selected_evidence.extend(crate::calculation::evidence_ids(claim));
                continue;
            }
            let eid = claim["evidenceId"].as_str().unwrap_or("");
            let evidence = evidence_by_id.get(eid).ok_or_else(|| anyhow!("指标 {} 的证据 {} 不存在",selector,eid))?;
            let digest = evidence["source_digest"].as_str().unwrap_or("");
            let mime = evidence["source_mime"].as_str().unwrap_or("");
            let source = if !digest.is_empty() && (mime.starts_with("text/") || mime.contains("json") || mime.contains("xml")) {
                if !source_cache.contains_key(digest) {
                    let bytes = state.blobs.read(digest)?;
                    source_cache.insert(digest.to_string(), String::from_utf8_lossy(&bytes).to_string());
                }
                source_cache.get(digest).map(String::as_str)
            } else { None };
            crate::report::verify_source_excerpt(claim,evidence,source)?;
            if !effective.delivery.obligations.is_empty() && claim["quote"].as_str().unwrap_or("").trim().is_empty() {
                let mut raw=claim.clone();raw["quote"]=evidence["quote"].clone();
                crate::calculation::verify_raw_input(&raw,source.unwrap_or(evidence["quote"].as_str().unwrap_or("")))?;
            }
            if !claim["quote"].as_str().unwrap_or("").trim().is_empty() {
                verify_claim_sources(state, &id.task_id, claim, &effective.rules, &mut source_cache, 0)?;
            }
            selected_evidence.insert(eid.to_string());
        }
        for finding in selected_findings {
            let evidences = serde_json::from_str::<Vec<String>>(finding["evidence_refs"].as_str().unwrap_or("[]")).unwrap_or_default();
            let mut supporting: Vec<_> = evidences.into_iter().filter(|eid| evidence_by_id.contains_key(eid)).collect();
            supporting.sort_by_key(|eid| {
                let ev = evidence_by_id[eid];
                let authority = ev["authority"].as_str().unwrap_or("C");
                let quote = ev["quote"].as_str().unwrap_or("");
                let useful = quote.chars().count() >= 12 && quote.chars().any(|c| c.is_ascii_digit()) && !["Advertisement", "China 简体中文", "You searched", "AI/HBM/服务器", "财经首页", "您当前位置"].iter().any(|t| quote.starts_with(t));
                (if useful { 0 } else { 1 }, authority.to_string(), eid.clone())
            });
            selected_evidence.extend(supporting.into_iter().filter(|eid| {
                let quote = evidence_by_id[eid]["quote"].as_str().unwrap_or("");
                quote.chars().count() >= 12 && quote.chars().any(|c| c.is_ascii_digit()) && !["Advertisement", "China 简体中文", "You searched", "AI/HBM/服务器", "财经首页", "您当前位置"].iter().any(|t| quote.starts_with(t))
            }).take(1));
        }
    }
    let mut source_numbers = std::collections::BTreeMap::new();
    let mut references = std::collections::BTreeMap::new();
    for ev in &evidence_rows {
        let eid = ev["id"].as_str().unwrap_or("");
        if !selected_evidence.contains(eid) { continue; }
        let source = ev["material_version_id"].as_str().unwrap_or(eid).to_string();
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
                    Some(row) if row["state"].as_str() != Some("CONFIRMED") => rejected.push(format!(
                        "{}（{} 状态 {}）",
                        row["key"].as_str().unwrap_or(fid),
                        fid,
                        row["state"].as_str().unwrap_or("?")
                    )),
                    _ => {}
                }
            }
        }
    }
    if !rejected.is_empty() {
        bail!(
            "报告引用了未确认或未通过校验的结论：{}。请返工后重新提交 finding。",
            rejected.join("；")
        );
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
            bail!(
                "未知章节 {}：报告章节由场景交付契约决定，合法值：{}",
                key,
                known_keys.join("、")
            );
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
        "# {}\n\n> 研究初稿 · 生成日期 {} · 供人工复核\n\n## 阅读说明\n\n本文区分已核实事实、分析判断与待核实事项。数值引文对应文末参考文献；来源等级反映取证层级，不等同于授信评级。缺失数据不按零处理，情景假设不视为预测。\n\n## 目录\n\n{}\n\n",
        title,
        &chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap()).format("%Y-%m-%d 北京时间").to_string(),
        provided.iter().map(|s| format!("- {}", contract.iter().find(|c| Some(c.key.as_str()) == s["key"].as_str()).map(|c| c.title.as_str()).unwrap_or(s["title"].as_str().unwrap_or("章节")))).collect::<Vec<_>>().join("\n")
    );
    let mut missing: Vec<String> = Vec::new();
    let mut required_missing: Vec<String> = Vec::new();
    let mut sections_out: Vec<Value> = Vec::new();
    let mut used_findings: Vec<String> = Vec::new();

    for section in &provided {
        let key = section["key"].as_str().unwrap_or("").to_string();
        let model_body = section["body"].as_str().unwrap_or("").trim().to_string();
        let spec = contract.iter().find(|s| s.key == key);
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
                if finding["state"].as_str() != Some("CONFIRMED") { continue; }
                let selected = if let Some(ids) = selected_ids {
                    ids.iter().any(|fid| fid == &finding["id"])
                } else {
                    let fkey = finding["key"].as_str().unwrap_or("");
                    spec.bind_findings.iter().any(|prefix| fkey.starts_with(prefix.as_str()))
                        && (spec.bind_roles.is_empty() || spec.bind_roles.iter().any(|r| r == "all" || r == finding["execution_role"].as_str().unwrap_or("")))
                };
                if selected { section_findings.push(finding); }
            }
        }

        let mut parts: Vec<String> = Vec::new();
        if !model_body.is_empty() {
            let rendered = render_claim_placeholders(
                &model_body,
                &section_findings,
                &section["allowedLiterals"],
            )?;
            parts.push(crate::report::readable_citations(&rendered, &references));
        }
        // Charts are generated from verified claims, never from model-provided numeric arrays.
        let mut chart_specs = section["charts"].clone();
        if let Some(charts) = chart_specs.as_array_mut() {
            for chart in charts {
                for field in ["title", "caption"] {
                    if let Some(text) = chart[field].as_str() {
                        chart[field] = json!(crate::report::readable_citations(&render_claim_placeholders(text, &section_findings, &section["allowedLiterals"])?, &references));
                    }
                }
                if let Some(steps) = chart["steps"].as_array_mut() {
                    for step in steps { if let Some(text) = step.as_str() { *step = json!(render_claim_placeholders(text, &section_findings, &section["allowedLiterals"])?); } }
                }
            }
        }
        let charts = crate::report::charts_markdown(&chart_specs, &section_findings, &references)?;
        if let Some(spec) = spec {
            crate::report::validate_section(&model_body, spec, chart_specs.as_array().map(|c| c.len()).unwrap_or(0))?;
        }
        if !charts.is_empty() { parts.push(charts); }
        let section_refs: std::collections::BTreeSet<String> = section_findings.iter().flat_map(|f| serde_json::from_str::<Vec<String>>(f["evidence_refs"].as_str().unwrap_or("[]")).unwrap_or_default()).collect();
        if !section_refs.is_empty() {
            let numbers=section_refs.iter().filter_map(|e|references.get(e)).collect::<std::collections::BTreeSet<_>>();
            parts.push(format!("本章依据：{}。", numbers.into_iter().map(|n|format!("[{n}]")).collect::<Vec<_>>().join("、")));
        }
        if let Some(spec) = spec {
            if spec.gap_section {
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
            status = "pending";
            missing.push(heading.clone());
            if spec.map(|s| s.required).unwrap_or(false) {
                required_missing.push(heading.clone());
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

    let mut assurance = crate::assurance::assess(&effective, &findings, &provided, !draft);
    if draft && assurance["canPublish"] != true {
        bail!("领域履约未完成：{}", assurance["errors"]);
    }
    if draft {
        state.db.write(|tx| {
            for section in &provided {
                tx.tx.execute("INSERT INTO report_section_drafts(task_id,requirement_version,section_key,content,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(task_id,requirement_version,section_key) DO UPDATE SET content=excluded.content,updated_at=excluded.updated_at", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1), section["key"].as_str().unwrap_or(""), section.to_string(), now()])?;
            }
            tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id,"main"), "report.section_saved", json!({"sectionKeys": provided.iter().map(|s| s["key"].clone()).collect::<Vec<_>>(), "requirementVersion": task["requirement_version"]}))?;
            Ok(())
        })?;
        let rows = state.db.read(|c| get_all_json(c, "SELECT section_key FROM report_section_drafts WHERE task_id=? AND requirement_version=?", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1)]))?;
        let saved: Vec<_> = rows.iter().filter_map(|r| r["section_key"].as_str()).collect();
        return Ok(json!({"status":"DRAFT_SAVED", "savedSections":saved, "remainingSections":contract.iter().filter(|c| c.required && !saved.contains(&c.key.as_str())).map(|c| &c.key).collect::<Vec<_>>(), "next":"继续逐章保存；完成后用 useDraft=true、draft=false、sections=[] 合成。草稿尚未交付。"}));
    }

    // Required sections that were not supplied at all are also missing.
    for spec in &contract {
        if !spec.required {
            continue;
        }
        let supplied = provided
            .iter()
            .any(|section| section["key"].as_str() == Some(spec.key.as_str()));
        if !supplied && !required_missing.iter().any(|k| k == &spec.key) {
            let label = if spec.title.trim().is_empty() {
                spec.key.clone()
            } else {
                spec.title.clone()
            };
            required_missing.push(label);
        }
    }

    if !required_missing.is_empty() {
        bail!(
            "必答章节缺少内容：{}。报告章节由场景交付契约决定，不能省略必答项。",
            required_missing.join("、")
        );
    }

    if assurance["canPublish"] != true {
        state.db.write(|tx| { tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "report.assurance_rejected", json!({"revisionId":effective.revision_id,"requirementVersion":task["requirement_version"],"errors":assurance["errors"]}))?; Ok(()) })?;
        bail!("领域履约未完成：{}", assurance["errors"]);
    }
    // Assessments are reader-facing too: they obey the same numeric/source gate.
    for row in assurance["rows"].as_array_mut().into_iter().flatten() {
        let section = provided.iter().find(|s| s["key"] == row["section"]).unwrap();
        let selected: Vec<&Value> = findings.iter().filter(|f| f["state"] == "CONFIRMED" && section["findingIds"].as_array().is_some_and(|ids| ids.contains(&f["id"]))).collect();
        for field in ["analysis", "creditImpact", "nextAction", "reason"] {
            if let Some(value) = row["assessment"][field].as_str() {
                row["assessment"][field] = json!(crate::report::readable_citations(&render_claim_placeholders(value, &selected, &section["allowedLiterals"])?, &references));
            }
        }
        if let Some(review)=row["assessment"]["review"].as_object_mut() {
            for value in review.values_mut() { if let Some(raw)=value.as_str() {
                *value=json!(crate::report::readable_citations(&render_claim_placeholders(raw,&selected,&section["allowedLiterals"])?,&references));
            } }
        }
    }
    if assurance["obligationCount"].as_u64().unwrap_or(0) > 0 {
        let rows=assurance["rows"].as_array().cloned().unwrap_or_default();
        let audit_findings: std::collections::BTreeSet<String> = rows.iter().flat_map(|r|r["findingIds"].as_array().cloned().unwrap_or_default()).filter_map(|v|v.as_str().map(str::to_string)).collect();
        let audit_evidence: std::collections::BTreeSet<String> = rows.iter().flat_map(|r|r["evidenceIds"].as_array().cloned().unwrap_or_default()).filter_map(|v|v.as_str().map(str::to_string)).collect();
        assurance["findings"] = json!(findings.iter().filter(|f|f["id"].as_str().is_some_and(|id|audit_findings.contains(id))).collect::<Vec<_>>());
        assurance["evidence"] = json!(evidence_rows.iter().filter(|e|e["id"].as_str().is_some_and(|id|audit_evidence.contains(id))).collect::<Vec<_>>());
        assurance["requirementVersion"] = task["requirement_version"].clone();
        let boundary = if assurance["decisionBoundary"] == "research_only" { "关键取证或政策条件未闭环：本报告仅供研究复核，不形成完整评分、正式准入或审批额度。" } else { "履约取证与交付清单已核对；业务判断及授信决定仍须人工复核。" };
        markdown = markdown.replacen("## 阅读说明", &format!("> **决策边界：{}**\n\n## 阅读说明",boundary), 1);
        if let Some(first)=contract.first() {
            let heading=format!("## {}\n",first.title);
            markdown=markdown.replacen(&heading,&format!("{}{}",crate::assurance::overview(&assurance),heading),1);
        }
        if let Some(industry)=contract.iter().find(|s|s.key=="industry") {
            let heading=format!("## {}\n\n",industry.title);
            markdown=markdown.replacen(&heading,&format!("{}{}",heading,crate::assurance::policy_markdown(&assurance)),1);
        }
        markdown.push_str(&crate::assurance::markdown(&assurance));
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
        markdown.push_str(
            "\n以上结论与领域政策存在冲突：相关事实及证据必须保留在报告中，批准动作需人工审批或附加处置条件。\n\n",
        );
    }

    markdown.push_str("## 参考文献与取证说明\n\n文献编号对应原始材料或公开网页，同一来源的多个取证定位合并列示；逐条证据原文仍保留在任务依据记录中。A/B/C 为领域包来源分级，不是企业信用评级。\n\n| 编号 | 来源材料 | 等级与取证日期 | 定位 |\n|---|---|---|---|\n");
    let mut bibliography: std::collections::BTreeMap<usize, Vec<&Value>> = std::collections::BTreeMap::new();
    for ev in &evidence_rows {
        if let Some(number) = ev["id"].as_str().and_then(|eid| references.get(eid)) {
            bibliography.entry(*number).or_default().push(ev);
        }
    }
    for (number, group) in &bibliography {
        let ev = group[0];
        let source_meta: Value = serde_json::from_str(ev["source_meta"].as_str().unwrap_or("{}")).unwrap_or_default();
        let raw_title = ev["source_title"].as_str().unwrap_or("来源材料");
        let title = source_meta["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(raw_title);
        let digest = ev["source_digest"].as_str().unwrap_or("");
        let source_text = if digest.is_empty() { None } else {
            if !source_cache.contains_key(digest) {
                if let Ok(bytes) = state.blobs.read(digest) { source_cache.insert(digest.to_string(), String::from_utf8_lossy(&bytes).to_string()); }
            }
            source_cache.get(digest).map(String::as_str)
        };
        let url = ["url", "sourceUrl", "originUrl"].iter()
            .filter_map(|key| source_meta[*key].as_str())
            .map(str::trim).find(|url| !url.is_empty()).unwrap_or("");
        let title = crate::report::source_label(title, url, source_text);
        let source = if url.starts_with("https://") || url.starts_with("http://") {
            format!("[{}]({})", crate::report::cell(&title).replace(['[',']'], ""), url.replace(')', "%29").replace(' ', "%20"))
        } else { crate::report::cell(&title) };
        let locations: Vec<String> = group.iter().filter_map(|ev| {
            let locator: Value = serde_json::from_str(ev["locator"].as_str().unwrap_or("{}")).ok()?;
            if let Some(page) = locator["page"].as_i64() { Some(format!("第 {} 页", page)) }
            else { locator["line"].as_i64().or_else(|| locator["startLine"].as_i64()).map(|line| format!("第 {} 行",line)) }
        }).collect();
        let distinct: std::collections::BTreeSet<String> = locations.into_iter().collect();
        let locator = if distinct.is_empty() { "见任务依据记录".into() } else { distinct.iter().take(6).cloned().collect::<Vec<_>>().join("、") };
        markdown.push_str(&format!("| [{}] | {} | {} · {} | {} |\n", number, source, crate::report::cell(ev["authority"].as_str().unwrap_or("C")), ev["created_at"].as_str().unwrap_or("").split('T').next().unwrap_or("未记录"), crate::report::cell(&locator)));
    }
    if bibliography.is_empty() { markdown.push_str("| - | 尚无已核实来源 | - | 需补证后形成信用判断 |\n"); }
    let sections = sections_out;
    let report_references: Vec<Value> = sections.iter()
        .flat_map(|section| section["referenceBindings"].as_array().cloned().unwrap_or_default())
        .collect();
    assurance["reportReferences"] = json!(report_references);

    let assurance_digest=crate::scenario::digest_text(&assurance.to_string());
    let (digest, size) = state.blobs.put_text(&markdown)?;
    let version_id = new_id("artv");
    let artifact_id = new_id("art");
    let now = now();
    let version: i64 = state.db.write(|tx| {
        let existing: Option<(String, i64)> = tx.tx.query_row("SELECT id,current_version FROM artifacts WHERE task_id=? AND kind='report' ORDER BY created_at LIMIT 1", params![id.task_id], |row| Ok((row.get(0)?, row.get(1)?))).ok();
        let (artifact_id, version) = if let Some((aid, cur)) = existing {
            let v = cur + 1;
            tx.tx.execute("UPDATE artifacts SET current_version=?, name=? WHERE id=?", params![v, title, aid])?;
            (aid, v)
        } else {
            tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?,'report',?,1,?)", params![artifact_id, id.task_id, title, now])?;
            (artifact_id.clone(), 1)
        };
        let meta = json!({ "sections": sections, "missingSections": missing, "requirementVersion": task["requirement_version"], "presentationVersion": 4, "referenceCount": bibliography.len(), "assurance": assurance, "assuranceDigest": assurance_digest, "historicalUnresolved": unresolved });
        tx.tx.execute("DELETE FROM report_section_drafts WHERE task_id=? AND requirement_version=?", params![id.task_id, task["requirement_version"].as_i64().unwrap_or(1)])?;
        tx.tx.execute(
            "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,?, 'report', ?,?, 'text/markdown', ?,?,NULL,?,?)",
            params![version_id, artifact_id, id.task_id, version, title, digest, size as i64, id.execution_id, meta.to_string(), now],
        )?;
        // A rendered report completes the main-agent nodes (cross-check + report),
        // but the task is only ready for user review after every professional part
        // in the CURRENT plan version is DONE. This prevents an interim report from
        // making a rework look finished while a child is still executing.
        tx.tx.execute(
            "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND assignee='main'",
            params![now, id.task_id, id.task_id],
        )?;
        let pending_parts: i64 = tx.tx.query_row(
            "SELECT COUNT(*) FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND assignee<>'main' AND lower(status) NOT IN ('done','completed','cancelled')",
            params![id.task_id, id.task_id],
            |row| row.get(0),
        )?;
        let ready = if pending_parts == 0 { "REVIEWING" } else { "ACTIVE" };
        tx.tx.execute("UPDATE tasks SET status=?, updated_at=? WHERE id=?", params![ready, now, id.task_id])?;
        let rendered = tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "report.rendered", json!({ "artifactVersionId": version_id, "version": version, "digest": digest, "missingSections": missing, "assurance": crate::assurance::summary(&assurance), "assuranceDigest": assurance_digest }))?;
        tx.tx.execute("UPDATE artifact_versions SET record_id=? WHERE id=?", params![rendered.record_id, version_id])?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "artifact.created", json!({ "artifactId": artifact_id, "artifactVersionId": version_id, "kind": "report", "name": title }))?;
        Ok(version)
    })?;
    Ok(
        json!({ "artifactVersionId": version_id, "artifactId": artifact_id, "version": version, "digest": digest, "missingSections": missing, "assurance": crate::assurance::summary(&assurance), "assuranceDigest": assurance_digest }),
    )
}

async fn tool_archive_report(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_archive_report is main-only");
    }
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

fn tool_update_assignment(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_update_assignment is main-only");
    }
    let execution_id = args["executionId"].as_str().unwrap_or("");
    let note = args["note"]
        .as_str()
        .or(args["goal"].as_str())
        .unwrap_or("");
    let version: i64 = state.db.write(|tx| {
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
        let dir = std::env::temp_dir().join(format!(
            "af-test-{}-{}",
            tag,
            uuid::Uuid::new_v4().simple()
        ));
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
            .install_skill_text("clause-check", "条款逐条核对", "# 条款逐条核对\n\n逐条核对强制条款。", "test")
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
        assert!(prompt.contains("`{{claim:<metric>}}`"), "Pi must receive the exact double-brace syntax accepted by report rendering");
        assert!(prompt.contains("设备投标响应"), "business missing from prompt");
        assert!(prompt.contains("可用专业角色目录"), "role catalog missing");
        assert!(prompt.contains("合规 Agent"), "specialist catalog missing");
        assert!(prompt.contains("技术响应"), "delivery template missing");
        assert!(prompt.contains("根据招标文件生成响应"), "task goal missing");
        let compliance_prompt =
            build_system_prompt(&state, task_id, "exec_compliance").unwrap();
        assert!(compliance_prompt.contains("条款逐条核对"), "skill body missing");
        assert!(compliance_prompt.contains("合规 Agent"), "role prompt missing");
        assert!(!compliance_prompt.contains("可用专业角色目录"), "catalog should be main-only");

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
        assert!(result["citation"].as_str().unwrap().starts_with("plugin:finance-query"));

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
            revoked.unwrap_err().to_string().contains("CONNECTION_REVOKED"),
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

    fn setup() -> (AppState, ExecIdentity) {
        let data_dir = std::env::temp_dir().join(format!(
            "af-gate-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&data_dir).unwrap();
        let scenario_dir = repo_root().join("scenarios").join("bank-credit-research");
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
        let effective: EffectiveScenario = {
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
            effective.authority.primary_hosts.iter().any(|h| h == "sse.com.cn"),
            "the A/B/C policy must be frozen with the task"
        );

        let task_id = "task_gate_test".to_string();
        let now = now();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at,kind,scenario_revision_id)
                     VALUES (?,?,?,?, 'ACTIVE', ?,?, 1,0,0,0,0,NULL,'{}',?,?, 'business', ?)",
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
        persist_live_message(&state.db, &identity.task_id, &identity.execution_id, &live, &live.text("text"), &live.text("thinking"), false).unwrap();
        let snapshot = || crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec![]).unwrap();
        let during = snapshot();
        assert_eq!(during["messages"][0]["content"], "第一段正文第二段正文");
        assert_eq!(during["messages"][0]["thinking"], "第一段思考第二段思考");
        assert_eq!(during["messages"][0]["streamState"], "streaming");
        persist_live_message(&state.db, &identity.task_id, &identity.execution_id, &live, &live.text("text"), &live.text("thinking"), true).unwrap();
        // Late frames cannot overwrite completed history.
        persist_live_message(&state.db, &identity.task_id, &identity.execution_id, &live, "late", "late", false).unwrap();
        for i in 0..310 {
            insert_message_with_thinking(&state.db, &identity.task_id, &identity.execution_id, "assistant", if i % 2 == 0 {"main"} else {"risk-analyst"}, &format!("record {i}"), Some("独立思考")).unwrap();
        }
        let after = snapshot();
        assert_eq!(after["messages"].as_array().unwrap().len(), 311);
        let final_message = after["messages"].as_array().unwrap().iter().find(|m| m["id"] == live.id).unwrap();
        for key in ["id", "content", "thinking", "createdAt", "ordinal", "executionId"] {
            assert_eq!(final_message[key], during["messages"][0][key], "{key}");
        }
        assert_eq!(final_message["streamState"], "complete");
        assert!(final_message["revision"].as_u64().unwrap() > during["messages"][0]["revision"].as_u64().unwrap());
        assert_eq!(after["messages"], snapshot()["messages"]);
        assert!(after["domain"]["knowledge"].as_array().unwrap().len() > 0);
        assert!(after["domain"]["roleBindings"]["main"]["knowledge"].as_array().unwrap().len() > 0);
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
        assert_eq!(render_claim_placeholders(text, &[], &allowed).unwrap(), text);
        for invalid in ["隆22转债余额22亿元", "日期2026-04-290", "规范K-MET-FIN-010", "毛利率29%"] {
            assert!(render_claim_placeholders(invalid, &[], &allowed).is_err(), "{invalid}");
        }
    }

    #[test]
    fn continuation_prompt_is_busy_until_runtime_settles() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_prompt','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let mut child = Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let process = Arc::new(PiProcess { stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())), child: Arc::new(Mutex::new(child)), run_state: Arc::new(Mutex::new("IDLE".into())), current_message: Arc::new(Mutex::new(None)) });
        state.real.put(&identity.execution_id, process.clone());
        send_prompt(&state, &identity.execution_id, "继续").unwrap();
        assert_eq!(execution_row(&state.db, &identity.execution_id).unwrap()["run_state"], "RUNNING");
        send_prompt(&state, &identity.execution_id, "补充约束").unwrap();
        let dispatched: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='execution.running'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(dispatched, 1, "a steering message must not start a second turn");
        on_record(&state, &identity.task_id, &identity.execution_id, &process, json!({"type":"agent_settled"}));
        assert_eq!(execution_row(&state.db, &identity.execution_id).unwrap()["run_state"], "IDLE");
        let mut child = process.child.lock().unwrap();
        child.kill().unwrap(); child.wait().unwrap();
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
        tool_plan(&state,&identity,&json!({"nodes":[{"nodeId":"child","title":"专业分析","assignee":"financial-analyst","deps":[]}]})).unwrap();
        let mut child=Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let process=Arc::new(PiProcess{stdin:Arc::new(Mutex::new(child.stdin.take().unwrap())),child:Arc::new(Mutex::new(child)),run_state:Arc::new(Mutex::new("IDLE".into())),current_message:Arc::new(Mutex::new(None))});
        state.real.put(&identity.execution_id,process.clone());
        nudge_main_if_stuck(&state,&identity.task_id,&identity.execution_id);
        let event=state.db.read(|c|get_json(c,"SELECT payload FROM audit_events WHERE task_id=? AND type='main.nudged' ORDER BY seq DESC LIMIT 1",params![identity.task_id])).unwrap();
        let run_state=execution_row(&state.db,&identity.execution_id).unwrap()["run_state"].clone();
        *process.run_state.lock().unwrap()="IDLE".into();
        nudge_main_if_stuck(&state,&identity.task_id,&identity.execution_id);
        let count=||state.db.read(|c|c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",params![identity.task_id],|r|r.get::<_,i64>(0))).unwrap();
        let after_cooldown=count();
        state.db.write(|tx|{
            tx.audit(&identity.task_id,Some(&identity.execution_id),Actor::af(),"message.user",json!({}))?;
            tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,expires_at,created_at) VALUES ('req_review',?,?,'question','PENDING','确认政策','{}',?,?)",params![identity.task_id,identity.execution_id,now(),now()])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state,&identity.task_id,&identity.execution_id);
        let after_human=count();
        let review:String=state.db.read(|c|c.query_row("SELECT review_state FROM execution_results WHERE id='result_review_child'",[],|r|r.get(0))).unwrap();
        let mut child=process.child.lock().unwrap();child.kill().unwrap();child.wait().unwrap();
        assert_eq!(run_state,"RUNNING");
        assert!(event.unwrap()["payload"].as_str().unwrap().contains("result_review_child"));
        assert_eq!(after_cooldown,1,"review reminders must remain rate limited");
        assert_eq!(after_human,1,"pending human decisions block automatic continuation");
        assert_eq!(review,"PENDING","supervision never substitutes for substantive review");
    }

    #[test]
    fn human_continuation_resets_supervision_and_snapshot_explains_truncation() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_supervision','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state, &identity, &json!({"nodes":[{"nodeId":"report","title":"报告渲染","assignee":"main","deps":[]}]})).unwrap();
        let event = |kind: &str, payload: Value| state.db.write(|tx| {
            tx.audit(&identity.task_id, Some(&identity.execution_id), Actor::af(), kind, payload)?;
            Ok(())
        }).unwrap();
        let snap = || crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec![]).unwrap();
        for _ in 0..10 { event("main.nudged", json!({})); }
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(snap()["executions"][0]["stage"], "MAIN_PAUSED");
        event("message.user", json!({"targetRole":"main"}));
        let boundary = supervision_boundary(&state.db.read_conn(), &identity.task_id).unwrap();
        assert!(boundary > 10);
        assert_eq!(snap()["executions"][0]["stage"], "MAIN_PENDING");
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(snap()["executions"][0]["stage"], "MAIN_PENDING", "old cap must not pause a new request");
        event("message.assistant", json!({}));
        event("execution.truncated", json!({"outputTokens":8192}));
        assert_eq!(snap()["executions"][0]["stage"], "MAIN_INTERRUPTED");
        assert!(snap()["executions"][0]["error"].as_str().unwrap().contains("8192"));
        event("message.assistant", json!({}));
        assert_eq!(snap()["executions"][0]["stage"], "MAIN_PENDING", "a later complete message supersedes the interruption");
        event("execution.truncated", json!({"outputTokens":8192}));
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(snap()["executions"][0]["stage"], "MAIN_PAUSED", "retries stay bounded within a request");
        event("task.recovered", json!({}));
        assert_eq!(snap()["executions"][0]["stage"], "MAIN_PENDING");
        let old_attempts: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(old_attempts, 10, "reset must preserve history");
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
        persist_live_message(&state.db, &identity.task_id, &identity.execution_id, &live, &live.text("text"), &live.text("thinking"), false).unwrap();
        stop_task(&state, &identity.task_id);
        live.update(0, "text", "迟到内容", false);
        assert!(persist_live_message(&state.db, &identity.task_id, &identity.execution_id, &live, &live.text("text"), "", false).unwrap().is_none());
        let snap = crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec![]).unwrap();
        assert_eq!(snap["messages"][0]["content"], "停止前已经可见的正文");
        assert_eq!(snap["messages"][0]["thinking"], "停止前的思考");
        assert_eq!(snap["messages"][0]["streamState"], "interrupted");
        let mut orphan = LiveMessage::new();
        orphan.update(0, "text", "重启前已经保存", false);
        persist_live_message(&state.db, &identity.task_id, &identity.execution_id, &orphan, &orphan.text("text"), "", false).unwrap();
        let config = (*state.config).clone();
        drop(state);
        let recovered = AppState::new(config).unwrap();
        let snap = crate::snapshot::build_snapshot(&recovered.db, &identity.task_id, "user_test", vec![]).unwrap();
        let restored = snap["messages"].as_array().unwrap().iter().find(|m| m["id"] == orphan.id).unwrap();
        assert_eq!(restored["content"], "重启前已经保存");
        assert_eq!(restored["streamState"], "interrupted");
        assert_eq!(restored["revision"], orphan.revision + 1);
    }

    #[tokio::test]
    async fn generated_industries_assemble_read_evaluate_and_audit_without_industry_code() {
        for package in ["food-cold-chain", "construction-acceptance"] {
            let data = std::env::temp_dir().join(format!("af-industry-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&data).unwrap();
            let config_path = data.join("af.yaml");
            std::fs::write(&config_path, format!("projectId: af-industry\ndataDir: {}\nscenario:\n  dir: {}\npolicies:\n  roleTools:\n    main: [af.plan, af.delegate, af.review_result, af.report_render, af.knowledge_read]\n    domain-reviewer: [af.context_read, af.material_list, af.material_read, af.knowledge_read, af.finding_commit, af.submit_result]\npi:\n  mode: real\n  command: /bin/true\n", data.display(), repo_root().join("scenarios").join(package).display())).unwrap();
            let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
            let state = AppState::new(config).unwrap();
            let effective = state.scenarios.current_effective().unwrap().expect("assembled revision");
            assert_eq!(effective.domain_packages[0].id, package);
            assert!(effective.roles["domain-reviewer"].tools.contains(&"af.knowledge_read".to_string()));
            assert!(!effective.roles["domain-reviewer"].tools.contains(&"af.delegate".to_string()));
            assert!(effective.delivery.sections.iter().any(|s| s.required));
            let identity = ExecIdentity { task_id: "task_industry".into(), execution_id: "exec_industry".into(), role: "domain-reviewer".into(), generation: 1 };
            state.db.write(|tx| {
                tx.tx.execute("INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at,scenario_revision_id,effective_config) VALUES (?,?,'test','user_test','ACTIVE',?,'scn_industry',?,?,?,?)", params![identity.task_id, package, effective.scenario_id, now(), now(), effective.revision_id, serde_json::to_string(&*effective)?])?;
                tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_industry',?,'ACTIVE','RUNNING','PRESENT',1,?,?,?)", params![identity.execution_id, identity.task_id, identity.role, serde_json::to_string(&effective.roles["domain-reviewer"].tools)?, now(), now()])?;
                Ok(())
            }).unwrap();
            let knowledge = &effective.knowledge[0];
            let read = handle_tool(&state, identity.clone(), "af.knowledge_read", json!({"id": knowledge.id}), "read").await.unwrap();
            assert_eq!(read["content"], knowledge.text);
            let build_id = format!("K-AF-BUILD-{}", package.to_uppercase());
            let build = handle_tool(&state, identity.clone(), "af.knowledge_read", json!({"id": build_id}), "build-contract").await.unwrap();
            let intake_manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo_root().join("packages").join(package).join("build-manifest.json")).unwrap()).unwrap();
            assert!(build["content"].as_str().unwrap().contains(intake_manifest["intakeDigest"].as_str().unwrap()));
            assert!(build["content"].as_str().unwrap().contains("metric@period#scope!findingId"));
            assert!(effective.knowledge.iter().any(|k| k.id == build_id));
            let section = effective.delivery.sections.iter().find(|s| s.key == "assessment").unwrap();
            assert!(section.require_table);
            assert_eq!(section.required_tables["指标、证据与履约评价"].last().unwrap(), "判断影响");
            assert!(handle_tool(&state, identity.clone(), "af.delegate", json!({}), "denied").await.is_err());
            let intake: Value = serde_json::from_str(&std::fs::read_to_string(repo_root().join("examples/domain-intake").join(format!("{package}.json"))).unwrap()).unwrap();
            let metric = intake["metrics"][0]["id"].as_str().unwrap();
            for (index, fixture) in intake["fixtures"].as_array().unwrap().iter().enumerate() {
                let material = materials::upload(&state.db, &state.blobs, &identity.task_id, "user_test", &format!("case-{index}.txt"), Some("text/plain"), fixture.to_string().as_bytes(), None, None, None).unwrap();
                let evidence = materials::ensure_evidence(&state.db, &state.blobs, &identity.task_id, material["materialVersionId"].as_str().unwrap(), metric).unwrap();
                let claims = fixture["facts"].get(metric).map(|v| vec![json!({"metric": metric, "value": v, "unit": intake["metrics"][0]["unit"], "evidenceId": evidence, "entity":"合成验收对象", "period":"2025", "scope":format!("case-{index}")})]).unwrap_or_default();
                let finding = handle_tool(&state, identity.clone(), "af.finding_commit", json!({"key": format!("assessment-{index}"), "statement": "根据任务材料检查演示委托条件", "evidenceRefs": [evidence], "citations": [knowledge.id], "claims": claims}), "commit").await.unwrap();
                assert_eq!(finding["verdicts"][0]["verdict"], fixture["expect"]["verdicts"][&effective.rules[0].id]);
            }
            let snap = crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec![]).unwrap();
            assert_eq!(snap["findings"].as_array().unwrap().len(), 3);
            assert_eq!(snap["domain"]["reads"].as_array().unwrap().len(), 2);
            assert_eq!(snap["domain"]["rules"][0]["pass"], 1);
            assert_eq!(snap["domain"]["rules"][0]["fail"], 1);
            assert_eq!(snap["domain"]["rules"][0]["notEvaluable"], 1);
            assert!(snap["audit"].as_array().unwrap().iter().any(|e| e["type"] == "tool.denied"));
            assert_eq!(snap["findings"][0]["evidence"][0]["materialVersionId"], snap["artifacts"][0]["versions"][0]["id"]);
            assert_eq!(effective.delivery.obligations.len(),1);
            let main=ExecIdentity{role:"main".into(),execution_id:"exec_domain_main".into(),..identity.clone()};
            state.db.write(|tx|{tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_domain_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",params![main.execution_id,main.task_id,now(),now()])?;Ok(())}).unwrap();
            let ids:Vec<_>=snap["findings"].as_array().unwrap().iter().filter(|f|f["state"]=="CONFIRMED").map(|f|f["id"].clone()).collect();
            let finding_id = |key: &str| snap["findings"].as_array().unwrap().iter().find(|f| f["key"] == key).unwrap()["id"].as_str().unwrap();
            let normal = format!("{{{{claim:{metric}@2025#case-0!{}}}}}", finding_id("assessment-0"));
            let abnormal = format!("{{{{claim:{metric}@2025#case-1!{}}}}}", finding_id("assessment-1"));
            let analysis = "仅核查演示委托条件，正常与异常记录分别保留，尚未取得正式放行授权；责任岗应复核原始记录与有效标准。";
            let mut report=json!({"title":"跨行业履约测试","sections":[{"key":"assessment","body":format!("正常样本 {normal}，异常样本 {abnormal}。{analysis}"),"findingIds":ids,"assessments":[{"obligationId":effective.delivery.obligations[0].id,"status":"supported","analysis":"展示正常与异常测量原值及各自证据","creditImpact":"异常需要复查，待确认政策不能直接作为正式验收结论","nextAction":"责任岗复核对象、记录及有效标准后再决策"}]},{"key":"missing","body":"未取得正式委托标准确认与完整抽检范围，需补证复核。"}]});
            let before: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM artifact_versions WHERE kind='report'", [], |r| r.get(0))).unwrap();
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("必答小节"), "{error}");
            report["sections"][0]["body"] = json!(format!("### 指标、证据与履约评价\n\n{analysis}\n\n正常样本 {normal}，异常样本 {abnormal}。"));
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("表"), "{error}");
            let after: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM artifact_versions WHERE kind='report'", [], |r| r.get(0))).unwrap();
            assert_eq!(before, after, "结构不合格时不能写入已发布报告");
            let table = format!("| 指标 | 主体 | 期间 | 范围 | 数值 | 单位 | 证据 | 规则判定 | 判断影响 |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n| 观测值 | 合成验收对象 | 对应观察期 | 正常样本 | {normal} | 见指标值 | 任务原始记录 | 符合演示条件 | 待正式标准复核 |\n| 观测值 | 合成验收对象 | 对应观察期 | 异常样本 | {abnormal} | 见指标值 | 任务原始记录 | 超出委托条件 | 暂缓判断并复查 |");
            report["sections"][0]["body"] = json!(format!("### 指标、证据与履约评价\n\n{analysis}\n\n{}", table.replace("判断影响", "备注")));
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("专业分析表"), "{error}");
            report["sections"][0]["body"] = json!(format!("### 指标、证据与履约评价\n\n{analysis}\n\n{table}"));
            let rendered=tool_report_render(&state,&main,&report).unwrap();
            assert_eq!(rendered["assurance"]["policyPending"],1);
            assert_eq!(rendered["assurance"]["decisionBoundary"],"research_only");
            let meta:String=state.db.read(|c|c.query_row("SELECT meta FROM artifact_versions WHERE id=?",params![rendered["artifactVersionId"].as_str().unwrap()],|r|r.get(0))).unwrap();
            let frozen:Value=serde_json::from_str(&meta).unwrap();
            assert!(!frozen["assurance"]["evidence"].as_array().unwrap().is_empty());
            assert!(!frozen["assurance"]["reportReferences"].as_array().unwrap().is_empty());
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
        let mut effective=(*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
        effective.delivery.obligations.clear();
        state.db.write(|tx| { tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?",params![serde_json::to_string(&effective)?,id.task_id])?;Ok(()) }).unwrap();
    }

    #[test]
    fn business_assurance_gates_publication_and_freezes_versioned_evidence() {
        let (state, id)=setup();
        let effective=state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        assert_eq!(effective.delivery.obligations.len(),95);
        assert_eq!(effective.knowledge.iter().find(|k|k.id=="K-POL-PV-B01").unwrap().package_id,"photovoltaic-credit");
        let preflight=tool_report_render(&state,&id,&json!({"assessOnly":true,"sections":[]})).unwrap();
        assert_eq!(preflight["canPublish"],false);
        assert_eq!(preflight["criticalOpenItems"].as_array().unwrap().len(),90);
        let page=tool_context_read(&state,&id,&json!({"section":"obligations","limit":10})).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(),10);
        assert_eq!(page["nextOffset"],10);
        let mut report=render_args(&["subject","industry","operations","financial","risk","recommendation","sensitivity","missing"]);
        assert!(tool_report_render(&state,&id,&report).unwrap_err().to_string().contains("领域履约未完成"));
        for section in report["sections"].as_array_mut().unwrap() {
            section["assessments"]=json!(effective.delivery.obligations.iter().filter(|o|section["key"]==o.section).map(|o|json!({"obligationId":o.id,"status":"gap","reason":"合成回归未提供该事项所需原始材料","analysis":"本项尚未取证，不将未知作为零值或无风险","creditImpact":"不足以支持本项完整判断","nextAction":"由指定责任角色按冻结知识清单补证","review":o.assessment_fields.iter().map(|(field,choices)|(field.clone(),choices.iter().find(|s|["缺输入","未核实","政策待确认"].contains(&s.as_str())).cloned().unwrap_or_else(||"本次完整观察期间待确认".into()))).collect::<std::collections::BTreeMap<_,_>>()})).collect::<Vec<_>>());
        }
        let first=tool_report_render(&state,&id,&report).unwrap();
        assert_eq!(first["assurance"]["decisionBoundary"],"research_only");
        let mut args=finding_args(0.10,"financials.asset_liability_ratio.latest");
        for claim in args["claims"].as_array_mut().unwrap() {
            claim["entity"]=json!("测试主体"); claim["period"]=json!("2025");claim["scope"]=json!("合并");
        }
        let finding=commit_finding(&state,&id,&args,None,false).unwrap();
        assert!(tool_report_render(&state,&id,&report).unwrap_err().to_string().contains("已核实指标"));
        report["sections"][3]["findingIds"]=json!([finding["findingId"]]);
        let selector=format!("financials.asset_liability_ratio.latest@2025#合并!{}",finding["findingId"].as_str().unwrap());
        report["sections"][3]["body"]=json!(format!("{}\n已核实资产负债率 {{{{claim:{selector}}}}}；其余年度未取证。",report["sections"][3]["body"].as_str().unwrap()));
        let metric=report["sections"][3]["assessments"].as_array_mut().unwrap().iter_mut().find(|a|a["obligationId"]=="OB-PV-METRIC-13").unwrap();
        metric["status"]=json!("supported");
        metric["review"]=json!({"数值状态":"已计算","评分状态":"政策待确认","条件与口径":"同一合并主体"});
        let historical_gap="资产负债率尚未计算：这是后续取证前的历史观察";
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('result_historical_gap',?,?,1,1,'早期取证','[]','[]','[]',?,'ACCEPTED',?)",params![id.task_id,id.execution_id,json!([historical_gap]).to_string(),now()])?;
            Ok(())
        }).unwrap();
        let second=tool_report_render(&state,&id,&report).unwrap();
        assert_eq!(second["version"],2);
        let frozen_before:String=state.db.read(|c|c.query_row("SELECT meta FROM artifact_versions WHERE id=?",params![second["artifactVersionId"].as_str().unwrap()],|r|r.get(0))).unwrap();
        let before:Value=serde_json::from_str(&frozen_before).unwrap();
        assert_eq!(before["historicalUnresolved"],json!([historical_gap]));
        let published=String::from_utf8(state.blobs.read(second["digest"].as_str().unwrap()).unwrap()).unwrap();
        assert!(!published.contains(historical_gap),"historical child observations must not contradict later verified calculations in the reader-facing current gap list");
        assert!(published.contains("合成回归未提供该事项所需原始材料"),"current publication-time gaps must remain visible");
        assert!(published.contains("原始待核记录另存于本报告审计快照"));
        let bindings=before["sections"][3]["referenceBindings"].as_array().unwrap();
        assert_eq!(bindings.len(),1);
        assert_eq!(bindings[0]["selector"],selector);
        assert_eq!(bindings[0]["findingId"],finding["findingId"]);
        assert_eq!(bindings[0]["entity"],"测试主体");
        assert_eq!(bindings[0]["period"],"2025");
        assert_eq!(bindings[0]["scope"],"合并");
        assert_eq!(bindings[0]["value"],0.1);
        assert_eq!(bindings[0]["unit"],"ratio");
        assert_eq!(bindings[0]["evidenceIds"],json!(["ev_gate"]));
        assert_eq!(before["assurance"]["reportReferences"],json!(bindings));
        assert_eq!(before["assuranceDigest"],crate::scenario::digest_text(&before["assurance"].to_string()));
        for (finding_ids, claim_selector) in [(json!([]),selector.clone()),(json!([finding["findingId"]]),"financials.asset_liability_ratio.latest@2025#合并!another-task-finding".into())] {
            let mut invalid=report.clone();
            invalid["sections"][3]["findingIds"]=finding_ids;
            invalid["sections"][3]["body"]=json!(report["sections"][3]["body"].as_str().unwrap().replace(&selector,&claim_selector));
            assert!(tool_report_render(&state,&id,&invalid).is_err(),"an explicit selector must not bypass chapter/task binding");
        }
        state.db.write(|tx| {tx.tx.execute("UPDATE evidence SET quote='后续取证变化' WHERE id='ev_gate'",[])?;Ok(())}).unwrap();
        let stored:String=state.db.read(|c|c.query_row("SELECT meta FROM artifact_versions WHERE id=?",params![second["artifactVersionId"].as_str().unwrap()],|r|r.get(0))).unwrap();
        let frozen:Value=serde_json::from_str(&stored).unwrap();
        assert_eq!(stored,frozen_before,"later evidence or failed publication cannot rewrite an existing report snapshot");
        assert_eq!(frozen["assurance"]["evidence"][0]["quote"],"资产总计 1000，负债合计 100，资产负债率10%");
        assert_eq!(frozen["assurance"]["configDigest"],effective.digest);
        let exported=crate::audit::export(&state.db,&state.blobs,&state.task_fs,&id.task_id,"user_test").unwrap();
        assert_eq!(exported["files"].as_array().unwrap().iter().filter(|f|f["path"].as_str().unwrap_or("").starts_with("assurance/")).count(),2);
        state.db.write(|tx| {tx.tx.execute("UPDATE artifact_versions SET meta=json_set(meta,'$.assurance.decisionBoundary','forged') WHERE id=?",params![second["artifactVersionId"].as_str().unwrap()])?;Ok(())}).unwrap();
        assert!(crate::audit::export(&state.db,&state.blobs,&state.task_fs,&id.task_id,"user_test").is_err());
        let original=String::from_utf8(state.blobs.read(first["digest"].as_str().unwrap()).unwrap()).unwrap();
        assert!(original.contains("关键取证或政策条件未闭环"));
        assert!(original.contains("合规准入逐项核查"));
        assert!(!original.contains("后续取证变化"));
    }

    #[test]
    fn child_result_references_saved_findings_without_rewriting_claims() {
        let (state,id)=setup();
        let child=ExecIdentity{execution_id:"child_refs".into(),role:"financial-analyst".into(),..id.clone()};
        let finding=commit_finding(&state,&child,&finding_args(0.1,"financials.asset_liability_ratio.latest"),None,false).unwrap();
        let fid=finding["findingId"].as_str().unwrap();
        let before:String=state.db.read(|c|c.query_row("SELECT claims FROM findings WHERE id=?",params![fid],|r|r.get(0))).unwrap();
        let args=json!({"summary":"已保存的计算与取证，请按原结论验收","findingRefs":[fid],"unresolved":["尚缺未取得的期间"]});
        let other=ExecIdentity{execution_id:"unrelated_child".into(),..child.clone()};
        assert!(tool_submit_result(&state,&other,&args).unwrap_err().to_string().contains("本任务、本执行"));
        let submitted=tool_submit_result(&state,&child,&args).unwrap();
        assert_eq!(submitted["referencedFindings"][0]["findingId"],fid);
        let after:String=state.db.read(|c|c.query_row("SELECT claims FROM findings WHERE id=?",params![fid],|r|r.get(0))).unwrap();
        assert_eq!(before,after);
        let result:String=state.db.read(|c|c.query_row("SELECT findings FROM execution_results WHERE id=?",params![submitted["resultId"].as_str().unwrap()],|r|r.get(0))).unwrap();
        assert!(result.contains("fin-debt"));
        state.db.write(|tx|{tx.tx.execute("UPDATE findings SET state='UNVERIFIED' WHERE id=?",params![fid])?;Ok(())}).unwrap();
        assert!(tool_submit_result(&state,&child,&args).is_err());
    }

    fn render_args(keys: &[&str]) -> Value {
        let package: Value = serde_yaml::from_str(&std::fs::read_to_string(repo_root().join("packages/common-credit/package.yaml")).unwrap()).unwrap();
        json!({
            "title": "测试报告",
            "sections": keys.iter().map(|key| {
                let spec = package["assets"]["delivery"]["sections"].as_array().unwrap().iter().find(|s| s["key"] == *key);
                let headings = spec.and_then(|s| s["requiredHeadings"].as_array()).cloned().unwrap_or_default();
                let body = headings.iter().filter_map(Value::as_str).map(|h| {
                    let columns=spec.and_then(|s|s["requiredTables"][h].as_array()).map(|a|a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or(vec!["指标","事实","信用影响"]);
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
        let material = materials::upload(&state.db, &state.blobs, &identity.task_id, "user_test",
            "年度报告", Some("text/plain"), "资产总计 1000，负债合计 100，资产负债率10%".as_bytes(),
            None, Some("https://example.org/annual-report.pdf"), None).unwrap();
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
        let error = tool_report_render(&state, &identity, &render_args(&["unknown-section"]))
            .unwrap_err();
        assert!(error.to_string().contains("未知章节"), "{error}");

        // Required sections cannot be omitted.
        let error = tool_report_render(&state, &identity, &render_args(&["subject"])).unwrap_err();
        assert!(error.to_string().contains("必答章节"), "{error}");

        // Full required set renders and carries the server-computed numbers.
        let response = tool_report_render(
            &state,
            &identity,
            &render_args(&["subject", "industry", "operations", "financial", "risk", "recommendation", "sensitivity", "missing"]),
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
        assert!(markdown.contains("[年度报告](https://example.org/annual-report.pdf)"), "uploaded provenance must survive empty legacy URL fields");

        // A repeated metric must identify every affected chapter, without
        // rewriting either the findings or the persisted report/drafts.
        let mut unbound = render_args(&["subject", "industry", "operations", "financial", "risk", "recommendation", "sensitivity", "missing"]);
        for index in [2, 3] {
            unbound["sections"][index]["findingIds"] = json!([]);
            let body = unbound["sections"][index]["body"].as_str().unwrap().to_string();
            unbound["sections"][index]["body"] = json!(format!("{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}", body));
        }
        let error = tool_report_render(&state, &identity, &unbound).unwrap_err().to_string();
        assert!(error.contains("2项") && error.contains("章节 operations") && error.contains("章节 financial"), "{error}");
        assert_eq!(state.db.read(|c| c.query_row("SELECT COUNT(*) FROM report_section_drafts WHERE task_id=?", params![identity.task_id], |r| r.get::<_, i64>(0))).unwrap(), 0);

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
            &render_args(&["subject", "industry", "operations", "financial", "risk", "recommendation", "sensitivity", "missing"]),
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
        let data = std::path::PathBuf::from(std::env::var("AF_REPORT_REVIEW_DATA").unwrap()).canonicalize().unwrap();
        assert!(data.starts_with(std::env::temp_dir().canonicalize().unwrap()) || data.starts_with(std::path::Path::new("/tmp").canonicalize().unwrap()), "validation requires a temporary data copy");
        assert!(data.join("ISOLATED_REPORT_VALIDATION").is_file());
        let input: Value = serde_json::from_str(&std::fs::read_to_string(std::env::var("AF_REPORT_REVIEW_INPUT").unwrap()).unwrap()).unwrap();
        let output = std::path::PathBuf::from(std::env::var("AF_REPORT_REVIEW_OUT").unwrap());
        std::fs::create_dir_all(&output).unwrap();
        let config = crate::config::load_config(None, Some(data.to_str().unwrap())).unwrap();
        let state = AppState::new(config).unwrap();
        state.scenarios.sync_packages(&["photovoltaic-credit".into()]).unwrap();
        let task_id = input["taskId"].as_str().unwrap();
        let effective: String = state.db.read(|c| c.query_row("SELECT effective FROM scenario_revisions WHERE id=(SELECT active_revision_id FROM scenario_workspace)",[],|r|r.get(0))).unwrap();
        state.db.write(|tx| {tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?",params![effective,task_id])?;Ok(())}).unwrap();
        let execution_id = latest_main(&state,task_id).unwrap();
        let id = ExecIdentity { task_id: task_id.into(), execution_id, role: "main".into(), generation: 1 };
        for section in input["sections"].as_array().unwrap() {
            let saved=tool_report_render(&state,&id,&json!({"title":input["title"],"draft":true,"sections":[section],"allowedLiterals":input["allowedLiterals"]})).unwrap();
            assert_eq!(saved["status"],"DRAFT_SAVED");
        }
        let result=tool_report_render(&state,&id,&json!({"title":input["title"],"useDraft":true,"sections":[]})).unwrap();
        let bytes=state.blobs.read(result["digest"].as_str().unwrap()).unwrap();
        let markdown=String::from_utf8(bytes).unwrap();
        std::fs::write(output.join("longi-credit-readable.md"),&markdown).unwrap();
        std::fs::write(output.join("longi-credit-readable.html"),crate::pdf::render_html(&markdown)).unwrap();
        std::fs::write(output.join("longi-credit-readable.pdf"),crate::pdf::markdown_to_pdf(&markdown).unwrap()).unwrap();
        std::fs::write(output.join("render-result.json"),serde_json::to_vec_pretty(&result).unwrap()).unwrap();
        assert!(markdown.contains("参考文献"));
        assert!(markdown.matches("data:image/svg+xml,").count()>=3);
        println!("Rendered isolated report with {} bytes",markdown.len());
    }

    #[tokio::test]
    async fn calculation_tool_checks_sources_and_references_and_report_recomputes() {
        let (state, id) = setup();
        freeze_legacy_delivery(&state, &id);
        let effective=state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        assert!(effective.roles["main"].tools.contains(&"af.calculate".to_string()));
        state.db.write(|tx| {tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_calc','main','ACTIVE','RUNNING','PRESENT',1,?,?,?)",params![id.execution_id,id.task_id,serde_json::to_string(&effective.roles["main"].tools)?,now(),now()])?;Ok(())}).unwrap();
        let formula=handle_tool(&state,id.clone(),"af.knowledge_read",json!({"id":"K-CALC-FIN-FCF"}),"read-formula").await.unwrap();
        assert_eq!(formula["rule"]["params"]["inputUnits"]["CFO"],"cny");
        let input = |name: &str, text: &str, metric: &str, value: f64| {
            let material = materials::upload(&state.db,&state.blobs,&id.task_id,"user_test",name,Some("text/plain"),text.as_bytes(),None,Some("https://pdf.dfcfw.com/test.pdf"),Some("annual-report")).unwrap();
            let eid = materials::ensure_evidence(&state.db,&state.blobs,&id.task_id,material["materialVersionId"].as_str().unwrap(),text).unwrap();
            json!({"metric":metric,"value":value,"unit":"cny","entity":"测试企业","period":"2025","scope":"合并","evidenceId":eid,"quote":text})
        };
        let a=input("合并资产页.txt","合并资产总计 1000.00 元","financials.balance.total_assets",1000.0);
        let l=input("合并负债页.txt","合并负债合计 100.00 元","financials.balance.total_liabilities",100.0);
        let args=json!({"key":"fin-calculated-debt","title":"跨页负债率","statement":"按不同原文页的合并资产和负债计算","ruleId":"K-RULE-MET-DEBT","inputs":{"TA":a,"TL":l}});
        let result=handle_tool(&state,id.clone(),"af.calculate",args.clone(),"calculate-debt").await.unwrap();
        assert_eq!(result["state"],"CONFIRMED");assert_eq!(result["claim"]["value"],0.1);
        assert_eq!(result["claim"]["derivation"]["evidenceIds"].as_array().unwrap().len(),2);
        assert!(result["claim"]["derivation"]["inputs"].is_null(),"tool summaries do not repeat full provenance");
        assert!(result["verdicts"].as_array().unwrap().iter().all(|v|v["verdict"]!="not_applicable"));
        let detail=tool_context_read(&state,&id,&json!({"findingId":result["findingId"],"claimSelector":"financials.asset_liability_ratio.latest@2025"})).unwrap();
        assert_eq!(detail["inputs"]["TL"]["value"],100.0);
        assert_eq!(detail["inputs"]["TA"]["value"],1000.0);
        let raw=tool_context_read(&state,&id,&json!({"findingId":result["findingId"],"claimSelector":"financials.asset_liability_ratio.latest@2025","inputPath":["TL"]})).unwrap();
        assert_eq!(raw["claim"]["quote"],"合并负债合计 100.00 元");
        let stored:String=state.db.read(|c|c.query_row("SELECT claims FROM findings WHERE id=?",params![result["findingId"].as_str().unwrap()],|r|r.get(0))).unwrap();
        let original:Vec<Value>=serde_json::from_str(&stored).unwrap();
        assert_eq!(crate::calculation::evidence_ids(&original[2]).len(),2);
        let mut bad=args.clone();bad["key"]=json!("bad-number");bad["inputs"]["TL"]["value"]=json!(999.0);
        assert!(tool_calculate(&state,&id,&bad).unwrap_err().to_string().contains("数值与原文"));
        bad["inputs"]["TL"]["value"]=json!(100.0);bad["inputs"]["TL"]["scope"]=json!("母公司");
        assert!(tool_calculate(&state,&id,&bad).unwrap_err().to_string().contains("scope"));
        bad["inputs"]["TL"]=json!({"findingId":"other-task-finding","metric":"financials.balance.total_liabilities"});
        assert!(tool_calculate(&state,&id,&bad).unwrap_err().to_string().contains("不是本任务"));
        bad["inputs"]["TL"]=l.clone();bad["inputs"]["TL"]["derivation"]=json!({"ruleId":"fake"});
        assert!(tool_calculate(&state,&id,&bad).unwrap_err().to_string().contains("不能自填"));
        let mut referenced=args.clone();referenced["key"]=json!("fin-referenced-debt");
        referenced["inputs"]["TL"]=json!({"findingId":result["findingId"],"metric":"financials.balance.total_liabilities","period":"2025"});
        assert_eq!(tool_calculate(&state,&id,&referenced).unwrap()["state"],"CONFIRMED");
        let revenue=input("分部收入.txt","测试产品分部收入 1000.00 元","operations.segment.revenue",1000.0);
        let scenario=json!({"key":"scenario-price", "title":"售价压力假设", "statement":"销量及成本固定的税前压力，不是预测", "ruleId":"K-CALC-SENS-PRICE-PROFIT",
            "inputs":{"R":revenue,"S":{"metric":"sensitivity.assumptions.price_change","value":-0.1,"unit":"ratio","entity":"测试企业","period":"2025","scope":"合并",
                "assumption":{"rationale":"检验售价下降一成的资金承压方向","limitations":"仅为Agent提出的独立压力假设，销量和成本固定，未经用户批准"}}}});
        let simulated=handle_tool(&state,id.clone(),"af.calculate",scenario.clone(),"scenario-assumption").await.unwrap();
        assert_eq!(simulated["state"],"CONFIRMED");assert_eq!(simulated["claim"]["value"],-100.0);
        let chain=tool_context_read(&state,&id,&json!({"findingId":simulated["findingId"],"claimSelector":simulated["claim"]["metric"],"inputPath":["S"]})).unwrap();
        let eid=chain["claim"]["evidenceId"].as_str().unwrap();
        let source=state.db.read(|c|get_json(c,"SELECT e.authority,av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=?",params![eid])).unwrap().unwrap();
        assert_eq!(source["authority"],"C");
        let meta:Value=serde_json::from_str(source["meta"].as_str().unwrap()).unwrap();
        assert_eq!(meta["scenarioAssumption"]["approvedByUser"],false);
        assert_eq!(meta["uploadedByActor"]["type"],"agent");
        let mut permissive=crate::source::AuthorityPolicy::default();permissive.material_default="A".into();
        let mut registered=meta.clone();registered["authority"]=json!("A");
        assert_eq!(crate::source::authority_with(&permissive,"material",&registered,"情景假设"),"C", "proposed assumptions cannot be promoted by the material policy or registration");
        let mut invented=chain["claim"].clone();invented["metric"]=json!("financials.balance.total_assets");
        assert!(verify_claim_sources(&state,&id.task_id,&invented,&effective.rules,&mut std::collections::HashMap::new(),0).unwrap_err().to_string().contains("不能改作历史事实"));
        let mut invalid=scenario.clone();invalid["inputs"]["R"]=invalid["inputs"]["S"].clone();
        invalid["inputs"]["R"]["metric"]=json!("operations.segment.revenue");
        assert!(tool_calculate(&state,&id,&invalid).unwrap_err().to_string().contains("财务原值必须取证"));
        let mut invalid=scenario.clone();invalid["inputs"]["S"]["evidenceId"]=revenue["evidenceId"].clone();
        assert!(tool_calculate(&state,&id,&invalid).unwrap_err().to_string().contains("不能借用年报"));
        let mut report=render_args(&["subject","industry","operations","financial","risk","recommendation","sensitivity","missing"]);
        report["sections"][3]["findingIds"]=json!([result["findingId"]]);
        report["sections"][3]["body"]=json!(format!("{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest@2025}}}}。",report["sections"][3]["body"].as_str().unwrap()));
        let rendered=tool_report_render(&state,&id,&report).unwrap();
        let markdown=String::from_utf8(state.blobs.read(rendered["digest"].as_str().unwrap()).unwrap()).unwrap();
        assert!(markdown.contains("合并资产页"));assert!(markdown.contains("合并负债页"));
        // Even a storage-level alteration must be caught at report time.
        state.db.write(|tx| { tx.tx.execute("UPDATE findings SET claims=json_set(claims,'$[2].value',0.9) WHERE id=?",params![result["findingId"].as_str().unwrap()])?;Ok(()) }).unwrap();
        assert!(tool_report_render(&state,&id,&report).unwrap_err().to_string().contains("复算不一致"));
    }

    /// External annual-report acceptance. Uses a fresh temporary database, the
    /// production upload/calculation/finding/report paths, and no live task.
    #[test]
    #[ignore = "requires AF_CREDIT_CALC_INPUT and AF_CREDIT_CALC_OUT"]
    fn export_credit_calculation_validation() {
        let input: Value=serde_json::from_str(&std::fs::read_to_string(std::env::var("AF_CREDIT_CALC_INPUT").unwrap()).unwrap()).unwrap();
        let out=std::path::PathBuf::from(std::env::var("AF_CREDIT_CALC_OUT").unwrap());std::fs::create_dir_all(&out).unwrap();
        let (state,id)=setup();
        let effective=state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        let mut sources=std::collections::BTreeMap::new();
        for source in input["sources"].as_array().unwrap() {
            let bytes=std::fs::read(source["path"].as_str().unwrap()).unwrap();
            let result=materials::upload(&state.db,&state.blobs,&id.task_id,"user_test",source["name"].as_str().unwrap(),Some("text/plain"),&bytes,None,source["url"].as_str(),Some("annual-report-extracted-text")).unwrap();
            sources.insert(source["id"].as_str().unwrap().to_string(),result);
        }
        let mut results=std::collections::BTreeMap::<String,Value>::new();
        let mut cache=std::collections::HashMap::new();
        for operation in input["operations"].as_array().unwrap() {
            let key=operation["key"].as_str().unwrap();
            let mut args=operation.clone();
            let raw_claims=if operation["ruleId"].is_string() {args["inputs"].as_object_mut().unwrap().values_mut().collect::<Vec<_>>()} else {args["claims"].as_array_mut().unwrap().iter_mut().collect::<Vec<_>>()};
            let mut refs=Vec::new();
            for claim in raw_claims {
                if let Some(key)=claim["findingKey"].as_str().map(str::to_string) {
                    claim["findingId"]=results[&key]["findingId"].clone();claim.as_object_mut().unwrap().remove("findingKey");continue;
                }
                let source=&sources[claim["source"].as_str().unwrap()];
                let version=source["materialVersionId"].as_str().unwrap();
                let quote=claim["quote"].as_str().unwrap().to_string();
                let needle=quote.lines().find(|l|!l.trim().is_empty()).unwrap();
                let eid=materials::ensure_evidence(&state.db,&state.blobs,&id.task_id,version,needle).unwrap();
                claim["evidenceId"]=json!(eid);claim.as_object_mut().unwrap().remove("source");
                if let Some(page)=claim["page"].as_u64() {
                    state.db.write(|tx|{tx.tx.execute("UPDATE evidence SET locator=json_set(locator,'$.page',?) WHERE id=?",params![page as i64,eid])?;Ok(())}).unwrap();
                }
                verify_claim_sources(&state,&id.task_id,claim,&effective.rules,&mut cache,0).unwrap_or_else(|e|panic!("input {key}: {e}"));
                refs.push(eid);
            }
            for source_ref in operation["evidenceSources"].as_array().into_iter().flatten() {
                let source=&sources[source_ref["source"].as_str().unwrap()];
                let version=source["materialVersionId"].as_str().unwrap();
                let quote=source_ref["quote"].as_str().unwrap();
                let eid=materials::ensure_evidence(&state.db,&state.blobs,&id.task_id,version,quote).unwrap();
                refs.push(eid);
            }
            let result=if operation["ruleId"].is_string() {tool_calculate(&state,&id,&args)} else {args["evidenceRefs"]=json!(refs);tool_finding_commit(&state,&id,&args)}.unwrap_or_else(|e|panic!("operation {key}: {e}"));
            assert_eq!(result["state"],"CONFIRMED","{key}: {result}");
            results.insert(key.into(),result);
        }
        let compact_results: std::collections::BTreeMap<_,_>=results.iter().map(|(key,result)| {
            let mut result=result.clone();
            if let Some(verdicts)=result["verdicts"].as_array_mut() {verdicts.retain(|v|v["verdict"]!="not_applicable");}
            (key.clone(),result)
        }).collect();
        std::fs::write(out.join("calculation-results.json"),serde_json::to_vec_pretty(&compact_results).unwrap()).unwrap();
        let mut report=input["report"].clone();
        let title=report["title"].clone();
        for section in report["sections"].as_array_mut().unwrap() {
            let keys=section["findingKeys"].as_array().unwrap();
            section["findingIds"]=json!(keys.iter().map(|key|results[key.as_str().unwrap()]["findingId"].clone()).collect::<Vec<_>>());
            section.as_object_mut().unwrap().remove("findingKeys");
            for a in section["assessments"].as_array_mut().into_iter().flatten() {
                if let Some(keys)=a["findingKeys"].as_array() { a["findingIds"]=json!(keys.iter().map(|key|results[key.as_str().unwrap()]["findingId"].clone()).collect::<Vec<_>>()); }
                a.as_object_mut().unwrap().remove("findingKeys");
            }
            let saved=tool_report_render(&state,&id,&json!({"title":title,"draft":true,"sections":[section]})).unwrap();
            assert_eq!(saved["status"],"DRAFT_SAVED");
        }
        let result=tool_report_render(&state,&id,&json!({"title":report["title"],"useDraft":true,"sections":[]})).unwrap();
        let md=String::from_utf8(state.blobs.read(result["digest"].as_str().unwrap()).unwrap()).unwrap();
        for source in input["sources"].as_array().unwrap() {
            if let Some(url)=source["url"].as_str().filter(|url| url.starts_with("https://") || url.starts_with("http://")) {
                assert!(md.contains(&url.replace(')', "%29").replace(' ', "%20")), "bibliography lost original source URL: {url}");
            }
        }
        std::fs::write(out.join("longi-credit-recalculated.md"),&md).unwrap();
        std::fs::write(out.join("longi-credit-recalculated.html"),crate::pdf::render_html(&md)).unwrap();
        std::fs::write(out.join("longi-credit-recalculated.pdf"),crate::pdf::markdown_to_pdf(&md).unwrap()).unwrap();
        std::fs::write(out.join("render-result.json"),serde_json::to_vec_pretty(&result).unwrap()).unwrap();
        let meta:String=state.db.read(|c|c.query_row("SELECT meta FROM artifact_versions WHERE id=?",params![result["artifactVersionId"].as_str().unwrap()],|r|r.get(0))).unwrap();
        let meta:Value=serde_json::from_str(&meta).unwrap();
        std::fs::write(out.join("assurance.json"),serde_json::to_vec_pretty(&meta["assurance"]).unwrap()).unwrap();
        assert_eq!(crate::scenario::digest_text(&meta["assurance"].to_string()),meta["assuranceDigest"]);
        std::fs::write(out.join("render-input.json"),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        println!("{} verified operations, report {} bytes",results.len(),md.len());
    }

    #[test]
    fn partial_report_fragments_preserve_depth_without_bypassing_publication() {
        let (state,id)=setup();
        let first=json!({"title":"分批报告","stage":true,"sections":[{"key":"subject","body":"### 客户概要\n已写第一段。","assessments":[{"obligationId":"OB-SUBJECT","status":"gap","reason":"第一批待补证"}]}]});
        assert_eq!(tool_report_render(&state,&id,&first).unwrap()["status"],"FRAGMENTS_STAGED");
        let config=(*state.config).clone();drop(state);let state=AppState::new(config).unwrap();
        let second=json!({"title":"分批报告","stage":true,"sections":[{"key":"subject","appendBody":"### 股权治理\n第二段保留，不重写第一段。","assessments":[{"obligationId":"OB-SUBJECT","status":"gap","reason":"第二批具体补证要求"}]}]});
        assert_eq!(tool_report_render(&state,&id,&second).unwrap()["sections"][0]["assessments"],1);
        let saved=tool_context_read(&state,&id,&json!({"section":"report_drafts","reportSection":"subject"})).unwrap();
        let content:Value=serde_json::from_str(saved["content"].as_str().unwrap()).unwrap();
        assert!(content["body"].as_str().unwrap().contains("第一段"));
        assert!(content["body"].as_str().unwrap().contains("第二段"));
        assert_eq!(content["assessments"][0]["reason"],"第二批具体补证要求");
        assert!(tool_report_render(&state,&id,&json!({"title":"不可发布","useDraft":true,"sections":[]})).is_err());
        let count:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM artifacts WHERE kind='report'",[],|r|r.get(0))).unwrap();assert_eq!(count,0);
        assert!(tool_report_render(&state,&id,&json!({"stage":true,"sections":[{"key":"subject","assessments":[{"obligationId":"OB-NOT-DEFINED"}]}]})).is_err());
        state.db.write(|tx|{tx.tx.execute("UPDATE tasks SET requirement_version=2 WHERE id=?",params![id.task_id])?;Ok(())}).unwrap();
        assert_eq!(tool_context_read(&state,&id,&json!({"section":"report_drafts"})).unwrap()["sections"].as_array().unwrap().len(),0);
    }

    #[test]
    fn report_drafts_survive_restart_and_publish_only_complete_current_requirements() {
        let (state, identity) = setup();
        freeze_legacy_delivery(&state, &identity);
        let mut first = render_args(&["subject"]);
        first["draft"] = json!(true);
        let saved = tool_report_render(&state, &identity, &first).unwrap();
        assert_eq!(saved["status"], "DRAFT_SAVED");
        let count: i64 = state.db.read(|c| c.query_row("SELECT count(*) FROM artifacts WHERE kind='report'",[],|r| r.get(0))).unwrap();
        assert_eq!(count,0,"saving a chapter must not publish a report");
        let config = (*state.config).clone();
        drop(state);
        let state = AppState::new(config).unwrap();
        let final_args = json!({"title":"完整报告", "useDraft":true, "sections":[]});
        assert!(tool_report_render(&state,&identity,&final_args).unwrap_err().to_string().contains("必答章节"));
        let mut rest = render_args(&["industry","operations","financial","risk","recommendation","sensitivity","missing"]);
        rest["draft"] = json!(true);
        tool_report_render(&state,&identity,&rest).unwrap();
        // A requirement change cannot silently pick up chapters from the old request.
        state.db.write(|tx| { tx.tx.execute("UPDATE tasks SET requirement_version=2 WHERE id=?",params![identity.task_id])?; Ok(()) }).unwrap();
        assert!(tool_report_render(&state,&identity,&final_args).unwrap_err().to_string().contains("sections required"));
        state.db.write(|tx| { tx.tx.execute("UPDATE tasks SET requirement_version=1 WHERE id=?",params![identity.task_id])?; Ok(()) }).unwrap();
        let result = tool_report_render(&state,&identity,&final_args).unwrap();
        assert_eq!(result["version"],1);
        let remaining: i64 = state.db.read(|c| c.query_row("SELECT count(*) FROM report_section_drafts WHERE task_id=? AND requirement_version=1",params![identity.task_id],|r|r.get(0))).unwrap();
        assert_eq!(remaining,0,"published drafts must not leak into the next report");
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
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk", "recommendation", "sensitivity", "missing"]);
        args["sections"][3]["body"] = json!(format!("{}\n资产负债率达到 90%，风险很大。", args["sections"][3]["body"].as_str().unwrap()));
        let error = tool_report_render(&state, &identity, &args).unwrap_err();
        assert!(error.to_string().contains("未经核实的数字"), "{error}");

        // Punctuation right after a number must not be read as a literal.
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk", "recommendation", "sensitivity", "missing"]);
        args["sections"][3]["body"] = json!(format!("{}\n详见附件第 3 节.\n第二句话。", args["sections"][3]["body"].as_str().unwrap()));
        args["allowedLiterals"] = json!(["3"]);
        tool_report_render(&state, &identity, &args).expect("a trailing dot is not a number");

        // A placeholder is substituted with the server-held value.
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk", "recommendation", "sensitivity", "missing"]);
        args["sections"][3]["body"] =
            json!(format!("{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}，低于底线。", args["sections"][3]["body"].as_str().unwrap()));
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
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk", "recommendation", "sensitivity", "missing"]);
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

    fn add_web_evidence(
        state: &AppState,
        task_id: &str,
        url: &str,
        text: &str,
    ) -> String {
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
        let official_resp = commit_finding(&state, &identity, &args(&official), None, false).unwrap();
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
        let media_resp = commit_finding(&state, &media_identity, &args(&media), None, false).unwrap();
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
        assert_eq!(authority, "A", "origin URL on an exchange host upgrades the upload");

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

        let selected=tool_context_read(&state,&identity,&json!({"claimSelector":"m.199@2025"})).unwrap();
        assert_eq!(selected["total"],1);
        assert_eq!(selected["matches"][0]["findingId"],"find_page_199");
        assert!(selected.get("findings").is_none(),"targeted lookup must not return the full index");
        assert_eq!(tool_context_read(&state,&identity,&json!({"claimSelector":"m.199@2024"})).unwrap()["total"],0);
        assert!(tool_context_read(&state,&identity,&json!({"claimSelector":"m.199","inputPath":["X"]})).is_err());
        state.db.write(|tx|{tx.tx.execute("UPDATE findings SET claims=json_set(claims,'$[0].metric','m.199') WHERE id='find_page_198'",[])?;Ok(())}).unwrap();
        let candidates=tool_context_read(&state,&identity,&json!({"claimSelector":"m.199@2025","limit":1})).unwrap();
        assert_eq!(candidates["total"],2);assert_eq!(candidates["nextOffset"],1);
        let next=tool_context_read(&state,&identity,&json!({"claimSelector":"m.199@2025","offset":1})).unwrap();
        assert_eq!(next["matches"][0]["findingId"],"find_page_199");
        let stage=|ids:Value,replace:bool|json!({"title":"修订绑定","stage":true,"sections":[{"key":"subject","findingIds":ids,"replaceFindingIds":replace}]});
        tool_report_render(&state,&identity,&stage(json!(["find_page_198"]),false)).unwrap();
        tool_report_render(&state,&identity,&stage(json!(["find_page_199"]),false)).unwrap();
        tool_report_render(&state,&identity,&stage(json!(["find_page_199"]),true)).unwrap();
        assert!(tool_report_render(&state,&identity,&stage(json!(["other-task-finding"]),true)).is_err());
        let draft=tool_context_read(&state,&identity,&json!({"section":"report_drafts","reportSection":"subject"})).unwrap();
        let content:Value=serde_json::from_str(draft["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["findingIds"],json!(["find_page_199"]));
        assert_eq!(state.db.read(|c|c.query_row("SELECT count(*) FROM findings WHERE task_id=?",params![identity.task_id],|r|r.get::<_,i64>(0))).unwrap(),200,"replacing bindings must not alter historical findings");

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
        let source = std::fs::read_to_string(
            repo_root().join("rust/pi-extension/af-extension.ts"),
        )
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
        let platform: std::collections::BTreeSet<String> = crate::scenario::schema::default_main_tools()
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
