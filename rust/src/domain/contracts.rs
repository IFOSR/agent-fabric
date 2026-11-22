//! A compiled view of existing definitions, never a second source of rules.
use super::checker::RuleDef;
use super::manifest::{ComposedPackage, LintIssue};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub fn view(rules: &[RuleDef], obligations: &[crate::assurance::Obligation]) -> Vec<Value> {
    let mut metrics: BTreeSet<String> = BTreeSet::new();
    for r in rules {
        if !r.claim.is_empty() {
            metrics.insert(r.claim.clone());
        }
        for i in r.inputs.values() {
            metrics.insert(i.metric.clone());
        }
    }
    for o in obligations {
        metrics.extend(o.metrics.clone());
    }
    metrics.into_iter().map(|metric|json!({"metric":metric,
        "methods":rules.iter().filter(|r|r.claim==metric).map(|r|json!({"ruleId":r.id,"packageId":r.package_id,"sourceRef":r.source_ref,"unit":r.unit,"inputs":r.inputs,"inputUnits":r.params.get("inputUnits"),"inputSources":r.params.get("inputSources"),"periodContract":r.params.get("periodContract"),"scopeContract":r.params.get("scopeContract"),"authority":r.authority,"status":r.status})).collect::<Vec<_>>(),
        "obligationIds":obligations.iter().filter(|o|o.metrics.contains(&metric)).map(|o|&o.id).collect::<Vec<_>>()})).collect()
}

