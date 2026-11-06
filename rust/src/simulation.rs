use crate::config::Config;
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::materials;
use crate::materials::{
    ensure_evidence, evidence_by_name, guess_mime, list_materials, material_by_name, material_text,
    parse_table, read_table_value,
};
use crate::models::Actor;
use crate::report::render_report;
use crate::scenario::{digest_text, Scenario};
use crate::settings::SettingsService;
use crate::store::{BlobStore, TaskFs};
use crate::web;
use anyhow::{anyhow, Result};
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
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
    running: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl AppState {
    pub fn new(config: Config) -> Result<Self> {
        let db = Db::open(&config.data_dir.join("db").join("af.sqlite"))?;
        let blobs = Arc::new(BlobStore::new(&config.data_dir));
        let task_fs = Arc::new(TaskFs::new(&config.data_dir));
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
        std::fs::create_dir_all(config.data_dir.join("db"))?;
        let (delta_hub, _) = broadcast::channel(2048);
        Ok(Self {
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
            running: Arc::new(Mutex::new(std::collections::HashSet::new())),
        })
    }

    fn claim(&self, key: &str) -> bool {
        let mut set = self.running.lock().unwrap_or_else(|e| e.into_inner());
        set.insert(key.to_string())
    }
    fn release(&self, key: &str) {
        let mut set = self.running.lock().unwrap_or_else(|e| e.into_inner());
        set.remove(key);
    }
    pub fn is_running(&self, key: &str) -> bool {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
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
        limits: crate::scenario::ScenarioLimits { max_parallel_children: 10 },
    }
}

fn fmt_num(value: f64) -> String {
    if (value.fract()).abs() < f64::EPSILON {
        let n = value as i64;
        let s = n.to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().rev().enumerate() {
            if i > 0 && i % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        out.chars().rev().collect()
    } else {
        format!("{:.2}", value)
    }
}

fn pct(numerator: f64, denominator: f64) -> String {
    if denominator.abs() < f64::EPSILON {
        "n/a".into()
    } else {
        format!("{:.1}", numerator / denominator * 100.0)
    }
}

fn classify_role(role: &str) -> &'static str {
    let r = role.to_lowercase();
    if r.contains("financial") || r.contains("finance") {
        "financial"
    } else if r.contains("risk") {
        "risk"
    } else if r.contains("company") || r.contains("subject") {
        "company"
    } else if r.contains("industry") {
        "industry"
    } else {
        "business"
    }
}

fn task_brief(state: &AppState, task_id: &str) -> String {
    let Some(task) = state.db.get_task(task_id).ok().flatten() else {
        return String::new();
    };
    let title = task["title"].as_str().unwrap_or("").trim();
    let goal = task["goal"].as_str().unwrap_or("").trim();
    let generic_goal = goal.is_empty() || goal.contains("用户将在对话中说明任务需求");
    if generic_goal {
        title.to_string()
    } else if title.is_empty() {
        goal.to_string()
    } else {
        format!("{}；{}", title, goal)
    }
}

fn material_count(state: &AppState, task_id: &str) -> Result<usize> {
    Ok(list_materials(&state.db, task_id)?.len())
}

fn wants_public_search(state: &AppState, task_id: &str) -> bool {
    let messages = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT content FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at",
                params![task_id],
            )
        })
        .unwrap_or_default();
    let text = messages
        .iter()
        .filter_map(|m| m["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    [
        "官网",
        "搜索",
        "公开",
        "网上",
        "互联网",
        "自行检索",
        "不用上传",
        "无需上传",
        "不会提供",
        "不会进一步提供",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn latest_user_message(state: &AppState, task_id: &str) -> Option<String> {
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

fn evidence_quote(state: &AppState, evidence_id: &str) -> Option<String> {
    state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT quote FROM evidence WHERE id=?",
                params![evidence_id],
            )
        })
        .ok()
        .flatten()
        .and_then(|v| v["quote"].as_str().map(ToString::to_string))
}

fn public_summary_evidence(state: &AppState, task_id: &str) -> Result<Option<String>> {
    let Some(material) = material_by_name(&state.db, task_id, "公开来源摘要")? else {
        return Ok(None);
    };
    let version_id = material["materialVersionId"].as_str().unwrap_or("");
    let text = material_text(&state.db, &state.blobs, version_id)?;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.contains("正文摘录") {
            for next in lines.by_ref() {
                let next = next.trim();
                if next.chars().count() >= 30 {
                    return Ok(Some(ensure_evidence(
                        &state.db,
                        &state.blobs,
                        task_id,
                        version_id,
                        next,
                    )?));
                }
            }
        }
    }
    for line in text.lines() {
        let line = line.trim();
        if line.chars().count() >= 60
            && (line.contains("新能源")
                || line.contains("2025")
                || line.contains("行业")
                || line.contains("能源"))
        {
            return Ok(Some(ensure_evidence(
                &state.db,
                &state.blobs,
                task_id,
                version_id,
                line,
            )?));
        }
    }
    Ok(None)
}

fn public_summary_evidence_all(state: &AppState, task_id: &str) -> Result<Vec<String>> {
    let Some(material) = material_by_name(&state.db, task_id, "公开来源摘要")? else {
        return Ok(vec![]);
    };
    let version_id = material["materialVersionId"].as_str().unwrap_or("");
    let text = material_text(&state.db, &state.blobs, version_id)?;
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let candidate = if let Some(rest) = line.strip_prefix("- 检索摘要") {
            rest.split_once('：')
                .map(|(_, value)| value.trim().to_string())
                .unwrap_or_default()
        } else if line.starts_with("- 正文摘录") {
            lines
                .by_ref()
                .map(|next| next.trim().to_string())
                .find(|next| next.chars().count() >= 30)
                .unwrap_or_default()
        } else {
            String::new()
        };
        if candidate.chars().count() >= 30 {
            if let Ok(id) =
                ensure_evidence(&state.db, &state.blobs, task_id, version_id, &candidate)
            {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        if out.len() >= 4 {
            break;
        }
    }
    Ok(out)
}

fn applicant_name(state: &AppState, task_id: &str) -> Result<Option<String>> {
    let Some(material) = material_by_name(&state.db, task_id, "授信申请")? else {
        return Ok(None);
    };
    let text = material_text(
        &state.db,
        &state.blobs,
        material["materialVersionId"].as_str().unwrap_or(""),
    )?;
    let re = Regex::new(r"申请人[：:]\s*([^\n\r]+)")?;
    Ok(re
        .captures(&text)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().trim().to_string()))
}

fn assistant_message(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    role: &str,
    content: &str,
) -> Result<()> {
    let db = &state.db;
    let session_id: String = db.read(|c| {
        c.query_row(
            "SELECT session_id FROM executions WHERE id=?",
            params![execution_id],
            |row| row.get(0),
        )
    })?;
    db.write(|tx| {
        let id = new_id("msg");
        tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,client_message_id,created_at)
             VALUES (?,?,?,?, 'assistant', ?, ?, NULL, ?)",
            params![id, task_id, session_id, execution_id, role, content, now_iso()],
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "message.assistant",
            json!({ "messageId": id, "chars": content.chars().count() }),
        )?;
        Ok(())
    })
}

fn tool_call(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    role: &str,
    tool_name: &str,
    args: Value,
    result: Value,
) -> Result<()> {
    state.db.write(|tx| {
        let id = new_id("tc");
        let now = now_iso();
        let preview = result
            .get("preview")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| Some(result.to_string().chars().take(240).collect()));
        tx.tx.execute(
            "INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,error,created_at,completed_at)
             VALUES (?,?,?,?,?, 'COMPLETED', ?, NULL, ?, ?)",
            params![
                id,
                task_id,
                execution_id,
                tool_name,
                serde_json::to_string(&args)?,
                serde_json::to_string(&json!({ "preview": preview, "result": result }))?,
                now,
                now
            ],
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "tool.started",
            json!({ "toolCallId": id, "toolId": tool_name, "argsPreview": args.to_string().chars().take(300).collect::<String>() }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "tool.completed",
            json!({ "toolCallId": id, "toolId": tool_name, "bytes": result.to_string().len(), "preview": preview }),
        )?;
        Ok(())
    })
}

fn progress(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    role: &str,
    label: &str,
    percent: i64,
) -> Result<()> {
    let payload = json!({ "label": label, "percent": percent, "at": now_iso(), "source": "agent" });
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET progress=?, updated_at=? WHERE id=?",
            params![serde_json::to_string(&payload)?, now_iso(), execution_id],
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "progress.updated",
            json!({ "label": label, "percent": percent }),
        )?;
        Ok(())
    })
}

fn set_execution(
    state: &AppState,
    execution_id: &str,
    status: &str,
    run_state: &str,
    cleanup_state: &str,
) -> Result<()> {
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET status=?, run_state=?, cleanup_state=?, updated_at=? WHERE id=?",
            params![status, run_state, cleanup_state, now_iso(), execution_id],
        )?;
        Ok(())
    })
}

fn task_status(state: &AppState, task_id: &str) -> Result<String> {
    Ok(state.db.read(|c| {
        c.query_row(
            "SELECT status FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
    })?)
}

fn add_finding(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    result_id: Option<&str>,
    key: &str,
    title: &str,
    statement: &str,
    evidence: Vec<String>,
) -> Result<String> {
    let mut seen = std::collections::HashSet::new();
    let evidence: Vec<String> = evidence
        .into_iter()
        .filter(|e| !e.is_empty() && seen.insert(e.clone()))
        .collect();
    // A conclusion without a material/web locator must not become a shared
    // confirmed fact. It stays SUGGESTED and is excluded from report rendering.
    let finding_state = if evidence.is_empty() {
        "SUGGESTED"
    } else {
        "CONFIRMED"
    };
    state.db.write(|tx| {
        let existing: Option<String> = tx
            .tx
            .query_row(
                "SELECT id FROM findings WHERE task_id=? AND execution_id=? AND key=?",
                params![task_id, execution_id, key],
                |row| row.get(0),
            )
            .ok();
        let id = existing.unwrap_or_else(|| new_id("find"));
        if tx
            .tx
            .query_row(
                "SELECT 1 FROM findings WHERE id=?",
                params![id],
                |_| Ok(true),
            )
            .ok()
            .unwrap_or(false)
        {
            tx.tx.execute(
                "UPDATE findings SET result_id=?, title=?, statement=?, state=?, evidence_refs=? WHERE id=?",
                params![result_id, title, statement, finding_state, serde_json::to_string(&evidence)?, id],
            )?;
        } else {
            tx.tx.execute(
                "INSERT INTO findings (id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,created_at)
                 VALUES (?,?,?,?,?,?,?, ?, ?, ?)",
                params![id, task_id, execution_id, result_id, key, title, statement, finding_state, serde_json::to_string(&evidence)?, now_iso()],
            )?;
        }
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, ""),
            "finding.created",
            json!({ "findingId": id, "key": key, "title": title, "state": finding_state, "evidenceRefs": evidence }),
        )?;
        Ok(id)
    })
}

/* ------------------------------------------------------------------ *
 * Material/finance helpers
 * ------------------------------------------------------------------ */

#[derive(Default, Clone)]
struct FinancialData {
    revenue24: Option<f64>,
    revenue23: Option<f64>,
    net_profit: Option<f64>,
    assets: Option<f64>,
    liabilities: Option<f64>,
    current_assets: Option<f64>,
    current_liabilities: Option<f64>,
    unit: String,
    ev_revenue24: Option<String>,
    ev_revenue23: Option<String>,
    ev_profit: Option<String>,
    ev_assets: Option<String>,
    ev_liabilities: Option<String>,
    ev_current_assets: Option<String>,
    ev_current_liabilities: Option<String>,
    ops_revenue: Option<f64>,
    ops_evidence: Option<String>,
    ops_text: String,
}

fn parse_number(cell: &str) -> Option<f64> {
    let cleaned: String = cell
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    if cleaned.is_empty() || cleaned == "-" {
        None
    } else {
        cleaned.parse().ok()
    }
}

