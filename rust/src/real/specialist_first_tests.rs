// W1 specialist-first checks: the rule must live in the server-appended prompt
// block, the assignment record must be enforced and auditable on *every*
// execution entry, and the role catalog must carry a responsibility list.

/// Run a task without the frozen build contract (legacy/report-path behaviour).
fn without_build_for_task(state: &AppState, task_id: &str) {
    let effective = (*state.scenarios.for_task(task_id).unwrap().unwrap()).clone();
    let mut value = serde_json::to_value(&effective).unwrap();
    value["buildReport"] = Value::Null;
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET effective_config=? WHERE id=?",
                params![value.to_string(), task_id],
            )?;
            Ok(())
        })
        .unwrap();
}

fn plan_nodes(state: &AppState, id: &ExecIdentity, nodes: Value) -> anyhow::Result<Value> {
    tool_plan(state, id, &json!({ "nodes": nodes }))
}

/// Contract id of the node in the current plan version.
fn node_contract(state: &AppState, task_id: &str, node: &str) -> String {
    state
        .db
        .read(|c| {
            c.query_row(
                "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![task_id, node, task_id],
                |r| r.get(0),
            )
        })
        .unwrap()
}

/// Insert a prior execution of `role` for `node` (None = plan-less) with the
/// given status, bound to `contract` when provided, plus a real recovery attempt
/// so takeover evidence is checkable.
fn prior_execution(
    state: &AppState,
    id: &ExecIdentity,
    role: &str,
    status: &str,
    node: Option<&str>,
    contract: Option<&str>,
) -> String {
    let execution_id = format!("exec_prior_{}", uuid::Uuid::new_v4().simple());
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO executions (id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,created_at,updated_at)
                 VALUES (?,?,'sess_main',?,?,?, 'STOPPED','PRESENT',1,'[]',?,?,?)",
                params![execution_id, id.task_id, role, node, status, contract.unwrap_or(""), now(), now()],
            )?;
            tx.tx.execute(
                "INSERT INTO recovery_operations (id,task_id,execution_id,kind,trigger_seq,strategy,state,attempt,reason,detail,created_at,updated_at)
                 VALUES (?,?,?,'recovery',0,'rebuild','FAILED',1,'execution stalled','{}',?,?)",
                params![
                    format!("rec_{}", uuid::Uuid::new_v4().simple()),
                    id.task_id,
                    execution_id,
                    now(),
                    now()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    execution_id
}

/// A takeover record pointing at a real failed execution of `role` on `node`.
fn takeover_evidence(
    state: &AppState,
    id: &ExecIdentity,
    role: &str,
    node: Option<&str>,
    contract: Option<&str>,
) -> Value {
    json!({
        "previousOwner": role,
        "reason": "failed",
        "attempts": "af.recover_execution 重派 1 次仍失败，主 Agent 接管本次节点",
        "fromExecutionId": prior_execution(state, id, role, "FAILED", node, contract),
    })
}

fn takeover_node(
    state: &AppState,
    id: &ExecIdentity,
    node_id: &str,
    module_id: &str,
    specialist: &str,
    scope: &str,
) -> Value {
    json!({
        "nodeId": node_id,
        "title": "模块任务",
        "scope": scope,
        "moduleId": module_id,
        "assignee": "main",
        "deps": [],
        "ownerBasis": "takeover",
        "decisionReason": "专业角色执行失败并已恢复重派一次，仍无法交付，主 Agent 接管",
        "candidateRoles": [{
            "role": specialist,
            "fit": "fit",
            "note": "专业角色可用，但本次执行失败且恢复无效，责任变更为主 Agent"
        }],
        "takeover": takeover_evidence(
            state,
            id,
            specialist,
            Some(node_id),
            Some(&node_contract(state, &id.task_id, node_id)),
        ),
    })
}

fn self_node(node_id: &str) -> Value {
    json!({ "nodeId": node_id, "title": "候选核对", "assignee": "main", "deps": [] })
}

#[test]
fn specialist_first_rule_is_appended_by_the_server_for_every_task() {
    let (state, id) = setup("credit-build-validation", "w1_rule_layer");
    main_execution(&state, &id);
    let prompt = build_system_prompt(&state, &id.task_id, &id.execution_id).unwrap();
    assert!(
        prompt.contains("## 分工选择（服务端校验）"),
        "server rule block missing: {prompt}"
    );
    for expected in [
        "每个业务节点都要委派",
        "不能自做、自验或接管",
        "candidateRoles",
        "本段优先于角色提示或历史配置中的旧分工表述",
        "无匹配交给构建指定的兜底专业 Agent",
    ] {
        assert!(prompt.contains(expected), "rule text missing {expected}");
    }
    // The legacy wording that allowed self-execution must not survive anywhere.
    for legacy in [
        "拆分收益小的工作自行完成",
        "专业优势或并行收益明显的工作才委派",
        "简单任务直接自做，必要时才规划、委派",
    ] {
        assert!(!prompt.contains(legacy), "legacy rule still present: {legacy}");
    }
}

#[test]
fn frozen_revision_prompt_with_legacy_wording_cannot_override_the_server_rule() {
    let (state, id) = setup("credit-build-validation", "w1_frozen_revision");
    main_execution(&state, &id);
    // Simulate a revision frozen before this change: its own role prompt and
    // catalog still carry the old wording. Recovery must not rewrite the frozen
    // data, and the appended rule must still take precedence.
    let effective = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
    let mut frozen = serde_json::to_value(&effective).unwrap();
    frozen["roles"]["main"]["prompt"] =
        json!("范围清楚且拆分收益小的工作可以自做，需要时再委派。");
    frozen["roleCatalog"] = json!("## 可用专业角色目录\n- `financial-analyst`：未填写职责");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET effective_config=? WHERE id=?",
                params![frozen.to_string(), id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let prompt = build_system_prompt(&state, &id.task_id, &id.execution_id).unwrap();
    assert!(
        prompt.contains("范围清楚且拆分收益小的工作可以自做"),
        "frozen prompt data must stay untouched"
    );
    assert!(
        prompt.contains("本段优先于角色提示或历史配置中的旧分工表述"),
        "legacy wording needs an explicit precedence rule"
    );
    assert!(
        prompt.contains("不得因为主 Agent 也能做、拆分收益小或并行收益不明显而留给主 Agent"),
        "server rule must contradict the legacy wording on the same prompt"
    );
}

#[test]
fn unbound_self_node_cannot_skip_the_assignment_record() {
    // No moduleId: the rule still applies because the frozen scenario declares
    // specialists. The server must not invent "no specialist matched".
    let (state, id) = setup("credit-build-validation", "w1_unbound_self");
    main_execution(&state, &id);
    let error = plan_nodes(&state, &id, json!([self_node("own")]))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("主 Agent 自做必须显式给出分工记录"),
        "{error}"
    );

    let missing_reason = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"own","title":"候选核对","assignee":"main","deps":[],"deliveryRequired":false,
                 "ownerBasis":"no-specialist" }]),
    )
    .unwrap_err()
    .to_string();
    assert!(missing_reason.contains("必须填写 decisionReason"), "{missing_reason}");

    // A candidate the record itself marks as matching cannot stay with main.
    for fit in ["fit", "partial"] {
        let contradictory = plan_nodes(
            &state,
            &id,
            json!([{ "nodeId":"own","title":"候选核对","assignee":"main","deps":[],"deliveryRequired":false,
                     "ownerBasis":"no-specialist","decisionReason":"财务角色也算合适，但我想自己做",
                     "candidateRoles":[{"role":"financial-analyst","fit":fit,"note":"匹配"}] }]),
        )
        .unwrap_err()
        .to_string();
        assert!(
            contradictory.contains("已标记为匹配"),
            "fit={fit}: {contradictory}"
        );
    }

    // Explicitly recording "not a match" is a valid, auditable self basis.
    let planned = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"own","title":"候选核对","assignee":"main","deps":[],"deliveryRequired":false,
                 "ownerBasis":"no-specialist",
                 "decisionReason":"本步骤是交付说明整理，财务角色只承接流动性核算，不匹配",
                 "candidateRoles":[{"role":"financial-analyst","fit":"none","note":"职责仅限流动性模块核算"}] }]),
    )
    .unwrap();
    assert_eq!(planned["contracts"][0]["assignment"]["ownerBasis"], "no-specialist");
    assert_eq!(
        planned["contracts"][0]["assignment"]["specialistRolesAvailable"],
        json!(["financial-analyst"])
    );
}

