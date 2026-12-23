// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Lightweight `peanuts-pack inspect` and `peanuts-pack audit-kits` subcommands built directly on
//! `rt_config::PnEngineConfig` and `rt_config::PnEngineFamily`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pnk_format::{KitManifest, MAX_ARCHIVE_BYTES, MAX_MANIFEST_BYTES, PnkError, TrustPolicy};
use rt_config::{PnEngineConfig, PnEngineFamily};

pub fn engine_family_name(family: PnEngineFamily) -> &'static str {
    match family {
        PnEngineFamily::Custom => "custom",
        PnEngineFamily::NintendoSead => "nintendo_sead",
        PnEngineFamily::UnityModern => "unity_modern",
        PnEngineFamily::Unity2018 => "unity_2018",
        PnEngineFamily::Ue3 => "ue3",
        PnEngineFamily::Ue4 => "ue4",
        PnEngineFamily::Ue5 => "ue5",
        PnEngineFamily::GameFreak => "game_freak",
        PnEngineFamily::Monolith => "monolith",
        PnEngineFamily::Platinum => "platinum",
        PnEngineFamily::Ktgl => "ktgl",
        PnEngineFamily::DotnetMonogame => "dotnet_monogame",
        PnEngineFamily::GuestVkSpirv => "guest_vk_spirv",
        PnEngineFamily::Falcom => "falcom",
    }
}

/// Reads a file only when it is within the limit `probe-kit` holds the same kind of file to.
fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, PnkError> {
    let io = |e: std::io::Error| PnkError::new("io", format!("read {}: {e}", path.display()));
    let meta = std::fs::metadata(path).map_err(io)?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("{} is not a file", path.display()),
        ));
    }
    let len = meta.len();
    if len > max_bytes as u64 {
        return Err(PnkError::new(
            "size",
            format!(
                "{} exceeds {max_bytes} byte limit ({len} bytes)",
                path.display()
            ),
        ));
    }
    std::fs::read(path).map_err(io)
}

fn read_toml(path: &Path) -> Result<String, PnkError> {
    String::from_utf8(read_bounded(path, MAX_MANIFEST_BYTES)?)
        .map_err(|e| PnkError::new("format", format!("{} is not UTF-8: {e}", path.display())))
}

/// The engine settings of a kit or a loose `runtime.toml`. The epoch a kit pins and the gates it holds back are in its
/// `kit.toml`, so a loose file has no `kit`, and none of the three is known.
struct Inspected {
    cfg: PnEngineConfig,
    kit: Option<KitManifest>,
}

fn load(path: &Path) -> Result<Inspected, PnkError> {
    let config = |e: rt_config::PnConfigParseError| PnkError::new("config", e.to_string());
    if !path.is_dir() && is_pnk(path) {
        let bytes = read_bounded(path, MAX_ARCHIVE_BYTES)?;
        let kit = pnk::load(&bytes, &TrustPolicy::default())?;
        // A hold names its gate in text, and no table gives that name's bit: the names are reported, the mask is not
        let mut cfg = PnEngineConfig::with_baseline(kit.manifest.abi.engine_baseline, 0);
        if let Some(profile) = &kit.runtime {
            cfg.apply_runtime_profile(profile).map_err(config)?;
        }
        return Ok(Inspected {
            cfg,
            kit: Some(kit.manifest),
        });
    }
    let toml_path = if path.is_dir() {
        [path.join("runtime.toml"), path.join("profile/runtime.toml")]
            .into_iter()
            .find(|p| p.is_file())
            .ok_or_else(|| {
                PnkError::new(
                    "not_found",
                    format!("no runtime.toml found in {}", path.display()),
                )
            })?
    } else {
        path.to_path_buf()
    };
    let cfg = PnEngineConfig::from_runtime_toml(&read_toml(&toml_path)?).map_err(config)?;
    Ok(Inspected { cfg, kit: None })
}

fn is_pnk(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()) == Some("pnk")
}

/// `text` for the text output, with line breaks, terminal codes and other unprintable characters escaped: a kit's own text
/// must not look like a line of ours.
pub fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | '"' | '\'' => out.push(c),
            _ => out.extend(c.escape_debug()),
        }
    }
    out
}

