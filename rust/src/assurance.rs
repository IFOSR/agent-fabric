//! Package-defined business obligations. This checks evidence/coverage, never declares
//! an analyst's prose or a pending bank policy to be substantively approved.
use crate::calculation::{canonical_scope, canonical_unit};
use crate::scenario::schema::EffectiveScenario;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Obligation {
    pub id: String,
    pub title: String,
    pub section: String,
    pub owner: String,
    pub source_ref: String,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub dimension: String,
    #[serde(default)]
    pub knowledge_refs: Vec<String>,
    /// Alternative metrics with equivalent meaning, not additive requirements.
    #[serde(default)]
    pub metrics: Vec<String>,
    #[serde(default = "one")]
    pub min_periods: usize,
    #[serde(default)]
    pub require_all_scopes: bool,
    #[serde(default)]
    pub policy_required: bool,
    #[serde(default)]
    pub decision_critical: bool,
    #[serde(default)]
    pub instruction: String,
    /// Package-defined assessment fields; empty choices require a nonempty string.
    #[serde(default)]
    pub assessment_fields: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub supported_review: BTreeMap<String, Vec<String>>,
    /// Conditions that force the item to be rejected rather than marked as a gap.
    #[serde(default)]
    pub reject_if: Vec<String>,
    /// Conditions under which the item may be declared not applicable, with basis.
    #[serde(default)]
    pub not_applicable: Vec<String>,
}
fn one() -> usize {
    1
}

/// Cheap submission feedback, compiled from the frozen obligations. This does
/// not assess evidence, review fields, quantitative coverage or publication.
pub fn submission_progress(obligations: &[Obligation], section: &Value) -> Value {
    let relevant: Vec<_> = obligations
        .iter()
        .filter(|o| section["key"].as_str() == Some(o.section.as_str()))
        .collect();
    let submitted: BTreeSet<_> = section["assessments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["obligationId"].as_str())
        .collect();
    let qualitative: Vec<_> = relevant.iter().filter(|o| o.metrics.is_empty()).collect();
    let missing: Vec<_> = qualitative
        .iter()
        .filter(|o| !submitted.contains(o.id.as_str()))
        .collect();
    json!({
        "validated":false,
        "total":relevant.len(),
        "submitted":relevant.iter().filter(|o| submitted.contains(o.id.as_str())).count(),
        "qualitativeRequired":qualitative.len(),
        "qualitativeSubmitted":qualitative.len()-missing.len(),
        "missingQualitativeCount":missing.len(),
        "missingQualitative":missing.iter().take(6).map(|o| json!({"id":o.id,"title":o.title.chars().take(80).collect::<String>()})).collect::<Vec<_>>(),
        "details":{"section":"obligations","reportSection":section["key"],"offset":0,"limit":15},
        "meaning":"仅表示评估记录是否提交，不表示证据、review字段或定量覆盖已通过。按章节读取冻结义务，逐项补交；无需重写已保存正文。"
    })
}

pub fn lint(
    o: &Obligation,
    sections: &BTreeSet<String>,
    metrics: &BTreeSet<String>,
    knowledge: &BTreeSet<String>,
    roles: &BTreeSet<String>,
) -> Vec<String> {
    let mut errors = Vec::new();
    if o.id.is_empty()
        || o.title.is_empty()
        || o.source_ref.is_empty()
        || o.owner.is_empty()
        || o.knowledge_refs.is_empty()
        || o.instruction.is_empty()
    {
        errors.push("履约事项必须有 ID、标题、出处、责任角色、知识依据及验收说明".into());
    }
    if !sections.contains(&o.section) {
        errors.push(format!("章节 {} 不存在", o.section));
    }
    if !roles.is_empty() && !roles.contains(&o.owner) {
        errors.push(format!("责任角色 {} 不存在", o.owner));
    }
    if o.min_periods == 0 || o.min_periods > 10 {
        errors.push("期间数量必须在一至十之间".into());
    }
    for m in &o.metrics {
        if !metrics.contains(m) {
            errors.push(format!("指标 {} 未声明", m));
        }
    }
    for k in &o.knowledge_refs {
        if !knowledge.contains(k) {
            errors.push(format!("知识 {} 未声明", k));
        }
    }
    for field in o.assessment_fields.keys() {
        if field.is_empty() || ["obligationId", "status", "findingIds"].contains(&field.as_str()) {
            errors.push(format!("履约扩展字段 {} 无效", field));
        }
    }
    for (field, choices) in &o.supported_review {
        if choices.is_empty()
            || o.assessment_fields
                .get(field)
                .is_none_or(|allowed| choices.iter().any(|v| !allowed.contains(v)))
        {
            errors.push(format!("有证据支持状态的字段 {} 必须声明有效允许值", field));
        }
    }
    errors
}
fn array(row: &Value, key: &str) -> Vec<Value> {
    row[key].as_array().cloned().unwrap_or_else(|| {
        serde_json::from_str(row[key].as_str().unwrap_or("[]")).unwrap_or_default()
    })
}
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("").trim()
}
fn identity(c: &Value) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{}\u{1f}{}",
        text(c, "metric"),
        text(c, "entity"),
        text(c, "period"),
        canonical_scope(text(c, "scope"))
    )
}
fn context(c: &Value) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{}",
        text(c, "entity"),
        text(c, "period"),
        canonical_scope(text(c, "scope"))
    )
}
fn period_count(claims: &[Value]) -> usize {
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for c in claims {
        if ["entity", "period", "scope"]
            .iter()
            .any(|k| text(c, k).is_empty())
        {
            continue;
        }
        groups
            .entry(format!(
                "{}\u{1f}{}\u{1f}{}",
                text(c, "metric"),
                text(c, "entity"),
                canonical_scope(text(c, "scope"))
            ))
            .or_default()
            .insert(text(c, "period").into());
    }
    groups.values().map(BTreeSet::len).max().unwrap_or(0)
}

