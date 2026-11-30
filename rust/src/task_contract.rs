//! Task standards, delivery contracts and itemized acceptance.
//!
//! The framework does not know any business rule here. It binds a plan node to
//! (a) the frozen build modules/standards of the task and (b) the standards the
//! user request adds, freezes that binding into a digest, and then requires the
//! same version at submission, acceptance (delegated) or verification (self).
//!
//! Everything in this module is domain-agnostic: modules, standards, roles and
//! inputs come from the frozen effective scenario or from the plan call.

use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;

use crate::scenario::schema::EffectiveScenario;

fn required_by_default() -> bool {
    true
}

/// One acceptance requirement. `id` is the identifier used by both submission
/// responses and review verdicts; `source` records where the requirement came
/// from (frozen module standard or this user request).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TaskStandard {
    pub id: String,
    pub requirement: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default = "required_by_default")]
    pub required: bool,
    #[serde(default)]
    pub source: String,
    /// Metrics the frozen standard requires (from the domain obligation). A
    /// response that claims `met` must back these with confirmed claims.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Minimum distinct periods required per metric when `metrics` is set.
    #[serde(default = "one_period")]
    pub min_periods: usize,
    /// Frozen knowledge the standard refers to (provenance for the reviewer).
    #[serde(default)]
    pub knowledge_refs: Vec<String>,
}

fn one_period() -> usize {
    1
}

/// Frozen task contract for one plan node. A later plan version creates a new
/// contract instead of silently changing what an existing result was judged by.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSpec {
    pub node_id: String,
    #[serde(default)]
    pub module_id: Option<String>,
    pub assignee: String,
    /// `self` (main Agent does and verifies the work) or `delegate`.
    pub mode: String,
    pub scope: String,
    /// What the work is based on: requirement version, frozen revision,
    /// module knowledge/rules and the standard source.
    #[serde(default)]
    pub basis: Value,
    /// Input scope: materials, subject/period/scope and shared facts.
    #[serde(default)]
    pub inputs: Value,
    pub expected_output: String,
    pub standards: Vec<TaskStandard>,
    pub standard_digest: String,
    /// Stable identity of this contract's content. Re-planning the same node
    /// with the same content keeps this id; changing scope, inputs, standards,
    /// dependencies or basis yields a new id and invalidates older results.
    #[serde(default)]
    pub contract_id: String,
    pub requirement_version: i64,
    #[serde(default)]
    pub domain_revision_id: String,
}

fn digest(spec: &Value) -> String {
    crate::scenario::digest_text(&spec.to_string())
}

/// Parse one standard object from a plan call. Text is never rewritten here:
/// the server only checks that the item is complete enough to be judged.
pub fn parse_standard(value: &Value, source: &str) -> Result<TaskStandard> {
    let id = value["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("标准缺少 id"))?;
    let requirement = value["requirement"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("标准 {} 缺少 requirement（可验收的具体要求）", id))?;
    Ok(TaskStandard {
        id: id.to_string(),
        requirement: requirement.to_string(),
        detail: value["detail"].as_str().unwrap_or("").trim().to_string(),
        required: value
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        source: value["source"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| source.to_string()),
        metrics: value["metrics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        min_periods: value["minPeriods"]
            .as_u64()
            .map(|n| n.max(1) as usize)
            .unwrap_or(1),
        knowledge_refs: value["knowledgeRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    })
}

/// Standards the frozen build contract attaches to a module. The module must be
/// retained in the current build; a reference to a standard that is not in the
/// frozen delivery contract is a build/plan mismatch, not something to invent.
pub fn module_standards(
    effective: &EffectiveScenario,
    module_id: &str,
    assignee: &str,
) -> Result<Vec<TaskStandard>> {
    let Some(report) = effective.build_report.as_ref() else {
        bail!("当前任务冻结版本没有构建模块契约，不能声明 moduleId；请先在领域资产中完成构建");
    };
    let module = report
        .retained_modules
        .iter()
        .find(|m| m.id == module_id)
        .ok_or_else(|| {
            let valid = report
                .retained_modules
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::anyhow!(
                "模块 {} 不在当前任务的有效构建范围内；当前可用 moduleId：{}",
                module_id,
                if valid.is_empty() { "（无）" } else { valid.as_str() }
            )
        })?;
    if !module.roles.iter().any(|role| role == assignee) {
        bail!(
            "模块 {} 的允许承担角色为 {:?}，不包含 {}",
            module_id,
            module.roles,
            assignee
        );
    }
    if module.requires_independent_review && assignee == "main" {
        bail!(
            "模块 {} 要求独立复核，不能由主 Agent 自做并自行核验；请委派给允许的专业角色，再由主 Agent 验收",
            module_id
        );
    }
    let mut out = Vec::new();
    for id in &module.standard_refs {
        let obligation = effective
            .delivery
            .obligations
            .iter()
            .find(|o| &o.id == id)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "模块 {} 引用的标准 {} 不在冻结交付契约中，不能下发",
                    module_id,
                    id
                )
            })?;
        out.push(TaskStandard {
            id: obligation.id.clone(),
            requirement: obligation.title.clone(),
            detail: obligation.instruction.clone(),
            required: true,
            source: format!("module:{}", module_id),
            metrics: obligation.metrics.clone(),
            min_periods: obligation.min_periods.max(1),
            knowledge_refs: obligation.knowledge_refs.clone(),
        });
    }
    Ok(out)
}

/// Specialist roles a frozen module allows. The list keeps the role that was
/// actually assigned: it is the module's declared capability set, not "the
/// roles we skipped". Skipped roles are derived separately.
fn module_specialist_roles(module: &crate::domain::build::Module) -> Vec<String> {
    module
        .roles
        .iter()
        .filter(|role| role.as_str() != "main")
        .cloned()
        .collect()
}

/// Specialist pool for a node: the frozen module's declared roles when a module
/// is bound, otherwise every enabled specialist in the frozen scenario. Never
/// inferred from role names.
fn specialist_pool(
    effective: &EffectiveScenario,
    module: Option<&crate::domain::build::Module>,
) -> Vec<String> {
    match module {
        Some(module) => module_specialist_roles(module),
        None => effective
            .roles
            .iter()
            .filter(|(id, role)| role.enabled && !role.is_main && id.as_str() != "main")
            .map(|(id, _)| id.clone())
            .collect(),
    }
}

fn assignment_basis_label(value: &str) -> Option<&'static str> {
    match value {
        "specialist" => Some("specialist"),
        "no-specialist" => Some("no-specialist"),
        "takeover" => Some("takeover"),
        _ => None,
    }
}

/// Candidate roles exactly as recorded, with shape validation only.
fn parse_candidate_roles(
    effective: &EffectiveScenario,
    node: &Value,
    node_id: &str,
) -> Result<Vec<Value>> {
    let mut candidates: Vec<Value> = Vec::new();
    let Some(raw) = node.get("candidateRoles").filter(|value| !value.is_null()) else {
        return Ok(candidates);
    };
    let items = raw.as_array().ok_or_else(|| {
        anyhow::anyhow!(
            "节点 {}：candidateRoles 须为数组，每项形如 {{\"role\":\"角色ID\",\"fit\":\"fit|partial|none\",\"note\":\"理由\"}}",
            node_id
        )
    })?;
    for item in items {
        let role = item["role"]
            .as_str()
            .map(str::trim)
            .filter(|role| !role.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("节点 {}：candidateRoles 每项必须包含非空 role", node_id)
            })?;
        if candidates
            .iter()
            .any(|existing| existing["role"].as_str() == Some(role))
        {
            bail!("节点 {}：candidateRoles 中角色 {} 重复", node_id, role);
        }
        if effective
            .roles
            .get(role)
            .is_none_or(|definition| !definition.enabled)
        {
            bail!(
                "节点 {}：candidateRoles 中的角色 {} 不在当前启用的场景角色中（不能引用不存在或已停用的角色）",
                node_id,
                role
            );
        }
        let mut entry = json!({ "role": role });
        if let Some(fit) = item.get("fit").filter(|value| !value.is_null()) {
            let fit = fit.as_str().map(str::trim).unwrap_or("");
            if !matches!(fit, "fit" | "partial" | "none") {
                bail!(
                    "节点 {}：角色 {} 的 fit 只能是 fit|partial|none",
                    node_id,
                    role
                );
            }
            entry["fit"] = json!(fit);
        }
        if let Some(note) = item.get("note").filter(|value| !value.is_null()) {
            let note = note.as_str().map(str::trim).ok_or_else(|| {
                anyhow::anyhow!("节点 {}：角色 {} 的 note 须为文本", node_id, role)
            })?;
            if !note.is_empty() {
                entry["note"] = json!(note);
            }
        }
        candidates.push(entry);
    }
    Ok(candidates)
}

