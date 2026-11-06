mod api;
mod audit;
mod auth;
mod config;
mod db;
mod error;
mod materials;
mod models;
mod pdf;
mod real;
mod report;
mod scaffold;
mod scenario;
mod settings;
mod simulation;
mod snapshot;
mod store;
mod web;

use anyhow::{Context, Result};
use clap_lite::Args;
use simulation::AppState;
use std::net::SocketAddr;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

mod clap_lite {
    #[derive(Debug, Default)]
    pub struct Args {
        pub config: Option<String>,
        pub data_dir: Option<String>,
        pub port: Option<u16>,
        pub validate_only: bool,
        pub help: bool,
        pub new_scenario: Option<String>,
        pub name: Option<String>,
        pub from: Option<String>,
        pub force: bool,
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
             Usage: af-server [--config deploy/af.config.yaml] [--data-dir var-rust] [--port 8901] [--validate]\n\n\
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

    if let Some(id) = args.new_scenario.as_deref() {
        let repo_root = config::find_repo_root(std::path::Path::new("."));
        let from = args
            .from
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| repo_root.join("scenarios").join("tender-bid"));
        let out = scaffold::scenario_out_dir(&repo_root, id);
        scaffold::scaffold(&from, &out, id, args.force)?;
        let scenario = scenario::load_scenario(&out)?;
        scaffold::print_role_tools(&scenario, &out);
        return Ok(());
    }

    let mut config = config::load_config(args.config.as_deref(), args.data_dir.as_deref())?;
    if let Some(port) = args.port {
        config.http.port = port;
    }
    let scenario = scenario::load_scenario(&config.scenario_dir);
    if args.validate_only {
        let scenario = scenario.context("scenario directory required for --validate")?;
        println!(
            "scenario valid: {}@{} digest={} roles={:?}",
            scenario.id,
            scenario.version,
            scenario.digest,
            scenario.role_ids()
        );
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

    let state = AppState::new(config.clone()).context("initialize AF services")?;
    let router = api::router(state);
    let addr: SocketAddr = format!("{}:{}", config.http.host, config.http.port)
        .parse()
        .context("invalid bind address")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("bind {}", addr))?;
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
