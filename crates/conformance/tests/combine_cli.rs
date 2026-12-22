// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

mod common;

use std::fs;

use common::{
    TempDir, base_report, load_scenarios_default, path_string, repo_root, run_cli,
    simulated_report, write_json,
};
use conformance::{combine_reports, format_report_json};
use serde_json::Value;

#[test]
fn combine_cli_prints_compact_report_json() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let report = base_report(&repo);
    let expected = combine_reports(&[report.clone(), report.clone()], &scenarios).expect("combine");
    let temp = TempDir::new("combine-cli");
    let first = temp.path().join("first.json");
    let second = temp.path().join("second.json");
    write_json(&first, report.value());
    write_json(&second, report.value());
    let result = run_cli(&["combine".into(), path_string(&first), path_string(&second)]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    let expected_text = format_report_json(expected.value());
    assert_eq!(result.stdout, expected_text);
    assert_eq!(result.stderr, "");
}

#[test]
fn combine_cli_single_report_is_the_input_report() {
    let repo = repo_root();
    let report = simulated_report(&repo);
    let temp = TempDir::new("combine-single");
    let path = temp.path().join("report.json");
    write_json(&path, report.value());
    let result = run_cli(&["combine".into(), path_string(&path)]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    let parsed: Value = serde_json::from_str(&result.stdout).expect("combined json");
    assert_eq!(&parsed, report.value());
}

#[test]
fn combine_cli_output_option_writes_file() {
    let repo = repo_root();
    let report = base_report(&repo);
    let temp = TempDir::new("combine-output");
    let first = temp.path().join("first.json");
    let second = temp.path().join("second.json");
    let output = temp.path().join("combined.json");
    write_json(&first, report.value());
    write_json(&second, report.value());
    let result = run_cli(&[
        "combine".into(),
        path_string(&first),
        path_string(&second),
        "--output".into(),
        path_string(&output),
    ]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(result.stdout, "");
    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(&output).expect("output")).expect("json");
    assert_eq!(parsed["repeat"], serde_json::json!(2));
}

#[test]
fn combine_cli_output_does_not_write_through_hard_link() {
    let repo = repo_root();
    let report = base_report(&repo);
    let temp = TempDir::new("combine-hard-link");
    let first = temp.path().join("first.json");
    let second = temp.path().join("second.json");
    let baseline = temp.path().join("baseline.json");
    let output = temp.path().join("output.json");
    write_json(&first, report.value());
    write_json(&second, report.value());
    let baseline_text = fs::read_to_string(&first).expect("first report text");
    fs::write(&baseline, &baseline_text).expect("write baseline");
    fs::hard_link(&baseline, &output).expect("hard link output to baseline");
    let result = run_cli(&[
        "combine".into(),
        path_string(&first),
        path_string(&second),
        "--output".into(),
        path_string(&output),
    ]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(
        fs::read_to_string(&baseline).expect("read baseline"),
        baseline_text,
        "combine --output wrote through the hard link into the baseline"
    );
    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(&output).expect("output")).expect("json");
    assert_eq!(parsed["repeat"], serde_json::json!(2));
}

#[test]
fn combine_cli_input_errors_exit_2() {
    let temp = TempDir::new("combine-errors");
    let missing = temp.path().join("missing.json");
    let result = run_cli(&["combine".into(), path_string(&missing)]);
    assert_eq!(result.code, 2);
    assert!(result.stderr.starts_with("testlab: "));
    assert!(result.stderr.contains("cannot read report"));
    let no_reports = run_cli(&["combine".into()]);
    assert_eq!(no_reports.code, 2);
}
