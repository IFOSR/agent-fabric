// Isolated review counterexamples. Passing means the described defect reproduced.
mod system_review {
    use super::*;

    fn metric_result(state: &AppState, id: &ExecIdentity, content: Value) -> Value {
        tool_plan(state, id, &json!({"nodes":[metric_node("main")]})).unwrap();
        let fid = confirmed_metric(state, &id.task_id, &id.execution_id, "sr_f", "sr_e", "financials.metrics.current_ratio.latest");
        tool_deliver_self(state, id, &json!({"nodeId":"liq","summary":"流动比率核验完成", "content":content,
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid],"location":"正文"}]})).unwrap()
    }

    fn stored_content(state: &AppState, delivery: &Value) -> Value {
        let row = state.db.read(|c| get_json(c,"SELECT content FROM deliverables WHERE id=?",params![delivery["deliverableId"].as_str().unwrap()])).unwrap().unwrap();
        serde_json::from_str(row["content"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn sr01_confirm_ignores_new_unfinished_required_node() {
        let (state,id)=setup("credit-build-validation","sr01"); main_execution(&state,&id);
        tool_plan(&state,&id,&json!({"nodes":[own_node("a",&[])]})).unwrap();
        let result=self_body(&state,&id,"a","已核验的模块正文");
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[result["resultId"]]})).unwrap();
        tool_plan(&state,&id,&json!({"nodes":[own_node("a",&[]),own_node("new_required",&[])]})).unwrap();
        assert_eq!(current_node_status(&state.db.read_conn(),&id.task_id,"new_required").unwrap().as_deref(),Some("PENDING"));
        crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap()).unwrap();
        assert_eq!(task_row(&state.db,&id.task_id).unwrap()["status"],"DELIVERED");
    }

    #[test]
    fn sr02_material_check_publishes_unverified_structured_values() {
        let (state,id)=setup("credit-build-validation","sr02"); main_execution(&state,&id);
        let result=metric_result(&state,&id,json!({"body":"流动比率 1.21 倍", "checks":[{"item":"流动比率","value":999,"conclusion":"流动比率为 999，已经核验"}]}));
        let delivery=tool_deliver(&state,&id,&json!({"form":"material_check","resultIds":[result["resultId"]]})).unwrap();
        assert_eq!(stored_content(&state,&delivery)["checks"][0]["value"],999);
    }

    #[test]
    fn sr03_calculation_publishes_unverified_data() {
        let (state,id)=setup("credit-build-validation","sr03"); main_execution(&state,&id);
        let result=metric_result(&state,&id,json!({"body":"流动比率 1.21 倍", "data":{"currentRatio":999}}));
        let delivery=tool_deliver(&state,&id,&json!({"form":"calculation","resultIds":[result["resultId"]]})).unwrap();
        let data=stored_content(&state,&delivery);
        assert_eq!(data["data"]["currentRatio"],999);
        assert_eq!(data["data"]["metrics"][0]["value"],1.21);
    }

    #[test]
    fn sr04_numeric_checker_loses_sign_units_and_metric_identity() {
        let (state,id)=setup("credit-build-validation","sr04"); main_execution(&state,&id);
        let result=metric_result(&state,&id,json!({"body":"流动比率 -1.21%，收入 1.21 元。"}));
        let delivery=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[result["resultId"]]})).unwrap();
        assert_eq!(delivery["status"],"READY");
        assert!(crate::delivery::conflicting_numbers(&json!({"body":"营业收入 2025 元"}),&[],&[]).is_empty());
        assert!(!crate::delivery::conflicting_numbers(&json!({"body":"利润 -1.21 元"}),&[json!({"value":-1.21})],&[]).is_empty());
    }

    #[test]
    fn sr05_omitting_adoption_bypasses_checks_and_invalidation() {
        let (state,id)=setup("credit-build-validation","sr05"); main_execution(&state,&id);
        metric_result(&state,&id,json!({"body":"流动比率 1.21 倍"}));
        let delivery=tool_deliver(&state,&id,&json!({"form":"answer","text":"流动比率为 999 倍"})).unwrap();
        let fid="sr_f";
        tool_deliver_self(&state,&id,&json!({"nodeId":"liq","summary":"修订说明","content":{"body":"流动比率 1.21 倍，修订说明"},
          "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid],"location":"正文"}]})).unwrap();
        assert_eq!(deliverable_status(&state,delivery["deliverableId"].as_str().unwrap()),"DELIVERED");
    }

    #[test]
    fn sr06_title_injects_new_business_body_and_fakes_metric_coverage() {
        let (state,id)=setup("credit-build-validation","sr06"); main_execution(&state,&id);
        let result=metric_result(&state,&id,json!({"body":"指标已经核实，详情见证据。"}));
        let delivery=tool_deliver(&state,&id,&json!({"form":"document","title":"版本 1.21\n\n## 新增业务结论\n流动比率 999 倍，建议授信 999 万元。","resultIds":[result["resultId"]]})).unwrap();
        let digest=artifact_digest(&state,delivery["artifactVersionId"].as_str().unwrap());
        let markdown=String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
        assert!(markdown.contains("建议授信 999 万元"));
    }

    #[test]
    fn sr07_frozen_module_dependency_is_not_enforced() {
        let (state,id)=setup("credit-build-validation","sr07");
        let mut effective=(*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
        let report=effective.build_report.as_mut().unwrap();
        let mut upstream=report.retained_modules[0].clone(); upstream.id="upstream".into();
        report.retained_modules[0].depends_on=vec!["upstream".into()]; report.retained_modules.push(upstream);
        let spec=crate::task_contract::build_spec(&effective,&id.task_id,&metric_node("main"),1).unwrap();
        assert_eq!(spec.basis["deps"],json!([]));
    }

    #[test]
    fn sr08_renaming_standard_avoids_independent_review_constraint() {
        let (state,id)=setup("credit-build-validation","sr08");
        let mut effective=(*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
        effective.build_report.as_mut().unwrap().retained_modules[0].requires_independent_review=true;
        assert!(crate::task_contract::build_spec(&effective,&id.task_id,&metric_node("main"),1).is_err());
        let spec=crate::task_contract::build_spec(&effective,&id.task_id,&json!({"nodeId":"liq","title":"流动性核验","assignee":"main","standards":[{"id":"MY-LIQUIDITY","requirement":"核验流动比率"}]}),1).unwrap();
        assert_eq!(spec.mode,"self");
        assert_ne!(spec.basis["requiresIndependentReview"],true);
    }

    #[test]
    fn sr09_replan_removing_pending_result_leaves_unreviewable_global_blocker() {
        let (state,id)=setup("credit-build-validation","sr09"); main_execution(&state,&id);
        tool_plan(&state,&id,&json!({"nodes":[task_node("a")]})).unwrap();
        let digest=node_standard(&state,&id.task_id,"a");
        child_execution(&state,&id.task_id,"child","financial-analyst","a",&digest);
        let child=ExecIdentity{execution_id:"child".into(),role:"financial-analyst".into(),..id.clone()};
        let pending=tool_submit_result(&state,&child,&quote_submission("旧计划提交正文已完成")).unwrap();
        tool_plan(&state,&id,&json!({"nodes":[own_node("replacement",&[])]})).unwrap();
        self_body(&state,&id,"replacement","替代计划已经完成核验");
        let error=tool_deliver(&state,&id,&json!({"form":"answer","text":"当前计划已完成"})).unwrap_err();
        assert!(error.to_string().contains("待验收"),"{error}");
        let error=tool_review_result(&state,&id,&json!({"resultId":pending["resultId"],"decision":"rework"})).unwrap_err();
        assert!(error.to_string().contains("当前计划"),"{error}");
    }

    #[test]
    fn sr10_chart_definition_is_rendered_as_label_only() {
        let markdown=crate::delivery::module_markdown(&json!({"charts":[{"title":"趋势图","metrics":["ratio"],"series":[{"name":"比率","data":[1.21,2.34]}]}]}));
        assert_eq!(markdown,"> 图：趋势图（指标：ratio）");
    }

    #[test]
    fn sr11_multi_metric_requirement_accepts_only_one_metric() {
        let (state,id)=setup("credit-build-validation","sr11"); main_execution(&state,&id);
        let node=json!({"nodeId":"both","title":"两个指标均须核验","assignee":"main","standards":[{"id":"BOTH","requirement":"必须提供 current_ratio 与 revenue 两个指标","metrics":["financials.metrics.current_ratio.latest","financials.revenue"]}]});
        tool_plan(&state,&id,&json!({"nodes":[node]})).unwrap();
        let fid=confirmed_metric(&state,&id.task_id,&id.execution_id,"f","e","financials.metrics.current_ratio.latest");
        let result=tool_deliver_self(&state,&id,&json!({"nodeId":"both","summary":"两个指标已核验","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"BOTH","status":"met","findingRefs":[fid]}]})).unwrap();
        tool_deliver(&state,&id,&json!({"form":"document","resultIds":[result["resultId"]]})).unwrap();
    }

    #[test]
    fn sr12_direct_answer_cannot_apply_requirement_change_without_plan() {
        let (state,id)=setup("credit-build-validation","sr12"); main_execution(&state,&id);
        let delivery=tool_deliver(&state,&id,&json!({"form":"answer","text":"原需求的答复"})).unwrap();
        let error=apply_requirement(&state,&id,"用户变更查询主体和期间",&[]).unwrap_err();
        assert!(error.to_string().contains("没有可返工的计划"));
        assert_eq!(deliverable_status(&state,delivery["deliverableId"].as_str().unwrap()),"DELIVERED");
        assert_eq!(state.db.requirement_version(&id.task_id).unwrap(),1);
    }

    #[test]
    fn sr13_pending_business_question_does_not_block_delivery() {
        let (state,id)=setup("credit-build-validation","sr13"); main_execution(&state,&id);
        tool_plan(&state,&id,&json!({"nodes":[own_node("a",&[])]})).unwrap();
        let result=self_body(&state,&id,"a","本次业务说明已经整理");
        state.db.write(|tx| {tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,expires_at,created_at) VALUES ('q',?,?,'question','PENDING','确认本次计算口径','口径未确认，不能作出最终结论',?,?)",params![id.task_id,id.execution_id,now(),now()])?; Ok(())}).unwrap();
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[result["resultId"]]})).unwrap();
        crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap()).unwrap();
        assert_eq!(task_row(&state.db,&id.task_id).unwrap()["status"],"DELIVERED");
    }

    #[test]
    fn sr14_conflict_checker_ignores_unit_and_rejects_equivalent_units() {
        let c=|value:f64,unit:&str| json!({"metric":"revenue","value":value,"unit":unit,"period":"2025","entity":"A","scope":"合并"});
        assert!(crate::delivery::claim_conflicts(&[("a".into(),vec![c(1.0,"cny")]),("b".into(),vec![c(1.0,"cny_10k")])]).is_empty());
        assert!(!crate::delivery::claim_conflicts(&[("a".into(),vec![c(10000.0,"cny")]),("b".into(),vec![c(1.0,"cny_10k")])]).is_empty());
    }

    #[test]
    fn sr15_document_waiting_confirmation_can_be_masked_by_answer() {
        let (state,id)=setup("credit-build-validation","sr15"); main_execution(&state,&id);
        tool_plan(&state,&id,&json!({"nodes":[own_node("a",&[])]})).unwrap();
        let result=self_body(&state,&id,"a","本次业务说明已经整理");
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[result["resultId"]]})).unwrap();
        tool_deliver(&state,&id,&json!({"form":"answer","text":"文档已准备好，请查看"})).unwrap();
        assert_eq!(deliverable_status(&state,doc["deliverableId"].as_str().unwrap()),"READY");
        assert_eq!(task_row(&state.db,&id.task_id).unwrap()["status"],"DELIVERED");
        let snapshot=crate::snapshot::build_snapshot(&state.db,&id.task_id,"user_test",vec![]).unwrap();
        assert_eq!(snapshot["completion"]["state"],"DELIVERED");
    }

    #[test]
    fn sr16_replacing_source_material_does_not_invalidate_delivery() {
        let (state,id)=setup("credit-build-validation","sr16"); main_execution(&state,&id);
        let upload=|body:&str| crate::materials::upload(&state.db,&state.blobs,&id.task_id,"user_test","source.txt",Some("text/plain"),body.as_bytes(),None,None,None).unwrap();
        let original=upload("流动比率 1.21");
        tool_plan(&state,&id,&json!({"nodes":[metric_node("main")]})).unwrap();
        let fid=confirmed_metric(&state,&id.task_id,&id.execution_id,"f","e","financials.metrics.current_ratio.latest");
        state.db.write(|tx| {tx.tx.execute("UPDATE evidence SET material_version_id=?,quote='流动比率 1.21' WHERE id='e'",params![original["materialVersionId"].as_str().unwrap()])?;Ok(())}).unwrap();
        let result=tool_deliver_self(&state,&id,&json!({"nodeId":"liq","summary":"指标核验完成","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[result["resultId"]]})).unwrap();
        let replacement=upload("更正后流动比率 9.99");
        assert_ne!(original["materialVersionId"],replacement["materialVersionId"]);
        crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap()).unwrap();
        assert_eq!(deliverable_status(&state,doc["deliverableId"].as_str().unwrap()),"DELIVERED");
    }

    #[test]
    fn sr17_rework_revalidates_before_changing_result_and_leaves_delivered_status() {
        let (state,id)=setup("credit-build-validation","sr17"); main_execution(&state,&id);
        tool_plan(&state,&id,&json!({"nodes":[task_node("a")]})).unwrap();
        let digest=node_standard(&state,&id.task_id,"a");
        child_execution(&state,&id.task_id,"child","financial-analyst","a",&digest);
        let child=ExecIdentity{execution_id:"child".into(),role:"financial-analyst".into(),..id.clone()};
        let mut submission=quote_submission("完整的已核验业务正文");
        submission["content"]=json!({"body":"完整的已核验业务正文"});
        let result=tool_submit_result(&state,&child,&submission).unwrap();
        accept_standard(&state,&id,&result).unwrap();
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[result["resultId"]]})).unwrap();
        crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap()).unwrap();
        tool_review_result(&state,&id,&json!({"resultId":result["resultId"],"decision":"rework","reworkItems":[{"standardId":"S","location":"正文","issue":"业务判断错误","expectedChange":"修订业务判断"}]})).unwrap();
        assert_eq!(deliverable_status(&state,doc["deliverableId"].as_str().unwrap()),"DELIVERED");
        assert_eq!(task_row(&state.db,&id.task_id).unwrap()["status"],"DELIVERED");
        assert!(crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap()).is_err());
        assert_eq!(deliverable_status(&state,doc["deliverableId"].as_str().unwrap()),"DELIVERED");
    }
}
