mod phase_three_review_probes {
    use super::*;

    fn start(name: &str) -> (AppState, ExecIdentity) {
        let (state, id) = setup("credit-build-validation", name);
        main_execution(&state, &id);
        (state, id)
    }
    fn document_text(state: &AppState, doc: &Value) -> String {
        String::from_utf8(state.blobs.read(&artifact_digest(state, doc["artifactVersionId"].as_str().unwrap())).unwrap()).unwrap()
    }
    fn metric_result(state: &AppState, id: &ExecIdentity, body: &str) -> Result<Value> {
        tool_plan(state, id, &json!({"nodes":[metric_node("main")]})).unwrap();
        let fid = confirmed_metric(state, &id.task_id, &id.execution_id, "f_review", "ev_review", "financials.metrics.current_ratio.latest");
        tool_deliver_self(state, id, &json!({"nodeId":"liq","summary":"指标已核算",
            "content":{"body":body,"data":{"current_ratio":1.21}},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}))
    }

    #[test]
    fn p3_review_non_document_must_not_finish_pending_work() {
        let (state,id)=start("p3_review_pending");
        tool_plan(&state,&id,&json!({"nodes":[task_node("required_analysis")]})).unwrap();
        let delivered=tool_deliver(&state,&id,&json!({"form":"answer","text":"任务已完成，可以交付"}));
        let status=task_row(&state.db,&id.task_id).unwrap()["status"].clone();
        assert!(delivered.is_err() || status != "DELIVERED", "pending delegated work was skipped: {delivered:?}; task={status}");
    }

    #[test]
    fn p3_review_calculation_cannot_replace_verified_value_at_delivery() {
        let (state,id)=start("p3_review_calc_override");
        let module=metric_result(&state,&id,"流动比率为 1.21。").unwrap();
        let delivered=tool_deliver(&state,&id,&json!({"form":"calculation","resultIds":[module["resultId"]],
            "text":"流动比率为 999，已核验无误。","data":{"current_ratio":999}}));
        if let Ok(out)=delivered {
            let row=state.db.read(|c|get_json(c,"SELECT content FROM deliverables WHERE id=?",params![out["deliverableId"].as_str().unwrap()])).unwrap().unwrap();
            let content:Value=serde_json::from_str(row["content"].as_str().unwrap()).unwrap();
            assert_ne!(content["data"]["current_ratio"],999,"unreviewed 999 published against verified 1.21: {content}");
        }
    }

