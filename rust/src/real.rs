use crate::auth::{self, ExecIdentity};
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::error::{ApiError, ApiResult};
use crate::materials;
use crate::models::Actor;
use crate::runtime::AppState;
use crate::web;
use anyhow::{anyhow, bail, Result};
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct PiProcess {
    pub stdin: Arc<Mutex<ChildStdin>>,
    pub child: Arc<Mutex<Child>>,
    pub run_state: Arc<Mutex<String>>,
    pub current_message: Arc<Mutex<Option<String>>>,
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
- 报告正文中的数字必须用 `{{claim:<metric>}}` 占位符引用已核实 claim；服务端会替换为核对过的值并在替换后拒绝任何其他数字（年份除外）。确有必须出现的字面数字，用 allowedLiterals 显式列出。
- 用中文回复，简洁、结构化。\n\n## 本执行可用工具\n{}\n",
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
    let running = process
        .run_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_str()
        == "RUNNING";
    // Pi's own queue semantics: idle prompts start a turn; messages sent during
    // a run use steer, delivered after the current tool batch and before the next
    // LLM call. AF does not maintain a second queue.
    let record = json!({
        "type": if running { "steer" } else { "prompt" },
        "id": new_id("cmd"),
        "message": text,
    });
    let mut stdin = process.stdin.lock().unwrap_or_else(|e| e.into_inner());
    writeln!(stdin, "{}", record)?;
    stdin.flush()?;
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
            let id = record["message"]["id"]
                .as_str()
                .or_else(|| record["messageId"].as_str())
                .map(ToString::to_string)
                .unwrap_or_else(|| new_id("turn"));
            *process
                .current_message
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(id);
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
                if !text.is_empty() {
                    let message_id = process
                        .current_message
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_else(|| {
                            let id = new_id("turn");
                            *process
                                .current_message
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = Some(id.clone());
                            id
                        });
                    let mut payload = json!({
                        "taskId": task_id,
                        "executionId": execution_id,
                        "messageId": message_id,
                        "channel": channel,
                        "delta": text,
                    });
                    if event_type == "thinking_end" || event_type == "text_end" {
                        payload["replace"] = json!(true);
                        payload["content"] = json!(text);
                    }
                    let _ = state.delta_hub.send(payload);
                }
            }
        }
        "agent_settled" => {
            *process.run_state.lock().unwrap_or_else(|e| e.into_inner()) = "IDLE".into();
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
            if !text.trim().is_empty() || !thinking.trim().is_empty() {
                let _ = insert_message_with_thinking(
                    &state.db,
                    task_id,
                    execution_id,
                    "assistant",
                    &execution_row(&state.db, execution_id)
                        .map(|e| e["role"].as_str().unwrap_or("main").to_string())
                        .unwrap_or_else(|_| "main".into()),
                    &text,
                    Some(&thinking),
                );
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

fn nudge_main_if_stuck(state: &AppState, task_id: &str, execution_id: &str) {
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
    // Waiting on the human, or on review of a child result: those paths already
    // prompt main, a second nudge would only duplicate work.
    let pending: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT (SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING')
                      + (SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state='AWAITING_REVIEW')",
                params![task_id, task_id],
                |row| row.get(0),
            )
        })
        .unwrap_or(0);
    if pending > 0 {
        return;
    }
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
    if children_open > 0 {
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
    if open_nodes.is_empty() {
        return;
    }
    // Truncated turns cannot be fixed by prompting: the request itself is over
    // the window. Stop supervising instead of burning calls on the same failure.
    let (truncated, last_truncation): (i64, Option<String>) = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*), MAX(occurred_at) FROM audit_events WHERE task_id=? AND type='execution.truncated'",
                params![task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap_or((0, None));
    let truncated_recently = last_truncation
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| {
            chrono::Utc::now()
                .signed_duration_since(at.with_timezone(&chrono::Utc))
                .num_seconds()
                < 600
        })
        .unwrap_or(false);
    if truncated_recently && truncated >= 2 {
        let paused: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.supervision_paused'",
                    params![task_id],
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
                        "reason": "模型输出连续被截断（上下文超过窗口），继续唤醒不会产生进展",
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
                "SELECT COUNT(*), MAX(occurred_at) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                params![task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap_or((0, None));
    if attempts >= 10 {
        let paused: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.supervision_paused'",
                    params![task_id],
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
                    "SELECT COUNT(*), MAX(occurred_at) FROM audit_events WHERE task_id=? AND type='main.auto_recovered'",
                    params![task_id],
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
                open_nodes.join("\n")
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
                        json!({ "openNodes": open_nodes, "idleSeconds": stale_for }),
                    )?;
                    Ok(())
                });
                }
            }
        }
        return;
    }
    let text = format!(
        "【AF 监督提醒】计划里还有 {} 个主 Agent 节点未完成：\n{}\n\n         直接继续执行，不要重新读取上下文或进度（你已经读过）。\n         如果剩余节点是报告渲染：立即调用 af_report_render，sections 必须覆盖交付契约要求的全部章节，正文数字只能用 {{{{claim:<metric>}}}} 引用；         如果上次调用被拒绝，按错误信息修正参数后重试。\n         只有确实需要用户决策时才用 af_ask_user，否则不要结束回合。",
        open_nodes.len(),
        open_nodes.join("\n")
    );
    if send_prompt(state, execution_id, &text).is_ok() {
        let _ = state.db.write(|tx| {
            tx.audit(
                task_id,
                Some(execution_id),
                Actor::af(),
                "main.nudged",
                json!({ "attempt": attempts + 1, "openNodes": open_nodes }),
            )?;
            Ok(())
        });
    }
}

