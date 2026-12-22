// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! PSO cache blob deduplication, post-prewarm save coordination, and tight-RAM startup prewarm
//! bounds exposed across the `pn_pso.h` C ABI.

use std::sync::atomic::{AtomicBool, Ordering};

/// Standard 64-bit FNV-1a offset basis.
pub const FNV1A_64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
/// Standard 64-bit FNV-1a prime.
pub const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Default maximum pipelines prewarmed on startup.
pub const PN_PSO_PREWARM_CAP_DEFAULT: u32 = 8192;
/// Bounded maximum pipelines prewarmed on tight-RAM devices (`< 6 GiB`).
pub const PN_PSO_PREWARM_CAP_LOW_MEM: u32 = 4096;
/// Devices strictly below this total RAM (MiB) are treated as tight-RAM for startup prewarm.
pub const PN_PSO_PREWARM_TIGHT_RAM_MB: u64 = 6144;
/// Minimum `MemAvailable` percentage of total RAM required to continue startup prewarm.
pub const PN_PSO_PREWARM_MIN_AVAIL_PCT: u64 = 25;

static POST_PREWARM_SAVE_DUE: AtomicBool = AtomicBool::new(false);

/// Computes a deterministic, non-zero 64-bit FNV-1a hash of `bytes`.
///
/// Zero is reserved as the "no previous cache blob saved" sentinel, so a raw hash of `0` is
/// folded to `1`.
pub fn blob_hash(bytes: &[u8]) -> u64 {
    let mut h = FNV1A_64_OFFSET;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV1A_64_PRIME);
    }
    if h == 0 { 1 } else { h }
}

/// Decides whether a pipeline cache blob should be persisted to flash.
///
/// Returns `(false, prev_hash)` when `bytes` is empty or matches both a non-zero `prev_hash` and
/// `prev_len`, skipping redundant writes. Otherwise returns `(true, new_hash)`.
pub fn should_save_blob(prev_hash: u64, prev_len: usize, bytes: &[u8]) -> (bool, u64) {
    if bytes.is_empty() {
        return (false, prev_hash);
    }
    let h = blob_hash(bytes);
    if prev_hash != 0 && h == prev_hash && prev_len == bytes.len() {
        (false, prev_hash)
    } else {
        (true, h)
    }
}

/// Marks a post-prewarm pipeline cache save as due.
pub fn mark_post_prewarm_save_due() {
    POST_PREWARM_SAVE_DUE.store(true, Ordering::Release);
}

/// Consumes and returns the post-prewarm save trigger flag.
pub fn take_post_prewarm_save_due() -> bool {
    POST_PREWARM_SAVE_DUE.swap(false, Ordering::AcqRel)
}

/// Bounds the startup prewarm cap on tight-RAM devices (`< 6 GiB`) unless explicitly overridden.
pub fn prewarm_cap_for_ram(configured: u32, explicit: bool, total_ram_mb: u64) -> u32 {
    if !explicit && total_ram_mb > 0 && total_ram_mb < PN_PSO_PREWARM_TIGHT_RAM_MB {
        configured.min(PN_PSO_PREWARM_CAP_LOW_MEM)
    } else {
        configured
    }
}

/// Disables background pipeline prefetch (`0`) on tight-RAM devices (`< 6 GiB`) unless overridden.
pub fn prewarm_prefetch_mode_for_ram(configured: i32, explicit: bool, total_ram_mb: u64) -> i32 {
    if !explicit && total_ram_mb > 0 && total_ram_mb < PN_PSO_PREWARM_TIGHT_RAM_MB {
        0
    } else {
        configured
    }
}

/// Returns `true` when startup prewarm should stop because `MemAvailable` dropped below either
/// `min_avail_mb` or 25% of `total_ram_mb`. Unknown readings (`avail_mb == 0`) never trigger a stop.
pub fn prewarm_should_stop(avail_mb: u64, total_ram_mb: u64, min_avail_mb: u64) -> bool {
    if avail_mb == 0 {
        return false;
    }
    if min_avail_mb > 0 && avail_mb < min_avail_mb {
        return true;
    }
    total_ram_mb > 0
        && avail_mb.saturating_mul(100) < total_ram_mb.saturating_mul(PN_PSO_PREWARM_MIN_AVAIL_PCT)
}

