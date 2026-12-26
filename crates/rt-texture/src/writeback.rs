// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Mip write-back and storage-mirror queue and planners (rt-vk-backend `texture/write_back.rs`).
//!
//! Ownership and locking: [`PnTexWbQueue`] stores mutable state inside `UnsafeCell<WbInner>`.
//! The caller serializes all access externally under `g_tmu` in `vka_tex.c`, so no internal
//! mutex is used and lock-order inversions cannot occur.

use crate::deswizzle::nvn_tiled_level_bytes;
use crate::layout::tiled_level;
use crate::write_texels::{PnTexStored, PnTexWritten, pn_tex_write_texels};
use core::cell::UnsafeCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

// Must match engine/gfx/nvn/include/nvn.h:
const NVN_TEXTURE_TARGET_2D: u32 = 0x1;
const NVN_TEXTURE_TARGET_2D_ARRAY: u32 = 0x4;
const NVN_TEXTURE_TARGET_CUBEMAP: u32 = 0x8;
const NVN_TEXTURE_TARGET_CUBEMAP_ARRAY: u32 = 0x9;

pub(crate) const NVN_TEXTURE_FLAGS_IMAGE: u32 = 0x4;
pub(crate) const NVN_TEXTURE_FLAGS_COMPRESSIBLE: u32 = 0x8;
pub(crate) const NVN_TEXTURE_FLAGS_LINEAR: u32 = 0x10;
pub(crate) const NVN_TEXTURE_FLAGS_SPARSE: u32 = 0x20;
pub(crate) const NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET: u32 = 0x40;

pub(crate) const NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS: u32 = 0x1;
pub(crate) const NVN_MEMORY_POOL_FLAGS_VIRTUAL: u32 = 0x200;

const LINEAR_FLAGS: u32 = NVN_TEXTURE_FLAGS_LINEAR | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET;
const SAMPLE_EXCLUDED: u32 = LINEAR_FLAGS | NVN_TEXTURE_FLAGS_SPARSE | NVN_TEXTURE_FLAGS_IMAGE;
const TILED_DISALLOWED_FLAGS: u32 = SAMPLE_EXCLUDED | NVN_TEXTURE_FLAGS_COMPRESSIBLE;
const MIRROR_MIP_DISALLOWED_FLAGS: u32 = NVN_TEXTURE_FLAGS_IMAGE
    | NVN_TEXTURE_FLAGS_COMPRESSIBLE
    | NVN_TEXTURE_FLAGS_LINEAR
    | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET;
const POOL_DISALLOWED_FLAGS: u32 =
    NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS | NVN_MEMORY_POOL_FLAGS_VIRTUAL;

/// NVN2 tracks coherent storage even when empty. On NVN1 only nonzero data
/// establishes CPU ownership, including in a compressible pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_sampled_content(
    nvn2: i32,
    flags: u32,
    pool: u32,
    layout: i32,
    compressed: i32,
    kind: i32,
    sampled: i32,
    has_data: i32,
) -> i32 {
    if sampled == 0
        || layout != 0
        || compressed != 0
        || kind >= 3
        || pool & POOL_DISALLOWED_FLAGS != 0
        || flags & SAMPLE_EXCLUDED != 0
    {
        return 0;
    }
    if nvn2 != 0 {
        i32::from(flags & NVN_TEXTURE_FLAGS_COMPRESSIBLE == 0)
    } else {
        has_data
    }
}

#[derive(Debug, Default)]
struct WbInner {
    items: Vec<u64>,
    pending: HashSet<u64>,
}

/// Queue of images pending linear or block-linear mip write-back.
///
/// The caller must serialize all access externally (under `g_tmu` in `vka_tex.c`).
pub struct PnTexWbQueue {
    inner: UnsafeCell<WbInner>,
    /// How many wait, for [`Self::is_empty`], which takes no lock.
    waiting: AtomicUsize,
}

impl Default for PnTexWbQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl PnTexWbQueue {
    /// Creates an empty write-back queue.
    pub fn new() -> Self {
        Self {
            inner: UnsafeCell::new(WbInner::default()),
            waiting: AtomicUsize::new(0),
        }
    }

