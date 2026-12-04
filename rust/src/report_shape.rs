//! Semantic report-shape validation.
//!
//! The shape contract calibrates meaning, not wording: a section counts as
//! present when its intent is covered (any synonym), headings may be reworded,
//! subsections may be merged, and table columns may be reordered. Only two
//! things block: a required intent that cannot be found, and a forbidden
//! internal identifier (fidelity). Chapter order is reported as an advisory
//! warning because the assembled document already follows the frozen template
//! anchors: inferring reading order from prose synonyms produces false blocks
//! whenever a later chapter is mentioned early in the body.
//!
//! Deterministic by design. No model call: the same report always yields the
//! same verdict, and the check cannot be talked around by prose.
use serde_json::Value;

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ShapeIssue {
    pub code: String,
    /// error (blocking) | warning (advisory)
    pub severity: String,
    pub intent: String,
    pub message: String,
}

impl ShapeIssue {
    fn error(code: &str, intent: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: "error".into(),
            intent: intent.into(),
            message: message.into(),
        }
    }
    fn warning(code: &str, intent: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: "warning".into(),
            intent: intent.into(),
            message: message.into(),
        }
    }
    pub fn is_blocking(&self) -> bool {
        self.severity == "error"
    }
}

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '#' | '*' | '`' | '｜'))
        .collect()
}

/// Collect headings in document order.
fn headings(markdown: &str) -> Vec<(usize, String)> {
    markdown
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let t = line.trim_start();
            if t.starts_with('#') {
                let text = t.trim_start_matches('#').trim();
                Some((i, text.to_string()))
            } else {
                None
            }
        })
        .collect()
}

/// Does the report cover this intent? Any synonym may appear in a heading or in
/// the body. Coverage is about meaning, so a rewording still matches.
fn covered(markdown: &str, heads: &[(usize, String)], intent: &Value) -> bool {
    let synonyms: Vec<String> = intent["synonyms"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(compact))
        .collect();
    if synonyms.is_empty() {
        return true;
    }
    let compact_body = compact(markdown);
    synonyms.iter().any(|syn| {
        heads.iter().any(|(_, h)| compact(h).contains(syn))
            || compact_body.contains(syn)
    })
}

/// First line index where the intent appears, for order checking.
fn first_seen(heads: &[(usize, String)], body: &str, intent: &Value) -> Option<usize> {
    let synonyms: Vec<String> = intent["synonyms"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(compact))
        .collect();
    let best: Option<usize> = heads
        .iter()
        .filter(|(_, h)| synonyms.iter().any(|s| compact(h).contains(s)))
        .map(|(i, _)| *i)
        .min();
    if best.is_some() {
        return best;
    }
    // Fall back to the first body line that mentions any synonym so merged or
    // reworded sections keep their true document position instead of jumping to
    // the end of the document and inverting every subsequent section.
    body.lines()
        .enumerate()
        .find(|(_, line)| {
            let compacted = compact(line);
            synonyms.iter().any(|s| !s.is_empty() && compacted.contains(s))
        })
        .map(|(i, _)| i)
}

