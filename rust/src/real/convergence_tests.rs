#[test]
fn convergence_revision_preserves_standards_and_unaffected_work() {
    let (state, id) = setup("credit-build-validation", "convergence_local_revision");
    main_execution(&state, &id);
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[task_node("a"),task_node("b")]}),
    )
    .unwrap();
    let mut results = Vec::new();
    for node in ["a", "b"] {
        let digest = node_standard(&state, &id.task_id, node);
        let exec = format!("child_{node}");
        child_execution(
            &state,
            &id.task_id,
            &exec,
            "financial-analyst",
            node,
            &digest,
        );
        let child = ExecIdentity {
            execution_id: exec,
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let result =
            tool_submit_result(&state, &child, &quote_submission("Evidence-backed result"))
                .unwrap();
        accept_standard(&state, &id, &result).unwrap();
        results.push(result);
    }
    let before = task_row(&state.db, &id.task_id).unwrap();
    let digest = node_standard(&state, &id.task_id, "a");
    let no_change=tool_apply_requirement(&state,&id,&json!({"changeKind":"presentation","scope":"nodes","affectedNodes":["a"],"content":"调整图示"})).unwrap();
    assert_eq!(no_change["changed"], false);
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["plan_version"],
        before["plan_version"]
    );
    let missing_kind = tool_apply_requirement(
        &state,
        &id,
        &json!({"scope":"nodes","affectedNodes":["a"],"content":"调整图示"}),
    );
    assert!(missing_kind.is_err());
    tool_apply_requirement(&state,&id,&json!({"changeKind":"revision","scope":"nodes","affectedNodes":["a"],"content":"修正业务内容，验收要求不变"})).unwrap();
    let after = task_row(&state.db, &id.task_id).unwrap();
    assert_eq!(after["requirement_version"], before["requirement_version"]);
    assert_eq!(node_standard(&state, &id.task_id, "a"), digest);
    let conn = state.db.read_conn();
    assert_eq!(
        current_node_status(&conn, &id.task_id, "a")
            .unwrap()
            .as_deref(),
        Some("PENDING")
    );
    assert_eq!(
        valid_result_for_node(&conn, &id.task_id, "b")
            .unwrap()
            .unwrap()["id"],
        results[1]["resultId"]
    );
}

