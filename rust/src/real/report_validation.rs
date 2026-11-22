//! Candidate identity and durable diagnostics reuse drafts and the audit log.
//! There is no second report queue or mutable contract store.
use super::*;
use crate::report::ValidationFailure;

/// Publication consumes its drafts. Remaining drafts in the current requirement
/// are durable unfinished work, even when every node in the old plan is DONE.
pub(super) fn has_drafts(conn: &rusqlite::Connection, task_id: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM report_section_drafts d JOIN tasks t ON t.id=d.task_id
         WHERE t.id=? AND d.requirement_version=t.requirement_version)",
        params![task_id],
        |row| row.get(0),
    )
}

/// Reconcile the review boundary in the same transaction as draft persistence.
/// Also used at startup for revisions saved by older servers. An untouched
/// published report never reopens merely because a plan node remains open.
pub(super) fn activate_revision(conn: &rusqlite::Connection, task_id: &str) -> Result<bool> {
    if !has_drafts(conn, task_id)? {
        return Ok(false);
    }
    Ok(conn.execute(
        "UPDATE tasks SET status='ACTIVE',updated_at=? WHERE id=? AND status='REVIEWING'",
        params![now(), task_id],
    )? > 0)
}

pub(super) fn failure(issues: Vec<Value>) -> anyhow::Error {
    ValidationFailure(json!({"validationVersion":1,"canPublish":false,"issues":issues})).into()
}

pub(super) fn issue(code: &str, section: &Value, message: impl ToString) -> Value {
    json!({"code":code,"section":section["key"],"message":message.to_string(),
        "blocks":["claim","dependent_decisions"],"repairAction":"仅修复本项所指输入、证据或绑定，保留其他草稿"})
}

/// Diagnostics live in the audit log in full. Tool replies are pages of that
/// immutable record, never clipped JSON and never a new validation attempt.
fn diagnostics_page(details: &Value, seq: i64, args: &Value) -> Result<Value> {
    let all = details["issues"].as_array().cloned().unwrap_or_default();
    let mut out = details.clone();
    out.as_object_mut()
        .ok_or_else(|| anyhow!("invalid diagnostics"))?
        .remove("issues");
    out["diagnosticsSeq"] = json!(seq);
    out["issueCount"] = json!(all.len());
    if let Some(index) = args["issueIndex"].as_u64() {
        let item = all
            .get(index as usize)
            .ok_or_else(|| anyhow!("未知诊断 issueIndex {}", index))?;
        let text = item.to_string();
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = (args["limit"].as_u64().unwrap_or(6000) as usize).clamp(1, 12000);
        let total = text.chars().count();
        let content: String = text.chars().skip(offset).take(limit).collect();
        let next = offset.saturating_add(content.chars().count());
        out["issueIndex"] = json!(index);
        out["content"] = json!(content);
        out["totalChars"] = json!(total);
        out["offset"] = json!(offset);
        out["nextOffset"] = if next < total {
            json!(next)
        } else {
            Value::Null
        };
        out["readDiagnostics"] = if next < total {
            json!({"section":"report_validation","diagnosticsSeq":seq,
                "issueIndex":index,"offset":next,"limit":limit})
        } else {
            Value::Null
        };
        return Ok(out);
    }
    let section = args["reportSection"].as_str();
    let items: Vec<_> = all
        .iter()
        .enumerate()
        .filter(|(_, i)| section.is_none_or(|s| i["section"] == s))
        .collect();
    let mut summary =
        std::collections::BTreeMap::<String, std::collections::BTreeMap<String, usize>>::new();
    for item in &all {
        *summary
            .entry(item["section"].as_str().unwrap_or("report").into())
            .or_default()
            .entry(item["code"].as_str().unwrap_or("UNKNOWN").into())
            .or_default() += 1;
    }
    out["issueSummary"] = json!(summary);
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let limit = (args["limit"].as_u64().unwrap_or(30) as usize).clamp(1, 30);
    let mut page = Vec::new();
    let mut used = 0;
    for (index, issue) in items.iter().skip(offset).take(limit) {
        let mut item = (*issue).clone();
        item["issueIndex"] = json!(index);
        let chars = item.to_string().chars().count();
        if chars > 10000 {
            item = json!({"issueIndex":index,"code":issue["code"],"section":issue["section"],
                "detailPaged":true,"detailChars":chars,"read":{"section":"report_validation",
                "diagnosticsSeq":seq,"issueIndex":index,"offset":0,"limit":6000}});
        }
        let chars = item.to_string().chars().count();
        if !page.is_empty() && used + chars > 12000 {
            break;
        }
        used += chars;
        page.push(item);
    }
    let next = offset.saturating_add(page.len());
    out["issuesPage"] = json!({"reportSection":section,"offset":offset,"returned":page.len(),
        "total":items.len(),"nextOffset":if next<items.len(){Some(next)}else{None}});
    out["issues"] = json!(page);
    out["readDiagnostics"] = if next < items.len() {
        let mut read = json!({"section":"report_validation","diagnosticsSeq":seq,
            "offset":next,"limit":limit});
        if let Some(section) = section {
            read["reportSection"] = json!(section);
        }
        read
    } else {
        Value::Null
    };
    out["diagnosticsHint"] = json!("全部诊断已完整持久化。按 issueSummary 分章节局部修复；续读直接使用 readDiagnostics（保留筛选及准确偏移），为 null 表示已读完，不要按请求 limit 推算下一页或为翻页重复预检。detailPaged 项用 issueIndex 按字符分页。修改后需重新预检，旧快照不表示当前验收结果。");
    Ok(out)
}

pub(super) fn read_diagnostics(state: &AppState, task_id: &str, args: &Value) -> Result<Value> {
    let seq = args["diagnosticsSeq"].as_i64();
    if args.get("diagnosticsSeq").is_some() && !seq.is_some_and(|s| s > 0) {
        bail!("diagnosticsSeq 必须是正整数审计序号");
    }
    let row = state.db.read(|c| get_json(c,
        "SELECT seq,payload FROM audit_events WHERE task_id=? AND type IN ('report.validation','report.chapter_validation') AND (? IS NULL OR seq=?) ORDER BY seq DESC LIMIT 1",
        params![task_id,seq,seq]))?.ok_or_else(|| anyhow!("本任务没有对应的报告诊断快照"))?;
    let details: Value = serde_json::from_str(row["payload"].as_str().unwrap_or("{}"))?;
    diagnostics_page(&details, row["seq"].as_i64().unwrap(), args)
}

/// Both chapter validation and final preflight expose the same actionable
/// obligation diagnostics. Do not collapse dozens of independent failures into
/// one opaque message that hides partial progress from the repair controller.
pub(super) fn obligation_issues(assurance: &Value) -> Vec<Value> {
    let mut out: Vec<_> = assurance["rows"].as_array().into_iter().flatten()
        .filter(|r| r["issues"].as_array().is_some_and(|a| !a.is_empty()))
        .map(|r| {
            let coverage_missing = r["reportCoverage"] == "incomplete"
                && assurance["decision"]["status"] == "declined";
            let mut item = issue(if coverage_missing { "REPORT_METRIC_COVERAGE_MISSING" } else { "OBLIGATION_INCOMPLETE" },
                &json!({"key":r["section"]}), format!("{}：{}",r["title"].as_str().unwrap_or(""),r["issues"]));
            for (target, source) in [("obligationId","id"),("metrics","metrics"),("requiredPeriods","requiredPeriodLabels"),
                ("knowledgeRefs","knowledgeRefs"),("missingKnowledgeRefs","missingKnowledgeRefs"),("invalidFindingIds","invalidFindingIds"),
                ("calculationsReady","calculationsReady"),("methodApplicability","methodApplicability"),("omittedClaims","omittedClaims")] {
                item[target] = r[source].clone();
            }
            item["repairAction"] = json!("按 obligationId 修复本项评估、知识或证据绑定；用 stage=true 逐项补交，无需重写本章正文");
            item
        }).collect();
    if out.is_empty() {
        out.push(issue(
            "OBLIGATIONS_INCOMPLETE",
            &Value::Null,
            format!("领域履约未完成：{}", assurance["errors"]),
        ));
    }
    out
}