fn extract_financials(state: &AppState, task_id: &str) -> Result<FinancialData> {
    let mut data = FinancialData::default();
    let materials = list_materials(&state.db, task_id)?;
    let audit24 = materials.iter().find(|m| {
        let name = m["name"].as_str().unwrap_or("");
        name.contains("2024") && (name.contains("审计") || name.contains("年度报告"))
    });
    let audit23 = materials.iter().find(|m| {
        m["name"].as_str().unwrap_or("").contains("2023")
            && m["name"].as_str().unwrap_or("").contains("审计")
    });
    if let Some(material) = audit24 {
        let version_id = material["materialVersionId"].as_str().unwrap_or("");
        let name = material["name"].as_str().unwrap_or("");
        if name.to_lowercase().ends_with(".csv") {
            let parsed = parse_table(&state.db, &state.blobs, task_id, version_id)?;
            let rows = parsed["rows"].as_array().cloned().unwrap_or_default();
            if let Some((v, ev)) = read_table_value(&rows, "营业收入") {
                data.revenue24 = Some(v);
                data.ev_revenue24 = Some(ev);
            }
            if let Some((v, ev)) = read_table_value(&rows, "净利润") {
                data.net_profit = Some(v);
                data.ev_profit = Some(ev);
            }
            if let Some((v, ev)) = read_table_value(&rows, "资产总额") {
                data.assets = Some(v);
                data.ev_assets = Some(ev);
            }
            if let Some((v, ev)) = read_table_value(&rows, "负债总额") {
                data.liabilities = Some(v);
                data.ev_liabilities = Some(ev);
            }
            if let Some((v, ev)) = read_table_value(&rows, "流动资产") {
                data.current_assets = Some(v);
                data.ev_current_assets = Some(ev);
            }
            if let Some((v, ev)) = read_table_value(&rows, "流动负债") {
                data.current_liabilities = Some(v);
                data.ev_current_liabilities = Some(ev);
            }
            data.unit = "万元".into();
        } else {
            let text = material_text(&state.db, &state.blobs, version_id)?;
            data.unit = if text.contains("（千元）") || text.contains("(千元)") {
                "千元".into()
            } else {
                "万元".into()
            };
            for line in text.lines() {
                let trimmed = line.trim();
                if !trimmed.starts_with('|') {
                    continue;
                }
                let cells: Vec<String> = trimmed
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim().to_string())
                    .collect();
                if cells.len() < 2 {
                    continue;
                }
                let label = &cells[0];
                let v1 = parse_number(cells.get(1).map(String::as_str).unwrap_or(""));
                let v2 = parse_number(cells.get(2).map(String::as_str).unwrap_or(""));
                let ev = ensure_evidence(&state.db, &state.blobs, task_id, version_id, trimmed)?;
                if label.contains("营业收入") && data.revenue24.is_none() {
                    data.revenue24 = v1;
                    data.revenue23 = v2;
                    data.ev_revenue24 = Some(ev.clone());
                    data.ev_revenue23 = Some(ev);
                } else if (label.contains("净利润") || label.contains("归属于上市公司股东的净利润"))
                    && data.net_profit.is_none()
                {
                    data.net_profit = v1;
                    data.ev_profit = Some(ev);
                } else if (label.contains("资产总计") || label.contains("资产总额"))
                    && data.assets.is_none()
                {
                    data.assets = v1;
                    data.ev_assets = Some(ev);
                } else if (label.contains("负债合计") || label.contains("负债总额"))
                    && data.liabilities.is_none()
                {
                    data.liabilities = v1;
                    data.ev_liabilities = Some(ev);
                } else if label.contains("流动资产")
                    && !label.contains("负债")
                    && data.current_assets.is_none()
                {
                    data.current_assets = v1;
                    data.ev_current_assets = Some(ev);
                } else if label.contains("流动负债") && data.current_liabilities.is_none() {
                    data.current_liabilities = v1;
                    data.ev_current_liabilities = Some(ev);
                }
            }
        }
    }
    if let Some(material) = audit23 {
        let version_id = material["materialVersionId"].as_str().unwrap_or("");
        let name = material["name"].as_str().unwrap_or("");
        if name.to_lowercase().ends_with(".csv") {
            let parsed = parse_table(&state.db, &state.blobs, task_id, version_id)?;
            let rows = parsed["rows"].as_array().cloned().unwrap_or_default();
            if let Some((v, ev)) = read_table_value(&rows, "营业收入") {
                data.revenue23 = Some(v);
                data.ev_revenue23 = Some(ev);
            }
        }
    }
    if let Some(material) = material_by_name(&state.db, task_id, "经营情况说明")? {
        let text = material_text(
            &state.db,
            &state.blobs,
            material["materialVersionId"].as_str().unwrap_or(""),
        )?;
        data.ops_text = text.clone();
        let re = Regex::new(r"营业收入\s*([\d,]+)\s*万元").unwrap();
        if let Some(caps) = re.captures(&text) {
            data.ops_revenue = parse_number(&caps[1]);
            data.ops_evidence = evidence_by_name(
                &state.db,
                &state.blobs,
                task_id,
                "经营情况说明",
                &["营业收入"],
            )?;
        }
    }
    Ok(data)
}

fn financial_statements(
    data: &FinancialData,
    include_comparison: bool,
    chosen_basis: &str,
) -> (String, String) {
    let unit = if data.unit.is_empty() {
        "万元"
    } else {
        &data.unit
    };
    let revenue_value = if chosen_basis == "经营情况说明" {
        data.ops_revenue
    } else {
        data.revenue24
    };
    let revenue_text = match revenue_value {
        Some(revenue) => {
            let mut text = format!(
                "2024年营业收入{} {}（{}口径）",
                fmt_num(revenue),
                unit,
                chosen_basis
            );
            if include_comparison {
                if let Some(revenue23) = data.revenue23 {
                    text.push_str(&format!(
                        "，2023年营业收入{} {}，同比增长约{}%",
                        fmt_num(revenue23),
                        unit,
                        pct(revenue - revenue23, revenue23)
                    ));
                }
            }
            text.push('。');
            text
        }
        None => {
            if chosen_basis == "经营情况说明" {
                "未取得可核验的经营情况说明营业收入数据，需补充经审计或经确认口径的财务报表。"
                    .to_string()
            } else {
                "未取得可核验的营业收入数据，需补充审计报告或年度报告摘要后再做财务分析。"
                    .to_string()
            }
        }
    };
    let mut solvency = String::new();
    if let Some(profit) = data.net_profit {
        solvency.push_str(&format!("2024年净利润{} {}，", fmt_num(profit), unit));
    }
    if let (Some(assets), Some(liabilities)) = (data.assets, data.liabilities) {
        solvency.push_str(&format!(
            "资产总额{} {}，负债总额{} {}，资产负债率{}%",
            fmt_num(assets),
            unit,
            fmt_num(liabilities),
            unit,
            pct(liabilities, assets)
        ));
        if let (Some(ca), Some(cl)) = (data.current_assets, data.current_liabilities) {
            if cl > 0.0 {
                solvency.push_str(&format!("，流动比率{:.2}", ca / cl));
            }
        }
        solvency.push('。');
    }
    if solvency.is_empty() {
        solvency.push_str("财务指标尚未取得可核验的报表数据，列为待补充事项。");
    }
    (revenue_text, solvency)
}

/* ------------------------------------------------------------------ *
 * Requests / context
 * ------------------------------------------------------------------ */

fn create_request(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    kind: &str,
    title: &str,
    body: &str,
    options: Vec<String>,
    meta: Value,
    expires_at: &str,
    actor_role: &str,
) -> Result<String> {
    let id = new_id("req");
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO human_requests
              (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
             VALUES (?,?,?,1,?, 'PENDING', ?,?,?, NULL,NULL,?,NULL,NULL,NULL,?,?)",
            params![
                id,
                task_id,
                execution_id,
                kind,
                title,
                body,
                serde_json::to_string(&options)?,
                expires_at,
                serde_json::to_string(&meta)?,
                now_iso()
            ],
        )?;
        tx.tx.execute(
            "UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?",
            params![now_iso(), execution_id],
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, actor_role),
            "execution.waiting_user",
            json!({ "requestId": id, "kind": kind }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, actor_role),
            "request.created",
            json!({ "requestId": id, "kind": kind, "title": title }),
        )?;
        Ok(())
    })?;
    Ok(id)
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
            "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,created_at)
             VALUES (?,?,?,?,?, '[]', 'CONFIRMED', 'user', ?)",
            params![new_id("ctx"), task_id, key, version, value, now_iso()],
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

fn wait_for_answer(state: &AppState, task_id: &str, request_id: &str) -> Result<Option<Value>> {
    for _ in 0..18_000 {
        if task_status(state, task_id)? == "STOPPED" {
            return Ok(None);
        }
        let request = state.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM human_requests WHERE id=?",
                params![request_id],
            )
        })?;
        let Some(request) = request else {
            return Ok(None);
        };
        if request["status"].as_str() != Some("PENDING") {
            return Ok(Some(request));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(None)
}

/* ------------------------------------------------------------------ *
 * Plan / execution helpers
 * ------------------------------------------------------------------ */

fn ensure_plan(state: &AppState, task_id: &str, child_roles: &[String]) -> Result<i64> {
    let existing: i64 = state.db.read(|c| {
        c.query_row(
            "SELECT COALESCE(MAX(version),0) FROM plan_versions WHERE task_id=?",
            params![task_id],
            |row| row.get(0),
        )
    })?;
    if existing > 0 {
        return Ok(existing);
    }
    let now = now_iso();
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO plan_versions (id,task_id,version,digest,created_by,created_at) VALUES (?,?,1,?, 'main', ?)",
            params![new_id("plan"), task_id, digest_text(task_id), now],
        )?;
        let mut child_ids: Vec<String> = Vec::new();
        let mut nodes: Vec<(String, String, String, Vec<String>)> = vec![(
            "check-materials".into(),
            "确认材料清单与报告范围".into(),
            "main".into(),
            vec![],
        )];
        for role in child_roles {
            let node_id = format!("part-{}", role);
            child_ids.push(node_id.clone());
            nodes.push((
                node_id,
                format!("{} 专业调查", role),
                role.clone(),
                vec!["check-materials".into()],
            ));
        }
        nodes.push((
            "report".into(),
            "汇总结论并生成报告初稿".into(),
            "main".into(),
            child_ids.clone(),
        ));
        nodes.push((
            "review".into(),
            "用户复核与确认归档".into(),
            "user".into(),
            vec!["report".into()],
        ));
        for (node_id, title, assignee, deps) in nodes {
            tx.tx.execute(
                "INSERT OR IGNORE INTO plan_nodes
                  (id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at)
                 VALUES (?,?,1,?,?,?, 'PENDING', ?,1,NULL,?)",
                params![
                    new_id("node"),
                    task_id,
                    node_id,
                    title,
                    assignee,
                    serde_json::to_string(&deps)?,
                    now
                ],
            )?;
        }
        tx.tx
            .execute("UPDATE tasks SET plan_version=1, updated_at=? WHERE id=?", params![now, task_id])?;
        tx.audit(
            task_id,
            None,
            Actor::agent("main", "main"),
            "plan.updated",
            json!({ "version": 1, "nodes": child_ids }),
        )?;
        Ok(())
    })?;
    Ok(1)
}

fn update_plan_node(
    state: &AppState,
    task_id: &str,
    node_id: &str,
    status: &str,
    execution_id: Option<&str>,
) -> Result<()> {
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE plan_nodes SET status=?, execution_id=COALESCE(?,execution_id), updated_at=?
              WHERE task_id=? AND node_id=?
                AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![status, execution_id, now_iso(), task_id, node_id, task_id],
        )?;
        tx.audit(
            task_id,
            execution_id,
            Actor::agent(execution_id.unwrap_or("main"), "main"),
            "plan.updated",
            json!({ "nodeId": node_id, "status": status }),
        )?;
        Ok(())
    })
}

fn create_child_execution(
    state: &AppState,
    task_id: &str,
    role: &str,
    node_id: &str,
    goal: &str,
) -> Result<String> {
    let tools = state
        .scenarios
        .for_task(task_id)
        .ok()
        .flatten()
        .and_then(|effective| effective.roles.get(role).map(|r| r.tools.clone()))
        .unwrap_or_else(|| {
            state
                .scenario
                .role_tools(role, &std::collections::HashMap::new())
        });
    let now = now_iso();
    let execution_id = new_id("exec");
    let session_id = new_id("sess");
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO agent_sessions (id,task_id,role,pi_session_id,session_rel_dir,execution_id,created_at)
             VALUES (?,?,?,NULL,?,?,?)",
            params![session_id, task_id, role, format!("sessions/{}", session_id), execution_id, now],
        )?;
        tx.tx.execute(
            "INSERT INTO executions
              (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
             VALUES (?,?,?,?,?, 'QUEUED', 'IDLE', 'PRESENT', 1, NULL, NULL, NULL, ?,?,?)",
            params![
                execution_id,
                task_id,
                session_id,
                node_id,
                role,
                serde_json::to_string(&tools)?,
                now,
                now
            ],
        )?;
        tx.tx.execute(
            "UPDATE plan_nodes SET execution_id=?, status='RUNNING', updated_at=?
              WHERE task_id=? AND node_id=?
                AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![execution_id, now, task_id, node_id, task_id],
        )?;
        tx.audit(
            task_id,
            Some(&execution_id),
            Actor::af(),
            "execution.created",
            json!({ "role": role, "generation": 1, "goal": goal, "allowedTools": tools }),
        )?;
        tx.audit(
            task_id,
            Some(&execution_id),
            Actor::af(),
            "plan.updated",
            json!({ "nodeId": node_id, "status": "RUNNING", "executionId": execution_id }),
        )?;
        Ok(())
    })?;
    Ok(execution_id)
}

