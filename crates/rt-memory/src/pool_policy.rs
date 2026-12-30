// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Deferred memory pool materialization, zero-slack sizing under low RAM, and `gmem_active` gating
//! for addressed texture-only pools.
//!
//! Design goals:
//!
//! - Defer ordinary pool `VkBuffer`, `VkDeviceMemory`, and `AHardwareBuffer` materialization until
//!   first actual GPU residency or lookup.
//! - Switch to zero-slack allocation sizing when device RAM is in the [`PnRamTier::LowMem`] tier
//!   (`< 6 GiB`).
//! - Keep addressed texture-only pools on temporary staging upload until a shader actually binds
//!   `gmem_map` (`gmem_active == true`).
//! - Keep every decision explicitly safe across [`PnMemChoice::AhbAlias`] (Mali stock),
//!   [`PnMemChoice::PlacedMap`] (Adreno, Turnip, PanVK), [`PnMemChoice::ExportedAlias`], and
//!   [`PnMemChoice::ShadowBufferPool`].

use core::sync::atomic::{AtomicBool, Ordering};

use crate::strategy::PnMemChoice;

/// Devices below 6 GiB of total RAM use the low-memory zero-slack tier.
pub const LOW_MEM_CEIL_MB: u64 = 6 * 1024;
/// Devices at or above 10 GiB of total RAM use the high-memory tier.
pub const HIGH_MEM_FLOOR_MB: u64 = 10 * 1024;
/// Default cap in MiB for Unreal `r.Streaming.PoolSize` on low-memory devices (`< 6 GiB`).
pub(crate) const LOW_MEM_UE_TEXTURE_POOL_CAP_MB: u32 = 300;
/// Cap in MiB for Unreal `r.Streaming.PoolSize` on mid-memory devices (`6..10 GiB`) with the RAM saver on.
pub(crate) const MID_MEM_UE_TEXTURE_POOL_CAP_MB: u32 = 400;

/// Device RAM tier used to tune allocation slack and deferral strictness.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnRamTier {
    /// Under 6 GiB total RAM: zero-slack sizing and strict deferral.
    LowMem = 0,
    /// 6 GiB to under 10 GiB total RAM (also the safe fallback when RAM total is unknown).
    #[default]
    Mid = 1,
    /// 10 GiB or more total RAM.
    High = 2,
}

/// Guest NVN memory pool category relevant to materialization policy.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnPoolKind {
    /// General buffer or mixed CPU/GPU pool.
    #[default]
    Ordinary = 0,
    /// Pool holding only texture storage (no buffers bound directly to shaders).
    TextureOnly = 1,
    /// Shader code pool (`NVN_MEMORY_POOL_FLAGS_SHADER_CODE`).
    ShaderCode = 2,
    /// Physical backing pool for NVN virtual pools (`GPU_NO_ACCESS`).
    Physical = 3,
    /// Virtual address range pool.
    Virtual = 4,
    /// Short-lived upload or replay scratch pool.
    Scratch = 5,
}

/// Lifecycle state of a pool under deferred materialization.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnPoolState {
    /// Registered as guest anonymous memory; no GPU backing allocated yet.
    #[default]
    Deferred = 0,
    /// Kept on temporary staging uploads while `gmem_active` is false.
    StagingOnly = 1,
    /// Currently transitioning to GPU-resident memory on a worker or caller thread.
    Materializing = 2,
    /// Backed by placed, exported, AHardwareBuffer, or shadow Vulkan memory.
    Resident = 3,
    /// Finalization requested; waiting for in-flight materialization or GPU work.
    Finalizing = 4,
    /// Finalized and released; must never be materialized again.
    Finalized = 5,
}

/// Policy configuration supplied by the host runtime.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnPoolPolicyCfg {
    /// Active guest memory strategy chosen by [`crate::strategy::choose`].
    pub strategy: PnMemChoice,
    /// Device RAM tier from [`classify_ram_tier`].
    pub ram_tier: PnRamTier,
    /// Whether any shader in this session has bound `gmem_map` (raw global memory).
    pub gmem_active: bool,
    /// Defer ordinary pool backing until first GPU lookup/residency.
    pub defer_ordinary: bool,
    /// Keep addressed texture-only pools on staging upload while `gmem_active` is false.
    pub gate_tex_on_gmem: bool,
    /// Minimum pool size in bytes before placing by parts (0 disables part placement).
    pub part_min_bytes: u64,
    /// Granule size in bytes for part placement.
    pub part_gran_bytes: u64,
}

