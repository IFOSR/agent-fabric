use crate::scenario::schema::*;
use crate::scenario::service::render_template_from_sections;
pub const ROLE_HINTS: &[(&str, &str, &str, &str)] = &[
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

pub fn hint_keywords(text: &str) -> Vec<usize> {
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

pub fn domain(text: &str) -> &'static str {
    let t = text.to_lowercase();
    if t.contains("投标") || t.contains("招标") || t.contains("标书") || t.contains("响应文件")
    {
        "tender"
    } else if t.contains("信贷") || t.contains("授信") || t.contains("调查") {
        "credit"
    } else {
        "generic"
    }
}

pub fn delivery_for(domain: &str) -> DeliveryDef {
    let (summary, sections): (&str, Vec<(&str, &str, &str)>) = match domain {
        "tender" => (
            "输出可复核的投标响应初稿，按章节标注依据与待确认事项",
            vec![
                (
                    "technical",
                    "技术响应",
                    "逐条响应技术需求，列出偏离项与澄清问题",
                ),
                ("commercial", "商务响应", "整理商务条款、交付与付款条件"),
                ("compliance", "合规审查", "核对资格条件、强制条款与废标风险"),
                (
                    "deviation",
                    "偏离清单",
                    "列出正偏离、负偏离和无法响应的条目",
                ),
                (
                    "price",
                    "报价说明",
                    "仅使用任务材料中的报价口径，缺失时标注待确认",
                ),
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
                    ..Default::default()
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
                ..Default::default()
            })
            .collect(),
        evidence_required: true,
        obligations: Vec::new(),
        ..Default::default()
    }
}

pub fn template_conflicts(dom: &str, template: &str) -> bool {
    (dom == "tender" && (template.contains("授信") || template.contains("信贷")))
        || (dom == "credit" && template.contains("投标"))
}