/// Finds formulas that can actually run with consistent, non-conflicting inputs.
/// Zero divisors, undefined bands and mismatched units are NOT counted as ready.
fn ready_calculations(
    o: &Obligation,
    claims: &[Value],
    effective: &EffectiveScenario,
) -> Vec<Value> {
    let mut contexts: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for c in claims {
        contexts.entry(context(c)).or_default().push(c);
    }
    let mut out = Vec::new();
    for rule in effective
        .rules
        .iter()
        .filter(|r| r.check == "formula" && o.metrics.contains(&r.claim))
    {
        for group in contexts.values() {
            if group
                .iter()
                .any(|c| o.metrics.iter().any(|m| m == text(c, "metric")))
            {
                continue;
            }
            let mut inputs = BTreeMap::new();
            for (name, input) in &rule.inputs {
                let matches: Vec<_> = group
                    .iter()
                    .filter(|c| text(c, "metric") == input.metric)
                    .collect();
                if let Some(first) = matches.first() {
                    if matches.iter().all(|c| {
                        c["value"] == first["value"]
                            && canonical_unit(text(c, "unit"))
                                == canonical_unit(text(first, "unit"))
                    }) {
                        inputs.insert(name.clone(), (***first).clone());
                    }
                }
            }
            if let Ok(computed) = crate::calculation::compute(rule, &inputs) {
                out.push(json!({"ruleId":rule.id,"metric":rule.claim,"entity":computed["entity"],"period":computed["period"],"scope":computed["scope"]}));
            }
        }
    }
    out
}

/// The frozen assessment contract must explicitly admit method inapplicability.
/// Prove every alternative formula is outside its domain using values actually
/// shown in this chapter. This closes numerical reporting, never scoring or
/// admission: support decisions still require their ordinary policy review.
fn method_inapplicability(
    o: &Obligation,
    assessment: &Value,
    rendered: &[Value],
    effective: &EffectiveScenario,
    decision: &Value,
    periods: &[String],
) -> Vec<Value> {
    if text(assessment, "status") != "not_applicable"
        || text(assessment, "reason").is_empty()
        || !o
            .assessment_fields
            .values()
            .any(|choices| choices.iter().any(|c| c == "方法不适用"))
        || periods.len() != o.min_periods
        || o.require_all_scopes
    {
        return Vec::new();
    }
    let rules: Vec<_> = effective
        .rules
        .iter()
        .filter(|r| o.metrics.contains(&r.claim))
        .collect();
    if rules.is_empty()
        || rules
            .iter()
            .any(|r| r.check != "formula" || r.status != "confirmed" || r.constraints.is_empty())
    {
        return Vec::new();
    }
    let mut proofs = Vec::new();
    for period in periods {
        for rule in &rules {
            let mut inputs = BTreeMap::new();
            for (variable, spec) in &rule.inputs {
                let candidates: Vec<_> = rendered
                    .iter()
                    .filter(|c| {
                        c["metric"] == spec.metric
                            && c["entity"] == decision["entity"]
                            && text(c, "period") == period
                            && canonical_scope(text(c, "scope"))
                                == canonical_scope(text(decision, "scope"))
                    })
                    .collect();
                let Some(first) = candidates.first() else {
                    return Vec::new();
                };
                if candidates.iter().any(|c| {
                    c["value"] != first["value"]
                        || canonical_unit(text(c, "unit")) != canonical_unit(text(first, "unit"))
                }) {
                    return Vec::new();
                }
                inputs.insert(variable.clone(), (*first).clone());
            }
            match crate::calculation::inapplicability(rule, &inputs) {
                Ok(Some(proof)) => proofs.push(proof),
                _ => return Vec::new(),
            }
        }
    }
    proofs
}

