//! Domain-agnostic HTTP client for the offline RAG service.
//!
//! The framework only knows the generic contract (`corpusId`, `query`,
//! `filters`, `topK`). Which corpus a task uses is declared by the frozen
//! scenario, never here.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

use crate::config::RagConfig;

pub struct RagClient {
    base_url: String,
    timeout: Duration,
}

impl RagClient {
    pub fn new(config: &RagConfig) -> Self {
        Self {
            base_url: config.base_url.trim_end_matches('/').to_string(),
            timeout: Duration::from_millis(config.timeout_ms.max(500)),
        }
    }

    fn http(&self) -> Result<reqwest::blocking::Client> {
        reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .build()
            .context("构建 RAG HTTP 客户端失败")
    }

    pub fn search(
        &self,
        corpus_id: &str,
        query: &str,
        filters: &Value,
        top_k: u32,
        expand_neighbors: bool,
    ) -> Result<Vec<Value>> {
        let body = search_body(corpus_id, query, filters, top_k, expand_neighbors);
        let response = self
            .http()?
            .post(format!("{}/v1/search", self.base_url))
            .json(&body)
            .send()
            .with_context(|| format!("调用 RAG 检索失败：{}", self.base_url))?;
        let status = response.status();
        let text = response.text().unwrap_or_default();
        if !status.is_success() {
            bail!("RAG 检索返回 {}：{}", status, truncate(&text, 400));
        }
        let payload: Value = serde_json::from_str(&text)
            .with_context(|| format!("RAG 检索响应不是合法 JSON：{}", truncate(&text, 200)))?;
        Ok(payload["hits"].as_array().cloned().unwrap_or_default())
    }

    /// Full normalized document text, used to sign exact evidence offsets.
    pub fn document(&self, corpus_id: &str, doc_id: &str) -> Result<Value> {
        let response = self
            .http()?
            .get(format!("{}/v1/docs/{}/content", self.base_url, doc_id))
            .query(&[("corpusId", corpus_id)])
            .send()
            .with_context(|| format!("读取 RAG 文档失败：{}", doc_id))?;
        let status = response.status();
        let text = response.text().unwrap_or_default();
        if !status.is_success() {
            bail!("RAG 文档读取返回 {}：{}", status, truncate(&text, 400));
        }
        serde_json::from_str(&text)
            .with_context(|| format!("RAG 文档响应不是合法 JSON：{}", truncate(&text, 200)))
    }

    pub fn health(&self) -> Result<Value> {
        let response = self.http()?.get(format!("{}/health", self.base_url)).send()?;
        Ok(response.json().unwrap_or_else(|_| json!({"status": "unknown"})))
    }
}

pub fn search_body(
    corpus_id: &str,
    query: &str,
    filters: &Value,
    top_k: u32,
    expand_neighbors: bool,
) -> Value {
    let filters = filters
        .as_object()
        .map(|object| {
            object
                .iter()
                .filter(|(_, value)| value.as_str().is_some_and(|s| !s.trim().is_empty()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<serde_json::Map<_, _>>()
        })
        .unwrap_or_default();
    json!({
        "corpusId": corpus_id,
        "query": query,
        "filters": filters,
        "topK": top_k.clamp(1, 50),
        "mode": "hybrid",
        "expandNeighbors": expand_neighbors,
    })
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn serve_once(body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn search_parses_hits_and_builds_generic_body() {
        let body = r#"{"hits":[{"chunkId":"c1","docId":"d1","content":"x","sourceLevel":"A"}]}"#;
        let base = serve_once(body);
        let client = RagClient::new(&RagConfig {
            enabled: true,
            base_url: base,
            default_top_k: 6,
            timeout_ms: 5000,
        });
        let hits = client
            .search("corpus", "资产负债率", &json!({"entity": "隆基绿能", "period": ""}), 6, true)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["docId"], "d1");
    }

    #[test]
    fn body_drops_empty_filters_and_clamps_top_k() {
        let body = search_body("c", "q", &json!({"entity": "A", "period": ""}), 999, true);
        assert_eq!(body["topK"], 50);
        assert_eq!(body["expandNeighbors"], true);
        assert_eq!(body["filters"]["entity"], "A");
        assert!(body["filters"].get("period").is_none());
    }
}
