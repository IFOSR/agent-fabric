//! Reader-facing report presentation. Numeric charts use confirmed claims only.
use crate::calculation::{canonical_scope, canonical_unit};
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::BTreeMap;

/// Kept as a typed error all the way to the HTTP/tool boundary.
#[derive(Debug, Clone)]
pub struct ValidationFailure(pub Value);
impl std::fmt::Display for ValidationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "报告检查未通过（{}项）：{}",
            self.0["issues"].as_array().map_or(0, Vec::len),
            self.0["issues"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|i| format!(
                    "章节 {}：{}",
                    i["section"].as_str().unwrap_or("报告"),
                    i["message"].as_str().unwrap_or("检查失败")
                ))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}
impl std::error::Error for ValidationFailure {}

pub fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// Compile table structure, never facts or arithmetic. Numeric cells name an
/// explicit claim selector and pass through the prose source and unit checks.
/// No implicit finding selection or missing-value zero is allowed.
pub fn compile_tables(section: &Value) -> Result<String> {
    let body = section["body"].as_str().unwrap_or("");
    let tables = match section.get("tables") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("tables 必须是数组"))?,
    };
    if tables.len() > 12 {
        bail!("每章最多十二张结构化表");
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut compiled = BTreeMap::new();
    for table in tables {
        let id = table["id"].as_str().unwrap_or("");
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || !ids.insert(id.to_string())
        {
            bail!("结构化表 id 必须唯一且由字母、数字、下划线或短横线组成（最多六十四字节）");
        }
        let text = |v: &Value| -> Result<String> {
            let s = v
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("表 {} 的标题、表头和 text 必须是文本", id))?;
            if s.contains("{{") || s.contains("}}") || s.chars().any(char::is_control) {
                bail!(
                    "表 {} 的文本不能含占位符或控制字符；数值请用 claim 单元格",
                    id
                );
            }
            Ok(cell(s))
        };
        let columns = table["columns"]
            .as_array()
            .filter(|a| (2..=12).contains(&a.len()))
            .ok_or_else(|| anyhow::anyhow!("表 {} 需要二至十二列", id))?;
        let headers = columns.iter().map(text).collect::<Result<Vec<_>>>()?;
        if headers.iter().any(|h| h.trim().is_empty()) {
            bail!("表 {} 的表头不能为空", id);
        }
        let rows = table["rows"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 100)
            .ok_or_else(|| anyhow::anyhow!("表 {} 需要一至一百行", id))?;
        let mut markdown = String::new();
        if let Some(title) = table.get("title") {
            markdown.push_str(&format!("**{}**\n\n", text(title)?));
        }
        markdown.push_str(&format!(
            "| {} |\n| {} |\n",
            headers.join(" | "),
            vec!["---"; headers.len()].join(" | ")
        ));
        for row in rows {
            let cells = row
                .as_array()
                .filter(|a| a.len() == headers.len())
                .ok_or_else(|| anyhow::anyhow!("表 {} 行列数不一致", id))?;
            let mut rendered = Vec::new();
            for entry in cells {
                let object = entry.as_object().filter(|o| o.len() == 1).ok_or_else(|| {
                    anyhow::anyhow!("表 {} 的每个单元格必须且只能提供 text 或 claim", id)
                })?;
                rendered.push(if let Some(selector) = object.get("claim") {
                    let selector = selector
                        .as_str()
                        .filter(|s| {
                            !s.trim().is_empty()
                                && !s.chars().any(|c| c == '{' || c == '}' || c.is_control())
                        })
                        .ok_or_else(|| anyhow::anyhow!("表 {} 的 claim 需要有效 selector", id))?;
                    format!("{{{{claim:{}}}}}", selector.trim())
                } else if let Some(value) = object.get("text") {
                    text(value)?
                } else {
                    bail!("表 {} 的单元格只接受 text 或 claim，不接受手填数值", id);
                });
            }
            markdown.push_str(&format!("| {} |\n", rendered.join(" | ")));
        }
        let marker = format!("{{{{table:{id}}}}}");
        if body.matches(&marker).count() != 1 {
            bail!("表 {} 必须在正文用 {} 定位一次", id, marker);
        }
        compiled.insert(marker, markdown);
    }
    // One pass over the original body: generated content cannot add references.
    let pattern = regex::Regex::new(r"\{\{table:[^}]*\}\}").unwrap();
    let mut output = String::new();
    let mut end = 0;
    for marker in pattern.find_iter(body) {
        output.push_str(&body[end..marker.start()]);
        output.push_str(
            compiled
                .get(marker.as_str())
                .ok_or_else(|| anyhow::anyhow!("正文引用了未提供的结构化表 {}", marker.as_str()))?,
        );
        end = marker.end();
    }
    output.push_str(&body[end..]);
    if output.contains("{{table:") {
        bail!("table 占位符未闭合");
    }
    Ok(output)
}
fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
pub fn claims(findings: &[&Value]) -> Vec<Value> {
    findings
        .iter()
        .flat_map(|f| {
            let mut claims = f["claims"].as_array().cloned().unwrap_or_else(|| {
                serde_json::from_str::<Vec<Value>>(f["claims"].as_str().unwrap_or("[]"))
                    .unwrap_or_default()
            });
            // Server-owned provenance on copies only. Never trust a claim-supplied
            // finding identity or change the persisted fact/calculation chain.
            for claim in &mut claims {
                if claim.is_object() {
                    claim["_reportFindingId"] = f["id"].clone();
                }
            }
            claims
        })
        .collect()
}
/// Replace `{{claim:<metric>}}` placeholders in a module payload with the
/// server-held value. Module content is the published payload, so unresolved
/// placeholders must be rejected instead of leaking into the assembled document.
pub fn render_claim_text(text: &str, all: &[Value]) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{claim:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "{{claim:".len()..];
        let Some(end) = after.find("}}") else {
            bail!(
                "claim 占位符未闭合：{}",
                rest[start..].chars().take(40).collect::<String>()
            );
        };
        let selector = after[..end].trim();
        let claim = resolve_claim(selector, all)?;
        out.push_str(&value_text(claim));
        rest = without_repeated_unit(&after[end + 2..], claim);
    }
    out.push_str(rest);
    Ok(out)
}

