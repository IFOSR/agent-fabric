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
mod tool_registry;
pub(crate) use tool_registry::*;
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





#[cfg(test)]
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

/// A question round is finished by the answer, not by a deliverable.
#[cfg(test)]
mod answer_round_tests {
    use super::*;
    include!("real/answer_round_tests.rs");
}

#[cfg(test)]
mod phase_two_tests;