    /// Pushes `im_key` if non-zero and not already queued.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn push(&self, im_key: u64) -> bool {
        if im_key == 0 {
            return false;
        }
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        if inner.pending.contains(&im_key) {
            return false;
        }
        if inner.items.try_reserve(1).is_err() || inner.pending.try_reserve(1).is_err() {
            return false;
        }
        inner.items.push(im_key);
        inner.pending.insert(im_key);
        self.waiting.store(inner.pending.len(), Ordering::Release);
        true
    }

    /// Whether no image waits; needs no lock.
    pub fn is_empty(&self) -> bool {
        self.waiting.load(Ordering::Acquire) == 0
    }

    /// Cancels `im_key` in place (sets its slot to 0) so other queued entries stay in
    /// recording order. Returns `true` if `im_key` was present and cancelled.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn cancel(&self, im_key: u64) -> bool {
        if im_key == 0 {
            return false;
        }
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        if !inner.pending.remove(&im_key) {
            return false;
        }
        self.waiting.store(inner.pending.len(), Ordering::Release);
        for slot in &mut inner.items {
            if *slot == im_key {
                *slot = 0;
                break;
            }
        }
        true
    }

    /// Drains up to `out.len()` live (non-cancelled) entries in recording order into `out`.
    /// Returns the number of entries written.
    ///
    /// # Safety
    /// Caller must hold the external lock serializing access to `self`.
    pub unsafe fn drain(&self, out: &mut [u64]) -> usize {
        if out.is_empty() {
            return 0;
        }
        // SAFETY: caller serializes access externally.
        let inner = unsafe { &mut *self.inner.get() };
        let mut written = 0usize;
        let mut consumed = 0usize;
        while consumed < inner.items.len() && written < out.len() {
            let key = inner.items[consumed];
            consumed += 1;
            if key == 0 {
                continue;
            }
            inner.pending.remove(&key);
            out[written] = key;
            written += 1;
        }
        if consumed == inner.items.len() {
            inner.items.clear();
            inner.pending.clear();
        } else if consumed > 0 {
            inner.items.drain(..consumed);
        }
        self.waiting.store(inner.pending.len(), Ordering::Release);
        written
    }
}

/// Returns whether a linear texture's GPU writes should be copied back into guest storage.
#[inline]
pub fn img_wb_kind(
    flags: u32,
    has_mem: bool,
    samples: u32,
    fmt_kind: u8,
    bw: u8,
    is_bcn_nvn: bool,
) -> bool {
    (flags & LINEAR_FLAGS) != 0 && has_mem && samples == 1 && fmt_kind < 3 && bw == 1 && !is_bcn_nvn
}

/// Inputs for [`tiled_wb_kind`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTiledWbKindIn {
    pub track: bool,
    pub tf: bool,
    pub tf_key: bool,
    pub has_mem: bool,
    pub samples: u32,
    pub layers: u32,
    pub target: u32,
    pub im_w: u32,
    pub im_h: u32,
    pub desc_w: u32,
    pub desc_h: u32,
    pub fmt_kind: u8,
    pub bw: u8,
    pub bh: u8,
    pub bpb: u8,
    pub is_bcn_nvn: bool,
    pub tex_flags: u32,
    pub pgen_live_match: bool,
    pub pool_sparse: bool,
    pub pool_flags: u32,
}

/// Returns whether a block-linear 2D texture qualifies for compute mip write-back.
#[inline]
pub fn tiled_wb_kind(input: &PnTiledWbKindIn) -> bool {
    let wb_tracked = (input.track && !input.tf) || input.tf_key;
    wb_tracked
        && input.has_mem
        && input.samples == 1
        && input.layers == 1
        && input.target == NVN_TEXTURE_TARGET_2D
        && input.im_w == input.desc_w
        && input.im_h == input.desc_h
        && input.fmt_kind < 3
        && input.bw == 1
        && input.bh == 1
        && !input.is_bcn_nvn
        && input.bpb != 0
        && input.bpb.is_power_of_two()
        && (input.tex_flags & TILED_DISALLOWED_FLAGS) == 0
        && input.pgen_live_match
        && !input.pool_sparse
        && (input.pool_flags & POOL_DISALLOWED_FLAGS) == 0
}

/// Returns whether a block-linear 2D, 2D-array, or cubemap texture (up to 32 layers)
/// qualifies for opt-in idle compute write-back.
#[inline]
pub fn tiled_wb_kind_layered(input: &PnTiledWbKindIn) -> bool {
    let wb_tracked = (input.track && !input.tf) || input.tf_key;
    let target_ok = match input.target {
        NVN_TEXTURE_TARGET_2D => input.layers == 1,
        NVN_TEXTURE_TARGET_2D_ARRAY | NVN_TEXTURE_TARGET_CUBEMAP => {
            (1..=32).contains(&input.layers)
        }
        _ => false,
    };
    wb_tracked
        && input.has_mem
        && input.samples == 1
        && target_ok
        && input.im_w == input.desc_w
        && input.im_h == input.desc_h
        && input.fmt_kind < 3
        && input.bw == 1
        && input.bh == 1
        && !input.is_bcn_nvn
        && input.bpb != 0
        && input.bpb.is_power_of_two()
        && (input.tex_flags & TILED_DISALLOWED_FLAGS) == 0
        && input.pgen_live_match
        && !input.pool_sparse
        && (input.pool_flags & POOL_DISALLOWED_FLAGS) == 0
}

/// Device and image parameters for [`plan_tiled_wb`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTiledWbPlanIn {
    pub im_bpb: u32,
    pub storage_size: u64,
    pub sb_align: u64,
    pub sb_range: u64,
    pub max_wg_x: u32,
    pub is_switch2: u32,
}

/// Per-level geometry and storage placement asked for by [`plan_tiled_wb`]'s caller.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTiledWbLevelIn {
    pub lv: u32,
    pub row: u32,
    pub rows: u32,
    pub slices: u32,
    pub td: u32,
    pub bpb: u32,
    pub base: u64,
    pub gobs: u32,
    pub th: u32,
    pub bytes: u64,
    pub geom_ok: bool,
    pub addr_ok: bool,
    pub dst_buf: u64,
    pub dst_off: u64,
}

