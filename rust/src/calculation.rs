//! Deterministic, package-defined calculations with complete input provenance.
//! Values are supplied from evidence; the model never supplies the result or formula.
use crate::domain::checker::{EvidenceContext, FactSet, RuleDef};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
pub mod input_sources;

/// Only documented names of the same consolidated scope are interchangeable.
/// Never strip qualifiers (segment, parent, restated, etc.) or rewrite evidence.
pub fn canonical_scope(scope: &str) -> &str {
    match scope.trim() {
        "合并" | "合并口径" | "合并报表" | "consolidated" => "consolidated",
        other => other,
    }
}

/// Only names with identical dimensions AND scale are interchangeable.
/// Keep original claims for provenance; never coerce yuan/ten-thousand yuan,
/// or ratios/percentages, through this comparison helper.
pub fn canonical_unit(unit: &str) -> &str {
    match unit.trim() {
        "元" | "人民币元" | "cny" => "cny",
        "%" | "％" | "percent" => "percent",
        "gw" | "GW" => "GW",
        other => other,
    }
}

/// A formula input must quote an actual source passage and its actual number.
/// This is a numeric/source check; selecting the correct accounting line still
/// requires the analyst to inspect the table header and accounting scope.
pub fn verify_raw_input(claim: &Value, source: &str) -> Result<()> {
    verify_raw_input_with_unit(claim, source, None)
}

pub fn verify_raw_input_with_unit(
    claim: &Value,
    source: &str,
    unit_header: Option<&str>,
) -> Result<()> {
    verify_raw_input_with_conventions(
        claim,
        source,
        unit_header,
        &crate::domain::DomainConventions::default(),
    )
}

pub fn verify_raw_input_with_conventions(
    claim: &Value,
    source: &str,
    unit_header: Option<&str>,
    conventions: &crate::domain::DomainConventions,
) -> Result<()> {
    let quote = claim["quote"].as_str().unwrap_or("");
    let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    if quote.trim().is_empty() || !compact(source).contains(&compact(quote)) {
        bail!("计算输入必须提供原文中实际存在的完整摘录，不能只匹配零散数字");
    }
    let value = claim["value"]
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| anyhow::anyhow!("计算输入缺少数值"))?;
    if claim.get("unitEvidence").is_some_and(|v| !v.is_null()) && unit_header.is_none() {
        bail!("unitEvidence 必须经服务端核验同一材料的表头证据");
    }
    if let Some(header) = unit_header {
        if header.trim().is_empty() || !compact(source).contains(&compact(header)) {
            bail!("单位表头摘录不在原文中");
        }
    }
    let mut scales = vec![1.0];
    let units = unit_header.unwrap_or(quote);
    match canonical_unit(claim["unit"].as_str().unwrap_or("")) {
        "cny" => {
            if !units.contains('元') || units.contains("万元") && units.contains("亿元") {
                bail!("人民币原值须在连续摘录或 unitEvidence 中明确元/万元/亿元，不能将未标单位的数值直接当作元");
            }
            if units.contains("美元") || units.contains("港元") {
                bail!("不能将外币表头作为人民币换算依据");
            }
            scales = vec![if units.contains("亿元") {
                100_000_000.0
            } else if units.contains("万元") {
                10_000.0
            } else {
                1.0
            }];
            if unit_header.is_some() {
                if quote.contains('元')
                    && (quote.contains("万元") != units.contains("万元")
                        || quote.contains("亿元") != units.contains("亿元"))
                {
                    bail!("数值行与单位表头的倍率冲突");
                }
            }
        }
        "ratio" if units.contains('%') || units.contains('％') => {
            if unit_header.is_some() {
                scales = vec![0.01];
            } else {
                scales.push(0.01);
            }
        }
        "GW" if units.contains("亿千瓦") && !units.contains("亿千瓦时") => {
            scales = vec![100.0];
        }
        "GW" if units.contains("万千瓦") && !units.contains("万千瓦时") => {
            scales = vec![0.01];
        }
        "亿千瓦时" if units.contains("万亿千瓦时") => {
            scales = vec![10_000.0];
        }
        base => {
            for def in &conventions.unit_scales {
                if canonical_unit(&def.base_unit) == base
                    && !def.suffix.trim().is_empty()
                    && units.contains(def.suffix.as_str())
                    && def.scale.is_finite()
                    && def.scale > 0.0
                {
                    if !scales.contains(&def.scale) {
                        scales.push(def.scale);
                    }
                }
            }
        }
    }
    let number = regex::Regex::new(r"[-+]?\d[\d,]*(?:\.\d+)?").unwrap();
    let matches = number
        .find_iter(quote)
        .filter_map(|m| m.as_str().replace(',', "").parse::<f64>().ok())
        .any(|n| {
            scales
                .iter()
                .any(|scale| (n * scale - value).abs() <= 1e-10 * value.abs().max(1.0))
        });
    if !matches {
        bail!("计算输入数值与原文摘录不符；单位换算必须有明确的元/万元/亿元或百分比标记；若网页将相邻表格数值连在一起，请读取原始 PDF 或保留列间隔的来源，不得改写摘录");
    }
    Ok(())
}