fn on_exit(state: &AppState, task_id: &str, execution_id: &str) {
    state.real.remove(execution_id);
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
        return Err(ApiError::forbidden("该工具不对场景维护执行开放"));
    }
    if !is_builder && builder_only {
        return Err(ApiError::forbidden("业务执行不能修改场景配置"));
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
        return Err(ApiError::forbidden(format!(
            "tool {} is not granted to this execution",
            tool_id
        )));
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
        return context_read_finding(state, task_id, finding_id)
            .map(|v| bounded_tool_payload(v, 16_000));
    }
    if let Some(result_id) = args["resultId"].as_str() {
        return context_read_result(state, task_id, result_id)
            .map(|v| bounded_tool_payload(v, 16_000));
    }

    let section = args["section"].as_str().unwrap_or("overview");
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

fn context_read_finding(state: &AppState, task_id: &str, id_or_key: &str) -> Result<Value> {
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
            "claims": finding.get("claims").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
            "verdicts": finding.get("verdicts").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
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
    let claims = parse_claims(&args["claims"], &verified)?;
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
        .filter(|v| v.verdict == "not_evaluable" && rules.iter().any(|r| r.id == v.rule_id && r.required))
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
        "verdicts": verdicts,
        "calculationFailures": calculation_failed.iter().map(|v| &v.rule_id).collect::<Vec<_>>(),
        "policyHits": policy_hits.iter().map(|v| &v.rule_id).collect::<Vec<_>>(),
        "unverifiable": required_missing.iter().map(|v| &v.rule_id).collect::<Vec<_>>(),
        "guidance": guidance,
        "note": match state_name {
            "REJECTED" => "计算/口径校验未通过：该 claim 被拒绝，不会进入报告。",
            "UNVERIFIED" => "必需校验缺少输入：结论列为待核实，不得表述为确定事实。",
            _ if !policy_hits.is_empty() => "事实已核实，但命中授信政策：报告会展示该风险，批准动作受限。",
            _ => "已通过服务端校验。",
        }
    }))
}

fn tool_finding_commit(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    commit_finding(state, id, args, None, false)
}

