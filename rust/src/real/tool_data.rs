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

pub(crate) fn tool_progress_snapshot(state: &AppState, id: &ExecIdentity) -> Result<Value> {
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
    let mut plan = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT node_id,title,assignee,status,deps,execution_id FROM plan_nodes WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY rowid",
            params![id.task_id, id.task_id],
        )
    })?;
    project_current_node_states(&state.db.read_conn(), &id.task_id, &mut plan)?;
    let pending_results = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT r.id AS resultId, r.plan_node_id AS nodeId, e.role, r.execution_id AS executionId, r.created_at AS createdAt
               FROM execution_results r
               LEFT JOIN executions e ON e.id=r.execution_id
              WHERE r.task_id=? AND r.review_state='PENDING'
              ORDER BY r.created_at DESC",
            params![id.task_id],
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
        "pendingResults": pending_results.len(),
        "pendingResultItems": pending_results,
        "pendingRequests": pending_requests,
        "requirementVersion": task_row(&state.db, &id.task_id)?["requirement_version"],
        "planVersion": task_row(&state.db, &id.task_id)?["plan_version"],
        "currentGoal": goal_completion::context(&state.db.read_conn(), &id.task_id)?,
        "coordination": {
            "resultNotifications": "automatic",
            "pollingRequired": false,
            "instruction": "有待审结果先验收，有协调问题先处理，有就绪节点先派发；若只剩运行中的专业任务及其下游，说明进度后结束本轮等待自动通知，不要轮询。结束本轮不会完成任务。"
        },
    }))
}