#[test]
fn module_self_execution_requires_a_takeover_record() {
    let (state, id) = setup("credit-build-validation", "w1_self_record");
    main_execution(&state, &id);

    let missing = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        missing.contains("主 Agent 自做必须显式给出分工记录"),
        "{missing}"
    );

    let contradictory = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"无匹配角色","ownerBasis":"no-specialist" }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        contradictory.contains("ownerBasis 不能写 no-specialist"),
        "{contradictory}"
    );

    let without_claim = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"专业角色失败","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"失败后接管"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        without_claim.contains("必须附带 takeover 记录"),
        "{without_claim}"
    );

    let busy = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"专业角色繁忙","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"繁忙所以接管"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"busy","attempts":"等待十分钟",
                              "fromExecutionId":"exec_not_created" } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(busy.contains("繁忙应排队或分批派发"), "{busy}");

    let no_prior = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"专业角色失败","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"失败后接管"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed","attempts":"重派一次" } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(no_prior.contains("必须引用前序依据"), "{no_prior}");

    // From here the takeover needs a real previous delegation and the same work.
    establish_delegated_plan(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    );
    let accepted_prior = prior_execution(&state, &id, "financial-analyst", "ACCEPTED", Some("liq"), Some(&node_contract(&state, &id.task_id, "liq")));
    let accepted = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"专业角色完成过","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"接管"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed","attempts":"无",
                              "fromExecutionId": accepted_prior } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        accepted.contains("只有失败、停止或状态不明"),
        "accepted executions cannot be taken over: {accepted}"
    );

    let submitted_prior = prior_execution(&state, &id, "financial-analyst", "SUBMITTED", Some("liq"), Some(&node_contract(&state, &id.task_id, "liq")));
    let submitted = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"专业角色已提交","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"接管"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed","attempts":"无",
                              "fromExecutionId": submitted_prior } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        submitted.contains("已提交待审请先审核"),
        "SUBMITTED must go to review, not takeover: {submitted}"
    );

    let planned = plan_nodes(
        &state,
        &id,
        json!([takeover_node(&state, &id, "liq", "liquidity", "financial-analyst", "流动性核验")]),
    )
    .unwrap();
    assert_eq!(planned["contracts"][0]["assignment"]["ownerBasis"], "takeover");
    assert_eq!(
        planned["contracts"][0]["assignment"]["specialistRolesAvailable"],
        json!(["financial-analyst"])
    );
    assert_eq!(
        planned["contracts"][0]["assignment"]["specialistRolesSkipped"],
        json!([])
    );
    assert!(
        planned["contracts"][0]["assignmentSummary"]
            .as_str()
            .unwrap_or("")
            .contains("主 Agent 接管"),
        "{planned}"
    );
    let spec = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "liq")
        .unwrap()
        .unwrap();
    assert_eq!(spec.basis["assignment"]["ownerBasis"], "takeover");
    assert_eq!(
        spec.basis["assignment"]["takeover"]["previousOwner"],
        "financial-analyst"
    );
    let snapshot =
        crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert_eq!(
        snapshot["plan"]["nodes"][0]["spec"]["basis"]["assignment"]["ownerBasis"],
        "takeover"
    );
    let audited: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='plan.updated' AND payload LIKE '%takeover%'",
                params![id.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert!(audited > 0, "assignment record must be auditable");
}

#[test]
fn takeover_requires_a_real_failed_execution_not_just_a_planned_node() {
    let (state, id) = setup("credit-build-validation", "w1_takeover_from_node");
    main_execution(&state, &id);
    // First plan: delegated to the specialist, but never dispatched.
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"analysis","title":"财务分析","assignee":"financial-analyst","deps":[],"deliveryRequired":false,
                 "standards":[{"id":"STD-ANALYSIS","requirement":"交付可验收的财务分析"}] }]),
    )
    .unwrap();
    let not_dispatched = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"analysis","title":"财务分析（接管）","assignee":"main","deps":[],"deliveryRequired":false,
                 "scope":"财务分析",
                 "ownerBasis":"takeover",
                 "decisionReason":"专业角色未交付，主 Agent 接管并沿用同一标准",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"此前委派未交付"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"af.recover_execution 重派后仍未提交","fromNodeId":"analysis" },
                 "standards":[{"id":"STD-ANALYSIS","requirement":"交付可验收的财务分析"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        not_dispatched.contains("没有任何该角色的实际执行记录"),
        "a planned-but-never-dispatched node cannot authorize takeover: {not_dispatched}"
    );

    // A node created in this submission is not prior evidence either.
    let brand_new = plan_nodes(
        &state,
        &id,
        json!([
            { "nodeId":"other","title":"另一节点","assignee":"financial-analyst","deps":[],"deliveryRequired":false,
              "standards":[{"id":"STD-OTHER","requirement":"另一项工作"}] },
            { "nodeId":"analysis","title":"财务分析（接管）","assignee":"main","deps":[],"deliveryRequired":false,
              "scope":"财务分析","ownerBasis":"takeover",
              "decisionReason":"接管",
              "candidateRoles":[{"role":"financial-analyst","fit":"none","note":"先例失败"}],
              "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                           "attempts":"重派", "fromNodeId":"other" },
              "standards":[{"id":"STD-ANALYSIS","requirement":"交付可验收的财务分析"}] }
        ]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        brand_new.contains("必须是被接管节点本身"),
        "another node cannot authorize takeover: {brand_new}"
    );

    // With a real failed execution on the same node, takeover is allowed.
    let failed = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("analysis"), Some(&node_contract(&state, &id.task_id, "analysis")));
    let planned = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"analysis","title":"财务分析（接管）","assignee":"main","deps":[],"deliveryRequired":false,
                 "scope":"财务分析",
                 "ownerBasis":"takeover",
                 "decisionReason":"专业角色执行失败且恢复无效，主 Agent 接管并沿用同一标准",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"此前委派执行失败"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"重建后仍失败", "fromExecutionId": failed },
                 "standards":[{"id":"STD-ANALYSIS","requirement":"交付可验收的财务分析"}] }]),
    )
    .unwrap();
    assert_eq!(planned["contracts"][0]["assignment"]["ownerBasis"], "takeover");
}

#[test]
fn takeover_cannot_borrow_another_nodes_failure() {
    let (state, id) = setup("credit-build-validation", "w1_takeover_scope");
    main_execution(&state, &id);
    // A failed execution on node "old" must not authorize node "new".
    establish_delegated_plan(
        &state,
        &id,
        json!([{ "nodeId":"new","title":"新工作","assignee":"financial-analyst","deps":[],"deliveryRequired":false,
                 "standards":[{"id":"STD-NEW","requirement":"新工作标准"}] }]),
    );
    let other_failure = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("old"), None);
    let borrowed = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"new","title":"新工作","assignee":"main","deps":[],"deliveryRequired":false,
                 "ownerBasis":"takeover",
                 "decisionReason":"复用旧失败记录",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"旧节点失败"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"旧节点失败一次","fromExecutionId": other_failure },
                 "standards":[{"id":"STD-NEW","requirement":"新工作标准"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        borrowed.contains("一次失败不能授权其他节点接管"),
        "{borrowed}"
    );
}

#[test]
fn delegated_work_records_a_specialist_basis_without_extra_input() {
    let (state, id) = setup("credit-build-validation", "w1_delegate_basis");
    main_execution(&state, &id);
    let planned = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity",
                 "assignee":"financial-analyst","deps":[],
                 "decisionReason":"财务核验由财务专业角色承担，主 Agent 负责逐项验收" }]),
    )
    .unwrap();
    assert_eq!(
        planned["contracts"][0]["assignment"]["ownerBasis"],
        "specialist"
    );
    // R5: the module's declared specialist stays in the available list.
    assert_eq!(
        planned["contracts"][0]["assignment"]["specialistRolesAvailable"],
        json!(["financial-analyst"])
    );
    assert_eq!(
        planned["contracts"][0]["assignment"]["specialistRolesSkipped"],
        json!([])
    );
    let spec = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "liq")
        .unwrap()
        .unwrap();
    let brief = crate::task_contract::delegation_brief(&spec);
    assert!(brief.contains("分工记录：专业角色（职能匹配）"), "{brief}");
}