pub fn evidence_ids(claim: &Value) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    if let Some(id) = claim["evidenceId"].as_str().filter(|s| !s.is_empty()) {
        ids.insert(id.to_string());
    }
    if let Some(id) = claim["unitEvidence"]["evidenceId"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        ids.insert(id.to_string());
    }
    if let Some(inputs) = claim["derivation"]["inputs"].as_object() {
        for input in inputs.values() {
            ids.extend(evidence_ids(input));
        }
    }
    ids
}

/// New methods opt into explicit source-period roles. Missing contracts retain
/// frozen v1 semantics; no historical claim is relabelled.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeriodContract {
    pub version: u32,
    pub inputs: BTreeMap<String, String>,
}
pub fn period_contract(rule: &RuleDef) -> Result<Option<PeriodContract>> {
    let Some(value) = rule.params.get("periodContract") else {
        return Ok(None);
    };
    let contract: PeriodContract = serde_json::from_value(value.clone())?;
    if contract.version != 2
        || contract.inputs.keys().collect::<Vec<_>>() != rule.inputs.keys().collect::<Vec<_>>()
        || contract
            .inputs
            .values()
            .any(|r| !matches!(r.as_str(), "current" | "prior_comparable" | "opening"))
    {
        bail!(
            "规则 {} 的 periodContract 必须为 v2 并逐变量声明 current/prior_comparable/opening",
            rule.id
        );
    }
    Ok(Some(contract))
}

fn source_period(analysis: &str, role: &str) -> Result<String> {
    let pattern = regex::Regex::new(r"^(\d{4})(-H[12]|-Q[1-4])?$").unwrap();
    let parts = pattern
        .captures(analysis)
        .ok_or_else(|| anyhow::anyhow!("v2 期间须为 YYYY、YYYY-H1/H2 或 YYYY-Q1/Q2/Q3/Q4"))?;
    let year: i32 = parts[1].parse()?;
    let suffix = parts.get(2).map_or("", |s| s.as_str());
    match role {
        "current" => Ok(analysis.into()),
        "prior_comparable" => Ok(format!("{}{}", year - 1, suffix)),
        "opening" => Ok(match suffix {
            "-Q2" => format!("{year}-03-31"),
            "-Q3" | "-H2" => format!("{year}-06-30"),
            "-Q4" => format!("{year}-09-30"),
            _ => format!("{}-12-31", year - 1),
        }),
        _ => bail!("未知期间角色"),
    }
}

/// Cross-scope formulas must explicitly bind each input and the result scope.
/// Absent contracts retain the frozen, same-scope behavior.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScopeContract {
    pub version: u32,
    pub inputs: BTreeMap<String, String>,
    pub output_from: String,
}

pub fn scope_contract(rule: &RuleDef) -> Result<Option<ScopeContract>> {
    let Some(value) = rule.params.get("scopeContract") else { return Ok(None) };
    let contract: ScopeContract = serde_json::from_value(value.clone())?;
    if contract.version != 1
        || contract.inputs.keys().collect::<Vec<_>>() != rule.inputs.keys().collect::<Vec<_>>()
        || !contract.inputs.contains_key(&contract.output_from)
        || contract.inputs.values().any(|r| !matches!(r.as_str(), "consolidated" | "segment"))
    {
        bail!("规则 {} 的 scopeContract 必须为 v1，逐变量声明 consolidated/segment 并指定 outputFrom 输入", rule.id);
    }
    Ok(Some(contract))
}

fn output_scope<'a>(rule: &RuleDef, inputs: &'a BTreeMap<String, Value>) -> Result<&'a Value> {
    let contract = scope_contract(rule)?;
    Ok(match contract {
        Some(c) => &inputs[&c.output_from]["scope"],
        None => &inputs.values().next().unwrap()["scope"],
    })
}

/// Compact summary of a formula rule's expected input contract, appended to
/// validation errors so callers fix all mismatched fields in one round instead
/// of probing one variable per LLM turn.
pub fn input_contract_hint(rule: &RuleDef) -> String {
    let units = rule.params.get("inputUnits").and_then(Value::as_object);
    let periods = period_contract(rule).ok().flatten();
    let scopes = scope_contract(rule).ok().flatten();
    let parts: Vec<String> = rule
        .inputs
        .iter()
        .map(|(var, input)| {
            let unit = units
                .and_then(|u| u.get(var))
                .and_then(Value::as_str)
                .unwrap_or("?");
            let mut extra = Vec::new();
            if let Some(p) = periods.as_ref().and_then(|c| c.inputs.get(var)) {
                extra.push(format!("period={p}"));
            }
            if let Some(s) = scopes.as_ref().and_then(|c| c.inputs.get(var)) {
                extra.push(format!("scope={s}"));
            }
            if extra.is_empty() {
                format!("{var}:{}({unit})", input.metric)
            } else {
                format!("{var}:{}({unit},{})", input.metric, extra.join(","))
            }
        })
        .collect();
    parts.join("; ")
}