pub fn resolve_claim<'a>(selector: &str, all: &'a [Value]) -> Result<&'a Value> {
    let matches: Vec<_> = all.iter().filter(|c| claim_matches(selector, c)).collect();
    let unbound = selector
        .rsplit_once('!')
        .map(|(s, _)| s)
        .unwrap_or(selector);
    let scope = unbound.rsplit_once('#').map(|(_, s)| s);
    let Some(first) = matches.first() else {
        bail!("指标 {} 未核实：请在本章 finding 中绑定证据", selector);
    };
    fn optional_text<'a>(value: &'a Value, key: &str) -> &'a str {
        value[key].as_str().unwrap_or("").trim()
    }
    fn both_nonempty_differ(a: &str, b: &str) -> bool {
        !a.is_empty() && !b.is_empty() && a != b
    }
    if matches.iter().any(|c| {
        c["value"] != first["value"]
            || canonical_unit(c["unit"].as_str().unwrap_or(""))
                != canonical_unit(first["unit"].as_str().unwrap_or(""))
            || both_nonempty_differ(
                optional_text(c, "period"),
                optional_text(first, "period"),
            )
            || both_nonempty_differ(
                optional_text(c, "entity"),
                optional_text(first, "entity"),
            )
            || both_nonempty_differ(
                canonical_scope(optional_text(c, "scope")),
                canonical_scope(optional_text(first, "scope")),
            )
    }) {
        let candidates: std::collections::BTreeSet<_> = matches.iter().map(|c| serde_json::json!({
            "findingId":c["_reportFindingId"],"entity":c["entity"],"period":c["period"],"scope":c["scope"],"value":c["value"],"unit":c["unit"],"evidenceId":c["evidenceId"]
        }).to_string()).collect();
        bail!("指标 {} 有冲突值或口径；不同期间用 metric@period、不同分部/列报基础用 metric@period#scope 消歧；核实原文后可用 metric@period#scope!findingId 显式选择本章已绑定结论中的指标，或调整本章 findingIds，不得自动取最新值。候选（共{}项，最多列12项）：{}", selector, candidates.len(), candidates.iter().take(12).cloned().collect::<Vec<_>>().join("；"));
    }
    let scoped: Vec<_> = matches
        .iter()
        .copied()
        .filter(|c| scope.is_none_or(|s| c["scope"].as_str() == Some(s)))
        .collect();
    if let Some(claim) = scoped
        .iter()
        .copied()
        .find(|c| !optional_text(c, "entity").is_empty())
    {
        return Ok(claim);
    }
    if let Some(claim) = scoped.first() {
        return Ok(*claim);
    }
    if let Some(claim) = matches
        .iter()
        .copied()
        .find(|c| !optional_text(c, "entity").is_empty())
    {
        return Ok(claim);
    }
    Ok(*first)
}
pub fn claim_matches(selector: &str, claim: &Value) -> bool {
    let (selector, finding) = selector
        .rsplit_once('!')
        .map(|(m, f)| (m, Some(f)))
        .unwrap_or((selector, None));
    let (selector, scope) = selector
        .rsplit_once('#')
        .map(|(m, s)| (m, Some(s)))
        .unwrap_or((selector, None));
    let (metric, period) = selector
        .rsplit_once('@')
        .map(|(m, p)| (m, Some(p)))
        .unwrap_or((selector, None));
    claim["metric"].as_str() == Some(metric)
        && finding.is_none_or(|f| !f.is_empty() && claim["_reportFindingId"].as_str() == Some(f))
        && period.is_none_or(|p| claim["period"].as_str() == Some(p))
        && scope.is_none_or(|s| {
            claim["scope"]
                .as_str()
                .is_some_and(|actual| canonical_scope(actual) == canonical_scope(s))
        })
}
pub fn metric_selectors(section: &Value) -> Vec<String> {
    let pattern = regex::Regex::new(r"\{\{claim:([^}]+)\}\}").unwrap();
    let mut out = Vec::new();
    let compiled = compile_tables(section)
        .unwrap_or_else(|_| section["body"].as_str().unwrap_or("").to_string());
    for field in ["body", "title"] {
        if let Some(text) = if field == "body" {
            Some(compiled.as_str())
        } else {
            section[field].as_str()
        } {
            out.extend(pattern.captures_iter(text).map(|c| c[1].trim().to_string()));
        }
    }
    if let Some(assessments) = section["assessments"].as_array() {
        for a in assessments {
            for field in ["analysis", "creditImpact", "nextAction", "reason"] {
                if let Some(text) = a[field].as_str() {
                    out.extend(pattern.captures_iter(text).map(|c| c[1].trim().to_string()));
                }
            }
            for text in a["review"]
                .as_object()
                .into_iter()
                .flat_map(|r| r.values())
                .filter_map(Value::as_str)
            {
                out.extend(pattern.captures_iter(text).map(|c| c[1].trim().to_string()));
            }
        }
    }
    if let Some(charts) = section["charts"].as_array() {
        for chart in charts {
            for field in ["title", "caption"] {
                if let Some(text) = chart[field].as_str() {
                    out.extend(pattern.captures_iter(text).map(|c| c[1].trim().to_string()));
                }
            }
            if let Some(steps) = chart["steps"].as_array() {
                for step in steps {
                    if let Some(text) = step.as_str() {
                        out.extend(pattern.captures_iter(text).map(|c| c[1].trim().to_string()));
                    }
                }
            }
            if let Some(metrics) = chart["metrics"].as_array() {
                out.extend(
                    metrics
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string),
                );
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn verify_source_excerpt(
    claim: &Value,
    evidence: &Value,
    source_body: Option<&str>,
) -> Result<()> {
    let metric = claim["metric"].as_str().unwrap_or("");
    let eid = claim["evidenceId"].as_str().unwrap_or("");
    if eid.is_empty() || evidence["id"].as_str() != Some(eid) {
        bail!("指标 {} 的证据 {} 不存在", metric, eid);
    }
    let quote = evidence["quote"].as_str().unwrap_or("").trim();
    let claimed_quote = claim["quote"].as_str().unwrap_or("").trim();
    if let Some(source) = source_body.filter(|_| !claimed_quote.is_empty()) {
        let normalized = source.replace('\\', "");
        let numbers = regex::Regex::new(r"[-+]?\d[\d,]*(?:\.\d+)?").unwrap();
        let source_numbers: std::collections::BTreeSet<String> = numbers
            .find_iter(&normalized)
            .map(|m| {
                m.as_str()
                    .replace(',', "")
                    .trim_start_matches('+')
                    .to_string()
            })
            .collect();
        let anchors: Vec<String> = numbers
            .find_iter(claimed_quote)
            .filter_map(|m| {
                let token = m
                    .as_str()
                    .replace(',', "")
                    .trim_start_matches('+')
                    .to_string();
                if token.len() == 4 && (token.starts_with("19") || token.starts_with("20")) {
                    return None;
                }
                Some(token)
            })
            .collect();
        if anchors.is_empty() || anchors.iter().any(|token| !source_numbers.contains(token)) {
            bail!("指标 {} 的证据 {} 引用的数值未全部出现在所绑定的原文快照中；需重新定位同页原文或拆分为多个证据", metric, eid);
        }
        let compact = |text: &str| {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        };
        if !compact(&normalized).contains(&compact(claimed_quote)) {
            bail!(
                "指标 {} 的 quote 必须是来源中连续存在的原文，不能拼接零散数字；请重新定位摘录",
                metric
            );
        }
        return Ok(());
    }
    let generic = [
        "Advertisement",
        "You searched",
        "财经首页",
        "您当前位置",
        "网页导航",
        "China 简体中文",
        "AI/HBM/服务器",
    ];
    if quote.chars().count() < 12
        || !quote.chars().any(|c| c.is_ascii_digit())
        || generic.iter().any(|prefix| quote.starts_with(prefix))
    {
        bail!("指标 {} 的证据 {} 仅有导航、广告或无数值的摘录，不能支撑报告数值；请重新定位原文并复核", metric, eid);
    }
    Ok(())
}

pub fn display_number(claim: &Value) -> (f64, String) {
    let value = claim["value"].as_f64().unwrap_or(0.0);
    let metric = claim["metric"].as_str().unwrap_or("");
    let unit = canonical_unit(claim["unit"].as_str().unwrap_or(""));
    let percent = [
        "margin",
        "asset_liability_ratio",
        "debt_ratio",
        "equity_ratio",
        "concentration",
        "share",
        "utilization",
        "roe",
        "roa",
        "logistics_cost_ratio",
        "cash_current_liabilities_ratio",
        "asset_cash_return",
        "sensitivity.assumptions",
    ]
    .iter()
    .any(|s| metric.contains(s));
    match unit {
        "ratio"
            if metric == "sensitivity.assumptions.margin_change"
                || metric == "sensitivity.assumptions.logistics_cost_ratio_change" =>
        {
            (value * 100.0, "个百分点".into())
        }
        "ratio" if percent => (value * 100.0, "%".into()),
        "ratio" => (value, "倍（比值）".into()),
        "percent" | "%" => (value, "%".into()),
        "times" if metric.contains("_turnover.") => (value, "次/年".into()),
        "times" | "factor" => (value, "倍".into()),
        "cny" | "元" => (value / 100_000_000.0, "亿元".into()),
        "GW" | "gw" => (value, "GW".into()),
        "days" => (value, "天".into()),
        "point" if metric.starts_with("score.") => (value, "分".into()),
        "point" => (value, "点".into()),
        "celsius" | "°C" | "摄氏度" => (value, "°C".into()),
        _ if unit.is_empty() => (value, String::new()),
        _ if unit.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') => {
            (value, format!(" {}", unit))
        }
        _ => (value, unit.to_string()),
    }
}
pub fn value_text(claim: &Value) -> String {
    let (value, unit) = display_number(claim);
    format!(
        "{}{}",
        crate::domain::checker::fmt_num((value * 10000.0).round() / 10000.0),
        unit
    )
}
/// A claim renders its own canonical unit. Consume an immediately repeated
/// unit of that same dimension from model prose, without touching the value.
pub fn without_repeated_unit<'a>(tail: &'a str, claim: &Value) -> &'a str {
    let unit = canonical_unit(claim["unit"].as_str().unwrap_or(""));
    let (_, display) = display_number(claim);
    let alternatives: Vec<&str> = match unit {
        "cny" | "元" => vec!["人民币元", "亿元", "万元", "元"],
        "GW" | "gw" => vec!["吉瓦", "GW", "gw"],
        "times" | "factor" => vec!["次/年", "倍", "次"],
        "days" => vec!["天"],
        "percent" | "%" => vec!["%", "％"],
        "ratio" if display == "%" => vec!["%", "％"],
        "ratio" if display == "个百分点" => vec!["个百分点"],
        _ => vec![unit],
    };
    let trimmed = tail.trim_start_matches([' ', '\t']);
    for suffix in alternatives.into_iter().filter(|s| !s.is_empty()) {
        if let Some(rest) = trimmed.strip_prefix(suffix) {
            return rest;
        }
    }
    tail
}