#[test]
fn delegated_node_cannot_claim_a_different_specialist_as_the_match() {
    let (state, id) = setup("bank-credit-research", "w1_delegate_mismatch");
    main_execution(&state, &id);
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"fin","title":"财务分析","assignee":"financial-analyst","deps":[],
                 "decisionReason":"财务任务交给财务角色",
                 "candidateRoles":[{"role":"industry-analyst","fit":"fit","note":"行业更合适"}],
                 "standards":[{"id":"STD-FIN","requirement":"交付财务分析"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("标记为匹配，但实际委派给 financial-analyst"),
        "{error}"
    );
}

#[test]
fn lightweight_self_delivery_records_and_checks_its_assignment() {
    let (state, id) = setup("credit-build-validation", "w1_lightweight");
    main_execution(&state, &id);
    let args = json!({ "summary":"直接核对：材料里只有一句话" });

    let missing = seed_legacy_self_result(&state, &id, &args)
        .unwrap_err()
        .to_string();
    assert!(
        missing.contains("主 Agent 自做必须显式给出分工记录"),
        "{missing}"
    );

    let contradictory = seed_legacy_self_result(
        &state,
        &id,
        &json!({ "summary":"直接核对", "ownerBasis":"no-specialist",
                 "decisionReason":"我直接做",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"匹配"}] }),
    )
    .unwrap_err()
    .to_string();
    assert!(contradictory.contains("已标记为匹配"), "{contradictory}");

    let verified = seed_legacy_self_result(
        &state,
        &id,
        &json!({ "summary":"直接核对：材料里只有一句话",
                 "ownerBasis":"no-specialist",
                 "decisionReason":"该答复只是转述材料原文，不涉及流动性模块核算",
                 "candidateRoles":[{"role":"financial-analyst","fit":"none","note":"职责仅限模块核算"}] }),
    )
    .unwrap();
    assert_eq!(verified["status"], "VERIFIED");
    assert_eq!(verified["assignment"]["ownerBasis"], "no-specialist");
    let frozen: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT frozen FROM execution_results WHERE id=?",
                params![verified["resultId"].as_str().unwrap_or("")],
                |r| r.get(0),
            )
        })
        .unwrap();
    let frozen: Value = serde_json::from_str(&frozen).unwrap();
    assert_eq!(frozen["assignment"]["ownerBasis"], "no-specialist");
    assert_eq!(
        frozen["assignment"]["specialistRolesAvailable"],
        json!(["financial-analyst"])
    );
    // The reason must be part of the frozen record, not only an argument.
    assert_eq!(
        frozen["assignment"]["decisionReason"],
        "该答复只是转述材料原文，不涉及流动性模块核算"
    );
    assert_eq!(verified["assignment"]["decisionReason"], frozen["assignment"]["decisionReason"]);
    let audited: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='result.self_verified' AND payload LIKE '%只是转述材料原文%'",
                params![id.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert!(audited > 0, "lightweight assignment reason must be audited");

    // A plan-less takeover is checked against the same prior-execution evidence.
    let busy = seed_legacy_self_result(
        &state,
        &id,
        &json!({ "summary":"接管核对", "ownerBasis":"takeover",
                 "decisionReason":"专业角色繁忙",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"繁忙"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"busy","attempts":"等了一会儿",
                              "fromExecutionId":"exec_missing" } }),
    )
    .unwrap_err()
    .to_string();
    assert!(busy.contains("繁忙应排队或分批派发"), "{busy}");

    let takeover = seed_legacy_self_result(
        &state,
        &id,
        &json!({ "summary":"接管核对",
                 "ownerBasis":"takeover",
                 "decisionReason":"专业角色执行失败且恢复重派无效，主 Agent 接管",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"执行失败后接管"}],
                 "takeover": takeover_evidence(&state, &id, "financial-analyst", None, None) }),
    )
    .unwrap();
    assert_eq!(takeover["status"], "VERIFIED");
    assert_eq!(takeover["assignment"]["ownerBasis"], "takeover");
}

#[test]
fn clarification_of_assignment_record_does_not_invalidate_completed_work() {
    let (state, id) = setup("credit-build-validation", "w1_record_digest");
    main_execution(&state, &id);
    establish_delegated_plan(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    );
    let mut node = takeover_node(
        &state,
        &id,
        "liq",
        "liquidity",
        "financial-analyst",
        "流动性核验",
    );
    plan_nodes(&state, &id, json!([node.clone()])).unwrap();
    let before = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "liq")
        .unwrap()
        .unwrap();
    let delivered = seed_legacy_self_result(
        &state,
        &id,
        &json!({
            "nodeId":"liq","summary":"流动性核验完成",
            "content":{"body":"流动比率已按冻结标准核验。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"not_applicable","note":"W1 只验证分工记录不影响已完成工作"}]
        }),
    )
    .unwrap();
    assert_eq!(delivered["status"], "VERIFIED");
    // Only the explanation changes: same contract identity, no rework required.
    node["decisionReason"] = json!("补充说明：专业角色本轮失败，责任变更为主 Agent");
    node["candidateRoles"] = json!([{
        "role":"financial-analyst","fit":"fit",
        "note":"本轮执行失败且恢复无效，改由主 Agent 接管并记录依据"
    }]);
    plan_nodes(&state, &id, json!([node])).unwrap();
    let after = crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "liq")
        .unwrap()
        .unwrap();
    assert_eq!(before.contract_id, after.contract_id);
    assert_eq!(before.standard_digest, after.standard_digest);
    assert_ne!(
        before.basis["assignment"], after.basis["assignment"],
        "record stays current even though it is excluded from the digest"
    );
    let snapshot =
        crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![]).unwrap();
    assert_eq!(
        snapshot["plan"]["nodes"][0]["status"], "DONE",
        "clarifying the record must not reopen completed work: {snapshot}"
    );
}

#[test]
fn candidate_role_record_is_validated_instead_of_free_text() {
    let (state, id) = setup("credit-build-validation", "w1_record_shape");
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"接管","ownerBasis":"takeover","candidateRoles":"financial-analyst" }]),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("candidateRoles 须为数组"), "{error}");

    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"接管","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"good","note":"x"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("fit 只能是 fit|partial|none"), "{error}");

    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"接管","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit"},{"role":"financial-analyst","fit":"fit","note":"重复"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("candidateRoles 中角色 financial-analyst 重复"), "{error}");

    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"接管","ownerBasis":"because" }]),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("ownerBasis 只能是 specialist|no-specialist|takeover"), "{error}");

    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"接管","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"财务专家","fit":"fit","note":"不存在的角色"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("不在当前启用的场景角色中"),
        "{error}"
    );
}