#[derive(Debug, Clone, serde::Serialize)]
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
        "hint": "用 af_knowledge_read 传 id 读取正文，大段内容按 offset/maxChars 分页",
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
    let finding_ids: Vec<String> = findings
        .iter()
        .filter_map(|f| f["key"].as_str().map(ToString::to_string))
        .collect();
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
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "result.submitted", json!({ "resultId": result_id, "summary": summary, "unresolved": unresolved }))?;
        Ok(())
    })?;
    if let Ok(main) = latest_main(state, &id.task_id) {
        let _ = send_prompt(state, &main, &format!("【AF 子执行结果待验收】\nexecutionId: {}\nresultId: {}\nrole: {}\nsummary: {}\n未解决: {}\n请用 af_context_read 查看 findings/evidence，并用 af_review_result 验收。", id.execution_id, result_id, id.role, summary, unresolved.join("；")));
    }
    Ok(json!({
        "resultId": result_id,
        "status": "SUBMITTED",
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
    let mut claims: std::collections::BTreeMap<String, (f64, String, String)> =
        std::collections::BTreeMap::new();
    for finding in section_findings {
        let items: Vec<Value> = finding["claims"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        for claim in items {
            if let Some(metric) = claim["metric"].as_str() {
                claims.insert(
                    metric.to_string(),
                    (
                        claim["value"].as_f64().unwrap_or(0.0),
                        claim["unit"].as_str().unwrap_or("").to_string(),
                        claim["evidenceId"].as_str().unwrap_or("").to_string(),
                    ),
                );
            }
        }
    }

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
        let Some((value, unit, evidence)) = claims.get(metric) else {
            bail!(
                "章节引用了本章未核实的数字 {}：请先在 finding 的 claims 中声明并绑定证据",
                metric
            );
        };
        out.push(OPEN);
        out.push_str(&format!(
            "{} {}（证据 {}）",
            crate::domain::checker::fmt_num(*value),
            unit,
            evidence
        ));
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
    for ch in out.chars() {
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

fn tool_report_render(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_report_render is main-only");
    }
    let title = args["title"].as_str().unwrap_or("信贷调查报告");
    let provided: Vec<Value> = args["sections"].as_array().cloned().unwrap_or_default();
    if provided.is_empty() {
        bail!("sections required");
    }
    let task = task_row(&state.db, &id.task_id)?;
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
    if !pending_nodes.is_empty() || pending_results > 0 {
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
        "# {}\n\n> 任务：{} · 最新需求版本 v{} · 生成时间 {}\n\n",
        title,
        id.task_id,
        task["requirement_version"],
        now()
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
            for finding in &findings {
                if finding["state"].as_str() != Some("CONFIRMED") {
                    continue;
                }
                let fkey = finding["key"].as_str().unwrap_or("");
                let prefix_ok = spec
                    .bind_findings
                    .iter()
                    .any(|prefix| fkey.starts_with(prefix.as_str()));
                if !prefix_ok {
                    continue;
                }
                if !spec.bind_roles.is_empty() {
                    let role = finding["execution_role"].as_str().unwrap_or("");
                    if !spec.bind_roles.iter().any(|r| r == "all" || r == role) {
                        continue;
                    }
                }
                section_findings.push(finding);
            }
            if let Some(ids) = section["findingIds"].as_array() {
                for fid in ids.iter().filter_map(Value::as_str) {
                    if let Some(row) = finding_by_id(fid) {
                        if !section_findings.iter().any(|f| f["id"] == row["id"]) {
                            section_findings.push(row);
                        }
                    }
                }
            }
        }

        let mut parts: Vec<String> = Vec::new();
        if !model_body.is_empty() {
            let rendered = render_claim_placeholders(
                &model_body,
                &section_findings,
                &args["allowedLiterals"],
            )?;
            parts.push(rendered);
        }
        // Server-rendered numbers: the only place numeric claims appear.
        let mut claim_lines: Vec<String> = Vec::new();
        for finding in &section_findings {
            let claims: Vec<Value> = finding["claims"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            for claim in claims {
                claim_lines.push(format!(
                    "- `{}` = **{}** {}（主体 {}；期间 {}；口径 {}）· 证据 {}",
                    claim["metric"].as_str().unwrap_or(""),
                    crate::domain::checker::fmt_num(claim["value"].as_f64().unwrap_or(0.0)),
                    claim["unit"].as_str().unwrap_or(""),
                    if claim["entity"].as_str().unwrap_or("").is_empty() { "-" } else { claim["entity"].as_str().unwrap_or("") },
                    if claim["period"].as_str().unwrap_or("").is_empty() { "-" } else { claim["period"].as_str().unwrap_or("") },
                    if claim["scope"].as_str().unwrap_or("").is_empty() { "-" } else { claim["scope"].as_str().unwrap_or("") },
                    claim["evidenceId"].as_str().unwrap_or(""),
                ));
            }
        }
        if !claim_lines.is_empty() {
            parts.push(format!(
                "**服务端核算数字（不可编辑，逐项可追溯）**\n\n{}",
                claim_lines.join("\n")
            ));
        }
        if let Some(spec) = spec {
            if spec.gap_section {
                if unresolved.is_empty() {
                    parts.push("- 暂无缺失材料\n- 报告结论需人工复核后归档".into());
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
        sections_out.push(json!({
            "key": key,
            "title": heading,
            "status": status,
            "findingIds": ids,
            "body": body,
        }));
        markdown.push_str(&format!("## {}\n\n{}\n\n", heading, body));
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

    // Policy hits are appended by the server so a verified risk cannot be hidden.
    if !policy_hits.is_empty() {
        markdown.push_str("## 授信政策命中（服务端判定，不可省略）\n\n");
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
            "\n以上为已核实事实与授信政策的冲突：事实必须保留在报告中，批准动作需人工审批或附加缓释条件。\n\n",
        );
    }

    markdown.push_str("## 依据附录\n\n");
    for fid in &used_findings {
        if let Some(f) = finding_by_id(fid) {
            let evid: Vec<String> = f["evidence_refs"]
                .as_str()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            markdown.push_str(&format!(
                "### {}\n\n{}\n\n",
                f["title"].as_str().unwrap_or(""),
                f["statement"].as_str().unwrap_or("")
            ));
            for e in evid {
                if let Ok(Some(ev)) = state
                    .db
                    .read(|c| get_json(c, "SELECT * FROM evidence WHERE id=?", params![e]))
                {
                    let locator = ev["locator"].as_str().unwrap_or("");
                    markdown.push_str(&format!(
                        "- 证据 {} · {}级来源（{}）：{}\n",
                        e,
                        ev["authority"].as_str().unwrap_or("C"),
                        locator,
                        ev["quote"].as_str().unwrap_or("")
                    ));
                }
            }
        }
    }
    let sections = sections_out;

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
        let meta = json!({ "sections": sections, "missingSections": missing, "requirementVersion": task["requirement_version"] });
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
        let rendered = tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "report.rendered", json!({ "artifactVersionId": version_id, "version": version, "digest": digest, "missingSections": missing }))?;
        tx.tx.execute("UPDATE artifact_versions SET record_id=? WHERE id=?", params![rendered.record_id, version_id])?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "artifact.created", json!({ "artifactId": artifact_id, "artifactVersionId": version_id, "kind": "report", "name": title }))?;
        Ok(version)
    })?;
    Ok(
        json!({ "artifactVersionId": version_id, "artifactId": artifact_id, "version": version, "digest": digest, "missingSections": missing }),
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
                        "资产总计 1000，负债合计 100",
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

    fn render_args(keys: &[&str]) -> Value {
        json!({
            "title": "测试报告",
            "sections": keys
                .iter()
                .map(|key| json!({ "key": key, "title": *key, "body": format!("{} 正文", key) }))
                .collect::<Vec<_>>()
        })
    }

    #[test]
    fn report_contract_is_enforced_by_the_server() {
        let (state, identity) = setup();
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
            &render_args(&["subject", "industry", "operations", "financial", "risk"]),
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
            markdown.contains("服务端核算数字"),
            "report must include server-rendered claims"
        );
        assert!(markdown.contains("financials.asset_liability_ratio.latest"));
        assert!(markdown.contains("依据附录"));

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
            &render_args(&["subject", "industry", "operations", "financial", "risk"]),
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
            markdown.contains("授信政策命中"),
            "policy hits must be appended by the server"
        );
    }

    #[test]
    fn report_body_numbers_must_come_from_claims() {
        let (state, identity) = setup();
        commit_finding(
            &state,
            &identity,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();

        // A bare number in the narrative is rejected.
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk"]);
        args["sections"][3]["body"] = json!("资产负债率达到 90%，风险很大。");
        let error = tool_report_render(&state, &identity, &args).unwrap_err();
        assert!(error.to_string().contains("未经核实的数字"), "{error}");

        // Punctuation right after a number must not be read as a literal.
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk"]);
        args["sections"][3]["body"] = json!("详见附件第 3 节.\n第二句话。");
        args["allowedLiterals"] = json!(["3"]);
        tool_report_render(&state, &identity, &args).expect("a trailing dot is not a number");

        // A placeholder is substituted with the server-held value.
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk"]);
        args["sections"][3]["body"] =
            json!("资产负债率 {{claim:financials.asset_liability_ratio.latest}}，低于底线。");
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
        assert!(markdown.contains("0.1 ratio（证据 ev_gate）"), "{markdown}");

        // A placeholder for a metric that is not verified in this section fails.
        let mut args = render_args(&["subject", "industry", "operations", "financial", "risk"]);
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