/// Pure assessment used by preflight and publication. Rows are frozen into report
/// metadata, so subsequent findings or package upgrades cannot rewrite that audit.
pub fn assess(
    effective: &EffectiveScenario,
    findings: &[Value],
    sections: &[Value],
    final_report: bool,
) -> Value {
    let confirmed: Vec<_> = findings
        .iter()
        .filter(|f| f["state"] == "CONFIRMED")
        .collect();
    let all_claims = crate::report::claims(&confirmed);
    let decision = crate::decision::resolve(effective, findings, sections);
    let declined = decision["status"] == "declined";
    let mut errors = Vec::<String>::new();
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for section in sections {
        for a in array(section, "assessments") {
            let oid = text(&a, "obligationId");
            if !seen.insert(oid.to_string()) {
                errors.push(format!("重复履约评估 {}", oid));
            }
            if !effective
                .delivery
                .obligations
                .iter()
                .any(|o| o.id == oid && o.section == text(section, "key"))
            {
                errors.push(format!(
                    "履约评估 {} 不属于章节 {}",
                    oid,
                    text(section, "key")
                ));
            }
        }
    }
    for o in &effective.delivery.obligations {
        let section = sections.iter().find(|s| text(s, "key") == o.section);
        let mut assessment = section
            .and_then(|s| {
                array(s, "assessments")
                    .into_iter()
                    .find(|a| text(a, "obligationId") == o.id)
            })
            .unwrap_or(Value::Null);
        // A refusal resolves admission, not the report's quantitative coverage.
        // Coverage below is checked independently, including absent inputs.
        if declined && !o.metrics.is_empty() && text(&assessment, "status") != "not_applicable" {
            assessment = json!({"obligationId":o.id,"status":"decision_resolved",
                "analysis":"按已核验偿债底线作出拒绝决定；本项不用于推导无风险事实或完整评分",
                "creditImpact":"不得覆盖已触发的偿债否决条件",
                "nextAction":"本次新增申请拒绝；存量按原合同管理；新的申请另行完整审查",
                "findingIds":section.map(|s|array(s,"findingIds")).unwrap_or_default(),
                "resolutionPolicy":decision["policyRef"],"decisionProof":decision["tests"]});
        }
        let assessment_ids = array(&assessment, "findingIds");
        let bound: Vec<_> = confirmed
            .iter()
            .filter(|f| assessment_ids.contains(&f["id"]))
            .copied()
            .collect();
        let binding_valid = assessment_ids.len() == bound.len()
            && !bound.is_empty()
            && bound.iter().all(|f| !array(f, "evidence_refs").is_empty());
        let knowledge_linked = o.knowledge_refs.iter().all(|k| {
            bound
                .iter()
                .any(|f| array(f, "citations").contains(&json!(k)))
        });
        let missing_knowledge: Vec<_> = o
            .knowledge_refs
            .iter()
            .filter(|k| {
                !bound
                    .iter()
                    .any(|f| array(f, "citations").contains(&json!(k)))
            })
            .collect();
        let invalid_findings: Vec<_> = assessment_ids
            .iter()
            .filter(|id| {
                !bound
                    .iter()
                    .any(|f| f["id"] == **id && !array(f, "evidence_refs").is_empty())
            })
            .collect();
        let selected: Vec<_> = section.map(|s| array(s, "findingIds")).unwrap_or_default();
        let section_findings: Vec<_> = confirmed
            .iter()
            .filter(|f| selected.contains(&f["id"]))
            .copied()
            .collect();
        let section_claims = crate::report::claims(&section_findings);
        let rendered: Vec<Value> = section
            .map(|s| {
                let mut body = s.clone();
                body.as_object_mut().map(|o| o.remove("assessments"));
                crate::report::metric_selectors(&body)
                    .iter()
                    .filter_map(|m| {
                        crate::report::resolve_claim(m, &section_claims)
                            .ok()
                            .cloned()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let matching: Vec<_> = all_claims
            .iter()
            .filter(|c| o.metrics.iter().any(|m| m == text(c, "metric")))
            .cloned()
            .collect();
        let used: Vec<_> = rendered
            .iter()
            .filter(|c| o.metrics.iter().any(|m| m == text(c, "metric")))
            .cloned()
            .collect();
        let available_periods = period_count(&matching);
        let reported_periods = period_count(&used);
        let calculations = ready_calculations(o, &all_claims, effective);
        let policy_pending = o.policy_required
            && o.knowledge_refs.iter().any(|k| {
                effective
                    .knowledge
                    .iter()
                    .find(|e| &e.id == k)
                    .is_none_or(|e| e.status != "confirmed")
            });
        let mut issues = Vec::new();
        // Reuse the obligation contract; a refusal must not substitute a weaker
        // checklist for three-year tables and calculated stress scenarios.
        let required_periods: Vec<String> = decision["period"]
            .as_str()
            .and_then(|p| p.parse::<i32>().ok())
            .map(|year| {
                (0..o.min_periods)
                    .map(|back| (year - back as i32).to_string())
                    .collect()
            })
            .unwrap_or_default();
        let method_proofs = method_inapplicability(
            o,
            &assessment,
            &rendered,
            effective,
            &decision,
            &required_periods,
        );
        let method_resolved = !method_proofs.is_empty()
            && binding_valid
            && knowledge_linked
            && ["analysis", "creditImpact", "nextAction"]
                .iter()
                .all(|f| !text(&assessment, f).is_empty());
        let report_covered = if method_resolved {
            true
        } else if !declined {
            o.metrics.is_empty() || reported_periods >= o.min_periods
        } else {
            o.metrics.is_empty()
                || o.metrics.iter().any(|metric| {
                    // Industry statistics describe their actual country/region,
                    // while product tables may describe a specific segment. Never
                    // relabel their context to force a consolidated-company match.
                    let candidates: Vec<_> = used
                        .iter()
                        .filter(|c| {
                            text(c, "metric") == metric
                                && (o.section == "industry" || c["entity"] == decision["entity"])
                                && (!matches!(o.section.as_str(), "financial" | "recommendation")
                                    || canonical_scope(text(c, "scope"))
                                        == text(&decision, "scope"))
                        })
                        .collect();
                    candidates.iter().any(|candidate| {
                        !required_periods.is_empty()
                            && required_periods.iter().all(|period| {
                                candidates.iter().any(|c| {
                                    text(c, "period") == period
                                        && c["entity"] == candidate["entity"]
                                        && canonical_scope(text(c, "scope"))
                                            == canonical_scope(text(candidate, "scope"))
                                })
                            })
                    })
                })
        };
        if declined && !report_covered {
            issues.push(format!("拒绝结论不豁免报告分析：本章仍须引用 {} 的 {} 年度同主体同口径已核验值；缺原值先取证，无法取得时提交具体用户请求，不能以定性分析或不影响拒绝结论替代", o.metrics.join(" / "), required_periods.join("、")));
        }
        for (field, choices) in o
            .assessment_fields
            .iter()
            .filter(|_| !declined || o.metrics.is_empty())
        {
            let value = text(&assessment["review"], field);
            if value.is_empty()
                || (!choices.is_empty() && !choices.iter().any(|choice| choice == value))
            {
                issues.push(format!(
                    "评估字段 {} 必须{}",
                    field,
                    if choices.is_empty() {
                        "明确填写".into()
                    } else {
                        format!("为 {}", choices.join(" / "))
                    }
                ));
            }
        }
        let decision = text(&assessment, "status");
        if decision == "supported" {
            for (field, choices) in &o.supported_review {
                if !choices
                    .iter()
                    .any(|v| v == text(&assessment["review"], field))
                {
                    issues.push(format!(
                        "有证据支持时 {} 必须为 {}",
                        field,
                        choices.join(" / ")
                    ));
                }
            }
        }
        let explained = ["analysis", "creditImpact", "nextAction"]
            .iter()
            .all(|f| !text(&assessment, f).is_empty());
        let covered = if o.metrics.is_empty() {
            binding_valid
                && knowledge_linked
                && (!o.policy_required
                    || ["meets", "violates"].contains(&text(&assessment, "conclusion")))
        } else {
            reported_periods >= o.min_periods
        };
        let can_fill = !o.metrics.is_empty()
            && (available_periods >= o.min_periods || !calculations.is_empty());
        // A missing-data declaration cannot suppress metrics already collected.
        let omitted_claims: Vec<_> = matching.iter()
            .filter(|c|!used.iter().any(|u|identity(c)==identity(u)))
            .filter(|_|reported_periods<o.min_periods || o.require_all_scopes)
            .map(|c|json!({"metric":c["metric"],"entity":c["entity"],"period":c["period"],
                "scope":c["scope"],"value":c["value"],"unit":c["unit"],"findingId":c["_reportFindingId"],
                "selector":format!("{}@{}#{}!{}",text(c,"metric"),text(c,"period"),text(c,"scope"),text(c,"_reportFindingId"))}))
            .collect();
        let known_omitted = !omitted_claims.is_empty();
        let status = if method_resolved {
            "method_not_applicable"
        } else if declined && !report_covered {
            "report_incomplete"
        } else {
            match decision {
                "decision_resolved" if declined && !o.metrics.is_empty() => "decision_resolved",
                "supported" if explained && covered => {
                    if policy_pending {
                        "policy_pending"
                    } else {
                        "supported"
                    }
                }
                "gap"
                    if explained
                        && !text(&assessment, "reason").is_empty()
                        && !can_fill
                        && !known_omitted =>
                {
                    "gap"
                }
                "not_applicable"
                    if explained
                        && !text(&assessment, "reason").is_empty()
                        && binding_valid
                        && knowledge_linked
                        && matching.is_empty()
                        && calculations.is_empty() =>
                {
                    "not_applicable_review"
                }
                _ => "unaddressed",
            }
        };
        if !calculations.is_empty() {
            issues.push(format!(
                "已有同主体同期间同口径输入，可执行 {}，不得以缺资料替代计算",
                calculations
                    .iter()
                    .map(|c| text(c, "ruleId"))
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        if known_omitted {
            issues.push("已核实指标未充分写入本章；应引用已有结果而不是登记缺口".into());
        }
        if decision == "supported" && !covered {
            if o.metrics.is_empty() {
                if !binding_valid {
                    issues.push(format!(
                        "评估 findingIds 必须绑定本任务已确认且有证据的结论；无效引用：{}",
                        json!(invalid_findings)
                    ));
                }
                if !knowledge_linked {
                    issues.push(format!("所绑定结论缺少规定知识引用：{}；核对知识与证据后补充相应结论，不需重写正文", json!(missing_knowledge)));
                }
                if o.policy_required
                    && !["meets", "violates"].contains(&text(&assessment, "conclusion"))
                {
                    issues
                        .push("政策评估须明确 conclusion=meets 或 violates，并给出证据依据".into());
                }
            } else {
                issues.push(format!(
                    "需要同主体同口径至少 {} 个期间，正文实际覆盖 {}",
                    o.min_periods, reported_periods
                ));
            }
        }
        if status == "unaddressed" {
            if assessment.is_null() {
                issues.push("必须逐项提交 assessments：supported/gap/not_applicable，说明分析、业务影响、下一步；缺口另需具体 reason".into());
            } else if !explained {
                let missing: Vec<_> = ["analysis", "creditImpact", "nextAction"]
                    .into_iter()
                    .filter(|f| text(&assessment, f).is_empty())
                    .collect();
                issues.push(format!(
                    "已提交评估，但缺少说明字段：{}",
                    missing.join("、")
                ));
            } else if issues.is_empty() {
                issues.push("已提交评估尚不满足所选状态的证据、适用性或原因要求；请核对本项冻结义务，不要重复提交相同评估".into());
            }
        }
        if declined
            && final_report
            && o.metrics.is_empty()
            && matches!(status, "gap" | "not_applicable_review")
        {
            issues.push("拒绝结论不能关闭尚无事实依据或未经确认的不适用事项；先完成调查，无法取得时提出具体业务请求，受限研究结果不能代替完整报告".into());
        }
        if section.is_some() || final_report {
            errors.extend(
                issues
                    .iter()
                    .map(|e| format!("{} {}：{}", o.id, o.title, e)),
            );
        }
        let evidence_ids: BTreeSet<String> = bound
            .iter()
            .flat_map(|f| array(f, "evidence_refs"))
            .chain(used.iter().flat_map(|c| {
                crate::calculation::evidence_ids(c)
                    .into_iter()
                    .map(Value::String)
            }))
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let metric_findings: Vec<_> = confirmed
            .iter()
            .filter(|f| {
                array(f, "claims")
                    .iter()
                    .any(|c| used.iter().any(|u| identity(c) == identity(u)))
            })
            .map(|f| f["id"].clone())
            .collect();
        rows.push(json!({"id":o.id,"title":o.title,"section":o.section,"owner":o.owner,"ownerName":effective.roles.get(&o.owner).map(|r|r.name.as_str()).unwrap_or(&o.owner),"dimension":o.dimension,"packageId":o.package_id,"sourceRef":o.source_ref,"knowledgeRefs":o.knowledge_refs,"missingKnowledgeRefs":missing_knowledge,"invalidFindingIds":invalid_findings,"metrics":o.metrics,"requiredPeriods":o.min_periods,"requiredPeriodLabels":required_periods,"availablePeriods":available_periods,"reportedPeriods":reported_periods,"reportCoverage":if o.metrics.is_empty(){"not_quantitative"}else if method_resolved{"method_not_applicable"}else if report_covered{"complete"}else{"incomplete"},"status":status,"methodApplicability":method_proofs,"policyPending":policy_pending,"decisionCritical":o.decision_critical,"findingIds":if o.metrics.is_empty() || method_resolved{&assessment_ids}else{&metric_findings},"evidenceIds":evidence_ids,"calculationsReady":calculations,"omittedClaims":omitted_claims,"issues":issues,"assessment":assessment}));
    }
    let counts = |status: &str| rows.iter().filter(|r| r["status"] == status).count();
    let critical: Vec<_> = rows
        .iter()
        .filter(|r| {
            r["decisionCritical"] == true
                && r["status"] != "supported"
                && r["status"] != "decision_resolved"
        })
        .map(|r| r["id"].clone())
        .collect();
    if declined && final_report {
        let rendered: Vec<_> = sections
            .iter()
            .flat_map(|s| {
                let selected = array(s, "findingIds");
                let bound: Vec<_> = confirmed
                    .iter()
                    .filter(|f| selected.contains(&f["id"]))
                    .copied()
                    .collect();
                let claims = crate::report::claims(&bound);
                crate::report::metric_selectors(s)
                    .iter()
                    .filter_map(|m| crate::report::resolve_claim(m, &claims).ok().cloned())
                    .collect::<Vec<_>>()
            })
            .collect();
        if let Some(policy) = &effective.delivery.decision_policy {
            for metric in &policy.required_metrics {
                if !rendered.iter().any(|c| {
                    c["metric"] == *metric
                        && c["entity"] == decision["entity"]
                        && c["period"] == decision["period"]
                        && canonical_scope(text(c, "scope")) == text(&decision, "scope")
                }) {
                    errors.push(format!(
                        "正式拒绝报告仍须列示 {} 的本期已核验值，不能仅交付拒绝短文",
                        metric
                    ));
                }
            }
        }
        for section in sections {
            if array(section, "findingIds").is_empty() {
                errors.push(format!(
                    "正式报告章节 {} 必须引用本任务已核实依据",
                    text(section, "key")
                ));
            }
        }
    }
    json!({"decision":decision,"decisionResolved":counts("decision_resolved"),"schemaVersion":1,"revisionId":effective.revision_id,"configDigest":effective.digest,"packages":effective.domain_packages,"obligationCount":rows.len(),"supported":counts("supported"),"gaps":counts("gap"),"policyPending":counts("policy_pending"),"unaddressed":counts("unaddressed"),"decisionBoundary":if declined{"decision_complete"}else if critical.is_empty(){"human_review_required"}else{"research_only"},"criticalOpenItems":critical,"rows":rows,"errors":errors,"canPublish":errors.is_empty(),"meaning":"履约覆盖表示证据及交付完整性，不等于实质合规、政策授权或业务审批"})
}

pub fn markdown(assurance: &Value) -> String {
    if assurance["obligationCount"].as_u64().unwrap_or(0) == 0 {
        return String::new();
    }
    let mut out = String::from("## 业务履约与决策边界\n\n");
    out.push_str(if assurance["decisionBoundary"]=="research_only" {"**当前仅可作为研究意见。关键取证或政策条件尚未闭环，不形成完整评分、正式准入或审批额度。**\n\n"} else {"**取证与交付清单已完成，仍须人工复核业务判断和审批。**\n\n"});
    out.push_str("| 必查事项 | 覆盖状态 | 责任方 | 结论影响与下一步 |\n|---|---|---|---|\n");
    for row in array(assurance, "rows") {
        let label = match text(&row, "status") {
            "supported" => "有证据支持，待业务复核",
            "policy_pending" => "已取证，政策待确认",
            "gap" => "存在明确缺口",
            "not_applicable_review" => "申请不适用，待人工确认",
            "method_not_applicable" => "原值已核实，公式不适用",
            "decision_resolved" => "已核实并纳入拒绝决策",
            _ => "尚未完成",
        };
        let a = &row["assessment"];
        let mut detail = if text(a, "reason").is_empty() {
            format!("{}；{}", text(a, "creditImpact"), text(a, "nextAction"))
        } else {
            format!(
                "{}；{}；{}",
                text(a, "reason"),
                text(a, "creditImpact"),
                text(a, "nextAction")
            )
        };
        if let Some(review) = a["review"].as_object() {
            for (label, value) in review {
                if let Some(value) = value.as_str() {
                    detail.push_str(&format!("；{}：{}", label, value));
                }
            }
        }
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            crate::report::cell(text(&row, "title")),
            label,
            crate::report::cell(text(&row, "ownerName")),
            crate::report::cell(&detail)
        ));
    }
    out.push_str("\n清单按本报告生成时冻结；完整规范出处、知识引用、结论和证据定位见该报告版本的审计记录。覆盖状态不等于业务评级。\n\n");
    out
}

pub fn overview(assurance: &Value) -> String {
    if assurance["obligationCount"].as_u64().unwrap_or(0) == 0 {
        return String::new();
    }
    let mut out=String::from("## 维度概览\n\n| 维度 | 已有证据支持 | 待补证或待确认 | 评分与判断边界 |\n|---|---|---|---|\n");
    let rows = array(assurance, "rows");
    for dimension in [
        "行业风险",
        "企业经营",
        "财务健康度",
        "信用行为",
        "供应链稳定性",
    ] {
        let group: Vec<_> = rows
            .iter()
            .filter(|r| r["dimension"] == dimension)
            .collect();
        let supported = group
            .iter()
            .filter(|r| r["status"] == "supported")
            .map(|r| text(r, "title"))
            .collect::<Vec<_>>()
            .join("、");
        let open = group
            .iter()
            .filter(|r| r["status"] != "supported")
            .map(|r| text(r, "title"))
            .collect::<Vec<_>>()
            .join("、");
        out.push_str(&format!(
            "| {dimension} | {} | {} | {} |\n",
            if supported.is_empty() {
                "尚无完整覆盖项"
            } else {
                &supported
            },
            if open.is_empty() {
                "清单范围内已覆盖"
            } else {
                &open
            },
            if assurance["decisionBoundary"] == "research_only" {
                "仅列已核实指标与局部试算，不形成完整维度分数"
            } else {
                "已核对交付覆盖，评级与业务审批仍待人工复核"
            }
        ));
    }
    out.push_str("\n上述为业务取证与交付状态，不是信用评分。各维度结论、趋势、风险成因与管理建议见对应章节。\n\n");
    out
}

pub fn policy_markdown(assurance: &Value) -> String {
    let rows: Vec<_> = array(assurance, "rows")
        .into_iter()
        .filter(|r| r["dimension"] == "合规准入")
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    let mut out=String::from("### 合规准入逐项核查\n\n| 条款 | 事实核查 | 政策效力 | 依据、影响与下一步 |\n|---|---|---|---|\n");
    for r in rows {
        let a = &r["assessment"];
        let conclusion = match text(a, "conclusion") {
            "meets" => "证据支持满足",
            "violates" => "证据支持不满足",
            "not_applicable" => "申请不适用，待复核",
            _ => "未核实",
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            crate::report::cell(text(&r, "title")),
            conclusion,
            if r["policyPending"] == true {
                "待授权确认"
            } else {
                "按任务冻结版本"
            },
            crate::report::cell(&format!(
                "{}；{}",
                text(a, "analysis"),
                text(a, "nextAction")
            ))
        ));
    }
    out.push_str("\n事实核查与政策效力分别记录；未知不按通过处理，满足某条正面条件也不覆盖否决项或替代正式准入。\n\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn negative_base_method_resolution_requires_proven_inputs_and_keeps_policy_boundary() {
        let (mut e, mut f, mut s) = fixture();
        e.delivery.obligations[0].metrics = vec!["growth".into()];
        e.delivery.obligations[0].min_periods = 1;
        e.delivery.obligations[0].knowledge_refs = vec!["policy".into()];
        e.delivery.obligations[0].assessment_fields.insert(
            "数值状态".into(),
            vec!["已计算".into(), "方法不适用".into()],
        );
        e.rules = vec![serde_json::from_value(
            json!({"id":"growth-formula","check":"formula","claim":"growth",
            "status":"confirmed","expr":"(N / P - 1) * 100","unit":"percent",
            "inputs":{"N":{"metric":"profit"},"P":{"metric":"prior_profit"}},
            "constraints":["P > 0"],"params":{"inputUnits":{"N":"cny","P":"cny"}}}),
        )
        .unwrap()];
        f[0]["claims"] = json!([
            {"metric":"profit","value":-60,"unit":"cny","entity":"company","period":"2025","scope":"合并","evidenceId":"ev"},
            {"metric":"prior_profit","value":-80,"unit":"cny","entity":"company","period":"2025","scope":"合并","evidenceId":"ev"},
            {"metric":"gate","value":-1,"unit":"times","entity":"company","period":"2025","scope":"合并","evidenceId":"ev"}
        ]);
        e.delivery.decision_policy = Some(crate::decision::DecisionPolicy {
            knowledge_ref: "policy".into(),
            gates: vec![crate::decision::Gate {
                id: "interest".into(),
                metric: "gate".into(),
                unit: "times".into(),
                minimum: 1.5,
                exclusive: false,
                years: 1,
            }],
            ..Default::default()
        });
        s[0]["decisionContext"] = json!({"entity":"company","period":"2025","scope":"合并"});
        s[0]["body"]=json!("本期净利润 {{claim:profit}}，上期 {{claim:prior_profit}}，基期亏损，正基期增长率不适用。亏损收窄但持续亏损仍制约偿债，不据此授信。");
        s[0]["assessments"][0]["status"] = json!("not_applicable");
        s[0]["assessments"][0]["reason"] = json!("冻结公式要求正基期，核实上期为亏损");
        s[0]["assessments"][0]["review"] = json!({"数值状态":"方法不适用"});
        let checked = assess(&e, &f, &s, true);
        assert_eq!(checked["canPublish"], true, "{checked}");
        assert_eq!(checked["decision"]["status"], "declined");
        assert_eq!(checked["rows"][0]["status"], "method_not_applicable");
        assert_eq!(
            checked["rows"][0]["methodApplicability"][0]["failedConstraints"],
            json!(["P > 0"])
        );
        assert!(checked["rows"][0]["methodApplicability"][0]
            .get("value")
            .is_none());
        for (field, value) in [
            ("value", json!(80)),
            ("unit", json!("亿元")),
            ("period", json!("2024")),
            ("entity", json!("other")),
            ("scope", json!("母公司")),
            ("evidenceId", json!("")),
        ] {
            let mut changed = f.clone();
            changed[0]["claims"][1][field] = value;
            assert_eq!(
                assess(&e, &changed, &s, true)["canPublish"],
                false,
                "invalid {field}"
            );
        }
        let mut missing = s.clone();
        missing[0]["body"] = json!("只有本期 {{claim:profit}}，缺少比较输入。");
        assert_eq!(assess(&e, &f, &missing, true)["canPublish"], false);
        let mut no_reason = s.clone();
        no_reason[0]["assessments"][0]["reason"] = json!("");
        assert_eq!(assess(&e, &f, &no_reason, true)["canPublish"], false);
        // If any frozen alternative can calculate the metric, it must be used.
        let mut alternate = e.rules[0].clone();
        alternate.id = "alternate".into();
        alternate.constraints = vec!["P != 0".into()];
        e.rules.push(alternate);
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        e.rules.pop();
        // No package declaration: no runtime permission to waive the metric.
        let fields = e.delivery.obligations[0].assessment_fields.clone();
        e.delivery.obligations[0].assessment_fields.clear();
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        e.delivery.obligations[0].assessment_fields = fields;
        f[0]["claims"][2]["value"] = json!(2.0);
        assert_ne!(
            assess(&e, &f, &s, true)["decisionBoundary"],
            "decision_complete",
            "method inapplicability cannot authorize a lending decision"
        );
    }
    #[test]
    fn submitted_assessment_reports_exact_missing_knowledge_instead_of_missing_submission() {
        let (mut effective, mut findings, sections) = fixture();
        let obligation = &mut effective.delivery.obligations[0];
        obligation.metrics.clear();
        obligation.knowledge_refs = vec!["required_policy".into()];
        let assessed = assess(&effective, &findings, &sections, false);
        let row = &assessed["rows"][0];
        assert_eq!(row["missingKnowledgeRefs"], json!(["required_policy"]));
        assert_eq!(row["invalidFindingIds"], json!([]));
        assert!(row["issues"].to_string().contains("required_policy"));
        assert!(!row["issues"].to_string().contains("必须逐项提交"));
        findings[0]["citations"] = json!(["required_policy"]);
        assert_eq!(
            assess(&effective, &findings, &sections, false)["canPublish"],
            true
        );
    }
    fn fixture() -> (EffectiveScenario, Vec<Value>, Vec<Value>) {
        let mut e = EffectiveScenario::default();
        e.delivery.obligations=vec![serde_json::from_value(json!({"id":"coverage","title":"偿债比率","section":"financial","owner":"financial","sourceRef":"test original","metrics":["ratio"],"minPeriods":2,"decisionCritical":true})).unwrap()];
        let claim = |year: &str| json!({"metric":"ratio","value":1.5,"unit":"times","entity":"company","period":year,"scope":"consolidated","evidenceId":"ev"});
        let f = vec![
            json!({"id":"f","state":"CONFIRMED","claims":[claim("2024"),claim("2025")],"evidence_refs":["ev"],"citations":["policy"]}),
        ];
        let s = vec![
            json!({"key":"financial","findingIds":["f"],"body":"{{claim:ratio@2024}} {{claim:ratio@2025}}","assessments":[{"obligationId":"coverage","status":"supported","analysis":"变化已核对","creditImpact":"需考察债务到期","nextAction":"核实现金预算","findingIds":["f"]}]}),
        ];
        (e, f, s)
    }
    #[test]
    fn refusal_keeps_required_years_subject_scope_and_industry_context_separate() {
        let (mut e, mut f, mut s) = fixture();
        e.delivery.decision_policy = Some(crate::decision::DecisionPolicy {
            knowledge_ref: "policy".into(),
            gates: vec![crate::decision::Gate {
                id: "interest".into(),
                metric: "gate".into(),
                unit: "times".into(),
                minimum: 1.5,
                exclusive: false,
                years: 1,
            }],
            ..Default::default()
        });
        f[0]["claims"].as_array_mut().unwrap().push(json!({"metric":"gate","value":-1.0,"unit":"times","entity":"company","period":"2025","scope":"合并","evidenceId":"ev"}));
        s[0]["decisionContext"] = json!({"entity":"company","period":"2025","scope":"合并"});
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], true);
        // Any two years are insufficient: the contract requires 2024 and 2025.
        f[0]["claims"][0]["period"] = json!("2020");
        s[0]["body"] = json!("{{claim:ratio@2020}} {{claim:ratio@2025}}");
        let result = assess(&e, &f, &s, true);
        assert_eq!(result["decision"]["status"], "declined");
        assert_eq!(result["canPublish"], false);
        assert_eq!(result["rows"][0]["status"], "report_incomplete");
        for (field, value) in [("entity", "other"), ("scope", "parent")] {
            let mut wrong = f.clone();
            wrong[0]["claims"][0]["period"] = json!("2024");
            wrong[0]["claims"][0][field] = json!(value);
            s[0]["body"] = json!("{{claim:ratio@2024}} {{claim:ratio@2025}}");
            assert_eq!(assess(&e, &wrong, &s, true)["canPublish"], false, "{field}");
        }
        // National statistics keep their source country and statistical scope.
        e.delivery.obligations[0].section = "industry".into();
        s[0]["key"] = json!("industry");
        for c in f[0]["claims"].as_array_mut().unwrap().iter_mut().take(2) {
            c["entity"] = json!("中国");
            c["scope"] = json!("全国统计");
        }
        f[0]["claims"][0]["period"] = json!("2024");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], true);
        // A refusal cannot fabricate completion of a qualitative investigation.
        e.delivery.obligations[0].metrics.clear();
        s[0]["assessments"] = json!([]);
        let missing = assess(&e, &f, &s, true);
        assert_eq!(missing["canPublish"], false);
        assert_eq!(missing["rows"][0]["status"], "unaddressed");
        s[0]["assessments"] =
            json!([{"obligationId":e.delivery.obligations[0].id,"status":"decision_resolved"}]);
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        s[0]["assessments"] = json!([{"obligationId":e.delivery.obligations[0].id,"status":"gap","analysis":"未取得资料","creditImpact":"不影响拒绝","nextAction":"不再调查","reason":"拒绝已成立"}]);
        let gap = assess(&e, &f, &s, true);
        assert_eq!(gap["canPublish"], false);
        assert!(gap["errors"].to_string().contains("拒绝结论不能关闭"));
    }

    #[test]
    fn known_numbers_cannot_be_hidden_as_a_gap() {
        let (e, f, mut s) = fixture();
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], true);
        s[0]["body"] = json!("资料不足");
        s[0]["assessments"][0]["status"] = json!("gap");
        s[0]["assessments"][0]["reason"] = json!("无法取得");
        let result = assess(&e, &f, &s, true);
        assert_eq!(result["canPublish"], false);
        assert!(result["errors"].to_string().contains("已核实指标"));
    }
    #[test]
    fn periods_cannot_be_assembled_from_different_entities_or_scopes() {
        let (e, mut f, s) = fixture();
        f[0]["claims"][1]["entity"] = json!("other");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        f[0]["claims"][1]["entity"] = json!("company");
        f[0]["claims"][1]["scope"] = json!("parent");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
    }
    #[test]
    fn scope_aliases_count_periods_consistently_and_do_not_hide_ready_calculations() {
        let (mut e, mut f, mut s) = fixture();
        f[0]["claims"][0]["scope"] = json!("合并");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], true);
        e.delivery.obligations[0].min_periods = 3;
        let mut third = f[0]["claims"][0].clone();
        third["period"] = json!("2023");
        third["scope"] = json!("合并口径");
        f[0]["claims"].as_array_mut().unwrap().push(third);
        s[0]["body"] = json!("{{claim:ratio@2023}} {{claim:ratio@2024}} {{claim:ratio@2025}}");
        let assessed = assess(&e, &f, &s, true);
        assert_eq!(assessed["canPublish"], true);
        assert_eq!(assessed["rows"][0]["reportedPeriods"], 3);

        e.rules=vec![serde_json::from_value(json!({"id":"formula","check":"formula","claim":"ratio","expr":"A / B","inputs":{"A":{"metric":"a"},"B":{"metric":"b"}},"params":{"inputUnits":{"A":"cny","B":"cny"}},"constraints":["B > 0"],"unit":"times"})).unwrap()];
        f[0]["claims"].as_array_mut().unwrap().truncate(2);
        for (i, m) in ["a", "b"].iter().enumerate() {
            f[0]["claims"][i]["metric"] = json!(m);
            f[0]["claims"][i]["period"] = json!("2025");
            f[0]["claims"][i]["unit"] = json!("cny");
        }
        assert_eq!(
            ready_calculations(&e.delivery.obligations[0], &array(&f[0], "claims"), &e).len(),
            1
        );
        f[0]["claims"][1]["scope"] = json!("parent");
        assert!(
            ready_calculations(&e.delivery.obligations[0], &array(&f[0], "claims"), &e).is_empty()
        );
    }
    #[test]
    fn available_inputs_require_computation_but_zero_denominator_is_a_real_gap() {
        let (mut e, mut f, mut s) = fixture();
        e.delivery.obligations[0].min_periods = 1;
        e.rules=vec![serde_json::from_value(json!({"id":"formula","check":"formula","claim":"ratio","expr":"A / B","inputs":{"A":{"metric":"a"},"B":{"metric":"b"}},"params":{"inputUnits":{"A":"cny","B":"cny"}},"constraints":["B > 0"],"unit":"times"})).unwrap()];
        for (i, m) in ["a", "b"].iter().enumerate() {
            f[0]["claims"][i]["metric"] = json!(m);
            f[0]["claims"][i]["period"] = json!("2025");
            f[0]["claims"][i]["unit"] = json!("cny");
        }
        s[0]["body"] = json!("");
        s[0]["assessments"][0]["status"] = json!("gap");
        s[0]["assessments"][0]["reason"] = json!("分母无效");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        f[0]["claims"][1]["value"] = json!(0);
        let result = assess(&e, &f, &s, true);
        assert_eq!(result["canPublish"], true);
        assert_eq!(result["decisionBoundary"], "research_only");
    }
    #[test]
    fn pending_policy_cannot_become_approved_by_a_supported_assessment() {
        let (mut e, f, mut s) = fixture();
        let o = &mut e.delivery.obligations[0];
        o.metrics.clear();
        o.policy_required = true;
        o.knowledge_refs = vec!["policy".into()];
        e.knowledge = vec![crate::scenario::schema::KnowledgeDef {
            id: "policy".into(),
            status: "pending".into(),
            ..Default::default()
        }];
        s[0]["assessments"][0]["conclusion"] = json!("meets");
        let result = assess(&e, &f, &s, true);
        assert_eq!(result["rows"][0]["status"], "policy_pending");
        assert_eq!(result["decisionBoundary"], "research_only");
        s[0]["assessments"][0]["findingIds"] = json!(["other-task-finding"]);
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
    }
    #[test]
    fn partial_periods_can_publish_only_with_known_values_and_specific_disclosure() {
        let (mut e, f, mut s) = fixture();
        e.delivery.obligations[0].min_periods = 3;
        s[0]["assessments"][0]["status"] = json!("gap");
        s[0]["assessments"][0]["reason"] = json!("最早年度付息分母未单独披露");
        let result = assess(&e, &f, &s, true);
        assert_eq!(result["canPublish"], true);
        assert_eq!(result["gaps"], 1);
        s[0]["body"] = json!("{{claim:ratio@2025}}");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
    }
    #[test]
    fn unknown_duplicate_or_silently_missing_obligations_are_rejected() {
        let (e, f, mut s) = fixture();
        let a = s[0]["assessments"][0].clone();
        s[0]["assessments"].as_array_mut().unwrap().push(a);
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        s[0]["assessments"] = json!([]);
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        s[0]["assessments"] = json!([{"obligationId":"unknown"}]);
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        assert_eq!(assess(&e, &f, &[], false)["canPublish"], true);
    }
    #[test]
    fn package_review_fields_require_valid_values_and_cannot_promote_unknowns() {
        let (mut e, f, mut s) = fixture();
        e.delivery.obligations[0]
            .assessment_fields
            .insert("数值状态".into(), vec!["已计算".into(), "未核实".into()]);
        e.delivery.obligations[0]
            .assessment_fields
            .insert("观察窗口".into(), vec![]);
        e.delivery.obligations[0]
            .supported_review
            .insert("数值状态".into(), vec!["已计算".into()]);
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        s[0]["assessments"][0]["review"] = json!({"数值状态":"未核实","观察窗口":"完整年度"});
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
        s[0]["assessments"][0]["review"]["数值状态"] = json!("已计算");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], true);
        s[0]["assessments"][0]["review"]["数值状态"] = json!("完全合规");
        assert_eq!(assess(&e, &f, &s, true)["canPublish"], false);
    }
}

/// Compact tool response; full evidence and assessments live in version metadata.
pub fn summary(value: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in [
        "decision",
        "decisionResolved",
        "schemaVersion",
        "revisionId",
        "configDigest",
        "obligationCount",
        "supported",
        "gaps",
        "policyPending",
        "unaddressed",
        "decisionBoundary",
        "criticalOpenItems",
        "canPublish",
        "meaning",
    ] {
        out.insert(key.into(), value[key].clone());
    }
    Value::Object(out)
}