fn validated_inputs(rule: &RuleDef, inputs: &BTreeMap<String, Value>) -> Result<FactSet> {
    if rule.check != "formula" || rule.claim.is_empty() || rule.category == "policy" {
        bail!("规则 {} 不是可输出指标的计算公式", rule.id);
    }
    if inputs.keys().collect::<Vec<_>>() != rule.inputs.keys().collect::<Vec<_>>() {
        bail!(
            "规则 {} 必须逐项提供输入：{}；不得缺项、补零或额外传值（输入契约：{}）",
            rule.id,
            rule.inputs.keys().cloned().collect::<Vec<_>>().join("、"),
            input_contract_hint(rule)
        );
    }
    let first = inputs
        .values()
        .next()
        .ok_or_else(|| anyhow::anyhow!("公式没有输入"))?;
    for field in ["entity", "period", "scope"] {
        if first[field].as_str().unwrap_or("").is_empty() {
            bail!("计算输入必须明确 {}", field);
        }
    }
    let periods = period_contract(rule)?;
    let scopes = scope_contract(rule)?;
    let mut segment_scope: Option<&str> = None;
    let units = rule.params.get("inputUnits").and_then(Value::as_object);
    let mut facts = FactSet::default();
    for (variable, claim) in inputs {
        if claim["metric"].as_str() != Some(rule.inputs[variable].metric.as_str()) {
            bail!(
                "输入 {} 必须绑定指标 {}（本规则完整输入契约：{}）",
                variable,
                rule.inputs[variable].metric,
                input_contract_hint(rule)
            );
        }
        for field in ["entity", "period", "scope"] {
            if field == "scope" {
                if let Some(contract) = &scopes {
                    let scope = claim["scope"].as_str().unwrap_or("");
                    let valid = match contract.inputs[variable].as_str() {
                        "consolidated" => canonical_scope(scope) == "consolidated",
                        "segment" => scope.strip_prefix("分部:").is_some_and(|s| !s.trim().is_empty()),
                        _ => false,
                    };
                    if !valid {
                        bail!("输入 {} 的 scope 必须符合 {}；合并总额用合并口径，分部用 分部:实际分部名称，不能混入母公司或其他范围", variable, contract.inputs[variable]);
                    }
                    if contract.inputs[variable] == "segment" {
                        if segment_scope.is_some_and(|previous| previous != scope) {
                            bail!("同一公式的分部输入必须属于同一分部");
                        }
                        segment_scope = Some(scope);
                    }
                    continue;
                }
            }
            let same = if field == "scope" {
                canonical_scope(claim[field].as_str().unwrap_or(""))
                    == canonical_scope(first[field].as_str().unwrap_or(""))
            } else {
                claim[field] == first[field]
            };
            if !same {
                bail!(
                    "输入 {} 的 {} 不一致；期初值请按报告期间的 opening 字段单独取证",
                    variable,
                    field
                );
            }
        }
        if let Some(contract) = &periods {
            let expected = source_period(
                claim["period"].as_str().unwrap_or(""),
                &contract.inputs[variable],
            )?;
            if claim["sourcePeriod"].as_str() != Some(expected.as_str()) {
                bail!(
                    "输入 {} 的 sourcePeriod 应为 {}（角色 {}，分析期间 {}），不能改写真实来源期间",
                    variable,
                    expected,
                    contract.inputs[variable],
                    claim["period"]
                );
            }
        }
        let expected = units
            .and_then(|u| u.get(variable))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "规则 {} 缺少输入 {} 的单位契约，需补齐领域 package",
                    rule.id,
                    variable
                )
            })?;
        if canonical_unit(claim["unit"].as_str().unwrap_or("")) != canonical_unit(expected) {
            bail!(
                "输入 {} 单位须为 {}，不能混用百分数/比率或元/亿元",
                variable,
                expected
            );
        }
        let value = claim["value"]
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| anyhow::anyhow!("输入 {} 缺少有限数值", variable))?;
        if evidence_ids(claim).is_empty() {
            bail!("输入 {} 缺少原始证据", variable);
        }
        if let Some(previous) = facts
            .values
            .insert(rule.inputs[variable].metric.clone(), value)
        {
            if previous != value {
                bail!("同一指标不能绑定冲突值");
            }
        }
    }
    Ok(facts)
}

