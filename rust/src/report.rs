use crate::db::{get_all_json, Db};
use crate::scenario::{template_sections, Scenario};
use anyhow::Result;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct ReportBuild {
    pub markdown: String,
    pub sections: Vec<Value>,
    pub missing_sections: Vec<String>,
}

fn finding_statement(map: &HashMap<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(|f| f["statement"].as_str())
        .map(ToString::to_string)
}

fn finding_id(map: &HashMap<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(|f| f["id"].as_str())
        .map(ToString::to_string)
}

fn findings_by_prefix(map: &HashMap<String, Value>, prefixes: &[&str]) -> Vec<Value> {
    let mut out: Vec<Value> = map
        .values()
        .filter(|f| {
            let key = f["key"].as_str().unwrap_or("");
            prefixes.iter().any(|p| key.starts_with(p))
        })
        .cloned()
        .collect();
    out.sort_by_key(|f| f["createdAt"].as_str().unwrap_or("").to_string());
    out
}

fn unique(items: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|item| !item.is_empty() && seen.insert(item.clone()))
        .collect()
}

pub fn render_report(
    db: &Db,
    scenario: &Scenario,
    task: &Value,
    title: &str,
    version: i64,
    generated_at: &str,
) -> Result<ReportBuild> {
    let conn = db.read_conn();
    let finding_rows = get_all_json(
        &conn,
        "SELECT * FROM findings WHERE task_id=? AND state='CONFIRMED' ORDER BY created_at, rowid",
        params![task["id"].as_str().unwrap_or("")],
    )?;
    let mut evidence_rows = Vec::new();
    for finding in &finding_rows {
        let ids: Vec<String> = finding
            .get("evidence_refs")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        let mut evidence = Vec::new();
        for id in ids {
            if let Some(ev) = crate::db::get_json(
                &conn,
                "SELECT e.*, av.name AS material_name FROM evidence e
                   LEFT JOIN artifact_versions av ON av.id=e.material_version_id
                  WHERE e.id=?",
                params![id],
            )? {
                evidence.push(ev);
            }
        }
        let mut next = finding.clone();
        next["evidence"] = Value::Array(evidence);
        evidence_rows.push(next);
    }
    let latest_requirement = crate::db::get_json(
        &conn,
        "SELECT content FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![task["id"].as_str().unwrap_or("")],
    )?
    .and_then(|row| row["content"].as_str().map(ToString::to_string));
    let unresolved = get_all_json(
        &conn,
        "SELECT unresolved FROM execution_results WHERE task_id=? AND review_state='ACCEPTED'",
        params![task["id"].as_str().unwrap_or("")],
    )?
    .into_iter()
    .flat_map(|row| {
        row.get("unresolved")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
            .unwrap_or_default()
    })
    .collect::<Vec<_>>();
    drop(conn);

    let map: HashMap<String, Value> = evidence_rows
        .iter()
        .filter_map(|f| Some((f["key"].as_str()?.to_string(), f.clone())))
        .collect();

    let credit_note = if task["goal"].as_str().unwrap_or("").contains("信贷") {
        "本报告依据用户上传材料与公开披露整理，授信金额、期限与担保方式为演示参数，不构成授信承诺。关键结论仍需客户经理结合原始合同、征信与内部审批要求复核。"
    } else {
        "本报告依据用户提供的材料整理，结论需人工复核后使用。"
    };

    let template_sections = template_sections(&scenario.template_text);
    let mut sections = Vec::new();
    let mut missing_sections = Vec::new();
    let mut body_chunks: Vec<String> = Vec::new();
    for (index, (key, section_title)) in template_sections.iter().enumerate() {
        let mut body_parts: Vec<String> = Vec::new();
        let mut finding_ids: Vec<String> = Vec::new();
        let mut status = "confirmed";
        match key.as_str() {
            "subject" | "company" => {
                if let Some(text) = finding_statement(&map, "main-company")
                    .or_else(|| finding_statement(&map, "fin-company"))
                    .or_else(|| finding_statement(&map, "company-profile"))
                {
                    body_parts.push(text);
                }
                if let Some(id) = finding_id(&map, "main-company") {
                    finding_ids.push(id);
                }
            }
            "industry" => {
                let industry = findings_by_prefix(&map, &["industry-", "main-industry"]);
                if industry.is_empty() {
                    status = "pending";
                    body_parts.push(
                        "尚未取得可独立核验的行业统计口径。本报告不以转载数据替代一手来源，行业景气度与竞争格局列为待补充事项。".into(),
                    );
                } else {
                    for f in industry {
                        if let Some(text) = f["statement"].as_str() {
                            body_parts.push(text.to_string());
                        }
                        if let Some(id) = f["id"].as_str() {
                            finding_ids.push(id.to_string());
                        }
                    }
                }
            }
            "operations" | "business" => {
                for key in ["main-business", "risk-concentration"] {
                    if let Some(text) = finding_statement(&map, key) {
                        body_parts.push(text);
                    }
                    if let Some(id) = finding_id(&map, key) {
                        finding_ids.push(id);
                    }
                }
            }
            "financial" => {
                let main_keys = ["main-trend", "main-solvency", "main-conflict"];
                for key in main_keys {
                    if let Some(text) = finding_statement(&map, key) {
                        body_parts.push(text);
                    }
                    if let Some(id) = finding_id(&map, key) {
                        finding_ids.push(id);
                    }
                }
                let fallback = [
                    ("fin-revenue", "main-trend"),
                    ("fin-solvency", "main-solvency"),
                    ("fin-conflict", "main-conflict"),
                ];
                for (key, main_key) in fallback {
                    if map.contains_key(main_key) {
                        continue;
                    }
                    if let Some(text) = finding_statement(&map, key) {
                        body_parts.push(text);
                    }
                    if let Some(id) = finding_id(&map, key) {
                        finding_ids.push(id);
                    }
                }
            }
            "risk" | "risks" => {
                for f in findings_by_prefix(&map, &["risk-", "main-risk"]) {
                    if let Some(text) = f["statement"].as_str() {
                        body_parts.push(text.to_string());
                    }
                    if let Some(id) = f["id"].as_str() {
                        finding_ids.push(id.to_string());
                    }
                }
            }
            "recommendation" => {
                body_parts.push(
                    "基于现有材料，尚不足以形成可执行的授信结论。建议先补充标的主体、财务、行业与担保材料；在关键缺口关闭前，仅出具研究性意见，不作为授信承诺。"
                        .into(),
                );
                body_parts.push(credit_note.to_string());
            }
            "missing" => {
                status = "pending";
                if unresolved.is_empty() {
                    body_parts.push("- 暂无缺失材料\n- 报告结论需人工复核后归档".into());
                } else {
                    body_parts.push(
                        unique(unresolved.clone())
                            .into_iter()
                            .map(|item| format!("- {}", item))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
            }
            _ => {
                status = "pending";
                body_parts.push("该章节尚未生成内容，列为待补充事项。".into());
            }
        }
        if body_parts.is_empty() {
            body_parts.push("本章节暂无已确认结论。".into());
            status = "pending";
        }
        if status == "pending" {
            missing_sections.push(section_title.clone());
        }
        let body_parts: Vec<String> = {
            let mut seen = std::collections::HashSet::new();
            body_parts
                .into_iter()
                .filter(|part| !part.is_empty() && seen.insert(part.clone()))
                .collect()
        };
        let body = body_parts.join("\n\n");
        sections.push(json!({
            "key": key,
            "title": section_title,
            "status": status,
            "findingIds": finding_ids,
            "body": body,
        }));
        let _ = index;
        body_chunks.push(format!("## {}\n\n{}\n", section_title, body));
    }

    let mut appendix = String::new();
    appendix.push_str("\n## 依据附录\n\n");
    if evidence_rows.is_empty() {
        appendix.push_str("暂无已确认结论来源。\n");
    } else {
        for (idx, finding) in evidence_rows.iter().enumerate() {
            appendix.push_str(&format!(
                "### F{} · {}\n\n- 结论：{}\n- 执行者：{}\n",
                idx + 1,
                finding["title"].as_str().unwrap_or(""),
                finding["statement"].as_str().unwrap_or(""),
                finding["execution_id"].as_str().unwrap_or(""),
            ));
            if let Some(evidence) = finding["evidence"].as_array() {
                for ev in evidence {
                    let locator = ev
                        .get("locator")
                        .and_then(Value::as_str)
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .unwrap_or_else(|| json!({}));
                    appendix.push_str(&format!(
                        "  - 证据 {} · {} 第 {} 行：{}\n    digest: {}\n",
                        ev["id"].as_str().unwrap_or(""),
                        ev["material_name"].as_str().unwrap_or("材料"),
                        locator.get("line").and_then(Value::as_i64).unwrap_or(0),
                        ev["quote"].as_str().unwrap_or(""),
                        ev["digest"].as_str().unwrap_or(""),
                    ));
                }
            }
        }
    }

    let requirement_line = latest_requirement
        .as_deref()
        .map(|value| {
            format!(
                "> 最新需求：{}\n",
                value.chars().take(300).collect::<String>()
            )
        })
        .unwrap_or_default();
    let markdown = format!(
        "# {}\n\n> 任务：{} · 报告 v{} · 生成时间 {}\n{}> 结论均关联材料版本与证据定位，供人工复核。\n\n{}\n{}",
        title,
        task["id"].as_str().unwrap_or(""),
        version,
        generated_at,
        requirement_line,
        body_chunks.join("\n"),
        appendix
    );

    Ok(ReportBuild {
        markdown,
        sections,
        missing_sections,
    })
}