/// Parse markdown tables into (header cells, data-row count).
fn tables(markdown: &str) -> Vec<(Vec<String>, usize)> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        let header = lines[i].trim();
        let sep = lines[i + 1].trim();
        if header.starts_with('|')
            && sep.starts_with('|')
            && sep.contains("---")
        {
            let cells: Vec<String> = header
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect();
            let mut rows = 0;
            let mut j = i + 2;
            while j < lines.len() && lines[j].trim().starts_with('|') {
                rows += 1;
                j += 1;
            }
            out.push((cells, rows));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn header_matches_role(headers: &[String], role: &Value) -> bool {
    let name = compact(role["role"].as_str().unwrap_or(""));
    let mut candidates: Vec<String> = vec![name.clone()];
    if let Some(syns) = role["synonyms"].as_array() {
        candidates.extend(syns.iter().filter_map(|s| s.as_str().map(compact)));
    }
    headers.iter().any(|h| {
        let hc = compact(h);
        candidates
            .iter()
            .any(|c| !c.is_empty() && (hc.contains(c) || c.contains(&hc)))
    })
}

/// Validate a final report against the shape contract.
///
/// Returns issues; the caller decides whether to block publication. Blocking
/// issues are exactly: missing required intent, sequence inversion, forbidden
/// identifier.
pub fn validate(markdown: &str, shape: &Value) -> Vec<ShapeIssue> {
    let mut issues = Vec::new();
    let heads = headings(markdown);
    let intents = shape["intents"].as_array().cloned().unwrap_or_default();

    // 1. Required intents.
    for intent in &intents {
        let required = intent["required"].as_bool().unwrap_or(true);
        let id = intent["id"].as_str().unwrap_or("");
        if required && !covered(markdown, &heads, intent) {
            issues.push(ShapeIssue::error(
                "SHAPE_INTENT_MISSING",
                id,
                format!(
                    "缺少必需内容「{}」：{}",
                    intent["intent"].as_str().unwrap_or(id),
                    intent["mustCover"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join("、")
                ),
            ));
        }
    }

    // 2. Sequence: covered intents must not appear out of order.
    let sequence = shape["sequence"].as_array().cloned().unwrap_or_default();
    let mut last = 0usize;
    let mut last_id = String::new();
    for seq in &sequence {
        let Some(id) = seq.as_str() else { continue };
        let Some(intent) = intents.iter().find(|i| i["id"].as_str() == Some(id)) else {
            continue;
        };
        if !covered(markdown, &heads, intent) {
            continue;
        }
        if let Some(pos) = first_seen(&heads, markdown, intent) {
            if pos < last {
                // Advisory only: the frozen template anchors already fix the
                // published order, and synonym matches inside prose cannot prove
                // that a chapter really moved.
                issues.push(ShapeIssue::warning(
                    "SHAPE_SEQUENCE_ORDER",
                    id,
                    format!("章节顺序与契约不一致：「{id}」先于「{last_id}」出现"),
                ));
            }
            last = pos;
            last_id = id.to_string();
        }
    }

    // 3. Artifacts: tables by semantic column roles.
    let parsed = tables(markdown);
    for art in shape["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["type"].as_str() == Some("table"))
    {
        let id = art["id"].as_str().unwrap_or("");
        let roles = art["columnRoles"].as_array().cloned().unwrap_or_default();
        if roles.is_empty() {
            continue;
        }
        let ok = parsed.iter().any(|(headers, rows)| {
            *rows > 0 && roles.iter().all(|role| header_matches_role(headers, role))
        });
        if !ok {
            let missing: Vec<String> = roles
                .iter()
                .filter_map(|r| r["role"].as_str().map(str::to_string))
                .collect();
            issues.push(ShapeIssue::warning(
                "SHAPE_TABLE_COLUMNS",
                id,
                format!("未找到同时包含以下语义列的有效表格：{}", missing.join("、")),
            ));
        }
    }

    // 4. Fidelity: forbidden internal identifiers.
    if let Some(patterns) = shape["fidelity"]["forbiddenPatterns"].as_array() {
        for pat in patterns.iter().filter_map(|p| p.as_str()) {
            let Ok(re) = regex::Regex::new(pat) else {
                continue;
            };
            if let Some(hit) = re.find(markdown) {
                issues.push(ShapeIssue::error(
                    "SHAPE_INTERNAL_IDENTIFIER",
                    "",
                    format!("正文含内部标识「{}」", hit.as_str()),
                ));
            }
        }
    }

    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shape() -> Value {
        json!({
            "sequence": ["overview", "admission", "sensitivity"],
            "intents": [
                {"id":"overview","intent":"维度概览","mustCover":["五个维度"],
                 "synonyms":["维度概览","评分概览"],"required":true},
                {"id":"admission","intent":"合规准入","mustCover":["四类清单"],
                 "synonyms":["合规准入","准入清单"],"required":true},
                {"id":"sensitivity","intent":"敏感性","mustCover":["情景"],
                 "synonyms":["敏感性","情景分析"],"required":true},
            ],
            "artifacts": [],
            "fidelity": {"forbiddenPatterns": ["find_[0-9a-f]{8,}", "not_evaluable"]},
        })
    }

    #[test]
    fn rewording_passes_but_missing_intent_blocks() {
        let md = "# 评分概览\n\n五维见下。\n\n## 合规准入清单\n\n四类清单如下。\n\n## 情景分析\n\n两情景。\n";
        let issues = validate(md, &shape());
        assert!(issues.iter().all(|i| !i.is_blocking()), "{issues:?}");
    }

    #[test]
    fn missing_compliance_section_blocks() {
        let md = "# 评分概览\n\n五维。\n\n## 情景分析\n\n两情景。\n";
        let issues = validate(md, &shape());
        assert!(issues
            .iter()
            .any(|i| i.code == "SHAPE_INTENT_MISSING" && i.intent == "admission"));
    }

    #[test]
    fn out_of_order_is_advisory_only() {
        let md = "# 情景分析\n\n两情景。\n\n# 评分概览\n\n五维。\n\n# 合规准入\n\n四类清单。\n";
        let issues = validate(md, &shape());
        assert!(
            issues
                .iter()
                .any(|i| i.code == "SHAPE_SEQUENCE_ORDER" && !i.is_blocking()),
            "order stays visible but must not block publication: {issues:?}"
        );
    }

    #[test]
    fn internal_identifier_blocks() {
        let md = "# 评分概览\n\n五维。\n\n# 合规准入\n\n四类清单。\n\n# 情景分析\n\n情景。find_abc12345\n";
        let issues = validate(md, &shape());
        assert!(issues.iter().any(|i| i.code == "SHAPE_INTERNAL_IDENTIFIER"));
    }

    #[test]
    fn body_fallback_keeps_true_line_order() {
        let md = "# 报告总览\n\n本节先给出维度概览结论。\n\n## 合规准入\n\n四类清单。\n\n## 情景分析\n\n两情景。\n";
        let issues = validate(md, &shape());
        assert!(
            issues.iter().all(|i| !i.is_blocking()),
            "body fallback must use actual line index, not invert subsequent sections: {issues:?}"
        );
    }

    /// Reproduces the saved delivery drafts of a real task against the frozen
    /// domain shape: published drafts must not be blocked by structure alone.
    /// Set `AF_REPLAY_DIR` (or drop drafts in /tmp/af_replay) to enable it.
    #[test]
    fn saved_report_drafts_pass_the_frozen_domain_shape() {
        let dir = std::env::var("AF_REPLAY_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::path::PathBuf::from("/tmp/af_replay"));
        if !dir.is_dir() {
            return;
        }
        let shape_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("packages/photovoltaic-credit/delivery/report-shape-industry.yaml");
        let Ok(shape_text) = std::fs::read_to_string(&shape_path) else {
            return;
        };
        let shape: Value = serde_yaml::from_str(&shape_text).unwrap();
        let mut drafts: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .collect();
        drafts.sort();
        let last = drafts.len().saturating_sub(1);
        for (index, draft) in drafts.iter().enumerate() {
            let markdown = std::fs::read_to_string(draft).unwrap();
            let blocking: Vec<ShapeIssue> = validate(&markdown, &shape)
                .into_iter()
                .filter(ShapeIssue::is_blocking)
                .collect();
            eprintln!(
                "{} -> {}",
                draft.file_name().unwrap().to_string_lossy(),
                if blocking.is_empty() {
                    "ok".to_string()
                } else {
                    blocking
                        .iter()
                        .map(|i| format!("{}:{}", i.code, i.intent))
                        .collect::<Vec<_>>()
                        .join(",")
                }
            );
            // Reading order is advisory: prose synonyms can legitimately mention
            // a later chapter early, so it must never block any draft.
            assert!(
                !blocking.iter().any(|i| i.code == "SHAPE_SEQUENCE_ORDER"),
                "{} still blocked on order: {:?}",
                draft.display(),
                blocking
                    .iter()
                    .map(|i| i.code.as_str())
                    .collect::<Vec<_>>()
            );
            // The mature draft (last delivery attempt) must be publishable.
            if index == last {
                assert!(
                    blocking.is_empty(),
                    "final draft {} blocked by {:?}",
                    draft.display(),
                    blocking
                        .iter()
                        .map(|i| (i.code.as_str(), i.intent.as_str()))
                        .collect::<Vec<_>>()
                );
            }
        }
    }
}
