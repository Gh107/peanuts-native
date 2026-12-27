// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

mod common;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use common::{
    TempDir, base_report, base_value, budget_broken_value, device_fail_value, fps_down_20_value,
    known_dir, legacy_value, load_scenarios_default, missing_metric_value, path_string, repo_root,
    row, row_mut, run_cli, run_cli_in, scenarios_path, simulated_report, simulated_value,
    skip_after_pass_value, write_json, write_text,
};
use conformance::{
    JudgeOptions, KnownEntries, KnownEntry, Report, Scenario, VerdictRow, WarningSink, device_key,
    format_text, gate_state_diffs, judge_report, report_injected, state_injected,
    write_state_sidecar,
};
use serde_json::{Value, json};

const ALL_IDS: &[&str] = &[
    "hal.probe",
    "hal.adaptive",
    "mem.alias",
    "mem.leak_10k",
    "tex.rgba_bcn",
    "tex.rt_linger",
    "rg.coalesce",
    "perf.soak",
    "fg.chain_smoke",
    "gfx.clear.readback",
];

fn rp6(repo: &Path) -> Report {
    base_report(repo)
}

fn report_from_value(value: Value) -> Report {
    conformance::report::validate_report(Path::new("<variant>"), value).expect("variant report")
}

fn variant_value(repo: &Path, name: &str) -> Value {
    match name {
        "rp6-qualcommstock.json" => base_value(repo),
        "rp6-simulated.json" => simulated_value(repo),
        "rp6-budget-broken.json" => budget_broken_value(repo),
        "rp6-skip-after-pass.json" => skip_after_pass_value(repo),
        "rp6-fps-down-20.json" => fps_down_20_value(repo),
        "rp6-device-fail.json" => device_fail_value(repo),
        "rp6-missing-metric.json" => missing_metric_value(repo),
        "rp6-legacy.json" => legacy_value(repo),
        other => panic!("unknown variant {}", other),
    }
}

fn write_variant(temp: &TempDir, repo: &Path, name: &str) -> String {
    let path = temp.path().join(name);
    write_json(&path, &variant_value(repo, name));
    path_string(&path)
}

fn judge(
    repo: &Path,
    report: &Report,
    baseline: Option<&Report>,
    known: &KnownEntries,
) -> Vec<VerdictRow> {
    let scenarios = load_scenarios_default(repo);
    let options = JudgeOptions::default();
    let mut warnings = WarningSink::new();
    judge_report(report, &scenarios, known, baseline, &options, &mut warnings)
}

fn by_id(verdicts: &[VerdictRow]) -> HashMap<String, VerdictRow> {
    verdicts
        .iter()
        .cloned()
        .map(|row| (row.id.clone(), row))
        .collect()
}

fn known_entry(sid: &str, version: i64, expect: &str, issue: &str, note: &str) -> KnownEntry {
    KnownEntry {
        scenario_id: sid.to_string(),
        version,
        expect: expect.to_string(),
        issue: issue.to_string(),
        note: note.to_string(),
    }
}

#[test]
fn all_scenarios_with_versions() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    // (ALL_IDS: the scenarios every checked-in report has; a `new` one joins once all baselines have it)
    let mut ids: Vec<&str> = scenarios
        .iter()
        .filter(|(_, s)| !s.new)
        .map(|(id, _)| id)
        .collect();
    ids.sort_unstable();
    let mut expected = ALL_IDS.to_vec();
    expected.sort_unstable();
    assert_eq!(ids, expected);
    for (sid, scenario) in scenarios.iter() {
        assert_eq!(scenario.version, 1, "{}", sid);
        assert_eq!(scenario.ident, sid);
    }
}

#[test]
fn tracked_rules_contract() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let tracked: Vec<&Value> = scenarios
        .get("perf.soak")
        .expect("perf.soak")
        .tracked
        .iter()
        .map(|rule| rule.raw())
        .collect();
    assert_eq!(
        tracked,
        vec![
            &json!({"metric": "fps_avg", "better": "higher", "regress_pct": 10, "spread_cap_pct": 30}),
            &json!({"metric": "cpu_frame_ms", "better": "lower", "regress_pct": 15, "spread_cap_pct": 30}),
        ]
    );
}

fn scenario_body<'a>(source: &'a str, func: &str) -> &'a str {
    let signature = format!("static conf_status_t {}(", func);
    let start = source
        .find(&signature)
        .unwrap_or_else(|| panic!("missing C function {func}"));
    let tail = &source[start..];
    let end = tail
        .find("\n}\n")
        .map(|index| index + 3)
        .unwrap_or(tail.len());
    &tail[..end]
}

fn number_after(body: &str, needle: &str) -> f64 {
    let start = body
        .find(needle)
        .unwrap_or_else(|| panic!("missing C limit {needle}"))
        + needle.len();
    let rest = &body[start..];
    let end = rest
        .find(|ch: char| !(ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+')))
        .unwrap_or(rest.len());
    rest[..end]
        .trim()
        .parse::<f64>()
        .unwrap_or_else(|_| panic!("no number after {needle}: {:?}", &rest[..end]))
}

fn budget_rule<'a>(scenario: &'a Scenario, metric: &str) -> &'a Value {
    let rules: Vec<&Value> = scenario
        .budgets
        .iter()
        .map(|rule| rule.raw())
        .filter(|rule| rule.get("metric").and_then(Value::as_str) == Some(metric))
        .collect();
    assert_eq!(rules.len(), 1, "{} rule {}", scenario.ident, metric);
    rules[0]
}

fn value_number(value: &Value) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|number| number as f64))
        .unwrap_or_else(|| panic!("not a number: {}", value))
}

fn assert_limit(scenario: &Scenario, metric: &str, key: &str, limit: f64) {
    let rule = budget_rule(scenario, metric);
    let value = rule
        .get(key)
        .unwrap_or_else(|| panic!("{} {} missing {}", scenario.ident, metric, key));
    assert!(
        (value_number(value) - limit).abs() < 1e-9,
        "{} {} {} is {}, C limit is {}",
        scenario.ident,
        metric,
        key,
        value,
        limit
    );
}

#[test]
fn c_limits_match_scenarios_toml() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let c_source = fs::read_to_string(repo.join("engine/gfx/vk_android/vka_conformance.c"))
        .expect("vka_conformance.c");
    for sid in ALL_IDS {
        let scenario = scenarios.get(sid).expect("scenario");
        let (source_path, func) = scenario.source.split_once(':').expect("source:func");
        assert_eq!(
            source_path, "engine/gfx/vk_android/vka_conformance.c",
            "{}",
            sid
        );
        assert!(
            c_source.contains(&format!("static conf_status_t {}(", func)),
            "{}",
            sid
        );
        assert!(c_source.contains(&format!("\"{}\"", sid)), "{}", sid);
    }
    for sid in ["hal.probe", "hal.adaptive"] {
        assert!(
            scenarios.get(sid).expect("scenario").budgets.is_empty(),
            "{} has no numeric limits",
            sid
        );
    }
    {
        let scenario = scenarios.get("mem.alias").expect("mem.alias");
        let body = scenario_body(&c_source, "run_mem_alias");
        assert!(body.contains("if (!match1 || !match2)"));
        assert_eq!(scenario.budgets.len(), 2);
        assert_eq!(budget_rule(scenario, "pass1_ok")["eq"], json!(1));
        assert_eq!(budget_rule(scenario, "pass2_ok")["eq"], json!(1));
    }
    {
        let scenario = scenarios.get("mem.leak_10k").expect("mem.leak_10k");
        let body = scenario_body(&c_source, "run_mem_leak_10k");
        assert!(body.contains("placed_leaked"));
        assert_limit(
            scenario,
            "rss_delta_mb",
            "max",
            number_after(body, "drift > "),
        );
        assert_limit(scenario, "placed_delta_b", "max", 0.0);
        assert_eq!(scenario.budgets.len(), 2);
    }
    {
        let scenario = scenarios.get("tex.rgba_bcn").expect("tex.rgba_bcn");
        let body = scenario_body(&c_source, "run_tex_rgba_bcn");
        assert!(body.contains("if (!rgba8_ok)"));
        assert!(
            body.contains(
                "if (bcn_ok == 0 || !bc1_ok || (bcn_ok < BCN_FAMILY_COUNT && !bc1_native))"
            )
        );
        assert!(body.contains("bcn_native_cnt"));
        let rule = budget_rule(scenario, "bc1_max_diff");
        assert_eq!(budget_rule(scenario, "rgba8_ok")["eq"], json!(1));
        assert_limit(
            scenario,
            "bc1_max_diff",
            "max",
            number_after(body, "max_diff > "),
        );
        assert!(rule.get("when").is_none());
        assert_eq!(scenario.budgets.len(), 2);
    }
    {
        let scenario = scenarios.get("tex.rt_linger").expect("tex.rt_linger");
        let body = scenario_body(&c_source, "run_tex_rt_linger");
        assert!(body.contains("if (bad || out->rss_delta_mb > "));
        assert_eq!(budget_rule(scenario, "bad_count")["eq"], json!(0));
        assert_limit(
            scenario,
            "rss_delta_mb",
            "max",
            number_after(body, "out->rss_delta_mb > "),
        );
        assert_eq!(scenario.budgets.len(), 2);
    }
    {
        let scenario = scenarios.get("rg.coalesce").expect("rg.coalesce");
        let body = scenario_body(&c_source, "run_rg_coalesce");
        assert!(body.contains("if (!ok || got != want || out->rp_delta != "));
        assert!(body.contains("(bar_keep_on && out->bar_kept_delta != "));
        assert_eq!(budget_rule(scenario, "pixel_ok")["eq"], json!(1));
        assert_limit(
            scenario,
            "rp_delta",
            "eq",
            number_after(body, "out->rp_delta != "),
        );
        let kept = budget_rule(scenario, "bar_kept_delta");
        assert_limit(
            scenario,
            "bar_kept_delta",
            "eq",
            number_after(body, "out->bar_kept_delta != "),
        );
        assert_eq!(kept["when"]["bar_keep_on"], json!(1));
        assert_eq!(scenario.budgets.len(), 3);
    }
    {
        let scenario = scenarios.get("perf.soak").expect("perf.soak");
        let body = scenario_body(&c_source, "run_perf_soak");
        assert!(body.contains("if (timed_out || slope_rss > "));
        assert_eq!(budget_rule(scenario, "timed_out")["eq"], json!(0));
        assert_limit(
            scenario,
            "slope_rss_mb",
            "max",
            number_after(body, "slope_rss > "),
        );
        assert_limit(
            scenario,
            "rss_delta_mb",
            "max",
            number_after(body, "out->rss_delta_mb > "),
        );
        assert_eq!(scenario.budgets.len(), 3);
    }
    {
        let scenario = scenarios.get("fg.chain_smoke").expect("fg.chain_smoke");
        let body = scenario_body(&c_source, "run_fg_chain_smoke");
        assert!(body.contains("if (r != VK_SUCCESS || !dummy_ok || slabs < "));
        assert!(body.contains("if (rebuild_fail || pcache_hits != "));
        assert_eq!(budget_rule(scenario, "rebuild_fail")["eq"], json!(0));
        assert_limit(
            scenario,
            "pcache_hits",
            "eq",
            number_after(body, "pcache_hits != "),
        );
        assert_limit(scenario, "slabs", "min", number_after(body, "slabs < "));
        assert_limit(scenario, "slabs", "max", number_after(body, "slabs > "));
        assert_eq!(budget_rule(scenario, "dummy_ok")["eq"], json!(1));
        assert_limit(
            scenario,
            "slope_rss_mb",
            "max",
            number_after(body, "slope_rss > "),
        );
        assert_limit(
            scenario,
            "rss_delta_mb",
            "max",
            number_after(body, "rss_delta > "),
        );
        assert_eq!(scenario.budgets.len(), 6);
    }
    {
        let scenario = scenarios
            .get("gfx.clear.readback")
            .expect("gfx.clear.readback");
        let body = scenario_body(&c_source, "run_gfx_clear_readback");
        assert!(body.contains("pn_gfx_clear_readback_check("));
        assert!(body.contains("if (!ok || !readback_ok || out->full_px_diff > "));
        assert_eq!(budget_rule(scenario, "readback_ok")["eq"], json!(1));
        assert_limit(
            scenario,
            "full_px_diff",
            "max",
            number_after(body, "out->full_px_diff > "),
        );
        assert_limit(
            scenario,
            "scissor_px_diff",
            "max",
            number_after(body, "out->scissor_px_diff > "),
        );
        assert_eq!(scenario.budgets.len(), 3);
    }
}

