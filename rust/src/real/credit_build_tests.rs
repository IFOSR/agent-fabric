// W3: the full credit report build must freeze eight modules, cover every
// delivery standard and section, and keep unconfirmed assets visibly pending.

fn credit_setup() -> (AppState, ExecIdentity) {
    let data_dir = std::env::temp_dir().join(format!("af-w3-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&data_dir).unwrap();
    let scenario_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("scenarios/bank-credit-research");
    let config_path = data_dir.join("af.yaml");
    std::fs::write(
        &config_path,
        format!(
            "projectId: af-w3\ndataDir: {data}\nscenario:\n  dir: {scenario}\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\npi:\n  mode: real\n  command: /bin/true\n",
            data = data_dir.display(),
            scenario = scenario_dir.display()
        ),
    )
    .unwrap();
    let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
    let state = AppState::new(config).unwrap();
    let effective = state
        .scenarios
        .current_effective()
        .unwrap()
        .expect("active revision");
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at,kind,scenario_revision_id,effective_config,contract_flow)
                 VALUES (?,?,?,'user_test','ACTIVE',?,'scn_test',1,0,0,0,0,NULL,'{}',?,?, 'business', ?, ?, 'contract')",
                params![
                    "task_w3",
                    "w3",
                    "w3",
                    effective.scenario_id,
                    now(),
                    now(),
                    effective.revision_id,
                    serde_json::to_string(&*effective).unwrap()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    (
        state,
        ExecIdentity {
            task_id: "task_w3".into(),
            execution_id: "exec_w3".into(),
            role: "main".into(),
            generation: 1,
        },
    )
}

#[test]
fn credit_build_freezes_seven_modules_with_owners_and_prompts() {
    let (state, _) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let report = effective.build_report.as_ref().expect("build report");
    assert_eq!(report.plan.coverage, "module");
    assert_eq!(report.plan.package_id, "credit-report");
    assert!(report
        .plan
        .skill_refs
        .contains(&"SKILL-FIN-VERIFY".to_string()));
    assert!(effective.roles["financial-analyst"]
        .skills
        .iter()
        .any(|skill| skill.extension_id == "SKILL-FIN-VERIFY"));
    assert!(effective.roles["financial-analyst"]
        .tools
        .iter()
        .any(|tool| tool == "af.skill_read"));
    assert_eq!(
        report.plan.fallback_role.as_deref(),
        Some("credit-generalist")
    );
    assert!(!report
        .issues
        .iter()
        .any(|issue| issue.code == "BUILD_PENDING_ASSET_UNADJUDICATED"));
    assert!(!report.plan.authorization.trim().is_empty());
    assert!(report.excluded_modules.is_empty());
    let ids: Vec<_> = report.plan.modules.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "sensitivity",
            "recommendation",
        ]
    );
    for module in &report.plan.modules {
        assert!(!module.roles.is_empty(), "{} has no owner", module.id);
        for role in &module.roles {
            assert!(
                report.plan.role_prompts.contains_key(role),
                "{} role {role} lacks a build-time prompt",
                module.id
            );
        }
        assert!(!module.template.trim().is_empty(), "{} template", module.id);
    }
    let financial = report
        .plan
        .modules
        .iter()
        .find(|m| m.id == "financial")
        .unwrap();
    assert!(financial.requires_independent_review);

    // Dual report type registry is frozen into the scenario delivery contract
    // without disturbing the enterprise-credit baseline.
    let report_type_ids: Vec<&str> = effective
        .delivery
        .report_types
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(report_type_ids, vec!["enterprise-credit", "industry-credit"]);
    let industry_applied = apply_report_type(&effective, &json!({"reportType": "industry-credit"}))
        .expect("select industry-credit report type");
    assert_eq!(
        industry_applied
            .delivery
            .report_shape
            .as_ref()
            .unwrap()["id"],
        "pv-industry-credit-shape"
    );
    let industry_keys: Vec<&str> = industry_applied
        .delivery
        .sections
        .iter()
        .map(|s| s.key.as_str())
        .collect();
    assert_eq!(
        industry_keys,
        vec![
            "industry-conclusion",
            "industry-macro",
            "industry-chain",
            "competition",
            "risk-warning",
            "trend",
            "credit-strategy",
            "appendix",
        ]
    );
    let enterprise_applied =
        apply_report_type(&effective, &json!({"reportType": "enterprise-credit"}))
            .expect("select enterprise-credit report type");
    assert_eq!(
        enterprise_applied
            .delivery
            .report_shape
            .as_ref()
            .unwrap()["id"],
        "pv-enterprise-credit-shape"
    );
}

