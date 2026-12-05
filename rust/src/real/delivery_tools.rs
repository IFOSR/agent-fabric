use super::*;

pub(crate) fn tool_deliver(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_deliver is main-only");
    }
    let form = crate::delivery::normalize_form(args["form"].as_str().unwrap_or(""))?;
    let is_document = crate::delivery::is_document(&form);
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
    if delivery_flow == "module" && !is_document && !demand_driven_form {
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
        Ok(get_json(conn,"SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id])?
            .map(|row|row["id"].clone()).unwrap_or(Value::Null))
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

/// A reworked or recovered execution may legitimately build on confirmed
/// conclusions produced earlier for the same plan node. Those conclusions are
/// task facts, not execution-local scratch data. Accept them only when the
/// current execution and the finding's execution share the same node, or the
/// finding belongs to a currently accepted direct dependency's frozen result.
pub(crate) fn reusable_confirmed_finding_in_node(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    target_node: Option<&str>,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    let exact = get_json(
        c,
        "SELECT * FROM findings
          WHERE id=? AND task_id=? AND execution_id=? AND state='CONFIRMED'",
        params![fid, task_id, execution_id],
    )?;
    if exact.is_some() {
        return Ok(exact);
    }
    let node = match target_node.map(str::trim).filter(|n| !n.is_empty()) {
        Some(node) => Some(node.to_string()),
        None => c
            .query_row(
                "SELECT plan_node_id FROM executions WHERE id=? AND task_id=?",
                params![execution_id, task_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten(),
    };
    let Some(node) = node else {
        return Ok(None);
    };
    let local = get_json(
        c,
        "SELECT f.* FROM findings f
           JOIN executions e ON e.id=f.execution_id AND e.task_id=f.task_id
          WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
            AND e.plan_node_id=?
            AND NOT EXISTS (
                SELECT 1 FROM findings newer
                 WHERE newer.task_id=f.task_id AND newer.key=f.key
                   AND newer.state='CONFIRMED'
                   AND (newer.created_at > f.created_at
                        OR (newer.created_at = f.created_at AND newer.rowid > f.rowid))
            )
          LIMIT 1",
        params![fid, task_id, node],
    )?;
    if local.is_some() {
        return Ok(local);
    }
    accepted_dependency_finding(c, task_id, &node, fid)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

/// Reuse only explicitly adopted upstream facts. A confirmed finding elsewhere
/// in the task is insufficient; upstream review, frozen membership, identity
/// and current dependency versions must all still hold.
fn accepted_dependency_finding(
    conn: &rusqlite::Connection,
    task_id: &str,
    node: &str,
    fid: &str,
) -> Result<Option<Value>> {
    let Some(spec) = current_spec(conn, task_id, node)? else { return Ok(None); };
    let Some(live) = get_json(conn,
        "SELECT f.* FROM findings f WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
         AND NOT EXISTS (SELECT 1 FROM findings n WHERE n.task_id=f.task_id AND n.key=f.key
           AND n.state='CONFIRMED' AND (n.created_at>f.created_at OR (n.created_at=f.created_at AND n.rowid>f.rowid)))",
        params![fid,task_id])? else { return Ok(None); };
    for dep in spec.basis["deps"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if current_node_status(conn, task_id, dep)?.as_deref() != Some("DONE") { continue; }
        let Some(result) = valid_result_for_node(conn, task_id, dep)? else { continue; };
        let (_, Some(candidate)) = verified_candidate(conn, task_id, &result)? else { continue; };
        let Some(frozen) = candidate["findings"].as_array().into_iter().flatten()
            .find(|finding| finding["id"].as_str() == Some(fid)) else { continue; };
        let claims: Vec<Value> = serde_json::from_str(live["claims"].as_str().unwrap_or("[]"))?;
        let projected: Vec<Value> = claims.iter().map(|claim| json!({
            "metric":claim["metric"],"value":claim["value"],"unit":claim["unit"],
            "period":claim["period"],"scope":claim["scope"],"entity":claim["entity"],
            "derivation":claim["derivation"]
        })).collect();
        if frozen["claims"] == json!(projected) && frozen["key"] == live["key"]
            && frozen["statement"] == live["statement"] && frozen["evidenceRefs"] == live["evidence_refs"] {
            return Ok(Some(live));
        }
    }
    Ok(None)
}

pub(crate) fn reusable_confirmed_finding(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    reusable_confirmed_finding_in_node(c, task_id, execution_id, None, fid)
}

/// Pre-verified lookup table of direct upstream dependency findings for one
/// submission check pass. Prevents O(N_refs * M_deps) repeated deserialization
/// and SHA-256 candidate verification inside the DB lock.
struct DependencyFindingCache {
    node: String,
    /// finding_id -> frozen finding snapshot from verified direct dependency
    by_id: HashMap<String, Value>,
}

impl DependencyFindingCache {
    fn build(conn: &rusqlite::Connection, task_id: &str, node: &str) -> Result<Self> {
        let mut by_id = HashMap::new();
        if let Some(spec) = current_spec(conn, task_id, node)? {
            for dep in spec.basis["deps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if current_node_status(conn, task_id, dep)?.as_deref() != Some("DONE") {
                    continue;
                }
                let Some(result) = valid_result_for_node(conn, task_id, dep)? else {
                    continue;
                };
                let (_, Some(candidate)) = verified_candidate(conn, task_id, &result)? else {
                    continue;
                };
                for finding in candidate["findings"].as_array().into_iter().flatten() {
                    if let Some(fid) = finding["id"].as_str() {
                        by_id.entry(fid.to_string()).or_insert_with(|| finding.clone());
                    }
                }
            }
        }
        Ok(Self {
            node: node.to_string(),
            by_id,
        })
    }

    fn verify_live(&self, conn: &rusqlite::Connection, task_id: &str, fid: &str) -> Result<Option<Value>> {
        let Some(frozen) = self.by_id.get(fid) else {
            return Ok(None);
        };
        let Some(live) = get_json(
            conn,
            "SELECT f.* FROM findings f WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
             AND NOT EXISTS (SELECT 1 FROM findings n WHERE n.task_id=f.task_id AND n.key=f.key
               AND n.state='CONFIRMED' AND (n.created_at>f.created_at OR (n.created_at=f.created_at AND n.rowid>f.rowid)))",
            params![fid, task_id],
        )? else {
            return Ok(None);
        };
        let claims: Vec<Value> = serde_json::from_str(live["claims"].as_str().unwrap_or("[]"))?;
        let projected: Vec<Value> = claims
            .iter()
            .map(|claim| {
                json!({
                    "metric": claim["metric"],
                    "value": claim["value"],
                    "unit": claim["unit"],
                    "period": claim["period"],
                    "scope": claim["scope"],
                    "entity": claim["entity"],
                    "derivation": claim["derivation"]
                })
            })
            .collect();
        if frozen["claims"] == json!(projected)
            && frozen["key"] == live["key"]
            && frozen["statement"] == live["statement"]
            && frozen["evidenceRefs"] == live["evidence_refs"]
        {
            return Ok(Some(live));
        }
        Ok(None)
    }
}

fn reusable_confirmed_finding_cached(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    cache: Option<&DependencyFindingCache>,
    fid: &str,
) -> rusqlite::Result<Option<Value>> {
    let exact = get_json(
        c,
        "SELECT * FROM findings
          WHERE id=? AND task_id=? AND execution_id=? AND state='CONFIRMED'",
        params![fid, task_id, execution_id],
    )?;
    if exact.is_some() {
        return Ok(exact);
    }
    let Some(cache) = cache else {
        return reusable_confirmed_finding(c, task_id, execution_id, fid);
    };
    let local = get_json(
        c,
        "SELECT f.* FROM findings f
           JOIN executions e ON e.id=f.execution_id AND e.task_id=f.task_id
          WHERE f.id=? AND f.task_id=? AND f.state='CONFIRMED'
            AND e.plan_node_id=?
            AND NOT EXISTS (
                SELECT 1 FROM findings newer
                 WHERE newer.task_id=f.task_id AND newer.key=f.key
                   AND newer.state='CONFIRMED'
                   AND (newer.created_at > f.created_at
                        OR (newer.created_at = f.created_at AND newer.rowid > f.rowid))
            )
          LIMIT 1",
        params![fid, task_id, cache.node],
    )?;
    if local.is_some() {
        return Ok(local);
    }
    cache
        .verify_live(c, task_id, fid)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

fn build_dep_finding_cache(
    c: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
) -> Result<Option<DependencyFindingCache>> {
    let node: Option<String> = c
        .query_row(
            "SELECT plan_node_id FROM executions WHERE id=? AND task_id=?",
            params![execution_id, task_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let Some(node) = node.filter(|n| !n.trim().is_empty()) else {
        return Ok(None);
    };
    Ok(Some(DependencyFindingCache::build(c, task_id, &node)?))
}

pub(crate) fn validate_finding_references(
    state: &AppState,
    id: &ExecIdentity,
    references: &[String],
) -> Result<HashMap<String, Value>> {
    let mut invalid = Vec::new();
    let mut resolved = HashMap::new();
    state.db.read(|c| {
        let cache = build_dep_finding_cache(c, &id.task_id, &id.execution_id)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
        for fid in references {
            if let Some(row) =
                reusable_confirmed_finding_cached(c, &id.task_id, &id.execution_id, cache.as_ref(), fid)?
            {
                resolved.insert(fid.clone(), row);
                continue;
            }
            // Allow referencing a confirmed finding by its human-readable `key`
            // within the same task/node/dependency scope when it resolves cleanly.
            let by_key = get_json(
                c,
                "SELECT id FROM findings
                  WHERE task_id=? AND key=? AND state='CONFIRMED'
                  ORDER BY CASE WHEN execution_id=? THEN 0 ELSE 1 END, created_at DESC, rowid DESC
                  LIMIT 1",
                params![id.task_id, fid, id.execution_id],
            )?;
            if let Some(mapped_id) = by_key.as_ref().and_then(|r| r["id"].as_str()) {
                if let Some(row) = reusable_confirmed_finding_cached(
                    c,
                    &id.task_id,
                    &id.execution_id,
                    cache.as_ref(),
                    mapped_id,
                )? {
                    resolved.insert(fid.clone(), row);
                    continue;
                }
            }
            let latest = get_json(c,
                "SELECT latest.id,latest.key FROM findings latest
                  JOIN findings original ON original.task_id=latest.task_id AND original.key=latest.key
                 WHERE original.id=? AND original.task_id=? AND latest.state='CONFIRMED'
                 ORDER BY latest.created_at DESC,latest.rowid DESC LIMIT 1",
                params![fid,id.task_id])?;
            // Suggest only a reference that actually passes the current node's
            // gate. Never suggest cross-node or unconfirmed claims as a repair.
            let replacement = match latest.as_ref().and_then(|r| r["id"].as_str()) {
                Some(latest_id)
                    if reusable_confirmed_finding_cached(
                        c,
                        &id.task_id,
                        &id.execution_id,
                        cache.as_ref(),
                        latest_id,
                    )?
                    .is_some() =>
                {
                    Some(latest_id)
                }
                _ => None,
            };
            invalid.push(json!({"findingId":fid,"replacementFindingId":replacement}));
        }
        Ok(())
    })?;
    if !invalid.is_empty() {
        bail!("findingRefs 必须是本任务、本节点已确认且未被替代的结论，或当前直接依赖已验收版本中冻结的结论；以下引用均未通过校验：{}。replacementFindingId 仅为有效候选，请读取并核对主体、期间、口径后修订引用；未保存本次结果", json!(invalid));
    }
    Ok(resolved)
}

#[cfg(test)]
include!("legacy_self_fixture.rs");

/// Snapshot of every version a delivery depends on. Stored with the result so a
/// later data/template/domain change cannot silently reinterpret it.
/// Server-derived revision identity: the immediately preceding result of the
/// same node (including REWORK), why this submission is a revision, and the
/// review record that covered the predecessor. Call only inside the write
/// transaction so concurrent submissions cannot pick the wrong predecessor.

pub(crate) fn revision_context(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    node_id: Option<&str>,
    current_contract: &str,
) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let previous = get_json(
        tx,
        "SELECT id,review_record_id,task_contract_id FROM execution_results WHERE task_id=? AND plan_node_id IS ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![task_id, node_id],
    )?;
    let Some(previous) = previous else {
        return Ok((None, None, None));
    };
    let previous_id = previous["id"].as_str().map(str::to_string);
    let previous_contract = previous["task_contract_id"].as_str().unwrap_or("");
    let accepted: i64 = tx.query_row(
        "SELECT COUNT(*) FROM result_reviews WHERE result_id=? AND decision IN ('accept','self_verify')",
        params![previous_id.as_deref().unwrap_or("")],
        |row| row.get(0),
    )?;
    let previous_review = previous["review_record_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .or_else(|| {
            tx.query_row(
                "SELECT id FROM result_reviews WHERE result_id=? ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![previous_id.as_deref().unwrap_or("")],
                |row| row.get(0),
            )
            .ok()
        });
    let reason = if !current_contract.is_empty()
        && !previous_contract.is_empty()
        && current_contract != previous_contract
    {
        "replanned"
    } else if accepted > 0 {
        "post_acceptance"
    } else {
        "pre_acceptance"
    };
    Ok((previous_id, Some(reason.to_string()), previous_review))
}

#[allow(clippy::too_many_arguments)]
fn build_result_frozen(
    state: &AppState,
    task_id: &str,
    spec: Option<&crate::task_contract::TaskSpec>,
    responses: &[Value],
    dependency_refs: &[Value],
    finding_ids: &[String],
    direct_evidence: &[String],
    artifact_refs: &[String],
    summary: &str,
    unresolved: &[String],
    content: &Value,
) -> Result<Value> {
    let task = task_row(&state.db, task_id)?;
    let scenario = state.db.read(|c| {
        get_json(
            c,
            "SELECT id,digest,effective_digest FROM scenario_revisions WHERE id=?",
            params![task["scenario_revision_id"].as_str().unwrap_or("")],
        )
    })?;
    let mut findings = Vec::new();
    let mut evidence_ids: std::collections::BTreeSet<String> = Default::default();
    let mut rule_ids: std::collections::BTreeSet<String> = Default::default();
    for fid in finding_ids {
        let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id,key,statement,claims,evidence_refs,state FROM findings WHERE id=? AND task_id=?",
                params![fid, task_id],
            )
        })?
        else {
            continue;
        };
        let claims: Vec<Value> = row["claims"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        for claim in &claims {
            if let Some(rule) = claim["derivation"]["ruleId"].as_str() {
                rule_ids.insert(rule.to_string());
            }
            for eid in crate::calculation::evidence_ids(claim) {
                evidence_ids.insert(eid);
            }
        }
        for eid in row["evidence_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default()
        {
            evidence_ids.insert(eid);
        }
        findings.push(json!({
            "id": fid,
            "key": row["key"],
            "statement": row["statement"],
            "evidenceRefs": row["evidence_refs"],
            "claims": claims.iter().map(|c| json!({"metric": c["metric"], "value": c["value"], "unit": c["unit"], "period": c["period"], "scope": c["scope"], "entity": c["entity"], "derivation": c["derivation"]})).collect::<Vec<_>>(),
        }));
    }
    for eid in direct_evidence {
        evidence_ids.insert(eid.to_string());
    }
    for response in responses {
        for eid in response["evidenceRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            evidence_ids.insert(eid.to_string());
        }
    }
    let mut evidence = serde_json::Map::new();
    for eid in &evidence_ids {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT id,digest,authority,created_at FROM evidence WHERE id=? AND task_id=?",
                params![eid, task_id],
            )
        })? {
            evidence.insert(
                eid.clone(),
                json!({"digest": row["digest"], "authority": row["authority"], "createdAt": row["created_at"]}),
            );
        }
    }
    let mut artifact_ids: std::collections::BTreeSet<String> =
        artifact_refs.iter().cloned().collect();
    for response in responses {
        for artifact in response["artifactRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            artifact_ids.insert(artifact.to_string());
        }
    }
    let mut artifacts = serde_json::Map::new();
    for artifact_id in &artifact_ids {
        if let Some(row) = state.db.read(|c| {
            get_json(
                c,
                "SELECT a.id, a.kind, a.current_version,
                        v.version, v.blob_digest, v.mime, v.size
                   FROM artifacts a
                   LEFT JOIN artifact_versions v
                     ON v.artifact_id=a.id AND v.version=a.current_version
                  WHERE a.id=? AND a.task_id=?",
                params![artifact_id, task_id],
            )
        })? {
            artifacts.insert(
                artifact_id.to_string(),
                json!({
                    "version": row["current_version"],
                    "blobDigest": row["blob_digest"],
                    "kind": row["kind"],
                    "mime": row["mime"],
                    "size": row["size"],
                }),
            );
        }
    }
    let standards: Vec<Value> = spec
        .map(|spec| {
            spec.standards
                .iter()
                .map(|standard| {
                    json!({
                        "id": standard.id,
                        "digest": crate::scenario::digest_text(&serde_json::to_string(standard).unwrap_or_default()),
                        "required": standard.required,
                        "metrics": standard.metrics,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let contract = spec.map(|spec| json!({
        "id": spec.contract_id,
        "digest": spec.standard_digest,
        "moduleId": spec.module_id,
        "assignee": spec.assignee,
        "mode": spec.mode,
        "inputs": spec.inputs,
        "scope": spec.scope,
        "standards": standards,
    }));
    // The candidate snapshot is the exact material a reviewer and a delivery
    // adopt: body, tables, standard responses, unresolved items, the findings
    // and claims actually used, evidence digests and artifact versions.
    let claims: Vec<Value> = findings.iter()
        .flat_map(|f| f["claims"].as_array().into_iter().flatten().cloned()).collect();
    let review_text = format!("{}\n{}", summary, crate::delivery::content_text(content));
    let semantic_review = spec.map(|spec| {
        crate::task_contract::semantic_review_material(spec, responses, &claims, &review_text)
    }).unwrap_or_default();
    // A lexical number scan can flag headings, dates, unit conversions or real
    // unsupported assertions. Let the reviewer distinguish them; it is not a verdict.
    let numeric_observation = verify_content_numbers(state, task_id, content, &claims)
        .err().map(|error| error.to_string());
    let candidate = json!({
        "schema": crate::candidate::SCHEMA,
        "reviewPolicy": "semantic-v1",
        "semanticReview": semantic_review,
        "presentationRequirements": spec.and_then(|spec| spec.module_id.as_ref()).and_then(|module_id| {
            state.scenarios.for_task(task_id).ok().flatten().and_then(|effective| {
                let module = effective.build_report.as_ref()?.retained_modules.iter().find(|m| &m.id == module_id)?;
                let section = effective.delivery.sections.iter().find(|s| s.key == module.section_key)?;
                serde_json::to_value(section).ok()
            })
        }),
        "numericObservation": numeric_observation,
        "contract": contract,
        "summary": summary,
        "content": content,
        "standardResponses": responses,
        "unresolved": unresolved,
        "findings": findings,
        "evidence": evidence,
        "artifacts": artifacts,
        "dependencies": dependency_refs,
    });
    let mut candidate = candidate;
    let render_claims = candidate_render_claims(&candidate);
    let (_, presentation_notices) = crate::delivery::render_module(content, &render_claims)?;
    candidate["presentationDiagnostics"] = json!(presentation_notices);
    let candidate_digest = crate::candidate::digest(&candidate);
    Ok(json!({
        "contract": contract,
        "requirementVersion": task["requirement_version"],
        "planVersion": task["plan_version"],
        "scenario": scenario.map(|row| json!({"revisionId": row["id"], "digest": row["digest"], "effectiveDigest": row["effective_digest"]})),
        "findings": candidate["findings"],
        "evidence": candidate["evidence"],
        "ruleIds": rule_ids,
        "dependencies": dependency_refs,
        "contentDigest": crate::candidate::legacy_content_digest(content),
        "candidateSchema": crate::candidate::SCHEMA,
        "candidateDigest": candidate_digest,
        "candidate": candidate,
        "frozenAt": now(),
    }))
}

/// Any delivery adopting one of these results is no longer current. The frozen
/// deliverable and report artifacts are kept; only its status/reason change.
pub(crate) fn mark_deliveries_for_results(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    _result_ids: &[String],
    _reason: &str,
) -> Result<()> {
    revalidate_task_deliveries(tx, task_id)
}

/// Re-check every non-final delivery against the current plan, requirement
/// version and recursive module validity. A delivery remains confirmable only
/// while all adopted results are still the current applicable versions.
pub fn revalidate_task_deliveries(conn: &rusqlite::Connection, task_id: &str) -> Result<()> {
    let requirement: i64 = conn
        .query_row(
            "SELECT requirement_version FROM tasks WHERE id=?",
            params![task_id],
            |r| r.get(0),
        )
        .unwrap_or(1);
    let rows = goal_completion::relevant_deliveries(conn, task_id)?;
    for row in rows {
        let mut reason: Option<String> = None;
        let snapshot: Value = row["snapshot"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let delivered_requirement = snapshot["requirementVersion"]
            .as_i64()
            .unwrap_or(requirement);
        if delivered_requirement != requirement {
            reason = Some("需求已变化，交付需要按当前要求重新组装".into());
        }
        let refs: Vec<Value> = row["result_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let mut valid = Default::default();
        let mut valid_basis = Default::default();
        for reference in &refs {
            let node = reference["nodeId"].as_str().unwrap_or("");
            let result_id = reference["resultId"].as_str().unwrap_or("");
            if result_id.is_empty() {
                reason = Some("交付缺少模块版本关联".into());
                break;
            }
            if adopted_result_cached(conn, task_id, result_id, &mut valid, &mut valid_basis).is_err() {
                reason = Some(format!(
                    "模块 {} 的采用版本已失效或被替代，需要重新组装",
                    reference["title"].as_str().unwrap_or(node)
                ));
                break;
            }
        }
        if reason.is_none() {
            if let Err(error) = delivery_gate(
                conn,
                task_id,
                row["form"].as_str().unwrap_or("document"),
                &refs,
            ) {
                reason = Some(error.to_string());
            }
        }
        if let Some(reason) = reason {
            conn.execute(
                "UPDATE deliverables SET status='NEEDS_REVIEW', review_reason=? WHERE id=? AND status IN ('READY','DELIVERED')",
                params![reason, row["id"].as_str().unwrap_or("")],
            )?;
        }
    }
    refresh_task_status_from_deliveries(conn, task_id)?;
    Ok(())
}

/// Read-only mechanical precheck for a submission payload.
///
/// Only unambiguous, self-contained problems are reported here: a numeric claim
/// with no unit, and the same metric/period/scope carrying conflicting values.
/// Deeper source and contract checks stay in the real submission path.
fn precheck_submission(state: &AppState, id: &ExecIdentity, args: &Value) -> Vec<String> {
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

pub(crate) fn notify_main(state: &AppState, task_id: &str, text: &str) {
    if let Ok(main) = latest_main(state, task_id) {
        if state.real.is_alive(&main) {
            let _ = send_prompt(state, &main, text);
        } else {
            let _ = start_main(state, task_id, Some(text));
        }
    }
}

fn insert_review_record(
    state: &AppState,
    task_id: &str,
    main_execution: &str,
    result_id: &str,
    role: &str,
    decision: &str,
    feedback: &str,
) {
    let verdict = if decision == "rework" {
        "已打回（REWORK）"
    } else {
        "已通过（ACCEPTED）"
    };
    let detail = feedback.trim();
    let text = if detail.is_empty() {
        format!("【验收记录】{} 的结果 `{}` {}。", role, result_id, verdict)
    } else {
        format!(
            "【验收记录】{} 的结果 `{}` {}。\n\n验收意见：{}",
            role,
            result_id,
            verdict,
            detail.chars().take(2000).collect::<String>()
        )
    };
    let _ = insert_message(
        &state.db,
        task_id,
        main_execution,
        "assistant",
        "main",
        &text,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CandidateBinding {
    Verified,
    LegacyContentOnly,
}

impl CandidateBinding {
    fn source(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::LegacyContentOnly => "legacy_content_only",
        }
    }
}

/// Compare the stored candidate identity with the payload that would be read
/// now. Historical rows only ever prove the content body; new rows prove the
/// full basis (findings/claims, evidence digests, artifacts, responses).
pub(crate) fn verify_result_integrity(
    _conn: &rusqlite::Connection,
    _task_id: &str,
    row: &Value,
) -> Result<CandidateBinding> {
    let id = row["id"].as_str().unwrap_or("");
    let frozen: Value = row["frozen"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let schema = row["candidate_schema"].as_str().unwrap_or("");
    let stored = row["candidate_digest"].as_str().unwrap_or("");
    if schema == crate::candidate::SCHEMA {
        let candidate = frozen
            .get("candidate")
            .filter(|value| !value.is_null())
            .ok_or_else(|| anyhow!("CANDIDATE_INTEGRITY：结果 {id} 缺少冻结候选快照"))?;
        let computed = crate::candidate::candidate_digest(candidate);
        let frozen_digest = frozen["candidateDigest"].as_str().unwrap_or("");
        if computed != stored || (!frozen_digest.is_empty() && computed != frozen_digest) {
            bail!(
                "CANDIDATE_INTEGRITY：结果 {id} 的候选摘要与冻结依据不一致（存储 {}，重算 {}）",
                stored,
                computed
            );
        }
        let content: Value = row["content"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let responses: Value = row["standard_responses"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!([]));
        let unresolved: Value = row["unresolved"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!([]));
        let dependencies: Value = row["dependency_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!([]));
        if candidate["dependencies"] != dependencies {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的依赖引用与冻结候选不一致");
        }
        let row_findings: Vec<String> = row["finding_refs"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let mut row_findings: Vec<String> = row_findings;
        let mut frozen_findings: Vec<String> = candidate["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|finding| finding["id"].as_str().map(str::to_string))
            .collect();
        row_findings.sort();
        frozen_findings.sort();
        if row_findings != frozen_findings {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的结论引用与冻结候选不一致");
        }
        if candidate["content"] != content
            || candidate["summary"].as_str().unwrap_or("") != row["summary"].as_str().unwrap_or("")
            || candidate["standardResponses"] != responses
            || candidate["unresolved"] != unresolved
        {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的正文/标准回应/未解决项与冻结候选不一致");
        }
        return Ok(CandidateBinding::Verified);
    }
    if schema == crate::candidate::LEGACY_SCHEMA {
        let source = row["binding_source"].as_str().unwrap_or("");
        if !matches!(source, "migration_backfill" | "migration_inferred") {
            bail!(
                "CANDIDATE_INTEGRITY：结果 {id} 的历史内容摘要缺少迁移来源标记（{source}），不能降级验收"
            );
        }
        let content: Value = row["content"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        let computed = crate::candidate::legacy_content_digest(&content);
        let frozen_digest = frozen["contentDigest"].as_str().unwrap_or("");
        if (!stored.is_empty() && computed != stored)
            || (!frozen_digest.is_empty() && computed != frozen_digest)
        {
            bail!("CANDIDATE_INTEGRITY：结果 {id} 的历史内容摘要与正文不一致");
        }
        return Ok(CandidateBinding::LegacyContentOnly);
    }
    if schema.is_empty() || stored.is_empty() {
        bail!(
            "CANDIDATE_INTEGRITY：结果 {id} 缺少候选摘要或摘要版本，请重新提交后再验收"
        );
    }
    bail!("CANDIDATE_INTEGRITY：结果 {id} 的候选摘要版本未知（{schema}）")
}

/// The v2 candidate is the only business payload a reviewer or delivery may
/// consume. Legacy rows have no full snapshot and keep the historical path.
pub(crate) fn verified_candidate(
    conn: &rusqlite::Connection,
    task_id: &str,
    row: &Value,
) -> Result<(CandidateBinding, Option<Value>)> {
    let binding = verify_result_integrity(conn, task_id, row)?;
    if binding == CandidateBinding::LegacyContentOnly {
        return Ok((binding, None));
    }
    let frozen: Value = row["frozen"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let candidate = frozen
        .get("candidate")
        .filter(|value| !value.is_null())
        .cloned()
        .ok_or_else(|| anyhow!("CANDIDATE_INTEGRITY：结果缺少冻结候选快照"))?;
    Ok((binding, Some(candidate)))
}

/// Frozen findings/evidence/artifacts must still describe live applicability.
/// The frozen text/claims remain authoritative; these checks only decide
/// whether that frozen basis may still be used.
pub(crate) fn verify_candidate_basis(
    conn: &rusqlite::Connection,
    task_id: &str,
    candidate: &Value,
) -> Result<()> {
    for finding in candidate["findings"].as_array().into_iter().flatten() {
        let id = finding["id"].as_str().unwrap_or("");
        let live = get_json(
            conn,
            "SELECT state FROM findings WHERE id=? AND task_id=?",
            params![id, task_id],
        )?;
        match live {
            Some(live) if live["state"].as_str() == Some("CONFIRMED") => {}
            Some(live) => bail!(
                "结果引用的结论 {} 当前状态为 {}，已不再适用",
                id,
                live["state"].as_str().unwrap_or("缺失")
            ),
            None => bail!("结果引用的结论 {} 已不存在，不能继续采用", id),
        }
    }
    for (eid, expected) in candidate["evidence"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT digest,authority FROM evidence WHERE id=? AND task_id=?",
            params![eid, task_id],
        )?;
        let Some(live) = live else {
            bail!("结果引用的证据 {} 已不存在", eid);
        };
        if live["digest"] != expected["digest"] || live["authority"] != expected["authority"] {
            bail!("结果引用的证据 {} 已被替换，需重新提交", eid);
        }
    }
    for (artifact_id, expected) in candidate["artifacts"].as_object().into_iter().flatten() {
        let live = get_json(
            conn,
            "SELECT a.current_version, v.blob_digest
               FROM artifacts a LEFT JOIN artifact_versions v
                 ON v.artifact_id=a.id AND v.version=a.current_version
              WHERE a.id=? AND a.task_id=?",
            params![artifact_id, task_id],
        )?;
        let Some(live) = live else {
            bail!("结果引用的产物 {} 已不存在", artifact_id);
        };
        if live["current_version"] != expected["version"]
            || live["blob_digest"] != expected["blobDigest"]
        {
            bail!("结果引用的产物 {} 版本已变化，需重新提交", artifact_id);
        }
    }
    Ok(())
}

pub(crate) fn frozen_result_for_read(conn: &rusqlite::Connection, task_id: &str, row: &Value) -> Result<Option<Value>> {
    Ok(verified_candidate(conn, task_id, row)?.1)
}

/// Read-only preview of the exact saved result, including historical versions.
/// Does not accept a result, replace a delivery or start an execution.
pub(crate) fn preview_result(state: &AppState, task_id: &str, result_id: &str) -> Result<Value> {
    let candidate = {
        let conn = state.db.read_conn();
        let row = get_json(&conn,"SELECT * FROM execution_results WHERE task_id=? AND id=?",params![task_id,result_id])?
            .ok_or_else(|| anyhow!("本任务没有该成果"))?;
        let (_,candidate) = verified_candidate(&conn,task_id,&row)?;
        candidate.unwrap_or_else(|| json!({"content":serde_json::from_str::<Value>(row["content"].as_str().unwrap_or("{}")).unwrap_or(json!({})),"summary":row["summary"]}))
    };
    let (mut markdown, notice) = match crate::delivery::render_module(&candidate["content"],&candidate_render_claims(&candidate)) {
        Ok((markdown,_)) => (markdown,None),
        Err(_) => {
            let mut content = candidate["content"].clone();
            content["charts"] = json!([]);
            (crate::delivery::module_markdown(&content),Some("部分图表暂无法预览，以下保留已保存的正文和表格。"))
        }
    };
    if markdown.trim().is_empty() { markdown = candidate["summary"].as_str().unwrap_or("该成果未保存独立正文。").to_string(); }
    Ok(json!({"markdown":markdown,"notice":notice}))
}

pub(crate) fn result_basis_applicable(
    conn: &rusqlite::Connection,
    task_id: &str,
    row: &Value,
) -> Result<()> {
    let (_, candidate) = verified_candidate(conn, task_id, row)?;
    let frozen: Value = row["frozen"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let basis = candidate.as_ref().unwrap_or(&frozen);
    verify_candidate_basis(conn, task_id, basis)
}

/// Integrity failures must remain auditable even though the review write is
/// rolled back. Write this on its own transaction after the rejection.
fn audit_integrity_failure(state: &AppState, id: &ExecIdentity, result_id: &str, error: &str) {
    let _ = state.db.write(|tx| {
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            "result.integrity_failed",
            json!({"resultId": result_id, "reason": error}),
        )?;
        Ok(())
    });
}

/// Transaction-level identity checks for opening a SELF rework. A result must
/// still be the current accepted version of the same current contract; a
/// same-named node that has been replanned to another scope cannot be reset by
/// an old result id.
pub(crate) fn validate_self_rework_in_tx(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    result_id: &str,
    node_id: &str,
    expected_version: i64,
    bound_contract: &str,
    bound_digest: &str,
) -> Result<()> {
    let current = get_json(
        tx,
        "SELECT * FROM execution_results WHERE id=? AND task_id=?",
        params![result_id, task_id],
    )?
    .ok_or_else(|| anyhow!("结果 {} 不存在，不能打开修订", result_id))?;
    if current["plan_node_id"].as_str() != Some(node_id)
        || current["version"].as_i64() != Some(expected_version)
        || current["task_contract_id"].as_str() != Some(bound_contract)
        || current["standard_digest"].as_str() != Some(bound_digest)
    {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 的节点、版本或契约在预检后已变化（节点 {}，期望 v{}），不能重置当前节点",
            result_id,
            node_id,
            expected_version
        );
    }
    if !matches!(
        current["review_state"].as_str(),
        Some("VERIFIED") | Some("ACCEPTED")
    ) {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 当前状态为 {}，不再是可以打开修订的自做结果",
            result_id,
            current["review_state"].as_str().unwrap_or("缺失")
        );
    }
    let spec = require_current_contract(
        tx,
        task_id,
        node_id,
        bound_contract,
        bound_digest,
        "本次自做修订",
    )
    .map_err(|error| anyhow!("SELF_RESULT_STALE_CONTRACT：{error}"))?;
    if spec.mode != "self" || spec.assignee != "main" {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：节点 {} 的当前执行方式已不是主 Agent 自做，不能按 SELF 修订",
            node_id
        );
    }
    // Version identity is not the same as delivery applicability. Evidence or
    // dependency changes can make the result undeliverable while it is still the
    // latest version of the current contract; that is exactly when a revision
    // must be opened. Compare the latest row under this contract instead of
    // using valid_result_for_node, which filters by current applicability.
    let latest = get_json(
        tx,
        "SELECT id,version FROM execution_results
          WHERE task_id=? AND plan_node_id=? AND task_contract_id=? AND standard_digest=?
          ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![task_id, node_id, bound_contract, bound_digest],
    )?
    .ok_or_else(|| {
        anyhow!(
            "SELF_RESULT_STALE_CONTRACT：节点 {} 没有当前契约下的自做结果",
            node_id
        )
    })?;
    if latest["id"].as_str() != Some(result_id) {
        bail!(
            "SELF_RESULT_STALE_CONTRACT：结果 {} 不是节点 {} 的当前契约最新版本（最新为 {}），不能退回旧版本",
            result_id,
            node_id,
            latest["id"].as_str().unwrap_or("缺失")
        );
    }
    verify_result_integrity(tx, task_id, &current)?;
    Ok(())
}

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