#[test]
fn known_any_rows_name_registered_scenarios() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let rows =
        conformance::parse_known_file(&known_dir(&repo).join("any.tsv")).expect("any.tsv parses");
    for row in &rows {
        let scenario = scenarios
            .get(&row.scenario_id)
            .unwrap_or_else(|| panic!("known row names unknown scenario {}", row.scenario_id));
        assert_eq!(
            scenario.version, row.version,
            "known row version for {}",
            row.scenario_id
        );
    }
}

type MetricSetMap = HashMap<&'static str, HashSet<&'static str>>;

fn metric_sets() -> (MetricSetMap, MetricSetMap) {
    fn set(items: &[&'static str]) -> HashSet<&'static str> {
        items.iter().copied().collect()
    }
    let keys: MetricSetMap = [
        ("hal.probe", set(&[])),
        ("hal.adaptive", set(&[])),
        ("mem.alias", set(&["pass1_ok", "pass2_ok"])),
        (
            "mem.leak_10k",
            set(&["cycles", "rss_delta_mb", "placed_delta_b"]),
        ),
        (
            "tex.rgba_bcn",
            set(&[
                "rgba8_ok",
                "bcn_native_count",
                "bcn_sw_fallback",
                "bc1_max_diff",
            ]),
        ),
        (
            "tex.rt_linger",
            set(&["iterations", "bad_count", "rss_delta_mb"]),
        ),
        (
            "rg.coalesce",
            set(&[
                "rp_delta",
                "bar_full_delta",
                "bar_scoped_delta",
                "bar_kept_delta",
                "bar_keep_on",
                "pixel_ok",
            ]),
        ),
        (
            "perf.soak",
            set(&[
                "frames",
                "fps_avg",
                "cpu_frame_ms",
                "gpu_frame_ms",
                "power_w_avg",
                "temp_delta_c",
                "rss_delta_mb",
                "warmup_rss_mb",
                "plateau_rss_mb",
                "slope_rss_mb",
                "timed_out",
            ]),
        ),
        (
            "fg.chain_smoke",
            set(&[
                "native_tested",
                "dummy_ok",
                "slabs",
                "pcache_hits",
                "rebuild_fail",
                "rss_delta_mb",
                "plateau_rss_mb",
                "slope_rss_mb",
            ]),
        ),
        (
            "gfx.clear.readback",
            set(&["full_px_diff", "scissor_px_diff", "readback_ok"]),
        ),
    ]
    .into_iter()
    .collect();
    let required: MetricSetMap = [
        ("hal.probe", set(&[])),
        ("hal.adaptive", set(&[])),
        ("mem.alias", set(&["pass1_ok", "pass2_ok"])),
        (
            "mem.leak_10k",
            set(&["cycles", "rss_delta_mb", "placed_delta_b"]),
        ),
        (
            "tex.rgba_bcn",
            set(&["rgba8_ok", "bcn_native_count", "bcn_sw_fallback"]),
        ),
        (
            "tex.rt_linger",
            set(&["iterations", "bad_count", "rss_delta_mb"]),
        ),
        (
            "rg.coalesce",
            set(&[
                "rp_delta",
                "bar_full_delta",
                "bar_scoped_delta",
                "bar_kept_delta",
                "bar_keep_on",
                "pixel_ok",
            ]),
        ),
        (
            "perf.soak",
            set(&[
                "frames",
                "fps_avg",
                "cpu_frame_ms",
                "gpu_frame_ms",
                "rss_delta_mb",
                "warmup_rss_mb",
                "plateau_rss_mb",
                "slope_rss_mb",
                "timed_out",
            ]),
        ),
        (
            "fg.chain_smoke",
            set(&[
                "native_tested",
                "dummy_ok",
                "slabs",
                "pcache_hits",
                "rebuild_fail",
                "rss_delta_mb",
                "plateau_rss_mb",
                "slope_rss_mb",
            ]),
        ),
        (
            "gfx.clear.readback",
            set(&["full_px_diff", "scissor_px_diff", "readback_ok"]),
        ),
    ]
    .into_iter()
    .collect();
    (keys, required)
}

#[test]
fn rp6_fixture_metrics_match_section_1_keys() {
    let repo = repo_root();
    let report = base_value(&repo);
    let (keys, required) = metric_sets();
    for result in report["results"].as_array().expect("results") {
        let sid = result["id"].as_str().expect("id");
        assert!(result.get("metrics").is_some(), "{}", sid);
        let metrics = result["metrics"].as_object().expect("metrics");
        let actual: HashSet<&str> = metrics.keys().map(String::as_str).collect();
        assert!(actual.is_subset(&keys[sid]), "{}", sid);
        assert!(required[sid].is_subset(&actual), "{}", sid);
    }
    assert_eq!(report["results"][0]["metrics"], json!({}));
    assert!(
        row(&rp6(&repo), "tex.rgba_bcn")["metrics"]
            .get("bc1_max_diff")
            .is_some()
    );
    let leak = row(&rp6(&repo), "mem.leak_10k")["metrics"].clone();
    assert_eq!(
        leak,
        json!({"cycles": 10000.0, "rss_delta_mb": 0.0, "placed_delta_b": 0.0})
    );
    let soak_report = rp6(&repo);
    let soak = &row(&soak_report, "perf.soak")["metrics"];
    assert_eq!(soak["frames"], json!(460.0));
    assert!((soak["fps_avg"].as_f64().expect("fps") - 153.07).abs() < 1e-9);
    assert!((soak["slope_rss_mb"].as_f64().expect("slope") - 0.172).abs() < 1e-9);
    assert_eq!(soak["timed_out"], json!(0.0));
    assert!(soak.get("temp_delta_c").is_none());
    let simulated = simulated_value(&repo);
    for result in simulated["results"].as_array().expect("results") {
        if result["id"] == "perf.soak" {
            assert!(result["metrics"].get("temp_delta_c").is_none());
        }
    }
}

#[test]
fn real_baseline_all_pass() {
    let repo = repo_root();
    let report = rp6(&repo);
    let verdicts = judge(&repo, &report, None, &KnownEntries::new());
    assert_eq!(
        verdicts
            .iter()
            .map(|row| row.verdict.as_str())
            .collect::<Vec<_>>(),
        vec!["PASS"; ALL_IDS.len()]
    );
    assert!(verdicts.iter().all(|row| row.reason == "status=PASS"));
}

#[test]
fn scenario_row_missing_from_older_baseline_is_not_new_fail() {
    let repo = repo_root();
    let current = rp6(&repo);
    let mut older = rp6(&repo);
    older.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .retain(|row| row["id"] != "gfx.clear.readback");
    let verdicts = by_id(&judge(&repo, &current, Some(&older), &KnownEntries::new()));
    assert_eq!(verdicts["gfx.clear.readback"].verdict, "PASS");
    assert_eq!(verdicts["gfx.clear.readback"].reason, "status=PASS");
}

#[test]
fn pass_fallback_and_sim_marker() {
    let repo = repo_root();
    let report = simulated_report(&repo);
    let verdicts = judge(&repo, &report, None, &KnownEntries::new());
    assert_eq!(
        verdicts
            .iter()
            .map(|row| row.verdict.as_str())
            .collect::<Vec<_>>(),
        vec!["PASS"; ALL_IDS.len()]
    );
    let statuses: Vec<&str> = report
        .results()
        .iter()
        .map(|row| row["status"].as_str().expect("status"))
        .collect();
    let expected_statuses: Vec<&str> = report
        .results()
        .iter()
        .map(|row| match row["id"].as_str().expect("id") {
            "hal.probe" | "hal.adaptive" => "PASS",
            _ => "PASS-FALLBACK",
        })
        .collect();
    assert_eq!(statuses, expected_statuses);
    let text = format_text(&verdicts);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[2].contains("shadow [sim]"));
    assert!(lines[4].contains("bcn_transcode [sim]"));
    assert!(!lines[0].contains("[sim]"));
    assert!(lines[lines.len() - 1].starts_with("counts: "));
}

#[test]
fn new_fail_device_fail_with_budgets_met() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    {
        let target = row_mut(&mut report, "rg.coalesce");
        target["status"] = json!("FAIL");
        target["detail"] = json!("ok=0 px=ff00ff00");
    }
    let verdicts = by_id(&judge(&repo, &report, None, &KnownEntries::new()));
    assert_eq!(verdicts["rg.coalesce"].verdict, "NEW-FAIL");
    assert!(verdicts["rg.coalesce"].reason.contains("status=FAIL"));
    assert_eq!(verdicts["hal.probe"].verdict, "PASS");
}

