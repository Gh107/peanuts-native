//! Single-boundary startup parsers (`std::env` + `runtime.toml`) inside `rt-config`.
//!
//! `crates/rt-config` is the ONLY runtime crate permitted to read environment variables.

use std::env;

use crate::policy::{
    PnAdpfPolicy, PnAudioClockPolicy, PnBarrierModePolicy, PnCorePreemptPolicy, PnEngineConfig,
    PnEngineFamily, PnGpuFloorPolicy, PnNvnReplayThreadingPolicy, PnOpModePolicy,
    PnPresentIntervalPolicy, PnPsoAsyncPolicy, PnPsoPrepPolicy, PnRenderPassPolicy,
    PnSparseTexturePolicy, PnTexLingerPolicy, PnTexResidencyPolicy, PnTexSoftMipsPolicy,
    PnTexUploadTrackPolicy, PnThreadPacingPolicy,
};

/// Error returned when parsing a `profile/runtime.toml` string fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnConfigParseError {
    pub line: usize,
    pub message: String,
}

impl PnEngineConfig {
    /// Applies key startup environment overrides on top of `Self::with_baseline(...)`.
    ///
    /// Keeps all features off unless explicitly requested by the environment.
    pub fn from_env(baseline: u32, holds_mask: u64) -> Self {
        let mut cfg = Self::with_baseline(baseline, holds_mask);
        cfg.apply_env_with(|key| env::var(key).ok());
        cfg
    }

