// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use common::{
    TempDir, base_report, fps_down_20_value, load_baseline, load_scenarios_default, path_string,
    repo_root, row, row_mut, run_cli, simulated_report, write_json,
};
use conformance::{
    JudgeOptions, KnownEntries, KnownEntry, Report, VerdictRow, WarningSink,
    baseline_spread_warnings, combine_reports, compare_device_states, exit_code, format_state_warn,
    format_text, judge_repeated_reports, judge_report, load_scenarios, load_state_sidecar,
    spread_lines_for, state_path_for, state_thermal_throttled, write_state_sidecar,
};
use serde_json::{Value, json};

fn rp6(repo: &Path) -> Report {
    base_report(repo)
}

fn rp6_sim(repo: &Path) -> Report {
    simulated_report(repo)
}

fn base_fps(repo: &Path) -> f64 {
    let baseline = rp6(repo);
    row(&baseline, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("base fps")
}

fn by_id(verdicts: &[VerdictRow]) -> HashMap<String, VerdictRow> {
    verdicts
        .iter()
        .cloned()
        .map(|row| (row.id.clone(), row))
        .collect()
}

fn judge(
    repo: &Path,
    report: &Report,
    baseline: Option<&Report>,
    options: &JudgeOptions,
    known: &KnownEntries,
) -> Vec<VerdictRow> {
    let scenarios = load_scenarios_default(repo);
    let mut warnings = WarningSink::new();
    judge_report(report, &scenarios, known, baseline, options, &mut warnings)
}

fn write_state(report_path: &Path, state: &Value) {
    write_state_sidecar(report_path, state).expect("write sidecar");
}

#[test]
fn state_sidecar_path_write_and_load() {
    let temp = TempDir::new("state-sidecar");
    let report_path = temp.path().join("qualcommstock-abc-1.json");
    let state = json!({
        "format": "peanuts-testlab-state/1",
        "performance_mode": 2,
        "charging": true,
        "battery_level": 80,
    });
    let sidecar = write_state_sidecar(&report_path, &state).expect("write");
    assert_eq!(
        sidecar,
        report_path.with_file_name("qualcommstock-abc-1.json.state.json")
    );
    assert_eq!(state_path_for(&report_path), sidecar);
    assert_eq!(load_state_sidecar(&report_path).expect("load"), Some(state));
    assert_eq!(
        load_state_sidecar(&temp.path().join("missing.json")).expect("missing"),
        None
    );
    let bad = temp.path().join("bad.json");
    fs::write(
        Path::new(&format!("{}.state.json", path_string(&bad))),
        "{broken",
    )
    .expect("bad sidecar");
    assert!(load_state_sidecar(&bad).is_err());
}

#[test]
fn compare_device_states_performance_mode_and_charging() {
    let base = json!({"performance_mode": 2, "charging": true});
    assert_eq!(
        compare_device_states(Some(&base), Some(&base)),
        Vec::<String>::new()
    );
    let diffs = compare_device_states(
        Some(&json!({"performance_mode": 0, "charging": true})),
        Some(&base),
    );
    assert_eq!(diffs.len(), 1);
    assert!(diffs[0].contains("performance_mode baseline=2 current=0"));
    let diffs = compare_device_states(
        Some(&json!({"performance_mode": 2, "charging": false})),
        Some(&base),
    );
    assert_eq!(diffs.len(), 1);
    assert!(diffs[0].contains("charging baseline=true current=false"));
    let repeat = json!({
        "performance_mode": 2,
        "charging": true,
        "runs": [
            {"performance_mode": 2, "charging": true},
            {"performance_mode": 0, "charging": true},
        ],
    });
    let diffs = compare_device_states(Some(&repeat), Some(&base));
    assert!(
        diffs
            .iter()
            .any(|diff| diff.contains("performance_mode") && diff.contains('0'))
    );
    assert!(compare_device_states(None, Some(&base)).is_empty());
    let warn = format_state_warn(&diffs);
    assert!(warn.starts_with("WARN"));
    assert!(warn.contains("performance_mode"));
}

fn run_compare(args: &[String]) -> common::CmdResult {
    let mut all = vec!["compare".to_string()];
    all.extend(args.iter().cloned());
    run_cli(&all)
}

fn state_compare_files(
    repo: &Path,
    temp: &TempDir,
    current_state: Option<&Value>,
    baseline_state: Option<&Value>,
    changed: impl FnOnce(&mut Report),
) -> (String, String) {
    let base = temp.path().join("base.json");
    let current = temp.path().join("current.json");
    write_json(&base, rp6(repo).value());
    if let Some(state) = baseline_state {
        write_state(&base, state);
    }
    let mut changed_report = rp6(repo);
    changed(&mut changed_report);
    write_json(&current, changed_report.value());
    if let Some(state) = current_state {
        write_state(&current, state);
    }
    (path_string(&current), path_string(&base))
}

fn set_fps(report: &mut Report, value: f64) {
    row_mut(report, "perf.soak")["metrics"]["fps_avg"] = json!(value);
}

#[test]
fn state_mismatch_turns_regression_into_regression_q_exit_2() {
    let repo = repo_root();
    let temp = TempDir::new("state-mismatch");
    let (current, base) = state_compare_files(
        &repo,
        &temp,
        Some(&json!({"performance_mode": 0, "charging": true})),
        Some(&json!({"performance_mode": 2, "charging": true})),
        |report| set_fps(report, 100.176),
    );
    let result = run_compare(&[current, "--baseline".into(), base]);
    assert_eq!(result.code, 2, "{}", result.stderr);
    let warn_lines: Vec<&str> = result
        .stdout
        .lines()
        .filter(|line| line.starts_with("WARN"))
        .collect();
    assert_eq!(warn_lines.len(), 1);
    assert!(warn_lines[0].contains("performance_mode baseline=2 current=0"));
    assert!(result.stdout.contains("REGRESSION?  perf.soak"));
    assert!(result.stdout.contains("device state differs from baseline"));
    assert!(
        result
            .stdout
            .contains("rerun in the same state or re-baseline")
    );
    assert!(
        result
            .stdout
            .lines()
            .last()
            .expect("counts")
            .contains("REGRESSION?=1")
    );
    assert_eq!(result.stderr, "");
}

#[test]
fn state_mismatch_charging_warns_and_json_stays_valid() {
    let repo = repo_root();
    let temp = TempDir::new("state-json");
    let (current, base) = state_compare_files(
        &repo,
        &temp,
        Some(&json!({"performance_mode": 2, "charging": false})),
        Some(&json!({"performance_mode": 2, "charging": true})),
        |report| set_fps(report, 100.176),
    );
    let result = run_compare(&[current, "--baseline".into(), base, "--json".into()]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    let data: Value = serde_json::from_str(&result.stdout).expect("json");
    let verdicts: HashMap<&str, &str> = data
        .as_array()
        .expect("list")
        .iter()
        .map(|item| {
            (
                item["id"].as_str().expect("id"),
                item["verdict"].as_str().expect("verdict"),
            )
        })
        .collect();
    assert_eq!(verdicts["perf.soak"], "REGRESSION");
    assert!(result.stderr.contains("WARN"));
    assert!(
        result
            .stderr
            .contains("charging baseline=true current=false")
    );
}

#[test]
fn state_mismatch_without_regression_warns_but_exits_0() {
    let repo = repo_root();
    let temp = TempDir::new("state-no-regress");
    let (current, base) = state_compare_files(
        &repo,
        &temp,
        Some(&json!({"performance_mode": 0, "charging": true})),
        Some(&json!({"performance_mode": 2, "charging": true})),
        |_report| {},
    );
    let result = run_compare(&[current, "--baseline".into(), base]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert!(
        result
            .stdout
            .contains("WARN  device state differs from baseline")
    );
    assert!(
        result
            .stdout
            .contains("performance_mode baseline=2 current=0")
    );
    assert!(!result.stdout.contains("REGRESSION?  perf.soak"));
}

#[test]
fn same_state_regression_stays_exit_1() {
    let repo = repo_root();
    let temp = TempDir::new("state-same");
    let (current, base) = state_compare_files(
        &repo,
        &temp,
        Some(&json!({"performance_mode": 2, "charging": true})),
        Some(&json!({"performance_mode": 2, "charging": true})),
        |report| set_fps(report, 100.176),
    );
    let result = run_compare(&[current, "--baseline".into(), base]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(!result.stdout.contains("WARN"));
    assert!(result.stdout.contains("REGRESSION  perf.soak"));
    assert!(!result.stdout.contains("REGRESSION?  perf.soak"));
}

#[test]
fn no_sidecars_keeps_old_behavior() {
    let repo = repo_root();
    let temp = TempDir::new("no-sidecars");
    let current = temp.path().join("current.json");
    write_json(&current, &fps_down_20_value(&repo));
    let baseline = load_baseline(&repo, "qualcommstock");
    let baseline_path = temp.path().join("baseline.json");
    write_json(&baseline_path, baseline.value());
    let result = run_compare(&[
        path_string(&current),
        "--baseline".into(),
        path_string(&baseline_path),
    ]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(!result.stdout.contains("WARN"));
    assert!(result.stdout.contains("REGRESSION  perf.soak"));
}

#[test]
fn budget_failure_with_state_mismatch_stays_new_fail_exit_1() {
    let repo = repo_root();
    let temp = TempDir::new("state-budget");
    let (current, base) = state_compare_files(
        &repo,
        &temp,
        Some(&json!({"performance_mode": 0, "charging": true})),
        Some(&json!({"performance_mode": 2, "charging": true})),
        |report| {
            let metrics = row_mut(report, "perf.soak")["metrics"]
                .as_object_mut()
                .expect("metrics");
            metrics.insert("fps_avg".into(), json!(100.176));
            metrics.insert("slope_rss_mb".into(), json!(3.0));
        },
    );
    let result = run_compare(&[current, "--baseline".into(), base]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(result.stdout.contains("NEW-FAIL  perf.soak"));
    assert!(result.stdout.contains("slope_rss_mb=3.00 > max 2.0"));
    assert!(!result.stdout.contains("REGRESSION?  perf.soak"));
}

#[test]
fn thermal_throttled_compare_turns_regression_into_regression_q() {
    let repo = repo_root();
    let temp = TempDir::new("thermal-compare");
    let (current, base) = state_compare_files(
        &repo,
        &temp,
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 1})),
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 0})),
        |report| set_fps(report, 100.176),
    );
    let result = run_compare(&[current, "--baseline".into(), base]);
    assert_eq!(result.code, 2, "{}", result.stderr);
    assert!(result.stdout.contains("REGRESSION?  perf.soak"));
    assert!(result.stdout.contains("device was thermally throttled"));
    assert!(!result.stdout.contains("WARN  device state"));
}

