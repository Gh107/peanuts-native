// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

mod corpus;
mod host;
mod matrix;

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process;

use serde_json::{Value, json};

use conformance::judge::{ACTIONABLE, VERDICTS, VerdictRow, format_counts, format_row};
use conformance::validate_report::OutputFormat;
use conformance::value::quote_str;
use conformance::{
    InputError, JudgeOptions, Report, WarningSink, baseline_spread_warnings, combine_reports,
    compare_device_states, default_known_dir, default_scenarios_path as default_scenarios,
    exit_code, format_json, format_report_json, format_state_warn, format_text, injected_tag,
    is_device_baseline_path, judge_repeated_reports, judge_report, load_known, load_scenarios,
    load_state_sidecar, parse_known_file, repo_root, report_injected, row_is_legacy,
    spread_lines_for, state_thermal_throttled,
};

const USAGE: &str = "usage: conformance-judge <corpus|corpus-times|compare|rejudge|combine|judge-run|report-info|matrix|scenario-list|validate-report|host-run|write-state|device-crash|validate> ...\nSee crates/conformance/README.md for the commands, verdicts and exit codes.";

enum Command {
    Corpus,
    CorpusTimes,
    Compare {
        report: String,
        baseline: Option<String>,
        scenarios: Option<String>,
        known_dir: Option<String>,
        json: bool,
        single_run: bool,
    },
    Rejudge {
        reports: Vec<String>,
        scenarios: Option<String>,
        known_dir: Option<String>,
        json: bool,
        single_run: bool,
    },
    Combine {
        reports: Vec<String>,
        scenarios: Option<String>,
        output: Option<String>,
    },
    JudgeRun {
        reports: Vec<String>,
        combined: Option<String>,
        baseline: Option<String>,
        pre_state: Option<String>,
        scenarios: Option<String>,
        known_dir: Option<String>,
    },
    ReportInfo {
        reports: Vec<String>,
        batch: bool,
    },
    Matrix {
        reports: Vec<String>,
        scenarios: Option<String>,
    },
    ScenarioList {
        scenarios: Option<String>,
    },
    ValidateReport {
        reports: Vec<String>,
        labels: Vec<String>,
        invalid_labels: Vec<String>,
        invalid_reasons: Vec<String>,
        format: OutputFormat,
        scenarios: Option<String>,
        known_dir: Option<String>,
    },
    HostRun,
    WriteState(String),
    DeviceCrash(String),
    Validate {
        scenarios: Option<String>,
        known_dir: Option<String>,
    },
    Help,
}

fn default_certified() -> PathBuf {
    repo_root()
        .join("tests")
        .join("testlab")
        .join("certified.tsv")
}

fn default_baselines_dir() -> PathBuf {
    repo_root()
        .join("tests")
        .join("conformance")
        .join("baselines")
}

fn take_value(args: &[String], index: &mut usize, option: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("option {} requires a value", option))
}

