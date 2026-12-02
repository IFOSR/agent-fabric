// Regression tests use the real database, frozen scenario and rendering path.
const KEYS: &[&str] = &[
    "subject",
    "industry",
    "operations",
    "financial",
    "risk",
    "recommendation",
    "sensitivity",
    "missing",
];

#[test]
fn structured_tables_use_the_publication_fact_gate_and_preserve_saved_work() {
    let (state,id)=setup();
    freeze_legacy_delivery(&state,&id);
    let fid=commit_finding(&state,&id,&finding_args(0.1,"financials.asset_liability_ratio.latest"),None,false).unwrap()["findingId"].clone();
    let selector=format!("financials.asset_liability_ratio.latest!{}",fid.as_str().unwrap());
    let mut report=render_args(KEYS);
    let section=&mut report["sections"][3];
    section["body"]=json!(format!("{}\n\n{{{{table:verified}}}}",section["body"].as_str().unwrap()));
    section["findingIds"]=json!([fid]);
    section["tables"]=json!([{"id":"verified","columns":["指标","核实值"],
        "rows":[[{"text":"资产负债率"},{"claim":selector}]]}]);
    report["stage"]=json!(true);
    let saved=tool_report_render(&state,&id,&report).unwrap();
    assert_eq!(saved["bindingFeedback"]["issueCount"],0);
    let snapshot=||state.db.read(|c|get_all_json(c,"SELECT section_key,content FROM report_section_drafts WHERE task_id=? ORDER BY section_key",params![id.task_id])).unwrap();
    let before=snapshot();
    assert!(tool_report_render(&state,&id,&json!({"stage":true,"sections":[
        {"key":"subject","body":"此修改不应保存"},
        {"key":"financial","tables":[{"id":"verified","columns":["指标","值"],"rows":[[{"value":123}]]}]}
    ]})).is_err());
    assert_eq!(snapshot(),before);
    let mut invalid=report.clone();invalid["stage"]=json!(false);invalid["assessOnly"]=json!(true);
    invalid["sections"][3]["tables"][0]["rows"][0][1]=json!({"text":"未经核实123.45亿元"});
    let checked=tool_report_render(&state,&id,&invalid).unwrap();
    assert_eq!(checked["canPublish"],false);
    assert!(complete_diagnostic_issues(&state,&id,&checked).iter().any(|i|
        i["code"]=="SECTION_CONTENT_INVALID" && i["message"].as_str().unwrap().contains("123.45")));
    // A missing selector cannot be disguised as an empty/zero cell.
    invalid["sections"][3]["tables"][0]["rows"][0][1]=json!({"claim":"nonexistent"});
    let checked=tool_report_render(&state,&id,&invalid).unwrap();
    assert_eq!(checked["canPublish"],false);
    assert!(complete_diagnostic_issues(&state,&id,&checked).iter().any(|i|i["code"]=="CLAIM_BINDING_INVALID"));
    report["stage"]=json!(false);
    let published=tool_report_render(&state,&id,&report).unwrap();
    let digest:String=state.db.read(|c|c.query_row("SELECT blob_digest FROM artifact_versions WHERE id=?",
        params![published["artifactVersionId"].as_str().unwrap()],|r|r.get(0))).unwrap();
    let md=String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
    assert!(md.contains("| 资产负债率 | 10%"));
    assert!(!md.contains("{{table:"));assert!(!md.contains("{{claim:"));
}

#[test]
fn report_ordinals_do_not_require_financial_evidence_or_whitelist_numbers() {
    let body="1. 第一项分析\n2. 第二项分析\n表注：（1）采用合并口径。（2）按原文核对。";
    assert_eq!(render_claim_placeholders(body,&[],&json!([])).unwrap(),body);
    for invalid in ["1. 财务指标为1倍", "表注：（1）指标为1%", "（1）亿元", "| 净亏损 | (1) |", "1.5倍"] {
        assert!(render_claim_placeholders(invalid,&[],&json!([])).is_err(),"{invalid}");
    }
}

#[test]
fn single_section_legacy_bindings_are_persisted_and_reported() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    let finding = commit_finding(&state, &id,
        &finding_args(0.10, "financials.asset_liability_ratio.latest"), None, false).unwrap();
    let fid = finding["findingId"].as_str().unwrap();
    let saved = tool_report_render(&state, &id, &json!({
        "stage":true,"key":"subject","findingIds":[fid],
        "sections":[{"key":"subject","body":"资产负债率为{{claim:financials.asset_liability_ratio.latest}}。"}]
    })).unwrap();
    assert_eq!(saved["sections"][0]["findingCount"], 1);
    assert_eq!(saved["sections"][0]["findingIds"], json!([fid]));
    let stored: String = state.db.read(|c|c.query_row(
        "SELECT content FROM report_section_drafts WHERE task_id=? AND section_key='subject'",
        params![id.task_id], |r|r.get(0))).unwrap();
    let section: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(section["findingIds"], json!([fid]));
    let rendered = render_claim_placeholders(section["body"].as_str().unwrap(),
        &[&json!({"id":fid,"claims":finding_args(0.10,"financials.asset_liability_ratio.latest")["claims"]})], &json!([])).unwrap();
    assert!(rendered.contains("10%"));
    assert_eq!(report_count(&state), 0);
}

#[test]
fn exact_chapter_edits_preserve_work_and_reject_stale_or_overlapping_edits_atomically() {
    let (state,id) = setup();
    freeze_legacy_delivery(&state,&id);
    execution(&state,&id);
    let initial = json!({"stage":true,"sections":[
        {"key":"subject","body":"隆基🙂：旧引用；旧引用。风险分析保留。","findingIds":[],"charts":[{"id":"preserved"}]},
        {"key":"financial","body":"另一章原文"}
    ]});
    tool_report_render(&state,&id,&initial).unwrap();
    let read = || state.db.read(|c|get_all_json(c,"SELECT section_key,content FROM report_section_drafts WHERE task_id=? ORDER BY section_key",params![id.task_id])).unwrap();
    let before = read();
    for edits in [
        json!([{"oldText":"旧引用","newText":"新引用"}]),
        json!([{"oldText":"不存在","newText":"新引用"}]),
        json!([{"oldText":"旧引用","newText":"新引用","expectedCount":2},{"oldText":"旧引用；旧引用","newText":"冲突"}]),
        json!([{"oldText":"旧引用","newText":"新引用","expectedCount":0}]),
    ] {
        assert!(tool_report_render(&state,&id,&json!({"stage":true,"sections":[
            {"key":"financial","body":"不应落库"},{"key":"subject","bodyEdits":edits}
        ]})).unwrap_err().to_string().contains("未保存任何修改"));
        assert_eq!(read(),before,"no chapter is saved if any edit is invalid");
    }
    tool_report_render(&state,&id,&json!({"stage":true,"sections":[{"key":"subject","bodyEdits":[
        {"oldText":"旧引用","newText":"新引用","expectedCount":2},
        {"oldText":"风险分析","newText":"完整风险分析"}
    ]}]})).unwrap();
    let updated: Value = serde_json::from_str(read()[1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(updated["body"],"隆基🙂：新引用；新引用。完整风险分析保留。");
    assert_eq!(updated["charts"],initial["sections"][0]["charts"]);
    assert_eq!(updated["findingIds"],json!([]));
    // Both targets refer to the original body, not intermediate replacements.
    assert_eq!(edit_report_body("甲乙",&json!([
        {"oldText":"甲","newText":"乙"},{"oldText":"乙","newText":"丙"}
    ])).unwrap(),"乙丙");
    assert_eq!(report_count(&state),0);
}

#[test]
fn ambiguous_section_fields_fail_before_any_draft_mutation() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    tool_report_render(&state, &id, &json!({"stage":true,
        "sections":[{"key":"subject","body":"保留此段"}]})).unwrap();
    for args in [
        json!({"stage":true,"findingIds":[],"sections":[{"key":"subject","body":"被覆盖"},{"key":"industry"}]}),
        json!({"stage":true,"key":"industry","sections":[{"key":"subject","body":"被覆盖"}]}),
        json!({"stage":true,"findingIds":["missing"],"sections":[{"key":"subject","findingIds":[],"body":"被覆盖"}]}),
    ] {
        assert!(tool_report_render(&state,&id,&args).unwrap_err().to_string().contains("未保存任何修改"));
    }
    let rows = state.db.read(|c|get_all_json(c,
        "SELECT section_key,content FROM report_section_drafts WHERE task_id=?",params![id.task_id])).unwrap();
    assert_eq!(rows.len(),1);
    assert_eq!(serde_json::from_str::<Value>(rows[0]["content"].as_str().unwrap()).unwrap()["body"],"保留此段");
    let args = json!({"title":"报告标题","body":"正文","findingIds":[],
        "sections":[{"key":"subject","body":"正文","findingIds":[]}]});
    let normalized = normalize_report_section_args(&args).unwrap();
    assert_eq!(normalized["title"],"报告标题");
    assert!(normalized.get("body").is_none());
    assert_eq!(normalized["sections"][0]["body"],"正文");
}

#[test]
fn oversized_context_reassembles_unicode_and_rejects_mixed_versions() {
    let original = json!({"finding":{"statement":"隆基🙂数据\\\"\n".repeat(9000),
        "claims":[{"metric":"financials.revenue","value":123456789}]}});
    let mut args = json!({"findingId":"find_large","contentLimit":317});
    let mut content = String::new();
    loop {
        let page = page_context_payload(original.clone(), &args).unwrap();
        assert_eq!(page["contentPage"]["offset"], content.chars().count());
        assert!(page["content"].as_str().unwrap().chars().count() <= 317);
        assert!(serde_json::to_string(&page).unwrap().len() < 8000);
        content.push_str(page["content"].as_str().unwrap());
        if page["read"].is_null() { break; }
        args = page["read"].clone();
    }
    assert_eq!(serde_json::from_str::<Value>(&content).unwrap(), original);
    assert!(page_context_payload(json!({"changed":true}), &args).unwrap_err()
        .to_string().contains("不能拼接不同版本"));
}

#[test]
fn context_fact_pages_follow_returned_count_without_losing_budget_tail() {
    let (state,id) = setup();
    state.db.write(|tx| {
        for n in 0..7 {
            tx.tx.execute("INSERT INTO context_entries (id,task_id,key,version,value,status,committed_by,created_at) VALUES (?,?,?,1,?,'CONFIRMED','user','2026-01-01')",
                params![format!("fact_{n}"),id.task_id,format!("key_{n}"),"完整事实".repeat(1500)])?;
        }
        Ok(())
    }).unwrap();
    let mut offset = 0;
    let mut keys = Vec::new();
    loop {
        let page = tool_context_read(&state,&id,&json!({"section":"facts","offset":offset,"limit":7})).unwrap();
        let rows = page["facts"].as_array().unwrap();
        assert!(!rows.is_empty());
        keys.extend(rows.iter().map(|r|r["key"].as_str().unwrap().to_string()));
        match page["factsPage"]["nextOffset"].as_u64() {
            Some(next) => {assert_eq!(next,offset+rows.len() as u64);offset=next;}
            None => break,
        }
    }
    assert_eq!(keys,(0..7).map(|n|format!("key_{n}")).collect::<Vec<_>>());
}

fn complete_diagnostic_issues(state: &AppState, id: &ExecIdentity, checked: &Value) -> Vec<Value> {
    let mut issues = Vec::new();
    let mut offset = 0;
    loop {
        let page = tool_context_read(
            state,
            id,
            &json!({"section":"report_validation",
            "diagnosticsSeq":checked["diagnosticsSeq"],"offset":offset,"limit":30}),
        )
        .unwrap();
        issues.extend(page["issues"].as_array().unwrap().iter().cloned());
        match page["issuesPage"]["nextOffset"].as_u64() {
            Some(next) => {
                assert!(next > offset);
                offset = next;
            }
            None => break,
        }
    }
    issues
}

#[test]
fn diagnostic_pages_preserve_every_issue_and_pin_snapshot_without_retrying() {
    let (state, id) = setup();
    let issues: Vec<_> = (0..87)
        .map(|n| {
            json!({"code":"OBLIGATION_INCOMPLETE",
        "section":if n%2==0{"financial"}else{"risk"},"obligationId":format!("OB-{n}"),
        "message":"需要核对证据与口径。".repeat(100)})
        })
        .collect();
    let details = json!({"canPublish":false,"candidateDigest":"original","issues":issues});
    let seq = state
        .db
        .write(|tx| {
            Ok(tx
                .audit(
                    &id.task_id,
                    Some(&id.execution_id),
                    Actor::af(),
                    "report.validation",
                    details.clone(),
                )?
                .seq)
        })
        .unwrap();
    // A newer preflight must not move an in-progress reader to a different set.
    state
        .db
        .write(|tx| {
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::af(),
                "report.validation",
                json!({"canPublish":false,"issues":[]}),
            )?;
            Ok(())
        })
        .unwrap();
    let before = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT seq,type FROM audit_events WHERE task_id=?",
                params![id.task_id],
            )
        })
        .unwrap();
    let mut all = complete_diagnostic_issues(&state, &id, &json!({"diagnosticsSeq":seq}));
    for (n, item) in all.iter_mut().enumerate() {
        assert_eq!(item["issueIndex"], n);
        item.as_object_mut().unwrap().remove("issueIndex");
    }
    assert_eq!(all, issues);
    let filtered = tool_context_read(
        &state,
        &id,
        &json!({"section":"report_validation",
        "diagnosticsSeq":seq,"reportSection":"risk","offset":3,"limit":2}),
    )
    .unwrap();
    assert_eq!(filtered["candidateDigest"], "original");
    assert_eq!(filtered["issueCount"], 87);
    assert_eq!(filtered["issuesPage"]["total"], 43);
    assert_eq!(filtered["issuesPage"]["nextOffset"], 5);
    assert_eq!(filtered["issues"][0]["issueIndex"], 7);
    assert_eq!(filtered["readDiagnostics"],json!({"section":"report_validation",
        "diagnosticsSeq":seq,"reportSection":"risk","offset":5,"limit":2}));
    // Follow returned continuations only. The byte/character budget can return
    // fewer issues than requested, and chapter-relative offsets are not global.
    let mut read = json!({"section":"report_validation","diagnosticsSeq":seq,
        "reportSection":"risk","limit":30});
    let mut risk_indices = Vec::new();
    while !read.is_null() {
        let page = tool_context_read(&state,&id,&read).unwrap();
        risk_indices.extend(page["issues"].as_array().unwrap().iter()
            .map(|i|i["issueIndex"].as_u64().unwrap()));
        read = page["readDiagnostics"].clone();
        if !read.is_null() {
            assert_eq!(read["reportSection"],"risk");
            assert_eq!(read["offset"],risk_indices.len());
        }
        assert!(risk_indices.len()<=43,"the last page must not loop back to zero");
    }
    assert_eq!(risk_indices,(1..87).step_by(2).collect::<Vec<_>>());
    assert_eq!(
        filtered["issueSummary"]["financial"]["OBLIGATION_INCOMPLETE"],
        44
    );
    let after = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT seq,type FROM audit_events WHERE task_id=?",
                params![id.task_id],
            )
        })
        .unwrap();
    assert_eq!(
        before, after,
        "reading diagnostics must not consume the repair budget"
    );
    assert!(report_validation::read_diagnostics(
        &state,
        "other_task",
        &json!({"diagnosticsSeq":seq})
    )
    .is_err());
    assert!(tool_context_read(
        &state,
        &id,
        &json!({"section":"report_validation","diagnosticsSeq":seq+1000})
    )
    .is_err());
}

