pub mod builder;
pub mod decisions;
pub mod review;
pub mod schema;
pub mod service;
pub mod sources;

pub use service::{ApplyCommand, ScenarioService};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RoleDecl {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// When this role should be delegated to. Read from the scenario asset so the
    /// runtime catalog carries a reviewable responsibility list.
    #[serde(default)]
    pub when_to_use: Option<String>,
    #[serde(default)]
    pub model_profile: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub allowed_material_scopes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointDecl {
    pub id: String,
    pub title: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    pub fact_key: String,
    #[serde(default = "default_true")]
    pub required: bool,
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioLimits {
    #[serde(default = "default_parallel")]
    pub max_parallel_children: u32,
}
fn default_parallel() -> u32 {
    10
}

#[derive(Debug, Clone)]
pub struct Scenario {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub snapshot_id: String,
    pub root: PathBuf,
    pub manifest: Value,
    pub roles: HashMap<String, RoleDecl>,
    pub approval_required: Vec<String>,
    pub checkpoints: Vec<CheckpointDecl>,
    #[allow(dead_code)]
    pub report_template: String,
    pub template_text: String,
    #[allow(dead_code)]
    pub limits: ScenarioLimits,
    /// domain packages composed at build time (scenario- or repo-relative)
    pub domain_packages: Vec<String>,
}

fn hash_dir(root: &Path) -> Result<String> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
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
                walk(base, &path, out)?;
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
    walk(root, root, &mut files)?;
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

pub fn load_scenario(dir: &Path) -> Result<Scenario> {
    let manifest_path = dir.join("scenario.yaml");
    let text = fs::read_to_string(&manifest_path)
        .with_context(|| format!("read scenario manifest {}", manifest_path.display()))?;
    let raw: serde_yaml::Value = serde_yaml::from_str(&text).context("parse scenario.yaml")?;
    let manifest: Value = serde_json::to_value(&raw).context("scenario yaml -> json")?;

    let roles_value = manifest.get("roles").cloned().unwrap_or_else(|| json!({}));
    let roles: HashMap<String, RoleDecl> =
        serde_json::from_value(roles_value).context("scenario roles")?;
    if !roles.contains_key("main") {
        bail!("scenario roles.main is required");
    }
    let id = manifest
        .get("id")
        .and_then(Value::as_str)
        .context("scenario id is required")?
        .to_string();
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.0.0")
        .to_string();
    let approval_required = manifest
        .get("approvalRequired")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let checkpoints: Vec<CheckpointDecl> = manifest
        .get("checkpoints")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .context("scenario checkpoints")?
        .unwrap_or_default();
    let limits: ScenarioLimits = manifest
        .get("limits")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .context("scenario limits")?
        .unwrap_or_default();
    let report_template = manifest
        .get("reportTemplate")
        .and_then(Value::as_str)
        .unwrap_or("templates/report.md")
        .to_string();
    let template_text = fs::read_to_string(dir.join(&report_template)).unwrap_or_default();

    let digest = hash_dir(dir)?;
    let snapshot_id = format!("scn_{}", &digest[..16]);
    let domain_packages = manifest
        .get("domainPackages")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(Scenario {
        id,
        version,
        digest,
        snapshot_id,
        root: dir.to_path_buf(),
        manifest,
        roles,
        approval_required,
        checkpoints,
        report_template,
        template_text,
        limits,
        domain_packages,
    })
}

impl Scenario {
    /// Report disclaimer / delivery note declared by the scenario or its domain package.
    pub fn delivery_summary(&self) -> String {
        self.manifest
            .get("deliverySummary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    pub fn materialize(&self, task_dir: &Path) -> Result<String> {
        let rel = format!("snapshots/{}", self.snapshot_id);
        let dest = task_dir.join(&rel);
        if !dest.exists() {
            copy_dir_all(&self.root, &dest)?;
        }
        Ok(rel)
    }

    pub fn role_tools(
        &self,
        role: &str,
        policy_tools: &HashMap<String, Vec<String>>,
    ) -> Vec<String> {
        let role_decl = self.roles.get(role);
        let declared = role_decl.map(|r| r.tools.clone()).unwrap_or_default();
        let granted = policy_tools
            .get(role)
            .cloned()
            .unwrap_or_else(|| declared.clone());
        // Effective permission is the intersection: scenario can only narrow.
        if declared.is_empty() {
            granted
        } else if granted.is_empty() {
            declared
        } else {
            declared
                .iter()
                .filter(|tool| granted.contains(tool))
                .cloned()
                .collect()
        }
    }

    pub fn role_ids(&self) -> Vec<String> {
        let mut roles: Vec<String> = self.roles.keys().cloned().collect();
        roles.sort();
        roles
    }
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    let mut entries: Vec<_> = fs::read_dir(src)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&from, &to)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Parse report template headings such as `## 一、财务质量与偿债能力 {#financial}`.
pub fn template_sections(template: &str) -> Vec<(String, String)> {
    let mut anchored = Vec::new();
    let mut unanchored = Vec::new();
    for line in template.lines() {
        let trimmed = line.trim();
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if hashes == 0 || hashes > 6 || !trimmed[hashes..].starts_with(' ') {
            continue;
        }
        let title = trimmed.trim_start_matches('#').trim().to_string();
        if let Some(start) = title.find("{#") {
            if let Some(end) = title[start..].find('}') {
                let key = title[start + 2..start + end].to_string();
                let clean = title[..start].trim().to_string();
                anchored.push((key, clean));
            }
            continue;
        }
        if hashes == 2 {
            unanchored.push((title.clone(), title));
        }
    }
    // A reader-facing template may anchor only the work sections and leave the
    // chapter headings (for example 三、分项分析) unanchored. When any explicit
    // anchor exists, anchors define the delivery sections at whatever heading
    // level they appear; otherwise fall back to plain H2 chapters.
    let out = if anchored.is_empty() { unanchored } else { anchored };
    if out.is_empty() {
        vec![("content".into(), "报告正文".into())]
    } else {
        out
    }
}

pub fn digest_text(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn digest_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_template_section_keys() {
        let template = "# 报告\n\n## 一、标的主体与股权治理 {#subject}\n\n## 二、行业与竞争格局 {#industry}\n\n## 七、待核实事项与材料缺口 {#missing}\n";
        let sections = template_sections(template);
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].0, "subject");
        assert_eq!(sections[0].1, "一、标的主体与股权治理");
        assert_eq!(sections[2].0, "missing");
    }

    #[test]
    fn anchors_at_subsection_level_define_work_sections() {
        let template = "# 报告\n\n## 一、客户概要 {#subject}\n\n## 三、分项分析\n\n### （一）行业风险 {#industry}\n\n### （二）合规准入 {#risk}\n\n## 附件\n\n### 附件二：待补验事项 {#missing}\n";
        let sections = template_sections(template);
        let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, vec!["subject", "industry", "risk", "missing"]);
        // Unanchored chapter headings are structure, not delivery units.
        assert!(!keys.contains(&"三、分项分析"));
        assert!(!keys.contains(&"附件"));
    }

    #[test]
    fn unanchored_template_falls_back_to_h2_chapters() {
        let template = "# 报告\n\n## 一、客户概要\n\n## 二、风险评价\n";
        let sections = template_sections(template);
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].0, "一、客户概要");
        assert_eq!(sections[1].0, "二、风险评价");
    }

    #[test]
    fn digest_is_stable_and_content_sensitive() {
        let a = digest_text("hello");
        let b = digest_text("hello");
        let c = digest_text("hello!");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }
}