#[test]
fn end_state_thermal_throttle_is_detected() {
    let repo = repo_root();
    let temp = TempDir::new("thermal-end");
    let (current, base) = state_compare_files(
        &repo,
        &temp,
        Some(&json!({
            "performance_mode": 2,
            "charging": true,
            "thermal_status": 0,
            "end_state": {"thermal_status": 2},
        })),
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 0})),
        |report| set_fps(report, 100.176),
    );
    let result = run_compare(&[current, "--baseline".into(), base]);
    assert_eq!(result.code, 2, "{}", result.stderr);
    assert!(result.stdout.contains("device was thermally throttled"));
}

#[test]
fn baseline_spread_raises_allowed_regression() {
    let repo = repo_root();
    let mut baseline = rp6(&repo);
    row_mut(&mut baseline, "perf.soak")["spread"] = json!({
        "fps_avg": {"median": 216.47, "min": 210.0, "max": 223.0, "spread_pct": 6.0}
    });
    let mut current = rp6(&repo);
    set_fps(&mut current, base_fps(&repo) * 0.89);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "PASS");
    assert!(result.reason.contains("tracked fps_avg tolerance 12%"));
    assert!(result.reason.contains("baseline spread"));
    assert!(result.reason.contains("2 x baseline spread 6.00% = 12.00%"));
    set_fps(&mut current, base_fps(&repo) * 0.8);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(
        result
            .reason
            .contains("> 12% [rule: max(scenarios.toml 10%")
    );
    assert!(result.reason.contains("baseline spread"));
}