/// Only normalize presentation with an exact semantic heading match. The
/// substantive paragraphs, required columns and chart requirements stay intact.
pub fn normalize_section(body: &str, spec: &crate::scenario::schema::DeliverySectionDef) -> String {
    let numbering =
        regex::Regex::new(r"^(?:[（(]?[0-9一二三四五六七八九十]+[）).、．]\s*)").unwrap();
    body.lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                let text = trimmed.trim_start_matches('#').trim();
                let plain = numbering.replace(text, "");
                let compact =
                    |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
                if let Some(heading) = spec
                    .required_headings
                    .iter()
                    .find(|h| compact(h) == compact(&plain))
                {
                    return format!("### {heading}");
                }
            }
            if trimmed.starts_with('|') {
                return trimmed
                    .split('|')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" | ")
                    .trim()
                    .to_string();
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn validate_section(
    body: &str,
    spec: &crate::scenario::schema::DeliverySectionDef,
    chart_count: usize,
) -> Result<()> {
    let headings: Vec<_> = body
        .lines()
        .filter_map(|line| line.trim().strip_prefix("### ").map(str::trim))
        .collect();
    let missing: Vec<_> = spec
        .required_headings
        .iter()
        .filter(|h| !headings.contains(&h.as_str()))
        .collect();
    if !missing.is_empty() {
        bail!(
            "章节 {} 缺少必答小节：{}；材料不足也需保留小节并说明缺口、影响与补证方式",
            spec.key,
            missing
                .iter()
                .map(|h| h.as_str())
                .collect::<Vec<_>>()
                .join("、")
        );
    }
    for heading in &spec.required_headings {
        let content = body
            .lines()
            .skip_while(|line| line.trim() != format!("### {heading}"))
            .skip(1)
            .take_while(|line| !line.trim_start().starts_with('#'))
            .filter(|line| {
                let line = line.trim();
                !line.is_empty()
                    && !line.starts_with('|')
                    && !line.starts_with("![")
                    && !line.starts_with("---")
            })
            .collect::<Vec<_>>()
            .join(" ");
        if content.chars().count() < 18 {
            bail!("章节 {} 的必答小节「{}」缺少实质分析；资料不足也需说明缺口、对判断的影响和补证方式", spec.key, heading);
        }
    }
    if spec.require_table && !body.lines().any(|l| l.contains('|') && l.contains("---")) {
        bail!(
            "章节 {} 必须提供可读的比较/评价表，缺失值标注待核实，不填零",
            spec.key
        );
    }
    for (heading, columns) in &spec.required_tables {
        let lines: Vec<_> = body
            .lines()
            .skip_while(|line| line.trim() != format!("### {heading}"))
            .skip(1)
            .take_while(|line| !line.trim_start().starts_with('#'))
            .collect();
        let matched = lines.windows(2).any(|pair| {
            let separator = pair[1].trim();
            separator.starts_with('|')
                && separator.contains("---")
                && columns
                    .iter()
                    .all(|column| pair[0].split('|').any(|cell| cell.trim() == column))
        });
        if !matched {
            bail!(
                "章节 {} 小节 {} 缺少专业分析表，表头必须包含：{}",
                spec.key,
                heading,
                columns.join("、")
            );
        }
    }
    if spec.require_chart && chart_count == 0 {
        bail!("章节 {} 必须提供 charts：有可比数据用趋势图，无可比数据用明确标注的定性传导图，不编造数值", spec.key);
    }
    Ok(())
}

