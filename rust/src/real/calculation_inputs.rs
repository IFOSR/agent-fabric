//! Materialize explicitly selected, frozen rule parameters with immutable
//! provenance. They remain C-level analytical inputs, never issuer disclosures
//! or institutional approvals.
use super::*;
use crate::calculation::input_sources::{self, InputSource};
use crate::scenario::schema::{EffectiveScenario, KnowledgeDef};

fn source(
    effective: &EffectiveScenario,
    id: &ExecIdentity,
    rule: &crate::domain::RuleDef,
    variable: &str,
) -> Result<Option<(InputSource, KnowledgeDef)>> {
    let Some(contract) = input_sources::contracts(rule)?.remove(variable) else {
        return Ok(None);
    };
    let knowledge = effective
        .knowledge
        .iter()
        .find(|k| k.id == contract.knowledge_id())
        .ok_or_else(|| anyhow!("冻结公式参数知识 {} 不存在", contract.knowledge_id()))?;
    if !knowledge_visible(knowledge, &id.role) {
        bail!("参数知识未对当前角色开放");
    }
    input_sources::verify_knowledge(
        &contract,
        rule.params
            .get("inputUnits")
            .and_then(|u| u.get(variable))
            .and_then(Value::as_str)
            .unwrap_or(""),
        &knowledge.text,
        &knowledge.kind,
    )?;
    Ok(Some((contract, knowledge.clone())))
}

fn independent(input: &Value) -> Result<()> {
    if [
        "evidenceId",
        "findingId",
        "derivation",
        "quote",
        "unitEvidence",
    ]
    .iter()
    .any(|field| input.get(*field).is_some())
    {
        bail!("独立情景假设或规则参数不能借用年报 evidenceId、findingId、quote 或自填计算链");
    }
    Ok(())
}

pub(super) fn validate_assumption(
    effective: &EffectiveScenario,
    id: &ExecIdentity,
    rule: &crate::domain::RuleDef,
    variable: &str,
    input: &Value,
) -> Result<()> {
    independent(input)?;
    if input.get("parameter").is_some() {
        bail!("parameter 与 assumption 不能同时提供");
    }
    for field in ["rationale", "limitations"] {
        if input["assumption"][field]
            .as_str()
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            bail!("情景假设必须提供 assumption.{}", field);
        }
    }
    if rule.inputs.get(variable).map(|i| i.metric.as_str()) != input["metric"].as_str() {
        bail!("情景假设必须绑定冻结公式输入指标；财务原值必须取证");
    }
    match source(effective,id,rule,variable)? {
        Some((InputSource::ScenarioAssumption { allowed_values,.. },_)) => {
            if !input["value"].as_f64().is_some_and(|v|allowed_values.contains(&v)) {
                bail!("情景值不在冻结公式允许范围内；请先补充参数依据或提出具体用户决定请求");
            }
        }
        None if input["metric"].as_str().unwrap_or("").starts_with("sensitivity.assumptions.") => (),
        _ => bail!("只有冻结公式声明的情景输入或 sensitivity.assumptions 输入可登记为情景假设；财务原值必须取证。请读取规则的 params.inputSources；旧契约无来源声明时先补真实资料或提出具体用户请求，不要重复尝试同一输入"),
    }
    Ok(())
}

