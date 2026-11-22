#[test]
fn lightweight_verified_calculation_is_deliverable_and_revisions_invalidate() {
    let (state, id) = setup("credit-build-validation", "review_lightweight");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let fid = confirmed_metric(&state, &id.task_id, &id.execution_id, "light_fact", "light_ev", "financials.metrics.current_ratio.latest");
    let args = json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：财务角色未被该次核对请求采用","summary":"流动比率核验", "findingRefs":[fid], "content":{"body":"流动比率 1.21 倍"}, "verificationNote":"核对同主体期间口径和计算"});
    let first = seed_legacy_self_result(&state, &id, &args).unwrap();
    assert!(tool_deliver(&state, &id, &json!({"form":"answer","text":"流动比率 999 倍"})).is_err());
    let delivery = tool_deliver(&state, &id, &json!({"form":"calculation","resultIds":[first["resultId"]]})).unwrap();
    assert_eq!(delivery["status"], "DELIVERED");
    state.db.write(|tx| { revalidate_task_deliveries(&tx.tx, &id.task_id)?; Ok(()) }).unwrap();
    assert_eq!(deliverable_status(&state, delivery["deliverableId"].as_str().unwrap()), "DELIVERED");
    let revised = seed_legacy_self_result(&state, &id, &args).unwrap();
    assert_eq!(deliverable_status(&state, delivery["deliverableId"].as_str().unwrap()), "NEEDS_REVIEW");
    assert!(tool_deliver(&state, &id, &json!({"form":"calculation","resultIds":[first["resultId"]]})).is_err());
    let next = tool_deliver(&state, &id, &json!({"form":"calculation","resultIds":[revised["resultId"]]})).unwrap();
    assert_eq!(next["status"], "DELIVERED");
    assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], "DELIVERED");
    apply_requirement(&state, &id, "更改查询主体", &[]).unwrap();
    assert_eq!(deliverable_status(&state, next["deliverableId"].as_str().unwrap()), "NEEDS_REVIEW");
    assert!(tool_deliver(&state, &id, &json!({"form":"calculation","resultIds":[revised["resultId"]]})).is_err());
    assert_eq!(report_count(&state, &id.task_id), 0);
}

