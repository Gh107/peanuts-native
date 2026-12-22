// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::error::{InputError, display_path};
use crate::value::{parse_int, quote_str};

pub const KNOWN_HEADER: [&str; 5] = ["scenario_id", "version", "expect", "issue", "note"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownEntry {
    pub scenario_id: String,
    pub version: i64,
    pub expect: String,
    pub issue: String,
    pub note: String,
}

pub type KnownEntries = HashMap<(String, i64), KnownEntry>;

pub fn parse_known_file(path: &Path) -> Result<Vec<KnownEntry>, InputError> {
    let text = fs::read_to_string(path).map_err(|err| {
        InputError::new(format!(
            "cannot read known failures {}: {}",
            display_path(path),
            err
        ))
    })?;
    let mut entries: Vec<KnownEntry> = Vec::new();
    let where_path = display_path(path);
    for (index, line) in text.lines().enumerate() {
        let lineno = index + 1;
        let stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        let is_header = cols.len() == KNOWN_HEADER.len()
            && cols
                .iter()
                .zip(KNOWN_HEADER.iter())
                .all(|(col, want)| col.trim() == *want);
        if is_header {
            continue;
        }
        if cols.len() != 5 {
            return Err(InputError::new(format!(
                "{}:{}: expected 5 tab-separated columns, got {}",
                where_path,
                lineno,
                cols.len()
            )));
        }
        let sid = cols[0].trim();
        let expect = cols[2].trim();
        if sid.is_empty() {
            return Err(InputError::new(format!(
                "{}:{}: empty scenario_id",
                where_path, lineno
            )));
        }
        let Some(version) = parse_int(cols[1]) else {
            return Err(InputError::new(format!(
                "{}:{}: version is not an integer",
                where_path, lineno
            )));
        };
        if expect != "FAIL" && expect != "SKIP" {
            return Err(InputError::new(format!(
                "{}:{}: expect must be FAIL or SKIP, got {}",
                where_path,
                lineno,
                quote_str(expect)
            )));
        }
        let issue = cols[3].trim().to_string();
        let note = cols[4].trim().to_string();
        let entry = KnownEntry {
            scenario_id: sid.to_string(),
            version,
            expect: expect.to_string(),
            issue,
            note,
        };
        if let Some(existing) = entries
            .iter_mut()
            .find(|item| item.scenario_id == sid && item.version == version)
        {
            *existing = entry;
        } else {
            entries.push(entry);
        }
    }
    Ok(entries)
}

pub fn load_known(known_dir: &Path, key: &str) -> Result<KnownEntries, InputError> {
    if !known_dir.exists() {
        return Err(InputError::new(format!(
            "known directory not found: {}",
            display_path(known_dir)
        )));
    }
    if !known_dir.is_dir() {
        return Err(InputError::new(format!(
            "known path is not a directory: {}",
            display_path(known_dir)
        )));
    }
    let mut entries = KnownEntries::new();
    let specific = format!("{}.tsv", key);
    let mut names = vec!["any.tsv".to_string()];
    if specific != "any.tsv" {
        names.push(specific);
    }
    for name in names {
        let path = known_dir.join(name);
        if path.is_file() {
            for entry in parse_known_file(&path)? {
                entries.insert((entry.scenario_id.clone(), entry.version), entry);
            }
        }
    }
    Ok(entries)
}