#[test]
fn oversized_diagnostic_is_unicode_paged_and_reassembled_without_clipped_json() {
    let (state, id) = setup();
    let item = json!({"code":"DECISION_NOT_RESOLVED","section":"recommendation",
        "message":"精确值与取整值须核查原文📄。".repeat(2000),"decision":{"status":"conflicting_evidence"}});
    let seq = state
        .db
        .write(|tx| {
            Ok(tx
                .audit(
                    &id.task_id,
                    Some(&id.execution_id),
                    Actor::af(),
                    "report.validation",
                    json!({"canPublish":false,"issues":[item]}),
                )?
                .seq)
        })
        .unwrap();
    let page = tool_context_read(
        &state,
        &id,
        &json!({"section":"report_validation","diagnosticsSeq":seq}),
    )
    .unwrap();
    assert!(page.to_string().chars().count() < 3000);
    assert_eq!(page["issues"][0]["detailPaged"], true);
    let mut text = String::new();
    let mut offset = 0;
    loop {
        let part = tool_context_read(
            &state,
            &id,
            &json!({"section":"report_validation",
            "diagnosticsSeq":seq,"issueIndex":0,"offset":offset,"limit":997}),
        )
        .unwrap();
        assert!(part.get("truncated").is_none());
        text.push_str(part["content"].as_str().unwrap());
        match part["nextOffset"].as_u64() {
            Some(next) => {
                assert!(next > offset);
                assert_eq!(part["readDiagnostics"],json!({"section":"report_validation",
                    "diagnosticsSeq":seq,"issueIndex":0,"offset":next,"limit":997}));
                offset = next;
            }
            None => { assert!(part["readDiagnostics"].is_null()); break; }
        }
    }
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), item);
    assert!(tool_context_read(
        &state,
        &id,
        &json!({"section":"report_validation","diagnosticsSeq":seq,"issueIndex":1})
    )
    .is_err());
}

#[test]
fn invalid_chapter_is_preserved_without_spending_final_repair_budget() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    let mut draft = render_args(&["subject"]);
    draft["draft"] = json!(true);
    draft["sections"][0]["body"] = json!("已写好的分析包含尚未绑定指标 {{claim:not.available}}。");
    let saved = tool_report_render(&state, &id, &draft).unwrap();
    assert_eq!(saved["status"], "FRAGMENTS_STAGED");
    assert_eq!(saved["validated"], false);
    assert_eq!(saved["validation"]["validationScope"], "chapter");
    assert_eq!(saved["validation"]["canPublish"], false);
    assert!(!saved["validation"]["issues"].as_array().unwrap().is_empty());
    let body: String = state.db.read(|c| c.query_row("SELECT json_extract(content,'$.body') FROM report_section_drafts WHERE task_id=? AND section_key='subject'", params![id.task_id],|r|r.get(0))).unwrap();
    assert_eq!(body, draft["sections"][0]["body"].as_str().unwrap());
    assert_eq!(report_count(&state), 0);
    // Final preflight remains strict and starts its own first repair attempt.
    let checked = tool_report_render(
        &state,
        &id,
        &json!({"title":"验证报告","useDraft":true,"assessOnly":true,"sections":[]}),
    )
    .unwrap();
    assert_eq!(checked["canPublish"], false);
    assert_eq!(checked["noProgressAttempts"], 1);
}

fn semantic_fixture(metric: &str) -> (Value, Value) {
    let finding = json!({
        "id": "finding_confirmed",
        "claims": [{
            "metric": metric,
            "value": 100.0,
            "unit": if metric.contains("margin") { "ratio" } else { "cny" },
            "entity": "测试主体",
            "period": "2025",
            "scope": "合并",
            "evidenceId": "evidence_1"
        }]
    });
    let section = json!({"key":"financial"});
    (finding, section)
}

#[test]
fn compiled_claim_units_are_checked_before_publication() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    let finding = commit_finding(
        &state,
        &id,
        &finding_args(0.1, "financials.asset_liability_ratio.latest"),
        None,
        false,
    )
    .unwrap();
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    args["sections"][3]["findingIds"] = json!([finding["findingId"]]);
    args["sections"][3]["body"] = json!(format!(
        "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}个百分点。",
        args["sections"][3]["body"].as_str().unwrap()
    ));
    let checked = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(checked["canPublish"], false);
    assert!(checked["issues"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["code"] == "PERCENT_POINT_UNIT_CONFLICT"));
    assert_eq!(report_count(&state), 0);
}

#[test]
fn truncated_chinese_claim_placeholder_returns_diagnostic_without_panicking() {
    let error = render_claim_placeholders(
        "{{claim:财务数据这里是不完整的中文占位符因为输出已被截断",
        &[],
        &json!([]),
    )
    .unwrap_err();
    assert!(error.to_string().contains("claim 占位符未闭合"));
}

#[test]
fn semantic_gate_rejects_confirmed_fact_written_as_unavailable() {
    let (finding, section) = semantic_fixture("financials.metrics.revenue");
    let findings = vec![&finding];
    let issues = report_validation::semantic_issues(
        &section,
        &findings,
        "营业收入已确认，但营业收入未取得。",
    );
    assert_eq!(issues[0]["code"], "CONFIRMED_CLAIM_WRITTEN_AS_UNAVAILABLE");
}

#[test]
fn semantic_gate_does_not_bind_unrelated_missing_disclosure() {
    let (finding, section) = semantic_fixture("financials.metrics.revenue");
    let findings = vec![&finding];
    let issues = report_validation::semantic_issues(
        &section,
        &findings,
        "营业收入已确认。征信报告未取得，需补充核验。",
    );
    assert!(
        issues.is_empty(),
        "unrelated disclosure was treated as revenue failure: {issues:?}"
    );
}

#[test]
fn semantic_gate_separates_peer_samples_and_assumptions_from_borrower_results() {
    let (finding,section) = semantic_fixture("financials.income.revenue");
    for body in [
        "同业对比口径说明：公开渠道未取得同期同业逐家分产品毛利率与收入份额的完整可比样本。",
        "本公司营业收入已确认，但同业收入未取得。",
    ] {
        assert!(report_validation::semantic_issues(&section,&[&finding],body).is_empty(),"{body}");
    }
    for body in [
        "本公司营业收入未取得，同业样本也不全。",
        "同业对比：测试主体营业收入未取得。",
        "与同业相比，本企业营业收入待核实。",
    ] {
        assert!(!report_validation::semantic_issues(&section,&[&finding],body).is_empty(),"{body}");
    }
    let (assumption,section) = semantic_fixture("sensitivity.assumptions.payables_days_reduction");
    for body in [
        "本次评价未取得央行征信报告、行内授信台账、担保登记与账期履约明细。",
        "账期缩短假设已登记，定量敏感性结果待测算。",
    ] {
        assert!(report_validation::semantic_issues(&section,&[&assumption],body).is_empty(),"assumption is not a result: {body}");
    }
    assert!(!report_validation::semantic_issues(&section,&[&assumption],
        "sensitivity.assumptions.payables_days_reduction 参数缺失。").is_empty());
    let (result,section) = semantic_fixture("sensitivity.payables.cash_outflow");
    assert!(!report_validation::semantic_issues(&section,&[&result],"账期缩短敏感性结果待测算。").is_empty());
}

#[test]
fn comparative_claims_reject_reversed_years_and_wrong_direction_without_cross_metric_inference() {
    let section=json!({"key":"financial"});
    let finding=json!({"id":"f","claims":[
        {"metric":"accounts_receivable","entity":"company","scope":"合并","period":"2024","value":139.41,"unit":"cny"},
        {"metric":"accounts_receivable","entity":"company","scope":"consolidated","period":"2025","value":115.51,"unit":"元"},
        {"metric":"inventory","entity":"company","scope":"合并","period":"2025","value":145.42,"unit":"cny"}
    ]});
    let check=|text|report_validation::semantic_issues(&section,&[&finding],text);
    assert!(check("应收由{{claim:accounts_receivable@2024}}降至{{claim:accounts_receivable@2025}}。").is_empty());
    let wrong=check("应收从{{claim:accounts_receivable@2024}}增加至{{claim:accounts_receivable@2025}}。");
    assert_eq!(wrong[0]["code"],"COMPARISON_DIRECTION_CONFLICT");
    let reversed=check("应收由{{claim:accounts_receivable@2025}}升至{{claim:accounts_receivable@2024}}。");
    assert_eq!(reversed[0]["code"],"COMPARISON_PERIOD_REVERSED");
    assert!(check("由{{claim:inventory@2025}}降至{{claim:accounts_receivable@2025}}。").is_empty(),
        "different metric is outside this narrowly scoped checker");
    assert!(check("由{{claim:unknown}}降至{{claim:accounts_receivable@2025}}。").is_empty(),
        "binding errors belong to binding validation");
}

#[test]
fn single_growth_row_checks_factual_direction_not_policy_orientation() {
    let section=json!({"key":"industry"});
    let finding=json!({"id":"f","claims":[
        {"metric":"industry.metrics.solar_power_investment_completed_yoy","period":"2025","value":-37.36,"unit":"percent"},
        {"metric":"financials.metrics.asset_growth.latest","period":"2025","value":0.6296,"unit":"percent"},
        {"metric":"financials.metrics.revenue_growth.latest","period":"2025","value":-14.8158,"unit":"percent"}
    ]});
    let check=|text| report_validation::semantic_issues(&section,&[&finding],text);
    for text in [
        "| 投资同比 | {{claim:industry.metrics.solar_power_investment_completed_yoy@2025}} | 正向 | 投资仍在扩张 |",
        "| 总资产增长率 | {{claim:financials.metrics.asset_growth.latest@2025}} | 资产收缩主要来自存货压降 |",
    ] {assert!(check(text).iter().any(|i|i["code"]=="GROWTH_DIRECTION_CONFLICT"),"{text}");}
    for text in [
        "| 销售收入增长率 | {{claim:financials.metrics.revenue_growth.latest@2025}} | 收入收缩 |",
        "| 投资同比 | {{claim:industry.metrics.solar_power_investment_completed_yoy@2025}} | 正向指标 | 投资下降 |",
        "| 投资同比 | {{claim:industry.metrics.solar_power_investment_completed_yoy@2025}} | 并非投资扩张 |",
        "| 总资产增长率 | {{claim:financials.metrics.asset_growth.latest@2025}} | 资产小幅增长，但收入下降 |",
        "| 总资产增长率 | {{claim:financials.metrics.asset_growth.latest@2025}} | 不代表资产收缩 |",
        "| 投资与资产 | {{claim:industry.metrics.solar_power_investment_completed_yoy@2025}} | {{claim:financials.metrics.asset_growth.latest@2025}} | 资产增长 |",
    ] {assert!(check(text).is_empty(),"{text}");}
}

#[test]
fn unavailable_status_respects_explicit_year_and_single_metric_row() {
    let section=json!({"key":"operations"});
    let finding=json!({"id":"f","claims":[
        {"metric":"operations.supply_chain.logistics_cost_ratio","period":"2023","value":0.0251,"unit":"ratio","entity":"company"},
        {"metric":"financials.revenue","period":"2025","value":12,"unit":"cny","entity":"company"}
    ]});
    let check=|text| report_validation::semantic_issues(&section,&[&finding],text);
    let old="| 履约成本占营业成本比重 | 2023年同口径单独披露数未在公开年报中分开列示 |";
    assert_eq!(check(old)[0]["code"],"CONFIRMED_CLAIM_WRITTEN_AS_UNAVAILABLE");
    assert!(check("2024年履约成本占营业成本未取得。").is_empty());
    assert!(check("2025年同业营业收入未取得。").is_empty());
    assert!(check("2024年营业收入未取得。").is_empty());
    assert!(!check("2025年营业收入未取得。").is_empty());
    assert!(check("| 履约成本占营业成本 | {{claim:financials.revenue@2025}}；2023年独立运输成本未取得 | ").is_empty());
}

#[test]
fn monthly_average_cannot_be_labeled_as_a_single_date_observation() {
    let section=json!({"key":"industry"});
    let finding=json!({"id":"f","claims":[{"metric":"industry.metrics.spi_monthly_average","value":14.38,"unit":"point","period":"2025"}]});
    let check=|label:&str|report_validation::semantic_issues(&section,&[&finding],&format!("| {label} | {{{{claim:industry.metrics.spi_monthly_average@2025}}}} |"));
    for label in ["SPI（2025年一季度末点位，非年均值）","SPI（2025年3月31日点位）","SPI时点观察"] {
        assert_eq!(check(label)[0]["code"],"OBSERVATION_WINDOW_CONFLICT");
    }
    assert!(check("SPI月均值（2025年3月，非年均值）").is_empty());
    assert!(check("SPI月均点位").is_empty(),"point is also the unit of a monthly index average");
}

#[test]
fn draft_text_search_is_literal_paginated_unicode_safe_and_read_only() {
    let (state,id)=setup();
    tool_report_render(&state,&id,&json!({"stage":true,"sections":[
        {"key":"subject","body":"🙂旧措辞\n第二次旧措辞"},
        {"key":"financial","body":"另一章旧措辞"}
    ]})).unwrap();
    let before=state.db.read(|c|get_all_json(c,"SELECT * FROM report_section_drafts WHERE task_id=? ORDER BY section_key",params![id.task_id])).unwrap();
    let read=|args:&Value|tool_context_read(&state,&id,args).unwrap();
    let first=read(&json!({"section":"report_drafts","reportSection":"subject","textSearch":"旧措辞","limit":1}));
    assert_eq!(first["total"],2);assert_eq!(first["nextOffset"],1);
    assert_eq!(first["matches"][0]["excerpt"],"🙂旧措辞");
    let last=read(&json!({"section":"report_drafts","reportSection":"subject","textSearch":"旧措辞","offset":1,"limit":1}));
    assert_eq!(last["nextOffset"],Value::Null);assert_eq!(last["matches"][0]["line"],2);
    assert_eq!(read(&json!({"section":"report_drafts","textSearch":"旧措辞"}))["total"],3);
    assert_eq!(read(&json!({"section":"report_drafts","textSearch":".*"}))["total"],0,"not a regex");
    assert!(tool_context_read(&state,&id,&json!({"section":"report_drafts","textSearch":""})).is_err());
    assert!(tool_context_read(&state,&id,&json!({"section":"report_drafts","reportSection":"nonexistent","textSearch":"旧措辞"})).is_err());
    let after=state.db.read(|c|get_all_json(c,"SELECT * FROM report_section_drafts WHERE task_id=? ORDER BY section_key",params![id.task_id])).unwrap();
    assert_eq!(before,after);assert_eq!(report_count(&state),0);
}

