// W4: review and delivery must bind the exact candidate content and basis.

#[test]
fn dependency_finding_reuse_requires_current_accepted_frozen_membership() {
    let (state, id) = setup("credit-build-validation", "dependency_finding_reuse");
    tool_plan(&state, &id, &json!({"nodes":[
        {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
        {"nodeId":"followup","title":"后续分析","deliveryRequired":false,"assignee":"financial-analyst","deps":["liq"],"standards":[{"id":"FOLLOWUP","requirement":"依据已验收结果分析"}]},
        {"nodeId":"unrelated","title":"独立分析","deliveryRequired":false,"assignee":"financial-analyst","deps":[],"standards":[{"id":"INDEPENDENT","requirement":"独立取证分析"}]}
    ]})).unwrap();
    let (result, execution) = w4_delegated_result(&state, &id, "liq", "upstream_reuse");
    let fid = "f_upstream_reuse";
    let reusable = |node: &str, finding: &str| {
        state.db.read(|c| reusable_confirmed_finding_in_node(
            c, &id.task_id, "downstream_execution", Some(node), finding
        )).unwrap().is_some()
    };
    assert!(!reusable("followup", fid), "unreviewed upstream cannot be reused");
    w4_accept(&state, &id, &result);
    assert!(reusable("followup", fid), "accepted frozen dependency can be reused");
    assert!(!reusable("unrelated", fid), "unrelated nodes cannot borrow facts");
    let extra = confirmed_metric(&state, &id.task_id, &execution,
        "f_unadopted", "ev_unadopted", "financials.metrics.other.latest");
    assert!(!reusable("followup", &extra), "unadopted finding is not in the frozen result");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE findings SET statement='changed after acceptance' WHERE id=?", params![fid])?;
        Ok(())
    }).unwrap();
    assert!(!reusable("followup", fid), "changed live finding cannot masquerade as frozen");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE findings SET statement='按冻结公式得到的已确认指标' WHERE id=?", params![fid])?;
        tx.tx.execute("UPDATE plan_nodes SET status='PENDING' WHERE task_id=? AND node_id='liq'", params![id.task_id])?;
        Ok(())
    }).unwrap();
    assert!(!reusable("followup", fid), "reopened dependency cannot be reused");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE plan_nodes SET status='DONE' WHERE task_id=? AND node_id='liq'", params![id.task_id])?;
        Ok(())
    }).unwrap();
    assert!(reusable("followup", fid));
    let replacement = confirmed_metric(&state, &id.task_id, &id.execution_id,
        "f_replaced_upstream", "ev_replaced_upstream", "financials.metrics.current_ratio.latest");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE findings SET key=? WHERE id=?", params![fid, replacement])?;
        Ok(())
    }).unwrap();
    assert!(!reusable("followup", fid), "superseded dependency fact cannot be reused");
    assert!(!reusable("followup", &replacement), "new fact must be accepted in a new result");
}