/// Data URLs keep native Markdown self-contained and PDF export offline.
/// Generated SVG is deliberately limited to text and basic shapes.
pub fn safe_chart_uri(uri: &str) -> bool {
    let Some(encoded) = uri.strip_prefix("data:image/svg+xml,") else {
        return false;
    };
    let Ok(svg) = urlencoding::decode(encoded) else {
        return false;
    };
    if !svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" ") || svg.len() > 100_000 {
        return false;
    }
    let tags = regex::Regex::new(r"<[^>]*>").unwrap();
    let allowed = regex::Regex::new(r#"^</?(?:svg|rect|line|polyline|circle|text)(?:\s+(?:xmlns|viewBox|width|height|x|y|x1|y1|x2|y2|cx|cy|r|rx|fill|stroke|stroke-width|font-size|font-family|text-anchor|points)="[^"<>]*")*\s*/?>$"#).unwrap();
    let valid = tags.find_iter(&svg).all(|m| allowed.is_match(m.as_str()));
    valid
}

pub fn charts_markdown(
    charts: &Value,
    findings: &[&Value],
    refs: &BTreeMap<String, usize>,
) -> Result<String> {
    let Some(charts) = charts.as_array() else {
        return Ok(String::new());
    };
    if charts.len() > 6 {
        bail!("每章最多六幅图，请选择最能解释结论的图");
    }
    let all = claims(findings);
    let mut out = String::new();
    for chart in charts {
        let title = chart["title"].as_str().unwrap_or("").trim();
        let caption = chart["caption"].as_str().unwrap_or("").trim();
        if title.is_empty() || caption.is_empty() {
            bail!("图表必须有 title 和 caption，说明读图结论及局限");
        }
        let kind = chart["kind"].as_str().unwrap_or("bar");
        let mut source_ids = Vec::new();
        let (svg, data_table) = if kind == "flow" {
            let steps: Vec<_> = chart["steps"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !(2..=6).contains(&steps.len()) || steps.iter().any(|s| s.chars().count() > 40) {
                bail!("定性传导图需要二至六个 steps，每步不超过四十字");
            }
            let height = steps.len() * 76 + 32;
            let mut svg =
                format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 740 {height}\">");
            for (i, step) in steps.iter().enumerate() {
                let y = 16 + i * 76;
                svg.push_str(&format!("<rect x=\"30\" y=\"{y}\" width=\"680\" height=\"52\" rx=\"8\" fill=\"#eef5f2\" stroke=\"#b8d1c5\"/><text x=\"370\" y=\"{}\" text-anchor=\"middle\" font-size=\"15\" font-family=\"sans-serif\" fill=\"#203d32\">{}</text>", y+32, xml(step)));
                if i + 1 < steps.len() {
                    svg.push_str(&format!("<text x=\"370\" y=\"{}\" text-anchor=\"middle\" font-size=\"18\" fill=\"#456e5c\">↓</text>", y+71));
                }
            }
            svg.push_str("</svg>");
            source_ids.extend(
                findings
                    .iter()
                    .flat_map(|f| {
                        serde_json::from_str::<Vec<String>>(
                            f["evidence_refs"].as_str().unwrap_or("[]"),
                        )
                        .unwrap_or_default()
                    })
                    .filter(|id| refs.contains_key(id)),
            );
            (
                svg,
                format!(
                    "定性分析路径：{}。此图展示分析逻辑，不表示已测算的影响幅度。",
                    steps.join(" → ")
                ),
            )
        } else {
            if !["bar", "line"].contains(&kind) {
                bail!("charts.kind 仅支持 bar、line、flow");
            }
            let metrics: Vec<_> = chart["metrics"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !(2..=12).contains(&metrics.len()) {
                bail!("数值图需要二至十二个 metrics，每项必须引用本章已核实 claim");
            }
            let mut points: Vec<&Value> = Vec::new();
            for metric in metrics {
                points.push(resolve_claim(metric, &all)?);
            }
            let first = points[0];
            if points.iter().any(|c| {
                c["entity"] != first["entity"]
                    || canonical_scope(c["scope"].as_str().unwrap_or(""))
                        != canonical_scope(first["scope"].as_str().unwrap_or(""))
                    || canonical_unit(c["unit"].as_str().unwrap_or(""))
                        != canonical_unit(first["unit"].as_str().unwrap_or(""))
                    || display_number(c).1 != display_number(first).1
            }) {
                bail!("同一图表不得混用主体、口径或单位");
            }
            let mut periods = std::collections::BTreeSet::new();
            if points.iter().any(|c| {
                c["period"].as_str().unwrap_or("").is_empty()
                    || !periods.insert(c["period"].as_str().unwrap_or(""))
            }) {
                bail!("趋势图每项需有不同的明确期间；不得把不同指标伪装成时序");
            }
            // Metric families differ only in a dated suffix (fy2024, 2024q1, ...).
            let dated_suffix =
                regex::Regex::new(r"(?i)^(?:fy)?(?:19|20)\d{2}(?:q[1-4])?$").unwrap();
            let family = |m: &str| {
                m.rsplit_once('.')
                    .filter(|(_, suffix)| dated_suffix.is_match(suffix))
                    .map(|(p, _)| p.to_string())
                    .unwrap_or_else(|| m.into())
            };
            if points.iter().any(|c| {
                family(c["metric"].as_str().unwrap_or(""))
                    != family(first["metric"].as_str().unwrap_or(""))
            }) {
                bail!("趋势图须使用同一指标的不同期间，不能混用收入与利润等指标");
            }
            points.sort_by_key(|c| c["period"].as_str().unwrap_or(""));
            let values: Vec<f64> = points.iter().map(|c| display_number(c).0).collect();
            if values.iter().any(|v| !v.is_finite()) {
                bail!("图表数值必须有限");
            }
            let min = values.iter().copied().fold(0.0_f64, f64::min);
            let max = values.iter().copied().fold(0.0_f64, f64::max);
            let span = (max - min).max(0.001);
            let y = |v: f64| 55.0 + (max - v) / span * 200.0;
            let zero = y(0.0);
            let mut svg =
                String::from("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 740 330\">");
            svg.push_str(&format!(
                "<text x=\"20\" y=\"22\" font-size=\"13\" fill=\"#53645c\">单位：{}</text>",
                xml(&display_number(first).1)
            ));
            for tick in 0..=4 {
                let value = min + (max - min) * tick as f64 / 4.0;
                let yy = y(value);
                svg.push_str(&format!("<line x1=\"85\" y1=\"{yy:.2}\" x2=\"720\" y2=\"{yy:.2}\" stroke=\"#dce5df\"/><text x=\"77\" y=\"{:.2}\" text-anchor=\"end\" font-size=\"12\" fill=\"#53645c\">{:.2}</text>", yy+4.0,value));
            }
            svg.push_str(&format!(
                "<line x1=\"85\" y1=\"{zero:.2}\" x2=\"720\" y2=\"{zero:.2}\" stroke=\"#7d9186\"/>"
            ));
            let dx = 630.0 / points.len() as f64;
            let mut coords = Vec::new();
            let mut table = String::from("| 期间 | 数值 | 来源 |\n|---|---:|---|\n");
            for (i, c) in points.iter().enumerate() {
                let x = 90.0 + dx * (i as f64 + 0.5);
                let yy = y(values[i]);
                coords.push(format!("{x:.2},{yy:.2}"));
                let color = if values[i] < 0.0 {
                    "#ae5847"
                } else {
                    "#286b53"
                };
                if kind == "bar" {
                    svg.push_str(&format!("<rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"{color}\"/>",x-dx*0.24,yy.min(zero),dx*0.48,(yy-zero).abs().max(1.0)));
                } else {
                    svg.push_str(&format!(
                        "<circle cx=\"{x:.2}\" cy=\"{yy:.2}\" r=\"4\" fill=\"{color}\"/>"
                    ));
                }
                svg.push_str(&format!("<text x=\"{x:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-size=\"12\" fill=\"#203d32\">{:.2}</text><text x=\"{x:.2}\" y=\"293\" text-anchor=\"middle\" font-size=\"12\" fill=\"#53645c\">{}</text>",if values[i]<0.0 {yy+18.0} else {yy-10.0},values[i],xml(c["period"].as_str().unwrap_or(""))));
                let eids = crate::calculation::evidence_ids(c);
                source_ids.extend(eids.iter().cloned());
                let sources = eids
                    .iter()
                    .map(|eid| reference(eid, refs))
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join("、");
                table.push_str(&format!(
                    "| {} | {} | {} |\n",
                    cell(c["period"].as_str().unwrap_or("")),
                    value_text(c),
                    sources
                ));
            }
            if kind == "line" {
                svg.push_str(&format!(
                    "<polyline points=\"{}\" fill=\"none\" stroke=\"#286b53\" stroke-width=\"2\"/>",
                    coords.join(" ")
                ));
            }
            svg.push_str("</svg>");
            (svg, table)
        };
        source_ids.sort();
        source_ids.dedup();
        let source_text = source_ids
            .iter()
            .filter_map(|e| refs.get(e))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|n| format!("[{n}]"))
            .collect::<Vec<_>>()
            .join("、");
        let uri = format!("data:image/svg+xml,{}", urlencoding::encode(&svg));
        debug_assert!(safe_chart_uri(&uri));
        out.push_str(&format!(
            "\n\n**图：{}**\n\n![{}]({})\n\n{}\n\n{}\n\n来源：{}。\n",
            cell(title),
            cell(title).replace(['[', ']'], ""),
            uri,
            caption,
            data_table,
            if source_text.is_empty() {
                "本章分析；证据不足时仅为待核实的传导假设"
            } else {
                &source_text
            }
        ));
    }
    Ok(out)
}
pub fn source_label(raw_title: &str, source_url: &str, content: Option<&str>) -> String {
    if !raw_title.starts_with("http") {
        return raw_title.to_string();
    }
    let parsed = reqwest::Url::parse(source_url).ok();
    let host = parsed
        .as_ref()
        .and_then(reqwest::Url::host_str)
        .unwrap_or("来源待核实");
    if host.contains("eastmoney.com") {
        if let Some(raw) = content {
            if let Ok(doc) = serde_json::from_str::<Value>(raw) {
                if let Some(title) = doc["data"]["notice_title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                {
                    let page = parsed.as_ref().and_then(|url| {
                        url.query_pairs()
                            .find(|(k, _)| k == "page_index")
                            .map(|(_, v)| v.into_owned())
                    });
                    return format!(
                        "{}{}（东方财富公告镜像）",
                        title,
                        page.map(|p| format!(" · 分页 {}", p)).unwrap_or_default()
                    );
                }
            }
        }
        return "东方财富公开数据或公告镜像".into();
    }
    format!("公开网页 · {}", host)
}

