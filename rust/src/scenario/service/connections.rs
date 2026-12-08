// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

    pub fn install_plugin_manifest(&self, manifest: &Value, actor_id: &str) -> ApiResult<Value> {
        let schema_version = manifest["schemaVersion"].as_u64().unwrap_or(0);
        let id = manifest["id"].as_str().unwrap_or("");
        let name = manifest["name"].as_str().unwrap_or(id);
        let description = manifest["description"].as_str().unwrap_or("");
        let operations = manifest["operations"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if schema_version != 1 {
            return Err(ApiError::bad_request("插件 manifest 需要 schemaVersion=1"));
        }
        if id.trim().is_empty() || operations.is_empty() {
            return Err(ApiError::bad_request("插件 manifest 缺少 id 或 operations"));
        }
        let runner = manifest["runner"].as_str().unwrap_or("http-connector");
        if runner != "http-connector" {
            return Err(ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "EXTENSION_NOT_READY",
                "当前部署只支持声明式 http-connector 插件；代码插件执行器尚未提供",
            ));
        }
        let needs_connection = operations.iter().any(|op| {
            op["connectionType"]
                .as_str()
                .map(|s| !s.is_empty())
                .unwrap_or(false)
        });
        let status = if needs_connection {
            "NEEDS_CONNECTION"
        } else {
            "INSTALLED"
        };
        let text = serde_json::to_string_pretty(manifest)?;
        let digest = digest_text(&text);
        let _publication = self.blobs.publication();
        let (blob_digest, size) = self.blobs.put_text(&text).map_err(ApiError::from)?;
        let version_id = format!("extv_{}", &digest[..12]);
        let now = now_iso();
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT OR IGNORE INTO extension_versions
                  (id,extension_id,digest,kind,name,blob_digest,size,manifest,status,validation,created_at)
                 VALUES (?,?,?, 'plugin', ?,?,?,?,?, '{}', ?)",
                params![
                    version_id,
                    id,
                    digest,
                    name,
                    blob_digest,
                    size as i64,
                    text,
                    status,
                    now
                ],
            )?;
            tx.tx.execute(
                "INSERT INTO scenario_extensions
                  (id,kind,name,description,extension_version_id,status,digest,manifest,created_at,updated_at)
                 VALUES (?, 'plugin', ?,?,?,?,?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET
                   name=excluded.name, description=excluded.description,
                   extension_version_id=excluded.extension_version_id, status=excluded.status,
                   digest=excluded.digest, manifest=excluded.manifest, updated_at=excluded.updated_at",
                params![
                    id,
                    name,
                    description,
                    version_id,
                    status,
                    digest,
                    text,
                    now,
                    now
                ],
            )?;
            Ok(())
        })?;
        let _ = actor_id;
        Ok(json!({
            "extensionId": id,
            "name": name,
            "kind": "plugin",
            "status": status,
            "digest": digest,
            "operations": operations.iter().map(|op| json!({
                "id": op["id"],
                "effect": op["effect"],
                "connectionType": op["connectionType"],
                "description": op["description"],
            })).collect::<Vec<_>>(),
        }))
    }


    pub fn connection_list(&self) -> ApiResult<Vec<Value>> {
        let rows = self.db.read(|c| {
            get_all_json(
                c,
                "SELECT id,name,plugin_id,connection_type,config,config_digest,verify_state,verify_error,verified_at,revoked_at,created_at,updated_at
                   FROM scenario_connections ORDER BY created_at DESC",
                [],
            )
        })?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let config: Value = r["config"]
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| json!({}));
                json!({
                    "id": r["id"],
                    "name": r["name"],
                    "pluginId": r["plugin_id"],
                    "connectionType": r["connection_type"],
                    "config": config,
                    "configDigest": r["config_digest"],
                    "verifyState": r["verify_state"],
                    "verifyError": r["verify_error"],
                    "verifiedAt": r["verified_at"],
                    "revokedAt": r["revoked_at"],
                    "createdAt": r["created_at"],
                    "updatedAt": r["updated_at"],
                })
            })
            .collect())
    }


    pub(crate) fn secrets_dir(&self) -> PathBuf {
        self.config.data_dir.join("secrets").join("connections")
    }


    pub fn create_connection(
        &self,
        actor_id: &str,
        name: &str,
        plugin_id: &str,
        connection_type: &str,
        base_url: &str,
        headers: &Value,
        credential: Option<&str>,
    ) -> ApiResult<Value> {
        if name.trim().is_empty() || connection_type.trim().is_empty() {
            return Err(ApiError::bad_request("连接名称和类型不能为空"));
        }
        let parsed = reqwest::Url::parse(base_url)
            .map_err(|_| ApiError::bad_request("连接地址不是合法 URL"))?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(ApiError::bad_request("连接地址只支持 http/https"));
        }
        let id = new_id("conn");
        let config = json!({
            "baseUrl": base_url,
            "headers": headers,
        });
        let config_digest = digest_text(&config.to_string());
        let credential_ref = if credential.map(|c| !c.trim().is_empty()).unwrap_or(false) {
            let dir = self.secrets_dir();
            std::fs::create_dir_all(&dir).map_err(ApiError::from)?;
            let path = dir.join(format!("{}.json", id));
            let payload = json!({ "credential": credential, "createdBy": actor_id });
            std::fs::write(&path, serde_json::to_vec(&payload)?).map_err(ApiError::from)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            Some(format!("secrets/connections/{}.json", id))
        } else {
            None
        };
        let now = now_iso();
        let audit_task = self
            .workspace()?
            .and_then(|w| w.builder_task_id)
            .unwrap_or_default();
        self.db.write(|tx| {
            tx.tx.execute(
                "INSERT INTO scenario_connections
                  (id,name,plugin_id,connection_type,config,credential_ref,config_digest,verify_state,verify_error,verified_at,revoked_at,created_at,updated_at)
                 VALUES (?,?,?,?,?,?,?, 'UNVERIFIED',NULL,NULL,NULL,?,?)",
                params![
                    id,
                    name,
                    plugin_id,
                    connection_type,
                    config.to_string(),
                    credential_ref,
                    config_digest,
                    now,
                    now
                ],
            )?;
            let _ = tx.audit(
                &audit_task,
                None,
                crate::models::Actor::user(actor_id),
                "connection.created",
                json!({ "connectionId": id, "type": connection_type, "pluginId": plugin_id }),
            );
            Ok(())
        })?;
        Ok(json!({
            "id": id,
            "name": name,
            "pluginId": plugin_id,
            "connectionType": connection_type,
            "verifyState": "UNVERIFIED",
            "config": config,
            "hasCredential": credential_ref.is_some(),
        }))
    }


    pub(crate) fn connection_secret(&self, connection_id: &str) -> Option<String> {
        let path = self.secrets_dir().join(format!("{}.json", connection_id));
        let text = std::fs::read_to_string(path).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        value["credential"].as_str().map(ToString::to_string)
    }


    pub fn verify_connection(&self, connection_id: &str) -> ApiResult<Value> {
        let row = self.db.read(|c| {
            get_json(
                c,
                "SELECT id,config,credential_ref,revoked_at FROM scenario_connections WHERE id=?",
                params![connection_id],
            )
        })?;
        let Some(row) = row else {
            return Err(ApiError::not_found("connection not found"));
        };
        if row["revoked_at"].as_str().is_some() {
            return Err(ApiError::conflict("CONNECTION_REVOKED", "连接已撤销"));
        }
        let config: Value = row["config"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let base_url = config["baseUrl"].as_str().unwrap_or("").to_string();
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let mut request = client.get(&base_url);
        if let Some(headers) = config["headers"].as_object() {
            for (key, value) in headers {
                if let Some(value) = value.as_str() {
                    request = request.header(key, value);
                }
            }
        }
        if let Some(secret) = self.connection_secret(connection_id) {
            request = request.header("authorization", format!("Bearer {}", secret));
        }
        let outcome = request.send();
        let now = now_iso();
        let audit_task = self
            .workspace()?
            .and_then(|w| w.builder_task_id)
            .unwrap_or_default();
        let (state, error, verified_at) = match outcome {
            Ok(response) if response.status().is_success() => ("VERIFIED", None, Some(now.clone())),
            Ok(response) => (
                "FAILED",
                Some(format!("连接验证返回 HTTP {}", response.status().as_u16())),
                None,
            ),
            Err(err) => ("FAILED", Some(format!("连接失败：{}", err)), None),
        };
        self.db.write(|tx| {
            tx.tx.execute(
                "UPDATE scenario_connections SET verify_state=?, verify_error=?, verified_at=?, updated_at=? WHERE id=?",
                params![state, error, verified_at, now, connection_id],
            )?;
            let _ = tx.audit(
                &audit_task,
                None,
                crate::models::Actor::af(),
                "connection.verified",
                json!({ "connectionId": connection_id, "state": state, "error": error }),
            );
            Ok(())
        })?;
        Ok(json!({
            "connectionId": connection_id,
            "state": state,
            "error": error,
            "verifiedAt": verified_at,
        }))
    }


    pub fn revoke_connection(&self, connection_id: &str, actor_id: &str) -> ApiResult<Value> {
        let now = now_iso();
        let audit_task = self
            .workspace()?
            .and_then(|w| w.builder_task_id)
            .unwrap_or_default();
        let changed = self.db.write(|tx| {
            let changed = tx.tx.execute(
                "UPDATE scenario_connections SET verify_state='REVOKED', revoked_at=?, updated_at=? WHERE id=? AND revoked_at IS NULL",
                params![now, now, connection_id],
            )?;
            tx.tx.execute(
                "UPDATE connection_grants SET revoked_at=? WHERE connection_id=? AND revoked_at IS NULL",
                params![now, connection_id],
            )?;
            if changed > 0 {
                let _ = tx.audit(
                    &audit_task,
                    None,
                    crate::models::Actor::user(actor_id),
                    "connection.revoked",
                    json!({ "connectionId": connection_id }),
                );
            }
            Ok(changed)
        })?;
        if changed == 0 {
            return Err(ApiError::not_found(
                "connection not found or already revoked",
            ));
        }
        Ok(json!({ "connectionId": connection_id, "state": "REVOKED" }))
    }

    /// Export the currently applied configuration as a readable JSON package
    /// (never includes credentials).

    /// Export the currently applied configuration as a readable JSON package
    /// (never includes credentials).
    pub fn export_current(&self) -> ApiResult<Value> {
        let Some((revision_id, editable)) = self.current_editable()? else {
            return Ok(json!({ "scenario": Value::Null }));
        };
        Ok(json!({
            "revisionId": revision_id,
            "schemaVersion": editable.schema_version,
            "exportedAt": now_iso(),
            "scenario": editable,
        }))
    }
}