#[test]
fn credit_build_covers_every_required_section_and_standard() {
    let (state, _) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let report = effective.build_report.as_ref().unwrap();
    let module_ids: std::collections::BTreeSet<_> =
        report.plan.modules.iter().map(|m| m.id.clone()).collect();
    for section in effective.delivery.sections.iter().filter(|s| s.required) {
        assert!(
            module_ids.contains(&section.key),
            "section {} has no module",
            section.key
        );
        let module = report
            .plan
            .modules
            .iter()
            .find(|m| m.id == section.key)
            .unwrap();
        for heading in &section.required_headings {
            assert!(
                module.template.contains(heading),
                "module {} template misses heading {heading}",
                module.id
            );
        }
    }
    let mut owners = std::collections::BTreeMap::new();
    for module in &report.plan.modules {
        for id in &module.standard_refs {
            assert!(
                owners.insert(id.clone(), module.id.clone()).is_none(),
                "standard {id} appears in two modules"
            );
        }
    }
    let obligation_ids: std::collections::BTreeSet<_> = effective
        .delivery
        .obligations
        .iter()
        .map(|o| o.id.clone())
        .collect();
    assert_eq!(obligation_ids.len(), 13);
    assert_eq!(
        owners
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        obligation_ids
    );
    for obligation in &effective.delivery.obligations {
        assert!(
            !obligation.reject_if.is_empty(),
            "{} lacks rejectIf",
            obligation.id
        );
        assert!(
            !obligation.not_applicable.is_empty(),
            "{} lacks notApplicable",
            obligation.id
        );
        assert!(
            !obligation.source_ref.trim().is_empty(),
            "{}",
            obligation.id
        );
        let module = owners[&obligation.id].clone();
        assert_eq!(obligation.section, module, "{} section", obligation.id);
        let entry = report.plan.modules.iter().find(|m| m.id == module).unwrap();
        assert!(
            entry.roles.contains(&obligation.owner),
            "{} owner {} not allowed by module {module}",
            obligation.id,
            obligation.owner
        );
    }
}

#[test]
fn credit_build_keeps_pending_assets_visible_instead_of_silently_confirming() {
    let (state, _) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let report = effective.build_report.as_ref().unwrap();
    assert!(report.plan.allow_pending_assets);
    assert!(!report.plan.pending_asset_authorization.trim().is_empty());
    let warnings: Vec<_> = report
        .issues
        .iter()
        .filter(|i| i.code == "BUILD_PENDING_ASSET_RETAINED")
        .collect();
    assert!(!warnings.is_empty(), "pending retention must be recorded");
    assert!(warnings.iter().all(|i| i.severity == "warning"));
    for warning in warnings {
        let id = warning.pointer.trim_start_matches("/build/");
        let status = effective
            .rules
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.status.as_str())
            .or_else(|| {
                effective
                    .knowledge
                    .iter()
                    .find(|k| k.id == id)
                    .map(|k| k.status.as_str())
            });
        assert_ne!(
            status,
            Some("confirmed"),
            "{id} was authorized as pending but is confirmed"
        );
    }
    assert!(!report.issues.iter().any(|i| i.severity == "error"));
    assert!(report
        .plan
        .skill_refs
        .contains(&"SKILL-FIN-VERIFY".to_string()));
    assert!(effective.roles["financial-analyst"]
        .skills
        .iter()
        .any(|s| s.extension_id == "SKILL-FIN-VERIFY"));
    assert_eq!(
        report.plan.fallback_role.as_deref(),
        Some("credit-generalist")
    );
}

#[test]
fn trend_standards_require_three_periods_with_metrics() {
    let (state, _) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let trend: Vec<_> = effective
        .delivery
        .obligations
        .iter()
        .filter(|o| o.min_periods >= 3)
        .collect();
    assert_eq!(trend.len(), 3, "trend standards: {}", trend.len());
    for obligation in trend {
        assert!(
            !obligation.metrics.is_empty(),
            "{} asks for three periods but declares no metrics",
            obligation.id
        );
        assert!(
            !obligation.instruction.trim().is_empty()
                || !obligation.assessment_fields.is_empty()
                || !obligation.supported_review.is_empty(),
            "{} is not structured",
            obligation.id
        );
    }
}

