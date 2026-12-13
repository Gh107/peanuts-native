// Peanuts Native Core v2 — Native Packer CLI
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::path::Path;
use std::process::ExitCode;

use pack_bridge::{
    app_baseline_window, extract_archive_to_dir, pack_version, rewrite_nso_file, split_shaders_to_dir,
};
use pnk::ops::{
    compile_profile_file, diff_kit_impact_files, error_json, probe_kit_file, to_json_string,
};
use pnk_format::{PnkError, TrustPolicy};
use serde_json::Value;

fn usage() -> &'static str {
    "peanuts-pack — Peanuts Native Core v2 native build engine CLI

Usage:
  peanuts-pack split-shaders <input_path> <out_dir> [--mode <auto|dir|romfs|pfs0|nup|nso|file>] [--json]
  peanuts-pack extract-archive <archive_path> <out_dir> [--filter <pattern>] [--json]
  peanuts-pack rewrite-nso <nso_path> <out_dir> [--module <name>] [--target <android|apple>] [--json]
  peanuts-pack probe-kit <pnk_path> [--json]
  peanuts-pack compile-profile <runtime_toml> <out_profile_bin> [--baseline <u32>] [--json]
  peanuts-pack diff-kit <pnk_path> <current_pack_dir> [--json]"
}

struct ParsedArgs {
    json: bool,
    help: bool,
    version: bool,
    subcommand: Option<String>,
    rest: Vec<String>,
}

fn parse_global(raw: Vec<String>) -> ParsedArgs {
    let mut json = false;
    let mut help = false;
    let mut version = false;
    let mut positional = Vec::new();
    for arg in raw {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => help = true,
            "-V" | "--version" => version = true,
            _ => positional.push(arg),
        }
    }
    let mut it = positional.into_iter();
    let subcommand = it.next();
    let rest: Vec<String> = it.collect();
    ParsedArgs {
        json,
        help,
        version,
        subcommand,
        rest,
    }
}

fn wrap_ok(json: String) -> String {
    if let Some(rest) = json.strip_prefix('{') {
        if rest == "}" {
            "{\"ok\":true}".to_string()
        } else {
            format!("{{\"ok\":true,{rest}")
        }
    } else {
        json
    }
}

fn run_split_shaders(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut mode: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--mode" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| PnkError::new("usage", "--mode requires a value"))?;
            mode = Some(val.as_str());
        } else if args[i].starts_with("--") {
            return Err(PnkError::new("usage", format!("unknown option {}", args[i])));
        } else {
            positionals.push(args[i].as_str());
        }
        i += 1;
    }
    if positionals.len() < 2 || positionals.len() > 3 {
        return Err(PnkError::new("usage", usage()));
    }
    let mode_str = match (mode, positionals.get(2)) {
        (Some(m), None) => m,
        (None, Some(m)) => m,
        (None, None) => "auto",
        (Some(_), Some(_)) => return Err(PnkError::new("usage", "mode passed twice")),
    };
    let json = split_shaders_to_dir(Path::new(positionals[0]), Path::new(positionals[1]), mode_str)?;
    let v: Value = serde_json::from_str(&json).map_err(|e| PnkError::new("json", e.to_string()))?;
    let human = format!(
        "split-shaders ok (mode={}, shaders={}, unique={}, map={}, elapsed={}ms)",
        v["mode"].as_str().unwrap_or("?"),
        v["shader_count"].as_u64().unwrap_or(0),
        v["unique_count"].as_u64().unwrap_or(0),
        v["map_path"].as_str().unwrap_or("?"),
        v["elapsed_ms"].as_u64().unwrap_or(0)
    );
    Ok((json, human))
}

fn run_extract_archive(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut filter: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--filter" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| PnkError::new("usage", "--filter requires a value"))?;
            filter = Some(val.as_str());
        } else if args[i].starts_with("--") {
            return Err(PnkError::new("usage", format!("unknown option {}", args[i])));
        } else {
            positionals.push(args[i].as_str());
        }
        i += 1;
    }
    if positionals.len() < 2 || positionals.len() > 3 {
        return Err(PnkError::new("usage", usage()));
    }
    let filter_str = match (filter, positionals.get(2)) {
        (Some(f), None) => f,
        (None, Some(f)) => f,
        (None, None) => "",
        (Some(_), Some(_)) => return Err(PnkError::new("usage", "filter passed twice")),
    };
    let json = extract_archive_to_dir(Path::new(positionals[0]), Path::new(positionals[1]), filter_str)?;
    let v: Value = serde_json::from_str(&json).map_err(|e| PnkError::new("json", e.to_string()))?;
    let human = format!(
        "extract-archive ok (format={}, files={}, bytes={}, elapsed={}ms)",
        v["format"].as_str().unwrap_or("?"),
        v["extracted_files"].as_u64().unwrap_or(0),
        v["total_bytes"].as_u64().unwrap_or(0),
        v["elapsed_ms"].as_u64().unwrap_or(0)
    );
    Ok((json, human))
}