#[test]
fn stage_content_feedback_rechecks_current_text_without_publishing_or_charging_retries() {
    let (state,id)=setup();
    freeze_legacy_delivery(&state,&id);
    let fid=commit_finding(&state,&id,&finding_args(0.1,"financials.asset_liability_ratio.latest"),None,false).unwrap()["findingId"].clone();
    let saved=tool_report_render(&state,&id,&json!({"stage":true,"sections":[{
        "key":"financial","findingIds":[fid],"body":"资产负债率{{claim:financials.asset_liability_ratio.latest}}，参考毛利123%"
    }]})).unwrap();
    assert_eq!(saved["bindingFeedback"]["issueCount"],0);
    assert_eq!(saved["contentFeedback"]["issues"][0]["code"],"SECTION_CONTENT_INVALID");
    assert_eq!(saved["contentFeedback"]["retryBudgetCharged"],false);
    let repaired=tool_report_render(&state,&id,&json!({"stage":true,"sections":[{
        "key":"financial","bodyEdits":[{"oldText":"，参考毛利123%","newText":""}]
    }]})).unwrap();
    assert_eq!(repaired["contentFeedback"]["issueCount"],0);
    assert_eq!(repaired["validated"],false);
    assert_eq!(report_count(&state),0);
    let attempts:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE task_id=? AND type='report.validation'",params![id.task_id],|r|r.get(0))).unwrap();
    assert_eq!(attempts,0,"local feedback cannot spend full preflight retries");
}

#[test]
fn negative_scenario_delta_cannot_be_written_as_a_reduction_magnitude() {
    let section=json!({"key":"sensitivity"});
    let finding=json!({"id":"f","claims":[{"metric":"sensitivity.price.gross_profit_change","value":-59.92,"unit":"cny","period":"2025"}]});
    let check=|text|report_validation::semantic_issues(&section,&[&finding],text);
    assert_eq!(check("毛利减少 {{claim:sensitivity.price.gross_profit_change@2025}}")[0]["code"],"SIGNED_CHANGE_AS_MAGNITUDE");
    assert!(check("毛利变化为 {{claim:sensitivity.price.gross_profit_change@2025}}").is_empty());
    let positive=json!({"id":"f","claims":[{"metric":"sensitivity.margin.gross_profit_change","value":5.992,"unit":"cny"}]});
    assert!(report_validation::semantic_issues(&section,&[&positive],"毛利增加 {{claim:sensitivity.margin.gross_profit_change}}").is_empty());
}

#[test]
fn multi_year_trends_follow_time_order_and_reject_last_year_generalization() {
    let section=json!({"key":"financial"});
    let finding=json!({"id":"f","claims":[
        {"metric":"current_ratio","entity":"company","period":"2023","scope":"合并","value":1.3955,"unit":"times"},
        {"metric":"current_ratio","entity":"company","period":"2024","scope":"合并","value":1.4931,"unit":"times"},
        {"metric":"current_ratio","entity":"company","period":"2025","scope":"合并","value":1.2908,"unit":"times"},
        {"metric":"other","entity":"company","period":"2025","value":1,"unit":"times"}
    ]});
    let row="| 流动比率 | {{claim:current_ratio@2025}} | {{claim:current_ratio@2024}} | {{claim:current_ratio@2023}} |";
    let check=|suffix:&str|report_validation::semantic_issues(&section,&[&finding],&format!("{row} {suffix} |"));
    assert_eq!(check("三年比率逐级回落")[0]["code"],"MULTI_YEAR_TREND_CONFLICT");
    assert_eq!(check("三年持续上升")[0]["code"],"MULTI_YEAR_TREND_CONFLICT");
    assert!(check("先升后降，较上年回落").is_empty());
    assert!(check("不支持三年持续下降").is_empty());
    assert!(check("若三年持续下降则重评").is_empty());
    assert!(check("{{claim:other@2025}}，逐年下降").is_empty(),"mixed metrics not inferred");
    let mut monotonic=finding.clone();
    monotonic["claims"][0]["value"]=json!(1.6);
    assert!(report_validation::semantic_issues(&section,&[&monotonic],&format!("{row} 逐年下降 |")).is_empty(),"sort by year, not displayed order");
}

#[test]
fn published_sources_restore_without_model_copy_and_preserve_revision_edits() {
    let (state,id)=setup();
    freeze_legacy_delivery(&state,&id);
    let mut args=render_args(&["subject","industry","operations","financial","risk","recommendation","sensitivity","missing"]);
    args["sections"][0]["body"]=json!(format!("{}\n\n中文原稿，需要精确保留。", args["sections"][0]["body"].as_str().unwrap()));
    let published=tool_report_render(&state,&id,&args).unwrap();
    let version=published["artifactVersionId"].as_str().unwrap();
    let restore=json!({"stage":true,"sections":[],"restorePublishedVersionId":version});
    let result=tool_report_render(&state,&id,&restore).unwrap();
    assert_eq!(result["restoredSections"].as_array().unwrap().len(),8);
    assert_eq!(result["validated"],false);
    assert_eq!(report_count(&state),1,"restoring is not publication");
    let read=|| {
        let read=tool_context_read(&state,&id,&json!({"section":"report_drafts","reportSection":"subject"})).unwrap();
        serde_json::from_str::<Value>(read["content"].as_str().unwrap()).unwrap()
    };
    assert_eq!(read(),args["sections"][0]);
    tool_report_render(&state,&id,&json!({"stage":true,"sections":[{"key":"subject","bodyEdits":[{"oldText":"中文原稿","newText":"中文修订"}]}]})).unwrap();
    let edited=read();
    let repeat=tool_report_render(&state,&id,&restore).unwrap();
    assert_eq!(repeat["restoredSections"],json!([]));
    assert_eq!(repeat["preservedSections"].as_array().unwrap().len(),8);
    assert_eq!(read(),edited,"repeat cannot overwrite work");
    for bad in [
        json!({"stage":true,"sections":[],"restorePublishedVersionId":"another-task-version"}),
        json!({"stage":true,"sections":[{"key":"subject","body":"覆盖"}],"restorePublishedVersionId":version}),
        json!({"sections":[],"restorePublishedVersionId":version}),
    ] {assert!(tool_report_render(&state,&id,&bad).is_err());assert_eq!(read(),edited);}
    state.db.write(|tx|{tx.tx.execute("UPDATE tasks SET requirement_version=2 WHERE id=?",params![id.task_id])?;Ok(())}).unwrap();
    assert!(tool_report_render(&state,&id,&restore).unwrap_err().to_string().contains("需求版本"));
    let count:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM report_section_drafts WHERE task_id=? AND requirement_version=2",params![id.task_id],|r|r.get(0))).unwrap();
    assert_eq!(count,0);
}

#[test]
fn staged_binding_feedback_locates_existing_claims_without_selecting_or_spending_retries() {
    let (state,id) = setup();
    freeze_legacy_delivery(&state,&id);
    execution(&state,&id);
    let finding = commit_finding(&state,&id,
        &finding_args(0.10,"financials.asset_liability_ratio.latest"),None,false).unwrap();
    let fid = finding["findingId"].as_str().unwrap();
    let section = json!({"key":"subject","findingIds":[],
        "body":"资产负债率 {{claim:financials.asset_liability_ratio.latest}}"});
    let saved = tool_report_render(&state,&id,&json!({"stage":true,"sections":[section]})).unwrap();
    let feedback = &saved["bindingFeedback"];
    assert_eq!(feedback["validationScope"],"claim_bindings_only");
    assert_eq!(feedback["retryBudgetCharged"],false);
    assert_eq!(feedback["issues"][0]["bindingStatus"],"unbound");
    let candidate = &feedback["issues"][0]["candidates"][0];
    assert_eq!(candidate["findingId"],fid);
    assert_eq!(candidate["bound"],false);
    assert_eq!(saved["sections"][0]["findingCount"],0,"suggestions cannot expand bindings");
    let selector = candidate["selector"].as_str().unwrap();
    let repaired = tool_report_render(&state,&id,&json!({"stage":true,"sections":[{
        "key":"subject","findingIds":[fid],"body":format!("资产负债率 {{{{claim:{selector}}}}}")}]})).unwrap();
    assert_eq!(repaired["bindingFeedback"]["issueCount"],0);
    let unknown = tool_report_render(&state,&id,&json!({"stage":true,"sections":[{
        "key":"subject","body":"{{claim:financials.asset_liability_ratio}}"}]})).unwrap();
    assert_eq!(unknown["bindingFeedback"]["issues"][0]["bindingStatus"],"unknown_selector");
    assert_eq!(unknown["bindingFeedback"]["issues"][0]["relatedMetrics"],json!(["financials.asset_liability_ratio.latest"]));
    let attempts:i64 = state.db.read(|c|c.query_row(
        "SELECT count(*) FROM audit_events WHERE task_id=? AND type IN ('report.validation','report.retry_blocked')",
        params![id.task_id],|r|r.get(0))).unwrap();
    assert_eq!(attempts,0);
    assert_eq!(report_count(&state),0);
}

#[test]
fn binding_feedback_preserves_conflicting_candidates_and_exact_scope() {
    let a = json!({"id":"find_a","claims":[{"metric":"sensitivity.cashflow.operating_change","period":"2025","scope":"合并","entity":"测试主体","value":10,"unit":"cny"}]});
    let mut b = a.clone(); b["id"]=json!("find_b");b["claims"][0]["value"]=json!(20);
    let claims = crate::report::claims(&[&a,&b]);
    let section = json!({"key":"sensitivity"});
    let selector = "sensitivity.cashflow.operating_change@2025#合并";
    let error = crate::report::resolve_claim(selector,&claims).unwrap_err();
    let item = report_validation::binding_issue(&section,selector,&claims,&claims,error);
    assert_eq!(item["bindingStatus"],"ambiguous");
    assert_eq!(item["candidateCount"],2);
    for (index,expected) in [(0,10),(1,20)] {
        let candidate=&item["candidates"][index];
        assert_eq!(candidate["bound"],true);
        assert_eq!(crate::report::resolve_claim(candidate["selector"].as_str().unwrap(),&claims).unwrap()["value"],expected);
    }
    let wrong = report_validation::binding_issue(&section,
        "sensitivity.cashflow.operating_change@2025#母公司",&claims,&claims,"wrong scope");
    assert_eq!(wrong["bindingStatus"],"unknown_selector");
    assert_eq!(wrong["candidateCount"],2);
    assert_eq!(wrong["candidates"][0]["scope"],"合并");

    // The real case has many newer-year segment claims before older ones.
    // Bounded feedback must expose the requested year/scope first, not hide it.
    let mut many = vec![claims[0].clone(); 12];
    let mut older = claims[1].clone();
    older["period"] = json!("2023");
    many.push(older);
    let targeted = report_validation::binding_issue(&section,
        "sensitivity.cashflow.operating_change@2023#合并", &[], &many, "unbound");
    assert_eq!(targeted["candidateCount"],13);
    assert_eq!(targeted["exactCandidateCount"],1);
    assert_eq!(targeted["candidates"][0]["period"],"2023");
    assert_eq!(targeted["candidates"][0]["findingId"],"find_b");
    assert_eq!(targeted["bindingStatus"],"unbound");
}

#[test]
fn semantic_gate_rejects_completed_sensitivity_written_as_pending() {
    let (finding, section) = semantic_fixture("sensitivity.results.price_down_10");
    let findings = vec![&finding];
    let issues =
        report_validation::semantic_issues(&section, &findings, "售价下降10%的敏感性结果待测算。");
    assert_eq!(issues[0]["code"], "SENSITIVITY_RESULT_WRITTEN_AS_PENDING");
}

#[test]
fn semantic_gate_allows_real_gap_without_confirmed_claim() {
    let section = json!({"key":"risk"});
    let issues = report_validation::semantic_issues(
        &section,
        &[],
        "客户征信报告未取得。该事项影响需后续核实。",
    );
    assert!(issues.is_empty());
}

#[test]
fn semantic_gate_catches_real_report_table_and_completed_sensitivity_regressions() {
    let (finding, section) = semantic_fixture("financials.metrics.ebitda_margin.latest");
    let issues = report_validation::semantic_issues(
        &section,
        &[&finding],
        "| EBITDA 利润率 | 13.5011% | 未单独披露比较列复算，见文字说明 | 2.6378% |",
    );
    assert!(
        !issues.is_empty(),
        "a table cell boundary must not hide the unavailable status"
    );
    let (finding, section) = semantic_fixture("sensitivity.price.gross_profit_change");
    assert!(!report_validation::semantic_issues(
        &section,
        &[&finding],
        "若后续取得组件均价、开工率与境外占比三组可核实参数，可按冻结公式补做定量敏感性。"
    )
    .is_empty());
}

#[test]
fn presentation_gate_catches_spelled_price_change_and_citations_without_rejecting_margin_change() {
    let (finding, section) = semantic_fixture("sensitivity.assumptions.price_change");
    for body in [
        "| 售价再降五个百分点 | 固定销量与成本 |",
        "同比增速为 0.3873% [12]个百分点。",
    ] {
        assert!(
            !report_validation::presentation_issues(&section, &[&finding], body).is_empty(),
            "missed {body}"
        );
    }
    assert!(report_validation::presentation_issues(
        &section,
        &[&finding],
        "售价下降5%，毛利率下降2个百分点。"
    )
    .is_empty());
}

#[test]
fn presentation_gate_rejects_price_percent_and_percentage_point_mix() {
    let (finding, section) = semantic_fixture("sensitivity.assumptions.price_change");
    let findings = vec![&finding];
    let issues = report_validation::presentation_issues(
        &section,
        &findings,
        "售价下降10%，下降10个百分点。",
    );
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["code"], "PRICE_CHANGE_UNIT_CONFLICT");

    let generic =
        report_validation::presentation_issues(&section, &findings, "同比结果为10%个百分点。");
    assert!(generic
        .iter()
        .any(|i| i["code"] == "PERCENT_POINT_UNIT_CONFLICT"));
}

#[test]
fn presentation_gate_allows_ratio_difference_in_percentage_points() {
    let (finding, section) = semantic_fixture("financials.metrics.margin_change");
    let findings = vec![&finding];
    let issues = report_validation::presentation_issues(
        &section,
        &findings,
        "毛利率由20%降至15%，下降5个百分点。",
    );
    assert!(issues.is_empty());
}

