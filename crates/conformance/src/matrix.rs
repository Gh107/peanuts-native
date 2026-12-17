// SPDX-License-Identifier: GPL-3.0-only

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
        let sim = info["simulated"] == true || key.ends_with("-sim");
        let ram = ram_class(as_number(info.get("ram_total_mb")));
        let injected = info["injected"].as_str().unwrap_or_default();
        groups.insert((sim, key, ram, injected), info);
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
    for ((sim, key, ram, injected), info) in groups {
        if section != Some(sim) {
            if sim {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str("### Simulated (separate from real)\n\n");
            }
            row(&mut out, &header);
            row(&mut out, &vec!["---"; header.len()]);
            section = Some(sim);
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
        let mut kind = if sim { "simulated" } else { "real" }.to_owned();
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
}
