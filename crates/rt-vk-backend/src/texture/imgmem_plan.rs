// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Image memory allocation policy: fullest-fit block selection, CPU/GPU block split, small-spare reuse (4–128 MiB),
//! and fragmented block drain/compaction planning.
//!
//! The Vulkan allocations and bindings are in [`allocator`].

/// cbindgen:ignore
mod allocator;

/// Limits and optional dedicated-allocation query from the replay's device.
///
/// # Safety
/// `requirements` is null or the device's vkGetImageMemoryRequirements2, valid for its lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_imgmem_device(max_alloc: u64, requirements: super::PnVkbFn) {
    // SAFETY: the replay installs the device once before using image memory.
    unsafe { allocator::configure(max_alloc, requirements) }
}

use std::ffi::c_void;

/// Image memory block content classification (CPU-uploaded textures vs GPU-written render targets).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImgBlockKind {
    /// Empty block: accepts either CPU-uploaded or GPU-written images.
    #[default]
    Any = 0,
    /// Storage-uploaded textures (tend to free together on area transitions).
    Cpu = 1,
    /// GPU-written / render-target images (may stay live indefinitely).
    Gpu = 2,
}

impl ImgBlockKind {
    pub fn from_raw(v: u8) -> Self {
        match v {
            1 => Self::Cpu,
            2 => Self::Gpu,
            _ => Self::Any,
        }
    }

    /// Whether a block currently tagged `self` accepts an image tagged `req` under `split`.
    pub fn accepts(self, req: Self, split: bool) -> bool {
        if !split || self == Self::Any || req == Self::Any {
            return true;
        }
        self == req
    }

    /// Resulting block tag after placing an image tagged `req`.
    pub fn after_place(self, req: Self) -> Self {
        if self == Self::Any { req } else { self }
    }
}

/// Snapshot of a candidate shared image memory block for placement or drain planning.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnImgBlockCand {
    pub handle: *mut c_void,
    pub mem_type: u32,
    pub total_units: u32,
    pub used_units: u32,
    pub runs: u32,
    pub kind: u8,
    pub draining: u8,
    pub _pad: u16,
    pub failed_gen: u64,
}

impl PnImgBlockCand {
    pub fn free_units(self) -> u32 {
        self.total_units.saturating_sub(self.used_units)
    }

    pub fn is_empty(self) -> bool {
        self.runs == 0 && self.used_units == 0
    }
}

/// Selects the block index for a new image allocation.
///
/// - When `fullest_fit` is true, picks the non-empty eligible block with the **fewest free units** (most full) that
///   has at least `need_units` free, falling back to an empty block if no non-empty block fits.
/// - When `fullest_fit` is false, picks the first eligible block with at least `need_units` free (legacy first-fit).
pub fn pick_block_index(
    blocks: &[PnImgBlockCand],
    need_units: u32,
    req_kind: ImgBlockKind,
    split: bool,
    fullest_fit: bool,
) -> Option<usize> {
    let mut best_nonempty: Option<(usize, u32)> = None;
    let mut first_empty: Option<usize> = None;

    for (i, b) in blocks.iter().enumerate() {
        if b.draining != 0 {
            continue;
        }
        let bkind = ImgBlockKind::from_raw(b.kind);
        if !bkind.accepts(req_kind, split) {
            continue;
        }
        let free = b.free_units();
        if free < need_units {
            continue;
        }
        if !fullest_fit {
            return Some(i);
        }
        if b.is_empty() {
            if first_empty.is_none() {
                first_empty = Some(i);
            }
        } else if best_nonempty.is_none_or(|(_, best_free)| free < best_free) {
            best_nonempty = Some((i, free));
        }
    }
    best_nonempty.map(|(i, _)| i).or(first_empty)
}