#[test]
fn role_catalog_carries_responsibilities_and_rejects_missing_ones() {
    let (state, _) = setup("credit-build-validation", "w1_catalog");
    let (_, editable) = state.scenarios.current_editable().unwrap().unwrap();
    let validation = state.scenarios.validate(&editable);
    assert_eq!(validation["ok"], true, "{validation}");
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let catalog = effective.role_catalog_text();
    assert!(catalog.contains("可用专业角色目录"), "{catalog}");
    assert!(catalog.contains("适用时机："), "{catalog}");
    assert!(!catalog.contains("未填写职责"), "{catalog}");
    assert!(!catalog.contains("由主 Agent 按任务范围判断"), "{catalog}");
    assert!(
        catalog.contains("存在职能匹配角色时应委派"),
        "catalog must point to the specialist-first rule: {catalog}"
    );

    let mut broken = editable;
    broken.roles.get_mut("financial-analyst").unwrap().when_to_use = "  ".into();
    let validation = state.scenarios.validate(&broken);
    assert_eq!(validation["ok"], false, "{validation}");
    let codes: Vec<&str> = validation["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|issue| issue["code"].as_str())
        .collect();
    assert!(
        codes.contains(&"ROLE_WHEN_TO_USE_MISSING"),
        "missing whenToUse must fail validation: {validation}"
    );

    broken.roles.get_mut("financial-analyst").unwrap().description = String::new();
    let validation = state.scenarios.validate(&broken);
    let codes: Vec<&str> = validation["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|issue| issue["code"].as_str())
        .collect();
    assert!(
        codes.contains(&"ROLE_RESPONSIBILITY_MISSING"),
        "missing responsibility must fail validation: {validation}"
    );
}

#[test]
fn every_repo_scenario_exposes_a_responsibility_list() {
    // 1. The domain asset itself must declare both fields for every specialist.
    //    This covers directories that cannot bootstrap yet for unrelated
    //    domain-build reasons (legacy demo, pending package rule fixes).
    let root = repo_root().join("scenarios");
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        let dir = entry.path();
        if !dir.join("scenario.yaml").is_file() {
            continue;
        }
        let scenario = crate::scenario::load_scenario(&dir).unwrap();
        let label = scenario.id.clone();
        for (id, decl) in &scenario.roles {
            if id == "main" {
                continue;
            }
            let description = decl.description.clone().unwrap_or_default();
            let when = decl.when_to_use.clone().unwrap_or_default();
            assert!(
                !description.trim().is_empty(),
                "{label}/{id}: 场景资产缺职责说明"
            );
            assert!(
                !when.trim().is_empty(),
                "{label}/{id}: 场景资产缺适用时机"
            );
            assert!(
                !when.contains("由主 Agent 按任务范围判断"),
                "{label}/{id}: 仍是旧默认适用时机"
            );
        }
    }

    // 2. Frozen revisions must retain the responsibility list, including the
    //    credit example whose policy conflicts now require correction. `tender-bid` currently
    //    fails bootstrap on its public-tender package rule units (pre-existing,
    //    outside this work package), so only its asset declarations are checked.
    for scenario in [
        "bank-credit-research",
        "construction-acceptance",
        "food-cold-chain",
        "credit-build-validation",
    ] {
        let (state, _) = setup(scenario, &format!("w1_roles_{scenario}"));
        let (_, editable) = state.scenarios.current_editable().unwrap().unwrap();
        let validation = state.scenarios.validate(&editable);
        if scenario == "bank-credit-research" {
            // The example intentionally retains unresolved policy/source choices.
            // A role-catalog check must not require bypassing the new save gate.
            assert_eq!(validation["ok"], false, "{validation}");
            let errors = validation["issues"].as_array().unwrap().iter()
                .filter(|issue| issue["severity"] == "error").collect::<Vec<_>>();
            let expected = ["PV-TEST-ADMISSION-CONFLICT", "PV-TEST-SCORE-BOUNDARIES",
                "PV-TEST-LIMIT-ASSUMPTIONS", "PV-TEST-PENDING-POLICIES", "PV-TEST-REFERENCE-ONLY"];
            assert_eq!(errors.len(), expected.len(), "{validation}");
            for issue in errors {
                assert_eq!(issue["code"], "BUSINESS_ISSUE_REQUIRES_CORRECTION");
                assert!(expected.iter().any(|id| issue["pointer"] == format!("/build/issues/{id}")), "{issue}");
            }
        } else {
            assert_eq!(validation["ok"], true, "{scenario}: {validation}");
        }
        let effective = state.scenarios.current_effective().unwrap().unwrap();
        for (id, role) in &effective.roles {
            if id == "main" || role.is_main || !role.enabled {
                continue;
            }
            assert!(!role.description.trim().is_empty(), "{scenario}/{id}: 缺职责");
            assert!(!role.when_to_use.trim().is_empty(), "{scenario}/{id}: 缺适用时机");
        }
        let catalog = effective.role_catalog_text();
        assert!(
            catalog.contains("适用时机："),
            "{scenario}: catalog missing when-to-use"
        );
        // Visible with --nocapture; used as acceptance evidence.
        println!("[{scenario}]\n{catalog}");
    }
}

#[test]
fn legacy_result_without_assignment_record_stays_explicitly_missing() {
    // Historical contracts have no assignment record. Reporting must say so and
    // must not invent candidates or a reason.
    let basis = json!({ "decisionReason": "旧任务只记录了自由文本" });
    assert_eq!(crate::task_contract::assignment_summary(&basis), "未记录");
    let with_available = json!({
        "assignment": { "ownerBasis": "", "specialistRolesAvailable": ["financial-analyst"] }
    });
    assert_eq!(
        crate::task_contract::assignment_summary(&with_available),
        "未记录"
    );
    let recorded = json!({
        "assignment": {
            "ownerBasis": "takeover",
            "specialistRolesAvailable": ["financial-analyst"],
            "candidateRoles": [{ "role": "financial-analyst", "fit": "fit", "note": "执行失败" }]
        }
    });
    assert_eq!(
        crate::task_contract::assignment_summary(&recorded),
        "主 Agent 接管（已记录责任变更）；候选：financial-analyst（匹配：执行失败）"
    );
}

#[test]
fn web_agent_creation_carries_the_responsibility_scope() {
    // The web form posts AgentInput; the field must survive deserialization and
    // reach the applied revision. Missing scope stays a validation error.
    // A scenario without a frozen build: agent edits rebuild the revision rather
    // than contradicting package assets. This mirrors the review probe
    // environment (bank-credit-research).
    let (state, _) = setup("construction-acceptance", "w1_web_agent");
    let body: crate::models::AgentInput = serde_json::from_value(json!({
        "id": "quality-reviewer",
        "name": "质量复核 Agent",
        "description": "复核交付质量与一致性；不负责业务数据取证。",
        "whenToUse": "任务需要独立复核交付质量时委派。",
        "prompt": "复核交付质量。",
        "tools": ["af.context_read", "af.submit_result"],
        "skills": [],
        "enabled": true,
    }))
    .unwrap();
    assert_eq!(
        body.when_to_use.as_deref(),
        Some("任务需要独立复核交付质量时委派。"),
        "whenToUse must survive the settings request model"
    );
    state.settings.save_agent("user_test", body, true).unwrap();
    let settings = state.settings.get();
    let role = settings["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["id"] == "quality-reviewer")
        .expect("created agent must be listed");
    assert_eq!(role["whenToUse"], "任务需要独立复核交付质量时委派。");
    assert_eq!(role["description"], "复核交付质量与一致性；不负责业务数据取证。");

    // Creating without a scope is rejected by validation, not silently applied.
    let body: crate::models::AgentInput = serde_json::from_value(json!({
        "id": "scope-less",
        "name": "缺少适用时机",
        "description": "有职责但没有适用时机",
        "prompt": "做点什么。",
        "tools": ["af.context_read"],
    }))
    .unwrap();
    let error = state.settings.save_agent("user_test", body, true).unwrap_err();
    let text = serde_json::to_string(&error.details).unwrap_or_default();
    assert!(
        text.contains("ROLE_WHEN_TO_USE_MISSING") && text.contains("whenToUse"),
        "missing whenToUse must stay an actionable validation error: {}",
        text
    );

    // Editing an existing specialist without a scope is rejected the same way.
    let body: crate::models::AgentInput = serde_json::from_value(json!({
        "id": "domain-reviewer",
        "description": "核对抽检记录和缺项（已改）",
        "whenToUse": "   ",
        "prompt": "复核。",
    }))
    .unwrap();
    let error = state.settings.save_agent("user_test", body, false).unwrap_err();
    let text = serde_json::to_string(&error.details).unwrap_or_default();
    assert!(
        text.contains("ROLE_WHEN_TO_USE_MISSING"),
        "clearing whenToUse must be rejected: {}",
        text
    );
}

#[test]
fn takeover_is_rejected_when_another_specialist_still_matches() {
    let (state, id) = setup("bank-credit-research", "w1_takeover_other_match");
    main_execution(&state, &id);
    // The W3 credit build marks financial as independently reviewed, which would
    // reject any main self node; this test is about candidate matching, so run it
    // without the build contract (the build itself is covered by W3 tests).
    without_build_for_task(&state, &id.task_id);
    establish_delegated_plan(
        &state,
        &id,
        json!([{ "nodeId":"fin","title":"财务分析","assignee":"financial-analyst","deps":[],"deliveryRequired":false,
                 "standards":[{"id":"STD-FIN","requirement":"交付财务分析"}] }]),
    );
    let failed = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("fin"), Some(&node_contract(&state, &id.task_id, "fin")));
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"fin","title":"财务分析","assignee":"main","deps":[],"deliveryRequired":false,
                 "ownerBasis":"takeover",
                 "decisionReason":"财务角色失败，主 Agent 接管",
                 "candidateRoles":[
                    {"role":"financial-analyst","fit":"fit","note":"执行失败"},
                    {"role":"industry-analyst","fit":"fit","note":"行业角色也能承担"},
                    {"role":"company-analyst","fit":"none","note":"不负责财务"},
                    {"role":"risk-analyst","fit":"none","note":"不负责财务"},
                    {"role":"operations-analyst","fit":"none","note":"不负责财务"},
                    {"role":"credit-generalist","fit":"none","note":"仅核对资料"}
                 ],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"重建仍失败","fromExecutionId": failed },
                 "standards":[{"id":"STD-FIN","requirement":"交付财务分析"}] }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("仍标记为匹配/部分匹配，系统不接受主 Agent 接管"),
        "{error}"
    );

    // Marking the other role as unavailable is what makes the takeover auditable.
    let planned = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"fin","title":"财务分析","assignee":"main","deps":[],"deliveryRequired":false,
                 "ownerBasis":"takeover",
                 "decisionReason":"财务角色失败且恢复无效；行业角色不承担财务口径",
                 "candidateRoles":[
                    {"role":"financial-analyst","fit":"fit","note":"执行失败且恢复无效"},
                    {"role":"industry-analyst","fit":"none","note":"职责为行业分析，不承担财务复算"},
                    {"role":"company-analyst","fit":"none","note":"职责为主体与股权，不做财务复算"},
                    {"role":"risk-analyst","fit":"none","note":"职责为风险舆情，不做财务复算"},
                    {"role":"operations-analyst","fit":"none","note":"职责为经营与供应链，不做财务复算"},
                    {"role":"credit-generalist","fit":"none","note":"资料核对角色，不做财务复算"}
                 ],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"重建仍失败","fromExecutionId": failed },
                 "standards":[{"id":"STD-FIN","requirement":"交付财务分析"}] }]),
    )
    .unwrap();
    assert_eq!(planned["contracts"][0]["assignment"]["ownerBasis"], "takeover");
}

#[test]
fn rework_state_alone_does_not_authorize_takeover() {
    let (state, id) = setup("credit-build-validation", "w1_takeover_rework");
    main_execution(&state, &id);
    establish_delegated_plan(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    );
    let rework = prior_execution(&state, &id, "financial-analyst", "REWORK", Some("liq"), Some(&node_contract(&state, &id.task_id, "liq")));
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "decisionReason":"退回后主 Agent 接管","ownerBasis":"takeover",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"被退回"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"重建仍失败","fromExecutionId": rework } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("退回中请由原作者修订"),
        "REWORK must go back to the author: {error}"
    );
}

