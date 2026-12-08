mod api;
mod answer_presentation;
mod assurance;
mod audit;
mod audit_view;
mod auth;
mod calculation;
mod candidate;
mod config;
mod composition;
mod deployment;
mod verticals;
mod db;
mod decision;
mod deletion;
mod delivery;
mod delivery_eligibility;
mod delivery_view;
mod dispatch;
mod execution_history;
mod intent;
mod domain;
mod error;
mod materials;
mod materials_view;
mod models;
mod pdf;
mod pdf_text;
mod rag;
mod real;
mod report;
mod report_shape;
mod rounds;
mod runtime;
mod scaffold;
mod scenario;
mod settings;
mod snapshot;
mod source;
mod store;
mod task_contract;
mod web;

use anyhow::{Context, Result};
use clap_lite::Args;
use runtime::AppState;
use std::fs::{File, OpenOptions};
use std::net::SocketAddr;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

fn packages_root(repo_root: &std::path::Path) -> std::path::PathBuf {
    if repo_root.join("packages").is_dir() {
        return repo_root.to_path_buf();
    }
    repo_root
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| repo_root.to_path_buf())
}

fn domain_lint(repo_root: &std::path::Path, target: &str) -> Result<()> {
    let repo_root = packages_root(repo_root);
    let packages = domain::load_package_dir(&repo_root, target)?;
    let composed = domain::compose(&packages);
    // CLI lint cannot know the scenario role ids; role checks run at import time.
    let known: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let issues = domain::lint(&composed, &known);
    println!(
        "domain lint: {} package(s), {} knowledge, {} rule(s), {} fixture(s)",
        composed.packages.len(),
        composed.knowledge.len(),
        composed.rules.len(),
        composed.fixtures.len()
    );
    for package in &composed.packages {
        println!(
            "  - {}@{} digest={} layers={:?}",
            package.id,
            package.version,
            &package.digest[..12.min(package.digest.len())],
            package.layers
        );
    }
    let errors = issues.iter().filter(|i| i.is_error()).count();
    for issue in &issues {
        println!(
            "[{}] {} {}：{}",
            issue.severity, issue.code, issue.pointer, issue.message
        );
    }
    if errors > 0 {
        anyhow::bail!("{} error(s) in domain package", errors);
    }
    println!("domain lint OK ({} warning(s))", issues.len());
    Ok(())
}

fn domain_replay(repo_root: &std::path::Path, target: &str) -> Result<()> {
    let repo_root = packages_root(repo_root);
    let packages = domain::load_package_dir(&repo_root, target)?;
    let composed = domain::compose(&packages);
    let fixtures: Vec<domain::LoadedFixture> =
        packages.iter().flat_map(|p| p.fixtures.clone()).collect();
    if fixtures.is_empty() {
        anyhow::bail!("domain package has no fixtures: {}", target);
    }
    let reports = domain::replay(&fixtures, &composed.rules);
    let mut failed = 0usize;
    let mut not_ok = 0usize;
    for report in &reports {
        println!(
            "case {}: {} passed, {} failed{}",
            report.case,
            report.passed,
            report.failed,
            if report.ok() { " ✔" } else { " ✘" }
        );
        if !report.ok() {
            not_ok += 1;
        }
        for result in &report.results {
            if !result.ok {
                failed += 1;
                println!(
                    "  ✘ {} expected={} actual={} {}",
                    result.rule_id,
                    result.expected,
                    result.actual,
                    result.message.clone().unwrap_or_default()
                );
            }
        }
        if !report.uncovered.is_empty() && !report.allow_uncovered {
            println!(
                "  ✘ 未覆盖的阻断规则：{}（fixture 必须覆盖，或显式 allowUncovered）",
                report.uncovered.join("、")
            );
        }
    }
    if failed > 0 {
        anyhow::bail!("{} replay mismatch(es)", failed);
    }
    if not_ok > 0 {
        anyhow::bail!(
            "{} fixture(s) incomplete: empty expectations or uncovered blocking rules",
            not_ok
        );
    }
    println!("domain replay OK");
    Ok(())
}

/// Exercise the real import/publication path in a disposable workspace.
/// Validation must never activate a revision in the user's data directory.
fn validate_scenario_build(config: &config::Config) -> Result<()> {
    let validation_dir = std::env::temp_dir().join(format!("af-build-check-{}", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut isolated = config.clone();
        isolated.data_dir = validation_dir.clone();
        let db = db::Db::open(&validation_dir.join("db/af.sqlite"))?;
        let service = scenario::ScenarioService::new(
            std::sync::Arc::new(isolated), db,
            std::sync::Arc::new(store::BlobStore::new(&validation_dir)));
        service.bootstrap().map_err(|e| anyhow::anyhow!("{}", e.message))?;
        let (_, editable) = service.current_editable()
            .map_err(|e| anyhow::anyhow!("{}", e.message))?
            .context("scenario did not produce a revision")?;
        let validation = service.validate(&editable);
        if validation["ok"] != true {
            anyhow::bail!("scenario build validation failed: {}", validation);
        }
        Ok(())
    })();
    if validation_dir.exists() {
        std::fs::remove_dir_all(&validation_dir).context("remove validation workspace")?;
    }
    result
}

