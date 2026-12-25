// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use conformance::{
    InputError,
    value::{median, round_to},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

pub fn timings(samples: Vec<(f64, f64)>) -> Value {
    let mut cpu = Vec::new();
    let mut gpu = Vec::new();
    for (c, g) in samples {
        cpu.push(c);
        if g > 0.0 {
            gpu.push(g);
        }
    }
    let med = (!gpu.is_empty()).then(|| median(&gpu));
    let spread = med.map(|m| {
        let min = gpu.iter().copied().fold(m, f64::min);
        let max = gpu.iter().copied().fold(m, f64::max);
        round_to(100.0 * (max - min) / m, 2)
    });
    json!({
        "gpu_ms": med.map(|m| round_to(m, 3)),
        "gpu_spread_pct": spread,
        "cpu_ms": (!cpu.is_empty()).then(|| round_to(median(&cpu), 3))
    })
}

#[derive(Deserialize)]
struct Variant {
    name: String,
}

#[derive(Deserialize)]
pub struct Report {
    schema: Option<String>,
    baseline: Option<String>,
    max_spread: Option<f64>,
    max_slower: Option<f64>,
    #[serde(default)]
    expect_fail: Vec<String>,
    frames: Option<Vec<String>>,
    variants: Option<Vec<Variant>>,
    results: Vec<Replay>,
}

#[derive(Deserialize)]
struct Replay {
    frame: String,
    variant: String,
    exit: u8,
    #[serde(default)]
    matched: u64,
    #[serde(default)]
    processes: u64,
    max_pixels: Option<u64>,
    gpu_ms: Option<f64>,
    gpu_spread_pct: Option<f64>,
    cpu_ms: Option<f64>,
    #[serde(default)]
    note: String,
    #[serde(default)]
    digests: Vec<String>,
    #[serde(default)]
    shadow: String,
}

fn compare(r: &Replay, b: &Replay, poison: bool) -> (&'static str, String) {
    let name = &b.variant;
    let note = if r.note.is_empty() {
        String::new()
    } else {
        format!(" ({})", r.note)
    };
    if poison {
        return match (b.exit, r.exit) {
            (0, 0) => (
                "FAIL",
                "matches the live frame where it must differ (the corpus does not see this variant's change)".into(),
            ),
            (_, 2) => ("FAIL", format!("exit 2: not replayed{note}")),
            (_, 1) => ("PASS", "differs as expected".into()),
            _ => ("PASS", "baseline differs too: not a check".into()),
        };
    }
    if r.exit > b.exit {
        return (
            "FAIL",
            format!("exit {}, {name} exit {}{note}", r.exit, b.exit),
        );
    }
    if let [base] = b.digests.as_slice() {
        if let Some(other) = r.digests.iter().find(|d| *d != base) {
            let mut why = format!("digest {other:.12} differs from {name}'s {base:.12}");
            if r.digests.len() > 1 {
                write!(why, " ({} digests over its replays)", r.digests.len()).unwrap();
            }
            return ("FAIL", why);
        }
    }
    if r.exit != 0 {
        if let (Some(p), Some(q)) = (r.max_pixels, b.max_pixels) {
            if p > q {
                return ("FAIL", format!("{p} pixels differ, {name} {q}"));
            }
        }
        return ("SAME", format!("exit {} as {name}", r.exit));
    }
    ("PASS", String::new())
}

