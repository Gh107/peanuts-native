// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use conformance::judge::{VerdictRow, desktop_passed, format_counts, format_host_row};
use serde::Deserialize;
use serde_json::{Value, json};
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

fn desktop_rows(report_path: PathBuf, code: i32, tail: String) -> Vec<VerdictRow> {
    let mut rows = Vec::new();
    if report_path.is_file() {
        let report = std::fs::read(&report_path).and_then(|bytes| {
            serde_json::from_slice::<Value>(&bytes).map_err(std::io::Error::other)
        });
        let report = match report {
            Ok(value) => value,
            Err(e) => {
                return vec![row(
                    "NEW-FAIL",
                    "desktop_report",
                    format!("cannot read desktop report {}: {e}", report_path.display()),
                )];
            }
        };
        if let Some(results) = report["results"].as_array() {
            for result in results {
                let id = result["id"].as_str().unwrap_or("?");
                let path = result["path"].as_str().unwrap_or("?");
                let mut reason = format!("path={path}");
                if let Some(detail) = result["detail"].as_str().filter(|s| !s.is_empty()) {
                    reason.push_str("; ");
                    reason.push_str(detail);
                }
                if desktop_passed(result) {
                    rows.push(row("PASS", id, reason));
                } else {
                    let status = result["status"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("FAIL");
                    rows.push(row("NEW-FAIL", id, format!("{status} {reason}")));
                }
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
        Run::Desktop { report, code, tail } => (desktop_rows(report, code, tail), 0),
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
