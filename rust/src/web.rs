use anyhow::{bail, Result};
use regex::Regex;
use reqwest::blocking::Client;
use reqwest::header::ACCEPT_LANGUAGE;
use reqwest::Url;
use std::net::IpAddr;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone)]
pub struct FetchedPage {
    pub url: String,
    pub title: String,
    pub text: String,
}

/// Web budget, taken from `web:` in the configuration file.
#[derive(Debug, Clone)]
pub struct WebOptions {
    pub fetch_timeout_ms: u64,
    pub max_bytes: usize,
    pub max_fetch_chars: usize,
    pub max_results: u32,
}

impl WebOptions {
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self {
            fetch_timeout_ms: config.web.fetch_timeout_ms,
            max_bytes: config.web.max_bytes,
            max_fetch_chars: config.web.max_fetch_chars,
            max_results: config.web.max_results,
        }
    }
}

impl Default for WebOptions {
    fn default() -> Self {
        Self {
            fetch_timeout_ms: 120_000,
            max_bytes: 32 * 1024 * 1024,
            max_fetch_chars: 120_000,
            max_results: 10,
        }
    }
}

fn client(opts: &WebOptions) -> Result<Client> {
    Ok(Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36")
        .timeout(Duration::from_millis(opts.fetch_timeout_ms.max(1_000)))
        .redirect(reqwest::redirect::Policy::limited(5))
        .cookie_store(true)
        .build()?)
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
    let mut lines = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.len() > 1 {
            lines.push(line);
        }
    }
    let joined = lines.join("\n");
    joined.chars().take(200_000).collect()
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
        results.push(SearchResult {
            title,
            url,
            snippet,
        });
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
        results.push(SearchResult {
            title,
            url,
            snippet,
        });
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
        results.push(SearchResult {
            title,
            url,
            snippet,
        });
        if results.len() >= max_results {
            break;
        }
    }
    Ok(results)
}

pub fn search(query: &str, max_results: usize, opts: &WebOptions) -> Result<Vec<SearchResult>> {
    for (engine, result) in [
        ("sogou", search_sogou(query, max_results, opts)),
        ("360", search_360(query, max_results, opts)),
        ("bing", search_bing(query, max_results, opts)),
    ] {
        match result {
            Ok(results) if !results.is_empty() => {
                tracing::info!(engine, query, results = results.len(), "web search");
                return Ok(results);
            }
            Ok(_) => tracing::warn!(engine, query, "search returned no results"),
            Err(err) => tracing::warn!(engine, query, error = %err, "search failed"),
        }
    }
    Ok(Vec::new())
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

pub fn fetch(url: &str, opts: &WebOptions) -> Result<FetchedPage> {
    if !is_public_url(url) {
        bail!("refusing non-public URL: {}", url);
    }
    let client = client(opts)?;
    let response = client.get(url).send()?;
    if !response.status().is_success() {
        bail!("fetch HTTP {}", response.status());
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
    if !(content_type.contains("text/html")
        || content_type.contains("text/plain")
        || content_type.contains("application/xhtml"))
    {
        bail!("unsupported content type: {}", content_type);
    }
    let bytes = response.bytes()?;
    if bytes.len() > opts.max_bytes {
        bail!("response too large");
    }
    let raw = decode_html_bytes(&bytes, &content_type);
    let text = if content_type.contains("text/plain") {
        raw.chars().take(opts.max_fetch_chars).collect()
    } else {
        html_to_text(&raw)
    };
    if text.chars().count() < 200 {
        bail!("page text too short");
    }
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
    })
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

pub fn query_from_brief(brief: &str) -> String {
    let year = Regex::new(r"20\d{2}")
        .ok()
        .and_then(|re| re.find(brief).map(|m| m.as_str().to_string()))
        .unwrap_or_else(|| "2025".to_string());
    let base = if brief.contains("新能源") || brief.contains("能源") {
        "新能源行业".to_string()
    } else if brief.contains("光伏") {
        "光伏行业".to_string()
    } else if brief.contains("储能") {
        "储能行业".to_string()
    } else if brief.contains("风电") {
        "风电行业".to_string()
    } else {
        let cleaned = brief
            .replace("银行信贷", " ")
            .replace("信贷", " ")
            .replace("视角", " ")
            .replace("分析", " ")
            .replace("的情况", " ")
            .replace("请", " ")
            .replace("从", " ");
        let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() {
            "行业".to_string()
        } else {
            cleaned.chars().take(40).collect()
        }
    };
    format!("{} {} 发展 报告 数据 官网", base, year)
}

#[cfg(test)]
mod tests {
    use super::decode_html_bytes;

    #[test]
    fn decodes_gbk_html_without_header_charset() {
        let (bytes, _, _) =
            encoding_rs::GBK.encode("<html><title>比亚迪股份有限公司</title></html>");
        let text = decode_html_bytes(&bytes, "text/html");
        assert!(text.contains("比亚迪股份有限公司"));
        assert!(!text.contains('\u{FFFD}'));
    }
}