fn submit_result(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    role: &str,
    summary: &str,
    findings: Vec<Value>,
    unresolved: Vec<String>,
) -> Result<String> {
    let result_id = new_id("res");
    let requirement = state.db.requirement_version(task_id)?;
    let finding_ids: Vec<String> = findings
        .iter()
        .filter_map(|f| f["id"].as_str().map(ToString::to_string))
        .collect();
    state.db.write(|tx| {
        let version: i64 = tx
            .tx
            .query_row(
                "SELECT COALESCE(MAX(version),0)+1 FROM execution_results WHERE execution_id=?",
                params![execution_id],
                |row| row.get(0),
            )
            .unwrap_or(1);
        tx.tx.execute(
            "INSERT INTO execution_results
              (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,review_record_id,created_at)
             VALUES (?,?,?,?,?,?,?, '[]', '[]', ?, 'PENDING', NULL, ?)",
            params![
                result_id,
                task_id,
                execution_id,
                version,
                requirement,
                summary,
                serde_json::to_string(&finding_ids)?,
                serde_json::to_string(&unresolved)?,
                now_iso()
            ],
        )?;
        tx.tx.execute(
            "UPDATE executions SET status='SUBMITTED', run_state='IDLE', updated_at=? WHERE id=?",
            params![now_iso(), execution_id],
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "result.submitted",
            json!({ "resultId": result_id, "summary": summary, "unresolved": unresolved }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "delivery.queued",
            json!({ "kind": "child_result", "resultId": result_id }),
        )?;
        Ok(())
    })?;
    Ok(result_id)
}

/* ------------------------------------------------------------------ *
 * Child simulations
 * ------------------------------------------------------------------ */

fn child_financial(state: &AppState, task_id: &str, execution_id: &str, role: &str) -> Result<()> {
    set_execution(state, execution_id, "ACTIVE", "RUNNING", "PRESENT")?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "execution.started",
            json!({ "role": role }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "execution.running",
            json!({}),
        )?;
        Ok(())
    })?;
    progress(state, task_id, execution_id, role, "读取财务材料", 10)?;
    tool_call(
        state,
        task_id,
        execution_id,
        role,
        "af.material_list",
        json!({}),
        json!({ "preview": "材料清单已读取" }),
    )?;
    let data = extract_financials(state, task_id)?;
    tool_call(
        state,
        task_id,
        execution_id,
        role,
        "af.table_parse",
        json!({ "material": "年度审计报告/年度报告摘要" }),
        json!({ "preview": format!("营业收入={:?} 资产={:?}", data.revenue24, data.assets) }),
    )?;
    progress(
        state,
        task_id,
        execution_id,
        role,
        "核对报表与经营说明口径",
        40,
    )?;

    let fact = state.db.read(|c| {
        get_json(
            c,
            "SELECT value FROM context_entries WHERE task_id=? AND key='revenue_2024_basis' ORDER BY version DESC LIMIT 1",
            params![task_id],
        )
    })?;
    let mut chosen_basis = "审计报告".to_string();
    let conflict = match (data.revenue24, data.ops_revenue) {
        (Some(a), Some(b)) if (a - b).abs() > f64::EPSILON => true,
        _ => false,
    };
    if conflict && fact.is_none() {
        let a = data.revenue24.unwrap_or(0.0);
        let b = data.ops_revenue.unwrap_or(0.0);
        let body = format!(
            "2024年营业收入存在两个口径：审计报告 {} {}，经营情况说明 {} {}。请确认本次报告采用哪一个？",
            fmt_num(a),
            if data.unit.is_empty() { "万元" } else { &data.unit },
            fmt_num(b),
            "万元"
        );
        let request_id = create_request(
            state,
            task_id,
            execution_id,
            "question",
            "营业收入口径确认",
            &body,
            vec![
                format!("采用审计报告（{}万元）", fmt_num(a)),
                format!("采用经营情况说明（{}万元）", fmt_num(b)),
            ],
            json!({ "factKey": "revenue_2024_basis" }),
            "9999-12-31T23:59:59.999Z",
            role,
        )?;
        let answer = wait_for_answer(state, task_id, &request_id)?;
        if answer.is_none() {
            return Ok(());
        }
        let answer_value = answer
            .as_ref()
            .and_then(|r| r.get("answer"))
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| v["value"].as_str().map(ToString::to_string))
            .unwrap_or_else(|| "采用审计报告".into());
        if answer_value.contains("经营情况说明") && !answer_value.contains("审计") {
            chosen_basis = "经营情况说明".into();
        }
        set_execution(state, execution_id, "ACTIVE", "RUNNING", "PRESENT")?;
        progress(
            state,
            task_id,
            execution_id,
            role,
            &format!("已确认营业收入口径：{}", chosen_basis),
            60,
        )?;
    } else if let Some(fact) = fact {
        if fact["value"]
            .as_str()
            .map(|v| v.contains("经营情况说明") && !v.contains("审计"))
            .unwrap_or(false)
        {
            chosen_basis = "经营情况说明".into();
        }
    }

    let sim = state.db.sim_state(task_id)?;
    let follow_up = sim
        .get("follow_up")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (revenue_text, solvency_text) = financial_statements(&data, follow_up, &chosen_basis);
    let mut findings = Vec::new();
    let mut rev_evidence = data.ev_revenue24.clone().into_iter().collect::<Vec<_>>();
    if follow_up {
        rev_evidence.extend(data.ev_revenue23.clone());
    }
    if chosen_basis == "经营情况说明" {
        rev_evidence = data.ops_evidence.clone().into_iter().collect();
    }
    let rev_id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "fin-revenue",
        "营业收入与同比",
        &revenue_text,
        rev_evidence,
    )?;
    findings.push(json!({ "id": rev_id, "key": "fin-revenue", "statement": revenue_text }));

    let mut solvency_evidence = Vec::new();
    for ev in [
        data.ev_profit.clone(),
        data.ev_assets.clone(),
        data.ev_liabilities.clone(),
        data.ev_current_assets.clone(),
        data.ev_current_liabilities.clone(),
    ]
    .into_iter()
    .flatten()
    {
        solvency_evidence.push(ev);
    }
    let solvency_id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "fin-solvency",
        "盈利与偿债指标",
        &solvency_text,
        solvency_evidence,
    )?;
    findings.push(json!({ "id": solvency_id, "key": "fin-solvency", "statement": solvency_text }));

    if conflict {
        let a = data.revenue24.unwrap_or(0.0);
        let b = data.ops_revenue.unwrap_or(0.0);
        let conflict_text = format!(
            "经营情况说明披露营业收入{}万元，审计报告为{}万元，两者相差{}万元；经用户确认采用{}口径。",
            fmt_num(b),
            fmt_num(a),
            fmt_num((a - b).abs()),
            chosen_basis
        );
        let mut ev = Vec::new();
        if let Some(e) = &data.ops_evidence {
            ev.push(e.clone());
        }
        if let Some(e) = &data.ev_revenue24 {
            ev.push(e.clone());
        }
        let id = add_finding(
            state,
            task_id,
            execution_id,
            None,
            "fin-conflict",
            "营业收入口径冲突",
            &conflict_text,
            ev,
        )?;
        findings.push(json!({ "id": id, "key": "fin-conflict", "statement": conflict_text }));
    }

    progress(state, task_id, execution_id, role, "整理结论与来源", 90)?;
    let summary = format!("财务数据核验完成：{}；{}", revenue_text, solvency_text);
    let result_id = submit_result(
        state,
        task_id,
        execution_id,
        role,
        &summary,
        findings,
        vec![],
    )?;
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE findings SET result_id=? WHERE task_id=? AND execution_id=?",
            params![result_id, task_id, execution_id],
        )?;
        Ok(())
    })?;
    assistant_message(
        state,
        task_id,
        execution_id,
        role,
        &format!("{} 已完成并提交：{}", role, summary),
    )?;
    Ok(())
}

fn child_risk(state: &AppState, task_id: &str, execution_id: &str, role: &str) -> Result<()> {
    set_execution(state, execution_id, "ACTIVE", "RUNNING", "PRESENT")?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "execution.started",
            json!({ "role": role }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "execution.running",
            json!({}),
        )?;
        Ok(())
    })?;
    progress(
        state,
        task_id,
        execution_id,
        role,
        "读取企业资料与经营说明",
        20,
    )?;
    tool_call(
        state,
        task_id,
        execution_id,
        role,
        "af.material_list",
        json!({}),
        json!({ "preview": "材料清单已读取" }),
    )?;
    let concentration = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "经营情况说明",
        &["前五大客户", "第一大客户"],
    )?;
    let guarantee = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "企业基本资料",
        &["尚未提供", "担保"],
    )?
    .or(evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "授信申请说明",
        &["担保方式", "信用"],
    )?);
    progress(
        state,
        task_id,
        execution_id,
        role,
        "整理风险事项与材料缺口",
        60,
    )?;
    let ops_available = material_by_name(&state.db, task_id, "经营情况说明")?.is_some();
    let concentration_statement = if ops_available {
        "前五大客户销售占比约68%，其中第一大客户占比31%；前三大供应商采购占比约45%，客户与供应商集中度较高，需关注单一客户流失对收入的影响。"
    } else {
        "本次任务未提供企业经营情况说明、客户与供应商清单或征信材料，客户与供应商集中度无法量化；需补充前五大客户/供应商占比、购销合同与征信报告后再判断集中风险。"
    };
    let findings = vec![
        json!({
            "key": "risk-concentration",
            "title": "客户与供应商集中度",
            "statement": concentration_statement,
            "evidence": concentration.into_iter().collect::<Vec<_>>(),
        }),
        json!({
            "key": "risk-guarantee",
            "title": "担保与第二还款来源",
            "statement": "本次材料未包含担保及抵押合同、抵押物权证，第二还款来源无法核实；拟采用信用方式与实际风险缓释安排之间仍有缺口。",
            "evidence": guarantee.clone().into_iter().collect::<Vec<_>>(),
        }),
        json!({
            "key": "risk-missing",
            "title": "材料缺口",
            "statement": "尚未提供最新企业征信报告、主要客户购销合同及完整担保文件，相关风险无法完成独立核验。",
            "evidence": guarantee.into_iter().collect::<Vec<_>>(),
        }),
    ];
    let mut ids = Vec::new();
    for f in &findings {
        let ev: Vec<String> = f["evidence"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let id = add_finding(
            state,
            task_id,
            execution_id,
            None,
            f["key"].as_str().unwrap_or(""),
            f["title"].as_str().unwrap_or(""),
            f["statement"].as_str().unwrap_or(""),
            ev,
        )?;
        ids.push(json!({ "id": id, "key": f["key"], "statement": f["statement"] }));
    }
    progress(state, task_id, execution_id, role, "提交风险清单", 90)?;
    let unresolved = vec![
        "未提供担保及抵押合同与权证，第二还款来源无法核实".to_string(),
        "未提供最新企业征信报告与主要客户购销合同".to_string(),
        "缺少独立行业统计来源，行业结论需补充核验".to_string(),
    ];
    let summary = if ops_available {
        "经营与风险材料整理完成：客户与供应商集中度较高，担保材料缺失，第二还款来源无法核实。"
    } else {
        "经营与风险材料整理完成：未提供客户集中度、征信与担保材料，相关风险无法核验；已列出补充清单。"
    };
    submit_result(
        state,
        task_id,
        execution_id,
        role,
        summary,
        ids,
        unresolved.clone(),
    )?;
    let message = if ops_available {
        "经营与风险整理完成并提交：前五大客户占比约68%、第一大客户31%，集中度较高；材料未包含担保与抵押文件，第二还款来源无法核实；另有 3 项材料缺失已列出。等待主 Agent 验收。"
    } else {
        "经营与风险整理完成并提交：未提供客户集中度、征信与担保材料，相关风险无法核验；已列出待补充材料清单。等待主 Agent 验收。"
    };
    assistant_message(state, task_id, execution_id, role, message)?;
    Ok(())
}

fn child_company(state: &AppState, task_id: &str, execution_id: &str, role: &str) -> Result<()> {
    set_execution(state, execution_id, "ACTIVE", "RUNNING", "PRESENT")?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "execution.started",
            json!({ "role": role }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "execution.running",
            json!({}),
        )?;
        Ok(())
    })?;
    progress(state, task_id, execution_id, role, "核验主体与股权资料", 30)?;
    tool_call(
        state,
        task_id,
        execution_id,
        role,
        "af.material_list",
        json!({}),
        json!({ "preview": "材料清单已读取" }),
    )?;
    let basic = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "企业基本资料",
        &["注册资本", "主营业务"],
    )?;
    let applicant = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "授信申请",
        &["申请人", "股票代码"],
    )?
    .or(evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "年度报告",
        &["营业收入"],
    )?);
    let statement = if basic.is_some() {
        "江海精工制造有限公司成立于2008年3月18日，注册资本5,000万元，员工620人，主营业务为精密机械零部件与工业自动化模组，具备持续经营的主体资格。".to_string()
    } else if let Some(name) = applicant_name(state, task_id)? {
        format!(
            "本次授信申请材料列明的申请人为{}；授信金额、期限与担保方式来自上传材料，主体资格、股权结构与实际控制人仍需以工商底档和最新公告核验。",
            name
        )
    } else {
        "本次任务未提供标的企业工商资料或授信申请材料，主体资格、股权结构与实际控制人无法核验；请补充营业执照、工商底档、股权穿透和授信申请说明。".to_string()
    };
    let mut ev = Vec::new();
    if let Some(e) = basic {
        ev.push(e);
    }
    if let Some(e) = applicant {
        ev.push(e);
    }
    let id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "company-profile",
        "主体与基本情况",
        &statement,
        ev,
    )?;
    progress(state, task_id, execution_id, role, "提交主体调查结果", 90)?;
    submit_result(
        state,
        task_id,
        execution_id,
        role,
        "主体资格与基本情况核验完成；股权与实控人信息仍建议以工商底档交叉核验。",
        vec![json!({ "id": id, "key": "company-profile", "statement": statement })],
        vec!["缺少工商底档与最新股权穿透材料".into()],
    )?;
    assistant_message(
        state,
        task_id,
        execution_id,
        role,
        "主体调查完成并提交，等待主 Agent 验收。",
    )?;
    Ok(())
}

