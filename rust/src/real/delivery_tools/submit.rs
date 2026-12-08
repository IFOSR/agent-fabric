// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

/// Read-only mechanical precheck for a submission payload.
///
/// Only unambiguous, self-contained problems are reported here: a numeric claim
/// with no unit, and the same metric/period/scope carrying conflicting values.
/// Deeper source and contract checks stay in the real submission path.
pub(crate) fn precheck_submission(state: &AppState, id: &ExecIdentity, args: &Value) -> Vec<String> {
    let mut issues = Vec::new();
    // References must resolve to confirmed findings of this task/node. This is
    // the most frequent rejection reason; surface it before the write path.
    let mut refs: Vec<String> = args["findingRefs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    for response in args["standardResponses"].as_array().into_iter().flatten() {
        for fid in response["findingRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !refs.iter().any(|existing| existing == fid) {
                refs.push(fid.to_string());
            }
        }
    }
    if !refs.is_empty() {
        // Coarse, read-only existence check: the formal submission additionally
        // enforces node/dependency scope. Precheck should still catch typos and
        // unconfirmed references before the agent rewrites the whole result.
        let missing: Vec<String> = state
            .db
            .read(|c| {
                let mut missing = Vec::new();
                for fid in &refs {
                    let exists: i64 = c
                        .query_row(
                            "SELECT COUNT(*) FROM findings WHERE task_id=? AND id=? AND state='CONFIRMED'",
                            params![id.task_id, fid],
                            |row| row.get(0),
                        )
                        .unwrap_or(0);
                    if exists == 0 {
                        missing.push(fid.clone());
                    }
                }
                Ok(missing)
            })
            .unwrap_or_default();
        if !missing.is_empty() {
            issues.push(format!(
                "findingRefs 未指向本任务已确认结论：{}；正式提交还会校验节点与依赖范围",
                json!(missing)
            ));
        }
    }
    // Existing confirmed claims, so a new submission cannot silently contradict
    // an already accepted value for the same metric@period#scope.
    let mut existing: std::collections::BTreeMap<String, (f64, String)> =
        std::collections::BTreeMap::new();
    if let Ok(rows) = state.db.read(|c| {
        get_all_json(
            c,
            "SELECT id,claims FROM findings WHERE task_id=? AND state='CONFIRMED'",
            params![id.task_id],
        )
    }) {
        for row in rows {
            let owner = row["id"].as_str().unwrap_or("?").to_string();
            let claims: Value = serde_json::from_str(row["claims"].as_str().unwrap_or("[]"))
                .unwrap_or_else(|_| json!([]));
            for claim in claims.as_array().into_iter().flatten() {
                let metric = claim["metric"].as_str().unwrap_or("");
                let Some(value) = claim["value"].as_f64() else {
                    continue;
                };
                if metric.is_empty() {
                    continue;
                }
                let period = claim["period"].as_str().unwrap_or("");
                let scope = crate::calculation::canonical_scope(
                    claim["scope"].as_str().unwrap_or(""),
                );
                existing
                    .entry(format!("{metric}@{period}#{scope}"))
                    .or_insert((value, owner.clone()));
            }
        }
    }
    let findings = args["findings"].as_array().cloned().unwrap_or_default();
    let mut seen: std::collections::BTreeMap<String, (f64, String)> =
        std::collections::BTreeMap::new();
    for finding in &findings {
        let fid = finding["findingId"]
            .as_str()
            .or_else(|| finding["id"].as_str())
            .unwrap_or("?");
        for claim in finding["claims"].as_array().into_iter().flatten() {
            let metric = claim["metric"].as_str().unwrap_or("");
            let value = claim["value"].as_f64();
            let unit = claim["unit"].as_str().unwrap_or("").trim();
            if metric.is_empty() {
                issues.push(format!("{fid}：claim 缺少 metric"));
            }
            if value.is_some() && unit.is_empty() {
                issues.push(format!(
                    "{fid}：指标 {metric} 有数值但未标注单位（元/万元/亿元/百分比/倍）"
                ));
            }
            if let (Some(v), false) = (value, metric.is_empty()) {
                let period = claim["period"].as_str().unwrap_or("");
                let scope = crate::calculation::canonical_scope(
                    claim["scope"].as_str().unwrap_or(""),
                );
                let key = format!("{metric}@{period}#{scope}");
                if let Some((old, owner)) = seen.get(&key) {
                    if (*old - v).abs() > 1e-9 {
                        issues.push(format!(
                            "{fid}：指标 {key} 与 {owner} 取值冲突（{v} vs {old}）；同期间同口径只能有一个值，不同口径请用 @period#scope 区分"
                        ));
                    }
                } else {
                    seen.insert(key.clone(), (v, fid.to_string()));
                }
                if let Some((old, owner)) = existing.get(&key) {
                    if (*old - v).abs() > 1e-9 {
                        issues.push(format!(
                            "{fid}：指标 {key} 与已确认结论 {owner} 冲突（{v} vs {old}）；如确需更正，请按修订流程替代原结论，不要静默改写"
                        ));
                    }
                }
            }
        }
    }
    issues
}

