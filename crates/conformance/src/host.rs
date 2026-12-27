// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use conformance::judge::{
    JudgeOptions, VerdictRow, desktop_passed, env_mismatch, format_counts, format_host_row,
    judge_report, known_entry_for_row, known_tag,
};
use conformance::{Report, WarningSink, load_known, load_scenarios};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Run {
    Host {
        rows: Vec<(String, String, String)>,
        flaky: usize,
    },
    Desktop {
        report: PathBuf,
        code: i32,
        tail: String,
        #[serde(default)]
        known_dir: Option<PathBuf>,
    },
}

fn row(verdict: &str, id: &str, reason: String) -> VerdictRow {
    VerdictRow {
        verdict: verdict.into(),
        id: id.into(),
        reason,
        ..Default::default()
    }
}

fn desktop_rows(
    report_path: PathBuf,
    code: i32,
    tail: String,
    known_dir: Option<PathBuf>,
) -> Vec<VerdictRow> {
    let mut rows = Vec::new();
    if report_path.is_file() {
        let report = match Report::load(&report_path) {
            Ok(value) => value,
            Err(e) => {
                return vec![row(
                    "NEW-FAIL",
                    "desktop_report",
                    format!("cannot read desktop report {}: {e}", report_path.display()),
                )];
            }
        };
        let scenarios = load_scenarios(&crate::default_scenarios()).ok();
        let key = report.device_key().unwrap_or_default();
        let known_dir = known_dir.unwrap_or_else(crate::default_known_dir);
        let known = load_known(&known_dir, &key).unwrap_or_default();
        let mut warnings = WarningSink::new();
        let verdicts = scenarios
            .as_ref()
            .map(|scenarios| {
                judge_report(
                    &report,
                    scenarios,
                    &known,
                    None,
                    &JudgeOptions::default(),
                    &mut warnings,
                )
            })
            .unwrap_or_default();
        let by_id: HashMap<&str, &VerdictRow> = verdicts
            .iter()
            .map(|verdict| (verdict.id.as_str(), verdict))
            .collect();
        let results = report.results();
        for result in results {
            let id = result["id"].as_str().unwrap_or("?");
            let path = result["path"].as_str().unwrap_or("?");
            let mut reason = format!("path={path}");
            if let Some(detail) = result["detail"].as_str().filter(|s| !s.is_empty()) {
                reason.push_str("; ");
                reason.push_str(detail);
            }
            let status = result["status"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("FAIL");
            if let Some(reason_text) = scenarios
                .as_ref()
                .and_then(|scenarios| scenarios.get(id))
                .and_then(|scenario| env_mismatch(scenario, result))
            {
                rows.push(row(
                    "NEW-FAIL",
                    id,
                    format!("{status} {reason}; {reason_text}"),
                ));
                continue;
            }
            let verdict = by_id.get(id).map(|verdict| verdict.verdict.as_str());
            if desktop_passed(result) {
                if verdict == Some("FIXED") {
                    rows.push(row(
                        "FIXED",
                        id,
                        format!("{reason} (known entry now passes)"),
                    ));
                } else if verdict == Some("NEW-FAIL") || verdict == Some("KNOWN") {
                    let text = by_id
                        .get(id)
                        .map(|verdict| verdict.reason.as_str())
                        .unwrap_or("");
                    rows.push(row("NEW-FAIL", id, format!("{reason}; {text}")));
                } else {
                    rows.push(row("PASS", id, reason));
                }
            } else if verdict == Some("KNOWN") {
                let tag = known_entry_for_row(result, &known)
                    .map(|entry| format!(" (known {}: {})", entry.expect, known_tag(entry)))
                    .unwrap_or_default();
                rows.push(row("KNOWN", id, format!("{status} {reason}{tag}")));
            } else if verdict == Some("FIXED") {
                rows.push(row(
                    "FIXED",
                    id,
                    format!("{status} {reason} (known entry now passes)"),
                ));
            } else {
                rows.push(row("NEW-FAIL", id, format!("{status} {reason}")));
            }
        }
    }
    if rows.is_empty() || (code != 0 && rows.iter().all(|r| r.verdict == "PASS")) {
        let mut reason = format!("desktop-host exited {code}");
        if rows.is_empty() {
            reason.push_str(" without a report");
        }
        if !tail.is_empty() {
            reason.push_str(": ");
            reason.push_str(&tail);
        }
        rows.push(row("NEW-FAIL", "desktop_run", reason));
    }
    rows
}

pub fn render(run: Run) -> Value {
    let (rows, flaky) = match run {
        Run::Desktop {
            report,
            code,
            tail,
            known_dir,
        } => (desktop_rows(report, code, tail, known_dir), 0),
        Run::Host { rows, flaky } => (
            rows.into_iter()
                .map(|(v, id, reason)| row(&v, &id, reason))
                .collect(),
            flaky,
        ),
    };
    let lines: Vec<_> = rows.iter().map(format_host_row).collect();
    let failed: Vec<_> = rows
        .iter()
        .filter(|r| r.verdict == "NEW-FAIL")
        .map(|r| &r.id)
        .collect();
    let mut counts = format_counts(&rows, &["NEW-FAIL", "KNOWN", "FIXED", "PASS"]);
    if flaky != 0 {
        counts.push_str(&format!(" FLAKY={flaky}"));
    }
    json!({"lines":lines,"counts":counts,"failed":failed})
}