impl Default for PnPoolPolicyCfg {
    fn default() -> Self {
        Self {
            strategy: PnMemChoice::PlacedMap,
            ram_tier: PnRamTier::Mid,
            gmem_active: false,
            defer_ordinary: true,
            gate_tex_on_gmem: true,
            part_min_bytes: 1024 << 20,
            part_gran_bytes: 16 << 20,
        }
    }
}

/// Decision returned by [`decide_init`] and [`decide_lookup`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPoolPlan {
    /// True when the caller should allocate/map GPU backing now.
    pub should_materialize: bool,
    /// True when allocations should omit spare slack headroom (`LowMem`).
    pub zero_slack: bool,
    /// True when texture uploads should stay on temporary staging buffers.
    pub stay_staging: bool,
    /// True when the pool should be materialized in granules rather than as one block.
    pub use_parts: bool,
    /// Granule size in bytes when `use_parts` is true.
    pub part_gran_bytes: u64,
    /// State the pool should transition to.
    pub next_state: PnPoolState,
}

static GMEM_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Classifies total device RAM (in MiB) into [`PnRamTier`].
///
/// An unknown reading (`0`) maps to [`PnRamTier::Mid`] so missing procfs data never forces
/// aggressive low-memory behavior unintentionally.
pub fn classify_ram_tier(mem_total_mb: u64) -> PnRamTier {
    if mem_total_mb == 0 {
        PnRamTier::Mid
    } else if mem_total_mb < LOW_MEM_CEIL_MB {
        PnRamTier::LowMem
    } else if mem_total_mb >= HIGH_MEM_FLOOR_MB {
        PnRamTier::High
    } else {
        PnRamTier::Mid
    }
}

/// Returns true when the RAM tier requires zero-slack allocations.
pub fn zero_slack(tier: PnRamTier) -> bool {
    tier == PnRamTier::LowMem
}

/// Effective minimum pool size in bytes before placing by parts (`16 MiB` granules).
///
/// When `env_explicit` is false and `tier` is [`PnRamTier::LowMem`], the default `1024 MiB`
/// threshold is lowered to `256 MiB` so mid-sized pools are placed on demand. `0` stays disabled.
pub fn effective_part_min_bytes(cfg_part_min_mb: u32, env_explicit: bool, tier: PnRamTier) -> u64 {
    if cfg_part_min_mb == 0 {
        return 0;
    }
    let mb = if !env_explicit && tier == PnRamTier::LowMem {
        cfg_part_min_mb.min(256)
    } else {
        cfg_part_min_mb
    };
    (mb as u64) << 20
}

/// Minimum cap in MiB for memory pool joins while memory is under pressure.
pub fn low_mem_join_floor_mb(tier: PnRamTier) -> u64 {
    if tier == PnRamTier::LowMem { 128 } else { 256 }
}

/// Effective Unreal `r.Streaming.PoolSize` target in MiB scaled for device RAM.
///
/// Explicit env overrides (`env_explicit == true`), disabled values (`0`), and unknown RAM totals
/// (`0`) pass through unchanged. On `LowMem` (`< 6 GiB`) devices larger profile targets are capped to
/// `300 MiB`. On `Mid` (`6..10 GiB`) they are capped to `400 MiB` with the RAM saver on only: the cap
/// leaves whole surfaces blurry (Borderlands 3), and an 8 GB phone ran the profile's `1000 MiB` for
/// eight minutes. `High` stays untouched.
pub fn effective_ue_texture_pool_mb(
    configured_mb: u32,
    env_explicit: bool,
    ram_saver: bool,
    total_ram_mb: u64,
) -> u32 {
    if env_explicit || configured_mb == 0 || total_ram_mb == 0 {
        return configured_mb;
    }
    match classify_ram_tier(total_ram_mb) {
        PnRamTier::LowMem => configured_mb.min(LOW_MEM_UE_TEXTURE_POOL_CAP_MB),
        PnRamTier::Mid if ram_saver => configured_mb.min(MID_MEM_UE_TEXTURE_POOL_CAP_MB),
        PnRamTier::Mid | PnRamTier::High => configured_mb,
    }
}