fn split_long_option(arg: &str) -> (String, Option<String>) {
    if let Some((name, value)) = arg.split_once('=') {
        (name.to_string(), Some(value.to_string()))
    } else {
        (arg.to_string(), None)
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let Some(subcommand) = args.first() else {
        return Ok(Command::Help);
    };
    if subcommand == "-h" || subcommand == "--help" {
        return Ok(Command::Help);
    }
    let rest = &args[1..];
    match subcommand.as_str() {
        "corpus" if rest.is_empty() => Ok(Command::Corpus),
        "corpus-times" if rest.is_empty() => Ok(Command::CorpusTimes),
        "compare" => {
            let mut report: Option<String> = None;
            let mut baseline = None;
            let mut scenarios = None;
            let mut known_dir = None;
            let mut json = false;
            let mut single_run = false;
            let mut index = 0usize;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--baseline" => {
                        baseline = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--baseline")?,
                        });
                    }
                    "--scenarios" => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        });
                    }
                    "--known-dir" => {
                        known_dir = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--known-dir")?,
                        });
                    }
                    "--json" => json = true,
                    "--single-run" => single_run = true,
                    "-h" | "--help" => return Ok(Command::Help),
                    _ if rest[index].starts_with('-') => {
                        return Err(format!("unexpected argument {}", quote_str(&rest[index])));
                    }
                    _ => {
                        if report.is_some() {
                            return Err(format!("unexpected argument {}", quote_str(&rest[index])));
                        }
                        report = Some(rest[index].clone());
                    }
                }
                index += 1;
            }
            let Some(report) = report else {
                return Err("missing required argument: report".to_string());
            };
            Ok(Command::Compare {
                report,
                baseline,
                scenarios,
                known_dir,
                json,
                single_run,
            })
        }
        "rejudge" => {
            let mut reports: Vec<String> = Vec::new();
            let mut scenarios = None;
            let mut known_dir = None;
            let mut json = false;
            let mut single_run = false;
            let mut index = 0usize;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--scenarios" => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        });
                    }
                    "--known-dir" => {
                        known_dir = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--known-dir")?,
                        });
                    }
                    "--json" => json = true,
                    "--single-run" => single_run = true,
                    "-h" | "--help" => return Ok(Command::Help),
                    _ if rest[index].starts_with('-') => {
                        return Err(format!("unexpected argument {}", quote_str(&rest[index])));
                    }
                    _ => reports.push(rest[index].clone()),
                }
                index += 1;
            }
            if reports.is_empty() {
                return Err("missing required argument: reports".to_string());
            }
            Ok(Command::Rejudge {
                reports,
                scenarios,
                known_dir,
                json,
                single_run,
            })
        }
        "combine" => {
            let mut reports: Vec<String> = Vec::new();
            let mut scenarios = None;
            let mut output = None;
            let mut index = 0usize;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--scenarios" => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        });
                    }
                    "--output" | "--out" => {
                        output = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, &name)?,
                        });
                    }
                    "--known-dir" => {
                        let _ = match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--known-dir")?,
                        };
                    }
                    "--json" => {}
                    "-h" | "--help" => return Ok(Command::Help),
                    _ if rest[index].starts_with('-') => {
                        return Err(format!("unexpected argument {}", quote_str(&rest[index])));
                    }
                    _ => reports.push(rest[index].clone()),
                }
                index += 1;
            }
            if reports.is_empty() {
                return Err("missing required argument: reports".to_string());
            }
            Ok(Command::Combine {
                reports,
                scenarios,
                output,
            })
        }
        "judge-run" => {
            let mut reports: Vec<String> = Vec::new();
            let mut combined = None;
            let mut baseline = None;
            let mut pre_state = None;
            let mut scenarios = None;
            let mut known_dir = None;
            let mut index = 0usize;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--combined" => {
                        combined = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--combined")?,
                        });
                    }
                    "--baseline" => {
                        baseline = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--baseline")?,
                        });
                    }
                    "--pre-state" => {
                        pre_state = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--pre-state")?,
                        });
                    }
                    "--scenarios" => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        });
                    }
                    "--known-dir" => {
                        known_dir = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--known-dir")?,
                        });
                    }
                    "--json" => {}
                    "-h" | "--help" => return Ok(Command::Help),
                    _ if rest[index].starts_with('-') => {
                        return Err(format!("unexpected argument {}", quote_str(&rest[index])));
                    }
                    _ => reports.push(rest[index].clone()),
                }
                index += 1;
            }
            if reports.is_empty() {
                return Err("missing required argument: reports".to_string());
            }
            Ok(Command::JudgeRun {
                reports,
                combined,
                baseline,
                pre_state,
                scenarios,
                known_dir,
            })
        }
        "report-info" | "matrix" => {
            let matrix = subcommand == "matrix";
            let mut reports = Vec::new();
            let mut batch = false;
            let mut stdin = false;
            let mut scenarios = None;
            let mut index = 0;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--json" if !matrix => {}
                    "--batch" if !matrix => batch = true,
                    "--paths-stdin" => stdin = true,
                    "--scenarios" if matrix => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        })
                    }
                    "-h" | "--help" => return Ok(Command::Help),
                    _ if rest[index].starts_with('-') => {
                        return Err(format!("unexpected argument {}", quote_str(&rest[index])));
                    }
                    _ => reports.push(rest[index].clone()),
                }
                index += 1;
            }
            if stdin {
                if !reports.is_empty() || !(matrix || batch) {
                    return Err("--paths-stdin requires matrix or report-info --batch without positional paths".into());
                }
                reports = serde_json::from_reader(std::io::stdin().lock())
                    .map_err(|e| format!("invalid report path list: {e}"))?;
            }
            if reports.is_empty() {
                return Err("missing required argument: report".to_string());
            }
            if matrix {
                return Ok(Command::Matrix { reports, scenarios });
            }
            if !batch && reports.len() > 1 {
                return Err(format!("unexpected argument {}", quote_str(&reports[1])));
            }
            Ok(Command::ReportInfo { reports, batch })
        }
        "scenario-list" => {
            let mut scenarios = None;
            let mut index = 0usize;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--scenarios" => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        });
                    }
                    "-h" | "--help" => return Ok(Command::Help),
                    _ => return Err(format!("unexpected argument {}", quote_str(&rest[index]))),
                }
                index += 1;
            }
            Ok(Command::ScenarioList { scenarios })
        }
        "validate-report" => {
            let mut reports: Vec<String> = Vec::new();
            let mut labels: Vec<String> = Vec::new();
            let mut invalid_labels: Vec<String> = Vec::new();
            let mut invalid_reasons: Vec<String> = Vec::new();
            let mut format_raw: Option<String> = None;
            let mut scenarios = None;
            let mut known_dir = None;
            let mut index = 0usize;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--" => {
                        index += 1;
                        reports.extend(rest[index..].iter().cloned());
                        break;
                    }
                    "--label" => {
                        labels.push(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--label")?,
                        });
                    }
                    "--invalid-label" => {
                        invalid_labels.push(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--invalid-label")?,
                        });
                    }
                    "--invalid-reason" => {
                        invalid_reasons.push(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--invalid-reason")?,
                        });
                    }
                    "--format" => {
                        format_raw = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--format")?,
                        });
                    }
                    "--scenarios" => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        });
                    }
                    "--known-dir" => {
                        known_dir = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--known-dir")?,
                        });
                    }
                    "-h" | "--help" => return Ok(Command::Help),
                    _ if rest[index].starts_with('-') => {
                        return Err(format!("unexpected argument {}", quote_str(&rest[index])));
                    }
                    _ => reports.push(rest[index].clone()),
                }
                index += 1;
            }
            if reports.is_empty() && invalid_labels.is_empty() {
                return Err("missing required argument: report".to_string());
            }
            if !labels.is_empty() && labels.len() != reports.len() {
                return Err(format!(
                    "expected {} --label value(s), got {}",
                    reports.len(),
                    labels.len()
                ));
            }
            if invalid_labels.len() != invalid_reasons.len() {
                return Err(format!(
                    "expected {} --invalid-reason value(s), got {}",
                    invalid_labels.len(),
                    invalid_reasons.len()
                ));
            }
            let format = match format_raw.as_deref() {
                None => OutputFormat::Text,
                Some(raw) => OutputFormat::parse(raw).ok_or_else(|| {
                    format!(
                        "invalid --format {} (expected text, tsv or md)",
                        quote_str(raw)
                    )
                })?,
            };
            Ok(Command::ValidateReport {
                reports,
                labels,
                invalid_labels,
                invalid_reasons,
                format,
                scenarios,
                known_dir,
            })
        }
        "host-run" if rest.is_empty() => Ok(Command::HostRun),
        "write-state" if rest.len() == 1 => Ok(Command::WriteState(rest[0].clone())),
        "device-crash" if rest.len() == 1 => Ok(Command::DeviceCrash(rest[0].clone())),
        "validate" => {
            let mut scenarios = None;
            let mut known_dir = None;
            let mut index = 0usize;
            while index < rest.len() {
                let (name, inline) = split_long_option(&rest[index]);
                match name.as_str() {
                    "--scenarios" => {
                        scenarios = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--scenarios")?,
                        });
                    }
                    "--known-dir" => {
                        known_dir = Some(match inline {
                            Some(value) => value,
                            None => take_value(rest, &mut index, "--known-dir")?,
                        });
                    }
                    "-h" | "--help" => return Ok(Command::Help),
                    _ => return Err(format!("unexpected argument {}", quote_str(&rest[index]))),
                }
                index += 1;
            }
            Ok(Command::Validate {
                scenarios,
                known_dir,
            })
        }
        other => Err(format!("unknown subcommand {}", quote_str(other))),
    }
}

