fn focused_case(name: &str) -> (AppState, ExecIdentity, ExecIdentity) {
    focused_case_with_delivery_flag(name, true)
}

fn focused_case_with_delivery_flag(name: &str, delivery_required: bool) -> (AppState, ExecIdentity, ExecIdentity) {
    let (state, id) = setup("credit-build-validation", name);
    let node = json!({"nodeId":"compare","title":"按用户问题比较","assignee":"financial-analyst","deliveryRequired":delivery_required,"ownerBasis":"specialist","decisionReason":"仅比较用户指定内容","deps":[],"standards":[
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

#[test]
fn focused_legacy_document_flag_still_requires_and_accepts_the_answer_result() {
    let (state, id, child) = focused_case_with_delivery_flag("focused_document_flag", false);
    let result = focused_submission(&state, &child);
    assert!(tool_deliver(&state, &id, &json!({"form":"answer","text":"尚未验收","resultIds":[result["resultId"]]})).is_err());
    goal_accept(&state, &id, &result);
    assert!(tool_deliver(&state, &id, &json!({"form":"answer","text":"不能省略专业结果"})).is_err());
    let delivered = tool_deliver(&state, &id, &json!({"form":"answer","text":"双方采用一致比较口径。结论只适用于本次问题。","resultIds":[result["resultId"]]})).unwrap();
    assert_eq!(delivered["taskStatus"], "DELIVERED");
    assert!(goal_completion::unconsumed_results(&state, &id.task_id).unwrap().is_empty());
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
    // Demand-driven topic plans without a preset `moduleId` can also deliver a
    // structured document/report covering all planned nodes (e.g. industry report).
    let topic_doc = tool_deliver(
        &state,
        &id,
        &json!({"form":"document","title":"专题比较报告","resultIds":[result["resultId"]]}),
    )
    .unwrap();
    assert_eq!(topic_doc["status"], "READY");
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
fn repeated_local_revisions_version_context_without_changing_standards() {
    let (state, id, _) = focused_case("revision_context_version");
    let original = current_spec(&state.db.read_conn(), &id.task_id, "compare").unwrap().unwrap();
    let requirement = state.db.requirement_version(&id.task_id).unwrap();
    for index in 1..=3 {
        let content = format!("第 {index} 次局部更正，保持原范围");
        let revision = apply_revision_plan(&state, &id.task_id, &content, &["compare".into()], false).unwrap();
        assert_eq!(revision.requirement_version, requirement);
        let current = current_spec(&state.db.read_conn(), &id.task_id, "compare").unwrap().unwrap();
        assert_eq!(current.standard_digest, original.standard_digest);
    }
    let entries = get_all_json(&state.db.read_conn(), "SELECT version,value,requirement_version FROM context_entries WHERE task_id=? AND key='requirement_change' ORDER BY version", params![id.task_id]).unwrap();
    assert_eq!(entries.len(), 3);
    for (index, entry) in entries.iter().enumerate() {
        assert_eq!(entry["version"], (index + 1) as i64);
        assert_eq!(entry["requirement_version"], requirement);
        assert!(entry["value"].as_str().unwrap().contains(&format!("第 {} 次", index + 1)));
    }
}

#[test]
fn replacement_recovers_retained_reference_ownership_from_revision_history() {
    let (state, id, child) = focused_case("retained_reference_ownership");
    let initial = focused_submission(&state, &child);
    let old = "scoped_fact";
    let new = confirmed_metric(&state, &id.task_id, &child.execution_id, "replacement_fact", "replacement_evidence", "financials.metrics.current_ratio.latest");
    let mut previous = initial;
    for (index, standard) in ["QUESTION-A", "QUESTION-B", "QUESTION-A"].iter().enumerate() {
        let row = w4_row(&state, previous["resultId"].as_str().unwrap());
        tool_review_result(&state, &id, &json!({"resultId":previous["resultId"],"decision":"rework","reworkItems":[{
            "standardId":standard,"location":"正文与依据","issue":"需要复核依据","expectedChange":"保留正文并更正引用","editTargets":[{"path":"/body","append":true}]}]})).unwrap();
        let execution = format!("ownership_revision_{index}");
        child_execution(&state, &id.task_id, &execution, "financial-analyst", "compare", &node_standard(&state,&id.task_id,"compare"));
        let reviser = ExecIdentity {execution_id:execution,..child.clone()};
        let mut args = json!({"summary":"双方采用一致比较口径。结论只适用于本次问题。",
            "revision":{"baseResultId":previous["resultId"],"candidateDigest":row["candidate_digest"],"changes":[]},
            "standardResponses":[{"standardId":standard,"status":"met","location":"正文","quote":"双方采用一致比较口径"}]});
        if index == 0 {
            // A response no longer lists the old fact, but top-level references
            // inherit it. The replacement is already present before replacing.
            args["findingRefs"] = json!([new]);
        } else {
            args["revision"]["findingReplacements"] = json!([{"from":old,"to":new}]);
        }
        if index == 1 {
            assert!(tool_submit_result(&state,&reviser,&args).unwrap_err().to_string().contains("未被退回部分"));
            // A rejected patch never becomes a candidate. Re-reviewing the same
            // unchanged base for the proper owner is represented in the fixture.
            state.db.write(|tx| { tx.tx.execute("UPDATE execution_results SET review_state='PENDING' WHERE id=?",params![previous["resultId"].as_str().unwrap()])?; Ok(()) }).unwrap();
            continue;
        }
        previous = tool_submit_result(&state,&reviser,&args).unwrap();
    }
    let row = w4_row(&state,previous["resultId"].as_str().unwrap());
    let refs: Vec<String> = serde_json::from_str(row["finding_refs"].as_str().unwrap()).unwrap();
    assert!(!refs.iter().any(|r|r==old));
    assert_eq!(refs.iter().filter(|r|**r==new).count(),1);
    assert_eq!(w4_row(&state, row["revision_of"].as_str().unwrap())["finding_refs"].as_str().unwrap().contains(old),true);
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

fn goal_question(state: &AppState, id: &ExecIdentity, mid: &str) {
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO messages(id,task_id,session_id,execution_id,sender,role,content,created_at) VALUES (?,?,'s',?,'user','user',?,?)",params![mid,id.task_id,id.execution_id,mid,now()])?;
        tx.tx.execute("UPDATE tasks SET status='ACTIVE' WHERE id=?",params![id.task_id])?;
        tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"message.user",json!({"messageId":mid}))?;
        Ok(())
    }).unwrap();
}

fn goal_accept(state: &AppState, id: &ExecIdentity, result: &Value) {
    tool_review_result(
        state,
        id,
        &json!({"resultId":result["resultId"],"decision":"accept","standardReviews":[
        {"standardId":"QUESTION-A","verdict":"pass","basis":"核对来源与口径"},
        {"standardId":"QUESTION-B","verdict":"pass","basis":"回答当前问题，边界明确"}]}),
    )
    .unwrap();
}

#[test]
fn goal_completion_two_questions_do_not_repeat_delivery_or_require_report() {
    let (state, id, child) = focused_case("goal_two_questions");
    main_execution(&state, &id);
    goal_question(&state, &id, "first_goal");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE plan_versions SET source_message_id='first_goal' WHERE task_id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let first = focused_submission(&state, &child);
    goal_accept(&state, &id, &first);
    let d1 = tool_deliver(
        &state,
        &id,
        &json!({"form":"answer","text":"双方采用一致比较口径。","resultIds":[first["resultId"]]}),
    )
    .unwrap();
    assert_eq!(d1["taskStatus"], "DELIVERED");
    assert!(goal_completion::unconsumed_results(&state, &id.task_id)
        .unwrap()
        .is_empty());
    goal_question(&state, &id, "second_goal");
    let node = json!({"nodeId":"peers","title":"后续独立问题","assignee":"financial-analyst","ownerBasis":"specialist","decisionReason":"按当前问题分工","deps":[],"standards":[{"id":"QUESTION-A","requirement":"比较口径"},{"id":"QUESTION-B","requirement":"边界"}]});
    tool_plan(&state,&id,&json!({"workProtocol":"scoped-v1","deliveryScope":"focused","scopeReason":"只回答新的问题","nodes":[node]})).unwrap();
    assert_eq!(
        state
            .db
            .read_conn()
            .query_row(
                "SELECT status FROM deliverables WHERE id=?",
                params![d1["deliverableId"].as_str().unwrap()],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "DELIVERED",
        "new plan must not invalidate an unrelated historical answer"
    );
    // Reproduce persisted state from the old server without silently rewriting history.
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE deliverables SET status='NEEDS_REVIEW' WHERE id=?",
                params![d1["deliverableId"].as_str().unwrap()],
            )?;
            Ok(())
        })
        .unwrap();
    child_execution(
        &state,
        &id.task_id,
        "peers_child",
        "financial-analyst",
        "peers",
        &node_standard(&state, &id.task_id, "peers"),
    );
    let peers = ExecIdentity {
        execution_id: "peers_child".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let result=tool_submit_result(&state,&peers,&json!({"summary":"当前问题已核对","content":{"body":"新的问题已核对，采用一致口径。结论仅用于当前问题。"},"standardResponses":[{"standardId":"QUESTION-A","status":"met","quote":"采用一致口径","location":"正文"},{"standardId":"QUESTION-B","status":"met","quote":"结论仅用于当前问题","location":"正文"}]})).unwrap();
    goal_accept(&state, &id, &result);
    assert_eq!(
        goal_completion::unconsumed_results(&state, &id.task_id).unwrap(),
        vec![result["resultId"].as_str().unwrap()]
    );
    let d2 = tool_deliver(
        &state,
        &id,
        &json!({"form":"answer","text":"新的问题已核对。","resultIds":[result["resultId"]]}),
    )
    .unwrap();
    assert_eq!(d2["taskStatus"], "DELIVERED");
    assert!(goal_completion::unconsumed_results(&state, &id.task_id)
        .unwrap()
        .is_empty());
    for text in ["换一种说法：新的问题已核对。", "再次确认：新的问题已核对。"]
    {
        let again = tool_deliver(
            &state,
            &id,
            &json!({"form":"answer","text":text,"resultIds":[result["resultId"]]}),
        )
        .unwrap();
        assert_eq!(again["deliverableId"], d2["deliverableId"]);
        assert_eq!(again["status"], "EXISTING");
    }
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET status='ACTIVE' WHERE id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    for _ in 0..4 {
        recover_execution_if_needed(&state, &id.task_id, &id.execution_id);
    }
    let snap =
        crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert_eq!(snap["completion"]["state"], "DELIVERED");
    assert_eq!(snap["completion"]["deliverableId"], d2["deliverableId"]);
    assert!(snap["completion"]["blockers"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        state
            .db
            .read_conn()
            .query_row(
                "SELECT COUNT(*) FROM deliverables WHERE task_id=?",
                params![id.task_id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
    assert_eq!(
        state
            .db
            .read_conn()
            .query_row(
                "SELECT COUNT(*) FROM artifact_versions WHERE task_id=? AND kind='report'",
                params![id.task_id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        state
            .db
            .read_conn()
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='task.resumed'",
                params![id.task_id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    let revised=tool_deliver(&state,&id,&json!({"form":"answer","revisionOf":d2["deliverableId"],"text":"明确修订本次回答。","resultIds":[result["resultId"]]})).unwrap();
    assert_ne!(revised["deliverableId"], d2["deliverableId"]);
}

#[test]
fn goal_completion_recovery_rebuilds_are_counted_and_stop_wins() {
    let (state, id, _) = focused_case("goal_rebuild_count");
    main_execution(&state, &id);
    let before = state
        .db
        .read_conn()
        .query_row(
            "SELECT event_seq FROM tasks WHERE id=?",
            params![id.task_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    // The configured child executable is /bin/true; this exercises the real
    // resume transaction without sending requests to any model provider.
    let _ = crate::runtime::resume_main(&state, &id.task_id, "继续当前用户要求");
    assert_eq!(
        recovery_attempts(&state.db, &id.task_id, &id.execution_id, before).0,
        1
    );
    crate::runtime::mark_stopped(&state, &id.task_id).unwrap();
    assert!(crate::runtime::resume_main(&state, &id.task_id, "不可重启").is_err());
    assert_eq!(
        recovery_attempts(&state.db, &id.task_id, &id.execution_id, before).0,
        1
    );
}

#[test]
fn goal_completion_without_files_supports_checks_and_calculations() {
    for form in ["material_check", "calculation"] {
        let (state, id, child) = focused_case(&format!("goal_{form}"));
        main_execution(&state, &id);
        goal_question(&state, &id, "current_goal");
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            &child.execution_id,
            "check_fact",
            "check_ev",
            "financials.metrics.current_ratio.latest",
        );
        let result=tool_submit_result(&state,&child,&json!({"summary":"采用一致比较口径，结论仅用于当前问题。","content":{"body":"采用一致比较口径，结论仅用于当前问题。","checks":[{"item":"口径","status":"一致"}]},"standardResponses":[{"standardId":"QUESTION-A","status":"met","quote":"一致比较口径","location":"正文","findingRefs":[finding]},{"standardId":"QUESTION-B","status":"met","quote":"结论仅用于当前问题","location":"正文"}]})).unwrap();
        goal_accept(&state, &id, &result);
        let args = json!({"form":form,"resultIds":[result["resultId"]]});
        let delivered = tool_deliver(&state, &id, &args).unwrap();
        assert_eq!(delivered["taskStatus"], "DELIVERED");
        assert!(goal_completion::unconsumed_results(&state, &id.task_id)
            .unwrap()
            .is_empty());
    }
}

#[test]
#[ignore = "read-only replay requires AF_COMPLETION_REPLAY_DB and AF_COMPLETION_REPLAY_TASK"]
fn goal_completion_replay_saved_task() {
    let path = std::env::var("AF_COMPLETION_REPLAY_DB").unwrap();
    let task = std::env::var("AF_COMPLETION_REPLAY_TASK").unwrap();
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let deliveries = goal_completion::relevant_deliveries(&conn, &task).unwrap();
    assert_eq!(
        deliveries.len(),
        1,
        "historical answers must not obstruct this question"
    );
    assert_eq!(deliveries[0]["status"], "DELIVERED");
    assert!(goal_completion::unconsumed_results_conn(&conn, &task)
        .unwrap()
        .is_empty());
    assert_eq!(
        conn.query_row("SELECT status FROM tasks WHERE id=?", params![task], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "STOPPED",
        "replay must preserve the user stop"
    );
    println!("Saved task replay: one current delivered answer; no remaining result; stopped state preserved.");
}

#[test]
fn answer_presentation_uses_delivered_frozen_facts_in_history_and_stream() {
    let (state, id, child) = focused_case("chat_frozen_values");
    main_execution(&state, &id);
    goal_question(&state, &id, "question_values");
    let result = focused_submission(&state, &child);
    goal_accept(&state, &id, &result);
    let raw = "流动比率 {{claim:financials.metrics.current_ratio.latest}}。";
    let delivery = tool_deliver(&state, &id, &json!({"form":"answer","text":raw,"resultIds":[result["resultId"]]})).unwrap();
    assert!(delivery["content"]["text"].as_str().unwrap().contains("1.21"));
    assert!(!delivery["content"]["text"].as_str().unwrap().contains("{{"));
    let duplicate = tool_deliver(&state, &id, &json!({"form":"answer","text":raw,"resultIds":[result["resultId"]]})).unwrap();
    assert_eq!(duplicate["content"], delivery["content"]);
    let rephrased = tool_deliver(&state, &id, &json!({"form":"answer","text":format!("已核实，{raw}"),"resultIds":[result["resultId"]]})).unwrap();
    assert_eq!(rephrased["status"], "EXISTING");
    assert_eq!(rephrased["content"], delivery["content"], "deduplication returns saved prose, not the proposed rewrite");
    for field in ["title", "note", "text"] {
        let mut invalid = json!({"form":"answer","text":raw,"resultIds":[result["resultId"]]});
        invalid[field] = json!("{{claim:missing.metric}}");
        assert!(tool_deliver(&state, &id, &invalid).is_err(), "unbound references in {field} must not be published");
    }
    let mid = insert_message_with_thinking(&state.db, &id.task_id, &id.execution_id, "assistant", "main", raw, None).unwrap();
    let read = || crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap()["messages"]
        .as_array().unwrap().iter().find(|m|m["id"] == mid).unwrap().clone();
    let shown = read();
    assert_eq!(shown["content"], delivery["content"]["text"]);
    let mut stream = shown.clone();
    stream["content"] = json!(raw);
    stream["streamState"] = json!("streaming");
    crate::answer_presentation::project_message(&state.db.read_conn(), &id.task_id, &mut stream);
    assert_eq!(stream["content"], shown["content"]);
    // Later live facts and a new question cannot rewrite an earlier answer or
    // supply an unbound answer with the previous question's numbers.
    confirmed_metric_value(&state, &id.task_id, &child.execution_id, "later_fact", "later_ev", "financials.metrics.current_ratio.latest", 9.99);
    goal_question(&state, &id, "next_question_values");
    assert_eq!(read()["content"], shown["content"]);
    let new_mid = insert_message_with_thinking(&state.db, &id.task_id, &id.execution_id, "assistant", "main", raw, None).unwrap();
    let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    let new_message = snap["messages"].as_array().unwrap().iter().find(|m|m["id"] == new_mid).unwrap();
    assert!(new_message["content"].as_str().unwrap().contains("暂无法展示"));
    let stored: String = state.db.read_conn().query_row("SELECT content FROM messages WHERE id=?", params![mid], |r|r.get(0)).unwrap();
    assert_eq!(stored, raw, "projection must preserve the audit source");
    let mut user_message = json!({"sender":"user","content":raw});
    crate::answer_presentation::project_message(&state.db.read_conn(), &id.task_id, &mut user_message);
    assert_eq!(user_message["content"], raw);
}

#[test]
#[ignore = "read-only replay requires AF_ANSWER_REPLAY_DB and AF_ANSWER_REPLAY_TASK"]
fn answer_presentation_replay_saved_task() {
    let path = std::env::var("AF_ANSWER_REPLAY_DB").unwrap();
    let task = std::env::var("AF_ANSWER_REPLAY_TASK").unwrap();
    let conn = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut message = get_json(&conn,"SELECT id,sender,role,content,execution_id AS executionId,created_at AS createdAt,stream_state AS streamState FROM messages WHERE task_id=? AND sender='assistant' AND role='main' AND content LIKE '%{{claim:%' ORDER BY created_at DESC,rowid DESC LIMIT 1",params![task]).unwrap().unwrap();
    let raw = message["content"].clone();
    crate::answer_presentation::project_message(&conn, &task, &mut message);
    let rendered = message["content"].as_str().unwrap();
    assert!(!rendered.contains("{{claim:"));
    assert!(!rendered.contains("暂无法展示"), "all screenshot references must resolve: {rendered}");
    assert_ne!(message["content"], raw);
    println!("{rendered}");
}
#[test]
fn revision_preview_scope_extension_and_stale_scope_are_one_round() {
    let (state,id,child)=focused_case("revision-scope-extension");
    let result=focused_submission(&state,&child);
    let base=context_read_result(&state,&id.task_id,result["resultId"].as_str().unwrap()).unwrap();
    let mut review=json!({"resultId":result["resultId"],"decision":"rework","previewOnly":true,"reworkItems":[{"standardId":"QUESTION-B","location":"末段","issue":"边界需明确","expectedChange":"同步边界说明和状态","editTargets":[{"path":"/body","quote":"结论只适用于本次问题。"}],"checks":[{"path":"/body","kind":"notContains","value":"结论只适用于本次问题。"}]}]});
    assert_eq!(tool_review_result(&state,&id,&review).unwrap()["status"],"REVIEW_PREVIEW");
    assert_eq!(w4_row(&state,result["resultId"].as_str().unwrap())["review_state"],"PENDING");
    review["previewOnly"]=json!(false);
    tool_review_result(&state,&id,&review).unwrap();
    child_execution(&state,&id.task_id,"exec_scope_revision","financial-analyst","compare",&node_standard(&state,&id.task_id,"compare"));
    let reviser=ExecIdentity{execution_id:"exec_scope_revision".into(),..child};
    let before=context_read_result(&state,&id.task_id,result["resultId"].as_str().unwrap()).unwrap();
    let scope=json!({"baseResultId":result["resultId"],"candidateDigest":base["result"]["candidateDigest"],"reviewId":before["result"]["review"]["id"],"scopeDigest":before["result"]["review"]["scopeDigest"],"items":[{"standardId":"QUESTION-B","location":"表格状态","issue":"同步正文适用边界","expectedChange":"状态对应正文","editTargets":[{"path":"/tables/0/rows/0/1","rowLabel":"原件","columnLabel":"说明","before":"已核对"}],"checks":[{"path":"/tables/0/rows/0/1","kind":"equals","value":"仅适用本次比较"}]}]});
    let update=json!({"executionId":reviser.execution_id,"note":"补齐遗漏的表格状态位置，同一轮完成","revisionScope":scope});
    assert!(tool_update_assignment(&state,&reviser,&update).is_err());
    tool_update_assignment(&state,&id,&update).unwrap();
    assert!(tool_update_assignment(&state,&id,&update).is_err(),"stale scope amendment must not append twice");
    let effective=context_read_result(&state,&id.task_id,result["resultId"].as_str().unwrap()).unwrap();
    assert_eq!(effective["result"]["review"]["reworkItems"].as_array().unwrap().len(),2);
    let mut patch=json!({"summary":"双方采用一致比较口径。结论仅用于当前问题的比较。","previewOnly":true,"revision":{"baseResultId":result["resultId"],"candidateDigest":scope["candidateDigest"],"scopeDigest":scope["scopeDigest"],"changes":[{"item":0,"target":0,"value":"结论仅用于当前问题的比较。"},{"item":1,"target":0,"value":"仅适用本次比较"}]},"standardResponses":[{"standardId":"QUESTION-B","status":"met","location":"末段及表格","quote":"结论仅用于当前问题的比较"}]});
    assert!(tool_submit_result(&state,&reviser,&patch).unwrap_err().to_string().contains("范围已补充"));
    patch["revision"]["scopeDigest"]=effective["result"]["review"]["scopeDigest"].clone();
    let preview=tool_submit_result(&state,&reviser,&patch).unwrap();
    assert_eq!(preview["content"]["tables"][0]["rows"][0][1],"仅适用本次比较");
    let count=||state.db.read_conn().query_row("SELECT COUNT(*) FROM execution_results WHERE task_id=?",params![id.task_id],|r|r.get::<_,i64>(0)).unwrap();
    assert_eq!(count(),1,"preview creates no delivery or new candidate");
    patch["previewOnly"]=json!(false);
    let fixed=tool_submit_result(&state,&reviser,&patch).unwrap();
    goal_accept(&state,&id,&fixed);
    assert_eq!(count(),2,"initial plus one revision, with no intermediate incomplete result");
    assert!(tool_update_assignment(&state,&id,&update).is_err(),"cannot mutate a submitted or accepted revision");
}

#[test]
fn revision_budget_counts_returned_candidates_not_role_generations_or_scope_edits() {
    let (state,id,child)=focused_case("revision-budget");
    main_execution(&state,&id);
    let result=focused_submission(&state,&child);
    let row=w4_row(&state,result["resultId"].as_str().unwrap());
    // Three actual prior returned candidates in the same contract. Neither
    // scope-extension events nor large role generations contribute to the cap.
    state.db.write(|tx| {
        tx.tx.execute("UPDATE executions SET generation=99 WHERE id=?",params![child.execution_id])?;
        for n in 0..3 {
            let rid=format!("budget_prior_{n}");
            tx.tx.execute("INSERT INTO execution_results(id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,task_contract_id,created_at) SELECT ?,task_id,execution_id,?,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,'REWORK',task_contract_id,created_at FROM execution_results WHERE id=?",params![rid,10+n,row["id"].as_str().unwrap()])?;
            tx.audit(&id.task_id,Some(&child.execution_id),Actor::agent(&id.execution_id,"main"),"result.reviewed",json!({"resultId":rid,"decision":"rework"}))?;
        }
        Ok(())
    }).unwrap();
    let review=json!({"resultId":result["resultId"],"decision":"rework","reworkItems":[{"standardId":"QUESTION-B","location":"末段","issue":"仍有缺口","expectedChange":"修正","editTargets":[{"path":"/body","quote":"结论只适用于本次问题。"}]}]});
    // Direct helper avoids fixture's later-timestamp candidates superseding the
    // current result; the same helper gates the real review mutation.
    let blocked=scoped_work::revision_budget(&state,&id,&row,"仍有两处毛利率口径不一致").unwrap().unwrap();
    assert_eq!(blocked["status"],"REVISION_BLOCKED");
    assert_eq!(scoped_work::revision_budget(&state,&id,&row,"重复退回").unwrap().unwrap()["requestId"],blocked["requestId"]);
    assert_eq!(w4_row(&state,result["resultId"].as_str().unwrap())["review_state"],"PENDING");
    let req_row = state.db.read(|c| get_json(c, "SELECT id, body FROM human_requests WHERE id=?", params![blocked["requestId"].as_str().unwrap()])).unwrap().unwrap();
    assert!(req_row["body"].as_str().unwrap().contains("仍有两处毛利率口径不一致"));
    let reqs:i64=state.db.read_conn().query_row("SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING'",params![id.task_id],|r|r.get(0)).unwrap();
    assert_eq!(reqs,1);
    assert_eq!(execution_row(&state.db,&id.execution_id).unwrap()["run_state"],"WAITING_USER");
    // While REVISION_BLOCKED is pending, main calling af_ask_user must be blocked
    // instead of creating a duplicate second popup.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ask_blocked = rt
        .block_on(handle_tool(
            &state,
            id.clone(),
            "af_ask_user",
            json!({"title":"重复弹窗","question":"再问一次"}),
            "tc_dup_ask",
        ))
        .unwrap();
    assert_eq!(ask_blocked["status"], "REVISION_BLOCKED");
    assert_eq!(ask_blocked["requestId"], blocked["requestId"]);
    let reqs_after:i64=state.db.read_conn().query_row("SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING'",params![id.task_id],|r|r.get(0)).unwrap();
    assert_eq!(reqs_after, 1, "must not create a duplicate human_request while REVISION_BLOCKED");
    drop(review);
}

#[test]
fn revision_budget_resets_after_prior_accept_or_node_revision_reset() {
    let (state, id, child) = focused_case("revision-budget-reset");
    main_execution(&state, &id);
    let result = focused_submission(&state, &child);
    let row = w4_row(&state, result["resultId"].as_str().unwrap());
    // Seed 3 historical reworks, then an accept on the same contract.
    state.db.write(|tx| {
        for n in 0..3 {
            let rid = format!("hist_rw_{n}");
            tx.tx.execute("INSERT INTO execution_results(id,task_id,execution_id,plan_node_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,task_contract_id,created_at) SELECT ?,task_id,execution_id,plan_node_id,?,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,'STALE',task_contract_id,created_at FROM execution_results WHERE id=?", params![rid, 10 + n, row["id"].as_str().unwrap()])?;
            tx.audit(&id.task_id, Some(&child.execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({"resultId": rid, "decision": "rework"}))?;
        }
        tx.tx.execute("INSERT INTO execution_results(id,task_id,execution_id,plan_node_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,task_contract_id,created_at) SELECT 'hist_acc',task_id,execution_id,plan_node_id,15,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,'STALE',task_contract_id,created_at FROM execution_results WHERE id=?", params![row["id"].as_str().unwrap()])?;
        tx.audit(&id.task_id, Some(&child.execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({"resultId": "hist_acc", "decision": "accept"}))?;
        Ok(())
    }).unwrap();
    // Counter must have reset after prior acceptance, so first rework on fresh candidate is allowed.
    assert!(scoped_work::revision_budget(&state, &id, &row, "首次退回").unwrap().is_none());

    // Now add 3 more reworks, then a plan.revision_requested targeting this node ("compare").
    state.db.write(|tx| {
        for n in 0..3 {
            let rid = format!("hist_rw2_{n}");
            tx.tx.execute("INSERT INTO execution_results(id,task_id,execution_id,plan_node_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,task_contract_id,created_at) SELECT ?,task_id,execution_id,plan_node_id,?,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,'STALE',task_contract_id,created_at FROM execution_results WHERE id=?", params![rid, 20 + n, row["id"].as_str().unwrap()])?;
            tx.audit(&id.task_id, Some(&child.execution_id), Actor::agent(&id.execution_id, "main"), "result.reviewed", json!({"resultId": rid, "decision": "rework"}))?;
        }
        tx.audit(&id.task_id, None, Actor::user("user"), "plan.revision_requested", json!({"planVersion": 2, "affectedNodes": ["compare"]}))?;
        Ok(())
    }).unwrap();
    assert!(scoped_work::revision_budget(&state, &id, &row, "重置后首次退回").unwrap().is_none());

    // context_read(section=results) and progress_snapshot must both surface PENDING results.
    let ctx = tool_context_read(&state, &id, &json!({"section": "results"})).unwrap();
    assert!(ctx["results"].as_array().unwrap().iter().any(|r| r["id"] == result["resultId"] && r["reviewState"] == "PENDING"));
    let snap = tool_progress_snapshot(&state, &id).unwrap();
    assert_eq!(snap["pendingResults"], 1);
    assert_eq!(snap["pendingResultItems"][0]["resultId"], result["resultId"]);
}

#[test]
fn explicit_resume_preserves_delivery_and_never_revives_stopped_tokens() {
    let (state,id,child)=focused_case("user-stopped-resume");
    main_execution(&state,&id);
    let result=focused_submission(&state,&child);
    goal_accept(&state,&id,&result);
    tool_deliver(&state,&id,&json!({"form":"answer","text":"双方采用一致比较口径。结论只适用于本次问题。","resultIds":[result["resultId"]]})).unwrap();
    crate::runtime::mark_stopped(&state,&id.task_id).unwrap();
    assert!(crate::runtime::resume_main(&state,&id.task_id,"automatic").is_err());
    assert!(crate::runtime::recover_main(&state,&id.task_id,"owner").is_err());
    assert_eq!(crate::runtime::prepare_stopped_resume(&state,&id.task_id,"owner").unwrap(),"DELIVERED");
    assert_eq!(execution_row(&state.db,&id.execution_id).unwrap()["status"],"STOPPED");
    let latest=latest_main(&state,&id.task_id).unwrap();
    assert_ne!(latest,id.execution_id);
    assert_eq!(execution_row(&state.db,&latest).unwrap()["generation"].as_i64().unwrap(),id.generation+1);
    let count:i64=state.db.read_conn().query_row("SELECT COUNT(*) FROM deliverables WHERE task_id=?",params![id.task_id],|r|r.get(0)).unwrap();
    assert_eq!(count,1);
    assert!(crate::runtime::prepare_stopped_resume(&state,&id.task_id,"owner").is_err());
}

#[test]
fn explicit_resume_restores_pending_review_without_restarting_author() {
    let (state,id,child)=focused_case("resume-pending-review");
    main_execution(&state,&id);
    let result=focused_submission(&state,&child);
    crate::runtime::mark_stopped(&state,&id.task_id).unwrap();
    assert_eq!(crate::runtime::prepare_stopped_resume(&state,&id.task_id,"owner").unwrap(),"ACTIVE");
    let author=execution_row(&state.db,&child.execution_id).unwrap();
    assert_eq!(author["status"],"SUBMITTED");
    assert_eq!(author["cleanup_state"],"RELEASED");
    assert!(spawn_execution(&state,&id.task_id,&child.execution_id,"late callback").is_err());
    let current=ExecIdentity{execution_id:latest_main(&state,&id.task_id).unwrap(),generation:2,..id};
    goal_accept(&state,&current,&result);
    assert_eq!(w4_row(&state,result["resultId"].as_str().unwrap())["review_state"],"ACCEPTED");
}

#[test]
fn explicit_resume_unfinished_work_keeps_old_author_stopped() {
    let (state,id,child)=focused_case("resume-unfinished-work");
    main_execution(&state,&id);
    crate::runtime::mark_stopped(&state,&id.task_id).unwrap();
    assert!(spawn_execution(&state,&id.task_id,&id.execution_id,"late start").is_err());
    assert_eq!(crate::runtime::prepare_stopped_resume(&state,&id.task_id,"owner").unwrap(),"ACTIVE");
    assert_eq!(execution_row(&state.db,&child.execution_id).unwrap()["status"],"STOPPED");
    assert!(spawn_execution(&state,&id.task_id,&child.execution_id,"late author").is_err());
}

/// A round that was sent back for rework keeps that verdict on its execution
/// row forever; a later successor owns the node. Stopping the task must stop
/// live work only — not rewrite review history or audit finished executions.
#[test]
fn stop_leaves_review_verdicts_of_past_rounds_untouched() {
    let (state,id,child)=focused_case("stop-keeps-rework-history");
    main_execution(&state,&id);
    state.db.write(|tx|{
        tx.tx.execute("INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_old_rework',?,'sess_old','compare','financial-analyst','REWORK','IDLE','RELEASED',1,'[]',?,?)",params![id.task_id,now(),now()])?;
        Ok(())
    }).unwrap();
    crate::runtime::mark_stopped(&state,&id.task_id).unwrap();
    assert_eq!(execution_row(&state.db,"exec_old_rework").unwrap()["status"],"REWORK");
    assert_eq!(execution_row(&state.db,&id.execution_id).unwrap()["status"],"STOPPED");
    assert_eq!(execution_row(&state.db,&child.execution_id).unwrap()["status"],"STOPPED");
    let audited:i64=state.db.read_conn().query_row(
        "SELECT COUNT(*) FROM audit_events WHERE type IN ('execution.stopped','execution.released') AND execution_id='exec_old_rework'",
        [], |r| r.get(0)).unwrap();
    assert_eq!(audited,0);
}

#[test]
fn revision_stop_option_does_not_match_negated_free_text_or_notes() {
    let (state,id,_)=focused_case("revision-stop-choice");
    let request=json!({"meta":json!({"revisionContractId":"current"}).to_string()});
    crate::runtime::answer_request_side_effects(&state,&id.task_id,&request,&json!({"value":"不要先停止","note":"先停止是另一选项"})).unwrap();
    assert_ne!(task_row(&state.db,&id.task_id).unwrap()["status"],"STOPPED");
    crate::runtime::answer_request_side_effects(&state,&id.task_id,&request,&json!({"selected":["先停止，检查修改要求"]})).unwrap();
    assert_eq!(task_row(&state.db,&id.task_id).unwrap()["status"],"STOPPED");
}

#[test]
fn revision_requirement_change_stales_rework_result_so_fresh_submission_succeeds() {
    let (state, id, child) = focused_case("revision_stales_rework");
    let first = focused_submission(&state, &child);
    tool_review_result(
        &state,
        &id,
        &json!({
            "resultId": first["resultId"],
            "decision": "rework",
            "reworkItems": [{
                "standardId": "QUESTION-B",
                "location": "末段",
                "issue": "说明需明确",
                "expectedChange": "重写末段",
                "editTargets": [{"path": "/body", "quote": "结论只适用于本次问题。"}]
            }]
        }),
    )
    .unwrap();
    assert_eq!(
        w4_row(&state, first["resultId"].as_str().unwrap())["review_state"],
        "REWORK"
    );
    // Main resets the node with changeKind=revision: the prior REWORK candidate
    // must become STALE so the new execution is not forced into a broken patch.
    tool_apply_requirement(
        &state,
        &id,
        &json!({
            "changeKind": "revision",
            "scope": "nodes",
            "affectedNodes": ["compare"],
            "content": "重置 compare 节点以便完整重交"
        }),
    )
    .unwrap();
    assert_eq!(
        w4_row(&state, first["resultId"].as_str().unwrap())["review_state"],
        "STALE"
    );
    let digest = node_standard(&state, &id.task_id, "compare");
    child_execution(
        &state,
        &id.task_id,
        "exec_focused_fresh",
        "financial-analyst",
        "compare",
        &digest,
    );
    let fresh_child = ExecIdentity {
        execution_id: "exec_focused_fresh".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let fresh_finding = confirmed_metric(
        &state,
        &fresh_child.task_id,
        &fresh_child.execution_id,
        "scoped_fact_fresh",
        "scoped_evidence_fresh",
        "financials.metrics.current_ratio.latest",
    );
    let second = tool_submit_result(
        &state,
        &fresh_child,
        &json!({
            "summary": "重置后整篇重交，口径一致。",
            "content": {
                "body": "双方采用一致比较口径。\n结论仅用于本次问题，已完成重写。",
                "tables": [{"title": "保留表格", "columns": ["事项", "说明"], "rows": [["原件", "已核对"]]}]
            },
            "standardResponses": [
                {"standardId": "QUESTION-A", "status": "met", "quote": "双方采用一致比较口径", "location": "正文首段", "findingRefs": [fresh_finding]},
                {"standardId": "QUESTION-B", "status": "met", "quote": "结论仅用于本次问题，已完成重写", "location": "正文末段"}
            ]
        }),
    )
    .unwrap();
    assert_ne!(second["resultId"], first["resultId"]);
    goal_accept(&state, &id, &second);
    assert_eq!(
        w4_row(&state, second["resultId"].as_str().unwrap())["review_state"],
        "ACCEPTED"
    );
}

#[test]
fn partial_requirement_change_allows_replanning_affected_nodes_while_locking_unaffected() {
    let (state, id) = setup("credit-build-validation", "partial_req_replan");
    goal_question(&state, &id, "msg_partial_req");
    let node_a = json!({
        "nodeId": "node-a",
        "title": "已完成节点 A",
        "assignee": "company-analyst",
        "ownerBasis": "specialist",
        "decisionReason": "主体核实",
        "deps": [],
        "standards": [{"id": "STD-A", "requirement": "核实主体"}]
    });
    let node_b = json!({
        "nodeId": "node-b",
        "title": "受影响节点 B",
        "assignee": "financial-analyst",
        "ownerBasis": "specialist",
        "decisionReason": "财务核实",
        "deps": ["node-a"],
        "standards": [{"id": "STD-B", "requirement": "核实财务"}]
    });
    tool_plan(
        &state,
        &id,
        &json!({
            "workProtocol": "scoped-v1",
            "deliveryScope": "focused",
            "scopeReason": "测试局部需求变更后的重规划",
            "nodes": [node_a, node_b]
        }),
    )
    .unwrap();
    // Complete and accept node-a.
    let digest_a = node_standard(&state, &id.task_id, "node-a");
    child_execution(
        &state,
        &id.task_id,
        "exec_node_a",
        "company-analyst",
        "node-a",
        &digest_a,
    );
    let child_a = ExecIdentity {
        execution_id: "exec_node_a".into(),
        role: "company-analyst".into(),
        ..id.clone()
    };
    let res_a = tool_submit_result(
        &state,
        &child_a,
        &json!({
            "summary": "主体核实完成",
            "content": {"body": "主体明确。"},
            "standardResponses": [{"standardId": "STD-A", "status": "met", "quote": "主体明确", "location": "正文"}]
        }),
    )
    .unwrap();
    tool_review_result(
        &state,
        &id,
        &json!({
            "resultId": res_a["resultId"],
            "decision": "accept",
            "standardReviews": [{"standardId": "STD-A", "verdict": "pass", "basis": "已核实"}]
        }),
    )
    .unwrap();
    let contract_a_before = current_spec(&state.db.read_conn(), &id.task_id, "node-a")
        .unwrap()
        .unwrap()
        .contract_id;

    // Partial requirement change affects only node-b.
    tool_apply_requirement(
        &state,
        &id,
        &json!({
            "changeKind": "requirement",
            "scope": "nodes",
            "affectedNodes": ["node-b"],
            "content": "调整财务节点要求，不改主体节点"
        }),
    )
    .unwrap();
    assert!(current_spec(&state.db.read_conn(), &id.task_id, "node-a").unwrap().is_some());
    assert!(current_spec(&state.db.read_conn(), &id.task_id, "node-b").unwrap().is_none());

    // Tampering with locked node-a or adding an extra node-c must still fail with TASK_SCOPE_LOCKED.
    let tampered = tool_plan(
        &state,
        &id,
        &json!({
            "workProtocol": "scoped-v1",
            "deliveryScope": "focused",
            "scopeReason": "测试局部需求变更后的重规划",
            "nodes": [
                {
                    "nodeId": "node-a",
                    "title": "被篡改的 A",
                    "assignee": "company-analyst",
                    "ownerBasis": "specialist",
                    "decisionReason": "企图改标准",
                    "deps": [],
                    "standards": [{"id": "STD-A", "requirement": "改掉原标准"}]
                },
                {
                    "nodeId": "node-b",
                    "title": "新 B",
                    "assignee": "financial-analyst",
                    "ownerBasis": "specialist",
                    "decisionReason": "财务核实",
                    "deps": ["node-a"],
                    "standards": [{"id": "STD-B2", "requirement": "新财务标准"}]
                }
            ]
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(tampered.contains("TASK_SCOPE_LOCKED"), "{tampered}");
    assert!(tampered.contains("node-a"), "{tampered}");

    let extra = tool_plan(
        &state,
        &id,
        &json!({
            "workProtocol": "scoped-v1",
            "deliveryScope": "focused",
            "scopeReason": "测试局部需求变更后的重规划",
            "nodes": [
                {
                    "nodeId": "node-b",
                    "title": "新 B",
                    "assignee": "financial-analyst",
                    "ownerBasis": "specialist",
                    "decisionReason": "财务核实",
                    "deps": ["node-a"],
                    "standards": [{"id": "STD-B2", "requirement": "新财务标准"}]
                },
                {
                    "nodeId": "node-c",
                    "title": "多余节点 C",
                    "assignee": "industry-analyst",
                    "ownerBasis": "specialist",
                    "decisionReason": "多余",
                    "deps": [],
                    "standards": [{"id": "STD-C", "requirement": "多余标准"}]
                }
            ]
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(extra.contains("TASK_SCOPE_LOCKED"), "{extra}");
    assert!(extra.contains("node-c"), "{extra}");

    // Submitting ONLY the affected node-b succeeds: node-a is inherited verbatim
    // with its original contract_id and DONE status preserved.
    tool_plan(
        &state,
        &id,
        &json!({
            "workProtocol": "scoped-v1",
            "deliveryScope": "focused",
            "scopeReason": "测试局部需求变更后的重规划",
            "nodes": [{
                "nodeId": "node-b",
                "title": "重声明节点 B",
                "assignee": "financial-analyst",
                "ownerBasis": "specialist",
                "decisionReason": "财务核实",
                "deps": ["node-a"],
                "standards": [{"id": "STD-B2", "requirement": "新财务标准"}]
            }]
        }),
    )
    .unwrap();
    let spec_a_after = current_spec(&state.db.read_conn(), &id.task_id, "node-a")
        .unwrap()
        .unwrap();
    let spec_b_after = current_spec(&state.db.read_conn(), &id.task_id, "node-b")
        .unwrap()
        .unwrap();
    assert_eq!(spec_a_after.contract_id, contract_a_before);
    assert_eq!(spec_b_after.standards[0].id, "STD-B2");
    let status_a: String = state
        .db
        .read_conn()
        .query_row(
            "SELECT status FROM plan_nodes WHERE task_id=? AND node_id='node-a' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![id.task_id, id.task_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status_a, "DONE");

    // Verify context_read(section=results) distinguishes current-goal vs historical results.
    let ctx = tool_context_read(&state, &id, &json!({"section": "results"})).unwrap();
    let results = ctx["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], res_a["resultId"]);
    assert_eq!(results[0]["isCurrentGoal"], true);
    assert_eq!(results[0]["currentGoalMessageId"], "msg_partial_req");
}

#[tokio::test]
async fn main_ask_user_is_non_blocking_and_advisory_does_not_block_delivery() {
    let (state, id, child) = focused_case("p0-async-ask-user");
    main_execution(&state, &id);
    // Advisory ask returns immediately without sleeping or setting WAITING_USER.
    let advisory = tool_ask_user(
        &state,
        &id,
        &json!({
            "title": "补充口径",
            "question": "可选补充项是否按默认不可判定处理？",
            "options": ["按默认处理", "稍后补充"]
        }),
        "tc_adv_ask",
    )
    .await
    .unwrap();
    assert_eq!(advisory["status"], "WAITING_USER_ASYNC");
    assert_eq!(advisory["blocking"], "advisory");
    assert_ne!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
    // Complete and accept the child while advisory question is still pending.
    let result = focused_submission(&state, &child);
    goal_accept(&state, &id, &result);
    // Advisory question does not block delivery and is surfaced in the receipt.
    let delivered = tool_deliver(
        &state,
        &id,
        &json!({
            "form": "answer",
            "text": "双方采用一致比较口径，结论只适用于本次问题。",
            "resultIds": [result["resultId"]]
        }),
    )
    .unwrap();
    assert_eq!(delivered["status"], "DELIVERED");
    assert_eq!(
        delivered["openAdvisoryRequests"].as_array().unwrap().len(),
        1
    );
    // A task-blocking ask still blocks delivery until answered.
    let blocking = tool_ask_user(
        &state,
        &id,
        &json!({
            "title": "关键边界确认",
            "question": "请确认本次分析口径",
            "blocking": "task"
        }),
        "tc_task_ask",
    )
    .await
    .unwrap();
    assert_eq!(blocking["status"], "WAITING_USER_ASYNC");
    assert_eq!(blocking["blocking"], "task");
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
    let err = tool_deliver(
        &state,
        &id,
        &json!({
            "form": "answer",
            "text": "双方采用一致比较口径，结论只适用于本次问题。",
            "resultIds": [result["resultId"]]
        }),
    )
    .unwrap_err();
    assert!(err.to_string().contains("待答复的业务问题"));
    // Repeating the same pending question must reuse the open request instead of
    // creating duplicate PENDING rows.
    let dup = tool_ask_user(
        &state,
        &id,
        &json!({
            "title": "关键边界确认",
            "question": "请确认本次分析口径！",
            "blocking": "task"
        }),
        "tc_task_ask_dup",
    )
    .await
    .unwrap();
    assert_eq!(dup["requestId"], blocking["requestId"]);
    assert_eq!(dup["reused"], true);
    assert_eq!(dup["deduplicatedPending"], true);
    let pending_count: i64 = state
        .db
        .read(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING'",
                params![id.task_id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(pending_count, 2, "one advisory + one deduplicated task ask");
}

#[test]
fn assignment_and_review_views_expose_extended_scope_digest_and_normalize_paths() {
    let (state, id, child) = focused_case("p0-scope-digest-assignment");
    let result = focused_submission(&state, &child);
    let base = context_read_result(&state, &id.task_id, result["resultId"].as_str().unwrap()).unwrap();
    // Default result view omits full frozen snapshot to avoid multi-page bloat,
    // while keeping frozen summary and view="frozen" escape hatch.
    assert_eq!(base["result"]["frozen"]["omitted"], true);
    let full = tool_context_read(
        &state,
        &id,
        &json!({"resultId": result["resultId"], "view": "frozen"}),
    )
    .unwrap();
    assert!(full["result"]["frozen"]["candidate"].is_object());

    // Review with `/content/body` prefix is automatically normalized to `/body`.
    let review = json!({
        "resultId": result["resultId"],
        "decision": "rework",
        "reworkItems": [{
            "standardId": "QUESTION-B",
            "location": "末段",
            "issue": "边界需明确",
            "expectedChange": "同步边界说明",
            "editTargets": [{"path": "/content/body", "quote": "结论只适用于本次问题。"}],
            "checks": [{"path": "/content/body", "kind": "notContains", "value": "结论只适用于本次问题。"}]
        }]
    });
    tool_review_result(&state, &id, &review).unwrap();
    child_execution(
        &state,
        &id.task_id,
        "exec_scope_read_check",
        "financial-analyst",
        "compare",
        &node_standard(&state, &id.task_id, "compare"),
    );
    let reviser = ExecIdentity {
        execution_id: "exec_scope_read_check".into(),
        ..child
    };
    let review_view = tool_context_read(
        &state,
        &reviser,
        &json!({"resultId": result["resultId"], "view": "review"}),
    )
    .unwrap();
    assert_eq!(review_view["view"], "review");
    let before_digest = review_view["result"]["review"]["scopeDigest"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        review_view["result"]["review"]["reworkItems"][0]["editTargets"][0]["path"],
        "/body"
    );

    // Extend scope via af_update_assignment and verify section=assignment exposes
    // the merged rework items and updated scopeDigest immediately.
    let scope = json!({
        "baseResultId": result["resultId"],
        "candidateDigest": base["result"]["candidateDigest"],
        "reviewId": review_view["result"]["review"]["id"],
        "scopeDigest": before_digest,
        "items": [{
            "standardId": "QUESTION-B",
            "location": "表格状态",
            "issue": "同步状态列",
            "expectedChange": "状态对应正文",
            "editTargets": [{"path": "/content/tables/0/rows/0/1", "rowLabel": "原件", "columnLabel": "说明", "before": "已核对"}],
            "checks": [{"path": "/content/tables/0/rows/0/1", "kind": "equals", "value": "仅适用本次比较"}]
        }]
    });
    let updated = tool_update_assignment(
        &state,
        &id,
        &json!({"executionId": reviser.execution_id, "note": "追加表格位置", "revisionScope": scope}),
    )
    .unwrap();
    let new_digest = updated["scopeDigest"].as_str().unwrap().to_string();
    assert_ne!(new_digest, before_digest);
    assert_eq!(updated["reworkItemCount"], 2);

    let assignment = tool_context_read(&state, &reviser, &json!({"section": "assignment"})).unwrap();
    assert_eq!(assignment["rework"][0]["scopeDigest"], new_digest);
    assert_eq!(
        assignment["rework"][0]["items"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        assignment["rework"][0]["items"][1]["editTargets"][0]["path"],
        "/tables/0/rows/0/1"
    );

    // Submitting with stale scopeDigest returns the latest scopeDigest directly in the error.
    let stale_err = tool_submit_result(
        &state,
        &reviser,
        &json!({
            "summary": "更新边界",
            "previewOnly": true,
            "revision": {
                "baseResultId": result["resultId"],
                "candidateDigest": base["result"]["candidateDigest"],
                "scopeDigest": before_digest,
                "changes": [{"item": 0, "target": 0, "value": "结论仅用于当前问题的比较。"}]
            }
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(stale_err.contains(&new_digest), "error should embed latest scopeDigest: {stale_err}");
}

#[test]
fn material_locate_and_seek_next_avoid_blind_offset_scanning() {
    let (state, id) = setup("credit-build-validation", "p0-material-locate");
    let text = "目录\n第一部分 摘要 1\n第二部分 详细数据 20\n\n第一部分 摘要\n关键指标 Alpha = 100\n无关段落\n第二部分 详细数据\n关键指标 Alpha = 200\n关键指标 Beta = 300\n结尾";
    let (digest, size) = state.blobs.put_text(text).unwrap();
    let version = "artv_p0_locate";
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES ('art_p0_locate',?,'web_source','doc.txt',1,?)",
                params![id.task_id, now()],
            )?;
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES (?,'art_p0_locate',?,1,'web_source','doc.txt',?,'text/plain',?,?,NULL,?,?)",
                params![
                    version,
                    id.task_id,
                    digest,
                    size as i64,
                    id.execution_id,
                    json!({"url":"https://example.com/doc.txt","title":"doc.txt","extractionVersion":"layout-v1"}).to_string(),
                    now()
                ],
            )?;
            Ok(())
        })
        .unwrap();

    // Locate returns all matches in one call without creating noisy evidence.
    let located = tool_material_read(
        &state,
        &id,
        &json!({"materialVersionId": version, "mode": "locate", "focus": ["关键指标 Alpha", "关键指标 Beta"]}),
    )
    .unwrap();
    assert_eq!(located["mode"], "locate");
    assert_eq!(located["totalMatches"], 3);
    let matches = located["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 3);
    let first_offset = matches[0]["offset"].as_u64().unwrap();
    let second_offset = matches[1]["offset"].as_u64().unwrap();
    assert!(second_offset > first_offset);

    // seekNext=true jumps from after first_offset straight to second_offset.
    let jumped = tool_material_read(
        &state,
        &id,
        &json!({
            "materialVersionId": version,
            "offset": first_offset + 5,
            "maxChars": 40,
            "focus": ["关键指标 Alpha"],
            "seekNext": true
        }),
    )
    .unwrap();
    assert_eq!(jumped["offset"].as_u64().unwrap(), second_offset);
    assert!(jumped["text"].as_str().unwrap().contains("200"));
}

#[test]
fn web_fetch_normalizes_scheme_cache_and_trips_failing_host() {
    let (state, id) = setup("credit-build-validation", "p0-web-cache-breaker");
    let body = "示例公开文档内容，长度超过两百字以通过正文校验。".repeat(15);
    let (digest, size) = state.blobs.put_text(&body).unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES ('art_p0_web',?,'web_source','report.txt',1,?)",
                params![id.task_id, now()],
            )?;
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES ('artv_p0_web','art_p0_web',?,1,'web_source','report.txt',?,'text/plain',?,?,NULL,?,?)",
                params![
                    id.task_id,
                    digest,
                    size as i64,
                    id.execution_id,
                    json!({"url":"https://example.com/report.txt","requestUrl":"https://example.com/report.txt","title":"report.txt","extractionVersion":"layout-v1"}).to_string(),
                    now()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    // Fetching via http:// + fragment hits the https:// task_source_cache without network.
    let hit = tool_web_fetch(
        &state,
        &id,
        &json!({"url": "http://example.com/report.txt#page=2", "maxChars": 120}),
    )
    .unwrap();
    assert_eq!(hit["cached"], true);
    assert_eq!(hit["engine"], "task_source_cache");

    // Circuit breaker trips after 2 consecutive failures on the same host.
    assert!(!state.real.is_host_tripped(&id.task_id, "broken.example.com"));
    state.real.record_host_failure(&id.task_id, "broken.example.com");
    assert!(!state.real.is_host_tripped(&id.task_id, "broken.example.com"));
    state.real.record_host_failure(&id.task_id, "broken.example.com");
    assert!(state.real.is_host_tripped(&id.task_id, "broken.example.com"));
    let err = tool_web_fetch(
        &state,
        &id,
        &json!({"url": "https://broken.example.com/anything"}),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("快速熔断"), "{err}");
}

#[test]
fn material_read_attaches_unit_header_and_calculate_supports_batch_with_contract_hints() {
    let (state, id) = setup("credit-build-validation", "p1-unit-header-and-batch-calc");
    let text = "财务报表摘要\n单位：元 币种：人民币\n项目\t2025年\n营业收入\t1000.00\n营业成本\t600.00\n资产总计\t2000.00\n负债合计\t800.00\n";
    let (digest, size) = state.blobs.put_text(text).unwrap();
    let version = "artv_p1_unit";
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES ('art_p1_unit',?,'web_source','table.txt',1,?)",
                params![id.task_id, now()],
            )?;
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES (?,'art_p1_unit',?,1,'web_source','table.txt',?,'text/plain',?,?,NULL,?,?)",
                params![
                    version,
                    id.task_id,
                    digest,
                    size as i64,
                    id.execution_id,
                    json!({"url":"https://example.com/table.txt","title":"table.txt","extractionVersion":"layout-v1"}).to_string(),
                    now()
                ],
            )?;
            Ok(())
        })
        .unwrap();

    // Reading the data rows after the header still discovers and returns `unitHeaderEvidence`.
    let start = text[..text.find("资产总计").unwrap()].chars().count();
    let page = tool_material_read(
        &state,
        &id,
        &json!({"materialVersionId": version, "offset": start, "maxChars": 80, "focus": ["资产总计", "负债合计"]}),
    )
    .unwrap();
    let header_ev = &page["unitHeaderEvidence"];
    assert!(header_ev["evidenceId"].as_str().is_some(), "expected unitHeaderEvidence: {page}");
    assert!(header_ev["quote"].as_str().unwrap().contains("单位：元"));

    // Batch calculation runs multiple items in one call and isolates failures
    // while embedding the rule's input contract hint in error messages.
    let batch = tool_calculate(
        &state,
        &id,
        &json!({
            "items": [
                {
                    "key": "bad_rule_check",
                    "title": "无效规则测试",
                    "statement": "校验隔离失败",
                    "ruleId": "NON_EXISTENT_RULE",
                    "inputs": {}
                }
            ]
        }),
    )
    .unwrap();
    assert_eq!(batch["batch"], true);
    assert_eq!(batch["total"], 1);
    assert_eq!(batch["succeeded"], 0);
    assert_eq!(batch["failed"], 1);
    assert_eq!(batch["results"][0]["ok"], false);
}
