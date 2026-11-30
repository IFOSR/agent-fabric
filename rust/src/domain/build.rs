//! Build-plane scope and issue ledger. Execution only consumes the compiled assets.
//! No domain names, thresholds or business formulas belong here.
use super::manifest::{ComposedPackage, LintIssue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildPlan {
    pub version: String,
    pub scope: String,
    pub authorization: String,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub source_file: String,
    pub modules: Vec<Module>,
    /// Legacy plans omit these fields and retain their closed skill scope.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_role: Option<String>,
    #[serde(default)]
    pub issues: Vec<BuildIssue>,
    /// Replaces historical role instructions, which may promise excluded work.
    pub role_prompts: BTreeMap<String, String>,
    pub instructions: String,
    /// Retain assets whose status is still pending, keeping the pending status
    /// visible at execution. Requires an explicit authorization below and is
    /// recorded as a warning, never silently treated as confirmed.
    /// full: must cover every required section and every delivery standard.
    /// module: only the modules it declares (restricted experiments and pilots).
    #[serde(default = "default_coverage")]
    pub coverage: String,
    #[serde(default)]
    pub allow_pending_assets: bool,
    #[serde(default)]
    pub pending_asset_authorization: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Module {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub section_key: String,
    pub roles: Vec<String>,
    /// The executor must differ from the main Agent that accepts the result.
    /// Absent/false preserves the serialization and behavior of existing builds.
    #[serde(default, skip_serializing_if = "is_false")]
    pub requires_independent_review: bool,
    pub outputs: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub knowledge_refs: Vec<String>,
    #[serde(default)]
    pub rule_refs: Vec<String>,
    pub standard_refs: Vec<String>,
    /// Optional document fragment, with exactly this module's section key.
    #[serde(default)]
    pub template: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildIssue {
    pub id: String,
    pub message: String,
    pub sources: Vec<String>,
    pub asset_refs: Vec<String>,
    pub modules: Vec<String>,
    /// open | excluded | resolved. Exclusion needs the explicit build authorization.
    pub status: String,
    #[serde(default)]
    pub resolution: String,
    /// Concrete findings for reviewers, independent of the proposed disposition.
    /// Omit for legacy catalogs to keep frozen build and review digests stable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<BuildFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildFinding {
    pub subject: String,
    pub observation: String,
    pub question: String,
    pub source: String,
}

fn is_zero(value: &u32) -> bool { *value == 0 }

fn default_coverage() -> String {
    "module".into()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    pub plan: BuildPlan,
    pub retained_modules: Vec<Module>,
    /// Module -> initiating issue or excluded dependency.
    pub excluded_modules: BTreeMap<String, String>,
    /// Original definitions stay in the immutable build record, never model context.
    pub omitted_assets: Vec<Value>,
    /// Only assertion counts and case identities are part of the revision.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub replay_passed: BTreeMap<String, usize>,
    pub catalog_digest: String,
    pub effective_digest: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub digest_version: u32,
    /// Compile-time warnings retained with the frozen revision (e.g. pending assets).
    #[serde(default)]
    pub issues: Vec<LintIssue>,
}

fn is_user_selected_method(entry: &super::manifest::KnowledgeEntry) -> bool {
    entry.authority == "user_delegated_method"
        && matches!(
            entry.status.as_str(),
            "selected_for_assessment" | "selected_for_credit_assessment"
        )
}

fn issue(code: &str, pointer: String, message: impl Into<String>) -> LintIssue {
    LintIssue {
        code: code.into(),
        severity: "error".into(),
        pointer,
        message: message.into(),
    }
}
fn digest(value: &Value) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(value).unwrap())
    )
}

