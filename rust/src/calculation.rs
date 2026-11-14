//! Deterministic, package-defined calculations with complete input provenance.
//! Values are supplied from evidence; the model never supplies the result or formula.
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use crate::domain::checker::{RuleDef, FactSet, EvidenceContext};

/// Only documented names of the same consolidated scope are interchangeable.
/// Never strip qualifiers (segment, parent, restated, etc.) or rewrite evidence.
pub fn canonical_scope(scope: &str) -> &str {
    match scope.trim() {
        "合并" | "合并口径" | "consolidated" => "consolidated",
        other => other,
    }
}

/// A formula input must quote an actual source passage and its actual number.
/// This is a numeric/source check; selecting the correct accounting line still
/// requires the analyst to inspect the table header and accounting scope.
pub fn verify_raw_input(claim: &Value, source: &str) -> Result<()> {
    let quote = claim["quote"].as_str().unwrap_or("");
    let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    if quote.trim().is_empty() || !compact(source).contains(&compact(quote)) {
        bail!("计算输入必须提供原文中实际存在的完整摘录，不能只匹配零散数字");
    }
    let value = claim["value"].as_f64().filter(|v| v.is_finite()).ok_or_else(|| anyhow::anyhow!("计算输入缺少数值"))?;
    let mut scales = vec![1.0];
    match claim["unit"].as_str().unwrap_or("") {
        "cny" => {
            if quote.contains("万元") { scales.push(10_000.0); }
            if quote.contains("亿元") { scales.push(100_000_000.0); }
        }
        "ratio" if quote.contains('%') || quote.contains('％') => scales.push(0.01),
        "GW" if quote.contains("亿千瓦") && !quote.contains("亿千瓦时") => { scales = vec![100.0]; }
        "GW" if quote.contains("万千瓦") && !quote.contains("万千瓦时") => { scales = vec![0.01]; }
        "亿千瓦时" if quote.contains("万亿千瓦时") => { scales = vec![10_000.0]; }
        _ => (),
    }
    let number = regex::Regex::new(r"[-+]?\d[\d,]*(?:\.\d+)?").unwrap();
    let matches = number.find_iter(quote).filter_map(|m| m.as_str().replace(',', "").parse::<f64>().ok())
        .any(|n| scales.iter().any(|scale| (n * scale - value).abs() <= 1e-10 * value.abs().max(1.0)));
    if !matches { bail!("计算输入数值与原文摘录不符；单位换算必须有明确的元/万元/亿元或百分比标记"); }
    Ok(())
}

pub fn evidence_ids(claim: &Value) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    if let Some(id) = claim["evidenceId"].as_str().filter(|s| !s.is_empty()) { ids.insert(id.to_string()); }
    if let Some(inputs) = claim["derivation"]["inputs"].as_object() {
        for input in inputs.values() { ids.extend(evidence_ids(input)); }
    }
    ids
}

pub fn compute(rule: &RuleDef, inputs: &BTreeMap<String, Value>) -> Result<Value> {
    if rule.check != "formula" || rule.claim.is_empty() || rule.category == "policy" {
        bail!("规则 {} 不是可输出指标的计算公式", rule.id);
    }
    if inputs.keys().collect::<Vec<_>>() != rule.inputs.keys().collect::<Vec<_>>() {
        bail!("规则 {} 必须逐项提供输入：{}；不得缺项、补零或额外传值", rule.id, rule.inputs.keys().cloned().collect::<Vec<_>>().join("、"));
    }
    let first = inputs.values().next().ok_or_else(|| anyhow::anyhow!("公式没有输入"))?;
    for field in ["entity", "period", "scope"] {
        if first[field].as_str().unwrap_or("").is_empty() { bail!("计算输入必须明确 {}", field); }
    }
    let units = rule.params.get("inputUnits").and_then(Value::as_object);
    let mut facts = FactSet::default();
    for (variable, claim) in inputs {
        if claim["metric"].as_str() != Some(rule.inputs[variable].metric.as_str()) { bail!("输入 {} 必须绑定指标 {}", variable, rule.inputs[variable].metric); }
        for field in ["entity", "period", "scope"] {
            let same = if field == "scope" {
                canonical_scope(claim[field].as_str().unwrap_or("")) == canonical_scope(first[field].as_str().unwrap_or(""))
            } else { claim[field] == first[field] };
            if !same { bail!("输入 {} 的 {} 不一致；期初值请按报告期间的 opening 字段单独取证", variable, field); }
        }
        let expected = units.and_then(|u| u.get(variable)).and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("规则 {} 缺少输入 {} 的单位契约，需补齐领域 package", rule.id, variable))?;
        if claim["unit"].as_str() != Some(expected) { bail!("输入 {} 单位须为 {}，不能混用百分数/比率或元/亿元", variable, expected); }
        let value = claim["value"].as_f64().filter(|v| v.is_finite()).ok_or_else(|| anyhow::anyhow!("输入 {} 缺少有限数值", variable))?;
        if evidence_ids(claim).is_empty() { bail!("输入 {} 缺少原始证据", variable); }
        if let Some(previous) = facts.values.insert(rule.inputs[variable].metric.clone(), value) {
            if previous != value { bail!("同一指标不能绑定冲突值"); }
        }
    }
    let mut computation = rule.clone();
    computation.claim.clear();
    let verdict = crate::domain::checker::evaluate_one(&computation, &facts, &EvidenceContext::default());
    if verdict.verdict != "pass" { bail!("{}：{}", rule.id, verdict.reason.unwrap_or_default()); }
    let value = verdict.expected.filter(|v| v.is_finite()).ok_or_else(|| anyhow::anyhow!("计算没有有限结果"))?;
    let ids: BTreeSet<_> = inputs.values().flat_map(evidence_ids).collect();
    Ok(json!({
        "metric": rule.claim, "value": value, "unit": rule.unit,
        "entity": first["entity"], "period": first["period"], "scope": first["scope"],
        "evidenceId": ids.first(), "quote": "",
        "derivation": {"ruleId": rule.id, "packageId": rule.package_id,
            "expression": rule.expr, "parameters": rule.params, "sourceRef": rule.source_ref,
            "authority": rule.authority, "status": rule.status,
            "inputs": inputs, "evidenceIds": ids}
    }))
}

