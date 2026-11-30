//! Public web research for the agents.
//!
//! Two search backends behind one tool call:
//!
//! * `deepseek` — the official DeepSeek Search API (`POST /v1/tools/search`).
//!   It returns rerank scores, publish dates and site authority, which the
//!   scraped engines cannot. This is the default whenever a key is present.
//! * `scrape` — Sogou → 360 → Bing HTML fallback, kept for hosts without an
//!   API key and for degraded operation when the API is unavailable.
//!
//! `af.web_fetch` stays the only way to turn a page into evidence; a search
//! result is a lead, never a quote.

use anyhow::{bail, Context, Result};
use regex::Regex;
use reqwest::blocking::Client;
use reqwest::header::ACCEPT_LANGUAGE;
use reqwest::Url;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    /// Long (600–800 char) summary from the DeepSeek reranker; empty for
    /// scraped engines.
    pub summary: String,
    pub site_name: Option<String>,
    /// Publication time, RFC 3339 UTC, when the engine knows it.
    pub date: Option<String>,
    /// 0–4 site authority (-1 unknown), as reported by DeepSeek.
    pub authority: Option<i64>,
    /// 0–3 relevance/authority/freshness score; >= 1.5 is a good result.
    pub rerank_score: Option<f64>,
}

impl SearchResult {
    fn new(title: String, url: String, snippet: String) -> Self {
        Self {
            title,
            url,
            snippet,
            ..Default::default()
        }
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "title": self.title,
            "url": self.url,
            "snippet": self.snippet,
        });
        if let Some(map) = value.as_object_mut() {
            if !self.summary.is_empty() {
                map.insert("summary".into(), json!(self.summary));
            }
            if let Some(site) = &self.site_name {
                map.insert("siteName".into(), json!(site));
            }
            if let Some(date) = &self.date {
                map.insert("date".into(), json!(date));
            }
            if let Some(authority) = self.authority {
                map.insert("authority".into(), json!(authority));
            }
            if let Some(score) = self.rerank_score {
                map.insert("rerankScore".into(), json!(score));
            }
        }
        value
    }
}

#[derive(Debug, Clone)]
pub struct FetchedPage {
    pub url: String,
    pub title: String,
    pub text: String,
    /// `deepseek` or `http` (AF's own charset-aware scraper).
    pub engine: String,
    /// Populated when the configured provider failed and a fallback answered.
    pub fallbacks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchProvider {
    Auto,
    DeepSeek,
    Scrape,
}

impl SearchProvider {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deepseek" | "deepseek-native" | "api" => Self::DeepSeek,
            "scrape" | "html" | "sogou" => Self::Scrape,
            _ => Self::Auto,
        }
    }
}

/// One search call as the agent sees it: which backend answered, the results,
/// and any degraded-path notes worth surfacing in the transcript.
#[derive(Debug, Clone, Default)]
pub struct SearchOutcome {
    pub engine: String,
    pub results: Vec<SearchResult>,
    pub fallbacks: Vec<String>,
}

/// Web budget, taken from `web:` in the configuration file.
#[derive(Debug, Clone)]
pub struct WebOptions {
    pub fetch_timeout_ms: u64,
    pub max_bytes: usize,
    pub max_pdf_bytes: usize,
    pub max_fetch_chars: usize,
    pub max_results: u32,
    pub search_provider: SearchProvider,
    pub fetch_provider: SearchProvider,
    pub search_timeout_ms: u64,
    pub deepseek_api_key: String,
    pub deepseek_base_url: String,
    pub deepseek_need_content: bool,
    pub scrape_fallback: bool,
}

impl WebOptions {
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self {
            fetch_timeout_ms: config.web.fetch_timeout_ms,
            max_bytes: config.web.max_bytes,
            max_pdf_bytes: config.web.max_pdf_bytes,
            max_fetch_chars: config.web.max_fetch_chars,
            max_results: config.web.max_results,
            search_provider: SearchProvider::parse(&config.web.search_provider),
            fetch_provider: SearchProvider::parse(&config.web.fetch_provider),
            search_timeout_ms: config.web.search_timeout_ms,
            deepseek_api_key: config.web.deepseek_api_key.clone(),
            deepseek_base_url: config.web.deepseek_base_url.clone(),
            deepseek_need_content: config.web.deepseek_need_content,
            scrape_fallback: config.web.scrape_fallback,
        }
    }

    fn has_deepseek_key(&self) -> bool {
        !self.deepseek_api_key.trim().is_empty()
    }

    /// API root used by the DeepSeek tools endpoints, e.g.
    /// `https://api.deepseek.com/v1` → `https://api.deepseek.com`.
    pub fn api_base(&self) -> String {
        normalise_api_base(&self.deepseek_base_url)
            .unwrap_or_else(|| "https://api.deepseek.com".into())
    }
}

/// AF already registers model providers (id/baseUrl/apiKey) in settings, and
/// the Pi child process gets that same key. The DeepSeek Search/Fetch tools bill
/// the same account, so there is no second secret to configure.
///
/// Returns `(api_key, base_url)` of the best DeepSeek provider: the one backing
/// the task's model profile first, then any other `deepseek` provider.
pub fn deepseek_credentials(
    providers: &[Value],
    preferred_provider: Option<&str>,
) -> Option<(String, String)> {
    let is_deepseek = |provider: &Value| {
        let id = provider["id"].as_str().unwrap_or("").to_ascii_lowercase();
        let base = provider["baseUrl"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase();
        id.contains("deepseek") || base.contains("deepseek.com")
    };
    let key_of = |provider: &Value| {
        provider["apiKey"]
            .as_str()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string)
    };
    let mut ordered: Vec<&Value> = Vec::new();
    if let Some(id) = preferred_provider {
        if let Some(provider) = providers
            .iter()
            .find(|p| p["id"].as_str() == Some(id) && is_deepseek(p) && key_of(p).is_some())
        {
            ordered.push(provider);
        }
    }
    for provider in providers {
        if is_deepseek(provider) && key_of(provider).is_some() {
            ordered.push(provider);
        }
    }
    ordered.into_iter().find_map(|provider| {
        let key = key_of(provider)?;
        let base = provider["baseUrl"].as_str().unwrap_or("").to_string();
        Some((key, base))
    })
}