fn w4_delegated_result(
    state: &AppState,
    id: &ExecIdentity,
    node: &str,
    result_key: &str,
) -> (String, String) {
    let digest = node_standard(state, &id.task_id, node);
    let execution_id = format!("exec_{result_key}");
    child_execution(
        state,
        &id.task_id,
        &execution_id,
        "financial-analyst",
        node,
        &digest,
    );
    let child = ExecIdentity {
        execution_id: execution_id.clone(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let finding = confirmed_metric(
        state,
        &id.task_id,
        &execution_id,
        &format!("f_{result_key}"),
        &format!("ev_{result_key}"),
        "financials.metrics.current_ratio.latest",
    );
    let submitted = tool_submit_result(
        state,
        &child,
        &json!({"summary":"完成流动性核验","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}]}),
    )
    .unwrap();
    (
        submitted["resultId"].as_str().unwrap().to_string(),
        execution_id,
    )
}

fn w4_accept(state: &AppState, id: &ExecIdentity, result_id: &str) -> Value {
    tool_review_result(
        state,
        id,
        &json!({"resultId":result_id,"decision":"accept","standardReviews":[
            {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已按冻结标准逐项核对正文、计算与来源"}
        ]}),
    )
    .unwrap()
}

fn w4_rework(state: &AppState, id: &ExecIdentity, result_id: &str) -> Value {
    tool_review_result(
        state,
        id,
        &json!({"resultId":result_id,"decision":"rework","feedback":"来源需补正",
            "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"§1 计算表","issue":"来源缺失","expectedChange":"补齐同期间同口径来源"}]}),
    )
    .unwrap()
}

fn w4_row(state: &AppState, result_id: &str) -> Value {
    state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM execution_results WHERE id=?",
                params![result_id],
            )
        })
        .unwrap()
        .unwrap()
}

fn w4_drop_content_trigger(state: &AppState) {
    state
        .db
        .write(|tx| {
            tx.tx
                .execute_batch("DROP TRIGGER IF EXISTS execution_result_content_immutable;")?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn candidate_digest_covers_summary_and_findings_not_only_content() {
    let (state, id) = setup("credit-build-validation", "w4_digest_scope");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (first, _) = w4_delegated_result(&state, &id, "liq", "digest1");
    let first_row = w4_row(&state, &first);
    assert!(!first_row["candidate_digest"]
        .as_str()
        .unwrap_or("")
        .is_empty());

    // Same body but a different frozen finding claim must not share a digest.
    let finding = confirmed_metric_value(
        &state,
        &id.task_id,
        "exec_digest2",
        "f_digest2",
        "ev_digest2",
        "financials.metrics.current_ratio.latest",
        1.21,
    );
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE findings SET statement='同一指标的另一种已核实表述' WHERE id=?",
                params![finding],
            )?;
            Ok(())
        })
        .unwrap();
    let digest = node_standard(&state, &id.task_id, "liq");
    child_execution(
        &state,
        &id.task_id,
        "exec_digest2",
        "financial-analyst",
        "liq",
        &digest,
    );
    let child = ExecIdentity {
        execution_id: "exec_digest2".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let second = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"完成流动性核验","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}]}),
    )
    .unwrap();
    let second_row = w4_row(&state, second["resultId"].as_str().unwrap());
    assert_eq!(first_row["content"], second_row["content"]);
    assert_ne!(
        first_row["candidate_digest"], second_row["candidate_digest"],
        "same body with different frozen claims must not share a candidate digest"
    );
    assert_eq!(first_row["candidate_schema"], "af.candidate.v2");
}

#[test]
fn review_rejects_tampered_candidate_and_audit_survives_rollback() {
    let (state, id) = setup("credit-build-validation", "w4_tamper");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "tamper");
    w4_drop_content_trigger(&state);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET candidate_digest='sha256:tampered' WHERE id=?",
                params![result_id],
            )?;
            Ok(())
        })
        .unwrap();
    let error = tool_review_result(
        &state,
        &id,
        &json!({"resultId":result_id,"decision":"accept","standardReviews":[
            {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对"}
        ]}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{error}");
    let audits: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE type='result.integrity_failed'",
                [],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(audits, 1, "integrity denial must survive the rolled back review");
    let reviews: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM result_reviews WHERE result_id=?",
                params![result_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(reviews, 0);
}

#[test]
fn review_expected_version_and_idempotent_accept_keep_integrity() {
    let (state, id) = setup("credit-build-validation", "w4_idempotent");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "idem");
    let wrong = tool_review_result(
        &state,
        &id,
        &json!({"resultId":result_id,"decision":"accept","resultVersion":99,"standardReviews":[
            {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对"}
        ]}),
    )
    .unwrap_err();
    assert!(wrong.to_string().contains("版本"), "{wrong}");
    w4_accept(&state, &id, &result_id);
    let again = w4_accept(&state, &id, &result_id);
    assert_eq!(again["already"], true);
    // The already-accepted fast path must still verify the candidate binding.
    w4_drop_content_trigger(&state);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET candidate_digest='sha256:tampered' WHERE id=?",
                params![result_id],
            )?;
            Ok(())
        })
        .unwrap();
    let error = tool_review_result(
        &state,
        &id,
        &json!({"resultId":result_id,"decision":"accept","standardReviews":[
            {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对"}
        ]}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{error}");
}

#[test]
fn post_acceptance_rework_builds_a_cross_execution_revision_chain() {
    let (state, id) = setup("credit-build-validation", "w4_revision_chain");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (first, first_execution) = w4_delegated_result(&state, &id, "liq", "rev1");
    let accepted = w4_accept(&state, &id, &first);
    let accept_review = accepted["reviewId"].as_str().unwrap().to_string();
    let reworked = w4_rework(&state, &id, &first);
    assert_eq!(reworked["status"], "REWORK");
    let rework_review: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM result_reviews WHERE result_id=? AND decision='rework'",
                params![first],
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(rework_review["revision_reason"], "post_acceptance");
    assert_eq!(rework_review["previous_review_id"], accept_review);

    let (second, second_execution) = w4_delegated_result(&state, &id, "liq", "rev2");
    assert_ne!(first_execution, second_execution);
    let row = w4_row(&state, &second);
    assert_eq!(row["revision_of"], first);
    assert_eq!(row["revision_reason"], "post_acceptance");
    // The predecessor's latest review is the rework review; its own
    // previousReviewId points at the accepted review.
    let rework_review_id = reworked["reviewId"].as_str().unwrap().to_string();
    assert_eq!(row["previous_review_id"], rework_review_id);
    // Version stays execution-scoped; the chain is expressed by revisionOf.
    assert_eq!(row["version"], 1);
    assert_eq!(w4_row(&state, &first)["version"], 1);
}

#[test]
fn formal_replan_links_the_new_contract_result_to_the_old_one() {
    let (state, id) = setup("credit-build-validation", "w4_replanned");
    let mut node = json!({"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]});
    tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap();
    let (first, _) = w4_delegated_result(&state, &id, "liq", "replan1");
    w4_accept(&state, &id, &first);

    // An explicit replan changes the frozen inputs and therefore the contract.
    node["inputs"] = json!({"entity":"另一个主体","period":"2025"});
    tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "liq");
    child_execution(
        &state,
        &id.task_id,
        "exec_replan2",
        "financial-analyst",
        "liq",
        &digest,
    );
    let child = ExecIdentity {
        execution_id: "exec_replan2".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let finding = confirmed_metric(
        &state,
        &id.task_id,
        "exec_replan2",
        "f_replan2",
        "ev_replan2",
        "financials.metrics.current_ratio.latest",
    );
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE findings SET claims=? WHERE id=?",
                params![
                    json!([{"metric":"financials.metrics.current_ratio.latest","value":1.21,"unit":"ratio","entity":"另一个主体","period":"2025","scope":"合并","evidenceId":"ev_replan2"}]).to_string(),
                    finding
                ],
            )?;
            Ok(())
        })
        .unwrap();
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"按新输入完成流动性核验","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}]}),
    )
    .unwrap();
    let second = submitted["resultId"].as_str().unwrap().to_string();
    let row = w4_row(&state, &second);
    assert_eq!(row["revision_of"], first);
    assert_eq!(row["revision_reason"], "replanned");
    assert_ne!(row["task_contract_id"], w4_row(&state, &first)["task_contract_id"]);
}

#[test]
fn review_records_are_append_only_after_migration() {
    let (state, id) = setup("credit-build-validation", "w4_review_immutable");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "immutable");
    let accepted = w4_accept(&state, &id, &result_id);
    let review_id = accepted["reviewId"].as_str().unwrap().to_string();
    let error = state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE result_reviews SET feedback='tampered' WHERE id=?",
                params![review_id],
            )?;
            Ok(())
        })
        .unwrap_err();
    assert!(error.to_string().contains("append-only"), "{error}");
    // Deleting history is equally forbidden.
    let error = state
        .db
        .write(|tx| {
            tx.tx.execute(
                "DELETE FROM result_reviews WHERE id=?",
                params![review_id],
            )?;
            Ok(())
        })
        .unwrap_err();
    assert!(error.to_string().contains("append-only"), "{error}");
}

