// Peanuts Native — Native Packer CLI
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

mod build_cmd;
mod inspect_cmd;

use std::path::Path;
use std::process::ExitCode;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use pack_pipeline::{
    app_baseline_window, extract_archive_to_dir, feed::verify_and_filter_feed, inspect_uepak_json,
    inspect_unityfs_json, pack_version, parse_spv_pass_spec, rewrite_nso_file_with_variant,
    rewrite_pack_modules, split_shaders_to_dir_with_profile, spv_passes_run,
    streaming_overlay::plan_streaming_overlay,
};
use pnk::ops::{
    compile_profile_file, diff_kit_impact_files, error_json, probe_kit_file, to_json_string,
};
use pnk_format::{PnkError, TrustPolicy};
use serde_json::Value;

fn usage() -> &'static str {
    "peanuts-pack — Peanuts Native native build engine CLI

Usage:
  peanuts-pack build <input> [--out <dir>] [--keys <prod.keys>] [--update <ver>] [-J <n>] [--no-shaders] [--any-version] [--force-nup] [--dry-run] [--own-profile] [--made-by <str>] [--pnk <path>] [--profile-dir <dir>] [--sdk-patches <tsv>] [--repo-root <dir>] [--variant <name>] [--xlate-lib <lib>] [--spirv-val-lib <lib>] [--shader-cache <dir>] [--no-val] [--check-shaders] [--events <jsonl|legacy>] [--json]
  peanuts-pack can-build <input> [--profile-dir <dir>] [--env KEY=VAL]... [--json]
  peanuts-pack probe <input>... --keys <prod.keys> [--json]
  peanuts-pack verify-nup <nup_path> [--list] [--json]
  peanuts-pack bench [<input>] [--profile-dir <dir>] [--out <dir>] [--sdk-patches <tsv>] [--repo-root <dir>] [--xlate-lib <lib>] [--spirv-val-lib <lib>] [--shader-cache <dir>] [--no-val] [--no-shaders] [-J <n>] [--iterations <n>] [--json]
  peanuts-pack split-shaders <input_path> <out_dir> [--mode <auto|dir|romfs|pfs0|nup|nso|uepak|ushaderbytecode|unityfs|file|nspdirect>] [--profile <game.tsv>] [--json]
  peanuts-pack extract-archive <archive_path> <out_dir> [--filter <pattern>] [--json]
  peanuts-pack rewrite-nso <nso_path> <out_dir> [--module <name>] [--target <android|apple>] [--patches <tsv>]... [--match-rules <json>] [--game-tsv <game.tsv>] [--variant <name>] [--json]
  peanuts-pack rewrite-pack <dump_path> <out_pack_dir> <game_dir> [--sdk-patches <tsv>] [--modules <csv>] [--variant <name>] [--json]
  peanuts-pack probe-kit <pnk_path> [--json]
  peanuts-pack compile-profile <runtime_toml> <out_profile_bin> [--baseline <u32>] [--json]
  peanuts-pack diff-kit <pnk_path> <current_pack_dir> [--json]
  peanuts-pack spv-pass <in_spv> [<out_spv>] (--pass <id[:arg1,arg2]>... | --passes <spec>) [--json]
  peanuts-pack inspect-uepak <pak_path> [--key <64_hex_chars>] [--list] [--json]
  peanuts-pack inspect-unityfs <bundle_path> [--list] [--json]
  peanuts-pack verify-feed <feed_json_path> <sig_hex> <pubkey_hex> [--installed <installed_json_path>] [--json]
  peanuts-pack plan-overlay <input_path> [--pnk <pnk_path>] [--spec <spec_json_path>] [--json]
  peanuts-pack inspect <runtime_toml|dir|pnk_path> [--json]
  peanuts-pack audit-kits <kits_dir> [--json]"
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
    let mut profile: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--mode" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| PnkError::new("usage", "--mode requires a value"))?;
            mode = Some(val.as_str());
        } else if args[i] == "--profile" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| PnkError::new("usage", "--profile requires a game.tsv"))?;
            profile = Some(val.as_str());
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
    let json = split_shaders_to_dir_with_profile(Path::new(positionals[0]), Path::new(positionals[1]), mode_str, profile.map(Path::new))?;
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
    let mut patches: Vec<&Path> = Vec::new();
    let mut game_opt: Option<&str> = None;
    let mut rules_opt: Option<&str> = None;
    let mut variant_opt: Option<&str> = None;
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
            "--patches" => {
                i += 1;
                patches.push(Path::new(args.get(i).ok_or_else(|| PnkError::new("usage", "--patches requires a value"))?.as_str()));
            }
            "--match-rules" => {
                i += 1;
                rules_opt = Some(args.get(i).ok_or_else(|| PnkError::new("usage", "--match-rules requires a value"))?.as_str());
            }
            "--game-tsv" => {
                i += 1;
                game_opt = Some(args.get(i).ok_or_else(|| PnkError::new("usage", "--game-tsv requires a value"))?.as_str());
            }
            "--variant" => {
                i += 1;
                variant_opt = Some(args.get(i).ok_or_else(|| PnkError::new("usage", "--variant requires a value"))?.as_str());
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
    let (sha, log) = rewrite_nso_file_with_variant(
        Path::new(positionals[0]),
        Path::new(positionals[1]),
        module_name,
        target,
        &patches,
        rules_opt.map(Path::new),
        game_opt.map(Path::new),
        variant_opt,
    )?;
    let json = serde_json::json!({
        "ok": true,
        "module": module_name,
        "target": target,
        "patched_sha256": sha,
        "log": log,
    })
    .to_string();
    let lines: String = log.iter().map(|l| format!("{l}\n")).collect();
    let human = format!("{lines}rewrite-nso ok (module={module_name}, target={target}, patched_sha256={sha})");
    Ok((json, human))
}