#[test]
fn new_fail_budget_broken_even_when_device_passed() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    row_mut(&mut report, "mem.leak_10k")["metrics"]["rss_delta_mb"] = json!(5.1);
    let verdicts = by_id(&judge(&repo, &report, None, &KnownEntries::new()));
    assert_eq!(verdicts["mem.leak_10k"].verdict, "NEW-FAIL");
    assert!(
        verdicts["mem.leak_10k"]
            .reason
            .contains("rss_delta_mb=5.10 > max 4.0")
    );
    row_mut(&mut report, "mem.leak_10k")["metrics"]["rss_delta_mb"] = json!(4.0);
    assert_eq!(
        by_id(&judge(&repo, &report, None, &KnownEntries::new()))["mem.leak_10k"].verdict,
        "PASS"
    );
    row_mut(&mut report, "mem.leak_10k")["metrics"]["rss_delta_mb"] = json!(4.01);
    let result = by_id(&judge(&repo, &report, None, &KnownEntries::new()))["mem.leak_10k"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("rss_delta_mb=4.01 > max 4.0"));
}

#[test]
fn new_fail_missing_budgeted_metric() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    row_mut(&mut report, "mem.leak_10k")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("rss_delta_mb");
    let verdicts = by_id(&judge(&repo, &report, None, &KnownEntries::new()));
    assert_eq!(verdicts["mem.leak_10k"].verdict, "NEW-FAIL");
    assert_eq!(verdicts["mem.leak_10k"].reason, "rss_delta_mb missing");
}

#[test]
fn budget_eq_min_max_failures() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    row_mut(&mut report, "rg.coalesce")["metrics"]["pixel_ok"] = json!(0);
    let verdicts = by_id(&judge(&repo, &report, None, &KnownEntries::new()));
    assert_eq!(verdicts["rg.coalesce"].verdict, "NEW-FAIL");
    assert!(
        verdicts["rg.coalesce"]
            .reason
            .contains("pixel_ok=0 != eq 1")
    );
    row_mut(&mut report, "rg.coalesce")["metrics"]["pixel_ok"] = json!(2);
    let result = by_id(&judge(&repo, &report, None, &KnownEntries::new()))["rg.coalesce"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("pixel_ok=2 != eq 1"));
    row_mut(&mut report, "rg.coalesce")["metrics"]["pixel_ok"] = json!(1);
    row_mut(&mut report, "rg.coalesce")["metrics"]["bar_kept_delta"] = json!(4);
    let result = by_id(&judge(&repo, &report, None, &KnownEntries::new()))["rg.coalesce"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("bar_kept_delta=4 != eq 3"));
    row_mut(&mut report, "rg.coalesce")["metrics"]["bar_kept_delta"] = json!(3);
    row_mut(&mut report, "fg.chain_smoke")["metrics"]["slabs"] = json!(8);
    assert_eq!(
        by_id(&judge(&repo, &report, None, &KnownEntries::new()))["fg.chain_smoke"].verdict,
        "PASS"
    );
    row_mut(&mut report, "fg.chain_smoke")["metrics"]["slabs"] = json!(9);
    let result =
        by_id(&judge(&repo, &report, None, &KnownEntries::new()))["fg.chain_smoke"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("slabs=9 > max 8"));
    row_mut(&mut report, "fg.chain_smoke")["metrics"]["slabs"] = json!(1);
    assert_eq!(
        by_id(&judge(&repo, &report, None, &KnownEntries::new()))["fg.chain_smoke"].verdict,
        "PASS"
    );
    row_mut(&mut report, "fg.chain_smoke")["metrics"]["slabs"] = json!(0);
    let result =
        by_id(&judge(&repo, &report, None, &KnownEntries::new()))["fg.chain_smoke"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("slabs=0 < min 1"));
}

#[test]
fn when_rules_only_apply_when_condition_matches() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    {
        let metrics = row_mut(&mut report, "rg.coalesce")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.insert("bar_keep_on".into(), json!(0));
        metrics.insert("bar_kept_delta".into(), json!(99));
    }
    assert_eq!(
        by_id(&judge(&repo, &report, None, &KnownEntries::new()))["rg.coalesce"].verdict,
        "PASS"
    );
    {
        let metrics = row_mut(&mut report, "rg.coalesce")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.insert("bar_keep_on".into(), json!(1));
        metrics.insert("bar_kept_delta".into(), json!(2));
    }
    let result = by_id(&judge(&repo, &report, None, &KnownEntries::new()))["rg.coalesce"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("bar_kept_delta=2 != eq 3"));
    let mut report = rp6(&repo);
    row_mut(&mut report, "tex.rgba_bcn")["metrics"]["bcn_native_count"] = json!(3);
    row_mut(&mut report, "tex.rgba_bcn")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("bc1_max_diff");
    let result = by_id(&judge(&repo, &report, None, &KnownEntries::new()))["tex.rgba_bcn"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert_eq!(result.reason, "bc1_max_diff missing");
    row_mut(&mut report, "tex.rgba_bcn")["metrics"]["bc1_max_diff"] = json!(3);
    let result = by_id(&judge(&repo, &report, None, &KnownEntries::new()))["tex.rgba_bcn"].clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("bc1_max_diff=3 > max 2"));
}

#[test]
fn known_beats_new_fail() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    row_mut(&mut report, "mem.leak_10k")["metrics"]["rss_delta_mb"] = json!(5.1);
    let mut known = KnownEntries::new();
    known.insert(
        ("mem.leak_10k".into(), 1),
        known_entry(
            "mem.leak_10k",
            1,
            "FAIL",
            "https://example.invalid/1",
            "known leak",
        ),
    );
    let verdicts = by_id(&judge(&repo, &report, None, &known));
    assert_eq!(verdicts["mem.leak_10k"].verdict, "KNOWN");
    assert!(
        verdicts["mem.leak_10k"]
            .reason
            .contains("rss_delta_mb=5.10 > max 4.0")
    );
    assert!(
        verdicts["mem.leak_10k"]
            .reason
            .contains("https://example.invalid/1")
    );
}

#[test]
fn known_version_must_match() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    row_mut(&mut report, "rg.coalesce")["status"] = json!("FAIL");
    let mut known = KnownEntries::new();
    known.insert(
        ("rg.coalesce".into(), 2),
        known_entry("rg.coalesce", 2, "FAIL", "-", "old version"),
    );
    assert_eq!(
        by_id(&judge(&repo, &report, None, &known))["rg.coalesce"].verdict,
        "NEW-FAIL"
    );
}

#[test]
fn fixed_from_known_fail_and_known_skip() {
    let repo = repo_root();
    let mut known = KnownEntries::new();
    known.insert(
        ("hal.probe".into(), 1),
        known_entry("hal.probe", 1, "FAIL", "-", "was failing"),
    );
    known.insert(
        ("mem.alias".into(), 1),
        known_entry("mem.alias", 1, "SKIP", "-", "was skipped"),
    );
    let verdicts = by_id(&judge(&repo, &rp6(&repo), None, &known));
    assert_eq!(verdicts["hal.probe"].verdict, "FIXED");
    assert_eq!(verdicts["mem.alias"].verdict, "FIXED");
    assert_eq!(verdicts["mem.leak_10k"].verdict, "PASS");
}

#[test]
fn known_fail_still_failing_is_known_not_fixed() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    row_mut(&mut report, "hal.probe")["status"] = json!("FAIL");
    let mut known = KnownEntries::new();
    known.insert(
        ("hal.probe".into(), 1),
        known_entry("hal.probe", 1, "FAIL", "-", ""),
    );
    assert_eq!(
        by_id(&judge(&repo, &report, None, &known))["hal.probe"].verdict,
        "KNOWN"
    );
}

#[test]
fn new_skip_after_baseline_pass() {
    let repo = repo_root();
    let current = report_from_value(skip_after_pass_value(&repo));
    let baseline = rp6(&repo);
    let verdicts = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &KnownEntries::new(),
    ));
    assert_eq!(verdicts["tex.rgba_bcn"].verdict, "NEW-SKIP");
    assert_eq!(
        verdicts["tex.rgba_bcn"].reason,
        "baseline was PASS, now SKIP"
    );
    assert_eq!(verdicts["hal.probe"].verdict, "PASS");
}

#[test]
fn skip_cases() {
    let repo = repo_root();
    let current = report_from_value(skip_after_pass_value(&repo));
    assert_eq!(
        by_id(&judge(&repo, &current, None, &KnownEntries::new()))["tex.rgba_bcn"].verdict,
        "SKIP"
    );
    assert_eq!(
        by_id(&judge(
            &repo,
            &current,
            Some(&current),
            &KnownEntries::new()
        ))["tex.rgba_bcn"]
            .verdict,
        "SKIP"
    );
    let mut known = KnownEntries::new();
    known.insert(
        ("tex.rgba_bcn".into(), 1),
        known_entry("tex.rgba_bcn", 1, "SKIP", "-", ""),
    );
    let baseline = rp6(&repo);
    assert_eq!(
        by_id(&judge(&repo, &current, Some(&baseline), &known))["tex.rgba_bcn"].verdict,
        "SKIP"
    );
    let mut baseline = rp6(&repo);
    row_mut(&mut baseline, "tex.rgba_bcn")["status"] = json!("FAIL");
    assert_eq!(
        by_id(&judge(
            &repo,
            &current,
            Some(&baseline),
            &KnownEntries::new()
        ))["tex.rgba_bcn"]
            .verdict,
        "SKIP"
    );
}

#[test]
fn skip_rows_are_never_budget_judged() {
    let repo = repo_root();
    let mut report = rp6(&repo);
    {
        let target = row_mut(&mut report, "mem.leak_10k");
        target["status"] = json!("SKIP");
        target["metrics"] = json!({});
    }
    assert_eq!(
        by_id(&judge(&repo, &report, None, &KnownEntries::new()))["mem.leak_10k"].verdict,
        "SKIP"
    );
}