/// Ranks fragmented source blocks eligible to drain into fuller destination blocks of the same `(mem_type, kind)`.
///
/// Returns indices sorted by ascending `used_units` (fewest bytes to move first), then descending `free_units`.
pub fn drain_candidates(
    blocks: &[PnImgBlockCand],
    mem_type: u32,
    layout_gen: u64,
    min_free_units: u32,
    max_move_units: u32,
) -> Vec<usize> {
    let mut out: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            b.mem_type == mem_type
                && b.draining == 0
                && b.runs > 0
                && b.used_units > 0
                && b.used_units <= max_move_units
                && b.free_units() >= min_free_units
                && b.failed_gen != layout_gen
        })
        .map(|(i, _)| i)
        .collect();
    out.sort_by_key(|&i| {
        (
            blocks[i].used_units,
            std::cmp::Reverse(blocks[i].free_units()),
        )
    });
    out
}

/// Whether `dst` is eligible to receive images drained from `src` (never drain into an emptier block or itself).
pub fn can_drain_into(src: PnImgBlockCand, dst: PnImgBlockCand, split: bool) -> bool {
    if src.handle == dst.handle || src.mem_type != dst.mem_type || dst.draining != 0 {
        return false;
    }
    if dst.is_empty() {
        return false;
    }
    if !ImgBlockKind::from_raw(dst.kind).accepts(ImgBlockKind::from_raw(src.kind), split) {
        return false;
    }
    // Only move into a block at least as full as the source so draining converges toward freeing blocks.
    dst.used_units >= src.used_units
}

/// Computes the block size in bytes from `DM_VK_IMGMEM_BLOCK_MB` (clamped to power-of-two 8..=64 MiB).
pub fn resolve_block_bytes(requested_mb: i32, low_ram: bool) -> u64 {
    resolve_block_bytes_for_ram(requested_mb, low_ram, 0)
}

/// Same as [`resolve_block_bytes`], defaulting `<= 12 GB` class devices (`1..=13_312` MiB) to 16 MiB blocks
/// so `vka_imem_trim()` can reclaim emptied blocks instead of stranding memory across 64 MiB blocks.
pub fn resolve_block_bytes_for_ram(requested_mb: i32, low_ram: bool, total_ram_mb: u32) -> u64 {
    let def_mb = if low_ram {
        8
    } else if (1..=13_312).contains(&total_ram_mb) {
        16
    } else {
        64
    };
    let mb = if requested_mb > 0 {
        requested_mb
    } else {
        def_mb
    };
    let clamped = if (8..=64).contains(&mb) && (mb & (mb - 1)) == 0 {
        mb
    } else {
        64
    };
    (clamped as u64) << 20
}

/// Minimum dedicated allocation size eligible for the spare pool (4 MiB).
pub(crate) const SPARE_MIN_BYTES: u64 = 4 << 20;
/// Maximum single dedicated allocation eligible for the spare pool (128 MiB).
pub(crate) const SPARE_MAX_BYTES: u64 = 128 << 20;
/// Maximum total bytes parked in the spare pool (128 MiB).
pub(crate) const SPARE_BUDGET_BYTES: u64 = 128 << 20;
/// Maximum number of parked spare allocations.
pub(crate) const SPARE_MAX_ENTRIES: usize = 8;

/// One parked dedicated `VkDeviceMemory` allocation awaiting reuse after its fence completed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpareEntry {
    pub handle: u64,
    pub mem_type: u32,
    pub cap: u64,
}

/// Bounded spare-allocation pool for dedicated images between 4 MiB and 128 MiB.
#[derive(Default)]
pub struct SparePool {
    entries: Vec<SpareEntry>,
    bytes: u64,
    budget: u64,
    max_entries: usize,
    pub hits: u64,
    pub puts: u64,
}

