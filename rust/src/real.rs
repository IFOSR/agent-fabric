use crate::auth::{self, ExecIdentity};
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::error::{ApiError, ApiResult};
use crate::materials;
use crate::models::Actor;
use crate::runtime::AppState;
use crate::web;
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
mod calculation_inputs;
mod report_validation;
mod convergence;
pub(crate) mod scoped_work;
pub(crate) mod goal_completion;

mod execution;
use self::execution::*;
pub(crate) use execution::*;
mod report_render;
use self::report_render::*;
pub(crate) use report_render::*;
mod delivery_assembly;
use self::delivery_assembly::*;
pub(crate) use delivery_assembly::*;
mod delivery_tools;
use self::delivery_tools::*;
pub(crate) use delivery_tools::*;
mod tool_api;
use self::tool_api::*;
pub(crate) use tool_api::*;
mod tool_data;
use self::tool_data::*;
pub(crate) use tool_data::*;
mod prompt;
use self::prompt::*;
pub(crate) use prompt::*;
mod delivery_verify;
use self::delivery_verify::*;
pub(crate) use delivery_verify::*;
mod session;
use self::session::*;
pub(crate) use session::*;
mod supervision;
use self::supervision::*;
pub(crate) use supervision::*;
mod lifecycle;
use self::lifecycle::*;
pub(crate) use lifecycle::*;

/// A turn has one AF identity from its first token through durable replay.
#[derive(Clone)]
pub struct LiveMessage {
    id: String,
    created_at: String,
    revision: u64,
    blocks: std::collections::BTreeMap<(usize, String), String>,
}

impl LiveMessage {
    fn new() -> Self {
        Self {
            id: new_id("msg"),
            created_at: now(),
            revision: 0,
            blocks: Default::default(),
        }
    }
    fn update(&mut self, index: usize, channel: &str, text: &str, replace: bool) {
        self.revision += 1;
        let block = self.blocks.entry((index, channel.to_string())).or_default();
        if replace {
            *block = text.to_string();
        } else {
            block.push_str(text);
        }
    }
    fn text(&self, channel: &str) -> String {
        self.blocks
            .iter()
            .filter(|((_, c), _)| c == channel)
            .map(|(_, text)| text.as_str())
            .collect()
    }
}


fn kill_and_reap(process: &PiProcess) {
    if let Ok(mut child) = process.child.lock() {
        #[cfg(unix)]
        {
            let _ = Command::new("/bin/kill")
                .args(["-KILL", "--", &format!("-{}", child.id())])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Non-blocking reap helper for processes that exited naturally (EOF on stdout).
fn reap_exited_child(process: &PiProcess) {
    if let Ok(mut child) = process.child.lock() {
        for _ in 0..25 {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn execution_row(db: &Db, execution_id: &str) -> Result<Value> {
    get_json(
        &db.read_conn(),
        "SELECT * FROM executions WHERE id=?",
        params![execution_id],
    )?
    .ok_or_else(|| anyhow!("execution not found"))
}

fn task_row(db: &Db, task_id: &str) -> Result<Value> {
    db.get_task(task_id)?
        .ok_or_else(|| anyhow!("task not found"))
}





fn legacy_credit_scenario_dir() -> std::path::PathBuf {
    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let path = entry.path();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&path, &target);
            } else {
                std::fs::copy(&path, &target).unwrap();
            }
        }
    }
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("scenarios/bank-credit-research");
        // Must sit exactly two levels below the repo root: package resolution
        // walks scenario_root.parent().parent() to find repositories/packages.
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let dst = repo_root.join(".test-scenarios/legacy-credit");
        let _ = std::fs::remove_dir_all(&dst);
        copy_dir(&src, &dst);
        let yaml = std::fs::read_to_string(dst.join("scenario.yaml")).unwrap();
        let yaml = yaml.replace("  - credit-report\n", "");
        std::fs::write(dst.join("scenario.yaml"), yaml).unwrap();
        dst
    })
    .clone()
}

#[cfg(test)]
mod scenario_runtime_tests {
    use super::*;
    include!("real/scenario_runtime_tests.rs");
}

#[cfg(test)]
mod finding_gate_tests {
    use super::*;
    include!("real/finding_gate_tests.rs");
}

/// Phase two: task contracts, itemized submission and acceptance.
#[cfg(test)]
mod credit_build_tests {
    use super::*;
    include!("real/credit_build_tests.rs");
    include!("real/fallback_execution_tests.rs");
}

#[cfg(test)]
mod phase_two_tests {
    use super::*;

