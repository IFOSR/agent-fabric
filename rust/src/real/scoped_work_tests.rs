fn focused_case(name: &str) -> (AppState, ExecIdentity, ExecIdentity) {
    let (state, id) = setup("credit-build-validation", name);
    let node = json!({"nodeId":"compare","title":"按用户问题比较","assignee":"financial-analyst","ownerBasis":"specialist","decisionReason":"仅比较用户指定内容","deps":[],"standards":[
        {"id":"QUESTION-A","requirement":"说明比较口径"},{"id":"QUESTION-B","requirement":"说明结论边界"}]});
    tool_plan(&state,&id,&json!({"workProtocol":"scoped-v1","deliveryScope":"focused","scopeReason":"仅回答本次比较问题，不要求完整评价","nodes":[node]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "compare");
    child_execution(
        &state,
        &id.task_id,
        "exec_focused",
        "financial-analyst",
        "compare",
        &digest,
    );
    let child = ExecIdentity {
        execution_id: "exec_focused".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    (state, id, child)
}

fn focused_submission(state: &AppState, child: &ExecIdentity) -> Value {
    let finding = confirmed_metric(
        state,
        &child.task_id,
        &child.execution_id,
        "scoped_fact",
        "scoped_evidence",
        "financials.metrics.current_ratio.latest",
    );
    tool_submit_result(state,child,&json!({"summary":"双方采用一致比较口径。结论只适用于本次问题。","content":{"body":"双方采用一致比较口径。\n结论只适用于本次问题。","tables":[{"title":"保留表格","columns":["事项","说明"],"rows":[["原件","已核对"]]}]},"standardResponses":[
        {"standardId":"QUESTION-A","status":"met","quote":"双方采用一致比较口径","location":"正文首段","findingRefs":[finding]},
        {"standardId":"QUESTION-B","status":"met","quote":"结论只适用于本次问题","location":"正文末段"}]})).unwrap()
}

#[test]
fn focused_answer_delivers_accepted_work_without_complete_domain_module() {
    let (state, id, child) = focused_case("scoped_answer");
    let result = focused_submission(&state, &child);
    let repeated_submit = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"扫描提示后擅自重交","content":{"body":"替换待审正文"}}),
    )
    .unwrap();
    assert_eq!(repeated_submit["resultId"], result["resultId"]);
    assert_eq!(repeated_submit["reused"], true);
    let count: i64 = state
        .db
        .read_conn()
        .query_row(
            "SELECT COUNT(*) FROM execution_results WHERE task_id=?",
            params![id.task_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "pending review must retain a stable candidate");
    assert!(tool_deliver(&state,&id,&json!({"form":"answer","text":"双方采用一致比较口径。","resultIds":[result["resultId"]]})).is_err(),"unreviewed work cannot deliver");
    tool_review_result(&state,&id,&json!({"resultId":result["resultId"],"decision":"accept","standardReviews":[
        {"standardId":"QUESTION-A","verdict":"pass","basis":"口径已经核对"},{"standardId":"QUESTION-B","verdict":"pass","basis":"范围与问题一致"}]})).unwrap();
    let delivery=tool_deliver(&state,&id,&json!({"form":"answer","text":"双方采用一致比较口径。结论只适用于本次问题。","resultIds":[result["resultId"]]})).unwrap();
    assert_eq!(delivery["status"], "DELIVERED");
    assert!(tool_deliver(&state, &id, &json!({"form":"answer","text":"不能省略结果"})).is_err());
    assert!(
        tool_deliver(
            &state,
            &id,
            &json!({"form":"document","resultIds":[result["resultId"]]})
        )
        .is_err(),
        "focused work is not a complete report"
    );
    let repeated = tool_delegate(
        &state,
        &id,
        &json!({"nodeId":"compare","role":"financial-analyst","goal":"重复研究"}),
    )
    .unwrap();
    assert_eq!(repeated["resultId"], result["resultId"]);
    assert_eq!(repeated["reused"], true);
}

#[test]
fn targeted_revision_inherits_unaffected_content_and_rejects_full_rewrite() {
    let (state, id, child) = focused_case("scoped_revision");
    let result = focused_submission(&state, &child);
    let row = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM execution_results WHERE id=?",
                params![result["resultId"].as_str().unwrap()],
            )
        })
        .unwrap()
        .unwrap();
    tool_review_result(&state,&id,&json!({"resultId":result["resultId"],"decision":"rework","reworkItems":[{
        "standardId":"QUESTION-B","location":"末段","issue":"说明须明确用途","expectedChange":"只补充适用说明","editTargets":[{"path":"/body","quote":"结论只适用于本次问题。"}]}]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "compare");
    child_execution(
        &state,
        &id.task_id,
        "exec_revision",
        "financial-analyst",
        "compare",
        &digest,
    );
    let reviser = ExecIdentity {
        execution_id: "exec_revision".into(),
        ..child
    };
    assert!(tool_submit_result(
        &state,
        &reviser,
        &json!({"summary":"重新写全文","content":{"body":"重写"}})
    )
    .is_err());
    let args = json!({"summary":"双方采用一致比较口径。结论仅用于当前问题的比较。","revision":{"baseResultId":result["resultId"],"candidateDigest":row["candidate_digest"],"changes":[{"item":0,"target":0,"value":"结论仅用于当前问题的比较。"}]},"standardResponses":[{"standardId":"QUESTION-B","status":"met","location":"末段","quote":"结论仅用于当前问题的比较"}]});
    let mut wrong = args.clone();
    wrong["revision"]["candidateDigest"] = json!("stale");
    assert!(tool_submit_result(&state, &reviser, &wrong).is_err());
    let mut wrong = args.clone();
    wrong["standardResponses"][0]["standardId"] = json!("QUESTION-A");
    assert!(tool_submit_result(&state, &reviser, &wrong).is_err());
    let revised = tool_submit_result(&state, &reviser, &args).unwrap();
    let new = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM execution_results WHERE id=?",
                params![revised["resultId"].as_str().unwrap()],
            )
        })
        .unwrap()
        .unwrap();
    let before: Value = serde_json::from_str(row["content"].as_str().unwrap()).unwrap();
    let after: Value = serde_json::from_str(new["content"].as_str().unwrap()).unwrap();
    assert_eq!(after["tables"], before["tables"]);
    assert_eq!(
        after["body"],
        "双方采用一致比较口径。\n结论仅用于当前问题的比较。"
    );
    assert_eq!(new["revision_of"], row["id"]);
    assert_eq!(
        new["finding_refs"], row["finding_refs"],
        "reuse confirmed facts rather than recalculate"
    );
    let frozen: Value = serde_json::from_str(new["frozen"].as_str().unwrap()).unwrap();
    let old_frozen: Value = serde_json::from_str(row["frozen"].as_str().unwrap()).unwrap();
    assert_eq!(
        frozen["candidate"]["evidence"],
        old_frozen["candidate"]["evidence"]
    );
    assert_eq!(frozen["candidate"]["revision"]["baseResultId"], row["id"]);
    tool_review_result(&state,&id,&json!({"resultId":revised["resultId"],"decision":"accept","standardReviews":[
        {"standardId":"QUESTION-A","verdict":"pass","basis":"继承内容与原证据未变"},{"standardId":"QUESTION-B","verdict":"pass","basis":"仅修改末段，范围正确"}]})).unwrap();
}