fn execution(state: &AppState, id: &ExecIdentity) {
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_remediation','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",params![id.execution_id,id.task_id,now(),now()])?;
        Ok(())
    }).unwrap();
}
fn report_count(state: &AppState) -> i64 {
    state
        .db
        .read(|c| {
            c.query_row(
                "SELECT count(*) FROM artifact_versions WHERE kind='report'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap()
}
fn set_delivery(state: &AppState, id: &ExecIdentity, auto: bool, target: &str) {
    let mut effective = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
    effective.delivery.auto_compose = auto;
    effective.delivery.completion_target = target.into();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET effective_config=? WHERE id=?",
                params![serde_json::to_string(&effective)?, id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
}

fn add_disclosed_gap_assessments(state: &AppState, id: &ExecIdentity, sections: &mut Value) {
    let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
    for section in sections["sections"].as_array_mut().unwrap() {
        section["assessments"] = json!(effective.delivery.obligations.iter()
            .filter(|o| section["key"] == o.section)
            .map(|o| json!({
                "obligationId": o.id,
                "status": "gap",
                "reason": "本次验收未提供所需原始材料",
                "analysis": "该事项缺少可核验输入，不作为已核实结论",
                "creditImpact": "无法据此作出完整判断",
                "nextAction": "取得对应原始材料后重新评估",
                "review": o.assessment_fields.iter().map(|(field, choices)| (
                    field.clone(),
                    choices.iter().find(|s| ["缺输入", "未核实", "政策待确认"].contains(&s.as_str()))
                        .cloned().unwrap_or_else(|| "观察窗口待确认".into())
                )).collect::<std::collections::BTreeMap<_,_>>()
            }))
            .collect::<Vec<_>>());
    }
}

#[test]
fn full_preflight_uses_saved_candidate_without_publishing_and_detects_changes() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    let mut staged = render_args(KEYS);
    staged["draft"] = json!(true);
    tool_report_render(&state, &id, &staged).unwrap();
    let check = json!({"title":"验证报告","useDraft":true,"assessOnly":true,"sections":[]});
    let checked = tool_report_render(&state, &id, &check).unwrap();
    assert_eq!(checked["canPublish"], true);
    assert_eq!(checked["validationScope"], "full_publication");
    assert!(checked["nextAction"].as_str().unwrap().contains("显式发布"));
    assert_eq!(report_count(&state), 0);
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "ACTIVE"
    );
    let repeated = tool_report_render(&state, &id, &check).unwrap();
    assert_eq!(repeated["cached"], true);
    assert_eq!(repeated["candidateDigest"], checked["candidateDigest"]);
    assert_eq!(report_count(&state), 0, "preflight cache must not publish");
    let mut local = render_args(&["subject"]);
    local["draft"] = json!(true);
    local["sections"][0]["body"] = json!(format!(
        "{}\n补充来源仍需核实，信用判断维持限制。",
        local["sections"][0]["body"].as_str().unwrap()
    ));
    tool_report_render(&state, &id, &local).unwrap();
    let mut publish = check.clone();
    publish["assessOnly"] = json!(false);
    publish["expectedCandidateDigest"] = checked["snapshot"]["candidateDigest"].clone();
    let error = tool_report_render(&state, &id, &publish).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<crate::report::ValidationFailure>()
            .unwrap()
            .0["issues"][0]["code"],
        "CANDIDATE_CHANGED"
    );
    let checked = tool_report_render(&state, &id, &check).unwrap();
    publish["expectedCandidateDigest"] = checked["snapshot"]["candidateDigest"].clone();
    let first = tool_report_render(&state, &id, &publish).unwrap();
    assert_eq!(first["version"], 1);
    // Drafts are consumed on publication. A lost reply must remain replayable
    // using the checked candidate identity without recreating those drafts.
    let replay = tool_report_render(&state, &id, &publish).unwrap();
    assert_eq!(replay["artifactVersionId"], first["artifactVersionId"]);
    assert_eq!(replay["alreadyPublished"], true);
    assert_eq!(report_count(&state), 1);
    publish
        .as_object_mut()
        .unwrap()
        .remove("expectedCandidateDigest");
    let error = tool_report_render(&state, &id, &publish).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<crate::report::ValidationFailure>()
            .unwrap()
            .0["issues"][0]["code"],
        "EMPTY_CANDIDATE"
    );
}

#[test]
fn unanswered_business_decision_invalidates_pass_and_defers_publication_without_duplicate_requests() {
    let (state,id)=setup();
    execution(&state,&id);
    freeze_legacy_delivery(&state,&id);
    set_delivery(&state,&id,true,"research");
    let mut args=render_args(KEYS);
    args["assessOnly"]=json!(true);
    args["autoCompose"]=json!(false);
    let passed=tool_report_render(&state,&id,&args).unwrap();
    assert_eq!(passed["canPublish"],true);
    assert_eq!(report_count(&state),0,"explicit read-only preflight cannot auto publish");
    let cached=tool_report_render(&state,&id,&args).unwrap();
    assert_eq!(cached["cached"],true);
    assert_eq!(report_count(&state),0,"cached pass also respects read-only mode");
    state.db.write(|tx|{
        tx.tx.execute("INSERT INTO human_requests(id,task_id,execution_id,kind,status,title,body,expires_at,created_at) VALUES('pending_spi',?,?,'question','PENDING','SPI月均口径','请选择真实月均数据源',?,?)",params![id.task_id,id.execution_id,now(),now()])?;Ok(())
    }).unwrap();
    args["autoCompose"]=json!(true);
    for _ in 0..4 {
        let blocked=tool_report_render(&state,&id,&args).unwrap();
        assert_eq!(blocked["canPublish"],false);
        assert!(complete_diagnostic_issues(&state,&id,&blocked).iter().any(|i|i["code"]=="USER_DECISION_PENDING"));
        assert_eq!(blocked["noProgressAttempts"],0);
        assert_eq!(blocked["retryBudgetCharged"],false);
        assert_ne!(blocked["candidateDigest"],passed["snapshot"]["candidateDigest"]);
    }
    let mut direct=args.clone();direct["assessOnly"]=json!(false);
    assert!(tool_report_render(&state,&id,&direct).is_err(),"explicit publish cannot bypass a pending answer");
    let mut invalid=args.clone();invalid["sections"][0]["body"]=json!("未经证据核实的数值123元");
    let issues=complete_diagnostic_issues(&state,&id,&tool_report_render(&state,&id,&invalid).unwrap());
    assert!(issues.iter().any(|i|i["code"]=="USER_DECISION_PENDING"));
    assert!(issues.iter().any(|i|i["code"]=="SECTION_CONTENT_INVALID"));
    let requests:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM human_requests WHERE task_id=?",params![id.task_id],|r|r.get(0))).unwrap();
    assert_eq!(requests,1);assert_eq!(report_count(&state),0);
    state.db.write(|tx|{tx.tx.execute("UPDATE human_requests SET status='ANSWERED',answer='继续按月均取证' WHERE id='pending_spi'",[])?;Ok(())}).unwrap();
    args["autoCompose"]=json!(false);
    let answered=tool_report_render(&state,&id,&args).unwrap();
    assert_eq!(answered["canPublish"],true);
    assert_ne!(answered["snapshot"]["candidateDigest"],passed["snapshot"]["candidateDigest"]);
    assert_eq!(report_count(&state),0);
    args["autoCompose"]=json!(true);
    let published=tool_report_render(&state,&id,&args).unwrap();
    assert_eq!(published["autoComposed"],true);assert_eq!(report_count(&state),1);
}

#[test]
fn authorized_research_preflight_publishes_without_another_model_turn() {
    let (state, id) = setup();
    set_delivery(&state, &id, true, "research");
    let mut staged = render_args(KEYS);
    add_disclosed_gap_assessments(&state, &id, &mut staged);
    staged["draft"] = json!(true);
    tool_report_render(&state, &id, &staged).unwrap();

    let checked = tool_report_render(
        &state,
        &id,
        &json!({"title":"研究报告","useDraft":true,"assessOnly":true,"sections":[]}),
    )
    .unwrap();

    assert_eq!(checked["autoComposed"], true);
    assert_eq!(checked["preflightCandidateDigest"].as_str().is_some(), true);
    assert_eq!(report_count(&state), 1);
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "REVIEWING"
    );
}

#[test]
fn formal_decision_preflight_does_not_auto_publish_research_only_result() {
    let (state, id) = setup();
    set_delivery(&state, &id, true, "formal_decision");
    let mut staged = render_args(KEYS);
    add_disclosed_gap_assessments(&state, &id, &mut staged);
    staged["draft"] = json!(true);
    tool_report_render(&state, &id, &staged).unwrap();

    let checked = tool_report_render(
        &state,
        &id,
        &json!({"title":"正式决策报告","useDraft":true,"assessOnly":true,"sections":[]}),
    )
    .unwrap();

    assert_eq!(checked["canPublish"], true);
    assert_eq!(checked["decisionBoundary"], "research_only");
    assert_eq!(report_count(&state), 0);
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "ACTIVE"
    );
}

#[test]
fn explicit_publication_is_idempotent_and_preflight_catches_analysis_omission() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    let args = render_args(KEYS);
    let first = tool_report_render(&state, &id, &args).unwrap();
    let second = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(first["artifactVersionId"], second["artifactVersionId"]);
    assert_eq!(second["alreadyPublished"], true);
    assert_eq!(report_count(&state), 1);
    let mut invalid = args.clone();
    invalid["assessOnly"] = json!(true);
    invalid["sections"][0]["body"] = json!("### 客户概要\n待补");
    assert_eq!(
        tool_report_render(&state, &id, &invalid).unwrap()["canPublish"],
        false
    );
    assert_eq!(report_count(&state), 1);
}

#[test]
fn unchanged_failure_is_bounded_durable_and_not_reset_by_plan_chatter() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    args["sections"][0]["body"] = json!(format!(
        "{}\n未知指标 {{{{claim:not.available}}}}",
        args["sections"][0]["body"].as_str().unwrap()
    ));
    let limit = state.config.policies.limits.report_no_progress_limit.max(2);
    for attempt in 1..=limit {
        let result = tool_report_render(&state, &id, &args).unwrap();
        assert_eq!(result["noProgressAttempts"], attempt);
        // Harmless wording changes must not reset the budget when the same
        // unresolved claim binding keeps failing.
        let body = args["sections"][0]["body"].as_str().unwrap().to_string();
        args["sections"][0]["body"] = json!(format!("{body}\n补充说明 {}", attempt));
        state
            .db
            .write(|tx| {
                tx.audit(
                    &id.task_id,
                    Some(&id.execution_id),
                    Actor::af(),
                    "plan.updated",
                    json!({"note":attempt}),
                )?;
                Ok(())
            })
            .unwrap();
    }
    assert!(report_validation::retry_blocked(&state, &id.task_id, &id.execution_id).unwrap());
    on_exit(&state, &id.task_id, &id.execution_id);
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
    let request_count: i64 = state.db.read(|c| c.query_row(
        "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.validationDecision')=1",
        params![id.task_id], |r| r.get(0))).unwrap();
    assert!(request_count >= 1);
    let config = (*state.config).clone();
    drop(state);
    let state = AppState::new(config).unwrap();
    recover_execution_if_needed(&state, &id.task_id, &id.execution_id);
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
    let request_id: String = state.db.read(|c| c.query_row(
        "SELECT id FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.validationDecision')=1 ORDER BY created_at DESC LIMIT 1",
        params![id.task_id], |r| r.get(0))).unwrap();
    state.db.write(|tx| {
        tx.tx.execute("UPDATE human_requests SET status='ANSWERED',answer=?,answered_by='user',answered_at=? WHERE id=?", params![json!({"decision":"continue"}).to_string(), now(), request_id])?;
        tx.audit(&id.task_id, None, Actor::user("user"), "request.answered", json!({"requestId":request_id}))?;
        Ok(())
    }).unwrap();
    assert!(!report_validation::retry_blocked(&state, &id.task_id, &id.execution_id).unwrap());
    let reset = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(reset["noProgressAttempts"], 1);
}

#[test]
fn failed_decision_handoff_is_retried_and_deduplicated_after_the_limit() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    args["sections"][0]["body"] = json!("无法绑定 {{claim:not.available}}，需要修订本项依据。");
    state.db.write(|tx| {
        tx.tx.execute_batch("CREATE TRIGGER fail_decision_insert BEFORE INSERT ON human_requests BEGIN SELECT RAISE(FAIL, 'injected request storage failure'); END;")?;
        Ok(())
    }).unwrap();
    let limit = state.config.policies.limits.report_no_progress_limit.max(2);
    for _ in 1..limit {
        tool_report_render(&state, &id, &args).unwrap();
    }
    let error = tool_report_render(&state, &id, &args).unwrap_err();
    assert!(error
        .to_string()
        .contains("injected request storage failure"));
    assert_ne!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
    state
        .db
        .write(|tx| {
            tx.tx.execute_batch("DROP TRIGGER fail_decision_insert;")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(tool_report_render(&state, &id, &args).unwrap()["automaticRetryBlocked"],true);
    let waiting=tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(waiting["retryBudgetCharged"],false,"once handed off, waiting is not another repair failure");
    assert!(complete_diagnostic_issues(&state,&id,&waiting).iter().any(|i|i["code"]=="USER_DECISION_PENDING"));
    let count: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING'",
                params![id.task_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(
        count, 1,
        "a failed handoff must recover without creating duplicate questions"
    );
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
}

#[test]
fn draft_allowlist_changes_candidate_identity_and_invalidates_old_validation_cache() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    let mut draft = render_args(KEYS);
    draft["draft"] = json!(true);
    assert_eq!(
        tool_report_render(&state, &id, &draft).unwrap()["status"],
        "DRAFT_SAVED"
    );

    let mut preview = json!({"title":"测试报告","useDraft":true,"sections":[],"assessOnly":true,"allowedLiterals":["04"]});
    let rejected = tool_report_render(&state, &id, &preview).unwrap();

    // Model the durable cache entry created by a rejection in a package that
    // enforces numeric literals. The fixture uses a legacy delivery contract,
    // so inject that prior result to isolate cache identity behavior.
    state.db.write(|tx| {
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::af(),
            "report.validation",
            json!({"candidateDigest":rejected["candidateDigest"],"canPublish":false,"issues":[{"code":"UNBOUND_NUMERIC_LITERAL","message":"业务报告不能将纯数值 04 加入 allowedLiterals"}]}),
        )?;
        Ok(())
    }).unwrap();

    // The corrected exact identifier is a distinct validation input. It must
    // not receive the cached rejection for the prior bare numeric literal.
    preview["allowedLiterals"] = json!(["OB-PV-METRIC-04"]);
    let corrected = tool_report_render(&state, &id, &preview).unwrap();
    assert_ne!(rejected["candidateDigest"], corrected["candidateDigest"]);
    assert_eq!(
        corrected["canPublish"], true,
        "must not reuse the prior numeric-literal rejection"
    );
}

#[test]
fn published_report_waiting_for_user_is_not_automatically_reopened_after_restart() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    tool_report_render(&state, &id, &render_args(KEYS)).unwrap();
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "REVIEWING"
    );
    // Exercise the compatibility edge: old reports have no consumption IDs,
    // and an open plan node must not override the user's review boundary.
    state.db.write(|tx| {
        tx.tx.execute("UPDATE artifact_versions SET meta=json_remove(meta,'$.acceptedResultIds') WHERE task_id=? AND kind='report'",params![id.task_id])?;
        tx.tx.execute("UPDATE plan_nodes SET status='PENDING' WHERE task_id=? AND assignee='main'",params![id.task_id])?;
        Ok(())
    }).unwrap();
    let config = (*state.config).clone();
    drop(state);
    let state = AppState::new(config).unwrap();
    recover_execution_if_needed(&state, &id.task_id, &id.execution_id);
    supervise_idle_mains(&state);
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "REVIEWING"
    );
    assert!(!state.real.is_alive(&id.execution_id));
    assert_eq!(report_count(&state), 1);
    let attempts: i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE task_id=? AND type IN ('recovery.continued','execution.session_rebuilt','recovery.checkpoint_saved')",params![id.task_id],|r|r.get(0))).unwrap();
    assert_eq!(attempts, 0);
}

