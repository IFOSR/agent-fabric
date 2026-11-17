mod followup_probes {
    use super::*;

    fn own(n: &str, deps: &[&str]) -> Value {
        json!({"nodeId":n,"title":n,"assignee":"main","deps":deps})
    }
    fn child(state: &AppState, id: &ExecIdentity, node: &str, exec: &str) -> ExecIdentity {
        child_execution(state, &id.task_id, exec, "financial-analyst", node, &node_standard(state, &id.task_id, node));
        ExecIdentity { execution_id: exec.into(), role: "financial-analyst".into(), ..id.clone() }
    }
    fn metric_accept(state: &AppState, id: &ExecIdentity, result: &Value) -> Result<Value> {
        tool_review_result(state, id, &json!({"resultId":result["resultId"],"decision":"accept",
            "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对本次结果"}]}))
    }
    fn metric_node(assignee: &str) -> Value {
        json!({"nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":assignee,"deps":[]})
    }

    #[test]
    fn followup_self_revision_must_invalidate_pending_downstream() {
        let (state, id) = setup("credit-build-validation", "followup_self_revision");
        main_execution(&state, &id);
        let mut b = task_node("b"); b["deps"] = json!(["a"]);
        tool_plan(&state, &id, &json!({"nodes":[own("a", &[]),b]})).unwrap();
        let a1 = tool_deliver_self(&state, &id, &json!({"nodeId":"a","summary":"first verified upstream"})).unwrap();
        let b = child(&state, &id, "b", "child_b");
        let br = tool_submit_result(&state, &b, &quote_submission("downstream based on first upstream")).unwrap();
        assert_eq!(br["dependencyRefs"][0]["resultId"], a1["resultId"]);
        let a2 = tool_deliver_self(&state, &id, &json!({"nodeId":"a","summary":"corrected upstream result version two"})).unwrap();
        let reviewed = accept_standard(&state, &id, &br);
        assert!(reviewed.is_err(), "accepted B using A1={}, after A2={}: {reviewed:?}", a1["resultId"], a2["resultId"]);
    }

    #[test]
    fn followup_replan_must_invalidate_transitive_completed_dependency() {
        let (state, id) = setup("credit-build-validation", "followup_transitive");
        main_execution(&state, &id);
        let mut a = own("a", &[]);
        let b = own("b", &["a"]); let c = own("c", &["b"]);
        tool_plan(&state, &id, &json!({"nodes":[a.clone(),b.clone(),c.clone()]})).unwrap();
        tool_deliver_self(&state, &id, &json!({"nodeId":"a","summary":"original upstream"})).unwrap();
        tool_deliver_self(&state, &id, &json!({"nodeId":"b","summary":"completed result based on original A"})).unwrap();
        a["inputs"] = json!({"entity":"different entity","period":"2025"});
        tool_plan(&state, &id, &json!({"nodes":[a,b,c]})).unwrap();
        let result = tool_deliver_self(&state, &id, &json!({"nodeId":"c","summary":"C consuming B whose A is now invalid"}));
        assert!(result.is_err(), "C consumed stale completed B after A changed and is PENDING: {result:?}");
    }

    #[test]
    fn followup_replaced_execution_must_not_submit_or_be_accepted() {
        let (state, id) = setup("credit-build-validation", "followup_execution");
        tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
        let old = child(&state, &id, "a", "old_child");
        let r1 = tool_submit_result(&state, &old, &quote_submission("first result waiting for review")).unwrap();
        tool_review_result(&state, &id, &json!({"resultId":r1["resultId"],"decision":"rework",
            "reworkItems":[{"standardId":"S","location":"summary","issue":"wrong conclusion","expectedChange":"correct conclusion"}]})).unwrap();
        let _new = child(&state, &id, "a", "new_child");
        let token = auth::issue_execution_token(&state.config, &old.task_id, &old.execution_id, &old.role, old.generation);
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-af-execution-token", token.parse().unwrap());
        if authenticate(&state, &headers).is_err() { return; }
        if let Ok(submitted) = tool_submit_result(&state, &old, &quote_submission("late result from replaced child")) {
            let reviewed = accept_standard(&state, &id, &submitted);
            assert!(reviewed.is_err(), "replaced child authenticated, submitted and was accepted while new_child owns node: {reviewed:?}");
        }
    }

    #[test]
    fn followup_resubmission_can_reuse_unchanged_confirmed_findings() {
        let (state, id) = setup("credit-build-validation", "followup_reuse");
        tool_plan(&state, &id, &json!({"nodes":[metric_node("financial-analyst")]})).unwrap();
        let child = child(&state, &id, "liq", "child");
        let fid = confirmed_metric(&state, &id.task_id, &child.execution_id, "f_reuse", "e_reuse", "financials.metrics.current_ratio.latest");
        let mut args = json!({"summary":"original explanation with confirmed calculation","findingRefs":[fid],
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","evidenceRefs":["e_reuse"]}]});
        let first = tool_submit_result(&state, &child, &args).unwrap();
        args["summary"] = json!("revised explanation retaining the same confirmed calculation");
        let second = tool_submit_result(&state, &child, &args).unwrap();
        let reviewed = metric_accept(&state, &id, &second);
        assert!(reviewed.is_ok(), "valid resubmission {} cannot reuse findings bound to {}: {reviewed:?}", second["resultId"], first["resultId"]);
    }

    #[test]
    fn followup_per_standard_findings_must_participate_in_invalidation() {
        let (state, id) = setup("credit-build-validation", "followup_per_standard");
        main_execution(&state, &id);
        tool_plan(&state, &id, &json!({"nodes":[metric_node("main")]})).unwrap();
        let fid = confirmed_metric(&state, &id.task_id, &id.execution_id, "f_self", "e_self", "financials.metrics.current_ratio.latest");
        let delivered = tool_deliver_self(&state, &id, &json!({"nodeId":"liq","summary":"verified calculated result",
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
        apply_requirement(&state, &id, "Change the underlying data for this module", &["liq".into()]).unwrap();
        let status: String = state.db.read(|c| c.query_row("SELECT state FROM findings WHERE id=?", params![fid], |r|r.get(0))).unwrap();
        assert_eq!(status, "STALE", "finding referenced by actual verified result {} escaped invalidation", delivered["resultId"]);
    }

    #[test]
    fn followup_scope_wide_requirement_change_must_include_self_work() {
        let (state, id) = setup("credit-build-validation", "followup_global_requirement");
        main_execution(&state, &id);
        tool_plan(&state, &id, &json!({"nodes":[own("a", &[])]})).unwrap();
        let delivered = tool_deliver_self(&state, &id, &json!({"nodeId":"a","summary":"original self work"})).unwrap();
        let changed = apply_requirement(&state, &id, "Change the whole task to entity B and year 2025", &[]);
        let status: String = state.db.read(|c| c.query_row("SELECT review_state FROM execution_results WHERE id=?", params![delivered["resultId"].as_str().unwrap()], |r|r.get(0))).unwrap();
        assert!(changed.is_ok() && status == "STALE", "whole-task change failed or retained old self work: result={changed:?}, state={status}");
    }

    #[test]
    fn followup_metric_claim_must_match_contract_input_scope() {
        let (state, id) = setup("credit-build-validation", "followup_metric_scope");
        let mut node = metric_node("financial-analyst");
        node["inputs"] = json!({"entity":"目标企业B","period":"2025","scope":"合并"});
        tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
        let child = child(&state, &id, "liq", "child");
        // The existing fixture is a CONFIRMED claim for 测试主体 / 2024 / 合并.
        let fid = confirmed_metric(&state, &id.task_id, &child.execution_id, "f_wrong_scope", "e_wrong_scope", "financials.metrics.current_ratio.latest");
        if let Ok(submitted) = tool_submit_result(&state, &child, &json!({"summary":"calculated liquidity for the requested input",
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})) {
            let reviewed = metric_accept(&state, &id, &submitted);
            assert!(reviewed.is_err(), "accepted 2024 claim for another entity against explicit 2025 entity B input: {reviewed:?}");
        }
    }
}
