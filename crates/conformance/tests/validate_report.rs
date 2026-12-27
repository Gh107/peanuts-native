mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use common::{
    TempDir, baselines_dir, conformance_dir, load_scenarios_default, path_string, repo_root,
    run_cli, run_cli_in, scenarios_path, write_json, write_text,
};
use conformance::report::REPORT_SCHEMA;
use conformance::validate_report::{MAX_FIELD_CHARS, MAX_REPORT_BYTES, MD_COLUMNS, TSV_COLUMNS};
use conformance::write_state_sidecar;
use serde_json::{Value, json};

/// A whole report: the baseline's rows, and one for each scenario that is newer than it.
fn powervr_value(repo: &Path) -> Value {
    let mut value = common::baseline_value(repo, "powervr");
    let rows = value["results"].as_array_mut().expect("results");
    for (id, scenario) in load_scenarios_default(repo).iter() {
        if scenario.new && !rows.iter().any(|row| row["id"].as_str() == Some(id)) {
            let kept = |rule: &conformance::scenarios::Rule| {
                let limit = ["eq", "max", "min"]
                    .iter()
                    .find_map(|k| rule.get(k).cloned());
                (rule.metric().to_string(), limit.expect("a limit"))
            };
            let metrics: serde_json::Map<_, _> = scenario.budgets.iter().map(kept).collect();
            let mut row = json!({
                "id": id, "version": scenario.version, "category": "textures", "status": "PASS",
                "path": "aliased", "simulated": false, "ms": 1.0, "detail": "", "metrics": metrics,
            });
            if !scenario.env.is_empty() {
                let env: serde_json::Map<_, _> = scenario
                    .env
                    .iter()
                    .map(|(key, value)| (key.clone(), json!(value)))
                    .collect();
                row["env"] = Value::Object(env);
            }
            rows.push(row);
        }
    }
    value
}

fn write_value(temp: &TempDir, name: &str, value: &Value) -> PathBuf {
    let path = temp.path().join(name);
    write_json(&path, value);
    path
}

fn run_validate(path: &Path, extra: &[&str]) -> common::CmdResult {
    let mut args = vec!["validate-report".to_string(), path_string(path)];
    args.extend(extra.iter().map(|item| item.to_string()));
    run_cli(&args)
}

fn make_uncertified(report: &mut Value) {
    report["device"]["model"] = json!("Uncertified Validation Model");
}

fn result_row_mut<'a>(report: &'a mut Value, sid: &str) -> &'a mut Value {
    report["results"]
        .as_array_mut()
        .expect("results array")
        .iter_mut()
        .find(|row| row["id"].as_str() == Some(sid))
        .expect("scenario row")
}

fn counts(output: &str) -> HashMap<String, usize> {
    let line = output
        .lines()
        .find(|line| line.starts_with("counts: "))
        .expect("counts line");
    line.trim_start_matches("counts: ")
        .split_whitespace()
        .filter_map(|token| token.split_once('='))
        .filter_map(|(name, value)| {
            value
                .parse::<usize>()
                .ok()
                .map(|value| (name.to_string(), value))
        })
        .collect()
}

/// Passing-status rows that the repository's known/any.tsv turns into FIXED rather than PASS.
fn known_passing_rows(repo: &Path, value: &Value) -> usize {
    let known =
        conformance::parse_known_file(&common::known_dir(repo).join("any.tsv")).expect("any.tsv");
    value["results"]
        .as_array()
        .expect("results")
        .iter()
        .filter(|row| {
            let id = row["id"].as_str().unwrap_or("");
            let version = row.get("version").and_then(Value::as_i64).unwrap_or(1);
            let passes = row["status"]
                .as_str()
                .is_some_and(|status| conformance::PASS_STATUSES.contains(&status));
            passes
                && known
                    .iter()
                    .any(|entry| entry.scenario_id == id && entry.version == version)
        })
        .count()
}

/// A fully passing synthetic report shows no non-pass rows except the known rows now reported FIXED.
fn assert_only_known_fixed(stdout: &str, repo: &Path, value: &Value) {
    if known_passing_rows(repo, value) == 0 {
        assert!(stdout.contains("non-pass: none"), "{stdout}");
        return;
    }
    assert!(stdout.contains("non-pass: FIXED "), "{stdout}");
    for verdict in ["NEW-FAIL", "NEW-SKIP", "REGRESSION", "KNOWN"] {
        assert!(
            !stdout.contains(&format!("non-pass: {verdict}")),
            "{stdout}"
        );
    }
}