    #[test]
    fn p3_review_document_must_not_omit_required_completed_module() {
        let (state,id)=start("p3_review_omit");
        tool_plan(&state,&id,&json!({"nodes":[own_node("a",&[]),own_node("b",&[])]})).unwrap();
        let a=self_body(&state,&id,"a","第一项必需交付正文");
        self_body(&state,&id,"b","第二项必需交付正文");
        let out=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[a["resultId"]]}));
        if let Ok(doc)=out {
            let text=document_text(&state,&doc);
            let confirmed=crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap());
            assert!(confirmed.is_err() || text.contains("第二项必需交付正文"),"incomplete document confirmed: {confirmed:?}; {text}");
        }
    }

    #[test]
    fn p3_review_module_body_must_match_confirmed_calculation() {
        let (state,id)=start("p3_review_bad_body");
        // Confirmed finding is 1.21, but the module body gives 999.
        if let Ok(module)=metric_result(&state,&id,"流动比率为 999，数据已核验。") {
            if let Ok(doc)=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[module["resultId"]]})) {
                assert!(!document_text(&state,&doc).contains("流动比率为 999"),"unchecked body contradicted verified claim and was published");
            }
        }
    }

    #[test]
    fn p3_review_quote_in_actual_module_body_must_be_usable() {
        let (state,id)=start("p3_review_content_quote");
        let mut node=own_node("a",&[]);
        node["standards"]=json!([{"id":"S","requirement":"说明实际材料检查结论"}]);
        tool_plan(&state,&id,&json!({"nodes":[node]})).unwrap();
        let result=tool_deliver_self(&state,&id,&json!({"nodeId":"a","summary":"检查已完成",
            "content":{"body":"本次已核对全部材料主体和期间一致。"},
            "standardResponses":[{"standardId":"S","status":"met","location":"正文","quote":"本次已核对全部材料主体和期间一致。"}]}));
        assert!(result.is_ok(),"actual content body quote rejected: {result:?}");
    }

    #[test]
    fn p3_review_upstream_revision_must_block_confirmation_of_downstream_document() {
        let (state,id)=start("p3_review_transitive");
        let mut a=own_node("a",&[]);
        a["deliveryRequired"]=json!(false);
        tool_plan(&state,&id,&json!({"nodes":[a,own_node("b",&["a"])]})).unwrap();
        self_body(&state,&id,"a","第一版基础数据");
        let b=self_body(&state,&id,"b","基于第一版基础数据形成的最终说明");
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[b["resultId"]]})).unwrap();
        self_body(&state,&id,"a","已纠正基础数据的第二版");
        assert!(valid_result_for_node(&state.db.read_conn(),&id.task_id,"b").unwrap().is_none());
        let status=deliverable_status(&state,doc["deliverableId"].as_str().unwrap());
        let confirmed=crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap());
        assert!(status=="NEEDS_REVIEW" && confirmed.is_err(),"invalid dependent module can still be confirmed: status={status}, confirm={confirmed:?}");
    }

    #[test]
    fn p3_review_replan_must_invalidate_previously_assembled_document() {
        let (state,id)=start("p3_review_replan");
        let mut a=own_node("a",&[]);
        tool_plan(&state,&id,&json!({"nodes":[a.clone()]})).unwrap();
        let r=self_body(&state,&id,"a","原有主体的交付内容");
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[r["resultId"]]})).unwrap();
        a["inputs"]=json!({"entity":"另一主体","period":"2025"});
        tool_plan(&state,&id,&json!({"nodes":[a]})).unwrap();
        let confirmed=crate::runtime::confirm_report(&state,&id.task_id,"user_test",doc["artifactVersionId"].as_str().unwrap());
        assert!(confirmed.is_err(),"document using replaced contract can still be confirmed: {confirmed:?}");
    }

    #[test]
    fn p3_review_nested_business_failure_is_not_successful_operation() {
        let (state,id)=start("p3_review_operation");
        // Exact result envelope used by tool_plugin_call for an HTTP 200 response.
        let receipt=json!({"pluginId":"p","operationId":"lookup","connectionId":"c","httpStatus":200,
            "effect":"read","result":{"state":"FAILED","success":false,"error":"business rejected"},"digest":"fixture"});
        state.db.write(|tx|{tx.tx.execute("INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,created_at,completed_at) VALUES ('tc_bad',?,?,'af.plugin_call','{}','COMPLETED',?,?,?)",params![id.task_id,id.execution_id,receipt.to_string(),now(),now()])?;Ok(())}).unwrap();
        let delivered=tool_deliver(&state,&id,&json!({"form":"operation","title":"操作成功回执","receipt":{"toolCallId":"tc_bad"}}));
        assert!(delivered.is_err(),"HTTP completion was mistaken for business success: {delivered:?}");
    }

    #[test]
    fn p3_review_evidence_only_module_must_keep_reference_index() {
        let (state,id)=start("p3_review_evidence");
        let mut node=own_node("a",&[]);
        node["standards"]=json!([{"id":"S","requirement":"说明材料核查依据"}]);
        tool_plan(&state,&id,&json!({"nodes":[node]})).unwrap();
        state.db.write(|tx|{tx.tx.execute("INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES ('ev_only',?,'artv_test','page 1','材料来源原文','frozen-digest',?)",params![id.task_id,now()])?;Ok(())}).unwrap();
        let r=tool_deliver_self(&state,&id,&json!({"nodeId":"a","summary":"完成材料核对","content":{"body":"根据材料来源完成核查。"},
            "standardResponses":[{"standardId":"S","status":"met","evidenceRefs":["ev_only"]}]})).unwrap();
        let doc=tool_deliver(&state,&id,&json!({"form":"document","resultIds":[r["resultId"]]})).unwrap();
        let text=document_text(&state,&doc);
        assert!(!text.contains("本次交付未引用外部材料"),"real frozen evidence omitted from reference index: {text}");
    }

    #[test]
    fn p3_review_reverting_title_must_not_return_superseded_delivery() {
        let (state,id)=start("p3_review_idempotence");
        tool_plan(&state,&id,&json!({"nodes":[own_node("a",&[])]})).unwrap();
        let r=self_body(&state,&id,"a","已核验的模块正文");
        let args=json!({"form":"document","title":"原始标题","resultIds":[r["resultId"]]});
        let first=tool_deliver(&state,&id,&args).unwrap();
        tool_deliver(&state,&id,&json!({"form":"document","title":"另一个标题","resultIds":[r["resultId"]]})).unwrap();
        let third=tool_deliver(&state,&id,&args).unwrap();
        let status=deliverable_status(&state,third["deliverableId"].as_str().unwrap());
        assert!(matches!(status.as_str(),"READY"|"DELIVERED"),"reverting title returned unusable superseded delivery {} (original {}), status={status}",third["deliverableId"],first["deliverableId"]);
    }
}
