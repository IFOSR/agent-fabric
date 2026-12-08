// Split from `scenario/service.rs` (F-16).
use super::*;


impl ResolvedModel {
    pub(crate) fn model_profile_id(&self) -> String {
        self.profile_id.clone()
    }
}

pub(crate) fn effective_role_from_def(id: &str, role: &RoleDef) -> EffectiveRole {
    EffectiveRole {
        id: id.to_string(),
        name: role.name.clone(),
        description: role.description.clone(),
        when_to_use: role.when_to_use.clone(),
        enabled: role.enabled,
        is_main: id == "main" || role.is_main,
        prompt: role.prompt.clone(),
        prompt_digest: digest_text(&role.prompt),
        skills: Vec::new(),
        requested_tools: role.tools.clone(),
        tools: role.tools.clone(),
        model: None,
    }
}

pub(crate) fn legacy_effective_from_manifest(
    scenario_id: &str,
    digest: &str,
    manifest: &Value,
) -> EffectiveScenario {
    let mut effective = EffectiveScenario {
        build_report: None,
        schema_version: 1,
        scenario_id: scenario_id.to_string(),
        revision_id: format!("legacy_{}", &digest[..digest.len().min(12)]),
        digest: digest.to_string(),
        business: BusinessDef {
            name: manifest
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(scenario_id)
                .to_string(),
            goal: manifest
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("历史任务场景定义")
                .to_string(),
            ..Default::default()
        },
        roles: BTreeMap::new(),
        knowledge: Vec::new(),
        delivery: DeliveryDef::default(),
        checkpoints: manifest
            .get("checkpoints")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        plugins: Vec::new(),
        gaps: vec!["历史任务快照，无完整有效定义".into()],
        role_catalog: String::new(),
        warnings: vec!["历史任务使用旧快照定义重建，仅用于恢复与回溯".into()],
        created_at: now_iso(),
        rules: Vec::new(),
        domain_packages: Vec::new(),
        rag_corpus_id: manifest
            .get("ragCorpusId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        authority: Default::default(),
        conventions: Default::default(),
    };
    if let Some(roles) = manifest.get("roles").and_then(Value::as_object) {
        for (id, role) in roles {
            let empty_tools: Vec<String> = Vec::new();
            effective.roles.insert(
                id.clone(),
                EffectiveRole {
                    id: id.clone(),
                    name: role["name"].as_str().unwrap_or(id).to_string(),
                    description: role["description"].as_str().unwrap_or("").to_string(),
                    when_to_use: role["whenToUse"].as_str().unwrap_or("").to_string(),
                    enabled: role["enabled"].as_bool().unwrap_or(true),
                    is_main: id == "main" || role["isMain"].as_bool().unwrap_or(false),
                    prompt: String::new(),
                    prompt_digest: String::new(),
                    skills: Vec::new(),
                    requested_tools: role["tools"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>(),
                    tools: role["tools"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or(empty_tools),
                    model: None,
                },
            );
        }
    }
    effective.role_catalog = effective.role_catalog_text();
    effective
}

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect::<String>() + "…"
    }
}

pub fn snapshot_id_for(digest: &str) -> String {
    format!("scn_{}", &digest[..digest.len().min(16)])
}

pub fn sanitize_id(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '-' || ch == '_' {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "local".into()
    } else {
        trimmed
    }
}

pub(crate) fn valid_role_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub(crate) fn write_if_changed(path: &Path, content: &str) -> ApiResult<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    std::fs::write(path, content).map_err(ApiError::from)
}

