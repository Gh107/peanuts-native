// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! New WP3a CLI subcommands: `build`, `can-build`, `probe`, `verify-nup`, `bench`.

use std::collections::BTreeMap;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use pack_pipeline::orchestrator::{discover_dump_folder_version, find_dump_exefs_and_romfs};
use pack_pipeline::{
    can_build, current_rss_mib, import, rewrite_pack_modules, split_shaders_to_dir_with_profile,
    BuildEvent, BuildOrchestrator, BuildRequest, CancelToken, EventFormat, EventSink,
    JsonlEventSink, LegacyTextSink, NullEventSink, ShaderChainConfig, ShaderChainEngine,
    ShaderChainRequest, ShaderChainRunner,
};
use pnk_format::PnkError;
use serde_json::Value;

struct TempBenchDir(Option<PathBuf>);

impl Drop for TempBenchDir {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

fn spawn_stdin_cancel_listener(cancel: CancelToken) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let _ = thread::Builder::new()
        .name("peanuts-pack-cancel".into())
        .spawn({
            let stop = Arc::clone(&stop);
            move || {
                let stdin = io::stdin();
                for line in stdin.lock().lines() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(text) = line else { break };
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
                        && v["cmd"].as_str() == Some("cancel")
                    {
                        cancel.cancel();
                        break;
                    }
                }
            }
        });
    stop
}

pub fn run_build(args: &[String], usage: &str) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut req = BuildRequest {
        jobs: 4,
        ..Default::default()
    };
    let mut event_fmt = EventFormat::Legacy;
    let mut shader_cfg = ShaderChainConfig::from_env(None);
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                req.out = Some(PathBuf::from(
                    args.get(i).ok_or_else(|| PnkError::new("usage", "--out requires a path"))?,
                ));
            }
            "--keys" => {
                i += 1;
                req.keys = Some(PathBuf::from(
                    args.get(i).ok_or_else(|| PnkError::new("usage", "--keys requires a path"))?,
                ));
            }
            "--update" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--update requires a version"))?
                    .parse::<u64>()
                    .map_err(|_| PnkError::new("usage", "--update must be an integer"))?;
                req.update = Some(v);
            }
            "-J" | "--jobs" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "-J requires a count"))?
                    .parse::<usize>()
                    .map_err(|_| PnkError::new("usage", "-J must be a positive integer"))?;
                req.jobs = v.max(1);
            }
            "--no-shaders" => req.no_shaders = true,
            "--any-version" => req.any_version = true,
            "--force-nup" => req.force_nup = true,
            "--dry-run" => req.dry_run = true,
            "--own-profile" => req.own_profile = true,
            "--made-by" => {
                i += 1;
                req.made_by = Some(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--made-by requires a value"))?
                        .clone(),
                );
            }
            "--pnk" => {
                i += 1;
                req.pnk = Some(PathBuf::from(
                    args.get(i).ok_or_else(|| PnkError::new("usage", "--pnk requires a path"))?,
                ));
            }
            "--profile-dir" => {
                i += 1;
                req.profile_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--profile-dir requires a path"))?,
                ));
            }
            "--sdk-patches" => {
                i += 1;
                req.sdk_patches = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--sdk-patches requires a path"))?,
                ));
            }
            "--repo-root" => {
                i += 1;
                req.repo_root = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--repo-root requires a path"))?,
                ));
            }
            "--variant" => {
                i += 1;
                req.variant = Some(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--variant requires a value"))?
                        .clone(),
                );
            }
            "--xlate-lib" => {
                i += 1;
                shader_cfg.xlate_lib = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--xlate-lib requires a path"))?,
                ));
            }
            "--spirv-val-lib" => {
                i += 1;
                shader_cfg.spirv_val_lib = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--spirv-val-lib requires a path"))?,
                ));
            }
            "--shader-cache" => {
                i += 1;
                shader_cfg.shader_cache = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--shader-cache requires a path"))?,
                ));
            }
            "--no-val" => shader_cfg.no_val = true,
            "--check-shaders" => shader_cfg.check_library = true,
            "--events" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--events requires jsonl or legacy"))?;
                event_fmt = EventFormat::parse(raw)
                    .ok_or_else(|| PnkError::new("usage", format!("invalid --events {raw:?}; expected jsonl or legacy")))?;
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.len() != 1 {
        return Err(PnkError::new("usage", usage));
    }
    req.input = PathBuf::from(positionals[0]);

    let cancel = CancelToken::new();
    let stop_listener = if event_fmt == EventFormat::Jsonl {
        Some(spawn_stdin_cancel_listener(cancel.clone()))
    } else {
        None
    };

    let sink: Box<dyn EventSink> = match event_fmt {
        EventFormat::Jsonl => Box::new(JsonlEventSink::new(io::stderr())),
        EventFormat::Legacy => Box::new(LegacyTextSink::new(io::stderr())),
    };

    if shader_cfg.repo_root.is_none() {
        shader_cfg.repo_root = req.repo_root.clone();
    }
    let has_explicit_shader_opts = shader_cfg.has_explicit_shader_options();
    let check_shaders_requested = shader_cfg.check_library;
    let shader_engine = ShaderChainEngine::new(shader_cfg);
    let shader_runner: Option<&dyn ShaderChainRunner> =
        if !req.no_shaders && shader_engine.has_translator() {
            Some(&shader_engine)
        } else {
            if !req.no_shaders && check_shaders_requested {
                return Err(PnkError::new(
                    "usage",
                    "--check-shaders requires a translator (--xlate-lib or XLATE)",
                ));
            }
            if !req.no_shaders && has_explicit_shader_opts {
                sink.emit(
                    &BuildEvent::new("shader_build", "warning", 0).with_message(
                        "shader-chain options were supplied without --xlate-lib / XLATE; skipping shader-chain step",
                    ),
                );
            }
            None
        };

    let summary = BuildOrchestrator::new()
        .run(&req, &cancel, sink.as_ref(), shader_runner)
        .map_err(|e| PnkError::new(e.code(), e.to_string()));

    if let Some(stop) = stop_listener {
        stop.store(true, Ordering::Release);
    }

    let summary = summary?;
    let json = serde_json::to_string(&summary).map_err(|e| PnkError::new("json", e.to_string()))?;
    let human = format!(
        "build ok (dry_run={}, members={}, elapsed={}ms)",
        summary.dry_run,
        summary.members.len(),
        summary.total_elapsed_ms
    );
    Ok((json, human))
}

