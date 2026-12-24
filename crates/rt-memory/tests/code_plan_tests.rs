// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Every profile's code plans (games/<title ID>/game.tsv), as the launcher passes them, through the loader's parsers.

use rt_memory::{aspect_plan, code_plan};
use std::collections::BTreeSet;
use std::path::Path;

/// The rows of the keys, each as its fields after the key, for every profile that has some.
fn profiles(keys: &[&str]) -> Vec<(String, Vec<Vec<String>>)> {
    let games = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../games");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(games).unwrap() {
        let path = entry.unwrap().path().join("game.tsv");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let rows: Vec<Vec<String>> = text
            .lines()
            .map(|l| l.split('\t').collect::<Vec<_>>())
            .filter(|f| keys.contains(&f[0]))
            .map(|f| f[1..].iter().map(|s| s.to_string()).collect())
            .collect();
        if !rows.is_empty() {
            out.push((path.display().to_string(), rows));
        }
    }
    assert!(!out.is_empty(), "no profile has {keys:?}");
    out
}

/// The spec of a profile's rows, and how many rows each build has.
fn spec(rows: &[Vec<String>]) -> (String, Vec<(&str, usize)>) {
    let builds: BTreeSet<&str> = rows.iter().map(|r| r[0].as_str()).collect();
    let count = |b| rows.iter().filter(|r| r[0] == b).count();
    let text: Vec<String> = rows.iter().map(|r| r.join(",")).collect();
    (
        text.join(";"),
        builds.into_iter().map(|b| (b, count(b))).collect(),
    )
}

#[test]
fn every_profile_frame_rate_plan_is_read() {
    // app/build.gradle: fpsLockerPlanOf, fpsPlan120Of
    for (path, rows) in profiles(&["fpslocker_plan", "fps_plan", "fps_plan_120"]) {
        let (text, builds) = spec(&rows);
        for (build, n) in builds {
            let plan = code_plan::parse(text.as_bytes(), build.as_bytes());
            let plan = plan.unwrap_or_else(|| panic!("{path}: a malformed row"));
            let clocks = rows.iter().filter(|r| r[0] == build && r[1] == "clock");
            assert_eq!(plan.rows.len() + clocks.count(), n, "{path}: {build}");
        }
    }
}

#[test]
fn every_profile_aspect_row_has_a_word_for_wide_and_narrow_shapes() {
    for (path, rows) in profiles(&["aspect_plan"]) {
        let (text, builds) = spec(&rows);
        for (build, n) in builds {
            let plan = aspect_plan::parse(text.as_bytes(), build.as_bytes());
            let plan = plan.unwrap_or_else(|| panic!("{path}: a malformed row"));
            assert_eq!(plan.len(), n, "{path}: {build}");
            for shape in ["21:9", "8:7", "31:27", "4:3", "20:9"] {
                let shape = aspect_plan::shape(shape.as_bytes()).unwrap();
                for row in &plan {
                    let word = aspect_plan::word(row, shape);
                    assert!(word.is_some(), "{path}: {row:?} has no word for {shape}");
                }
            }
        }
    }
}
