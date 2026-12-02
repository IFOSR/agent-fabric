//! Domain package: installable, versioned, linted, replayable vertical assets.
//!
//! A package is authored as `package.yaml` + asset files. AF never branches on
//! an industry name: it only knows four ports (context / check / delivery /
//! replay) and the asset kinds that feed them.
//!
//! Authority levels drive whether a rule may block:
//!   A  public primary source, reproducible by a third party
//!   B  institution-compiled source (file + clause/page, original not in repo)
//!   C  case / demo / AI draft — never allowed to judge

pub mod adapter;
pub mod build;
pub mod checker;
pub mod contracts;
pub mod manifest;
pub mod replay;

pub use checker::RuleDef;
pub use manifest::{
    compose, lint, lint_with, ComposedDelivery, ComposedPackage, DomainConventions, KnowledgeEntry,
    LintIssue, LintOptions, LoadedFixture, LoadedPackage, PackageRef, PackageSkill, SectionBind,
    UnitScaleDef,
};
pub use replay::replay;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Resolve a package directory from a scenario-relative or repo-relative path.
pub fn resolve_package_dir(scenario_root: &Path, reference: &str) -> Option<PathBuf> {
    let reference = reference.trim();
    if reference.is_empty() {
        return None;
    }
    let candidate = scenario_root.join(reference);
    if candidate.join("package.yaml").is_file() {
        return Some(candidate);
    }
    // repo layout: <repo>/scenarios/<id> -> <repo>/packages/<id>
    if let Some(repo) = scenario_root.parent().and_then(|p| p.parent()) {
        let candidate = repo.join(reference);
        if candidate.join("package.yaml").is_file() {
            return Some(candidate);
        }
        let candidate = repo.join("packages").join(reference);
        if candidate.join("package.yaml").is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Load every referenced package (resolving `requires.packages` first) and
/// compose them in declaration order.
pub fn load_and_compose(
    scenario_root: &Path,
    references: &[String],
) -> anyhow::Result<(Vec<LoadedPackage>, ComposedPackage)> {
    let repo_root = scenario_root
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| scenario_root.to_path_buf());
    let package_root = if repo_root.join("packages").is_dir() {
        repo_root
    } else {
        scenario_root.to_path_buf()
    };
    let mut loaded: Vec<LoadedPackage> = Vec::new();
    let mut missing = Vec::new();
    for reference in references {
        let resolved = match resolve_package_dir(scenario_root, reference) {
            Some(dir) => Some(load_package_path(&dir, &package_root)?),
            None => match load_package_dir(&package_root, reference) {
                Ok(packages) => Some(packages),
                Err(_) => None,
            },
        };
        match resolved {
            Some(packages) => {
                for package in packages {
                    if !loaded.iter().any(|p| p.manifest.id == package.manifest.id) {
                        loaded.push(package);
                    }
                }
            }
            None => missing.push(reference.clone()),
        }
    }
    let mut composed = manifest::compose(&loaded);
    for reference in missing {
        composed.issues.push(LintIssue {
            code: "PACKAGE_NOT_FOUND".into(),
            severity: "error".into(),
            pointer: format!("/domainPackages/{}", reference),
            message: format!("领域包目录不存在或缺少 package.yaml：{}", reference),
        });
    }
    Ok((loaded, composed))
}

/// Load a package directory (by path or by id under `<repo>/packages`), resolving
/// `requires.packages` first so composition order is common -> family -> industry.
pub fn load_package_dir(repo_root: &Path, target: &str) -> anyhow::Result<Vec<LoadedPackage>> {
    let direct = Path::new(target);
    let dir = if direct.join("package.yaml").is_file() {
        direct.to_path_buf()
    } else {
        repo_root.join("packages").join(target)
    };
    load_package_path(&dir, repo_root)
}

/// Load an explicit package directory plus its declared dependencies.
pub fn load_package_path(dir: &Path, repo_root: &Path) -> anyhow::Result<Vec<LoadedPackage>> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    load_recursive(dir, repo_root, &mut out, &mut seen, 0)?;
    Ok(out)
}

