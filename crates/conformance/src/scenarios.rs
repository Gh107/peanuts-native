// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::{Map, Number, Value};

use crate::error::{InputError, display_path};
use crate::value::{as_number, quote_str};

pub const SCENARIOS_SCHEMA: &str = "peanuts-testlab-scenarios/1";

/// Default upper bound for a tracked-metric regression tolerance widened by
/// the baseline's repeat spread. A tracked rule can override it with
/// `spread_cap_pct` in scenarios.toml.
pub const DEFAULT_SPREAD_CAP_PCT: f64 = 30.0;

#[derive(Clone, Debug)]
pub struct Rule {
    pub raw: Value,
}

impl Rule {
    pub fn raw(&self) -> &Value {
        &self.raw
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.raw.get(key)
    }

    pub fn metric(&self) -> &str {
        self.raw.get("metric").and_then(Value::as_str).unwrap_or("")
    }

    pub fn when(&self) -> Option<&Map<String, Value>> {
        self.raw.get("when").and_then(Value::as_object)
    }

    pub fn better(&self) -> Option<&str> {
        self.raw.get("better").and_then(Value::as_str)
    }

    pub fn regress_pct(&self) -> Option<f64> {
        as_number(self.raw.get("regress_pct"))
    }

    pub fn spread_cap_pct(&self) -> f64 {
        self.raw
            .get("spread_cap_pct")
            .and_then(|value| as_number(Some(value)))
            .unwrap_or(DEFAULT_SPREAD_CAP_PCT)
    }
}

#[derive(Clone, Debug)]
pub struct Scenario {
    pub ident: String,
    pub version: i64,
    pub source: String,
    pub budgets: Vec<Rule>,
    pub tracked: Vec<Rule>,
    /// `new = true`: added after some baselines were recorded. A report without it gets no row for it,
    /// unless its baseline has the scenario (then it is missing, as for any other).
    pub new: bool,
}

#[derive(Clone, Debug)]
pub struct Scenarios {
    order: Vec<String>,
    by_id: HashMap<String, Scenario>,
}

impl Scenarios {
    pub fn get(&self, id: &str) -> Option<&Scenario> {
        self.by_id.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Scenario)> {
        self.order
            .iter()
            .map(|id| (id.as_str(), self.by_id.get(id).expect("ordered scenario")))
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

fn toml_to_json(value: &toml::Value) -> Value {
    match value {
        toml::Value::String(s) => Value::String(s.clone()),
        toml::Value::Integer(i) => Value::Number(Number::from(*i)),
        toml::Value::Float(f) => Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        toml::Value::Boolean(b) => Value::Bool(*b),
        toml::Value::Datetime(dt) => Value::String(dt.to_string()),
        toml::Value::Array(items) => Value::Array(items.iter().map(toml_to_json).collect()),
        toml::Value::Table(table) => {
            let mut map = Map::new();
            for (key, item) in table {
                map.insert(key.clone(), toml_to_json(item));
            }
            Value::Object(map)
        }
    }
}

fn toml_error_line(err: &toml::de::Error, text: &str) -> usize {
    let Some(span) = err.span() else {
        return 1;
    };
    let prefix = &text[..span.start.min(text.len())];
    prefix.chars().filter(|ch| *ch == '\n').count() + 1
}

fn line_containing(text: &str, needle: &str) -> usize {
    for (lineno, line) in text.lines().enumerate() {
        if line.contains(needle) {
            return lineno + 1;
        }
    }
    1
}

fn scenario_key_line(text: &str, sid: &str, key: Option<&str>) -> usize {
    let headers = [
        format!("[scenario.\"{}\"]", sid),
        format!("[scenario.{}]", sid),
    ];
    let lines: Vec<&str> = text.lines().collect();
    let mut header_line = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let stripped = line.trim();
        if headers.iter().any(|header| stripped.starts_with(header)) {
            header_line = index + 1;
            break;
        }
    }
    if header_line == 0 {
        return 1;
    }
    if let Some(key) = key {
        for (index, line) in lines.iter().enumerate().skip(header_line) {
            let stripped = line.trim();
            if stripped.starts_with('[') {
                break;
            }
            if let Some(rest) = stripped.strip_prefix(key) {
                let rest = rest.trim_start();
                if rest.starts_with('=') {
                    return index + 1;
                }
            }
        }
    }
    header_line
}

fn scenario_order_from_text(text: &str) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for line in text.lines() {
        let stripped = line.trim();
        let Some(rest) = stripped.strip_prefix("[scenario.") else {
            continue;
        };
        let Some(rest) = rest.strip_suffix(']') else {
            continue;
        };
        let sid = if rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"') {
            &rest[1..rest.len() - 1]
        } else {
            rest
        };
        if !sid.is_empty() && !order.iter().any(|existing| existing == sid) {
            order.push(sid.to_string());
        }
    }
    order
}