fn write_stdout(text: &str) -> Result<(), InputError> {
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(text.as_bytes())
        .map_err(|err| InputError::new(err.to_string()))
}

// Write a temporary file beside the target and rename it into place, so an
// existing target (including a hard link to a baseline) is replaced rather
// than written through.
fn write_output_atomically(path: &Path, text: &str) -> Result<(), InputError> {
    static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let fail =
        |err: std::io::Error| InputError::new(format!("cannot write {}: {}", path.display(), err));
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Some(file_name) = path.file_name() else {
        return Err(InputError::new(format!(
            "cannot write {}: not a file path",
            path.display()
        )));
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(
        ".{}.tmp-{}-{}-{}",
        file_name.to_string_lossy(),
        process::id(),
        stamp,
        TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(text.as_bytes())
    })();
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp);
        return Err(fail(err));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(fail(err));
    }
    Ok(())
}

fn print_immediate_warnings(warnings: &WarningSink) {
    for warning in warnings.immediate() {
        eprintln!("testlab: warning: {}", warning);
    }
}

fn print_deferred_warnings(warnings: &[(String, String)], as_json: bool) {
    for (warning, injected) in warnings {
        let line = format!("{}{}", warning, injected_tag(injected));
        if as_json {
            eprintln!("{}", line);
        } else {
            println!("{}", line);
        }
    }
}

fn emit_verdicts(verdicts: &[conformance::VerdictRow], as_json: bool) -> Result<(), InputError> {
    if as_json {
        let text = format_json(verdicts);
        write_stdout(&format!("{}\n", text))
    } else {
        write_stdout(&format_text(verdicts))
    }
}

fn write_json_stdout(value: &Value) -> Result<(), InputError> {
    let text =
        serde_json::to_string_pretty(value).map_err(|err| InputError::new(err.to_string()))?;
    write_stdout(&format!("{}\n", text))
}