#[test]
fn completed_node_cannot_be_re_contracted_as_a_new_takeover() {
    let (state, id) = setup("credit-build-validation", "w1_completed_takeover");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let digest = node_standard(&state, &id.task_id, "liq");
    child_execution(&state, &id.task_id, "child_ok", "financial-analyst", "liq", &digest);
    let child = ExecIdentity {
        execution_id: "child_ok".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let fid = confirmed_metric(
        &state,
        &id.task_id,
        "child_ok",
        "f_ok",
        "e_ok",
        "financials.metrics.current_ratio.latest",
    );
    let result = tool_submit_result(
        &state,
        &child,
        &json!({
            "summary":"流动比率核验完成",
            "content":{"body":"流动比率 1.21 倍"},
            "findingRefs":[fid],
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]
        }),
    )
    .unwrap();
    metric_accept(&state, &id, &result).unwrap();
    let review_state: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT review_state FROM execution_results WHERE id=?",
                params![result["resultId"].as_str().unwrap_or("")],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(review_state, "ACCEPTED");
    let version_before = crate::task_contract::current_plan_version(&state.db.read_conn(), &id.task_id);

    // Same node, new owner, fabricated evidence: the old acceptance must not
    // exempt the new takeover contract from validation.
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "ownerBasis":"takeover",
                 "decisionReason":"专业角色已完成，但改由主 Agent 重做",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"接管"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed","attempts":"无",
                              "fromExecutionId":"exec_does_not_exist" } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("不是本任务的历史执行"),
        "accepted work must not exempt a new takeover contract: {error}"
    );
    assert_eq!(
        crate::task_contract::current_plan_version(&state.db.read_conn(), &id.task_id),
        version_before,
        "rejected plan must not be persisted"
    );

    // Even with a real failed attempt afterwards, accepted work is reused or
    // revised by its author, not re-done by the main Agent.
    let later_failure = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("liq"), Some(&node_contract(&state, &id.task_id, "liq")));
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "ownerBasis":"takeover",
                 "decisionReason":"专业角色后来失败，主 Agent 重做",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"后来失败"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"有恢复记录","fromExecutionId": later_failure } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("已验收成果"),
        "accepted work must be reused or revised by its author: {error}"
    );
}

#[test]
fn earlier_failure_cannot_override_a_later_rework() {
    let (state, id) = setup("credit-build-validation", "w1_takeover_rework_chain");
    main_execution(&state, &id);
    establish_delegated_plan(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    );
    let first_failure = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("liq"), Some(&node_contract(&state, &id.task_id, "liq")));
    let later_rework = prior_execution(&state, &id, "financial-analyst", "REWORK", Some("liq"), Some(&node_contract(&state, &id.task_id, "liq")));
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "ownerBasis":"takeover",
                 "decisionReason":"引用第一次失败",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"第一次失败"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"第一次失败后恢复过","fromExecutionId": first_failure } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("退回原作者修订"),
        "a later rework must block takeover from an older failure: {error}"
    );
    // The latest attempt is the one that may be referenced (here: rework → reject).
    let latest = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "ownerBasis":"takeover",
                 "decisionReason":"引用最近一次退回记录",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"最近一次"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"最近一次","fromExecutionId": later_rework } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        latest.contains("退回中请由原作者修订"),
        "REWORK itself is not takeover evidence: {latest}"
    );
}

#[test]
fn takeover_requires_the_same_work_scope_as_the_failed_contract() {
    let (state, id) = setup("credit-build-validation", "w1_takeover_scope_change");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[],
                 "inputs":{"entity":"主体甲","period":"2025"} }]),
    )
    .unwrap();
    let failed = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("liq"), Some(&node_contract(&state, &id.task_id, "liq")));
    let error = plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"main","deps":[],
                 "inputs":{"entity":"主体乙","period":"2025"},
                 "ownerBasis":"takeover",
                 "decisionReason":"主体换了材料，但仍引用旧失败",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"旧范围失败"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"旧范围失败一次","fromExecutionId": failed } }]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("与上一版契约不一致"),
        "a different work scope must not reuse an old failure: {error}"
    );
}

#[test]
fn unchanged_replan_inherits_the_validated_takeover() {
    let (state, id) = setup("credit-build-validation", "w1_takeover_replan");
    main_execution(&state, &id);
    establish_delegated_plan(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    );
    let takeover = takeover_node(
        &state,
        &id,
        "liq",
        "liquidity",
        "financial-analyst",
        "流动性核验",
    );
    let first = plan_nodes(&state, &id, json!([takeover.clone()])).unwrap();
    assert_eq!(first["contracts"][0]["assignment"]["ownerBasis"], "takeover");
    // Unchanged takeover node + an unrelated new node: the record is inherited,
    // not re-validated against a plan version whose owner is already main.
    let replanned = plan_nodes(
        &state,
        &id,
        json!([takeover, { "nodeId":"memo","title":"说明","assignee":"main","deps":[],"deliveryRequired":false,
                           "ownerBasis":"no-specialist",
                           "decisionReason":"本节点只是交付说明，不属专业分析" }]),
    )
    .unwrap();
    assert_eq!(replanned["contracts"][0]["assignment"]["ownerBasis"], "takeover");
    assert_eq!(
        replanned["contracts"][0]["assignment"]["takeover"]["previousOwner"],
        "financial-analyst"
    );
}

#[test]
fn failure_from_a_previous_contract_cannot_authorize_a_renamed_scope() {
    // v1: professional work on 主体甲 fails (contract A).
    // v2: same node id, same role, scope changed to 主体乙 (contract B, not dispatched).
    // v3: main takes over 主体乙 by citing A's failure → must be rejected, because
    // the failed execution belongs to another contract, not just another plan word.
    let (state, id) = setup("credit-build-validation", "w1_contract_lineage");
    main_execution(&state, &id);
    let delegated = |title: &str| {
        json!([{ "nodeId":"mat","title":title,"assignee":"financial-analyst","deps":[],"deliveryRequired":false,
                 "standards":[{"id":"STD-MAT","requirement":"核验主体材料并给出结论"}] }])
    };
    plan_nodes(&state, &id, delegated("主体甲材料核验")).unwrap();
    let contract_a = node_contract(&state, &id.task_id, "mat");
    let failed_a = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("mat"), Some(&contract_a));
    plan_nodes(&state, &id, delegated("主体乙材料核验")).unwrap();
    let contract_b = node_contract(&state, &id.task_id, "mat");
    assert_ne!(contract_a, contract_b, "scope change must create a new contract");

    let takeover = |execution: &str| {
        json!([{ "nodeId":"mat","title":"主体乙材料核验","assignee":"main","deps":[],"deliveryRequired":false,
                 "ownerBasis":"takeover",
                 "decisionReason":"引用上一版契约的失败执行",
                 "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"旧范围失败"}],
                 "takeover":{ "previousOwner":"financial-analyst","reason":"failed",
                              "attempts":"旧范围失败一次","fromExecutionId": execution },
                 "standards":[{"id":"STD-MAT","requirement":"核验主体材料并给出结论"}] }])
    };
    let error = plan_nodes(&state, &id, takeover(&failed_a))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("属于另一份工作范围"),
        "an old contract's failure must not authorize the new scope: {error}"
    );

    // The same takeover is valid when the failure is bound to the replaced contract.
    let failed_b = prior_execution(&state, &id, "financial-analyst", "FAILED", Some("mat"), Some(&contract_b));
    let planned = plan_nodes(&state, &id, takeover(&failed_b)).unwrap();
    assert_eq!(planned["contracts"][0]["assignment"]["ownerBasis"], "takeover");
}

// ---- W2: recovery keeps the contract, legacy cannot absorb new flow -------

fn contract_of(state: &AppState, task_id: &str, node: &str) -> (String, String) {
    let row = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT contract_id, standard_digest FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![task_id, node, task_id],
            )
        })
        .unwrap()
        .expect("node contract");
    (
        row["contract_id"].as_str().unwrap_or("").to_string(),
        row["standard_digest"].as_str().unwrap_or("").to_string(),
    )
}