fn validate_rule(rule: &Value, where_: &str, tracked: bool) -> Result<(), InputError> {
    let Some(table) = rule.as_object() else {
        return Err(InputError::new(format!("{}: rule must be a table", where_)));
    };
    let metric = match table.get("metric") {
        Some(Value::String(metric)) if !metric.is_empty() => metric,
        _ => {
            return Err(InputError::new(format!(
                "{}: rule needs a non-empty 'metric'",
                where_
            )));
        }
    };
    if tracked {
        let better = table.get("better").and_then(Value::as_str);
        if !matches!(better, Some("higher") | Some("lower")) {
            return Err(InputError::new(format!(
                "{}: tracked rule {} needs better = 'higher' or 'lower'",
                where_,
                quote_str(metric)
            )));
        }
        let Some(regress_pct) = as_number(table.get("regress_pct")) else {
            return Err(InputError::new(format!(
                "{}: tracked rule {} needs numeric 'regress_pct'",
                where_,
                quote_str(metric)
            )));
        };
        let cap_pct = if let Some(cap) = table.get("spread_cap_pct") {
            match as_number(Some(cap)) {
                Some(value) if value > 0.0 => value,
                _ => {
                    return Err(InputError::new(format!(
                        "{}: tracked rule {} has invalid 'spread_cap_pct' (must be a positive number)",
                        where_,
                        quote_str(metric)
                    )));
                }
            }
        } else {
            DEFAULT_SPREAD_CAP_PCT
        };
        if cap_pct < regress_pct {
            return Err(InputError::new(format!(
                "{}: tracked rule {} has spread_cap_pct {} below regress_pct {}",
                where_,
                quote_str(metric),
                cap_pct,
                regress_pct
            )));
        }
        return Ok(());
    }
    if !["min", "max", "eq"]
        .iter()
        .any(|key| table.contains_key(*key))
    {
        return Err(InputError::new(format!(
            "{}: budget rule {} needs min, max or eq",
            where_,
            quote_str(metric)
        )));
    }
    for key in ["min", "max", "eq"] {
        if let Some(value) = table.get(key) {
            if as_number(Some(value)).is_none() {
                return Err(InputError::new(format!(
                    "{}: budget rule {} has non-numeric {}",
                    where_,
                    quote_str(metric),
                    quote_str(key)
                )));
            }
        }
    }
    if let Some(when) = table.get("when") {
        let Some(when_map) = when.as_object() else {
            return Err(InputError::new(format!(
                "{}: budget rule {} 'when' must be a non-empty table",
                where_,
                quote_str(metric)
            )));
        };
        if when_map.is_empty() {
            return Err(InputError::new(format!(
                "{}: budget rule {} 'when' must be a non-empty table",
                where_,
                quote_str(metric)
            )));
        }
        for (want_metric, want_value) in when_map {
            if as_number(Some(want_value)).is_none() {
                return Err(InputError::new(format!(
                    "{}: budget rule {} has invalid when condition",
                    where_,
                    quote_str(metric)
                )));
            }
            let _ = want_metric;
        }
    }
    Ok(())
}

