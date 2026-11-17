//! Optional, frozen sources for non-financial formula inputs. No runtime
//! allowlist of package IDs, company values or coefficient defaults.
use super::*;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputSource {
    KnowledgeParameter {
        #[serde(rename = "knowledgeId")]
        knowledge_id: String,
        purpose: String,
        #[serde(default, rename = "selectionGroup")]
        selection_group: String,
        choices: BTreeMap<String, ParameterChoice>,
    },
    ScenarioAssumption {
        #[serde(rename = "knowledgeId")]
        knowledge_id: String,
        purpose: String,
        #[serde(rename = "allowedValues")]
        allowed_values: Vec<f64>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterChoice {
    pub label: String,
    pub value: f64,
    pub quote: String,
}

impl InputSource {
    pub fn knowledge_id(&self) -> &str {
        match self {
            Self::KnowledgeParameter { knowledge_id, .. }
            | Self::ScenarioAssumption { knowledge_id, .. } => knowledge_id,
        }
    }
    pub fn selection_group(&self) -> &str {
        match self {
            Self::KnowledgeParameter {
                selection_group, ..
            } => selection_group,
            _ => "",
        }
    }
    fn purpose(&self) -> &str {
        match self {
            Self::KnowledgeParameter { purpose, .. } | Self::ScenarioAssumption { purpose, .. } => {
                purpose
            }
        }
    }
}

pub fn contracts(rule: &RuleDef) -> Result<BTreeMap<String, InputSource>> {
    let Some(raw) = rule.params.get("inputSources") else {
        return Ok(BTreeMap::new());
    };
    let sources: BTreeMap<String, InputSource> = serde_json::from_value(raw.clone())?;
    for (variable, source) in &sources {
        if !rule.inputs.contains_key(variable)
            || source.knowledge_id().trim().is_empty()
            || source.purpose() != "theoretical"
        {
            bail!("输入来源 {variable} 必须绑定冻结公式变量、知识ID和 theoretical 用途，不能声明为审批参数");
        }
        match source {
            InputSource::KnowledgeParameter { choices, .. }
                if choices.is_empty()
                    || choices.iter().any(|(key, c)| {
                        key.is_empty()
                            || c.label.trim().is_empty()
                            || !c.value.is_finite()
                            || c.quote.trim().is_empty()
                    }) =>
            {
                bail!("输入来源 {variable} 必须有有限数值、分类名称及原文摘录");
            }
            InputSource::ScenarioAssumption { allowed_values, .. }
                if allowed_values.is_empty() || allowed_values.iter().any(|v| !v.is_finite()) =>
            {
                bail!("输入来源 {variable} 必须声明有限的允许情景值");
            }
            _ => (),
        }
    }
    let mut groups: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for source in sources.values() {
        if let InputSource::KnowledgeParameter {
            selection_group,
            choices,
            ..
        } = source
        {
            if !selection_group.is_empty() {
                let labels = choices
                    .iter()
                    .map(|(key, c)| (key.as_str(), c.label.as_str()))
                    .collect();
                if groups
                    .insert(selection_group, labels)
                    .is_some_and(|previous| {
                        previous
                            != choices
                                .iter()
                                .map(|(key, c)| (key.as_str(), c.label.as_str()))
                                .collect()
                    })
                {
                    bail!("同一参数分类组必须声明相同分类与名称");
                }
            }
        }
    }
    Ok(sources)
}

pub fn verify_knowledge(source: &InputSource, unit: &str, text: &str, kind: &str) -> Result<()> {
    if !matches!(kind, "rule" | "method" | "policy") {
        bail!("公式参数只能来自规则、方法或政策知识，不能使用公司事实缓存或示例快照");
    }
    if let InputSource::KnowledgeParameter { choices, .. } = source {
        for choice in choices.values() {
            verify_raw_input(
                &json!({"value":choice.value,"unit":unit,"quote":choice.quote}),
                text,
            )?;
        }
    }
    Ok(())
}
