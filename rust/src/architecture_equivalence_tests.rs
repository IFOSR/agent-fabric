//! Fixed outputs captured before the domain adapter extraction. No live data/model.
use crate::scenario::schema::{EditableScenario, EffectiveScenario};
use serde_json::{json, Value};

pub(crate) fn snapshot(name: &str, actual: Value) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/architecture")
        .join(format!("{name}.json"));
    if std::env::var("AF_CAPTURE_COMPAT").as_deref() == Ok("1") {
        std::fs::write(&path, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
    }
    let expected: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(actual, expected, "business output changed: {name}");
}

#[test]
fn frozen_decisions_assurance_and_reader_output() {
    let mut e = EffectiveScenario::default();
    e.delivery.decision_policy = Some(serde_json::from_value(json!({"knowledgeRef":"policy", "gates":[
        {"id":"interest","metric":"financials.interest_coverage","unit":"times","minimum":1.5,"exclusive":false,"years":2}
    ]})).unwrap());
    e.delivery.obligations = vec![serde_json::from_value(json!({"id":"coverage","title":"偿债比率","section":"financial","owner":"financial","sourceRef":"test original","metrics":["financials.interest_coverage"],"minPeriods":2,"decisionCritical":true,"dimension":"财务健康度"})).unwrap()];
    let mut outputs = Vec::new();
    for values in [[-2.8425, -3.0302], [1.5, 1.5], [2.0, 3.0]] {
        let claims: Vec<_> = values.iter().enumerate().map(|(i,v)| json!({"metric":"financials.interest_coverage","value":v,"unit":"times","entity":"company","period":(2024+i).to_string(),"scope":"consolidated","evidenceId":"ev"})).collect();
        let findings = vec![
            json!({"id":"f","state":"CONFIRMED","claims":claims,"evidence_refs":["ev"],"citations":["policy"]}),
        ];
        let sections = vec![
            json!({"key":"financial","findingIds":["f"],"decisionContext":{"entity":"company","period":"2025","scope":"合并"},"body":"{{claim:financials.interest_coverage@2024}} {{claim:financials.interest_coverage@2025}}","assessments":[{"obligationId":"coverage","status":"supported","analysis":"变化已核对","creditImpact":"需考察债务到期","nextAction":"核实现金预算","findingIds":["f"]}]}),
        ];
        for mode in ["normal", "missing", "conflicting", "wrong_scope"] {
            let mut f = findings.clone();
            match mode {
                "missing" => {
                    f[0]["claims"].as_array_mut().unwrap().pop();
                }
                "conflicting" => {
                    let mut c = f[0]["claims"][0].clone();
                    c["value"] = json!(99);
                    f[0]["claims"].as_array_mut().unwrap().push(c);
                }
                "wrong_scope" => f[0]["claims"][0]["scope"] = json!("parent"),
                _ => (),
            }
            let decision = crate::decision::resolve(&e, &f, &sections);
            let assurance = crate::assurance::assess(&e, &f, &sections, true);
            outputs.push(json!({"mode":mode,"decision":decision,"decisionMarkdown":crate::decision::markdown(&decision),"assurance":assurance,"markdown":crate::assurance::markdown(&assurance),"overview":crate::assurance::overview(&assurance),"policy":crate::assurance::policy_markdown(&assurance)}));
        }
    }
    snapshot("decisions-and-assurance", json!(outputs));
}

#[test]
fn frozen_number_display_and_conflict_options() {
    let numbers: Vec<_> = [
        ("financials.cashflow.operating_net","cny",-4724978931.84),
        ("financials.asset_liability_ratio.latest","ratio",0.6443),
        ("financials.interest_coverage","times",-3.0302),
        ("sensitivity.assumptions.margin_change","ratio",-0.05),
        ("sensitivity.assumptions.price_change","ratio",-0.05),
        ("financials.metrics.inventory_turnover.latest","times",4.99),
        ("score.total","point",75.0),("coldchain.temperature.max","celsius",8.0),
    ].iter().map(|(m,u,v)| {let c=json!({"metric":m,"unit":u,"value":v}); json!({"claim":c,"display":crate::report::display_number(&c),"text":crate::report::value_text(&c)})}).collect();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let (_, package) = crate::domain::load_and_compose(
        &root.join("scenarios/bank-credit-research"),
        &["photovoltaic-credit".into()],
    )
    .unwrap();
    let mut e = EditableScenario::default();
    e.knowledge = package
        .knowledge
        .iter()
        .map(|k| serde_json::from_value(serde_json::to_value(k).unwrap()).unwrap())
        .collect();
    let issue=serde_json::from_value(json!({"id":"admission","message":"口径冲突","sources":[],"assetRefs":["K-ADM-02","K-PV-REF-ADMISSION"],"modules":[],"status":"open"})).unwrap();
    snapshot(
        "numbers-and-options",
        json!({"numbers":numbers,"options":crate::scenario::decisions::options(&e,&issue)}),
    );
}

#[test]
fn frozen_complete_report_assembly() {
    let contract: Vec<crate::scenario::schema::DeliverySectionDef> =
        serde_json::from_value(json!([
            {"key":"subject","title":"客户概要"},{"key":"industry","title":"行业分析"}
        ]))
        .unwrap();
    let mut outputs = Vec::new();
    for boundary in [
        "decision_complete",
        "research_only",
        "human_review_required",
    ] {
        let assurance = json!({"obligationCount":1,"decisionBoundary":boundary,"rows":[
            {"title":" 条款一 ","ownerName":" 专业 Agent ","dimension":"合规准入","status":" supported ","policyPending":false,"assessment":{"analysis":" 原件已核对 ","creditImpact":" 无额外影响 ","nextAction":" 等待复核 ","conclusion":" meets "}}
        ],"decision":{"status":"declined","tests":[{"gate":"interest","period":"2025","metric":"financials.interest_coverage","value":-3.0302,"unit":"times","minimum":1.5,"status":"failed"}]}});
        let markdown="研究初稿 · 样例\n\n## 阅读说明\n本文区分已核实事实、分析判断与适用边界。\n\n## 客户概要\n\n内容\n\n## 行业分析\n\n行业正文\n".to_string();
        let complete = boundary == "decision_complete";
        outputs.push(
            crate::domain::adapter::active()
                .decorate_report(markdown, &assurance, &contract, complete),
        );
    }
    snapshot("complete-report-assembly", json!(outputs));
}
