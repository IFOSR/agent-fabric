use crate::config::Config;
use crate::db::Db;
use crate::models::User;
use axum::http::HeaderMap;
use sha2::{Digest, Sha256};

fn signature(secret: &str, payload: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hasher.update(b":");
    hasher.update(payload.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn create_session_token(config: &Config, user_id: &str) -> String {
    let exp = chrono::Utc::now().timestamp() + config.auth.session_ttl_seconds as i64;
    let payload = format!("{}.{}", user_id, exp);
    let sig = signature(&config.auth.session_secret, &payload);
    format!("{}.{}", payload, sig)
}

pub fn parse_session_token(config: &Config, token: &str) -> Option<String> {
    let mut parts = token.rsplitn(2, '.');
    let sig = parts.next()?;
    let payload = parts.next()?;
    if signature(&config.auth.session_secret, payload) != sig {
        return None;
    }
    let (user_id, exp) = payload.rsplit_once('.')?;
    let exp: i64 = exp.parse().ok()?;
    if exp < chrono::Utc::now().timestamp() {
        return None;
    }
    Some(user_id.to_string())
}

pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    for item in raw.split(';') {
        let item = item.trim();
        if let Some(value) = item.strip_prefix(&format!("{}=", name)) {
            return Some(value);
        }
    }
    None
}

pub fn permissions_for(db: &Db, user: &User, task_id: &str) -> Vec<String> {
    let mut out: Vec<String> = db.grants(task_id, &user.id).unwrap_or_default();
    if user.has("settings:manage") && !out.contains(&"view".to_string()) {
        // Global settings permission does not imply task access; keep it strict.
    }
    out.sort();
    out.dedup();
    out
}

pub fn check_origin(headers: &HeaderMap) -> bool {
    let origin = match headers.get(axum::http::header::ORIGIN) {
        Some(v) => v.to_str().unwrap_or(""),
        None => return true,
    };
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if host.is_empty() {
        return true;
    }
    let origin_host = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("");
    origin_host == host
}

#[derive(Debug, Clone)]
pub struct ExecIdentity {
    pub task_id: String,
    pub execution_id: String,
    pub role: String,
    pub generation: i64,
}

pub fn issue_execution_token(
    config: &Config,
    task_id: &str,
    execution_id: &str,
    role: &str,
    generation: i64,
) -> String {
    let exp = chrono::Utc::now().timestamp() + config.auth.execution_token_ttl_seconds as i64;
    let payload = format!(
        "{}.{}.{}.{}.{}",
        task_id, execution_id, role, generation, exp
    );
    let sig = signature(&config.auth.session_secret, &payload);
    format!("{}.{}", payload, sig)
}

pub fn parse_execution_token(config: &Config, token: &str) -> Option<ExecIdentity> {
    let (payload, sig) = token.rsplit_once('.')?;
    if signature(&config.auth.session_secret, payload) != sig {
        return None;
    }
    let parts: Vec<&str> = payload.split('.').collect();
    if parts.len() != 5 {
        return None;
    }
    let exp: i64 = parts[4].parse().ok()?;
    if exp < chrono::Utc::now().timestamp() {
        return None;
    }
    Some(ExecIdentity {
        task_id: parts[0].to_string(),
        execution_id: parts[1].to_string(),
        role: parts[2].to_string(),
        generation: parts[3].parse().ok()?,
    })
}

pub fn execution_token_from_headers<'a>(headers: &'a axum::http::HeaderMap) -> Option<&'a str> {
    headers
        .get("x-af-execution-token")
        .and_then(|v| v.to_str().ok())
}

pub fn session_user_id(config: &Config, headers: &HeaderMap) -> Option<String> {
    let token = cookie_value(headers, "af_session")?;
    parse_session_token(config, token)
}

pub fn local_user_permissions(config: &Config) -> Vec<String> {
    let mut out = config.policies.grant_creator_permissions.clone();
    out.push("task:create".into());
    out.push("settings:manage".into());
    out.sort();
    out.dedup();
    out
}

pub fn new_password_salt() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub fn hash_password(password: &str, salt: &str) -> String {
    let mut digest = Sha256::digest(format!("{}:{}", salt, password).as_bytes()).to_vec();
    for _ in 0..50_000 {
        let mut hasher = Sha256::new();
        hasher.update(salt.as_bytes());
        hasher.update(&digest);
        digest = hasher.finalize().to_vec();
    }
    hex::encode(digest)
}

pub fn verify_password(password: &str, salt: &str, expected: &str) -> bool {
    hash_password(password, salt) == expected
}
