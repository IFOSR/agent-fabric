//! AF built-in scenario understanding and maintenance capability.
//!
//! In real mode a Pi execution drives the conversation with the tools declared
//! in `service::builder_tool_names()`. In simulated mode a deterministic turn
//! engine performs the same state transitions through the same service so the
//! product loop can be tested without a model. Both paths persist drafts,
//! sources, previews and applications identically.

use crate::db::{new_id, now_iso};
use crate::error::ApiResult;
use crate::scenario::schema::*;
use crate::scenario::service::{compute_gaps, render_template_from_sections, ApplyCommand};
use crate::scenario::sources;
use crate::scenario::ScenarioService;
use crate::simulation::AppState;
use rusqlite::params;
use serde_json::{json, Value};

const ROLE_HINTS: &[(&str, &str, &str, &str)] = &[
    (
        "compliance",
        "合规与法务 Agent",
        "检查资格、强制条款、合同条款与废标风险，给出明确条款依据。",
        "涉及法律条款、资格条件、合规审查或合同风险时",
    ),
    (
        "technical",
        "技术响应 Agent",
        "整理技术需求、点对点响应、技术参数偏离和需澄清问题。",
        "需要编写或核对技术方案与技术响应时",
    ),
    (
        "commercial",
        "商务响应 Agent",
        "整理商务条款、报价口径、付款与交付条件，标注待确认事项。",
        "需要处理商务条款、报价和交付约定时",
    ),
    (
        "financial",
        "财务分析 Agent",
        "核验财务数据、成本构成与预算口径，保留计算依据。",
        "涉及财务数据、成本、预算或测算时",
    ),
    (
        "risk",
        "风险审查 Agent",
        "识别执行风险、履约风险、材料缺口和需要人工确认的事项。",
        "需要独立复核风险与缺口时",
    ),
    (
        "industry",
        "行业研究 Agent",
        "整理行业背景、竞争格局与市场口径，禁止编造统计数据。",
        "任务需要行业或市场背景分析时",
    ),
    (
        "company",
        "主体调查 Agent",
        "调查主体资格、股权、资质、关联方与履约能力。",
        "需要核验企业主体与资质时",
    ),
];

fn hint_keywords(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let lower = text.to_lowercase();
    let mapping: [(usize, &[&str]); 7] = [
        (0, &["合规", "法务", "法律", "合同", "条款", "废标"]),
        (1, &["技术", "方案", "参数", "响应文件", "技术响应"]),
        (2, &["商务", "报价", "价格", "付款", "交付条件"]),
        (3, &["财务", "成本", "预算", "测算"]),
        (4, &["风险", "履约", "审查", "缺口"]),
        (5, &["行业", "市场", "竞争"]),
        (6, &["主体", "资质", "股权", "公司", "关联方"]),
    ];
    for (index, words) in mapping {
        if words.iter().any(|w| lower.contains(w)) {
            found.push(index);
        }
    }
    found
}

pub fn is_apply_intent(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.contains("不要应用") || t.contains("先不应用") || t.contains("别应用") {
        return false;
    }
    t.chars().count() < 40
        && [
            "确认应用",
            "确认启用",
            "应用配置",
            "启用配置",
            "就按这个启用",
            "确认并启用",
            "apply",
        ]
        .iter()
        .any(|k| t.to_lowercase().contains(k))
}

pub fn is_preview_intent(text: &str) -> bool {
    let t = text.trim();
    ["预览", "看看生成", "查看草稿", "看下草稿", "生成看看", "先看看"]
        .iter()
        .any(|k| t.contains(k))
}