fn child_execution_with(
    state: &AppState,
    task_id: &str,
    execution_id: &str,
    role: &str,
    node: Option<&str>,
    contract: Option<(&str, &str)>,
) {
    let (contract_id, digest) = contract.unwrap_or(("", ""));
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,task_spec_digest,delivery_mode,created_at,updated_at)
                 VALUES (?,?,'sess_child',?,?,'ACTIVE','IDLE','PRESENT',1,'[]',?,?, 'DELEGATED',?,?)",
                params![execution_id, task_id, node, role, contract_id, digest, now(), now()],
            )?;
            // Mirror real dispatch: the node points at its current execution.
            if let Some(node) = node {
                tx.tx.execute(
                    "UPDATE plan_nodes SET execution_id=?, status='RUNNING', updated_at=? WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![execution_id, now(), task_id, node, task_id],
                )?;
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn recovery_binds_the_current_contract_and_refuses_a_stale_one() {
    let (state, id) = setup("credit-build-validation", "w2_respawn_binding");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract_a, digest_a) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_contract", "financial-analyst", Some("liq"), Some((&contract_a, &digest_a)));

    // Unchanged contract: the rebuilt execution inherits the very same binding.
    let exec = execution_row(&state.db, "exec_contract").unwrap();
    let (bound, digest, mode) = respawn_contract_binding(&state, &id.task_id, &exec).unwrap();
    assert_eq!(bound, contract_a);
    assert_eq!(digest, digest_a);
    assert_eq!(mode.as_deref(), Some("DELEGATED"));

    // An execution with no binding may only inherit from a verifiable
    // predecessor that was bound to this same contract.
    child_execution_with(&state, &id.task_id, "exec_no_binding", "financial-analyst", Some("liq"), None);
    let unbound = execution_row(&state.db, "exec_no_binding").unwrap();
    let error = respawn_contract_binding(&state, &id.task_id, &unbound)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("没有任何契约绑定，也没有可验证的前序执行"),
        "unbound recovery must not guess from the node: {error}"
    );

    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE executions SET predecessor_execution_id='exec_contract' WHERE id='exec_no_binding'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let chained = execution_row(&state.db, "exec_no_binding").unwrap();
    let (bound, digest, _) = respawn_contract_binding(&state, &id.task_id, &chained).unwrap();
    assert_eq!(bound, contract_a);
    assert_eq!(digest, digest_a);

    // Digest-only binding (contract id lost) is checked against its contract.
    child_execution_with(
        &state,
        &id.task_id,
        "exec_digest_only",
        "financial-analyst",
        Some("liq"),
        Some(("", &digest_a)),
    );
    let digest_only = execution_row(&state.db, "exec_digest_only").unwrap();
    let (bound, digest, _) = respawn_contract_binding(&state, &id.task_id, &digest_only).unwrap();
    assert_eq!(bound, contract_a);
    assert_eq!(digest, digest_a);

    // A stale digest-only record is refused after the contract changes.
    child_execution_with(
        &state,
        &id.task_id,
        "exec_digest_stale",
        "financial-analyst",
        Some("liq"),
        Some(("", &digest_a)),
    );

    // Re-plan with different inputs: the old binding is stale and recovery stops.
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[],
                 "inputs":{"period":"2025"} }]),
    )
    .unwrap();
    let (contract_b, _) = contract_of(&state, &id.task_id, "liq");
    assert_ne!(contract_a, contract_b);
    let error = respawn_contract_binding(&state, &id.task_id, &exec)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("原契约已被替换") || error.contains("契约已失效"),
        "{error}"
    );
    assert!(
        stop_recovery_on_stale_contract(&state, &id.task_id, &exec).unwrap(),
        "stale contract must stop recovery"
    );
    let stale_digest_only = execution_row(&state.db, "exec_digest_stale").unwrap();
    let error = respawn_contract_binding(&state, &id.task_id, &stale_digest_only)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("标准摘要与当前契约不一致"),
        "a digest-only record must be checked against its contract: {error}"
    );
    let status: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT status FROM executions WHERE id='exec_contract'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(status, "STOPPED");
    let audited: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='execution.recovery_blocked_contract'",
                params![id.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert!(audited > 0, "stopping recovery must be audited");
}

#[test]
fn contract_flow_tasks_cannot_submit_or_review_through_the_legacy_path() {
    let (state, id) = setup("credit-build-validation", "w2_flow_boundary");
    main_execution(&state, &id);
    child_execution_with(&state, &id.task_id, "exec_unbound", "financial-analyst", None, None);
    let child = ExecIdentity {
        execution_id: "exec_unbound".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let error = tool_submit_result(&state, &child, &json!({"summary":"完成"}))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("缺少契约绑定"),
        "contract flow must not downgrade to legacy: {error}"
    );

    // The same execution on a task persisted as legacy keeps the old path.
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "UPDATE tasks SET contract_flow='legacy' WHERE id=?",
                params![id.task_id],
            )?;
            Ok(())
        })
        .unwrap();
    let submitted = tool_submit_result(&state, &child, &json!({"summary":"历史任务的直接结论"}))
        .unwrap();
    assert_eq!(submitted["status"], "SUBMITTED");
    // Legacy tasks keep the historical acceptance path (no itemized verdicts).
    let reviewed = tool_review_result(
        &state,
        &id,
        &json!({"resultId":submitted["resultId"],"decision":"accept","feedback":"历史任务"}),
    )
    .unwrap();
    assert_eq!(reviewed["status"], "ACCEPTED");
}

#[test]
fn empty_module_content_cannot_complete_a_document_module() {
    let (state, id) = setup("credit-build-validation", "w2_empty_content");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_empty", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    let child = ExecIdentity {
        execution_id: "exec_empty".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let fid = confirmed_metric(
        &state,
        &id.task_id,
        "exec_empty",
        "f_empty",
        "e_empty",
        "financials.metrics.current_ratio.latest",
    );
    let error = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"空内容","content":{},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("没有可发布内容"),
        "empty module content must not verify: {error}"
    );

    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"有正文","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
    )
    .unwrap();
    // Acceptance still requires itemized verdicts under the same contract: an
    // empty review may not accept the result.
    let error = tool_review_result(
        &state,
        &id,
        &json!({"resultId":submitted["resultId"],"decision":"accept","feedback":"看起来可以"}),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("逐项记录结论"), "{error}");
    metric_accept(&state, &id, &submitted).unwrap();
}

#[test]
fn module_tables_must_be_structural_to_verify() {
    let (state, id) = setup("credit-build-validation", "w2_table_shape");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_table", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    let child = ExecIdentity {
        execution_id: "exec_table".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let fid = confirmed_metric(
        &state,
        &id.task_id,
        "exec_table",
        "f_table",
        "e_table",
        "financials.metrics.current_ratio.latest",
    );
    for (content, expected) in [
        (json!({"body":"见表格","tables":[{"title":"空表"}]}), "缺少 columns"),
        (json!({"body":"见表格","tables":[{"columns":["指标","数值"],"rows":[]}]}), "没有数据行"),
    ] {
        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"表格","content":content,
                "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn rebuilt_session_prompt_carries_the_contract_identity() {
    let (state, id) = setup("credit-build-validation", "w2_rebuild_prompt");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_prompt", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    let exec = execution_row(&state.db, "exec_prompt").unwrap();
    let line = rebuild_contract_line(&state, &id.task_id, &exec);
    assert!(line.contains(&contract), "{line}");
    assert!(line.contains(&digest), "{line}");
    assert!(line.contains("financial-analyst"), "{line}");
    assert!(line.contains("不得换用其他版本"), "{line}");

    // A main execution has no node contract and must not get a fabricated one.
    let main = execution_row(&state.db, &id.execution_id).unwrap();
    assert!(rebuild_contract_line(&state, &id.task_id, &main).is_empty());
}

#[test]
fn new_tasks_are_persisted_as_contract_flow() {
    let (state, id) = setup("credit-build-validation", "w2_flow_marker");
    let flow = task_contract_flow(&state.db.read_conn(), &id.task_id).unwrap();
    assert_eq!(flow, "contract", "a new task must be marked as contract flow");
}

#[test]
fn respawn_writes_the_inherited_contract_into_the_new_execution() {
    let (state, id) = setup("credit-build-validation", "w2_respawn_row");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_before_respawn", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    let respawned = create_respawn_execution(
        &state,
        &id.task_id,
        "exec_before_respawn",
        "test rebuild",
        "execution.session_rebuilt",
    )
    .unwrap();
    let row = execution_row(&state.db, &respawned).unwrap();
    assert_eq!(row["task_contract_id"], contract);
    assert_eq!(row["task_spec_digest"], digest);
    assert_eq!(row["plan_node_id"], "liq");
    assert_eq!(row["role"], "financial-analyst");
    assert_eq!(row["delivery_mode"], "DELEGATED");
    assert_eq!(row["predecessor_execution_id"], "exec_before_respawn");
}

#[test]
fn migration_marks_flow_by_persisted_evidence_only() {
    // A task that ever stored itemized specs is a contract task; a task that
    // never did stays legacy. The boundary never reads an execution's fields.
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE tasks (id TEXT PRIMARY KEY);
         CREATE TABLE task_specs (task_id TEXT);
         INSERT INTO tasks (id) VALUES ('task_with_spec'), ('task_without_spec');
         INSERT INTO task_specs (task_id) VALUES ('task_with_spec');",
    )
    .unwrap();
    crate::db::backfill_contract_flow(&conn).unwrap();
    let flow = |id: &str| -> String {
        conn.query_row(
            "SELECT contract_flow FROM tasks WHERE id=?",
            params![id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(flow("task_with_spec"), "contract");
    assert_eq!(flow("task_without_spec"), "legacy");
    // Idempotent: a second migration must not relabel anything.
    crate::db::backfill_contract_flow(&conn).unwrap();
    assert_eq!(flow("task_without_spec"), "legacy");
}

#[test]
fn plan_update_cannot_complete_a_node_without_a_valid_result() {
    let (state, id) = setup("credit-build-validation", "w2_done_gate");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let error = tool_plan_update(
        &state,
        &id,
        &json!({"updates":[{"nodeId":"liq","status":"DONE"}]}),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("没有当前契约下通过核验或验收的结果"),
        "{error}"
    );
}

#[test]
fn rework_redispatch_reuses_the_contract_binding() {
    let (state, id) = setup("credit-build-validation", "w2_rework_redispatch");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_rework_src", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    // The spawn may be unavailable in the test sandbox; the durable row is what
    // the submission gate reads, so inspect it either way.
    let _ = crate::runtime::spawn_rework(&state, &id.task_id, "financial-analyst", "exec_rework_src");
    let row = state
        .db
        .read(|c| {
            get_json(
                c,
                "SELECT * FROM executions WHERE task_id=? AND role='financial-analyst' AND predecessor_execution_id='exec_rework_src' ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![id.task_id],
            )
        })
        .unwrap()
        .expect("rework execution must be created");
    assert_eq!(row["task_contract_id"], contract);
    assert_eq!(row["task_spec_digest"], digest);
    assert_eq!(row["plan_node_id"], "liq");

    // After a re-plan the same rework entry must refuse instead of binding the
    // old work to a new contract.
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[],
                 "inputs":{"period":"2025"} }]),
    )
    .unwrap();
    let error = crate::runtime::spawn_rework(&state, &id.task_id, "financial-analyst", "exec_rework_src")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("原契约已被替换"),
        "stale rework re-dispatch must be refused: {error}"
    );
}