/// Computes the sleep interval (microseconds) before a compute-lane worker acquires a build slot.
///
/// Proceeds immediately (`0`) when the threshold or reading is unset (`mem_mb == 0` or
/// `avail_mb == 0`) or available memory meets `mem_mb`. When below `mem_mb`, waits `100_000` us
/// while another worker is active (`active_workers > 0`). With no active worker, waits until
/// `waited_ms` reaches `500` ms at `avail_mb >= 256` MiB or `2000` ms below `256` MiB, then
/// proceeds so one worker can make forward progress instead of starving indefinitely.
pub fn cs_lane_wait_us(mem_mb: u32, avail_mb: u64, active_workers: u32, waited_ms: u64) -> u32 {
    if mem_mb == 0 || avail_mb == 0 || avail_mb >= u64::from(mem_mb) {
        return 0;
    }
    if active_workers > 0 {
        return 100_000;
    }
    let cap_ms = if avail_mb >= 256 { 500 } else { 2000 };
    if waited_ms < cap_ms { 100_000 } else { 0 }
}

/// C ABI of [`blob_hash`]: returns `0` when `data` is null or `len == 0`.
///
/// # Safety
/// `data` must be null or point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_cache_blob_hash(data: *const u8, len: usize) -> u64 {
    if data.is_null() || len == 0 {
        return 0;
    }
    // SAFETY: non-null with `len` readable bytes per contract.
    let bytes = unsafe { core::slice::from_raw_parts(data, len) };
    std::panic::catch_unwind(|| blob_hash(bytes)).unwrap_or(0)
}

/// C ABI of [`should_save_blob`]: returns `true` when the blob should be written and stores its
/// hash in `*out_hash` (when non-null). Requires both `prev_hash == hash` and `prev_len == len`
/// to skip a write.
///
/// # Safety
/// `data` must be null or point to `len` readable bytes; `out_hash` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_cache_should_save(
    prev_hash: u64,
    prev_len: usize,
    data: *const u8,
    len: usize,
    out_hash: *mut u64,
) -> bool {
    if data.is_null() || len == 0 {
        if !out_hash.is_null() {
            // SAFETY: non-null and writable per contract.
            unsafe { *out_hash = prev_hash };
        }
        return false;
    }
    // SAFETY: non-null with `len` readable bytes per contract.
    let bytes = unsafe { core::slice::from_raw_parts(data, len) };
    let (save, h) = std::panic::catch_unwind(|| should_save_blob(prev_hash, prev_len, bytes))
        .unwrap_or((true, 0));
    if !out_hash.is_null() {
        // SAFETY: non-null and writable per contract.
        unsafe { *out_hash = h };
    }
    save
}

/// C ABI of [`mark_post_prewarm_save_due`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_cache_mark_post_prewarm_save() {
    mark_post_prewarm_save_due();
}

/// C ABI of [`take_post_prewarm_save_due`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_cache_take_post_prewarm_save() -> bool {
    take_post_prewarm_save_due()
}

/// C ABI of [`prewarm_cap_for_ram`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_prewarm_cap_for_ram(
    configured: u32,
    explicit: bool,
    total_ram_mb: u64,
) -> u32 {
    prewarm_cap_for_ram(configured, explicit, total_ram_mb)
}

/// C ABI of [`prewarm_prefetch_mode_for_ram`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_prewarm_prefetch_mode_for_ram(
    configured: i32,
    explicit: bool,
    total_ram_mb: u64,
) -> i32 {
    prewarm_prefetch_mode_for_ram(configured, explicit, total_ram_mb)
}

/// C ABI of [`prewarm_should_stop`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_prewarm_should_stop(
    avail_mb: u64,
    total_ram_mb: u64,
    min_avail_mb: u64,
) -> bool {
    prewarm_should_stop(avail_mb, total_ram_mb, min_avail_mb)
}

/// C ABI of [`cs_lane_wait_us`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_cs_lane_wait_us(
    mem_mb: u32,
    avail_mb: u64,
    active_workers: u32,
    waited_ms: u64,
) -> u32 {
    cs_lane_wait_us(mem_mb, avail_mb, active_workers, waited_ms)
}

/// Each worker range starts with the pipelines used in previous runs.
#[repr(C)]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct PnPrewarmOrder {
    pub count: u32,
    pub mesh: u32,
    pub hot_mesh: u32,
    pub hot_other: u32,
}