pub fn builder_tool_names() -> Vec<String> {
    [
        "af.ask_user",
        "af.progress",
        "af.scenario_read",
        "af.scenario_source_list",
        "af.scenario_source_read",
        "af.scenario_propose",
        "af.scenario_validate",
        "af.scenario_diff",
        "af.scenario_apply",
        "af.extension_inspect",
        "af.extension_bind",
        "af.skill_read",
        "af.material_list",
        "af.material_read",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub(crate) const BUILDER_PROMPT: &str = r#"你是 AF 内置的场景理解与维护能力。对用户统一表现为 AF 本身，不要介绍自己是某个独立 Agent，也不要让用户选择或切换场景。

工作方式：
- 从用户当前描述出发，每轮只追问少量关键信息：业务目标 → 输入输出 → 工作步骤与角色 → 必须遵守的规则与人工确认 → 交付样式。已知信息不重复询问。
- 不要求用户上传文件。材料只是可选补充。
- 区分“用户描述、资料中明确、用户已确认、AI 建议、仍待确认”，不要把建议写成行业事实，也不要编造资料出处。
- 用 af.scenario_read 读取当前配置与草稿；用 af.scenario_propose 提交带 baseRevision/draftSeq/来源的结构化 patch；用 af.scenario_validate 检查；用 af.scenario_diff 展示差异。
- 构建中每个待裁定问题都要说明涉及的条目或字段、当前值或原文、缺失或冲突的具体条件、来源位置，以及用户需决定什么。多项缺口逐项列出；构建问题的 findings 分别记录 subject、observation、question、source。没有原文时说明需要哪份资料，不编造数值或出处。先展示问题，再让用户选择口径或填写正确内容，不要求另写修订说明。引导到设置 → 领域资产 → 构建与校验，采用并校验后才能保存新版本。
- 修订只进入草稿；再次校验通过后才能保存正式版本。既有任务使用的运行快照不可编辑，问题出处、修改内容、确认人及依据必须随新版本保留。
- 预览（af.scenario_read 或回复中的说明）不等于生效。只有服务端校验通过、且存在用户对当前预览的明确授权时，才可以调用 af.scenario_apply；绝不能凭自己声称用户已同意。
- 用户要求修改某段 Prompt、职责或新增角色时，按明确范围修改，不要整份重写；人工维护字段不能被重新生成静默覆盖。
- 上传资料、安装 Skill、绑定扩展都先形成建议；未安装或缺少连接的扩展不能描述为已可用。
- 用中文、简洁、结构化地回复，并始终说明：当前是草稿还是已生效配置、还缺什么、下一步可以做什么。
"#;

pub(crate) fn flatten_revision_value(value: &Value, path: &str, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if path.is_empty() && matches!(key.as_str(), "schemaVersion" | "fieldSources" | "buildReport") {
                    continue;
                }
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}/{key}")
                };
                flatten_revision_value(value, &child, out);
            }
        }
        Value::Array(items) if items.iter().all(Value::is_object) => {
            for (index, item) in items.iter().enumerate() {
                let stable_id = ["id", "key", "extensionId", "pluginId"]
                    .iter()
                    .find_map(|key| item.get(*key).and_then(Value::as_str));
                let segment = stable_id
                    .map(|id| format!("[{id}]"))
                    .unwrap_or_else(|| format!("[{index}]"));
                let child = if path.is_empty() {
                    segment
                } else {
                    format!("{path}/{segment}")
                };
                flatten_revision_value(item, &child, out);
            }
        }
        _ if !path.is_empty() => {
            out.insert(path.to_string(), value.clone());
        }
        _ => {}
    }
}