#[test]
fn baseline_spread_below_scenarios_toml_keeps_regress_pct() {
    let repo = repo_root();
    let mut baseline = rp6(&repo);
    row_mut(&mut baseline, "perf.soak")["spread"] = json!({
        "fps_avg": {"spread_pct": 2.0},
        "cpu_frame_ms": {"spread_pct": 1.0},
    });
    let mut current = rp6(&repo);
    set_fps(&mut current, base_fps(&repo) * 0.8);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(result.reason.contains("20.00% worse > 10%"));
    assert!(result.reason.contains("(scenarios.toml)"));
    assert!(result.reason.contains("2 x baseline spread 2.00% = 4.00%"));
    let passing = rp6(&repo);
    let result = by_id(&judge(
        &repo,
        &passing,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "PASS");
    assert!(result.reason.contains("tracked cpu_frame_ms tolerance 15%"));
}

#[test]
fn no_spread_block_keeps_existing_reason_format() {
    let repo = repo_root();
    let mut baseline = rp6(&repo);
    row_mut(&mut baseline, "perf.soak")
        .as_object_mut()
        .expect("row")
        .remove("spread");
    let mut current = rp6(&repo);
    let down = base_fps(&repo) * 0.8;
    set_fps(&mut current, down);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(result.reason.contains(&format!("fps_avg={:.2}", down)));
    assert!(result.reason.contains("20.00% worse > 10%"));
    assert!(!result.reason.contains("rule:"));
    assert!(!result.reason.contains("tolerance"));
}

#[test]
fn baseline_spread_tolerance_default_cap_bounds_widening() {
    let repo = repo_root();
    let mut baseline = rp6(&repo);
    row_mut(&mut baseline, "perf.soak")["spread"] = json!({
        "fps_avg": {"spread_pct": 60.0},
        "cpu_frame_ms": {"spread_pct": 60.0},
    });
    let mut current = rp6(&repo);
    set_fps(&mut current, base_fps(&repo) * 0.75);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "PASS");
    assert!(result.reason.contains("tracked fps_avg tolerance 30%"));
    assert!(
        result
            .reason
            .contains("2 x baseline spread 60.00% = 120.00%")
    );
    assert!(result.reason.contains("tolerance capped at 30%"));
    set_fps(&mut current, base_fps(&repo) * 0.6);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(result.reason.contains("40.00% worse > 30%"));
    assert!(result.reason.contains("tolerance capped at 30%"));
}