/// Planned staging copy and compute dispatch parameters for one mip level.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTiledWbLevelPlan {
    pub lv: u32,
    pub buf_offset: u64,
    pub buf_row_len: u32,
    pub img_w: u32,
    pub img_h: u32,
    pub dst_buf: u64,
    pub dst_off: u64,
    pub base: u64,
    pub bytes: u64,
    pub push_g: [u32; 9],
    pub groups_x: u32,
}

/// One descriptor-set binding group covering consecutive planned levels in one destination buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTiledWbGroupPlan {
    pub first: u32,
    pub count: u32,
    pub dst_buf: u64,
    pub bind_base: u64,
    pub bind_size: u64,
}

/// Summary produced by [`plan_tiled_wb`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTiledWbPlanOut {
    pub staging_size: u64,
    pub staging_align: u64,
    pub n_levels: u32,
    pub n_groups: u32,
    pub miss_mask: u32,
    pub valid: bool,
}

/// Validates mip levels for block-linear compute write-back, computes staging layout and push
/// constants, and groups consecutive levels sharing one buffer within `sb_range`.
pub fn plan_tiled_wb(
    cfg: &PnTiledWbPlanIn,
    levels_in: &[PnTiledWbLevelIn],
    out_levels: &mut [PnTiledWbLevelPlan],
    out_groups: &mut [PnTiledWbGroupPlan],
) -> PnTiledWbPlanOut {
    let mut out = PnTiledWbPlanOut {
        staging_align: cfg.sb_align.max(16),
        ..PnTiledWbPlanOut::default()
    };
    let align = cfg.sb_align.max(1);
    let mut size: u64 = 0;
    let mut count: usize = 0;

    for lvl in levels_in {
        if lvl.lv >= 32 || count >= out_levels.len() {
            continue;
        }
        if !lvl.geom_ok
            || lvl.td != 0
            || lvl.slices != 1
            || lvl.bpb != cfg.im_bpb
            || lvl.bpb == 0
            || (lvl.base % 4) != 0
            || lvl.gobs == 0
        {
            continue;
        }
        let Some(end) = lvl.base.checked_add(lvl.bytes) else {
            continue;
        };
        let groups_x_u64 = (lvl.bytes / 4).saturating_add(63) / 64;
        if end > cfg.storage_size || groups_x_u64 > u64::from(cfg.max_wg_x) {
            continue;
        }
        let dst_aligned = (lvl.dst_off / align) * align;
        let dst_span = (lvl.dst_off - dst_aligned).checked_add(lvl.bytes);
        if !lvl.addr_ok
            || lvl.dst_buf == 0
            || (lvl.dst_off % 4) != 0
            || dst_span.is_none_or(|s| s > cfg.sb_range)
        {
            out.miss_mask |= 1u32 << lvl.lv;
            continue;
        }
        let Some(pitch) = lvl.row.checked_add(3).map(|v| v & !3u32) else {
            continue;
        };
        let Some(aligned_off) = size.checked_add(15).map(|v| v & !15u64) else {
            continue;
        };
        let Some(copy_bytes) = u64::from(pitch).checked_mul(u64::from(lvl.rows)) else {
            continue;
        };
        let Some(next_size) = aligned_off.checked_add(copy_bytes) else {
            continue;
        };
        let src_word_off = aligned_off / 4;
        if src_word_off > u64::from(u32::MAX) || (lvl.bytes / 4) > u64::from(u32::MAX) {
            continue;
        }

        out_levels[count] = PnTiledWbLevelPlan {
            lv: lvl.lv,
            buf_offset: aligned_off,
            buf_row_len: pitch / lvl.bpb,
            img_w: lvl.row / lvl.bpb,
            img_h: lvl.rows,
            dst_buf: lvl.dst_buf,
            dst_off: lvl.dst_off,
            base: lvl.base,
            bytes: lvl.bytes,
            push_g: [
                src_word_off as u32,
                0,
                lvl.row,
                pitch / 4,
                lvl.rows,
                lvl.gobs,
                lvl.th,
                (lvl.bytes / 4) as u32,
                cfg.is_switch2,
            ],
            groups_x: groups_x_u64 as u32,
        };
        count += 1;
        size = next_size;
    }

    if count == 0 || size > cfg.sb_range {
        return out;
    }

    let mut ng: usize = 0;
    let mut i: usize = 0;
    while i < count {
        if ng >= out_groups.len() {
            return out;
        }
        let mut gb = (out_levels[i].dst_off / align) * align;
        let Some(mut ge) = out_levels[i].dst_off.checked_add(out_levels[i].bytes) else {
            return out;
        };
        let mut j = i + 1;
        while j < count && out_levels[j].dst_buf == out_levels[i].dst_buf {
            let b = (out_levels[j].dst_off / align) * align;
            let Some(e) = out_levels[j].dst_off.checked_add(out_levels[j].bytes) else {
                break;
            };
            let nb = gb.min(b);
            let ne = ge.max(e);
            if ne - nb > cfg.sb_range {
                break;
            }
            gb = nb;
            ge = ne;
            j += 1;
        }
        for lvl in &mut out_levels[i..j] {
            let word_off = (lvl.dst_off - gb) / 4;
            if word_off > u64::from(u32::MAX) {
                return out;
            }
            lvl.push_g[1] = word_off as u32;
        }
        out_groups[ng] = PnTiledWbGroupPlan {
            first: i as u32,
            count: (j - i) as u32,
            dst_buf: out_levels[i].dst_buf,
            bind_base: gb,
            bind_size: ge - gb,
        };
        ng += 1;
        i = j;
    }

    out.staging_size = size;
    out.n_levels = count as u32;
    out.n_groups = ng as u32;
    out.valid = true;
    out
}