fn run_rewrite_pack(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut sdk_patches_opt: Option<&str> = None;
    let mut modules_csv: &str = "";
    let mut variant_opt: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--sdk-patches" => {
                i += 1;
                sdk_patches_opt = Some(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--sdk-patches requires a value"))?
                        .as_str(),
                );
            }
            "--modules" => {
                i += 1;
                modules_csv = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--modules requires a value"))?
                    .as_str();
            }
            "--variant" => {
                i += 1;
                variant_opt = Some(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--variant requires a value"))?
                        .as_str(),
                );
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.len() != 3 {
        return Err(PnkError::new("usage", usage()));
    }
    let json = rewrite_pack_modules(
        positionals[0],
        Path::new(positionals[1]),
        Path::new(positionals[2]),
        sdk_patches_opt.map(Path::new),
        modules_csv,
        variant_opt,
    )?;
    let v: Value = serde_json::from_str(&json).map_err(|e| PnkError::new("json", e.to_string()))?;
    let lines: String = ["modules", "variants"]
        .iter()
        .filter_map(|k| v[*k].as_array())
        .flatten()
        .filter_map(|m| m["log"].as_array())
        .flatten()
        .filter_map(|l| Some(format!("{}\n", l.as_str()?)))
        .collect();
    let human = format!(
        "{lines}rewrite-pack ok (modules={}, elapsed={}ms)",
        v["modules_count"].as_u64().unwrap_or(0),
        v["total_elapsed_ms"].as_u64().unwrap_or(0),
    );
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

fn run_spv_pass(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut out_opt: Option<&str> = None;
    let mut passes: Vec<(i32, Vec<i64>)> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--out requires a value"))?;
                out_opt = Some(val.as_str());
            }
            "--pass" | "--passes" => {
                let flag = args[i].as_str();
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", format!("{flag} requires a value")))?;
                let parsed = parse_spv_pass_spec(val).map_err(|e| PnkError::new("usage", e.message))?;
                passes.extend(parsed);
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.is_empty() || positionals.len() > 2 || passes.is_empty() {
        return Err(PnkError::new("usage", usage()));
    }
    if out_opt.is_some() && positionals.len() == 2 {
        return Err(PnkError::new("usage", "output path passed twice"));
    }
    let out_path = out_opt.or_else(|| positionals.get(1).copied()).map(Path::new);
    let json = spv_passes_run(Path::new(positionals[0]), out_path, &passes)?;
    let v: Value = serde_json::from_str(&json).map_err(|e| PnkError::new("json", e.to_string()))?;
    let human = format!(
        "spv-pass ok (abi={}, model={}, passes={}, last_return={}, in_bytes={}, out_bytes={})",
        v["abi_version"].as_i64().unwrap_or(0),
        v["model"].as_str().unwrap_or("?"),
        v["passes_applied"].as_array().map(|a| a.len()).unwrap_or(0),
        v["last_return"].as_i64().unwrap_or(0),
        v["input_bytes"].as_u64().unwrap_or(0),
        v["output_bytes"].as_u64().unwrap_or(0),
    );
    Ok((json, human))
}

fn run_inspect_uepak(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut key_hex: Option<&str> = None;
    let mut list_entries = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--key" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--key requires a hex string"))?;
                key_hex = Some(val.as_str());
            }
            "--list" => list_entries = true,
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.len() != 1 {
        return Err(PnkError::new("usage", usage()));
    }
    let json = inspect_uepak_json(Path::new(positionals[0]), key_hex, list_entries)?;
    let v: Value = serde_json::from_str(&json).map_err(|e| PnkError::new("json", e.to_string()))?;
    let human = format!(
        "inspect-uepak ok (version={}, encrypted_index={}, files={}, deleted={}, mount={})",
        v["version"].as_u64().unwrap_or(0),
        v["encrypted_index"].as_bool().unwrap_or(false),
        v["entry_count"].as_u64().unwrap_or(0),
        v["deleted_count"].as_u64().unwrap_or(0),
        v["mount_point"].as_str().unwrap_or("?"),
    );
    Ok((json, human))
}

