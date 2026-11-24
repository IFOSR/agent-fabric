//! AF built-in scenario understanding and maintenance capability.
//!
//! In real mode a Pi execution drives the conversation with the tools declared
//! in `service::builder_tool_names()`. The builder never fabricates business
//! engine performs the same state transitions through the same service so the
//! product loop can be tested without a model. Both paths persist drafts,
//! sources, previews and applications identically.

use crate::db::{new_id, now_iso};
use crate::error::ApiResult;
use crate::runtime::AppState;
use crate::scenario::schema::*;
use crate::scenario::service::compute_gaps;
use rusqlite::params;
use serde_json::json;

pub fn is_apply_intent(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.contains("不要应用") || t.contains("先不应用") || t.contains("别应用")
    {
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
    [
        "预览",
        "看看生成",
        "查看草稿",
        "看下草稿",
        "生成看看",
        "先看看",
    ]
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
        "我们准备",
        "我们计划",
        "我们希望",
        "我们做",
        "我们想",
        "我们",
        "我想",
        "希望",
        "想要",
        "帮我",
        "请",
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
    let (id, name, description, when) = crate::domain::adapter::active().role_hints()[index];
    if let Some(existing) = editable.roles.get_mut(id) {
        if !existing.enabled {
            existing.enabled = true;
        }
        if existing.description.trim().is_empty() {
            existing.description = description.into();
        }
        if existing.when_to_use.trim().is_empty() {
            existing.when_to_use = when.into();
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
    // A compiled package owns roles, standards and templates. Keyword-based
    // legacy scaffolding must not create a competing business definition.
    if editable.build_report.is_some() {
        return Vec::new();
    }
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
    let dom = crate::domain::adapter::active().domain(&combined);
    let delivery_pointer = "/delivery/template";
    let template_conflicts_with_domain = crate::domain::adapter::active().template_conflicts(dom, &editable.delivery.template);
    if (editable.delivery.template.trim().is_empty() || template_conflicts_with_domain)
        && !editable.is_manual(delivery_pointer)
    {
        editable.delivery = crate::domain::adapter::active().delivery_for(dom);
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
    if (latest_text.contains("材料为准")
        || latest_text.contains("不要从网上")
        || latest_text.contains("不需要联网"))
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
    for index in crate::domain::adapter::active().hint_keywords(source_text) {
        let id = ensure_role(editable, index, &goal);
        if !added.contains(&id) {
            added.push(id);
        }
    }
    // A manual prompt adjustment targeting an existing role.
    if (latest.contains("修改") || latest.contains("改成") || latest.contains("调整"))
        && !explicit_role_change
    {
        let matched = crate::domain::adapter::active().hint_keywords(&latest);
        if let Some(index) = matched.first() {
            let id = crate::domain::adapter::active().role_hints()[*index].0;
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