#[test]
fn partial_report_revision_recovers_even_when_published_plan_is_done() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    tool_report_render(&state, &id, &render_args(KEYS)).unwrap();
    let original =
        state
            .db
            .read(|c| {
                get_json(c,
        "SELECT id,blob_digest FROM artifact_versions WHERE task_id=? AND kind='report'",
        params![id.task_id])
            })
            .unwrap()
            .unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE plan_nodes SET status='DONE' WHERE task_id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let patch = json!({"stage":true,"sections":[{"key":"financial","body":"修订中的财务分析"}]});
    tool_report_render(&state, &id, &patch).unwrap();
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "ACTIVE"
    );
    assert!(report_validation::has_drafts(&state.db.read_conn(), &id.task_id).unwrap());

    // Simulate the old server's persisted state, then restart the application.
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET status='REVIEWING' WHERE id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let config = (*state.config).clone();
    drop(state);
    let state = AppState::new(config).unwrap();
    let process = live_process(&state, &id.execution_id);
    supervise_idle_mains(&state);
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "ACTIVE"
    );
    let resumed: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT count(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                params![id.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(
        resumed, 1,
        "partial revision must resume without an open plan node"
    );
    supervise_idle_mains(&state);
    let resumed_again: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT count(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                params![id.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(
        resumed_again, resumed,
        "a running recovery must not be dispatched twice"
    );
    assert_eq!(
        report_count(&state),
        1,
        "partial drafts are not a new report"
    );
    assert_eq!(
        state
            .db
            .read(|c| get_json(
                c,
                "SELECT id,blob_digest FROM artifact_versions WHERE task_id=? AND kind='report'",
                params![id.task_id]
            ))
            .unwrap()
            .unwrap(),
        original
    );
    kill_process(process);
}

#[test]
fn draft_reconciliation_respects_terminal_states_and_requirement_version() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    tool_report_render(
        &state,
        &id,
        &json!({"stage":true,"sections":[{"key":"financial","body":"已保存"}]}),
    )
    .unwrap();
    for status in ["STOPPED", "STOPPING", "DELIVERED"] {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET status=? WHERE id=?",
                    params![status, id.task_id],
                )?;
                assert!(!report_validation::activate_revision(&tx.tx, &id.task_id)?);
                Ok(())
            })
            .unwrap();
        assert_eq!(task_row(&state.db, &id.task_id).unwrap()["status"], status);
    }
    state.db.write(|tx| {
        tx.tx.execute("UPDATE tasks SET status='REVIEWING',requirement_version=requirement_version+1 WHERE id=?", params![id.task_id])?;
        assert!(!report_validation::activate_revision(&tx.tx, &id.task_id)?);
        Ok(())
    }).unwrap();
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "REVIEWING"
    );
}

#[test]
fn supervisor_composes_after_restart_but_respects_stop_and_authorization() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    set_delivery(&state, &id, false, "research");
    let mut staged = render_args(KEYS);
    staged["draft"] = json!(true);
    tool_report_render(&state, &id, &staged).unwrap();
    assert!(!report_validation::compensate(&state, &id).unwrap());
    assert_eq!(report_count(&state), 0);
    set_delivery(&state, &id, true, "research");
    let config = (*state.config).clone();
    drop(state);
    let state = AppState::new(config).unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET status='STOPPED' WHERE id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    recover_execution_if_needed(&state, &id.task_id, &id.execution_id);
    assert_eq!(report_count(&state), 0);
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
    recover_execution_if_needed(&state, &id.task_id, &id.execution_id);
    assert_eq!(report_count(&state), 1);
}

#[test]
fn late_acceptance_of_old_result_is_not_mistaken_for_consumption() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    state.db.write(|tx|{
        tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('old_result',?,'child',1,1,'结果','[]','[]','[]','[]','REJECTED','2020-01-01T00:00:00Z')",params![id.task_id])?;Ok(())
    }).unwrap();
    let args = render_args(KEYS);
    tool_report_render(&state, &id, &args).unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET review_state='ACCEPTED' WHERE id='old_result'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        goal_completion::unconsumed_results(&state, &id.task_id).unwrap(),
        vec!["old_result"]
    );
    tool_report_render(&state, &id, &args).unwrap();
    assert!(goal_completion::unconsumed_results(&state, &id.task_id)
        .unwrap()
        .is_empty());
}

#[test]
fn source_diagnostic_identifies_nested_input_and_invalidates_with_evidence() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    let input = |text: &str, metric: &str, value: f64| {
        let material = materials::upload(
            &state.db,
            &state.blobs,
            &id.task_id,
            "user_test",
            "计算原文",
            Some("text/plain"),
            text.as_bytes(),
            None,
            None,
            None,
        )
        .unwrap();
        let eid = materials::ensure_evidence(
            &state.db,
            &state.blobs,
            &id.task_id,
            material["materialVersionId"].as_str().unwrap(),
            text,
        )
        .unwrap();
        json!({"metric":metric,"value":value,"unit":"cny","entity":"测试主体","period":"2025","scope":"合并","evidenceId":eid,"quote":text})
    };
    let ta = input(
        "资产总计 1000 元",
        "financials.balance.total_assets",
        1000.0,
    );
    let tl = input(
        "负债合计 100 元",
        "financials.balance.total_liabilities",
        100.0,
    );
    let calculated=tool_calculate(&state,&id,&json!({"key":"fin-source","title":"原值验证","statement":"合并负债与资产计算","ruleId":"K-RULE-MET-DEBT","inputs":{"TA":ta,"TL":tl}})).unwrap();
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    // A selector only in review must receive the same source validation.
    args["sections"][3]["findingIds"] = json!([calculated["findingId"]]);
    args["sections"][3]["assessments"] =
        json!([{"review":{"测算":"{{claim:financials.asset_liability_ratio.latest@2025}}"}}]);
    let fid = calculated["findingId"].as_str().unwrap();
    let original: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT claims FROM findings WHERE id=?",
                params![fid],
                |r| r.get(0),
            )
        })
        .unwrap();
    let mut claims: Value = serde_json::from_str(&original).unwrap();
    claims[2]["derivation"]["inputs"]["TL"]["quote"] = json!("负债合计 999 元");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE findings SET claims=? WHERE id=?",
                params![claims.to_string(), fid],
            )?;
            Ok(())
        })
        .unwrap();
    let failed = tool_report_render(&state, &id, &args).unwrap();
    let issue = &failed["issues"][0];
    assert_eq!(issue["section"], "financial");
    assert_eq!(issue["findingId"], fid);
    assert_eq!(issue["ruleId"], "K-RULE-MET-DEBT");
    assert_eq!(issue["inputPath"], "derivation.inputs.TL");
    assert_eq!(issue["evidenceId"], tl["evidenceId"]);
    let digest = issue["dependencyDigest"].clone();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE evidence SET quote=quote || ' 补充定位' WHERE id=?",
                params![tl["evidenceId"].as_str().unwrap()],
            )?;
            Ok(())
        })
        .unwrap();
    let changed = tool_report_render(&state, &id, &args).unwrap();
    assert_ne!(changed["issues"][0]["dependencyDigest"], digest);
    // A source edit changes the dependency digest, but the issue is still unresolved.
    assert_eq!(changed["noProgressAttempts"], 2);
}

#[test]
fn material_focus_returns_short_unit_header_and_finding_uses_publication_verifier() {
    let (state, id) = setup();
    let material = materials::upload(
        &state.db,
        &state.blobs,
        &id.task_id,
        "user_test",
        "表头分离样本",
        Some("text/plain"),
        "材料说明：这是未经审计的测试样本\n单位：万元\n2024年营业收入 100\n2025年营业收入 120"
            .as_bytes(),
        None,
        None,
        None,
    )
    .unwrap();
    let read = tool_material_read(&state, &id, &json!({"materialVersionId":material["materialVersionId"],"focus":["单位：万元","2024年营业收入"],"maxChars":30})).unwrap();
    let evidence = read["evidence"].as_array().unwrap();
    let header = evidence
        .iter()
        .find(|e| e["quote"] == "单位：万元")
        .unwrap();
    let row = evidence
        .iter()
        .find(|e| e["quote"] == "2024年营业收入 100")
        .unwrap();
    let mut finding = json!({"key":"separate-unit-header","statement":"样本收入来自原文，未经审计，不支持授信决策。","evidenceRefs":[header["evidenceId"],row["evidenceId"]],"claims":[{"metric":"financials.income.revenue","value":1000000,"unit":"cny","period":"2024","sourcePeriod":"2024","scope":"合并口径","evidenceId":row["evidenceId"],"quote":row["quote"],"unitEvidence":{"evidenceId":header["evidenceId"],"quote":header["quote"]}}]});
    commit_finding(&state, &id, &finding, None, false).unwrap();
    finding["claims"][0]["unitEvidence"]["quote"] = json!("单位：亿元");
    assert!(commit_finding(&state, &id, &finding, None, false).is_err());
    let focused = tool_material_read(&state, &id, &json!({"materialVersionId":material["materialVersionId"],"focus":["2024年 营业收入"],"maxChars":20})).unwrap();
    // A focused row no longer silently adds a unit heading outside its page.
    assert!(!focused["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["quote"] == "单位：万元"));
    assert!(focused["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["quote"] == "2024年营业收入 100"));
    let short = tool_material_read(&state, &id, &json!({"materialVersionId":material["materialVersionId"],"focus":["2024年营业收入"],"maxChars":5})).unwrap();
    assert!(short["evidence"].as_array().unwrap().is_empty());
    let absent = tool_material_read(
        &state,
        &id,
        &json!({"materialVersionId":material["materialVersionId"],"focus":["不存在的表头"]}),
    )
    .unwrap();
    assert!(absent["evidence"].as_array().unwrap().is_empty());
}

#[test]
fn unit_header_must_be_real_same_material_and_unambiguous() {
    let (state, id) = setup();
    let material = materials::upload(
        &state.db,
        &state.blobs,
        &id.task_id,
        "user_test",
        "单位原文",
        Some("text/plain"),
        "单位：万元\n资产总计 100".as_bytes(),
        None,
        None,
        None,
    )
    .unwrap();
    let version = material["materialVersionId"].as_str().unwrap();
    let row = materials::ensure_evidence(
        &state.db,
        &state.blobs,
        &id.task_id,
        version,
        "资产总计 100",
    )
    .unwrap();
    let header =
        materials::ensure_evidence(&state.db, &state.blobs, &id.task_id, version, "单位：万元")
            .unwrap();
    let mut claim = json!({"metric":"financials.balance.total_assets","value":1000000,"unit":"cny","evidenceId":row,"quote":"资产总计 100","unitEvidence":{"evidenceId":header,"quote":"单位：万元"}});
    let rules = &state
        .scenarios
        .for_task(&id.task_id)
        .unwrap()
        .unwrap()
        .rules;
    assert!(
        verify_claim_sources(&state, &id.task_id, &claim, rules, &mut HashMap::new(), 0).is_ok()
    );
    claim["unitEvidence"] = json!({"evidenceId":header});
    assert!(verify_claim_sources(&state,&id.task_id,&claim,rules,&mut HashMap::new(),0).is_ok(),"header evidence id is sufficient");
    claim["unitEvidence"]["quote"] = json!("元");
    assert!(verify_claim_sources(&state,&id.task_id,&claim,rules,&mut HashMap::new(),0).is_ok(),"full source still determines 万元 scale");
    claim["value"] = json!(100);
    assert!(
        verify_claim_sources(&state, &id.task_id, &claim, rules, &mut HashMap::new(), 0).is_err()
    );
    claim["value"] = json!(1000000);
    claim["unitEvidence"]["quote"] = json!("单位： 万元");
    assert!(verify_claim_sources(&state,&id.task_id,&claim,rules,&mut HashMap::new(),0).is_ok(),"whitespace is not a business discrepancy");
    let mut unlabelled = claim.clone();
    unlabelled.as_object_mut().unwrap().remove("unitEvidence");
    unlabelled["value"] = json!(100);
    assert!(verify_claim_sources(
        &state,
        &id.task_id,
        &unlabelled,
        rules,
        &mut HashMap::new(),
        0
    )
    .is_err());
    assert!(crate::calculation::verify_raw_input(
        &json!({"value":100,"unit":"cny","quote":"资产总计 100 万元"}),
        "资产总计 100 万元"
    )
    .is_err());
    claim["unitEvidence"]["quote"] = json!("单位：亿元");
    assert!(
        verify_claim_sources(&state, &id.task_id, &claim, rules, &mut HashMap::new(), 0).is_err()
    );
    let another = materials::upload(
        &state.db,
        &state.blobs,
        &id.task_id,
        "user_test",
        "另一份材料",
        Some("text/plain"),
        "单位：万元\n其他内容".as_bytes(),
        None,
        None,
        None,
    )
    .unwrap();
    claim["unitEvidence"] = json!({"evidenceId":materials::ensure_evidence(&state.db,&state.blobs,&id.task_id,another["materialVersionId"].as_str().unwrap(),"单位：万元").unwrap(),"quote":"单位：万元"});
    assert!(
        verify_claim_sources(&state, &id.task_id, &claim, rules, &mut HashMap::new(), 0).is_err()
    );
}

#[test]
fn research_report_cannot_complete_formal_decision_or_reawaken_itself() {
    let (state, id) = setup();
    execution(&state, &id);
    set_delivery(&state, &id, true, "formal_decision");
    state.db.write(|tx|{
        tx.tx.execute("INSERT INTO plan_nodes (id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at) VALUES ('main_report',?,0,'report','报告','main','RUNNING','[]',1,?,?)",params![id.task_id,id.execution_id,now()])?;Ok(())
    }).unwrap();
    let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
    assert_eq!(effective.delivery.obligations.len(), 45);
    let mut args = render_args(KEYS);
    for section in args["sections"].as_array_mut().unwrap() {
        section["assessments"]=json!(effective.delivery.obligations.iter().filter(|o|section["key"]==o.section).map(|o|json!({"obligationId":o.id,"status":"gap","reason":"合成测试缺少本项原始取证材料","analysis":"未取得对应证据，不能将未知推定为无风险","creditImpact":"本项证据不足以支持完整判断","nextAction":"由本项责任角色取得原文后复核","review":o.assessment_fields.iter().map(|(field,choices)|(field.clone(),choices.iter().find(|s|["缺输入","未核实","政策待确认"].contains(&s.as_str())).cloned().unwrap_or_else(||"本次完整观察期间待确认".into()))).collect::<std::collections::BTreeMap<_,_>>()})).collect::<Vec<_>>());
    }
    let published = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(published["completionBlocked"], true);
    assert_eq!(published["assurance"]["decisionBoundary"], "research_only");
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "ACTIVE"
    );
    let status: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT status FROM plan_nodes WHERE id='main_report'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(
        status, "RUNNING",
        "handoff must preserve the open plan rather than permanently block it"
    );
    assert!(report_validation::retry_blocked(&state, &id.task_id, &id.execution_id).unwrap());
    on_exit(&state, &id.task_id, &id.execution_id);
    recover_execution_if_needed(&state, &id.task_id, &id.execution_id);
    assert_eq!(report_count(&state), 1);
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
}

#[test]
fn coverage_handoff_lists_all_required_items_and_keeps_publication_blocked() {
    let (state, id) = setup();
    execution(&state, &id);
    let details = json!({"issues":[
        {"code":"REPORT_METRIC_COVERAGE_MISSING","section":"financial","obligationId":"cash","metrics":["cfo"],"requiredPeriods":["2025","2024","2023"],"message":"经营现金流：请补齐2023至2025年的合并现金流量表。"},
        {"code":"REPORT_METRIC_COVERAGE_MISSING","section":"sensitivity","obligationId":"stress","metrics":["stress_price"],"requiredPeriods":["2025"],"message":"售价敏感性：请提供本期分产品销量与售价。"}
    ]});
    let request_id =
        report_validation::validation_decision_request(&state, &id, &details, "coverage").unwrap();
    let request = get_json(
        &state.db.read_conn(),
        "SELECT body,meta FROM human_requests WHERE id=?",
        params![request_id],
    )
    .unwrap()
    .unwrap();
    let body = request["body"].as_str().unwrap();
    assert!(body.contains("合并现金流量表"));
    assert!(body.contains("本期分产品销量与售价"));
    assert!(body.contains("确认口径不等于确认缺失数值"));
    let meta: Value = serde_json::from_str(request["meta"].as_str().unwrap()).unwrap();
    assert_eq!(meta["decisionImpact"], "formal_decision");
    assert_eq!(meta["issues"].as_array().unwrap().len(), 2);
    assert_eq!(report_count(&state), 0);
}

#[test]
fn concurrent_answer_delivery_resumes_live_main_once_and_preserves_work() {
    let (state, id) = setup();
    execution(&state, &id);
    let details = json!({"issues":[{"code":"DECISION_NOT_RESOLVED","section":"recommendation","message":"请选择合并口径","dependencyDigest":"basis"}]});
    let digest = report_validation::recovery_digest(&state.db.read_conn(), &id.task_id).unwrap();
    let request_id =
        report_validation::validation_decision_request(&state, &id, &details, &digest).unwrap();
    // Another decision must not prevent delivery of this answer.
    let other = json!({"issues":[{"code":"OTHER","section":"sensitivity","message":"情景假设","dependencyDigest":"scenario"}]});
    report_validation::validation_decision_request(&state, &id, &other, &digest).unwrap();
    let answer = json!({"value":"采用2025年年报追溯调整合并口径"});
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE human_requests SET status='ANSWERED',answer=?,answered_at=? WHERE id=?",
                params![answer.to_string(), now(), request_id],
            )?;
            tx.audit(
                &id.task_id,
                Some(&id.execution_id),
                Actor::user("user"),
                "request.answered",
                json!({"requestId":request_id}),
            )?;
            Ok(())
        })
        .unwrap();
    let request = state
        .db
        .read(|conn| {
            get_json(
                conn,
                "SELECT * FROM human_requests WHERE id=?",
                params![request_id],
            )
        })
        .unwrap()
        .unwrap();
    let sent_path = state.config.data_dir.join("resumed-prompts.jsonl");
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(std::fs::File::create(&sent_path).unwrap())
        .spawn()
        .unwrap();
    let process = Arc::new(PiProcess {
        stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
        child: Arc::new(Mutex::new(child)),
        run_state: Arc::new(Mutex::new("IDLE".into())),
        current_message: Arc::new(Mutex::new(None)),
    });
    state.real.put(&id.execution_id, process.clone());
    assert!(!crate::runtime::start_main_if_needed(&state, &id.task_id).unwrap());
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            crate::runtime::answer_request_side_effects(&state, &id.task_id, &request, &answer)
                .unwrap();
        });
        let second = scope.spawn(|| {
            barrier.wait();
            crate::runtime::answer_request_side_effects(&state, &id.task_id, &request, &answer)
                .unwrap();
        });
        first.join().unwrap();
        second.join().unwrap();
    });
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "RUNNING"
    );
    // A late settle while another request is pending retains the handoff state.
    on_record(
        &state,
        &id.task_id,
        &id.execution_id,
        &process,
        json!({"type":"agent_settled"}),
    );
    assert_eq!(
        execution_row(&state.db, &id.execution_id).unwrap()["run_state"],
        "WAITING_USER"
    );
    // Graceful EOF flushes captured prompts, without a timing-dependent sleep.
    state.real.remove(&id.execution_id);
    let child_handle = process.child.clone();
    drop(process);
    child_handle.lock().unwrap().wait().unwrap();
    let sent = std::fs::read_to_string(sent_path).unwrap();
    let records: Vec<Value> = sent
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        records.len(),
        1,
        "duplicate side effect must not replay the decision"
    );
    assert!(records[0]["message"]
        .as_str()
        .unwrap()
        .contains("采用2025年年报追溯调整合并口径"));
    assert!(records[0]["message"]
        .as_str()
        .unwrap()
        .contains(&request_id));
    let checkpoint = checkpoint_snapshot(&state, &id.task_id, &id.execution_id).unwrap();
    assert!(render_checkpoint(&checkpoint, 12_000).contains("采用2025年年报追溯调整合并口径"));
}