#[test]
fn convergence_cosmetic_revision_keeps_downstream_but_data_change_does_not() {
    let (state, id) = setup("credit-build-validation", "convergence_cosmetic_revision");
    main_execution(&state, &id);
    let mut b = task_node("b");
    b["deps"] = json!(["a"]);
    tool_plan(&state, &id, &json!({"nodes":[task_node("a"),b]})).unwrap();
    let submit_a = |exec: &str, kind: &str, value: i64| {
        let digest = node_standard(&state, &id.task_id, "a");
        child_execution(&state, &id.task_id, exec, "financial-analyst", "a", &digest);
        let child = ExecIdentity {
            execution_id: exec.into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let mut args = quote_submission("Evidence-backed result");
        args["content"] = json!({"body":"Evidence-backed result","charts":[{"type":kind,"title":"观测","series":[{"name":"观测","data":[value]}]}]});
        let result = tool_submit_result(&state, &child, &args).unwrap();
        accept_standard(&state, &id, &result).unwrap();
        result
    };
    let a1 = submit_a("a1", "bar", 1);
    let digest = node_standard(&state, &id.task_id, "b");
    child_execution(&state, &id.task_id, "b1", "financial-analyst", "b", &digest);
    let b_child = ExecIdentity {
        execution_id: "b1".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let br = tool_submit_result(&state, &b_child, &quote_submission("Downstream result")).unwrap();
    accept_standard(&state, &id, &br).unwrap();
    let a2 = submit_a("a2", "line", 1);
    assert_ne!(a1["resultId"], a2["resultId"]);
    {
        let conn = state.db.read_conn();
        let b = valid_result_for_node(&conn, &id.task_id, "b")
            .unwrap()
            .expect("cosmetic change invalidated B");
        assert_eq!(b["id"], br["resultId"]);
        let deps = result_dependency_refs(&b);
        assert_eq!(
            deps[0]["resultId"], a1["resultId"],
            "audit history was rewritten"
        );
        verify_dependency_refs(&conn, &id.task_id, &deps).unwrap();
    }
    submit_a("a3", "line", 2);
    assert!(
        valid_result_for_node(&state.db.read_conn(), &id.task_id, "b")
            .unwrap()
            .is_none()
    );
}

#[test]
fn rotating_delivery_failure_classes_still_stop_the_loop() {
    let (state, id) = setup("credit-build-validation", "convergence_rotating_failures");
    main_execution(&state, &id);
    // 每一类的首次失败都算“新问题”，只有总量闸门能拦住这种轮换。
    // 使用多于 DELIVERY_ATTEMPT_LIMIT 个互不相同的确定性失败类别，确保命中的是总量闸门而非重复指纹。
    let classes = [
        "REPORT_DATA_INVALID：图表甲缺少依据",
        "DELIVERY_MODULES_INCOMPLETE：文档交付受阻",
        "ASSEMBLY_INVALIDATED：装配已失效",
        "模块正文/表格包含未经确认的数字：116",
        "正文包含未经核实的数字：249",
        "allowedLiterals 的 identifier 值“116”格式无效",
        "calculation 交付必须引用已验收/已核验的计算结果",
        "图表渲染缺少坐标轴单位",
        "文档交付正文为空",
    ];
    assert!(classes.len() > convergence::DELIVERY_ATTEMPT_LIMIT as usize);
    let mut blocked_at = None;
    for (index, error) in classes.iter().enumerate() {
        if convergence::record_delivery_failure(&state, &id, error).unwrap() {
            blocked_at = Some(index + 1);
            break;
        }
    }
    assert_eq!(
        blocked_at,
        Some(convergence::DELIVERY_ATTEMPT_LIMIT as usize),
        "rotating failure classes must stop at the total-attempt limit"
    );
    let task = task_row(&state.db, &id.task_id).unwrap();
    assert_eq!(task["status"], "NEEDS_ATTENTION");
    let exec = super::execution_row(&state.db, &id.execution_id).unwrap();
    assert_eq!(exec["run_state"], "DELIVERY_BLOCKED");
}

#[test]
fn convergence_stops_identical_delivery_failures_and_honors_recovery_boundary() {
    let (state, id) = setup("credit-build-validation", "convergence_retry_budget");
    main_execution(&state, &id);
    assert!(!convergence::record_delivery_failure(&state, &id, "connection reset").unwrap());
    assert!(!convergence::record_delivery_failure(
        &state,
        &id,
        "REPORT_DATA_INVALID：图表甲缺少依据"
    )
    .unwrap());
    assert!(convergence::record_delivery_failure(
        &state,
        &id,
        "REPORT_DATA_INVALID：图表甲仍缺少依据"
    )
    .unwrap());
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "NEEDS_ATTENTION"
    );
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "DELIVERY_BLOCKED"
    );
    let snapshot = crate::snapshot::build_task_view(
        &state.db,
        &id.task_id,
        "user_test",
        vec!["operate".into()],
        true,
    )
    .unwrap();
    let main = snapshot["executions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id.execution_id)
        .unwrap();
    assert_eq!(main["stage"], "DELIVERY_BLOCKED");
    assert!(main["error"].as_str().unwrap().contains("具体问题"));
    let pending: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING'",
                params![id.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(
        pending, 0,
        "internal report failure was sent to user as a confirmation question"
    );
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET status='ACTIVE' WHERE id=?",
                params![id.task_id],
            )?;
            tx.audit(
                &id.task_id,
                None,
                Actor::user("test"),
                "task.recovered",
                json!({}),
            )?;
            Ok(())
        })
        .unwrap();
    assert!(!convergence::record_delivery_failure(
        &state,
        &id,
        "REPORT_DATA_INVALID：图表甲缺少依据"
    )
    .unwrap());
}