impl SparePool {
    pub fn new() -> Self {
        Self {
            entries: Vec::with_capacity(SPARE_MAX_ENTRIES),
            bytes: 0,
            budget: SPARE_BUDGET_BYTES,
            max_entries: SPARE_MAX_ENTRIES,
            hits: 0,
            puts: 0,
        }
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Tries to park a freed dedicated allocation (4..=128 MiB). Returns `true` if parked, `false` if caller must free.
    pub fn put(&mut self, handle: u64, mem_type: u32, cap: u64) -> bool {
        if handle == 0 || !(SPARE_MIN_BYTES..=SPARE_MAX_BYTES).contains(&cap) {
            return false;
        }
        if self.entries.len() >= self.max_entries || self.bytes.saturating_add(cap) > self.budget {
            return false;
        }
        self.entries.push(SpareEntry {
            handle,
            mem_type,
            cap,
        });
        self.bytes += cap;
        self.puts += 1;
        true
    }

    /// Takes the tightest-fitting spare for `(mem_type, need_size)` where `need_size <= cap <= need_size * 2`.
    pub fn take(&mut self, mem_type: u32, need_size: u64) -> Option<SpareEntry> {
        if !(SPARE_MIN_BYTES..=SPARE_MAX_BYTES).contains(&need_size) {
            return None;
        }
        let max_cap = need_size.saturating_mul(2);
        let best = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.mem_type == mem_type && e.cap >= need_size && e.cap <= max_cap)
            .min_by_key(|(_, e)| e.cap)
            .map(|(i, _)| i)?;
        let entry = self.entries.swap_remove(best);
        self.bytes = self.bytes.saturating_sub(entry.cap);
        self.hits += 1;
        Some(entry)
    }

    /// Removes and returns all parked spares (used on memory pressure / `vka_imem_trim`).
    pub fn drain_all(&mut self) -> Vec<SpareEntry> {
        self.bytes = 0;
        std::mem::take(&mut self.entries)
    }
}

// ---------- C ABI for image allocation policy ----------

/// Picks the best shared block index from `blocks[0..count]` for an image needing `need_units`.
/// Returns the index, or `-1` if no block fits.
///
/// # Safety
/// `blocks` must be null (when `count == 0`) or readable for `count` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_pick_block(
    blocks: *const PnImgBlockCand,
    count: usize,
    need_units: u32,
    req_kind: u8,
    split: bool,
    fullest_fit: bool,
) -> i32 {
    if blocks.is_null() || count == 0 {
        return -1;
    }
    // SAFETY: caller guarantees `count` valid elements.
    let slice = unsafe { std::slice::from_raw_parts(blocks, count) };
    pick_block_index(
        slice,
        need_units,
        ImgBlockKind::from_raw(req_kind),
        split,
        fullest_fit,
    )
    .map_or(-1, |i| i as i32)
}

/// Computes the block size in bytes from `requested_mb` (0 = default based on `low_ram` and RAM class).
#[unsafe(no_mangle)]
pub extern "C" fn pn_imgmem_block_bytes(requested_mb: i32, low_ram: bool) -> u64 {
    let requested_mb = if requested_mb == 0 {
        rt_config::env_store::imgmem_block_mb()
    } else {
        requested_mb
    };
    let total_ram_mb = if requested_mb <= 0 && !low_ram {
        rt_memory::stats::pn_mem_total_mb_cached().min(u64::from(u32::MAX)) as u32
    } else {
        0
    };
    resolve_block_bytes_for_ram(requested_mb, low_ram, total_ram_mb)
}

static GLOBAL_SPARES: std::sync::LazyLock<std::sync::Mutex<SparePool>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(SparePool::new()));

/// Attempts to park a freed dedicated allocation (4..=128 MiB) in the global spare pool.
/// Refuses to park while memory pressure trim advice is active (`trim >= 1`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_imgmem_spare_park(handle: u64, mem_type: u32, cap: u64) -> bool {
    if rt_gpu_hal::pn_hal_live_cache_trim() >= 1 {
        return false;
    }
    GLOBAL_SPARES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .put(handle, mem_type, cap)
}

/// Acquires the tightest-fitting spare allocation from the global spare pool (returns `0` if none fits).
///
/// # Safety
/// `out_cap` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_spare_acquire(
    mem_type: u32,
    need_size: u64,
    out_cap: *mut u64,
) -> u64 {
    let mut pool = GLOBAL_SPARES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = pool.take(mem_type, need_size) else {
        return 0;
    };
    if let Some(oc) = unsafe { out_cap.as_mut() } {
        *oc = entry.cap;
    }
    entry.handle
}