pub(crate) fn tool_apply_requirement(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

pub(crate) fn tool_context_commit(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

pub(crate) fn tool_progress(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

pub(crate) fn normalized_question_text(text: &str) -> String {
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
pub(crate) fn reusable_question_answer(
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

pub(crate) async fn tool_ask_user(
    state: &AppState,
    id: &ExecIdentity,
    args: &Value,
    call_id: &str,
) -> Result<Value> {
    if id.role != "main" {
        let question = args["question"].as_str().unwrap_or("").trim();
        if question.is_empty() { bail!("question required"); }
        if let Some(existing) = coordination_requests(state, id)?.into_iter().find(|r| r["question"] == question && r["status"] == "PENDING") {
            if latest_main(state,&id.task_id).is_ok_and(|main| !state.real.is_alive(&main)) {
                notify_main(state,&id.task_id,"存在未处理的专业协调请求。请读取 context_read(section=coordination)，先回复当前执行的阻塞，再继续当前用户目标。");
            }
            return Ok(json!({"status":"ESCALATED","requestId":existing["requestId"],"reused":true,"nextAction":"继续独立工作；通过 context_read(section=coordination) 读取主 Agent 回复，不重复提问"}));
        }
        let request_id = new_id("coord");
        state.db.write(|tx| {
            tx.audit(&id.task_id,Some(&id.execution_id),Actor::agent(&id.execution_id,&id.role),"coordination.requested",
                json!({"requestId":request_id,"executionId":id.execution_id,"role":id.role,"question":question,"title":args["title"],"factKey":args["factKey"],"options":args["options"]}))?;
            Ok(())
        })?;
        notify_main(state, &id.task_id, &format!("【AF 专业协调请求】{} 提问：{}。requestId={}，executionId={}。请先处理；用 af_update_assignment 携 requestId 回复。只有确需用户决策才由你 af_ask_user。",id.role,question,request_id,id.execution_id));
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
    let blocking = match args["blocking"].as_str().unwrap_or("advisory").trim() {
        "task" => "task",
        _ => "advisory",
    };
    // Deduplicate against still-PENDING questions on this task so repeated model
    // retries cannot pile up identical open human_requests or stall delivery.
    let target_body = normalized_question_text(question);
    let target_key = fact_key.map(str::trim).filter(|k| !k.is_empty());
    if !target_body.is_empty() || target_key.is_some() {
        let pending_rows = get_all_json(
            &state.db.read_conn(),
            "SELECT id,body,meta FROM human_requests
              WHERE task_id=? AND kind='question' AND status='PENDING'
              ORDER BY created_at DESC, rowid DESC",
            params![id.task_id],
        )?;
        for row in pending_rows {
            let meta: Value = row["meta"]
                .as_str()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| json!({}));
            let same_key = target_key.is_some()
                && meta["factKey"]
                    .as_str()
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    == target_key;
            let same_body = !target_body.is_empty()
                && normalized_question_text(row["body"].as_str().unwrap_or("")) == target_body;
            if same_key || same_body {
                let existing_id = row["id"].as_str().unwrap_or("").to_string();
                let existing_blocking = match meta["blocking"].as_str().unwrap_or("task") {
                    "advisory" => "advisory",
                    _ => "task",
                };
                if existing_blocking == "task" {
                    state.db.write(|tx| {
                        tx.tx.execute(
                            "UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?",
                            params![now(), id.execution_id],
                        )?;
                        Ok(())
                    })?;
                }
                let next_action = if existing_blocking == "task" {
                    "同一问题已处于待用户答复状态，未重复创建。请直接结束本轮，等待用户答复后自动唤醒。"
                } else {
                    "同一异步问题已处于待用户答复状态，未重复创建。请继续其他不依赖该问题的工作，或结束本轮等待通知。"
                };
                return Ok(json!({
                    "requestId": existing_id,
                    "status": "WAITING_USER_ASYNC",
                    "blocking": existing_blocking,
                    "reused": true,
                    "deduplicatedPending": true,
                    "nextAction": next_action,
                }));
            }
        }
    }
    let request_id = new_id("req");
    let options = args["options"].as_array().cloned().unwrap_or_default();
    let meta = json!({
        "factKey": args["factKey"],
        "askId": request_id,
        "toolCallId": call_id,
        "asyncAsk": true,
        "blocking": blocking,
    });
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO human_requests (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
             VALUES (?,?,?,?, 'question','PENDING',?,?,?,NULL,NULL,'9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
            params![request_id, id.task_id, id.execution_id, id.generation, title, question, serde_json::to_string(&options)?, meta.to_string(), now()],
        )?;
        if blocking == "task" {
            tx.tx.execute("UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?", params![now(), id.execution_id])?;
        }
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, &id.role), "request.created", json!({ "requestId": request_id, "kind": "question", "title": title, "blocking": blocking, "asyncAsk": true }))?;
        Ok(())
    })?;
    let next_action = if blocking == "task" {
        "问题已发送给用户并暂停等待。请直接结束本轮，用户答复后系统会自动唤醒你继续执行，不要重复提问。"
    } else {
        "问题已异步发送给用户（非阻塞）。你可以继续验收已完成结果或派发不依赖该问题的其他工作；若当前无其他独立工作可做，请直接结束本轮等待通知或用户答复，不要重复提问。"
    };
    Ok(json!({
        "requestId": request_id,
        "status": "WAITING_USER_ASYNC",
        "blocking": blocking,
        "nextAction": next_action,
    }))
}

/// Web options for one tool call, with the DeepSeek key inherited from the
/// provider registry AF already configured for this task's model profile.
/// `web.deepseekApiKey` / `DEEPSEEK_API_KEY` still win when set explicitly.
pub(crate) fn web_options(state: &AppState, id: &ExecIdentity) -> web::WebOptions {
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

pub(crate) fn tool_web_search(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

pub(crate) fn lookup_cached_web_source(
    conn: &rusqlite::Connection,
    task_id: &str,
    url: &str,
) -> rusqlite::Result<Option<Value>> {
    if let Some(exact) = get_json(
        conn,
        "SELECT id,meta,blob_digest FROM artifact_versions WHERE task_id=? AND kind='web_source' AND (json_extract(meta,'$.url')=? OR json_extract(meta,'$.requestUrl')=?) ORDER BY created_at DESC,rowid DESC LIMIT 1",
        params![task_id, url, url],
    )? {
        return Ok(Some(exact));
    }
    let Some(norm) = web::normalize_cache_url(url) else {
        return Ok(None);
    };
    if let Some(by_norm) = get_json(
        conn,
        "SELECT id,meta,blob_digest FROM artifact_versions WHERE task_id=? AND kind='web_source' AND (json_extract(meta,'$.normalizedUrl')=? OR json_extract(meta,'$.normalizedRequestUrl')=?) ORDER BY created_at DESC,rowid DESC LIMIT 1",
        params![task_id, norm, norm],
    )? {
        return Ok(Some(by_norm));
    }
    let alt = if let Some(rest) = norm.strip_prefix("https://") {
        Some(format!("http://{rest}"))
    } else {
        None
    };
    if let Some(alt_url) = alt {
        return get_json(
            conn,
            "SELECT id,meta,blob_digest FROM artifact_versions WHERE task_id=? AND kind='web_source' AND (json_extract(meta,'$.url') IN (?,?) OR json_extract(meta,'$.requestUrl') IN (?,?)) ORDER BY created_at DESC,rowid DESC LIMIT 1",
            params![task_id, norm, alt_url, norm, alt_url],
        );
    }
    Ok(None)
}

pub(crate) fn is_circuit_breaker_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("error sending request")
        || lower.contains("connection refused")
        || lower.contains("http 502")
        || lower.contains("http 503")
        || lower.contains("http 504")
        || lower.contains("http 522")
        || msg.contains("来源网站拒绝自动访问")
        || msg.contains("来源返回错误页或访问验证页")
}

pub(crate) fn tool_web_fetch(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let url = args["url"].as_str().unwrap_or("");
    // Paging reads one immutable task source. Previously each offset fetched
    // and duplicated the entire document (dozens of network calls).
    if args["refresh"] != true {
        let cached = state.db.read(|c| lookup_cached_web_source(c, &id.task_id, url))?;
        if let Some(cached) = cached {
            let bytes = state.blobs.read(cached["blob_digest"].as_str().unwrap_or(""))?;
            web::validate_source_text(&String::from_utf8_lossy(&bytes))?;
            let mut read = args.clone();
            read["materialVersionId"] = cached["id"].clone();
            let mut response = tool_material_read(state, id, &read)?;
            let meta: Value = serde_json::from_str(cached["meta"].as_str().unwrap_or("{}"))?;
            response["url"] = meta["url"].clone();
            response["title"] = meta["title"].clone();
            response["engine"] = json!("task_source_cache");
            response["cached"] = json!(true);
            response["sourceArtifactVersionId"] = cached["id"].clone();
            response["authority"] = json!(crate::source::authority_with(
                &materials::task_authority_policy(&state.db, &id.task_id),
                "web_source",
                &meta,
                meta["title"].as_str().unwrap_or(""),
            ));
            if meta["extractionVersion"].is_null() {
                response["extractionHint"] = json!("这是旧版提取的不可变来源。若表格相邻列数字连在一起，改读原始 PDF，并用 refresh=true、offset=0 重新提取；新的 PDF 提取保留列间隔。不能拆猜数字或修改旧证据摘录。");
            }
            return Ok(response);
        }
    }
    let host = web::url_host(url);
    if args["refresh"] != true {
        if let Some(ref h) = host {
            if state.real.is_host_tripped(&id.task_id, h) {
                bail!(
                    "域名 {} 在本任务中已连续多次超时或拒绝自动访问，已触发快速熔断跳过；请直接换用其他可访问来源（如需强制重试可传 refresh=true）",
                    h
                );
            }
        }
    }
    let opts = web_options(state, id);
    let page = match web::fetch(url, &opts) {
        Ok(page) => {
            if let Some(ref h) = host {
                state.real.reset_host_failure(&id.task_id, h);
            }
            page
        }
        Err(err) => {
            if let Some(ref h) = host {
                if is_circuit_breaker_error(&err.to_string()) {
                    state.real.record_host_failure(&id.task_id, h);
                }
            }
            return Err(err);
        }
    };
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
    // If another mirror URL in this task already materialized the exact same
    // extracted text blob, reuse that immutable artifact version instead of
    // storing duplicate copies and splitting evidence across mirrors.
    let existing_same_blob = if args["refresh"] != true {
        state.db.read(|c| {
            get_json(
                c,
                "SELECT id, meta FROM artifact_versions WHERE task_id=? AND kind='web_source' AND blob_digest=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![id.task_id, digest],
            )
        })?
    } else {
        None
    };
    let (version_id, reused_blob) = if let Some(existing) = existing_same_blob {
        (
            existing["id"].as_str().unwrap_or("").to_string(),
            true,
        )
    } else {
        let version_id = new_id("artv");
        let artifact_id = new_id("art");
        let now = now();
        let meta = json!({
            "url": page.url,
            "requestUrl": url,
            "normalizedUrl": web::normalize_cache_url(&page.url),
            "normalizedRequestUrl": web::normalize_cache_url(url),
            "title": title,
            "retrievedAt": now,
            "engine": engine,
            "extractionVersion": "layout-v1"
        });
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'web_source', ?,1,?)", params![artifact_id, id.task_id, title, now])?;
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES (?,?,?,1,'web_source',?,?, 'text/plain', ?,?,NULL,?,?)",
                params![version_id, artifact_id, id.task_id, title, digest, size as i64, id.execution_id, meta.to_string(), now],
            )?;
            Ok(())
        })?;
        (version_id, false)
    };
    let mut read_args = args.clone();
    read_args["materialVersionId"] = json!(version_id);
    let mut payload = tool_material_read(state, id, &read_args)?;
    payload["url"] = json!(page.url);
    payload["title"] = json!(title);
    payload["engine"] = json!(if reused_blob { "task_source_dedup" } else { engine.as_str() });
    if reused_blob {
        payload["cached"] = json!(true);
        payload["deduplicatedByContent"] = json!(true);
    }
    payload["evidenceId"] = payload["evidence"]
        .as_array()
        .and_then(|items| items.first())
        .map(|v| v["evidenceId"].clone())
        .unwrap_or(Value::Null);
    payload["sourceArtifactVersionId"] = json!(version_id);
    // The tier decides how much weight a citation may carry, so the reader must
    // see it at fetch time instead of guessing from the host name.
    payload["authority"] = json!(crate::source::authority_with(
        &materials::task_authority_policy(&state.db, &id.task_id),
        "web_source",
        &json!({"url": payload["url"], "title": payload["title"]}),
        payload["title"].as_str().unwrap_or(""),
    ));
    if !fallbacks.is_empty() {
        if let Some(map) = payload.as_object_mut() {
            map.insert("degraded".into(), json!(true));
            map.insert("fallbacks".into(), json!(fallbacks));
        }
    }
    Ok(payload)
}

