// W5 delivery path, build coverage, assembly stage and finalization gates.

fn w5_food_content() -> String {
    "## 指标、证据与履约评价\n\n| 指标 | 主体 | 期间 | 范围 | 数值 | 单位 | 证据 | 规则判定 | 判断影响 |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n| 最高温度 | 委托方 | 本期 | 冷链运输 | 7 | ℃ | ev_food | 未超限 | 可继续验收 |\n\n缺少委托标准确认，需补充。".to_string()
}

fn w5_food_module(state: &AppState, id: &ExecIdentity) -> Value {
    w5_food_module_with_nodes(
        state,
        id,
        json!([{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]}]),
    )
}

fn w5_food_module_with_nodes(state: &AppState, id: &ExecIdentity, nodes: Value) -> Value {
    w5_food_module_with_nodes_and_content(state, id, nodes, json!({"body":w5_food_content()}))
}

fn w5_food_module_with_nodes_and_content(
    state: &AppState,
    id: &ExecIdentity,
    nodes: Value,
    content: Value,
) -> Value {
    let token = uuid::Uuid::new_v4().simple().to_string();
    let execution_id = format!("exec_w5_{token}");
    let finding_id = format!("f_w5_{token}");
    let evidence_id = format!("ev_w5_{token}");
    tool_plan(state, id, &json!({"nodes":nodes})).unwrap();
    let digest = node_standard(state, &id.task_id, "assessment");
    child_execution(
        state,
        &id.task_id,
        &execution_id,
        "domain-reviewer",
        "assessment",
        &digest,
    );
    let child = ExecIdentity {
        execution_id: execution_id.clone(),
        role: "domain-reviewer".into(),
        ..id.clone()
    };
    let finding = confirmed_metric(
        state,
        &id.task_id,
        &execution_id,
        &finding_id,
        &evidence_id,
        "coldchain.temperature.max",
    );
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE findings SET claims=? WHERE id=?",
                params![json!([{"metric":"coldchain.temperature.max","value":7,"unit":"celsius","entity":"委托方","period":"2026","scope":"冷链运输","evidenceId":evidence_id}]).to_string(), finding_id],
            )?;
            Ok(())
        })
        .unwrap();
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"完成冷链验收","content":content,
            "standardResponses":[{"standardId":"OB-FOOD-COLD-CHAIN","status":"met","location":"表格第 1 行","findingRefs":[finding]}]}),
    )
    .unwrap();
    tool_review_result(
        state,
        id,
        &json!({"resultId":submitted["resultId"],"decision":"accept","standardReviews":[
            {"standardId":"OB-FOOD-COLD-CHAIN","verdict":"pass","basis":"已核对记录、单位与规则判定"}
        ]}),
    )
    .unwrap();
    submitted
}

#[test]
fn build_task_cannot_use_legacy_report_path_before_planning() {
    let (state, id) = setup("credit-build-validation", "w5_flow_gate");
    let error = tool_report_render(&state, &id, &json!({"title":"旧报告","sections":[]}))
        .unwrap_err();
    assert!(
        error.to_string().contains("LEGACY_PATH_BLOCKED")
            || error.to_string().contains("模块化构建交付"),
        "{error}"
    );
}

#[test]
fn module_document_requires_every_build_module_even_if_plan_marks_internal() {
    let (state, id) = setup("credit-build-validation", "w5_coverage_gate");
    main_execution(&state, &id);
    let mut internal = own_node("extra", &[]);
    internal["deliveryRequired"] = json!(false);
    tool_plan(&state, &id, &json!({"nodes":[internal]})).unwrap();
    let result = seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"extra","summary":"内部步骤","content":{"body":"内部计算说明"}}),
    )
    .unwrap();
    let error = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","resultIds":[result["resultId"]]}),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("DELIVERY_MODULES_INCOMPLETE")
            || error.to_string().contains("构建必需模块")
            || error.to_string().contains("装配阶段"),
        "{error}"
    );
}

#[tokio::test]
async fn document_section_references_select_results_without_a_redundant_top_level_list() {
    let (state,id)=setup("food-cold-chain","section_result_adoption");
    main_execution(&state,&id);
    let module=w5_food_module(&state,&id);
    let sections=json!([{"title":"冷链评价","resultIds":[module["resultId"]]}]);
    assert!(tool_deliver(&state,&id,&json!({"form":"document","resultIds":[],"sections":sections})).is_err(),
        "an explicit empty adoption list must not be silently expanded");
    assert!(tool_deliver(&state,&id,&json!({"form":"document","sections":[{"title":"错误引用","resultIds":["missing_result"]}]})).is_err());
    let delivery=tool_deliver(&state,&id,&json!({"form":"document","title":"冷链评价","sections":sections})).unwrap();
    assert_eq!(delivery["status"],"READY");
    let row=get_json(&state.db.read_conn(),"SELECT result_refs FROM deliverables WHERE id=?",params![delivery["deliverableId"].as_str().unwrap()]).unwrap().unwrap();
    let refs:Value=serde_json::from_str(row["result_refs"].as_str().unwrap()).unwrap();
    assert_eq!(refs[0]["resultId"],module["resultId"]);
}

#[tokio::test]
async fn assembly_stage_blocks_new_business_tools_and_allows_final_export() {
    let (state, id) = setup("food-cold-chain", "w5_stage");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let stage = {
        let conn = state.db.read_conn();
        assembly_stage(&conn, &id.task_id).unwrap().unwrap()
    };
    assert_eq!(stage["status"], "active");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET allowed_tools='[\"af.calculate\",\"af.material_read\"]' WHERE id=?",
                params![id.execution_id],
            )?;
            Ok(())
        })
        .unwrap();
    let denied = handle_tool(
        &state,
        id.clone(),
        "af.calculate",
        json!({"metric":"coldchain.temperature.max"}),
        "w5_late_calc",
    )
    .await
    .unwrap_err();
    assert!(
        denied.message.contains("主 Agent"),
        "{}",
        denied.message
    );
    let material = handle_tool(
        &state,
        id.clone(),
        "af.material_read",
        json!({"artifactId":"any","start":0,"end":10}),
        "w5_late_material",
    )
    .await
    .unwrap_err();
    assert!(material.message.contains("组装阶段"), "{}", material.message);
    // A rejected attempt must not poison the stage; final document still works.
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    assert_eq!(doc["status"], "READY");
    let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert_eq!(snap["task"]["deliveryFlow"], "module");
    assert_eq!(snap["assembly"]["status"], "active");
    assert!(snap["completion"]["blockers"].is_array());
    let module_result = snap["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|result| result["id"] == module["resultId"])
        .unwrap();
    assert_eq!(module_result["moduleId"], "assessment");
    assert_eq!(module_result["historicalReviewMissing"], false);
}

#[tokio::test]
async fn module_confirmation_and_archive_bind_the_current_delivery_version() {
    let (state, id) = setup("food-cold-chain", "w5_finalize");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap().to_string();
    crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id).unwrap();
    assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], "DELIVERED");
    let receipt = crate::runtime::report_confirmation_receipt(&state, &id.task_id).unwrap();
    assert_eq!(receipt["task"]["status"], "DELIVERED");
    assert_eq!(receipt["reportReview"]["versionId"], artifact_id);
    assert_eq!(receipt["reportReview"]["state"], "confirmed");
    assert!(receipt["cursor"].as_i64().unwrap() > 0);
    assert!(receipt.to_string().len() < 1024);
    assert!(receipt.get("audit").is_none());
    assert!(receipt.get("messages").is_none());

    let deliverable_id = doc["deliverableId"].as_str().unwrap();
    let archived = crate::runtime::archive_deliverable(
        &state,
        &id.task_id,
        deliverable_id,
        "user_test",
    )
    .unwrap();
    assert_eq!(archived["state"], "SUCCEEDED");
    assert_eq!(archived["artifactVersionId"], artifact_id);
    let again = crate::runtime::archive_deliverable(
        &state,
        &id.task_id,
        deliverable_id,
        "user_test",
    )
    .unwrap();
    assert_eq!(again["archiveId"], archived["archiveId"]);
    let archive_count: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM archives WHERE task_id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(archive_count, 1);
    // Idempotent confirmation must not append a second audit record.
    let confirm_audits: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='report.confirmed'",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id).unwrap();
    let confirm_audits_after: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='report.confirmed'",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(confirm_audits, confirm_audits_after);

    // Old archive path stays blocked for module tasks.
    let archive = tool_archive_report(
        &state,
        &id,
        &json!({"reportVersionId":artifact_id}),
    )
    .await
    .unwrap_err();
    assert!(
        archive.to_string().contains("LEGACY_PATH_BLOCKED")
            || archive.to_string().contains("模块化构建交付"),
        "{archive}"
    );

    // A module revision invalidates the old artifact for confirmation/download.
    w5_food_module(&state, &id);
    let error = crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id)
        .unwrap_err();
    assert!(
        error.to_string().contains("NEEDS_REVIEW")
            || error.to_string().contains("需要复核")
            || error.to_string().contains("当前状态")
            || error.to_string().contains("不是该交付的当前版本"),
        "{error}"
    );
    let stale_archive = crate::runtime::archive_deliverable(
        &state,
        &id.task_id,
        deliverable_id,
        "user_test",
    )
    .unwrap_err();
    assert!(
        stale_archive.to_string().contains("确认")
            || stale_archive.to_string().contains("复核")
            || stale_archive.to_string().contains("当前"),
        "{stale_archive}"
    );
    let download = verify_delivery_artifact(&state, &id.task_id, &artifact_id).unwrap_err();
    assert!(
        download.to_string().contains("当前版本")
            || download.to_string().contains("NEEDS_REVIEW")
            || download.to_string().contains("当前状态"),
        "{download}"
    );
}

#[test]
fn frozen_template_requires_structured_heading_and_rows_not_any_text() {
    let (state, id) = setup("food-cold-chain", "w5_template_structure");
    main_execution(&state, &id);
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]}]}),
    )
    .unwrap();
    let digest = node_standard(&state, &id.task_id, "assessment");
    child_execution(&state, &id.task_id, "exec_w5_bad", "domain-reviewer", "assessment", &digest);
    let child = ExecIdentity {
        execution_id: "exec_w5_bad".into(),
        role: "domain-reviewer".into(),
        ..id.clone()
    };
    let finding = confirmed_metric(
        &state,
        &id.task_id,
        "exec_w5_bad",
        "f_w5_bad",
        "ev_w5_bad",
        "coldchain.temperature.max",
    );
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE findings SET claims=? WHERE id='f_w5_bad'",
                params![json!([{"metric":"coldchain.temperature.max","value":7,"unit":"celsius","entity":"委托方","period":"2026","scope":"冷链运输","evidenceId":"ev_w5_bad"}]).to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"完成冷链验收","content":{"body":"最高温度 7 ℃，只有说明文字，没有冻结要求的标题和表格。"},
            "standardResponses":[{"standardId":"OB-FOOD-COLD-CHAIN","status":"met","location":"说明","findingRefs":[finding]}]}),
    )
    .unwrap();
    let reviewed = tool_review_result(&state, &id, &json!({
        "resultId":submitted["resultId"],"decision":"rework","reworkItems":[{
            "standardId":"OB-FOOD-COLD-CHAIN","location":"正文","issue":"缺少要求的指标、证据及履约评价表，不能从一句温度说明核对记录范围",
            "expectedChange":"由原作者补充可复核的表格和记录范围，不要求标题逐字相同"
        }]
    })).unwrap();
    assert_eq!(reviewed["status"], "REWORK");
    assert!(tool_deliver(&state,&id,&json!({"form":"document","title":"冷链验收报告","resultIds":[submitted["resultId"]]})).is_err());
}

