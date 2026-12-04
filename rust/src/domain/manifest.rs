//! Package manifest parsing, composition and static lint.
//!
//! Knowledge files carry their own metadata in an `<!--@ ... -->` YAML block so a
//! single Markdown file may hold many addressable entries. AF stores entries as
//! `KnowledgeDef` with a stable id, which is what findings cite.

use crate::domain::checker::RuleDef;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/* ------------------------------------------------------------------ *
 * manifest
 * ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageManifest {
    /// Optional build contract, owned by this package.
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub api_version: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub requires: Requires,
    #[serde(default)]
    pub layers: Vec<String>,
    /// Ids this package intentionally replaces from a lower layer. Anything
    /// else colliding across packages is a build error.
    #[serde(default)]
    pub overrides: Vec<String>,
    #[serde(default)]
    pub assets: Assets,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricDef {
    pub id: String,
    #[serde(default)]
    pub unit: String,
    /// point | ratio | growth | amount
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requires {
    #[serde(default)]
    pub af: Option<String>,
    #[serde(default)]
    pub packages: Vec<String>,
}

/// Domain-declared unit scaling, identifier patterns, and scope aliases.
/// Lets a new vertical plug in its own units (USD, tons, MW, m², etc.) and
/// domain identifier formats (license plates, filing IDs, batch codes) purely
/// through `package.yaml` without modifying core Rust code.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DomainConventions {
    /// Additional regex patterns accepted as `identifier`/`code` in
    /// `allowedLiterals` (full-string match). Still requires `source`/`evidenceId`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identifier_patterns: Vec<String>,
    /// Additional unit conversions: `{ "suffix": "兆瓦", "baseUnit": "GW", "scale": 0.001 }`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_scales: Vec<UnitScaleDef>,
    /// Additional scope aliases: `{ "全厂口径": "plant", "合并": "consolidated" }`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scope_aliases: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnitScaleDef {
    /// Textual suffix as written in source or prose (e.g. "万元", "t", "MW").
    pub suffix: String,
    /// Canonical base unit id (e.g. "cny", "kg", "GW").
    pub base_unit: String,
    /// Multiply the value written with `suffix` by `scale` to obtain `base_unit`.
    pub scale: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Assets {
    /// Declared metric contract: rules may only reference these ids.
    #[serde(default)]
    pub metrics: Vec<MetricDef>,
    #[serde(default)]
    pub knowledge: Vec<String>,
    #[serde(default)]
    pub snapshot: Vec<String>,
    #[serde(default)]
    pub policy: Vec<String>,
    #[serde(default)]
    pub rules: Vec<String>,
    /// Optional authority policy file (A/B/C classification).
    /// Role-bound method files shipped with the package (build-time capability).
    #[serde(default)]
    pub skills: Vec<SkillAsset>,
    #[serde(default)]
    pub authority: Option<String>,
    /// Optional domain conventions (custom units, identifier patterns, scope aliases).
    #[serde(default)]
    pub conventions: Option<DomainConventions>,
    #[serde(default)]
    pub delivery: Option<DeliveryAsset>,
    /// Optional single-source method manifest (scorecard dimensions, grades,
    /// gate semantics, limit policy). When present it is authoritative and the
    /// package must not restate the same judgement elsewhere.
    #[serde(default)]
    pub method: Option<String>,
    /// Optional report shape contract (semantic intents / artifacts / fidelity).
    #[serde(default)]
    pub report_shape: Option<String>,
    /// Optional report type registry (type -> template/shape/build). The
    /// framework selects a type; the registry and its contents stay domain-owned.
    #[serde(default)]
    pub report_types: Option<String>,
    #[serde(default)]
    pub fixtures: Vec<String>,
}

/// A skill file declared by a package. Skills are part of the built agent, not
/// something the business user configures at runtime.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillAsset {
    #[serde(default)]
    pub id: String,
    pub file: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Role ids this skill is bound to; empty means every role.
    #[serde(default)]
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageSkill {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryAsset {
    #[serde(default)]
    pub instructions_file: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub decision_policy: Option<crate::decision::DecisionPolicy>,
    #[serde(default)]
    pub auto_compose: Option<bool>,
    #[serde(default)]
    pub completion_target: String,
    /// Additive business obligations; an industry package may contribute these without replacing the template.
    #[serde(default)]
    pub obligations_file: String,
    #[serde(default)]
    pub obligations: Vec<crate::assurance::Obligation>,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub sections: Vec<SectionBind>,
}

/// Declarative replacement for the credit-specific section match in `report.rs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionBind {
    #[serde(default)]
    pub required_tables: std::collections::BTreeMap<String, Vec<String>>,
    /// Reader-facing subsections and presentation requirements, frozen with the domain package.
    #[serde(default)]
    pub required_headings: Vec<String>,
    #[serde(default)]
    pub require_table: bool,
    #[serde(default)]
    pub require_chart: bool,
    pub key: String,
    #[serde(default)]
    pub title: String,
    /// finding key prefixes, e.g. ["industry-", "main-industry"]
    #[serde(default)]
    pub findings: Vec<String>,
    /// only findings produced by these roles
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub required: bool,
    /// rendered from unresolved gaps instead of findings
    #[serde(default)]
    pub gap_section: bool,
}

/* ------------------------------------------------------------------ *
 * assets
 * ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeEntry {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    /// metric | method | rule | policy | snapshot | evidence | meta
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub authority: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub as_of: String,
    #[serde(default)]
    pub source_ref: String,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyClause {
    #[serde(default)]
    pub package_id: String,
    pub id: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub authority: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source_ref: String,
    #[serde(default)]
    pub rule: Option<RuleDef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyFile {
    #[serde(default)]
    pub clauses: Vec<PolicyClause>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixtureFile {
    #[serde(default)]
    pub case: String,
    #[serde(default)]
    pub facts: BTreeMap<String, Value>,
    #[serde(default)]
    pub evidence: super::checker::EvidenceContext,
    #[serde(default)]
    pub expect: ReplayExpectation,
}

pub use crate::domain::replay::ReplayExpectation;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixtureRef {
    pub case: String,
    pub path: String,
    pub package_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedPackage {
    pub build: Option<super::build::BuildPlan>,
    pub dir: PathBuf,
    pub digest: String,
    pub manifest: PackageManifest,
    pub knowledge: Vec<KnowledgeEntry>,
    pub skills: Vec<PackageSkill>,
    pub policy: Vec<PolicyClause>,
    pub rules: Vec<RuleDef>,
    pub delivery: Option<DeliveryAsset>,
    pub template_text: String,
    pub fixtures: Vec<LoadedFixture>,
    pub metrics: BTreeMap<String, MetricDef>,
    pub authority: Option<crate::source::AuthorityPolicy>,
    pub conventions: DomainConventions,
    /// Parsed method manifest (single source of truth for scorecard/grades/gates).
    pub method: Option<Value>,
    /// Parsed report shape contract (semantic intents/artifacts/fidelity).
    pub report_shape: Option<Value>,
    /// Declared report types; the framework selects by declared type.
    pub report_types: Vec<ReportTypeDef>,
    /// Problems detected while loading this single package (before composition).
    pub issues: Vec<LintIssue>,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedFixture {
    pub case: String,
    pub path: PathBuf,
    pub facts: BTreeMap<String, Value>,
    pub evidence: super::checker::EvidenceContext,
    pub expect: ReplayExpectation,
}

/// Raw report-type registry file. Template/shape values are package-relative
/// paths; the loader resolves them to text/parsed contracts before composition.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportTypesAsset {
    #[serde(default)]
    pub report_types: Vec<ReportTypeAsset>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportTypeAsset {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub applies_to: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub shape: String,
    #[serde(default)]
    pub build: String,
}

/// Resolved report type carried by the frozen scenario. The framework selects
/// one by declared type; it never hardcodes a domain type name.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportTypeDef {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub applies_to: String,
    /// Resolved template text; package paths are not available at runtime.
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub shape: Option<Value>,
    /// Optional build asset reference. Build selection remains domain-owned.
    #[serde(default)]
    pub build: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageRef {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub layers: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ComposedKnowledge {
    pub entry: KnowledgeEntry,
}

#[derive(Debug, Clone, Default)]
pub struct ComposedDelivery {
    pub instructions: String,
    pub decision_policy: Option<crate::decision::DecisionPolicy>,
    pub auto_compose: Option<bool>,
    pub completion_target: String,
    pub obligations: Vec<crate::assurance::Obligation>,
    pub template_text: String,
    pub sections: Vec<SectionBind>,
    pub package_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct ComposedPackage {
    pub build: Option<super::build::BuildPlan>,
    pub build_report: Option<super::build::BuildReport>,
    pub packages: Vec<PackageRef>,
    pub metrics: BTreeMap<String, MetricDef>,
    pub knowledge: Vec<KnowledgeEntry>,
    pub skills: Vec<PackageSkill>,
    pub rules: Vec<RuleDef>,
    pub policy: Vec<PolicyClause>,
    pub authority: Option<crate::source::AuthorityPolicy>,
    pub conventions: DomainConventions,
    pub delivery: Option<ComposedDelivery>,
    /// Parsed, composed method manifest (single source of truth).
    pub method: Option<Value>,
    /// Parsed, composed report shape contract.
    pub report_shape: Option<Value>,
    /// Composed report type registry (last declaring package wins wholesale).
    pub report_types: Vec<ReportTypeDef>,
    pub fixtures: Vec<FixtureRef>,
    pub issues: Vec<LintIssue>,
}

/* ------------------------------------------------------------------ *
 * lint
 * ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LintIssue {
    pub code: String,
    pub severity: String,
    pub pointer: String,
    pub message: String,
}

impl LintIssue {
    pub fn is_error(&self) -> bool {
        self.severity == "error"
    }
}

/* ------------------------------------------------------------------ *
 * loading
 * ------------------------------------------------------------------ */