    /// Pure testable helper accepting any `Fn(&str) -> Option<String>` env lookup.
    pub fn apply_env_with<F>(&mut self, get: F)
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(v) = get("DM_VK_CHUNK").and_then(|s| s.parse::<u32>().ok()) {
            self.gpu.chunk_draws = v;
        }
        if let Some(v) = get("DM_VK_CHUNK_PASS").and_then(|s| s.parse::<u32>().ok()) {
            self.gpu.chunk_pass_draws = v;
        }
        if let Some(v) = get("DM_VK_GPU_FLOOR").and_then(|s| s.parse::<u8>().ok()) {
            if v > 0 {
                self.power.gpu_floor = PnGpuFloorPolicy::FixedPct;
                self.power.gpu_floor_pct = v.min(100);
            } else {
                self.power.gpu_floor = PnGpuFloorPolicy::Off;
                self.power.gpu_floor_pct = 0;
            }
        }
        if let Some(v) = get("PN_GPU_FLOOR_BEAT") {
            if v == "0" {
                self.power.gpu_floor = PnGpuFloorPolicy::Off;
                self.power.gpu_floor_pct = 0;
            }
        }
        if let Some(v) = get("PN_GPU_FLOOR_BEAT_MS").and_then(|s| s.parse::<u32>().ok()) {
            self.power.gpu_floor_beat_ms = v;
        }
        if let Some(v) = get("DM_COOP") {
            let off = v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off");
            self.features.coop_active = !off;
        }
        if let Some(v) = get("PN_COMPANION") {
            self.features.companion_active = parse_bool_str(&v).unwrap_or(false);
        }
        if let Some(v) = get("PN_ONLINE") {
            self.features.online_active = parse_bool_str(&v).unwrap_or(false);
        }
        if let Some(v) = get("DM_VK_OVERLAY") {
            if let Some(b) = parse_bool_str(&v) {
                self.features.overlay_active = b;
            }
        }
        if let Some(v) = get("DM_FPS_LIMIT").and_then(|s| s.parse::<u32>().ok()) {
            self.pacing.fps_limit = v;
        }
        if let Some(v) = get("DM_FPS_TARGET").and_then(|s| s.parse::<u32>().ok()) {
            self.pacing.fps_target = v;
        }
        if let Some(v) = get("DM_VK_VALIDATE") {
            self.debug.vk_validate = parse_bool_str(&v).unwrap_or(false);
        }
        if let Some(v) = get("DM_BOOTPROF") {
            self.debug.boot_prof = parse_bool_str(&v).unwrap_or(false);
        }
    }

    /// Parses a `profile/runtime.toml` payload into `self`.
    pub fn apply_runtime_toml(&mut self, src: &str) -> Result<(), PnConfigParseError> {
        let mut section = String::new();
        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let stripped = strip_toml_comment(raw_line).trim();
            if stripped.is_empty() {
                continue;
            }
            if stripped.starts_with('[') && stripped.ends_with(']') {
                section = stripped[1..stripped.len() - 1].trim().to_string();
                continue;
            }
            let Some((k_raw, v_raw)) = stripped.split_once('=') else {
                return Err(PnConfigParseError {
                    line: line_no,
                    message: format!("expected key = value, got `{stripped}`"),
                });
            };
            let key = k_raw.trim();
            let val = unquote_toml(v_raw.trim());
            self.apply_toml_kv(&section, key, &val, line_no)?;
        }
        Ok(())
    }

    fn apply_toml_kv(
        &mut self,
        section: &str,
        key: &str,
        val: &str,
        line: usize,
    ) -> Result<(), PnConfigParseError> {
        let err = |msg: &str| PnConfigParseError {
            line,
            message: format!("{section}.{key}: {msg} (`{val}`)"),
        };
        match (section, key) {
            ("", "format") => {}
            ("engine", "family") => {
                self.identity.engine_family = match val {
                    "nintendo_sead" => PnEngineFamily::NintendoSead,
                    "unity_modern" => PnEngineFamily::UnityModern,
                    "unity_2018" => PnEngineFamily::Unity2018,
                    "ue3" => PnEngineFamily::Ue3,
                    "ue4" => PnEngineFamily::Ue4,
                    "ue5" => PnEngineFamily::Ue5,
                    "game_freak" => PnEngineFamily::GameFreak,
                    "monolith" => PnEngineFamily::Monolith,
                    "platinum" => PnEngineFamily::Platinum,
                    "ktgl" => PnEngineFamily::Ktgl,
                    "dotnet_monogame" => PnEngineFamily::DotnetMonogame,
                    "guest_vk_spirv" => PnEngineFamily::GuestVkSpirv,
                    "falcom" => PnEngineFamily::Falcom,
                    "custom" => PnEngineFamily::Custom,
                    _ => return Err(err("unknown engine family")),
                };
            }
            ("memory", "mem_reserve") => self.memory.mem_reserve = parse_u64(val).map_err(|_| err("invalid u64"))?,
            ("memory", "mem_alias") => self.memory.mem_alias = parse_u64(val).map_err(|_| err("invalid u64"))?,
            ("memory", "sys_resource") => self.memory.sys_resource = parse_u64(val).map_err(|_| err("invalid u64"))?,
            ("memory", "app_pool") => self.memory.app_pool = parse_u64(val).map_err(|_| err("invalid u64"))?,
            ("memory", "mem_stack") => self.memory.mem_stack = parse_u64(val).map_err(|_| err("invalid u64"))?,
            ("memory", "stdalloc_cap") => self.memory.stdalloc_cap = parse_u64(val).map_err(|_| err("invalid u64"))?,
            ("memory", "address_space_bits") => {
                self.memory.address_space_bits = val.parse().map_err(|_| err("invalid u8"))?;
            }
            ("pacing", "fps_limit") => self.pacing.fps_limit = val.parse().map_err(|_| err("invalid u32"))?,
            ("pacing", "fps_limit_max") => self.pacing.fps_limit_max = val.parse().map_err(|_| err("invalid u32"))?,
            ("pacing", "fps_limit_min") => self.pacing.fps_limit_min = val.parse().map_err(|_| err("invalid u32"))?,
            ("pacing", "fps_target") => self.pacing.fps_target = val.parse().map_err(|_| err("invalid u32"))?,
            ("pacing", "present_interval") => {
                self.pacing.present_interval = match val {
                    "display" => PnPresentIntervalPolicy::Display,
                    "game" => PnPresentIntervalPolicy::Game,
                    _ => return Err(err("invalid present_interval")),
                };
            }
            ("pacing", "fps_limit_present") => {
                self.pacing.fps_limit_present = parse_bool_str(val).ok_or_else(|| err("invalid bool"))?;
            }
            ("pacing", "fps_hold") => {
                self.pacing.fps_hold = parse_bool_str(val).ok_or_else(|| err("invalid bool"))?;
            }
            ("display_defaults", "op_mode") => {
                self.display.op_mode = match val {
                    "auto" => PnOpModePolicy::Auto,
                    "handheld" => PnOpModePolicy::Handheld,
                    "docked" => PnOpModePolicy::Docked,
                    _ => return Err(err("invalid op_mode")),
                };
            }
            ("display_defaults", "needs_firmware_fonts") => {
                self.display.needs_firmware_fonts = parse_bool_str(val).ok_or_else(|| err("invalid bool"))?;
            }
            ("display_defaults", "movie_nv12_colorspace") => {
                self.display.movie_nv12_colorspace = val.parse().map_err(|_| err("invalid u8"))?;
            }
            ("policies.gpu", "tex_residency") => {
                self.gpu.tex_residency = match val {
                    "standard" => PnTexResidencyPolicy::Standard,
                    "preserve_gpu_once" => PnTexResidencyPolicy::PreserveGpuOnce,
                    "aggressive_evict" => PnTexResidencyPolicy::AggressiveEvict,
                    "fixed_mb" => PnTexResidencyPolicy::FixedMb,
                    _ => return Err(err("invalid tex_residency")),
                };
            }
            ("policies.gpu", "tex_upload_track") => {
                self.gpu.tex_upload_track = match val {
                    "follow" => PnTexUploadTrackPolicy::Follow,
                    "flush_and_dirty" => PnTexUploadTrackPolicy::FlushAndDirty,
                    _ => return Err(err("invalid tex_upload_track")),
                };
            }
            ("policies.gpu", "tex_linger") => {
                self.gpu.tex_linger = match val {
                    "off" => PnTexLingerPolicy::Off,
                    "gpu_drawn" => PnTexLingerPolicy::GpuDrawn,
                    "fresh_frame_rt" => PnTexLingerPolicy::FreshFrameRt,
                    _ => return Err(err("invalid tex_linger")),
                };
            }
            ("policies.gpu", "tex_soft_mips") => {
                self.gpu.tex_soft_mips = match val {
                    "0" | "off" => PnTexSoftMipsPolicy::Off,
                    "1" => PnTexSoftMipsPolicy::Drop1,
                    "2" => PnTexSoftMipsPolicy::Drop2,
                    "3" => PnTexSoftMipsPolicy::Drop3,
                    _ => return Err(err("invalid tex_soft_mips")),
                };
            }
            ("policies.gpu", "render_pass") => {
                self.gpu.render_pass = match val {
                    "dynamic" => PnRenderPassPolicy::Dynamic,
                    "classic_rp" => PnRenderPassPolicy::ClassicRp,
                    _ => return Err(err("invalid render_pass")),
                };
            }
            ("policies.gpu", "barrier_mode") => {
                self.gpu.barrier_mode = match val {
                    "coalesced" => PnBarrierModePolicy::Coalesced,
                    "strict_legacy" => PnBarrierModePolicy::StrictLegacy,
                    _ => return Err(err("invalid barrier_mode")),
                };
            }
            ("policies.gpu", "pso_prep") => {
                self.gpu.pso_prep = match val {
                    "disabled" => PnPsoPrepPolicy::Disabled,
                    "seeded_and_learned" => PnPsoPrepPolicy::SeededAndLearned,
                    "forced_ignore_ram" => PnPsoPrepPolicy::ForcedIgnoreRam,
                    _ => return Err(err("invalid pso_prep")),
                };
            }
            ("policies.gpu", "pso_async") => {
                self.gpu.pso_async = match val {
                    "async_skip_warm" => PnPsoAsyncPolicy::AsyncSkipWarm,
                    "sync_on_frame" => PnPsoAsyncPolicy::SyncOnFrame,
                    _ => return Err(err("invalid pso_async")),
                };
            }
            ("policies.gpu", "sparse_textures") => {
                self.gpu.sparse_textures = match val {
                    "auto" => PnSparseTexturePolicy::Auto,
                    "force_emulated" => PnSparseTexturePolicy::ForceEmulated,
                    "disabled" => PnSparseTexturePolicy::Disabled,
                    _ => return Err(err("invalid sparse_textures")),
                };
            }
            ("policies.gpu", "chunk_draws") => {
                self.gpu.chunk_draws = val.parse().map_err(|_| err("invalid u32"))?;
            }
            ("policies.nvn", "replay_threading") => {
                self.nvn.replay_threading = match val {
                    "worker" => PnNvnReplayThreadingPolicy::Worker,
                    "inline" => PnNvnReplayThreadingPolicy::Inline,
                    _ => return Err(err("invalid replay_threading")),
                };
            }
            ("policies.nvn", "dirty_block_kb") => {
                self.nvn.dirty_block_kb = val.parse().map_err(|_| err("invalid u32"))?;
            }
            ("policies.host", "thread_pacing") => {
                self.host.thread_pacing = match val {
                    "power_save" => PnThreadPacingPolicy::PowerSave,
                    "balanced" => PnThreadPacingPolicy::Balanced,
                    "low_latency" => PnThreadPacingPolicy::LowLatency,
                    _ => return Err(err("invalid thread_pacing")),
                };
            }
            ("policies.host", "spin_budget_us") => {
                self.host.spin_budget_us = val.parse().map_err(|_| err("invalid u32"))?;
            }
            ("policies.host", "core_preempt") => {
                self.host.core_preempt = match val {
                    "off" => PnCorePreemptPolicy::Off,
                    "yield_on_svc" => PnCorePreemptPolicy::YieldOnSvc,
                    "timed_lock_20s" => PnCorePreemptPolicy::TimedLock20s,
                    _ => return Err(err("invalid core_preempt")),
                };
            }
            ("policies.host", "audio_clock") => {
                self.host.audio_clock = match val {
                    "own" => PnAudioClockPolicy::Own,
                    "frames" => PnAudioClockPolicy::Frames,
                    _ => return Err(err("invalid audio_clock")),
                };
            }
            ("policies.host", "audio_feeder_ring") => {
                self.host.audio_feeder_ring = parse_bool_str(val).ok_or_else(|| err("invalid bool"))?;
            }
            ("policies.power", "gpu_floor") => {
                self.power.gpu_floor = match val {
                    "off" => PnGpuFloorPolicy::Off,
                    "auto_hysteresis" => PnGpuFloorPolicy::AutoHysteresis,
                    "fixed_pct" => PnGpuFloorPolicy::FixedPct,
                    _ => return Err(err("invalid gpu_floor")),
                };
            }
            ("policies.power", "adpf") => {
                self.power.adpf = match val {
                    "off" => PnAdpfPolicy::Off,
                    "hint_only" => PnAdpfPolicy::HintOnly,
                    "gpu_boost" => PnAdpfPolicy::GpuBoost,
                    _ => return Err(err("invalid adpf")),
                };
            }
            ("policies.power", "thermal_cap_30fps") => {
                self.power.thermal_cap_30fps = parse_bool_str(val).ok_or_else(|| err("invalid bool"))?;
            }
            _ => {}
        }
        Ok(())
    }
}

fn parse_bool_str(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn parse_u64(s: &str) -> Result<u64, std::num::ParseIntError> {
    let cleaned = s.trim().replace('_', "");
    if let Some(hex) = cleaned.strip_prefix("0x").or_else(|| cleaned.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        cleaned.parse::<u64>()
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn unquote_toml(s: &str) -> String {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// Resolves startup configuration from environment overrides + `(baseline, holds_mask)`.
#[no_mangle]
pub extern "C" fn pn_engine_config_from_env(baseline: u32, holds_mask: u64) -> PnEngineConfig {
    PnEngineConfig::from_env(baseline, holds_mask)
}
