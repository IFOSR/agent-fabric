fn dispatch_fixture(tag: &str) -> (AppState, ExecIdentity, ExecIdentity) {
    let (state, main) = setup("credit-build-validation", tag);
    main_execution(&state, &main);
    tool_plan(&state, &main, &json!({"nodes":[task_node("n")]})).unwrap();
    let digest = node_standard(&state, &main.task_id, "n");
    child_execution(&state, &main.task_id, "child", "financial-analyst", "n", &digest);
    let child = ExecIdentity { execution_id:"child".into(), role:"financial-analyst".into(), ..main.clone() };
    (state, main, child)
}

fn clear_dispatch(state: &AppState, task: &str) {
    state.db.write(|tx| {
        tx.tx.execute("UPDATE plan_nodes SET execution_id=NULL WHERE task_id=?", params![task])?;
        Ok(())
    }).unwrap();
}

#[test]
fn dispatch_material_revision_preserves_new_author_and_submission() {
    let (state, main, old) = dispatch_fixture("dispatch_material");
    let upload = |body: &str| crate::materials::upload(
        &state.db,&state.blobs,&main.task_id,"user_test","source.txt",Some("text/plain"),
        body.as_bytes(),None,None,None).unwrap();
    let source = upload("原始材料");
    confirmed_metric(&state, &main.task_id, &old.execution_id, "f", "ev", "financials.metrics.current_ratio.latest");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE evidence SET material_version_id=? WHERE id='ev'",
            params![source["materialVersionId"].as_str().unwrap()])?;
        Ok(())
    }).unwrap();
    let mut submission=quote_submission("完整旧结果");
    submission["standardResponses"][0]["evidenceRefs"]=json!(["ev"]);
    let result = tool_submit_result(&state,&old,&submission).unwrap();
    accept_standard(&state,&main,&result).unwrap();
    let digest = node_standard(&state,&main.task_id,"n");
    child_execution(&state,&main.task_id,"revision","financial-analyst","n",&digest);
    upload("修订后的材料");
    let node = state.db.read(|c|get_json(c,"SELECT execution_id,status FROM plan_nodes WHERE task_id=?",params![main.task_id])).unwrap().unwrap();
    assert_eq!(node["execution_id"],"revision");
    assert_eq!(node["status"],"RUNNING");
    let old_result = state.db.read(|c|get_json(c,"SELECT review_state FROM execution_results WHERE id=?",params![result["resultId"].as_str().unwrap()])).unwrap().unwrap();
    assert_eq!(old_result["review_state"],"REWORK");
    let revised = ExecIdentity{execution_id:"revision".into(),..old};
    let pending = tool_submit_result(&state,&revised,&quote_submission("修订后的完整结果")).unwrap();
    accept_standard(&state,&main,&pending).unwrap();
}

#[test]
fn dispatch_reuse_restores_owner_and_allows_review() {
    let (state,main,child)=dispatch_fixture("dispatch_reuse");
    clear_dispatch(&state,&main.task_id);
    assert!(tool_submit_result(&state,&child,&quote_submission("已完成的修订")).is_err());
    assert!(tool_update_assignment(&state,&main,&json!({"executionId":"child","note":"请重新提交"})).is_err());
    let reused=tool_delegate(&state,&main,&json!({"nodeId":"n","role":"financial-analyst","goal":"继续提交"})).unwrap();
    assert_eq!(reused["executionId"],"child");
    assert_eq!(reused["bindingRestored"],true);
    tool_update_assignment(&state,&main,&json!({"executionId":"child","note":"派发已核验，请重新提交"})).unwrap();
    let again=tool_delegate(&state,&main,&json!({"nodeId":"n","role":"financial-analyst","goal":"继续提交"})).unwrap();
    assert_eq!(again["bindingRestored"],false);
    let result=tool_submit_result(&state,&child,&quote_submission("已完成的修订")).unwrap();
    accept_standard(&state,&main,&result).unwrap();
}

#[test]
fn dispatch_repair_rejects_stale_contract_and_competing_owner() {
    let (state,main,_)=dispatch_fixture("dispatch_guards");
    clear_dispatch(&state,&main.task_id);
    state.db.write(|tx| {
        tx.tx.execute("UPDATE executions SET task_spec_digest='stale' WHERE id='child'",[])?;
        Ok(())
    }).unwrap();
    assert!(state.db.write(|tx| crate::dispatch::restore_binding(&tx.tx,&main.task_id,"child",&now())).is_err());
    let digest=node_standard(&state,&main.task_id,"n");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE executions SET task_spec_digest=? WHERE id='child'",params![digest])?;
        Ok(())
    }).unwrap();
    child_execution(&state,&main.task_id,"other","financial-analyst","n",&digest);
    assert!(state.db.write(|tx| crate::dispatch::restore_binding(&tx.tx,&main.task_id,"child",&now())).is_err());
    clear_dispatch(&state,&main.task_id);
    assert!(state.db.write(|tx| crate::dispatch::restore_binding(&tx.tx,&main.task_id,"child",&now())).is_err());
    state.db.write(|tx| {
        tx.tx.execute("UPDATE executions SET predecessor_execution_id='child' WHERE id='other'",[])?;
        Ok(())
    }).unwrap();
    assert!(state.db.write(|tx| crate::dispatch::restore_binding(&tx.tx,&main.task_id,"child",&now())).is_err());
    assert!(state.db.write(|tx| crate::dispatch::restore_binding(&tx.tx,&main.task_id,"other",&now())).unwrap());
}