/// A level's rows in a buffer, on their way into its storage by the CPU ([`plan_rows`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexWbRows {
    pub level: u32,
    /// In texels; the rows lie together.
    pub width: u32,
    pub height: u32,
    /// Where they begin in the buffer.
    pub at: u64,
    /// The level's range of the storage.
    pub base: u64,
    pub bytes: u64,
}

/// Lays out the rows of those of the `levels` of a 2D texture that the GPU could write back too ([`plan_tiled_wb`]), had it an
/// address for them; `bpb`: the bytes of the image's texel. How many levels, and the bytes of all rows.
pub fn plan_rows(
    to: &PnTexStored,
    bpb: u32,
    levels: u32,
    rows: &mut [PnTexWbRows],
) -> (usize, u64) {
    let (mut n, mut end) = (0, 0u64);
    for level in (0..32).filter(|l| levels >> l & 1 != 0) {
        let l = tiled_level(&to.d, &to.l, level, 0);
        let bytes = nvn_tiled_level_bytes(l.gobs, l.rows, l.th);
        let inside = l.base.checked_add(bytes).is_some_and(|e| e <= to.l.size);
        if bpb == 0 || l.bpb != bpb || l.td != 0 || l.slices != 1 || l.gobs == 0 || !inside {
            continue;
        }
        let Some(row) = rows.get_mut(n) else { break };
        *row = PnTexWbRows {
            level,
            width: l.row_bytes / bpb,
            height: l.rows,
            at: end.next_multiple_of(16),
            base: l.base,
            bytes,
        };
        end = row.at + u64::from(l.row_bytes) * u64::from(l.rows);
        n += 1;
    }
    (n, end)
}

/// Writes the levels into the storage; those written, by bit.
///
/// # Safety
/// As for [`pn_tex_write_texels`], where `from` has the rows of [`plan_rows`].
pub unsafe fn store_rows(
    to: &PnTexStored,
    rows: &[PnTexWbRows],
    from: *const u8,
    prepare: unsafe extern "C" fn(at: *mut c_void, n: usize),
) -> u32 {
    rows.iter().fold(0, |done, r| {
        let level = PnTexStored {
            level: r.level,
            layer: 0,
            at: [0; 3],
            extent: [r.width as i32, r.height as i32, 1],
            ..*to
        };
        // SAFETY: the caller's contract.
        let did = unsafe {
            let from = from.add(r.at as usize);
            pn_tex_write_texels(&level, from, &mut 0, &mut 0, prepare)
        };
        done | u32::from(did != PnTexWritten::Nothing) << r.level
    })
}

/// Skip reason returned by [`plan_b2t_mirror`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnB2tSkipReason {
    #[default]
    Ok = 0,
    NoSrcBuf = 1,
    NoImageOrTex = 2,
    LevelChild = 3,
    AstcTranscode = 4,
    NoStorage = 5,
    SamplesOrKind = 6,
    TexFlags = 7,
    Target = 8,
    LevelRange = 9,
    Pool = 10,
    Geometry = 11,
    PartialRegion = 12,
    NoGobs = 13,
    SourceAlign = 14,
    StorageOverflow = 15,
    Workgroups = 16,
    AddrUnplaced = 17,
    DstAlign = 18,
    RangeOverflow = 19,
}

/// Inputs for validating and planning a buffer-to-texture block-linear storage mirror.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnB2tMirrorIn {
    pub has_sbuf: bool,
    pub has_im_and_tex: bool,
    pub is_child: bool,
    pub astc_transcode: bool,
    pub has_storage: bool,
    pub samples: u32,
    pub fmt_kind: u8,
    pub tex_flags: u32,
    pub target: u32,
    pub level: u32,
    pub levels: u32,
    pub pgen_live_match: bool,
    pub pool_sparse: bool,
    pub pool_flags: u32,
    pub geom_ok: bool,
    pub td: u32,
    pub slices: u32,
    pub bpb: u32,
    pub ibpb: u32,
    pub bw: u32,
    pub bh: u32,
    pub base: u64,
    pub row_bytes: u32,
    pub rows: u32,
    pub r_xoffset: i32,
    pub r_yoffset: i32,
    pub r_width: i32,
    pub r_height: i32,
    pub gobs: u32,
    pub th: u32,
    pub bytes: u64,
    pub storage_size: u64,
    pub src_row: usize,
    pub src_off: u64,
    pub src_span: usize,
    pub sb_align: u64,
    pub sb_range: u64,
    pub max_wg_x: u32,
    pub is_switch2: u32,
    pub addr_ok: bool,
    pub dst_off: u64,
}