pub fn lint(package: &ComposedPackage, check_units: bool) -> Vec<LintIssue> {
    let mut out = Vec::new();
    let mut push = |code: &str, rule: &RuleDef, message: String| {
        out.push(LintIssue {
            code: code.into(),
            severity: "error".into(),
            pointer: format!("/rules/{}", rule.id),
            message,
        })
    };
    let formulas: Vec<_> = package
        .rules
        .iter()
        .filter(|r| r.check == "formula" && !r.claim.is_empty())
        .collect();
    // An output metric has one definition. Different input sets also conflict:
    // they may both be present in a case and yield incompatible values.
    // Alternative measurement scopes must use distinct output metric IDs.
    for (index, left) in formulas.iter().enumerate() {
        for right in formulas.iter().skip(index + 1) {
            if left.claim == right.claim
                && (serde_json::to_value(&left.inputs).ok()
                    != serde_json::to_value(&right.inputs).ok()
                    || left.constraints != right.constraints
                    || left.params.get("periodContract") != right.params.get("periodContract")
                    || left.params.get("scopeContract") != right.params.get("scopeContract")
                    || left.expr.split_whitespace().collect::<String>()
                    != right.expr.split_whitespace().collect::<String>()
                    || left.unit != right.unit
                    || left.params.get("cases") != right.params.get("cases"))
            {
                push(
                    "FORMULA_DEFINITION_CONFLICT",
                    left,
                    format!(
                        "同一输出 {} 的定义冲突：{} [{}] = {} ({})；{} [{}] = {} ({})",
                        left.claim,
                        left.id,
                        left.source_ref,
                        left.expr,
                        left.unit,
                        right.id,
                        right.source_ref,
                        right.expr,
                        right.unit
                    ),
                );
            }
        }
    }
    for rule in &formulas {
        if let Err(e) = crate::calculation::period_contract(rule) {
            push("PERIOD_CONTRACT_INVALID", rule, e.to_string());
        }
        if let Err(e) = crate::calculation::scope_contract(rule) {
            push("SCOPE_CONTRACT_INVALID", rule, e.to_string());
        }
        match crate::calculation::input_sources::contracts(rule) {
            Err(e) => push("INPUT_SOURCE_INVALID", rule, e.to_string()),
            Ok(sources) => {
                for (variable, source) in sources {
                    let knowledge = package
                        .knowledge
                        .iter()
                        .find(|k| k.id == source.knowledge_id());
                    let result = knowledge
                        .ok_or_else(|| anyhow::anyhow!("参数知识 {} 不存在", source.knowledge_id()))
                        .and_then(|k| {
                            crate::calculation::input_sources::verify_knowledge(
                                &source,
                                rule.params
                                    .get("inputUnits")
                                    .and_then(|u| u.get(&variable))
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                                &k.text,
                                &k.kind,
                            )
                        });
                    if let Err(e) = result {
                        push("INPUT_SOURCE_INVALID", rule, format!("{variable}：{e}"));
                    }
                }
            }
        }
        if check_units {
            let units = rule.params.get("inputUnits").and_then(Value::as_object);
            if units.is_none_or(|u| u.len() != rule.inputs.len()) {
                push(
                    "INPUT_UNITS_INCOMPLETE",
                    rule,
                    "公式必须逐变量声明 inputUnits".into(),
                );
            }
            for (variable, input) in &rule.inputs {
                if let Some(metric) = package.metrics.get(&input.metric) {
                    if units.and_then(|u| u.get(variable)).and_then(Value::as_str)
                        != Some(metric.unit.as_str())
                    {
                        push(
                            "INPUT_UNIT_CONFLICT",
                            rule,
                            format!("输入 {variable} 的单位与 {} 不一致", metric.id),
                        );
                    }
                }
            }
            if package
                .metrics
                .get(&rule.claim)
                .is_some_and(|m| m.unit != rule.unit)
            {
                push(
                    "OUTPUT_UNIT_CONFLICT",
                    rule,
                    "输出单位与指标声明不一致".into(),
                );
            }
        }
    }
    // Track the current DFS path, not a global visited flag: diamonds are valid.
    let graph: BTreeMap<&str, BTreeSet<&str>> =
        formulas.iter().fold(BTreeMap::new(), |mut g, r| {
            g.entry(r.claim.as_str())
                .or_default()
                .extend(r.inputs.values().map(|i| i.metric.as_str()));
            g
        });
    fn cycle<'a>(
        metric: &'a str,
        graph: &BTreeMap<&'a str, BTreeSet<&'a str>>,
        path: &mut BTreeSet<&'a str>,
        done: &mut BTreeSet<&'a str>,
    ) -> bool {
        if path.contains(metric) {
            return true;
        }
        if done.contains(metric) {
            return false;
        }
        path.insert(metric);
        let found = graph
            .get(metric)
            .is_some_and(|inputs| inputs.iter().any(|i| cycle(i, graph, path, done)));
        path.remove(metric);
        done.insert(metric);
        found
    }
    let mut done = BTreeSet::new();
    for rule in &formulas {
        if cycle(&rule.claim, &graph, &mut BTreeSet::new(), &mut done) {
            push(
                "FORMULA_DEPENDENCY_CYCLE",
                rule,
                format!("指标 {} 的计算依赖成环，不能冻结", rule.claim),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn formula(id: &str, output: &str, inputs: &[&str]) -> RuleDef {
        serde_json::from_value(json!({"id":id,"check":"formula","claim":output,"expr":"A","unit":"cny","inputs":inputs.iter().enumerate().map(|(n,m)|(format!("V{n}"),json!({"metric":m}))).collect::<BTreeMap<_,_>>(),"params":{"inputUnits":inputs.iter().enumerate().map(|(n,_)|(format!("V{n}"),"cny")).collect::<BTreeMap<_,_>>()}})).unwrap()
    }
    #[test]
    fn different_input_scopes_cannot_overwrite_the_same_metric() {
        let mut p = ComposedPackage::default();
        p.rules = vec![formula("complete", "ebitda", &["complete_da"]),
            formula("four_only", "ebitda", &["four_da"])];
        assert!(lint(&p, true).iter().any(|i| i.code == "FORMULA_DEFINITION_CONFLICT"));
        p.rules[1].claim = "ebitda.disclosed_four".into();
        assert!(!lint(&p, true).iter().any(|i| i.code == "FORMULA_DEFINITION_CONFLICT"));
    }
    #[test]
    fn parameter_sources_reject_cached_company_facts_and_broken_source_contracts() {
        let mut p = ComposedPackage::default();
        let mut r = formula("limit", "limit", &["industry_parameter"]);
        r.params.insert("inputUnits".into(), json!({"V0":"ratio"}));
        r.params.insert("inputSources".into(),json!({"V0":{"kind":"knowledge_parameter","purpose":"theoretical",
            "knowledgeId":"reference","choices":{"manufacturing":{"label":"制造业","value":0.2,"quote":"行业标准 0.2"}}}}));
        p.rules.push(r);
        p.knowledge.push(
            serde_json::from_value(json!({"id":"reference","kind":"rule","text":"行业标准 0.2"}))
                .unwrap(),
        );
        assert!(lint(&p, true).is_empty());
        let good = p.clone();
        p.knowledge[0].kind = "snapshot".into();
        assert!(lint(&p, true)
            .iter()
            .any(|i| i.code == "INPUT_SOURCE_INVALID"));
        p = good.clone();
        p.rules[0].params.get_mut("inputSources").unwrap()["V0"]["choices"]["manufacturing"]
            ["value"] = json!(0.9);
        assert!(lint(&p, true)
            .iter()
            .any(|i| i.code == "INPUT_SOURCE_INVALID"));
        p = good.clone();
        p.rules[0].params.get_mut("inputSources").unwrap()["V0"]["purpose"] =
            json!("bank_approved");
        assert!(lint(&p, true)
            .iter()
            .any(|i| i.code == "INPUT_SOURCE_INVALID"));
        p = good;
        p.knowledge.clear();
        assert!(lint(&p, true)
            .iter()
            .any(|i| i.code == "INPUT_SOURCE_INVALID"));
    }

    #[test]
    fn dependency_diamond_is_valid_but_cycle_and_unit_conflicts_are_rejected() {
        let mut p = ComposedPackage::default();
        p.rules = vec![
            formula("a", "a", &["b", "c"]),
            formula("b", "b", &["d"]),
            formula("c", "c", &["d"]),
        ];
        assert!(lint(&p, true).is_empty());
        p.rules.push(formula("d", "d", &["a"]));
        assert!(lint(&p, true)
            .iter()
            .any(|i| i.code == "FORMULA_DEPENDENCY_CYCLE"));
        p.rules.pop();
        p.metrics.insert(
            "d".into(),
            serde_json::from_value(json!({"id":"d","unit":"ratio"})).unwrap(),
        );
        assert!(lint(&p, true)
            .iter()
            .any(|i| i.code == "INPUT_UNIT_CONFLICT"));
        p.rules[0].params.insert(
            "periodContract".into(),
            json!({"version":2,"inputs":{"V0":"current"}}),
        );
        assert!(lint(&p, true)
            .iter()
            .any(|i| i.code == "PERIOD_CONTRACT_INVALID"));
    }
}
