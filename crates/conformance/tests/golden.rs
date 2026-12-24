// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

mod common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use common::{
    CmdResult, TempDir, base_value, budget_broken_value, conformance_dir, device_fail_value,
    fps_down_20_value, legacy_value, missing_metric_value, path_string, repo_root, run_cli,
    scenarios_path, simulated_value, skip_after_pass_value, write_json, write_text,
};
use conformance::{
    JudgeOptions, Report, WarningSink, combine_reports, exit_code, format_text,
    judge_repeated_reports, load_known, load_scenarios, spread_lines_for, write_state_sidecar,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

enum Case {
    Cli {
        name: String,
        args: Vec<String>,
    },
    Combine {
        name: String,
        reports: Vec<String>,
        scenarios: String,
    },
    Repeated {
        name: String,
        reports: Vec<String>,
        baseline: Option<String>,
        known_dir: String,
        scenarios: String,
        state_diffs: Vec<String>,
        thermal: bool,
        spread: bool,
        injected: String,
        single_run: bool,
    },
}

fn compact_report(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.remove("driver_profile");
        if let Some(device) = object.get_mut("device").and_then(Value::as_object_mut) {
            let selected = device.get("selected_backend").cloned();
            device.clear();
            if let Some(selected) = selected {
                device.insert("selected_backend".to_string(), selected);
            }
        }
        if let Some(results) = object.get_mut("results").and_then(Value::as_array_mut) {
            for row in results {
                if let Some(map) = row.as_object_mut() {
                    for key in [
                        "category",
                        "detail",
                        "ms",
                        "rss_peak_mb",
                        "mem_available_end_mb",
                        "run_counts",
                    ] {
                        map.remove(key);
                    }
                }
            }
        }
    }
    value
}

fn rp6_value(repo: &Path) -> Value {
    compact_report(base_value(repo))
}

fn row_mut<'a>(value: &'a mut Value, sid: &str) -> Option<&'a mut Value> {
    value["results"]
        .as_array_mut()?
        .iter_mut()
        .find(|row| row["id"].as_str() == Some(sid))
}

fn save_report(temp: &TempDir, name: &str, value: &Value) -> String {
    let path = temp.path().join(name);
    write_json(&path, &compact_report(value.clone()));
    path_string(&path)
}

fn add_cli(cases: &mut Vec<Case>, name: &str, args: Vec<String>) {
    cases.push(Case::Cli {
        name: name.to_string(),
        args,
    });
}

fn add_combine(cases: &mut Vec<Case>, name: &str, reports: &[String], scenarios: &str) {
    cases.push(Case::Combine {
        name: name.to_string(),
        reports: reports.to_vec(),
        scenarios: scenarios.to_string(),
    });
}