pub fn load_package(dir: &Path) -> Result<LoadedPackage> {
    let manifest_path = dir.join("package.yaml");
    let text = fs::read_to_string(&manifest_path)
        .with_context(|| format!("read {}", manifest_path.display()))?;
    let manifest: PackageManifest = serde_yaml::from_str(&text)
        .with_context(|| format!("parse {}", manifest_path.display()))?;
    if manifest.id.trim().is_empty() {
        bail!("package.yaml 缺少 id：{}", manifest_path.display());
    }
    let build = manifest
        .build
        .as_ref()
        .map(|file| -> Result<super::build::BuildPlan> {
            let mut plan: super::build::BuildPlan =
                serde_yaml::from_str(&fs::read_to_string(dir.join(file))?)?;
            plan.package_id = manifest.id.clone();
            plan.source_file = file.clone();
            Ok(plan)
        })
        .transpose()?;
    let digest = digest_dir(dir)?;
    let mut package = LoadedPackage {
        dir: dir.to_path_buf(),
        digest,
        manifest: manifest.clone(),
        build,
        ..Default::default()
    };
    {
        let mut seen_metrics = BTreeSet::new();
        for metric in &manifest.assets.metrics {
            if metric.id.trim().is_empty() {
                package.issues.push(LintIssue {
                    code: "METRIC_WITHOUT_ID".into(),
                    severity: "error".into(),
                    pointer: "/assets/metrics".into(),
                    message: "指标契约缺少 id".into(),
                });
                continue;
            }
            if metric.unit.trim().is_empty() {
                package.issues.push(LintIssue {
                    code: "METRIC_MISSING_UNIT".into(),
                    severity: "error".into(),
                    pointer: format!("/assets/metrics/{}", metric.id),
                    message: format!("指标 {} 缺少单位", metric.id),
                });
            }
            if !seen_metrics.insert(metric.id.clone()) {
                package.issues.push(LintIssue {
                    code: "DUPLICATE_METRIC_IN_PACKAGE".into(),
                    severity: "error".into(),
                    pointer: format!("/assets/metrics/{}", metric.id),
                    message: format!("同一包内指标重复：{}", metric.id),
                });
            }
            package.metrics.insert(metric.id.clone(), metric.clone());
        }
    }

    for file in &manifest.assets.knowledge {
        package
            .knowledge
            .extend(read_knowledge_file(dir, file, None, &manifest.id)?);
    }
    for file in &manifest.assets.snapshot {
        package.knowledge.extend(read_knowledge_file(
            dir,
            file,
            Some("snapshot"),
            &manifest.id,
        )?);
    }
    for skill in &manifest.assets.skills {
        let path = dir.join(&skill.file);
        let content =
            fs::read_to_string(&path).with_context(|| format!("read skill {}", path.display()))?;
        let id = if skill.id.trim().is_empty() {
            format!(
                "SKILL-{}",
                skill
                    .file
                    .replace(['/', '\\'], "-")
                    .trim_end_matches(".md")
                    .to_uppercase()
            )
        } else {
            skill.id.clone()
        };
        let digest = {
            let mut hasher = Sha256::new();
            hasher.update(content.as_bytes());
            format!("sha256:{:x}", hasher.finalize())
        };
        package.skills.push(PackageSkill {
            id,
            name: if skill.name.trim().is_empty() {
                skill.file.clone()
            } else {
                skill.name.clone()
            },
            description: skill.description.clone(),
            content: content.trim().to_string(),
            digest,
            roles: skill.roles.clone(),
            package_id: manifest.id.clone(),
            file: skill.file.clone(),
        });
    }
    for file in &manifest.assets.policy {
        let path = dir.join(file);
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let parsed: PolicyFile =
            serde_yaml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        for mut clause in parsed.clauses {
            if let Some(rule) = clause.rule.as_mut() {
                if rule.id.trim().is_empty() {
                    rule.id = clause.id.clone();
                }
                rule.package_id = manifest.id.clone();
                if rule.authority.is_empty() {
                    rule.authority = clause.authority.clone();
                }
                if rule.status.is_empty() {
                    rule.status = clause.status.clone();
                }
                if rule.source_ref.is_empty() {
                    rule.source_ref = clause.source_ref.clone();
                }
                package.rules.push(rule.clone());
            }
            clause.package_id = manifest.id.clone();
            package.policy.push(clause);
        }
    }
    for file in &manifest.assets.rules {
        let path = dir.join(file);
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let parsed: Vec<RuleDef> =
            serde_yaml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        for mut rule in parsed {
            rule.package_id = manifest.id.clone();
            package.rules.push(rule);
        }
    }
    if let Some(file) = manifest.assets.authority.clone() {
        let path = dir.join(&file);
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let policy: crate::source::AuthorityPolicy =
            serde_yaml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        package.authority = Some(policy);
    }
    if let Some(conv) = manifest.assets.conventions.clone() {
        package.conventions = conv;
    }
    if let Some(file) = manifest.assets.method.clone() {
        let path = dir.join(&file);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("read method {}", path.display()))?;
        let parsed: Value = serde_yaml::from_str(&text)
            .with_context(|| format!("parse method {}", path.display()))?;
        package.method = Some(parsed);
    }
    if let Some(file) = manifest.assets.report_shape.clone() {
        let path = dir.join(&file);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("read report shape {}", path.display()))?;
        let parsed: Value = serde_yaml::from_str(&text)
            .with_context(|| format!("parse report shape {}", path.display()))?;
        package.report_shape = Some(parsed);
    }
    if let Some(file) = manifest.assets.report_types.clone() {
        let path = dir.join(&file);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("read report types {}", path.display()))?;
        let parsed: ReportTypesAsset = serde_yaml::from_str(&text)
            .with_context(|| format!("parse report types {}", path.display()))?;
        for raw in parsed.report_types {
            let template = if raw.template.trim().is_empty() {
                String::new()
            } else {
                let template_path = dir.join(&raw.template);
                fs::read_to_string(&template_path)
                    .with_context(|| format!("read report template {}", template_path.display()))?
            };
            let shape = if raw.shape.trim().is_empty() {
                None
            } else {
                let shape_path = dir.join(&raw.shape);
                let shape_text = fs::read_to_string(&shape_path)
                    .with_context(|| format!("read report shape {}", shape_path.display()))?;
                Some(
                    serde_yaml::from_str(&shape_text)
                        .with_context(|| format!("parse report shape {}", shape_path.display()))?,
                )
            };
            package.report_types.push(ReportTypeDef {
                id: raw.id,
                title: raw.title,
                applies_to: raw.applies_to,
                template,
                shape,
                build: raw.build,
            });
        }
    }
    if let Some(mut delivery) = manifest.assets.delivery.clone() {
        if !delivery.instructions_file.is_empty() {
            delivery.instructions = fs::read_to_string(dir.join(&delivery.instructions_file))?;
        }
        if !delivery.obligations_file.is_empty() {
            let path = dir.join(&delivery.obligations_file);
            delivery.obligations.extend(
                serde_yaml::from_str::<Vec<crate::assurance::Obligation>>(&fs::read_to_string(
                    &path,
                )?)
                .with_context(|| format!("parse {}", path.display()))?,
            );
        }
        for obligation in &mut delivery.obligations {
            obligation.package_id = manifest.id.clone();
        }
        let template_text = if delivery.template.is_empty() {
            String::new()
        } else {
            let path = dir.join(&delivery.template);
            fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?
        };
        package.delivery = Some(delivery);
        package.template_text = template_text;
    }
    for file in &manifest.assets.fixtures {
        let path = dir.join(file);
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let parsed: FixtureFile =
            serde_yaml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        package.fixtures.push(LoadedFixture {
            case: parsed.case.clone(),
            path: path.clone(),
            facts: parsed.facts,
            evidence: parsed.evidence,
            expect: parsed.expect,
        });
    }
    {
        let mut dup_knowledge = BTreeSet::new();
        for entry in &package.knowledge {
            if !dup_knowledge.insert(entry.id.clone()) {
                package.issues.push(LintIssue {
                    code: "DUPLICATE_KNOWLEDGE_IN_PACKAGE".into(),
                    severity: "error".into(),
                    pointer: format!("/knowledge/{}", entry.id),
                    message: format!("同一包内知识 ID 重复：{}", entry.id),
                });
            }
        }
        let mut dup_rules = BTreeSet::new();
        let mut dup_skills = BTreeSet::new();
        for skill in &package.skills {
            if !dup_skills.insert(skill.id.clone()) {
                package.issues.push(LintIssue {
                    code: "DUPLICATE_SKILL_IN_PACKAGE".into(),
                    severity: "error".into(),
                    pointer: format!("/skills/{}", skill.id),
                    message: format!("同一包内技能 ID 重复：{}", skill.id),
                });
            }
        }
        for rule in &package.rules {
            if !dup_rules.insert(rule.id.clone()) {
                package.issues.push(LintIssue {
                    code: "DUPLICATE_RULE_IN_PACKAGE".into(),
                    severity: "error".into(),
                    pointer: format!("/rules/{}", rule.id),
                    message: format!("同一包内规则 ID 重复：{}（不允许最后写入者覆盖）", rule.id),
                });
            }
        }
        let mut dup_policy = BTreeSet::new();
        for clause in &package.policy {
            if !dup_policy.insert(clause.id.clone()) {
                package.issues.push(LintIssue {
                    code: "DUPLICATE_POLICY_IN_PACKAGE".into(),
                    severity: "error".into(),
                    pointer: format!("/policy/{}", clause.id),
                    message: format!("同一包内政策 ID 重复：{}", clause.id),
                });
            }
        }
    }
    Ok(package)
}