#[test]
fn credit_build_is_frozen_with_the_revision_and_reaches_new_tasks() {
    let (state, id) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let report = effective.build_report.as_ref().unwrap();
    let digest = &report.effective_digest;
    assert!(!digest.is_empty());
    let row: (String, String) = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT id, created_at FROM scenario_revisions WHERE id=?",
                params![effective.revision_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap();
    assert_eq!(row.0, effective.revision_id);
    let loaded = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
    let loaded_report = loaded.build_report.as_ref().unwrap();
    assert_eq!(
        serde_json::to_value(&loaded_report.plan).unwrap(),
        serde_json::to_value(&report.plan).unwrap()
    );
    assert_eq!(loaded.revision_id, effective.revision_id);
}

#[test]
fn full_credit_build_enters_execution_with_all_seven_module_contracts() {
    let (state, id) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let report = effective.build_report.as_ref().unwrap();
    let nodes: Vec<_> = report
        .retained_modules
        .iter()
        .map(|m| {
            json!({"nodeId":m.id,"title":m.title,"moduleId":m.id,
            "assignee":m.roles[0],"deps":m.depends_on,
            "ownerBasis":if m.roles[0] == "main" { "no-specialist" } else { "specialist" },
            "decisionReason":"按冻结构建契约执行本模块"})
        })
        .collect();
    let planned = tool_plan(&state, &id, &json!({"nodes":nodes})).unwrap();
    assert_eq!(planned["contracts"].as_array().unwrap().len(), 7);
    let (contracts, standards): (i64, i64) = state.db.read(|c| {
        c.query_row("SELECT COUNT(*), SUM(json_array_length(standards)) FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
            params![id.task_id, id.task_id], |r| Ok((r.get(0)?,r.get(1)?)))
    }).unwrap();
    assert_eq!((contracts, standards), (7, 13));
    for contract in planned["contracts"].as_array().unwrap() {
        assert!(!contract["standardDigest"].as_str().unwrap_or("").is_empty());
    }
}

#[test]
fn full_plan_reports_all_missing_dependency_edges_before_persisting() {
    let (state, id) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let modules = &effective.build_report.as_ref().unwrap().retained_modules;
    let nodes: Vec<Value> = modules.iter().map(|m| json!({
        "nodeId":m.id,"title":m.title,"moduleId":m.id,"assignee":m.roles[0],"deps":m.depends_on.iter().take(1).collect::<Vec<_>>(),
        "ownerBasis":if m.roles[0]=="main" {"no-specialist"} else {"specialist"},
        "decisionReason":"按完整报告冻结要求分工"
    })).collect();
    let error = tool_plan(&state, &id, &json!({"nodes":nodes})).unwrap_err().to_string();
    assert!(error.contains("PLAN_DEPENDENCIES_INCOMPLETE"), "{error}");
    let mut edges = 0;
    for module in modules {
        for dependency in module.depends_on.iter().skip(1) {
            edges += 1;
            assert!(error.contains(&format!("节点 {} 必须声明对模块 {} 的依赖", module.id, dependency)), "{error}");
        }
    }
    assert!(edges > 1);
    let count:i64 = state.db.read_conn().query_row("SELECT COUNT(*) FROM task_specs WHERE task_id=?", params![id.task_id], |r|r.get(0)).unwrap();
    assert_eq!(count,0);
}

#[test]
fn full_credit_plan_rejects_prose_only_module_before_persisting() {
    let (state, id) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let modules = &effective.build_report.as_ref().unwrap().retained_modules;
        let mut nodes: Vec<Value> = modules.iter().map(|m| json!({
            "nodeId":m.id,"title":m.title,"moduleId":m.id,"assignee":m.roles[0],"deps":m.depends_on,
            "ownerBasis":if m.roles[0]=="main" {"no-specialist"} else {"specialist"},
            "decisionReason":"按本次完整报告的冻结要求分工"
        })).collect();
        // Force full coverage on this frozen contract to assert the server's
        // full-build coverage gate still rejects prose-only module omission.
        let mut full_effective = (*effective).clone();
        full_effective.build_report.as_mut().unwrap().plan.coverage = "full".into();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?", params![serde_json::to_string(&full_effective)?, id.task_id])?;
            Ok(())
        }).unwrap();
        nodes.retain(|n| n["moduleId"] != "recommendation");
    let error = tool_plan(&state, &id, &json!({"nodes":nodes})).unwrap_err().to_string();
    assert!(error.contains("PLAN_COVERAGE_INCOMPLETE"), "{error}");
    assert!(error.contains("STD-RECOMMENDATION"), "{error}");
    let count: i64 = state.db.read(|c| c.query_row("SELECT count(*) FROM task_specs WHERE task_id=?", params![id.task_id], |r| r.get(0))).unwrap();
    assert_eq!(count, 0, "an incomplete plan must not persist any contracts");
    let recommendation = modules.iter().find(|m| m.id == "recommendation").unwrap();
    nodes.push(json!({"nodeId":"recommendation","title":recommendation.title,"moduleId":"recommendation","assignee":"credit-generalist","deps":recommendation.depends_on,
        "ownerBasis":"specialist","decisionReason":"兜底专业角色形成授信建议，交主 Agent 验收"}));
    let saved = tool_plan(&state, &id, &json!({"nodes":nodes})).unwrap();
    assert_eq!(saved["contracts"].as_array().unwrap().len(), 7);
    let count: i64 = state.db.read(|c| c.query_row("SELECT sum(json_array_length(standards)) FROM task_specs WHERE task_id=?", params![id.task_id], |r| r.get(0))).unwrap();
    assert_eq!(count, 13);
}