#[test]
fn legacy_tasks_keep_the_old_recovery_behaviour() {
    let (state, id) = setup("credit-build-validation", "w2_legacy_recovery");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    child_execution_with(&state, &id.task_id, "exec_legacy_child", "financial-analyst", Some("liq"), None);
    let exec = execution_row(&state.db, "exec_legacy_child").unwrap();
    // Contract flow: an unbound child cannot be recovered.
    assert!(stop_recovery_on_stale_contract(&state, &id.task_id, &exec).unwrap());
    // Legacy task: keep the historical recovery path instead of blocking it.
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE tasks SET contract_flow='legacy' WHERE id=?", params![id.task_id])?;
            tx.tx.execute(
                "UPDATE executions SET status='ACTIVE' WHERE id='exec_legacy_child'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let exec = execution_row(&state.db, "exec_legacy_child").unwrap();
    assert!(
        !stop_recovery_on_stale_contract(&state, &id.task_id, &exec).unwrap(),
        "legacy recovery must not be blocked"
    );
}

#[test]
fn rebuild_cannot_steal_a_node_from_its_current_execution() {
    let (state, id) = setup("credit-build-validation", "w2_rebuild_ownership");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_old", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    child_execution_with(&state, &id.task_id, "exec_new", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    // The node now belongs to exec_new.
    let error = create_respawn_execution(
        &state,
        &id.task_id,
        "exec_old",
        "stale rebuild",
        "execution.session_rebuilt",
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("不能用 exec_old 的重建覆盖当前派发"),
        "{error}"
    );
    let owner: Option<String> = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT execution_id FROM plan_nodes WHERE task_id=? AND node_id='liq' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                params![id.task_id, id.task_id],
                |r| r.get::<_, Option<String>>(0),
            )
        })
        .unwrap();
    assert_eq!(owner.as_deref(), Some("exec_new"));
    let rows: i64 = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM executions WHERE task_id=? AND predecessor_execution_id='exec_old'",
                params![id.task_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(rows, 0, "refused rebuild must roll back its execution row");
}

#[test]
fn placeholder_chart_is_not_a_deliverable() {
    let (state, id) = setup("credit-build-validation", "w2_placeholder_chart");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_chart", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    let child = ExecIdentity {
        execution_id: "exec_chart".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let fid = confirmed_metric(
        &state,
        &id.task_id,
        "exec_chart",
        "f_chart",
        "e_chart",
        "financials.metrics.current_ratio.latest",
    );
    let responses = json!([{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]);
    let error = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"只有占位图","content":{"charts":[{}]},"standardResponses":responses}),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("没有可发布内容"),
        "a default-titled placeholder chart is not a deliverable: {error}"
    );

    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"真实图表数据",
            "content":{"charts":[{"title":"流动比率","series":[{"name":"比率","data":[1.21]}]}]},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
    )
    .unwrap();
    metric_accept(&state, &id, &submitted).unwrap();
}

#[test]
fn legacy_rebuild_completes_end_to_end() {
    let (state, id) = setup("credit-build-validation", "w2_legacy_end_to_end");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    // Simulate a historical node that never stored an itemized contract.
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE tasks SET contract_flow='legacy' WHERE id=?", params![id.task_id])?;
            tx.tx.execute("DELETE FROM task_specs WHERE task_id=?", params![id.task_id])?;
            Ok(())
        })
        .unwrap();
    child_execution_with(&state, &id.task_id, "exec_legacy_old", "financial-analyst", Some("liq"), None);
    // The rebuild must work (legacy compatibility), not report "no current contract".
    let rebuilt = create_respawn_execution(
        &state,
        &id.task_id,
        "exec_legacy_old",
        "restart",
        "execution.session_rebuilt",
    )
    .unwrap();
    let row = execution_row(&state.db, &rebuilt).unwrap();
    assert_eq!(row["plan_node_id"], "liq");
    assert_eq!(row["predecessor_execution_id"], "exec_legacy_old");
    // And the rebuilt execution can still submit through the legacy path.
    let child = ExecIdentity {
        execution_id: rebuilt.clone(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"历史任务重建后的提交","content":{"body":"历史口径的核验说明"}}),
    )
    .unwrap();
    assert_eq!(submitted["status"], "SUBMITTED");
}

#[test]
fn chart_steps_and_table_cells_must_carry_real_content() {
    let (state, id) = setup("credit-build-validation", "w2_placeholder_parts");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_parts", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    let child = ExecIdentity {
        execution_id: "exec_parts".into(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let fid = confirmed_metric(
        &state,
        &id.task_id,
        "exec_parts",
        "f_parts",
        "e_parts",
        "financials.metrics.current_ratio.latest",
    );
    let responses = json!([{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]);
    for (content, expected) in [
        (json!({"charts":[{"steps":[null]}]}), "没有可发布内容"),
        (json!({"charts":[{"steps":["  "]}]}), "没有可发布内容"),
        (json!({"tables":[{"columns":["指标","数值"],"rows":[[null]]}]}), "没有可发布内容"),
        (json!({"charts":[{"series":[{"name":"比率","data":[null]}]}]}), "没有可发布内容"),
    ] {
        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"占位","content":content,"standardResponses":responses}),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{error}");
    }

    // Real qualitative steps and real cells are deliverables.
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"定性流程",
            "content":{"charts":[{"steps":["取数 → 核对口径 → 判定"]}],
                       "tables":[{"columns":["指标","数值"],"rows":[["流动比率",1.21]]}]},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
    )
    .unwrap();
    metric_accept(&state, &id, &submitted).unwrap();
}

#[test]
fn predecessor_binding_walks_multiple_hops_and_stops_cycles() {
    let (state, id) = setup("credit-build-validation", "w2_predecessor_chain");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    child_execution_with(&state, &id.task_id, "exec_a", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    child_execution_with(&state, &id.task_id, "exec_b", "financial-analyst", Some("liq"), None);
    child_execution_with(&state, &id.task_id, "exec_c", "financial-analyst", Some("liq"), None);
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='exec_a' WHERE id='exec_b'", [])?;
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='exec_b' WHERE id='exec_c'", [])?;
            Ok(())
        })
        .unwrap();
    let c = execution_row(&state.db, "exec_c").unwrap();
    let (bound, bound_digest, mode) = respawn_contract_binding(&state, &id.task_id, &c).unwrap();
    assert_eq!(bound, contract);
    assert_eq!(bound_digest, digest);
    assert_eq!(mode.as_deref(), Some("DELEGATED"));

    // A cycle of unbound records must not loop and must be refused.
    child_execution_with(&state, &id.task_id, "exec_x", "financial-analyst", Some("liq"), None);
    child_execution_with(&state, &id.task_id, "exec_y", "financial-analyst", Some("liq"), None);
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='exec_y' WHERE id='exec_x'", [])?;
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='exec_x' WHERE id='exec_y'", [])?;
            Ok(())
        })
        .unwrap();
    let x = execution_row(&state.db, "exec_x").unwrap();
    let error = respawn_contract_binding(&state, &id.task_id, &x)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("没有可验证的前序执行"),
        "cycle must terminate as a refusal: {error}"
    );

    // A bound predecessor of a different role is not a valid identity source.
    child_execution_with(&state, &id.task_id, "exec_other_role", "risk-analyst", Some("liq"), Some((&contract, &digest)));
    child_execution_with(&state, &id.task_id, "exec_d", "financial-analyst", Some("liq"), None);
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='exec_other_role' WHERE id='exec_d'", [])?;
            Ok(())
        })
        .unwrap();
    let d = execution_row(&state.db, "exec_d").unwrap();
    let error = respawn_contract_binding(&state, &id.task_id, &d)
        .unwrap_err()
        .to_string();
    assert!(error.contains("没有可验证的前序执行"), "{error}");
}