#[test]
fn frozen_claims_are_used_and_replaced_evidence_invalidates_adoption() {
    let (state, id) = setup("credit-build-validation", "w4_frozen_claims");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "claims");
    w4_accept(&state, &id, &result_id);
    let conn = state.db.write_conn();
    // Live text/claims can move for display, but adoption uses the frozen values.
    conn.execute(
        "UPDATE findings SET statement='被改写的实时结论', claims=? WHERE task_id=? AND result_id=?",
        params![
            json!([{"metric":"financials.metrics.current_ratio.latest","value":9.99,"unit":"ratio"}]).to_string(),
            id.task_id,
            result_id
        ],
    )
    .unwrap();
    let (_, claims, _) = adopted_result(&conn, &id.task_id, &result_id).unwrap();
    let value = claims
        .iter()
        .find(|claim| claim["metric"] == "financials.metrics.current_ratio.latest")
        .and_then(|claim| claim["value"].as_f64())
        .unwrap();
    assert!((value - 1.21).abs() < f64::EPSILON, "live claim leaked: {value}");
    // A replaced evidence digest means the frozen basis is no longer applicable.
    conn.execute(
        "UPDATE evidence SET digest='sha256:replaced' WHERE id='ev_claims'",
        [],
    )
    .unwrap();
    let error = adopted_result(&conn, &id.task_id, &result_id).unwrap_err();
    assert!(
        error.to_string().contains("证据") || error.to_string().contains("当前适用"),
        "{error}"
    );
}

#[test]
fn dependency_applicability_is_recursive_and_diamond_safe() {
    let (state, id) = setup("credit-build-validation", "w4_dependency_chain");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[
            own_node("a", &[]),
            own_node("b", &["a"]),
            own_node("c", &["a"]),
            own_node("d", &["b"]),
            own_node("e", &[])
        ]}),
    )
    .unwrap();
    let mut results = std::collections::BTreeMap::new();
    for node in ["a", "b", "c", "d", "e"] {
        let delivered = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":node,"summary":format!("完成 {node}"),"content":{"body":format!("{node} 内容")}}),
        )
        .unwrap();
        results.insert(node, delivered["resultId"].as_str().unwrap().to_string());
    }
    let conn = state.db.read_conn();
    for node in ["a", "b", "c", "d", "e"] {
        let (ok, _) = result_applicability(&conn, &id.task_id, &results[node]).unwrap();
        assert!(ok, "{node} should be applicable before the revision");
    }
    drop(conn);
    // Revise the shared upstream node: b/c depend on it, d depends via b; e is independent.
    seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"a","summary":"完成 a 修订","content":{"body":"a 修订内容"}}),
    )
    .unwrap();
    let conn = state.db.read_conn();
    for node in ["b", "c", "d"] {
        let (ok, reason) = result_applicability(&conn, &id.task_id, &results[node]).unwrap();
        assert!(!ok, "{node} should no longer be applicable");
        assert!(reason.is_some(), "{node} must explain why it is unusable");
        // History is retained: the row stays VERIFIED, not rewritten to STALE.
        let state_value: String = conn
            .query_row(
                "SELECT review_state FROM execution_results WHERE id=?",
                params![results[node]],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state_value, "VERIFIED");
    }
    let (a_ok, _) = result_applicability(&conn, &id.task_id, &results["a"]).unwrap();
    let (e_ok, _) = result_applicability(&conn, &id.task_id, &results["e"]).unwrap();
    assert!(!a_ok, "the old a version is superseded");
    assert!(e_ok, "unrelated branch must stay applicable");
}