/// Strip a trailing `/v1` or `/chat/completions` so the tools endpoints are not
/// built as `/v1/v1/tools/search`.
pub fn normalise_api_base(raw: &str) -> Option<String> {
    let mut base = raw.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return None;
    }
    for suffix in ["/chat/completions", "/v1"] {
        if base.ends_with(suffix) {
            base.truncate(base.len() - suffix.len());
        }
    }
    let base = base.trim_end_matches('/').to_string();
    if base.is_empty() {
        None
    } else {
        Some(base)
    }
}

impl Default for WebOptions {
    fn default() -> Self {
        Self {
            fetch_timeout_ms: 120_000,
            max_bytes: 32 * 1024 * 1024,
            max_pdf_bytes: 128 * 1024 * 1024,
            max_fetch_chars: 120_000,
            max_results: 10,
            search_provider: SearchProvider::Auto,
            fetch_provider: SearchProvider::Auto,
            search_timeout_ms: 30_000,
            deepseek_api_key: String::new(),
            deepseek_base_url: "https://api.deepseek.com".into(),
            deepseek_need_content: false,
            scrape_fallback: true,
        }
    }
}

const CONNECT_TIMEOUT_SECS: u64 = 8;
const DEFAULT_HTML_TIMEOUT_MS: u64 = 25_000;
const DEFAULT_PDF_TIMEOUT_MS: u64 = 60_000;

fn effective_timeout_ms(url: &str, opts: &WebOptions) -> u64 {
    let cap = if looks_like_pdf(url) {
        DEFAULT_PDF_TIMEOUT_MS
    } else {
        DEFAULT_HTML_TIMEOUT_MS
    };
    opts.fetch_timeout_ms.clamp(1_000, cap)
}

fn client_with_timeout(timeout_ms: u64) -> Result<Client> {
    Ok(Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36")
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_millis(timeout_ms.max(1_000)))
        .redirect(reqwest::redirect::Policy::limited(5))
        .cookie_store(true)
        .build()?)
}

fn client(opts: &WebOptions) -> Result<Client> {
    client_with_timeout(opts.fetch_timeout_ms)
}

/// API client: no browser fingerprinting, no cookies, short timeout so a slow
/// provider degrades into the fallback instead of stalling the agent turn.
fn api_client(timeout_ms: u64) -> Result<Client> {
    Ok(Client::builder()
        .user_agent("af-server/0.1")
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_millis(timeout_ms.max(1_000)))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()?)
}

/// Normalize a public URL for cache lookup (ignore http/https scheme and
/// fragment differences so the same document is never fetched twice).
pub fn normalize_cache_url(raw: &str) -> Option<String> {
    let mut parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.set_fragment(None);
    let _ = parsed.set_scheme("https");
    Some(parsed.to_string())
}

pub fn url_host(raw: &str) -> Option<String> {
    Url::parse(raw.trim())
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
}

fn is_private_host(host: &str) -> bool {
    let lower = host.to_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
        return true;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                return v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_multicast()
                    || v4.octets()[0] == 169 && v4.octets()[1] == 254;
            }
            IpAddr::V6(v6) => {
                return v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || v6.is_unique_local();
            }
        }
    }
    false
}

pub fn is_public_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    !is_private_host(host)
}

fn decode_entities(input: &str) -> String {
    let mut text = input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");
    let re = Regex::new(r"&#(x?[0-9a-fA-F]+);").unwrap();
    text = re
        .replace_all(&text, |caps: &regex::Captures| {
            let raw = &caps[1];
            let code = if let Some(hex) = raw.strip_prefix('x').or_else(|| raw.strip_prefix('X')) {
                u32::from_str_radix(hex, 16).ok()
            } else {
                raw.parse::<u32>().ok()
            };
            code.and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_default()
        })
        .to_string();
    text
}

fn strip_tags(input: &str) -> String {
    let tags = Regex::new(r"<[^>]+>").unwrap();
    decode_entities(&tags.replace_all(input, " "))
}

pub fn html_to_text(html: &str) -> String {
    let mut text = html.to_string();
    for tag in [
        "script", "style", "noscript", "svg", "head", "nav", "footer",
    ] {
        let pattern = format!(r"(?is)<{}[^>]*>.*?</{}>", tag, tag);
        if let Ok(re) = Regex::new(&pattern) {
            text = re.replace_all(&text, " ").to_string();
        }
    }
    let breaks = Regex::new(r"(?i)</?(p|div|br|li|tr|h[1-6]|section|article)[^>]*>").unwrap();
    text = breaks.replace_all(&text, "\n").to_string();
    text = strip_tags(&text);
    normalise_lines(&text)
}

/// Collapse whitespace, drop blank lines. Used for extracted HTML and PDF text
/// so evidence line locators stay stable.
fn normalise_lines(input: &str) -> String {
    let mut lines = Vec::new();
    for line in input.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.len() > 1 {
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// `/path/report.pdf?x=1` -> `report.pdf`, used as the artifact title when the
/// response has no HTML `<title>`.
fn pdf_title(url: &str) -> String {
    let name = Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut segments| segments.next_back().map(str::to_string))
        })
        .filter(|name| !name.is_empty())
        .map(|name| {
            urlencoding::decode(&name)
                .map(|decoded| decoded.to_string())
                .unwrap_or(name)
        })
        .unwrap_or_else(|| "公开来源（PDF）".into());
    name.chars().take(120).collect()
}

/// Skip the API call for obvious PDFs: DeepSeek Fetch returns 404 for them and
/// only AF's local extractor can produce the text.
fn looks_like_pdf(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .map(|u| u.path().to_ascii_lowercase().ends_with(".pdf"))
        .unwrap_or(false)
}