#[test]
#[ignore = "requires offline task database in AF_REPORT_TEST_DB"]
fn convergence_saved_task_report_preflight() {
    let path = std::env::var("AF_REPORT_TEST_DB").unwrap();
    let task = std::env::var("AF_REPORT_TEST_TASK").unwrap();
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let (_, refs) = assembly_adoption(&conn, &task)
        .unwrap()
        .expect("task does not have current applicable modules");
    assert_eq!(refs.len(), 8);
    let mut sections = Vec::new();
    let mut notices = Vec::new();
    for item in &refs {
        let row = get_json(
            &conn,
            "SELECT * FROM execution_results WHERE id=?",
            params![item["resultId"].as_str().unwrap()],
        )
        .unwrap()
        .unwrap();
        let (_, candidate) = verified_candidate(&conn, &task, &row).unwrap();
        let candidate = candidate.unwrap();
        result_basis_applicable(&conn, &task, &row).unwrap();
        let (markdown, warnings) = crate::delivery::render_module(
            &candidate["content"],
            &candidate_render_claims(&candidate),
        )
        .unwrap();
        assert!(markdown.contains(&crate::delivery::body_markdown(
            &candidate["content"]["body"]
        )));
        sections.push((
            item["sectionKey"].as_str().unwrap_or("章节").to_string(),
            markdown,
        ));
        notices.extend(warnings);
    }
    let full = crate::delivery::assemble_markdown("离线报告组装验证", &sections, &refs, &[]);
    assert!(full.chars().count() > 10000);
    let output = std::env::var("AF_REPORT_TEST_OUTPUT").unwrap();
    std::fs::write(output, full).unwrap();
    // Reproduce both the double-period selector and percent/ratio failures
    // directly from historical immutable candidates, without reviving them.
    for rid in ["res_19e8b827d292", "res_cb1a56a5f587", "res_b09c644e12bb"] {
        let row = get_json(
            &conn,
            "SELECT * FROM execution_results WHERE id=? AND task_id=?",
            params![rid, task],
        )
        .unwrap()
        .unwrap();
        let (_, candidate) = verified_candidate(&conn, &task, &row).unwrap();
        let candidate = candidate.unwrap();
        let (md, warnings) = crate::delivery::render_module(
            &candidate["content"],
            &candidate_render_claims(&candidate),
        )
        .unwrap();
        assert!(!md.is_empty());
        println!(
            "historical renderer regression {rid}: passed, {} presentation fallbacks",
            warnings.len()
        );
    }
    println!(
        "current report: {} modules, {} presentation fallbacks",
        sections.len(),
        notices.len()
    );
}