fn run_inspect_unityfs(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut list_nodes = false;
    for arg in args {
        match arg.as_str() {
            "--list" => list_nodes = true,
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
    }
    if positionals.len() != 1 {
        return Err(PnkError::new("usage", usage()));
    }
    let json = inspect_unityfs_json(Path::new(positionals[0]), list_nodes)?;
    let v: Value = serde_json::from_str(&json).map_err(|e| PnkError::new("json", e.to_string()))?;
    let human = format!(
        "inspect-unityfs ok (format={}, engine={}, blocks={}, nodes={}, serialized={})",
        v["version"].as_u64().unwrap_or(0),
        v["engine_version"].as_str().unwrap_or("?"),
        v["block_count"].as_u64().unwrap_or(0),
        v["node_count"].as_u64().unwrap_or(0),
        v["serialized_node_count"].as_u64().unwrap_or(0),
    );
    Ok((json, human))
}

fn run_verify_feed(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut installed_path: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--installed" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--installed requires a path"))?;
                installed_path = Some(val.as_str());
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.len() != 3 {
        return Err(PnkError::new("usage", usage()));
    }
    let feed_json = std::fs::read_to_string(positionals[0])
        .map_err(|e| PnkError::new("io", format!("read {}: {e}", positionals[0])))?;
    let installed_json = match installed_path {
        Some(p) => std::fs::read_to_string(p)
            .map_err(|e| PnkError::new("io", format!("read {p}: {e}")))?,
        None => "[]".to_string(),
    };
    let res = verify_and_filter_feed(
        &feed_json,
        positionals[1],
        positionals[2],
        &installed_json,
        rt_config::PN_EPOCH_FLOOR,
        rt_config::PN_EPOCH_CURRENT,
    );
    if !res.ok {
        return Err(PnkError::new(
            "feed",
            res.error.unwrap_or_else(|| "feed verification failed".to_string()),
        ));
    }
    let json = to_json_string(&res)?;
    let human = format!(
        "verify-feed ok (channel={}, entries={})",
        res.channel,
        res.entries.len()
    );
    Ok((json, human))
}

fn run_plan_overlay(args: &[String]) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut pnk_path = "";
    let mut spec_path: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--pnk" => {
                i += 1;
                pnk_path = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--pnk requires a path"))?
                    .as_str();
            }
            "--spec" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--spec requires a path"))?;
                spec_path = Some(val.as_str());
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.len() != 1 {
        return Err(PnkError::new("usage", usage()));
    }
    let spec_json = match spec_path {
        Some(p) => std::fs::read_to_string(p)
            .map_err(|e| PnkError::new("io", format!("read {p}: {e}")))?,
        None => String::new(),
    };
    let plan = plan_streaming_overlay(pnk_path, positionals[0], &spec_json);
    if !plan.ok {
        return Err(PnkError::new(
            "overlay",
            plan.error.unwrap_or_else(|| "overlay planning failed".to_string()),
        ));
    }
    let json = to_json_string(&plan)?;
    let human = format!(
        "plan-overlay ok (kind={}, scanned={}, planned={}, conflicts={}, rejected={}, bytes={})",
        plan.container_kind,
        plan.base_entries_scanned,
        plan.planned_files.len(),
        plan.conflicts.len(),
        plan.rejected.len(),
        plan.total_bytes
    );
    Ok((json, human))
}