#[test]
fn delivery_flow_source_distinguishes_no_build_from_missing_build() {
    let (state, _) = setup("credit-build-validation", "w5_flow_source");
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let (flow, source) = delivery_flow_for_effective(&state, &effective).unwrap();
    assert_eq!((flow.as_str(), source.as_str()), ("module", "frozen_build"));

    let mut missing = (*effective).clone();
    missing.build_report = None;
    let error = delivery_flow_for_effective(&state, &missing).unwrap_err();
    assert!(error.to_string().contains("BUILD_CONFIG_REQUIRED"), "{error}");

    let mut no_build = (*effective).clone();
    no_build.build_report = None;
    no_build.domain_packages.clear();
    let (flow, source) = delivery_flow_for_effective(&state, &no_build).unwrap();
    assert_eq!((flow.as_str(), source.as_str()), ("legacy", "explicit_no_build"));
}

#[test]
fn rework_exits_the_assembly_stage_and_reacceptance_reenters() {
    let (state, id) = setup("food-cold-chain", "w5_stage_rework");
    main_execution(&state, &id);
    let first = w5_food_module(&state, &id);
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "active"
        );
    }
    tool_review_result(
        &state,
        &id,
        &json!({"resultId":first["resultId"],"decision":"rework","feedback":"需补充记录",
            "reworkItems":[{"standardId":"OB-FOOD-COLD-CHAIN","location":"表格第 1 行","issue":"记录不完整","expectedChange":"补充原始记录并重新核验"}]}),
    )
    .unwrap();
    {
        let conn = state.db.read_conn();
        assert!(
            assembly_stage(&conn, &id.task_id).unwrap().is_none(),
            "rework must exit the active assembly stage"
        );
    }
    let second = w5_food_module(&state, &id);
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "active"
        );
    }
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[second["resultId"]]}),
    )
    .unwrap();
    assert_eq!(doc["status"], "READY");
}

#[test]
fn invalidated_assembly_or_replaced_evidence_blocks_old_report_confirmation_and_download() {
    let (state, id) = setup("food-cold-chain", "w5_stale_report");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap();
    invalidate_assembly_stage(&state, &id.task_id, "late_business_write").unwrap();
    let confirm = crate::runtime::confirm_report(&state, &id.task_id, "user_test", artifact_id)
        .unwrap_err();
    assert!(confirm.to_string().contains("ASSEMBLY_INVALIDATED") || confirm.to_string().contains("失效"), "{confirm}");
    let download = verify_delivery_artifact(&state, &id.task_id, artifact_id).unwrap_err();
    assert!(download.to_string().contains("ASSEMBLY_INVALIDATED") || download.to_string().contains("失效"), "{download}");

    // Re-enter with a fresh module result, then replace its evidence.
    let fresh = w5_food_module(&state, &id);
    let fresh_doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[fresh["resultId"]]}),
    )
    .unwrap();
    let fresh_artifact = fresh_doc["artifactVersionId"].as_str().unwrap();
    let evidence_used: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT id FROM evidence WHERE task_id=? AND id<>'ev_w5_food' ORDER BY created_at DESC LIMIT 1",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE evidence SET digest='sha256:replaced-w5' WHERE id=?",
                params![evidence_used],
            )?;
            Ok(())
        })
        .unwrap();
    let confirm = crate::runtime::confirm_report(&state, &id.task_id, "user_test", fresh_artifact)
        .unwrap_err();
    assert!(confirm.to_string().contains("证据") || confirm.to_string().contains("当前适用") || confirm.to_string().contains("需要复核"), "{confirm}");
    let download = verify_delivery_artifact(&state, &id.task_id, fresh_artifact).unwrap_err();
    assert!(download.to_string().contains("证据") || download.to_string().contains("当前适用") || download.to_string().contains("需要复核"), "{download}");
}

#[test]
fn document_only_build_cannot_complete_with_plain_answer_but_legacy_qa_still_can() {
    let (state, id) = setup("food-cold-chain", "w5_answer_gate");
    main_execution(&state, &id);
    let raw: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT effective_config FROM tasks WHERE id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    let mut effective: Value = serde_json::from_str(&raw).unwrap();
    effective["buildReport"]["retainedModules"][0]["outputs"] = json!(["document"]);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET effective_config=? WHERE id=?",
                params![effective.to_string(), id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let error = tool_deliver(
        &state,
        &id,
        &json!({"form":"answer","text":"信用报告已完成。"}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("DELIVERY_FORM_NOT_SUPPORTED"), "{error}");

    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET delivery_flow='legacy',delivery_flow_source='explicit_no_build' WHERE id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let answer = tool_deliver(
        &state,
        &id,
        &json!({"form":"answer","text":"这是真正问答任务的直接答复。"}),
    )
    .unwrap();
    assert_eq!(answer["status"], "DELIVERED");
}

#[test]
fn build_contract_allowing_answer_accepts_adopted_module_without_forcing_a_report() {
    let (state, id) = setup("food-cold-chain", "w5_answer_allowed");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let answer = tool_deliver(
        &state,
        &id,
        &json!({"form":"answer","resultIds":[module["resultId"]],"text":"最高温度 7 ℃，未超限；缺少委托标准确认，已在模块中列为缺口。"}),
    )
    .unwrap();
    assert_eq!(answer["status"], "DELIVERED");
    assert!(answer["artifactVersionId"].is_null());
}

#[test]
fn snapshot_does_not_assume_full_report_before_user_goal_is_planned() {
    let (state, id) = setup("credit-build-validation", "w5_unplanned");
    let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert!(!snap["completion"]["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|blocker| blocker["code"] == "MODULE_NOT_PLANNED"));
}

#[test]
fn confirmation_and_archive_recheck_the_assembly_stage_inside_the_write_transaction() {
    let (state, id) = setup("food-cold-chain", "w5_late_stage_invalidation");
    main_execution(&state, &id);
    let first = w5_food_module(&state, &id);
    let first_doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[first["resultId"]]}),
    )
    .unwrap();
    let first_artifact = first_doc["artifactVersionId"].as_str().unwrap();
    // Confirmation preflight passes, then a late business write invalidates the
    // stage before the final transaction commits. The transaction re-checks it.
    verify_delivery_artifact(&state, &id.task_id, first_artifact).unwrap();
    invalidate_assembly_stage(&state, &id.task_id, "late_business_write").unwrap();
    let in_tx_confirm = state
        .db
        .write(|tx| require_current_assembly(&tx.tx, &id.task_id))
        .unwrap_err();
    assert!(
        in_tx_confirm.to_string().contains("ASSEMBLY_INVALIDATED"),
        "{in_tx_confirm}"
    );
    let confirm = crate::runtime::confirm_report(&state, &id.task_id, "user_test", first_artifact)
        .unwrap_err();
    assert!(
        confirm.to_string().contains("ASSEMBLY_INVALIDATED") || confirm.to_string().contains("失效"),
        "{confirm}"
    );

    // A fresh delivery can be confirmed while the stage is active. Archive then
    // rechecks the same stage inside its own write transaction.
    let second = w5_food_module(&state, &id);
    let second_doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[second["resultId"]]}),
    )
    .unwrap();
    let second_artifact = second_doc["artifactVersionId"].as_str().unwrap();
    crate::runtime::confirm_report(&state, &id.task_id, "user_test", second_artifact).unwrap();
    verify_delivery_artifact(&state, &id.task_id, second_artifact).unwrap();
    invalidate_assembly_stage(&state, &id.task_id, "late_business_write").unwrap();
    let in_tx_archive = state
        .db
        .write(|tx| require_current_assembly(&tx.tx, &id.task_id))
        .unwrap_err();
    assert!(
        in_tx_archive.to_string().contains("ASSEMBLY_INVALIDATED"),
        "{in_tx_archive}"
    );
    let archive = crate::runtime::archive_deliverable(
        &state,
        &id.task_id,
        second_doc["deliverableId"].as_str().unwrap(),
        "user_test",
    )
    .unwrap_err();
    assert!(
        archive.to_string().contains("ASSEMBLY_INVALIDATED") || archive.to_string().contains("失效"),
        "{archive}"
    );
}

#[test]
fn planning_rejects_a_required_synthesis_node_without_a_deliverable_module() {
    let (state, id) = setup("food-cold-chain", "w5_pending_synthesis");
    main_execution(&state, &id);
    // Explicitly test the full-coverage gate: when a build declares `coverage: full`,
    // required nodes must bind to a retained module.
    let mut full = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
    full.build_report.as_mut().unwrap().plan.coverage = "full".into();
    state.db.write(|tx| {
        tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?", params![serde_json::to_string(&full)?, id.task_id])?;
        Ok(())
    }).unwrap();
    let error = tool_plan(
        &state,
        &id,
        &json!({"nodes":[
            {"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]},
            {"nodeId":"synthesis","title":"跨模块综合结论","assignee":"main","deps":["assessment"],"ownerBasis":"no-specialist","decisionReason":"综合结论由主 Agent 承担，专业模块已分别交付"}
        ]}),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("PLAN_NODE_WITHOUT_DELIVERY_MODULE"),
        "{error}"
    );
    let nodes: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM plan_nodes WHERE task_id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(nodes, 0, "planning must fail before persisting an undeliverable node");
}

#[test]
fn pure_export_node_marked_not_delivery_required_does_not_block_actual_delivery() {
    let (state, id) = setup("food-cold-chain", "w5_export_node");
    main_execution(&state, &id);
    let module = w5_food_module_with_nodes(
        &state,
        &id,
        json!([
            {"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]},
            {"nodeId":"export","title":"导出最终文档","assignee":"main","deps":["assessment"],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"导出仅为交付步骤，不产生新的业务判断"}
        ]),
    );
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "active",
            "the export step itself must not deadlock the stage it is meant to produce"
        );
    }
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    assert_eq!(doc["status"], "READY");
    crate::runtime::confirm_report(
        &state,
        &id.task_id,
        "user_test",
        doc["artifactVersionId"].as_str().unwrap(),
    )
    .unwrap();
    let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert_eq!(snap["completion"]["state"], "DELIVERED");
    assert!(
        !snap["completion"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["nodeId"] == "export"),
        "export is the delivery step, not a completion blocker: {}",
        snap["completion"]["blockers"]
    );
}

#[test]
fn unplanned_build_answer_cannot_skip_module_acceptance_or_finish_the_task() {
    let (state, id) = setup("food-cold-chain", "w5_unplanned_answer");
    main_execution(&state, &id);
    let error = tool_deliver(
        &state,
        &id,
        &json!({"form":"answer","text":"冷链检查已完成。"}),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("DELIVERY_MODULE_RESULT_REQUIRED"),
        "{error}"
    );
    assert_ne!(task_row(&state.db, &id.task_id).unwrap()["status"], "DELIVERED");
    let deliverables: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM deliverables WHERE task_id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(deliverables, 0);
}

