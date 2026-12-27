// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::error::{InputError, display_path};
use crate::value::{format_value, is_truthy};

pub const REPORT_SCHEMA: &str = "peanuts-conformance/2";

#[derive(Clone, Debug)]
pub struct Report {
    value: Value,
}

impl Report {
    pub fn load(path: &Path) -> Result<Self, InputError> {
        let text = fs::read_to_string(path).map_err(|err| {
            InputError::new(format!(
                "cannot read report {}: {}",
                display_path(path),
                err
            ))
        })?;
        let raw: Value = serde_json::from_str(&text).map_err(|err| {
            InputError::new(format!(
                "invalid JSON in report {}: {}",
                display_path(path),
                err
            ))
        })?;
        validate_report(path, raw)
    }

    pub fn value(&self) -> &Value {
        &self.value
    }

    pub fn value_mut(&mut self) -> &mut Value {
        &mut self.value
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.value.get(key)
    }

    pub fn platform(&self) -> Option<&str> {
        platform_value(&self.value)
    }

    pub fn platform_label(&self) -> &str {
        self.platform().unwrap_or("unknown")
    }

    pub fn is_desktop(&self) -> bool {
        platform_is_desktop(self.platform())
    }

    pub fn results(&self) -> &[Value] {
        self.value
            .get("results")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn driver_backend(&self) -> String {
        driver_backend_value(&self.value)
    }

    pub fn device_key(&self) -> Result<String, InputError> {
        device_key_value(&self.value)
    }

    pub fn has_simulated(&self) -> bool {
        report_has_simulated_value(&self.value)
    }

    pub fn has_force_flags(&self) -> bool {
        report_has_force_flags_value(&self.value)
    }
}

pub fn load_report(path: &Path) -> Result<Report, InputError> {
    Report::load(path)
}

fn filter_matches_id(prefix: &str, id: &str) -> bool {
    id == prefix || id.starts_with(prefix)
}

pub fn validate_report(path: &Path, raw: Value) -> Result<Report, InputError> {
    let where_ = display_path(path);
    if !raw.is_object() {
        return Err(InputError::new(format!(
            "report {}: top-level JSON must be an object",
            where_
        )));
    }
    match raw.get("format") {
        Some(Value::String(fmt)) if fmt == REPORT_SCHEMA => {}
        other => {
            let fmt = other.unwrap_or(&Value::Null);
            return Err(InputError::new(format!(
                "report {}: format is {}, expected {}",
                where_,
                format_value(fmt),
                format_value(&Value::String(REPORT_SCHEMA.to_string()))
            )));
        }
    }
    let Some(results) = raw.get("results").and_then(Value::as_array) else {
        return Err(InputError::new(format!(
            "report {}: 'results' must be a list",
            where_
        )));
    };
    let filter = raw
        .get("filter")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if results.is_empty() {
        if filter.is_empty() {
            return Err(InputError::new(format!(
                "report {}: report has no results",
                where_
            )));
        }
        return Err(InputError::new(format!(
            "report {}: filter {} matched no scenarios",
            where_,
            crate::value::quote_str(filter)
        )));
    }
    for (index, row) in results.iter().enumerate() {
        let Some(row) = row.as_object() else {
            return Err(InputError::new(format!(
                "report {}: results[{}] must be an object",
                where_, index
            )));
        };
        match row.get("id") {
            Some(Value::String(sid)) if !sid.is_empty() => {}
            _ => {
                return Err(InputError::new(format!(
                    "report {}: results[{}].id must be a non-empty string",
                    where_, index
                )));
            }
        }
        if !matches!(row.get("status"), Some(Value::String(_))) {
            return Err(InputError::new(format!(
                "report {}: results[{}].status must be a string",
                where_, index
            )));
        }
        if let Some(version) = row.get("version") {
            let is_int = matches!(
                version,
                Value::Number(n) if n.is_i64() || n.is_u64()
            );
            if !is_int {
                return Err(InputError::new(format!(
                    "report {}: results[{}].version must be an integer",
                    where_, index
                )));
            }
        }
        if let Some(metrics) = row.get("metrics") {
            if !metrics.is_object() {
                return Err(InputError::new(format!(
                    "report {}: results[{}].metrics must be an object",
                    where_, index
                )));
            }
        }
        if let Some(env) = row.get("env") {
            let Some(map) = env.as_object() else {
                return Err(InputError::new(format!(
                    "report {}: results[{}].env must be an object",
                    where_, index
                )));
            };
            for (key, value) in map {
                if !crate::scenarios::valid_env_key(key) {
                    return Err(InputError::new(format!(
                        "report {}: results[{}].env key {} must be a DM_* upper-case switch name",
                        where_,
                        index,
                        crate::value::quote_str(key)
                    )));
                }
                let valid = value
                    .as_str()
                    .is_some_and(crate::scenarios::valid_env_value);
                if !valid {
                    return Err(InputError::new(format!(
                        "report {}: results[{}].env {} must be a non-empty printable ASCII string without whitespace",
                        where_,
                        index,
                        crate::value::quote_str(key)
                    )));
                }
            }
        }
    }
    if !filter.is_empty() {
        let prefixes: Vec<&str> = filter
            .split(',')
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
            .collect();
        if prefixes.is_empty() {
            return Err(InputError::new(format!(
                "report {}: filter {} has no scenario prefixes",
                where_,
                crate::value::quote_str(filter)
            )));
        }
        for prefix in prefixes {
            let matched = results.iter().any(|row| {
                row.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| filter_matches_id(prefix, id))
            });
            if !matched {
                return Err(InputError::new(format!(
                    "report {}: filter {} matched no scenarios for {}",
                    where_,
                    crate::value::quote_str(filter),
                    crate::value::quote_str(prefix)
                )));
            }
        }
    }
    Ok(Report { value: raw })
}

