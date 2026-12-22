// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Value helpers for judgement reasons, scenario checks and diagnostics.

use serde_json::{Number, Value};
use std::cmp::Ordering;

pub fn parse_int(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<i64>().ok()
}

pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i != 0
            } else if let Some(u) = n.as_u64() {
                u != 0
            } else if let Some(f) = n.as_f64() {
                f != 0.0
            } else {
                false
            }
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

/// Bools are 1/0, finite JSON numbers become floats.
pub fn as_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i as f64)
            } else if let Some(u) = n.as_u64() {
                Some(u as f64)
            } else {
                let f = n.as_f64()?;
                if f.is_finite() { Some(f) } else { None }
            }
        }
        _ => None,
    }
}

fn float_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    format!("{:?}", value)
}

pub fn quote_str(value: &str) -> String {
    format!("{:?}", value)
}

pub fn format_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn number_text(number: &Number) -> String {
    if let Some(i) = number.as_i64() {
        i.to_string()
    } else if let Some(u) = number.as_u64() {
        u.to_string()
    } else if let Some(f) = number.as_f64() {
        float_text(f)
    } else {
        number.to_string()
    }
}

pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_text(n),
        other => format_value(other),
    }
}

pub fn fmt_metric(value: Option<&Value>) -> String {
    match value {
        Some(Value::Bool(b)) => if *b { "1" } else { "0" }.to_string(),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                format!("{:.2}", f)
            } else {
                n.to_string()
            }
        }
        Some(other) => value_text(other),
        None => "null".to_string(),
    }
}

pub fn fmt_limit(value: Option<&Value>) -> String {
    match value {
        Some(value) => value_text(value),
        None => "null".to_string(),
    }
}

pub fn fmt_pct(value: Option<&Value>) -> String {
    match as_number(value) {
        Some(number) => fmt_pct_number(number),
        None => value_text(value.unwrap_or(&Value::Null)),
    }
}

pub fn fmt_pct_number(number: f64) -> String {
    if number == number.trunc() {
        if number == 0.0 {
            "0".to_string()
        } else {
            format!("{:.0}", number)
        }
    } else {
        format!("{:.2}", number)
    }
}

pub fn fmt_state_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Null) | None => "none".to_string(),
        Some(other) => value_text(other),
    }
}

pub fn values_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Bool(a), Value::Number(b)) | (Value::Number(b), Value::Bool(a)) => {
            let wanted = if *a { 1.0 } else { 0.0 };
            number_eq_float(b, wanted)
        }
        (Value::Number(a), Value::Number(b)) => number_eq(a, b),
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| values_equal(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|other| values_equal(v, other)))
        }
        _ => false,
    }
}

fn number_eq(a: &Number, b: &Number) -> bool {
    match (number_as_i128(a), number_as_i128(b)) {
        (Some(x), Some(y)) => x == y,
        _ => {
            let Some(x) = a.as_f64() else {
                return false;
            };
            let Some(y) = b.as_f64() else {
                return false;
            };
            x == y
        }
    }
}

fn number_as_i128(n: &Number) -> Option<i128> {
    if let Some(i) = n.as_i64() {
        Some(i as i128)
    } else {
        n.as_u64().map(|u| u as i128)
    }
}

fn number_eq_float(n: &Number, wanted: f64) -> bool {
    if let Some(i) = number_as_i128(n) {
        wanted == i as f64
    } else {
        n.as_f64().is_some_and(|f| f == wanted)
    }
}

pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

pub fn round_to(value: f64, digits: usize) -> f64 {
    let formatted = format!("{:.*}", digits, value);
    formatted.parse::<f64>().unwrap_or(value)
}