#[test]
fn default_document_sections_use_frozen_titles_and_go_through_the_same_validation() {
    let (state, id) = setup("food-cold-chain", "w5_default_sections");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    assert_eq!(doc["status"], "READY");
    let deliverable: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT content FROM deliverables WHERE id=?",
                params![doc["deliverableId"].as_str().unwrap()],
            )
        })
        .unwrap()
        .unwrap();
    let content: Value = serde_json::from_str(deliverable["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["sections"][0]["title"], "验收检查与证据");
    let digest: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT blob_digest FROM artifact_versions WHERE id=?",
                params![doc["artifactVersionId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
    assert!(markdown.contains("验收检查与证据"), "{markdown}");
    assert!(!markdown.contains("## 冷链验收"), "{markdown}");
}

#[test]
fn template_checks_reject_pseudo_tables_code_fences_and_null_chart_points() {
    let columns = ["指标".to_string(), "期间".to_string()];
    let merged = "## 指标、证据与履约评价\n\n| 指标和期间 | 范围 |\n| --- | --- |\n| 已核对 | 已核对 |\n";
    assert!(!markdown_table_under(
        merged,
        "指标、证据与履约评价",
        &columns
    ));
    // No Markdown separator row: pipe text without GFM structure is not a table.
    let no_separator = "## 指标、证据与履约评价\n\n| 指标 | 期间 |\n| 已核对 | 已核对 |\n";
    assert!(!markdown_table_under(
        no_separator,
        "指标、证据与履约评价",
        &columns
    ));
    // A blank/prose line ends the table block; later pipe text is a new block.
    let interrupted = "## 指标、证据与履约评价\n\n| 指标 | 期间 |\n| --- | --- |\n\n说明段落\n\n| 已核对 | 已核对 |\n";
    assert!(!markdown_table_under(
        interrupted,
        "指标、证据与履约评价",
        &columns
    ));
    let valid = "## 指标、证据与履约评价\n\n| 指标 | 期间 |\n| --- | --- |\n| 最高温度 | 2026 |\n";
    assert!(markdown_table_under(
        valid,
        "指标、证据与履约评价",
        &columns
    ));
    // Headings inside fenced code are examples, not required document structure.
    let fenced_heading = "说明\n\n```markdown\n## 指标、证据与履约评价\n```\n";
    assert!(!markdown_heading_present(
        fenced_heading,
        "指标、证据与履约评价"
    ));
    assert!(!markdown_heading_present(
        "说明\n\n    ## 指标、证据与履约评价\n",
        "指标、证据与履约评价"
    ));
    assert!(markdown_heading_present(
        "## 指标、证据与履约评价\n正文",
        "指标、证据与履约评价"
    ));
    assert!(!chart_has_renderable_data(&json!({
        "charts":[{"title":"t","series":[{"name":"s","data":[]}]}]
    })));
    assert!(!chart_has_renderable_data(&json!({
        "charts":[{"title":"t","series":[{"name":"s","data":[{"value":null}]}]}]
    })));
    assert!(!chart_has_renderable_data(&json!({
        "charts":[{"title":"t","points":[{"value":null}]}]
    })));
    assert!(!chart_has_renderable_data(&json!({
        "charts":[{"title":"t","series":[{"name":"s","data":[{"x":2024}]}]}]
    })));
    // Top-level points are not rendered by module_markdown, so the gate must
    // not accept a chart whose data would disappear from the final document.
    let unrendered = json!({"charts":[{"title":"趋势","points":[{"y":7654321}]}]});
    assert!(!chart_has_renderable_data(&unrendered));
    let rendered = json!({"charts":[{"title":"趋势","series":[{"name":"温度","data":[7]}]}]});
    assert!(chart_has_renderable_data(&rendered));
    let markdown = crate::delivery::module_markdown(&rendered);
    assert!(markdown.contains("| 温度 | 1 | 7 |"), "{markdown}");
    assert!(!markdown.contains("7654321"));
    assert!(chart_has_renderable_data(&json!({
        "charts":[{"title":"t","series":[{"name":"s","data":[{"x":"2024","y":7}]}]}]
    })));
    assert!(chart_has_renderable_data(&json!({
        "charts":[{"title":"t","steps":["取数 → 核验 → 判定"]}]
    })));
}

#[test]
fn download_requires_a_current_assembly_after_a_node_is_reopened() {
    let (state, id) = setup("food-cold-chain", "w5_download_reopened");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap();
    verify_delivery_artifact(&state, &id.task_id, artifact_id).unwrap();
    // A valid report awaiting user confirmation must survive restart as-is.
    state.db.write(|tx| crate::runtime::reconcile_reviewing_deliveries(&tx.tx)).unwrap();
    assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], "REVIEWING");
    tool_plan_update(
        &state,
        &id,
        &json!({"updates":[{"nodeId":"assessment","status":"PENDING"}]}),
    )
    .unwrap();
    assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], "ACTIVE");
    assert_eq!(deliverable_rows(&state.db.read_conn(), &id.task_id).unwrap()[0]["status"], "NEEDS_REVIEW");
    assert!(assembly_stage(&state.db.read_conn(), &id.task_id).unwrap().is_none());
    // Repair the persisted state left by the previous runtime after a restart.
    state.db.write(|tx| {
        tx.tx.execute("UPDATE tasks SET status='REVIEWING' WHERE id=?", params![id.task_id])?;
        tx.tx.execute("UPDATE deliverables SET status='READY' WHERE id=?", params![doc["deliverableId"].as_str().unwrap()])?;
        crate::runtime::reconcile_reviewing_deliveries(&tx.tx)
    }).unwrap();
    assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], "ACTIVE");
    let download = verify_delivery_artifact(&state, &id.task_id, artifact_id).unwrap_err();
    assert!(
        download.to_string().contains("DELIVERY_MODULES_INCOMPLETE")
            || download.to_string().contains("NEEDS_REVIEW")
            || download.to_string().contains("ASSEMBLY")
            || download.to_string().contains("组装"),
        "{download}"
    );
    let confirm = crate::runtime::confirm_report(&state, &id.task_id, "user_test", artifact_id)
        .unwrap_err();
    assert!(
        confirm.to_string().contains("DELIVERY_MODULES_INCOMPLETE")
            || confirm.to_string().contains("NEEDS_REVIEW")
            || confirm.to_string().contains("ASSEMBLY")
            || confirm.to_string().contains("组装"),
        "{confirm}"
    );
}

#[test]
fn invalidated_assembly_cannot_be_bypassed_by_switching_to_an_answer() {
    let (state, id) = setup("food-cold-chain", "w5_invalidated_answer");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let before: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM deliverables WHERE task_id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    invalidate_assembly_stage(&state, &id.task_id, "late_business_write").unwrap();
    let error = tool_deliver(
        &state,
        &id,
        &json!({"form":"answer","resultIds":[module["resultId"]],"text":"最高温度 7 ℃，未超限。"}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("ASSEMBLY_INVALIDATED"), "{error}");
    let after: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM deliverables WHERE task_id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(before, after, "rejected answer must not create a deliverable");
    assert_ne!(task_row(&state.db, &id.task_id).unwrap()["status"], "DELIVERED");
}

#[test]
fn corrupted_report_blob_cannot_be_downloaded_or_confirmed() {
    let (state, id) = setup("food-cold-chain", "w5_report_corruption");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap();
    verify_delivery_artifact(&state, &id.task_id, artifact_id).unwrap();
    let (forged_digest, forged_size) = state.blobs.put_text("# 被替换的报告

伪造正文").unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions SET blob_digest=?,size=? WHERE id=?",
                params![forged_digest, forged_size as i64, artifact_id],
            )?;
            Ok(())
        })
        .unwrap();
    let download = verify_delivery_artifact(&state, &id.task_id, artifact_id).unwrap_err();
    assert!(
        download.to_string().contains("REPORT_CONTENT_MISMATCH"),
        "{download}"
    );
    let confirm = crate::runtime::confirm_report(&state, &id.task_id, "user_test", artifact_id)
        .unwrap_err();
    assert!(
        confirm.to_string().contains("REPORT_CONTENT_MISMATCH"),
        "{confirm}"
    );
}

#[test]
fn archive_manifest_binds_the_frozen_markdown_and_rejects_a_corrupted_blob() {
    let (state, id) = setup("food-cold-chain", "w5_archive_digest");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap().to_string();
    crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id).unwrap();
    let deliverable: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT content FROM deliverables WHERE id=?",
                params![doc["deliverableId"].as_str().unwrap()],
            )
        })
        .unwrap()
        .unwrap();
    let content: Value = serde_json::from_str(deliverable["content"].as_str().unwrap()).unwrap();
    let markdown_digest = content["markdownDigest"].as_str().unwrap().to_string();
    let archived = crate::runtime::archive_deliverable(
        &state,
        &id.task_id,
        doc["deliverableId"].as_str().unwrap(),
        "user_test",
    )
    .unwrap();
    let expected_manifest = crate::scenario::digest_text(&format!(
        "{}:{}:{}:{}",
        id.task_id,
        doc["deliverableId"].as_str().unwrap(),
        artifact_id,
        markdown_digest
    ));
    assert_eq!(archived["manifestDigest"], expected_manifest);
    let audit: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT payload FROM audit_events WHERE task_id=? AND type='delivery.archived' ORDER BY seq DESC LIMIT 1",
                params![id.task_id],
            )
        })
        .unwrap()
        .unwrap();
    let args: Value = serde_json::from_str(audit["payload"].as_str().unwrap()).unwrap();
    assert_eq!(args["markdownDigest"], markdown_digest);

    // A second confirmed delivery detects a replaced blob before archive and
    // therefore cannot produce an archive row or audit event.
    let (state, id) = setup("food-cold-chain", "w5_archive_corrupt");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap().to_string();
    crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id).unwrap();
    let (forged_digest, forged_size) = state.blobs.put_text("# 被替换的报告

伪造正文").unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions SET blob_digest=?,size=? WHERE id=?",
                params![forged_digest, forged_size as i64, artifact_id],
            )?;
            Ok(())
        })
        .unwrap();
    let archive = crate::runtime::archive_deliverable(
        &state,
        &id.task_id,
        doc["deliverableId"].as_str().unwrap(),
        "user_test",
    )
    .unwrap_err();
    assert!(
        archive.to_string().contains("REPORT_CONTENT_MISMATCH"),
        "{archive}"
    );
    let archives: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM archives WHERE task_id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(archives, 0);
}

#[test]
fn invalidation_persists_through_node_toggle_and_unchanged_replan_until_a_module_revision() {
    let (state, id) = setup("food-cold-chain", "w5_invalidation_persistent");
    main_execution(&state, &id);
    let first = w5_food_module(&state, &id);
    invalidate_assembly_stage(&state, &id.task_id, "late_business_write").unwrap();

    // Path 1: reopening and re-completing the node does not resolve the
    // invalidation because no module result changed.
    tool_plan_update(
        &state,
        &id,
        &json!({"updates":[{"nodeId":"assessment","status":"PENDING"}]}),
    )
    .unwrap();
    refresh_assembly_stage(&state, &id.task_id).unwrap();
    tool_plan_update(
        &state,
        &id,
        &json!({"updates":[{"nodeId":"assessment","status":"DONE"}]}),
    )
    .unwrap();
    refresh_assembly_stage(&state, &id.task_id).unwrap();
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "invalidated"
        );
    }
    let toggled = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[first["resultId"]]}),
    )
    .unwrap_err();
    assert!(toggled.to_string().contains("ASSEMBLY_INVALIDATED"), "{toggled}");

    // Path 2: replanning the identical DAG only changes plan version, not the
    // adopted module result versions, so the invalidation still stands.
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]}]}),
    )
    .unwrap();
    refresh_assembly_stage(&state, &id.task_id).unwrap();
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "invalidated"
        );
    }
    let replanned = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[first["resultId"]]}),
    )
    .unwrap_err();
    assert!(replanned.to_string().contains("ASSEMBLY_INVALIDATED"), "{replanned}");

    // An explicit rework opens the revision path; a new accepted result
    // version then starts a fresh active stage.
    tool_review_result(
        &state,
        &id,
        &json!({"resultId":first["resultId"],"decision":"rework","feedback":"需补充记录",
            "reworkItems":[{"standardId":"OB-FOOD-COLD-CHAIN","location":"表格第 1 行","issue":"记录不完整","expectedChange":"补充原始记录并重新核验"}]}),
    )
    .unwrap();
    {
        let conn = state.db.read_conn();
        assert!(
            assembly_stage(&conn, &id.task_id).unwrap().is_none(),
            "explicit rework must release the invalidated stage for revision"
        );
    }
    let revised = w5_food_module(&state, &id);
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "active"
        );
    }
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[revised["resultId"]]}),
    )
    .unwrap();
    assert_eq!(doc["status"], "READY");
}

