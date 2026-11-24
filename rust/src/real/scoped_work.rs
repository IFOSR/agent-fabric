//! Domain-neutral task scope and exact, version-bound revision operations.
use super::*;

pub(super) fn focused_plan(conn: &rusqlite::Connection, task: &str) -> Result<bool> {
    let rows = get_all_json(conn,
        "SELECT s.basis FROM task_specs s JOIN tasks t ON t.id=s.task_id AND t.plan_version=s.plan_version WHERE s.task_id=?",
        params![task])?;
    Ok(!rows.is_empty()
        && rows.iter().all(|row| {
            let basis: Value =
                serde_json::from_str(row["basis"].as_str().unwrap_or("{}")).unwrap_or(Value::Null);
            basis["deliveryScope"] == "focused"
                && basis["scopeReason"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
        }))
}

pub(super) fn require_scoped_results(
    conn: &rusqlite::Connection,
    task: &str,
    adopted: &[Value],
) -> Result<()> {
    let required = get_all_json(conn,
        "SELECT s.node_id,s.contract_id FROM task_specs s JOIN tasks t ON t.id=s.task_id AND t.plan_version=s.plan_version
         WHERE s.task_id=? AND COALESCE(json_extract(s.basis,'$.deliveryRequired'),1)=1", params![task])?;
    if required.is_empty() {
        bail!("局部答复必须有按本次问题定义并验收的工作结果，不能用空计划跳过验收");
    }
    for spec in required {
        if !adopted
            .iter()
            .any(|r| r["nodeId"] == spec["node_id"] && r["contractId"] == spec["contract_id"])
        {
            bail!(
                "局部答复缺少本次问题已验收的结果：{}；请采用原结果，不要改绑完整领域模块",
                spec["node_id"]
            );
        }
    }
    Ok(())
}

pub(super) fn preserve_question_scope(
    conn: &rusqlite::Connection,
    task: &str,
    specs: &[crate::task_contract::TaskSpec],
) -> Result<()> {
    let same_context:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM plan_versions p JOIN tasks t ON t.id=p.task_id AND t.plan_version=p.version WHERE p.task_id=? AND p.source_message_id IS NOT NULL AND p.source_message_id=(SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1))",params![task,task],|r|r.get(0))?;
    if !same_context {
        return Ok(());
    }
    let prior=get_all_json(conn,"SELECT s.* FROM task_specs s JOIN tasks t ON t.id=s.task_id AND t.plan_version=s.plan_version WHERE s.task_id=?",params![task])?;
    for row in prior {
        let old = crate::task_contract::spec_from_row_public(&row)?;
        if old.basis["revisionPolicy"] != "targeted-patch-v1" {
            continue;
        }
        let new = specs.iter().find(|s| s.node_id == old.node_id);
        if new.is_none_or(|s| s.contract_id != old.contract_id) {
            bail!("TASK_SCOPE_LOCKED：本次提问的工作契约已确定；不能为提交失败或局部修订替换范围、扩大标准或重做已通过节点。请复用结果并按退回位置修订；用户提出新要求后再调整范围");
        }
    }
    // Additional work also changes the frozen question scope.
    let count:i64=conn.query_row("SELECT COUNT(*) FROM task_specs s JOIN tasks t ON t.id=s.task_id AND t.plan_version=s.plan_version WHERE s.task_id=? AND json_extract(s.basis,'$.revisionPolicy')='targeted-patch-v1'",params![task],|r|r.get(0))?;
    if count > 0 && specs.len() != count as usize {
        bail!("TASK_SCOPE_LOCKED：没有新的用户要求，不能增加整套模块或额外研究节点");
    }
    Ok(())
}

fn parse(v: &Value) -> Value {
    v.as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| v.clone())
}