/// Whether the level's place in the storage is worth looking up: nothing known without it rules the copy out.
pub fn b2t_mirror_asks_storage(i: &PnB2tMirrorIn) -> bool {
    let target_ok = matches!(
        i.target,
        NVN_TEXTURE_TARGET_2D
            | NVN_TEXTURE_TARGET_2D_ARRAY
            | NVN_TEXTURE_TARGET_CUBEMAP
            | NVN_TEXTURE_TARGET_CUBEMAP_ARRAY
    );
    i.has_storage
        && i.level < i.levels
        && i.has_sbuf
        && !i.is_child
        && !i.astc_transcode
        && i.samples <= 1
        && i.fmt_kind < 3
        && target_ok
        && i.tex_flags & TILED_DISALLOWED_FLAGS == 0
        && i.pgen_live_match
        && !i.pool_sparse
        && i.pool_flags & POOL_DISALLOWED_FLAGS == 0
        && (i.r_xoffset, i.r_yoffset) == (0, 0)
        && i.src_row % 4 == 0
        && i.src_off % 4 == 0
}

/// Validated dispatch parameters produced by [`plan_b2t_mirror`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnB2tMirrorPlan {
    pub reason: PnB2tSkipReason,
    pub src_base: u64,
    pub src_bytes: u64,
    pub dst_base: u64,
    pub dst_bytes: u64,
    pub groups_x: u32,
    pub push_g: [u32; 9],
}

/// Validates a buffer-to-texture copy for block-linear storage mirroring and computes aligned
/// buffer bindings, workgroup counts, and push constants.
///
/// The caller looks the address up before calling when pre-addr checks are needed,
/// or passes `addr_ok = false` to receive [`PnB2tSkipReason::AddrUnplaced`] in exact order.
pub fn plan_b2t_mirror(input: &PnB2tMirrorIn) -> PnB2tMirrorPlan {
    let skip = |reason: PnB2tSkipReason| PnB2tMirrorPlan {
        reason,
        ..PnB2tMirrorPlan::default()
    };

    if !input.has_sbuf {
        return skip(PnB2tSkipReason::NoSrcBuf);
    }
    if !input.has_im_and_tex {
        return skip(PnB2tSkipReason::NoImageOrTex);
    }
    if input.is_child {
        return skip(PnB2tSkipReason::LevelChild);
    }
    if input.astc_transcode {
        return skip(PnB2tSkipReason::AstcTranscode);
    }
    if !input.has_storage {
        return skip(PnB2tSkipReason::NoStorage);
    }
    if input.samples > 1 || input.fmt_kind >= 3 {
        return skip(PnB2tSkipReason::SamplesOrKind);
    }
    if (input.tex_flags & TILED_DISALLOWED_FLAGS) != 0 {
        return skip(PnB2tSkipReason::TexFlags);
    }
    let target_ok = matches!(
        input.target,
        NVN_TEXTURE_TARGET_2D
            | NVN_TEXTURE_TARGET_2D_ARRAY
            | NVN_TEXTURE_TARGET_CUBEMAP
            | NVN_TEXTURE_TARGET_CUBEMAP_ARRAY
    );
    if !target_ok {
        return skip(PnB2tSkipReason::Target);
    }
    if input.level >= input.levels {
        return skip(PnB2tSkipReason::LevelRange);
    }
    if !input.pgen_live_match
        || input.pool_sparse
        || (input.pool_flags & POOL_DISALLOWED_FLAGS) != 0
    {
        return skip(PnB2tSkipReason::Pool);
    }
    if !input.geom_ok
        || input.td != 0
        || input.slices != 1
        || input.bpb != input.ibpb
        || (input.base % 4) != 0
        || input.bpb == 0
    {
        return skip(PnB2tSkipReason::Geometry);
    }

    let bw = input.bw.max(1) as i64;
    let bh = input.bh.max(1) as i64;
    let wb = if input.r_width >= 0 {
        ((i64::from(input.r_width) + bw - 1) / bw).saturating_mul(i64::from(input.bpb))
    } else {
        -1
    };
    let hb = if input.r_height >= 0 {
        (i64::from(input.r_height) + bh - 1) / bh
    } else {
        -1
    };
    if input.r_xoffset != 0
        || input.r_yoffset != 0
        || wb != i64::from(input.row_bytes)
        || hb != i64::from(input.rows)
    {
        return skip(PnB2tSkipReason::PartialRegion);
    }

    if input.gobs == 0 {
        return skip(PnB2tSkipReason::NoGobs);
    }
    if (input.src_row % 4) != 0
        || input.src_row < input.row_bytes as usize
        || (input.row_bytes % 4) != 0
        || (input.src_off % 4) != 0
    {
        return skip(PnB2tSkipReason::SourceAlign);
    }
    if input
        .base
        .checked_add(input.bytes)
        .is_none_or(|e| e > input.storage_size)
    {
        return skip(PnB2tSkipReason::StorageOverflow);
    }
    let groups_x = (input.bytes / 4).saturating_add(63) / 64;
    if groups_x > u64::from(input.max_wg_x) {
        return skip(PnB2tSkipReason::Workgroups);
    }
    if !input.addr_ok {
        return skip(PnB2tSkipReason::AddrUnplaced);
    }
    if (input.dst_off % 4) != 0 {
        return skip(PnB2tSkipReason::DstAlign);
    }

    let align = input.sb_align.max(1);
    let dst_base = (input.dst_off / align) * align;
    let src_base = (input.src_off / align) * align;
    let Some(dst_bytes) = (input.dst_off - dst_base).checked_add(input.bytes) else {
        return skip(PnB2tSkipReason::RangeOverflow);
    };
    let Some(src_bytes) = (input.src_off - src_base).checked_add(input.src_span as u64) else {
        return skip(PnB2tSkipReason::RangeOverflow);
    };
    if dst_bytes > input.sb_range || src_bytes > input.sb_range {
        return skip(PnB2tSkipReason::RangeOverflow);
    }
    let src_word_off = (input.src_off - src_base) / 4;
    let dst_word_off = (input.dst_off - dst_base) / 4;
    let words = input.bytes / 4;
    if src_word_off > u64::from(u32::MAX)
        || dst_word_off > u64::from(u32::MAX)
        || words > u64::from(u32::MAX)
        || (input.src_row / 4) > u32::MAX as usize
    {
        return skip(PnB2tSkipReason::RangeOverflow);
    }

    PnB2tMirrorPlan {
        reason: PnB2tSkipReason::Ok,
        src_base,
        src_bytes,
        dst_base,
        dst_bytes,
        groups_x: groups_x as u32,
        push_g: [
            src_word_off as u32,
            dst_word_off as u32,
            input.row_bytes,
            (input.src_row / 4) as u32,
            input.rows,
            input.gobs,
            input.th,
            words as u32,
            input.is_switch2,
        ],
    }
}