#[test]
fn artifact_meta_digest_cannot_override_the_immutable_deliverable_digest() {
    let (state, id) = setup("food-cold-chain", "w5_meta_digest_override");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap();
    let (forged_digest, forged_size) = state.blobs.put_text("# 伪造报告

另一份正文").unwrap();
    let forged_markdown_digest = crate::scenario::digest_text("# 伪造报告

另一份正文");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions
                    SET blob_digest=?,size=?,meta=json_set(meta,'$.markdownDigest',?)
                  WHERE id=?",
                params![forged_digest, forged_size as i64, forged_markdown_digest, artifact_id],
            )?;
            Ok(())
        })
        .unwrap();
    let download = verify_delivery_artifact(&state, &id.task_id, artifact_id).unwrap_err();
    assert!(
        download.to_string().contains("REPORT_DIGEST_MISMATCH"),
        "{download}"
    );
    let confirm = crate::runtime::confirm_report(&state, &id.task_id, "user_test", artifact_id)
        .unwrap_err();
    assert!(
        confirm.to_string().contains("REPORT_DIGEST_MISMATCH"),
        "{confirm}"
    );

    // Archive after a legitimate confirmation still rejects a mutable artifact
    // copy that disagrees with the immutable deliverable digest.
    let (state, id) = setup("food-cold-chain", "w5_meta_digest_archive");
    main_execution(&state, &id);
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    let artifact_id = doc["artifactVersionId"].as_str().unwrap().to_string();
    crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id).unwrap();
    let (forged_digest, forged_size) = state.blobs.put_text("# 伪造报告

另一份正文").unwrap();
    let forged_markdown_digest = crate::scenario::digest_text("# 伪造报告

另一份正文");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions
                    SET blob_digest=?,size=?,meta=json_set(meta,'$.markdownDigest',?)
                  WHERE id=?",
                params![forged_digest, forged_size as i64, forged_markdown_digest, artifact_id],
            )?;
            Ok(())
        })
        .unwrap();
    let archive = crate::runtime::archive_deliverable(
        &state,
        &id.task_id,
        doc["deliverableId"].as_str().unwrap(),
        "user_test",
    )
    .unwrap_err();
    assert!(
        archive.to_string().contains("REPORT_DIGEST_MISMATCH"),
        "{archive}"
    );
    let archives: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM archives WHERE task_id=?",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(archives, 0);
}

#[tokio::test]
async fn self_result_rework_opens_a_real_revision_path_and_restores_assembly() {
    let (state, id) = setup("credit-build-validation", "w5_self_revision");
    main_execution(&state, &id);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET allowed_tools=? WHERE id=?",
                params![
                    json!(["af.review_result", "af.deliver_self", "af.deliver"]).to_string(),
                    id.execution_id
                ],
            )?;
            Ok(())
        })
        .unwrap();
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[metric_node(&state, &id, "main")]}),
    )
    .unwrap();
    let finding = confirmed_metric(
        &state,
        &id.task_id,
        &id.execution_id,
        "f_self_revision",
        "ev_self_revision",
        "financials.metrics.current_ratio.latest",
    );
    let first = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"指标已核算",
            "content":{"body":"流动比率 1.21 倍，按冻结标准核验。","data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[finding]}]}))
    .unwrap();
    assert_eq!(first["status"], "VERIFIED");
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "active"
        );
    }
    invalidate_assembly_stage(&state, &id.task_id, "late_business_write").unwrap();

    // The original version is not deliverable while the invalidation stands.
    let old_doc = handle_tool(
        &state,
        id.clone(),
        "af.deliver",
        json!({"form":"document","title":"自做修订文档","resultIds":[first["resultId"]]}),
        "self_old_doc",
    )
    .await
    .unwrap_err();
    assert!(old_doc.message.contains("ASSEMBLY_INVALIDATED"), "{}", old_doc.message);

    // The real tool entry opens the SELF revision instead of pointing at the
    // delegated-only review path.
    let reworked = handle_tool(
        &state,
        id.clone(),
        "af.review_result",
        json!({"resultId":first["resultId"],"decision":"rework","feedback":"需按返工要求修订",
            "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"正文","issue":"需补充说明","expectedChange":"补充核验说明"}]}),
        "self_rework",
    )
    .await
    .unwrap();
    assert_eq!(reworked["status"], "REWORK");
    assert_eq!(reworked["reviewScope"], "self_rework");
    {
        let conn = state.db.read_conn();
        assert!(
            assembly_stage(&conn, &id.task_id).unwrap().is_none(),
            "explicit SELF rework must release the invalidated stage for revision"
        );
    }
    let old_again = handle_tool(
        &state,
        id.clone(),
        "af.deliver",
        json!({"form":"document","title":"自做修订文档","resultIds":[first["resultId"]]}),
        "self_old_again",
    )
    .await
    .unwrap_err();
    assert!(
        old_again.message.contains("REWORK")
            || old_again.message.contains("当前状态")
            || old_again.message.contains("失效")
            || old_again.message.contains("DELIVERY_MODULES_INCOMPLETE")
            || old_again.message.contains("不能"),
        "{}",
        old_again.message
    );

    let second = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"指标已修订",
            "content":{"body":"流动比率 1.21 倍，已按返工要求补充核验说明。","data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[finding]}]}))
    .unwrap();
    assert_eq!(second["status"], "VERIFIED");
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "active"
        );
    }
    let doc = handle_tool(
        &state,
        id.clone(),
        "af.deliver",
        json!({"form":"document","title":"自做修订文档","resultIds":[second["resultId"]]}),
        "self_ready",
    )
    .await
    .unwrap();
    assert_eq!(doc["status"], "READY");
}