fn search_bing(query: &str, max_results: usize, opts: &WebOptions) -> Result<Vec<SearchResult>> {
    let client = client(opts)?;
    let url = format!(
        "https://www.bing.com/search?q={}&setlang=zh-Hans&cc=cn",
        urlencoding::encode(query)
    );
    let response = client.get(&url).send()?;
    if !response.status().is_success() {
        bail!("search HTTP {}", response.status());
    }
    let html = response.text()?;
    let blocks = Regex::new(r#"(?is)<li class="b_algo".*?</li>"#).unwrap();
    let link_re = Regex::new(r#"(?is)<h2[^>]*>\s*<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap();
    let snippet_re = Regex::new(r"(?is)<p[^>]*>(.*?)</p>").unwrap();
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for block in blocks.find_iter(&html) {
        let block = block.as_str();
        let Some(caps) = link_re.captures(block) else {
            continue;
        };
        let url = decode_entities(&caps[1]);
        if !is_public_url(&url) || url.contains("bing.com") {
            continue;
        }
        if !seen.insert(url.clone()) {
            continue;
        }
        let title = strip_tags(&caps[2]).trim().to_string();
        let snippet = snippet_re
            .captures(block)
            .map(|c| strip_tags(&c[1]).trim().to_string())
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        results.push(SearchResult::new(title, url, snippet));
        if results.len() >= max_results {
            break;
        }
    }
    Ok(results)
}

fn search_sogou(query: &str, max_results: usize, opts: &WebOptions) -> Result<Vec<SearchResult>> {
    let client = client(opts)?;
    let url = format!(
        "https://www.sogou.com/web?query={}",
        urlencoding::encode(query)
    );
    let response = client
        .get(&url)
        .header(ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.5")
        .send()?;
    if !response.status().is_success() {
        bail!("sogou search HTTP {}", response.status());
    }
    let html = response.text()?;
    if html.contains("验证码") || html.contains("antispider") {
        bail!("sogou search requires verification");
    }
    let h3_re = Regex::new(r"(?is)<h3[^>]*>.*?</h3>").unwrap();
    let link_re = Regex::new(r#"(?is)<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap();
    let p_re = Regex::new(r"(?is)<p[^>]*>(.*?)</p>").unwrap();
    let div_re = Regex::new(
        r#"(?is)<div[^>]*class="[^"]*(?:text-layout|space-txt|fz-mid|str_info)[^"]*"[^>]*>(.*?)</div>"#,
    )
    .unwrap();
    let h3_matches: Vec<_> = h3_re.find_iter(&html).collect();
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (idx, found) in h3_matches.iter().enumerate() {
        let Some(caps) = link_re.captures(found.as_str()) else {
            continue;
        };
        let mut url = decode_entities(&caps[1]);
        if url.starts_with("//") {
            url = format!("https:{}", url);
        } else if url.starts_with('/') {
            url = format!("https://www.sogou.com{}", url);
        }
        if !is_public_url(&url) {
            continue;
        }
        let title = strip_tags(&caps[2]).trim().to_string();
        if title.is_empty() || title.contains("其他人还搜") {
            continue;
        }
        if !seen.insert(title.clone()) {
            continue;
        }
        let block_start = found.end();
        let block_end = h3_matches
            .get(idx + 1)
            .map(|next| next.start())
            .unwrap_or_else(|| (block_start + 6000).min(html.len()));
        let block = &html[block_start..block_end.min(html.len())];
        let snippet = p_re
            .captures_iter(block)
            .map(|c| strip_tags(&c[1]).trim().to_string())
            .find(|text| text.chars().count() >= 30)
            .or_else(|| {
                div_re
                    .captures_iter(block)
                    .map(|c| strip_tags(&c[1]).trim().to_string())
                    .find(|text| text.chars().count() >= 40)
            })
            .unwrap_or_default();
        results.push(SearchResult::new(title, url, snippet));
        if results.len() >= max_results {
            break;
        }
    }
    Ok(results)
}

fn search_360(query: &str, max_results: usize, opts: &WebOptions) -> Result<Vec<SearchResult>> {
    let client = client(opts)?;
    let url = format!("https://www.so.com/s?q={}", urlencoding::encode(query));
    let response = client
        .get(&url)
        .header(ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.5")
        .send()?;
    if !response.status().is_success() {
        bail!("360 search HTTP {}", response.status());
    }
    let html = response.text()?;
    let h3_re = Regex::new(r"(?is)<h3[^>]*>.*?</h3>").unwrap();
    let link_re = Regex::new(r#"(?is)<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap();
    let text_re = Regex::new(
        r#"(?is)<(?:p|div)[^>]*class="[^"]*(?:res-desc|res-comm-con|space-txt|text-layout)[^"]*"[^>]*>(.*?)</(?:p|div)>"#,
    )
    .unwrap();
    let h3_matches: Vec<_> = h3_re.find_iter(&html).collect();
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (idx, found) in h3_matches.iter().enumerate() {
        let Some(caps) = link_re.captures(found.as_str()) else {
            continue;
        };
        let mut url = decode_entities(&caps[1]);
        if url.starts_with("//") {
            url = format!("https:{}", url);
        } else if url.starts_with('/') {
            url = format!("https://www.so.com{}", url);
        }
        if !is_public_url(&url) {
            continue;
        }
        let title = strip_tags(&caps[2]).trim().to_string();
        if title.is_empty() || title.contains("其他人还搜") {
            continue;
        }
        if !seen.insert(title.clone()) {
            continue;
        }
        let block_start = found.end();
        let block_end = h3_matches
            .get(idx + 1)
            .map(|next| next.start())
            .unwrap_or_else(|| (block_start + 6000).min(html.len()));
        let block = &html[block_start..block_end.min(html.len())];
        let snippet = text_re
            .captures_iter(block)
            .map(|c| strip_tags(&c[1]).trim().to_string())
            .find(|text| text.chars().count() >= 40)
            .unwrap_or_default();
        results.push(SearchResult::new(title, url, snippet));
        if results.len() >= max_results {
            break;
        }
    }
    Ok(results)
}

/// Search through the configured provider chain.
///
/// * `auto`     — DeepSeek when a key is configured, scrape otherwise.
/// * `deepseek` — DeepSeek only (scrape only if `scrapeFallback` is on).
/// * `scrape`   — Sogou → 360 → Bing HTML only.
///
/// `ori_question` is forwarded to DeepSeek so it can infer intent; the
/// scraped engines ignore it.
pub fn search(
    query: &str,
    max_results: usize,
    ori_question: Option<&str>,
    opts: &WebOptions,
) -> Result<SearchOutcome> {
    let query = clamp_query(query, 128);
    if query.is_empty() {
        bail!("query required");
    }
    let mut fallbacks = Vec::new();
    let wants_api = matches!(
        opts.search_provider,
        SearchProvider::Auto | SearchProvider::DeepSeek
    );

    if wants_api {
        if opts.has_deepseek_key() {
            match deepseek_search(&query, max_results, ori_question, opts) {
                Ok(results) if !results.is_empty() => {
                    tracing::info!(
                        engine = "deepseek",
                        query = %query,
                        results = results.len(),
                        "web search"
                    );
                    return Ok(SearchOutcome {
                        engine: "deepseek".into(),
                        results,
                        fallbacks,
                    });
                }
                Ok(_) => {
                    tracing::warn!(query = %query, "deepseek search returned no results");
                    fallbacks.push("deepseek: no results".into());
                }
                Err(err) => {
                    tracing::warn!(query = %query, error = %err, "deepseek search failed");
                    fallbacks.push(format!("deepseek: {}", one_line(&err.to_string())));
                }
            }
        } else if opts.search_provider == SearchProvider::DeepSeek {
            fallbacks.push("deepseek: no api key configured".into());
            if !opts.scrape_fallback {
                bail!("deepseek search requires web.deepseekApiKey or DEEPSEEK_API_KEY");
            }
        }
    }

    let may_scrape =
        opts.search_provider == SearchProvider::Scrape || (wants_api && opts.scrape_fallback);
    if may_scrape {
        let (engine, results) = scrape_search(&query, max_results, opts);
        tracing::info!(engine, query = %query, results = results.len(), "web search");
        return Ok(SearchOutcome {
            engine: engine.to_string(),
            results,
            fallbacks,
        });
    }

    // API-only mode that failed: report the failure instead of an empty list,
    // so the agent does not silently proceed without sources.
    if fallbacks.is_empty() {
        bail!("no search provider configured");
    }
    bail!("web search unavailable ({})", fallbacks.join("; "))
}

fn scrape_search(
    query: &str,
    max_results: usize,
    opts: &WebOptions,
) -> (&'static str, Vec<SearchResult>) {
    for (engine, result) in [
        ("sogou", search_sogou(query, max_results, opts)),
        ("360", search_360(query, max_results, opts)),
        ("bing", search_bing(query, max_results, opts)),
    ] {
        match result {
            Ok(results) if !results.is_empty() => return (engine, results),
            Ok(_) => tracing::warn!(engine, query, "search returned no results"),
            Err(err) => tracing::warn!(engine, query, error = %err, "search failed"),
        }
    }
    ("none", Vec::new())
}

/// `POST /v1/tools/search` of the DeepSeek Search API.
///
/// Only billed when the request returns 200 *and* results; failures, empty
/// results and timeouts are free, which makes the fallback cheap.
fn deepseek_search(
    query: &str,
    max_results: usize,
    ori_question: Option<&str>,
    opts: &WebOptions,
) -> Result<Vec<SearchResult>> {
    let key = opts.deepseek_api_key.trim();
    if key.is_empty() {
        bail!("deepseek api key missing");
    }
    let endpoint = format!("{}/v1/tools/search", opts.api_base());
    let count = max_results.clamp(1, 50);
    let mut body = json!({
        "query": query,
        "count": count,
        "need_content": opts.deepseek_need_content,
    });
    if let Some(question) = ori_question {
        let question = clamp_query(question, 128);
        if !question.is_empty() {
            body["ori_question"] = json!(question);
        }
    }
    let parsed = deepseek_post(&endpoint, key, &body, opts.search_timeout_ms, "search")?;
    let mut results = parse_deepseek_results(&parsed)?;
    results.truncate(count);
    Ok(results)
}

/// `POST /v1/tools/fetch` of the DeepSeek Fetch API.
///
/// The API returns Markdown extracted server-side, which handles pages where
/// local HTML scraping gets a bot wall or a JS shell. It is billed only when a
/// page body is returned, and 403/404 are free failures that can fall back to
/// the local fetcher.
fn deepseek_fetch(url: &str, opts: &WebOptions) -> Result<FetchedPage> {
    let key = opts.deepseek_api_key.trim();
    if key.is_empty() {
        bail!("deepseek api key missing");
    }
    let endpoint = format!("{}/v1/tools/fetch", opts.api_base());
    let parsed = deepseek_post(
        &endpoint,
        key,
        &json!({ "url": url }),
        effective_timeout_ms(url, opts),
        "fetch",
    )?;
    let title = parsed["title"].as_str().unwrap_or("").trim().to_string();
    let content = parsed["content"].as_str().unwrap_or("").trim().to_string();
    let text = content.to_string();
    if text.chars().count() < 200 {
        bail!("deepseek fetch returned too little text");
    }
    validate_source_text(&text)?;
    Ok(FetchedPage {
        url: url.to_string(),
        title,
        text,
        engine: "deepseek".into(),
        fallbacks: Vec::new(),
    })
}

/// POST JSON to a DeepSeek tools endpoint, retrying once on 408/429/5xx and
/// transient transport errors. Returns the parsed JSON body; the caller decides
/// whether an empty payload is an error.
fn deepseek_post(
    endpoint: &str,
    key: &str,
    body: &Value,
    timeout_ms: u64,
    label: &str,
) -> Result<Value> {
    let client = api_client(timeout_ms)?;
    let mut last_error = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(800));
        }
        let sent = client
            .post(endpoint)
            .bearer_auth(key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(body)
            .send();
        let response = match sent {
            Ok(response) => response,
            Err(err) => {
                let retryable = err.is_timeout() || err.is_connect();
                last_error = format!(
                    "deepseek {label} request to {endpoint} failed: {}",
                    one_line(&err.to_string())
                );
                if retryable && attempt == 0 {
                    continue;
                }
                bail!(last_error);
            }
        };
        let status = response.status();
        let text = response.text().unwrap_or_default();
        if status.is_success() {
            return serde_json::from_str(&text)
                .with_context(|| format!("parse deepseek {label} response"));
        }
        let code = status.as_u16();
        last_error = format!("deepseek {label} HTTP {code}: {}", api_error(&text));
        let retryable = code == 408 || code == 429 || (500..=599).contains(&code);
        if retryable && attempt == 0 {
            continue;
        }
        bail!(last_error);
    }
    bail!(last_error)
}

/// Parse a Search API response. Kept side-effect free so it can be unit tested
/// without a key or network access.
fn parse_deepseek_results(parsed: &Value) -> Result<Vec<SearchResult>> {
    let items = parsed["results"].as_array().cloned().unwrap_or_default();
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in items {
        let url = item["url"].as_str().unwrap_or("").trim().to_string();
        let title = item["title"].as_str().unwrap_or("").trim().to_string();
        if url.is_empty() || title.is_empty() || !is_public_url(&url) {
            continue;
        }
        if !seen.insert(url.clone()) {
            continue;
        }
        let snippet = item["snippet"].as_str().unwrap_or("").trim().to_string();
        let summary = item["summary"].as_str().unwrap_or("").trim().to_string();
        let content = item["content"].as_str().unwrap_or("").trim().to_string();
        let summary = if !summary.is_empty() {
            summary
        } else {
            content.chars().take(1_000).collect()
        };
        results.push(SearchResult {
            title,
            url,
            snippet,
            summary,
            site_name: item["site_name"].as_str().map(str::to_string),
            date: item["date"].as_str().map(str::to_string),
            authority: item["authority"].as_i64(),
            rerank_score: item["rerank_score"].as_f64(),
        });
    }
    Ok(results)
}

fn api_error(text: &str) -> String {
    let message = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .filter(|m| !m.trim().is_empty());
    one_line(&message.unwrap_or_else(|| text.chars().take(200).collect()))
}

fn clamp_query(query: &str, max_chars: usize) -> String {
    query.trim().chars().take(max_chars).collect()
}

fn one_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect()
}

fn charset_label(content_type: &str, raw: &str) -> Option<String> {
    let lower = content_type.to_lowercase();
    if let Some(pos) = lower.find("charset=") {
        let value = lower[pos + 8..]
            .split(|c: char| c == ';' || c.is_whitespace() || c == '"' || c == '\'')
            .next()
            .unwrap_or("")
            .trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    let re = Regex::new(r#"(?i)<meta[^>]+charset\s*=\s*["']?([a-z0-9_-]+)"#).ok()?;
    re.captures(raw)
        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
}

/// Decode HTML bytes using the declared charset, then fall back to the encoding
/// with the fewest replacement characters. Many Chinese government/company pages
/// are GBK/GB18030 even when the server sends no charset in the header.
pub(crate) fn decode_html_bytes(bytes: &[u8], content_type: &str) -> String {
    let sniff = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_string();
    let mut labels = Vec::new();
    if let Some(label) = charset_label(content_type, &sniff) {
        labels.push(label);
    }
    labels.push("utf-8".into());
    labels.push("gb18030".into());
    labels.push("big5".into());
    let mut best: Option<(usize, String)> = None;
    for label in labels {
        let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) else {
            continue;
        };
        let (decoded, _, _) = enc.decode(bytes);
        let text = decoded.into_owned();
        let score = text.matches('\u{FFFD}').count();
        if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
            best = Some((score, text));
        }
        if score == 0 {
            break;
        }
    }
    best.map(|(_, text)| text)
        .unwrap_or_else(|| String::from_utf8_lossy(bytes).to_string())
}

/// Fetch one page through the configured provider chain.
///
/// * `auto`     — DeepSeek Fetch when a key is configured, local scraper otherwise.
/// * `deepseek` — DeepSeek Fetch only (local only if `scrapeFallback` is on).
/// * `scrape`   — AF's own charset-aware HTTP scraper only.
///
/// SSRF is checked before either provider sees the URL: AF must never ask a
/// third party to read an internal address.
pub fn fetch(url: &str, opts: &WebOptions) -> Result<FetchedPage> {
    if !is_public_url(url) {
        bail!("refusing non-public URL: {}", url);
    }
    let mut fallbacks = Vec::new();
    let pdf = looks_like_pdf(url);
    let wants_api = matches!(
        opts.fetch_provider,
        SearchProvider::Auto | SearchProvider::DeepSeek
    );

    if wants_api && !pdf {
        if opts.has_deepseek_key() {
            match deepseek_fetch(url, opts) {
                Ok(mut page) => {
                    tracing::info!(
                        engine = "deepseek",
                        url,
                        chars = page.text.chars().count(),
                        "web fetch"
                    );
                    page.fallbacks = fallbacks;
                    return Ok(page);
                }
                Err(err) => {
                    tracing::warn!(url, error = %err, "deepseek fetch failed");
                    fallbacks.push(format!("deepseek: {}", one_line(&err.to_string())));
                }
            }
        } else if opts.fetch_provider == SearchProvider::DeepSeek {
            fallbacks.push("deepseek: no api key configured".into());
            if !opts.scrape_fallback {
                bail!("deepseek fetch requires web.deepseekApiKey or DEEPSEEK_API_KEY");
            }
        }
    }

    let may_scrape =
        opts.fetch_provider == SearchProvider::Scrape || (wants_api && opts.scrape_fallback);
    if may_scrape {
        let mut page = fetch_http(url, opts)?;
        tracing::info!(
            engine = "http",
            url,
            chars = page.text.chars().count(),
            "web fetch"
        );
        page.fallbacks = fallbacks;
        return Ok(page);
    }

    if pdf {
        bail!("PDF 只能由 AF 本地抓取，请启用 web.scrapeFallback 或使用 fetchProvider: scrape");
    }
    if fallbacks.is_empty() {
        bail!("no fetch provider configured");
    }
    bail!("web fetch unavailable ({})", fallbacks.join("; "))
}

fn read_bounded(mut response: impl std::io::Read, limit: usize) -> Result<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let read = response.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > limit {
            bail!("response too large");
        }
    }
    Ok(buffer)
}

fn decode_transport_body(bytes: Vec<u8>, encoding: &str, limit: usize) -> Result<Vec<u8>> {
    // Some exchanges send gzip even without Accept-Encoding. Decode before
    // charset/PDF detection, with the same cap on the expanded body.
    if bytes.starts_with(&[0x1f, 0x8b]) || encoding.trim().eq_ignore_ascii_case("gzip") {
        return read_bounded(flate2::read::GzDecoder::new(bytes.as_slice()), limit);
    }
    if !encoding.trim().is_empty() && !encoding.trim().eq_ignore_ascii_case("identity") {
        bail!("unsupported content encoding: {}", encoding);
    }
    Ok(bytes)
}

pub(crate) fn validate_source_text(text: &str) -> Result<()> {
    let count = text.chars().count();
    let binary = text.chars().filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')).count();
    if text.starts_with('\u{1f}') || (binary > 2 && binary * 100 > count) {
        bail!("来源返回不可读的二进制内容，未取得正文");
    }
    // Soft 404s often include a site's normal footer and pass the minimum
    // length check. Restrict this check to short error pages, not reports that
    // happen to discuss an unavailable website.
    if count < 2000 && ["很抱歉，您访问的页面不存在", "您访问的页面不存在或已删除", "The requested URL was not found on this server", "Checking your browser before accessing"]
        .iter().any(|marker| text.contains(marker)) {
        bail!("来源返回错误页或访问验证页，未取得正文；请更换可访问来源");
    }
    Ok(())
}

/// AF's own fetcher: keeps working without a key, respects the size budget and
/// decodes GBK/Big5 pages that naive clients mangle.
fn fetch_http(url: &str, opts: &WebOptions) -> Result<FetchedPage> {
    let client = client_with_timeout(effective_timeout_ms(url, opts))?;
    let response = client.get(url).send()?;
    if !response.status().is_success() {
        bail!("fetch HTTP {}", response.status());
    }
    if response.headers().get("x-tengine-error").is_some_and(|v| v.to_str().unwrap_or("").contains("denied")) {
        bail!("来源网站拒绝自动访问，未取得正文；请换用可访问的公告来源");
    }
    let final_url = response.url().to_string();
    if !is_public_url(&final_url) {
        bail!("redirected to non-public URL: {}", final_url);
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let content_encoding = response.headers().get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    let is_pdf_type = content_type.contains("pdf");
    // Exchange disclosure endpoints (e.g. query.sse.com.cn) answer with JSON and
    // that payload is a legitimate primary source: a plain-text-ish body we can
    // page through like any other document. Refusing it only pushed agents onto
    // worse sources.
    let is_json_type = content_type.contains("json");
    if !(is_pdf_type
        || is_json_type
        || content_type.contains("text/html")
        || content_type.contains("text/plain")
        || content_type.contains("application/xhtml"))
    {
        bail!("unsupported content type: {}", content_type);
    }
    // Read with a hard cap so a mislabeled or huge file cannot exhaust memory.
    let limit = if is_pdf_type {
        opts.max_pdf_bytes
    } else {
        opts.max_bytes
    };
    let bytes = decode_transport_body(read_bounded(response, limit)?, &content_encoding, limit)?;
    let is_pdf = is_pdf_type || bytes.starts_with(b"%PDF");
    if looks_like_pdf(&final_url) && !is_pdf {
        bail!("PDF 地址未返回 PDF 正文（可能为访问验证页），不能作为报告证据；请换用公告来源");
    }
    if is_pdf {
        // Annual reports and exchange filings are usually PDFs, which the
        // DeepSeek Fetch API cannot return and the HTML path would mangle.
        let extracted = crate::pdf_text::extract(&bytes)?;
        let text = normalise_lines(&extracted);
        if text.chars().count() < 200 {
            bail!(
                "PDF 未提取到可读文本：可能是扫描件、图片型 PDF 或加密文件，请改用公告页或先 OCR"
            );
        }
        return Ok(FetchedPage {
            url: final_url.clone(),
            title: pdf_title(&final_url),
            text,
            engine: "http".into(),
            fallbacks: Vec::new(),
        });
    }
    let raw = decode_html_bytes(&bytes, &content_type);
    let text = if is_json_type {
        json_to_text(&raw)
    } else if content_type.contains("text/plain") {
        raw.clone()
    } else {
        html_to_text(&raw)
    };
    if text.chars().count() < 200 && !(is_json_type && text.chars().count() >= 40) {
        bail!("page text too short");
    }
    validate_source_text(&text)?;
    let title = Regex::new(r"(?is)<title[^>]*>(.*?)</title>")
        .ok()
        .and_then(|re| re.captures(&raw))
        .map(|c| strip_tags(&c[1]).trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| final_url.clone());
    Ok(FetchedPage {
        url: final_url,
        title,
        text,
        engine: "http".into(),
        fallbacks: Vec::new(),
    })
}

/// JSON API payloads arrive unbroken on one line, which makes offset paging and
/// per-line locate useless. Pretty-print so a reader sees one field per line and
/// keeps the raw scalars intact.
fn json_to_text(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| raw.to_string()),
        Err(_) => raw.to_string(),
    }
}