/// Suggest only persisted, confirmed task claims. Suggestions never choose a
/// value, expand chapter bindings, or repair an invented metric implicitly.
pub(super) fn binding_issue(
    section: &Value,
    selector: &str,
    selected: &[Value],
    available: &[Value],
    error: impl ToString,
) -> Value {
    let mut item = issue("CLAIM_BINDING_INVALID", section, error);
    item["selector"] = json!(selector);
    let metric = selector.split(['@', '#', '!']).next().unwrap_or(selector);
    let mut matching: Vec<_> = available.iter().filter(|c| c["metric"] == metric).collect();
    // An older year/segment must not disappear behind eight newer claims.
    // Exact matches lead; alternatives retain their original dimensions and
    // still require an explicit choice. Never relax the resolver itself.
    let without_finding = selector.rsplit_once('!').map_or(selector, |(s, _)| s);
    let without_scope = without_finding
        .rsplit_once('#')
        .map_or(without_finding, |(s, _)| s);
    matching.sort_by_key(|c| {
        (
            !crate::report::claim_matches(selector, c),
            !crate::report::claim_matches(without_finding, c),
            !crate::report::claim_matches(without_scope, c),
        )
    });
    let bound_matches = selected
        .iter()
        .filter(|c| crate::report::claim_matches(selector, c))
        .count();
    item["bindingStatus"] = json!(if bound_matches > 0 {
        "ambiguous"
    } else if available
        .iter()
        .any(|c| crate::report::claim_matches(selector, c))
    {
        "unbound"
    } else {
        "unknown_selector"
    });
    item["candidateCount"] = json!(matching.len());
    item["exactCandidateCount"] = json!(matching
        .iter()
        .filter(|c| crate::report::claim_matches(selector, c))
        .count());
    item["candidates"] = json!(matching.iter().take(8).map(|c| {
        let fid = c["_reportFindingId"].as_str().unwrap_or("");
        json!({"selector":format!("{}@{}#{}!{}",metric,c["period"].as_str().unwrap_or(""),c["scope"].as_str().unwrap_or(""),fid),
            "findingId":fid,"entity":c["entity"],"period":c["period"],"scope":c["scope"],
            "value":c["value"],"unit":c["unit"],
            "bound":selected.iter().any(|s| s==*c)})
    }).collect::<Vec<_>>());
    if matching.is_empty() {
        let base = metric.strip_suffix(".latest").unwrap_or(metric);
        let related: std::collections::BTreeSet<_> = available
            .iter()
            .filter_map(|c| c["metric"].as_str())
            .filter(|m| {
                *m == base
                    || m.strip_prefix(base)
                        .is_some_and(|tail| tail.starts_with('.'))
            })
            .collect();
        item["relatedMetrics"] = json!(related.into_iter().take(8).collect::<Vec<_>>());
    }
    item["read"] = json!({"section":"findings","claimSelector":metric,"offset":0,"limit":8});
    item["repairAction"] = json!("核对候选的主体、期间、口径、单位及情景后显式选择准确 selector，并将对应 findingId 绑定本章。候选不是自动裁决；无候选时先核对 relatedMetrics 或取证，不要重写整章或重算已有结果。");
    item["dependencyDigest"] = json!(crate::scenario::digest_text(
        &json!({"selector":selector,"claims":selected}).to_string()
    ));
    item
}

