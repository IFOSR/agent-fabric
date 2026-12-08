//! Domain-neutral task scope and exact, version-bound revision operations.
use super::*;

pub(crate) fn focused_plan(conn: &rusqlite::Connection, task: &str) -> Result<bool> {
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
    // Older tool descriptions called deliveryRequired a document-only flag.
    // A focused specialist's accepted work still has to support the answer,
    // even when that legacy plan explicitly set the flag to false.
    let required = get_all_json(conn,
        "SELECT s.node_id,s.contract_id FROM task_specs s JOIN tasks t ON t.id=s.task_id AND t.plan_version=s.plan_version
         WHERE s.task_id=? AND (s.assignee<>'main' OR COALESCE(json_extract(s.basis,'$.deliveryRequired'),1)=1)", params![task])?;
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

pub(super) fn require_any_scoped_result(
    conn: &rusqlite::Connection,
    task: &str,
    adopted: &[Value],
) -> Result<()> {
    // Answer-class delivery does not have to bind every module of the plan,
    // but the answer still needs at least one accepted result of this question
    // so its facts remain traceable.
    let required = get_all_json(conn,
        "SELECT s.node_id,s.contract_id FROM task_specs s JOIN tasks t ON t.id=s.task_id AND t.plan_version=s.plan_version
         WHERE s.task_id=? AND (s.assignee<>'main' OR COALESCE(json_extract(s.basis,'$.deliveryRequired'),1)=1)", params![task])?;
    if required.is_empty() {
        bail!("局部答复必须有按本次问题定义并验收的工作结果，不能用空计划跳过验收");
    }
    if !required.iter().any(|spec| {
        adopted
            .iter()
            .any(|r| r["nodeId"] == spec["node_id"] && r["contractId"] == spec["contract_id"])
    }) {
        bail!(
            "局部答复至少需要采用本次问题已验收的一个结果；不要求绑定全部模块，但回答的依据必须可追溯"
        );
    }
    Ok(())
}

pub(super) fn preserve_question_scope(
    conn: &rusqlite::Connection,
    task: &str,
    specs: &[crate::task_contract::TaskSpec],
) -> Result<()> {
    let same_context: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM plan_versions p JOIN tasks t ON t.id=p.task_id AND t.plan_version=p.version WHERE p.task_id=? AND p.source_message_id IS NOT NULL AND p.source_message_id=(SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1))",
        params![task, task],
        |r| r.get(0),
    )?;
    if !same_context {
        return Ok(());
    }
    let prior = get_all_json(
        conn,
        "SELECT s.* FROM task_specs s JOIN tasks t ON t.id=s.task_id AND t.plan_version=s.plan_version WHERE s.task_id=?",
        params![task],
    )?;
    let mut locked_ids = std::collections::BTreeSet::new();
    for row in prior {
        let old = crate::task_contract::spec_from_row_public(&row)?;
        if old.basis["revisionPolicy"] != "targeted-patch-v1" {
            continue;
        }
        locked_ids.insert(old.node_id.clone());
        let new = specs.iter().find(|s| s.node_id == old.node_id);
        match new {
            None => bail!(
                "TASK_SCOPE_LOCKED：本次提问的工作契约已锁定，未受影响节点 {} 被移除。局部需求变更后请只重新声明受影响节点（可省略已锁定节点由服务端自动保留），或原样保留已通过节点；用户提出新要求后再调整范围",
                old.node_id
            ),
            Some(s) if s.contract_id != old.contract_id => bail!(
                "TASK_SCOPE_LOCKED：本次提问的工作契约已确定，未受影响节点 {} 的契约摘要已变化（不能为提交失败或局部修订替换范围、扩大标准或重做已通过节点）。局部需求变更后请只提交受影响节点的定义（未受影响节点可省略或传 keepExisting=true 自动沿用），或按退回位置修订",
                old.node_id
            ),
            _ => {}
        }
    }
    if locked_ids.is_empty() {
        return Ok(());
    }
    // Check node-set boundary against current plan_nodes (not only task_specs):
    // a partial requirement change intentionally clears task_specs on affected
    // nodes while keeping them in plan_nodes, so af_plan must be allowed to
    // re-bind those pending nodes without permitting brand-new extra nodes.
    let current_node_ids: std::collections::BTreeSet<String> = get_all_json(
        conn,
        "SELECT n.node_id FROM plan_nodes n JOIN tasks t ON t.id=n.task_id AND t.plan_version=n.plan_version WHERE n.task_id=?",
        params![task],
    )?
    .into_iter()
    .filter_map(|r| r["node_id"].as_str().map(str::to_string))
    .collect();
    let new_node_ids: std::collections::BTreeSet<String> =
        specs.iter().map(|s| s.node_id.clone()).collect();
    if current_node_ids.is_empty() {
        if specs.len() != locked_ids.len() {
            bail!("TASK_SCOPE_LOCKED：没有新的用户要求，不能增加整套模块或额外研究节点");
        }
    } else {
        let extra: Vec<&String> = new_node_ids.difference(&current_node_ids).collect();
        if !extra.is_empty() {
            let names: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
            bail!(
                "TASK_SCOPE_LOCKED：没有新的用户要求，不能增加整套模块或额外研究节点（新增：{}）",
                names.join("、")
            );
        }
        if new_node_ids.len() != current_node_ids.len() {
            let missing: Vec<&str> = current_node_ids
                .difference(&new_node_ids)
                .map(String::as_str)
                .collect();
            bail!(
                "TASK_SCOPE_LOCKED：本次提问的计划节点范围已锁定，缺少节点：{}",
                missing.join("、")
            );
        }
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
    if let Some(row) = &previous {
        if row["review_state"] == "ACCEPTED" && !result_applicability(conn,&id.task_id,row["id"].as_str().unwrap_or(""))?.0 {
            bail!("RESULT_REWORK_REQUIRED：原结果 {} 的证据或依赖版本已变化，不能返回已完成。请通知主 Agent 先用 af_review_result decision=rework 明确局部复核要求；没有退回契约时直接提交不会更新旧结果", row["id"].as_str().unwrap_or(""));
        }
    }
    Ok(previous.filter(|row|matches!(row["review_state"].as_str(),Some("PENDING"|"ACCEPTED"))).map(|row|json!({
        "resultId":row["id"],"status":if row["review_state"]=="PENDING" {"SUBMITTED"} else {"ACCEPTED"},"reused":true,
        "note":"原结果已提交或已验收，本次未创建新版本，也未采纳重复提交的修改。请结束本轮等待主 Agent 审核；数字扫描提示不是退回意见，只有明确退回后才按指定位置修订。"
    })))
}

/// A review authorizes exact fragments, not a rewrite of the entire result.
/// The meaning of each correction is still checked by the independent reviewer.
fn table_rows_location(content: &Value, path: &str) -> Option<(String, Option<usize>, usize)> {
    let parts: Vec<_> = path.split('/').collect();
    if !(parts.len() == 4 || parts.len() == 5) || parts[1] != "tables" || parts[3] != "rows" { return None; }
    let table = parts[2].parse::<usize>().ok()?;
    let row = if parts.len() == 5 { Some(parts[4].parse::<usize>().ok()?) } else { None };
    let columns = content["tables"][table]["columns"].as_array()?.len();
    Some((format!("/tables/{table}/rows"), row, columns))
}

fn replacement_rows(value: &Value, columns: usize) -> Result<Vec<Value>> {
    let values = value.as_array().ok_or_else(|| anyhow!("表格行修改须提供一行或多行数组"))?;
    let is_row = |v: &Value| v.as_array().is_some_and(|cells| cells.len() == columns && cells.iter().all(|cell| !cell.is_array()));
    if is_row(value) { return Ok(vec![value.clone()]); }
    if !values.is_empty() && values.iter().all(is_row) { return Ok(values.clone()); }
    bail!("表格行须与 {columns} 列表头对应；批量追加请提供多行数组，不能把多行嵌入一个单元格")
}

/// Normalize common LLM path prefix drift (`/content/body` -> `/body`,
/// `/content/tables/...` -> `/tables/...`) so review targets bind cleanly.
pub(super) fn normalize_content_pointer(path: &str) -> String {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("/content/") {
        if !rest.is_empty() {
            return format!("/{rest}");
        }
    }
    trimmed.to_string()
}

pub(super) fn normalize_rework_items(items: &mut [Value]) {
    for item in items.iter_mut() {
        if let Some(targets) = item.get_mut("editTargets").and_then(Value::as_array_mut) {
            for target in targets.iter_mut() {
                if let Some(path) = target.get("path").and_then(Value::as_str).map(normalize_content_pointer) {
                    target["path"] = json!(path);
                }
            }
        }
        if let Some(checks) = item.get_mut("checks").and_then(Value::as_array_mut) {
            for check in checks.iter_mut() {
                if let Some(path) = check.get("path").and_then(Value::as_str).map(normalize_content_pointer) {
                    check["path"] = json!(path);
                }
            }
        }
    }
}

/// Review amendments are append-only audit entries; the original verdict stays immutable.
pub(super) fn effective_items(conn: &rusqlite::Connection, task: &str, review: &Value) -> Result<Vec<Value>> {
    let mut items = parse(&review["rework_items"]).as_array().cloned().unwrap_or_default();
    let updates = get_all_json(conn, "SELECT payload FROM audit_events WHERE task_id=? AND type='revision.scope_extended' AND json_extract(payload,'$.reviewId')=? ORDER BY seq", params![task, review["id"].as_str().unwrap_or("")])?;
    for update in updates {
        items.extend(parse(&update["payload"])["items"].as_array().cloned().unwrap_or_default());
    }
    Ok(items)
}

pub(super) fn target_contexts(content: &Value, items: &[Value]) -> Value {
    json!(items.iter().enumerate().flat_map(|(i,item)| item["editTargets"].as_array().into_iter().flatten().enumerate().map(move |(j,t)| {
        let path=t["path"].as_str().unwrap_or("");
        let parts:Vec<_>=path.split('/').collect();
        let table=parts.get(2).and_then(|s|s.parse::<usize>().ok()).and_then(|n|content["tables"].get(n));
        let row=parts.get(4).and_then(|s|s.parse::<usize>().ok()).and_then(|n|table.and_then(|t|t["rows"].get(n)));
        json!({"item":i,"target":j,"path":path,"before":content.pointer(path),"tableTitle":table.map(|t|&t["title"]),"columns":table.map(|t|&t["columns"]),"row":row})
    })).collect::<Vec<_>>())
}

/// Anchors are mandatory for newly issued table-cell reviews. Historical reviews
/// remain readable and patchable, without inventing labels after the fact.
pub(super) fn validate_new_targets(content: &Value, items: &[Value]) -> Result<()> {
    validate_targets(content, items)?;
    let mut seen:Vec<&Value>=Vec::new();
    for item in items { for target in item["editTargets"].as_array().into_iter().flatten() {
        let path=target["path"].as_str().unwrap_or("");
        for previous in &seen {
            let old=previous["path"].as_str().unwrap_or("");
            let same_fragment=match (previous["quote"].as_str(),target["quote"].as_str()) {
                (Some(a),Some(b)) => a.contains(b) || b.contains(a), _=>true,
            };
            if (path==old && same_fragment) || path.starts_with(&format!("{old}/")) || old.starts_with(&format!("{path}/")) { bail!("修订目标重复或重叠，请合并为一个完整修改位置：{path}"); }
        }
        seen.push(target);
        let p:Vec<_>=path.split('/').collect();
        if p.len()==6 && p[1]=="tables" && p[3]=="rows" && (target.get("rowLabel").is_none() || target.get("columnLabel").is_none()) {
            bail!("表格单元格必须提供 rowLabel 和 columnLabel；请读取实际行列，不要手算行号。当前定位：{}", target_contexts(content, items));
        }
    }}
    Ok(())
}

pub(super) fn validate_targets(content: &Value, items: &[Value]) -> Result<()> {
    for item in items {
        if !item["checks"].is_null() && !item["checks"].is_array() { bail!("checks 必须是数组"); }
        for check in item["checks"].as_array().into_iter().flatten() {
            let path=check["path"].as_str().unwrap_or("");
            if !path.starts_with('/') || path=="/" { bail!("完成条件必须指向具体字段"); }
            match check["kind"].as_str().unwrap_or("") {
                "absent" => {
                    // Reject ambiguous bare array-index absent checks (without a value)
                    // at review time: removing index 0 shifts index 1 into index 0,
                    // making `/arr/0` forever present unless the array becomes empty.
                    if check.get("value").is_none() {
                        if let Some((parent, key)) = path.rsplit_once('/') {
                            if key.parse::<usize>().is_ok()
                                && content.pointer(parent).is_some_and(Value::is_array)
                            {
                                bail!(
                                    "修订完成条件无效：对数组元素使用 absent 必须指明待移除的 value（或改指数组路径本身配合 value），避免删除后元素前移导致下标仍存在：{}",
                                    check
                                );
                            }
                        }
                    }
                }
                "equals" if check.get("value").is_some() => {},
                "contains"|"notContains" if check["value"].as_str().is_some_and(|v|!v.is_empty()) && content.pointer(path).is_some_and(Value::is_string) => {},
                _ => bail!("修订完成条件无效：{}",check),
            }
        }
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
            let parts: Vec<_> = path.split('/').collect();
            if parts.len()==6 && parts[1]=="tables" && parts[3]=="rows" && target["remove"] == true {
                bail!("不能删除表格中的单个单元格；删除完整行或修订单元格值");
            }
            if parts.len()==6 && parts[1]=="tables" && parts[3]=="rows" && target.get("rowLabel").is_some() {
                let table=parts[2].parse::<usize>()?;
                let row=parts[4].parse::<usize>()?;
                let col=parts[5].parse::<usize>()?;
                let label_column=target["rowLabelColumn"].as_u64().unwrap_or(0) as usize;
                if target.get("rowLabelColumn").is_some_and(|v|v.as_u64().is_none()) || content["tables"][table]["rows"][row].get(label_column).is_none() || target["rowLabel"].is_null() || target["columnLabel"].is_null() {
                    bail!("行列锚点须指向实际非空标签，不能使用越界列或 null");
                }
                if target["rowLabel"] != content["tables"][table]["rows"][row][target["rowLabelColumn"].as_u64().unwrap_or(0) as usize] || target["columnLabel"] != content["tables"][table]["columns"][col] {
                    bail!("REVISION_ANCHOR_MISMATCH：{path} 实际行列与审核指定不符，请按指标名与列名重新定位");
                }
            }
            if target["remove"] == true {
                if target["append"] == true || target.get("quote").is_some() || target.get("before") != Some(old) {
                    bail!("删除须提供完整 before，不能同时追加或局部引用");
                }
            } else if target["append"] == true {
                if let Some((rows_path, Some(_), _)) = table_rows_location(content, path) {
                    bail!("追加表格行请定位 {rows_path}，不能向已有行追加单元格");
                }
                if !old.is_string() && !old.is_array() {
                    bail!("append 只支持正文字符串或列表");
                }
            } else if let Some(quote) = target["quote"].as_str() {
                if quote.is_empty() || old.as_str().is_none_or(|s| s.matches(quote).count() != 1) {
                    bail!("修订原文必须在 {path} 中唯一且完整出现；不能凭概述匹配");
                }
            } else if !target.get("before").is_some_and(|v| v == old)
                || old.is_object()
                || (old.is_array() && !table_rows_location(content, path).is_some_and(|(_, row, _)| row.is_some()))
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
    let mut row_splices: Vec<(String, usize, Value, Vec<Value>)> = Vec::new();
    let mut removals: Vec<String> = Vec::new();
    let mut seen_table_rows = std::collections::BTreeSet::new();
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
            .ok_or_else(|| anyhow!("修改超出本次退回指定范围：item={item}、target={target}。请使用最新退回记录中的从零开始的下标"))?;
        let path = target["path"].as_str().unwrap();
        let table = table_rows_location(content, path);
        if target["remove"] == true {
            // Table row deletion shares the same descending splice queue as row
            // replacements so removing row R and replacing a different row R' in
            // the same table never shift each other's indices.
            if let Some((rows_path, Some(index), _)) = &table {
                if !seen_table_rows.insert((rows_path.clone(), *index)) {
                    bail!("同一表格行不能同时删除和修改：{path}");
                }
                row_splices.push((
                    rows_path.clone(),
                    *index,
                    target["before"].clone(),
                    Vec::new(),
                ));
            } else {
                removals.push(path.to_string());
            }
            continue;
        }
        let value = change
            .get("value")
            .ok_or_else(|| anyhow!("修订缺少 value"))?;
        if let Some((rows_path, Some(index), columns)) = &table {
            if target.get("before").is_some_and(Value::is_array) {
                if !seen_table_rows.insert((rows_path.clone(), *index)) {
                    bail!("同一表格行不能同时删除和修改：{path}");
                }
                row_splices.push((
                    rows_path.clone(),
                    *index,
                    target["before"].clone(),
                    replacement_rows(value, *columns)?,
                ));
                continue;
            }
            if target["append"] == true { bail!("追加表格行请定位 {rows_path}，不能向已有行追加单元格"); }
        }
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
                if let Some((_, None, columns)) = table {
                    array.extend(replacement_rows(value, columns)?);
                } else {
                    array.push(value.clone());
                }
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
    // Apply table-row structural changes (replacements and deletions) last and
    // in strict descending row-index order so every location still refers to
    // the frozen candidate, never shifted indices.
    row_splices.sort_by(|a, b| (&b.0, b.1).cmp(&(&a.0, a.1)));
    for (path, index, before, rows) in row_splices {
        let array = out.pointer_mut(&path).and_then(Value::as_array_mut).ok_or_else(|| anyhow!("表格结构已变化"))?;
        if array.get(index) != Some(&before) { bail!("表格行修订目标重叠或原值已变化；不能同时修改/删除整行和该行单元格"); }
        array.splice(index..=index, rows);
    }
    // Reject non-table-row structural overlap, then delete descending array indices.
    for path in &removals {
        for (i,j) in &seen {
            let other=items[*i]["editTargets"][*j]["path"].as_str().unwrap_or("");
            if other != path && (other.starts_with(&format!("{path}/")) || path.starts_with(&format!("{other}/"))) {
                bail!("删除位置与其他修订重叠");
            }
        }
    }
    removals.sort_by(|a,b| {
        let (ap,ak)=a.rsplit_once('/').unwrap(); let (bp,bk)=b.rsplit_once('/').unwrap();
        bp.cmp(ap).then_with(|| match (ak.parse::<usize>(),bk.parse::<usize>()) { (Ok(a),Ok(b))=>b.cmp(&a), _=>bk.cmp(ak) })
    });
    removals.dedup();
    for path in removals {
        let (parent,key)=path.rsplit_once('/').unwrap();
        let slot=out.pointer_mut(parent).ok_or_else(||anyhow!("删除位置已变化"))?;
        if let Some(array)=slot.as_array_mut() { let index=key.parse::<usize>()?; if index>=array.len(){bail!("删除下标越界");} array.remove(index); }
        else if let Some(object)=slot.as_object_mut() { object.remove(&key.replace("~1","/").replace("~0","~")); }
        else { bail!("删除目标必须属于列表或对象"); }
    }
    let missing: Vec<String> = items.iter().enumerate().flat_map(|(item, review)| {
        review["editTargets"].as_array().into_iter().flatten().enumerate().filter_map({
            let seen = &seen;
            move |(target, edit)| {
                // An append location can be provided solely to authorize an
                // evidence-only revision. Replacements are explicit fixes.
                if edit["append"] == true || seen.contains(&(item, target)) {
                    return None;
                }
                Some(format!("item={item}, target={target}, path={}", edit["path"].as_str().unwrap_or("")))
            }
        })
    }).collect();
    if !missing.is_empty() {
        bail!("REVISION_TARGETS_MISSING：本次退回的替换位置尚未全部修订：{}。请一起提交正文和表格的指定修改；纯补证仅在无需替换正文时可使用空 changes", missing.join("；"));
    }
    for item in items {
        for check in item["checks"].as_array().into_iter().flatten() {
            let path=check["path"].as_str().ok_or_else(||anyhow!("完成条件缺少 path"))?;
            let value=out.pointer(path);
            let failed = match check["kind"].as_str().unwrap_or("") {
                "absent" => match check.get("value") {
                    Some(target_val) => {
                        if let Some(arr) = value.and_then(Value::as_array) {
                            arr.iter().any(|v| v == target_val)
                        } else if let Some((parent, key)) = path.rsplit_once('/') {
                            if key.parse::<usize>().is_ok() {
                                if let Some(arr) = out.pointer(parent).and_then(Value::as_array) {
                                    arr.iter().any(|v| v == target_val)
                                } else {
                                    value == Some(target_val)
                                }
                            } else {
                                value == Some(target_val)
                            }
                        } else {
                            value == Some(target_val)
                        }
                    }
                    None => value.is_some(),
                },
                "equals" => value != check.get("value"),
                "notContains" => value.and_then(Value::as_str).is_none_or(|v| check["value"].as_str().is_none_or(|needle|v.contains(needle))),
                "contains" => value.and_then(Value::as_str).is_none_or(|v| check["value"].as_str().is_none_or(|needle|!v.contains(needle))),
                _ => bail!("未知修订完成条件"),
            };
            if failed { bail!("REVISION_POSTCONDITION：合并后未满足完成条件 {}",check); }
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
    if !strict {
        if args.get("revision").is_some() && args.get("content").is_none() {
            // Non-strict (direct full-revision) contract: if the model still
            // passed a legacy `revision` object without `content`, tell it cleanly.
            bail!("当前契约无需使用 revision 补丁；请直接传入修订后的完整 content、findingRefs 与 standardResponses 重交");
        }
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
    let items = effective_items(&conn, &id.task_id, &review)?;
    let scope_digest = crate::candidate::digest(&json!(items));
    if (items != parse(&review["rework_items"]).as_array().cloned().unwrap_or_default() && revision.get("scopeDigest").is_none()) || revision.get("scopeDigest").is_some_and(|v| v != &json!(scope_digest)) {
        let index_summary: Vec<String> = items
            .iter()
            .enumerate()
            .flat_map(|(i, item)| {
                let sid = item["standardId"].as_str().unwrap_or("?");
                item["editTargets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(move |(j, t)| {
                        format!(
                            "(item={i},target={j},{sid},{})",
                            t["path"].as_str().unwrap_or("?")
                        )
                    })
            })
            .take(30)
            .collect();
        bail!(
            "修订范围已补充，请重新读取 review.reworkItems 和 scopeDigest（最新 scopeDigest=\"{}\"，共 {} 项，目标索引：[{}]；可用 af_context_read(section=\"assignment\") 或 af_context_read(resultId=\"{}\", view=\"review\") 直接查看）",
            scope_digest,
            items.len(),
            index_summary.join(", "),
            previous["id"].as_str().unwrap_or("")
        );
    }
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
        let mut owned: std::collections::BTreeSet<String> = old_responses
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| {
                r["findingRefs"]
                    .as_array()
                    .is_some_and(|refs| refs.contains(old))
            })
            .filter_map(|response| response["standardId"].as_str().map(str::to_owned))
            .collect();
        // A response-only revision can drop its per-standard reference while
        // the result-level reference is deliberately retained. Its ownership
        // remains in the immutable revision ancestry; do not make it impossible
        // to replace that obsolete fact in a later authorized correction.
        if owned.is_empty() && finding_refs.contains(old) {
            let mut ancestor = previous["revision_of"].as_str().map(str::to_owned);
            let mut visited = std::collections::BTreeSet::new();
            while let Some(rid) = ancestor {
                if !visited.insert(rid.clone()) { bail!("修订来源链存在循环，无法安全确定结论归属"); }
                let Some(row) = get_json(&conn, "SELECT standard_responses,revision_of FROM execution_results WHERE task_id=? AND id=? AND task_contract_id=?",
                    params![id.task_id, rid, contract])? else { break; };
                owned.extend(parse(&row["standard_responses"]).as_array().into_iter().flatten()
                    .filter(|response| response["findingRefs"].as_array().is_some_and(|refs| refs.contains(old)))
                    .filter_map(|response| response["standardId"].as_str().map(str::to_owned)));
                if !owned.is_empty() { break; }
                ancestor = row["revision_of"].as_str().map(str::to_owned);
            }
        }
        if owned.is_empty()
            || owned
                .iter()
                .any(|standard| !affected.contains(standard.as_str()))
        {
            bail!("不能替换未被退回部分使用的结论；需先由审核说明受影响位置");
        }
        let new = replacement["to"]
            .as_str()
            .ok_or_else(|| anyhow!("findingReplacements.to 须为已保存的新结论 ID"))?;
        finding_refs.retain(|f| f != old);
        if !finding_refs.iter().any(|reference| reference.as_str() == Some(new)) {
            finding_refs.push(json!(new));
        }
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
    out["_revisionAudit"] = json!({"baseResultId":previous["id"],"candidateDigest":previous["candidate_digest"],"reviewId":review["id"],"scopeDigest":scope_digest,"changes":revision["changes"],"findingReplacements":revision["findingReplacements"]});
    Ok(out)
}

pub(super) fn extend_scope(conn: &rusqlite::Connection, id: &ExecIdentity, target: &Value, scope: &Value) -> Result<(Value, String, usize)> {
    if !matches!(target["status"].as_str(),Some("STARTING"|"ACTIVE")) { bail!("只能补充当前正在修订的执行"); }
    let node=target["plan_node_id"].as_str().unwrap_or("");
    let spec=current_spec(conn,&id.task_id,node)?.ok_or_else(||anyhow!("缺少当前契约"))?;
    require_current_contract(conn,&id.task_id,node,target["task_contract_id"].as_str().unwrap_or(""),target["task_spec_digest"].as_str().unwrap_or(""),"补充修订范围")?;
    let row=get_json(conn,"SELECT * FROM execution_results WHERE task_id=? AND plan_node_id=? AND task_contract_id=? ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id,node,spec.contract_id])?.ok_or_else(||anyhow!("缺少修订底稿"))?;
    if row["review_state"]!="REWORK" || scope["baseResultId"]!=row["id"] || scope["candidateDigest"]!=row["candidate_digest"] { bail!("只能补充当前被退回的同一底稿，不能修改已提交的新结果"); }
    let (_,candidate)=verified_candidate(conn,&id.task_id,&row)?;
    let candidate=candidate.ok_or_else(||anyhow!("缺少冻结底稿"))?;
    let review=get_json(conn,"SELECT id,rework_items FROM result_reviews WHERE task_id=? AND result_id=? AND decision='rework' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![id.task_id,row["id"].as_str().unwrap()])?.ok_or_else(||anyhow!("缺少退回记录"))?;
    let mut effective=effective_items(conn,&id.task_id,&review)?;
    let current_digest = crate::candidate::digest(&json!(effective));
    if scope["reviewId"]!=review["id"] || scope["scopeDigest"]!=json!(current_digest) {
        bail!("补充要求的审核版本或范围已变化，请重新读取（当前 reviewId={}，scopeDigest=\"{}\"）", review["id"].as_str().unwrap_or(""), current_digest);
    }
    let (_,mut items)=crate::task_contract::validate_review(&spec,"rework",&Value::Null,&scope["items"],"")?;
    normalize_rework_items(&mut items);
    validate_new_targets(&candidate["content"],&items)?;
    // Append-only means existing item/target indices stay stable. New locations
    // must not overlap a previous authorization; revise its completion condition
    // through coordination, never silently replace a frozen review instruction.
    let old_paths:Vec<_>=effective.iter().flat_map(|i|i["editTargets"].as_array().into_iter().flatten()).collect();
    for item in &items { for t in item["editTargets"].as_array().into_iter().flatten() {
        if old_paths.iter().any(|old| old["path"]==t["path"] && (old.get("quote").is_none() || t.get("quote").is_none() || old["quote"]==t["quote"])) {
            bail!("补充范围与已有目标重复；同一位置应按原授权修订");
        }
    }}
    effective.extend(items.iter().cloned());
    // Legacy targets may predate anchors; check their patch validity without
    // forcing a historical review rewrite.
    validate_targets(&candidate["content"],&effective)?;
    let new_digest = crate::candidate::digest(&json!(effective));
    let mut normalized_scope = scope.clone();
    normalized_scope["items"] = json!(items);
    Ok((normalized_scope, new_digest, effective.len()))
}

/// A bounded revision cycle is separate from process recovery. Count actual
/// returned candidates in this contract since the last convergence boundary
/// (user override answer, prior acceptance of this contract, or explicit node
/// reset via plan.revision_requested), never role generations or scope edits.
pub(super) fn revision_budget(
    state: &AppState,
    id: &ExecIdentity,
    row: &Value,
    feedback: &str,
) -> Result<Option<Value>> {
    let contract = row["task_contract_id"].as_str().unwrap_or("");
    if contract.is_empty() {
        return Ok(None);
    }
    let node_id = row["plan_node_id"].as_str().unwrap_or("");
    state.db.write(|tx| {
        let pending = get_json(
            &tx.tx,
            "SELECT id FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.revisionContractId')=?",
            params![id.task_id, contract],
        )?;
        if let Some(p) = pending {
            return Ok(Some(json!({
                "status": "REVISION_BLOCKED",
                "requestId": p["id"],
                "note": "系统已向用户发出确认请求，返工已暂停并保留待审结果。请直接结束本轮等待用户答复，不要重复退回、不要重派，也不要再调用 af_ask_user 重复弹窗。"
            })));
        }
        // Reset the 3-round counter after:
        // 1) a user answered a previous revision-budget prompt for this contract,
        // 2) a result under this contract was accepted (previous cycle converged), or
        // 3) main explicitly reset this node via plan.revision_requested.
        let reset_seq: i64 = tx.tx.query_row(
            "SELECT MAX(seq) FROM (
                SELECT 0 AS seq
                UNION ALL
                SELECT COALESCE(MAX(x.seq), 0) FROM audit_events x
                  WHERE x.task_id=? AND x.type='request.answered'
                    AND json_extract(x.payload,'$.requestId') IN (
                        SELECT h.id FROM human_requests h
                         WHERE h.task_id=? AND json_extract(h.meta,'$.revisionContractId')=?
                    )
                UNION ALL
                SELECT COALESCE(MAX(x.seq), 0) FROM audit_events x
                  JOIN execution_results er ON er.id=json_extract(x.payload,'$.resultId') AND er.task_id=x.task_id
                 WHERE x.task_id=? AND er.task_contract_id=?
                   AND x.type='result.reviewed' AND json_extract(x.payload,'$.decision') IN ('accept','self_verify')
                UNION ALL
                SELECT COALESCE(MAX(x.seq), 0) FROM audit_events x
                 WHERE x.task_id=? AND x.type='plan.revision_requested'
                   AND (?<>'' AND EXISTS (
                       SELECT 1 FROM json_each(COALESCE(json_extract(x.payload,'$.affectedNodes'),'[]'))
                        WHERE json_each.value=?
                   ))
            )",
            params![
                id.task_id, id.task_id, contract,
                id.task_id, contract,
                id.task_id, node_id, node_id
            ],
            |r| r.get(0),
        )?;
        let rounds: i64 = tx.tx.query_row(
            "SELECT COUNT(DISTINCT r.id) FROM execution_results r
               JOIN audit_events a ON a.task_id=r.task_id AND json_extract(a.payload,'$.resultId')=r.id
              WHERE r.task_id=? AND r.task_contract_id=?
                AND a.type='result.reviewed' AND json_extract(a.payload,'$.decision')='rework'
                AND a.seq>?",
            params![id.task_id, contract, reset_seq],
            |r| r.get(0),
        )?;
        if rounds < 3 {
            return Ok(None);
        }
        let request = new_id("req");
        let title = if node_id.is_empty() {
            "修订多轮未收敛，需要决定下一步".to_string()
        } else {
            format!("节点 {node_id} 修订多轮未收敛，需要决定下一步")
        };
        let detail = clip_text(feedback.trim(), 600);
        let body = if detail.is_empty() {
            "这部分内容已退回修订三轮，仍有未解决的问题。已保留最新稿件和全部审核记录，尚未验收通过。可以要求继续集中修订，或先停止并检查标准、资料与修改要求。".to_string()
        } else {
            format!(
                "这部分内容已退回修订三轮，仍有未解决的问题。已保留最新稿件和全部审核记录，尚未验收通过。\n\n本轮待解决摘要：{detail}\n\n可以要求继续集中修订，或先停止并检查标准、资料与修改要求。"
            )
        };
        let generation: i64 = tx.tx.query_row(
            "SELECT generation FROM executions WHERE id=?",
            params![id.execution_id],
            |r| r.get(0),
        )?;
        tx.tx.execute(
            "INSERT INTO human_requests(id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,meta,created_at) VALUES(?,?,?,?,'question','PENDING',?,?,?,'9999-12-31T23:59:59.999Z',?,?)",
            params![
                request,
                id.task_id,
                id.execution_id,
                generation,
                title,
                body,
                json!([
                    {"label": "继续集中修订，保留已完成内容", "value": "revise"},
                    {"label": "先停止，检查修改要求", "value": "stop"}
                ]).to_string(),
                json!({"askId":request,"revisionContractId":contract,"resultId":row["id"],"nodeId":node_id,"rounds":rounds}).to_string(),
                now()
            ],
        )?;
        tx.tx.execute(
            "UPDATE executions SET run_state='WAITING_USER',updated_at=? WHERE id=?",
            params![now(), id.execution_id],
        )?;
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::af(),
            "request.created",
            json!({"requestId":request,"kind":"question","title":title}),
        )?;
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::af(),
            "revision.blocked",
            json!({"requestId":request,"contractId":contract,"resultId":row["id"],"nodeId":node_id,"rounds":rounds}),
        )?;
        Ok(Some(json!({
            "status": "REVISION_BLOCKED",
            "requestId": request,
            "rounds": rounds,
            "note": format!("{body}\n\n系统已创建用户确认请求 {request}，请直接结束本轮等待用户答复，不要再调用 af_ask_user 重复弹窗。")
        })))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn anchors_reject_wrong_row_with_identical_missing_values() {
        let content=json!({"tables":[{"columns":["指标","说明"],"rows":[["固定资产周转率","缺输入"],["应收账款周转率","缺输入"]]}]});
        let mut items=vec![json!({"editTargets":[{"path":"/tables/0/rows/1/1","before":"缺输入","rowLabel":"固定资产周转率","columnLabel":"说明"}]})];
        assert!(validate_new_targets(&content,&items).unwrap_err().to_string().contains("REVISION_ANCHOR_MISMATCH"));
        items[0]["editTargets"][0]["path"]=json!("/tables/0/rows/0/1");
        validate_new_targets(&content,&items).unwrap();
    }

    #[test]
    fn remove_metadata_entries_descending_and_check_merged_content() {
        let content=json!({"body":"新结论，旧结论仍成立。","sources":["保留","撤回甲","撤回乙","保留末项"],"data":{"obsolete":{"period":"旧期间"},"keep":"保留"}});
        let items=vec![json!({"editTargets":[{"path":"/body","quote":"旧结论仍成立。"},{"path":"/sources/1","before":"撤回甲","remove":true},{"path":"/sources/2","before":"撤回乙","remove":true},{"path":"/data/obsolete","before":{"period":"旧期间"},"remove":true}],"checks":[{"path":"/body","kind":"notContains","value":"旧结论"},{"path":"/data/obsolete","kind":"absent"}]})];
        let mut changes=json!([{"item":0,"target":0,"value":"旧结论仍成立。"},{"item":0,"target":1},{"item":0,"target":2},{"item":0,"target":3}]);
        assert!(patch_content(&content,&items,&changes).unwrap_err().to_string().contains("REVISION_POSTCONDITION"));
        changes[0]["value"]=json!("按当前口径适用。");
        let output=patch_content(&content,&items,&changes).unwrap();
        assert_eq!(output["sources"],json!(["保留","保留末项"]));
        assert_eq!(output["data"],json!({"keep":"保留"}));
    }

    use super::*;
    #[test]
    #[ignore = "requires a read-only incident export in AF_REVISION_REPLAY_JSON"]
    fn replay_incident_merges_two_historical_rounds_without_changing_other_content() {
        let path=std::env::var("AF_REVISION_REPLAY_JSON").unwrap();
        let fixture:Value=serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(validate_new_targets(&fixture["content"],fixture["wrongItems"].as_array().unwrap()).unwrap_err().to_string().contains("REVISION_ANCHOR_MISMATCH"));
        validate_new_targets(&fixture["content"],fixture["items"].as_array().unwrap()).unwrap();
        let result=patch_content(&fixture["content"],fixture["items"].as_array().unwrap(),&fixture["changes"]).unwrap();
        assert_eq!(result,fixture["expected"],"one complete patch must match the finally accepted historical content byte for byte");
        println!("Incident replay: wrong-row review rejected before dispatch; 2 historical revision submissions -> 1 complete patch; all untouched content preserved.");
    }
    #[test]
    fn table_append_and_structural_repair_preserve_other_rows() {
        let content = json!({"body":"保留正文","tables":[{"columns":["名称","值"],"rows":[["原行",1]]}]});
        let append = [json!({"editTargets":[{"path":"/tables/0/rows","append":true}]})];
        for value in [json!(["新增",2]), json!([["新增",2],["另行",3]])] {
            let patched = patch_content(&content, &append, &json!([{"item":0,"target":0,"value":value}])).unwrap();
            assert_eq!(patched["tables"][0]["rows"][1], json!(["新增",2]));
            assert_eq!(patched["tables"][0]["rows"][0], content["tables"][0]["rows"][0]);
            assert_eq!(patched["body"], content["body"]);
        }
        assert!(patch_content(&content, &append, &json!([{"item":0,"target":0,"value":[["缺列"]]}])).is_err());
        let malformed = json!({"tables":[{"columns":["名称","值"],"rows":[["保留",1],[["甲",2],["乙",3]],["后行",4]]}]});
        let items = [json!({"editTargets":[{"path":"/tables/0/rows/1","before":malformed["tables"][0]["rows"][1]},{"path":"/tables/0/rows/2/1","before":4}]})];
        let fixed = patch_content(&malformed, &items, &json!([{"item":0,"target":0,"value":[["甲",2],["乙",3]]},{"item":0,"target":1,"value":5}])).unwrap();
        assert_eq!(fixed["tables"][0]["rows"], json!([["保留",1],["甲",2],["乙",3],["后行",5]]));
        let overlap = [json!({"editTargets":[{"path":"/tables/0/rows/0","before":["原行",1]},{"path":"/tables/0/rows/0/1","before":1}]})];
        assert!(patch_content(&content, &overlap, &json!([{"item":0,"target":0,"value":["重写",2]},{"item":0,"target":1,"value":3}])).is_err());
        assert!(validate_targets(&content, &[json!({"editTargets":[{"path":"/tables/0/rows","before":content["tables"][0]["rows"]}]})]).is_err());
    }
    #[test]
    fn revision_reports_all_omitted_replacements_and_allows_evidence_only_review() {
        let content = json!({"body":"旧结论。", "table":[["旧值", "旧状态"]]});
        let items = vec![json!({"editTargets":[{"path":"/body","quote":"旧结论。"},{"path":"/table/0/0","before":"旧值"},{"path":"/table/0/1","before":"旧状态"}]})];
        let error = patch_content(&content, &items, &json!([{"item":0,"target":1,"value":"新值"}])).unwrap_err().to_string();
        assert!(error.contains("REVISION_TARGETS_MISSING"));
        assert!(error.contains("item=0, target=0, path=/body"));
        assert!(error.contains("item=0, target=2, path=/table/0/1"));
        let evidence_only = [json!({"editTargets":[{"path":"/body","append":true}]})];
        assert_eq!(patch_content(&content, &evidence_only, &json!([])).unwrap(), content);
    }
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

    #[test]
    fn table_row_deletion_and_different_row_replacement_coexist_in_same_patch() {
        let content = json!({
            "body": "旧正文。",
            "tables": [{
                "columns": ["指标", "值", "说明"],
                "rows": [
                    ["保留行", "1", "原样"],
                    ["待扩行", "2", "拆成两行"],
                    ["待改单元格", "3", "旧说明"],
                    ["待删末行", "4", "合并缺口"]
                ]
            }]
        });
        let items = vec![
            json!({
                "editTargets": [
                    {"path": "/body", "quote": "旧正文。"},
                    {"path": "/tables/0/rows/1", "before": ["待扩行", "2", "拆成两行"]},
                    {"path": "/tables/0/rows/2/2", "before": "旧说明", "rowLabel": "待改单元格", "columnLabel": "说明"},
                    {"path": "/tables/0/rows/3", "before": ["待删末行", "4", "合并缺口"], "remove": true}
                ]
            })
        ];
        validate_new_targets(&content, &items).unwrap();
        let patched = patch_content(
            &content,
            &items,
            &json!([
                {"item": 0, "target": 0, "value": "新正文。"},
                {"item": 0, "target": 1, "value": [["拆分甲", "2a", "新甲"], ["拆分乙", "2b", "新乙"]]},
                {"item": 0, "target": 2, "value": "新说明"},
                {"item": 0, "target": 3}
            ]),
        )
        .unwrap();
        assert_eq!(patched["body"], "新正文。");
        assert_eq!(
            patched["tables"][0]["rows"],
            json!([
                ["保留行", "1", "原样"],
                ["拆分甲", "2a", "新甲"],
                ["拆分乙", "2b", "新乙"],
                ["待改单元格", "3", "新说明"]
            ])
        );
        // Same-row conflict (delete + cell edit, or delete + row replace) is rejected at review time.
        let same_row_cell = vec![json!({
            "editTargets": [
                {"path": "/tables/0/rows/3", "before": ["待删末行", "4", "合并缺口"], "remove": true},
                {"path": "/tables/0/rows/3/2", "before": "合并缺口", "rowLabel": "待删末行", "columnLabel": "说明"}
            ]
        })];
        assert!(validate_new_targets(&content, &same_row_cell).is_err());
        let cell_remove = vec![json!({
            "editTargets": [
                {"path": "/tables/0/rows/2/2", "before": "旧说明", "remove": true}
            ]
        })];
        assert!(validate_targets(&content, &cell_remove).is_err());
    }

    #[test]
    fn absent_check_handles_array_element_shift_by_value() {
        let content = json!({
            "data": {
                "judgements": {
                    "financialEvents": {
                        "unverified": ["85", "87", "88"]
                    }
                }
            }
        });
        // Bare index absent check without value must be rejected at review time.
        let bare = vec![json!({
            "editTargets": [
                {"path": "/data/judgements/financialEvents/unverified/0", "before": "85", "remove": true}
            ],
            "checks": [
                {"path": "/data/judgements/financialEvents/unverified/0", "kind": "absent"}
            ]
        })];
        assert!(validate_targets(&content, &bare).is_err());

        // Value-qualified absent checks work both on `/arr/0` and `/arr` even
        // when "88" shifts into index 0 after removing "85" and "87".
        let with_val = vec![json!({
            "editTargets": [
                {"path": "/data/judgements/financialEvents/unverified/0", "before": "85", "remove": true},
                {"path": "/data/judgements/financialEvents/unverified/1", "before": "87", "remove": true}
            ],
            "checks": [
                {"path": "/data/judgements/financialEvents/unverified/0", "kind": "absent", "value": "85"},
                {"path": "/data/judgements/financialEvents/unverified", "kind": "absent", "value": "87"}
            ]
        })];
        validate_new_targets(&content, &with_val).unwrap();
        let out = patch_content(&content, &with_val, &json!([{"item": 0, "target": 0}, {"item": 0, "target": 1}])).unwrap();
        assert_eq!(out["data"]["judgements"]["financialEvents"]["unverified"], json!(["88"]));

        // If a still-present value ("88") is checked as absent, postcondition must still fail.
        let still_there = vec![json!({
            "editTargets": [
                {"path": "/data/judgements/financialEvents/unverified/0", "before": "85", "remove": true}
            ],
            "checks": [
                {"path": "/data/judgements/financialEvents/unverified", "kind": "absent", "value": "88"}
            ]
        })];
        assert!(
            patch_content(&content, &still_there, &json!([{"item": 0, "target": 0}]))
                .unwrap_err()
                .to_string()
                .contains("REVISION_POSTCONDITION")
        );
    }
}