fn dispatch(subcommand: &str, rest: &[String]) -> Result<(String, String), PnkError> {
    match subcommand {
        "build" => build_cmd::run_build(rest, usage()),
        "can-build" => build_cmd::run_can_build(rest, usage()),
        "probe" => build_cmd::run_probe(rest, usage()),
        "verify-nup" => build_cmd::run_verify_nup(rest, usage()),
        "bench" => build_cmd::run_bench(rest, usage()),
        "split-shaders" => run_split_shaders(rest),
        "extract-archive" => run_extract_archive(rest),
        "rewrite-nso" => run_rewrite_nso(rest),
        "rewrite-pack" => run_rewrite_pack(rest),
        "probe-kit" => run_probe_kit(rest),
        "compile-profile" => run_compile_profile(rest),
        "diff-kit" => run_diff_kit(rest),
        "spv-pass" => run_spv_pass(rest),
        "inspect-uepak" => run_inspect_uepak(rest),
        "inspect-unityfs" => run_inspect_unityfs(rest),
        "verify-feed" => run_verify_feed(rest),
        "plan-overlay" => run_plan_overlay(rest),
        "inspect" => inspect_cmd::run_inspect(rest),
        "audit-kits" => inspect_cmd::run_audit_kits(rest),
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
            if sub == "audit-kits" && !inspect_cmd::audit_passed(&json) {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if parsed.json {
                eprintln!("{}", error_json(&err));
            } else if err.code == "usage" {
                eprintln!("error [usage]: {}", err.message);
            } else {
                eprintln!("error [{}]: {}", err.code, inspect_cmd::printable(&err.message));
            }
            if err.code == "usage" {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use archives::romfs::build_romfs;
    use ed25519_dalek::{Signer, SigningKey};

    fn to_hex(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    #[test]
    fn cli_verify_feed_and_plan_overlay_subcommands() {
        let tmp = std::env::temp_dir().join(format!("peanuts_cli_phase3_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let feed_json = serde_json::json!({
            "version": 1,
            "channel": "stable",
            "generated_at": "2026-12-14T00:00:00Z",
            "kits": [
                {
                    "title_id": "0100000000010000",
                    "name": "CliKit",
                    "kit_version": "1.0.0",
                    "tier": "official",
                    "engine_baseline": rt_config::PN_EPOCH_CURRENT,
                    "core_api": 2,
                    "sha256": "aa".repeat(32),
                    "download_url": "https://example.invalid/kit.pnk"
                }
            ]
        })
        .to_string();
        let feed_path = tmp.join("feed.json");
        std::fs::write(&feed_path, &feed_json).unwrap();

        let sk = SigningKey::from_bytes(&[0x55u8; 32]);
        let sig_hex = to_hex(&sk.sign(feed_json.as_bytes()).to_bytes());
        let pk_hex = to_hex(&sk.verifying_key().to_bytes());

        let (vf_json, vf_human) = dispatch(
            "verify-feed",
            &[
                feed_path.to_str().unwrap().to_string(),
                sig_hex,
                pk_hex,
            ],
        )
        .expect("verify-feed");
        assert!(vf_human.contains("verify-feed ok"));
        let vf_val: Value = serde_json::from_str(&vf_json).unwrap();
        assert_eq!(vf_val["ok"], true);
        assert_eq!(vf_val["entries"][0]["action"], "install");

        let romfs_path = tmp.join("base.romfs");
        std::fs::write(&romfs_path, build_romfs(&[("Data/test.bin", b"1234")])).unwrap();
        let spec_path = tmp.join("overlay_spec.json");
        std::fs::write(
            &spec_path,
            serde_json::json!({
                "entries": [
                    { "target_rel_path": "Data/test.bin", "op": "replace", "byte_size": 8 }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let (po_json, po_human) = dispatch(
            "plan-overlay",
            &[
                romfs_path.to_str().unwrap().to_string(),
                "--spec".to_string(),
                spec_path.to_str().unwrap().to_string(),
            ],
        )
        .expect("plan-overlay");
        assert!(po_human.contains("plan-overlay ok"));
        let po_val: Value = serde_json::from_str(&po_json).unwrap();
        assert_eq!(po_val["ok"], true);
        assert_eq!(po_val["container_kind"], "romfs");
        assert_eq!(po_val["total_bytes"], 8);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