fn run_rewrite_nso(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut module_opt: Option<&str> = None;
    let mut target_opt: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--module" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--module requires a value"))?;
                module_opt = Some(val.as_str());
            }
            "--target" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--target requires a value"))?;
                target_opt = Some(val.as_str());
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.len() < 2 || positionals.len() > 4 {
        return Err(PnkError::new("usage", usage()));
    }
    let module_name = match (module_opt, positionals.get(2)) {
        (Some(m), None) => m,
        (None, Some(m)) => m,
        (None, None) => "main",
        (Some(_), Some(_)) => return Err(PnkError::new("usage", "module passed twice")),
    };
    let target = match (target_opt, positionals.get(3)) {
        (Some(t), None) => t,
        (None, Some(t)) => t,
        (None, None) => "android",
        (Some(_), Some(_)) => return Err(PnkError::new("usage", "target passed twice")),
    };
    let sha = rewrite_nso_file(
        Path::new(positionals[0]),
        Path::new(positionals[1]),
        module_name,
        target,
    )?;
    let json = serde_json::json!({
        "ok": true,
        "module": module_name,
        "target": target,
        "patched_sha256": sha,
    })
    .to_string();
    let human = format!("rewrite-nso ok (module={module_name}, target={target}, patched_sha256={sha})");
    Ok((json, human))
}

fn run_probe_kit(args: &[String]) -> Result<(String, String), PnkError> {
    if args.len() != 1 || args[0].starts_with("--") {
        return Err(PnkError::new("usage", usage()));
    }
    let res = probe_kit_file(
        Path::new(&args[0]),
        &TrustPolicy::default(),
        Some(app_baseline_window()),
    )?;
    let json = wrap_ok(to_json_string(&res)?);
    let human = format!(
        "probe-kit ok (id={}, version={}, tier={}, baseline={}, status={})",
        res.id,
        res.version,
        res.tier,
        res.engine_baseline,
        res.baseline_status.as_deref().unwrap_or("unknown")
    );
    Ok((json, human))
}

fn run_compile_profile(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut baseline: Option<u32> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--baseline" {
            i += 1;
            let raw = args
                .get(i)
                .ok_or_else(|| PnkError::new("usage", "--baseline requires a value"))?;
            let val: u32 = raw
                .parse()
                .map_err(|_| PnkError::new("usage", "--baseline must be an unsigned integer"))?;
            baseline = Some(val);
        } else if args[i].starts_with("--") {
            return Err(PnkError::new("usage", format!("unknown option {}", args[i])));
        } else {
            positionals.push(args[i].as_str());
        }
        i += 1;
    }
    if positionals.len() != 2 {
        return Err(PnkError::new("usage", usage()));
    }
    let res = compile_profile_file(Path::new(positionals[0]), Path::new(positionals[1]), baseline)?;
    let json = wrap_ok(to_json_string(&res)?);
    let human = format!(
        "compile-profile ok (title_id={}, preset={}, baseline={}, bytes={}, rules={}, options={})",
        res.title_id, res.engine_preset, res.engine_baseline, res.bytes_written, res.rule_count, res.option_count
    );
    Ok((json, human))
}

fn run_diff_kit(args: &[String]) -> Result<(String, String), PnkError> {
    if args.len() != 2 || args[0].starts_with("--") || args[1].starts_with("--") {
        return Err(PnkError::new("usage", usage()));
    }
    let res = diff_kit_impact_files(Path::new(&args[0]), Path::new(&args[1]), &TrustPolicy::default())?;
    let json = wrap_ok(to_json_string(&res)?);
    let human = format!(
        "diff-kit ok (id={}, action={}, impact={}, changes={})",
        res.id,
        res.action,
        res.impact,
        res.changes.len()
    );
    Ok((json, human))
}

fn dispatch(subcommand: &str, rest: &[String]) -> Result<(String, String), PnkError> {
    match subcommand {
        "split-shaders" => run_split_shaders(rest),
        "extract-archive" => run_extract_archive(rest),
        "rewrite-nso" => run_rewrite_nso(rest),
        "probe-kit" => run_probe_kit(rest),
        "compile-profile" => run_compile_profile(rest),
        "diff-kit" => run_diff_kit(rest),
        other => Err(PnkError::new(
            "usage",
            format!("unknown subcommand {other:?}\n\n{}", usage()),
        )),
    }
}

fn main() -> ExitCode {
    let parsed = parse_global(std::env::args().skip(1).collect());
    if parsed.version && parsed.subcommand.is_none() {
        println!("{}", pack_version());
        return ExitCode::SUCCESS;
    }
    if parsed.help {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let Some(sub) = parsed.subcommand.as_deref() else {
        if parsed.json {
            eprintln!("{}", error_json(&PnkError::new("usage", usage())));
        } else {
            eprintln!("{}", usage());
        }
        return ExitCode::from(2);
    };

    match dispatch(sub, &parsed.rest) {
        Ok((json, human)) => {
            if parsed.json {
                println!("{json}");
            } else {
                println!("{human}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if parsed.json {
                eprintln!("{}", error_json(&err));
            } else {
                eprintln!("error [{}]: {}", err.code, err.message);
            }
            if err.code == "usage" {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
