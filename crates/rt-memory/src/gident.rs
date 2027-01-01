// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Policy and state tracking for identity guest memory (`DM_VK_GIDENT`,
//! `VK_EXT_external_memory_host`).
//!
//! When a Vulkan driver supports importing existing guest virtual memory pointers with matching
//! buffer device addresses (`minImportedHostPointerAlignment`), pools can be imported in place
//! without copy or `mmap` replacement. On failure or unsupported drivers, callers fall back to
//! `PlacedMap`.

use core::sync::atomic::{AtomicU64, Ordering};

pub use rt_config::RawloadWindow;

/// Cached `VkPhysicalDeviceExternalMemoryHostPropertiesEXT::minImportedHostPointerAlignment`.
static GIDENT_ALIGN: AtomicU64 = AtomicU64::new(0);

/// Returns whether identity guest memory (`DM_VK_GIDENT`) is currently active.
pub fn gident_active() -> bool {
    rt_config::pn_rt_config_gident_active()
}

/// Sets the identity guest memory latch and returns the previous value.
pub fn set_gident_active(active: bool) -> bool {
    rt_config::pn_rt_config_set_gident_active(active)
}

/// Returns `true` only when the 1-page probe succeeded and no `PlacedMap` fallback poisoned it.
pub fn gident_all_identity() -> bool {
    rt_config::gident_all_identity()
}

/// Latches `GIDENT_ALL_IDENTITY` as verified unless it was already poisoned.
pub fn latch_gident_all_identity() -> bool {
    rt_config::latch_gident_all_identity()
}

/// Permanently poisons `GIDENT_ALL_IDENTITY` and clears any active raw-load window.
pub fn poison_gident_all_identity() {
    rt_config::poison_gident_all_identity();
}

/// Installs or clears the verified guest VA window used by `DM_VK_RAWLOAD=2`.
pub fn set_rawload_window(win: Option<RawloadWindow>) {
    rt_config::set_rawload_window(win);
}

/// Returns the verified guest VA window when `gident_all_identity()` is true.
pub fn rawload_window() -> Option<RawloadWindow> {
    rt_config::rawload_window()
}

/// Computes the inclusive-exclusive 4 GiB block window `(hi0, nhi)` covering `[lo, hi)`.
pub fn window_from_range(lo: u64, hi: u64) -> Option<(u32, u32)> {
    if lo >= hi {
        return None;
    }
    let hi0 = (lo >> 32) as u32;
    let hi_last = ((hi - 1) >> 32) as u32;
    let nhi = hi_last.checked_sub(hi0)?.checked_add(1)?;
    Some((hi0, nhi))
}

/// Returns `true` when `[lo, hi)` fits strictly inside `[hi0 << 32, (hi0 + nhi) << 32)`.
pub fn window_covers_range(hi0: u32, nhi: u32, lo: u64, hi: u64) -> bool {
    if nhi == 0 || lo >= hi {
        return false;
    }
    let h_lo = (lo >> 32) as u32;
    let h_last = ((hi - 1) >> 32) as u32;
    h_lo.wrapping_sub(hi0) < nhi && h_last.wrapping_sub(hi0) < nhi
}

/// Records the driver's `minImportedHostPointerAlignment` (0 when unknown).
pub fn set_gident_align(align: u64) {
    GIDENT_ALIGN.store(align, Ordering::Release);
}

/// Returns the cached `minImportedHostPointerAlignment` (defaulting to 4096 when unset).
pub fn gident_align() -> u64 {
    let a = GIDENT_ALIGN.load(Ordering::Acquire);
    if a == 0 { 4096 } else { a }
}

/// Decides whether to attempt `VK_EXT_external_memory_host` identity guest memory import.
///
/// - Requires both `has_ext` and `has_bda`.
/// - `env_mode == 0`: always disabled (`DM_VK_GIDENT=0`).
/// - `env_mode == 1`: enabled (`DM_VK_GIDENT=1`), falling back to `PlacedMap` if import fails.
/// - `env_mode < 0` (auto/unset): enabled only when `meta_supports_import` is true.
pub fn should_enable_gident(
    env_mode: i32,
    has_ext: bool,
    meta_supports_import: bool,
    has_bda: bool,
) -> bool {
    if !has_ext || !has_bda {
        return false;
    }
    if env_mode == 0 {
        return false;
    }
    if env_mode > 0 {
        return true;
    }
    meta_supports_import
}

/// Aligns `[lo, hi)` outward to `min_align` (must be a power of two >= 4096).
/// Returns `None` on invalid alignment, empty range, or arithmetic overflow.
pub fn align_range(lo: u64, hi: u64, min_align: u64) -> Option<(u64, u64)> {
    if lo >= hi || min_align < 4096 || !min_align.is_power_of_two() {
        return None;
    }
    let mask = min_align - 1;
    let a_lo = lo & !mask;
    let a_hi = hi.checked_add(mask)? & !mask;
    (a_hi > a_lo).then_some((a_lo, a_hi))
}

/// Returns `true` when the imported buffer's device address equals the guest virtual address.
pub fn is_identity_bda(guest_addr: u64, bda: u64) -> bool {
    guest_addr != 0 && guest_addr == bda
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enable_policy_respects_env_ext_bda_and_meta() {
        // Requires both extension and BDA in every mode.
        assert!(!should_enable_gident(1, false, true, true));
        assert!(!should_enable_gident(1, true, true, false));
        assert!(!should_enable_gident(-1, false, true, true));
        // Explicit 0 disables even when meta advertises support.
        assert!(!should_enable_gident(0, true, true, true));
        // Auto (-1) requires meta flag.
        assert!(!should_enable_gident(-1, true, false, true));
        assert!(should_enable_gident(-1, true, true, true));
        // Explicit 1 enables without meta flag.
        assert!(should_enable_gident(1, true, false, true));
    }

    #[test]
    fn align_range_handles_valid_and_overflow_inputs() {
        assert_eq!(align_range(0x1200, 0x2100, 4096), Some((0x1000, 0x3000)));
        assert_eq!(
            align_range(0x10000, 0x20000, 65536),
            Some((0x10000, 0x20000))
        );
        assert_eq!(align_range(0x1000, 0x1000, 4096), None);
        assert_eq!(align_range(0x2000, 0x1000, 4096), None);
        assert_eq!(align_range(0x1000, 0x2000, 2048), None);
        assert_eq!(align_range(0x1000, 0x2000, 6000), None);
        assert_eq!(align_range(0, u64::MAX, 4096), None);
    }

    #[test]
    fn identity_bda_check() {
        assert!(!is_identity_bda(0, 0));
        assert!(!is_identity_bda(0x1000, 0x2000));
        assert!(is_identity_bda(0x70_0000_1000, 0x70_0000_1000));
    }

    #[test]
    fn window_range_and_coverage() {
        assert_eq!(window_from_range(0x1000, 0x1000), None);
        assert_eq!(
            window_from_range(0x10_0000_0000, 0x11_0000_0000),
            Some((0x10, 1))
        );
        assert_eq!(
            window_from_range(0x10_0000_0000, 0x12_0000_0001),
            Some((0x10, 3))
        );
        assert!(window_covers_range(0x10, 4, 0x10_0000_1000, 0x13_ffff_f000));
        assert!(!window_covers_range(
            0x10,
            4,
            0x10_0000_1000,
            0x14_0000_0001
        ));
        assert!(!window_covers_range(
            0x10,
            0,
            0x10_0000_1000,
            0x10_0000_2000
        ));
    }
}
