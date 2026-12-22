// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Lightweight `peanuts-pack inspect` and `peanuts-pack audit-kits` subcommands built directly on
//! `rt_config::PnEngineConfig` and `rt_config::PnEngineFamily`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pnk_format::{PnkError, TrustPolicy};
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

fn load_runtime_toml_from_path(path: &Path) -> Result<(String, Option<String>), PnkError> {
    if path.is_dir() {
        let toml_path = if path.join("runtime.toml").is_file() {
            path.join("runtime.toml")
        } else if path.join("profile/runtime.toml").is_file() {
            path.join("profile/runtime.toml")
        } else {
            return Err(PnkError::new(
                "not_found",
                format!("no runtime.toml found in {}", path.display()),
            ));
        };
        let toml = std::fs::read_to_string(&toml_path)
            .map_err(|e| PnkError::new("io", format!("read {}: {e}", toml_path.display())))?;
        return Ok((toml, None));
    }

    if path.extension().and_then(|s| s.to_str()) == Some("pnk") {
        let bytes = std::fs::read(path)
            .map_err(|e| PnkError::new("io", format!("read {}: {e}", path.display())))?;
        let kit = pnk::load(&bytes, &TrustPolicy::default())?;
        let raw_toml = kit
            .container
            .get("profile/runtime.toml")
            .or_else(|| kit.container.get("runtime.toml"))
            .ok_or_else(|| {
                PnkError::new(
                    "not_found",
                    format!("{} does not contain runtime.toml", path.display()),
                )
            })?;
        let toml = std::str::from_utf8(raw_toml)
            .map_err(|e| PnkError::new("format", format!("runtime.toml is not UTF-8: {e}")))?
            .to_string();
        return Ok((toml, Some(kit.manifest.id.clone())));
    }

    let toml = std::fs::read_to_string(path)
        .map_err(|e| PnkError::new("io", format!("read {}: {e}", path.display())))?;
    Ok((toml, None))
}

fn config_to_json(cfg: &PnEngineConfig, kit_id: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "ok": true,
        "kit_id": kit_id,
        "engine_family": engine_family_name(cfg.identity.engine_family),
        "baseline_epoch": cfg.baseline_epoch,
        "epoch_holds_mask": cfg.epoch_holds_mask,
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
    let (toml, kit_id) = load_runtime_toml_from_path(path)?;
    let cfg = PnEngineConfig::from_runtime_toml(&toml)
        .map_err(|e| PnkError::new("config", e.to_string()))?;
    let json = config_to_json(&cfg, kit_id.as_deref()).to_string();
    let family = engine_family_name(cfg.identity.engine_family);
    let kit_part = kit_id
        .as_deref()
        .map(|id| format!("kit={id}, "))
        .unwrap_or_default();
    let human = format!(
        "inspect ok ({kit_part}family={family}, baseline={}, zero_idle={}, render_pass={:?}, barrier={:?}, replay={:?}, pacing={:?})",
        cfg.baseline_epoch,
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
            if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("pnk") {
                pnks.push(path);
            }
        }
    }
    pnks.sort();
    pnks.dedup();
    Ok(pnks)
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
    let mut by_family: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_baseline: BTreeMap<u32, usize> = BTreeMap::new();
    let mut zero_idle_count: usize = 0;
    let mut errors: Vec<String> = Vec::new();

    for pnk_path in &pnks {
        match load_runtime_toml_from_path(pnk_path).and_then(|(toml, _)| {
            PnEngineConfig::from_runtime_toml(&toml)
                .map_err(|e| PnkError::new("config", e.to_string()))
        }) {
            Ok(cfg) => {
                *by_family
                    .entry(engine_family_name(cfg.identity.engine_family).to_string())
                    .or_default() += 1;
                *by_baseline.entry(cfg.baseline_epoch).or_default() += 1;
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
        return Err(PnkError::new(
            "audit_failed",
            format!(
                "{} of {total} kit(s) failed config audit: {}",
                errors.len(),
                errors[0]
            ),
        ));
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
        assert_eq!(v["baseline_epoch"], rt_config::PN_EPOCH_CURRENT);
        assert_eq!(v["zero_idle_cost"], true);

        let (dir_json, _) = run_inspect(&[tmp.to_str().unwrap().to_string()]).unwrap();
        let dv: serde_json::Value = serde_json::from_str(&dir_json).unwrap();
        assert_eq!(dv["engine_family"], "ue4");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn audit_kits_handles_empty_dir_and_bad_pnk() {
        let tmp = std::env::temp_dir().join(format!("peanuts_audit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let (json_str, human) = run_audit_kits(&[tmp.to_str().unwrap().to_string()]).unwrap();
        assert!(human.contains("total_kits=0"));
        let v: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["total_kits"], 0);

        std::fs::write(tmp.join("broken.pnk"), b"not a pnk").unwrap();
        let err = run_audit_kits(&[tmp.to_str().unwrap().to_string()]).unwrap_err();
        assert_eq!(err.code, "audit_failed");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