fn latest_user_texts(state: &AppState, task_id: &str) -> Vec<String> {
    state
        .db
        .read(|c| {
            crate::db::get_all_json(
                c,
                "SELECT content FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at, rowid",
                params![task_id],
            )
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| m["content"].as_str().map(ToString::to_string))
        .collect()
}

pub fn assistant_message(state: &AppState, task_id: &str, content: &str) -> ApiResult<()> {
    let row = state
        .db
        .read(|c| {
            crate::db::get_json(
                c,
                "SELECT id, session_id FROM executions WHERE task_id=? AND role='main' ORDER BY created_at DESC LIMIT 1",
                params![task_id],
            )
        })
        .ok()
        .flatten();
    let execution_id = row
        .as_ref()
        .and_then(|r| r["id"].as_str().map(ToString::to_string));
    let session_id = row
        .as_ref()
        .and_then(|r| r["session_id"].as_str().map(ToString::to_string));
    let message_id = new_id("msg");
    state.db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO messages (id,task_id,session_id,execution_id,sender,role,content,client_message_id,created_at)
             VALUES (?,?,?,?, 'assistant','af',?,NULL,?)",
            params![
                message_id,
                task_id,
                session_id.unwrap_or_default(),
                execution_id,
                content,
                now_iso()
            ],
        )?;
        tx.audit(
            task_id,
            None,
            crate::models::Actor::af(),
            "message.assistant",
            json!({ "chars": content.chars().count(), "presentedAs": "AF" }),
        )?;
        Ok(())
    })?;
    Ok(())
}

fn bullet(items: &[String]) -> String {
    if items.is_empty() {
        "（暂无）".into()
    } else {
        items
            .iter()
            .map(|i| format!("- {}", i))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn summarize_name(goal: &str, fallback: &str) -> String {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    let punctuated = trimmed
        .split(['，', '。', '；', ',', ';', '\n'])
        .map(str::trim)
        .find(|part| part.chars().count() >= 4)
        .unwrap_or(trimmed);
    let mut name = punctuated.to_string();
    for prefix in [
        "我们准备", "我们计划", "我们希望", "我们做", "我们想", "我们", "我想", "希望", "想要", "帮我", "请",
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            name = rest.trim().to_string();
            break;
        }
    }
    for prefix in ["做", "开展", "进行"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            name = rest.trim().to_string();
            break;
        }
    }
    let name: String = name.chars().take(18).collect();
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

fn domain(text: &str) -> &'static str {
    let t = text.to_lowercase();
    if t.contains("投标") || t.contains("招标") || t.contains("标书") || t.contains("响应文件") {
        "tender"
    } else if t.contains("信贷") || t.contains("授信") || t.contains("调查") {
        "credit"
    } else {
        "generic"
    }
}

fn delivery_for(domain: &str) -> DeliveryDef {
    let (summary, sections): (&str, Vec<(&str, &str, &str)>) = match domain {
        "tender" => (
            "输出可复核的投标响应初稿，按章节标注依据与待确认事项",
            vec![
                ("technical", "技术响应", "逐条响应技术需求，列出偏离项与澄清问题"),
                ("commercial", "商务响应", "整理商务条款、交付与付款条件"),
                ("compliance", "合规审查", "核对资格条件、强制条款与废标风险"),
                ("deviation", "偏离清单", "列出正偏离、负偏离和无法响应的条目"),
                ("price", "报价说明", "仅使用任务材料中的报价口径，缺失时标注待确认"),
            ],
        ),
        "credit" => (
            "输出可复核的调查报告，结论必须带证据或标注待确认",
            vec![
                ("company", "主体与治理", "核验主体资格、股权和实际控制人"),
                ("financial", "财务与偿债", "核验财务口径、现金流和偿债能力"),
                ("risk", "风险与合规", "整理诉讼、处罚、舆情和合规缺口"),
                ("recommendation", "结论与建议", "给出有依据的结论与后续动作"),
                ("missing", "待核实事项", "列出缺失材料与需要人工确认的事项"),
            ],
        ),
        _ => (
            "按业务目标输出结构化交付物，保留依据与缺口",
            vec![
                ("summary", "结论摘要", "用可复核的事实概括处理结果"),
                ("findings", "主要发现", "逐条列出发现与依据"),
                ("risks", "风险与缺口", "列出风险和仍待确认的信息"),
                ("next_steps", "后续动作", "给出下一步建议和负责人"),
            ],
        ),
    };
    DeliveryDef {
        summary: summary.into(),
        template: render_template_from_sections(&DeliveryDef {
            sections: sections
                .iter()
                .map(|(key, title, req)| DeliverySectionDef {
                    key: key.to_string(),
                    title: title.to_string(),
                    requirement: req.to_string(),
                })
                .collect(),
            ..Default::default()
        }),
        sections: sections
            .into_iter()
            .map(|(key, title, requirement)| DeliverySectionDef {
                key: key.into(),
                title: title.into(),
                requirement: requirement.into(),
            })
            .collect(),
        evidence_required: true,
    }
}