pub(crate) fn revision_diff_label(path: &str, current: &Value) -> String {
    let field_labels = [
        ("business", "业务定义"),
        ("name", "名称"),
        ("id", "标识"),
        ("key", "标识"),
        ("goal", "业务目标"),
        ("scope", "业务范围"),
        ("outOfScope", "范围外事项"),
        ("deliverables", "交付物"),
        ("roles", "角色"),
        ("description", "职责说明"),
        ("whenToUse", "调用条件"),
        ("enabled", "启用状态"),
        ("prompt", "Agent 指令"),
        ("tools", "工具权限"),
        ("skills", "Skill"),
        ("modelProfile", "模型"),
        ("knowledge", "知识条目"),
        ("title", "标题"),
        ("text", "内容"),
        ("status", "状态"),
        ("sourceVersionIds", "来源版本"),
        ("delivery", "交付规范"),
        ("instructions", "交付指引"),
        ("summary", "交付摘要"),
        ("sections", "交付章节"),
        ("requirement", "章节要求"),
        ("evidenceRequired", "要求证据引用"),
        ("checkpoints", "确认节点"),
        ("question", "确认问题"),
        ("options", "选项"),
        ("pluginBindings", "插件绑定"),
        ("domainPackages", "领域包"),
        ("domainPackageRefs", "领域包版本"),
        ("rules", "领域规则"),
        ("packageSkills", "领域 Skill"),
        ("authority", "来源分级"),
        ("authorityOverride", "来源分级覆盖"),
        ("domainConfirmations", "领域确认"),
        ("gaps", "已登记缺口"),
        ("sourceIds", "来源资料"),
        ("domainMetrics", "领域指标"),
        ("primaryHosts", "主要来源域名"),
        ("nonEvidenceHosts", "非证据域名"),
        ("materialDefault", "材料默认等级"),
        ("completionTarget", "完成目标"),
        ("autoCompose", "自动合并"),
        ("obligations", "履约要求"),
    ];
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let mut labels = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        if segment.starts_with('[') && segment.ends_with(']') {
            let id = &segment[1..segment.len() - 1];
            if segments.first() == Some(&"roles") {
                let role_name = current["roles"][id]["name"].as_str().unwrap_or(id);
                labels.push(format!("角色「{role_name}」"));
            } else {
                labels.push(id.to_string());
            }
            continue;
        }
        if index == 1 && segments.first() == Some(&"roles") {
            let role_name = current["roles"][*segment]["name"]
                .as_str()
                .unwrap_or(segment);
            labels.push(format!("角色「{role_name}」"));
            continue;
        }
        labels.push(
            field_labels
                .iter()
                .find_map(|(key, label)| (*key == *segment).then_some(*label))
                .unwrap_or(segment)
                .to_string(),
        );
    }
    labels.join(" · ")
}

pub(crate) fn revision_diff_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

pub fn compute_gaps(editable: &EditableScenario, validation: &Value) -> Vec<String> {
    let mut gaps: Vec<String> = Vec::new();
    if editable.business.goal.trim().is_empty() {
        gaps.push("业务目标：希望 AF 最终交付什么？".into());
    }
    if editable.business.deliverables.trim().is_empty() {
        gaps.push("交付形式：需要哪些章节、格式或附件？".into());
    }
    let specialists = editable
        .roles
        .iter()
        .filter(|(id, r)| *id != "main" && r.enabled)
        .count();
    if specialists == 0 {
        gaps.push("分工：是否需要把工作拆给多个专业角色？".into());
    }
    if editable.delivery.sections.is_empty() && editable.delivery.template.trim().is_empty() {
        gaps.push("交付模板：希望按什么结构输出？".into());
    }
    if editable.checkpoints.is_empty() {
        gaps.push("人工确认：哪些结论、金额或对外承诺必须由人确认？".into());
    }
    if editable.knowledge.is_empty() && editable.source_ids.is_empty() {
        gaps.push("业务资料（可选）：有规范、样例或模板可以补充吗？".into());
    }
    if let Some(issues) = validation["issues"].as_array() {
        for issue in issues {
            if issue["severity"].as_str() == Some("error") {
                let message = issue["message"].as_str().unwrap_or("");
                if !gaps.iter().any(|g| g.contains(message)) {
                    gaps.push(format!("待修复：{}", message));
                }
            }
        }
    }
    gaps.dedup();
    gaps
}

