//! Semantic report-shape validation.
//!
//! The shape contract calibrates meaning, not wording: a section counts as
//! present when its intent is covered (any synonym), headings may be reworded,
//! subsections may be merged, and table columns may be reordered. Only three
//! things block: a required intent that cannot be found, an out-of-order
//! section sequence, and a forbidden internal identifier (fidelity).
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
    let mut best: Option<usize> = heads
        .iter()
        .filter(|(_, h)| synonyms.iter().any(|s| compact(h).contains(s)))
        .map(|(i, _)| *i)
        .min();
    if best.is_none() {
        // Fall back to a body hit so a merged section is not mis-ordered.
        let compact_body = compact(body);
        if synonyms.iter().any(|s| compact_body.contains(s)) {
            best = Some(usize::MAX / 2);
        }
    }
    best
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
                issues.push(ShapeIssue::error(
                    "SHAPE_SEQUENCE_ORDER",
                    id,
                    format!("章节顺序与契约冲突：「{id}」出现在「{last_id}」之前"),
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
    fn out_of_order_blocks() {
        let md = "# 情景分析\n\n两情景。\n\n# 评分概览\n\n五维。\n\n# 合规准入\n\n四类清单。\n";
        let issues = validate(md, &shape());
        assert!(issues.iter().any(|i| i.code == "SHAPE_SEQUENCE_ORDER"));
    }

    #[test]
    fn internal_identifier_blocks() {
        let md = "# 评分概览\n\n五维。\n\n# 合规准入\n\n四类清单。\n\n# 情景分析\n\n情景。find_abc12345\n";
        let issues = validate(md, &shape());
        assert!(issues.iter().any(|i| i.code == "SHAPE_INTERNAL_IDENTIFIER"));
    }
}
