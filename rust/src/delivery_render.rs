//! Presentation of accepted payloads. No new business values or conclusions.
use crate::calculation::{canonical_scope, canonical_unit};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

pub fn body_markdown(body: &Value) -> String {
    match body {
        Value::String(text) => text.trim().to_string(),
        Value::Array(parts) => parts
            .iter()
            .map(body_markdown)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(part) => {
            let mut blocks = Vec::new();
            if let Some(heading) = part.get("heading").and_then(Value::as_str) {
                blocks.push(format!("### {}", heading.trim()));
            }
            for key in ["paragraphs", "text", "body"] {
                if let Some(value) = part.get(key) {
                    let text = body_markdown(value);
                    if !text.is_empty() {
                        blocks.push(text);
                    }
                }
            }
            blocks.join("\n\n")
        }
        _ => String::new(),
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn claim_for<'a>(selector: &str, claims: &'a [Value]) -> Result<&'a Value> {
    crate::report::resolve_claim(selector, claims)
}

// Conversion is display-only; the accepted claim and its audit value stay intact.
fn display_value(claim: &Value, target: &str) -> Result<Option<f64>> {
    let source = canonical_unit(claim["unit"].as_str().unwrap_or(""));
    let target = canonical_unit(target);
    let scale = if source == target {
        1.0
    } else {
        match (source, target) {
            ("ratio", "percent") => 100.0,
            ("percent", "ratio") => 0.01,
            ("cny", "万元") => 0.0001,
            ("cny", "亿元") => 0.00000001,
            ("万元", "cny") => 10000.0,
            ("亿元", "cny") => 100000000.0,
            _ => bail!("显示单位 {target} 不能由已核验单位 {source} 换算"),
        }
    };
    Ok(claim["value"].as_f64().map(|v| v * scale))
}

/// Resolve `{{claim:<selector>}}` placeholders to a verified value.
fn claim_placeholder(text: &str, claims: &[Value]) -> Result<Option<f64>> {
    let Some(inner) = text
        .trim()
        .strip_prefix("{{claim:")
        .and_then(|rest| rest.strip_suffix("}}"))
    else {
        return Ok(None);
    };
    let claim = claim_for(inner.trim(), claims)?;
    Ok(claim["value"].as_f64())
}

/// Parse one chart point from any of the shapes the model may send:
/// a bare number, a `{x,y}`/`{label,value}`/`{period,value}` object, an
/// `[x, y]` tuple, or a `{{claim:...}}` placeholder.
fn parse_point(value: &Value, claims: &[Value]) -> Result<(Option<String>, Option<f64>)> {
    match value {
        Value::Number(number) => Ok((None, number.as_f64())),
        Value::String(text) => Ok((None, claim_placeholder(text, claims)?)),
        Value::Array(items) => {
            let label = items.first().map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| item.to_string())
            });
            let second = items.get(1);
            let number = second.and_then(Value::as_f64).or(match second.and_then(Value::as_str) {
                Some(text) => claim_placeholder(text, claims)?,
                None => None,
            });
            Ok((label, number))
        }
        Value::Object(object) => {
            let label = ["x", "label", "name", "period"]
                .iter()
                .find_map(|key| object.get(*key))
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| item.to_string())
                });
            let number = ["y", "value"]
                .iter()
                .find_map(|key| object.get(*key))
                .and_then(|item| {
                    item.as_f64().or_else(|| {
                        item.as_str()
                            .and_then(|text| claim_placeholder(text, claims).ok().flatten())
                    })
                });
            Ok((label, number))
        }
        _ => Ok((None, None)),
    }
}