/// One contiguous buffer-backed run of rows produced by [`linear_wb_split`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnLinearWbRun {
    pub buf: u64,
    pub offset: u64,
    pub buf_row_len: u32,
    pub buf_img_h: u32,
    pub y_off: i32,
    pub w: u32,
    pub rows: u32,
}

/// Splits a linear texture write-back into contiguous buffer-backed runs of whole rows.
///
/// Returns the number of runs written into `out` (`0..=out.len()`), or `-1` if the pool is
/// invalid, row alignment/stride is bad, a segment ends mid-row, an offset is unaligned, or
/// more than `out.len()` segments are needed.
#[allow(clippy::too_many_arguments)]
pub fn linear_wb_split(
    mem: u64,
    w: u32,
    h: u32,
    bpb: u32,
    row: usize,
    pgen_ok: bool,
    out: &mut [PnLinearWbRun],
    mut addr_run: impl FnMut(u64, u64) -> (u64, u64, u64),
) -> i32 {
    if !pgen_ok || bpb == 0 || row == 0 || (row % bpb as usize) != 0 {
        return -1;
    }
    let Some(min_row) = (w as usize).checked_mul(bpb as usize) else {
        return -1;
    };
    if row < min_row {
        return -1;
    }
    let row_u64 = row as u64;
    let align = if (bpb % 4) != 0 {
        4 * u64::from(bpb)
    } else {
        u64::from(bpb)
    };
    let mut r: u32 = 0;
    let mut nrun: usize = 0;
    while r < h {
        let rem = h - r;
        let Some(addr) = mem.checked_add(u64::from(r).saturating_mul(row_u64)) else {
            return -1;
        };
        let Some(need) = row_u64.checked_mul(u64::from(rem)) else {
            return -1;
        };
        let (got, buf, off) = addr_run(addr, need);
        let mut rows = got / row_u64;
        if got == 0 || rows == 0 || buf == 0 || (off % align) != 0 {
            return -1;
        }
        if rows > u64::from(rem) {
            rows = u64::from(rem);
        }
        if nrun >= out.len() || nrun >= i32::MAX as usize {
            return -1;
        }
        out[nrun] = PnLinearWbRun {
            buf,
            offset: off,
            buf_row_len: (row / bpb as usize) as u32,
            buf_img_h: rows as u32,
            y_off: r as i32,
            w,
            rows: rows as u32,
        };
        nrun += 1;
        r += rows as u32;
    }
    nrun as i32
}

/// Inputs for [`mirror_mip_ok`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMirrorMipIn {
    pub mem_match: bool,
    pub pool_match: bool,
    pub pgen_live_match: bool,
    pub pool_flags: u32,
    pub gpu_owned: bool,
    pub vpool: bool,
    pub is_child: bool,
    pub is_rsc: bool,
    pub desc_match: bool,
    pub samples: u32,
    pub layers: u32,
    pub fmt_kind: u8,
    pub target: u32,
    pub levels: u32,
    pub lv: u32,
    pub tex_flags: u32,
    pub width: u32,
    pub height: u32,
    pub layer0: u32,
    pub xoffset: i32,
    pub yoffset: i32,
    pub zoffset: i32,
    pub r_width: i32,
    pub r_height: i32,
    pub r_depth: i32,
    pub sp_all: bool,
    pub astc_transcode: bool,
}