/// Pops one parked spare handle from the global spare pool for freeing during trim (`0` when empty).
#[unsafe(no_mangle)]
pub extern "C" fn pn_imgmem_spare_drain_one() -> u64 {
    let mut pool = GLOBAL_SPARES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = pool.entries.pop() else {
        return 0;
    };
    pool.bytes = pool.bytes.saturating_sub(entry.cap);
    entry.handle
}

/// Counters used to format the `image memory:` stats line in Rust.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnImgMemStats {
    pub block_size: u64,
    pub blocks: u64,
    pub freed: u64,
    pub req_bytes: u64,
    pub runs: u64,
    pub run_bytes: u64,
    pub ded: u64,
    pub ded_bytes: u64,
    pub fail: u64,
    pub spare_hit: u64,
    pub z_images: u64,
    pub z_allocs: u64,
    pub z_bytes: u64,
    pub z_saved: u64,
    pub z_made: u64,
    pub z_owned: u64,
    pub fam_n: u64,
    pub fam_bytes: u64,
    pub fam_images: u64,
    pub fam_saved: u64,
    pub fam_zeroed: u64,
    pub fam_own: u64,
}

/// Formats the `image memory:` stats line into `out[0..cap]`.
///
/// # Safety
/// `stats` must be readable and `out` writable for `cap` bytes (or null when `cap == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_stats_fmt(
    stats: *const PnImgMemStats,
    out: *mut std::ffi::c_char,
    cap: usize,
) {
    if stats.is_null() || out.is_null() || cap == 0 {
        return;
    }
    // SAFETY: caller guarantees readability.
    let s = unsafe { &*stats };
    const MIB: f64 = 1_048_576.0;
    let total_blk = s.blocks as f64 * s.block_size as f64;
    let mut text = format!(
        "image memory: {} blocks ({:.0} MiB, {} freed), used {:.1} MiB by {} images (wasted {:.2} MiB rounding to units, {:.1} MiB free in blocks), {} dedicated ({:.0} MiB)",
        s.blocks,
        total_blk / MIB,
        s.freed,
        s.req_bytes as f64 / MIB,
        s.runs,
        s.run_bytes.saturating_sub(s.req_bytes) as f64 / MIB,
        (total_blk - s.run_bytes as f64) / MIB,
        s.ded,
        s.ded_bytes as f64 / MIB,
    );
    if s.spare_hit != 0 {
        text.push_str(&format!("; spare hits: {}", s.spare_hit));
    }
    if s.fail != 0 {
        text.push_str(&format!(
            "; {} block allocations failed (those images dedicated)",
            s.fail
        ));
    }
    if s.z_made != 0 {
        text.push_str(&format!(
            "; zero-shared: {} images in {} allocations ({:.0} MiB, {:.0} MiB saved), {} made their own",
            s.z_images,
            s.z_allocs,
            s.z_bytes as f64 / MIB,
            s.z_saved as f64 / MIB,
            s.z_owned
        ));
    }
    if s.fam_n != 0 || s.fam_images != 0 {
        text.push_str(&format!(
            "; image families: {} allocations ({:.0} MiB), {} images bound to one they did not make ({:.0} MiB they would have taken), {} allocations zeroed whole, {} images cleared over their own extent",
            s.fam_n,
            s.fam_bytes as f64 / MIB,
            s.fam_images,
            s.fam_saved as f64 / MIB,
            s.fam_zeroed,
            s.fam_own
        ));
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap - 1);
    // SAFETY: `out` has `cap` writable bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), n);
        *out.add(n) = 0;
    }
}

/// Creates a new spare-allocation pool for dedicated 4–128 MiB image allocations.
#[unsafe(no_mangle)]
pub extern "C" fn pn_imgmem_spare_new() -> *mut SparePool {
    Box::into_raw(Box::new(SparePool::new()))
}