/// Deterministic report-language checks. A confirmed claim is authoritative;
/// prose must not roll its state back to an unavailable or uncalculated state.
/// The check is intentionally local to the section and its bound findings so a
/// legitimate disclosure about an unrelated missing input is still allowed.
pub(super) fn semantic_issues(section: &Value, findings: &[&Value], body: &str) -> Vec<Value> {
    let claims = crate::report::claims(findings);
    let pending_words = [
        "未取得",
        "尚未取得",
        "未获取",
        "缺少参数",
        "参数缺失",
        "待测算",
        "后续补做",
        "待补证",
        "待核实",
        "待确认",
        "未核实",
        "无法测算",
        "尚未测算",
        "补做定量",
        "未单独披露比较列复算",
        "未在公开年报中分开列示",
    ];
    let aliases = |metric: &str| -> Vec<String> {
        let leaf = metric.rsplit('.').next().unwrap_or(metric);
        let mut out = vec![metric.to_lowercase(), leaf.replace('_', " ").to_lowercase()];
        let mapped = match leaf {
            "revenue" | "prior_revenue" => vec!["营业收入", "收入"],
            "operating_net" => vec!["经营活动现金流", "经营现金流"],
            "interest_coverage" => vec!["利息保障倍数", "利息覆盖"],
            "ebitda_margin" => vec!["ebitda", "息税折旧摊销前利润率"],
            "asset_liability_ratio" => vec!["资产负债率", "负债率"],
            "net_margin" => vec!["净利率", "净利润率"],
            "price_change" => vec!["售价", "价格"],
            "margin_change" => vec!["毛利率"],
            "payables_days_reduction" => vec!["账期", "应付账款"],
            "cfo_growth" => vec!["经营现金流", "现金流"],
            "logistics_cost_ratio" => vec!["履约成本占营业成本", "物流成本占比"],
            _ if metric.contains("ebitda") => vec!["ebitda", "息税折旧摊销前利润"],
            _ if metric.starts_with("sensitivity.") => vec!["售价", "价格", "敏感性", "定量敏感性"],
            _ => Vec::new(),
        };
        out.extend(mapped.into_iter().map(str::to_lowercase));
        out
    };
    // Bind status language to the same prose clause as the metric. A broad
    // character window made an unrelated disclosure (for example, missing
    // registry material) look like a confirmed revenue result was unavailable.
    // Sentence/row/paragraph boundaries are deliberately treated as hard
    // boundaries; a claim can still be described in a long clause, but a
    // neighbouring independent disclosure cannot poison it.
    let explicit_years = regex::Regex::new(r"(?:19|20)\d{2}年").unwrap();
    let tokens = regex::Regex::new(r"\{\{claim:([^}]+)\}\}").unwrap();
    let nearby_pending = |words: &[&str], names: &[String], claim: &Value| {
        body.lines().enumerate().find_map(|(line, text)| {
            // A row label can qualify a later status cell only when all bound
            // cells describe this metric. Never combine different metrics.
            let row_metric = text.trim_start().starts_with('|')
                && text
                    .split('|')
                    .nth(1)
                    .is_some_and(|label| names.iter().any(|n| label.to_lowercase().contains(n)))
                && tokens.captures_iter(text).all(|cap| {
                    crate::report::resolve_claim(cap[1].trim(), &claims)
                        .is_ok_and(|c| c["metric"] == claim["metric"])
                });
            text.split(|ch| matches!(ch, '。' | '！' | '？' | '；' | ';' | '，' | ','))
                .find(|clause| {
                    let lower = clause.to_lowercase();
                    // Missing peer data says nothing about borrower data.
                    // An explicit borrower/claim reference takes precedence.
                    let peer = ["同业", "同行", "可比公司", "可比企业"]
                        .iter()
                        .any(|s| clause.contains(s));
                    let entity = claim["entity"].as_str().unwrap_or("");
                    let own = ["本公司", "本企业", "本主体", "借款人"]
                        .iter()
                        .any(|s| clause.contains(s))
                        || (!entity.is_empty() && clause.contains(entity))
                        || clause.contains(claim["metric"].as_str().unwrap_or("\0"));
                    if peer && !own {
                        return false;
                    }
                    let years: Vec<_> = explicit_years
                        .find_iter(clause)
                        .map(|m| m.as_str().trim_end_matches('年'))
                        .collect();
                    if !years.is_empty() && !years.contains(&claim["period"].as_str().unwrap_or(""))
                    {
                        return false;
                    }
                    (row_metric || names.iter().any(|name| lower.contains(name)))
                        && words.iter().any(|word| lower.contains(word))
                })
                .map(|clause| {
                    (
                        line + 1,
                        clause.trim().chars().take(500).collect::<String>(),
                    )
                })
        })
    };
    let mut out = Vec::new();
    // A table must not label a monthly-average claim as a single observation.
    // This checks the explicit label, not whether a model's market outlook is
    // plausible; obtaining the correct monthly source remains necessary.
    let point_label =
        regex::Regex::new(r"(?:季度末|月末|周末|日)点位|时点值|时点观察|非月均").unwrap();
    for (line, text) in body
        .lines()
        .enumerate()
        .filter(|(_, t)| t.trim_start().starts_with('|'))
    {
        let refs: Vec<_> = tokens.captures_iter(text).collect();
        if refs.len() != 1 {
            continue;
        }
        let label = text.split('|').nth(1).unwrap_or("");
        let Ok(claim) = crate::report::resolve_claim(refs[0][1].trim(), &claims) else {
            continue;
        };
        if claim["metric"]
            .as_str()
            .is_some_and(|m| m.ends_with("_monthly_average"))
            && point_label.is_match(label)
        {
            let mut item=issue("OBSERVATION_WINDOW_CONFLICT",section,
                "月均指标被标成单日/期末时点；必须取得真实同口径月均及来源后更新claim，不能只改表头、用少数周点位代替月均或以准入否决豁免此要求");
            item["line"] = json!(line + 1);
            item["excerpt"] = json!(text);
            item["selector"] = json!(refs[0][1].trim());
            out.push(item);
        }
    }
    let change_magnitude =
        regex::Regex::new(r"(?:毛利|利润|现金流)(减少|增加)\s*\{\{claim:([^}]+)\}\}").unwrap();
    for (line, text) in body.lines().enumerate() {
        for cap in change_magnitude.captures_iter(text) {
            let Ok(claim) = crate::report::resolve_claim(cap[2].trim(), &claims) else {
                continue;
            };
            let metric = claim["metric"].as_str().unwrap_or("");
            if metric.starts_with("sensitivity.")
                && metric.ends_with("_change")
                && claim["value"].as_f64().is_some_and(|v| v < 0.)
            {
                let mut item = issue("SIGNED_CHANGE_AS_MAGNITUDE",section,
                    "已带负号的情景变化值不能写成增加/减少幅度；使用“变化为”保留原值符号，或先计算有依据的正幅度，避免双重负号");
                item["line"] = json!(line + 1);
                item["excerpt"] = json!(&cap[0]);
                item["selector"] = json!(cap[2].trim());
                out.push(item);
            }
        }
    }
    // Only a single growth observation in a table row is unambiguous.
    // A policy's positive/negative orientation is not a factual trend.
    let trend = regex::Regex::new(
        r"(?:投资|资产|收入)(?:仍在|继续|持续|同比|小幅|明显|正在)?(扩张|增长|增加|收缩|下降|减少)",
    )
    .unwrap();
    for (line, text) in body
        .lines()
        .enumerate()
        .filter(|(_, t)| t.trim_start().starts_with('|'))
    {
        let refs: Vec<_> = tokens.captures_iter(text).collect();
        if refs.len() != 1 {
            continue;
        }
        let Ok(claim) = crate::report::resolve_claim(refs[0][1].trim(), &claims) else {
            continue;
        };
        let metric = claim["metric"].as_str().unwrap_or("");
        let subject = if metric.contains("asset_growth") {
            "资产"
        } else if metric.contains("revenue_growth") {
            "收入"
        } else if metric.contains("investment") && metric.ends_with("_yoy") {
            "投资"
        } else {
            continue;
        };
        if !["percent", "ratio"].contains(&crate::calculation::canonical_unit(
            claim["unit"].as_str().unwrap_or(""),
        )) {
            continue;
        }
        let Some(value) = claim["value"].as_f64() else {
            continue;
        };
        // Labels such as “销售收入增长率” name a metric, not an increase.
        let interpretation = &text[refs[0].get(0).unwrap().end()..];
        for cap in trend.captures_iter(interpretation) {
            let phrase = cap.get(0).unwrap();
            if !phrase.as_str().starts_with(subject) {
                continue;
            }
            let prefix = &interpretation[..phrase.start()];
            if ["并非", "不是", "不代表", "不能推断", "若", "假设"]
                .iter()
                .any(|p| prefix.ends_with(p))
            {
                continue;
            }
            let rising = ["扩张", "增长", "增加"].contains(&&cap[1]);
            if (rising && value <= 0.) || (!rising && value >= 0.) {
                let mut item = issue("GROWTH_DIRECTION_CONFLICT", section,
                    "同一行增长率与文字方向相反；请按已核实增长率重核变化及业务影响，不要将指标评分方向当成实际增减方向");
                item["line"] = json!(line + 1);
                item["excerpt"] = json!(text);
                item["selector"] = json!(refs[0][1].trim());
                item["value"] = json!(value);
                item["period"] = claim["period"].clone();
                out.push(item);
            }
        }
    }
    // Check explicit like-for-like changes, not free-form sentiment. Both
    // operands must resolve to the same metric/entity/scope/unit. A citation
    // does not make a reversed time order or increase/decrease claim correct.
    let comparison = regex::Regex::new(r"(?:由|从)\s*\{\{claim:([^}]+)\}\}\s*(上升至|增长至|升至|增加至|下降至|降至|减少至)\s*\{\{claim:([^}]+)\}\}").unwrap();
    for (line, text) in body.lines().enumerate() {
        for pair in comparison.captures_iter(text) {
            let (Ok(before), Ok(after)) = (
                crate::report::resolve_claim(pair[1].trim(), &claims),
                crate::report::resolve_claim(pair[3].trim(), &claims),
            ) else {
                continue;
            };
            if before["metric"] != after["metric"]
                || before["entity"] != after["entity"]
                || crate::calculation::canonical_scope(before["scope"].as_str().unwrap_or(""))
                    != crate::calculation::canonical_scope(after["scope"].as_str().unwrap_or(""))
                || crate::calculation::canonical_unit(before["unit"].as_str().unwrap_or(""))
                    != crate::calculation::canonical_unit(after["unit"].as_str().unwrap_or(""))
            {
                continue;
            }
            let (Some(a), Some(b)) = (before["value"].as_f64(), after["value"].as_f64()) else {
                continue;
            };
            let rising = ["上升至", "增长至", "升至", "增加至"].contains(&&pair[2]);
            let reversed = match (
                before["period"]
                    .as_str()
                    .and_then(|p| p.parse::<u32>().ok()),
                after["period"].as_str().and_then(|p| p.parse::<u32>().ok()),
            ) {
                (Some(a), Some(b)) => a > b,
                _ => false,
            };
            for (invalid, code, message) in [
                (
                    reversed,
                    "COMPARISON_PERIOD_REVERSED",
                    "增减比较把较晚年度当作起点；请按实际时间顺序引用，并重核变化原因和风险解释",
                ),
                (
                    (rising && b <= a) || (!rising && b >= a),
                    "COMPARISON_DIRECTION_CONFLICT",
                    "增减措辞与两项已核实数值方向冲突；请重核方向和风险解释",
                ),
            ] {
                if invalid {
                    let mut item = issue(code, section, message);
                    item["line"] = json!(line + 1);
                    item["excerpt"] = json!(&pair[0]);
                    item["operands"] = json!([{"selector":pair[1].trim(),"findingId":before["_reportFindingId"],"period":before["period"],"value":a},
                        {"selector":pair[3].trim(),"findingId":after["_reportFindingId"],"period":after["period"],"value":b}]);
                    out.push(item);
                }
            }
        }
    }
    // Test only explicit multi-year monotonic statements on a single metric
    // row. Sort by observation year, not presentation order (often newest first).
    let monotonic = regex::Regex::new(r"(?:(?:连续三年|三年连续|三年持续|三年[^，。；|]{0,4}逐级|逐年)(上升|增长|抬升|增加|拉长|下降|下滑|回落|减少|缩短))").unwrap();
    for (line, text) in body
        .lines()
        .enumerate()
        .filter(|(_, t)| t.trim_start().starts_with('|'))
    {
        let Some(direction) = monotonic.captures(text) else {
            continue;
        };
        let prefix = &text[..direction.get(0).unwrap().start()];
        if [
            "不支持",
            "不能推断",
            "不能认定",
            "未呈现",
            "并非",
            "可能",
            "预计",
            "若",
        ]
        .iter()
        .any(|p| prefix.ends_with(p))
        {
            continue;
        }
        let mut points = Vec::new();
        let mut unresolved = false;
        for cap in tokens.captures_iter(text) {
            match crate::report::resolve_claim(cap[1].trim(), &claims) {
                Ok(c) => points.push(c),
                Err(_) => {
                    unresolved = true;
                    break;
                }
            }
        }
        if unresolved || points.len() < 3 {
            continue;
        }
        let first = &points[0];
        if points.iter().any(|c| {
            c["metric"] != first["metric"]
                || c["entity"] != first["entity"]
                || crate::calculation::canonical_scope(c["scope"].as_str().unwrap_or(""))
                    != crate::calculation::canonical_scope(first["scope"].as_str().unwrap_or(""))
                || crate::calculation::canonical_unit(c["unit"].as_str().unwrap_or(""))
                    != crate::calculation::canonical_unit(first["unit"].as_str().unwrap_or(""))
        }) {
            continue;
        }
        let mut observations: Vec<(u32, f64)> = points
            .iter()
            .filter_map(|c| Some((c["period"].as_str()?.parse().ok()?, c["value"].as_f64()?)))
            .collect();
        if observations.len() != points.len() {
            continue;
        }
        observations.sort_by_key(|p| p.0);
        if observations.windows(2).any(|p| p[0].0 == p[1].0) {
            continue;
        }
        let rising = ["上升", "增长", "抬升", "增加", "拉长"].contains(&&direction[1]);
        if observations.windows(2).any(|p| {
            if rising {
                p[1].1 <= p[0].1
            } else {
                p[1].1 >= p[0].1
            }
        }) {
            let mut item = issue("MULTI_YEAR_TREND_CONFLICT", section,
                "同一指标的连续年度数值不支持持续/逐年增减结论；请逐年核对，不把最后两年变化概括成三年趋势");
            item["line"] = json!(line + 1);
            item["excerpt"] = json!(text);
            item["metric"] = first["metric"].clone();
            item["observations"] = json!(observations);
            out.push(item);
        }
    }
    for claim in &claims {
        let metric = claim["metric"].as_str().unwrap_or("");
        if metric.is_empty() {
            continue;
        }
        // A confirmed assumption does not establish a calculated result, nor
        // prove that unrelated payment records have been obtained.
        if metric.starts_with("sensitivity.assumptions.") && !body.contains(metric) {
            continue;
        }
        let names = aliases(metric);
        if let Some((line, excerpt)) = nearby_pending(&pending_words, &names, &claim) {
            let code = if metric.starts_with("sensitivity.")
                || claim
                    .get("derivation")
                    .is_some_and(|v| v["ruleId"].as_str().unwrap_or("").contains("SENS"))
            {
                "SENSITIVITY_RESULT_WRITTEN_AS_PENDING"
            } else {
                "CONFIRMED_CLAIM_WRITTEN_AS_UNAVAILABLE"
            };
            let mut item = issue(
                code,
                section,
                format!(
                    "已确认指标 {} 已绑定当前章节，但正文仍使用未取得、待测算或待核实措辞；请改为引用当前结论，或明确指向另一个未确认指标。",
                    metric
                ),
            );
            item["metric"] = json!(metric);
            item["findingId"] = claim["_reportFindingId"].clone();
            item["period"] = claim["period"].clone();
            item["scope"] = claim["scope"].clone();
            item["line"] = json!(line);
            item["excerpt"] = json!(excerpt);
            item["repairAction"] = json!("删除状态倒退措辞并保留 claim 占位符；若确有缺口，绑定对应 unavailable/pending 指标");
            out.push(item);
        }
    }
    out
}

