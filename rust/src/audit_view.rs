//! Business audit projections. A selected edition fixes one cutoff for every
//! list and detail query; histories are paged in SQL, never sent in overview.
use crate::config::UserConfig;
use crate::db::{get_all_json, get_json, Db};
use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn parsed(v: &Value) -> Value {
    v.as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| v.clone())
}
fn list(v: &Value) -> Vec<Value> {
    parsed(v).as_array().cloned().unwrap_or_default()
}
fn clip(s: &str, n: usize) -> String {
    let mut out = s.chars().take(n).collect::<String>();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

pub(crate) struct Scope {
    pub upper: i64,
    pub at: String,
    pub historical: bool,
}
pub(crate) fn scope(
    conn: &Connection,
    task: &str,
    version: Option<&str>,
    upper: Option<i64>,
) -> Result<Scope> {
    let task_row = get_json(
        conn,
        "SELECT event_seq,created_at FROM tasks WHERE id=?",
        params![task],
    )?
    .ok_or_else(|| anyhow!("任务不存在"))?;
    let mut through = task_row["event_seq"].as_i64().unwrap_or(0);
    let at = if let Some(id) = version {
        let versions = crate::delivery_view::versions(conn, task)?;
        let edition = versions
            .iter()
            .find(|v| v["id"] == id)
            .ok_or_else(|| anyhow!("交付版本不存在"))?;
        let at = text(&edition["createdAt"]).to_string();
        through = conn.query_row(
            "SELECT COALESCE((SELECT MIN(seq) FROM audit_events WHERE task_id=? AND type='delivery.created' AND json_extract(payload,'$.deliverableId')=?),(SELECT COALESCE(MAX(seq),0) FROM audit_events WHERE task_id=? AND occurred_at<=?))",
            params![task,id,task, at],
            |r| r.get(0),
        )?;
        at
    } else {
        crate::db::now_iso()
    };
    if let Some(upper) = upper {
        through = through.min(upper.max(0));
    }
    Ok(Scope {
        upper: through,
        at,
        historical: version.is_some(),
    })
}
struct Labels {
    users: HashMap<String, String>,
    roles: HashMap<String, String>,
    terms: HashMap<String, String>,
}
impl Labels {
    fn new(conn: &Connection, task: &str, users: &[UserConfig]) -> Result<Self> {
        let mut names: HashMap<_, _> = users
            .iter()
            .map(|u| (u.id.clone(), u.name.clone()))
            .collect();
        for u in get_all_json(conn, "SELECT id,display_name FROM local_users", [])? {
            names.insert(text(&u["id"]).into(), text(&u["display_name"]).into());
        }
        let effective: String = conn.query_row(
            "SELECT COALESCE(effective_config,'{}') FROM tasks WHERE id=?",
            params![task],
            |r| r.get(0),
        )?;
        let effective: Value = serde_json::from_str(&effective).unwrap_or_default();
        let mut roles = HashMap::from([("main".into(), "主 Agent".into())]);
        for (id, r) in effective["roles"].as_object().into_iter().flatten() {
            if let Some(name) = r["name"].as_str() {
                roles.insert(id.clone(), name.to_string());
            }
        }
        // Use the business vocabulary frozen for this task, including older editions.
        let mut terms = roles.clone();
        for (entries, key, label) in [
            (&effective["knowledge"], "id", "title"),
            (&effective["rules"], "id", "businessMeaning"),
            (&effective["delivery"]["obligations"], "id", "title"),
        ] {
            for entry in entries.as_array().into_iter().flatten() {
                if let (Some(id), Some(name)) = (entry[key].as_str(), entry[label].as_str()) {
                    if !name.is_empty() {
                        terms.insert(id.to_string(), name.to_string());
                    }
                }
            }
        }
        Ok(Self {
            terms,
            users: names,
            roles,
        })
    }
    fn terms_in(&self, conn: &Connection, task: &str, content: &str) -> Result<Value> {
        static WORDS: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"[A-Za-z][A-Za-z0-9_-]*").unwrap());
        let mut names = serde_json::Map::new();
        let mut results = std::collections::BTreeSet::new();
        for token in WORDS.find_iter(content).map(|m| m.as_str()) {
            if let Some(name) = self.terms.get(token) {
                names.insert(token.to_string(), json!(name));
            } else if token.starts_with("res_") {
                results.insert(token);
            }
        }
        // A timestamp distinguishes two submissions even when both are called version 1.
        if !results.is_empty() {
            for row in get_all_json(conn,
                "SELECT id,created_at FROM execution_results WHERE task_id=? AND id IN (SELECT value FROM json_each(?))",
                params![task,serde_json::to_string(&results)?])? {
                names.insert(text(&row["id"]).to_string(), json!({"submittedAt":row["created_at"]}));
            }
        }
        Ok(names.into())
    }
    fn actor(&self, row: &Value) -> String {
        match text(&row["actor_type"]) {
            "user" => self
                .users
                .get(text(&row["actor_id"]))
                .cloned()
                .unwrap_or_else(|| "用户（姓名未记录）".into()),
            "agent" => self
                .roles
                .get(text(&row["actor_role"]))
                .cloned()
                .unwrap_or_else(|| "专业 Agent".into()),
            "af" => "任务系统".into(),
            "runtime" => "执行服务".into(),
            _ => "系统记录".into(),
        }
    }
}
// Explicit business events. Failures in individual tool/model attempts remain
// available under technical records without becoming outstanding business work.
const REVIEW: &str =
    "'result.reviewed','result.submitted','result.verified','result.self_verified'";