#[test]
fn baseline_spread_tolerance_uses_rule_cap_when_declared() {
    let repo = repo_root();
    let temp = TempDir::new("spread-cap-rule");
    let text = fs::read_to_string(common::scenarios_path(&repo)).expect("scenarios");
    let custom = temp.path().join("scenarios.toml");
    fs::write(
        &custom,
        text.replace("spread_cap_pct = 30", "spread_cap_pct = 50"),
    )
    .expect("custom scenarios");
    let scenarios = load_scenarios(&custom).expect("load custom scenarios");
    let mut baseline = rp6(&repo);
    row_mut(&mut baseline, "perf.soak")["spread"] = json!({
        "fps_avg": {"spread_pct": 60.0},
    });
    let mut current = rp6(&repo);
    set_fps(&mut current, base_fps(&repo) * 0.6);
    let mut warnings = WarningSink::new();
    let verdicts = judge_report(
        &current,
        &scenarios,
        &KnownEntries::new(),
        Some(&baseline),
        &JudgeOptions::default(),
        &mut warnings,
    );
    let result = by_id(&verdicts)["perf.soak"].clone();
    assert_eq!(result.verdict, "PASS");
    assert!(result.reason.contains("tracked fps_avg tolerance 50%"));
    assert!(result.reason.contains("tolerance capped at 50%"));
    set_fps(&mut current, base_fps(&repo) * 0.4);
    let mut warnings = WarningSink::new();
    let verdicts = judge_report(
        &current,
        &scenarios,
        &KnownEntries::new(),
        Some(&baseline),
        &JudgeOptions::default(),
        &mut warnings,
    );
    let result = by_id(&verdicts)["perf.soak"].clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(result.reason.contains("60.00% worse > 50%"));
    assert!(result.reason.contains("tolerance capped at 50%"));
}

#[allow(clippy::approx_constant)] // 6.28 is the archived report value, not 2*pi.
#[test]
fn wide_spread_sim_baseline_still_flags_6ms_slow_injection() {
    // Values from the RP6 injection-recipe proof: the first simulated-Mali
    // baseline capture (fps_avg spread 165.58%, cpu_frame_ms 72.24%) and the
    // 6 ms slow-injection report judged against it (61.91 vs 146.75 fps).
    let repo = repo_root();
    let mut baseline = rp6_sim(&repo);
    let base_row = row_mut(&mut baseline, "perf.soak");
    base_row["metrics"]["fps_avg"] = json!(146.75);
    base_row["metrics"]["cpu_frame_ms"] = json!(6.149);
    base_row["spread"] = json!({
        "fps_avg": {
            "min": 143.64,
            "median": 146.75,
            "max": 386.63,
            "spread_pct": 165.5809
        },
        "cpu_frame_ms": {
            "min": 1.838,
            "median": 6.149,
            "max": 6.28,
            "spread_pct": 72.2394
        }
    });
    let mut current = rp6_sim(&repo);
    let current_row = row_mut(&mut current, "perf.soak");
    current_row["metrics"]["fps_avg"] = json!(61.91);
    current_row["metrics"]["cpu_frame_ms"] = json!(9.059);
    current_row["spread"] = json!({
        "fps_avg": {
            "min": 61.47,
            "median": 61.91,
            "max": 62.09,
            "spread_pct": 1.0015
        },
        "cpu_frame_ms": {
            "min": 9.018,
            "median": 9.059,
            "max": 9.166,
            "spread_pct": 1.6337
        }
    });
    let verdicts = judge(
        &repo,
        &current,
        Some(&baseline),
        &JudgeOptions::default(),
        &KnownEntries::new(),
    );
    assert_eq!(exit_code(&verdicts), 1);
    let result = by_id(&verdicts)["perf.soak"].clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(result.reason.contains("fps_avg=61.91"));
    assert!(result.reason.contains("57.81% worse > 30%"));
    assert!(result.reason.contains("tolerance capped at 30%"));
    assert!(
        result
            .reason
            .contains("2 x baseline spread 165.58% = 331.16%")
    );
}

#[test]
fn baseline_spread_warnings_flag_capped_wide_spreads() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut wide = rp6_sim(&repo);
    row_mut(&mut wide, "perf.soak")["spread"] = json!({
        "fps_avg": {"spread_pct": 165.5809},
        "cpu_frame_ms": {"spread_pct": 72.2394}
    });
    let warnings = baseline_spread_warnings(&wide, &scenarios);
    assert_eq!(warnings.len(), 2);
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("perf.soak fps_avg 165.58%"))
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("tolerance will be capped at 30%"))
    );
    let narrow = rp6_sim(&repo);
    assert!(baseline_spread_warnings(&narrow, &scenarios).is_empty());
    let mut over_half = rp6_sim(&repo);
    row_mut(&mut over_half, "perf.soak")["spread"] = json!({
        "fps_avg": {"spread_pct": 20.0}
    });
    let warnings = baseline_spread_warnings(&over_half, &scenarios);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("fps_avg 20.00%"));
    assert!(warnings[0].contains("tolerance 40%"));
    assert!(warnings[0].contains("above the spread cap 30%"));
}

#[test]
fn scenario_spread_cap_pct_must_be_positive_number() {
    let repo = repo_root();
    let temp = TempDir::new("spread-cap-invalid");
    let text = fs::read_to_string(common::scenarios_path(&repo)).expect("scenarios");
    for bad in ["0", "\"thirty\"", "-1"] {
        let custom = temp.path().join("scenarios.toml");
        fs::write(
            &custom,
            text.replacen(
                "spread_cap_pct = 30",
                &format!("spread_cap_pct = {}", bad),
                1,
            ),
        )
        .expect("custom scenarios");
        let err = load_scenarios(&custom).expect_err("invalid spread_cap_pct");
        assert!(
            err.to_string().contains("spread_cap_pct"),
            "{}: {}",
            bad,
            err
        );
    }
}

