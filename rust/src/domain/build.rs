//! Build-plane scope and issue ledger. Execution only consumes the compiled assets.
//! No domain names, thresholds or business formulas belong here.
use super::manifest::{ComposedPackage, LintIssue, SectionBind};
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
    #[serde(default)]
    pub issues: Vec<BuildIssue>,
    /// Replaces historical role instructions, which may promise excluded work.
    pub role_prompts: BTreeMap<String, String>,
    pub instructions: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Module {
    pub id: String,
    pub title: String,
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
    pub catalog_digest: String,
    pub effective_digest: String,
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
    let catalog = json!({"knowledge":package.knowledge,"rules":package.rules,"policy":package.policy,
        "obligations":package.delivery.as_ref().map(|d| &d.obligations),"packages":package.packages});
    let mut module_ids = BTreeSet::new();
    let rule_ids: BTreeSet<_> = package.rules.iter().map(|r| r.id.as_str()).collect();
    let knowledge_ids: BTreeSet<_> = package.knowledge.iter().map(|r| r.id.as_str()).collect();
    let obligations = package
        .delivery
        .as_ref()
        .map(|d| d.obligations.clone())
        .unwrap_or_default();
    let standard_ids: BTreeSet<_> = obligations.iter().map(|o| o.id.as_str()).collect();
    for module in &plan.modules {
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
        if module.outputs.iter().any(|o| o == "document") && module.template.trim().is_empty() {
            fail(
                "BUILD_TEMPLATE_MISSING",
                &module.id,
                "文档能力必须有对应模块模板".into(),
            );
        }
        if !module.template.is_empty() {
            let keys = crate::scenario::template_sections(&module.template);
            if keys.len() != 1 || keys[0].0 != module.id {
                fail(
                    "BUILD_TEMPLATE_MISMATCH",
                    &module.id,
                    "模块模板必须仅包含同名 section key".into(),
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
    let knowledge: BTreeSet<_> = retained
        .iter()
        .flat_map(|m| m.knowledge_refs.iter().cloned())
        .collect();
    let standards: BTreeSet<_> = retained
        .iter()
        .flat_map(|m| m.standard_refs.iter().cloned())
        .collect();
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
        if rule.status != "confirmed" || rule.source_ref.trim().is_empty() {
            fail(
                "BUILD_RULE_UNCONFIRMED",
                &rule.id,
                "保留规则必须已确认且有原始出处".into(),
            );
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
            .any(|k| !knowledge.contains(k))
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
        if entry.status != "confirmed" || entry.source_ref.trim().is_empty() {
            fail(
                "BUILD_KNOWLEDGE_UNCONFIRMED",
                &entry.id,
                "保留知识必须已确认且有原始出处".into(),
            );
        }
    }
    let mut omitted = Vec::new();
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
    for asset in &package.policy {
        omitted.push(json!({"kind":"policy","reason":"本次范围不启用政策决策","asset":asset}));
    }
    for asset in &package.skills {
        omitted.push(json!({"kind":"skill","reason":"本次使用构建契约的角色说明","asset":asset}));
    }
    package.rules.retain(|r| rules.contains(&r.id));
    package.knowledge.retain(|r| knowledge.contains(&r.id));
    package.policy.clear();
    package.skills.clear();
    let delivery = package.delivery.get_or_insert_with(Default::default);
    delivery.decision_policy = None;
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
                .find(|section| section.key == m.id)
                .cloned()
                .unwrap_or_default();
            bind.key = m.id.clone();
            bind.title = m.title.clone();
            bind.roles = m.roles.clone();
            bind.required = true;
            bind
        })
        .collect();
    package.issues.extend(errors);
    package.build_report = Some(BuildReport {
        plan,
        retained_modules: retained,
        excluded_modules: excluded,
        omitted_assets: omitted,
        catalog_digest: digest(&catalog),
        effective_digest: String::new(),
    });
}

/// Build provenance binds the exact effective assets, templates, standards and prompts.
/// Package-owned content is revised in the package then rebuilt, never edited as a second copy.
pub fn effective_digest(editable: &crate::scenario::schema::EditableScenario) -> String {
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
    let mut issues = Vec::new();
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
        if status != "confirmed" || source.trim().is_empty() {
            issues.push(issue(
                "BUILD_ASSET_UNCONFIRMED",
                format!("/build/{id}"),
                "保留依据必须已确认且有原始出处",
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
    for module in &report.retained_modules {
        for role in &module.roles {
            if editable.roles.get(role).is_none_or(|r| !r.enabled) {
                issues.push(issue(
                    "BUILD_ROLE_UNAVAILABLE",
                    format!("/build/modules/{}", module.id),
                    format!("责任角色 {role} 不存在或未启用"),
                ));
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
        assert!(package.issues.iter().any(|i| i.code == "BUILD_INDEPENDENT_REVIEW_ROLE_MISSING"));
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
}
