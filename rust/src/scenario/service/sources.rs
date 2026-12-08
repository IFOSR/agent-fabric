// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

    pub fn source_list(&self) -> ApiResult<Vec<Value>> {
        let rows = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT s.id, s.name, s.kind, s.current_version_id, s.excluded, s.created_at,
                        v.extraction_state, v.extraction_error, v.extracted_chars, v.size, v.mime, v.blob_digest
                   FROM scenario_sources s
                   LEFT JOIN scenario_source_versions v ON v.id = s.current_version_id
                  ORDER BY s.created_at DESC",
                [],
            )
        })?;
        Ok(rows
            .into_iter()
            .map(|r| {
                json!({
                    "id": r["id"],
                    "name": r["name"],
                    "kind": r["kind"],
                    "versionId": r["current_version_id"],
                    "excluded": r["excluded"].as_i64().unwrap_or(0) != 0,
                    "state": r["extraction_state"].as_str().unwrap_or("UPLOADED"),
                    "error": r["extraction_error"],
                    "chars": r["extracted_chars"].as_i64().unwrap_or(0),
                    "size": r["size"].as_i64().unwrap_or(0),
                    "mime": r["mime"],
                    "digest": r["blob_digest"],
                    "createdAt": r["created_at"],
                })
            })
            .collect())
    }


    pub fn source_text(&self, source_id: &str) -> ApiResult<Option<(String, Value)>> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT s.name, v.extraction_state, v.extracted_digest, v.extraction_error
                   FROM scenario_sources s JOIN scenario_source_versions v ON v.id=s.current_version_id
                  WHERE s.id=? AND s.excluded=0",
                params![source_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        let Some(digest) = row["extracted_digest"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let bytes = self.blobs.read(digest).map_err(ApiError::from)?;
        Ok(Some((String::from_utf8_lossy(&bytes).to_string(), row)))
    }

    /* ---------------------------------------------------------------- *
     * extensions / skills
     * ---------------------------------------------------------------- */


    pub fn extension_list(&self) -> ApiResult<Vec<Value>> {
        let rows = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT id,kind,name,description,extension_version_id,status,digest,manifest,updated_at FROM scenario_extensions ORDER BY updated_at DESC",
                [],
            )
        })?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let manifest = r["manifest"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or_else(|| json!({}));
                json!({
                    "id": r["id"],
                    "kind": r["kind"],
                    "name": r["name"],
                    "description": r["description"],
                    "versionId": r["extension_version_id"],
                    "status": r["status"],
                    "digest": r["digest"],
                    "manifest": manifest,
                    "updatedAt": r["updated_at"],
                })
            })
            .collect())
    }


    pub(crate) fn skill_binding(&self, extension_id: &str) -> ApiResult<SkillBinding> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT e.id, e.name, e.status, e.digest FROM scenario_extensions e WHERE e.id=? AND e.kind='skill'",
                params![extension_id],
            )
        })?;
        let row =
            row.ok_or_else(|| ApiError::bad_request(format!("skill {} 未安装", extension_id)))?;
        Ok(SkillBinding {
            extension_id: extension_id.to_string(),
            digest: row["digest"].as_str().unwrap_or("").to_string(),
            name: row["name"].as_str().unwrap_or(extension_id).to_string(),
            status: row["status"].as_str().unwrap_or("INSTALLED").to_string(),
        })
    }


    pub fn install_skill_text(
        &self,
        extension_id: &str,
        name: &str,
        text: &str,
        actor_id: &str,
    ) -> ApiResult<SkillBinding> {
        if text.trim().is_empty() {
            return Err(ApiError::bad_request("SKILL.md 内容为空"));
        }
        let digest = digest_text(text);
        let description = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .unwrap_or("")
            .to_string();
        let title = text
            .lines()
            .find(|l| l.trim_start().starts_with('#'))
            .map(|l| l.trim_start_matches('#').trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.to_string());
        let _publication = self.blobs.publication();
        let (blob_digest, size) = self.blobs.put_text(text).map_err(ApiError::from)?;
        let version_id = format!("extv_{}", &digest[..12]);
        let now = now_iso();
        let manifest = json!({
            "schemaVersion": 1,
            "kind": "skill",
            "id": extension_id,
            "name": title,
            "description": description,
        });
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT OR IGNORE INTO extension_versions
                  (id,extension_id,digest,kind,name,blob_digest,size,manifest,status,validation,created_at)
                 VALUES (?,?,?, 'skill', ?,?,?,?, 'INSTALLED', '{}', ?)",
                params![
                    version_id,
                    extension_id,
                    digest,
                    title,
                    blob_digest,
                    size as i64,
                    serde_json::to_string(&manifest)?,
                    now
                ],
            )?;
            tx.tx.execute(
                "INSERT INTO scenario_extensions
                  (id,kind,name,description,extension_version_id,status,digest,manifest,created_at,updated_at)
                 VALUES (?, 'skill', ?,?,?, 'INSTALLED', ?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET
                   name=excluded.name, description=excluded.description,
                   extension_version_id=excluded.extension_version_id, status=excluded.status,
                   digest=excluded.digest, manifest=excluded.manifest, updated_at=excluded.updated_at",
                params![
                    extension_id,
                    title,
                    description,
                    version_id,
                    digest,
                    serde_json::to_string(&manifest)?,
                    now,
                    now
                ],
            )?;
            Ok(())
        })?;
        let _ = actor_id;
        Ok(SkillBinding {
            extension_id: extension_id.to_string(),
            digest,
            name: title,
            status: "INSTALLED".into(),
        })
    }


    pub fn skill_content(&self, extension_id: &str) -> ApiResult<Option<(String, String, String)>> {
        Ok(self
            .load_skill(extension_id, "")?
            .map(|(content, _description, status, _resources)| {
                let name = self
                    .db
                    .read(|c| {
                        get_json(
                            c,
                            "SELECT name FROM scenario_extensions WHERE id=?",
                            params![extension_id],
                        )
                    })
                    .ok()
                    .flatten()
                    .and_then(|row| row["name"].as_str().map(ToString::to_string))
                    .unwrap_or_else(|| extension_id.to_string());
                (content, name, status)
            }))
    }


    pub(crate) fn load_skill(
        &self,
        extension_id: &str,
        wanted_digest: &str,
    ) -> ApiResult<Option<(String, String, String, Vec<String>)>> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT v.blob_digest, v.name, v.manifest, e.status
                   FROM scenario_extensions e
                   JOIN extension_versions v ON v.id=e.extension_version_id
                  WHERE e.id=?",
                params![extension_id],
            )
        })?;
        let Some(row) = row else {
            return Ok(None);
        };
        if !wanted_digest.is_empty() && row["blob_digest"].as_str() != Some(wanted_digest) {
            // Keep the content actually referenced by the binding if available.
            let pinned = self.db.read(|c| {
                get_json(
                    c,
                    "SELECT blob_digest, name, manifest FROM extension_versions WHERE extension_id=? AND digest=?",
                    params![extension_id, wanted_digest],
                )
            })?;
            if let Some(pinned) = pinned {
                let bytes = self
                    .blobs
                    .read(pinned["blob_digest"].as_str().unwrap_or(""))
                    .map_err(ApiError::from)?;
                return Ok(Some((
                    String::from_utf8_lossy(&bytes).to_string(),
                    pinned["manifest"]
                        .as_str()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|m| m["description"].as_str().map(ToString::to_string))
                        .unwrap_or_default(),
                    "INSTALLED".into(),
                    Vec::new(),
                )));
            }
        }
        let bytes = self
            .blobs
            .read(row["blob_digest"].as_str().unwrap_or(""))
            .map_err(ApiError::from)?;
        let manifest: Value = row["manifest"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        Ok(Some((
            String::from_utf8_lossy(&bytes).to_string(),
            manifest["description"].as_str().unwrap_or("").to_string(),
            row["status"].as_str().unwrap_or("INSTALLED").to_string(),
            manifest["resources"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        )))
    }

    /* ---------------------------------------------------------------- *
     * readiness / snapshot materialization
     * ---------------------------------------------------------------- */

}