pub(super) fn presentation_issues(section: &Value, findings: &[&Value], body: &str) -> Vec<Value> {
    let mut out = Vec::new();
    if regex::Regex::new(r"(?i)(?:%|％)\s*个百分点")
        .expect("valid percentage regex")
        .is_match(body)
    {
        out.push(issue(
            "PERCENT_POINT_UNIT_CONFLICT",
            section,
            "比例或同比结果已经使用 %，后面不能再次附加“百分点”；只有两个比例相减的变化量才使用“百分点”。",
        ));
    }
    // Citations sit between the formatted value and the handwritten suffix.
    if regex::Regex::new(r"(?:%|％)(?:\s|\[[^\]\n]+\]|、)*个百分点")
        .expect("valid cited percentage regex")
        .is_match(body)
        && !out
            .iter()
            .any(|item| item["code"] == "PERCENT_POINT_UNIT_CONFLICT")
    {
        out.push(issue(
            "PERCENT_POINT_UNIT_CONFLICT",
            section,
            "已带 % 的比例即使后接证据引用，也不能再追加百分点。",
        ));
    }
    let claims = crate::report::claims(findings);
    for claim in claims {
        let metric = claim["metric"].as_str().unwrap_or("");
        if !(metric.starts_with("sensitivity.assumptions.price_change")
            || metric.starts_with("sensitivity.price."))
        {
            continue;
        }
        let has_price_conflict = body
            .split(|ch| matches!(ch, '。' | '！' | '？' | '；' | ';' | '\n' | '|'))
            .any(|clause| {
                (clause.contains("售价") || clause.contains("价格"))
                    && clause.contains("百分点")
                    && !["毛利率", "利润率", "占比", "负债率"]
                        .iter()
                        .any(|ratio| clause.contains(ratio))
            });
        if has_price_conflict {
            let mut item = issue(
                "PRICE_CHANGE_UNIT_CONFLICT",
                section,
                "售价变化是价格比例，应使用“百分之X”或“X%”；“百分点”只用于比例相减。",
            );
            item["metric"] = json!(metric);
            item["findingId"] = claim["_reportFindingId"].clone();
            out.push(item);
        }
    }
    for item in &mut out {
        let code = item["code"].as_str().unwrap_or("");
        if let Some((line, text)) = body.lines().enumerate().find(|(_, text)| {
            text.contains("百分点")
                && (code != "PRICE_CHANGE_UNIT_CONFLICT"
                    || text.contains("售价")
                    || text.contains("价格"))
        }) {
            item["line"] = json!(line + 1);
            item["excerpt"] = json!(text.trim().chars().take(500).collect::<String>());
        }
    }
    out
}