pub fn judge(report: Report) -> Result<Value, InputError> {
    let baseline = report.baseline.as_deref().unwrap_or("old");
    let limit = report.max_spread.unwrap_or(3.0);
    if report
        .schema
        .as_deref()
        .is_some_and(|s| s != "peanuts-corpus/1")
        || limit < 0.0
        || report.max_slower.is_some_and(|s| s < 0.0)
    {
        return Err(InputError::new(
            "unsupported corpus schema or negative spread or slowdown limit",
        ));
    }
    let mut frames = HashSet::new();
    let mut variants = HashSet::new();
    let mut by = HashMap::new();
    for r in &report.results {
        if r.exit > 2 || r.frame.is_empty() || r.variant.is_empty() {
            return Err(InputError::new("invalid corpus result"));
        }
        frames.insert(&r.frame);
        variants.insert(&r.variant);
        if by
            .insert((r.frame.as_str(), r.variant.as_str()), r)
            .is_some()
        {
            return Err(InputError::new(format!(
                "duplicate result for {} {}",
                r.frame, r.variant
            )));
        }
    }
    if let Some(ids) = &report.frames {
        if ids.len() != frames.len() || ids.iter().collect::<HashSet<_>>() != frames {
            return Err(InputError::new("corpus frames do not match results"));
        }
    }
    if let Some(names) = &report.variants {
        if names.len() != variants.len()
            || names.iter().map(|v| &v.name).collect::<HashSet<_>>() != variants
        {
            return Err(InputError::new("corpus variants do not match results"));
        }
    }
    if variants.len() < 2
        || !variants.iter().any(|v| v.as_str() == baseline)
        || report
            .expect_fail
            .iter()
            .any(|v| v == baseline || !variants.contains(v))
    {
        return Err(InputError::new(
            "expected a baseline, a candidate and valid --expect-fail names",
        ));
    }
    // Each observed pair is unique, so the count proves the matrix is complete.
    if frames.len().checked_mul(variants.len()) != Some(by.len()) {
        return Err(InputError::new("missing frame/variant result"));
    }
    let mut md = String::from(
        "| Frame | Variant | Exit | Matched | Max pixels | GPU ms (spread) | CPU ms | Verdict |\n|---|---|---|---|---|---|---|---|\n",
    );
    let mut shadow = String::new();
    let mut rows = Vec::new();
    let mut failed = false;
    for r in &report.results {
        let b = by[&(r.frame.as_str(), baseline)];
        let poison = report.expect_fail.contains(&r.variant);
        let (mut verdict, reason) = if r.variant == baseline {
            if r.exit == 2 {
                (
                    "BASELINE-RED",
                    if r.note.is_empty() {
                        "exit 2: not replayed".into()
                    } else {
                        r.note.clone()
                    },
                )
            } else {
                ("baseline", String::new())
            }
        } else {
            compare(r, b, poison)
        };
        let mut why = Vec::new();
        if !reason.is_empty() {
            why.push(reason);
        }
        let mut delta = None;
        let guarded = !poison && r.variant != baseline && report.max_slower.is_some();
        let timed = |r: &Replay| r.gpu_ms.is_some_and(|m| m > 0.0);
        if guarded && verdict != "FAIL" && !(timed(r) && timed(b)) {
            why.push("no GPU time to compare".into());
            verdict = "NOISY";
        }
        if r.variant != baseline {
            if !poison && b.digests.len() > 1 {
                why.push(format!(
                    "digest gate skipped: {baseline} draws {} different frames over its replays",
                    b.digests.len()
                ));
            }
            if let Some(sp) = r.gpu_spread_pct.filter(|s| *s > limit) {
                why.push(format!("GPU spread {sp:.1} % > {limit} %"));
                if verdict == "PASS" {
                    verdict = "UNSTABLE";
                }
            }
            if let (Some(g), Some(base)) =
                (r.gpu_ms.filter(|m| *m > 0.0), b.gpu_ms.filter(|m| *m > 0.0))
            {
                let slower = round_to(100.0 * (g - base) / base, 2);
                delta = Some(slower);
                let noise = r
                    .gpu_spread_pct
                    .unwrap_or(0.0)
                    .max(b.gpu_spread_pct.unwrap_or(0.0));
                if let Some(max) = report.max_slower.filter(|m| !poison && slower > *m) {
                    why.push(format!(
                        "GPU time {slower:+.1} % over {baseline}'s, limit {max} %"
                    ));
                    if slower > noise {
                        verdict = "FAIL";
                    } else if verdict != "FAIL" {
                        why.push(format!("the spread is {noise:.1} %: replay it again"));
                        verdict = "NOISY";
                    }
                }
            }
        }
        let why = why.join("; ");
        if verdict != "baseline" {
            failed |= matches!(verdict, "FAIL" | "BASELINE-RED" | "NOISY");
            rows.push(json!({
                "frame": r.frame, "variant": r.variant, "verdict": verdict, "why": why,
                "gpu_ms": r.gpu_ms, "gpu_delta_pct": delta, "cpu_ms": r.cpu_ms,
                "max_pixels": r.max_pixels
            }));
        }
        let mut gpu = r.gpu_ms.map_or("-".into(), |m| format!("{m:.2}"));
        if let (Some(_), Some(sp)) = (r.gpu_ms, r.gpu_spread_pct) {
            write!(gpu, " ({sp:.1} %)").unwrap();
        }
        let cpu = r.cpu_ms.map_or("-".into(), |m| format!("{m:.2}"));
        let pixels = r.max_pixels.map_or("-".into(), |p| p.to_string());
        let suffix = if why.is_empty() {
            String::new()
        } else {
            format!(": {why}")
        };
        writeln!(
            md,
            "| {} | {} | {} | {}/{} | {pixels} | {gpu} | {cpu} | {verdict}{suffix} |",
            r.frame, r.variant, r.exit, r.matched, r.processes
        )
        .unwrap();
        if !r.shadow.is_empty() {
            if shadow.is_empty() {
                shadow.push_str("\n| Frame | Variant | Render graph comparison |\n|---|---|---|\n");
            }
            writeln!(
                shadow,
                "| {} | {} | {} |",
                r.frame,
                r.variant,
                r.shadow.replace('|', "/")
            )
            .unwrap();
        }
    }
    md.push_str(&shadow);
    Ok(json!({"verdicts":rows,"exit_code":i32::from(failed),"markdown":md}))
}