fn child_industry(state: &AppState, task_id: &str, execution_id: &str, role: &str) -> Result<()> {
    set_execution(state, execution_id, "ACTIVE", "RUNNING", "PRESENT")?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "execution.started",
            json!({ "role": role }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "execution.running",
            json!({}),
        )?;
        Ok(())
    })?;
    progress(state, task_id, execution_id, role, "检索行业公开信息", 30)?;
    let brief = task_brief(state, task_id);
    tool_call(
        state,
        task_id,
        execution_id,
        role,
        "af.web_search",
        json!({ "query": format!("{} 行业 信贷 研究", brief.chars().take(60).collect::<String>()) }),
        json!({ "preview": "已读取公开来源摘要与材料；未覆盖部分已列为缺口" }),
    )?;
    let evidence = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "年度报告",
        &["销量", "动力电池", "储能"],
    )?
    .or(evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "经营情况说明",
        &["订单", "增长"],
    )?)
    .or(public_summary_evidence(state, task_id)?);
    let public_evidence = public_summary_evidence_all(state, task_id)?;
    if !public_evidence.is_empty() {
        let mut result_findings = Vec::new();
        for (index, evidence_id) in public_evidence.iter().enumerate() {
            let raw = evidence_quote(state, evidence_id).unwrap_or_default();
            let quote = raw
                .trim()
                .trim_start_matches("- 检索摘要（未抓取正文，不能替代原文核验）：")
                .trim_start_matches("- 正文摘录：")
                .trim();
            let statement = format!(
                "公开来源摘要（来源 {}）：{}。该信息来自公开检索，仍需核对原文、统计口径与时效。",
                index + 1,
                quote
            );
            let id = add_finding(
                state,
                task_id,
                execution_id,
                None,
                &format!("industry-public-{}", index + 1),
                &format!("公开来源摘要 {}", index + 1),
                &statement,
                vec![evidence_id.clone()],
            )?;
            result_findings.push(json!({ "id": id, "key": format!("industry-public-{}", index + 1), "statement": statement }));
        }
        progress(state, task_id, execution_id, role, "提交行业分析", 90)?;
        submit_result(
            state,
            task_id,
            execution_id,
            role,
            "已整理公开检索来源，形成行业公开资料摘要；关键统计仍需核对原文。",
            result_findings,
            vec!["公开检索摘要尚未逐条核对原文与统计口径".into()],
        )?;
        assistant_message(
            state,
            task_id,
            execution_id,
            role,
            "行业公开资料已整理并提交，等待主 Agent 验收。",
        )?;
        return Ok(());
    }
    let quote = evidence.as_deref().and_then(|id| evidence_quote(state, id));
    let statement = match quote {
        Some(quote) => format!(
            "材料显示：{}。行业景气度、竞争格局与份额仍需独立第三方统计和公开来源核验；本报告不将单一企业数据直接外推为行业结论。",
            quote
        ),
        None => "本次任务未提供行业统计、研究机构数据或可核验的公开来源，无法对行业景气度、竞争格局和份额形成结论；已列为待补充事项。".to_string(),
    };
    let id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "industry-demand",
        "行业景气与需求",
        &statement,
        evidence.into_iter().collect(),
    )?;
    progress(state, task_id, execution_id, role, "提交行业分析", 90)?;
    submit_result(
        state,
        task_id,
        execution_id,
        role,
        "行业需求与竞争格局初步整理完成；独立行业统计来源仍待补充。",
        vec![json!({ "id": id, "key": "industry-demand", "statement": statement })],
        vec!["未取得独立第三方行业统计，份额结论需补充核验".into()],
    )?;
    assistant_message(
        state,
        task_id,
        execution_id,
        role,
        "行业分析完成并提交，等待主 Agent 验收。",
    )?;
    Ok(())
}

fn child_business(state: &AppState, task_id: &str, execution_id: &str, role: &str) -> Result<()> {
    set_execution(state, execution_id, "ACTIVE", "RUNNING", "PRESENT")?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::af(),
            "execution.started",
            json!({ "role": role }),
        )?;
        tx.audit(
            task_id,
            Some(execution_id),
            Actor::agent(execution_id, role),
            "execution.running",
            json!({}),
        )?;
        Ok(())
    })?;
    progress(state, task_id, execution_id, role, "整理经营情况", 40)?;
    let evidence = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "经营情况说明",
        &["前五大客户", "营业收入"],
    )?
    .or(evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "年度报告",
        &["销量"],
    )?);
    let ops_available = material_by_name(&state.db, task_id, "经营情况说明")?.is_some();
    let statement = if ops_available {
        "2024年前五大客户销售占比约68%，第一大客户占比31%；客户与供应商集中度较高，收入增长与单一客户订单节奏相关。"
    } else {
        "本次任务未提供企业经营情况说明、客户清单或购销合同，客户与供应商集中度无法量化；需补充主要客户/供应商占比与合同后再判断经营风险。"
    };
    let id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "business-concentration",
        "经营与客户结构",
        statement,
        evidence.into_iter().collect(),
    )?;
    progress(state, task_id, execution_id, role, "提交经营分析", 90)?;
    submit_result(
        state,
        task_id,
        execution_id,
        role,
        "经营情况整理完成：客户集中度较高，需补充主要客户购销合同。",
        vec![json!({ "id": id, "key": "business-concentration", "statement": statement })],
        vec!["未提供主要客户购销合同".into()],
    )?;
    assistant_message(
        state,
        task_id,
        execution_id,
        role,
        "经营分析完成并提交，等待主 Agent 验收。",
    )?;
    Ok(())
}

fn run_child(state: AppState, task_id: String, execution_id: String, role: String) {
    let result = match classify_role(&role) {
        "financial" => child_financial(&state, &task_id, &execution_id, &role),
        "risk" => child_risk(&state, &task_id, &execution_id, &role),
        "company" => child_company(&state, &task_id, &execution_id, &role),
        "industry" => child_industry(&state, &task_id, &execution_id, &role),
        _ => child_business(&state, &task_id, &execution_id, &role),
    };
    if let Err(err) = result {
        tracing::error!(error = %err, task_id, execution_id, "child simulation failed");
        let _ = state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET status='FAILED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now_iso(), execution_id],
            )?;
            tx.audit(
                &task_id,
                Some(&execution_id),
                Actor::af(),
                "execution.failed",
                json!({ "reason": err.to_string() }),
            )?;
            Ok(())
        });
    }
    state.release(&format!("child:{}", execution_id));
}

/* ------------------------------------------------------------------ *
 * Main simulation
 * ------------------------------------------------------------------ */

fn review_pending_results(state: &AppState, task_id: &str) -> Result<usize> {
    let rows = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT r.*, e.role FROM execution_results r JOIN executions e ON e.id=r.execution_id
              WHERE r.task_id=? AND r.review_state='PENDING' ORDER BY r.created_at, r.rowid",
            params![task_id],
        )
    })?;
    let count = rows.len();
    for row in rows {
        let result_id = row["id"].as_str().unwrap_or("").to_string();
        let execution_id = row["execution_id"].as_str().unwrap_or("").to_string();
        let role = row["role"].as_str().unwrap_or("").to_string();
        state.db.write(|tx| {
            let event = tx.audit(
                task_id,
                Some(&execution_id),
                Actor::agent("main", "main"),
                "result.reviewed",
                json!({ "resultId": result_id, "decision": "accept", "feedback": "来源与缺失项检查通过" }),
            )?;
            tx.tx.execute(
                "UPDATE execution_results SET review_state='ACCEPTED', review_record_id=? WHERE id=?",
                params![event.record_id, result_id],
            )?;
            tx.tx.execute(
                "UPDATE executions SET status='ACCEPTED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now_iso(), execution_id],
            )?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND execution_id=?",
                params![now_iso(), task_id, execution_id],
            )?;
            tx.audit(
                task_id,
                Some(&execution_id),
                Actor::af(),
                "execution.accepted",
                json!({ "resultId": result_id }),
            )?;
            tx.audit(
                task_id,
                Some(&execution_id),
                Actor::af(),
                "execution.released",
                json!({ "reason": "result accepted; process resources released" }),
            )?;
            tx.audit(
                task_id,
                Some(&execution_id),
                Actor::af(),
                "plan.updated",
                json!({ "status": "DONE", "role": role }),
            )?;
            Ok(())
        })?;
        assistant_message(
            state,
            task_id,
            &latest_main_execution(state, task_id)?,
            "main",
            &format!(
                "已验收 {} 子结果（{}），来源与缺失项检查通过。",
                role, result_id
            ),
        )?;
    }
    Ok(count)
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