#[test]
fn scenario_spread_cap_pct_must_not_be_below_regress_pct() {
    let repo = repo_root();
    let temp = TempDir::new("spread-cap-below-regress");
    let text = fs::read_to_string(common::scenarios_path(&repo)).expect("scenarios");
    let below = temp.path().join("scenarios-below.toml");
    fs::write(
        &below,
        text.replacen(
            "regress_pct = 10, spread_cap_pct = 30",
            "regress_pct = 10, spread_cap_pct = 5",
            1,
        ),
    )
    .expect("custom scenarios");
    let err = load_scenarios(&below).expect_err("cap below regress_pct");
    assert!(err.to_string().contains("spread_cap_pct"), "{}", err);
    assert!(err.to_string().contains("regress_pct"), "{}", err);

    let default_cap = temp.path().join("scenarios-default-cap.toml");
    fs::write(
        &default_cap,
        text.replacen(
            "regress_pct = 10, spread_cap_pct = 30",
            "regress_pct = 40",
            1,
        ),
    )
    .expect("custom scenarios");
    let err = load_scenarios(&default_cap).expect_err("default cap below regress_pct");
    assert!(err.to_string().contains("spread_cap_pct"), "{}", err);
    assert!(err.to_string().contains("regress_pct"), "{}", err);

    let equal = temp.path().join("scenarios-equal.toml");
    fs::write(
        &equal,
        text.replacen(
            "regress_pct = 10, spread_cap_pct = 30",
            "regress_pct = 30, spread_cap_pct = 30",
            1,
        ),
    )
    .expect("custom scenarios");
    load_scenarios(&equal).expect("cap equal to regress_pct is valid");
}

fn three_reports(repo: &Path) -> Vec<Report> {
    let base = rp6(repo);
    let base_fps = row(&base, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("base fps");
    let base_cpu = row(&base, "perf.soak")["metrics"]["cpu_frame_ms"]
        .as_f64()
        .expect("base cpu");
    let mut reports = Vec::new();
    for (fps, cpu) in [
        (base_fps - 10.0, base_cpu * 0.98),
        (base_fps - 25.0, base_cpu),
        (base_fps + 10.0, base_cpu * 1.03),
    ] {
        let mut report = rp6(repo);
        {
            let metrics = row_mut(&mut report, "perf.soak")["metrics"]
                .as_object_mut()
                .expect("metrics");
            metrics.insert("fps_avg".into(), json!(fps));
            metrics.insert("cpu_frame_ms".into(), json!(cpu));
        }
        reports.push(report);
    }
    reports
}

#[test]
fn combine_reports_median_and_spread() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut reports = Vec::new();
    for (fps, cpu) in [(200.0, 3.0), (190.0, 3.3), (210.0, 3.6)] {
        let mut report = rp6(&repo);
        {
            let metrics = row_mut(&mut report, "perf.soak")["metrics"]
                .as_object_mut()
                .expect("metrics");
            metrics.insert("fps_avg".into(), json!(fps));
            metrics.insert("cpu_frame_ms".into(), json!(cpu));
        }
        reports.push(report);
    }
    for (report, duration) in reports.iter_mut().zip([3.0, 2.0, 4.0]) {
        report.value_mut()["summary"]["duration_sec"] = json!(duration);
    }
    row_mut(&mut reports[1], "tex.rgba_bcn")["status"] = json!("FAIL");
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    assert_eq!(combined.value()["repeat"], json!(3));
    let soak = row(&combined, "perf.soak");
    assert_eq!(soak["metrics"]["fps_avg"], json!(200.0));
    assert_eq!(soak["metrics"]["cpu_frame_ms"], json!(3.3));
    assert_eq!(soak["spread"]["fps_avg"]["median"], json!(200.0));
    assert_eq!(soak["spread"]["fps_avg"]["min"], json!(190.0));
    assert_eq!(soak["spread"]["fps_avg"]["max"], json!(210.0));
    assert_eq!(soak["spread"]["fps_avg"]["spread_pct"], json!(10.0));
    let cpu_spread = soak["spread"]["cpu_frame_ms"]["spread_pct"]
        .as_f64()
        .expect("spread");
    assert!((cpu_spread - 18.1818).abs() < 1e-4);
    assert!(row(&combined, "mem.alias").get("spread").is_none());
    let tex = row(&combined, "tex.rgba_bcn");
    assert_eq!(tex["status"], json!("FAIL"));
    assert_eq!(
        tex["run_counts"],
        json!({"total": 3, "passed": 2, "failed": 1, "skipped": 0})
    );
    assert_eq!(row(&combined, "hal.probe")["status"], json!("PASS"));
    assert_eq!(
        row(&combined, "hal.probe")["run_counts"]["passed"],
        json!(3)
    );
    assert_eq!(combined.value()["summary"]["failed"], json!(1));
    assert_eq!(
        combined.value()["summary"]["passed"],
        json!(common::scenario_count(&repo) - 1)
    );
    assert_eq!(combined.value()["summary"]["duration_sec"], json!(3.0));
    assert_eq!(
        combined.value()["summary"]["total_duration_sec"],
        json!(9.0)
    );
}

#[test]
fn combine_reports_skip_and_pass_fallback() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut reports = vec![rp6(&repo), rp6(&repo), rp6(&repo)];
    for report in reports.iter_mut().take(3) {
        row_mut(report, "tex.rgba_bcn")["status"] = json!("SKIP");
    }
    row_mut(&mut reports[0], "mem.alias")["status"] = json!("PASS-FALLBACK");
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    assert_eq!(row(&combined, "tex.rgba_bcn")["status"], json!("SKIP"));
    assert_eq!(
        row(&combined, "mem.alias")["status"],
        json!("PASS-FALLBACK")
    );
}