#[tokio::test]
async fn old_contract_self_result_cannot_reset_a_replanned_node() {
    let (state, id) = setup("food-cold-chain", "w5_self_stale_contract");
    main_execution(&state, &id);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET allowed_tools=? WHERE id=?",
                params![json!(["af.review_result"]).to_string(), id.execution_id],
            )?;
            Ok(())
        })
        .unwrap();
    let node = json!({
        "nodeId":"a","title":"主体甲检查","assignee":"main","scope":"主体甲","deps":[],"deliveryRequired":false,
        "deliveryRequired":false,"ownerBasis":"no-specialist",
        "decisionReason":"测试夹具：主 Agent 自做的主体范围检查"
    });
    tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
    let first = seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"a","summary":"主体甲检查完成","content":{"body":"主体甲范围检查完成。"}}),
    )
    .unwrap();
    assert_eq!(first["status"], "VERIFIED");
    let old_row: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM execution_results WHERE id=?",
                params![first["resultId"].as_str().unwrap()],
            )
        })
        .unwrap()
        .unwrap();
    let old_version = old_row["version"].as_i64().unwrap();
    let old_contract = old_row["task_contract_id"].as_str().unwrap().to_string();
    let old_digest = old_row["standard_digest"].as_str().unwrap().to_string();

    // Same nodeId, different scope/contract. The old result must not reset it.
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{
            "nodeId":"a","title":"主体乙检查","assignee":"main","scope":"主体乙","deps":[],"deliveryRequired":false,
            "deliveryRequired":false,"ownerBasis":"no-specialist",
            "decisionReason":"测试夹具：主 Agent 自做的主体范围检查"
        }]}),
    )
    .unwrap();
    tool_plan_update(
        &state,
        &id,
        &json!({"updates":[{"nodeId":"a","status":"RUNNING"}]}),
    )
    .unwrap();
    let before_node: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT status,execution_id FROM plan_nodes WHERE task_id=? AND node_id='a' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![id.task_id, id.task_id],
            )
        })
        .unwrap()
        .unwrap();
    let error = handle_tool(
        &state,
        id.clone(),
        "af.review_result",
        json!({"resultId":first["resultId"],"decision":"rework","feedback":"旧契约返工"}),
        "stale_self_rework",
    )
    .await
    .unwrap_err();
    assert!(
        error.message.contains("SELF_RESULT_STALE_CONTRACT")
            || error.message.contains("契约"),
        "{}",
        error.message
    );
    let after_node: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT status,execution_id FROM plan_nodes WHERE task_id=? AND node_id='a' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![id.task_id, id.task_id],
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(before_node, after_node, "rejected rework must not reset the current node");
    let old_state: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT review_state FROM execution_results WHERE id=?",
                params![first["resultId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(old_state, "VERIFIED");

    // Preflight may pass before a concurrent replan. The write transaction must
    // re-check the same identity and reject without writing a review record.
    let review_count_before: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM result_reviews WHERE result_id=? AND decision='rework'",
                params![first["resultId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    let in_tx = state
        .db
        .write(|tx| {
            validate_self_rework_in_tx(
                &tx.tx,
                &id.task_id,
                first["resultId"].as_str().unwrap(),
                "a",
                old_version,
                &old_contract,
                &old_digest,
            )
        })
        .unwrap_err();
    assert!(
        in_tx.to_string().contains("SELF_RESULT_STALE_CONTRACT")
            || in_tx.to_string().contains("契约"),
        "{in_tx}"
    );
    let review_count_after: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM result_reviews WHERE result_id=? AND decision='rework'",
                params![first["resultId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(review_count_before, review_count_after);
    let old_state_after: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT review_state FROM execution_results WHERE id=?",
                params![first["resultId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(old_state_after, "VERIFIED");
}

#[tokio::test]
async fn evidence_invalid_self_result_can_still_open_rework_and_be_replaced() {
    let (state, id) = setup("credit-build-validation", "w5_self_evidence_rework");
    main_execution(&state, &id);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET allowed_tools=? WHERE id=?",
                params![
                    json!(["af.review_result", "af.deliver_self", "af.deliver"]).to_string(),
                    id.execution_id
                ],
            )?;
            Ok(())
        })
        .unwrap();
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[metric_node(&state, &id, "main")]}),
    )
    .unwrap();
    let finding = confirmed_metric(
        &state,
        &id.task_id,
        &id.execution_id,
        "f_self_evidence",
        "ev_self_evidence",
        "financials.metrics.current_ratio.latest",
    );
    let first = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"指标已核算",
            "content":{"body":"流动比率 1.21 倍，按原证据核验。","data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[finding]}]}))
    .unwrap();
    assert_eq!(first["status"], "VERIFIED");
    invalidate_assembly_stage(&state, &id.task_id, "late_business_write").unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE evidence SET digest='sha256:replaced-self-evidence' WHERE id='ev_self_evidence'",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // The old version is no longer deliverable, but it is still the latest
    // version of the current contract and must be allowed to open rework.
    let old_doc = handle_tool(
        &state,
        id.clone(),
        "af.deliver",
        json!({"form":"document","title":"自做证据修订文档","resultIds":[first["resultId"]]}),
        "self_evidence_old_doc",
    )
    .await
    .unwrap_err();
    assert!(
        old_doc.message.contains("证据")
            || old_doc.message.contains("当前适用")
            || old_doc.message.contains("ASSEMBLY_INVALIDATED")
            || old_doc.message.contains("DELIVERY_MODULES_INCOMPLETE"),
        "{}",
        old_doc.message
    );
    let reworked = handle_tool(
        &state,
        id.clone(),
        "af.review_result",
        json!({"resultId":first["resultId"],"decision":"rework","feedback":"证据摘要已变化，按新证据重新核验"}),
        "self_evidence_rework",
    )
    .await
    .unwrap();
    assert_eq!(reworked["status"], "REWORK");
    {
        let conn = state.db.read_conn();
        assert!(assembly_stage(&conn, &id.task_id).unwrap().is_none());
    }

    let finding = confirmed_metric(
        &state,
        &id.task_id,
        &id.execution_id,
        "f_self_evidence_new",
        "ev_self_evidence_new",
        "financials.metrics.current_ratio.latest",
    );
    let second = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"指标已按新证据修订",
            "content":{"body":"流动比率 1.21 倍，已按新证据重新核验。","data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[finding]}]}))
    .unwrap();
    assert_eq!(second["status"], "VERIFIED");
    {
        let conn = state.db.read_conn();
        assert_eq!(
            assembly_stage(&conn, &id.task_id).unwrap().unwrap()["status"],
            "active"
        );
    }
    let doc = handle_tool(
        &state,
        id.clone(),
        "af.deliver",
        json!({"form":"document","title":"自做证据修订文档","resultIds":[second["resultId"]]}),
        "self_evidence_ready",
    )
    .await
    .unwrap();
    assert_eq!(doc["status"], "READY");
}

#[tokio::test]
async fn newer_self_result_from_a_new_main_execution_can_open_rework() {
    let (state, id) = setup("credit-build-validation", "w5_self_execution_switch");
    main_execution(&state, &id);
    let allowed = json!(["af.review_result", "af.deliver_self", "af.deliver"]).to_string();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET allowed_tools=? WHERE id=?",
                params![allowed, id.execution_id],
            )?;
            tx.tx.execute(
                "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                 VALUES ('exec_main_b',?,'sess_main_b','main','ACTIVE','IDLE','PRESENT',2,?,?,?)",
                params![id.task_id, allowed, now(), now()],
            )?;
            Ok(())
        })
        .unwrap();
    let main_b = ExecIdentity {
        execution_id: "exec_main_b".into(),
        ..id.clone()
    };
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[metric_node(&state, &id, "main")]}),
    )
    .unwrap();

    let f1 = confirmed_metric(
        &state,
        &id.task_id,
        &id.execution_id,
        "f_r30_a1",
        "ev_r30_a1",
        "financials.metrics.current_ratio.latest",
    );
    let a1 = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"A 第一版","content":{"body":"流动比率 1.21 倍。","data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[f1]}]}))
    .unwrap();
    handle_tool(
        &state,
        id.clone(),
        "af.review_result",
        json!({"resultId":a1["resultId"],"decision":"rework","feedback":"A 第一版返工"}),
        "r30_a1_rework",
    )
    .await
    .unwrap();
    let f2 = confirmed_metric(
        &state,
        &id.task_id,
        &id.execution_id,
        "f_r30_a2",
        "ev_r30_a2",
        "financials.metrics.current_ratio.latest",
    );
    let a2 = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"A 第二版","content":{"body":"流动比率 1.21 倍，按 A 第二版核验。","data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[f2]}]}))
    .unwrap();
    handle_tool(
        &state,
        id.clone(),
        "af.review_result",
        json!({"resultId":a2["resultId"],"decision":"rework","feedback":"A 第二版返工"}),
        "r30_a2_rework",
    )
    .await
    .unwrap();

    let f3 = confirmed_metric(
        &state,
        &id.task_id,
        &main_b.execution_id,
        "f_r30_b1",
        "ev_r30_b1",
        "financials.metrics.current_ratio.latest",
    );
    let b1 = seed_legacy_self_result(&state, &main_b, &json!({"nodeId":"liq","summary":"B 新主执行修订版","content":{"body":"流动比率 1.21 倍，由新主执行核验。","data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[f3]}]}))
    .unwrap();
    assert_eq!(b1["status"], "VERIFIED");
    let b_row: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT version,revision_of,review_state FROM execution_results WHERE id=?",
                params![b1["resultId"].as_str().unwrap()],
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(b_row["version"], 1);
    assert_eq!(b_row["revision_of"], a2["resultId"]);
    assert_eq!(b_row["review_state"], "VERIFIED");

    // Cross-execution versions restart at v1; created_at/rowid ordering must
    // still identify B/v1 as the latest result of this node and contract.
    let reworked = handle_tool(
        &state,
        main_b.clone(),
        "af.review_result",
        json!({"resultId":b1["resultId"],"decision":"rework","feedback":"B 版本需要修订"}),
        "r30_b1_rework",
    )
    .await
    .unwrap();
    assert_eq!(reworked["status"], "REWORK");
    let node_before: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT status,execution_id FROM plan_nodes WHERE task_id=? AND node_id='liq' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![id.task_id, id.task_id],
            )
        })
        .unwrap()
        .unwrap();

    // Repeating the old A/v2 request must not move B's node again. It is either
    // idempotent or rejected as stale, but always has no side effect.
    let duplicate = handle_tool(
        &state,
        id.clone(),
        "af.review_result",
        json!({"resultId":a2["resultId"],"decision":"rework","feedback":"重复退回 A 旧版本"}),
        "r30_a2_duplicate",
    )
    .await;
    if let Ok(value) = duplicate {
        assert_eq!(value["status"], "REWORK");
    }
    let node_after: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT status,execution_id FROM plan_nodes WHERE task_id=? AND node_id='liq' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![id.task_id, id.task_id],
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(node_before, node_after);
    let b_state: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT review_state FROM execution_results WHERE id=?",
                params![b1["resultId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(b_state, "REWORK");
}

#[test]
fn stale_contract_recovery_notification_is_idempotent_and_deduplicated() {
    let (state, id) = setup("credit-build-validation", "w6_stale_notify");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let insert_exec = |name: &str| {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,task_spec_digest,delivery_mode,created_at,updated_at)
                     VALUES (?,?,'sess_stale','liq','financial-analyst','ACTIVE','IDLE','PRESENT',1,'[]','ct_old','sha256:old','DELEGATED',?,?)",
                    params![name, id.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        execution_row(&state.db, name).unwrap()
    };
    let first = insert_exec("exec_stale_one");
    assert!(stop_recovery_on_stale_contract(&state, &id.task_id, &first).unwrap());
    // The same row may be retried by the recovery loop after it was stopped.
    assert!(stop_recovery_on_stale_contract(&state, &id.task_id, &first).unwrap());
    let second = insert_exec("exec_stale_two");
    assert!(stop_recovery_on_stale_contract(&state, &id.task_id, &second).unwrap());

    let events = get_all_json(
        &state.db.read_conn(),
        "SELECT payload FROM audit_events WHERE task_id=? AND type='execution.recovery_blocked_contract' ORDER BY seq",
        params![id.task_id],
    )
    .unwrap();
    assert_eq!(events.len(), 2, "each stopped execution is recorded once");
    let first_payload: Value = serde_json::from_str(events[0]["payload"].as_str().unwrap()).unwrap();
    let second_payload: Value = serde_json::from_str(events[1]["payload"].as_str().unwrap()).unwrap();
    assert_eq!(first_payload["notifyMain"], true);
    assert_eq!(second_payload["notifyMain"], false);
    assert!(second_payload["action"]
        .as_str()
        .unwrap()
        .contains("duplicate notification suppressed"));
}

#[test]
fn answered_question_and_confirmed_fact_reuse_prevent_duplicate_gap_requests() {
    let (state, id) = setup("credit-build-validation", "w6_question_reuse");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO human_requests
                    (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,answer,answered_by,answered_at,meta,created_at)
                 VALUES ('req_answered',?,'exec_main',1,'question','ANSWERED','SPI 原始序列','没有可提供的 SPI 原始链接；列为材料缺口。','[]','9999-12-31T23:59:59.999Z',?, 'user_test',?,'{}',?)",
                params![
                    id.task_id,
                    json!({"value":"没有可提供的 SPI 原始链接；列为材料缺口。"}).to_string(),
                    now(),
                    now()
                ],
            )?;
            tx.tx.execute(
                "INSERT INTO context_entries (id,task_id,key,version,value,source_refs,status,committed_by,requirement_version,created_at)
                 VALUES ('ctx_scope',?,'acceptance.scope',1,'允许限定范围验收，缺项列为缺口。','[]','CONFIRMED','user',(SELECT requirement_version FROM tasks WHERE id=?),?)",
                params![id.task_id, id.task_id, now()],
            )?;
            Ok(())
        })
        .unwrap();
    let by_body = reusable_question_answer(
        &state,
        &id.task_id,
        "行业价格指数原始数据获取",
        "没有可提供的 SPI 原始链接；列为材料缺口！",
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(by_body["reused"], true);
    assert_eq!(by_body["source"], "answered_question");
    assert!(by_body["answer"]["value"]
        .as_str()
        .unwrap()
        .contains("材料缺口"));
    let by_fact = reusable_question_answer(
        &state,
        &id.task_id,
        "任意问题",
        "任意正文",
        Some("acceptance.scope"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(by_fact["source"], "confirmed_fact");
    assert!(by_fact["answer"]["value"]
        .as_str()
        .unwrap()
        .contains("限定范围验收"));
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET requirement_version=requirement_version+1 WHERE id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(
        reusable_question_answer(
            &state,
            &id.task_id,
            "任意问题",
            "任意正文",
            Some("acceptance.scope")
        )
        .unwrap()
        .is_none(),
        "a fact from an earlier requirement version must not silently authorize the new scope"
    );
}

#[test]
fn case_budget_threshold_is_disabled_by_default_and_detects_elapsed_budget() {
    let created = "2026-11-19T00:00:00Z";
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-19T01:59:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert!(!case_budget_reached(created, 0, now));
    assert!(!case_budget_reached(created, 7200, now));
    assert!(case_budget_reached(created, 3600, now));
    assert!(case_budget_reached(created, 7200, now + chrono::Duration::seconds(61)));
}

#[test]
fn renderable_chart_data_reaches_the_final_document() {
    let (state, id) = setup("food-cold-chain", "w5_chart_rendered");
    main_execution(&state, &id);
    let module = w5_food_module_with_nodes_and_content(
        &state,
        &id,
        json!([{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]}]),
        json!({
            "body": w5_food_content(),
            "charts":[{"title":"温度趋势","series":[{"name":"温度","data":[7]}]}]
        }),
    );
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    assert_eq!(doc["status"], "READY");
    let digest: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT blob_digest FROM artifact_versions WHERE id=?",
                params![doc["artifactVersionId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
    assert!(markdown.contains("![温度趋势](data:image/svg+xml,"), "{markdown}");
    assert!(markdown.contains("| 1 | 温度 | 7.000000 |"), "{markdown}");
}

#[test]
fn every_required_node_needs_a_module_not_only_some_nodes() {
    let (state, id) = setup("credit-build-validation", "w6_all_nodes_unmapped");
    main_execution(&state, &id);
    // Demand-driven plan without moduleId succeeds and can even deliver a custom report;
    // when the build is explicitly `coverage: full`, unbound required nodes are still rejected.
    let custom = tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"assessment","title":"专题分析","assignee":"financial-analyst","deps":[],
            "standards":[{"id":"STD-ASSESS","requirement":"完成专题分析"}]}]}),
    )
    .unwrap();
    assert_eq!(custom["contracts"].as_array().unwrap().len(), 1);
    let mut full = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
    full.build_report.as_mut().unwrap().plan.coverage = "full".into();
    state.db.write(|tx| {
        tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?", params![serde_json::to_string(&full)?, id.task_id])?;
        Ok(())
    }).unwrap();
    let error = tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"assessment_full","title":"冷链验收","assignee":"financial-analyst","deps":[],
            "standards":[{"id":"STD-ASSESS","requirement":"完成冷链验收"}]}]}),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("PLAN_NODE_WITHOUT_DELIVERY_MODULE"),
        "{error}"
    );
}