fn role_prompt(role_id: &str, name: &str, description: &str, business_goal: &str) -> String {
    format!(
        "你是业务团队中的「{}」。\n\n## 职责\n{}\n\n## 当前业务目标\n{}\n\n## 工作方法\n\
1. 先读取任务目标、材料和共享事实，确认本次委派范围；缺少关键信息时用 af_ask_user 询问。\n\
2. 所有结论必须能追溯到材料或可核验来源；无法核验的内容标注「待确认」，禁止编造数据、法条或案例。\n\
3. 只处理和本角色职责相关的范围，不擅自扩大结论；发现跨范围问题时写入 unresolved 交给主 Agent。\n\
4. 完成后用 af_submit_result 提交结构化结论、依据和未解决事项。\n\n\
角色标识：{}",
        name, description, business_goal, role_id
    )
}

fn ensure_role(editable: &mut EditableScenario, index: usize, goal: &str) -> String {
    let (id, name, description, when) = ROLE_HINTS[index];
    if let Some(existing) = editable.roles.get_mut(id) {
        if !existing.enabled {
            existing.enabled = true;
        }
        if existing.description.trim().is_empty() {
            existing.description = description.into();
        }
        if existing.prompt.trim().is_empty() {
            existing.prompt = role_prompt(id, name, description, goal);
        }
        return id.to_string();
    }
    editable.roles.insert(
        id.to_string(),
        RoleDef {
            name: name.into(),
            description: description.into(),
            when_to_use: when.into(),
            enabled: true,
            prompt: role_prompt(id, name, description, goal),
            skills: Vec::new(),
            tools: default_specialist_tools(),
            model_profile: None,
            is_main: false,
        },
    );
    editable.mark_source(&format!("/roles/{}", id), "generated", None, false);
    id.to_string()
}

