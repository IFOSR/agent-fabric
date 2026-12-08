// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

    pub fn get_draft(&self, draft_id: &str) -> ApiResult<Value> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM scenario_drafts WHERE id=?",
                params![draft_id],
            )
        })?;
        row.ok_or_else(|| ApiError::not_found("scenario draft not found"))
    }


    pub fn editable_from_draft(&self, draft_id: &str) -> ApiResult<EditableScenario> {
        let row = self.get_draft(draft_id)?;
        serde_json::from_str(row["editable"].as_str().unwrap_or("{}"))
            .map_err(|e| ApiError::internal(format!("draft definition invalid: {e}")))
    }


    pub fn create_draft(&self, actor_id: &str, from_current: bool) -> ApiResult<Value> {
        let ws = self
            .workspace()?
            .ok_or_else(|| ApiError::internal("workspace not initialized"))?;
        // Reuse an active draft instead of creating parallel editable copies.
        if let Some(existing) = self.db.read(|c| {
            get_json(
                c,
                "SELECT * FROM scenario_drafts WHERE scenario_id=? AND status NOT IN ('APPLIED','DISCARDED') ORDER BY updated_at DESC LIMIT 1",
                params![ws.scenario_id],
            )
        })? {
            return Ok(existing);
        }
        let (base_revision, editable) = if from_current {
            match self.current_editable()? {
                Some((revision, editable)) => (Some(revision), editable),
                None => (None, EditableScenario::new_empty()),
            }
        } else {
            (None, EditableScenario::new_empty())
        };
        let draft_id = new_id("draft");
        let now = now_iso();
        let editable_text = serde_json::to_string(&editable)?;
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO scenario_drafts
                  (id,scenario_id,base_revision_id,seq,status,editable,validation,generated_from,applied_revision_id,created_by,created_at,updated_at)
                 VALUES (?,?,?,1,'EDITING',?, '{}', '{}', NULL, ?, ?, ?)",
                params![
                    draft_id,
                    ws.scenario_id,
                    base_revision,
                    editable_text,
                    actor_id,
                    now,
                    now
                ],
            )?;
            Ok(())
        })?;
        self.get_draft(&draft_id)
    }


    pub fn save_draft(
        &self,
        draft_id: &str,
        editable: &EditableScenario,
        seq: i64,
        status: &str,
    ) -> ApiResult<Value> {
        let validation = self.validate(editable);
        let editable_text = serde_json::to_string(editable)?;
        let now = now_iso();
        let rows = self.db.write_api(|tx| {
            let changed = tx.tx.execute(
                "UPDATE scenario_drafts SET editable=?, seq=?, status=?, validation=?, updated_at=? WHERE id=? AND seq=? AND status NOT IN ('APPLIED','DISCARDED')",
                params![
                    editable_text,
                    seq + 1,
                    status,
                    serde_json::to_string(&validation)?,
                    now,
                    draft_id,
                    seq
                ],
            )?;
            if changed == 0 {
                return Err(ApiError::conflict(
                    "SCENARIO_CONFLICT",
                    "草稿已被其他页面更新，请刷新后重试",
                ));
            }
            Ok(())
        })?;
        let _ = rows;
        self.get_draft(draft_id)
    }

    /// Apply a structured patch. `manual` marks fields as human-maintained so
    /// later AI regeneration cannot silently overwrite them.

    /// Apply a structured patch. `manual` marks fields as human-maintained so
    /// later AI regeneration cannot silently overwrite them.
    pub fn patch_draft(
        &self,
        draft_id: &str,
        expected_seq: i64,
        patch: &Value,
        actor_id: &str,
        manual: bool,
        source_ref: Option<&str>,
    ) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        let current_seq = draft["seq"].as_i64().unwrap_or(0);
        if expected_seq != current_seq {
            return Err(ApiError::conflict(
                "SCENARIO_CONFLICT",
                format!(
                    "草稿版本已变化（当前 seq={}, 提交 seq={}），请刷新后再修改",
                    current_seq, expected_seq
                ),
            ));
        }
        let mut editable = self.editable_from_draft(draft_id)?;
        let origin = if manual { "manual" } else { "generated" };
        let mut conflicts: Vec<String> = Vec::new();
        apply_patch(
            &mut editable,
            patch,
            manual,
            origin,
            source_ref,
            &mut conflicts,
        )?;
        editable.gaps = compute_gaps(&editable, &self.validate(&editable));
        let status = if self.validate(&editable)["ok"].as_bool().unwrap_or(false) {
            "READY_TO_APPLY"
        } else {
            "EDITING"
        };
        let validation = self.validate(&editable);
        let editable_text = serde_json::to_string(&editable)?;
        let now = now_iso();
        self.db.write_api(|tx| {
            let changed = tx.tx.execute(
                "UPDATE scenario_drafts SET editable=?, seq=?, status=?, validation=?, updated_at=? WHERE id=? AND seq=?",
                params![
                    editable_text,
                    current_seq + 1,
                    status,
                    serde_json::to_string(&validation)?,
                    now,
                    draft_id,
                    current_seq
                ],
            )?;
            if changed == 0 {
                return Err(ApiError::conflict(
                    "SCENARIO_CONFLICT",
                    "草稿已被其他页面修改，请刷新后重试",
                ));
            }
            Ok(())
        })?;
        let mut out = self.get_draft(draft_id)?;
        out["manualConflicts"] = json!(conflicts);
        out["actorId"] = json!(actor_id);
        Ok(out)
    }


    pub fn preview(&self, draft_id: &str) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        let editable = self.editable_from_draft(draft_id)?;
        let validation = self.validate(&editable);
        let seq = draft["seq"].as_i64().unwrap_or(0);
        let base = draft["base_revision_id"].as_str().unwrap_or("");
        let preview_digest = digest_text(&format!(
            "{}|{}|{}|{}",
            draft_id,
            seq,
            base,
            serde_json::to_string(&editable)?
        ));
        let effective = self.resolve(
            draft["scenario_id"].as_str().unwrap_or(""),
            draft["base_revision_id"].as_str().unwrap_or("draft"),
            &editable,
        )?;
        let groups = preview_groups(&editable, &effective);
        Ok(json!({
            "draftId": draft_id,
            "draftSeq": seq,
            "baseRevisionId": if base.is_empty() { Value::Null } else { json!(base) },
            "previewDigest": preview_digest,
            "status": draft["status"],
            "build": editable.build_report,
            "applicable": validation["ok"].as_bool().unwrap_or(false),
            "validation": validation,
            "gaps": editable.gaps,
            "groups": groups,
        }))
    }


    pub fn diff(&self, draft_id: &str) -> ApiResult<Value> {
        let draft = self.get_draft(draft_id)?;
        let draft_editable = self.editable_from_draft(draft_id)?;
        let base_revision = draft["base_revision_id"].as_str().unwrap_or("");
        let base = if base_revision.is_empty() {
            None
        } else {
            self.db
                .read(|c| {
                    get_json(
                        c,
                        "SELECT editable FROM scenario_revisions WHERE id=?",
                        params![base_revision],
                    )
                })?
                .and_then(|row| {
                    serde_json::from_str::<EditableScenario>(
                        row["editable"].as_str().unwrap_or("{}"),
                    )
                    .ok()
                })
        };
        let mut changes: Vec<Value> = Vec::new();
        match &base {
            None => changes.push(json!({
                "pointer": "/",
                "kind": "create",
                "summary": "首次建立场景配置",
            })),
            Some(base) => {
                diff_value(
                    "",
                    &serde_json::to_value(base)?,
                    &serde_json::to_value(&draft_editable)?,
                    &mut changes,
                );
            }
        }
        let manual: Vec<Value> = draft_editable
            .field_sources
            .iter()
            .filter(|(_, s)| s.manual)
            .map(|(pointer, s)| json!({ "pointer": pointer, "source": s }))
            .collect();
        Ok(json!({
            "draftId": draft_id,
            "draftSeq": draft["seq"],
            "baseRevisionId": if base_revision.is_empty() { Value::Null } else { json!(base_revision) },
            "changes": changes,
            "manualFields": manual,
            "changeCount": changes.len(),
        }))
    }

    /* ---------------------------------------------------------------- *
     * apply
     * ---------------------------------------------------------------- */


    pub fn authorize_apply(
        &self,
        draft_id: &str,
        seq: i64,
        preview_digest: &str,
        actor_id: &str,
        source: &str,
        source_ref: Option<&str>,
    ) -> ApiResult<String> {
        let id = new_id("authz");
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO scenario_apply_authorizations
                  (id,draft_id,draft_seq,preview_digest,actor_id,source,source_ref,consumed,created_at,consumed_at)
                 VALUES (?,?,?,?,?,?,?,0,?,NULL)",
                params![
                    id,
                    draft_id,
                    seq,
                    preview_digest,
                    actor_id,
                    source,
                    source_ref,
                    now_iso()
                ],
            )?;
            Ok(())
        })?;
        Ok(id)
    }


    pub fn apply(&self, command: ApplyCommand) -> ApiResult<Value> {
        let draft = self.get_draft(&command.draft_id)?;
        if draft["status"].as_str() == Some("APPLIED") {
            if let Some(revision) = draft["applied_revision_id"].as_str() {
                return self.revision_summary(revision);
            }
        }
        let seq = draft["seq"].as_i64().unwrap_or(0);
        if seq != command.expected_seq {
            return Err(ApiError::conflict(
                "SCENARIO_CONFLICT",
                format!(
                    "草稿已更新（当前 seq={}, 提交 seq={}），请先查看最新内容",
                    seq, command.expected_seq
                ),
            ));
        }
        if let Some(expected) = &command.preview_digest {
            let preview = self.preview(&command.draft_id)?;
            if preview["previewDigest"].as_str() != Some(expected.as_str()) {
                return Err(ApiError::conflict(
                    "PREVIEW_STALE",
                    "预览内容已变化，请重新查看后再确认应用",
                ));
            }
            let authorization = self.db.read(|c| {
                get_json(
                    c,
                    "SELECT id FROM scenario_apply_authorizations
                      WHERE draft_id=? AND draft_seq=? AND preview_digest=? AND consumed=0
                      ORDER BY created_at DESC LIMIT 1",
                    params![command.draft_id, seq, expected],
                )
            })?;
            if authorization.is_none() {
                return Err(ApiError::conflict(
                    "APPLY_AUTHORIZATION_REQUIRED",
                    "需要用户对当前预览的明确确认才能应用",
                ));
            }
        } else {
            return Err(ApiError::conflict(
                "APPLY_AUTHORIZATION_REQUIRED",
                "应用必须绑定用户确认过的预览摘要",
            ));
        }
        let editable = self.editable_from_draft(&command.draft_id)?;
        let validation = self.validate(&editable);
        if !validation["ok"].as_bool().unwrap_or(false) {
            return Err(ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_SCENARIO",
                "业务场景校验未通过，请修正列出的问题并重新提交，未保存新版本",
            )
            .with_details(validation));
        }
        let scenario_id = draft["scenario_id"].as_str().unwrap_or("").to_string();
        let base_revision = draft["base_revision_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if self.workspace()?.and_then(|w| w.active_revision_id) != base_revision {
            return Err(ApiError::conflict("SCENARIO_CONFLICT", "生效版本已经更新，请基于最新版本重新修订并校验"));
        }
        // Resolve outside the write transaction (reads settings/tables).
        let effective = self.resolve(&scenario_id, "", &editable)?;
        let applied = self.insert_revision(
            &scenario_id,
            base_revision.as_deref(),
            &editable,
            &effective,
            &command.actor_id,
            None,
            Some(&command.draft_id),
            false,
        )?;
        let revision_id = applied.revision_id.clone();
        let now = now_iso();
        let ws_builder = self
            .workspace()?
            .and_then(|ws| ws.builder_task_id)
            .unwrap_or_default();
        let actor = command.actor_id.clone();
        let source = command.source.clone();
        let source_ref = command.source_ref.clone();
        self.db.write_api(|tx| {
            // Re-check the pointer/draft inside the single write transaction.
            let current_seq: i64 = tx.tx.query_row(
                "SELECT seq FROM scenario_drafts WHERE id=?",
                params![command.draft_id],
                |row| row.get(0),
            )?;
            if current_seq != command.expected_seq {
                return Err(ApiError::conflict(
                    "SCENARIO_CONFLICT",
                    "应用期间草稿发生变化，请重新查看后确认",
                ));
            }
            tx.tx.execute(
                "UPDATE scenario_drafts SET status='APPLIED', applied_revision_id=?, updated_at=? WHERE id=?",
                params![revision_id, now, command.draft_id],
            )?;
            tx.tx.execute(
                "UPDATE scenario_apply_authorizations SET consumed=1, consumed_at=?
                  WHERE draft_id=? AND draft_seq=? AND consumed=0",
                params![now, command.draft_id, command.expected_seq],
            )?;
            tx.tx.execute(
                "UPDATE scenario_workspace SET active_revision_id=?, updated_at=? WHERE singleton_key=1",
                params![revision_id, now],
            )?;
            if !ws_builder.is_empty() {
                let payload = json!({
                    "draftId": command.draft_id,
                    "draftSeq": command.expected_seq,
                    "revisionId": revision_id,
                    "source": source,
                    "sourceRef": source_ref,
                    "actorId": actor,
                    "previewDigest": command.preview_digest,
                    "idempotencyKey": command.idempotency_key,
                });
                tx.audit(
                    &ws_builder,
                    None,
                    crate::models::Actor::user(&actor),
                    "scenario.applied",
                    payload,
                )?;
            }
            Ok(())
        })?;
        let mut summary = self.revision_summary(&revision_id)?;
        summary["applied"] = json!(true);
        Ok(summary)
    }

}
