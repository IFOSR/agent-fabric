    use super::*;
    use crate::scenario::schema::{DeliveryDef, DeliverySectionDef};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("af-test-{}-{}", tag, uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn task_scoped_prompt_and_plugin_call_enforce_bindings() {
        let data_dir = temp_dir("runtime");
        let config_path = data_dir.join("af.yaml");
        std::fs::write(
            &config_path,
            format!(
                "projectId: af-test\ndataDir: {}\nscenario:\n  dir: {}/missing\npolicies:\n  disabledTools: [af.web_search]\n  roleTools:\n    main: [af.plan, af.delegate, af.review_result, af.report_render, af.ask_user, af.context_read, af.progress, af.plugin_call, af.skill_read]\n    compliance: [af.context_read, af.plugin_call, af.submit_result, af.skill_read]\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\n",
                data_dir.display(),
                data_dir.display()
            ),
        )
        .unwrap();
        let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
        let state = AppState::new(config).unwrap();

        // Mock read-only HTTP connector.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(_) => return,
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = r#"{"ok":true,"cashflow":123}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });

        state
            .scenarios
            .install_plugin_manifest(
                &json!({
                    "schemaVersion": 1,
                    "id": "finance-query",
                    "name": "财务查询",
                    "runner": "http-connector",
                    "operations": [{
                        "id": "read_cashflow",
                        "effect": "read",
                        "method": "GET",
                        "connectionType": "finance-system",
                        "inputSchema": { "type": "object", "additionalProperties": false, "properties": { "companyId": { "type": "string" } } }
                    }]
                }),
                "test",
            )
            .unwrap();
        let connection = state
            .scenarios
            .create_connection(
                "test",
                "mock finance",
                "finance-query",
                "finance-system",
                &format!("http://127.0.0.1:{}/finance", port),
                &json!({}),
                None,
            )
            .unwrap();
        let connection_id = connection["id"].as_str().unwrap().to_string();
        assert_eq!(
            state.scenarios.verify_connection(&connection_id).unwrap()["state"],
            "VERIFIED"
        );
        state
            .scenarios
            .install_skill_text(
                "clause-check",
                "条款逐条核对",
                "# 条款逐条核对\n\n逐条核对强制条款。",
                "test",
            )
            .unwrap();

        let draft = state.scenarios.create_draft("test", true).unwrap();
        let draft_id = draft["id"].as_str().unwrap().to_string();
        let seq = draft["seq"].as_i64().unwrap();
        state
            .scenarios
            .patch_draft(
                &draft_id,
                seq,
                &json!({
                    "business": {"name": "设备投标响应", "goal": "生成可复核的投标响应"},
                    "roles": {
                        "main": {"prompt": "你是投标主 Agent。", "tools": ["af.plan","af.delegate","af.review_result","af.report_render","af.ask_user","af.context_read","af.progress","af.plugin_call","af.skill_read"]},
                        "compliance": {"name": "合规 Agent", "description": "核对强制条款", "whenToUse": "需要合规审查时", "prompt": "你是合规 Agent。", "tools": ["af.context_read","af.material_list","af.web_search","af.plugin_call","af.submit_result","af.skill_read"], "skills": [{"extensionId": "clause-check", "name": "条款逐条核对", "status": "INSTALLED"}]}
                    },
                    "delivery": {
                        "template": "## Technical {#technical}\n\n## Compliance {#compliance}",
                        "sections": [
                            {"key": "technical", "title": "技术响应", "requirement": "逐条响应"},
                            {"key": "compliance", "title": "合规审查", "requirement": "核对条款"}
                        ]
                    },
                    "pluginBindings": [{
                        "pluginId": "finance-query",
                        "operationId": "read_cashflow",
                        "connectionId": connection_id
                    }]
                }),
                "test",
                true,
                Some("test"),
            )
            .unwrap();
        let preview = state.scenarios.preview(&draft_id).unwrap();
        let digest = preview["previewDigest"].as_str().unwrap().to_string();
        let seq = preview["draftSeq"].as_i64().unwrap();
        state
            .scenarios
            .authorize_apply(&draft_id, seq, &digest, "test", "test", None)
            .unwrap();
        state
            .scenarios
            .apply(crate::scenario::ApplyCommand {
                draft_id,
                expected_seq: seq,
                preview_digest: Some(digest),
                actor_id: "test".into(),
                source: "test".into(),
                source_ref: None,
                idempotency_key: None,
            })
            .unwrap();
        let effective = state.scenarios.current_effective().unwrap().unwrap();
        assert!(effective.roles["compliance"].prompt.contains("合规 Agent"));
        assert_eq!(effective.roles["compliance"].skills.len(), 1);
        // Role tools are authoritative within the registered platform; an
        // unrelated business policy entry must not silently narrow them.
        assert!(effective.roles["compliance"]
            .tools
            .contains(&"af.material_list".to_string()));
        // Explicit deployment-wide disable still applies.
        assert!(!effective.roles["compliance"]
            .tools
            .contains(&"af.web_search".to_string()));
        let template = &effective.delivery;
        assert!(!template.sections.is_empty());

        // Bind a task to the applied revision.
        let task_id = "task_test";
        let execution_id = "exec_test";
        let now = now();
        state.task_fs.prepare_task_dirs(task_id).unwrap();
        let (snapshot_id, snapshot_rel) = state
            .scenarios
            .materialize_task_snapshot(&effective, &state.task_fs.task_dir(task_id))
            .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO scenario_snapshots (id,scenario_id,version,digest,manifest,root_rel_dir,created_at,schema_version,effective_digest,revision_id)
                     VALUES (?,?,?,?,?,?,?,1,?,?)",
                    params![snapshot_id, effective.scenario_id, "rev-test", effective.digest, serde_json::to_string(&effective.snapshot_manifest()).unwrap(), snapshot_rel, now, effective.digest, effective.revision_id],
                )?;
                tx.tx.execute(
                    "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,kind,scenario_revision_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at)
                     VALUES (?,?,?,?, 'ACTIVE',?,?,'business',?,1,0,0,0,0,'test','{}',?,?)",
                    params![task_id, "投标任务", "根据招标文件生成响应", "test", effective.scenario_id, snapshot_id, effective.revision_id, now, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO agent_sessions (id,task_id,role,pi_session_id,session_rel_dir,execution_id,created_at) VALUES ('sess_test',?,'main',NULL,'sessions/sess_test',?,?)",
                    params![task_id, execution_id, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_test',NULL,'main','ACTIVE','IDLE','PRESENT',1,NULL,NULL,NULL,?,?,?)",
                    params![execution_id, task_id, serde_json::to_string(&effective.roles["main"].tools).unwrap(), now, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
                     VALUES ('exec_compliance',?,'sess_test',NULL,'compliance','ACTIVE','IDLE','PRESENT',1,NULL,NULL,NULL,?,?,?)",
                    params![task_id, serde_json::to_string(&effective.roles["compliance"].tools).unwrap(), now, now],
                )?;
                Ok(())
            })
            .unwrap();

        let prompt = build_system_prompt(&state, task_id, execution_id).unwrap();
        assert!(prompt.contains("需求明确就直接开展"));
        assert!(prompt.contains("正式审批与报告最终复核仍按业务要求执行"));
        assert!(
            prompt.contains("`{{claim:<metric>}}`"),
            "Pi must receive the exact double-brace syntax accepted by report rendering"
        );
        assert!(
            prompt.contains("设备投标响应"),
            "business missing from prompt"
        );
        assert!(prompt.contains("可用专业角色目录"), "role catalog missing");
        assert!(prompt.contains("合规 Agent"), "specialist catalog missing");
        assert!(prompt.contains("技术响应"), "delivery template missing");
        assert!(prompt.contains("根据招标文件生成响应"), "task goal missing");
        let compliance_prompt = build_system_prompt(&state, task_id, "exec_compliance").unwrap();
        assert!(
            compliance_prompt.contains("条款逐条核对"),
            "skill body missing"
        );
        assert!(
            compliance_prompt.contains("合规 Agent"),
            "role prompt missing"
        );
        assert!(
            !compliance_prompt.contains("可用专业角色目录"),
            "catalog should be main-only"
        );

        let identity = ExecIdentity {
            task_id: task_id.to_string(),
            execution_id: execution_id.to_string(),
            role: "main".to_string(),
            generation: 1,
        };
        let result = tool_plugin_call(
            &state,
            &identity,
            &json!({
                "pluginId": "finance-query",
                "operationId": "read_cashflow",
                "connectionId": connection_id,
                "args": {"companyId": "A1"}
            }),
        )
        .unwrap();
        assert_eq!(result["result"]["cashflow"], 123);
        assert_eq!(result["effect"], "read");
        assert!(result["citation"]
            .as_str()
            .unwrap()
            .starts_with("plugin:finance-query"));

        let invalid = tool_plugin_call(
            &state,
            &identity,
            &json!({
                "pluginId": "finance-query",
                "operationId": "read_cashflow",
                "connectionId": connection_id,
                "args": {"companyId": "A1", "unexpected": true}
            }),
        );
        assert!(invalid.is_err(), "unknown args must be rejected");

        state
            .scenarios
            .revoke_connection(&connection_id, "test")
            .unwrap();
        let revoked = tool_plugin_call(
            &state,
            &identity,
            &json!({
                "pluginId": "finance-query",
                "operationId": "read_cashflow",
                "connectionId": connection_id,
                "args": {"companyId": "A1"}
            }),
        );
        assert!(
            revoked
                .unwrap_err()
                .to_string()
                .contains("CONNECTION_REVOKED"),
            "revocation must block an old task"
        );
        // Regression: the internal builder must keep its own write tools and
        // never be narrowed by the business main role's policy intersection.
        let builder_id = state
            .scenarios
            .workspace()
            .unwrap()
            .unwrap()
            .builder_task_id
            .unwrap();
        let builder_tools = |state: &AppState, task_id: &str| -> Vec<String> {
            state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT allowed_tools FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1",
                        params![task_id],
                    )
                })
                .unwrap()
                .and_then(|row| {
                    row["allowed_tools"]
                        .as_str()
                        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                })
                .unwrap_or_default()
        };
        let tools = builder_tools(&state, &builder_id);
        assert!(tools.contains(&"af.scenario_propose".to_string()));
        assert!(tools.contains(&"af.scenario_apply".to_string()));
        state
            .scenarios
            .ensure_builder_task(&effective.scenario_id)
            .unwrap();
        let tools_after = builder_tools(&state, &builder_id);
        assert!(tools_after.contains(&"af.scenario_propose".to_string()));
        assert!(tools_after.contains(&"af.scenario_apply".to_string()));

        let _ = server.join();
    }
