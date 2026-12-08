// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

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