const DECISION: &str =
    "'request.answered','action.approved','action.rejected','action.committed','action.prepared'";
const CHANGE: &str = "'requirement.changed','plan.reworked','plan.updated','task.recovered'";
const DELIVERY:&str="'delivery.created','report.rendered','report.confirmed','report.archived','delivery.invalidated','report.superseded','archive.created'";
const ACCESS: &str = "'permission.granted','permission.revoked','tool.denied','action.denied'";
const INCIDENT:&str="'task.needs_attention','delivery.blocked','execution.failed','recovery.blocked','task.stopped'";
fn category_clause(category: &str) -> String {
    match category {
        "review"=>format!("a.type IN ({REVIEW})"),"decision"=>format!("a.type IN ({DECISION})"),
        "change"=>format!("a.type IN ({CHANGE})"),"delivery"=>format!("a.type IN ({DELIVERY})"),
        "access"=>format!("a.type IN ({ACCESS})"),"incident"=>format!("a.type IN ({INCIDENT})"),
        "all"=>"1=1".into(),
        _=>format!("a.type IN ({REVIEW},{DECISION},{CHANGE},{DELIVERY},{ACCESS},{INCIDENT},'task.created')"),
    }
}
fn title(kind: &str, p: &Value) -> &'static str {
    match kind {
        "task.created" => "创建任务",
        "requirement.changed" => "变更任务要求",
        "plan.reworked" => "安排受影响步骤修订",
        "plan.updated" => "更新工作计划",
        "result.submitted" => "提交成果待验收",
        "result.verified" | "result.self_verified" => "完成自做成果核验",
        "result.reviewed" if p["decision"] == "rework" => "退回成果修订",
        "result.reviewed" => "验收成果",
        "request.answered" if p["kind"] == "approval" => "答复授权申请",
        "request.answered" => "答复业务问题",
        "action.approved" => "批准受控操作",
        "action.rejected" => "拒绝受控操作",
        "action.prepared" => "申请受控操作",
        "action.committed" => "执行已授权操作",
        "permission.granted" => "授予任务权限",
        "permission.revoked" => "撤销任务权限",
        "tool.denied" | "action.denied" => "拦截未获准操作",
        "delivery.created" | "report.rendered" => "生成交付成果",
        "report.confirmed" => "用户确认交付",
        "report.archived" | "archive.created" => "归档交付成果",
        "delivery.invalidated" | "report.superseded" => "原交付需要重新核查",
        "task.recovered" => "恢复任务处理",
        "task.stopped" => "停止任务",
        "delivery.blocked" => "报告生成受阻",
        "task.needs_attention" | "recovery.blocked" => "任务需要介入",
        "execution.failed" => "执行中断",
        _ => "运行记录",
    }
}
fn detail_text(p: &Value) -> String {
    [
        p["feedback"].as_str(),
        p["requirement"].as_str(),
        p["answer"]["value"].as_str(),
        p["answer"]["note"].as_str(),
        p["note"].as_str(),
        p["reason"].as_str(),
        p["summary"].as_str(),
        p["goal"].as_str(),
    ]
    .into_iter()
    .flatten()
    .find(|s| !s.is_empty())
    .unwrap_or("")
    .into()
}
fn subject(conn: &Connection, task: &str, p: &Value) -> Result<String> {
    if let Some(rid) = p["resultId"].as_str() {
        if let Some(row)=get_json(conn,"SELECT json_extract(frozen,'$.candidate.presentationRequirements.title') AS title,json_extract(frozen,'$.candidate.contract.scope') AS scope FROM execution_results WHERE task_id=? AND id=?",params![task,rid])?{
            return Ok(row["title"].as_str().or_else(||row["scope"].as_str()).map(|s|clip(s,100)).unwrap_or_else(||"本次提交的成果".into()));
        }
    }
    if let Some(rid) = p["requestId"].as_str() {
        if let Some(row) = get_json(
            conn,
            "SELECT title FROM human_requests WHERE task_id=? AND id=?",
            params![task, rid],
        )? {
            return Ok(text(&row["title"]).into());
        }
    }
    if let Some(id) = p["deliverableId"].as_str() {
        if let Some(row) = get_json(
            conn,
            "SELECT title FROM deliverables WHERE task_id=? AND id=?",
            params![task, id],
        )? {
            return Ok(text(&row["title"]).into());
        }
    }
    Ok(p["title"].as_str().unwrap_or("").into())
}
fn result_followup(conn: &Connection, task: &str, p: &Value, cutoff: i64) -> Result<Option<Value>> {
    let Some(id) = p["resultId"].as_str() else {
        return Ok(None);
    };
    // Follow explicit revision ancestry, not matching agent names or dates.
    Ok(get_json(conn,"WITH RECURSIVE revisions(id) AS (
        SELECT id FROM execution_results WHERE task_id=? AND revision_of=?
        UNION SELECT r.id FROM execution_results r JOIN revisions v ON r.revision_of=v.id WHERE r.task_id=?
    ) SELECT a.record_id,a.occurred_at,json_extract(a.payload,'$.resultId') AS result_id FROM audit_events a
      WHERE a.task_id=? AND a.seq<=? AND a.type='result.reviewed' AND json_extract(a.payload,'$.decision')='accept'
      AND json_extract(a.payload,'$.resultId') IN (SELECT id FROM revisions)
      ORDER BY a.seq DESC LIMIT 1",params![task,id,task,task,cutoff])?)
}
fn event_summary(
    conn: &Connection,
    task: &str,
    row: &Value,
    labels: &Labels,
    cutoff: i64,
) -> Result<Value> {
    let p = parsed(&row["payload"]);
    let kind = text(&row["type"]);
    let followup = if kind == "result.reviewed" && p["decision"] == "rework" {
        result_followup(conn, task, &p, cutoff)?
    } else {
        None
    };
    let status = if followup.is_some() {
        "后续修订版已验收"
    } else {
        match kind {
            "result.reviewed" if p["decision"] == "rework" => "退回记录 · 未找到后续验收",
            "result.reviewed" => "验收已记录",
            "request.answered" => "已答复 · 不等同问题已解决",
            "action.approved" => "已批准 · 执行结果需核对",
            "action.rejected" => "已拒绝",
            "action.committed" => "执行已记录",
            "report.confirmed" => "用户已确认",
            "execution.failed" | "delivery.blocked" | "recovery.blocked" => "历史中断记录",
            _ => "已记录",
        }
    };
    let summary = if kind == "permission.granted" || kind == "permission.revoked" {
        let who = labels
            .users
            .get(text(&p["subjectId"]))
            .map(String::as_str)
            .unwrap_or("指定协作者");
        let permissions = list(&p["permissions"])
            .iter()
            .map(|v| match text(v) {
                "view" => "查看",
                "audit" => "审计",
                "export" => "导出",
                "operate" => "操作任务",
                "answer" => "答复",
                "approve" => "审批",
                "stop" => "停止任务",
                _ => "其他权限",
            })
            .collect::<Vec<_>>()
            .join("、");
        format!("{who}：{permissions}")
    } else {
        match kind {
            "result.reviewed" if p["decision"] == "rework" => {
                if list(&p["reworkItems"]).is_empty() {
                    "成果已退回；展开核对原始意见与后续验收。".into()
                } else {
                    format!(
                        "提出 {} 项修改要求；展开核对问题、保留内容及后续验收。",
                        list(&p["reworkItems"]).len()
                    )
                }
            }
            "result.reviewed" => "对本次提交作出验收决定；展开核对具体检查范围与意见。".into(),
            "result.submitted" => "成果已提交，验收结论以之后的验收记录为准。".into(),
            "plan.updated" => "更新了任务工作计划；展开查看当次计划安排。".into(),
            "plan.reworked" => "安排修订受影响的工作步骤；展开核对修订范围。".into(),
            "delivery.created" => "本次成果已经组装生成，可前往交付与依据核对本版内容。".into(),
            _ => clip(&detail_text(&p), 180),
        }
    };
    let actor_role = (row["actor_type"] == "agent").then_some(&row["actor_role"]);
    Ok(
        json!({"id":row["record_id"],"seq":row["seq"],"at":row["occurred_at"],"actor":labels.actor(row),"actorRole":actor_role,"title":title(kind,&p),"subject":subject(conn,task,&p)?,"summary":summary,"status":status,"followup":followup.map(|f|json!({"id":f["record_id"],"at":f["occurred_at"]}))}),
    )
}

// Agents act through many executions. An audit filter identifies their task role,
// while people remain separate accounts even when their display names match.
const ACTOR_KEY: &str = "CASE a.actor_type
    WHEN 'agent' THEN 'role:' || COALESCE(a.actor_role,'')
    WHEN 'user' THEN 'user:' || a.actor_id
    ELSE 'system:' || a.actor_type END";

pub fn overview(db: &Db, task: &str, version: Option<&str>, users: &[UserConfig]) -> Result<Value> {
    let conn = db.read_conn();
    let scope = scope(&conn, task, version, None)?;
    let mut delivery = crate::delivery_view::overview_conn(&conn, task, version)?;
    if scope.historical && delivery["selected"].is_object() {
        delivery["selected"]["confirmedBy"] = Value::Null;
        delivery["selected"]["reviewState"] = json!("at_creation");
    }
    let labels = Labels::new(&conn, task, users)?;
    if let Some(actor) = delivery["selected"]["confirmedBy"]["actorId"]
        .as_str()
        .map(str::to_owned)
    {
        delivery["selected"]["confirmedBy"]["name"] = json!(labels
            .users
            .get(&actor)
            .map(String::as_str)
            .unwrap_or("用户（姓名未记录）"));
    }
    let task_row = get_json(
        &conn,
        "SELECT title,status,created_at FROM tasks WHERE id=?",
        params![task],
    )?
    .ok_or_else(|| anyhow!("任务不存在"))?;
    let edition_id = delivery["selected"]["id"].as_str().unwrap_or("");
    let saved = get_json(
        &conn,
        "SELECT snapshot FROM deliverables WHERE task_id=? AND id=?",
        params![task, edition_id],
    )?
    .unwrap_or(Value::Null);
    let snapshot = parsed(&saved["snapshot"]);
    let mut attention = Vec::new();
    let mut reviewed = 0;
    let mut limitations = 0;
    let mut missing = Vec::new();
    for (i, section) in list(&delivery["sections"]).iter().enumerate() {
        if section["accepted"] == true {
            reviewed += 1;
        }
        if section["limitationCount"].as_u64().unwrap_or(0) > 0 {
            limitations += 1;
            attention.push(json!({"id":format!("limit-{i}"),"kind":"limitation","title":section["title"],"state":"本版保留限制","detail":format!("{}\n共 {} 项适用限制，可打开本章核对完整说明。",list(&section["limitationPreview"]).iter().map(|v|clip(text(v),320)).collect::<Vec<_>>().join("\n"),section["limitationCount"]),"owner":section["owners"],"section":i,"action":"查看具体限制与依据"}));
        }
        if section["accepted"] != true {
            missing.push(json!(format!(
                "「{}」未找到本版模块验收标记，请核对记录覆盖范围。",
                text(&section["title"])
            )));
        }
    }
    // Validate presence of the records that the selected delivery cites. Do not
    // turn all historic failed rule checks into open audit issues.
    for adopted in list(&snapshot["adopted"]) {
        let rid = text(&adopted["resultId"]);
        let row = get_json(
            &conn,
            "SELECT id FROM execution_results WHERE task_id=? AND id=?",
            params![task, rid],
        )?;
        if row.is_none() {
            missing.push(json!("交付引用的一份成果原始记录缺失。"));
            continue;
        }
        if adopted["reviewState"] == "ACCEPTED" {
            let has:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM result_reviews WHERE task_id=? AND result_id=? AND decision='accept' AND created_at<=?)",params![task,rid,text(&delivery["selected"]["createdAt"])],|r|r.get(0))?;
            if !has {
                missing.push(json!(format!(
                    "「{}」缺少交付前的验收意见原始记录。",
                    text(&adopted["title"])
                )));
            }
        }
    }
    if !delivery["selected"].is_null() && delivery["selected"]["basisAvailable"] != true {
        missing.push(json!(
            "本版未保存完整业务场景绑定，无法核验当时的全部规则。"
        ));
    }
    let requests=get_all_json(&conn,"SELECT id,title,body,kind,created_at,answered_at FROM human_requests WHERE task_id=? AND created_at<=? AND (answered_at IS NULL OR answered_at>?) AND (expires_at IS NULL OR expires_at>?) AND (status='PENDING' OR (? AND answered_at IS NOT NULL))",params![task,scope.at,scope.at,scope.at,scope.historical])?;
    for request in requests {
        attention.push(json!({"id":request["id"],"kind":"request","title":request["title"],"state":if scope.historical{"当时待答复"}else{"待答复"},"detail":request["body"],"owner":["任务协作者"],"action":if scope.historical{"查看当时请求"}else{"前往答复"}}));
    }
    if !scope.historical
        && matches!(
            task_row["status"].as_str(),
            Some("NEEDS_ATTENTION" | "FAILED")
        )
    {
        attention.push(json!({"id":"task-blocked","kind":"execution","title":"任务尚需处理","state":"当前受阻","detail":"请到执行图核对具体阻塞及恢复状态。过去的中断记录仍保留在下方。","owner":["任务负责人"],"action":"查看执行进展"}));
    }
    if scope.historical {
        for request in get_all_json(&conn,"SELECT title FROM human_requests WHERE task_id=? AND created_at<=? AND status<>'PENDING' AND answered_at IS NULL",params![task,scope.at])? {
            missing.push(json!(format!("请求「{}」未记录关闭时间，无法确定它在该交付生成时是否仍待答复。",text(&request["title"]))));
        }
    }
    for (i, issue) in missing.iter().enumerate() {
        attention.push(json!({"id":format!("missing-{i}"),"kind":"missing","title":"记录覆盖缺口","state":"无法完整核验","detail":issue,"owner":["任务负责人"],"action":"核对交付依据"}));
    }
    let event_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND seq<=?",
        params![task, scope.upper],
        |r| r.get(0),
    )?;
    let key_count: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM audit_events a WHERE a.task_id=? AND a.seq<=? AND {}",
            category_clause("key")
        ),
        params![task, scope.upper],
        |r| r.get(0),
    )?;
    let rows = get_all_json(
        &conn,
        &format!(
        "SELECT {ACTOR_KEY} AS identity, a.actor_type, MIN(a.actor_id) AS actor_id, a.actor_role
         FROM audit_events a WHERE a.task_id=? AND a.seq<=? GROUP BY identity
         ORDER BY CASE WHEN a.actor_type='user' THEN 0 WHEN a.actor_role='main' THEN 1
                       WHEN a.actor_type='agent' THEN 2 ELSE 3 END, identity"
    ),
        params![task, scope.upper],
    )?;
    let mut counts = HashMap::new();
    for row in &rows {
        *counts.entry(labels.actor(row)).or_insert(0) += 1;
    }
    let actors = rows
        .iter()
        .map(|row| {
            let mut name = labels.actor(row);
            if counts[&name] > 1 {
                let suffix = text(&row["identity"])
                    .split_once(':')
                    .map(|(_, v)| v)
                    .unwrap_or("");
                name = format!(
                    "{name}（{}）",
                    if suffix.is_empty() {
                        "角色未记录"
                    } else {
                        suffix
                    }
                );
            }
            json!({"id":row["identity"],"name":name})
        })
        .collect::<Vec<_>>();
    if let Some(selected) = delivery["selected"].as_object_mut() {
        selected.retain(|key, _| {
            matches!(
                key.as_str(),
                "id" | "number"
                    | "title"
                    | "form"
                    | "createdAt"
                    | "reviewState"
                    | "confirmedBy"
                    | "artifactVersionId"
            )
        });
    }
    Ok(
        json!({"cursor":scope.upper,"historical":scope.historical,"at":scope.at,"startedAt":task_row["created_at"],"taskTitle":task_row["title"],"delivery":delivery["selected"],"versions":delivery["versions"],"outcomeCount":list(&delivery["versions"]).iter().filter_map(|v|v["seriesId"].as_str().map(str::to_owned)).collect::<std::collections::BTreeSet<_>>().len(),"deliveryCount":list(&delivery["versions"]).len(),"sectionCount":list(&delivery["sections"]).len(),"reviewedCount":reviewed,"limitedSections":limitations,"missingCount":missing.len(),"attention":attention,"eventCount":event_count,"keyCount":key_count,"actors":actors,"recordNote":"验收与引用记录的存在性已核对；材料内容、授权范围和业务判断请结合对应原文核查。"}),
    )
}

