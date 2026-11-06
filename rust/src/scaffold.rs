//! Scaffold a new vertical scenario from an existing template.
//!
//! Used by `af-server --new-scenario=<id> --name="<中文名称>"`. The template
//! (default `scenarios/tender-bid`) is copied, the scenario id is rewritten and
//! the role → tool snippet for `deploy/af.config.yaml` is printed.

use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// Copy `from` to `to` and rewrite the scenario id in `scenario.yaml`.
pub fn scaffold(from: &Path, to: &Path, id: &str, force: bool) -> Result<()> {
    if !from.exists() {
        bail!("source scenario not found: {}", from.display());
    }
    if to.exists() && !force {
        bail!(
            "target already exists: {} (use --force to overwrite)",
            to.display()
        );
    }
    if to.exists() {
        fs::remove_dir_all(to).with_context(|| format!("remove {}", to.display()))?;
    }
    copy_dir(from, to)?;

    let scenario_path = to.join("scenario.yaml");
    let text = fs::read_to_string(&scenario_path)
        .with_context(|| format!("read {}", scenario_path.display()))?;
    let mut replaced = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        if !replaced && line.starts_with("id:") {
            lines.push(format!("id: {id}"));
            replaced = true;
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.insert(0, format!("id: {id}"));
    }
    let mut updated = lines.join("\n");
    updated.push('\n');
    fs::write(&scenario_path, updated)
        .with_context(|| format!("write {}", scenario_path.display()))?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).with_context(|| format!("create {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("read dir {}", from.display()))? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let meta = entry.metadata()?;
        if meta.is_dir() {
            copy_dir(&src, &dst)?;
        } else if meta.is_file() {
            fs::copy(&src, &dst)
                .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
        }
    }
    Ok(())
}

/// Print the `policies.roleTools` snippet for the scaffolded scenario.
pub fn print_role_tools(scenario: &crate::scenario::Scenario, out_dir: &Path) {
    println!("\n✔ scaffolded {}", out_dir.display());
    println!("\n1) 修改 prompts/、knowledge/、templates/、samples/ 和 scenario.yaml。");
    println!("2) 在 deploy/af.config.yaml 的 policies.roleTools 增加这些角色：\n");
    let mut roles: Vec<_> = scenario.roles.iter().collect();
    roles.sort_by(|a, b| a.0.cmp(b.0));
    for (role, decl) in roles {
        if role == "main" {
            continue;
        }
        println!("    {role}:");
        for tool in &decl.tools {
            println!("      - {tool}");
        }
    }
    println!("\n3) 校验：");
    println!("   af-server --validate --config deploy/af.config.yaml");
    println!("\n4) 修改 deploy/af.config.yaml 的 scenario.dir 为新目录，重启 AF；");
    println!("   已有任务继续使用旧快照，不会被改写。");
}

/// Resolve `scenarios/<id>` under the repository root.
pub fn scenario_out_dir(repo_root: &Path, id: &str) -> PathBuf {
    repo_root.join("scenarios").join(id)
}
