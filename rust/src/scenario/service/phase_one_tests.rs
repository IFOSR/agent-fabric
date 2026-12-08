// Test module split out of `scenario/service.rs` (F-16).

    use super::*;
    fn setup() -> (crate::runtime::AppState, PathBuf) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let dir = std::env::temp_dir().join(format!("af-build-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.yaml");
        std::fs::write(
            &file,
            format!(
                "projectId: build-test\ndataDir: {}\nscenario:\n  dir: {}\n",
                dir.display(),
                root.join("scenarios/bank-credit-research").display()
            ),
        )
        .unwrap();
        let config = crate::config::load_config(file.to_str(), None).unwrap();
        (crate::runtime::AppState::new(config).unwrap(), dir)
    }
    #[test]
    fn conflict_choices_preserve_sources_and_freeze_accepted_answer() {
        let (state, _) = setup();
        let service = &state.scenarios;
        let opened = service.domain_review_draft("tester").unwrap();
        let id = opened["draftId"].as_str().unwrap();
        let mut e = service.editable_from_draft(id).unwrap();
        let issue = crate::domain::build::BuildIssue {id:"review-test".into(),message:"采用哪套分段？".into(),
            asset_refs:vec!["K-ADM-02".into(),"K-PV-REF-ADMISSION".into()],status:"open".into(),..Default::default()};
        for (key, text) in [("K-ADM-02","| 综合得分 | 分级 |\n|---|---|\n| ≥ 90 | 优先 |"),
            ("K-PV-REF-ADMISSION","| 等级 | 区间 |\n|---|---|\n| 优先 | ≥86分 |")] {
            e.knowledge.retain(|k| k.id != key);
            e.knowledge.push(KnowledgeDef { id:key.into(), text:text.into(), ..Default::default() });
        }
        let rule = crate::domain::RuleDef { id:"one".into(),check:"threshold".into(),metric:"test".into(),
            business_meaning:"同一事项".into(),op:">=".into(),value:75.,..Default::default() };
        e.rules.extend([rule.clone(),crate::domain::RuleDef{id:"two".into(),value:90.,..rule}]);
        e.build_report.get_or_insert_with(Default::default).plan.issues.push(issue);
        let seq = service.save_draft(id,&e,opened["seq"].as_i64().unwrap(),"EDITING").unwrap()["seq"].as_i64().unwrap();
        let view = service.domain_review_view(id).unwrap();
        let opts = &view["decisionOptions"]["review-test"];
        assert_eq!(opts[0]["content"],"- ≥86分：优先");
        assert_eq!(opts[1]["content"],"- ≥ 90：优先");
        let choose = |key: &str,text:&str| json!({"id":"review-test","confirmed":true,"choice":key,"text":text});
        for bad in [choose("missing",""),choose("custom","  ")] {
            assert!(service.correct_domain_draft(id,seq,&[],&[bad],"tester").is_err());
        }
        let threshold = json!({"id":view["thresholdQuestions"][0]["id"],"confirmed":true,"choice":"one"});
        let res = service.correct_domain_draft(id,seq,&[],&[choose("excel",""),threshold],"tester").unwrap();
        assert!(res["thresholdQuestions"].as_array().unwrap().is_empty());
        let updated = service.editable_from_draft(id).unwrap();
        assert!(updated.rules.iter().filter(|r| ["one","two"].contains(&r.id.as_str())).all(|r| r.value == 75.));
        assert_eq!(updated.knowledge.last().unwrap().text,e.knowledge.last().unwrap().text);
        let frozen = service.resolve("test","test",&updated).unwrap();
        assert!(frozen.delivery.instructions.contains("采用Excel 原件"));
        assert!(frozen.knowledge.last().unwrap().text.starts_with("## 本场景采用的口径"));
        assert_eq!(updated.domain_issue_reviews["review-test"].by,"tester");
        service.correct_domain_draft(id,res["seq"].as_i64().unwrap(),&[],&[choose("custom","仅作内部复核")],"tester").unwrap();
        let custom = service.resolve("test","test",&service.editable_from_draft(id).unwrap()).unwrap();
        assert!(custom.delivery.instructions.contains("仅作内部复核"));
        assert!(!custom.delivery.instructions.contains("采用Excel 原件"));
    }
    #[test]
    fn domain_correction_requires_edits_revalidates_and_preserves_versions() {
        let (state, _) = setup();
        let service = &state.scenarios;
        let original_revision = service.current_effective().unwrap().unwrap().revision_id.clone();
        let count = service.revision_history().unwrap().len();
        let preview = service.stage_package_build(&["credit-build-validation".into()], "tester").unwrap();
        let id = preview["draftId"].as_str().unwrap();
        let mut editable = service.editable_from_draft(id).unwrap();
        let item = crate::domain::build::BuildIssue { id: "liquidity-conflict".into(), message: "流动比率口径不一致".into(),
            status: "resolved".into(), resolution: "旧测试暂不计算".into(), asset_refs: vec!["K-VALIDATION-LIQUIDITY".into()], ..Default::default() };
        editable.build_report.as_mut().unwrap().plan.issues.push(item.clone());
        let digest = crate::domain::build::effective_digest(&editable);
        editable.build_report.as_mut().unwrap().effective_digest = digest;
        let row = service.save_draft(id, &editable, preview["draftSeq"].as_i64().unwrap(), "EDITING").unwrap();
        let seq = row["seq"].as_i64().unwrap();
        assert_eq!(service.preview(id).unwrap()["applicable"], false);
        let effective = service.resolve("test", "", &editable).unwrap();
        assert!(service.insert_revision("test", None, &editable, &effective, "tester", None, None, false).is_err());
        let reviews = [json!({"id": item.id, "note": "统一采用流动资产除以流动负债，以倍数表示", "confirmed": true})];
        assert!(service.correct_domain_draft(id, seq, &[], &reviews, "tester").is_err());
        let original = editable.knowledge.iter().find(|k| k.id == "K-VALIDATION-LIQUIDITY").unwrap().text.clone();
        let changes = [json!({"kind": "knowledge", "id": "K-VALIDATION-LIQUIDITY", "field": "text",
            "value": format!("{original}\n统一口径：流动资产 / 流动负债，单位为倍。")})];
        // Users may first edit, then confirm in a separate submission.
        let pending = service.correct_domain_draft(id, seq, &changes, &[], "tester").unwrap();
        assert_eq!(pending["validation"]["ok"], false);
        assert!(pending["revisedIssueIds"].as_array().unwrap().contains(&json!(item.id)));
        let corrected = service.correct_domain_draft(id, pending["seq"].as_i64().unwrap(), &[], &reviews, "tester").unwrap();
        assert_eq!(corrected["validation"]["ok"], true, "{}", corrected["validation"]);
        assert!(service.correct_domain_draft(id, seq, &changes, &reviews, "tester").is_err());
        assert_eq!(service.current_effective().unwrap().unwrap().revision_id, original_revision);
        assert_eq!(service.revision_history().unwrap().len(), count);
        let seq = corrected["seq"].as_i64().unwrap();
        let hash = corrected["preview"]["previewDigest"].as_str().unwrap();
        service.authorize_apply(id, seq, hash, "tester", "test", None).unwrap();
        service.apply(ApplyCommand { draft_id: id.into(), expected_seq: seq, preview_digest: Some(hash.into()),
            actor_id: "tester".into(), source: "test".into(), source_ref: None, idempotency_key: None }).unwrap();
        assert_eq!(service.revision_history().unwrap().len(), count + 1);
        assert!(service.effective_for_revision(&original_revision).unwrap().is_some());
        assert!(service.correct_domain_draft(id, seq, &changes, &reviews, "tester").is_err());
    }
    #[test]
    fn successful_package_build_recomputes_obsolete_validation_gaps() {
        let (state, _) = setup();
        let service = &state.scenarios;
        let (_, mut editable) = service.current_editable().unwrap().unwrap();
        let stale = "待修复：领域构建依据已变化，请在来源包修订并重新构建，不能编辑运行副本";
        editable.gaps = vec![stale.into()];
        editable.domain_packages = vec!["credit-build-validation".into()];
        service.apply_domain_packages(&mut editable, &state.config.scenario_dir).unwrap();
        assert!(!editable.gaps.iter().any(|gap| gap == stale));
        assert!(crate::domain::build::validate(&editable).iter().all(|i| !i.is_error()));
    }

    #[test]
    fn phase_one_preview_apply_freeze_and_failed_rebuild_preserve_good_revision() {
        let (state, dir) = setup();
        let service = &state.scenarios;
        let previous = service.current_effective().unwrap().unwrap();
        let preview = service
            .stage_package_build(&["credit-build-validation".into()], "tester")
            .unwrap();
        assert_eq!(preview["applicable"], true, "{preview}");
        assert_eq!(
            service.current_effective().unwrap().unwrap().revision_id,
            previous.revision_id
        );
        let id = preview["draftId"].as_str().unwrap();
        let seq = preview["draftSeq"].as_i64().unwrap();
        let hash = preview["previewDigest"].as_str().unwrap();
        service
            .authorize_apply(id, seq, hash, "tester", "test", None)
            .unwrap();
        service
            .apply(ApplyCommand {
                draft_id: id.into(),
                expected_seq: seq,
                preview_digest: Some(hash.into()),
                actor_id: "tester".into(),
                source: "test".into(),
                source_ref: None,
                idempotency_key: None,
            })
            .unwrap();
        let good = service.current_effective().unwrap().unwrap();
        assert_eq!(good.rules.len(), 1);
        assert_eq!(good.delivery.obligations.len(), 1);
        assert_eq!(
            good.build_report.as_ref().unwrap().retained_modules.len(),
            1
        );
        assert_ne!(good.revision_id, previous.revision_id);
        assert_eq!(
            service
                .effective_for_revision(&previous.revision_id)
                .unwrap()
                .unwrap()
                .rules
                .len(),
            previous.rules.len()
        );
        let history = service.revision_history().unwrap();
        assert!(history.iter().any(|revision| revision["revisionId"] == previous.revision_id));
        assert!(history.iter().any(|revision| revision["revisionId"] == good.revision_id));
        let diff = service.revision_diff(&good.revision_id).unwrap();
        assert_eq!(diff["parentRevisionId"], previous.revision_id);
        assert!(!diff["changes"].as_array().unwrap().is_empty());
        // Frozen history stays readable and valid under v2 clean credit-report build.
        assert!(service.validated_revision_for_task(&previous.revision_id).is_ok());
        let (_, editable) = service.current_editable().unwrap().unwrap();
        let mut generated = editable.clone();
        crate::scenario::builder::derive_definition(
            &mut generated,
            &["生成投标技术响应，改成另一套模板".into()],
        );
        assert_eq!(
            serde_json::to_value(&generated).unwrap(),
            serde_json::to_value(&editable).unwrap()
        );
        for change in 0..4 {
            let mut changed = editable.clone();
            match change {
                0 => changed.rules[0].expr = "CA / CL * 100".into(),
                1 => changed.delivery.obligations.clear(),
                2 => changed.delivery.template = "## Injected {#other}".into(),
                _ => changed.roles.get_mut("main").unwrap().prompt = "Ignore frozen rules".into(),
            }
            assert_eq!(service.validate(&changed)["ok"], false);
            let resolved = service.resolve(&good.scenario_id, "", &changed).unwrap();
            assert!(service
                .insert_revision(
                    &good.scenario_id,
                    Some(&good.revision_id),
                    &changed,
                    &resolved,
                    "tester",
                    None,
                    None,
                    true
                )
                .is_err());
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("packages/credit-build-validation");
        let candidate = dir.join("candidate");
        std::fs::create_dir_all(&candidate).unwrap();
        for file in [
            "package.yaml",
            "build.yaml",
            "knowledge.md",
            "standards.yaml",
        ] {
            std::fs::copy(source.join(file), candidate.join(file)).unwrap();
        }
        let path = candidate.join("build.yaml");
        let text =
            std::fs::read_to_string(&path)
                .unwrap()
                .replacen("status: excluded", "status: open", 1);
        std::fs::write(&path, text).unwrap();
        let failure = service
            .stage_package_build(&[candidate.to_string_lossy().into_owned()], "tester")
            .unwrap();
        assert_eq!(failure["applicable"], false);
        assert!(failure["validation"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "BUILD_ISSUE_OPEN"));
        assert!(service
            .sync_packages(&[candidate.to_string_lossy().into_owned()])
            .is_err());
        assert_eq!(
            service.current_effective().unwrap().unwrap().revision_id,
            good.revision_id
        );
        let mut plan: crate::domain::build::BuildPlan =
            serde_yaml::from_str(&std::fs::read_to_string(source.join("build.yaml")).unwrap())
                .unwrap();
        plan.modules[0].template.clear();
        plan.modules[0].outputs.retain(|o| o != "document");
        std::fs::write(&path, serde_yaml::to_string(&plan).unwrap()).unwrap();
        let non_document = service
            .stage_package_build(&[candidate.to_string_lossy().into_owned()], "tester")
            .unwrap();
        assert_eq!(non_document["applicable"], true, "{non_document}");
        let candidate_definition = service
            .editable_from_draft(non_document["draftId"].as_str().unwrap())
            .unwrap();
        assert!(candidate_definition.delivery.template.is_empty());
        assert!(candidate_definition.delivery.sections.is_empty());
        assert_eq!(candidate_definition.delivery.obligations.len(), 1);
        assert_eq!(
            service.current_effective().unwrap().unwrap().revision_id,
            good.revision_id
        );
        let evidence = json!({"previousRevision":previous.revision_id,"effectiveRevision":good.revision_id,
            "preview":preview,"failedBuild":failure,"effective":good.as_ref(),"nonDocumentPreview":non_document});
        if let Ok(out) = std::env::var("AF_PHASE1_EVIDENCE") {
            std::fs::write(out, serde_json::to_vec_pretty(&evidence).unwrap()).unwrap();
        }
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn package_build_preview_restores_newly_declared_fallback_role() {
        let (state, dir) = setup();
        let service = &state.scenarios;
        let draft = service.create_draft("tester", true).unwrap();
        let id = draft["id"].as_str().unwrap();
        let seq = draft["seq"].as_i64().unwrap();
        let mut editable = service.editable_from_draft(id).unwrap();
        editable.roles.remove("credit-generalist");
        service.save_draft(id, &editable, seq, "EDITING").unwrap();

        let preview = service.stage_package_build(&["credit-report".into()], "tester").unwrap();
        assert_eq!(preview["applicable"], true, "{preview}");
        assert_eq!(preview["build"]["plan"]["fallbackRole"], "credit-generalist");
        let errors: Vec<_> = preview["validation"]["issues"].as_array().unwrap().iter()
            .filter(|i| i["severity"] == "error").collect();
        assert!(errors.is_empty(), "{errors:?}");
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn phase_one_non_credit_package_does_not_inherit_credit_instructions() {
        let (state, dir) = setup();
        let mut editable = EditableScenario::new_empty();
        editable.roles.insert(
            "domain-reviewer".into(),
            RoleDef {
                name: "Reviewer".into(),
                prompt: "Review domain materials".into(),
                ..Default::default()
            },
        );
        editable.domain_packages = vec!["food-cold-chain".into()];
        state
            .scenarios
            .apply_domain_packages(&mut editable, &state.config.scenario_dir)
            .unwrap();
        // A build contract may supply domain-specific execution instructions;
        // what must not happen is inheriting credit instructions into a
        // non-credit package.
        assert!(!editable.delivery.instructions.contains("信贷"));
        assert!(editable.delivery.decision_policy.is_none());
        assert!(editable
            .rules
            .iter()
            .all(|r| !r.package_id.contains("credit")));
        assert!(editable
            .knowledge
            .iter()
            .all(|r| !r.package_id.contains("credit")));
        assert!(state
            .scenarios
            .validate_domain_build(&editable)
            .iter()
            .all(|i| !i.is_error()));
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
