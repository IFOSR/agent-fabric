// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

pub(crate) fn tool_context_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let mut payload = context_read_payload(state, id, args)?;
    if args["section"].is_null()
        && ["resultId", "findingId", "key", "claimSelector"].iter().all(|key| args[*key].is_null()) {
        payload["coordinationRequests"] = json!(coordination_requests(state, id)?);
    }
    // Diagnostic pages already have a bounded, immutable paging protocol.
    if args["section"] == "report_validation" {
        return Ok(payload);
    }
    let identity = args["resultId"].as_str().and_then(|_| {
        let result = &payload["result"];
        result["id"].as_str().map(|_| json!({
            "resultId": result["id"], "resultVersion": result["version"],
            "candidateDigest": result["candidateDigest"],
        }))
    });
    let mut page = page_context_payload(payload, args)?;
    if let Some(identity) = identity.filter(|_| page["contentPage"].is_object()) {
        page["resultIdentity"] = identity;
    }
    Ok(page)
}

pub(crate) fn context_read_payload(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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
        return context_read_result_view(state, task_id, result_id, args["view"].as_str());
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
        ("results", "SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')", false),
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
        let mut plan = state.db.read(|c| {
            get_all_json(c, "SELECT node_id,title,assignee,status,deps FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY rowid", params![task_id, task_id])
        })?;
        project_current_node_states(&state.db.read_conn(), task_id, &mut plan)?;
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
        let sql = with_role("SELECT id, execution_id, plan_node_id, version, delivery_mode, review_state, requirement_version, task_contract_id, created_at, summary, unresolved FROM execution_results WHERE task_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')");
        let (rows, current_req_ver, latest_user_msg_id, latest_user_msg_at, current_contracts) =
            state.db.read(|c| {
                let rows = get_all_json(
                    c,
                    &format!("{sql} ORDER BY CASE WHEN review_state='PENDING' THEN 0 ELSE 1 END, created_at DESC LIMIT {limit} OFFSET {offset}"),
                    params![task_id],
                )?;
                let req_ver: i64 = c.query_row(
                    "SELECT requirement_version FROM tasks WHERE id=?",
                    params![task_id],
                    |r| r.get(0),
                )?;
                let latest_msg = get_json(
                    c,
                    "SELECT id, created_at FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    params![task_id],
                )?;
                let msg_id = latest_msg
                    .as_ref()
                    .and_then(|m| m["id"].as_str().map(str::to_string));
                let msg_at = latest_msg
                    .as_ref()
                    .and_then(|m| m["created_at"].as_str().map(str::to_string));
                let specs = get_all_json(
                    c,
                    "SELECT node_id, contract_id FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![task_id, task_id],
                )?;
                let mut map = std::collections::BTreeMap::new();
                for s in specs {
                    if let (Some(n), Some(cid)) = (s["node_id"].as_str(), s["contract_id"].as_str()) {
                        map.insert(n.to_string(), cid.to_string());
                    }
                }
                Ok((rows, req_ver, msg_id, msg_at, map))
            })?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                let unresolved = r["unresolved"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                    .map(|v| v.len())
                    .unwrap_or(0);
                let res_req = r["requirement_version"].as_i64().unwrap_or(0);
                let node_id = r["plan_node_id"].as_str().unwrap_or("");
                let contract_id = r["task_contract_id"].as_str().unwrap_or("");
                let created_at = r["created_at"].as_str().unwrap_or("");
                let matches_current_contract = !node_id.is_empty()
                    && current_contracts
                        .get(node_id)
                        .is_some_and(|cur| cur == contract_id);
                let after_latest_msg = latest_user_msg_at
                    .as_deref()
                    .is_none_or(|ts| created_at >= ts);
                let is_current_goal = matches_current_contract
                    || (res_req == current_req_ver && after_latest_msg);
                json!({
                    "id": r["id"],
                    "executionId": r["execution_id"],
                    "nodeId": r["plan_node_id"],
                    "version": r["version"],
                    "deliveryMode": r["delivery_mode"],
                    "reviewState": r["review_state"],
                    "requirementVersion": res_req,
                    "isCurrentGoal": is_current_goal,
                    "currentGoalMessageId": if is_current_goal { json!(latest_user_msg_id) } else { Value::Null },
                    "createdAt": r["created_at"],
                    "summary": clip_text(r["summary"].as_str().unwrap_or(""), 300),
                    "unresolvedCount": unresolved,
                })
            })
            .collect();
        let total = state.db.read(|c| c.query_row(
            &with_role("SELECT COUNT(*) FROM execution_results WHERE task_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')"),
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
                                let mut obj = serde_json::Map::new();
                                obj.insert("metric".into(), c["metric"].clone());
                                obj.insert("value".into(), c["value"].clone());
                                if let Some(u) = c["unit"].as_str().filter(|s| !s.is_empty()) {
                                    obj.insert("unit".into(), json!(u));
                                }
                                if let Some(p) = c["period"].as_str().filter(|s| !s.is_empty()) {
                                    obj.insert("period".into(), json!(p));
                                }
                                if let Some(s) = c["scope"].as_str().filter(|s| !s.is_empty()) {
                                    obj.insert("scope".into(), json!(s));
                                }
                                Value::Object(obj)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let (pass, fail, _unknown) = verdict_counts(f["verdicts"].as_str().unwrap_or("[]"));
                let mut item = serde_json::Map::new();
                item.insert("id".into(), f["id"].clone());
                item.insert("key".into(), f["key"].clone());
                item.insert("title".into(), f["title"].clone());
                if claims.is_empty() {
                    item.insert(
                        "statement".into(),
                        json!(clip_text(f["statement"].as_str().unwrap_or(""), 120)),
                    );
                }
                item.insert("state".into(), f["state"].clone());
                if !f["superseded_by_finding_id"].is_null() {
                    item.insert("supersededByFindingId".into(), f["superseded_by_finding_id"].clone());
                }
                item.insert("executionId".into(), f["execution_id"].clone());
                item.insert("evidenceCount".into(), json!(evidence_count));
                item.insert("claims".into(), json!(claims));
                item.insert("verdicts".into(), json!({ "pass": pass, "fail": fail }));
                Value::Object(item)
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

pub(crate) fn context_index_page(offset: usize, returned: usize, total: usize) -> Value {
    let next = offset.saturating_add(returned);
    json!({"offset":offset,"returned":returned,"total":total,
        "nextOffset":if returned>0 && next<total {Some(next)} else {None}})
}

pub(crate) fn verdict_counts(raw: &str) -> (usize, usize, usize) {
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

pub(crate) fn context_read_finding(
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

pub(crate) fn context_read_result(state: &AppState, task_id: &str, result_id: &str) -> Result<Value> {
    context_read_result_view(state, task_id, result_id, None)
}

pub(crate) fn compact_semantic_review(semantic: &Value) -> Value {
    let Some(items) = semantic.as_array() else {
        return semantic.clone();
    };
    let mut compact = Vec::with_capacity(items.len());
    for item in items {
        let status = item["response"]["status"].as_str().unwrap_or("");
        let literal_ok = item["responseQuoteFoundLiterally"].as_bool().unwrap_or(true);
        let detail = item["detail"].as_str().unwrap_or("");
        let has_warning = status != "met" || !literal_ok || !detail.is_empty();
        if has_warning {
            compact.push(item.clone());
        } else {
            compact.push(json!({
                "standardId": item["standardId"],
                "required": item["required"],
                "status": status,
                "location": item["response"]["location"],
                "findingRefs": item["response"]["findingRefs"],
                "evidenceRefs": item["response"]["evidenceRefs"],
            }));
        }
    }
    json!(compact)
}

pub(crate) fn context_read_result_view(
    state: &AppState,
    task_id: &str,
    result_id: &str,
    view: Option<&str>,
) -> Result<Value> {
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
            "SELECT id, decision, standard_digest, standard_reviews, rework_items, feedback, created_at, result_version, contract_id, module_id, candidate_digest, candidate_schema, review_scope, binding_source, revision_reason, previous_review_id FROM result_reviews WHERE result_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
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
    let effective = review
        .as_ref()
        .map(|r| scoped_work::effective_items(&state.db.read_conn(), task_id, r))
        .transpose()?
        .unwrap_or_default();
    let review_view = review.map(|r| {
        json!({
            "id": r["id"],
            "scopeDigest": crate::candidate::digest(&json!(effective)),
            "decision": r["decision"],
            "standardDigest": r["standard_digest"],
            "standardReviews": parse(&r["standard_reviews"]),
            "reworkItems": effective,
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
    let frozen_full = parse(&result["frozen"]);
    let semantic_full = frozen_full["candidate"]["semanticReview"].clone();
    let numeric_obs = frozen_full["candidate"]["numericObservation"].clone();
    let view_mode = view.unwrap_or("default").trim();
    if view_mode == "review" {
        return Ok(json!({
            "view": "review",
            "result": {
                "id": result["id"],
                "executionId": result["execution_id"],
                "reviewState": result["review_state"],
                "planNodeId": result["plan_node_id"],
                "version": result["version"],
                "contractId": result["task_contract_id"],
                "standardDigest": result["standard_digest"],
                "candidateDigest": result["candidate_digest"],
                "review": review_view,
                "numericObservation": numeric_obs,
                "unresolved": result.get("unresolved").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str::<Value>(s).ok()),
            }
        }));
    }
    if view_mode == "content" {
        return Ok(json!({
            "view": "content",
            "result": {
                "id": result["id"],
                "planNodeId": result["plan_node_id"],
                "version": result["version"],
                "candidateDigest": result["candidate_digest"],
                "summary": result["summary"],
                "content": parse(&result["content"]),
                "standardResponses": parse(&result["standard_responses"]),
                "findingRefs": parse(&result["finding_refs"]),
            }
        }));
    }
    if view_mode == "semantic_review" {
        return Ok(json!({
            "view": "semantic_review",
            "result": {
                "id": result["id"],
                "planNodeId": result["plan_node_id"],
                "version": result["version"],
                "candidateDigest": result["candidate_digest"],
                "semanticReview": semantic_full,
                "numericObservation": numeric_obs,
            }
        }));
    }
    let frozen_field = if view_mode == "frozen" {
        frozen_full
    } else {
        json!({
            "omitted": true,
            "candidateDigest": frozen_full["candidateDigest"],
            "candidateSchema": frozen_full["candidateSchema"],
            "contentDigest": frozen_full["contentDigest"],
            "frozenAt": frozen_full["frozenAt"],
            "planVersion": frozen_full["planVersion"],
            "requirementVersion": frozen_full["requirementVersion"],
            "hint": "完整冻结快照默认省略以避免冗余翻页；如需审计原始快照，请传 view=\"frozen\"。",
        })
    };
    let semantic_field = if view_mode == "frozen" {
        semantic_full
    } else {
        compact_semantic_review(&semantic_full)
    };
    Ok(json!({
        "result": {
            "id": result["id"],
            "executionId": result["execution_id"],
            "reviewState": result["review_state"],
            "deliveryMode": result["delivery_mode"],
            "standardDigest": result["standard_digest"],
            "contractId": result["task_contract_id"],
            "planNodeId": result["plan_node_id"],
            "version": result["version"],
            "candidateDigest": result["candidate_digest"],
            "candidateSchema": result["candidate_schema"],
            "review": review_view,
            "summary": result["summary"],
            "content": parse(&result["content"]),
            "standardResponses": parse(&result["standard_responses"]),
            "findingRefs": parse(&result["finding_refs"]),
            "dependencyRefs": parse(&result["dependency_refs"]),
            "semanticReview": semantic_field,
            "numericObservation": numeric_obs,
            "frozen": frozen_field,
            "revisionOf": result["revision_of"],
            "revisionReason": result["revision_reason"],
            "previousReviewId": result["previous_review_id"],
            "bindingSource": result["binding_source"],
            "currentApplicable": current_applicable,
            "notApplicableReason": not_applicable_reason,
            "supersededBy": result["superseded_by"],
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

/// Oversized context is readable in full, including a single large finding or
/// calculation chain. Character paging never pretends clipped JSON is data.
/// Lifecycle labels that move as the task advances without changing the
/// document the caller is paging: applicability verdicts, review state, plan
/// status, counters and progress. They used to be part of the paging digest, so
/// accepting an unrelated result or replanning turned a harmless page-2 read
/// into "上下文读取结果已变化" and the model restarted the whole read. Content
/// identity still comes from `version`/`candidateDigest`/`standardDigest`,
/// which stay in the digest.
const VOLATILE_CONTEXT_KEYS: &[&str] = &[
    "currentApplicable",
    "notApplicableReason",
    "reviewState",
    "supersededBy",
    "supersededByFindingId",
    "review",
    "state",
    "status",
    "counts",
    "progress",
    "coordinationRequests",
    "pendingResults",
    "pendingRequests",
    "pendingCount",
    "updatedAt",
    "createdAt",
    "at",
];

pub(crate) fn mask_volatile_context(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if VOLATILE_CONTEXT_KEYS.contains(&key.as_str()) {
                    *item = json!("…");
                } else {
                    mask_volatile_context(item);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(mask_volatile_context),
        _ => {}
    }
}

pub(crate) fn context_paging_digest(payload: &Value) -> String {
    let mut stable = payload.clone();
    mask_volatile_context(&mut stable);
    crate::scenario::digest_text(&serde_json::to_string(&stable).unwrap_or_default())
}

pub(crate) fn page_context_payload(payload: Value, args: &Value) -> Result<Value> {
    let text = serde_json::to_string(&payload)?;
    let total = text.chars().count();
    let digest = context_paging_digest(&payload);
    if let Some(expected) = args["contentDigest"].as_str() {
        if expected != digest {
            bail!("上下文读取结果已变化，不能拼接不同版本；请从 contentOffset=0 重新读取，不要重做已有计算");
        }
    }
    let budget = if args["section"].is_null() || args["section"] == "overview" {
        32_000
    } else {
        24_000
    };
    if total <= budget && args.get("contentOffset").is_none() {
        return Ok(payload);
    }
    let offset = (args["contentOffset"].as_u64().unwrap_or(0) as usize).min(total);
    let limit = (args["contentLimit"].as_u64().unwrap_or(16_000) as usize).clamp(1, 24_000);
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
        "hint":"完整结果可逐页读取；content 按顺序拼接后是完整 JSON，不能将单页当完整业务数据。read 为下一次 af_context_read 参数；优先使用 view=review|content|semantic_review 或 findingId+claimSelector+inputPath 定向读取。"}))
}

pub(crate) fn clip_text(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}