#[test]
fn budget_stop_answer_is_not_treated_as_continue() {
    let (state, id) = setup("credit-build-validation", "w6_budget_stop_answer");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO human_requests
                    (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,answer,answered_by,answered_at,meta,created_at)
                 VALUES ('req_budget_stop',?,'exec_main',1,'question','ANSWERED','任务已达到案例预算','预算已到达','[]','9999-12-31T23:59:59.999Z',?, 'user_test',?,'{\"caseBudgetRequest\":true}',?)",
                params![
                    id.task_id,
                    json!({"value":"停止并保留当前成果"}).to_string(),
                    now(),
                    now()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(case_budget_decision(&state, &id.task_id), BudgetDecision::Stop);
    // A newer unanswered request must block recovery rather than inherit the
    // older stop/continue decision.
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO human_requests
                    (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,answer,answered_by,answered_at,meta,created_at)
                 VALUES ('req_budget_pending',?,'exec_main',1,'question','PENDING','任务已达到案例预算','预算再次到达','[]','9999-12-31T23:59:59.999Z',NULL,NULL,NULL,'{\"caseBudgetRequest\":true}',?)",
                params![id.task_id, now()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(case_budget_decision(&state, &id.task_id), BudgetDecision::Pending);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE human_requests SET status='ANSWERED',answer=?,answered_by='user_test',answered_at=? WHERE id='req_budget_pending'",
                params![json!({"value":"继续执行（接受超出预算）"}).to_string(), now()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(case_budget_decision(&state, &id.task_id), BudgetDecision::Continue);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE human_requests SET answer=? WHERE id='req_budget_pending'",
                params![json!({"value":"停止并保留当前成果"}).to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(case_budget_decision(&state, &id.task_id), BudgetDecision::Stop);
    assert_eq!(
        budget_decision_from_answer(&json!({"value":"继续执行（接受超出预算）"})),
        BudgetDecision::Continue
    );
    assert_eq!(
        budget_decision_from_answer(&json!({"value":"停止并保留当前成果"})),
        BudgetDecision::Stop
    );
    assert_eq!(
        budget_decision_from_answer(&json!({"value":"随便看看"})),
        BudgetDecision::Stop
    );
}

#[test]
fn answered_question_reuse_keeps_numeric_and_operator_meaning() {
    let (state, id) = setup("credit-build-validation", "w6_question_numeric");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO human_requests
                    (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,answer,answered_by,answered_at,meta,created_at)
                 VALUES ('req_numeric',?,'exec_main',1,'question','ANSWERED','阈值确认','是否允许阈值 1.5？','[]','9999-12-31T23:59:59.999Z',?, 'user_test',?,'{}',?)",
                params![
                    id.task_id,
                    json!({"value":"允许"}).to_string(),
                    now(),
                    now()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(
        reusable_question_answer(&state, &id.task_id, "阈值确认", "是否允许阈值 15？", None)
            .unwrap()
            .is_none(),
        "1.5 and 15 are different questions"
    );
    assert!(
        reusable_question_answer(&state, &id.task_id, "阈值确认", "是否允许阈值 -1.5？", None)
            .unwrap()
            .is_none(),
        "negative sign changes the question"
    );
    assert!(
        reusable_question_answer(&state, &id.task_id, "阈值确认", "是否允许阈值 1.5%？", None)
            .unwrap()
            .is_none(),
        "percent sign changes the question"
    );
    assert!(
        reusable_question_answer(&state, &id.task_id, "阈值确认", "是否允许阈值 1.5? ", None)
            .unwrap()
            .is_some(),
        "punctuation and whitespace variants of the same numeric question should reuse"
    );
}

fn self_reuse_fixture(prefix: &str) -> (AppState, ExecIdentity, String) {
    let (state, id) = setup("credit-build-validation", prefix);
    main_execution(&state, &id);
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[metric_node(&state, &id, "main")]}),
    )
    .unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                 VALUES ('exec_self_old',?,'sess_old','liq','financial-analyst','ACCEPTED','IDLE','PRESENT',1,'[]',?,?)",
                params![id.task_id, now(), now()],
            )?;
            Ok(())
        })
        .unwrap();
    let finding = confirmed_metric(
        &state,
        &id.task_id,
        "exec_self_old",
        "f_self_old",
        "ev_self_old",
        "financials.metrics.current_ratio.latest",
    );
    (state, id, finding)
}