pub fn load_scenarios(path: &Path) -> Result<Scenarios, InputError> {
    let text = fs::read_to_string(path).map_err(|err| {
        InputError::new(format!(
            "cannot read scenarios {}: {}",
            display_path(path),
            err
        ))
    })?;
    let parsed: toml::Value = toml::from_str(&text).map_err(|err| {
        InputError::new(format!(
            "{}:{}: invalid TOML: {}",
            display_path(path),
            toml_error_line(&err, &text),
            err.message()
        ))
    })?;
    let raw = toml_to_json(&parsed);
    let where_path = display_path(path);
    match raw.get("schema") {
        Some(Value::String(schema)) if schema == SCENARIOS_SCHEMA => {}
        other => {
            let schema = other.unwrap_or(&Value::Null);
            return Err(InputError::new(format!(
                "{}:{}: schema is {}, expected {}",
                where_path,
                line_containing(&text, "schema"),
                crate::value::format_value(schema),
                quote_str(SCENARIOS_SCHEMA)
            )));
        }
    }
    let Some(table) = raw.get("scenario").and_then(Value::as_object) else {
        return Err(InputError::new(format!(
            "{}:{}: missing [scenario] tables",
            where_path,
            line_containing(&text, "[scenario")
        )));
    };
    let header_order = scenario_order_from_text(&text);
    let mut order: Vec<String> = header_order
        .into_iter()
        .filter(|sid| table.contains_key(sid))
        .collect();
    for sid in table.keys() {
        if !order.iter().any(|existing| existing == sid) {
            order.push(sid.clone());
        }
    }
    let mut by_id = HashMap::new();
    for sid in &order {
        let entry = table.get(sid).expect("ordered scenario entry");
        let Some(entry) = entry.as_object() else {
            return Err(InputError::new(format!(
                "{}:{}: scenario {} must be a table",
                where_path,
                scenario_key_line(&text, sid, None),
                quote_str(sid)
            )));
        };
        let version = match entry.get("version") {
            None => 1i64,
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(1),
            Some(_) => {
                return Err(InputError::new(format!(
                    "{}:{}: scenario {} version must be an integer",
                    where_path,
                    scenario_key_line(&text, sid, Some("version")),
                    quote_str(sid)
                )));
            }
        };
        let source = match entry.get("source") {
            Some(Value::String(source)) if !source.is_empty() => source.clone(),
            _ => {
                return Err(InputError::new(format!(
                    "{}:{}: scenario {} needs a 'source' string",
                    where_path,
                    scenario_key_line(&text, sid, Some("source")),
                    quote_str(sid)
                )));
            }
        };
        let budgets_raw = match entry.get("budgets") {
            None => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(_) => {
                return Err(InputError::new(format!(
                    "{}:{}: scenario {} budgets must be a list",
                    where_path,
                    scenario_key_line(&text, sid, Some("budgets")),
                    quote_str(sid)
                )));
            }
        };
        let tracked_raw = match entry.get("tracked") {
            None => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(_) => {
                return Err(InputError::new(format!(
                    "{}:{}: scenario {} tracked must be a list",
                    where_path,
                    scenario_key_line(&text, sid, Some("tracked")),
                    quote_str(sid)
                )));
            }
        };
        let new = match entry.get("new") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return Err(InputError::new(format!(
                    "{}:{}: scenario {} new must be true or false",
                    where_path,
                    scenario_key_line(&text, sid, Some("new")),
                    quote_str(sid)
                )));
            }
        };
        let budgets_line = scenario_key_line(&text, sid, Some("budgets"));
        let budgets_where = format!("{}:{}", where_path, budgets_line);
        let mut budgets = Vec::new();
        for rule in &budgets_raw {
            validate_rule(rule, &budgets_where, false)?;
            budgets.push(Rule { raw: rule.clone() });
        }
        let tracked_line = scenario_key_line(&text, sid, Some("tracked"));
        let tracked_where = format!("{}:{}", where_path, tracked_line);
        let mut tracked = Vec::new();
        for rule in &tracked_raw {
            validate_rule(rule, &tracked_where, true)?;
            tracked.push(Rule { raw: rule.clone() });
        }
        by_id.insert(
            sid.to_string(),
            Scenario {
                ident: sid.to_string(),
                version,
                source,
                budgets,
                tracked,
                new,
            },
        );
    }
    Ok(Scenarios { order, by_id })
}