pub fn verify(claim: &Value, rules: &[RuleDef]) -> Result<()> {
    let derivation = &claim["derivation"];
    let rule_id = derivation["ruleId"].as_str().unwrap_or("");
    let rule = rules.iter().find(|r| r.id == rule_id).ok_or_else(|| anyhow::anyhow!("计算规则 {} 不在任务冻结包中", rule_id))?;
    let inputs: BTreeMap<String, Value> = serde_json::from_value(derivation["inputs"].clone())?;
    let computed = compute(rule, &inputs)?;
    for field in ["metric", "unit", "entity", "period", "scope", "derivation"] {
        if claim[field] != computed[field] { bail!("计算结果的 {} 与冻结规则复算不一致", field); }
    }
    let expected = computed["value"].as_f64().unwrap();
    let actual = claim["value"].as_f64().ok_or_else(|| anyhow::anyhow!("计算结果缺少数值"))?;
    if (actual - expected).abs() > 1e-10 * expected.abs().max(1.0) { bail!("计算结果数值与冻结规则复算不一致"); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (RuleDef, BTreeMap<String, Value>) {
        let rule: RuleDef=serde_json::from_value(json!({"id":"ratio","check":"formula","claim":"ratio","expr":"A / B","inputs":{"A":{"metric":"assets"},"B":{"metric":"debt"}},"constraints":["B > 0"],"params":{"inputUnits":{"A":"cny","B":"cny"}},"unit":"times"})).unwrap();
        let input=|metric:&str,value:f64,eid:&str| json!({"metric":metric,"value":value,"unit":"cny","entity":"合成测试主体","period":"2025","scope":"合并","evidenceId":eid});
        (rule,BTreeMap::from([("A".into(),input("assets",150.0,"page1")),("B".into(),input("debt",100.0,"page2"))]))
    }
    #[test]
    fn computes_across_sources_and_rejects_tampering() {
        let (rule,inputs)=fixture();let mut c=compute(&rule,&inputs).unwrap();
        assert_eq!(c["value"],1.5);assert_eq!(evidence_ids(&c).len(),2);
        verify(&c,&[rule.clone()]).unwrap();c["value"]=json!(2.0);assert!(verify(&c,&[rule]).is_err());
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
        for scope in ["parent", "母公司", "组件", "合并（调整后）", "consolidated_scope"] {
            inputs.get_mut("B").unwrap()["scope"] = json!(scope);
            assert!(compute(&rule, &inputs).is_err(), "{scope}");
        }
        inputs.get_mut("B").unwrap()["scope"] = json!("合并");
        inputs.get_mut("B").unwrap()["entity"] = json!("another company");
        assert!(compute(&rule, &inputs).is_err());
    }
    #[test]
    fn optional_financial_and_scenario_formulas_have_independent_examples() {
        let root=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let (_,package)=crate::domain::load_and_compose(&root.join("scenarios/bank-credit-research"), &["photovoltaic-credit".into()]).unwrap();
        let cases: Vec<(&str,Vec<(&str,f64)>,f64)>=vec![
            ("K-CALC-FIN-ROE-AVERAGE",vec![("P",20.0),("E0",100.0),("E1",200.0)],2.0/15.0),
            ("K-CALC-FIN-ROE-WEIGHTED",vec![("P",20.0),("E",150.0)],2.0/15.0),
            ("K-CALC-FIN-DI",vec![("IBD",100.0),("TL",200.0)],0.5),
            ("K-CALC-FIN-CASH-PAID-INTEREST",vec![("CFO",100.0),("I",20.0)],5.0),
            ("K-CALC-SC-SUPPLIERS",vec![("P5",50.0),("P",200.0)],0.25),
            ("K-CALC-SC-CUSTOMERS",vec![("R5",50.0),("R",200.0)],0.25),
            ("K-CALC-SEGMENT-UTIL",vec![("Q",90.0),("CAP",100.0)],0.9),
            ("K-CALC-SENS-NET",vec![("P",-100.0),("DP",50.0),("T",0.25)],-62.5),
            ("K-CALC-SENS-CASH",vec![("CFO",100.0),("D",-20.0)],80.0),
            ("K-CALC-SENS-FCF",vec![("CFO",80.0),("CAPEX",30.0)],50.0),
        ];
        for (id,values,expected) in cases {
            let rule=package.rules.iter().find(|r|r.id==id).unwrap();
            let inputs=values.into_iter().map(|(v,value)|(v.into(),json!({"metric":rule.inputs[v].metric,"value":value,"unit":rule.params["inputUnits"][v],"entity":"合成测试","period":"2025","scope":"合并","evidenceId":"synthetic"}))).collect();
            let claim=compute(rule,&inputs).unwrap();assert!((claim["value"].as_f64().unwrap()-expected).abs()<1e-9,"{id}");
        }
    }
    #[test]
    fn financial_matrix_methods_preserve_negative_results_and_reject_invalid_bases() {
        let root=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let (_,package)=crate::domain::load_and_compose(&root.join("scenarios/bank-credit-research"), &["photovoltaic-credit".into()]).unwrap();
        // Fixed expected outcomes: distinguish relative growth, percentage points,
        // times and ratios; loss-making current years must remain calculable.
        let cases: Vec<(&str,Vec<(&str,f64)>,f64)> = vec![
            ("ASSET-GROWTH",vec![("A",90.0),("P",100.0)],-10.0),
            ("PROFIT-GROWTH",vec![("N",-5.0),("P",10.0)],-150.0),
            ("LEVERAGE-GROWTH",vec![("L",60.0),("A",100.0),("PL",50.0),("PA",100.0)],20.0),
            ("MARGIN-GROWTH",vec![("R",100.0),("C",105.0),("PR",100.0),("PC",90.0)],-150.0),
            ("DEBT-SHARE-GROWTH",vec![("D",30.0),("L",60.0),("PD",20.0),("PL",50.0)],25.0),
            ("FIXED-TURNOVER",vec![("R",300.0),("A0",80.0),("A1",120.0)],3.0),
            ("RECEIVABLE-TURNOVER",vec![("R",120.0),("A0",20.0),("A1",40.0)],4.0),
            ("ASSET-CASH-RETURN",vec![("CFO",-10.0),("A0",80.0),("A1",120.0)],-0.1),
            ("RECEIVABLE-ASSET-SHARE",vec![("AR",30.0),("CA",100.0)],0.3),
        ];
        for (suffix,values,expected) in cases {
            let rule=package.rules.iter().find(|r|r.id==format!("K-CALC-FIN-{suffix}")).unwrap();
            let mut inputs:BTreeMap<String,Value>=values.into_iter().map(|(v,value)|(v.into(),json!({"metric":rule.inputs[v].metric,"value":value,"unit":"cny","entity":"合成财务边界","period":"2025","scope":"合并","evidenceId":"synthetic"}))).collect();
            let result=compute(rule,&inputs).unwrap();
            assert!((result["value"].as_f64().unwrap()-expected).abs()<1e-8,"{suffix}");
            verify(&result,&package.rules).unwrap();
            if suffix=="PROFIT-GROWTH" {
                for base in [0.0,-10.0] { inputs.get_mut("P").unwrap()["value"]=json!(base); assert!(compute(rule,&inputs).is_err()); }
            }
            if suffix=="MARGIN-GROWTH" {
                for cost in [100.0,110.0] { inputs.get_mut("PC").unwrap()["value"]=json!(cost); assert!(compute(rule,&inputs).is_err()); }
            }
        }
    }
    #[test]
    fn industry_growth_and_curtailment_use_actual_inputs_and_defined_units() {
        let root=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let (_,package)=crate::domain::load_and_compose(&root.join("scenarios/bank-credit-research"), &["photovoltaic-credit".into()]).unwrap();
        for id in ["PV","STATION","DISTRIBUTED","GENERATION","INVESTMENT"] {
            let rule=package.rules.iter().find(|r|r.id==format!("K-CALC-PV-IND-{id}-YOY")).unwrap();
            let inputs=|prior:f64| [ ("CURRENT",120.0),("PRIOR",prior) ].into_iter().map(|(v,value)|(v.into(),json!({"metric":rule.inputs[v].metric,"value":value,"unit":rule.params["inputUnits"][v],"entity":"合成地区","period":"2025","scope":"同机构全年统计","evidenceId":"test"}))).collect();
            assert!((compute(rule,&inputs(100.0)).unwrap()["value"].as_f64().unwrap()-20.0).abs()<1e-8);
            assert!(compute(rule,&inputs(0.0)).is_err());
        }
        let rule=package.rules.iter().find(|r|r.id=="K-CALC-PV-IND-CURTAILMENT").unwrap();
        let inputs=BTreeMap::from([("UTIL".into(),json!({"metric":rule.inputs["UTIL"].metric,"value":96.8,"unit":"percent","entity":"合成地区","period":"2025","scope":"发电利用率","evidenceId":"test"}))]);
        assert!((compute(rule,&inputs).unwrap()["value"].as_f64().unwrap()-3.2).abs()<1e-8);
        let input=json!({"value":317,"unit":"GW","quote":"新增装机3.17亿千瓦"});
        verify_raw_input(&input,"新增装机3.17亿千瓦").unwrap();
        assert!(verify_raw_input(&json!({"value":3.17,"unit":"GW","quote":"新增装机3.17亿千瓦"}),"新增装机3.17亿千瓦").is_err());
        verify_raw_input(&json!({"value":11700,"unit":"亿千瓦时","quote":"发电量1.17万亿千瓦时"}),"发电量1.17万亿千瓦时").unwrap();
    }
    #[test]
    fn piecewise_rules_refuse_undefined_or_overlapping_boundaries() {
        let (mut rule,inputs)=fixture();
        rule.params.insert("cases".into(),json!([
            {"when":["A < 150"],"expr":"2.5"},
            {"when":["A > 150"],"expr":"0"}
        ]));
        assert!(compute(&rule,&inputs).unwrap_err().to_string().contains("命中 0 项"));
        rule.params.insert("cases".into(),json!([
            {"when":["A <= 150"],"expr":"2.5"},
            {"when":["A >= 150"],"expr":"0"}
        ]));
        assert!(compute(&rule,&inputs).unwrap_err().to_string().contains("命中 2 项"));
        rule.params.insert("cases".into(),json!([
            {"when":["A <= 150"],"expr":"2.5"},
            {"when":["A > 150"],"expr":"0"}
        ]));
        let claim=compute(&rule,&inputs).unwrap();assert_eq!(claim["value"],2.5);
        assert_eq!(claim["derivation"]["parameters"]["cases"],rule.params["cases"]);
        rule.params.get_mut("cases").unwrap()[0]["expr"]=json!("1.5");
        assert!(verify(&claim,&[rule]).is_err());
    }
    #[test]
    fn raw_inputs_require_matching_number_and_contiguous_source_quote() {
        let mut claim=json!({"value":150_000_000.0,"unit":"cny","quote":"营业收入 1.50 亿元"});
        assert!(verify_raw_input(&claim,"合并口径：营业收入 1.50 亿元").is_ok());
        claim["value"]=json!(140_000_000.0);
        assert!(verify_raw_input(&claim,"合并口径：营业收入 1.50 亿元").is_err());
        claim["value"]=json!(150_000_000.0);claim["quote"]=json!("营业收入 1.50 亿元（已审计）");
        assert!(verify_raw_input(&claim,"合并口径：营业收入 1.50 亿元").is_err());
        assert!(verify_raw_input(&json!({"value":0.2637,"unit":"ratio","quote":"采购占比26.37%"}),"采购占比26.37%").is_ok());
    }
    #[test]
    fn rejects_missing_zero_denominator_units_and_period_conflicts() {
        let (rule,mut inputs)=fixture();inputs.get_mut("B").unwrap()["value"]=json!(0);
        assert!(compute(&rule,&inputs).is_err());inputs.get_mut("B").unwrap()["value"]=json!(100);
        inputs.get_mut("B").unwrap()["unit"]=json!("亿元");assert!(compute(&rule,&inputs).is_err());
        inputs.get_mut("B").unwrap()["unit"]=json!("cny");inputs.get_mut("B").unwrap()["period"]=json!("2024");assert!(compute(&rule,&inputs).is_err());
        inputs.remove("B");assert!(compute(&rule,&inputs).is_err());
    }
}
