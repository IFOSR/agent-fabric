//! Round intent: one user message is either a question to answer or work that
//! must produce a structured document.
//!
//! The coordinator is still responsible for understanding the request, but the
//! server keeps an executable copy of the decision. A question that was
//! classified as `Answer` cannot silently enter the report pipeline (plan,
//! delegate, document delivery), which is what turned a three-sentence answer
//! into a thirty-minute validation loop.

use crate::auth::ExecIdentity;
use crate::db::get_json;
use crate::models::Actor;
use crate::runtime::AppState;
use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundIntent {
    /// The user asked for a structured document (report, plan, dossier).
    Report,
    /// The user asked a question; deliver an answer, not a document.
    Answer,
    /// Not confident enough to constrain the round; keep legacy behavior.
    Unclear,
}

impl RoundIntent {
    pub fn as_str(self) -> &'static str {
        match self {
            RoundIntent::Report => "report",
            RoundIntent::Answer => "answer",
            RoundIntent::Unclear => "unclear",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "report" => RoundIntent::Report,
            "answer" => RoundIntent::Answer,
            _ => RoundIntent::Unclear,
        }
    }
}

const REPORT_NOUNS: &[&str] = &[
    "报告书",
    "评价报告",
    "分析报告",
    "尽调报告",
    "可研报告",
    "审查报告",
    "研究报告",
    "信用评价",
    "尽职调查",
    "尽调",
    "可研",
    "方案书",
    "研究文档",
    "报告",
];

const GENERATION_VERBS: &[&str] = &[
    "生成", "出具", "撰写", "编写", "写一份", "写个", "做一份", "做个", "形成", "输出",
    "交付", "给我一份", "整理成", "做成", "出一份",
];

const QUESTION_MARKERS: &[&str] = &[
    "是什么", "为什么", "有哪些", "有什么", "多少", "是否", "怎么样", "怎么", "如何", "哪个",
    "哪些", "谁", "哪家",
];

const ANSWER_OPENERS: &[&str] = &[
    "请用", "请简要", "请概括", "请简述", "请列出", "请解释", "请说明", "请比较", "帮我",
    "麻烦", "列出", "概括", "总结", "简述", "解释", "说明", "比较", "简要", "一句话",
];

/// Conservative classifier. It only constrains the round when the request is
/// clearly a question or clearly a document request; everything else stays
/// `Unclear` so the coordinator keeps deciding.
pub fn classify(text: &str) -> RoundIntent {
    let t = text.trim();
    if t.is_empty() {
        return RoundIntent::Unclear;
    }
    let has_report_noun = REPORT_NOUNS.iter().any(|w| t.contains(w));
    let has_generation = GENERATION_VERBS.iter().any(|w| t.contains(w));
    if has_report_noun && (has_generation || t.contains("报告书")) {
        return RoundIntent::Report;
    }
    if has_report_noun && (t.contains("一份") || t.contains("要一份")) {
        return RoundIntent::Report;
    }
    let question = t.ends_with('?')
        || t.ends_with('？')
        || QUESTION_MARKERS.iter().any(|w| t.contains(w))
        || ANSWER_OPENERS.iter().any(|w| t.starts_with(w))
        || (t.contains("用")
            && t.contains("句话")
            && (t.contains("概括") || t.contains("概述") || t.contains("总结")));
    if question {
        return RoundIntent::Answer;
    }
    RoundIntent::Unclear
}

pub fn round_intent(conn: &rusqlite::Connection, task_id: &str) -> Result<RoundIntent> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT round_intent FROM tasks WHERE id=?",
            params![task_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.as_deref().map(RoundIntent::parse).unwrap_or(RoundIntent::Unclear))
}

/// Block report-pipeline tools for an answer round. The audit event records
/// every block so a misclassification is visible and reviewable.
pub fn guard_report_flow(state: &AppState, id: &ExecIdentity, tool: &str) -> Result<()> {
    let intent = round_intent(&state.db.read_conn(), &id.task_id)?;
    if intent != RoundIntent::Answer {
        return Ok(());
    }
    let _ = state.db.write_logged(|tx| {
        tx.audit(
            &id.task_id,
            Some(&id.execution_id),
            Actor::agent(&id.execution_id, &id.role),
            "intent.report_flow_blocked",
            json!({ "tool": tool, "intent": "answer" }),
        )?;
        Ok(())
    });
    bail!(
        "本轮是答疑类请求，不进入报告流：不要调用 {} 规划、委派或交付文档。请直接读取必要材料或计算，然后用 af_deliver(answer) 回答；如果用户实际需要正式报告，请先向用户确认后再继续。",
        tool
    )
}

/// Whether the round was bound to the latest user message. Used by callers that
/// need to explain stale intent after a new request.
pub fn intent_message(conn: &rusqlite::Connection, task_id: &str) -> Result<Option<String>> {
    Ok(get_json(
        conn,
        "SELECT round_intent_message_id AS id FROM tasks WHERE id=?",
        params![task_id],
    )?
    .and_then(|row| row["id"].as_str().map(str::to_string)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_questions_are_answers_not_reports() {
        assert_eq!(
            classify("隆基绿能的核心业务是什么？请用 3 句话概括。"),
            RoundIntent::Answer
        );
        assert_eq!(
            classify("它面临的主要风险有哪些？再简要列 3 条。"),
            RoundIntent::Answer
        );
        assert_eq!(classify("2025 年组件出货量是多少？"), RoundIntent::Answer);
        assert_eq!(classify("请解释一下现金流为什么为负"), RoundIntent::Answer);
    }

    #[test]
    fn document_requests_stay_in_the_report_flow() {
        assert_eq!(
            classify("请生成隆基绿能 2025 年信用评价报告"),
            RoundIntent::Report
        );
        assert_eq!(classify("给我一份完整的尽调报告"), RoundIntent::Report);
        assert_eq!(classify("出具一份行业分析报告书"), RoundIntent::Report);
        assert_eq!(classify("把结论整理成一份报告"), RoundIntent::Report);
    }

    #[test]
    fn unclear_requests_are_not_constrained() {
        assert_eq!(classify("看看这个企业"), RoundIntent::Unclear);
        assert_eq!(classify(""), RoundIntent::Unclear);
        // A question about a report is still a question, not a request to write one.
        assert_eq!(classify("这份报告的主要结论是什么？"), RoundIntent::Answer);
    }

    #[test]
    fn intent_round_trips_through_strings() {
        for intent in [RoundIntent::Report, RoundIntent::Answer, RoundIntent::Unclear] {
            assert_eq!(RoundIntent::parse(intent.as_str()), intent);
        }
    }
}
