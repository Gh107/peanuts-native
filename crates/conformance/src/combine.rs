// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Number, Value};

use crate::error::InputError;
use crate::judge::{
    JudgeOptions, PASS_STATUSES, VerdictRow, gate_state_diffs, judge_report, judge_tracked,
    row_is_legacy,
};
use crate::known::KnownEntries;
use crate::report::Report;
use crate::scenarios::Scenarios;
use crate::value::{as_number, is_truthy, median, round_to, value_text};
use crate::warnings::WarningSink;

fn number_value(value: f64) -> Value {
    Number::from_f64(value)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

fn int_value(value: usize) -> Value {
    Value::Number(Number::from(value as u64))
}

fn metrics_of(row: &Value) -> Option<&Map<String, Value>> {
    row.get("metrics").and_then(Value::as_object)
}

fn is_json_scalar(value: &Value) -> bool {
    !matches!(value, Value::Object(_) | Value::Array(_))
}

fn compact_json(value: &Value) -> String {
    serde_json::to_string(value).expect("json value serializes")
}

fn is_result_row(map: &Map<String, Value>) -> bool {
    map.contains_key("id") && map.contains_key("status")
}

fn format_json_indented(value: &Value, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            if is_result_row(map) || map.values().all(is_json_scalar) {
                out.push_str(&compact_json(value));
                return;
            }
            out.push_str("{\n");
            let items: Vec<(&String, &Value)> = map.iter().collect();
            for (index, (key, item)) in items.iter().enumerate() {
                out.push_str(&pad);
                out.push_str("  ");
                out.push_str(&serde_json::to_string(key).expect("json key"));
                out.push_str(": ");
                format_json_indented(item, indent + 1, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&pad);
            out.push('}');
        }
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            let all_scalar = items.iter().all(is_json_scalar);
            let result_rows = items
                .iter()
                .all(|item| item.as_object().is_some_and(is_result_row));
            if result_rows && !all_scalar {
                out.push_str("[\n");
                for (index, item) in items.iter().enumerate() {
                    out.push_str(&pad);
                    out.push_str("  ");
                    out.push_str(&compact_json(item));
                    if index + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push(']');
                return;
            }
            if all_scalar {
                out.push_str(&compact_json(value));
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                out.push_str(&pad);
                out.push_str("  ");
                format_json_indented(item, indent + 1, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&pad);
            out.push(']');
        }
        _ => out.push_str(&compact_json(value)),
    }
}

pub fn format_report_json(value: &Value) -> String {
    let mut out = String::new();
    format_json_indented(value, 0, &mut out);
    out.push('\n');
    out
}

fn row_sid(row: &Value) -> String {
    row.get("id").map(value_text).unwrap_or_default()
}

fn rows_by_id(report: &Report) -> HashMap<String, &Value> {
    let mut mapping = HashMap::new();
    for entry in report.results() {
        if let Some(ident) = entry.get("id").and_then(Value::as_str) {
            mapping.insert(ident.to_string(), entry);
        }
    }
    mapping
}

pub fn combine_reports(reports: &[Report], scenarios: &Scenarios) -> Result<Report, InputError> {
    if reports.is_empty() {
        return Err(InputError::new("combine_reports needs at least one report"));
    }
    if reports.len() == 1 {
        return Ok(reports[0].clone());
    }
    let total = reports.len();
    let mut base = reports[0].clone();
    if let Some(base_map) = base.value_mut().as_object_mut() {
        base_map.insert("repeat".to_string(), int_value(total));
    }
    let rows_per_report: Vec<HashMap<String, &Value>> = reports.iter().map(rows_by_id).collect();
    let base_rows: Vec<Value> = base.results().to_vec();
    let mut combined_results: Vec<Value> = Vec::new();
    for base_row in &base_rows {
        let Some(base_row_map) = base_row.as_object() else {
            continue;
        };
        let sid = row_sid(base_row);
        let rows: Vec<&Value> = rows_per_report
            .iter()
            .filter_map(|mapping| mapping.get(&sid).copied())
            .filter(|row| row.is_object())
            .collect();
        if rows.is_empty() {
            continue;
        }
        let mut combined = base_row_map.clone();
        let statuses: Vec<String> = rows
            .iter()
            .map(|row| row.get("status").map(value_text).unwrap_or_default())
            .collect();
        let passed = statuses
            .iter()
            .filter(|status| PASS_STATUSES.contains(&status.as_str()))
            .count();
        let skipped = statuses
            .iter()
            .filter(|status| status.as_str() == "SKIP")
            .count();
        let failed = total - passed - skipped;
        let status = if failed > 0 {
            "FAIL"
        } else if passed > 0 {
            if statuses.iter().any(|value| value == "PASS-FALLBACK") {
                "PASS-FALLBACK"
            } else {
                "PASS"
            }
        } else {
            "SKIP"
        };
        combined.insert("status".to_string(), Value::String(status.to_string()));
        let legacy_rows = rows.iter().any(|row| row_is_legacy(row));
        if legacy_rows {
            combined.remove("metrics");
            combined.remove("spread");
        } else {
            let mut metric_keys: Vec<String> = Vec::new();
            let mut seen_keys: HashSet<String> = HashSet::new();
            for row in &rows {
                if let Some(metrics) = metrics_of(row) {
                    for key in metrics.keys() {
                        if seen_keys.insert(key.clone()) {
                            metric_keys.push(key.clone());
                        }
                    }
                }
            }
            let mut metrics = Map::new();
            for key in metric_keys {
                let mut values: Vec<f64> = Vec::new();
                for row in &rows {
                    if let Some(value) = metrics_of(row).and_then(|map| map.get(&key)) {
                        if let Some(number) = as_number(Some(value)) {
                            values.push(number);
                        }
                    }
                }
                if !values.is_empty() {
                    metrics.insert(key, number_value(median(&values)));
                }
            }
            combined.insert("metrics".to_string(), Value::Object(metrics));
        }
        let mut run_counts = Map::new();
        run_counts.insert("total".to_string(), int_value(total));
        run_counts.insert("passed".to_string(), int_value(passed));
        run_counts.insert("failed".to_string(), int_value(failed));
        run_counts.insert("skipped".to_string(), int_value(skipped));
        combined.insert("run_counts".to_string(), Value::Object(run_counts));
        let scenario = scenarios.get(&sid);
        let mut spread = Map::new();
        if let Some(scenario) = scenario {
            if !legacy_rows {
                for rule in &scenario.tracked {
                    let metric = rule.metric();
                    let mut values: Vec<f64> = Vec::new();
                    for row in &rows {
                        if let Some(value) = metrics_of(row).and_then(|map| map.get(metric)) {
                            if let Some(number) = as_number(Some(value)) {
                                values.push(number);
                            }
                        }
                    }
                    if values.is_empty() {
                        continue;
                    }
                    let med = median(&values);
                    let mut low = values[0];
                    let mut high = values[0];
                    for value in &values[1..] {
                        if *value < low {
                            low = *value;
                        }
                        if *value > high {
                            high = *value;
                        }
                    }
                    let spread_pct = if med == 0.0 {
                        0.0
                    } else {
                        (high - low) / med * 100.0
                    };
                    let mut entry = Map::new();
                    entry.insert("median".to_string(), number_value(med));
                    entry.insert("min".to_string(), number_value(low));
                    entry.insert("max".to_string(), number_value(high));
                    entry.insert(
                        "spread_pct".to_string(),
                        number_value(round_to(spread_pct, 4)),
                    );
                    spread.insert(metric.to_string(), Value::Object(entry));
                }
            }
        }
        if !spread.is_empty() {
            combined.insert("spread".to_string(), Value::Object(spread));
        }
        combined_results.push(Value::Object(combined));
    }
    if let Some(base_map) = base.value_mut().as_object_mut() {
        base_map.insert(
            "results".to_string(),
            Value::Array(combined_results.clone()),
        );
    }
    let soaks: Vec<Option<&Value>> = reports
        .iter()
        .map(|report| report.get("perf_micro_soak"))
        .collect();
    if !soaks.is_empty() && soaks.iter().all(|item| item.is_some_and(Value::is_object)) {
        let mut soak_keys: Vec<String> = Vec::new();
        let mut seen_keys: HashSet<String> = HashSet::new();
        for item in &soaks {
            if let Some(map) = item.and_then(|value| value.as_object()) {
                for key in map.keys() {
                    if seen_keys.insert(key.clone()) {
                        soak_keys.push(key.clone());
                    }
                }
            }
        }
        let mut combined_soak = Map::new();
        for key in soak_keys {
            let mut numbers: Vec<f64> = Vec::new();
            for item in &soaks {
                if let Some(value) = item.and_then(|value| value.get(&key)) {
                    if let Some(number) = as_number(Some(value)) {
                        numbers.push(number);
                    }
                }
            }
            if !numbers.is_empty() {
                combined_soak.insert(key, number_value(median(&numbers)));
            }
        }
        if let Some(base_map) = base.value_mut().as_object_mut() {
            base_map.insert("perf_micro_soak".to_string(), Value::Object(combined_soak));
        }
    }
    let base_passed = combined_results
        .iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("PASS"))
        .count();
    let base_fallback = combined_results
        .iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("PASS-FALLBACK"))
        .count();
    let base_failed = combined_results
        .iter()
        .filter(|row| {
            row.get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| !PASS_STATUSES.contains(&status) && status != "SKIP")
        })
        .count();
    let base_skipped = combined_results
        .iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("SKIP"))
        .count();
    let mut durations: Vec<f64> = Vec::new();
    for report in reports {
        if let Some(summary) = report.get("summary").and_then(Value::as_object) {
            if let Some(number) = as_number(summary.get("duration_sec")) {
                durations.push(number);
            }
        }
    }
    let median_duration = if durations.is_empty() {
        0.0
    } else {
        median(&durations)
    };
    let total_duration = durations.iter().sum::<f64>();
    let mut summary = Map::new();
    summary.insert("passed".to_string(), int_value(base_passed));
    summary.insert("passed_fallback".to_string(), int_value(base_fallback));
    summary.insert("failed".to_string(), int_value(base_failed));
    summary.insert("skipped".to_string(), int_value(base_skipped));
    summary.insert(
        "duration_sec".to_string(),
        number_value(round_to(median_duration, 3)),
    );
    let total_duration_value = if durations.is_empty() {
        Value::Number(Number::from(0))
    } else {
        number_value(round_to(total_duration, 3))
    };
    summary.insert("total_duration_sec".to_string(), total_duration_value);
    if let Some(base_map) = base.value_mut().as_object_mut() {
        base_map.insert("summary".to_string(), Value::Object(summary));
    }
    Ok(base)
}

