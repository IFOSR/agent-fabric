//! One place decides whether a delivered artifact may be confirmed, archived
//! or offered for download. Confirmation, archiving and the download guard all
//! consume this evaluation instead of re-deriving the same conditions.
//!
//! The checks are intentionally the same ones that used to live inline in
//! `runtime::confirm_report`: adopted module integrity, assembly currency,
//! recursive dependency revalidation, artifact binding, document content and
//! the delivery gate. Nothing here mutates state; callers own the transaction.

use crate::db::get_json;
use crate::runtime::AppState;
use anyhow::{anyhow, Result};
use rusqlite::params;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Eligibility {
    /// Deliverable that produced this artifact, when it is a module delivery.
    pub module_delivery: Option<String>,
    /// Whether the deliverable belongs to the user's latest request round.
    pub current_round: bool,
    pub form: String,
    /// Deliverable status: READY, DELIVERED, NEEDS_REVIEW, SUPERSEDED.
    pub status: String,
}

impl Eligibility {
    pub fn is_document(&self) -> bool {
        crate::delivery::is_document(&self.form)
    }
}

/// Evaluate one artifact version. `legacy_delivery` is the task's frozen
/// delivery path: legacy tasks may confirm reports that have no owning
/// deliverable, module tasks must go through `af_deliver`.
pub fn evaluate(
    state: &AppState,
    conn: &rusqlite::Connection,
    task_id: &str,
    version_id: &str,
    legacy_delivery: bool,
) -> Result<Eligibility> {
    let report = get_json(
        conn,
        "SELECT * FROM artifact_versions WHERE id=? AND task_id=?",
        params![version_id, task_id],
    )?
    .ok_or_else(|| anyhow!("report version not found"))?;
    let meta: Value = report["meta"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let module_delivery = meta["deliverableId"].as_str().map(str::to_string);
    // Each round's report is confirmed against the work it adopted. A report
    // from an earlier round is frozen history: later assembly stages and
    // requirement versions must not block its confirmation.
    let current_round = crate::runtime::round_is_current(conn, task_id, module_delivery.as_deref())?;
    if current_round {
        crate::real::require_current_assembly(conn, task_id)?;
        crate::real::revalidate_task_deliveries(conn, task_id)?;
    }
    let Some(deliverable_id) = module_delivery.as_deref() else {
        if !legacy_delivery {
            return Err(anyhow!(
                "LEGACY_PATH_BLOCKED：该任务使用模块化构建交付，旧报告确认入口已停用；请通过 af_deliver 统一交付并确认"
            ));
        }
        return Ok(Eligibility {
            module_delivery,
            current_round,
            form: "document".into(),
            status: "READY".into(),
        });
    };
    let deliverable = get_json(
        conn,
        "SELECT id,status,form,result_refs,artifact_version_id FROM deliverables WHERE id=? AND task_id=?",
        params![deliverable_id, task_id],
    )?
    .ok_or_else(|| anyhow!("交付记录不存在，请重新组装"))?;
    if deliverable["artifact_version_id"].as_str() != Some(version_id) {
        return Err(anyhow!("交付报告版本已变化，请刷新后重新确认"));
    }
    let form = deliverable["form"].as_str().unwrap_or("document").to_string();
    if crate::delivery::is_document(&form) {
        crate::real::verify_report_content(state, conn, task_id, deliverable_id, version_id)?;
    }
    let refs: Vec<Value> = deliverable["result_refs"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    crate::real::delivery_gate(conn, task_id, &form, &refs)?;
    Ok(Eligibility {
        module_delivery,
        current_round,
        form,
        status: deliverable["status"].as_str().unwrap_or("").to_string(),
    })
}