pub(super) fn prepare_parameter(
    effective: &EffectiveScenario,
    id: &ExecIdentity,
    rule: &crate::domain::RuleDef,
    variable: &str,
    input: &Value,
) -> Result<(Value, Value)> {
    independent(input)?;
    if input.get("assumption").is_some() {
        bail!("parameter 与 assumption 不能同时提供");
    }
    let Some((InputSource::KnowledgeParameter { choices, .. }, knowledge)) =
        source(effective, id, rule, variable)?
    else {
        bail!("冻结公式未声明 {} 的规则参数来源，不能将知识ID当作证据。请补真实来源或提出具体用户请求",variable);
    };
    let selection = &input["parameter"];
    let choice_id = selection["choice"].as_str().unwrap_or("");
    let choice = choices.get(choice_id).ok_or_else(|| {
        anyhow!(
            "规则参数 {} 的分类不存在；请读取冻结公式 params.inputSources",
            variable
        )
    })?;
    if selection["rationale"]
        .as_str()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        bail!("规则参数必须说明 parameter.rationale 分类选择依据");
    }
    if input["metric"].as_str() != rule.inputs.get(variable).map(|i| i.metric.as_str()) {
        bail!("规则参数必须使用冻结公式声明的指标，不能替代公司财务原值");
    }
    if input
        .get("value")
        .is_some_and(|v| v.as_f64() != Some(choice.value))
    {
        bail!("规则参数取值由冻结分类生成，不能覆盖");
    }
    let mut claim = input.clone();
    claim
        .as_object_mut()
        .ok_or_else(|| anyhow!("规则参数输入必须为对象"))?
        .remove("parameter");
    claim["value"] = json!(choice.value);
    let provenance = json!({"ruleId":rule.id,"variable":variable,"choice":choice_id,"label":choice.label,
        "knowledgeId":knowledge.id,"knowledgeDigest":crate::scenario::digest_text(&knowledge.text),
        "revisionId":effective.revision_id,"sourceRef":knowledge.source_ref,"sourceQuote":choice.quote,
        "sourceAuthority":knowledge.authority,"sourceStatus":knowledge.status,
        "rationale":selection["rationale"],"purpose":"theoretical","approvedByUser":false,
        "institutionallyApproved":false,"claim":claim});
    Ok((claim, provenance))
}

pub(super) fn persist(
    state: &AppState,
    id: &ExecIdentity,
    claim: &Value,
    proposal: &Value,
    doc_type: &str,
    meta_key: &str,
    description: &str,
    event: &str,
) -> Result<Value> {
    let text = format!(
        "{}\n{}",
        description,
        serde_json::to_string_pretty(proposal)?
    );
    let client_id = format!("{}:{}", doc_type, crate::scenario::digest_text(&text));
    let material = materials::upload_by_actor(
        &state.db,
        &state.blobs,
        &id.task_id,
        Actor::agent(&id.execution_id, &id.role),
        &format!(
            "{} · {}.txt",
            description.split('（').next().unwrap_or(description),
            claim["metric"].as_str().unwrap_or("")
        ),
        Some("text/plain"),
        text.as_bytes(),
        Some(&client_id),
        None,
        Some(doc_type),
    )?;
    let version = material["materialVersionId"].as_str().unwrap();
    state.db.write(|tx| {
        tx.tx.execute(
            "UPDATE artifact_versions SET meta=json_set(meta,?,json(?)) WHERE id=?",
            params![format!("$.{meta_key}"), proposal.to_string(), version],
        )?;
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            event,
            json!({"materialVersionId":version,"proposal":proposal,"authority":"C"}),
        )?;
        Ok(())
    })?;
    let mut registered = claim.clone();
    registered["evidenceId"] = json!(materials::ensure_evidence(
        &state.db,
        &state.blobs,
        &id.task_id,
        version,
        &text
    )?);
    registered["quote"] = json!(text);
    Ok(registered)
}

pub(super) fn register_parameter(
    state: &AppState,
    id: &ExecIdentity,
    claim: &Value,
    provenance: &Value,
) -> Result<Value> {
    persist(
        state,
        id,
        claim,
        provenance,
        "frozen-calculation-parameter",
        "calculationParameter",
        "冻结规则参数（分析分类选择，仅用于理论测算；不是公司披露事实或银行审批授权）",
        "calculation.parameter_selected",
    )
}

