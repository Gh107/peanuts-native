// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Guest memory and resource lifetime for the Vulkan replay.
//!
//! - [`guest`]: the placed guest segments and the holes in them, and where a guest range is for
//!   the GPU (`vka_mem.c` lookup, `vka_addr`).
//! - [`lifetime`]: images and views reached only through generation-checked handles, destroyed
//!   only after the last submission that used them is done.
//! - [`strategy`]: placed maps, the exported alias, the AHardwareBuffer alias or shadow buffers,
//!   from the startup probes.
//! - [`shadow`]: follows the C texture cache (`DM_VK_MEM_SHADOW`) and counts where the rules
//!   here would have decided otherwise.
//! - [`vwin`]: windows over an NVN virtual pool (one sparse buffer, or a mirror copy where
//!   sparse buffers cannot take the guest memory), as `vka_mem.c` `vka_vwin_run` uses them.
//! - [`trim`]: the HAL's memory advice (`cache_trim_level`) applied to the background pipeline work and the uploads.
//! - [`pool_policy`]: deferred pool materialization, zero-slack sizing under low RAM, and
//!   `gmem_active` gating for addressed texture-only pools.
//! - [`bounds`]: Tier-1 leaf-locked buffer bounds table to narrow unknown-length lookups without
//!   promoting chunked big pools.
//! - [`bss_fileback`]: sparse module `.bss` unlinked flash file-backing guard and aged alias
//!   hole-punch sweep tracker.
//! - [`pool_heir`]: which pool takes a placed segment that would leave the GPU, and the pools by address (`vka_mem.c`).
//! - [`pool_late`]: asks for placed memory that could not be answered at once (`vka_mem.c`).
//! - [`join_cap`]: how much memory a join of placed parts may make one segment of (`vka_mem.c`).
//! - [`file_pieces`]: the guest ranges still mapped from the pools' backing file (`vka_mem.c` "File-backed pools").
//! - [`pending_givebacks`]: segments detached and not yet given back, and the wait for them (`vka_mem.c`).
//! - [`place_diag`]: what placed memory was asked for, and ranges placed again after a give-back (`vka_mem.c`, logging).
//! - [`pool_parts`]: large memory pools placed by parts, and joining the parts (`vka_mem.c`).
//! - [`gmem_table`]: the table shaders find a guest address's pool in, with its lookup hints and the sink (`vka_draw.c` `gmem_map`).
//! - [`gmem_radix`]: 3-level (`9+9+9`) radix page table for 39-bit `gmem_map` guest-to-BDA
//!   translation with sink fallback.
//! - [`gmem_log`]: the reader of the raw global memory write log, which says where the GPU stored.
//! - [`gml_coalesce`]: guest-memory range coalescing with gap/size caps and single-tenant alias
//!   flush skip policy.
//! - [`tail`]: the guest ranges of a frame's tail (`DM_NVN_TAIL_RELEASE`, through `rt-vk-backend`).
//! - [`tex_defer`]: bounded interval-coalescing queue for deferred texture-pool address ranges.
//! - [`small_blocks`]: the pieces small pools have of shared blocks, where each allocation takes milliseconds.
//! - [`prot_cache`]: the protections of the guest block's pages, kept current by the changes made here (`vka_mem.c`).
//! - [`sparse_tiles`]: the memory behind the tiles of sparse residency images, and where their tiles lie (`vka_sparse.c`).
//! - [`scratch_keep`]: how much idle upload and scratch memory the replay keeps, after the most it needed at once lately.
//! - [`seg_linger`]: bounded placed-segment linger cache (`refs == 0` grace period) with churn
//!   detection and adaptive async give-back hysteresis.
//! - [`extents`]: first-fit aligned free-extent allocator for image memory blocks (`imgmem_plan/allocator.rs`).
//! - `fd_log`: the file descriptors the process has open, for the log (`DM_FD_LOG`).
//! - [`mapbudget`]: process memory-maps budget policy and zero-allocation `/proc/self/maps` histogram (`vka_mem.c`).
//! - [`guest_layout`]: the size of the guest block's alias region (`hle_svc.c`).
//! - [`imgfam`]: live resolution-variant image families and shared allocation planning
//!   (`vka_tex.c`, `imgmem_plan/allocator.rs`).
//! - [`zshare`]: zero-shared image memory bookkeeping (`imgmem_plan/allocator.rs`, `vka_tex.c`).
//! - [`app_pool`]: the application pool the map limit counts against, and the total GetInfo reports.
//! - [`sa_align`]: 64 KB alignment of the SDK allocator's large blocks, and its counters.
//! - [`code_plan`]: code words a profile has written into main before it is sealed: frame rate plans and options (`loader.c`).
//! - [`aspect_plan`]: a game's own 16:9 number made the picture's shape, at the same point.
//! - [`live_pools`]: the game's live memory pools, for threads that read a texture's pool later (`rt-nvn host/pools.rs`, `vka_tex.c`).
//! - [`flushed`]: what the CPU published with `nvnMemoryPoolFlushMappedRange` (`rt-nvn host/pools.rs`, `vka_tex.c`).
//! - `dirty`: what the CPU wrote since the GPU's copy of it was made, by write protection (`nvn_dirty.h`).
//! - [`thread_blocks`]: the block of memory a thread holds until it ends, the segment lookup's cache (`vka_mem.c`).
//! - [`virtual_pools`]: the page tables of NVN virtual pools, and what the replay reads through them (`rt-nvn host/virtual_pools.rs`, `vka_mem.c`,
//!   `vka_tex.c`).
//! - [`ffi`]: the C ABI (`engine/include/pn_memory.h`), called per resource lifetime event, per
//!   prune and once at device setup.