#[test]
fn regression_fps_down_20_percent() {
    let repo = repo_root();
    let baseline = rp6(&repo);
    let base_fps = row(&baseline, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("base fps");
    let down = (base_fps * 0.8 * 1000.0).round() / 1000.0;
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(down);
    let verdicts = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &KnownEntries::new(),
    ));
    assert_eq!(verdicts["perf.soak"].verdict, "REGRESSION");
    assert!(
        verdicts["perf.soak"]
            .reason
            .contains(&format!("fps_avg={:.2}", down))
    );
    assert!(verdicts["perf.soak"].reason.contains("20.00% worse"));
    assert!(verdicts["perf.soak"].reason.contains("baseline spread"));
}

#[test]
fn regression_boundary_and_lower_better() {
    let repo = repo_root();
    let baseline = rp6(&repo);
    let base_fps = row(&baseline, "perf.soak")["metrics"]["fps_avg"]
        .as_f64()
        .expect("base fps");
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(base_fps * 0.92);
    assert_eq!(
        by_id(&judge(
            &repo,
            &current,
            Some(&baseline),
            &KnownEntries::new()
        ))["perf.soak"]
            .verdict,
        "PASS"
    );
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(base_fps * 0.8);
    assert_eq!(
        by_id(&judge(
            &repo,
            &current,
            Some(&baseline),
            &KnownEntries::new()
        ))["perf.soak"]
            .verdict,
        "REGRESSION"
    );
    let base_cpu = row(&baseline, "perf.soak")["metrics"]["cpu_frame_ms"]
        .as_f64()
        .expect("base cpu");
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]["cpu_frame_ms"] = json!(base_cpu * 1.14);
    assert_eq!(
        by_id(&judge(
            &repo,
            &current,
            Some(&baseline),
            &KnownEntries::new()
        ))["perf.soak"]
            .verdict,
        "PASS"
    );
    row_mut(&mut current, "perf.soak")["metrics"]["cpu_frame_ms"] = json!(base_cpu * 1.4);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&baseline),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(result.reason.contains("cpu_frame_ms="));
}

#[test]
fn budget_failure_beats_regression() {
    let repo = repo_root();
    let mut current = rp6(&repo);
    {
        let metrics = row_mut(&mut current, "perf.soak")["metrics"]
            .as_object_mut()
            .expect("metrics");
        metrics.insert("fps_avg".into(), json!(100.176));
        metrics.insert("slope_rss_mb".into(), json!(3.0));
    }
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&rp6(&repo)),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "NEW-FAIL");
    assert!(result.reason.contains("slope_rss_mb=3.00 > max 2.0"));
    assert!(!result.reason.contains("fps_avg"));
}

#[test]
fn known_fail_passing_beats_regression() {
    let repo = repo_root();
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(100.176);
    let mut known = KnownEntries::new();
    known.insert(
        ("perf.soak".into(), 1),
        known_entry("perf.soak", 1, "FAIL", "-", ""),
    );
    assert_eq!(
        by_id(&judge(&repo, &current, Some(&rp6(&repo)), &known))["perf.soak"].verdict,
        "FIXED"
    );
}

#[test]
fn missing_tracked_metric_is_skipped_with_note() {
    let repo = repo_root();
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("fps_avg");
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&rp6(&repo)),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "PASS");
    assert!(
        result
            .reason
            .contains("tracked fps_avg skipped: missing metric")
    );
    let mut baseline = rp6(&repo);
    row_mut(&mut baseline, "perf.soak")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("cpu_frame_ms");
    let result = by_id(&judge(
        &repo,
        &rp6(&repo),
        Some(&baseline),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "PASS");
    assert!(
        result
            .reason
            .contains("tracked cpu_frame_ms skipped: missing metric")
    );
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("cpu_frame_ms");
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(100.176);
    let result = by_id(&judge(
        &repo,
        &current,
        Some(&rp6(&repo)),
        &KnownEntries::new(),
    ))["perf.soak"]
        .clone();
    assert_eq!(result.verdict, "REGRESSION");
    assert!(result.reason.contains("fps_avg=100.18"));
    assert!(
        result
            .reason
            .contains("tracked cpu_frame_ms skipped: missing metric")
    );
}

#[test]
fn device_key_rule() {
    let repo = repo_root();
    assert_eq!(device_key(&rp6(&repo)).expect("key"), "qualcommstock");
    let simulated = simulated_report(&repo);
    assert_eq!(device_key(&simulated).expect("key"), "qualcommstock-sim");
    let mut fallback = rp6(&repo);
    fallback.value_mut()["driver_profile"] = json!({});
    assert_eq!(device_key(&fallback).expect("key"), "qualcommstock");
    let mut fallback = rp6(&repo);
    fallback
        .value_mut()
        .as_object_mut()
        .expect("obj")
        .remove("driver_profile");
    fallback.value_mut()["device"]
        .as_object_mut()
        .expect("device")
        .remove("selected_backend");
    assert_eq!(device_key(&fallback).expect("key"), "unknown");
    let mut only_one = rp6(&repo);
    row_mut(&mut only_one, "hal.probe")["simulated"] = json!(true);
    assert_eq!(device_key(&only_one).expect("key"), "qualcommstock-sim");
}

fn desktop_value(repo: &Path) -> Value {
    let mut value = base_value(repo);
    value["platform"] = json!("desktop");
    value["vulkan_impl"] = json!("software:llvmpipe");
    value["device"]["gpu_renderer"] = json!("llvmpipe (LLVM 20.1.2, 256 bits)");
    value["device"]["driver_name"] = json!("llvmpipe");
    value["device"]["selected_backend"] = json!("GenericFallback");
    value
}

#[test]
fn desktop_device_key_is_derived_from_vulkan_device() {
    let repo = repo_root();
    let desktop = report_from_value(desktop_value(&repo));
    assert!(desktop.is_desktop());
    assert_eq!(device_key(&desktop).expect("key"), "llvmpipe");
    let mut lavapipe = desktop_value(&repo);
    lavapipe["device"]["gpu_renderer"] = json!("Vulkan lavapipe");
    lavapipe["device"]["driver_name"] = json!("lavapipe");
    lavapipe["driver_profile"]["gpu_name"] = json!("lavapipe");
    assert_eq!(
        device_key(&report_from_value(lavapipe)).expect("key"),
        "lavapipe"
    );
    let mut simulated = desktop_value(&repo);
    simulated["results"][0]["simulated"] = json!(true);
    assert_eq!(
        device_key(&report_from_value(simulated)).expect("key"),
        "llvmpipe-sim"
    );
    let mut other = desktop_value(&repo);
    other["device"]["gpu_renderer"] = json!("Acme Software GPU (v2)");
    other["device"]["driver_name"] = json!("Acme Software GPU");
    other["driver_profile"]["gpu_name"] = json!("Acme Software GPU");
    other["driver_profile"]["driver_name"] = json!("Acme Software GPU");
    other["driver_profile"]["driver_info"] = json!("Acme driver");
    other["device"]
        .as_object_mut()
        .expect("device")
        .remove("gpu_renderer");
    other["device"]
        .as_object_mut()
        .expect("device")
        .remove("driver_name");
    other["driver_profile"]
        .as_object_mut()
        .expect("profile")
        .remove("gpu_name");
    other["driver_profile"]
        .as_object_mut()
        .expect("profile")
        .remove("driver_name");
    other["driver_profile"]
        .as_object_mut()
        .expect("profile")
        .remove("driver_info");
    let err = device_key(&report_from_value(other)).expect_err("no vulkan device name");
    assert!(err.to_string().contains("no Vulkan device name"), "{err}");
}

#[test]
fn desktop_and_device_baselines_never_mix_both_directions() {
    let repo = repo_root();
    let temp = TempDir::new("desktop-baseline-mix");
    let desktop_path = temp.path().join("desktop.json");
    write_json(&desktop_path, &desktop_value(&repo));
    let device_path = path_string(&common::baseline_path(&repo, "qualcommstock"));
    let desktop_text = path_string(&desktop_path);

    let desktop_vs_device = run_cli(&[
        "compare".into(),
        desktop_text.clone(),
        "--baseline".into(),
        device_path.clone(),
    ]);
    assert_eq!(desktop_vs_device.code, 2);
    assert!(
        desktop_vs_device
            .stderr
            .contains("desktop/software reports are correctness-only"),
        "{}",
        desktop_vs_device.stderr
    );
    assert!(desktop_vs_device.stderr.contains("platform mismatch"));
    assert!(desktop_vs_device.stdout.is_empty());

    let device_vs_desktop = run_cli(&[
        "compare".into(),
        device_path.clone(),
        "--baseline".into(),
        desktop_text.clone(),
    ]);
    assert_eq!(device_vs_desktop.code, 2);
    assert!(device_vs_desktop.stderr.contains("platform mismatch"));
    assert!(device_vs_desktop.stdout.is_empty());

    let judge_run = run_cli(&[
        "judge-run".into(),
        desktop_text.clone(),
        "--baseline".into(),
        device_path.clone(),
    ]);
    assert_eq!(judge_run.code, 2);
    assert!(judge_run.stderr.contains("platform mismatch"));

    let reverse_judge_run = run_cli(&[
        "judge-run".into(),
        device_path.clone(),
        "--baseline".into(),
        desktop_text.clone(),
    ]);
    assert_eq!(reverse_judge_run.code, 2);
    assert!(reverse_judge_run.stderr.contains("platform mismatch"));
    assert!(reverse_judge_run.stdout.is_empty());

    let device_path_text = path_string(&common::baseline_path(&repo, "qualcommstock"));
    let raw_desktop_combined_device = run_cli(&[
        "judge-run".into(),
        desktop_text,
        "--combined".into(),
        device_path_text,
    ]);
    assert_eq!(raw_desktop_combined_device.code, 2);
    assert!(
        raw_desktop_combined_device
            .stderr
            .contains("cannot judge-run desktop/software report"),
        "{}",
        raw_desktop_combined_device.stderr
    );
    assert!(raw_desktop_combined_device.stdout.is_empty());
}