fn platform_value(report: &Value) -> Option<&str> {
    report
        .get("platform")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|platform| !platform.is_empty())
}

pub fn platform_is_desktop(platform: Option<&str>) -> bool {
    let Some(platform) = platform else {
        return false;
    };
    let lower = platform.to_ascii_lowercase();
    lower == "desktop"
        || lower.starts_with("desktop/")
        || lower.starts_with("desktop-")
        || lower == "software"
        || lower.starts_with("software/")
        || lower.starts_with("software-")
}

pub fn driver_backend(report: &Report) -> String {
    report.driver_backend()
}

fn driver_backend_value(report: &Value) -> String {
    if let Some(profile) = report.get("driver_profile").and_then(Value::as_object) {
        if let Some(backend) = profile.get("selected_backend").and_then(Value::as_str) {
            let trimmed = backend.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if let Some(device) = report.get("device").and_then(Value::as_object) {
        if let Some(backend) = device.get("selected_backend").and_then(Value::as_str) {
            let trimmed = backend.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "unknown".to_string()
}

pub fn report_has_simulated(report: &Report) -> bool {
    report.has_simulated()
}

fn report_has_simulated_value(report: &Value) -> bool {
    let Some(results) = report.get("results").and_then(Value::as_array) else {
        return false;
    };
    results
        .iter()
        .any(|row| row.is_object() && row.get("simulated").is_some_and(is_truthy))
}

pub fn report_has_force_flags(report: &Report) -> bool {
    report.has_force_flags()
}

fn report_has_force_flags_value(report: &Value) -> bool {
    let Some(simulation) = report.get("simulation").and_then(Value::as_object) else {
        return false;
    };
    ["force_shadow", "force_bcn_fallback", "force_no_null_desc"]
        .iter()
        .any(|key| simulation.get(*key).is_some_and(is_truthy))
}

pub fn device_key(report: &Report) -> Result<String, InputError> {
    report.device_key()
}

fn device_key_value(report: &Value) -> Result<String, InputError> {
    let simulated = report_has_simulated_value(report);
    if platform_is_desktop(platform_value(report)) {
        let key = desktop_device_key_value(report)?;
        return Ok(format!("{}{}", key, if simulated { "-sim" } else { "" }));
    }
    let key = driver_backend_value(report).to_lowercase();
    if key.contains('/') || key.contains('\\') || key == "." || key == ".." {
        return Err(InputError::new(format!(
            "report has unusable selected_backend for device_key: {}",
            crate::value::quote_str(&key)
        )));
    }
    Ok(format!("{}{}", key, if simulated { "-sim" } else { "" }))
}

/// The device key of a raw report value (the same key `load_known` and baselines use).
pub fn report_device_key(value: &Value) -> Result<String, InputError> {
    device_key_value(value)
}

fn sanitize_device_key(text: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in text.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    out.chars()
        .take(48)
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn desktop_device_key_value(report: &Value) -> Result<String, InputError> {
    let mut names = Vec::new();
    for (object, key) in [
        ("device", "gpu_renderer"),
        ("device", "driver_name"),
        ("driver_profile", "gpu_name"),
        ("driver_profile", "driver_name"),
        ("driver_profile", "driver_info"),
    ] {
        if let Some(value) = report
            .get(object)
            .and_then(|value| value.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            names.push(value);
        }
    }
    let joined = names.join(" ").to_ascii_lowercase();
    for (needle, key) in [
        ("llvmpipe", "llvmpipe"),
        ("lavapipe", "lavapipe"),
        ("softpipe", "softpipe"),
        ("swiftshader", "swiftshader"),
    ] {
        if joined.contains(needle) {
            return Ok(key.to_string());
        }
    }
    for name in names {
        let key = sanitize_device_key(name);
        if !key.is_empty() {
            return Ok(key);
        }
    }
    Err(InputError::new(
        "desktop report has no Vulkan device name for device_key",
    ))
}
