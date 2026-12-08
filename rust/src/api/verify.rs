// Split from `api.rs` by resource (F-16).
use super::*;

#[derive(Deserialize, Default)]
pub(super) struct VerifyInput {
    #[serde(default)]
    prompt: Option<String>,
}

pub(super) async fn verify_model_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(profile_id): Path<String>,
    Json(body): Json<VerifyInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    let settings = state.settings.clone();
    let prompt = body
        .prompt
        .clone()
        .unwrap_or_else(|| "请只回复 OK".to_string());
    let profile_for_verify = profile_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::settings::verify_model_profile(&settings, &profile_for_verify, &prompt)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    let scenarios = state.scenarios.clone();
    let audit_task = blocking_api(move || {
        Ok(scenarios
            .workspace()?
            .and_then(|w| w.builder_task_id)
            .unwrap_or_default())
    })
    .await?;
    let db = state.db.clone();
    let audit_user = user.id.clone();
    let audit_payload = json!({
        "profile": profile_id,
        "state": result["state"],
        "latencyMs": result["latencyMs"],
    });
    db.write_async(move |tx| {
        let _ = tx.audit(
            &audit_task,
            None,
            Actor::user(&audit_user),
            "model.verified",
            audit_payload,
        );
        Ok(())
    }).await?;
    Ok(Json(result))
}