#[test]
fn convergence_preflight_reports_all_missing_bindings_before_acceptance() {
    let (state, main, child) = dispatch_fixture("convergence_preflight");
    let mut args = quote_submission("完整正文");
    args["content"] = json!({"body":"完整正文","charts":[
        {"title":"偿债图","series":[{"metric":"missing.debt"}]},
        {"title":"现金流图","series":[{"metric":"missing.cash"}]}]});
    let error = tool_submit_result(&state, &child, &args)
        .unwrap_err()
        .to_string();
    assert!(error.contains("偿债图") && error.contains("现金流图"));
    let count: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM execution_results WHERE task_id=?",
                params![main.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn node_preview_preserves_saved_content_without_changing_review_or_task() {
    let (state,main,child)=dispatch_fixture("node_preview");
    let mut args=quote_submission("成果摘要");
    args["content"]=json!({"body":"## 主要结论\n\n**已核对**原始资料。", "tables":[{"columns":["事项","结论"],"rows":[["材料范围","见原文"]]}]});
    let result=tool_submit_result(&state,&child,&args).unwrap();
    let rid=result["resultId"].as_str().unwrap();
    let before=task_row(&state.db,&main.task_id).unwrap();
    let preview=preview_result(&state,&main.task_id,rid).unwrap();
    assert!(preview["markdown"].as_str().unwrap().contains("**已核对**"));
    assert!(preview["markdown"].as_str().unwrap().contains("材料范围"));
    assert_eq!(task_row(&state.db,&main.task_id).unwrap(),before);
    assert!(preview_result(&state,"another_task",rid).is_err());
    let digest=node_standard(&state,&main.task_id,"n");
    child_execution(&state,&main.task_id,"revision_preview","financial-analyst","n",&digest);
    let child2=ExecIdentity{execution_id:"revision_preview".into(),..child};
    tool_submit_result(&state,&child2,&quote_submission("修订后的正文")).unwrap();
    assert_eq!(preview_result(&state,&main.task_id,rid).unwrap()["markdown"],preview["markdown"],"history preview must not switch to the newest result");

}

#[test]
fn graph_batch_applicability_matches_individual_reads_and_expires_on_revision() {
    let (state, id) = setup("credit-build-validation", "graph_batch_applicability");
    tool_plan(&state, &id, &json!({"nodes":[
        own_node("a", &[]), own_node("b", &["a"]),
        own_node("c", &["a"]), own_node("d", &["b", "c"]), own_node("e", &[])
    ]})).unwrap();
    let mut ids = Vec::new();
    for node in ["a", "b", "c", "d", "e"] {
        let result = seed_legacy_self_result(&state, &id, &json!({
            "nodeId":node,"summary":format!("完成 {node}"),"content":{"body":format!("{node} 内容")}
        })).unwrap();
        ids.push(result["resultId"].as_str().unwrap().to_string());
    }
    let check = || {
        let conn = state.db.read_conn();
        let refs: Vec<_> = ids.iter().map(String::as_str).collect();
        let batch = result_applicabilities(&conn, &id.task_id, &refs);
        let reversed = result_applicabilities(&conn, &id.task_id, &refs.iter().rev().copied().collect::<Vec<_>>());
        assert_eq!(batch, reversed, "shared subtrees must not depend on iteration order");
        for result in &ids {
            assert_eq!(batch[result], result_applicability(&conn, &id.task_id, result).unwrap());
        }
        batch
    };
    assert!(check().values().all(|(valid, _)| *valid));
    seed_legacy_self_result(&state, &id, &json!({
        "nodeId":"a","summary":"修订 a","content":{"body":"a 修订内容"}
    })).unwrap();
    let after = check();
    for result in &ids[..4] { assert!(!after[result].0, "revision invalidates old upstream and all dependants"); }
    assert!(after[&ids[4]].0, "independent branch stays valid");
}

#[test]
fn delivery_workspace_reads_frozen_findings_and_does_not_substitute_changed_evidence() {
    let (state,id)=setup("food-cold-chain","delivery_workspace_frozen");
    main_execution(&state,&id);
    let module=w5_food_module(&state,&id);
    tool_deliver(&state,&id,&json!({"form":"document","title":"验收报告","resultIds":[module["resultId"]]})).unwrap();
    let overview=crate::delivery_view::overview(&state.db,&id.task_id,None).unwrap();
    assert_eq!(overview["sections"][0]["accepted"],true);
    let version=overview["selected"]["id"].as_str().unwrap();
    let before=crate::delivery_view::basis(&state.db,&id.task_id,version,0).unwrap();
    let finding=before["findings"][0]["id"].as_str().unwrap();
    let evidence=before["findings"][0]["evidence"][0]["id"].as_str().unwrap();
    let cursor=overview["cursor"].clone();
    state.db.write(|tx| {
        tx.tx.execute("UPDATE findings SET statement='后来修改的结论' WHERE id=?",params![finding])?;
        tx.tx.execute("UPDATE evidence SET quote='后来替换的证据',digest='different' WHERE id=?",params![evidence])?;
        Ok(())
    }).unwrap();
    let after=crate::delivery_view::basis(&state.db,&id.task_id,version,0).unwrap();
    assert_eq!(after["findings"][0]["statement"],before["findings"][0]["statement"]);
    assert_eq!(after["findings"][0]["claims"],before["findings"][0]["claims"]);
    assert_eq!(after["findings"][0]["evidence"][0]["unavailable"],true);
    assert!(after["findings"][0]["evidence"][0]["quote"].is_null());
    assert_eq!(crate::delivery_view::overview(&state.db,&id.task_id,None).unwrap()["cursor"],cursor);
}