fn platform_kind(report: &Report) -> &'static str {
    if report.is_desktop() {
        "desktop/software"
    } else {
        "device"
    }
}

fn ensure_baseline_compatible(
    report: &Report,
    report_path: &Path,
    baseline: &Report,
    baseline_path: &Path,
) -> Result<(), InputError> {
    if report.is_desktop() == baseline.is_desktop() {
        return Ok(());
    }
    Err(InputError::new(format!(
        "platform mismatch: report {} is {} (platform {}), baseline {} is {} (platform {}); desktop/software reports are correctness-only and never mix with device baselines",
        conformance::error::display_path(report_path),
        platform_kind(report),
        quote_str(report.platform_label()),
        conformance::error::display_path(baseline_path),
        platform_kind(baseline),
        quote_str(baseline.platform_label())
    )))
}

fn ensure_same_platform<'a>(
    reports: impl IntoIterator<Item = (&'a Report, &'a Path)>,
    action: &str,
) -> Result<(), InputError> {
    let mut desktop: Option<(&Report, &Path)> = None;
    let mut device: Option<(&Report, &Path)> = None;
    for (report, path) in reports {
        if report.is_desktop() {
            desktop.get_or_insert((report, path));
        } else {
            device.get_or_insert((report, path));
        }
    }
    let (Some((desktop_report, desktop_path)), Some((device_report, device_path))) =
        (desktop, device)
    else {
        return Ok(());
    };
    Err(InputError::new(format!(
        "cannot {action} desktop/software report {} (platform {}) together with device report {} (platform {}); desktop reports are correctness-only and never mix with device runs",
        conformance::error::display_path(desktop_path),
        quote_str(desktop_report.platform_label()),
        conformance::error::display_path(device_path),
        quote_str(device_report.platform_label())
    )))
}

