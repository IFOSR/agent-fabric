#![allow(dead_code)]

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserConfig {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_host() -> String {
    "0.0.0.0".into()
}
fn default_port() -> u16 {
    8787
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConfig {
    #[serde(default = "default_session_secret")]
    pub session_secret: String,
    #[serde(default = "default_session_ttl")]
    pub session_ttl_seconds: u64,
    #[serde(default = "default_true")]
    pub allow_dev_login: bool,
    #[serde(default = "default_execution_token_ttl")]
    pub execution_token_ttl_seconds: u64,
}

fn default_session_secret() -> String {
    "dev-only-session-secret-change-me".into()
}
fn default_session_ttl() -> u64 {
    12 * 3600
}
fn default_true() -> bool {
    true
}
fn default_execution_token_ttl() -> u64 {
    6 * 3600
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitsConfig {
    #[serde(default = "default_parallel")]
    pub max_parallel_children: u32,
    #[serde(default = "default_inactivity")]
    pub inactivity_timeout_seconds: u64,
    #[serde(default = "default_approval_timeout")]
    pub approval_timeout_seconds: u64,
}

fn default_parallel() -> u32 {
    10
}
fn default_inactivity() -> u64 {
    1800
}
fn default_approval_timeout() -> u64 {
    86400
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PoliciesConfig {
    #[serde(default = "default_creator_permissions")]
    pub grant_creator_permissions: Vec<String>,
    /// Deployment-level tool names. Retained for compatibility/documentation;
    /// role authorization no longer intersects with it.
    #[serde(default)]
    pub role_tools: std::collections::HashMap<String, Vec<String>>,
    /// Explicit deployment-wide emergency disable. Only these names are
    /// subtracted from the platform registry.
    #[serde(default, rename = "disabledTools")]
    pub disabled_tools: Vec<String>,
    #[serde(default)]
    pub approval_required: Vec<String>,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub default_task_access: Vec<serde_json::Value>,
    #[serde(default = "default_retention")]
    pub retention_days: u32,
}

fn default_creator_permissions() -> Vec<String> {
    [
        "view", "operate", "answer", "approve", "stop", "audit", "export",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}
fn default_retention() -> u32 {
    90
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioConfig {
    #[serde(default = "default_scenario_dir")]
    pub dir: String,
}
fn default_scenario_dir() -> String {
    "scenarios/bank-credit-research".into()
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MaterialsConfig {
    #[serde(default = "default_max_file")]
    pub max_file_bytes: usize,
}
fn default_max_file() -> usize {
    128 * 1024 * 1024
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProfileConfig {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
}
fn default_max_tokens() -> u32 {
    8192
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelConfig {
    #[serde(default)]
    pub profiles: std::collections::HashMap<String, ProfileConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiConfig {
    #[serde(default = "default_pi_mode")]
    pub mode: String,
    #[serde(default = "default_pi_command")]
    pub command: String,
    #[serde(default = "default_pi_extension")]
    pub extension_path: String,
    #[serde(default = "default_pi_startup")]
    pub startup_timeout_ms: u64,
    #[serde(default = "default_pi_stop_grace")]
    pub stop_grace_ms: u64,
    #[serde(default)]
    pub passthrough_env: Vec<String>,
}

fn default_pi_command() -> String {
    "pi".into()
}
fn default_pi_extension() -> String {
    "rust/pi-extension/af-extension.cjs".into()
}
fn default_pi_startup() -> u64 {
    30_000
}
fn default_pi_stop_grace() -> u64 {
    5_000
}

impl Default for PiConfig {
    fn default() -> Self {
        Self {
            mode: default_pi_mode(),
            command: default_pi_command(),
            extension_path: default_pi_extension(),
            startup_timeout_ms: default_pi_startup(),
            stop_grace_ms: default_pi_stop_grace(),
            passthrough_env: Vec::new(),
        }
    }
}
fn default_pi_mode() -> String {
    "real".into()
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeConfig {
    #[serde(default = "default_runtime_backend")]
    pub backend: String,
}
fn default_runtime_backend() -> String {
    "local".into()
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WebConfig {
    #[serde(default = "default_web_results")]
    pub max_results: u32,
    #[serde(default = "default_web_fetch_timeout_ms")]
    pub fetch_timeout_ms: u64,
    #[serde(default = "default_web_max_bytes")]
    pub max_bytes: usize,
    #[serde(default = "default_web_max_pdf_bytes")]
    pub max_pdf_bytes: usize,
    #[serde(default = "default_web_max_fetch_chars")]
    pub max_fetch_chars: usize,
    #[serde(default = "default_web_cache_ttl")]
    pub cache_ttl_seconds: u64,
}
fn default_web_results() -> u32 {
    10
}
fn default_web_fetch_timeout_ms() -> u64 {
    120_000
}
fn default_web_max_bytes() -> usize {
    32 * 1024 * 1024
}
fn default_web_max_pdf_bytes() -> usize {
    128 * 1024 * 1024
}
fn default_web_max_fetch_chars() -> usize {
    120_000
}
fn default_web_cache_ttl() -> u64 {
    86_400
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileConfig {
    #[serde(default = "default_project")]
    pub project_id: String,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    #[serde(default)]
    pub http: HttpConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub users: Vec<UserConfig>,
    #[serde(default)]
    pub policies: PoliciesConfig,
    #[serde(default)]
    pub scenario: ScenarioConfig,
    #[serde(default)]
    pub materials: MaterialsConfig,
    #[serde(default)]
    pub model: ModelConfig,
    #[serde(default)]
    pub pi: PiConfig,
    #[serde(default)]
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub web: WebConfig,
}

impl Default for FileConfig {
    fn default() -> Self {
        Self {
            project_id: default_project(),
            data_dir: default_data_dir(),
            http: HttpConfig::default(),
            auth: AuthConfig {
                session_secret: default_session_secret(),
                session_ttl_seconds: default_session_ttl(),
                allow_dev_login: true,
                execution_token_ttl_seconds: default_execution_token_ttl(),
            },
            users: vec![],
            policies: PoliciesConfig {
                grant_creator_permissions: default_creator_permissions(),
                ..Default::default()
            },
            scenario: ScenarioConfig::default(),
            materials: MaterialsConfig::default(),
            model: ModelConfig::default(),
            pi: PiConfig::default(),
            runtime: RuntimeConfig::default(),
            web: WebConfig::default(),
        }
    }
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
        }
    }
}
impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            session_secret: default_session_secret(),
            session_ttl_seconds: default_session_ttl(),
            allow_dev_login: true,
            execution_token_ttl_seconds: default_execution_token_ttl(),
        }
    }
}
impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_parallel_children: default_parallel(),
            inactivity_timeout_seconds: default_inactivity(),
            approval_timeout_seconds: default_approval_timeout(),
        }
    }
}

fn default_project() -> String {
    "af-local".into()
}
fn default_data_dir() -> String {
    "var".into()
}

#[derive(Debug, Clone)]
pub struct Config {
    pub project_id: String,
    pub data_dir: PathBuf,
    pub repo_root: PathBuf,
    pub scenario_dir: PathBuf,
    pub workbench_dist: PathBuf,
    pub http: HttpConfig,
    pub auth: AuthConfig,
    pub users: Vec<UserConfig>,
    pub policies: PoliciesConfig,
    pub materials: MaterialsConfig,
    pub model: ModelConfig,
    pub pi: PiConfig,
    pub runtime: RuntimeConfig,
    pub web: WebConfig,
    pub allow_remote_internal: bool,
}

pub fn find_repo_root(start: &Path) -> PathBuf {
    let mut dir = start.to_path_buf();
    for _ in 0..8 {
        if dir.join("pnpm-workspace.yaml").exists() || dir.join("apps").join("workbench").exists() {
            return dir;
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => break,
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

pub fn load_config(explicit_path: Option<&str>, data_dir_override: Option<&str>) -> Result<Config> {
    let cwd = std::env::current_dir().context("cwd")?;
    let repo_root = find_repo_root(&cwd);
    let config_path = explicit_path
        .map(PathBuf::from)
        .or_else(|| env_string("AF_CONFIG").map(PathBuf::from))
        .unwrap_or_else(|| repo_root.join("deploy").join("af.config.yaml"));

    let mut file: FileConfig = if config_path.exists() {
        let text = std::fs::read_to_string(&config_path)
            .with_context(|| format!("read config {}", config_path.display()))?;
        serde_yaml::from_str(&text)
            .with_context(|| format!("parse config {}", config_path.display()))?
    } else {
        FileConfig::default()
    };

    if file.users.is_empty() {
        file.users = vec![
            UserConfig {
                id: "user_manager".into(),
                name: "张经理（客户经理）".into(),
                permissions: vec!["task:create".into(), "settings:manage".into()],
            },
            UserConfig {
                id: "user_outsider".into(),
                name: "赵外部（无授权用户）".into(),
                permissions: vec![],
            },
        ];
    }
    if file.model.profiles.is_empty() {
        file.model.profiles.insert(
            "deepseek-flash".into(),
            ProfileConfig {
                provider: "deepseek".into(),
                name: "deepseek-flash".into(),
                max_tokens: 32000,
            },
        );
        file.model.profiles.insert(
            "bank-default".into(),
            ProfileConfig {
                provider: "code-cli".into(),
                name: "gpt-6-astra".into(),
                max_tokens: 8192,
            },
        );
    }

    if let Some(dir) = env_string("AF_DATA_DIR") {
        file.data_dir = dir;
    }
    if let Some(dir) = data_dir_override {
        file.data_dir = dir.to_string();
    }
    if let Some(dir) = env_string("AF_SCENARIO_DIR") {
        file.scenario.dir = dir;
    }
    if let Some(port) = env_string("AF_HTTP_PORT") {
        file.http.port = port.parse().context("AF_HTTP_PORT")?;
    }
    if let Some(host) = env_string("AF_HTTP_HOST") {
        file.http.host = host;
    }
    if let Some(mode) = env_string("AF_PI_MODE") {
        file.pi.mode = mode;
    }
    if let Some(secret) = env_string("AF_SESSION_SECRET") {
        file.auth.session_secret = secret;
    }
    if let Some(mode) = env_string("AF_PI_MODE") {
        file.pi.mode = mode;
    }

    let data_dir = if Path::new(&file.data_dir).is_absolute() {
        PathBuf::from(&file.data_dir)
    } else {
        repo_root.join(&file.data_dir)
    };
    let scenario_dir = if Path::new(&file.scenario.dir).is_absolute() {
        PathBuf::from(&file.scenario.dir)
    } else {
        repo_root.join(&file.scenario.dir)
    };

    Ok(Config {
        project_id: file.project_id,
        data_dir,
        repo_root: repo_root.clone(),
        scenario_dir,
        workbench_dist: repo_root.join("apps").join("workbench").join("dist"),
        http: file.http,
        auth: file.auth,
        users: file.users,
        policies: file.policies,
        materials: file.materials,
        model: file.model,
        pi: file.pi,
        runtime: file.runtime,
        web: file.web,
        allow_remote_internal: env_string("AF_ALLOW_REMOTE_INTERNAL")
            .map(|v| v == "true")
            .unwrap_or(false),
    })
}