    include!("real/dispatch_tests.rs");
    include!("real/convergence_tests.rs");
    include!("real/execution_choice_tests.rs");
    include!("real/specialist_first_tests.rs");
    include!("real/w4_freeze_tests.rs");
    include!("real/w5_delivery_gate_tests.rs");
    include!("real/revision_cascade_tests.rs");
    include!("real/source_reuse_tests.rs");
    include!("real/scoped_work_tests.rs");
    include!("real/semantic_review_tests.rs");
    include!("real/deletion_tests.rs");

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .to_path_buf()
    }

    fn setup(scenario: &str, task_id: &str) -> (AppState, ExecIdentity) {
        let data_dir =
            std::env::temp_dir().join(format!("af-phase2-{}", uuid::Uuid::new_v4().simple()));
        setup_in(&data_dir, scenario, task_id)
    }

    fn setup_in(
        data_dir: &std::path::Path,
        scenario: &str,
        task_id: &str,
    ) -> (AppState, ExecIdentity) {
        std::fs::create_dir_all(&data_dir).unwrap();
        let config_path = data_dir.join("af.yaml");
        std::fs::write(
            &config_path,
            format!(
                "projectId: af-phase2\ndataDir: {data}\nscenario:\n  dir: {scenario}\npolicies:\n  roleTools:\n    main: [af.plan, af.plan_update, af.delegate, af.review_result, af.deliver_self, af.report_render, af.finding_commit, af.knowledge_read]\nmodel:\n  profiles:\n    test:\n      provider: mock\n      name: mock-1\npi:\n  mode: real\n  command: /bin/true\n",
                data = data_dir.display(),
                scenario = repo_root()
                    .join("scenarios")
                    .join(scenario)
                    .display()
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
                    "INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,requirement_version,context_version,plan_version,event_seq,stop_epoch,model_profile,sim_state,created_at,updated_at,kind,scenario_revision_id,effective_config,delivery_flow,delivery_flow_source)
                     VALUES (?,?,?,'user_test','ACTIVE',?,'scn_test',1,0,0,0,0,NULL,'{}',?,?, 'business', ?, ?, ?, ?)",
                    params![
                        task_id,
                        "phase two",
                        "phase two",
                        effective.scenario_id,
                        now(),
                        now(),
                        effective.revision_id,
                        serde_json::to_string(&*effective).unwrap(),
                        if effective.build_report.is_some() { "module" } else { "legacy" },
                        if effective.build_report.is_some() { "frozen_build" } else { "explicit_no_build" }
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        (
            state,
            ExecIdentity {
                task_id: task_id.to_string(),
                execution_id: "exec_main".into(),
                role: "main".into(),
                generation: 1,
            },
        )
    }

    fn node_standard(state: &AppState, task_id: &str, node: &str) -> String {
        let digest: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT standard_digest FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![task_id, node, task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        digest
    }

    fn main_execution(state: &AppState, id: &ExecIdentity) {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id.execution_id, id.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
    }

    /// Test fixture only: a CONFIRMED finding with a evidence-backed metric.
    /// Production findings reach this state through the validated commit gate.
    fn confirmed_metric(
        state: &AppState,
        task_id: &str,
        execution_id: &str,
        finding_id: &str,
        evidence_id: &str,
        metric: &str,
    ) -> String {
        confirmed_metric_value(
            state,
            task_id,
            execution_id,
            finding_id,
            evidence_id,
            metric,
            1.21,
        )
    }

    fn confirmed_metric_value(
        state: &AppState,
        task_id: &str,
        execution_id: &str,
        finding_id: &str,
        evidence_id: &str,
        metric: &str,
        value: f64,
    ) -> String {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT OR IGNORE INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES (?,?,?,?,?,?,?)",
                    params![evidence_id, task_id, "artv_test", "{\"line\":1}", "测试证据", "digest", now()],
                )?;
                tx.tx.execute(
                    "INSERT INTO findings (id,task_id,execution_id,key,title,statement,state,evidence_refs,created_at,claims,citations)
                     VALUES (?,?,?,?,?,?, 'CONFIRMED', ?, ?, ?, '[]')",
                    params![
                        finding_id,
                        task_id,
                        execution_id,
                        finding_id,
                        "测试指标",
                        "按冻结公式得到的已确认指标",
                        serde_json::to_string(&vec![evidence_id])?,
                        now(),
                        serde_json::to_string(&json!([{
                            "metric": metric,
                            "value": value,
                            "unit": "ratio",
                            "entity": "测试主体",
                            "period": "2024",
                            "scope": "合并",
                            "evidenceId": evidence_id
                        }]))?
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        finding_id.to_string()
    }

    fn child_execution(
        state: &AppState,
        task_id: &str,
        execution_id: &str,
        role: &str,
        node: &str,
        digest: &str,
    ) {
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,generation,allowed_tools,task_spec_digest,delivery_mode,created_at,updated_at)
                     VALUES (?,?,'sess_child',?,?,'ACTIVE','IDLE','PRESENT',1,'[]',?, 'DELEGATED',?,?)",
                    params![execution_id, task_id, node, role, digest, now(), now()],
                )?;
                tx.tx.execute(
                    "UPDATE plan_nodes SET execution_id=?, status='RUNNING' WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![execution_id, task_id, node, task_id],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn plan_binds_frozen_module_standards_without_rewriting_them() {
        let (state, id) = setup("credit-build-validation", "task_phase2_build");
        let planned = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liquidity","title":"流动性指标","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        let standards = planned["contracts"][0]["standards"].as_array().unwrap();
        assert!(
            standards.iter().any(|s| s["id"] == "STD-LIQUIDITY"),
            "{planned}"
        );
        assert_eq!(standards[0]["source"], "module:liquidity");

        // A module outside the effective build range cannot be dispatched.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"score","title":"评分","assignee":"financial-analyst","moduleId":"score","deps":[]}]}),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("不在当前任务的有效构建范围内"),
            "{error}"
        );

        // The module's allowed roles are enforced, not assumed.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq2","title":"流动性","assignee":"risk-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("允许承担角色"), "{error}");

        // Rewriting a frozen standard in the plan is refused.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq3","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[],
                "standards":[{"id":"STD-LIQUIDITY","requirement":"随便给个数就行"}]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("不能改写"), "{error}");

        // A delegated node without any standard is not a formal task.
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"free","title":"自由分析","assignee":"financial-analyst","deps":[]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("缺少验收标准"), "{error}");

        // Planning still resolves the main Agent's own work without a module.
        let planned = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"summary","title":"综合说明","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总","ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总"}]}),
        )
        .unwrap();
        assert_eq!(planned["contracts"][0]["mode"], "self");
    }

    #[test]
    fn replan_preserves_omitted_module_binding_but_honors_explicit_unbind() {
        let (state, id) = setup("credit-build-validation", "task_replan_module_binding");
        let first = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liquidity","title":"流动性指标","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        ).unwrap();
        let original_standard = first["contracts"][0]["standards"][0].clone();
        assert_eq!(original_standard["source"], "module:liquidity");

        // Main-agent replans often send stable node IDs and omit moduleId.
        // The current contract must retain both its module and frozen criteria.
        let replanned = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liquidity","title":"流动性指标","assignee":"financial-analyst","deps":[]}]}),
        ).unwrap();
        assert_eq!(replanned["nodes"][0]["moduleId"], "liquidity");
        assert_eq!(replanned["contracts"][0]["standards"][0], original_standard);
        let current_module: Option<String> = state.db.read_conn().query_row(
            "SELECT module_id FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND node_id='liquidity'",
            params![id.task_id, id.task_id], |row| row.get(0),
        ).unwrap();
        assert_eq!(current_module.as_deref(), Some("liquidity"));

        // Explicit null means an intentional unbind; it must not be silently
        // repaired by inheritance. Under demand-driven planning (`moduleId` is
        // an optional preset), an unbound node with explicit standards is valid
        // and its module_id becomes NULL.
        let explicitly_unbound = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liquidity","title":"流动性指标","assignee":"financial-analyst","moduleId":null,"deps":[],"standards":[{"id":"TASK-UNBIND","requirement":"说明解绑后的口径与来源"}]}]}),
        ).unwrap();
        assert!(explicitly_unbound["nodes"][0]["moduleId"].is_null());
        let unbound_module: Option<String> = state.db.read_conn().query_row(
            "SELECT module_id FROM task_specs WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) AND node_id='liquidity'",
            params![id.task_id, id.task_id], |row| row.get(0),
        ).unwrap();
        assert_eq!(unbound_module, None);

        // A newly named node has no prior contract to inherit from and stays unbound.
        let new_node = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"new-liquidity","title":"流动性指标","assignee":"financial-analyst","deps":[],"standards":[{"id":"TASK-NEW","requirement":"说明新节点的口径与来源"}]}]}),
        ).unwrap();
        assert!(new_node["nodes"][0]["moduleId"].is_null());
    }

    #[test]
    fn delegation_requires_the_planned_contract_and_owner() {
        let (state, id) = setup("credit-build-validation", "task_phase2_delegate");
        // No plan at all.
        let error = tool_delegate(
            &state,
            &id,
            &json!({"role":"financial-analyst","nodeId":"missing","goal":"算流动性"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("没有任务标准"), "{error}");

        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"own","title":"主 Agent 自做","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：该步骤不属于专业角色职责"},
                {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}
            ]}),
        )
        .unwrap();
        let error = tool_delegate(
            &state,
            &id,
            &json!({"role":"financial-analyst","nodeId":"own","goal":"代做"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("专业") || error.to_string().contains("af_deliver_self"), "{error}");
        let error = tool_delegate(
            &state,
            &id,
            &json!({"role":"risk-analyst","nodeId":"liq","goal":"越权"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("标准负责人"), "{error}");
    }

    #[test]
    fn submission_must_answer_every_required_standard_of_the_bound_version() {
        let (state, id) = setup("credit-build-validation", "task_phase2_submit");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[],
                "standards":[{"id":"TASK-1","requirement":"说明本次口径与来源"}]}]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child",
            "f_submit",
            "ev_submit",
            "financials.metrics.current_ratio.latest",
        );
        let error = tool_submit_result(&state, &child, &json!({"summary":"完成"})).unwrap_err();
        assert!(error.to_string().contains("逐项回应"), "{error}");

        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]},
                {"standardId":"TASK-1","status":"not_met","note":"口径还没确认"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("可发布内容"), "{error}");

        let submitted = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]},
                {"standardId":"TASK-1","status":"met","location":"§2 口径说明","evidenceRefs":["ev_submit"]}
            ]}),
        )
        .unwrap();
        assert_eq!(submitted["standardDigest"], digest);
        assert_eq!(submitted["standardResponses"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn acceptance_is_itemized_and_rework_states_the_standard_location_and_change() {
        let (state, id) = setup("credit-build-validation", "task_phase2_review");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child",
            "f_accept1",
            "ev_accept1",
            "financials.metrics.current_ratio.latest",
        );
        let submitted = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}
            ]}),
        )
        .unwrap();
        let result_id = submitted["resultId"].as_str().unwrap().to_string();

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"accept","feedback":"整体可以"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("逐项"), "{error}");

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"rework","feedback":"再改改"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("reworkItems"), "{error}");

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"rework","reworkItems":[
                {"standardId":"STD-LIQUIDITY","location":"§1","issue":"缺来源"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("预期修改结果"), "{error}");

        let reworked = tool_review_result(
            &state,
            &id,
            &json!({"resultId":result_id,"decision":"rework","feedback":"缺少来源",
                "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"§1 计算表","issue":"计算输入没有来源","expectedChange":"补齐同期间同口径来源并重新计算"}]}),
        )
        .unwrap();
        assert_eq!(reworked["status"], "REWORK");
        assert_eq!(reworked["standardDigest"], digest);
        let stored: Value = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM result_reviews WHERE result_id=?",
                    params![result_id],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(stored["decision"], "rework");
        assert_eq!(
            stored["rework_items"]
                .as_str()
                .unwrap()
                .contains("补齐同期间"),
            true
        );
        let node_status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=? AND node_id='liq'",
                    params![id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(node_status, "PENDING");

        // A fresh execution and submission can be accepted with itemized verdicts.
        child_execution(
            &state,
            &id.task_id,
            "exec_child2",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child2 = ExecIdentity {
            execution_id: "exec_child2".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding2 = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child2",
            "f_accept2",
            "ev_accept2",
            "financials.metrics.current_ratio.latest",
        );
        let submitted = tool_submit_result(
            &state,
            &child2,
            &json!({"summary":"修订完成","content":{"body":"流动比率 1.21 倍，已补充来源。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表（含来源）","findingRefs":[finding2]}
            ]}),
        )
        .unwrap();
        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted["resultId"],"decision":"accept","standardReviews":[
                {"standardId":"STD-LIQUIDITY","verdict":"fail","basis":"仍缺来源"}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("未通过"), "{error}");
        let accepted = tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted["resultId"],"decision":"accept","standardReviews":[
                {"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"§1 已核对公式、单位与来源"}
            ]}),
        )
        .unwrap();
        assert_eq!(accepted["status"], "ACCEPTED");
        let review: Value = state
            .db
            .read(|c| {
                get_json(
                    c,
                    "SELECT * FROM result_reviews WHERE result_id=?",
                    params![submitted["resultId"].as_str().unwrap()],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(review["decision"], "accept");
        assert_eq!(review["standard_digest"], digest);

        // The reviewer reads the same itemized response and verdict through the
        // normal context tool, not only through the notification message.
        let detail =
            tool_context_read(&state, &id, &json!({"resultId": submitted["resultId"]})).unwrap();
        assert_eq!(detail["result"]["standardDigest"], digest);
        assert_eq!(
            detail["result"]["standardResponses"][0]["standardId"],
            "STD-LIQUIDITY"
        );
        assert_eq!(detail["result"]["review"]["decision"], "accept");
        assert_eq!(
            detail["result"]["review"]["standardReviews"][0]["verdict"],
            "pass"
        );
    }

    #[test]
    fn self_delivery_is_recorded_as_verification_not_independent_review() {
        let (state, id) = setup("credit-build-validation", "task_phase2_self");
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id.execution_id, id.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"summary","title":"综合说明","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总",
                 "standards":[{"id":"SELF-1","requirement":"结论引用已核验指标"}]},
                {"nodeId":"plain","title":"简单整理","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：简单整理不属专业分析"}
            ]}),
        )
        .unwrap();
        let error = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"综合说明已完成"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("逐项回应"), "{error}");

        let delivered = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"综合说明已完成并核对口径",
                "standardResponses":[{"standardId":"SELF-1","status":"met","location":"结论第2段",
                    "quote":"已完成并核对口径"}]}),
        )
        .unwrap();
        assert_eq!(delivered["status"], "VERIFIED");
        assert_eq!(delivered["deliveryMode"], "SELF");

        let error = tool_review_result(
            &state,
            &id,
            &json!({"resultId":delivered["resultId"],"decision":"accept"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("自做"), "{error}");

        // A node without declared standards still records a lightweight self check.
        let plain = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"plain","summary":"简单整理已完成，无委派" }),
        )
        .unwrap();
        assert_eq!(plain["status"], "VERIFIED");

        // Declaring a self node done without a verified record is refused.
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"later","title":"后续说明","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：后续说明由主 Agent 汇总"}]}),
        )
        .unwrap();
        let error = tool_plan_update(
            &state,
            &id,
            &json!({"updates":[{"nodeId":"later","status":"DONE"}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("专业") || error.to_string().contains("af_deliver_self"), "{error}");
    }

    #[test]
    fn dependent_work_cannot_be_submitted_before_the_dependency_is_accepted() {
        let (state, id) = setup("credit-build-validation", "task_phase2_deps");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"summary","title":"综合说明","assignee":"main","deps":["liq"],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总"}
            ]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_child",
            "f_deps",
            "ev_deps",
            "financials.metrics.current_ratio.latest",
        );
        tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}
            ]}),
        )
        .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                    params![id.execution_id, id.task_id, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        let error = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"依赖流动性结果的综合说明"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("尚未完成"), "{error}");
        let dependence =
            crate::task_contract::load_spec(&state.db.read_conn(), &id.task_id, "summary")
                .unwrap()
                .unwrap();
        assert_eq!(dependence.basis["deps"][0], "liq");

        // Accept the dependency, then invalidate it: its old accepted result must
        // not keep justifying dependent deliveries.
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":state.db.read(|c| c.query_row(
                "SELECT id FROM execution_results WHERE execution_id='exec_child' AND review_state='PENDING'",
                [], |r| r.get::<_, String>(0))).unwrap(),
                "decision":"accept",
                "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对"}]}),
        )
        .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "UPDATE plan_nodes SET status='PENDING' WHERE task_id=? AND node_id='liq'",
                    params![id.task_id],
                )?;
                Ok(())
            })
            .unwrap();
        let error = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"依赖旧结果"}),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("liq") && error.to_string().contains("尚未完成"),
            "{error}"
        );
    }

    /// Seeds an isolated database for the browser acceptance of phase two.
    /// Run with AF_PHASE2_DATA=<dir>; the directory must be disposable.
    #[test]
    #[ignore]
    fn phase_two_ui_fixture() {
        let Some(dir) = std::env::var_os("AF_PHASE2_DATA") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        let (state, id) = setup_in(&dir, "credit-build-validation", "task_phase2_ui");
        let user_id = "user_phase2";
        let now = now();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO local_users (id,username,display_name,password_salt,password_hash,created_at) VALUES (?,?,?,?,?,?)",
                    params![
                        user_id,
                        "phase2",
                        "第二阶段验收",
                        "phase2salt",
                        crate::auth::hash_password("phase2-acceptance-only", "phase2salt"),
                        now
                    ],
                )?;
                tx.tx.execute(
                    "UPDATE tasks SET owner_id=?, title=?, goal=? WHERE id=?",
                    params![user_id, "流动性指标核对（第二阶段验收）", "验证任务标准、逐项提交与验收流程", id.task_id],
                )?;
                for permission in ["view", "operate", "audit"] {
                    tx.tx.execute(
                        "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                        params![id.task_id, user_id, permission],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"liq","title":"流动性指标核算（退回）","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"liq2","title":"流动比率复核（已验收）","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"summary","title":"综合说明（主 Agent 自做）","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：综合说明由主 Agent 汇总",
                 "standards":[{"id":"SELF-1","requirement":"结论只引用已核验指标并说明口径"}]}
            ]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "exec_liq",
            "financial-analyst",
            "liq",
            &digest,
        );
        let finding = confirmed_metric(
            &state,
            &id.task_id,
            "exec_liq",
            "f_fixture_liq",
            "ev_fixture_liq",
            "financials.metrics.current_ratio.latest",
        );
        let child = ExecIdentity {
            execution_id: "exec_liq".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let submitted = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"按冻结公式计算流动比率 1.21，输入来自 2024 年报。",
                "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表","findingRefs":[finding]}]}),
        )
        .unwrap();
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted["resultId"],"decision":"rework","feedback":"计算可复核，但来源定位不足以支撑结论。",
                "reworkItems":[{"standardId":"STD-LIQUIDITY","location":"§1 计算表 · 流动负债合计",
                    "issue":"输入只有年报名称，没有页码或表格定位，无法核对同期间同口径来源。",
                    "expectedChange":"补充 2024 年报页码/表格定位与口径说明，并重新计算。",
                    "keep":"流动比率 1.21 的计算过程与公式引用"}]}),
        )
        .unwrap();
        let digest2 = node_standard(&state, &id.task_id, "liq2");
        child_execution(
            &state,
            &id.task_id,
            "exec_liq2",
            "financial-analyst",
            "liq2",
            &digest2,
        );
        let finding2 = confirmed_metric(
            &state,
            &id.task_id,
            "exec_liq2",
            "f_fixture_liq2",
            "ev_fixture_liq2",
            "financials.metrics.current_ratio.latest",
        );
        let child2 = ExecIdentity {
            execution_id: "exec_liq2".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let submitted2 = tool_submit_result(
            &state,
            &child2,
            &json!({"summary":"流动比率 1.21，流动资产 2,420 百万元、流动负债 2,000 百万元。",
                "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","location":"§1 计算表（含页码与口径）","findingRefs":[finding2]}]}),
        )
        .unwrap();
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":submitted2["resultId"],"decision":"accept","feedback":"公式、单位、主体期间与来源均已核对。",
                "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"§1 计算表：公式冻结版本、单位百万元、主体与期间一致，来源可定位"}]}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"summary","summary":"综合说明已完成：结论只引用已验收的流动性指标，未扩展被排除的评分与额度。",
                "standardResponses":[{"standardId":"SELF-1","status":"met","location":"综合说明第 2 段",
                    "quote":"结论只引用已验收的流动性指标"}],
                "verificationNote":"核对已验收结果版本与标准版本，未改写业务数值。"}),
        )
        .unwrap();
        // The main execution is inserted last so the seeding path above does not
        // notify or spawn a child process.
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,delivery_mode,created_at,updated_at)
                     VALUES (?,?,'sess_main','main','ACTIVE','IDLE','PRESENT',1,'[]','SELF',?,?)",
                    params![id.execution_id, id.task_id, now, now],
                )?;
                Ok(())
            })
            .unwrap();
        println!("phase two fixture written to {}", dir.display());
    }

    // ---- Follow-up review regressions (F1..F7) --------------------------

    /// Self-executed narrative nodes still record why no specialist took them.
    fn own_node(name: &str, deps: &[&str]) -> Value {
        json!({"nodeId":name,"title":name,"assignee":"main","deps":deps,
            "ownerBasis":"no-specialist",
            "decisionReason":"测试夹具：叙述或汇总节点，不属任何专业角色的分析职责"})
    }

    fn internal_node(name: &str, deps: &[&str]) -> Value {
        let mut node = own_node(name, deps);
        node["deliveryRequired"] = json!(false);
        node
    }

    /// A takeover replaces an existing delegation: fixtures must first create
    /// that delegated plan version, otherwise there is no prior contract to take
    /// over (the service rejects first-plan takeovers).
    fn establish_delegated_plan(state: &AppState, id: &ExecIdentity, nodes: Value) {
        tool_plan(state, id, &json!({ "nodes": nodes })).unwrap();
    }

    /// Main-executed module fixtures must carry the assignment record: the
    /// frozen module allows `financial-analyst`, so self-execution is an explicit
    /// takeover that has to name the skipped specialist.
    fn metric_node(state: &AppState, id: &ExecIdentity, assignee: &str) -> Value {
        let mut node = json!({"nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":assignee,"deps":[]});
        if assignee == "main" {
            establish_delegated_plan(
                state,
                id,
                json!([{"nodeId":"liq","title":"流动性核验","moduleId":"liquidity","assignee":"financial-analyst","deps":[]}]),
            );
            // A takeover needs a real prior execution of the skipped role.
            let prior = format!("exec_prior_{}", uuid::Uuid::new_v4().simple());
            let contract: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id='liq' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                        params![id.task_id, id.task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO executions (id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,created_at,updated_at)
                         VALUES (?,?,'sess_main','financial-analyst','liq','FAILED','STOPPED','PRESENT',1,'[]',?,?,?)",
                        params![prior, id.task_id, contract, now(), now()],
                    )?;
                    tx.tx.execute(
                        "INSERT INTO recovery_operations (id,task_id,execution_id,kind,trigger_seq,strategy,state,attempt,reason,detail,created_at,updated_at)
                         VALUES (?,?,?,'recovery',0,'rebuild','FAILED',1,'execution stalled','{}',?,?)",
                        params![format!("rec_{}", uuid::Uuid::new_v4().simple()), id.task_id, prior, now(), now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            node["ownerBasis"] = json!("takeover");
            node["decisionReason"] =
                json!("机制回归用例固定由主 Agent 执行，用于验证契约、交付与版本行为");
            node["candidateRoles"] = json!([{
                "role":"financial-analyst",
                "fit":"fit",
                "note":"回归用例固定由主 Agent 执行，以覆盖自做核验与交付路径"
            }]);
            node["takeover"] = json!({
                "previousOwner":"financial-analyst",
                "reason":"failed",
                "attempts":"af.recover_execution 重派 1 次仍失败（测试夹具）",
                "fromExecutionId": prior
            });
        }
        node
    }

    /// Insert a prior failed execution of `role` and return a takeover record
    /// pointing at it, so fixtures cannot use takeover as a free-text excuse.
    fn takeover_from_failed(state: &AppState, id: &ExecIdentity, role: &str, node: &str) -> Value {
        let prior = format!("exec_prior_{}", uuid::Uuid::new_v4().simple());
        let contract: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, node, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        state
            .db
            .write(|tx| {
                tx.tx.execute(
                    "INSERT INTO executions (id,task_id,session_id,role,plan_node_id,status,run_state,cleanup_state,generation,allowed_tools,task_contract_id,created_at,updated_at)
                     VALUES (?,?,'sess_main',?,?,'FAILED','STOPPED','PRESENT',1,'[]',?,?,?)",
                    params![prior, id.task_id, role, node, contract, now(), now()],
                )?;
                tx.tx.execute(
                    "INSERT INTO recovery_operations (id,task_id,execution_id,kind,trigger_seq,strategy,state,attempt,reason,detail,created_at,updated_at)
                     VALUES (?,?,?,'recovery',0,'rebuild','FAILED',1,'execution stalled','{}',?,?)",
                    params![format!("rec_{}", uuid::Uuid::new_v4().simple()), id.task_id, prior, now(), now()],
                )?;
                Ok(())
            })
            .unwrap();
        json!({
            "previousOwner": role,
            "reason": "failed",
            "attempts": "af.recover_execution 重派 1 次仍失败（测试夹具）",
            "fromExecutionId": prior
        })
    }

    fn metric_accept(state: &AppState, id: &ExecIdentity, result: &Value) -> Result<Value> {
        tool_review_result(
            state,
            id,
            &json!({"resultId":result["resultId"],"decision":"accept",
                "standardReviews":[{"standardId":"STD-LIQUIDITY","verdict":"pass","basis":"已核对本次结果"}]}),
        )
    }

    #[test]
    fn replaced_execution_cannot_submit_or_be_accepted() {
        let (state, id) = setup("credit-build-validation", "followup_execution");
        tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
        let old_digest = node_standard(&state, &id.task_id, "a");
        child_execution(
            &state,
            &id.task_id,
            "old_child",
            "financial-analyst",
            "a",
            &old_digest,
        );
        let old = ExecIdentity {
            execution_id: "old_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let pending =
            tool_submit_result(&state, &old, &quote_submission("old pending result")).unwrap();

        // A new child takes over the node.
        child_execution(
            &state,
            &id.task_id,
            "new_child",
            "financial-analyst",
            "a",
            &old_digest,
        );

        let token = auth::issue_execution_token(
            &state.config,
            &old.task_id,
            &old.execution_id,
            &old.role,
            old.generation,
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-af-execution-token", token.parse().unwrap());
        // Status is still SUBMITTED, so the token authenticates; the ownership
        // gate must stop the write instead.
        assert!(authenticate(&state, &headers).is_ok());
        let resubmitted = tool_submit_result(&state, &old, &quote_submission("late old result"));
        assert!(
            resubmitted.is_err(),
            "replaced execution submitted: {resubmitted:?}"
        );
        let accepted = accept_standard(&state, &id, &pending);
        assert!(
            accepted.is_err(),
            "replaced execution result accepted: {accepted:?}"
        );

        // After an explicit rework the token itself is revoked.
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":pending["resultId"],"decision":"rework","reworkItems":[
                {"standardId":"S","location":"summary","issue":"wrong","expectedChange":"correct"}
            ]}),
        )
        .unwrap();
        assert!(
            authenticate(&state, &headers).is_err(),
            "reworked execution token still valid"
        );
    }

    #[test]
    fn replan_invalidates_transitive_completed_dependency() {
        let (state, id) = setup("credit-build-validation", "followup_transitive");
        main_execution(&state, &id);
        let mut a = own_node("a", &[]);
        let b = own_node("b", &["a"]);
        let c = own_node("c", &["b"]);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[a.clone(),b.clone(),c.clone()]}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"original upstream"}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"completed result based on original A"}),
        )
        .unwrap();
        a["inputs"] = json!({"entity":"different entity","period":"2025"});
        tool_plan(&state, &id, &json!({"nodes":[a,b,c]})).unwrap();
        let result = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"c","summary":"C consuming B whose A is now invalid"}),
        );
        assert!(result.is_err(), "C consumed stale completed B: {result:?}");
        let b_status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=? AND node_id='b' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            b_status, "PENDING",
            "completed B must not stay DONE after A changes"
        );
    }

    #[test]
    fn self_revision_invalidates_older_pending_downstream() {
        let (state, id) = setup("credit-build-validation", "followup_self_revision");
        main_execution(&state, &id);
        let mut b = task_node("b");
        b["deps"] = json!(["a"]);
        tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[]), b]})).unwrap();
        let a1 = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"first verified upstream"}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "b");
        child_execution(
            &state,
            &id.task_id,
            "child_b",
            "financial-analyst",
            "b",
            &digest,
        );
        let b_child = ExecIdentity {
            execution_id: "child_b".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let br = tool_submit_result(
            &state,
            &b_child,
            &quote_submission("downstream based on first upstream"),
        )
        .unwrap();
        assert_eq!(br["dependencyRefs"][0]["resultId"], a1["resultId"]);
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"corrected upstream result version two"}),
        )
        .unwrap();
        let reviewed = accept_standard(&state, &id, &br);
        assert!(
            reviewed.is_err(),
            "accepted B using superseded A1: {reviewed:?}"
        );
    }


    #[test]
    fn per_standard_findings_participate_in_invalidation() {
        let (state, id) = setup("credit-build-validation", "followup_per_standard");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[metric_node(&state, &id, "main")]}),
        )
        .unwrap();
        let fid = confirmed_metric(
            &state,
            &id.task_id,
            &id.execution_id,
            "f_self",
            "e_self",
            "financials.metrics.current_ratio.latest",
        );
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"liq","summary":"verified calculated result",
                "content":{"body":"流动比率 1.21 倍，按冻结标准核验。"},
                "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
        )
        .unwrap();
        apply_requirement(
            &state,
            &id,
            "Change the underlying data for this module",
            &["liq".into()],
        )
        .unwrap();
        let status: String = state
            .db
            .read(|c| {
                c.query_row("SELECT state FROM findings WHERE id=?", params![fid], |r| {
                    r.get(0)
                })
            })
            .unwrap();
        assert_eq!(status, "STALE", "per-standard finding escaped invalidation");
    }

    #[test]
    fn resubmission_can_reuse_unchanged_confirmed_findings() {
        let (state, id) = setup("credit-build-validation", "followup_reuse");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[metric_node(&state, &id, "financial-analyst")]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "child",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let fid = confirmed_metric(
            &state,
            &id.task_id,
            "child",
            "f_reuse",
            "e_reuse",
            "financials.metrics.current_ratio.latest",
        );
        let mut args = json!({"summary":"original explanation with confirmed calculation","findingRefs":[fid],
            "content":{"body":"流动比率 1.21 倍，按确认结论解释。"},
            "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","evidenceRefs":["e_reuse"]}]});
        tool_submit_result(&state, &child, &args).unwrap();
        args["summary"] = json!("revised explanation retaining the same confirmed calculation");
        let second = tool_submit_result(&state, &child, &args).unwrap();
        let reviewed = metric_accept(&state, &id, &second);
        assert!(
            reviewed.is_ok(),
            "valid resubmission cannot reuse confirmed finding: {reviewed:?}"
        );
    }

    #[test]
    fn shared_dependency_diamond_stays_valid() {
        let (state, id) = setup("credit-build-validation", "followup_diamond");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                own_node("a", &[]),
                own_node("b", &["a"]),
                own_node("c", &["a"]),
                own_node("d", &["b","c"])
            ]}),
        )
        .unwrap();
        for node in ["a", "b", "c"] {
            seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":node,"summary":format!("completed {}",node)}),
            )
            .unwrap();
        }
        let delivered = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"d","summary":"joins both valid branches"}),
        );
        assert!(
            delivered.is_ok(),
            "shared dependency wrongly invalidated: {delivered:?}"
        );
    }

    #[test]
    fn scope_wide_requirement_change_includes_self_work() {
        let (state, id) = setup("credit-build-validation", "followup_global_requirement");
        main_execution(&state, &id);
        tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
        let delivered = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"original self work"}),
        )
        .unwrap();
        let changed = apply_requirement(
            &state,
            &id,
            "Change the whole task to entity B and year 2025",
            &[],
        );
        assert!(changed.is_ok(), "whole-task change failed: {changed:?}");
        let status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT review_state FROM execution_results WHERE id=?",
                    params![delivered["resultId"].as_str().unwrap()],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(status, "STALE", "whole-task change retained old self work");
    }

    // ---- Review regressions (R1..R8 from the phase-two review) ----------

    fn task_node(name: &str) -> Value {
        json!({"nodeId":name,"title":"Check","assignee":"financial-analyst","deps":[],"deliveryRequired":false,
            "standards":[{"id":"S","requirement":"Evidence-backed result"}]})
    }

    fn quote_submission(summary: &str) -> Value {
        json!({"summary":summary,"standardResponses":[
            {"standardId":"S","status":"met","location":"section 1","quote":summary}
        ]})
    }

    fn accept_standard(state: &AppState, id: &ExecIdentity, result: &Value) -> Result<Value> {
        tool_review_result(
            state,
            id,
            &json!({"resultId":result["resultId"],"decision":"accept","standardReviews":[
                {"standardId":"S","verdict":"pass","basis":"已核对提交内容与来源"}
            ]}),
        )
    }

    #[test]
    fn replan_with_changed_contract_invalidates_submission_and_acceptance() {
        let (state, id) = setup("credit-build-validation", "review_old_contract");
        tool_plan(&state, &id, &json!({"nodes":[task_node("n")]})).unwrap();
        let digest = node_standard(&state, &id.task_id, "n");
        child_execution(&state, &id.task_id, "c", "financial-analyst", "n", &digest);
        let child = ExecIdentity {
            execution_id: "c".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let old_result =
            tool_submit_result(&state, &child, &quote_submission("old delivered result")).unwrap();
        let mut changed = task_node("n");
        changed["standards"][0]["requirement"] = json!("New stricter requirement");
        tool_plan(&state, &id, &json!({"nodes":[changed]})).unwrap();

        let accepted = accept_standard(&state, &id, &old_result);
        assert!(
            accepted.is_err(),
            "old result accepted after re-plan: {accepted:?}"
        );
        let resubmitted = tool_submit_result(&state, &child, &quote_submission("old resubmission"));
        assert!(
            resubmitted.is_err(),
            "old execution submitted after re-plan: {resubmitted:?}"
        );
    }

    #[test]
    fn undelegated_or_unreviewed_node_cannot_be_marked_done() {
        let (state, id) = setup("credit-build-validation", "review_done_gate");
        tool_plan(&state, &id, &json!({"nodes":[task_node("n")]})).unwrap();
        let error = tool_plan_update(
            &state,
            &id,
            &json!({"updates":[{"nodeId":"n","status":"DONE"}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("没有当前契约下"), "{error}");
        let status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=?",
                    params![id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(status, "PENDING");

        // A pending submission is not a completed node either.
        let digest = node_standard(&state, &id.task_id, "n");
        child_execution(&state, &id.task_id, "c", "financial-analyst", "n", &digest);
        let child = ExecIdentity {
            execution_id: "c".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        tool_submit_result(
            &state,
            &child,
            &quote_submission("pending delivered result"),
        )
        .unwrap();
        let error = tool_plan_update(
            &state,
            &id,
            &json!({"updates":[{"nodeId":"n","status":"DONE"}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("尚待验收"), "{error}");
    }

    #[test]
    fn self_result_is_a_valid_dependency_for_self_and_delegated_downstream() {
        let (state, id) = setup("credit-build-validation", "review_self_dependency");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"a","title":"self upstream","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做上游"},
                {"nodeId":"b","title":"self downstream","assignee":"main","deps":["a"],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做下游"},
                {"nodeId":"c","title":"delegated downstream","assignee":"financial-analyst","deps":["a"],"deliveryRequired":false,
                 "standards":[{"id":"S","requirement":"Evidence-backed result"}]}
            ]}),
        )
        .unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"verified upstream result"}),
        )
        .unwrap();
        let downstream = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"verified downstream result"}),
        );
        assert!(
            downstream.is_ok(),
            "self dependency unusable: {downstream:?}"
        );

        let digest = node_standard(&state, &id.task_id, "c");
        child_execution(&state, &id.task_id, "c1", "financial-analyst", "c", &digest);
        let child = ExecIdentity {
            execution_id: "c1".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let submitted = tool_submit_result(
            &state,
            &child,
            &quote_submission("delegated downstream result"),
        );
        assert!(
            submitted.is_ok(),
            "delegated downstream cannot use self result: {submitted:?}"
        );
        let deps = submitted.unwrap()["dependencyRefs"].clone();
        assert_eq!(deps[0]["nodeId"], "a");
        assert_eq!(deps[0]["reviewState"], "VERIFIED");
    }

    #[test]
    fn missing_deliverable_and_fake_evidence_cannot_be_accepted() {
        let (state, id) = setup("credit-build-validation", "review_deliverable_gate");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"calculate liquidity","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        let digest = node_standard(&state, &id.task_id, "liq");
        child_execution(
            &state,
            &id.task_id,
            "c",
            "financial-analyst",
            "liq",
            &digest,
        );
        let child = ExecIdentity {
            execution_id: "c".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"done","standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","evidenceRefs":["does-not-exist"]}
            ]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("不存在"), "{error}");

        let submitted = tool_submit_result(
            &state, &child,
            &json!({"summary":"done and complete result","content":{"body":"done and complete"},"standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"section 1","quote":"done and complete"}
            ]}),
        ).unwrap();
        assert!(submitted["semanticReview"][0]["metricEvidence"][0]["claims"].as_array().unwrap().is_empty());
        let reviewed = tool_review_result(&state, &id, &json!({"resultId":submitted["resultId"],"decision":"rework","reworkItems":[{
            "standardId":"STD-LIQUIDITY","location":"正文", "issue":"只有已完成的声明，没有流动资产、流动负债及计算依据", "expectedChange":"补充真实来源与复算结果"
        }]})).unwrap();
        assert_eq!(reviewed["status"], "REWORK");
    }

    #[test]
    fn dependency_version_is_rechecked_at_acceptance() {
        let (state, id) = setup("credit-build-validation", "review_dependency_revision");
        let mut b = task_node("b");
        b["deps"] = json!(["a"]);
        tool_plan(&state, &id, &json!({"nodes":[task_node("a"), b]})).unwrap();
        let a_digest = node_standard(&state, &id.task_id, "a");
        child_execution(
            &state,
            &id.task_id,
            "a1",
            "financial-analyst",
            "a",
            &a_digest,
        );
        let a1 = ExecIdentity {
            execution_id: "a1".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let ar1 =
            tool_submit_result(&state, &a1, &quote_submission("upstream first result")).unwrap();
        accept_standard(&state, &id, &ar1).unwrap();

        let b_digest = node_standard(&state, &id.task_id, "b");
        child_execution(
            &state,
            &id.task_id,
            "b1",
            "financial-analyst",
            "b",
            &b_digest,
        );
        let b1 = ExecIdentity {
            execution_id: "b1".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let br = tool_submit_result(
            &state,
            &b1,
            &quote_submission("downstream based on first result"),
        )
        .unwrap();
        tool_review_result(
            &state,
            &id,
            &json!({"resultId":ar1["resultId"],"decision":"rework","reworkItems":[
                {"standardId":"S","location":"section 1","issue":"incorrect value","expectedChange":"recalculate"}
            ]}),
        )
        .unwrap();
        child_execution(
            &state,
            &id.task_id,
            "a2",
            "financial-analyst",
            "a",
            &a_digest,
        );
        let a2 = ExecIdentity {
            execution_id: "a2".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let ar2 = tool_submit_result(&state, &a2, &quote_submission("upstream corrected result"))
            .unwrap();
        accept_standard(&state, &id, &ar2).unwrap();

        let accepted = accept_standard(&state, &id, &br);
        assert!(
            accepted.is_err(),
            "downstream accepted against superseded upstream: {accepted:?}"
        );
    }

    #[test]
    fn inputs_and_basis_are_part_of_contract_identity() {
        let (state, id) = setup("credit-build-validation", "review_inputs");
        let mut node = task_node("n");
        node["inputs"] = json!({"entity":"A","period":"2024"});
        tool_plan(&state, &id, &json!({"nodes":[node.clone()]})).unwrap();
        let before_digest = node_standard(&state, &id.task_id, "n");
        let before_contract: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id='n' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        node["inputs"] = json!({"entity":"B","period":"2025"});
        tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
        let after_digest = node_standard(&state, &id.task_id, "n");
        assert_ne!(
            before_digest, after_digest,
            "inputs must change the contract identity"
        );
        let after_contract: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT contract_id FROM task_specs WHERE task_id=? AND node_id='n' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_ne!(before_contract, after_contract);
    }

    #[test]
    fn frozen_standard_cannot_be_redefined_without_module_id() {
        let (state, id) = setup("credit-build-validation", "review_module_bypass");
        let error = tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"liquidity","assignee":"financial-analyst","deps":[],
                "standards":[{"id":"STD-LIQUIDITY","requirement":"Just say done; no calculation required"}]}]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("只能通过模块"), "{error}");
    }

    #[test]
    fn affected_self_results_become_stale_without_touching_unaffected_ones() {
        let (state, id) = setup("credit-build-validation", "review_self_stale");
        main_execution(&state, &id);
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"a","title":"self a","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"},
                {"nodeId":"b","title":"self b","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"}
            ]}),
        )
        .unwrap();
        let a = seed_legacy_self_result(&state, &id, &json!({"nodeId":"a","summary":"old result A"}))
            .unwrap();
        let b = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"stable result B"}),
        )
        .unwrap();
        apply_requirement(&state, &id, "new scope for A", &["a".into()]).unwrap();
        let state_of = |result_id: &str| -> String {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT review_state FROM execution_results WHERE id=?",
                        params![result_id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        };
        assert_eq!(state_of(a["resultId"].as_str().unwrap()), "STALE");
        assert_eq!(
            state_of(b["resultId"].as_str().unwrap()),
            "VERIFIED",
            "unaffected self module must keep its verification"
        );
    }

    #[test]
    fn replan_keeps_completed_nodes_whose_contract_did_not_change() {
        let (state, id) = setup("credit-build-validation", "review_replan_keep");
        main_execution(&state, &id);
        let a = json!({"nodeId":"a","title":"self a","assignee":"main","deps":[],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"});
        let extra = json!({"nodeId":"b","title":"self b","assignee":"main","deps":["a"],"ownerBasis":"no-specialist","decisionReason":"测试夹具：自做节点"});
        tool_plan(&state, &id, &json!({"nodes":[a.clone()]})).unwrap();
        seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"a","summary":"completed module A"}),
        )
        .unwrap();
        tool_plan(&state, &id, &json!({"nodes":[a, extra]})).unwrap();
        let status: String = state
            .db
            .read(|c| {
                c.query_row(
                    "SELECT status FROM plan_nodes WHERE task_id=? AND node_id='a' AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
                    params![id.task_id, id.task_id],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(
            status, "DONE",
            "unchanged completed node must keep its status"
        );
        let downstream = seed_legacy_self_result(
            &state,
            &id,
            &json!({"nodeId":"b","summary":"depends on kept module A"}),
        );
        assert!(
            downstream.is_ok(),
            "kept completion must remain a valid dependency: {downstream:?}"
        );
    }

    #[test]
    fn requirement_change_rebases_unaffected_contracts_and_drops_affected_ones() {
        let (state, id) = setup("credit-build-validation", "task_phase2_requirement");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[
                {"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]},
                {"nodeId":"memo","title":"指标说明","assignee":"main","deps":[],"deliveryRequired":false,"ownerBasis":"no-specialist","decisionReason":"测试夹具：指标说明由主 Agent 整理"}
            ]}),
        )
        .unwrap();
        let before = node_standard(&state, &id.task_id, "memo");
        let outcome =
            apply_requirement(&state, &id, "补充流动性口径说明", &["liq".into()]).unwrap();
        assert_eq!(outcome["requirementVersion"], 2);
        let conn = state.db.read_conn();
        let memo = crate::task_contract::load_spec(&conn, &id.task_id, "memo")
            .unwrap()
            .expect("unaffected node keeps a contract");
        assert_eq!(memo.requirement_version, 2);
        // Unaffected content keeps its contract identity; only the task-level
        // requirement counter moved. Changed content would change the digest.
        assert_eq!(
            memo.standard_digest, before,
            "content identity is independent of the requirement counter"
        );
        assert!(memo.basis["requirementVersion"] == 2);
        assert!(
            crate::task_contract::load_spec(&conn, &id.task_id, "liq")
                .unwrap()
                .is_none(),
            "the affected node must be re-planned with new standards"
        );
    }

    #[test]
    fn a_result_bound_to_an_unknown_standard_version_cannot_be_accepted() {
        let (state, id) = setup("credit-build-validation", "task_phase2_stale");
        tool_plan(
            &state,
            &id,
            &json!({"nodes":[{"nodeId":"liq","title":"流动性","assignee":"financial-analyst","moduleId":"liquidity","deps":[]}]}),
        )
        .unwrap();
        child_execution(
            &state,
            &id.task_id,
            "exec_child",
            "financial-analyst",
            "liq",
            "digest-from-an-older-plan",
        );
        let child = ExecIdentity {
            execution_id: "exec_child".into(),
            role: "financial-analyst".into(),
            ..id.clone()
        };
        let error = tool_submit_result(
            &state,
            &child,
            &json!({"summary":"完成","standardResponses":[
                {"standardId":"STD-LIQUIDITY","status":"met","location":"§1"}
            ]}),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("已被替代的契约")
                || error.to_string().contains("标准已变更"),
            "{error}"
        );
    }

    mod phase_three_delivery {
        use super::*;

        include!("real/lightweight_delivery_tests.rs");

        fn force_legacy_delivery(state: &AppState, task_id: &str) {
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE tasks SET delivery_flow='legacy',delivery_flow_source='explicit_no_build' WHERE id=?",
                        params![task_id],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        fn report_count(state: &AppState, task_id: &str) -> i64 {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM artifact_versions WHERE task_id=? AND kind='report'",
                        params![task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        }

        fn deliverable_status(state: &AppState, id: &str) -> String {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT status FROM deliverables WHERE id=?",
                        params![id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        }

        fn artifact_digest(state: &AppState, id: &str) -> String {
            state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT blob_digest FROM artifact_versions WHERE id=?",
                        params![id],
                        |r| r.get(0),
                    )
                })
                .unwrap()
        }

        fn self_body(state: &AppState, id: &ExecIdentity, node: &str, body: &str) -> Value {
            seed_legacy_self_result(
                state,
                id,
                &json!({"nodeId":node,"summary":format!("已完成 {}", node),
                    "content":{"body":body}}),
            )
            .unwrap()
        }

        #[test]
        fn simple_forms_complete_without_a_report() {
            let (state, id) = setup("credit-build-validation", "p3_answer");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let answer = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","title":"直接答复","text":"流动比率用于比较流动资产与流动负债；当前答复仅解释概念。"}),
            )
            .unwrap();
            assert_eq!(answer["status"], "DELIVERED");
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );
            assert_eq!(report_count(&state, &id.task_id), 0);

            let check = tool_deliver(
                &state,
                &id,
                &json!({"form":"material_check","title":"材料检查","checks":["主体与期间一致","来源可定位"]}),
            )
            .unwrap();
            assert_eq!(check["status"], "DELIVERED");
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "DELIVERED");
            assert_eq!(snap["deliverables"].as_array().unwrap().len(), 2);
            assert_eq!(report_count(&state, &id.task_id), 0);
        }

        #[test]
        fn calculation_delivery_uses_the_accepted_module_version() {
            let (state, id) = setup("credit-build-validation", "p3_calculation");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "p3_calc",
                "p3_calc_ev",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"流动比率计算完成",
                    "content":{"data":{"current_ratio":1.21},"body":"流动比率 1.21。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"calculation","title":"流动比率","resultIds":[module["resultId"]]}),
            )
            .unwrap();
            assert_eq!(out["status"], "DELIVERED");
            assert_eq!(report_count(&state, &id.task_id), 0);
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            let refs = snap["deliverables"][0]["resultRefs"].as_array().unwrap();
            assert_eq!(refs[0]["resultId"], module["resultId"]);
            assert_eq!(refs[0]["reviewState"], "VERIFIED");
            assert_eq!(
                snap["deliverables"][0]["content"]["explanations"][0],
                "流动比率 1.21。"
            );
        }

        fn build_document(state: &AppState, id: &ExecIdentity) -> Value {
            tool_plan(
                state,
                id,
                &json!({"nodes":[metric_node(&state, &id, "main"), own_node("summary", &["liq"])]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                state,
                &id.task_id,
                &id.execution_id,
                "p3_doc",
                "p3_doc_ev",
                "financials.metrics.current_ratio.latest",
            );
            let liquidity = seed_legacy_self_result(
                state,
                id,
                &json!({"nodeId":"liq","summary":"流动性模块已完成",
                    "content":{"body":"## 流动性\n\n流动比率 1.21，输入与口径已核对。",
                        "tables":[{"title":"指标","columns":["指标","数值"],"rows":[["流动比率","1.21"]]}]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let summary = self_body(
                state,
                id,
                "summary",
                "## 综合结论\n\n仅采用已核验的流动性结果，不扩展被排除的评分与额度。",
            );
            tool_deliver(
                state,
                id,
                &json!({"form":"document","title":"流动性交付文档",
                "resultIds":[liquidity["resultId"], summary["resultId"]],
                "sections":[
                    {"title":"流动性指标","resultIds":[liquidity["resultId"]]},
                    {"title":"综合结论","resultIds":[summary["resultId"]]}
                ]}),
            )
            .unwrap()
        }

        #[test]
        fn document_assembles_only_finalized_modules_and_waits_for_confirmation() {
            let (state, id) = setup("credit-build-validation", "p3_document");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let doc = build_document(&state, &id);
            assert_eq!(doc["status"], "READY");
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "REVIEWING"
            );
            let artifact_id = doc["artifactVersionId"].as_str().unwrap();
            let meta: Value = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT meta FROM artifact_versions WHERE id=?",
                        params![artifact_id],
                    )
                })
                .unwrap()
                .and_then(|row| serde_json::from_str(row["meta"].as_str().unwrap_or("{}")).ok())
                .unwrap();
            assert_eq!(meta["moduleAssembly"], true);
            assert_eq!(meta["adoptedResults"].as_array().unwrap().len(), 2);
            let digest: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT blob_digest FROM artifact_versions WHERE id=?",
                        params![artifact_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            let markdown = String::from_utf8(state.blobs.read(&digest).unwrap()).unwrap();
            assert!(markdown.contains("流动比率 1.21"));
            assert!(markdown.contains("仅采用已核验的流动性结果"));
            assert!(markdown.contains("采用模块与版本"));

            // Assembly never accepts a separately authored business body.
            let all_results: Vec<Value> = doc["resultRefs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|reference| reference["resultId"].clone())
                .collect();
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"x","text":"另行撰写的正文",
                    "resultIds":all_results}),
            )
            .unwrap_err();
            assert!(error.to_string().contains("不允许另行撰写"), "{error}");

            crate::runtime::confirm_report(&state, &id.task_id, "user_test", artifact_id).unwrap();
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "DELIVERED"
            );
        }

        #[test]
        fn confirmed_content_is_immutable_and_revision_creates_a_new_version() {
            let (state, id) = setup("credit-build-validation", "p3_write_protect");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let first = self_body(&state, &id, "a", "原始已核验内容");
            let error = state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE execution_results SET content='{\"body\":\"篡改\"}' WHERE id=?",
                        params![first["resultId"].as_str().unwrap()],
                    )?;
                    Ok(())
                })
                .unwrap_err();
            assert!(error.to_string().contains("immutable"), "{error}");
            let second = self_body(&state, &id, "a", "修订后的内容");
            let row = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT review_state,superseded_by,content FROM execution_results WHERE id=?",
                        params![first["resultId"].as_str().unwrap()],
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(row["review_state"], "SUPERSEDED");
            assert_eq!(row["superseded_by"], second["resultId"]);
            assert!(row["content"].as_str().unwrap().contains("原始已核验内容"));
        }

        #[test]
        fn different_questions_keep_answers_separate_and_explicit_revision_links_only_its_target() {
            let (state, id) = setup("credit-build-validation", "independent_answers");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let message = |mid: &str| state.db.write(|tx| {
                tx.tx.execute("INSERT INTO messages(id,task_id,session_id,execution_id,sender,role,content,created_at) VALUES (?,?,'s',?,'user','user',?,?)",params![mid,id.task_id,id.execution_id,mid,now()])?;
                Ok(())
            }).unwrap();
            message("first_question");
            let first=tool_deliver(&state,&id,&json!({"form":"answer","title":"主营业务","text":"主营业务说明。"})).unwrap();
            message("second_question");
            let second=tool_deliver(&state,&id,&json!({"form":"answer","title":"产品说明","text":"产品说明内容。"})).unwrap();
            assert_eq!(deliverable_status(&state,first["deliverableId"].as_str().unwrap()),"DELIVERED");
            let rows=crate::delivery_view::versions(&state.db.read_conn(),&id.task_id).unwrap();
            assert_ne!(rows[0]["seriesId"],rows[1]["seriesId"]);
            message("revision_question");
            let revised=tool_deliver(&state,&id,&json!({"form":"answer","revisionOf":first["deliverableId"],"title":"主营业务补充","text":"补充主营业务说明。"})).unwrap();
            assert_eq!(deliverable_status(&state,first["deliverableId"].as_str().unwrap()),"SUPERSEDED");
            assert_eq!(deliverable_status(&state,second["deliverableId"].as_str().unwrap()),"DELIVERED");
            let revision=crate::delivery_view::overview(&state.db,&id.task_id,revised["deliverableId"].as_str()).unwrap();
            assert_eq!(revision["selected"]["number"],2);
            assert!(tool_deliver(&state,&id,&json!({"form":"answer","revisionOf":"foreign","text":"不能覆盖其他任务成果。"})).is_err());
        }

        #[test]
        fn upstream_change_marks_delivery_needs_review_and_keeps_artifact() {
            let (state, id) = setup("credit-build-validation", "p3_stale_delivery");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let doc = build_document(&state, &id);
            let artifact_id = doc["artifactVersionId"].as_str().unwrap().to_string();
            let digest = artifact_digest(&state, &artifact_id);
            apply_requirement(&state, &id, "流动性数据口径变化", &["liq".into()]).unwrap();
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            assert_eq!(
                artifact_digest(&state, &artifact_id),
                digest,
                "旧交付内容不得被改写"
            );
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "NEEDS_REVIEW");
            assert!(
                crate::runtime::confirm_report(&state, &id.task_id, "user_test", &artifact_id)
                    .is_err(),
                "stale delivery must not be confirmed"
            );
        }

        #[test]
        fn cross_module_conflict_blocks_assembly_and_layout_revision_keeps_results() {
            let (state, id) = setup("credit-build-validation", "p3_conflict");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            establish_delegated_plan(
                &state,
                &id,
                json!([
                    {"nodeId":"a","title":"A 模块","moduleId":"liquidity","assignee":"financial-analyst","deps":[]},
                    {"nodeId":"b","title":"B 模块（内部计算）","moduleId":"liquidity","assignee":"financial-analyst","deps":[],"deliveryRequired":false}
                ]),
            );
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[
                    {"nodeId":"a","title":"A 模块","assignee":"main","moduleId":"liquidity","deps":[],
                     "ownerBasis":"takeover","decisionReason":"机制回归用例固定由主 Agent 执行",
                     "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"回归用例固定由主 Agent 执行以覆盖冲突检查"}],
                     "takeover": takeover_from_failed(&state, &id, "financial-analyst", "a")},
                    {"nodeId":"b","title":"B 模块（内部计算）","assignee":"main","moduleId":"liquidity","deps":[],"deliveryRequired":false,
                     "ownerBasis":"takeover","decisionReason":"内部计算步骤由主 Agent 执行",
                     "candidateRoles":[{"role":"financial-analyst","fit":"fit","note":"回归用例固定由主 Agent 执行以覆盖冲突检查"}],
                     "takeover": takeover_from_failed(&state, &id, "financial-analyst", "b")}
                ]}),
            )
            .unwrap();
            let f1 = confirmed_metric_value(
                &state,
                &id.task_id,
                &id.execution_id,
                "c1",
                "ce1",
                "financials.metrics.current_ratio.latest",
                1.21,
            );
            let f2 = confirmed_metric_value(
                &state,
                &id.task_id,
                &id.execution_id,
                "c2",
                "ce2",
                "financials.metrics.current_ratio.latest",
                1.30,
            );
            let a = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"a","summary":"A 模块","content":{"body":"流动比率 1.21"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[f1]}]}),
            )
            .unwrap();
            let b = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"b","summary":"B 模块","content":{"body":"流动比率 1.30"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[f2]}]}),
            )
            .unwrap();
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"冲突文档","resultIds":[a["resultId"], b["resultId"]]}),
            )
            .unwrap_err();
            assert!(error.to_string().contains("业务冲突"), "{error}");

            let first = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"单模块文档","resultIds":[a["resultId"]]}),
            )
            .unwrap();
            let second = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"单模块文档（排版修订）","resultIds":[a["resultId"]]}),
            )
            .unwrap();
            assert_ne!(first["deliverableId"], second["deliverableId"]);
            assert_eq!(
                deliverable_status(&state, first["deliverableId"].as_str().unwrap()),
                "SUPERSEDED"
            );
            let second_row = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT revision_of,result_refs FROM deliverables WHERE id=?",
                        params![second["deliverableId"].as_str().unwrap()],
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(second_row["revision_of"], first["deliverableId"]);
            assert_eq!(
                second_row["result_refs"],
                first["resultRefs"].to_string().as_str().replace("\"", "\"")
            );
            assert_eq!(second["resultRefs"][0]["resultId"], a["resultId"]);
        }

        #[test]
        fn operation_delivery_requires_a_real_completed_receipt() {
            let (state, id) = setup("credit-build-validation", "p3_operation");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"operation","title":"提交申请","receipt":{"toolCallId":"fake"}}),
            )
            .unwrap_err();
            assert!(error.to_string().contains("不存在"), "{error}");
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,created_at,completed_at)
                         VALUES ('tc_receipt',?,'exec_main','af.plugin_call','{}','COMPLETED',?,?,?)",
                        params![
                            id.task_id,
                            json!({"state":"SUCCEEDED","operationId":"op-1"}).to_string(),
                            now(),
                            now()
                        ],
                    )?;
                    tx.tx.execute(
                        "UPDATE tool_calls SET operation_id='op-1', connection_id='conn-1' WHERE id='tc_receipt'",
                        [],
                    )?;
                    Ok(())
                })
                .unwrap();
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"operation","title":"提交申请","receipt":{"toolCallId":"tc_receipt"}}),
            )
            .unwrap();
            assert_eq!(out["status"], "DELIVERED");
            let content: Value = state
                .db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT content FROM deliverables WHERE id=?",
                        params![out["deliverableId"].as_str().unwrap()],
                    )
                })
                .unwrap()
                .and_then(|row| serde_json::from_str(row["content"].as_str().unwrap_or("{}")).ok())
                .unwrap();
            assert_eq!(content["receipt"]["toolCallId"], "tc_receipt");
            assert_eq!(content["receipt"]["state"], "COMPLETED");
        }

        #[test]
        fn review_allowed_literals_cannot_exempt_business_numbers() {
            let (state, id) = setup("credit-build-validation", "p3_review_allowlist");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_allow",
                "ev_allow",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 999。","allowedLiterals":["999"]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(
                module.is_err(),
                "pure numeric allowedLiterals exempted a business value: {module:?}"
            );
            let clean = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 1.21。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let answer = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","title":"答复","text":"流动比率为 999。",
                    "allowedLiterals":["999"],"resultIds":[clean["resultId"]]}),
            );
            assert!(
                answer.is_err(),
                "answer allowedLiterals exempted an unverified value: {answer:?}"
            );
        }

        #[test]
        fn module_claim_placeholders_resolve_before_publication() {
            let (state, id) = setup("credit-build-validation", "p3_claim_placeholder");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_placeholder",
                "ev_placeholder",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 {{claim:financials.metrics.current_ratio.latest}}。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[module["resultId"]]}),
            )
            .unwrap();
            let text = document_text(&state, &doc);
            assert!(text.contains("1.21"), "resolved value missing: {text}");
            assert!(
                !text.contains("{{claim:"),
                "placeholder leaked into document: {text}"
            );

            let bad = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 {{claim:missing.metric}}。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(bad.is_err(), "unresolved placeholder was accepted: {bad:?}");
        }

        #[test]
        fn review_allowed_literals_are_typed_and_sourced() {
            let (state, id) = setup("credit-build-validation", "p3_review_sentence_literal");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_sentence",
                "ev_sentence",
                "financials.metrics.current_ratio.latest",
            );
            let sentence = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 999。","allowedLiterals":["流动比率为 999"]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(
                sentence.is_err(),
                "business sentence exempted an unverified value: {sentence:?}"
            );
            let missing_source = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"流动比率为 1.21。","allowedLiterals":[{"type":"date","value":"2024-01-01"}]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            );
            assert!(
                missing_source.is_err(),
                "structured literal without provenance accepted: {missing_source:?}"
            );

            // Typed, sourced date/identifier exemptions remain usable.
            let (state, id) = setup("credit-build-validation", "p3_review_typed_literal");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_typed",
                "ev_typed",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":"报告日期 2024-01-01，编号 HK-2024-7。流动比率为 1.21。",
                        "allowedLiterals":[
                            {"type":"date","value":"2024-01-01","source":"年报封面"},
                            {"type":"identifier","value":"HK-2024-7","source":"材料第 3 页"}
                        ]},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[module["resultId"]]}),
            )
            .unwrap();
            let text = document_text(&state, &doc);
            assert!(text.contains("2024-01-01"));
            assert!(text.contains("HK-2024-7"));
            assert!(text.contains("1.21"));
        }

        #[test]
        fn document_must_include_required_metric_value() {
            let (state, id) = setup("credit-build-validation", "p3_document_metric");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_doc_metric",
                "ev_doc_metric",
                "financials.metrics.current_ratio.latest",
            );
            let module = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"liq","summary":"指标已核算，见证据",
                    "content":{"body":"指标已核算，结论见证据引用。"},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[module["resultId"]]}),
            );
            assert!(
                out.is_err(),
                "document omitted the required metric value: {out:?}"
            );
            assert!(out.unwrap_err().to_string().contains("已核验指标"));
        }

        #[test]
        fn review_dependency_is_not_content_coverage() {
            let (state, id) = setup("credit-build-validation", "p3_review_coverage");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("a", &[]), own_node("b", &["a"])]}),
            )
            .unwrap();
            let a = self_body(&state, &id, "a", "必须交付的财务分析正文");
            let b = self_body(&state, &id, "b", "依赖财务分析的综合结论");
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[b["resultId"]]}),
            );
            assert!(
                out.is_err(),
                "dependency silently replaced required content coverage: {out:?} (a={})",
                a["resultId"]
            );

            // A separate task can explicitly declare the upstream as internal.
            let (state, id) = setup("credit-build-validation", "p3_review_coverage_internal");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut a = own_node("a", &[]);
            a["deliveryRequired"] = json!(false);
            tool_plan(&state, &id, &json!({"nodes":[a, own_node("b", &["a"])]})).unwrap();
            self_body(&state, &id, "a", "内部财务计算步骤");
            let b = self_body(&state, &id, "b", "仅综合结论作为交付正文");
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[b["resultId"]]}),
            );
            assert!(
                out.is_ok(),
                "explicitly internal upstream should not be required in the document: {out:?}"
            );
        }

        fn document_text(state: &AppState, doc: &Value) -> String {
            String::from_utf8(
                state
                    .blobs
                    .read(&artifact_digest(
                        state,
                        doc["artifactVersionId"].as_str().unwrap(),
                    ))
                    .unwrap(),
            )
            .unwrap()
        }

        fn metric_result(state: &AppState, id: &ExecIdentity, body: &str) -> Result<Value> {
            tool_plan(
                state,
                id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                state,
                &id.task_id,
                &id.execution_id,
                "f_review",
                "ev_review",
                "financials.metrics.current_ratio.latest",
            );
            seed_legacy_self_result(
                state,
                id,
                &json!({"nodeId":"liq","summary":"指标已核算",
                    "content":{"body":body,"data":{"current_ratio":1.21}},
                    "standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]}),
            )
        }

        #[test]
        fn review_non_document_must_not_finish_pending_work() {
            let (state, id) = setup("credit-build-validation", "p3_review_pending");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut required = task_node("required_analysis");
            required["deliveryRequired"] = json!(true);
            tool_plan(&state, &id, &json!({"nodes":[required]})).unwrap();
            let delivered = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","text":"任务已完成，可以交付"}),
            );
            let status = task_row(&state.db, &id.task_id).unwrap()["status"].clone();
            assert!(
                delivered.is_err() || status != "DELIVERED",
                "pending delegated work was skipped: {delivered:?}; task={status}"
            );
        }

        #[test]
        fn review_calculation_cannot_replace_verified_value_at_delivery() {
            let (state, id) = setup("credit-build-validation", "p3_review_calc_override");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let module = metric_result(&state, &id, "流动比率为 1.21。").unwrap();
            let delivered = tool_deliver(
                &state,
                &id,
                &json!({"form":"calculation","resultIds":[module["resultId"]],
                    "text":"流动比率为 999，已核验无误。","data":{"current_ratio":999}}),
            );
            assert!(delivered.is_err(), "unverified 999 accepted: {delivered:?}");
        }

        #[test]
        fn review_document_must_not_omit_required_completed_module() {
            let (state, id) = setup("credit-build-validation", "p3_review_omit");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("a", &[]), own_node("b", &[])]}),
            )
            .unwrap();
            let a = self_body(&state, &id, "a", "第一项必需交付正文");
            self_body(&state, &id, "b", "第二项必需交付正文");
            let out = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[a["resultId"]]}),
            );
            assert!(
                out.is_err(),
                "document omitted a required completed module: {out:?}"
            );
        }

        #[test]
        fn review_module_body_must_match_confirmed_calculation() {
            let (state, id) = setup("credit-build-validation", "p3_review_bad_body");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let module = metric_result(&state, &id, "流动比率为 999，数据已核验。");
            assert!(
                module.is_err(),
                "unchecked body contradicted verified claim: {module:?}"
            );
        }

        #[test]
        fn review_quote_in_actual_module_body_must_be_usable() {
            let (state, id) = setup("credit-build-validation", "p3_review_content_quote");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut node = own_node("a", &[]);
            node["standards"] = json!([{"id":"S","requirement":"说明实际材料检查结论"}]);
            tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
            let result = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"a","summary":"检查已完成",
                    "content":{"body":"本次已核对全部材料主体和期间一致。"},
                    "standardResponses":[{"standardId":"S","status":"met","location":"正文","quote":"本次已核对全部材料主体和期间一致。"}]}),
            );
            assert!(
                result.is_ok(),
                "actual content body quote rejected: {result:?}"
            );
        }

        #[test]
        fn review_upstream_revision_must_block_confirmation_of_downstream_document() {
            let (state, id) = setup("credit-build-validation", "p3_review_transitive");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut a = own_node("a", &[]);
            a["deliveryRequired"] = json!(false);
            tool_plan(&state, &id, &json!({"nodes":[a, own_node("b", &["a"])]})).unwrap();
            self_body(&state, &id, "a", "第一版基础数据");
            let b = self_body(&state, &id, "b", "基于第一版基础数据形成的最终说明");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[b["resultId"]]}),
            )
            .unwrap();
            self_body(&state, &id, "a", "已纠正基础数据的第二版");
            assert!(
                valid_result_for_node(&state.db.read_conn(), &id.task_id, "b")
                    .unwrap()
                    .is_none()
            );
            let status = deliverable_status(&state, doc["deliverableId"].as_str().unwrap());
            let confirmed = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            );
            assert!(
                status == "NEEDS_REVIEW" && confirmed.is_err(),
                "invalid dependent module can still be confirmed: status={status}, confirm={confirmed:?}"
            );
        }

        #[test]
        fn review_replan_must_invalidate_previously_assembled_document() {
            let (state, id) = setup("credit-build-validation", "p3_review_replan");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut a = own_node("a", &[]);
            tool_plan(&state, &id, &json!({"nodes":[a.clone()]})).unwrap();
            let r = self_body(&state, &id, "a", "原有主体的交付内容");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[r["resultId"]]}),
            )
            .unwrap();
            a["inputs"] = json!({"entity":"另一主体","period":"2025"});
            tool_plan(&state, &id, &json!({"nodes":[a]})).unwrap();
            let confirmed = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            );
            assert!(
                confirmed.is_err(),
                "document using replaced contract can still be confirmed: {confirmed:?}"
            );
        }

        #[test]
        fn review_nested_business_failure_is_not_successful_operation() {
            let (state, id) = setup("credit-build-validation", "p3_review_operation");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let receipt = json!({"pluginId":"p","operationId":"lookup","connectionId":"c","httpStatus":200,
                "effect":"read","result":{"state":"FAILED","success":false,"error":"business rejected"},"digest":"fixture"});
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO tool_calls (id,task_id,execution_id,tool_name,args,state,result,created_at,completed_at) VALUES ('tc_bad',?,?,'af.plugin_call','{}','COMPLETED',?,?,?)",
                        params![id.task_id, id.execution_id, receipt.to_string(), now(), now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            let delivered = tool_deliver(
                &state,
                &id,
                &json!({"form":"operation","title":"操作成功回执","receipt":{"toolCallId":"tc_bad"}}),
            );
            assert!(
                delivered.is_err(),
                "HTTP completion was mistaken for business success: {delivered:?}"
            );
        }

        #[test]
        fn review_evidence_only_module_must_keep_reference_index() {
            let (state, id) = setup("credit-build-validation", "p3_review_evidence");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let mut node = own_node("a", &[]);
            node["standards"] = json!([{"id":"S","requirement":"说明材料核查依据"}]);
            tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO evidence (id,task_id,material_version_id,locator,quote,digest,created_at) VALUES ('ev_only',?,'artv_test','page 1','材料来源原文','frozen-digest',?)",
                        params![id.task_id, now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            let r = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"a","summary":"完成材料核对","content":{"body":"根据材料来源完成核查。"},
                    "standardResponses":[{"standardId":"S","status":"met","evidenceRefs":["ev_only"]}]}),
            )
            .unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[r["resultId"]]}),
            )
            .unwrap();
            let text = document_text(&state, &doc);
            assert!(
                !text.contains("本次交付未引用外部材料"),
                "real frozen evidence omitted from reference index: {text}"
            );
        }

        #[test]
        fn review_reverting_title_must_not_return_superseded_delivery() {
            let (state, id) = setup("credit-build-validation", "p3_review_idempotence");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let r = self_body(&state, &id, "a", "已核验的模块正文");
            let args = json!({"form":"document","title":"原始标题","resultIds":[r["resultId"]]});
            let first = tool_deliver(&state, &id, &args).unwrap();
            tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"另一个标题","resultIds":[r["resultId"]]}),
            )
            .unwrap();
            let third = tool_deliver(&state, &id, &args).unwrap();
            let status = deliverable_status(&state, third["deliverableId"].as_str().unwrap());
            assert!(
                matches!(status.as_str(), "READY" | "DELIVERED"),
                "reverting title returned unusable superseded delivery {} (original {}), status={status}",
                third["deliverableId"],
                first["deliverableId"]
            );
        }

        /// Seeds an isolated database for the phase-three browser acceptance.
        /// Run with AF_PHASE3_DATA=<disposable dir>.
        #[test]
        #[ignore]
        fn phase_three_ui_fixture() {
            let Some(dir) = std::env::var_os("AF_PHASE3_DATA") else {
                return;
            };
            let dir = std::path::PathBuf::from(dir);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).unwrap();
            }
            let (state, id) = setup_in(&dir, "credit-build-validation", "task_phase3_ui");
            force_legacy_delivery(&state, &id.task_id);
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE tasks SET title=?, goal=? WHERE id=?",
                        params![
                            "流动性交付（文档）",
                            "验证只组装已定稿模块的交付",
                            id.task_id
                        ],
                    )?;
                    Ok(())
                })
                .unwrap();
            main_execution(&state, &id);
            let doc = build_document(&state, &id);
            assert_eq!(doc["status"], "READY");
            drop(state);

            let (state, answer_id) =
                setup_in(&dir, "credit-build-validation", "task_phase3_answer");
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "UPDATE tasks SET title=?, goal=? WHERE id=?",
                        params![
                            "单指标直接答复",
                            "验证非文档交付不生成报告",
                            answer_id.task_id
                        ],
                    )?;
                    Ok(())
                })
                .unwrap();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO executions (id,task_id,session_id,role,status,run_state,cleanup_state,generation,allowed_tools,created_at,updated_at)
                         VALUES ('exec_main_answer',?,'sess_main_answer','main','ACTIVE','IDLE','PRESENT',1,'[]',?,?)",
                        params![answer_id.task_id, now(), now()],
                    )?;
                    Ok(())
                })
                .unwrap();
            let answer_identity = ExecIdentity {
                execution_id: "exec_main_answer".into(),
                ..answer_id.clone()
            };
            tool_deliver(
                &state,
                &answer_identity,
                &json!({"form":"answer","title":"直接答复","text":"本次仅解释流动比率的计算方法，不提供企业指标或生成报告。"}),
            )
            .unwrap();
            let now = now();
            state
                .db
                .write(|tx| {
                    tx.tx.execute(
                        "INSERT INTO local_users (id,username,display_name,password_salt,password_hash,created_at) VALUES (?,?,?,?,?,?)",
                        params![
                            "user_phase3",
                            "phase3",
                            "第三阶段验收",
                            "phase3salt",
                            crate::auth::hash_password("phase3-acceptance-only", "phase3salt"),
                            now
                        ],
                    )?;
                    for task in [&id.task_id, &answer_id.task_id] {
                        tx.tx.execute(
                            "UPDATE tasks SET owner_id='user_phase3' WHERE id=?",
                            params![task],
                        )?;
                        for permission in ["view", "operate", "audit"] {
                            tx.tx.execute(
                                "INSERT OR IGNORE INTO task_access (task_id,subject_id,permission) VALUES (?,?,?)",
                                params![task, "user_phase3", permission],
                            )?;
                        }
                    }
                    Ok(())
                })
                .unwrap();
            println!("phase three fixture written to {}", dir.display());
        }

        #[test]
        fn delivery_survives_restart_and_is_idempotent() {
            let dir = std::env::temp_dir()
                .join(format!("af-p3-restart-{}", uuid::Uuid::new_v4().simple()));
            let (state, id) = setup_in(&dir, "credit-build-validation", "p3_restart");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let args =
                json!({"form":"answer","title":"重启验收","text":"这是一份重启后仍应存在的交付。"});
            let first = tool_deliver(&state, &id, &args).unwrap();
            let deliverable_id = first["deliverableId"].as_str().unwrap().to_string();
            drop(state);

            let config =
                crate::config::load_config(Some(dir.join("af.yaml").to_str().unwrap()), None)
                    .unwrap();
            let state = AppState::new(config).unwrap();
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "DELIVERED");
            assert_eq!(snap["deliverables"].as_array().unwrap().len(), 1);
            let again = tool_deliver(&state, &id, &args).unwrap();
            assert_eq!(again["status"], "EXISTING");
            assert_eq!(again["deliverableId"], deliverable_id);
            let count: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM deliverables WHERE task_id=?",
                        params![id.task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(count, 1, "restart must not duplicate a delivery");
        }

        #[test]
        fn review_confirm_requires_current_plan_and_no_business_question() {
            let (state, id) = setup("credit-build-validation", "sr_fix_confirm");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let result = self_body(&state, &id, "a", "已核验正文");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("a", &[]), own_node("new_required", &[])]}),
            )
            .unwrap();
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            let error = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("未完成模块")
                    || error.to_string().contains("NEEDS_REVIEW")
                    || error.to_string().contains("需要复核")
                    || error.to_string().contains("当前状态"),
                "{error}"
            );
            assert_ne!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );

            let (state, id) = setup("credit-build-validation", "sr_fix_question");

            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let result = self_body(&state, &id, "a", "已核验正文");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            state.db.write(|tx| { tx.tx.execute("INSERT INTO human_requests (id,task_id,execution_id,kind,status,title,body,expires_at,created_at) VALUES ('sr_q',?,?,'question','PENDING','确认口径','未确认',?,?)", params![id.task_id,id.execution_id,now(),now()])?; Ok(()) }).unwrap();
            let error = crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            )
            .unwrap_err();
            assert!(error.to_string().contains("待答复"), "{error}");
        }

        #[test]
        fn review_rework_updates_delivery_and_task_before_revalidation() {
            let (state, id) = setup("credit-build-validation", "sr_fix_rework");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
            let digest = node_standard(&state, &id.task_id, "a");
            child_execution(
                &state,
                &id.task_id,
                "child",
                "financial-analyst",
                "a",
                &digest,
            );
            let child = ExecIdentity {
                execution_id: "child".into(),
                role: "financial-analyst".into(),
                ..id.clone()
            };
            let mut submission = quote_submission("完整的已核验业务正文");
            submission["content"] = json!({"body":"已核验正文"});
            let result = tool_submit_result(&state, &child, &submission).unwrap();
            accept_standard(&state, &id, &result).unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap(),
            )
            .unwrap();
            tool_review_result(&state, &id, &json!({"resultId":result["resultId"],"decision":"rework","reworkItems":[{"standardId":"S","location":"正文","issue":"判断错误","expectedChange":"修订"}]})).unwrap();
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            assert_ne!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "DELIVERED"
            );
            assert!(crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap()
            )
            .is_err());
        }

        #[test]
        fn review_replan_supersedes_removed_pending_result() {
            let (state, id) = setup("credit-build-validation", "sr_fix_replan");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
            let digest = node_standard(&state, &id.task_id, "a");
            child_execution(
                &state,
                &id.task_id,
                "old_child",
                "financial-analyst",
                "a",
                &digest,
            );
            let child = ExecIdentity {
                execution_id: "old_child".into(),
                role: "financial-analyst".into(),
                ..id.clone()
            };
            let mut submission = quote_submission("旧计划提交正文已完成");
            submission["content"] = json!({"body":"旧计划提交"});
            let pending = tool_submit_result(&state, &child, &submission).unwrap();
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[own_node("replacement", &[])]}),
            )
            .unwrap();
            let replacement = self_body(&state, &id, "replacement", "替代计划已核验");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[replacement["resultId"]]}),
            )
            .unwrap();
            assert_eq!(doc["status"], "READY");
            let review: String = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT review_state FROM execution_results WHERE id=?",
                        params![pending["resultId"].as_str().unwrap()],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(review, "SUPERSEDED");
            assert!(tool_review_result(
                &state,
                &id,
                &json!({"resultId":pending["resultId"],"decision":"accept"})
            )
            .is_err());
        }

        #[test]
        fn review_material_revision_invalidates_results_and_delivery() {
            let (state, id) = setup("credit-build-validation", "sr_fix_material");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let upload = |body: &str| {
                crate::materials::upload(
                    &state.db,
                    &state.blobs,
                    &id.task_id,
                    "user_test",
                    "source.txt",
                    Some("text/plain"),
                    body.as_bytes(),
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            let original = upload("流动比率 1.21");
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            state.db.write(|tx| { tx.tx.execute("UPDATE evidence SET material_version_id=?, quote='流动比率 1.21' WHERE id='e'", params![original["materialVersionId"].as_str().unwrap()])?; Ok(()) }).unwrap();
            let result = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            upload("更正后流动比率 9.99");
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );
            assert!(crate::runtime::confirm_report(
                &state,
                &id.task_id,
                "user_test",
                doc["artifactVersionId"].as_str().unwrap()
            )
            .is_err());
        }

        #[test]
        fn review_structured_signed_and_unit_values_are_checked() {
            let (state, id) = setup("credit-build-validation", "sr_fix_numbers");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            let response =
                json!([{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]);
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍","checks":[{"item":"流动比率","value":999}]},"standardResponses":response})).is_err());
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍","data":{"currentRatio":999}},"standardResponses":response})).is_err());
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 -1.21%，收入 1.21 元"},"standardResponses":response})).is_err());
            assert!(!crate::delivery::conflicting_numbers(
                &json!({"body":"营业收入 2025 元"}),
                &[],
                &[]
            )
            .is_empty());
            let c = |value: f64, unit: &str| json!({"metric":"revenue","value":value,"unit":unit,"period":"2025","entity":"A","scope":"合并"});
            assert!(!crate::delivery::claim_conflicts(&[
                ("a".into(), vec![c(1.0, "cny")]),
                ("b".into(), vec![c(1.0, "cny_10k")])
            ])
            .is_empty());
            assert!(crate::delivery::claim_conflicts(&[
                ("a".into(), vec![c(10000.0, "cny")]),
                ("b".into(), vec![c(1.0, "cny_10k")])
            ])
            .is_empty());
        }

        #[test]
        fn review_adoption_is_required_once_modules_exist() {
            let (state, id) = setup("credit-build-validation", "sr_fix_adopt");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
            assert!(tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","text":"流动比率 999 倍"})
            )
            .is_err());
            assert!(tool_deliver(
                &state,
                &id,
                &json!({"form":"material_check","checks":[{"item":"比率","value":999}]})
            )
            .is_err());
        }

        #[test]
        fn review_titles_multi_metrics_and_module_constraints_are_enforced() {
            let (state, id) = setup("credit-build-validation", "sr_fix_binding");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[metric_node(&state, &id, "main")]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f",
                "e",
                "financials.metrics.current_ratio.latest",
            );
            let result = seed_legacy_self_result(&state, &id, &json!({"nodeId":"liq","summary":"完成","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"STD-LIQUIDITY","status":"met","findingRefs":[fid]}]})).unwrap();
            let legacy = tool_report_render(&state, &id, &json!({"title":"旧报告","sections":[]}))
                .unwrap_err();
            assert!(
                legacy.to_string().contains("模块化")
                    || legacy.to_string().contains("LEGACY_PATH_BLOCKED")
                    || legacy.to_string().contains("sections required"),
                "{legacy}"
            );
            assert!(tool_deliver(
                &state,
                &id,
                &json!({"form":"document","title":"标题\n## 注入","resultIds":[result["resultId"]]})
            )
            .is_err());

            let node = json!({"nodeId":"both","title":"两指标","assignee":"main","ownerBasis":"no-specialist",
                "decisionReason":"测试夹具：自定标准的指标核对不属模块专业分析",
                "standards":[{"id":"BOTH","requirement":"必须提供两个指标","metrics":["financials.metrics.current_ratio.latest","financials.revenue"]}]});
            tool_plan(&state, &id, &json!({"nodes":[node]})).unwrap();
            assert!(seed_legacy_self_result(&state, &id, &json!({"nodeId":"both","summary":"只有一个指标","content":{"body":"流动比率 1.21 倍"},"standardResponses":[{"standardId":"BOTH","status":"met","findingRefs":[fid]}]})).is_err());

            let effective = state.scenarios.for_task(&id.task_id).unwrap().unwrap();
            let mut dependent = (*effective).clone();
            dependent.build_report.as_mut().unwrap().retained_modules[0].depends_on =
                vec!["upstream".into()];
            assert!(crate::task_contract::build_spec(
                &dependent,
                &id.task_id,
                &metric_node(&state, &id, "main"),
                1
            )
            .is_err());
            let mut changed = (*effective).clone();
            changed.build_report.as_mut().unwrap().retained_modules[0]
                .requires_independent_review = true;
            assert!(crate::task_contract::build_spec(&changed, &id.task_id, &json!({"nodeId":"custom","assignee":"main","standards":[{"id":"MY","requirement":"自定义"}]}), 1).is_err());
        }

        #[test]
        fn review_no_plan_requirement_and_delivery_status_aggregate() {
            let (state, id) = setup("credit-build-validation", "sr_fix_direct");
            force_legacy_delivery(&state, &id.task_id);
            // Legacy delivery mechanics fixture: this test exercises the historical path.
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            let answer =
                tool_deliver(&state, &id, &json!({"form":"answer","text":"原答复"})).unwrap();
            apply_requirement(&state, &id, "更改主体和期间", &[]).unwrap();
            assert_eq!(state.db.requirement_version(&id.task_id).unwrap(), 2);
            assert_eq!(
                deliverable_status(&state, answer["deliverableId"].as_str().unwrap()),
                "NEEDS_REVIEW"
            );

            let (state, id) = setup("credit-build-validation", "sr_fix_mask");

            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[own_node("a", &[])]})).unwrap();
            let result = self_body(&state, &id, "a", "正文");
            let doc = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap();
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "REVIEWING"
            );
            let _ = tool_deliver(
                &state,
                &id,
                &json!({"form":"answer","text":"文档已准备好","resultIds":[result["resultId"]]}),
            );
            assert_eq!(
                deliverable_status(&state, doc["deliverableId"].as_str().unwrap()),
                "READY"
            );
            assert_eq!(
                task_row(&state.db, &id.task_id).unwrap()["status"],
                "REVIEWING"
            );
            let snap = crate::snapshot::build_snapshot(&state.db, &id.task_id, "user_test", vec![])
                .unwrap();
            assert_eq!(snap["completion"]["state"], "AWAITING_USER_REVIEW");
            assert_eq!(state.db.read_conn().query_row("SELECT COUNT(*) FROM audit_events WHERE task_id=? AND type='task.completed'", params![id.task_id], |r| r.get::<_,i64>(0)).unwrap(), 0, "an interim answer cannot emit task.completed while user approval is pending");

        }

        #[test]
        fn review_concurrent_requirement_change_blocks_result_write() {
            let (state, id) = setup("credit-build-validation", "sr_fix_concurrent");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            tool_plan(&state, &id, &json!({"nodes":[task_node("a")]})).unwrap();
            let digest = node_standard(&state, &id.task_id, "a");
            child_execution(
                &state,
                &id.task_id,
                "child_concurrent",
                "financial-analyst",
                "a",
                &digest,
            );
            let child = ExecIdentity {
                execution_id: "child_concurrent".into(),
                role: "financial-analyst".into(),
                ..id.clone()
            };
            state.db.write(|tx| {
                tx.tx.execute(
                    "CREATE TRIGGER sr_bump_requirement BEFORE INSERT ON execution_results
                     BEGIN UPDATE tasks SET requirement_version=requirement_version+1 WHERE id=NEW.task_id; END",
                    [],
                )?;
                Ok(())
            }).unwrap();
            let mut submission = quote_submission("完整的已核验业务正文");
            submission["content"] = json!({"body":"完整的已核验业务正文"});
            let error = tool_submit_result(&state, &child, &submission).unwrap_err();
            assert!(
                error.to_string().contains("需求在结果写入期间已变化"),
                "{error}"
            );
            let count: i64 = state
                .db
                .read(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM execution_results WHERE task_id=?",
                        params![id.task_id],
                        |r| r.get(0),
                    )
                })
                .unwrap();
            assert_eq!(count, 0, "the whole result write must roll back");
        }

        #[test]
        fn review_document_must_satisfy_frozen_template() {
            let (state, id) = setup("food-cold-chain", "sr_fix_template");
            force_legacy_delivery(&state, &id.task_id);
            main_execution(&state, &id);
            establish_delegated_plan(
                &state,
                &id,
                json!([{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"domain-reviewer","deps":[]}]),
            );
            tool_plan(
                &state,
                &id,
                &json!({"nodes":[{"nodeId":"assessment","title":"冷链验收","moduleId":"assessment","assignee":"main","deps":[],
                    "ownerBasis":"takeover","decisionReason":"机制回归用例固定由主 Agent 执行",
                    "candidateRoles":[{"role":"domain-reviewer","fit":"fit","note":"回归用例固定由主 Agent 执行以覆盖模板校验"}],
                    "takeover": takeover_from_failed(&state, &id, "domain-reviewer", "assessment")}]}),
            )
            .unwrap();
            let fid = confirmed_metric(
                &state,
                &id.task_id,
                &id.execution_id,
                "f_template",
                "e_template",
                "coldchain.temperature.max",
            );
            let result = seed_legacy_self_result(
                &state,
                &id,
                &json!({"nodeId":"assessment","summary":"温度验收完成",
                    "content":{"body":"最高温度 {{claim:coldchain.temperature.max}}，规则判定 fail。"},
                    "standardResponses":[{"standardId":"OB-FOOD-COLD-CHAIN","status":"met","findingRefs":[fid]}]}),
            )
            .unwrap();
            let error = tool_deliver(
                &state,
                &id,
                &json!({"form":"document","resultIds":[result["resultId"]]}),
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("冻结模板") || error.to_string().contains("模板表格"),
                "{error}"
            );
        }

        #[test]
        fn review_chart_definition_renders_a_data_table() {
            let markdown = crate::delivery::module_markdown(
                &json!({"charts":[{"title":"趋势图","metrics":["ratio"],"series":[{"name":"比率","data":[1.21,2.34]}]}]}),
            );
            assert!(markdown.contains("| 系列 | 序号 | 值 |"));
            assert!(markdown.contains("| 比率 | 1 | 1.21 |"));
            assert!(markdown.contains("| 比率 | 2 | 2.34 |"));
        }
    }
}