/// A failed mathematical domain condition is a definite method result, not
/// permission to invent a number or to waive credit approval requirements.
/// Missing/conflicting inputs, bad units and expression errors are not proofs.
pub fn inapplicability(rule: &RuleDef, inputs: &BTreeMap<String, Value>) -> Result<Option<Value>> {
    validated_inputs(rule, inputs)?;
    let variables = inputs
        .iter()
        .map(|(k, v)| (k.clone(), v["value"].as_f64().unwrap()))
        .collect();
    let mut failed = Vec::new();
    for constraint in &rule.constraints {
        if !crate::domain::checker::eval_condition(constraint, &variables)
            .map_err(|e| anyhow::anyhow!("条件无法求值：{}（{}）", constraint, e))?
        {
            failed.push(constraint.clone());
        }
    }
    if failed.is_empty() {
        return Ok(None);
    }
    let first = inputs.values().next().unwrap();
    Ok(Some(
        json!({"status":"method_not_applicable","ruleId":rule.id,"metric":rule.claim,
        "entity":first["entity"],"period":first["period"],"scope":output_scope(rule, inputs)?,
        "failedConstraints":failed,"inputs":inputs,"evidenceIds":inputs.values().flat_map(evidence_ids).collect::<BTreeSet<_>>(),
        "meaning":"冻结公式前置条件不成立；不产生数值、评分或审批授权，仍须呈现原值和信用影响"}),
    ))
}

pub fn compute(rule: &RuleDef, inputs: &BTreeMap<String, Value>) -> Result<Value> {
    let facts = validated_inputs(rule, inputs)?;
    let first = inputs.values().next().unwrap();
    let periods = period_contract(rule)?;
    let mut computation = rule.clone();
    computation.claim.clear();
    let verdict =
        crate::domain::checker::evaluate_one(&computation, &facts, &EvidenceContext::default());
    if verdict.verdict != "pass" {
        bail!("{}：{}", rule.id, verdict.reason.unwrap_or_default());
    }
    let value = verdict
        .expected
        .filter(|v| v.is_finite())
        .ok_or_else(|| anyhow::anyhow!("计算没有有限结果"))?;
    let ids: BTreeSet<_> = inputs.values().flat_map(evidence_ids).collect();
    let mut result = json!({
        "metric": rule.claim, "value": value, "unit": rule.unit,
        "entity": first["entity"], "period": first["period"], "scope": output_scope(rule, inputs)?,
        "evidenceId": ids.first(), "quote": "",
        "derivation": {"ruleId": rule.id, "packageId": rule.package_id,
            "expression": rule.expr, "parameters": rule.params, "sourceRef": rule.source_ref,
            "authority": rule.authority, "status": rule.status,
            "inputs": inputs, "evidenceIds": ids}
    });
    if periods.is_some() {
        result["sourcePeriod"] = first["period"].clone();
    }
    Ok(result)
}

