//! Deterministic rule evaluation.
//!
//! Three check kinds only — no general rule engine, no arbitrary code:
//!   threshold  single metric against a value
//!   formula    recompute from inputs and compare with the claimed value
//!   assert     structural requirement (evidence locator / evidence authority)
//!
//! Verdicts are always three-state. Missing inputs must produce
//! `not_evaluable`, never `fail` — otherwise "not collected" would be reported
//! as "violation".

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleDef {
    #[serde(default)]
    pub id: String,
    /// A | B | C
    #[serde(default)]
    pub authority: String,
    /// confirmed | pending | suggested
    #[serde(default)]
    pub status: String,
    /// threshold | formula | assert
    #[serde(default)]
    pub check: String,

    // threshold
    #[serde(default)]
    pub metric: String,
    #[serde(default)]
    pub op: String,
    #[serde(default)]
    pub value: f64,

    // formula
    #[serde(default)]
    pub expr: String,
    #[serde(default)]
    pub inputs: BTreeMap<String, RuleInput>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub tolerance: Option<Tolerance>,
    /// metric id that holds the value the agent claims; compared with the recomputation
    #[serde(default)]
    pub claim: String,

    // assert
    #[serde(default)]
    pub assert: String,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,

    #[serde(default)]
    pub unit: String,
    /// calculation | policy
    /// calculation failures reject the claim; policy failures keep the verified
    /// fact and only restrict the decision (see design §3.1).
    #[serde(default = "default_category")]
    pub category: String,
    /// A required calculation must be evaluable; missing inputs -> UNVERIFIED
    #[serde(default)]
    pub required: bool,
    /// error | warning
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub business_meaning: String,
    #[serde(default)]
    pub affects: Vec<String>,
    /// Scorecard dimension this rule deducts from (industry / operations /
    /// financial / credit / supply). Empty for rules that do not score.
    /// Skipped when unset so adding the field cannot change asset digests (and
    /// thus invalidate recorded business reviews) for legacy rules.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dimension: String,
    /// Full marks of that dimension, used only for reporting the base.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub base: f64,
    #[serde(default)]
    pub source_ref: String,
    #[serde(default)]
    pub package_id: String,
}

fn default_category() -> String {
    "calculation".into()
}

fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleInput {
    #[serde(default)]
    pub metric: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tolerance {
    #[serde(default)]
    pub absolute: f64,
    #[serde(default)]
    pub relative: f64,
}

impl RuleDef {
    /// Decision table: authority, confirmation and requested severity together
    /// decide whether a rule may block. A/B describe provenance; they never
    /// replace institutional confirmation.
    pub fn effective_severity(&self) -> &'static str {
        if self.severity != "error" {
            return "warning";
        }
        let confirmed = self.status == "confirmed";
        match (self.authority.as_str(), confirmed) {
            ("A", true) | ("B", true) => "error",
            // A+pending, B+pending, C, unknown: advisory only.
            _ => "warning",
        }
    }

    pub fn is_policy(&self) -> bool {
        self.category == "policy"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleVerdict {
    pub rule_id: String,
    /// pass | fail | not_evaluable | not_applicable
    pub verdict: String,
    /// calculation | policy
    #[serde(default)]
    pub category: String,
    pub severity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub business_meaning: String,
    pub affects: Vec<String>,
    pub source_ref: String,
    /// A marking-only assertion (e.g. source authority) records its evaluation
    /// for provenance but never blocks a correct calculation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub advisory: bool,
}

impl RuleVerdict {
    fn new(rule: &RuleDef, verdict: &str) -> Self {
        Self {
            rule_id: rule.id.clone(),
            verdict: verdict.to_string(),
            category: if rule.category.is_empty() {
                "calculation".into()
            } else {
                rule.category.clone()
            },
            severity: rule.effective_severity().to_string(),
            metric: None,
            actual: None,
            expected: None,
            reason: None,
            detail: None,
            business_meaning: rule.business_meaning.clone(),
            affects: rule.affects.clone(),
            source_ref: rule.source_ref.clone(),
            advisory: false,
        }
    }

    /// A calculation failure blocks the claim itself. Advisory (marking-only)
    /// verdicts never block: source authority is recorded, not enforced.
    pub fn blocks_calculation(&self) -> bool {
        !self.advisory && self.verdict == "fail" && self.severity == "error" && self.category != "policy"
    }

    /// A policy hit never hides the fact; it only restricts the decision.
    pub fn violates_policy(&self) -> bool {
        self.verdict == "fail" && self.category == "policy"
    }

    /// Backwards-compatible alias used by report/audit code.
    pub fn blocks(&self) -> bool {
        self.blocks_calculation()
    }

    pub fn is_applicable(&self) -> bool {
        self.verdict != "not_applicable"
    }
}

/// Facts keyed by metric id. `None` means the caller did not supply the metric.
#[derive(Debug, Clone, Default)]
pub struct FactSet {
    pub values: BTreeMap<String, f64>,
    pub text: BTreeMap<String, String>,
}

impl FactSet {
    pub fn from_json(value: &Value) -> Self {
        let mut out = FactSet::default();
        if let Some(map) = value.as_object() {
            for (key, val) in map {
                if let Some(n) = val.as_f64() {
                    out.values.insert(key.clone(), n);
                } else if let Some(s) = val.as_str() {
                    out.text.insert(key.clone(), s.to_string());
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.text.is_empty()
    }
}

/// Evidence facts needed by `assert` rules.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EvidenceContext {
    /// authority level per cited evidence id (A/B/C/unknown)
    pub authorities: Vec<String>,
    pub all_have_locator: bool,
    pub count: usize,
}

pub fn evaluate(
    rules: &[RuleDef],
    facts: &FactSet,
    evidence: &EvidenceContext,
) -> Vec<RuleVerdict> {
    rules
        .iter()
        .map(|rule| evaluate_one(rule, facts, evidence))
        .collect()
}

/// The server decides which rules apply; the model cannot shrink the set.
/// A rule is applicable only when the finding actually carries its inputs.
pub fn evaluate_scoped(
    rules: &[RuleDef],
    facts: &FactSet,
    evidence: &EvidenceContext,
) -> Vec<RuleVerdict> {
    rules
        .iter()
        .map(|rule| {
            if !is_applicable(rule, facts, evidence) {
                let mut verdict = RuleVerdict::new(rule, "not_applicable");
                verdict.reason = Some("本次 finding 未涉及该规则的输入".into());
                return verdict;
            }
            evaluate_one(rule, facts, evidence)
        })
        .collect()
}

pub fn is_applicable(rule: &RuleDef, facts: &FactSet, evidence: &EvidenceContext) -> bool {
    match rule.check.as_str() {
        "threshold" => facts.values.contains_key(&rule.metric),
        "formula" => {
            rule.inputs
                .values()
                .any(|input| facts.values.contains_key(&input.metric))
                || (!rule.claim.is_empty() && facts.values.contains_key(&rule.claim))
        }
        "assert" => evidence.count > 0,
        _ => true,
    }
}

pub fn evaluate_one(rule: &RuleDef, facts: &FactSet, evidence: &EvidenceContext) -> RuleVerdict {
    match rule.check.as_str() {
        "threshold" => eval_threshold(rule, facts),
        "formula" => eval_formula(rule, facts),
        "assert" => eval_assert(rule, evidence),
        _ => {
            let mut v = RuleVerdict::new(rule, "not_evaluable");
            v.reason = Some(format!("未知检查类型：{}", rule.check));
            v
        }
    }
}

fn eval_threshold(rule: &RuleDef, facts: &FactSet) -> RuleVerdict {
    let mut verdict = RuleVerdict::new(rule, "not_evaluable");
    verdict.metric = Some(rule.metric.clone());
    verdict.expected = Some(rule.value);
    let Some(actual) = facts.values.get(&rule.metric).copied() else {
        verdict.reason = Some(format!("缺少指标 {}，无法判定", rule.metric));
        return verdict;
    };
    verdict.actual = Some(actual);
    let hit = match rule.op.as_str() {
        "<" => actual < rule.value,
        "<=" => actual <= rule.value,
        ">" => actual > rule.value,
        ">=" => actual >= rule.value,
        "==" => (actual - rule.value).abs() < f64::EPSILON,
        "!=" => (actual - rule.value).abs() >= f64::EPSILON,
        other => {
            verdict.reason = Some(format!("不支持的比较符：{}", other));
            return verdict;
        }
    };
    verdict.verdict = if hit { "fail".into() } else { "pass".into() };
    verdict.detail = Some(format!(
        "{} {} {}",
        fmt_num(actual),
        rule.op,
        fmt_num(rule.value)
    ));
    verdict
}

fn eval_formula(rule: &RuleDef, facts: &FactSet) -> RuleVerdict {
    let mut verdict = RuleVerdict::new(rule, "not_evaluable");
    let mut scope: BTreeMap<String, f64> = BTreeMap::new();
    let mut missing: Vec<String> = Vec::new();
    for (var, input) in &rule.inputs {
        match facts.values.get(&input.metric) {
            Some(v) => {
                scope.insert(var.clone(), *v);
            }
            None => missing.push(format!("{}（{}）", var, input.metric)),
        }
    }
    if !missing.is_empty() {
        verdict.reason = Some(format!("缺少测算输入：{}", missing.join("、")));
        return verdict;
    }
    // Registering source facts is not a claim that every formula using them
    // has been calculated. In particular, a genuine negative base must remain
    // admissible evidence even when a growth method requires a positive base.
    // Explicit computations clear `claim`; they still enforce all constraints.
    if !rule.claim.is_empty() && !facts.values.contains_key(&rule.claim) {
        verdict.metric = Some(rule.claim.clone());
        verdict.reason = Some(format!("结论未提供测算字段 {}，无法比对", rule.claim));
        return verdict;
    }
    for constraint in &rule.constraints {
        match eval_condition(constraint, &scope) {
            Ok(true) => {}
            Ok(false) => {
                verdict.verdict = "fail".into();
                verdict.reason = Some(format!("前置条件不成立：{}", constraint));
                return verdict;
            }
            Err(err) => {
                verdict.reason = Some(format!("条件无法求值：{}（{}）", constraint, err));
                return verdict;
            }
        }
    }
    let computed = match eval_rule_expression(rule, &scope) {
        Ok(value) => value,
        Err(err) => {
            verdict.reason = Some(format!("公式无法求值：{}", err));
            return verdict;
        }
    };
    verdict.expected = Some(computed);
    if rule.claim.is_empty() {
        verdict.verdict = "pass".into();
        verdict.actual = Some(computed);
        verdict.detail = Some(format!("测算值 {}", fmt_num(computed)));
        return verdict;
    }
    let Some(claimed) = facts.values.get(&rule.claim).copied() else {
        verdict.metric = Some(rule.claim.clone());
        verdict.reason = Some(format!("结论未提供测算字段 {}，无法比对", rule.claim));
        return verdict;
    };
    verdict.metric = Some(rule.claim.clone());
    verdict.actual = Some(claimed);
    let tol = rule.tolerance.clone().unwrap_or_default();
    let allowed = tol.absolute.max(tol.relative * computed.abs());
    if (claimed - computed).abs() <= allowed {
        verdict.verdict = "pass".into();
        verdict.detail = Some(format!(
            "测算 {}，结论 {}，容差 {}",
            fmt_num(computed),
            fmt_num(claimed),
            fmt_num(allowed)
        ));
    } else {
        verdict.verdict = "fail".into();
        verdict.detail = Some(format!(
            "结论 {} 与测算 {} 偏差超出容差 {}",
            fmt_num(claimed),
            fmt_num(computed),
            fmt_num(allowed)
        ));
    }
    verdict
}

/// Optional piecewise expressions are data in a frozen package. No implicit
/// default, first-match priority, or guessed boundary is permitted.
fn eval_rule_expression(rule: &RuleDef, scope: &BTreeMap<String, f64>) -> Result<f64, String> {
    let Some(cases) = rule.params.get("cases") else {
        return eval_expression(&rule.expr, scope);
    };
    let cases = cases.as_array().ok_or("分段规则 cases 必须为数组")?;
    let mut matched = Vec::new();
    for case in cases {
        let conditions = case["when"]
            .as_array()
            .filter(|c| !c.is_empty())
            .ok_or("每个分段必须提供非空 when")?;
        let mut hit = true;
        for condition in conditions {
            hit &= eval_condition(condition.as_str().ok_or("分段条件必须为字符串")?, scope)?;
        }
        if hit {
            matched.push(case["expr"].as_str().ok_or("分段缺 expr")?);
        }
    }
    if matched.len() != 1 {
        return Err(format!(
            "分段规则命中 {} 项，边界缺失或区间重叠，需补齐领域规则；不能默认零扣分",
            matched.len()
        ));
    }
    eval_expression(matched[0], scope)
}

pub fn validate_formula_cases(rule: &RuleDef, vars: &BTreeMap<String, f64>) -> Result<(), String> {
    if let Some(cases) = rule.params.get("cases") {
        let cases = cases
            .as_array()
            .filter(|c| !c.is_empty())
            .ok_or("cases 必须为非空数组")?;
        for case in cases {
            let conditions = case["when"]
                .as_array()
                .filter(|c| !c.is_empty())
                .ok_or("分段条件不可为空")?;
            for condition in conditions {
                validate_condition(condition.as_str().ok_or("条件必须为字符串")?, vars)?;
            }
            validate_expression(case["expr"].as_str().ok_or("分段缺 expr")?, vars)?;
        }
    }
    Ok(())
}

fn eval_assert(rule: &RuleDef, evidence: &EvidenceContext) -> RuleVerdict {
    let mut verdict = RuleVerdict::new(rule, "not_evaluable");
    match rule.assert.as_str() {
        "evidence_locator" => {
            if evidence.count == 0 {
                verdict.reason = Some("未引用任何证据".into());
                return verdict;
            }
            verdict.verdict = if evidence.all_have_locator {
                "pass"
            } else {
                "fail"
            }
            .into();
            verdict.detail = Some(if evidence.all_have_locator {
                format!("引用证据 {} 条，均具备原文定位", evidence.count)
            } else {
                format!("引用证据 {} 条，存在缺少原文定位的证据", evidence.count)
            });
        }
        "evidence_authority_min" => {
            let min = rule
                .params
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("A");
            if evidence.count == 0 {
                verdict.reason = Some("未引用任何证据".into());
                return verdict;
            }
            let ok = evidence
                .authorities
                .iter()
                .any(|a| authority_rank(a) >= authority_rank(min));
            verdict.verdict = if ok { "pass" } else { "fail" }.into();
            // Source authority is provenance only: it is recorded and shown,
            // but it never rejects a numerically correct finding.
            verdict.advisory = true;
            verdict.detail = Some(format!(
                "要求至少 1 条 {} 级来源，实际：{}；来源等级仅作标记，不阻断计算",
                min,
                if evidence.authorities.is_empty() {
                    "未知".to_string()
                } else {
                    evidence.authorities.join("、")
                }
            ));
        }
        other => {
            verdict.reason = Some(format!("不支持的断言：{}", other));
        }
    }
    verdict
}

/// A > B > C > unknown. Lexicographic comparison is wrong ("B" >= "A").
pub fn authority_rank(level: &str) -> u8 {
    match level.trim().to_ascii_uppercase().as_str() {
        "A" => 3,
        "B" => 2,
        "C" => 1,
        _ => 0,
    }
}

pub fn fmt_num(value: f64) -> String {
    if (value - value.round()).abs() < 1e-9 {
        format!("{}", value.round() as i64)
    } else {
        let mut s = format!("{:.6}", value);
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
        s
    }
}

/* ------------------------------------------------------------------ *
 * Minimal arithmetic expression evaluator
 * ------------------------------------------------------------------ */

pub fn eval_expression(expr: &str, vars: &BTreeMap<String, f64>) -> Result<f64, String> {
    let tokens = tokenize(expr)?;
    let mut parser = ExprParser {
        tokens,
        pos: 0,
        vars,
        lenient: false,
    };
    let value = parser.parse_expr()?;
    if parser.pos != parser.tokens.len() {
        return Err(format!("多余的内容：{:?}", parser.tokens[parser.pos]));
    }
    Ok(value)
}

/// Evaluate a comparison such as `EQU != 0`, `Dm < 1` or the chained form
/// `0 <= Dm < 1`. A bare expression is truthy when it is not zero.
pub fn eval_condition(expr: &str, vars: &BTreeMap<String, f64>) -> Result<bool, String> {
    let (operands, operators) = split_comparisons(expr)?;
    if operators.is_empty() {
        return Ok(eval_expression(expr, vars)? != 0.0);
    }
    let mut values = Vec::with_capacity(operands.len());
    for operand in &operands {
        values.push(eval_expression(operand, vars)?);
    }
    for (index, op) in operators.iter().enumerate() {
        let left = values[index];
        let right = values[index + 1];
        let ok = match *op {
            "!=" => (left - right).abs() > 1e-12,
            "==" => (left - right).abs() <= 1e-12,
            "<" => left < right,
            "<=" => left <= right,
            ">" => left > right,
            ">=" => left >= right,
            other => return Err(format!("不支持的比较符：{}", other)),
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Split on top-level comparison operators. Iterates on character boundaries so
/// non-ASCII identifiers cannot panic; supports chained comparisons.
fn split_comparisons(expr: &str) -> Result<(Vec<&str>, Vec<&'static str>), String> {
    const OPS: [(&str, &str); 6] = [
        ("!=", "!="),
        ("==", "=="),
        ("<=", "<="),
        (">=", ">="),
        ("<", "<"),
        (">", ">"),
    ];
    let mut operands: Vec<&str> = Vec::new();
    let mut operators: Vec<&'static str> = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut iter = expr.char_indices().peekable();
    while let Some((index, ch)) = iter.next() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth != 0 {
            continue;
        }
        let rest = &expr[index..];
        let mut matched: Option<(&'static str, usize)> = None;
        for (token, canonical) in OPS {
            if rest.starts_with(token) {
                matched = Some((canonical, token.len()));
                break;
            }
        }
        if let Some((canonical, len)) = matched {
            operands.push(&expr[start..index]);
            operators.push(canonical);
            for _ in 1..len {
                iter.next();
            }
            start = index + len;
        }
    }
    operands.push(&expr[start..]);
    for operand in &operands {
        if operand.trim().is_empty() {
            return Err(format!("比较表达式缺少操作数：{}", expr));
        }
    }
    Ok((operands, operators))
}

/// Syntax/variable check used by package lint. Arithmetic is not required to
/// succeed (dummy inputs may divide by zero), but typos must be rejected.
pub fn validate_expression(expr: &str, variables: &BTreeMap<String, f64>) -> Result<(), String> {
    let tokens = tokenize(expr)?;
    let mut parser = ExprParser {
        tokens,
        pos: 0,
        vars: variables,
        lenient: true,
    };
    parser.parse_expr()?;
    if parser.pos != parser.tokens.len() {
        return Err(format!("多余的内容：{:?}", parser.tokens[parser.pos]));
    }
    Ok(())
}

pub fn validate_condition(
    condition: &str,
    variables: &BTreeMap<String, f64>,
) -> Result<(), String> {
    let (operands, operators) = split_comparisons(condition)?;
    for operand in &operands {
        validate_expression(operand, variables)?;
    }
    if operators.len() + 1 != operands.len() {
        return Err("比较表达式结构不完整".into());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Ident(String),
    Op(char),
    LParen,
    RParen,
}

fn tokenize(expr: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || c == '.' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            let num = text
                .parse::<f64>()
                .map_err(|_| format!("非法数字：{}", text))?;
            tokens.push(Token::Num(num));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(Token::Ident(chars[start..i].iter().collect()));
            continue;
        }
        match c {
            '+' | '-' | '*' | '/' => tokens.push(Token::Op(c)),
            '(' => tokens.push(Token::LParen),
            ')' => tokens.push(Token::RParen),
            other => return Err(format!("非法字符：{}", other)),
        }
        i += 1;
    }
    Ok(tokens)
}

struct ExprParser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    vars: &'a BTreeMap<String, f64>,
    /// Build-time validation: arithmetic problems (e.g. division by a dummy
    /// zero) are tolerated, syntax/variable errors are not.
    lenient: bool,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut value = self.parse_term()?;
        while let Some(Token::Op(op @ ('+' | '-'))) = self.peek().cloned() {
            self.pos += 1;
            let rhs = self.parse_term()?;
            value = if op == '+' { value + rhs } else { value - rhs };
        }
        Ok(value)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut value = self.parse_factor()?;
        while let Some(Token::Op(op @ ('*' | '/'))) = self.peek().cloned() {
            self.pos += 1;
            let rhs = self.parse_factor()?;
            if op == '*' {
                value *= rhs;
            } else if rhs == 0.0 {
                if self.lenient {
                    value = f64::NAN;
                } else {
                    return Err("除以零".into());
                }
            } else {
                value /= rhs;
            }
        }
        Ok(value)
    }

    fn parse_factor(&mut self) -> Result<f64, String> {
        match self.peek().cloned() {
            Some(Token::Num(n)) => {
                self.pos += 1;
                Ok(n)
            }
            Some(Token::Ident(name)) => {
                self.pos += 1;
                self.vars
                    .get(&name)
                    .copied()
                    .ok_or_else(|| format!("缺少变量 {}", name))
            }
            Some(Token::LParen) => {
                self.pos += 1;
                let value = self.parse_expr()?;
                match self.peek() {
                    Some(Token::RParen) => {
                        self.pos += 1;
                        Ok(value)
                    }
                    _ => Err("括号不匹配".into()),
                }
            }
            Some(Token::Op('-')) => {
                self.pos += 1;
                let value = self.parse_factor()?;
                Ok(-value)
            }
            other => Err(format!("无法解析：{:?}", other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(pairs: &[(&str, f64)]) -> FactSet {
        let mut out = FactSet::default();
        for (k, v) in pairs {
            out.values.insert(k.to_string(), *v);
        }
        out
    }

    fn threshold_rule() -> RuleDef {
        RuleDef {
            id: "K-RULE-FIN-01".into(),
            authority: "B".into(),
            status: "confirmed".into(),
            check: "threshold".into(),
            metric: "financials.metrics.ebitda_margin.latest".into(),
            op: "<".into(),
            value: 0.10,
            severity: "error".into(),
            business_meaning: "EBITDA 利润率低于 10%".into(),
            ..Default::default()
        }
    }

    #[test]
    fn threshold_three_states() {
        let rule = threshold_rule();
        let ev = EvidenceContext::default();

        let fail = evaluate_one(
            &rule,
            &facts(&[("financials.metrics.ebitda_margin.latest", 0.03)]),
            &ev,
        );
        assert_eq!(fail.verdict, "fail");
        assert!(fail.blocks());

        let pass = evaluate_one(
            &rule,
            &facts(&[("financials.metrics.ebitda_margin.latest", 0.2)]),
            &ev,
        );
        assert_eq!(pass.verdict, "pass");

        let na = evaluate_one(&rule, &FactSet::default(), &ev);
        assert_eq!(na.verdict, "not_evaluable");
        assert!(!na.blocks());
    }

    #[test]
    fn b_pending_rule_cannot_block() {
        let mut rule = threshold_rule();
        rule.status = "pending".into();
        let verdict = evaluate_one(
            &rule,
            &facts(&[("financials.metrics.ebitda_margin.latest", 0.01)]),
            &EvidenceContext::default(),
        );
        assert_eq!(verdict.verdict, "fail");
        assert!(!verdict.blocks(), "B+pending must degrade to warning");
        assert_eq!(verdict.severity, "warning");
    }

    #[test]
    fn c_level_rule_never_errors() {
        let mut rule = threshold_rule();
        rule.authority = "C".into();
        rule.status = "confirmed".into();
        assert_eq!(rule.effective_severity(), "warning");
    }

    #[test]
    fn formula_recomputes_and_compares_claim() {
        let rule = RuleDef {
            id: "K-CALC-LIMIT-01".into(),
            authority: "B".into(),
            status: "confirmed".into(),
            check: "formula".into(),
            expr: "((Dm/(1-Dm) - L0/EQU) * NA + L0) * Di * C * M".into(),
            inputs: [
                ("L0", "cli.L0"),
                ("EQU", "cli.EQU"),
                ("NA", "cli.NA"),
                ("Dm", "cli.Dm"),
                ("Di", "cli.Di"),
                ("C", "cli.C"),
                ("M", "cli.M"),
            ]
            .iter()
            .map(|(k, m)| {
                (
                    k.to_string(),
                    RuleInput {
                        metric: (*m).to_string(),
                        required: true,
                    },
                )
            })
            .collect(),
            constraints: vec!["EQU != 0".into(), "Dm < 1".into()],
            tolerance: Some(Tolerance {
                absolute: 1.0,
                relative: 0.0,
            }),
            claim: "cli.amount".into(),
            severity: "error".into(),
            ..Default::default()
        };
        let f = facts(&[
            ("cli.L0", 99092656484.29),
            ("cli.EQU", 54710952324.0),
            ("cli.NA", 47064961957.18),
            ("cli.Dm", 0.185918130112303),
            ("cli.Di", 0.288689867440471),
            ("cli.C", 1.0),
            ("cli.M", 1.0),
            ("cli.amount", 7100913259.0),
        ]);
        let verdict = evaluate_one(&rule, &f, &EvidenceContext::default());
        assert_eq!(verdict.verdict, "pass", "{:?}", verdict);

        let mut wrong = f.clone();
        wrong.values.insert("cli.amount".into(), 9000000000.0);
        let verdict = evaluate_one(&rule, &wrong, &EvidenceContext::default());
        assert_eq!(verdict.verdict, "fail");
        assert!(verdict.blocks());
    }

    #[test]
    fn formula_missing_input_is_not_evaluable() {
        let rule = RuleDef {
            check: "formula".into(),
            expr: "A * B".into(),
            inputs: [("A", "a"), ("B", "b")]
                .iter()
                .map(|(k, m)| {
                    (
                        k.to_string(),
                        RuleInput {
                            metric: (*m).to_string(),
                            required: true,
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        let verdict = evaluate_one(&rule, &facts(&[("a", 1.0)]), &EvidenceContext::default());
        assert_eq!(verdict.verdict, "not_evaluable");
        assert!(verdict.reason.unwrap().contains("B"));
    }

    #[test]
    fn raw_negative_base_is_evidence_but_invalid_growth_claim_still_fails() {
        let mut rule = RuleDef {
            check: "formula".into(),
            expr: "(N / P - 1) * 100".into(),
            claim: "growth".into(),
            constraints: vec!["P > 0".into()],
            authority: "B".into(),
            status: "confirmed".into(),
            severity: "error".into(),
            inputs: [("N", "current"), ("P", "prior")]
                .iter()
                .map(|(k, m)| {
                    (
                        k.to_string(),
                        RuleInput {
                            metric: m.to_string(),
                            required: true,
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        let evidence = EvidenceContext::default();
        for base in [-10.0, 0.0] {
            let raw = facts(&[("current", -20.0), ("prior", base)]);
            let verdict = evaluate_one(&rule, &raw, &evidence);
            assert_eq!(verdict.verdict, "not_evaluable");
            assert!(!verdict.blocks());
            let mut claimed = raw.clone();
            claimed.values.insert("growth".into(), 100.0);
            assert!(evaluate_one(&rule, &claimed, &evidence).blocks());
            let mut computation = rule.clone();
            computation.claim.clear();
            assert!(evaluate_one(&computation, &raw, &evidence).blocks());
        }
        rule.claim.clear();
        let loss = evaluate_one(
            &rule,
            &facts(&[("current", -20.0), ("prior", 10.0)]),
            &evidence,
        );
        assert_eq!(loss.verdict, "pass");
        assert_eq!(loss.actual, Some(-300.0));
    }

    #[test]
    fn expression_parser_handles_precedence_and_parens() {
        let vars = BTreeMap::new();
        assert_eq!(eval_expression("1 + 2 * 3", &vars).unwrap(), 7.0);
        assert_eq!(eval_expression("(1 + 2) * 3", &vars).unwrap(), 9.0);
        assert_eq!(eval_expression("-2 * 3", &vars).unwrap(), -6.0);
        assert!(eval_expression("1 / 0", &vars).is_err());
    }

    #[test]
    fn assert_evidence_locator() {
        let rule = RuleDef {
            check: "assert".into(),
            assert: "evidence_locator".into(),
            severity: "error".into(),
            authority: "A".into(),
            status: "confirmed".into(),
            ..Default::default()
        };
        let ok = EvidenceContext {
            authorities: vec!["A".into()],
            all_have_locator: true,
            count: 1,
        };
        assert_eq!(
            evaluate_one(&rule, &FactSet::default(), &ok).verdict,
            "pass"
        );
        let bad = EvidenceContext {
            authorities: vec!["A".into()],
            all_have_locator: false,
            count: 1,
        };
        assert_eq!(
            evaluate_one(&rule, &FactSet::default(), &bad).verdict,
            "fail"
        );
        let none = EvidenceContext::default();
        assert_eq!(
            evaluate_one(&rule, &FactSet::default(), &none).verdict,
            "not_evaluable"
        );
    }
}

#[cfg(test)]
mod assert_tests {
    use super::*;

    fn authority_rule() -> RuleDef {
        RuleDef {
            id: "K-ASSERT-EVD-INDUSTRY-A".into(),
            check: "assert".into(),
            assert: "evidence_authority_min".into(),
            params: [("level".to_string(), serde_json::json!("A"))]
                .into_iter()
                .collect(),
            severity: "warning".into(),
            authority: "B".into(),
            status: "pending".into(),
            ..Default::default()
        }
    }

    #[test]
    fn authority_min_compares_by_rank_not_lexicographically() {
        let rule = authority_rule();
        let b_only = EvidenceContext {
            authorities: vec!["B".into(), "B".into()],
            all_have_locator: true,
            count: 2,
        };
        assert_eq!(
            evaluate_one(&rule, &FactSet::default(), &b_only).verdict,
            "fail",
            "B 级来源不应满足 A 级要求"
        );
        let has_a = EvidenceContext {
            authorities: vec!["B".into(), "A".into()],
            all_have_locator: true,
            count: 2,
        };
        assert_eq!(
            evaluate_one(&rule, &FactSet::default(), &has_a).verdict,
            "pass"
        );
    }

    #[test]
    fn locator_detail_reads_correctly_when_complete() {
        let rule = RuleDef {
            check: "assert".into(),
            assert: "evidence_locator".into(),
            authority: "A".into(),
            status: "confirmed".into(),
            severity: "error".into(),
            ..Default::default()
        };
        let ctx = EvidenceContext {
            authorities: vec!["B".into()],
            all_have_locator: true,
            count: 1,
        };
        let verdict = evaluate_one(&rule, &FactSet::default(), &ctx);
        assert_eq!(verdict.verdict, "pass");
        assert!(verdict.detail.unwrap().contains("均具备原文定位"));
    }

    #[test]
    fn authority_below_minimum_is_advisory_and_never_blocks() {
        let mut rule = authority_rule();
        rule.severity = "error".into();
        rule.status = "confirmed".into();
        let b_only = EvidenceContext {
            authorities: vec!["B".into()],
            all_have_locator: true,
            count: 1,
        };
        let verdict = evaluate_one(&rule, &FactSet::default(), &b_only);
        // The shortfall is still recorded for provenance...
        assert_eq!(verdict.verdict, "fail");
        assert!(verdict.advisory);
        assert!(verdict.detail.as_deref().unwrap_or("").contains("仅作标记"));
        // ...but it must not reject an otherwise valid calculation.
        assert!(!verdict.blocks_calculation());
        assert!(!verdict.blocks());
    }
}

#[cfg(test)]
mod severity_and_condition_tests {
    use super::*;

    fn rule(severity: &str, authority: &str, status: &str) -> RuleDef {
        RuleDef {
            id: "K-R".into(),
            authority: authority.into(),
            status: status.into(),
            severity: severity.into(),
            check: "threshold".into(),
            metric: "m".into(),
            op: "<".into(),
            value: 1.0,
            unit: "ratio".into(),
            ..Default::default()
        }
    }

    #[test]
    fn severity_decision_table() {
        assert_eq!(
            rule("error", "A", "confirmed").effective_severity(),
            "error"
        );
        assert_eq!(
            rule("error", "A", "pending").effective_severity(),
            "warning"
        );
        assert_eq!(
            rule("error", "B", "confirmed").effective_severity(),
            "error"
        );
        assert_eq!(
            rule("error", "B", "pending").effective_severity(),
            "warning"
        );
        assert_eq!(
            rule("error", "C", "confirmed").effective_severity(),
            "warning"
        );
        assert_eq!(
            rule("warning", "A", "confirmed").effective_severity(),
            "warning"
        );
    }

    #[test]
    fn a_pending_rule_cannot_block() {
        let verdict = evaluate_one(
            &rule("error", "A", "pending"),
            &{
                let mut f = FactSet::default();
                f.values.insert("m".into(), 0.1);
                f
            },
            &EvidenceContext::default(),
        );
        assert_eq!(verdict.verdict, "fail");
        assert!(!verdict.blocks());
    }

    #[test]
    fn chained_comparisons_work() {
        let mut vars = BTreeMap::new();
        vars.insert("Dm".to_string(), 0.5);
        assert!(eval_condition("0 <= Dm < 1", &vars).unwrap());
        vars.insert("Dm".to_string(), 1.2);
        assert!(!eval_condition("0 <= Dm < 1", &vars).unwrap());
    }

    #[test]
    fn non_ascii_conditions_do_not_panic() {
        let mut vars = BTreeMap::new();
        vars.insert("负债率".to_string(), 0.6);
        assert!(eval_condition("负债率 < 1", &vars).unwrap());
        assert!(eval_condition("0 <= 负债率 < 1", &vars).unwrap());
        let mut vars = BTreeMap::new();
        vars.insert("利润率".to_string(), 0.2);
        assert!(!eval_condition("利润率 != 0.2", &vars).unwrap());
    }

    #[test]
    fn broken_condition_is_an_error_not_a_panic() {
        let vars = BTreeMap::new();
        assert!(eval_condition("1 <", &vars).is_err());
    }
}