/// Apply conversation understanding onto the draft definition. This is
/// intentionally conservative: it only adds what the user explicitly described
/// (or clearly implied with role keywords) and keeps unknowns as gaps.
pub fn derive_definition(editable: &mut EditableScenario, texts: &[String]) -> Vec<String> {
    let combined = texts.join("\n");
    if editable.business.goal.trim().is_empty() {
        if let Some(first) = texts.iter().find(|t| t.trim().chars().count() >= 4) {
            editable.business.goal = first.trim().to_string();
            editable.mark_source("/business/goal", "message", None, false);
        }
    }
    if editable.business.name.trim().is_empty() && !editable.business.goal.trim().is_empty() {
        editable.business.name = summarize_name(&editable.business.goal, "业务协作");
        editable.mark_source("/business/name", "generated", None, false);
    }
    let dom = domain(&combined);
    let delivery_pointer = "/delivery/template";
    let template_conflicts_with_domain = (dom == "tender"
        && (editable.delivery.template.contains("授信") || editable.delivery.template.contains("信贷")))
        || (dom == "credit" && editable.delivery.template.contains("投标"));
    if (editable.delivery.template.trim().is_empty() || template_conflicts_with_domain)
        && !editable.is_manual(delivery_pointer)
    {
        editable.delivery = delivery_for(dom);
        editable.mark_source(delivery_pointer, "generated", None, false);
    }
    let latest_text = texts.last().cloned().unwrap_or_default();
    let lower_latest = latest_text.to_lowercase();
    if (lower_latest.contains("markdown") || lower_latest.contains("文档格式"))
        && editable.business.deliverables.trim().is_empty()
    {
        editable.business.deliverables = "Markdown 格式的结构化交付文档".into();
        editable.mark_source("/business/deliverables", "message", None, false);
    }
    if (latest_text.contains("材料为准") || latest_text.contains("不要从网上") || latest_text.contains("不需要联网"))
        && editable.business.out_of_scope.trim().is_empty()
    {
        editable.business.out_of_scope = latest_text.trim().to_string();
        editable.mark_source("/business/outOfScope", "message", None, false);
    }
    if latest_text.contains("人工确认") {
        if editable.checkpoints.is_empty() {
            editable.checkpoints.push(CheckpointDef {
                id: "final_review".into(),
                title: "交付前人工确认".into(),
                question: latest_text.trim().to_string(),
                options: vec!["确认".into(), "先出草稿并标注待确认".into()],
                fact_key: "final_review".into(),
                required: true,
            });
        } else if let Some(checkpoint) = editable.checkpoints.first_mut() {
            if !checkpoint.question.contains("人工确认") {
                checkpoint.question = format!("{}；{}", checkpoint.question, latest_text.trim());
            }
        }
    }
    if editable.checkpoints.is_empty() {
        editable.checkpoints.push(CheckpointDef {
            id: "final_review".into(),
            title: "交付前人工确认".into(),
            question: "交付前需要人工确认哪些口径、金额或对外承诺？".into(),
            options: vec!["全部确认".into(), "先按草稿输出，标注待确认".into()],
            fact_key: "final_review".into(),
            required: true,
        });
    }
    // Only add roles for the current instruction when it is clearly a role
    // change; otherwise accumulate the roles implied by the whole conversation.
    let latest = texts.last().cloned().unwrap_or_default();
    let explicit_role_change = ["新增", "增加", "加一个", "独立成", "拆成", "创建"]
        .iter()
        .any(|k| latest.contains(k));
    let source_text = if explicit_role_change {
        latest.as_str()
    } else {
        combined.as_str()
    };
    let mut added = Vec::new();
    let goal = editable.business.goal.clone();
    for index in hint_keywords(source_text) {
        let id = ensure_role(editable, index, &goal);
        if !added.contains(&id) {
            added.push(id);
        }
    }
    // A manual prompt adjustment targeting an existing role.
    if (latest.contains("修改") || latest.contains("改成") || latest.contains("调整"))
        && !explicit_role_change
    {
        let matched = hint_keywords(&latest);
        if let Some(index) = matched.first() {
            let id = ROLE_HINTS[*index].0;
            let pointer = format!("/roles/{}/prompt", id);
            let manual = editable.is_manual(&pointer);
            if !manual {
                let supplement = format!("\n\n## 用户补充要求（来自维护对话）\n{}", latest.trim());
                if let Some(role) = editable.roles.get_mut(id) {
                    role.prompt.push_str(&supplement);
                }
                editable.mark_source(&pointer, "message", None, false);
            }
        }
    }
    let validation = json!({});
    editable.gaps = compute_gaps(editable, &validation);
    added
}