#[test]
fn self_delivery_records_candidate_binding_and_revision() {
    let (state, id) = setup("credit-build-validation", "w4_self_binding");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[own_node("a", &[])]}),
    )
    .unwrap();
    let first = seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"a","summary":"自做完成","content":{"body":"自做内容甲"}}),
    )
    .unwrap();
    let row = w4_row(&state, first["resultId"].as_str().unwrap());
    assert_eq!(row["candidate_schema"], "af.candidate.v2");
    assert!(!row["candidate_digest"].as_str().unwrap_or("").is_empty());
    let review: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM result_reviews WHERE result_id=?",
                params![first["resultId"].as_str().unwrap()],
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(review["review_scope"], "self_verify");
    assert_eq!(review["binding_source"], "verified");
    assert_eq!(review["result_version"], 1);

    let second = seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"a","summary":"自做修订","content":{"body":"自做内容乙"}}),
    )
    .unwrap();
    let row = w4_row(&state, second["resultId"].as_str().unwrap());
    assert_eq!(row["revision_of"], first["resultId"]);
    assert_eq!(row["revision_reason"], "post_acceptance");
}

#[test]
fn candidate_backfill_is_idempotent_and_never_fabricates_historical_proof() {
    let (state, id) = setup("credit-build-validation", "w4_migration");
    let content = json!({"body":"历史内容"});
    let legacy = crate::candidate::legacy_content_digest(&content);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at,content,frozen,candidate_digest,candidate_schema,binding_source)
                 VALUES ('res_legacy',?,'exec_legacy',7,1,'历史结果','[]','[]','[]','[]','ACCEPTED',?,?,?,'','','unknown')",
                params![id.task_id, now(), content.to_string(), json!({"contentDigest":legacy}).to_string()],
            )?;
            tx.tx.execute(
                "INSERT INTO result_reviews (id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at)
                 VALUES ('review_legacy',?,'res_legacy','exec_main','accept','digest','[]','[]','历史验收',?)",
                params![id.task_id, now()],
            )?;
            Ok(())
        })
        .unwrap();
    let conn = state.db.write_conn();
    crate::db::backfill_candidate_binding(&conn).unwrap();
    let first = get_json(
        &conn,
        "SELECT * FROM execution_results WHERE id='res_legacy'",
        [],
    )
    .unwrap()
    .unwrap();
    assert_eq!(first["candidate_schema"], crate::candidate::LEGACY_SCHEMA);
    assert_eq!(first["binding_source"], "migration_backfill");
    assert_eq!(first["candidate_digest"], legacy);
    let review = get_json(
        &conn,
        "SELECT * FROM result_reviews WHERE id='review_legacy'",
        [],
    )
    .unwrap()
    .unwrap();
    assert_eq!(review["binding_source"], "migration_inferred");
    assert_eq!(review["result_version"], 7);
    assert_eq!(review["candidate_digest"], legacy);
    // Running again must not change the observed baseline.
    crate::db::backfill_candidate_binding(&conn).unwrap();
    let second = get_json(
        &conn,
        "SELECT * FROM execution_results WHERE id='res_legacy'",
        [],
    )
    .unwrap()
    .unwrap();
    assert_eq!(first, second);
    crate::db::ensure_result_guards(&conn).unwrap();
}

// Regression coverage for the independent W4 review probes. Each test asserts
// the corrected behavior; the original probes documented the opposite.

#[test]
fn review_uses_frozen_claims_even_when_live_claims_differ() {
    let (state, id) = setup("credit-build-validation", "w4_review_live");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "review_live");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE findings SET claims=? WHERE task_id=? AND result_id=?",
                params![
                    json!([{"metric":"financials.metrics.current_ratio.latest","value":9.99,"unit":"ratio"}]).to_string(),
                    id.task_id,
                    result_id
                ],
            )?;
            Ok(())
        })
        .unwrap();
    let accepted = w4_accept(&state, &id, &result_id);
    assert_eq!(accepted["status"], "ACCEPTED");
}

#[test]
fn adoption_ignores_tampered_outer_frozen_and_uses_candidate() {
    let (state, id) = setup("credit-build-validation", "w4_outer_snapshot");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "outer_snapshot");
    w4_accept(&state, &id, &result_id);
    let row = w4_row(&state, &result_id);
    let mut frozen: Value = serde_json::from_str(row["frozen"].as_str().unwrap()).unwrap();
    frozen["findings"][0]["claims"][0]["value"] = json!(9.99);
    w4_drop_content_trigger(&state);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET frozen=? WHERE id=?",
                params![frozen.to_string(), result_id],
            )?;
            Ok(())
        })
        .unwrap();
    let conn = state.db.read_conn();
    let (_, claims, _) = adopted_result(&conn, &id.task_id, &result_id).unwrap();
    let value = claims
        .iter()
        .find(|claim| claim["metric"] == "financials.metrics.current_ratio.latest")
        .and_then(|claim| claim["value"].as_f64())
        .unwrap();
    assert!((value - 1.21).abs() < f64::EPSILON, "outer snapshot leaked: {value}");
}

#[test]
fn artifact_version_replacement_invalidates_adoption() {
    let (state, id) = setup("credit-build-validation", "w4_artifact");
    let mut node = own_node("a", &[]);
    node["standards"] = json!([{"id":"ART-1","requirement":"交付文件完整"}]);
    tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO artifacts(id,task_id,kind,name,current_version,created_at) VALUES('art_probe',?,'document','proof',1,?)",
                params![id.task_id, now()],
            )?;
            for version in [1, 2] {
                tx.tx.execute(
                    "INSERT INTO artifact_versions(id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_at) VALUES(?,'art_probe',?,?,'document','proof',?,'text/plain',10,?)",
                    params![format!("av_{version}"), id.task_id, version, format!("sha256:version{version}"), now()],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let delivered = seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"a","summary":"完成","content":{"body":"完成核验"},"artifactRefs":["art_probe"],
            "standardResponses":[{"standardId":"ART-1","status":"met","location":"文件","artifactRefs":["art_probe"]}]}),
    )
    .unwrap();
    let result_id = delivered["resultId"].as_str().unwrap();
    let row = w4_row(&state, result_id);
    let frozen: Value = serde_json::from_str(row["frozen"].as_str().unwrap()).unwrap();
    assert_eq!(frozen["candidate"]["artifacts"]["art_probe"]["version"], 1);
    let conn = state.db.write_conn();
    conn.execute("UPDATE artifacts SET current_version=2 WHERE id='art_probe'", [])
        .unwrap();
    let error = adopted_result(&conn, &id.task_id, result_id).unwrap_err();
    assert!(
        error.to_string().contains("产物") || error.to_string().contains("当前适用"),
        "{error}"
    );
}

