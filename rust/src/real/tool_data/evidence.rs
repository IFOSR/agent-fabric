// Split from `real/tool_data.rs` by responsibility (F-16).
use super::*;

/// Keep full recursive provenance in the finding/audit store. Repeating it in
/// every model reply can exhaust the context before report writing starts.
pub(crate) fn claim_summary(claim: &Value) -> Value {
    let mut summary = claim.clone();
    if let Some(derivation) = claim.get("derivation").filter(|d| !d.is_null()) {
        summary["derivation"] = json!({"ruleId":derivation["ruleId"],"expression":derivation["expression"],"packageId":derivation["packageId"],"status":derivation["status"],"evidenceIds":crate::calculation::evidence_ids(claim),"inputCount":derivation["inputs"].as_object().map(|o|o.len()),"fullProvenanceStored":true});
    }
    summary
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Claim {
    pub(crate) metric: String,
    pub(crate) value: f64,
    #[serde(default)]
    pub(crate) unit: String,
    #[serde(default)]
    pub(crate) entity: String,
    #[serde(default)]
    pub(crate) period: String,
    #[serde(
        default,
        rename = "sourcePeriod",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) source_period: Option<String>,
    #[serde(
        default,
        rename = "unitEvidence",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) unit_evidence: Option<Value>,
    #[serde(default)]
    pub(crate) scope: String,
    #[serde(rename = "evidenceId")]
    pub(crate) evidence_id: String,
    #[serde(default)]
    pub(crate) quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) derivation: Option<Value>,
}

pub(crate) struct VerifiedEvidence {
    pub(crate) items: Vec<Value>,
    pub(crate) authorities: Vec<String>,
    pub(crate) all_have_locator: bool,
}

impl VerifiedEvidence {
    pub(crate) fn ctx(&self) -> crate::domain::checker::EvidenceContext {
        crate::domain::checker::EvidenceContext {
            authorities: self.authorities.clone(),
            all_have_locator: self.all_have_locator,
            count: self.items.len(),
        }
    }
    pub(crate) fn snapshot(&self) -> Vec<Value> {
        self.items.clone()
    }
}