pub(super) fn snapshot(
    conn: &rusqlite::Connection,
    id: &ExecIdentity,
    args: &Value,
) -> Result<Value> {
    let task = get_json(conn, "SELECT requirement_version,plan_version,effective_config,scenario_revision_id FROM tasks WHERE id=?", params![id.task_id])?
        .ok_or_else(|| anyhow!("task not found"))?;
    let findings = get_all_json(conn,"SELECT f.id,f.key,f.state,f.claims,f.evidence_refs,f.verdicts,e.role FROM findings f LEFT JOIN executions e ON e.id=f.execution_id WHERE f.task_id=? ORDER BY f.id",params![id.task_id])?;
    let evidence = get_all_json(conn,"SELECT e.id,e.material_version_id,e.quote,e.locator,e.authority,v.blob_digest,v.meta FROM evidence e LEFT JOIN artifact_versions v ON v.id=e.material_version_id WHERE e.task_id=? ORDER BY e.id",params![id.task_id])?;
    let results = get_all_json(conn,"SELECT id,version,requirement_version,review_state,findings,unresolved FROM execution_results WHERE task_id=? ORDER BY id",params![id.task_id])?;
    let parts = get_all_json(conn,"SELECT node_id,assignee,status FROM plan_nodes WHERE task_id=? AND plan_version=? AND assignee<>'main' ORDER BY node_id",params![id.task_id,task["plan_version"].as_i64().unwrap_or(1)])?;
    let decisions = get_all_json(conn,"SELECT id,status,title,body,answer,meta FROM human_requests WHERE task_id=? AND kind='question' ORDER BY id",params![id.task_id])?;
    let drafts = if args["_usesDraft"] == true {
        get_all_json(conn,"SELECT section_key,content FROM report_section_drafts WHERE task_id=? AND requirement_version=? ORDER BY section_key",params![id.task_id,task["requirement_version"].as_i64().unwrap_or(1)])?
    } else {
        Vec::new()
    };
    // Bump with validation semantics so a persisted PASS from an older gate
    // cannot bypass newly added report checks after a service upgrade.
    let content = json!({"validationVersion":16,"task":task,"title":args["title"],"sections":args["sections"],"draftMode":args["draft"]==true,"findings":findings,"evidence":evidence,"results":results,"parts":parts,"drafts":drafts,"decisions":decisions});
    Ok(
        json!({"candidateDigest":crate::scenario::digest_text(&content.to_string()),"requirementVersion":task["requirement_version"],"revisionId":task["scenario_revision_id"],"acceptedResultIds":results.iter().filter(|r|r["review_state"]=="ACCEPTED").map(|r|&r["id"]).collect::<Vec<_>>()}),
    )
}

pub(super) fn ensure_current(
    conn: &rusqlite::Connection,
    id: &ExecIdentity,
    args: &Value,
) -> Result<()> {
    let status: String = conn.query_row(
        "SELECT status FROM tasks WHERE id=?",
        params![id.task_id],
        |r| r.get(0),
    )?;
    if !matches!(status.as_str(), "ACTIVE" | "REVIEWING") {
        return Err(failure(vec![issue(
            "TASK_NOT_ACTIVE",
            &Value::Null,
            "任务已停止或不在可交付状态",
        )]));
    }
    if snapshot(conn, id, args)?["candidateDigest"] != args["_candidateDigest"] {
        return Err(failure(vec![issue(
            "CANDIDATE_CHANGED",
            &Value::Null,
            "草稿、证据、需求或结果状态发生变化，请重新预检",
        )]));
    }
    Ok(())
}

fn auto_compose_authorized(state: &AppState, task_id: &str, checked: &Value) -> Result<bool> {
    let effective = state
        .scenarios
        .for_task(task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("scenario missing"))?;
    Ok(effective.delivery.auto_compose
        && !(effective.delivery.completion_target == "formal_decision"
            && checked["decisionBoundary"] == "research_only"))
}

