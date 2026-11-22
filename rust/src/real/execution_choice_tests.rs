// Additive phase-two checks. Reuse isolated fixtures without touching live tasks.

#[test]
fn execution_choice_reason_round_trips_without_invalidating_completed_work() {
    let (state, id) = setup("credit-build-validation", "task_choice_reason");
    main_execution(&state, &id);
    let mut node = json!({"nodeId":"own","title":"整理输入材料","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"主 Agent 已有材料读取工具，范围明确"});
    tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap();
    let original = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "own")
        .unwrap()
        .unwrap();
    assert_eq!(
        original.basis["decisionReason"],
        "主 Agent 已有材料读取工具，范围明确"
    );
    assert_eq!(original.basis["assignment"]["ownerBasis"], "no-specialist");
    let delivered = seed_legacy_self_result(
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
    let mut node = json!({"nodeId":"own","title":"简单整理","assignee":"main","ownerBasis":"no-specialist","decisionReason":"简单整理不属专业分析"});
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

    // Main is allowed to execute only when independent review is not required,
    // and only with an explicit takeover record naming the skipped specialist.
    effective.build_report.as_mut().unwrap().retained_modules[0]
        .roles
        .push("main".into());
    let error = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    assert!(
        error.to_string().contains("必须显式给出分工记录"),
        "{error}"
    );
    node["ownerBasis"] = json!("no-specialist");
    let error = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    assert!(
        error.to_string().contains("ownerBasis 不能写 no-specialist"),
        "{error}"
    );
    node["ownerBasis"] = json!("takeover");
    let error = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    assert!(
        error.to_string().contains("必须附带 takeover 记录"),
        "{error}"
    );
    // A takeover needs a prior owner with real evidence; free text is not enough.
    let prior = format!("exec_priority_{}", uuid::Uuid::new_v4().simple());
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                 VALUES (?,?,'sess_main','financial-analyst','FAILED','STOPPED','PRESENT',1,'[]',?,?)",
                params![prior, id.task_id, now(), now()],
            )?;
            Ok(())
        })
        .unwrap();
    node["takeover"] = json!({
        "previousOwner":"financial-analyst",
        "reason":"failed",
        "attempts":"af.recover_execution 重派 1 次仍失败",
        "fromExecutionId": prior
    });
    let error = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("必须把 financial-analyst 列入 candidateRoles"),
        "{error}"
    );
    node["candidateRoles"] = json!([{
        "role":"financial-analyst",
        "fit":"fit",
        "note":"本次为契约回归，固定主 Agent 执行"
    }]);
    let self_spec = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap();
    assert_eq!(self_spec.mode, "self");
    assert_eq!(self_spec.basis["assignment"]["ownerBasis"], "takeover");
    effective.build_report.as_mut().unwrap().retained_modules[0].requires_independent_review = true;
    let error = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    assert!(error.to_string().contains("独立复核"), "{error}");

    node["assignee"] = json!("financial-analyst");
    node["decisionReason"] = json!("财务核验可独立交付，主 Agent 负责独立验收");
    // A takeover record contradicts a delegated assignment and is rejected.
    let contradictory = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap_err();
    let message = contradictory.to_string();
    assert!(
        message.contains("takeover 只适用于主 Agent 自做")
            || message.contains("ownerBasis 应为 specialist"),
        "{message}"
    );
    node.as_object_mut().unwrap().remove("ownerBasis");
    node.as_object_mut().unwrap().remove("candidateRoles");
    node.as_object_mut().unwrap().remove("takeover");
    let delegated = crate::task_contract::build_spec(&effective, &id.task_id, &node, 1).unwrap();
    assert_eq!(delegated.mode, "delegate");
    assert_eq!(delegated.basis["assignment"]["ownerBasis"], "specialist");
    assert_eq!(delegated.basis["requiresIndependentReview"], true);
    assert!(crate::task_contract::delegation_brief(&delegated)
        .contains(node["decisionReason"].as_str().unwrap()));
    assert_ne!(self_spec.standard_digest, delegated.standard_digest);
}
