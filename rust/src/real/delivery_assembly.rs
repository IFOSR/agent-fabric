use super::*;

/// No-node verification is reserved for a task without a current DAG. It must
/// not bypass responsibility or independent-review constraints of a plan.
pub(crate) fn require_lightweight_self_path(conn: &rusqlite::Connection, task_id: &str) -> Result<()> {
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
pub(crate) fn markdown_heading_present(markdown: &str, heading: &str) -> bool {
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
pub(crate) fn markdown_table_under(markdown: &str, heading: &str, columns: &[String]) -> bool {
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
pub(crate) fn chart_has_renderable_data(content: &Value) -> bool {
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

/// Deterministic document assembly normalization: map sections to frozen
/// contract keys, keep the latest duplicate, and order them by the delivery
/// contract. Section order and duplication are assembly mechanics, not content
/// decisions, so they must not force the model to rewrite the whole report.
pub(crate) fn normalize_document_sections(
    sections: &Value,
    effective: &crate::scenario::schema::EffectiveScenario,
) -> Value {
    let contract = &effective.delivery.sections;
    let mut seen: std::collections::BTreeMap<String, usize> = Default::default();
    let mut items: Vec<Option<(usize, Value)>> = Vec::new();
    for section in sections.as_array().into_iter().flatten() {
        let key = section["key"]
            .as_str()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let title = section["title"].as_str()?.trim();
                contract
                    .iter()
                    .find(|candidate| candidate.title.trim() == title)
                    .map(|candidate| candidate.key.clone())
            })
            .unwrap_or_default();
        let order = contract
            .iter()
            .position(|candidate| candidate.key == key)
            .unwrap_or(usize::MAX);
        let mut section = section.clone();
        if !key.is_empty() {
            section["key"] = json!(key.clone());
            if let Some(previous) = seen.insert(key, items.len()) {
                items[previous] = None;
            }
        }
        items.push(Some((order, section)));
    }
    let mut ordered: Vec<(usize, Value)> = items.into_iter().flatten().collect();
    ordered.sort_by_key(|(order, _)| *order);
    json!(ordered
        .into_iter()
        // A section that binds no accepted result has nothing to assemble; the
        // reader-facing draft carries its prose. Dropping it is assembly
        // mechanics, so it must not reject the whole delivery.
        .filter(|(_, section)| {
            section["resultIds"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty())
        })
        .map(|(_, section)| section)
        .collect::<Vec<_>>())
}

/// Document assembly rules. One rule set for every report type: what the
/// report type changes is the template text, the shape contract and the
/// planning presets — never how a document is assembled. A section is valid as
/// soon as it binds accepted results; which build module produced a result is
/// planning information, not a delivery constraint.
pub(crate) fn verify_document_sections(
    state: &AppState,
    task_id: &str,
    sections: &Value,
    adopted: &[Value],
) -> Result<()> {
    let Some(sections) = sections.as_array().filter(|sections| !sections.is_empty()) else {
        bail!("DOCUMENT_SECTION_EMPTY：文档至少需要一个章节");
    };
    for section in sections {
        let title = section["title"].as_str().unwrap_or("").trim();
        let ids: Vec<&str> = section["resultIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if ids.is_empty() {
            bail!("DOCUMENT_SECTION_EMPTY：章节 {title} 没有绑定结果");
        }
        for result_id in &ids {
            if !adopted
                .iter()
                .any(|item| item["resultId"].as_str() == Some(result_id))
            {
                bail!("章节 {title} 引用的结果 {result_id} 未被采用");
            }
        }
    }
    let _ = (state, task_id);
    Ok(())
}

/// Presentation checks shared by every report type. A delivery is judged on the
/// content its accepted results carry and on the template the declared report
/// type brings with it; it is never judged on which build module happened to
/// produce a result.
pub(crate) fn verify_document_template(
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
    for (snapshot, content) in adopted.iter().zip(contents) {
        let node = snapshot["nodeId"].as_str().unwrap_or("");
        let spec = current_spec(&conn, task_id, node)?;
        if spec.is_none() {
            // Not part of this task's plan (for example an accepted result
            // carried over from another round): nothing to re-grade here.
            continue;
        }
        if !has_real_deliverable(content) {
            bail!("节点 {node} 没有可发布内容");
        }
        if snapshot["reviewPolicy"] == "semantic-v1" {
            // The reviewer saw the frozen presentation requirements and the final
            // payload; assembly preserves that accepted payload instead of
            // re-grading its wording with substring tests.
            continue;
        }
        // Presentation requirements apply whenever the producing module's section
        // exists in the template this delivery actually uses. A report type may
        // bring a template without that section, or a node may be a free-form
        // analysis step; both are covered by the reviewer's semantic acceptance.
        let Some(section) = spec
            .as_ref()
            .and_then(|spec| spec.module_id.as_deref())
            .and_then(|module_id| {
                effective
                    .build_report
                    .as_ref()?
                    .retained_modules
                    .iter()
                    .find(|module| module.id == module_id)
            })
            .and_then(|module| {
                effective
                    .delivery
                    .sections
                    .iter()
                    .find(|section| section.key == module.section_key)
            })
        else {
            continue;
        };
        let markdown = crate::delivery::module_markdown(content);
        for heading in &section.required_headings {
            if !markdown_heading_present(&markdown, heading) {
                bail!(
                    "TEMPLATE_HEADING_MISSING：节点 {}（章节 {}）缺少冻结模板小节“{}”",
                    node,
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
                    "TEMPLATE_TABLE_INVALID：节点 {} 的冻结表格“{}”缺少必需列或有效数据行：{}",
                    node,
                    heading,
                    columns.join("、")
                );
            }
        }
        if section.require_chart && !chart_has_renderable_data(content) {
            bail!(
                "TEMPLATE_CHART_INVALID：节点 {} 要求可渲染图表，但 content.charts 没有有效数据",
                node
            );
        }
    }
    // Planning completeness is the only coverage rule: a full-coverage build
    // must not publish while one of its modules is still missing a result.
    if module_flow {
        if let Some(report) = &effective.build_report {
            if report.plan.coverage == "full" {
                for module in &report.retained_modules {
                    let adopted_module = adopted.iter().any(|snapshot| {
                        let node = snapshot["nodeId"].as_str().unwrap_or("");
                        current_spec(&conn, task_id, node)
                            .ok()
                            .flatten()
                            .and_then(|spec| spec.module_id)
                            .is_some_and(|module_id| module_id == module.id)
                    });
                    if !adopted_module {
                        bail!(
                            "DELIVERY_MODULE_MISSING：构建必需模块 {} 没有当前有效结果被采用；不能通过标记内部步骤或遗漏节点豁免",
                            module.id
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// A document that adopts a module must publish the module's required metric
/// values, not just a claim reference. This is a content-completeness check;
/// it does not decide whether the interpretation is professionally correct.
pub(crate) fn verify_document_metric_values(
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
pub(crate) fn assemble_delivery_document(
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
                // A section list may legitimately cite one accepted result twice
                // (for example a summary section and the chapter it summarises).
                // The reader-facing body must not repeat it, so keep the first
                // placement and treat the second as an audit binding only.
                continue;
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

/// Build the default chapters for a document delivery. Titles come from the
/// template the declared report type brings; when a result's module has no
/// counterpart in that template (a different report type, or a free-form step)
/// the node's own title is used. Nothing here depends on which type it is.
pub(crate) fn default_document_sections(
    state: &AppState,
    task_id: &str,
    effective: &crate::scenario::schema::EffectiveScenario,
    adopted: &[Value],
) -> Result<Value> {
    let conn = state.db.read_conn();
    let mut sections = Vec::new();
    for item in adopted {
        let node = item["nodeId"].as_str().unwrap_or("");
        let spec = current_spec(&conn, task_id, node)?;
        let frozen_title = spec
            .as_ref()
            .and_then(|spec| spec.module_id.as_deref())
            .and_then(|module_id| {
                effective
                    .build_report
                    .as_ref()?
                    .retained_modules
                    .iter()
                    .find(|module| module.id == module_id)
            })
            .and_then(|module| {
                effective
                    .delivery
                    .sections
                    .iter()
                    .find(|section| section.key == module.section_key)
            })
            .map(|section| section.title.clone());
        let title = frozen_title
            .filter(|title| !title.trim().is_empty())
            .or_else(|| {
                item["title"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string)
            })
            .or_else(|| {
                spec.as_ref()
                    .map(|s| s.scope.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| node.to_string());
        sections.push(json!({
            "title": title,
            "resultIds": [item["resultId"].clone()],
        }));
    }
    Ok(Value::Array(sections))
}

pub(crate) fn build_delivery_forms(conn: &rusqlite::Connection, task_id: &str) -> Result<Vec<String>> {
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

pub(crate) fn deliverable_rows(conn: &rusqlite::Connection, task_id: &str) -> Result<Vec<Value>> {
    Ok(get_all_json(
        conn,
        "SELECT * FROM deliverables WHERE task_id=? ORDER BY created_at, rowid",
        params![task_id],
    )?)
}

/// Whether a plain question round is finished. A question is settled by the
/// answer itself, not by a deliverable: the coordinator answered the latest
/// user message, stopped, and nobody is still working or waiting on the user.
fn answer_round_settled(conn: &rusqlite::Connection, task_id: &str) -> Result<bool> {
    let exists = |sql: &str| -> Result<bool> {
        Ok(conn.query_row(sql, params![task_id], |row| row.get::<_, bool>(0))?)
    };
    // Any agent still working, or work still owed to the coordinator.
    if exists(
        "SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND run_state IN ('RUNNING','COMPACTING'))",
    )? {
        return Ok(false);
    }
    if exists(
        "SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND role<>'main' AND status IN ('STARTING','ACTIVE','UNKNOWN'))",
    )? {
        return Ok(false);
    }
    if exists(
        "SELECT EXISTS(SELECT 1 FROM execution_results WHERE task_id=? AND review_state='PENDING')",
    )? {
        return Ok(false);
    }
    if exists(
        "SELECT EXISTS(SELECT 1 FROM human_requests WHERE task_id=? AND status='PENDING')",
    )? {
        return Ok(false);
    }
    // The coordinator itself must be present, healthy and done with its turn.
    // A lost or blocked main is supervision work, never a finished answer.
    if !exists(
        "SELECT EXISTS(SELECT 1 FROM executions WHERE task_id=? AND role='main' AND status='ACTIVE' AND run_state='IDLE')",
    )? {
        return Ok(false);
    }
    // And it must have answered this round's request. The comparison uses the
    // same (created_at, rowid) order that picks the latest user message, so a
    // reply recorded before that message never counts as this round's answer.
    let answered: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages a WHERE a.task_id=? AND a.sender='assistant' AND trim(a.content)<>''
           AND (a.created_at, a.rowid) > (SELECT u.created_at, u.rowid FROM messages u
                 WHERE u.task_id=? AND u.sender='user' ORDER BY u.created_at DESC, u.rowid DESC LIMIT 1))",
        params![task_id, task_id],
        |row| row.get(0),
    )?;
    Ok(answered)
}

/// Derive the whole-task status from the active deliverable set. An interim
/// answer may be DELIVERED, but it cannot mask a document still waiting for the
/// user or a delivery that needs review. A round the user asked as a plain
/// question owes an answer instead of a document: it is finished once that
/// answer is given, whether or not a deliverable was recorded for it.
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
    let rows = goal_completion::relevant_deliveries(conn, task_id)?;
    // An answer round owes no document, but a delivery still waiting for the
    // user or needing review belongs to the user and is never masked by it.
    let answer_done = crate::intent::round_intent(conn, task_id)?
        == crate::intent::RoundIntent::Answer
        && !deliverable_rows(conn, task_id)?
            .iter()
            .any(|row| matches!(row["status"].as_str(), Some("READY" | "NEEDS_REVIEW")))
        && answer_round_settled(conn, task_id)?;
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
    } else if answer_done {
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
    // Answer-class deliveries are lightweight. A direct answer may cite a
    // subset of accepted results (each citation is still verified) or rely on
    // the published report; it must not be forced to adopt every module of the
    // current plan. Report/document deliveries keep the strict coverage gates.
    let light_answer = matches!(form, "answer" | "material_check" | "calculation");
    // Answer rounds are not report work: they do not owe module adoption.
    let answer_round = matches!(form, "answer")
        && crate::intent::round_intent(conn, task_id)
            .map(|intent| intent == crate::intent::RoundIntent::Answer)
            .unwrap_or(false);
    if light_answer && adopted.is_empty() {
        let current_results: i64 = conn.query_row(
            "SELECT COUNT(*) FROM execution_results r
              WHERE r.task_id=? AND r.review_state IN ('ACCEPTED','VERIFIED')
                AND (r.plan_node_id IN (SELECT node_id FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?))
                     OR (r.plan_node_id IS NULL AND r.delivery_mode='SELF' AND r.requirement_version=(SELECT requirement_version FROM tasks WHERE id=?)))",
            params![task_id, task_id, task_id, task_id],
            |row| row.get(0),
        )?;
        if current_results > 0 {
            bail!(
                "任务已有 {} 个当前有效模块结果；本次 {} 交付至少要采用一个已验收结果；不要求绑定全部模块，但回答的依据必须可追溯",
                current_results,
                form
            );
        }
    }
    if task_module_flow(conn, task_id)?
        && light_answer
        && !answer_round
        && !scoped_work::focused_plan(conn, task_id)?
    {
        let full_coverage = conn
            .query_row(
                "SELECT effective_config FROM tasks WHERE id=?",
                params![task_id],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|raw| {
                serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(&raw).ok()
            })
            .and_then(|e| e.build_report)
            .is_some_and(|r| r.plan.coverage == "full");
        let planned_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![task_id, task_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if !full_coverage && planned_count > 0 && !adopted.is_empty() {
            scoped_work::require_any_scoped_result(conn, task_id, adopted)?;
        } else {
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
    }
    if scoped_work::focused_plan(conn, task_id)?
        && light_answer
        && !adopted.is_empty()
    {
        scoped_work::require_any_scoped_result(conn, task_id, adopted)?;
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
        "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND (kind='approval' OR (kind='question' AND COALESCE(json_extract(meta,'$.blocking'),'task')<>'advisory'))",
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
pub(crate) fn operation_receipt(conn: &rusqlite::Connection, task_id: &str, args: &Value) -> Result<Value> {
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
pub(crate) fn assembly_stage(conn: &rusqlite::Connection, task_id: &str) -> Result<Option<Value>> {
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
    let cancelled = cancelled_module_ids(conn, task_id)?;
    Ok(effective.build_report.map(|report| {
        report
            .retained_modules
            .into_iter()
            .filter(|module| !cancelled.contains(&module.id))
            .collect()
    }))
}

/// Modules bound to nodes that the current plan explicitly cancelled. The
/// binding is read from historical contracts because a cancelled node may no
/// longer have a current task_spec after a re-plan. Historical rows remain
/// audit data; only an explicit current-plan cancellation changes applicability.
pub(crate) fn cancelled_module_ids(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<std::collections::BTreeSet<String>> {
    Ok(get_all_json(
        conn,
        "SELECT DISTINCT s.module_id FROM plan_nodes n
           JOIN task_specs s ON s.task_id=n.task_id AND s.node_id=n.node_id
          WHERE n.task_id=?
            AND n.plan_version=(SELECT plan_version FROM tasks WHERE id=?)
            AND lower(n.status)='cancelled'
            AND s.module_id IS NOT NULL",
        params![task_id, task_id],
    )?
    .into_iter()
    .filter_map(|row| row["module_id"].as_str().map(str::to_string))
    .collect())
}

/// Unfinished plan nodes that still require a business delivery. Nodes marked
/// `deliveryRequired=false` are internal steps or pure export/formatting steps
/// and must not block assembly or final delivery.
pub(crate) fn pending_required_nodes(conn: &rusqlite::Connection, task_id: &str) -> Result<Vec<Value>> {
    let mut pending = get_all_json(
        conn,
        "SELECT node_id,title,status FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND lower(status)<>'cancelled' ORDER BY node_id",
        params![task_id, task_id],
    )?;
    project_current_node_states(conn, task_id, &mut pending)?;
    let mut required = Vec::new();
    for node in pending {
        if matches!(node["status"].as_str(), Some("DONE" | "done" | "completed" | "COMPLETED")) { continue; }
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

/// Keep historical acceptance intact while projecting whether the node still
/// satisfies the current dependency graph. A stale DONE is a review obligation.
pub(crate) fn project_current_node_states(conn: &rusqlite::Connection, task_id: &str, nodes: &mut [Value]) -> Result<()> {
    let mut valid = Default::default();
    let mut basis = Default::default();
    for node in nodes {
        if !matches!(node["status"].as_str(), Some("DONE" | "done" | "COMPLETED" | "completed")) { continue; }
        let nid = node["node_id"].as_str().unwrap_or("");
        // Legacy/manual nodes without contracts retain their existing semantics.
        if current_spec(conn, task_id, nid)?.is_some()
            && valid_result_for_node_guard(conn, task_id, nid, &mut Default::default(), &mut valid, &mut basis)?.is_none() {
            node["status"] = json!("PENDING");
            node["reviewReason"] = json!("已有结果的证据或依赖版本已变化，需沿用原标准局部复核；历史成果保留，不能重复 accept 旧版本或直接发布");
        }
    }
    Ok(())
}

/// Compute the adopted set only when every build-required module has exactly
/// one current node and a current valid result. Absence means "not ready".
pub(crate) fn assembly_adoption(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<Option<(String, Vec<Value>)>> {
    let Some(modules) = build_required_modules(conn, task_id)? else {
        return Ok(None);
    };
    let effective_raw: String = conn
        .query_row(
            "SELECT effective_config FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
        .unwrap_or_default();
    let full_coverage = serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(&effective_raw)
        .ok()
        .and_then(|e| e.build_report)
        .is_some_and(|r| r.plan.coverage == "full");
    let specs = get_all_json(
        conn,
        "SELECT node_id,module_id,basis FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY node_id",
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
    if full_coverage {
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
    } else {
        // Demand-driven assembly: adopt every delivery-required node that was
        // actually planned for this query (with or without a preset moduleId).
        let required_specs: Vec<&Value> = specs
            .iter()
            .filter(|spec| {
                let basis: Value = spec["basis"]
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                basis["deliveryRequired"].as_bool().unwrap_or(true)
            })
            .collect();
        if required_specs.is_empty() {
            return Ok(None);
        }
        for spec in required_specs {
            let node = spec["node_id"].as_str().unwrap_or("");
            let module_id = spec["module_id"].as_str().unwrap_or("");
            let section_key = modules
                .iter()
                .find(|m| m.id == module_id)
                .map(|m| m.section_key.as_str())
                .unwrap_or(node);
            let Some(result) = valid_result_for_node_guard(conn, task_id, node, &mut Default::default(), &mut valid, &mut valid_basis)? else {
                return Ok(None);
            };
            refs.push(json!({
                "moduleId": if module_id.is_empty() { Value::Null } else { json!(module_id) },
                "sectionKey": section_key,
                "nodeId": node,
                "resultId": result["id"],
                "version": result["version"],
                "candidateDigest": result["candidate_digest"],
                "contractId": result["task_contract_id"],
            }));
        }
        refs.sort_by(|a, b| a["nodeId"].as_str().cmp(&b["nodeId"].as_str()));
    }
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

pub(crate) fn invalidate_assembly_stage(state: &AppState, task_id: &str, reason: &str) -> Result<()> {
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE task_assembly_stages SET status='invalidated',exit_reason=?,updated_at=? WHERE task_id=? AND status='active'",
            params![reason, now(), task_id],
        )?;
        Ok(())
    })
}

pub(crate) fn require_active_assembly_stage(state: &AppState, task_id: &str, action: &str) -> Result<()> {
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

/// Detect framework-internal identifiers that must never reach the reader.
pub(crate) fn machine_identifier_leaks(text: &str) -> Vec<String> {
    let patterns = [
        r"\bfind_[0-9a-fA-F]{4,}\b",
        r"\bev_[0-9a-fA-F]{4,}\b",
        r"\bartv_[0-9a-fA-F]{4,}\b",
        r"\bOB-[A-Z0-9][A-Z0-9-]*\b",
        r"\bSTD-[A-Z0-9][A-Z0-9-]*\b",
        r"\bK-[A-Z][A-Z0-9]*-[A-Z0-9][A-Z0-9-]*\b",
        r"\bstandardResponses\b",
        r"\bnot_evaluable\b",
    ];
    let mut leaks: Vec<String> = Vec::new();
    for pattern in patterns {
        if let Ok(re) = regex::Regex::new(pattern) {
            for hit in re.find_iter(text) {
                let value = hit.as_str().to_string();
                if !leaks.contains(&value) {
                    leaks.push(value);
                }
            }
        }
    }
    leaks
}

/// Strip framework-internal identifiers from reader-facing assembled markdown
/// when a document is composed directly from module drafts (without an explicit
/// `polishedMarkdown`). Audit identifiers remain intact in the provenance view.
pub(crate) fn sanitize_reader_markdown(text: &str) -> String {
    let mut out = text.to_string();
    for (pat, repl) in [
        (r"[（(]\s*(?:按|依据|见|详见)?\s*(?:find_[0-9a-fA-F]{4,}|ev_[0-9a-fA-F]{4,}|artv_[0-9a-fA-F]{4,}|K-[A-Z][A-Z0-9]*-[A-Z0-9-]+|OB-[A-Z0-9-]+|STD-[A-Z0-9-]+)(?:[、，,\s/]+(?:find_[0-9a-fA-F]{4,}|ev_[0-9a-fA-F]{4,}|artv_[0-9a-fA-F]{4,}|K-[A-Z][A-Z0-9]*-[A-Z0-9-]+|OB-[A-Z0-9-]+|STD-[A-Z0-9-]+))*\s*[）)]", ""),
        (r"\bnot_evaluable\b", "暂不适用/待核实"),
        (r"\b(?:find|ev|artv)_[0-9a-fA-F]{4,}\b", ""),
        (r"\b(?:K-[A-Z][A-Z0-9]*|OB|STD)-[A-Z0-9][A-Z0-9-]*\b", ""),
    ] {
        if let Ok(re) = regex::Regex::new(pat) {
            out = re.replace_all(&out, repl).into_owned();
        }
    }
    out
}

/// Resolve the declared report type against the frozen registry. The framework
/// only selects; template text, shape contract and section keys stay domain-owned.
/// An empty `reportType` keeps legacy single-shape behavior.
pub(crate) fn apply_report_type(
    effective: &crate::scenario::schema::EffectiveScenario,
    args: &Value,
) -> Result<crate::scenario::schema::EffectiveScenario> {
    let requested = args["reportType"].as_str().map(str::trim).unwrap_or("");
    if requested.is_empty() {
        return Ok(effective.clone());
    }
    let mut effective = effective.clone();
    let Some(report_type) = effective
        .delivery
        .report_types
        .iter()
        .find(|candidate| candidate.id == requested)
        .cloned()
    else {
        let available = effective
            .delivery
            .report_types
            .iter()
            .map(|candidate| candidate.id.as_str())
            .collect::<Vec<_>>()
            .join(" / ");
        bail!(
            "未知报告类型 {}；可用类型：{}。请按领域包声明的类型重试，不要套用其他类型的模板或形态",
            requested,
            if available.is_empty() {
                "未声明"
            } else {
                &available
            }
        );
    };
    if !report_type.template.trim().is_empty() {
        effective.delivery.template = report_type.template.clone();
    }
    if let Some(shape) = &report_type.shape {
        effective.delivery.report_shape = Some(shape.clone());
    }
    let anchors = crate::scenario::template_sections(&effective.delivery.template);
    if !anchors.is_empty() {
        let base = effective.delivery.sections.clone();
        let mut sections = Vec::new();
        for (key, title) in anchors {
            let mut section = base
                .iter()
                .find(|candidate| candidate.key == key)
                .cloned()
                .unwrap_or_default();
            section.key = key;
            if section.title.trim().is_empty() {
                section.title = title;
            }
            section.required = true;
            sections.push(section);
        }
        effective.delivery.sections = sections;
    }
    Ok(effective)
}

