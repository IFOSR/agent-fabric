// Product boundary regressions use the current full build and isolated DBs.
fn fallback_node(node: &str) -> Value {
    json!({"nodeId":node,"title":"补充说明","assignee":"credit-generalist","deps":[],
        "ownerBasis":"specialist","decisionReason":"跨材料范围说明不属于任何专属模块",
        "candidateRoles":[{"role":"credit-generalist","fit":"fit","note":"领域内未匹配工作"}],
        "standards":[{"id":"EXTRA-SCOPE","requirement":"说明资料范围、结论和限制"}]})
}
fn focused(nodes: Vec<Value>) -> Value {
    json!({"deliveryScope":"focused","scopeReason":"用户仅请求资料范围说明","nodes":nodes})
}
fn fallback_execution(state: &AppState, id: &ExecIdentity, node: &str) -> ExecIdentity {
    let spec = crate::task_contract::load_spec(&state.db.read_conn(),&id.task_id,node).unwrap().unwrap();
    let child = ExecIdentity {execution_id:format!("child_{node}"),role:"credit-generalist".into(),..id.clone()};
    let tools = state.scenarios.for_task(&id.task_id).unwrap().unwrap().roles["credit-generalist"].tools.clone();
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,task_spec_digest,task_contract_id,delivery_mode,created_at,updated_at) VALUES (?,?,'test-session',?,'credit-generalist','ACTIVE','IDLE','PRESENT',1,?,?,?,'DELEGATED',?,?)",
            params![child.execution_id,id.task_id,node,serde_json::to_string(&tools)?,spec.standard_digest,spec.contract_id,now(),now()])?;
        tx.tx.execute("UPDATE plan_nodes SET execution_id=?,status='RUNNING' WHERE task_id=? AND node_id=?",params![child.execution_id,id.task_id,node])?;
        Ok(())
    }).unwrap();
    child
}

#[test]
fn fallback_build_rejects_missing_role_main_ownership_and_missing_capabilities() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let raw = crate::domain::load_package_dir(root,"credit-report").unwrap();
    for fault in ["missing","main-owner"] {
        let mut package = crate::domain::compose(&raw);
        let plan = package.build.as_mut().unwrap();
        // These invariants are enforced for full builds; exercise them directly.
        plan.coverage = "full".into();
        if fault == "missing" { plan.fallback_role = None; }
        else { plan.modules.iter_mut().find(|m| m.id=="recommendation").unwrap().roles=vec!["main".into()]; }
        crate::domain::build::compile(&mut package);
        let code = if fault=="missing" {"BUILD_FALLBACK_REQUIRED"} else {"BUILD_MAIN_EXECUTION_FORBIDDEN"};
        assert!(package.issues.iter().any(|i| i.code==code),"{fault}");
    }
    let (state,_) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let stored: String = state.db.read(|c| c.query_row("SELECT editable FROM scenario_revisions WHERE id=?",params![effective.revision_id],|r|r.get(0))).unwrap();
    for fault in ["disabled","missing","submit","calculate","self-review"] {
        let mut editable: crate::scenario::schema::EditableScenario=serde_json::from_str(&stored).unwrap();
        editable.build_report.as_mut().unwrap().plan.coverage = "full".into();
        let role = editable.roles.get_mut("credit-generalist").unwrap();
        match fault {
            "disabled" => role.enabled=false,
            "submit" => role.tools.retain(|t|t!="af.submit_result"),
            "calculate" => role.tools.retain(|t|t!="af.calculate"),
            "self-review" => role.tools.push("af.review_result".into()),
            _ => { editable.roles.remove("credit-generalist"); }
        }
        let issues=crate::domain::build::validate(&editable);
        assert!(issues.iter().any(|i| i.code=="BUILD_FALLBACK_UNAVAILABLE" || i.code=="BUILD_ROLE_CAPABILITY_MISSING"),"{fault}: {issues:?}");
    }
}

#[test]
fn fallback_routing_rejects_main_and_cannot_steal_specialist_modules() {
    let (state,id)=credit_setup();
    let effective=state.scenarios.current_effective().unwrap().unwrap();
    assert!(effective.roles["main"].tools.iter().all(|t| main_coordination_tool(t)), "{:?}",effective.roles["main"].tools);
    assert!(effective.roles["credit-generalist"].skills.iter().any(|s| s.extension_id=="SKILL-FIN-VERIFY"));
    for module in &effective.build_report.as_ref().unwrap().retained_modules {
        assert!(!module.roles.contains(&"main".into()));
    }
    for field in ["assignee","mode"] {
        let mut node=fallback_node("extra");
        node[field]=json!(if field=="assignee" {"main"} else {"self"});
        assert!(tool_plan(&state,&id,&focused(vec![node])).is_err());
    }
    let mut stealing=fallback_node("financial");
    stealing["moduleId"]=json!("financial");
    assert!(tool_plan(&state,&id,&focused(vec![stealing])).is_err());
    let mut matched=fallback_node("extra");
    matched["candidateRoles"]=json!([{"role":"financial-analyst","fit":"fit","note":"需要财务复算"}]);
    assert!(tool_plan(&state,&id,&focused(vec![matched])).is_err());
    assert!(tool_plan(&state,&id,&focused(vec![fallback_node("extra")])).is_ok());
}