/// Validates whether one side (source or destination) of a texture-to-texture mip copy may be
/// mirrored into guest storage. Returns `(start_layer, layer_count)` on success.
pub fn mirror_mip_ok(input: &PnMirrorMipIn) -> Option<(u32, u32)> {
    if input.astc_transcode
        && ((input.xoffset | input.yoffset | input.r_width | input.r_height) & 3) != 0
    {
        return None;
    }
    if !input.mem_match
        || !input.pool_match
        || !input.pgen_live_match
        || (input.pool_flags & POOL_DISALLOWED_FLAGS) != 0
        || input.gpu_owned
        || input.vpool
        || input.is_child
        || input.is_rsc
        || !input.desc_match
        || input.samples != 1
        || (!input.sp_all && input.layers != 1)
        || input.fmt_kind >= 3
    {
        return None;
    }
    let target_ok = input.target == NVN_TEXTURE_TARGET_2D
        || (input.sp_all && input.target == NVN_TEXTURE_TARGET_2D_ARRAY);
    if !target_ok
        || input.lv >= input.levels
        || input.lv >= 32
        || (input.tex_flags & MIRROR_MIP_DISALLOWED_FLAGS) != 0
    {
        return None;
    }
    let w = (input.width >> input.lv).max(1);
    let h = (input.height >> input.lv).max(1);
    if !input.sp_all && (input.zoffset != 0 || (input.r_depth != 1 && input.r_depth != 0)) {
        return None;
    }
    let nz = if input.r_depth > 0 {
        input.r_depth as u32
    } else {
        1
    };
    if input.xoffset != 0
        || input.yoffset != 0
        || input.zoffset < 0
        || input.r_width != w as i32
        || input.r_height != h as i32
    {
        return None;
    }
    let la0 = input.layer0.checked_add(input.zoffset as u32)?;
    let la_end = la0.checked_add(nz)?;
    if la_end > input.layers {
        return None;
    }
    Some((la0, nz))
}

/// Storage-image view flag for `pn_tex_wbf_view_of_binding` and `pn_tex_wbf_view_writes`.
pub const PN_TEX_VIEW_STORAGE: i32 = 1;
/// Read-only storage-image view flag for `pn_tex_wbf_view_of_binding` and `pn_tex_wbf_view_writes`.
pub const PN_TEX_VIEW_RO: i32 = 2;

/// Whether a tracked texture's CPU-written storage is uploaded into its image again.
///
/// An image the GPU never wrote always follows its storage. A GPU-written linear texture follows
/// once its copy-back has run on the GPU (`!wb_pending && wb_fence != 0 && done >= wb_fence`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_wbf_follows(
    gpu_owned: bool,
    linear_wb: bool,
    wb_pending: bool,
    wb_fence: u64,
    done: u64,
) -> bool {
    if !gpu_owned {
        return true;
    }
    linear_wb && !wb_pending && wb_fence != 0 && done >= wb_fence
}

/// Whether the prepare scan visits a live image: full scans visit all images; wait-only scans
/// visit only images waiting for a copy-back.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_wbf_visit(full_scan: bool, waiting: bool) -> bool {
    full_scan || waiting
}

/// Converts a draw's image binding into the `PN_TEX_VIEW_*` storage argument.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_wbf_view_of_binding(storage_desc: bool, flags: u32, rw: u32) -> i32 {
    if !storage_desc {
        0
    } else if (flags & rw) != 0 {
        PN_TEX_VIEW_STORAGE
    } else {
        PN_TEX_VIEW_STORAGE | PN_TEX_VIEW_RO
    }
}

/// Whether a `PN_TEX_VIEW_*` argument marks its image GPU-written (a writable storage view).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_wbf_view_writes(view: i32) -> bool {
    (view & PN_TEX_VIEW_STORAGE) != 0 && (view & PN_TEX_VIEW_RO) == 0
}

#[test]
fn first_sample_storage() {
    for flags in 0..128 {
        let eligible = flags & SAMPLE_EXCLUDED == 0;
        assert_eq!(pn_tex_sampled_content(0, flags, 0, 0, 0, 1, 1, 0), 0);
        assert_eq!(
            pn_tex_sampled_content(0, flags, 0, 0, 0, 1, 1, 1) != 0,
            eligible
        );
        assert_eq!(
            pn_tex_sampled_content(1, flags, 0, 0, 0, 1, 1, 0) != 0,
            eligible && flags & NVN_TEXTURE_FLAGS_COMPRESSIBLE == 0
        );
    }
}