#[test]
fn focused_credit_question_does_not_force_full_report() {
    let (state, id) = credit_setup();
    let node = json!({"nodeId":"subject","moduleId":"subject","assignee":"company-analyst",
        "ownerBasis":"specialist","decisionReason":"用户只要求核实借款主体","deps":[]});
    assert!(tool_plan(&state, &id, &json!({"nodes":[node.clone()],"deliveryScope":"focused"})).is_err());
    let saved = tool_plan(&state, &id, &json!({"nodes":[node],"deliveryScope":"focused","scopeReason":"用户只询问上市公司与子公司的借款主体区别，不要求完整信用报告"})).unwrap();
    assert_eq!(saved["contracts"].as_array().unwrap().len(), 1);
    let basis: String = state.db.read(|c| c.query_row("SELECT basis FROM task_specs WHERE task_id=?", params![id.task_id], |r| r.get(0))).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&basis).unwrap()["deliveryScope"], "focused");
}

#[test]
fn credit_formula_fixtures_reject_wrong_claims_and_each_missing_input() {
    use crate::domain::checker::{evaluate_one, FactSet};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let raw = crate::domain::load_package_dir(root, "credit-report").unwrap();
    let composed = crate::domain::compose(&raw);
    let fixtures: Vec<_> = raw
        .iter()
        .flat_map(|p| p.fixtures.iter().cloned())
        .collect();
    let formulas: Vec<_> = composed
        .rules
        .iter()
        .filter(|r| r.check == "formula")
        .collect();
    assert!(formulas.len() >= 60, "expected retained credit formulas, got {}", formulas.len());
    for rule in formulas {
        let Some(fixture) = fixtures.iter().find(|f| {
            f.expect.computed.contains_key(&rule.id)
                && f.expect.verdicts.get(&rule.id).is_some_and(|v| v == "pass")
        }) else {
            continue;
        };
        let facts = FactSet::from_json(&json!(fixture.facts));
        assert_eq!(
            evaluate_one(rule, &facts, &fixture.evidence).verdict,
            "pass",
            "{}",
            rule.id
        );
        let mut wrong = facts.clone();
        let value = wrong.values[&rule.claim];
        wrong
            .values
            .insert(rule.claim.clone(), value + value.abs().max(100.0));
        assert_eq!(
            evaluate_one(rule, &wrong, &fixture.evidence).verdict,
            "fail",
            "{} accepts incorrect claim",
            rule.id
        );
        for input in rule.inputs.values() {
            let mut missing = facts.clone();
            missing.values.remove(&input.metric);
            assert_eq!(
                evaluate_one(rule, &missing, &fixture.evidence).verdict,
                "not_evaluable",
                "{} must not fill missing {} with zero",
                rule.id,
                input.metric
            );
        }
    }
}

