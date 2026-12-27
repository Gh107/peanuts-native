// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::known::{KnownEntries, KnownEntry};
use crate::report::Report;
use crate::scenarios::Scenarios;
use crate::value::{
    as_number, fmt_limit, fmt_metric, fmt_pct, fmt_pct_number, is_truthy, quote_str, value_text,
};
use crate::warnings::WarningSink;

pub const PASS_STATUSES: &[&str] = &["PASS", "PASS-FALLBACK"];
pub const VERDICTS: &[&str] = &[
    "KNOWN",
    "NEW-FAIL",
    "FIXED",
    "NEW-SKIP",
    "REGRESSION",
    "REGRESSION?",
    "PASS",
    "SKIP",
    "NOT-RUN",
];
pub const ACTIONABLE: &[&str] = &["NEW-FAIL", "NEW-SKIP", "REGRESSION"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct VerdictRow {
    pub verdict: String,
    pub id: String,
    pub path: String,
    pub simulated: bool,
    pub reason: String,
    #[serde(serialize_with = "serialize_injected")]
    pub injected: String,
}

fn serialize_injected<S>(value: &str, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    if value.is_empty() {
        serializer.serialize_none()
    } else {
        serializer.serialize_str(value)
    }
}

#[derive(Clone, Debug, Default)]
pub struct JudgeOptions {
    pub state_diffs: Vec<String>,
    pub thermal_throttled: bool,
    pub injected: String,
    pub single_run: bool,
}

pub fn gate_state_diffs(diffs: &[String]) -> Vec<String> {
    diffs
        .iter()
        .filter(|diff| diff.starts_with("performance_mode "))
        .cloned()
        .collect()
}

pub fn injected_tag(name: &str) -> String {
    if name.is_empty() {
        String::new()
    } else {
        format!(" [injected={}]", name)
    }
}

pub fn injected_tags(verdicts: &[VerdictRow]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for row in verdicts {
        if !row.injected.is_empty() && !names.contains(&row.injected.as_str()) {
            names.push(&row.injected);
        }
    }
    names
        .iter()
        .map(|name| injected_tag(name))
        .collect::<String>()
}

pub fn row_is_legacy(row: &Value) -> bool {
    row.as_object()
        .is_some_and(|map| !map.contains_key("metrics"))
}

pub fn legacy_warn(report: &Report) -> Option<String> {
    let results = report.results();
    let total = results.len();
    let missing = results
        .iter()
        .filter(|row| row.is_object() && row_is_legacy(row))
        .count();
    if missing == 0 {
        return None;
    }
    Some(format!(
        "WARN legacy report: {}/{} results have no metrics; budgets and tracked metrics not checked for them",
        missing, total
    ))
}

pub fn judge_status(row: &Value) -> Vec<String> {
    let status = row.get("status").map(value_text).unwrap_or_default();
    if PASS_STATUSES.contains(&status.as_str()) || status == "SKIP" {
        return Vec::new();
    }
    let mut reason = format!("status={}", status);
    if let Some(Value::String(detail)) = row.get("detail") {
        if !detail.is_empty() {
            reason.push_str(": ");
            reason.push_str(detail);
        }
    }
    vec![reason]
}

fn row_version(row: &Value) -> i64 {
    match row.get("version") {
        None => 1,
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_u64().map(|value| value as i64))
            .unwrap_or(1),
        _ => 1,
    }
}

/// The known entry that names this row's scenario id and version, if any.
pub fn known_entry_for_row<'a>(row: &Value, known: &'a KnownEntries) -> Option<&'a KnownEntry> {
    let sid = row.get("id").and_then(Value::as_str)?;
    known.get(&(sid.to_string(), row_version(row)))
}

/// What a known row says in a verdict reason: its issue URL, else its note.
pub fn known_tag(entry: &KnownEntry) -> String {
    if entry.issue.is_empty() || entry.issue == "-" {
        if entry.note.is_empty() {
            "listed in known".to_string()
        } else {
            entry.note.clone()
        }
    } else {
        entry.issue.clone()
    }
}

