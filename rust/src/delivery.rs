//! Delivery targets and module-only assembly.
//!
//! Phase three separates "the work is accepted" from "the user received a
//! result". Deliveries are frozen snapshots of accepted/verified module
//! versions plus an answer, structured data, check result, operation receipt or
//! an assembled document. Assembly never authors new business content.

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Supported delivery forms. `report` and `document` share the module-only
/// assembly path; the others do not create a report.
pub const FORMS: [&str; 6] = [
    "answer",
    "calculation",
    "material_check",
    "operation",
    "document",
    "report",
];

pub fn normalize_form(value: &str) -> Result<String> {
    let form = value.trim().to_ascii_lowercase();
    let form = match form.as_str() {
        "qa" | "question" | "answer" => "answer",
        "calc" | "calculation" => "calculation",
        "check" | "material-check" | "material_check" => "material_check",
        "operation" | "action" => "operation",
        "doc" | "document" => "document",
        "report" => "report",
        other => bail!(
            "未知交付形式 {}；可用形式：{}",
            other,
            FORMS.join(" / ")
        ),
    };
    Ok(form.to_string())
}

pub fn is_document(form: &str) -> bool {
    matches!(form, "document" | "report")
}

/// Render the frozen module payload. Bodies are author-provided final text;
/// tables and charts are definitions stored with the accepted module.
pub fn module_markdown(content: &Value) -> String {
    let mut out = String::new();
    if let Some(body) = content["body"].as_str().map(str::trim) {
        if !body.is_empty() {
            out.push_str(body);
            out.push_str("\n\n");
        }
    }
    for table in content["tables"].as_array().into_iter().flatten() {
        if let Some(title) = table["title"].as_str().filter(|t| !t.trim().is_empty()) {
            out.push_str(&format!("**{}**\n\n", title.trim()));
        }
        let columns: Vec<String> = table["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| c.as_str().unwrap_or("").replace('|', "\\|"))
            .collect();
        if columns.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "| {} |\n| {} |\n",
            columns.join(" | "),
            vec!["---"; columns.len()].join(" | ")
        ));
        for row in table["rows"].as_array().into_iter().flatten() {
            let cells: Vec<String> = row
                .as_array()
                .into_iter()
                .flatten()
                .map(|cell| {
                    cell.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| cell.to_string())
                        .replace('|', "\\|")
                        .replace(['\n', '\r'], " ")
                })
                .collect();
            out.push_str(&format!("| {} |\n", cells.join(" | ")));
        }
        out.push('\n');
    }
    for chart in content["charts"].as_array().into_iter().flatten() {
        let title = chart["title"].as_str().unwrap_or("图表").trim();
        let caption = chart["caption"].as_str().unwrap_or("").trim();
        let metrics: Vec<String> = chart["metrics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        out.push_str(&format!("> 图：{}", title));
        if !metrics.is_empty() {
            out.push_str(&format!("（指标：{}）", metrics.join("、")));
        }
        if !caption.is_empty() {
            out.push_str(&format!("\n>\n> {}", caption));
        }
        let series = chart["series"].as_array().cloned().unwrap_or_default();
        if !series.is_empty() {
            out.push_str("\n\n| 系列 | 序号 | 值 |\n| --- | ---: | ---: |\n");
            for item in series {
                let name = item["name"].as_str().unwrap_or("系列");
                let points = item["data"].as_array().cloned().unwrap_or_default();
                for (index, point) in points.iter().enumerate() {
                    let value = point
                        .as_f64()
                        .map(|number| number.to_string())
                        .or_else(|| point["value"].as_f64().map(|number| number.to_string()))
                        .unwrap_or_else(|| point.to_string());
                    out.push_str(&format!("| {} | {} | {} |\n", name, index + 1, value));
                }
            }
        }
        out.push_str("\n\n");
    }
    out.trim_end().to_string()
}