#[test]
fn lightweight_path_cannot_skip_numeric_checks_or_existing_plan() {
    let (state, id) = setup("credit-build-validation", "review_light_guard");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    assert!(seed_legacy_self_result(&state, &id, &json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：本次为直接核对，未涉及模块专业分析","summary":"核验", "content":{"data":{"value":999}}})).is_err());
    tool_plan(&state, &id, &json!({"nodes":[metric_node(&state, &id, "main")]})).unwrap();
    let error = seed_legacy_self_result(&state, &id, &json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：本次为直接核对，未涉及模块专业分析","summary":"绕过节点", "content":{"body":"已完成"}})).unwrap_err();
    assert!(error.to_string().contains("指定 nodeId"), "{error}");
}

#[test]
fn lightweight_material_revision_invalidates_direct_evidence() {
    let (state, id) = setup("credit-build-validation", "review_light_material");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let original = crate::materials::upload(&state.db, &state.blobs, &id.task_id, "user_test", "source.txt", Some("text/plain"), "原始资料".as_bytes(), Some("light-v1"), None, None).unwrap();
    let version = original["materialVersionId"].as_str().unwrap();
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES ('light_direct',?,?,'{}','原始资料','digest',?)", params![id.task_id,version,now()])?;
        Ok(())
    }).unwrap();
    let result = seed_legacy_self_result(&state, &id, &json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：本次为直接核对，未涉及模块专业分析","summary":"资料核验", "evidenceRefs":["light_direct"], "content":{"checks":["已核对来源"]}})).unwrap();
    let delivery = tool_deliver(&state, &id, &json!({"form":"material_check","resultIds":[result["resultId"]]})).unwrap();
    crate::materials::upload(&state.db, &state.blobs, &id.task_id, "user_test", "source.txt", Some("text/plain"), "修正资料".as_bytes(), Some("light-v2"), None, None).unwrap();
    assert_eq!(deliverable_status(&state, delivery["deliverableId"].as_str().unwrap()), "NEEDS_REVIEW");
    assert!(tool_deliver(&state, &id, &json!({"form":"material_check","resultIds":[result["resultId"]]})).is_err());
}

#[test]
fn content_claim_resolution_uses_this_results_references() {
    let (state, id) = setup("credit-build-validation", "review_light_claims");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let metric = "financials.metrics.current_ratio.latest";
    confirmed_metric_value(&state, &id.task_id, &id.execution_id, "wrong_old", "ev_old", metric, 9.99);
    let fid = confirmed_metric(&state, &id.task_id, &id.execution_id, "correct_new", "ev_new", metric);
    let result = seed_legacy_self_result(&state, &id, &json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：本次为直接核对，未涉及模块专业分析","summary":"修正后的指标", "findingRefs":[fid], "content":{"body":format!("流动比率 {{{{claim:{metric}}}}}")}})).unwrap();
    let (_, claims, content) = adopted_result(&state.db.read_conn(), &id.task_id, result["resultId"].as_str().unwrap()).unwrap();
    assert!(content["body"].as_str().unwrap().contains("1.21"));
    assert!(claims.iter().all(|claim| claim["value"] == 1.21));
}

#[test]
fn frozen_empty_claims_do_not_inherit_later_live_numbers() {
    let (state, id) = setup("credit-build-validation", "review_frozen_empty");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let fid = confirmed_metric(&state, &id.task_id, &id.execution_id, "empty_fact", "empty_ev", "financials.metrics.current_ratio.latest");
    state.db.write(|tx| { tx.tx.execute("UPDATE findings SET claims='[]' WHERE id=?", params![fid])?; Ok(()) }).unwrap();
    let result = seed_legacy_self_result(&state, &id, &json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：本次为直接核对，未涉及模块专业分析","summary":"定性来源核验", "findingRefs":[fid], "content":{"body":"仅记录来源边界"}})).unwrap();
    state.db.write(|tx| { tx.tx.execute("UPDATE findings SET claims=? WHERE id=?", params![json!([{"metric":"m","value":999}]).to_string(),fid])?; Ok(()) }).unwrap();
    let (_, claims, _) = adopted_result(&state.db.read_conn(), &id.task_id, result["resultId"].as_str().unwrap()).unwrap();
    assert!(claims.is_empty(), "frozen empty claims must stay empty");
    assert!(tool_deliver(&state, &id, &json!({"form":"calculation","resultIds":[result["resultId"]]})).is_err());
}

#[test]
fn structured_and_inline_claim_placeholders_resolve_without_publishing_unchecked_values() {
    let (state, id) = setup("credit-build-validation", "review_claim_objects");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let metric = "financials.metrics.current_ratio.latest";
    let fid = confirmed_metric(&state, &id.task_id, &id.execution_id, "object_fact", "object_ev", metric);
    let result = seed_legacy_self_result(&state, &id, &json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：本次为直接核对，未涉及模块专业分析","summary":"结构化核验", "findingRefs":[fid],
        "content":{"data":{"ratio":{"claim":metric}}}})).unwrap();
    let (_, _, content) = adopted_result(&state.db.read_conn(), &id.task_id, result["resultId"].as_str().unwrap()).unwrap();
    assert_eq!(content["data"]["ratio"], 1.21);
    let args = json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：内联声明核对","summary":"内联声明", "findings":[{"claims":[{"metric":"inline.metric","value":9.99,"unit":"times"}]}],
        "content":{"body":"核验值 {{claim:inline.metric}}","data":{"value":{"claim":"inline.metric"}}}});
    let resolved = resolve_content_claims(&state, &id.task_id, None, &args["content"], &args).unwrap();
    assert!(resolved["body"].as_str().unwrap().contains("9.99"));
    assert_eq!(resolved["data"]["value"], 9.99);
    assert!(seed_legacy_self_result(&state, &id, &args).is_err());
}

#[test]
fn no_result_delivery_cannot_bypass_factual_numeric_verification() {
    let (state, id) = setup("credit-build-validation", "review_direct_numeric");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    for args in [
        json!({"form":"answer","text":"流动比率为 999 倍"}),
        json!({"form":"material_check","checks":["检查发现流动比率为 999 倍"]}),
    ] {
        assert!(tool_deliver(&state, &id, &args).is_err(), "unverified numeric delivery: {args}");
    }
    assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], "ACTIVE");
    let answer = tool_deliver(&state, &id, &json!({"form":"answer","text":"流动比率是流动资产与流动负债的比值。"})).unwrap();
    assert_eq!(answer["status"], "DELIVERED");
}