#[test]
fn self_standard_response_only_finding_ref_reuses_same_node() {
    let (state, id, finding) = self_reuse_fixture("w6_self_standard_refs");
    let delivered = seed_legacy_self_result(
        &state,
        &id,
        &json!({
            "nodeId":"liq",
            "summary":"按既有结论完成流动性核验",
            "content":{"body":"流动比率 1.21 倍，按冻结公式核实。"},
            "standardResponses":[{
                "standardId":"STD-LIQUIDITY",
                "status":"met",
                "location":"正文",
                "findingRefs":[finding]
            }]
        }),
    )
    .unwrap();
    assert_eq!(delivered["status"], "VERIFIED");
    let refs: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT finding_refs FROM execution_results WHERE id=?",
                params![delivered["resultId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert!(refs.contains(&finding), "{refs}");
}

#[test]
fn self_top_level_finding_ref_reuses_when_main_execution_node_is_null() {
    let (state, id, finding) = self_reuse_fixture("w6_self_main_null_node");
    let node: Option<String> = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT plan_node_id FROM executions WHERE id=?",
                params![id.execution_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert!(node.is_none());
    let delivered = seed_legacy_self_result(
        &state,
        &id,
        &json!({
            "nodeId":"liq",
            "summary":"按既有结论完成流动性核验",
            "findingRefs":[finding],
            "content":{"body":"流动比率 1.21 倍，按冻结公式核实。"},
            "standardResponses":[{
                "standardId":"STD-LIQUIDITY",
                "status":"met",
                "location":"正文",
                "quote":"流动比率 1.21 倍"
            }]
        }),
    )
    .unwrap();
    assert_eq!(delivered["status"], "VERIFIED");
    let refs: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT finding_refs FROM execution_results WHERE id=?",
                params![delivered["resultId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert!(refs.contains(&finding), "{refs}");
}

#[test]
fn apply_requirement_requires_an_explicit_scope() {
    let (state, id) = setup("credit-build-validation", "w6_requirement_scope");
    let missing = tool_apply_requirement(
        &state,
        &id,
        &json!({"content":"仅协调既有执行阻塞，不改变业务要求"}),
    )
    .unwrap_err();
    assert!(missing.to_string().contains("未声明影响范围"), "{missing}");
    let unknown = tool_apply_requirement(
        &state,
        &id,
        &json!({"content":"x","scope":"everything"}),
    )
    .unwrap_err();
    assert!(unknown.to_string().contains("未知的 scope"), "{unknown}");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[internal_node("liq", &[])]}),
    )
    .unwrap();
    let global = tool_apply_requirement(
        &state,
        &id,
        &json!({"changeKind":"requirement","content":"真实全任务需求变化","scope":"global"}),
    )
    .unwrap();
    assert!(global["affectedNodes"].is_array());
    let nodes = tool_apply_requirement(
        &state,
        &id,
        &json!({"changeKind":"requirement","content":"局部口径变化","scope":"nodes","affectedNodes":["liq"]}),
    )
    .unwrap();
    assert!(nodes["affectedNodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|node| node == "liq"));
}

#[test]
fn limited_result_requires_explicit_reason_and_marks_completion() {
    let (state, id) = setup("credit-build-validation", "w6_limited_result");
    main_execution(&state, &id);
    tool_plan(&state,&id,&json!({"nodes":[metric_node(&state,&id,"financial-analyst")]})).unwrap();
    let digest = node_standard(&state,&id.task_id,"liq");
    child_execution(&state,&id.task_id,"limited_professional","financial-analyst","liq",&digest);
    let child = ExecIdentity { execution_id:"limited_professional".into(),role:"financial-analyst".into(),..id.clone() };
    let delivered = tool_submit_result(&state,&child,&json!({
        "summary":"公开研究完成，登记资料缺失",
        "limitedReason":"用户明确限定公开研究范围，资料缺失限制结论",
        "content":{"body":"仅完成公开研究；登记资料和具体借款申请缺失，正式审批不可用。"},
        "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"not_met","note":"缺少必要登记资料，不能判断流动性"}]
    })).unwrap();
    assert_eq!(delivered["status"], "SUBMITTED");
    assert!(tool_deliver(&state,&id,&json!({"form":"answer","text":"资料不足","resultIds":[delivered["resultId"]]})).is_err());
    tool_review_result(&state,&id,&json!({"resultId":delivered["resultId"],"decision":"accept",
        "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"此用例的限定研究范围接受明确无法判断的结果；不能据此声称完成流动比率复算或审批"}]})).unwrap();
    let snapshot =
        crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    let blockers = snapshot["completion"]["blockers"].as_array().unwrap();
    assert!(
        blockers.iter().any(|b| b["code"] == "LIMITED_RESULT"),
        "{blockers:?}"
    );
    let delivered_answer = tool_deliver(
        &state,
        &id,
        &json!({
            "form":"answer",
            "text":"仅完成公开研究；登记资料和具体借款申请缺失，正式审批不可用。",
            "resultIds":[delivered["resultId"]]
        }),
    )
    .unwrap();
    let review_reason: Option<String> = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT review_reason FROM deliverables WHERE id=?",
                params![delivered_answer["deliverableId"].as_str().unwrap()],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert!(
        review_reason.as_deref().unwrap_or("").contains("受限研究交付"),
        "{review_reason:?}"
    );
    let snapshot =
        crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    let deliverable = snapshot["deliverables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == delivered_answer["deliverableId"])
        .unwrap();
    assert_eq!(deliverable["limited"], true);
}

#[test]
fn limited_delegated_result_can_be_reviewed_but_remains_blocked() {
    let (state, id) = setup("credit-build-validation", "w6_limited_delegated");
    tool_plan(&state, &id, &json!({"nodes":[task_node("limited")]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "limited");
    child_execution(
        &state,
        &id.task_id,
        "limited_child",
        "financial-analyst",
        "limited",
        &digest,
    );
    let child = ExecIdentity {
        execution_id: "limited_child".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({
            "summary":"登记资料缺失，提交受限研究结果",
            "limitedReason":"用户已明确授权限定范围：无登记原文，仅作公开研究",
            "content":{"body":"公开研究完成；登记资料缺失，正式审批不可用。"},
            "standardResponses":[{
                "standardId":"S",
                "status":"not_met",
                "note":"无登记原文，无法完成完整登记核验"
            }]
        }),
    )
    .unwrap();
    let accepted = tool_review_result(
        &state,
        &id,
        &json!({
            "resultId":submitted["resultId"],
            "decision":"accept",
            "standardReviews":[{
                "standardId":"S",
                "verdict":"pass",
                "basis":"受限验收：仅确认公开研究部分，登记缺口保留"
            }]
        }),
    )
    .unwrap();
    assert_eq!(accepted["status"], "ACCEPTED");
    let snapshot =
        crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    let blockers = snapshot["completion"]["blockers"].as_array().unwrap();
    assert!(
        blockers.iter().any(|b| b["code"] == "LIMITED_RESULT"),
        "{blockers:?}"
    );
}

#[test]
fn pending_budget_quiesces_active_executions() {
    let (state, id) = setup("credit-build-validation", "w6_budget_quiesce");
    main_execution(&state, &id);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                 VALUES ('exec_budget_running',?,'sess_budget','financial-analyst','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)",
                params![id.task_id, now(), now()],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(quiesce_task_for_budget(&state, &id.task_id));
    let run_state: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT run_state FROM executions WHERE id='exec_budget_running'",
                [],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(run_state, "IDLE");
    let events: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='execution.budget_quiesced'",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(events, 1);
}

#[test]
fn explicit_resume_ready_document_preserves_report_and_waits_for_user() {
    let (state,id)=setup("food-cold-chain","resume-ready-report");
    main_execution(&state,&id);
    let module=w5_food_module(&state,&id);
    let doc=tool_deliver(&state,&id,&json!({"form":"document","title":"冷链验收报告","resultIds":[module["resultId"]]})).unwrap();
    crate::runtime::mark_stopped(&state,&id.task_id).unwrap();
    assert_eq!(crate::runtime::prepare_stopped_resume(&state,&id.task_id,"owner").unwrap(),"REVIEWING");
    verify_delivery_artifact(&state,&id.task_id,doc["artifactVersionId"].as_str().unwrap()).unwrap();
    let count:i64=state.db.read_conn().query_row("SELECT COUNT(*) FROM deliverables WHERE task_id=?",params![id.task_id],|r|r.get(0)).unwrap();
    assert_eq!(count,1);
}

#[test]
fn industry_report_with_enterprise_preset_module_delivers() {
    // Real failure mode: the planner pinned a node to an enterprise preset
    // module (`moduleId: industry`) while the delivery template was the
    // registered industry one. Under demand-driven coverage that must assemble,
    // not fail on a section-mapping mismatch.
    let (state, id) = setup("bank-credit-research", "w5_industry_preset_module");
    main_execution(&state, &id);
    tool_plan(
        &state,
        &id,
        &json!({
            "nodes": [{
                "nodeId": "industry-macro",
                "title": "行业宏观分析",
                "assignee": "industry-analyst",
                "deps": [],
                "ownerBasis": "specialist",
                "decisionReason": "行业整体宏观与供需由行业角色承担",
                "scope": "光伏行业 2025 年宏观与信贷环境",
                "standards": [{
                    "id": "STD-TASK-IND",
                    "title": "行业宏观与信贷判断",
                    "requirement": "汇总公开统计与行业判断"
                }]
            }]
        }),
    )
    .unwrap();
    // Simulate the planner attaching a preset module id to the node.
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE task_specs SET basis=json_set(basis,'$.moduleId','industry') WHERE task_id=? AND node_id='industry-macro'",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let digest = node_standard(&state, &id.task_id, "industry-macro");
    child_execution(
        &state,
        &id.task_id,
        "exec_ind_preset",
        "industry-analyst",
        "industry-macro",
        &digest,
    );
    let child = ExecIdentity {
        execution_id: "exec_ind_preset".into(),
        role: "industry-analyst".into(),
        ..id.clone()
    };
    let finding = confirmed_metric(
        &state,
        &id.task_id,
        "exec_ind_preset",
        "f_ind_preset",
        "ev_ind_preset",
        "industry.metrics.national_pv_curtailment_rate",
    );
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({
            "summary": "完成行业模块",
            "content": {"body": "光伏行业处于产能出清周期，整体评级为橙色，弃光率处于临界位置。"},
            "standardResponses": [{
                "standardId": "STD-TASK-IND",
                "status": "met",
                "location": "正文",
                "findingRefs": [finding]
            }]
        }),
    )
    .expect("custom node submission is accepted");
    let result_id = submitted["resultId"].as_str().unwrap().to_string();
    tool_review_result(
        &state,
        &id,
        &json!({
            "resultId": result_id,
            "decision": "accept",
            "standardReviews": [{
                "standardId": "STD-TASK-IND",
                "verdict": "pass",
                "basis": "证据与口径一致"
            }]
        }),
    )
    .expect("custom node result is reviewable");

    let polished = "\
# 光伏行业银行信贷分析报告

## 核心结论摘要（审批速览）
行业评级为橙色，核心判断为总量从严、结构择优。

## 一、行业宏观分析
市场规模高基数下增速转负，处于周期出清阶段，电价入市政策重塑收益模型。

## 二、产业链分析
多晶硅至组件产能过剩显著，价格承压并推动利润池迁移。

## 三、竞争格局分析
头部企业现金储备分化，客户按抗风险能力划分为四类梯队。

## 四、风险识别与预警
覆盖周期过剩、价格盈利、政策、贸易出海、信用传导、技术迭代与账期风险。

## 五、趋势研判
技术路线加速向N型切换，三情景推演显示价格弹性大于量。

## 六、信贷审批建议
按细分环节准入与客户分层执行总量管控与四色贷后监控。

## 附件
口径说明、样本边界与参考文献索引。
";
    let delivered = tool_deliver(
        &state,
        &id,
        &json!({
            "form": "report",
            "reportType": "industry-credit",
            "title": "光伏行业银行信贷分析报告",
            "resultIds": [result_id],
            "polishedMarkdown": polished
        }),
    )
    .expect("preset-module result must still assemble into the registered report type");
    assert!(
        delivered["artifactVersionId"]
            .as_str()
            .is_some_and(|v| !v.is_empty()),
        "must persist an artifact version: {delivered}"
    );
}

#[test]
fn registered_report_type_delivers_through_same_document_pipeline() {
    let (state, id) = setup("bank-credit-research", "w5_industry_report_type");
    main_execution(&state, &id);
    tool_plan(
        &state,
        &id,
        &json!({
            "nodes": [{
                "nodeId": "industry-macro",
                "title": "行业宏观分析",
                "assignee": "industry-analyst",
                "deps": [],
                "ownerBasis": "specialist",
                "decisionReason": "行业整体宏观与供需由行业角色承担",
                "scope": "光伏行业 2025 年宏观与信贷环境",
                "standards": [{
                    "id": "STD-TASK-IND",
                    "title": "行业宏观与信贷判断",
                    "requirement": "汇总公开统计与行业判断"
                }]
            }]
        }),
    )
    .unwrap();
    let digest = node_standard(&state, &id.task_id, "industry-macro");
    child_execution(
        &state,
        &id.task_id,
        "exec_ind_rt_1",
        "industry-analyst",
        "industry-macro",
        &digest,
    );
    let child = ExecIdentity {
        execution_id: "exec_ind_rt_1".into(),
        role: "industry-analyst".into(),
        ..id.clone()
    };
    let finding = confirmed_metric(
        &state,
        &id.task_id,
        "exec_ind_rt_1",
        "f_ind_rt_1",
        "ev_ind_rt_1",
        "industry.metrics.national_pv_curtailment_rate",
    );
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({
            "summary": "完成光伏行业信贷分析",
            "content": {
                "body": "光伏行业处于产能出清周期，整体评级为橙色，弃光率处于临界位置。"
            },
            "standardResponses": [{
                "standardId": "STD-TASK-IND",
                "status": "met",
                "location": "正文",
                "findingRefs": [finding]
            }]
        }),
    )
    .unwrap();
    let result_id = submitted["resultId"].as_str().unwrap().to_string();
    tool_review_result(
        &state,
        &id,
        &json!({
            "resultId": result_id,
            "decision": "accept",
            "standardReviews": [{
                "standardId": "STD-TASK-IND",
                "verdict": "pass",
                "basis": "证据与口径一致"
            }]
        }),
    )
    .unwrap();

    let polished = "\
# 光伏行业银行信贷分析报告

## 摘要

行业评级为橙色（产能出清与信用筑底期），核心判断为总量从严、结构择优。

## 一、行业宏观分析
市场规模高基数下增速转负，处于周期出清阶段，电价入市政策重塑收益模型。

## 二、产业链分析
多晶硅至组件产能过剩显著，价格承压并推动利润池迁移。

## 三、竞争格局分析
头部企业现金储备分化，客户按抗风险能力划分为四类梯队。

### 3.1 关键财务事实（合并口径）
样本财务数据按合并报表统一统计。

## 四、风险识别与预警
覆盖周期过剩、价格盈利、政策、贸易出海、信用传导、技术迭代与账期风险。

## 五、趋势研判
技术路线加速向N型切换，三情景推演显示价格弹性大于量。

## 六、信贷审批建议
按细分环节准入与客户分层执行总量管控与四色贷后监控。

## 附件
口径说明、样本边界与参考文献索引。
";

    let delivered = tool_deliver(
        &state,
        &id,
        &json!({
            "form": "report",
            "reportType": "industry-credit",
            "title": "光伏行业银行信贷分析报告",
            "resultIds": [result_id],
            "polishedMarkdown": polished,
            "note": "光伏行业银行信贷分析报告已生成"
        }),
    )
    .expect("industry-credit report delivery must succeed through unified pipeline");
    assert_eq!(delivered["form"], "report");
    assert!(
        delivered["artifactVersionId"]
            .as_str()
            .is_some_and(|v| !v.is_empty()),
        "delivered report must persist an artifact version: {delivered}"
    );
}


/// Build one resolvable claim per `{{claim:...}}` selector used by the saved
/// draft, so the replay exercises rendering instead of hard-coding dozens of
/// metric names.
fn replay_claims(draft: &str, evidence_id: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut rest = draft;
    while let Some(start) = rest.find("{{claim:") {
        let tail = &rest[start + "{{claim:".len()..];
        let Some(end) = tail.find("}}") else { break };
        let raw = tail[..end].trim();
        rest = &tail[end..];
        let selector = raw.split('!').next().unwrap_or(raw);
        let (selector, scope) = selector
            .rsplit_once('#')
            .map(|(m, s)| (m, Some(s)))
            .unwrap_or((selector, None));
        let (metric, period) = selector
            .rsplit_once('@')
            .map(|(m, p)| (m, Some(p)))
            .unwrap_or((selector, None));
        if !seen.insert(raw.to_string()) {
            continue;
        }
        out.push(json!({
            "metric": metric,
            "value": 5.0,
            "unit": "",
            "entity": "全国",
            "period": period.unwrap_or("2025"),
            "scope": scope.unwrap_or("全国"),
            "evidenceId": evidence_id
        }));
    }
    out
}

/// End-to-end replay of a real industry run: seven nodes (five of them pinned to
/// enterprise preset modules), one section list that reuses a result twice, and
/// the 12.5k-character draft the model actually produced. Before the unified
/// relaxations this delivery failed with TEMPLATE_SECTION_MAPPING_UNKNOWN and a
/// false SHAPE_SEQUENCE_ORDER; it must now publish a document.
#[test]
fn replay_real_industry_run_delivers_the_saved_draft() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let draft = std::fs::read_to_string(root.join("testdata/replay-industry-report.md")).unwrap();
    let slots: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("testdata/replay-industry-sections.json")).unwrap())
            .unwrap();

    let (state, id) = setup("bank-credit-research", "replay_industry_run");
    main_execution(&state, &id);
    let nodes = json!([
        {"nodeId":"industry_cycle","title":"行业景气与周期","assignee":"industry-analyst"},
        {"nodeId":"industry_compete","title":"产业链竞争格局","assignee":"industry-analyst"},
        {"nodeId":"financial_industry","title":"行业财务健康度","assignee":"financial-analyst"},
        {"nodeId":"operations_industry","title":"供应链与账期","assignee":"operations-analyst"},
        {"nodeId":"risk_industry","title":"风险识别与预警","assignee":"risk-analyst"},
        {"nodeId":"sensitivity","title":"趋势与压力展望","assignee":"financial-analyst"},
        {"nodeId":"strategy","title":"银行授信策略","assignee":"credit-generalist"}
    ]);
    let mut planned = nodes.clone();
    for (index, node) in planned.as_array_mut().unwrap().iter_mut().enumerate() {
        // credit-generalist is the declared fallback role: it must justify why no
        // specialist matched (no dedicated guarantee/limit role exists).
        node["ownerBasis"] = json!("specialist");
        node["decisionReason"] = if index == 6 {
            json!("行业授信策略与客户分层无专属角色，按构建兜底规则交由兜底专业角色")
        } else {
            json!("按行业报告模块分工")
        };
        node["scope"] = json!("光伏行业 2025 年信贷分析");
        if index == 6 {
            node["candidateRoles"] = json!([{
                "role": "credit-generalist",
                "fit": "fit",
                "note": "行业授信策略无专属具名角色，由兜底专业角色承担"
            }]);
        }
        node["standards"] = json!([{
            "id": format!("STD-REPLAY-{index}"),
            "title": format!("行业模块 {index}"),
            "requirement": "按模板给出该章结论与数据"
        }]);
    }
    tool_plan(&state, &id, &json!({"nodes": planned})).unwrap();
    // Five nodes carry an enterprise preset moduleId, exactly like the live run.
    for (node, module) in [
        ("industry_cycle", "industry"),
        ("financial_industry", "financial"),
        ("operations_industry", "operations"),
        ("risk_industry", "risk"),
        ("sensitivity", "sensitivity"),
    ] {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE task_specs SET basis=json_set(basis,'$.moduleId',?) WHERE task_id=? AND node_id=?",
                    params![module, id.task_id, node],
                )?;
                Ok(())
            })
            .unwrap();
    }

    let mut result_ids: Vec<String> = Vec::new();
    for (index, (node, role)) in [
        ("industry_cycle", "industry-analyst"),
        ("industry_compete", "industry-analyst"),
        ("financial_industry", "financial-analyst"),
        ("operations_industry", "operations-analyst"),
        ("risk_industry", "risk-analyst"),
        ("sensitivity", "financial-analyst"),
        ("strategy", "credit-generalist"),
    ]
    .iter()
    .enumerate()
    {
        let execution = format!("exec_replay_{index}");
        let digest = node_standard(&state, &id.task_id, node);
        child_execution(&state, &id.task_id, &execution, role, node, &digest);
        let child = ExecIdentity {
            execution_id: execution.clone(),
            role: (*role).into(),
            ..id.clone()
        };
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            &execution,
            &format!("f_replay_{index}"),
            &format!("ev_replay_{index}"),
            "industry.metrics.national_pv_curtailment_rate",
        );
        // The saved draft cites many figures; every adopted finding must carry the
        // same resolvable claim set so the placeholders can be rendered.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE findings SET claims=? WHERE id=?",
                    params![
                        serde_json::to_string(&replay_claims(&draft, &format!("ev_replay_{index}")))?,
                        format!("f_replay_{index}")
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        let submitted = tool_submit_result(
            &state,
            &child,
            &json!({
                "summary": format!("{node} 行业模块结论"),
                "content": {"body": "光伏行业处于产能出清周期，整体评级为橙色，弃光率处于临界位置。"},
                "standardResponses": [{
                    "standardId": format!("STD-REPLAY-{index}"),
                    "status": "met",
                    "location": "正文",
                    "findingRefs": [finding]
                }]
            }),
        )
        .unwrap_or_else(|error| panic!("{node} submission failed: {error}"));
        let result_id = submitted["resultId"].as_str().unwrap().to_string();
        tool_review_result(
            &state,
            &id,
            &json!({
                "resultId": result_id,
                "decision": "accept",
                "standardReviews": [{
                    "standardId": format!("STD-REPLAY-{index}"),
                    "verdict": "pass",
                    "basis": "证据与口径一致"
                }]
            }),
        )
        .unwrap_or_else(|error| panic!("{node} review failed: {error}"));
        result_ids.push(result_id);
    }

    let sections: Vec<Value> = slots
        .as_array()
        .unwrap()
        .iter()
        .map(|slot| {
            json!({
                "title": slot["title"],
                "resultIds": [result_ids[slot["slot"].as_u64().unwrap() as usize].clone()]
            })
        })
        .collect();

    let delivered = tool_deliver(
        &state,
        &id,
        &json!({
            "form": "report",
            "reportType": "industry-credit",
            "title": "光伏行业银行信贷分析报告",
            "resultIds": result_ids,
            "sections": sections,
            "polishedMarkdown": draft
        }),
    )
    .expect("replayed industry draft must be published through the unified pipeline");
    assert!(
        delivered["artifactVersionId"]
            .as_str()
            .is_some_and(|v| !v.is_empty()),
        "delivery must persist a downloadable artifact: {delivered}"
    );
}

// ---- Multi-round immutability (docs/multi-turn-immutability-and-pi-rpc-plan.md)

fn send_round_request(state: &AppState, id: &ExecIdentity, mid: &str) {
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO messages(id,task_id,session_id,execution_id,sender,role,content,created_at) VALUES (?,?,'s',?,'user','user',?,?)",
                params![mid, id.task_id, id.execution_id, format!("新一轮问题：{mid}"), now()],
            )?;
            Ok(())
        })
        .unwrap();
}

