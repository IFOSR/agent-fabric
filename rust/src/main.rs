mod api;
mod audit;
mod auth;
mod config;
mod db;
mod error;
mod materials;
mod models;
mod real;
mod report;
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
use tracing_subscriber::EnvFilter;

mod clap_lite {
    #[derive(Debug, Default)]
    pub struct Args {
        pub config: Option<String>,
        pub data_dir: Option<String>,
        pub port: Option<u16>,
        pub validate_only: bool,
        pub help: bool,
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

    let mut config = config::load_config(args.config.as_deref(), args.data_dir.as_deref())?;
    if let Some(port) = args.port {
        config.http.port = port;
    }
    let scenario = scenario::load_scenario(&config.scenario_dir)?;
    let scenario_id = scenario.id.clone();
    let scenario_version = scenario.version.clone();
    tracing::info!(
        scenario = %scenario.id,
        version = %scenario.version,
        digest = %scenario.digest,
        root = %scenario.root.display(),
        "scenario loaded"
    );
    if args.validate_only {
        println!(
            "scenario valid: {}@{} digest={} roles={:?}",
            scenario.id,
            scenario.version,
            scenario.digest,
            scenario.role_ids()
        );
        return Ok(());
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
        "AF (Rust) listening on http://{}  data={}  scenario={}@{}",
        addr,
        config.data_dir.display(),
        scenario_id,
        scenario_version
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