#[test]
fn fallback_can_own_work_when_other_roles_only_contribute_partially() {
    let (state,id)=credit_setup();
    let mut node=fallback_node("extra");
    node["candidateRoles"]=json!([
        {"role":"financial-analyst","fit":"partial","note":"只能提供已验收财务输入，不能负责整个跨材料说明"},
        {"role":"credit-generalist","fit":"fit","note":"承接完整的补充说明"}
    ]);
    tool_plan(&state,&id,&focused(vec![node])).unwrap();
}

#[test]
fn frozen_fallback_module_ownership_precedes_candidate_annotations() {
    let (state,id)=credit_setup();
    let effective=state.scenarios.current_effective().unwrap().unwrap();
    let nodes: Vec<Value>=effective.build_report.as_ref().unwrap().retained_modules.iter().map(|m| {
        let mut node=json!({"nodeId":m.id,"moduleId":m.id,"assignee":m.roles[0],"deps":m.depends_on,
            "ownerBasis":"specialist","decisionReason":"遵守构建时冻结的模块职责"});
        if m.id=="recommendation" {
            node["candidateRoles"]=json!([
                {"role":"financial-analyst","fit":"partial","note":"仅能提供理论额度输入，不能承担授信方案"},
                {"role":"credit-generalist","fit":"fit","note":"构建指定的授信方案作者"}
            ]);
        }
        node
    }).collect();
    let result=tool_plan(&state,&id,&json!({"nodes":nodes})).unwrap();
    assert_eq!(result["contracts"].as_array().unwrap().len(),7);
}

#[tokio::test]
async fn fallback_submission_waits_for_main_semantic_acceptance() {
    let (state,id)=credit_setup();
    let mut downstream=fallback_node("next"); downstream["deps"]=json!(["extra"]);
    tool_plan(&state,&id,&focused(vec![fallback_node("extra"),downstream])).unwrap();
    let child=fallback_execution(&state,&id,"extra");
    let submitted=handle_tool(&state,child.clone(),"af_submit_result",json!({
        "summary":"仅解释用户材料目录的覆盖范围",
        "content":{"body":"材料目录仅能说明已提供的内容；尚不能据此认定企业信用状况。"},
        "standardResponses":[{"standardId":"EXTRA-SCOPE","status":"met","location":"说明正文"}]
    }),"submit").await.unwrap();
    let result=submitted["resultId"].as_str().unwrap();
    assert!(dependency_blocker(&state.db.read_conn(),&id.task_id,"next").unwrap().is_some());
    assert!(handle_tool(&state,child,"af_review_result",json!({"resultId":result,"decision":"accept"}),"self-review").await.is_err());
    assert!(tool_review_result(&state,&id,&json!({"resultId":result,"decision":"accept"})).is_err());
    tool_review_result(&state,&id,&json!({"resultId":result,"decision":"accept","standardReviews":[{
        "standardId":"EXTRA-SCOPE","verdict":"pass","basis":"完整说明目录所能支持的范围及不能形成信用结论的限制，符合本次范围说明标准"
    }]})).unwrap();
    assert!(dependency_blocker(&state.db.read_conn(),&id.task_id,"next").unwrap().is_none());
}

#[tokio::test]
async fn fallback_questions_go_to_main_and_answers_remain_readable() {
    let (state,id)=credit_setup();
    tool_plan(&state,&id,&focused(vec![fallback_node("extra")])).unwrap();
    let child=fallback_execution(&state,&id,"extra");
    let args=json!({"title":"资料对象冲突","question":"两份材料对应不同借款主体，请协调本节点范围"});
    let raised=tool_ask_user(&state,&child,&args,"ask").await.unwrap();
    assert_eq!(raised["status"],"ESCALATED");
    let duplicate=tool_ask_user(&state,&child,&args,"ask-again").await.unwrap();
    assert_eq!(raised["requestId"],duplicate["requestId"]);
    let users: i64=state.db.read(|c|c.query_row("SELECT count(*) FROM human_requests",[],|r|r.get(0))).unwrap();
    assert_eq!(users,0,"internal coordination must not ask the user directly");
    tool_update_assignment(&state,&id,&json!({"executionId":child.execution_id,"requestId":raised["requestId"],"note":"按本次用户已明确的上市公司主体核对，项目公司材料单独标明不适用"})).unwrap();
    let requests=tool_context_read(&state,&child,&json!({"section":"coordination"})).unwrap();
    assert_eq!(requests["requests"][0]["status"],"ANSWERED");
    assert!(requests["requests"][0]["answer"].as_str().unwrap().contains("上市公司"));
}