/// Order offsets within the mesh and non-mesh ranges, preserving first use
/// within each group. Only the capped prefix is read by prewarm workers.
/// # Safety
/// For nonzero n, offsets and hot are disjoint arrays of n initialized
/// elements. offsets is writable. A null hot means no history is available.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_prewarm_order(
    offsets: *mut usize,
    hot: *const u8,
    n: u32,
    mesh: u32,
    limit: u32,
    only: bool,
) -> PnPrewarmOrder {
    let count = n.min(limit);
    let mesh = mesh.min(n);
    let mut ordered = Vec::new();
    if count == 0 || hot.is_null() || ordered.try_reserve_exact(count as usize).is_err() {
        // Never start cold pipelines on a driver that only allows learned ones.
        return if only {
            PnPrewarmOrder::default()
        } else {
            PnPrewarmOrder {
                count,
                mesh: mesh.min(count),
                ..Default::default()
            }
        };
    }
    // SAFETY: both arrays have n elements, with n > 0, and do not overlap.
    let offsets = unsafe { std::slice::from_raw_parts_mut(offsets, n as usize) };
    let hot = unsafe { std::slice::from_raw_parts(hot, n as usize) };
    let mut append = |range: std::ops::Range<usize>, want_hot: bool| {
        for i in range {
            if ordered.len() == count as usize {
                break;
            }
            if (hot[i] != 0) == want_hot {
                ordered.push(offsets[i]);
            }
        }
        ordered.len() as u32
    };
    let split = mesh as usize;
    let hot_mesh = append(0..split, true);
    let mesh = if only {
        hot_mesh
    } else {
        append(0..split, false)
    };
    let hot_end = append(split..n as usize, true);
    if !only {
        append(split..n as usize, false);
    }
    offsets[..ordered.len()].copy_from_slice(&ordered);
    PnPrewarmOrder {
        count: ordered.len() as u32,
        mesh,
        hot_mesh,
        hot_other: hot_end - mesh,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prewarm_preserves_first_use_and_counts_only_retained_hot_records() {
        // Reference order is a stable sort by worker range and priority, then the cap.
        for n in 0..=8usize {
            for mask in 0..1usize << n {
                let hot: Vec<u8> = (0..n).map(|i| ((mask >> i) & 1) as u8).collect();
                for mesh in 0..=n + 1 {
                    for only in [false, true] {
                        let mut expected: Vec<_> =
                            (0..n).filter(|&i| !only || hot[i] != 0).collect();
                        expected.sort_by_key(|&i| (i >= mesh, hot[i] == 0));
                        for limit in 0..=n + 1 {
                            let mut offsets: Vec<_> = (0..n).map(|i| 17 * i + 5).collect();
                            // SAFETY: distinct arrays, both initialized for n elements.
                            let plan = unsafe {
                                pn_pso_prewarm_order(
                                    offsets.as_mut_ptr(),
                                    hot.as_ptr(),
                                    n as u32,
                                    mesh as u32,
                                    limit as u32,
                                    only,
                                )
                            };
                            let kept = &expected[..limit.min(expected.len())];
                            assert_eq!(plan.count as usize, kept.len());
                            assert_eq!(
                                plan.mesh as usize,
                                kept.iter().filter(|&&i| i < mesh).count()
                            );
                            for (j, &i) in kept.iter().enumerate() {
                                assert_eq!(offsets[j], 17 * i + 5);
                                let j = j as u32;
                                let marked = if j < plan.mesh {
                                    j < plan.hot_mesh
                                } else {
                                    j - plan.mesh < plan.hot_other
                                };
                                assert_eq!(marked, hot[i] != 0);
                            }
                            assert!(
                                plan.hot_mesh <= plan.mesh
                                    && plan.hot_other <= plan.count - plan.mesh
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn prewarm_without_history_respects_driver_and_cap() {
        let mut offsets = [4, 9, 12];
        for only in [true, false] {
            // SAFETY: offsets has three entries and null is the no-history sentinel.
            let plan = unsafe {
                pn_pso_prewarm_order(offsets.as_mut_ptr(), std::ptr::null(), 3, 2, 1, only)
            };
            let n = u32::from(!only);
            assert_eq!(
                plan,
                PnPrewarmOrder {
                    count: n,
                    mesh: n,
                    ..Default::default()
                }
            );
            assert_eq!(offsets, [4, 9, 12]);
        }
    }

    #[test]
    fn fnv1a_known_vectors_and_non_zero() {
        assert_eq!(blob_hash(b""), FNV1A_64_OFFSET);
        assert_eq!(blob_hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(blob_hash(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn empty_blob_never_saved() {
        assert_eq!(should_save_blob(0, 0, &[]), (false, 0));
        assert_eq!(should_save_blob(0x1234, 16, &[]), (false, 0x1234));
    }

    #[test]
    fn identical_bytes_skipped_and_single_bit_flip_saves() {
        let mut blob = vec![0x10u8, 0x20, 0x30, 0x40, 0x55, 0xaa];
        let (save1, h1) = should_save_blob(0, 0, &blob);
        assert!(save1);
        assert_ne!(h1, 0);

        let (save2, h2) = should_save_blob(h1, blob.len(), &blob);
        assert!(!save2);
        assert_eq!(h2, h1);

        blob[3] ^= 0x01;
        let (save3, h3) = should_save_blob(h1, blob.len(), &blob);
        assert!(save3);
        assert_ne!(h3, h1);
    }

    #[test]
    fn same_hash_different_length_still_saves() {
        let blob = b"pipeline-cache-len-check";
        let h = blob_hash(blob);
        let (save_diff_len, h_out) = should_save_blob(h, blob.len() + 1, blob);
        assert!(save_diff_len);
        assert_eq!(h_out, h);

        let (save_same_len, h_same) = should_save_blob(h, blob.len(), blob);
        assert!(!save_same_len);
        assert_eq!(h_same, h);
    }

    #[test]
    fn post_prewarm_save_flag_is_one_shot() {
        let _ = take_post_prewarm_save_due();
        assert!(!take_post_prewarm_save_due());
        mark_post_prewarm_save_due();
        assert!(take_post_prewarm_save_due());
        assert!(!take_post_prewarm_save_due());
    }

    #[test]
    fn prewarm_bounds_match_ram_tiers() {
        assert_eq!(pn_pso_prewarm_cap_for_ram(8192, false, 4096), 4096);
        assert_eq!(pn_pso_prewarm_cap_for_ram(8192, false, 6143), 4096);
        assert_eq!(pn_pso_prewarm_cap_for_ram(8192, false, 6144), 8192);
        assert_eq!(pn_pso_prewarm_cap_for_ram(8192, false, 8192), 8192);
        assert_eq!(pn_pso_prewarm_cap_for_ram(8192, false, 12288), 8192);
        assert_eq!(pn_pso_prewarm_cap_for_ram(8192, true, 4096), 8192);

        assert_eq!(pn_pso_prewarm_prefetch_mode_for_ram(1, false, 4096), 0);
        assert_eq!(pn_pso_prewarm_prefetch_mode_for_ram(1, false, 8192), 1);
        assert_eq!(pn_pso_prewarm_prefetch_mode_for_ram(1, false, 12288), 1);
        assert_eq!(pn_pso_prewarm_prefetch_mode_for_ram(1, true, 4096), 1);

        assert!(!pn_pso_prewarm_should_stop(0, 8192, 2048));
        assert!(pn_pso_prewarm_should_stop(1499, 6000, 0));
        assert!(!pn_pso_prewarm_should_stop(1500, 6000, 0));
        assert!(pn_pso_prewarm_should_stop(1999, 8000, 0));
        assert!(!pn_pso_prewarm_should_stop(2000, 8000, 0));
        assert!(pn_pso_prewarm_should_stop(1023, 12288, 1024));
        assert!(!pn_pso_prewarm_should_stop(3072, 12288, 1024));
    }

    #[test]
    fn cs_lane_wait_prevents_idle_starvation_while_gating_concurrency() {
        assert_eq!(pn_pso_cs_lane_wait_us(0, 128, 2, 0), 0);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 0, 2, 0), 0);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 1024, 1, 0), 0);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 1536, 3, 0), 0);

        // Active worker below threshold always backs off regardless of wait time.
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 816, 1, 0), 100_000);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 816, 2, 10_000), 100_000);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 200, 1, 10_000), 100_000);

        // Idle lane at >= 256 MiB releases one worker after 500 ms.
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 816, 0, 0), 100_000);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 816, 0, 499), 100_000);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 816, 0, 500), 0);

        // Idle lane below 256 MiB waits up to 2000 ms before releasing one worker.
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 200, 0, 0), 100_000);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 200, 0, 1999), 100_000);
        assert_eq!(pn_pso_cs_lane_wait_us(1024, 200, 0, 2000), 0);
    }

    #[test]
    fn c_abi_dedup_and_null_safety() {
        let mut h = 99u64;
        assert_eq!(unsafe { pn_pso_cache_blob_hash(core::ptr::null(), 16) }, 0);
        assert!(!unsafe { pn_pso_cache_should_save(7, 8, core::ptr::null(), 0, &mut h) });
        assert_eq!(h, 7);

        let data = b"pipeline-cache-blob-v1";
        assert!(unsafe { pn_pso_cache_should_save(0, 0, data.as_ptr(), data.len(), &mut h) });
        assert_ne!(h, 0);
        let first_h = h;
        assert!(!unsafe {
            pn_pso_cache_should_save(first_h, data.len(), data.as_ptr(), data.len(), &mut h)
        });
        assert_eq!(h, first_h);
        // Same hash but mismatched length must still trigger a save.
        assert!(unsafe {
            pn_pso_cache_should_save(first_h, data.len() - 1, data.as_ptr(), data.len(), &mut h)
        });
        assert_eq!(h, first_h);

        let mut flipped = *data;
        flipped[data.len() - 1] ^= 0x80;
        assert!(unsafe {
            pn_pso_cache_should_save(
                first_h,
                flipped.len(),
                flipped.as_ptr(),
                flipped.len(),
                &mut h,
            )
        });
        assert_ne!(h, first_h);
    }
}