#[test]
fn new_result_without_candidate_binding_cannot_be_accepted() {
    let (state, id) = setup("credit-build-validation", "w4_missing_binding");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "missing_binding");
    w4_drop_content_trigger(&state);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET candidate_digest='',candidate_schema='',frozen='{}' WHERE id=?",
                params![result_id],
            )?;
            Ok(())
        })
        .unwrap();
    let error = tool_review_result(
        &state,
        &id,
        &json!({"resultId":result_id,"decision":"accept","standardReviews":[
            {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"核对冻结候选"}
        ]}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{error}");
    let reviews: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM result_reviews WHERE result_id=?",
                params![result_id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(reviews, 0);
}

#[test]
fn wrong_expected_candidate_digest_is_rejected() {
    let (state, id) = setup("credit-build-validation", "w4_wrong_digest");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "wrong_digest");
    for field in ["candidateDigest", "contentDigest"] {
        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"accept",field:"sha256:wrong","standardReviews":[
                {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"核对冻结候选"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{field}: {error}");
    }
}

#[test]
fn legacy_review_backfill_uses_the_result_contract_not_the_current_plan() {
    let (state, id) = setup("credit-build-validation", "w4_migration_module");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", "migration_module");
    w4_accept(&state, &id, &result_id);
    state
        .db
        .write(|tx| {
            tx.tx.execute_batch("DROP TRIGGER IF EXISTS result_reviews_no_update;")?;
            tx.tx.execute(
                "UPDATE result_reviews SET module_id=NULL,binding_source='unknown' WHERE result_id=?",
                params![result_id],
            )?;
            // A later plan version moves the node to a different module.
            tx.tx.execute(
                "INSERT INTO task_specs(id,task_id,plan_version,node_id,module_id,assignee,mode,scope,basis,inputs,expected_output,standards,standard_digest,contract_id,requirement_version,domain_revision_id,created_at)
                 SELECT 'spec_new',task_id,plan_version+1,node_id,'different-module',assignee,mode,scope,basis,inputs,expected_output,standards,'different-digest','different-contract',requirement_version,domain_revision_id,created_at
                   FROM task_specs WHERE task_id=? AND node_id='liq'",
                params![id.task_id],
            )?;
            tx.tx.execute(
                "UPDATE tasks SET plan_version=plan_version+1 WHERE id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let conn = state.db.write_conn();
    crate::db::backfill_candidate_binding(&conn).unwrap();
    let review = get_json(
        &conn,
        "SELECT contract_id,module_id FROM result_reviews WHERE result_id=?",
        params![result_id],
    )
    .unwrap()
    .unwrap();
    assert_ne!(review["module_id"], "different-module");
    assert_eq!(review["module_id"], "liquidity");
    crate::db::ensure_result_guards(&conn).unwrap();
}

#[test]
fn upstream_evidence_replacement_invalidates_dependent_self_result() {
    let (state, id) = setup("credit-build-validation", "w4_upstream_evidence");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[
            {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
            internal_node("b", &["liq"])
        ]}),
    )
    .unwrap();
    let (upstream, _) = w4_delegated_result(&state, &id, "liq", "upstream_evidence");
    w4_accept(&state, &id, &upstream);
    let downstream = seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"b","summary":"汇总完成","content":{"body":"依据上游完成汇总"}}),
    )
    .unwrap();
    let conn = state.db.write_conn();
    conn.execute(
        "UPDATE evidence SET digest='sha256:replaced' WHERE id='ev_upstream_evidence'",
        [],
    )
    .unwrap();
    let (upstream_ok, _) = result_applicability(&conn, &id.task_id, &upstream).unwrap();
    let (downstream_ok, _) = result_applicability(
        &conn,
        &id.task_id,
        downstream["resultId"].as_str().unwrap(),
    )
    .unwrap();
    assert!(!upstream_ok);
    assert!(!downstream_ok, "dependent result must inherit upstream invalidity");
}

// R7-R10 re-review regressions: basis applicability, migration boundary,
// candidate-only identifiers and independent digest checks.

fn w4r_setup(label: &str) -> (AppState, ExecIdentity, String) {
    let (state, id) = setup("credit-build-validation", label);
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (result_id, _) = w4_delegated_result(&state, &id, "liq", label);
    (state, id, result_id)
}

#[test]
fn invalid_basis_cannot_be_accepted() {
    for kind in ["evidence", "finding"] {
        let label = format!("w4r_basis_{kind}");
        let (state, id, result_id) = w4r_setup(&label);
        state
            .db
            .write(|tx| {
                if kind == "evidence" {
                    tx.tx.execute(
                        "UPDATE evidence SET digest='sha256:replaced' WHERE id=?",
                        params![format!("ev_{label}")],
                    )?;
                } else {
                    tx.tx.execute(
                        "UPDATE findings SET state='REJECTED' WHERE task_id=? AND result_id=?",
                        params![id.task_id, result_id],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"accept","standardReviews":[
                {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"核对冻结候选"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{kind}: {error}");
        let reviews: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM result_reviews WHERE result_id=?",
                    params![result_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(reviews, 0, "{kind}: no acceptance may be recorded");
    }
}

#[test]
fn targeted_result_paging_does_not_depend_on_unrelated_section_envelope() {
    let (state, id, result_id) = w4r_setup("targeted_paging");
    let page = tool_context_read(&state, &id, &json!({"resultId":result_id,"contentOffset":0,"contentLimit":100})).unwrap();
    let mut next = page["read"].clone();
    next["section"] = json!("results");
    let continuation = tool_context_read(&state, &id, &next).unwrap();
    assert_eq!(page["contentPage"]["digest"], continuation["contentPage"]["digest"]);
    assert_eq!(page["resultIdentity"], continuation["resultIdentity"]);
    assert_eq!(page["resultIdentity"]["resultId"], result_id);
    assert_ne!(page["resultIdentity"]["candidateDigest"], page["contentPage"]["digest"]);
    next["contentDigest"] = json!("changed-content");
    assert!(tool_context_read(&state, &id, &next).is_err());
}

#[test]
fn accepted_downstream_cannot_be_reaccepted_after_upstream_revision() {
    let (state, id) = setup("credit-build-validation", "accepted_dependency_revision");
    main_execution(&state, &id);
    let mut b = task_node("b"); b["deps"] = json!(["a"]); b["deliveryRequired"] = json!(true);
    tool_plan(&state, &id, &json!({"workProtocol":"scoped-v1","deliveryScope":"focused","scopeReason":"核对两项依赖结果","nodes":[internal_node("a", &[]), b]})).unwrap();
    seed_legacy_self_result(&state, &id, &json!({"nodeId":"a","summary":"first upstream"})).unwrap();
    let digest = node_standard(&state, &id.task_id, "b");
    child_execution(&state, &id.task_id, "child_b", "financial-analyst", "b", &digest);
    let child = ExecIdentity {execution_id:"child_b".into(),role:"financial-analyst".into(),..id.clone()};
    let mut submission = quote_submission("downstream");
    submission["content"] = json!({"body":"downstream"});
    let result = tool_submit_result(&state, &child, &submission).unwrap();
    accept_standard(&state, &id, &result).unwrap();
    assert!(pending_required_nodes(&state.db.read_conn(), &id.task_id).unwrap().is_empty());
    assert_eq!(accept_standard(&state, &id, &result).unwrap()["already"], true);
    seed_legacy_self_result(&state, &id, &json!({"nodeId":"a","summary":"changed upstream"})).unwrap();
    let error = accept_standard(&state, &id, &result).unwrap_err().to_string();
    assert!(error.contains("RESULT_REVIEW_STALE"), "{error}");
    let error = tool_delegate(&state,&id,&json!({"nodeId":"b","role":"financial-analyst","goal":"复核依赖"})).unwrap_err().to_string();
    assert!(error.contains("RESULT_REWORK_REQUIRED"),"{error}");
    let error = tool_submit_result(&state,&child,&submission).unwrap_err().to_string();
    assert!(error.contains("RESULT_REWORK_REQUIRED"),"{error}");
    let pending = pending_required_nodes(&state.db.read_conn(), &id.task_id).unwrap();
    assert!(pending.iter().any(|n| n["node_id"]=="b" && n["status"]=="PENDING"));
    let progress = tool_progress_snapshot(&state, &id).unwrap();
    assert!(progress["plan"].as_array().unwrap().iter().any(|n| n["node_id"]=="b" && n["status"]=="PENDING"));
    tool_review_result(&state, &id, &json!({"resultId":result["resultId"],"decision":"rework","reworkItems":[{"standardId":"S","location":"dependency","issue":"upstream changed","expectedChange":"review updated dependency","editTargets":[{"path":"/body","append":true}]}]})).unwrap();
}

#[test]
fn conflicting_candidate_findings_are_rejected_before_downstream_acceptance() {
    let (state, id) = setup("credit-build-validation", "candidate_conflict_review");
    main_execution(&state, &id);
    tool_plan(&state, &id, &json!({"nodes":[task_node("n")]})).unwrap();
    let digest = node_standard(&state, &id.task_id, "n");
    child_execution(&state, &id.task_id, "child_conflict", "financial-analyst", "n", &digest);
    let child = ExecIdentity {execution_id:"child_conflict".into(),role:"financial-analyst".into(),..id.clone()};
    let misplaced = tool_submit_result(&state, &child, &json!({"findingReplacements":[{"from":"old","to":"new"}]})).unwrap_err().to_string();
    assert!(misplaced.contains("revision.findingReplacements"));
    let first = confirmed_metric(&state, &id.task_id, &child.execution_id, "f_old", "ev_old", "financials.metrics.current_ratio.latest");
    let second = confirmed_metric(&state, &id.task_id, &child.execution_id, "f_new", "ev_new", "financials.metrics.current_ratio.latest");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE findings SET claims=json_set(claims,'$[0].value',2.0) WHERE id=?", params![second])?;
        Ok(())
    }).unwrap();
    let submission = tool_submit_result(&state, &child, &json!({"summary":"更正后保留了两套引用",
        "content":{"body":"流动比率取更正值。"},"findingRefs":[first,second],
        "standardResponses":[{"standardId":"S","status":"met","location":"正文","findingRefs":[first,second]}]})).unwrap();
    let error = accept_standard(&state, &id, &submission).unwrap_err().to_string();
    assert!(error.contains("RESULT_CLAIM_CONFLICT"), "{error}");
    assert!(error.contains("f_old") && error.contains("f_new") && error.contains("standardIds"));
    assert_eq!(w4_row(&state, submission["resultId"].as_str().unwrap())["review_state"], "PENDING");
    tool_review_result(&state, &id, &json!({"resultId":submission["resultId"],"decision":"rework",
        "reworkItems":[{"standardId":"S","location":"正文及引用","issue":"旧值残留","expectedChange":"采用核验后的正确口径"}]})).unwrap();
}

#[test]
fn adoption_uses_reviewed_findings_not_linked_diagnostic_attempts() {
    let (state, id, result_id) = w4r_setup("adoption_diagnostics");
    let extra = confirmed_metric(&state, &id.task_id, "exec_adoption_diagnostics",
        "f_diagnostic", "ev_diagnostic", "financials.metrics.other.latest");
    state.db.write(|tx| {
        tx.tx.execute("UPDATE findings SET result_id=?,state='REJECTED' WHERE id=?",
            params![result_id, extra])?;
        Ok(())
    }).unwrap();
    w4_accept(&state, &id, &result_id);
    let conn = state.db.write_conn();
    adopted_result(&conn, &id.task_id, &result_id)
        .expect("unadopted diagnostic must not invalidate the reviewed candidate");
    // A confirmed record added after review must not silently extend its basis.
    conn.execute("UPDATE findings SET state='CONFIRMED',evidence_refs='[\"ev_not_adopted\"]' WHERE id=?",
        params![extra]).unwrap();
    let (basis, _, _) = adopted_result(&conn, &id.task_id, &result_id).unwrap();
    assert!(!basis.to_string().contains("ev_not_adopted"));
    conn.execute("UPDATE findings SET state='REJECTED' WHERE id='f_adoption_diagnostics'", []).unwrap();
    assert!(adopted_result(&conn, &id.task_id, &result_id).is_err(),
        "an invalid formal reference must still block delivery");
}

#[test]
fn startup_migration_does_not_downgrade_damaged_v2_result() {
    let (state, id, result_id) = w4r_setup("w4r_restart");
    w4_drop_content_trigger(&state);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET candidate_digest='',summary='异常改写后的摘要' WHERE id=?",
                params![result_id],
            )?;
            Ok(())
        })
        .unwrap();
    {
        let conn = state.db.write_conn();
        let row = get_json(
            &conn,
            "SELECT * FROM execution_results WHERE id=?",
            params![result_id],
        )
        .unwrap()
        .unwrap();
        assert!(verify_result_integrity(&conn, &id.task_id, &row).is_err());
        crate::db::backfill_candidate_binding(&conn).unwrap();
        crate::db::ensure_result_guards(&conn).unwrap();
    }
    let row = w4_row(&state, &result_id);
    assert_eq!(row["candidate_schema"], crate::candidate::SCHEMA);
    assert_eq!(row["candidate_digest"], "");
    let error = tool_review_result(
        &state,
        &id,
        &json!({"resultId":result_id,"decision":"accept","standardReviews":[
            {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"核对冻结候选"}
        ]}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{error}");
}

#[test]
fn adoption_does_not_leak_live_evidence_refs() {
    let (state, id, result_id) = w4r_setup("w4r_refs");
    w4_accept(&state, &id, &result_id);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO evidence(id,task_id,material_version_id,locator,quote,digest,created_at,authority) SELECT 'ev_unreviewed',task_id,material_version_id,locator,'new unreviewed source','sha256:new',created_at,authority FROM evidence WHERE id='ev_w4r_refs'",
                [],
            )?;
            tx.tx.execute(
                "UPDATE findings SET evidence_refs=? WHERE task_id=? AND result_id=?",
                params![json!(["ev_unreviewed"]).to_string(), id.task_id, result_id],
            )?;
            Ok(())
        })
        .unwrap();
    let row = w4_row(&state, &result_id);
    let frozen: Value = serde_json::from_str(row["frozen"].as_str().unwrap()).unwrap();
    assert!(frozen["candidate"]["evidence"]
        .get("ev_unreviewed")
        .is_none());
    let conn = state.db.read_conn();
    let (snapshot, _, _) = adopted_result(&conn, &id.task_id, &result_id).unwrap();
    assert!(
        !snapshot["evidenceIds"]
            .as_array()
            .unwrap()
            .contains(&json!("ev_unreviewed")),
        "unreviewed live evidence leaked: {}",
        snapshot["evidenceIds"]
    );
}

#[test]
fn every_provided_digest_is_checked_independently() {
    let (state, id, result_id) = w4r_setup("w4r_digest");
    let row = w4_row(&state, &result_id);
    let candidate_digest = row["candidate_digest"].as_str().unwrap().to_string();
    let content: Value = serde_json::from_str(row["content"].as_str().unwrap()).unwrap();
    let content_digest = crate::candidate::legacy_content_digest(&content);
    let cases = [
        (json!(candidate_digest.clone()), json!("sha256:wrong")),
        (json!("sha256:wrong"), json!(content_digest.clone())),
    ];
    for (candidate, content) in cases {
        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"accept","candidateDigest":candidate,"contentDigest":content,"standardReviews":[
                {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"核对冻结候选"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{error}");
    }
    // Both correct: accept once, then the idempotent path still checks digests.
    w4_accept(&state, &id, &result_id);
    let error = tool_review_result(
        &state,
        &id,
        &json!({"resultId":result_id,"decision":"accept","candidateDigest":candidate_digest,"contentDigest":"sha256:wrong","standardReviews":[
            {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"核对冻结候选"}
        ]}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("CANDIDATE_INTEGRITY"), "{error}");
}

// Round 3: identity fields and frozen dependency use.

#[test]
fn accepted_result_version_and_identity_cannot_change() {
    let (state, id, result_id) = w4r_setup("w4r_identity");
    let accepted = w4_accept(&state, &id, &result_id);
    let review_version = accepted["reviewId"].as_str().unwrap().to_string();
    for column in ["id", "version", "execution_id", "plan_node_id"] {
        let error = state
            .db
            .write(|tx| {
                let sql = format!(
                    "UPDATE execution_results SET {column}=? WHERE id=?"
                );
                let value = if column == "version" { "99" } else { "forged" };
                tx.tx.execute(&sql, params![value, result_id])?;
                Ok(())
            })
            .unwrap_err();
        assert!(
            error.to_string().contains("immutable"),
            "{column}: {error}"
        );
    }
    let row = w4_row(&state, &result_id);
    assert_eq!(row["version"], 1);
    let review: Value = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT result_version FROM result_reviews WHERE id=?",
                params![review_version],
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(review["result_version"], 1);
}

#[test]
fn cleared_row_dependencies_cannot_bypass_frozen_dependencies() {
    let (state, id) = setup("credit-build-validation", "w4r_dep_clear");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[
            {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
            internal_node("b", &["liq"])
        ]}),
    )
    .unwrap();
    let (upstream, _) = w4_delegated_result(&state, &id, "liq", "dep_clear");
    w4_accept(&state, &id, &upstream);
    let downstream = seed_legacy_self_result(
        &state,
        &id,
        &json!({"nodeId":"b","summary":"汇总完成","content":{"body":"依据上游完成汇总"}}),
    )
    .unwrap();
    let downstream_id = downstream["resultId"].as_str().unwrap();
    let before = w4_row(&state, downstream_id);
    let deps: Vec<Value> = serde_json::from_str(before["dependency_refs"].as_str().unwrap()).unwrap();
    assert!(!deps.is_empty());
    w4_drop_content_trigger(&state);
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET dependency_refs='[]' WHERE id=?",
                params![downstream_id],
            )?;
            Ok(())
        })
        .unwrap();
    {
        let conn = state.db.read_conn();
        let row = get_json(
            &conn,
            "SELECT * FROM execution_results WHERE id=?",
            params![downstream_id],
        )
        .unwrap()
        .unwrap();
        let error = verify_result_integrity(&conn, &id.task_id, &row).unwrap_err();
        assert!(error.to_string().contains("依赖"), "{error}");
        let (applicable, reason) = result_applicability(&conn, &id.task_id, downstream_id).unwrap();
        assert!(!applicable);
        assert!(reason.is_some());
    }
}