pub fn excerpt(text: &str, query: &str, max_chars: usize) -> String {
    let keywords: Vec<String> = query
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '，' | '。' | '；' | '：' | ',' | ';' | ':')
        })
        .filter(|w| w.chars().count() >= 2)
        .map(ToString::to_string)
        .collect();
    for line in text.lines() {
        if keywords.iter().any(|kw| line.contains(kw)) {
            return line.chars().take(max_chars).collect();
        }
    }
    text.lines()
        .filter(|line| line.chars().count() >= 20)
        .take(4)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "hits the network: run with cargo test -- --ignored to reconfirm"]
    fn live_exchange_json_endpoint_is_fetchable() {
        // 交易所 F10 接口：JSON 正文是合法一手数据源，先前一律报 unsupported content type。
        let url = "https://emweb.securities.eastmoney.com/PC_HSF10/CompanySurvey/PageAjax?code=SH601012";
        let page = super::fetch_http(url, &Default::default()).expect("json endpoint should fetch");
        assert!(page.text.contains('{'));
        assert!(page.text.lines().count() > 1);
    }

    #[test]
    fn json_api_payloads_become_pageable_text() {
        // 交易所公告接口返回压缩成一行的 JSON，直接当正文会让按行定位与偏移分页失效。
        let raw = r#"{"result":[{"title":"固德威：2025年年度报告","URL":"static.sse.com.cn/xx.PDF"}]}"#;
        let text = super::json_to_text(raw);
        assert!(text.lines().count() > 3);
        assert!(text.contains("2025年年度报告"));
        // 非 JSON 正文原样返回，不因解析失败丢内容。
        assert_eq!(super::json_to_text("plain body"), "plain body");
    }

    #[test]
    fn source_errors_are_not_readable_business_evidence() {
        assert!(super::validate_source_text(&format!("很抱歉，您访问的页面不存在\n{}", "网站页脚".repeat(60))).is_err());
        assert!(super::validate_source_text("\u{1f}压缩数据误解码").is_err());
        assert!(super::validate_source_text(&format!("{}\n很抱歉，您访问的页面不存在", "报告正文引用网站错误提示。".repeat(300))).is_ok());
        assert!(super::validate_source_text("公司主营业务为组件研发、制造和销售。\n来源：年度报告").is_ok());
    }

    #[test]
    fn compressed_http_bodies_decode_before_text_or_pdf_and_keep_size_limit() {
        use std::io::Write;
        let original = "<html>公开披露资料</html>".repeat(100);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(original.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        for encoding in ["gzip", ""] {
            assert_eq!(super::decode_transport_body(compressed.clone(), encoding, 10000).unwrap(), original.as_bytes());
            assert!(super::decode_transport_body(compressed.clone(), encoding, 200).is_err());
        }
        assert!(super::decode_transport_body(vec![0x1f, 0x8b, 0], "gzip", 10000).is_err());
        assert!(super::decode_transport_body(b"compressed".to_vec(), "br", 10000).is_err());
    }

    use super::decode_html_bytes;
    use super::{clamp_query, parse_deepseek_results, SearchProvider};

    #[test]
    fn html_source_keeps_tail_beyond_model_page_budget() {
        let html = format!(
            "<p>{}</p><p>FINAL CASH FLOW NOTE 123.45</p>",
            "长材料".repeat(80000)
        );
        let text = super::html_to_text(&html);
        assert!(text.chars().count() > 200_000);
        assert!(text.ends_with("FINAL CASH FLOW NOTE 123.45"));
    }

    #[test]
    fn decodes_gbk_html_without_header_charset() {
        let (bytes, _, _) =
            encoding_rs::GBK.encode("<html><title>比亚迪股份有限公司</title></html>");
        let text = decode_html_bytes(&bytes, "text/html");
        assert!(text.contains("比亚迪股份有限公司"));
        assert!(!text.contains('\u{FFFD}'));
    }

    #[test]
    fn parses_deepseek_search_results_with_ranking_metadata() {
        let body = r#"{
          "results": [
            {
              "rerank_score": 2.4,
              "title": "隆基绿能 2025 年年度报告",
              "url": "https://www.sse.com.cn/disclosure/listedinfo/announcement/c/annual.pdf",
              "snippet": "年度报告摘要",
              "summary": "公司 2025 年实现营业收入……",
              "content": "",
              "site_name": "上交所",
              "site_icon": null,
              "date": "2026-03-28T00:00:00+00:00",
              "authority": 4
            },
            {
              "rerank_score": 1.2,
              "title": "",
              "url": "https://example.com/empty-title",
              "snippet": "",
              "summary": "",
              "content": "",
              "site_name": null,
              "date": null,
              "authority": -1
            }
          ]
        }"#;
        let results =
            parse_deepseek_results(&serde_json::from_str::<serde_json::Value>(body).unwrap())
                .unwrap();
        assert_eq!(results.len(), 1, "titles are required");
        let first = &results[0];
        assert_eq!(first.site_name.as_deref(), Some("上交所"));
        assert_eq!(first.authority, Some(4));
        assert_eq!(first.rerank_score, Some(2.4));
        assert_eq!(first.date.as_deref(), Some("2026-03-28T00:00:00+00:00"));
        assert_eq!(first.summary, "公司 2025 年实现营业收入……");
        let json = first.to_json();
        assert_eq!(json["authority"], 4);
        assert_eq!(json["siteName"], "上交所");
    }

    #[test]
    fn drops_duplicate_and_non_public_search_results() {
        let body = r#"{"results": [
            {"title": "a", "url": "https://www.sse.com.cn/a", "snippet": "", "summary": "", "content": "", "site_name": null, "date": null, "authority": 3},
            {"title": "b", "url": "https://www.sse.com.cn/a", "snippet": "", "summary": "", "content": "", "site_name": null, "date": null, "authority": 3},
            {"title": "c", "url": "http://127.0.0.1/admin", "snippet": "", "summary": "", "content": "", "site_name": null, "date": null, "authority": 3}
        ]}"#;
        let results =
            parse_deepseek_results(&serde_json::from_str::<serde_json::Value>(body).unwrap())
                .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://www.sse.com.cn/a");
    }

    #[test]
    fn search_results_without_summary_fall_back_to_content() {
        let body = r#"{"results": [{"title": "t", "url": "https://example.com/x", "snippet": "s", "summary": "", "content": "正文片段", "site_name": null, "date": null, "authority": 2}]}"#;
        let results =
            parse_deepseek_results(&serde_json::from_str::<serde_json::Value>(body).unwrap())
                .unwrap();
        assert_eq!(results[0].summary, "正文片段");
        assert_eq!(results[0].snippet, "s");
    }

    #[test]
    fn provider_names_and_query_limits_are_normalised() {
        assert_eq!(
            SearchProvider::parse(" DeepSeek "),
            SearchProvider::DeepSeek
        );
        assert_eq!(SearchProvider::parse("api"), SearchProvider::DeepSeek);
        assert_eq!(SearchProvider::parse("scrape"), SearchProvider::Scrape);
        assert_eq!(SearchProvider::parse(""), SearchProvider::Auto);
        assert_eq!(SearchProvider::parse("whatever"), SearchProvider::Auto);
        assert_eq!(clamp_query("  abc  ", 2), "ab");
        assert_eq!(clamp_query("   ", 10), "");
        assert_eq!(clamp_query(&"字".repeat(200), 128).chars().count(), 128);
    }

    /// Not part of CI: needs a real key and bills one search request.
    /// `DEEPSEEK_API_KEY=sk-... cargo test live_deepseek_search -- --ignored`
    #[test]
    #[ignore = "hits the real DeepSeek Search API; needs DEEPSEEK_API_KEY"]
    fn live_deepseek_search_returns_ranked_results() {
        let Ok(key) = std::env::var("DEEPSEEK_API_KEY") else {
            return;
        };
        let opts = super::WebOptions {
            deepseek_api_key: key,
            search_provider: SearchProvider::DeepSeek,
            ..Default::default()
        };
        let outcome = super::search(
            "隆基绿能 2025 年年度报告 site:sse.com.cn",
            3,
            Some("隆基绿能 2025 年经营情况如何？"),
            &opts,
        )
        .unwrap();
        assert_eq!(outcome.engine, "deepseek");
        assert!(!outcome.results.is_empty());
        assert!(outcome.results.iter().any(|r| r.authority.is_some()));
    }

    #[test]
    fn provider_registry_credentials_are_reused_for_the_tools_api() {
        let providers = vec![
            serde_json::json!({"id": "openai", "baseUrl": "https://api.openai.com/v1", "apiKey": "sk-openai"}),
            serde_json::json!({"id": "deepseek", "baseUrl": "https://api.deepseek.com/v1", "apiKey": " sk-ds "}),
            serde_json::json!({"id": "deepseek-proxy", "baseUrl": "https://proxy.example/v1", "apiKey": "sk-proxy"}),
        ];
        assert_eq!(
            super::deepseek_credentials(&providers, Some("deepseek")),
            Some((
                "sk-ds".to_string(),
                "https://api.deepseek.com/v1".to_string()
            ))
        );
        // A non-DeepSeek preferred provider still finds the DeepSeek account.
        assert_eq!(
            super::deepseek_credentials(&providers, Some("openai")),
            Some((
                "sk-ds".to_string(),
                "https://api.deepseek.com/v1".to_string()
            ))
        );
        // A proxy registered under a DeepSeek-ish id can supply the key too.
        let only_proxy = vec![
            serde_json::json!({"id": "deepseek-proxy", "baseUrl": "https://proxy.example/v1", "apiKey": "sk-proxy"}),
        ];
        assert_eq!(
            super::deepseek_credentials(&only_proxy, None),
            Some((
                "sk-proxy".to_string(),
                "https://proxy.example/v1".to_string()
            ))
        );
        // Keys are required: a DeepSeek entry without one is not usable.
        let keyless =
            vec![serde_json::json!({"id": "deepseek", "baseUrl": "https://api.deepseek.com"})];
        assert_eq!(super::deepseek_credentials(&keyless, None), None);
        assert_eq!(super::deepseek_credentials(&[], None), None);
    }

    #[test]
    fn api_base_strips_version_and_completion_suffixes() {
        assert_eq!(
            super::normalise_api_base("https://api.deepseek.com/v1").as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(
            super::normalise_api_base(" https://api.deepseek.com/v1/chat/completions/ ").as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(
            super::normalise_api_base("https://api.deepseek.com").as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(super::normalise_api_base("   "), None);
        let opts = super::WebOptions {
            deepseek_base_url: "https://api.deepseek.com/v1".into(),
            ..Default::default()
        };
        assert_eq!(opts.api_base(), "https://api.deepseek.com");
    }

    #[test]
    fn pdf_urls_are_detected_and_get_a_readable_title() {
        assert!(super::looks_like_pdf(
            "https://static.sse.com.cn/a/2026/report.PDF?x=1"
        ));
        assert!(!super::looks_like_pdf(
            "https://static.sse.com.cn/a/report.pdf.html"
        ));
        assert!(!super::looks_like_pdf("https://example.com/a/report"));
        assert_eq!(
            super::pdf_title("https://static.sse.com.cn/a/%E5%B9%B4%E6%8A%A5.pdf?x=1"),
            "年报.pdf"
        );
        assert_eq!(
            super::pdf_title("https://static.sse.com.cn/"),
            "公开来源（PDF）"
        );
    }

    #[test]
    fn deepseek_fetch_without_key_reports_configuration_error() {
        let opts = super::WebOptions {
            fetch_provider: SearchProvider::DeepSeek,
            scrape_fallback: false,
            ..Default::default()
        };
        let err = super::fetch("https://example.com/article", &opts)
            .unwrap_err()
            .to_string();
        assert!(err.contains("DEEPSEEK_API_KEY"), "{err}");
    }

    #[test]
    fn non_public_urls_never_reach_a_provider() {
        let opts = super::WebOptions {
            fetch_provider: SearchProvider::DeepSeek,
            deepseek_api_key: "test-key".into(),
            ..Default::default()
        };
        let err = super::fetch("http://127.0.0.1:8787/api/health", &opts)
            .unwrap_err()
            .to_string();
        assert!(err.contains("refusing non-public URL"), "{err}");
    }

    /// Not part of CI: needs network access. Verifies the local PDF path that
    /// the DeepSeek Fetch API cannot cover.
    #[test]
    #[ignore = "hits the public network; checks local PDF text extraction"]
    fn live_http_pdf_fetch_extracts_text() {
        let opts = super::WebOptions {
            fetch_provider: SearchProvider::Scrape,
            ..Default::default()
        };
        let page = super::fetch("https://arxiv.org/pdf/1706.03762", &opts).unwrap();
        assert_eq!(page.engine, "http");
        assert!(
            page.text.contains("Attention"),
            "{}",
            page.text.chars().take(120).collect::<String>()
        );
        assert!(page.text.chars().count() > 5_000);
        assert_eq!(page.title, "1706.03762");
    }

    /// Not part of CI: needs a real key and bills one fetch request.
    #[test]
    #[ignore = "hits the real DeepSeek Fetch API; needs DEEPSEEK_API_KEY"]
    fn live_deepseek_fetch_returns_markdown() {
        let Ok(key) = std::env::var("DEEPSEEK_API_KEY") else {
            return;
        };
        let opts = super::WebOptions {
            deepseek_api_key: key,
            fetch_provider: SearchProvider::DeepSeek,
            scrape_fallback: false,
            ..Default::default()
        };
        let page =
            super::fetch("https://api-docs.deepseek.com/zh-cn/guides/search/", &opts).unwrap();
        assert_eq!(page.engine, "deepseek");
        assert!(
            page.text.chars().count() > 500,
            "{} chars",
            page.text.chars().count()
        );
    }
}