/// Called once after package composition, before the existing static checker.
/// The contract is an explicit closed scope, not a runtime filter or severity override.
pub fn compile(package: &mut ComposedPackage) {
    let Some(plan) = package.build.clone() else {
        return;
    };
    let mut errors = Vec::new();
    let mut fail = |code: &str, id: &str, message: String| {
        errors.push(issue(code, format!("/build/{id}"), message));
    };
    let pending_allowed =
        plan.allow_pending_assets && !plan.pending_asset_authorization.trim().is_empty();
    let mut warnings: Vec<LintIssue> = Vec::new();
    let mut warn = |code: &str, id: &str, message: String| {
        let mut item = issue(code, format!("/build/{id}"), message);
        item.severity = "warning".into();
        warnings.push(item);
    };
    if !plan.coverage.is_empty() && !matches!(plan.coverage.as_str(), "full" | "module") {
        fail(
            "BUILD_COVERAGE_INVALID",
            "coverage",
            "coverage 只能是 full 或 module".into(),
        );
    }
    if plan.version.trim().is_empty()
        || plan.scope.trim().is_empty()
        || plan.authorization.trim().is_empty()
        || plan.modules.is_empty()
        || plan.instructions.trim().is_empty()
    {
        fail(
            "BUILD_CONTRACT_INCOMPLETE",
            "",
            "构建须声明版本、范围、范围授权、模块和执行说明".into(),
        );
    }
    if plan.coverage == "full" && plan.fallback_role.is_none() {
        fail("BUILD_FALLBACK_REQUIRED", "fallbackRole", "完整垂类构建必须指定兜底专业 Agent，不能把未匹配工作留给主 Agent".into());
    }
    if let Some(role) = &plan.fallback_role {
        if role == "main" || role.trim().is_empty()
            || plan.role_prompts.get(role).is_none_or(|prompt| prompt.trim().is_empty())
        {
            fail("BUILD_FALLBACK_INVALID", "fallbackRole", "兜底角色必须是有独立执行说明的专业角色".into());
        }
    }
    for skill in &plan.skill_refs {
        if !package.skills.iter().any(|s| &s.id == skill) {
            fail("BUILD_SKILL_MISSING", skill, "引用的专业技能不存在".into());
        }
    }
    let catalog = json!({
        "knowledge": package.knowledge,
        "rules": package.rules,
        "policy": package.policy,
        "obligations": package.delivery.as_ref().map(|d| &d.obligations),
        "packages": package.packages,
        "skills": package.skills,
        "fixtures": package.fixtures,
        "metrics": package.metrics
    });
    let mut module_ids = BTreeSet::new();
    let rule_ids: BTreeSet<_> = package.rules.iter().map(|r| r.id.as_str()).collect();
    let knowledge_ids: BTreeSet<_> = package.knowledge.iter().map(|r| r.id.as_str()).collect();
    let policy_asset_ids: BTreeSet<_> = package.policy.iter().map(|p| p.id.as_str()).collect();
    let obligations = package
        .delivery
        .as_ref()
        .map(|d| d.obligations.clone())
        .unwrap_or_default();
    let standard_ids: BTreeSet<_> = obligations.iter().map(|o| o.id.as_str()).collect();
    let mut claimed_standards: BTreeMap<String, String> = BTreeMap::new();
    for module in &plan.modules {
        if (plan.coverage == "full" || plan.fallback_role.is_some()) && module.roles.iter().any(|r| r == "main") {
            fail("BUILD_MAIN_EXECUTION_FORBIDDEN", &module.id, "业务模块必须由专业或兜底 Agent 执行，主 Agent 仅验收与汇总".into());
        }
        if module.id.is_empty() || !module_ids.insert(module.id.clone()) {
            fail("BUILD_MODULE_ID", &module.id, "模块 ID 须非空且唯一".into());
        }
        if module.title.trim().is_empty()
            || module.roles.is_empty()
            || module.outputs.is_empty()
            || module.knowledge_refs.is_empty()
            || module.standard_refs.is_empty()
        {
            fail(
                "BUILD_MODULE_INCOMPLETE",
                &module.id,
                "模块须声明职责、结果形式、知识及验收标准".into(),
            );
        }
        if module.requires_independent_review && !module.roles.iter().any(|r| r != "main") {
            fail(
                "BUILD_INDEPENDENT_REVIEW_ROLE_MISSING",
                &module.id,
                "独立复核模块须允许至少一个非 main 执行角色，由主 Agent 验收".into(),
            );
        }
        for role in &module.roles {
            if plan
                .role_prompts
                .get(role)
                .is_none_or(|p| p.trim().is_empty())
            {
                fail(
                    "BUILD_ROLE_PROMPT_MISSING",
                    &module.id,
                    format!("角色 {role} 缺少本范围的执行说明"),
                );
            }
        }
        for (kind, refs, known) in [
            ("rule", &module.rule_refs, &rule_ids),
            ("knowledge", &module.knowledge_refs, &knowledge_ids),
            ("standard", &module.standard_refs, &standard_ids),
        ] {
            for id in refs {
                if !known.contains(id.as_str()) {
                    fail(
                        "BUILD_REFERENCE_MISSING",
                        &module.id,
                        format!("{kind} 引用不存在：{id}"),
                    );
                }
            }
        }
        // A standard is one delivery duty with one accountable module. Set-based
        // coverage checks would silently deduplicate a repeated reference.
        for id in &module.standard_refs {
            if let Some(other) = claimed_standards.insert(id.clone(), module.id.clone()) {
                fail(
                    "BUILD_STANDARD_DUPLICATE",
                    &module.id,
                    if other == module.id {
                        format!("模块内重复引用标准：{id}")
                    } else {
                        format!("标准 {id} 已归属模块 {other}，不能重复映射")
                    },
                );
            }
        }
        if module.outputs.iter().any(|o| o == "document") && module.template.trim().is_empty() {
            fail(
                "BUILD_TEMPLATE_MISSING",
                &module.id,
                "文档能力必须有对应模块模板".into(),
            );
        }
        if !module.template.is_empty() {
            let keys = crate::scenario::template_sections(&module.template);
            // The template anchor names the frozen report section, not the
            // internal module id. Those may differ; compare with sectionKey.
            if keys.len() != 1 || keys[0].0 != module.section_key {
                fail(
                    "BUILD_TEMPLATE_MISMATCH",
                    &module.id,
                    "模块模板必须仅包含与 sectionKey 同名的章节锚点".into(),
                );
            }
        }
        for standard in obligations
            .iter()
            .filter(|o| module.standard_refs.contains(&o.id))
        {
            if standard.section != module.id || !module.roles.contains(&standard.owner) {
                fail(
                    "BUILD_STANDARD_OWNER",
                    &module.id,
                    format!("标准 {} 的模块或责任角色不一致", standard.id),
                );
            }
        }
    }
    let graph: BTreeMap<_, _> = plan
        .modules
        .iter()
        .map(|m| (m.id.clone(), m.depends_on.clone()))
        .collect();
    fn visit(id: &str, graph: &BTreeMap<String, Vec<String>>, path: &mut BTreeSet<String>) -> bool {
        if !path.insert(id.into()) {
            return true;
        }
        let cyclic = graph
            .get(id)
            .is_some_and(|deps| deps.iter().any(|d| visit(d, graph, path)));
        path.remove(id);
        cyclic
    }
    for module in &plan.modules {
        for dep in &module.depends_on {
            if !module_ids.contains(dep) {
                fail(
                    "BUILD_DEPENDENCY_MISSING",
                    &module.id,
                    format!("前置模块 {dep} 不存在"),
                );
            }
        }
        if visit(&module.id, &graph, &mut BTreeSet::new()) {
            fail("BUILD_DEPENDENCY_CYCLE", &module.id, "模块依赖成环".into());
        }
    }
    let mut excluded = BTreeMap::new();
    let mut issue_ids = BTreeSet::new();
    for item in &plan.issues {
        for (n, finding) in item.findings.iter().enumerate() {
            let missing: Vec<_> = [("涉及条目", &finding.subject), ("具体差异或缺失条件", &finding.observation),
                ("需要用户决定的问题", &finding.question), ("来源位置", &finding.source)].into_iter()
                .filter_map(|(label, v)| v.trim().is_empty().then_some(label)).collect();
            if !missing.is_empty() {
                fail("BUILD_FINDING_INCOMPLETE", &item.id, format!("「{}」的第 {} 项问题详情缺少：{}", item.message, n+1, missing.join("、")));
            }
        }
        if item.id.is_empty()
            || !issue_ids.insert(&item.id)
            || item.message.trim().is_empty()
            || item.sources.is_empty()
            || item.asset_refs.is_empty()
            || item.modules.is_empty()
            || item.modules.iter().any(|m| !module_ids.contains(m))
        {
            fail(
                "BUILD_ISSUE_INCOMPLETE",
                &item.id,
                "问题须有唯一 ID、差异说明、原始出处、资产及有效的受影响模块".into(),
            );
        }
        for asset in &item.asset_refs {
            if !rule_ids.contains(asset.as_str())
                && !knowledge_ids.contains(asset.as_str())
                && !standard_ids.contains(asset.as_str())
                && !policy_asset_ids.contains(asset.as_str())
            {
                fail(
                    "BUILD_ISSUE_ASSET_MISSING",
                    &item.id,
                    format!("问题资产 {asset} 不存在"),
                );
            }
        }
        match item.status.as_str() {
            "excluded"
                if !item.resolution.trim().is_empty() && !plan.authorization.trim().is_empty() =>
            {
                for module in &item.modules {
                    excluded
                        .entry(module.clone())
                        .or_insert_with(|| item.id.clone());
                }
                // Sharing a problem asset must not let another module retain it.
                for module in &plan.modules {
                    if module
                        .rule_refs
                        .iter()
                        .chain(&module.knowledge_refs)
                        .chain(&module.standard_refs)
                        .any(|r| item.asset_refs.contains(r))
                    {
                        excluded
                            .entry(module.id.clone())
                            .or_insert_with(|| item.id.clone());
                    }
                }
            }
            "resolved" if !item.resolution.trim().is_empty() => {}
            "open" => fail("BUILD_ISSUE_OPEN", &item.id, item.message.clone()),
            _ => fail(
                "BUILD_ISSUE_DISPOSITION",
                &item.id,
                "问题状态无效或缺少修订/排除依据".into(),
            ),
        }
    }
    loop {
        let mut changed = false;
        for m in &plan.modules {
            if !excluded.contains_key(&m.id) {
                if let Some(dep) = m.depends_on.iter().find(|d| excluded.contains_key(*d)) {
                    excluded.insert(m.id.clone(), format!("依赖已排除模块 {dep}"));
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let retained: Vec<_> = plan
        .modules
        .iter()
        .filter(|m| !excluded.contains_key(&m.id))
        .cloned()
        .collect();
    if retained.is_empty() {
        fail("BUILD_EMPTY_SCOPE", "modules", "排除后没有有效模块".into());
    }
    let rules: BTreeSet<_> = retained
        .iter()
        .flat_map(|m| m.rule_refs.iter().cloned())
        .collect();
    // Contract coverage: every required section, standard and heading must have a
    // counterpart, so a narrowed build cannot silently drop delivery duties.
    let delivery_ref = package.delivery.as_ref();
    if plan.coverage == "full" {
        let mapped_section_keys: BTreeSet<_> = retained
            .iter()
            .map(|module| module.section_key.clone())
            .filter(|key| !key.trim().is_empty())
            .collect();
        for section in delivery_ref
            .into_iter()
            .flat_map(|d| d.sections.iter())
            .filter(|s| s.required && !s.gap_section)
        {
            if !mapped_section_keys.contains(&section.key) {
                fail(
                    "SECTION_WITHOUT_MODULE",
                    &section.key,
                    "必填章节没有对应模块，构建契约必须逐章节覆盖".into(),
                );
            }
        }
        let mapped_standards: BTreeSet<_> = retained
            .iter()
            .flat_map(|m| m.standard_refs.iter().cloned())
            .collect();
        for obligation in delivery_ref.into_iter().flat_map(|d| d.obligations.iter()) {
            if !mapped_standards.contains(&obligation.id) {
                fail(
                    "BUILD_STANDARD_UNMAPPED",
                    &obligation.id,
                    "标准未被任何模块覆盖，构建契约不得遗漏交付标准".into(),
                );
            }
            if obligation.reject_if.is_empty() || obligation.not_applicable.is_empty() {
                fail(
                    "BUILD_STANDARD_INCOMPLETE",
                    &obligation.id,
                    "完整构建的标准必须声明 rejectIf 与 notApplicable 条件".into(),
                );
            }
        }
    }
    for module in &plan.modules {
        if let Some(section) = delivery_ref
            .into_iter()
            .flat_map(|d| d.sections.iter())
            .find(|s| s.key == module.section_key)
        {
            for heading in &section.required_headings {
                if !module.template.contains(heading) {
                    fail(
                        "BUILD_TEMPLATE_HEADING_MISSING",
                        &module.id,
                        format!("模块模板缺少章节必填标题：{heading}"),
                    );
                }
            }
        }
        if module.roles.is_empty() {
            fail(
                "BUILD_MODULE_ROLE_MISSING",
                &module.id,
                "模块至少需要一个可交付角色".into(),
            );
        }
    }
    // Modules and report sections are an explicit, frozen mapping. Never infer
    // "moduleId == section key": a plan/build edit must fail instead.
    let mut mapped_sections: BTreeMap<String, String> = BTreeMap::new();
    for module in &retained {
        if module.section_key.trim().is_empty() {
            fail(
                "BUILD_SECTION_MAPPING_MISSING",
                &module.id,
                "模块必须显式声明 sectionKey，不能默认等于 moduleId".into(),
            );
            continue;
        }
        if let Some(previous) = mapped_sections.insert(module.section_key.clone(), module.id.clone())
        {
            fail(
                "BUILD_SECTION_MAPPING_DUPLICATE",
                &module.id,
                format!("章节 {} 已映射到模块 {}", module.section_key, previous),
            );
        }
    }
    let knowledge: BTreeSet<_> = retained
        .iter()
        .flat_map(|m| m.knowledge_refs.iter().cloned())
        .collect();
    let standards: BTreeSet<_> = retained
        .iter()
        .flat_map(|m| m.standard_refs.iter().cloned())
        .collect();
    // A build narrows the scope but must not erase policy clauses that retained
    // standards cite as their basis: keep exactly those referenced clauses.
    let referenced_policy: BTreeSet<String> = obligations
        .iter()
        .filter(|o| standards.contains(&o.id))
        .flat_map(|o| o.knowledge_refs.iter().cloned())
        .collect();
    let mut omitted = Vec::new();
    package.policy.retain(|p| {
        let keep = referenced_policy.contains(&p.id);
        if !keep {
            omitted.push(json!({"kind":"policy","reason":"本次范围未引用该政策","asset":p}));
        }
        keep
    });
    let policy_ids: BTreeSet<String> = package.policy.iter().map(|p| p.id.clone()).collect();
    if plan.coverage == "full" && pending_allowed {
        let adjudicated: BTreeSet<&str> = plan
            .issues
            .iter()
            .filter(|item| item.status == "resolved" && !item.resolution.trim().is_empty())
            .flat_map(|item| item.asset_refs.iter().map(String::as_str))
            .collect();
        for rule in package.rules.iter().filter(|rule| rules.contains(&rule.id)) {
            if rule.status != "confirmed" && !adjudicated.contains(rule.id.as_str()) {
                fail(
                    "BUILD_PENDING_ASSET_UNADJUDICATED",
                    &rule.id,
                    format!("完整构建保留待确认规则 {} 时，必须在 resolved 问题中登记测试范围内的采用方式", rule.id),
                );
            }
        }
        for entry in package.knowledge.iter().filter(|entry| knowledge.contains(&entry.id)) {
            let user_selected_method = is_user_selected_method(entry);
            if entry.status != "confirmed"
                && !user_selected_method
                && !adjudicated.contains(entry.id.as_str())
            {
                fail(
                    "BUILD_PENDING_ASSET_UNADJUDICATED",
                    &entry.id,
                    format!("完整构建保留待确认知识 {} 时，必须在 resolved 问题中登记其引用/限制方式", entry.id),
                );
            }
        }
        for clause in package.policy.iter().filter(|clause| clause.status != "confirmed") {
            if !adjudicated.contains(clause.id.as_str()) {
                fail(
                    "BUILD_PENDING_ASSET_UNADJUDICATED",
                    &clause.id,
                    format!("完整构建保留待确认政策 {} 时，必须在 resolved 问题中登记其测试用途和限制", clause.id),
                );
            }
        }
    }
    // A formula-generated metric cannot silently become an external input after exclusion.
    let producers: BTreeSet<_> = package
        .rules
        .iter()
        .filter(|r| r.check == "formula")
        .map(|r| r.claim.as_str())
        .collect();
    let active_producers: BTreeSet<_> = package
        .rules
        .iter()
        .filter(|r| rules.contains(&r.id) && r.check == "formula")
        .map(|r| r.claim.as_str())
        .collect();
    for rule in package.rules.iter().filter(|r| rules.contains(&r.id)) {
        if rule.source_ref.trim().is_empty() {
            fail("BUILD_SOURCE_MISSING", &rule.id, "保留规则必须有原始出处，待确认授权不能豁免".into());
        }
        if rule.status != "confirmed" {
            if pending_allowed {
                warn(
                    "BUILD_PENDING_ASSET_RETAINED",
                    &rule.id,
                    format!(
                        "保留规则状态为 {}（授权范围：{}）；执行时按待确认规则处理，不得当作已确认结论",
                        rule.status,
                        plan.pending_asset_authorization.trim()
                    ),
                );
            } else {
                fail(
                    "BUILD_RULE_UNCONFIRMED",
                    &rule.id,
                    "保留规则必须已确认且有原始出处".into(),
                );
            }
        }
        for metric in rule
            .inputs
            .values()
            .map(|i| i.metric.as_str())
            .chain(std::iter::once(rule.metric.as_str()))
        {
            if producers.contains(metric) && !active_producers.contains(metric) {
                fail(
                    "BUILD_FORMULA_DEPENDENCY_EXCLUDED",
                    &rule.id,
                    format!("所需计算 {metric} 已排除，须排除依赖模块或修订范围"),
                );
            }
        }
    }
    for standard in obligations.iter().filter(|o| standards.contains(&o.id)) {
        if standard
            .knowledge_refs
            .iter()
            .any(|k| !knowledge.contains(k) && !policy_ids.contains(k))
            || standard
                .metrics
                .iter()
                .any(|m| producers.contains(m.as_str()) && !active_producers.contains(m.as_str()))
        {
            fail(
                "BUILD_STANDARD_DEPENDENCY_EXCLUDED",
                &standard.id,
                "标准所需知识或计算已排除".into(),
            );
        }
    }
    for entry in package
        .knowledge
        .iter()
        .filter(|k| knowledge.contains(&k.id))
    {
        if entry.source_ref.trim().is_empty() {
            fail("BUILD_SOURCE_MISSING", &entry.id, "保留知识必须有原始出处，待确认授权不能豁免".into());
        }
        let user_selected_method = is_user_selected_method(entry);
        if entry.status != "confirmed" && !user_selected_method {
            if pending_allowed {
                warn(
                    "BUILD_PENDING_ASSET_RETAINED",
                    &entry.id,
                    format!(
                        "保留知识状态为 {}（授权范围：{}）；执行时按待确认知识处理，不得当作已确认结论",
                        entry.status,
                        plan.pending_asset_authorization.trim()
                    ),
                );
            } else {
                fail(
                    "BUILD_KNOWLEDGE_UNCONFIRMED",
                    &entry.id,
                    "保留知识必须已确认且有原始出处".into(),
                );
            }
        }
    }
    for (kind, values, keep) in [
        (
            "rule",
            serde_json::to_value(&package.rules).unwrap(),
            &rules,
        ),
        (
            "knowledge",
            serde_json::to_value(&package.knowledge).unwrap(),
            &knowledge,
        ),
        (
            "standard",
            serde_json::to_value(&obligations).unwrap(),
            &standards,
        ),
    ] {
        for asset in values.as_array().unwrap() {
            if !keep.contains(asset["id"].as_str().unwrap_or("")) {
                omitted.push(json!({"kind":kind,"reason":"不在本次有效构建范围；原始定义保留","asset":asset}));
            }
        }
    }
    package.skills.retain(|skill| {
        let keep = plan.skill_refs.contains(&skill.id);
        if !keep {
            omitted.push(json!({"kind":"skill","reason":"本次范围未选用该技能","asset":skill}));
        }
        keep
    });
    package.rules.retain(|r| rules.contains(&r.id));
    package.knowledge.retain(|r| knowledge.contains(&r.id));
    // Assigning a method to a module also grants its accountable roles read
    // access. Source packages may predate a newly introduced specialist role.
    for entry in &mut package.knowledge {
        if entry.roles.is_empty() || entry.roles.iter().any(|r| r == "all") {
            continue;
        }
        for module in &retained {
            if module.knowledge_refs.contains(&entry.id) {
                for role in &module.roles {
                    if !entry.roles.contains(role) {
                        entry.roles.push(role.clone());
                    }
                }
            }
        }
    }
    let delivery = package.delivery.get_or_insert_with(Default::default);
    // A module-scoped build still keeps a decision policy the package declares,
    // as long as the retained modules carry its knowledge basis. A policy whose
    // basis was excluded is dropped (module scope) or fails (full scope).
    let decision_knowledge = delivery
        .decision_policy
        .as_ref()
        .map(|policy| policy.knowledge_ref.clone());
    if let Some(knowledge_ref) = decision_knowledge {
        if !knowledge.contains(&knowledge_ref) {
            if plan.coverage == "full" {
                fail(
                    "BUILD_DECISION_POLICY_UNBOUND",
                    &knowledge_ref,
                    "完整构建的决策方法必须绑定到保留模块，不能在执行阶段丢失依据".into(),
                );
            } else {
                delivery.decision_policy = None;
            }
        }
    }
    delivery.completion_target = "research".into();
    delivery.instructions = plan.instructions.clone();
    delivery.obligations.retain(|o| standards.contains(&o.id));
    delivery.template_text = retained
        .iter()
        .filter(|m| !m.template.is_empty())
        .map(|m| m.template.clone())
        .collect::<Vec<_>>()
        .join("\n\n");
    // Keep the reader-facing bindings declared by the package (finding prefixes,
    // required tables/headings). A build contract narrows the module scope; it
    // must not silently delete the evidence binding of a retained section.
    let previous_sections = delivery.sections.clone();
    delivery.sections = retained
        .iter()
        .filter(|m| !m.template.is_empty())
        .map(|m| {
            let mut bind = previous_sections
                .iter()
                .find(|section| section.key == m.section_key)
                .cloned()
                .unwrap_or_default();
            bind.key = m.section_key.clone();
            if bind.title.trim().is_empty() {
                bind.title = m.title.clone();
            }
            bind.roles = m.roles.clone();
            bind.required = true;
            bind
        })
        .collect();
    // Prune decision_policy.report_groups to retained section keys so a
    // narrowed module-scoped build never leaves dangling section references.
    if let Some(policy) = delivery.decision_policy.as_mut() {
        let kept_keys: BTreeSet<String> =
            delivery.sections.iter().map(|s| s.key.clone()).collect();
        for group in &mut policy.report_groups {
            group.sections.retain(|k| kept_keys.contains(k));
        }
        policy.report_groups.retain(|g| !g.sections.is_empty());
    }
    package.issues.extend(warnings.iter().cloned());
    let mut build_issues = warnings.clone();
    build_issues.extend(errors.iter().cloned());
    package.issues.extend(errors);
    package.build_report = Some(BuildReport {
        issues: build_issues,
        plan,
        retained_modules: retained,
        excluded_modules: excluded,
        omitted_assets: omitted,
        replay_passed: BTreeMap::new(),
        catalog_digest: digest(&catalog),
        effective_digest: String::new(),
        digest_version: 2,
    });
}

/// Build provenance binds the exact effective assets, templates, standards and prompts.
/// Package-owned content is revised in the package then rebuilt, never edited as a second copy.
pub fn effective_digest(editable: &crate::scenario::schema::EditableScenario) -> String {
    if let Some(report) = editable.build_report.as_ref().filter(|r| r.digest_version == 2) {
        return digest(&json!({
            "rules": editable.rules, "knowledge": editable.knowledge, "delivery": editable.delivery,
            "roles": editable.roles, "metrics": editable.domain_metrics,
            "packages": editable.domain_package_refs, "skills": editable.package_skills,
            "authority": editable.authority, "plan": report.plan,
            "retained": report.retained_modules, "excluded": report.excluded_modules,
            "issues": report.issues, "replay": report.replay_passed
        }));
    }
    digest(
        &json!({"rules":editable.rules,"knowledge":editable.knowledge,"delivery":editable.delivery,
        "roles":editable.roles.iter().map(|(id,r)|(id,(&r.prompt,&r.enabled))).collect::<BTreeMap<_,_>>(),
        "metrics":editable.domain_metrics,"packages":editable.domain_package_refs,"skills":editable.package_skills,"authority":editable.authority}),
    )
}

pub fn validate(editable: &crate::scenario::schema::EditableScenario) -> Vec<LintIssue> {
    let Some(report) = &editable.build_report else {
        return Vec::new();
    };
    let mut issues: Vec<_> = report.issues.iter().filter(|i| i.is_error()).cloned().collect();
    if !matches!(report.digest_version, 0 | 2) {
        issues.push(issue("BUILD_DIGEST_VERSION", "/build".into(), "不支持的构建摘要版本"));
    }
    // The build contract may explicitly retain pending assets; the pending status
    // stays visible at execution and was recorded as a build warning at compile.
    let pending_allowed = report.plan.allow_pending_assets
        && !report.plan.pending_asset_authorization.trim().is_empty();
    for (id, status, source) in editable
        .rules
        .iter()
        .map(|r| (&r.id, &r.status, &r.source_ref))
        .chain(
            editable
                .knowledge
                .iter()
                .map(|k| (&k.id, &k.status, &k.source_ref)),
        )
    {
        if source.trim().is_empty() || (status != "confirmed" && !pending_allowed) {
            issues.push(issue(
                "BUILD_ASSET_UNCONFIRMED",
                format!("/build/{id}"),
                if status != "confirmed" && pending_allowed {
                    "保留依据缺少原始出处"
                } else {
                    "保留依据必须已确认且有原始出处"
                },
            ));
        }
    }
    if report.effective_digest != effective_digest(editable) {
        issues.push(issue(
            "BUILD_ASSETS_CHANGED",
            "/build".into(),
            "领域构建依据已变化，请在来源包修订并重新构建，不能编辑运行副本",
        ));
    }
    if let Some(id) = &report.plan.fallback_role {
        if editable.roles.get(id).is_none_or(|role| {
            !role.enabled || role.is_main || role.description.trim().is_empty()
                || role.when_to_use.trim().is_empty() || role.prompt.trim().is_empty()
                || ["af.submit_result", "af.context_read", "af.knowledge_read", "af.material_read"].iter().any(|required| !role.tools.iter().any(|t| t == required))
                || role.tools.iter().any(|t| matches!(t.as_str(), "af.review_result" | "af.deliver" | "af.deliver_self" | "af.plan" | "af.delegate"))
        }) {
            issues.push(issue("BUILD_FALLBACK_UNAVAILABLE", format!("/roles/{id}"),
                "请配置并启用兜底专业角色，声明职责、适用条件并授予提交结果的能力"));
        }
    }
    for module in &report.retained_modules {
        for role in &module.roles {
            if editable.roles.get(role).is_none_or(|r| !r.enabled) {
                issues.push(issue(
                    "BUILD_ROLE_UNAVAILABLE",
                    format!("/build/modules/{}", module.id),
                    format!("责任角色 {role} 不存在或未启用"),
                ));
            } else if let Some(config) = editable.roles.get(role)
                .filter(|_| report.plan.coverage == "full") {
                if !config.is_main && (!config.tools.iter().any(|t| t == "af.submit_result")
                    || config.prompt.trim().is_empty()
                    || config.description.trim().is_empty()
                    || config.when_to_use.trim().is_empty()) {
                    issues.push(issue("BUILD_ROLE_CAPABILITY_MISSING",
                        format!("/build/modules/{}", module.id),
                        format!("专业角色 {role} 须具备职责、适用条件、提示词与提交结果能力")));
                }
                let needs_calculation = module.outputs.iter().any(|o| o == "calculation")
                    || editable.rules.iter().any(|r| r.check == "formula" && module.rule_refs.contains(&r.id));
                if needs_calculation
                    && !config.tools.iter().any(|t| t == "af.calculate") {
                    issues.push(issue("BUILD_ROLE_CAPABILITY_MISSING",
                        format!("/build/modules/{}", module.id),
                        format!("角色 {role} 承担计算模块但缺少 af.calculate")));
                }
            }
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packages() -> Vec<super::super::LoadedPackage> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        super::super::load_package_dir(root, "credit-build-validation").unwrap()
    }
    fn errors(p: &ComposedPackage) -> Vec<String> {
        super::super::lint(p, &BTreeSet::new())
            .iter()
            .filter(|i| i.is_error())
            .map(|i| format!("{}: {}", i.code, i.message))
            .collect()
    }
    #[test]
    fn execution_choice_independent_review_is_optional_and_needs_a_separate_executor() {
        let mut package = super::super::compose(&packages());
        let build = package.build.as_mut().unwrap();
        let module = &mut build.modules[0];
        let before = serde_json::to_value(&*module).unwrap();
        assert!(before.get("requiresIndependentReview").is_none());
        let restored: Module = serde_json::from_value(before.clone()).unwrap();
        assert!(!restored.requires_independent_review);
        assert_eq!(serde_json::to_value(restored).unwrap(), before);
        module.requires_independent_review = true;
        module.roles = vec!["main".into()];
        compile(&mut package);
        assert!(package
            .issues
            .iter()
            .any(|i| i.code == "BUILD_INDEPENDENT_REVIEW_ROLE_MISSING"));
    }
    #[test]
    fn experimental_scope_is_closed_traceable_and_preserves_originals() {
        let raw = packages();
        let p = super::super::compose(&raw);
        assert!(errors(&p).is_empty(), "{:?}", errors(&p));
        assert_eq!(p.rules.len(), 1);
        assert_eq!(p.rules[0].id, "K-CALC-FIN-CURRENT");
        let original = raw
            .iter()
            .flat_map(|p| &p.rules)
            .find(|r| r.id == p.rules[0].id)
            .unwrap();
        assert_eq!(
            serde_json::to_value(original).unwrap(),
            serde_json::to_value(&p.rules[0]).unwrap()
        );
        let d = p.delivery.as_ref().unwrap();
        assert_eq!(d.obligations.len(), 1);
        assert_eq!(d.sections.len(), 1);
        assert!(!d.template_text.contains("{#score}"));
        assert!(d.decision_policy.is_none());
        let report = p.build_report.as_ref().unwrap();
        assert_eq!(report.retained_modules.len(), 1);
        assert_eq!(report.excluded_modules.len(), 2);
        assert!(report
            .omitted_assets
            .iter()
            .any(|a| a["asset"]["id"] == "K-PV-SCORE-COMPLETENESS"));
        assert!(report
            .omitted_assets
            .iter()
            .any(|a| a["asset"]["id"] == "STD-SCORE-EXPERIMENT"));
        assert!(!p
            .knowledge
            .iter()
            .any(|k| k.id == "K-PV-SCORE-COMPLETENESS"));
        assert_eq!(p.skills.len(), 0);
    }
    #[test]
    fn open_issue_and_unexplained_exclusion_block_build() {
        let mut raw = packages();
        raw.last_mut().unwrap().build.as_mut().unwrap().issues[0].status = "open".into();
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_ISSUE_OPEN")));
        let item = &mut raw.last_mut().unwrap().build.as_mut().unwrap().issues[0];
        item.status = "excluded".into();
        item.resolution.clear();
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_ISSUE_DISPOSITION")));
        let mut raw = packages();
        raw.iter_mut()
            .flat_map(|p| &mut p.rules)
            .find(|r| r.id == "K-CALC-FIN-CURRENT")
            .unwrap()
            .status = "pending".into();
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_RULE_UNCONFIRMED")));
    }
    #[test]
    fn dependent_modules_are_excluded_and_cycles_are_rejected() {
        let mut raw = packages();
        let plan = raw.last_mut().unwrap().build.as_mut().unwrap();
        // Give the dependent module its own knowledge so this tests the graph,
        // independently of shared-asset exclusion.
        plan.modules[2].knowledge_refs = vec!["K-VALIDATION-LIQUIDITY".into()];
        plan.issues.truncate(1);
        let p = super::super::compose(&raw);
        assert!(p.build_report.unwrap().excluded_modules["limit"].contains("依赖"));
        let plan = raw.last_mut().unwrap().build.as_mut().unwrap();
        plan.modules[0].depends_on = vec!["limit".into()];
        plan.modules[2].depends_on.push("liquidity".into());
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_DEPENDENCY_CYCLE")));
    }
    #[test]
    fn broken_standard_template_and_formula_dependencies_block_build() {
        let mut raw = packages();
        raw.last_mut().unwrap().build.as_mut().unwrap().modules[0].template =
            "## Wrong {#wrong}".into();
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_TEMPLATE_MISMATCH")));
        let mut raw = packages();
        raw.last_mut().unwrap().build.as_mut().unwrap().modules[0]
            .rule_refs
            .clear();
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_STANDARD_DEPENDENCY_EXCLUDED")));
        let mut raw = packages();
        raw.last_mut().unwrap().build.as_mut().unwrap().modules[0].knowledge_refs =
            vec!["missing".into()];
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_REFERENCE_MISSING")));
    }
    #[test]
    fn formula_conflict_reports_both_definitions_and_sources() {
        let raw = packages();
        let mut p = super::super::compose(&raw);
        let mut other = p.rules[0].clone();
        other.id = "K-CONFLICT".into();
        other.source_ref = "conflicting-policy.yaml".into();
        other.expr = "CA / CL * 100".into();
        p.rules.push(other);
        let issues = errors(&p);
        let conflict = issues
            .iter()
            .find(|i| i.contains("FORMULA_DEFINITION_CONFLICT"))
            .unwrap();
        assert!(
            conflict.contains("K-CALC-FIN-CURRENT") && conflict.contains("conflicting-policy.yaml")
        );
    }
    #[test]
    fn distinct_domain_uses_same_compiler_without_credit_assets() {
        let mut p = super::super::compose(&packages());
        p.build = None;
        p.build_report = None;
        p.issues.clear();
        // Rename the retained contract to a non-credit measurement domain.
        p.knowledge[0].id = "K-MEASUREMENT".into();
        p.knowledge[0].text = "Compare the calibrated measurement with the declared range.".into();
        p.rules.clear();
        let d = p.delivery.as_mut().unwrap();
        d.obligations[0].id = "STD-MEASUREMENT".into();
        d.obligations[0].section = "measurement".into();
        d.obligations[0].owner = "reviewer".into();
        d.obligations[0].knowledge_refs = vec!["K-MEASUREMENT".into()];
        d.obligations[0].metrics.clear();
        p.build = Some(BuildPlan {
            version: "1".into(),
            scope: "measurement".into(),
            authorization: "test authorization".into(),
            modules: vec![Module {
                id: "measurement".into(),
                title: "Measurement".into(),
                section_key: "measurement".into(),
                roles: vec!["reviewer".into()],
                outputs: vec!["material_check".into()],
                knowledge_refs: vec!["K-MEASUREMENT".into()],
                standard_refs: vec!["STD-MEASUREMENT".into()],
                ..Default::default()
            }],
            role_prompts: BTreeMap::from([
                ("main".into(), "Handle the requested scope.".into()),
                ("reviewer".into(), "Review measurements.".into()),
            ]),
            instructions: "Use the measurement contract.".into(),
            ..Default::default()
        });
        compile(&mut p);
        assert!(errors(&p).is_empty(), "{:?}", errors(&p));
        assert_eq!(
            p.build_report.unwrap().retained_modules[0].id,
            "measurement"
        );
        let delivery = p.delivery.unwrap();
        assert!(delivery.instructions.contains("measurement"));
        assert!(delivery.template_text.is_empty());
        assert!(delivery.sections.is_empty());
    }

    #[test]
    fn full_coverage_rejects_unmapped_standards_and_missing_conditions() {
        fn obligation(id: &str) -> crate::assurance::Obligation {
            crate::assurance::Obligation {
                id: id.into(),
                title: id.into(),
                section: "liquidity".into(),
                owner: "main".into(),
                reject_if: vec!["evidence mismatch".into()],
                not_applicable: vec!["not applicable".into()],
                ..Default::default()
            }
        }
        let mut p = super::super::compose(&packages());
        let plan = p.build.as_mut().unwrap();
        plan.coverage = "full".into();
        plan.modules[0].standard_refs.clear();
        p.delivery
            .as_mut()
            .unwrap()
            .obligations
            .push(obligation("STD-UNMAPPED"));
        compile(&mut p);
        assert!(p
            .build_report
            .as_ref()
            .unwrap()
            .issues
            .iter()
            .any(|i| i.code == "BUILD_STANDARD_UNMAPPED"));
        let mut p = super::super::compose(&packages());
        p.build.as_mut().unwrap().coverage = "full".into();
        let mut missing = obligation("STD-LIQUIDITY");
        missing.reject_if.clear();
        p.delivery.as_mut().unwrap().obligations.push(missing);
        compile(&mut p);
        assert!(p
            .build_report
            .as_ref()
            .unwrap()
            .issues
            .iter()
            .any(|i| i.code == "BUILD_STANDARD_INCOMPLETE"));
    }

    #[test]
    fn full_build_requires_fixture_replay_evidence() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let mut raw = super::super::load_package_dir(root, "credit-report").unwrap();
        if let Some(plan) = raw.iter_mut().find_map(|package| package.build.as_mut()) {
            plan.coverage = "full".into();
        }
        for package in &mut raw {
            package.fixtures.clear();
        }
        let composed = super::super::compose(&raw);
        assert!(errors(&composed)
            .iter()
            .any(|error| error.contains("BUILD_REPLAY_MISSING")));
    }

    #[test]
    fn full_build_cannot_waive_aggregate_coverage_with_allow_uncovered() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut raw = super::super::load_package_dir(root, "credit-report").unwrap();
        if let Some(plan) = raw.iter_mut().find_map(|package| package.build.as_mut()) {
            plan.coverage = "full".into();
        }
        for package in &mut raw {
            package.fixtures.retain(|f| f.case != "build-all-inputs-missing");
            for fixture in &mut package.fixtures {
                fixture.expect.computed.remove("K-CALC-FIN-DA-FOUR");
            }
        }
        let composed = super::super::compose(&raw);
        let gaps: Vec<_> = errors(&composed).into_iter()
            .filter(|e| e.contains("BUILD_REPLAY_COVERAGE_MISSING")).collect();
        assert!(gaps.iter().any(|e| e.contains("K-CALC-FIN-DA-FOUR") && e.contains("pass")), "{gaps:?}");
        assert!(gaps.iter().any(|e| e.contains("missing")), "{gaps:?}");
    }

    #[test]
    fn full_build_requires_adjudication_for_every_retained_pending_asset() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let mut raw = super::super::load_package_dir(root, "credit-report").unwrap();
        let plan = raw
            .iter_mut()
            .find_map(|package| package.build.as_mut())
            .unwrap();
        // Exercise the full-build adjudication gate directly: no adjudications
        // means every retained pending asset must be reported.
        plan.coverage = "full".into();
        plan.allow_pending_assets = true;
        plan.pending_asset_authorization = "test authorization".into();
        plan.issues.clear();
        let composed = super::super::compose(&raw);
        let pending: Vec<_> = errors(&composed)
            .into_iter()
            .filter(|error| error.contains("BUILD_PENDING_ASSET_UNADJUDICATED"))
            .collect();
        assert!(
            pending.iter().any(|error| error.contains("K-RULE-FIN-EBITDA")),
            "{pending:?}"
        );
        assert!(
            pending.iter().any(|error| error.contains("K-RULE-FIN-INTEREST")),
            "{pending:?}"
        );
    }

    #[test]
    fn module_id_may_differ_from_section_key() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let raw = super::super::load_package_dir(root, "credit-report").unwrap();
        let mut package = super::super::compose(&raw);
        let plan = package.build.as_mut().unwrap();
        let module = plan
            .modules
            .iter_mut()
            .find(|module| module.id == "subject")
            .unwrap();
        module.id = "subject-module".into();
        for candidate in plan.modules.iter_mut() {
            for dependency in &mut candidate.depends_on {
                if dependency == "subject" {
                    *dependency = "subject-module".into();
                }
            }
        }
        for issue in &mut plan.issues {
            for reference in &mut issue.modules {
                if reference == "subject" {
                    *reference = "subject-module".into();
                }
            }
        }
        for obligation in package.delivery.as_mut().unwrap().obligations.iter_mut() {
            if obligation.section == "subject" {
                obligation.section = "subject-module".into();
            }
        }
        compile(&mut package);
        let build_errors: Vec<&str> = package
            .build_report
            .as_ref()
            .unwrap()
            .issues
            .iter()
            .filter(|issue| issue.is_error())
            .map(|issue| issue.code.as_str())
            .collect();
        assert!(build_errors.is_empty(), "{build_errors:?}");
        let retained = &package.build_report.as_ref().unwrap().retained_modules;
        let subject = retained
            .iter()
            .find(|module| module.id == "subject-module")
            .unwrap();
        assert_eq!(subject.section_key, "subject");
        assert!(package
            .delivery
            .as_ref()
            .unwrap()
            .sections
            .iter()
            .any(|section| section.key == "subject"));
    }

    #[test]
    fn duplicate_standard_mapping_is_rejected() {
        let mut raw = packages();
        let plan = raw.last_mut().unwrap().build.as_mut().unwrap();
        let standard = plan.modules[0].standard_refs[0].clone();
        plan.modules[0].standard_refs.push(standard.clone());
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_STANDARD_DUPLICATE") && e.contains("模块内重复引用")));
        let mut raw = packages();
        let plan = raw.last_mut().unwrap().build.as_mut().unwrap();
        let standard = plan.modules[0].standard_refs[0].clone();
        plan.modules[1].standard_refs.push(standard);
        assert!(errors(&super::super::compose(&raw))
            .iter()
            .any(|e| e.contains("BUILD_STANDARD_DUPLICATE") && e.contains("不能重复映射")));
    }

    #[test]
    fn pending_assets_need_explicit_authorization_and_stay_pending() {
        let mut raw = packages();
        raw.iter_mut()
            .flat_map(|p| &mut p.rules)
            .find(|r| r.id == "K-CALC-FIN-CURRENT")
            .unwrap()
            .status = "pending".into();
        let plan = raw.last_mut().unwrap().build.as_mut().unwrap();
        plan.allow_pending_assets = true;
        let unauthorized = super::super::compose(&raw);
        assert!(unauthorized
            .issues
            .iter()
            .any(|i| i.code == "BUILD_RULE_UNCONFIRMED"));
        let plan = raw.last_mut().unwrap().build.as_mut().unwrap();
        plan.pending_asset_authorization = "test authorization".into();
        let authorized = super::super::compose(&raw);
        assert!(!authorized
            .issues
            .iter()
            .any(|i| i.code == "BUILD_RULE_UNCONFIRMED" && i.is_error()));
        assert!(authorized
            .build_report
            .as_ref()
            .unwrap()
            .issues
            .iter()
            .any(|i| i.code == "BUILD_PENDING_ASSET_RETAINED" && i.severity == "warning"));
        assert_eq!(authorized.rules[0].status, "pending");
    }

    #[test]
    fn real_credit_report_package_builds_seven_modules_and_thirteen_standards() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let loaded = super::super::load_package_dir(root, "credit-report").unwrap();
        let composed = super::super::compose(&loaded);
        let errors: Vec<String> = errors(&composed);
        assert!(errors.is_empty(), "credit-report build has errors: {errors:?}");
        let report = composed.build_report.as_ref().expect("build report");
        let ids: Vec<&str> = report.plan.modules.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids.len(), 7, "modules: {ids:?}");
        let standards: std::collections::BTreeSet<&str> = report
            .plan
            .modules
            .iter()
            .flat_map(|m| m.standard_refs.iter().map(String::as_str))
            .collect();
        assert_eq!(standards.len(), 13, "standards: {standards:?}");
        assert_eq!(composed.delivery.as_ref().map(|d| d.obligations.len()), Some(13));
    }
}