pub(crate) fn apply_patch(
    editable: &mut EditableScenario,
    patch: &Value,
    manual: bool,
    origin: &str,
    source_ref: Option<&str>,
    conflicts: &mut Vec<String>,
) -> ApiResult<()> {
    let source = source_ref;
    if let Some(corpus_id) = patch.get("ragCorpusId").and_then(Value::as_str) {
        let pointer = "/ragCorpusId".to_string();
        if !manual && editable.is_manual(&pointer) {
            conflicts.push(pointer);
        } else {
            editable.rag_corpus_id = corpus_id.trim().to_string();
            editable.mark_source(&pointer, origin, source, manual);
        }
    }
    if let Some(business) = patch.get("business").and_then(Value::as_object) {
        for key in ["name", "goal", "scope", "outOfScope", "deliverables"] {
            if let Some(value) = business.get(key).and_then(Value::as_str) {
                let pointer = format!("/business/{}", key);
                if !manual && editable.is_manual(&pointer) {
                    conflicts.push(pointer);
                    continue;
                }
                match key {
                    "name" => editable.business.name = value.to_string(),
                    "goal" => editable.business.goal = value.to_string(),
                    "scope" => editable.business.scope = value.to_string(),
                    "outOfScope" => editable.business.out_of_scope = value.to_string(),
                    "deliverables" => editable.business.deliverables = value.to_string(),
                    _ => {}
                }
                editable.mark_source(&pointer, origin, source, manual);
            }
        }
    }
    if let Some(roles) = patch.get("roles").and_then(Value::as_object) {
        for (id, value) in roles {
            if value
                .get("delete")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                if id == "main" {
                    return Err(ApiError::bad_request("主 Agent 不能删除"));
                }
                if let Some(role) = editable.roles.get_mut(id) {
                    role.enabled = false;
                    editable.mark_source(&format!("/roles/{}", id), origin, source, manual);
                }
                continue;
            }
            let existing = editable.roles.get(id).cloned();
            let mut role = existing.unwrap_or_else(|| RoleDef {
                name: id.clone(),
                description: String::new(),
                when_to_use: String::new(),
                enabled: true,
                prompt: format!(
                    "你是业务团队中的「{}」。按分配范围完成工作，所有结论必须来自材料或可核验来源，\
缺失信息显式标注待确认，不要编造。完成后提交结构化结果与依据。",
                    id
                ),
                skills: Vec::new(),
                tools: if id == "main" {
                    default_main_tools()
                } else {
                    default_specialist_tools()
                },
                model_profile: None,
                is_main: id == "main",
            });
            let mut touched = false;
            for (field, pointer) in [
                ("name", "name"),
                ("description", "description"),
                ("whenToUse", "whenToUse"),
                ("prompt", "prompt"),
            ] {
                if let Some(value) = value.get(field).and_then(Value::as_str) {
                    let full = format!("/roles/{}/{}", id, pointer);
                    if !manual && editable.is_manual(&full) {
                        conflicts.push(full);
                        continue;
                    }
                    match field {
                        "name" => role.name = value.to_string(),
                        "description" => role.description = value.to_string(),
                        "whenToUse" => role.when_to_use = value.to_string(),
                        "prompt" => role.prompt = value.to_string(),
                        _ => {}
                    }
                    editable.mark_source(&full, origin, source, manual);
                    touched = true;
                }
            }
            if let Some(enabled) = value.get("enabled").and_then(Value::as_bool) {
                if id == "main" && !enabled {
                    return Err(ApiError::bad_request("主 Agent 必须保持启用"));
                }
                role.enabled = enabled;
            }
            if let Some(tools) = value.get("tools").and_then(Value::as_array) {
                let full = format!("/roles/{}/tools", id);
                if manual || !editable.is_manual(&full) {
                    role.tools = tools
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect();
                    editable.mark_source(&full, origin, source, manual);
                } else {
                    conflicts.push(full);
                }
            }
            if let Some(profile) = value.get("modelProfile") {
                role.model_profile = profile
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            if let Some(skills) = value.get("skills").and_then(Value::as_array) {
                let mut bindings = Vec::new();
                for item in skills {
                    let ext_id = item
                        .as_str()
                        .map(ToString::to_string)
                        .or_else(|| item["extensionId"].as_str().map(ToString::to_string))
                        .or_else(|| item["id"].as_str().map(ToString::to_string))
                        .unwrap_or_default();
                    if ext_id.is_empty() {
                        continue;
                    }
                    bindings.push(SkillBinding {
                        extension_id: ext_id.clone(),
                        digest: item["digest"].as_str().unwrap_or("").to_string(),
                        name: item["name"].as_str().unwrap_or(&ext_id).to_string(),
                        status: item["status"].as_str().unwrap_or("INSTALLED").to_string(),
                    });
                }
                role.skills = bindings;
            }
            if id == "main" {
                role.is_main = true;
                role.enabled = true;
            }
            editable.roles.insert(id.clone(), role);
            if touched {
                editable.mark_source(&format!("/roles/{}", id), origin, source, manual);
            }
        }
    }
    if let Some(knowledge) = patch.get("knowledge").and_then(Value::as_array) {
        for item in knowledge {
            let id = item["id"]
                .as_str()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("know-{}", &digest_text(&item.to_string())[..8]));
            let entry = KnowledgeDef {
                id: id.clone(),
                title: item["title"].as_str().unwrap_or("业务资料").to_string(),
                text: item["text"].as_str().unwrap_or("").to_string(),
                kind: item["kind"].as_str().unwrap_or("").to_string(),
                roles: item["roles"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                authority: item["authority"].as_str().unwrap_or("").to_string(),
                as_of: item["asOf"].as_str().unwrap_or("").to_string(),
                source_ref: item["sourceRef"].as_str().unwrap_or("").to_string(),
                package_id: item["packageId"].as_str().unwrap_or("").to_string(),
                source_version_ids: item["sourceVersionIds"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                status: item["status"].as_str().unwrap_or("suggested").to_string(),
            };
            if let Some(existing) = editable.knowledge.iter_mut().find(|k| k.id == id) {
                *existing = entry;
            } else {
                editable.knowledge.push(entry);
            }
        }
    }
    if let Some(remove) = patch.get("removeKnowledgeIds").and_then(Value::as_array) {
        let ids: HashSet<String> = remove
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
        editable.knowledge.retain(|k| !ids.contains(&k.id));
    }
    if let Some(delivery) = patch.get("delivery").and_then(Value::as_object) {
        if let Some(summary) = delivery.get("summary").and_then(Value::as_str) {
            editable.delivery.summary = summary.to_string();
        }
        if let Some(template) = delivery.get("template").and_then(Value::as_str) {
            editable.delivery.template = template.to_string();
        }
        if let Some(sections) = delivery.get("sections").and_then(Value::as_array) {
            editable.delivery.sections = sections
                .iter()
                .map(|s| DeliverySectionDef {
                    key: s["key"].as_str().unwrap_or("").to_string(),
                    title: s["title"].as_str().unwrap_or("").to_string(),
                    requirement: s["requirement"].as_str().unwrap_or("").to_string(),
                    bind_findings: s["bindFindings"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    bind_roles: s["bindRoles"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    gap_section: s["gapSection"].as_bool().unwrap_or(false),
                    required: s["required"].as_bool().unwrap_or(false),
                    required_headings: s["requiredHeadings"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    require_table: s["requireTable"].as_bool().unwrap_or(false),
                    require_chart: s["requireChart"].as_bool().unwrap_or(false),
                    required_tables: serde_json::from_value(s["requiredTables"].clone())
                        .unwrap_or_default(),
                })
                .collect();
        }
        if let Some(value) = delivery.get("autoCompose").and_then(Value::as_bool) {
            editable.delivery.auto_compose = value;
        }
        if let Some(value) = delivery.get("completionTarget").and_then(Value::as_str) {
            editable.delivery.completion_target = value.into();
        }
        if let Some(evidence) = delivery.get("evidenceRequired").and_then(Value::as_bool) {
            editable.delivery.evidence_required = evidence;
        }
    }
    if let Some(checkpoints) = patch.get("checkpoints").and_then(Value::as_array) {
        editable.checkpoints = checkpoints
            .iter()
            .map(|c| CheckpointDef {
                id: c["id"]
                    .as_str()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("cp-{}", &digest_text(&c.to_string())[..8])),
                title: c["title"].as_str().unwrap_or("人工确认").to_string(),
                question: c["question"].as_str().unwrap_or("").to_string(),
                options: c["options"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                fact_key: c["factKey"].as_str().unwrap_or("").to_string(),
                required: c["required"].as_bool().unwrap_or(true),
            })
            .collect();
    }
    if let Some(plugins) = patch.get("pluginBindings").and_then(Value::as_array) {
        editable.plugin_bindings = plugins
            .iter()
            .map(|p| PluginBinding {
                plugin_id: p["pluginId"].as_str().unwrap_or("").to_string(),
                operation_id: p["operationId"].as_str().unwrap_or("").to_string(),
                connection_id: p["connectionId"].as_str().map(ToString::to_string),
                status: p["status"].as_str().unwrap_or("UNAVAILABLE").to_string(),
            })
            .collect();
    }
    if let Some(sources) = patch.get("sourceIds").and_then(Value::as_array) {
        editable.source_ids = sources
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }
    if let Some(gaps) = patch.get("gaps").and_then(Value::as_array) {
        editable.gaps = gaps
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }
    Ok(())
}

pub(crate) fn diff_value(pointer: &str, before: &Value, after: &Value, out: &mut Vec<Value>) {
    if before == after {
        return;
    }
    match (before, after) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                diff_value(
                    &format!("{}/{}", pointer, key),
                    a.get(key).unwrap_or(&Value::Null),
                    b.get(key).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(json!({
                    "pointer": pointer,
                    "kind": "changed",
                    "before": format!("{} 项", a.len()),
                    "after": format!("{} 项", b.len()),
                }));
            } else {
                for (index, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    diff_value(&format!("{}/{}", pointer, index), x, y, out);
                }
            }
        }
        _ => {
            out.push(json!({
                "pointer": if pointer.is_empty() { "/" } else { pointer },
                "kind": "changed",
                "before": truncate_value(before),
                "after": truncate_value(after),
            }));
        }
    }
}

pub(crate) fn truncate_value(value: &Value) -> Value {
    match value {
        Value::String(s) if s.chars().count() > 120 => {
            json!(format!("{}…", s.chars().take(120).collect::<String>()))
        }
        other => other.clone(),
    }
}

pub(crate) fn preview_groups(editable: &EditableScenario, effective: &EffectiveScenario) -> Vec<Value> {
    let mut groups = Vec::new();
    groups.push(json!({
        "key": "business",
        "title": "业务目标与边界",
        "items": [
            { "label": "业务名称", "value": editable.business.name, "source": "配置" },
            { "label": "业务目标", "value": editable.business.goal, "source": "配置" },
            { "label": "范围", "value": editable.business.scope, "source": "配置" },
            { "label": "不承诺事项", "value": editable.business.out_of_scope, "source": "配置" },
            { "label": "交付要求", "value": editable.business.deliverables, "source": "配置" },
        ],
    }));
    let roles: Vec<Value> = effective
        .roles
        .iter()
        .map(|(id, role)| {
            json!({
                "id": id,
                "name": role.name,
                "description": role.description,
                "whenToUse": role.when_to_use,
                "enabled": role.enabled,
                "isMain": role.is_main || id == "main",
                "prompt": role.prompt,
                "promptDigest": role.prompt_digest,
                "tools": role.tools,
                "requestedTools": role.requested_tools,
                "skills": role.skills.iter().map(|s| json!({
                    "id": s.extension_id, "name": s.name, "status": s.status,
                    "digest": s.digest, "chars": s.content.chars().count(),
                })).collect::<Vec<_>>(),
                "model": role.model,
            })
        })
        .collect();
    groups.push(json!({ "key": "roles", "title": "Agent 职责与分工", "roles": roles }));
    groups.push(json!({
        "key": "knowledge",
        "title": "知识与规则",
        "knowledge": editable.knowledge.iter().map(|k| json!({
            "id": k.id, "title": k.title, "status": k.status,
            "sourceVersionIds": k.source_version_ids,
            "chars": k.text.chars().count(),
        })).collect::<Vec<_>>(),
    }));
    groups.push(json!({
        "key": "tools",
        "title": "工具与连接状态",
        "tools": effective.roles.iter().map(|(id, role)| json!({
            "roleId": id,
            "tools": role.tools,
            "requested": role.requested_tools,
        })).collect::<Vec<_>>(),
        "plugins": effective.plugins,
        "warnings": effective.warnings,
    }));
    groups.push(json!({
        "key": "delivery",
        "title": "交付模板与确认规则",
        "template": effective.delivery.template,
        "summary": effective.delivery.summary,
        "sections": effective.delivery.sections,
        "evidenceRequired": effective.delivery.evidence_required,
        "autoCompose": effective.delivery.auto_compose,
        "completionTarget": effective.delivery.completion_target,
        "checkpoints": effective.checkpoints,
    }));
    groups
}

pub fn render_template_from_sections(delivery: &DeliveryDef) -> String {
    let mut out = String::from("# 交付文档\n");
    for section in &delivery.sections {
        out.push_str(&format!(
            "\n## {} {{#{}}}\n\n{}\n",
            section.title, section.key, section.requirement
        ));
    }
    out
}
