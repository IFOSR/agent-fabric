// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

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
pub(crate) fn build_result_frozen(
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