/// Normalize every accepted chart shape into `{labels, series:[{name,data,unit}]}`.
/// Structural gaps are presentation problems the caller may downgrade; a missing
/// metric or conflicting value remains a genuine data error.
fn normalize_chart_series(chart: &Value, claims: &[Value]) -> Result<Value> {
    let title = chart["title"].as_str().unwrap_or("图表").to_string();
    let mut unit = chart["unit"].as_str().unwrap_or("").to_string();
    let explicit_labels: Vec<String> = ["xAxis", "labels", "categories"]
        .iter()
        .find_map(|key| chart[*key].as_array())
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| item.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let mut labels = explicit_labels.clone();
    let mut series: Vec<(String, Vec<Option<f64>>, String)> = Vec::new();

    if let Some(metrics) = chart["metrics"].as_array() {
        let mut points = Vec::new();
        let mut series_unit = String::new();
        for metric in metrics {
            let selector = metric
                .as_str()
                .ok_or_else(|| anyhow!("DATA: 图表 {title} 的 metric 必须为字符串"))?;
            let claim = claim_for(selector, claims).map_err(|_| {
                anyhow!("DATA: 图表 {title} 的指标 {selector} 未绑定本模块已核验数据")
            })?;
            if series_unit.is_empty() {
                series_unit = claim["unit"].as_str().unwrap_or("").to_string();
            }
            if explicit_labels.is_empty() {
                labels.push(claim["period"].as_str().unwrap_or(selector).to_string());
            }
            points.push(display_value(claim, &series_unit)?);
        }
        series.push((title.clone(), points, series_unit));
    }

    let mut metric_points: Vec<Option<f64>> = Vec::new();
    let mut metric_unit = String::new();
    for item in chart["series"].as_array().into_iter().flatten() {
        let name = item["name"]
            .as_str()
            .or_else(|| item["label"].as_str())
            .unwrap_or(&title)
            .to_string();
        let mut series_unit = item["unit"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_default();
        if let Some(selector) = item["metric"].as_str() {
            let selector = chart_selector(item)?;
            let claim = claim_for(&selector, claims).map_err(|_| {
                anyhow!("DATA: 图表 {title} 的指标 {selector} 未绑定本模块已核验数据")
            })?;
            if metric_unit.is_empty() {
                // The chart's declared unit is the display target; converting a
                // ratio claim to percent must scale the number, not mislabel it.
                metric_unit = if unit.is_empty() {
                    claim["unit"].as_str().unwrap_or("").to_string()
                } else {
                    unit.clone()
                };
            }
            if explicit_labels.is_empty() {
                // A metric series item labels that single point with its own
                // name (e.g. a category); the claim period is not the axis label.
                labels.push(name.clone());
            }
            let value = display_value(claim, &metric_unit)?;
            metric_points.push(value);
            continue;
        }
        if let Some(data) = item["data"].as_array().or_else(|| item["points"].as_array()) {
            let mut points = Vec::new();
            for value in data {
                let (label, number) = parse_point(value, claims)?;
                if let Some(label) = label {
                    if explicit_labels.is_empty() && labels.len() < points.len() {
                        labels.push(label);
                    }
                }
                points.push(number);
            }
            series.push((name, points, series_unit));
        }
    }
    if !metric_points.is_empty() {
        // Metric items share one series named after the chart, matching the
        // original presentation contract.
        series.insert(0, (title.clone(), metric_points, metric_unit));
    }

    if series.is_empty() {
        if let Some(data) = chart["data"].as_array().or_else(|| chart["points"].as_array()) {
            let mut points = Vec::new();
            for value in data {
                let (label, number) = parse_point(value, claims)?;
                if let Some(label) = label {
                    if explicit_labels.is_empty() && labels.len() < points.len() {
                        labels.push(label);
                    }
                }
                points.push(number);
            }
            series.push((title.clone(), points, String::new()));
        }
    }

    if series.is_empty() {
        bail!("PRESENTATION: 图表 {title} 没有可渲染的数据结构");
    }
    let count = series.iter().map(|(_, points, _)| points.len()).max().unwrap_or(0);
    while labels.len() < count {
        labels.push((labels.len() + 1).to_string());
    }
    if unit.is_empty() {
        unit = series
            .iter()
            .map(|(_, _, u)| u.as_str())
            .find(|u| !u.is_empty())
            .unwrap_or("")
            .to_string();
    }
    let series_json: Vec<Value> = series
        .into_iter()
        .map(|(name, mut points, series_unit)| {
            while points.len() < count {
                points.push(None);
            }
            json!({
                "name": name,
                "data": points,
                "unit": if series_unit.is_empty() { unit.clone() } else { series_unit }
            })
        })
        .collect();
    let mut out = chart.clone();
    if let Some(object) = out.as_object_mut() {
        object.insert("labels".into(), json!(labels));
        object.insert("series".into(), json!(series_json));
        object.insert("unit".into(), json!(unit));
        for key in ["metrics", "data", "points", "xAxis", "categories"] {
            object.remove(key);
        }
    }
    Ok(out)
}
fn chart_markdown(chart: &Value, claims: &[Value]) -> Result<String> {
    let title = chart["title"].as_str().unwrap_or("图表");
    let caption = [
        "caption",
        "interpretation",
        "description",
        "note",
        "unitNote",
        "source",
    ]
    .iter()
    .filter_map(|key| chart[*key].as_str())
    .filter(|s| !s.trim().is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let kind = chart["kind"]
        .as_str()
        .or_else(|| chart["type"].as_str())
        .unwrap_or("bar");
    if kind == "flow" || chart["steps"].is_array() {
        // Reuse the safe SVG renderer for qualitative diagrams.
        let mut normalized = chart.clone();
        normalized["kind"] = json!("flow");
        normalized["title"] = json!(title);
        normalized["caption"] = json!(if caption.is_empty() { title } else { &caption });
        return crate::report::charts_markdown(&json!([normalized]), &[], &Default::default());
    }
    let kind = if kind == "column" { "bar" } else { kind };
    if !matches!(kind, "bar" | "line") {
        bail!("PRESENTATION: 图表 {title} 的类型 {kind} 尚不支持渲染");
    }
    // Accept every shape the model may send; genuine data errors keep the DATA
    // prefix so the caller can still block, while presentation gaps degrade.
    let normalized = normalize_chart_series(chart, claims)?;
    let chart = &normalized;
    let units: std::collections::BTreeSet<&str> = chart["series"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["unit"].as_str().filter(|unit| !unit.is_empty()))
        .collect();
    if units.len() > 1 {
        bail!("PRESENTATION: 图表 {title} 混用单位，改用逐项单位的数据表");
    }
    let mut labels: Vec<String> = chart["xAxis"]
        .as_array()
        .or_else(|| chart["labels"].as_array())
        .or_else(|| chart["categories"].as_array())
        .into_iter()
        .flatten()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.to_string())
        })
        .collect();
    let mut series: Vec<(String, Vec<Option<f64>>)> = Vec::new();
    let mut unit = chart["unit"].as_str().unwrap_or("").to_string();
    if let Some(metrics) = chart["metrics"].as_array() {
        let mut points = Vec::new();
        labels.clear();
        let mut first: Option<&Value> = None;
        for metric in metrics {
            let selector = metric
                .as_str()
                .ok_or_else(|| anyhow!("图表 metric 必须为字符串"))?;
            let claim = claim_for(selector, claims)?;
            if let Some(previous) = first {
                if previous["entity"] != claim["entity"]
                    || canonical_unit(previous["unit"].as_str().unwrap_or(""))
                        != canonical_unit(claim["unit"].as_str().unwrap_or(""))
                    || canonical_scope(previous["scope"].as_str().unwrap_or(""))
                        != canonical_scope(claim["scope"].as_str().unwrap_or(""))
                {
                    bail!("趋势图 {title} 混用单位、主体或口径");
                }
            } else {
                first = Some(claim);
            }
            if unit.is_empty() {
                unit = claim["unit"].as_str().unwrap_or("").to_string();
            }
            labels.push(claim["period"].as_str().unwrap_or(selector).to_string());
            points.push(display_value(claim, &unit)?);
        }
        series.push((title.to_string(), points));
    } else {
        for item in chart["series"].as_array().into_iter().flatten() {
            let name = item["name"]
                .as_str()
                .or_else(|| item["label"].as_str())
                .unwrap_or(title)
                .to_string();
            if item["metric"].is_string() {
                let selector = chart_selector(item)?;
                let claim = claim_for(&selector, claims)?;
                let claim_unit = claim["unit"].as_str().unwrap_or("");
                if unit.is_empty() {
                    unit = claim_unit.to_string();
                }
                let value = display_value(claim, &unit)?;
                labels.push(name);
                if series.is_empty() {
                    series.push((title.to_string(), Vec::new()));
                }
                series[0].1.push(value);
            } else if let Some(data) = item["data"].as_array() {
                if let Some(item_unit) = item["unit"].as_str() {
                    if !unit.is_empty() && canonical_unit(&unit) != canonical_unit(item_unit) {
                        bail!("PRESENTATION: 图表 {title} 的数据系列使用不同单位，改用逐项单位的数据表");
                    }
                    unit = item_unit.to_string();
                }
                series.push((
                    name,
                    data.iter()
                        .map(|v| v.as_f64().or_else(|| v["value"].as_f64()))
                        .collect(),
                ));
            }
        }
    }
    let count = series.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
    if count == 0
        || !series
            .iter()
            .flat_map(|(_, v)| v)
            .flatten()
            .any(|v| v.is_finite())
    {
        bail!("图表 {title} 缺少可渲染数据，不能仅发布占位说明");
    }
    if labels.is_empty() {
        labels = (1..=count).map(|i| i.to_string()).collect();
    }
    if labels.len() != count || series.iter().any(|(_, v)| v.len() != count) {
        bail!("图表 {title} 标签与数据长度不一致");
    }
    if count > 36 || series.len() > 12 {
        bail!("图表 {title} 数据过多，请拆分图表");
    }
    let numbers: Vec<f64> = series
        .iter()
        .flat_map(|(_, v)| v)
        .flatten()
        .copied()
        .collect();
    if numbers.iter().any(|v| !v.is_finite()) {
        bail!("图表 {title} 含非有限数值");
    }
    let min = numbers.iter().copied().fold(0.0, f64::min);
    let max = numbers.iter().copied().fold(0.0, f64::max);
    let span = (max - min).max(0.001);
    let y = |v: f64| 50.0 + (max - v) / span * 220.0;
    let width = 620.0 / count as f64;
    let label_chars = ((width / 12.0) as usize).max(4);
    let label_lines: Vec<Vec<String>> = labels
        .iter()
        .map(|label| {
            label
                .chars()
                .collect::<Vec<_>>()
                .chunks(label_chars)
                .map(|part| part.iter().collect())
                .collect()
        })
        .collect();
    let legend_y = 320 + label_lines.iter().map(Vec::len).max().unwrap_or(1) * 16;
    let height = legend_y + series.len().div_ceil(3) * 24 + 16;
    let colors = ["#286b53", "#416b9b", "#b37533", "#87578b"];
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 760 {height}\"><text x=\"20\" y=\"22\" font-size=\"13\" fill=\"#53645c\">单位：{}</text>", xml(if unit.is_empty() { "按原图定义；详见表格" } else { &unit }));
    for tick in 0..=4 {
        let value = min + span * tick as f64 / 4.0;
        let py = y(value);
        svg.push_str(&format!("<line x1=\"100\" y1=\"{py}\" x2=\"730\" y2=\"{py}\" stroke=\"#e3e8e5\"/><text x=\"95\" y=\"{}\" text-anchor=\"end\" font-size=\"11\" fill=\"#53645c\">{:.3}</text>",py+4.0,value));
    }
    let mut table = String::from("| 类别 | 系列 | 值 | 单位 |\n| --- | --- | ---: | --- |\n");
    for (s, (name, points)) in series.iter().enumerate() {
        let color = colors[s % colors.len()];
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" font-size=\"12\" fill=\"{color}\">{}</text>",
            100 + (s % 3) * 210,
            legend_y + (s / 3) * 24,
            xml(name)
        ));
        let mut previous = None;
        for (i, value) in points.iter().enumerate() {
            let display = value
                .map(|v| format!("{v:.6}"))
                .unwrap_or_else(|| "—".into());
            table.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                cell(&labels[i]),
                cell(name),
                display,
                cell(&unit)
            ));
            let Some(value) = value else {
                previous = None;
                continue;
            };
            let x = 105.0 + width * (i as f64 + 0.5);
            let py = y(*value);
            if kind == "line" {
                if let Some((px, prev_y)) = previous {
                    svg.push_str(&format!("<line x1=\"{px}\" y1=\"{prev_y}\" x2=\"{x}\" y2=\"{py}\" stroke=\"{color}\" stroke-width=\"2\"/>"));
                }
                svg.push_str(&format!(
                    "<circle cx=\"{x}\" cy=\"{py}\" r=\"4\" fill=\"{color}\"/>"
                ));
                previous = Some((x, py));
            } else {
                let bar_width = width * 0.75 / series.len() as f64;
                svg.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{color}\"/>",
                    x - width * 0.375 + s as f64 * bar_width,
                    py.min(y(0.0)),
                    bar_width * 0.9,
                    (py - y(0.0)).abs().max(0.5)
                ));
            }
        }
    }
    for (i, lines) in label_lines.iter().enumerate() {
        for (line, text) in lines.iter().enumerate() {
            svg.push_str(&format!("<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" font-size=\"12\" fill=\"#203d32\">{}</text>",105.0+width*(i as f64+0.5),305+line*16,xml(text)));
        }
    }
    svg.push_str("</svg>");
    let uri = format!("data:image/svg+xml,{}", urlencoding::encode(&svg));
    debug_assert!(crate::report::safe_chart_uri(&uri));
    Ok(format!(
        "\n\n**图：{}**\n\n![{}]({uri})\n\n{caption}\n\n{table}\n",
        cell(title),
        cell(title).replace(['[', ']'], "")
    ))
}