fn load_recursive(
    dir: &Path,
    repo_root: &Path,
    out: &mut Vec<LoadedPackage>,
    seen: &mut std::collections::HashSet<String>,
    depth: usize,
) -> anyhow::Result<()> {
    let package = manifest::load_package(dir)?;
    load_loaded(package, repo_root, out, seen, depth)
}

fn load_loaded(
    package: manifest::LoadedPackage,
    repo_root: &Path,
    out: &mut Vec<LoadedPackage>,
    seen: &mut std::collections::HashSet<String>,
    depth: usize,
) -> anyhow::Result<()> {
    const MAX_DEPTH: usize = 4;
    let id = package.manifest.id.clone();
    if seen.contains(&id) {
        // Already resolved: shared dependency, not a cycle.
        return Ok(());
    }
    for dep in &package.manifest.requires.packages {
        let (dep_id, range) = parse_dependency(dep)?;
        if dep_id == id {
            anyhow::bail!("领域包 {} 依赖自身", id);
        }
        if depth + 1 > MAX_DEPTH {
            anyhow::bail!("领域包依赖层级超过 {}：{} -> {}", MAX_DEPTH, id, dep_id);
        }
        let dep_dir = repo_root.join("packages").join(&dep_id);
        if !dep_dir.join("package.yaml").is_file() {
            anyhow::bail!("领域包 {} 依赖的 {} 不存在或缺少 package.yaml", id, dep_id);
        }
        let before = out.len();
        if !seen.contains(&dep_id) {
            load_recursive(&dep_dir, repo_root, out, seen, depth + 1)?;
        }
        // Version contract: the resolved dependency must satisfy the declared range.
        let resolved = out[before..]
            .iter()
            .find(|p| p.manifest.id == dep_id)
            .cloned()
            .or_else(|| out.iter().find(|p| p.manifest.id == dep_id).cloned());
        if let (Some(dep_pkg), Some(range)) = (resolved, range) {
            if !version_satisfies(&dep_pkg.manifest.version, &range) {
                anyhow::bail!(
                    "领域包 {} 要求 {}@{}，实际为 {}",
                    id,
                    dep_id,
                    range,
                    dep_pkg.manifest.version
                );
            }
        }
    }
    seen.insert(id);
    out.push(package);
    Ok(())
}

/// `common-credit@^1.0` -> ("common-credit", Some("^1.0"))
fn parse_dependency(raw: &str) -> anyhow::Result<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("领域包依赖声明为空");
    }
    match trimmed.split_once('@') {
        Some((id, range)) if !id.trim().is_empty() && !range.trim().is_empty() => {
            Ok((id.trim().to_string(), Some(range.trim().to_string())))
        }
        Some((id, _)) => Ok((id.trim().to_string(), None)),
        None => Ok((trimmed.to_string(), None)),
    }
}