#[test]
fn same_question_cannot_expand_research_or_downgrade_protocol() {
    let (state, id, _) = focused_case("scope_lock");
    state.db.write(|tx|{
        tx.tx.execute("INSERT INTO messages(id,task_id,session_id,sender,role,content,created_at) VALUES ('scope_msg',?,'s','user','user','只问比较',?)",params![id.task_id,now()])?;
        tx.tx.execute("UPDATE plan_versions SET source_message_id='scope_msg' WHERE task_id=?",params![id.task_id])?;
        Ok(())
    }).unwrap();
    let expanded = json!({"workProtocol":"scoped-v1","deliveryScope":"focused","scopeReason":"为了交付扩大范围","nodes":[{"nodeId":"compare","moduleId":"liquidity","assignee":"financial-analyst","deps":[]}]});
    let error = tool_plan(&state, &id, &expanded).unwrap_err();
    assert!(error.to_string().contains("TASK_SCOPE_LOCKED"), "{error}");
    let spec = current_spec(&state.db.read_conn(), &id.task_id, "compare")
        .unwrap()
        .unwrap();
    assert_eq!(spec.standards.len(), 2);
    let mut legacy = spec.clone();
    legacy
        .basis
        .as_object_mut()
        .unwrap()
        .remove("revisionPolicy");
    legacy.standard_digest = crate::task_contract::standard_digest(&legacy);
    legacy.contract_id =
        crate::task_contract::contract_id(&id.task_id, &legacy.node_id, &legacy.standard_digest);
    assert!(
        scoped_work::preserve_question_scope(&state.db.read_conn(), &id.task_id, &[legacy])
            .is_err()
    );
}