/// Roles the record claims as a match (`fit` or `partial`).
fn claimed_matches(candidates: &[Value]) -> Vec<String> {
    candidates
        .iter()
        .filter(|candidate| matches!(candidate["fit"].as_str(), Some("fit") | Some("partial")))
        .filter_map(|candidate| candidate["role"].as_str().map(str::to_string))
        .collect()
}

/// Takeover claim: a takeover is only credible with a prior owner, a reason that
/// is not "busy" (busy means queue), the recovery attempts made, and the prior
/// execution or node those attempts refer to.
fn parse_takeover(node: &Value, node_id: &str) -> Result<Option<Value>> {
    let Some(raw) = node.get("takeover").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    if !raw.is_object() {
        bail!(
            "节点 {}：takeover 须为对象 {{previousOwner, reason, attempts, fromExecutionId|fromNodeId}}",
            node_id
        );
    }
    let previous_owner = raw["previousOwner"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| anyhow::anyhow!("节点 {}：takeover.previousOwner 不能为空", node_id))?;
    let reason = raw["reason"].as_str().map(str::trim).unwrap_or("");
    match reason {
        "failed" | "blocked" => {}
        "busy" | "no-capacity" | "unavailable" => bail!(
            "节点 {}：专业角色繁忙应排队或分批派发，不能以 {} 为由接管（reason 只接受 failed|blocked）",
            node_id,
            reason
        ),
        _ => bail!(
            "节点 {}：takeover.reason 只能是 failed（执行失败且恢复/重派无效）或 blocked（缺数据、授权或业务决定）；不能仅凭文字说明接管",
            node_id
        ),
    }
    let attempts = raw["attempts"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "节点 {}：takeover.attempts 必须写明恢复/重派的实际尝试（如 af.recover_execution 重派 1 次仍失败）",
                node_id
            )
        })?;
    let from_execution = raw["fromExecutionId"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let from_node = raw["fromNodeId"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if from_execution.is_none() && from_node.is_none() {
        bail!(
            "节点 {}：takeover 必须引用前序依据（fromExecutionId 指向该专业角色的失败/阻塞执行，或 fromNodeId 指向同一计划中曾委派给它的节点）",
            node_id
        );
    }
    Ok(Some(json!({
        "previousOwner": previous_owner,
        "reason": reason,
        "attempts": attempts,
        "fromExecutionId": from_execution,
        "fromNodeId": from_node,
    })))
}

/// Record which roles were considered and why this node went to this owner.
///
/// The framework cannot score specialist quality, so it never decides which
/// role fits. It does enforce that a specialist-first choice is *recorded* and
/// internally consistent: self-execution must name its basis, a matching
/// candidate cannot be left to the main Agent, and a takeover must point at a
/// real prior assignment/execution rather than a written excuse.
fn assignment_record(
    effective: &EffectiveScenario,
    node: &Value,
    module: Option<&crate::domain::build::Module>,
    mode: &str,
    assignee: &str,
    node_id: &str,
) -> Result<Value> {
    let candidates = parse_candidate_roles(effective, node, node_id)?;
    let declared = node
        .get("ownerBasis")
        .filter(|value| !value.is_null())
        .map(|value| {
            let text = value.as_str().map(str::trim).unwrap_or("");
            assignment_basis_label(text).ok_or_else(|| {
                anyhow::anyhow!(
                    "节点 {}：ownerBasis 只能是 specialist|no-specialist|takeover",
                    node_id
                )
            })
        })
        .transpose()?;
    let takeover = parse_takeover(node, node_id)?;
    let pool = specialist_pool(effective, module);
    let has_reason = node["decisionReason"]
        .as_str()
        .map(str::trim)
        .is_some_and(|text| !text.is_empty());
    let module_label = module.map(|m| m.id.as_str()).unwrap_or("");
    let fallback = effective.build_report.as_ref().and_then(|r| r.plan.fallback_role.as_deref());
    let is_fallback = fallback == Some(assignee);
    let module_assigns_fallback = is_fallback
        && module.is_some_and(|m| m.roles.iter().any(|role| role == assignee));

    if let Some(fallback) = fallback {
        // A fallback executor never authorizes the reviewer to execute work.
        if mode == "self" || assignee == "main" {
            bail!("节点 {}：请委派专业角色，无匹配角色时委派给 {}，主 Agent 负责验收与汇总", node_id, fallback);
        }
        if assignee == fallback
            && (!has_reason
                || (candidates.is_empty() && !module_assigns_fallback)
                // A role that can contribute inputs cannot necessarily own
                // the whole task. Frozen module ownership takes precedence
                // over the planner's candidate annotations.
                || (!module_assigns_fallback && candidates.iter().any(|candidate|
                    candidate["fit"].as_str() == Some("fit")
                        && candidate["role"].as_str() != Some(fallback))))
        {
            bail!("节点 {}：兜底委派须说明选择理由，有匹配专业角色时应优先委派该角色", node_id);
        }
    }
    if mode == "delegate" {
        if declared.is_some_and(|basis| basis != "specialist") {
            bail!(
                "节点 {}：委派给 {} 时 ownerBasis 应为 specialist，与执行方式矛盾的记录不能作为分工依据",
                node_id,
                assignee
            );
        }
        if takeover.is_some() {
            bail!(
                "节点 {}：takeover 只适用于主 Agent 自做，委派节点不能带接管记录",
                node_id
            );
        }
        let matches = if is_fallback {
            candidates.iter()
                .filter(|candidate| candidate["fit"].as_str() == Some("fit"))
                .filter_map(|candidate| candidate["role"].as_str().map(str::to_string))
                .collect()
        } else {
            claimed_matches(&candidates)
        };
        if !module_assigns_fallback && !matches.is_empty() && !matches.iter().any(|role| role == assignee) {
            bail!(
                "节点 {}：候选角色 {:?} 标记为匹配，但实际委派给 {}；请修正候选匹配结论或改派给匹配角色",
                node_id,
                matches,
                assignee
            );
        }
        return Ok(json!({
            "ownerBasis": "specialist",
            "decisionReason": node["decisionReason"].as_str().map(str::trim).unwrap_or(""),
            "candidateRoles": candidates,
            "specialistRolesAvailable": pool,
            "specialistRolesSkipped": pool.iter().filter(|role| role.as_str() != assignee).cloned().collect::<Vec<_>>(),
        }));
    }

    // Self-execution.
    match declared {
        Some("specialist") => bail!(
            "节点 {}：主 Agent 自做时 ownerBasis 不能写 specialist；{}",
            node_id,
            if pool.is_empty() {
                "当前场景没有专业角色，请写 no-specialist".to_string()
            } else {
                format!(
                    "当前可选专业角色 {:?}，请委派或写 takeover 并引用前序执行",
                    pool
                )
            }
        ),
        Some("takeover") if pool.is_empty() => bail!(
            "节点 {}：当前场景没有专业角色，没有可接管的对象；请写 ownerBasis=no-specialist",
            node_id
        ),
        _ => {}
    }
    let Some(owner_basis) = declared else {
        if pool.is_empty() {
            // No specialist exists at all: the only possible basis is a fact.
            return Ok(json!({
                "ownerBasis": "no-specialist",
                "decisionReason": node["decisionReason"].as_str().map(str::trim).unwrap_or(""),
                "candidateRoles": candidates,
                "specialistRolesAvailable": pool,
                "specialistRolesSkipped": Vec::<String>::new(),
            }));
        }
        bail!(
            "节点 {}：场景中存在专业角色 {:?}，主 Agent 自做必须显式给出分工记录：ownerBasis=no-specialist（无匹配）或 takeover（接管，需前序执行依据）+ decisionReason{}",
            node_id,
            pool,
            if module.is_some() {
                format!("，并在 candidateRoles 中逐项说明模块 {} 的专业角色为何未委派", module_label)
            } else {
                String::new()
            }
        );
    };
    if !has_reason {
        bail!(
            "节点 {}：主 Agent 自做（{}）必须填写 decisionReason，说明候选角色核对结论",
            node_id,
            owner_basis
        );
    }
    if owner_basis == "no-specialist" {
        // A module that names specialists makes them applicable by definition:
        // "nothing matched" would contradict the frozen module declaration.
        if module.is_some() && !pool.is_empty() {
            bail!(
                "节点 {}：模块 {} 已声明专业角色 {:?}，ownerBasis 不能写 no-specialist；如确需主 Agent 接管，请写 takeover 并提供前序执行依据",
                node_id, module_label, pool
            );
        }
        let matches = claimed_matches(&candidates);
        if !matches.is_empty() {
            bail!(
                "节点 {}：候选角色 {:?} 已标记为匹配，却把节点留给主 Agent；匹配即委派，否则请修正候选匹配结论",
                node_id,
                matches
            );
        }
        return Ok(json!({
            "ownerBasis": owner_basis,
            "decisionReason": node["decisionReason"].as_str().map(str::trim).unwrap_or(""),
            "candidateRoles": candidates,
            "specialistRolesAvailable": pool,
            "specialistRolesSkipped": pool,
        }));
    }

    // owner_basis == "takeover"
    let Some(takeover) = takeover else {
        bail!(
            "节点 {}：ownerBasis=takeover 必须附带 takeover 记录（previousOwner、reason=failed|blocked、attempts、fromExecutionId/fromNodeId），不能只写一句理由",
            node_id
        );
    };
    let previous_owner = takeover["previousOwner"].as_str().unwrap_or("");
    if !pool.is_empty() && !pool.iter().any(|role| role == previous_owner) {
        bail!(
            "节点 {}：takeover.previousOwner {} 不在可用专业角色 {:?} 中；接管对象必须是当前场景/模块声明过的角色",
            node_id,
            previous_owner,
            pool
        );
    }
    if previous_owner == assignee {
        bail!(
            "节点 {}：takeover.previousOwner 不能是当前负责人 {}",
            node_id,
            assignee
        );
    }
    let entry = candidates
        .iter()
        .find(|candidate| candidate["role"].as_str() == Some(previous_owner));
    match entry {
        Some(candidate)
            if candidate["note"]
                .as_str()
                .is_some_and(|note| !note.is_empty()) => {}
        Some(_) => bail!(
            "节点 {}：接管 {} 时，candidateRoles 中的 {} 必须写明接管原因（与前序执行一致）",
            node_id,
            module_label,
            previous_owner
        ),
        None => bail!(
            "节点 {}：接管 {} 前必须把 {} 列入 candidateRoles 并写明未委派原因",
            node_id,
            if module_label.is_empty() {
                "专业角色"
            } else {
                module_label
            },
            previous_owner
        ),
    }
    // A takeover must not become a way to skip other specialists that the plan
    // itself still considers suitable: "还有匹配角色" means "continue delegating".
    let still_matching = candidates
        .iter()
        .filter(|candidate| candidate["role"].as_str() != Some(previous_owner))
        .filter(|candidate| matches!(candidate["fit"].as_str(), Some("fit") | Some("partial")))
        .filter_map(|candidate| candidate["role"].as_str())
        .collect::<Vec<_>>();
    if !still_matching.is_empty() {
        bail!(
            "节点 {}：候选角色 {:?} 仍标记为匹配/部分匹配，系统不接受主 Agent 接管；请继续委派给可用专业角色（若确不可用，请将其标为 fit=none 并写明依据）",
            node_id,
            still_matching
        );
    }
    // Every other declared specialist must be listed with an explicit exclusion
    // basis, not merely present in the array.
    for role in &pool {
        if role == previous_owner {
            continue;
        }
        match candidates
            .iter()
            .find(|candidate| candidate["role"].as_str() == Some(role.as_str()))
        {
            Some(candidate)
                if candidate["fit"].as_str() == Some("none")
                    && candidate["note"].as_str().is_some_and(|note| !note.is_empty()) => {}
            Some(_) => bail!(
                "节点 {}：接管时其他专业角色必须标为 fit=none 并写明不可用依据（当前 {} 不符合）",
                node_id,
                role
            ),
            None => bail!(
                "节点 {}：模块 {} 允许专业角色 {:?}；接管时必须在 candidateRoles 中逐项列出并说明排除依据",
                node_id,
                module_label,
                pool
            ),
        }
    }
    Ok(json!({
        "ownerBasis": "takeover",
        "decisionReason": node["decisionReason"].as_str().map(str::trim).unwrap_or(""),
        "candidateRoles": candidates,
        "specialistRolesAvailable": pool,
        "specialistRolesSkipped": pool.iter().filter(|role| role.as_str() != previous_owner).cloned().collect::<Vec<_>>(),
        "takeover": takeover,
    }))
}

/// Assignment record for a deliverable that deliberately has no plan node.
/// Same rule and same contradiction checks; only the container differs.
pub fn lightweight_assignment(effective: &EffectiveScenario, args: &Value) -> Result<Value> {
    assignment_record(effective, args, None, "self", "main", "轻量自做")
}

/// Prior-owner evidence carried by a takeover record (empty when the record is
/// not a takeover).
pub fn takeover_claim(assignment: &Value) -> Option<&Value> {
    assignment.get("takeover").filter(|claim| claim.is_object())
}

/// Build the frozen contract for one plan node.
///
/// `node` fields: assignee, title, scope?, moduleId?, inputs?, expectedOutput?,
/// standards?, mode?. Delegation without any standard is rejected: a task that
/// cannot be judged cannot be formally dispatched. A module that declares
/// specialist roles additionally requires the assignment record above.
pub fn build_spec(
    effective: &EffectiveScenario,
    task_id: &str,
    node: &Value,
    requirement_version: i64,
) -> Result<TaskSpec> {
    let node_id = node["nodeId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("节点缺少 nodeId"))?;
    let assignee = node["assignee"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main");
    let module_id = node["moduleId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mode = match node["mode"].as_str().unwrap_or("") {
        "" => {
            if assignee == "main" {
                "self".to_string()
            } else {
                "delegate".to_string()
            }
        }
        other @ ("self" | "delegate") => other.to_string(),
        other => bail!(
            "节点 {} 的执行方式 {} 无效（self|delegate）",
            node_id,
            other
        ),
    };
    let self_assignee = assignee == "main";
    if mode == "delegate" && self_assignee {
        bail!("节点 {}：主 Agent 自做不应标记为 delegate", node_id);
    }
    if mode == "self" && !self_assignee {
        bail!(
            "节点 {}：role {} 不能以 self 方式执行；请委派给该角色或改由主 Agent 负责",
            node_id,
            assignee
        );
    }

    let mut standards: Vec<TaskStandard> = Vec::new();
    let module_standard_ids: BTreeSet<String> = match &module_id {
        Some(module_id) => {
            let bound = module_standards(effective, module_id, assignee)?;
            let ids = bound.iter().map(|s| s.id.clone()).collect();
            standards.extend(bound);
            ids
        }
        None => BTreeSet::new(),
    };
    // Frozen standards keep their only authoritative definition. Without this
    // check, omitting `moduleId` would let a plan redefine e.g. STD-LIQUIDITY
    // as an arbitrary sentence and silently drop its required checks.
    let frozen_ids: BTreeSet<String> = effective
        .delivery
        .obligations
        .iter()
        .map(|o| o.id.clone())
        .collect();
    for item in node["standards"].as_array().into_iter().flatten() {
        let id = item["id"].as_str().unwrap_or("").trim();
        if frozen_ids.contains(id) && !module_standard_ids.contains(id) {
            bail!(
                "标准 {} 是当前冻结领域的已有标准，只能通过模块 moduleId 引用，不能用任务标准重新定义（可另起不冲突的标准 ID）",
                id
            );
        }
        standards.push(parse_standard(item, "task")?);
    }

    // The same requirement keeps exactly one authoritative definition: a plan
    // may add requirements but must not rewrite a frozen module standard.
    let mut seen = BTreeSet::new();
    let mut deduped: Vec<TaskStandard> = Vec::new();
    for standard in standards {
        if !seen.insert(standard.id.clone()) {
            let existing = deduped.iter().find(|s| s.id == standard.id).unwrap();
            if existing.requirement != standard.requirement
                || existing.detail != standard.detail
                || existing.required != standard.required
            {
                bail!(
                    "标准 {} 与构建定义不一致；任务可以补充新标准，但不能改写已冻结的领域标准",
                    standard.id
                );
            }
            continue;
        }
        deduped.push(standard);
    }
    if mode == "delegate" && deduped.is_empty() {
        bail!(
            "节点 {} 缺少验收标准，不能正式派发。请先声明适用标准（模块标准或本次用户要求的可验收条件）",
            node_id
        );
    }
    if !deduped.is_empty() && deduped.iter().all(|s| !s.required) {
        bail!(
            "节点 {} 的标准没有任何必需项，无法据此判断完成；请至少声明一条必需标准",
            node_id
        );
    }
    // When the effective build contains an independently reviewed module, the
    // main Agent cannot opt out of that module by inventing a custom standard.
    // It must select the module (moduleId) or delegate to an allowed role.
    if module_id.is_none()
        && assignee == "main"
        && !deduped.is_empty()
        && effective.build_report.as_ref().is_some_and(|report| {
            report
                .retained_modules
                .iter()
                .any(|m| m.requires_independent_review)
        })
    {
        bail!(
            "节点 {}：当前构建包含独立复核模块，主 Agent 不能用自定义标准替代模块能力；请使用 moduleId 选择模块，或委派给允许的专业角色",
            node_id
        );
    }

    let scope = node["scope"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| node["title"].as_str().unwrap_or(node_id).trim().to_string());
    let expected_output = node["expectedOutput"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            module_id
                .as_ref()
                .and_then(|id| {
                    effective
                        .build_report
                        .as_ref()?
                        .retained_modules
                        .iter()
                        .find(|m| &m.id == id)
                })
                .map(|m| m.outputs.join(" / "))
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "结构化结论、输入依据与证据引用".to_string());
    let module = module_id.as_ref().and_then(|id| {
        effective
            .build_report
            .as_ref()?
            .retained_modules
            .iter()
            .find(|m| &m.id == id)
    });
    if module.is_some_and(|m| !m.depends_on.is_empty())
        && node["deps"]
            .as_array()
            .map(|deps| deps.is_empty())
            .unwrap_or(true)
    {
        bail!(
            "节点 {} 选择的模块声明了前置模块 {:?}；计划节点必须显式声明对应依赖",
            node_id,
            module.unwrap().depends_on
        );
    }
    let mut basis = json!({
        "requirementVersion": requirement_version,
        "revisionId": effective.revision_id,
        "effectiveDigest": effective.digest,
        "moduleId": module_id,
        "knowledgeRefs": module.map(|m| m.knowledge_refs.clone()).unwrap_or_default(),
        "ruleRefs": module.map(|m| m.rule_refs.clone()).unwrap_or_default(),
        "standardSource": if module.is_some() { "frozen-build" } else { "task-request" },
        "deliveryRequired": node["deliveryRequired"].as_bool().unwrap_or(true),
        "deps": node["deps"].clone(),
        "scopeStatement": effective
            .build_report
            .as_ref()
            .map(|r| r.plan.scope.clone())
            .unwrap_or_default(),
    });
    // An explanation of the choice, not an authorization or delivery condition.
    // Keep old callers valid and never invent a reason on the Agent's behalf.
    if let Some(reason) = node.get("decisionReason") {
        let reason = reason
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| anyhow::anyhow!("decisionReason 须为非空文本；旧调用可省略"))?;
        basis["decisionReason"] = json!(reason);
    }
    // Who was considered and why this owner was chosen. Audit record of the
    // assignment decision; it never authorizes work by itself.
    basis["assignment"] =
        assignment_record(effective, node, module, mode.as_str(), assignee, node_id)?;
    if module.is_some_and(|m| m.requires_independent_review) {
        basis["requiresIndependentReview"] = json!(true);
    }
    let inputs = if node["inputs"].is_null() {
        json!({})
    } else {
        node["inputs"].clone()
    };
    let mut spec = TaskSpec {
        node_id: node_id.to_string(),
        module_id: module_id.clone(),
        assignee: assignee.to_string(),
        mode,
        scope,
        basis,
        inputs,
        expected_output,
        standards: deduped,
        standard_digest: String::new(),
        contract_id: String::new(),
        requirement_version,
        domain_revision_id: effective.revision_id.clone(),
    };
    spec.standard_digest = standard_digest(&spec);
    spec.contract_id = contract_id(task_id, node_id, &spec.standard_digest);
    Ok(spec)
}

/// Content identity of a task contract.
///
/// It covers everything that changes what the owner must deliver and how it is
/// judged: standards, scope, output, inputs (subject/period/scope and shared
/// data), dependencies and the frozen basis (revision, knowledge, rules).
///
/// The task-level `requirementVersion` is intentionally excluded: a user
/// requirement change that leaves an unaffected node's contract content intact
/// must not invalidate that node's completed work. Changed scope/standards/
/// inputs still produce a new identity.
pub fn standard_digest(spec: &TaskSpec) -> String {
    let mut basis = spec.basis.clone();
    if let Some(object) = basis.as_object_mut() {
        object.remove("requirementVersion");
        // Clarifying the explanation alone must not invalidate ongoing work.
        // Actual owner, mode, inputs and standards remain part of the digest.
        object.remove("decisionReason");
        object.remove("assignment");
    }
    basis["deps"] = spec.basis["deps"].clone();
    digest(&json!({
        "nodeId": spec.node_id,
        "moduleId": spec.module_id,
        "assignee": spec.assignee,
        "mode": spec.mode,
        "scope": spec.scope,
        "expectedOutput": spec.expected_output,
        "standards": spec.standards,
        "inputs": spec.inputs,
        "basis": basis,
    }))
}

/// Work identity: what the node must deliver and be judged by, excluding who
/// executes it (`assignee`/`mode`) and the assignment explanation. A takeover may
/// only reuse a prior failure of the *same* work: same module, scope, inputs,
/// expected output, standards and frozen basis.
pub fn work_digest(spec: &TaskSpec) -> String {
    let mut basis = spec.basis.clone();
    if let Some(object) = basis.as_object_mut() {
        object.remove("assignment");
        object.remove("decisionReason");
        object.remove("requirementVersion");
        object.remove("deps");
    }
    digest(&json!({
        "nodeId": spec.node_id,
        "moduleId": spec.module_id,
        "scope": spec.scope,
        "expectedOutput": spec.expected_output,
        "standards": spec.standards,
        "inputs": spec.inputs,
        "deps": spec.basis["deps"],
        "basis": basis,
    }))
}

/// Stable contract identity derived from task, node and content. Re-planning
/// the same content yields the same id without rewriting historical rows.
pub fn contract_id(task_id: &str, node_id: &str, standard_digest: &str) -> String {
    let digest =
        crate::scenario::digest_text(&format!("{}\n{}\n{}", task_id, node_id, standard_digest));
    format!("ct_{}", &digest[..20])
}

/// Whether a bound contract is still the current one for its node.
pub fn contract_is_current(
    current: &TaskSpec,
    bound_contract_id: &str,
    bound_digest: &str,
) -> bool {
    if !bound_contract_id.is_empty() && !current.contract_id.is_empty() {
        return current.contract_id == bound_contract_id;
    }
    // Rows created before contract ids were introduced can only be compared by
    // their (now complete) content digest.
    !bound_digest.is_empty() && current.standard_digest == bound_digest
}

pub fn store_spec(
    tx: &rusqlite::Transaction<'_>,
    task_id: &str,
    plan_version: i64,
    spec: &TaskSpec,
    created_at: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO task_specs (id,task_id,plan_version,node_id,module_id,assignee,mode,scope,basis,inputs,expected_output,standards,standard_digest,contract_id,requirement_version,domain_revision_id,created_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            crate::db::new_id("spec"),
            task_id,
            plan_version,
            spec.node_id,
            spec.module_id,
            spec.assignee,
            spec.mode,
            spec.scope,
            spec.basis.to_string(),
            spec.inputs.to_string(),
            spec.expected_output,
            serde_json::to_string(&spec.standards)?,
            spec.standard_digest,
            spec.contract_id,
            spec.requirement_version,
            spec.domain_revision_id,
            created_at
        ],
    )?;
    Ok(())
}

pub fn spec_from_row_public(row: &Value) -> Result<TaskSpec> {
    spec_from_row(row)
}

fn spec_from_row(row: &Value) -> Result<TaskSpec> {
    Ok(TaskSpec {
        node_id: row["node_id"].as_str().unwrap_or("").to_string(),
        module_id: row["module_id"].as_str().map(str::to_string),
        assignee: row["assignee"].as_str().unwrap_or("").to_string(),
        mode: row["mode"].as_str().unwrap_or("").to_string(),
        scope: row["scope"].as_str().unwrap_or("").to_string(),
        basis: serde_json::from_str(row["basis"].as_str().unwrap_or("{}"))
            .unwrap_or_else(|_| json!({})),
        inputs: serde_json::from_str(row["inputs"].as_str().unwrap_or("{}"))
            .unwrap_or_else(|_| json!({})),
        expected_output: row["expected_output"].as_str().unwrap_or("").to_string(),
        standards: serde_json::from_str(row["standards"].as_str().unwrap_or("[]"))
            .unwrap_or_default(),
        standard_digest: row["standard_digest"].as_str().unwrap_or("").to_string(),
        contract_id: {
            let stored = row["contract_id"].as_str().unwrap_or("");
            if stored.is_empty() {
                contract_id(
                    row["task_id"].as_str().unwrap_or(""),
                    row["node_id"].as_str().unwrap_or(""),
                    row["standard_digest"].as_str().unwrap_or(""),
                )
            } else {
                stored.to_string()
            }
        },
        requirement_version: row["requirement_version"].as_i64().unwrap_or(1),
        domain_revision_id: row["domain_revision_id"].as_str().unwrap_or("").to_string(),
    })
}

/// Current plan version of the task, or 0 when no plan exists yet.
pub fn current_plan_version(conn: &rusqlite::Connection, task_id: &str) -> i64 {
    conn.query_row(
        "SELECT plan_version FROM tasks WHERE id=?",
        params![task_id],
        |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(0)
}

/// Contract of a node in the current plan version.
pub fn load_spec(
    conn: &rusqlite::Connection,
    task_id: &str,
    node_id: &str,
) -> Result<Option<TaskSpec>> {
    let version = current_plan_version(conn, task_id);
    if version <= 0 {
        return Ok(None);
    }
    let row: Option<Value> = crate::db::get_json(
        conn,
        "SELECT * FROM task_specs WHERE task_id=? AND plan_version=? AND node_id=?",
        params![task_id, version, node_id],
    )?;
    row.as_ref().map(spec_from_row).transpose()
}

fn normalised_id(value: &Value) -> Option<&str> {
    value["standardId"]
        .as_str()
        .or_else(|| value["id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn text_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// Validate the submission's per-standard self check.
///
/// Every required standard must be answered with a location or evidence and a
/// status. A required item may not be submitted as `not_met`: partial work is
/// kept as findings/progress, but it cannot be offered as a finished delivery.
/// `not_applicable` must explain why the standard does not apply.
pub fn validate_responses(spec: &TaskSpec, value: &Value) -> Result<Vec<Value>> {
    validate_responses_with(spec, value, false)
}

/// Validate responses with an explicit limited-result authorization. A required
/// standard may be `not_met` only when the caller carries a non-empty limited
/// reason; the result must still explain every unmet item and cannot be treated
/// as a full pass later.
pub fn validate_responses_with(
    spec: &TaskSpec,
    value: &Value,
    allow_limited: bool,
) -> Result<Vec<Value>> {
    if spec.standards.is_empty() {
        // A lightweight self-executed task may carry no standards; it still
        // records scope and result but has nothing itemized to answer.
        return Ok(Vec::new());
    }
    let items = value.as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        bail!(
            "提交必须逐项回应任务标准（standardResponses）：{}",
            standard_ids(spec)
        );
    }
    let mut by_id: std::collections::BTreeMap<String, Value> = Default::default();
    for item in items {
        let id = normalised_id(&item)
            .ok_or_else(|| anyhow::anyhow!("standardResponses 项缺少 standardId"))?
            .to_string();
        if !spec.standards.iter().any(|s| s.id == id) {
            bail!("standardResponses 引用了任务未下发的标准 {}", id);
        }
        let status = item["status"].as_str().unwrap_or("").trim();
        if !matches!(status, "met" | "not_met" | "not_applicable") {
            bail!(
                "标准 {} 的回应状态 {} 无效（met|not_met|not_applicable）",
                id,
                status
            );
        }
        let standard = spec.standards.iter().find(|s| s.id == id).unwrap();
        let location = item["location"].as_str().unwrap_or("").trim();
        let note = item["note"].as_str().unwrap_or("").trim();
        let evidence = text_list(&item["evidenceRefs"]);
        let finding_refs = text_list(&item["findingRefs"]);
        let artifact_refs = text_list(&item["artifactRefs"]);
        let quote = item["quote"].as_str().unwrap_or("").trim();
        if status == "met"
            && location.is_empty()
            && evidence.is_empty()
            && finding_refs.is_empty()
            && artifact_refs.is_empty()
            && quote.chars().count() < 8
        {
            bail!(
                "标准 {} 标记为已满足，但没有绑定任何实际交付：请给出交付位置（location）、findingRefs（已确认结论）、evidenceRefs（资料来源）、artifactRefs（交付文件），或 quote 一段实际结果原文",
                id
            );
        }
        match status {
            "not_met" if standard.required && !allow_limited => bail!(
                "标准 {} 是必需项且尚未满足，不能作为完整交付提交。如用户已明确授权限定范围，请传入 limitedReason 后重试；未完成事项必须逐项说明",
                id
            ),
            "not_met" if standard.required && note.is_empty() => bail!(
                "标准 {} 按受限结果提交时，必须说明未满足原因、来源限制和影响",
                id
            ),
            "not_met" if note.is_empty() => {
                bail!("标准 {} 标记为 not_met，必须说明未满足原因", id)
            }
            "not_applicable" if note.is_empty() => bail!(
                "标准 {} 标记为不适用，必须按原标准说明不适用依据",
                id
            ),
            _ => {}
        }
        if by_id.contains_key(&id) {
            bail!("标准 {} 被重复回应", id);
        }
        by_id.insert(
            id.clone(),
            json!({
                "standardId": id,
                "status": status,
                "location": location,
                "evidenceRefs": evidence,
                "findingRefs": finding_refs,
                "artifactRefs": artifact_refs,
                "quote": quote,
                "note": note,
            }),
        );
    }
    let missing: Vec<String> = spec
        .standards
        .iter()
        .filter(|s| s.required && !by_id.contains_key(&s.id))
        .map(|s| s.id.clone())
        .collect();
    if !missing.is_empty() {
        bail!("提交缺少必需标准的逐项回应：{}", missing.join("、"));
    }
    Ok(by_id.into_values().collect())
}

/// Review material, not an automated business verdict. Natural-language task
/// inputs and answers need not have identical spelling. The main Agent judges
/// scope, comparability, coverage and meaning against the frozen evidence.
pub fn semantic_review_material(
    spec: &TaskSpec,
    responses: &[Value],
    claims: &[Value],
    text: &str,
) -> Vec<Value> {
    spec.standards.iter().map(|standard| {
        let response = responses.iter().find(|r| r["standardId"] == standard.id);
        let metrics: Vec<Value> = standard.metrics.iter().map(|metric| {
            let mut candidates: Vec<Value> = claims.iter()
                .filter(|c| c["metric"].as_str() == Some(metric.as_str()))
                .cloned().collect();
            candidates.sort_by_key(Value::to_string);
            candidates.dedup();
            json!({"metric":metric,"claims":candidates})
        }).collect();
        let quote = response.and_then(|r| r["quote"].as_str()).unwrap_or("");
        json!({
            "standardId": standard.id,
            "requirement": standard.requirement,
            "detail": standard.detail,
            "required": standard.required,
            "expectedInputs": spec.inputs,
            "minPeriods": standard.min_periods,
            "response": response,
            "metricEvidence": metrics,
            "responseQuoteFoundLiterally": quote.is_empty() || text.contains(quote),
            "reviewInstruction": "由主 Agent 阅读实际交付和冻结证据，判断语义是否满足要求；主体、期间、口径需结合上下文核实，不按字符串相等判定。指标列表只列出同ID候选，不代表业务覆盖结论；别名、表格及证据中的等价表达也须检查。缺少证据或存在真实不一致时退回原角色；引用文字不逐字一致时辨别是释义还是错误引述。逐项记录判断依据，不把提交状态或自动提示当作通过。"
        })
    }).collect()
}

fn standard_ids(spec: &TaskSpec) -> String {
    spec.standards
        .iter()
        .map(|s| format!("{}({})", s.id, s.requirement))
        .collect::<Vec<_>>()
        .join("；")
}

/// Validate an itemized acceptance decision.
///
/// Accept requires a `pass` verdict for every required standard, in addition to
/// the submission's own responses. Rework must point at concrete standards with
/// a location, the problem and the expected change, so the owner can revise.
pub fn validate_review(
    spec: &TaskSpec,
    decision: &str,
    standard_reviews: &Value,
    rework_items: &Value,
    feedback: &str,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let reviews = standard_reviews.as_array().cloned().unwrap_or_default();
    let items = rework_items.as_array().cloned().unwrap_or_default();
    if decision == "accept" {
        if reviews.is_empty() {
            bail!(
                "验收必须按同一版本标准逐项记录结论（standardReviews）：{}",
                standard_ids(spec)
            );
        }
        let mut seen = BTreeSet::new();
        let mut normalised = Vec::new();
        for item in &reviews {
            let id = normalised_id(item)
                .ok_or_else(|| anyhow::anyhow!("standardReviews 项缺少 standardId"))?
                .to_string();
            if !spec.standards.iter().any(|s| s.id == id) {
                bail!("standardReviews 引用了任务未下发的标准 {}", id);
            }
            if !seen.insert(id.clone()) {
                bail!("标准 {} 的验收结论重复", id);
            }
            let verdict = item["verdict"].as_str().unwrap_or("").trim();
            if !matches!(verdict, "pass" | "fail") {
                bail!("标准 {} 的验收结论 {} 无效（pass|fail）", id, verdict);
            }
            let basis = item["basis"].as_str().unwrap_or("").trim();
            let note = item["note"].as_str().unwrap_or("").trim();
            if verdict == "fail" {
                bail!(
                    "标准 {} 未通过，不能验收通过；请用 decision=rework 并写明位置与修改要求",
                    id
                );
            }
            if basis.is_empty() && note.is_empty() {
                bail!("标准 {} 判定通过，必须说明判断依据（basis 或 note）", id);
            }
            normalised
                .push(json!({"standardId": id, "verdict": verdict, "basis": basis, "note": note}));
        }
        let missing: Vec<String> = spec
            .standards
            .iter()
            .filter(|s| s.required && !seen.contains(&s.id))
            .map(|s| s.id.clone())
            .collect();
        if !missing.is_empty() {
            bail!("验收缺少必需标准的逐项结论：{}", missing.join("、"));
        }
        Ok((normalised, Vec::new()))
    } else if decision == "rework" {
        if items.is_empty() {
            bail!(
                "退回必须指出具体标准、位置和修改要求（reworkItems）。反馈：{}",
                if feedback.trim().is_empty() {
                    "（空）"
                } else {
                    feedback
                }
            );
        }
        let mut normalised = Vec::new();
        for item in &items {
            let id = normalised_id(item)
                .ok_or_else(|| anyhow::anyhow!("reworkItems 项缺少 standardId"))?
                .to_string();
            if !spec.standards.iter().any(|s| s.id == id) {
                bail!("reworkItems 引用了任务未下发的标准 {}", id);
            }
            for (field, label) in [
                ("location", "位置"),
                ("issue", "问题依据"),
                ("expectedChange", "预期修改结果"),
            ] {
                if item[field].as_str().unwrap_or("").trim().is_empty() {
                    bail!("退回标准 {} 必须填写{}（{}）", id, label, field);
                }
            }
            normalised.push(json!({
                "standardId": id,
                "location": item["location"].as_str().unwrap_or("").trim(),
                "issue": item["issue"].as_str().unwrap_or("").trim(),
                "expectedChange": item["expectedChange"].as_str().unwrap_or("").trim(),
                "keep": item["keep"].as_str().unwrap_or("").trim(),
                "editTargets": item["editTargets"].clone(),
                "checks": item["checks"].clone(),
            }));
        }
        Ok((Vec::new(), normalised))
    } else {
        bail!("decision 必须是 accept 或 rework")
    }
}

/// Factor out boilerplate sentences repeated across 3+ standard details into a
/// shared note at the top of the delegation brief, keeping every unique rule,
/// formula, and condition intact without repeating the same prose 40 times.
fn compact_standard_details(standards: &[TaskStandard]) -> (Vec<String>, Vec<String>) {
    let mut sentence_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let split_sentences = |detail: &str| -> Vec<String> {
        detail
            .split('。')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("{s}。"))
            .collect()
    };
    for s in standards {
        let mut seen_in_item = std::collections::HashSet::new();
        for sent in split_sentences(&s.detail) {
            if sent.chars().count() >= 16 && seen_in_item.insert(sent.clone()) {
                *sentence_counts.entry(sent).or_insert(0) += 1;
            }
        }
    }
    let shared_set: std::collections::HashSet<String> = sentence_counts
        .into_iter()
        .filter(|(_, count)| *count >= 3)
        .map(|(sent, _)| sent)
        .collect();
    let mut shared_ordered: Vec<String> = Vec::new();
    let mut shared_seen = std::collections::HashSet::new();
    let mut per_item: Vec<String> = Vec::with_capacity(standards.len());
    for s in standards {
        if s.detail.trim().is_empty() {
            per_item.push(String::new());
            continue;
        }
        let mut unique_parts = Vec::new();
        for sent in split_sentences(&s.detail) {
            if shared_set.contains(&sent) {
                if shared_seen.insert(sent.clone()) {
                    shared_ordered.push(sent);
                }
            } else {
                unique_parts.push(sent);
            }
        }
        per_item.push(unique_parts.join(""));
    }
    (shared_ordered, per_item)
}

/// Human-readable contract sent to the delegated execution. The child then has
/// exactly the same standard version the reviewer will use.
pub fn delegation_brief(spec: &TaskSpec) -> String {
    let (shared_notes, unique_details) = compact_standard_details(&spec.standards);
    let standards = spec
        .standards
        .iter()
        .zip(unique_details.iter())
        .map(|(s, detail)| {
            format!(
                "- {} [{}]：{}{}",
                s.id,
                if s.required { "必需" } else { "可选" },
                s.requirement,
                if detail.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", detail)
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let shared_block = if shared_notes.is_empty() {
        String::new()
    } else {
        format!(
            "\n通用要求（适用于下列各项标准）：{}\n",
            shared_notes.join("")
        )
    };
    let deps = spec.basis["deps"]
        .as_array()
        .map(|d| {
            d.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("、")
        })
        .unwrap_or_default();
    format!(
        "责任角色：{}\n执行方式：委派\n分工理由：{}\n分工记录：{}\n范围：{}\n依据：冻结版本 {}（需求版本 {}）\n输入：{}\n依赖：{}\n完成标准：{}\n标准版本：{}\n\n验收标准（逐项回应，不得遗漏必需项）：{}\n{}",
        spec.assignee,
        spec.basis["decisionReason"].as_str().unwrap_or("未记录"),
        assignment_summary(&spec.basis),
        spec.scope,
        spec.domain_revision_id,
        spec.requirement_version,
        spec.inputs,
        if deps.is_empty() { "无" } else { &deps },
        spec.expected_output,
        spec.standard_digest,
        shared_block,
        standards
    )
}

/// One-line, auditable rendering of the assignment record. Missing records stay
/// missing: the framework never invents the reason or the candidates.
pub fn assignment_summary(basis: &Value) -> String {
    let record = &basis["assignment"];
    let owner_basis = record["ownerBasis"].as_str().unwrap_or("");
    let label = match owner_basis {
        "specialist" => "专业角色（职能匹配）",
        "no-specialist" => "无匹配专业角色，主 Agent 自做",
        "takeover" => "主 Agent 接管（已记录责任变更）",
        _ => "未记录",
    };
    let candidates = record["candidateRoles"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let role = item["role"].as_str().unwrap_or("");
                    let fit = match item["fit"].as_str() {
                        Some("fit") => "匹配",
                        Some("partial") => "部分匹配",
                        Some("none") => "不匹配",
                        _ => "未标注",
                    };
                    match item["note"].as_str() {
                        Some(note) if !note.is_empty() => format!("{}（{}：{}）", role, fit, note),
                        _ => format!("{}（{}）", role, fit),
                    }
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if owner_basis.is_empty() {
        return "未记录".into();
    }
    if candidates.is_empty() {
        label.to_string()
    } else {
        format!("{}；候选：{}", label, candidates.join("、"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> TaskSpec {
        TaskSpec {
            node_id: "financial".into(),
            module_id: Some("liquidity".into()),
            assignee: "financial-analyst".into(),
            mode: "delegate".into(),
            scope: "核算流动性".into(),
            basis: json!({}),
            inputs: json!({}),
            expected_output: "计算结果".into(),
            standards: vec![
                TaskStandard {
                    id: "STD-A".into(),
                    requirement: "使用冻结公式".into(),
                    detail: String::new(),
                    required: true,
                    source: "module:m".into(),
                    metrics: Vec::new(),
                    min_periods: 1,
                    knowledge_refs: Vec::new(),
                },
                TaskStandard {
                    id: "STD-B".into(),
                    requirement: "说明来源".into(),
                    detail: String::new(),
                    required: true,
                    source: "task".into(),
                    metrics: Vec::new(),
                    min_periods: 1,
                    knowledge_refs: Vec::new(),
                },
            ],
            standard_digest: "digest".into(),
            contract_id: "ct_test".into(),
            requirement_version: 1,
            domain_revision_id: "rev".into(),
        }
    }

    #[test]
    fn responses_must_cover_required_standards_and_locations() {
        let spec = spec();
        let error = validate_responses(
            &spec,
            &json!([{"standardId":"STD-A","status":"met","location":"§2.1","quote":"按冻结公式重新计算"}]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("STD-B"), "{error}");

        let error = validate_responses(
            &spec,
            &json!([
                {"standardId":"STD-A","status":"met"},
                {"standardId":"STD-B","status":"met"}
            ]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("实际交付"), "{error}");

        let error = validate_responses(
            &spec,
            &json!([
                {"standardId":"STD-A","status":"not_met","note":"缺数据"},
                {"standardId":"STD-B","status":"met","location":"§3","quote":"来源定位已核对"}
            ]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("必需项"), "{error}");

        let error = validate_responses(
            &spec,
            &json!([
                {"standardId":"STD-A","status":"not_applicable"},
                {"standardId":"STD-B","status":"met","location":"§3","quote":"来源定位已核对"}
            ]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("不适用"), "{error}");

        let ok = validate_responses(
            &spec,
            &json!([
                {"standardId":"STD-A","status":"met","location":"§2.1","quote":"按冻结公式重新计算"},
                {"standardId":"STD-B","status":"met","evidenceRefs":["ev_1"]}
            ]),
        )
        .unwrap();
        assert_eq!(ok.len(), 2);
    }

    #[test]
    fn review_requires_itemized_verdicts_and_rework_items() {
        let spec = spec();
        let error =
            validate_review(&spec, "accept", &json!([]), &json!([]), "整体可以").unwrap_err();
        assert!(error.to_string().contains("逐项"), "{error}");
        let error = validate_review(
            &spec,
            "accept",
            &json!([{"standardId":"STD-A","verdict":"pass","basis":"已核对公式"}]),
            &json!([]),
            "",
        )
        .unwrap_err();
        assert!(error.to_string().contains("STD-B"), "{error}");
        let error = validate_review(
            &spec,
            "accept",
            &json!([
                {"standardId":"STD-A","verdict":"pass","basis":"已核对公式"},
                {"standardId":"STD-B","verdict":"fail","basis":"来源缺失"}
            ]),
            &json!([]),
            "",
        )
        .unwrap_err();
        assert!(error.to_string().contains("未通过"), "{error}");
        let (reviews, _) = validate_review(
            &spec,
            "accept",
            &json!([
                {"standardId":"STD-A","verdict":"pass","basis":"已核对公式"},
                {"standardId":"STD-B","verdict":"pass","basis":"来源已核对"}
            ]),
            &json!([]),
            "",
        )
        .unwrap();
        assert_eq!(reviews.len(), 2);
        let error = validate_review(&spec, "rework", &json!([]), &json!([]), "再改改").unwrap_err();
        assert!(error.to_string().contains("reworkItems"), "{error}");
        let error = validate_review(
            &spec,
            "rework",
            &json!([]),
            &json!([{"standardId":"STD-B","location":"§3 第2段","issue":"来源缺失"}]),
            "",
        )
        .unwrap_err();
        assert!(error.to_string().contains("预期修改结果"), "{error}");
        let (_, items) = validate_review(
            &spec,
            "rework",
            &json!([]),
            &json!([{"standardId":"STD-B","location":"§3 第2段","issue":"来源缺失","expectedChange":"补充取证与来源"}]),
            "请修订",
        )
        .unwrap();
        assert_eq!(items[0]["standardId"], "STD-B");
    }
}
