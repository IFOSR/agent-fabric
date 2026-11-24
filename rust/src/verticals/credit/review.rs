use crate::domain::build::BuildIssue;
use crate::scenario::decisions::OptionText;
use crate::scenario::schema::EditableScenario;
pub fn options(e: &EditableScenario, issue: &BuildIssue) -> Option<Vec<OptionText>> {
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
        return Some(options);
    }
    None
}
