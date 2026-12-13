//! Single-boundary startup parsers (`std::env` + `runtime.toml`) inside `rt-config`.
//!
//! `crates/rt-config` is the ONLY runtime crate permitted to read environment variables.
//! `profile/runtime.toml` parsing delegates directly to `pnk-profile` (single TOML parser).

use std::env;
use std::fmt;
use std::panic::catch_unwind;

use pnk_profile::{parse_runtime_toml, RuntimeProfile};

use crate::policy::{
    PnAdpfPolicy, PnAudioClockPolicy, PnBarrierModePolicy, PnCorePreemptPolicy, PnEngineConfig,
    PnEngineFamily, PnGpuFloorPolicy, PnNvnReplayThreadingPolicy, PnOpModePolicy,
    PnPresentIntervalPolicy, PnPsoAsyncPolicy, PnPsoPrepPolicy, PnRenderPassPolicy,
    PnSparseTexturePolicy, PnTexLingerPolicy, PnTexResidencyPolicy, PnTexSoftMipsPolicy,
    PnTexUploadTrackPolicy, PnThreadPacingPolicy,
};

/// Error returned when parsing or validating a `profile/runtime.toml` payload fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnConfigParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for PnConfigParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line > 0 {
            write!(f, "line {}: {}", self.line, self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for PnConfigParseError {}

fn parse_err(field: &str, val: &str, msg: &str) -> PnConfigParseError {
    PnConfigParseError {
        line: 0,
        message: format!("{field}: {msg} (`{val}`)"),
    }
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
        if let Some(v) = get("PN_GPU_FLOOR_BEAT")
            && v == "0"
        {
            self.power.gpu_floor = PnGpuFloorPolicy::Off;
            self.power.gpu_floor_pct = 0;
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
        if let Some(v) = get("DM_VK_OVERLAY")
            && let Some(b) = parse_bool_str(&v)
        {
            self.features.overlay_active = b;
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

    /// Constructs a `PnEngineConfig` starting from `Self::cool_baseline()` and applying `profile`.
    pub fn from_runtime_profile(profile: &RuntimeProfile) -> Result<Self, PnConfigParseError> {
        let mut cfg = Self::cool_baseline();
        cfg.apply_runtime_profile(profile)?;
        Ok(cfg)
    }

    /// Parses a `profile/runtime.toml` string via `pnk_profile::parse_runtime_toml` into a `PnEngineConfig`.
    pub fn from_runtime_toml(src: &str) -> Result<Self, PnConfigParseError> {
        let profile = parse_runtime_toml(src.as_bytes()).map_err(|e| PnConfigParseError {
            line: 0,
            message: e.to_string(),
        })?;
        Self::from_runtime_profile(&profile)
    }

    /// Parses a `profile/runtime.toml` payload via `pnk_profile::parse_runtime_toml` and applies it to `self`.
    pub fn apply_runtime_toml(&mut self, src: &str) -> Result<(), PnConfigParseError> {
        let profile = parse_runtime_toml(src.as_bytes()).map_err(|e| PnConfigParseError {
            line: 0,
            message: e.to_string(),
        })?;
        self.apply_runtime_profile(&profile)
    }

    /// Applies a validated `pnk_profile::RuntimeProfile` into `self`.
    pub fn apply_runtime_profile(&mut self, profile: &RuntimeProfile) -> Result<(), PnConfigParseError> {
        if !profile.metadata.title_id.is_empty() {
            let tid = profile.metadata.title_id.trim();
            self.identity.title_id = u64::from_str_radix(tid, 16)
                .map_err(|_| parse_err("metadata.title_id", tid, "invalid hex title_id"))?;
        }

        self.identity.engine_family = match profile.engine.family.as_str() {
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
            other => return Err(parse_err("engine.family", other, "unknown engine family")),
        };

        self.memory.mem_reserve = profile.memory.mem_reserve;
        self.memory.mem_alias = profile.memory.mem_alias;
        self.memory.sys_resource = profile.memory.sys_resource;
        self.memory.app_pool = profile.memory.app_pool;
        self.memory.mem_stack = profile.memory.mem_stack;
        self.memory.stdalloc_cap = profile.memory.stdalloc_cap;
        self.memory.address_space_bits = profile.memory.address_space_bits;
        self.memory.alloc_big_align = profile
            .memory
            .alloc_big_align
            .unwrap_or(profile.policies.host.alloc_big_align);

        self.pacing.fps_limit = u32::from(profile.pacing.fps_limit);
        self.pacing.fps_limit_max = u32::from(profile.pacing.fps_limit_max);
        self.pacing.fps_limit_min = u32::from(profile.pacing.fps_limit_min);
        self.pacing.fps_target = u32::from(profile.pacing.fps_target);
        self.pacing.present_interval = match profile.pacing.present_interval.as_str() {
            "display" => PnPresentIntervalPolicy::Display,
            "game" => PnPresentIntervalPolicy::Game,
            other => return Err(parse_err("pacing.present_interval", other, "invalid present_interval")),
        };
        self.pacing.fps_limit_present = profile.pacing.fps_limit_present;
        self.pacing.fps_hold = profile.pacing.fps_hold;
        if let Some(decouple) = &profile.pacing.fps_decouple {
            self.pacing.fps_decouple = !matches!(
                decouple.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            );
        }
        self.pacing.fps_step_elapsed = profile.pacing.fps_step_elapsed;

        self.display.op_mode = match profile.display_defaults.op_mode.as_str() {
            "auto" => PnOpModePolicy::Auto,
            "handheld" => PnOpModePolicy::Handheld,
            "docked" => PnOpModePolicy::Docked,
            other => return Err(parse_err("display_defaults.op_mode", other, "invalid op_mode")),
        };
        self.display.needs_firmware_fonts = profile.display_defaults.needs_firmware_fonts;
        self.display.movie_nv12_colorspace = profile.display_defaults.movie_nv12_colorspace;

        let gpu = &profile.policies.gpu;
        self.gpu.tex_residency = match gpu.tex_residency.as_str() {
            "standard" => PnTexResidencyPolicy::Standard,
            "preserve_gpu_once" => PnTexResidencyPolicy::PreserveGpuOnce,
            "aggressive_evict" => PnTexResidencyPolicy::AggressiveEvict,
            "fixed_mb" => PnTexResidencyPolicy::FixedMb,
            other => return Err(parse_err("policies.gpu.tex_residency", other, "invalid tex_residency")),
        };
        self.gpu.tex_upload_track = match gpu.tex_upload_track.as_str() {
            "follow" => PnTexUploadTrackPolicy::Follow,
            "flush" => PnTexUploadTrackPolicy::Flush,
            "flush_and_dirty" => PnTexUploadTrackPolicy::FlushAndDirty,
            other => return Err(parse_err("policies.gpu.tex_upload_track", other, "invalid tex_upload_track")),
        };
        self.gpu.tex_linger = match gpu.tex_linger.as_str() {
            "off" => PnTexLingerPolicy::Off,
            "gpu_drawn" => PnTexLingerPolicy::GpuDrawn,
            "fresh_frame_rt" => PnTexLingerPolicy::FreshFrameRt,
            other => return Err(parse_err("policies.gpu.tex_linger", other, "invalid tex_linger")),
        };
        self.gpu.tex_soft_mips = match gpu.tex_soft_mips {
            0 => PnTexSoftMipsPolicy::Off,
            1 => PnTexSoftMipsPolicy::Drop1,
            2 => PnTexSoftMipsPolicy::Drop2,
            3 => PnTexSoftMipsPolicy::Drop3,
            n => return Err(parse_err("policies.gpu.tex_soft_mips", &n.to_string(), "expected 0..=3")),
        };
        self.gpu.render_pass = match gpu.render_pass.as_str() {
            "dynamic" => PnRenderPassPolicy::Dynamic,
            "classic_rp" => PnRenderPassPolicy::ClassicRp,
            other => return Err(parse_err("policies.gpu.render_pass", other, "invalid render_pass")),
        };
        self.gpu.barrier_mode = match gpu.barrier_mode.as_str() {
            "coalesced" => PnBarrierModePolicy::Coalesced,
            "strict_legacy" => PnBarrierModePolicy::StrictLegacy,
            other => return Err(parse_err("policies.gpu.barrier_mode", other, "invalid barrier_mode")),
        };
        self.gpu.pso_prep = match gpu.pso_prep.as_str() {
            "disabled" => PnPsoPrepPolicy::Disabled,
            "seeded_and_learned" => PnPsoPrepPolicy::SeededAndLearned,
            "forced_ignore_ram" => PnPsoPrepPolicy::ForcedIgnoreRam,
            other => return Err(parse_err("policies.gpu.pso_prep", other, "invalid pso_prep")),
        };
        self.gpu.pso_async = match gpu.pso_async.as_str() {
            "async_skip_warm" => PnPsoAsyncPolicy::AsyncSkipWarm,
            "sync_on_frame" => PnPsoAsyncPolicy::SyncOnFrame,
            other => return Err(parse_err("policies.gpu.pso_async", other, "invalid pso_async")),
        };
        self.gpu.sparse_textures = match gpu.sparse_textures.as_str() {
            "auto" => PnSparseTexturePolicy::Auto,
            "force_emulated" => PnSparseTexturePolicy::ForceEmulated,
            "disabled" => PnSparseTexturePolicy::Disabled,
            other => return Err(parse_err("policies.gpu.sparse_textures", other, "invalid sparse_textures")),
        };
        if let Some(chunk) = gpu.chunk_draws {
            self.gpu.chunk_draws = chunk;
            self.gpu.chunk_pass_draws = chunk;
        }
        if let Some(mb) = gpu.tex_residency_mb {
            self.gpu.tex_residency_mb = mb;
        }

        let nvn = &profile.policies.nvn;
        self.nvn.replay_threading = match nvn.replay_threading.as_str() {
            "worker" => PnNvnReplayThreadingPolicy::Worker,
            "inline" => PnNvnReplayThreadingPolicy::Inline,
            other => return Err(parse_err("policies.nvn.replay_threading", other, "invalid replay_threading")),
        };
        self.nvn.dirty_block_kb = u32::from(nvn.dirty_block_kb);

        let host = &profile.policies.host;
        self.host.thread_pacing = match host.thread_pacing.as_str() {
            "power_save" => PnThreadPacingPolicy::PowerSave,
            "balanced" => PnThreadPacingPolicy::Balanced,
            "low_latency" => PnThreadPacingPolicy::LowLatency,
            other => return Err(parse_err("policies.host.thread_pacing", other, "invalid thread_pacing")),
        };
        self.host.spin_budget_us = u32::from(host.spin_budget_us);
        self.host.core_preempt = match host.core_preempt.as_str() {
            "off" => PnCorePreemptPolicy::Off,
            "yield_on_svc" => PnCorePreemptPolicy::YieldOnSvc,
            "timed_lock_20s" => PnCorePreemptPolicy::TimedLock20s,
            other => return Err(parse_err("policies.host.core_preempt", other, "invalid core_preempt")),
        };
        self.host.audio_clock = match host.audio_clock.as_str() {
            "own" => PnAudioClockPolicy::Own,
            "frames" => PnAudioClockPolicy::Frames,
            other => return Err(parse_err("policies.host.audio_clock", other, "invalid audio_clock")),
        };
        self.host.audio_feeder_ring = host.audio_feeder_ring;

        let power = &profile.policies.power;
        self.power.gpu_floor = match power.gpu_floor.as_str() {
            "off" => PnGpuFloorPolicy::Off,
            "auto_hysteresis" => PnGpuFloorPolicy::AutoHysteresis,
            "fixed_pct" => PnGpuFloorPolicy::FixedPct,
            other => return Err(parse_err("policies.power.gpu_floor", other, "invalid gpu_floor")),
        };
        if let Some(pct) = power.gpu_floor_pct {
            self.power.gpu_floor_pct = pct.min(100);
        }
        self.power.adpf = match power.adpf.as_str() {
            "off" => PnAdpfPolicy::Off,
            "hint_only" => PnAdpfPolicy::HintOnly,
            "gpu_boost" => PnAdpfPolicy::GpuBoost,
            other => return Err(parse_err("policies.power.adpf", other, "invalid adpf")),
        };
        self.power.thermal_cap_30fps = power.thermal_cap_30fps;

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

/// Resolves startup configuration from environment overrides + `(baseline, holds_mask)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_engine_config_from_env(baseline: u32, holds_mask: u64) -> PnEngineConfig {
    catch_unwind(|| PnEngineConfig::from_env(baseline, holds_mask))
        .unwrap_or_else(|_| PnEngineConfig::cool_baseline())
}