#[tokio::test]
async fn main_cannot_use_old_business_grants_or_self_plan() {
    let (state,id)=credit_setup();
    // Deliberately grant historical tools: the server boundary must still win.
    state.db.write(|tx| {
        tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'main','main','ACTIVE','IDLE','PRESENT',1,?,?,?)",
            params![id.execution_id,id.task_id,json!(["af.calculate","af.deliver_self","af.web_fetch","af.finding_commit","af.plan","af.plugin_call"]).to_string(),now(),now()])?;
        Ok(())
    }).unwrap();
    for tool in ["af.calculate","af.deliver_self","af.web_fetch","af.finding_commit","af.plugin_call"] {
        let error=handle_tool(&state,id.clone(),tool,json!({}),"forbidden").await.unwrap_err();
        assert!(error.message.contains("主 Agent"),"{}: {}",tool,error.message);
    }
    let mut node=fallback_node("extra"); node["assignee"]=json!("main");
    assert!(handle_tool(&state,id.clone(),"af.plan",focused(vec![node]),"plan").await.is_err());
    let count: i64=state.db.read(|c|c.query_row("SELECT count(*) FROM task_specs",[],|r|r.get(0))).unwrap();
    assert_eq!(count,0);
}

#[test]
fn recovery_rejects_submitted_and_invalid_actions_without_fake_success() {
    let (state,id)=credit_setup();
    tool_plan(&state,&id,&focused(vec![fallback_node("extra")])).unwrap();
    let child=fallback_execution(&state,&id,"extra");
    for decision in ["cancel","stop","takeover","retry"] {
        assert!(tool_recover_execution(&state,&id,&json!({"executionId":child.execution_id,"decision":decision})).is_err());
    }
    state.db.write(|tx|{tx.tx.execute("UPDATE executions SET status='SUBMITTED' WHERE id=?",params![child.execution_id])?;Ok(())}).unwrap();
    assert!(tool_recover_execution(&state,&id,&json!({"executionId":child.execution_id,"decision":"retry"})).is_err());
    assert_eq!(execution_row(&state.db,&child.execution_id).unwrap()["status"],"SUBMITTED");
}

#[test]
fn fallback_rework_preserves_original_role_and_review_link() {
    let (state,id)=credit_setup();
    tool_plan(&state,&id,&focused(vec![fallback_node("extra")])).unwrap();
    let child=fallback_execution(&state,&id,"extra");
    let submitted=tool_submit_result(&state,&child,&json!({
        "summary":"范围说明待补充","content":{"body":"尚未说明两份材料的主体区别。"},
        "standardResponses":[{"standardId":"EXTRA-SCOPE","status":"not_met","note":"主体范围需要补正"}]
    })).unwrap();
    let reviewed=tool_review_result(&state,&id,&json!({"resultId":submitted["resultId"],"decision":"rework",
        "reworkItems":[{"standardId":"EXTRA-SCOPE","location":"正文","issue":"没有区分两份材料主体","expectedChange":"按已有材料标明各自主体和可用范围"}]})).unwrap();
    assert_eq!(reviewed["status"],"REWORK");
    let spec=crate::task_contract::load_spec(&state.db.read_conn(),&id.task_id,"extra").unwrap().unwrap();
    assert_eq!(spec.assignee,"credit-generalist");
    let source=execution_row(&state.db,&child.execution_id).unwrap();
    assert_eq!(source["status"],"REWORK");
    let lineage=state.db.write(|tx| revision_context(&tx.tx,&id.task_id,Some("extra"),&spec.contract_id)).unwrap();
    assert_eq!(lineage.0.as_deref(),submitted["resultId"].as_str());
    assert!(lineage.2.is_some(),"new submission must retain the review that required revision");
}

#[test]
fn recovery_attempt_creates_bound_successor_and_reports_spawn_failure() {
    let (mut state,id)=credit_setup();
    tool_plan(&state,&id,&focused(vec![fallback_node("extra")])).unwrap();
    let child=fallback_execution(&state,&id,"extra");
    let previous=execution_row(&state.db,&child.execution_id).unwrap();
    state.db.write(|tx| {tx.tx.execute("UPDATE executions SET status='FAILED',cleanup_state='RELEASED' WHERE id=?",params![child.execution_id])?;Ok(())}).unwrap();
    let mut config=(*state.config).clone();
    config.pi.command="/definitely-missing-af-test-command".into();
    state.config=std::sync::Arc::new(config);
    assert!(tool_recover_execution(&state,&id,&json!({"executionId":child.execution_id,"decision":"retry"})).is_err());
    let successor=state.db.read(|c|get_json(c,"SELECT * FROM executions WHERE predecessor_execution_id=?",params![child.execution_id])).unwrap().unwrap();
    assert_eq!(successor["role"],"credit-generalist");
    assert_eq!(successor["task_contract_id"],previous["task_contract_id"]);
    assert_eq!(successor["task_spec_digest"],previous["task_spec_digest"]);
    assert_eq!(successor["status"],"FAILED");
    let failures: i64=state.db.read(|c|c.query_row("SELECT count(*) FROM audit_events WHERE type='execution.recovery_failed'",[],|r|r.get(0))).unwrap();
    assert_eq!(failures,1,"a failed spawn must be recorded, never reported as success");
}
