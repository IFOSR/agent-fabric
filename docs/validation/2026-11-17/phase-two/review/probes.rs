// Review-only regressions: assertions describe the required, safe behavior.
mod review_probes {
    use super::*;
    fn main_execution(state: &AppState, id: &ExecIdentity) {
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'s','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",params![id.execution_id,id.task_id,now(),now()])?;Ok(())
        }).unwrap();
    }
    fn node(name: &str) -> Value {json!({"nodeId":name,"title":"Check","assignee":"financial-analyst","deps":[],"standards":[{"id":"S","requirement":"Evidence-backed result"}]})}
    fn child(state: &AppState,id: &ExecIdentity,name:&str,exec:&str)->ExecIdentity {
        child_execution(state,&id.task_id,exec,"financial-analyst",name,&node_standard(state,&id.task_id,name));
        ExecIdentity{execution_id:exec.into(),role:"financial-analyst".into(),..id.clone()}
    }
    fn submission()->Value {json!({"summary":"done result","standardResponses":[{"standardId":"S","status":"met","location":"section 1","quote":"done result"}]})}
    fn accept(state:&AppState,id:&ExecIdentity,result:&Value)->Result<Value> {
        tool_review_result(state,id,&json!({"resultId":result["resultId"],"decision":"accept","standardReviews":[{"standardId":"S","verdict":"pass","basis":"checked"}]}))
    }
    #[test]
    fn review_probe_old_contract_after_replan_must_not_submit_or_accept() {
        let(state,id)=setup("credit-build-validation","review_old");
        let old=node("n");tool_plan(&state,&id,&json!({"nodes":[old.clone()]})).unwrap();
        let c=child(&state,&id,"n","c");
        let old_result=tool_submit_result(&state,&c,&submission()).unwrap();
        let mut changed=old;changed["standards"][0]["requirement"]=json!("New stricter requirement");
        tool_plan(&state,&id,&json!({"nodes":[changed]})).unwrap();
        let accepted=accept(&state,&id,&old_result);
        let submitted=tool_submit_result(&state,&c,&submission());
        assert!(accepted.is_err() && submitted.is_err(),"old acceptance={accepted:?}; old resubmission={submitted:?}");
    }
    #[test]
    fn review_probe_self_result_must_be_usable_as_dependency() {
        let(state,id)=setup("credit-build-validation","review_self_dep");main_execution(&state,&id);
        tool_plan(&state,&id,&json!({"nodes":[{"nodeId":"a","title":"self upstream","assignee":"main","deps":[]},{"nodeId":"b","title":"self downstream","assignee":"main","deps":["a"]}]})).unwrap();
        tool_deliver_self(&state,&id,&json!({"nodeId":"a","summary":"verified upstream"})).unwrap();
        let downstream=tool_deliver_self(&state,&id,&json!({"nodeId":"b","summary":"verified downstream"}));
        assert!(downstream.is_ok(),"completed self dependency cannot be consumed: {downstream:?}");
    }
    #[test]
    fn review_probe_undelegated_node_must_not_be_marked_done() {
        let(state,id)=setup("credit-build-validation","review_done");
        tool_plan(&state,&id,&json!({"nodes":[node("n")]})).unwrap();
        let result=tool_plan_update(&state,&id,&json!({"updates":[{"nodeId":"n","status":"DONE"}]}));
        let status=state.db.read(|c|c.query_row("SELECT status FROM plan_nodes WHERE task_id=?",params![id.task_id],|r|r.get::<_,String>(0))).unwrap();
        assert!(result.is_err(),"unexecuted/unreviewed node became {status}: {result:?}");
    }
    #[test]
    fn review_probe_inputs_are_part_of_contract_identity() {
        let(state,id)=setup("credit-build-validation","review_inputs");
        let mut n=node("n");n["inputs"]=json!({"entity":"A","period":"2024"});
        tool_plan(&state,&id,&json!({"nodes":[n.clone()]})).unwrap();let before=node_standard(&state,&id.task_id,"n");
        n["inputs"]=json!({"entity":"B","period":"2025"});
        tool_plan(&state,&id,&json!({"nodes":[n]})).unwrap();let after=node_standard(&state,&id.task_id,"n");
        assert_ne!(before,after,"different entity and period share the same contract digest");
    }
    #[test]
    fn review_probe_missing_deliverable_and_fake_evidence_must_not_accept() {
        let(state,id)=setup("credit-build-validation","review_empty");
        tool_plan(&state,&id,&json!({"nodes":[{"nodeId":"liq","title":"calculate liquidity","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]})).unwrap();
        let c=child(&state,&id,"liq","c");
        let submitted=tool_submit_result(&state,&c,&json!({"summary":"done","standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","evidenceRefs":["does-not-exist"]}]}));
        if let Ok(s)=submitted {
            let accepted=tool_review_result(&state,&id,&json!({"resultId":s["resultId"],"decision":"accept","standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"checked"}]}));
            assert!(accepted.is_err(),"no findings, no calculation, nonexistent evidence accepted: {accepted:?}");
        }
    }
    #[test]
    fn review_probe_dependency_version_must_be_rechecked_at_acceptance() {
        let(state,id)=setup("credit-build-validation","review_dep_revision");
        let mut b=node("b");b["deps"]=json!(["a"]);
        tool_plan(&state,&id,&json!({"nodes":[node("a"),b]})).unwrap();
        let a1=child(&state,&id,"a","a1");let ar1=tool_submit_result(&state,&a1,&submission()).unwrap();accept(&state,&id,&ar1).unwrap();
        let b1=child(&state,&id,"b","b1");let br=tool_submit_result(&state,&b1,&submission()).unwrap();
        tool_review_result(&state,&id,&json!({"resultId":ar1["resultId"],"decision":"rework","reworkItems":[{"standardId":"S","location":"section 1","issue":"incorrect value","expectedChange":"recalculate"}]})).unwrap();
        let a2=child(&state,&id,"a","a2");let ar2=tool_submit_result(&state,&a2,&submission()).unwrap();accept(&state,&id,&ar2).unwrap();
        let accepted=accept(&state,&id,&br);
        assert!(accepted.is_err(),"B used superseded A1 {:?}, but accepted against now-done A2 {:?}: {accepted:?}",ar1["resultId"],ar2["resultId"]);
    }
    #[test]
    fn review_probe_affected_self_result_must_be_stale() {
        let(state,id)=setup("credit-build-validation","review_self_stale");main_execution(&state,&id);
        tool_plan(&state,&id,&json!({"nodes":[{"nodeId":"a","title":"self","assignee":"main","deps":[]}]})).unwrap();
        let r=tool_deliver_self(&state,&id,&json!({"nodeId":"a","summary":"old result"})).unwrap();
        apply_requirement(&state,&id,"new scope",&["a".into()]).unwrap();
        let status=state.db.read(|c|c.query_row("SELECT review_state FROM execution_results WHERE id=?",params![r["resultId"].as_str().unwrap()],|r|r.get::<_,String>(0))).unwrap();
        assert_eq!(status,"STALE","affected self result still advertised as verified");
    }
    #[test]
    fn review_probe_frozen_standard_cannot_be_redefined_without_module_id() {
        let(state,id)=setup("credit-build-validation","review_module_bypass");
        let r=tool_plan(&state,&id,&json!({"nodes":[{"nodeId":"liq","title":"liquidity","assignee":"financial-analyst","deps":[],"standards":[{"id":"STD-LIQUIDITY","requirement":"Just say done; no calculation required"}]}]}));
        assert!(r.is_err(),"frozen standard ID redefined as arbitrary task standard: {r:?}");
    }
}