fn parse_semver(value: &str) -> Option<(u64, u64, u64)> {
    let core = value.trim();
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let major = parts[0].parse().ok()?;
    let minor = parts[1].parse().ok()?;
    let patch = parts.get(2).and_then(|p| p.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

pub fn version_satisfies(actual: &str, range: &str) -> bool {
    let Some((a_major, a_minor, a_patch)) = parse_semver(actual) else {
        return false;
    };
    let range = range.trim();
    for (prefix, cmp) in [("^", 0), (">=", 1), ("<=", 2), ("=", 3), ("", 4)] {
        if let Some(rest) = range.strip_prefix(prefix) {
            let Some((r_major, r_minor, r_patch)) = parse_semver(rest.trim()) else {
                return false;
            };
            return match cmp {
                // Caret: same major, and not lower than the requested version.
                0 => a_major == r_major && (a_minor, a_patch) >= (r_minor, r_patch),
                1 => (a_major, a_minor, a_patch) >= (r_major, r_minor, r_patch),
                2 => (a_major, a_minor, a_patch) <= (r_major, r_minor, r_patch),
                3 => (a_major, a_minor, a_patch) == (r_major, r_minor, r_patch),
                _ => (a_major, a_minor, a_patch) == (r_major, r_minor, r_patch),
            };
        }
    }
    false
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposeSummary {
    pub packages: Vec<PackageRef>,
    pub knowledge_count: usize,
    pub rule_count: usize,
    pub issue_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn repo_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .to_path_buf()
    }

    #[test]
    fn repo_packages_lint_clean_and_replay() {
        for id in ["photovoltaic-credit", "battery-storage"] {
            let packages = load_package_dir(&repo_root(), id).expect("load package");
            assert!(
                packages.len() >= 3,
                "{} must compose common+family+plugin",
                id
            );
            let composed = manifest::compose(&packages);
            let known = std::collections::BTreeSet::new();
            let issues = manifest::lint(&composed, &known);
            let errors: Vec<_> = issues.iter().filter(|i| i.is_error()).collect();
            assert!(errors.is_empty(), "{} lint errors: {:?}", id, errors);
            assert!(!composed.rules.is_empty(), "{} has no rules", id);
            assert!(!composed.knowledge.is_empty(), "{} has no knowledge", id);

            let fixtures: Vec<_> = packages.iter().flat_map(|p| p.fixtures.clone()).collect();
            assert!(!fixtures.is_empty(), "{} has no fixtures", id);
            let reports = replay::replay(&fixtures, &composed.rules);
            let failed: Vec<_> = reports
                .iter()
                .flat_map(|r| r.results.iter())
                .filter(|r| !r.ok)
                .collect();
            assert!(failed.is_empty(), "{} replay failures: {:?}", id, failed);
        }
    }

    #[test]
    fn photovoltaic_rules_do_not_leak_into_battery_package() {
        let pv = manifest::compose(&load_package_dir(&repo_root(), "photovoltaic-credit").unwrap());
        let battery =
            manifest::compose(&load_package_dir(&repo_root(), "battery-storage").unwrap());
        assert!(pv.rules.iter().any(|r| r.id.contains("PV")));
        assert!(
            !battery.rules.iter().any(|r| r.id.contains("-PV-")),
            "photovoltaic plugin must not leak into the battery plugin"
        );
        // both plugins inherit the common layer
        for rule in [
            "K-RULE-FIN-EBITDA",
            "K-RULE-MET-DEBT",
            "K-ASSERT-EVD-LOCATOR",
        ] {
            assert!(pv.rules.iter().any(|r| r.id == rule), "pv missing {}", rule);
            assert!(
                battery.rules.iter().any(|r| r.id == rule),
                "battery missing {}",
                rule
            );
        }
    }
}

/// Lint an already-resolved scenario definition (import, sync, draft apply).
/// Uses the same rule checks as package installation, minus the metric contract
/// (metrics are declared by packages, not by the resolved editable definition).
pub fn lint_resolved(
    editable: &crate::scenario::schema::EditableScenario,
    known_roles: &std::collections::BTreeSet<String>,
) -> Vec<LintIssue> {
    let knowledge = &editable.knowledge;
    let rules = &editable.rules;
    let sections = &editable.delivery.sections;
    let template = &editable.delivery.template;
    let mut metrics = editable.domain_metrics.clone();
    if metrics.is_empty() {
        for obligation in &editable.delivery.obligations {
            for id in &obligation.metrics {
                metrics.insert(
                    id.clone(),
                    manifest::MetricDef {
                        id: id.clone(),
                        ..Default::default()
                    },
                );
            }
        }
        if let Some(policy) = &editable.delivery.decision_policy {
            for gate in &policy.gates {
                metrics.insert(
                    gate.metric.clone(),
                    manifest::MetricDef {
                        id: gate.metric.clone(),
                        unit: gate.unit.clone(),
                        ..Default::default()
                    },
                );
            }
        }
    }
    let composed = ComposedPackage {
        metrics,
        build_report: editable.build_report.clone(),
        report_shape: editable.delivery.report_shape.clone(),
        knowledge: knowledge
            .iter()
            .map(|entry| KnowledgeEntry {
                id: entry.id.clone(),
                title: entry.title.clone(),
                text: entry.text.clone(),
                kind: entry.kind.clone(),
                roles: entry.roles.clone(),
                authority: entry.authority.clone(),
                status: entry.status.clone(),
                as_of: entry.as_of.clone(),
                source_ref: entry.source_ref.clone(),
                package_id: entry.package_id.clone(),
                file: String::new(),
            })
            .collect(),
        rules: rules.to_vec(),
        delivery: Some(ComposedDelivery {
            obligations: editable.delivery.obligations.clone(),
            decision_policy: editable.delivery.decision_policy.clone(),
            completion_target: editable.delivery.completion_target.clone(),
            template_text: template.to_string(),
            sections: sections
                .iter()
                .map(|section| SectionBind {
                    key: section.key.clone(),
                    title: section.title.clone(),
                    findings: section.bind_findings.clone(),
                    roles: section.bind_roles.clone(),
                    required: section.required,
                    required_headings: section.required_headings.clone(),
                    required_tables: section.required_tables.clone(),
                    require_table: section.require_table,
                    require_chart: section.require_chart,
                    gap_section: section.gap_section,
                })
                .collect(),
            package_id: String::new(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let issues = lint_with(
        &composed,
        known_roles,
        LintOptions {
            check_metric_contract: !editable.domain_metrics.is_empty(),
        },
    );

    issues
}

#[cfg(test)]
mod dependency_tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;

    fn write_package(root: &Path, id: &str, requires: &[&str], version: &str) -> PathBuf {
        let dir = root.join("packages").join(id);
        fs::create_dir_all(&dir).unwrap();
        let mut file = fs::File::create(dir.join("package.yaml")).unwrap();
        let req = if requires.is_empty() {
            String::new()
        } else {
            format!(
                "requires:\n  packages: [{}]\n",
                requires
                    .iter()
                    .map(|d| format!("\"{}\"", d))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        write!(
            file,
            "id: {}\nversion: {}\n{}assets: {{}}\n",
            id, version, req
        )
        .unwrap();
        dir
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("af-deps-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_dependency_is_an_error() {
        let root = temp_root("missing");
        write_package(&root, "a", &["does-not-exist@^1.0"], "1.0.0");
        let error = load_package_dir(&root, "a").unwrap_err().to_string();
        assert!(error.contains("不存在"), "{error}");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn version_range_is_enforced() {
        let root = temp_root("version");
        write_package(&root, "base", &[], "1.0.0");
        write_package(&root, "a", &["base@^2.0"], "1.0.0");
        let error = load_package_dir(&root, "a").unwrap_err().to_string();
        assert!(error.contains("要求 base@^2.0"), "{error}");

        write_package(&root, "ok", &["base@^1.0"], "1.0.0");
        assert!(load_package_dir(&root, "ok").is_ok());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn dependency_cycle_is_an_error() {
        let root = temp_root("cycle");
        write_package(&root, "a", &["b@^1.0"], "1.0.0");
        write_package(&root, "b", &["a@^1.0"], "1.0.0");
        let error = load_package_dir(&root, "a").unwrap_err().to_string();
        assert!(error.contains("循环") || error.contains("层级"), "{error}");
        fs::remove_dir_all(&root).ok();
    }
}

#[cfg(test)]
mod authority_policy_tests {
    use super::*;
    use std::path::Path;

    fn repo_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .to_path_buf()
    }

    #[test]
    fn package_supplies_the_authority_policy() {
        let packages = load_package_dir(&repo_root(), "photovoltaic-credit").unwrap();
        let composed = manifest::compose(&packages);
        let policy = composed
            .authority
            .as_ref()
            .expect("common-credit must provide authority/authority.yaml");
        assert!(policy.primary_hosts.iter().any(|h| h == "sse.com.cn"));
        assert!(policy.non_evidence_hosts.iter().any(|h| h == "xueqiu.com"));
        assert_eq!(policy.material_default, "C");

        // The policy is data: classification follows it, not the code.
        let mut custom = policy.clone();
        custom.primary_hosts.push("bank.example.com".into());
        assert_eq!(
            crate::source::authority_with(
                &custom,
                "web_source",
                &serde_json::json!({ "url": "https://bank.example.com/report" }),
                ""
            ),
            "A"
        );
        assert_eq!(
            crate::source::authority_with(
                policy,
                "web_source",
                &serde_json::json!({ "url": "https://bank.example.com/report" }),
                ""
            ),
            "B"
        );
    }
}