pub(crate) fn tool_submit_result(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role == "main" {
        bail!("af_submit_result is for child executions");
    }
    if args.get("findingReplacements").is_some() {
        bail!("findingReplacements 必须放在 revision.findingReplacements 内；顶层字段不会替换引用。请按该结构重试，不能仅在正文声明已替换");
    }
    if let Some(receipt)=scoped_work::existing_submission(&state.db.read_conn(),id)? {
        return Ok(receipt);
    }
    // Read-only mechanical precheck. Returns every problem at once so the agent
    // fixes them in one pass instead of discovering them one rejection at a time.
    // It never writes and never replaces the real submission's deeper checks.
    if args["precheck"] == true {
        let issues = precheck_submission(&state, id, args);
        return Ok(json!({
            "status": if issues.is_empty() { "PRECHECK_OK" } else { "PRECHECK_ISSUES" },
            "issues": issues,
            "count": issues.len(),
            "note": if issues.is_empty() {
                "机械预检通过；仍需正式提交以执行证据与契约校验。".to_string()
            } else {
                "以下为机械问题清单，请一次修正后重新预检或直接提交。".to_string()
            },
        }));
    }
    let mut incoming=args.clone();
    if let Some(object)=incoming.as_object_mut() {object.remove("_revisionAudit");}
    let composed=scoped_work::submission(state,id,&incoming)?;
    if incoming["previewOnly"] == true {
        if !composed["_revisionAudit"].is_object() { bail!("previewOnly 仅用于局部修订预览"); }
        return Ok(json!({"status":"PATCH_PREVIEW","content":composed["content"],"standardResponses":composed["standardResponses"],"revision":composed["_revisionAudit"],"note":"仅预览合并内容与完成条件，未提交、未创建结果；证据与契约仍会在正式提交时验证。"}));
    }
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
    let resolved_refs = validate_finding_references(state, id, &all_finding_refs)?;
    let mut referenced = Vec::new();
    let mut ref_seen = std::collections::BTreeSet::new();
    for fid in &refs {
        if !ref_seen.insert(fid) {
            bail!("重复 findingRefs {}", fid);
        }
        let row = resolved_refs
            .get(fid)
            .cloned()
            .ok_or_else(|| anyhow!("findingRefs {} 必须是本任务、本节点已确认且未被替代的结论", fid))?;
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
        let row = resolved_refs
            .get(fid)
            .ok_or_else(|| anyhow!("standardResponses.findingRefs {} 必须是本任务、本节点已确认且未被替代的结论", fid))?;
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
        let tx_dep_cache = build_dep_finding_cache(&tx.tx, &id.task_id, &id.execution_id)?;
        for fid in &all_finding_refs {
            if reusable_confirmed_finding_cached(
                &tx.tx,
                &id.task_id,
                &id.execution_id,
                tx_dep_cache.as_ref(),
                fid,
            )?
            .is_none()
            {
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
        if args["_revisionAudit"].is_object() {
            let review=get_json(&tx.tx,"SELECT id,rework_items FROM result_reviews WHERE task_id=? AND id=?",params![id.task_id,args["_revisionAudit"]["reviewId"].as_str().unwrap_or("")])?.ok_or_else(||anyhow!("退回记录已变化"))?;
            let current=scoped_work::effective_items(&tx.tx,&id.task_id,&review)?;
            if json!(crate::candidate::digest(&json!(current))) != args["_revisionAudit"]["scopeDigest"] { bail!("修订范围在提交期间已变化，请重新读取"); }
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
        // versions; their records and reviews remain for audit. A node id reused
        // by a later round is a different round's work, and that round's
        // accepted results stay untouched.
        let frozen = prior_round_result_ids(&tx.tx, &id.task_id)?;
        let superseded = get_all_json(
            &tx.tx,
            "SELECT id FROM execution_results WHERE task_id=? AND plan_node_id=? AND id<>? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
            params![id.task_id, execution.as_ref().and_then(|e| e["plan_node_id"].as_str()), result_id],
        )?;
        let superseded_ids: Vec<String> = superseded
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_string))
            .filter(|existing| !frozen.contains(existing))
            .collect();
        for existing in &superseded_ids {
            tx.tx.execute(
                "UPDATE execution_results SET review_state='SUPERSEDED', superseded_by=? WHERE id=? AND task_id=? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
                params![result_id, existing, id.task_id],
            )?;
        }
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