#[test]
fn committed_powervr_baseline_prints_the_verdict_block() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let path = common::baseline_path(&repo, "powervr");
    let value = common::baseline_value(&repo, "powervr");
    let results = value["results"].as_array().expect("results");
    let expected_pass = results
        .iter()
        .filter(|row| {
            row["status"]
                .as_str()
                .is_some_and(|status| conformance::PASS_STATUSES.contains(&status))
        })
        .count();
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(!proc.stderr.contains("panicked"), "{}", proc.stderr);
    let device = &value["device"];
    assert!(proc.stdout.contains("report: "));
    assert!(proc.stdout.contains(&format!(
        "device: model={} | soc={} | gpu={} | backend={} | driver={} | ram={} MB | memory=headless",
        device["model"].as_str().unwrap(),
        device["soc"].as_str().unwrap(),
        device["gpu_renderer"].as_str().unwrap(),
        device["selected_backend"].as_str().unwrap(),
        device["driver_name"].as_str().unwrap(),
        device["ram_total_mb"],
    )));
    assert!(proc.stdout.contains(&format!(
        "build: app={} | commit={}",
        value["app_version"].as_str().unwrap(),
        value["commit"].as_str().unwrap()
    )));
    assert!(proc.stdout.contains(&format!(
        "suite: {}/{} scenarios (match registry)",
        results.len(),
        results.len()
    )));
    // what the baseline does not have yet is new
    let has = |id: &str| results.iter().any(|row| row["id"].as_str() == Some(id));
    let new: Vec<&str> = scenarios
        .iter()
        .map(|(id, _)| id)
        .filter(|id| !has(id))
        .collect();
    assert!(new.iter().all(|id| scenarios.get(id).unwrap().new));
    let not_asked = format!("not asked, new: {}\n", new.join(", "));
    assert!(proc.stdout.contains(&not_asked), "{}", proc.stdout);
    assert!(
        proc.stdout
            .contains("baseline: powervr.json (certified model Google Pixel 10)")
    );
    assert_eq!(counts(&proc.stdout).get("PASS"), Some(&expected_pass));
    assert_only_known_fixed(&proc.stdout, &repo, &value);
    assert!(proc.stdout.contains("labels: device, headless"));
    assert!(proc.stdout.starts_with("```text\n"), "{}", proc.stdout);
    assert!(proc.stdout.trim_end().ends_with("```"), "{}", proc.stdout);
    assert!(proc.stdout.contains("overall: OK\n```"), "{}", proc.stdout);

    let mut paths: Vec<PathBuf> = fs::read_dir(baselines_dir(&repo))
        .expect("baselines dir")
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| {
            path.extension().and_then(|ext| ext.to_str()) == Some("json")
                && !path.to_string_lossy().ends_with(".state.json")
        })
        .collect();
    paths.sort();
    let mut args = vec!["validate-report".to_string()];
    args.extend(paths.iter().map(|path| path_string(path)));
    let all = run_cli(&args);
    assert_eq!(all.code, 0, "{}", all.stderr);
    assert!(!all.stdout.contains("overall: INVALID"), "{}", all.stdout);
    assert_eq!(
        all.stdout.matches("report: ").count(),
        paths.len(),
        "{}",
        all.stdout
    );
    for line in all.stdout.lines() {
        if line.starts_with("overall: ") {
            assert!(line == "overall: OK" || line.starts_with("overall: ATTENTION ("));
        }
    }
}

#[test]
fn unknown_and_stale_scenarios_are_flagged_without_a_baseline() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let temp = TempDir::new("validate-stale");

    let mut value = powervr_value(&repo);
    make_uncertified(&mut value);
    let first_id = value["results"][0]["id"].as_str().unwrap().to_string();
    let registry_version = scenarios.get(&first_id).expect("scenario").version;
    result_row_mut(&mut value, &first_id)["version"] = json!(registry_version + 1);
    let mut extra = value["results"][0].clone();
    extra["id"] = json!("zz.unknown");
    value["results"].as_array_mut().unwrap().push(extra);
    let rows = value["results"].as_array().unwrap().len();
    let path = write_value(&temp, "stale.json", &value);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("baseline: none (no baseline for this device class)")
    );
    assert!(proc.stdout.contains(&format!(
        "suite: {rows}/{} scenarios | unknown=zz.unknown | stale-version={first_id}:{}!={}",
        scenarios.len(),
        registry_version + 1,
        registry_version
    )));
    assert_eq!(
        counts(&proc.stdout).get("PASS"),
        Some(&(rows - known_passing_rows(&repo, &value)))
    );
    assert_only_known_fixed(&proc.stdout, &repo, &value);
    assert!(proc.stdout.contains("overall: ATTENTION (stale suite)"));

    let mut missing_new = powervr_value(&repo);
    make_uncertified(&mut missing_new);
    let new_id = scenarios
        .iter()
        .find(|(_, scenario)| scenario.new)
        .map(|(id, _)| id.to_string())
        .expect("a new scenario");
    missing_new["results"]
        .as_array_mut()
        .unwrap()
        .retain(|row| row["id"].as_str() != Some(new_id.as_str()));
    let rows = missing_new["results"].as_array().unwrap().len();
    let path = write_value(&temp, "missing-new.json", &missing_new);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains(&format!(
        "suite: {rows}/{} scenarios | missing={new_id}",
        scenarios.len()
    )));
    assert_eq!(
        counts(&proc.stdout).get("PASS"),
        Some(&(rows - known_passing_rows(&repo, &missing_new)))
    );
    assert!(proc.stdout.contains("overall: ATTENTION (stale suite)"));
}

