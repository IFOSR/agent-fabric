use super::*;

pub(crate) fn build_system_prompt(state: &AppState, task_id: &str, execution_id: &str) -> Result<String> {
    let task = task_row(&state.db, task_id)?;
    let exec = execution_row(&state.db, execution_id)?;
    let role = exec["role"].as_str().unwrap_or("main");
    let is_builder = task["kind"].as_str() == Some(crate::scenario::service::BUILDER_TASK_KIND);
    let mut allowed_tools = exec["allowed_tools"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default();
    apply_runtime_tool_policy(state, role, is_builder, &mut allowed_tools);
    let tool_lines = allowed_tools
        .iter()
        .map(|t| format!("- {}", t.replace('.', "_")))
        .collect::<Vec<_>>()
        .join("\n");

    let mut prompt = if is_builder {
        // The internal builder role definition comes from the AF-owned
        // bootstrap snapshot, not from customer configuration.
        let snapshot = crate::db::get_json(
            &state.db.read_conn(),
            "SELECT * FROM scenario_snapshots WHERE id=?",
            params![task["scenario_snapshot_id"].as_str().unwrap_or("")],
        )?
        .ok_or_else(|| anyhow!("builder snapshot missing"))?;
        let manifest: Value =
            serde_json::from_str(snapshot["manifest"].as_str().unwrap_or("{}")).unwrap_or_default();
        let snapshot_rel = snapshot["root_rel_dir"].as_str().unwrap_or("");
        let snapshot_dir = state.task_fs.snapshot_dir(task_id, snapshot_rel);
        let prompt_rel = manifest["roles"]["main"]["prompt"]
            .as_str()
            .unwrap_or("prompts/builder.md");
        let role_prompt =
            std::fs::read_to_string(snapshot_dir.join(prompt_rel)).unwrap_or_default();
        let workspace = state
            .scenarios
            .workspace()
            .map_err(|e| anyhow!(e.message))?
            .map(|w| w.scenario_id)
            .unwrap_or_default();
        let current = state
            .scenarios
            .export_current()
            .unwrap_or_else(|_| json!({}));
        let drafts = state
            .db
            .read(|c| {
                crate::db::get_all_json(
                    c,
                    "SELECT id,seq,status,validation FROM scenario_drafts WHERE scenario_id=? AND status NOT IN ('APPLIED','DISCARDED') ORDER BY updated_at DESC LIMIT 1",
                    params![workspace],
                )
            })
            .unwrap_or_default();
        let draft_value = drafts.first().cloned().unwrap_or(Value::Null);
        let sources = state.scenarios.source_list().unwrap_or_default();
        format!(
            "{}\n\n## AF 执行规则（Rust 服务端强制）\n\
- 你是 AF 的内置能力，对用户统一显示为 AF；不要介绍独立 Agent 名称，不要提供场景/版本选择。\n\
- 只能使用本执行被授予的 af_* 工具；不能用 bash/read/write/edit 写文件，也不能调用业务报告工具。\n\
- 配置修改只能通过 af_scenario_propose 提交结构化 patch，并带 baseRevision/draftSeq；应用只能通过 af_scenario_apply，且必须消费用户对当前预览的明确授权。\n\
- 不能自行扩大平台工具权限、批准自己的应用或读取密钥。上传资料先形成建议，未安装/未连接的扩展不能描述为可用。\n\
- 用中文简洁回复，并明确当前是草稿还是已生效配置、还缺什么、下一步可以做什么。\n\n## 本执行可用工具\n{}\n\n## 当前客户空间\nscenarioId={}\n最近草稿={}\n当前生效配置摘要={}\n可选资料={}",
            role_prompt.trim(),
            tool_lines,
            workspace,
            draft_value,
            current.get("scenario").cloned().unwrap_or(Value::Null),
            serde_json::to_string(&sources).unwrap_or_else(|_| "[]".into()),
        )
    } else {
        let effective = state
            .scenarios
            .for_task(task_id)
            .map_err(|e| anyhow!(e.message))?
            .ok_or_else(|| anyhow!("task scenario definition missing"))?;
        let role_def = effective.roles.get(role).cloned().unwrap_or_else(|| {
            crate::scenario::schema::EffectiveRole {
                id: role.to_string(),
                name: role.to_string(),
                enabled: true,
                ..Default::default()
            }
        });
        // Keep system prompt lean: inline only compact high-priority knowledge
        // (and deduplicate scenario decision overlays once at the top), while
        // indexing larger reference documents for on-demand af_knowledge_read.
        let budget = std::env::var("AF_KNOWLEDGE_BUDGET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(4_500usize);
        let inline_item_cap = std::env::var("AF_KNOWLEDGE_INLINE_MAX_CHARS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(650usize);
        let mut visible: Vec<&crate::scenario::schema::KnowledgeDef> = effective
            .knowledge
            .iter()
            .filter(|entry| knowledge_visible(entry, role))
            .filter(|entry| entry.kind != "meta")
            .collect();
        visible.sort_by_key(|entry| (knowledge_priority(&entry.kind), entry.id.clone()));

        let mut dedup_decisions: Vec<String> = Vec::new();
        let mut seen_decisions = std::collections::HashSet::new();
        let mut knowledge_inline = String::new();
        let mut knowledge_index: Vec<String> = Vec::new();
        let mut used = 0usize;
        for entry in visible {
            let (overlay, body) = strip_decision_overlay(&entry.text);
            if let Some(ov) = overlay {
                for block in split_overlay_blocks(ov) {
                    if seen_decisions.insert(block.to_string()) {
                        dedup_decisions.push(block.to_string());
                    }
                }
            }
            let body_chars = body.chars().count();
            let kind = if entry.kind.is_empty() {
                "未分类"
            } else {
                entry.kind.as_str()
            };
            let auth = if entry.authority.is_empty() {
                "authority 未定"
            } else {
                entry.authority.as_str()
            };
            let is_priority_inline = entry.authority == "user_delegated_method"
                || (body_chars <= inline_item_cap
                    && matches!(entry.kind.as_str(), "rule" | "metric" | "evidence"));
            let block = format!("\n### {}（{}｜{}｜{}）\n{}", entry.title, entry.id, kind, auth, body);
            let len = block.chars().count();
            if is_priority_inline && (used == 0 || used + len <= budget) {
                used += len;
                knowledge_inline.push_str(&block);
            } else {
                knowledge_index.push(format!(
                    "- `{}`｜{}（{}｜{}，{}字）",
                    entry.id, entry.title, kind, auth, body_chars
                ));
            }
        }
        let mut decisions_block = String::new();
        if !dedup_decisions.is_empty() {
            decisions_block = format!(
                "\n\n## 本场景采用的口径（全局生效，不重复贴入各条目）\n{}\n以上口径用于解释资料分歧，不改变原件来源等级与审批权限。",
                dedup_decisions.join("\n\n")
            );
        }

        // Gather contract metrics & rule IDs for this specialist node so we only
        // inject relevant calculation/check rules instead of all 60+ domain rules.
        let mut contract_metrics = std::collections::HashSet::new();
        let mut contract_rule_ids = std::collections::HashSet::new();
        if role != "main" {
            let node_id = exec["plan_node_id"].as_str().unwrap_or("");
            if !node_id.is_empty() {
                if let Ok(Some(spec)) = crate::task_contract::load_spec(&state.db.read_conn(), task_id, node_id) {
                    for std_item in &spec.standards {
                        for m in &std_item.metrics {
                            contract_metrics.insert(m.clone());
                        }
                        // Also capture rule IDs referenced in standard details (e.g. K-CALC-*, K-SCORE-*).
                        for token in std_item.detail.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
                            if token.starts_with("K-") {
                                contract_rule_ids.insert(token.to_string());
                            }
                        }
                    }
                    // Expand one level: include rules whose output claim is an input of a contracted rule.
                    let mut extra_inputs = Vec::new();
                    for rule in &effective.rules {
                        if contract_rule_ids.contains(&rule.id)
                            || (!rule.claim.is_empty() && contract_metrics.contains(&rule.claim))
                        {
                            for inp in rule.inputs.values() {
                                if !inp.metric.is_empty() {
                                    extra_inputs.push(inp.metric.clone());
                                }
                            }
                        }
                    }
                    for m in extra_inputs {
                        contract_metrics.insert(m);
                    }
                }
            }
        }
        let mut rules_block = String::new();
        if !effective.rules.is_empty() {
            let mut lines = String::new();
            let mut shown = 0usize;
            let mut omitted_rules = 0usize;
            let max_rules = if role == "main" { 15usize } else { 35usize };
            for rule in &effective.rules {
                let relevant = rule_relevant_to_execution(
                    rule,
                    role,
                    &contract_metrics,
                    &contract_rule_ids,
                );
                if !relevant || shown >= max_rules {
                    omitted_rules += 1;
                    continue;
                }
                let summary = if rule.check == "threshold" {
                    format!(
                        "{} {} {}",
                        rule.metric,
                        rule.op,
                        crate::domain::checker::fmt_num(rule.value)
                    )
                } else if rule.check == "formula" {
                    rule.expr.clone()
                } else {
                    rule.assert.clone()
                };
                lines.push_str(&format!(
                    "\n- `{}` [{}→{}] {} — {}",
                    rule.id,
                    if rule.authority.is_empty() { "?" } else { rule.authority.as_str() },
                    rule.effective_severity(),
                    summary,
                    clip_text(&rule.business_meaning, 60)
                ));
                shown += 1;
            }
            if shown > 0 || omitted_rules > 0 {
                let more = if omitted_rules > 0 {
                    format!("\n（另有 {omitted_rules} 条规则按需用 af_knowledge_read(kind=\"contracts\" 或 id=...) 查询）")
                } else {
                    String::new()
                };
                rules_block = format!(
                    "\n\n## 可引用规则（提交 finding 用 citations 引用；计算先读 af_knowledge_read(id=ruleId)）{}{}",
                    lines, more
                );
            }
        }
        let mut skills = String::new();
        for skill in &role_def.skills {
            if skill.content.trim().is_empty() {
                continue;
            }
            let chars = skill.content.chars().count();
            if chars <= 700 {
                skills.push_str(&format!(
                    "\n\n## Skill：{}（{}）\n{}",
                    skill.name, skill.extension_id, skill.content.trim()
                ));
            } else {
                skills.push_str(&format!(
                    "\n- Skill `{}`：{}（{}字，按需 af_skill_read 读取）",
                    skill.extension_id, skill.name, chars
                ));
            }
        }
        let template = if role == "main" {
            if effective.delivery.template.trim().is_empty() {
                crate::scenario::service::render_template_from_sections(&effective.delivery)
            } else {
                effective.delivery.template.clone()
            }
        } else {
            String::new()
        };
        if role == "main" {
            for tool in ["af.progress_snapshot", "af.apply_requirement"] {
                if !allowed_tools.iter().any(|t| t == tool) {
                    allowed_tools.push(tool.to_string());
                }
            }
        }
        let tool_lines = allowed_tools
            .iter()
            .map(|t| format!("- {}", t.replace('.', "_")))
            .collect::<Vec<_>>()
            .join("\n");

        let is_rework = execution_has_rework(state, task_id, &exec);
        let rag_hint = if state.config.rag.enabled && !effective.rag_corpus_id.trim().is_empty() {
            if role == "main" {
                "\n- 当前任务已挂载本地离线知识库，专业 Agent 可直接用 af_rag_search（支持单条或 queries 批量检索）获取带原文定位与 evidenceId 的资料。"
            } else {
                "\n- 当前任务已挂载本地离线知识库，请优先用 af_rag_search（支持 queries 一次并行查多组主体/主题，默认自动扩展相邻表格与段落并直接签发 evidenceId）获取原文证据。"
            }
        } else {
            ""
        };
        let mut prompt = if role == "main" {
            format!(
                "{}\n\n## AF 执行规则（主 Agent｜服务端强制）\n\
- 仅使用授予的 af_* 工具；禁止 bash/read/write/edit 或创建子进程。\n\
- 所有数字与结论须有 evidenceId 或已验收专业结果，缺证标注“缺失/待确认”，禁止编造；正文引用核实值用 `{{{{claim:<metric>}}}}`（双花括号），allowedLiterals 仅限有出处的日期/编号。\n\
- 需求明确就直接开展，不先复述确认；**一切规划以用户的真实需求为唯一出发点**：先理解用户究竟要什么，按实际需要拆解出子任务节点并匹配最合适的专业 Agent，绝不为了凑齐固定模板而拉入无关模块。\n\
- 先判定本轮意图：最终产物是一份结构化文档（报告类）还是一段回答（答疑类）。报告类先声明 reportType（领域包声明的类型）再规划与委派；答疑类直接回答，不 af_plan、不 af_delegate，允许有限次读取/计算，至少引用一个已验收结果或已发布报告，不要求绑定全部模块，也不做报告形态校验。意图不清时最多澄清一次；用户纠正优先。\n\
- 一个用户问题只保留一条最终回答：需要取数时先取数再成文；交付前的正文标记草稿，最终回答以交付成功后的内容为准，不并列两段完整答案。\n\
- `moduleId` 只是**可选的领域标准快捷预设**：当某个节点恰好对口预设模块时，填 `moduleId` 可一键复用其标准与公式；不对口（如行业专题、跨主体对比、专项分析）时**不填 `moduleId`**，直接写明该节点的 `scope` 与自定义 `standards` 即可。共享事实/计算由上游节点产出，下游按 `deps` 引用冻结结果。\n\
- 规划须写明负责人、分工记录（ownerBasis、candidateRoles）、decisionReason、范围、依据、输入、deps 与标准。仅需求/标准变化用 af_apply_requirement(changeKind=requirement)；原标准局部修订用 changeKind=revision + affectedNodes；展示调整用 presentation。\n\
- 进度提问用 af_progress_snapshot 汇总，不群发子 Agent；节点运行中且无待审/协调/就绪节点时说明进度后结束本轮等待自动唤醒，不要轮询。用户运行中插入消息以 steer 送达，结合上下文直接处理。\n\
- 验收读取 semanticReview、numericObservation 与冻结候选，按业务语义逐项核验主体/期间/口径/证据覆盖（标题列名允许等价，不以作者 met 替代判断，不因排版/同义措辞/四舍五入退回）；发现实质缺口时用 af_review_result(decision=rework, reworkItems=[{{standardId, location, issue, expectedChange}}]) 给出清晰业务修改意见退回原角色直接修订重交，无需繁琐 JSON Pointer 补丁；三轮未收敛暂停请用户决定。\n\
- 按目标选 af_deliver 的 answer、calculation、material_check、operation 或 document/report；文档交付可传 reportType 选择领域包声明的报告类型，并在 resultIds 绑定本次规划的全部必交已验收结果，并按领域知识约定的报告版式传入面向人类业务读者润色后的 `polishedMarkdown`（摘要放 `note`，不要同时传 `text`；正文结论先行、分条要点、每段简短避免长篇平铺，口径边界/核算细则/查证过程/待补验清单等说明性内容统一归入文末《附件》，严禁残留 `find_*`/`ev_*`/`artv_*`/`OB-*`/`STD-*`/`K-*`/`tables.*`/`not_evaluable` 等任何内部/规则标识，数值引用冻结结论）；交付回执 taskStatus=DELIVERED 后直接采用返回的 content 结束本轮，不泄露内部 ID/变量名；修订已有成果填 revisionOf。仅缺关键信息、存在实质歧义或到达审批节点时用 af_ask_user（确认口径传 factKey）；正式审批与报告最终复核仍按业务要求执行。{}\n\n## 本执行可用工具\n{}\n",
                role_def.prompt.trim(),
                rag_hint,
                tool_lines
            )
        } else {
            let rework_rule = if is_rework {
                "\n- 【返工修订】先 af_context_read(resultId) 读取原稿与最新退回意见，按退回要点修改对应正文/表格后直接用 af_submit_result 提交完整修订版（复用已有 findingRefs，不重做未受影响的计算）。"
            } else {
                ""
            };
            format!(
                "{}\n\n## AF 执行规则（专业 Agent｜服务端强制）\n\
- 仅使用授予的 af_* 工具；禁止 bash/read/write/edit 或创建子进程。\n\
- 所有数字与结论须绑定 evidenceId，提交前回查原文核对主体/期间/单位/合并或母公司口径；缺证如实标未核实/not_met，禁止编造或用零/样例替代。正文与表格引用核实值用 `{{{{claim:<metric>}}}}`（双花括号），allowedLiterals 仅限有出处的日期/编号。\n\
- 效率优先：同一轮并行发出互不依赖的检索、读取或批量计算（af_calculate(items=[...])）；长文档先 mode=locate 定位再按 offset 读取并优先复用 unitHeaderEvidence；已缓存来源直接 af_material_read，不重复 web_fetch；仅在当前需求需要公开资料时检索，网络错误可换源重试。{}\n\
- 契约约定业务要求而非逐字模板：完成后用 af_submit_result 冻结 content（body/tables/charts/data），通过 findingRefs 引用本执行已确认 findingId（不重写已有 derivation），并用 standardResponses 逐项回应必需标准（met/not_met/not_applicable，未满足项如实说明缺口与影响交主 Agent 审核，不伪装通过或声称已验收）。专业协调或需主 Agent 决定时用 af_ask_user；用户直接 @ 你时仅响应当前请求。{}\n\n## 本执行可用工具\n{}\n",
                role_def.prompt.trim(),
                rag_hint,
                rework_rule,
                tool_lines
            )
        };
        if effective.build_report.is_none() && role == "main" {
            prompt.push_str("\n仅旧版非模块报告兼容任务可使用 af_report_render(stage=true) 保存小节，最终 assessOnly=true、useDraft=true 完整预检。模块化任务禁止使用此写入路径。\n");
        }
        if !decisions_block.is_empty() {
            prompt.push_str(&decisions_block);
        }
        if !knowledge_inline.trim().is_empty() || !knowledge_index.is_empty() {
            prompt.push_str("\n\n## 场景知识（只读；长原件与未展开条目用 af_knowledge_read(id=...) 按需读取）");
            if !knowledge_inline.trim().is_empty() {
                prompt.push_str(&knowledge_inline);
            }
            if !knowledge_index.is_empty() {
                prompt.push_str("\n\n### 其余可按需读取的知识目录\n");
                prompt.push_str(&knowledge_index.join("\n"));
            }
        }
        if !rules_block.is_empty() {
            prompt.push_str(&rules_block);
        }
        if !skills.trim().is_empty() {
            prompt.push_str("\n\n## 已绑定 Skill（只读，按需引用）");
            prompt.push_str(&skills);
        }
        if role == "main" {
            prompt.push_str("\n\n## 分工选择（服务端校验）\n本段优先于角色提示或历史配置中的旧分工表述。不得因为主 Agent 也能做、拆分收益小或并行收益不明显而留给主 Agent。\n主 Agent 只理解需求、分派、验收和汇总。每个业务节点都要委派：匹配角色优先，无匹配交给构建指定的兜底专业 Agent；不能自做、自验或接管。缺少兜底角色属于构建缺口，不是主 Agent 执行的授权。候选角色标记 fit/partial 时须交给匹配角色；模块遵守冻结的允许角色。记录 decisionReason 和 candidateRoles；兜底同样受输入、标准、依赖、权限和验收约束。");
            if let Some(fallback) = effective.build_report.as_ref().and_then(|r| r.plan.fallback_role.as_deref()) {
                prompt.push_str(&format!("\n当前构建的兜底专业角色：{fallback}。"));
            }
            if let Some(report) = effective.build_report.as_ref().filter(|r| !r.retained_modules.is_empty()) {
                prompt.push_str("\n\n## 可选领域标准预设（moduleId 仅在节点恰好对口时选用，不对口时可不填并按用户需求自定义节点与标准；无依赖节点并行启动）\n");
                for module in &report.retained_modules {
                    let deps = if module.depends_on.is_empty() {
                        "无".to_string()
                    } else {
                        module.depends_on.join(", ")
                    };
                    prompt.push_str(&format!(
                        "- `{}`｜{}｜角色: {}｜前置: {}｜标准: {}\n",
                        module.id,
                        module.title,
                        module.roles.join(", "),
                        deps,
                        module.standard_refs.join(", "),
                    ));
                }
            }
            prompt.push_str("\n\n");
            prompt.push_str(&effective.role_catalog);
            if !effective.gaps.is_empty() {
                prompt.push_str(&format!(
                    "\n\n## 当前配置中的待确认事项\n{}",
                    effective
                        .gaps
                        .iter()
                        .map(|g| format!("- {}", g))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
        }
        if !template.trim().is_empty() {
            prompt.push_str("\n\n## 文档任务可用模板（仅用户需要文档时适用；章节 key 保持一致）\n");
            prompt.push_str(&template);
            if effective.build_report.is_none() {
                prompt.push_str(&format!(
                    "\n\n交付校验要求：{}",
                    serde_json::to_string(&effective.delivery.sections).unwrap_or_default()
                ));
                prompt.push_str(&format!("\n旧版文档交付目标：{}；服务端自动合成授权：{}。research_only 不能完成 formal_decision 目标；缺证或政策未授权时明确说明阻塞原因。", if effective.delivery.completion_target.is_empty() {"legacy"} else {&effective.delivery.completion_target}, effective.delivery.auto_compose));
            } else {
                let sec_keys: Vec<String> = effective
                    .delivery
                    .sections
                    .iter()
                    .map(|s| format!("{}({})", s.key, s.title))
                    .collect();
                prompt.push_str(&format!("\n章节清单：{}", sec_keys.join("、")));
            }
            if !effective.delivery.instructions.trim().is_empty() {
                let (_, instr_body) = strip_decision_overlay(&effective.delivery.instructions);
                if !instr_body.is_empty() {
                    prompt.push_str("\n");
                    prompt.push_str(instr_body);
                }
            }
        }
        if !effective.business.name.trim().is_empty() {
            prompt.push_str(&format!(
                "\n\n## 业务背景\n{}\n{}",
                effective.business.name, effective.business.goal
            ));
        }
        prompt
    };
    if !task["goal"].as_str().unwrap_or("").trim().is_empty() {
        prompt.push_str(&format!(
            "\n\n## 当前任务目标\n{}\nrequirementVersion={}\n",
            task["goal"].as_str().unwrap_or(""),
            task["requirement_version"]
        ));
    }
    Ok(prompt)
}

pub(crate) fn profile_for(state: &AppState, task_id: &str, role: &str) -> (String, String) {
    if let (Ok(provider), Ok(name)) = (
        std::env::var("AF_MODEL_PROVIDER"),
        std::env::var("AF_MODEL_NAME"),
    ) {
        if !provider.is_empty() && !name.is_empty() {
            return (provider, name);
        }
    }
    // The task's frozen definition wins over any current global setting.
    if let Ok(Some(effective)) = state.scenarios.for_task(task_id) {
        let model = effective
            .roles
            .get(role)
            .and_then(|r| r.model.clone())
            .or_else(|| effective.roles.values().find_map(|r| r.model.clone()));
        if let Some(model) = model {
            if !model.provider.is_empty() && !model.name.is_empty() {
                return (model.provider, model.name);
            }
        }
    }
    if let Ok(Some(task)) = state.db.get_task(task_id) {
        if let Some(profile_id) = task["model_profile"].as_str().filter(|s| !s.is_empty()) {
            if let Some(profile) = state.settings.profile(profile_id) {
                let provider = profile["provider"].as_str().unwrap_or("").to_string();
                let name = profile["name"].as_str().unwrap_or("").to_string();
                if !provider.is_empty() && !name.is_empty() {
                    return (provider, name);
                }
            }
        }
    }
    let active = state.settings.model_profile();
    if let Some(profile) = state.settings.profile(&active) {
        let provider = profile["provider"].as_str().unwrap_or("").to_string();
        let name = profile["name"].as_str().unwrap_or("").to_string();
        if !provider.is_empty() && !name.is_empty() {
            return (provider, name);
        }
    }
    for (_, p) in &state.config.model.profiles {
        if !p.provider.is_empty() && !p.name.is_empty() {
            return (p.provider.clone(), p.name.clone());
        }
    }
    ("deepseek".into(), "deepseek-flash".into())
}

/// Effective context window and configured output limit for the model this
/// execution will actually use. Values come from the same profile AF writes to
/// the runtime's models file, so observations and config cannot drift apart.
pub(crate) fn profile_limits(state: &AppState, task_id: &str, role: &str) -> (u32, u32) {
    let (provider, name) = profile_for(state, task_id, role);
    if let Some(profile) = state
        .settings
        .profiles()
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| {
            p["provider"].as_str() == Some(provider.as_str())
                && p["name"].as_str() == Some(name.as_str())
        })
        .cloned()
    {
        return (
            profile["contextWindow"].as_u64().unwrap_or(128_000) as u32,
            profile["maxTokens"].as_u64().unwrap_or(8_192) as u32,
        );
    }
    let fallback = state.config.model.profiles.values().next();
    (
        fallback.map(|p| p.context_window).unwrap_or(128_000),
        fallback.map(|p| p.max_tokens).unwrap_or(8_192),
    )
}
