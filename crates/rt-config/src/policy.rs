// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Typed Core Policy enums, subsystem configs, and immutable `PnEngineConfig` snapshot.

use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::epochs::{epoch_active, PnEpochGateId, PN_EPOCH_CURRENT};
use crate::vulkan::{
    PnDrawConfig, PnExecConfig, PnMemConfig, PnPresentConfig, PnPsoConfig, PnShaderConfig,
    PnTexConfig, PnVulkanDevConfig,
};

/// Real engine families identified across the 271-profile corpus.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnEngineFamily {
    Custom = 0,
    NintendoSead = 1,
    UnityModern = 2,
    Unity2018 = 3,
    Ue3 = 4,
    Ue4 = 5,
    Ue5 = 6,
    GameFreak = 7,
    Monolith = 8,
    Platinum = 9,
    Ktgl = 10,
    DotnetMonogame = 11,
    GuestVkSpirv = 12,
    Falcom = 13,
}

/// Presentation interval policy (`[pacing].present_interval`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnPresentIntervalPolicy {
    Display = 0,
    Game = 1,
}

/// Default console operation mode (`[display_defaults].op_mode`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnOpModePolicy {
    Auto = 0,
    Handheld = 1,
    Docked = 2,
}

// ---- 15 Audited Core Subsystem Policy Enums (GPU: 9, NVN: 1, Host: 3, Power: 2) ----

/// Policy 1: Texture memory residency & eviction strategy (`[policies.gpu].tex_residency`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnTexResidencyPolicy {
    Standard = 0,
    PreserveGpuOnce = 1,
    AggressiveEvict = 2,
    FixedMb = 3,
}

/// Policy 2: CPU-to-GPU texture upload tracking (`[policies.gpu].tex_upload_track`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnTexUploadTrackPolicy {
    Follow = 0,
    Flush = 1,
    FlushAndDirty = 2,
}

/// Policy 3: Lingering texture lifetime policy (`[policies.gpu].tex_linger`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnTexLingerPolicy {
    Off = 0,
    GpuDrawn = 1,
    FreshFrameRt = 2,
}

/// Policy 4: Soft mip-bias / finest mip drop (`[policies.gpu].tex_soft_mips`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnTexSoftMipsPolicy {
    Off = 0,
    Drop1 = 1,
    Drop2 = 2,
    Drop3 = 3,
}

/// Policy 5: Render pass execution model (`[policies.gpu].render_pass`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnRenderPassPolicy {
    Dynamic = 0,
    ClassicRp = 1,
}

/// Policy 6: Vulkan barrier emission strategy (`[policies.gpu].barrier_mode`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnBarrierModePolicy {
    Coalesced = 0,
    StrictLegacy = 1,
}

/// Policy 7: Startup pipeline preparation (`[policies.gpu].pso_prep`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnPsoPrepPolicy {
    Disabled = 0,
    SeededAndLearned = 1,
    ForcedIgnoreRam = 2,
}

/// Policy 8: In-frame pipeline compilation policy (`[policies.gpu].pso_async`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnPsoAsyncPolicy {
    AsyncSkipWarm = 0,
    SyncOnFrame = 1,
}

/// Policy 9: Sparse texture emulation strategy (`[policies.gpu].sparse_textures`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnSparseTexturePolicy {
    Auto = 0,
    ForceEmulated = 1,
    Disabled = 2,
}

/// Policy 10: NVN command replay threading (`[policies.nvn].replay_threading`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnNvnReplayThreadingPolicy {
    Worker = 0,
    Inline = 1,
}

/// Policy 11: Host thread scheduling & spin-to-futex pacing (`[policies.host].thread_pacing`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnThreadPacingPolicy {
    PowerSave = 0,
    Balanced = 1,
    LowLatency = 2,
}