/// Frees a spare-allocation pool created by [`pn_imgmem_spare_new`].
///
/// # Safety
/// `pool` must be null or uniquely owned from [`pn_imgmem_spare_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_spare_free(pool: *mut SparePool) {
    if !pool.is_null() {
        // SAFETY: unique ownership transferred back.
        unsafe { drop(Box::from_raw(pool)) };
    }
}

/// Attempts to park a freed dedicated allocation (4..=128 MiB) in `pool`.
///
/// # Safety
/// `pool` must be null or a valid exclusive pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_spare_put(
    pool: *mut SparePool,
    handle: u64,
    mem_type: u32,
    cap: u64,
) -> bool {
    // SAFETY: caller guarantees exclusivity.
    unsafe { pool.as_mut() }.is_some_and(|p| p.put(handle, mem_type, cap))
}

/// Pops the tightest-fitting spare allocation from `pool` (4..=128 MiB, `size <= cap <= 2*size`).
/// Returns `0` when none fits.
///
/// # Safety
/// `pool` must be null or valid; `out_cap` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_spare_take(
    pool: *mut SparePool,
    mem_type: u32,
    need_size: u64,
    out_cap: *mut u64,
) -> u64 {
    // SAFETY: caller guarantees exclusivity.
    let Some(p) = (unsafe { pool.as_mut() }) else {
        return 0;
    };
    let Some(entry) = p.take(mem_type, need_size) else {
        return 0;
    };
    if let Some(oc) = unsafe { out_cap.as_mut() } {
        *oc = entry.cap;
    }
    entry.handle
}

/// Pops one parked spare handle from `pool` for freeing during trim; returns `0` when empty.
///
/// # Safety
/// `pool` must be null or valid; `out_cap` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_spare_pop(pool: *mut SparePool, out_cap: *mut u64) -> u64 {
    // SAFETY: caller guarantees exclusivity.
    let Some(p) = (unsafe { pool.as_mut() }) else {
        return 0;
    };
    let Some(entry) = p.entries.pop() else {
        return 0;
    };
    p.bytes = p.bytes.saturating_sub(entry.cap);
    if let Some(oc) = unsafe { out_cap.as_mut() } {
        *oc = entry.cap;
    }
    entry.handle
}

