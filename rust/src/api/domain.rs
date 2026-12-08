// Split from `api.rs` by resource (F-16).
use super::*;

pub(super) async fn get_domain(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    ensure_origin(&headers)?;
    let _user = require_user_async(&state, &headers).await?;
    Ok(Json(domain_view_async(&state).await?))
}

#[derive(Deserialize)]
pub(super) struct DomainBuildInput {
    packages: Vec<String>,
}

pub(super) async fn open_domain_review(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(state.scenarios.domain_review_draft(&user.id)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DomainCorrectionInput {
    base_seq: i64,
    changes: Vec<Value>,
    reviews: Vec<Value>,
}

pub(super) async fn correct_domain_review(
    State(state): State<AppState>, headers: HeaderMap, Path(draft_id): Path<String>,
    Json(body): Json<DomainCorrectionInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(state.scenarios.correct_domain_draft(&draft_id, body.base_seq, &body.changes, &body.reviews, &user.id)?))
}

pub(super) async fn stage_domain_build(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DomainBuildInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    Ok(Json(
        state
            .scenarios
            .stage_package_build(&body.packages, &user.id)?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DomainConfirmInput {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    authority: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

pub(super) async fn confirm_domain(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DomainConfirmInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    let status = body.status.unwrap_or_default();
    let authority = body.authority.unwrap_or_default();
    let note = body.note.unwrap_or_default();
    let result = state
        .scenarios
        .confirm_domain_items(&body.ids, &status, &authority, &user.id, &note)?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DomainPolicyInput {
    #[serde(default)]
    primary_hosts: Vec<String>,
    #[serde(default)]
    non_evidence_hosts: Vec<String>,
    #[serde(default)]
    primary_doc_types: Vec<String>,
    #[serde(default)]
    material_default: Option<String>,
    #[serde(default)]
    host_labels: Option<std::collections::BTreeMap<String, String>>,
}

pub(super) async fn set_domain_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DomainPolicyInput>,
) -> ApiResult<Json<Value>> {
    let user = require_settings_user_async(&state, &headers).await?;
    let clean = |items: Vec<String>| -> Vec<String> {
        items
            .into_iter()
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect()
    };
    let current = state.scenarios.current_effective()?;
    let fallback = current
        .map(|effective| effective.authority.clone())
        .unwrap_or_default();
    let policy = crate::source::AuthorityPolicy {
        primary_hosts: if body.primary_hosts.is_empty() {
            fallback.primary_hosts
        } else {
            clean(body.primary_hosts)
        },
        non_evidence_hosts: if body.non_evidence_hosts.is_empty() {
            fallback.non_evidence_hosts
        } else {
            clean(body.non_evidence_hosts)
        },
        primary_doc_types: if body.primary_doc_types.is_empty() {
            fallback.primary_doc_types
        } else {
            clean(body.primary_doc_types)
        },
        material_default: body
            .material_default
            .filter(|v| crate::source::level_of(v).is_some())
            .unwrap_or(fallback.material_default),
        host_labels: body.host_labels.unwrap_or(fallback.host_labels),
    };
    Ok(Json(
        state.scenarios.set_authority_policy(policy, &user.id)?,
    ))
}