pub fn run_can_build(args: &[String], usage: &str) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut profile_dir: Option<PathBuf> = None;
    let mut env_flags = BTreeMap::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--profile-dir" => {
                i += 1;
                profile_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--profile-dir requires a path"))?,
                ));
            }
            "--env" => {
                i += 1;
                let kv = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--env requires KEY=VALUE"))?;
                let (k, v) = kv
                    .split_once('=')
                    .ok_or_else(|| PnkError::new("usage", "--env requires KEY=VALUE"))?;
                env_flags.insert(k.to_string(), v.to_string());
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.len() != 1 {
        return Err(PnkError::new("usage", usage));
    }
    let report = can_build(Path::new(positionals[0]), profile_dir.as_deref(), &env_flags);
    let json = serde_json::to_string(&report).map_err(|e| PnkError::new("json", e.to_string()))?;
    let human = format!(
        "can-build mode={} input_kind={} needs_oodle={} needs_runtime_capture={} reasons={}",
        report.mode.as_str(),
        report.input_kind,
        report.needs_oodle,
        report.needs_runtime_capture,
        report.reasons.len()
    );
    Ok((json, human))
}

pub fn run_probe(args: &[String], usage: &str) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut keys: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--keys" => {
                i += 1;
                keys = Some(PathBuf::from(
                    args.get(i).ok_or_else(|| PnkError::new("usage", "--keys requires a path"))?,
                ));
            }
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
        i += 1;
    }
    if positionals.is_empty() {
        return Err(PnkError::new("usage", usage));
    }
    let keys = keys.ok_or_else(|| PnkError::new("usage", "probe requires --keys <prod.keys>"))?;
    let paths: Vec<PathBuf> = positionals.iter().map(PathBuf::from).collect();
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let titles = import::probe_files(&refs, &keys).map_err(|e| PnkError::new("import", e.to_string()))?;
    let arr: Vec<Value> = titles
        .iter()
        .map(|t| {
            serde_json::json!({
                "title_id": t.title_id,
                "app_id": t.app_id,
                "kind": t.kind.as_str(),
                "version": t.version,
                "name": t.name,
                "publisher": t.publisher,
                "size": t.size,
                "unpack": t.unpack,
                "programs": t.programs,
            })
        })
        .collect();
    let json = serde_json::json!({
        "ok": true,
        "count": arr.len(),
        "titles": arr,
    })
    .to_string();
    let human = format!("probe ok (titles={})", titles.len());
    Ok((json, human))
}