pub fn verify(claim: &Value, rules: &[RuleDef]) -> Result<()> {
    let derivation = &claim["derivation"];
    let rule_id = derivation["ruleId"].as_str().unwrap_or("");
    let rule = rules
        .iter()
        .find(|r| r.id == rule_id)
        .ok_or_else(|| anyhow::anyhow!("计算规则 {} 不在任务冻结包中", rule_id))?;
    let inputs: BTreeMap<String, Value> = serde_json::from_value(derivation["inputs"].clone())?;
    let computed = compute(rule, &inputs)?;
    for field in [
        "metric",
        "unit",
        "entity",
        "period",
        "sourcePeriod",
        "scope",
        "derivation",
    ] {
        if claim[field] != computed[field] {
            bail!("计算结果的 {} 与冻结规则复算不一致", field);
        }
    }
    let expected = computed["value"].as_f64().unwrap();
    let actual = claim["value"]
        .as_f64()
        .ok_or_else(|| anyhow::anyhow!("计算结果缺少数值"))?;
    if (actual - expected).abs() > 1e-10 * expected.abs().max(1.0) {
        bail!("计算结果数值与冻结规则复算不一致");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cross_scope_share_is_explicit_preserves_segment_and_rejects_scope_mixing() {
        let (mut rule, mut inputs) = fixture();
        inputs.get_mut("A").unwrap()["value"] = json!(25.0);
        inputs.get_mut("A").unwrap()["scope"] = json!("分部:组件");
        assert!(compute(&rule, &inputs).is_err(), "legacy rules stay frozen");
        rule.params.insert("scopeContract".into(), json!({"version":1,"inputs":{"A":"segment","B":"consolidated"},"outputFrom":"A"}));
        let claim = compute(&rule, &inputs).unwrap();
        assert_eq!(claim["value"], 0.25);
        assert_eq!(claim["scope"], "分部:组件");
        verify(&claim, &[rule.clone()]).unwrap();
        let mut tampered = claim.clone();
        tampered["scope"] = json!("合并");
        assert!(verify(&tampered, &[rule.clone()]).is_err());
        for bad in ["母公司", "其他", "分部:", "合并"] {
            inputs.get_mut("A").unwrap()["scope"] = json!(bad);
            assert!(compute(&rule, &inputs).is_err(), "{bad}");
        }
        inputs.get_mut("A").unwrap()["scope"] = json!("分部:硅片");
        inputs.get_mut("B").unwrap()["scope"] = json!("母公司");
        assert!(compute(&rule, &inputs).is_err());
        inputs.get_mut("B").unwrap()["scope"] = json!("合并报表");
        inputs.get_mut("B").unwrap()["value"] = json!(0.0);
        let proof = inapplicability(&rule, &inputs).unwrap().unwrap();
        assert_eq!(proof["scope"], "分部:硅片");
        rule.params.get_mut("scopeContract").unwrap()["outputFrom"] = json!("missing");
        assert!(scope_contract(&rule).is_err());
    }

    #[test]
    fn explicit_scope_contract_does_not_mix_two_segments() {
        let (mut rule, mut inputs) = fixture();
        rule.params.insert("scopeContract".into(), json!({"version":1,"inputs":{"A":"segment","B":"segment"},"outputFrom":"A"}));
        inputs.get_mut("A").unwrap()["scope"] = json!("分部:组件");
        inputs.get_mut("B").unwrap()["scope"] = json!("分部:硅片");
        assert!(compute(&rule, &inputs).is_err());
        inputs.get_mut("B").unwrap()["scope"] = json!("分部:组件");
        assert!(compute(&rule, &inputs).is_ok());
    }
    fn fixture() -> (RuleDef, BTreeMap<String, Value>) {
        let rule: RuleDef=serde_json::from_value(json!({"id":"ratio","check":"formula","claim":"ratio","expr":"A / B","inputs":{"A":{"metric":"assets"},"B":{"metric":"debt"}},"constraints":["B > 0"],"params":{"inputUnits":{"A":"cny","B":"cny"}},"unit":"times"})).unwrap();
        let input = |metric: &str, value: f64, eid: &str| json!({"metric":metric,"value":value,"unit":"cny","entity":"合成测试主体","period":"2025","scope":"合并","evidenceId":eid});
        (
            rule,
            BTreeMap::from([
                ("A".into(), input("assets", 150.0, "page1")),
                ("B".into(), input("debt", 100.0, "page2")),
            ]),
        )
    }
    #[test]
    fn unit_aliases_preserve_lineage_and_do_not_change_scale_or_dimension() {
        let (rule, mut inputs) = fixture();
        for alias in ["元", "人民币元"] {
            inputs.get_mut("B").unwrap()["unit"] = json!(alias);
            let claim = compute(&rule, &inputs).unwrap();
            assert_eq!(claim["value"], 1.5);
            assert_eq!(claim["derivation"]["inputs"]["B"]["unit"], alias);
            verify(&claim, &[rule.clone()]).unwrap();
        }
        for incompatible in ["万元", "亿元", "ratio", "percent", "%"] {
            inputs.get_mut("B").unwrap()["unit"] = json!(incompatible);
            assert!(compute(&rule, &inputs).is_err(), "{incompatible}");
        }
        assert_eq!(canonical_unit("％"), "percent");
        assert_ne!(canonical_unit("ratio"), canonical_unit("%"));
        assert_eq!(canonical_unit("gw"), "GW");
    }

    #[test]
    fn yuan_aliases_require_verified_currency_and_scale() {
        for unit in ["cny", "元", "人民币元"] {
            let mut claim = json!({"value":150_000_000.0,"unit":unit,"quote":"营业收入 1.50"});
            assert!(verify_raw_input(&claim, "营业收入 1.50").is_err());
            assert!(verify_raw_input_with_unit(
                &claim,
                "单位：人民币亿元\n营业收入 1.50",
                Some("单位：人民币亿元")
            )
            .is_ok());
            assert!(verify_raw_input_with_unit(
                &claim,
                "单位：美元\n营业收入 1.50",
                Some("单位：美元")
            )
            .is_err());
            claim["value"] = json!(1.50);
            assert!(verify_raw_input_with_unit(
                &claim,
                "单位：人民币亿元\n营业收入 1.50",
                Some("单位：人民币亿元")
            )
            .is_err());
        }
    }

    #[test]
    fn explicit_period_roles_check_year_half_quarter_and_opening_without_changing_legacy() {
        let (mut rule, mut inputs) = fixture();
        assert!(
            compute(&rule, &inputs).is_ok(),
            "frozen legacy claims need no new labels"
        );
        rule.params.insert(
            "periodContract".into(),
            json!({"version":2,"inputs":{"A":"current","B":"prior_comparable"}}),
        );
        assert!(compute(&rule, &inputs).is_err());
        for period in ["2025", "2025-H1", "2025-Q3"] {
            for value in inputs.values_mut() {
                value["period"] = json!(period);
            }
            inputs.get_mut("A").unwrap()["sourcePeriod"] = json!(period);
            inputs.get_mut("B").unwrap()["sourcePeriod"] = json!(period.replace("2025", "2024"));
            let result = compute(&rule, &inputs).unwrap();
            assert_eq!(result["sourcePeriod"], period);
            inputs.get_mut("B").unwrap()["sourcePeriod"] = json!("2024-H2");
            assert!(compute(&rule, &inputs).is_err());
        }
        rule.params.insert(
            "periodContract".into(),
            json!({"version":2,"inputs":{"A":"current","B":"opening"}}),
        );
        for (period, opening) in [
            ("2025", "2024-12-31"),
            ("2025-H1", "2024-12-31"),
            ("2025-H2", "2025-06-30"),
            ("2025-Q2", "2025-03-31"),
            ("2025-Q4", "2025-09-30"),
        ] {
            for value in inputs.values_mut() {
                value["period"] = json!(period);
            }
            inputs.get_mut("A").unwrap()["sourcePeriod"] = json!(period);
            inputs.get_mut("B").unwrap()["sourcePeriod"] = json!(opening);
            assert!(compute(&rule, &inputs).is_ok(), "{period}");
            inputs.get_mut("B").unwrap()["sourcePeriod"] = json!("2024");
            assert!(compute(&rule, &inputs).is_err());
        }
    }

    #[test]
    fn computes_across_sources_and_rejects_tampering() {
        let (rule, inputs) = fixture();
        let mut c = compute(&rule, &inputs).unwrap();
        assert_eq!(c["value"], 1.5);
        assert_eq!(evidence_ids(&c).len(), 2);
        verify(&c, &[rule.clone()]).unwrap();
        c["value"] = json!(2.0);
        assert!(verify(&c, &[rule]).is_err());
    }
    #[test]
    fn scope_aliases_preserve_input_lineage_without_merging_other_contexts() {
        let (rule, mut inputs) = fixture();
        inputs.get_mut("B").unwrap()["scope"] = json!("consolidated");
        let claim = compute(&rule, &inputs).unwrap();
        assert_eq!(claim["value"], 1.5);
        assert_eq!(claim["derivation"]["inputs"]["A"]["scope"], "合并");
        assert_eq!(claim["derivation"]["inputs"]["B"]["scope"], "consolidated");
        verify(&claim, &[rule.clone()]).unwrap();
        for scope in [
            "parent",
            "母公司",
            "组件",
            "合并（调整后）",
            "consolidated_scope",
        ] {
            inputs.get_mut("B").unwrap()["scope"] = json!(scope);
            assert!(compute(&rule, &inputs).is_err(), "{scope}");
        }
        inputs.get_mut("B").unwrap()["scope"] = json!("合并");
        inputs.get_mut("B").unwrap()["entity"] = json!("another company");
        assert!(compute(&rule, &inputs).is_err());
    }
    #[test]
    fn optional_financial_and_scenario_formulas_have_independent_examples() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let (_, package) = crate::domain::load_and_compose(
            &root.join("scenarios/bank-credit-research"),
            &["photovoltaic-credit".into()],
        )
        .unwrap();
        let cases: Vec<(&str, Vec<(&str, f64)>, f64)> = vec![
            (
                "K-CALC-FIN-ROE-AVERAGE",
                vec![("P", 20.0), ("E0", 100.0), ("E1", 200.0)],
                2.0 / 15.0,
            ),
            (
                "K-CALC-FIN-ROE-WEIGHTED",
                vec![("P", 20.0), ("E", 150.0)],
                2.0 / 15.0,
            ),
            ("K-CALC-FIN-DI", vec![("IBD", 100.0), ("TL", 200.0)], 0.5),
            (
                "K-CALC-FIN-CASH-PAID-INTEREST",
                vec![("CFO", 100.0), ("I", 20.0)],
                5.0,
            ),
            (
                "K-CALC-SC-SUPPLIERS",
                vec![("P5", 50.0), ("P", 200.0)],
                0.25,
            ),
            (
                "K-CALC-SC-CUSTOMERS",
                vec![("R5", 50.0), ("R", 200.0)],
                0.25,
            ),
            (
                "K-CALC-SEGMENT-UTIL",
                vec![("Q", 90.0), ("CAP", 100.0)],
                0.9,
            ),
            (
                "K-CALC-SENS-NET",
                vec![("P", -100.0), ("DP", 50.0), ("T", 0.25)],
                -62.5,
            ),
            ("K-CALC-SENS-CASH", vec![("CFO", 100.0), ("D", -20.0)], 80.0),
            (
                "K-CALC-SENS-FCF",
                vec![("CFO", 80.0), ("CAPEX", 30.0)],
                50.0,
            ),
        ];
        for (id, values, expected) in cases {
            let rule = package.rules.iter().find(|r| r.id == id).unwrap();
            let inputs=values.into_iter().map(|(v,value)|(v.into(),json!({"metric":rule.inputs[v].metric,"value":value,"unit":rule.params["inputUnits"][v],"entity":"合成测试","period":"2025","scope":"合并","evidenceId":"synthetic"}))).collect();
            let claim = compute(rule, &inputs).unwrap();
            assert!(
                (claim["value"].as_f64().unwrap() - expected).abs() < 1e-9,
                "{id}"
            );
        }
    }
    #[test]
    fn financial_matrix_methods_preserve_negative_results_and_reject_invalid_bases() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let (_, package) = crate::domain::load_and_compose(
            &root.join("scenarios/bank-credit-research"),
            &["photovoltaic-credit".into()],
        )
        .unwrap();
        // Fixed expected outcomes: distinguish relative growth, percentage points,
        // times and ratios; loss-making current years must remain calculable.
        let cases: Vec<(&str, Vec<(&str, f64)>, f64)> = vec![
            ("ASSET-GROWTH", vec![("A", 90.0), ("P", 100.0)], -10.0),
            ("PROFIT-GROWTH", vec![("N", -5.0), ("P", 10.0)], -150.0),
            (
                "LEVERAGE-GROWTH",
                vec![("L", 60.0), ("A", 100.0), ("PL", 50.0), ("PA", 100.0)],
                20.0,
            ),
            (
                "MARGIN-GROWTH",
                vec![("R", 100.0), ("C", 105.0), ("PR", 100.0), ("PC", 90.0)],
                -150.0,
            ),
            (
                "DEBT-SHARE-GROWTH",
                vec![("D", 30.0), ("L", 60.0), ("PD", 20.0), ("PL", 50.0)],
                25.0,
            ),
            (
                "FIXED-TURNOVER",
                vec![("R", 300.0), ("A0", 80.0), ("A1", 120.0)],
                3.0,
            ),
            (
                "RECEIVABLE-TURNOVER",
                vec![("R", 120.0), ("A0", 20.0), ("A1", 40.0)],
                4.0,
            ),
            (
                "ASSET-CASH-RETURN",
                vec![("CFO", -10.0), ("A0", 80.0), ("A1", 120.0)],
                -0.1,
            ),
            (
                "RECEIVABLE-ASSET-SHARE",
                vec![("AR", 30.0), ("CA", 100.0)],
                0.3,
            ),
        ];
        for (suffix, values, expected) in cases {
            let rule = package
                .rules
                .iter()
                .find(|r| r.id == format!("K-CALC-FIN-{suffix}"))
                .unwrap();
            let mut inputs:BTreeMap<String,Value>=values.into_iter().map(|(v,value)|(v.into(),json!({"metric":rule.inputs[v].metric,"value":value,"unit":"cny","entity":"合成财务边界","period":"2025","scope":"合并","evidenceId":"synthetic"}))).collect();
            let result = compute(rule, &inputs).unwrap();
            assert!(
                (result["value"].as_f64().unwrap() - expected).abs() < 1e-8,
                "{suffix}"
            );
            verify(&result, &package.rules).unwrap();
            if suffix == "PROFIT-GROWTH" {
                for base in [0.0, -10.0] {
                    inputs.get_mut("P").unwrap()["value"] = json!(base);
                    assert!(compute(rule, &inputs).is_err());
                }
            }
            if suffix == "MARGIN-GROWTH" {
                for cost in [100.0, 110.0] {
                    inputs.get_mut("PC").unwrap()["value"] = json!(cost);
                    assert!(compute(rule, &inputs).is_err());
                }
            }
        }
    }
    #[test]
    fn industry_growth_and_curtailment_use_actual_inputs_and_defined_units() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let (_, package) = crate::domain::load_and_compose(
            &root.join("scenarios/bank-credit-research"),
            &["photovoltaic-credit".into()],
        )
        .unwrap();
        for id in ["PV", "STATION", "DISTRIBUTED", "GENERATION", "INVESTMENT"] {
            let rule = package
                .rules
                .iter()
                .find(|r| r.id == format!("K-CALC-PV-IND-{id}-YOY"))
                .unwrap();
            let inputs = |prior: f64| {
                [ ("CURRENT",120.0),("PRIOR",prior) ].into_iter().map(|(v,value)|(v.into(),json!({"metric":rule.inputs[v].metric,"value":value,"unit":rule.params["inputUnits"][v],"entity":"合成地区","period":"2025","sourcePeriod":if v=="PRIOR" {"2024"} else {"2025"},"scope":"同机构全年统计","evidenceId":"test"}))).collect()
            };
            assert!(
                (compute(rule, &inputs(100.0)).unwrap()["value"]
                    .as_f64()
                    .unwrap()
                    - 20.0)
                    .abs()
                    < 1e-8
            );
            assert!(compute(rule, &inputs(0.0)).is_err());
        }
        let rule = package
            .rules
            .iter()
            .find(|r| r.id == "K-CALC-PV-IND-CURTAILMENT")
            .unwrap();
        let inputs = BTreeMap::from([(
            "UTIL".into(),
            json!({"metric":rule.inputs["UTIL"].metric,"value":96.8,"unit":"percent","entity":"合成地区","period":"2025","scope":"发电利用率","evidenceId":"test"}),
        )]);
        assert!((compute(rule, &inputs).unwrap()["value"].as_f64().unwrap() - 3.2).abs() < 1e-8);
        let input = json!({"value":317,"unit":"GW","quote":"新增装机3.17亿千瓦"});
        verify_raw_input(&input, "新增装机3.17亿千瓦").unwrap();
        assert!(verify_raw_input(
            &json!({"value":3.17,"unit":"GW","quote":"新增装机3.17亿千瓦"}),
            "新增装机3.17亿千瓦"
        )
        .is_err());
        verify_raw_input(
            &json!({"value":11700,"unit":"亿千瓦时","quote":"发电量1.17万亿千瓦时"}),
            "发电量1.17万亿千瓦时",
        )
        .unwrap();
    }
    #[test]
    fn piecewise_rules_refuse_undefined_or_overlapping_boundaries() {
        let (mut rule, inputs) = fixture();
        rule.params.insert(
            "cases".into(),
            json!([
                {"when":["A < 150"],"expr":"2.5"},
                {"when":["A > 150"],"expr":"0"}
            ]),
        );
        assert!(compute(&rule, &inputs)
            .unwrap_err()
            .to_string()
            .contains("命中 0 项"));
        rule.params.insert(
            "cases".into(),
            json!([
                {"when":["A <= 150"],"expr":"2.5"},
                {"when":["A >= 150"],"expr":"0"}
            ]),
        );
        assert!(compute(&rule, &inputs)
            .unwrap_err()
            .to_string()
            .contains("命中 2 项"));
        rule.params.insert(
            "cases".into(),
            json!([
                {"when":["A <= 150"],"expr":"2.5"},
                {"when":["A > 150"],"expr":"0"}
            ]),
        );
        let claim = compute(&rule, &inputs).unwrap();
        assert_eq!(claim["value"], 2.5);
        assert_eq!(
            claim["derivation"]["parameters"]["cases"],
            rule.params["cases"]
        );
        rule.params.get_mut("cases").unwrap()[0]["expr"] = json!("1.5");
        assert!(verify(&claim, &[rule]).is_err());
    }
    #[test]
    fn raw_inputs_require_matching_number_and_contiguous_source_quote() {
        let mut claim = json!({"value":150_000_000.0,"unit":"cny","quote":"营业收入 1.50 亿元"});
        assert!(verify_raw_input(&claim, "合并口径：营业收入 1.50 亿元").is_ok());
        claim["value"] = json!(140_000_000.0);
        assert!(verify_raw_input(&claim, "合并口径：营业收入 1.50 亿元").is_err());
        claim["value"] = json!(150_000_000.0);
        claim["quote"] = json!("营业收入 1.50 亿元（已审计）");
        assert!(verify_raw_input(&claim, "合并口径：营业收入 1.50 亿元").is_err());
        assert!(verify_raw_input(
            &json!({"value":0.2637,"unit":"ratio","quote":"采购占比26.37%"}),
            "采购占比26.37%"
        )
        .is_ok());
    }
    #[test]
    fn rejects_missing_zero_denominator_units_and_period_conflicts() {
        let (rule, mut inputs) = fixture();
        inputs.get_mut("B").unwrap()["value"] = json!(0);
        assert!(compute(&rule, &inputs).is_err());
        inputs.get_mut("B").unwrap()["value"] = json!(100);
        inputs.get_mut("B").unwrap()["unit"] = json!("亿元");
        assert!(compute(&rule, &inputs).is_err());
        inputs.get_mut("B").unwrap()["unit"] = json!("cny");
        inputs.get_mut("B").unwrap()["period"] = json!("2024");
        assert!(compute(&rule, &inputs).is_err());
        inputs.remove("B");
        assert!(compute(&rule, &inputs).is_err());
    }
}
