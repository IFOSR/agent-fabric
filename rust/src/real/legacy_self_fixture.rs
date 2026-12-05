// Historical artifact fixtures only. No production entry point can create SELF results.
#[cfg(test)]
pub(crate) fn seed_legacy_self_result(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_deliver_self is main-only");
    }
    let summary = args["summary"].as_str().unwrap_or("").trim();
    if summary.is_empty() {
        bail!("summary required：请说明本次自做交付的范围与结果");
    }
    let limited_reason = args["limitedReason"].as_str().unwrap_or("").trim();
    let content = args.get("content").cloned().unwrap_or_else(|| json!({}));
    if !content.is_object() {
        bail!("content 必须是对象（正文、结构化数据、表格、图表或检查结果）");
    }
    if content.to_string().chars().count() > 200_000 {
        bail!("content 超过 200000 字符上限；请拆分模块或精简正文");
    }
    let node_id = args["nodeId"].as_str().unwrap_or("").trim();
    let spec = if node_id.is_empty() {
        require_lightweight_self_path(&state.db.read_conn(), &id.task_id)?;
        None
    } else {
        let spec = {
            let conn = state.db.read_conn();
            crate::task_contract::load_spec(&conn, &id.task_id, node_id)?
        };
        let Some(spec) = spec else {
            bail!(
                "节点 {} 不在当前计划的契约中，不能按自做交付；简单任务可省略 nodeId 直接记录自做核验",
                node_id
            );
        };
        if spec.mode != "self" || spec.assignee != "main" {
            bail!(
                "节点 {} 由 {} 负责（{}），不能作为主 Agent 自做交付；请按原方式委派并验收",
                node_id,
                spec.assignee,
                spec.mode
            );
        }
        let blocker = {
            let conn = state.db.read_conn();
            dependency_blocker(&conn, &id.task_id, node_id)?
        };
        if let Some(blocker) = blocker {
            bail!("不能完成 {}：{}", node_id, blocker);
        }
        Some(spec)
    };
    let self_node = spec.as_ref().map(|spec| spec.node_id.as_str());
    let content = resolve_content_claims(state, &id.task_id, self_node, &content, args)?;
    // A plan-less self delivery must still record and justify its assignment:
    // "no plan" is not "no assignment decision".
    let lightweight_assignment = if spec.is_none() {
        let effective = state
            .scenarios
            .for_task(&id.task_id)
            .map_err(|e| anyhow!(e.message))?
            .ok_or_else(|| anyhow!("task scenario definition missing"))?;
        let record = crate::task_contract::lightweight_assignment(&effective, args)?;
        validate_takeover_record(
            state,
            &id.task_id,
            None,
            "轻量自做（无节点）",
            &record,
            &std::collections::BTreeMap::new(),
            None,
        )?;
        Some(record)
    } else {
        None
    };
    let (standard_responses, standard_digest) = match &spec {
        Some(spec) => (
            crate::task_contract::validate_responses_with(
                spec,
                &args["standardResponses"],
                !limited_reason.is_empty(),
            )?,
            spec.standard_digest.clone(),
        ),
        None => {
            let scope = args["scope"].as_str().unwrap_or(summary);
            (
                Vec::new(),
                crate::scenario::digest_text(
                    &json!({"mode": "self", "scope": scope, "nodeId": node_id}).to_string(),
                ),
            )
        }
    };
    let dependency_refs = match &spec {
        Some(spec) => dependency_refs_for(state, &id.task_id, spec)?,
        None => Vec::new(),
    };
    let evidence_refs: Vec<String> = args["evidenceRefs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    for evidence in &evidence_refs {
        if state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM evidence WHERE id=? AND task_id=?",
                params![evidence, id.task_id],
                |r| r.get::<_, i64>(0),
            )
        })? == 0
        {
            bail!("自做核验引用的证据 {} 不存在", evidence);
        }
    }
    let unresolved: Vec<String> = args["unresolved"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let finding_refs: Vec<String> = args["findingRefs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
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
            bail!("自做核验引用的产物 {} 不存在", artifact);
        }
    }
    let mut findings = Vec::new();
    let mut finding_claims = Vec::new();
    let mut finding_text = Vec::new();
    for fid in &finding_refs {
        let row = state.db.read(|c| {
            reusable_confirmed_finding_in_node(c, &id.task_id, &id.execution_id, self_node, fid)
        })?
        .ok_or_else(|| anyhow!("findingRefs {} 必须是本任务、本节点已确认且未被替代的结论", fid))?;
        findings.push(row["key"].as_str().unwrap_or("").to_string());
        finding_text.push(row["statement"].as_str().unwrap_or("").to_string());
        finding_claims.extend(
            row["claims"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                .unwrap_or_default(),
        );
    }
    // Per-standard references are part of the result graph, not a separate
    // annotation: validate them the same way as top-level refs.
    let mut all_finding_refs = finding_refs.clone();
    for response in &standard_responses {
        for fid in response["findingRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !all_finding_refs.iter().any(|existing| existing == fid) {
                all_finding_refs.push(fid.to_string());
            }
        }
    }
    for fid in &all_finding_refs {
        if finding_refs.contains(fid) {
            continue;
        }
        let row = state.db.read(|c| {
            reusable_confirmed_finding_in_node(
                c,
                &id.task_id,
                &id.execution_id,
                self_node,
                fid,
            )
        })?
        .ok_or_else(|| anyhow!("standardResponses.findingRefs {} 必须是本任务、本节点已确认且未被替代的结论", fid))?;
        let key = row["key"].as_str().unwrap_or("").to_string();
        if !findings.contains(&key) {
            findings.push(key);
        }
        finding_text.push(row["statement"].as_str().unwrap_or("").to_string());
        finding_claims.extend(
            row["claims"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                .unwrap_or_default(),
        );
    }
    if let Some(spec) = &spec {
        verify_response_deliverables(
            state,
            &id.task_id,
            &id.execution_id,
            self_node,
            spec,
            &standard_responses,
            summary,
            &content,
            &finding_claims,
            &finding_text,
            None,
        )?;
    } else {
        verify_content_numbers(state, &id.task_id, &content, &finding_claims)?;
    }
    verify_content_numbers(state, &id.task_id, &content, &finding_claims)?;
    if let Some(spec) = &spec {
        for standard in &spec.standards {
            if standard_responses.iter().any(|r| r["standardId"] == standard.id && r["status"] == "met") {
                for metric in &standard.metrics {
                    if !finding_claims.iter().any(|c| c["metric"].as_str() == Some(metric)) {
                        bail!("历史核验结果缺少指标 {}",metric);
                    }
                }
            }
        }
    }
    let contract_id = match &spec {
        Some(spec) => spec.contract_id.clone(),
        None => crate::task_contract::contract_id(&id.task_id, "", &standard_digest),
    };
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
    if let Some(record) = &lightweight_assignment {
        frozen["assignment"] = record.clone();
    }
    let result_id = new_id("res");
    let review_id = new_id("review");
    let requirement = state.db.requirement_version(&id.task_id)?;
    // Historical SELF fixtures remain readable, but no runtime tool creates them.
    frozen["candidate"]["reviewPolicy"] = json!("legacy-self");
    frozen["candidateDigest"] = json!(crate::candidate::candidate_digest(&frozen["candidate"]));
    let standard_reviews: Vec<Value> = standard_responses.iter()
        .filter(|r| r["status"] == "met" || r["status"] == "not_applicable")
        .map(|r| json!({"standardId":r["standardId"],"verdict":"pass","basis":r["location"],"note":r["note"]}))
        .collect();
    let verification_note = args["verificationNote"].as_str().unwrap_or(summary);
    state.db.write(|tx| {
        // Re-check the mutable preconditions inside the same write transaction.
        if let Some(spec) = &spec {
            require_current_contract(
                &tx.tx,
                &id.task_id,
                &spec.node_id,
                &spec.contract_id,
                &spec.standard_digest,
                "本次自做结果",
            )?;
            if let Some(blocker) = dependency_blocker(&tx.tx, &id.task_id, &spec.node_id)? {
                bail!("不能完成 {}：{}", spec.node_id, blocker);
            }
        } else {
            require_lightweight_self_path(&tx.tx, &id.task_id)?;
        }
        let live_requirement: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        if live_requirement != requirement {
            bail!("需求在自做核验过程中已变化，请按当前需求重新提交");
        }
        for fid in &all_finding_refs {
            if reusable_confirmed_finding_in_node(
                &tx.tx,
                &id.task_id,
                &id.execution_id,
                spec.as_ref().map(|spec| spec.node_id.as_str()),
                fid,
            )?
            .is_none()
            {
                bail!("findingRefs {} 在写入前已失效或被其他操作改变", fid);
            }
        }
        let version: i64 = tx.tx.query_row(
            "SELECT COALESCE(MAX(version),0)+1 FROM execution_results WHERE execution_id=?",
            params![id.execution_id],
            |row| row.get(0),
        )?;
        let node_param = if node_id.is_empty() { None } else { Some(node_id) };
        let (revision_of, revision_reason, previous_review_id) =
            revision_context(&tx.tx, &id.task_id, node_param, &contract_id)?;
        let candidate_digest = frozen["candidateDigest"].as_str().unwrap_or("").to_string();
        let candidate_schema = frozen["candidateSchema"].as_str().unwrap_or("").to_string();
        tx.tx.execute(
            "INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,review_record_id,standard_digest,task_contract_id,finding_refs,content,frozen,revision_of,standard_responses,dependency_refs,delivery_mode,plan_node_id,created_at,candidate_digest,candidate_schema,binding_source,revision_reason,previous_review_id)
             VALUES (?,?,?,?,?,?,?, ?, ?, ?, 'VERIFIED', ?, ?, ?, ?, ?, ?, ?, ?, ?, 'SELF', ?, ?, ?, ?, 'submitted', ?, ?)",
            params![result_id, id.task_id, id.execution_id, version, requirement, summary, serde_json::to_string(&findings)?, serde_json::to_string(&artifact_refs)?, serde_json::to_string(&evidence_refs)?, serde_json::to_string(&unresolved)?, review_id, standard_digest, contract_id, serde_json::to_string(&all_finding_refs)?, content.to_string(), frozen.to_string(), revision_of, serde_json::to_string(&standard_responses)?, serde_json::to_string(&dependency_refs)?, node_param, now(), candidate_digest, candidate_schema, revision_reason, previous_review_id],
        )?;
        let final_requirement: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |row| row.get(0),
        )?;
        if final_requirement != requirement {
            bail!("需求在自做结果写入期间已变化，请按当前需求重新提交");
        }
        tx.tx.execute(
            "INSERT INTO result_reviews (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at,result_version,contract_id,module_id,candidate_digest,candidate_schema,review_scope,binding_source,revision_reason,previous_review_id)
             VALUES (?,?,?,?, 'self_verify', ?, ?, '[]', ?, ?, ?, ?, ?, ?, ?, 'self_verify', 'verified', ?, ?)",
            params![review_id, id.task_id, result_id, id.execution_id, standard_digest, serde_json::to_string(&standard_reviews)?, verification_note, now(), version, contract_id, spec.as_ref().and_then(|s| s.module_id.clone()), candidate_digest, candidate_schema, revision_reason, previous_review_id],
        )?;
        if !node_id.is_empty() {
            // A revised self delivery supersedes the applicability of its older
            // versions; history and reviews are retained.
            let superseded = get_all_json(
                &tx.tx,
                "SELECT id FROM execution_results WHERE task_id=? AND plan_node_id=? AND id<>? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
                params![id.task_id, node_id, result_id],
            )?;
            let superseded_ids: Vec<String> = superseded
                .iter()
                .filter_map(|row| row["id"].as_str().map(str::to_string))
                .collect();
            tx.tx.execute(
                "UPDATE execution_results SET review_state='SUPERSEDED', superseded_by=? WHERE task_id=? AND plan_node_id=? AND id<>? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
                params![result_id, id.task_id, node_id, result_id],
            )?;
            mark_deliveries_for_results(
                &tx.tx,
                &id.task_id,
                &superseded_ids,
                "自做模块已提交新版本，交付需要复核",
            )?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![now(), id.task_id, node_id, id.task_id],
            )?;
        } else {
            tx.tx.execute(
                "UPDATE execution_results SET review_state='SUPERSEDED', superseded_by=? WHERE task_id=? AND plan_node_id IS NULL AND delivery_mode='SELF' AND id<>? AND review_state IN ('PENDING','ACCEPTED','VERIFIED')",
                params![result_id, id.task_id, result_id],
            )?;
            revalidate_task_deliveries(&tx.tx, &id.task_id)?;
        }
        for fid in &all_finding_refs {
            tx.tx.execute(
                "UPDATE findings SET result_id=? WHERE id=? AND task_id=? AND execution_id=? AND result_id IS NULL",
                params![result_id, fid, id.task_id, id.execution_id],
            )?;
        }
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "result.self_verified", json!({
            "resultId": result_id,
            "reviewId": review_id,
            "nodeId": node_id,
            "standardDigest": standard_digest,
            "standardResponses": standard_responses,
            "dependencyRefs": dependency_refs,
            "verificationNote": verification_note,
            "assignment": lightweight_assignment,
        }))?;
        Ok(())
    })?;
    let _ = refresh_assembly_stage(state, &id.task_id);
    Ok(json!({
        "resultId": result_id,
        "status": "VERIFIED",
        "deliveryMode": "SELF",
        "standardDigest": standard_digest,
        "contractId": contract_id,
        "standardResponses": standard_responses,
        "dependencyRefs": dependency_refs,
        "assignment": lightweight_assignment,
        "note": "自做内容已按同一标准核验并记录；这表示主 Agent 自行完成并核验，不是独立审核。",
    }))
}