#[allow(clippy::too_many_arguments)]
fn add_repeated(
    cases: &mut Vec<Case>,
    name: &str,
    reports: &[String],
    scenarios: &str,
    known_dir_path: &str,
    baseline: Option<&str>,
    state_diffs: &[&str],
    thermal: bool,
    spread: bool,
) {
    add_repeated_case(
        cases,
        name,
        reports,
        scenarios,
        known_dir_path,
        baseline,
        state_diffs,
        thermal,
        spread,
        "",
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn add_repeated_case(
    cases: &mut Vec<Case>,
    name: &str,
    reports: &[String],
    scenarios: &str,
    known_dir_path: &str,
    baseline: Option<&str>,
    state_diffs: &[&str],
    thermal: bool,
    spread: bool,
    injected: &str,
    single_run: bool,
) {
    cases.push(Case::Repeated {
        name: name.to_string(),
        reports: reports.to_vec(),
        baseline: baseline.map(str::to_string),
        known_dir: known_dir_path.to_string(),
        scenarios: scenarios.to_string(),
        state_diffs: state_diffs.iter().map(|value| value.to_string()).collect(),
        thermal,
        spread,
        injected: injected.to_string(),
        single_run,
    });
}

#[allow(clippy::too_many_arguments)]
fn add_state_compare(
    cases: &mut Vec<Case>,
    temp: &TempDir,
    repo: &Path,
    name: &str,
    baseline_state: Option<&Value>,
    current_state: Option<&Value>,
    extra_args: &[&str],
    change: impl FnOnce(&mut Value),
) {
    let base = temp.path().join(format!("{}-base.json", name));
    let current = temp.path().join(format!("{}-current.json", name));
    let baseline_report = rp6_value(repo);
    write_json(&base, &baseline_report);
    if let Some(state) = baseline_state {
        write_state_sidecar(&base, state).expect("baseline state");
    }
    let mut changed = rp6_value(repo);
    change(&mut changed);
    write_json(&current, &changed);
    if let Some(state) = current_state {
        write_state_sidecar(&current, state).expect("current state");
    }
    let mut args = vec![
        "compare".to_string(),
        path_string(&current),
        "--baseline".to_string(),
        path_string(&base),
    ];
    args.extend(extra_args.iter().map(|value| value.to_string()));
    add_cli(cases, name, args);
}

fn add_report_cases(
    cases: &mut Vec<Case>,
    temp: &TempDir,
    name: &str,
    value: &Value,
    include_json: bool,
) -> String {
    let path = save_report(temp, &format!("{}.json", name), value);
    add_cli(
        cases,
        &format!("rejudge constructed {}", name),
        vec!["rejudge".to_string(), path.clone()],
    );
    if include_json {
        add_cli(
            cases,
            &format!("rejudge constructed {} json", name),
            vec!["rejudge".to_string(), path.clone(), "--json".to_string()],
        );
    }
    path
}

fn three_reports_values(repo: &Path) -> Vec<Value> {
    let base = rp6_value(repo);
    let base_fps = row_value(&base, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("base fps");
    let base_cpu = row_value(&base, "perf.soak")["metrics"]["cpu_frame_ms"]
        .as_f64()
        .expect("base cpu");
    let mut reports = Vec::new();
    for (fps, cpu) in [
        (base_fps - 10.0, base_cpu * 0.98),
        (base_fps - 25.0, base_cpu),
        (base_fps + 10.0, base_cpu * 1.03),
    ] {
        let mut report = rp6_value(repo);
        {
            let metrics = row_mut(&mut report, "perf.soak").expect("soak")["metrics"]
                .as_object_mut()
                .expect("metrics");
            metrics.insert("fps_avg".into(), json!(fps));
            metrics.insert("cpu_frame_ms".into(), json!(cpu));
        }
        reports.push(report);
    }
    reports
}

fn row_value<'a>(report: &'a Value, sid: &str) -> &'a Value {
    report["results"]
        .as_array()
        .expect("results")
        .iter()
        .find(|row| row["id"].as_str() == Some(sid))
        .expect("row")
}

fn variant_values(repo: &Path) -> Vec<(&'static str, Value)> {
    vec![
        ("qualcommstock", base_value(repo)),
        ("budget-broken", budget_broken_value(repo)),
        ("device-fail", device_fail_value(repo)),
        ("fps-down-20", fps_down_20_value(repo)),
        ("missing-metric", missing_metric_value(repo)),
        ("simulated", simulated_value(repo)),
        ("skip-after-pass", skip_after_pass_value(repo)),
    ]
    .into_iter()
    .map(|(name, value)| (name, compact_report(value)))
    .collect()
}

fn save_reports(temp: &TempDir, prefix: &str, reports: &[Value]) -> Vec<String> {
    reports
        .iter()
        .enumerate()
        .map(|(index, report)| save_report(temp, &format!("{}-{}.json", prefix, index), report))
        .collect()
}

fn build_cases(cases: &mut Vec<Case>, temp: &TempDir, repo: &Path) {
    let fixtures = conformance_dir(repo).join("fixtures");
    let scenarios = scenarios_path(repo);
    let scenarios_str = path_string(&scenarios);
    let mut variant_paths = Vec::new();
    for (name, value) in variant_values(repo) {
        let path = temp.path().join(format!("variant-{}.json", name));
        write_json(&path, &value);
        variant_paths.push((name.to_string(), path_string(&path)));
    }
    let rp6_path = variant_paths
        .iter()
        .find(|(name, _)| name == "qualcommstock")
        .expect("base variant")
        .1
        .clone();
    for (name, path) in &variant_paths {
        add_cli(
            cases,
            &format!("variant {} rejudge", name),
            vec!["rejudge".into(), path.clone()],
        );
        add_cli(
            cases,
            &format!("variant {} rejudge json", name),
            vec!["rejudge".into(), path.clone(), "--json".into()],
        );
        add_cli(
            cases,
            &format!("variant {} compare", name),
            vec!["compare".into(), path.clone()],
        );
        add_cli(
            cases,
            &format!("variant {} compare json", name),
            vec!["compare".into(), path.clone(), "--json".into()],
        );
        add_cli(
            cases,
            &format!("variant {} compare baseline", name),
            vec![
                "compare".into(),
                path.clone(),
                "--baseline".into(),
                rp6_path.clone(),
            ],
        );
        add_cli(
            cases,
            &format!("variant {} compare baseline json", name),
            vec![
                "compare".into(),
                path.clone(),
                "--baseline".into(),
                rp6_path.clone(),
                "--json".into(),
            ],
        );
        for known_name in ["known-failure", "known-fixed", "known-skip"] {
            add_cli(
                cases,
                &format!("variant {} rejudge {}", name, known_name),
                vec![
                    "rejudge".into(),
                    path.clone(),
                    "--known-dir".into(),
                    path_string(&fixtures.join(known_name)),
                ],
            );
        }
        add_combine(
            cases,
            &format!("variant {} combine single", name),
            std::slice::from_ref(path),
            &scenarios_str,
        );
        add_combine(
            cases,
            &format!("variant {} combine itself", name),
            &[path.clone(), path.clone()],
            &scenarios_str,
        );
    }
    let variant_path = |name: &str| -> String {
        variant_paths
            .iter()
            .find(|(key, _)| key == name)
            .unwrap_or_else(|| panic!("missing variant {}", name))
            .1
            .clone()
    };
    let device_fail_path = variant_path("device-fail");
    let fps_down_path = variant_path("fps-down-20");
    let budget_broken_path = variant_path("budget-broken");
    let base_report = rp6_value(repo);
    let base_fps = row_value(&base_report, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("base fps");
    let base_cpu = row_value(&base_report, "perf.soak")["metrics"]["cpu_frame_ms"]
        .as_f64()
        .expect("base cpu");

    let garbage = temp.path().join("garbage.json");
    write_text(&garbage, "not json\n");
    add_cli(
        cases,
        "input error garbage json",
        vec!["rejudge".into(), path_string(&garbage)],
    );
    add_cli(
        cases,
        "input error missing report",
        vec![
            "rejudge".into(),
            path_string(&temp.path().join("does-not-exist.json")),
        ],
    );

    let mut wrong = rp6_value(repo);
    wrong["format"] = json!("peanuts-conformance/1");
    let wrong_path = save_report(temp, "wrong-format.json", &wrong);
    add_cli(
        cases,
        "input error wrong format",
        vec!["rejudge".into(), wrong_path],
    );
    let mut bad_metrics = rp6_value(repo);
    row_mut(&mut bad_metrics, "hal.probe").expect("row")["metrics"] = json!([]);
    let bad_metrics_path = save_report(temp, "bad-metrics.json", &bad_metrics);
    add_cli(
        cases,
        "input error bad metrics",
        vec!["rejudge".into(), bad_metrics_path],
    );
    let bad_scenarios = temp.path().join("bad.toml");
    write_text(&bad_scenarios, "schema = \"wrong\"\n");
    add_cli(
        cases,
        "input error bad scenarios schema",
        vec![
            "rejudge".into(),
            rp6_path.clone(),
            "--scenarios".into(),
            path_string(&bad_scenarios),
        ],
    );

    let bad_known = temp.path().join("bad-known");
    fs::create_dir_all(&bad_known).expect("bad known");
    write_text(
        &bad_known.join("any.tsv"),
        "scenario_id\tversion\texpect\tissue\tnote\nhal.probe\t1\tMAYBE\t-\tbad expect\n",
    );
    add_cli(
        cases,
        "input error bad known expect",
        vec![
            "rejudge".into(),
            rp6_path.clone(),
            "--known-dir".into(),
            path_string(&bad_known),
        ],
    );
    let header = "scenario_id\tversion\texpect\tissue\tnote\n";
    for (label, row_text, cols) in [
        ("4cols", "hal.probe\t1\tFAIL\t-\n", 4),
        ("6cols", "hal.probe\t1\tFAIL\t-\tnote\textra\n", 6),
    ] {
        let dir = temp.path().join(format!("known-{}", label));
        fs::create_dir_all(&dir).expect("known dir");
        write_text(&dir.join("any.tsv"), &format!("{}{}", header, row_text));
        add_cli(
            cases,
            &format!("input error known {} cols", cols),
            vec![
                "rejudge".into(),
                rp6_path.clone(),
                "--known-dir".into(),
                path_string(&dir),
            ],
        );
    }
    let known_ok = temp.path().join("known-ok");
    fs::create_dir_all(&known_ok).expect("known ok");
    write_text(
        &known_ok.join("any.tsv"),
        &format!(
            "{}{}{}",
            header, "hal.probe\t1\tFAIL\t-\t\n", "mem.alias\t1\tFAIL\t-\t-\n"
        ),
    );
    add_cli(
        cases,
        "known empty note and dash",
        vec![
            "rejudge".into(),
            rp6_path.clone(),
            "--known-dir".into(),
            path_string(&known_ok),
        ],
    );

    let override_known = temp.path().join("known-override");
    fs::create_dir_all(&override_known).expect("override known");
    write_text(
        &override_known.join("any.tsv"),
        &format!("{}{}", header, "rg.coalesce\t1\tFAIL\t-\tany\n"),
    );
    write_text(
        &override_known.join("qualcommstock.tsv"),
        &format!("{}{}", header, "rg.coalesce\t1\tSKIP\t-\tspecific\n"),
    );
    write_text(
        &override_known.join("qualcommstock-sim.tsv"),
        &format!("{}{}", header, "rg.coalesce\t1\tFAIL\t-\tsim specific\n"),
    );
    add_cli(
        cases,
        "known device override real",
        vec![
            "rejudge".into(),
            device_fail_path.clone(),
            "--known-dir".into(),
            path_string(&override_known),
        ],
    );
    let mut sim = device_fail_value(repo);
    for result in sim["results"].as_array_mut().expect("results") {
        result["simulated"] = json!(true);
        result["path"] = json!("shadow");
    }
    let sim_path = save_report(temp, "sim-device-fail.json", &sim);
    add_cli(
        cases,
        "known device override sim",
        vec![
            "rejudge".into(),
            sim_path,
            "--known-dir".into(),
            path_string(&override_known),
        ],
    );

    let mut unknown_pass = rp6_value(repo);
    unknown_pass["results"]
        .as_array_mut()
        .expect("results")
        .push(json!({
            "id": "future.scenario",
            "version": 1,
            "status": "PASS",
            "path": "native",
            "simulated": false,
            "detail": "",
            "metrics": {},
        }));
    add_report_cases(cases, temp, "unknown-pass", &unknown_pass, false);
    let mut unknown_fail = unknown_pass.clone();
    let last = unknown_fail["results"]
        .as_array_mut()
        .expect("results")
        .last_mut()
        .expect("last");
    last["status"] = json!("FAIL");
    add_report_cases(cases, temp, "unknown-fail", &unknown_fail, false);

    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "rg.coalesce").expect("row")["metrics"]["pixel_ok"] = json!(0);
    add_report_cases(cases, temp, "pixel-ok-0", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "rg.coalesce").expect("row")["metrics"]["pixel_ok"] = json!(2);
    add_report_cases(cases, temp, "pixel-ok-2", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "rg.coalesce").expect("row")["metrics"]["bar_kept_delta"] = json!(4);
    add_report_cases(cases, temp, "bar-kept-4", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "fg.chain_smoke").expect("row")["metrics"]["slabs"] = json!(9);
    add_report_cases(cases, temp, "slabs-9", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "fg.chain_smoke").expect("row")["metrics"]["slabs"] = json!(0);
    add_report_cases(cases, temp, "slabs-0", &variant, false);
    let mut variant = rp6_value(repo);
    {
        let metrics = row_mut(&mut variant, "rg.coalesce").expect("row")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.insert("bar_keep_on".into(), json!(0));
        metrics.insert("bar_kept_delta".into(), json!(99));
    }
    add_report_cases(cases, temp, "when-off", &variant, false);
    let mut variant = rp6_value(repo);
    {
        let metrics = row_mut(&mut variant, "rg.coalesce").expect("row")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.insert("bar_keep_on".into(), json!(1));
        metrics.insert("bar_kept_delta".into(), json!(2));
    }
    add_report_cases(cases, temp, "when-on", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "tex.rgba_bcn").expect("row")["metrics"]["bcn_native_count"] = json!(3);
    row_mut(&mut variant, "tex.rgba_bcn").expect("row")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("bc1_max_diff");
    add_report_cases(cases, temp, "bc1-missing-low-native", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "tex.rgba_bcn").expect("row")["metrics"]["bcn_native_count"] = json!(7);
    row_mut(&mut variant, "tex.rgba_bcn").expect("row")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("bc1_max_diff");
    add_report_cases(cases, temp, "bc1-missing", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "tex.rgba_bcn").expect("row")["metrics"]["bc1_max_diff"] = json!(3);
    add_report_cases(cases, temp, "bc1-3", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "mem.leak_10k").expect("row")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("rss_delta_mb");
    add_report_cases(cases, temp, "missing-budget-metric", &variant, false);
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "perf.soak").expect("row")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("fps_avg");
    let missing_fps_path = add_report_cases(cases, temp, "missing-tracked-fps", &variant, false);
    add_cli(
        cases,
        "compare missing tracked fps note",
        vec![
            "compare".into(),
            missing_fps_path,
            "--baseline".into(),
            rp6_path.clone(),
        ],
    );
    let mut baseline_missing_cpu = rp6_value(repo);
    row_mut(&mut baseline_missing_cpu, "perf.soak").expect("row")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("cpu_frame_ms");
    let baseline_missing_cpu_path =
        save_report(temp, "missing-cpu-baseline.json", &baseline_missing_cpu);
    add_cli(
        cases,
        "compare missing tracked cpu in baseline",
        vec![
            "compare".into(),
            rp6_path.clone(),
            "--baseline".into(),
            baseline_missing_cpu_path.clone(),
        ],
    );
    let mut current_missing_cpu = rp6_value(repo);
    {
        let metrics = row_mut(&mut current_missing_cpu, "perf.soak").expect("row")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.remove("cpu_frame_ms");
        metrics.insert("fps_avg".into(), json!(100.176));
    }
    let current_missing_cpu_path =
        save_report(temp, "missing-cpu-current.json", &current_missing_cpu);
    add_cli(
        cases,
        "compare missing tracked cpu still regresses",
        vec![
            "compare".into(),
            current_missing_cpu_path,
            "--baseline".into(),
            rp6_path.clone(),
        ],
    );
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "perf.soak").expect("row")["metrics"]["fps_avg"] =
        json!(base_fps * 0.901);
    let boundary_pass = save_report(temp, "fps-boundary-pass.json", &variant);
    row_mut(&mut variant, "perf.soak").expect("row")["metrics"]["fps_avg"] =
        json!(base_fps * 0.899);
    let boundary_fail = save_report(temp, "fps-boundary-fail.json", &variant);
    let mut boundary_baseline = rp6_value(repo);
    row_mut(&mut boundary_baseline, "perf.soak")
        .expect("row")
        .as_object_mut()
        .expect("row")
        .remove("spread");
    let boundary_baseline_path = save_report(temp, "boundary-baseline.json", &boundary_baseline);
    add_cli(
        cases,
        "regression boundary pass",
        vec![
            "compare".into(),
            boundary_pass,
            "--baseline".into(),
            boundary_baseline_path.clone(),
        ],
    );
    add_cli(
        cases,
        "regression boundary fail",
        vec![
            "compare".into(),
            boundary_fail,
            "--baseline".into(),
            boundary_baseline_path.clone(),
        ],
    );
    let mut variant = rp6_value(repo);
    row_mut(&mut variant, "perf.soak").expect("row")["metrics"]["cpu_frame_ms"] =
        json!(base_cpu * 1.149);
    let cpu_pass = save_report(temp, "cpu-boundary-pass.json", &variant);
    row_mut(&mut variant, "perf.soak").expect("row")["metrics"]["cpu_frame_ms"] =
        json!(base_cpu * 1.151);
    let cpu_fail = save_report(temp, "cpu-boundary-fail.json", &variant);
    add_cli(
        cases,
        "lower better boundary pass",
        vec![
            "compare".into(),
            cpu_pass,
            "--baseline".into(),
            boundary_baseline_path.clone(),
        ],
    );
    add_cli(
        cases,
        "lower better boundary fail",
        vec![
            "compare".into(),
            cpu_fail,
            "--baseline".into(),
            boundary_baseline_path,
        ],
    );
    let mut variant = rp6_value(repo);
    {
        let metrics = row_mut(&mut variant, "perf.soak").expect("row")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.insert("fps_avg".into(), json!(100.176));
        metrics.insert("slope_rss_mb".into(), json!(3.0));
    }
    let budget_beats = save_report(temp, "budget-beats-regression.json", &variant);
    add_cli(
        cases,
        "budget failure beats regression",
        vec![
            "compare".into(),
            budget_beats,
            "--baseline".into(),
            rp6_path.clone(),
        ],
    );

    let mut baseline_spread = rp6_value(repo);
    row_mut(&mut baseline_spread, "perf.soak").expect("row")["spread"] = json!({
        "fps_avg": {"median": 216.47, "min": 210.0, "max": 223.0, "spread_pct": 6.0}
    });
    let spread_base_path = save_report(temp, "spread-baseline.json", &baseline_spread);
    let mut current = rp6_value(repo);
    row_mut(&mut current, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(base_fps * 0.89);
    let spread_pass = save_report(temp, "spread-pass.json", &current);
    row_mut(&mut current, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(base_fps * 0.8);
    let spread_fail = save_report(temp, "spread-fail.json", &current);
    add_cli(
        cases,
        "tolerance spread pass",
        vec![
            "compare".into(),
            spread_pass,
            "--baseline".into(),
            spread_base_path.clone(),
        ],
    );
    add_cli(
        cases,
        "tolerance spread fail",
        vec![
            "compare".into(),
            spread_fail,
            "--baseline".into(),
            spread_base_path,
        ],
    );
    let mut baseline_spread2 = rp6_value(repo);
    row_mut(&mut baseline_spread2, "perf.soak").expect("row")["spread"] = json!({
        "fps_avg": {"spread_pct": 2.0},
        "cpu_frame_ms": {"spread_pct": 1.0},
    });
    let spread2_base_path = save_report(temp, "spread2-baseline.json", &baseline_spread2);
    let mut current = rp6_value(repo);
    row_mut(&mut current, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(base_fps * 0.8);
    let spread2_fail = save_report(temp, "spread2-fail.json", &current);
    add_cli(
        cases,
        "tolerance spread below baseline scenario",
        vec![
            "compare".into(),
            spread2_fail,
            "--baseline".into(),
            spread2_base_path.clone(),
        ],
    );
    add_cli(
        cases,
        "tolerance spread below baseline pass",
        vec![
            "compare".into(),
            rp6_path.clone(),
            "--baseline".into(),
            spread2_base_path,
        ],
    );
    let known_perf = temp.path().join("known-perf");
    fs::create_dir_all(&known_perf).expect("known perf");
    write_text(
        &known_perf.join("any.tsv"),
        &format!("{}{}", header, "perf.soak\t1\tFAIL\t-\t\n"),
    );
    add_cli(
        cases,
        "known fail passing beats regression",
        vec![
            "compare".into(),
            fps_down_path.clone(),
            "--baseline".into(),
            rp6_path.clone(),
            "--known-dir".into(),
            path_string(&known_perf),
        ],
    );
    let known_leak = temp.path().join("known-leak");
    fs::create_dir_all(&known_leak).expect("known leak");
    write_text(
        &known_leak.join("any.tsv"),
        &format!(
            "{}{}",
            header, "mem.leak_10k\t1\tFAIL\thttps://example.invalid/1\tknown leak\n"
        ),
    );
    add_cli(
        cases,
        "known beats new fail",
        vec![
            "rejudge".into(),
            budget_broken_path.clone(),
            "--known-dir".into(),
            path_string(&known_leak),
        ],
    );

    let legacy = legacy_value(repo);
    let legacy_path = add_report_cases(cases, temp, "legacy", &legacy, true);
    add_cli(
        cases,
        "legacy compare baseline",
        vec![
            "compare".into(),
            legacy_path.clone(),
            "--baseline".into(),
            rp6_path.clone(),
        ],
    );
    let mut partial_legacy = rp6_value(repo);
    row_mut(&mut partial_legacy, "mem.leak_10k")
        .expect("row")
        .as_object_mut()
        .expect("row")
        .remove("metrics");
    add_report_cases(cases, temp, "partial-legacy", &partial_legacy, false);
    let mut missing_key = rp6_value(repo);
    row_mut(&mut missing_key, "mem.leak_10k").expect("row")["metrics"] = json!({});
    add_report_cases(cases, temp, "metrics-empty", &missing_key, false);

    add_state_compare(
        cases,
        temp,
        repo,
        "state mismatch regression",
        Some(&json!({"performance_mode": 2, "charging": true})),
        Some(&json!({"performance_mode": 0, "charging": true})),
        &[],
        |report| {
            row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
        },
    );
    let mut state_base = rp6_value(repo);
    row_mut(&mut state_base, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
    let state_base_path = save_report(temp, "state-base.json", &state_base);
    write_state_sidecar(
        Path::new(&state_base_path),
        &json!({"performance_mode": 2, "charging": true}),
    )
    .expect("base state");
    let mut state_changed = rp6_value(repo);
    row_mut(&mut state_changed, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
    let state_changed_path = save_report(temp, "state-changed.json", &state_changed);
    write_state_sidecar(
        Path::new(&state_changed_path),
        &json!({"performance_mode": 0, "charging": true}),
    )
    .expect("changed state");
    add_cli(
        cases,
        "state mismatch regression reverse",
        vec![
            "compare".into(),
            state_changed_path,
            "--baseline".into(),
            state_base_path,
        ],
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state charging json",
        Some(&json!({"performance_mode": 2, "charging": true})),
        Some(&json!({"performance_mode": 2, "charging": false})),
        &[],
        |report| {
            row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
        },
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state charging json flag",
        Some(&json!({"performance_mode": 2, "charging": true})),
        Some(&json!({"performance_mode": 2, "charging": false})),
        &["--json"],
        |report| {
            row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
        },
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state mismatch no regression",
        Some(&json!({"performance_mode": 2, "charging": true})),
        Some(&json!({"performance_mode": 0, "charging": true})),
        &[],
        |_report| {},
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state same regression",
        Some(&json!({"performance_mode": 2, "charging": true})),
        Some(&json!({"performance_mode": 2, "charging": true})),
        &[],
        |report| {
            row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
        },
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state budget failure",
        Some(&json!({"performance_mode": 2, "charging": true})),
        Some(&json!({"performance_mode": 0, "charging": true})),
        &[],
        |report| {
            let metrics = row_mut(report, "perf.soak").expect("row")["metrics"]
                .as_object_mut()
                .expect("metrics");
            metrics.insert("fps_avg".into(), json!(100.176));
            metrics.insert("slope_rss_mb".into(), json!(3.0));
        },
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state thermal throttled",
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 0})),
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 1})),
        &[],
        |report| {
            row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
        },
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state thermal budget failure",
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 0})),
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 1})),
        &[],
        |report| {
            let metrics = row_mut(report, "perf.soak").expect("row")["metrics"]
                .as_object_mut()
                .expect("metrics");
            metrics.insert("fps_avg".into(), json!(100.176));
            metrics.insert("slope_rss_mb".into(), json!(3.0));
        },
    );
    add_state_compare(
        cases,
        temp,
        repo,
        "state end thermal throttled",
        Some(&json!({"performance_mode": 2, "charging": true, "thermal_status": 0})),
        Some(&json!({
            "performance_mode": 2,
            "charging": true,
            "thermal_status": 0,
            "end_state": {"thermal_status": 2},
        })),
        &[],
        |report| {
            row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
        },
    );

    let mut reports = three_reports_values(repo);
    for (report, duration) in reports.iter_mut().zip([3.0, 2.0, 4.0]) {
        report["summary"]["duration_sec"] = json!(duration);
    }
    row_mut(&mut reports[1], "tex.rgba_bcn").expect("row")["status"] = json!("FAIL");
    let three_paths = save_reports(temp, "three", &reports);
    add_combine(cases, "combine three reports", &three_paths, &scenarios_str);

    let mut repeat_fail = reports.clone();
    row_mut(&mut repeat_fail[1], "mem.leak_10k").expect("row")["metrics"]["rss_delta_mb"] =
        json!(5.1);
    let repeat_fail_paths = save_reports(temp, "repeat-fail", &repeat_fail);
    let empty_known = temp.path().join("known-empty");
    fs::create_dir_all(&empty_known).expect("empty known");
    add_repeated(
        cases,
        "repeat any run fails",
        &repeat_fail_paths,
        &scenarios_str,
        &path_string(&empty_known),
        None,
        &[],
        false,
        false,
    );
    add_repeated(
        cases,
        "repeat tracked median pass",
        &three_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
    );
    let mut median_reports = three_reports_values(repo);
    for (report, fps) in
        median_reports
            .iter_mut()
            .zip([base_fps * 0.75, base_fps * 0.95, base_fps * 0.95])
    {
        row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(fps);
    }
    let median_paths = save_reports(temp, "median", &median_reports);
    add_repeated(
        cases,
        "repeat tracked median noise",
        &median_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
    );
    let mut regression_reports = three_reports_values(repo);
    for report in &mut regression_reports {
        row_mut(report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(base_fps * 0.8);
    }
    let regression_paths = save_reports(temp, "regression", &regression_reports);
    add_repeated(
        cases,
        "repeat tracked regression",
        &regression_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
    );
    add_repeated(
        cases,
        "repeat tracked regression state diff",
        &regression_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &["performance_mode baseline=2 current=0"],
        false,
        false,
    );
    add_repeated(
        cases,
        "repeat tracked regression thermal",
        &regression_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        true,
        false,
    );
    let known_repeat = temp.path().join("known-repeat");
    fs::create_dir_all(&known_repeat).expect("known repeat");
    write_text(
        &known_repeat.join("any.tsv"),
        &format!("{}{}", header, "tex.rgba_bcn\t1\tFAIL\t-\t\n"),
    );
    let mut known_reports = three_reports_values(repo);
    for report in &mut known_reports {
        row_mut(report, "tex.rgba_bcn").expect("row")["status"] = json!("FAIL");
    }
    let known_paths = save_reports(temp, "known-repeat", &known_reports);
    add_repeated(
        cases,
        "repeat known fails",
        &known_paths,
        &scenarios_str,
        &path_string(&known_repeat),
        None,
        &[],
        false,
        false,
    );
    let legacy_repeat_paths = save_reports(
        temp,
        "legacy-repeat",
        &[legacy.clone(), legacy.clone(), legacy.clone()],
    );
    add_repeated(
        cases,
        "repeat legacy",
        &legacy_repeat_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
    );
    let unknown_repeat_paths = save_reports(
        temp,
        "unknown-repeat",
        &[unknown_pass.clone(), unknown_pass.clone(), unknown_pass],
    );
    add_repeated(
        cases,
        "repeat unknown scenario warnings",
        &unknown_repeat_paths,
        &scenarios_str,
        &path_string(&empty_known),
        None,
        &[],
        false,
        false,
    );
    add_repeated(
        cases,
        "repeat spread lines",
        &three_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        true,
    );
    add_repeated(
        cases,
        "repeat single report",
        std::slice::from_ref(&rp6_path),
        &scenarios_str,
        &path_string(&empty_known),
        None,
        &[],
        false,
        false,
    );

    let mut legacy_reports = vec![legacy.clone(), legacy.clone(), legacy.clone()];
    legacy_reports[0]["summary"]["duration_sec"] = json!(3.0);
    let legacy_combined_paths = save_reports(temp, "legacy-combine", &legacy_reports);
    add_combine(
        cases,
        "combine legacy reports",
        &legacy_combined_paths,
        &scenarios_str,
    );
    let mut mixed = three_reports_values(repo);
    for result in mixed[1]["results"].as_array_mut().expect("results") {
        result.as_object_mut().expect("row").remove("metrics");
    }
    let mixed_paths = save_reports(temp, "mixed", &mixed);
    add_combine(cases, "combine mixed legacy", &mixed_paths, &scenarios_str);
    let mut skip_reports = vec![rp6_value(repo), rp6_value(repo), rp6_value(repo)];
    for report in &mut skip_reports {
        row_mut(report, "tex.rgba_bcn").expect("row")["status"] = json!("SKIP");
    }
    row_mut(&mut skip_reports[0], "mem.alias").expect("row")["status"] = json!("PASS-FALLBACK");
    let skip_paths = save_reports(temp, "skip-combine", &skip_reports);
    add_combine(cases, "combine skip fallback", &skip_paths, &scenarios_str);
    let mut no_duration = vec![rp6_value(repo), rp6_value(repo)];
    no_duration[0]
        .as_object_mut()
        .expect("obj")
        .remove("summary");
    no_duration[0]
        .as_object_mut()
        .expect("obj")
        .remove("perf_micro_soak");
    no_duration[1]
        .as_object_mut()
        .expect("obj")
        .remove("summary");
    no_duration[1]["perf_micro_soak"] = Value::Null;
    let no_duration_paths = save_reports(temp, "no-duration", &no_duration);
    add_combine(
        cases,
        "combine missing durations and soak",
        &no_duration_paths,
        &scenarios_str,
    );
    let mut zero_median = Vec::new();
    for fps in [-10.0, 0.0, 10.0] {
        let mut report = rp6_value(repo);
        row_mut(&mut report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(fps);
        row_mut(&mut report, "perf.soak").expect("row")["metrics"]["cpu_frame_ms"] = json!(0.0);
        zero_median.push(report);
    }
    let zero_paths = save_reports(temp, "zero-median", &zero_median);
    add_combine(
        cases,
        "combine zero median spread",
        &zero_paths,
        &scenarios_str,
    );
    let mut missing_row = vec![rp6_value(repo), rp6_value(repo)];
    missing_row[1]["results"]
        .as_array_mut()
        .expect("results")
        .pop();
    let missing_row_paths = save_reports(temp, "missing-row", &missing_row);
    add_combine(
        cases,
        "combine missing row",
        &missing_row_paths,
        &scenarios_str,
    );
    let mut round_reports = Vec::new();
    for value in [216.471234, 216.471235, 216.471236] {
        let mut report = rp6_value(repo);
        row_mut(&mut report, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(value);
        report["summary"]["duration_sec"] = json!(value);
        round_reports.push(report);
    }
    let round_paths = save_reports(temp, "round", &round_reports);
    add_combine(
        cases,
        "combine float rounding",
        &round_paths,
        &scenarios_str,
    );

    // Injected labels, informational charging and single-run gating.
    let clean_base_path = save_report(temp, "injected-clean-base.json", &rp6_value(repo));
    write_state_sidecar(
        Path::new(&clean_base_path),
        &json!({"performance_mode": 2, "charging": false}),
    )
    .expect("clean base state");
    let mut injected_value = rp6_value(repo);
    row_mut(&mut injected_value, "perf.soak").expect("row")["metrics"]["fps_avg"] = json!(100.176);
    let injected_path = save_report(temp, "injected.json", &injected_value);
    write_state_sidecar(
        Path::new(&injected_path),
        &json!({"performance_mode": 2, "charging": false, "injected": " Slow "}),
    )
    .expect("injected state");
    add_cli(
        cases,
        "injected compare text",
        vec![
            "compare".into(),
            injected_path.clone(),
            "--baseline".into(),
            clean_base_path.clone(),
        ],
    );
    add_cli(
        cases,
        "injected compare json",
        vec![
            "compare".into(),
            injected_path.clone(),
            "--baseline".into(),
            clean_base_path.clone(),
            "--json".into(),
        ],
    );

    let injected_charging_path = save_report(temp, "injected-charging.json", &injected_value);
    write_state_sidecar(
        Path::new(&injected_charging_path),
        &json!({"performance_mode": 2, "charging": true, "injected": "slow"}),
    )
    .expect("injected charging state");
    add_cli(
        cases,
        "charging regression stays regression with injected warn",
        vec![
            "compare".into(),
            injected_charging_path,
            "--baseline".into(),
            clean_base_path.clone(),
        ],
    );
    let clean_charging_path = save_report(temp, "injected-clean-charging.json", &rp6_value(repo));
    write_state_sidecar(
        Path::new(&clean_charging_path),
        &json!({"performance_mode": 2, "charging": true}),
    )
    .expect("clean charging state");
    add_cli(
        cases,
        "charging warning without regression",
        vec![
            "compare".into(),
            clean_charging_path,
            "--baseline".into(),
            clean_base_path.clone(),
        ],
    );

    add_cli(
        cases,
        "injected baseline refused",
        vec![
            "compare".into(),
            clean_base_path.clone(),
            "--baseline".into(),
            injected_path.clone(),
        ],
    );
    let mut embedded_injected = rp6_value(repo);
    embedded_injected["injected"] = json!(" BCN ");
    let embedded_injected_path = save_report(temp, "embedded-injected.json", &embedded_injected);
    add_cli(
        cases,
        "embedded injected baseline refused",
        vec![
            "compare".into(),
            clean_base_path.clone(),
            "--baseline".into(),
            embedded_injected_path,
        ],
    );
    let mut embedded_current = rp6_value(repo);
    embedded_current["injected"] = json!(" Leak ");
    let embedded_current_path = save_report(temp, "embedded-current.json", &embedded_current);
    add_cli(
        cases,
        "embedded injected rejudge",
        vec!["rejudge".into(), embedded_current_path.clone()],
    );
    add_cli(
        cases,
        "embedded injected rejudge json",
        vec!["rejudge".into(), embedded_current_path, "--json".into()],
    );

    let mut injected_broken = rp6_value(repo);
    row_mut(&mut injected_broken, "mem.leak_10k").expect("row")["metrics"]["rss_delta_mb"] =
        json!(5.1);
    let injected_broken_path = save_report(temp, "injected-broken.json", &injected_broken);
    write_state_sidecar(
        Path::new(&injected_broken_path),
        &json!({"performance_mode": 2, "charging": false, "injected": "slow"}),
    )
    .expect("injected broken state");
    add_cli(
        cases,
        "injected rejudge",
        vec!["rejudge".into(), injected_broken_path.clone()],
    );
    add_cli(
        cases,
        "injected rejudge json",
        vec![
            "rejudge".into(),
            injected_broken_path.clone(),
            "--json".into(),
        ],
    );

    let mut injected_legacy = rp6_value(repo);
    for result in injected_legacy["results"].as_array_mut().expect("results") {
        result.as_object_mut().expect("row").remove("metrics");
    }
    let injected_legacy_path = save_report(temp, "injected-legacy.json", &injected_legacy);
    write_state_sidecar(
        Path::new(&injected_legacy_path),
        &json!({"performance_mode": 2, "charging": false, "injected": "leak"}),
    )
    .expect("injected legacy state");
    add_cli(
        cases,
        "injected legacy warning",
        vec![
            "compare".into(),
            injected_legacy_path,
            "--baseline".into(),
            clean_base_path.clone(),
        ],
    );

    let mut injected_unknown = rp6_value(repo);
    injected_unknown["results"]
        .as_array_mut()
        .expect("results")
        .push(json!({
            "id": "future.scenario",
            "version": 1,
            "status": "PASS",
            "path": "native",
            "simulated": false,
            "detail": "",
            "metrics": {},
        }));
    let injected_unknown_path = save_report(temp, "injected-unknown.json", &injected_unknown);
    write_state_sidecar(
        Path::new(&injected_unknown_path),
        &json!({"performance_mode": 2, "charging": false, "injected": "bcn"}),
    )
    .expect("injected unknown state");
    add_cli(
        cases,
        "injected unknown scenario warns",
        vec!["rejudge".into(), injected_unknown_path],
    );

    let single_report = save_report(temp, "single-run.json", &injected_value);
    add_repeated_case(
        cases,
        "single run regression",
        std::slice::from_ref(&single_report),
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
        "",
        true,
    );
    let mut single_broken = injected_value.clone();
    row_mut(&mut single_broken, "perf.soak").expect("soak")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .insert("slope_rss_mb".into(), json!(3.0));
    let single_broken_path = save_report(temp, "single-run-broken.json", &single_broken);
    add_repeated_case(
        cases,
        "single run budget failure",
        std::slice::from_ref(&single_broken_path),
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
        "",
        true,
    );
    add_repeated_case(
        cases,
        "single run repeated median regression",
        &regression_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
        "",
        true,
    );
    add_repeated_case(
        cases,
        "injected repeated regression",
        &regression_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[],
        false,
        false,
        "slow",
        false,
    );
    add_repeated_case(
        cases,
        "repeated charging diff stays regression",
        &regression_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &["charging baseline=false current=true"],
        false,
        false,
        "",
        false,
    );
    add_repeated_case(
        cases,
        "repeated performance mode and charging gate",
        &regression_paths,
        &scenarios_str,
        &path_string(&empty_known),
        Some(&rp6_path),
        &[
            "performance_mode baseline=2 current=0",
            "charging baseline=false current=true",
        ],
        false,
        false,
        "slow",
        false,
    );
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
}

const GOLDEN_FILES: [&str; 4] = [
    "compare.json",
    "rejudge.json",
    "combine.json",
    "repeated.json",
];

fn normalize_windows_golden_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let matched = ["<tmp>\\", "<repo>\\"]
            .iter()
            .find(|prefix| text[i..].starts_with(**prefix));
        if let Some(prefix) = matched {
            out.push_str(&prefix[..prefix.len() - 1]);
            out.push('/');
            i += prefix.len();
            while i < bytes.len() {
                let ch = bytes[i] as char;
                if ch.is_whitespace() || matches!(ch, ':' | '"' | '\'' | ')') {
                    break;
                }
                out.push(if ch == '\\' { '/' } else { ch });
                i += 1;
            }
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    let mut lines_out = String::with_capacity(out.len());
    for line in out.split_inclusive('\n') {
        if line.contains("cannot read report ") && line.contains(" (os error 2)") {
            if let Some((head, _)) = line.split_once(" (os error 2)") {
                if let Some((prefix, _)) = head.rsplit_once(": ") {
                    lines_out.push_str(prefix);
                    lines_out.push_str(": No such file or directory (os error 2)");
                    if line.ends_with('\n') {
                        lines_out.push('\n');
                    }
                    continue;
                }
            }
        }
        lines_out.push_str(line);
    }
    lines_out
}

fn normalize(text: &str, repo: &Path, temp: &TempDir) -> String {
    let text = text.replace(&path_string(temp.path()), "<tmp>");
    let text = text.replace(&path_string(repo), "<repo>");
    #[cfg(windows)]
    {
        normalize_windows_golden_text(&text)
    }
    #[cfg(not(windows))]
    {
        text
    }
}

#[test]
fn windows_golden_normalizer_maps_paths_and_not_found() {
    let missing = std::io::Error::from_raw_os_error(2);
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    let live = format!(
        "testlab: cannot read report <tmp>\\does-not-exist.json: {}\n",
        missing
    );
    assert_eq!(
        normalize_windows_golden_text(&live),
        "testlab: cannot read report <tmp>/does-not-exist.json: No such file or directory (os error 2)\n"
    );

    let windows = "testlab: cannot read report <tmp>\\does-not-exist.json: The system cannot find the file specified. (os error 2)\n\
                   testlab: report <repo>\\tests\\conformance\\missing.json\n";
    assert_eq!(
        normalize_windows_golden_text(windows),
        "testlab: cannot read report <tmp>/does-not-exist.json: No such file or directory (os error 2)\n\
         testlab: report <repo>/tests/conformance/missing.json\n"
    );
}

#[derive(Debug, Serialize, Deserialize)]
struct Expected {
    name: String,
    code: i32,
    #[serde(with = "text_lines")]
    stdout: String,
    #[serde(with = "text_lines")]
    stderr: String,
}

mod text_lines {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    pub fn serialize<S: Serializer>(text: &str, serializer: S) -> Result<S::Ok, S::Error> {
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        lines.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
        use serde::de::Error;
        match Value::deserialize(deserializer)? {
            Value::String(text) => Ok(text),
            Value::Array(items) => {
                let mut text = String::new();
                for item in items {
                    text.push_str(
                        item.as_str()
                            .ok_or_else(|| D::Error::custom("golden text lines must be strings"))?,
                    );
                }
                Ok(text)
            }
            _ => Err(D::Error::custom(
                "golden text must be a string or an array of lines",
            )),
        }
    }
}

fn case_family(case: &Case) -> &'static str {
    match case {
        Case::Combine { .. } => "combine",
        Case::Repeated { .. } => "repeated",
        Case::Cli { args, .. } => match args.first().map(String::as_str) {
            Some("compare") => "compare",
            Some("rejudge") => "rejudge",
            other => panic!("unexpected golden CLI subcommand: {:?}", other),
        },
    }
}

fn load_golden(dir: &Path) -> HashMap<String, Expected> {
    let mut loaded = HashMap::new();
    for file in GOLDEN_FILES {
        let path = dir.join(file);
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("cannot read golden {}: {}", path.display(), err));
        let cases: Vec<Expected> = serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("invalid golden {}: {}", path.display(), err));
        for case in cases {
            assert!(
                loaded.insert(case.name.clone(), case).is_none(),
                "duplicate golden case name in {}",
                path.display()
            );
        }
    }
    loaded
}