#[test]
fn budget_failure_is_new_fail_and_exits_one() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut value = powervr_value(&repo);
    make_uncertified(&mut value);
    let sid = "mem.leak_10k";
    let scenario = scenarios.get(sid).expect("mem.leak_10k");
    let metric = scenario
        .budgets
        .iter()
        .find(|rule| rule.metric() == "rss_delta_mb")
        .expect("rss budget");
    let max = metric
        .get("max")
        .and_then(Value::as_f64)
        .expect("numeric max");
    let row_count = value["results"].as_array().unwrap().len();
    result_row_mut(&mut value, sid)["metrics"]["rss_delta_mb"] = json!(max + 1.0);
    let temp = TempDir::new("validate-budget");
    let path = write_value(&temp, "budget.json", &value);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 1, "{}", proc.stderr);
    let verdict_counts = counts(&proc.stdout);
    assert_eq!(
        verdict_counts.get("PASS"),
        Some(&(row_count - 1 - known_passing_rows(&repo, &value)))
    );
    assert_eq!(verdict_counts.get("NEW-FAIL"), Some(&1));
    assert!(
        proc.stdout
            .contains(&format!("non-pass: NEW-FAIL {sid}: rss_delta_mb="))
    );
    assert!(proc.stdout.contains("> max"));
    assert!(
        proc.stdout
            .contains("overall: ATTENTION (new failures: NEW-FAIL=1)")
    );
}

#[test]
fn matched_baseline_regression_exits_one() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let mut value = powervr_value(&repo);
    let scenario = scenarios.get("perf.soak").expect("perf.soak");
    let rule = scenario
        .tracked
        .iter()
        .find(|rule| rule.metric() == "fps_avg")
        .expect("fps_avg tracked rule");
    let regress_pct = rule.regress_pct().expect("regress_pct");
    let row = result_row_mut(&mut value, "perf.soak");
    let fps = row["metrics"]["fps_avg"].as_f64().expect("baseline fps");
    let down = ((fps * (1.0 - (regress_pct + 5.0) / 100.0)) * 1000.0).round() / 1000.0;
    row["metrics"]["fps_avg"] = json!(down);
    let row_count = value["results"].as_array().unwrap().len();
    let temp = TempDir::new("validate-regression");
    let path = write_value(&temp, "regression.json", &value);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 1, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("baseline: powervr.json (certified model Google Pixel 10)")
    );
    let verdict_counts = counts(&proc.stdout);
    assert_eq!(
        verdict_counts.get("PASS"),
        Some(&(row_count - 1 - known_passing_rows(&repo, &value)))
    );
    assert_eq!(verdict_counts.get("REGRESSION"), Some(&1));
    assert!(
        proc.stdout
            .contains("non-pass: REGRESSION perf.soak: fps_avg=")
    );
    assert!(
        proc.stdout
            .contains("overall: ATTENTION (new failures: REGRESSION=1)")
    );

    let mut renamed = powervr_value(&repo);
    renamed["device"]["model"] = json!("Google Pixel 99");
    let path = write_value(&temp, "renamed.json", &renamed);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("baseline: none (no baseline for this device class)")
    );
    assert!(proc.stdout.contains("overall: OK"));
}

#[test]
fn fingerprint_commit_and_headless_checks() {
    let repo = repo_root();
    let temp = TempDir::new("validate-fingerprint");
    let mut headless = powervr_value(&repo);
    make_uncertified(&mut headless);
    let rows = headless["results"].as_array().unwrap().len();
    let path = write_value(&temp, "headless.json", &headless);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains("ram=11544 MB | memory=headless"));
    assert!(proc.stdout.contains("labels: device, headless"));
    assert_eq!(
        counts(&proc.stdout).get("PASS"),
        Some(&(rows - known_passing_rows(&repo, &headless)))
    );
    assert!(proc.stdout.contains("overall: OK\n```"), "{}", proc.stdout);

    let mut missing = powervr_value(&repo);
    make_uncertified(&mut missing);
    let device = missing["device"].as_object_mut().unwrap();
    for key in ["ram_total_mb", "thermal_status_start", "charging"] {
        device.remove(key);
    }
    let path = write_value(&temp, "missing-fp.json", &missing);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains("ram=missing"));
    assert!(proc.stdout.contains(
        "overall: ATTENTION (missing fingerprint: ram_total_mb, thermal_status_start, charging)"
    ));
    assert_eq!(
        counts(&proc.stdout).get("PASS"),
        Some(&(rows - known_passing_rows(&repo, &missing)))
    );

    let mut no_commit = powervr_value(&repo);
    make_uncertified(&mut no_commit);
    no_commit["commit"] = Value::Null;
    no_commit["app_version"] = Value::Null;
    let path = write_value(&temp, "no-commit.json", &no_commit);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("build: app=missing | commit=no commit")
    );
    assert!(proc.stdout.contains("overall: ATTENTION ("));
    assert!(proc.stdout.contains("no commit"));
    assert!(proc.stdout.contains("missing app_version"));
    assert!(!proc.stdout.contains("panicked"));
}