#[test]
fn rebuild_restores_a_complete_binding_and_can_submit() {
    let (state, id) = setup("credit-build-validation", "w2_partial_binding");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    // Contract id present, digest missing (partial record).
    child_execution_with(&state, &id.task_id, "exec_partial", "financial-analyst", Some("liq"), Some((&contract, "")));
    let rebuilt = create_respawn_execution(
        &state,
        &id.task_id,
        "exec_partial",
        "restart",
        "execution.session_rebuilt",
    )
    .unwrap();
    let row = execution_row(&state.db, &rebuilt).unwrap();
    assert_eq!(row["task_contract_id"], contract);
    assert_eq!(
        row["task_spec_digest"], digest,
        "a partial binding must be restored to the complete current binding"
    );

    // The rebuilt execution can submit against that contract.
    let child = ExecIdentity {
        execution_id: rebuilt.clone(),
        role: "financial-analyst".into(),
        ..id.clone()
    };
    let fid = confirmed_metric(
        &state,
        &id.task_id,
        &rebuilt,
        "f_partial",
        "e_partial",
        "financials.metrics.current_ratio.latest",
    );
    let submitted = tool_submit_result(
        &state,
        &child,
        &json!({"summary":"重建后提交","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
    )
    .unwrap();
    assert_eq!(submitted["standardDigest"], digest);
}

#[test]
fn recovery_keeps_all_rework_rounds_until_acceptance_and_excludes_old_contracts() {
    let (state, id) = setup("credit-build-validation", "recovery_review_history");
    main_execution(&state, &id);
    let plan = json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]);
    plan_nodes(&state, &id, plan.clone()).unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");
    let mut result_ids = Vec::new();
    for (index, correction) in ["补齐有息负债原值与页码", "删除未取证的零值断言"].iter().enumerate() {
        let eid = format!("exec_review_round_{index}");
        child_execution_with(&state, &id.task_id, &eid, "financial-analyst", Some("liq"), Some((&contract, &digest)));
        state.db.write(|tx| tx.audit(&id.task_id, Some(&eid), Actor::af(), "execution.created",
            json!({"goal":"保留已核实结论，只修订原始材料口径"})).map(|_| ())).unwrap();
        let child = ExecIdentity { execution_id: eid.clone(), role: "financial-analyst".into(), ..id.clone() };
        let fid = confirmed_metric(&state, &id.task_id, &eid, &format!("f_round_{index}"),
            &format!("e_round_{index}"), "financials.metrics.current_ratio.latest");
        let result = tool_submit_result(&state, &child, &json!({
            "summary":"待审流动性分析","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]
        })).unwrap();
        let rid = result["resultId"].as_str().unwrap().to_string();
        tool_review_result(&state, &id, &json!({"resultId":rid,"decision":"rework","feedback":correction,
            "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"原值表","issue":correction,
                "expectedChange":correction,"keep":"保留已复核指标"}]})).unwrap();
        result_ids.push(rid);
    }
    child_execution_with(&state, &id.task_id, "exec_recovered", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    tool_update_assignment(&state, &id, &json!({"executionId":"exec_recovered",
        "note":"撤回期末余额证明全年摊销为零的建议，改取全年发生额"})).unwrap();
    let snapshot = checkpoint_snapshot(&state, &id.task_id, "exec_recovered").unwrap();
    assert_eq!(snapshot["rework"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["assignmentGoal"], "保留已核实结论，只修订原始材料口径");
    // Large finding indexes must not push review instructions out of context.
    let mut large = snapshot.clone();
    large["findings"] = json!((0..80).map(|_| json!({"statement":"原始数据".repeat(300)})).collect::<Vec<_>>());
    let summary = render_checkpoint(&large, 12_000);
    for rid in &result_ids { assert!(summary.contains(rid)); }
    assert!(summary.contains("补齐有息负债原值与页码"));
    assert!(summary.contains("删除未取证的零值断言"));
    assert!(summary.contains("撤回期末余额证明全年摊销为零的建议"));
    let child_read = ExecIdentity { execution_id:"exec_recovered".into(),role:"financial-analyst".into(),..id.clone() };
    let assignment = context_read_payload(&state,&child_read,&json!({"section":"assignment"})).unwrap();
    assert_eq!(assignment["updates"][0]["note"],"撤回期末余额证明全年摊销为零的建议，改取全年发生额");
    let saved = save_checkpoint(&state, &id.task_id, "exec_recovered", "restart").unwrap();
    assert!(saved["summary"].as_str().unwrap().contains(&result_ids[0]));
    assert_eq!(checkpoint_snapshot(&state, &id.task_id, &id.execution_id).unwrap()["rework"].as_array().unwrap().len(), 2);

    // A different node or a new contract must not inherit these corrections.
    child_execution_with(&state, &id.task_id, "exec_other", "financial-analyst", Some("other"), None);
    assert!(checkpoint_snapshot(&state, &id.task_id, "exec_other").unwrap()["rework"].as_array().unwrap().is_empty());
    let child = ExecIdentity { execution_id: "exec_recovered".into(), role: "financial-analyst".into(), ..id.clone() };
    let fid = confirmed_metric(&state, &id.task_id, "exec_recovered", "f_final_round", "e_final_round",
        "financials.metrics.current_ratio.latest");
    let submitted = tool_submit_result(&state, &child, &json!({
        "summary":"已修订流动性分析","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
        "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]
    })).unwrap();
    tool_review_result(&state, &id, &json!({"resultId":submitted["resultId"],"decision":"accept",
        "feedback":"已回读原值与页码，口径符合",
        "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"复核原文与计算，口径符合"}]
    })).unwrap();
    assert!(checkpoint_snapshot(&state, &id.task_id, "exec_recovered").unwrap()["rework"].as_array().unwrap().is_empty());
    tool_review_result(&state, &id, &json!({"resultId":submitted["resultId"],"decision":"rework",
        "feedback":"来源补充说明",
        "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"来源","issue":"待补说明","expectedChange":"补页码"}]
    })).unwrap();
    assert!(!checkpoint_snapshot(&state, &id.task_id, "exec_recovered").unwrap()["rework"].as_array().unwrap().is_empty());
    let mut changed = plan;
    changed[0]["inputs"] = json!({"period":"2025"});
    plan_nodes(&state, &id, changed).unwrap();
    assert!(checkpoint_snapshot(&state, &id.task_id, "exec_recovered").unwrap()["rework"].as_array().unwrap().is_empty());
}

#[test]
fn predecessor_chain_rejects_identity_mismatch_and_expired_hops() {
    let (state, id) = setup("credit-build-validation", "w2_predecessor_boundaries");
    main_execution(&state, &id);
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[] }]),
    )
    .unwrap();
    let (contract, digest) = contract_of(&state, &id.task_id, "liq");

    // A(fin, bound) → B(risk, unbound) → C(fin, unbound): the middle hop changes
    // identity, so the chain must end there instead of borrowing A's binding.
    child_execution_with(&state, &id.task_id, "chain_a", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    child_execution_with(&state, &id.task_id, "chain_b", "risk-analyst", Some("liq"), None);
    child_execution_with(&state, &id.task_id, "chain_c", "financial-analyst", Some("liq"), None);
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='chain_a' WHERE id='chain_b'", [])?;
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='chain_b' WHERE id='chain_c'", [])?;
            Ok(())
        })
        .unwrap();
    let c = execution_row(&state.db, "chain_c").unwrap();
    let error = respawn_contract_binding(&state, &id.task_id, &c)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("没有可验证的前序执行"),
        "an identity mismatch in the chain must stop it: {error}"
    );

    // A digest-only predecessor (no contract id) is a valid identity source,
    // exactly like a direct digest-only recovery.
    child_execution_with(&state, &id.task_id, "chain_digest", "financial-analyst", Some("liq"), Some(("", &digest)));
    child_execution_with(&state, &id.task_id, "chain_after_digest", "financial-analyst", Some("liq"), None);
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='chain_digest' WHERE id='chain_after_digest'", [])?;
            Ok(())
        })
        .unwrap();
    let after_digest = execution_row(&state.db, "chain_after_digest").unwrap();
    let (bound, bound_digest, _) = respawn_contract_binding(&state, &id.task_id, &after_digest).unwrap();
    assert_eq!(bound, contract);
    assert_eq!(bound_digest, digest);

    // An expired binding in the middle must not be skipped in favour of an older
    // record: re-plan, keep an old-contract hop, and put a current-bound record
    // behind it.
    plan_nodes(
        &state,
        &id,
        json!([{ "nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[],
                 "inputs":{"period":"2025"} }]),
    )
    .unwrap();
    let (contract_new, digest_new) = contract_of(&state, &id.task_id, "liq");
    assert_ne!(contract_new, contract);
    child_execution_with(&state, &id.task_id, "expired_hop", "financial-analyst", Some("liq"), Some((&contract, &digest)));
    child_execution_with(&state, &id.task_id, "older_valid", "financial-analyst", Some("liq"), Some((&contract_new, &digest_new)));
    child_execution_with(&state, &id.task_id, "chain_tail", "financial-analyst", Some("liq"), None);
    state
        .db
        .write(|tx| {
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='expired_hop' WHERE id='chain_tail'", [])?;
            tx.tx.execute("UPDATE executions SET predecessor_execution_id='older_valid' WHERE id='expired_hop'", [])?;
            Ok(())
        })
        .unwrap();
    let tail = execution_row(&state.db, "chain_tail").unwrap();
    let error = respawn_contract_binding(&state, &id.task_id, &tail)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("没有可验证的前序执行"),
        "an expired hop must not be skipped for an older record: {error}"
    );
}
