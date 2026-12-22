// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{InputError, display_path};
use crate::report::Report;
use crate::value::{as_number, fmt_state_value, values_equal};

pub const STATE_SCHEMA: &str = "peanuts-testlab-state/1";

pub fn state_path_for(report_path: &Path) -> PathBuf {
    let mut name: OsString = report_path.as_os_str().to_os_string();
    name.push(".state.json");
    PathBuf::from(name)
}

fn state_path_with_suffix(report_path: &Path) -> PathBuf {
    let Some(name) = report_path.file_name().and_then(|n| n.to_str()) else {
        return report_path.to_path_buf();
    };
    let suffix_start = name
        .rfind('.')
        .filter(|pos| *pos > 0 && *pos < name.len() - 1);
    let base = match suffix_start {
        Some(pos) => &name[..pos],
        None => name,
    };
    let new_name = format!("{}.state.json", base);
    match report_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(new_name),
        _ => PathBuf::from(new_name),
    }
}

/// The sidecar `load_state_sidecar` would read for this report, if there is one.
pub fn state_sidecar_path(report_path: &Path) -> Option<PathBuf> {
    let primary = state_path_for(report_path);
    if primary.is_file() {
        return Some(primary);
    }
    let fallback = state_path_with_suffix(report_path);
    (fallback != primary && fallback.is_file()).then_some(fallback)
}

pub fn load_state_sidecar(report_path: &Path) -> Result<Option<Value>, InputError> {
    let Some(path) = state_sidecar_path(report_path) else {
        return Ok(None);
    };
    let text = fs::read_to_string(&path).map_err(|err| {
        InputError::new(format!(
            "cannot read device state sidecar {}: {}",
            display_path(&path),
            err
        ))
    })?;
    let raw: Value = serde_json::from_str(&text).map_err(|err| {
        InputError::new(format!(
            "invalid JSON in device state sidecar {}: {}",
            display_path(&path),
            err
        ))
    })?;
    if !raw.is_object() {
        return Err(InputError::new(format!(
            "device state sidecar {}: top-level JSON must be an object",
            display_path(&path)
        )));
    }
    Ok(Some(raw))
}

pub fn write_state_sidecar(report_path: &Path, state: &Value) -> std::io::Result<PathBuf> {
    let path = state_path_for(report_path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let text = serde_json::to_string_pretty(state).map_err(std::io::Error::other)?;
    fs::write(&path, format!("{}\n", text))?;
    Ok(path)
}

pub fn compare_device_states(current: Option<&Value>, baseline: Option<&Value>) -> Vec<String> {
    let (Some(current), Some(baseline)) = (current, baseline) else {
        return Vec::new();
    };
    if !current.is_object() || !baseline.is_object() {
        return Vec::new();
    }
    let mut states: Vec<&Value> = vec![current];
    if let Some(runs) = current.get("runs").and_then(Value::as_array) {
        for run in runs {
            if run.is_object() {
                states.push(run);
            }
        }
    }
    let mut diffs = Vec::new();
    for key in ["performance_mode", "charging"] {
        let base_has = baseline
            .as_object()
            .is_some_and(|map| map.contains_key(key));
        let any_has = states
            .iter()
            .any(|state| state.as_object().is_some_and(|map| map.contains_key(key)));
        if !base_has && !any_has {
            continue;
        }
        let base_value = baseline.get(key).unwrap_or(&Value::Null);
        let values: Vec<&Value> = states.iter().filter_map(|state| state.get(key)).collect();
        let mut differing: Vec<&Value> = Vec::new();
        for value in values {
            if !values_equal(value, base_value)
                && !differing.iter().any(|seen| values_equal(value, seen))
            {
                differing.push(value);
            }
        }
        if !differing.is_empty() {
            let shown = differing
                .iter()
                .map(|value| fmt_state_value(Some(value)))
                .collect::<Vec<_>>()
                .join(", ");
            diffs.push(format!(
                "{} baseline={} current={}",
                key,
                fmt_state_value(Some(base_value)),
                shown
            ));
        }
    }
    diffs
}

pub fn format_state_warn(diffs: &[String]) -> String {
    if diffs.is_empty() {
        return String::new();
    }
    format!(
        "WARN  device state differs from baseline  {}",
        diffs.join("; ")
    )
}

pub fn state_injected(state: Option<&Value>) -> String {
    let Some(Value::Object(map)) = state else {
        return String::new();
    };
    let Some(Value::String(raw)) = map.get("injected") else {
        return String::new();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        trimmed.to_lowercase()
    }
}

pub fn report_injected(report: &Report, state: Option<&Value>) -> String {
    let name = state_injected(state);
    if !name.is_empty() {
        return name;
    }
    if let Some(Value::String(raw)) = report.get("injected") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_lowercase();
        }
    }
    String::new()
}

pub fn state_thermal_throttled(states: &[Option<&Value>]) -> bool {
    let mut queue: VecDeque<&Value> = VecDeque::new();
    for state in states.iter().copied().flatten() {
        if state.is_object() {
            queue.push_back(state);
        }
    }
    while let Some(state) = queue.pop_front() {
        if as_number(state.get("thermal_status")).is_some_and(|value| value > 0.0) {
            return true;
        }
        if let Some(end_state) = state.get("end_state") {
            if end_state.is_object() {
                queue.push_back(end_state);
            }
        }
        if let Some(runs) = state.get("runs").and_then(Value::as_array) {
            for run in runs {
                if run.is_object() {
                    queue.push_back(run);
                }
            }
        }
    }
    false
}