/// Rounds `requested` up to `align` without adding extra slack headroom in [`PnRamTier::LowMem`].
///
/// Returns `requested` unchanged when `align <= 1`. Uses saturating arithmetic so oversized
/// requests never wrap around to a small allocation.
pub fn allocation_size_with_slack(requested: u64, align: u64, ram_tier: PnRamTier) -> u64 {
    if requested == 0 || align <= 1 {
        return requested;
    }
    let aligned = {
        let mask = align.saturating_sub(1);
        if align.is_power_of_two() {
            requested.checked_add(mask).map_or(u64::MAX, |v| v & !mask)
        } else {
            let rem = requested % align;
            if rem == 0 {
                requested
            } else {
                requested.saturating_add(align - rem)
            }
        }
    };
    if zero_slack(ram_tier) {
        return aligned;
    }
    // Non-LowMem tiers keep exact alignment too; spare slack is reserved for explicit caller
    // growth policies rather than silently inflating every pool allocation.
    aligned
}

/// Returns true if the process has recorded a shader binding `gmem_map`.
pub fn gmem_active() -> bool {
    GMEM_ACTIVE.load(Ordering::Acquire)
}

/// Sets the process-global `gmem_active` latch and returns the previous value.
pub fn set_gmem_active(active: bool) -> bool {
    GMEM_ACTIVE.swap(active, Ordering::AcqRel)
}

/// Marks `gmem_active` true. Returns `true` only on the first `false -> true` transition so callers
/// can log or trigger one-time work without locking.
pub fn mark_gmem_active() -> bool {
    !GMEM_ACTIVE.swap(true, Ordering::AcqRel)
}

/// Whether part placement is permitted for the given memory strategy and pool size.
fn parts_allowed(strategy: PnMemChoice, size: u64, cfg: &PnPoolPolicyCfg) -> bool {
    if cfg.part_min_bytes == 0 || cfg.part_gran_bytes == 0 || size < cfg.part_min_bytes {
        return false;
    }
    matches!(
        strategy,
        PnMemChoice::PlacedMap | PnMemChoice::ExportedAlias | PnMemChoice::AhbAlias
    )
}

/// Decides pool handling at `nvnMemoryPoolInitialize`.
///
/// Ordinary pools, texture-only pools, shader-code pools, and physical backing pools are deferred
/// until first actual GPU residency so unused gralloc dmabufs (Mali `AhbAlias`), KGSL/DRM VMAs
/// (`PlacedMap`), and shadow host buffers (`ShadowBufferPool`) are not committed at init time.
pub fn decide_init(kind: PnPoolKind, size: u64, cfg: &PnPoolPolicyCfg) -> PnPoolPlan {
    let zs = zero_slack(cfg.ram_tier);
    let use_parts = parts_allowed(cfg.strategy, size, cfg);
    let gran = if use_parts { cfg.part_gran_bytes } else { 0 };

    // Virtual pools carry no direct backing of their own.
    if kind == PnPoolKind::Virtual || size == 0 {
        return PnPoolPlan {
            should_materialize: false,
            zero_slack: zs,
            stay_staging: false,
            use_parts: false,
            part_gran_bytes: 0,
            next_state: PnPoolState::Deferred,
        };
    }

    // Addressed texture-only pools stay on temporary staging uploads until gmem_map is bound.
    // On Mali AhbAlias this avoids consuming scarce gralloc dmabuf allocations and fd slots.
    if kind == PnPoolKind::TextureOnly && cfg.gate_tex_on_gmem && !cfg.gmem_active {
        return PnPoolPlan {
            should_materialize: false,
            zero_slack: zs,
            stay_staging: true,
            use_parts,
            part_gran_bytes: gran,
            next_state: PnPoolState::StagingOnly,
        };
    }

    // Shader-code and physical backing pools stay deferred until a command actually hands them to
    // the GPU, regardless of `defer_ordinary`.
    if matches!(kind, PnPoolKind::ShaderCode | PnPoolKind::Physical) {
        return PnPoolPlan {
            should_materialize: false,
            zero_slack: zs,
            stay_staging: false,
            use_parts,
            part_gran_bytes: gran,
            next_state: PnPoolState::Deferred,
        };
    }

    // Ordinary and scratch pools defer when enabled, or under LowMem / AhbAlias pressure.
    let defer = cfg.defer_ordinary || zs || cfg.strategy == PnMemChoice::AhbAlias;
    if defer {
        PnPoolPlan {
            should_materialize: false,
            zero_slack: zs,
            stay_staging: false,
            use_parts,
            part_gran_bytes: gran,
            next_state: PnPoolState::Deferred,
        }
    } else {
        PnPoolPlan {
            should_materialize: true,
            zero_slack: zs,
            stay_staging: false,
            use_parts,
            part_gran_bytes: gran,
            next_state: PnPoolState::Materializing,
        }
    }
}