#[test]
fn changed_requirement_can_replace_delivery_with_a_different_form() {
    let (state, id) = setup("credit-build-validation", "review_form_change");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let first = tool_deliver(&state, &id, &json!({"form":"answer","text":"流动比率是流动资产与流动负债的比值。"})).unwrap();
    apply_requirement(&state, &id, "改为只返回所需材料清单，不再需要概念解释", &[]).unwrap();
    assert_eq!(deliverable_status(&state, first["deliverableId"].as_str().unwrap()), "NEEDS_REVIEW");
    let next = tool_deliver(&state, &id, &json!({"form":"material_check","checks":["需要同主体、同期间的流动资产与流动负债"]})).unwrap();
    assert_eq!(next["status"], "DELIVERED");
    assert_eq!(deliverable_status(&state, first["deliverableId"].as_str().unwrap()), "SUPERSEDED");
    assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], "DELIVERED");
    let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert_eq!(snap["completion"]["state"], "DELIVERED");
}

#[test]
fn modular_runtime_prompt_and_recovery_do_not_require_legacy_report_writes() {
    let (state, id) = setup("credit-build-validation", "review_runtime_prompt");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let prompt = build_system_prompt(&state, &id.task_id, &id.execution_id).unwrap();
    assert!(prompt.contains("af_deliver 的 answer"));
    assert!(!prompt.contains("长报告用 af_report_render(stage=true)"));
    assert!(!prompt.contains("公开年报和公开数据要主动检索"));
    let checkpoint = checkpoint_snapshot(&state, &id.task_id, &id.execution_id).unwrap();
    let recovery = render_checkpoint(&checkpoint, 12000);
    assert!(recovery.contains("af_deliver 按目标交付"));
    assert!(!recovery.contains("长报告用 stage=true"));
}

#[test]
fn context_index_and_detail_expose_verified_frozen_content_for_review_and_reuse() {
    let (state, id) = setup("credit-build-validation", "review_context_self");
    force_legacy_delivery(&state, &id.task_id);
    main_execution(&state, &id);
    let body = "已核对材料范围，缺失信息不推定。";
    let result = seed_legacy_self_result(&state, &id, &json!({"ownerBasis":"no-specialist","decisionReason":"测试夹具：本次为直接核对，未涉及模块专业分析","summary":"核验完成","content":{"body":body}})).unwrap();
    let index = tool_context_read(&state, &id, &json!({"section":"results"})).unwrap();
    assert_eq!(index["counts"]["results"], 1);
    assert_eq!(index["resultsPage"]["total"], 1);
    assert_eq!(index["results"][0]["id"], result["resultId"]);
    assert_eq!(index["results"][0]["deliveryMode"], "SELF");
    let detail = tool_context_read(&state, &id, &json!({"resultId":result["resultId"]})).unwrap();
    assert_eq!(detail["result"]["content"]["body"], body);
    assert!(detail["result"]["frozen"].is_object());
    assert_eq!(detail["result"]["version"], 1);
}

#[test]
fn frozen_template_must_be_satisfied_by_its_own_rendered_module() {
    let (state, id) = setup("food-cold-chain", "review_template_scope");
    main_execution(&state, &id);
    establish_delegated_plan(
        &state,
        &id,
        json!([{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]}]),
    );
    tool_plan(&state, &id, &json!({"nodes":[{
        "nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"main","deps":[],
        "ownerBasis":"takeover","decisionReason":"机制回归用例固定由主 Agent 执行",
        "candidateRoles":[{"role":"domain-reviewer","fit":"fit","note":"回归用例固定由主 Agent 执行以覆盖模板校验"}],
        "takeover": takeover_from_failed(&state, &id, "domain-reviewer", "assessment")
    }]})).unwrap();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let section = effective.delivery.sections.iter().find(|section| section.key == "assessment").unwrap();
    let mut complete = section
        .required_headings
        .iter()
        .map(|heading| format!("## {heading}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    for (heading, columns) in &section.required_tables {
        complete.push_str(&format!("\n\n## {}\n\n| {} |\n| {} |\n| {} |\n",
            heading, columns.join(" | "), vec!["---"; columns.len()].join(" | "), vec!["已核对"; columns.len()].join(" | ")));
    }
    let adopted = vec![json!({"nodeId":"assessment"}), json!({"nodeId":"unrelated"})];
    let misplaced = vec![json!({"body":"本模块缺少模板要求"}), json!({"body":complete})];
    assert!(verify_document_template(&state, &id.task_id, &effective, &adopted, &misplaced).is_err(),
        "unrelated module must not fulfill assessment's template");
    let hidden = vec![json!({"data":{"notRendered":complete}}), json!({})];
    assert!(verify_document_template(&state, &id.task_id, &effective, &adopted, &hidden).is_err(),
        "non-rendered data must not fulfill a document template");
    let correct = vec![json!({"body":complete}), json!({})];
    verify_document_template(&state, &id.task_id, &effective, &adopted, &correct).unwrap();
}
