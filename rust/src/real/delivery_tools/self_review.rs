// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

pub(crate) fn tool_review_result(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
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
    let expected_version = row["version"].as_i64().unwrap_or(0);
    let verified = {
        let conn = state.db.read_conn();
        verified_candidate(&conn, &id.task_id, &row)
    };
    let (integrity, candidate) = match verified {
        Ok(value) => value,
        Err(error) => {
            audit_integrity_failure(state, id, result_id, &error.to_string());
            return Err(error);
        }
    };
    let mut digest_errors: Vec<String> = Vec::new();
    if let Some(expected) = args["candidateDigest"].as_str() {
        let actual = row["candidate_digest"].as_str().unwrap_or("");
        if expected != actual {
            digest_errors.push(format!(
                "结果 {result_id} 的候选摘要与调用方预期不一致（预期 {expected}，当前 {actual}）"
            ));
        }
    }
    if let Some(expected) = args["contentDigest"].as_str() {
        let content: Value = row["content"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let actual = crate::candidate::legacy_content_digest(&content);
        if expected != actual {
            digest_errors.push(format!(
                "结果 {result_id} 的正文摘要与调用方预期不一致（预期 {expected}，当前 {actual}）"
            ));
        }
    }
    if !digest_errors.is_empty() {
        let error = anyhow!("CANDIDATE_INTEGRITY：{}", digest_errors.join("；"));
        audit_integrity_failure(state, id, result_id, &error.to_string());
        return Err(error);
    }
    if let Some(version) = args["resultVersion"].as_i64() {
        if version != expected_version {
            let error = anyhow!(
                "结果版本已变化（预期 v{}，当前 v{}），不能在该版本上作出验收结论",
                version,
                expected_version
            );
            audit_integrity_failure(state, id, result_id, &error.to_string());
            return Err(error);
        }
    }
    if decision != "rework" {
        let basis = {
            let conn = state.db.read_conn();
            result_basis_applicable(&conn, &id.task_id, &row)
        };
        if let Err(error) = basis {
            let error = anyhow!("CANDIDATE_INTEGRITY：{error}");
            audit_integrity_failure(state, id, result_id, &error.to_string());
            return Err(error);
        }
    }
    if row["delivery_mode"].as_str() == Some("SELF") {
        if decision != "rework" {
            bail!("这是主 Agent 自做并核验的结果，不适用委派验收；只能通过 decision=rework 打开修订，再重新自做交付并核验");
        }
        if row["review_state"].as_str() == Some("REWORK") {
            return Ok(json!({
                "status": "REWORK",
                "already": true,
                "reviewScope": "self_rework",
                "resultId": result_id,
            }));
        }
        if !matches!(
            row["review_state"].as_str(),
            Some("VERIFIED") | Some("ACCEPTED")
        ) {
            bail!(
                "结果 {} 当前状态为 {}，只有已核验的自做结果可以打开修订",
                result_id,
                row["review_state"].as_str().unwrap_or("缺失")
            );
        }
        let result_node = row["plan_node_id"].as_str().unwrap_or("").to_string();
        if result_node.is_empty() {
            bail!("无节点自做结果不能打开节点修订；请重新完成无节点自做交付");
        }
        let bound_contract = row["task_contract_id"].as_str().unwrap_or("").to_string();
        let bound_digest = row["standard_digest"].as_str().unwrap_or("").to_string();
        let spec = {
            let conn = state.db.read_conn();
            current_spec(&conn, &id.task_id, &result_node)?
        }
        .ok_or_else(|| {
            anyhow!(
                "结果 {} 绑定的节点 {} 不在当前计划中，不能打开修订",
                result_id,
                result_node
            )
        })?;
        if spec.mode != "self" || spec.assignee != "main" {
            bail!(
                "结果 {} 不是当前主 Agent 自做节点的有效结果，不能按 SELF 修订",
                result_id
            );
        }
        if !crate::task_contract::contract_is_current(&spec, &bound_contract, &bound_digest) {
            bail!(
                "SELF_RESULT_STALE_CONTRACT：结果 {} 绑定的契约已不是节点 {} 的当前契约（同名节点可能已更换范围）；旧结果不能重置当前节点",
                result_id,
                result_node
            );
        }
        let rework_items = args["reworkItems"].as_array().cloned().unwrap_or_default();
        if args["previewOnly"] == true {
            return Ok(json!({"status":"REVIEW_PREVIEW","reviewScope":"self_rework","resultId":result_id,"candidateDigest":row["candidate_digest"],"reworkItems":rework_items,"note":"自做结果预览未改变状态。"}));
        }
        if let Some(blocked)=scoped_work::revision_budget(state,id,&row,feedback)? { return Ok(blocked); }
        let review_id = new_id("review");
        let previous_review_id = row["review_record_id"].as_str().unwrap_or("").to_string();
        state.db.write(|tx| {
            validate_self_rework_in_tx(
                &tx.tx,
                &id.task_id,
                result_id,
                &result_node,
                expected_version,
                &bound_contract,
                &bound_digest,
            )?;
            let changed = tx.tx.execute(
                "UPDATE execution_results
                    SET review_state='REWORK', review_record_id=?
                  WHERE id=? AND task_id=? AND review_state IN ('VERIFIED','ACCEPTED')",
                params![review_id, result_id, id.task_id],
            )?;
            if changed == 0 {
                bail!("结果 {} 的核验状态已被其他操作改变，不能打开修订", result_id);
            }
            mark_deliveries_for_results(
                &tx.tx,
                &id.task_id,
                &[result_id.to_string()],
                "主 Agent 自做结果已打开修订，交付需要重新复核",
            )?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
                  WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND node_id=?",
                params![now(), id.task_id, id.task_id, result_node],
            )?;
            tx.tx.execute(
                "INSERT INTO result_reviews
                    (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at,result_version,contract_id,module_id,candidate_digest,candidate_schema,review_scope,binding_source,revision_reason,previous_review_id)
                 VALUES (?,?,?,?, 'rework', ?, '[]', ?, ?, ?, ?, ?, ?, ?, ?, 'self_rework', 'self_rework', 'self_revision', ?)",
                params![
                    review_id,
                    id.task_id,
                    result_id,
                    id.execution_id,
                    row["standard_digest"].as_str().unwrap_or(""),
                    serde_json::to_string(&rework_items)?,
                    feedback,
                    now(),
                    expected_version,
                    row["task_contract_id"].as_str().unwrap_or(""),
                    spec.module_id.clone(),
                    row["candidate_digest"].as_str().unwrap_or(""),
                    row["candidate_schema"].as_str().unwrap_or(""),
                    previous_review_id,
                ],
            )?;
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::agent(&id.execution_id, "main"),
                "result.reviewed",
                json!({
                    "resultId": result_id,
                    "reviewId": review_id,
                    "decision": "rework",
                    "reviewScope": "self_rework",
                    "nodeId": result_node,
                    "feedback": feedback,
                    "reworkItems": rework_items,
                    "resultVersion": expected_version,
                }),
            )?;
            Ok(())
        })?;
        let _ = refresh_assembly_stage(state, &id.task_id);
        return Ok(json!({
            "status": "REWORK",
            "already": false,
            "reviewScope": "self_rework",
            "resultId": result_id,
            "nodeId": result_node,
            "note": "旧自做结果已不可交付；请重新规划为专业或兜底角色执行，由主 Agent 验收。",
        }));
    }
    if decision != "rework" && row["review_state"].as_str() == Some("ACCEPTED") {
        let (applicable, reason) = result_applicability(&state.db.read_conn(), &id.task_id, result_id)?;
        if !applicable {
            bail!("RESULT_REVIEW_STALE：{}。重复 accept 不会更新冻结依赖；请对该结果 decision=rework，沿用原标准局部复核依赖后提交新版本，不重做未受影响内容", reason.unwrap_or_default());
        }
        return Ok(json!({ "status": "ACCEPTED", "already": true }));
    }
    if decision == "rework" && row["review_state"].as_str() == Some("REWORK") {
        return Ok(json!({ "status": "REWORK", "already": true }));
    }
    if decision != "rework" && row["review_state"].as_str() != Some("PENDING") {
        match row["review_state"].as_str() {
            Some("ACCEPTED") => return Ok(json!({ "status": "ACCEPTED", "already": true })),
            other => bail!(
                "结果 {} 当前状态为 {}，只有待验收提交可以接受",
                result_id,
                other.unwrap_or("缺失")
            ),
        }
    }
    // Only the newest submission of the execution can be reviewed: an older
    // version must not be accepted while a newer one is waiting.
    let newer: Option<String> = state.db.read(|c| {
        c.query_row(
            "SELECT id FROM execution_results WHERE execution_id=? AND version>? ORDER BY version DESC LIMIT 1",
            params![execution_id, row["version"].as_i64().unwrap_or(0)],
            |r| r.get(0),
        )
        .optional()
    })?;
    if let Some(newer) = newer {
        bail!(
            "该结果不是最新提交（最新为 {}）；请按最新版本验收，不能接受旧版本",
            newer
        );
    }
    let bound_digest = row["standard_digest"].as_str().unwrap_or("").to_string();
    let bound_contract = row["task_contract_id"].as_str().unwrap_or("").to_string();
    let result_node = row["plan_node_id"].as_str().unwrap_or("").to_string();
    // Review binds to the contract the result answered AND that contract must
    // still be the current one for its node. A historical contract kept for
    // audit cannot satisfy a newer plan.
    let spec = if bound_digest.is_empty() {
        // A contract-flow task must never accept a result through the legacy
        // path; only tasks persisted as legacy may.
        let conn = state.db.read_conn();
        require_contract_binding_for_flow(&conn, &id.task_id, &execution_id, "验收该结果")?;
        None
    } else {
        if result_node.is_empty() {
            bail!("结果未绑定计划节点，无法确认当前契约；请按当前计划重新委派");
        }
        let current = {
            let conn = state.db.read_conn();
            require_current_contract(
                &conn,
                &id.task_id,
                &result_node,
                &bound_contract,
                &bound_digest,
                "该结果",
            )?
        };
        let execution = execution_row(&state.db, &execution_id)?;
        if current.assignee != execution["role"].as_str().unwrap_or("") {
            bail!(
                "结果负责人 {} 与当前契约负责人 {} 不一致，不能验收",
                execution["role"].as_str().unwrap_or(""),
                current.assignee
            );
        }
        if decision != "rework" {
            require_current_execution(
                &state.db.read_conn(),
                &id.task_id,
                &result_node,
                &execution_id,
                "该结果",
            )?;
        }
        Some(current)
    };
    let (standard_reviews, rework_items) = match &spec {
        Some(spec) => {
            let (reviews, mut items) = crate::task_contract::validate_review(
                spec,
                decision,
                &args["standardReviews"],
                &args["reworkItems"],
                feedback,
            )?;
            if decision=="rework" && spec.basis["revisionPolicy"]=="targeted-patch-v1" {
                scoped_work::normalize_rework_items(&mut items);
                scoped_work::validate_new_targets(&serde_json::from_str::<Value>(row["content"].as_str().unwrap_or("{}"))?,&items)?;
            }
            if decision != "rework" {
                let responses: Vec<Value> =
                    serde_json::from_str(row["standard_responses"].as_str().unwrap_or("[]"))
                        .unwrap_or_default();
                // The author's self-assessment is evidence for review, not a
                // verdict. Main must decide each requirement from the frozen
                // submission and explain why an unmet/inapplicable response can
                // or cannot satisfy it. A scope waiver cannot be inferred here.
                // Dependency versions and the actual deliverable are rechecked
                // at acceptance, not only when the result was submitted.
                let dependency_refs: Vec<Value> = candidate
                    .as_ref()
                    .and_then(|candidate| candidate["dependencies"].as_array().cloned())
                    .unwrap_or_else(|| {
                        row["dependency_refs"]
                            .as_str()
                            .and_then(|raw| serde_json::from_str(raw).ok())
                            .unwrap_or_default()
                    });
                let expected: std::collections::BTreeSet<String> = spec.basis["deps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                let recorded: std::collections::BTreeSet<String> = dependency_refs
                    .iter()
                    .filter_map(|d| d["nodeId"].as_str().map(str::to_string))
                    .collect();
                if recorded != expected {
                    bail!(
                        "结果记录的依赖版本（{}）与当前标准（{}）不一致，需要基于当前依赖重新提交",
                        recorded.iter().cloned().collect::<Vec<_>>().join("、"),
                        expected.iter().cloned().collect::<Vec<_>>().join("、")
                    );
                }
                verify_dependency_refs(&state.db.read_conn(), &id.task_id, &dependency_refs)?;
                let mut claims = Vec::new();
                let mut text = vec![row["summary"].as_str().unwrap_or("").to_string()];
                let mut seen_findings = std::collections::BTreeSet::new();
                if let Some(candidate) = &candidate {
                    // A v2 review reads exactly the frozen basis; live findings
                    // were already checked for applicability above.
                    for finding in candidate["findings"].as_array().into_iter().flatten() {
                        if let Some(id) = finding["id"].as_str() {
                            seen_findings.insert(id.to_string());
                        }
                        text.push(finding["statement"].as_str().unwrap_or("").to_string());
                        claims.extend(
                            finding["claims"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default(),
                        );
                    }
                } else {
                    let bound = state.db.read(|c| {
                        get_all_json(
                            c,
                            "SELECT id,statement,claims FROM findings WHERE task_id=? AND result_id=? AND state='CONFIRMED'",
                            params![id.task_id, result_id],
                        )
                    })?;
                    for finding in bound {
                        if let Some(id) = finding["id"].as_str() {
                            seen_findings.insert(id.to_string());
                        }
                        text.push(finding["statement"].as_str().unwrap_or("").to_string());
                        claims.extend(
                            finding["claims"]
                                .as_str()
                                .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                                .unwrap_or_default(),
                        );
                    }
                }
                // Findings referenced by this result (top-level or per-standard,
                // including unchanged facts reused from an earlier version) are
                // read from the result's own reference list.
                for fid in result_finding_refs(&row) {
                    if !seen_findings.insert(fid.clone()) {
                        continue;
                    }
                    if let Some(candidate) = &candidate {
                        let finding = candidate["findings"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|finding| finding["id"].as_str() == Some(fid.as_str()))
                            .ok_or_else(|| {
                                anyhow!("结果引用的结论 {} 不在冻结候选快照中，不能接受", fid)
                            })?;
                        text.push(finding["statement"].as_str().unwrap_or("").to_string());
                        claims.extend(finding["claims"].as_array().cloned().unwrap_or_default());
                        continue;
                    }
                    let finding = state.db.read(|c| {
                        get_json(
                            c,
                            "SELECT statement,claims,state FROM findings WHERE id=? AND task_id=?",
                            params![fid, id.task_id],
                        )
                    })?;
                    let Some(finding) = finding else {
                        bail!("结果引用的结论 {} 不存在，不能接受", fid);
                    };
                    if finding["state"].as_str() != Some("CONFIRMED") {
                        bail!(
                            "结果引用的结论 {} 当前状态为 {}，已不再有效",
                            fid,
                            finding["state"].as_str().unwrap_or("缺失")
                        );
                    }
                    text.push(finding["statement"].as_str().unwrap_or("").to_string());
                    claims.extend(
                        finding["claims"]
                            .as_str()
                            .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
                            .unwrap_or_default(),
                    );
                }
                let result_content: Value =
                    serde_json::from_str(row["content"].as_str().unwrap_or("{}"))
                        .unwrap_or_else(|_| json!({}));
                if let Some(candidate) = &candidate {
                    verify_candidate_claim_consistency(&state.db.read_conn(), &id.task_id, result_id, candidate)?;
                    crate::delivery::render_module(&result_content, &candidate_render_claims(candidate))?;
                }
                verify_response_deliverables(
                    state,
                    &id.task_id,
                    &execution_id,
                    Some(spec.node_id.as_str()),
                    spec,
                    &responses,
                    row["summary"].as_str().unwrap_or(""),
                    &result_content,
                    &claims,
                    &text,
                    candidate.as_ref(),
                )?;
            }
            (reviews, items)
        }
        None => (Vec::new(), Vec::new()),
    };
    if args["previewOnly"] == true {
        return Ok(json!({"status":"REVIEW_PREVIEW","resultId":result_id,"candidateDigest":row["candidate_digest"],"reworkItems":rework_items,"targets":scoped_work::target_contexts(&serde_json::from_str::<Value>(row["content"].as_str().unwrap_or("{}"))?,&rework_items),"note":"仅校验和展示实际修改位置，未退回、未触发新执行。请核对修改是否覆盖正文、表格、状态和来源等关联位置。"}));
    }
    if decision == "rework" {
        if let Some(blocked)=scoped_work::revision_budget(state,id,&row,feedback)? { return Ok(blocked); }
    }
    let review_id = new_id("review");
    let review_module_id = spec.as_ref().and_then(|s| s.module_id.clone());
    let candidate_digest = row["candidate_digest"].as_str().unwrap_or("").to_string();
    let candidate_schema = row["candidate_schema"].as_str().unwrap_or("").to_string();
    let binding_source = integrity.source();
    let had_accept: i64 = if decision == "rework" {
        state.db.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM result_reviews WHERE result_id=? AND decision IN ('accept','self_verify')",
                params![result_id],
                |row| row.get(0),
            )
        })?
    } else {
        0
    };
    let revision_reason = (decision == "rework").then(|| {
        if had_accept > 0 || matches!(row["review_state"].as_str(), Some("ACCEPTED") | Some("VERIFIED"))
        {
            "post_acceptance".to_string()
        } else {
            "pre_acceptance".to_string()
        }
    });
    let previous_review_id = if decision == "rework" {
        row["review_record_id"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                state
                    .db
                    .read(|c| {
                        c.query_row(
                            "SELECT id FROM result_reviews WHERE result_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                            params![result_id],
                            |row| row.get(0),
                        )
                    })
                    .ok()
            })
    } else {
        None
    };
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
        let outcome = state.db.write(|tx| {
            let current = get_json(
                &tx.tx,
                "SELECT * FROM execution_results WHERE id=? AND task_id=?",
                params![result_id, id.task_id],
            )?
            .ok_or_else(|| anyhow!("结果 {result_id} 不存在"))?;
            if current["version"].as_i64() != Some(expected_version) {
                bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的版本已在审核期间变化");
            }
            let recheck = verify_result_integrity(&tx.tx, &id.task_id, &current)?;
            if recheck != integrity {
                bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的候选绑定在审核期间变化");
            }
            // Change the result state first: invalidation must observe REWORK,
            // not the still-valid state from before this transaction.
            let changed = tx.tx.execute(
                "UPDATE execution_results SET review_state='REWORK', review_record_id=? WHERE id=? AND review_state IN ('PENDING','ACCEPTED')",
                params![review_id, result_id],
            )?;
            if changed == 0 {
                bail!("结果 {} 的审核状态已被其他操作改变，不能按当前判断退回", result_id);
            }
            mark_deliveries_for_results(
                &tx.tx,
                &id.task_id,
                &[result_id.to_string()],
                "已验收模块被退回，交付需要重新复核",
            )?;
            tx.tx.execute("UPDATE executions SET status='REWORK', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?", params![now(), execution_id])?;
            tx.tx.execute(
                "UPDATE plan_nodes SET status='PENDING', execution_id=NULL, updated_at=?
                  WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND execution_id=?",
                params![now(), id.task_id, id.task_id, execution_id],
            )?;
            tx.tx.execute(
                "INSERT INTO result_reviews (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at,result_version,contract_id,module_id,candidate_digest,candidate_schema,review_scope,binding_source,revision_reason,previous_review_id)
                 VALUES (?,?,?,?, 'rework', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'delegated', ?, ?, ?)",
                params![review_id, id.task_id, result_id, id.execution_id, bound_digest, serde_json::to_string(&standard_reviews)?, serde_json::to_string(&rework_items)?, feedback, now(), expected_version, bound_contract, review_module_id, candidate_digest, candidate_schema, binding_source, revision_reason, previous_review_id],
            )?;
            tx.audit(&id.task_id, Some(&execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({ "resultId": result_id, "reviewId": review_id, "decision": "rework", "feedback": feedback, "standardDigest": bound_digest, "reworkItems": rework_items, "resultVersion": expected_version, "candidateDigest": candidate_digest, "revisionReason": revision_reason }))?;
            Ok(())
        });
        if let Err(error) = &outcome {
            if error.to_string().contains("CANDIDATE_INTEGRITY") {
                audit_integrity_failure(state, id, result_id, &error.to_string());
            }
        }
        outcome?;
        let _ = refresh_assembly_stage(state, &id.task_id);
        if let Some(p) = state.real.remove(&execution_id) {
            kill_and_reap(&p);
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
        let rework_brief = if rework_items.is_empty() {
            String::new()
        } else {
            format!(
                "\n逐项退回要求：\n{}",
                rework_items
                    .iter()
                    .map(|item| format!(
                        "- 标准 {}：位置 {}；问题：{}；预期修改：{}",
                        item["standardId"].as_str().unwrap_or(""),
                        item["location"].as_str().unwrap_or(""),
                        item["issue"].as_str().unwrap_or(""),
                        item["expectedChange"].as_str().unwrap_or("")
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        notify_main(
            state,
            &id.task_id,
            &format!(
                "【AF 返工通知】结果 {} 已被打回（execution {} / role {}），计划节点已恢复为 PENDING。请立即重新委派该节点，并把下面的验收意见作为本轮要求；不要结束本轮：\n{}{}",
                result_id, execution_id, role, feedback, rework_brief
            ),
        );
        return Ok(json!({
            "status": "REWORK",
            "reviewId": review_id,
            "standardDigest": bound_digest,
            "contractId": spec.as_ref().map(|s| s.contract_id.clone()),
            "reworkItems": rework_items,
        }));
    }
    let mut cascaded: Vec<Value> = Vec::new();
    let outcome = state.db.write(|tx| {
        let current = get_json(
            &tx.tx,
            "SELECT * FROM execution_results WHERE id=? AND task_id=?",
            params![result_id, id.task_id],
        )?
        .ok_or_else(|| anyhow!("结果 {result_id} 不存在"))?;
        if current["version"].as_i64() != Some(expected_version) {
            bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的版本已在审核期间变化");
        }
        let recheck = verify_result_integrity(&tx.tx, &id.task_id, &current)?;
        if recheck != integrity {
            bail!("CANDIDATE_INTEGRITY：结果 {result_id} 的候选绑定在审核期间变化");
        }
        result_basis_applicable(&tx.tx, &id.task_id, &current)
            .map_err(|error| anyhow!("CANDIDATE_INTEGRITY：{error}"))?;
        // Re-check the same conditions inside the write transaction: a plan or
        // upstream result may have changed between the read and this write.
        if spec.is_some() {
            require_current_contract(
                &tx.tx,
                &id.task_id,
                &result_node,
                &bound_contract,
                &bound_digest,
                "该结果",
            )?;
            let dependency_refs: Vec<Value> = row["dependency_refs"]
                .as_str()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            verify_dependency_refs(&tx.tx, &id.task_id, &dependency_refs)?;
        }
        let changed = tx.tx.execute(
            "UPDATE execution_results SET review_state='ACCEPTED', review_record_id=? WHERE id=? AND review_state='PENDING'",
            params![review_id, result_id],
        )?;
        if changed == 0 {
            bail!("结果 {} 不再是待验收状态，不能接受旧提交或重复验收", result_id);
        }
        tx.tx.execute("UPDATE executions SET status='ACCEPTED', run_state='IDLE', cleanup_state='RELEASED', updated_at=? WHERE id=?", params![now(), execution_id])?;
        tx.tx.execute("UPDATE plan_nodes SET status='DONE', updated_at=? WHERE task_id=? AND execution_id=?", params![now(), id.task_id, execution_id])?;
        // A local revision only reset the nodes it named. Now that the revised
        // content exists, decide by content whether the work built on the old
        // version still stands.
        cascaded = cascade_inapplicable_dependents(tx, &id.task_id, &result_node)?;
        tx.tx.execute(
            "INSERT INTO result_reviews (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at,result_version,contract_id,module_id,candidate_digest,candidate_schema,review_scope,binding_source,revision_reason,previous_review_id)
             VALUES (?,?,?,?, 'accept', ?, ?, '[]', ?, ?, ?, ?, ?, ?, ?, 'delegated', ?, NULL, NULL)",
            params![review_id, id.task_id, result_id, id.execution_id, bound_digest, serde_json::to_string(&standard_reviews)?, feedback, now(), expected_version, bound_contract, review_module_id, candidate_digest, candidate_schema, binding_source],
        )?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({ "resultId": result_id, "reviewId": review_id, "decision": "accept", "feedback": feedback, "standardDigest": bound_digest, "standardReviews": standard_reviews, "resultVersion": expected_version, "candidateDigest": candidate_digest }))?;
        let accepted = get_json(&tx.tx, "SELECT * FROM execution_results WHERE id=?", params![result_id])?.unwrap();
        let previous = get_all_json(&tx.tx, "SELECT * FROM execution_results WHERE task_id=? AND plan_node_id=? AND id<>? ORDER BY created_at DESC,rowid DESC", params![id.task_id,result_node,result_id])?;
        for old in previous {
            if convergence::presentation_equivalent(&tx.tx,&id.task_id,&old,&accepted).unwrap_or(false) {
                tx.audit(&id.task_id,Some(&execution_id),Actor::af(),"result.presentation_revision",
                    json!({"resultId":result_id,"previousResultId":old["id"],"businessUnchanged":true,"reason":"服务端核对冻结正文、数据、依据、标准和依赖均一致，仅图表展示属性不同；下游可继续引用历史版本"}))?;
                break;
            }
        }
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.accepted", json!({ "resultId": result_id }))?;
        tx.audit(&id.task_id, Some(&execution_id), Actor::af(), "execution.released", json!({ "reason": "accepted" }))?;
        Ok(())
    });
    if let Err(error) = &outcome {
        if error.to_string().contains("CANDIDATE_INTEGRITY") {
            audit_integrity_failure(state, id, result_id, &error.to_string());
        }
    }
    outcome?;
    let _ = refresh_assembly_stage(state, &id.task_id);
    if let Some(p) = state.real.remove(&execution_id) {
        kill_and_reap(&p);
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
    if !cascaded.is_empty() {
        notify_main(
            state,
            &id.task_id,
            &format!(
                "【AF 依赖失效通知】结果 {} 的内容与上游旧版本不再等价，下列节点已恢复为 PENDING，其旧结果保留为 STALE 供对照，交付已标记需复核：{}。请重新委派这些节点，未列出的下游节点不受影响。",
                result_id,
                cascaded
                    .iter()
                    .map(|item| format!("{}（{}）", item["nodeId"].as_str().unwrap_or(""), item["reason"].as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join("；")
            ),
        );
    }
    // result.reviewed is durable. The existing supervisor compensates after
    // process exit or restart; no delayed in-memory notification can be lost.
    Ok(json!({
        "status": "ACCEPTED",
        "reviewId": review_id,
        "standardDigest": bound_digest,
        "contractId": spec.as_ref().map(|s| s.contract_id.clone()),
        "standardReviews": standard_reviews,
        "downstreamInvalidated": cascaded,
    }))
}