fn to_json(Inspected { cfg, kit }: &Inspected) -> serde_json::Value {
    let abi = kit.as_ref().map(|k| &k.abi);
    let holds = abi.map(|a| a.engine_holds.iter().map(|h| &h.gate).collect::<Vec<_>>());
    serde_json::json!({
        "ok": true,
        "kit_id": kit.as_ref().map(|k| &k.id),
        "engine_family": engine_family_name(cfg.identity.engine_family),
        "baseline_epoch": abi.map(|a| a.engine_baseline),
        "engine_holds": holds,
        "zero_idle_cost": cfg.is_zero_idle_cost(),
        "memory": {
            "mem_reserve": cfg.memory.mem_reserve,
            "mem_alias": cfg.memory.mem_alias,
            "mem_stack": cfg.memory.mem_stack,
            "app_pool": cfg.memory.app_pool,
            "sys_resource": cfg.memory.sys_resource,
            "address_space_bits": cfg.memory.address_space_bits,
        },
        "pacing": {
            "fps_limit": cfg.pacing.fps_limit,
            "fps_target": cfg.pacing.fps_target,
            "present_interval": format!("{:?}", cfg.pacing.present_interval),
        },
        "policies": {
            "gpu": {
                "render_pass": format!("{:?}", cfg.gpu.render_pass),
                "barrier_mode": format!("{:?}", cfg.gpu.barrier_mode),
                "tex_residency": format!("{:?}", cfg.gpu.tex_residency),
                "tex_upload_track": format!("{:?}", cfg.gpu.tex_upload_track),
                "tex_linger": format!("{:?}", cfg.gpu.tex_linger),
                "pso_prep": format!("{:?}", cfg.gpu.pso_prep),
                "pso_async": format!("{:?}", cfg.gpu.pso_async),
                "chunk_draws": cfg.gpu.chunk_draws,
                "chunk_pass_draws": cfg.gpu.chunk_pass_draws,
            },
            "nvn": {
                "replay_threading": format!("{:?}", cfg.nvn.replay_threading),
                "drop_pool_ft_on_finalize": cfg.nvn.drop_pool_ft_on_finalize,
            },
            "host": {
                "thread_pacing": format!("{:?}", cfg.host.thread_pacing),
                "core_preempt": format!("{:?}", cfg.host.core_preempt),
                "audio_clock": format!("{:?}", cfg.host.audio_clock),
            },
            "power": {
                "gpu_floor": format!("{:?}", cfg.power.gpu_floor),
                "adpf": format!("{:?}", cfg.power.adpf),
                "thermal_cap_30fps": cfg.power.thermal_cap_30fps,
            },
        },
    })
}

pub fn run_inspect(args: &[String]) -> Result<(String, String), PnkError> {
    if args.len() != 1 || args[0].starts_with("--") {
        return Err(PnkError::new(
            "usage",
            "Usage: peanuts-pack inspect <runtime_toml|dir|pnk_path> [--json]",
        ));
    }
    let path = Path::new(&args[0]);
    let inspected = load(path)?;
    let json = to_json(&inspected).to_string();
    let Inspected { cfg, kit } = &inspected;
    let family = engine_family_name(cfg.identity.engine_family);
    let kit_part = kit
        .as_ref()
        .map(|k| {
            let (id, baseline) = (printable(&k.id), k.abi.engine_baseline);
            format!(
                "kit={id}, baseline={baseline}, holds={}, ",
                k.abi.engine_holds.len()
            )
        })
        .unwrap_or_default();
    let human = format!(
        "inspect ok ({kit_part}family={family}, zero_idle={}, render_pass={:?}, barrier={:?}, replay={:?}, pacing={:?})",
        cfg.is_zero_idle_cost(),
        cfg.gpu.render_pass,
        cfg.gpu.barrier_mode,
        cfg.nvn.replay_threading,
        cfg.host.thread_pacing,
    );
    Ok((json, human))
}