#[test]
fn rejudge_and_combine_refuse_mixed_desktop_and_device_reports() {
    let repo = repo_root();
    let temp = TempDir::new("desktop-mix");
    let desktop_path = temp.path().join("desktop.json");
    write_json(&desktop_path, &desktop_value(&repo));
    let device_path = temp.path().join("device.json");
    write_json(&device_path, &base_value(&repo));
    let desktop = path_string(&desktop_path);
    let device = path_string(&device_path);

    let rejudge = run_cli(&["rejudge".into(), desktop.clone(), device.clone()]);
    assert_eq!(rejudge.code, 2);
    assert!(
        rejudge
            .stderr
            .contains("cannot rejudge desktop/software report"),
        "{}",
        rejudge.stderr
    );

    let combine = run_cli(&["combine".into(), desktop.clone(), device]);
    assert_eq!(combine.code, 2);
    assert!(
        combine
            .stderr
            .contains("cannot combine desktop/software report"),
        "{}",
        combine.stderr
    );
}

#[test]
fn combine_refuses_writing_desktop_report_into_device_baselines() {
    let repo = repo_root();
    let temp = TempDir::new("desktop-baseline-write");
    let desktop_path = temp.path().join("desktop.json");
    write_json(&desktop_path, &desktop_value(&repo));
    let baseline_dir = temp
        .path()
        .join("tests")
        .join("conformance")
        .join("baselines");
    fs::create_dir_all(&baseline_dir).expect("baseline dir");
    let output = baseline_dir.join("llvmpipe.json");
    let proc = run_cli(&[
        "combine".into(),
        path_string(&desktop_path),
        "--output".into(),
        path_string(&output),
    ]);
    assert_eq!(proc.code, 2);
    assert!(
        proc.stderr.contains("device baseline path"),
        "{}",
        proc.stderr
    );
    assert!(!output.exists());

    // Relative path from the baselines directory, as typed in the review.
    let relative = run_cli_in(
        &baseline_dir,
        &[
            "combine".into(),
            path_string(&desktop_path),
            "--output".into(),
            "llvmpipe-relative.json".into(),
        ],
    );
    assert_eq!(relative.code, 2);
    assert!(
        relative.stderr.contains("device baseline path"),
        "{}",
        relative.stderr
    );
    assert!(!baseline_dir.join("llvmpipe-relative.json").exists());

    // Relative path with `tests/conformance/baselines` from the temp root.
    let nested_relative = std::path::Path::new("tests")
        .join("conformance")
        .join("baselines")
        .join("llvmpipe-nested.json");
    let relative_nested = run_cli_in(
        temp.path(),
        &[
            "combine".into(),
            path_string(&desktop_path),
            "--output".into(),
            path_string(&nested_relative),
        ],
    );
    assert_eq!(relative_nested.code, 2);
    assert!(
        relative_nested.stderr.contains("device baseline path"),
        "{}",
        relative_nested.stderr
    );
    assert!(!baseline_dir.join("llvmpipe-nested.json").exists());

    // tests/testlab is also a device-report path.
    let testlab_dir = temp.path().join("tests").join("testlab");
    fs::create_dir_all(&testlab_dir).expect("testlab dir");
    let testlab_output = testlab_dir.join("llvmpipe.json");
    let in_testlab = run_cli(&[
        "combine".into(),
        path_string(&desktop_path),
        "--output".into(),
        path_string(&testlab_output),
    ]);
    assert_eq!(in_testlab.code, 2);
    assert!(
        in_testlab.stderr.contains("device baseline path"),
        "{}",
        in_testlab.stderr
    );
    assert!(!testlab_output.exists());
}

#[cfg(unix)]
#[test]
fn combine_refuses_symlinked_output_paths_into_device_baselines() {
    let repo = repo_root();
    let temp = TempDir::new("desktop-baseline-write-symlinks");
    let desktop_path = temp.path().join("desktop.json");
    write_json(&desktop_path, &desktop_value(&repo));
    let baseline_dir = temp
        .path()
        .join("tests")
        .join("conformance")
        .join("baselines");
    fs::create_dir_all(&baseline_dir).expect("baseline dir");

    // A symlinked parent directory resolves into the baselines directory.
    let symlink_dir = temp.path().join("bl");
    std::os::unix::fs::symlink(&baseline_dir, &symlink_dir).expect("symlink baselines dir");
    let via_symlink = run_cli(&[
        "combine".into(),
        path_string(&desktop_path),
        "--output".into(),
        path_string(&symlink_dir.join("llvmpipe.json")),
    ]);
    assert_eq!(via_symlink.code, 2);
    assert!(
        via_symlink.stderr.contains("device baseline path"),
        "{}",
        via_symlink.stderr
    );
    assert!(!baseline_dir.join("llvmpipe.json").exists());

    // A symlinked output file resolves to the existing baseline file.
    let existing = common::live_baseline_path(&repo, "qualcommstock");
    let symlink_file = temp.path().join("link.json");
    std::os::unix::fs::symlink(&existing, &symlink_file).expect("symlink baseline file");
    let via_file_symlink = run_cli(&[
        "combine".into(),
        path_string(&desktop_path),
        "--output".into(),
        path_string(&symlink_file),
    ]);
    assert_eq!(via_file_symlink.code, 2);
    assert!(
        via_file_symlink.stderr.contains("device baseline path"),
        "{}",
        via_file_symlink.stderr
    );

    // A dangling symlink to a not-yet-existing baseline file still resolves
    // into the baselines directory.
    let dangling_target = baseline_dir.join("llvmpipe-dangling.json");
    let dangling = temp.path().join("dangling.json");
    std::os::unix::fs::symlink(&dangling_target, &dangling).expect("dangling baseline symlink");
    let via_dangling = run_cli(&[
        "combine".into(),
        path_string(&desktop_path),
        "--output".into(),
        path_string(&dangling),
    ]);
    assert_eq!(via_dangling.code, 2);
    assert!(
        via_dangling.stderr.contains("device baseline path"),
        "{}",
        via_dangling.stderr
    );
    assert!(!dangling_target.exists());
}

#[cfg(not(unix))]
#[test]
#[ignore = "symlink tests require a Unix host"]
fn combine_refuses_symlinked_output_paths_into_device_baselines() {}

#[test]
fn comma_only_report_filter_is_rejected() {
    let repo = repo_root();
    let temp = TempDir::new("comma-filter");
    let mut value = base_value(&repo);
    value["filter"] = json!(" , ");
    let path = temp.path().join("comma.json");
    write_json(&path, &value);
    let proc = run_cli(&["rejudge".into(), path_string(&path)]);
    assert_eq!(proc.code, 2);
    assert!(
        proc.stderr.contains("has no scenario prefixes"),
        "{}",
        proc.stderr
    );
}

#[test]
fn rejudge_fixture_matrix() {
    let repo = repo_root();
    let temp = TempDir::new("rejudge-variants");
    let total = common::scenario_count(&repo);
    type FixtureCase<'a> = (&'a str, i32, &'a [(&'a str, usize)]);
    let cases: [FixtureCase; 7] = [
        ("rp6-qualcommstock.json", 0, &[]),
        ("rp6-budget-broken.json", 1, &[("NEW-FAIL", 1)]),
        ("rp6-device-fail.json", 1, &[("NEW-FAIL", 1)]),
        ("rp6-missing-metric.json", 1, &[("NEW-FAIL", 1)]),
        ("rp6-skip-after-pass.json", 0, &[("SKIP", 1)]),
        ("rp6-fps-down-20.json", 0, &[]),
        ("rp6-simulated.json", 0, &[]),
    ];
    for (name, expected_code, counts) in cases {
        let path = write_variant(&temp, &repo, name);
        let result = run_cli(&["rejudge".into(), path]);
        assert_eq!(result.code, expected_code, "{}: {}", name, result.stderr);
        let mut verdicts: HashMap<String, usize> = HashMap::new();
        let lines: Vec<&str> = result.stdout.lines().collect();
        for line in &lines[..lines.len().saturating_sub(1)] {
            let verdict = line.split("  ").next().expect("verdict");
            *verdicts.entry(verdict.to_string()).or_insert(0) += 1;
        }
        let mut expected: HashMap<String, usize> = counts
            .iter()
            .map(|(verdict, count)| (verdict.to_string(), *count))
            .collect();
        let non_pass: usize = expected.values().sum();
        expected.insert("PASS".to_string(), total - non_pass);
        assert_eq!(verdicts, expected, "{}", name);
    }
}

#[test]
fn committed_baselines_cover_registry_scenarios() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    // A scenario marked `new = true` may be absent from a baseline (a baseline that has it makes it
    // required), so only the other scenarios must be there, in registry order.
    let required: Vec<&str> = scenarios
        .iter()
        .filter(|(_, scenario)| !scenario.new)
        .map(|(id, _)| id)
        .collect();
    let registry: Vec<&str> = scenarios.ids().collect();
    for key in ["qualcommstock", "qualcommstock-sim"] {
        let report =
            Report::load(&common::live_baseline_path(&repo, key)).expect("live baseline loads");
        let actual: Vec<&str> = report
            .results()
            .iter()
            .map(|row| row["id"].as_str().expect("id"))
            .collect();
        let in_registry_order: Vec<&str> = registry
            .iter()
            .copied()
            .filter(|id| actual.contains(id))
            .collect();
        assert_eq!(
            actual, in_registry_order,
            "{key}: unknown id or out of order"
        );
        for id in &required {
            assert!(actual.contains(id), "{key}: missing scenario {id}");
        }
    }
}

#[test]
fn rejudge_proof_commands() {
    let repo = repo_root();
    let temp = TempDir::new("proof");
    let base = write_variant(&temp, &repo, "rp6-qualcommstock.json");
    let proc = run_cli(&["rejudge".into(), base]);
    assert_eq!(proc.code, 0);
    assert_eq!(
        proc.stdout.matches("PASS  ").count(),
        common::scenario_count(&repo)
    );
    assert_eq!(proc.stderr, "");
    let broken = run_cli(&[
        "rejudge".into(),
        write_variant(&temp, &repo, "rp6-budget-broken.json"),
    ]);
    assert_eq!(broken.code, 1);
    assert!(broken.stdout.contains("NEW-FAIL  mem.leak_10k"));
    assert!(broken.stdout.contains("rss_delta_mb=5.10 > max 4.0"));
    let temp = TempDir::new("garbage");
    let garbage = temp.path().join("garbage.json");
    write_text(&garbage, "not json\n");
    let bad = run_cli(&["rejudge".into(), path_string(&garbage)]);
    assert_eq!(bad.code, 2);
    assert!(bad.stderr.contains("invalid JSON"));
}