/// All human-visible text in a module payload. Submission, acceptance and
/// document assembly use this same text for quote and numeric checks.
pub fn content_text(content: &Value) -> String {
    let mut out = String::new();
    if let Some(body) = content["body"].as_str() {
        out.push_str(body);
        out.push('\n');
    }
    for table in content["tables"].as_array().into_iter().flatten() {
        for key in ["title"] {
            if let Some(text) = table[key].as_str() {
                out.push_str(text);
                out.push('\n');
            }
        }
        for cell in table["columns"].as_array().into_iter().flatten() {
            if let Some(text) = cell.as_str() {
                out.push_str(text);
                out.push('\n');
            }
        }
        for row in table["rows"].as_array().into_iter().flatten() {
            for cell in row.as_array().into_iter().flatten() {
                if let Some(text) = cell.as_str() {
                    out.push_str(text);
                    out.push('\n');
                } else {
                    out.push_str(&cell.to_string());
                    out.push('\n');
                }
            }
        }
    }
    for chart in content["charts"].as_array().into_iter().flatten() {
        for key in ["title", "caption"] {
            if let Some(text) = chart[key].as_str() {
                out.push_str(text);
                out.push('\n');
            }
        }
        for series in chart["series"].as_array().into_iter().flatten() {
            for point in series["data"].as_array().into_iter().flatten() {
                if let Some(number) = point.as_f64() {
                    out.push_str(&number.to_string());
                    out.push('\n');
                } else if let Some(number) = point["value"].as_f64() {
                    out.push_str(&number.to_string());
                    out.push('\n');
                }
            }
        }
    }
    // Structured values are published too. They must enter the same numeric
    // check as prose; keys and opaque ids are not business values.
    for key in ["data", "checks", "check"] {
        append_structured_text(&content[key], &mut out);
    }
    out
}

