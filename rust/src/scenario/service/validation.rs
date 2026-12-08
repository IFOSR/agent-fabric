// Split from `scenario/service.rs` by responsibility (F-16).
use super::*;

impl ScenarioService {

    pub(crate) fn validate_domain_build(&self, editable: &EditableScenario) -> Vec<crate::domain::LintIssue> {
        let roles = editable
            .roles
            .iter()
            .filter(|(_, r)| r.enabled)
            .map(|(id, _)| id.clone())
            .collect();
        let mut issues = crate::domain::lint_resolved(editable, &roles);
        issues.extend(crate::domain::build::validate(editable));
        if let Some(fallback) = editable.build_report.as_ref().and_then(|r| r.plan.fallback_role.as_ref()) {
            if !self.platform_tools().iter().any(|tool| tool == "af.submit_result") {
                issues.push(crate::domain::LintIssue {
                    code: "BUILD_FALLBACK_TOOL_DISABLED".into(), severity: "error".into(),
                    pointer: format!("/roles/{fallback}/tools"),
                    message: "兜底角色所需的 af.submit_result 被平台禁用".into(),
                });
            }
        }
        issues
    }


    pub fn validate(&self, editable: &EditableScenario) -> Value {
        let mut issues: Vec<Value> = Vec::new();
        let mut push = |pointer: &str, code: &str, message: &str, severity: &str| {
            issues.push(json!({
                "pointer": pointer,
                "code": code,
                "message": message,
                "severity": severity,
            }));
        };
        if let Err(error) = crate::domain::adapter::ensure_compatible(&editable.delivery) {
            push("/delivery/decisionPolicy", "DOMAIN_ADAPTER_INCOMPATIBLE", &error.message, "error");
        }
        if editable.schema_version != SCHEMA_VERSION {
            push(
                "/schemaVersion",
                "SCHEMA_VERSION",
                "不支持的配置版本，请重新生成草稿",
                "error",
            );
        }
        if editable.business.name.trim().is_empty() {
            push("/business/name", "MISSING", "缺少业务名称", "error");
        }
        if editable.business.goal.trim().is_empty() {
            push("/business/goal", "MISSING", "缺少业务目标", "error");
        }
        if !editable.roles.contains_key("main") {
            push("/roles/main", "MISSING", "必须存在唯一的主 Agent", "error");
        }
        let profiles: HashSet<String> = self
            .profiles()
            .into_iter()
            .filter_map(|p| p["id"].as_str().map(ToString::to_string))
            .collect();
        let platform: HashSet<String> = self.platform_tools().into_iter().collect();
        let extensions: HashMap<String, String> = self
            .db
            .read(|c| get_all_json(c, "SELECT id, status FROM scenario_extensions", []))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| {
                Some((
                    e["id"].as_str()?.to_string(),
                    e["status"].as_str()?.to_string(),
                ))
            })
            .collect();
        if !matches!(
            editable.delivery.completion_target.as_str(),
            "" | "research" | "formal_decision"
        ) {
            push(
                "/delivery/completionTarget",
                "INVALID",
                "完成目标须为 research 或 formal_decision",
                "error",
            );
        }
        let mut section_keys = HashSet::new();
        for (idx, section) in editable.delivery.sections.iter().enumerate() {
            if section.key.trim().is_empty() {
                push(
                    &format!("/delivery/sections/{idx}/key"),
                    "MISSING",
                    "交付章节 key 不能为空",
                    "error",
                );
            } else if !section_keys.insert(section.key.clone()) {
                push(
                    &format!("/delivery/sections/{idx}/key"),
                    "DUPLICATE",
                    "交付章节 key 重复",
                    "error",
                );
            }
        }
        if editable.delivery.template.trim().is_empty()
            && editable.delivery.sections.is_empty()
            && editable
                .build_report
                .as_ref()
                .is_none_or(|b| b.retained_modules.is_empty())
        {
            push("/delivery", "MISSING", "缺少交付模板或章节定义", "error");
        }
        let mut checkpoint_ids = HashSet::new();
        for (idx, checkpoint) in editable.checkpoints.iter().enumerate() {
            if checkpoint.id.trim().is_empty() || !checkpoint_ids.insert(checkpoint.id.clone()) {
                push(
                    &format!("/checkpoints/{idx}/id"),
                    "DUPLICATE_OR_MISSING",
                    "检查点 ID 必须唯一且非空",
                    "error",
                );
            }
            if checkpoint.question.trim().is_empty() {
                push(
                    &format!("/checkpoints/{idx}/question"),
                    "MISSING",
                    "检查点问题不能为空",
                    "error",
                );
            }
        }
        for (id, role) in &editable.roles {
            let base = format!("/roles/{}", id);
            if id == BUILDER_SCENARIO_ID || id.starts_with("af-") {
                push(
                    &base,
                    "RESERVED_ROLE",
                    "客户配置不能创建 AF 内置维护身份",
                    "error",
                );
            }
            if !valid_role_id(id) {
                push(
                    &base,
                    "INVALID_ID",
                    "角色 ID 只能包含小写字母、数字、下划线和短横线",
                    "error",
                );
            }
            if role.name.trim().is_empty() {
                push(
                    &format!("{}/name", base),
                    "MISSING",
                    "角色名称不能为空",
                    "error",
                );
            }
            if role.prompt.trim().is_empty() {
                push(
                    &format!("{}/prompt", base),
                    "MISSING",
                    "角色 Prompt 不能为空",
                    "error",
                );
            }
            // Specialist-first needs a reviewable responsibility list: without
            // these two fields the runtime catalog can only say “未填写职责”.
            if role.enabled && !role.is_main && id != "main" {
                if role.description.trim().is_empty() {
                    push(
                        &format!("{}/description", base),
                        "ROLE_RESPONSIBILITY_MISSING",
                        "专业角色必须填写职责说明（负责什么、不负责什么），否则主 Agent 无法据此判断是否应委派",
                        "error",
                    );
                }
                if role.when_to_use.trim().is_empty() {
                    push(
                        &format!("{}/whenToUse", base),
                        "ROLE_WHEN_TO_USE_MISSING",
                        "专业角色必须填写适用时机（哪类任务、哪个模块应交给它），否则分工依据不可审查",
                        "error",
                    );
                }
            }
            if id == "main" && !role.enabled {
                push(&base, "MAIN_DISABLED", "主 Agent 必须保持启用", "error");
            }
            if (role.is_main || id == "main")
                && !role.tools.iter().any(|t| t == "af.delegate")
                && editable.roles.len() > 1
            {
                push(
                    &format!("{}/tools", base),
                    "MAIN_ORCHESTRATION",
                    "主 Agent 需要委派工具 af.delegate 才能使用专业角色",
                    "warning",
                );
            }
            for tool in &role.tools {
                if !platform.contains(tool) {
                    let disabled = self
                        .config
                        .policies
                        .disabled_tools
                        .iter()
                        .any(|t| t == tool);
                    let message = if disabled {
                        format!("部署已禁用工具 {}", tool)
                    } else {
                        format!("平台未注册工具 {}", tool)
                    };
                    push(
                        &format!("{}/tools", base),
                        if disabled {
                            "DISABLED_TOOL"
                        } else {
                            "UNKNOWN_TOOL"
                        },
                        &message,
                        if disabled { "warning" } else { "error" },
                    );
                }
            }
            if let Some(profile) = &role.model_profile {
                if !profiles.contains(profile) {
                    push(
                        &format!("{}/modelProfile", base),
                        "UNKNOWN_MODEL",
                        &format!("模型配置 {} 不存在", profile),
                        "error",
                    );
                }
            }
            for (index, binding) in role.skills.iter().enumerate() {
                match extensions.get(&binding.extension_id) {
                    None => push(
                        &format!("{}/skills/{}/extensionId", base, index),
                        "MISSING_EXTENSION",
                        "绑定的 Skill 尚未上传或安装",
                        "error",
                    ),
                    Some(status) if status == "FAILED" || status == "DISABLED" => push(
                        &format!("{}/skills/{}/status", base, index),
                        "EXTENSION_NOT_READY",
                        "绑定的 Skill 当前不可用",
                        "error",
                    ),
                    _ => {}
                }
            }
        }
        // Resolved-level domain lint: the same rule checks as package install, so a
        // draft/apply/edit path cannot introduce a C-level or unparsable rule.
        for issue in self.validate_domain_build(editable) {
            push(&issue.pointer, &issue.code, &issue.message, &issue.severity);
        }
        for issue in crate::scenario::review::validate(editable) {
            push(&issue.pointer, &issue.code, &issue.message, &issue.severity);
        }

        for (idx, knowledge) in editable.knowledge.iter().enumerate() {
            if knowledge.text.trim().is_empty() {
                push(
                    &format!("/knowledge/{}/text", idx),
                    "MISSING",
                    "知识内容为空",
                    "error",
                );
            }
        }
        drop(push);
        let errors = issues
            .iter()
            .filter(|i| i["severity"].as_str() == Some("error"))
            .count();
        json!({
            "ok": errors == 0,
            "errorCount": errors,
            "warningCount": issues.len() - errors,
            "issues": issues,
        })
    }

    /* ---------------------------------------------------------------- *
     * drafts
     * ---------------------------------------------------------------- */

}
