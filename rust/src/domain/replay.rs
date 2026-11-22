//! Fixture replay: proves a package is internally consistent.
//!
//! Replay can only show that the same inputs reproduce the same verdicts and
//! numbers. It does *not* prove the rules are correct — that requires a human
//! sampling back to the original source document (see design §9.2).

use crate::domain::checker::{evaluate, FactSet, RuleDef};
use crate::domain::manifest::LoadedFixture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayExpectation {
    /// rule id -> pass | fail | not_evaluable
    #[serde(default)]
    pub verdicts: BTreeMap<String, String>,
    /// rule id -> expected computed number (formula rules)
    #[serde(default)]
    pub computed: BTreeMap<String, Value>,
    /// rule id -> absolute tolerance for `computed` (default: 0.1% relative)
    #[serde(default)]
    pub tolerances: BTreeMap<String, f64>,
    #[serde(default)]
    pub notes: Vec<String>,
    /// A fixture may intentionally cover only part of the rule set.
    #[serde(default)]
    pub allow_uncovered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayResult {
    pub rule_id: String,
    pub ok: bool,
    pub expected: String,
    pub actual: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayReport {
    pub case: String,
    pub results: Vec<ReplayResult>,
    pub passed: usize,
    pub failed: usize,
    /// Blocking rules with no expectation in this fixture.
    pub uncovered: Vec<String>,
    pub allow_uncovered: bool,
}

impl ReplayReport {
    pub fn ok(&self) -> bool {
        self.failed == 0
            && !self.results.is_empty()
            && (self.allow_uncovered || self.uncovered.is_empty())
    }
}

pub fn replay(fixtures: &[LoadedFixture], rules: &[RuleDef]) -> Vec<ReplayReport> {
    fixtures
        .iter()
        .map(|fixture| replay_one(fixture, rules))
        .collect()
}

fn replay_one(fixture: &LoadedFixture, rules: &[RuleDef]) -> ReplayReport {
    let facts = FactSet::from_json(&Value::Object(
        fixture
            .facts
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    ));
    let verdicts = evaluate(rules, &facts, &fixture.evidence);
    let mut report = ReplayReport {
        allow_uncovered: fixture.expect.allow_uncovered,
        uncovered: rules
            .iter()
            // Only rules that can actually block need coverage; advisory (B+pending)
            // and evidence asserts (no evidence context in fixture replay) do not.
            .filter(|rule| rule.effective_severity() == "error" && rule.check != "assert")
            .filter(|rule| {
                !fixture.expect.verdicts.contains_key(&rule.id)
                    && !fixture.expect.computed.contains_key(&rule.id)
            })
            .map(|rule| rule.id.clone())
            .collect(),
        case: if fixture.case.is_empty() {
            fixture
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            fixture.case.clone()
        },
        ..Default::default()
    };

    for (rule_id, expected) in &fixture.expect.verdicts {
        match verdicts.iter().find(|v| &v.rule_id == rule_id) {
            None => {
                report.failed += 1;
                report.results.push(ReplayResult {
                    rule_id: rule_id.clone(),
                    ok: false,
                    expected: expected.clone(),
                    actual: "规则未加载".into(),
                    message: Some("fixture 引用了包内不存在的规则".into()),
                });
            }
            Some(verdict) => {
                let ok = &verdict.verdict == expected;
                if ok {
                    report.passed += 1;
                } else {
                    report.failed += 1;
                }
                report.results.push(ReplayResult {
                    rule_id: rule_id.clone(),
                    ok,
                    expected: expected.clone(),
                    actual: verdict.verdict.clone(),
                    message: verdict.reason.clone().or(verdict.detail.clone()),
                });
            }
        }
    }

    for (rule_id, expected_value) in &fixture.expect.computed {
        let Some(expected) = expected_value.as_f64() else {
            report.failed += 1;
            report.results.push(ReplayResult {
                rule_id: rule_id.clone(),
                ok: false,
                expected: json_number(expected_value),
                actual: "非法期望值".into(),
                message: Some("computed 期望必须是数字".into()),
            });
            continue;
        };
        match verdicts.iter().find(|v| &v.rule_id == rule_id) {
            None => {
                report.failed += 1;
                report.results.push(ReplayResult {
                    rule_id: rule_id.clone(),
                    ok: false,
                    expected: json_number(expected_value),
                    actual: "规则未加载".into(),
                    message: Some("fixture 引用了包内不存在的规则".into()),
                });
            }
            Some(verdict) => match verdict.expected {
                None => {
                    report.failed += 1;
                    report.results.push(ReplayResult {
                        rule_id: rule_id.clone(),
                        ok: false,
                        expected: json_number(expected_value),
                        actual: "未产生测算值".into(),
                        message: verdict.reason.clone(),
                    });
                }
                Some(actual) => {
                    let tolerance = fixture
                        .expect
                        .tolerances
                        .get(rule_id)
                        .copied()
                        .unwrap_or_else(|| (expected.abs() * 1e-3).max(1e-9));
                    let ok = (actual - expected).abs() <= tolerance;
                    if ok {
                        report.passed += 1;
                    } else {
                        report.failed += 1;
                    }
                    report.results.push(ReplayResult {
                        rule_id: rule_id.clone(),
                        ok,
                        expected: json_number(expected_value),
                        actual: crate::domain::checker::fmt_num(actual),
                        message: None,
                    });
                }
            },
        }
    }

    report
}

fn json_number(value: &Value) -> String {
    value
        .as_f64()
        .map(crate::domain::checker::fmt_num)
        .unwrap_or_else(|| value.to_string())
}

/// Per-case allowUncovered cannot waive aggregate coverage of a full build.
/// Formula success needs an independently recorded numeric expectation as well
/// as a matching claim. Missing-data coverage must actually omit input data.
pub fn coverage_gaps(fixtures: &[LoadedFixture], rules: &[RuleDef]) -> Vec<(String, Vec<String>)> {
    let mut covered: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for fixture in fixtures {
        let report = replay_one(fixture, rules);
        if !report.ok() {
            continue;
        }
        for rule in rules {
            let modes = covered.entry(rule.id.clone()).or_default();
            match fixture.expect.verdicts.get(&rule.id).map(String::as_str) {
                Some("pass") if rule.check != "formula"
                    || fixture.expect.computed.contains_key(&rule.id) => { modes.insert("pass"); }
                Some("fail") => { modes.insert("fail"); }
                Some("not_evaluable") => {
                    let input_missing = match rule.check.as_str() {
                        "formula" => rule.inputs.values().any(|input| !fixture.facts.contains_key(&input.metric)),
                        "threshold" => !fixture.facts.contains_key(&rule.metric),
                        "assert" => fixture.evidence.count == 0,
                        _ => false,
                    };
                    if input_missing { modes.insert("missing"); }
                }
                _ => {}
            }
        }
    }
    rules.iter().filter_map(|rule| {
        let required: &[&str] = if rule.check == "formula" { &["pass", "missing"] }
            else { &["pass", "fail", "missing"] };
        let gaps: Vec<_> = required.iter()
            .filter(|mode| covered.get(&rule.id).is_none_or(|modes| !modes.contains(**mode)))
            .map(|mode| (*mode).to_string()).collect();
        (!gaps.is_empty()).then(|| (rule.id.clone(), gaps))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::checker::{EvidenceContext, RuleInput, Tolerance};
    use std::path::PathBuf;

    fn threshold_rule() -> RuleDef {
        RuleDef {
            id: "K-RULE-FIN-01".into(),
            authority: "B".into(),
            status: "confirmed".into(),
            check: "threshold".into(),
            metric: "ebitda".into(),
            op: "<".into(),
            value: 0.10,
            unit: "ratio".into(),
            severity: "error".into(),
            ..Default::default()
        }
    }

    fn fixture(facts: &[(&str, f64)], verdicts: &[(&str, &str)]) -> LoadedFixture {
        LoadedFixture {
            case: "case-a".into(),
            path: PathBuf::from("case-a.json"),
            evidence: EvidenceContext::default(),
            facts: facts
                .iter()
                .map(|(k, v)| (k.to_string(), Value::from(*v)))
                .collect(),
            expect: ReplayExpectation {
                verdicts: verdicts
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn replay_matches_expected_verdict() {
        let reports = replay(
            &[fixture(&[("ebitda", 0.03)], &[("K-RULE-FIN-01", "fail")])],
            &[threshold_rule()],
        );
        assert!(reports[0].ok(), "{:?}", reports[0]);
        assert_eq!(reports[0].passed, 1);
    }

    #[test]
    fn replay_flags_mismatch_and_missing_rule() {
        let reports = replay(
            &[fixture(
                &[("ebitda", 0.30)],
                &[("K-RULE-FIN-01", "fail"), ("K-RULE-MISSING", "pass")],
            )],
            &[threshold_rule()],
        );
        assert!(!reports[0].ok());
        assert_eq!(reports[0].failed, 2);
    }

    #[test]
    fn replay_compares_computed_formula_value() {
        let rule = RuleDef {
            id: "K-CALC-01".into(),
            authority: "B".into(),
            status: "confirmed".into(),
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
            constraints: vec!["A > 0".into()],
            tolerance: Some(Tolerance {
                absolute: 1.0,
                relative: 0.0,
            }),
            ..Default::default()
        };
        let mut fx = fixture(&[("a", 3.0), ("b", 4.0)], &[]);
        fx.expect
            .computed
            .insert("K-CALC-01".into(), Value::from(12.0));
        let reports = replay(&[fx], &[rule]);
        assert!(reports[0].ok(), "{:?}", reports[0]);
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::domain::checker::{EvidenceContext, RuleDef};
    use std::path::PathBuf;

    fn fixture_with(expect: ReplayExpectation) -> LoadedFixture {
        LoadedFixture {
            case: "c".into(),
            path: PathBuf::from("c.json"),
            facts: Default::default(),
            evidence: EvidenceContext::default(),
            expect,
        }
    }

    #[test]
    fn empty_expectation_is_not_ok() {
        let report = replay(&[fixture_with(ReplayExpectation::default())], &[]);
        assert!(!report[0].ok());
    }

    #[test]
    fn uncovered_blocking_rule_fails_unless_allowed() {
        let rule = RuleDef {
            id: "K-RULE-NEW-BLOCK".into(),
            authority: "A".into(),
            status: "confirmed".into(),
            severity: "error".into(),
            check: "threshold".into(),
            metric: "m".into(),
            op: "<".into(),
            value: 1.0,
            unit: "ratio".into(),
            ..Default::default()
        };
        let reports = replay(
            &[fixture_with(ReplayExpectation::default())],
            &[rule.clone()],
        );
        assert!(!reports[0].ok());
        assert_eq!(reports[0].uncovered, vec!["K-RULE-NEW-BLOCK"]);

        let allowed = ReplayExpectation {
            allow_uncovered: true,
            ..Default::default()
        };
        assert!(replay(&[fixture_with(allowed)], &[rule])[0].allow_uncovered);
    }

    #[test]
    fn advisory_rule_does_not_require_coverage() {
        let rule = RuleDef {
            id: "K-RULE-B-PENDING".into(),
            authority: "B".into(),
            status: "pending".into(),
            severity: "error".into(),
            check: "threshold".into(),
            metric: "m".into(),
            op: "<".into(),
            value: 1.0,
            unit: "ratio".into(),
            ..Default::default()
        };
        let mut expect = ReplayExpectation::default();
        // Give the fixture one real expectation so it is not "empty".
        expect
            .verdicts
            .insert("K-RULE-B-PENDING".into(), "not_evaluable".into());
        let reports = replay(&[fixture_with(expect)], &[rule]);
        assert!(reports[0].uncovered.is_empty());
        assert!(reports[0].ok());
    }
}