#[test]
fn compare_with_baseline_verdicts() {
    let repo = repo_root();
    let temp = TempDir::new("compare-verdicts");
    let base = write_variant(&temp, &repo, "rp6-qualcommstock.json");
    let skip_path = write_variant(&temp, &repo, "rp6-skip-after-pass.json");
    let skip = run_cli(&[
        "compare".into(),
        skip_path,
        "--baseline".into(),
        base.clone(),
    ]);
    assert_eq!(skip.code, 1);
    assert!(skip.stdout.contains("NEW-SKIP  tex.rgba_bcn"));
    let fps_path = write_variant(&temp, &repo, "rp6-fps-down-20.json");
    let fps = run_cli(&[
        "compare".into(),
        fps_path,
        "--baseline".into(),
        base.clone(),
    ]);
    assert_eq!(fps.code, 1);
    assert!(fps.stdout.contains("REGRESSION  perf.soak"));
    let same = run_cli(&[
        "compare".into(),
        base.clone(),
        "--baseline".into(),
        base.clone(),
    ]);
    assert_eq!(same.code, 0);
    let total = common::scenario_count(&repo);
    assert_eq!(same.stdout.matches("PASS  ").count(), total);
    let no_baseline = run_cli(&["compare".into(), base]);
    assert_eq!(no_baseline.code, 0);
    assert_eq!(no_baseline.stdout.matches("PASS  ").count(), total);
}

#[test]
fn missing_tracked_metric_note_in_compare() {
    let repo = repo_root();
    let temp = TempDir::new("no-fps");
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]
        .as_object_mut()
        .expect("metrics")
        .remove("fps_avg");
    let path = temp.path().join("no-fps.json");
    write_json(&path, current.value());
    let proc = run_cli(&[
        "compare".into(),
        path_string(&path),
        "--baseline".into(),
        path_string(&common::baseline_path(&repo, "qualcommstock")),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(
        proc.stdout
            .contains("tracked fps_avg skipped: missing metric")
    );
}

#[test]
fn known_fixture_directories() {
    let repo = repo_root();
    let temp = TempDir::new("known-dirs");
    let fixtures = common::conformance_dir(&repo).join("fixtures");
    let known = run_cli(&[
        "rejudge".into(),
        write_variant(&temp, &repo, "rp6-device-fail.json"),
        "--known-dir".into(),
        path_string(&fixtures.join("known-failure")),
    ]);
    assert_eq!(known.code, 0);
    assert!(known.stdout.contains("KNOWN  rg.coalesce"));
    let fixed = run_cli(&[
        "rejudge".into(),
        write_variant(&temp, &repo, "rp6-qualcommstock.json"),
        "--known-dir".into(),
        path_string(&fixtures.join("known-fixed")),
    ]);
    assert_eq!(fixed.code, 0);
    assert_eq!(fixed.stdout.matches("FIXED  ").count(), 2);
    let base = write_variant(&temp, &repo, "rp6-qualcommstock.json");
    let skip_known = run_cli(&[
        "compare".into(),
        write_variant(&temp, &repo, "rp6-skip-after-pass.json"),
        "--baseline".into(),
        base,
        "--known-dir".into(),
        path_string(&fixtures.join("known-skip")),
    ]);
    assert_eq!(skip_known.code, 0);
    assert!(skip_known.stdout.contains("SKIP  tex.rgba_bcn"));
    assert!(!skip_known.stdout.contains("NEW-SKIP  tex.rgba_bcn"));
}

#[test]
fn simulated_vs_real_baseline_is_exit_2() {
    let repo = repo_root();
    let sim = path_string(&common::baseline_path(&repo, "qualcommstock-sim"));
    let real = path_string(&common::baseline_path(&repo, "qualcommstock"));
    let proc = run_cli(&[
        "compare".into(),
        sim.clone(),
        "--baseline".into(),
        real.clone(),
    ]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("device_key mismatch"));
    assert!(proc.stderr.contains("qualcommstock-sim"));
    assert!(proc.stderr.contains("qualcommstock"));
    let reverse = run_cli(&["compare".into(), real, "--baseline".into(), sim.clone()]);
    assert_eq!(reverse.code, 2);
    let same = run_cli(&["compare".into(), sim.clone(), "--baseline".into(), sim]);
    assert_eq!(same.code, 0);
    assert!(same.stdout.contains("[sim]"));
}

#[test]
fn json_output_is_a_list_of_verdict_objects() {
    let repo = repo_root();
    let temp = TempDir::new("json-output");
    let broken = write_variant(&temp, &repo, "rp6-budget-broken.json");
    let proc = run_cli(&["rejudge".into(), broken, "--json".into()]);
    assert_eq!(proc.code, 1);
    let data: Value = serde_json::from_str(&proc.stdout).expect("json");
    let items = data.as_array().expect("list");
    assert_eq!(items.len(), common::scenario_count(&repo));
    let first_keys: HashSet<&str> = items[0]
        .as_object()
        .expect("obj")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        first_keys,
        HashSet::from(["verdict", "id", "path", "simulated", "reason", "injected"])
    );
    assert_eq!(items[0]["injected"], Value::Null);
    let lookup: HashMap<&str, &Value> = items
        .iter()
        .map(|item| (item["id"].as_str().expect("id"), item))
        .collect();
    assert_eq!(lookup["mem.leak_10k"]["verdict"], "NEW-FAIL");
    assert_eq!(
        lookup["mem.leak_10k"]["reason"],
        "rss_delta_mb=5.10 > max 4.0"
    );
    assert_eq!(lookup["hal.probe"]["verdict"], "PASS");
    let fps_path = write_variant(&temp, &repo, "rp6-fps-down-20.json");
    let compare = run_cli(&[
        "compare".into(),
        fps_path,
        "--baseline".into(),
        write_variant(&temp, &repo, "rp6-qualcommstock.json"),
        "--json".into(),
    ]);
    assert_eq!(compare.code, 1);
    let data: Value = serde_json::from_str(&compare.stdout).expect("json");
    let lookup: HashMap<&str, &Value> = data
        .as_array()
        .expect("list")
        .iter()
        .map(|item| (item["id"].as_str().expect("id"), item))
        .collect();
    assert_eq!(lookup["perf.soak"]["verdict"], "REGRESSION");
}

#[test]
fn unknown_scenario_is_warning_only() {
    let repo = repo_root();
    let temp = TempDir::new("unknown");
    let mut report = rp6(&repo);
    report.value_mut()["results"]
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
    let path = temp.path().join("report.json");
    write_json(&path, report.value());
    let proc = run_cli(&["rejudge".into(), path_string(&path)]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains("future.scenario"));
    assert!(proc.stderr.contains("warning"));
    assert!(proc.stderr.contains("unknown scenario id"));
    report.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .last_mut()
        .expect("row")["status"] = json!("FAIL");
    write_json(&path, report.value());
    let failed = run_cli(&["rejudge".into(), path_string(&path)]);
    assert_eq!(failed.code, 1);
    assert!(failed.stdout.contains("NEW-FAIL  future.scenario"));
}

#[test]
fn missing_scenarios_are_new_fail_unless_filtered() {
    let repo = repo_root();
    let temp = TempDir::new("missing-scenarios");
    let mut missing = rp6(&repo);
    missing.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .retain(|row| row["id"] != "mem.alias");
    let missing_path = temp.path().join("missing.json");
    write_json(&missing_path, missing.value());
    let failed = run_cli(&["rejudge".into(), path_string(&missing_path)]);
    assert_eq!(failed.code, 1, "{}", failed.stderr);
    assert!(
        failed
            .stdout
            .contains("NEW-FAIL  mem.alias  -  scenario missing from report")
    );
    let missing_count = common::scenario_count(&repo) - missing.results().len();
    assert!(
        failed
            .stdout
            .contains(&format!("NEW-FAIL={}", missing_count))
    );
    let missing_not_run = common::scenario_count(&repo) - missing.results().len() - missing_count;
    assert!(
        failed
            .stdout
            .contains(&format!("NOT-RUN={}", missing_not_run))
    );

    let mut filtered = rp6(&repo);
    filtered.value_mut()["filter"] = json!("hal");
    filtered.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .retain(|row| row["id"].as_str().is_some_and(|id| id.starts_with("hal")));
    let filtered_path = temp.path().join("filtered.json");
    write_json(&filtered_path, filtered.value());
    let not_run = run_cli(&["rejudge".into(), path_string(&filtered_path)]);
    assert_eq!(not_run.code, 0, "{}", not_run.stderr);
    assert!(
        not_run
            .stdout
            .contains("NOT-RUN  mem.alias  -  filtered out by filter \"hal\"")
    );
    assert!(!not_run.stdout.contains("NEW-FAIL  "));
    let filtered_pass = filtered.results().len();
    assert!(not_run.stdout.contains(&format!("PASS={}", filtered_pass)));
    let not_run_count = common::scenario_count(&repo) - filtered_pass;
    assert!(
        not_run
            .stdout
            .contains(&format!("NOT-RUN={}", not_run_count))
    );

    let mut listed = rp6(&repo);
    listed.value_mut()["filter"] = json!("hal.probe, hal.adaptive, mem.alias");
    listed.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .retain(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| matches!(id, "hal.probe" | "hal.adaptive" | "mem.alias"))
        });
    let listed_path = temp.path().join("filtered-list.json");
    write_json(&listed_path, listed.value());
    let listed_proc = run_cli(&["rejudge".into(), path_string(&listed_path)]);
    assert_eq!(listed_proc.code, 0, "{}", listed_proc.stderr);
    let listed_pass = listed.results().len();
    let listed_not_run = common::scenario_count(&repo) - listed_pass;
    assert!(
        listed_proc
            .stdout
            .contains(&format!("PASS={}", listed_pass))
    );
    assert!(
        listed_proc
            .stdout
            .contains(&format!("NOT-RUN={}", listed_not_run))
    );

    let mut partial = rp6(&repo);
    partial.value_mut()["filter"] = json!("hal.probe, mem.alias");
    partial.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .retain(|row| row["id"] == "hal.probe");
    let partial_path = temp.path().join("filtered-list-partial.json");
    write_json(&partial_path, partial.value());
    let partial_proc = run_cli(&["rejudge".into(), path_string(&partial_path)]);
    assert_eq!(partial_proc.code, 2, "{}", partial_proc.stdout);
    assert!(partial_proc.stderr.contains("matched no scenarios"));
    assert!(partial_proc.stderr.contains("mem.alias"));

    let mut empty = rp6(&repo);
    empty.value_mut()["results"] = json!([]);
    let empty_path = temp.path().join("empty.json");
    write_json(&empty_path, empty.value());
    let empty_proc = run_cli(&["rejudge".into(), path_string(&empty_path)]);
    assert_eq!(empty_proc.code, 2, "{}", empty_proc.stdout);
    assert!(empty_proc.stderr.contains("report has no results"));

    let mut no_match = rp6(&repo);
    no_match.value_mut()["filter"] = json!("nothing");
    no_match.value_mut()["results"] = json!([]);
    let no_match_path = temp.path().join("no-match.json");
    write_json(&no_match_path, no_match.value());
    let no_match_proc = run_cli(&["rejudge".into(), path_string(&no_match_path)]);
    assert_eq!(no_match_proc.code, 2, "{}", no_match_proc.stdout);
    assert!(no_match_proc.stderr.contains("matched no scenarios"));

    let mut stale = rp6(&repo);
    stale.value_mut()["filter"] = json!("nothing");
    let stale_path = temp.path().join("stale-filter.json");
    write_json(&stale_path, stale.value());
    let stale_proc = run_cli(&["rejudge".into(), path_string(&stale_path)]);
    assert_eq!(stale_proc.code, 2, "{}", stale_proc.stdout);
    assert!(stale_proc.stderr.contains("matched no scenarios"));
}

