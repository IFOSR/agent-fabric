// Regression for the observed financial task: prose ranges and equivalent
// scope labels must reach a reviewer, without an automatic acceptance.
#[test]
fn semantic_review_accepts_equivalent_three_year_inputs_after_main_review() {
    let (state, id) = setup("credit-build-validation", "semantic_years");
    let mut node = metric_node(&state, &id, "financial-analyst");
    node["inputs"] = json!({"entity":"测试主体", "period":"2023-2025（2025年度为评价基期）", "scope":"合并报表口径"});
    node["standards"] = json!([{"id":"TEST-THREE", "requirement":"三年合并流动比率及趋势解释", "metrics":["financials.metrics.current_ratio.latest"], "minPeriods":3}]);
    tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "liq");
    child_execution(&state, &id.task_id, "child", "financial-analyst", "liq", &digest);
    let child = ExecIdentity { execution_id:"child".into(), role:"financial-analyst".into(), ..id.clone() };
    let mut refs = Vec::new();
    for year in ["2023", "2024", "2025"] {
        let fid = confirmed_metric(&state, &id.task_id, "child", &format!("f_{year}"), &format!("e_{year}"), "financials.metrics.current_ratio.latest");
        state.db.write(|tx| {
            tx.tx.execute("UPDATE findings SET claims=json_set(claims,'$[0].period',?) WHERE id=?", params![year, fid])?;
            Ok(())
        }).unwrap();
        refs.push(fid);
    }
    let submitted = tool_submit_result(&state, &child, &json!({
        "summary":"已核对连续三年合并数据", "findingRefs":refs,
        "content":{"body":"三个年度流动比率均为1.21倍，期间内保持稳定。"},
        "standardResponses":[
            {"standardId":"STD-LIQUIDITY","status":"met","location":"分析正文","quote":"流动性水平未发生变化"},
            {"standardId":"TEST-THREE","status":"met","location":"分析正文","quote":"合并口径连续三个年度保持平稳"}
        ]
    })).unwrap();
    assert_eq!(submitted["status"], "SUBMITTED");
    let material = submitted["semanticReview"].as_array().unwrap();
    let trend = material.iter().find(|m| m["standardId"] == "TEST-THREE").unwrap();
    assert_eq!(trend["minPeriods"], 3);
    assert_eq!(trend["metricEvidence"][0]["claims"].as_array().unwrap().len(), 3);
    assert_eq!(trend["responseQuoteFoundLiterally"], false);
    let result = submitted["resultId"].as_str().unwrap();
    let pending: String = state.db.read(|c| c.query_row("SELECT review_state FROM execution_results WHERE id=?", params![result], |r| r.get(0))).unwrap();
    assert_eq!(pending, "PENDING");
    assert!(tool_review_result(&state, &id, &json!({"resultId":result,"decision":"accept"})).is_err());
    tool_review_result(&state, &id, &json!({"resultId":result,"decision":"accept","standardReviews":[
        {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"核对冻结的三个年度数值、单位及来源，正文正确解释流动性；回应是释义。"},
        {"standardId":"TEST-THREE","verdict":"pass","basis":"2023、2024、2025逐年覆盖要求；证据均为同一主体合并数据，合并与合并报表口径在本材料中等价，三年比率相同支持平稳结论。"}
    ]})).unwrap();
}

#[test]
fn semantic_review_records_real_scope_mismatch_and_returns_to_author() {
    let (state, id) = setup("credit-build-validation", "semantic_mismatch");
    let mut node = metric_node(&state, &id, "financial-analyst");
    node["inputs"] = json!({"entity":"另一企业", "period":"2025", "scope":"母公司"});
    tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "liq");
    child_execution(&state, &id.task_id, "child", "financial-analyst", "liq", &digest);
    let child = ExecIdentity { execution_id:"child".into(), role:"financial-analyst".into(), ..id.clone() };
    let fid = confirmed_metric(&state, &id.task_id, "child", "f", "e", "financials.metrics.current_ratio.latest");
    let submitted = tool_submit_result(&state, &child, &json!({
        "summary":"已完成流动性分析", "findingRefs":[fid], "content":{"body":"流动比率1.21倍。"},
        "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]
    })).unwrap();
    let material = &submitted["semanticReview"][0];
    assert_eq!(material["expectedInputs"]["entity"], "另一企业");
    assert_eq!(material["metricEvidence"][0]["claims"][0]["entity"], "测试主体");
    let reviewed = tool_review_result(&state, &id, &json!({"resultId":submitted["resultId"],"decision":"rework","reworkItems":[{
        "standardId":"STD-LIQUIDITY", "location":"分析正文及引用f", "issue":"数据属于测试主体2024年合并口径，不属于要求的另一企业2025年母公司口径，不能视作同义表达", "expectedChange":"由原财务角色补充目标企业、目标年度的母公司报表后重提"
    }]})).unwrap();
    assert_eq!(reviewed["status"], "REWORK");
}