/// Every reference must exist for this task and carry a usable locator.
pub(crate) fn verify_evidence(
    state: &AppState,
    id: &ExecIdentity,
    evidence: &[String],
) -> Result<VerifiedEvidence> {
    let mut items = Vec::new();
    let mut authorities = Vec::new();
    let mut all_have_locator = true;
    for ev in evidence {
        let row = state.db.read(|c| {
            get_json(
                c,
                "SELECT e.id, e.locator, e.quote, e.material_version_id, e.authority,
                        av.kind AS material_kind, av.name AS material_name, av.meta AS material_meta
                   FROM evidence e LEFT JOIN artifact_versions av ON av.id=e.material_version_id
                  WHERE e.id=? AND e.task_id=?",
                params![ev, id.task_id],
            )
        })?;
        let Some(row) = row else {
            bail!("证据 {} 不存在或不属于本任务", ev);
        };
        let locator: Value = row["locator"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let has_locator = locator
            .get("line")
            .and_then(Value::as_i64)
            .map(|v| v > 0)
            .unwrap_or(false)
            || locator.get("page").is_some();
        if !has_locator {
            all_have_locator = false;
        }
        let meta: Value = row["material_meta"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        // Authority is stamped when the evidence is created and re-derived here
        // only as a fallback (older rows). It is never taken from the request.
        let stored = row["authority"].as_str().unwrap_or("");
        let level = if matches!(stored, "A" | "B" | "C") {
            stored.to_string()
        } else {
            crate::source::authority_for(
                row["material_kind"].as_str().unwrap_or(""),
                &meta,
                row["material_name"].as_str().unwrap_or(""),
            )
            .to_string()
        };
        authorities.push(level);
        items.push(json!({
            "evidenceId": ev,
            "materialVersionId": row["material_version_id"],
            "locator": locator,
            "quote": row["quote"],
        }));
    }
    if !all_have_locator {
        bail!("引用的证据缺少可用定位（行号/页码），不能作为结论依据");
    }
    Ok(VerifiedEvidence {
        items,
        authorities,
        all_have_locator,
    })
}

/// Claims are the only accepted numeric input. Each claim must point at a cited
/// evidence id, so the number and the source cannot drift apart.
pub(crate) fn parse_claims(raw: &Value, verified: &VerifiedEvidence) -> Result<Vec<Claim>> {
    let mut out = Vec::new();
    let Some(items) = raw.as_array() else {
        return Ok(out);
    };
    let cited: std::collections::BTreeSet<String> = verified
        .items
        .iter()
        .filter_map(|item| item["evidenceId"].as_str().map(ToString::to_string))
        .collect();
    for item in items {
        if item.get("derivation").is_some() {
            bail!("派生指标只能通过 af_calculate 由冻结公式计算，不能提交自填计算链");
        }
        let metric = item["metric"].as_str().unwrap_or("").trim().to_string();
        if metric.is_empty() {
            bail!("claim 缺少 metric");
        }
        let Some(value) = item["value"].as_f64() else {
            bail!("claim {} 缺少数值 value", metric);
        };
        let evidence_id = item["evidenceId"].as_str().unwrap_or("").to_string();
        if evidence_id.is_empty() || !cited.contains(&evidence_id) {
            bail!(
                "claim {} 的 evidenceId 必须出现在本次 evidenceRefs 中",
                metric
            );
        }
        if let Some(header) = item.get("unitEvidence").filter(|v| !v.is_null()) {
            if !cited.contains(header["evidenceId"].as_str().unwrap_or("")) {
                bail!(
                    "claim {} 的单位表头 evidenceId 必须出现在本次 evidenceRefs 中",
                    metric
                );
            }
        }
        out.push(Claim {
            metric,
            value,
            unit: item["unit"].as_str().unwrap_or("").to_string(),
            entity: item["entity"].as_str().unwrap_or("").to_string(),
            period: item["period"].as_str().unwrap_or("").to_string(),
            source_period: item["sourcePeriod"].as_str().map(ToString::to_string),
            unit_evidence: item.get("unitEvidence").filter(|v| !v.is_null()).cloned(),
            scope: item["scope"].as_str().unwrap_or("").to_string(),
            evidence_id,
            quote: item["quote"].as_str().unwrap_or("").to_string(),
            derivation: None,
        });
    }
    Ok(out)
}

pub(crate) fn claims_to_facts(claims: &[Claim]) -> crate::domain::checker::FactSet {
    let mut facts = crate::domain::checker::FactSet::default();
    for claim in claims {
        facts.values.insert(claim.metric.clone(), claim.value);
    }
    facts
}

pub(crate) fn tool_knowledge_read(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("task scenario definition missing"))?;
    if args["kind"] == "contracts" {
        let items =
            crate::domain::contracts::view(&effective.rules, &effective.delivery.obligations);
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = 20;
        return Ok(
            json!({"revisionId":effective.revision_id,"packages":effective.domain_packages,"total":items.len(),"items":items.iter().skip(offset).take(limit).collect::<Vec<_>>(),"nextOffset":if offset+limit<items.len(){Some(offset+limit)}else{None},"meaning":"由冻结规则和履约义务编译的只读视图；按 ruleId 显式选择方法"}),
        );
    }
    let max_chars = args["maxChars"].as_u64().unwrap_or(12000).clamp(500, 40000) as usize;
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let target = args["id"].as_str().unwrap_or("");
    if !target.is_empty() {
        if let Some(rule) = effective.rules.iter().find(|rule| rule.id == target) {
            return Ok(
                json!({"id":rule.id,"kind":"formula-rule","title":rule.business_meaning,
                "authority":rule.authority,"status":rule.status,"sourceRef":rule.source_ref,
                "rule":rule,"content":serde_json::to_string_pretty(rule)?,"nextOffset":Value::Null}),
            );
        }
        let entry = effective
            .knowledge
            .iter()
            .find(|e| e.id == target)
            .ok_or_else(|| anyhow!("知识条目 {} 不存在", target))?;
        if !knowledge_visible(entry, &id.role) {
            bail!("知识条目 {} 未对角色 {} 开放", target, id.role);
        }
        let total = entry.text.chars().count();
        let slice: String = entry.text.chars().skip(offset).take(max_chars).collect();
        return Ok(json!({
            "id": entry.id,
            "title": entry.title,
            "kind": entry.kind,
            "authority": entry.authority,
            "status": entry.status,
            "asOf": entry.as_of,
            "sourceRef": entry.source_ref,
            "offset": offset,
            "totalChars": total,
            "nextOffset": if offset + slice.chars().count() < total { json!(offset + slice.chars().count()) } else { Value::Null },
            "content": slice,
        }));
    }
    let kind_filter = args["kind"].as_str().unwrap_or("");
    let items: Vec<Value> = effective
        .knowledge
        .iter()
        .filter(|e| knowledge_visible(e, &id.role))
        .filter(|e| kind_filter.is_empty() || e.kind == kind_filter)
        .map(|e| {
            json!({
                "id": e.id,
                "title": e.title,
                "kind": e.kind,
                "authority": e.authority,
                "status": e.status,
                "asOf": e.as_of,
                "chars": e.text.chars().count(),
            })
        })
        .collect();
    Ok(json!({
        "count": items.len(),
        "items": items,
        "calculationRules": effective.rules.iter().filter(|r|r.check=="formula").map(|r|json!({"id":r.id,"title":r.business_meaning,"claim":r.claim,"status":r.status})).collect::<Vec<_>>(),
        "hint": "用 af_knowledge_read 传知识或公式规则 id 读取正文/完整输入单位契约，大段知识按 offset/maxChars 分页",
    }))
}
