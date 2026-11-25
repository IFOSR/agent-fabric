//! Reader-facing chat text uses the same frozen facts as delivery. Raw messages
//! remain intact for audit; neither live findings nor later editions fill gaps.
use crate::db::{get_all_json, get_json};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::Value;

fn bound_claims(conn: &Connection, task: &str, message: &Value) -> Result<Vec<Value>> {
    let execution = message["executionId"].as_str().unwrap_or("");
    let at = message["createdAt"].as_str().unwrap_or("");
    let request = get_json(conn,
        "SELECT id,created_at FROM messages WHERE task_id=? AND sender='user' AND created_at<=?
         AND (created_at<? OR rowid<COALESCE((SELECT rowid FROM messages WHERE task_id=? AND id=?),9223372036854775807))
         ORDER BY created_at DESC,rowid DESC LIMIT 1",
        params![task,at,at,task,message["id"].as_str().unwrap_or("")])?;
    let since = request.as_ref().and_then(|r|r["created_at"].as_str()).unwrap_or("");
    let mut results = Vec::new();
    if message["role"] == "main" {
        let delivery = get_json(conn,
            "SELECT snapshot,result_refs FROM deliverables WHERE task_id=? AND created_by_execution_id=?
             AND created_at>=? AND created_at<=? ORDER BY created_at DESC,rowid DESC LIMIT 1",
            params![task,execution,since,at])?;
        if let Some(delivery) = delivery {
            let snapshot: Value = serde_json::from_str(delivery["snapshot"].as_str().unwrap_or("{}"))?;
            if snapshot["sourceMessageId"].is_string()
                && request.as_ref().map(|r|&r["id"]) != Some(&snapshot["sourceMessageId"]) {
                return Ok(Vec::new());
            }
            let refs: Vec<Value> = serde_json::from_str(delivery["result_refs"].as_str().unwrap_or("[]"))?;
            for reference in refs {
                if let Some(row) = get_json(conn,
                    "SELECT * FROM execution_results WHERE task_id=? AND id=? AND created_at<=?",
                    params![task,reference["resultId"].as_str().unwrap_or(""),at])? {
                    // A corrupted association must not silently render another edition.
                    if reference["version"].is_number() && reference["version"] != row["version"] { continue; }
                    results.push(row);
                }
            }
        }
    } else {
        results = get_all_json(conn,
            "SELECT * FROM execution_results WHERE task_id=? AND execution_id=? AND created_at>=? AND created_at<=?
             ORDER BY created_at DESC,rowid DESC LIMIT 1",params![task,execution,since,at])?;
    }
    let mut claims = Vec::new();
    for row in results {
        if let Some(candidate) = crate::real::frozen_result_for_read(conn, task, &row)? {
            for finding in candidate["findings"].as_array().into_iter().flatten() {
                for claim in finding["claims"].as_array().into_iter().flatten() {
                    let mut claim = claim.clone();
                    claim["_reportFindingId"] = finding["id"].clone();
                    claims.push(claim);
                }
            }
        }
    }
    Ok(claims)
}

fn readable_text(text: &str, claims: &[Value], streaming: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    const PREFIX: &str = "{{claim:";
    while let Some(start) = rest.find(PREFIX) {
        out.push_str(&rest[..start]);
        let after = &rest[start + PREFIX.len()..];
        let Some(end) = after.find("}}") else {
            if !streaming { out.push_str("（数据引用不完整，暂无法展示）"); }
            return out;
        };
        // Include the following unit in the existing renderer so percentages
        // and currency never acquire duplicate units.
        let suffix = &after[end + 2..];
        let next = suffix.find(PREFIX).unwrap_or(suffix.len());
        let span = format!("{}{}", &rest[start..start + PREFIX.len() + end + 2], &suffix[..next]);
        match crate::report::render_claim_text(&span, claims) {
            Ok(rendered) => out.push_str(&rendered),
            Err(_) => {
                out.push_str("（该数据缺少唯一的已核实依据，暂无法展示）");
                out.push_str(&suffix[..next]);
            }
        }
        rest = &suffix[next..];
    }
    out.push_str(rest);
    {
        // A stream may split even the opening marker. Hold it until it can be
        // classified; the next update contains the complete accumulated text.
        let minimum = if streaming { 1 } else { 2 };
        for length in (minimum..PREFIX.len()).rev() {
            if out.ends_with(&PREFIX[..length]) {
                out.truncate(out.len() - length);
                if !streaming { out.push_str("（数据引用不完整，暂无法展示）"); }
                break;
            }
        }
    }
    out
}

pub(crate) fn project_message(conn: &Connection, task: &str, message: &mut Value) {
    if message["sender"] != "assistant" { return; }
    let text = message["content"].as_str().unwrap_or("");
    if !text.contains("{{") && !text.ends_with('{') { return; }
    let claims = bound_claims(conn, task, message).unwrap_or_default();
    message["content"] = Value::String(readable_text(text, &claims, message["streamState"] == "streaming"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chat_values_preserve_units_and_scope_and_never_guess() {
        let claims = vec![json!({"metric":"share","value":25.5,"unit":"percent","period":"2025","scope":"A"}),
            json!({"metric":"share","value":40,"unit":"percent","period":"2025","scope":"B"})];
        let text = readable_text("占比 {{claim:share@2025#A}}%，另一项 {{claim:share@2025#B}}%。", &claims, false);
        assert_eq!(text, "占比 25.5%，另一项 40%。");
        for raw in ["占比 {{claim:share}}", "数值 {{claim:missing}}", "数值 {{claim:share", "数值 {{cl"] {
            let rendered = readable_text(raw, &claims, false);
            assert!(!rendered.contains("{{"));
            assert!(rendered.contains("暂无法展示"));
        }
    }

    #[test]
    fn every_stream_split_hides_unfinished_reference() {
        let text = "数值 {{claim:sample@2025#合并}}";
        let claims = vec![json!({"metric":"sample","value":12,"unit":"days","period":"2025","scope":"合并"})];
        for end in text.char_indices().map(|(i,_)|i).chain([text.len()]) {
            let shown = readable_text(&text[..end], &claims, true);
            assert!(!shown.contains('{'), "partial marker leaked: {shown}");
            assert!(!shown.contains("sample"));
        }
        assert_eq!(readable_text(text, &claims, false), "数值 12天");
    }
}