fn read_knowledge_file(
    dir: &Path,
    file: &str,
    default_kind: Option<&str>,
    package_id: &str,
) -> Result<Vec<KnowledgeEntry>> {
    let path = dir.join(file);
    let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let mut entries = Vec::new();
    let mut cursor = 0usize;
    while let Some(start) = text[cursor..].find("<!--@") {
        let start = cursor + start;
        let Some(end_rel) = text[start + 5..].find("-->") else {
            bail!("{} 中的元数据块没有闭合", path.display());
        };
        let end = start + 5 + end_rel;
        let header = &text[start + 5..end];
        let mut entry: KnowledgeEntry = serde_yaml::from_str(header)
            .with_context(|| format!("{} 元数据块解析失败", path.display()))?;
        let body_start = end + 3;
        let next = text[body_start..]
            .find("<!--@")
            .map(|i| body_start + i)
            .unwrap_or(text.len());
        entry.text = text[body_start..next].trim().to_string();
        if entry.kind.is_empty() {
            entry.kind = default_kind.unwrap_or("method").to_string();
        }
        if entry.id.trim().is_empty() {
            bail!("{} 中存在缺少 id 的知识条目", path.display());
        }
        entry.package_id = package_id.to_string();
        entry.file = file.to_string();
        entries.push(entry);
        cursor = next;
        if cursor >= text.len() {
            break;
        }
    }
    if entries.is_empty() && !text.trim().is_empty() {
        // A plain Markdown file without metadata becomes one entry named after the file.
        let id = file
            .trim_end_matches(".md")
            .replace(['/', '\\'], "-")
            .to_uppercase();
        entries.push(KnowledgeEntry {
            id: format!("K-FILE-{}", id),
            title: id,
            text: text.trim().to_string(),
            kind: default_kind.unwrap_or("method").to_string(),
            authority: "C".into(),
            status: "pending".into(),
            package_id: package_id.to_string(),
            file: file.to_string(),
            ..Default::default()
        });
    }
    Ok(entries)
}