#[test]
fn dispatch_orphan_is_visible_and_waits_for_user_recovery() {
    let (state,main,_)=dispatch_fixture("dispatch_visible");
    clear_dispatch(&state,&main.task_id);
    let before=state.db.read(|c|c.query_row("SELECT COUNT(*) FROM executions WHERE task_id=?",params![main.task_id],|r|r.get::<_,i64>(0))).unwrap();
    supervise_idle_mains(&state);
    let snap=crate::snapshot::build_snapshot(&state.db,&main.task_id,"user_test",vec![]).unwrap();
    for execution in snap["executions"].as_array().unwrap() {
        assert_eq!(execution["stage"],if execution["role"]=="main" {"MAIN_WAITING_SUBMISSION"} else {"DISPATCH_BLOCKED"});
        assert!(execution["error"].as_str().unwrap().contains("从中断处继续"));
    }
    assert_eq!(snap["executions"].as_array().unwrap().len() as i64,before);
    assert!(state.db.read(|c|crate::dispatch::unbound_executions(c,&main.task_id)).unwrap().len()==1);
}

#[test]
fn dispatch_rebuilt_session_can_read_rejected_submission_draft() {
    let (state,main,child)=dispatch_fixture("dispatch_draft");
    let draft=quote_submission("完整的修订草稿");
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO tool_calls(id,task_id,execution_id,tool_name,args,state,error,created_at)
            VALUES ('rejected',?,'child','af.submit_result',?,'FAILED','不是当前派发',?)",
            params![main.task_id,draft.to_string(),now()])?;
        Ok(())
    }).unwrap();
    let rebuilt=create_respawn_execution(&state,&main.task_id,"child","test","execution.session_rebuilt").unwrap();
    let identity=ExecIdentity{execution_id:rebuilt,..child};
    let read=context_read_payload(&state,&identity,&json!({"section":"submission_draft"})).unwrap();
    assert_eq!(read["submissionDraft"]["submission"],draft);
    assert!(crate::dispatch::submission_draft(&state.db.read_conn(),"other_task",&identity.execution_id).unwrap().is_none());
}

#[test]
#[ignore = "read a supplied offline database copy; never start a runtime"]
fn dispatch_saved_task_recovery_preflight() {
    let path=std::env::var("AF_DISPATCH_TEST_DB").expect("offline database copy");
    let task=std::env::var("AF_DISPATCH_TEST_TASK").expect("task id");
    let mut conn=rusqlite::Connection::open(path).unwrap();
    let tx=conn.transaction().unwrap();
    let orphans=crate::dispatch::unbound_executions(&tx,&task).unwrap();
    assert!(!orphans.is_empty());
    for row in &orphans {
        let execution=row["id"].as_str().unwrap();
        assert!(crate::dispatch::restore_binding(&tx,&task,execution,&now()).unwrap());
        require_current_execution(&tx,&task,row["plan_node_id"].as_str().unwrap(),execution,"恢复预检").unwrap();
        let draft=crate::dispatch::submission_draft(&tx,&task,execution).unwrap().expect("saved submission");
        let args:Value=serde_json::from_str(draft["args"].as_str().unwrap()).unwrap();
        assert!(args["content"].is_object());
    }
    assert!(crate::dispatch::unbound_executions(&tx,&task).unwrap().is_empty());
    tx.rollback().unwrap();
    assert_eq!(crate::dispatch::unbound_executions(&conn,&task).unwrap().len(),orphans.len());
}

#[test]
fn answer_round_cannot_enter_the_report_pipeline() {
    let (state, main) = setup("credit-build-validation", "intent_answer_plan");
    main_execution(&state, &main);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET round_intent='answer', round_intent_message_id='msg_q' WHERE id=?",
                params![main.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let error = tool_plan(&state, &main, &json!({"nodes":[task_node("n")]})).unwrap_err();
    assert!(error.to_string().contains("答疑"), "{error}");
    assert!(crate::real::tool_api::tool_plan_update(&state, &main, &json!({})).is_err());
    assert_eq!(
        crate::intent::round_intent(&state.db.read_conn(), &main.task_id).unwrap(),
        crate::intent::RoundIntent::Answer
    );
}

#[test]
fn report_round_keeps_the_report_pipeline_available() {
    let (state, main) = setup("credit-build-validation", "intent_report_plan");
    main_execution(&state, &main);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET round_intent='report' WHERE id=?",
                params![main.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    tool_plan(&state, &main, &json!({"nodes":[task_node("n")]})).unwrap();
}
