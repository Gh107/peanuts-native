// SPDX-License-Identifier: GPL-3.0-only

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
    }
    if !filter.is_empty()
        && !results.iter().any(|row| {
            row.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == filter || id.starts_with(filter))
        })
    {
        return Err(InputError::new(format!(
            "report {}: filter {} matched no scenarios",
            where_,
            crate::value::quote_str(filter)
        )));
    }
    Ok(Report { value: raw })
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
    let key = driver_backend_value(report).to_lowercase();
    if key.contains('/') || key.contains('\\') || key == "." || key == ".." {
        return Err(InputError::new(format!(
            "report has unusable selected_backend for device_key: {}",
            crate::value::quote_str(&key)
        )));
    }
    Ok(format!("{}{}", key, if simulated { "-sim" } else { "" }))
}
