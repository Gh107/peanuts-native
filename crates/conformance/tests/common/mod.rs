// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use conformance::{Report, Scenarios, load_scenarios};
use serde_json::{Value, json};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repo root")
        .to_path_buf()
}

pub fn conformance_dir(repo: &Path) -> PathBuf {
    repo.join("tests").join("conformance")
}

pub fn baselines_dir(repo: &Path) -> PathBuf {
    conformance_dir(repo).join("baselines")
}

pub fn scenarios_path(repo: &Path) -> PathBuf {
    conformance_dir(repo).join("scenarios.toml")
}

pub fn known_dir(repo: &Path) -> PathBuf {
    conformance_dir(repo).join("known")
}

pub fn load_scenarios_default(repo: &Path) -> Scenarios {
    load_scenarios(&scenarios_path(repo)).expect("scenarios.toml loads")
}

pub fn scenario_count(repo: &Path) -> usize {
    // the scenarios every checked-in report has (`new = true` ones are judged only where a report or baseline has them)
    load_scenarios_default(repo)
        .iter()
        .filter(|(_, s)| !s.new)
        .count()
}

pub fn live_baseline_path(repo: &Path, key: &str) -> PathBuf {
    baselines_dir(repo).join(format!("{}.json", key))
}

/// Frozen 0.2.1 RP6 baseline fixtures: the golden expectations and tests that
/// pin legacy values stay on these instead of the live committed baselines.
pub fn baseline_path(repo: &Path, key: &str) -> PathBuf {
    let name = match key {
        "qualcommstock" => "rp6-legacy-baseline-0.2.1.json",
        "qualcommstock-sim" => "rp6-legacy-baseline-0.2.1-sim.json",
        other => return live_baseline_path(repo, other),
    };
    repo.join("crates")
        .join("conformance")
        .join("tests")
        .join("fixtures")
        .join(name)
}

pub fn live_baseline_value(repo: &Path, key: &str) -> Value {
    let text = fs::read_to_string(live_baseline_path(repo, key)).expect("live baseline text");
    serde_json::from_str(&text).expect("live baseline json")
}

pub fn load_baseline(repo: &Path, key: &str) -> Report {
    Report::load(&baseline_path(repo, key)).expect("baseline loads")
}

pub fn baseline_value(repo: &Path, key: &str) -> Value {
    let text = fs::read_to_string(baseline_path(repo, key)).expect("baseline text");
    serde_json::from_str(&text).expect("baseline json")
}

pub fn base_report(repo: &Path) -> Report {
    load_baseline(repo, "qualcommstock")
}

pub fn base_value(repo: &Path) -> Value {
    baseline_value(repo, "qualcommstock")
}

pub fn simulated_report(repo: &Path) -> Report {
    load_baseline(repo, "qualcommstock-sim")
}

pub fn simulated_value(repo: &Path) -> Value {
    baseline_value(repo, "qualcommstock-sim")
}

pub fn value_row_mut<'a>(value: &'a mut Value, sid: &str) -> &'a mut Value {
    let results = value
        .get_mut("results")
        .and_then(Value::as_array_mut)
        .expect("results array");
    let index = results
        .iter()
        .position(|row| row.get("id").and_then(Value::as_str) == Some(sid))
        .expect("row exists");
    &mut results[index]
}

pub fn budget_broken_value(repo: &Path) -> Value {
    let mut value = base_value(repo);
    let row = value_row_mut(&mut value, "mem.leak_10k");
    row["metrics"]["rss_delta_mb"] = json!(5.1);
    row["detail"] = json!("10,000 cycles rss_delta=5.10 MiB placed_delta=0 B");
    value
}

pub fn device_fail_value(repo: &Path) -> Value {
    let mut value = base_value(repo);
    let row = value_row_mut(&mut value, "rg.coalesce");
    row["status"] = json!("FAIL");
    row["detail"] = json!("ok=0 px=ff00ff00(want ff00ff00) rp=1 bar_kept=3(keep=1)");
    value
}

pub fn fps_down_20_value(repo: &Path) -> Value {
    let mut value = base_value(repo);
    let fps = value_row_mut(&mut value, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("baseline fps_avg");
    let down = (fps * 0.8 * 1000.0).round() / 1000.0;
    value_row_mut(&mut value, "perf.soak")["metrics"]["fps_avg"] = json!(down);
    value
}

pub fn missing_metric_value(repo: &Path) -> Value {
    let mut value = base_value(repo);
    value_row_mut(&mut value, "mem.leak_10k")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("rss_delta_mb");
    value
}

pub fn skip_after_pass_value(repo: &Path) -> Value {
    let mut value = base_value(repo);
    let row = value_row_mut(&mut value, "tex.rgba_bcn");
    row["status"] = json!("SKIP");
    row["detail"] = json!("skipped after the baseline PASS");
    row["metrics"] = json!({});
    value
}

pub fn legacy_value(repo: &Path) -> Value {
    let mut value = base_value(repo);
    for row in value["results"].as_array_mut().expect("results") {
        row.as_object_mut().expect("row").remove("metrics");
    }
    value
}

pub fn write_json(path: &Path, value: &Value) {
    let text = serde_json::to_string(value).expect("json serialize");
    fs::write(path, text).expect("write json");
}

pub fn write_text(path: &Path, text: &str) {
    fs::write(path, text).expect("write text");
}

pub fn row<'a>(report: &'a Report, sid: &str) -> &'a Value {
    report
        .results()
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(sid))
        .expect("row exists")
}

pub fn row_mut<'a>(report: &'a mut Report, sid: &str) -> &'a mut Value {
    let results = report
        .value_mut()
        .get_mut("results")
        .and_then(Value::as_array_mut)
        .expect("results array");
    let index = results
        .iter()
        .position(|row| row.get("id").and_then(Value::as_str) == Some(sid))
        .expect("row exists");
    &mut results[index]
}

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "conformance-{}-{}-{}-{}",
            prefix,
            std::process::id(),
            nanos,
            id
        ));
        fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct CmdResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn to_result(output: Output) -> CmdResult {
    CmdResult {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

pub fn run_cli(args: &[String]) -> CmdResult {
    run_cli_in(&repo_root(), args)
}

pub fn run_cli_in(cwd: &Path, args: &[String]) -> CmdResult {
    let output = Command::new(env!("CARGO_BIN_EXE_conformance-judge"))
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run conformance-judge");
    to_result(output)
}

pub fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