pub(crate) fn tool_material_list(state: &AppState, id: &ExecIdentity) -> Result<Value> {
    // Uploaded materials and already-fetched web pages are both readable by
    // materialVersionId. Keep the webSources list compact and prioritize
    // sources created by this execution plus high-authority sources so a heavy
    // multi-agent task never dumps 15KB of unrelated URLs into every turn.
    let all_sources = materials::list_web_sources(&state.db, &id.task_id)?;
    let total_sources = all_sources.len();
    let web_sources: Vec<Value> = all_sources
        .into_iter()
        .take(25)
        .map(|mut item| {
            if let Some(title) = item["title"].as_str() {
                item["title"] = json!(clip_text(title, 60));
            }
            if let Some(url) = item["url"].as_str() {
                if url.chars().count() > 140 {
                    item["url"] = json!(clip_text(url, 140));
                }
            }
            if let Some(obj) = item.as_object_mut() {
                obj.remove("retrievedAt");
            }
            item
        })
        .collect();
    let mut payload = json!({
        "materials": materials::list_materials(&state.db, &id.task_id)?,
        "webSources": web_sources,
        "webSourcesTotal": total_sources,
    });
    payload["hint"] = json!("materials 为上传件，webSources 为本任务已缓存公开来源（含 authority）；已缓存来源不要重复 af.web_fetch，直接用 materialVersionId 调 af_material_read。");
    Ok(payload)
}