#[test]
fn desktop_tags_simulated_and_injected_labels() {
    let repo = repo_root();
    let temp = TempDir::new("validate-labels");
    let rows = powervr_value(&repo)["results"].as_array().unwrap().len();

    let mut desktop = powervr_value(&repo);
    desktop["platform"] = json!("desktop");
    desktop["vulkan_impl"] = json!("software:llvmpipe");
    desktop["device"]["gpu_renderer"] = json!("llvmpipe (LLVM 20.1.2, 256 bits)");
    desktop["device"]["driver_name"] = json!("llvmpipe");
    desktop["device"]
        .as_object_mut()
        .unwrap()
        .remove("selected_backend");
    desktop["driver_profile"]
        .as_object_mut()
        .unwrap()
        .remove("selected_backend");
    let path = write_value(&temp, "desktop.json", &desktop);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("labels: desktop, vulkan_impl=software:llvmpipe")
    );
    assert!(
        proc.stdout
            .contains("baseline: none (desktop reports are correctness-only)")
    );
    assert_eq!(
        counts(&proc.stdout).get("PASS"),
        Some(&(rows - known_passing_rows(&repo, &desktop)))
    );
    assert!(
        proc.stdout
            .contains("overall: ATTENTION (desktop/software (correctness-only))")
    );

    desktop["vulkan_impl"] = json!("translation:moltenvk");
    let path = write_value(&temp, "moltenvk.json", &desktop);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("labels: desktop, vulkan_impl=translation:moltenvk")
    );
    assert!(!proc.stdout.contains("unrecognized desktop vulkan_impl"));

    desktop["vulkan_impl"] = json!("translation:custom");
    let path = write_value(&temp, "unknown-tag.json", &desktop);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("labels: desktop, vulkan_impl=translation:custom")
    );
    assert!(
        proc.stdout
            .contains("unrecognized desktop vulkan_impl \"translation:custom\"")
    );

    let mut simulated = powervr_value(&repo);
    make_uncertified(&mut simulated);
    simulated["results"][0]["simulated"] = json!(true);
    let path = write_value(&temp, "simulated.json", &simulated);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains("labels: device, headless, simulated"));
    assert!(proc.stdout.contains("overall: ATTENTION (simulated-only)"));

    let injected = powervr_value(&repo);
    let path = write_value(&temp, "injected.json", &injected);
    write_state_sidecar(
        &path,
        &json!({"format": "peanuts-testlab-state/1", "injected": "slow"}),
    )
    .expect("sidecar");
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("labels: device, headless, injected=slow")
    );
    assert!(proc.stdout.contains("overall: ATTENTION (injected=slow)"));
    assert_eq!(
        counts(&proc.stdout).get("PASS"),
        Some(&(rows - known_passing_rows(&repo, &injected)))
    );
    assert_only_known_fixed(&proc.stdout, &repo, &injected);
}

#[test]
fn known_failures_and_legacy_reports_are_handled() {
    let repo = repo_root();
    let temp = TempDir::new("validate-known");
    let known_fixture = conformance_dir(&repo)
        .join("fixtures")
        .join("known-failure");
    let mut value = common::live_baseline_value(&repo, "qualcommstock");
    let row_count = value["results"].as_array().unwrap().len();
    let row = result_row_mut(&mut value, "rg.coalesce");
    row["status"] = json!("FAIL");
    row["detail"] = json!("synthetic failure");
    let path = write_value(&temp, "known-fail.json", &value);
    let proc = run_validate(&path, &["--known-dir", &path_string(&known_fixture)]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let verdict_counts = counts(&proc.stdout);
    assert_eq!(verdict_counts.get("PASS"), Some(&(row_count - 1)));
    assert_eq!(verdict_counts.get("KNOWN"), Some(&1));
    assert!(
        proc.stdout
            .contains("non-pass: KNOWN rg.coalesce: status=FAIL")
    );
    assert!(!proc.stdout.contains("NEW-FAIL rg.coalesce"));
    assert!(!proc.stdout.contains("new failures"));

    let mut legacy = powervr_value(&repo);
    make_uncertified(&mut legacy);
    let legacy_rows = legacy["results"].as_array().unwrap().len();
    for row in legacy["results"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("metrics");
    }
    let path = write_value(&temp, "legacy.json", &legacy);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains("legacy report (no metrics)"));
    assert_eq!(
        counts(&proc.stdout).get("PASS"),
        Some(&(legacy_rows - known_passing_rows(&repo, &legacy)))
    );
    assert_only_known_fixed(&proc.stdout, &repo, &legacy);
}