#[test]
fn new_fail_takes_precedence_over_regression_q() {
    let repo = repo_root();
    let temp = TempDir::new("precedence");
    let baseline = rp6(&repo);
    let baseline_path = temp.path().join("baseline.json");
    write_json(&baseline_path, baseline.value());
    let mut current = rp6(&repo);
    row_mut(&mut current, "mem.leak_10k")["metrics"]["rss_delta_mb"] = json!(5.1);
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(100.176);
    let current_path = temp.path().join("current.json");
    write_json(&current_path, current.value());
    let proc = run_cli(&[
        "compare".into(),
        path_string(&current_path),
        "--baseline".into(),
        path_string(&baseline_path),
        "--single-run".into(),
    ]);
    assert_eq!(proc.code, 1, "{}", proc.stderr);
    assert!(proc.stdout.contains("NEW-FAIL  mem.leak_10k"));
    assert!(proc.stdout.contains("REGRESSION?  perf.soak"));
    let counts = proc.stdout.lines().last().expect("counts");
    assert!(counts.contains("NEW-FAIL=1"), "{}", counts);
    assert!(counts.contains("REGRESSION?=1"), "{}", counts);
}

#[test]
fn input_errors_exit_2() {
    let repo = repo_root();
    let temp = TempDir::new("input-errors");
    let base = temp.path();
    let base_report_path = write_variant(&temp, &repo, "rp6-qualcommstock.json");
    let missing = run_cli(&[
        "rejudge".into(),
        path_string(&base.join("does-not-exist.json")),
    ]);
    assert_eq!(missing.code, 2);
    assert!(missing.stderr.contains("cannot read report"));
    let mut wrong = rp6(&repo);
    wrong.value_mut()["format"] = json!("peanuts-conformance/1");
    let wrong_path = base.join("wrong.json");
    write_json(&wrong_path, wrong.value());
    let proc = run_cli(&["rejudge".into(), path_string(&wrong_path)]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("format"));
    let mut bad_metrics = rp6(&repo);
    row_mut(&mut bad_metrics, "hal.probe")["metrics"] = json!([]);
    let bad_metrics_path = base.join("bad-metrics.json");
    write_json(&bad_metrics_path, bad_metrics.value());
    let proc = run_cli(&["rejudge".into(), path_string(&bad_metrics_path)]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("metrics"));
    let bad_scenarios = base.join("bad.toml");
    write_text(&bad_scenarios, "schema = \"wrong\"\n");
    let proc = run_cli(&[
        "rejudge".into(),
        base_report_path.clone(),
        "--scenarios".into(),
        path_string(&bad_scenarios),
    ]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("schema"));
    let bad_known = base.join("known");
    fs::create_dir_all(&bad_known).expect("known dir");
    write_text(
        &bad_known.join("any.tsv"),
        "scenario_id\tversion\texpect\tissue\tnote\nhal.probe\t1\tMAYBE\t-\tbad expect\n",
    );
    let proc = run_cli(&[
        "rejudge".into(),
        base_report_path,
        "--known-dir".into(),
        path_string(&bad_known),
    ]);
    assert_eq!(proc.code, 2);
    assert!(proc.stderr.contains("expect"));
}