#[test]
fn scenario_fails_if_any_run_fails_and_shows_counts() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut reports = three_reports(&repo);
    row_mut(&mut reports[1], "mem.leak_10k")["metrics"]["rss_delta_mb"] = json!(5.1);
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    let known = KnownEntries::new();
    let verdicts = by_id(&judge_repeated_reports(
        &reports,
        &combined,
        &scenarios,
        &known,
        None,
        &JudgeOptions::default(),
        &mut WarningSink::new(),
    ));
    let leak = &verdicts["mem.leak_10k"];
    assert_eq!(leak.verdict, "NEW-FAIL");
    assert!(leak.reason.contains("2/3 PASS, 1/3 FAIL"));
    assert!(leak.reason.contains("run 2/3"));
    assert!(leak.reason.contains("rss_delta_mb=5.10 > max 4.0"));
    let soak = &verdicts["perf.soak"];
    assert_eq!(soak.verdict, "PASS");
    assert!(soak.reason.contains("3/3 PASS"));
    assert_eq!(soak.reason.matches("3/3 PASS").count(), 1);
}

#[test]
fn tracked_regression_judged_on_median() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let baseline = rp6(&repo);
    let known = KnownEntries::new();
    let mut reports = three_reports(&repo);
    let base_fps = base_fps(&repo);
    {
        let values = [base_fps * 0.75, base_fps * 0.95, base_fps * 0.95];
        for (report, value) in reports.iter_mut().zip(values) {
            row_mut(report, "perf.soak")["metrics"]["fps_avg"] = json!(value);
        }
    }
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    let verdicts = by_id(&judge_repeated_reports(
        &reports,
        &combined,
        &scenarios,
        &known,
        Some(&baseline),
        &JudgeOptions::default(),
        &mut WarningSink::new(),
    ));
    assert_eq!(verdicts["perf.soak"].verdict, "PASS");
    for report in reports.iter_mut() {
        row_mut(report, "perf.soak")["metrics"]["fps_avg"] = json!(100.0);
    }
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    let verdicts = by_id(&judge_repeated_reports(
        &reports,
        &combined,
        &scenarios,
        &known,
        Some(&baseline),
        &JudgeOptions::default(),
        &mut WarningSink::new(),
    ));
    let soak = &verdicts["perf.soak"];
    assert_eq!(soak.verdict, "REGRESSION");
    assert!(soak.reason.contains("3/3 PASS"));
    assert!(soak.reason.contains("fps_avg=100.00"));
    let options = JudgeOptions {
        state_diffs: vec!["performance_mode baseline=2 current=0".to_string()],
        thermal_throttled: false,
        ..JudgeOptions::default()
    };
    let verdicts = judge_repeated_reports(
        &reports,
        &combined,
        &scenarios,
        &known,
        Some(&baseline),
        &options,
        &mut WarningSink::new(),
    );
    let lookup = by_id(&verdicts);
    assert_eq!(lookup["perf.soak"].verdict, "REGRESSION?");
    assert!(
        lookup["perf.soak"]
            .reason
            .contains("device state differs from baseline")
    );
    assert_eq!(exit_code(&verdicts), 2);
}

#[test]
fn judge_repeated_known_and_skip() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut reports = three_reports(&repo);
    let mut known = KnownEntries::new();
    known.insert(
        ("tex.rgba_bcn".into(), 1),
        KnownEntry {
            scenario_id: "tex.rgba_bcn".into(),
            version: 1,
            expect: "FAIL".into(),
            issue: "-".into(),
            note: String::new(),
        },
    );
    for report in reports.iter_mut() {
        row_mut(report, "tex.rgba_bcn")["status"] = json!("FAIL");
    }
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    let verdicts = by_id(&judge_repeated_reports(
        &reports,
        &combined,
        &scenarios,
        &known,
        None,
        &JudgeOptions::default(),
        &mut WarningSink::new(),
    ));
    assert_eq!(verdicts["tex.rgba_bcn"].verdict, "KNOWN");
    assert!(verdicts["tex.rgba_bcn"].reason.contains("3/3 FAIL"));
}

#[test]
fn spread_lines_for_tracked_metrics() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut reports = Vec::new();
    for (fps, cpu) in [(200.0, 3.0), (190.0, 3.3), (210.0, 3.6)] {
        let mut report = rp6(&repo);
        {
            let metrics = row_mut(&mut report, "perf.soak")["metrics"]
                .as_object_mut()
                .expect("metrics");
            metrics.insert("fps_avg".into(), json!(fps));
            metrics.insert("cpu_frame_ms".into(), json!(cpu));
        }
        reports.push(report);
    }
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    let lines = spread_lines_for(&combined, &scenarios);
    assert_eq!(lines.len(), 2);
    let fps = lines
        .iter()
        .find(|line| line.contains("fps_avg"))
        .expect("fps line");
    assert!(fps.contains("median 200.00"));
    assert!(fps.contains("min 190.00"));
    assert!(fps.contains("max 210.00"));
    assert!(fps.contains("spread 10.00%"));
    assert!(lines.iter().any(|line| line.contains("cpu_frame_ms")));
}

