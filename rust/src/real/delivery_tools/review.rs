// Split from `real/delivery_tools.rs` by responsibility (F-16).
use super::*;

pub(crate) fn notify_main(state: &AppState, task_id: &str, text: &str) {
    if let Ok(main) = latest_main(state, task_id) {
        if state.real.is_alive(&main) {
            let _ = send_prompt(state, &main, text);
        } else {
            let _ = start_main(state, task_id, Some(text));
        }
    }
}

pub(crate) fn insert_review_record(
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
    pub(crate) fn source(self) -> &'static str {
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