fn first_diff(left: &str, right: &str) -> String {
    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    let mut index = 0usize;
    while index < left_chars.len()
        && index < right_chars.len()
        && left_chars[index] == right_chars[index]
    {
        index += 1;
    }
    let left_slice: String = left_chars[index.saturating_sub(40)..]
        .iter()
        .take(120)
        .collect();
    let right_slice: String = right_chars[index.saturating_sub(40)..]
        .iter()
        .take(120)
        .collect();
    format!(
        "at char {}: expected {:?} actual {:?}",
        index, left_slice, right_slice
    )
}

fn compare_expected(name: &str, actual: &CmdResult, expected: &Expected) -> bool {
    if actual.code == expected.code
        && actual.stdout == expected.stdout
        && actual.stderr == expected.stderr
    {
        return true;
    }
    println!("golden DIFF {}", name);
    if actual.code != expected.code {
        println!(
            "  exit code expected={} actual={}",
            expected.code, actual.code
        );
    }
    if actual.stdout != expected.stdout {
        println!("  stdout {}", first_diff(&expected.stdout, &actual.stdout));
    }
    if actual.stderr != expected.stderr {
        println!("  stderr {}", first_diff(&expected.stderr, &actual.stderr));
    }
    false
}

#[test]
fn golden_cases() {
    let repo = repo_root();
    let temp = TempDir::new("golden");
    let mut cases = Vec::new();
    build_cases(&mut cases, &temp, &repo);
    let update = env::var("UPDATE_GOLDEN").ok().as_deref() == Some("1");
    let dir = golden_dir();
    if update {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("golden dir");
    let total = cases.len();
    let expected_by_name = if update {
        HashMap::new()
    } else {
        load_golden(&dir)
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut grouped: BTreeMap<&'static str, Vec<Expected>> = BTreeMap::new();
    let mut diffs = 0usize;
    let mut by_kind: HashMap<&str, usize> = HashMap::new();
    for case in &cases {
        let family = case_family(case);
        let (kind, name, actual) = match case {
            Case::Cli { name, args } => {
                *by_kind.entry("cli").or_insert(0) += 1;
                let result = run_cli(args);
                ("cli", name, result)
            }
            Case::Combine {
                name,
                reports,
                scenarios,
            } => {
                *by_kind.entry("combine").or_insert(0) += 1;
                let mut rs_args = vec!["combine".to_string()];
                rs_args.extend(reports.iter().cloned());
                rs_args.push("--scenarios".to_string());
                rs_args.push(scenarios.clone());
                let result = run_cli(&rs_args);
                ("combine", name, result)
            }
            Case::Repeated {
                name,
                reports,
                baseline,
                known_dir,
                scenarios,
                state_diffs,
                thermal,
                spread,
                injected,
                single_run,
            } => {
                *by_kind.entry("repeated").or_insert(0) += 1;
                let loaded_reports: Vec<Report> = reports
                    .iter()
                    .map(|path| Report::load(Path::new(path)).expect("report"))
                    .collect();
                let loaded_scenarios = load_scenarios(Path::new(scenarios)).expect("scenarios");
                let combined =
                    combine_reports(&loaded_reports, &loaded_scenarios).expect("combine");
                let (code, stdout, stderr) = if *spread {
                    let lines = spread_lines_for(&combined, &loaded_scenarios);
                    let text: String = lines.iter().map(|line| format!("{}\n", line)).collect();
                    (0, text, String::new())
                } else {
                    let known = load_known(Path::new(known_dir), "qualcommstock").expect("known");
                    let baseline_report = baseline
                        .as_ref()
                        .map(|path| Report::load(Path::new(path)).expect("baseline"));
                    let options = JudgeOptions {
                        state_diffs: state_diffs.clone(),
                        thermal_throttled: *thermal,
                        injected: injected.clone(),
                        single_run: *single_run,
                    };
                    let mut warnings = WarningSink::new();
                    let verdicts = judge_repeated_reports(
                        &loaded_reports,
                        &combined,
                        &loaded_scenarios,
                        &known,
                        baseline_report.as_ref(),
                        &options,
                        &mut warnings,
                    );
                    let mut stderr = String::new();
                    for warning in warnings.immediate() {
                        stderr.push_str(&format!("testlab: warning: {}\n", warning));
                    }
                    for warning in warnings.deferred() {
                        stderr.push_str(&format!("{}\n", warning));
                    }
                    (exit_code(&verdicts), format_text(&verdicts), stderr)
                };
                (
                    "repeated",
                    name,
                    CmdResult {
                        code,
                        stdout,
                        stderr,
                    },
                )
            }
        };
        let normalized = CmdResult {
            code: actual.code,
            stdout: normalize(&actual.stdout, &repo, &temp),
            stderr: normalize(&actual.stderr, &repo, &temp),
        };
        let expected = Expected {
            name: name.clone(),
            code: normalized.code,
            stdout: normalized.stdout,
            stderr: normalized.stderr,
        };
        if update {
            grouped.entry(family).or_default().push(expected);
            continue;
        }
        let Some(loaded) = expected_by_name.get(name) else {
            println!("golden DIFF {}: no expected case", name);
            diffs += 1;
            continue;
        };
        seen.insert(name.clone());
        if loaded.name != expected.name {
            println!(
                "golden DIFF {}: name expected {:?} actual {:?}",
                name, loaded.name, expected.name
            );
            diffs += 1;
            continue;
        }
        let actual_result = CmdResult {
            code: expected.code,
            stdout: expected.stdout,
            stderr: expected.stderr,
        };
        if !compare_expected(name, &actual_result, loaded) {
            diffs += 1;
        }
        let _ = kind;
    }
    if update {
        for (family, entries) in &grouped {
            let text = serde_json::to_string_pretty(entries).expect("serialize golden");
            write_text(
                &dir.join(format!("{}.json", family)),
                &format!("{}\n", text),
            );
        }
        println!("golden: {} cases written to {} files", total, grouped.len());
    } else {
        if expected_by_name.len() != total || seen.len() != expected_by_name.len() {
            println!(
                "golden DIFF: {} expected cases loaded, {} generated, {} matched",
                expected_by_name.len(),
                total,
                seen.len()
            );
            diffs += 1;
        }
        println!("golden: {} cases, {} diffs", total, diffs);
        println!("golden kinds: {:?}", by_kind);
        assert_eq!(diffs, 0, "golden output mismatches");
    }
}