#[test]
fn credit_build_rejects_a_specialist_without_execution_capabilities() {
    let (state, _) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    let stored: String = state
        .db
        .read(|c| {
            c.query_row(
                "SELECT editable FROM scenario_revisions WHERE id=?",
                params![effective.revision_id],
                |r| r.get(0),
            )
        })
        .unwrap();
    let mut editable: crate::scenario::schema::EditableScenario =
        serde_json::from_str(&stored).unwrap();
    editable.build_report.as_mut().unwrap().plan.coverage = "full".into();
    editable
        .roles
        .get_mut("financial-analyst")
        .unwrap()
        .tools
        .retain(|t| t != "af.calculate" && t != "af.submit_result");
    assert!(crate::domain::build::validate(&editable)
        .iter()
        .any(|i| i.code == "BUILD_ROLE_CAPABILITY_MISSING"));
}

#[test]
fn credit_module_owners_can_read_their_frozen_methods() {
    let (state, _) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    for module in &effective.build_report.as_ref().unwrap().retained_modules {
        for reference in &module.knowledge_refs {
            let entry = effective
                .knowledge
                .iter()
                .find(|k| &k.id == reference)
                .unwrap();
            for role in &module.roles {
                assert!(
                    knowledge_visible(entry, role),
                    "{} cannot read {} for {}",
                    role,
                    reference,
                    module.id
                );
            }
        }
    }
}

#[test]
fn full_credit_build_preserves_and_executes_the_adjudicated_gates() {
    let (state, _) = credit_setup();
    let effective = state.scenarios.current_effective().unwrap().unwrap();
    assert_eq!(effective.delivery.completion_target, "research");
    let policy = effective
        .delivery
        .decision_policy
        .as_ref()
        .expect("full build must retain its decision policy");
    assert_eq!(policy.knowledge_ref, "K-PV-DECISION-RESOLUTION");
    let sections = vec![json!({"key":"subject","findingIds":["facts"],
        "decisionContext":{"entity":"合成测试主体","period":"2025","scope":"合并"}})];
    let base = vec![
        json!({"metric":"financials.metrics.interest_coverage.latest","value":1.5,"unit":"times","entity":"合成测试主体","period":"2025","scope":"合并","evidenceId":"synthetic"}),
        json!({"metric":"financials.cashflow.operating_net","value":100,"unit":"cny","entity":"合成测试主体","period":"2023","scope":"合并","evidenceId":"synthetic"}),
        json!({"metric":"financials.cashflow.operating_net","value":100,"unit":"cny","entity":"合成测试主体","period":"2024","scope":"合并","evidenceId":"synthetic"}),
        json!({"metric":"financials.cashflow.operating_net","value":100,"unit":"cny","entity":"合成测试主体","period":"2025","scope":"合并","evidenceId":"synthetic"}),
    ];
    let resolve = |claims| {
        crate::decision::resolve(
            &effective,
            &[json!({"id":"facts","state":"CONFIRMED","claims":claims})],
            &sections,
        )
    };
    let passed = resolve(base.clone());
    assert_eq!(passed["status"], "needs_full_assessment");
    assert!(
        passed["incrementalLimitCny"].is_null(),
        "passing gates cannot approve a facility"
    );
    assert_eq!(passed["tests"].as_array().unwrap().len(), 4);
    for i in 0..4 {
        let mut claims = base.clone();
        claims[i]["value"] = if i == 0 { json!(1.49) } else { json!(0) };
        let failed = resolve(claims);
        // D1：硬门槛是审批前置条件，不再一票否决评分分级。
        assert_ne!(failed["status"], "declined", "gate input {}", i);
        assert!(
            !failed["gates"]["failed"].as_array().unwrap().is_empty(),
            "gate input {} 必须登记为未满足条件",
            i
        );
        assert!(failed["incrementalLimitCny"].is_null());
    }
    let mut missing = base;
    missing.remove(2);
    let decision = resolve(missing);
    assert!(decision["tests"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["status"] == "needs_evidence"));
    assert!(decision["incrementalLimitCny"].is_null());
}