pub fn run_verify_nup(args: &[String], usage: &str) -> Result<(String, String), PnkError> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut list_entries = false;
    for arg in args {
        match arg.as_str() {
            "--list" => list_entries = true,
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => positionals.push(pos),
        }
    }
    if positionals.len() != 1 {
        return Err(PnkError::new("usage", usage));
    }
    let report = import::verify_nup(Path::new(positionals[0]), list_entries)
        .map_err(|e| PnkError::new("verify_nup", e.to_string()))?;
    let entries: Vec<Value> = report
        .entries
        .iter()
        .map(|e| {
            serde_json::json!({
                "path": e.path,
                "size": e.size,
                "offset": e.offset,
                "codec": e.codec,
            })
        })
        .collect();
    let json = serde_json::json!({
        "ok": true,
        "nup_path": report.nup_path.to_string_lossy(),
        "entry_count": entries.len(),
        "total_bytes": report.total_bytes,
        "entries": entries,
    })
    .to_string();
    let human = format!(
        "verify-nup ok (entries={}, total_bytes={})",
        entries.len(),
        report.total_bytes
    );
    Ok((json, human))
}

fn read_profile_title_id(profile_dir: Option<&Path>) -> String {
    let Some(p) = profile_dir else {
        return "0000000000000000".to_string();
    };
    let Ok(text) = std::fs::read_to_string(p.join("game.tsv")) else {
        return "0000000000000000".to_string();
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut cols = trimmed.split('\t');
        if cols.next() == Some("title_id")
            && let Some(val) = cols.next()
            && !val.trim().is_empty()
        {
            return val.trim().to_string();
        }
    }
    "0000000000000000".to_string()
}