#[test]
fn wbf_follow_visit_and_view_rules() {
    assert!(pn_tex_wbf_follows(false, false, false, 0, 0));
    assert!(pn_tex_wbf_follows(false, true, true, 0, 5));
    assert!(pn_tex_wbf_follows(true, true, false, 10, 10));
    assert!(pn_tex_wbf_follows(true, true, false, 10, 12));
    assert!(!pn_tex_wbf_follows(true, true, false, 10, 9));
    assert!(!pn_tex_wbf_follows(true, true, true, 10, 12));
    assert!(!pn_tex_wbf_follows(true, true, false, 0, 12));
    assert!(!pn_tex_wbf_follows(true, false, false, 10, 12));

    assert!(pn_tex_wbf_visit(true, false));
    assert!(pn_tex_wbf_visit(true, true));
    assert!(pn_tex_wbf_visit(false, true));
    assert!(!pn_tex_wbf_visit(false, false));

    const RW: u32 = 1;
    const ATOMIC: u32 = 2;
    assert_eq!(pn_tex_wbf_view_of_binding(false, 0, RW), 0);
    assert_eq!(pn_tex_wbf_view_of_binding(false, RW, RW), 0);
    assert_eq!(
        pn_tex_wbf_view_of_binding(true, 0, RW),
        PN_TEX_VIEW_STORAGE | PN_TEX_VIEW_RO
    );
    assert_eq!(
        pn_tex_wbf_view_of_binding(true, ATOMIC, RW),
        PN_TEX_VIEW_STORAGE | PN_TEX_VIEW_RO
    );
    assert_eq!(
        pn_tex_wbf_view_of_binding(true, RW, RW),
        PN_TEX_VIEW_STORAGE
    );
    assert_eq!(
        pn_tex_wbf_view_of_binding(true, RW | ATOMIC, RW),
        PN_TEX_VIEW_STORAGE
    );

    assert!(!pn_tex_wbf_view_writes(0));
    assert!(!pn_tex_wbf_view_writes(PN_TEX_VIEW_RO));
    assert!(!pn_tex_wbf_view_writes(
        PN_TEX_VIEW_STORAGE | PN_TEX_VIEW_RO
    ));
    assert!(pn_tex_wbf_view_writes(PN_TEX_VIEW_STORAGE));
}

#[test]
fn tiled_wb_kind_layered_allows_arrays_and_cubemaps_only() {
    let base = PnTiledWbKindIn {
        track: true,
        has_mem: true,
        samples: 1,
        layers: 1,
        target: NVN_TEXTURE_TARGET_2D,
        im_w: 128,
        im_h: 128,
        desc_w: 128,
        desc_h: 128,
        fmt_kind: 0,
        bw: 1,
        bh: 1,
        bpb: 4,
        pgen_live_match: true,
        pool_flags: 0x24,
        ..Default::default()
    };
    assert!(tiled_wb_kind(&base));
    assert!(tiled_wb_kind_layered(&base));

    let two_d_multi = PnTiledWbKindIn { layers: 2, ..base };
    assert!(!tiled_wb_kind(&two_d_multi));
    assert!(!tiled_wb_kind_layered(&two_d_multi));

    let arr1 = PnTiledWbKindIn {
        target: NVN_TEXTURE_TARGET_2D_ARRAY,
        layers: 1,
        ..base
    };
    let arr6 = PnTiledWbKindIn { layers: 6, ..arr1 };
    let arr32 = PnTiledWbKindIn { layers: 32, ..arr1 };
    let arr33 = PnTiledWbKindIn { layers: 33, ..arr1 };
    let arr0 = PnTiledWbKindIn { layers: 0, ..arr1 };
    assert!(!tiled_wb_kind(&arr6));
    assert!(tiled_wb_kind_layered(&arr1));
    assert!(tiled_wb_kind_layered(&arr6));
    assert!(tiled_wb_kind_layered(&arr32));
    assert!(!tiled_wb_kind_layered(&arr33));
    assert!(!tiled_wb_kind_layered(&arr0));

    let cube6 = PnTiledWbKindIn {
        target: NVN_TEXTURE_TARGET_CUBEMAP,
        layers: 6,
        ..base
    };
    let cube33 = PnTiledWbKindIn {
        layers: 33,
        ..cube6
    };
    assert!(!tiled_wb_kind(&cube6));
    assert!(tiled_wb_kind_layered(&cube6));
    assert!(!tiled_wb_kind_layered(&cube33));

    let cube_arr = PnTiledWbKindIn {
        target: NVN_TEXTURE_TARGET_CUBEMAP_ARRAY,
        layers: 12,
        ..base
    };
    assert!(!tiled_wb_kind_layered(&cube_arr));

    for bad in [
        PnTiledWbKindIn {
            tex_flags: NVN_TEXTURE_FLAGS_COMPRESSIBLE,
            ..arr6
        },
        PnTiledWbKindIn {
            tex_flags: NVN_TEXTURE_FLAGS_IMAGE,
            ..arr6
        },
        PnTiledWbKindIn {
            tex_flags: NVN_TEXTURE_FLAGS_SPARSE,
            ..arr6
        },
        PnTiledWbKindIn {
            pool_sparse: true,
            ..arr6
        },
        PnTiledWbKindIn {
            pool_flags: NVN_MEMORY_POOL_FLAGS_VIRTUAL,
            ..arr6
        },
        PnTiledWbKindIn {
            pool_flags: NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS,
            ..arr6
        },
        PnTiledWbKindIn {
            pgen_live_match: false,
            ..arr6
        },
        PnTiledWbKindIn {
            is_bcn_nvn: true,
            ..arr6
        },
    ] {
        assert!(!tiled_wb_kind_layered(&bad), "must reject {bad:?}");
    }
}