fn render_and_store_report(
    state: &AppState,
    task_id: &str,
    main_execution: &str,
) -> Result<(String, String, i64, Vec<String>, Vec<Value>)> {
    let task = state
        .db
        .get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))?;
    let title = task["title"].as_str().unwrap_or("信贷调查报告").to_string();
    let now = now_iso();
    let conn = state.db.read_conn();
    let next_version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(current_version),0)+1 FROM artifacts WHERE task_id=? AND kind='report'",
            params![task_id],
            |row| row.get(0),
        )
        .unwrap_or(1);
    drop(conn);
    let runtime = state
        .scenarios
        .runtime_scenario(task_id)
        .map_err(|e| anyhow!("load task scenario: {}", e.message))?
        .unwrap_or_else(|| (*state.scenario).clone());
    let build = render_report(
        &state.db,
        &runtime,
        &task,
        &title,
        next_version,
        &now,
    )?;
    let (digest, size) = state.blobs.put_text(&build.markdown)?;
    let version_id = new_id("artv");
    let mut artifact_id = new_id("art");
    state.db.write(|tx| {
        let existing: Option<String> = tx
            .tx
            .query_row(
                "SELECT id FROM artifacts WHERE task_id=? AND kind='report' LIMIT 1",
                params![task_id],
                |row| row.get(0),
            )
            .ok();
        let version = if let Some(existing_id) = &existing {
            artifact_id = existing_id.clone();
            let current: i64 = tx
                .tx
                .query_row(
                    "SELECT current_version FROM artifacts WHERE id=?",
                    params![existing_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let v = current + 1;
            tx.tx.execute(
                "UPDATE artifacts SET current_version=?, name=? WHERE id=?",
                params![v, title, existing_id],
            )?;
            v
        } else {
            tx.tx.execute(
                "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?,'report',?,1,?)",
                params![artifact_id, task_id, title, now],
            )?;
            1
        };
        let meta = json!({
            "generatedAt": now,
            "requirementVersion": task["requirement_version"],
            "sections": build.sections,
            "missingSections": build.missing_sections,
            "note": "依据用户上传材料生成，待人工复核。",
        });
        tx.tx.execute(
            "INSERT INTO artifact_versions
              (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,?, 'report', ?,?, 'text/markdown', ?,?,NULL,?,?)",
            params![
                version_id,
                artifact_id,
                task_id,
                version,
                title,
                digest,
                size as i64,
                main_execution,
                serde_json::to_string(&meta)?,
                now
            ],
        )?;
        tx.tx.execute(
            "UPDATE tasks SET status='REVIEWING', updated_at=? WHERE id=?",
            params![now, task_id],
        )?;
        let event = tx.audit(
            task_id,
            Some(main_execution),
            Actor::agent(main_execution, "main"),
            "report.rendered",
            json!({
                "artifactVersionId": version_id,
                "version": version,
                "digest": digest,
                "missingSections": build.missing_sections,
            }),
        )?;
        tx.tx.execute(
            "UPDATE artifact_versions SET record_id=? WHERE id=?",
            params![event.record_id, version_id],
        )?;
        tx.audit(
            task_id,
            Some(main_execution),
            Actor::af(),
            "artifact.created",
            json!({ "artifactId": artifact_id, "artifactVersionId": version_id, "kind": "report", "name": title, "digest": digest }),
        )?;
        Ok(())
    })?;
    let conn = state.db.read_conn();
    let version: i64 = conn.query_row(
        "SELECT version FROM artifact_versions WHERE id=?",
        params![version_id],
        |row| row.get(0),
    )?;
    drop(conn);
    Ok((
        version_id,
        digest,
        version,
        build.missing_sections,
        build.sections,
    ))
}

fn main_findings(state: &AppState, task_id: &str, execution_id: &str) -> Result<Vec<Value>> {
    let data = extract_financials(state, task_id)?;
    let fact = state.db.read(|c| {
        get_json(
            c,
            "SELECT value FROM context_entries WHERE task_id=? AND key='revenue_2024_basis' ORDER BY version DESC LIMIT 1",
            params![task_id],
        )
    })?;
    let chosen_basis = fact
        .as_ref()
        .and_then(|f| f["value"].as_str())
        .filter(|v| v.contains("经营情况说明") && !v.contains("审计"))
        .map(|_| "经营情况说明".to_string())
        .unwrap_or_else(|| "审计报告".to_string());
    let (revenue_text, solvency_text) = financial_statements(&data, true, &chosen_basis);
    let basic_ev = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "企业基本资料",
        &["注册资本", "员工人数"],
    )?;
    let applicant_ev = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "授信申请",
        &["申请人", "股票代码"],
    )?;
    let ops_ev = evidence_by_name(
        &state.db,
        &state.blobs,
        task_id,
        "经营情况说明",
        &["前五大客户"],
    )?;
    let mut out = Vec::new();
    let company_statement = if basic_ev.is_some() {
        "江海精工制造有限公司成立于2008年3月18日，注册资本5,000万元，员工620人，主营业务为精密机械零部件与工业自动化模组。".to_string()
    } else if let Some(name) = applicant_name(state, task_id)? {
        format!(
            "本次授信申请材料列明的申请人为{}；授信金额、期限与担保方式来自上传材料，主体资格、股权结构与实际控制人仍需以工商底档和最新公告核验。",
            name
        )
    } else {
        "本次任务未提供标的企业工商资料或授信申请材料，主体资格、股权结构与实际控制人无法核验；请补充营业执照、工商底档、股权穿透和授信申请说明。".to_string()
    };
    let company_ev = basic_ev.or(applicant_ev).into_iter().collect();
    let company_id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "main-company",
        "企业概况",
        &company_statement,
        company_ev,
    )?;
    out.push(json!({ "id": company_id, "key": "main-company", "statement": company_statement }));

    let business_statement = if material_by_name(&state.db, task_id, "经营情况说明")?.is_some()
    {
        "2024年前五大客户销售占比约68%，第一大客户占比31%；前三大供应商采购占比约45%，存在一定的客户与供应商集中风险。"
    } else {
        "本次任务未提供企业经营情况说明、客户与供应商清单或购销合同，客户与供应商集中度无法量化；经营与客户结构仍需补充材料后核验。"
    };
    let business_ev = ops_ev.into_iter().collect();
    let business_id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "main-business",
        "经营与客户结构",
        business_statement,
        business_ev,
    )?;
    out.push(json!({ "id": business_id, "key": "main-business", "statement": business_statement }));

    let mut rev_ev = Vec::new();
    if let Some(e) = data.ev_revenue24.clone() {
        rev_ev.push(e);
    }
    if let Some(e) = data.ev_revenue23.clone() {
        rev_ev.push(e);
    }
    if chosen_basis == "经营情况说明" {
        rev_ev = data.ops_evidence.clone().into_iter().collect();
    }
    let trend_id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "main-trend",
        "营业收入与同比",
        &revenue_text,
        rev_ev,
    )?;
    out.push(json!({ "id": trend_id, "key": "main-trend", "statement": revenue_text }));

    let mut solvency_ev = Vec::new();
    for ev in [
        data.ev_profit.clone(),
        data.ev_assets.clone(),
        data.ev_liabilities.clone(),
        data.ev_current_assets.clone(),
        data.ev_current_liabilities.clone(),
    ]
    .into_iter()
    .flatten()
    {
        solvency_ev.push(ev);
    }
    let solvency_id = add_finding(
        state,
        task_id,
        execution_id,
        None,
        "main-solvency",
        "盈利与偿债能力",
        &solvency_text,
        solvency_ev,
    )?;
    out.push(json!({ "id": solvency_id, "key": "main-solvency", "statement": solvency_text }));

    if let (Some(a), Some(b)) = (data.revenue24, data.ops_revenue) {
        if (a - b).abs() > f64::EPSILON {
            let statement = format!(
                "经营情况说明披露营业收入{}万元，审计报告为{}万元，两者相差{}万元；经用户确认采用{}口径。",
                fmt_num(b),
                fmt_num(a),
                fmt_num((a - b).abs()),
                chosen_basis
            );
            let mut ev = Vec::new();
            if let Some(e) = &data.ops_evidence {
                ev.push(e.clone());
            }
            if let Some(e) = &data.ev_revenue24 {
                ev.push(e.clone());
            }
            let id = add_finding(
                state,
                task_id,
                execution_id,
                None,
                "main-conflict",
                "营业收入口径说明",
                &statement,
                ev,
            )?;
            out.push(json!({ "id": id, "key": "main-conflict", "statement": statement }));
        }
    }
    Ok(out)
}

fn current_child_roles(state: &AppState, task_id: &str) -> Vec<String> {
    let sim = state.db.sim_state(task_id).unwrap_or_else(|_| json!({}));
    if let Some(roles) = sim.get("child_roles").and_then(Value::as_array) {
        let roles: Vec<String> = roles
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
        if !roles.is_empty() {
            return roles;
        }
    }
    let plan_roles: Vec<String> = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT assignee FROM plan_nodes
                  WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)
                    AND node_id LIKE 'part-%'
                  ORDER BY rowid",
                params![task_id, task_id],
            )
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| row["assignee"].as_str().map(ToString::to_string))
        .collect();
    if !plan_roles.is_empty() {
        return plan_roles;
    }
    let mut roles: Vec<String> = state
        .settings
        .enabled_roles()
        .into_iter()
        .filter(|role| role != "main")
        .collect();
    roles.truncate(4);
    roles
}

fn perform_public_research(state: &AppState, task_id: &str, main_execution: &str) -> Result<usize> {
    let task = state
        .db
        .get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))?;
    let title = task["title"].as_str().unwrap_or("");
    let requirement = latest_user_message(state, task_id)
        .unwrap_or_else(|| task["goal"].as_str().unwrap_or("").to_string());
    let brief = format!("{} {}", title, requirement);
    let query = web::query_from_brief(&brief);
    let results = match web::search(&query, 6, &web::WebOptions::from_config(&state.config)) {
        Ok(results) => results,
        Err(err) => {
            tool_call(
                state,
                task_id,
                main_execution,
                "main",
                "af.web_search",
                json!({ "query": query }),
                json!({ "preview": format!("公开检索失败：{}", err) }),
            )?;
            return Ok(0);
        }
    };
    tool_call(
        state,
        task_id,
        main_execution,
        "main",
        "af.web_search",
        json!({ "query": query }),
        json!({ "preview": format!("检索到 {} 条公开结果", results.len()) }),
    )?;
    let mut sources: Vec<String> = Vec::new();
    for result in results {
        match web::fetch(&result.url, &web::WebOptions::from_config(&state.config)) {
            Ok(page) => {
                let excerpt = web::excerpt(&page.text, &query, 1200);
                if excerpt.chars().count() < 30 {
                    continue;
                }
                tool_call(
                    state,
                    task_id,
                    main_execution,
                    "main",
                    "af.web_fetch",
                    json!({ "url": result.url }),
                    json!({ "preview": format!("{} · {} chars", page.title, page.text.chars().count()) }),
                )?;
                sources.push(format!(
                    "## {}\n- 来源：{}\n- 抓取时间：{}\n- 正文摘录：\n{}\n",
                    page.title,
                    page.url,
                    now_iso(),
                    excerpt
                ));
            }
            Err(err) => {
                tool_call(
                    state,
                    task_id,
                    main_execution,
                    "main",
                    "af.web_fetch",
                    json!({ "url": result.url }),
                    json!({ "preview": format!("抓取失败：{}；改用检索摘要", err) }),
                )?;
                if !result.snippet.is_empty() {
                    sources.push(format!(
                        "## {}\n- 来源：{}\n- 检索摘要（未抓取正文，不能替代原文核验）：{}\n",
                        result.title, result.url, result.snippet
                    ));
                }
            }
        }
        if sources.len() >= 5 {
            break;
        }
    }
    if sources.is_empty() {
        return Ok(0);
    }
    let markdown = format!(
        "# 公开来源摘要（自动检索）\n\n> 检索时间：{}\n> 说明：以下为公开检索结果与抓取摘录；标注“未抓取正文”的条目仅为检索摘要，不能替代原文核验。\n\n{}\n",
        now_iso(),
        sources.join("\n")
    );
    let owner = task["owner_id"].as_str().unwrap_or("user");
    materials::upload(
        &state.db,
        &state.blobs,
        task_id,
        owner,
        "公开来源摘要.md",
        Some("text/markdown"),
        markdown.as_bytes(),
        None,
    )?;
    assistant_message(
        state,
        task_id,
        main_execution,
        "main",
        &format!(
            "已从公开来源检索到 {} 个页面，整理为“公开来源摘要”并继续分析；未抓取正文的条目已明确标注，关键结论仍需核对原文。",
            sources.len()
        ),
    )?;
    Ok(1)
}

pub fn start_rework_round(state: &AppState, task_id: &str, content: &str) -> Result<()> {
    if material_count(state, task_id)? == 0 {
        state
            .db
            .set_sim_state(task_id, json!({ "phase": "needs_materials" }))?;
        let main_execution = latest_main_execution(state, task_id)?;
        assistant_message(
            state,
            task_id,
            &main_execution,
            "main",
            "当前没有可核验材料，暂时无法按新要求重跑。请先上传材料，上传后我会自动继续，不会生成空报告。",
        )?;
        return Ok(());
    }
    let key = format!("main:{}", task_id);
    if !state.claim(&key) {
        state.db.set_sim_state(
            task_id,
            json!({ "pending_rework": true, "rework_requirement": content }),
        )?;
        return Ok(());
    }
    let main_execution = match latest_main_execution(state, task_id) {
        Ok(id) => id,
        Err(err) => {
            state.release(&key);
            return Err(err);
        }
    };
    let child_roles = current_child_roles(state, task_id);
    let now = now_iso();
    let (plan_version, requirement_version) = state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE tasks SET requirement_version=requirement_version+1, status='ACTIVE', updated_at=? WHERE id=?",
            params![now, task_id],
        )?;
        let requirement_version: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        let old_execs = get_all_json(
            &tx.tx,
            "SELECT id, role FROM executions WHERE task_id=? AND role!='main' AND status NOT IN ('REWORK','STOPPED')",
            params![task_id],
        )?;
        for exec in old_execs {
            let exec_id = exec["id"].as_str().unwrap_or("");
            tx.tx.execute(
                "UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now, exec_id],
            )?;
            tx.audit(
                task_id,
                Some(exec_id),
                Actor::af(),
                "execution.rework_requested",
                json!({ "reason": "user changed requirement", "requirementVersion": requirement_version }),
            )?;
            tx.audit(
                task_id,
                Some(exec_id),
                Actor::af(),
                "execution.released",
                json!({ "reason": "superseded by new requirement" }),
            )?;
        }
        tx.tx.execute(
            "UPDATE findings SET state='STALE' WHERE task_id=? AND state IN ('CONFIRMED','SUGGESTED')",
            params![task_id],
        )?;
        tx.tx.execute(
            "UPDATE execution_results SET review_state='STALE' WHERE task_id=? AND review_state IN ('ACCEPTED','PENDING')",
            params![task_id],
        )?;
        let plan_version: i64 = tx.tx.query_row(
            "SELECT COALESCE(MAX(version),0)+1 FROM plan_versions WHERE task_id=?",
            params![task_id],
            |row| row.get(0),
        )?;
        tx.tx.execute(
            "INSERT INTO plan_versions (id,task_id,version,digest,created_by,created_at) VALUES (?,?,?,?, 'main', ?)",
            params![new_id("plan"), task_id, plan_version, digest_text(&format!("{}:{}", task_id, requirement_version)), now],
        )?;
        let mut child_ids = Vec::new();
        let mut nodes: Vec<(String, String, String, Vec<String>)> = vec![(
            "check-materials".into(),
            "按新需求确认材料与范围".into(),
            "main".into(),
            vec![],
        )];
        for role in &child_roles {
            let node_id = format!("part-{}", role);
            child_ids.push(node_id.clone());
            nodes.push((
                node_id,
                format!("{} 按新需求重新调查", role),
                role.clone(),
                vec!["check-materials".into()],
            ));
        }
        nodes.push((
            "report".into(),
            "汇总结论并生成新版报告".into(),
            "main".into(),
            child_ids.clone(),
        ));
        nodes.push((
            "review".into(),
            "用户复核新版报告".into(),
            "user".into(),
            vec!["report".into()],
        ));
        for (node_id, title, assignee, deps) in nodes {
            let status = if node_id == "check-materials" { "DONE" } else { "PENDING" };
            tx.tx.execute(
                "INSERT INTO plan_nodes
                  (id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at)
                 VALUES (?,?,?,?,?,?,?,?,?,NULL,?)",
                params![
                    new_id("node"),
                    task_id,
                    plan_version,
                    node_id,
                    title,
                    assignee,
                    status,
                    serde_json::to_string(&deps)?,
                    requirement_version,
                    now
                ],
            )?;
        }
        tx.tx.execute(
            "UPDATE tasks SET plan_version=?, updated_at=? WHERE id=?",
            params![plan_version, now, task_id],
        )?;
        tx.audit(
            task_id,
            Some(&main_execution),
            Actor::user("user_manager"),
            "context.committed",
            json!({ "key": "requirement_change", "value": content, "version": requirement_version }),
        )?;
        tx.audit(
            task_id,
            Some(&main_execution),
            Actor::agent(&main_execution, "main"),
            "plan.updated",
            json!({ "version": plan_version, "requirementVersion": requirement_version, "nodes": child_ids }),
        )?;
        tx.audit(
            task_id,
            Some(&main_execution),
            Actor::af(),
            "execution.rework_requested",
            json!({ "requirementVersion": requirement_version, "requirement": content }),
        )?;
        Ok((plan_version, requirement_version))
    })?;
    state.db.set_sim_state(
        task_id,
        json!({
            "phase": "rework",
            "planVersion": plan_version,
            "requirementVersion": requirement_version,
            "child_roles": child_roles,
            "rework_requirement": content,
        }),
    )?;
    assistant_message(
        state,
        task_id,
        &main_execution,
        "main",
        &format!(
            "已收到新的修改要求（requirement v{}）。上一轮的子结果和报告已标记为过期；正在按新要求重新执行 {} 个专业 Agent，完成后会生成新版报告。",
            requirement_version,
            child_roles.len()
        ),
    )?;
    let child_state = state.clone();
    let task = task_id.to_string();
    let main = main_execution.clone();
    let roles = child_roles.clone();
    tokio::task::spawn_blocking(move || {
        let outcome = run_rework_round(&child_state, &task, &main, &roles);
        if let Err(err) = outcome {
            tracing::error!(error = %err, task_id = %task, "rework simulation failed");
            let _ = child_state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET status='FAILED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                    params![now_iso(), main],
                )?;
                tx.audit(
                    &task,
                    Some(&main),
                    Actor::af(),
                    "execution.failed",
                    json!({ "reason": err.to_string() }),
                )?;
                tx.tx.execute(
                    "UPDATE tasks SET status='NEEDS_ATTENTION', updated_at=? WHERE id=?",
                    params![now_iso(), task],
                )?;
                Ok(())
            });
        }
        child_state.release(&format!("main:{}", task));
        let sim = child_state
            .db
            .sim_state(&task)
            .unwrap_or_else(|_| json!({}));
        if sim.get("phase").and_then(Value::as_str) == Some("rework_pending") {
            if let Some(requirement) = sim
                .get("rework_requirement")
                .and_then(Value::as_str)
                .map(ToString::to_string)
            {
                if let Err(err) = start_rework_round(&child_state, &task, &requirement) {
                    tracing::error!(error = %err, task_id = %task, "failed to chain pending rework");
                }
            }
        }
    });
    Ok(())
}