/// Policy 12: Guest single-core preemption workaround (`[policies.host].core_preempt`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnCorePreemptPolicy {
    Off = 0,
    YieldOnSvc = 1,
    TimedLock20s = 2,
}

/// Policy 13: Audio follower clock source (`[policies.host].audio_clock`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnAudioClockPolicy {
    Own = 0,
    Frames = 1,
}

/// Policy 14: GPU clock floor policy (`[policies.power].gpu_floor`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnGpuFloorPolicy {
    Off = 0,
    AutoHysteresis = 1,
    FixedPct = 2,
}

/// Policy 15: Android Dynamic Performance Framework (`[policies.power].adpf`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnAdpfPolicy {
    Off = 0,
    HintOnly = 1,
    GpuBoost = 2,
}

/// Game identity resolved from `.pnk` manifest at startup.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnGameIdentity {
    pub title_id: u64,
    pub build_id: [u8; 32],
    pub engine_family: PnEngineFamily,
}

impl Default for PnGameIdentity {
    fn default() -> Self {
        Self {
            title_id: 0,
            build_id: [0; 32],
            engine_family: PnEngineFamily::Custom,
        }
    }
}

/// Horizon guest address space & memory pool layout (`[memory]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnMemoryLayout {
    pub mem_reserve: u64,
    pub mem_alias: u64,
    pub sys_resource: u64,
    pub app_pool: u64,
    pub mem_stack: u64,
    pub stdalloc_cap: u64,
    pub address_space_bits: u8,
    pub alloc_big_align: bool,
}

impl Default for PnMemoryLayout {
    fn default() -> Self {
        Self {
            mem_reserve: 0x2000_0000,
            mem_alias: 0x1_0000_0000,
            sys_resource: 0x1000_0000,
            app_pool: 0xCD50_0000,
            mem_stack: 0x1000_0000,
            stdalloc_cap: 0,
            address_space_bits: 36,
            alloc_big_align: true,
        }
    }
}

/// Startup frame-pacing policy defaults (`[pacing]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnPacingPolicy {
    pub fps_limit: u32,
    pub fps_limit_max: u32,
    pub fps_limit_min: u32,
    pub fps_target: u32,
    pub present_interval: PnPresentIntervalPolicy,
    pub fps_limit_present: bool,
    pub fps_hold: bool,
    pub fps_decouple: bool,
    pub fps_step_elapsed: bool,
}

impl Default for PnPacingPolicy {
    fn default() -> Self {
        Self {
            fps_limit: 0,
            fps_limit_max: 60,
            fps_limit_min: 0,
            fps_target: 0,
            present_interval: PnPresentIntervalPolicy::Game,
            fps_limit_present: false,
            fps_hold: true,
            fps_decouple: true,
            fps_step_elapsed: false,
        }
    }
}

/// Display & movie startup defaults (`[display_defaults]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnDisplayDefaults {
    pub op_mode: PnOpModePolicy,
    pub needs_firmware_fonts: bool,
    pub movie_nv12_colorspace: u8,
}

impl Default for PnDisplayDefaults {
    fn default() -> Self {
        Self {
            op_mode: PnOpModePolicy::Auto,
            needs_firmware_fonts: false,
            movie_nv12_colorspace: 0,
        }
    }
}

/// Vulkan replay subsystem policies (`[policies.gpu]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnGpuPolicyConfig {
    pub tex_residency: PnTexResidencyPolicy,
    pub tex_upload_track: PnTexUploadTrackPolicy,
    pub tex_linger: PnTexLingerPolicy,
    pub tex_soft_mips: PnTexSoftMipsPolicy,
    pub render_pass: PnRenderPassPolicy,
    pub barrier_mode: PnBarrierModePolicy,
    pub pso_prep: PnPsoPrepPolicy,
    pub pso_async: PnPsoAsyncPolicy,
    pub sparse_textures: PnSparseTexturePolicy,
    pub ubwc_enabled: bool,
    pub img_dead_sweep: bool,
    pub img_decl_remake: bool,
    pub img_gpu_once: bool,
    pub reup_same: bool,
    pub ub_inc: bool,
    pub tex_residency_mb: u32,
    /// Cool baseline chunk size (`v0.1.5-1` = 600 draws) to avoid premature GMEM render-pass splits.
    pub chunk_draws: u32,
    pub chunk_pass_draws: u32,
}

