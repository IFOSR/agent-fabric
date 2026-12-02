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
    #[serde(default = "default_report_no_progress_limit")]
    pub report_no_progress_limit: u32,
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
fn default_report_no_progress_limit() -> u32 {
    5
}
fn default_inactivity() -> u64 {
    1800
}
fn default_approval_timeout() -> u64 {
    86400
}

#[derive(Debug, Clone, Deserialize)]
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

impl Default for PoliciesConfig {
    fn default() -> Self {
        Self {
            grant_creator_permissions: default_creator_permissions(),
            role_tools: Default::default(),
            disabled_tools: Vec::new(),
            approval_required: Vec::new(),
            limits: LimitsConfig::default(),
            default_task_access: Vec::new(),
            retention_days: default_retention(),
        }
    }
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioConfig {
    #[serde(default = "default_scenario_dir")]
    pub dir: String,
}
impl Default for ScenarioConfig {
    fn default() -> Self {
        Self {
            dir: default_scenario_dir(),
        }
    }
}
fn default_scenario_dir() -> String {
    crate::composition::default_scenario_dir().into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialsConfig {
    #[serde(default = "default_max_file")]
    pub max_file_bytes: usize,
}
impl Default for MaterialsConfig {
    fn default() -> Self {
        Self {
            max_file_bytes: default_max_file(),
        }
    }
}
fn default_max_file() -> usize {
    128 * 1024 * 1024
}

#[cfg(test)]
mod default_tests {
    use super::*;

    #[test]
    fn omitted_sections_match_empty_sections_and_keep_explicit_restrictions() {
        let omitted: FileConfig = serde_yaml::from_str("projectId: minimal").unwrap();
        let empty: FileConfig = serde_yaml::from_str("policies: {}\nmaterials: {}").unwrap();
        assert_eq!(
            omitted.policies.grant_creator_permissions,
            empty.policies.grant_creator_permissions
        );
        assert_eq!(
            omitted.policies.grant_creator_permissions,
            default_creator_permissions()
        );
        assert_eq!(omitted.materials.max_file_bytes, default_max_file());
        assert_eq!(
            omitted.materials.max_file_bytes,
            empty.materials.max_file_bytes
        );
        let restricted: FileConfig = serde_yaml::from_str(
            "policies:\n  grantCreatorPermissions: []\nmaterials:\n  maxFileBytes: 1024",
        )
        .unwrap();
        assert!(restricted.policies.grant_creator_permissions.is_empty());
        assert_eq!(restricted.materials.max_file_bytes, 1024);
    }

    #[test]
    fn omitted_web_and_runtime_sections_have_working_budgets() {
        let omitted: FileConfig = serde_yaml::from_str("projectId: minimal").unwrap();
        let empty: FileConfig = serde_yaml::from_str("web: {}\nscenario: {}\nruntime: {}").unwrap();
        let a = &omitted.web;
        let b = &empty.web;
        assert_eq!(a.max_results, 10);
        assert_eq!(a.max_results, b.max_results);
        assert_eq!(a.search_provider, b.search_provider);
        assert_eq!(a.fetch_provider, b.fetch_provider);
        assert_eq!(a.deepseek_base_url, b.deepseek_base_url);
        assert_eq!(a.search_timeout_ms, b.search_timeout_ms);
        assert!(a.search_timeout_ms > 0);
        assert_eq!(a.fetch_timeout_ms, b.fetch_timeout_ms);
        assert_eq!(a.max_bytes, b.max_bytes);
        assert_eq!(a.max_pdf_bytes, b.max_pdf_bytes);
        assert_eq!(a.max_fetch_chars, b.max_fetch_chars);
        assert!(a.max_fetch_chars > 0);
        assert!(a.scrape_fallback);
        assert_eq!(a.scrape_fallback, b.scrape_fallback);
        assert_eq!(a.cache_ttl_seconds, b.cache_ttl_seconds);
        assert_eq!(omitted.scenario.dir, empty.scenario.dir);
        assert_eq!(omitted.runtime.backend, "local");
        assert_eq!(omitted.runtime.backend, empty.runtime.backend);
        let profile: ProfileConfig = serde_yaml::from_str("{}").unwrap();
        assert_eq!(ProfileConfig::default().max_tokens, profile.max_tokens);
        assert_eq!(
            ProfileConfig::default().context_window,
            profile.context_window
        );
        let explicit: FileConfig = serde_yaml::from_str(
            "web:\n  maxResults: 2\n  scrapeFallback: false\n  maxFetchChars: 500",
        )
        .unwrap();
        assert_eq!(explicit.web.max_results, 2);
        assert!(!explicit.web.scrape_fallback);
        assert_eq!(explicit.web.max_fetch_chars, 500);
    }

    #[test]
    fn deployed_main_policy_grants_current_delivery_tools() {
        let config: FileConfig =
            serde_yaml::from_str(include_str!("../../deploy/af.config.yaml")).unwrap();
        let tools = config
            .policies
            .role_tools
            .get("main")
            .expect("deployment must explicitly grant main role tools");
        assert!(tools.iter().any(|tool| tool == "af.deliver"));
        assert!(!tools.iter().any(|tool| tool == "af.deliver_self"));
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileConfig {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Model context window in tokens; drives Pi's compaction threshold.
    #[serde(default = "default_context_window")]
    pub context_window: u32,
}
impl Default for ProfileConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            name: String::new(),
            max_tokens: default_max_tokens(),
            context_window: default_context_window(),
        }
    }
}
fn default_context_window() -> u32 {
    128_000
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

/// Recovery policy for model truncation, context compaction and stalled
/// executions. Thresholds are configuration, not constants: fault tests and
/// operators tune them without recompiling.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryConfig {
    /// Output budget AF tries to keep available on every request.
    #[serde(default = "default_target_output")]
    pub target_output_tokens: u32,
    /// A request whose final output budget falls below this is considered
    /// unrunnable for business work (reasoning alone would consume it).
    #[serde(default = "default_min_output")]
    pub min_output_tokens: u32,
    /// Fixed room kept free for the input estimate being too low.
    #[serde(default = "default_safety_margin")]
    pub safety_margin_tokens: u32,
    /// Consecutive recovery attempts that produced no new evidence before AF
    /// declares the execution blocked. Progress resets the counter.
    #[serde(default = "default_max_stalled")]
    pub max_stalled_attempts: u32,
    /// Upper bound on recovery operations for one execution generation.
    #[serde(default = "default_max_recovery")]
    pub max_recovery_attempts: u32,
    /// Minimum seconds between two automated prompts to the same execution.
    #[serde(default = "default_retry_backoff")]
    pub retry_backoff_seconds: u64,
    /// Optional whole-task case budget. Reaching it creates a visible handoff
    /// request with preserved work instead of silently retrying forever.
    #[serde(default)]
    pub case_budget_seconds: u64,
    /// Recent context kept verbatim when AF builds a boundary compaction.
    #[serde(default = "default_keep_recent")]
    pub keep_recent_tokens: u32,
    /// Maximum characters of a generated checkpoint/compaction summary.
    #[serde(default = "default_checkpoint_chars")]
    pub checkpoint_max_chars: usize,
    /// Allow AF to rebuild a session from the durable checkpoint when in-place
    /// recovery keeps failing.
    #[serde(default = "default_true")]
    pub rebuild_sessions: bool,
}

fn default_target_output() -> u32 {
    8192
}
fn default_min_output() -> u32 {
    2048
}
fn default_safety_margin() -> u32 {
    4096
}
fn default_max_stalled() -> u32 {
    3
}
fn default_max_recovery() -> u32 {
    6
}
fn default_retry_backoff() -> u64 {
    90
}
fn default_keep_recent() -> u32 {
    // Kept small on purpose: a larger verbatim tail raises the post-compaction
    // baseline and makes the next compaction fire sooner. The valuable state is
    // preserved structurally in the checkpoint, not by keeping raw turns.
    4_000
}
fn default_checkpoint_chars() -> usize {
    // 8k truncated in-flight facts. 16k with a priority budget keeps unsubmitted
    // values reachable so the agent does not re-read the same annual report.
    16_000
}

impl Default for RecoveryConfig {
    fn default() -> Self {
        Self {
            target_output_tokens: default_target_output(),
            min_output_tokens: default_min_output(),
            safety_margin_tokens: default_safety_margin(),
            max_stalled_attempts: default_max_stalled(),
            max_recovery_attempts: default_max_recovery(),
            retry_backoff_seconds: default_retry_backoff(),
            case_budget_seconds: 0,
            keep_recent_tokens: default_keep_recent(),
            checkpoint_max_chars: default_checkpoint_chars(),
            rebuild_sessions: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiConfig {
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
            command: default_pi_command(),
            extension_path: default_pi_extension(),
            startup_timeout_ms: default_pi_startup(),
            stop_grace_ms: default_pi_stop_grace(),
            passthrough_env: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeConfig {
    #[serde(default = "default_runtime_backend")]
    pub backend: String,
}
impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            backend: default_runtime_backend(),
        }
    }
}
fn default_runtime_backend() -> String {
    "local".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebConfig {
    /// When false, public-network tools (`af.web_search` / `af.web_fetch`) are
    /// removed from the grant so agents use the offline RAG index instead.
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_web_results")]
    pub max_results: u32,
    /// `auto` | `deepseek` | `scrape`. `auto` prefers DeepSeek when a key is
    /// configured and falls back to HTML search engines otherwise.
    #[serde(default = "default_search_provider")]
    pub search_provider: String,
    /// Same values as `searchProvider`, for `af.web_fetch`.
    #[serde(default = "default_search_provider")]
    pub fetch_provider: String,
    /// Optional DeepSeek Search & Fetch key override. Normally left empty: the
    /// tools reuse the key of the `deepseek` provider already registered in the
    /// model settings (or `DEEPSEEK_API_KEY` in the environment).
    #[serde(default)]
    pub deepseek_api_key: String,
    #[serde(default = "default_deepseek_base_url")]
    pub deepseek_base_url: String,
    #[serde(default = "default_search_timeout_ms")]
    pub search_timeout_ms: u64,
    /// Ask DeepSeek to return page bodies in `content`. Off by default: AF keeps
    /// `af.web_fetch` as the only way to turn a page into evidence.
    #[serde(default)]
    pub deepseek_need_content: bool,
    /// Fall back to Sogou/360/Bing when the configured API provider fails.
    #[serde(default = "default_true")]
    pub scrape_fallback: bool,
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
impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_results: default_web_results(),
            search_provider: default_search_provider(),
            fetch_provider: default_search_provider(),
            deepseek_api_key: String::new(),
            deepseek_base_url: default_deepseek_base_url(),
            search_timeout_ms: default_search_timeout_ms(),
            deepseek_need_content: false,
            scrape_fallback: true,
            fetch_timeout_ms: default_web_fetch_timeout_ms(),
            max_bytes: default_web_max_bytes(),
            max_pdf_bytes: default_web_max_pdf_bytes(),
            max_fetch_chars: default_web_max_fetch_chars(),
            cache_ttl_seconds: default_web_cache_ttl(),
        }
    }
}
fn default_web_results() -> u32 {
    10
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RagConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_rag_base_url")]
    pub base_url: String,
    #[serde(default = "default_rag_top_k")]
    pub default_top_k: u32,
    #[serde(default = "default_rag_timeout_ms")]
    pub timeout_ms: u64,
}
impl Default for RagConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            base_url: default_rag_base_url(),
            default_top_k: default_rag_top_k(),
            timeout_ms: default_rag_timeout_ms(),
        }
    }
}
fn default_rag_base_url() -> String {
    "http://127.0.0.1:8910".into()
}
fn default_rag_top_k() -> u32 {
    6
}
fn default_rag_timeout_ms() -> u64 {
    10_000
}
fn default_search_provider() -> String {
    "auto".into()
}
fn default_deepseek_base_url() -> String {
    "https://api.deepseek.com".into()
}
fn default_search_timeout_ms() -> u64 {
    30_000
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
    pub recovery: RecoveryConfig,
    #[serde(default)]
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub web: WebConfig,
    #[serde(default)]
    pub rag: RagConfig,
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
            recovery: RecoveryConfig::default(),
            runtime: RuntimeConfig::default(),
            web: WebConfig::default(),
            rag: RagConfig::default(),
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
            report_no_progress_limit: default_report_no_progress_limit(),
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
    pub recovery: RecoveryConfig,
    pub runtime: RuntimeConfig,
    pub web: WebConfig,
    pub rag: RagConfig,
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
                max_tokens: 8192,
                context_window: 128_000,
            },
        );
        file.model.profiles.insert(
            "default".into(),
            ProfileConfig {
                provider: "code-cli".into(),
                name: "gpt-6-astra".into(),
                max_tokens: 8192,
                context_window: 128_000,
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
    if let Some(secret) = env_string("AF_SESSION_SECRET") {
        file.auth.session_secret = secret;
    }
    // Web search provider credentials stay out of the repository: the deploy
    // host injects the key, the YAML only carries the non-secret budget.
    if let Some(key) = env_string("AF_DEEPSEEK_API_KEY").or_else(|| env_string("DEEPSEEK_API_KEY"))
    {
        file.web.deepseek_api_key = key;
    }
    if let Some(base) = env_string("AF_DEEPSEEK_BASE_URL") {
        file.web.deepseek_base_url = base;
    }
    if let Some(provider) = env_string("AF_WEB_SEARCH_PROVIDER") {
        file.web.search_provider = provider;
    }
    if let Some(provider) = env_string("AF_WEB_FETCH_PROVIDER") {
        file.web.fetch_provider = provider;
    }
    if let Ok(value) = std::env::var("AF_WEB_ENABLED") {
        file.web.enabled = value != "false" && value != "0";
    }
    if let Some(base) = env_string("AF_RAG_BASE_URL") {
        file.rag.base_url = base;
    }
    if let Ok(value) = std::env::var("AF_RAG_ENABLED") {
        file.rag.enabled = value != "false" && value != "0";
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
        recovery: file.recovery,
        runtime: file.runtime,
        web: file.web,
        rag: file.rag,
        allow_remote_internal: env_string("AF_ALLOW_REMOTE_INTERNAL")
            .map(|v| v == "true")
            .unwrap_or(false),
    })
}