#[test]
fn supervisor_delivers_committed_answer_after_interrupted_handoff() {
    let (state, id) = setup();
    execution(&state, &id);
    let details = json!({"issues":[{"code":"DECISION_NOT_RESOLVED","section":"recommendation","message":"请选择口径","dependencyDigest":"basis"}]});
    let request_id =
        report_validation::validation_decision_request(&state, &id, &details, "digest").unwrap();
    // Another pending request must not hide an answer whose delivery failed.
    let other = json!({"issues":[{"code":"OTHER","section":"sensitivity","message":"情景参数","dependencyDigest":"other"}]});
    report_validation::validation_decision_request(&state, &id, &other, "digest").unwrap();
    let answer = json!({"value":"使用已核验的合并口径"});
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE human_requests SET status='ANSWERED',answer=?,answered_at=? WHERE id=?",
                params![answer.to_string(), now(), request_id],
            )?;
            Ok(())
        })
        .unwrap();
    let path = state.config.data_dir.join("recovered-answer.jsonl");
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(std::fs::File::create(&path).unwrap())
        .spawn()
        .unwrap();
    let process = Arc::new(PiProcess {
        stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
        child: Arc::new(Mutex::new(child)),
        run_state: Arc::new(Mutex::new("WAITING_USER".into())),
        current_message: Arc::new(Mutex::new(None)),
    });
    state.real.put(&id.execution_id, process.clone());
    supervise_idle_mains(&state);
    supervise_idle_mains(&state);
    let count:i64=state.db.read(|c|c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='report.decision_resumed'",params![id.task_id],|row|row.get(0))).unwrap();
    assert_eq!(
        count, 1,
        "the committed answer must be delivered once despite another pending request"
    );
    state.real.remove(&id.execution_id);
    let child = process.child.clone();
    drop(process);
    child.lock().unwrap().wait().unwrap();
    let sent = std::fs::read_to_string(path).unwrap();
    assert_eq!(sent.lines().count(), 1);
    assert!(sent.contains("使用已核验的合并口径"));
}

#[test]
fn obsolete_process_exit_cannot_remove_resumed_process() {
    let runtime = RealRuntime::new();
    let make_process = || {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Arc::new(PiProcess {
            stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
            child: Arc::new(Mutex::new(child)),
            run_state: Arc::new(Mutex::new("IDLE".into())),
            current_message: Arc::new(Mutex::new(None)),
        })
    };
    let old = make_process();
    let resumed = make_process();
    runtime.put("exec", old.clone());
    runtime.put("exec", resumed.clone());
    assert!(!runtime.remove_if_current("exec", &old));
    assert!(Arc::ptr_eq(&runtime.get("exec").unwrap(), &resumed));
    assert!(runtime.remove_if_current("exec", &resumed));
    for process in [old, resumed] {
        let mut child = process.child.lock().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

fn answered_question_fixture(state: &AppState, id: &ExecIdentity) -> Value {
    let answer = json!({"value":"继续补齐公开三年数据，不降低报告要求"});
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,answer,answered_at,meta,created_at) VALUES ('req_ordinary',?,?,1,'question','ANSWERED','取数口径','是否补取公开比较年度？','[]',?,?,?,?,?)",
            params![id.task_id,id.execution_id,"9999-12-31T23:59:59.999Z",answer.to_string(),now(),json!({"askId":"req_ordinary","factKey":"comparative_basis","toolCallId":"tc_ordinary"}).to_string(),now()])?;
        tx.tx.execute("INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,created_at) VALUES ('tc_ordinary',?,?,'af.ask_user','{}','RUNNING',?)",params![id.task_id,id.execution_id,now()])?;
        tx.tx.execute("UPDATE executions SET run_state='WAITING_USER' WHERE id=?",params![id.execution_id])?;
        // This unrelated unanswered question cannot swallow the saved answer.
        tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,generation,kind,status,title,body,options,expires_at,meta,created_at) VALUES ('req_other',?,?,1,'question','PENDING','其他问题','征信材料','[]',?,'{}',?)",
            params![id.task_id,id.execution_id,"9999-12-31T23:59:59.999Z",now()])?;
        Ok(get_json(&tx.tx,"SELECT * FROM human_requests WHERE id='req_ordinary'",[])?.unwrap())
    }).unwrap()
}

fn question_capture_runtime(state: AppState) -> AppState {
    use std::os::unix::fs::PermissionsExt;
    let command = state.config.data_dir.join("capture-question.sh");
    let capture = state.config.data_dir.join("question-prompts.jsonl");
    std::fs::write(&command,format!("#!/bin/sh\nIFS= read -r prompt\nprintf '%s\\n' \"$prompt\" > '{}'\n",capture.display())).unwrap();
    std::fs::set_permissions(&command,std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = (*state.config).clone();
    config.pi.command = command.to_string_lossy().into_owned();
    drop(state);
    AppState::new(config).unwrap()
}

#[test]
fn recovery_handoff_storage_failure_is_retryable_and_atomic() {
    let (state,id)=setup();execution(&state,&id);
    state.db.write(|tx|{
        tx.tx.execute_batch("CREATE TRIGGER fail_recovery_request BEFORE INSERT ON human_requests BEGIN SELECT RAISE(FAIL,'injected request failure'); END;")?;Ok(())
    }).unwrap();
    mark_recovery_blocked(&state,&id.task_id,&id.execution_id,"main","恢复失败",3,&[],None);
    assert_eq!(execution_row(&state.db,&id.execution_id).unwrap()["run_state"],"IDLE");
    let audits:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE type='recovery.blocked'",[],|r|r.get(0))).unwrap();
    assert_eq!(audits,0,"failed request creation cannot record a completed handoff");
    state.db.write(|tx|{tx.tx.execute_batch("DROP TRIGGER fail_recovery_request;")?;Ok(())}).unwrap();
    mark_recovery_blocked(&state,&id.task_id,&id.execution_id,"main","恢复失败",3,&[],None);
    mark_recovery_blocked(&state,&id.task_id,&id.execution_id,"main","恢复失败",3,&[],None);
    let count:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM human_requests WHERE status='PENDING'",[],|r|r.get(0))).unwrap();
    assert_eq!(count,1);
    assert_eq!(execution_row(&state.db,&id.execution_id).unwrap()["run_state"],"WAITING_USER");
}

#[tokio::test]
async fn recovery_handoff_answer_reaches_live_execution_once() {
    let (state,id)=setup();execution(&state,&id);
    let process=live_process(&state,&id.execution_id);
    mark_recovery_blocked(&state,&id.task_id,&id.execution_id,"main","恢复失败",3,&[],None);
    let request=state.db.write(|tx|{
        tx.tx.execute("UPDATE human_requests SET status='ANSWERED',answer=?,answered_at=? WHERE task_id=?",
            params![json!({"value":"从已保存进度继续，缩小每次输出"}).to_string(),now(),id.task_id])?;
        tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"request.answered",json!({}))?;
        Ok(get_json(&tx.tx,"SELECT * FROM human_requests WHERE task_id=?",params![id.task_id])?.unwrap())
    }).unwrap();
    let answer:Value=serde_json::from_str(request["answer"].as_str().unwrap()).unwrap();
    crate::runtime::answer_request_side_effects(&state,&id.task_id,&request,&answer).unwrap();
    crate::runtime::answer_request_side_effects(&state,&id.task_id,&request,&answer).unwrap();
    let count:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE type='request.answer_delivered'",[],|r|r.get(0))).unwrap();
    assert_eq!(count,1);
    assert_eq!(execution_row(&state.db,&id.execution_id).unwrap()["run_state"],"RUNNING");
    assert_eq!(report_count(&state),0);
    state.real.remove(&id.execution_id);kill_process(process);
}

#[tokio::test]
async fn ordinary_question_answer_recovers_after_restart_once_despite_other_pending_question() {
    let (state,id) = setup();
    execution(&state,&id);
    let request = answered_question_fixture(&state,&id);
    let state = question_capture_runtime(state); // No in-memory waiter survives.
    supervise_idle_mains(&state);
    supervise_idle_mains(&state);
    let answer: Value = serde_json::from_str(request["answer"].as_str().unwrap()).unwrap();
    crate::runtime::answer_request_side_effects(&state,&id.task_id,&request,&answer).unwrap();
    let count:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE type='request.answer_delivered'",[],|r|r.get(0))).unwrap();
    assert_eq!(count,1,"API retry and supervision must not replay the answer");
    let events=state.db.read(|c|get_all_json(c,"SELECT type FROM audit_events WHERE type='execution.started'",[])).unwrap();
    assert_eq!(events.len(),1);
    if let Some(process)=state.real.remove(&id.execution_id) {
        process.child.lock().unwrap().wait().unwrap();
    }
    let sent=std::fs::read_to_string(state.config.data_dir.join("question-prompts.jsonl")).unwrap();
    assert_eq!(sent.lines().count(),1);
    assert!(sent.contains("req_ordinary"));
    assert!(sent.contains("继续补齐公开三年数据"));
    assert_eq!(report_count(&state),0);
}

#[tokio::test]
async fn ordinary_question_spawn_failure_stays_recoverable_and_live_waiter_is_not_replayed() {
    let (state,id)=setup();execution(&state,&id);
    let request=answered_question_fixture(&state,&id);
    let mut config=(*state.config).clone();config.pi.command="/nonexistent/af-test-pi".into();
    drop(state);let state=AppState::new(config).unwrap();
    let answer:Value=serde_json::from_str(request["answer"].as_str().unwrap()).unwrap();
    assert!(crate::runtime::answer_request_side_effects(&state,&id.task_id,&request,&answer).is_err());
    let count:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE type='request.answer_delivered'",[],|r|r.get(0))).unwrap();
    assert_eq!(count,0,"failed spawn cannot mark an answer delivered");
    let call_state:String=state.db.read(|c|c.query_row("SELECT state FROM tool_calls WHERE id='tc_ordinary'",[],|r|r.get(0))).unwrap();
    assert_eq!(call_state,"RUNNING");
    let state=question_capture_runtime(state);
    // A live original waiter receives its tool response, never a second prompt.
    let process=live_process(&state,&id.execution_id);
    resume_answered_question(&state,&id.task_id,&request,&answer).unwrap();
    let count:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE type='request.answer_delivered'",[],|r|r.get(0))).unwrap();
    assert_eq!(count,0);
    state.real.remove(&id.execution_id);
    process.child.lock().unwrap().kill().unwrap();
    process.child.lock().unwrap().wait().unwrap();
    supervise_idle_mains(&state);
    if let Some(process)=state.real.remove(&id.execution_id) {
        process.child.lock().unwrap().wait().unwrap();
    }
    let sent=std::fs::read_to_string(state.config.data_dir.join("question-prompts.jsonl")).unwrap();
    assert!(sent.contains("继续补齐公开三年数据"));
    let call:Value=state.db.read(|c|get_json(c,"SELECT state,result FROM tool_calls WHERE id='tc_ordinary'",[])).unwrap().unwrap();
    assert_eq!(call["state"],"COMPLETED");
    let result:Value=serde_json::from_str(call["result"].as_str().unwrap()).unwrap();
    assert_eq!(result["requestId"],"req_ordinary");
    assert_eq!(result["answer"]["value"],"继续补齐公开三年数据，不降低报告要求");
}

