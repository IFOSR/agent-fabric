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
        required: value.get("required").and_then(Value::as_bool).unwrap_or(true),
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
            anyhow::anyhow!(
                "模块 {} 不在当前任务的有效构建范围内（可能被排除或未构建）",
                module_id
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

/// Build the frozen contract for one plan node.
///
/// `node` fields: assignee, title, scope?, moduleId?, inputs?, expectedOutput?,
/// standards?, mode?. Delegation without any standard is rejected: a task that
/// cannot be judged cannot be formally dispatched.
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
        other => bail!("节点 {} 的执行方式 {} 无效（self|delegate）", node_id, other),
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
        && effective
            .build_report
            .as_ref()
            .is_some_and(|report| report.retained_modules.iter().any(|m| m.requires_independent_review))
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
        .unwrap_or_else(|| {
            node["title"]
                .as_str()
                .unwrap_or(node_id)
                .trim()
                .to_string()
        });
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

/// Stable contract identity derived from task, node and content. Re-planning
/// the same content yields the same id without rewriting historical rows.
pub fn contract_id(task_id: &str, node_id: &str, standard_digest: &str) -> String {
    let digest = crate::scenario::digest_text(&format!("{}\n{}\n{}", task_id, node_id, standard_digest));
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
    if spec.standards.is_empty() {
        // A lightweight self-executed task may carry no standards; it still
        // records scope and result but has nothing itemized to answer.
        return Ok(Vec::new());
    }
    let items = value
        .as_array()
        .cloned()
        .unwrap_or_default();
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
            "not_met" if standard.required => bail!(
                "标准 {} 是必需项且尚未满足，不能作为待验收交付提交。请继续修订；未完成事项可写入 findings 或 unresolved",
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
        bail!(
            "提交缺少必需标准的逐项回应：{}",
            missing.join("、")
        );
    }
    Ok(by_id.into_values().collect())
}

/// Deterministic part of acceptance: the referenced delivery must actually
/// contain what the standard requires.
///
/// `claims` are the claims of confirmed findings belonging to this delivery.
/// A standard carrying domain metrics (from the frozen obligation) cannot be
/// marked `met` without a confirmed claim on one of them, and `minPeriods`
/// distinct periods for that metric when the domain asked for a trend.
fn input_values(inputs: &Value, keys: &[&str]) -> Option<BTreeSet<String>> {
    for key in keys {
        let Some(value) = inputs.get(*key) else {
            continue;
        };
        let mut values = BTreeSet::new();
        if let Some(text) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            values.insert(text.to_string());
        }
        for item in value.as_array().into_iter().flatten() {
            if let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                values.insert(text.to_string());
            }
        }
        if !values.is_empty() {
            return Some(values);
        }
    }
    None
}

/// A claim may only satisfy a standard when it belongs to the input scope the
/// task explicitly declared (entity/period/scope). Missing or mismatching
/// dimensions are rejected; undeclared dimensions are not invented here.
fn claim_matches_inputs(claim: &Value, inputs: &Value) -> bool {
    let checks = [
        (
            input_values(inputs, &["entity", "subject", "主体"]),
            claim["entity"].as_str().map(str::trim),
        ),
        (
            input_values(inputs, &["period", "periods", "期间"]),
            claim["period"].as_str().map(str::trim),
        ),
        (
            input_values(inputs, &["scope", "口径"]),
            claim["scope"].as_str().map(str::trim),
        ),
    ];
    for (allowed, actual) in checks {
        let Some(allowed) = allowed else {
            continue;
        };
        let Some(actual) = actual else {
            return false;
        };
        if !allowed.contains(actual) {
            return false;
        }
    }
    true
}

pub fn verify_deliverables(
    spec: &TaskSpec,
    responses: &[Value],
    claims: &[Value],
    text: &str,
) -> Result<()> {
    for response in responses.iter().filter(|r| r["status"] == "met") {
        let id = response["standardId"].as_str().unwrap_or("");
        let Some(standard) = spec.standards.iter().find(|s| s.id == id) else {
            continue;
        };
        let quote = response["quote"].as_str().unwrap_or("").trim();
        if !quote.is_empty() && !text.contains(quote) {
            bail!(
                "标准 {} 的 quote 不在本次提交的实际内容中；请引用真实结果原文，不要填写占位说明",
                id
            );
        }
        if standard.metrics.is_empty() {
            continue;
        }
        let scoped: Vec<&Value> = claims
            .iter()
            .filter(|claim| claim_matches_inputs(claim, &spec.inputs))
            .collect();
        // A standard's metrics list is an ALL requirement by default. Candidate/
        // alternative metric groups need an explicit schema extension rather than
        // silently accepting any one of several required facts.
        let covered = standard.metrics.iter().all(|metric| {
            let periods: BTreeSet<&str> = scoped
                .iter()
                .filter(|claim| claim["metric"].as_str() == Some(metric.as_str()))
                .map(|claim| claim["period"].as_str().unwrap_or(""))
                .collect();
            periods.len() >= standard.min_periods
        });
        if !covered {
            let scope = [
                ("主体", input_values(&spec.inputs, &["entity", "subject", "主体"])),
                ("期间", input_values(&spec.inputs, &["period", "periods", "期间"])),
                ("口径", input_values(&spec.inputs, &["scope", "口径"])),
            ]
            .iter()
            .filter_map(|(label, values)| values.as_ref().map(|v| format!("{}={:?}", label, v)))
            .collect::<Vec<_>>()
            .join("，");
            bail!(
                "标准 {} 要求 {:?} 的已确认结果（至少 {} 个期间，范围 {}），提交中没有符合任务输入范围的 claim；不能只用说明文字声明已满足",
                id,
                standard.metrics,
                standard.min_periods,
                if scope.is_empty() { "未声明".into() } else { scope }
            );
        }
    }
    Ok(())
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
            normalised.push(json!({"standardId": id, "verdict": verdict, "basis": basis, "note": note}));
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
            }));
        }
        Ok((Vec::new(), normalised))
    } else {
        bail!("decision 必须是 accept 或 rework")
    }
}

/// Human-readable contract sent to the delegated execution. The child then has
/// exactly the same standard version the reviewer will use.
pub fn delegation_brief(spec: &TaskSpec) -> String {
    let standards = spec
        .standards
        .iter()
        .map(|s| {
            format!(
                "- {} [{}]：{}{}",
                s.id,
                if s.required { "必需" } else { "可选" },
                s.requirement,
                if s.detail.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", s.detail)
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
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
        "责任角色：{}\n执行方式：委派\n分工理由：{}\n范围：{}\n依据：冻结版本 {}（需求版本 {}）\n输入：{}\n依赖：{}\n完成标准：{}\n标准版本：{}\n\n验收标准（逐项回应，不得遗漏必需项）：\n{}",
        spec.assignee,
        spec.basis["decisionReason"].as_str().unwrap_or("未记录"),
        spec.scope,
        spec.domain_revision_id,
        spec.requirement_version,
        spec.inputs,
        if deps.is_empty() { "无" } else { &deps },
        spec.expected_output,
        spec.standard_digest,
        standards
    )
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
        let error = validate_review(&spec, "accept", &json!([]), &json!([]), "整体可以").unwrap_err();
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