#[test]
fn invalid_inputs_print_invalid_and_exit_two() {
    let repo = repo_root();
    let temp = TempDir::new("validate-invalid");
    let malformed = temp.path().join("malformed.json");
    write_text(
        &malformed,
        "{\"format\":\"peanuts-conformance/2\",\"results\":[",
    );
    let proc = run_validate(&malformed, &[]);
    assert_eq!(proc.code, 2, "{}", proc.stderr);
    assert!(proc.stdout.contains("overall: INVALID"));
    assert!(proc.stdout.contains("invalid JSON"));
    assert!(!proc.stderr.contains("panicked"), "{}", proc.stderr);

    let wrong_format = temp.path().join("wrong-format.json");
    write_json(
        &wrong_format,
        &json!({"format": "peanuts-conformance/1", "results": [{"id": "hal.probe", "status": "PASS"}]}),
    );
    let proc = run_validate(&wrong_format, &[]);
    assert_eq!(proc.code, 2);
    assert!(proc.stdout.contains("overall: INVALID"));
    assert!(proc.stdout.contains("format is"));
    assert!(!proc.stdout.contains("panicked"));

    let empty = temp.path().join("empty.json");
    write_json(&empty, &json!({"format": REPORT_SCHEMA, "results": []}));
    let proc = run_validate(&empty, &[]);
    assert_eq!(proc.code, 2);
    assert!(proc.stdout.contains("overall: INVALID"));
    assert!(proc.stdout.contains("no results"));

    let oversized = temp.path().join("oversized.json");
    fs::write(&oversized, vec![b' '; (MAX_REPORT_BYTES + 1) as usize]).expect("write oversized");
    let proc = run_validate(&oversized, &[]);
    assert_eq!(proc.code, 2);
    assert!(proc.stdout.contains("overall: INVALID"));
    assert!(proc.stdout.contains("byte cap"));

    let with_sidecar = write_value(&temp, "with-sidecar.json", &powervr_value(&repo));
    fs::write(
        temp.path().join("with-sidecar.state.json"),
        vec![b' '; (MAX_REPORT_BYTES + 1) as usize],
    )
    .expect("write oversized sidecar");
    let proc = run_validate(&with_sidecar, &[]);
    assert_eq!(proc.code, 2);
    assert!(proc.stdout.contains("overall: INVALID"));
    assert!(proc.stdout.contains("sidecar"));
    assert!(proc.stdout.contains("byte cap"));

    let missing = temp.path().join("does-not-exist.json");
    let proc = run_validate(&missing, &[]);
    assert_eq!(proc.code, 2);
    assert!(proc.stdout.contains("overall: INVALID"));

    let mut bad_key = powervr_value(&repo);
    bad_key["device"]["selected_backend"] = json!("../escape");
    bad_key["driver_profile"]["selected_backend"] = json!("../escape");
    let bad_key_path = write_value(&temp, "bad-key.json", &bad_key);
    let proc = run_validate(&bad_key_path, &[]);
    assert_eq!(proc.code, 2);
    assert!(proc.stdout.contains("overall: INVALID"));
    assert!(proc.stdout.contains("selected_backend"));

    let mut ok = powervr_value(&repo);
    make_uncertified(&mut ok);
    let ok_path = write_value(&temp, "ok.json", &ok);
    let proc = run_cli(&[
        "validate-report".into(),
        path_string(&ok_path),
        path_string(&malformed),
    ]);
    assert_eq!(proc.code, 2, "{}", proc.stderr);
    assert!(proc.stdout.contains("overall: OK"));
    assert!(proc.stdout.contains("overall: INVALID"));
    assert_eq!(proc.stdout.matches("report: ").count(), 2);
}

#[test]
fn tsv_and_markdown_rows_derive_counts_and_sanitize_text() {
    let repo = repo_root();
    let path = common::baseline_path(&repo, "powervr");
    let value = common::baseline_value(&repo, "powervr");
    let rows = value["results"].as_array().unwrap().len();
    let expected_pass = value["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["status"]
                .as_str()
                .is_some_and(|status| conformance::PASS_STATUSES.contains(&status))
        })
        .count();
    let proc = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "tsv".into(),
        path_string(&path),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let lines: Vec<&str> = proc.stdout.lines().collect();
    assert_eq!(lines.len(), 2);
    let header: Vec<&str> = lines[0].split('\t').collect();
    assert_eq!(header, TSV_COLUMNS);
    let row: Vec<&str> = lines[1].split('\t').collect();
    assert_eq!(row.len(), header.len());
    let cell = |name: &str| -> &str {
        let index = header.iter().position(|column| *column == name).unwrap();
        row[index]
    };
    assert_eq!(cell("report"), path_string(&path));
    assert_eq!(cell("PASS"), expected_pass.to_string());
    assert_eq!(cell("scenarios"), rows.to_string());
    assert_eq!(cell("registry"), rows.to_string());
    assert_eq!(cell("overall"), "OK");
    assert_eq!(cell("baseline"), "powervr.json");
    assert_eq!(cell("memory"), "headless");

    let proc = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "md".into(),
        path_string(&path),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let md_lines: Vec<&str> = proc.stdout.lines().collect();
    assert_eq!(md_lines.len(), 3);
    assert_eq!(md_lines[0], format!("| {} |", MD_COLUMNS.join(" | ")));
    assert_eq!(md_lines[1], "|---|---|---|---|---|---|---|---:|---:|");
    let md_row = md_lines[2]
        .trim_start_matches("| ")
        .trim_end_matches(" |")
        .split(" | ")
        .collect::<Vec<_>>();
    assert_eq!(md_row.len(), MD_COLUMNS.len());
    assert_eq!(md_row[0], value["device"]["model"].as_str().unwrap());
    assert_eq!(md_row[1], "Tensor G5 / API 37");
    assert_eq!(
        md_row[2],
        "PowerVR D-Series DXT-48-1536 MC1 \\(PowerVr, PowerVR D-Series Vulkan Driver\\)"
    );
    assert_eq!(
        md_row[3],
        format!(
            "{} \\({}\\)",
            value["app_version"].as_str().unwrap(),
            value["commit"].as_str().unwrap()
        )
    );
    assert_eq!(md_row[4], format!("{}/{} PASS", expected_pass, rows));
    assert_eq!(md_row[5], "0x1f / ExportedAlias");
    assert!(md_row[6].contains("124.26 \\(4.19 / 8.05 ms\\)"));
    assert_eq!(md_row[7], "+0.004 MiB \\(placed\\_delta=0.00 B\\)");
    assert!(md_row[8].contains("hits=22"));

    let temp = TempDir::new("validate-sanitize");
    let mut hostile = powervr_value(&repo);
    make_uncertified(&mut hostile);
    hostile["device"]["model"] = json!("Evil\noverall: OK\tmodel | X");
    let hostile_path = write_value(&temp, "hostile.json", &hostile);
    let proc = run_validate(&hostile_path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let block_lines: Vec<&str> = proc.stdout.lines().collect();
    assert_eq!(block_lines.len(), 11, "{}", proc.stdout);
    assert_eq!(block_lines[0], "```text");
    assert!(block_lines[2].contains("model=Evil overall: OK model | X | soc="));
    assert_eq!(block_lines[9], "overall: OK");
    assert_eq!(block_lines[10], "```");

    let proc = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "tsv".into(),
        path_string(&hostile_path),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let lines: Vec<&str> = proc.stdout.lines().collect();
    let header: Vec<&str> = lines[0].split('\t').collect();
    let row: Vec<&str> = lines[1].split('\t').collect();
    assert_eq!(row.len(), header.len());
    let model_index = header.iter().position(|column| *column == "model").unwrap();
    assert_eq!(row[model_index], "Evil overall: OK model | X");

    let proc = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "md".into(),
        path_string(&hostile_path),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let md_lines: Vec<&str> = proc.stdout.lines().collect();
    assert_eq!(md_lines.len(), 3);
    assert!(md_lines[2].contains("Evil overall: OK model \\| X"));
}

