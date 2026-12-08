// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

pub(crate) fn tool_deliver(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_deliver is main-only");
    }
    let form = crate::delivery::normalize_form(args["form"].as_str().unwrap_or(""))?;
    let is_document = crate::delivery::is_document(&form);
    if is_document {
        // A Q&A round may still read, calculate and answer, but it must not
        // assemble a report: that path requires module standards and review.
        crate::intent::guard_report_flow(state, id, "af_deliver(document)")?;
    }
    let delivery_flow = task_delivery_flow(state, &id.task_id)?.0;
    let has_planned_work: bool = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?))",
                params![id.task_id, id.task_id],
                |row| row.get::<_, i64>(0),
            )
        })
        .unwrap_or(0)
        > 0;
    let answer_intent = crate::intent::round_intent(&state.db.read_conn(), &id.task_id)
        .map(|intent| intent == crate::intent::RoundIntent::Answer)
        .unwrap_or(false);
    let demand_driven_form = matches!(form.as_str(), "answer" | "calculation" | "material_check")
        && (scoped_work::focused_plan(&state.db.read_conn(), &id.task_id)?
            || (has_planned_work
                && state
                    .scenarios
                    .for_task(&id.task_id)
                    .ok()
                    .flatten()
                    .and_then(|e| e.build_report.as_ref().map(|r| r.plan.coverage.clone()))
                    .is_some_and(|cov| cov != "full")));
    // A question rounds answers directly: the frozen build's document forms
    // must not turn a three-sentence answer into an impossible delivery.
    let answer_round_allows_answer = answer_intent && form == "answer";
    if delivery_flow == "module" && !is_document && !demand_driven_form && !answer_round_allows_answer {
        let forms = build_delivery_forms(&state.db.read_conn(), &id.task_id)?;
        if !forms.iter().any(|allowed| allowed == &form) {
            bail!(
                "DELIVERY_FORM_NOT_SUPPORTED：冻结构建未允许 {} 交付；可用形式：{}。如果确实需要报告，请使用文档交付并采用已验收模块",
                form,
                forms.join(" / ")
            );
        }
    }
    refresh_assembly_stage(state, &id.task_id)?;
    if is_document {
        require_active_assembly_stage(state, &id.task_id, "文档交付")?;
    } else {
        let conn = state.db.read_conn();
        require_assembly_not_invalidated(&conn, &id.task_id, "非文档交付")?;
    }
    let title = args["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(match form.as_str() {
            "answer" => "直接答复",
            "calculation" => "计算结果",
            "material_check" => "材料检查",
            "operation" => "操作回执",
            _ => "交付文档",
        })
        .to_string();
    if title.contains('\n') || title.contains('\r') || title.chars().count() > 200 {
        bail!("交付标题必须是单行纯文本（不超过 200 字符），不能插入 Markdown 标题或业务正文");
    }
    if let Some(sections) = args["sections"].as_array() {
        for section in sections {
            if section["title"].as_str().is_some_and(|value| {
                value.contains('\n') || value.contains('\r') || value.chars().count() > 200
            }) {
                bail!("章节标题必须是单行纯文本，不能插入业务正文");
            }
        }
    }
    let mut result_ids: Vec<String> = args["resultIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    // Chapter groups already explicitly select results. When no top-level list
    // was supplied, use their ordered union rather than treating the document
    // as adopting nothing. All normal identity, review and coverage gates apply.
    if is_document && args.get("resultIds").is_none() {
        for result in args["sections"].as_array().into_iter().flatten()
            .flat_map(|section| section["resultIds"].as_array().into_iter().flatten()) {
            let rid = result.as_str().ok_or_else(|| anyhow!("sections.resultIds 必须为结果 ID 字符串"))?;
            if !result_ids.iter().any(|existing| existing == rid) { result_ids.push(rid.to_owned()); }
        }
    }
    let mut adopted = Vec::new();
    let mut contents = Vec::new();
    let mut all_claims: Vec<Value> = Vec::new();
    let mut adopted_claims: Vec<(String, Vec<Value>)> = Vec::new();
    {
        let conn = state.db.read_conn();
        let mut seen = std::collections::BTreeSet::new();
        for rid in &result_ids {
            if !seen.insert(rid.clone()) {
                bail!("resultIds 重复：{}", rid);
            }
            let (snapshot, claims, content) = adopted_result(&conn, &id.task_id, rid)?;
            all_claims.extend(claims.clone());
            let candidate = get_json(&conn, "SELECT * FROM execution_results WHERE id=? AND task_id=?", params![rid, id.task_id])?
                .map(|row| verified_candidate(&conn, &id.task_id, &row)).transpose()?
                .and_then(|(_, candidate)| candidate);
            adopted_claims.push((rid.clone(), candidate.as_ref().map(candidate_conflict_claims).unwrap_or(claims)));
            adopted.push(snapshot);
            contents.push(content);
        }
        delivery_gate(&conn, &id.task_id, &form, &adopted)?;
    }
    let title = crate::report::render_claim_text(&title, &all_claims)?;
    let assumptions = registered_calculation_assumptions(&state.db.read_conn(), &id.task_id)?;
    let conflicts = crate::delivery::claim_conflicts_with_assumptions(&adopted_claims, &assumptions);
    if !conflicts.is_empty() {
        bail!(
            "组装发现跨模块业务冲突，不能以交付形式发布；请退回责任模块修订：{}",
            serde_json::to_string(&conflicts).unwrap_or_default()
        );
    }
    let limited_reasons: Vec<Value> = adopted
        .iter()
        .filter_map(|row| {
            row["limitedReason"]
                .as_str()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(|reason| {
                    json!({
                        "resultId": row["resultId"],
                        "nodeId": row["nodeId"],
                        "reason": reason,
                    })
                })
        })
        .collect();
    let limited = !limited_reasons.is_empty();
    let limited_review_reason = limited.then(|| {
        crate::domain::adapter::business_text(crate::domain::adapter::BusinessText::RestrictedDelivery).replace("{}", &limited_reasons
            .iter().filter_map(|item| item["reason"].as_str()).collect::<Vec<_>>().join("；"))
    });

    let note = match args["note"].as_str() {
        Some(text) => json!(crate::report::render_claim_text(text, &all_claims)?),
        None => args["note"].clone(),
    };
    let mut content = json!({"note": note});
    let mut receipt_snapshot = Value::Null;
    let mut polished_markdown: Option<String> = None;
    match form.as_str() {
        "answer" => {
            let text = args["text"].as_str().unwrap_or("").trim();
            if text.is_empty() {
                bail!("answer 交付需要 text（直接答复内容）");
            }
            let text = crate::report::render_claim_text(text, &all_claims)?;
            // Lightweight answers use the same factual gate as module content.
            // Omitting resultIds must not allow invented business values.
            verify_content_numbers(
                state,
                &id.task_id,
                &json!({"body":text,"allowedLiterals":args["allowedLiterals"]}),
                &all_claims,
            )?;
            content["text"] = json!(text);
        }
        "calculation" => {
            let has_claim = adopted_claims.iter().any(|(_, claims)| !claims.is_empty());
            if result_ids.is_empty() || !has_claim {
                bail!(
                    "calculation 交付必须引用已验收/已核验的计算结果（含已确认指标）；不能只写说明文字"
                );
            }
            if args.get("text").is_some_and(|value| !value.is_null())
                || args.get("data").is_some_and(|value| !value.is_null())
            {
                bail!(
                    "calculation 交付从冻结结果生成，不接受另行传入 text/data；如需改变数值或解释，请修订并重新验收模块"
                );
            }
            let mut data = serde_json::Map::new();
            for item in &contents {
                if let Some(object) = item["data"].as_object() {
                    for (key, value) in object {
                        data.insert(key.clone(), value.clone());
                    }
                }
            }
            data.insert(
                "metrics".into(),
                json!(all_claims
                    .iter()
                    .map(|claim| json!({
                        "metric": claim["metric"],
                        "value": claim["value"],
                        "unit": claim["unit"],
                        "entity": claim["entity"],
                        "period": claim["period"],
                        "scope": claim["scope"],
                    }))
                    .collect::<Vec<_>>()),
            );
            content["data"] = Value::Object(data);
            // Preserve the verified explanation (formula, inputs and limits),
            // rather than reducing a calculation to an unexplained metric list.
            content["explanations"] = json!(contents
                .iter()
                .filter_map(|item| item["body"].as_str())
                .filter(|body| !body.trim().is_empty())
                .collect::<Vec<_>>());
        }
        "material_check" => {
            if !result_ids.is_empty() {
                if args["checks"]
                    .as_array()
                    .is_some_and(|checks| !checks.is_empty())
                {
                    bail!("material_check 已引用模块结果时，检查项应从模块内容生成，不接受另行传入 checks");
                }
                let mut compiled = Vec::new();
                for item in &contents {
                    for check in item["checks"].as_array().into_iter().flatten() {
                        compiled.push(check.clone());
                    }
                    if item["check"].is_object() {
                        compiled.push(item["check"].clone());
                    }
                }
                if compiled.is_empty() {
                    bail!("材料检查模块没有提交 checks/check 结果，不能作为检查交付");
                }
                content["checks"] = json!(compiled);
            } else {
                let checks = args["checks"]
                    .as_array()
                    .filter(|checks| !checks.is_empty())
                    .ok_or_else(|| {
                        anyhow!("material_check 交付必须引用已完成的检查结果或提供 checks 清单")
                    })?;
                verify_content_numbers(
                    state,
                    &id.task_id,
                    &json!({"checks":checks,"allowedLiterals":args["allowedLiterals"]}),
                    &[],
                )?;
                content["checks"] = json!(checks);
            }
        }
        "operation" => {
            let receipt = operation_receipt(&state.db.read_conn(), &id.task_id, args)?;
            receipt_snapshot = receipt.clone();
            content["receipt"] = receipt;
        }
        "document" | "report" => {
            if result_ids.is_empty() {
                bail!("{} 交付必须采用已定稿模块结果（resultIds）", form);
            }
            let has_polished = args["polishedMarkdown"]
                .as_str()
                .map(str::trim)
                .is_some_and(|text| !text.is_empty());
            if args.get("text").is_some_and(|t| !t.is_null()) && !has_polished {
                bail!("文档交付不允许另行撰写业务正文；请把结论作为模块交付并通过 resultIds 采用（如需统一润色成稿请传 polishedMarkdown，摘要请放在 note）");
            }
            if let Some(raw) = args["polishedMarkdown"]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
            {
                let text = crate::report::render_claim_text(raw, &all_claims)?;
                // Readers must never see framework identifiers. Report them so
                // the coordinator can clean the draft instead of shipping it.
                // Note: polishedMarkdown is already bounded by the frozen
                // ACCEPTED module results in `resultIds` (every module's own
                // numbers were verified before acceptance); do not run a rigid
                // lexical number scanner over polished prose, which forces the
                // model to replace Arabic numerals with Chinese words ("一点五倍")!
                let leaks = machine_identifier_leaks(&text);
                if !leaks.is_empty() {
                    bail!(
                        "最终报告正文仍含内部机器标识：{}；请在对外正文中移除（审计信息保存在白盒溯源中，不需要写进报告）",
                        leaks.join("、")
                    );
                }
                content["polished"] = json!(true);
                polished_markdown = Some(text);
            }
        }
        _ => unreachable!(),
    }
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario missing"))?;
    let effective = apply_report_type(effective.as_ref(), args)?;
    // Semantic report-shape check (D4 / P1-1): intents covered, sequence intact,
    // no internal identifiers. Only formal documents are checked; an answer is
    // a conversational reply and must not be forced through report structure.
    if is_document {
        if let (Some(shape), Some(text)) = (
            effective.delivery.report_shape.as_ref(),
            polished_markdown.as_deref(),
        ) {
            let issues = crate::report_shape::validate(text, shape);
            let blocking: Vec<_> = issues.iter().filter(|i| i.is_blocking()).collect();
            if !blocking.is_empty() {
                let detail = blocking
                    .iter()
                    .map(|i| format!("[{}] {}", i.intent, i.message))
                    .collect::<Vec<_>>()
                    .join("；");
                bail!(
                    "最终报告未通过形态校验：{}。请定点补全缺失内容或修正顺序后重新交付，不要整篇重写。",
                    detail
                );
            }
        }
    }
    let (markdown, sections_meta, references) = if is_document && delivery_flow == "module" {
        let explicit = args["sections"]
            .as_array()
            .is_some_and(|sections| !sections.is_empty());
        let document_sections = if explicit {
            args["sections"].clone()
        } else {
            default_document_sections(state, &id.task_id, &effective, &adopted)?
        };
        let document_sections = normalize_document_sections(&document_sections, &effective);
        verify_document_sections(state, &id.task_id, &document_sections, &adopted)?;
        let (markdown, adopted_meta, references) = assemble_delivery_document(
            state,
            &id.task_id,
            &title,
            &document_sections,
            &adopted,
            &contents,
            &adopted_claims,
        )?;
        verify_document_metric_values(state, &id.task_id, &adopted, &adopted_claims, &contents)?;
        let sections: Vec<Value> = document_sections
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, section)| {
                let ids: Vec<String> = section["resultIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                let sections_findings: Vec<String> = adopted_meta
                    .iter()
                    .filter(|item| ids.iter().any(|id| item["resultId"].as_str() == Some(id)))
                    .flat_map(|item| {
                        item["findingIds"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|fid| fid.as_str().map(str::to_string))
                    })
                    .collect();
                json!({
                    "key": format!("m{}", index + 1),
                    "title": section["title"],
                    "status": "done",
                    "findingIds": sections_findings,
                    "resultIds": ids,
                })
            })
            .collect();
        content["sections"] = json!(sections);
        content["markdownDigest"] = json!(crate::scenario::digest_text(&markdown));
        verify_document_template(state, &id.task_id, &effective, &adopted, &contents)?;
        (markdown, sections, references)
    } else if is_document {
        let (markdown, adopted_meta, references) = assemble_delivery_document(
            state,
            &id.task_id,
            &title,
            &args["sections"],
            &adopted,
            &contents,
            &adopted_claims,
        )?;
        verify_document_metric_values(state, &id.task_id, &adopted, &adopted_claims, &contents)?;
        let sections: Vec<Value> = args["sections"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, section)| {
                let ids: Vec<String> = section["resultIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                let sections_findings: Vec<String> = adopted_meta
                    .iter()
                    .filter(|item| ids.iter().any(|id| item["resultId"].as_str() == Some(id)))
                    .flat_map(|item| {
                        item["findingIds"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|fid| fid.as_str().map(str::to_string))
                    })
                    .collect();
                json!({
                    "key": format!("m{}", index + 1),
                    "title": section["title"],
                    "status": "done",
                    "findingIds": sections_findings,
                    "resultIds": ids,
                })
            })
            .collect();
        content["sections"] = json!(sections);
        content["markdownDigest"] = json!(crate::scenario::digest_text(&markdown));
        verify_document_template(state, &id.task_id, &effective, &adopted, &contents)?;
        (markdown, sections, references)
    } else {
        (String::new(), Vec::new(), Vec::new())
    };
    // A polished, human-readable draft replaces the assembled body for the
    // reader, while the adopted sections/references remain the audit trail.
    // Even without an explicit polished draft, sanitize internal identifiers
    // out of the reader-facing markdown while keeping full provenance in audit.
    let markdown = if let Some(text) = polished_markdown {
        content["polishedDigest"] = json!(crate::scenario::digest_text(&text));
        text
    } else if is_document && !markdown.is_empty() {
        sanitize_reader_markdown(&markdown)
    } else {
        markdown
    };
    if is_document && !markdown.is_empty() {
        content["markdownDigest"] = json!(crate::scenario::digest_text(&markdown));
    }
    if limited {
        content["limited"] = json!(true);
        content["limitedReasons"] = json!(limited_reasons);
    }
    let requirement_version = state.db.requirement_version(&id.task_id)?;
    let plan_version = task_row(&state.db, &id.task_id)?["plan_version"].clone();
    let source_message_id = state.db.read(|conn| {
        Ok(get_json(
            conn,
            "SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1",
            params![id.task_id],
        )?
        .map(|row| row["id"].clone())
        .unwrap_or(Value::Null))
    })?;
    let snapshot = json!({
        "form": form,
        "limited": limited,
        "limitedReasons": limited_reasons,
        "adopted": adopted,
        "references": references,
        "scenario": {
            "revisionId": effective.revision_id,
            "digest": effective.digest,
            "templateDigest": crate::scenario::digest_text(&format!("{}\n{}", effective.delivery.template, effective.delivery.summary)),
        },
        "requirementVersion": requirement_version,
        "planVersion": plan_version,
        "sourceMessageId": source_message_id,
        "receipt": receipt_snapshot,
        "conflicts": [],
    });
    let digest = crate::scenario::digest_text(
        &json!({"form": form, "title": title, "content": content, "snapshot": snapshot})
            .to_string(),
    );
    let deliverable_id = new_id("dlv");
    let _publication = state.blobs.publication();
    crate::deletion::require_live_task(&state.db, &id.task_id)?;
    let artifact = if is_document {
        let (blob_digest, size) = state.blobs.put_text(&markdown)?;
        Some((blob_digest, size))
    } else {
        None
    };
    let snapshot_string = snapshot.to_string();
    let content_string = content.to_string();
    let result_refs = json!(adopted);
    state.db.write(|tx| {
        // Re-run the whole gate inside the write transaction: adoption, plan
        // completion, pending results and required coverage may have changed
        // between the read above and this write. A document must also prove
        // the assembly stage is still current before any artifact row exists.
        if is_document {
            require_current_assembly(&tx.tx, &id.task_id)?;
        } else {
            require_assembly_not_invalidated(&tx.tx, &id.task_id, "非文档交付")?;
        }
        delivery_gate(&tx.tx, &id.task_id, &form, &adopted)?;
        let current_requirement: i64 = tx.tx.query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![id.task_id],
            |r| r.get(0),
        )?;
        let current_plan: i64 = tx.tx.query_row(
            "SELECT plan_version FROM tasks WHERE id=?",
            params![id.task_id],
            |r| r.get(0),
        )?;
        if current_requirement != requirement_version
            || goal_completion::latest_request(&tx.tx, &id.task_id)? != source_message_id
            || plan_version.as_i64() != Some(current_plan)
        {
            bail!("需求或计划在交付过程中已变化，请重新确认采用版本后重试");
        }
        for (index, rid) in result_ids.iter().enumerate() {
            let (snapshot, _, _) = adopted_result(&tx.tx, &id.task_id, rid)?;
            if snapshot["contentDigest"] != adopted[index]["contentDigest"]
                || snapshot["version"] != adopted[index]["version"]
                || snapshot["contractId"] != adopted[index]["contractId"]
            {
                bail!("模块 {} 在交付过程中发生变化，请重新确认采用版本后重试", rid);
            }
        }
        if let Some(existing) = get_json(
            &tx.tx,
            "SELECT id,form,status,content FROM deliverables WHERE task_id=? AND digest=? AND status IN ('READY','DELIVERED') ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![id.task_id, digest],
        )? {
            return Ok(json!({
                "deliverableId": existing["id"],
                "status": "EXISTING",
                "form": existing["form"],
                "digest": digest,
                "content": serde_json::from_str::<Value>(existing["content"].as_str().unwrap_or("{}"))?,
                "taskStatus": refresh_task_status_from_deliveries(&tx.tx, &id.task_id)?,
            }));
        }
        let rows = deliverable_rows(&tx.tx, &id.task_id)?;
        let explicit_revision = args.get("revisionOf").and_then(Value::as_str);
        if explicit_revision.is_none() && source_message_id.is_string() && !is_document {
            if let Some(existing) = rows.iter().rev().find(|row| {
                let old: Value = serde_json::from_str(row["snapshot"].as_str().unwrap_or("{}")).unwrap_or_default();
                let same_results = |v: &Value| -> std::collections::BTreeSet<String> {
                    v.as_array().into_iter().flatten().map(|r| r.to_string()).collect()
                };
                row["status"] == "DELIVERED" && row["form"] == form
                    && old["sourceMessageId"] == source_message_id
                    && old["requirementVersion"] == requirement_version && old["planVersion"] == plan_version
                    && old["receipt"] == snapshot["receipt"]
                    && same_results(&old["adopted"]) == same_results(&snapshot["adopted"])
            }) {
                return Ok(json!({"deliverableId":existing["id"],"status":"EXISTING","form":form,
                    "content":serde_json::from_str::<Value>(existing["content"].as_str().unwrap_or("{}"))?,
                    "taskStatus":refresh_task_status_from_deliveries(&tx.tx,&id.task_id)?,
                    "note":"本次用户要求及采用结果已交付，本次未保存重复表述；如有实质修订请明确 revisionOf。"}));
            }
        }
        if let Some(parent) = explicit_revision {
            if !rows.iter().any(|row| row["id"] == parent && row["status"] != "SUPERSEDED") {
                bail!("修订目标不是本任务的有效成果，请选择该成果的最新版本");
            }
        }
        // Same output format alone does not make a later question a revision.
        // Only the same round (or an explicit revisionOf target) may be
        // superseded: an earlier round's report is history and stays valid for
        // its own review and download.
        let replaced: Vec<&Value> = rows.iter().rev().filter(|row| {
            if !matches!(row["status"].as_str(), Some("READY") | Some("DELIVERED") | Some("NEEDS_REVIEW")) {
                return false;
            }
            let old_form = row["form"].as_str().unwrap_or("");
            let old_snapshot: Value = row["snapshot"].as_str()
                .and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or(Value::Null);
            if let Some(parent) = explicit_revision { return row["id"] == parent; }
            let same_context = source_message_id.is_string() && old_snapshot["sourceMessageId"] == source_message_id;
            let legacy_context = delivery_flow == "legacy" && source_message_id.is_null() && old_snapshot["sourceMessageId"].is_null();
            // A receipt invalidated by the current requirement is superseded by
            // the replacement in the same round (or the legacy unbound context).
            let replacing_invalid = row["status"] == "NEEDS_REVIEW"
                && (same_context || legacy_context)
                && old_snapshot["requirementVersion"].as_i64().is_some_and(|v| v != requirement_version);
            let shared_work = old_snapshot["adopted"].as_array().into_iter().flatten().any(|old| adopted.iter().any(|new|
                old["resultId"].is_string() && old["resultId"] == new["resultId"] ||
                old["nodeId"].is_string() && old["nodeId"] == new["nodeId"]
                    && old_snapshot["planVersion"] == plan_version));
            replacing_invalid || ((same_context || shared_work || legacy_context)
                && (old_form == form || (is_document && crate::delivery::is_document(old_form))))
        }).collect();
        let revision_of = replaced.first().and_then(|row| row["id"].as_str().map(str::to_string));
        for previous in replaced {
            tx.tx.execute(
                "UPDATE deliverables SET status='SUPERSEDED', superseded_by=? WHERE id=? AND status IN ('READY','DELIVERED','NEEDS_REVIEW')",
                params![deliverable_id, previous["id"].as_str().unwrap_or("")],
            )?;
        }
        let mut artifact_version_id = Value::Null;
        if let Some((blob_digest, size)) = &artifact {
            let version_id = new_id("artv");
            // A report belongs to the delivery that produced it. Each new
            // report opens its own artifact series so multi-round outputs
            // coexist; only an explicit revisionOf continues an existing one.
            let revision_target: Option<(String, i64)> = match explicit_revision {
                Some(parent) => tx.tx.query_row(
                    "SELECT a.id, a.current_version FROM deliverables d
                       JOIN artifact_versions v ON v.id=d.artifact_version_id AND v.task_id=d.task_id
                       JOIN artifacts a ON a.id=v.artifact_id AND a.task_id=v.task_id
                      WHERE d.task_id=? AND d.id=?",
                    params![id.task_id, parent],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                ).optional()?,
                None => None,
            };
            let (artifact_id, version) = if let Some((aid, cur)) = revision_target {
                let v = cur + 1;
                tx.tx.execute("UPDATE artifacts SET current_version=?, name=? WHERE id=?", params![v, title, aid])?;
                (aid, v)
            } else {
                let aid = new_id("art");
                tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?,'report',?,1,?)", params![aid, id.task_id, title, now()])?;
                (aid, 1)
            };
            let meta = json!({
                "sections": sections_meta,
                "sourceSections": [],
                "missingSections": [],
                "requirementVersion": requirement_version,
                "presentationVersion": 5,
                "moduleAssembly": true,
                "deliverableId": deliverable_id,
                "sourceMessageId": source_message_id,
                "reportType": args["reportType"].clone(),
                "adoptedResults": adopted,
                "candidateDigest": digest,
                "markdownDigest": crate::scenario::digest_text(&markdown),
                "assurance": {"ok": true, "mode": "finalized_modules", "adoptedCount": adopted.len()},
            });
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES (?,?,?,?, 'report', ?,?, 'text/markdown', ?,?,NULL,?,?)",
                params![version_id, artifact_id, id.task_id, version, title, blob_digest, *size as i64, id.execution_id, meta.to_string(), now()],
            )?;
            // Register the version in the same review chain the legacy render path
            // uses. Without this event the artifact has no position in the
            // requirement timeline, so a later requirement change cannot mark it
            // superseded and the workbench keeps offering it for user review.
            let rendered = tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::agent(&id.execution_id, "main"),
                "report.rendered",
                json!({
                    "artifactVersionId": version_id,
                    "version": version,
                    "digest": digest,
                    "moduleAssembly": true,
                    "requirementVersion": requirement_version,
                }),
            )?;
            tx.tx.execute(
                "UPDATE artifact_versions SET record_id=? WHERE id=?",
                params![rendered.record_id, version_id],
            )?;
            artifact_version_id = json!(version_id);
        }
        tx.tx.execute(
            "INSERT INTO deliverables (id,task_id,form,status,title,content,result_refs,snapshot,digest,revision_of,superseded_by,review_reason,artifact_version_id,created_by_execution_id,created_at,delivered_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,NULL,?,?,?,?,?)",
            params![
                deliverable_id,
                id.task_id,
                form,
                if is_document { "READY" } else { "DELIVERED" },
                title,
                content_string,
                result_refs.to_string(),
                snapshot_string,
                digest,
                revision_of,
                limited_review_reason.as_deref(),
                artifact_version_id.as_str(),
                id.execution_id,
                now(),
                if is_document { None } else { Some(now()) },
            ],
        )?;
        let open_advisory = get_all_json(
            &tx.tx,
            "SELECT id,title,body,created_at FROM human_requests WHERE task_id=? AND status='PENDING' AND kind='question' AND json_extract(meta,'$.blocking')='advisory' ORDER BY created_at",
            params![id.task_id],
        )?;
        let task_status = refresh_task_status_from_deliveries(&tx.tx, &id.task_id)?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::agent(&id.execution_id, "main"), "delivery.created", json!({
            "deliverableId": deliverable_id,
            "form": form,
            "limited": limited,
            "limitedReasons": limited_reasons,
            "digest": digest,
            "resultRefs": adopted,
            "artifactVersionId": artifact_version_id,
            "taskStatus": task_status,
            "openAdvisoryRequests": open_advisory.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
        }))?;
        if is_document {
            tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "delivery.assembled", json!({"deliverableId": deliverable_id, "sections": adopted.len()}))?;
        } else if task_status == "DELIVERED" {
            tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "task.completed", json!({"deliverableId": deliverable_id, "form": form}))?;
        }
        let mut receipt = json!({
            "deliverableId": deliverable_id,
            "form": form,
            "status": if is_document { "READY" } else { "DELIVERED" },
            "digest": digest,
            "artifactVersionId": artifact_version_id,
            "resultRefs": adopted,
            "taskStatus": task_status,
            "content": content,
        });
        if !open_advisory.is_empty() {
            receipt["openAdvisoryRequests"] = json!(open_advisory);
        }
        Ok(receipt)
    })
}