#[test]
fn revision_and_binding_metadata_cannot_be_rewritten() {
    let (state, id, result_id) = w4r_setup("w4r_metadata");
    w4_accept(&state, &id, &result_id);
    for (column, forged) in [
        ("binding_source", "migration_backfill"),
        ("revision_reason", "post_acceptance"),
        ("previous_review_id", "review_forged"),
    ] {
        let error = state
            .db
            .write(|tx| {
                let sql = format!("UPDATE execution_results SET {column}=? WHERE id=?");
                tx.tx.execute(&sql, params![forged, result_id])?;
                Ok(())
            })
            .unwrap_err();
        assert!(error.to_string().contains("immutable"), "{column}: {error}");
    }
    let row = w4_row(&state, &result_id);
    assert_eq!(row["binding_source"], "submitted");
    assert!(row["revision_reason"].is_null());
    assert!(row["previous_review_id"].is_null());
}

#[test]
fn created_at_is_immutable_and_revision_chain_keeps_the_latest_result() {
    let (state, id) = setup("credit-build-validation", "w4r_chain");
    tool_plan(
        &state,
        &id,
        &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
    )
    .unwrap();
    let (first, _) = w4_delegated_result(&state, &id, "liq", "chain1");
    let (second, _) = w4_delegated_result(&state, &id, "liq", "chain2");
    let original = w4_row(&state, &second)["created_at"]
        .as_str()
        .unwrap()
        .to_string();
    let error = state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE execution_results SET created_at='2000-01-01T00:00:00.000Z' WHERE id=?",
                params![second],
            )?;
            Ok(())
        })
        .unwrap_err();
    assert!(error.to_string().contains("immutable"), "{error}");
    assert_eq!(w4_row(&state, &second)["created_at"], original);
    // The chain still points at the immediately preceding result, not an older one.
    let (third, _) = w4_delegated_result(&state, &id, "liq", "chain3");
    let row = w4_row(&state, &third);
    assert_eq!(row["revision_of"], second);
    assert_ne!(row["revision_of"], first);
}