#[derive(Default)]
pub struct Filter {
    pub version: Option<String>,
    pub upper: Option<i64>,
    pub category: String,
    pub search: String,
    pub actor: String,
    pub from: String,
    pub to: String,
    pub offset: i64,
}
pub fn events(db: &Db, task: &str, filter: &Filter, users: &[UserConfig]) -> Result<Value> {
    let conn = db.read_conn();
    let scope = scope(&conn, task, filter.version.as_deref(), filter.upper)?;
    let labels = Labels::new(&conn, task, users)?;
    let mut clauses = vec![
        "a.task_id=?".to_string(),
        "a.seq<=?".into(),
        category_clause(&filter.category),
    ];
    let mut values: Vec<rusqlite::types::Value> = vec![task.to_string().into(), scope.upper.into()];
    if !filter.actor.is_empty() {
        if filter.actor.starts_with("role:")
            || filter.actor.starts_with("user:")
            || filter.actor.starts_with("system:")
        {
            clauses.push(format!("({ACTOR_KEY})=?"));
        } else {
            // Legacy API clients may still request a single execution by ID.
            clauses.push("a.actor_id=?".into());
        }
        values.push(filter.actor.clone().into());
    }
    for (value, clause) in [
        (&filter.from, "a.occurred_at>=?"),
        (&filter.to, "a.occurred_at<=?"),
    ] {
        if !value.is_empty() {
            clauses.push(clause.into());
            values.push(value.clone().into());
        }
    }
    if !filter.search.is_empty() {
        clauses.push("(instr(a.payload,?)>0 OR instr(a.type,?)>0)".into());
        values.push(filter.search.clone().into());
        values.push(filter.search.clone().into());
    }
    let where_sql = clauses.join(" AND ");
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM audit_events a WHERE {where_sql}"),
        rusqlite::params_from_iter(values.iter()),
        |r| r.get(0),
    )?;
    let offset = filter.offset.max(0);
    values.push(20.into());
    values.push(offset.into());
    // Return a bounded business summary. Full raw payload is fetched only when opened.
    let rows = get_all_json(
        &conn,
        &format!(
            "SELECT a.* FROM audit_events a WHERE {where_sql} ORDER BY a.seq DESC LIMIT ? OFFSET ?"
        ),
        rusqlite::params_from_iter(values.iter()),
    )?;
    let items = rows
        .iter()
        .map(|r| event_summary(&conn, task, r, &labels, scope.upper))
        .collect::<Result<Vec<_>>>()?;
    let terms = labels.terms_in(&conn, task, &serde_json::to_string(&items)?)?;
    Ok(
        json!({"terms":terms,"items":items,"total":total,"offset":offset,"pageSize":20,"cursor":scope.upper}),
    )
}
pub fn detail(
    db: &Db,
    task: &str,
    id: &str,
    version: Option<&str>,
    upper: Option<i64>,
    users: &[UserConfig],
) -> Result<Value> {
    let conn = db.read_conn();
    let scope = scope(&conn, task, version, upper)?;
    let labels = Labels::new(&conn, task, users)?;
    let row = get_json(
        &conn,
        "SELECT * FROM audit_events WHERE task_id=? AND record_id=? AND seq<=?",
        params![task, id, scope.upper],
    )?
    .ok_or_else(|| anyhow!("本审计范围没有该记录"))?;
    let p = parsed(&row["payload"]);
    let mut fields = Vec::new();
    let mut related = Vec::new();
    for (key, label) in [
        ("feedback", "验收或退回意见"),
        ("requirement", "修改要求"),
        ("reason", "原因"),
        ("note", "说明"),
        ("summary", "提交人说明"),
        ("revisionReason", "修订原因"),
    ] {
        if let Some(value) = p[key].as_str().filter(|s| !s.is_empty()) {
            fields.push(json!({"label":label,"text":value}));
        }
    }
    if let Some(result) = p["resultId"].as_str() {
        if let Some(r) = get_json(
            &conn,
            "SELECT revision_reason FROM execution_results WHERE task_id=? AND id=?",
            params![task, result],
        )? {
            if let Some(reason) = r["revision_reason"].as_str().filter(|s| !s.is_empty()) {
                fields.push(json!({"label":"本次成果修订原因","text":reason}));
            }
        }
    }
    for node in list(&p["nodes"]) {
        if let Some(title) = node["title"].as_str() {
            fields.push(json!({"label":"计划步骤","text":title,"group":"本次安排的工作"}));
        }
    }
    for update in list(&p["updates"]) {
        let name=get_json(&conn,"SELECT title FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version<=COALESCE((SELECT MAX(version) FROM plan_versions WHERE task_id=? AND created_at<=?),0) ORDER BY plan_version DESC LIMIT 1",params![task,text(&update["nodeId"]),task,text(&row["occurred_at"])])?.unwrap_or(Value::Null);
        let state = match text(&update["status"]) {
            "DONE" | "done" => "已完成",
            "RUNNING" | "in_progress" => "正在处理",
            "STALE" => "需重新核对",
            "PENDING" | "pending" => "等待处理",
            "BLOCKED" => "处理受阻",
            _ => "状态已更新",
        };
        fields.push(json!({"label":name["title"].as_str().unwrap_or("计划步骤"),"text":format!("状态：{state}\n\n{}",text(&update["note"]))}));
    }
    for node in list(&p["affectedNodes"]) {
        let name = get_json(
            &conn,
            "SELECT title FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=? LIMIT 1",
            params![task, text(&node), p["planVersion"].as_i64().unwrap_or(0)],
        )?
        .unwrap_or(Value::Null);
        fields.push(json!({"label":"安排修订的步骤","text":name["title"].as_str().unwrap_or("历史计划未留存该步骤名称，请查看原始记录") }));
    }
    if text(&row["type"]) == "delivery.created" {
        for adopted in list(&p["resultRefs"]) {
            fields.push(json!({"label":"本版采用的成果","text":format!("{} · {}",text(&adopted["title"]),match text(&adopted["reviewState"]){"ACCEPTED"=>"Agent 已验收","VERIFIED"=>"已核验",_=>"需核对验收记录"})}));
        }
        for reason in list(&p["limitedReasons"]) {
            if let Some(reason) = reason.as_str() {
                fields.push(json!({"label":"交付适用限制","text":reason}));
            }
        }
    }
    if let Some(request) = p["requestId"].as_str() {
        if let Some(r) = get_json(
            &conn,
            "SELECT title,body,options FROM human_requests WHERE task_id=? AND id=?",
            params![task, request],
        )? {
            fields.push(json!({"label":"提出的问题","text":r["body"],"group":"问题与备选答复"}));
            for option in list(&r["options"]) {
                if p["answer"]["selected"].is_string()
                    && (option["id"] == p["answer"]["selected"]
                        || option["value"] == p["answer"]["selected"])
                {
                    if let Some(label) = option["label"].as_str() {
                        fields.push(json!({"label":"所选选项","text":label}));
                    }
                }
                if let Some(label) = option["label"].as_str().or_else(|| option.as_str()) {
                    fields
                        .push(json!({"label":"当时的选项","text":label,"group":"问题与备选答复"}));
                }
            }
        }
        for key in ["value", "selected", "decision", "note"] {
            if key == "selected" && fields.iter().any(|f| f["label"] == "所选选项") {
                continue;
            }
            if let Some(value) = p["answer"][key].as_str() {
                fields.push(json!({"label":match key{"decision"=>"决定","selected"=>"所选选项",_=>"用户答复"},"text":match value{"approve"=>"批准","reject"=>"拒绝",_=>value}}));
            }
        }
    }
    for item in list(&p["reworkItems"]) {
        let label = labels
            .terms
            .get(text(&item["standardId"]))
            .map(String::as_str)
            .unwrap_or("本项修改");
        let parts = [
            ("位置", "location"),
            ("问题", "issue"),
            ("如何修改", "expectedChange"),
            ("可以沿用", "keep"),
        ];
        let body = parts
            .into_iter()
            .filter_map(|(title, key)| {
                item[key]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("**{title}**　{s}"))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        fields.push(json!({"label":label,"text":body,"group":"逐项修改要求"}));
    }
    for item in list(&p["standardReviews"]) {
        let label = labels
            .terms
            .get(text(&item["standardId"]))
            .map(String::as_str)
            .unwrap_or("验收事项");
        let outcome = match text(&item["verdict"]) {
            "pass" => "通过",
            "fail" => "未通过",
            _ => "已记录意见",
        };
        fields.push(json!({"label":format!("{label} · {outcome}"),"text":format!("{}\n\n{}",text(&item["basis"]),text(&item["note"])),"group":"分项验收依据"}));
    }
    for reason in list(&p["unresolved"]) {
        if let Some(reason) = reason.as_str() {
            fields.push(json!({"label":"提交时说明的限制","text":reason,"group":"当时的限制"}));
        }
    }
    if let Some(rid) = p["resultId"].as_str() {
        let rows=get_all_json(&conn,"WITH RECURSIVE ancestors(id,parent) AS (
            SELECT id,revision_of FROM execution_results WHERE task_id=? AND id=?
            UNION SELECT r.id,r.revision_of FROM execution_results r JOIN ancestors c ON c.parent=r.id WHERE r.task_id=?
        ), chain(id) AS (
            SELECT id FROM ancestors
            UNION SELECT r.id FROM execution_results r JOIN chain c ON r.revision_of=c.id WHERE r.task_id=?
        ) SELECT a.* FROM audit_events a WHERE a.task_id=? AND a.seq<=? AND a.type IN ('result.submitted','result.reviewed','result.verified','result.self_verified') AND json_extract(a.payload,'$.resultId') IN (SELECT id FROM chain) ORDER BY a.seq LIMIT 50",params![task,rid,task,task,task,scope.upper])?;
        for r in rows {
            related.push(event_summary(&conn, task, &r, &labels, scope.upper)?);
        }
    } else if let Some(request) = p["requestId"].as_str() {
        for r in get_all_json(&conn,"SELECT * FROM audit_events WHERE task_id=? AND seq<=? AND json_extract(payload,'$.requestId')=? ORDER BY seq LIMIT 50",params![task,scope.upper,request])?{related.push(event_summary(&conn,task,&r,&labels,scope.upper)?);}
    }
    let event = event_summary(&conn, task, &row, &labels, scope.upper)?;
    let terms = labels.terms_in(
        &conn,
        task,
        &serde_json::to_string(&(&fields, &event, &related))?,
    )?;
    Ok(
        json!({"event":event,"terms":terms,"fields":fields,"relatedMayHaveMore":related.len()==50,"related":related,"raw":parsed(&row["payload"]),"deliveryVersion":p["deliverableId"],"type":row["type"],"causationId":row["causation_id"]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture {
        db: Db,
        dir: std::path::PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("af-audit-view-{}", uuid::Uuid::new_v4()));
            let db = Db::open(&dir.join("af.sqlite")).unwrap();
            db.write(|tx|{
                for task in ["t","other"] {tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES (?,'审计任务','审计','u','REVIEWING','s','s','2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",params![task])?;}
                Ok(())
            }).unwrap();
            Self { db, dir }
        }
        fn event(&self, seq: i64, kind: &str, p: Value) {
            self.db.write(|tx|{
                tx.tx.execute("INSERT INTO audit_events(record_id,task_id,seq,actor_type,actor_id,type,occurred_at,payload) VALUES (?,'t',?,'user','u',?,?,?)",params![format!("record-{seq}"),seq,kind,format!("2026-01-01T00:{seq:02}:00.000Z"),p.to_string()])?;
                tx.tx.execute("UPDATE tasks SET event_seq=? WHERE id='t'",params![seq])?; Ok(())
            }).unwrap();
        }
        fn result(&self, id: &str, parent: Option<&str>) {
            self.db.write(|tx|{
            tx.tx.execute("INSERT INTO execution_results(id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,revision_of,created_at) VALUES (?,'t',?,1,1,'成果','[]','[]','[]','[]','SUBMITTED',?,'2026-01-01T00:00:00.000Z')",params![id,format!("e-{id}"),parent])?;Ok(())
        }).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    #[test]
    fn audit_records_page_and_detail_are_scoped_and_bounded() {
        let f = Fixture::new();
        for n in 1..=45 {
            f.event(
                n,
                if n == 1 {
                    "tool.started"
                } else {
                    "request.answered"
                },
                json!({"answer":{"value":format!("意见 {n}")}}),
            );
        }
        let page = events(&f.db, "t", &Filter::default(), &[]).unwrap();
        assert_eq!(page["total"], 44);
        assert_eq!(page["items"].as_array().unwrap().len(), 20);
        assert_eq!(page["items"][0]["id"], "record-45");
        assert!(page["items"][0].get("raw").is_none());
        let next = events(
            &f.db,
            "t",
            &Filter {
                upper: Some(45),
                offset: 20,
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        assert_eq!(next["items"][0]["id"], "record-25");
        let search = events(
            &f.db,
            "t",
            &Filter {
                search: "意见 24".into(),
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        assert_eq!(search["total"], 1);
        assert!(detail(&f.db, "other", "record-24", None, None, &[]).is_err());
        assert!(detail(&f.db, "t", "record-24", None, Some(23), &[]).is_err());
        let detail = detail(&f.db, "t", "record-24", None, None, &[]).unwrap();
        assert_eq!(detail["raw"]["answer"]["value"], "意见 24");
    }
    #[test]
    fn operator_filter_spans_executions_and_preserves_scope() {
        let f = Fixture::new();
        for (seq, role, execution) in [
            (1, "finance", "e1"),
            (2, "credit", "e2"),
            (3, "finance", "e3"),
        ] {
            f.db.write(|tx| {
                tx.tx.execute("INSERT INTO audit_events(record_id,task_id,seq,actor_type,actor_role,actor_id,type,occurred_at,payload) VALUES (?,'t',?,'agent',?,?,'result.submitted','2026-01-01','{}')",
                    params![format!("record-{seq}"),seq,role,execution])?;
                Ok(())
            }).unwrap();
        }
        f.event(4, "task.created", json!({}));
        let view = overview(&f.db, "t", None, &[]).unwrap();
        assert_eq!(list(&view["actors"]).len(), 3);
        let query = |actor: &str, upper| {
            events(
                &f.db,
                "t",
                &Filter {
                    actor: actor.into(),
                    upper,
                    ..Default::default()
                },
                &[],
            )
            .unwrap()
        };
        assert_eq!(query("role:finance", None)["total"], 2);
        assert_eq!(query("role:finance", Some(2))["total"], 1);
        assert_eq!(query("e3", None)["total"], 1);
        assert_eq!(query("user:u", None)["total"], 1);
    }
    #[test]
    fn audit_revision_followup_requires_explicit_chain_and_respects_cutoff() {
        let f = Fixture::new();
        f.result("old", None);
        f.result("new", Some("old"));
        f.result("unrelated", None);
        f.event(
            1,
            "result.reviewed",
            json!({"resultId":"old","decision":"rework","feedback":"补充来源"}),
        );
        f.event(
            2,
            "result.reviewed",
            json!({"resultId":"unrelated","decision":"accept"}),
        );
        f.event(
            3,
            "result.reviewed",
            json!({"resultId":"new","decision":"accept"}),
        );
        assert!(
            detail(&f.db, "t", "record-1", None, Some(2), &[]).unwrap()["event"]["followup"]
                .is_null()
        );
        let resolved = detail(&f.db, "t", "record-1", None, Some(3), &[]).unwrap();
        assert_eq!(resolved["event"]["status"], "后续修订版已验收");
        assert_eq!(resolved["related"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn audit_historical_cutoff_and_pending_requests_do_not_use_current_outcomes() {
        let f = Fixture::new();
        f.event(1, "task.created", json!({}));
        f.event(2, "delivery.created", json!({"deliverableId":"d"}));
        f.event(
            3,
            "request.answered",
            json!({"requestId":"q","answer":{"value":"接受用途限制"}}),
        );
        f.db.write(|tx|{
            tx.tx.execute("INSERT INTO deliverables(id,task_id,form,status,title,content,result_refs,snapshot,digest,created_by_execution_id,created_at) VALUES ('d','t','answer','DELIVERED','旧版结论','{}','[]','{}','d','e','2026-01-01T00:02:00.000Z')",[])?;
            for (id,status,at) in [("q","ANSWERED",Some("2026-01-01T00:03:00.000Z")),("cancelled","CANCELLED",None),("pending","PENDING",None)] {
                tx.tx.execute("INSERT INTO human_requests(id,task_id,execution_id,kind,status,title,body,expires_at,answered_at,created_at) VALUES (?,'t','e','question',?,'补充授权','缺少授权范围','2099-01-01T00:00:00.000Z',?,'2026-01-01T00:01:00.000Z')",params![id,status,at])?;
            }Ok(())
        }).unwrap();
        let current = overview(&f.db, "t", None, &[]).unwrap();
        let requests = list(&current["attention"])
            .into_iter()
            .filter(|r| r["kind"] == "request")
            .collect::<Vec<_>>();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["id"], "pending");
        let old = overview(&f.db, "t", Some("d"), &[]).unwrap();
        assert_eq!(old["cursor"], 2);
        assert!(!list(&old["attention"])
            .iter()
            .any(|a| a["id"] == "cancelled" && a["kind"] == "request"));
        assert_eq!(old["delivery"]["reviewState"], "at_creation");
        assert!(list(&old["attention"]).iter().any(|a| a["id"] == "q"));
        assert!(overview(&f.db, "other", Some("d"), &[]).is_err());
        assert!(detail(&f.db, "t", "record-3", Some("d"), None, &[]).is_err());
        let page = events(
            &f.db,
            "t",
            &Filter {
                version: Some("d".into()),
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        assert_eq!(page["total"], 2);
    }
    #[test]
    fn audit_export_includes_frozen_records_and_reports_unreadable_sources() {
        let f = Fixture::new();
        f.result("old", None);
        let blobs = crate::store::BlobStore::new(&f.dir);
        let task_fs = crate::store::TaskFs::new(&f.dir);
        f.db.write(|tx|{
            tx.tx.execute("INSERT INTO artifacts(id,task_id,kind,name,current_version,created_at) VALUES ('a','t','material','年报',1,'2026-01-01')",[])?;
            tx.tx.execute("INSERT INTO artifact_versions(id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,meta,created_at) VALUES ('av','a','t',1,'material','年报','missing','text/plain',10,'{}','2026-01-01')",[])?;Ok(())
        }).unwrap();
        let exported = crate::audit::export(&f.db, &blobs, &task_fs, "t", "u").unwrap();
        assert_eq!(exported["completeness"]["filesComplete"], false);
        assert_eq!(exported["completeness"]["issues"][0]["name"], "年报");
        let files = list(&exported["files"]);
        for name in [
            "results.json",
            "result-reviews.json",
            "deliverables.json",
            "task-specifications.json",
            "plan-versions.json",
            "scenario-revisions.json",
        ] {
            assert!(files.iter().any(|f| f["path"] == name), "{name}");
        }
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(
                task_fs
                    .exports_dir("t")
                    .join(text(&exported["exportId"]))
                    .join("manifest.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["scope"], "whole_task_all_versions");
        assert_eq!(manifest["completeness"]["filesComplete"], false);
    }
}