#[test]
fn thermal_throttled_tracked_regression_becomes_regression_q() {
    let repo = repo_root();
    let mut current = rp6(&repo);
    set_fps(&mut current, 100.176);
    let options = JudgeOptions {
        state_diffs: Vec::new(),
        thermal_throttled: true,
        ..JudgeOptions::default()
    };
    let verdicts = judge(
        &repo,
        &current,
        Some(&rp6(&repo)),
        &options,
        &KnownEntries::new(),
    );
    let soak = &by_id(&verdicts)["perf.soak"];
    assert_eq!(soak.verdict, "REGRESSION?");
    assert!(soak.reason.contains("device was thermally throttled"));
    assert!(soak.reason.contains("fps_avg=100.18"));
    assert_eq!(exit_code(&verdicts), 2);
}

#[test]
fn thermal_throttled_budget_failure_stays_new_fail_exit_1() {
    let repo = repo_root();
    let mut current = rp6(&repo);
    {
        let metrics = row_mut(&mut current, "perf.soak")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.insert("fps_avg".into(), json!(100.176));
        metrics.insert("slope_rss_mb".into(), json!(3.0));
    }
    let options = JudgeOptions {
        state_diffs: Vec::new(),
        thermal_throttled: true,
        ..JudgeOptions::default()
    };
    let verdicts = judge(
        &repo,
        &current,
        Some(&rp6(&repo)),
        &options,
        &KnownEntries::new(),
    );
    let soak = &by_id(&verdicts)["perf.soak"];
    assert_eq!(soak.verdict, "NEW-FAIL");
    assert!(soak.reason.contains("slope_rss_mb=3.00 > max 2.0"));
    assert!(!soak.reason.contains("thermally throttled"));
    assert_eq!(exit_code(&verdicts), 1);
}

#[test]
fn state_thermal_throttled_checks_start_runs_and_end() {
    let zero = json!({"thermal_status": 0});
    let one = json!({"thermal_status": 1});
    let end = json!({"thermal_status": 0, "end_state": {"thermal_status": 2}});
    let runs = json!({
        "thermal_status": 0,
        "runs": [{"thermal_status": 0}, {"thermal_status": 3}],
    });
    let empty = json!({});
    assert!(!state_thermal_throttled(&[Some(&zero)]));
    assert!(state_thermal_throttled(&[Some(&one)]));
    assert!(state_thermal_throttled(&[Some(&end)]));
    assert!(state_thermal_throttled(&[Some(&runs)]));
    assert!(!state_thermal_throttled(&[None, Some(&empty)]));
}

fn legacy_report(repo: &Path) -> Report {
    let mut report = rp6(repo);
    for row in report.value_mut()["results"]
        .as_array_mut()
        .expect("results")
    {
        row.as_object_mut().expect("row").remove("metrics");
    }
    report
}

fn legacy_expected_warning(missing: usize, total: usize) -> String {
    format!(
        "WARN legacy report: {}/{} results have no metrics; budgets and tracked metrics not checked for them",
        missing, total
    )
}

#[test]
fn rejudge_metrics_stripped_rp6_is_all_pass_with_one_warn() {
    let repo = repo_root();
    let total = common::scenario_count(&repo);
    let temp = TempDir::new("legacy-rejudge");
    let path = temp.path().join("release-report.json");
    let report = legacy_report(&repo);
    write_json(&path, report.value());
    let result = run_cli(&["rejudge".into(), path_string(&path)]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    let lines: Vec<&str> = result.stdout.lines().collect();
    let warns: Vec<&&str> = lines
        .iter()
        .filter(|line| line.contains("legacy report"))
        .collect();
    let expected = legacy_expected_warning(total, total);
    assert_eq!(warns, vec![&expected.as_str()]);
    assert_eq!(result.stdout.matches("WARN legacy report:").count(), 1);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("PASS  "))
            .count(),
        total
    );
    assert!(!result.stdout.contains("NEW-FAIL  "));
    assert!(
        lines
            .last()
            .expect("counts")
            .contains(&format!("PASS={}", total))
    );
    assert_eq!(result.stderr, "");
}