/// Applies equally to newly selected parameters and references to persisted
/// ones. Dm and Di cannot silently select different industry classifications.
pub(super) fn verify_selection_groups(
    state: &AppState,
    task_id: &str,
    rule: &crate::domain::RuleDef,
    inputs: &std::collections::BTreeMap<String, Value>,
    pending: &std::collections::BTreeMap<String, (Value, Value)>,
) -> Result<()> {
    let mut groups = std::collections::BTreeMap::<String, String>::new();
    let mut unclassified_groups = std::collections::BTreeSet::new();
    for (variable, source) in input_sources::contracts(rule)? {
        if source.selection_group().is_empty() {
            continue;
        }
        let selection = if let Some((_, provenance)) = pending.get(&variable) {
            provenance.clone()
        } else {
            let eid = inputs
                .get(&variable)
                .and_then(|i| i["evidenceId"].as_str())
                .unwrap_or("");
            let row=state.db.read(|c|get_json(c,"SELECT av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.task_id=? AND e.id=?",params![task_id,eid]))?;
            let meta: Value = row
                .and_then(|r| serde_json::from_str(r["meta"].as_str().unwrap_or("")).ok())
                .unwrap_or_default();
            meta["calculationParameter"].clone()
        };
        let Some(choice) = selection["choice"].as_str() else {
            unclassified_groups.insert(source.selection_group().to_string());
            continue;
        };
        if groups
            .insert(source.selection_group().to_string(), choice.to_string())
            .is_some_and(|previous| previous != choice)
        {
            bail!(
                "同一参数分类组 {} 必须选择相同分类，不能混用大中/小微或不同行业",
                source.selection_group()
            );
        }
    }
    if unclassified_groups
        .iter()
        .any(|group| groups.contains_key(group))
    {
        bail!(
            "同一参数分类组不能混用冻结分类参数与未分类原值；请统一显式选择分类并保留原始取值依据"
        );
    }
    Ok(())
}

pub(super) fn verify_parameter(
    state: &AppState,
    task_id: &str,
    claim: &Value,
    meta: &Value,
    parent_rule: &str,
) -> Result<()> {
    let stored = &meta["calculationParameter"];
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
            claim[field].as_f64() == stored["claim"][field].as_f64()
        } else {
            claim[field] == stored["claim"][field]
        };
        if !same {
            bail!("规则参数不能改作公司事实或其他口径：{} 不匹配", field);
        }
    }
    if !parent_rule.is_empty() && stored["ruleId"] != parent_rule {
        bail!("规则参数不能用于未声明的公式");
    }
    let effective = state
        .scenarios
        .for_task(task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario missing"))?;
    let rule = effective
        .rules
        .iter()
        .find(|r| r.id == stored["ruleId"].as_str().unwrap_or(""))
        .ok_or_else(|| anyhow!("参数公式不在任务冻结契约内"))?;
    let variable = stored["variable"].as_str().unwrap_or("");
    let Some(InputSource::KnowledgeParameter {
        choices,
        knowledge_id,
        ..
    }) = input_sources::contracts(rule)?.remove(variable)
    else {
        bail!("规则参数来源不在冻结契约内");
    };
    let choice = choices
        .get(stored["choice"].as_str().unwrap_or(""))
        .ok_or_else(|| anyhow!("规则参数分类不存在"))?;
    let knowledge = effective
        .knowledge
        .iter()
        .find(|k| k.id == knowledge_id)
        .ok_or_else(|| anyhow!("参数知识不存在"))?;
    if stored["revisionId"] != effective.revision_id
        || stored["knowledgeDigest"] != crate::scenario::digest_text(&knowledge.text)
        || stored["knowledgeId"] != knowledge_id
        || stored["sourceQuote"] != choice.quote
        || claim["value"].as_f64() != Some(choice.value)
        || claim["metric"].as_str() != rule.inputs.get(variable).map(|i| i.metric.as_str())
    {
        bail!("规则参数与冻结知识或分类取值不一致");
    }
    Ok(())
}