#[test]
fn incomplete_work_can_reach_main_without_user_scope_authorization() {
    let (state, id) = setup("credit-build-validation", "semantic_unmet");
    tool_plan(&state, &id, &json!({"nodes":[metric_node(&state,&id,"financial-analyst")]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "liq");
    child_execution(&state, &id.task_id, "child", "financial-analyst", "liq", &digest);
    let child = ExecIdentity { execution_id:"child".into(), role:"financial-analyst".into(), ..id.clone() };
    let submitted = tool_submit_result(&state, &child, &json!({"summary":"缺少流动负债原值，不能复算", "content":{"body":"已检查现有报表，需补充流动负债行；目前无法判断流动性。"},
        "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"not_met","note":"流动负债行缺失，需原作者补查，不能判断偿债覆盖。"}]})).unwrap();
    assert_eq!(submitted["status"], "SUBMITTED");
    assert_eq!(submitted["semanticReview"][0]["response"]["status"], "not_met");
    let state_value: String = state.db.read(|c| c.query_row("SELECT status FROM executions WHERE id='child'", [], |r| r.get(0))).unwrap();
    assert_eq!(state_value, "SUBMITTED");
    assert!(tool_review_result(&state, &id, &json!({"resultId":submitted["resultId"],"decision":"accept", "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"fail","basis":"缺少必要原值"}]})).is_err());
}

#[test]
fn semantic_reviewed_document_keeps_equivalent_headings_and_formatting() {
    let (state, id) = setup("credit-build-validation", "semantic_document");
    main_execution(&state, &id);
    tool_plan(&state, &id, &json!({"nodes":[metric_node(&state,&id,"financial-analyst")]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "liq");
    child_execution(&state, &id.task_id, "child", "financial-analyst", "liq", &digest);
    let child = ExecIdentity { execution_id:"child".into(), role:"financial-analyst".into(), ..id.clone() };
    let fid = confirmed_metric(&state, &id.task_id, "child", "f_doc", "e_doc", "financials.metrics.current_ratio.latest");
    let submitted = tool_submit_result(&state, &child, &json!({
        "summary":"同口径资金覆盖能力核验", "findingRefs":[fid],
        "content":{"body":"## 短期偿债覆盖分析\n\n| 指标说明 | 计算所得 |\n|---|---|\n| 流动资产对流动负债的覆盖倍数 | 1.2100倍 |\n\n以合并财务数据复核，流动资产能够覆盖流动负债；该指标不等于完整授信结论。"},
        "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"短期偿债覆盖分析","findingRefs":[fid]}]
    })).unwrap();
    let stored: String = state.db.read(|c| c.query_row("SELECT frozen FROM execution_results WHERE id=?", params![submitted["resultId"].as_str().unwrap()], |r| r.get(0))).unwrap();
    let frozen: Value = serde_json::from_str(&stored).unwrap();
    assert!(frozen["candidate"]["presentationRequirements"].is_object());
    tool_review_result(&state, &id, &json!({"resultId":submitted["resultId"],"decision":"accept","standardReviews":[{
        "standardId":"STD-LIQUIDITY","verdict":"pass","basis":"正文与表格包含所需流动比率及解释，引用的1.21与展示的1.2100数值相同；标题和列名表达等价，核对原值、单位、合并范围和期间后无矛盾。"
    }]})).unwrap();
    let delivered = tool_deliver(&state, &id, &json!({"form":"document","title":"流动性分析", "resultIds":[submitted["resultId"]],
        "sections":[{"title":"资金覆盖能力", "resultIds":[submitted["resultId"]]}]})).unwrap();
    assert!(!delivered["deliverableId"].as_str().unwrap().is_empty());
}