/// Keep a focused excerpt around the actual match, including when a PDF or
/// fetched HTML table has become a single very long line. Offsets remain in
/// original Unicode scalars; whitespace normalization is only for searching.
pub(crate) fn focus_excerpt_start(line: &str, focus: &[String], window: usize) -> usize {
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

/// Canonical identity for a material read request. Two calls with the same
/// version and the same window are the same read, even if the model wrapped the
/// request differently (single page vs one-element `ranges`, whitespace in focus).
pub(crate) fn material_read_signature(args: &Value) -> String {
    let ranges: Vec<Value> = args["ranges"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|spec| {
                    json!({
                        "offset": spec["offset"].as_u64(),
                        "maxChars": spec["maxChars"].as_u64(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let focus: Vec<String> = args["focus"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    json!({
        "materialVersionId": args["materialVersionId"].as_str().unwrap_or(""),
        "offset": args["offset"].as_u64(),
        "maxChars": args["maxChars"].as_u64(),
        "seekNext": args["seekNext"] == true,
        "ranges": ranges,
        "focus": focus,
    })
    .to_string()
}

/// L2 read ledger: within one execution, an identical second read returns the
/// earlier evidence anchors instead of the same page again. Re-reading costs a
/// full page of context and is the main source of duplicate round trips. The
/// model can force a fresh read with `rereadReason` when the earlier excerpt is
/// genuinely insufficient (for example after a compaction).
pub(crate) fn prior_material_read(
    state: &AppState,
    id: &ExecIdentity,
    signature: &str,
) -> Result<Option<Value>> {
    let rows = get_all_json(
        &state.db.read_conn(),
        "SELECT id,args,result,created_at FROM tool_calls
          WHERE task_id=? AND tool_name='af.material_read'
            AND state='COMPLETED'
          ORDER BY created_at DESC, rowid DESC LIMIT 200",
        params![&id.task_id],
    )?;
    for row in rows {
        let args: Value =
            serde_json::from_str(row["args"].as_str().unwrap_or("{}")).unwrap_or_default();
        if material_read_signature(&args) != signature {
            continue;
        }
        let result: Value =
            serde_json::from_str(row["result"].as_str().unwrap_or("{}")).unwrap_or_default();
        let evidence: Vec<Value> = result["evidence"]
            .as_array()
            .map(|list| {
                list.iter()
                    .map(|e| {
                        json!({
                            "evidenceId": e["evidenceId"],
                            "locator": e["locator"],
                            "excerpt": clip_text(e["quote"].as_str().unwrap_or(""), 120),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Ok(Some(json!({
            "toolCallId": row["id"],
            "readAt": row["created_at"],
            "offset": result["offset"],
            "nextOffset": result["nextOffset"],
            "totalChars": result["totalChars"],
            "evidence": evidence,
        })));
    }
    Ok(None)
}

pub(crate) fn tool_material_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let version_id = args["materialVersionId"].as_str().unwrap_or("");
    let text = materials::material_text(&state.db, &state.blobs, version_id)?;
    let chars: Vec<char> = text.chars().collect();
    let compact_focus = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let raw_focus: Vec<String> = args["focus"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let focus: Vec<String> = raw_focus
        .iter()
        .map(|s| compact_focus(s))
        .filter(|s| !s.is_empty())
        .collect();
    let mode = args["mode"].as_str().unwrap_or("read").trim();
    if mode == "locate" {
        if focus.is_empty() {
            bail!("mode=locate 需要提供至少一个 focus 关键词");
        }
        let start_from = args["offset"]
            .as_u64()
            .map(|o| usize::try_from(o).unwrap_or(usize::MAX).min(chars.len()))
            .unwrap_or(0);
        let limit = (args["limit"].as_u64().unwrap_or(40) as usize).clamp(1, 100);
        let total_chars = chars.len();
        let mut hits = Vec::new();
        let mut total_matches: usize = 0;
        let mut position: usize = 0;
        let mut line_no: usize = 0;
        for segment in text.split_inclusive('\n') {
            line_no += 1;
            let seg_len = segment.chars().count();
            let seg_end = position + seg_len;
            if seg_end > start_from {
                let compact = compact_focus(segment);
                let matched_keywords: Vec<&str> = raw_focus
                    .iter()
                    .zip(focus.iter())
                    .filter(|(_, f)| compact.contains(f.as_str()))
                    .map(|(raw, _)| raw.as_str())
                    .collect();
                if !matched_keywords.is_empty() {
                    let hit_offset = position + focus_excerpt_start(segment, &focus, 160);
                    if hit_offset >= start_from {
                        total_matches += 1;
                        if hits.len() < limit {
                            let preview_end = hit_offset.saturating_add(160).min(total_chars);
                            let preview: String = chars[hit_offset..preview_end]
                                .iter()
                                .collect::<String>()
                                .replace(['\r', '\n'], " ");
                            let pct = if total_chars > 0 {
                                ((hit_offset as f64 / total_chars as f64) * 1000.0).round() / 10.0
                            } else {
                                0.0
                            };
                            hits.push(json!({
                                "offset": hit_offset,
                                "line": line_no,
                                "positionPercent": pct,
                                "keywords": matched_keywords,
                                "preview": preview.trim(),
                            }));
                        }
                    }
                }
            }
            position = seg_end;
        }
        return Ok(json!({
            "mode": "locate",
            "materialVersionId": version_id,
            "offsetUnit": "unicode_scalar",
            "totalChars": total_chars,
            "totalMatches": total_matches,
            "returned": hits.len(),
            "truncated": total_matches > hits.len(),
            "matches": hits,
            "hint": "以上为全文关键词定位索引（不生成证据）。请选择目标段落的 offset 再用 mode=\"read\" 读取正文并生成 evidenceId。",
        }));
    }
    let reread_reason = args["rereadReason"].as_str().unwrap_or("").trim();
    if reread_reason.is_empty() {
        if let Some(prior) = prior_material_read(state, id, &material_read_signature(args))? {
            return Ok(json!({
                "mode": "read",
                "materialVersionId": version_id,
                "alreadyRead": true,
                "reused": prior,
                "hint": "本任务已读过同一材料区间，上方 evidence 是该区间的证据锚点，可直接引用，不必重复读取。如确需回看正文（例如压缩后原文已丢失），请传 rereadReason 说明理由并尽量缩小 offset/maxChars。",
            }));
        }
    }
    let max_chars = args["maxChars"]
        .as_u64()
        .unwrap_or(12_000)
        .clamp(1, 120_000) as usize;
    let seek_next = args["seekNext"] == true;
    if let Some(requested) = args["ranges"].as_array().filter(|list| !list.is_empty()) {
        // One call, several windows: a document that needs a cover page, a
        // table and a footnote used to cost three round trips of the agent's
        // context, and a mid-sequence failure could lose the earlier reads.
        if requested.len() > 8 {
            bail!("ranges 一次最多读取 8 段；更多段落请分批读取");
        }
        let mut segments = Vec::with_capacity(requested.len());
        for spec in requested {
            let offset = spec["offset"]
                .as_u64()
                .ok_or_else(|| anyhow!("ranges[].offset 必填，单位为 unicode 字符"))?;
            let limit = spec["maxChars"]
                .as_u64()
                .map(|value| value.clamp(1, 120_000) as usize)
                .unwrap_or(max_chars);
            let mut page = material_read_page(
                state,
                id,
                version_id,
                &chars,
                &text,
                &focus,
                Some(offset),
                limit,
                false,
            )?;
            page["requestedOffset"] = json!(offset);
            segments.push(page);
        }
        return Ok(json!({
            "mode": "read",
            "batched": true,
            "materialVersionId": version_id,
            "offsetUnit": "unicode_scalar",
            "totalChars": chars.len(),
            "segments": segments,
            "hint": "segments 按请求顺序返回，各自带 offset/nextOffset/evidence；不同段落之间不连续，不能拼成一段正文。",
        }));
    }
    material_read_page(
        state,
        id,
        version_id,
        &chars,
        &text,
        &focus,
        args["offset"].as_u64(),
        max_chars,
        seek_next,
    )
}


/// Read one immutable material window. Kept separate from the tool entry so a
/// single call can serve several non-contiguous windows with the same offset
/// semantics, evidence binding and unit-header lookup.
pub(crate) fn material_read_page(
    state: &AppState,
    id: &ExecIdentity,
    version_id: &str,
    chars: &[char],
    text: &str,
    focus: &[String],
    offset_arg: Option<u64>,
    max_chars: usize,
    seek_next: bool,
) -> Result<Value> {
    let compact_focus = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let matches = |line: &str| {
        let compact = compact_focus(line);
        focus.iter().any(|f| compact.contains(f))
    };
    // A focus-only read seeks once. Explicit pagination never searches beyond
    // the returned page unless seekNext=true is explicitly requested.
    let offset = if let Some(offset) = offset_arg {
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(chars.len());
        if seek_next && !focus.is_empty() {
            let mut position = 0;
            let mut found = None;
            for segment in text.split_inclusive('\n') {
                let seg_len = segment.chars().count();
                if position + seg_len > start && matches(segment) {
                    let hit = position + focus_excerpt_start(segment, &focus, max_chars);
                    if hit >= start {
                        found = Some(hit);
                        break;
                    }
                }
                position += seg_len;
            }
            found.unwrap_or(start)
        } else {
            start
        }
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
    let unit_header_evidence = nearest_unit_header_range(&chars, offset, end).and_then(|range| {
        let ids = materials::ensure_evidence_ranges(
            &state.db,
            &state.blobs,
            &id.task_id,
            version_id,
            &[range],
        )
        .ok()?;
        let eid = ids.into_iter().next()?;
        let located = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT quote,locator FROM evidence WHERE id=? AND task_id=?",
                    params![eid, id.task_id],
                )
            })
            .ok()??;
        let locator: Value = serde_json::from_str(located["locator"].as_str().unwrap_or("{}")).ok()?;
        Some(json!({ "evidenceId": eid, "quote": located["quote"], "locator": locator }))
    });
    let mut reply = json!({
        "text": chunk,
        "evidence": evidence,
        "offset": offset,
        "offsetUnit": "unicode_scalar",
        "totalChars": chars.len(),
        "nextOffset": if end < chars.len() { Some(end) } else { None }
    });
    if let Some(uhe) = unit_header_evidence {
        reply["unitHeaderEvidence"] = uhe;
    }
    Ok(reply)
}

/// Offline hybrid retrieval that signs block-level evidence in one round trip.
/// Supports either a single `query` or a batch `queries` (up to 6 items) so
/// multi-entity or multi-topic lookups complete in one model turn.
pub(crate) fn tool_rag_search(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if !state.config.rag.enabled {
        bail!("离线 RAG 检索未启用（rag.enabled=false）");
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|error| anyhow!(error.message))?
        .ok_or_else(|| anyhow!("task scenario missing"))?;
    let corpus_id = effective.rag_corpus_id.trim().to_string();
    if corpus_id.is_empty() {
        bail!("当前任务的冻结场景未声明 ragCorpusId，不能使用离线检索；请在领域资产/场景中配置语料库");
    }
    let default_expand = args["expandNeighbors"].as_bool().unwrap_or(true);
    let client = crate::rag::RagClient::new(&state.config.rag);

    let run_one = |query: &str, filters: &Value, top_k: u32, expand: bool| -> Result<Vec<Value>> {
        let hits = client.search(&corpus_id, query, filters, top_k, expand)?;
        let mut enriched = Vec::new();
        for hit in hits {
            match sign_rag_hit(state, id, &corpus_id, &client, &hit) {
                Ok(mut value) => {
                    value["content"] = hit["content"].clone();
                    value["docTitle"] = hit["docTitle"].clone();
                    value["sectionPath"] = hit["sectionPath"].clone();
                    value["sourceLevel"] = hit["sourceLevel"].clone();
                    value["lineStart"] = hit["lineStart"].clone();
                    value["lineEnd"] = hit["lineEnd"].clone();
                    value["unitHeader"] = hit["unitHeader"].clone();
                    value["score"] = hit["score"].clone();
                    enriched.push(value);
                }
                Err(error) => enriched.push(json!({
                    "docId": hit["docId"],
                    "docTitle": hit["docTitle"],
                    "sectionPath": hit["sectionPath"],
                    "lineStart": hit["lineStart"],
                    "lineEnd": hit["lineEnd"],
                    "content": hit["content"],
                    "error": error.to_string(),
                    "note": "命中文档已返回，但证据签发失败；可改用 af_material_read 按原文复核"
                })),
            }
        }
        Ok(enriched)
    };

    if let Some(batch) = args.get("queries").and_then(Value::as_array) {
        if batch.is_empty() {
            bail!("queries 不能为空");
        }
        if batch.len() > 6 {
            bail!("单次批量检索最多支持 6 组 queries，请分批调用");
        }
        let mut results = Vec::with_capacity(batch.len());
        for (index, item) in batch.iter().enumerate() {
            let q = item["query"]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| anyhow!("queries[{index}] 缺少非空 query"))?;
            let top_k = item["topK"]
                .as_u64()
                .unwrap_or(4)
                .clamp(1, 8) as u32;
            let filters = item.get("filters").cloned().unwrap_or_else(|| json!({}));
            let expand = item["expandNeighbors"].as_bool().unwrap_or(default_expand);
            match run_one(q, &filters, top_k, expand) {
                Ok(hits) => results.push(json!({
                    "index": index,
                    "query": q,
                    "filters": filters,
                    "hits": hits,
                })),
                Err(err) => results.push(json!({
                    "index": index,
                    "query": q,
                    "error": err.to_string(),
                    "hits": [],
                })),
            }
        }
        return Ok(json!({
            "corpusId": corpus_id,
            "batched": true,
            "results": results,
            "note": "每条命中已自动扩展同章节邻块并直接签发 evidenceId；引用数字时直接把 evidenceId 传入 af_calculate / af_finding_commit。"
        }));
    }

    let query = args["query"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("rag_search 需要非空 query 或 queries"))?;
    let top_k = args["topK"]
        .as_u64()
        .unwrap_or(state.config.rag.default_top_k as u64)
        .clamp(1, 12) as u32;
    let filters = args.get("filters").cloned().unwrap_or_else(|| json!({}));
    let enriched = run_one(query, &filters, top_k, default_expand)?;
    Ok(json!({
        "corpusId": corpus_id,
        "query": query,
        "hits": enriched,
        "note": "每条命中已自动扩展同章节邻块并直接签发 evidenceId；引用数字时把 evidenceId 传入 af_calculate / af_finding_commit，数值仍以 content 原文为准。"
    }))
}

/// Register the offline source document as a task artifact (idempotent) and
/// sign the exact chunk range plus its unit-header line as evidence.
pub(crate) fn sign_rag_hit(
    state: &AppState,
    id: &ExecIdentity,
    corpus_id: &str,
    client: &crate::rag::RagClient,
    hit: &Value,
) -> Result<Value> {
    let doc_id = hit["docId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("检索命中缺少 docId"))?;
    let (version_id, text) = ensure_rag_document(state, id, corpus_id, client, hit)?;
    let char_start = hit["charStart"].as_u64().unwrap_or(0) as usize;
    let char_end = hit["charEnd"].as_u64().unwrap_or(0) as usize;
    if char_end <= char_start {
        bail!("检索命中缺少有效的 charStart/charEnd");
    }
    let ids = materials::ensure_evidence_ranges(
        &state.db,
        &state.blobs,
        &id.task_id,
        &version_id,
        &[(char_start, char_end - char_start)],
    )?;
    let evidence_id = ids
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("未能签发 chunk 证据"))?;
    let chars: Vec<char> = text.chars().collect();
    let mut value = json!({
        "docId": doc_id,
        "evidenceId": evidence_id,
        "materialVersionId": version_id,
    });
    if let Some(range) = nearest_unit_header_range(&chars, char_start, char_end.min(chars.len())) {
        if let Ok(ids) = materials::ensure_evidence_ranges(
            &state.db,
            &state.blobs,
            &id.task_id,
            &version_id,
            &[range],
        ) {
            if let Some(header) = ids.into_iter().next() {
                value["unitHeaderEvidenceId"] = json!(header);
            }
        }
    }
    Ok(value)
}

pub(crate) fn ensure_rag_document(
    state: &AppState,
    id: &ExecIdentity,
    corpus_id: &str,
    client: &crate::rag::RagClient,
    hit: &Value,
) -> Result<(String, String)> {
    let doc_id = hit["docId"].as_str().unwrap_or("");
    let existing = state.db.read(|conn| {
        get_json(
            conn,
            "SELECT id FROM artifact_versions WHERE task_id=? AND kind='rag_document' \
             AND json_extract(meta,'$.docId')=? AND json_extract(meta,'$.corpusId')=? \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![id.task_id, doc_id, corpus_id],
        )
    })?;
    if let Some(row) = existing {
        let version_id = row["id"].as_str().unwrap_or("").to_string();
        let text = materials::material_text(&state.db, &state.blobs, &version_id)?;
        return Ok((version_id, text));
    }
    let document = client.document(corpus_id, doc_id)?;
    let text = document["content"]
        .as_str()
        .ok_or_else(|| anyhow!("RAG 文档缺少正文"))?
        .to_string();
    let (digest, size) = state.blobs.put_text(&text)?;
    let version_id = new_id("artv");
    let artifact_id = new_id("art");
    let now = now();
    let title = hit["docTitle"].as_str().unwrap_or(doc_id).to_string();
    let meta = json!({
        "docId": doc_id,
        "corpusId": corpus_id,
        "title": title,
        "category": hit["category"],
        "sourceLevel": hit["sourceLevel"],
        "entity": hit["entity"],
        "entityCode": hit["entityCode"],
        "period": hit["period"],
        "extractionVersion": "rag-offline-v1"
    });
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'rag_document', ?,1,?)",
            params![artifact_id, id.task_id, title, now],
        )?;
        tx.tx.execute(
            "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
             VALUES (?,?,?,1,'rag_document',?,?, 'text/markdown', ?,?,NULL,?,?)",
            params![version_id, artifact_id, id.task_id, title, digest, size as i64, id.execution_id, meta.to_string(), now],
        )?;
        Ok(())
    })?;
    Ok((version_id, text))
}

/// Find the nearest preceding unit-header line (within a bounded lookback
/// window) in the same immutable document so tabular numbers can reference a
/// real server-verified `unitEvidence` without extra paging round-trips.
pub(crate) fn nearest_unit_header_range(chars: &[char], page_offset: usize, page_end: usize) -> Option<(usize, usize)> {
    let window_start = page_offset.saturating_sub(2_000);
    let prefix: String = chars[window_start..page_end.min(chars.len())].iter().collect();
    let is_unit_line = |line: &str| {
        let trimmed = line.trim();
        let len = trimmed.chars().count();
        if len < 3 || len > 120 {
            return false;
        }
        let lower = trimmed.to_ascii_lowercase();
        let has_marker = trimmed.contains("单位")
            || trimmed.contains("币种")
            || lower.contains("unit:")
            || lower.contains("in millions")
            || lower.contains("in thousands");
        let has_unit = trimmed.contains('元')
            || trimmed.contains('%')
            || trimmed.contains('％')
            || trimmed.contains("千瓦")
            || trimmed.contains("吨")
            || lower.contains("usd")
            || lower.contains("cny")
            || lower.contains("rmb")
            || lower.contains("gw")
            || lower.contains("mw");
        has_marker && has_unit
    };
    let mut best: Option<(usize, usize)> = None;
    let mut pos = window_start;
    for segment in prefix.split_inclusive('\n') {
        let seg_len = segment.chars().count();
        let trimmed = segment.trim();
        if is_unit_line(trimmed) {
            let leading = segment.chars().take_while(|c| c.is_whitespace()).count();
            let length = trimmed.chars().count().min(200);
            best = Some((pos + leading, length));
            if pos >= page_offset {
                break;
            }
        }
        pos += seg_len;
    }
    best
}

pub(crate) fn tool_table_parse(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let version_id = args["materialVersionId"].as_str().unwrap_or("");
    materials::parse_table(&state.db, &state.blobs, &id.task_id, version_id)
}

/// One server-side write path for every finding. Both `af_finding_commit` and
/// `af_submit_result` go through here, so no entry can skip the gate.
pub(crate) fn commit_finding(
    state: &AppState,
    id: &ExecIdentity,
    args: &Value,
    result_id: Option<&str>,
    dry_run: bool,
) -> Result<Value> {
    commit_finding_with_calculation(state, id, args, result_id, dry_run, None)
}

pub(crate) fn commit_finding_with_calculation(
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
    let mut evidence: Vec<String> = args["evidenceRefs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    // Auto-merge evidenceIds and unitEvidence.evidenceIds already referenced
    // inside `claims` so the model never has to copy-paste every ID twice.
    if let Some(raw_claims) = args["claims"].as_array() {
        for item in raw_claims {
            if let Some(eid) = item["evidenceId"].as_str().filter(|s| !s.is_empty()) {
                if !evidence.iter().any(|existing| existing == eid) {
                    evidence.push(eid.to_string());
                }
            }
            if let Some(uid) = item["unitEvidence"]["evidenceId"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                if !evidence.iter().any(|existing| existing == uid) {
                    evidence.push(uid.to_string());
                }
            }
        }
    }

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
    let required_missing_ids: std::collections::BTreeSet<&str> = required_missing
        .iter()
        .map(|v| v.rule_id.as_str())
        .collect();
    if !dry_run {
        let skipped_not_evaluable = verdicts
            .iter()
            .filter(|v| {
                v.verdict == "not_evaluable" && !required_missing_ids.contains(v.rule_id.as_str())
            })
            .count();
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
                "totalRulesEvaluated": verdicts.len(),
                "omittedNotEvaluableCount": skipped_not_evaluable,
                "calculationFailures": calculation_failed.iter().map(|v| v.rule_id.clone()).collect::<Vec<_>>(),
                "policyHits": policy_hits.iter().map(|v| v.rule_id.clone()).collect::<Vec<_>>(),
            }),
        )?;
        // Emit individual rule.evaluated audit events for every applicable
        // rule (pass / fail / required missing). Unrelated non-required
        // `not_evaluable` rules remain preserved in full inside
        // `evaluation_records` and `findings.verdicts` without writing ~85
        // redundant rows per finding into `audit_events`.
        for verdict in &verdicts {
            if verdict.verdict == "not_evaluable"
                && !required_missing_ids.contains(verdict.rule_id.as_str())
            {
                continue;
            }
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

    // Keep the full verdict set in findings/evaluation_records, but omit unrelated
    // non-required `not_evaluable` noise from the tool reply so every
    // af_calculate call does not bloat the model context window by ~4-5KB.
    let reply_verdicts: Vec<_> = verdicts
        .iter()
        .filter(|v| {
            v.verdict == "fail"
                || v.verdict == "pass"
                || (v.verdict == "not_evaluable" && required_missing_ids.contains(v.rule_id.as_str()))
        })
        .collect();
    let guidance: Vec<String> = reply_verdicts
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
        "verdicts": reply_verdicts,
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

pub(crate) fn tool_finding_commit(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    commit_finding(state, id, args, None, false)
}

#[derive(Debug)]
pub(crate) struct SourceFailure(pub(crate) Value);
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

pub(crate) fn verify_claim_sources(
    state: &AppState,
    task_id: &str,
    claim: &Value,
    rules: &[crate::domain::RuleDef],
    cache: &mut HashMap<String, String>,
    depth: usize,
) -> Result<()> {
    verify_claim_source_path(state, task_id, claim, rules, cache, depth, "claim", "")
}

pub(crate) fn source_dependency_digest(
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

pub(crate) fn verify_claim_source_path(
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
        // Auto-infer the nearest real unit header from the SAME immutable
        // source snapshot around this evidence's locator when the model omits
        // explicit `unitEvidence`, so valid monetary values from RAG chunks or
        // financial tables are not rejected purely for omitting a redundant ID.
        let loc: Value = serde_json::from_str(evidence["locator"].as_str().unwrap_or("{}"))
            .unwrap_or_default();
        if let (Some(start), Some(end)) = (loc["start"].as_u64(), loc["end"].as_u64()) {
            let chars: Vec<char> = source.chars().collect();
            let s = (start as usize).min(chars.len());
            let e = (end as usize).min(chars.len());
            nearest_unit_header_range(&chars, s, e).map(|(hs, hlen)| {
                let he = (hs + hlen).min(chars.len());
                chars[hs..he].iter().collect::<String>()
            })
        } else {
            None
        }
    };
    let conventions = state
        .scenarios
        .for_task(task_id)
        .ok()
        .flatten()
        .map(|effective| effective.conventions.clone())
        .unwrap_or_default();
    crate::calculation::verify_raw_input_with_conventions(
        claim,
        source,
        unit_source.as_deref(),
        &conventions,
    )
        .map_err(|e| diagnostic(e, "SOURCE_VALUE_MISMATCH", parent_rule))
}

// Assumptions are explicit Agent proposals, never issuer disclosures or user approvals.
pub(crate) fn verify_declared_input_source(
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

pub(crate) fn registered_calculation_assumptions(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<std::collections::BTreeMap<String, Value>> {
    let rows = get_all_json(conn,
        "SELECT e.id, av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id AND av.task_id=e.task_id WHERE e.task_id=? AND json_extract(av.meta,'$.docType')='scenario-assumption'",
        params![task_id])?;
    let mut assumptions = std::collections::BTreeMap::new();
    for row in rows {
        let meta: Value = serde_json::from_str(row["meta"].as_str().unwrap_or("{}"))?;
        if let Some(id) = row["id"].as_str() {
            assumptions.insert(id.to_string(), meta["scenarioAssumption"]["claim"].clone());
        }
    }
    Ok(assumptions)
}

pub(crate) fn record_calculation_assumption(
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

pub(crate) fn tool_calculate(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if let Some(items) = args.get("items").and_then(Value::as_array) {
        if items.is_empty() {
            bail!("items 不能为空");
        }
        if items.len() > 30 {
            bail!("单次批量计算最多支持 30 项，请分批提交");
        }
        let mut results = Vec::with_capacity(items.len());
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for (index, item) in items.iter().enumerate() {
            match tool_calculate_one(state, id, item) {
                Ok(val) => {
                    succeeded += 1;
                    results.push(json!({
                        "index": index,
                        "key": item["key"],
                        "ruleId": item["ruleId"],
                        "ok": true,
                        "result": val,
                    }));
                }
                Err(err) => {
                    failed += 1;
                    results.push(json!({
                        "index": index,
                        "key": item["key"],
                        "ruleId": item["ruleId"],
                        "ok": false,
                        "error": err.to_string(),
                    }));
                }
            }
        }
        return Ok(json!({
            "batch": true,
            "total": items.len(),
            "succeeded": succeeded,
            "failed": failed,
            "results": results,
        }));
    }
    tool_calculate_one(state, id, args)
}

pub(crate) fn tool_calculate_one(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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
pub(crate) fn claim_summary(claim: &Value) -> Value {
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
pub(crate) fn verify_evidence(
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
pub(crate) fn parse_claims(raw: &Value, verified: &VerifiedEvidence) -> Result<Vec<Claim>> {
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

pub(crate) fn claims_to_facts(claims: &[Claim]) -> crate::domain::checker::FactSet {
    let mut facts = crate::domain::checker::FactSet::default();
    for claim in claims {
        facts.values.insert(claim.metric.clone(), claim.value);
    }
    facts
}

pub(crate) fn tool_knowledge_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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
pub(crate) fn dependency_refs_for(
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
pub(crate) fn adopted_result(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
) -> Result<(Value, Vec<Value>, Value)> {
    adopted_result_cached(conn, task_id, result_id, &mut Default::default(), &mut Default::default())
}

pub(crate) fn adopted_result_cached(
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
            // A result accepted by an earlier round stays valid for that
            // round's report and review even after a later round reworked the
            // same node. Frozen history is never re-judged by current work.
            if !prior_round_result_ids(conn, task_id)?.contains(result_id) {
                bail!(
                    "模块结果 {} 不是节点 {} 当前适用结果；请使用最新版本",
                    result_id,
                    node
                );
            }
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
    // Use exactly the basis reviewed by main. result_id also links rejected
    // diagnostic attempts and is not, by itself, an adoption relation.
    // Older results without a frozen candidate retain their confirmed bindings.
    let bound = if let Some(candidate) = &candidate_scope {
        finding_ids.extend(candidate["findings"].as_array().into_iter().flatten()
            .filter_map(|finding| finding["id"].as_str().map(str::to_string)));
        Vec::new()
    } else {
        get_all_json(
            conn,
            "SELECT id, claims, evidence_refs FROM findings WHERE task_id=? AND result_id=? AND state='CONFIRMED'",
            params![task_id, result_id],
        )?
    };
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
        let finding = get_json(
            conn,
            "SELECT id,claims,state,evidence_refs FROM findings WHERE id=? AND task_id=?",
            params![fid, task_id],
        )?.ok_or_else(|| anyhow!("模块结果 {} 引用的结论 {} 已不存在", result_id, fid))?;
        {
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

/// Re-judge the nodes downstream of `origin_node` after its result was
/// accepted, and invalidate only those whose recorded basis no longer holds.
/// Equivalence is decided by the frozen business candidate, so a revision that
/// restores the same numbers, evidence and standards leaves downstream work
/// untouched instead of forcing a full rerun. Dependency cycles are impossible
/// here because the closure is computed from plan `deps` edges only, and a node
/// is visited at most once per call.
pub(crate) fn cascade_inapplicable_dependents(
    tx: &mut crate::db::TxCtx<'_>,
    task_id: &str,
    origin_node: &str,
) -> Result<Vec<Value>> {
    if origin_node.is_empty() {
        return Ok(Vec::new());
    }
    let conn: &rusqlite::Connection = &tx.tx;
    let mut audits: Vec<(String, Value)> = Vec::new();
    const NOT_REUSED: &str = "NOT EXISTS (SELECT 1 FROM execution_results r WHERE r.task_id=? AND r.review_state IN ('PENDING','ACCEPTED','VERIFIED') AND (r.id = findings.result_id OR EXISTS (SELECT 1 FROM json_each(r.finding_refs) WHERE json_each.value = findings.id)))";
    let plan_version: i64 = conn.query_row(
        "SELECT plan_version FROM tasks WHERE id=?",
        params![task_id],
        |row| row.get(0),
    )?;
    let nodes = get_all_json(
        conn,
        "SELECT node_id,status,assignee,execution_id,deps FROM plan_nodes WHERE task_id=? AND plan_version=? ORDER BY node_id",
        params![task_id, plan_version],
    )?;
    let deps_of = |node: &Value| -> Vec<String> {
        node["deps"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default()
    };
    let mut watch: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        let mut added = false;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            if node_id == origin_node || watch.contains(node_id) {
                continue;
            }
            if deps_of(node)
                .iter()
                .any(|dep| dep == origin_node || watch.contains(dep))
            {
                watch.insert(node_id.to_string());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    let mut cascaded = Vec::new();
    // Resetting a node makes the next one inapplicable, so keep sweeping until
    // a full pass finds nothing to invalidate.
    loop {
        let mut changed = false;
        for node in &nodes {
            let node_id = node["node_id"].as_str().unwrap_or("");
            if !watch.contains(node_id) {
                continue;
            }
            if cascaded
                .iter()
                .any(|item: &Value| item["nodeId"].as_str() == Some(node_id))
            {
                continue;
            }
            let results = get_all_json(
                conn,
                "SELECT id FROM execution_results WHERE task_id=? AND plan_node_id=? AND review_state IN ('ACCEPTED','VERIFIED')",
                params![task_id, node_id],
            )?;
            if results.is_empty() {
                continue;
            }
            let mut reason = None;
            for result in &results {
                let result_id = result["id"].as_str().unwrap_or("");
                match result_applicability(conn, task_id, result_id)? {
                    (true, _) => continue,
                    (false, why) => {
                        reason = Some(why.unwrap_or_else(|| "依赖依据已变化".into()));
                        break;
                    }
                }
            }
            let Some(reason) = reason else { continue };
            let ids: Vec<String> = results
                .iter()
                .filter_map(|result| result["id"].as_str().map(str::to_string))
                .collect();
            for result_id in &ids {
                conn.execute(
                    "UPDATE execution_results SET review_state='STALE' WHERE id=?",
                    params![result_id],
                )?;
                let sql = format!(
                    "UPDATE findings SET state='STALE' WHERE task_id=? AND result_id=? AND state='CONFIRMED' AND {}",
                    NOT_REUSED
                );
                conn.execute(&sql, params![task_id, result_id, task_id])?;
            }
            conn.execute(
                "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=? WHERE task_id=? AND plan_version=? AND node_id=?",
                params![now(), task_id, plan_version, node_id],
            )?;
            if let Some(execution_id) = node["execution_id"].as_str().filter(|e| !e.is_empty()) {
                conn.execute(
                    "UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?",
                    params![now(), execution_id],
                )?;
            }
            audits.push((
                node_id.to_string(),
                json!({"nodeId": node_id, "resultIds": ids, "reason": reason,
                    "policy": "content_changed_after_revision"}),
            ));
            cascaded.push(json!({
                "nodeId": node_id,
                "assignee": node["assignee"],
                "resultIds": ids,
                "reason": reason,
            }));
            changed = true;
        }
        if !changed {
            break;
        }
    }
    if !cascaded.is_empty() {
        revalidate_task_deliveries(conn, task_id)?;
    }
    for (node_id, payload) in audits {
        tx.audit(
            task_id,
            None,
            Actor::af(),
            &format!("plan.downstream_invalidated:{node_id}"),
            payload,
        )?;
    }
    Ok(cascaded)
}

pub(crate) fn result_applicability(
    conn: &rusqlite::Connection,
    task_id: &str,
    result_id: &str,
) -> Result<(bool, Option<String>)> {
    result_applicability_cached(conn, task_id, result_id, &mut Default::default(), &mut Default::default())
}

pub(crate) fn result_applicability_cached(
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



pub(crate) async fn tool_archive_report(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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

pub(crate) fn tool_recover_execution(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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
pub(crate) fn pending_current_coordination(state: &AppState, task_id: &str) -> Result<Vec<Value>> {
    let rows = state.db.read(|conn| get_all_json(conn,
        "SELECT a.payload FROM audit_events a
         JOIN executions e ON e.id=json_extract(a.payload,'$.executionId') AND e.task_id=a.task_id
         JOIN tasks t ON t.id=a.task_id
         JOIN plan_nodes n ON n.task_id=t.id AND n.plan_version=t.plan_version AND n.execution_id=e.id
         WHERE a.task_id=? AND a.type='coordination.requested'
           AND n.status NOT IN ('DONE','CANCELLED','STALE')
           AND NOT EXISTS(SELECT 1 FROM audit_events reply WHERE reply.task_id=a.task_id
             AND reply.type='coordination.answered'
             AND json_extract(reply.payload,'$.requestId')=json_extract(a.payload,'$.requestId'))
         ORDER BY a.seq", params![task_id]))?;
    rows.into_iter().map(|row| serde_json::from_str(row["payload"].as_str().unwrap_or("{}")).map_err(Into::into)).collect()
}

pub(crate) fn coordination_requests(state: &AppState, id: &ExecIdentity) -> Result<Vec<Value>> {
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

pub(crate) fn tool_update_assignment(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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
    let (version, extended_scope): (i64, Option<(String, usize)>) = state.db.write(|tx| {
        if let Some(node_id) = target["plan_node_id"].as_str().filter(|node| !node.is_empty()) {
            require_current_execution(&tx.tx, &id.task_id, node_id, execution_id, "补充要求")?;
        }
        let extended = if args["revisionScope"].is_object() {
            let (normalized_scope, new_digest, item_count) =
                scoped_work::extend_scope(&tx.tx, id, &target, &args["revisionScope"])?;
            tx.audit(&id.task_id,Some(execution_id),Actor::agent(&id.execution_id,"main"),"revision.scope_extended",normalized_scope)?;
            Some((new_digest, item_count))
        } else {
            None
        };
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
        Ok((v, extended))
    })?;
    let scope_notice = match &extended_scope {
        Some((new_digest, item_count)) => format!(
            "\n本轮修订范围已补齐（最新 scopeDigest=\"{}\"，共 {} 项）。可直接用 af_context_read(section=\"assignment\") 或 af_context_read(resultId={}, view=\"review\") 读取完整 reworkItems 与目标下标，沿用当前执行修完再提交。",
            new_digest,
            item_count,
            args["revisionScope"]["baseResultId"]
        ),
        None => String::new(),
    };
    let _ = send_prompt(
        state,
        execution_id,
        &format!("【AF 补充要求】requirementVersion={}。{}{}", version, note, scope_notice),
    );
    let mut reply = json!({ "requirementVersion": version });
    if let Some((new_digest, item_count)) = extended_scope {
        reply["scopeDigest"] = json!(new_digest);
        reply["reworkItemCount"] = json!(item_count);
    }
    Ok(reply)
}

