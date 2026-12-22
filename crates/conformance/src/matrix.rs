// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use conformance::value::as_number;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

fn ram_class(mb: Option<f64>) -> &'static str {
    match mb {
        Some(n) if n > 12288.0 => "16+",
        Some(n) if n > 8192.0 => "12",
        Some(n) if n > 6144.0 => "8",
        Some(n) if n > 0.0 => "<=6",
        _ => "unknown",
    }
}

fn cell(status: Option<&str>, simulated: bool) -> &str {
    match status {
        None => "-",
        Some("") => "FAIL",
        Some("PASS-FALLBACK") if simulated => "PASS-FALLBACK [sim]",
        Some(s) => s,
    }
}

fn row(out: &mut String, cells: &[&str]) {
    for value in cells {
        out.push_str("| ");
        out.push_str(&value.replace('|', "\\|"));
        out.push(' ');
    }
    out.push_str("|\n");
}

// Inputs arrive oldest first. Retain the newest report per group, but include
// scenario columns seen only in older reports, in first-seen order.
pub fn render<'a>(reports: &'a [Value], scenarios: impl Iterator<Item = &'a str>) -> String {
    let mut groups = BTreeMap::new();
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for id in scenarios {
        if seen.insert(id) {
            ids.push(id);
        }
    }
    for info in reports {
        let key = info["device_key"].as_str().unwrap_or_default();
        let desktop = info["is_desktop"] == true;
        let sim = info["simulated"] == true || key.ends_with("-sim");
        let ram = ram_class(as_number(info.get("ram_total_mb")));
        let injected = info["injected"].as_str().unwrap_or_default();
        groups.insert((desktop, sim, key, ram, injected), info);
        for result in info["results"].as_array().unwrap() {
            if let Some(id) = result["id"].as_str() {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
        }
    }
    let mut header = vec!["device_key", "ram_gb", "build", "kind", "injected"];
    header.extend(&ids);
    let mut out = String::new();
    let mut section = None;
    // Three tables: real devices, simulated devices, and desktop/software reports (both kinds), which are never device evidence
    for ((desktop, sim, key, ram, injected), info) in groups {
        let this = (desktop, sim && !desktop);
        if section != Some(this) {
            let title = match this {
                (true, _) => {
                    Some("### Desktop/software (correctness-only, not device evidence)\n\n")
                }
                (false, true) => Some("### Simulated (separate from real)\n\n"),
                (false, false) => None,
            };
            if let Some(title) = title {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(title);
            }
            row(&mut out, &header);
            row(&mut out, &vec!["---"; header.len()]);
            section = Some(this);
        }
        let statuses: HashMap<_, _> = info["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["id"].as_str().unwrap(), r["status"].as_str().unwrap()))
            .collect();
        let build = info["commit"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        let mut kind = match (desktop, sim) {
            (true, false) => "desktop/software",
            (true, true) => "desktop/software [sim]",
            (false, true) => "simulated",
            (false, false) => "real",
        }
        .to_owned();
        if info["legacy"] == true {
            kind.push_str(" [legacy]");
        }
        let tag = if injected.is_empty() {
            "-".to_owned()
        } else {
            format!("[injected={injected}]")
        };
        let mut cells = vec![key, ram, build, &kind, &tag];
        cells.extend(ids.iter().map(|id| cell(statuses.get(id).copied(), sim)));
        row(&mut out, &cells);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_boundaries() {
        for (mb, expected) in [
            (6144, "<=6"),
            (7000, "8"),
            (8192, "8"),
            (11265, "12"),
            (12288, "12"),
            (16384, "16+"),
        ] {
            assert_eq!(ram_class(Some(f64::from(mb))), expected);
        }
        assert_eq!(ram_class(None), "unknown");
    }

    #[test]
    fn cell_labels() {
        for status in ["PASS", "PASS-FALLBACK", "SKIP", "FAIL"] {
            assert_eq!(cell(Some(status), false), status);
        }
        assert_eq!(cell(Some("PASS"), true), "PASS");
        assert_eq!(cell(Some("PASS-FALLBACK"), true), "PASS-FALLBACK [sim]");
        assert_eq!(cell(None, false), "-");
    }

    #[test]
    fn desktop_reports_get_their_own_table() {
        let report = |key: &str, desktop: bool, sim: bool| {
            serde_json::json!({"device_key": key, "simulated": sim, "is_desktop": desktop, "commit": "abc",
                "ram_total_mb": 16384, "results": [{"id": "hal.probe", "status": "PASS"}]})
        };
        let rows = [
            report("lavapipe", true, false),
            report("qualcommstock", false, false),
            report("powervr-sim", false, true),
        ];
        let out = render(&rows, std::iter::empty());
        let real = out.find("| qualcommstock").unwrap();
        let sim = out.find("### Simulated").unwrap();
        let desktop = out.find("### Desktop/software").unwrap();
        assert!(real < sim && sim < desktop, "{out}");
        assert!(
            out[desktop..].contains("| lavapipe | 16+ | abc | desktop/software | - | PASS |"),
            "{out}"
        );
        assert!(!out[..desktop].contains("lavapipe"), "{out}");
    }
}
