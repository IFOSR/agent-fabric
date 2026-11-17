mod entry_check {
    use super::*;
    #[test]
    fn pure_numeric_allowlist_is_rejected() { review_allowed_literals_cannot_exempt_business_numbers(); }
    #[test]
    fn required_dependency_content_is_not_omitted() { review_dependency_is_not_content_coverage(); }
    #[test]
    fn business_sentence_is_not_a_valid_literal_exemption() {
        let (state, id) = setup("credit-build-validation", "entry_check_sentence");
        main_execution(&state, &id);
        tool_plan(&state, &id, &json!({"nodes":[metric_node("main")]})).unwrap();
        let fid = confirmed_metric(&state, &id.task_id, &id.execution_id, "f_entry", "ev_entry", "financials.metrics.current_ratio.latest");
        let submitted = tool_deliver_self(&state, &id, &json!({
            "nodeId":"liq", "summary":"指标已核算",
            "content":{"body":"流动比率为 999。", "allowedLiterals":["流动比率为 999"]},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]
        }));
        if let Ok(module) = submitted {
            let delivered = tool_deliver(&state, &id, &json!({"form":"document", "resultIds":[module["resultId"]]}));
            if let Ok(doc) = delivered {
                let text = document_text(&state, &doc);
                assert!(!text.contains("流动比率为 999"), "verified claim is 1.21 but unverified 999 reached document through sentence allowlist: {text}");
            }
        }
    }
}