#[test]
fn pending_main_decision_does_not_prevent_independent_child_recovery() {
    let (state, id) = setup();
    execution(&state, &id);
    tool_plan(&state,&id,&json!({"nodes":[{"nodeId":"financial","title":"独立财务分析","assignee":"financial-analyst","deps":[],"standards":[{"id":"STD-FIN","requirement":"交付可核验的财务结论与依据"}]}]})).unwrap();
    let details = json!({"issues":[{"code":"DECISION_NOT_RESOLVED","section":"recommendation","message":"口径确认","dependencyDigest":"basis"}]});
    report_validation::validation_decision_request(&state, &id, &details, "digest").unwrap();
    let (contract, digest): (String, String) = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT contract_id, standard_digest FROM task_specs WHERE task_id=? AND node_id='financial' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![id.task_id, id.task_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap();
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO executions(id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,task_spec_digest,delivery_mode,created_at,updated_at) VALUES ('independent',?,'sess_independent','financial-analyst','financial','ACTIVE','IDLE','PRESENT',1,'[]',?,?,'DELEGATED',?,?)",params![id.task_id,contract,digest,now(),now()])?;
        tx.tx.execute("UPDATE plan_nodes SET execution_id='independent',status='RUNNING' WHERE task_id=? AND node_id='financial'",params![id.task_id])?;Ok(())
    }).unwrap();
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let process = Arc::new(PiProcess {
        stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
        child: Arc::new(Mutex::new(child)),
        run_state: Arc::new(Mutex::new("IDLE".into())),
        current_message: Arc::new(Mutex::new(None)),
    });
    state.real.put("independent", process.clone());
    recover_execution_if_needed(&state, &id.task_id, "independent");
    let actual = execution_row(&state.db, "independent").unwrap()["run_state"].clone();
    let mut child = process.child.lock().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(
        actual, "RUNNING",
        "only the affected execution should await the decision"
    );
}

/// Read an already-isolated database with its original frozen task revision.
/// This test never syncs packages, runs a model, or writes to the live database.
#[test]
#[ignore = "requires AF_FROZEN_REVIEW_DATA, AF_FROZEN_REVIEW_TASK and AF_FROZEN_REVIEW_OUT"]
fn diagnose_frozen_report_drafts() {
    let data = std::path::PathBuf::from(std::env::var("AF_FROZEN_REVIEW_DATA").unwrap())
        .canonicalize()
        .unwrap();
    assert!(data.starts_with(std::env::temp_dir().canonicalize().unwrap()));
    assert!(data.join("ISOLATED_REPORT_VALIDATION").is_file());
    assert!(!data
        .join("db/af.sqlite")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    let task_id = std::env::var("AF_FROZEN_REVIEW_TASK").unwrap();
    let out = std::path::PathBuf::from(std::env::var("AF_FROZEN_REVIEW_OUT").unwrap());
    let config_path = data.join("review.yaml");
    std::fs::write(&config_path,format!("projectId: frozen-review\ndataDir: {}\nscenario:\n  dir: {}\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\npi:\n  mode: real\n  command: /bin/true\n",data.display(),repo_root().join("scenarios/bank-credit-research").display())).unwrap();
    let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
    let state = AppState::new(config).unwrap();
    let original = task_row(&state.db, &task_id).unwrap();
    let execution_id = latest_main(&state, &task_id).unwrap();
    let exec = execution_row(&state.db, &execution_id).unwrap();
    let id = ExecIdentity {
        task_id: task_id.clone(),
        execution_id,
        role: "main".into(),
        generation: exec["generation"].as_i64().unwrap_or(1),
    };
    // Only the copy is activated to exercise the normal active-task gate.
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET status='ACTIVE' WHERE id=?",
                params![task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let before = report_count(&state);
    let published=get_json(&state.db.read_conn(),"SELECT id,name,meta FROM artifact_versions WHERE task_id=? AND kind='report' ORDER BY version DESC,rowid DESC LIMIT 1",params![task_id]).unwrap();
    let mut language_issues = Vec::new();
    let mut published_assurance = Value::Null;
    if let Some(published) = &published {
        let meta: Value = serde_json::from_str(published["meta"].as_str().unwrap()).unwrap();
        let effective = state.scenarios.for_task(&task_id).unwrap().unwrap();
        let all_findings = get_all_json(
            &state.db.read_conn(),
            "SELECT * FROM findings WHERE task_id=?",
            params![task_id],
        )
        .unwrap();
        let source_sections = meta
            .get("sourceSections")
            .unwrap_or(&meta["sections"])
            .as_array()
            .cloned()
            .unwrap_or_default();
        published_assurance =
            crate::assurance::assess(&effective, &all_findings, &source_sections, true);
        let findings = get_all_json(
            &state.db.read_conn(),
            "SELECT id,claims FROM findings WHERE task_id=? AND state='CONFIRMED'",
            params![task_id],
        )
        .unwrap();
        for section in meta
            .get("sourceSections")
            .unwrap_or(&meta["sections"])
            .as_array()
            .into_iter()
            .flatten()
        {
            let bound: Vec<&Value> = findings
                .iter()
                .filter(|f| {
                    section["findingIds"]
                        .as_array()
                        .is_some_and(|ids| ids.contains(&f["id"]))
                })
                .collect();
            let body = section["body"].as_str().unwrap_or("");
            language_issues.extend(report_validation::semantic_issues(section, &bound, body));
            language_issues.extend(report_validation::presentation_issues(
                section, &bound, body,
            ));
        }
    }
    let mut review_args=json!({"title":"历史冻结草稿预检","assessOnly":true,"autoCompose":false,"useDraft":true,"sections":[]});
    let mut review_scope="saved_drafts";
    if !report_validation::has_drafts(&state.db.read_conn(), &task_id).unwrap() {
        if let Some(published)=&published {
            let meta:Value=serde_json::from_str(published["meta"].as_str().unwrap()).unwrap();
            if meta["sourceSections"].as_array().is_some_and(|s| !s.is_empty()) {
                review_args["sections"]=meta["sourceSections"].clone();
                review_args["useDraft"]=json!(false);
                review_args["title"]=published["name"].clone();
                review_scope="published_source_sections";
            }
        }
    }
    let mut diagnostics = match tool_report_render(&state, &id, &review_args) {
        Ok(details) => details,
        Err(error) => error
            .downcast_ref::<crate::report::ValidationFailure>()
            .expect("diagnostic failed for a reason other than report validation")
            .0
            .clone(),
    };
    // Export the complete durable record, not just the first model-facing page.
    if let Some(seq) = diagnostics["diagnosticsSeq"].as_i64() {
        let raw: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT payload FROM audit_events WHERE task_id=? AND seq=?",
                    params![task_id, seq],
                    |r| r.get(0),
                )
            })
            .unwrap();
        diagnostics = serde_json::from_str(&raw).unwrap();
        diagnostics["diagnosticsSeq"] = json!(seq);
    }
    let after = task_row(&state.db, &task_id).unwrap();
    assert_eq!(original["effective_config"], after["effective_config"]);
    assert_eq!(
        original["scenario_revision_id"],
        after["scenario_revision_id"]
    );
    assert_eq!(before, report_count(&state));
    let result = json!({"taskId":task_id,"originalStatus":original["status"],"scenarioRevisionId":original["scenario_revision_id"],"historicalFrozenRevisionPreserved":true,"modelInvoked":false,"reportCreated":false,"reviewScope":review_scope,"diagnostics":diagnostics,"publishedReportId":published.as_ref().map(|p|&p["id"]),"publishedLanguageIssues":language_issues,"publishedAssuranceRecheck":published_assurance});
    std::fs::write(out, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
}

#[test]
fn legacy_raw_claim_without_quote_still_returns_precise_source_diagnostics() {
    let (state, id) = setup();
    let finding = commit_finding(
        &state,
        &id,
        &finding_args(0.1, "financials.asset_liability_ratio.latest"),
        None,
        false,
    )
    .unwrap();
    // A malformed old stored fact must not lose its identity at the fallback gate.
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE findings SET claims=json_set(claims,'$[2].value',0.75) WHERE id=?",
                params![finding["findingId"].as_str().unwrap()],
            )?;
            Ok(())
        })
        .unwrap();
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    args["sections"][3]["findingIds"] = json!([finding["findingId"]]);
    args["sections"][3]["body"] = json!(format!(
        "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}",
        args["sections"][3]["body"].as_str().unwrap()
    ));
    let result = tool_report_render(&state, &id, &args).unwrap();
    let issue = &result["issues"][0];
    assert_eq!(issue["code"], "SOURCE_VALUE_MISMATCH");
    assert_eq!(issue["section"], "financial");
    assert_eq!(issue["findingId"], finding["findingId"]);
    assert_eq!(issue["evidenceId"], "ev_gate");
    assert_eq!(issue["inputPath"], "claim");
}

#[test]
fn replacing_or_oscillating_blockers_cannot_reset_the_repair_budget() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    execution(&state, &id);
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    let body = args["sections"][0]["body"].as_str().unwrap().to_string();
    let variants = [
        "{{claim:missing.a}}",
        "{{claim:missing.b}}",
        "{{claim:missing.a}} {{claim:missing.b}}",
        "{{claim:missing.a}}",
    ];
    let limit = state.config.policies.limits.report_no_progress_limit.max(2) as usize;
    for step in 0..limit {
        let suffix = variants[step % variants.len()];
        args["sections"][0]["body"] = json!(format!("{body}\n{suffix}"));
        let checked = tool_report_render(&state, &id, &args).unwrap();
        assert_eq!(checked["noProgressAttempts"], step + 1);
    }
    let pending: i64 = state.db.read(|c| c.query_row(
        "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND json_extract(meta,'$.validationDecision')=1",
        params![id.task_id], |r| r.get(0))).unwrap();
    assert!(
        pending > 0,
        "the bounded loop must leave a visible user request"
    );
}