#![deny(clashing_extern_declarations)]

#[cfg(any(
    target_os = "android",
    feature = "c-host",
    all(unix, feature = "c-dirty")
))]
unsafe extern "C" {
    /// loader.c compares the address against module ranges without dereferencing it.
    /// The result is null outside the game modules and otherwise belongs to the loader.
    safe fn module_of(at: *const std::ffi::c_void) -> *mut std::ffi::c_void;
}

pub mod app_pool;
pub mod aspect_plan;
pub mod bounds;
pub mod bss_fileback;
pub mod code_plan;
#[cfg(unix)]
pub mod dirty;
pub mod extents;
pub mod fb_set;
#[cfg(unix)]
pub mod fd_log;
pub mod ffi;
pub mod file_pieces;
pub mod flushed;
pub mod gident;
pub mod gmem_log;
pub mod gmem_radix;
pub mod gmem_table;
pub mod gml_coalesce;
pub mod guest;
pub mod guest_layout;
pub mod imgfam;
pub mod join_cap;
pub mod lifetime;
pub mod live_pools;
pub mod mapbudget;
pub mod pending_givebacks;
pub mod place_diag;
pub mod pool_heir;
pub mod pool_late;
pub mod pool_parts;
pub mod pool_policy;
pub mod prot_cache;
pub mod prot_runs;
pub mod sa_align;
pub mod scratch_keep;
pub mod seg_linger;
pub mod shadow;
pub mod small_blocks;
pub mod sparse_tiles;
pub mod stats;
pub mod strategy;
pub mod tail;
pub mod tex_defer;
pub mod thread_blocks;
pub mod trim;
pub mod unplace_copy;
#[cfg(unix)]
pub mod virtual_pools;
pub mod vwin;
pub mod zshare;

pub use app_pool::{
    PN_MEM_SWITCH_APP_POOL, PnMapLimit, PnMapLimitFrom, PnMapLimitMode, pn_mem_map_limit,
    pn_mem_map_limit_lift,
};
pub use bounds::{BoundsTable, PN_MEM_BIG_POOL_MIN, PN_MEM_BOUNDS_DEFAULT_CAP, PnBoundHit};
pub use bss_fileback::{
    HolePunchSweep, PN_MEM_BSS_DISK_RESERVE, PN_MEM_BSS_MIN_BYTES, PN_MEM_BSS_PAGE,
    PN_MEM_BSS_PUNCH_AGE_MS, PN_MEM_BSS_RAM_CEIL_MB, PN_MEM_BSS_SWEEP_DEFAULT_CAP, PnBssDecision,
    PnPunchRange,
};
pub use fb_set::{
    FbSetSpec, FbSettingVal, PnFbEnvGetFn, PnFbMainImage, PnFbMemReadFn, PnFbSimTimeFound,
    PnFbWritePrepFn, decode_aarch64_adrp_add, parse_fb_set_spec, pn_mem_fb_find_sim_time,
    pn_mem_fb_set_tick,
};