pub(super) fn render(state: &AppState, id: &ExecIdentity, args: &Value) -> Result<Value> {
    if id.role != "main" {
        bail!("af_report_render is main-only");
    }
    let task = task_row(&state.db, &id.task_id)?;
    if !matches!(task["status"].as_str(), Some("ACTIVE" | "REVIEWING")) {
        bail!("任务已停止或不在可交付状态");
    }
    if args["stage"] == true {
        return stage_report_sections(state, id, args, &task);
    }
    if args.get("restorePublishedVersionId").is_some() {
        bail!("restorePublishedVersionId 仅用于 stage=true、sections=[] 恢复原稿；未发布任何报告");
    }
    if args["sections"]
        .as_array()
        .is_some_and(|sections| sections.iter().any(|s| s.get("bodyEdits").is_some()))
    {
        bail!("bodyEdits 仅用于 stage=true 局部修改；未保存任何修改");
    }
    if args["assessOnly"] == true && args["draft"] == true {
        bail!("assessOnly 不能与 draft 同时使用");
    }
    let mut candidate = args.clone();
    let mut sections = if args["useDraft"] == true {
        state.db.read(|c|get_all_json(c,"SELECT content FROM report_section_drafts WHERE task_id=? AND requirement_version=? ORDER BY section_key",params![id.task_id,task["requirement_version"].as_i64().unwrap_or(1)]))?
            .into_iter().map(|r|serde_json::from_str::<Value>(r["content"].as_str().unwrap_or(""))).collect::<std::result::Result<Vec<_>,_>>()?
    } else {
        Vec::new()
    };
    let mut keys = std::collections::BTreeSet::new();
    for mut section in args["sections"].as_array().cloned().unwrap_or_default() {
        let key = section["key"].as_str().unwrap_or("").to_string();
        if !keys.insert(key.clone()) {
            bail!("重复章节 {}", key);
        }
        sections.retain(|s| s["key"] != key);
        if args.get("allowedLiterals").is_some() {
            section["allowedLiterals"] = args["allowedLiterals"].clone();
        }
        sections.push(section);
    }
    // `allowedLiterals` is a validation input. When composing a saved draft,
    // callers commonly pass `sections: []` and a top-level allowlist. Apply it
    // before taking the candidate snapshot so cache keys and publication
    // identity describe the exact candidate that will be validated.
    if let Some(literals) = args.get("allowedLiterals") {
        for section in &mut sections {
            section["allowedLiterals"] = literals.clone();
        }
    }
    if sections.is_empty() {
        // Publishing consumes drafts. Replay a lost response by the explicitly
        // checked identity instead of requiring the model to rebuild chapters.
        if args["useDraft"] == true && args["assessOnly"] != true && args["draft"] != true {
            if let Some(digest) = args["expectedCandidateDigest"].as_str() {
                if let Some(mut published) = state.db.read(|c|get_json(c,"SELECT id AS artifactVersionId,artifact_id AS artifactId,version,blob_digest AS digest FROM artifact_versions WHERE task_id=? AND kind='report' AND json_extract(meta,'$.candidateDigest')=? AND json_extract(meta,'$.requirementVersion')=? ORDER BY version DESC LIMIT 1",params![id.task_id,digest,task["requirement_version"].as_i64().unwrap_or(1)]))? {
                    published["alreadyPublished"] = json!(true);
                    return Ok(published);
                }
            }
        }
        return Err(failure(vec![issue(
            "EMPTY_CANDIDATE",
            &Value::Null,
            "sections required；预检/合成已保存草稿时必须传 useDraft=true；空输入不是草稿评估",
        )]));
    }
    sections.sort_by_key(|s| s["key"].as_str().unwrap_or("").to_string());
    candidate["sections"] = json!(sections);
    candidate["useDraft"] = json!(false);
    candidate["_usesDraft"] = json!(args["useDraft"] == true);
    let identity = snapshot(&state.db.read_conn(), id, &candidate)?;
    candidate["_candidateDigest"] = identity["candidateDigest"].clone();
    if args.get("expectedCandidateDigest").is_some()
        && args["expectedCandidateDigest"] != identity["candidateDigest"]
    {
        return Err(failure(vec![issue(
            "CANDIDATE_CHANGED",
            &Value::Null,
            "候选摘要已改变，请重新预检后合成",
        )]));
    }
    // A successful publication is idempotent for the same explicit candidate.
    if args["assessOnly"] != true && args["draft"] != true {
        if let Some(row)=state.db.read(|c|get_json(c,"SELECT id AS artifactVersionId,artifact_id AS artifactId,version,blob_digest AS digest FROM artifact_versions WHERE task_id=? AND kind='report' AND json_extract(meta,'$.candidateDigest')=? ORDER BY version DESC LIMIT 1",params![id.task_id,identity["candidateDigest"].as_str()]))? {
            let mut row=row;row["alreadyPublished"]=json!(true);return Ok(row);
        }
    }
    // Cache deterministic outcomes for an exact candidate. Re-running a
    // successful full preflight is just as expensive as repeating a failure;
    // the snapshot digest already covers every validation input. Never use a
    // preflight result to skip the actual publication path.
    let cached=state.db.read(|c|get_json(c,"SELECT payload FROM audit_events WHERE task_id=? AND type='report.validation' AND json_extract(payload,'$.candidateDigest')=? ORDER BY seq DESC LIMIT 1",params![id.task_id,identity["candidateDigest"].as_str()]))?
        .and_then(|r|serde_json::from_str::<Value>(r["payload"].as_str()?).ok())
        .filter(|r|r["canPublish"].is_boolean());
    if args["assessOnly"] == true {
        if let Some(mut details) = cached.as_ref().filter(|r| r["canPublish"] == true).cloned() {
            details["cached"] = json!(true);
            details["snapshot"] = identity.clone();
            if args["autoCompose"] != false
                && auto_compose_authorized(state, &id.task_id, &details)?
            {
                let mut publish = args.clone();
                publish["assessOnly"] = json!(false);
                publish["expectedCandidateDigest"] = identity["candidateDigest"].clone();
                let mut report = render(state, id, &publish)?;
                report["autoComposed"] = json!(true);
                report["preflightCandidateDigest"] = identity["candidateDigest"].clone();
                return Ok(report);
            }
            details["nextAction"] = json!("完整预检已通过。本次未自动合成（只读预检或契约未授权）；如 decisionBoundary 符合 completionTarget，使用相同 title、useDraft=true、sections=[] 和 expectedCandidateDigest 显式发布。criticalOpenItems 是已披露缺口，按 decisionBoundary 处理，不要因此重复预检。");
            return Ok(details);
        }
    }
    let cached = cached.filter(|r| r["canPublish"] == false);
    let result = if let Some(mut details) = cached {
        details["cached"] = json!(true);
        Err(ValidationFailure(details).into())
    } else {
        super::render_report_candidate(state, id, &candidate)
    };
    match result {
        Ok(mut value) => {
            value["snapshot"] = identity.clone();
            if args["assessOnly"] == true && value["canPublish"] == true {
                if args["autoCompose"] != false
                    && auto_compose_authorized(state, &id.task_id, &value)?
                {
                    // A successful full preflight is the deterministic point
                    // at which an explicitly authorized delivery can converge.
                    // Do not leave publication to another model turn: context
                    // compaction or title churn can otherwise repeat preflight
                    // forever even though the candidate is already publishable.
                    let mut publish = args.clone();
                    publish["assessOnly"] = json!(false);
                    publish["expectedCandidateDigest"] = identity["candidateDigest"].clone();
                    let mut report = render(state, id, &publish)?;
                    report["autoComposed"] = json!(true);
                    report["preflightCandidateDigest"] = identity["candidateDigest"].clone();
                    return Ok(report);
                }
                value["nextAction"] = json!("完整预检已通过。本次未自动合成（只读预检或契约未授权）；如 decisionBoundary 符合 completionTarget，使用相同 title、useDraft=true、sections=[] 和 expectedCandidateDigest 显式发布。criticalOpenItems 是已披露缺口，按 decisionBoundary 处理，不要因此重复预检。");
            }
            Ok(value)
        }
        Err(error) => {
            let Some(failure) = error.downcast_ref::<ValidationFailure>() else {
                return Err(error);
            };
            let mut details = failure.0.clone();
            for (key, value) in identity.as_object().unwrap() {
                details[key] = value.clone();
            }
            if args["draft"] == true {
                // A chapter can be incomplete while other work is still being
                // collected. It is not a failed full-publication attempt and
                // must not spend the final repair budget or interrupt the task.
                details["validationScope"] = json!("chapter");
                details["automaticRetryBlocked"] = json!(false);
                details["nextAction"] = json!("本章校验未通过，内容保留为未验收片段。按 issues 用 stage=true 局部补交，不必反复重写整章；最后 assessOnly=true,useDraft=true 完整预检。");
                let diagnostics_seq = state.db.write(|tx| {
                    Ok(tx
                        .audit(
                            &id.task_id,
                            Some(&id.execution_id),
                            Actor::af(),
                            "report.chapter_validation",
                            details.clone(),
                        )?
                        .seq)
                })?;
                // Preserve authored work even when the legacy validated-save
                // path was chosen. The result explicitly says unvalidated;
                // final preflight still runs every publication gate.
                let mut saved = stage_report_sections(state, id, &candidate, &task)?;
                saved["validation"] = diagnostics_page(&details, diagnostics_seq, &json!({}))?;
                saved["next"] = saved["validation"]["nextAction"].clone();
                return Ok(saved);
            }
            for item in details["issues"].as_array_mut().into_iter().flatten() {
                item["candidateDigest"] = identity["candidateDigest"].clone();
                if item["dependencyDigest"].is_null() {
                    // Count repeated root causes across harmless prose edits.
                    // Hashing the whole section let a model evade the retry
                    // budget by changing one sentence while the same issue
                    // remained. Keep fields that identify the actual failed
                    // binding/source and omit unrelated narrative text.
                    item["dependencyDigest"] = json!(issue_dependency_digest(
                        item,
                        &identity["requirementVersion"],
                        &identity["revisionId"],
                    ));
                }
            }
            details["validationScope"] = json!("full_publication");
            // Charge unchanged root dependencies, not unrelated draft saves or
            // plan.updated events. A smaller issue set is genuine progress.
            let boundary = state.db.read(|c| supervision_boundary(c, &id.task_id))?;
            let history=state.db.read(|c|get_all_json(c,"SELECT payload FROM audit_events WHERE task_id=? AND execution_id=? AND type='report.validation' AND seq>? ORDER BY seq DESC LIMIT 100",params![id.task_id,id.execution_id,boundary]))?;
            // Only a new low in the number of unresolved dependencies earns
            // a fresh repair budget. Replacing errors, adding errors, or
            // oscillating A -> A+B -> A cannot keep a task alive indefinitely.
            // Active specialist work is a dependency wait, not a failed repair.
            // Still return all independent chapter diagnostics, but never hand
            // a running investigation to the user as a repeated-error decision.
            let deferred = awaiting_dependencies(&details);
            let attempts = if deferred {
                0
            } else {
                no_progress_attempts(&details, &history)
            };
            details["retryBudgetCharged"] = json!(!deferred);
            if deferred {
                details["nextAction"] = json!("仍有专业结果或已有用户问题待完成。继续修复不依赖它们的章节；结果验收或用户答复后再完整预检，不反复预检等待状态、不重复提问或委派。");
            }
            let limit = state.config.policies.limits.report_no_progress_limit.max(2) as usize;
            details["noProgressAttempts"] = json!(attempts);
            details["automaticRetryBlocked"] = json!(attempts >= limit);
            let recovery_digest = recovery_digest(&state.db.read_conn(), &id.task_id)?;
            let diagnostics_seq = state.db.write(|tx|{
                let event = tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"report.validation",details.clone())?;
                if attempts>=limit {
                    tx.audit(&id.task_id,Some(&id.execution_id),Actor::af(),"report.retry_blocked",json!({"candidateDigest":identity["candidateDigest"],"recoveryDigest":recovery_digest,"issues":details["issues"],"preserved":true,"next":"相关输入或证据修复后重新预检；已有草稿保留"}))?;
                }
                Ok(event.seq)
            })?;
            if attempts >= limit {
                // Retry the durable handoff if a prior request write failed.
                // Never stop the repair process without a visible request.
                let request_id =
                    validation_decision_request(&state, id, &details, &recovery_digest)?;
                if !request_id.is_empty() {
                    insert_message(&state.db,&id.task_id,&id.execution_id,"system","af",&format!("报告预检连续 {} 次未减少未解决问题，已停止该问题的自动重试并创建用户决策请求。其他不依赖本问题的工作可以继续；答复后恢复相关修订。",attempts))?;
                }
            }
            if attempts >= limit {
                // End this model's failure loop and hand the exact issue to the
                // user. Other executions and independent work remain alive.
                if let Some(process) = state.real.get(&id.execution_id) {
                    *process.run_state.lock().unwrap_or_else(|e| e.into_inner()) =
                        "WAITING_USER".into();
                    if let Ok(mut child) = process.child.lock() {
                        let _ = child.kill();
                    }
                }
            }
            if args["assessOnly"] == true {
                diagnostics_page(&details, diagnostics_seq, &json!({}))
            } else {
                Err(
                    ValidationFailure(diagnostics_page(&details, diagnostics_seq, &json!({}))?)
                        .into(),
                )
            }
        }
    }
}

