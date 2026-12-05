use super::*;

/// Replace `{{claim:<metric>}}` with the server-held value, then reject any other
/// numeric literal. Narrative text may describe risk; numbers must come from a
/// verified claim or be explicitly whitelisted by the caller.
pub(crate) fn render_claim_placeholders(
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
pub(crate) fn edit_report_body(body: &str, edits: &Value) -> Result<String> {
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

pub(crate) fn stage_report_sections(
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

pub(crate) fn tool_report_render(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    // The path comes from the frozen task flow, not from whether some module
    // spec or deliverable happens to exist yet. A build-backed new task cannot
    // use the old renderer before it has planned its modules.
    require_legacy_delivery_path(state, &id.task_id, "af_report_render")?;
    report_validation::render(state, id, &normalize_report_section_args(args)?)
}

/// Accept an unambiguous single-section legacy call without silently dropping
/// its evidence bindings. Normalize before candidate hashing or draft writes.
/// A report title and allowedLiterals remain report-level arguments.
pub(crate) fn normalize_report_section_args(args: &Value) -> Result<Value> {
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

pub(crate) fn render_report_candidate(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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
    let effective = apply_report_type(effective.as_ref(), args)?;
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
        for field in ["analysis", "impact", "creditImpact", "nextAction", "reason"] {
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
                    crate::domain::adapter::business_text(crate::domain::adapter::BusinessText::UnresolvedReportText)));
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
            crate::domain::adapter::business_text(
                crate::domain::adapter::BusinessText::PolicyRejectionFootnote,
            )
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
                "section": crate::domain::adapter::active().decision_section_key(),
                "message": crate::domain::adapter::business_text(crate::domain::adapter::BusinessText::DecisionNotResolvedMessage),
                "dependencyDigest":dependency
            }]
        });
        report_validation::validation_decision_request(state, id, &details, &recovery)?;
        let _ = insert_message(
            &state.db,
            &id.task_id,
            &id.execution_id,
            "system",
            "af",
            crate::domain::adapter::business_text(
                crate::domain::adapter::BusinessText::DecisionNotResolvedNotice,
            ),
        );
    }
    Ok(publication)
}