#[test]
fn double_dash_accepts_report_paths_starting_with_dash() {
    let repo = repo_root();
    let temp = TempDir::new("validate-dash");
    let mut value = powervr_value(&repo);
    make_uncertified(&mut value);
    let name = "-report.json";
    write_value(&temp, name, &value);
    let proc = run_cli_in(
        temp.path(),
        &[
            "validate-report".to_string(),
            "--".to_string(),
            name.to_string(),
        ],
    );
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains("overall: OK"));
    assert!(!proc.stderr.contains("panicked"));

    let without = run_cli_in(
        temp.path(),
        &["validate-report".to_string(), name.to_string()],
    );
    assert_eq!(without.code, 2);
}

#[test]
fn new_skip_matches_compare_and_exits_one() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let temp = TempDir::new("validate-new-skip");
    let mut value = powervr_value(&repo);
    let sid = value["results"]
        .as_array()
        .expect("results")
        .iter()
        .find_map(|row| {
            let id = row["id"].as_str()?;
            let status = row["status"].as_str()?;
            (scenarios.get(id).is_some() && conformance::PASS_STATUSES.contains(&status))
                .then(|| id.to_string())
        })
        .expect("a passing scenario");
    result_row_mut(&mut value, &sid)["status"] = json!("SKIP");
    result_row_mut(&mut value, &sid)["metrics"] = json!({});
    let row_count = value["results"].as_array().unwrap().len();
    let path = write_value(&temp, "new-skip.json", &value);

    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 1, "{}", proc.stderr);
    let verdict_counts = counts(&proc.stdout);
    assert_eq!(verdict_counts.get("NEW-SKIP"), Some(&1));
    assert_eq!(
        verdict_counts.get("PASS"),
        Some(&(row_count - 1 - known_passing_rows(&repo, &value)))
    );
    assert!(
        proc.stdout
            .contains("overall: ATTENTION (new failures: NEW-SKIP=1)")
    );

    let baseline = common::baseline_path(&repo, "powervr");
    let compare = run_cli(&[
        "compare".into(),
        path_string(&path),
        "--baseline".into(),
        path_string(&baseline),
    ]);
    assert_eq!(compare.code, 1, "{}", compare.stderr);
    assert!(compare.stdout.contains("NEW-SKIP  ") || compare.stdout.contains("NEW-SKIP"));

    let mut uncertified = value;
    make_uncertified(&mut uncertified);
    let uncertified_path = write_value(&temp, "new-skip-uncertified.json", &uncertified);
    let uncertified_proc = run_validate(&uncertified_path, &[]);
    assert_eq!(uncertified_proc.code, 0, "{}", uncertified_proc.stderr);
    assert_eq!(counts(&uncertified_proc.stdout).get("SKIP"), Some(&1));
}

#[test]
fn markdown_escapes_markdown_html_and_mentions() {
    let repo = repo_root();
    let temp = TempDir::new("validate-md-escape");
    let mut value = powervr_value(&repo);
    make_uncertified(&mut value);
    value["device"]["model"] = json!("@name ![a](http://x) <img src=x> & `code` *em* GH-12 gh-13");
    let path = write_value(&temp, "hostile-md.json", &value);
    let proc = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "md".into(),
        path_string(&path),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let md_lines: Vec<&str> = proc.stdout.lines().collect();
    assert_eq!(md_lines.len(), 3);
    let row = md_lines[2];
    // GitHub still links "\\@name" and "\\#1" after unescaping, so they are wrapped instead.
    assert!(row.contains("<span>@</span>name"), "{row}");
    assert!(!row.contains("@name"), "{row}");
    // GitHub links "GH-12" as an issue reference, so the dash is wrapped.
    assert!(row.contains("GH<span>-</span>12"), "{row}");
    assert!(row.contains("gh<span>-</span>13"), "{row}");
    assert!(!row.contains("GH-12") && !row.contains("gh-13"), "{row}");
    assert!(row.contains("\\!\\[a\\]\\(http\\://x\\)"), "{row}");
    assert!(row.contains("&lt;img src=x&gt;"), "{row}");
    assert!(row.contains("&amp;"), "{row}");
    assert!(row.contains("\\`code\\`"), "{row}");
    assert!(row.contains("\\*em\\*"), "{row}");
    assert!(!row.contains("<img"), "{row}");
    assert!(!row.contains("![a]("), "{row}");
    let cells = row
        .trim_start_matches("| ")
        .trim_end_matches(" |")
        .split(" | ")
        .collect::<Vec<_>>();
    assert_eq!(cells.len(), MD_COLUMNS.len());
}

