// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Region-write queue, alignment validator, coalescer, and prepare-time texel-overlap tracker
//! for `WriteTexels` (`rt-vk-backend` `texture/cpu_writes.rs`).
//!
//! Ownership & locking: [`PnTexRwQueue`] stores mutable state inside `UnsafeCell<RwInner>`.
//! The caller mutates it exclusively under its own lock (the texture cache's), so no
//! internal mutex is used and lock-order inversions cannot occur.

use crate::image::PnTexImg;
use crate::upload::is_decoded;
use core::cell::UnsafeCell;
use std::collections::{HashMap, HashSet};

/// Copies with `w * h <= RW_SMALL` texels are tracked per texel in a hash set so
/// large bursts of disjoint small writes (e.g. per-texel map redraws) run in O(1) per copy.
pub const RW_SMALL: u64 = 16;

/// Lower clamp for [`coalesce_limit`].
pub const RW_COALESCE_MIN: u32 = 64;

/// Upper clamp for [`coalesce_limit`].
pub const RW_COALESCE_MAX: u32 = 2048;

/// Inputs for validating and queuing a `WriteTexels` region write.
#[derive(Debug, Clone, Copy, Default)]
pub struct PnRwValidateIn {
    pub storage_size: u64,
    pub src_row: usize,
    pub src_img: usize,
    pub level: u32,
    pub layer0: u32,
    pub im_w: u32,
    pub im_h: u32,
    pub im_levels: u32,
    pub im_layers: u32,
    pub x: i32,
    pub y: i32,
    pub zoffset: i32,
    pub w: i32,
    pub h: i32,
    pub depth: i32,
    pub im_rw_pend: u32,
    pub fmt_kind: u8,
    pub bw: u8,
    pub bh: u8,
    pub bpb: u8,
    pub is_zshare: bool,
    pub is_video: bool,
    pub is_child: bool,
    pub has_base: bool,
    pub is_rsc: bool,
    pub astc_transcode: bool,
    pub is_bcn_decoded: bool,
    /// The image's content is the GPU's (`DM_VK_TEX_WRITE_OWNED`): the write goes in as its own region or not at all,
    /// never as a whole upload from a storage that does not hold what the GPU wrote.
    pub over_gpu: bool,
}

impl PnRwValidateIn {
    /// `WriteTexels` into the texture of `im`: the level and the first layer, the region's corner and size in texels, and the
    /// bytes from one row and one slice of its source to the next (0 = tightly packed).
    pub fn new(
        im: &PnTexImg,
        [level, layer0]: [u32; 2],
        [x, y, zoffset]: [i32; 3],
        [w, h, depth]: [i32; 3],
        [src_row, src_img]: [usize; 2],
    ) -> Self {
        PnRwValidateIn {
            storage_size: im.L.size,
            src_row,
            src_img,
            level,
            layer0,
            im_w: im.w,
            im_h: im.h,
            im_levels: im.levels,
            im_layers: im.layers,
            x,
            y,
            zoffset,
            w,
            h,
            depth,
            im_rw_pend: im.rw_pend,
            fmt_kind: im.f.kind,
            bw: im.f.bw,
            bh: im.f.bh,
            bpb: im.f.bpb,
            is_zshare: im.m.z != 0,
            is_video: im.is_video != 0,
            is_child: !im.par.is_null(),
            has_base: im.base != 0,
            is_rsc: im.rsc != 0,
            astc_transcode: im.astc_transcode != 0,
            is_bcn_decoded: is_decoded(&im.d, &im.f),
            over_gpu: false,
        }
    }
}

/// Result of [`PnTexRwQueue::push`].
///
/// When `fallback_whole` is true, the queue has already cancelled all pending entries
/// for `owner_key` and (when distinct) `im_key`, and reports the exact counts so the
/// caller can zero `rw_pend` and release the corresponding references.
///
/// A write into GPU content (`over_gpu`) never falls back: `dropped_for_im` then counts the waiting entries of `im_key`
/// it replaced, and `dropped` says that it was refused and is lost, with the queue as it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnRwPushResult {
    pub enqueued: u32,
    pub dropped_for_im: u32,
    pub dropped_for_owner: u32,
    pub fallback_whole: bool,
    pub coalesced: bool,
    pub zero_size: bool,
    pub dropped: bool,
}