fn run_rework_round(
    state: &AppState,
    task_id: &str,
    main_execution: &str,
    child_roles: &[String],
) -> Result<()> {
    set_execution(state, main_execution, "ACTIVE", "RUNNING", "PRESENT")?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(main_execution),
            Actor::af(),
            "execution.started",
            json!({ "role": "main", "round": "rework" }),
        )?;
        tx.audit(
            task_id,
            Some(main_execution),
            Actor::agent(main_execution, "main"),
            "execution.running",
            json!({ "round": "rework" }),
        )?;
        Ok(())
    })?;
    progress(
        state,
        task_id,
        main_execution,
        "main",
        "按新需求重新拆解",
        10,
    )?;
    update_plan_node(
        state,
        task_id,
        "check-materials",
        "DONE",
        Some(main_execution),
    )?;
    progress(
        state,
        task_id,
        main_execution,
        "main",
        "重新委派专业 Agent",
        20,
    )?;
    let mut children: Vec<(String, String)> = Vec::new();
    for role in child_roles {
        let old: Option<(String, i64)> = state.db.read(|c| {
            c.query_row(
                "SELECT id, generation FROM executions WHERE task_id=? AND role=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![task_id, role],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
        })?;
        let node_id = format!("part-{}", role);
        let exec_id = create_child_execution(
            state,
            task_id,
            role,
            &node_id,
            "按用户的新要求重新完成专业调查",
        )?;
        if let Some((old_id, generation)) = old {
            state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET generation=?, predecessor_execution_id=? WHERE id=?",
                    params![generation + 1, old_id, exec_id],
                )?;
                Ok(())
            })?;
        }
        children.push((role.clone(), exec_id));
    }
    state.db.set_sim_state(
        task_id,
        json!({
            "phase": "rework",
            "child_roles": child_roles,
            "children": children.iter().map(|(r, e)| (r.clone(), json!(e))).collect::<serde_json::Map<String, Value>>(),
        }),
    )?;
    assistant_message(
        state,
        task_id,
        main_execution,
        "main",
        &format!(
            "已按新要求重新委派：{}。上一轮执行保留为历史，新一轮结果验收后生成新版报告。",
            children
                .iter()
                .map(|(r, e)| format!("{}（{}）", r, e))
                .collect::<Vec<_>>()
                .join("、")
        ),
    )?;
    for (role, exec_id) in &children {
        let child_state = state.clone();
        let task = task_id.to_string();
        let exec = exec_id.clone();
        let role = role.clone();
        tokio::task::spawn_blocking(move || run_child(child_state, task, exec, role));
    }
    let expected = children.len();
    let mut accepted = 0usize;
    for _ in 0..36_000 {
        if task_status(state, task_id)? == "STOPPED" {
            return Ok(());
        }
        accepted += review_pending_results(state, task_id)?;
        if accepted >= expected {
            break;
        }
        let failed: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM executions WHERE task_id=? AND role!='main' AND status IN ('FAILED','UNKNOWN','STOPPED')",
                params![task_id],
                |row| row.get(0),
            )
        })?;
        if accepted as i64 + failed >= expected as i64 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    if task_status(state, task_id)? == "STOPPED" {
        return Ok(());
    }
    if accepted < expected {
        state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET status='NEEDS_ATTENTION', updated_at=? WHERE id=?",
                params![now_iso(), task_id],
            )?;
            tx.audit(
                task_id,
                Some(main_execution),
                Actor::af(),
                "task.needs_attention",
                json!({ "reason": "返工子执行失败或未提交结果", "accepted": accepted, "expected": expected }),
            )?;
            Ok(())
        })?;
        set_execution(state, main_execution, "ACTIVE", "IDLE", "PRESENT")?;
        return Ok(());
    }
    let pending = state.db.sim_state(task_id)?;
    if pending
        .get("pending_rework")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        set_execution(state, main_execution, "ACTIVE", "IDLE", "PRESENT")?;
        state
            .db
            .set_sim_state(task_id, json!({ "phase": "rework_pending" }))?;
        return Ok(());
    }
    progress(
        state,
        task_id,
        main_execution,
        "main",
        "重新核对并生成新版报告",
        75,
    )?;
    set_execution(state, main_execution, "ACTIVE", "RUNNING", "PRESENT")?;
    main_findings(state, task_id, main_execution)?;
    let (version_id, _digest, version, missing_sections, _sections) =
        render_and_store_report(state, task_id, main_execution)?;
    update_plan_node(state, task_id, "report", "DONE", Some(main_execution))?;
    assistant_message(
        state,
        task_id,
        main_execution,
        "main",
        &format!(
            "已按新要求重新执行并生成新版报告（v{}）。{}",
            version,
            if missing_sections.is_empty() {
                "".to_string()
            } else {
                format!("待补充章节：{}。", missing_sections.join("、"))
            }
        ),
    )?;
    let approval_required = state
        .scenario
        .approval_required
        .iter()
        .any(|t| t == "af.archive_report");
    if approval_required {
        let request_id = new_id("req");
        let action_id = new_id("act");
        let action_hash = digest_text(&format!("{}:{}", task_id, version_id));
        state.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO human_requests
                  (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
                 VALUES (?,?,?,1,'approval','PENDING','归档新版报告','新版报告已生成，是否批准归档？','[]',?,?, '9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
                params![
                    request_id,
                    task_id,
                    main_execution,
                    action_id,
                    action_hash,
                    serde_json::to_string(&json!({ "reportVersionId": version_id, "actionHash": action_hash }))?,
                    now_iso()
                ],
            )?;
            tx.tx.execute(
                "UPDATE executions SET run_state='WAITING_APPROVAL', updated_at=? WHERE id=?",
                params![now_iso(), main_execution],
            )?;
            tx.audit(
                task_id,
                Some(main_execution),
                Actor::agent(main_execution, "main"),
                "action.prepared",
                json!({ "actionId": action_id, "requestId": request_id, "reportVersionId": version_id, "actionHash": action_hash }),
            )?;
            tx.audit(
                task_id,
                Some(main_execution),
                Actor::agent(main_execution, "main"),
                "request.created",
                json!({ "requestId": request_id, "kind": "approval", "title": "归档新版报告" }),
            )?;
            Ok(())
        })?;
        let answer = wait_for_answer(state, task_id, &request_id)?;
        if answer.is_none() {
            return Ok(());
        }
        let request = answer.unwrap();
        if request["status"].as_str() == Some("ANSWERED") {
            assistant_message(
                state,
                task_id,
                main_execution,
                "main",
                "审批通过，AF 已归档新版报告。",
            )?;
        } else {
            assistant_message(
                state,
                task_id,
                main_execution,
                "main",
                "新版报告归档未获批准；报告已保留在工作区。",
            )?;
        }
        update_plan_node(state, task_id, "review", "DONE", Some(main_execution))?;
    }
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET status='ACTIVE', run_state='IDLE', cleanup_state='PRESENT', updated_at=? WHERE id=?",
            params![now_iso(), main_execution],
        )?;
        tx.audit(
            task_id,
            Some(main_execution),
            Actor::agent(main_execution, "main"),
            "execution.idle",
            json!({ "phase": "report_ready", "round": "rework" }),
        )?;
        Ok(())
    })?;
    state.db.set_sim_state(
        task_id,
        json!({ "phase": "reported", "reportVersionId": version_id }),
    )?;
    Ok(())
}

fn run_main(state: AppState, task_id: String, main_execution: String) {
    let key = format!("main:{}", task_id);
    if !state.claim(&key) {
        return;
    }
    let outcome = run_main_inner(&state, &task_id, &main_execution);
    if let Err(err) = outcome {
        tracing::error!(error = %err, task_id, "main simulation failed");
        let _ = state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET status='FAILED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                params![now_iso(), main_execution],
            )?;
            tx.audit(
                &task_id,
                Some(&main_execution),
                Actor::af(),
                "execution.failed",
                json!({ "reason": err.to_string() }),
            )?;
            tx.tx.execute(
                "UPDATE tasks SET status='NEEDS_ATTENTION', updated_at=? WHERE id=?",
                params![now_iso(), task_id],
            )?;
            Ok(())
        });
    }
    state.release(&key);
    let sim = state.db.sim_state(&task_id).unwrap_or_else(|_| json!({}));
    if sim.get("phase").and_then(Value::as_str) == Some("rework_pending") {
        if let Some(requirement) = sim
            .get("rework_requirement")
            .and_then(Value::as_str)
            .map(ToString::to_string)
        {
            if let Err(err) = start_rework_round(&state, &task_id, &requirement) {
                tracing::error!(error = %err, task_id, "failed to start pending rework");
            }
        }
    }
}