#[test]
fn compare_metrics_stripped_rp6_against_baseline() {
    let repo = repo_root();
    let total = common::scenario_count(&repo);
    let temp = TempDir::new("legacy-compare");
    let path = temp.path().join("release-report.json");
    let report = legacy_report(&repo);
    write_json(&path, report.value());
    let baseline_path = common::baseline_path(&repo, "qualcommstock");
    let result = run_cli(&[
        "compare".into(),
        path_string(&path),
        "--baseline".into(),
        path_string(&baseline_path),
    ]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    let expected = legacy_expected_warning(total, total);
    assert_eq!(result.stdout.matches(&expected).count(), 1);
    assert_eq!(result.stdout.matches("PASS  ").count(), total);
    assert!(!result.stdout.contains("NEW-FAIL  "));
}

#[test]
fn legacy_json_output_keeps_warn_on_stderr() {
    let repo = repo_root();
    let total = common::scenario_count(&repo);
    let temp = TempDir::new("legacy-json");
    let path = temp.path().join("release-report.json");
    let report = legacy_report(&repo);
    write_json(&path, report.value());
    let result = run_cli(&["rejudge".into(), path_string(&path), "--json".into()]);
    assert_eq!(result.code, 0);
    let data: Value = serde_json::from_str(&result.stdout).expect("json");
    let items = data.as_array().expect("list");
    assert_eq!(items.len(), total);
    assert!(items.iter().all(|item| item["verdict"] == "PASS"));
    let expected = legacy_expected_warning(total, total);
    assert_eq!(result.stderr.matches(&expected).count(), 1);
}

#[test]
fn one_legacy_result_skips_its_budgets_only() {
    let repo = repo_root();
    let total = common::scenario_count(&repo);
    let temp = TempDir::new("legacy-one");
    let mut report = rp6(&repo);
    row_mut(&mut report, "mem.leak_10k")
        .as_object_mut()
        .expect("row")
        .remove("metrics");
    let path = temp.path().join("partial-legacy.json");
    write_json(&path, report.value());
    let result = run_cli(&["rejudge".into(), path_string(&path)]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    let expected = legacy_expected_warning(1, total);
    assert_eq!(result.stdout.matches(&expected).count(), 1);
    assert!(result.stdout.contains("PASS  mem.leak_10k"));
    assert_eq!(result.stdout.matches("PASS  ").count(), total);
}

#[test]
fn metrics_object_missing_budget_key_stays_new_fail() {
    let repo = repo_root();
    let temp = TempDir::new("missing-metric");
    let mut report = rp6(&repo);
    row_mut(&mut report, "mem.leak_10k")["metrics"] = json!({});
    let path = temp.path().join("missing-metric.json");
    write_json(&path, report.value());
    let result = run_cli(&["rejudge".into(), path_string(&path)]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(result.stdout.contains("NEW-FAIL  mem.leak_10k"));
    assert!(result.stdout.contains("rss_delta_mb missing"));
    assert!(!result.stdout.contains("WARN legacy report:"));
}

#[test]
fn legacy_repeat_keeps_metrics_absent_and_warns_once() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let total = common::scenario_count(&repo);
    let reports = vec![
        legacy_report(&repo),
        legacy_report(&repo),
        legacy_report(&repo),
    ];
    let combined = combine_reports(&reports, &scenarios).expect("combine");
    assert!(row(&combined, "perf.soak").get("metrics").is_none());
    assert!(row(&combined, "perf.soak").get("spread").is_none());
    let mut warnings = WarningSink::new();
    let baseline = rp6(&repo);
    let verdicts = judge_repeated_reports(
        &reports,
        &combined,
        &scenarios,
        &KnownEntries::new(),
        Some(&baseline),
        &JudgeOptions::default(),
        &mut warnings,
    );
    assert_eq!(
        warnings.deferred().to_vec(),
        vec![legacy_expected_warning(total, total)]
    );
    assert!(verdicts.iter().all(|row| row.verdict == "PASS"));
    assert_eq!(exit_code(&verdicts), 0);
}

#[test]
fn simulated_round_trip_still_keeps_device_key() {
    let repo = repo_root();
    let sim = rp6_sim(&repo);
    assert_eq!(sim.device_key().expect("key"), "qualcommstock-sim");
}

#[test]
fn repeated_charging_diff_does_not_soften_regression() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut report = rp6(&repo);
    set_fps(&mut report, 100.0);
    let combined = combine_reports(std::slice::from_ref(&report), &scenarios).expect("combine");
    let options = JudgeOptions {
        state_diffs: vec!["charging baseline=false current=true".to_string()],
        ..JudgeOptions::default()
    };
    let verdicts = by_id(&judge_repeated_reports(
        std::slice::from_ref(&report),
        &combined,
        &scenarios,
        &KnownEntries::new(),
        Some(&rp6(&repo)),
        &options,
        &mut WarningSink::new(),
    ));
    assert_eq!(verdicts["perf.soak"].verdict, "REGRESSION");
    assert_eq!(
        exit_code(&verdicts.values().cloned().collect::<Vec<_>>()),
        1
    );
}

#[test]
fn repeated_single_run_and_injected_labels() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut report = rp6(&repo);
    set_fps(&mut report, 100.0);
    let combined = combine_reports(std::slice::from_ref(&report), &scenarios).expect("combine");
    let options = JudgeOptions {
        single_run: true,
        injected: "slow".to_string(),
        ..JudgeOptions::default()
    };
    let verdicts = judge_repeated_reports(
        std::slice::from_ref(&report),
        &combined,
        &scenarios,
        &KnownEntries::new(),
        Some(&rp6(&repo)),
        &options,
        &mut WarningSink::new(),
    );
    let lookup = by_id(&verdicts);
    let soak = &lookup["perf.soak"];
    assert_eq!(soak.verdict, "REGRESSION?");
    assert!(soak.injected == "slow");
    assert!(
        soak.reason
            .contains("single run: rerun with --repeat 3 to confirm")
    );
    assert_eq!(exit_code(&verdicts), 2);
    let text = format_text(&verdicts);
    assert!(text.contains("REGRESSION?  perf.soak  aliased [injected=slow]"));
    assert!(text.contains("[injected=slow]"));
}
