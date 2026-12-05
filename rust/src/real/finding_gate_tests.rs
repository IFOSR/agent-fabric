    use super::*;
    use crate::scenario::schema::EffectiveScenario;
    use rusqlite::OptionalExtension;
    use std::path::Path;

    fn repo_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .to_path_buf()
    }

    /// The web tools must bill the same DeepSeek account the agents already use:
    /// no second key in config, no env var, just the registered provider.
    #[test]
    fn web_tools_inherit_the_registered_deepseek_provider() {
        let (state, identity) = setup();
        state
            .settings
            .add_provider(
                "deepseek".into(),
                "deepseek".into(),
                Some("https://api.deepseek.com/v1".into()),
                Some("sk-provider".into()),
                None,
                vec![],
            )
            .unwrap();
        state
            .settings
            .add_profile(
                "ds-profile".into(),
                "deepseek".into(),
                "deepseek-flash".into(),
                None,
                None,
            )
            .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET model_profile='ds-profile' WHERE id=?",
                    params![identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();

        let opts = web_options(&state, &identity);
        assert_eq!(opts.deepseek_api_key, "sk-provider");
        // `https://api.deepseek.com/v1` must not become `/v1/v1/tools/search`.
        assert_eq!(opts.deepseek_base_url, "https://api.deepseek.com");
        assert!(opts.api_base().ends_with("api.deepseek.com"));
    }

    #[test]
    fn zero_search_budget_returns_configuration_error_instead_of_panicking() {
        let (mut state, identity) = setup();
        Arc::make_mut(&mut state.config).web.max_results = 0;
        let error = tool_web_search(&state, &identity, &json!({"query":"隆基绿能"})).unwrap_err();
        assert!(error.to_string().contains("web.maxResults"), "{error}");
    }

    #[test]
    fn evidence_offsets_roundtrip_material_reads_and_upgrade_legacy_locators() {
        let (state, identity) = setup();
        let text = "中文标题\r\n单位：元\r\n营业收入 123,456\r\n全国光伏发电利用率95%";
        let eid = add_web_evidence(
            &state,
            &identity.task_id,
            "https://example.com/report",
            text,
        );
        let version: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT material_version_id FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        // Exercise reuse of an evidence row saved by the previous byte-offset API.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE evidence SET locator=? WHERE id=?",
                    params![
                        json!({"type":"text","line":4,"start":text.find("全国").unwrap()})
                            .to_string(),
                        eid
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        let result = tool_material_read(
            &state,
            &identity,
            &json!({"materialVersionId":version,"focus":["全国光伏发电利用率95%"]}),
        )
        .unwrap();
        let evidence = result["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["evidenceId"] == eid)
            .unwrap();
        assert_eq!(evidence["locator"]["offsetUnit"], "unicode_scalar");
        let offset = evidence["locator"]["start"].as_u64().unwrap();
        let length = evidence["locator"]["end"].as_u64().unwrap() - offset;
        let page = tool_material_read(
            &state,
            &identity,
            &json!({"materialVersionId":version,"offset":offset,"maxChars":length}),
        )
        .unwrap();
        assert_eq!(page["text"], evidence["quote"]);
        assert_eq!(page["offsetUnit"], "unicode_scalar");
        assert_eq!(page["nextOffset"], Value::Null);
        assert_eq!(evidence["locator"]["byteStart"], text.find("全国").unwrap());
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT locator FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap(),
            evidence["locator"]
        );
    }

    #[test]
    fn material_focus_pagination_keeps_evidence_on_the_returned_page() {
        let (state, identity) = setup();
        let text = "标题🙂\r\n单位：万元\r\n营业收入 100\r\n其他章节\r\n单位：元\r\n营业收入 200\r\n全国 光伏 发电利用率 95%\r\n单位：元\r\n末页";
        let eid = add_web_evidence(&state, &identity.task_id, "https://example.com/paged", text);
        let version: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT material_version_id FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let read = |args: Value| tool_material_read(&state, &identity, &args).unwrap();
        let seek =
            read(json!({"materialVersionId":version,"focus":["全国光伏发电利用率"],"maxChars":20}));
        assert!(seek["offset"].as_u64().unwrap() > 0);
        assert!(seek["text"].as_str().unwrap().starts_with("全国"));
        assert_eq!(seek["evidence"].as_array().unwrap().len(), 1);
        let second = text[..text.find("单位：元").unwrap()].chars().count();
        let page = read(
            json!({"materialVersionId":version,"offset":second,"maxChars":16,"focus":["单位","营业收入"]}),
        );
        let entries = page["evidence"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        for ev in entries {
            let start = ev["locator"]["start"].as_u64().unwrap() as usize;
            let end = ev["locator"]["end"].as_u64().unwrap() as usize;
            assert!(start >= second && end <= second + 16);
            assert_eq!(
                text.chars()
                    .skip(start)
                    .take(end - start)
                    .collect::<String>(),
                ev["quote"].as_str().unwrap()
            );
            assert!(!ev["quote"].as_str().unwrap().contains("万元"));
        }
        let missing = read(
            json!({"materialVersionId":version,"offset":second,"maxChars":16,"focus":["全国"]}),
        );
        assert!(missing["evidence"].as_array().unwrap().is_empty());
        let repeated = text[..text.rfind("单位：元").unwrap()].chars().count();
        let last = read(
            json!({"materialVersionId":version,"offset":repeated,"maxChars":4,"focus":["单位"]}),
        );
        assert_eq!(last["evidence"][0]["locator"]["start"], repeated);
        assert_ne!(
            last["evidence"][0]["evidenceId"],
            page["evidence"][0]["evidenceId"]
        );
        let again = read(
            json!({"materialVersionId":version,"offset":repeated,"maxChars":4,"focus":["单位", "单 位"]}),
        );
        assert_eq!(last["evidence"], again["evidence"]);
        let beyond = read(json!({"materialVersionId":version,"offset":u64::MAX,"maxChars":120000}));
        assert_eq!(beyond["offset"], text.chars().count());
        assert_eq!(beyond["text"], "");
        assert_eq!(beyond["nextOffset"], Value::Null);
    }

    #[test]
    fn long_line_focus_returns_the_actual_match_with_exact_unicode_location() {
        let (state, identity) = setup();
        let text = format!(
            "{} 营业 收入 100 元 {}",
            "前🙂".repeat(800),
            "尾".repeat(700)
        );
        let eid = add_web_evidence(
            &state,
            &identity.task_id,
            "https://example.com/long-line",
            &text,
        );
        let version: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT material_version_id FROM evidence WHERE id=?",
                    params![eid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        for args in [
            json!({"materialVersionId":version,"offset":0,"maxChars":120000,"focus":["营业收入"]}),
            json!({"materialVersionId":version,"maxChars":80,"focus":["营业收入"]}),
        ] {
            let read = tool_material_read(&state, &identity, &args).unwrap();
            let ev = &read["evidence"][0];
            let quote = ev["quote"].as_str().unwrap();
            assert!(quote.contains("营业 收入 100 元"));
            assert!(quote.chars().count() <= 500);
            let start = ev["locator"]["start"].as_u64().unwrap() as usize;
            let end = ev["locator"]["end"].as_u64().unwrap() as usize;
            assert!(start >= read["offset"].as_u64().unwrap() as usize);
            assert!(
                end <= read["offset"].as_u64().unwrap() as usize
                    + read["text"].as_str().unwrap().chars().count()
            );
            assert_eq!(
                text.chars()
                    .skip(start)
                    .take(end - start)
                    .collect::<String>(),
                quote
            );
            crate::calculation::verify_raw_input(
                &json!({"value":100,"unit":"cny","quote":quote}),
                &text,
            )
            .unwrap();
        }
        let count = || {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT count(*) FROM evidence WHERE task_id=?",
                        params![identity.task_id],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap()
        };
        let before = count();
        assert!(materials::ensure_evidence_ranges(
            &state.db,
            &state.blobs,
            &identity.task_id,
            &version,
            &[(0, 10), (text.chars().count(), 1)]
        )
        .is_err());
        assert_eq!(
            count(),
            before,
            "invalid batch must not partially register evidence"
        );
    }

    #[test]
    fn report_tool_instructions_preserve_full_report_obligations() {
        let escaped = |phrase: &str| {
            phrase
                .chars()
                .map(|c| {
                    if c.is_ascii() {
                        c.to_string()
                    } else {
                        format!("\\u{:04X}", c as u32)
                    }
                })
                .collect::<String>()
        };
        for instructions in [
            include_str!("../../pi-extension/af-extension.ts"),
            include_str!("../../pi-extension/af-extension.cjs"),
        ] {
            for stale in ["无须手写95项assessments", "无需手写95项assessments"] {
                assert!(!instructions.contains(stale) && !instructions.contains(&escaped(stale)));
            }
            let generic = "不在工具描述里写死行业或信贷要求";
            assert!(
                instructions.contains(generic) || instructions.contains(&escaped(generic)),
                "report tool description must stay domain-neutral"
            );
        }
    }

    mod remediation_tests {
        use super::*;
        include!("report_validation_tests.rs");
    }

    fn setup() -> (AppState, ExecIdentity) {
        let data_dir =
            std::env::temp_dir().join(format!("af-gate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&data_dir).unwrap();
        let scenario_dir = legacy_credit_scenario_dir();
        let config_path = data_dir.join("af.yaml");
        std::fs::write(
            &config_path,
            format!(
                "projectId: af-gate\ndataDir: {data}\nscenario:\n  dir: {scenario}\npolicies:\n  roleTools:\n    main: [af.plan, af.delegate, af.review_result, af.report_render, af.finding_commit, af.knowledge_read]\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\npi:\n  mode: real\n  command: /bin/true\n  extensionPath: rust/pi-extension/af-extension.cjs\n",
                data = data_dir.display(),
                scenario = scenario_dir.display()
            ),
        )
        .unwrap();
        let config = crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
        let state = AppState::new(config).unwrap();

        let revision: Option<String> = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT active_revision_id FROM scenario_workspace",
                    [],
                    |row| row.get(0),
                )
                .optional()
            })
            .unwrap()
            .flatten();
        let revision = revision.expect("active revision");
        let mut effective: EffectiveScenario = {
            let raw: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT effective FROM scenario_revisions WHERE id=?",
                        params![revision],
                        |row| row.get(0),
                    )
                })
                .unwrap();
            serde_json::from_str(&raw).unwrap()
        };
        assert!(
            effective.rules.iter().any(|r| r.id == "K-RULE-MET-DEBT"),
            "photovoltaic package rules must be frozen into the revision"
        );
        assert!(
            effective.delivery.sections.iter().any(|s| s.required),
            "the delivery contract must keep required sections"
        );
        assert!(
            effective
                .authority
                .primary_hosts
                .iter()
                .any(|h| h == "sse.com.cn"),
            "the A/B/C policy must be frozen with the task"
        );

        // These existing tests describe the previously frozen research contract.
        // The decision-policy tests install and verify the new contract explicitly.
        effective.delivery.decision_policy = None;
        effective.delivery.completion_target = "research".into();
        // These tests pin the legacy report path; the credit report build
        // contract is exercised by the W3 build tests instead.
        effective.build_report = None;
        let common =
            crate::domain::manifest::load_package(&repo_root().join("packages/common-credit"))
                .unwrap();
        let old = common.delivery.unwrap();
        for section in &mut effective.delivery.sections {
            if let Some(spec) = old.sections.iter().find(|x| x.key == section.key) {
                section.title = spec.title.clone();
                section.required_headings = spec.required_headings.clone();
                section.gap_section = spec.gap_section;
            }
        }
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE scenario_revisions SET effective=? WHERE id=?",
                    params![serde_json::to_string(&effective)?, revision],
                )?;
                Ok(())
            })
            .unwrap();

        let task_id = "task_gate_test".to_string();
        let now = now();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at,kind,scenario_revision_id,contract_flow)
                     VALUES (?,?,?,?, 'ACTIVE', ?,?, 1,0,0,0,0,NULL,'{}',?,?, 'business', ?, 'legacy')",
                    params![
                        task_id,
                        "gate test",
                        "gate test",
                        "user_test",
                        effective.scenario_id,
                        "scn_test",
                        now,
                        now,
                        revision
                    ],
                )?;
                tx.tx.execute(
                    "INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES (?,?,?,?,?,?,?)",
                    params![
                        "ev_gate",
                        task_id,
                        "artv_gate",
                        "{\"line\":12}",
                        "资产总计 1000，负债合计 100，资产负债率10%",
                        "digest",
                        now
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        let identity = ExecIdentity {
            task_id,
            execution_id: "exec_gate".into(),
            role: "main".into(),
            generation: 1,
        };
        (state, identity)
    }

    #[test]
    fn durable_stream_replays_all_blocks_and_history_without_truncation() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE tasks SET effective_config=(SELECT effective FROM scenario_revisions WHERE id=tasks.scenario_revision_id) WHERE id=?", params![identity.task_id])?;
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_trace','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let mut live = LiveMessage::new();
        live.update(0, "thinking", "第一段思考", false);
        live.update(1, "text", "第一段正文", false);
        live.update(2, "thinking", "第二段", false);
        live.update(2, "thinking", "第二段思考", true);
        live.update(3, "text", "第二段正文", false);
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            &live.text("thinking"),
            false,
        )
        .unwrap();
        let snapshot = || {
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap()
        };
        let during = snapshot();
        assert_eq!(during["messages"][0]["content"], "第一段正文第二段正文");
        assert_eq!(during["messages"][0]["thinking"], "第一段思考第二段思考");
        assert_eq!(during["messages"][0]["streamState"], "streaming");
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            &live.text("thinking"),
            true,
        )
        .unwrap();
        // Late frames cannot overwrite completed history.
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            "late",
            "late",
            false,
        )
        .unwrap();
        for i in 0..310 {
            insert_message_with_thinking(
                &state.db,
                &identity.task_id,
                &identity.execution_id,
                "assistant",
                if i % 2 == 0 { "main" } else { "risk-analyst" },
                &format!("record {i}"),
                Some("独立思考"),
            )
            .unwrap();
        }
        let after = snapshot();
        assert_eq!(after["messages"].as_array().unwrap().len(), 311);
        let final_message = after["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == live.id)
            .unwrap();
        for key in [
            "id",
            "content",
            "thinking",
            "createdAt",
            "ordinal",
            "executionId",
        ] {
            assert_eq!(final_message[key], during["messages"][0][key], "{key}");
        }
        assert_eq!(final_message["streamState"], "complete");
        assert!(
            final_message["revision"].as_u64().unwrap()
                > during["messages"][0]["revision"].as_u64().unwrap()
        );
        assert_eq!(after["messages"], snapshot()["messages"]);
        assert!(after["domain"]["knowledge"].as_array().unwrap().len() > 0);
        assert!(
            after["domain"]["roleBindings"]["main"]["knowledge"]
                .as_array()
                .unwrap()
                .len()
                > 0
        );
        assert!(after["audit"].as_array().unwrap().len() > 300);
    }

    fn finding_args(claim_value: f64, metric: &str) -> Value {
        json!({
            "key": "fin-debt",
            "title": "资产负债率",
            "statement": "资产负债率由负债合计与资产总计复算",
            "evidenceRefs": ["ev_gate"],
            "citations": ["K-RULE-MET-DEBT"],
            "claims": [{
                "metric": "financials.balance.total_liabilities",
                "value": 100.0,
                "unit": "cny",
                "entity": "测试主体",
                "period": "2024",
                "scope": "合并",
                "evidenceId": "ev_gate"
            }, {
                "metric": "financials.balance.total_assets",
                "value": 1000.0,
                "unit": "cny",
                "evidenceId": "ev_gate"
            }, {
                "metric": metric,
                "value": claim_value,
                "unit": "ratio",
                "evidenceId": "ev_gate"
            }]
        })
    }

    #[test]
    fn report_named_literals_do_not_whitelist_unrelated_facts() {
        let allowed = json!(["2026-04-29", "隆22转债", "K-MET-FIN-01"]);
        let text = "披露日期 2026-04-29，债券隆22转债，规范 K-MET-FIN-01。";
        assert_eq!(
            render_claim_placeholders(text, &[], &allowed).unwrap(),
            text
        );
        for invalid in [
            "隆22转债余额22亿元",
            "日期2026-04-290",
            "规范K-MET-FIN-010",
            "毛利率29%",
        ] {
            assert!(
                render_claim_placeholders(invalid, &[], &allowed).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn continuation_prompt_is_busy_until_runtime_settles() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_prompt','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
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
        state.real.put(&identity.execution_id, process.clone());
        send_prompt(&state, &identity.execution_id, "继续").unwrap();
        assert_eq!(
            execution_row(&state.db, &identity.execution_id).unwrap()["run_state"],
            "RUNNING"
        );
        send_prompt(&state, &identity.execution_id, "补充约束").unwrap();
        let dispatched: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='execution.running'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            dispatched, 1,
            "a steering message must not start a second turn"
        );
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            json!({"type":"agent_settled"}),
        );
        assert_eq!(
            execution_row(&state.db, &identity.execution_id).unwrap()["run_state"],
            "IDLE"
        );
        let mut child = process.child.lock().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn supervisor_resumes_pending_review_without_accepting_and_respects_human_wait() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_review','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",params![identity.execution_id,identity.task_id,now(),now()])?;
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_review_child',?,'sess_child','financial-analyst','SUBMITTED','IDLE','PRESENT',1,'[]',?,?)",params![identity.task_id,now(),now()])?;
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('result_review_child',?,'exec_review_child',1,1,'需要实质验收','[]','[]','[]','[]','PENDING',?)",params![identity.task_id,now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state,&identity,&json!({"nodes":[{"nodeId":"child","title":"专业分析","assignee":"financial-analyst","deps":[],"standards":[{"id":"STD-CHILD","requirement":"按任务范围交付完整结论、依据与未解决事项"}]}]})).unwrap();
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
        state.real.put(&identity.execution_id, process.clone());
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let event=state.db.read(|c|get_json(c,"SELECT payload FROM audit_events WHERE task_id=? AND type='main.nudged' ORDER BY seq DESC LIMIT 1",params![identity.task_id])).unwrap();
        let run_state =
            execution_row(&state.db, &identity.execution_id).unwrap()["run_state"].clone();
        *process.run_state.lock().unwrap() = "IDLE".into();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let count = || {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                        params![identity.task_id],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap()
        };
        let after_cooldown = count();
        state.db.write(|tx|{
            tx.audit(&identity.task_id,Some(&identity.execution_id),Actor::af(),"message.user",json!({}))?;
            tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,expires_at,created_at) VALUES ('req_review',?,?,'question','PENDING','确认政策','{}',?,?)",params![identity.task_id,identity.execution_id,now(),now()])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let after_human = count();
        let review: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT review_state FROM execution_results WHERE id='result_review_child'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let mut child = process.child.lock().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(run_state, "RUNNING");
        assert!(event.unwrap()["payload"]
            .as_str()
            .unwrap()
            .contains("result_review_child"));
        assert_eq!(
            after_cooldown, 1,
            "review reminders must remain rate limited"
        );
        assert_eq!(
            after_human, 1,
            "pending human decisions block automatic continuation"
        );
        assert_eq!(
            review, "PENDING",
            "supervision never substitutes for substantive review"
        );
    }

    fn live_process(state: &AppState, execution_id: &str) -> Arc<PiProcess> {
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
        state.real.put(execution_id, process.clone());
        process
    }

    fn kill_process(process: Arc<PiProcess>) {
        let mut child = process.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn first_and_followup_messages_run_without_scope_confirmation() {
        let (state, id) = setup();
        assert!(!state.scenario.checkpoints.is_empty(), "exercise the legacy scope declaration");
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,created_at,updated_at) VALUES (?,?,'sess_start','main','ACTIVE','IDLE','PRESENT',?,?)", params![id.execution_id, id.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &id.execution_id);
        for content in ["固德威的主营业务是什么？", "再说明一下其产品。"] {
            let result = crate::runtime::handle_user_message_with_target(&state, &id.task_id, content, None);
            if result.is_err() { kill_process(process.clone()); }
            result.unwrap();
            assert_eq!(execution_row(&state.db, &id.execution_id).unwrap()["run_state"], "RUNNING");
            assert_eq!(state.db.read(|c| Ok(c.query_row("SELECT COUNT(*) FROM human_requests WHERE task_id=?", params![id.task_id], |r| r.get::<_,i64>(0))?)).unwrap(), 0);
        }
        // An existing final-review gate remains blocking; removing the automatic
        // startup gate must not implicitly answer or bypass it.
        *process.run_state.lock().unwrap() = "IDLE".into();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE executions SET run_state='WAITING_USER' WHERE id=?", params![id.execution_id])?;
            tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,options,expires_at,meta,created_at) VALUES ('req_final',?,?,'question','PENDING','交付复核','确认交付内容','[]','9999-12-31','{\"checkpointId\":\"final_review\"}',?)", params![id.task_id,id.execution_id,now()])?;
            Ok(())
        }).unwrap();
        let result = crate::runtime::handle_user_message_with_target(&state, &id.task_id, "补充一句话", None);
        kill_process(process);
        result.unwrap();
        assert_eq!(execution_row(&state.db, &id.execution_id).unwrap()["run_state"], "WAITING_USER");
    }

    fn audit_event(state: &AppState, identity: &ExecIdentity, kind: &str, payload: Value) {
        state
            .db
            .write(|tx| {
                tx.audit(
                    &identity.task_id,
                    Some(&identity.execution_id),
                    Actor::af(),
                    kind,
                    payload,
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn truncation_stage_explains_real_request_budget_and_counts_do_not_pause() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_supervision','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(
            &state,
            &identity,
            &json!({"nodes":[{"nodeId":"report","title":"报告渲染","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：报告渲染步骤不属专业分析"}]}),
        )
        .unwrap();
        let snap = || {
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap()
        };
        for output in [69, 16] {
            audit_event(&state, &identity, "message.assistant", json!({}));
            audit_event(
                &state,
                &identity,
                "execution.truncated",
                json!({
                    "outputTokens": output,
                    "configuredMaxTokens": 8192,
                    "sentMaxTokens": output,
                    "inputEstimate": 123835,
                    "contextWindow": 128000,
                    "classification": "request_budget_squeezed",
                    "reason": "请求前输出预算被压缩",
                }),
            );
            let current = snap();
            assert_eq!(current["executions"][0]["stage"], "MAIN_INTERRUPTED");
            let error = current["executions"][0]["error"].as_str().unwrap();
            assert!(error.contains(&format!("{output} token")), "{error}");
            assert!(
                error.contains("压缩上下文"),
                "squeezed requests must name the budget fix: {error}"
            );
        }
        // Two truncations in one request window no longer pause the task.
        let paused: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.supervision_paused'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            paused, 0,
            "cumulative truncation count must not stop the task"
        );
    }

    #[test]
    fn recovery_does_not_revive_a_superseded_specialist() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            for (id, predecessor) in [("old_child", None), ("new_child", Some("old_child"))] {
                tx.tx.execute("INSERT INTO executions
                    (id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,
                     allowed_tools,predecessor_execution_id,created_at,updated_at)
                    VALUES (?,?,'sess_child','industry-analyst','industry','UNKNOWN','IDLE','RELEASED',1,'[]',?,?,?)",
                    params![id, identity.task_id, predecessor, now(), now()])?;
            }
            Ok(())
        }).unwrap();
        let old = execution_row(&state.db, "old_child").unwrap();
        let current = execution_row(&state.db, "new_child").unwrap();
        assert!(!recovery_execution_is_current(&state, &identity.task_id, &old).unwrap());
        assert!(recovery_execution_is_current(&state, &identity.task_id, &current).unwrap());
        nudge_main_if_stuck(&state, &identity.task_id, "old_child");
        let count: i64 = state.db.read(|c| c.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=?", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(count, 0, "historical executions must not ask the user for recovery");
    }

    #[test]
    fn invalid_frozen_configuration_cannot_fall_back_or_create_a_respawn() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?",
                params![r#"{"buildReport":true}"#, identity.task_id])?;
            Ok(())
        }).unwrap();
        let error = state.scenarios.for_task(&identity.task_id).err().unwrap();
        assert_eq!(error.code, "FROZEN_CONFIG_INCOMPATIBLE");
        assert!(respawn_child(&state, &identity.task_id, "missing_child", "resume", "test").is_err());
        let count: i64 = state.db.read(|c| c.query_row(
            "SELECT COUNT(*) FROM executions WHERE task_id=?", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(count, 0, "configuration preflight must precede execution creation");
    }

    #[test]
    fn recovery_configuration_fault_is_one_task_handoff() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE tasks SET effective_config=? WHERE id=?",
                params![r#"{"buildReport":true}"#, identity.task_id])?;
            for (id, role) in [(identity.execution_id.as_str(), "main"), ("child_fault", "industry-analyst")] {
                tx.tx.execute("INSERT INTO executions
                    (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                    VALUES (?,?,'sess_fault',?,'ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id, identity.task_id, role, now(), now()])?;
            }
            Ok(())
        }).unwrap();
        supervise_idle_mains(&state);
        supervise_idle_mains(&state);
        let requests=state.db.read(|c| get_all_json(c,
            "SELECT execution_id FROM human_requests WHERE task_id=?", params![identity.task_id])).unwrap();
        assert_eq!(requests.len(),1);
        assert_eq!(requests[0]["execution_id"],identity.execution_id);
    }

    #[test]
    fn no_progress_recovery_creates_one_answerable_handoff() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_block','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(
            &state,
            &identity,
            &json!({"nodes":[{"nodeId":"report","title":"报告渲染","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：报告渲染步骤不属专业分析"}]}),
        )
        .unwrap();
        let process = live_process(&state, &identity.execution_id);
        let snap = || {
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap()
        };
        // Consecutive attempts without a new finding/result/draft.
        for _ in 0..state.config.recovery.max_stalled_attempts {
            audit_event(&state, &identity, "main.nudged", json!({}));
        }
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let current = snap();
        assert_eq!(current["executions"][0]["stage"], "WAITING_USER");
        let request = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM human_requests WHERE task_id=? AND status='PENDING'",
                    params![identity.task_id],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(request["title"], "任务恢复需要处理");
        assert!(request["body"].as_str().unwrap().contains("已保留"));
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT count(*) FROM human_requests WHERE task_id=?",
                    params![identity.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            count, 1,
            "supervisor must not duplicate an unanswered handoff"
        );
        let blocked = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE task_id=? AND type='recovery.blocked' ORDER BY seq DESC LIMIT 1", params![identity.task_id])).unwrap().unwrap();
        let payload: Value = serde_json::from_str(blocked["payload"].as_str().unwrap()).unwrap();
        assert_eq!(payload["strategies"].as_array().map(Vec::len), Some(3));
        assert_eq!(payload["preserved"]["acceptedResults"], 0);
        // The bounded-attempt history remains intact after handoff.
        assert_eq!(
            state
                .db
                .read(|c| c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                    params![identity.task_id],
                    |r| r.get::<_, i64>(0)
                ))
                .unwrap(),
            i64::from(state.config.recovery.max_stalled_attempts)
        );
        kill_process(process);
    }

    #[test]
    fn idle_main_is_woken_to_dispatch_ready_specialists_only() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_dispatch','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state, &identity, &json!({"nodes":[{"nodeId":"industry","title":"行业分析","assignee":"industry-analyst","deps":[],"standards":[{"id":"STD-INDUSTRY","requirement":"交付行业指标、判断依据与来源"}]}]})).unwrap();
        let process = live_process(&state, &identity.execution_id);
        // An unmet dependency must not wake main to do specialist work itself.
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET deps='[\"upstream\"]' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let count = || state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'", params![identity.task_id], |r| r.get::<_, i64>(0))).unwrap();
        assert_eq!(count(), 0);
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET deps='[]' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(count(), 1, "ready specialist work needs dispatch by main");
        let payload: String = state.db.read(|c| c.query_row("SELECT payload FROM audit_events WHERE task_id=? AND type='main.nudged'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert!(payload.contains("industry"));
        kill_process(process);
    }

    #[test]
    fn accepted_intermediate_results_do_not_wake_main_waiting_for_specialists() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_wait','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('result_intermediate',?,?,1,1,'已通过的独立模块','[]','[]','[]','[]','ACCEPTED',?)", params![identity.task_id, identity.execution_id, now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state, &identity, &json!({"nodes":[{"nodeId":"financial","title":"财务分析","assignee":"financial-analyst","deps":[],"standards":[{"id":"STD-FIN","requirement":"复算财务指标并提交依据"}]}]})).unwrap();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET status='RUNNING', execution_id='exec_fin_wait' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &identity.execution_id);
        let count = || state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type IN ('main.nudged','recovery.compaction_requested')", params![identity.task_id], |r| r.get::<_, i64>(0))).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(count(), 0, "waiting on a specialist must not consume recovery attempts");
        state.db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET status='DONE' WHERE task_id=?", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        assert_eq!(count(), 1, "completed specialist work must wake main to aggregate");
        kill_process(process);
    }

    #[test]
    fn stalled_child_recovers_while_main_waits_on_it() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(&state, &identity, &json!({"nodes":[{"nodeId":"industry","title":"行业分析","assignee":"industry-analyst","deps":[],"standards":[{"id":"STD-INDUSTRY","requirement":"交付行业指标、判断依据与来源"}]}]})).unwrap();
        let (contract, digest): (String, String) = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id, standard_digest FROM task_specs WHERE task_id=? AND node_id='industry' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![identity.task_id, identity.task_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .unwrap();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,task_spec_digest,delivery_mode,created_at,updated_at) VALUES ('exec_child_stalled',?,'sess_child','industry','industry-analyst','ACTIVE','IDLE','PRESENT',1,'[]',?,?, 'DELEGATED',?,?)", params![identity.task_id, contract, digest, now(), now()])?;
            tx.tx.execute("UPDATE plan_nodes SET execution_id='exec_child_stalled', status='RUNNING' WHERE task_id=? AND node_id='industry'", params![identity.task_id])?;
            Ok(())
        }).unwrap();
        let child = live_process(&state, "exec_child_stalled");
        // The old supervision returned early whenever a child was open, which is
        // exactly the waiting loop this test pins down.
        supervise_idle_mains(&state);
        let child_events: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND execution_id='exec_child_stalled' AND type='recovery.continued'", params![identity.task_id], |r| r.get(0))).unwrap();
        let main_events: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND execution_id=? AND type='main.nudged'", params![identity.task_id, identity.execution_id], |r| r.get(0))).unwrap();
        let payload: String = state.db.read(|c| c.query_row("SELECT payload FROM audit_events WHERE task_id=? AND type='recovery.continued'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            child_events, 1,
            "the stalled child must be recovered on its own"
        );
        assert_eq!(
            main_events, 0,
            "main has no ready work while the child runs"
        );
        assert!(
            payload.contains("industry"),
            "checkpoint must carry the node: {payload}"
        );
        assert_eq!(
            execution_row(&state.db, "exec_child_stalled").unwrap()["run_state"],
            "RUNNING"
        );
        let main = live_process(&state, &identity.execution_id);
        state.db.write(|tx| {
            tx.audit(&identity.task_id,Some("exec_child_stalled"),Actor::agent("exec_child_stalled","industry-analyst"),"coordination.requested",
                json!({"requestId":"coord_test","executionId":"exec_child_stalled","question":"请先退回旧结果以便复核"}))?;
            Ok(())
        }).unwrap();
        assert_eq!(pending_current_coordination(&state,&identity.task_id).unwrap().len(),1);
        nudge_main_if_stuck(&state,&identity.task_id,&identity.execution_id);
        let nudges: i64=state.db.read(|c|c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",params![identity.task_id],|r|r.get(0))).unwrap();
        assert_eq!(nudges,1,"pending coordination must wake main even with active children");
        state.db.write(|tx| {
            tx.audit(&identity.task_id,Some(&identity.execution_id),Actor::agent(&identity.execution_id,"main"),"coordination.answered",json!({"requestId":"coord_test","note":"已退回"}))?;
            Ok(())
        }).unwrap();
        assert!(pending_current_coordination(&state,&identity.task_id).unwrap().is_empty());
        kill_process(main);
        kill_process(child);
    }

    #[test]
    fn squeezed_budget_requests_compaction_instead_of_a_tiny_request() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_budget','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        tool_plan(
            &state,
            &identity,
            &json!({"nodes":[{"nodeId":"report","title":"报告渲染","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：报告渲染步骤不属专业分析"}]}),
        )
        .unwrap();
        let process = live_process(&state, &identity.execution_id);
        record_request_observation(
            &state,
            &identity,
            &json!({
                "requestSeq": 7,
                "contextWindow": 128000,
                "configuredMaxTokens": 8192,
                "targetOutputTokens": 8192,
                "sentMaxTokens": 69,
                "inputEstimate": 123835,
                "safetyMargin": 4096,
                "clamped": true,
                "reason": "输出预算被压缩到 69 token",
            }),
        )
        .unwrap();
        audit_event(&state, &identity, "message.assistant", json!({}));
        audit_event(
            &state,
            &identity,
            "execution.truncated",
            json!({
                "outputTokens": 69,
                "sentMaxTokens": 69,
                "configuredMaxTokens": 8192,
                "classification": "request_budget_squeezed",
            }),
        );
        nudge_main_if_stuck(&state, &identity.task_id, &identity.execution_id);
        let requested: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='recovery.compaction_requested'", params![identity.task_id], |r| r.get(0))).unwrap();
        let nudged: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='main.nudged'",
                    params![identity.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            requested, 1,
            "AF must free context before sending another prompt"
        );
        assert_eq!(
            nudged, 0,
            "a squeezed budget must never be followed by another prompt"
        );
        let request: Value = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM request_observations WHERE execution_id=?",
                    params![identity.execution_id],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(request["sent_max_tokens"], 69);
        assert_eq!(request["clamped"], 1);
        kill_process(process);
    }

    #[test]
    fn failed_compaction_keeps_last_valid_checkpoint_and_records_reason() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_ckpt','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let checkpoint = compaction_summary(
            &state,
            &identity,
            &json!({"reason": "threshold", "tokensBefore": 123835}),
        )
        .unwrap();
        assert!(checkpoint["summary"]
            .as_str()
            .unwrap()
            .contains("任务检查点"));
        assert!(checkpoint["summary"]
            .as_str()
            .unwrap()
            .contains("af_context_read"));
        let versions: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM execution_checkpoints WHERE execution_id=?",
                    params![identity.execution_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        record_compaction_event(
            &state,
            &identity,
            "failed",
            &json!({"reason": "overflow", "willRetry": false, "errorMessage": "Summarization hit output token limit", "aborted": false}),
        )
        .unwrap();
        let after: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM execution_checkpoints WHERE execution_id=?",
                    params![identity.execution_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let failed = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE task_id=? AND type='compaction.failed' ORDER BY seq DESC LIMIT 1", params![identity.task_id])).unwrap().unwrap();
        let payload: Value = serde_json::from_str(failed["payload"].as_str().unwrap()).unwrap();
        assert_eq!(
            after, versions,
            "a failed summary must not replace the valid checkpoint"
        );
        assert_eq!(
            payload["errorMessage"],
            "Summarization hit output token limit"
        );
        assert_eq!(payload["reason"], "overflow");
    }

    #[test]
    fn truncation_event_keeps_original_and_effective_request_budget() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_obs','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &identity.execution_id);
        record_request_observation(
            &state,
            &identity,
            &json!({
                "requestSeq": 1,
                "contextWindow": 128000,
                "configuredMaxTokens": 8192,
                "targetOutputTokens": 8192,
                "sentMaxTokens": 69,
                "inputEstimate": 123835,
                "safetyMargin": 4096,
                "clamped": true,
            }),
        )
        .unwrap();
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "thinking", "thinking": "思考已保存"}],
                    "stopReason": "length",
                    "rawStopReason": "incomplete.max_output_tokens",
                    "usage": {"input": 2781, "output": 69, "cacheRead": 121472, "totalTokens": 124322},
                    "timestamp": 1,
                }
            }),
        );
        let truncated = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE task_id=? AND type='execution.truncated' ORDER BY seq DESC LIMIT 1", params![identity.task_id])).unwrap().unwrap();
        let payload: Value = serde_json::from_str(truncated["payload"].as_str().unwrap()).unwrap();
        assert_eq!(payload["classification"], "request_budget_squeezed");
        assert_eq!(payload["sentMaxTokens"], 69);
        assert_eq!(payload["configuredMaxTokens"], 8192);
        assert_eq!(payload["inputEstimate"], 123835);
        assert!(payload["reason"].as_str().unwrap().contains("69 token"));
        let checkpoints: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM execution_checkpoints WHERE execution_id=?",
                    params![identity.execution_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(checkpoints, 1, "the truncation boundary must be durable");
        kill_process(process);

        // Without an observation for this exact request (restart race), the
        // classification falls back to the configured profile limit instead of 0.
        let fallback_exec = "exec_obs_fallback";
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_obs2','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![fallback_exec, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process2 = live_process(&state, fallback_exec);
        on_record(
            &state,
            &identity.task_id,
            fallback_exec,
            &process2,
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "thinking", "thinking": "x"}],
                    "stopReason": "length",
                    "usage": {"input": 5000, "output": 8192, "cacheRead": 0},
                    "timestamp": 2,
                }
            }),
        );
        let fallback = state.db.read(|c| get_json(c, "SELECT payload FROM audit_events WHERE execution_id=? AND type='execution.truncated' ORDER BY seq DESC LIMIT 1", params![fallback_exec])).unwrap().unwrap();
        let fallback_payload: Value =
            serde_json::from_str(fallback["payload"].as_str().unwrap()).unwrap();
        assert_eq!(fallback_payload["configuredMaxTokens"], 8192);
        assert_eq!(
            fallback_payload["classification"],
            "output_budget_exhausted"
        );
        kill_process(process2);
    }

    #[test]
    fn restart_converges_live_executions_to_idle_and_audits_it() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_restart','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let config = (*state.config).clone();
        let restarted = AppState::new(config).unwrap();
        let row = execution_row(&restarted.db, &identity.execution_id).unwrap();
        assert_eq!(row["run_state"], "IDLE", "no Pi process survives a restart");
        assert_eq!(row["status"], "ACTIVE", "recovery, not silence");
        let event: i64 = restarted
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE type='execution.runtime_lost'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(event, 1);
    }

    #[test]
    fn compaction_runtime_fallback_does_not_duplicate_extension_events() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_dup','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let process = live_process(&state, &identity.execution_id);
        let record = json!({
            "type": "compaction_end",
            "reason": "threshold",
            "willRetry": false,
            "result": {"tokensBefore": 105000, "estimatedTokensAfter": 32000},
        });
        // In production the extension terminal event often arrives before the
        // runtime compaction_end record. That ordering must not duplicate it.
        record_compaction_event(&state, &identity, "begin", &json!({"reason": "threshold", "willRetry": false, "tokensBefore": 105000, "fromExtension": true})).unwrap();
        record_compaction_event(&state, &identity, "complete", &json!({"reason": "threshold", "willRetry": false, "tokensBefore": 105000, "estimatedTokensAfter": 32000, "fromExtension": true})).unwrap();
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            record.clone(),
        );
        let completed: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='compaction.completed'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(
            completed, 1,
            "extension-managed compaction must not be duplicated"
        );
        // A begin without a terminal extension event means the HTTP lifecycle
        // report was lost; runtime end must close it with a fallback event.
        record_compaction_event(&state, &identity, "begin", &json!({"reason": "threshold", "willRetry": false, "tokensBefore": 105000, "fromExtension": true})).unwrap();
        on_record(
            &state,
            &identity.task_id,
            &identity.execution_id,
            &process,
            record,
        );
        let fallback: i64 = state.db.read(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='compaction.completed' AND json_extract(payload,'$.source')='runtime_fallback'", params![identity.task_id], |r| r.get(0))).unwrap();
        assert_eq!(fallback, 1);
        kill_process(process);
    }

    #[test]
    fn compaction_preserves_agent_run_state_and_idle_prompt_starts_a_turn() {
        use std::io::Read;
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_compaction_state','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        // Capture the actual RPC command, rather than only asserting DB state.
        let mut child = Command::new("head").args(["-n", "1"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut output = child.stdout.take().unwrap();
        let process = Arc::new(PiProcess {
            stdin: Arc::new(Mutex::new(child.stdin.take().unwrap())),
            child: Arc::new(Mutex::new(child)),
            run_state: Arc::new(Mutex::new("IDLE".into())),
            current_message: Arc::new(Mutex::new(None)),
        });
        state.real.put(&identity.execution_id, process.clone());
        // Success and failure both preserve the state of the enclosing run.
        for initial in ["RUNNING", "IDLE"] {
            for end in [json!({"type":"compaction_end","result":{"tokensBefore":42}}),
                        json!({"type":"compaction_end","errorMessage":"Nothing to compact (session too small)"})] {
                *process.run_state.lock().unwrap() = initial.into();
                on_record(&state, &identity.task_id, &identity.execution_id, &process,
                    json!({"type":"compaction_start","reason":"manual"}));
                assert_eq!(process.run_state.lock().unwrap().as_str(), initial);
                on_record(&state, &identity.task_id, &identity.execution_id, &process, end);
                assert_eq!(process.run_state.lock().unwrap().as_str(), initial);
            }
        }
        send_prompt(&state, &identity.execution_id, "review the submitted specialist result").unwrap();
        process.child.lock().unwrap().wait().unwrap();
        let mut line = String::new();
        output.read_to_string(&mut line).unwrap();
        let command: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(command["type"], "prompt", "idle compaction must not strand messages in steer");
        assert_eq!(execution_row(&state.db, &identity.execution_id).unwrap()["run_state"], "RUNNING");
    }

    #[test]
    fn derived_compaction_reserve_keeps_the_target_output_budget() {
        let (state, _identity) = setup();
        let reserve = i64::from(state.settings.compaction_reserve_tokens(128_000, 8_192));
        let threshold = 128_000 - reserve;
        // Same clamp the runtime applies: max(4096, 15% of input).
        let margin = 4096i64.max((threshold as f64 * 0.15).ceil() as i64);
        let room = 128_000 - threshold - margin;
        assert!(
            room >= 8_192,
            "reserve={reserve} threshold={threshold} room={room}"
        );
        assert!(
            reserve >= 23_000 && reserve <= 30_000,
            "reserve must be derived, not guessed: {reserve}"
        );
        let settings = state.settings.pi_settings_config();
        assert_eq!(settings["compaction"]["enabled"], true);
        let profile = state.settings.profiles()[0].clone();
        let key = format!(
            "{}/{}",
            profile["provider"].as_str().unwrap(),
            profile["name"].as_str().unwrap()
        );
        let override_reserve = &settings["compaction"]["modelOverrides"][key]["reserveTokens"];
        let expected = i64::from(state.settings.compaction_reserve_tokens(
            profile["contextWindow"].as_u64().unwrap() as u32,
            state.settings.target_output_tokens(Some(&profile)),
        ));
        assert_eq!(override_reserve.as_i64().unwrap(), expected);
        // A 32k/64k maxTokens model must still cap routine compaction reserve
        // target at 16,384 so a 128k window does not thrash at ~81k.
        let large_profile = json!({"provider":"deepseek","name":"deepseek-flash","contextWindow":128000,"maxTokens":32768});
        let target = state.settings.target_output_tokens(Some(&large_profile));
        assert_eq!(target, 16_384);
        let large_reserve = state.settings.compaction_reserve_tokens(128_000, target);
        assert!(
            large_reserve <= 33_000 && 128_000 - large_reserve >= 95_000,
            "128k/32k model should compact around 96k, not 81k: reserve={large_reserve}"
        );
        assert_eq!(settings["compaction"]["keepRecentTokens"], 4_000);
    }

    #[test]
    fn specialist_system_prompt_deduplicates_overlays_and_stays_under_budget() {
        let (state, identity) = setup();
        // Inject repeated scenario decision overlays across multiple knowledge
        // entries + large reference docs to mirror real bank-credit-research tasks.
        let mut effective = (*state.scenarios.for_task(&identity.task_id).unwrap().unwrap()).clone();
        let repeated_overlay = "## 本场景采用的口径\n\n**评分分段存在未定义端点、单位歧义、负基值和事件累计规则缺口。**\n\n问：等于分界值划归哪档？答：相等的都划到低等。\n\n以上口径用于解释下列资料中的对应分歧，不改变原件的来源等级、审批权限或其他条件。\n\n---\n\n";
        for k in &mut effective.knowledge {
            if matches!(k.kind.as_str(), "rule" | "policy") {
                k.text = format!("{repeated_overlay}{}", k.text);
            }
        }
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET effective_config=? WHERE id=?",
                    params![serde_json::to_string(&effective)?, identity.task_id],
                )?;
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_fin_budget',?,'sess_fin_budget','financial','financial-analyst','ACTIVE','RUNNING','PRESENT',1,'[\"af.context_read\",\"af.material_read\",\"af.calculate\",\"af.submit_result\"]',?,?)",
                    params![identity.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        let prompt = build_system_prompt(&state, &identity.task_id, "exec_fin_budget").unwrap();
        assert_eq!(
            prompt.matches("相等的都划到低等").count(),
            1,
            "decision overlay must be deduplicated once instead of repeated per knowledge item"
        );
        assert!(
            !prompt.contains("## 分工选择（服务端校验）"),
            "specialist prompt must not carry main-only delegation rules"
        );
        assert!(
            !prompt.contains("af_review_result(previewOnly=true)"),
            "specialist prompt must not carry main-only review instructions"
        );
        assert!(
            !prompt.contains("【局部修订】"),
            "fresh execution must not carry rework instructions"
        );
        assert!(
            prompt.chars().count() < 12_000,
            "specialist system prompt must stay compact (<12k chars), got {}",
            prompt.chars().count()
        );
    }

    #[test]
    fn checkpoint_fits_high_volume_own_findings_and_recent_materials() {
        let (state, identity) = setup();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_fin_90',?,'sess_fin_90','financial','financial-analyst','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)",
                    params![identity.task_id, now(), now()],
                )?;
                // Seed 65 confirmed findings on this execution.
                for i in 0..65 {
                    let claims = json!([{"metric": format!("fin.metric_{i}"), "value": i as f64 + 0.5, "period": "2025", "scope": "合并"}]).to_string();
                    tx.tx.execute(
                        "INSERT INTO findings (id,task_id,execution_id,key,title,statement,state,evidence_refs,citations,verdicts,claims,created_at)
                         VALUES (?,?,'exec_fin_90',?,?,'statement','CONFIRMED','[]','[]','[]',?,?)",
                        params![format!("find_bulk_{i:02}"), identity.task_id, format!("fin2025_k{i:02}"), format!("指标{i}"), claims, now()],
                    )?;
                }
                // Seed a historical REWORK result from another node (must be filtered out for specialist).
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_ops_old',?,'sess_ops_old','operations','operations-analyst','REWORK','IDLE','PRESENT',1,'[]',?,?)",
                    params![identity.task_id, now(), now()],
                )?;
                tx.tx.execute(
                    "INSERT INTO execution_results (id,task_id,execution_id,plan_node_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('res_ops_rework_noise',?,'exec_ops_old','operations',1,1,'其他节点的历史返工噪音摘要','[]','[]','[]','[]','REWORK',?)",
                    params![identity.task_id, now()],
                )?;
                Ok(())
            })
            .unwrap();
        let snap = checkpoint_snapshot(&state, &identity.task_id, "exec_fin_90").unwrap();
        let summary = render_checkpoint(&snap, 8_000);
        assert!(
            !summary.contains("res_ops_rework_noise"),
            "specialist checkpoint should drop other nodes' REWORK noise"
        );
        let kept_count = (0..65)
            .filter(|i| summary.contains(&format!("find_bulk_{i:02}")))
            .count();
        assert!(
            kept_count >= 55,
            "compact checkpoint should retain almost all 65 own findings without forcing context_read paging; kept={kept_count}"
        );
        assert!(summary.chars().count() <= 8_000);
    }

    #[test]
    fn delegation_brief_factors_out_repeated_standard_boilerplate() {
        let boilerplate = "逐项核实并在指定章节呈现；分析变化原因、信用影响及管理动作。缺口必须具体到原值、口径或授权条件，不以零、默认满分或样例数字替代。";
        let standards = (0..25)
            .map(|i| crate::task_contract::TaskStandard {
                id: format!("OB-FIN-{i:02}"),
                requirement: format!("指标 {i}"),
                detail: format!("方法：K-CALC-{i:02}。{boilerplate}"),
                required: true,
                source: "frozen".into(),
                metrics: vec![format!("fin.m{i}")],
                min_periods: 3,
                knowledge_refs: vec![],
            })
            .collect();
        let spec = crate::task_contract::TaskSpec {
            node_id: "financial".into(),
            module_id: Some("financial".into()),
            assignee: "financial-analyst".into(),
            mode: "delegate".into(),
            scope: "财务分析".into(),
            basis: json!({"decisionReason": "专职"}),
            inputs: json!({}),
            expected_output: "财务章节".into(),
            standards,
            standard_digest: "dg".into(),
            contract_id: "c1".into(),
            requirement_version: 1,
            domain_revision_id: "rev_1".into(),
        };
        let brief = crate::task_contract::delegation_brief(&spec);
        assert_eq!(
            brief.matches("不以零、默认满分或样例数字替代").count(),
            1,
            "repeated boilerplate must be factored out once"
        );
        assert!(brief.contains("K-CALC-00") && brief.contains("K-CALC-24"));
    }

    #[test]
    fn checkpoint_preserves_own_recent_evidence_and_drops_stale_results() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,'t_ckpt_ev','sess_ckpt','n-ops','operations-analyst','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, now(), now()]).ok();
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_ops_ev',?,'sess_ops','n-ops','operations-analyst','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.task_id, now(), now()])?;
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES ('exec_other_ev',?,'sess_other','n-fin','financial-analyst','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.task_id, now(), now()])?;
            // Seed a stale result and an accepted result.
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,plan_node_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('res_stale_ckpt',?,'exec_other_ev','n-fin',1,1,'作废历史摘要不应占用检查点空间','[]','[]','[]','[]','STALE',?)", params![identity.task_id, now()])?;
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,plan_node_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('res_active_ckpt',?,'exec_other_ev','n-fin',2,1,'有效已验收财务摘要','[]','[]','[]','[]','ACCEPTED',?)", params![identity.task_id, now()])?;
            // Seed A-grade evidence fetched by exec_ops_ev vs another execution exec_other_ev.
            tx.tx.execute("INSERT INTO artifacts (id,task_id,kind,name,created_at) VALUES ('art_pdf_ckpt',?,'web_source','1225238488.PDF',?)", params![identity.task_id, now()])?;
            tx.tx.execute("INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,meta,created_at) VALUES ('artv_pdf_ckpt','art_pdf_ckpt',?,1,'web_source','1225238488.PDF','dg','text/plain',100,'{}',?)", params![identity.task_id, now()])?;
            tx.tx.execute("INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,authority,created_at) VALUES ('ev_own_util',?,'artv_pdf_ckpt','{\"line\":1988}','2025 年逆变器的产能利用率为 88.95%，储能电池产能利用率为 65.99%。','d1','A',?)", params![identity.task_id, now()])?;
            tx.tx.execute("INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,authority,created_at) VALUES ('ev_other_secret',?,'artv_pdf_ckpt','{\"line\":100}','其他执行抓取的不应混入当前执行摘要','d2','A',?)", params![identity.task_id, now()])?;
            tx.tx.execute("INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,created_at,completed_at) VALUES ('tc_own_fetch',?,'exec_ops_ev','af.web_fetch','{}','COMPLETED',?,?,?)", params![identity.task_id, json!({"evidence":[{"evidenceId":"ev_own_util"}]}).to_string(), now(), now()])?;
            tx.tx.execute("INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,created_at,completed_at) VALUES ('tc_other_fetch',?,'exec_other_ev','af.web_fetch','{}','COMPLETED',?,?,?)", params![identity.task_id, json!({"evidence":[{"evidenceId":"ev_other_secret"}]}).to_string(), now(), now()])?;
            Ok(())
        }).unwrap();
        let snap = checkpoint_snapshot(&state, &identity.task_id, "exec_ops_ev").unwrap();
        let summary = render_checkpoint(&snap, 8_000);
        assert!(summary.contains("ev_own_util"), "own fetched evidence missing: {summary}");
        assert!(summary.contains("88.95%"), "own fetched quote missing: {summary}");
        assert!(!summary.contains("ev_other_secret"), "must not leak another execution's evidence");
        assert!(!summary.contains("res_stale_ckpt"), "stale results must not bloat checkpoint");
        assert!(summary.contains("res_active_ckpt"), "active result should remain visible");
        assert!(summary.chars().count() <= 8_000);
    }

    #[test]
    fn stopped_stream_keeps_visible_tokens_and_refuses_late_frames() {
        let (state, identity) = setup();
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_stop','main','ACTIVE','RUNNING','PRESENT',1,'[]',?,?)", params![identity.execution_id, identity.task_id, now(), now()])?;
            Ok(())
        }).unwrap();
        let mut live = LiveMessage::new();
        live.update(0, "text", "停止前已经可见的正文", false);
        live.update(1, "thinking", "停止前的思考", false);
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            &live.text("thinking"),
            false,
        )
        .unwrap();
        stop_task(&state, &identity.task_id);
        live.update(0, "text", "迟到内容", false);
        assert!(persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &live,
            &live.text("text"),
            "",
            false
        )
        .unwrap()
        .is_none());
        let snap =
            crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                .unwrap();
        assert_eq!(snap["messages"][0]["content"], "停止前已经可见的正文");
        assert_eq!(snap["messages"][0]["thinking"], "停止前的思考");
        assert_eq!(snap["messages"][0]["streamState"], "interrupted");
        let mut orphan = LiveMessage::new();
        orphan.update(0, "text", "重启前已经保存", false);
        persist_live_message(
            &state.db,
            &identity.task_id,
            &identity.execution_id,
            &orphan,
            &orphan.text("text"),
            "",
            false,
        )
        .unwrap();
        let config = (*state.config).clone();
        drop(state);
        let recovered = AppState::new(config).unwrap();
        let snap =
            crate::snapshot::build_snapshot(&recovered.db, &identity.task_id, "user_test", vec![])
                .unwrap();
        let restored = snap["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == orphan.id)
            .unwrap();
        assert_eq!(restored["content"], "重启前已经保存");
        assert_eq!(restored["streamState"], "interrupted");
        assert_eq!(restored["revision"], orphan.revision + 1);
    }

    #[tokio::test]
    async fn generated_industries_assemble_read_evaluate_and_audit_without_industry_code() {
        for package in ["food-cold-chain", "construction-acceptance"] {
            let data =
                std::env::temp_dir().join(format!("af-industry-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&data).unwrap();
            let config_path = data.join("af.yaml");
            std::fs::write(&config_path, format!("projectId: af-industry\ndataDir: {}\nscenario:\n  dir: {}\npolicies:\n  roleTools:\n    main: [af.plan, af.delegate, af.review_result, af.report_render, af.knowledge_read]\n    domain-reviewer: [af.context_read, af.material_list, af.material_read, af.knowledge_read, af.finding_commit, af.submit_result]\npi:\n  mode: real\n  command: /bin/true\n", data.display(), repo_root().join("scenarios").join(package).display())).unwrap();
            let config =
                crate::config::load_config(Some(config_path.to_str().unwrap()), None).unwrap();
            let state = AppState::new(config).unwrap();
            let effective = state
                .scenarios
                .current_effective()
                .unwrap()
                .expect("assembled revision");
            assert_eq!(effective.domain_packages[0].id, package);
            assert!(effective.roles["domain-reviewer"]
                .tools
                .contains(&"af.knowledge_read".to_string()));
            assert!(!effective.roles["domain-reviewer"]
                .tools
                .contains(&"af.delegate".to_string()));
            assert!(effective.delivery.sections.iter().any(|s| s.required));
            let identity = ExecIdentity {
                task_id: "task_industry".into(),
                execution_id: "exec_industry".into(),
                role: "domain-reviewer".into(),
                generation: 1,
            };
            state.db.write(|tx| {
                tx.tx.execute("INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at,scenario_revision_id,effective_config,delivery_flow,delivery_flow_source) VALUES (?,?,'test','user_test','ACTIVE',?,'scn_industry',?,?,?,?,'legacy','explicit_no_build')", params![identity.task_id, package, effective.scenario_id, now(), now(), effective.revision_id, serde_json::to_string(&*effective)?])?;
                tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_industry',?,'ACTIVE','RUNNING','PRESENT',1,?,?,?)", params![identity.execution_id, identity.task_id, identity.role, serde_json::to_string(&effective.roles["domain-reviewer"].tools)?, now(), now()])?;
                Ok(())
            }).unwrap();
            let knowledge = &effective.knowledge[0];
            let read = handle_tool(
                &state,
                identity.clone(),
                "af.knowledge_read",
                json!({"id": knowledge.id}),
                "read",
            )
            .await
            .unwrap();
            assert_eq!(read["content"], knowledge.text);
            if effective.build_report.is_none() {
                let build_id = format!("K-AF-BUILD-{}", package.to_uppercase());
                let build = handle_tool(
                    &state,
                    identity.clone(),
                    "af.knowledge_read",
                    json!({"id": build_id}),
                    "build-contract",
                )
                .await
                .unwrap();
                let intake_manifest: Value = serde_json::from_str(
                    &std::fs::read_to_string(
                        repo_root()
                            .join("packages")
                            .join(package)
                            .join("build-manifest.json"),
                    )
                    .unwrap(),
                )
                .unwrap();
                assert!(build["content"]
                    .as_str()
                    .unwrap()
                    .contains(intake_manifest["intakeDigest"].as_str().unwrap()));
                assert!(build["content"]
                    .as_str()
                    .unwrap()
                    .contains("metric@period#scope!findingId"));
                assert!(effective.knowledge.iter().any(|k| k.id == build_id));
                let section = effective
                    .delivery
                    .sections
                    .iter()
                    .find(|s| s.key == "assessment")
                    .unwrap();
                assert!(section.require_table);
                assert_eq!(
                    section.required_tables["指标、证据与履约评价"]
                        .last()
                        .unwrap(),
                    "判断影响"
                );
            } else {
                let report = effective.build_report.as_ref().unwrap();
                assert!(report.retained_modules.iter().any(|m| m.id == "assessment"));
                assert!(!report.plan.instructions.trim().is_empty());
                assert!(effective
                    .delivery
                    .sections
                    .iter()
                    .any(|s| s.key == "assessment" && s.required));
            }
            assert!(
                handle_tool(&state, identity.clone(), "af.delegate", json!({}), "denied")
                    .await
                    .is_err()
            );
            let intake: Value = serde_json::from_str(
                &std::fs::read_to_string(
                    repo_root()
                        .join("examples/domain-intake")
                        .join(format!("{package}.json")),
                )
                .unwrap(),
            )
            .unwrap();
            let metric = intake["metrics"][0]["id"].as_str().unwrap();
            for (index, fixture) in intake["fixtures"].as_array().unwrap().iter().enumerate() {
                let material = materials::upload(
                    &state.db,
                    &state.blobs,
                    &identity.task_id,
                    "user_test",
                    &format!("case-{index}.txt"),
                    Some("text/plain"),
                    fixture.to_string().as_bytes(),
                    None,
                    None,
                    None,
                )
                .unwrap();
                let evidence = materials::ensure_evidence(
                    &state.db,
                    &state.blobs,
                    &identity.task_id,
                    material["materialVersionId"].as_str().unwrap(),
                    metric,
                )
                .unwrap();
                let claims = fixture["facts"].get(metric).map(|v| vec![json!({"metric": metric, "value": v, "unit": intake["metrics"][0]["unit"], "evidenceId": evidence, "entity":"合成验收对象", "period":"2025", "scope":format!("case-{index}")})]).unwrap_or_default();
                let finding = handle_tool(&state, identity.clone(), "af.finding_commit", json!({"key": format!("assessment-{index}"), "statement": "根据任务材料检查演示委托条件", "evidenceRefs": [evidence], "citations": [knowledge.id], "claims": claims}), "commit").await.unwrap();
                assert_eq!(
                    finding["verdicts"][0]["verdict"],
                    fixture["expect"]["verdicts"][&effective.rules[0].id]
                );
            }
            let snap =
                crate::snapshot::build_snapshot(&state.db, &identity.task_id, "user_test", vec!["audit".into()])
                    .unwrap();
            assert_eq!(snap["findings"].as_array().unwrap().len(), 3);
            // A structured build contract replaces the legacy build-contract
            // knowledge entry; only the business knowledge is read.
            let expected_reads = if effective.build_report.is_some() {
                1
            } else {
                2
            };
            assert_eq!(
                snap["domain"]["reads"].as_array().unwrap().len(),
                expected_reads
            );
            assert_eq!(snap["domain"]["rules"][0]["pass"], 1);
            assert_eq!(snap["domain"]["rules"][0]["fail"], 1);
            assert_eq!(snap["domain"]["rules"][0]["notEvaluable"], 1);
            assert!(snap["audit"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "tool.denied"));
            assert_eq!(
                snap["findings"][0]["evidence"][0]["materialVersionId"],
                snap["artifacts"][0]["versions"][0]["id"]
            );
            assert_eq!(effective.delivery.obligations.len(), 1);
            let main = ExecIdentity {
                role: "main".into(),
                execution_id: "exec_domain_main".into(),
                ..identity.clone()
            };
            state.db.write(|tx|{tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_domain_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",params![main.execution_id,main.task_id,now(),now()])?;Ok(())}).unwrap();
            let ids: Vec<_> = snap["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["state"] == "CONFIRMED")
                .map(|f| f["id"].clone())
                .collect();
            let finding_id = |key: &str| {
                snap["findings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["key"] == key)
                    .unwrap()["id"]
                    .as_str()
                    .unwrap()
            };
            let normal = format!(
                "{{{{claim:{metric}@2025#case-0!{}}}}}",
                finding_id("assessment-0")
            );
            let abnormal = format!(
                "{{{{claim:{metric}@2025#case-1!{}}}}}",
                finding_id("assessment-1")
            );
            let analysis = "仅核查演示委托条件，正常与异常记录分别保留，尚未取得正式放行授权；责任岗应复核原始记录与有效标准。";
            let mut report = json!({"title":"跨行业履约测试","sections":[{"key":"assessment","body":format!("正常样本 {normal}，异常样本 {abnormal}。{analysis}"),"findingIds":ids,"assessments":[{"obligationId":effective.delivery.obligations[0].id,"status":"supported","analysis":"展示正常与异常测量原值及各自证据","creditImpact":"异常需要复查，待确认政策不能直接作为正式验收结论","nextAction":"责任岗复核对象、记录及有效标准后再决策"}]}]});
            // A build contract may intentionally remove the legacy gap chapter;
            // only send it when the effective delivery still declares it.
            if effective
                .delivery
                .sections
                .iter()
                .any(|section| section.key == "missing")
            {
                report["sections"].as_array_mut().unwrap().push(json!({"key":"missing","body":"未取得正式委托标准确认与完整抽检范围，需补证复核。"}));
            }
            let before: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM artifact_versions WHERE kind='report'",
                        [],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("必答小节"), "{error}");
            report["sections"][0]["body"] = json!(format!("### 指标、证据与履约评价\n\n{analysis}\n\n正常样本 {normal}，异常样本 {abnormal}。"));
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("表"), "{error}");
            let after: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM artifact_versions WHERE kind='report'",
                        [],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(before, after, "结构不合格时不能写入已发布报告");
            let table = format!("| 指标 | 主体 | 期间 | 范围 | 数值 | 单位 | 证据 | 规则判定 | 判断影响 |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n| 观测值 | 合成验收对象 | 对应观察期 | 正常样本 | {normal} | 见指标值 | 任务原始记录 | 符合演示条件 | 待正式标准复核 |\n| 观测值 | 合成验收对象 | 对应观察期 | 异常样本 | {abnormal} | 见指标值 | 任务原始记录 | 超出委托条件 | 暂缓判断并复查 |");
            report["sections"][0]["body"] = json!(format!(
                "### 指标、证据与履约评价\n\n{analysis}\n\n{}",
                table.replace("判断影响", "备注")
            ));
            let error = tool_report_render(&state, &main, &report).unwrap_err();
            assert!(error.to_string().contains("专业分析表"), "{error}");
            report["sections"][0]["body"] =
                json!(format!("### 指标、证据与履约评价\n\n{analysis}\n\n{table}"));
            let rendered = tool_report_render(&state, &main, &report).unwrap();
            let expected_pending = if effective.rules.iter().any(|rule| rule.status == "pending") {
                1
            } else {
                0
            };
            assert_eq!(rendered["assurance"]["policyPending"], expected_pending);
            let expected_boundary = if expected_pending > 0 {
                "research_only"
            } else {
                "human_review_required"
            };
            assert_eq!(rendered["assurance"]["decisionBoundary"], expected_boundary);
            let meta: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT meta FROM artifact_versions WHERE id=?",
                        params![rendered["artifactVersionId"].as_str().unwrap()],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            let frozen: Value = serde_json::from_str(&meta).unwrap();
            assert!(!frozen["assurance"]["evidence"]
                .as_array()
                .unwrap()
                .is_empty());
            assert!(!frozen["assurance"]["reportReferences"]
                .as_array()
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn wrong_claim_is_rejected_and_verified_claim_is_confirmed() {
        let (state, identity) = setup();
        let rejected = commit_finding(
            &state,
            &identity,
            &finding_args(0.90, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();
        assert_eq!(rejected["state"], "REJECTED", "{rejected}");
        assert_eq!(rejected["decision"], "claim_rejected", "{rejected}");

        let rework = ExecIdentity {
            execution_id: "exec_gate_rework".into(),
            ..identity.clone()
        };
        let ok = commit_finding(
            &state,
            &rework,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();
        assert_eq!(ok["state"], "CONFIRMED", "{ok}");
        assert_eq!(ok["decision"], "allowed", "{ok}");
    }

    #[test]
    fn free_form_facts_and_unknown_citations_are_rejected() {
        let (state, identity) = setup();
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["facts"] = json!({ "financials.balance.total_liabilities": 1.0 });
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("claims"), "{error}");

        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["citations"] = json!(["K-NOT-IN-PACKAGE"]);
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("未知引用"), "{error}");
    }

    #[test]
    fn evidence_must_exist_and_have_a_locator() {
        let (state, identity) = setup();
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["evidenceRefs"] = json!(["ev_does_not_exist"]);
        args["claims"][0]["evidenceId"] = json!("ev_does_not_exist");
        args["claims"][1]["evidenceId"] = json!("ev_does_not_exist");
        args["claims"][2]["evidenceId"] = json!("ev_does_not_exist");
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("不存在"), "{error}");

        // A claim that points at a non-existent evidence is still rejected
        // after auto-merging claim evidenceIds into evidenceRefs.
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        args["claims"][2]["evidenceId"] = json!("ev_other");
        let error = commit_finding(&state, &identity, &args, None, false).unwrap_err();
        assert!(error.to_string().contains("不存在"), "{error}");
    }

    #[test]
    fn report_type_selection_uses_type_template_shape_and_sections() {
        use crate::domain::manifest::ReportTypeDef;
        use crate::scenario::schema::DeliverySectionDef;

        let mut effective = EffectiveScenario::default();
        effective.delivery.template = "## 企业 {#enterprise}\n".into();
        effective.delivery.sections = vec![DeliverySectionDef {
            key: "enterprise".into(),
            title: "企业".into(),
            required: true,
            ..Default::default()
        }];
        effective.delivery.report_shape = Some(json!({"id":"enterprise-shape"}));
        effective.delivery.report_types = vec![ReportTypeDef {
            id: "industry".into(),
            title: "行业".into(),
            applies_to: String::new(),
            template: "## 行业 {#industry}\n".into(),
            shape: Some(json!({"id":"industry-shape"})),
            build: String::new(),
        }];

        let applied = apply_report_type(&effective, &json!({"reportType":"industry"})).unwrap();
        assert_eq!(
            applied.delivery.report_shape.as_ref().unwrap()["id"],
            "industry-shape"
        );
        assert_eq!(applied.delivery.sections.len(), 1);
        assert_eq!(applied.delivery.sections[0].key, "industry");
        assert!(applied.delivery.template.contains("行业"));

        let error = apply_report_type(&effective, &json!({"reportType":"missing"})).unwrap_err();
        assert!(error.to_string().contains("未知报告类型"), "{error}");
    }

    #[test]
    fn precheck_surfaces_confirmed_conflicts_and_unconfirmed_refs() {
        let (state, identity) = setup();
        let child = ExecIdentity {
            execution_id: "exec_child_precheck".into(),
            role: "financial-analyst".into(),
            ..identity.clone()
        };
        let confirmed = commit_finding(
            &state,
            &identity,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();
        assert_eq!(confirmed["state"], "CONFIRMED", "{confirmed}");

        let precheck = tool_submit_result(
            &state,
            &child,
            &json!({
                "precheck": true,
                "findings": [{
                    "findingId": "draft",
                    "claims": [{
                        "metric": "financials.asset_liability_ratio.latest",
                        "value": 0.50,
                        "unit": "ratio"
                    }]
                }]
            }),
        )
        .unwrap();
        assert_eq!(precheck["status"], "PRECHECK_ISSUES", "{precheck}");
        assert!(
            precheck["issues"].to_string().contains("已确认结论"),
            "{precheck}"
        );

        let precheck = tool_submit_result(
            &state,
            &child,
            &json!({"precheck": true, "findingRefs": ["missing-finding"]}),
        )
        .unwrap();
        assert_eq!(precheck["status"], "PRECHECK_ISSUES", "{precheck}");
        assert!(
            precheck["issues"].to_string().contains("findingRefs"),
            "{precheck}"
        );
    }

    #[test]
    fn policy_hit_keeps_the_fact_and_restricts_the_decision() {
        let (state, identity) = setup();
        let args = json!({
            "key": "gate-policy",
            "title": "盈利水平",
            "statement": "EBITDA 利润率低于政策底线",
            "evidenceRefs": ["ev_gate"],
            "claims": [{
                "metric": "financials.metrics.ebitda_margin.latest",
                "value": 0.013,
                "unit": "ratio",
                "period": "2024",
                "evidenceId": "ev_gate"
            }]
        });
        let response = commit_finding(&state, &identity, &args, None, false).unwrap();
        // B+pending is advisory, so the fact stays confirmed but the policy is recorded.
        assert_eq!(response["state"], "CONFIRMED", "{response}");
        assert_eq!(response["decision"], "approval_restricted", "{response}");
    }

    #[test]
    fn submit_result_cannot_bypass_the_gate() {
        let (state, identity) = setup();
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..identity.clone()
        };
        // Missing evidence is a hard submission error: nothing is persisted.
        let mut bad = finding_args(0.90, "financials.asset_liability_ratio.latest");
        bad["evidenceRefs"] = json!(["ev_missing"]);
        bad["claims"][0]["evidenceId"] = json!("ev_missing");
        bad["claims"][1]["evidenceId"] = json!("ev_missing");
        bad["claims"][2]["evidenceId"] = json!("ev_missing");
        let args = json!({ "summary": "子结果", "findings": [bad] });
        let error = tool_submit_result(&state, &child, &args).unwrap_err();
        assert!(error.to_string().contains("提交被拒绝"), "{error}");
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM findings WHERE task_id=?",
                    params![child.task_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 0, "invalid submission must not persist any finding");

        // A wrong number goes through the same gate: it is recorded as REJECTED,
        // never as CONFIRMED, even though it arrives via submit_result.
        let args = json!({
            "summary": "子结果",
            "findings": [finding_args(0.90, "financials.asset_liability_ratio.latest")]
        });
        let response = tool_submit_result(&state, &child, &args).unwrap();
        assert_eq!(response["findings"][0]["state"], "REJECTED", "{response}");
        let confirmed: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM findings WHERE task_id=? AND state='CONFIRMED'",
                    params![child.task_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(confirmed, 0, "no unvalidated CONFIRMED finding may exist");
    }

    // These pre-existing presentation tests also exercise compatibility with
    // reports whose frozen task predates the business-obligation contract.
    fn freeze_legacy_delivery(state: &AppState, id: &ExecIdentity) {
        let mut effective = (*state.scenarios.for_task(&id.task_id).unwrap().unwrap()).clone();
        effective.delivery.obligations.clear();
        effective.delivery.auto_compose = false;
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

    #[test]
    fn business_assurance_gates_publication_and_freezes_versioned_evidence() {
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        assert_eq!(effective.delivery.obligations.len(), 45);
        assert_eq!(
            effective
                .knowledge
                .iter()
                .find(|k| k.id == "K-POL-PV-B01")
                .unwrap()
                .package_id,
            "photovoltaic-credit"
        );
        let error =
            tool_report_render(&state, &id, &json!({"assessOnly":true,"sections":[]})).unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<crate::report::ValidationFailure>()
                .unwrap()
                .0["issues"][0]["code"],
            "EMPTY_CANDIDATE"
        );
        let page =
            tool_context_read(&state, &id, &json!({"section":"obligations","limit":10})).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 10);
        assert_eq!(page["nextOffset"], 10);
        let mut report = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        let error = tool_report_render(&state, &id, &report).unwrap_err();
        let details = &error
            .downcast_ref::<crate::report::ValidationFailure>()
            .unwrap()
            .0;
        assert_eq!(details["issues"][0]["code"], "OBLIGATION_INCOMPLETE");
        assert!(details["issues"][0]["obligationId"].is_string());
        for section in report["sections"].as_array_mut().unwrap() {
            section["assessments"]=json!(effective.delivery.obligations.iter().filter(|o|section["key"]==o.section).map(|o|json!({"obligationId":o.id,"status":"gap","reason":"合成回归未提供该事项所需原始材料","analysis":"本项尚未取证，不将未知作为零值或无风险","creditImpact":"不足以支持本项完整判断","nextAction":"由指定责任角色按冻结知识清单补证","review":o.assessment_fields.iter().map(|(field,choices)|(field.clone(),choices.iter().find(|s|["缺输入","未核实","政策待确认"].contains(&s.as_str())).cloned().unwrap_or_else(||"本次完整观察期间待确认".into()))).collect::<std::collections::BTreeMap<_,_>>()})).collect::<Vec<_>>());
        }
        let first = tool_report_render(&state, &id, &report).unwrap();
        assert_eq!(first["assurance"]["decisionBoundary"], "research_only");
        let mut args = finding_args(0.10, "financials.asset_liability_ratio.latest");
        for claim in args["claims"].as_array_mut().unwrap() {
            claim["entity"] = json!("测试主体");
            claim["period"] = json!("2025");
            claim["scope"] = json!("合并");
        }
        let finding = commit_finding(&state, &id, &args, None, false).unwrap();
        assert!(tool_report_render(&state, &id, &report)
            .unwrap_err()
            .to_string()
            .contains("已核实指标"));
        report["sections"][3]["findingIds"] = json!([finding["findingId"]]);
        let selector = format!(
            "financials.asset_liability_ratio.latest@2025#合并!{}",
            finding["findingId"].as_str().unwrap()
        );
        report["sections"][3]["body"] = json!(format!(
            "{}\n已核实资产负债率 {{{{claim:{selector}}}}}；其余年度未取证。",
            report["sections"][3]["body"].as_str().unwrap()
        ));
        // Keep OB-FIN-DEBT as gap because only 1 period is cited in this fixture;
        // update STD-FIN-SOLVENCY (if present) or leave gap with the cited claim.
        if let Some(metric) = report["sections"][3]["assessments"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|a| a["obligationId"] == "STD-FIN-SOLVENCY")
        {
            metric["status"] = json!("gap");
        }
        let historical_gap = "资产负债率尚未计算：这是后续取证前的历史观察";
        state.db.write(|tx| {
            tx.tx.execute("INSERT INTO execution_results (id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,created_at) VALUES ('result_historical_gap',?,?,1,1,'早期取证','[]','[]','[]',?,'ACCEPTED',?)",params![id.task_id,id.execution_id,json!([historical_gap]).to_string(),now()])?;
            Ok(())
        }).unwrap();
        let second = tool_report_render(&state, &id, &report).unwrap();
        assert_eq!(second["version"], 2);
        let frozen_before: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT meta FROM artifact_versions WHERE id=?",
                    params![second["artifactVersionId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let before: Value = serde_json::from_str(&frozen_before).unwrap();
        assert_eq!(before["historicalUnresolved"], json!([historical_gap]));
        let published = String::from_utf8(
            state
                .blobs
                .read(second["digest"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert!(!published.contains(historical_gap),"historical child observations must not contradict later verified calculations in the reader-facing current gap list");
        assert!(
            published.contains("合成回归未提供该事项所需原始材料"),
            "current publication-time gaps must remain visible"
        );
        assert!(published.contains("原始待核记录另存于本报告审计快照"));
        let financial_section = before["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|section| section["key"] == "financial")
            .expect("financial section");
        let bindings = financial_section["referenceBindings"].as_array().unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0]["selector"], selector);
        assert_eq!(bindings[0]["findingId"], finding["findingId"]);
        assert_eq!(bindings[0]["entity"], "测试主体");
        assert_eq!(bindings[0]["period"], "2025");
        assert_eq!(bindings[0]["scope"], "合并");
        assert_eq!(bindings[0]["value"], 0.1);
        assert_eq!(bindings[0]["unit"], "ratio");
        assert_eq!(bindings[0]["evidenceIds"], json!(["ev_gate"]));
        assert_eq!(before["assurance"]["reportReferences"], json!(bindings));
        assert_eq!(
            before["assuranceDigest"],
            crate::scenario::digest_text(&before["assurance"].to_string())
        );
        for (finding_ids, claim_selector) in [
            (json!([]), selector.clone()),
            (
                json!([finding["findingId"]]),
                "financials.asset_liability_ratio.latest@2025#合并!another-task-finding".into(),
            ),
        ] {
            let mut invalid = report.clone();
            invalid["sections"][3]["findingIds"] = finding_ids;
            invalid["sections"][3]["body"] = json!(report["sections"][3]["body"]
                .as_str()
                .unwrap()
                .replace(&selector, &claim_selector));
            assert!(
                tool_report_render(&state, &id, &invalid).is_err(),
                "an explicit selector must not bypass chapter/task binding"
            );
        }
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE evidence SET quote='后续取证变化' WHERE id='ev_gate'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT meta FROM artifact_versions WHERE id=?",
                    params![second["artifactVersionId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let frozen: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(
            stored, frozen_before,
            "later evidence or failed publication cannot rewrite an existing report snapshot"
        );
        assert_eq!(
            frozen["assurance"]["evidence"][0]["quote"],
            "资产总计 1000，负债合计 100，资产负债率10%"
        );
        assert_eq!(frozen["assurance"]["configDigest"], effective.digest);
        let exported = crate::audit::export(
            &state.db,
            &state.blobs,
            &state.task_fs,
            &id.task_id,
            "user_test",
        )
        .unwrap();
        assert_eq!(
            exported["files"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["path"].as_str().unwrap_or("").starts_with("assurance/"))
                .count(),
            2
        );
        state.db.write(|tx| {tx.tx.execute("UPDATE artifact_versions SET meta=json_set(meta,'$.assurance.decisionBoundary','forged') WHERE id=?",params![second["artifactVersionId"].as_str().unwrap()])?;Ok(())}).unwrap();
        assert!(crate::audit::export(
            &state.db,
            &state.blobs,
            &state.task_fs,
            &id.task_id,
            "user_test"
        )
        .is_err());
        let original =
            String::from_utf8(state.blobs.read(first["digest"].as_str().unwrap()).unwrap())
                .unwrap();
        assert!(original.contains("关键取证或政策条件未闭环"));
        assert!(original.contains("合规准入"));
        assert!(!original.contains("后续取证变化"));
    }

    #[test]
    fn confirmed_findings_are_reused_only_on_the_same_node_and_not_after_supersession() {
        let (state, id) = setup();
        state.db.write(|tx| {
            for (eid, node, role) in [
                ("old_node", "company", "company-analyst"),
                ("new_node", "company", "company-analyst"),
                ("other_node", "financial", "financial-analyst"),
            ] {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_node',?,?,'ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![eid, id.task_id, node, role, now(), now()],
                )?;
            }
            Ok(())
        }).unwrap();
        let old = ExecIdentity {
            execution_id: "old_node".into(),
            role: "company-analyst".into(),
            ..id.clone()
        };
        let finding = commit_finding(
            &state,
            &old,
            &finding_args(0.1, "company.subject.boundary"),
            None,
            false,
        )
        .unwrap();
        let fid = finding["findingId"].as_str().unwrap();
        assert!(state.db.read(|c| reusable_confirmed_finding(c, &id.task_id, "new_node", fid)).unwrap().is_some());
        assert!(state.db.read(|c| reusable_confirmed_finding(c, &id.task_id, "other_node", fid)).unwrap().is_none());
        state.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO findings (id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,created_at,citations,verdicts,claims,evaluation_id)
                 SELECT 'find_newer',task_id,'new_node',result_id,key,title,statement,'CONFIRMED',evidence_refs,'2099-01-01T00:00:00.000Z',citations,verdicts,claims,evaluation_id
                   FROM findings WHERE id=?",
                params![fid],
            )?;
            Ok(())
        }).unwrap();
        assert!(state.db.read(|c| reusable_confirmed_finding(c, &id.task_id, "new_node", fid)).unwrap().is_none());

        // A key lookup must return its newest confirmed version; an explicit
        // historical ID remains readable and clearly identifies its successor.
        let actual_key: String = state.db.read(|c| c.query_row(
            "SELECT key FROM findings WHERE id=?", params![fid], |r| r.get(0))).unwrap();
        let by_key = context_read_finding(&state, &id.task_id, &actual_key, &json!({})).unwrap();
        assert_eq!(by_key["finding"]["id"], "find_newer");
        assert!(by_key["finding"]["supersededByFindingId"].is_null());
        let historical = context_read_finding(&state, &id.task_id, fid, &json!({})).unwrap();
        assert_eq!(historical["finding"]["id"], fid);
        assert_eq!(historical["finding"]["supersededByFindingId"], "find_newer");
        let index = context_read_payload(&state, &id, &json!({"section":"findings"})).unwrap();
        assert_eq!(index["findings"].as_array().unwrap().iter().find(|f| f["id"]==fid).unwrap()["supersededByFindingId"], "find_newer");
        let selected = context_read_payload(&state, &id, &json!({"claimSelector":"company.subject.boundary"})).unwrap();
        assert_eq!(selected["matches"].as_array().unwrap().iter().find(|f| f["findingId"]==fid).unwrap()["supersededByFindingId"], "find_newer");

        state.db.write(|tx| {
            for (new_id, execution, key) in [
                ("old_second", "old_node", "second"),
                ("new_second", "new_node", "second"),
                ("cross_node", "other_node", "cross"),
            ] {
                tx.tx.execute("INSERT INTO findings (id,task_id,execution_id,key,title,statement,state,evidence_refs,created_at,claims)
                    SELECT ?,task_id,?,?,title,statement,state,evidence_refs,created_at,claims FROM findings WHERE id=?",
                    params![new_id,execution,key,fid])?;
            }
            Ok(())
        }).unwrap();
        let current = ExecIdentity {execution_id:"new_node".into(),role:"company-analyst".into(),..id.clone()};
        let error = validate_finding_references(&state, &current,
            &[fid.to_string(),"old_second".into(),"cross_node".into(),"missing".into()]).unwrap_err().to_string();
        // Report every bad reference in one attempt, including an ID outside
        // the node and a missing ID. Only valid same-node successors are offered.
        for expected in [fid,"old_second","cross_node","missing","find_newer","new_second"] {
            assert!(error.contains(expected), "{error}");
        }
        assert!(error.contains("\"findingId\":\"cross_node\",\"replacementFindingId\":null"), "{error}");
        validate_finding_references(&state, &current, &["find_newer".into(),"new_second".into()]).unwrap();
    }

    #[test]
    fn child_result_references_saved_findings_without_rewriting_claims() {
        let (state, id) = setup();
        let child = ExecIdentity {
            execution_id: "child_refs".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = commit_finding(
            &state,
            &child,
            &finding_args(0.1, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();
        let fid = finding["findingId"].as_str().unwrap();
        let before: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![fid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let args = json!({"summary":"已保存的计算与取证，请按原结论验收","findingRefs":[fid],"unresolved":["尚缺未取得的期间"]});
        let other = ExecIdentity {
            execution_id: "unrelated_child".into(),
            ..child.clone()
        };
        assert!(tool_submit_result(&state, &other, &args)
            .unwrap_err()
            .to_string()
            .contains("本任务、本节点"));
        let submitted = tool_submit_result(&state, &child, &args).unwrap();
        assert_eq!(submitted["referencedFindings"][0]["findingId"], fid);
        let after: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![fid],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(before, after);
        let result: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT findings FROM execution_results WHERE id=?",
                    params![submitted["resultId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert!(result.contains("fin-debt"));
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE findings SET state='UNVERIFIED' WHERE id=?",
                    params![fid],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(tool_submit_result(&state, &child, &args).is_err());
    }

    fn render_args(keys: &[&str]) -> Value {
        let package: Value = serde_yaml::from_str(
            &std::fs::read_to_string(repo_root().join("packages/common-credit/package.yaml"))
                .unwrap(),
        )
        .unwrap();
        json!({
            "title": "测试报告",
            "sections": keys.iter().map(|key| {
                let spec = package["assets"]["delivery"]["sections"].as_array().unwrap().iter().find(|s| s["key"] == *key);
                let headings = spec.and_then(|s| s["requiredHeadings"].as_array()).cloned().unwrap_or_default();
                let body = headings.iter().filter_map(Value::as_str).map(|h| {
                    let columns=spec.and_then(|s|s["requiredTables"][h].as_array()).map(|a|a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or(vec!["指标","事实","业务影响"]);
                    format!("### {}\n\n资料尚未取得；这限制了信用判断，需取得原文后核实。\n\n| {} |\n|{}|\n| {} |\n",h,columns.join(" | "),vec!["---";columns.len()].join("|"),vec!["待核实";columns.len()].join(" | "))
                }).collect::<Vec<_>>().join("\n");
                let charts = if spec.is_some_and(|s| s["requireChart"] == true) { json!([{"kind":"flow","title":"待验证的风险传导","caption":"定性假设，资料补齐后需复核传导是否成立。","steps":["资料缺口","判断受限","补证后复核"]}]) } else { json!([]) };
                json!({"key":key,"title":key,"body":body,"charts":charts})
            }).collect::<Vec<_>>()
        })
    }

    #[test]
    fn report_contract_is_enforced_by_the_server() {
        let (state, identity) = setup();
        freeze_legacy_delivery(&state, &identity);
        let material = materials::upload(
            &state.db,
            &state.blobs,
            &identity.task_id,
            "user_test",
            "年度报告",
            Some("text/plain"),
            "资产总计 1000，负债合计 100，资产负债率10%".as_bytes(),
            None,
            Some("https://example.org/annual-report.pdf"),
            None,
        )
        .unwrap();
        state.db.write(|tx| {
            tx.tx.execute("UPDATE evidence SET material_version_id=? WHERE id='ev_gate'", params![material["materialVersionId"].as_str().unwrap()])?;
            tx.tx.execute("UPDATE artifact_versions SET meta=json_set(meta,'$.url','  ','$.sourceUrl','') WHERE id=?", params![material["materialVersionId"].as_str().unwrap()])?;
            Ok(())
        }).unwrap();
        let _ = commit_finding(
            &state,
            &identity,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();

        // Unknown section rejected.
        let error =
            tool_report_render(&state, &identity, &render_args(&["unknown-section"])).unwrap_err();
        assert!(error.to_string().contains("未知章节"), "{error}");

        // Required sections cannot be omitted.
        let error = tool_report_render(&state, &identity, &render_args(&["subject"])).unwrap_err();
        assert!(error.to_string().contains("必答章节"), "{error}");

        // Full required set renders and carries the server-computed numbers.
        let response = tool_report_render(
            &state,
            &identity,
            &render_args(&[
                "subject",
                "industry",
                "operations",
                "financial",
                "risk",
                "recommendation",
                "sensitivity",
                "missing",
            ]),
        )
        .unwrap();
        let version_id = response["artifactVersionId"].as_str().unwrap().to_string();
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT blob_digest FROM artifact_versions WHERE id=?",
                    params![version_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
        assert!(
            !markdown.contains("服务端核算数字"),
            "reader report must not dump machine metric lists"
        );
        assert!(markdown.contains("参考文献与取证说明"));
        assert!(markdown.contains("第 12 行"));
        assert!(
            markdown.contains("[年度报告](https://example.org/annual-report.pdf)"),
            "uploaded provenance must survive empty legacy URL fields"
        );

        // A repeated metric must identify every affected chapter, without
        // rewriting either the findings or the persisted report/drafts.
        let mut unbound = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        for index in [2, 3] {
            unbound["sections"][index]["findingIds"] = json!([]);
            let body = unbound["sections"][index]["body"]
                .as_str()
                .unwrap()
                .to_string();
            unbound["sections"][index]["body"] = json!(format!(
                "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}",
                body
            ));
        }
        let error = tool_report_render(&state, &identity, &unbound)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("2项")
                && error.contains("章节 operations")
                && error.contains("章节 financial"),
            "{error}"
        );
        assert_eq!(
            state
                .db
                .read(|c| c.query_row(
                    "SELECT COUNT(*) FROM report_section_drafts WHERE task_id=?",
                    params![identity.task_id],
                    |r| r.get::<_, i64>(0)
                ))
                .unwrap(),
            0
        );

        // A verified policy hit is appended by the server and cannot be omitted.
        let rework = ExecIdentity {
            execution_id: "exec_policy".into(),
            ..identity.clone()
        };
        commit_finding(
            &state,
            &rework,
            &json!({
                "key": "policy-ebitda",
                "title": "EBITDA 利润率",
                "statement": "EBITDA 利润率低于政策底线",
                "evidenceRefs": ["ev_gate"],
                "claims": [{
                    "metric": "financials.metrics.ebitda_margin.latest",
                    "value": 0.013,
                    "unit": "ratio",
                    "evidenceId": "ev_gate"
                }]
            }),
            None,
            false,
        )
        .unwrap();
        let response = tool_report_render(
            &state,
            &identity,
            &render_args(&[
                "subject",
                "industry",
                "operations",
                "financial",
                "risk",
                "recommendation",
                "sensitivity",
                "missing",
            ]),
        )
        .unwrap();
        let version_id = response["artifactVersionId"].as_str().unwrap().to_string();
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT blob_digest FROM artifact_versions WHERE id=?",
                    params![version_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
        assert!(
            markdown.contains("领域政策约束"),
            "policy hits must be appended by the server"
        );
    }

    /// Reproducible presentation acceptance using an explicitly prepared temporary
    /// SQLite/blob copy. Never opens the live workspace and never invokes a model.
    #[test]
    #[ignore = "requires AF_REPORT_REVIEW_DATA, AF_REPORT_REVIEW_INPUT and AF_REPORT_REVIEW_OUT"]
    fn export_readable_report_from_isolated_copy() {
        let data = std::path::PathBuf::from(std::env::var("AF_REPORT_REVIEW_DATA").unwrap())
            .canonicalize()
            .unwrap();
        assert!(
            data.starts_with(std::env::temp_dir().canonicalize().unwrap())
                || data.starts_with(std::path::Path::new("/tmp").canonicalize().unwrap()),
            "validation requires a temporary data copy"
        );
        assert!(data.join("ISOLATED_REPORT_VALIDATION").is_file());
        let input: Value = serde_json::from_str(
            &std::fs::read_to_string(std::env::var("AF_REPORT_REVIEW_INPUT").unwrap()).unwrap(),
        )
        .unwrap();
        let output = std::path::PathBuf::from(std::env::var("AF_REPORT_REVIEW_OUT").unwrap());
        std::fs::create_dir_all(&output).unwrap();
        let config = crate::config::load_config(None, Some(data.to_str().unwrap())).unwrap();
        let state = AppState::new(config).unwrap();
        state
            .scenarios
            .sync_packages(&["photovoltaic-credit".into()])
            .unwrap();
        let task_id = input["taskId"].as_str().unwrap();
        let effective: String = state.db.read(|c| c.query_row("SELECT effective FROM scenario_revisions WHERE id=(SELECT active_revision_id FROM scenario_workspace)",[],|r|r.get(0))).unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET effective_config=? WHERE id=?",
                    params![effective, task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let execution_id = latest_main(&state, task_id).unwrap();
        let id = ExecIdentity {
            task_id: task_id.into(),
            execution_id,
            role: "main".into(),
            generation: 1,
        };
        for section in input["sections"].as_array().unwrap() {
            let saved=tool_report_render(&state,&id,&json!({"title":input["title"],"draft":true,"sections":[section],"allowedLiterals":input["allowedLiterals"]})).unwrap();
            assert_eq!(saved["status"], "DRAFT_SAVED");
        }
        let result = tool_report_render(
            &state,
            &id,
            &json!({"title":input["title"],"useDraft":true,"sections":[]}),
        )
        .unwrap();
        let bytes = state
            .blobs
            .read(result["digest"].as_str().unwrap())
            .unwrap();
        let markdown = String::from_utf8(bytes).unwrap();
        std::fs::write(output.join("longi-credit-readable.md"), &markdown).unwrap();
        std::fs::write(
            output.join("longi-credit-readable.html"),
            crate::pdf::render_html(&markdown),
        )
        .unwrap();
        std::fs::write(
            output.join("longi-credit-readable.pdf"),
            crate::pdf::markdown_to_pdf(&markdown).unwrap(),
        )
        .unwrap();
        std::fs::write(
            output.join("render-result.json"),
            serde_json::to_vec_pretty(&result).unwrap(),
        )
        .unwrap();
        assert!(markdown.contains("参考文献"));
        assert!(markdown.matches("data:image/svg+xml,").count() >= 3);
        println!("Rendered isolated report with {} bytes", markdown.len());
    }

    #[tokio::test]
    async fn calculation_references_select_segment_scope_without_mixing_inputs() {
        let (state, id) = setup();
        freeze_legacy_delivery(&state, &id);
        let text = "组件及电池收入 1000.00 元；硅片及硅棒收入 200.00 元";
        let material = materials::upload(
            &state.db,
            &state.blobs,
            &id.task_id,
            "user_test",
            "分部收入.txt",
            Some("text/plain"),
            text.as_bytes(),
            None,
            Some("https://pdf.dfcfw.com/test.pdf"),
            Some("annual-report"),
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
        let claims = json!([
            {"metric":"operations.segment.revenue","value":1000.0,"unit":"cny","entity":"测试企业","period":"2025","scope":"组件及电池","evidenceId":eid,"quote":text},
            {"metric":"operations.segment.revenue","value":200.0,"unit":"cny","entity":"测试企业","period":"2025","scope":"硅片及硅棒","evidenceId":eid,"quote":text}
        ]);
        let finding = commit_finding(
            &state,
            &id,
            &json!({
                "key":"segment-source", "statement":"年报分部收入原值", "claims":claims,
                "evidenceRefs":[eid], "citations":[]
            }),
            None,
            false,
        )
        .unwrap();
        assert_eq!(finding["state"], "CONFIRMED");
        let mut args = json!({
            "key":"segment-price-stress", "statement":"分部售价压力测算",
            "ruleId":"K-CALC-SENS-PRICE-PROFIT", "inputs":{
                "R":{"findingId":finding["findingId"],"metric":"operations.segment.revenue","period":"2025"},
                "S":{"metric":"sensitivity.assumptions.price_change","value":-0.1,"unit":"ratio","entity":"测试企业","period":"2025","scope":"组件及电池",
                    "assumption":{"rationale":"售价下降一成","limitations":"销量和成本固定的压力假设"}}
            }
        });
        assert!(tool_calculate(&state, &id, &args)
            .unwrap_err()
            .to_string()
            .contains("冲突"));
        args["inputs"]["R"]["scope"] = json!("不存在的分部");
        assert!(tool_calculate(&state, &id, &args)
            .unwrap_err()
            .to_string()
            .contains("未核实"));
        for (scope, expected) in [("组件及电池", -100.0), ("硅片及硅棒", -20.0)] {
            args["inputs"]["R"]["scope"] = json!(scope);
            args["inputs"]["S"]["scope"] = json!(scope);
            args["key"] = json!(format!("price-{scope}"));
            let result = tool_calculate(&state, &id, &args).unwrap();
            assert_eq!(result["claim"]["value"], expected);
            assert_eq!(result["claim"]["scope"], scope);
        }
        args["inputs"]["R"]["scope"] = json!("组件及电池");
        assert!(tool_calculate(&state, &id, &args)
            .unwrap_err()
            .to_string()
            .contains("scope"));
    }

    #[tokio::test]
    async fn calculation_tool_checks_sources_and_references_and_report_recomputes() {
        let (state, main_id) = setup();
        let id = ExecIdentity {role:"financial-analyst".into(),..main_id.clone()};
        freeze_legacy_delivery(&state, &id);
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        assert!(effective.roles["financial-analyst"]
            .tools
            .contains(&"af.calculate".to_string()));
        state.db.write(|tx| {tx.tx.execute("INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at) VALUES (?,?,'sess_calc','financial-analyst','ACTIVE','RUNNING','PRESENT',1,?,?,?)",params![id.execution_id,id.task_id,serde_json::to_string(&effective.roles["financial-analyst"].tools)?,now(),now()])?;Ok(())}).unwrap();
        let formula = handle_tool(
            &state,
            id.clone(),
            "af.knowledge_read",
            json!({"id":"K-CALC-FIN-FCF"}),
            "read-formula",
        )
        .await
        .unwrap();
        assert_eq!(formula["rule"]["params"]["inputUnits"]["CFO"], "cny");
        let input = |name: &str, text: &str, metric: &str, value: f64| {
            let material = materials::upload(
                &state.db,
                &state.blobs,
                &id.task_id,
                "user_test",
                name,
                Some("text/plain"),
                text.as_bytes(),
                None,
                Some("https://pdf.dfcfw.com/test.pdf"),
                Some("annual-report"),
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
            json!({"metric":metric,"value":value,"unit":"cny","entity":"测试企业","period":"2025","scope":"合并","evidenceId":eid,"quote":text})
        };
        let a = input(
            "合并资产页.txt",
            "合并资产总计 1000.00 元",
            "financials.balance.total_assets",
            1000.0,
        );
        let l = input(
            "合并负债页.txt",
            "合并负债合计 100.00 元",
            "financials.balance.total_liabilities",
            100.0,
        );
        let args = json!({"key":"fin-calculated-debt","title":"跨页负债率","statement":"按不同原文页的合并资产和负债计算","ruleId":"K-RULE-MET-DEBT","inputs":{"TA":a,"TL":l}});
        let result = handle_tool(
            &state,
            id.clone(),
            "af.calculate",
            args.clone(),
            "calculate-debt",
        )
        .await
        .unwrap();
        assert_eq!(result["state"], "CONFIRMED");
        assert_eq!(result["claim"]["value"], 0.1);
        assert_eq!(
            result["claim"]["derivation"]["evidenceIds"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(
            result["claim"]["derivation"]["inputs"].is_null(),
            "tool summaries do not repeat full provenance"
        );
        assert!(result["verdicts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["verdict"] != "not_applicable"));
        let detail=tool_context_read(&state,&id,&json!({"findingId":result["findingId"],"claimSelector":"financials.asset_liability_ratio.latest@2025"})).unwrap();
        assert_eq!(detail["inputs"]["TL"]["value"], 100.0);
        assert_eq!(detail["inputs"]["TA"]["value"], 1000.0);
        let raw=tool_context_read(&state,&id,&json!({"findingId":result["findingId"],"claimSelector":"financials.asset_liability_ratio.latest@2025","inputPath":["TL"]})).unwrap();
        assert_eq!(raw["claim"]["quote"], "合并负债合计 100.00 元");
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![result["findingId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let original: Vec<Value> = serde_json::from_str(&stored).unwrap();
        assert_eq!(crate::calculation::evidence_ids(&original[2]).len(), 2);
        let mut bad = args.clone();
        bad["key"] = json!("bad-number");
        bad["inputs"]["TL"]["value"] = json!(999.0);
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("数值与原文"));
        bad["inputs"]["TL"]["value"] = json!(100.0);
        bad["inputs"]["TL"]["scope"] = json!("母公司");
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("scope"));
        bad["inputs"]["TL"] = json!({"findingId":"other-task-finding","metric":"financials.balance.total_liabilities"});
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("不是本任务"));
        bad["inputs"]["TL"] = l.clone();
        bad["inputs"]["TL"]["derivation"] = json!({"ruleId":"fake"});
        assert!(tool_calculate(&state, &id, &bad)
            .unwrap_err()
            .to_string()
            .contains("不能自填"));
        let mut referenced = args.clone();
        referenced["key"] = json!("fin-referenced-debt");
        referenced["inputs"]["TL"] = json!({"findingId":result["findingId"],"metric":"financials.balance.total_liabilities","period":"2025"});
        assert_eq!(
            tool_calculate(&state, &id, &referenced).unwrap()["state"],
            "CONFIRMED"
        );
        let revenue = input(
            "分部收入.txt",
            "测试产品分部收入 1000.00 元",
            "operations.segment.revenue",
            1000.0,
        );
        let scenario = json!({"key":"scenario-price", "title":"售价压力假设", "statement":"销量及成本固定的税前压力，不是预测", "ruleId":"K-CALC-SENS-PRICE-PROFIT",
            "inputs":{"R":revenue,"S":{"metric":"sensitivity.assumptions.price_change","value":-0.1,"unit":"ratio","entity":"测试企业","period":"2025","scope":"合并",
                "assumption":{"rationale":"检验售价下降一成的资金承压方向","limitations":"仅为Agent提出的独立压力假设，销量和成本固定，未经用户批准"}}}});
        let simulated = handle_tool(
            &state,
            id.clone(),
            "af.calculate",
            scenario.clone(),
            "scenario-assumption",
        )
        .await
        .unwrap();
        assert_eq!(simulated["state"], "CONFIRMED");
        assert_eq!(simulated["claim"]["value"], -100.0);
        let chain=tool_context_read(&state,&id,&json!({"findingId":simulated["findingId"],"claimSelector":simulated["claim"]["metric"],"inputPath":["S"]})).unwrap();
        let eid = chain["claim"]["evidenceId"].as_str().unwrap();
        let source=state.db.read(|c|get_json(c,"SELECT e.authority,av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=?",params![eid])).unwrap().unwrap();
        assert_eq!(source["authority"], "C");
        let meta: Value = serde_json::from_str(source["meta"].as_str().unwrap()).unwrap();
        assert_eq!(meta["scenarioAssumption"]["approvedByUser"], false);
        assert_eq!(meta["uploadedByActor"]["type"], "agent");
        let registered = registered_calculation_assumptions(&state.db.read_conn(), &id.task_id).unwrap();
        assert_eq!(registered[eid], meta["scenarioAssumption"]["claim"]);
        assert!(registered_calculation_assumptions(&state.db.read_conn(), "another-task").unwrap().is_empty());
        let mut permissive = crate::source::AuthorityPolicy::default();
        permissive.material_default = "A".into();
        let mut registered = meta.clone();
        registered["authority"] = json!("A");
        assert_eq!(
            crate::source::authority_with(&permissive, "material", &registered, "情景假设"),
            "C",
            "proposed assumptions cannot be promoted by the material policy or registration"
        );
        let mut invented = chain["claim"].clone();
        invented["metric"] = json!("financials.balance.total_assets");
        assert!(verify_claim_sources(
            &state,
            &id.task_id,
            &invented,
            &effective.rules,
            &mut std::collections::HashMap::new(),
            0
        )
        .unwrap_err()
        .to_string()
        .contains("不能改作历史事实"));
        let mut invalid = scenario.clone();
        invalid["inputs"]["R"] = invalid["inputs"]["S"].clone();
        invalid["inputs"]["R"]["metric"] = json!("operations.segment.revenue");
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("财务原值必须取证"));
        let mut invalid = scenario.clone();
        invalid["inputs"]["S"]["evidenceId"] = revenue["evidenceId"].clone();
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("不能借用年报"));
        let mut report = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        report["sections"][3]["findingIds"] = json!([result["findingId"]]);
        report["sections"][3]["body"] = json!(format!(
            "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest@2025}}}}。",
            report["sections"][3]["body"].as_str().unwrap()
        ));
        let rendered = tool_report_render(&state, &main_id, &report).unwrap();
        let markdown = String::from_utf8(
            state
                .blobs
                .read(rendered["digest"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert!(markdown.contains("合并资产页"));
        assert!(markdown.contains("合并负债页"));
        // Even a storage-level alteration must be caught at report time.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE findings SET claims=json_set(claims,'$[2].value',0.9) WHERE id=?",
                    params![result["findingId"].as_str().unwrap()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(tool_report_render(&state, &main_id, &report)
            .unwrap_err()
            .to_string()
            .contains("复算不一致"));
    }

    /// External annual-report acceptance. Uses a fresh temporary database, the
    /// production upload/calculation/finding/report paths, and no live task.
    #[test]
    #[ignore = "requires AF_CREDIT_CALC_INPUT and AF_CREDIT_CALC_OUT"]
    fn export_credit_calculation_validation() {
        let input: Value = serde_json::from_str(
            &std::fs::read_to_string(std::env::var("AF_CREDIT_CALC_INPUT").unwrap()).unwrap(),
        )
        .unwrap();
        let out = std::path::PathBuf::from(std::env::var("AF_CREDIT_CALC_OUT").unwrap());
        std::fs::create_dir_all(&out).unwrap();
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        let mut sources = std::collections::BTreeMap::new();
        for source in input["sources"].as_array().unwrap() {
            let bytes = std::fs::read(source["path"].as_str().unwrap()).unwrap();
            let result = materials::upload(
                &state.db,
                &state.blobs,
                &id.task_id,
                "user_test",
                source["name"].as_str().unwrap(),
                Some("text/plain"),
                &bytes,
                None,
                source["url"].as_str(),
                Some("annual-report-extracted-text"),
            )
            .unwrap();
            sources.insert(source["id"].as_str().unwrap().to_string(), result);
        }
        let mut results = std::collections::BTreeMap::<String, Value>::new();
        let mut cache = std::collections::HashMap::new();
        for operation in input["operations"].as_array().unwrap() {
            let key = operation["key"].as_str().unwrap();
            let mut args = operation.clone();
            let raw_claims = if operation["ruleId"].is_string() {
                args["inputs"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .collect::<Vec<_>>()
            } else {
                args["claims"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .collect::<Vec<_>>()
            };
            let mut refs = Vec::new();
            for claim in raw_claims {
                if let Some(key) = claim["findingKey"].as_str().map(str::to_string) {
                    claim["findingId"] = results[&key]["findingId"].clone();
                    claim.as_object_mut().unwrap().remove("findingKey");
                    continue;
                }
                let source = &sources[claim["source"].as_str().unwrap()];
                let version = source["materialVersionId"].as_str().unwrap();
                let quote = claim["quote"].as_str().unwrap().to_string();
                let needle = quote.lines().find(|l| !l.trim().is_empty()).unwrap();
                let eid = materials::ensure_evidence(
                    &state.db,
                    &state.blobs,
                    &id.task_id,
                    version,
                    needle,
                )
                .unwrap();
                claim["evidenceId"] = json!(eid);
                claim.as_object_mut().unwrap().remove("source");
                if let Some(page) = claim["page"].as_u64() {
                    state.db.write(|tx|{tx.tx.execute("UPDATE evidence SET locator=json_set(locator,'$.page',?) WHERE id=?",params![page as i64,eid])?;Ok(())}).unwrap();
                }
                verify_claim_sources(&state, &id.task_id, claim, &effective.rules, &mut cache, 0)
                    .unwrap_or_else(|e| panic!("input {key}: {e}"));
                refs.push(eid);
            }
            for source_ref in operation["evidenceSources"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let source = &sources[source_ref["source"].as_str().unwrap()];
                let version = source["materialVersionId"].as_str().unwrap();
                let quote = source_ref["quote"].as_str().unwrap();
                let eid = materials::ensure_evidence(
                    &state.db,
                    &state.blobs,
                    &id.task_id,
                    version,
                    quote,
                )
                .unwrap();
                refs.push(eid);
            }
            let result = if operation["ruleId"].is_string() {
                tool_calculate(&state, &id, &args)
            } else {
                args["evidenceRefs"] = json!(refs);
                tool_finding_commit(&state, &id, &args)
            }
            .unwrap_or_else(|e| panic!("operation {key}: {e}"));
            assert_eq!(result["state"], "CONFIRMED", "{key}: {result}");
            results.insert(key.into(), result);
        }
        let compact_results: std::collections::BTreeMap<_, _> = results
            .iter()
            .map(|(key, result)| {
                let mut result = result.clone();
                if let Some(verdicts) = result["verdicts"].as_array_mut() {
                    verdicts.retain(|v| v["verdict"] != "not_applicable");
                }
                (key.clone(), result)
            })
            .collect();
        std::fs::write(
            out.join("calculation-results.json"),
            serde_json::to_vec_pretty(&compact_results).unwrap(),
        )
        .unwrap();
        let mut report = input["report"].clone();
        let title = report["title"].clone();
        for section in report["sections"].as_array_mut().unwrap() {
            let keys = section["findingKeys"].as_array().unwrap();
            section["findingIds"] = json!(keys
                .iter()
                .map(|key| results[key.as_str().unwrap()]["findingId"].clone())
                .collect::<Vec<_>>());
            section.as_object_mut().unwrap().remove("findingKeys");
            for a in section["assessments"].as_array_mut().into_iter().flatten() {
                if let Some(keys) = a["findingKeys"].as_array() {
                    a["findingIds"] = json!(keys
                        .iter()
                        .map(|key| results[key.as_str().unwrap()]["findingId"].clone())
                        .collect::<Vec<_>>());
                }
                a.as_object_mut().unwrap().remove("findingKeys");
            }
            let saved = tool_report_render(
                &state,
                &id,
                &json!({"title":title,"draft":true,"sections":[section]}),
            )
            .unwrap();
            assert_eq!(saved["status"], "DRAFT_SAVED");
        }
        let result = tool_report_render(
            &state,
            &id,
            &json!({"title":report["title"],"useDraft":true,"sections":[]}),
        )
        .unwrap();
        let md = String::from_utf8(
            state
                .blobs
                .read(result["digest"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        for source in input["sources"].as_array().unwrap() {
            if let Some(url) = source["url"]
                .as_str()
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
            {
                assert!(
                    md.contains(&url.replace(')', "%29").replace(' ', "%20")),
                    "bibliography lost original source URL: {url}"
                );
            }
        }
        std::fs::write(out.join("longi-credit-recalculated.md"), &md).unwrap();
        std::fs::write(
            out.join("longi-credit-recalculated.html"),
            crate::pdf::render_html(&md),
        )
        .unwrap();
        std::fs::write(
            out.join("longi-credit-recalculated.pdf"),
            crate::pdf::markdown_to_pdf(&md).unwrap(),
        )
        .unwrap();
        std::fs::write(
            out.join("render-result.json"),
            serde_json::to_vec_pretty(&result).unwrap(),
        )
        .unwrap();
        let meta: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT meta FROM artifact_versions WHERE id=?",
                    params![result["artifactVersionId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let meta: Value = serde_json::from_str(&meta).unwrap();
        std::fs::write(
            out.join("assurance.json"),
            serde_json::to_vec_pretty(&meta["assurance"]).unwrap(),
        )
        .unwrap();
        assert_eq!(
            crate::scenario::digest_text(&meta["assurance"].to_string()),
            meta["assuranceDigest"]
        );
        std::fs::write(
            out.join("render-input.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        println!(
            "{} verified operations, report {} bytes",
            results.len(),
            md.len()
        );
    }

    #[test]
    fn frozen_limit_parameters_are_explicit_traceable_and_never_financial_facts() {
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        let rule = effective
            .rules
            .iter()
            .find(|r| r.id == "K-CALC-PV-LIMIT")
            .unwrap();
        let mut inputs = serde_json::Map::new();
        for (variable, value, label) in [
            ("L0", 100.0, "负债合计"),
            ("EQU", 900.0, "所有者权益合计"),
            ("NA", 800.0, "有效净资产"),
        ] {
            let text = format!("合并口径2025年{label} {value:.2} 元");
            let material = materials::upload(
                &state.db,
                &state.blobs,
                &id.task_id,
                "user_test",
                &format!("{label}.txt"),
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
                &text,
            )
            .unwrap();
            inputs.insert(variable.into(),json!({"metric":rule.inputs[variable].metric,"value":value,"unit":"cny",
                "entity":"合成测试企业","period":"2025","scope":"合并","evidenceId":eid,"quote":text}));
        }
        for variable in ["Dm", "Di"] {
            inputs.insert(variable.into(),json!({"metric":rule.inputs[variable].metric,"unit":"ratio",
                "entity":"合成测试企业","period":"2025","scope":"合并",
                "parameter":{"choice":"manufacturing_large_medium","rationale":"合成验收样本明确设为大中制造业，非真实公司事实"}}));
        }
        for variable in ["C", "M"] {
            inputs.insert(variable.into(),json!({"metric":rule.inputs[variable].metric,"value":1,"unit":"factor",
                "entity":"合成测试企业","period":"2025","scope":"合并",
                "assumption":{"rationale":"明确选择中性、不调整的理论情景基线","limitations":"仅用于理论额度，不代表银行已确认系数或批准额度"}}));
        }
        let args = json!({"key":"synthetic-theoretical-limit","title":"合成测试理论测算","statement":"仅验证参数谱系，不构成真实授信报告","ruleId":rule.id,"inputs":inputs});
        let count = || {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT count(*) FROM artifact_versions WHERE task_id=?",
                        params![id.task_id],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap()
        };
        let before = count();
        let mut invalid = args.clone();
        invalid["inputs"]["Di"]["parameter"]["choice"] = json!("manufacturing_small_micro");
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("相同分类"));
        invalid = args.clone();
        invalid["inputs"]["Dm"]["value"] = json!(0.9);
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("不能覆盖"));
        invalid = args.clone();
        invalid["inputs"]["C"]["value"] = json!(2);
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("允许范围"));
        invalid = args.clone();
        invalid["inputs"]["L0"]["value"] = json!(999);
        assert!(tool_calculate(&state, &id, &invalid).is_err());
        invalid = args.clone();
        invalid["inputs"]["Dm"]["metric"] = json!("financials.balance.total_assets");
        assert!(tool_calculate(&state, &id, &invalid)
            .unwrap_err()
            .to_string()
            .contains("不能替代公司财务原值"));
        assert_eq!(
            count(),
            before,
            "invalid requests must not create analytical materials"
        );
        let result = tool_calculate(&state, &id, &args).unwrap();
        assert_eq!(result["state"], "CONFIRMED");
        let expected =
            ((0.18591813011230299 / (1.0 - 0.18591813011230299) - 100.0 / 900.0) * 800.0 + 100.0)
                * 0.28868986744047098;
        assert!((result["claim"]["value"].as_f64().unwrap() - expected).abs() < 1e-10);
        let stored: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT claims FROM findings WHERE id=?",
                    params![result["findingId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        let claims: Vec<Value> = serde_json::from_str(&stored).unwrap();
        let computed = claims.last().unwrap();
        verify_claim_sources(
            &state,
            &id.task_id,
            computed,
            &effective.rules,
            &mut HashMap::new(),
            0,
        )
        .unwrap();
        let mut mixed: std::collections::BTreeMap<String, Value> =
            serde_json::from_value(computed["derivation"]["inputs"].clone()).unwrap();
        mixed
            .get_mut("Di")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("evidenceId");
        assert!(calculation_inputs::verify_selection_groups(
            &state,
            &id.task_id,
            rule,
            &mixed,
            &Default::default()
        )
        .unwrap_err()
        .to_string()
        .contains("不能混用"));
        let dm = &computed["derivation"]["inputs"]["Dm"];
        let row=state.db.read(|c|get_json(c,"SELECT e.authority,av.meta FROM evidence e JOIN artifact_versions av ON av.id=e.material_version_id WHERE e.id=?",params![dm["evidenceId"].as_str().unwrap()])).unwrap().unwrap();
        let meta: Value = serde_json::from_str(row["meta"].as_str().unwrap()).unwrap();
        assert_eq!(row["authority"], "C");
        assert_eq!(
            meta["calculationParameter"]["knowledgeId"],
            "K-PV-REF-LIMIT"
        );
        assert_eq!(
            meta["calculationParameter"]["institutionallyApproved"],
            false
        );
        assert_eq!(meta["calculationParameter"]["purpose"], "theoretical");
        let mut policy = crate::source::AuthorityPolicy::default();
        policy.material_default = "A".into();
        let mut registered = meta.clone();
        registered["authority"] = json!("A");
        assert_eq!(
            crate::source::authority_with(&policy, "material", &registered, "参数"),
            "C"
        );
        let mut tampered = dm.clone();
        tampered["metric"] = json!("financials.balance.total_assets");
        assert!(verify_claim_sources(
            &state,
            &id.task_id,
            &tampered,
            &effective.rules,
            &mut HashMap::new(),
            0
        )
        .unwrap_err()
        .to_string()
        .contains("不能改作公司事实"));
        // An old task keeps its original contract. New package declarations do
        // not grant that task hidden parameter permissions.
        let mut legacy = (*effective).clone();
        legacy
            .rules
            .iter_mut()
            .find(|r| r.id == rule.id)
            .unwrap()
            .params
            .remove("inputSources");
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET effective_config=? WHERE id=?",
                    params![serde_json::to_string(&legacy)?, id.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let mut old_args = args.clone();
        old_args["key"] = json!("legacy-limit");
        assert!(tool_calculate(&state, &id, &old_args)
            .unwrap_err()
            .to_string()
            .contains("冻结公式"));
        assert!(verify_claim_sources(
            &state,
            &id.task_id,
            computed,
            &legacy.rules,
            &mut HashMap::new(),
            0
        )
        .is_err());
    }

    #[test]
    fn staged_assessment_feedback_and_chapter_paging_use_frozen_obligations() {
        let (state, id) = setup();
        let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
        let required: Vec<_> = effective
            .delivery
            .obligations
            .iter()
            .filter(|o| o.section == "risk" && o.metrics.is_empty())
            .collect();
        assert!(required.len() >= 2, "exercise bounded feedback");
        let staged = tool_report_render(
            &state,
            &id,
            &json!({"stage":true,
            "sections":[{"key":"risk","body":"已保存的分析不应因补评估而丢失"}]}),
        )
        .unwrap();
        let progress = &staged["sections"][0]["assessmentProgress"];
        assert_eq!(progress["missingQualitativeCount"], required.len());
        assert_eq!(progress["missingQualitative"].as_array().unwrap().len(), required.len().min(6));
        assert_eq!(progress["validated"], false);
        let first = tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"risk","limit":1}),
        )
        .unwrap();
        assert_eq!(first["items"][0]["section"], "risk");
        assert_eq!(first["nextOffset"], 1);
        let second = tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"risk","offset":1,"limit":1}),
        )
        .unwrap();
        assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
        assert_eq!(
            first["total"],
            effective
                .delivery
                .obligations
                .iter()
                .filter(|o| o.section == "risk")
                .count()
        );
        let owner = first["items"][0]["owner"].as_str().unwrap();
        let filtered = tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"risk","role":owner}),
        )
        .unwrap();
        assert!(filtered["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["section"] == "risk" && o["owner"] == owner));
        assert!(tool_context_read(
            &state,
            &id,
            &json!({"section":"obligations","reportSection":"nonexistent"})
        )
        .is_err());
        let patch = json!({"stage":true,"sections":[{"key":"risk","assessments":[{"obligationId":required[0].id,"status":"supported"}]}]});
        let saved = tool_report_render(&state, &id, &patch).unwrap();
        assert_eq!(
            saved["sections"][0]["assessmentProgress"]["qualitativeSubmitted"],
            1
        );
        assert_eq!(
            saved["sections"][0]["assessmentProgress"]["missingQualitativeCount"],
            required.len() - 1
        );
        let repeat = tool_report_render(&state, &id, &patch).unwrap();
        assert_eq!(
            repeat["sections"][0]["assessmentProgress"]["qualitativeSubmitted"],
            1
        );
        let draft = tool_context_read(
            &state,
            &id,
            &json!({"section":"report_drafts","reportSection":"risk"}),
        )
        .unwrap();
        let section: Value = serde_json::from_str(draft["content"].as_str().unwrap()).unwrap();
        assert_eq!(section["body"], "已保存的分析不应因补评估而丢失");
        let assessment = crate::assurance::assess(&effective, &[], &[section], true);
        assert_eq!(
            assessment["canPublish"], false,
            "submission is never business approval"
        );
    }

    #[test]
    fn partial_report_fragments_preserve_depth_without_bypassing_publication() {
        let (state, id) = setup();
        let first = json!({"title":"分批报告","stage":true,"sections":[{"key":"subject","body":"### 客户概要\n已写第一段。","assessments":[{"obligationId":"OB-SUBJECT","status":"gap","reason":"第一批待补证"}]}]});
        assert_eq!(
            tool_report_render(&state, &id, &first).unwrap()["status"],
            "FRAGMENTS_STAGED"
        );
        let config = (*state.config).clone();
        drop(state);
        let state = AppState::new(config).unwrap();
        let second = json!({"title":"分批报告","stage":true,"sections":[{"key":"subject","appendBody":"### 股权治理\n第二段保留，不重写第一段。","assessments":[{"obligationId":"OB-SUBJECT","status":"gap","reason":"第二批具体补证要求"}]}]});
        assert_eq!(
            tool_report_render(&state, &id, &second).unwrap()["sections"][0]["assessments"],
            1
        );
        let saved = tool_context_read(
            &state,
            &id,
            &json!({"section":"report_drafts","reportSection":"subject"}),
        )
        .unwrap();
        let content: Value = serde_json::from_str(saved["content"].as_str().unwrap()).unwrap();
        assert!(content["body"].as_str().unwrap().contains("第一段"));
        assert!(content["body"].as_str().unwrap().contains("第二段"));
        assert_eq!(content["assessments"][0]["reason"], "第二批具体补证要求");
        assert!(tool_report_render(
            &state,
            &id,
            &json!({"title":"不可发布","useDraft":true,"sections":[]})
        )
        .is_err());
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT count(*) FROM artifacts WHERE kind='report'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 0);
        assert!(tool_report_render(&state,&id,&json!({"stage":true,"sections":[{"key":"subject","assessments":[{"obligationId":"OB-NOT-DEFINED"}]}]})).is_err());
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET requirement_version=2 WHERE id=?",
                    params![id.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            tool_context_read(&state, &id, &json!({"section":"report_drafts"})).unwrap()
                ["sections"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn report_drafts_survive_restart_and_publish_only_complete_current_requirements() {
        let (state, identity) = setup();
        freeze_legacy_delivery(&state, &identity);
        let mut first = render_args(&["subject"]);
        first["draft"] = json!(true);
        let saved = tool_report_render(&state, &identity, &first).unwrap();
        assert_eq!(saved["status"], "DRAFT_SAVED");
        let count: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT count(*) FROM artifacts WHERE kind='report'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 0, "saving a chapter must not publish a report");
        let config = (*state.config).clone();
        drop(state);
        let state = AppState::new(config).unwrap();
        let final_args = json!({"title":"完整报告", "useDraft":true, "sections":[]});
        assert!(tool_report_render(&state, &identity, &final_args)
            .unwrap_err()
            .to_string()
            .contains("必答章节"));
        let mut rest = render_args(&[
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        rest["draft"] = json!(true);
        tool_report_render(&state, &identity, &rest).unwrap();
        // A requirement change cannot silently pick up chapters from the old request.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET requirement_version=2 WHERE id=?",
                    params![identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(tool_report_render(&state, &identity, &final_args)
            .unwrap_err()
            .to_string()
            .contains("sections required"));
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE tasks SET requirement_version=1 WHERE id=?",
                    params![identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let result = tool_report_render(&state, &identity, &final_args).unwrap();
        assert_eq!(result["version"], 1);
        let remaining: i64 = state.db.read(|c| c.query_row("SELECT count(*) FROM report_section_drafts WHERE task_id=? AND requirement_version=1",params![identity.task_id],|r|r.get(0))).unwrap();
        assert_eq!(
            remaining, 0,
            "published drafts must not leak into the next report"
        );
    }

    #[test]
    fn report_body_numbers_must_come_from_claims() {
        let (state, identity) = setup();
        freeze_legacy_delivery(&state, &identity);
        commit_finding(
            &state,
            &identity,
            &finding_args(0.10, "financials.asset_liability_ratio.latest"),
            None,
            false,
        )
        .unwrap();

        // A bare number in the narrative is rejected.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!(format!(
            "{}\n资产负债率达到 90%，风险很大。",
            args["sections"][3]["body"].as_str().unwrap()
        ));
        let error = tool_report_render(&state, &identity, &args).unwrap_err();
        assert!(error.to_string().contains("未经核实的数字"), "{error}");

        // Punctuation right after a number must not be read as a literal.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!(format!(
            "{}\n详见附件第 3 节.\n第二句话。",
            args["sections"][3]["body"].as_str().unwrap()
        ));
        args["allowedLiterals"] = json!(["3"]);
        tool_report_render(&state, &identity, &args).expect("a trailing dot is not a number");

        // A placeholder is substituted with the server-held value.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!(format!(
            "{}\n资产负债率 {{{{claim:financials.asset_liability_ratio.latest}}}}，低于底线。",
            args["sections"][3]["body"].as_str().unwrap()
        ));
        args["allowedLiterals"] = json!(["70"]);
        let response = tool_report_render(&state, &identity, &args).unwrap();
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT blob_digest FROM artifact_versions WHERE id=?",
                    params![response["artifactVersionId"].as_str().unwrap()],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
        assert!(markdown.contains("10% [1]"), "{markdown}");

        // A placeholder for a metric that is not verified in this section fails.
        let mut args = render_args(&[
            "subject",
            "industry",
            "operations",
            "financial",
            "risk",
            "recommendation",
            "sensitivity",
            "missing",
        ]);
        args["sections"][3]["body"] = json!("额度 {{claim:credit_limit_calculation.amount}}");
        let error = tool_report_render(&state, &identity, &args).unwrap_err();
        assert!(error.to_string().contains("未核实"), "{error}");
    }

    #[test]
    fn missing_required_inputs_mark_the_finding_unverified() {
        let (state, identity) = setup();
        let args = json!({
            "key": "gate-limit",
            "title": "授信额度",
            "statement": "额度测算",
            "evidenceRefs": ["ev_gate"],
            "claims": [{
                "metric": "credit_limit_calculation.L0_total_liabilities",
                "value": 100.0,
                "unit": "cny",
                "evidenceId": "ev_gate"
            }]
        });
        let response = commit_finding(&state, &identity, &args, None, false).unwrap();
        assert_eq!(response["state"], "UNVERIFIED", "{response}");
    }

    fn add_web_evidence(state: &AppState, task_id: &str, url: &str, text: &str) -> String {
        let (digest, size) = state.blobs.put_text(text).unwrap();
        let now = now();
        let version_id = new_id("artv");
        let artifact_id = new_id("art");
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?, 'web_source', ?,1,?)",
                    params![artifact_id, task_id, url, now],
                )?;
                tx.tx.execute(
                    "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                     VALUES (?,?,?,1,'web_source',?,?, 'text/plain', ?,NULL,NULL,?,?)",
                    params![
                        version_id,
                        artifact_id,
                        task_id,
                        url,
                        digest,
                        size as i64,
                        json!({ "url": url }).to_string(),
                        now
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        crate::materials::ensure_evidence(
            &state.db,
            &state.blobs,
            task_id,
            &version_id,
            "全国光伏发电利用率95%",
        )
        .unwrap()
    }

    #[test]
    fn cached_error_pages_are_not_reissued_as_evidence() {
        let (state, identity) = setup();
        let url = "https://example.com/unavailable";
        add_web_evidence(&state, &identity.task_id, url, "很抱歉，您访问的页面不存在。全国光伏发电利用率95%");
        let before: i64 = state.db.read_conn().query_row("SELECT COUNT(*) FROM evidence WHERE task_id=?", params![identity.task_id], |r| r.get(0)).unwrap();
        let error = tool_web_fetch(&state, &identity, &json!({"url":url})).unwrap_err();
        assert!(error.to_string().contains("未取得正文"), "{error}");
        let after: i64 = state.db.read_conn().query_row("SELECT COUNT(*) FROM evidence WHERE task_id=?", params![identity.task_id], |r| r.get(0)).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn web_sources_are_classified_without_a_human() {
        let (state, identity) = setup();
        let official = add_web_evidence(
            &state,
            &identity.task_id,
            "http://www.nea.gov.cn/2026-01/20/c_1310780000.htm",
            "全国光伏发电利用率95%，弃光率约5%。",
        );
        let media = add_web_evidence(
            &state,
            &identity.task_id,
            "https://finance.sina.com.cn/stock/601012.html",
            "机构称全国光伏发电利用率95%，弃光率约5%。",
        );

        let args = |ev: &str| {
            json!({
                "key": format!("industry-{ev}"),
                "title": "行业数据",
                "statement": "全国光伏发电利用率 95%",
                "evidenceRefs": [ev],
                "claims": [{
                    "metric": "industry.metrics.national_pv_curtailment_rate",
                    "value": 5.0,
                    "unit": "percent",
                    "period": "2025",
                    "evidenceId": ev
                }]
            })
        };
        let official_resp =
            commit_finding(&state, &identity, &args(&official), None, false).unwrap();
        let official_verdicts = official_resp["verdicts"].as_array().unwrap();
        assert_eq!(
            official_verdicts
                .iter()
                .find(|v| v["ruleId"] == "K-ASSERT-EVD-INDUSTRY-A")
                .map(|v| v["verdict"].as_str().unwrap_or(""))
                .unwrap_or(""),
            "pass",
            "{official_resp}"
        );
        // Every rule evaluation must be addressable from the audit trail.
        let rule_events: i64 = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='rule.evaluated'",
                    params![identity.task_id],
                    |row| row.get(0),
                )
                .optional()
                .map(|v| v.unwrap_or(0))
            })
            .unwrap();
        assert!(
            rule_events >= official_verdicts.len() as i64,
            "rule.evaluated events missing: {rule_events} vs {}",
            official_verdicts.len()
        );

        let media_identity = ExecIdentity {
            execution_id: "exec_media".into(),
            ..identity.clone()
        };
        let media_resp =
            commit_finding(&state, &media_identity, &args(&media), None, false).unwrap();
        let media_verdicts = media_resp["verdicts"].as_array().unwrap();
        assert_eq!(
            media_verdicts
                .iter()
                .find(|v| v["ruleId"] == "K-ASSERT-EVD-INDUSTRY-A")
                .map(|v| v["verdict"].as_str().unwrap_or(""))
                .unwrap_or(""),
            "fail",
            "{media_resp}"
        );
    }

    #[test]
    fn uploaded_material_is_classified_from_declared_provenance() {
        let (state, identity) = setup();
        let bytes = "隆基绿能 2025 年年度报告：全国光伏发电利用率95%".as_bytes();
        let material = crate::materials::upload(
            &state.db,
            &state.blobs,
            &identity.task_id,
            "user_test",
            "隆基绿能2025年年度报告摘要.txt",
            Some("text/plain"),
            bytes,
            None,
            Some("https://static.sse.com.cn/disclosure/listedinfo/announcement/x.pdf"),
            Some("年度报告"),
        )
        .unwrap();
        let version_id = material["materialVersionId"].as_str().unwrap();
        let evidence_id = crate::materials::ensure_evidence(
            &state.db,
            &state.blobs,
            &identity.task_id,
            version_id,
            "全国光伏发电利用率95%",
        )
        .unwrap();
        let authority: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT authority FROM evidence WHERE id=?",
                    params![evidence_id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            authority, "A",
            "origin URL on an exchange host upgrades the upload"
        );

        // Without provenance the same document stays a lead.
        let lead = crate::materials::upload(
            &state.db,
            &state.blobs,
            &identity.task_id,
            "user_test",
            "隆基绿能2025年年度报告摘要-副本.txt",
            Some("text/plain"),
            bytes,
            None,
            None,
            Some("年度报告"),
        )
        .unwrap();
        let lead_ev = crate::materials::ensure_evidence(
            &state.db,
            &state.blobs,
            &identity.task_id,
            lead["materialVersionId"].as_str().unwrap(),
            "全国光伏发电利用率95%",
        )
        .unwrap();
        let lead_authority: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT authority FROM evidence WHERE id=?",
                    params![lead_ev],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(lead_authority, "C");
    }

    #[test]
    fn context_index_pages_without_truncation() {
        let (state, identity) = setup();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,deadline,predecessor_execution_id,progress,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_gate',NULL,'main','ACTIVE','IDLE','PRESENT',1,NULL,NULL,NULL,'[]','2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
                    params![identity.execution_id, identity.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        for i in 0..200 {
            let claims = json!([{ "metric": format!("m.{i}"), "value": i, "unit": "cny", "period": "2025", "evidenceId": "ev_gate" }]).to_string();
            let verdicts = json!([{ "ruleId": "K-RULE-FIN-INTEREST", "verdict": "fail", "severity": "error", "detail": "x", "businessMeaning": "y", "affects": [] }]).to_string();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO findings (id,task_id,execution_id,result_id,key,title,statement,state,evidence_refs,citations,verdicts,claims,evaluation_id,created_at)
                         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                        params![
                            format!("find_page_{i}"),
                            identity.task_id,
                            identity.execution_id,
                            Option::<String>::None,
                            format!("page-key-{i}"),
                            format!("结论 {i}"),
                            "一句话结论",
                            "CONFIRMED",
                            "[]",
                            "[]",
                            verdicts,
                            claims,
                            Option::<String>::None,
                            "2026-01-01T00:00:00.000Z",
                        ],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        let overview = tool_context_read(&state, &identity, &json!({})).unwrap();
        let page = &overview["findingsPage"];
        assert_eq!(page["total"], 200, "{page}");
        assert_eq!(page["returned"], 10, "overview shows a first page");
        assert_eq!(page["nextOffset"], 10);
        assert!(serde_json::to_string(&overview).unwrap().len() < 24_000);

        let selected =
            tool_context_read(&state, &identity, &json!({"claimSelector":"m.199@2025"})).unwrap();
        assert_eq!(selected["total"], 1);
        assert_eq!(selected["matches"][0]["findingId"], "find_page_199");
        assert!(
            selected.get("findings").is_none(),
            "targeted lookup must not return the full index"
        );
        assert_eq!(
            tool_context_read(&state, &identity, &json!({"claimSelector":"m.199@2024"})).unwrap()
                ["total"],
            0
        );
        assert!(tool_context_read(
            &state,
            &identity,
            &json!({"claimSelector":"m.199","inputPath":["X"]})
        )
        .is_err());
        state.db.write(|tx|{tx.tx.execute("UPDATE findings SET claims=json_set(claims,'$[0].metric','m.199') WHERE id='find_page_198'",[])?;Ok(())}).unwrap();
        let candidates = tool_context_read(
            &state,
            &identity,
            &json!({"claimSelector":"m.199@2025","limit":1}),
        )
        .unwrap();
        assert_eq!(candidates["total"], 2);
        assert_eq!(candidates["nextOffset"], 1);
        let next = tool_context_read(
            &state,
            &identity,
            &json!({"claimSelector":"m.199@2025","offset":1}),
        )
        .unwrap();
        assert_eq!(next["matches"][0]["findingId"], "find_page_199");
        let stage = |ids: Value, replace: bool| json!({"title":"修订绑定","stage":true,"sections":[{"key":"subject","findingIds":ids,"replaceFindingIds":replace}]});
        tool_report_render(&state, &identity, &stage(json!(["find_page_198"]), false)).unwrap();
        tool_report_render(&state, &identity, &stage(json!(["find_page_199"]), false)).unwrap();
        tool_report_render(&state, &identity, &stage(json!(["find_page_199"]), true)).unwrap();
        assert!(tool_report_render(
            &state,
            &identity,
            &stage(json!(["other-task-finding"]), true)
        )
        .is_err());
        let draft = tool_context_read(
            &state,
            &identity,
            &json!({"section":"report_drafts","reportSection":"subject"}),
        )
        .unwrap();
        let content: Value = serde_json::from_str(draft["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["findingIds"], json!(["find_page_199"]));
        assert_eq!(
            state
                .db
                .read(|c| c.query_row(
                    "SELECT count(*) FROM findings WHERE task_id=?",
                    params![identity.task_id],
                    |r| r.get::<_, i64>(0)
                ))
                .unwrap(),
            200,
            "replacing bindings must not alter historical findings"
        );

        // Walk every page: nothing may be lost and no page may exceed the budget.
        let mut offset = 0usize;
        let mut seen = 0usize;
        loop {
            let resp = tool_context_read(
                &state,
                &identity,
                &json!({ "section": "findings", "offset": offset, "limit": 50 }),
            )
            .unwrap();
            let items = resp["findings"].as_array().unwrap();
            assert!(!items.is_empty(), "empty page at offset {offset}");
            seen += items.len();
            assert!(
                serde_json::to_string(&resp).unwrap().len() < 24_000,
                "page at offset {offset} exceeds the budget"
            );
            match resp["findingsPage"]["nextOffset"].as_u64() {
                Some(next) => offset = next as usize,
                None => break,
            }
        }
        assert_eq!(seen, 200, "paging must cover every finding exactly once");

        // Role filter and single-finding detail stay available.
        let by_role = tool_context_read(
            &state,
            &identity,
            &json!({ "section": "findings", "role": "main", "limit": 5 }),
        )
        .unwrap();
        assert_eq!(by_role["findings"].as_array().unwrap().len(), 5);
        let detail = tool_context_read(&state, &identity, &json!({ "key": "page-key-7" })).unwrap();
        assert_eq!(detail["finding"]["claims"][0]["metric"], "m.7");
        assert_eq!(detail["finding"]["verdicts"][0]["verdict"], "fail");
    }

    #[test]
    fn extension_and_server_tool_contracts_match() {
        let source = std::fs::read_to_string(repo_root().join("rust/pi-extension/af-extension.ts"))
            .expect("read extension source");
        let mut registered = std::collections::BTreeSet::new();
        for line in source.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("define('") {
                if let Some(end) = rest.find('\'') {
                    registered.insert(rest[..end].to_string());
                }
            }
        }
        let platform: std::collections::BTreeSet<String> =
            crate::scenario::schema::default_main_tools()
                .into_iter()
                .chain(crate::scenario::schema::default_specialist_tools())
                .map(|tool| tool.replace('.', "_"))
                .collect();
        let missing: Vec<&String> = platform.difference(&registered).collect();
        assert!(
            missing.is_empty(),
            "Pi extension missing tools: {:?} (parsed={}, bytes={})",
            missing,
            registered.len(),
            source.len()
        );
        assert!(registered.contains("af_knowledge_read"));
        assert!(source.contains("claims: Type.Optional(Type.Array(ClaimSchema))"));
        assert!(source.contains("citations: Type.Optional(Type.Array(Type.String()))"));
    }