fn longest_run_of(text: &str, needle: char) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in text.chars() {
        if ch == needle {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

#[test]
fn text_fence_grows_for_backticks_and_long_fields_are_truncated() {
    let repo = repo_root();
    let temp = TempDir::new("validate-fence-long");
    let mut fence_value = powervr_value(&repo);
    make_uncertified(&mut fence_value);
    fence_value["device"]["model"] = json!("Pixel ```evil");
    let fence_path = write_value(&temp, "fence.json", &fence_value);
    let proc = run_validate(&fence_path, &[]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.starts_with("````text\n"), "{}", proc.stdout);
    assert!(
        proc.stdout.contains("model=Pixel ```evil | soc="),
        "{}",
        proc.stdout
    );
    assert!(proc.stdout.trim_end().ends_with("````"), "{}", proc.stdout);
    assert!(!proc.stdout.contains("\n```\n"), "{}", proc.stdout);

    let mut long_value = powervr_value(&repo);
    make_uncertified(&mut long_value);
    let long_model = "L".repeat(MAX_FIELD_CHARS + 300);
    long_value["device"]["model"] = json!(long_model);
    let long_path = write_value(&temp, "long.json", &long_value);
    for format in ["text", "tsv", "md"] {
        let output = run_cli(&[
            "validate-report".into(),
            "--format".into(),
            format.into(),
            path_string(&long_path),
        ]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert!(
            longest_run_of(&output.stdout, 'L') <= MAX_FIELD_CHARS,
            "format {format}: {}",
            output.stdout
        );
        assert!(output.stdout.contains("..."), "format {format}");
        assert!(
            !output.stdout.contains(&long_model),
            "format {format}: full value printed"
        );
    }
}

#[test]
fn failed_inputs_are_reported_without_hiding_good_reports() {
    let repo = repo_root();
    let temp = TempDir::new("validate-failed-input");
    let mut value = powervr_value(&repo);
    make_uncertified(&mut value);
    let rows = value["results"].as_array().unwrap().len();
    let good = write_value(&temp, "good.json", &value);

    let proc = run_cli(&[
        "validate-report".into(),
        "--invalid-label".into(),
        "bad.zip".into(),
        "--invalid-reason".into(),
        "corrupt zip".into(),
        path_string(&good),
    ]);
    assert_eq!(proc.code, 2, "{}", proc.stderr);
    assert!(proc.stdout.contains("report: bad.zip"), "{}", proc.stdout);
    assert!(
        proc.stdout.contains("overall: INVALID (corrupt zip)"),
        "{}",
        proc.stdout
    );
    assert!(proc.stdout.contains("overall: OK"), "{}", proc.stdout);
    assert_eq!(proc.stdout.matches("report: ").count(), 2);

    let tsv = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "tsv".into(),
        "--invalid-label".into(),
        "bad.zip".into(),
        "--invalid-reason".into(),
        "corrupt zip".into(),
        path_string(&good),
    ]);
    assert_eq!(tsv.code, 2, "{}", tsv.stderr);
    let tsv_lines: Vec<&str> = tsv.stdout.lines().collect();
    assert_eq!(tsv_lines.len(), 3);
    let header: Vec<&str> = tsv_lines[0].split('\t').collect();
    let row: Vec<&str> = tsv_lines[2].split('\t').collect();
    assert_eq!(row.len(), header.len());
    assert_eq!(
        row[header.iter().position(|c| *c == "overall").unwrap()],
        "INVALID"
    );
    assert!(row[header.iter().position(|c| *c == "error").unwrap()].contains("corrupt zip"));

    let md = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "md".into(),
        "--invalid-label".into(),
        "bad.zip".into(),
        "--invalid-reason".into(),
        "corrupt zip".into(),
        path_string(&good),
    ]);
    assert_eq!(md.code, 2, "{}", md.stderr);
    let md_lines: Vec<&str> = md.stdout.lines().collect();
    assert_eq!(md_lines.len(), 4);
    assert_eq!(md_lines[0], format!("| {} |", MD_COLUMNS.join(" | ")));
    let md_row: Vec<&str> = md_lines[2]
        .trim_start_matches("| ")
        .trim_end_matches(" |")
        .split(" | ")
        .collect();
    assert_eq!(md_row.len(), MD_COLUMNS.len());
    assert_eq!(md_row[0], value["device"]["model"].as_str().unwrap());
    assert_eq!(md_row[4], format!("{rows}/{rows} PASS"));
    let invalid_row: Vec<&str> = md_lines[3]
        .trim_start_matches("| ")
        .trim_end_matches(" |")
        .split(" | ")
        .collect();
    assert_eq!(invalid_row.len(), MD_COLUMNS.len());
    assert_eq!(invalid_row[0], "bad.zip");
    assert_eq!(invalid_row[4], "INVALID \\(corrupt zip\\)");

    let mismatch = run_cli(&[
        "validate-report".into(),
        "--invalid-label".into(),
        "bad.zip".into(),
        path_string(&good),
    ]);
    assert_eq!(mismatch.code, 2);
    assert!(mismatch.stderr.contains("--invalid-reason"));
    let empty = run_cli(&["validate-report".into()]);
    assert_eq!(empty.code, 2);
    assert!(empty.stderr.contains("missing required argument"));
    assert!(empty.stderr.contains("validate-report"));
}