pub fn run_bench(args: &[String], usage: &str) -> Result<(String, String), PnkError> {
    let mut iterations = 1usize;
    let mut jobs = 4usize;
    let mut no_shaders = false;
    let mut profile_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut sdk_patches: Option<PathBuf> = None;
    let mut repo_root: Option<PathBuf> = None;
    let mut input: Option<PathBuf> = None;
    let mut shader_cfg = ShaderChainConfig::from_env(None);
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--iterations" => {
                i += 1;
                iterations = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "--iterations requires a count"))?
                    .parse::<usize>()
                    .map_err(|_| PnkError::new("usage", "--iterations must be a positive integer"))?
                    .max(1);
            }
            "-J" | "--jobs" => {
                i += 1;
                jobs = args
                    .get(i)
                    .ok_or_else(|| PnkError::new("usage", "-J requires a count"))?
                    .parse::<usize>()
                    .map_err(|_| PnkError::new("usage", "-J must be a positive integer"))?
                    .max(1);
            }
            "--profile-dir" => {
                i += 1;
                profile_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--profile-dir requires a path"))?,
                ));
            }
            "--out" => {
                i += 1;
                out_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--out requires a path"))?,
                ));
            }
            "--sdk-patches" => {
                i += 1;
                sdk_patches = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--sdk-patches requires a path"))?,
                ));
            }
            "--repo-root" => {
                i += 1;
                repo_root = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--repo-root requires a path"))?,
                ));
            }
            "--xlate-lib" => {
                i += 1;
                shader_cfg.xlate_lib = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--xlate-lib requires a path"))?,
                ));
            }
            "--spirv-val-lib" => {
                i += 1;
                shader_cfg.spirv_val_lib = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--spirv-val-lib requires a path"))?,
                ));
            }
            "--shader-cache" => {
                i += 1;
                shader_cfg.shader_cache = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--shader-cache requires a path"))?,
                ));
            }
            "--no-val" => shader_cfg.no_val = true,
            "--no-shaders" => no_shaders = true,
            opt if opt.starts_with("--") => {
                return Err(PnkError::new("usage", format!("unknown option {opt}")));
            }
            pos => {
                if input.is_some() {
                    return Err(PnkError::new("usage", usage));
                }
                input = Some(PathBuf::from(pos));
            }
        }
        i += 1;
    }

    let allocator = if cfg!(feature = "mimalloc") {
        "mimalloc"
    } else {
        "system"
    };
    if shader_cfg.repo_root.is_none() {
        shader_cfg.repo_root = repo_root.clone();
    }

    let t0 = Instant::now();
    let mut last_mode = "none".to_string();
    let env_flags = BTreeMap::new();
    let cap_t0 = Instant::now();
    let mut cap_native = false;
    for _ in 0..iterations {
        if let Some(ref p) = input {
            let rep = can_build(p, profile_dir.as_deref(), &env_flags);
            cap_native = rep.is_native();
            last_mode = rep.mode.as_str().to_string();
        }
    }
    let cap_ms = cap_t0.elapsed().as_millis() as u64;
    let cap_rss = current_rss_mib();

    let mut split_step = serde_json::json!({
        "ran": false,
        "status": "skipped",
        "elapsed_ms": 0,
        "rss_mib": current_rss_mib(),
    });
    let mut rewrite_step = serde_json::json!({
        "ran": false,
        "status": "skipped",
        "elapsed_ms": 0,
        "rss_mib": current_rss_mib(),
    });
    let mut chain_step = serde_json::json!({
        "ran": false,
        "status": "skipped",
        "elapsed_ms": 0,
        "rss_mib": current_rss_mib(),
    });

    let mut any_error = false;
    let mut first_error: Option<String> = None;

    if let Some(ref inp) = input {
        let owns_scratch = out_dir.is_none();
        let scratch = out_dir.unwrap_or_else(|| {
            std::env::temp_dir().join(format!("peanuts_pack_bench_{}", std::process::id()))
        });
        let _guard = TempBenchDir(owns_scratch.then(|| scratch.clone()));
        let _ = std::fs::create_dir_all(&scratch);

        let pkg_dir = scratch.join("shader-pkg");
        let pack_dir = scratch.join("pack");
        let mut split_map_ok = false;
        let is_nup = inp
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("nup"));
        let dump_ver = if inp.is_dir() {
            discover_dump_folder_version(inp, None)
        } else {
            0
        };
        let (dump_exefs, dump_romfs) = if inp.is_dir() {
            let (e, r) = find_dump_exefs_and_romfs(inp, dump_ver);
            (Some(e), Some(r))
        } else {
            (None, None)
        };
        let title_id = read_profile_title_id(profile_dir.as_deref());

        if !no_shaders && inp.exists() && cap_native {
            let split_in = if is_nup {
                inp.clone()
            } else if let Some(ref r) = dump_romfs
                && r.is_dir()
            {
                r.clone()
            } else {
                inp.clone()
            };
            let split_mode = if is_nup { "nup" } else { "auto" };
            let game_tsv = profile_dir
                .as_ref()
                .map(|p| p.join("game.tsv"))
                .filter(|p| p.is_file());
            let st0 = Instant::now();
            match split_shaders_to_dir_with_profile(
                &split_in,
                &pkg_dir,
                split_mode,
                game_tsv.as_deref(),
            ) {
                Ok(json) => {
                    let v: Value = serde_json::from_str(&json).unwrap_or(Value::Null);
                    let sc = v["shader_count"].as_u64().unwrap_or(0);
                    let uc = v["unique_count"].as_u64().unwrap_or(0);
                    split_map_ok = pkg_dir.join("shader_map.tsv").is_file() && uc > 0;
                    split_step = serde_json::json!({
                        "ran": true,
                        "status": "ok",
                        "elapsed_ms": st0.elapsed().as_millis() as u64,
                        "rss_mib": current_rss_mib(),
                        "shader_count": sc,
                        "unique_count": uc,
                    });
                }
                Err(e) => {
                    any_error = true;
                    first_error.get_or_insert_with(|| format!("split: {}", e.message));
                    split_step = serde_json::json!({
                        "ran": true,
                        "status": "error",
                        "error": e.message,
                        "elapsed_ms": st0.elapsed().as_millis() as u64,
                        "rss_mib": current_rss_mib(),
                    });
                }
            }
        }

        if let Some(ref pdir) = profile_dir
            && pdir.join("game.tsv").is_file()
        {
            let rt0 = Instant::now();
            let sdk = sdk_patches
                .clone()
                .or_else(|| repo_root.as_ref().map(|r| r.join("packer/sdk_patches.tsv")))
                .filter(|p| p.is_file());
            let rewrite_in = if let Some(ref e) = dump_exefs
                && e.is_dir()
            {
                e.clone()
            } else {
                inp.clone()
            };
            match rewrite_pack_modules(
                &rewrite_in.to_string_lossy(),
                &pack_dir,
                pdir,
                sdk.as_deref(),
                "",
                None,
            ) {
                Ok(json) => {
                    let v: Value = serde_json::from_str(&json).unwrap_or(Value::Null);
                    rewrite_step = serde_json::json!({
                        "ran": true,
                        "status": "ok",
                        "elapsed_ms": rt0.elapsed().as_millis() as u64,
                        "rss_mib": current_rss_mib(),
                        "modules_count": v["modules_count"].as_u64().unwrap_or(0),
                    });
                }
                Err(e) => {
                    any_error = true;
                    first_error.get_or_insert_with(|| format!("rewrite: {}", e.message));
                    rewrite_step = serde_json::json!({
                        "ran": true,
                        "status": "error",
                        "error": e.message,
                        "elapsed_ms": rt0.elapsed().as_millis() as u64,
                        "rss_mib": current_rss_mib(),
                    });
                }
            }
        }

        if !no_shaders && split_map_ok && shader_cfg.has_translator() {
            let ct0 = Instant::now();
            let engine = ShaderChainEngine::new(shader_cfg);
            let req = ShaderChainRequest {
                title_id,
                shader_pkg_dir: pkg_dir,
                out_shaders_dir: scratch.join("shaders"),
                profile_dir: profile_dir.clone(),
                jobs,
            };
            match engine.run(&req, &CancelToken::new(), &NullEventSink) {
                Ok(out) => {
                    chain_step = serde_json::json!({
                        "ran": true,
                        "status": "ok",
                        "elapsed_ms": ct0.elapsed().as_millis() as u64,
                        "rss_mib": current_rss_mib(),
                        "chain_id": out.chain_id,
                        "pack_rel_path": out.pack_rel_path,
                    });
                }
                Err(err) => {
                    any_error = true;
                    first_error.get_or_insert_with(|| format!("shader_chain: {err}"));
                    chain_step = serde_json::json!({
                        "ran": true,
                        "status": "error",
                        "error": err,
                        "elapsed_ms": ct0.elapsed().as_millis() as u64,
                        "rss_mib": current_rss_mib(),
                    });
                }
            }
        }
    }

    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let rss_mib = current_rss_mib();
    let json = serde_json::json!({
        "ok": !any_error,
        "allocator": allocator,
        "iterations": iterations,
        "can_build_iterations": iterations,
        "elapsed_ms": elapsed_ms,
        "rss_mib": rss_mib,
        "mode": last_mode,
        "steps": {
            "capability": { "iterations": iterations, "elapsed_ms": cap_ms, "rss_mib": cap_rss },
            "split": split_step,
            "rewrite": rewrite_step,
            "shader_chain": chain_step,
        },
    })
    .to_string();
    if any_error {
        return Err(PnkError::new(
            "bench_failed",
            first_error.unwrap_or_else(|| json.clone()),
        ));
    }
    let human = format!(
        "bench ok (allocator={allocator}, can_build_iterations={iterations}, elapsed={elapsed_ms}ms, rss={rss_mib}MiB)"
    );
    Ok((json, human))
}