mod clap_lite {
    #[derive(Debug, Default)]
    pub struct Args {
        pub config: Option<String>,
        pub data_dir: Option<String>,
        pub port: Option<u16>,
        pub validate_only: bool,
        pub bundle_dir: Option<String>,
        pub help: bool,
        pub new_scenario: Option<String>,
        pub name: Option<String>,
        pub from: Option<String>,
        pub force: bool,
        pub domain_lint: Option<String>,
        pub domain_replay: Option<String>,
        pub sync_packages: bool,
        pub packages: Option<String>,
        pub check: bool,
        pub repair: bool,
    }

    impl Args {
        pub fn parse() -> Self {
            let mut out = Args::default();
            let mut args = std::env::args().skip(1);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--config" | "-c" => out.config = args.next(),
                    "--data-dir" => out.data_dir = args.next(),
                    "--port" | "-p" => out.port = args.next().and_then(|v| v.parse().ok()),
                    "--validate" => out.validate_only = true,
                    "--bundle" => out.bundle_dir = args.next(),
                    "--help" | "-h" => out.help = true,
                    other if other.starts_with("--config=") => {
                        out.config = Some(other["--config=".len()..].to_string())
                    }
                    other if other.starts_with("--data-dir=") => {
                        out.data_dir = Some(other["--data-dir=".len()..].to_string())
                    }
                    other if other.starts_with("--new-scenario=") => {
                        out.new_scenario = Some(other["--new-scenario=".len()..].to_string())
                    }
                    other if other.starts_with("--name=") => {
                        out.name = Some(other["--name=".len()..].to_string())
                    }
                    other if other.starts_with("--from=") => {
                        out.from = Some(other["--from=".len()..].to_string())
                    }
                    other if other.starts_with("--port=") => {
                        out.port = other["--port=".len()..].parse().ok()
                    }
                    "--sync-packages" => out.sync_packages = true,
                    "--check" => out.check = true,
                    "--repair" => out.repair = true,
                    "--packages" => out.packages = args.next(),
                    other if other.starts_with("--packages=") => {
                        out.packages = Some(other["--packages=".len()..].to_string())
                    }
                    other if other.starts_with("--domain-lint=") => {
                        out.domain_lint = Some(other["--domain-lint=".len()..].to_string())
                    }
                    other if other.starts_with("--domain-replay=") => {
                        out.domain_replay = Some(other["--domain-replay=".len()..].to_string())
                    }
                    _ => {}
                }
            }
            out
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if args.help {
        println!(
            "af-server (Rust rewrite)\n\n\
             Usage: af-server [--config deploy/af.config.yaml] [--data-dir var-rust] [--port 8901] [--validate] [--bundle OUTPUT_DIR]\n\n\
             The server exposes the same REST/SSE API as the TypeScript AF server and serves the built workbench."
        );
        return Ok(());
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .compact()
        .init();

    if let Some(target) = args.domain_lint.as_deref() {
        let repo_root = config::find_repo_root(std::path::Path::new("."));
        return domain_lint(&repo_root, target);
    }
    if let Some(target) = args.domain_replay.as_deref() {
        let repo_root = config::find_repo_root(std::path::Path::new("."));
        return domain_replay(&repo_root, target);
    }
    if let Some(id) = args.new_scenario.as_deref() {
        let repo_root = config::find_repo_root(std::path::Path::new("."));
        // A generic framework has no business scenario to copy by default.
        // Operators name the template explicitly (or start from an export).
        let from = args.from.as_deref().map(PathBuf::from).ok_or_else(|| {
            anyhow::anyhow!(
                "--new-scenario requires --from <template-dir>; there is no built-in business template"
            )
        })?;
        let out = scaffold::scenario_out_dir(&repo_root, id);
        scaffold::scaffold(&from, &out, id, args.force)?;
        let scenario = scenario::load_scenario(&out)?;
        scaffold::print_role_tools(&scenario, &out);
        return Ok(());
    }

    let mut config = config::load_config(args.config.as_deref(), args.data_dir.as_deref())?;
    if args.check {
        return run_check(&config);
    }
    if args.repair {
        // Explicit operator repair: open the workspace (which already resumes
        // pending deletion manifests), then reconcile every REVIEWING task in
        // its own transaction so one broken task is reported, not fatal.
        let state = AppState::new(config.clone()).context("initialize AF services")?;
        crate::runtime::reconcile_reviewing_deliveries_isolated(&state.db)?;
        println!("delivery reconciliation finished for {}", config.data_dir.display());
        return Ok(());
    }
    if let Some(output) = args.bundle_dir.as_deref() {
        let manifest = deployment::bundle(&config, std::path::Path::new(output))?;
        println!("{}", serde_json::to_string_pretty(&manifest)?);
        return Ok(());
    }
    if let Some(port) = args.port {
        config.http.port = port;
    }
    if args.sync_packages {
        let _instance_lock = lock_data_dir(&config.data_dir)?;
        let state = AppState::new(config.clone()).context("initialize AF services")?;
        let references: Vec<String> = match args.packages.as_deref() {
            Some(list) => list
                .split(',')
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect(),
            None => scenario::load_scenario(&config.scenario_dir)
                .map(|scenario| scenario.domain_packages.clone())
                .unwrap_or_default(),
        };
        let summary = state
            .scenarios
            .sync_packages(&references)
            .map_err(|err| anyhow::anyhow!(err.message))?;
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    let scenario = scenario::load_scenario(&config.scenario_dir);
    if args.validate_only {
        let scenario = scenario.context("scenario directory required for --validate")?;
        validate_scenario_build(&config)?;
        println!("scenario build valid: {}@{} (assets, roles, fixtures and publication checks passed)",
            scenario.id, scenario.version);
        return Ok(());
    }
    match &scenario {
        Ok(scenario) => tracing::info!(
            scenario = %scenario.id,
            version = %scenario.version,
            digest = %scenario.digest,
            root = %scenario.root.display(),
            "legacy scenario directory available as import source"
        ),
        Err(err) => tracing::info!(
            dir = %config.scenario_dir.display(),
            reason = %err,
            "no business scenario directory; starting with an uninitialized workspace"
        ),
    }

    let _instance_lock = lock_data_dir(&config.data_dir)?;
    let state = AppState::new(config.clone()).context("initialize AF services")?;
    state.start_supervisor();
    let router = api::router(state);
    let addr: SocketAddr = format!("{}:{}", config.http.host, config.http.port)
        .parse()
        .context("invalid bind address")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("bind {}", addr))?;
    if cfg!(debug_assertions) {
        tracing::warn!("af-server is running a debug (unoptimized) build; use `cargo build --release` for production performance");
    }
    tracing::info!(
        address = %addr,
        data_dir = %config.data_dir.display(),
        workbench = %config.workbench_dist.display(),
        engine = "rust",
        "AF server listening"
    );
    println!(
        "AF (Rust) listening on http://{}  data={}  scenario={}",
        addr,
        config.data_dir.display(),
        config.scenario_dir.display()
    );
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown signal received");
        })
        .await
        .context("serve")?;
    Ok(())
}

