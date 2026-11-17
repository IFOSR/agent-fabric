// Additive phase-two checks. Reuse isolated fixtures without touching live tasks.

#[test]
fn execution_choice_reason_round_trips_without_invalidating_completed_work() {
    let (state, id) = setup("credit-build-validation", "task_choice_reason");
    main_execution(&state, &id);
    let mut node = json!({"nodeId":"own","title":"整理输入材料","assignee":"main","deps":[]});
    tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap();
    let original = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "own")
        .unwrap()
        .unwrap();
    assert!(original.basis.get("decisionReason").is_none());
    let delivered = tool_deliver_self(
        &state,
        &id,
        &json!({
            "nodeId":"own","summary":"已核对材料目录与输入范围，无需专业分工"
        }),
    )
    .unwrap();
    assert_eq!(delivered["status"], "VERIFIED");

    node["decisionReason"] = json!("  主 Agent 已有材料读取工具，范围明确且拆分收益小  ");
    let planned = tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap();
    let reason = "主 Agent 已有材料读取工具，范围明确且拆分收益小";
    assert_eq!(planned["contracts"][0]["decisionReason"], reason);
    let updated = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "own")
        .unwrap()
        .unwrap();
    assert_eq!(updated.basis["decisionReason"], reason);
    assert_eq!(updated.standard_digest, original.standard_digest);
    assert_eq!(updated.contract_id, original.contract_id);
    assert!(
        valid_result_for_node(&state.db.read_conn(), &id.task_id, "own")
            .unwrap()
            .is_some()
    );
    let snapshot =
        crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert_eq!(snapshot["plan"]["nodes"][0]["status"], "DONE");
    assert_eq!(
        snapshot["plan"]["nodes"][0]["spec"]["basis"]["decisionReason"],
        reason
    );

    // Explanation changes are harmless; real input changes are not.
    node["inputs"] = json!({"entity":"另一主体"});
    tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
    let changed = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "own")
        .unwrap()
        .unwrap();
    assert_ne!(changed.contract_id, updated.contract_id);
    assert!(
        valid_result_for_node(&state.db.read_conn(), &id.task_id, "own")
            .unwrap()
            .is_none()
    );
}

#[test]
fn execution_choice_invalid_reason_does_not_replace_existing_plan() {
    let (state, id) = setup("credit-build-validation", "task_choice_invalid");
    let mut node = json!({"nodeId":"own","title":"简单整理","assignee":"main"});
    let first = tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap();
    for reason in [json!("  "), json!(null), json!(123), json!({"self":true})] {
        node["decisionReason"] = reason;
        let error = tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap_err();
        assert!(error.to_string().contains("decisionReason"), "{error}");
        assert_eq!(
            crate::task_contract::current_plan_version(&state.db.read_conn(), &id.task_id),
            first["version"].as_i64().unwrap()
        );
    }
}

#[test]
fn execution_choice_reason_cannot_override_frozen_role_or_independent_review() {
    let (state, id) = setup("credit-build-validation", "task_choice_constraints");
    let mut effective = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
    let mut node = json!({"nodeId":"liq","title":"流动性核验","moduleId":"liquidity",
        "assignee":"main","decisionReason":"委派失败，所以主 Agent 接管"});
    // Existing allowed-role restriction applies even if a persuasive reason is given.
    effective.build_report.as_mut().unwrap().retained_modules[0].roles =
        vec!["financial-analyst".into()];
    let error = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    assert!(error.to_string().contains("允许承担角色"), "{error}");

    // Main is allowed to execute only when independent review is not required.
    effective.build_report.as_mut().unwrap().retained_modules[0]
        .roles
        .push("main".into());
    let self_spec = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap();
    assert_eq!(self_spec.mode, "self");
    effective.build_report.as_mut().unwrap().retained_modules[0].requires_independent_review = true;
    let error = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    assert!(error.to_string().contains("独立复核"), "{error}");

    node["assignee"] = json!("financial-analyst");
    node["decisionReason"] = json!("财务核验可独立交付，主 Agent 负责独立验收");
    let delegated = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap();
    assert_eq!(delegated.mode, "delegate");
    assert_eq!(delegated.basis["requiresIndependentReview"], true);
    assert!(crate::task_contract::delegation_brief(&delegated)
        .contains(node["decisionReason"].as_str().unwrap()));
    assert_ne!(self_spec.standard_digest, delegated.standard_digest);
}