impl Default for PnGpuPolicyConfig {
    fn default() -> Self {
        Self {
            tex_residency: PnTexResidencyPolicy::Standard,
            tex_upload_track: PnTexUploadTrackPolicy::Follow,
            tex_linger: PnTexLingerPolicy::Off,
            tex_soft_mips: PnTexSoftMipsPolicy::Off,
            render_pass: PnRenderPassPolicy::Dynamic,
            barrier_mode: PnBarrierModePolicy::Coalesced,
            pso_prep: PnPsoPrepPolicy::SeededAndLearned,
            pso_async: PnPsoAsyncPolicy::AsyncSkipWarm,
            sparse_textures: PnSparseTexturePolicy::Auto,
            ubwc_enabled: true,
            img_dead_sweep: true,
            img_decl_remake: true,
            img_gpu_once: true,
            reup_same: true,
            ub_inc: true,
            tex_residency_mb: 0,
            chunk_draws: 600,
            chunk_pass_draws: 600,
        }
    }
}

/// NVN frontend & memory dirty-tracking policies (`[policies.nvn]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnNvnPolicyConfig {
    pub replay_threading: PnNvnReplayThreadingPolicy,
    pub drop_pool_ft_on_finalize: bool,
    pub dirty_block_kb: u32,
    pub dirty_block_at: u32,
    pub dirty_fault_run_kb: u32,
}

impl Default for PnNvnPolicyConfig {
    fn default() -> Self {
        Self {
            replay_threading: PnNvnReplayThreadingPolicy::Worker,
            drop_pool_ft_on_finalize: true,
            dirty_block_kb: 64,
            dirty_block_at: 8192,
            dirty_fault_run_kb: 128,
        }
    }
}

/// Host kernel, audio, and codec policies (`[policies.host]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnHostPolicyConfig {
    pub thread_pacing: PnThreadPacingPolicy,
    pub spin_budget_us: u32,
    pub core_preempt: PnCorePreemptPolicy,
    pub core_lock_secs: u32,
    pub audio_clock: PnAudioClockPolicy,
    pub audio_feeder_ring: bool,
    pub audren_wait: bool,
    pub codec_thread: bool,
    pub avc_low_latency: bool,
    pub eos_standin: bool,
}

impl Default for PnHostPolicyConfig {
    fn default() -> Self {
        Self {
            thread_pacing: PnThreadPacingPolicy::PowerSave,
            spin_budget_us: 25,
            core_preempt: PnCorePreemptPolicy::Off,
            core_lock_secs: 20,
            audio_clock: PnAudioClockPolicy::Frames,
            audio_feeder_ring: true,
            audren_wait: true,
            codec_thread: true,
            avc_low_latency: true,
            eos_standin: true,
        }
    }
}

/// Thermal & clock governance policies (`[policies.power]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnPowerPolicyConfig {
    pub gpu_floor: PnGpuFloorPolicy,
    pub gpu_floor_pct: u8,
    pub gpu_floor_beat_ms: u32,
    pub adpf: PnAdpfPolicy,
    pub thermal_cap_30fps: bool,
}

impl Default for PnPowerPolicyConfig {
    fn default() -> Self {
        Self {
            gpu_floor: PnGpuFloorPolicy::Off,
            gpu_floor_pct: 0,
            gpu_floor_beat_ms: 8,
            adpf: PnAdpfPolicy::HintOnly,
            thermal_cap_30fps: false,
        }
    }
}