/// One queued region write yielded by [`PnTexRwQueue::drain_next`].
///
/// `data_ptr` remains valid until [`PnTexRwQueue::drain_end`] is called.
#[derive(Debug, Clone, Copy)]
pub struct PnRwDrainItem {
    pub idx: usize,
    pub im_key: u64,
    pub data_ptr: *const u8,
    pub data_len: usize,
    pub level: u32,
    pub layer: u32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub w: u32,
    pub h: u32,
    pub overlaps_prev: bool,
    /// Queued into GPU content on purpose: copied although the image is the GPU's.
    pub over_gpu: bool,
}

impl Default for PnRwDrainItem {
    fn default() -> Self {
        Self {
            idx: 0,
            im_key: 0,
            data_ptr: core::ptr::null(),
            data_len: 0,
            level: 0,
            layer: 0,
            x: 0,
            y: 0,
            z: 0,
            w: 0,
            h: 0,
            overlaps_prev: false,
            over_gpu: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TexelKey {
    im_key: u64,
    level: u32,
    layer: u32,
    x: i32,
    y: i32,
}

#[derive(Debug)]
struct RwEntry {
    im_key: u64,
    level: u32,
    layer: u32,
    x: i32,
    y: i32,
    z: i32,
    w: u32,
    h: u32,
    data: Vec<u8>,
    copied: bool,
    over_gpu: bool,
}

#[derive(Debug)]
struct ValidatedLayout {
    nz: u32,
    by: usize,
    row_bytes: usize,
    slice_bytes: usize,
    src_row: usize,
    src_img: usize,
}

/// Computes the pending region-write coalesce limit scaled by texture storage size:
/// ~1 region copy per 16 KiB, clamped to `[64, 2048]`.
#[inline]
pub fn coalesce_limit(storage_size: u64) -> u32 {
    let lim = storage_size >> 14;
    if lim < u64::from(RW_COALESCE_MIN) {
        RW_COALESCE_MIN
    } else if lim > u64::from(RW_COALESCE_MAX) {
        RW_COALESCE_MAX
    } else {
        lim as u32
    }
}

#[inline]
fn is_small_extent(w: u32, h: u32) -> bool {
    u64::from(w) * u64::from(h) <= RW_SMALL
}

#[inline]
fn rect_overlap(a: &RwEntry, b: &RwEntry) -> bool {
    if !a.copied || a.im_key != b.im_key || a.level != b.level || a.layer != b.layer {
        return false;
    }
    let ax0 = i64::from(a.x);
    let ay0 = i64::from(a.y);
    let ax1 = ax0 + i64::from(a.w);
    let ay1 = ay0 + i64::from(a.h);
    let bx0 = i64::from(b.x);
    let by0 = i64::from(b.y);
    let bx1 = bx0 + i64::from(b.w);
    let by1 = by0 + i64::from(b.h);
    ax0 < bx1 && bx0 < ax1 && ay0 < by1 && by0 < ay1
}

/// Validates region geometry, format eligibility, BC block-corner alignment (with mip-tail
/// edge exception), and source stride/capacity arithmetic.
fn validate_region(input: &PnRwValidateIn, src_cap: usize) -> Option<ValidatedLayout> {
    if input.fmt_kind >= 3
        || input.is_zshare
        || input.is_video
        || input.is_child
        || input.has_base
        || input.is_rsc
        || input.astc_transcode
        || input.is_bcn_decoded
        || input.level >= input.im_levels
    {
        return None;
    }

    let nz_i32 = if input.depth != 0 { input.depth } else { 1 };
    if input.zoffset < 0 || nz_i32 < 0 {
        return None;
    }
    let nz = nz_i32 as u32;
    let layer_end = u64::from(input.layer0)
        .checked_add(u64::from(input.zoffset as u32))?
        .checked_add(u64::from(nz))?;
    if layer_end > u64::from(input.im_layers) {
        return None;
    }

    if input.x < 0 || input.y < 0 || input.w <= 0 || input.h <= 0 {
        return None;
    }
    let lw = if input.level >= 32 {
        1u64
    } else {
        u64::from((input.im_w >> input.level).max(1))
    };
    let lh = if input.level >= 32 {
        1u64
    } else {
        u64::from((input.im_h >> input.level).max(1))
    };
    let x = input.x as u64;
    let y = input.y as u64;
    let w = input.w as u64;
    let h = input.h as u64;
    if x.checked_add(w)? > lw || y.checked_add(h)? > lh {
        return None;
    }

    let bw = u64::from(input.bw);
    let bh = u64::from(input.bh);
    let bpb = u64::from(input.bpb);
    if bw == 0 || bh == 0 || bpb == 0 {
        return None;
    }
    if x % bw != 0 || y % bh != 0 {
        return None;
    }
    if (w % bw != 0 && x + w != lw) || (h % bh != 0 && y + h != lh) {
        return None;
    }

    let bx = w.checked_add(bw - 1)? / bw;
    let by = h.checked_add(bh - 1)? / bh;
    let row_bytes = usize::try_from(bx.checked_mul(bpb)?).ok()?;
    let by_usize = usize::try_from(by).ok()?;
    let slice_bytes = row_bytes.checked_mul(by_usize)?;
    let src_row = if input.src_row != 0 {
        input.src_row
    } else {
        row_bytes
    };
    let src_img = if input.src_img != 0 {
        input.src_img
    } else {
        src_row.checked_mul(by_usize)?
    };
    if slice_bytes > 0 && nz > 0 {
        let last_byte = usize::try_from(nz - 1)
            .ok()?
            .checked_mul(src_img)?
            .checked_add(by_usize.checked_sub(1)?.checked_mul(src_row)?)?
            .checked_add(row_bytes)?;
        if last_byte > src_cap.min(isize::MAX as usize) {
            return None;
        }
    }

    Some(ValidatedLayout {
        nz,
        by: by_usize,
        row_bytes,
        slice_bytes,
        src_row,
        src_img,
    })
}

// Bound rectangle comparisons during long WriteTexels bursts (Asterwake 91f97728).
const SCAN_LIMIT: usize = 256;

#[derive(Debug, Default)]
struct RwInner {
    queue: Vec<RwEntry>,
    pending_counts: HashMap<u64, u32>,
    draining: bool,
    drain_cursor: usize,
    since_barrier: usize,
    copied_right: u32,
    copied_bottom: u32,
    small_set: HashSet<TexelKey>,
    large_indices: Vec<usize>,
}

impl RwInner {
    fn reset_overlap(&mut self) {
        self.small_set.clear();
        self.large_indices.clear();
        self.copied_right = 0;
        self.copied_bottom = 0;
        self.since_barrier = 0;
    }

    fn cancel_key(&mut self, im_key: u64) -> u32 {
        let before = self.queue.len();
        self.queue.retain(|e| e.im_key != im_key);
        self.pending_counts.remove(&im_key);
        (before - self.queue.len()) as u32
    }

    /// The write cannot be queued. Its storage has the texels, so the image is uploaded whole instead; a write into GPU
    /// content (`over_gpu`) has no such way out and is dropped alone.
    fn refuse(
        &mut self,
        im_key: u64,
        owner_key: u64,
        over_gpu: bool,
        coalesced: bool,
    ) -> PnRwPushResult {
        if over_gpu {
            return PnRwPushResult {
                dropped: true,
                ..PnRwPushResult::default()
            };
        }
        let dropped_for_owner = self.cancel_key(owner_key);
        let dropped_for_im = if im_key != owner_key {
            self.cancel_key(im_key)
        } else {
            0
        };
        PnRwPushResult {
            enqueued: 0,
            dropped_for_im,
            dropped_for_owner,
            fallback_whole: true,
            coalesced,
            ..PnRwPushResult::default()
        }
    }

    #[inline]
    fn pending_count_for(&self, im_key: u64) -> u64 {
        u64::from(self.pending_counts.get(&im_key).copied().unwrap_or(0))
    }

    fn overlaps(&self, idx: usize) -> bool {
        let w = &self.queue[idx];
        // Atlas strips often advance along one axis. Beyond the exclusive edge of
        // every copied rectangle we need neither a scan nor a transfer barrier.
        if w.x as u32 >= self.copied_right || w.y as u32 >= self.copied_bottom {
            return false;
        }
        let small = is_small_extent(w.w, w.h);
        if self.large_indices.len() >= SCAN_LIMIT
            || (!small && idx - self.since_barrier >= SCAN_LIMIT)
        {
            return true;
        }
        if small {
            for dy in 0..w.h {
                for dx in 0..w.w {
                    let Some(x) = w.x.checked_add(dx as i32) else {
                        return true;
                    };
                    let Some(y) = w.y.checked_add(dy as i32) else {
                        return true;
                    };
                    if self.small_set.contains(&TexelKey {
                        im_key: w.im_key,
                        level: w.level,
                        layer: w.layer,
                        x,
                        y,
                    }) {
                        return true;
                    }
                }
            }
            for &k in &self.large_indices {
                if rect_overlap(&self.queue[k], w) {
                    return true;
                }
            }
            false
        } else {
            self.queue
                .iter()
                .take(idx)
                .skip(self.since_barrier)
                .any(|q| rect_overlap(q, w))
        }
    }
}

/// Queue of pending `WriteTexels` region writes plus prepare-time texel-overlap tracker.
///
/// The caller must serialize all access externally (under the texture cache's lock).
pub struct PnTexRwQueue {
    inner: UnsafeCell<RwInner>,
}

impl Default for PnTexRwQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl PnTexRwQueue {
    /// Creates an empty region-write queue.
    pub fn new() -> Self {
        Self {
            inner: UnsafeCell::new(RwInner::default()),
        }
    }

    /// Number of queued entries.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    #[inline]
    pub unsafe fn len(&self) -> usize {
        // SAFETY: caller serializes access externally.
        unsafe { (*self.inner.get()).queue.len() }
    }

    /// Whether the queue is empty.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    #[inline]
    pub unsafe fn is_empty(&self) -> bool {
        unsafe { self.len() == 0 }
    }

    /// Validates, checks coalesce limits, repacks per-z-slice rows from `src`, and enqueues
    /// all slices atomically.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    /// When `src` is non-null, all bytes read at `z * src_img + y * src_row + 0..row_bytes`
    /// (bounded by `src_cap`) must be readable.
    pub unsafe fn push(
        &self,
        im_key: u64,
        owner_key: u64,
        input: &PnRwValidateIn,
        src: *const u8,
        src_cap: usize,
    ) -> PnRwPushResult {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        let over_gpu = input.over_gpu;
        if inner.draining {
            return PnRwPushResult {
                dropped: over_gpu,
                ..PnRwPushResult::default()
            };
        }
        if src.is_null() {
            return inner.refuse(im_key, owner_key, over_gpu, false);
        }
        let Some(layout) = validate_region(input, src_cap) else {
            return inner.refuse(im_key, owner_key, over_gpu, false);
        };
        if layout.slice_bytes == 0 {
            return PnRwPushResult {
                zero_size: true,
                ..PnRwPushResult::default()
            };
        }

        let cur_pend = inner
            .pending_count_for(im_key)
            .max(u64::from(input.im_rw_pend));
        let first = input.layer0 + input.zoffset as u32;
        let [x, y, w, h] = [input.x, input.y, input.w, input.h].map(i64::from);
        // Waiting texels that this write into GPU content covers completely: it takes their place.
        let covers = |e: &RwEntry| {
            let [ex, ey] = [e.x, e.y].map(i64::from);
            over_gpu
                && e.im_key == im_key
                && e.level == input.level
                && (first..first + layout.nz).contains(&e.layer)
                && x <= ex
                && y <= ey
                && ex + i64::from(e.w) <= x + w
                && ey + i64::from(e.h) <= y + h
        };
        // (texels that cannot be read back from the storage get the most room there is, whatever the texture's size)
        let (limit, replaced) = if over_gpu {
            let n = inner.queue.iter().filter(|e| covers(e)).count() as u32;
            (RW_COALESCE_MAX, n)
        } else {
            (coalesce_limit(input.storage_size), 0)
        };
        if cur_pend
            .saturating_sub(u64::from(replaced))
            .saturating_add(u64::from(layout.nz))
            > u64::from(limit)
        {
            return inner.refuse(im_key, owner_key, over_gpu, true);
        }

        let mut staged: Vec<RwEntry> = Vec::new();
        if staged.try_reserve_exact(layout.nz as usize).is_err() {
            return inner.refuse(im_key, owner_key, over_gpu, false);
        }

        for z in 0..layout.nz {
            let mut data: Vec<u8> = Vec::new();
            if data.try_reserve_exact(layout.slice_bytes).is_err() {
                return inner.refuse(im_key, owner_key, over_gpu, false);
            }
            let slice_off = (z as usize) * layout.src_img;
            // SAFETY: `validate_region` verified every offset/length fits within `src_cap`
            // without overflow; `data` has exact capacity `layout.slice_bytes`.
            unsafe {
                let dst_base = data.as_mut_ptr();
                for y in 0..layout.by {
                    let src_ptr = src.add(slice_off + y * layout.src_row);
                    let dst_ptr = dst_base.add(y * layout.row_bytes);
                    core::ptr::copy_nonoverlapping(src_ptr, dst_ptr, layout.row_bytes);
                }
                data.set_len(layout.slice_bytes);
            }
            staged.push(RwEntry {
                im_key,
                level: input.level,
                layer: first + z,
                x: input.x,
                y: input.y,
                z: 0,
                w: input.w as u32,
                h: input.h as u32,
                data,
                copied: false,
                over_gpu,
            });
        }

        let enqueued = staged.len() as u32;
        if inner.queue.try_reserve(staged.len()).is_err()
            || inner.pending_counts.try_reserve(1).is_err()
        {
            return inner.refuse(im_key, owner_key, over_gpu, false);
        }
        if replaced != 0 {
            inner.queue.retain(|e| !covers(e));
        }
        inner.queue.extend(staged);
        let count = inner.pending_counts.entry(im_key).or_insert(0);
        *count = count.saturating_sub(replaced).saturating_add(enqueued);
        PnRwPushResult {
            enqueued,
            dropped_for_im: replaced,
            ..PnRwPushResult::default()
        }
    }

    /// Removes all queued entries for `im_key`, preserving the relative order of all other
    /// entries, and returns how many entries were removed.
    ///
    /// Must not be called while a drain pass is active (returns `0` as a no-op if
    /// `drain_begin` has been called without a matching `drain_end`).
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn cancel(&self, im_key: u64) -> u32 {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        if inner.draining {
            return 0;
        }
        inner.cancel_key(im_key)
    }

    /// Returns true if any queued entry matches `(im_key, level)` (and `layer` unless `any_layer`).
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn has_pending(&self, im_key: u64, level: u32, layer: u32, any_layer: bool) -> bool {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &*self.inner.get() };
        inner
            .queue
            .iter()
            .any(|e| e.im_key == im_key && e.level == level && (any_layer || e.layer == layer))
    }

    /// Begins a drain pass over the queued entries, resetting the overlap tracker.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn drain_begin(&self) {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        inner.draining = true;
        inner.drain_cursor = 0;
        inner.reset_overlap();
    }

    /// Yields the next queued entry during a drain pass and computes `overlaps_prev`
    /// against entries recorded via [`Self::drain_note_copied`] since the last barrier.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    /// The returned `data_ptr` stays valid until [`Self::drain_end`] is called.
    pub unsafe fn drain_next(&self) -> Option<PnRwDrainItem> {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        if !inner.draining || inner.drain_cursor >= inner.queue.len() {
            return None;
        }
        let idx = inner.drain_cursor;
        let overlaps_prev = inner.overlaps(idx);
        let e = &inner.queue[idx];
        inner.drain_cursor = idx + 1;
        Some(PnRwDrainItem {
            idx,
            im_key: e.im_key,
            data_ptr: e.data.as_ptr(),
            data_len: e.data.len(),
            level: e.level,
            layer: e.layer,
            x: e.x,
            y: e.y,
            z: e.z,
            w: e.w,
            h: e.h,
            overlaps_prev,
            over_gpu: e.over_gpu,
        })
    }

    /// Marks queued item `idx` as copied and records it in the overlap tracker.
    /// Skipped items must NOT be passed here.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn drain_note_copied(&self, idx: usize) {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        if !inner.draining || idx >= inner.queue.len() || inner.queue[idx].copied {
            return;
        }
        inner.queue[idx].copied = true;
        let w = &inner.queue[idx];
        // validate_region checked nonnegative origins and ends within u32 image dimensions.
        inner.copied_right = inner.copied_right.max(w.x as u32 + w.w);
        inner.copied_bottom = inner.copied_bottom.max(w.y as u32 + w.h);
        // At the cap any write inside the bounds needs a barrier. Neither
        // index will be consulted again until that barrier clears both.
        if inner.large_indices.len() >= SCAN_LIMIT {
            return;
        }
        if is_small_extent(w.w, w.h) {
            for dy in 0..w.h {
                for dx in 0..w.w {
                    if let (Some(x), Some(y)) =
                        (w.x.checked_add(dx as i32), w.y.checked_add(dy as i32))
                    {
                        inner.small_set.insert(TexelKey {
                            im_key: w.im_key,
                            level: w.level,
                            layer: w.layer,
                            x,
                            y,
                        });
                    }
                }
            }
        } else {
            inner.large_indices.push(idx);
        }
    }

    /// Records that the caller emitted a transfer barrier before the current drain item.
    /// Clears the overlap set and advances the large-rect scan start to the current item.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn drain_barrier(&self) {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        if !inner.draining {
            return;
        }
        inner.reset_overlap();
        inner.since_barrier = inner.drain_cursor.saturating_sub(1);
    }

    /// Ends the drain pass, freeing all drained payloads and resetting the overlap tracker.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`, and must no longer
    /// read any `data_ptr` returned by [`Self::drain_next`].
    pub unsafe fn drain_end(&self) {
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        inner.queue.clear();
        inner.pending_counts.clear();
        inner.draining = false;
        inner.drain_cursor = 0;
        inner.reset_overlap();
    }
}