pub fn digest_dir(dir: &Path) -> Result<String> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    collect_files(dir, dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    for (rel, path) in files {
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update(fs::read(path)?);
        hasher.update([0]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn collect_files(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store" {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_dir() {
            collect_files(base, &path, out)?;
        } else if ty.is_file() {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/* ------------------------------------------------------------------ *
 * compose
 * ------------------------------------------------------------------ */

/// Compose packages in declaration order; a later layer overrides an earlier
/// entry with the same id (common -> family -> industry).
pub fn compose(packages: &[LoadedPackage]) -> ComposedPackage {
    let mut out = ComposedPackage::default();
    let mut knowledge: BTreeMap<String, KnowledgeEntry> = BTreeMap::new();
    let mut rules: BTreeMap<String, RuleDef> = BTreeMap::new();
    let mut policy: BTreeMap<String, PolicyClause> = BTreeMap::new();

    for package in packages {
        if let Some(build) = &package.build {
            if out.build.is_some() {
                out.issues.push(LintIssue {
                    code: "MULTIPLE_BUILD_CONTRACTS".into(),
                    severity: "error".into(),
                    pointer: "/build".into(),
                    message: "一次构建只能选择一份范围契约".into(),
                });
            }
            out.build = Some(build.clone());
        }
        out.packages.push(PackageRef {
            id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            digest: package.digest.clone(),
            layers: package.manifest.layers.clone(),
        });
        out.issues.extend(package.issues.clone());
        for metric in package.metrics.values() {
            if let Some(existing) = out.metrics.get(&metric.id) {
                if existing.unit != metric.unit
                    && !package.manifest.overrides.iter().any(|o| o == &metric.id)
                {
                    out.issues.push(LintIssue {
                        code: "METRIC_UNIT_CONFLICT".into(),
                        severity: "error".into(),
                        pointer: format!("/metrics/{}", metric.id),
                        message: format!(
                            "指标 {} 单位冲突（{} vs {}），需在包 manifest 声明 overrides",
                            metric.id, existing.unit, metric.unit
                        ),
                    });
                }
            }
            out.metrics.insert(metric.id.clone(), metric.clone());
        }
        let mut insert_with_override = |kind: &str, id: &str, exists: bool, declared: bool| {
            if exists && !declared {
                out.issues.push(LintIssue {
                    code: "CROSS_PACKAGE_OVERRIDE_UNDECLARED".into(),
                    severity: "error".into(),
                    pointer: format!("/{}/{}", kind, id),
                    message: format!(
                        "包 {} 覆盖了 {}/{} 但未在 overrides 中声明",
                        package.manifest.id, kind, id
                    ),
                });
            }
        };
        for entry in &package.knowledge {
            let exists = knowledge.contains_key(&entry.id);
            insert_with_override(
                "knowledge",
                &entry.id,
                exists,
                package.manifest.overrides.iter().any(|o| o == &entry.id),
            );
            knowledge.insert(entry.id.clone(), entry.clone());
        }
        for skill in &package.skills {
            let exists = out.skills.iter().any(|s| s.id == skill.id);
            insert_with_override(
                "skills",
                &skill.id,
                exists,
                package.manifest.overrides.iter().any(|o| o == &skill.id),
            );
            out.skills.retain(|s| s.id != skill.id);
            out.skills.push(skill.clone());
        }
        for rule in &package.rules {
            let exists = rules.contains_key(&rule.id);
            insert_with_override(
                "rules",
                &rule.id,
                exists,
                package.manifest.overrides.iter().any(|o| o == &rule.id),
            );
            rules.insert(rule.id.clone(), rule.clone());
        }
        for clause in &package.policy {
            insert_with_override("policy", &clause.id, policy.contains_key(&clause.id),
                package.manifest.overrides.contains(&clause.id));
            policy.insert(clause.id.clone(), clause.clone());
        }
        if let Some(policy) = &package.authority {
            out.authority = Some(policy.clone());
        }
        for pat in &package.conventions.identifier_patterns {
            if !pat.trim().is_empty() && !out.conventions.identifier_patterns.contains(pat) {
                out.conventions.identifier_patterns.push(pat.clone());
            }
        }
        for unit in &package.conventions.unit_scales {
            if !unit.suffix.trim().is_empty() && !unit.base_unit.trim().is_empty() {
                out.conventions
                    .unit_scales
                    .retain(|existing| existing.suffix != unit.suffix);
                out.conventions.unit_scales.push(unit.clone());
            }
        }
        for (alias, canonical) in &package.conventions.scope_aliases {
            if !alias.trim().is_empty() && !canonical.trim().is_empty() {
                out.conventions
                    .scope_aliases
                    .insert(alias.clone(), canonical.clone());
            }
        }
        if let Some(delivery) = &package.delivery {
            let composed = out.delivery.get_or_insert_with(ComposedDelivery::default);
            if !delivery.instructions.is_empty() {
                composed.instructions = delivery.instructions.clone();
            }
            if !package.template_text.is_empty() {
                composed.template_text = package.template_text.clone();
            }
            if !delivery.sections.is_empty() {
                composed.sections = delivery.sections.clone();
            }
            if delivery.auto_compose.is_some() {
                composed.auto_compose = delivery.auto_compose;
            }
            if !delivery.completion_target.is_empty() {
                composed.completion_target = delivery.completion_target.clone();
            }
            if let Some(policy) = &delivery.decision_policy {
                composed.decision_policy = Some(policy.clone());
            }
            composed.package_id = package.manifest.id.clone();
            composed.obligations.extend(delivery.obligations.clone());
        }
        for fixture in &package.fixtures {
            out.fixtures.push(FixtureRef {
                case: fixture.case.clone(),
                path: fixture.path.to_string_lossy().to_string(),
                package_id: package.manifest.id.clone(),
            });
        }
        if let Some(method) = &package.method {
            // The method manifest is a single-source declaration. A later package
            // may only replace it wholesale, never merge piecemeal.
            out.method = Some(method.clone());
        }
        if let Some(shape) = &package.report_shape {
            out.report_shape = Some(shape.clone());
        }
        if !package.report_types.is_empty() {
            // A later package may replace the registry wholesale, never merge
            // types piecemeal: a type must never be half declared by two layers.
            out.report_types = package.report_types.clone();
        }
    }
    out.knowledge = knowledge.into_values().collect();
    out.rules = rules.into_values().collect();
    out.policy = policy.into_values().collect();
    super::build::compile(&mut out);
    // A full build promises all modules. Replay the effective rules, including
    // the fixtures of inherited packages, before any entry point can publish it.
    if let Some(report) = out.build_report.as_mut().filter(|r| r.plan.coverage == "full") {
        let mut replay_issues = Vec::new();
        let mut count = 0;
        for package in packages {
            for result in super::replay(&package.fixtures, &out.rules) {
                count += 1;
                let key = format!("{}/{}", package.manifest.id, result.case);
                if result.ok() && !report.replay_passed.contains_key(&key) {
                    report.replay_passed.insert(key, result.passed);
                } else {
                    let failed = result.results.iter().filter(|r| !r.ok)
                        .map(|r| format!("{} 预期 {} 实际 {}", r.rule_id, r.expected, r.actual))
                        .collect::<Vec<_>>();
                    replay_issues.push(LintIssue {
                        code: "BUILD_REPLAY_FAILED".into(), severity: "error".into(),
                        pointer: format!("/fixtures/{key}"),
                        message: format!("回放未通过或案例名重复。断言数 {}，失败项 {:?}，需覆盖的规则 {:?}",
                            result.results.len(), failed, if result.allow_uncovered { &[][..] } else { &result.uncovered }),
                    });
                }
            }
        }
        if count == 0 {
            replay_issues.push(LintIssue { code: "BUILD_REPLAY_MISSING".into(), severity: "error".into(),
                pointer: "/fixtures".into(), message: "完整构建须提供有预期结果的回放案例".into() });
        }
        let fixtures: Vec<_> = packages.iter().flat_map(|p| p.fixtures.iter().cloned()).collect();
        for (rule_id, gaps) in super::replay::coverage_gaps(&fixtures, &out.rules) {
            replay_issues.push(LintIssue {
                code: "BUILD_REPLAY_COVERAGE_MISSING".into(), severity: "error".into(),
                pointer: format!("/fixtures/coverage/{rule_id}"),
                message: format!("规则 {rule_id} 缺少通过的回放类型 {:?}；完整构建不能用 allowUncovered 豁免整体覆盖", gaps),
            });
        }
        report.issues.extend(replay_issues.iter().cloned());
        out.issues.extend(replay_issues);
    }
    out
}

/* ------------------------------------------------------------------ *
 * lint
 * ------------------------------------------------------------------ */

#[derive(Debug, Clone, Copy)]
pub struct LintOptions {
    /// Package build: every rule metric must be declared in the metric contract.
    pub check_metric_contract: bool,
}

impl Default for LintOptions {
    fn default() -> Self {
        Self {
            check_metric_contract: true,
        }
    }
}

pub fn lint(composed: &ComposedPackage, known_roles: &BTreeSet<String>) -> Vec<LintIssue> {
    lint_with(composed, known_roles, LintOptions::default())
}

pub fn lint_with(
    composed: &ComposedPackage,
    known_roles: &BTreeSet<String>,
    options: LintOptions,
) -> Vec<LintIssue> {
    // Loading/composition problems are part of the same report.
    let mut issues: Vec<LintIssue> = composed.issues.clone();
    let mut push = |code: &str, severity: &str, pointer: String, message: String| {
        issues.push(LintIssue {
            code: code.to_string(),
            severity: severity.to_string(),
            pointer,
            message,
        });
    };

    let mut seen_knowledge: BTreeSet<&str> = BTreeSet::new();
    let mut metrics: BTreeSet<&str> = BTreeSet::new();
    for entry in &composed.knowledge {
        if !seen_knowledge.insert(entry.id.as_str()) {
            push(
                "DUPLICATE_KNOWLEDGE_ID",
                "error",
                format!("/knowledge/{}", entry.id),
                format!("知识条目 ID 重复：{}", entry.id),
            );
        }
        if !entry.id.starts_with("K-") {
            push(
                "KNOWLEDGE_ID_FORMAT",
                "warning",
                format!("/knowledge/{}", entry.id),
                format!("知识 ID 建议使用 K-<CLASS>-<SUBJECT>-<NN>：{}", entry.id),
            );
        }
        if entry.kind == "metric" {
            metrics.insert(entry.id.as_str());
            if entry.as_of.is_empty() {
                // metric definitions are timeless; only note as info-level warning when empty source
            }
        }
        if entry.kind == "snapshot" && entry.as_of.is_empty() {
            push(
                "SNAPSHOT_MISSING_AS_OF",
                "error",
                format!("/knowledge/{}", entry.id),
                format!("时效数据必须声明 asOf：{}", entry.id),
            );
        }
        if entry.authority.is_empty() {
            push(
                "MISSING_AUTHORITY",
                "error",
                format!("/knowledge/{}", entry.id),
                format!("知识条目缺少 authority：{}", entry.id),
            );
        }
        if entry.kind == "policy" && entry.status.is_empty() {
            push(
                "POLICY_MISSING_STATUS",
                "error",
                format!("/knowledge/{}", entry.id),
                format!("政策条目必须声明 status：{}", entry.id),
            );
        }
        for role in &entry.roles {
            if !known_roles.is_empty()
                && role != "all"
                && !known_roles.contains(role)
                && role != "main"
            {
                push(
                    "UNKNOWN_ROLE",
                    "warning",
                    format!("/knowledge/{}/roles", entry.id),
                    format!("知识条目引用了不存在的角色：{}", role),
                );
            }
        }
    }

    let mut seen_rules: BTreeSet<&str> = BTreeSet::new();
    for rule in &composed.rules {
        if !seen_rules.insert(rule.id.as_str()) {
            push(
                "DUPLICATE_RULE_ID",
                "error",
                format!("/rules/{}", rule.id),
                format!("规则 ID 重复：{}", rule.id),
            );
        }
        if !matches!(rule.authority.as_str(), "A" | "B" | "C") {
            push(
                "RULE_AUTHORITY_INVALID",
                "error",
                format!("/rules/{}/authority", rule.id),
                format!("authority 只能是 A/B/C：{}", rule.authority),
            );
        }
        if !matches!(rule.status.as_str(), "confirmed" | "pending" | "suggested") {
            push(
                "RULE_STATUS_INVALID",
                "error",
                format!("/rules/{}/status", rule.id),
                format!("status 只能是 confirmed/pending/suggested：{}", rule.status),
            );
        }
        if !matches!(rule.severity.as_str(), "error" | "warning") {
            push(
                "RULE_SEVERITY_INVALID",
                "error",
                format!("/rules/{}/severity", rule.id),
                format!("severity 只能是 error/warning：{}", rule.severity),
            );
        }
        if !matches!(rule.category.as_str(), "calculation" | "policy") {
            push(
                "RULE_CATEGORY_INVALID",
                "error",
                format!("/rules/{}/category", rule.id),
                format!("category 只能是 calculation/policy：{}", rule.category),
            );
        }
        if rule.authority == "C" {
            push(
                "C_LEVEL_RULE_FORBIDDEN",
                "error",
                format!("/rules/{}", rule.id),
                format!("C 级资产不得配置为规则：{}", rule.id),
            );
        }
        match rule.check.as_str() {
            "threshold" => {
                if rule.metric.trim().is_empty() {
                    push(
                        "THRESHOLD_MISSING_METRIC",
                        "error",
                        format!("/rules/{}", rule.id),
                        format!("threshold 缺 metric：{}", rule.id),
                    );
                } else if options.check_metric_contract
                    && !composed.metrics.contains_key(&rule.metric)
                {
                    push(
                        "METRIC_NOT_DECLARED",
                        "error",
                        format!("/rules/{}/metric", rule.id),
                        format!("规则引用了未声明的指标：{}", rule.metric),
                    );
                }
                if !matches!(rule.op.as_str(), "<" | "<=" | ">" | ">=" | "==" | "!=") {
                    push(
                        "THRESHOLD_OP_INVALID",
                        "error",
                        format!("/rules/{}/op", rule.id),
                        format!("不支持的比较符 {}：{}", rule.op, rule.id),
                    );
                }
                if rule.unit.trim().is_empty() {
                    push(
                        "THRESHOLD_MISSING_UNIT",
                        "error",
                        format!("/rules/{}", rule.id),
                        format!("threshold 必须声明 unit：{}", rule.id),
                    );
                }
            }
            "formula" => {
                if rule.expr.trim().is_empty() || rule.inputs.is_empty() {
                    push(
                        "FORMULA_INCOMPLETE",
                        "error",
                        format!("/rules/{}", rule.id),
                        format!("formula 缺 expr 或 inputs：{}", rule.id),
                    );
                }
                if rule.constraints.is_empty() {
                    push(
                        "FORMULA_MISSING_CONSTRAINTS",
                        "error",
                        format!("/rules/{}", rule.id),
                        format!("formula 必须声明前置条件 constraints：{}", rule.id),
                    );
                }
                for (var, input) in &rule.inputs {
                    if options.check_metric_contract
                        && !composed.metrics.contains_key(&input.metric)
                    {
                        push(
                            "METRIC_NOT_DECLARED",
                            "error",
                            format!("/rules/{}/inputs/{}", rule.id, var),
                            format!("公式输入引用了未声明的指标：{}", input.metric),
                        );
                    }
                }
                if options.check_metric_contract
                    && !rule.claim.is_empty()
                    && !composed.metrics.contains_key(&rule.claim)
                {
                    push(
                        "METRIC_NOT_DECLARED",
                        "error",
                        format!("/rules/{}/claim", rule.id),
                        format!("公式结论指标未声明：{}", rule.claim),
                    );
                }
                // Parse the expression at build time with dummy values so a typo
                // fails installation instead of silently becoming not_evaluable.
                let mut vars: BTreeMap<String, f64> = BTreeMap::new();
                for (index, var) in rule.inputs.keys().enumerate() {
                    vars.insert(var.clone(), 2.0 + index as f64);
                }
                if let Err(err) = crate::domain::checker::validate_expression(&rule.expr, &vars) {
                    push(
                        "FORMULA_EXPR_INVALID",
                        "error",
                        format!("/rules/{}/expr", rule.id),
                        format!("公式无法解析（{}）：{}", err, rule.expr),
                    );
                }
                for constraint in &rule.constraints {
                    if let Err(err) = crate::domain::checker::validate_condition(constraint, &vars)
                    {
                        push(
                            "FORMULA_CONSTRAINT_INVALID",
                            "error",
                            format!("/rules/{}/constraints", rule.id),
                            format!("前置条件无法解析（{}）：{}", err, constraint),
                        );
                    }
                }
                if let Err(err) = crate::domain::checker::validate_formula_cases(rule, &vars) {
                    push(
                        "FORMULA_CASES_INVALID",
                        "error",
                        format!("/rules/{}/params/cases", rule.id),
                        err,
                    );
                }
                if rule.tolerance.is_none() && !rule.claim.is_empty() {
                    push(
                        "FORMULA_MISSING_TOLERANCE",
                        "warning",
                        format!("/rules/{}", rule.id),
                        format!("公式比对结论时建议声明 tolerance：{}", rule.id),
                    );
                }
            }
            "assert" => {
                if !matches!(
                    rule.assert.as_str(),
                    "evidence_locator" | "evidence_authority_min"
                ) {
                    push(
                        "ASSERT_TYPE_INVALID",
                        "error",
                        format!("/rules/{}/assert", rule.id),
                        format!("不支持的断言类型 {}：{}", rule.assert, rule.id),
                    );
                }
                if rule.assert == "evidence_authority_min" {
                    let level = rule
                        .params
                        .get("level")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !matches!(level, "A" | "B" | "C") {
                        push(
                            "ASSERT_LEVEL_INVALID",
                            "error",
                            format!("/rules/{}/params/level", rule.id),
                            format!("evidence_authority_min 需要 level=A/B/C：{}", rule.id),
                        );
                    }
                }
            }
            other => push(
                "UNKNOWN_CHECK_KIND",
                "error",
                format!("/rules/{}", rule.id),
                format!("未知检查类型 {}：{}", other, rule.id),
            ),
        }
        if rule.authority == "B" && rule.status != "confirmed" && rule.severity == "error" {
            push(
                "B_RULE_BLOCKING_WITHOUT_CONFIRMATION",
                "warning",
                format!("/rules/{}", rule.id),
                format!("B 级规则未确认，运行时将自动降级为 warning：{}", rule.id),
            );
        }
        if rule.authority == "A" && rule.status != "confirmed" && rule.severity == "error" {
            push(
                "A_RULE_PENDING_DOWNGRADED",
                "warning",
                format!("/rules/{}", rule.id),
                format!("A 级规则未确认，运行时降级为 warning：{}", rule.id),
            );
        }
    }

    if let Some(policy) = &composed.authority {
        for (field, hosts) in [
            ("primaryHosts", &policy.primary_hosts),
            ("nonEvidenceHosts", &policy.non_evidence_hosts),
        ] {
            if hosts.is_empty() {
                push(
                    "AUTHORITY_HOSTS_EMPTY",
                    "error",
                    format!("/authority/{}", field),
                    format!("{} 不能为空，否则无法判定来源等级", field),
                );
            }
            for host in hosts {
                if host.trim().is_empty() || host.contains('/') || host.contains(' ') {
                    push(
                        "AUTHORITY_HOST_INVALID",
                        "error",
                        format!("/authority/{}", field),
                        format!("域名格式非法：{}", host),
                    );
                }
            }
        }
        if crate::source::level_of(&policy.material_default).is_none() {
            push(
                "AUTHORITY_LEVEL_INVALID",
                "error",
                "/authority/materialDefault".into(),
                format!("materialDefault 只能是 A/B/C：{}", policy.material_default),
            );
        }
    }
    for (idx, pattern) in composed.conventions.identifier_patterns.iter().enumerate() {
        if regex::Regex::new(pattern).is_err() {
            push(
                "CONVENTION_REGEX_INVALID",
                "error",
                format!("/conventions/identifierPatterns/{idx}"),
                format!("编号正则语法无效：{pattern}"),
            );
        }
    }
    for (idx, unit) in composed.conventions.unit_scales.iter().enumerate() {
        if unit.suffix.trim().is_empty()
            || unit.base_unit.trim().is_empty()
            || !unit.scale.is_finite()
            || unit.scale <= 0.0
        {
            push(
                "CONVENTION_UNIT_INVALID",
                "error",
                format!("/conventions/unitScales/{idx}"),
                format!(
                    "单位换算定义无效（需非空 suffix/baseUnit 且 scale > 0）：{}",
                    unit.suffix
                ),
            );
        }
    }

    // delivery binds must match template keys and must not reference unknown roles
    if let Some(delivery) = &composed.delivery {
        if !matches!(
            delivery.completion_target.as_str(),
            "" | "research" | "formal_decision"
        ) {
            push(
                "COMPLETION_TARGET_INVALID",
                "error",
                "/delivery/completionTarget".into(),
                "完成目标须为 research 或 formal_decision".into(),
            );
        }
        let keys: BTreeSet<String> = if delivery.template_text.trim().is_empty() {
            BTreeSet::new()
        } else {
            crate::scenario::template_sections(&delivery.template_text)
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        };
        if let Some(policy) = &delivery.decision_policy {
            if !composed
                .knowledge
                .iter()
                .any(|k| k.id == policy.knowledge_ref)
                || policy.gates.is_empty()
            {
                push(
                    "DECISION_POLICY_INVALID",
                    "error",
                    "/delivery/decisionPolicy".into(),
                    "决策必须绑定已存在的方法与至少一个底线".into(),
                );
            }
            for gate in &policy.gates {
                if gate.years == 0
                    || gate.years > 10
                    || !gate.minimum.is_finite()
                    || composed
                        .metrics
                        .get(&gate.metric)
                        .is_none_or(|m| m.unit != gate.unit)
                {
                    push(
                        "DECISION_GATE_INVALID",
                        "error",
                        "/delivery/decisionPolicy/gates".into(),
                        format!("无效决策门槛 {}", gate.id),
                    );
                }
            }
            let grouped: Vec<_> = policy
                .report_groups
                .iter()
                .flat_map(|g| g.sections.iter())
                .collect();
            if !grouped.is_empty()
                && (grouped.len() != keys.len()
                    || grouped.iter().copied().collect::<BTreeSet<_>>().len() != keys.len()
                    || grouped.iter().any(|k| !keys.contains(*k)))
            {
                push(
                    "DECISION_REPORT_GROUPS_INVALID",
                    "error",
                    "/delivery/decisionPolicy/reportGroups".into(),
                    "标准章节分组必须恰好包含全部内部章节且不重复".into(),
                );
            }
        }
        let mut obligation_ids = BTreeSet::new();
        for obligation in &delivery.obligations {
            let errors = crate::assurance::lint(
                obligation,
                &delivery
                    .sections
                    .iter()
                    .map(|s| s.key.clone())
                    .chain(
                        composed
                            .build_report
                            .iter()
                            .flat_map(|b| b.retained_modules.iter().map(|m| m.id.clone())),
                    )
                    .collect(),
                &composed.metrics.keys().cloned().collect(),
                &composed
                    .knowledge
                    .iter()
                    .map(|k| k.id.clone())
                    .chain(composed.policy.iter().map(|p| p.id.clone()))
                    .collect(),
                known_roles,
            );
            for error in errors {
                push(
                    "INVALID_DELIVERY_OBLIGATION",
                    "error",
                    format!("/delivery/obligations/{}", obligation.id),
                    error,
                );
            }
            if !obligation_ids.insert(&obligation.id) {
                push(
                    "DUPLICATE_DELIVERY_OBLIGATION",
                    "error",
                    format!("/delivery/obligations/{}", obligation.id),
                    "履约事项 ID 必须唯一".into(),
                );
            }
        }
        let mut seen = BTreeSet::new();
        for section in &delivery.sections {
            if !seen.insert(section.key.clone()) {
                push(
                    "DUPLICATE_SECTION_KEY",
                    "error",
                    format!("/delivery/{}", section.key),
                    format!("章节 key 重复：{}", section.key),
                );
            }
            // A package that declares a report-shape contract validates structure
            // semantically against the reader-facing template. The template then
            // carries no internal section anchors, so section coverage is owned by
            // delivery/report-shape.yaml rather than by anchor presence.
            if !keys.is_empty() && !keys.contains(&section.key) && composed.report_shape.is_none() {
                push(
                    "SECTION_NOT_IN_TEMPLATE",
                    "error",
                    format!("/delivery/{}", section.key),
                    format!("章节 {} 不在交付模板中", section.key),
                );
            }
            for role in &section.roles {
                if !known_roles.is_empty() && role != "all" && !known_roles.contains(role) {
                    push(
                        "UNKNOWN_ROLE",
                        "warning",
                        format!("/delivery/{}/roles", section.key),
                        format!("章节 {} 引用了不存在的角色：{}", section.key, role),
                    );
                }
            }
            if section.findings.is_empty() && !section.gap_section {
                push(
                    "SECTION_WITHOUT_BINDING",
                    "warning",
                    format!("/delivery/{}", section.key),
                    format!("章节 {} 未绑定任何 finding 前缀", section.key),
                );
            }
        }
        for key in keys {
            if !delivery.sections.iter().any(|s| s.key == key) {
                push(
                    "TEMPLATE_SECTION_UNBOUND",
                    "warning",
                    format!("/delivery/{}", key),
                    format!("模板章节 {} 没有绑定声明", key),
                );
            }
        }
    }

    // pending ratio
    let judgeable: Vec<&KnowledgeEntry> = composed
        .knowledge
        .iter()
        .filter(|e| e.kind != "method" && e.kind != "meta")
        .collect();
    if !judgeable.is_empty() {
        let pending = judgeable
            .iter()
            .filter(|e| e.status == "pending" || e.status.is_empty())
            .count();
        if pending * 100 / judgeable.len() > 20 {
            push(
                "PENDING_RATIO_HIGH",
                "warning",
                "/knowledge".into(),
                format!(
                    "待确认条目占比 {}%（{} / {}），超过 20% 阈值",
                    pending * 100 / judgeable.len(),
                    pending,
                    judgeable.len()
                ),
            );
        }
    }

    issues.extend(super::contracts::lint(
        composed,
        options.check_metric_contract,
    ));
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_package(name: &str, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("af-pkg-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut f = fs::File::create(dir.join("package.yaml")).unwrap();
        f.write_all(manifest.as_bytes()).unwrap();
        for (path, content) in files {
            let target = dir.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            let mut f = fs::File::create(target).unwrap();
            f.write_all(content.as_bytes()).unwrap();
        }
        dir
    }

    #[test]
    fn loads_entries_from_metadata_blocks() {
        let dir = temp_package(
            "entries",
            "id: demo\nversion: 1.0.0\nassets:\n  knowledge: [knowledge/a.md]\n",
            &[(
                "knowledge/a.md",
                "<!--@\nid: K-MET-FIN-01\nkind: metric\nauthority: A\nstatus: confirmed\ntitle: 资产负债率\n-->\n正文一\n\n<!--@\nid: K-MET-FIN-02\nkind: metric\nauthority: A\nstatus: confirmed\ntitle: 净利率\n-->\n正文二\n",
            )],
        );
        let package = load_package(&dir).unwrap();
        assert_eq!(package.knowledge.len(), 2);
        assert_eq!(package.knowledge[0].id, "K-MET-FIN-01");
        assert_eq!(package.knowledge[1].text, "正文二");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn later_layer_overrides_same_id() {
        let base = temp_package(
            "base",
            "id: common\nversion: 1.0.0\nassets:\n  knowledge: [k.md]\n",
            &[(
                "k.md",
                "<!--@\nid: K-RULE-X\nkind: rule\nauthority: B\nstatus: pending\ntitle: base\n-->\nbase\n",
            )],
        );
        let over = temp_package(
            "over",
            "id: industry\nversion: 1.0.0\nassets:\n  knowledge: [k.md]\n",
            &[(
                "k.md",
                "<!--@\nid: K-RULE-X\nkind: rule\nauthority: B\nstatus: confirmed\ntitle: industry\n-->\nindustry\n",
            )],
        );
        let composed = compose(&[load_package(&base).unwrap(), load_package(&over).unwrap()]);
        assert_eq!(composed.knowledge.len(), 1);
        assert_eq!(composed.knowledge[0].title, "industry");
        fs::remove_dir_all(&base).ok();
        fs::remove_dir_all(&over).ok();
    }

    #[test]
    fn lint_rejects_c_level_rule_and_snapshot_without_as_of() {
        let dir = temp_package(
            "lint",
            "id: demo\nversion: 1.0.0\nassets:\n  rules: [rules/r.yaml]\n  snapshot: [s.md]\n",
            &[
                (
                    "rules/r.yaml",
                    "- id: K-RULE-BAD\n  authority: C\n  status: confirmed\n  check: threshold\n  metric: m\n  op: \"<\"\n  value: 1\n  unit: ratio\n  severity: error\n",
                ),
                (
                    "s.md",
                    "<!--@\nid: K-SNAP-1\nkind: snapshot\nauthority: A\nstatus: confirmed\ntitle: 快照\n-->\n数据\n",
                ),
            ],
        );
        let package = load_package(&dir).unwrap();
        let composed = compose(&[package]);
        let issues = lint(&composed, &BTreeSet::new());
        assert!(issues.iter().any(|i| i.code == "C_LEVEL_RULE_FORBIDDEN"));
        assert!(issues.iter().any(|i| i.code == "SNAPSHOT_MISSING_AS_OF"));
        assert!(issues.iter().filter(|i| i.is_error()).count() >= 2);
        fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;

    fn pkg(tag: &str, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("af-manifest-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut f = fs::File::create(dir.join("package.yaml")).unwrap();
        f.write_all(manifest.as_bytes()).unwrap();
        for (path, content) in files {
            let target = dir.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            let mut f = fs::File::create(target).unwrap();
            f.write_all(content.as_bytes()).unwrap();
        }
        dir
    }

    fn lint_errors(dir: &PathBuf) -> Vec<String> {
        let package = load_package(dir).unwrap();
        let composed = compose(&[package]);
        lint(&composed, &BTreeSet::new())
            .into_iter()
            .filter(|issue| issue.is_error())
            .map(|issue| issue.code)
            .collect()
    }

    #[test]
    fn photovoltaic_package_overrides_common_research_completion_target() {
        let packages = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("packages");
        let common = load_package(&packages.join("common-credit")).unwrap();
        let new_energy = load_package(&packages.join("new-energy")).unwrap();
        let photovoltaic = load_package(&packages.join("photovoltaic-credit")).unwrap();
        let composed = compose(&[common, new_energy, photovoltaic]);
        let delivery = composed.delivery.expect("photovoltaic delivery contract");
        assert_eq!(delivery.completion_target, "formal_decision");
        assert_eq!(delivery.auto_compose, Some(true));
        // The rebuilt photovoltaic package contributes exactly 13 classic
        // standards; shared common-credit duties remain part of the pool.
        let pv_standards = delivery
            .obligations
            .iter()
            .filter(|o| o.id.starts_with("STD-"))
            .count();
        assert_eq!(pv_standards, 13);
        let type_ids: Vec<&str> = composed
            .report_types
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(type_ids, vec!["enterprise-credit", "industry-credit"]);
        let industry_type = composed
            .report_types
            .iter()
            .find(|t| t.id == "industry-credit")
            .expect("industry-credit report type");
        assert!(industry_type.title.contains("银行信贷分析报告"));
        assert!(!industry_type.template.trim().is_empty());
        assert_eq!(industry_type.build, "delivery/build-industry.yaml");
        let anchors: Vec<String> = crate::scenario::template_sections(&industry_type.template)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(
            anchors,
            vec![
                "industry-conclusion",
                "industry-macro",
                "industry-chain",
                "competition",
                "risk-warning",
                "trend",
                "credit-strategy",
                "appendix",
            ]
        );
        let shape = industry_type
            .shape
            .as_ref()
            .expect("industry report shape contract");
        assert_eq!(shape["id"], "pv-industry-credit-shape");
        let enterprise_type = composed
            .report_types
            .iter()
            .find(|t| t.id == "enterprise-credit")
            .expect("enterprise-credit report type");
        assert_eq!(
            enterprise_type.shape.as_ref().unwrap()["id"],
            "pv-enterprise-credit-shape"
        );

        // Industry draft without enterprise five-dimension overview must pass
        // the industry shape contract and still fail the enterprise contract.
        let industry_draft = "\
# 光伏行业银行信贷分析报告

### 核心结论摘要（审批速览）

| 维度 | 核心判断 | 审批含义 |
| --- | --- | --- |
| 行业评级 | 橙色（产能出清与信用筑底期）[1] | 严控通用扩产，结构性支持头部与优质电站 |

**一句话判断**：光伏行业处于产能出清深水区，新增总量从严，聚焦头部一体化与优质消纳项目。

## 一、行业宏观分析

### 1.1 行业定义与边界
覆盖硅料、硅片、电池片、组件及光伏电站全产业链。

### 1.2 市场规模与增长
- **【事实】** 2025年全国光伏新增装机约 3.17 亿千瓦，累计装机约 12 亿千瓦[1]。
- **【分析】** 装机高基数下增速趋缓，银行第一还款来源测算需下修电价与利用小时假设。

### 1.3 生命周期位置
行业进入成长期向成熟期过渡阶段，短期处于深度产能出清周期。

### 1.4 政策环境
新能源全面入市与能耗双控加速落后产能退出。

## 二、产业链分析

### 2.2 供给与产能

| 环节 | 产能 | 需求 | 过剩率 | 开工率 |
| --- | --- | --- | --- | --- |
| 多晶硅 | 未取得 | 未取得 | 未取得 | 约 55% |
| 组件 | 1100GW | 600GW | 83% | 约 60% |

价格跌破二三线现金成本线，利润池向辅材与优质运营资产迁移。

## 三、竞争格局分析

### 3.2 龙头企业财务与信用概览

| 头部企业 | 营收 | 归母净利 | 资产负债率 | 经营现金流 | 现金储备 |
| --- | --- | --- | --- | --- | --- |
| 隆基绿能 | 未取得 | 亏损 | 约 60% | 承压 | 充裕 |

客户按技术路线与现金缓冲划分为四类梯队。

## 四、风险识别与预警

涵盖周期与产能过剩、价格与盈利、政策、贸易与出海、信用传导、技术迭代与应收账款账期七类风险。

| 风险类型 | 触发条件 | 影响 | 预警等级 | 授信动作 |
| --- | --- | --- | --- | --- |
| 产能过剩 | 开工率低于 50% | 亏损扩大 | 橙 | 暂停扩产固贷 |

## 五、趋势研判

N型与BC技术路线加速渗透，市场处于出清筑底期。

| 情景 | 关键假设 | 装机预测 | 信用影响 |
| --- | --- | --- | --- |
| 基准 | 供需缓步再平衡 | 稳中有降 | 头部企稳 |
| 悲观 | 价格战延续 | 明显回落 | 尾部出清 |
| 乐观 | 落后产能加速退出 | 温和回升 | 盈利修复 |

## 六、信贷审批建议

行业总体评级为橙色，细分环节差异化准入。

| 客户等级 | 准入标准 | 授信策略 |
| --- | --- | --- |
| A | 头部一体化龙头、现金储备充裕 | 择优存量周转与技改支持 |
| B | 细分龙头、现金流稳健 | 审慎控制总量 |
| C | 盈利承压、负债偏高 | 压缩敞口 |
| D | 持续亏损且流动性紧张 | 严禁新增并有序退出 |

### 6.6 贷后监控与预警体系

| 预警等级 | 触发条件（满足任一） | 处置动作 |
| --- | --- | --- |
| 绿（正常） | 盈利与现金流稳定 | 常规贷后 |
| 黄（关注） | 毛利率转负 | 加密监测 |
| 橙（警惕） | 经营现金流连续转负 | 压缩敞口 |
| 红（危急） | 债券展期或实质违约 | 风险处置 |

## 附件

### 附件一：口径说明、样本边界与指标计算细则
官方统计与样本年报均保留原始口径，未取得数据不补零。

### 附件二：参考文献与公开披露索引
[1] 国家能源局 2025 年全国电力工业统计数据。
";
        let industry_issues = crate::report_shape::validate(industry_draft, shape);
        assert!(
            industry_issues.iter().all(|i| !i.is_blocking()),
            "industry draft should pass industry shape without blocking issues: {industry_issues:?}"
        );
        assert!(
            industry_issues.is_empty(),
            "industry draft with all required tables should produce zero warnings: {industry_issues:?}"
        );
        let enterprise_issues =
            crate::report_shape::validate(industry_draft, enterprise_type.shape.as_ref().unwrap());
        assert!(
            enterprise_issues
                .iter()
                .any(|i| i.is_blocking() && i.intent == "dimension-overview"),
            "industry draft must NOT silently pass enterprise five-dimension shape: {enterprise_issues:?}"
        );
    }

    #[test]
    fn duplicate_rule_inside_one_package_is_an_error() {
        let dir = pkg(
            "dup-rule",
            "id: demo\nversion: 1.0.0\nassets:\n  metrics:\n    - { id: m, unit: ratio }\n  rules: [r.yaml]\n",
            &[(
                "r.yaml",
                "- id: K-RULE-X\n  authority: B\n  status: pending\n  check: threshold\n  metric: m\n  op: \"<\"\n  value: 1\n  unit: ratio\n  severity: error\n- id: K-RULE-X\n  authority: B\n  status: pending\n  check: threshold\n  metric: m\n  op: \">\"\n  value: 2\n  unit: ratio\n  severity: error\n",
            )],
        );
        let errors = lint_errors(&dir);
        assert!(
            errors.contains(&"DUPLICATE_RULE_IN_PACKAGE".to_string()),
            "{:?}",
            errors
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cross_package_override_must_be_declared() {
        let base = pkg(
            "ov-base",
            "id: base\nversion: 1.0.0\nassets:\n  metrics:\n    - { id: m, unit: ratio }\n  rules: [r.yaml]\n",
            &[(
                "r.yaml",
                "- id: K-RULE-X\n  authority: B\n  status: pending\n  check: threshold\n  metric: m\n  op: \"<\"\n  value: 1\n  unit: ratio\n  severity: error\n",
            )],
        );
        let over = pkg(
            "ov-over",
            "id: over\nversion: 1.0.0\nassets:\n  metrics:\n    - { id: m, unit: ratio }\n  rules: [r.yaml]\n",
            &[(
                "r.yaml",
                "- id: K-RULE-X\n  authority: B\n  status: confirmed\n  check: threshold\n  metric: m\n  op: \"<\"\n  value: 0.5\n  unit: ratio\n  severity: error\n",
            )],
        );
        let composed = compose(&[load_package(&base).unwrap(), load_package(&over).unwrap()]);
        let issues = lint(&composed, &BTreeSet::new());
        assert!(issues
            .iter()
            .any(|i| i.code == "CROSS_PACKAGE_OVERRIDE_UNDECLARED"));

        // Declaring the override makes it an explicit, reviewable change.
        let over2 = pkg(
            "ov-over2",
            "id: over2\nversion: 1.0.0\noverrides: [K-RULE-X]\nassets:\n  metrics:\n    - { id: m, unit: ratio }\n  rules: [r.yaml]\n",
            &[(
                "r.yaml",
                "- id: K-RULE-X\n  authority: B\n  status: confirmed\n  check: threshold\n  metric: m\n  op: \"<\"\n  value: 0.5\n  unit: ratio\n  severity: error\n",
            )],
        );
        let composed = compose(&[load_package(&base).unwrap(), load_package(&over2).unwrap()]);
        let issues = lint(&composed, &BTreeSet::new());
        assert!(!issues
            .iter()
            .any(|i| i.code == "CROSS_PACKAGE_OVERRIDE_UNDECLARED"));
        fs::remove_dir_all(&base).ok();
        fs::remove_dir_all(&over).ok();
        fs::remove_dir_all(&over2).ok();
    }

    #[test]
    fn dsl_typos_are_rejected_at_install_time() {
        let dir = pkg(
            "dsl",
            "id: demo\nversion: 1.0.0\nassets:\n  metrics:\n    - { id: m, unit: ratio }\n  rules: [r.yaml]\n",
            &[(
                "r.yaml",
                "- id: K-RULE-A\n  authority: B\n  status: confirmed\n  check: threshold\n  metric: not.declared\n  op: \"<\"\n  value: 1\n  unit: ratio\n  severity: error\n- id: K-RULE-B\n  authority: B\n  status: confirmed\n  check: threshold\n  metric: m\n  op: \"=~\"\n  value: 1\n  unit: ratio\n  severity: error\n- id: K-RULE-C\n  authority: B\n  status: confirmed\n  check: formula\n  expr: \"((A\"\n  inputs:\n    A: { metric: m }\n  constraints: [\"A > 0\"]\n  severity: error\n",
            )],
        );
        let errors = lint_errors(&dir);
        assert!(
            errors.contains(&"METRIC_NOT_DECLARED".to_string()),
            "{:?}",
            errors
        );
        assert!(
            errors.contains(&"THRESHOLD_OP_INVALID".to_string()),
            "{:?}",
            errors
        );
        assert!(
            errors.contains(&"FORMULA_EXPR_INVALID".to_string()),
            "{:?}",
            errors
        );
        fs::remove_dir_all(&dir).ok();
    }
}