#[test]
fn known_device_file_override_and_sim_key() {
    let repo = repo_root();
    let temp = TempDir::new("known-override");
    let known = temp.path();
    let header = "scenario_id\tversion\texpect\tissue\tnote\n";
    write_text(
        &known.join("any.tsv"),
        &format!("{}{}", header, "rg.coalesce\t1\tFAIL\t-\tany\n"),
    );
    write_text(
        &known.join("qualcommstock.tsv"),
        &format!("{}{}", header, "rg.coalesce\t1\tSKIP\t-\tspecific\n"),
    );
    write_text(
        &known.join("qualcommstock-sim.tsv"),
        &format!("{}{}", header, "rg.coalesce\t1\tFAIL\t-\tsim specific\n"),
    );
    let device_fail_path = write_variant(&temp, &repo, "rp6-device-fail.json");
    let proc = run_cli(&[
        "rejudge".into(),
        device_fail_path,
        "--known-dir".into(),
        path_string(known),
    ]);
    assert_eq!(proc.code, 1);
    assert!(proc.stdout.contains("NEW-FAIL  rg.coalesce"));
    let mut sim = device_fail_value(&repo);
    for result in sim["results"].as_array_mut().expect("results") {
        result["simulated"] = json!(true);
        result["path"] = json!("shadow");
    }
    let sim_path = temp.path().join("sim.json");
    write_json(&sim_path, &sim);
    let proc = run_cli(&[
        "rejudge".into(),
        path_string(&sim_path),
        "--known-dir".into(),
        path_string(known),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert!(proc.stdout.contains("KNOWN  rg.coalesce"));
}

#[test]
fn known_file_requires_exactly_five_columns() {
    let repo = repo_root();
    let temp = TempDir::new("known-columns");
    let known = temp.path();
    let base_report_path = write_variant(&temp, &repo, "rp6-qualcommstock.json");
    let header = "scenario_id\tversion\texpect\tissue\tnote\n";
    for (row_text, cols) in [
        ("hal.probe\t1\tFAIL\t-\n", 4),
        ("hal.probe\t1\tFAIL\t-\tnote\textra\n", 6),
    ] {
        write_text(&known.join("any.tsv"), &format!("{}{}", header, row_text));
        let proc = run_cli(&[
            "rejudge".into(),
            base_report_path.clone(),
            "--known-dir".into(),
            path_string(known),
        ]);
        assert_eq!(proc.code, 2, "{}", proc.stderr);
        assert!(proc.stderr.contains("any.tsv:2"));
        assert!(
            proc.stderr
                .contains(&format!("expected 5 tab-separated columns, got {}", cols))
        );
    }
    write_text(
        &known.join("any.tsv"),
        &format!(
            "{}{}{}",
            header, "hal.probe\t1\tFAIL\t-\t\n", "mem.alias\t1\tFAIL\t-\t-\n"
        ),
    );
    let proc = run_cli(&[
        "rejudge".into(),
        base_report_path,
        "--known-dir".into(),
        path_string(known),
    ]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    assert_eq!(proc.stdout.matches("FIXED  ").count(), 2);
}

#[test]
fn real_run_fixture_agrees_with_device_status() {
    let repo = repo_root();
    let base = path_string(&common::baseline_path(&repo, "qualcommstock"));
    let proc = run_cli(&["rejudge".into(), base, "--json".into()]);
    assert_eq!(proc.code, 0, "{}", proc.stderr);
    let data: Value = serde_json::from_str(&proc.stdout).expect("json");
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
    let report = base_value(&repo);
    for result in report["results"].as_array().expect("results") {
        let sid = result["id"].as_str().expect("id");
        let status = result["status"].as_str().expect("status");
        let device_pass = status == "PASS" || status == "PASS-FALLBACK";
        assert_eq!(verdicts[sid] == "PASS", device_pass, "{}", sid);
        assert!(matches!(verdicts[sid], "PASS" | "NEW-FAIL"), "{}", sid);
    }
}

#[test]
fn fixture_matrix_is_exhaustive() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let variants = [
        base_value(&repo),
        budget_broken_value(&repo),
        device_fail_value(&repo),
        missing_metric_value(&repo),
        skip_after_pass_value(&repo),
        fps_down_20_value(&repo),
        simulated_value(&repo),
        legacy_value(&repo),
    ];
    for value in variants {
        let report = report_from_value(value);
        let options = JudgeOptions::default();
        let mut warnings = WarningSink::new();
        let verdicts = judge_report(
            &report,
            &scenarios,
            &KnownEntries::new(),
            None,
            &options,
            &mut warnings,
        );
        assert_eq!(
            verdicts
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ALL_IDS
        );
        assert!(
            verdicts
                .iter()
                .all(|row| conformance::VERDICTS.contains(&row.verdict.as_str()))
        );
    }
}

#[test]
fn scenarios_path_used_by_default_is_repo_file() {
    let repo = repo_root();
    assert!(scenarios_path(&repo).is_file());
    let _ = (known_dir(&repo), run_cli);
}

#[test]
fn state_gate_and_injected_normalization() {
    let repo = repo_root();
    let diffs = conformance::compare_device_states(
        Some(&json!({"performance_mode": 0, "charging": false})),
        Some(&json!({"performance_mode": 2, "charging": true})),
    );
    assert_eq!(diffs.len(), 2);
    assert_eq!(
        gate_state_diffs(&diffs),
        vec!["performance_mode baseline=2 current=0".to_string()]
    );
    assert!(gate_state_diffs(&["charging baseline=true current=false".to_string()]).is_empty());
    assert_eq!(state_injected(Some(&json!({"injected": " Slow "}))), "slow");
    assert_eq!(state_injected(Some(&json!({"injected": "  "}))), "");
    let report = rp6(&repo);
    assert_eq!(
        report_injected(&report, Some(&json!({"injected": "BCN"}))),
        "bcn"
    );
    assert_eq!(report_injected(&report, None), "");
}

#[test]
fn injected_labels_compare_rejudge_json_and_refusal() {
    let repo = repo_root();
    let temp = TempDir::new("injected");
    let baseline_path = temp.path().join("baseline.json");
    let baseline = rp6(&repo);
    write_json(&baseline_path, baseline.value());
    write_state_sidecar(
        &baseline_path,
        &json!({"performance_mode": 2, "charging": false}),
    )
    .expect("baseline state");
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(100.176);
    let injected_path = temp.path().join("injected.json");
    write_json(&injected_path, current.value());
    write_state_sidecar(
        &injected_path,
        &json!({"performance_mode": 2, "charging": false, "injected": " Slow "}),
    )
    .expect("injected state");

    let text = run_cli(&[
        "compare".into(),
        path_string(&injected_path),
        "--baseline".into(),
        path_string(&baseline_path),
    ]);
    assert_eq!(text.code, 1, "{}", text.stderr);
    assert!(
        text.stdout
            .contains("REGRESSION  perf.soak  aliased [injected=slow]")
    );
    for line in text.stdout.lines() {
        if line
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_uppercase())
        {
            assert!(line.contains("[injected=slow]"), "{}", line);
        }
    }
    let last = text.stdout.lines().last().expect("counts line");
    assert!(last.starts_with("counts: "));
    assert!(last.ends_with("[injected=slow]"));

    let json_out = run_cli(&[
        "compare".into(),
        path_string(&injected_path),
        "--baseline".into(),
        path_string(&baseline_path),
        "--json".into(),
    ]);
    assert_eq!(json_out.code, 1, "{}", json_out.stderr);
    let data: Value = serde_json::from_str(&json_out.stdout).expect("json");
    assert!(
        data.as_array()
            .expect("list")
            .iter()
            .all(|item| item["injected"] == "slow")
    );

    let refused = run_cli(&[
        "compare".into(),
        path_string(&baseline_path),
        "--baseline".into(),
        path_string(&injected_path),
    ]);
    assert_eq!(refused.code, 2);
    assert!(refused.stderr.contains("cannot be used as baselines"));
    assert!(refused.stdout.is_empty());

    let mut broken = rp6(&repo);
    row_mut(&mut broken, "mem.leak_10k")["metrics"]["rss_delta_mb"] = json!(5.1);
    let broken_path = temp.path().join("broken.json");
    write_json(&broken_path, broken.value());
    write_state_sidecar(
        &broken_path,
        &json!({"performance_mode": 2, "charging": false, "injected": "leak"}),
    )
    .expect("broken state");
    let rejudged = run_cli(&["rejudge".into(), path_string(&broken_path)]);
    assert_eq!(rejudged.code, 1, "{}", rejudged.stderr);
    assert!(rejudged.stdout.contains("NEW-FAIL  mem.leak_10k"));
    for line in rejudged.stdout.lines() {
        assert!(line.contains("[injected=leak]"), "{}", line);
    }

    let mut embedded = rp6(&repo);
    embedded.value_mut()["injected"] = json!(" BCN ");
    let embedded_path = temp.path().join("embedded.json");
    write_json(&embedded_path, embedded.value());
    let embedded_json = run_cli(&[
        "rejudge".into(),
        path_string(&embedded_path),
        "--json".into(),
    ]);
    assert_eq!(embedded_json.code, 0, "{}", embedded_json.stderr);
    let embedded_data: Value = serde_json::from_str(&embedded_json.stdout).expect("json");
    assert!(
        embedded_data
            .as_array()
            .expect("list")
            .iter()
            .all(|item| item["injected"] == "bcn")
    );
}

#[test]
fn single_run_flag_marks_tracked_regression_only() {
    let repo = repo_root();
    let temp = TempDir::new("single-run");
    let baseline_path = temp.path().join("baseline.json");
    write_json(&baseline_path, rp6(&repo).value());
    let mut current = rp6(&repo);
    row_mut(&mut current, "perf.soak")["metrics"]["fps_avg"] = json!(100.176);
    let current_path = temp.path().join("current.json");
    write_json(&current_path, current.value());

    let single = run_cli(&[
        "compare".into(),
        path_string(&current_path),
        "--baseline".into(),
        path_string(&baseline_path),
        "--single-run".into(),
    ]);
    assert_eq!(single.code, 2, "{}", single.stderr);
    assert!(single.stdout.contains("REGRESSION?  perf.soak"));
    assert!(
        single
            .stdout
            .contains("single run: rerun with --repeat 3 to confirm")
    );
    assert!(
        single
            .stdout
            .lines()
            .last()
            .expect("counts")
            .contains("REGRESSION?=1")
    );

    let plain = run_cli(&[
        "compare".into(),
        path_string(&current_path),
        "--baseline".into(),
        path_string(&baseline_path),
    ]);
    assert_eq!(plain.code, 1, "{}", plain.stderr);
    assert!(plain.stdout.contains("REGRESSION  perf.soak"));
    assert!(!plain.stdout.contains("single run:"));

    row_mut(&mut current, "perf.soak")["metrics"]["slope_rss_mb"] = json!(3.0);
    let budget_path = temp.path().join("budget.json");
    write_json(&budget_path, current.value());
    let budget = run_cli(&[
        "compare".into(),
        path_string(&budget_path),
        "--baseline".into(),
        path_string(&baseline_path),
        "--single-run".into(),
    ]);
    assert_eq!(budget.code, 1, "{}", budget.stderr);
    assert!(budget.stdout.contains("NEW-FAIL  perf.soak"));
    assert!(budget.stdout.contains("slope_rss_mb=3.00 > max 2.0"));
    assert!(!budget.stdout.contains("REGRESSION?  perf.soak"));
    assert!(!budget.stdout.contains("single run:"));
}

#[test]
fn new_scenarios_are_not_run_until_a_baseline_has_them() {
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let scenario = scenarios.get("tex.bcn_copy").expect("tex.bcn_copy");
    assert!(scenario.new);
    assert!(!scenarios.get("mem.alias").expect("mem.alias").new);
    let c_source = fs::read_to_string(repo.join("engine/gfx/vk_android/vka_conformance.c"))
        .expect("vka_conformance.c");
    let body = scenario_body(&c_source, "run_tex_bcn_copy");
    assert!(body.contains("if (d > 1 && bad < 0)"));
    assert_limit(scenario, "bcn_copy_max_diff", "max", 1.0);

    let temp = TempDir::new("new-scenarios");
    let old = rp6(&repo);
    assert!(old.results().iter().all(|row| row["id"] != "tex.bcn_copy"));
    let old_path = temp.path().join("old.json");
    write_json(&old_path, old.value());
    // An older report alone, and against an older baseline: no row, nothing actionable
    let alone = run_cli(&["rejudge".into(), path_string(&old_path)]);
    assert_eq!(alone.code, 0, "{}", alone.stderr);
    assert!(!alone.stdout.contains("tex.bcn_copy"));
    let same = run_cli(&[
        "compare".into(),
        path_string(&old_path),
        "--baseline".into(),
        path_string(&old_path),
    ]);
    assert_eq!(same.code, 0, "{}", same.stderr);

    // A baseline that has it makes it required
    let mut with = rp6(&repo);
    with.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .push(json!({"id": "tex.bcn_copy", "version": 1, "status": "PASS-FALLBACK", "path": "bcn_transcode",
                     "simulated": false, "metrics": {"bcn_copy_max_diff": 0.0, "slow_path_waits": 1.0}}));
    let with_path = temp.path().join("with.json");
    write_json(&with_path, with.value());
    let missing = run_cli(&[
        "compare".into(),
        path_string(&old_path),
        "--baseline".into(),
        path_string(&with_path),
    ]);
    assert_eq!(missing.code, 1);
    assert!(
        missing
            .stdout
            .contains("NEW-FAIL  tex.bcn_copy  -  scenario missing from report")
    );

    // A new row against a baseline without it: judged, and said once (stderr only, exit code unchanged)
    let fresh = run_cli(&[
        "compare".into(),
        path_string(&with_path),
        "--baseline".into(),
        path_string(&old_path),
    ]);
    assert_eq!(fresh.code, 0, "{}", fresh.stderr);
    assert!(fresh.stdout.contains("PASS  tex.bcn_copy"));
    assert_eq!(
        fresh
            .stderr
            .matches("new scenario(s) not in the baseline, judged by status and budgets only: tex.bcn_copy")
            .count(),
        1
    );
    let same_new = run_cli(&[
        "compare".into(),
        path_string(&with_path),
        "--baseline".into(),
        path_string(&with_path),
    ]);
    assert!(!same_new.stderr.contains("new scenario(s)"));

    // A row that is there is judged strictly, baseline or not
    let ok = run_cli(&["rejudge".into(), path_string(&with_path)]);
    assert_eq!(ok.code, 0, "{}", ok.stderr);
    assert!(ok.stdout.contains("PASS  tex.bcn_copy"));
    with.value_mut()["results"]
        .as_array_mut()
        .expect("results")
        .last_mut()
        .expect("row")["metrics"]["bcn_copy_max_diff"] = json!(7.0);
    write_json(&with_path, with.value());
    let bad = run_cli(&["rejudge".into(), path_string(&with_path)]);
    assert_eq!(bad.code, 1);
    assert!(bad.stdout.contains("NEW-FAIL  tex.bcn_copy"));
}

#[test]
fn new_flag_goes_once_every_baseline_has_the_scenario() {
    // `new = true` only bridges baselines recorded before the scenario: once every checked-in baseline has it, the flag must go (it would hide a missing row)
    let repo = repo_root();
    let scenarios = load_scenarios_default(&repo);
    let dir = repo.join("tests/conformance/baselines");
    let mut baselines = Vec::new();
    for entry in fs::read_dir(&dir).expect("baselines") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if name.ends_with(".json") && !name.ends_with(".state.json") {
            let value: Value =
                serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
            baselines.push((name, value));
        }
    }
    assert!(!baselines.is_empty());
    for (sid, scenario) in scenarios.iter() {
        if !scenario.new {
            continue;
        }
        let lacking: Vec<&str> = baselines
            .iter()
            .filter(|(_, v)| {
                !v["results"]
                    .as_array()
                    .expect("results")
                    .iter()
                    .any(|r| r["id"] == sid)
            })
            .map(|(n, _)| n.as_str())
            .collect();
        assert!(
            !lacking.is_empty(),
            "every baseline has {}: remove `new = true` from scenarios.toml",
            sid
        );
    }
}