fn build_report_info(path: &Path) -> Result<Value, InputError> {
    let report = Report::load(path)?;
    let state = load_state_sidecar(path)?;
    let key = report.device_key()?;
    let legacy = report.results().iter().any(row_is_legacy);
    let injected = report_injected(&report, state.as_ref());
    let device = report.get("device").and_then(Value::as_object);
    let model = device
        .and_then(|map| map.get("model"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ram_total_mb = device
        .and_then(|map| map.get("ram_total_mb"))
        .cloned()
        .unwrap_or(Value::Null);
    let commit = match report.get("commit") {
        Some(Value::String(text)) => Value::String(text.clone()),
        _ => Value::Null,
    };
    let results: Vec<Value> = report
        .results()
        .iter()
        .filter_map(|row| {
            let id = row.get("id").and_then(Value::as_str)?;
            let status = row.get("status").and_then(Value::as_str).unwrap_or("");
            Some(json!({"id": id, "status": status}))
        })
        .collect();
    Ok(json!({
        "device_key": key,
        "state": state,
        "platform": report.platform_label(),
        "is_desktop": report.is_desktop(),
        "simulated": report.has_simulated(),
        "force_flags": report.has_force_flags(),
        "legacy": legacy,
        "injected": injected,
        "commit": commit,
        "model": model,
        "ram_total_mb": ram_total_mb,
        "results": results,
    }))
}

// Device runs historically omit NOT-RUN from the counts line.
fn device_counts(rows: &[VerdictRow]) -> String {
    let names = VERDICTS.strip_suffix(&["NOT-RUN"]).unwrap_or(VERDICTS);
    format_counts(rows, names)
}

fn run_validate(scenarios_path: &Path, known_dir: &Path) -> Result<Value, InputError> {
    let scenarios = load_scenarios(scenarios_path)?;
    if scenarios.is_empty() {
        return Err(InputError::new(format!(
            "scenarios {}: no scenarios defined",
            conformance::error::display_path(scenarios_path)
        )));
    }
    if !known_dir.is_dir() {
        return Err(InputError::new(format!(
            "known path is not a directory: {}",
            conformance::error::display_path(known_dir)
        )));
    }
    let read_dir = fs::read_dir(known_dir).map_err(|err| {
        InputError::new(format!(
            "cannot read known failures {}: {}",
            conformance::error::display_path(known_dir),
            err
        ))
    })?;
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|err| InputError::new(err.to_string()))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("tsv") {
            files.push(path);
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(InputError::new(format!(
            "known directory has no *.tsv files: {}",
            conformance::error::display_path(known_dir)
        )));
    }
    let mut known_rows = 0usize;
    for path in &files {
        let rows = parse_known_file(path)?;
        known_rows += rows.len();
        for entry in &rows {
            match scenarios.get(&entry.scenario_id) {
                None => eprintln!(
                    "testlab: warning: {}: known scenario {} has no scenarios.toml entry",
                    conformance::error::display_path(path),
                    quote_str(&entry.scenario_id)
                ),
                Some(scenario) if scenario.version != entry.version => eprintln!(
                    "testlab: warning: {}: known scenario {} version {} differs from scenarios.toml version {}",
                    conformance::error::display_path(path),
                    quote_str(&entry.scenario_id),
                    entry.version,
                    scenario.version
                ),
                _ => {}
            }
        }
    }
    let scenario_ids: Vec<Value> = scenarios
        .ids()
        .map(|id| Value::String(id.to_string()))
        .collect();
    Ok(json!({
        "scenarios": scenarios.len(),
        "scenario_ids": scenario_ids,
        "known_files": files.len(),
        "known_rows": known_rows,
    }))
}

fn run_scenario_list(scenarios_path: &Path) -> Result<Value, InputError> {
    let scenarios = load_scenarios(scenarios_path)?;
    let ids: Vec<Value> = scenarios
        .ids()
        .map(|id| Value::String(id.to_string()))
        .collect();
    let mut sources = serde_json::Map::new();
    let mut envs = serde_json::Map::new();
    for (id, scenario) in scenarios.iter() {
        sources.insert(id.to_string(), Value::String(scenario.source.clone()));
        if !scenario.env.is_empty() {
            let mut map = serde_json::Map::new();
            for (key, value) in &scenario.env {
                map.insert(key.clone(), Value::String(value.clone()));
            }
            envs.insert(id.to_string(), Value::Object(map));
        }
    }
    Ok(json!({"ids": ids, "sources": sources, "env": envs}))
}

fn checked_baseline(
    report: &Report,
    report_path: &Path,
    baseline_path: &Path,
) -> Result<(Report, Option<Value>), InputError> {
    let baseline_loaded = Report::load(baseline_path)?;
    ensure_baseline_compatible(report, report_path, &baseline_loaded, baseline_path)?;
    let baseline_state = load_state_sidecar(baseline_path)?;
    let baseline_injected = report_injected(&baseline_loaded, baseline_state.as_ref());
    if !baseline_injected.is_empty() {
        return Err(InputError::new(format!(
            "baseline {} is an injected report (injected={}); injected reports cannot be used as baselines",
            conformance::error::display_path(baseline_path),
            baseline_injected
        )));
    }
    let current_key = report.device_key()?;
    let baseline_key = baseline_loaded.device_key()?;
    if current_key != baseline_key {
        return Err(InputError::new(format!(
            "baseline device_key mismatch: report {} is {}, baseline {} is {}; a simulated report never compares against a real one",
            conformance::error::display_path(report_path),
            quote_str(&current_key),
            conformance::error::display_path(baseline_path),
            quote_str(&baseline_key)
        )));
    }
    Ok((baseline_loaded, baseline_state))
}

fn load_reports(paths: &[String]) -> Result<Vec<Report>, InputError> {
    paths
        .iter()
        .map(|path| Report::load(Path::new(path)))
        .collect()
}

fn ensure_same_device_key(
    reports: &[Report],
    mut expected: Option<String>,
) -> Result<(), InputError> {
    for report in reports {
        let key = report.device_key()?;
        if let Some(first) = &expected {
            if first != &key {
                return Err(InputError::new(format!(
                    "runs disagreed on device_key: {first}, {key}"
                )));
            }
        } else {
            expected = Some(key);
        }
    }
    Ok(())
}

fn run_judge_run(
    reports: &[String],
    combined: Option<&str>,
    baseline: Option<&str>,
    pre_state: Option<&str>,
    scenarios_path: &Path,
    known_dir: &Path,
) -> Result<Value, InputError> {
    let combined_path_text = combined.unwrap_or(&reports[0]);
    let combined_path = PathBuf::from(combined_path_text);
    let combined_report = Report::load(&combined_path)?;
    let key = combined_report.device_key()?;
    let raw_reports = load_reports(reports)?;
    let (baseline_report, baseline_state) = if let Some(path) = baseline {
        let (report, state) = checked_baseline(&combined_report, &combined_path, Path::new(path))?;
        (Some(report), state)
    } else {
        (None, None)
    };
    let mut platform_reports: Vec<(&Report, &Path)> = raw_reports
        .iter()
        .zip(reports.iter())
        .map(|(report, path)| (report, Path::new(path)))
        .collect();
    platform_reports.push((&combined_report, combined_path.as_path()));
    if let (Some(loaded), Some(path)) = (baseline_report.as_ref(), baseline.map(Path::new)) {
        platform_reports.push((loaded, path));
    }
    ensure_same_platform(platform_reports, "judge-run")?;
    ensure_same_device_key(&raw_reports, Some(key.clone()))?;
    let scenarios = load_scenarios(scenarios_path)?;
    let known = load_known(known_dir, &key)?;
    let current_state = load_state_sidecar(&combined_path)?;
    let state_diffs = match (current_state.as_ref(), baseline_state.as_ref()) {
        (Some(current), Some(base)) => compare_device_states(Some(current), Some(base)),
        _ => Vec::new(),
    };
    let pre_state_value: Option<Value> = match pre_state {
        Some(text) => Some(
            serde_json::from_str(text)
                .map_err(|err| InputError::new(format!("invalid JSON in pre-state: {}", err)))?,
        ),
        None => None,
    };
    let thermal_throttled =
        state_thermal_throttled(&[pre_state_value.as_ref(), current_state.as_ref()]);
    let injected = report_injected(&combined_report, current_state.as_ref());
    let options = JudgeOptions {
        state_diffs: state_diffs.clone(),
        thermal_throttled,
        injected,
        single_run: raw_reports.len() == 1,
    };
    let mut warnings = WarningSink::new();
    let verdicts = if raw_reports.len() == 1 {
        judge_report(
            &combined_report,
            &scenarios,
            &known,
            baseline_report.as_ref(),
            &options,
            &mut warnings,
        )
    } else {
        judge_repeated_reports(
            &raw_reports,
            &combined_report,
            &scenarios,
            &known,
            baseline_report.as_ref(),
            &options,
            &mut warnings,
        )
    };
    for warning in warnings.immediate() {
        eprintln!("testlab: warning: {}", warning);
    }
    let spread_lines = if raw_reports.len() > 1 {
        spread_lines_for(&combined_report, &scenarios)
    } else {
        Vec::new()
    };
    let baseline_warnings = baseline_spread_warnings(&combined_report, &scenarios);
    let mut sources = serde_json::Map::new();
    for (id, scenario) in scenarios.iter() {
        sources.insert(id.to_string(), Value::String(scenario.source.clone()));
    }
    let lines: Vec<_> = verdicts
        .iter()
        .map(|row| {
            let mut line = format_row(row);
            if ACTIONABLE.contains(&row.verdict.as_str())
                || matches!(row.verdict.as_str(), "KNOWN" | "REGRESSION?")
            {
                let source = scenarios
                    .get(&row.id)
                    .map(|s| s.source.as_str())
                    .unwrap_or("tests/conformance/scenarios.toml");
                line.push_str("; source: ");
                line.push_str(source);
            }
            line
        })
        .collect();
    let code = exit_code(&verdicts);
    Ok(json!({
        "lines": lines,
        "counts": device_counts(&verdicts),
        "run_tag": injected_tag(&options.injected),
        "verdicts": serde_json::to_value(&verdicts).map_err(|err| InputError::new(err.to_string()))?,
        "warnings": warnings.deferred(),
        "state_warn": format_state_warn(&state_diffs),
        "spread_lines": spread_lines,
        "baseline_warnings": baseline_warnings,
        "sources": sources,
        "exit_code": code,
    }))
}

fn stdin_json<T: serde::de::DeserializeOwned>() -> Result<T, InputError> {
    serde_json::from_reader(std::io::stdin().lock())
        .map_err(|e| InputError::new(format!("invalid JSON input: {e}")))
}

fn run_command(command: Command) -> Result<i32, InputError> {
    match command {
        Command::WriteState(report) => {
            let path = conformance::write_state_sidecar(Path::new(&report), &stdin_json()?)
                .map_err(|e| InputError::new(format!("cannot write state for {report}: {e}")))?;
            write_json_stdout(&json!(path))?;
            Ok(0)
        }
        Command::HostRun => {
            write_json_stdout(&host::render(stdin_json()?))?;
            Ok(0)
        }
        Command::Corpus => {
            write_json_stdout(&corpus::judge(stdin_json()?)?)?;
            Ok(0)
        }
        Command::CorpusTimes => {
            write_json_stdout(&corpus::timings(stdin_json()?))?;
            Ok(0)
        }
        Command::Help => {
            println!("{}", USAGE);
            println!("Device runner helper: conformance-judge device-crash <reason>");
            Ok(0)
        }
        Command::Compare {
            report,
            baseline,
            scenarios,
            known_dir,
            json,
            single_run,
        } => {
            let report_path = PathBuf::from(&report);
            let report = Report::load(&report_path)?;
            let current_state = load_state_sidecar(&report_path)?;
            let injected = report_injected(&report, current_state.as_ref());
            let mut baseline_report: Option<Report> = None;
            let mut state_diffs: Vec<String> = Vec::new();
            let mut thermal_throttled = false;
            if let Some(baseline_path_text) = baseline {
                let baseline_path = PathBuf::from(&baseline_path_text);
                let (baseline_loaded, baseline_state) =
                    checked_baseline(&report, &report_path, &baseline_path)?;
                if current_state.is_some() && baseline_state.is_some() {
                    state_diffs =
                        compare_device_states(current_state.as_ref(), baseline_state.as_ref());
                }
                thermal_throttled = state_thermal_throttled(&[current_state.as_ref()]);
                baseline_report = Some(baseline_loaded);
            }
            let scenarios_path = scenarios
                .map(PathBuf::from)
                .unwrap_or_else(default_scenarios);
            let known_path = known_dir
                .map(PathBuf::from)
                .unwrap_or_else(default_known_dir);
            let scenarios = load_scenarios(&scenarios_path)?;
            let key = report.device_key()?;
            let known = load_known(&known_path, &key)?;
            let mut warnings = WarningSink::new();
            let options = JudgeOptions {
                state_diffs: state_diffs.clone(),
                thermal_throttled,
                injected: injected.clone(),
                single_run,
            };
            let verdicts = judge_report(
                &report,
                &scenarios,
                &known,
                baseline_report.as_ref(),
                &options,
                &mut warnings,
            );
            print_immediate_warnings(&warnings);
            let deferred: Vec<(String, String)> = warnings
                .deferred()
                .iter()
                .map(|warning| (warning.clone(), injected.clone()))
                .collect();
            print_deferred_warnings(&deferred, json);
            if !state_diffs.is_empty() {
                let tag = injected_tag(&injected);
                let warn = format!("{}{}", format_state_warn(&state_diffs), tag);
                if json {
                    eprintln!("{}", warn);
                } else {
                    println!("{}", warn);
                }
            }
            emit_verdicts(&verdicts, json)?;
            Ok(exit_code(&verdicts))
        }
        Command::Rejudge {
            reports,
            scenarios,
            known_dir,
            json,
            single_run,
        } => {
            let mut loaded: Vec<(PathBuf, Report)> = Vec::new();
            for path in &reports {
                let report_path = PathBuf::from(path);
                let report = Report::load(&report_path)?;
                loaded.push((report_path, report));
            }
            ensure_same_platform(
                loaded.iter().map(|(path, report)| (report, path.as_path())),
                "rejudge",
            )?;
            let scenarios_path = scenarios
                .map(PathBuf::from)
                .unwrap_or_else(default_scenarios);
            let known_path = known_dir
                .map(PathBuf::from)
                .unwrap_or_else(default_known_dir);
            let scenarios = load_scenarios(&scenarios_path)?;
            let mut verdicts = Vec::new();
            let mut immediate_warnings: Vec<String> = Vec::new();
            let mut deferred_warnings: Vec<(String, String)> = Vec::new();
            for (path, report) in &loaded {
                let key = match report.device_key() {
                    Ok(key) => key,
                    Err(err) => {
                        for warning in &immediate_warnings {
                            eprintln!("testlab: warning: {}", warning);
                        }
                        return Err(err);
                    }
                };
                let known = match load_known(&known_path, &key) {
                    Ok(known) => known,
                    Err(err) => {
                        for warning in &immediate_warnings {
                            eprintln!("testlab: warning: {}", warning);
                        }
                        return Err(err);
                    }
                };
                let state = match load_state_sidecar(path) {
                    Ok(state) => state,
                    Err(err) => {
                        for warning in &immediate_warnings {
                            eprintln!("testlab: warning: {}", warning);
                        }
                        return Err(err);
                    }
                };
                let injected = report_injected(report, state.as_ref());
                let options = JudgeOptions {
                    injected: injected.clone(),
                    single_run,
                    ..JudgeOptions::default()
                };
                let mut local = WarningSink::new();
                verdicts.extend(judge_report(
                    report, &scenarios, &known, None, &options, &mut local,
                ));
                immediate_warnings.extend(local.immediate().iter().cloned());
                for warning in local.deferred() {
                    deferred_warnings.push((warning.clone(), injected.clone()));
                }
            }
            for warning in &immediate_warnings {
                eprintln!("testlab: warning: {}", warning);
            }
            print_deferred_warnings(&deferred_warnings, json);
            emit_verdicts(&verdicts, json)?;
            Ok(exit_code(&verdicts))
        }
        Command::Combine {
            reports,
            scenarios,
            output,
        } => {
            let loaded = load_reports(&reports)?;
            ensure_same_platform(
                reports
                    .iter()
                    .zip(loaded.iter())
                    .map(|(path, report)| (report, Path::new(path))),
                "combine",
            )?;
            ensure_same_device_key(&loaded, None)?;
            let scenarios_path = scenarios
                .map(PathBuf::from)
                .unwrap_or_else(default_scenarios);
            let scenarios = load_scenarios(&scenarios_path)?;
            let combined = combine_reports(&loaded, &scenarios)?;
            let text = format_report_json(combined.value());
            if let Some(output) = output.as_deref() {
                if combined.is_desktop() && is_device_baseline_path(Path::new(output)) {
                    return Err(InputError::new(format!(
                        "refusing to write desktop/software report to device baseline path {}; desktop reports are correctness-only and never device baselines",
                        conformance::error::display_path(Path::new(output))
                    )));
                }
            }
            match output {
                Some(output) => {
                    write_output_atomically(Path::new(&output), &text)?;
                }
                None => write_stdout(&text)?,
            }
            Ok(0)
        }
        Command::JudgeRun {
            reports,
            combined,
            baseline,
            pre_state,
            scenarios,
            known_dir,
        } => {
            let scenarios_path = scenarios
                .map(PathBuf::from)
                .unwrap_or_else(default_scenarios);
            let known_path = known_dir
                .map(PathBuf::from)
                .unwrap_or_else(default_known_dir);
            let result = run_judge_run(
                &reports,
                combined.as_deref(),
                baseline.as_deref(),
                pre_state.as_deref(),
                &scenarios_path,
                &known_path,
            )?;
            write_json_stdout(&result)?;
            Ok(0)
        }
        Command::Matrix { reports, scenarios } => {
            let scenarios = load_scenarios(
                &scenarios
                    .map(PathBuf::from)
                    .unwrap_or_else(default_scenarios),
            )?;
            let mut rows = Vec::new();
            for path in reports {
                rows.push(build_report_info(Path::new(&path))?);
            }
            write_stdout(&matrix::render(&rows, scenarios.ids()))?;
            Ok(0)
        }
        Command::ReportInfo { reports, batch } => {
            let info = if batch {
                Value::Array(
                    reports
                        .iter()
                        .map(|path| {
                            build_report_info(Path::new(path))
                                .unwrap_or_else(|err| json!({"error": err.to_string()}))
                        })
                        .collect(),
                )
            } else {
                build_report_info(Path::new(&reports[0]))?
            };
            write_json_stdout(&info)?;
            Ok(0)
        }
        Command::ScenarioList { scenarios } => {
            let scenarios_path = scenarios
                .map(PathBuf::from)
                .unwrap_or_else(default_scenarios);
            let result = run_scenario_list(&scenarios_path)?;
            write_json_stdout(&result)?;
            Ok(0)
        }
        Command::ValidateReport {
            reports,
            labels,
            invalid_labels,
            invalid_reasons,
            format,
            scenarios,
            known_dir,
        } => {
            let scenarios_path = scenarios
                .map(PathBuf::from)
                .unwrap_or_else(default_scenarios);
            let known_path = known_dir
                .map(PathBuf::from)
                .unwrap_or_else(default_known_dir);
            let (output, code) = conformance::validate_report::validate_inputs_with_failures(
                &scenarios_path,
                &known_path,
                &default_certified(),
                &default_baselines_dir(),
                &reports,
                &labels,
                &invalid_labels,
                &invalid_reasons,
                format,
            )?;
            write_stdout(&output)?;
            Ok(code)
        }
        Command::DeviceCrash(reason) => {
            let row = VerdictRow {
                verdict: "NEW-FAIL".into(),
                id: "nxconformance".into(),
                path: "device".into(),
                simulated: false,
                injected: String::new(),
                reason: format!("{reason}; source: app/host/nxconformance.c"),
            };
            write_json_stdout(
                &json!({"lines": [format_row(&row)], "counts": device_counts(&[row])}),
            )?;
            Ok(0)
        }
        Command::Validate {
            scenarios,
            known_dir,
        } => {
            let scenarios_path = scenarios
                .map(PathBuf::from)
                .unwrap_or_else(default_scenarios);
            let known_path = known_dir
                .map(PathBuf::from)
                .unwrap_or_else(default_known_dir);
            let result = run_validate(&scenarios_path, &known_path)?;
            write_json_stdout(&result)?;
            Ok(0)
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let code = match parse_args(&args) {
        Ok(command) => match run_command(command) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("testlab: {}", err);
                2
            }
        },
        Err(err) => {
            eprintln!("{}", USAGE);
            println!("Device runner helper: conformance-judge device-crash <reason>");
            eprintln!("error: {}", err);
            2
        }
    };
    process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage_commands() -> Vec<String> {
        let start = USAGE.find('<').expect("usage opens <") + 1;
        let end = USAGE[start..].find('>').expect("usage closes >") + start;
        USAGE[start..end]
            .split('|')
            .map(|name| name.trim().to_string())
            .collect()
    }

    // Every top-level `match subcommand.as_str()` arm in parse_args, including
    // alternates such as `"combine" | "merge2"`, must appear in USAGE and the
    // other way round.
    fn parse_args_commands() -> Vec<String> {
        let source = include_str!("main.rs");
        let marker = "match subcommand.as_str() {";
        let start = source.find(marker).expect("parse_args match") + marker.len();
        let mut commands = Vec::new();
        for line in source[start..].lines() {
            if line == "    }" {
                break;
            }
            let Some(rest) = line.strip_prefix("        ") else {
                continue;
            };
            if !rest.starts_with('"') {
                continue;
            }
            let Some((arms, _)) = rest.split_once("=>") else {
                continue;
            };
            for part in arms.split('"').skip(1).step_by(2) {
                commands.push(part.to_string());
            }
        }
        commands
    }

    #[test]
    fn usage_lists_exactly_the_parse_args_subcommands() {
        let usage = usage_commands();
        assert!(!usage.is_empty(), "no commands in USAGE");
        assert_eq!(parse_args_commands(), usage);
    }
}