fn is_opaque_id(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    ["ev_", "find_", "res_", "art_", "artv_", "dlv_", "rev_", "ct_", "exec_", "task_", "user_", "msg_", "req_", "review_", "plan_", "node_", "scn_"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

fn append_structured_text(value: &Value, out: &mut String) {
    match value {
        Value::Number(number) => {
            out.push_str(&number.to_string());
            out.push('\n');
        }
        Value::String(text) => {
            if !is_opaque_id(text.trim()) {
                out.push_str(text);
                out.push('\n');
            }
        }
        Value::Array(items) => {
            for item in items {
                append_structured_text(item, out);
            }
        }
        Value::Object(object) => {
            for item in object.values() {
                append_structured_text(item, out);
            }
        }
        _ => {}
    }
}

fn valid_date_literal(value: &str) -> bool {
    let value = value.trim();
    let (year, rest) = if let Some((year, rest)) = value.split_once(['-', '/', '年']) {
        (year, Some(rest))
    } else {
        (value, None)
    };
    let Ok(year) = year.parse::<u32>() else {
        return false;
    };
    if !(1900..=2100).contains(&year) {
        return false;
    }
    let Some(mut rest) = rest else {
        return true;
    };
    // Chinese dates may carry 月/日 suffixes.
    rest = rest.trim_end_matches('日');
    let (month, day) = if let Some((month, day)) = rest.split_once(['-', '/', '月']) {
        (month, Some(day))
    } else {
        (rest, None)
    };
    let Ok(month) = month.parse::<u32>() else {
        return false;
    };
    if !(1..=12).contains(&month) {
        return false;
    }
    match day {
        None => true,
        Some(day) => day
            .trim_end_matches('日')
            .parse::<u32>()
            .map(|day| (1..=31).contains(&day))
            .unwrap_or(false),
    }
}

fn valid_identifier_literal(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 64 {
        return false;
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_.:/#()".contains(c))
    {
        return false;
    }
    // Identifiers and codes must contain a letter; pure digits/separators are
    // business values or dates and cannot be exempted here.
    value.chars().any(|c| c.is_ascii_alphabetic())
}

/// Allowed literals are typed date/code exemptions, not free text. Every entry
/// must declare `type`, a formatted `value`, and `source` or `evidenceId`.
pub fn allowed_literal_values(content: &Value, extra: &[String]) -> anyhow::Result<Vec<String>> {
    let mut values = Vec::new();
    for entry in content["allowedLiterals"].as_array().into_iter().flatten() {
        match entry {
            Value::String(text) => {
                anyhow::bail!(
                    "allowedLiterals 的“{}”缺少类型和出处；请改用 {{\"type\":\"date|identifier|code\",\"value\":\"...\",\"source\":\"...\"}}，业务语句和纯数值不能作为豁免",
                    text
                );
            }
            Value::Object(object) => {
                let kind = object.get("type").and_then(Value::as_str).unwrap_or("").trim();
                let value = object
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("allowedLiterals 结构化项缺少 value"))?;
                let valid = match kind {
                    "date" => valid_date_literal(value),
                    "identifier" | "code" => valid_identifier_literal(value),
                    other => anyhow::bail!(
                        "allowedLiterals 类型 {} 无效；只允许 date/identifier/code",
                        if other.is_empty() { "缺失" } else { other }
                    ),
                };
                if !valid {
                    anyhow::bail!(
                        "allowedLiterals 的 {} 值“{}”格式无效；日期使用 YYYY-MM-DD，编号只含字母/数字/-_.:/#()",
                        kind,
                        value
                    );
                }
                let source = object
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let evidence = object
                    .get("evidenceId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if source.is_empty() && evidence.is_empty() {
                    anyhow::bail!(
                        "allowedLiterals 的 {} 值“{}”缺少出处：请填写 source 或 evidenceId",
                        kind,
                        value
                    );
                }
                values.push(value.to_string());
            }
            _ => anyhow::bail!("allowedLiterals 项必须是日期/编号字符串或 {{\"type\",\"value\",\"source\"}} 对象"),
        }
    }
    for text in extra {
        let text = text.trim();
        if valid_date_literal(text) || valid_identifier_literal(text) {
            values.push(text.to_string());
        } else {
            anyhow::bail!("allowedLiterals 中的“{}”不是允许的日期或编号格式", text);
        }
    }
    Ok(values)
}

pub fn allowed_literal_evidence_ids(content: &Value) -> Vec<String> {
    content["allowedLiterals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["evidenceId"].as_str())
        .filter(|id| !id.trim().is_empty())
        .map(str::to_string)
        .collect()
}

pub fn validate_allowed_literals(content: &Value, extra: &[String]) -> anyhow::Result<()> {
    allowed_literal_values(content, extra).map(|_| ())
}

/// Numbers in a module payload that are not backed by a confirmed claim and not
/// explicitly allowed as identifiers/dates. This is deliberately the same
/// payload that document assembly publishes, not a separate summary.
pub fn conflicting_numbers(content: &Value, claims: &[Value], extra_allowed: &[String]) -> Vec<String> {
    let text = content_text(content).replace(',', "");
    let allowed_entries: Vec<String> = allowed_literal_values(content, extra_allowed)
        .unwrap_or_default();
    let allowed_spans: Vec<(usize, usize)> = allowed_entries
        .iter()
        .flat_map(|literal| {
            text.match_indices(literal.as_str())
                .map(|(start, _)| (start, start + literal.len()))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut offending = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !(bytes[index].is_ascii_digit()) {
            index += 1;
            continue;
        }
        let negative = index > 0
            && bytes[index - 1] == b'-'
            && (index < 2 || !bytes[index - 2].is_ascii_digit());
        let token_start = index;
        while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
            index += 1;
        }
        if allowed_spans
            .iter()
            .any(|(from, to)| *from <= token_start && token_start < *to)
        {
            continue;
        }
        let token = text[token_start..index].trim_matches('.');
        if token.is_empty() {
            continue;
        }
        let Ok(mut value) = token.parse::<f64>() else {
            continue;
        };
        if negative {
            value = -value;
        }
        let after = &text[index..];
        let trimmed_after = after.trim_start();
        let unit = text_unit(trimmed_after);
        // A four-digit year is only a date when it is actually used as one.
        let year = token.len() == 4
            && (token.starts_with("19") || token.starts_with("20"))
            && (after.trim_start().starts_with('年')
                || text[..token_start].trim_end().ends_with('年')
                || after.starts_with('-')
                || after.starts_with('/'));
        if year {
            continue;
        }
        let matched = claims.iter().any(|claim| {
            let Some(claim_value) = claim["value"].as_f64() else {
                return false;
            };
            let claim_unit = claim["unit"].as_str().unwrap_or("");
            if let Some(text_unit) = unit {
                if !units_compatible(text_unit, claim_unit) {
                    return false;
                }
                let text_value = normalize_amount(value, text_unit);
                let claim_value = normalize_amount(claim_value, claim_unit);
                (text_value - claim_value).abs() <= 1e-9 * claim_value.abs().max(1.0)
            } else {
                (value - claim_value).abs() <= 1e-9 * claim_value.abs().max(1.0)
            }
        });
        if !matched {
            let display = if negative {
                format!("-{}", token)
            } else {
                token.to_string()
            };
            offending.push(match unit {
                Some(unit) => format!("{}{}", display, unit_suffix(unit)),
                None => display,
            });
        }
    }
    offending.sort();
    offending.dedup();
    offending
}

fn text_unit(after: &str) -> Option<&'static str> {
    if after.starts_with('%') || after.starts_with('％') {
        Some("percent")
    } else if after.starts_with('倍') || after.starts_with("times") {
        Some("times")
    } else if after.starts_with("亿元") {
        Some("cny_100m")
    } else if after.starts_with("万元") {
        Some("cny_10k")
    } else if after.starts_with("元") || after.starts_with("cny") {
        Some("cny")
    } else if after.starts_with("°C") || after.starts_with("℃") || after.starts_with("摄氏度") || after.starts_with("celsius") {
        Some("celsius")
    } else {
        None
    }
}

fn unit_suffix(unit: &str) -> &'static str {
    match unit {
        "percent" => "%",
        "times" => "倍",
        "cny" => "元",
        "cny_10k" => "万元",
        "cny_100m" => "亿元",
        "celsius" => "°C",
        _ => "",
    }
}

fn units_compatible(text: &str, claim: &str) -> bool {
    let text = canonical_unit_name(text);
    let claim = canonical_unit_name(claim);
    text == claim
        || (matches!(text, "cny" | "cny_10k" | "cny_100m")
            && matches!(claim, "cny" | "cny_10k" | "cny_100m"))
        || (matches!((text, claim), ("times", "ratio") | ("ratio", "times")))
}

fn canonical_unit_name(unit: &str) -> &str {
    match unit.trim() {
        "元" | "人民币元" => "cny",
        "万元" => "cny_10k",
        "亿元" => "cny_100m",
        "%" | "％" => "percent",
        "倍" => "times",
        "°C" | "℃" | "摄氏度" => "celsius",
        other => other,
    }
}

fn base_unit(unit: &str) -> &str {
    match canonical_unit_name(unit) {
        "cny_10k" | "cny_100m" => "cny",
        other => other,
    }
}

fn normalize_amount(value: f64, unit: &str) -> f64 {
    match canonical_unit_name(unit) {
        "cny_10k" => value * 10_000.0,
        "cny_100m" => value * 100_000_000.0,
        _ => value,
    }
}

/// Deterministic cross-module conflict check. Two accepted modules that report
/// different values for the same metric/period/scope/entity are a business
/// conflict: assembly must return it to the responsible modules.
pub fn claim_conflicts(adopted: &[(String, Vec<Value>)]) -> Vec<Value> {
    let mut groups: BTreeMap<(String, String, String, String), Vec<(String, Value)>> =
        BTreeMap::new();
    for (result_id, claims) in adopted {
        for claim in claims {
            let Some(metric) = claim["metric"].as_str().filter(|m| !m.is_empty()) else {
                continue;
            };
            let key = (
                metric.to_string(),
                claim["period"].as_str().unwrap_or("").to_string(),
                claim["scope"].as_str().unwrap_or("").to_string(),
                claim["entity"].as_str().unwrap_or("").to_string(),
            );
            groups
                .entry(key)
                .or_default()
                .push((result_id.clone(), claim.clone()));
        }
    }
    let mut conflicts = Vec::new();
    for ((metric, period, scope, entity), values) in groups {
        let distinct: std::collections::BTreeSet<String> = values
            .iter()
            .map(|(_, claim)| {
                format!(
                    "{}|{}",
                    normalize_amount(claim["value"].as_f64().unwrap_or(0.0), claim["unit"].as_str().unwrap_or("")),
                    base_unit(claim["unit"].as_str().unwrap_or(""))
                )
            })
            .collect();
        if distinct.len() > 1 {
            conflicts.push(json!({
                "metric": metric,
                "period": period,
                "scope": scope,
                "entity": entity,
                "values": values.iter().map(|(id, value)| json!({"resultId": id, "value": value["value"], "unit": value["unit"]})).collect::<Vec<_>>(),
            }));
        }
    }
    conflicts
}

/// Final document body. Only module bodies, an adoption table and the reference
/// index are added; no business paragraph is written here.
pub fn assemble_markdown(
    title: &str,
    sections: &[(String, String)],
    adopted: &[Value],
    references: &[Value],
) -> String {
    let mut out = format!("# {}\n\n", title.trim());
    for (index, (heading, body)) in sections.iter().enumerate() {
        out.push_str(&format!("## {}. {}\n\n", index + 1, heading.trim()));
        out.push_str(body.trim());
        out.push_str("\n\n");
    }
    out.push_str("## 附：采用模块与版本\n\n");
    out.push_str("| 模块 | 交付方式 | 结果版本 | 标准版本 | 依据 |\n| --- | --- | --- | --- | --- |\n");
    for item in adopted {
        out.push_str(&format!(
            "| {} | {} | v{} | {}… | {} 条证据 |\n",
            item["title"].as_str().unwrap_or(item["nodeId"].as_str().unwrap_or("模块")),
            if item["deliveryMode"].as_str() == Some("SELF") {
                "主 Agent 自做并核验"
            } else {
                "委派验收"
            },
            item["version"].as_i64().unwrap_or(0),
            item["standardDigest"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(12)
                .collect::<String>(),
            item["evidenceCount"].as_u64().unwrap_or(0)
        ));
    }
    out.push_str("\n## 引用来源\n\n");
    if references.is_empty() {
        out.push_str("本次交付未引用外部材料。\n");
    } else {
        out.push_str("| # | 来源 | 级别 | 日期 | 定位 |\n| --- | --- | --- | --- | --- |\n");
        for (index, reference) in references.iter().enumerate() {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                index + 1,
                reference["source"].as_str().unwrap_or("来源"),
                reference["authority"].as_str().unwrap_or("C"),
                reference["date"].as_str().unwrap_or(""),
                reference["locator"].as_str().unwrap_or("")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_are_explicit_and_aliases_are_stable() {
        assert_eq!(normalize_form("qa").unwrap(), "answer");
        assert_eq!(normalize_form("material-check").unwrap(), "material_check");
        assert_eq!(normalize_form("doc").unwrap(), "document");
        assert!(normalize_form("blog").is_err());
    }

    #[test]
    fn conflicting_metric_values_are_reported_not_resolved() {
        let claims = vec![
            ("r1".to_string(), vec![json!({"metric":"m","period":"2024","scope":"合并","value":1.2})]),
            ("r2".to_string(), vec![json!({"metric":"m","period":"2024","scope":"合并","value":1.3})]),
            ("r3".to_string(), vec![json!({"metric":"m","period":"2024","scope":"合并","value":1.2})]),
        ];
        let conflicts = claim_conflicts(&claims);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0]["metric"], "m");
        assert_eq!(conflicts[0]["values"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn allowed_literals_cannot_exempt_business_values() {
        let content = json!({"body":"流动比率为 999。","allowedLiterals":["999"]});
        assert!(validate_allowed_literals(&content, &[]).is_err());
        let content = json!({"body":"流动比率为 999。","allowedLiterals":["流动比率为 999"]});
        assert!(validate_allowed_literals(&content, &[]).is_err());
        let content = json!({"body":"流动比率为 999。","allowedLiterals":[
            {"type":"identifier","value":"流动比率为 999","source":"材料"}]});
        assert!(validate_allowed_literals(&content, &[]).is_err());
        let claims = vec![json!({"metric":"m","value":1.21})];
        assert_eq!(conflicting_numbers(&content, &claims, &[]), vec!["999".to_string()]);
        let content = json!({"body":"报告日期 2024-01-01，编号 HK-2024-7。",
            "allowedLiterals":[
                {"type":"date","value":"2024-01-01","source":"年报封面"},
                {"type":"identifier","value":"HK-2024-7","source":"材料第 3 页"}
            ]});
        assert!(validate_allowed_literals(&content, &[]).is_ok());
        assert!(conflicting_numbers(&content, &claims, &[]).is_empty());
        let content = json!({"body":"报告日期 2024-01-01。","allowedLiterals":["2024-01-01"]});
        assert!(validate_allowed_literals(&content, &[]).is_err(), "plain string cannot carry provenance");
        let content = json!({"body":"报告日期 2024-01-01。","allowedLiterals":[{"type":"identifier","value":"HK-2024-7"}]});
        assert!(validate_allowed_literals(&content, &[]).is_err(), "structured literal needs provenance");
        let content = json!({"body":"流动比率为 1.21。","allowedLiterals":["2024-01-01"]});
        assert!(conflicting_numbers(&content, &claims, &[]).is_empty());
    }

    #[test]
    fn numbers_must_come_from_confirmed_claims() {
        let content = json!({"body":"流动比率为 999，数据已核验。","allowedLiterals":["2024"]});
        let claims = vec![json!({"metric":"m","value":1.21})];
        let conflicts = conflicting_numbers(&content, &claims, &[]);
        assert_eq!(conflicts, vec!["999".to_string()]);
        let ok = json!({"body":"流动比率为 1.21，2024 年口径一致。"});
        assert!(conflicting_numbers(&ok, &claims, &[]).is_empty());
    }

    #[test]
    fn assembly_only_uses_provided_module_bodies() {
        let body = module_markdown(&json!({
            "body":"结论：流动比率 1.21。",
            "tables":[{"title":"指标","columns":["指标","数值"],"rows":[["流动比率","1.21"]]}]
        }));
        let doc = assemble_markdown(
            "交付文档",
            &[("流动性".into(), body)],
            &[json!({"title":"流动性","version":2,"deliveryMode":"DELEGATED","standardDigest":"abc","evidenceCount":1})],
            &[],
        );
        assert!(doc.contains("结论：流动比率 1.21。"));
        assert!(doc.contains("| 指标 | 数值 |"));
        assert!(doc.contains("委派验收"));
    }
}
