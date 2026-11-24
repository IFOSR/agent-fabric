//! Present choices from the draft itself. Originals stay in the revision; the
//! accepted scenario interpretation is frozen into the task's effective text.
use super::schema::{EditableScenario, EffectiveScenario};
use crate::domain::build::BuildIssue;
use serde::Serialize;

#[derive(Serialize, Clone)]
pub struct OptionText {
    pub key: String,
    pub title: String,
    pub content: String,
    pub source: String,
}

pub fn options(e: &EditableScenario, issue: &BuildIssue) -> Vec<OptionText> {
    let mut options = Vec::new();
    // The Excel extract has several unrelated tables. Read only its admission
    // bands, by column title, and keep the source's literal interval endpoints.
    if issue.asset_refs.iter().any(|s| s == "K-ADM-02")
        && issue.asset_refs.iter().any(|s| s == "K-PV-REF-ADMISSION")
    {
        for (id, key, label, grade, range) in [
            (
                "K-PV-REF-ADMISSION",
                "excel",
                "Excel 原件 · 综合评分区间",
                "等级",
                "区间",
            ),
            (
                "K-ADM-02",
                "reference",
                "参考实现 · 准入分级判定",
                "分级",
                "综合得分",
            ),
        ] {
            let Some(k) = e.knowledge.iter().find(|k| k.id == id) else {
                continue;
            };
            let mut cols = None;
            let mut bands = Vec::new();
            for line in k.text.lines() {
                if !line.trim().starts_with('|') {
                    if cols.is_some() {
                        break;
                    }
                    continue;
                }
                let cells: Vec<_> = line
                    .trim()
                    .trim_matches('|')
                    .split('|')
                    .map(str::trim)
                    .collect();
                if let (Some(g), Some(r)) = (
                    cells.iter().position(|c| *c == grade),
                    cells.iter().position(|c| *c == range),
                ) {
                    cols = Some((g, r));
                    continue;
                }
                if let Some((g, r)) = cols {
                    if let (Some(name), Some(band)) = (cells.get(g), cells.get(r)) {
                        if !name.is_empty() && band.chars().any(|c| c.is_ascii_digit()) {
                            bands.push(format!("- {band}：{name}"));
                        }
                    }
                }
            }
            if !bands.is_empty() {
                options.push(OptionText {
                    key: key.into(),
                    title: label.into(),
                    content: bands.join("\n"),
                    source: k.source_ref.clone(),
                });
            }
        }
        return options;
    }
    // A two-source knowledge conflict can offer both actual texts without
    // interpreting their prose or inventing a threshold.
    if issue.asset_refs.len() == 2 {
        for id in &issue.asset_refs {
            if let Some(k) = e
                .knowledge
                .iter()
                .find(|k| &k.id == id && !k.text.trim().is_empty())
            {
                options.push(OptionText {
                    key: format!("source:{}", k.id),
                    title: k.title.clone(),
                    content: k.text.clone(),
                    source: k.source_ref.clone(),
                });
            }
        }
        if options.len() == 2 {
            return options;
        }
        options.clear();
    }
    if !issue.resolution.trim().is_empty() {
        options.push(OptionText {
            key: "recorded".into(),
            title: "采用已记录的处理办法".into(),
            content: issue.resolution.clone(),
            source: "场景构建记录".into(),
        });
    }
    options
}

pub fn apply_to_effective(e: &EditableScenario, out: &mut EffectiveScenario) {
    let Some(report) = &e.build_report else {
        return;
    };
    let mut all = vec![];
    let mut by_asset = std::collections::BTreeMap::<String, Vec<String>>::new();
    for issue in &report.plan.issues {
        let Some(r) = e.domain_issue_reviews.get(&issue.id) else {
            continue;
        };
        if r.choice.is_none() || r.digest != super::review::review_digest(e, issue) {
            continue;
        }
        let block = format!("**{}**\n\n{}", issue.message, r.note);
        all.push(block.clone());
        for id in &issue.asset_refs {
            by_asset.entry(id.clone()).or_default().push(block.clone());
        }
    }
    if all.is_empty() {
        return;
    }
    fn overlay(blocks: &[String], original: &str) -> String {
        format!("## 本场景采用的口径\n\n{}\n\n以上口径用于解释下列资料中的对应分歧，不改变原件的来源等级、审批权限或其他条件。\n\n---\n\n{}", blocks.join("\n\n"), original)
    }
    out.delivery.instructions = overlay(&all, &out.delivery.instructions);
    for k in &mut out.knowledge {
        if let Some(blocks) = by_asset.get(&k.id) {
            k.text = overlay(blocks, &k.text);
        }
    }
}

pub struct ThresholdGroup {
    pub id: String,
    pub title: String,
    pub rule_ids: Vec<String>,
    pub options: Vec<OptionText>,
}

pub fn thresholds(e: &EditableScenario) -> Vec<ThresholdGroup> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<&crate::domain::RuleDef>>::new();
    for r in e
        .rules
        .iter()
        .filter(|r| r.check == "threshold" && !r.business_meaning.trim().is_empty())
    {
        grouped
            .entry(
                serde_json::json!([r.business_meaning, r.metric, r.unit, r.category, r.affects])
                    .to_string(),
            )
            .or_default()
            .push(r);
    }
    grouped
        .into_values()
        .filter_map(|mut group| {
            group.sort_by_key(|r| &r.id);
            let first = group[0];
            if group
                .iter()
                .all(|r| r.op == first.op && r.value == first.value)
            {
                return None;
            }
            let ids: Vec<_> = group.iter().map(|r| r.id.clone()).collect();
            let options = group
                .iter()
                .map(|r| OptionText {
                    key: r.id.clone(),
                    title: r.business_meaning.clone(),
                    content: format!("{} {} {}", r.op, r.value, r.unit),
                    source: r.source_ref.clone(),
                })
                .collect();
            Some(ThresholdGroup {
                id: format!(
                    "threshold:{}",
                    super::digest_text(&serde_json::json!(ids).to_string())
                ),
                title: format!("「{}」应采用哪个阈值？", first.business_meaning),
                rule_ids: ids,
                options,
            })
        })
        .collect()
}

pub fn threshold_value(
    e: &EditableScenario,
    group: &ThresholdGroup,
    key: &str,
    text: &str,
) -> Option<(String, f64)> {
    if key != "custom" {
        return e
            .rules
            .iter()
            .find(|r| r.id == key && group.rule_ids.contains(&r.id))
            .map(|r| (r.op.clone(), r.value));
    }
    let text = text.trim().replace('≥', ">=").replace('≤', "<=");
    for op in [">=", "<=", "==", "!=", ">", "<"] {
        if let Some(n) = text.strip_prefix(op) {
            let value = n.trim().parse::<f64>().ok()?;
            return value.is_finite().then(|| (op.to_string(), value));
        }
    }
    None
}