fn collect_pnk_files(root: &Path) -> Result<Vec<PathBuf>, PnkError> {
    let mut dirs = Vec::new();
    let kits_sub = root.join("kits");
    if kits_sub.is_dir() {
        for entry in std::fs::read_dir(&kits_sub).map_err(|e| PnkError::new("io", e.to_string()))? {
            let entry = entry.map_err(|e| PnkError::new("io", e.to_string()))?;
            if entry.path().is_dir() {
                dirs.push(entry.path());
            }
        }
    }
    dirs.push(root.to_path_buf());
    dirs.sort();

    let mut pnks = Vec::new();
    for dir in dirs {
        for entry in std::fs::read_dir(&dir).map_err(|e| PnkError::new("io", e.to_string()))? {
            let path = entry
                .map_err(|e| PnkError::new("io", e.to_string()))?
                .path();
            if is_pnk(&path) && !path.is_dir() {
                pnks.push(path);
            }
        }
    }
    pnks.sort();
    pnks.dedup();
    Ok(pnks)
}

/// Whether an `audit-kits` report is clean. A report with broken kits is still printed in full; the exit code says it failed.
pub fn audit_passed(json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v["ok"] == true)
}

pub fn run_audit_kits(args: &[String]) -> Result<(String, String), PnkError> {
    if args.len() != 1 || args[0].starts_with("--") {
        return Err(PnkError::new(
            "usage",
            "Usage: peanuts-pack audit-kits <kits_dir> [--json]",
        ));
    }
    let root = Path::new(&args[0]);
    if !root.is_dir() {
        return Err(PnkError::new(
            "not_found",
            format!("kits directory not found: {}", root.display()),
        ));
    }
    let pnks = collect_pnk_files(root)?;
    if pnks.is_empty() {
        return Err(PnkError::new(
            "not_found",
            format!("no .pnk file found in {}", root.display()),
        ));
    }
    let mut by_family: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_baseline: BTreeMap<u32, usize> = BTreeMap::new();
    let mut zero_idle_count: usize = 0;
    let mut errors: Vec<String> = Vec::new();

    for pnk_path in &pnks {
        match load(pnk_path) {
            Ok(Inspected { cfg, kit }) => {
                *by_family
                    .entry(engine_family_name(cfg.identity.engine_family).to_string())
                    .or_default() += 1;
                if let Some(kit) = kit {
                    *by_baseline.entry(kit.abi.engine_baseline).or_default() += 1;
                }
                if cfg.is_zero_idle_cost() {
                    zero_idle_count += 1;
                }
            }
            Err(e) => {
                errors.push(format!("{}: {}", pnk_path.display(), e.message));
            }
        }
    }

    let total = pnks.len();
    let json = serde_json::json!({
        "ok": errors.is_empty(),
        "total_kits": total,
        "zero_idle_kits": zero_idle_count,
        "by_family": by_family,
        "by_baseline": by_baseline,
        "errors": errors,
    })
    .to_string();

    if !errors.is_empty() {
        let human = format!(
            "audit-kits failed ({} of {total} kit(s))\n  {}",
            errors.len(),
            errors
                .iter()
                .map(|e| printable(e))
                .collect::<Vec<_>>()
                .join("\n  ")
        );
        return Ok((json, human));
    }
    let human = format!(
        "audit-kits ok (total_kits={total}, families={}, zero_idle={zero_idle_count}, errors=0)",
        by_family.len()
    );
    Ok((json, human))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_parses_runtime_toml_file_and_dir() {
        let tmp = std::env::temp_dir().join(format!("peanuts_inspect_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let toml_path = tmp.join("runtime.toml");
        std::fs::write(
            &toml_path,
            "format = \"pnk-runtime/1\"\n\n[engine]\nfamily = \"ue4\"\n",
        )
        .unwrap();

        let (json_str, human) = run_inspect(&[toml_path.to_str().unwrap().to_string()]).unwrap();
        assert!(human.contains("family=ue4"));
        let v: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["engine_family"], "ue4");
        assert!(
            v["baseline_epoch"].is_null(),
            "a loose runtime.toml pins no epoch"
        );
        assert_eq!(v["zero_idle_cost"], true);

        let (dir_json, _) = run_inspect(&[tmp.to_str().unwrap().to_string()]).unwrap();
        let dv: serde_json::Value = serde_json::from_str(&dir_json).unwrap();
        assert_eq!(dv["engine_family"], "ue4");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