fn round_deliverable_status(state: &AppState, id: &str) -> String {
    state
        .db
        .read(|c| {
            c.query_row(
                "SELECT status FROM deliverables WHERE id=?",
                params![id],
                |r| r.get(0),
            )
        })
        .unwrap()
}

fn result_review_state(state: &AppState, result_id: &str) -> String {
    state
        .db
        .read(|c| {
            c.query_row(
                "SELECT review_state FROM execution_results WHERE id=?",
                params![result_id],
                |r| r.get(0),
            )
        })
        .unwrap()
}

#[test]
fn new_round_keeps_prior_round_accepted_results_and_its_report_ready() {
    let (state, id) = setup("food-cold-chain", "w5_round_isolation");
    main_execution(&state, &id);
    send_round_request(&state, &id, "round_one_request");
    let first_module = w5_food_module(&state, &id);
    let first_doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"第一轮冷链验收报告","resultIds":[first_module["resultId"]]}),
    )
    .unwrap();
    let first_deliverable = first_doc["deliverableId"].as_str().unwrap().to_string();
    let first_artifact = first_doc["artifactVersionId"].as_str().unwrap().to_string();
    assert_eq!(round_deliverable_status(&state, &first_deliverable), "READY");

    send_round_request(&state, &id, "round_two_request");

    // 轮 2 尚未出稿：执行图不能挂出轮 1 的复核节点。
    assert!(
        crate::snapshot::report_review_state(&state.db.read_conn(), &id.task_id)
            .unwrap()
            .is_none(),
        "an unfinished round must not inherit the previous round's review node"
    );
    // 但成果目录是交付自己的状态：轮 1 的报告仍显示“待复核”，
    // 不因新轮开始而被改写成任何别的状态。
    let pending = crate::delivery_view::overview_conn(
        &state.db.read_conn(),
        &id.task_id,
        Some(&first_deliverable),
    )
    .unwrap();
    assert_eq!(
        pending["selected"]["reviewState"], "pending",
        "第一轮报告的待复核状态在第二轮开始后必须保持不变"
    );

    // 轮 2 用同一节点标识继续工作；轮 1 的已验收结果不得被替代或作废。
    let second_module = w5_food_module(&state, &id);
    let second_doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"第二轮冷链验收报告","resultIds":[second_module["resultId"]]}),
    )
    .unwrap();
    let second_artifact = second_doc["artifactVersionId"].as_str().unwrap().to_string();
    assert_ne!(
        first_artifact, second_artifact,
        "每轮报告必须拥有独立 artifacts 身份"
    );
    assert_eq!(
        result_review_state(&state, first_module["resultId"].as_str().unwrap()),
        "ACCEPTED"
    );
    assert_eq!(round_deliverable_status(&state, &first_deliverable), "READY");
    assert_eq!(
        round_deliverable_status(&state, second_doc["deliverableId"].as_str().unwrap()),
        "READY"
    );

    let versions = crate::delivery_view::versions(&state.db.read_conn(), &id.task_id).unwrap();
    let first_series = versions
        .iter()
        .find(|v| v["artifactVersionId"] == first_artifact.as_str())
        .map(|v| v["seriesId"].clone());
    let second_series = versions
        .iter()
        .find(|v| v["artifactVersionId"] == second_artifact.as_str())
        .map(|v| v["seriesId"].clone());
    assert!(first_series.is_some() && second_series.is_some());
    assert_ne!(first_series, second_series, "两轮报告必须并列成两个成果系列");

    // 轮 2 开工后仍可回头确认轮 1 的报告。
    crate::real::verify_delivery_artifact(&state, &id.task_id, &first_artifact)
        .expect("an earlier round's delivery must stay readable after a later round moves on");
    crate::runtime::confirm_report(&state, &id.task_id, "user_test", &first_artifact).unwrap();
    assert_eq!(round_deliverable_status(&state, &first_deliverable), "DELIVERED");
    assert_eq!(
        round_deliverable_status(&state, second_doc["deliverableId"].as_str().unwrap()),
        "READY",
        "确认轮 1 不得改变轮 2 的复核状态"
    );
    // 确认只会追加一条审计事件：轮 1 由“待复核”变为“已确认”，
    // 复核人与时间可回溯，正文本身不做任何改写。
    let confirmed = crate::delivery_view::overview_conn(
        &state.db.read_conn(),
        &id.task_id,
        Some(&first_deliverable),
    )
    .unwrap();
    assert_eq!(confirmed["selected"]["reviewState"], "confirmed");
    assert_eq!(confirmed["selected"]["confirmedBy"]["actorId"], "user_test");
    assert!(
        crate::snapshot::report_review_state(&state.db.read_conn(), &id.task_id)
            .unwrap()
            .is_none_or(|review| review["versionId"] != first_artifact.as_str()),
        "确认历史轮次不得在最新轮次里伪造一个复核节点"
    );
}

#[test]
fn delivered_results_from_an_earlier_round_stay_delivered_in_a_new_round() {
    let (state, id) = setup("food-cold-chain", "w5_round_consumption");
    main_execution(&state, &id);
    send_round_request(&state, &id, "round_one_request");
    let module = w5_food_module(&state, &id);
    let result_id = module["resultId"].as_str().unwrap().to_string();
    tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"第一轮冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    assert!(
        !goal_completion::unconsumed_results(&state, &id.task_id)
            .unwrap()
            .contains(&result_id),
        "第一轮的交付已经使用了这个结果"
    );

    // A later question must not turn already-delivered work back into an
    // outstanding obligation: that list is what wakes main and makes it answer
    // the same question twice.
    send_round_request(&state, &id, "round_two_request");
    assert!(
        goal_completion::unconsumed_results(&state, &id.task_id)
            .unwrap()
            .is_empty(),
        "上一轮已交付的结果在新一轮里仍然算已交付，不再列入待办"
    );
}

#[test]
fn global_requirement_change_cannot_rewrite_a_delivered_round() {
    let (state, id) = setup("food-cold-chain", "w5_round_global_rework");
    main_execution(&state, &id);
    send_round_request(&state, &id, "round_one_request");
    let module = w5_food_module(&state, &id);
    let doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"第一轮冷链验收报告","resultIds":[module["resultId"]]}),
    )
    .unwrap();
    send_round_request(&state, &id, "round_two_request");

    let rejected = tool_apply_requirement(
        &state,
        &id,
        &json!({"content":"整体口径调整","scope":"global","changeKind":"requirement"}),
    )
    .unwrap_err();
    assert!(
        rejected.to_string().contains("af_plan"),
        "closed round must open a new plan instead of being reworked: {rejected}"
    );
    assert_eq!(
        result_review_state(&state, module["resultId"].as_str().unwrap()),
        "ACCEPTED"
    );
    assert_eq!(
        round_deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
        "READY"
    );
}

#[test]
fn pi_session_resumes_only_when_a_session_file_exists() {
    let dir = std::env::temp_dir().join(format!(
        "af-session-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!session_has_history(&dir));
    std::fs::write(dir.join("session.jsonl"), "{}").unwrap();
    assert!(session_has_history(&dir));
    std::fs::remove_dir_all(&dir).unwrap();
}