/// Opt-in runtime feature flags. All default to `false` for zero idle CPU/RAM/thread cost.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PnActiveFeatures {
    pub companion_active: bool,
    pub coop_active: bool,
    pub online_active: bool,
    pub cheats_active: bool,
    pub mods_active: bool,
    pub overlay_active: bool,
    pub shader_watch_active: bool,
    pub framegen_active: bool,
}

/// Diagnostic & developer capture flags. All default to `false` / `0` in production runs.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PnDebugConfig {
    /// Combined bitmask of active `PN_DBG_*` diagnostic/capture flags.
    /// Hot draw and texture loops can short-circuit all diagnostics in one branch (`any_active` or `flags & MASK`).
    pub flags: u64,
    pub any_active: bool,
    pub boot_prof: bool,
    pub guest_dbg: bool,
    pub fs_log: bool,
    pub rt_log: bool,
    pub vk_validate: bool,
    pub nanscan: bool,
    pub stats_overlay: bool,
}

/// Immutable startup configuration resolved once at game launch by `rt-config`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnEngineConfig {
    pub identity: PnGameIdentity,
    pub baseline_epoch: u32,
    pub epoch_holds_mask: u64,
    pub memory: PnMemoryLayout,
    pub pacing: PnPacingPolicy,
    pub display: PnDisplayDefaults,
    pub gpu: PnGpuPolicyConfig,
    pub nvn: PnNvnPolicyConfig,
    pub host: PnHostPolicyConfig,
    pub power: PnPowerPolicyConfig,
    pub features: PnActiveFeatures,
    pub debug: PnDebugConfig,
    pub dev: PnVulkanDevConfig,
    pub present: PnPresentConfig,
    pub pso: PnPsoConfig,
    pub draw: PnDrawConfig,
    pub tex: PnTexConfig,
    pub exec: PnExecConfig,
    pub mem: PnMemConfig,
    pub shader: PnShaderConfig,
}

impl PnEngineConfig {
    /// Returns the safe, cool, zero-idle-cost baseline configuration at `PN_EPOCH_CURRENT`.
    pub fn cool_baseline() -> Self {
        let mut cfg = Self {
            identity: PnGameIdentity::default(),
            baseline_epoch: PN_EPOCH_CURRENT,
            epoch_holds_mask: 0,
            memory: PnMemoryLayout::default(),
            pacing: PnPacingPolicy::default(),
            display: PnDisplayDefaults::default(),
            gpu: PnGpuPolicyConfig::default(),
            nvn: PnNvnPolicyConfig::default(),
            host: PnHostPolicyConfig::default(),
            power: PnPowerPolicyConfig::default(),
            features: PnActiveFeatures::default(),
            debug: PnDebugConfig::default(),
            dev: PnVulkanDevConfig::default(),
            present: PnPresentConfig::default(),
            pso: PnPsoConfig::default(),
            draw: PnDrawConfig::default(),
            tex: PnTexConfig::default(),
            exec: PnExecConfig::default(),
            mem: PnMemConfig::default(),
            shader: PnShaderConfig::default(),
        };
        cfg.apply_epoch_gates();
        cfg
    }

    /// Constructs a configuration pinned to `baseline_epoch` and `epoch_holds_mask`.
    pub fn with_baseline(baseline_epoch: u32, epoch_holds_mask: u64) -> Self {
        let mut cfg = Self {
            baseline_epoch,
            epoch_holds_mask,
            ..Self::cool_baseline()
        };
        cfg.apply_epoch_gates();
        cfg
    }