/// Once submitted, a candidate belongs to review. A warning in the receipt is
/// not permission for the author to replace it while the reviewer reads it.
pub(super) fn existing_submission(
    conn: &rusqlite::Connection,
    id: &ExecIdentity,
) -> Result<Option<Value>> {
    let execution=get_json(conn,"SELECT plan_node_id,task_contract_id,task_spec_digest FROM executions WHERE id=? AND task_id=?",params![id.execution_id,id.task_id])?;
    let Some(execution) = execution else {
        return Ok(None);
    };
    let node = execution["plan_node_id"].as_str().unwrap_or("");
    let Some(spec) = current_spec(conn, &id.task_id, node)? else {
        return Ok(None);
    };
    if spec.basis["revisionPolicy"] != "targeted-patch-v1"
        || !crate::task_contract::contract_is_current(
            &spec,
            execution["task_contract_id"].as_str().unwrap_or(""),
            execution["task_spec_digest"].as_str().unwrap_or(""),
        )
    {
        return Ok(None);
    }
    let previous=get_json(conn,"SELECT id,review_state FROM execution_results WHERE task_id=? AND plan_node_id=? AND task_contract_id=? ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id,node,spec.contract_id])?;
    Ok(previous.filter(|row|matches!(row["review_state"].as_str(),Some("PENDING"|"ACCEPTED"))).map(|row|json!({
        "resultId":row["id"],"status":if row["review_state"]=="PENDING" {"SUBMITTED"} else {"ACCEPTED"},"reused":true,
        "note":"原结果已提交或已验收，本次未创建新版本，也未采纳重复提交的修改。请结束本轮等待主 Agent 审核；数字扫描提示不是退回意见，只有明确退回后才按指定位置修订。"
    })))
}

/// A review authorizes exact fragments, not a rewrite of the entire result.
/// The meaning of each correction is still checked by the independent reviewer.
pub(super) fn validate_targets(content: &Value, items: &[Value]) -> Result<()> {
    for item in items {
        let targets = item["editTargets"].as_array().filter(|v|!v.is_empty())
            .ok_or_else(||anyhow!("局部退回需在 editTargets 指明可修改的 content JSON 路径和原文（如 path=/body、quote=问题段原文）；补充内容用 append=true。其他内容将自动保留"))?;
        for target in targets {
            let path = target["path"].as_str().unwrap_or("");
            if !path.starts_with('/') || path == "/" {
                bail!("修订目标必须指向 content 的具体字段或表格单元格，不能替换整个结果");
            }
            let old = content
                .pointer(path)
                .ok_or_else(|| anyhow!("修订位置 {path} 不存在，请读取原稿后定位"))?;
            if target["append"] == true {
                if !old.is_string() && !old.is_array() {
                    bail!("append 只支持正文字符串或列表");
                }
            } else if let Some(quote) = target["quote"].as_str() {
                if quote.is_empty() || old.as_str().is_none_or(|s| s.matches(quote).count() != 1) {
                    bail!("修订原文必须在 {path} 中唯一且完整出现；不能凭概述匹配");
                }
            } else if !target.get("before").is_some_and(|v| v == old)
                || old.is_object()
                || old.is_array()
            {
                bail!("结构化修订必须用 before 指明原单元格值；不允许整表或整对象替换");
            }
        }
    }
    Ok(())
}

fn patch_content(content: &Value, items: &[Value], changes: &Value) -> Result<Value> {
    validate_targets(content, items)?;
    let changes = changes
        .as_array()
        .ok_or_else(|| anyhow!("revision.changes 必须是数组；无需改正文时可传空数组"))?;
    let mut out = content.clone();
    let mut seen = std::collections::BTreeSet::new();
    for change in changes {
        let item = change["item"]
            .as_u64()
            .ok_or_else(|| anyhow!("修订需指明退回项 item（从 0 开始）"))?
            as usize;
        let target = change["target"]
            .as_u64()
            .ok_or_else(|| anyhow!("修订需指明目标 target（从 0 开始）"))?
            as usize;
        if !seen.insert((item, target)) {
            bail!("同一修订位置不能重复提交");
        }
        let target = items
            .get(item)
            .and_then(|i| i["editTargets"].as_array())
            .and_then(|ts| ts.get(target))
            .ok_or_else(|| anyhow!("修改超出本次退回指定范围"))?;
        let path = target["path"].as_str().unwrap();
        let value = change
            .get("value")
            .ok_or_else(|| anyhow!("修订缺少 value"))?;
        let slot = out
            .pointer_mut(path)
            .ok_or_else(|| anyhow!("修订位置已改变，不能拼接不同版本"))?;
        if target["append"] == true {
            if let Some(text) = slot.as_str() {
                *slot = json!(format!(
                    "{}{}",
                    text,
                    value
                        .as_str()
                        .ok_or_else(|| anyhow!("正文追加必须是字符串"))?
                ));
            } else if let Some(array) = slot.as_array_mut() {
                array.push(value.clone());
            }
        } else if let Some(quote) = target["quote"].as_str() {
            let text = slot.as_str().ok_or_else(|| anyhow!("原文类型已改变"))?;
            if text.matches(quote).count() != 1 {
                bail!("修订目标重叠或原文已变化，请重新审核定位");
            }
            *slot = json!(text.replacen(
                quote,
                value
                    .as_str()
                    .ok_or_else(|| anyhow!("原文修改必须是字符串"))?,
                1
            ));
        } else {
            if *slot != target["before"] {
                bail!("修订目标原值已变化");
            }
            if value.is_object() || value.is_array() {
                bail!("单元格修订不能扩展为整表或对象");
            }
            *slot = value.clone();
        }
    }
    Ok(out)
}

pub(super) fn submission(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let conn = state.db.read_conn();
    let exec=get_json(&conn,"SELECT plan_node_id,task_contract_id,task_spec_digest FROM executions WHERE id=? AND task_id=?",params![id.execution_id,id.task_id])?;
    let Some(exec) = exec else {
        return Ok(args.clone());
    };
    let node = exec["plan_node_id"].as_str().unwrap_or("");
    let spec = current_spec(&conn, &id.task_id, node)?;
    let strict = spec
        .as_ref()
        .is_some_and(|s| s.basis["revisionPolicy"] == "targeted-patch-v1");
    let contract = exec["task_contract_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            spec.as_ref()
                .filter(|s| exec["task_spec_digest"] == s.standard_digest)
                .map(|s| s.contract_id.as_str())
        })
        .unwrap_or("");
    let previous=get_json(&conn,"SELECT * FROM execution_results WHERE task_id=? AND plan_node_id=? AND task_contract_id=? ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id,node,contract])?;
    let Some(previous) = previous.filter(|p| p["review_state"] == "REWORK") else {
        if args.get("revision").is_some() {
            bail!("修订必须基于当前节点最新被退回的结果");
        }
        return Ok(args.clone());
    };
    if !strict && args.get("revision").is_none() {
        return Ok(args.clone());
    }
    let revision = &args["revision"];
    if revision["baseResultId"] != previous["id"]
        || revision["candidateDigest"] != previous["candidate_digest"]
    {
        bail!("必须局部修订原稿：使用 revision.baseResultId={}、candidateDigest={}；af_context_read(resultId) 查看退回项与原文，仅传 changes，不能整篇重写",previous["id"],previous["candidate_digest"]);
    }
    let (_, candidate) = verified_candidate(&conn, &id.task_id, &previous)?;
    let candidate =
        candidate.ok_or_else(|| anyhow!("历史结果缺少完整冻结底稿，不能自动局部修订"))?;
    let review=get_json(&conn,"SELECT id,rework_items FROM result_reviews WHERE task_id=? AND result_id=? AND decision='rework' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id,previous["id"].as_str().unwrap()])?
        .ok_or_else(||anyhow!("缺少原稿退回记录"))?;
    let items = parse(&review["rework_items"])
        .as_array()
        .cloned()
        .unwrap_or_default();
    if args.get("content").is_some() {
        bail!("局部修订不要传 content；服务端会将 changes 合并到原稿，其余内容原样保留");
    }
    let content = patch_content(&candidate["content"], &items, &revision["changes"])?;
    let affected: std::collections::BTreeSet<&str> = items
        .iter()
        .filter_map(|i| i["standardId"].as_str())
        .collect();
    let mut responses = parse(&previous["standard_responses"])
        .as_array()
        .cloned()
        .unwrap_or_default();
    for response in args["standardResponses"].as_array().into_iter().flatten() {
        let sid = response["standardId"].as_str().unwrap_or("");
        if !affected.contains(sid) {
            bail!("标准 {sid} 未被退回，回应与来源自动保留，不得修改");
        }
        if let Some(old) = responses.iter_mut().find(|r| r["standardId"] == sid) {
            *old = response.clone();
        } else {
            responses.push(response.clone());
        }
    }
    let mut out = args.clone();
    out["content"] = content;
    out["standardResponses"] = json!(responses);
    // Every retained finding keeps its original identity. Explicit replacements
    // are only allowed for references of a returned standard, never other work.
    let old_responses = parse(&previous["standard_responses"]);
    let mut finding_refs = parse(&previous["finding_refs"])
        .as_array()
        .cloned()
        .unwrap_or_default();
    for replacement in revision["findingReplacements"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let old = &replacement["from"];
        let owned = old_responses
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| {
                r["findingRefs"]
                    .as_array()
                    .is_some_and(|refs| refs.contains(old))
            })
            .collect::<Vec<_>>();
        if owned.is_empty()
            || owned
                .iter()
                .any(|r| !affected.contains(r["standardId"].as_str().unwrap_or("")))
        {
            bail!("不能替换未被退回部分使用的结论；需先由审核说明受影响位置");
        }
        let new = replacement["to"]
            .as_str()
            .ok_or_else(|| anyhow!("findingReplacements.to 须为已保存的新结论 ID"))?;
        finding_refs.retain(|f| f != old);
        finding_refs.push(json!(new));
        for response in out["standardResponses"].as_array_mut().unwrap() {
            if let Some(refs) = response["findingRefs"].as_array_mut() {
                for fid in refs {
                    if fid == old {
                        *fid = json!(new);
                    }
                }
            }
        }
    }
    for fid in args["findingRefs"].as_array().into_iter().flatten() {
        if !finding_refs.contains(fid) {
            finding_refs.push(fid.clone());
        }
    }
    out["findingRefs"] = json!(finding_refs);
    for field in ["evidenceRefs", "artifactRefs"] {
        let key = if field == "evidenceRefs" {
            "evidence_refs"
        } else {
            "artifact_refs"
        };
        let mut refs = parse(&previous[key])
            .as_array()
            .cloned()
            .unwrap_or_default();
        for reference in args[field].as_array().into_iter().flatten() {
            if !refs.contains(reference) {
                refs.push(reference.clone());
            }
        }
        out[field] = json!(refs);
    }
    if args.get("unresolved").is_none() {
        out["unresolved"] = parse(&previous["unresolved"]);
    }
    out["_revisionAudit"] = json!({"baseResultId":previous["id"],"candidateDigest":previous["candidate_digest"],"reviewId":review["id"],"changes":revision["changes"],"findingReplacements":revision["findingReplacements"]});
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patches_preserve_every_unselected_byte_and_structured_value() {
        let content = json!({"body":"已通过的比较。\n需要补充的说明。\n已通过的结论。","tables":[{"rows":[["保留",42],["修正",7]]}]});
        let items = json!([{"standardId":"s","editTargets":[{"path":"/body","quote":"需要补充的说明。"},{"path":"/tables/0/rows/1/1","before":7}]}]);
        let patched=patch_content(&content,items.as_array().unwrap(),&json!([{ "item":0,"target":0,"value":"已补充的说明。"},{"item":0,"target":1,"value":8}])).unwrap();
        assert_eq!(
            patched["body"],
            "已通过的比较。\n已补充的说明。\n已通过的结论。"
        );
        assert_eq!(
            patched["tables"][0]["rows"][0],
            content["tables"][0]["rows"][0]
        );
        assert_eq!(patched["tables"][0]["rows"][1][1], 8);
        assert!(patch_content(
            &content,
            items.as_array().unwrap(),
            &json!([{"item":0,"target":2,"value":"越界"}])
        )
        .is_err());
        assert!(validate_targets(
            &content,
            &[json!({"editTargets":[{"path":"/tables","before":content["tables"]}]})]
        )
        .is_err());
        assert!(validate_targets(
            &content,
            &[json!({"editTargets":[{"path":"/body","quote":"不存在"}]})]
        )
        .is_err());
    }
}
