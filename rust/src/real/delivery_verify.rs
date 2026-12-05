use super::*;

/// Persisted compatibility boundary for the itemized-contract flow. Historical
/// tasks keep their legacy path; new tasks must not fall back to it.
pub(crate) fn task_contract_flow(conn: &rusqlite::Connection, task_id: &str) -> Result<String> {
    Ok(conn
        .query_row(
            "SELECT COALESCE(contract_flow,'contract') FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "legacy".into()))
}

/// The current frozen contract of a plan node, if the task has a plan.
pub(crate) fn current_spec_for_node(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<crate::task_contract::TaskSpec>> {
    if node_id.is_empty() {
        return Ok(None);
    }
    let row: Option<Value> = get_json(
        conn,
        "SELECT * FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
        params![task_id, node_id, task_id],
    )?;
    row.map(|row| crate::task_contract::spec_from_row_public(&row))
        .transpose()
}

/// Whether the effective scenario references any package that declares a build
/// contract. This distinguishes "no build by design" from "build is missing".
pub(crate) fn effective_declares_build(
    state: &AppState,
    effective: &crate::scenario::schema::EffectiveScenario,
) -> Result<bool> {
    let root = state
        .config
        .scenario_dir
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| state.config.scenario_dir.clone());
    for reference in &effective.domain_packages {
        let packages = crate::domain::load_package_dir(&root, &reference.id).map_err(|error| {
            anyhow!(
                "BUILD_CONFIG_REQUIRED：无法读取构建包 {}，不能据此判定为明确无构建：{error}",
                reference.id
            )
        })?;
        if packages.iter().any(|package| package.build.is_some()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Persisted delivery path plus its provenance. `historical_compat` is derived
/// from the task's frozen effective config, never from the current active
/// revision; missing build data for a build-declared scenario is an error.
pub(crate) fn delivery_flow_for_effective(
    state: &AppState,
    effective: &crate::scenario::schema::EffectiveScenario,
) -> Result<(String, String)> {
    if effective.build_report.is_some() {
        return Ok(("module".into(), "frozen_build".into()));
    }
    if effective_declares_build(state, effective)? {
        bail!("BUILD_CONFIG_REQUIRED：场景声明了构建契约，但当前冻结配置没有有效构建结果；拒绝降级为旧交付路径");
    }
    Ok(("legacy".into(), "explicit_no_build".into()))
}

pub(crate) fn task_delivery_flow(state: &AppState, task_id: &str) -> Result<(String, String)> {
    let row = state.db.read(|c| {
        get_json(
            c,
            "SELECT delivery_flow,delivery_flow_source,effective_config FROM tasks WHERE id=?",
            params![task_id],
        )
    })?
    .ok_or_else(|| anyhow!("task not found"))?;
    let stored_flow = row["delivery_flow"].as_str().unwrap_or("legacy");
    let source = row["delivery_flow_source"].as_str().unwrap_or("historical_compat");
    if source != "historical_compat" {
        if stored_flow == "module" && row["effective_config"].as_str().is_some_and(|raw| {
            serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(raw)
                .ok()
                .and_then(|effective| effective.build_report)
                .is_none()
        }) {
            bail!("BUILD_CONFIG_REQUIRED：任务标记为模块交付，但冻结配置缺少构建结果");
        }
        return Ok((stored_flow.to_string(), source.to_string()));
    }
    let effective: crate::scenario::schema::EffectiveScenario =
        serde_json::from_str(row["effective_config"].as_str().unwrap_or("{}"))?;
    delivery_flow_for_effective(state, &effective)
}

/// Whether the persisted task/effective config is on the module delivery path.
/// An explicit legacy path stays legacy even if its frozen config still carries
/// build data; historical rows derive the path from their frozen config.
pub(crate) fn task_module_flow(conn: &rusqlite::Connection, task_id: &str) -> Result<bool> {
    let (flow, source, raw_effective): (String, String, String) = conn
        .query_row(
            "SELECT delivery_flow,delivery_flow_source,effective_config FROM tasks WHERE id=?",
            params![task_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap_or_else(|_| ("legacy".into(), "historical_compat".into(), "{}".into()));
    Ok(flow == "module"
        || (source == "historical_compat"
            && serde_json::from_str::<crate::scenario::schema::EffectiveScenario>(
                &raw_effective,
            )
            .ok()
            .and_then(|effective| effective.build_report)
            .is_some()))
}

/// Verify that the actual Markdown blob still matches the digest frozen when the
/// deliverable was assembled. A changed artifact pointer must not confirm,
/// download or archive as the same report.
pub(crate) fn verify_report_content(
    state: &AppState,
    conn: &rusqlite::Connection,
    task_id: &str,
    deliverable_id: &str,
    artifact_id: &str,
) -> Result<String> {
    let row = get_json(
        conn,
        "SELECT d.content AS deliverable_content, av.blob_digest, av.meta
           FROM deliverables d
           JOIN artifact_versions av ON av.id=? AND av.task_id=d.task_id
          WHERE d.id=? AND d.task_id=?",
        params![artifact_id, deliverable_id, task_id],
    )?
    .ok_or_else(|| anyhow!("交付或报告版本不存在，不能核对报告正文"))?;
    let meta: Value = row["meta"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let content: Value = row["deliverable_content"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let deliverable_digest = content["markdownDigest"]
        .as_str()
        .filter(|digest| !digest.is_empty());
    let artifact_digest = meta["markdownDigest"]
        .as_str()
        .filter(|digest| !digest.is_empty());
    // The immutable deliverable record is authoritative. A mutable artifact
    // copy may confirm the same value, but must never override it. Artifact-only
    // digests remain readable as an explicit historical-compatibility path.
    let expected = match (deliverable_digest, artifact_digest) {
        (Some(deliverable), Some(artifact)) if deliverable != artifact => {
            bail!(
                "REPORT_DIGEST_MISMATCH：不可变交付摘要 {} 与报告副本摘要 {} 不一致；报告副本不能覆盖冻结交付值，拒绝确认/下载/归档",
                deliverable,
                artifact
            );
        }
        (Some(deliverable), _) => deliverable,
        (None, Some(artifact)) => artifact,
        (None, None) => {
            bail!(
                "REPORT_DIGEST_MISSING：报告缺少组装时冻结的 Markdown 摘要，不能确认/下载/归档"
            );
        }
    };
    let blob_digest = row["blob_digest"]
        .as_str()
        .filter(|digest| !digest.is_empty())
        .ok_or_else(|| anyhow!("报告正文缺失，不能确认/下载/归档"))?;
    let bytes = state
        .blobs
        .read(blob_digest)
        .map_err(|_| anyhow!("报告正文文件缺失（{blob_digest}），不能确认/下载/归档"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow!("报告正文不是有效 UTF-8，不能确认/下载/归档"))?;
    let actual = crate::scenario::digest_text(&text);
    if actual != expected {
        bail!(
            "REPORT_CONTENT_MISMATCH：实际报告正文与冻结 Markdown 摘要不一致（期望 {}，实际 {}）；报告可能已被替换，拒绝确认/下载/归档",
            expected,
            actual
        );
    }
    Ok(expected.to_string())
}

/// Confirmation/download binding for a module delivery artifact. Legacy report
/// artifacts are handled by the legacy path and are not accepted here.
pub(crate) fn verify_delivery_artifact(
    state: &AppState,
    task_id: &str,
    version_id: &str,
) -> Result<()> {
    let (flow, _) = task_delivery_flow(state, task_id)?;
    let row = state.db.read(|c| {
        get_json(
            c,
            "SELECT * FROM artifact_versions WHERE id=? AND task_id=?",
            params![version_id, task_id],
        )
    })?;
    let Some(report) = row else {
        bail!("报告版本不存在");
    };
    let meta: Value = report["meta"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let deliverable_id = meta["deliverableId"].as_str();
    if flow == "module" && deliverable_id.is_none() {
        bail!("LEGACY_PATH_BLOCKED：模块交付任务不能确认/下载旧报告版本");
    }
    let Some(deliverable_id) = deliverable_id else {
        return Ok(());
    };
    let deliverable = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM deliverables WHERE id=? AND task_id=?",
                params![deliverable_id, task_id],
            )
        })?
        .ok_or_else(|| anyhow!("交付记录不存在，请重新组装"))?;
    if !matches!(
        deliverable["status"].as_str(),
        Some("READY") | Some("DELIVERED")
    ) {
        bail!(
            "该交付当前状态为 {}，不能确认或下载；请按最新模块版本重新组装",
            deliverable["status"].as_str().unwrap_or("缺失")
        );
    }
    if deliverable["artifact_version_id"].as_str() != Some(version_id) {
        bail!("报告版本不是该交付的当前版本，请刷新后重新确认");
    }
    // An earlier round's delivery is frozen history. Its artifact, modules and
    // scenario are already fixed; the live assembly stage and today's scenario
    // describe a later round and must not decide whether this one can be read
    // or confirmed.
    let current_round = {
        let conn = state.db.read_conn();
        crate::runtime::round_is_current(&conn, task_id, Some(deliverable_id))?
    };
    if deliverable["form"]
        .as_str()
        .is_some_and(crate::delivery::is_document)
    {
        let conn = state.db.read_conn();
        verify_report_content(state, &conn, task_id, deliverable_id, version_id)?;
    }
    let snapshot: Value = deliverable["snapshot"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    let adopted: Vec<Value> = snapshot["adopted"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if adopted.is_empty() {
        bail!("交付缺少采用模块版本，不能确认");
    }
    let conn = state.db.read_conn();
    let mut contents = Vec::new();
    // Share already-verified dependency subtrees only while holding this
    // connection. Nothing is reused by the later confirmation transaction.
    let mut valid = Default::default();
    let mut valid_basis = Default::default();
    for item in &adopted {
        let result_id = item["resultId"].as_str().unwrap_or("");
        let (_, _, content) = adopted_result_cached(&conn, task_id, result_id, &mut valid, &mut valid_basis)?;
        contents.push(content);
    }
    // Download is a normal confirmation path, not a weaker one: while this
    // round is live, require the stage to still be current, including its
    // fingerprint and pending business nodes, not merely "exists and is not
    // invalidated".
    if current_round {
        require_current_assembly(&conn, task_id)?;
    }
    drop(conn);
    if current_round {
        let effective = state
            .scenarios
            .for_task(task_id)
            .map_err(|error| anyhow!(error.message))?
            .ok_or_else(|| anyhow!("task scenario missing"))?;
        if deliverable["form"].as_str().is_some_and(crate::delivery::is_document) {
            verify_document_template(state, task_id, &effective, &adopted, &contents)?;
        }
    }
    Ok(())
}

pub(crate) fn require_legacy_delivery_path(
    state: &AppState,
    task_id: &str,
    action: &str,
) -> Result<()> {
    let (flow, _) = task_delivery_flow(state, task_id)?;
    if flow != "legacy" {
        bail!(
            "LEGACY_PATH_BLOCKED：该任务使用模块化构建交付，{action}旧报告入口已停用；请使用 af_deliver 组装已验收模块"
        );
    }
    Ok(())
}

pub(crate) fn require_module_delivery_path(
    state: &AppState,
    task_id: &str,
    action: &str,
) -> Result<()> {
    let (flow, _) = task_delivery_flow(state, task_id)?;
    if flow != "module" {
        bail!("{action}需要模块化构建契约；该任务没有可用的模块交付路径");
    }
    Ok(())
}

/// Refuse the legacy path for a contract-flow task: a missing contract on its
/// execution is a defect, not a reason to downgrade.
pub(crate) fn require_contract_binding_for_flow(
    conn: &rusqlite::Connection,
    task_id: &str,
    execution_id: &str,
    action: &str,
) -> Result<()> {
    if task_contract_flow(conn, task_id)? != "contract" {
        return Ok(());
    }
    bail!(
        "执行或结果 {} 缺少契约绑定（task_contract_id/task_spec_digest 为空），不能按旧兼容路径{}；请由主 Agent 重新派发该节点",
        execution_id,
        action
    )
}