pub fn reference(id: &str, refs: &BTreeMap<String, usize>) -> String {
    refs.get(id)
        .map(|n| format!("[{n}]"))
        .unwrap_or_else(|| "[来源待核实]".into())
}
pub fn readable_citations(text: &str, refs: &BTreeMap<String, usize>) -> String {
    let group = regex::Regex::new(r"(?:（证据 [^）]+）)+").unwrap();
    let item = regex::Regex::new(r"（证据 ([^）]+)）").unwrap();
    group
        .replace_all(text, |capture: &regex::Captures| {
            let numbers = item
                .captures_iter(&capture[0])
                .filter_map(|c| refs.get(&c[1]))
                .collect::<std::collections::BTreeSet<_>>();
            format!(
                " {}",
                numbers
                    .into_iter()
                    .map(|n| format!("[{n}]"))
                    .collect::<Vec<_>>()
                    .join("、")
            )
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn structured_tables_preserve_selectors_and_reject_ambiguous_structure() {
        let section = json!({"body":"分析原文\n\n{{table:profit}}\n\n结论保留", "tables":[{
        "id":"profit","columns":["指标","2025年"],"rows":[
            [{"text":"净利润"},{"claim":"finance.profit.fy2025@2025#合并!finding"}]
        ]}]});
        let body = compile_tables(&section).unwrap();
        assert!(body.contains("| 净利润 | {{claim:finance.profit.fy2025@2025#合并!finding}} |"));
        assert_eq!(
            metric_selectors(&section),
            vec!["finance.profit.fy2025@2025#合并!finding"]
        );
        assert!(body.starts_with("分析原文"));
        assert!(body.ends_with("结论保留"));
        for entry in [
            json!({"value":123}),
            json!({"text":"值","claim":"metric"}),
            json!({"text":"{{claim:fake}}"}),
            json!({"claim":"metric}}伪造{{claim:fake"}),
        ] {
            let mut invalid = section.clone();
            invalid["tables"][0]["rows"][0][1] = entry;
            assert!(compile_tables(&invalid).is_err());
        }
        for body in [
            "{{table:missing}}",
            "{{table:profit}} {{table:profit}}",
            "{{table:profit",
        ] {
            let mut invalid = section.clone();
            invalid["body"] = json!(body);
            assert!(compile_tables(&invalid).is_err());
        }
        let mut invalid = section.clone();
        invalid["tables"][0]["rows"][0] = json!([{"text":"少列"}]);
        assert!(compile_tables(&invalid).is_err());
    }
    fn finding() -> Value {
        json!({"evidence_refs":"[\"ev_a\",\"ev_b\"]", "claims":serde_json::to_string(&json!([
            {"metric":"finance.profit.fy2024","value":-20.0,"unit":"亿元","entity":"测试企业","scope":"合并","period":"2024","evidenceId":"ev_a"},
            {"metric":"finance.profit.fy2025","value":10.0,"unit":"亿元","entity":"测试企业","scope":"合并","period":"2025","evidenceId":"ev_b"}
        ])).unwrap()})
    }
    #[test]
    fn separates_segment_scopes_and_deduplicates_same_source_citations() {
        let claims = serde_json::json!([
            {"metric":"segment.margin","period":"2025","scope":"组件","value":0.1,"unit":"ratio"},
            {"metric":"segment.margin","period":"2025","scope":"硅片","value":-0.1,"unit":"ratio"}
        ]);
        let all = claims.as_array().unwrap();
        assert!(resolve_claim("segment.margin@2025", all).is_err());
        assert_eq!(
            resolve_claim("segment.margin@2025#硅片", all).unwrap()["value"],
            -0.1
        );
        let refs = BTreeMap::from([
            ("page1".into(), 1),
            ("page2".into(), 1),
            ("page3".into(), 2),
        ]);
        assert_eq!(
            readable_citations("10%（证据 page1）（证据 page2）（证据 page3）", &refs),
            "10% [1]、[2]"
        );
    }
    #[test]
    fn same_scale_unit_aliases_resolve_and_chart_without_hiding_conflicts() {
        let mut all = json!([
            {"metric":"finance.profit","period":"2025","scope":"合并","value":70.0,"unit":"cny","entity":"LONGi"},
            {"metric":"finance.profit","period":"2025","scope":"合并","value":70.0,"unit":"人民币元","entity":"LONGi"}
        ]);
        assert!(resolve_claim("finance.profit@2025", all.as_array().unwrap()).is_ok());
        assert_eq!(display_number(&all[0]), display_number(&all[1]));
        assert_eq!(without_repeated_unit("人民币元。", &all[1]), "。");
        for unit in ["万元", "亿元", "ratio"] {
            all[1]["unit"] = json!(unit);
            assert!(resolve_claim("finance.profit@2025", all.as_array().unwrap()).is_err());
        }
        all[1]["unit"] = json!("元");
        all[1]["period"] = json!("2024");
        let f = json!({"claims":all});
        let chart = json!([{"kind":"line","title":"利润","caption":"同期口径","metrics":["finance.profit@2024","finance.profit@2025"]}]);
        assert!(charts_markdown(&chart, &[&f], &BTreeMap::new()).is_ok());
        all[1]["period"] = json!("2025");
        all[1]["value"] = json!(71.0);
        assert!(resolve_claim("finance.profit@2025", all.as_array().unwrap()).is_err());
        all[1]["value"] = json!(70.0);
        all[1]["period"] = json!("2024");
        assert!(resolve_claim("finance.profit", all.as_array().unwrap()).is_err());
    }

    #[test]
    fn consolidated_scope_aliases_resolve_but_value_conflicts_still_fail() {
        let claims = json!([
            {"metric":"financials.income.revenue","period":"2025","scope":"consolidated","value":70.0,"unit":"cny","entity":"LONGi","evidenceId":"ev_a"},
            {"metric":"financials.income.revenue","period":"2025","scope":"合并","value":70.0,"unit":"cny","entity":"LONGi","evidenceId":"ev_b"}
        ]);
        assert_eq!(
            resolve_claim("financials.income.revenue@2025", claims.as_array().unwrap()).unwrap()
                ["value"],
            70.0
        );
        assert_eq!(
            resolve_claim(
                "financials.income.revenue@2025#合并",
                claims.as_array().unwrap()
            )
            .unwrap()["scope"],
            "合并"
        );
        let mut conflict = claims.clone();
        conflict[1]["value"] = 71.0.into();
        let error = resolve_claim(
            "financials.income.revenue@2025",
            conflict.as_array().unwrap(),
        )
        .unwrap_err()
        .to_string();
        for detail in [
            "LONGi",
            "consolidated",
            "合并",
            "70.0",
            "71.0",
            "ev_a",
            "ev_b",
            "findingIds",
        ] {
            assert!(error.contains(detail), "{detail}: {error}");
        }
    }
    #[test]
    fn explicit_finding_selector_keeps_independent_derivations_without_merging_entities() {
        let a = json!({"id":"find_a","claims":[{"metric":"revenue","period":"2025","scope":"合并","value":70.0,"unit":"cny","entity":"企业全称","evidenceId":"ev_a","_reportFindingId":"find_spoof"}]});
        let b = json!({"id":"find_b","claims":[{"metric":"revenue","period":"2025","scope":"consolidated","value":71.0,"unit":"cny","entity":"简称","evidenceId":"ev_b"},{"metric":"margin","period":"2025","scope":"consolidated","value":0.2,"unit":"ratio","entity":"简称","evidenceId":"ev_b"}]});
        let all = claims(&[&a, &b]);
        assert!(resolve_claim("revenue@2025", &all).is_err());
        assert_eq!(
            resolve_claim("revenue@2025#合并!find_a", &all).unwrap()["value"],
            70.0
        );
        assert_eq!(
            resolve_claim("revenue@2025!find_b", &all).unwrap()["value"],
            71.0
        );
        assert_eq!(
            resolve_claim("margin@2025!find_b", &all).unwrap()["value"],
            0.2
        );
        for selector in [
            "revenue@2025!find_spoof",
            "revenue@2025!other-task",
            "revenue@2025!",
            "revenue@2024!find_a",
            "revenue@2025#母公司!find_a",
        ] {
            assert!(resolve_claim(selector, &all).is_err(), "{selector}");
        }
        assert!(
            resolve_claim("revenue@2025!find_b", &claims(&[&a])).is_err(),
            "only selected findings may supply a report value"
        );
        assert_eq!(
            a["claims"][0]["_reportFindingId"], "find_spoof",
            "persisted claims remain unchanged"
        );
        let mut conflict = b.clone();
        conflict["claims"].as_array_mut().unwrap().push(json!({"metric":"revenue","period":"2025","scope":"consolidated","value":72.0,"unit":"cny","entity":"简称","evidenceId":"ev_c"}));
        assert!(
            resolve_claim("revenue@2025!find_b", &claims(&[&conflict])).is_err(),
            "a finding qualifier does not hide conflicts inside that finding"
        );
    }
    #[test]
    fn chart_uses_verified_values_and_keeps_negative_zero_baseline() {
        let f = finding();
        let refs = BTreeMap::from([("ev_a".into(), 1), ("ev_b".into(), 2)]);
        let charts = json!([{"kind":"bar","title":"利润变化","caption":"转正不等于现金流同步改善。","metrics":["finance.profit.fy2025","finance.profit.fy2024"]}]);
        let md = charts_markdown(&charts, &[&f], &refs).unwrap();
        assert!(md.contains("| 2024 | -20亿元 | [1] |"));
        assert!(md.contains("| 2025 | 10亿元 | [2] |"));
        let html = crate::pdf::render_html(&md);
        assert!(html.contains("class=\"report-chart\""));
        assert!(html.contains("data:image/svg+xml,"));
        assert!(!html.contains("AFCHART"));
        let svg = urlencoding::decode(
            md.split("data:image/svg+xml,")
                .nth(1)
                .unwrap()
                .split(')')
                .next()
                .unwrap(),
        )
        .unwrap();
        assert!(svg.contains("#ae5847"));
        assert!(svg.contains("-20.00"));
        assert!(svg.contains("#7d9186"));
    }
    #[test]
    fn chart_rejects_unverified_mixed_units_and_metric_families() {
        let f = finding();
        let refs = BTreeMap::new();
        let mut charts = json!([{"kind":"line","title":"趋势","caption":"对比说明","metrics":["finance.profit.fy2024","unknown"]}]);
        assert!(charts_markdown(&charts, &[&f], &refs)
            .unwrap_err()
            .to_string()
            .contains("未核实"));
        charts[0]["metrics"][1] = json!("finance.profit.fy2025");
        let mut items = claims(&[&f]);
        items[1]["unit"] = json!("万元");
        let mixed = json!({"claims":serde_json::to_string(&items).unwrap()});
        assert!(charts_markdown(&charts, &[&mixed], &refs)
            .unwrap_err()
            .to_string()
            .contains("单位"));
        items[1]["unit"] = json!("亿元");
        items[1]["metric"] = json!("finance.revenue.fy2025");
        charts[0]["metrics"][1] = json!("finance.revenue.fy2025");
        let mixed = json!({"claims":serde_json::to_string(&items).unwrap()});
        assert!(charts_markdown(&charts, &[&mixed], &refs)
            .unwrap_err()
            .to_string()
            .contains("同一指标"));
        items[0]["metric"] = json!("finance.profit");
        items[1]["metric"] = json!("finance.revenue");
        charts[0]["metrics"] = json!(["finance.profit@2024", "finance.revenue@2025"]);
        let mixed = json!({"claims":serde_json::to_string(&items).unwrap()});
        assert!(charts_markdown(&charts, &[&mixed], &refs)
            .unwrap_err()
            .to_string()
            .contains("同一指标"));
    }
    #[test]
    fn readable_units_do_not_turn_coverage_ratios_into_percentages() {
        assert_eq!(
            value_text(
                &json!({"metric":"financials.asset_liability_ratio.latest","value":0.6443,"unit":"ratio"})
            ),
            "64.43%"
        );
        assert_eq!(
            value_text(
                &json!({"metric":"financials.interest_coverage_cash.fy2025","value":4.41,"unit":"ratio"})
            ),
            "4.41倍（比值）"
        );
        assert_eq!(
            value_text(
                &json!({"metric":"financials.metrics.cash_current_liabilities_ratio.latest","value":0.0618,"unit":"ratio"})
            ),
            "6.18%"
        );
        assert_eq!(
            value_text(
                &json!({"metric":"financials.metrics.asset_cash_return.latest","value":-0.0298,"unit":"ratio"})
            ),
            "-2.98%"
        );
        assert_eq!(
            value_text(
                &json!({"metric":"financials.metrics.inventory_turnover.latest","value":4.99,"unit":"times"})
            ),
            "4.99次/年"
        );
        assert_eq!(
            value_text(&json!({"metric":"coldchain.temperature.max","value":9.1,"unit":"celsius"})),
            "9.1°C"
        );
        assert_eq!(
            value_text(&json!({"metric":"custom.metric","value":3.2,"unit":"widgets"})),
            "3.2 widgets"
        );
    }
    #[test]
    fn pdf_rejects_executable_svg_and_remote_images() {
        let bad=format!("data:image/svg+xml,{}",urlencoding::encode("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><script>alert(1)</script></svg>"));
        assert!(!safe_chart_uri(&bad));
        let html=crate::pdf::render_html(&format!("![bad]({bad})\n\n![remote](https://example.com/a.png)\n\n<img src=\"https://example.com/b.png\"><script>alert(1)</script>"));
        assert!(!html.contains("<script"));
        assert!(!html.contains("<img"));
    }
    #[test]
    fn required_business_subsections_cannot_be_replaced_by_one_summary() {
        let spec = crate::scenario::schema::DeliverySectionDef {
            key: "finance".into(),
            required_headings: vec!["偿债能力".into(), "现金流".into()],
            require_table: true,
            require_chart: true,
            ..Default::default()
        };
        assert!(validate_section("一句财务概述", &spec, 0).is_err());
        assert!(validate_section("### 偿债能力\n### 现金流\n", &spec, 1).is_err());
        assert!(validate_section("### 偿债能力\n| 指标 | 情况 |\n|---|---|\n| 杠杆 | 待核实 |\n### 现金流\n经营现金流尚缺连续期间的原文，需补齐后评估偿债能力。",&spec,1).unwrap_err().to_string().contains("偿债能力"));
        assert!(validate_section("### 偿债能力\n证据不足，无法判断是否覆盖近期到期债务，需要取得债务期限明细。\n### 现金流\n经营现金流的可持续性取决于盈利与周转，应结合附表逐项核实。\n| 指标 | 情况 |\n|---|---|\n| 现金流 | 待核实 |",&spec,1).is_ok());
    }

    #[test]
    fn report_rejects_claim_when_bound_source_lacks_its_numeric_anchors() {
        let claim = json!({"metric":"financials.asset_liability_ratio.latest","value":0.64,"evidenceId":"ev_1","quote":"负债合计 99,092,656,484.29；资产合计 153,803,608,808.29"});
        let evidence = json!({"id":"ev_1","quote":"网页导航和其他数字 2025"});
        let incomplete = "资产合计 153,803,608,808.29";
        assert!(verify_source_excerpt(&claim, &evidence, Some(incomplete))
            .unwrap_err()
            .to_string()
            .contains("未全部出现"));
        let complete = "负债合计 99,092,656,484.29；资产合计 153,803,608,808.29";
        assert!(verify_source_excerpt(&claim, &evidence, Some(complete)).is_ok());
        assert!(verify_source_excerpt(&claim, &evidence, None).is_err());
        let embedded = "负债合计 199,092,656,484.29；资产合计 153,803,608,808.29";
        assert!(
            verify_source_excerpt(&claim, &evidence, Some(embedded)).is_err(),
            "a numeric substring is not the quoted value"
        );
        let short = json!({"metric":"industry.growth","value":28,"evidenceId":"ev_1","quote":"同比增长28%"});
        assert!(verify_source_excerpt(&short, &evidence, Some("新增装机同比增长28%。")).is_ok());
        assert!(verify_source_excerpt(&short, &evidence, Some("新增装机同比增长128%。")).is_err());
        assert!(
            verify_source_excerpt(&short, &evidence, Some("产量增长28%。装机同比增长14%。"))
                .is_err()
        );
    }

    #[test]
    fn duplicate_claims_with_missing_entity_are_not_a_conflict() {
        let all = vec![
            json!({"metric":"financials.cashflow.operating_net","value":8117363683.48,"unit":"cny","period":"2023","scope":"合并口径"}),
            json!({"metric":"financials.cashflow.operating_net","value":8117363683.48,"unit":"cny","period":"2023","entity":"隆基绿能科技股份有限公司","scope":"合并口径"}),
        ];
        let resolved = resolve_claim(
            "financials.cashflow.operating_net@2023#合并口径",
            &all,
        )
        .unwrap();
        assert_eq!(resolved["entity"], "隆基绿能科技股份有限公司");
    }

    #[test]
    fn source_label_uses_announcement_title_and_page_instead_of_api_url() {
        let url="https://np-cnotice-stock.eastmoney.com/api/content/ann?art_code=A&client_source=web&page_index=23";
        let content = r#"{"data":{"notice_title":"隆基绿能年度报告"}}"#;
        assert_eq!(
            source_label(url, url, Some(content)),
            "隆基绿能年度报告 · 分页 23（东方财富公告镜像）"
        );
    }
}