/// Decides pool handling when a lookup or residency request arrives for `[addr, addr + len)`.
///
/// `is_gmem_bind` overrides texture-only staging gating because a shader reading raw global
/// memory requires the pool's GPU backing. `Finalizing` and `Finalized` pools are never
/// re-materialized.
pub fn decide_lookup(
    kind: PnPoolKind,
    state: PnPoolState,
    size: u64,
    is_gmem_bind: bool,
    is_tex_upload_only: bool,
    cfg: &PnPoolPolicyCfg,
) -> PnPoolPlan {
    let zs = zero_slack(cfg.ram_tier);
    let use_parts = parts_allowed(cfg.strategy, size, cfg);
    let gran = if use_parts { cfg.part_gran_bytes } else { 0 };

    // Never revive a pool that is finalizing or already finalized, or re-materialize a resident one.
    match state {
        PnPoolState::Finalizing | PnPoolState::Finalized => {
            return PnPoolPlan {
                should_materialize: false,
                zero_slack: zs,
                stay_staging: false,
                use_parts: false,
                part_gran_bytes: 0,
                next_state: state,
            };
        }
        PnPoolState::Resident | PnPoolState::Materializing => {
            return PnPoolPlan {
                should_materialize: false,
                zero_slack: zs,
                stay_staging: false,
                use_parts,
                part_gran_bytes: gran,
                next_state: state,
            };
        }
        PnPoolState::Deferred | PnPoolState::StagingOnly => {}
    }

    if kind == PnPoolKind::Virtual || size == 0 {
        return PnPoolPlan {
            should_materialize: false,
            zero_slack: zs,
            stay_staging: false,
            use_parts: false,
            part_gran_bytes: 0,
            next_state: state,
        };
    }

    // Texture-only uploads stay on temporary staging buffers until a shader binds gmem_map.
    let gmem_on = cfg.gmem_active || is_gmem_bind;
    if kind == PnPoolKind::TextureOnly && is_tex_upload_only && cfg.gate_tex_on_gmem && !gmem_on {
        return PnPoolPlan {
            should_materialize: false,
            zero_slack: zs,
            stay_staging: true,
            use_parts,
            part_gran_bytes: gran,
            next_state: PnPoolState::StagingOnly,
        };
    }

    // ShadowBufferPool, AhbAlias, ExportedAlias, and PlacedMap all materialize safely here.
    PnPoolPlan {
        should_materialize: true,
        zero_slack: zs,
        stay_staging: false,
        use_parts,
        part_gran_bytes: gran,
        next_state: PnPoolState::Materializing,
    }
}

/// Returns true when a pool may begin finalization immediately without waiting for materialization.
pub fn can_finalize_now(state: PnPoolState) -> bool {
    state != PnPoolState::Materializing
}

/// Returns the state transition when finalization is requested for a pool in `state`.
pub fn next_on_finalize(state: PnPoolState) -> PnPoolState {
    match state {
        PnPoolState::Materializing => PnPoolState::Finalizing,
        PnPoolState::Deferred | PnPoolState::StagingOnly | PnPoolState::Resident => {
            PnPoolState::Finalized
        }
        PnPoolState::Finalizing => PnPoolState::Finalizing,
        PnPoolState::Finalized => PnPoolState::Finalized,
    }
}

/// Returns true if completing materialization transitions cleanly to [`PnPoolState::Resident`], or
/// false if finalization raced and the caller must immediately release the newly created backing.
pub fn finish_materialize(state: PnPoolState) -> PnPoolState {
    match state {
        PnPoolState::Finalizing | PnPoolState::Finalized => PnPoolState::Finalizing,
        _ => PnPoolState::Resident,
    }
}