    /// Synchronizes policy defaults with the Universal Epoch Gates for `(baseline_epoch, epoch_holds_mask)`.
    pub fn apply_epoch_gates(&mut self) {
        let b = self.baseline_epoch;
        let h = self.epoch_holds_mask;

        self.gpu.img_decl_remake = epoch_active(b, PnEpochGateId::VkImgDeclRemake, h);
        self.gpu.img_dead_sweep = epoch_active(b, PnEpochGateId::VkImgDead, h);
        self.gpu.tex_linger = if epoch_active(b, PnEpochGateId::VkTexLingerFresh, h) {
            PnTexLingerPolicy::FreshFrameRt
        } else {
            PnTexLingerPolicy::Off
        };
        self.gpu.img_gpu_once = epoch_active(b, PnEpochGateId::VkImgGpuOnce, h);
        self.gpu.reup_same = epoch_active(b, PnEpochGateId::VkReupSame, h);
        self.gpu.ub_inc = epoch_active(b, PnEpochGateId::VkUbInc, h);
        self.shader.quad_deriv = epoch_active(b, PnEpochGateId::VkQuadDeriv, h);
        self.gpu.chunk_draws = if epoch_active(b, PnEpochGateId::VkChunkBaseline600, h) {
            600
        } else {
            150
        };
        self.gpu.chunk_pass_draws = self.gpu.chunk_draws;
        self.gpu.ubwc_enabled = epoch_active(b, PnEpochGateId::VkUbwcEnabled, h);

        self.nvn.drop_pool_ft_on_finalize =
            epoch_active(b, PnEpochGateId::NvnDropPoolFtOnFinalize, h);
        self.nvn.replay_threading = if epoch_active(b, PnEpochGateId::NvnAsyncCmdWorker, h) {
            PnNvnReplayThreadingPolicy::Worker
        } else {
            PnNvnReplayThreadingPolicy::Inline
        };

        self.host.thread_pacing = if epoch_active(b, PnEpochGateId::HostPowerAwareSpinFutex, h)
        {
            PnThreadPacingPolicy::PowerSave
        } else {
            PnThreadPacingPolicy::Balanced
        };
        self.host.audio_clock = PnAudioClockPolicy::Frames;
    }

    /// Returns `true` when all optional subsystems, power-wasting floors, and debug sinks are off.
    pub fn is_zero_idle_cost(&self) -> bool {
        self.power.gpu_floor == PnGpuFloorPolicy::Off
            && self.power.gpu_floor_pct == 0
            && !self.features.companion_active
            && !self.features.coop_active
            && !self.features.online_active
            && !self.features.cheats_active
            && !self.features.mods_active
            && !self.features.overlay_active
            && !self.features.shader_watch_active
            && !self.features.framegen_active
            && !self.debug.any_active
            && self.debug.flags == 0
            && !self.debug.boot_prof
            && !self.debug.guest_dbg
            && !self.debug.fs_log
            && !self.debug.rt_log
            && !self.debug.vk_validate
            && !self.debug.nanscan
            && !self.debug.stats_overlay
    }
}

impl Default for PnEngineConfig {
    fn default() -> Self {
        Self::cool_baseline()
    }
}

/// Returns the default cool `PnEngineConfig` at `PN_EPOCH_CURRENT`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_engine_config_default() -> PnEngineConfig {
    catch_unwind(PnEngineConfig::cool_baseline).unwrap_or_else(|_| PnEngineConfig::cool_baseline())
}

/// Returns a `PnEngineConfig` with policy defaults resolved for `(baseline, holds_mask)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_engine_config_for_baseline(baseline: u32, holds_mask: u64) -> PnEngineConfig {
    catch_unwind(|| PnEngineConfig::with_baseline(baseline, holds_mask))
        .unwrap_or_else(|_| PnEngineConfig::cool_baseline())
}

/// Returns `true` if `cfg` is non-null and has zero-idle-cost defaults active.
///
/// # Safety
///
/// `cfg` must be either null or a valid, aligned pointer to a `PnEngineConfig`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_engine_config_is_zero_idle_cost(cfg: *const PnEngineConfig) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if cfg.is_null() {
            return false;
        }
        unsafe { (*cfg).is_zero_idle_cost() }
    }))
    .unwrap_or(false)
}