#[test]
fn reducing_issue_set_is_progress_and_heading_numbering_is_normalized() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    let body = args["sections"][0]["body"].as_str().unwrap().to_string();
    for _ in 0..3 {
        args["sections"][0]["body"] = json!(format!(
            "{body}\n{{{{claim:missing.a}}}} {{{{claim:missing.b}}}}"
        ));
        assert_eq!(
            tool_report_render(&state, &id, &args).unwrap()["issues"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    args["sections"][0]["body"] = json!(format!("{body}\n{{{{claim:missing.a}}}}"));
    let reduced = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(reduced["noProgressAttempts"], 1);
    args["sections"][0]["body"] = json!(body);
    for section in args["sections"].as_array_mut().unwrap() {
        section["body"] = json!(section["body"].as_str().unwrap().replace("### ", "## 一、"));
    }
    assert_eq!(
        tool_report_render(&state, &id, &args).unwrap()["canPublish"],
        true
    );
}

#[test]
fn refusal_cannot_bypass_full_report_and_can_publish_only_its_satisfied_contract() {
    let (state, id) = setup();
    execution(&state, &id);
    let mut e = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
    e.delivery.completion_target = "formal_decision".into();
    e.delivery.auto_compose = true;
    // This case exercises the legacy veto policy (a package without a method
    // manifest), where a failed gate still yields a definite refusal. The
    // photovoltaic method now treats gates as conditions instead (D1).
    e.delivery.method = None;
    e.delivery.report_shape = None;
    e.delivery.decision_policy = Some(crate::decision::DecisionPolicy {
        knowledge_ref: "K-PV-DECISION-RESOLUTION".into(),
        semantics: String::new(),
        gates: vec![crate::decision::Gate {
            id: "cash".into(),
            metric: "financials.cashflow.operating_net".into(),
            unit: "cny".into(),
            minimum: 0.,
            exclusive: true,
            years: 3,
        }],
        required_metrics: vec!["financials.cashflow.operating_net".into()],
        report_groups: vec![],
    });
    // Source, evidence and a raw fact take the real commit and renderer paths.
    let source = materials::upload(
        &state.db,
        &state.blobs,
        &id.task_id,
        "user_test",
        "annual.txt",
        Some("text/plain"),
        "测试主体2025年度合并报表：经营活动现金流量净额 -100 元。".as_bytes(),
        None,
        None,
        None,
    )
    .unwrap();
    let ev = materials::ensure_evidence(
        &state.db,
        &state.blobs,
        &id.task_id,
        source["materialVersionId"].as_str().unwrap(),
        "经营活动现金流量净额 -100 元",
    )
    .unwrap();
    let f=commit_finding(&state,&id,&json!({"key":"fin-cfo","title":"经营现金流","statement":"合并经营现金流为负","evidenceRefs":[ev],"claims":[{"metric":"financials.cashflow.operating_net","value":-100,"unit":"cny","entity":"测试主体","period":"2025","scope":"合并","evidenceId":ev,"quote":"经营活动现金流量净额 -100 元"}],"citations":["K-PV-DECISION-RESOLUTION"]}),None,false).unwrap();
    // Test fixture's legacy headings aren't a formal contract; use neutral ones.
    for section in &mut e.delivery.sections {
        section.required_headings = vec!["分析结论".into()];
        section.required_tables.clear();
        section.gap_section = false;
        section.title = section.key.clone();
    }
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET effective_config=? WHERE id=?",
                params![serde_json::to_string(&e)?, id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let prompt = build_system_prompt(&state, &id.task_id, &id.execution_id).unwrap();
    assert!(prompt.contains("定性事项仍须提交 assessments"));
    assert!(!prompt.contains("拒绝路径不需手写 assessments"));
    let mut args = render_args(KEYS);
    for section in args["sections"].as_array_mut().unwrap() {
        section["findingIds"] = json!([f["findingId"]]);
        section["body"]=json!("### 分析结论\n\n本次采用已核验的合并经营现金流审查新增申请。经营现金流为负使企业无法满足连续为正的偿债底线，因此拒绝新增申请。未进行的调查不作无风险认定，外部正面评价不能覆盖该偿债底线。\n\n| 指标 | 结论 |\n|---|---|\n| 经营现金流 | {{claim:financials.cashflow.operating_net@2025}} |\n");
        section["charts"] = json!([{"kind":"flow","title":"风险传导","caption":"负向现金流触发偿债底线，因此拒绝本次新增申请。","steps":["现金流为负","偿债底线失败","拒绝新增申请"]}]);
    }
    args["sections"][0]["decisionContext"] =
        json!({"entity":"测试主体","period":"2025","scope":"合并"});
    args["assessOnly"] = json!(true);
    let incomplete = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(
        incomplete["canPublish"], false,
        "a definite refusal does not satisfy the complete domain report"
    );
    assert_eq!(report_count(&state), 0);
    let coverage = complete_diagnostic_issues(&state, &id, &incomplete);
    assert!(coverage
        .iter()
        .any(|i| i["code"] == "REPORT_METRIC_COVERAGE_MISSING"));
    assert!(coverage
        .iter()
        .any(|i| i["code"] == "OBLIGATION_INCOMPLETE"));
    assert!(
        coverage
            .iter()
            .filter(|i| i["section"] == "sensitivity")
            .count()
            >= 5,
        "all five quantitative scenarios remain required"
    );
    assert!(coverage
        .iter()
        .any(|i| i["requiredPeriods"] == json!(["2025", "2024", "2023"])));
    // A deliberately narrow synthetic contract tests publication separately;
    // it must not pretend a one-fact fixture is a complete photovoltaic report.
    e.delivery
        .obligations
        .retain(|o| o.metrics == vec!["financials.cashflow.operating_net".to_string()]);
    assert!(!e.delivery.obligations.is_empty());
    for o in &mut e.delivery.obligations {
        o.min_periods = 1;
    }
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET effective_config=? WHERE id=?",
                params![serde_json::to_string(&e)?, id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let result = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(result["autoComposed"], true);
    assert_eq!(report_count(&state), 1);
    let raw: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT meta FROM artifact_versions WHERE kind='report'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    let meta: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(meta["assurance"]["decisionBoundary"], "decision_complete");
    assert_eq!(meta["assurance"]["decision"]["incrementalLimitCny"], 0);
    assert_eq!(meta["assurance"]["supported"], 0);
    assert_eq!(
        meta["assurance"]["decisionResolved"],
        e.delivery.obligations.len()
    );
    assert_eq!(meta["sections"].as_array().unwrap().len(), 8);
    assert_eq!(meta["sourceSections"].as_array().unwrap().len(), 8);
    let published = tool_context_read(
        &state,
        &id,
        &json!({"section":"published_report","reportSection":"subject","limit":12000}),
    )
    .unwrap();
    assert_eq!(published["editableSource"], true);
    assert!(published["content"]
        .as_str()
        .unwrap()
        .contains("decisionContext"));
    assert_eq!(
        task_row(&state.db, &id.task_id).unwrap()["status"],
        "REVIEWING"
    );
    let mut wrong = args.clone();
    wrong["sections"][0]["decisionContext"]["entity"] = json!("另一个主体");
    assert_eq!(
        tool_report_render(&state, &id, &wrong).unwrap()["canPublish"],
        false
    );
    let mut omission = args.clone();
    omission["sections"][3]["body"]=json!("### 分析结论\n\n仅写拒绝结论，遗漏核实数据。\n\n| 指标 | 结果 |\n|---|---|\n| 决定 | 拒绝 |\n");
    assert_eq!(
        tool_report_render(&state, &id, &omission).unwrap()["canPublish"],
        false,
        "rejection cannot hide known financial data"
    );
    let mut unresolved = args.clone();
    unresolved["sections"][1]["body"] = json!(format!(
        "{}\n经营情况待核实。",
        args["sections"][1]["body"].as_str().unwrap()
    ));
    assert_eq!(
        tool_report_render(&state, &id, &unresolved).unwrap()["canPublish"],
        false
    );
    for term in ["行业均值口径待统一", "取得参数后后续补做测算"] {
        let mut pending = args.clone();
        pending["sections"][1]["body"] = json!(format!(
            "{}\n{}",
            args["sections"][1]["body"].as_str().unwrap(),
            term
        ));
        let result = tool_report_render(&state, &id, &pending).unwrap();
        assert_eq!(result["canPublish"], false, "{result}");
    }
    assert_eq!(
        report_count(&state),
        1,
        "failed edits must not publish another version"
    );
}

#[test]
fn web_paging_reuses_task_source_without_network_or_duplicate_artifacts() {
    let (state, id) = setup();
    let bytes =
        "这是一份离线的年度报告原文，用来验证已有快照分页。\n经营活动现金流量净额 -100 元。"
            .as_bytes();
    let source = materials::upload(
        &state.db,
        &state.blobs,
        &id.task_id,
        "user_test",
        "source.txt",
        Some("text/plain"),
        bytes,
        None,
        None,
        None,
    )
    .unwrap();
    let vid = source["materialVersionId"].as_str().unwrap();
    let url = "https://unreachable.invalid/annual.pdf";
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions SET kind='web_source',meta=? WHERE id=?",
                params![json!({"url":url,"title":"年报"}).to_string(), vid],
            )?;
            Ok(())
        })
        .unwrap();
    let before: i64 = state
        .db
        .read(|c| c.query_row("SELECT count(*) FROM artifact_versions", [], |r| r.get(0)))
        .unwrap();
    let page = tool_web_fetch(&state, &id, &json!({"url":url,"offset":5,"maxChars":10})).unwrap();
    assert_eq!(page["cached"], true);
    assert_eq!(page["sourceArtifactVersionId"], vid);
    assert_eq!(page["nextOffset"], 15);
    assert_eq!(
        page["text"],
        String::from_utf8_lossy(bytes)
            .chars()
            .skip(5)
            .take(10)
            .collect::<String>()
    );
    let after: i64 = state
        .db
        .read(|c| c.query_row("SELECT count(*) FROM artifact_versions", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(before, after);
}

#[test]
fn report_claim_units_are_written_once_without_changing_magnitude() {
    let f = json!({"id":"f","claims":[
        {"metric":"revenue","value":70347049950.42,"unit":"cny","evidenceId":"ev"},
        {"metric":"margin","value":0.1,"unit":"ratio","evidenceId":"ev"},
        {"metric":"capacity","value":317,"unit":"GW","evidenceId":"ev"}
    ]});
    let body = render_claim_placeholders(
        "收入{{claim:revenue}}元、毛利率{{claim:margin}}%、装机{{claim:capacity}}吉瓦。",
        &[&f],
        &json!([]),
    )
    .unwrap();
    assert!(body.contains("703.4705亿元"));
    assert!(body.contains("10%"));
    assert!(body.contains("317GW"));
    assert!(!body.contains("）元"));
    assert!(!body.contains("）%"));
    assert!(!body.contains("）吉瓦"));
    assert_eq!(
        crate::report::without_repeated_unit("同比改善", &json!({"unit":"cny"})),
        "同比改善"
    );
}

#[test]
fn pdf_claim_uses_same_original_at_commit_and_publication() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    let stream = "BT /F1 12 Tf 72 700 Td (Financial statement) Tj 0 -20 Td (Net margin 0.5) Tj ET";
    let objects=vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        format!("<< /Length {} >>\nstream\n{}\nendstream",stream.len(),stream),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = vec![0];
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    ));
    let material = materials::upload(
        &state.db,
        &state.blobs,
        &id.task_id,
        "user_test",
        "financial.pdf",
        Some("application/pdf"),
        pdf.as_bytes(),
        None,
        None,
        None,
    )
    .unwrap();
    let vid = material["materialVersionId"].as_str().unwrap();
    let eid = materials::ensure_evidence(
        &state.db,
        &state.blobs,
        &id.task_id,
        vid,
        "Financial statement",
    )
    .unwrap();
    let f=commit_finding(&state,&id,&json!({"key":"pdf-margin","statement":"测试财务原文的净利率。","evidenceRefs":[eid],"claims":[{"metric":"financials.metrics.net_margin.latest","value":0.5,"unit":"ratio","entity":"测试主体","period":"2025","scope":"合并","evidenceId":eid,"quote":"Net margin 0.5"}]}),None,false).unwrap();
    let mut args = render_args(KEYS);
    args["assessOnly"] = json!(true);
    args["sections"][3]["findingIds"] = json!([f["findingId"]]);
    args["sections"][3]["body"] = json!(format!(
        "{}\n净利率 {{{{claim:financials.metrics.net_margin.latest}}}}",
        args["sections"][3]["body"].as_str().unwrap()
    ));
    let result = tool_report_render(&state, &id, &args).unwrap();
    assert_eq!(result["canPublish"], true, "{result}");
}

#[test]
fn literal_repairs_are_section_scoped_and_report_all_affected_sections() {
    let (state, id) = setup();
    tool_report_render(&state,&id,&json!({"stage":true,"allowedLiterals":["111"],"sections":[{"key":"subject","body":"主体"},{"key":"risk","body":"风险"}]})).unwrap();
    let check = tool_report_render(
        &state,
        &id,
        &json!({"assessOnly":true,"useDraft":true,"sections":[]}),
    )
    .unwrap();
    let issues = complete_diagnostic_issues(&state, &id, &check);
    assert_eq!(
        issues
            .iter()
            .filter(|i| i["code"] == "UNBOUND_NUMERIC_LITERAL")
            .count(),
        2
    );
    assert!(
        issues
            .iter()
            .any(|i| i["code"] == "REQUIRED_SECTIONS_MISSING"),
        "an invalid allowlist must not hide unfinished chapters"
    );
    tool_report_render(
        &state,
        &id,
        &json!({"stage":true,"sections":[{"key":"subject","allowedLiterals":[]}]}),
    )
    .unwrap();
    let rows = state
        .db
        .read(|c| {
            get_all_json(
                c,
                "SELECT section_key,content FROM report_section_drafts WHERE task_id=?",
                params![id.task_id],
            )
        })
        .unwrap();
    for row in rows {
        let section: Value = serde_json::from_str(row["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            section["allowedLiterals"],
            if row["section_key"] == "subject" {
                json!([])
            } else {
                json!(["111"])
            }
        );
    }
}

#[test]
fn full_preflight_batches_independent_chapter_failures_without_losing_drafts() {
    let (state, id) = setup();
    freeze_legacy_delivery(&state, &id);
    let mut args = render_args(&["subject", "financial", "risk"]);
    args["sections"][0]["body"] = json!(format!(
        "{}\n{{{{claim:missing.revenue}}}}",
        args["sections"][0]["body"].as_str().unwrap()
    ));
    args["sections"][1]["body"] = json!(format!(
        "{}\n未经确认的金额 123.45 元。",
        args["sections"][1]["body"].as_str().unwrap()
    ));
    args["sections"][2]["charts"] = json!([{"kind":"flow","title":"未经确认的 987.65 元","caption":"经营风险传导的解释。","steps":["经营承压","偿债受限"]}]);
    args["stage"] = json!(true);
    tool_report_render(&state, &id, &args).unwrap();
    let before = state.db.read(|c|get_all_json(c,"SELECT section_key,content FROM report_section_drafts WHERE task_id=? ORDER BY section_key",params![id.task_id])).unwrap();
    let checked = tool_report_render(
        &state,
        &id,
        &json!({"title":"测试报告","useDraft":true,"assessOnly":true,"sections":[]}),
    )
    .unwrap();
    let issues = checked["issues"].as_array().unwrap();
    for (code, section) in [
        ("CLAIM_BINDING_INVALID", "subject"),
        ("SECTION_CONTENT_INVALID", "financial"),
        ("CHART_INVALID", "risk"),
    ] {
        assert!(
            issues
                .iter()
                .any(|i| i["code"] == code && i["section"] == section),
            "missing {code} in {section}: {checked}"
        );
    }
    assert!(issues
        .iter()
        .any(|i| i["code"] == "REQUIRED_SECTIONS_MISSING"));
    assert!(
        !issues
            .iter()
            .filter(|i| i["code"] == "REQUIRED_SECTIONS_MISSING")
            .any(|i| i["message"].as_str().unwrap().contains("一、客户概要")),
        "an authored chapter with an invalid claim is a binding repair, not an absent chapter"
    );
    let after = state.db.read(|c|get_all_json(c,"SELECT section_key,content FROM report_section_drafts WHERE task_id=? ORDER BY section_key",params![id.task_id])).unwrap();
    assert_eq!(before, after);
    assert_eq!(report_count(&state), 0);
}

#[test]
fn pending_specialists_expose_chapter_errors_without_spending_repair_budget() {
    let (state,id)=setup();
    execution(&state,&id);
    freeze_legacy_delivery(&state,&id);
    tool_plan(&state,&id,&json!({"nodes":[{"nodeId":"collect","title":"补齐三年数据","assignee":"financial-analyst","deps":[],"standards":[{"id":"STD-COLLECT","requirement":"补齐三年同主体同口径数据并说明来源"}]}]})).unwrap();
    let mut args=render_args(&["subject"]);
    args["sections"][0]["body"]=json!("独立章节有未经确认的金额 123.45 元。");
    args["assessOnly"]=json!(true);
    for _ in 0..7 {
        let checked=tool_report_render(&state,&id,&args).unwrap();
        let issues=complete_diagnostic_issues(&state,&id,&checked);
        assert!(issues.iter().any(|i|i["code"]=="RESULTS_PENDING"));
        assert!(issues.iter().any(|i|i["code"]=="SECTION_CONTENT_INVALID" && i["section"]=="subject"));
        assert_eq!(checked["noProgressAttempts"],0);
        assert_eq!(checked["automaticRetryBlocked"],false);
        assert_eq!(checked["retryBudgetCharged"],false);
    }
    let requests:i64=state.db.read(|c|c.query_row("SELECT count(*) FROM human_requests WHERE task_id=?",params![id.task_id],|r|r.get(0))).unwrap();
    assert_eq!(requests,0,"running specialists must not become a user decision");
    state.db.write(|tx|{tx.tx.execute("UPDATE plan_nodes SET status='DONE' WHERE task_id=?",params![id.task_id])?;Ok(())}).unwrap();
    let checked=tool_report_render(&state,&id,&args).unwrap();
    assert_eq!(checked["noProgressAttempts"],1,"waiting diagnostics must not poison the subsequent repair window");
    assert_eq!(checked["retryBudgetCharged"],true);
    assert_eq!(report_count(&state),0);
}

#[test]
fn full_preflight_locates_assessment_errors_with_other_contract_failures() {
    let (state, id) = setup();
    let mut args = render_args(&["subject", "risk"]);
    for (index, obligation) in [(0, "OB-SUBJECT"), (1, "OB-RISK")] {
        args["sections"][index]["assessments"] = json!([{
            "obligationId":obligation,"status":"supported","analysis":"原文分析中未绑定的金额 123.45 元。",
            "review":{"scope":"未绑定的比较值 987.65 元。"}
        }]);
    }
    args["assessOnly"] = json!(true);
    let checked = tool_report_render(&state, &id, &args).unwrap();
    let issues = complete_diagnostic_issues(&state, &id, &checked);
    for obligation in ["OB-SUBJECT", "OB-RISK"] {
        for field in ["analysis", "review.scope"] {
            assert!(
                issues.iter().any(|i| i["code"] == "ASSESSMENT_INVALID"
                    && i["obligationId"] == obligation
                    && i["field"] == field),
                "missing exact assessment repair {obligation}/{field}: {checked}"
            );
        }
    }
    assert!(issues.iter().any(|i| i["code"] == "OBLIGATION_INCOMPLETE"));
    assert!(issues
        .iter()
        .any(|i| i["code"] == "REQUIRED_SECTIONS_MISSING"));
    assert_eq!(report_count(&state), 0);
}
