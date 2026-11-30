//! Delivery targets and module-only assembly.
//!
//! Phase three separates "the work is accepted" from "the user received a
//! result". Deliveries are frozen snapshots of accepted/verified module
//! versions plus an answer, structured data, check result, operation receipt or
//! an assembled document. Assembly never authors new business content.

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[path = "delivery_render.rs"]
mod render;
pub use render::{body_markdown, render_module, rendered_module_markdown};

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
        other => bail!("未知交付形式 {}；可用形式：{}", other, FORMS.join(" / ")),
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
    let body = body_markdown(&content["body"]);
    if !body.is_empty() {
        out.push_str(&body);
        out.push_str("\n\n");
    }
    for table in content["tables"].as_array().into_iter().flatten() {
        let table_start = out.len();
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
                        .or_else(|| cell["text"].as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| cell.to_string())
                        .replace('|', "\\|")
                        .replace(['\n', '\r'], " ")
                })
                .collect();
            out.push_str(&format!("| {} |\n", cells.join(" | ")));
        }
        out.push('\n');
        if let Some(note) = table["note"].as_str().filter(|s| !s.trim().is_empty()) {
            out.push_str(note);
            out.push_str("\n\n");
        }
        if let Some(id) = table["id"].as_str() {
            let marker = format!("{{{{table:{id}}}}}");
            if out[..table_start].contains(&marker) {
                let rendered = out.split_off(table_start);
                out = out.replace(&marker, rendered.trim());
            }
        }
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
        if let Some(description) = chart["description"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        {
            out.push_str(&format!(
                "\n>\n> {}",
                description.trim().replace('\n', "\n> ")
            ));
        }
        let steps: Vec<&str> = chart["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !steps.is_empty() {
            out.push_str(&format!(
                "\n>\n> {}",
                steps.join(" → ").replace('\n', "\n> ")
            ));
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

fn labelled_numeric_cells(cells: &[String], columns: &[String]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (index, cell) in cells.iter().enumerate() {
        if cell.trim().replace(',', "").parse::<f64>().is_err() {
            continue;
        }
        let next_unit = cells.get(index + 1).and_then(|next| text_unit(next.trim()));
        let header = columns.get(index).map(String::as_str).unwrap_or("");
        let header_unit = ["亿元", "万元", "人民币元", "元", "倍", "%", "°C", "℃"]
            .iter()
            .find_map(|label| header.contains(label).then(|| text_unit(label)).flatten());
        if let Some(unit) = next_unit.or(header_unit) {
            out.push((index, format!("{}{}", cell.trim(), unit_suffix(unit))));
        }
    }
    out
}

fn markdown_table_unit_values(body: &str) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let mut out = String::new();
    let mut headers = Vec::new();
    let cells = |line: &str| {
        line.trim()
            .trim_matches('|')
            .split('|')
            .map(|cell| cell.trim().to_string())
            .collect::<Vec<_>>()
    };
    for (index, line) in lines.iter().enumerate() {
        let separator = line.contains('|')
            && line.contains('-')
            && line.chars().all(|c| c.is_whitespace() || "|:-".contains(c));
        if separator && index > 0 {
            headers = cells(lines[index - 1]);
            out.push_str(line);
        } else if line.contains('|') && !headers.is_empty() {
            let mut row = cells(line);
            for (index, labelled) in labelled_numeric_cells(&row, &headers) {
                row[index] = labelled;
            }
            out.push_str(&row.join(" | "));
        } else {
            headers.clear();
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// All human-visible text in a module payload. Submission, acceptance and
/// document assembly use this same text for quote and numeric checks.
pub fn content_text(content: &Value) -> String {
    let mut out = String::new();
    out.push_str(&body_markdown(&content["body"]));
    out.push('\n');
    for table in content["tables"].as_array().into_iter().flatten() {
        for key in ["title", "note"] {
            if let Some(text) = table[key].as_str() {
                out.push_str(text);
                out.push('\n');
            }
        }
        for cell in table["columns"].as_array().into_iter().flatten() {
            if let Some(text) = cell.as_str().or_else(|| cell["text"].as_str()) {
                out.push_str(text);
                out.push('\n');
            }
        }
        for row in table["rows"].as_array().into_iter().flatten() {
            let cells: Vec<String> = row
                .as_array()
                .into_iter()
                .flatten()
                .map(|cell| {
                    cell.as_str()
                        .or_else(|| cell["text"].as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| cell.to_string())
                })
                .collect();
            for (index, cell) in cells.iter().enumerate() {
                out.push_str(cell);
                // Preserve row/column units next to numeric cells. Separating
                // cells by newlines used to accept yuan values labelled 万元.
                let numeric = cell.trim().replace(',', "").parse::<f64>().is_ok();
                if numeric {
                    let next_unit = cells.get(index + 1).and_then(|next| text_unit(next.trim()));
                    let column = table["columns"][index].as_str().unwrap_or("");
                    let header_unit = ["亿元", "万元", "人民币元", "元", "倍", "%", "°C", "℃"]
                        .iter()
                        .find_map(|label| {
                            column.contains(label).then(|| text_unit(label)).flatten()
                        });
                    if let Some(unit) = next_unit.or(header_unit) {
                        out.push_str(unit_suffix(unit));
                    }
                }
                out.push(' ');
            }
            out.push('\n');
        }
    }
    for chart in content["charts"].as_array().into_iter().flatten() {
        for key in ["title", "caption", "description", "interpretation", "note", "source"] {
            if let Some(text) = chart[key].as_str() {
                out.push_str(text);
                out.push('\n');
            }
        }
        for step in chart["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            out.push_str(step);
            out.push('\n');
        }
        for series in chart["series"].as_array().into_iter().flatten() {
            if let Some(name) = series["name"].as_str() {
                out.push_str(name);
                out.push('\n');
            }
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
    [
        "ev_", "find_", "res_", "art_", "artv_", "dlv_", "rev_", "ct_", "exec_", "task_", "user_",
        "msg_", "req_", "review_", "plan_", "node_", "scn_",
    ]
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
            .ok()
            .and_then(|day| chrono::NaiveDate::from_ymd_opt(year as i32, month, day))
            .is_some(),
    }
}

fn valid_time_literal(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    (2..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|part| part.len() == 2 && part.bytes().all(|c| c.is_ascii_digit()))
        && parts.iter().enumerate().all(|(index, part)| {
            part.parse::<u32>()
                .map(|number| number < if index == 0 { 24 } else { 60 })
                .unwrap_or(false)
        })
}

fn valid_vehicle_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(province) = chars.next() else {
        return false;
    };
    if !"京津沪渝冀豫云辽黑湘皖鲁新苏浙赣鄂桂甘晋蒙陕吉闽贵粤青藏川宁琼".contains(province)
    {
        return false;
    }
    if !chars
        .next()
        .map(|c| c.is_ascii_uppercase())
        .unwrap_or(false)
    {
        return false;
    }
    let suffix: String = chars.collect();
    let suffix = suffix.strip_prefix(['·', '.']).unwrap_or(&suffix);
    (5..=6).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && suffix.bytes().any(|c| c.is_ascii_digit())
}

fn valid_identifier_literal_with(
    value: &str,
    conventions: &crate::domain::DomainConventions,
) -> bool {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 64 {
        return false;
    }
    if conventions.identifier_patterns.iter().any(|pattern| {
        regex::Regex::new(&format!("^(?:{pattern})$"))
            .map(|re| re.is_match(value))
            .unwrap_or(false)
    }) {
        return true;
    }
    if valid_vehicle_identifier(value) {
        return true;
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_.:/#()".contains(c))
    {
        return false;
    }
    // Identifiers and codes must contain a letter; pure digits/separators are
    // business values or dates and cannot be exempted here — except standard
    // 6-digit codes or 8–13 digit filing/batch IDs with declared sources.
    if value.chars().any(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    matches!(value.len(), 6 | 8..=13) && value.chars().all(|c| c.is_ascii_digit())
}

fn valid_identifier_literal(value: &str) -> bool {
    valid_identifier_literal_with(value, &crate::domain::DomainConventions::default())
}

/// Allowed literals are typed date/time/code exemptions, not free text. Every entry
/// must declare `type`, a formatted `value`, and `source` or `evidenceId`.
pub fn allowed_literal_values(content: &Value, extra: &[String]) -> anyhow::Result<Vec<String>> {
    allowed_literal_values_with(content, extra, &crate::domain::DomainConventions::default())
}

pub fn allowed_literal_values_with(
    content: &Value,
    extra: &[String],
    conventions: &crate::domain::DomainConventions,
) -> anyhow::Result<Vec<String>> {
    let mut values = Vec::new();
    for entry in content["allowedLiterals"].as_array().into_iter().flatten() {
        match entry {
            Value::String(text) => {
                anyhow::bail!(
                    "allowedLiterals 的“{}”缺少类型和出处；请改用 {{\"type\":\"date|time|identifier|code\",\"value\":\"...\",\"source\":\"...\"}}，业务语句和纯数值不能作为豁免",
                    text
                );
            }
            Value::Object(object) => {
                let kind = object
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let value = object
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("allowedLiterals 结构化项缺少 value"))?;
                let valid = match kind {
                    "date" => valid_date_literal(value),
                    "time" => valid_time_literal(value),
                    "identifier" | "code" => valid_identifier_literal_with(value, conventions),
                    other => anyhow::bail!(
                        "allowedLiterals 类型 {} 无效；只允许 date/time/identifier/code",
                        if other.is_empty() { "缺失" } else { other }
                    ),
                };
                if !valid {
                    anyhow::bail!(
                        "allowedLiterals 的 {} 值“{}”格式无效；日期使用 YYYY-MM-DD，时间使用 HH:MM[:SS]，编号使用字母/数字/-_.:/#() 或领域包声明的编号规则",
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
            _ => anyhow::bail!(
                "allowedLiterals 项必须是带出处的 {{\"type\",\"value\",\"source\"}} 对象"
            ),
        }
    }
    for text in extra {
        let text = text.trim();
        if valid_date_literal(text) || valid_identifier_literal_with(text, conventions) {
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

pub fn validate_allowed_literals_with(
    content: &Value,
    extra: &[String],
    conventions: &crate::domain::DomainConventions,
) -> anyhow::Result<()> {
    allowed_literal_values_with(content, extra, conventions).map(|_| ())
}

/// Numbers in a module payload that are not backed by a confirmed claim and not
/// explicitly allowed as identifiers/dates. This is deliberately the same
/// payload that document assembly publishes, not a separate summary.
fn claim_value_in_text_unit_with(
    value: f64,
    claim_unit: &str,
    text_unit: &str,
    conventions: &crate::domain::DomainConventions,
) -> Option<f64> {
    if let Some(custom) = conventions
        .unit_scales
        .iter()
        .find(|u| u.suffix == text_unit)
    {
        if canonical_unit_name(claim_unit) == canonical_unit_name(&custom.base_unit) {
            return Some(value / custom.scale);
        }
        if let Some(claim_scale) = conventions
            .unit_scales
            .iter()
            .find(|u| u.suffix == claim_unit && u.base_unit == custom.base_unit)
        {
            return Some(value * claim_scale.scale / custom.scale);
        }
    }
    let text = canonical_unit_name(text_unit);
    let claim = canonical_unit_name(claim_unit);
    match text {
        "percent" => match claim {
            "percent" => Some(value),
            "ratio" => Some(value * 100.0),
            _ => None,
        },
        "times" => match claim {
            "times" | "ratio" => Some(value),
            _ => None,
        },
        "cny" | "cny_10k" | "cny_100m" => {
            if !matches!(claim, "cny" | "cny_10k" | "cny_100m") {
                return None;
            }
            let base = normalize_amount(value, claim);
            let divisor = match text {
                "cny_100m" => 100_000_000.0,
                "cny_10k" => 10_000.0,
                _ => 1.0,
            };
            Some(base / divisor)
        }
        "celsius" => (claim == "celsius").then_some(value),
        other => (claim == other || (other == "ratio" && claim == "times")).then_some(value),
    }
}

pub fn conflicting_numbers(
    content: &Value,
    claims: &[Value],
    extra_allowed: &[String],
) -> Vec<String> {
    conflicting_numbers_with(
        content,
        claims,
        extra_allowed,
        &crate::domain::DomainConventions::default(),
    )
}

pub fn conflicting_numbers_with(
    content: &Value,
    claims: &[Value],
    extra_allowed: &[String],
    conventions: &crate::domain::DomainConventions,
) -> Vec<String> {
    let text = markdown_table_unit_values(&content_text(content)).replace(',', "");
    let allowed_entries: Vec<String> =
        allowed_literal_values_with(content, extra_allowed, conventions).unwrap_or_default();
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
        let line_start = text[..token_start].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prefix = text[line_start..token_start].trim();
        let markdown_prefix =
            prefix.is_empty() || (prefix.len() <= 6 && prefix.bytes().all(|b| b == b'#'));
        let digits_end = text[token_start..]
            .find(|c: char| !c.is_ascii_digit())
            .map(|offset| token_start + offset)
            .unwrap_or(text.len());
        let suffix = &text[digits_end..];
        if markdown_prefix
            && [". ", ") ", "、 ", "． "]
                .iter()
                .any(|marker| suffix.starts_with(marker))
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
        let custom_unit = conventions
            .unit_scales
            .iter()
            .filter(|u| !u.suffix.is_empty() && trimmed_after.starts_with(u.suffix.as_str()))
            .max_by_key(|u| u.suffix.len())
            .map(|u| u.suffix.as_str());
        let unit = custom_unit.or_else(|| text_unit(trimmed_after));
        // A four-digit year (19xx / 20xx) in tables, headings or ranges
        // (`2023`, `2023—2025`, `2025年`, `2025-12-31`) is a calendar label,
        // not a numeric business assertion.
        let year = !negative
            && token.len() == 4
            && token.bytes().all(|b| b.is_ascii_digit())
            && (token.starts_with("19") || token.starts_with("20"))
            && unit.is_none();
        if year {
            continue;
        }
        // Standard 6-digit entity/listing codes (e.g. 601012, 300274, 002459)
        // when written without a numeric unit are identifiers, not amounts.
        let entity_code = !negative
            && token.len() == 6
            && token.bytes().all(|b| b.is_ascii_digit())
            && unit.is_none()
            && matches!(token.as_bytes()[0], b'0' | b'3' | b'6' | b'8');
        if entity_code {
            continue;
        }
        // 定位信息（页码、章节号、图表序号）不是业务数值：年报里的“第 116—117 页”
        // “9/249”“表 3”若都要走 allowedLiterals，每份报告都会白跑几轮修订。
        if is_locator_number(&text, line_start, token_start, index) {
            continue;
        }
        let decimals = token
            .split_once('.')
            .map(|(_, fraction)| fraction.len())
            .unwrap_or(0);
        let matched = claims.iter().any(|claim| {
            let Some(claim_value) = claim["value"].as_f64() else {
                return false;
            };
            let claim_unit = claim["unit"].as_str().unwrap_or("");
            if let Some(text_unit) = unit {
                let Some(claim_value) =
                    claim_value_in_text_unit_with(claim_value, claim_unit, text_unit, conventions)
                else {
                    return false;
                };
                // A rendered value is allowed to round the frozen claim to the
                // displayed precision (e.g. 0.644280438 -> 64.428% or
                // 99,092,656,484.29 -> 990.9266亿元). The tolerance follows the
                // number of written decimals; integers remain effectively exact.
                let rounding = if decimals > 0 {
                    0.5 * 10f64.powi(-(decimals as i32))
                } else {
                    0.0
                };
                (value - claim_value).abs()
                    <= rounding.max(1e-9 * claim_value.abs().max(1.0))
            } else {
                // Unitless numbers in Markdown tables (where the unit lives in
                // the column header, e.g. `流动比率(倍)` or `自由现金流(亿元)`)
                // may be rounded to the written decimal places, or scaled by
                // standard monetary/percentage display factors (亿元/万元/%).
                let rounding = if decimals > 0 {
                    0.5 * 10f64.powi(-(decimals as i32))
                } else {
                    0.0
                };
                let tol = |target: f64| rounding.max(1e-9 * target.abs().max(1.0));
                if (value - claim_value).abs() <= tol(claim_value) {
                    return true;
                }
                let canonical = crate::calculation::canonical_unit(claim_unit);
                let scales: &[f64] = match canonical {
                    "cny" => &[1e-8, 1e-4],
                    "ratio" => &[100.0],
                    "percent" => &[0.01],
                    _ => &[],
                };
                scales.iter().any(|scale| {
                    let scaled = claim_value * scale;
                    (value - scaled).abs() <= tol(scaled)
                })
            }
        });
        if !matched {
            let display = if negative {
                format!("-{}", token)
            } else {
                token.to_string()
            };
            offending.push(match unit {
                Some(unit) => {
                    let suffix = unit_suffix(unit);
                    format!("{}{}", display, if suffix.is_empty() { unit } else { suffix })
                }
                None => display,
            });
        }
    }
    offending.sort();
    offending.dedup();
    offending
}

/// Page and section references (`第 116—117 页`, `页脚“9/249”`, `表 3`, `图 2`)
/// locate text instead of asserting a value, so they are not business numbers.
/// The rule is deliberately narrow: integers only, with explicit locator words,
/// so business counts (`5 项担保`) and numeric ratios (`120/100`) are still checked.
fn is_locator_number(text: &str, line_start: usize, start: usize, end: usize) -> bool {
    let token = &text[start..end];
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    const AFTER_NOUNS: [&str; 4] = ["页", "节", "章", "篇"];
    const BEFORE_NOUNS: [&str; 2] = ["表", "图"];
    const PAGE_CONTEXT: [&str; 3] = ["页脚", "页码", "第"];
    let before = text[line_start..start].trim_end();
    let after = text[end..].trim_start();
    if AFTER_NOUNS.iter().any(|noun| after.starts_with(noun)) {
        return true;
    }
    if before.ends_with('第') && after.chars().next().is_some_and(|c| "页节章篇表图".contains(c)) {
        return true;
    }
    if BEFORE_NOUNS.iter().any(|noun| before.ends_with(noun)) {
        return true;
    }
    // Page range: `第 116—117 页` or `116-117 页` (the left endpoint has a dash and
    // another short integer followed by a locator noun).
    if let Some(rest) = after.strip_prefix('—').or_else(|| after.strip_prefix('-')) {
        let rest = rest.trim_start();
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty()
            && digits.len() <= 4
            && AFTER_NOUNS
                .iter()
                .any(|noun| rest[digits.len()..].trim_start().starts_with(noun))
        {
            return true;
        }
    }
    // Explicit PDF page footer like `页脚“9/249”` or `第 9/249 页`: require a
    // page-context marker on the same line before the slash expression, and keep
    // both page numbers to 1–4 digits so arbitrary ratios (`120/100`) fail check.
    let page_footer_context = |prefix: &str| {
        let trimmed = prefix.trim_end_matches(|c: char| "“\"'‘(（[【 \t".contains(c));
        PAGE_CONTEXT.iter().any(|marker| trimmed.ends_with(marker))
    };
    if token.len() <= 4 && after.starts_with('/') {
        let rest = &after[1..];
        let rhs: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let rhs_ok = (1..=4).contains(&rhs.len())
            && !rest[rhs.len()..].starts_with('.');
        let trailing_page = rest[rhs.len()..].trim_start().starts_with('页');
        if rhs_ok && (trailing_page || page_footer_context(before)) {
            return true;
        }
    }
    if token.len() <= 4 && before.ends_with('/') {
        let before_slash = &before[..before.len() - 1];
        let lhs_len = before_slash
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .count();
        if (1..=4).contains(&lhs_len) {
            let lhs_prefix = &before_slash[..before_slash.len() - lhs_len];
            if after.starts_with('页') || page_footer_context(lhs_prefix) {
                return true;
            }
        }
    }
    false
}

fn text_unit(after: &str) -> Option<&'static str> {
    let after = after.strip_prefix("人民币").unwrap_or(after).trim_start();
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
    } else if after.starts_with("°C")
        || after.starts_with("℃")
        || after.starts_with("摄氏度")
        || after.starts_with("celsius")
    {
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
    claim_conflicts_with_assumptions(adopted, &BTreeMap::new())
}

/// Only server-registered assumption evidence can distinguish scenarios. Labels
/// supplied in result text cannot suppress a factual conflict. Base observations
/// stay in the factual group; derived outputs inherit their assumption inputs.
pub fn claim_conflicts_with_assumptions(
    adopted: &[(String, Vec<Value>)],
    assumptions: &BTreeMap<String, Value>,
) -> Vec<Value> {
    fn context(claim: &Value, assumptions: &BTreeMap<String, Value>, depth: usize) -> std::collections::BTreeSet<String> {
        let mut keys = std::collections::BTreeSet::new();
        if depth > 32 { return keys; }
        if let Some(declared) = claim["evidenceId"].as_str().and_then(|id| assumptions.get(id)) {
            let fields = ["metric", "value", "unit", "entity", "period", "scope", "sourcePeriod"];
            if fields.iter().all(|field| if *field == "value" {
                claim[*field].as_f64() == declared[*field].as_f64()
            } else { claim[*field] == declared[*field] }) {
                let identity: BTreeMap<_, _> = fields.iter().map(|field| (*field, declared[*field].clone())).collect();
                keys.insert(serde_json::to_string(&identity).unwrap());
            }
        }
        for input in claim["derivation"]["inputs"].as_object().into_iter().flat_map(|inputs| inputs.values()) {
            keys.extend(context(input, assumptions, depth + 1));
        }
        keys
    }
    let mut groups: BTreeMap<(String, String, String, String, Vec<String>), Vec<(String, Value)>> =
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
                context(claim, assumptions, 0).into_iter().collect(),
            );
            groups
                .entry(key)
                .or_default()
                .push((result_id.clone(), claim.clone()));
        }
    }
    let mut conflicts = Vec::new();
    for ((metric, period, scope, entity, scenario), values) in groups {
        let distinct: std::collections::BTreeSet<String> = values
            .iter()
            .map(|(_, claim)| {
                format!(
                    "{}|{}",
                    normalize_amount(
                        claim["value"].as_f64().unwrap_or(0.0),
                        claim["unit"].as_str().unwrap_or("")
                    ),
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
                "scenarioAssumptions": scenario,
                "values": values.iter().map(|(id, value)| {
                    let mut entry = json!({"resultId": id, "value": value["value"], "unit": value["unit"]});
                    if let Some(finding_id) = value["_reportFindingId"].as_str() {
                        entry["findingId"] = json!(finding_id);
                        entry["standardIds"] = value["_reviewStandardIds"].clone();
                    }
                    entry
                }).collect::<Vec<_>>(),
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
    for (heading, body) in sections {
        out.push_str(&format!("## {}\n\n", heading.trim()));
        out.push_str(&nest_module_headings(body.trim()));
        out.push_str("\n\n");
    }
    out.push_str("## 附：采用模块与版本\n\n");
    out.push_str(
        "| 模块 | 交付方式 | 结果版本 | 标准版本 | 依据 |\n| --- | --- | --- | --- | --- |\n",
    );
    for item in adopted {
        out.push_str(&format!(
            "| {} | {} | v{} | {}… | {} 条证据 |\n",
            item["title"]
                .as_str()
                .unwrap_or(item["nodeId"].as_str().unwrap_or("模块")),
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

/// Module authors can use their own heading hierarchy. Nest that hierarchy
/// under the assembled chapter without changing prose, tables or code blocks.
fn nest_module_headings(body: &str) -> String {
    let mut fence: Option<(char, usize)> = None;
    let mut levels = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().unwrap_or(' ');
        let count = trimmed.chars().take_while(|c| *c == marker).count();
        if matches!(marker, '`' | '~') && count >= 3 {
            match fence {
                None => fence = Some((marker, count)),
                Some((kind, size)) if marker == kind && count >= size
                    && trimmed[count..].trim().is_empty() => fence = None,
                _ => {}
            }
            levels.push(None);
            continue;
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        levels.push((fence.is_none() && (1..=6).contains(&level)
            && line.as_bytes().get(level).is_some_and(u8::is_ascii_whitespace))
            .then_some(level));
    }
    let shift = 3usize.saturating_sub(levels.iter().flatten().copied().min().unwrap_or(3));
    body.lines().zip(levels).map(|(line, level)| {
        if let Some(level) = level {
            format!("{}{}", "#".repeat((level + shift).min(6)), &line[level..])
        } else { line.to_string() }
    }).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_tables_cannot_bypass_unit_consistency() {
        let claims = vec![json!({"value":1210000000.0,"unit":"cny"})];
        let wrong = json!({"body":"| 项目 | 数值 | 单位 |\n| --- | --- | --- |\n| 资产 | 1210000000 | 万元 |"});
        assert!(!conflicting_numbers(&wrong, &claims, &[]).is_empty());
        let right = json!({"body":"| 项目 | 金额（万元） |\n| --- | --- |\n| 资产 | 121000 |"});
        assert!(conflicting_numbers(&right, &claims, &[]).is_empty());
    }

    #[test]
    fn qualitative_chart_content_is_published_and_checked() {
        let content = json!({"charts":[
            {"kind":"flow","title":"核验链路","steps":["核对来源","计算比率 999 倍"]},
            {"type":"flow","description":"复核边界 888 倍"}
        ]});
        let markdown = module_markdown(&content);
        assert!(markdown.contains("核对来源 → 计算比率 999 倍"));
        assert!(markdown.contains("复核边界 888 倍"));
        let offending = conflicting_numbers(&content, &[], &[]);
        assert!(offending.iter().any(|v| v.contains("999")));
        assert!(offending.iter().any(|v| v.contains("888")));
    }

    #[test]
    fn table_units_apply_to_numeric_cells_from_row_or_column() {
        let claims = vec![json!({"value":1_210_000_000.0,"unit":"cny"})];
        let bad_row = json!({"tables":[{"columns":["项目","本期数值","单位与口径"],"rows":[["流动资产",1_210_000_000.0,{"text":"人民币万元；合并口径"}]]}]});
        assert!(!conflicting_numbers(&bad_row, &claims, &[]).is_empty());
        let correct =
            json!({"tables":[{"columns":["项目","金额（万元）"],"rows":[["流动资产",121000.0]]}]});
        assert!(conflicting_numbers(&correct, &claims, &[]).is_empty());
        let bad_column = json!({"tables":[{"columns":["项目","金额（万元）"],"rows":[["流动资产",1_210_000_000.0]]}]});
        assert!(!conflicting_numbers(&bad_column, &claims, &[]).is_empty());
    }

    #[test]
    fn markdown_numbering_is_not_a_business_value_but_chart_names_are() {
        let content = json!({"body":"### 1. 材料边界\n1. 仅核验提供的材料\n2. 比率为 1.21 倍"});
        let claims = vec![json!({"value":1.21,"unit":"times"})];
        assert!(conflicting_numbers(&content, &claims, &[]).is_empty());
        let content = json!({"body":"1. 比率为 999 倍", "charts":[{"series":[{"name":"比率 888 倍", "data":[1.21]}]}]});
        let conflicts = conflicting_numbers(&content, &claims, &[]);
        assert!(conflicts.contains(&"999倍".to_string()));
        assert!(conflicts.contains(&"888倍".to_string()));
        let content = json!({"body":"核验结果\n{{table:metrics}}", "tables":[{"id":"metrics", "columns":["结论"],"rows":[[{"text":"流动比率 1.21 倍"}]]}]});
        assert!(!module_markdown(&content).contains("{{table:"));
        assert!(module_markdown(&content).contains("| 流动比率 1.21 倍 |"));
        assert!(!module_markdown(&content).contains("\"text\""));
    }

    #[test]
    fn domain_conventions_extend_identifier_and_unit_validation_without_core_changes() {
        let conventions = crate::domain::DomainConventions {
            identifier_patterns: vec![r"LOT-\d{4}-\d{3}".into()],
            unit_scales: vec![crate::domain::UnitScaleDef {
                suffix: "吨".into(),
                base_unit: "kg".into(),
                scale: 1000.0,
            }],
            scope_aliases: Default::default(),
        };
        let content = json!({
            "body": "批次 LOT-2026-008 抽检重量 2.5 吨。",
            "allowedLiterals": [{"type":"identifier","value":"LOT-2026-008","source":"冷链入库单"}]
        });
        assert!(validate_allowed_literals_with(&content, &[], &conventions).is_ok());
        // 2500 kg == 2.5 吨 via package-declared UnitScaleDef
        let claims = vec![json!({"value": 2500.0, "unit": "kg"})];
        assert!(conflicting_numbers_with(&content, &claims, &[], &conventions).is_empty());
        // Without matching claim value, 3.0 吨 is still rejected.
        let wrong = json!({"body": "抽检重量 3.0 吨。"});
        let offending = conflicting_numbers_with(&wrong, &claims, &[], &conventions);
        assert!(offending.contains(&"3.0吨".to_string()));
    }

    #[test]
    fn page_and_section_references_are_locators_not_business_values() {
        let content = json!({"body":"第八节 财务报告：合并利润表位于第 116—117 页，页脚“9/249”，详见 表 3 与 图 2。"});
        assert!(conflicting_numbers(&content, &[], &[]).is_empty());
        // 业务计数、分数比率与脱离定位语境的数字仍必须经由 claim 校验，不得被页码规则误放行。
        let content = json!({"body":"营业收入同比增减 31.93%，新增 5 项担保，涉及 3 条产线，比率 120/100，页脚 9。"});
        let offending = conflicting_numbers(&content, &[], &[]);
        assert!(offending.iter().any(|v| v.contains("31.93")));
        assert!(offending.contains(&"5".to_string()));
        assert!(offending.contains(&"3".to_string()));
        assert!(offending.contains(&"120".to_string()));
        assert!(offending.contains(&"100".to_string()));
    }

    #[test]
    fn exchange_codes_are_valid_identifier_literals_but_plain_numbers_are_not() {
        // 证券代码与公告编号是纯数字，却是天然唯一的标识，报告正文必须能原样引用。
        assert!(valid_identifier_literal("688390"));
        assert!(valid_identifier_literal("1225238488"));
        assert!(valid_identifier_literal("688390.SH"));
        assert!(valid_identifier_literal("K-CALC-FIN-CURRENT"));
        // 业务数值与年份不能被当作编号放行：长度不合、或本身就是财务数字。
        assert!(!valid_identifier_literal("2025"));
        assert!(!valid_identifier_literal("80"));
        assert!(!valid_identifier_literal("1.21"));
        assert!(!valid_identifier_literal("1000000"));
        // 编号仍必须声明出处，纯数字不会绕过 source/evidenceId 要求。
        let missing_source = json!({"allowedLiterals":[{"type":"identifier","value":"688390"}]});
        assert!(allowed_literal_values(&missing_source, &[]).is_err());
        let declared = json!({"allowedLiterals":[{"type":"identifier","value":"688390","source":"年报封面公司代码"}]});
        assert!(allowed_literal_values(&declared, &[]).is_ok());
    }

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
            (
                "r1".to_string(),
                vec![json!({"metric":"m","period":"2024","scope":"合并","value":1.2})],
            ),
            (
                "r2".to_string(),
                vec![json!({"metric":"m","period":"2024","scope":"合并","value":1.3})],
            ),
            (
                "r3".to_string(),
                vec![json!({"metric":"m","period":"2024","scope":"合并","value":1.2})],
            ),
        ];
        let conflicts = claim_conflicts(&claims);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0]["metric"], "m");
        assert_eq!(conflicts[0]["values"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn distinct_registered_scenarios_coexist_but_same_scenario_conflicts_remain() {
        let base = json!({"metric":"sales","period":"2025","scope":"segment","entity":"company","unit":"cny","value":1000});
        let assumption = |id: &str, value: f64| json!({"metric":"change","period":"2025","scope":"segment","entity":"company","unit":"ratio","value":value,"evidenceId":id});
        let a = assumption("a", 0.01);
        let b = assumption("b", 0.02);
        let registry = BTreeMap::from([("a".into(), a.clone()), ("b".into(), b.clone()), ("a-copy".into(), a.clone())]);
        let output = |input: &Value, value: f64| json!({"metric":"impact","period":"2025","scope":"segment","entity":"company","unit":"cny","value":value,"derivation":{"inputs":{"R":base,"S":input}}});
        let adopted = vec![("r1".into(), vec![base.clone(), a.clone(), output(&a, 10.0)]),
            ("r2".into(), vec![base.clone(), b.clone(), output(&b, 20.0)])];
        assert_eq!(claim_conflicts(&adopted).len(), 2);
        assert!(claim_conflicts_with_assumptions(&adopted, &registry).is_empty());
        let mut conflicting = adopted.clone();
        conflicting.push(("bad".into(), vec![output(&a, 11.0)]));
        assert_eq!(claim_conflicts_with_assumptions(&conflicting, &registry).len(), 1);
        // Re-registering the identical assumption is not a new scenario.
        let duplicate = assumption("a-copy", 0.01);
        conflicting[2].1 = vec![output(&duplicate, 11.0)];
        assert_eq!(claim_conflicts_with_assumptions(&conflicting, &registry).len(), 1);
        let mut wrong_base = base.clone(); wrong_base["value"] = json!(900);
        conflicting[2].1 = vec![wrong_base];
        assert_eq!(claim_conflicts_with_assumptions(&conflicting, &registry).len(), 1);
        // An arbitrary scenario label or altered registered assumption cannot
        // turn two conflicting factual observations into separate scenarios.
        let mut fake = base.clone(); fake["value"] = json!(900); fake["scenario"] = json!("optimistic");
        conflicting[2].1 = vec![fake];
        assert_eq!(claim_conflicts_with_assumptions(&conflicting, &registry).len(), 1);
        let mut forged = a.clone(); forged["value"] = json!(0.03);
        assert!(claim_conflicts_with_assumptions(&[("x".into(), vec![output(&forged, 30.0), output(&forged, 40.0)])], &registry).len() == 1);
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
        assert_eq!(
            conflicting_numbers(&content, &claims, &[]),
            vec!["999".to_string()]
        );
        let content = json!({"body":"报告日期 2024-01-01，编号 HK-2024-7。",
        "allowedLiterals":[
            {"type":"date","value":"2024-01-01","source":"年报封面"},
            {"type":"identifier","value":"HK-2024-7","source":"材料第 3 页"}
        ]});
        assert!(validate_allowed_literals(&content, &[]).is_ok());
        assert!(conflicting_numbers(&content, &claims, &[]).is_empty());
        let content = json!({"body":"报告日期 2024-01-01。","allowedLiterals":["2024-01-01"]});
        assert!(
            validate_allowed_literals(&content, &[]).is_err(),
            "plain string cannot carry provenance"
        );
        let content = json!({"body":"报告日期 2024-01-01。","allowedLiterals":[{"type":"identifier","value":"HK-2024-7"}]});
        assert!(
            validate_allowed_literals(&content, &[]).is_err(),
            "structured literal needs provenance"
        );
        let content = json!({"body":"流动比率为 1.21。","allowedLiterals":["2024-01-01"]});
        assert!(conflicting_numbers(&content, &claims, &[]).is_empty());
    }

    #[test]
    fn sourced_times_and_vehicle_identifiers_are_not_business_numbers() {
        let content = json!({"body":"沪A·12345 于 16:00 记录，复核时间 16:00:59。温度 9.1°C。",
        "allowedLiterals":[
            {"type":"identifier","value":"沪A·12345","source":"运输记录车牌列"},
            {"type":"time","value":"16:00","source":"运输记录时间列"},
            {"type":"time","value":"16:00:59","source":"核验日志"}
        ]});
        assert!(validate_allowed_literals(&content, &[]).is_ok());
        assert!(
            conflicting_numbers(&content, &[json!({"value":9.1,"unit":"celsius"})], &[]).is_empty()
        );
        assert!(valid_identifier_literal("沪AD12345"));
        for invalid in ["24:00", "16:60", "16:00:60", "1:00", "16:00 999", "999"] {
            let invalid =
                json!({"allowedLiterals":[{"type":"time","value":invalid,"source":"材料"}]});
            assert!(validate_allowed_literals(&invalid, &[]).is_err());
        }
        for invalid in ["流动比率为999", "沪A999", "沪A·12345温度999", "999"] {
            assert!(
                !valid_identifier_literal(invalid),
                "invalid identifier {invalid}"
            );
        }
        let unsourced = json!({"allowedLiterals":[{"type":"time","value":"16:00"}]});
        assert!(validate_allowed_literals(&unsourced, &[]).is_err());
    }

    #[test]
    fn sourced_dates_must_be_calendar_dates() {
        assert!(valid_date_literal("2024-02-29"));
        assert!(valid_date_literal("2024年02月29日"));
        assert!(!valid_date_literal("2025-02-29"));
        assert!(!valid_date_literal("2026-04-31"));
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
            &[
                json!({"title":"流动性","version":2,"deliveryMode":"DELEGATED","standardDigest":"abc","evidenceCount":1}),
            ],
            &[],
        );
        assert!(doc.contains("结论：流动比率 1.21。"));
        assert!(doc.contains("| 指标 | 数值 |"));
        assert!(doc.contains("委派验收"));
    }

    #[test]
    fn assembly_nests_author_headings_and_preserves_fenced_content() {
        let body = "# 原模块标题\n\n## 依据\n数值 1.21，文字保持。\n```markdown\n# 示例原文\n```\n### 表格\n| 指标 | 值 |\n| --- | --- |\n| 比率 | 1.21 |";
        let doc = assemble_markdown("报告", &[("一、财务".into(), body.into())], &[], &[]);
        assert!(doc.contains("## 一、财务\n\n### 原模块标题\n\n#### 依据"));
        assert!(doc.contains("```markdown\n# 示例原文\n```\n##### 表格"));
        assert!(doc.contains("数值 1.21，文字保持。"));
        assert!(doc.contains("| 比率 | 1.21 |"));
        assert!(!doc.contains("## 1. 一、"));
    }
}

#[cfg(test)]
mod rendered_precision_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rendered_percent_and_cny_rounding_match_frozen_claims() {
        let content = json!({
            "body": "资产负债率 64.428%，经营现金流 990.9266亿元，同比下降 -10.4769%。"
        });
        let claims = vec![
            json!({"metric":"debt","value":0.6442804382295411,"unit":"ratio"}),
            json!({"metric":"cash","value":99092656484.29,"unit":"cny"}),
            json!({"metric":"growth","value":-0.10476855,"unit":"ratio"}),
        ];
        let offending = conflicting_numbers(&content, &claims, &[]);
        assert!(offending.is_empty(), "{offending:?}");
    }

    #[test]
    fn rendered_numbers_still_reject_unrelated_values() {
        let content = json!({"body": "资产负债率 64.5%，经营现金流 991.5亿元。"});
        let claims = vec![
            json!({"metric":"debt","value":0.644280438,"unit":"ratio"}),
            json!({"metric":"cash","value":99092656484.29,"unit":"cny"}),
        ];
        let offending = conflicting_numbers(&content, &claims, &[]);
        assert!(offending.iter().any(|v| v == "64.5%"), "{offending:?}");
        assert!(offending.iter().any(|v| v == "991.5亿元"), "{offending:?}");
    }
}