fn run_main_inner(state: &AppState, task_id: &str, main_execution: &str) -> Result<()> {
    // Give the UI a short grace period to deliver the requirement message that
    // follows the scope checkpoint. Without it, a very fast simulated run can
    // finish the report before the user's message arrives, which would
    // immediately supersede the freshly rendered report.
    for _ in 0..30 {
        let user_messages: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM messages WHERE task_id=? AND sender='user'",
                params![task_id],
                |row| row.get(0),
            )
        })?;
        if user_messages > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    set_execution(state, main_execution, "ACTIVE", "RUNNING", "PRESENT")?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(main_execution),
            Actor::af(),
            "execution.started",
            json!({ "role": "main" }),
        )?;
        tx.audit(
            task_id,
            Some(main_execution),
            Actor::agent(main_execution, "main"),
            "execution.running",
            json!({}),
        )?;
        Ok(())
    })?;
    if material_count(state, task_id)? == 0 {
        let public_allowed = wants_public_search(state, task_id);
        if public_allowed {
            let added = perform_public_research(state, task_id, main_execution)?;
            if added > 0 {
                // The fetched public sources are stored as a material; continue
                // with the normal plan and professional agents.
            } else {
                set_execution(state, main_execution, "ACTIVE", "IDLE", "PRESENT")?;
                state
                    .db
                    .set_sim_state(task_id, json!({ "phase": "needs_sources" }))?;
                state.db.write(|tx| {
                    tx.tx.execute(
                        "UPDATE executions SET progress=?, updated_at=? WHERE id=?",
                        params![
                            serde_json::to_string(&json!({
                                "label": "公开检索未取得可用结果",
                                "percent": 0,
                                "at": now_iso(),
                                "source": "agent"
                            }))?,
                            now_iso(),
                            main_execution
                        ],
                    )?;
                    tx.audit(
                        task_id,
                        Some(main_execution),
                        Actor::af(),
                        "execution.idle",
                        json!({ "phase": "needs_sources", "reason": "public search returned no usable source" }),
                    )?;
                    Ok(())
                })?;
                assistant_message(
                    state,
                    task_id,
                    main_execution,
                    "main",
                    "我已尝试公开检索，但没有取得可用的正文或摘要。请给我一个具体官网链接或更精确的关键词，我会继续抓取；也可以上传材料。不会用空数据编造结论。",
                )?;
                return Ok(());
            }
        } else {
            // Never turn "no materials" into an empty report. Ask for evidence
            // first and wait; a report is only rendered after at least one
            // material or public source has been supplied.
            set_execution(state, main_execution, "ACTIVE", "IDLE", "PRESENT")?;
            state
                .db
                .set_sim_state(task_id, json!({ "phase": "needs_materials" }))?;
            state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE executions SET progress=?, updated_at=? WHERE id=?",
                    params![
                        serde_json::to_string(&json!({
                            "label": "等待可核验材料或公开来源",
                            "percent": 0,
                            "at": now_iso(),
                            "source": "agent"
                        }))?,
                        now_iso(),
                        main_execution
                    ],
                )?;
                tx.audit(
                    task_id,
                    Some(main_execution),
                    Actor::af(),
                    "execution.idle",
                    json!({ "phase": "needs_materials", "reason": "no materials uploaded" }),
                )?;
                Ok(())
            })?;
            assistant_message(
                state,
                task_id,
                main_execution,
                "main",
                "当前任务还没有可核验的材料，我不会先生成空报告。你可以上传行业报告、年报、授信申请或财务摘要；也可以直接授权我从官网和公开来源检索，我会先抓取公开资料再分析。",
            )?;
            return Ok(());
        }
    }
    progress(
        state,
        task_id,
        main_execution,
        "main",
        "读取材料并确认报告范围",
        5,
    )?;
    tool_call(
        state,
        task_id,
        main_execution,
        "main",
        "af.material_list",
        json!({}),
        json!({ "preview": "材料清单已读取" }),
    )?;
    tool_call(
        state,
        task_id,
        main_execution,
        "main",
        "af.context_read",
        json!({}),
        json!({ "preview": "共享事实与已验收结果已读取" }),
    )?;

    let sim = state.db.sim_state(task_id)?;
    let child_roles: Vec<String> = {
        let requested = sim.get("child_roles").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        });
        requested.unwrap_or_else(|| {
            let enabled = state.settings.enabled_roles();
            let mut roles: Vec<String> = enabled.into_iter().filter(|r| r != "main").collect();
            // Keep the demo focused on at most four professional parts.
            roles.truncate(4);
            roles
        })
    };
    ensure_plan(state, task_id, &child_roles)?;
    update_plan_node(
        state,
        task_id,
        "check-materials",
        "DONE",
        Some(main_execution),
    )?;
    progress(state, task_id, main_execution, "main", "委派专业 Agent", 20)?;

    let mut children: Vec<(String, String)> = Vec::new();
    for role in &child_roles {
        let node_id = format!("part-{}", role);
        let exec_id =
            create_child_execution(state, task_id, role, &node_id, "按场景分工完成专业调查")?;
        children.push((role.clone(), exec_id));
    }
    state.db.set_sim_state(
        task_id,
        json!({
            "phase": "delegated",
            "child_roles": child_roles,
            "children": children.iter().map(|(r, e)| (r.clone(), json!(e))).collect::<serde_json::Map<String, Value>>(),
        }),
    )?;
    let child_desc = children
        .iter()
        .map(|(r, e)| format!("{}（{}）", r, e))
        .collect::<Vec<_>>()
        .join("、");
    assistant_message(
        state,
        task_id,
        main_execution,
        "main",
        &format!(
            "已确认报告范围并生成任务图。已并行委派：{}。子 Agent 在后台执行，期间您可以继续追问或补充要求。",
            child_desc
        ),
    )?;
    for (role, exec_id) in &children {
        let child_state = state.clone();
        let task = task_id.to_string();
        let exec = exec_id.clone();
        let role = role.clone();
        tokio::task::spawn_blocking(move || run_child(child_state, task, exec, role));
    }

    let expected = children.len();
    let mut accepted = 0usize;
    for _ in 0..36_000 {
        if task_status(state, task_id)? == "STOPPED" {
            return Ok(());
        }
        let reviewed = review_pending_results(state, task_id)?;
        accepted += reviewed;
        let sim = state.db.sim_state(task_id)?;
        let follow_up = sim
            .get("follow_up")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if follow_up && accepted > 0 && accepted < expected {
            // The requirement change is already recorded for the report/financial part.
        }
        if accepted >= expected {
            break;
        }
        let failed: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM executions WHERE task_id=? AND role!='main' AND status IN ('FAILED','UNKNOWN','STOPPED')",
                params![task_id],
                |row| row.get(0),
            )
        })?;
        if accepted as i64 + failed >= expected as i64 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    if task_status(state, task_id)? == "STOPPED" {
        return Ok(());
    }
    if accepted < expected {
        state.db.write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET status='NEEDS_ATTENTION', updated_at=? WHERE id=?",
                params![now_iso(), task_id],
            )?;
            tx.audit(
                task_id,
                Some(main_execution),
                Actor::af(),
                "task.needs_attention",
                json!({ "reason": "子执行失败或未提交结果，主 Agent 需要处理", "accepted": accepted, "expected": expected }),
            )?;
            Ok(())
        })?;
        set_execution(state, main_execution, "ACTIVE", "IDLE", "PRESENT")?;
        return Ok(());
    }
    let pending = state.db.sim_state(task_id)?;
    if pending
        .get("pending_rework")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        set_execution(state, main_execution, "ACTIVE", "IDLE", "PRESENT")?;
        state
            .db
            .set_sim_state(task_id, json!({ "phase": "rework_pending" }))?;
        return Ok(());
    }
    progress(
        state,
        task_id,
        main_execution,
        "main",
        "交叉核对并生成报告",
        75,
    )?;
    set_execution(state, main_execution, "ACTIVE", "RUNNING", "PRESENT")?;
    main_findings(state, task_id, main_execution)?;
    let (version_id, _digest, version, missing_sections, _sections) =
        render_and_store_report(state, task_id, main_execution)?;
    update_plan_node(state, task_id, "report", "DONE", Some(main_execution))?;
    assistant_message(
        state,
        task_id,
        main_execution,
        "main",
        &format!(
            "报告初稿已生成（v{}）。已按模板输出章节，关键数字均带 findingId 与材料位置。{}",
            version,
            if missing_sections.is_empty() {
                "".to_string()
            } else {
                format!("待补充章节：{}。", missing_sections.join("、"))
            }
        ),
    )?;

    let approval_required = state
        .scenario
        .approval_required
        .iter()
        .any(|t| t == "af.archive_report");
    if approval_required {
        let request_id = new_id("req");
        let action_id = new_id("act");
        let action_hash = digest_text(&format!("{}:{}", task_id, version_id));
        state.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO human_requests
                  (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
                 VALUES (?,?,?,1,'approval','PENDING','归档报告','报告已生成，是否批准归档？','[]',?,?, '9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
                params![
                    request_id,
                    task_id,
                    main_execution,
                    action_id,
                    action_hash,
                    serde_json::to_string(&json!({ "reportVersionId": version_id, "actionHash": action_hash }))?,
                    now_iso()
                ],
            )?;
            tx.tx.execute(
                "UPDATE executions SET run_state='WAITING_APPROVAL', updated_at=? WHERE id=?",
                params![now_iso(), main_execution],
            )?;
            tx.audit(
                task_id,
                Some(main_execution),
                Actor::agent(main_execution, "main"),
                "action.prepared",
                json!({ "actionId": action_id, "requestId": request_id, "reportVersionId": version_id, "actionHash": action_hash }),
            )?;
            tx.audit(
                task_id,
                Some(main_execution),
                Actor::agent(main_execution, "main"),
                "request.created",
                json!({ "requestId": request_id, "kind": "approval", "title": "归档报告" }),
            )?;
            Ok(())
        })?;
        let answer = wait_for_answer(state, task_id, &request_id)?;
        if answer.is_none() {
            return Ok(());
        }
        let request = answer.unwrap();
        if request["status"].as_str() == Some("ANSWERED") {
            assistant_message(
                state,
                task_id,
                main_execution,
                "main",
                "审批通过，AF 已归档报告。归档只执行了一次；如后续修改报告，需要重新渲染并重新审批。",
            )?;
        } else {
            assistant_message(
                state,
                task_id,
                main_execution,
                "main",
                "归档请求未获批准；报告初稿已保留在工作区，可继续修改后重新申请。",
            )?;
        }
        update_plan_node(state, task_id, "review", "DONE", Some(main_execution))?;
    }

    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET status='ACTIVE', run_state='IDLE', cleanup_state='PRESENT', updated_at=? WHERE id=?",
            params![now_iso(), main_execution],
        )?;
        tx.audit(
            task_id,
            Some(main_execution),
            Actor::agent(main_execution, "main"),
            "execution.idle",
            json!({ "phase": "report_ready" }),
        )?;
        Ok(())
    })?;
    state.db.set_sim_state(
        task_id,
        json!({ "phase": "reported", "reportVersionId": version_id }),
    )?;
    Ok(())
}

/* ------------------------------------------------------------------ *
 * Public entry points used by the API
 * ------------------------------------------------------------------ */