fn no_progress_attempts(current: &Value, history_newest_first: &[Value]) -> usize {
    let dependency_count = |details: &Value| {
        details["issues"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|issue| issue["dependencyDigest"].as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    };
    let mut best = usize::MAX;
    let mut attempts = 0;
    let history = history_newest_first.iter().rev().map(|row| {
        serde_json::from_str::<Value>(row["payload"].as_str().unwrap_or("{}")).unwrap_or_default()
    });
    for details in history.chain(std::iter::once(current.clone())) {
        if awaiting_dependencies(&details) {
            continue;
        }
        let count = dependency_count(&details);
        if count == 0 {
            continue;
        }
        if count < best {
            best = count;
            attempts = 1;
        } else {
            attempts += 1;
        }
    }
    attempts.max(1)
}

fn awaiting_dependencies(details: &Value) -> bool {
    details["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|issue| issue["code"] == "RESULTS_PENDING" || issue["code"] == "USER_DECISION_PENDING")
}

fn issue_dependency_digest(
    issue: &Value,
    requirement_version: &Value,
    revision_id: &Value,
) -> String {
    crate::scenario::digest_text(
        &json!({
            "code": issue["code"],
            "section": issue["section"],
            "message": issue["message"],
            "metric": issue["metric"],
            "selector": issue["selector"],
            "findingId": issue["findingId"],
            "period": issue["period"],
            "scope": issue["scope"],
            "evidenceId": issue["evidenceId"],
            "inputPath": issue["inputPath"],
            "obligationIds": issue["obligationIds"],
            "obligationId": issue["obligationId"],
            "metrics": issue["metrics"],
            "requiredPeriods": issue["requiredPeriods"],
            "requirementVersion": requirement_version,
            "revisionId": revision_id,
        })
        .to_string(),
    )
}

/// Compare durable inputs, excluding plan chatter, retry counters and wall time.
/// A human continuation starts a fresh window through supervision_boundary.
pub(super) fn recovery_digest(conn: &rusqlite::Connection, task_id: &str) -> Result<String> {
    let task = get_json(
        conn,
        "SELECT requirement_version,effective_config,scenario_revision_id FROM tasks WHERE id=?",
        params![task_id],
    )?;
    let findings = get_all_json(
        conn,
        "SELECT id,claims,evidence_refs,state FROM findings WHERE task_id=? ORDER BY id",
        params![task_id],
    )?;
    let evidence=get_all_json(conn,"SELECT e.id,e.quote,e.material_version_id,v.blob_digest,v.meta FROM evidence e LEFT JOIN artifact_versions v ON v.id=e.material_version_id WHERE e.task_id=? ORDER BY e.id",params![task_id])?;
    let drafts=get_all_json(conn,"SELECT section_key,content FROM report_section_drafts WHERE task_id=? AND requirement_version=(SELECT requirement_version FROM tasks WHERE id=?) ORDER BY section_key",params![task_id,task_id])?;
    let accepted=get_all_json(conn,"SELECT id,version,findings FROM execution_results WHERE task_id=? AND requirement_version=(SELECT requirement_version FROM tasks WHERE id=?) AND review_state='ACCEPTED' ORDER BY id",params![task_id,task_id])?;
    Ok(crate::scenario::digest_text(
        &json!({"task":task,"findings":findings,"evidence":evidence,"drafts":drafts,"acceptedResults":accepted}).to_string(),
    ))
}

pub(super) fn retry_blocked(state: &AppState, task_id: &str, execution_id: &str) -> Result<bool> {
    let conn = state.db.read_conn();
    let boundary = supervision_boundary(&conn, task_id)?;
    let blocked=get_json(&conn,"SELECT payload FROM audit_events WHERE task_id=? AND execution_id=? AND type IN ('report.retry_blocked','report.completion_blocked') AND seq>? ORDER BY seq DESC LIMIT 1",params![task_id,execution_id,boundary])?;
    let Some(blocked) = blocked else {
        return Ok(false);
    };
    let payload: Value = serde_json::from_str(blocked["payload"].as_str().unwrap_or("{}"))?;
    if payload["recoveryDigest"] != recovery_digest(&conn, task_id)? {
        return Ok(false);
    }
    // A validation retry limit is a hand-off to the user, not a terminal
    // task state. Keep the automatic supervisor quiet only while the exact
    // decision request is still pending. Once it is answered, the user answer
    // creates a new supervision window and the main execution may continue.
    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM human_requests
         WHERE task_id=? AND execution_id=? AND status='PENDING'
           AND json_extract(meta,'$.validationDecision')=1
           AND json_extract(meta,'$.recoveryDigest')=?",
        params![
            task_id,
            execution_id,
            payload["recoveryDigest"].as_str().unwrap_or("")
        ],
        |row| row.get(0),
    )?;
    Ok(pending > 0)
}

pub(super) fn validation_decision_request(
    state: &AppState,
    id: &ExecIdentity,
    details: &Value,
    recovery_digest: &str,
) -> Result<String> {
    let first = details["issues"]
        .as_array()
        .and_then(|items| items.first())
        .cloned()
        .unwrap_or_default();
    let mut dependencies: Vec<String> = details["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            item["dependencyDigest"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| crate::scenario::digest_text(&item.to_string()))
        })
        .collect();
    dependencies.sort();
    dependencies.dedup();
    let issue_digest = crate::scenario::digest_text(&serde_json::to_string(&dependencies)?);
    let request_id = new_id("req");
    let issue_summary = match first["code"].as_str().unwrap_or("") {
        "SECTION_CONTENT_INVALID" => {
            "报告中的部分数字与已核验数据尚未建立对应关系，需要核对并修订相关段落。"
        }
        "CONFIRMED_CLAIM_WRITTEN_AS_UNAVAILABLE" => {
            "已取得的数据仍被写成未取得，需要按核验结果修订正文。"
        }
        "SENSITIVITY_RESULT_WRITTEN_AS_PENDING" => {
            "敏感性分析已有测算结果，但正文仍称尚未完成，需要统一分析结论。"
        }
        "PRICE_CHANGE_UNIT_CONFLICT" | "PERCENT_POINT_UNIT_CONFLICT" => {
            "报告中的比例或单位表述不一致，需要按已核验口径修正。"
        }
        "REPORT_METRIC_COVERAGE_MISSING" => {
            "授信结论已有依据，但完整报告仍缺少必需的数据或测算。请补充下列资料或明确可采用的口径，答复后继续相关章节。"
        }
        _ => first["message"].as_str().unwrap_or("报告预检仍未通过"),
    };
    let section = first["section"].as_str().unwrap_or("报告");
    let impact = if details["issues"].as_array().is_some_and(|items| {
        items.iter().any(|i| {
            let code = i["code"].as_str().unwrap_or("");
            code.contains("DECISION")
                || code.contains("OBLIGATION")
                || code.contains("CLAIM")
                || code == "REPORT_METRIC_COVERAGE_MISSING"
        })
    }) {
        "formal_decision"
    } else {
        "local"
    };
    let options = vec![
        "补充或修正本项证据后继续".to_string(),
        "确认采用当前已核验口径，继续局部修复".to_string(),
        "接受本项限制并生成受限研究结果".to_string(),
    ];
    let impact_label = if impact == "formal_decision" {
        "正式授信结论与发布"
    } else {
        "相关章节"
    };
    let missing_items = details["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["code"] == "REPORT_METRIC_COVERAGE_MISSING")
        .map(|i| format!("- {}", i["message"].as_str().unwrap_or("")))
        .collect::<Vec<_>>()
        .join("\n");
    let body = format!(
        "{}\n\n涉及章节：{}。影响：{}。\n{}\n建议补充或修正证据；若现有证据口径已明确，可确认该口径后继续修订。确认口径不等于确认缺失数值，正式报告仍须完成核验。接受限制只可形成研究结果，不能代替正式审批。\n\n其他独立工作继续保留并推进；答复后复用已有成果，恢复本问题及下游。",
        issue_summary, section, impact_label, missing_items
    );
    let meta = json!({
        "validationDecision": true,
        "requestType": "report_validation",
        "issueDigest": issue_digest,
        "recoveryDigest": recovery_digest,
        "candidateDigest": details["candidateDigest"],
        "affectedSections": details["issues"].as_array().into_iter().flatten().filter_map(|i| i["section"].as_str()).collect::<std::collections::BTreeSet<_>>(),
        "decisionImpact": impact,
        "summary": issue_summary,
        "recommendedAction": options[0],
        "issue": first,
        "issues": details["issues"],
    });
    state.db.write(|tx| {
        // Serialize deduplication and insertion with the state transition.
        let exists: i64 = tx.tx.query_row(
            "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND execution_id=? AND status='PENDING'
             AND json_extract(meta,'$.validationDecision')=1 AND json_extract(meta,'$.issueDigest')=?",
            params![id.task_id, id.execution_id, issue_digest], |row| row.get(0),
        )?;
        if exists > 0 {
            return Ok(String::new());
        }
        tx.tx.execute(
            "INSERT INTO human_requests
              (id,task_id,execution_id,generation,kind,status,title,body,options,action_id,action_hash,expires_at,answer,answered_by,answered_at,meta,created_at)
             VALUES (?,?,?,?,'question','PENDING',?,?,?,NULL,NULL,'9999-12-31T23:59:59.999Z',NULL,NULL,NULL,?,?)",
            params![request_id, id.task_id, id.execution_id, id.generation,
                "报告需要业务决定", body, serde_json::to_string(&options)?, meta.to_string(), now()],
        )?;
        tx.tx.execute(
            "UPDATE executions SET run_state='WAITING_USER', updated_at=? WHERE id=?",
            params![now(), id.execution_id],
        )?;
        tx.audit(&id.task_id, Some(&id.execution_id), Actor::af(), "request.created", json!({
            "requestId": request_id,
            "kind": "question",
            "requestType": "report_validation",
            "issueDigest": issue_digest,
            "decisionImpact": impact,
        }))?;
        Ok(request_id.clone())
    })
}

/// Accepted result IDs, not creation timestamps, prove report consumption.
pub(super) fn unconsumed_results(state: &AppState, task_id: &str) -> Result<Vec<String>> {
    state.db.read(|c| {
        let report=get_json(c,"SELECT meta FROM artifact_versions WHERE task_id=? AND kind='report' AND json_extract(meta,'$.requirementVersion')=(SELECT requirement_version FROM tasks WHERE id=?) ORDER BY created_at DESC,rowid DESC LIMIT 1",params![task_id,task_id])?;
        let consumed:Value=report.and_then(|r|serde_json::from_str::<Value>(r["meta"].as_str()?).ok()).unwrap_or_default();
        Ok(get_all_json(c,"SELECT id FROM execution_results WHERE task_id=? AND requirement_version=(SELECT requirement_version FROM tasks WHERE id=?) AND review_state='ACCEPTED' ORDER BY id",params![task_id,task_id])?.into_iter().filter_map(|r| {
            let id=r["id"].as_str()?;
            if consumed["acceptedResultIds"].as_array().is_some_and(|ids|ids.iter().any(|v|v==id)) {None} else {Some(id.to_string())}
        }).collect())
    })
}

/// The existing supervisor retries only a changed saved candidate. Validation
/// has no publication side effects, and publication still rechecks the digest.
pub(super) fn compensate(state: &AppState, id: &ExecIdentity) -> Result<bool> {
    let effective = state
        .scenarios
        .for_task(&id.task_id)
        .map_err(|e| anyhow!(e.message))?
        .ok_or_else(|| anyhow!("scenario missing"))?;
    let drafts=state.db.read(|c|get_all_json(c,"SELECT section_key FROM report_section_drafts WHERE task_id=? AND requirement_version=(SELECT requirement_version FROM tasks WHERE id=?)",params![id.task_id,id.task_id]))?;
    if drafts.is_empty()
        || effective
            .delivery
            .sections
            .iter()
            .any(|s| s.required && !drafts.iter().any(|d| d["section_key"] == s.key))
    {
        return Ok(false);
    }
    let mut args = json!({"useDraft":true,"sections":[],"assessOnly":true});
    // Resolve exactly as render does, to avoid retrying an unchanged failure on
    // every supervisor tick, including across server restarts.
    let sections=state.db.read(|c|get_all_json(c,"SELECT content FROM report_section_drafts WHERE task_id=? AND requirement_version=(SELECT requirement_version FROM tasks WHERE id=?) ORDER BY section_key",params![id.task_id,id.task_id]))?.into_iter().map(|r|serde_json::from_str::<Value>(r["content"].as_str().unwrap_or(""))).collect::<std::result::Result<Vec<_>,_>>()?;
    let identity = snapshot(
        &state.db.read_conn(),
        id,
        &json!({"sections":sections,"_usesDraft":true}),
    )?;
    let prior=state.db.read(|c|get_json(c,"SELECT payload FROM audit_events WHERE task_id=? AND type='report.validation' AND json_extract(payload,'$.candidateDigest')=? ORDER BY seq DESC LIMIT 1",params![id.task_id,identity["candidateDigest"].as_str()]))?;
    let checked = if let Some(row) = prior {
        serde_json::from_str::<Value>(row["payload"].as_str().unwrap_or("{}"))?
    } else {
        render(state, id, &args)?
    };
    if checked["canPublish"] != true {
        return Ok(false);
    }
    if !effective.delivery.auto_compose {
        return Ok(false);
    }
    // A formal task may retain a valid research draft without a futile loop.
    if effective.delivery.completion_target == "formal_decision"
        && checked["decisionBoundary"] == "research_only"
    {
        return Ok(false);
    }
    args["assessOnly"] = json!(false);
    args["expectedCandidateDigest"] = identity["candidateDigest"].clone();
    render(state, id, &args)?;
    Ok(true)
}