fn understanding_reply(editable: &EditableScenario, draft_seq: i64, applied: bool) -> String {
    let roles: Vec<String> = editable
        .roles
        .iter()
        .filter(|(id, r)| *id != "main" && r.enabled)
        .map(|(_, r)| r.name.clone())
        .collect();
    let mut out = String::new();
    out.push_str(if applied {
        "已按你看到的预览应用为新配置。新创建的业务任务会使用这份配置；已有任务保持原定义。\n\n"
    } else {
        "我已把这次说明整理进草稿。草稿不会生效，确认应用后才用于新任务。\n\n"
    });
    out.push_str(&format!(
        "**业务理解**\n- 名称：{}\n- 目标：{}\n\n**团队分工**\n{}\n\n",
        if editable.business.name.is_empty() {
            "待补充"
        } else {
            &editable.business.name
        },
        if editable.business.goal.is_empty() {
            "待补充"
        } else {
            &editable.business.goal
        },
        bullet(&roles)
    ));
    if !editable.delivery.sections.is_empty() {
        out.push_str("**交付结构**\n");
        out.push_str(
            &editable
                .delivery
                .sections
                .iter()
                .map(|s| format!("- {}", s.title))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        out.push_str("\n\n");
    }
    out.push_str(&format!(
        "**仍需确认**\n{}\n\n",
        bullet(&editable.gaps.iter().take(4).cloned().collect::<Vec<_>>())
    ));
    if applied {
        out.push_str("你现在可以新建业务任务，或继续补充资料和调整角色。");
    } else {
        out.push_str(&format!(
            "当前草稿 seq={}。你可以继续补充，或说“预览一下”查看完整内容；确认无误后说“确认应用”。",
            draft_seq
        ));
    }
    out
}

pub fn run_deterministic_turn(
    state: &AppState,
    task_id: &str,
    actor_id: &str,
    content: &str,
    message_id: &str,
) -> ApiResult<Value> {
    let scenario_service: &ScenarioService = &state.scenarios;
    let draft = scenario_service.create_draft(actor_id, true)?;
    let draft_id = draft["id"].as_str().unwrap_or("").to_string();
    let seq = draft["seq"].as_i64().unwrap_or(0);
    let mut editable = scenario_service.editable_from_draft(&draft_id)?;
    sources::sync_knowledge(scenario_service, &mut editable)?;
    let texts = latest_user_texts(state, task_id);

    if is_apply_intent(content) {
        // If the user asked to apply, first fold their latest instruction into
        // the draft (unless the message is purely an apply command).
        scenario_service.save_draft(&draft_id, &editable, seq, "EDITING")?;
        let preview = scenario_service.preview(&draft_id)?;
        let validation = preview["validation"].clone();
        if !preview["applicable"].as_bool().unwrap_or(false) {
            let issues: Vec<String> = validation["issues"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|i| i["severity"].as_str() == Some("error"))
                        .filter_map(|i| i["message"].as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let reply = format!(
                "还差一些必要信息，暂时不能应用：\n{}\n\n你可以补充说明，或在预览中直接修改。",
                bullet(&issues)
            );
            assistant_message(state, task_id, &reply)?;
            return Ok(json!({ "reply": reply, "applied": false, "draftId": draft_id, "seq": preview["draftSeq"] }));
        }
        let preview_digest = preview["previewDigest"].as_str().unwrap_or("").to_string();
        let seq_now = preview["draftSeq"].as_i64().unwrap_or(0);
        scenario_service.authorize_apply(
            &draft_id,
            seq_now,
            &preview_digest,
            actor_id,
            "message",
            Some(message_id),
        )?;
        let applied = scenario_service.apply(ApplyCommand {
            draft_id: draft_id.clone(),
            expected_seq: seq_now,
            preview_digest: Some(preview_digest),
            actor_id: actor_id.to_string(),
            source: "message".into(),
            source_ref: Some(message_id.to_string()),
            idempotency_key: Some(format!("msg:{}", message_id)),
        })?;
        let reply = understanding_reply(&editable, seq_now, true);
        assistant_message(state, task_id, &reply)?;
        return Ok(json!({
            "applied": true,
            "draftId": draft_id,
            "revision": applied,
            "reply": reply,
        }));
    }

    if !is_preview_intent(content) {
        let added = derive_definition(&mut editable, &texts);
        let _ = added;
        sources::sync_knowledge(scenario_service, &mut editable)?;
        let validation = scenario_service.validate(&editable);
        editable.gaps = compute_gaps(&editable, &validation);
        let saved = scenario_service.save_draft(
            &draft_id,
            &editable,
            seq,
            if validation["ok"].as_bool().unwrap_or(false) {
                "READY_TO_APPLY"
            } else {
                "EDITING"
            },
        )?;
        state.db.write(|tx| {
            tx.audit(
                task_id,
                None,
                crate::models::Actor::user(actor_id),
                "scenario.draft_patched",
                json!({
                    "draftId": draft_id,
                    "draftSeq": saved["seq"],
                    "messageId": message_id,
                    "source": "conversation",
                }),
            )?;
            Ok(())
        })?;
        let reply = understanding_reply(&editable, saved["seq"].as_i64().unwrap_or(0), false);
        assistant_message(state, task_id, &reply)?;
        return Ok(json!({
            "applied": false,
            "draftId": draft_id,
            "seq": saved["seq"],
            "reply": reply,
            "gaps": editable.gaps,
        }));
    }

    // Preview intent: never change the applied configuration.
    let preview = scenario_service.preview(&draft_id)?;
    let reply = format!(
        "{}\n\n预览不会生效。请在上方预览中逐项查看业务定义、角色 Prompt、工具状态和交付模板；需要调整可以直接修改，确认后再说“确认应用”。",
        understanding_reply(&editable, preview["draftSeq"].as_i64().unwrap_or(0), false)
    );
    assistant_message(state, task_id, &reply)?;
    Ok(json!({
        "applied": false,
        "draftId": draft_id,
        "seq": preview["draftSeq"],
        "reply": reply,
        "preview": preview,
    }))
}