/// Read-only preflight: report tasks the startup repair would touch, without
/// mutating the workspace.
fn run_check(config: &config::Config) -> Result<()> {
    let db = db::Db::open(&config.data_dir.join("db").join("af.sqlite"))?;
    let tasks = db.read(|conn| {
        db::get_all_json(
            conn,
            "SELECT t.id, t.status FROM tasks t
              WHERE t.status='REVIEWING'
                AND EXISTS (SELECT 1 FROM deliverables d
                             WHERE d.task_id=t.id AND d.status IN ('READY','DELIVERED','NEEDS_REVIEW'))
              ORDER BY t.id",
            [],
        )
    })?;
    println!(
        "{} reviewing task(s) with deliverables in {}",
        tasks.len(),
        config.data_dir.display()
    );
    for task in &tasks {
        println!("  {}", task["id"].as_str().unwrap_or(""));
    }
    Ok(())
}

fn lock_data_dir(data_dir: &std::path::Path) -> Result<File> {
    std::fs::create_dir_all(data_dir)?;
    let lock_path = data_dir.join("af-server.lock");
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open AF data directory lock {}", lock_path.display()))?;
    lock.try_lock().with_context(|| {
        format!(
            "another AF server already owns data directory {}; SQLite-backed workspaces require one server process",
            data_dir.display()
        )
    })?;
    Ok(lock)
}

#[cfg(test)]
mod data_dir_lock_tests {
    use super::lock_data_dir;

    #[test]
    fn only_one_server_can_own_a_data_directory() {
        let dir = std::env::temp_dir().join(format!(
            "af-server-lock-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let first = lock_data_dir(&dir).unwrap();
        assert!(lock_data_dir(&dir).is_err());
        drop(first);
        assert!(lock_data_dir(&dir).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod architecture_equivalence_tests;