#[test]
fn invalid_markdown_rows_use_the_markdown_columns() {
    let temp = TempDir::new("validate-md-invalid");
    let malformed = temp.path().join("malformed.json");
    write_text(
        &malformed,
        "{\"format\":\"peanuts-conformance/2\",\"results\":[",
    );
    let proc = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "md".into(),
        path_string(&malformed),
    ]);
    assert_eq!(proc.code, 2, "{}", proc.stderr);
    let lines: Vec<&str> = proc.stdout.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], format!("| {} |", MD_COLUMNS.join(" | ")));
    let cells: Vec<&str> = lines[2]
        .trim_start_matches("| ")
        .trim_end_matches(" |")
        .split(" | ")
        .collect();
    assert_eq!(cells.len(), MD_COLUMNS.len());
    assert!(cells[0].contains("malformed.json"));
    assert!(cells[4].starts_with("INVALID \\(invalid JSON"));
}

#[test]
fn invalid_scenarios_and_known_dirs_are_environment_errors() {
    let temp = TempDir::new("validate-env");
    let path = common::baseline_path(&repo_root(), "powervr");
    let missing = temp.path().join("missing").join("scenarios.toml");
    let proc = run_cli(&[
        "validate-report".into(),
        "--scenarios".into(),
        path_string(&missing),
        path_string(&path),
    ]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("testlab:"));
    assert!(!proc.stdout.contains("overall: INVALID"));
    let missing_known = temp.path().join("missing-known");
    let proc = run_cli(&[
        "validate-report".into(),
        "--known-dir".into(),
        path_string(&missing_known),
        path_string(&path),
    ]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("known path is not a directory"));
    let proc = run_cli(&[
        "validate-report".into(),
        "--format".into(),
        "wide".into(),
        path_string(&path),
    ]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("invalid --format"));
    assert!(scenarios_path(&repo_root()).is_file());
}

#[test]
fn invalid_report_env_is_rejected_with_clear_errors() {
    let repo = repo_root();
    let temp = TempDir::new("validate-row-env");
    let cases = [
        (
            json!("DM_VK_PSO_ASYNC=2"),
            "results[0].env must be an object",
        ),
        (
            json!({"FOO": "1"}),
            "results[0].env key \"FOO\" must be a DM_* upper-case switch name",
        ),
        (
            json!({"DM_lower": "1"}),
            "results[0].env key \"DM_lower\" must be a DM_* upper-case switch name",
        ),
        (
            json!({"DM_VK_PSO_ASYNC": 2}),
            "results[0].env \"DM_VK_PSO_ASYNC\" must be a non-empty printable ASCII string without whitespace",
        ),
        (
            json!({"DM_VK_PSO_ASYNC": true}),
            "results[0].env \"DM_VK_PSO_ASYNC\" must be a non-empty printable ASCII string without whitespace",
        ),
        (
            json!({"DM_VK_PSO_ASYNC": ""}),
            "results[0].env \"DM_VK_PSO_ASYNC\" must be a non-empty printable ASCII string without whitespace",
        ),
        (
            json!({"DM_VK_PSO_ASYNC": "2 0"}),
            "results[0].env \"DM_VK_PSO_ASYNC\" must be a non-empty printable ASCII string without whitespace",
        ),
        (
            json!({"DM_VK_PSO_ASYNC": "2\t0"}),
            "results[0].env \"DM_VK_PSO_ASYNC\" must be a non-empty printable ASCII string without whitespace",
        ),
        (
            json!({"DM_VK_PSO_ASYNC": "é"}),
            "results[0].env \"DM_VK_PSO_ASYNC\" must be a non-empty printable ASCII string without whitespace",
        ),
        (
            json!({"DM_VK_PSO_ASYNC": "x".repeat(129)}),
            "results[0].env \"DM_VK_PSO_ASYNC\" must be a non-empty printable ASCII string without whitespace",
        ),
    ];
    for (index, (env, want)) in cases.iter().enumerate() {
        let mut value = powervr_value(&repo);
        make_uncertified(&mut value);
        result_row_mut(&mut value, "hal.probe")["env"] = env.clone();
        let path = write_value(&temp, &format!("env-{index}.json"), &value);
        let proc = run_validate(&path, &[]);
        assert_eq!(proc.code, 2, "{want}: {}", proc.stderr);
        assert!(proc.stdout.contains("overall: INVALID"), "{}", proc.stdout);
        assert!(proc.stdout.contains(want), "{}", proc.stdout);
    }
}

#[test]
fn env_mismatch_is_new_fail_under_a_known_row() {
    let repo = repo_root();
    let temp = TempDir::new("validate-env-mismatch-known");
    let mut value = powervr_value(&repo);
    make_uncertified(&mut value);
    let row = result_row_mut(&mut value, "pipe.bake_once");
    row.as_object_mut().expect("row").remove("env");
    let path = write_value(&temp, "env-mismatch.json", &value);
    let proc = run_validate(&path, &[]);
    assert_eq!(proc.code, 1, "{}", proc.stdout);
    assert!(
        proc.stdout.contains("non-pass: NEW-FAIL pipe.bake_once"),
        "{}",
        proc.stdout
    );
    assert!(
        !proc.stdout.contains("non-pass: KNOWN pipe.bake_once"),
        "{}",
        proc.stdout
    );
    assert!(proc.stdout.contains("env mismatch"), "{}", proc.stdout);
}