/// Returns total bytes parked in `pool`.
///
/// # Safety
/// `pool` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_imgmem_spare_bytes(pool: *const SparePool) -> u64 {
    // SAFETY: caller guarantees validity.
    unsafe { pool.as_ref() }.map_or(0, SparePool::bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blk(id: usize, total: u32, used: u32, kind: ImgBlockKind) -> PnImgBlockCand {
        PnImgBlockCand {
            handle: id as *mut c_void,
            mem_type: 1,
            total_units: total,
            used_units: used,
            runs: u32::from(used > 0),
            kind: kind as u8,
            draining: 0,
            _pad: 0,
            failed_gen: 0,
        }
    }

    #[test]
    fn fullest_fit_prefers_most_full_matching_block_then_empty() {
        let blocks = [
            blk(1, 100, 0, ImgBlockKind::Any),  // empty (100 free)
            blk(2, 100, 50, ImgBlockKind::Cpu), // 50 free
            blk(3, 100, 85, ImgBlockKind::Cpu), // 15 free (fullest that fits 10)
            blk(4, 100, 95, ImgBlockKind::Cpu), // 5 free (too small for 10)
            blk(5, 100, 88, ImgBlockKind::Gpu), // 12 free (wrong kind under split)
        ];

        // With split + fullest fit: picks block 3 (15 free, Cpu) over block 5 (Gpu) and block 2 (50 free).
        assert_eq!(
            pick_block_index(&blocks, 10, ImgBlockKind::Cpu, true, true),
            Some(2)
        );
        // Without split: picks block 5 (12 free, fullest overall).
        assert_eq!(
            pick_block_index(&blocks, 10, ImgBlockKind::Cpu, false, true),
            Some(4)
        );
        // Larger image that only fits empty block falls back to block 1.
        assert_eq!(
            pick_block_index(&blocks, 60, ImgBlockKind::Cpu, true, true),
            Some(0)
        );
        // First-fit picks block 1 (index 0) immediately.
        assert_eq!(
            pick_block_index(&blocks, 10, ImgBlockKind::Cpu, true, false),
            Some(0)
        );
    }

    #[test]
    fn drain_candidates_and_targets_enforce_monotonic_compaction() {
        let mut blocks = [
            blk(1, 100, 90, ImgBlockKind::Cpu), // full dst
            blk(2, 100, 12, ImgBlockKind::Cpu), // sparse src
            blk(3, 100, 25, ImgBlockKind::Cpu), // medium src
            blk(4, 100, 10, ImgBlockKind::Gpu), // wrong kind dst
            blk(5, 100, 0, ImgBlockKind::Any),  // empty (never dst)
        ];
        blocks[2].failed_gen = 7;

        // At gen 7, block index 2 is skipped; block index 1 (12 used) comes before block index 3 (10 used, Gpu).
        let cands = drain_candidates(&blocks, 1, 7, 50, 40);
        assert_eq!(cands, vec![3, 1]);
        assert!(can_drain_into(blocks[1], blocks[0], true));
        assert!(!can_drain_into(blocks[1], blocks[1], true));
        assert!(!can_drain_into(blocks[1], blocks[4], true));
        assert!(!can_drain_into(blocks[1], blocks[3], true));
        assert!(can_drain_into(blocks[1], blocks[0], false));
        // Cannot drain a fuller block into a sparser block.
        assert!(!can_drain_into(blocks[0], blocks[1], true));
    }

    #[test]
    fn spare_pool_reuses_tightest_fit_within_bounds_and_drains() {
        let mut p = SparePool::new();
        // Outside 4..=128 MiB rejected.
        assert!(!p.put(1, 0, 2 << 20));
        assert!(!p.put(2, 0, 200 << 20));

        assert!(p.put(10, 1, 16 << 20));
        assert!(p.put(11, 1, 8 << 20));
        assert!(p.put(12, 2, 10 << 20)); // wrong memory type
        assert_eq!(p.bytes(), 34 << 20);

        // Request 9 MiB on type 1: skips 8 MiB (too small), skips 10 MiB (type 2), takes 16 MiB (<= 18 MiB).
        assert_eq!(p.take(1, 9 << 20).map(|e| e.handle), Some(10));
        // Request 4 MiB on type 1: takes 8 MiB (<= 8 MiB).
        assert_eq!(p.take(1, 4 << 20).map(|e| e.handle), Some(11));
        assert_eq!(p.hits, 2);

        // Drain clears remaining entries.
        let drained = p.drain_all();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].handle, 12);
        assert!(p.is_empty());
        assert_eq!(p.bytes(), 0);
    }

    #[test]
    fn block_bytes_respects_low_ram_and_power_of_two() {
        assert_eq!(resolve_block_bytes(0, false), 64 << 20);
        assert_eq!(resolve_block_bytes(0, true), 8 << 20);
        assert_eq!(resolve_block_bytes(16, false), 16 << 20);
        assert_eq!(resolve_block_bytes(32, true), 32 << 20);
        assert_eq!(resolve_block_bytes(12, false), 64 << 20); // non-pow2 -> 64 MiB
        assert_eq!(resolve_block_bytes(4, false), 64 << 20); // below 8 -> 64 MiB
        assert_eq!(resolve_block_bytes_for_ram(0, false, 11_264), 16 << 20);
        assert_eq!(resolve_block_bytes_for_ram(0, false, 12_288), 16 << 20);
        assert_eq!(resolve_block_bytes_for_ram(0, false, 16_384), 64 << 20);
        assert_eq!(resolve_block_bytes_for_ram(0, true, 12_288), 8 << 20);
        assert_eq!(resolve_block_bytes_for_ram(32, false, 12_288), 32 << 20);
    }
}
