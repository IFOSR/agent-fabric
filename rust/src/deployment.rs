//! Build-time customer payload assembly. Does not open or migrate a data directory.
use anyhow::{bail, Context, Result};
use std::path::Path;

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if entry.file_name() == ".DS_Store" {
            continue;
        }
        if kind.is_symlink() {
            bail!("交付目录不能包含符号链接：{}", entry.path().display());
        }
        if kind.is_dir() {
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Preserve original asset bytes and package identities. The payload contains
/// only the chosen scenario and its transitive package dependencies, no live DB.
pub fn bundle(config: &crate::config::Config, output: &Path) -> Result<serde_json::Value> {
    let scenario = crate::scenario::load_scenario(&config.scenario_dir)?;
    let (packages, composed) =
        crate::domain::load_and_compose(&scenario.root, &scenario.domain_packages)?;
    if output.exists() {
        bail!("交付目录已存在，拒绝覆盖：{}", output.display());
    }
    let safe_id = |id: &str| {
        !id.is_empty()
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    };
    if !safe_id(&scenario.id) || packages.iter().any(|p| !safe_id(&p.manifest.id)) {
        bail!("交付标识只能含字母、数字、下划线和短横线");
    }
    // Resolve references by id in the delivered packages directory, never retain host paths.
    for reference in &scenario.domain_packages {
        if !packages.iter().any(|p| p.manifest.id == *reference) {
            bail!("可移植交付须在 domainPackages 中使用包 ID：{}", reference);
        }
    }
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    if parent.starts_with(&scenario.root) || packages.iter().any(|p| parent.starts_with(&p.dir)) {
        bail!("交付目录不能位于源资产目录内");
    }
    let stage = parent.join(format!(".af-bundle-{}", uuid::Uuid::new_v4()));
    let result = (|| -> Result<serde_json::Value> {
        let scenario_rel = format!("scenarios/{}", scenario.id);
        copy_tree(&scenario.root, &stage.join(&scenario_rel))?;
        for p in &packages {
            copy_tree(&p.dir, &stage.join("packages").join(&p.manifest.id))?;
        }
        let mut hashes = std::collections::BTreeMap::new();
        fn hash_files(
            base: &Path,
            dir: &Path,
            out: &mut std::collections::BTreeMap<String, String>,
        ) -> Result<()> {
            use sha2::{Digest, Sha256};
            for e in std::fs::read_dir(dir)? {
                let p = e?.path();
                if p.is_dir() {
                    hash_files(base, &p, out)?;
                } else {
                    out.insert(
                        p.strip_prefix(base)?.to_string_lossy().into_owned(),
                        format!("sha256:{:x}", Sha256::digest(std::fs::read(&p)?)),
                    );
                }
            }
            Ok(())
        }
        hash_files(&stage, &stage, &mut hashes)?;
        let manifest = serde_json::json!({"bundleVersion":1,"adapterApiVersion":1,
            "implementation":crate::composition::implementation(),"scenarioDir":scenario_rel,
            "scenarioId":scenario.id,"scenarioDigest":scenario.digest,
            "packages":composed.packages,"files":hashes,
            "businessValidation":"not certified by packaging; validate and review before activation"});
        std::fs::write(
            stage.join("deployment.json"),
            serde_json::to_vec_pretty(&manifest)?,
        )?;
        std::fs::write(stage.join("README.txt"),"此目录只包含领域资产。按 deployment.json 校验文件及实现版本。部署方配置 AF_SCENARIO_DIR 指向 scenarioDir；模型、凭据、用户和业务数据单独提供。打包不代表业务规则已经通过校验。\n")?;
        std::fs::rename(&stage, output).context("publish bundle")?;
        Ok(manifest)
    })();
    if stage.exists() {
        let _ = std::fs::remove_dir_all(stage);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundle_selects_only_dependencies_preserves_bytes_and_never_overwrites() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let config = crate::config::load_config(
            Some(root.join("deploy/af.config.yaml").to_str().unwrap()),
            None,
        )
        .unwrap();
        let dest = std::env::temp_dir().join(format!("af-bundle-test-{}", uuid::Uuid::new_v4()));
        let manifest = bundle(&config, &dest).unwrap();
        let scenario =
            crate::scenario::load_scenario(&dest.join(manifest["scenarioDir"].as_str().unwrap()))
                .unwrap();
        assert_eq!(scenario.digest, manifest["scenarioDigest"]);
        let (packages, _) =
            crate::domain::load_and_compose(&scenario.root, &scenario.domain_packages).unwrap();
        assert_eq!(
            packages.len(),
            manifest["packages"].as_array().unwrap().len()
        );
        for package in packages {
            assert!(manifest["packages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == package.manifest.id && p["digest"] == package.digest));
        }
        assert!(!dest.join("packages/food-cold-chain").exists());
        assert!(!dest.join("scenarios/tender-bid").exists());
        assert!(!dest.join("var-rust").exists());
        assert!(bundle(&config, &dest).is_err());
        std::fs::remove_dir_all(dest).unwrap();
    }
}