/// Why a report row's `env` differs from the scenario's registry env, if it does.
pub fn env_mismatch(scenario: &crate::scenarios::Scenario, row: &Value) -> Option<String> {
    let expected = scenario.env.clone();
    let mut actual: Vec<(String, String)> = row
        .get("env")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|value| (key.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    actual.sort();
    if expected == actual {
        return None;
    }
    let show = |pairs: &[(String, String)]| {
        if pairs.is_empty() {
            "(none)".to_string()
        } else {
            pairs
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(",")
        }
    };
    Some(format!(
        "env mismatch: registry expects {}; report shows {}",
        show(&expected),
        show(&actual)
    ))
}

fn row_metrics(row: &Value) -> Option<&Map<String, Value>> {
    row.get("metrics").and_then(Value::as_object)
}

pub fn judge_budgets(row: &Value, scenario: Option<&crate::scenarios::Scenario>) -> Vec<String> {
    let Some(scenario) = scenario else {
        return Vec::new();
    };
    if row_is_legacy(row) {
        return Vec::new();
    }
    if row.get("status").and_then(Value::as_str) == Some("SKIP") {
        return Vec::new();
    }
    let empty = Map::new();
    let metrics = row_metrics(row).unwrap_or(&empty);
    let mut reasons: Vec<String> = Vec::new();
    for rule in &scenario.budgets {
        let metric = rule.metric();
        if let Some(when) = rule.when() {
            let mut applies = true;
            for (want_metric, want_value) in when {
                let current_num = as_number(metrics.get(want_metric));
                let want_num = as_number(Some(want_value));
                if current_num.is_none() || want_num.is_none() || current_num != want_num {
                    applies = false;
                    break;
                }
            }
            if !applies {
                continue;
            }
        }
        let Some(value) = metrics.get(metric) else {
            reasons.push(format!("{} missing", metric));
            continue;
        };
        let Some(number) = as_number(Some(value)) else {
            reasons.push(format!("{} is not a number", metric));
            continue;
        };
        if let Some(limit_value) = rule.get("min") {
            if let Some(limit) = as_number(Some(limit_value)) {
                if number < limit {
                    reasons.push(format!(
                        "{}={} < min {}",
                        metric,
                        fmt_metric(Some(value)),
                        fmt_limit(Some(limit_value))
                    ));
                }
            }
        }
        if let Some(limit_value) = rule.get("max") {
            if let Some(limit) = as_number(Some(limit_value)) {
                if number > limit {
                    reasons.push(format!(
                        "{}={} > max {}",
                        metric,
                        fmt_metric(Some(value)),
                        fmt_limit(Some(limit_value))
                    ));
                }
            }
        }
        if let Some(limit_value) = rule.get("eq") {
            if let Some(limit) = as_number(Some(limit_value)) {
                if number != limit {
                    reasons.push(format!(
                        "{}={} != eq {}",
                        metric,
                        fmt_metric(Some(value)),
                        fmt_limit(Some(limit_value))
                    ));
                }
            }
        }
    }
    reasons
}

fn baseline_spread_pct(baseline_row: &Value, metric: &str) -> Option<f64> {
    let spread = baseline_row.get("spread")?.as_object()?;
    let entry = spread.get(metric)?;
    let value = if entry.is_object() {
        as_number(entry.get("spread_pct"))
    } else {
        as_number(Some(entry))
    };
    match value {
        Some(value) if value >= 0.0 => Some(value),
        _ => None,
    }
}

pub fn judge_tracked(
    row: &Value,
    scenario: Option<&crate::scenarios::Scenario>,
    baseline_row: Option<&Value>,
) -> (Vec<String>, Vec<String>) {
    let (Some(scenario), Some(baseline_row)) = (scenario, baseline_row) else {
        return (Vec::new(), Vec::new());
    };
    if row_is_legacy(row) {
        return (Vec::new(), Vec::new());
    }
    let empty = Map::new();
    let metrics = row_metrics(row).unwrap_or(&empty);
    let base_empty = Map::new();
    let base_metrics = row_metrics(baseline_row).unwrap_or(&base_empty);
    let mut reasons: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for rule in &scenario.tracked {
        let metric = rule.metric();
        let current = as_number(metrics.get(metric));
        let baseline = as_number(base_metrics.get(metric));
        let Some(regress_pct_value) = rule.get("regress_pct") else {
            continue;
        };
        let Some(regress_pct) = as_number(Some(regress_pct_value)) else {
            continue;
        };
        let (Some(current), Some(baseline)) = (current, baseline) else {
            notes.push(format!("tracked {} skipped: missing metric", metric));
            continue;
        };
        let base_spread = baseline_spread_pct(baseline_row, metric);
        let mut rule_note: Option<String> = None;
        let allowed_pct;
        if let Some(base_spread) = base_spread {
            let doubled = 2.0 * base_spread;
            let derived = doubled.max(regress_pct);
            let cap_pct = rule.spread_cap_pct();
            let source = if doubled > regress_pct {
                "baseline spread"
            } else {
                "scenarios.toml"
            };
            let note = if derived > cap_pct {
                allowed_pct = cap_pct;
                format!(
                    "max(scenarios.toml {}%, 2 x baseline spread {:.2}% = {:.2}%) = {}% ({}; tolerance capped at {}%)",
                    fmt_pct(Some(regress_pct_value)),
                    base_spread,
                    doubled,
                    fmt_pct_number(derived),
                    source,
                    fmt_pct_number(cap_pct)
                )
            } else {
                allowed_pct = derived;
                format!(
                    "max(scenarios.toml {}%, 2 x baseline spread {:.2}% = {:.2}%) = {}% ({})",
                    fmt_pct(Some(regress_pct_value)),
                    base_spread,
                    doubled,
                    fmt_pct_number(allowed_pct),
                    source
                )
            };
            notes.push(format!(
                "tracked {} tolerance {}% ({})",
                metric,
                fmt_pct_number(allowed_pct),
                note
            ));
            rule_note = Some(note);
        } else {
            allowed_pct = regress_pct;
        }
        let (worse, pct_worse) = match rule.better() {
            Some("higher") => {
                let worse = current < baseline;
                let pct = if baseline != 0.0 {
                    (baseline - current) / baseline.abs() * 100.0
                } else if current < 0.0 {
                    f64::INFINITY
                } else {
                    0.0
                };
                (worse, pct)
            }
            Some("lower") => {
                let worse = current > baseline;
                let pct = if baseline != 0.0 {
                    (current - baseline) / baseline.abs() * 100.0
                } else if current > 0.0 {
                    f64::INFINITY
                } else {
                    0.0
                };
                (worse, pct)
            }
            _ => continue,
        };
        if worse && pct_worse > allowed_pct {
            let mut detail = format!(
                "{}={} (baseline {}, {:.2}% worse > {}%",
                metric,
                fmt_metric(metrics.get(metric)),
                fmt_metric(base_metrics.get(metric)),
                pct_worse,
                fmt_pct_number(allowed_pct)
            );
            if let Some(note) = &rule_note {
                detail.push_str(&format!(" [rule: {}]", note));
            }
            detail.push(')');
            reasons.push(detail);
        }
    }
    (reasons, notes)
}

pub fn baseline_spread_warnings(
    report: &Report,
    scenarios: &crate::scenarios::Scenarios,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for row in report.results() {
        let Some(sid) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(scenario) = scenarios.get(sid) else {
            continue;
        };
        for rule in &scenario.tracked {
            let metric = rule.metric();
            let Some(spread_pct) = baseline_spread_pct(row, metric) else {
                continue;
            };
            let Some(regress_pct) = rule.regress_pct() else {
                continue;
            };
            let doubled = 2.0 * spread_pct;
            let derived = doubled.max(regress_pct);
            let cap_pct = rule.spread_cap_pct();
            if derived > cap_pct {
                warnings.push(format!(
                    "baseline spread {} {} {:.2}% gives tolerance {}% (2 x spread {:.2}%), above the spread cap {}%; tolerance will be capped at {}%; consider recapturing",
                    sid,
                    metric,
                    spread_pct,
                    fmt_pct_number(derived),
                    doubled,
                    fmt_pct_number(cap_pct),
                    fmt_pct_number(cap_pct)
                ));
            }
        }
    }
    warnings
}

pub fn judge_report(
    report: &Report,
    scenarios: &Scenarios,
    known: &KnownEntries,
    baseline: Option<&Report>,
    options: &JudgeOptions,
    warnings: &mut WarningSink,
) -> Vec<VerdictRow> {
    if let Some(warn) = legacy_warn(report) {
        warnings.warn_deferred(warn);
    }
    let mut baseline_rows: HashMap<String, &Value> = HashMap::new();
    if let Some(baseline) = baseline {
        for entry in baseline.results() {
            if let Some(baseline_id) = entry.get("id").and_then(Value::as_str) {
                baseline_rows.insert(baseline_id.to_string(), entry);
            }
        }
    }
    let gate_diffs = gate_state_diffs(&options.state_diffs);
    let filter = report
        .get("filter")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let filtered = !filter.is_empty();
    let mut present: HashSet<String> = HashSet::new();
    let mut verdicts = Vec::new();
    for row in report.results() {
        let sid = row.get("id").map(value_text).unwrap_or_default();
        present.insert(sid.clone());
        let version = row_version(row);
        let status = row.get("status").map(value_text).unwrap_or_default();
        let path = row
            .get("path")
            .map(value_text)
            .unwrap_or_else(|| "?".to_string());
        let simulated = row.get("simulated").is_some_and(is_truthy);
        let scenario = scenarios.get(&sid);
        if scenario.is_none() {
            warnings.warn(format!(
                "unknown scenario id {} has no scenarios.toml entry; judging by status only",
                quote_str(&sid)
            ));
        }
        if let Some(scenario) = scenario {
            if scenario.version != version {
                warnings.warn(format!(
                    "scenario {} version {} differs from scenarios.toml version {}",
                    quote_str(&sid),
                    version,
                    scenario.version
                ));
            }
        }
        let baseline_row = baseline_rows.get(&sid).copied();
        let baseline_status = baseline_row.map(|entry| {
            entry
                .get("status")
                .map(value_text)
                .unwrap_or_else(|| "none".to_string())
        });
        let known_entry = known_entry_for_row(row, known);
        let known_fail = known_entry.is_some_and(|entry| entry.expect == "FAIL");
        let known_skip = known_entry.is_some_and(|entry| entry.expect == "SKIP");
        let mut failures = judge_status(row);
        let env_failure = scenario.and_then(|scenario| env_mismatch(scenario, row));
        if let Some(reason) = &env_failure {
            failures.push(reason.clone());
        }
        failures.extend(judge_budgets(row, scenario));
        let is_failing = !failures.is_empty();
        let is_skip = status == "SKIP";
        let is_pass = PASS_STATUSES.contains(&status.as_str()) && !is_failing;
        let (tracked, tracked_notes) = if is_pass {
            judge_tracked(row, scenario, baseline_row)
        } else {
            (Vec::new(), Vec::new())
        };
        let note_suffix = if tracked_notes.is_empty() {
            String::new()
        } else {
            format!("; {}", tracked_notes.join("; "))
        };
        let (verdict, reason);
        if is_failing && known_fail && env_failure.is_none() {
            let entry = known_entry.expect("known fail entry");
            let tag = known_tag(entry);
            verdict = "KNOWN".to_string();
            reason = format!("{} (known FAIL: {})", failures.join("; "), tag);
        } else if is_failing {
            verdict = "NEW-FAIL".to_string();
            reason = failures.join("; ");
        } else if is_pass
            && known_entry.is_some_and(|entry| entry.expect == "FAIL" || entry.expect == "SKIP")
        {
            let entry = known_entry.expect("known entry");
            verdict = "FIXED".to_string();
            reason = format!("known {} but now {}{}", entry.expect, status, note_suffix);
        } else if is_skip
            && baseline_status
                .as_deref()
                .is_some_and(|value| PASS_STATUSES.contains(&value))
            && !known_skip
        {
            verdict = "NEW-SKIP".to_string();
            reason = format!(
                "baseline was {}, now SKIP",
                baseline_status.as_deref().unwrap_or("")
            );
        } else if is_pass && !tracked.is_empty() {
            if options.single_run || options.thermal_throttled || !gate_diffs.is_empty() {
                verdict = "REGRESSION?".to_string();
                let mut parts = vec![format!("{}{}", tracked.join("; "), note_suffix)];
                if options.single_run {
                    parts.push("single run: rerun with --repeat 3 to confirm".to_string());
                }
                if options.thermal_throttled {
                    parts.push("device was thermally throttled".to_string());
                }
                if !gate_diffs.is_empty() {
                    parts.push(format!(
                        "device state differs from baseline ({}); rerun in the same state or re-baseline",
                        gate_diffs.join("; ")
                    ));
                }
                reason = parts.join("; ");
            } else {
                verdict = "REGRESSION".to_string();
                reason = format!("{}{}", tracked.join("; "), note_suffix);
            }
        } else if is_pass {
            verdict = "PASS".to_string();
            reason = format!("status={}{}", status, note_suffix);
        } else {
            verdict = "SKIP".to_string();
            reason = format!("status={}", status);
        }
        verdicts.push(VerdictRow {
            verdict,
            id: sid,
            path,
            simulated,
            reason,
            injected: options.injected.clone(),
        });
    }
    // A `new` scenario this report has and its baseline lacks is judged by status and budgets only (no tracked comparison): said once per report, so it stays visible
    // until the baseline is recorded again
    if baseline.is_some() {
        let unbaselined: Vec<&str> = scenarios
            .iter()
            .filter(|(sid, scenario)| {
                scenario.new && present.contains(*sid) && !baseline_rows.contains_key(*sid)
            })
            .map(|(sid, _)| sid)
            .collect();
        if !unbaselined.is_empty() {
            warnings.warn(format!(
                "new scenario(s) not in the baseline, judged by status and budgets only: {}",
                unbaselined.join(", ")
            ));
        }
    }
    for (sid, scenario) in scenarios.iter() {
        if present.contains(sid) {
            continue;
        }
        if scenario.new && !baseline_rows.contains_key(sid) {
            continue; // newer than the build that wrote the report and its baseline: no row, nothing to judge
        }
        let (verdict, path, reason) = if filtered {
            (
                "NOT-RUN",
                "-",
                format!("filtered out by filter {}", quote_str(&filter)),
            )
        } else {
            ("NEW-FAIL", "-", "scenario missing from report".to_string())
        };
        verdicts.push(VerdictRow {
            verdict: verdict.to_string(),
            id: sid.to_string(),
            path: path.to_string(),
            simulated: false,
            reason,
            injected: options.injected.clone(),
        });
    }
    verdicts
}

pub fn desktop_passed(row: &Value) -> bool {
    row["status"]
        .as_str()
        .is_some_and(|s| PASS_STATUSES.contains(&s))
}

fn format_line(row: &VerdictRow, detail: impl std::fmt::Display) -> String {
    format!("{}  {}  {detail}", row.verdict, row.id)
}

pub fn format_host_row(row: &VerdictRow) -> String {
    format_line(row, &row.reason)
}

pub fn format_row(row: &VerdictRow) -> String {
    let sim = if row.simulated { " [sim]" } else { "" };
    let inject = injected_tag(&row.injected);
    format_line(
        row,
        format_args!("{}{sim}{inject}  {}", row.path, row.reason),
    )
}

pub fn format_counts(verdicts: &[VerdictRow], names: &[&str]) -> String {
    let counts = names
        .iter()
        .map(|name| {
            let count = verdicts.iter().filter(|row| row.verdict == *name).count();
            format!("{}={}", name, count)
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("counts: {}{}", counts, injected_tags(verdicts))
}

pub fn format_text(verdicts: &[VerdictRow]) -> String {
    let mut lines: Vec<_> = verdicts.iter().map(format_row).collect();
    lines.push(format_counts(verdicts, VERDICTS));
    format!("{}\n", lines.join("\n"))
}

pub fn format_json(verdicts: &[VerdictRow]) -> String {
    serde_json::to_string_pretty(verdicts).expect("verdicts serialize")
}

pub fn exit_code(verdicts: &[VerdictRow]) -> i32 {
    if verdicts
        .iter()
        .any(|row| ACTIONABLE.contains(&row.verdict.as_str()))
    {
        return 1;
    }
    if verdicts.iter().any(|row| row.verdict == "REGRESSION?") {
        return 2;
    }
    0
}
