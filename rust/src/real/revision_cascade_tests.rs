// A local revision (`changeKind=revision`) resets only the nodes it names. The
// rest of the plan keeps its accepted results until the revised content is
// actually accepted, and even then only the downstream work whose recorded
// basis stopped holding is invalidated. Deciding this by content is what stops
// a wording fix from reopening and rerunning the whole plan.

fn cascade_plan(state: &AppState, id: &ExecIdentity) {
    let mut b = task_node("b");
    b["deps"] = json!(["a"]);
    tool_plan(state, id, &json!({"nodes":[task_node("a"),b]})).unwrap();
}

fn submit_and_accept(
    state: &AppState,
    id: &ExecIdentity,
    node: &str,
    exec: &str,
    summary: &str,
) -> Value {
    let digest = node_standard(state, &id.task_id, node);
    child_execution(state, &id.task_id, exec, "financial-analyst", node, &digest);
    let child = ExecIdentity {
        execution_id: exec.into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let result = tool_submit_result(state, &child, &quote_submission(summary)).unwrap();
    let mut accepted = accept_standard(state, id, &result).unwrap();
    assert_eq!(accepted["status"], "ACCEPTED", "{accepted}");
    accepted["resultId"] = result["resultId"].clone();
    accepted
}

fn node_row(state: &AppState, task_id: &str, node: &str) -> Value {
    state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM plan_nodes WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![task_id, node, task_id],
            )
        })
        .unwrap()
        .unwrap()
}

fn result_state(state: &AppState, result_id: &str) -> String {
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

fn revision_audit(state: &AppState, task_id: &str) -> Value {
    state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT CAST(payload AS TEXT) AS payload FROM audit_events WHERE task_id=? AND type='plan.reworked' ORDER BY seq DESC LIMIT 1",
                params![task_id],
            )
        })
        .unwrap()
        .unwrap()
}

#[test]
fn local_revision_leaves_downstream_nodes_done() {
    let (state, id) = setup("credit-build-validation", "revision_keeps_downstream");
    main_execution(&state, &id);
    cascade_plan(&state, &id);
    let a1 = submit_and_accept(&state, &id, "a", "a1", "first finding");
    let b1 = submit_and_accept(&state, &id, "b", "b1", "downstream finding");

    tool_apply_requirement(
        &state,
        &id,
        &json!({"changeKind":"revision","scope":"nodes","affectedNodes":["a"],"content":"修正业务内容，验收要求不变"}),
    )
    .unwrap();

    assert_eq!(node_row(&state, &id.task_id, "a")["status"], "PENDING");
    assert_eq!(
        node_row(&state, &id.task_id, "b")["status"],
        "DONE",
        "a local revision must not reopen downstream work before the new content exists"
    );
    assert_eq!(result_state(&state, &a1["resultId"].as_str().unwrap()), "STALE");
    assert_eq!(
        result_state(&state, &b1["resultId"].as_str().unwrap()),
        "ACCEPTED"
    );
    let audit = revision_audit(&state, &id.task_id);
    let payload: Value = serde_json::from_str(audit["payload"].as_str().unwrap()).unwrap();
    assert_eq!(payload["downstreamPending"], json!(["b"]));
    assert_eq!(
        payload["downstreamPolicy"],
        "revalidated_when_revision_accepted"
    );
}

#[test]
fn equivalent_revised_content_keeps_downstream_result_valid() {
    let (state, id) = setup("credit-build-validation", "revision_equivalent_downstream");
    main_execution(&state, &id);
    cascade_plan(&state, &id);
    submit_and_accept(&state, &id, "a", "a1", "first finding");
    let b1 = submit_and_accept(&state, &id, "b", "b1", "downstream finding");

    tool_apply_requirement(
        &state,
        &id,
        &json!({"changeKind":"revision","scope":"nodes","affectedNodes":["a"],"content":"改写表述，结论不变"}),
    )
    .unwrap();
    // Same business content, rewritten wording: the downstream result keeps its
    // basis and must not be reopened.
    let a2 = submit_and_accept(&state, &id, "a", "a2", "first finding");
    assert_eq!(a2["downstreamInvalidated"], json!([]));
    assert_eq!(
        result_state(&state, &b1["resultId"].as_str().unwrap()),
        "ACCEPTED"
    );
    assert_eq!(node_row(&state, &id.task_id, "b")["status"], "DONE");
    let conn = state.db.read_conn();
    assert_eq!(
        valid_result_for_node(&conn, &id.task_id, "b")
            .unwrap()
            .unwrap()["id"],
        b1["resultId"]
    );
}

#[test]
fn changed_revised_content_invalidates_downstream_on_accept() {
    let (state, id) = setup("credit-build-validation", "revision_changed_downstream");
    main_execution(&state, &id);
    cascade_plan(&state, &id);
    submit_and_accept(&state, &id, "a", "a1", "first finding");
    let b1 = submit_and_accept(&state, &id, "b", "b1", "downstream finding");

    tool_apply_requirement(
        &state,
        &id,
        &json!({"changeKind":"revision","scope":"nodes","affectedNodes":["a"],"content":"修正业务内容，验收要求不变"}),
    )
    .unwrap();
    let a2 = submit_and_accept(&state, &id, "a", "a2", "corrected finding");
    let invalidated = a2["downstreamInvalidated"].as_array().unwrap();
    assert_eq!(invalidated.len(), 1, "{a2}");
    assert_eq!(invalidated[0]["nodeId"], "b");
    assert!(
        !invalidated[0]["reason"].as_str().unwrap_or("").is_empty(),
        "{a2}"
    );
    assert_eq!(node_row(&state, &id.task_id, "b")["status"], "PENDING");
    assert_eq!(
        result_state(&state, &b1["resultId"].as_str().unwrap()),
        "STALE"
    );
    assert!(valid_result_for_node(&state.db.read_conn(), &id.task_id, "b")
        .unwrap()
        .is_none());
}
