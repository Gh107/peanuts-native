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

use pack_pipeline::{
    can_build, current_rss_mib, import, BuildOrchestrator, BuildRequest, CancelToken, EventFormat,
    EventSink, JsonlEventSink, LegacyTextSink,
};
use pnk_format::PnkError;
use serde_json::Value;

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

    let summary = BuildOrchestrator::new()
        .run(&req, &cancel, sink.as_ref(), None)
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

pub fn run_bench(args: &[String], usage: &str) -> Result<(String, String), PnkError> {
    let mut iterations = 1usize;
    let mut profile_dir: Option<PathBuf> = None;
    let mut input: Option<PathBuf> = None;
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
            "--profile-dir" => {
                i += 1;
                profile_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| PnkError::new("usage", "--profile-dir requires a path"))?,
                ));
            }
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
    let t0 = Instant::now();
    let mut last_mode = "none".to_string();
    let env_flags = BTreeMap::new();
    for _ in 0..iterations {
        if let Some(ref p) = input {
            let rep = can_build(p, profile_dir.as_deref(), &env_flags);
            last_mode = rep.mode.as_str().to_string();
        }
    }
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let rss_mib = current_rss_mib();
    let json = serde_json::json!({
        "ok": true,
        "allocator": allocator,
        "iterations": iterations,
        "elapsed_ms": elapsed_ms,
        "rss_mib": rss_mib,
        "mode": last_mode,
    })
    .to_string();
    let human = format!(
        "bench ok (allocator={allocator}, iterations={iterations}, elapsed={elapsed_ms}ms, rss={rss_mib}MiB)"
    );
    Ok((json, human))
}
