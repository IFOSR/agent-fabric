// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

    pub fn revision_summary(&self, revision_id: &str) -> ApiResult<Value> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT id,scenario_id,digest,effective_digest,parent_revision_id,actor_id,created_at,editable FROM scenario_revisions WHERE id=?",
                params![revision_id],
            )
        })?;
        let row = row.ok_or_else(|| ApiError::not_found("scenario revision not found"))?;
        let editable: EditableScenario =
            serde_json::from_str(row["editable"].as_str().unwrap_or("{}")).unwrap_or_default();
        Ok(json!({
            "revisionId": row["id"],
            "scenarioId": row["scenario_id"],
            "digest": row["digest"],
            "effectiveDigest": row["effective_digest"],
            "parentRevisionId": row["parent_revision_id"],
            "actorId": row["actor_id"],
            "createdAt": row["created_at"],
            "business": editable.business,
            "roles": editable.roles.iter().map(|(id, r)| json!({
                "id": id,
                "name": r.name,
                "description": r.description,
                "whenToUse": r.when_to_use,
                "enabled": r.enabled,
                "isMain": r.is_main || id == "main",
                "tools": r.tools,
                "skills": r.skills,
                "modelProfile": r.model_profile,
            })).collect::<Vec<_>>(),
            "knowledgeCount": editable.knowledge.len(),
            "deliverySections": editable.delivery.sections,
            "deliveryInstructions": editable.delivery.instructions,
            "deliverySummary": editable.delivery.summary,
            "evidenceRequired": editable.delivery.evidence_required,
            "gaps": editable.gaps,
        }))
    }


    pub fn revision_history(&self) -> ApiResult<Vec<Value>> {
        let revisions = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT id FROM scenario_revisions WHERE scenario_id=(SELECT scenario_id FROM scenario_workspace WHERE singleton_key=1) ORDER BY created_at DESC, rowid DESC",
                [],
            )
        })?;
        revisions
            .iter()
            .filter_map(|row| row["id"].as_str())
            .map(|id| self.revision_summary(id))
            .collect()
    }


    pub fn revision_diff(&self, revision_id: &str) -> ApiResult<Value> {
        let revision = self.db.read(|c| {
            get_json(
                c,
                "SELECT id,parent_revision_id,editable FROM scenario_revisions
                 WHERE id=? AND scenario_id=(SELECT scenario_id FROM scenario_workspace WHERE singleton_key=1)",
                params![revision_id],
            )
        })?;
        let revision = revision.ok_or_else(|| ApiError::not_found("scenario revision not found"))?;
        let Some(parent_id) = revision["parent_revision_id"].as_str() else {
            return Ok(json!({ "revisionId": revision_id, "parentRevisionId": null, "changes": [] }));
        };
        let parent = self.db.read(|c| {
            get_json(
                c,
                "SELECT editable FROM scenario_revisions WHERE id=?",
                params![parent_id],
            )
        })?;
        let parent = parent.ok_or_else(|| ApiError::not_found("parent scenario revision not found"))?;
        let current: Value = serde_json::from_str(revision["editable"].as_str().unwrap_or("{}"))?;
        let previous: Value = serde_json::from_str(parent["editable"].as_str().unwrap_or("{}"))?;
        let mut before = BTreeMap::new();
        let mut after = BTreeMap::new();
        flatten_revision_value(&previous, "", &mut before);
        flatten_revision_value(&current, "", &mut after);
        let paths: BTreeSet<String> = before.keys().chain(after.keys()).cloned().collect();
        let changes = paths
            .into_iter()
            .filter_map(|path| {
                let old = before.get(&path);
                let new = after.get(&path);
                if old == new {
                    return None;
                }
                let status = match (old, new) {
                    (None, Some(_)) => "added",
                    (Some(_), None) => "removed",
                    _ => "changed",
                };
                Some(json!({
                    "path": path,
                    "label": revision_diff_label(&path, &current),
                    "status": status,
                    "before": old.map(revision_diff_value),
                    "after": new.map(revision_diff_value),
                }))
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "revisionId": revision_id,
            "parentRevisionId": parent_id,
            "changes": changes,
        }))
    }


    pub fn validated_revision_for_task(
        &self,
        revision_id: &str,
    ) -> ApiResult<Arc<EffectiveScenario>> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT editable,effective FROM scenario_revisions
                 WHERE id=? AND scenario_id=(SELECT scenario_id FROM scenario_workspace WHERE singleton_key=1)",
                params![revision_id],
            )
        })?;
        let row = row.ok_or_else(|| ApiError::not_found("business scenario version not found"))?;
        let editable: EditableScenario =
            serde_json::from_str(row["editable"].as_str().unwrap_or("{}"))?;
        let validation = self.validate(&editable);
        if !validation["ok"].as_bool().unwrap_or(false) {
            return Err(ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_SCENARIO_VERSION",
                "该业务场景版本当前无法通过校验，不能用于新任务",
            )
            .with_details(validation));
        }
        let effective: EffectiveScenario =
            serde_json::from_str(row["effective"].as_str().unwrap_or("{}"))?;
        Ok(Arc::new(effective))
    }

    /* ---------------------------------------------------------------- *
     * settings adapter (Agent forms)
     * ---------------------------------------------------------------- */

}