pub use extents::*;
pub use ffi::*;
pub use gmem_log::{
    PN_MEM_GMEM_LOG_MAX_BYTES, PnMemGmemLogEntry, PnMemGmemLogPage, pn_mem_gmem_log_bytes,
    pn_mem_gmem_log_walk,
};
pub use gmem_radix::{
    GmemRadix, PN_MEM_RADIX_ENTRIES, PN_MEM_RADIX_LEVEL_BITS, PN_MEM_RADIX_LEVEL_MASK,
    PN_MEM_RADIX_PAGE_MASK, PN_MEM_RADIX_PAGE_SHIFT, PN_MEM_RADIX_PAGE_SIZE, PN_MEM_RADIX_VA_BITS,
    PN_MEM_RADIX_VA_LIMIT, PnRadixRun, PnRadixStats,
};
pub use gml_coalesce::{
    PN_MEM_GML_DEFAULT_MAX_GAP, PN_MEM_GML_DEFAULT_MAX_MERGED, PnAliasFlushIn, PnFlushDecision,
    PnGmlCoalesceCfg, PnGmlRange, can_merge, coalesce_ranges, decide_alias_flush, make_range,
    strategy_supports_alias_flush_skip, total_bytes,
};
pub use guest::{GuestMap, PnChunksExport, PnHoles, PnMemRange};
pub use guest_layout::{PnGuestAlias, PnGuestAliasFrom, pn_mem_guest_alias, pn_mem_legacy_stack};
pub use imgfam::*;
pub use lifetime::{Fence, Lifetimes, PnResHandle, ReleaseError};
pub use mapbudget::*;
pub use pool_policy::{
    HIGH_MEM_FLOOR_MB, LOW_MEM_CEIL_MB, PnPoolKind, PnPoolPlan, PnPoolPolicyCfg, PnPoolState,
    PnRamTier, effective_part_min_bytes, low_mem_join_floor_mb,
};
pub use sa_align::{
    PnSaCounts, PnSaResult, pn_mem_sa_align_for, pn_mem_sa_align_on, pn_mem_sa_note,
};
pub use seg_linger::{
    PN_MEM_LINGER_MAP_PRESSURE_CUTOFF, PN_MEM_LINGER_TRIM_CUTOFF, PnSegLingerCfg,
    PnSegLingerDecision, SegLinger, should_evict_for_cover,
};
pub use shadow::{
    MemShadow, PN_MEM_SH_DROP_DEAD, PN_MEM_SH_DROP_PRESSURE, PN_MEM_SH_SHAPE_1D,
    PN_MEM_SH_SHAPE_3D, PN_MEM_SH_SHAPE_CUBE, PN_MEM_SH_SHAPE_RANGE, PnMemShadowStats,
};
pub use stats::*;
pub use strategy::{PnMemChoice, PnMemProbe, ahb_fd_pick, ahb_probe_due, choose, fd_look};
pub use tex_defer::{PN_MEM_TEX_DEFER_CAP, PnTexDeferRange, TexDefer};
pub use vwin::{
    PN_MEM_VW_GRAN, PN_MEM_VW_MAX, PN_MEM_VW_MIRROR, PN_MEM_VW_MIRROR_CAP,
    PN_MEM_VW_MIRROR_CAP_LOW, PN_MEM_VW_MIRROR_CAP_MID, PN_MEM_VW_PIECES, PN_MEM_VW_RW_WIN_CAP,
    PN_MEM_VW_RW_WIN_CAP_LOW, PN_MEM_VW_SPARSE, PnVwAutoIn, PnVwBind, PnVwCopy, PnVwMirrorPlan,
    PnVwMirrorReason, PnVwPiece, PnVwScatter, Windows, decide_mirror, mirror_cap_for_tier,
    rw_window_cap_for_tier,
};
pub use zshare::*;

/// For the tests that open pipes, or count the process's.
#[cfg(test)]
fn test_pipes() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