/// Extend only missing selector components; never append a second period.
fn chart_selector(item: &Value) -> Result<String> {
    let metric = item["metric"]
        .as_str()
        .ok_or_else(|| anyhow!("图表缺少指标引用"))?;
    let (head, finding) = metric
        .rsplit_once('!')
        .map(|(a, b)| (a, Some(b)))
        .unwrap_or((metric, None));
    let (head, scope) = head
        .rsplit_once('#')
        .map(|(a, b)| (a, Some(b)))
        .unwrap_or((head, None));
    let (metric, period) = head
        .rsplit_once('@')
        .map(|(a, b)| (a, Some(b)))
        .unwrap_or((head, None));
    let mut out = metric.to_string();
    for (separator, embedded, field) in [
        ('@', period, "period"),
        ('#', scope, "scope"),
        ('!', finding, "findingId"),
    ] {
        let explicit = item[field].as_str().filter(|s| !s.is_empty());
        if embedded.zip(explicit).is_some_and(|(a, b)| a != b) {
            bail!(
                "图表引用的 {field} 与完整指标引用不一致：{}",
                item["metric"]
            );
        }
        if let Some(value) = embedded.or(explicit) {
            out.push(separator);
            out.push_str(value);
        }
    }
    Ok(out)
}

/// A chart is optional presentation, its data is not. Preserve every selected
/// claim with its own scope and unit rather than guessing a scenario or value.
fn chart_data_table(chart: &Value, claims: &[Value]) -> Result<String> {
    let title = chart["title"].as_str().unwrap_or("图表数据");
    if let Some(steps) = chart["steps"].as_array() {
        let steps: Vec<_> = steps
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if steps.is_empty() {
            bail!("图示 {title} 缺少有效步骤");
        }
        let caption = ["caption", "interpretation", "description", "note", "source"]
            .iter()
            .filter_map(|key| chart[*key].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        return Ok(format!(
            "\n\n### {}\n\n{}\n\n{}\n",
            cell(title),
            caption,
            steps
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{}. {}", i + 1, s))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    let mut rows = Vec::new();
    let mut selectors = Vec::new();
    for metric in chart["metrics"].as_array().into_iter().flatten() {
        selectors.push((
            title.to_string(),
            metric
                .as_str()
                .ok_or_else(|| anyhow!("图表指标引用应为字符串"))?
                .to_string(),
        ));
    }
    for series in chart["series"].as_array().into_iter().flatten() {
        let label = series["label"]
            .as_str()
            .or_else(|| series["name"].as_str())
            .unwrap_or(title);
        if series["metric"].is_string() {
            selectors.push((label.to_string(), chart_selector(series)?));
        } else {
            let labels = chart["xAxis"]
                .as_array()
                .or_else(|| chart["labels"].as_array())
                .or_else(|| chart["categories"].as_array());
            for (index, value) in series["data"]
                .as_array()
                .or_else(|| series["points"].as_array())
                .into_iter()
                .flatten()
                .enumerate()
            {
                let (point_label, number) = parse_point(value, claims)?;
                let point = point_label
                    .or_else(|| {
                        labels
                            .and_then(|ls| ls.get(index))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| format!("第 {} 项", index + 1));
                rows.push(format!(
                    "| {} | {} | — | — | {} | {} |",
                    cell(label),
                    cell(&point),
                    number.map(|n| n.to_string()).unwrap_or_else(|| "—".into()),
                    cell(
                        series["unit"]
                            .as_str()
                            .or_else(|| chart["unit"].as_str())
                            .unwrap_or("—")
                    )
                ));
            }
        }
    }
    if selectors.is_empty() && rows.is_empty() {
        if let Some(data) = chart["data"].as_array().or_else(|| chart["points"].as_array()) {
            for (index, value) in data.iter().enumerate() {
                let (point_label, number) = parse_point(value, claims)?;
                rows.push(format!(
                    "| {} | {} | — | — | {} | {} |",
                    cell(title),
                    cell(&point_label.unwrap_or_else(|| format!("第 {} 项", index + 1))),
                    number.map(|n| n.to_string()).unwrap_or_else(|| "—".into()),
                    cell(chart["unit"].as_str().unwrap_or("—"))
                ));
            }
        }
    }
    for (label, selector) in selectors {
        let selected: Vec<_> = claims
            .iter()
            .filter(|c| crate::report::claim_matches(&selector, c))
            .collect();
        if selected.is_empty() {
            bail!("DATA: 图表 {title} 的指标 {selector} 未绑定本模块已核验数据");
        }
        // Different scenarios can be listed separately. Conflicting values for
        // the exact same scenario remain a business error, not a styling issue.
        for claim in &selected {
            let same: Vec<Value> = selected
                .iter()
                .filter(|c| {
                    c["entity"] == claim["entity"]
                        && c["scope"] == claim["scope"]
                        && c["period"] == claim["period"]
                })
                .map(|c| (*c).clone())
                .collect();
            crate::report::resolve_claim(&selector, &same)?;
        }
        let mut seen = std::collections::BTreeSet::new();
        for claim in selected {
            let value = claim["value"]
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or_else(|| anyhow!("DATA: 图表 {title} 的指标 {selector} 缺少有效数值"))?;
            let row = format!(
                "| {} | {} | {} | {} | {} | {} |",
                cell(&label),
                cell(claim["period"].as_str().unwrap_or("—")),
                cell(claim["entity"].as_str().unwrap_or("—")),
                cell(claim["scope"].as_str().unwrap_or("—")),
                value,
                cell(claim["unit"].as_str().unwrap_or("—"))
            );
            if seen.insert(row.clone()) {
                rows.push(row);
            }
        }
    }
    if rows.is_empty() {
        bail!("PRESENTATION: 图表 {title} 缺少可交付的数据");
    }
    let caption = [
        "caption",
        "interpretation",
        "description",
        "note",
        "unitNote",
        "source",
    ]
    .iter()
    .filter_map(|key| chart[*key].as_str())
    .collect::<Vec<_>>()
    .join("\n\n");
    Ok(format!("\n\n### {}\n\n{}\n\n图示以数据表呈现，各项单位和适用口径见表。\n\n| 项目 | 期间／分类 | 主体 | 口径／情景 | 数值 | 单位 |\n| --- | --- | --- | --- | ---: | --- |\n{}\n",cell(title),caption,rows.join("\n")))
}

/// Readable non-blocking placeholder when a chart cannot be drawn or tabulated.
fn chart_notice(chart: &Value, reason: &str) -> String {
    let title = chart["title"].as_str().unwrap_or("图示");
    let caption = [
        "caption",
        "interpretation",
        "description",
        "note",
        "unitNote",
        "source",
    ]
    .iter()
    .filter_map(|key| chart[*key].as_str())
    .filter(|value| !value.trim().is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let reason = reason.trim_start_matches("PRESENTATION:").trim();
    format!(
        "\n\n### {}\n\n{}\n\n> 本图未以图形呈现（{}）；相关数据请以正文表格与文字说明为准。\n",
        cell(title),
        caption,
        cell(reason)
    )
}

pub fn render_module(content: &Value, claims: &[Value]) -> Result<(String, Vec<Value>)> {
    let mut without_charts = content.clone();
    without_charts["charts"] = json!([]);
    let mut out = super::module_markdown(&without_charts);
    let mut notices = Vec::new();
    let mut errors = Vec::new();
    for (index, chart) in content["charts"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        match chart_markdown(chart, claims) {
            Ok(markdown) => out.push_str(&markdown),
            Err(error) => match chart_data_table(chart, claims) {
                Ok(table) => {
                    out.push_str(&table);
                    notices.push(json!({"chartIndex":index,"title":chart["title"],"action":"data_table","reason":error.to_string(),"blocking":false}));
                }
                Err(data_error) => {
                    let message = data_error.to_string();
                    if message.starts_with("PRESENTATION:") {
                        // Display shape is not a data defect: keep a readable
                        // notice instead of rejecting the whole submission.
                        out.push_str(&chart_notice(chart, &message));
                        notices.push(json!({"chartIndex":index,"title":chart["title"],"action":"notice","reason":message,"blocking":false}));
                    } else {
                        errors.push(format!(
                            "图表 {}（{}）：{}",
                            index + 1,
                            chart["title"].as_str().unwrap_or("未命名"),
                            message
                        ));
                    }
                }
            },
        }
    }
    if !errors.is_empty() {
        bail!("REPORT_DATA_INVALID：{}", errors.join("；"));
    }
    Ok((out, notices))
}

pub fn rendered_module_markdown(content: &Value, claims: &[Value]) -> Result<String> {
    Ok(render_module(content, claims)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_repairs_preserve_scenarios_and_do_not_mask_conflicts() {
        let a = json!({"metric":"impact","period":"2025","scope":"售价-5%","entity":"企业","unit":"cny","value":-5,"_reportFindingId":"f1"});
        let b = json!({"metric":"impact","period":"2025","scope":"售价-10%","entity":"企业","unit":"cny","value":-10,"_reportFindingId":"f2"});
        let claims = vec![a.clone(), b.clone()];
        let chart = json!({"type":"column","title":"情景","series":[
            {"metric":"impact@2025#售价-5%!f1","period":"2025","label":"小幅下降"},
            {"metric":"impact","period":"2025","scope":"售价-10%","findingId":"f2","label":"大幅下降"}]});
        let (md, notices) = render_module(&json!({"charts":[chart]}), &claims).unwrap();
        assert!(md.contains("data:image/svg+xml,"));
        assert!(notices.is_empty());
        // A generic selector may refer to several independent scenarios. The
        // fallback explicitly lists each scope, never silently picks one.
        let content = json!({"body":"完整正文保留", "charts":[{"type":"pie","title":"情景","unit":"亿元","caption":"单变量独立情景，不相加","series":[{"metric":"impact","period":"2025"}]}]});
        let (md, notices) = render_module(&content, &claims).unwrap();
        for text in [
            "完整正文保留",
            "单变量独立情景，不相加",
            "售价-5%",
            "售价-10%",
            "-5",
            "-10",
            "cny",
        ] {
            assert!(md.contains(text), "{text}");
        }
        assert_eq!(notices.len(), 1);
        let mut conflicting = a.clone();
        conflicting["value"] = json!(-6);
        assert!(render_module(&content, &[a.clone(), conflicting]).is_err());
        assert!(render_module(&content, &[]).is_err());
        let content = json!({"charts":[{"title":"第一处缺口","series":[{"metric":"absent"}]},{"title":"第二处缺口","series":[{"metric":"also_absent"}]}]});
        let error = render_module(&content, &claims).unwrap_err().to_string();
        assert!(error.contains("第一处缺口") && error.contains("第二处缺口"));
    }

    #[test]
    fn display_unit_conversion_scales_numbers_and_preserves_frozen_claims() {
        let claims = vec![json!({"metric":"margin","unit":"ratio","value":0.027})];
        let content = json!({"charts":[{"type":"column","title":"毛利率（%）","unit":"percent","series":[{"label":"毛利率","metric":"margin"}]}]});
        let (md, notices) = render_module(&content, &claims).unwrap();
        assert!(md.contains("2.700000 | percent"));
        assert_eq!(claims[0]["value"], 0.027);
        assert!(notices.is_empty());
    }

    #[test]
    fn oversized_and_misaligned_charts_fall_back_without_losing_points() {
        let data: Vec<_> = (0..40).collect();
        let content = json!({"charts":[{"type":"bar","title":"趋势","labels":["起始"],"series":[{"name":"观测","data":data}]}]});
        let (md, notices) = render_module(&content, &[]).unwrap();
        assert_eq!(notices.len(), 1);
        assert!(md.contains("第 40 项") && md.contains("39"));
    }

    #[test]
    fn structured_body_and_table_notes_survive_review_and_assembly() {
        let c = json!({"body":[{"heading":"行业定位","paragraphs":["正文不能丢失","比率为999倍"]}],"tables":[{"columns":["值"],"rows":[[1]],"note":"仅为代理口径"}]});
        let markdown = rendered_module_markdown(&c, &[]).unwrap();
        assert!(markdown.contains("### 行业定位\n\n正文不能丢失"));
        assert!(markdown.contains("仅为代理口径"));
        assert!(super::super::conflicting_numbers(&c, &[], &[])
            .iter()
            .any(|v| v.contains("999")));
    }
    #[test]
    fn charts_resolve_local_claims_keep_categories_and_missing_values() {
        let claims =
            vec![json!({"metric":"growth","period":"2025","unit":"percent","value":14.05})];
        let c = json!({"charts":[{"type":"bar","title":"结构","series":[{"label":"全国","metric":"growth","period":"2025"}]}]});
        let md = rendered_module_markdown(&c, &claims).unwrap();
        assert!(md.contains("data:image/svg+xml,"));
        assert!(md.contains("| 全国 | 结构 | 14.050000 | percent |"));
        assert!(rendered_module_markdown(&c, &[]).is_err());
        let c = json!({"charts":[{"type":"line","title":"趋势<script>","xAxis":["2023","2024","2025"],"series":[{"name":"指标","data":[1,null,-2]}]}]});
        let md = rendered_module_markdown(&c, &[]).unwrap();
        assert!(md.contains("| 2024 | 指标 | — |"));
        let uri = md
            .split("](data:image/svg+xml,")
            .nth(1)
            .unwrap()
            .split(')')
            .next()
            .unwrap();
        let svg = urlencoding::decode(uri).unwrap();
        assert!(!svg.contains("<script>"));
        assert!(
            !svg.contains("stroke-width=\"2\""),
            "missing point must break the line"
        );
    }

    #[test]
    #[ignore = "requires exported frozen runtime candidates in AF_RENDER_CASES"]
    fn render_exported_runtime_candidates() {
        let input = std::env::var("AF_RENDER_CASES").expect("AF_RENDER_CASES required");
        let samples: Value =
            serde_json::from_str(&std::fs::read_to_string(input).unwrap()).unwrap();
        for sample in samples.as_array().unwrap() {
            let claims: Vec<Value> = sample["candidate"]["findings"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|f| f["claims"].as_array().unwrap().clone())
                .collect();
            let text = rendered_module_markdown(&sample["candidate"]["content"], &claims).unwrap();
            let expected = sample["candidate"]["content"]["charts"]
                .as_array()
                .map_or(0, Vec::len);
            assert_eq!(text.matches("](data:image/svg+xml,").count(), expected);
            std::fs::write(sample["output"].as_str().unwrap(), text).unwrap();
        }
    }
}
