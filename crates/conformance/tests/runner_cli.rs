// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

mod common;

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use common::{
    TempDir, base_report, path_string, repo_root, row, row_mut, run_cli, write_json, write_text,
};
use conformance::write_state_sidecar;
use serde_json::{Value, json};

#[test]
fn report_info_metadata_and_injected() {
    let repo = repo_root();
    let temp = TempDir::new("report-info");
    let report = base_report(&repo);
    let path = temp.path().join("report.json");
    write_json(&path, report.value());
    let proc = run_cli(&["report-info".into(), path_string(&path)]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let info: Value = serde_json::from_str(&proc.stdout).expect("json");
    assert_eq!(info["device_key"], "qualcommstock");
    assert_eq!(info["platform"], "android");
    assert_eq!(info["is_desktop"], false);
    assert_eq!(info["simulated"], false);
    assert_eq!(info["force_flags"], false);
    assert_eq!(info["legacy"], false);
    assert_eq!(info["injected"], "");
    assert_eq!(info["model"], "Moorechip Retroid Pocket 6");
    assert_eq!(info["ram_total_mb"], 11265);
    assert_eq!(
        info["results"].as_array().expect("results").len(),
        common::scenario_count(&repo)
    );

    write_state_sidecar(&path, &json!({"injected": " Slow "})).expect("sidecar");
    let injected = run_cli(&["report-info".into(), path_string(&path)]);
    assert_eq!(injected.code, 0, "{}", injected.stderr);
    let injected_info: Value = serde_json::from_str(&injected.stdout).expect("json");
    assert_eq!(injected_info["injected"], "slow");

    let mut legacy = base_report(&repo);
    for row in legacy.value_mut()["results"].as_array_mut().expect("rows") {
        row.as_object_mut().expect("row").remove("metrics");
    }
    let legacy_path = temp.path().join("legacy.json");
    write_json(&legacy_path, legacy.value());
    let legacy_proc = run_cli(&["report-info".into(), path_string(&legacy_path)]);
    assert_eq!(legacy_proc.code, 0, "{}", legacy_proc.stderr);
    let legacy_info: Value = serde_json::from_str(&legacy_proc.stdout).expect("json");
    assert_eq!(legacy_info["legacy"], true);
}

#[test]
fn batch_metadata_keeps_input_order_and_sidecars_across_invalid_reports() {
    let dir = TempDir::new("batch-info");
    let first = dir.path().join("first.json");
    let last = dir.path().join("last.json");
    let report = base_report(&repo_root());
    write_json(&first, report.value());
    write_json(&last, report.value());
    write_state_sidecar(&last, &json!({"performance_mode": 2})).unwrap();
    let result = run_cli(&[
        "report-info".into(),
        "--batch".into(),
        path_string(&first),
        path_string(&dir.path().join("missing.json")),
        path_string(&last),
    ]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    let rows: Vec<Value> = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["device_key"], "qualcommstock");
    assert!(rows[0]["state"].is_null());
    assert!(rows[1]["error"].is_string());
    assert_eq!(rows[2]["state"]["performance_mode"], 2);
}

#[test]
fn report_info_for_desktop_report_shows_platform_and_device_key() {
    let repo = repo_root();
    let temp = TempDir::new("report-info-desktop");
    let mut value = base_report(&repo).value().clone();
    value["platform"] = json!("desktop");
    value["vulkan_impl"] = json!("software:llvmpipe");
    value["device"]["gpu_renderer"] = json!("llvmpipe (LLVM 20.1.2, 256 bits)");
    value["device"]["driver_name"] = json!("llvmpipe");
    value["device"]["selected_backend"] = json!("GenericFallback");
    let path = temp.path().join("desktop.json");
    write_json(&path, &value);
    let proc = run_cli(&["report-info".into(), path_string(&path)]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let info: Value = serde_json::from_str(&proc.stdout).expect("json");
    assert_eq!(info["platform"], "desktop");
    assert_eq!(info["is_desktop"], true);
    assert_eq!(info["device_key"], "llvmpipe");
}

#[test]
fn scenario_list_preserves_toml_order_and_sources() {
    let repo = repo_root();
    let count = common::load_scenarios_default(&repo).len(); // (every entry, `new` ones included)
    let proc = run_cli(&["scenario-list".into()]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let data: Value = serde_json::from_str(&proc.stdout).expect("json");
    let ids: Vec<&str> = data["ids"]
        .as_array()
        .expect("ids")
        .iter()
        .map(|item| item.as_str().expect("id"))
        .collect();
    assert_eq!(ids[0], "hal.probe");
    assert_eq!(ids[5], "tex.bcn_copy");
    assert_eq!(ids[9], "fg.chain_smoke");
    assert_eq!(ids[10], "gfx.clear.readback");
    assert_eq!(ids.len(), count);
    assert!(
        data["sources"]["perf.soak"]
            .as_str()
            .expect("source")
            .starts_with("engine/gfx/vk_android/vka_conformance.c:")
    );
    let scenarios = common::load_scenarios_default(&repo);
    let env = data["env"].as_object().expect("env");
    let env_scenarios: Vec<_> = scenarios
        .iter()
        .filter(|(_, scenario)| !scenario.env.is_empty())
        .collect();
    assert_eq!(env.len(), env_scenarios.len());
    for (id, scenario) in env_scenarios {
        let listed = env[id].as_object().expect("scenario env");
        assert_eq!(listed.len(), scenario.env.len());
        for (key, value) in &scenario.env {
            assert_eq!(
                listed.get(key).and_then(Value::as_str),
                Some(value.as_str())
            );
        }
    }
}

#[test]
fn invalid_scenario_env_is_rejected_with_clear_errors() {
    let temp = TempDir::new("scenario-env-errors");
    let cases = [
        (
            "env = { FOO = \"1\" }",
            "env key \"FOO\" must be a DM_* upper-case switch name",
        ),
        (
            "env = { DM_bad = \"1\" }",
            "env key \"DM_bad\" must be a DM_* upper-case switch name",
        ),
        (
            "env = { DM_X-Y = \"1\" }",
            "env key \"DM_X-Y\" must be a DM_* upper-case switch name",
        ),
        (
            "env = { DM_VK_PSO_ASYNC = \"\" }",
            "env \"DM_VK_PSO_ASYNC\" must be non-empty printable ASCII without whitespace (at most 128 bytes)",
        ),
        (
            "env = { DM_VK_PSO_ASYNC = \"2 0\" }",
            "env \"DM_VK_PSO_ASYNC\" must be non-empty printable ASCII without whitespace (at most 128 bytes)",
        ),
        (
            "env = { DM_VK_PSO_ASYNC = \"2\\t0\" }",
            "env \"DM_VK_PSO_ASYNC\" must be non-empty printable ASCII without whitespace (at most 128 bytes)",
        ),
        (
            "env = { DM_VK_PSO_ASYNC = \"é\" }",
            "env \"DM_VK_PSO_ASYNC\" must be non-empty printable ASCII without whitespace (at most 128 bytes)",
        ),
        (
            "env = { DM_VK_PSO_ASYNC = 2 }",
            "env \"DM_VK_PSO_ASYNC\" must be a string",
        ),
        ("env = \"DM_VK_PSO_ASYNC=2\"", "env must be a table"),
    ];
    let too_long = format!("env = {{ DM_VK_PSO_ASYNC = \"{}\" }}", "x".repeat(129));
    let mut all: Vec<(String, &str)> = cases
        .into_iter()
        .map(|(env, want)| (env.to_string(), want))
        .collect();
    all.push((
        too_long,
        "env \"DM_VK_PSO_ASYNC\" must be non-empty printable ASCII without whitespace (at most 128 bytes)",
    ));
    for (index, (env_line, want)) in all.iter().enumerate() {
        let path = temp.path().join(format!("scenarios-{index}.toml"));
        write_text(
            &path,
            &format!(
                "schema = \"peanuts-testlab-scenarios/1\"\n\n\
                 [scenario.\"test.env\"]\nversion = 1\n\
                 source = \"engine/gfx/vk_android/vka_conformance.c:run_pipe_bake_once\"\n\
                 {env_line}\n"
            ),
        );
        let proc = run_cli(&[
            "scenario-list".into(),
            "--scenarios".into(),
            path_string(&path),
        ]);
        assert_eq!(proc.code, 2, "{env_line}: {}", proc.stderr);
        assert!(proc.stderr.contains(want), "{env_line}: {}", proc.stderr);
    }
}

#[test]
fn validate_reports_counts_and_warnings() {
    let repo = repo_root();
    let temp = TempDir::new("validate");
    let proc = run_cli(&["validate".into()]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let data: Value = serde_json::from_str(&proc.stdout).expect("json");
    assert_eq!(
        data["scenarios"],
        common::load_scenarios_default(&repo).len()
    );
    assert_eq!(data["known_files"], 1);
    let any_known =
        conformance::parse_known_file(&common::known_dir(&repo).join("any.tsv")).expect("any.tsv");
    assert_eq!(data["known_rows"], any_known.len());

    let known = temp.path().join("known");
    fs::create_dir_all(&known).expect("known dir");
    write_text(
        &known.join("any.tsv"),
        "scenario_id\tversion\texpect\tissue\tnote\nfuture.scenario\t1\tFAIL\t-\t\n",
    );
    let warned = run_cli(&["validate".into(), "--known-dir".into(), path_string(&known)]);
    assert_eq!(warned.code, 0, "{}", warned.stderr);
    assert!(warned.stderr.contains("testlab: warning:"));
    assert!(warned.stderr.contains("no scenarios.toml entry"));
    let warned_data: Value = serde_json::from_str(&warned.stdout).expect("json");
    assert_eq!(warned_data["known_rows"], 1);

    let missing = run_cli(&[
        "validate".into(),
        "--known-dir".into(),
        path_string(&temp.path().join("missing")),
    ]);
    assert_eq!(missing.code, 2);
    assert!(missing.stderr.contains("known path is not a directory"));
}

#[test]
fn judge_run_single_repeated_and_injected() {
    let repo = repo_root();
    let temp = TempDir::new("judge-run");
    let baseline = base_report(&repo);
    let baseline_path = temp.path().join("baseline.json");
    write_json(&baseline_path, baseline.value());

    let mut single = base_report(&repo);
    row_mut(&mut single, "perf.soak")["metrics"]["fps_avg"] = json!(100.176);
    let single_path = temp.path().join("single.json");
    write_json(&single_path, single.value());
    let proc = run_cli(&[
        "judge-run".into(),
        path_string(&single_path),
        "--baseline".into(),
        path_string(&baseline_path),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let data: Value = serde_json::from_str(&proc.stdout).expect("json");
    assert_eq!(data["exit_code"], 2);
    let soak = data["verdicts"]
        .as_array()
        .expect("verdicts")
        .iter()
        .find(|row| row["id"] == "perf.soak")
        .expect("soak");
    assert_eq!(soak["verdict"], "REGRESSION?");
    assert!(
        soak["reason"]
            .as_str()
            .expect("reason")
            .contains("single run: rerun with --repeat 3 to confirm")
    );
    assert_eq!(data["spread_lines"].as_array().expect("spread").len(), 0);

    let mut reports = Vec::new();
    let base_fps = row(&baseline, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("base fps");
    for fps in [base_fps, base_fps - 5.0, base_fps + 5.0] {
        let mut report = base_report(&repo);
        row_mut(&mut report, "perf.soak")["metrics"]["fps_avg"] = json!(fps);
        let path = temp.path().join(format!("run-{}.json", reports.len()));
        write_json(&path, report.value());
        reports.push(path);
    }
    let combined_path = temp.path().join("combined.json");
    let combine = run_cli(&[
        "combine".into(),
        path_string(&reports[0]),
        path_string(&reports[1]),
        path_string(&reports[2]),
        "--output".into(),
        path_string(&combined_path),
    ]);
    assert_eq!(combine.code, 0, "{}", combine.stderr);
    write_state_sidecar(
        &combined_path,
        &json!({"performance_mode": 0, "charging": false, "injected": "slow"}),
    )
    .expect("sidecar");
    write_state_sidecar(
        &baseline_path,
        &json!({"performance_mode": 2, "charging": false}),
    )
    .expect("baseline sidecar");
    let repeated = run_cli(&[
        "judge-run".into(),
        path_string(&reports[0]),
        path_string(&reports[1]),
        path_string(&reports[2]),
        "--combined".into(),
        path_string(&combined_path),
        "--baseline".into(),
        path_string(&baseline_path),
    ]);
    assert_eq!(repeated.code, 0, "{}", repeated.stderr);
    let repeated_data: Value = serde_json::from_str(&repeated.stdout).expect("json");
    assert_eq!(repeated_data["exit_code"], 0);
    let repeated_soak = repeated_data["verdicts"]
        .as_array()
        .expect("verdicts")
        .iter()
        .find(|row| row["id"] == "perf.soak")
        .expect("soak");
    assert_eq!(repeated_soak["verdict"], "PASS");
    assert!(
        repeated_soak["reason"]
            .as_str()
            .expect("reason")
            .contains("3/3 PASS")
    );
    assert_eq!(repeated_soak["injected"], "slow");
    assert_eq!(
        repeated_data["spread_lines"]
            .as_array()
            .expect("spread")
            .len(),
        2
    );
    assert!(repeated_data["sources"]["perf.soak"].is_string());
    assert!(
        repeated_data["state_warn"]
            .as_str()
            .expect("state warn")
            .contains("performance_mode baseline=2 current=0")
    );
    let mut thermal_baseline = base_report(&repo);
    row_mut(&mut thermal_baseline, "perf.soak")["metrics"]["fps_avg"] = json!(1000.0);
    let thermal_baseline_path = temp.path().join("thermal-baseline.json");
    write_json(&thermal_baseline_path, thermal_baseline.value());
    let thermal = run_cli(&[
        "judge-run".into(),
        path_string(&reports[0]),
        path_string(&reports[1]),
        path_string(&reports[2]),
        "--combined".into(),
        path_string(&combined_path),
        "--baseline".into(),
        path_string(&thermal_baseline_path),
        "--pre-state".into(),
        r#"{"thermal_status": 1}"#.into(),
    ]);
    assert_eq!(thermal.code, 0, "{}", thermal.stderr);
    let thermal_data: Value = serde_json::from_str(&thermal.stdout).expect("json");
    let thermal_soak = thermal_data["verdicts"]
        .as_array()
        .expect("verdicts")
        .iter()
        .find(|row| row["id"] == "perf.soak")
        .expect("soak");
    assert!(
        thermal_soak["reason"]
            .as_str()
            .expect("reason")
            .contains("device was thermally throttled")
    );
    assert_eq!(thermal_soak["verdict"], "REGRESSION?");
}

#[test]
fn compare_and_judge_run_reject_the_same_baselines() {
    let dir = TempDir::new("baseline-check");
    let report = repo_root().join("tests/conformance/baselines/malistock.json");
    let simulated = report.with_file_name("malistock-sim.json");
    let injected = dir.path().join("injected.json");
    fs::copy(&report, &injected).unwrap();
    write_state_sidecar(&injected, &json!({"injected": "slow"})).unwrap();
    for (baseline, reason) in [
        (simulated, "device_key mismatch"),
        (injected, "injected reports cannot"),
    ] {
        for command in ["compare", "judge-run"] {
            let proc = run_cli(&[
                command.into(),
                path_string(&report),
                "--baseline".into(),
                path_string(&baseline),
            ]);
            assert_eq!(proc.code, 2, "{}", proc.stderr);
            assert!(proc.stderr.contains(reason), "{}", proc.stderr);
        }
    }
}

#[test]
fn rejects_mixed_repeats_before_combining_or_judging() {
    let path = repo_root().join("tests/conformance/baselines/malistock.json");
    let sim = path.with_file_name("malistock-sim.json");
    for command in ["combine", "judge-run"] {
        let mut args = vec![command.into(), path_string(&path), path_string(&sim)];
        if command == "judge-run" {
            args.extend([
                "--combined".into(),
                path_string(&path),
                "--baseline".into(),
                path_string(&path),
            ]);
        }
        let proc = run_cli(&args);
        assert_eq!(proc.code, 2, "{}", proc.stderr);
        assert!(proc.stderr.contains("runs disagreed on device_key"));
    }
}

fn host_run(report: &Value, temp: &TempDir, name: &str, known_dir: &std::path::Path) -> Value {
    let report_path = temp.path().join(name);
    write_json(&report_path, report);
    let payload = json!({
        "desktop": {
            "report": path_string(&report_path),
            "code": 0,
            "tail": "",
            "known_dir": path_string(known_dir),
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_conformance-judge"))
        .arg("host-run")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn host-run");
    child
        .stdin
        .take()
        .expect("host-run stdin")
        .write_all(payload.to_string().as_bytes())
        .expect("write host-run payload");
    let output = child.wait_with_output().expect("host-run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("host-run json")
}

fn desktop_report_with_pipe_row(
    repo: &std::path::Path,
    status: &str,
    env: Option<Value>,
    metrics: Value,
) -> Value {
    let fixture = repo.join("tests/testlab/fixtures/validate_report/desktop.json");
    let mut report: Value =
        serde_json::from_str(&fs::read_to_string(fixture).expect("desktop fixture"))
            .expect("desktop fixture json");
    let mut row = json!({
        "id": "pipe.bake_once",
        "version": 1,
        "category": "pipelines",
        "status": status,
        "path": "shadow",
        "simulated": false,
        "detail": "synthetic fixture",
        "metrics": metrics,
    });
    if let Some(env) = env {
        row["env"] = env;
    }
    report["results"].as_array_mut().expect("results").push(row);
    report
}

fn pipe_env(repo: &std::path::Path) -> Value {
    let scenario = common::load_scenarios_default(repo)
        .get("pipe.bake_once")
        .expect("pipe.bake_once")
        .clone();
    let map: serde_json::Map<_, _> = scenario
        .env
        .iter()
        .map(|(key, value)| (key.clone(), json!(value)))
        .collect();
    Value::Object(map)
}

#[test]
fn host_run_maps_known_fixed_and_env_mismatch_rows_from_the_desktop_fixture() {
    let repo = repo_root();
    let temp = TempDir::new("host-run-pipe");
    let env = pipe_env(&repo);
    let known = temp.path().join("known");
    fs::create_dir_all(&known).expect("known dir");
    write_text(
        &known.join("any.tsv"),
        "scenario_id\tversion\texpect\tissue\tnote\n\
         pipe.bake_once\t1\tFAIL\t-\tsynthetic known entry\n",
    );

    let failing = desktop_report_with_pipe_row(
        &repo,
        "FAIL",
        Some(env.clone()),
        json!({"bad_count": 1, "cold_miss": 1}),
    );
    let out = host_run(&failing, &temp, "fail.json", &known);
    assert!(
        out["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .any(|line| line
                .as_str()
                .is_some_and(|text| text.starts_with("KNOWN  pipe.bake_once  FAIL"))),
        "{out}"
    );
    assert_eq!(out["failed"], json!([]));

    let passing = desktop_report_with_pipe_row(
        &repo,
        "PASS",
        Some(env.clone()),
        json!({"bad_count": 0, "cold_miss": 1}),
    );
    let out = host_run(&passing, &temp, "pass.json", &known);
    assert!(
        out["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .any(|line| line
                .as_str()
                .is_some_and(|text| text.starts_with("FIXED  pipe.bake_once"))),
        "{out}"
    );

    let no_env =
        desktop_report_with_pipe_row(&repo, "PASS", None, json!({"bad_count": 0, "cold_miss": 1}));
    let out = host_run(&no_env, &temp, "no-env.json", &known);
    assert!(
        out["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .any(|line| line.as_str().is_some_and(|text| {
                text.starts_with("NEW-FAIL  pipe.bake_once") && text.contains("env mismatch")
            })),
        "{out}"
    );
    assert_eq!(out["failed"], json!(["pipe.bake_once"]));

    let budget_failed = desktop_report_with_pipe_row(
        &repo,
        "PASS",
        Some(env),
        json!({"bad_count": 0, "cold_miss": 0}),
    );
    let out = host_run(&budget_failed, &temp, "budget.json", &known);
    assert!(
        out["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .any(|line| line.as_str().is_some_and(|text| {
                text.starts_with("NEW-FAIL  pipe.bake_once") && text.contains("cold_miss=0 != eq 1")
            })),
        "{out}"
    );
    assert_eq!(out["failed"], json!(["pipe.bake_once"]));
}