pub fn start_main_if_needed(state: &AppState, task_id: &str) -> Result<bool> {
    if crate::real::is_real(state) {
        crate::real::start_main(state, task_id, None)?;
        return Ok(true);
    }
    let task = state
        .db
        .get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))?;
    let status = task["status"].as_str().unwrap_or("");
    if matches!(status, "STOPPED" | "STOPPING") {
        return Ok(false);
    }
    let sim = state.db.sim_state(task_id)?;
    if sim
        .get("phase")
        .and_then(Value::as_str)
        .is_some_and(|p| p != "new")
    {
        return Ok(false);
    }
    let pending_checkpoint: i64 = state.db.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.checkpointId') IS NOT NULL",
            params![task_id],
            |row| row.get(0),
        )
    })?;
    if pending_checkpoint > 0 {
        return Ok(false);
    }
    if state.is_running(&format!("main:{}", task_id)) {
        return Ok(false);
    }
    let main_execution = latest_main_execution(state, task_id)?;
    state.db.write(|tx| {
        tx.audit(
            task_id,
            Some(&main_execution),
            Actor::af(),
            "execution.recovered",
            json!({ "reason": "scope confirmed; starting main agent" }),
        )?;
        Ok(())
    })?;
    let child_state = state.clone();
    let task = task_id.to_string();
    let main = main_execution.clone();
    tokio::task::spawn_blocking(move || run_main(child_state, task, main));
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
    let sim = state.db.sim_state(task_id)?;
    let phase = sim.get("phase").and_then(Value::as_str).unwrap_or("new");
    let main_execution = latest_main_execution(state, task_id)?;
    if crate::real::is_real(state) {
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
        let checkpoint_count: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND json_extract(meta,'$.checkpointId') IS NOT NULL",
                params![task_id],
                |row| row.get(0),
            )
        })?;
        if checkpoint_count == 0 && !state.scenario.checkpoints.is_empty() {
            create_scope_checkpoint(state, task_id, &main_execution, Some(content))?;
            return Ok(());
        }
        return crate::real::handle_user_message(state, task_id, content, target_role);
    }
    if phase == "needs_materials" {
        if material_count(state, task_id)? > 0 || wants_public_search(state, task_id) {
            state.db.set_sim_state(task_id, json!({ "phase": "new" }))?;
            start_main_if_needed(state, task_id)?;
        } else {
            assistant_message(
                state,
                task_id,
                &main_execution,
                "main",
                "当前还没有可核验材料。你可以上传材料，也可以直接说“从官网/公开来源搜索”，我会先抓取公开资料再分析；不会用空数据编造结论。",
            )?;
        }
        return Ok(());
    }
    if phase == "needs_sources" {
        if material_count(state, task_id)? > 0 || wants_public_search(state, task_id) {
            state.db.set_sim_state(task_id, json!({ "phase": "new" }))?;
            start_main_if_needed(state, task_id)?;
        } else {
            assistant_message(
                state,
                task_id,
                &main_execution,
                "main",
                "公开检索仍未取得可用正文。请给我一个具体官网链接或更精确的关键词；也可以上传材料。",
            )?;
        }
        return Ok(());
    }
    if phase == "new" {
        let pending_checkpoint: i64 = state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.checkpointId') IS NOT NULL",
                params![task_id],
                |row| row.get(0),
            )
        })?;
        if pending_checkpoint == 0 {
            if state.scenario.checkpoints.is_empty() {
                start_main_if_needed(state, task_id)?;
            } else {
                create_scope_checkpoint(state, task_id, &main_execution, Some(content))?;
            }
        }
        return Ok(());
    }
    if content.contains("同比") || content.contains("去年同期") || content.contains("2023") {
        if phase == "delegated" {
            state.db.write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET requirement_version=requirement_version+1, updated_at=? WHERE id=?",
                    params![now_iso(), task_id],
                )?;
                tx.audit(
                    task_id,
                    Some(&main_execution),
                    Actor::user(&task["owner_id"].as_str().unwrap_or("user")),
                    "message.user",
                    json!({ "intent": "add_year_over_year_comparison" }),
                )?;
                tx.audit(
                    task_id,
                    Some(&main_execution),
                    Actor::agent(&main_execution, "main"),
                    "context.committed",
                    json!({ "key": "financial_comparison", "value": "include 2023 comparison" }),
                )?;
                Ok(())
            })?;
            state
                .db
                .set_sim_state(task_id, json!({ "follow_up": true }))?;
            assistant_message(
                state,
                task_id,
                &main_execution,
                "main",
                "已把“增加去年同期对比”的要求转给财务子 Agent，财务结果与报告会包含 2023 年数据；子 Agent 已验收的结果不会重跑。",
            )?;
            return Ok(());
        }
    }
    if phase == "delegated" {
        state.db.set_sim_state(
            task_id,
            json!({ "pending_rework": true, "rework_requirement": content }),
        )?;
        assistant_message(
            state,
            task_id,
            &main_execution,
            "main",
            "已记录你的新要求。当前这一轮执行会保留为历史，完成后不会直接定稿，而是按新要求重新执行专业 Agent 并生成新版报告。",
        )?;
        return Ok(());
    }
    if phase == "rework" {
        state.db.set_sim_state(
            task_id,
            json!({ "pending_rework": true, "rework_requirement": content }),
        )?;
        assistant_message(
            state,
            task_id,
            &main_execution,
            "main",
            "已记录新的补充要求；当前返工轮完成后会按最新要求继续重跑，旧结果不会直接定稿。",
        )?;
        return Ok(());
    }
    if phase == "reported" || phase == "delivered" || status == "DELIVERED" || status == "REVIEWING"
    {
        let evidence_question =
            (content.contains("依据") || content.contains("来源") || content.contains("追溯"))
                && content.chars().count() <= 80;
        if evidence_question {
            let findings = state.db.read(|c| {
                get_all_json(
                    c,
                    "SELECT * FROM findings WHERE task_id=? AND (key LIKE 'risk-%' OR title LIKE '%风险%') ORDER BY created_at",
                    params![task_id],
                )
            })?;
            if findings.is_empty() {
                assistant_message(
                    state,
                    task_id,
                    &main_execution,
                    "main",
                    "当前没有已确认的风险结论。",
                )?;
                return Ok(());
            }
            let mut lines = Vec::new();
            for finding in findings {
                let evidence_ids: Vec<String> = finding["evidence_refs"]
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                let mut source_lines = Vec::new();
                for id in evidence_ids {
                    if let Some(ev) = state.db.read(|c| {
                        get_json(
                            c,
                            "SELECT e.*, av.name AS material_name FROM evidence e
                               LEFT JOIN artifact_versions av ON av.id=e.material_version_id
                              WHERE e.id=?",
                            params![id],
                        )
                    })? {
                        let locator = ev["locator"]
                            .as_str()
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .unwrap_or_else(|| json!({}));
                        source_lines.push(format!(
                            "{} 第 {} 行：“{}…”",
                            ev["material_name"].as_str().unwrap_or("材料"),
                            locator.get("line").and_then(Value::as_i64).unwrap_or(0),
                            ev["quote"]
                                .as_str()
                                .unwrap_or("")
                                .chars()
                                .take(80)
                                .collect::<String>()
                        ));
                    }
                }
                lines.push(format!(
                    "【{}】{}\n来源：{}",
                    finding["title"].as_str().unwrap_or(""),
                    finding["statement"].as_str().unwrap_or(""),
                    if source_lines.is_empty() {
                        "（见证据附录）".to_string()
                    } else {
                        source_lines.join("；")
                    }
                ));
            }
            assistant_message(state, task_id, &main_execution, "main", &lines.join("\n\n"))?;
            return Ok(());
        }
        if material_count(state, task_id)? == 0 {
            state
                .db
                .set_sim_state(task_id, json!({ "phase": "needs_materials" }))?;
            assistant_message(
                state,
                task_id,
                &main_execution,
                "main",
                "当前没有可核验材料，无法按新要求重跑。请先上传材料，上传后我会自动继续，不会生成空报告。",
            )?;
        } else {
            start_rework_round(state, task_id, content)?;
        }
    }
    Ok(())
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
    if crate::real::is_real(state) {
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
        if meta.get("checkpointId").is_some() {
            crate::real::on_checkpoint_answer(state, task_id)?;
        }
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
    if meta.get("checkpointId").is_some() {
        state
            .db
            .set_sim_state(task_id, json!({ "checkpointAnswered": true }))?;
        start_main_if_needed(state, task_id)?;
    }
    Ok(())
}

pub fn start_child_if_needed(state: &AppState, task_id: &str, role: &str, execution_id: &str) {
    let key = format!("child:{}", execution_id);
    if !state.claim(&key) {
        return;
    }
    let child_state = state.clone();
    let task = task_id.to_string();
    let exec = execution_id.to_string();
    let role = role.to_string();
    tokio::task::spawn_blocking(move || run_child(child_state, task, exec, role));
}

pub fn create_scope_checkpoint(
    state: &AppState,
    task_id: &str,
    main_execution: &str,
    requirement: Option<&str>,
) -> Result<()> {
    let Some(checkpoint) = state.scenario.checkpoints.first() else {
        return Ok(());
    };
    let task = state
        .db
        .get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))?;
    let title = task["title"].as_str().unwrap_or("本次任务");
    let requirement = requirement
        .map(ToString::to_string)
        .or_else(|| latest_user_message(state, task_id))
        .or_else(|| {
            let goal = task["goal"].as_str().unwrap_or("");
            if goal.is_empty() || goal.contains("用户将在对话中说明任务需求") {
                None
            } else {
                Some(goal.to_string())
            }
        });
    let requirement_line = requirement
        .as_deref()
        .map(|value| format!("\n- 需求：{}", value.chars().take(300).collect::<String>()))
        .unwrap_or_default();
    let body = format!(
        "请确认本次信贷调查的范围：\n- 任务：{}{}\n请确认标的/行业、基期、授信诉求（如有）和分析重点；材料可以在确认后继续补充。\n是否按此范围生成报告初稿？如不确认，请在下方补充调整。",
        title, requirement_line
    );
    let id = create_request(
        state,
        task_id,
        main_execution,
        "question",
        &checkpoint.title,
        &body,
        checkpoint.options.clone(),
        json!({ "checkpointId": checkpoint.id, "factKey": checkpoint.fact_key, "required": checkpoint.required }),
        "9999-12-31T23:59:59.999Z",
        "main",
    )?;
    let _ = id;
    Ok(())
}

pub fn resume_if_materials_ready(state: &AppState, task_id: &str) -> Result<()> {
    let sim = state.db.sim_state(task_id)?;
    if sim.get("phase").and_then(Value::as_str) != Some("needs_materials") {
        return Ok(());
    }
    if material_count(state, task_id)? == 0 {
        return Ok(());
    }
    if state.is_running(&format!("main:{}", task_id)) {
        return Ok(());
    }
    state.db.set_sim_state(task_id, json!({ "phase": "new" }))?;
    start_main_if_needed(state, task_id)?;
    Ok(())
}

pub fn mark_stopped(state: &AppState, task_id: &str) -> Result<Vec<String>> {
    if crate::real::is_real(state) {
        crate::real::stop_task(state, task_id);
    }
    let now = now_iso();
    let execs = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id, role, status FROM executions WHERE task_id=? AND status NOT IN ('ACCEPTED','STOPPED','FAILED')",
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
        tx.audit(task_id, None, Actor::af(), "task.stopped", json!({ "stoppedExecutions": stopped }))?;
        Ok(())
    })?;
    Ok(stopped)
}

pub fn confirm_report(
    state: &AppState,
    task_id: &str,
    user_id: &str,
    version_id: &str,
) -> Result<()> {
    state.db.write(|tx| {
        let task_status: String = tx
            .tx
            .query_row("SELECT status FROM tasks WHERE id=?", params![task_id], |row| row.get(0))?;
        if matches!(task_status.as_str(), "STOPPED" | "STOPPING") {
            return Err(anyhow!("task is stopped"));
        }
        let review = crate::snapshot::report_review_state(&tx.tx, task_id)?
            .ok_or_else(|| anyhow!("report not found"))?;
        if review["versionId"].as_str() != Some(version_id) {
            return Err(anyhow!("报告版本已更新，请刷新后复核最新版本"));
        }
        if review["state"].as_str() == Some("superseded") {
            return Err(anyhow!("已收到新的意见，请等待新版本报告生成后再复核"));
        }
        if review["state"].as_str() == Some("confirmed") {
            return Ok(());
        }
        let report = get_json(
            &tx.tx,
            "SELECT * FROM artifact_versions WHERE id=? AND task_id=?",
            params![version_id, task_id],
        )?
        .ok_or_else(|| anyhow!("report version not found"))?;
        tx.tx.execute(
            "UPDATE tasks SET status='DELIVERED', updated_at=? WHERE id=?",
            params![now_iso(), task_id],
        )?;
        tx.tx.execute(
            "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND node_id='review'",
            params![now_iso(), task_id],
        )?;
        tx.audit(
            task_id,
            None,
            Actor::user(user_id),
            "report.confirmed",
            json!({
                "reportVersionId": version_id,
                "digest": report["blob_digest"],
                "version": report["version"],
                "confirmedBy": user_id,
                "confirmedAt": now_iso(),
            }),
        )?;
        Ok(())
    })?;
    state
        .db
        .set_sim_state(task_id, json!({ "phase": "delivered" }))?;
    Ok(())
}

pub fn archive_approved(
    state: &AppState,
    task_id: &str,
    request: &Value,
    user_id: &str,
) -> Result<()> {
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
        let manifest_digest = digest_text(&format!("{}:{}:{}", task_id, report_version_id, request_id));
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

pub fn sample_materials(state: &AppState, task_id: &str, user_id: &str) -> Result<Value> {
    let task = state
        .db
        .get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))?;
    let snapshot_rel = task["scenario_snapshot_id"]
        .as_str()
        .map(|id| format!("snapshots/{}", id))
        .unwrap_or_default();
    let mut dir = state
        .task_fs
        .snapshot_dir(task_id, &snapshot_rel)
        .join("samples");
    if !dir.exists() {
        // Dev/demo compatibility: bundled sample materials are fixture data and
        // stay in the deployment's legacy scenario directory.
        dir = state.scenario.root.join("samples");
    }
    if !dir.exists() {
        return Err(anyhow!("scenario has no bundled samples"));
    }
    let mut entries: Vec<_> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    let mut uploaded = Vec::new();
    for entry in entries {
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let bytes = std::fs::read(entry.path())?;
        let mime = guess_mime(&name);
        let material = crate::materials::upload(
            &state.db,
            &state.blobs,
            task_id,
            user_id,
            &name,
            Some(mime),
            &bytes,
            Some(&format!("sample:{}", name)),
        )?;
        uploaded.push(json!({ "name": name, "materialVersionId": material["materialVersionId"] }));
    }
    Ok(json!({ "uploaded": uploaded }))
}

pub fn spawn_rework(
    state: &AppState,
    task_id: &str,
    role: &str,
    predecessor: &str,
) -> Result<String> {
    let node_id = format!("part-{}", role);
    let exec =
        create_child_execution(state, task_id, role, &node_id, "按返工意见重新执行专业调查")?;
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET predecessor_execution_id=?, generation=2 WHERE id=?",
            params![predecessor, exec],
        )?;
        Ok(())
    })?;
    start_child_if_needed(state, task_id, role, &exec);
    Ok(exec)
}

pub fn recover_main(state: &AppState, task_id: &str, user_id: &str) -> Result<()> {
    if crate::real::is_real(state) {
        let status = task_status(state, task_id)?;
        if status == "STOPPED" {
            return Err(anyhow!("stopped tasks cannot be recovered"));
        }
        state.db.write(|tx| {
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
        return crate::real::start_main(state, task_id, None);
    }
    let main_execution = latest_main_execution(state, task_id)?;
    let status = task_status(state, task_id)?;
    if status == "STOPPED" {
        return Err(anyhow!("stopped tasks cannot be recovered"));
    }
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE executions SET status='ACTIVE', run_state='IDLE', cleanup_state='PRESENT', updated_at=? WHERE id=?",
            params![now_iso(), main_execution],
        )?;
        tx.tx.execute(
            "UPDATE tasks SET status='ACTIVE', updated_at=? WHERE id=?",
            params![now_iso(), task_id],
        )?;
        tx.audit(
            task_id,
            Some(&main_execution),
            Actor::user(user_id),
            "task.recovered",
            json!({ "reason": "authorized recovery by user" }),
        )?;
        Ok(())
    })?;
    start_main_if_needed(state, task_id)?;
    Ok(())
}