fn repeat_label(passed: usize, failed: usize, skipped: usize, total: usize) -> String {
    let mut parts = Vec::new();
    if passed > 0 {
        parts.push(format!("{}/{} PASS", passed, total));
    }
    if failed > 0 {
        parts.push(format!("{}/{} FAIL", failed, total));
    }
    if skipped > 0 {
        parts.push(format!("{}/{} SKIP", skipped, total));
    }
    if parts.is_empty() {
        return format!("0/{} PASS", total);
    }
    parts.join(", ")
}

pub fn judge_repeated_reports(
    reports: &[Report],
    combined_report: &Report,
    scenarios: &Scenarios,
    known: &KnownEntries,
    baseline: Option<&Report>,
    options: &JudgeOptions,
    warnings: &mut WarningSink,
) -> Vec<VerdictRow> {
    if reports.len() == 1 {
        return judge_report(
            combined_report,
            scenarios,
            known,
            baseline,
            options,
            warnings,
        );
    }
    let total = reports.len();
    let gate_diffs = gate_state_diffs(&options.state_diffs);
    let per_run_options = JudgeOptions {
        injected: options.injected.clone(),
        single_run: options.single_run,
        ..JudgeOptions::default()
    };
    let mut per_run: Vec<Vec<VerdictRow>> = Vec::new();
    for report in reports {
        per_run.push(judge_report(
            report,
            scenarios,
            known,
            None,
            &per_run_options,
            warnings,
        ));
    }
    let combined_rows = rows_by_id(combined_report);
    let baseline_rows = match baseline {
        Some(baseline) => rows_by_id(baseline),
        None => HashMap::new(),
    };
    let base_ids: Vec<String> = per_run
        .first()
        .map(|rows| rows.iter().map(|row| row.id.clone()).collect())
        .unwrap_or_default();
    let per_run_maps: Vec<HashMap<String, &VerdictRow>> = per_run
        .iter()
        .map(|rows| rows.iter().map(|row| (row.id.clone(), row)).collect())
        .collect();
    let mut verdicts: Vec<VerdictRow> = Vec::new();
    for sid in base_ids {
        let runs: Vec<&VerdictRow> = per_run_maps
            .iter()
            .filter_map(|rows| rows.get(&sid).copied())
            .collect();
        let passed = runs
            .iter()
            .filter(|row| row.verdict == "PASS" || row.verdict == "FIXED")
            .count();
        let failed = runs
            .iter()
            .filter(|row| row.verdict == "NEW-FAIL" || row.verdict == "KNOWN")
            .count();
        let skipped = runs
            .iter()
            .filter(|row| row.verdict == "SKIP" || row.verdict == "NEW-SKIP")
            .count();
        let label = repeat_label(passed, failed, skipped, total);
        let new_fails: Vec<(usize, &VerdictRow)> = runs
            .iter()
            .enumerate()
            .filter(|(_, row)| row.verdict == "NEW-FAIL")
            .map(|(i, row)| (i, *row))
            .collect();
        let known_fails: Vec<(usize, &VerdictRow)> = runs
            .iter()
            .enumerate()
            .filter(|(_, row)| row.verdict == "KNOWN")
            .map(|(i, row)| (i, *row))
            .collect();
        let fixed_rows: Vec<(usize, &VerdictRow)> = runs
            .iter()
            .enumerate()
            .filter(|(_, row)| row.verdict == "FIXED")
            .map(|(i, row)| (i, *row))
            .collect();
        let new_skips: Vec<(usize, &VerdictRow)> = runs
            .iter()
            .enumerate()
            .filter(|(_, row)| row.verdict == "NEW-SKIP")
            .map(|(i, row)| (i, *row))
            .collect();
        let Some(first) = runs.first().copied() else {
            continue;
        };
        let combined_row = combined_rows.get(&sid).copied();
        let format_runs = |items: &[(usize, &VerdictRow)]| {
            items
                .iter()
                .map(|(i, row)| format!("run {}/{}: {}", i + 1, total, row.reason))
                .collect::<Vec<_>>()
                .join("; ")
        };
        let mut verdict;
        let mut reason;
        if !new_fails.is_empty() {
            verdict = "NEW-FAIL".to_string();
            reason = format_runs(&new_fails);
        } else if !known_fails.is_empty() {
            verdict = "KNOWN".to_string();
            reason = format_runs(&known_fails);
        } else if !fixed_rows.is_empty() {
            verdict = "FIXED".to_string();
            reason = format_runs(&fixed_rows);
        } else if !new_skips.is_empty() {
            verdict = "NEW-SKIP".to_string();
            reason = format_runs(&new_skips);
        } else if passed > 0 {
            verdict = "PASS".to_string();
            let status = combined_row
                .map(|row| {
                    row.get("status")
                        .map(value_text)
                        .unwrap_or_else(|| "PASS".to_string())
                })
                .unwrap_or_else(|| "PASS".to_string());
            reason = format!("status={}", status);
            if let Some(combined_row) = combined_row {
                let scenario = scenarios.get(&sid);
                let baseline_row = baseline_rows.get(&sid).copied();
                if let (Some(scenario), Some(baseline_row)) = (scenario, baseline_row) {
                    let (tracked, notes) =
                        judge_tracked(combined_row, Some(scenario), Some(baseline_row));
                    let note_suffix = if notes.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", notes.join("; "))
                    };
                    if !tracked.is_empty() {
                        if options.single_run || options.thermal_throttled || !gate_diffs.is_empty()
                        {
                            verdict = "REGRESSION?".to_string();
                            let mut parts = vec![format!("{}{}", tracked.join("; "), note_suffix)];
                            if options.single_run {
                                parts.push(
                                    "single run: rerun with --repeat 3 to confirm".to_string(),
                                );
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
                    } else if !note_suffix.is_empty() {
                        reason.push_str(&note_suffix);
                    }
                }
            }
        } else {
            verdict = "SKIP".to_string();
            reason = first.reason.clone();
        }
        let path = combined_row
            .map(|row| {
                row.get("path")
                    .map(value_text)
                    .unwrap_or_else(|| "?".to_string())
            })
            .unwrap_or_else(|| first.path.clone());
        let simulated = combined_row
            .map(|row| row.get("simulated").is_some_and(is_truthy))
            .unwrap_or(first.simulated);
        verdicts.push(VerdictRow {
            verdict,
            id: sid,
            path,
            simulated,
            reason: format!("{}; {}", label, reason),
            injected: options.injected.clone(),
        });
    }
    verdicts
}

pub fn spread_lines_for(report: &Report, scenarios: &Scenarios) -> Vec<String> {
    let mut lines = Vec::new();
    for row in report.results() {
        if !row.is_object() {
            continue;
        }
        let sid = row_sid(row);
        let Some(scenario) = scenarios.get(&sid) else {
            continue;
        };
        let Some(spread) = row.get("spread").and_then(Value::as_object) else {
            continue;
        };
        for rule in &scenario.tracked {
            let metric = rule.metric();
            let Some(entry) = spread.get(metric).and_then(Value::as_object) else {
                continue;
            };
            let median = as_number(entry.get("median"));
            let low = as_number(entry.get("min"));
            let high = as_number(entry.get("max"));
            let spread_pct = as_number(entry.get("spread_pct"));
            let (Some(median), Some(low), Some(high), Some(spread_pct)) =
                (median, low, high, spread_pct)
            else {
                continue;
            };
            lines.push(format!(
                "spread  {}  {}  median {:.2}  min {:.2}  max {:.2}  spread {:.2}%",
                sid, metric, median, low, high, spread_pct
            ));
        }
    }
    lines
}
