// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Stage-level descriptor reuse cache and push-descriptor diff state for the Vulkan replay.
//!
//! Each graphics stage keeps a 256-bucket x 4-way (1,024-slot) hash-indexed LRU table keyed by the
//! shader key, binding stamps, buffer/image/registry/sampler epochs (masked per stage so pure-buffer
//! stages ignore unrelated texture/registry/sampler churn), submission ID, pool flags, draw flags
//! (including resolution-scale support state), and the exact walked resource list.
//! `pass_id` is omitted because every `stage_writes` output for a cacheable stage is invariant
//! across render passes when those key fields match:
//! - Buffer descriptors (`ubo_desc` / `ssbo_desc`): depend on `mem_seg_gen`, `mem_sparse_gen`,
//!   `trk_epoch`, `ub_flush_epoch`, `submission_id` (scratch), and `invalidate_ub` range checks
//!   on deferred `OP_UPDATE_UB` writes (using `vka_tex_gw_other()` as `gw_seq`).
//!   Writable SSBOs are rejected by `is_stage_cacheable`.
//! - Support buffer (`VKA_R_SUPPORT`): depends on `alpha_on`, `alpha_ref_bits`, `submission_id`
//!   (scratch spans in `g_sm_ref` / `g_sm_rs`), and `rs_support` state (`vka_rs_q`,
//!   `st == 1 && R.on && R.rsc`, `g_rsx[st].tx`, `g_rsx[st].w == R.full_w && g_rsx[st].h == R.full_h`),
//!   all folded into `draw_flags`.
//! - Driver segments (`VKA_R_DRV`): depend on `s_ssbo`, `s_tex`, `s_push`, `base_instance`,
//!   `samples`, `pool_flags`, and `submission_id`.
//! - Image/sampler descriptors: the only pass-dependent path is `view_of` (`vka_tex.c`), which
//!   cuts mip levels and sets `t_fb_loop` when a non-storage `VKA_R_TEX`/`VKA_R_IMG` binding's
//!   `vka_img*` is in the open pass's feedback attachment list (`g_fb_im`). `rp_begin` / `rp_end`
//!   publish the open pass's `vka_img*` pointers via `pn_vkb_bind_reuse_set_fb_imgs` once per
//!   render pass. On cache miss/store, `stage_writes` captures each sampled binding's resolved
//!   `vka_img*` pointer (and buffer/unresolved flag) into a recording-thread scratch array with no
//!   extra `g_tmu` locks and passes it straight to `store_vk` (exact even when `same_shape` or
//!   `level_child` aliases multiple `t.serial` values onto one `vka_img*`). On cache hit, `lookup`
//!   checks those pointers against `fb_imgs[..fb_count]` with zero locks and zero C callbacks; a
//!   match increments `bypass` and returns `PN_VKB_LOOKUP_IN_PASS` without unpacking or overwriting
//!   the slot.
//! - Volatile resources (global memory maps/logs, shared spill, texel buffers, writable/atomic
//!   images, writable SSBOs, buffer textures) are rejected by `is_stage_cacheable`.
//!
//! `reset()` bumps a generation `epoch` in O(1), clearing slot epochs only on `u64` wrap.
//! A hit restores the stage's packed descriptor write entries without re-running `stage_writes`.
//! When every active stage of a push-descriptor draw hits and the `(layout, stage_entry_gens)`
//! tuple matches the previous push, `sets_push` skips both `push_diff` and
//! `vkCmdPushDescriptorSetKHR` in O(1).
//!
//! Only the single recording thread calls the `extern "C"` entry points, matching `g_w` and
//! `g_pd` in `vka_draw.c`.

use std::cell::UnsafeCell;
use std::ffi::c_char;

/// Vulkan descriptor constants verified against `vulkan_core.h` and `vka_bind.h` via `_Static_assert`.
const VK_STYPE_WRITE_DESC: u32 = 35;
const VK_DESC_SAMPLER: u8 = 0;
const VK_DESC_COMBINED_IMAGE_SAMPLER: u8 = 1;
const VK_DESC_SAMPLED_IMAGE: u8 = 2;
const VK_DESC_UNIFORM_TEXEL_BUFFER: u8 = 4;
const VK_DESC_STORAGE_TEXEL_BUFFER: u8 = 5;
const VK_DESC_UNIFORM_BUFFER: u8 = 6;
const VK_DESC_STORAGE_BUFFER: u8 = 7;
const VKA_R_BUF: u8 = 1;
const VKA_R_TEX: u8 = 5;
const VKA_R_IMG: u8 = 6;
const VKA_R_TBUF: u8 = 7;
const VKA_R_GMEM_MAP: u8 = 8;
const VKA_R_GMEM_LOG: u8 = 9;
const VKA_R_SHARED_SPILL: u8 = 10;
const DMSH_VK_BF_RW: u8 = 1;
const DMSH_VK_BF_ATOMIC: u8 = 2;

/// Matches `VkDescriptorBufferInfo` (`vulkan_core.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbVkBufInfo {
    pub buffer: u64,
    pub offset: u64,
    pub range: u64,
}

/// Matches `VkDescriptorImageInfo` (`vulkan_core.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbVkImgInfo {
    pub sampler: u64,
    pub image_view: u64,
    pub image_layout: u32,
    pub _pad: u32,
}

/// Matches `VkWriteDescriptorSet` (`vulkan_core.h`, 64-bit platforms).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnVkbVkWrite {
    pub s_type: u32,
    pub _pad: u32,
    pub p_next: u64,
    pub dst_set: u64,
    pub dst_binding: u32,
    pub dst_array_element: u32,
    pub descriptor_count: u32,
    pub descriptor_type: u32,
    pub p_image_info: *const PnVkbVkImgInfo,
    pub p_buffer_info: *const PnVkbVkBufInfo,
    pub p_texel_buffer_view: *const u64,
}

/// Returns `true` when `r` is a non-storage image/texture binding whose view `view_of` (`vka_tex.c`)
/// checks against the open pass's feedback attachment list (`g_fb_im`).
#[cfg(any(target_os = "android", test, feature = "c-host"))]
#[inline]
pub(crate) fn is_sampled_tex_res(r: &PnVkbStageRes) -> bool {
    matches!(
        r.desc,
        VK_DESC_COMBINED_IMAGE_SAMPLER | VK_DESC_SAMPLED_IMAGE
    ) && matches!(r.what, VKA_R_TEX | VKA_R_IMG)
        && r.tid > 0
}

#[inline]
pub(crate) fn writes_image(r: &PnVkbStageRes) -> bool {
    r.what == VKA_R_IMG && (r.flags & (DMSH_VK_BF_RW | DMSH_VK_BF_ATOMIC)) != 0
}

/// Returns `true` when every walked resource in a stage is safe to cache across draws.
///
/// Rejects raw global memory maps/logs, shared-memory spill buffers, texel buffers, writable
/// storage buffers (which record GPU-write tracking and shadow copy-backs per draw), and buffer
/// textures read/written as images.
pub fn is_stage_cacheable(res: &[PnVkbStageRes], is_buffer_tex: impl Fn(i32) -> bool) -> bool {
    for r in res {
        if matches!(
            r.what,
            VKA_R_GMEM_MAP | VKA_R_GMEM_LOG | VKA_R_SHARED_SPILL | VKA_R_TBUF
        ) {
            return false;
        }
        if matches!(
            r.desc,
            VK_DESC_UNIFORM_TEXEL_BUFFER | VK_DESC_STORAGE_TEXEL_BUFFER
        ) {
            return false;
        }
        if r.what == VKA_R_BUF && r.desc == VK_DESC_STORAGE_BUFFER && (r.flags & DMSH_VK_BF_RW) != 0
        {
            return false;
        }
        if writes_image(r) {
            return false;
        }
        if matches!(r.what, VKA_R_TEX | VKA_R_IMG) && r.tid > 0 && is_buffer_tex(r.tid) {
            return false;
        }
    }
    true
}

/// Packs one `VkWriteDescriptorSet` (and the payload its pointer references) into a [`PnVkbDescEntry`].
///
/// # Safety
/// Pointer fields on `w` must be null or valid for reads.
unsafe fn pack_one_vk(w: &PnVkbVkWrite, dim: u8) -> PnVkbDescEntry {
    // SAFETY: caller contract.
    unsafe {
        let mut e = PnVkbDescEntry {
            binding: w.dst_binding as u16,
            elem: w.dst_array_element as u16,
            desc_type: w.descriptor_type as u16,
            dim,
            ..Default::default()
        };
        if let Some(bi) = w.p_buffer_info.as_ref() {
            e.kind = PN_VKB_DESC_BUF;
            e.a = bi.buffer;
            e.b = bi.offset;
            e.c = bi.range;
        } else if let Some(ii) = w.p_image_info.as_ref() {
            e.kind = PN_VKB_DESC_IMG;
            e.a = ii.sampler;
            e.b = ii.image_view;
            e.c = u64::from(ii.image_layout);
        } else if let Some(bv) = w.p_texel_buffer_view.as_ref() {
            e.kind = PN_VKB_DESC_TBV;
            e.a = *bv;
        } else {
            e.kind = PN_VKB_DESC_NONE;
        }
        e
    }
}

/// Writes `entries` directly into the replay's `g_w` arrays starting at index `start`.
///
/// # Safety
/// All arrays must be valid for indices `start .. start + entries.len()`.
#[allow(clippy::too_many_arguments)]
unsafe fn unpack_to_vk(
    entries: &[PnVkbDescEntry],
    start: usize,
    w_arr: *mut PnVkbVkWrite,
    bi_arr: *mut PnVkbVkBufInfo,
    ii_arr: *mut PnVkbVkImgInfo,
    bv_arr: *mut u64,
    dim_arr: *mut u8,
) {
    // SAFETY: caller contract.
    unsafe {
        for (off, e) in entries.iter().enumerate() {
            let i = start + off;
            *dim_arr.add(i) = e.dim;
            let mut w = PnVkbVkWrite {
                s_type: VK_STYPE_WRITE_DESC,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: u32::from(e.binding),
                dst_array_element: u32::from(e.elem),
                descriptor_count: 1,
                descriptor_type: u32::from(e.desc_type),
                p_image_info: std::ptr::null(),
                p_buffer_info: std::ptr::null(),
                p_texel_buffer_view: std::ptr::null(),
            };
            match e.kind {
                PN_VKB_DESC_BUF => {
                    let p = bi_arr.add(i);
                    *p = PnVkbVkBufInfo {
                        buffer: e.a,
                        offset: e.b,
                        range: e.c,
                    };
                    w.p_buffer_info = p;
                }
                PN_VKB_DESC_IMG => {
                    let p = ii_arr.add(i);
                    *p = PnVkbVkImgInfo {
                        sampler: e.a,
                        image_view: e.b,
                        image_layout: e.c as u32,
                        _pad: 0,
                    };
                    w.p_image_info = p;
                }
                PN_VKB_DESC_TBV => {
                    let p = bv_arr.add(i);
                    *p = e.a;
                    w.p_texel_buffer_view = p;
                }
                _ => {}
            }
            *w_arr.add(i) = w;
        }
    }
}

/// Number of NVN shader stages tracked by the replay (`VKA_NSTAGE`).
pub const PN_VKB_REUSE_STAGES: usize = 8;
/// Hash buckets per stage (power of two).
pub const PN_VKB_REUSE_BUCKETS: usize = 256;
/// Ways per bucket (4-way LRU -> 1,024 slots per stage).
pub const PN_VKB_REUSE_WAYS: usize = 4;

const PN_VKB_REUSE_STAGE_SLOTS: usize = PN_VKB_REUSE_BUCKETS * PN_VKB_REUSE_WAYS;
const PN_VKB_REUSE_TOTAL_SLOTS: usize = PN_VKB_REUSE_STAGES * PN_VKB_REUSE_STAGE_SLOTS;

/// Maximum number of attachments in `vka_tex_feedback` (`g_fb_im[9]`).
pub const PN_VKB_REUSE_MAX_FB: usize = 9;
/// Maximum number of pre-collected sampled `vka_img*` pointers accepted per stage on `store_vk`.
pub const PN_VKB_REUSE_MAX_IMGS: usize = 256;

/// Return values for [`pn_vkb_bind_reuse_lookup_vk`].
pub const PN_VKB_LOOKUP_MISS: i32 = 0;
pub const PN_VKB_LOOKUP_HIT: i32 = 1;
pub const PN_VKB_LOOKUP_IN_PASS: i32 = -1;
pub const PN_VKB_LOOKUP_BYPASS: i32 = -2;

/// `PnVkbStageKey.draw_flags` bits.
pub const PN_VKB_DF_HAS_NULL: u32 = 1 << 0;
pub const PN_VKB_DF_ALPHA_TEST: u32 = 1 << 1;
/// Resolution-scale support state (`rs_support` in `vka_draw.c`).
pub const PN_VKB_DF_RS_TARGET: u32 = 1 << 2;
pub const PN_VKB_DF_RS_TX: u32 = 1 << 3;
pub const PN_VKB_DF_RS_SAME_SZ: u32 = 1 << 4;
pub const PN_VKB_DF_RS_Q_SHIFT: u32 = 8;

/// Payload kind stored in [`PnVkbDescEntry`].
pub const PN_VKB_DESC_BUF: u8 = 0;
pub const PN_VKB_DESC_IMG: u8 = 1;
pub const PN_VKB_DESC_TBV: u8 = 2;
pub const PN_VKB_DESC_NONE: u8 = 3;

/// Packed representation of one `VkWriteDescriptorSet` and its referenced info payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbDescEntry {
    /// `VkBuffer` (buf), `VkSampler` (img), or `VkBufferView` (tbv).
    pub a: u64,
    /// `offset` (buf), `VkImageView` (img), or `0` (tbv).
    pub b: u64,
    /// `range` (buf), `VkImageLayout` (img), or `0` (tbv).
    pub c: u64,
    pub binding: u16,
    pub elem: u16,
    pub desc_type: u16,
    /// One of `PN_VKB_DESC_*`.
    pub kind: u8,
    /// `DMSH_VK_DIM_*` shape for `set_no_nulls`.
    pub dim: u8,
}

impl PnVkbDescEntry {
    #[inline]
    fn meta_word(&self) -> u64 {
        u64::from(self.binding)
            | (u64::from(self.elem) << 16)
            | (u64::from(self.desc_type) << 32)
            | (1u64 << 48)
    }

    #[inline]
    fn payload_words(&self) -> [u64; 3] {
        if self.kind == PN_VKB_DESC_NONE {
            [1, 1, 1]
        } else {
            [self.a, self.b, self.c]
        }
    }
}

/// Snapshot of one walked `vka_res` entry (`vka_bind.h`). Layout matches C `vka_res` exactly.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbStageRes {
    pub what: u8,
    pub desc: u8,
    pub flags: u8,
    pub dim: u8,
    pub binding: u16,
    pub elem: u16,
    pub bank: i16,
    pub tid: i32,
    pub sid: i32,
    pub addr: u64,
    pub size: u64,
}

/// Cache key for one shader stage.
///
/// The C caller populates the shader, binding-stamp, buffer-epoch, submission, and draw-state
/// fields (including resolution-scale support flags in `draw_flags`); `pn_vkb_bind_reuse_lookup` /
/// `pn_vkb_bind_reuse_store` fill `image_epoch`, `reg_epoch`, and `samp_epoch` directly from the
/// Rust atomics so C makes no extra FFI calls per stage.
///
/// `pass_id` is intentionally omitted; `rp_begin`/`rp_end` register the open pass's `vka_img*`
/// pointers via `pn_vkb_bind_reuse_set_fb_imgs` and cache hits sampling any of them return
/// `PN_VKB_LOOKUP_IN_PASS` without locks or C callbacks.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbStageKey {
    pub shader_key: u64,
    pub s_ssbo: u64,
    pub s_tex: u64,
    pub s_push: u64,
    pub image_epoch: u64,
    pub reg_epoch: u64,
    pub samp_epoch: u64,
    pub mem_seg_gen: u64,
    pub mem_sparse_gen: u64,
    pub gw_seq: u64,
    pub trk_epoch: u64,
    pub ub_flush_epoch: u64,
    pub submission_id: u64,
    pub draw_flags: u32,
    pub alpha_ref_bits: u32,
    pub base_instance: u32,
    pub samples: u32,
    pub pool_flags: u32,
    pub res_count: u32,
}

#[inline]
fn hash_mix(mut h: u64, x: u64) -> u64 {
    h ^= x.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h = h.rotate_left(27).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h
}

/// Single-pass stage descriptor scan returning `(has_tex_or_img, has_sampler, has_sampled_tex)`,
/// or `None` when any resource is volatile/side-effecting and must bypass the cache.
#[inline]
fn stage_scan(res: &[PnVkbStageRes]) -> Option<u8> {
    let mut flags = 0u8;
    for r in res {
        if matches!(
            r.what,
            VKA_R_GMEM_MAP | VKA_R_GMEM_LOG | VKA_R_SHARED_SPILL | VKA_R_TBUF
        ) {
            return None;
        }
        if matches!(
            r.desc,
            VK_DESC_UNIFORM_TEXEL_BUFFER | VK_DESC_STORAGE_TEXEL_BUFFER
        ) {
            return None;
        }
        if r.what == VKA_R_BUF && r.desc == VK_DESC_STORAGE_BUFFER && (r.flags & DMSH_VK_BF_RW) != 0
        {
            return None;
        }
        if writes_image(r) {
            return None;
        }
        if matches!(r.what, VKA_R_TEX | VKA_R_IMG) && r.desc != VK_DESC_SAMPLER {
            flags |= 1;
            if matches!(
                r.desc,
                VK_DESC_COMBINED_IMAGE_SAMPLER | VK_DESC_SAMPLED_IMAGE
            ) && r.tid > 0
            {
                flags |= 4;
            }
        }
        if matches!(r.desc, VK_DESC_COMBINED_IMAGE_SAMPLER | VK_DESC_SAMPLER) && r.what != 0 {
            flags |= 2;
        }
    }
    Some(flags)
}

#[inline]
fn mask_key_epochs(flags: u8, key: &mut PnVkbStageKey) {
    if (flags & 1) == 0 {
        key.image_epoch = 0;
        key.reg_epoch = 0;
    }
    if (flags & 2) == 0 {
        key.samp_epoch = 0;
    }
}

/// Zeroes host texture/registry/sampler epoch fields that `res` cannot depend on so unrelated
/// texture-pool writes do not invalidate pure-buffer (or image-only / sampler-only) stages.
///
/// Must be called on a local key copy before [`bucket_index`], slot comparison, and slot storage
/// in both lookup and store so they always agree (keeping the caller's unmasked snapshot intact
/// for TOCTOU checks in `store*`).
#[inline]
fn stage_binding_epochs(res: &[PnVkbStageRes], key: &mut PnVkbStageKey) {
    let mut has_tex_or_img = false;
    let mut has_sampler = false;
    for r in res {
        if matches!(r.what, VKA_R_TEX | VKA_R_IMG | VKA_R_TBUF) && r.desc != VK_DESC_SAMPLER {
            has_tex_or_img = true;
        }
        if matches!(r.desc, VK_DESC_COMBINED_IMAGE_SAMPLER | VK_DESC_SAMPLER) && r.what != 0 {
            has_sampler = true;
        }
        if has_tex_or_img && has_sampler {
            return;
        }
    }
    if !has_tex_or_img {
        key.image_epoch = 0;
        key.reg_epoch = 0;
    }
    if !has_sampler {
        key.samp_epoch = 0;
    }
}

/// Maps `(key, res)` to one of [`PN_VKB_REUSE_BUCKETS`] buckets in bounded O(1) time.
#[inline]
fn bucket_index(key: &PnVkbStageKey, res: &[PnVkbStageRes]) -> usize {
    let mut h = hash_mix(key.shader_key, key.s_ssbo);
    h = hash_mix(h, key.s_tex);
    h = hash_mix(h, key.s_push);
    h = hash_mix(
        h,
        (u64::from(key.base_instance) << 32) | u64::from(key.samples),
    );
    h = hash_mix(
        h,
        (u64::from(key.draw_flags) << 32) | u64::from(key.res_count),
    );
    let n = res.len();
    if n > 0 {
        let step = n.div_ceil(8);
        let mut i = 0;
        while i < n {
            let r = &res[i];
            let id = r.addr
                ^ (u64::from(r.tid as u32) << 32)
                ^ u64::from(r.sid as u32)
                ^ (u64::from(r.binding) << 16);
            h = hash_mix(h, id);
            i += step;
        }
    }
    h ^= h >> 32;
    (h as usize) & (PN_VKB_REUSE_BUCKETS - 1)
}

/// Maxwell hardware uniform buffer limit, matching `pn_rg_ub_bind_size` in `rt-rendergraph`.
const MAXWELL_UB_MAX: u64 = 65536;

/// 64 KiB page index for O(1) `invalidate_ub` lookups (avoids scanning all 1,024 slots/stage).
const UB_PAGE_SHIFT: u32 = 16;
const UB_PAGE_BUCKETS: usize = 512;
const UB_MAX_INDEXED_PAGES: u64 = 4;
const UB_MAX_SCAN_PAGES: u64 = 16;

#[inline]
fn ub_page_bucket(page: u64) -> usize {
    ((page ^ (page >> 11) ^ (page >> 22)) as usize) & (UB_PAGE_BUCKETS - 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LiveSlotRef {
    slot_idx: u32,
    entry_gen: u64,
}

#[derive(Default)]
struct LiveList {
    epoch: u64,
    next_prune_at: usize,
    slots: Vec<LiveSlotRef>,
}

impl LiveList {
    const INITIAL_PRUNE_AT: usize = 16;

    const fn new() -> Self {
        Self {
            epoch: 0,
            next_prune_at: Self::INITIAL_PRUNE_AT,
            slots: Vec::new(),
        }
    }

    #[inline]
    fn ensure_epoch(&mut self, cur: u64) {
        if self.epoch != cur {
            self.slots.clear();
            self.epoch = cur;
            self.next_prune_at = Self::INITIAL_PRUNE_AT;
        }
    }

    #[inline]
    fn insert_unique(&mut self, cur: u64, slot_idx: u32, entry_gen: u64, slots: &[StageSlot]) {
        self.ensure_epoch(cur);
        if self.next_prune_at == 0 {
            self.next_prune_at = Self::INITIAL_PRUNE_AT;
        }
        if self.slots.len() >= self.next_prune_at {
            let mut i = 0;
            while i < self.slots.len() {
                let rec = self.slots[i];
                let s = &slots[rec.slot_idx as usize];
                if s.epoch != cur || s.entry_gen != rec.entry_gen || s.buf_ranges.is_empty() {
                    self.slots.swap_remove(i);
                } else {
                    i += 1;
                }
            }
            self.next_prune_at = self
                .slots
                .len()
                .saturating_mul(2)
                .max(Self::INITIAL_PRUNE_AT);
        }
        self.slots.push(LiveSlotRef {
            slot_idx,
            entry_gen,
        });
    }

    #[inline]
    fn remove(&mut self, cur: u64, slot_idx: u32) {
        if self.epoch != cur {
            return;
        }
        if let Some(pos) = self.slots.iter().position(|r| r.slot_idx == slot_idx) {
            self.slots.swap_remove(pos);
        }
    }
}

enum BufSpan {
    Empty,
    Pages(u64, u64),
    Wide,
    UnsizedSsbo,
}

#[inline]
fn buf_range_span(br: &BufRange) -> BufSpan {
    if br.unsized_ssbo {
        return BufSpan::UnsizedSsbo;
    }
    let hi = if br.unsized_ub {
        br.lo.saturating_add(br.len.max(MAXWELL_UB_MAX))
    } else if br.len == 0 {
        u64::MAX
    } else {
        br.lo.saturating_add(br.len)
    };
    if br.lo >= hi {
        return BufSpan::Empty;
    }
    let p0 = br.lo >> UB_PAGE_SHIFT;
    let p1 = (hi - 1) >> UB_PAGE_SHIFT;
    if p1 - p0 < UB_MAX_INDEXED_PAGES {
        BufSpan::Pages(p0, p1)
    } else {
        BufSpan::Wide
    }
}

#[inline]
fn buf_ranges_overlap(ranges: &[BufRange], dst: u64, end: u64, expand_ub: u64) -> bool {
    ranges.iter().any(|br| {
        let len = if br.unsized_ub {
            br.len.max(expand_ub)
        } else if br.len == 0 {
            u64::MAX
        } else {
            br.len
        };
        let hi = br.lo.saturating_add(len);
        br.lo < end && dst < hi
    })
}

#[allow(clippy::too_many_arguments)]
fn index_slot(
    page_buckets: &mut [LiveList],
    wide_bufs: &mut LiveList,
    unsized_ub_slots: &mut LiveList,
    unsized_ssbo_slots: &mut LiveList,
    slots: &[StageSlot],
    cur: u64,
    slot_idx: u32,
    entry_gen: u64,
    ranges: &[BufRange],
) {
    let mut need_wide = false;
    let mut need_unsized = false;
    let mut need_unsized_ssbo = false;
    let mut seen_small = [usize::MAX; 8];
    let mut seen_n = 0usize;
    for br in ranges {
        if br.unsized_ub {
            need_unsized = true;
        }
        match buf_range_span(br) {
            BufSpan::Empty => {}
            BufSpan::Pages(p0, p1) => {
                for p in p0..=p1 {
                    let bi = ub_page_bucket(p);
                    if seen_small[..seen_n].contains(&bi) {
                        continue;
                    }
                    if seen_n < seen_small.len() {
                        seen_small[seen_n] = bi;
                        seen_n += 1;
                    } else {
                        let list = &page_buckets[bi];
                        if list.epoch == cur
                            && list
                                .slots
                                .iter()
                                .any(|r| r.slot_idx == slot_idx && r.entry_gen == entry_gen)
                        {
                            continue;
                        }
                    }
                    page_buckets[bi].insert_unique(cur, slot_idx, entry_gen, slots);
                }
            }
            BufSpan::Wide => need_wide = true,
            BufSpan::UnsizedSsbo => need_unsized_ssbo = true,
        }
    }
    if need_wide {
        wide_bufs.insert_unique(cur, slot_idx, entry_gen, slots);
    }
    if need_unsized {
        unsized_ub_slots.insert_unique(cur, slot_idx, entry_gen, slots);
    }
    if need_unsized_ssbo {
        unsized_ssbo_slots.insert_unique(cur, slot_idx, entry_gen, slots);
    }
}

fn unindex_slot(
    page_buckets: &mut [LiveList],
    wide_bufs: &mut LiveList,
    unsized_ub_slots: &mut LiveList,
    unsized_ssbo_slots: &mut LiveList,
    cur: u64,
    slot_idx: u32,
    ranges: &[BufRange],
) {
    let mut had_wide = false;
    let mut had_unsized = false;
    let mut had_unsized_ssbo = false;
    for br in ranges {
        if br.unsized_ub {
            had_unsized = true;
        }
        match buf_range_span(br) {
            BufSpan::Empty => {}
            BufSpan::Pages(p0, p1) => {
                for p in p0..=p1 {
                    page_buckets[ub_page_bucket(p)].remove(cur, slot_idx);
                }
            }
            BufSpan::Wide => had_wide = true,
            BufSpan::UnsizedSsbo => had_unsized_ssbo = true,
        }
    }
    if had_wide {
        wide_bufs.remove(cur, slot_idx);
    }
    if had_unsized {
        unsized_ub_slots.remove(cur, slot_idx);
    }
    if had_unsized_ssbo {
        unsized_ssbo_slots.remove(cur, slot_idx);
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_live_list(
    list: &mut LiveList,
    slots: &mut [StageSlot],
    push_gfx: &mut PushState,
    stage_buf_count: &mut [u32; PN_VKB_REUSE_STAGES],
    stage_has_buf: &mut u8,
    cur: u64,
    dst: u64,
    end: u64,
    expand_ub: u64,
) {
    if list.epoch != cur || list.slots.is_empty() {
        return;
    }
    let mut i = 0;
    while i < list.slots.len() {
        let rec = list.slots[i];
        let slot = &mut slots[rec.slot_idx as usize];
        if slot.epoch != cur || slot.entry_gen != rec.entry_gen || slot.buf_ranges.is_empty() {
            list.slots.swap_remove(i);
            continue;
        }
        if buf_ranges_overlap(&slot.buf_ranges, dst, end, expand_ub) {
            let old_gen = slot.entry_gen;
            slot.epoch = 0;
            slot.entry_gen = 0;
            let st = rec.slot_idx as usize / PN_VKB_REUSE_STAGE_SLOTS;
            let cnt = &mut stage_buf_count[st];
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                *stage_has_buf &= !(1u8 << st);
            }
            if push_gfx.fast_valid && push_gfx.fast_gens[st] == old_gen {
                push_gfx.invalidate();
            }
            list.slots.swap_remove(i);
            continue;
        }
        i += 1;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BufRange {
    lo: u64,
    len: u64,
    /// When `true`, `len` is a lower bound and `invalidate_ub` expands it with `ub_range`
    /// capped at `MAXWELL_UB_MAX` (or `u64::MAX` when `ub_range == 0`).
    unsized_ub: bool,
    /// When `true`, this is an unsized read-only SSBO (`r.desc == VK_DESC_STORAGE_BUFFER && r.size == 0`)
    /// with a zero or multi-page descriptor range that must not flood `wide_bufs`.
    unsized_ssbo: bool,
}

fn collect_buf_ranges(res: &[PnVkbStageRes], entries: &[PnVkbDescEntry], out: &mut Vec<BufRange>) {
    out.clear();
    const MAX_INDEXED_SSBO: u64 = UB_MAX_INDEXED_PAGES << UB_PAGE_SHIFT;
    let mut e_hint = 0usize;
    for r in res {
        if r.what != VKA_R_BUF {
            e_hint = e_hint.saturating_add(1).min(entries.len());
            continue;
        }
        let matched_c = if let Some(e) = entries
            .get(e_hint)
            .filter(|e| e.kind == PN_VKB_DESC_BUF && e.binding == r.binding && e.elem == r.elem)
        {
            e_hint += 1;
            Some(e.c)
        } else {
            entries
                .iter()
                .enumerate()
                .find(|(_, e)| {
                    e.kind == PN_VKB_DESC_BUF && e.binding == r.binding && e.elem == r.elem
                })
                .map(|(idx, e)| {
                    e_hint = idx + 1;
                    e.c
                })
        };
        let (len, unsized_ub, unsized_ssbo) =
            match (r.desc == VK_DESC_UNIFORM_BUFFER, r.size == 0, matched_c) {
                // Unsized UBO: expand at invalidation time with max(e.c, ub_range).
                (true, true, c) => (c.unwrap_or(0), true, false),
                // Sized UBO: cover declared size and descriptor range (handles ub_round expansion).
                (true, false, Some(c)) => (r.size.max(c), false, false),
                (true, false, None) => (r.size.saturating_add(255) & !255, false, false),
                // Unsized read-only SSBO: index small descriptor ranges in page buckets; route
                // zero or wide/multi-MiB `bi->range` (SBUF_UBO) to `unsized_ssbo_slots` instead of `wide_bufs`.
                (false, true, Some(c)) if c > 0 && c <= MAX_INDEXED_SSBO => (c, false, false),
                (false, true, Some(c)) if c > 0 => (c, false, true),
                (false, true, _) => (0, false, true),
                // Sized read-only SSBO: bound by declared `r.size` rather than the descriptor range
                // (`DM_VK_SB_UNBOUNDED=1` expands `e.c` to `V.sb_range` which floods `wide_bufs`).
                // Overlapping inline UB updates already trip `ub_hazard` (`vka_draw.c:2520`) and bump
                // `g_ub_flush_epoch` (part of `PnVkbStageKey`).
                (false, false, _) => (r.size, false, false),
            };
        out.push(BufRange {
            lo: r.addr,
            len,
            unsized_ub,
            unsized_ssbo,
        });
    }
}

#[derive(Default)]
struct StageSlot {
    epoch: u64,
    entry_gen: u64,
    last_use: u64,
    key: PnVkbStageKey,
    res: Vec<PnVkbStageRes>,
    entries: Vec<PnVkbDescEntry>,
    /// Mapped `vka_img*` pointers (as `u64`) for non-storage sampled bindings in `res`.
    tex_imgs: Vec<u64>,
    /// Conservative buffer ranges for `VKA_R_BUF` entries (UBOs and read-only SSBOs).
    buf_ranges: Vec<BufRange>,
}

#[derive(Default)]
struct PushState {
    layout: u64,
    count: usize,
    words: Vec<[u64; 4]>,
    fast_valid: bool,
    fast_layout: u64,
    fast_gens: [u64; PN_VKB_REUSE_STAGES],
}

impl PushState {
    fn invalidate(&mut self) {
        self.count = 0;
        self.fast_valid = false;
    }

    fn clear_fast(&mut self) {
        self.fast_valid = false;
    }
}

/// Statistics snapshot for logging and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BindReuseStats {
    pub hits: u64,
    pub misses: u64,
    pub bypass: u64,
    pub evicts: u64,
    pub fast_push_skips: u64,
    pub push_skip_all: u64,
    pub push_push_all: u64,
    pub push_delta_w: u64,
    pub push_delta_all: u64,
    pub push_skip_win: u64,
    pub push_push_win: u64,
}

/// Result of looking up a stage entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LookupOutcome {
    Hit(usize, u64),
    Miss,
    InPassBypass,
    Bypass,
}

const SHADER_BYPASS_BUCKETS: usize = 256;
const SHADER_BYPASS_WAYS: usize = 2;
const SHADER_BYPASS_MIN_MISSES: u32 = 32;

/// Fixed-size 2-way associative (512-slot) hit/miss tracker that skips high-churn shaders (<20% hit rate).
#[derive(Clone, Copy, Debug, Default)]
struct ShaderStat {
    key: u64,
    hits: u32,
    misses: u32,
}

impl ShaderStat {
    const fn empty() -> Self {
        Self {
            key: 0,
            hits: 0,
            misses: 0,
        }
    }

    #[inline]
    fn bypassed(&self, key: u64) -> bool {
        self.key == key
            && self.misses >= SHADER_BYPASS_MIN_MISSES
            && self.hits.saturating_mul(4) < self.misses
    }

    #[inline]
    fn note(&mut self, key: u64, hit: bool) {
        if self.key != key {
            self.key = key;
            self.hits = 0;
            self.misses = 0;
        }
        if hit {
            self.hits = self.hits.saturating_add(1);
        } else {
            self.misses = self.misses.saturating_add(1);
        }
    }
}

#[inline]
fn shader_stat_slot(shader_key: u64) -> usize {
    let h = shader_key.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    ((h >> 32) as usize) & (SHADER_BYPASS_BUCKETS - 1)
}

#[inline]
fn shader_bucket_bypassed(bucket: &[ShaderStat; SHADER_BYPASS_WAYS], key: u64) -> bool {
    bucket.iter().any(|s| s.bypassed(key))
}

#[inline]
fn shader_bucket_note(bucket: &mut [ShaderStat; SHADER_BYPASS_WAYS], key: u64, hit: bool) {
    if let Some(s) = bucket.iter_mut().find(|s| s.key == key) {
        s.note(key, hit);
        return;
    }
    if let Some(s) = bucket.iter_mut().find(|s| s.hits == 0 && s.misses == 0) {
        s.note(key, hit);
        return;
    }
    let victim = if bucket[0].hits.saturating_add(bucket[0].misses)
        <= bucket[1].hits.saturating_add(bucket[1].misses)
    {
        0
    } else {
        1
    };
    bucket[victim].note(key, hit);
}

/// Per-stage descriptor reuse cache paired with last-pushed descriptor state.
pub struct BindReuseCache {
    /// Lazily allocated flat `[stage][bucket][way]` table (`PN_VKB_REUSE_TOTAL_SLOTS` entries) so
    /// `const fn new()` stays tiny in `.bss` and never puts the full table on the stack.
    slots: Vec<StageSlot>,
    push: [PushState; 2],
    /// Lazily allocated 2-way associative (256x2 = 512 slots) per-`shader_key` hit/miss tracker.
    shader_stats: Vec<[ShaderStat; SHADER_BYPASS_WAYS]>,
    /// Open render pass's attachment `vka_img*` pointers (from `rp_begin` / cleared in `rp_end`).
    fb_imgs: [u64; PN_VKB_REUSE_MAX_FB],
    fb_count: usize,
    /// Reusable scratch buffer for `store_with_imgs` so pass-cut entries are rejected before any
    /// slot is touched or evicted (zero heap allocation once warmed).
    scratch_imgs: Vec<u64>,
    /// Lazily allocated 64 KiB page-bucket index for O(1) `invalidate_ub`.
    page_buckets: Vec<LiveList>,
    /// Live slots with buffer ranges spanning > `UB_MAX_INDEXED_PAGES` (or fail-closed `len == 0`).
    wide_bufs: LiveList,
    /// Live slots containing `unsized_ub` ranges (consulted only when `ub_range == 0`).
    unsized_ub_slots: LiveList,
    /// Live slots containing unsized read-only SSBO ranges (`r.size == 0`, zero or wide `bi->range`).
    unsized_ssbo_slots: LiveList,
    /// Exact count of live buffer-bearing slots per stage (keeps `stage_has_buf` O(1)).
    stage_buf_count: [u32; PN_VKB_REUSE_STAGES],
    /// Bitmask of stages that hold at least one live slot with `buf_ranges`.
    stage_has_buf: u8,
    /// Generation stamp; `0` means no store/reset has occurred yet (keeps static instance in `.bss`).
    epoch: u64,
    tick: u64,
    next_gen: u64,
    stats: BindReuseStats,
}

impl Default for BindReuseCache {
    fn default() -> Self {
        Self::new()
    }
}

impl BindReuseCache {
    pub const fn new() -> Self {
        const EMPTY_PUSH: PushState = PushState {
            layout: 0,
            count: 0,
            words: Vec::new(),
            fast_valid: false,
            fast_layout: 0,
            fast_gens: [0; PN_VKB_REUSE_STAGES],
        };
        Self {
            slots: Vec::new(),
            push: [EMPTY_PUSH; 2],
            shader_stats: Vec::new(),
            fb_imgs: [0; PN_VKB_REUSE_MAX_FB],
            fb_count: 0,
            scratch_imgs: Vec::new(),
            page_buckets: Vec::new(),
            wide_bufs: LiveList::new(),
            unsized_ub_slots: LiveList::new(),
            unsized_ssbo_slots: LiveList::new(),
            stage_buf_count: [0; PN_VKB_REUSE_STAGES],
            stage_has_buf: 0,
            epoch: 0,
            tick: 0,
            next_gen: 1,
            stats: BindReuseStats {
                hits: 0,
                misses: 0,
                bypass: 0,
                evicts: 0,
                fast_push_skips: 0,
                push_skip_all: 0,
                push_push_all: 0,
                push_delta_w: 0,
                push_delta_all: 0,
                push_skip_win: 0,
                push_push_win: 0,
            },
        }
    }

    #[inline]
    fn ensure_shader_stats(&mut self) {
        if self.shader_stats.is_empty() {
            self.shader_stats.resize(
                SHADER_BYPASS_BUCKETS,
                [ShaderStat::empty(); SHADER_BYPASS_WAYS],
            );
        }
    }

    #[inline]
    fn is_shader_bypassed(&self, shader_key: u64) -> bool {
        if self.shader_stats.is_empty() {
            return false;
        }
        shader_bucket_bypassed(&self.shader_stats[shader_stat_slot(shader_key)], shader_key)
    }

    #[inline]
    fn bucket_range(stage: usize, bucket: usize) -> std::ops::Range<usize> {
        let base = (stage * PN_VKB_REUSE_BUCKETS + bucket) * PN_VKB_REUSE_WAYS;
        base..base + PN_VKB_REUSE_WAYS
    }

    #[inline]
    fn ensure_slots(&mut self) {
        if self.slots.is_empty() {
            self.slots
                .resize_with(PN_VKB_REUSE_TOTAL_SLOTS, StageSlot::default);
        }
        if self.page_buckets.is_empty() {
            self.page_buckets
                .resize_with(UB_PAGE_BUCKETS, LiveList::default);
        }
    }

    /// Sets the open render pass's attachment `vka_img*` pointers (`count == 0` outside a pass).
    pub fn set_fb_imgs(&mut self, imgs: &[u64]) {
        let mut n = 0usize;
        for &p in imgs {
            if p == 0 {
                continue;
            }
            if n >= PN_VKB_REUSE_MAX_FB {
                break;
            }
            self.fb_imgs[n] = p;
            n += 1;
        }
        self.fb_count = n;
    }

    #[inline]
    fn slot_hits_fb(fb_imgs: &[u64], tex_imgs: &[u64]) -> bool {
        for &img in tex_imgs {
            if fb_imgs.contains(&img) {
                return true;
            }
        }
        false
    }

    /// Invalidates all stage cache entries in O(1) via generation bump (clearing only on `u64`
    /// wrap) and resets push-descriptor fast-skip state (submission reset).
    pub fn reset(&mut self) {
        if let Some(next) = self.epoch.checked_add(1) {
            self.epoch = next;
        } else {
            self.epoch = 1;
            for slot in &mut self.slots {
                slot.epoch = 0;
                slot.entry_gen = 0;
            }
            for b in &mut self.page_buckets {
                b.epoch = 0;
                b.slots.clear();
            }
            self.wide_bufs.epoch = 0;
            self.wide_bufs.slots.clear();
            self.wide_bufs.next_prune_at = LiveList::INITIAL_PRUNE_AT;
            self.unsized_ub_slots.epoch = 0;
            self.unsized_ub_slots.slots.clear();
            self.unsized_ub_slots.next_prune_at = LiveList::INITIAL_PRUNE_AT;
            self.unsized_ssbo_slots.epoch = 0;
            self.unsized_ssbo_slots.slots.clear();
            self.unsized_ssbo_slots.next_prune_at = LiveList::INITIAL_PRUNE_AT;
        }
        self.stage_buf_count = [0; PN_VKB_REUSE_STAGES];
        self.stage_has_buf = 0;
        self.fb_count = 0;
        // Retain per-shader hit/miss history across submissions so high-churn shaders stay
        // bypassed; halve counters once saturated so changing scenes can recover.
        for bucket in &mut self.shader_stats {
            for s in bucket {
                if s.hits.saturating_add(s.misses) >= 1024 {
                    s.hits >>= 1;
                    s.misses >>= 1;
                }
            }
        }
        self.invalidate_push(-1);
    }

    /// Invalidates every live stage cache slot whose UBO or read-only SSBO range overlaps
    /// `[dst, dst + size)`, and clears graphics fast-push state if an active stage slot was
    /// invalidated. Uses the 64 KiB page-bucket index so typical `OP_UPDATE_UB` calls avoid
    /// scanning all stages x 1,024 slots.
    pub fn invalidate_ub(&mut self, dst: u64, size: u64, ub_range: u64) {
        if size == 0
            || dst == u64::MAX
            || self.epoch == 0
            || self.stage_has_buf == 0
            || self.slots.is_empty()
        {
            return;
        }
        let end = dst.saturating_add(size);
        let cur = self.epoch;
        let expand_ub = if ub_range > 0 {
            ub_range.min(MAXWELL_UB_MAX)
        } else {
            u64::MAX
        };
        let q0 = dst >> UB_PAGE_SHIFT;
        let q1 = (end - 1) >> UB_PAGE_SHIFT;
        if q0 == q1 {
            scan_live_list(
                &mut self.page_buckets[ub_page_bucket(q0)],
                &mut self.slots,
                &mut self.push[0],
                &mut self.stage_buf_count,
                &mut self.stage_has_buf,
                cur,
                dst,
                end,
                expand_ub,
            );
        } else if q1 - q0 < UB_MAX_SCAN_PAGES {
            let mut visited = [0u64; UB_PAGE_BUCKETS / 64];
            for p in q0..=q1 {
                let bi = ub_page_bucket(p);
                let word = &mut visited[bi / 64];
                let bit = 1u64 << (bi % 64);
                if (*word & bit) != 0 {
                    continue;
                }
                *word |= bit;
                scan_live_list(
                    &mut self.page_buckets[bi],
                    &mut self.slots,
                    &mut self.push[0],
                    &mut self.stage_buf_count,
                    &mut self.stage_has_buf,
                    cur,
                    dst,
                    end,
                    expand_ub,
                );
            }
        } else {
            for b in &mut self.page_buckets {
                scan_live_list(
                    b,
                    &mut self.slots,
                    &mut self.push[0],
                    &mut self.stage_buf_count,
                    &mut self.stage_has_buf,
                    cur,
                    dst,
                    end,
                    expand_ub,
                );
            }
        }
        scan_live_list(
            &mut self.wide_bufs,
            &mut self.slots,
            &mut self.push[0],
            &mut self.stage_buf_count,
            &mut self.stage_has_buf,
            cur,
            dst,
            end,
            expand_ub,
        );
        if ub_range == 0 {
            scan_live_list(
                &mut self.unsized_ub_slots,
                &mut self.slots,
                &mut self.push[0],
                &mut self.stage_buf_count,
                &mut self.stage_has_buf,
                cur,
                dst,
                end,
                expand_ub,
            );
            scan_live_list(
                &mut self.unsized_ssbo_slots,
                &mut self.slots,
                &mut self.push[0],
                &mut self.stage_buf_count,
                &mut self.stage_has_buf,
                cur,
                dst,
                end,
                expand_ub,
            );
        }
    }

    /// Invalidates last-pushed descriptor state (`-1` = both, `0` = graphics, `1` = compute).
    pub fn invalidate_push(&mut self, which: i32) {
        if which <= 0 {
            self.push[0].invalidate();
        }
        if which < 0 || which == 1 {
            self.push[1].invalidate();
        }
    }

    pub fn note_bypass(&mut self) {
        self.stats.bypass += 1;
    }

    pub fn stats(&self) -> BindReuseStats {
        self.stats
    }

    /// Looks up `stage` by exact (epoch-masked) `key` and `res` list within its hashed bucket.
    /// When `enabled` is `false` or a sampled image overlaps `fb_imgs`, records a bypass and
    /// returns `None`.
    pub fn lookup(
        &mut self,
        enabled: bool,
        stage: usize,
        key: &PnVkbStageKey,
        res: &[PnVkbStageRes],
        out: &mut [PnVkbDescEntry],
    ) -> Option<(usize, u64)> {
        match self.lookup_with(enabled, stage, key, res, out.len(), |entries| {
            out[..entries.len()].copy_from_slice(entries);
        }) {
            LookupOutcome::Hit(n, entry_gen) => Some((n, entry_gen)),
            LookupOutcome::Miss | LookupOutcome::InPassBypass | LookupOutcome::Bypass => None,
        }
    }

    /// Looks up `stage` in its hashed bucket and invokes `on_hit` directly on the slot's
    /// entries slice, avoiding an intermediate copy on hot Vulkan hits.
    fn lookup_with(
        &mut self,
        enabled: bool,
        stage: usize,
        key: &PnVkbStageKey,
        res: &[PnVkbStageRes],
        out_cap: usize,
        on_hit: impl FnOnce(&[PnVkbDescEntry]),
    ) -> LookupOutcome {
        if !enabled || stage >= PN_VKB_REUSE_STAGES {
            self.stats.bypass += 1;
            return LookupOutcome::Bypass;
        }
        let stat_idx = shader_stat_slot(key.shader_key);
        if !self.shader_stats.is_empty()
            && shader_bucket_bypassed(&self.shader_stats[stat_idx], key.shader_key)
        {
            self.stats.bypass += 1;
            return LookupOutcome::Bypass;
        }
        let Some(sflags) = stage_scan(res) else {
            self.stats.bypass += 1;
            return LookupOutcome::Bypass;
        };
        if self.shader_stats.is_empty() {
            self.ensure_shader_stats();
        }
        let cur = self.epoch;
        if cur == 0 || self.slots.is_empty() {
            shader_bucket_note(&mut self.shader_stats[stat_idx], key.shader_key, false);
            self.stats.misses += 1;
            return LookupOutcome::Miss;
        }
        let mut masked_key = *key;
        mask_key_epochs(sflags, &mut masked_key);
        let bucket = bucket_index(&masked_key, res);
        let range = Self::bucket_range(stage, bucket);
        let fb_count = self.fb_count;
        let fb = &self.fb_imgs[..fb_count];
        for slot in &mut self.slots[range] {
            if slot.epoch == cur && slot.key == masked_key && slot.res.as_slice() == res {
                if fb_count > 0 && Self::slot_hits_fb(fb, &slot.tex_imgs) {
                    self.stats.bypass += 1;
                    return LookupOutcome::InPassBypass;
                }
                let n = slot.entries.len();
                if n > out_cap {
                    shader_bucket_note(&mut self.shader_stats[stat_idx], key.shader_key, false);
                    self.stats.misses += 1;
                    return LookupOutcome::Miss;
                }
                on_hit(&slot.entries);
                self.tick = self.tick.wrapping_add(1);
                slot.last_use = self.tick;
                shader_bucket_note(&mut self.shader_stats[stat_idx], key.shader_key, true);
                self.stats.hits += 1;
                return LookupOutcome::Hit(n, slot.entry_gen);
            }
        }
        shader_bucket_note(&mut self.shader_stats[stat_idx], key.shader_key, false);
        self.stats.misses += 1;
        LookupOutcome::Miss
    }

    /// Stores only if the host epoch fields that `res` depends on still equal `now_epochs`.
    pub fn store_if_epochs_unchanged(
        &mut self,
        stage: usize,
        key: &PnVkbStageKey,
        now_epochs: (u64, u64, u64),
        res: &[PnVkbStageRes],
        entries: &[PnVkbDescEntry],
    ) -> u64 {
        if !stage_epochs_match(res, key, now_epochs) {
            return 0;
        }
        self.store(stage, key, res, entries)
    }

    /// Inserts or replaces a stage entry using bucket LRU replacement and returns its entry
    /// generation. Reuses existing slot `Vec` capacities in place (zero allocation once warmed).
    pub fn store(
        &mut self,
        stage: usize,
        key: &PnVkbStageKey,
        res: &[PnVkbStageRes],
        entries: &[PnVkbDescEntry],
    ) -> u64 {
        self.store_with_imgs(stage, key, res, entries, |out| out.clear())
    }

    /// Stores a stage entry using pre-collected sampled `vka_img*` pointers (zero `g_tmu` locks).
    ///
    /// Refuses cleanly (returns `0`, before picking or evicting any bucket victim) when:
    /// - `has_buf_tex` is `true` (buffer texture, unresolved/null/placeholder view, or alias row
    ///   image path),
    /// - `raw_imgs.len() > PN_VKB_REUSE_MAX_IMGS`,
    /// - `raw_imgs` contains a null (`0`) pointer,
    /// - `res` contains a non-storage sampled binding (`tid > 0`) while `raw_imgs` is empty,
    /// - `res` fails [`is_stage_cacheable`], or
    /// - any unique image pointer overlaps the open render pass's `fb_imgs`.
    #[cfg(test)]
    fn store_precollected(
        &mut self,
        stage: usize,
        key: &PnVkbStageKey,
        res: &[PnVkbStageRes],
        entries: &[PnVkbDescEntry],
        raw_imgs: &[u64],
        has_buf_tex: bool,
    ) -> u64 {
        if !is_stage_cacheable(res, |_| false) {
            return 0;
        }
        self.store_precollected_checked(stage, key, res, entries, raw_imgs, has_buf_tex)
    }

    #[cfg(test)]
    fn store_precollected_checked(
        &mut self,
        stage: usize,
        key: &PnVkbStageKey,
        res: &[PnVkbStageRes],
        entries: &[PnVkbDescEntry],
        raw_imgs: &[u64],
        has_buf_tex: bool,
    ) -> u64 {
        if has_buf_tex || raw_imgs.len() > PN_VKB_REUSE_MAX_IMGS {
            return 0;
        }
        if raw_imgs.is_empty() && res.iter().any(is_sampled_tex_res) {
            return 0;
        }
        if raw_imgs.contains(&0) {
            return 0;
        }
        self.store_with_imgs(stage, key, res, entries, |out| {
            out.clear();
            for &p in raw_imgs {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        })
    }

    fn store_with_imgs(
        &mut self,
        stage: usize,
        key: &PnVkbStageKey,
        res: &[PnVkbStageRes],
        entries: &[PnVkbDescEntry],
        fill_imgs: impl FnOnce(&mut Vec<u64>),
    ) -> u64 {
        if stage >= PN_VKB_REUSE_STAGES {
            return 0;
        }
        if self.is_shader_bypassed(key.shader_key) {
            return 0;
        }
        fill_imgs(&mut self.scratch_imgs);
        // Never cache a stage while any sampled image is attached to the open pass: `view_of`
        // may have cut its mip levels cleanly (`t_fb_loop == 0`), so caching would leak a
        // pass-cut view into later passes. Refuse before picking/evicting a slot (the miss was
        // already counted in `lookup`).
        if self.fb_count > 0
            && Self::slot_hits_fb(&self.fb_imgs[..self.fb_count], &self.scratch_imgs)
        {
            return 0;
        }
        if self.epoch == 0 {
            self.epoch = 1;
        }
        if self.next_gen == u64::MAX {
            self.next_gen = 1;
            self.reset();
        }
        self.ensure_slots();
        let cur = self.epoch;
        let mut masked_key = *key;
        stage_binding_epochs(res, &mut masked_key);
        let bucket = bucket_index(&masked_key, res);
        let range = Self::bucket_range(stage, bucket);
        let base = range.start;
        let mut victim = 0;
        let mut oldest = u64::MAX;
        let mut found_match = false;
        for (i, slot) in self.slots[range].iter().enumerate() {
            if slot.epoch == cur && slot.key == masked_key && slot.res.as_slice() == res {
                victim = i;
                found_match = true;
                break;
            }
            if slot.epoch != cur {
                victim = i;
                found_match = true;
                break;
            }
            if slot.last_use < oldest {
                oldest = slot.last_use;
                victim = i;
            }
        }
        let slot_idx = base + victim;
        if !found_match && self.slots[slot_idx].epoch == cur {
            self.stats.evicts += 1;
        }
        self.tick = self.tick.wrapping_add(1);
        let entry_gen = self.next_gen;
        self.next_gen += 1;
        let slot = &mut self.slots[slot_idx];
        if slot.epoch == cur && !slot.buf_ranges.is_empty() {
            unindex_slot(
                &mut self.page_buckets,
                &mut self.wide_bufs,
                &mut self.unsized_ub_slots,
                &mut self.unsized_ssbo_slots,
                cur,
                slot_idx as u32,
                &slot.buf_ranges,
            );
            let cnt = &mut self.stage_buf_count[stage];
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                self.stage_has_buf &= !(1u8 << stage);
            }
        }
        slot.epoch = cur;
        slot.entry_gen = entry_gen;
        slot.last_use = self.tick;
        slot.key = masked_key;
        slot.res.clear();
        slot.res.extend_from_slice(res);
        slot.entries.clear();
        slot.entries.extend_from_slice(entries);
        slot.tex_imgs.clear();
        slot.tex_imgs.extend_from_slice(&self.scratch_imgs);
        collect_buf_ranges(res, entries, &mut slot.buf_ranges);
        if !slot.buf_ranges.is_empty() {
            let slot_ranges = std::mem::take(&mut slot.buf_ranges);
            index_slot(
                &mut self.page_buckets,
                &mut self.wide_bufs,
                &mut self.unsized_ub_slots,
                &mut self.unsized_ssbo_slots,
                &self.slots,
                cur,
                slot_idx as u32,
                entry_gen,
                &slot_ranges,
            );
            self.slots[slot_idx].buf_ranges = slot_ranges;
            self.stage_buf_count[stage] += 1;
            self.stage_has_buf |= 1u8 << stage;
        }
        entry_gen
    }

    /// O(1) push-skip check before `push_diff`: succeeds when `layout` and every stage's entry
    /// generation match the last pushed draw on the same bind point.
    pub fn push_fast_check(&mut self, compute: bool, layout: u64, gens: &[u64]) -> bool {
        let p = &mut self.push[usize::from(compute)];
        if !p.fast_valid || p.count == 0 || p.fast_layout != layout {
            return false;
        }
        if gens.len() != PN_VKB_REUSE_STAGES || p.fast_gens != gens {
            return false;
        }
        self.stats.fast_push_skips += 1;
        self.stats.push_skip_all += 1;
        self.stats.push_skip_win += 1;
        true
    }

    /// Records `(layout, gens)` as the currently bound push descriptor state.
    pub fn push_fast_record(&mut self, compute: bool, layout: u64, gens: &[u64]) {
        let p = &mut self.push[usize::from(compute)];
        if gens.len() == PN_VKB_REUSE_STAGES && p.count > 0 && p.layout == layout {
            p.fast_layout = layout;
            p.fast_gens.copy_from_slice(gens);
            p.fast_valid = true;
        } else {
            p.fast_valid = false;
        }
    }

    /// Compares `entries` against the last pushed descriptors for `compute`.
    ///
    /// Returns:
    /// - `1` when identical (skip the push/update)
    /// - `2` when metadata matches and only `out_changed[..n]` changed (delta push)
    /// - `0` when a full push is required
    pub fn push_diff(
        &mut self,
        compute: bool,
        layout: u64,
        entries: &[PnVkbDescEntry],
        delta_enabled: bool,
        out_changed: &mut [u32],
    ) -> (i32, usize) {
        let p = &mut self.push[usize::from(compute)];
        p.clear_fast();
        let n = entries.len();
        if p.count != n || p.layout != layout || p.words.len() < n {
            if p.words.len() < n {
                p.words.resize(n, [0; 4]);
            }
            p.layout = layout;
            p.count = n;
            for (dst, e) in p.words[..n].iter_mut().zip(entries.iter()) {
                let [w1, w2, w3] = e.payload_words();
                *dst = [e.meta_word(), w1, w2, w3];
            }
            self.stats.push_push_all += 1;
            self.stats.push_push_win += 1;
            return (0, 0);
        }
        let max_delta = if delta_enabled { out_changed.len() } else { 0 };
        let mut same_meta = true;
        let mut changed = 0usize;
        for (i, (prev, e)) in p.words[..n].iter_mut().zip(entries.iter()).enumerate() {
            let [w1, w2, w3] = e.payload_words();
            let cur = [e.meta_word(), w1, w2, w3];
            if *prev == cur {
                continue;
            }
            if same_meta && prev[0] == cur[0] && changed < max_delta {
                out_changed[changed] = i as u32;
                changed += 1;
            } else {
                same_meta = false;
            }
            *prev = cur;
        }
        if same_meta && changed == 0 {
            self.stats.push_skip_all += 1;
            self.stats.push_skip_win += 1;
            return (1, 0);
        }
        self.stats.push_push_all += 1;
        self.stats.push_push_win += 1;
        if same_meta {
            self.stats.push_delta_w += changed as u64;
            self.stats.push_delta_all += n as u64;
            return (2, changed);
        }
        (0, 0)
    }

    pub fn take_push_counters(&mut self) -> [u64; 6] {
        let out = [
            self.stats.push_skip_all,
            self.stats.push_push_all,
            self.stats.push_delta_w,
            self.stats.push_delta_all,
            self.stats.push_skip_win,
            self.stats.push_push_win,
        ];
        self.stats.push_skip_win = 0;
        self.stats.push_push_win = 0;
        out
    }

    pub fn format_stats(&self) -> String {
        let s = self.stats;
        let total = s.hits + s.misses;
        let pct = if total > 0 {
            (s.hits as f64 * 100.0) / total as f64
        } else {
            0.0
        };
        format!(
            "bind reuse: {} hits / {} misses ({pct:.1}%), {} bypass, {} evicts, {} fast-push skips",
            s.hits, s.misses, s.bypass, s.evicts, s.fast_push_skips
        )
    }
}

struct GlobalCache(UnsafeCell<BindReuseCache>);

// SAFETY: only the recording thread calls the `extern "C"` bind-reuse entry points.
unsafe impl Sync for GlobalCache {}

static CACHE: GlobalCache = GlobalCache(UnsafeCell::new(BindReuseCache::new()));

#[inline]
unsafe fn cache<'a>() -> &'a mut BindReuseCache {
    // SAFETY: single recording thread.
    unsafe { &mut *CACHE.0.get() }
}

#[inline]
fn read_host_epochs() -> (u64, u64, u64) {
    (
        crate::texture::image_epoch(),
        rt_texture::registry::epoch(),
        rt_texture::sampler::epoch(),
    )
}

#[inline]
fn fill_host_epochs(key: &mut PnVkbStageKey) {
    let (image_epoch, reg_epoch, samp_epoch) = read_host_epochs();
    key.image_epoch = image_epoch;
    key.reg_epoch = reg_epoch;
    key.samp_epoch = samp_epoch;
}

#[inline]
fn stage_epochs_match(res: &[PnVkbStageRes], key: &PnVkbStageKey, now: (u64, u64, u64)) -> bool {
    let mut snap = *key;
    let mut cur = PnVkbStageKey {
        image_epoch: now.0,
        reg_epoch: now.1,
        samp_epoch: now.2,
        ..Default::default()
    };
    stage_binding_epochs(res, &mut snap);
    stage_binding_epochs(res, &mut cur);
    snap.image_epoch == cur.image_epoch
        && snap.reg_epoch == cur.reg_epoch
        && snap.samp_epoch == cur.samp_epoch
}

/// Resets the stage descriptor reuse cache and push state at the start of a submission.
///
/// # Safety
/// Called on the recording thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_reset() {
    // SAFETY: single recording thread.
    unsafe { cache() }.reset();
}

/// Invalidates last-pushed descriptor state (`-1` = both, `0` = graphics, `1` = compute).
///
/// # Safety
/// Called on the recording thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_invalidate_push(which: i32) {
    // SAFETY: single recording thread.
    unsafe { cache() }.invalidate_push(which);
}

/// Invalidates live stage cache entries whose UBO or read-only SSBO range overlaps
/// `[dst, dst + size)`, and clears graphics fast-push state if an active stage slot was
/// invalidated.
///
/// # Safety
/// Called on the recording thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_invalidate_ub(dst: u64, size: u64, ub_range: u64) {
    // SAFETY: single recording thread.
    unsafe { cache() }.invalidate_ub(dst, size, ub_range);
}

/// Records one cache bypass (diagnostics, `DM_VK_BIND_REUSE=0`, compute, etc.).
///
/// # Safety
/// Called on the recording thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_note_bypass() {
    // SAFETY: single recording thread.
    unsafe { cache() }.note_bypass();
}

/// Looks up cached descriptor entries for `stage`.
///
/// # Safety
/// Called on the recording thread only; pointers must be valid for their declared lengths.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_lookup(
    enabled: bool,
    stage: u32,
    key: *mut PnVkbStageKey,
    res: *const PnVkbStageRes,
    res_count: u32,
    out_entries: *mut PnVkbDescEntry,
    out_cap: u32,
    out_count: *mut u32,
    out_gen: *mut u64,
) -> bool {
    if key.is_null() || out_count.is_null() || out_gen.is_null() {
        return false;
    }
    if (res_count > 0 && res.is_null()) || (out_cap > 0 && out_entries.is_null()) {
        return false;
    }
    // SAFETY: caller contract.
    unsafe {
        fill_host_epochs(&mut *key);
        let k = *key;
        let rslice = if res_count > 0 {
            std::slice::from_raw_parts(res, res_count as usize)
        } else {
            &[]
        };
        let oslice = if out_cap > 0 {
            std::slice::from_raw_parts_mut(out_entries, out_cap as usize)
        } else {
            &mut []
        };
        if let Some((n, entry_gen)) = cache().lookup(enabled, stage as usize, &k, rslice, oslice) {
            *out_count = n as u32;
            *out_gen = entry_gen;
            true
        } else {
            *out_count = 0;
            *out_gen = 0;
            false
        }
    }
}

/// Stores built descriptor entries for `stage` and returns its generation ID.
///
/// Returns `0` without storing if any host epoch changed since `key` was snapshotted on lookup.
///
/// # Safety
/// Called on the recording thread only; pointers must be valid for their declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_store(
    stage: u32,
    key: *const PnVkbStageKey,
    res: *const PnVkbStageRes,
    res_count: u32,
    entries: *const PnVkbDescEntry,
    entry_count: u32,
) -> u64 {
    if key.is_null() || (res_count > 0 && res.is_null()) || (entry_count > 0 && entries.is_null()) {
        return 0;
    }
    // SAFETY: caller contract.
    unsafe {
        let k = *key;
        let now = read_host_epochs();
        let rslice = if res_count > 0 {
            std::slice::from_raw_parts(res, res_count as usize)
        } else {
            &[]
        };
        let eslice = if entry_count > 0 {
            std::slice::from_raw_parts(entries, entry_count as usize)
        } else {
            &[]
        };
        cache().store_if_epochs_unchanged(stage as usize, &k, now, rslice, eslice)
    }
}

/// O(1) push-skip check before `pn_vkb_push_diff`.
///
/// # Safety
/// Called on the recording thread only; `gens` must hold `n_gens` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_push_fast_check(
    compute: bool,
    layout: u64,
    gens: *const u64,
    n_gens: u32,
) -> bool {
    if gens.is_null() {
        return false;
    }
    // SAFETY: caller contract.
    let gslice = unsafe { std::slice::from_raw_parts(gens, n_gens as usize) };
    // SAFETY: single recording thread.
    unsafe { cache() }.push_fast_check(compute, layout, gslice)
}

/// Records `(layout, gens)` after a push when all active stages hit the cache.
///
/// # Safety
/// Called on the recording thread only; `gens` must hold `n_gens` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_push_fast_record(
    compute: bool,
    layout: u64,
    gens: *const u64,
    n_gens: u32,
) {
    if gens.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let gslice = unsafe { std::slice::from_raw_parts(gens, n_gens as usize) };
    // SAFETY: single recording thread.
    unsafe { cache() }.push_fast_record(compute, layout, gslice);
}

/// Compares descriptor entries against the last push for `compute`.
///
/// Returns `1` (identical, skip), `2` (delta push), or `0` (full push).
///
/// # Safety
/// Called on the recording thread only; pointers must be valid for their declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_push_diff(
    compute: bool,
    layout: u64,
    entries: *const PnVkbDescEntry,
    count: u32,
    delta_enabled: bool,
    out_changed_idx: *mut u32,
    out_changed_cap: u32,
    out_changed_count: *mut u32,
) -> i32 {
    if (count > 0 && entries.is_null())
        || (out_changed_cap > 0 && out_changed_idx.is_null())
        || out_changed_count.is_null()
    {
        return 0;
    }
    // SAFETY: caller contract.
    unsafe {
        let eslice = if count > 0 {
            std::slice::from_raw_parts(entries, count as usize)
        } else {
            &[]
        };
        let oslice = if out_changed_cap > 0 {
            std::slice::from_raw_parts_mut(out_changed_idx, out_changed_cap as usize)
        } else {
            &mut []
        };
        let (rc, changed) = cache().push_diff(compute, layout, eslice, delta_enabled, oslice);
        *out_changed_count = changed as u32;
        rc
    }
}

/// Writes `[skip_all, push_all, delta_w, delta_all, skip_win, push_win]` and zeroes window counts.
///
/// # Safety
/// Called on the recording thread only; `out` must point to 6 `u64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_push_counters(out: *mut u64) {
    if out.is_null() {
        return;
    }
    // SAFETY: caller contract and single recording thread.
    unsafe {
        let vals = cache().take_push_counters();
        std::ptr::copy_nonoverlapping(vals.as_ptr(), out, 6);
    }
}

/// Packs resolution-scale support flags into the `PnVkbStageKey.draw_flags` bit layout.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_bind_reuse_rs_flags(
    rs_target: bool,
    rs_tx: bool,
    rs_same_sz: bool,
    rs_q: u32,
) -> u32 {
    let mut fl = rs_q << PN_VKB_DF_RS_Q_SHIFT;
    if rs_target {
        fl |= PN_VKB_DF_RS_TARGET;
    }
    if rs_tx {
        fl |= PN_VKB_DF_RS_TX;
    }
    if rs_target && rs_tx && rs_same_sz {
        fl |= PN_VKB_DF_RS_SAME_SZ;
    }
    fl
}

/// Sets the open render pass's attachment `vka_img*` pointers (`count == 0` outside a pass).
///
/// Called once per render pass from `rp_begin` / `rp_end` beside `vka_tex_feedback`.
///
/// # Safety
/// Called on the recording thread only; `imgs` must be null or valid for `count` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_set_fb_imgs(
    imgs: *const *const std::ffi::c_void,
    count: u32,
) {
    // SAFETY: single recording thread and caller contract.
    let c = unsafe { cache() };
    if imgs.is_null() || count == 0 {
        c.set_fb_imgs(&[]);
        return;
    }
    let n = (count as usize).min(PN_VKB_REUSE_MAX_FB);
    let mut buf = [0u64; PN_VKB_REUSE_MAX_FB];
    // SAFETY: caller guarantees `imgs` holds at least `count` pointers.
    let slice = unsafe { std::slice::from_raw_parts(imgs, n) };
    for (dst, &p) in buf[..n].iter_mut().zip(slice.iter()) {
        *dst = p as u64;
    }
    c.set_fb_imgs(&buf[..n]);
}

/// Looks up a stage in the cache and unpacks hits straight into `g_w` arrays and `entries_buf`.
///
/// Returns [`PN_VKB_LOOKUP_HIT`] (`1`) on hit, [`PN_VKB_LOOKUP_MISS`] (`0`) on miss,
/// [`PN_VKB_LOOKUP_IN_PASS`] (`-1`) when a cached entry matches an attachment of the open render
/// pass, or [`PN_VKB_LOOKUP_BYPASS`] (`-2`) when the stage is disabled, adaptively bypassed, or
/// uncacheable (in which case callers run `stage_writes` and skip `store_vk`).
///
/// # Safety
/// Called on the recording thread only; buffers must be valid for `cap` entries from index `start`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_lookup_vk(
    enabled: bool,
    stage: u32,
    key: *mut PnVkbStageKey,
    res: *const PnVkbStageRes,
    res_count: u32,
    start: u32,
    cap: u32,
    w_arr: *mut PnVkbVkWrite,
    bi_arr: *mut PnVkbVkBufInfo,
    ii_arr: *mut PnVkbVkImgInfo,
    bv_arr: *mut u64,
    dim_arr: *mut u8,
    entries_buf: *mut PnVkbDescEntry,
    out_count: *mut u32,
    out_gen: *mut u64,
) -> i32 {
    if key.is_null() || out_count.is_null() || out_gen.is_null() {
        return PN_VKB_LOOKUP_MISS;
    }
    if (res_count > 0 && res.is_null()) || (cap > 0 && entries_buf.is_null()) {
        return PN_VKB_LOOKUP_MISS;
    }
    // SAFETY: caller contract.
    unsafe {
        fill_host_epochs(&mut *key);
        let k = *key;
        let rslice = if res_count > 0 {
            std::slice::from_raw_parts(res, res_count as usize)
        } else {
            &[]
        };
        let s = start as usize;
        let out_cap = cap.saturating_sub(start) as usize;
        match cache().lookup_with(enabled, stage as usize, &k, rslice, out_cap, |es| {
            let dst = std::slice::from_raw_parts_mut(entries_buf.add(s), es.len());
            dst.copy_from_slice(es);
            unpack_to_vk(es, s, w_arr, bi_arr, ii_arr, bv_arr, dim_arr);
        }) {
            LookupOutcome::Hit(n, entry_gen) => {
                *out_count = n as u32;
                *out_gen = entry_gen;
                PN_VKB_LOOKUP_HIT
            }
            LookupOutcome::Miss => {
                *out_count = 0;
                *out_gen = 0;
                PN_VKB_LOOKUP_MISS
            }
            LookupOutcome::InPassBypass => {
                *out_count = 0;
                *out_gen = 0;
                PN_VKB_LOOKUP_IN_PASS
            }
            LookupOutcome::Bypass => {
                *out_count = 0;
                *out_gen = 0;
                PN_VKB_LOOKUP_BYPASS
            }
        }
    }
}

/// Checks stage cacheability, packs `g_w[start..end]` into `entries_buf`, and stores the entry
/// using pre-collected sampled `vka_img*` pointers from `stage_writes` (zero `g_tmu` locks).
///
/// Returns `0` when host epochs changed since lookup, when `has_buf_tex` is true, when
/// `nimgs > PN_VKB_REUSE_MAX_IMGS`, when any sampled pointer is null, when a sampled binding has
/// no captured image, when the stage contains volatile/side-effecting resources, or when any
/// sampled image belongs to the open render pass.
///
/// # Safety
/// Called on the recording thread only; buffers must be valid for `start..end` and `nimgs`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_store_vk(
    stage: u32,
    key: *const PnVkbStageKey,
    res: *const PnVkbStageRes,
    res_count: u32,
    start: u32,
    end: u32,
    w_arr: *const PnVkbVkWrite,
    dim_arr: *const u8,
    entries_buf: *mut PnVkbDescEntry,
    imgs: *const *const std::ffi::c_void,
    nimgs: u32,
    has_buf_tex: bool,
) -> u64 {
    if key.is_null()
        || stage as usize >= PN_VKB_REUSE_STAGES
        // SAFETY: caller contract; check adaptive bypass before reading host epochs or packing.
        || unsafe { cache().is_shader_bypassed((*key).shader_key) }
        || end < start
        || (res_count > 0 && res.is_null())
        || (nimgs > 0 && imgs.is_null())
        || has_buf_tex
        || nimgs as usize > PN_VKB_REUSE_MAX_IMGS
    {
        return 0;
    }
    // SAFETY: caller contract.
    unsafe {
        let k = *key;
        let now = read_host_epochs();
        let rslice = if res_count > 0 {
            std::slice::from_raw_parts(res, res_count as usize)
        } else {
            &[]
        };
        let Some(sflags) = stage_scan(rslice) else {
            return 0;
        };
        if ((sflags & 1) != 0 && (k.image_epoch != now.0 || k.reg_epoch != now.1))
            || ((sflags & 2) != 0 && k.samp_epoch != now.2)
        {
            return 0;
        }
        let ni = nimgs as usize;
        if ni == 0 && (sflags & 4) != 0 {
            return 0;
        }
        let raw_imgs = if ni > 0 {
            std::slice::from_raw_parts(imgs.cast::<u64>(), ni)
        } else {
            &[]
        };
        if raw_imgs.contains(&0) {
            return 0;
        }
        let s = start as usize;
        let e = end as usize;
        let n = e - s;
        for i in s..e {
            *entries_buf.add(i) = pack_one_vk(&*w_arr.add(i), *dim_arr.add(i));
        }
        let eslice = if n > 0 {
            std::slice::from_raw_parts(entries_buf.add(s), n)
        } else {
            &[]
        };
        let mut masked_key = k;
        mask_key_epochs(sflags, &mut masked_key);
        cache().store_with_imgs(stage as usize, &masked_key, rslice, eslice, |out| {
            out.clear();
            for &p in raw_imgs {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        })
    }
}

/// Packs (unless `prepacked`), diffs against the last push, and copies changed `VkWriteDescriptorSet`s.
///
/// When `!prepacked`, packing, diffing, and delta output copying run in a single pass without
/// writing or re-reading `entries_buf` and `idx_buf`.
///
/// # Safety
/// Called on the recording thread only; buffers must be valid for `count` descriptors.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_vkb_push_diff_vk(
    compute: bool,
    layout: u64,
    prepacked: bool,
    count: u32,
    delta_enabled: bool,
    w_arr: *const PnVkbVkWrite,
    dim_arr: *const u8,
    entries_buf: *mut PnVkbDescEntry,
    idx_buf: *mut u32,
    out_dw: *mut PnVkbVkWrite,
    out_dwn: *mut u32,
) -> i32 {
    if out_dwn.is_null() {
        return 0;
    }
    // SAFETY: caller contract.
    unsafe {
        let n = count as usize;
        if !prepacked {
            let c = cache();
            let p = &mut c.push[usize::from(compute)];
            p.clear_fast();
            let same_shape = p.count == n && p.layout == layout && p.words.len() >= n;
            if !same_shape {
                if p.words.len() < n {
                    p.words.resize(n, [0; 4]);
                }
                p.layout = layout;
                p.count = n;
                for (i, slot) in p.words.iter_mut().enumerate().take(n) {
                    let w = &*w_arr.add(i);
                    if w.descriptor_count != 1 {
                        c.invalidate_push(i32::from(compute));
                        *out_dwn = 0;
                        return 0;
                    }
                    let e = pack_one_vk(w, *dim_arr.add(i));
                    let [w1, w2, w3] = e.payload_words();
                    *slot = [e.meta_word(), w1, w2, w3];
                }
                c.stats.push_push_all += 1;
                c.stats.push_push_win += 1;
                *out_dwn = 0;
                return 0;
            }
            let max_delta = if delta_enabled { n } else { 0 };
            let mut same_meta = true;
            let mut changed = 0usize;
            for (i, prev) in p.words.iter_mut().enumerate().take(n) {
                let w = &*w_arr.add(i);
                if w.descriptor_count != 1 {
                    c.invalidate_push(i32::from(compute));
                    *out_dwn = 0;
                    return 0;
                }
                let e = pack_one_vk(w, *dim_arr.add(i));
                let [w1, w2, w3] = e.payload_words();
                let cur = [e.meta_word(), w1, w2, w3];
                if *prev == cur {
                    continue;
                }
                if same_meta && prev[0] == cur[0] && changed < max_delta {
                    *out_dw.add(changed) = *w;
                    changed += 1;
                } else {
                    same_meta = false;
                }
                *prev = cur;
            }
            if same_meta && changed == 0 {
                c.stats.push_skip_all += 1;
                c.stats.push_skip_win += 1;
                *out_dwn = 0;
                return 1;
            }
            c.stats.push_push_all += 1;
            c.stats.push_push_win += 1;
            if same_meta {
                c.stats.push_delta_w += changed as u64;
                c.stats.push_delta_all += n as u64;
                *out_dwn = changed as u32;
                return 2;
            }
            *out_dwn = 0;
            return 0;
        }
        for i in 0..n {
            if (*w_arr.add(i)).descriptor_count != 1 {
                cache().invalidate_push(i32::from(compute));
                *out_dwn = 0;
                return 0;
            }
        }
        let rc = pn_vkb_push_diff(
            compute,
            layout,
            entries_buf,
            count,
            delta_enabled,
            idx_buf,
            count,
            out_dwn,
        );
        if rc == 2 {
            let changed = *out_dwn as usize;
            for i in 0..changed {
                let idx = *idx_buf.add(i) as usize;
                *out_dw.add(i) = *w_arr.add(idx);
            }
        } else {
            *out_dwn = 0;
        }
        rc
    }
}

/// Appends `"; "` and the formatted bind-reuse stats to an existing NUL-terminated buffer `buf`.
///
/// # Safety
/// Called on the recording thread only; `buf` must hold a NUL-terminated string within `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_stats_append(buf: *mut c_char, cap: usize) {
    if buf.is_null() || cap == 0 {
        return;
    }
    // SAFETY: caller contract.
    unsafe {
        let mut len = 0usize;
        while len < cap && *buf.add(len) != 0 {
            len += 1;
        }
        if len + 4 >= cap {
            return;
        }
        if len > 0 {
            *buf.add(len) = b';' as c_char;
            *buf.add(len + 1) = b' ' as c_char;
            len += 2;
        }
        pn_vkb_bind_reuse_stats(buf.add(len), cap - len);
    }
}

/// Formats bind-reuse hit/miss/bypass/evict/fast-push counters into `buf` (NUL-terminated).
///
/// # Safety
/// Called on the recording thread only; `buf` must have `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_bind_reuse_stats(buf: *mut c_char, cap: usize) {
    if buf.is_null() || cap == 0 {
        return;
    }
    // SAFETY: single recording thread.
    let s = unsafe { cache() }.format_stats();
    let bytes = s.as_bytes();
    let n = bytes.len().min(cap - 1);
    // SAFETY: caller contract.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast::<u8>(), n);
        *buf.add(n) = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key(shader_key: u64) -> PnVkbStageKey {
        PnVkbStageKey {
            shader_key,
            s_ssbo: 1,
            s_tex: 2,
            s_push: 3,
            image_epoch: 10,
            reg_epoch: 20,
            samp_epoch: 30,
            mem_seg_gen: 40,
            mem_sparse_gen: 50,
            gw_seq: 60,
            trk_epoch: 70,
            ub_flush_epoch: 80,
            submission_id: 1,
            draw_flags: PN_VKB_DF_HAS_NULL,
            alpha_ref_bits: 0,
            base_instance: 0,
            samples: 1,
            pool_flags: 0,
            res_count: 2,
        }
    }

    fn new_cache() -> Box<BindReuseCache> {
        Box::new(BindReuseCache::new())
    }

    fn sample_res() -> [PnVkbStageRes; 2] {
        [
            PnVkbStageRes {
                what: 1, // BUF
                desc: 6, // UBO
                binding: 0,
                addr: 0x1000,
                size: 0x100,
                ..Default::default()
            },
            PnVkbStageRes {
                what: 5, // TEX
                desc: 1, // COMBINED_IMAGE_SAMPLER
                dim: 1,
                binding: 16,
                tid: 42,
                sid: 7,
                ..Default::default()
            },
        ]
    }

    fn sample_entries(tag: u64) -> [PnVkbDescEntry; 2] {
        [
            PnVkbDescEntry {
                a: 0xaaa0 + tag,
                b: 0x100,
                c: 0x100,
                binding: 0,
                elem: 0,
                desc_type: 6,
                kind: PN_VKB_DESC_BUF,
                dim: 0,
            },
            PnVkbDescEntry {
                a: 0xbbb0 + tag,
                b: 0xccc0 + tag,
                c: 1,
                binding: 16,
                elem: 0,
                desc_type: 1,
                kind: PN_VKB_DESC_IMG,
                dim: 1,
            },
        ]
    }

    #[test]
    fn hit_on_repeated_draw_with_identical_key() {
        let mut c = new_cache();
        let k = sample_key(0x1111);
        let r = sample_res();
        let e = sample_entries(1);
        let mut out = [PnVkbDescEntry::default(); 4];

        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());
        let g = c.store(0, &k, &r, &e);
        assert!(g > 0);

        let hit = c.lookup(true, 0, &k, &r, &mut out).expect("must hit");
        assert_eq!(hit, (2, g));
        assert_eq!(&out[..2], &e);
        assert_eq!(c.stats().hits, 1);
        assert_eq!(c.stats().misses, 1);
    }

    #[test]
    fn shader_switch_invalidates_only_changed_stage() {
        let mut c = new_cache();
        let r = sample_res();
        let vs_k = sample_key(0x1000);
        let fs_k = sample_key(0x2000);
        let vs_e = sample_entries(1);
        let fs_e = sample_entries(2);
        let mut out = [PnVkbDescEntry::default(); 4];

        c.store(0, &vs_k, &r, &vs_e);
        c.store(1, &fs_k, &r, &fs_e);

        // VS stays the same -> hit; FS switches shader -> miss.
        let fs_k2 = sample_key(0x3000);
        assert!(c.lookup(true, 0, &vs_k, &r, &mut out).is_some());
        assert_eq!(&out[..2], &vs_e);
        assert!(c.lookup(true, 1, &fs_k2, &r, &mut out).is_none());
        assert_eq!(c.stats().hits, 1);
        assert_eq!(c.stats().misses, 1);
    }

    #[test]
    fn bind_gen_and_ubo_res_bumps_invalidate() {
        let mut c = new_cache();
        let k = sample_key(0x1234);
        let r = sample_res();
        let e = sample_entries(1);
        let mut out = [PnVkbDescEntry::default(); 4];

        c.store(0, &k, &r, &e);

        // SSBO stamp bump
        let mut k_ssbo = k;
        k_ssbo.s_ssbo += 1;
        assert!(c.lookup(true, 0, &k_ssbo, &r, &mut out).is_none());

        // Tex/samp/img stamp bump
        let mut k_tex = k;
        k_tex.s_tex += 1;
        assert!(c.lookup(true, 0, &k_tex, &r, &mut out).is_none());

        // Push constant stamp bump
        let mut k_push = k;
        k_push.s_push += 1;
        assert!(c.lookup(true, 0, &k_push, &r, &mut out).is_none());

        // UBO address change inside walked res list (e.g. UBO bind or UBO-resident handle change)
        let mut r_ubo = r;
        r_ubo[0].addr += 0x100;
        assert!(c.lookup(true, 0, &k, &r_ubo, &mut out).is_none());

        // Texture ID change inside walked res list (e.g. TEX_UBO handle updated in guest RAM)
        let mut r_tid = r;
        r_tid[1].tid = 99;
        assert!(c.lookup(true, 0, &k, &r_tid, &mut out).is_none());

        // Original still hits.
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());
    }

    #[test]
    fn image_and_buffer_epoch_bumps_invalidate() {
        let mut c = new_cache();
        let k = sample_key(0x5555);
        let r = sample_res();
        let e = sample_entries(3);
        let mut out = [PnVkbDescEntry::default(); 4];

        c.store(1, &k, &r, &e);

        let bumps: [fn(&mut PnVkbStageKey); 11] = [
            |k| k.image_epoch += 1,
            |k| k.reg_epoch += 1,
            |k| k.samp_epoch += 1,
            |k| k.mem_seg_gen += 1,
            |k| k.mem_sparse_gen += 1,
            |k| k.gw_seq += 1,
            |k| k.trk_epoch += 1,
            |k| k.draw_flags ^= PN_VKB_DF_ALPHA_TEST,
            |k| k.alpha_ref_bits = 0x3f00_0000,
            |k| k.pool_flags |= 1,
            |k| k.samples = 4,
        ];
        for bump in bumps {
            let mut k2 = k;
            bump(&mut k2);
            assert!(c.lookup(true, 1, &k2, &r, &mut out).is_none());
        }
        assert!(c.lookup(true, 1, &k, &r, &mut out).is_some());
    }

    #[test]
    fn deferred_ub_and_submission_reset_invalidate() {
        let mut c = new_cache();
        let k = sample_key(0x7777);
        let r = sample_res();
        let e = sample_entries(4);
        let mut out = [PnVkbDescEntry::default(); 4];

        c.store(0, &k, &r, &e);

        let mut k_ub = k;
        k_ub.ub_flush_epoch += 1;
        assert!(c.lookup(true, 0, &k_ub, &r, &mut out).is_none());

        let mut k_sub = k;
        k_sub.submission_id += 1;
        assert!(c.lookup(true, 0, &k_sub, &r, &mut out).is_none());

        c.reset();
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());
    }

    #[test]
    fn disabled_switch_bypasses_cache() {
        let mut c = new_cache();
        let k = sample_key(0x8888);
        let r = sample_res();
        let e = sample_entries(5);
        let mut out = [PnVkbDescEntry::default(); 4];

        c.store(0, &k, &r, &e);
        assert!(c.lookup(false, 0, &k, &r, &mut out).is_none());
        assert_eq!(c.stats().hits, 0);
        assert_eq!(c.stats().bypass, 1);
    }

    #[test]
    fn lru_evicts_oldest_way_within_same_bucket() {
        let mut c = new_cache();
        let r = sample_res();
        let mut out = [PnVkbDescEntry::default(); 4];

        // Pick WAYS + 1 distinct keys that deliberately collide into the same bucket.
        let k0 = sample_key(0x9000);
        let target = bucket_index(&k0, &r);
        let mut colliding = vec![k0];
        let mut probe = 0x9001u64;
        while colliding.len() < PN_VKB_REUSE_WAYS + 1 {
            let cand = sample_key(probe);
            if bucket_index(&cand, &r) == target {
                colliding.push(cand);
            }
            probe += 1;
        }
        for (i, k) in colliding[..PN_VKB_REUSE_WAYS].iter().enumerate() {
            c.store(0, k, &r, &sample_entries(i as u64));
        }
        // Touch every way except key 1 so key 1 becomes the oldest in the bucket.
        assert!(c.lookup(true, 0, &colliding[0], &r, &mut out).is_some());
        for k in &colliding[2..PN_VKB_REUSE_WAYS] {
            assert!(c.lookup(true, 0, k, &r, &mut out).is_some());
        }
        c.store(
            0,
            &colliding[PN_VKB_REUSE_WAYS],
            &r,
            &sample_entries(PN_VKB_REUSE_WAYS as u64),
        );
        assert_eq!(c.stats().evicts, 1);
        assert!(c.lookup(true, 0, &colliding[0], &r, &mut out).is_some());
        assert!(c.lookup(true, 0, &colliding[1], &r, &mut out).is_none());
        for k in &colliding[2..] {
            assert!(c.lookup(true, 0, k, &r, &mut out).is_some());
        }
    }

    #[test]
    fn working_set_of_32_shaders_hits_without_eviction_thrash() {
        let mut c = new_cache();
        let r = sample_res();
        let mut out = [PnVkbDescEntry::default(); 4];
        let keys: Vec<PnVkbStageKey> = (0..32u64).map(|i| sample_key(0x10_0000 + i * 37)).collect();

        for (i, k) in keys.iter().enumerate() {
            assert!(c.lookup(true, 1, k, &r, &mut out).is_none());
            assert!(c.store(1, k, &r, &sample_entries(i as u64)) > 0);
        }
        // Re-walk the whole 32-shader working set across 4 iterations (simulating passes).
        let mut hits = 0usize;
        for _ in 0..4 {
            for k in &keys {
                if c.lookup(true, 1, k, &r, &mut out).is_some() {
                    hits += 1;
                }
            }
        }
        // With 64 buckets x 2 ways (128 slots), virtually all 32 keys stay resident.
        assert!(
            hits >= 120,
            "expected >=120/128 hits on 32-shader working set, got {hits} (evicts={})",
            c.stats().evicts
        );
        assert!(
            c.stats().evicts <= 2,
            "unexpected thrashing: {} evicts",
            c.stats().evicts
        );
    }

    #[test]
    fn hash_distributes_same_shader_across_buckets() {
        let mut seen = [false; PN_VKB_REUSE_BUCKETS];
        for i in 0..1024u64 {
            let mut k = sample_key(0x4242);
            let mut r = sample_res();
            r[0].addr = 0x10_0000 + i * 0x100;
            r[1].tid = 10 + (i as i32);
            k.s_tex = i;
            seen[bucket_index(&k, &r)] = true;
        }
        let used = seen.iter().filter(|&&b| b).count();
        assert!(
            used >= 224,
            "expected strong bucket spread, got {used}/{PN_VKB_REUSE_BUCKETS}"
        );
    }

    #[test]
    fn rs_support_flags_differentiate_entries() {
        let mut c = new_cache();
        let r = sample_res();
        let mut out = [PnVkbDescEntry::default(); 4];
        let base = sample_key(0x7000);
        let rs_flags = [
            0u32,
            3u32 << PN_VKB_DF_RS_Q_SHIFT,
            PN_VKB_DF_RS_TARGET | (3u32 << PN_VKB_DF_RS_Q_SHIFT),
            PN_VKB_DF_RS_TX | (3u32 << PN_VKB_DF_RS_Q_SHIFT),
            PN_VKB_DF_RS_TARGET | PN_VKB_DF_RS_TX | (3u32 << PN_VKB_DF_RS_Q_SHIFT),
            PN_VKB_DF_RS_TARGET
                | PN_VKB_DF_RS_TX
                | PN_VKB_DF_RS_SAME_SZ
                | (3u32 << PN_VKB_DF_RS_Q_SHIFT),
            PN_VKB_DF_RS_TARGET | (2u32 << PN_VKB_DF_RS_Q_SHIFT),
        ];

        for (i, fl) in rs_flags.iter().enumerate() {
            let mut k = base;
            k.draw_flags = PN_VKB_DF_HAS_NULL | *fl;
            assert!(c.lookup(true, 1, &k, &r, &mut out).is_none());
            assert!(c.store(1, &k, &r, &sample_entries(100 + i as u64)) > 0);
        }
        for (i, fl) in rs_flags.iter().enumerate() {
            let mut k = base;
            k.draw_flags = PN_VKB_DF_HAS_NULL | *fl;
            let hit = c.lookup(true, 1, &k, &r, &mut out).expect("rs entry hit");
            assert_eq!(hit.0, 2);
            assert_eq!(&out[..2], &sample_entries(100 + i as u64));
        }
    }

    #[test]
    fn cross_pass_key_has_no_pass_id_and_reuses_same_layout() {
        // Compile-time check: PnVkbStageKey holds 13 u64 + 6 u32 = 128 bytes (no pass_id).
        assert_eq!(std::mem::size_of::<PnVkbStageKey>(), 128);
        let mut c = new_cache();
        let k = sample_key(0x5050);
        let r = sample_res();
        let e = sample_entries(9);
        let mut out = [PnVkbDescEntry::default(); 4];
        let g = c.store(1, &k, &r, &e);
        assert!(g > 0);
        // Same stage key across passes (when stage_in_pass is false) hits immediately.
        assert_eq!(c.lookup(true, 1, &k, &r, &mut out), Some((2, g)));
    }

    #[test]
    fn o1_reset_invalidates_and_handles_epoch_wrap() {
        let mut c = new_cache();
        let k = sample_key(0x2222);
        let r = sample_res();
        let e = sample_entries(2);
        let mut out = [PnVkbDescEntry::default(); 4];

        // Cold cache before any store/reset misses cleanly.
        assert_eq!(c.epoch, 0);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());

        c.store(0, &k, &r, &e);
        assert_eq!(c.epoch, 1);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());

        // O(1) reset bumps epoch and invalidates without clearing slot Vec capacities.
        let b = bucket_index(&k, &r);
        let s0 = BindReuseCache::bucket_range(0, b).start;
        let cap_before = c.slots[s0].res.capacity();
        c.reset();
        assert_eq!(c.epoch, 2);
        assert_eq!(c.slots[s0].res.capacity(), cap_before);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());

        // Re-storing reuses the exact same heap buffers (zero re-allocation).
        let res_ptr = c.slots[s0].res.as_ptr();
        let ent_ptr = c.slots[s0].entries.as_ptr();
        c.store(0, &k, &r, &e);
        assert_eq!(c.slots[s0].res.as_ptr(), res_ptr);
        assert_eq!(c.slots[s0].entries.as_ptr(), ent_ptr);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());

        // Epoch wrap safety: u64::MAX resets cleanly to 1 and invalidates stale slots.
        c.epoch = u64::MAX;
        c.store(0, &k, &r, &e);
        assert_eq!(c.slots[s0].epoch, u64::MAX);
        c.reset();
        assert_eq!(c.epoch, 1);
        assert_eq!(c.slots[s0].epoch, 0);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());
        c.store(0, &k, &r, &e);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());
    }

    #[test]
    fn slot_buffers_keep_capacity_across_overwrite() {
        let mut c = new_cache();
        let r = sample_res();
        let e = sample_entries(1);
        let k = sample_key(0x3333);
        c.store(0, &k, &r, &e);
        let b = bucket_index(&k, &r);
        let s0 = BindReuseCache::bucket_range(0, b).start;
        let res_ptr = c.slots[s0].res.as_ptr();
        let res_cap = c.slots[s0].res.capacity();
        let ent_ptr = c.slots[s0].entries.as_ptr();
        let ent_cap = c.slots[s0].entries.capacity();
        for tag in 2..20u64 {
            c.store(0, &k, &r, &sample_entries(tag));
        }
        assert_eq!(c.slots[s0].res.as_ptr(), res_ptr);
        assert_eq!(c.slots[s0].res.capacity(), res_cap);
        assert_eq!(c.slots[s0].entries.as_ptr(), ent_ptr);
        assert_eq!(c.slots[s0].entries.capacity(), ent_cap);
    }

    #[test]
    fn push_diff_and_fast_skip_semantics() {
        let mut c = new_cache();
        let e0 = sample_entries(1);
        let mut e1 = e0;
        e1[1].b += 0x10;
        let mut idx = [0u32; 4];

        assert_eq!(c.push_diff(false, 0x100, &e0, true, &mut idx), (0, 0));
        assert_eq!(c.push_diff(false, 0x100, &e0, true, &mut idx), (1, 0));
        assert_eq!(c.push_diff(false, 0x100, &e1, true, &mut idx), (2, 1));
        assert_eq!(idx[0], 1);
        assert_eq!(c.push_diff(false, 0x100, &e0, false, &mut idx), (0, 0));

        // Single-pass `!prepacked` parity in `pn_vkb_push_diff_vk`.
        let bi0 = PnVkbVkBufInfo {
            buffer: 0x5000,
            offset: 0,
            range: 256,
        };
        let bi1 = PnVkbVkBufInfo {
            buffer: 0x5000,
            offset: 256,
            range: 256,
        };
        let mut ws = [
            PnVkbVkWrite {
                s_type: 35,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: 0,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: 6,
                p_image_info: std::ptr::null(),
                p_buffer_info: &bi0,
                p_texel_buffer_view: std::ptr::null(),
            },
            PnVkbVkWrite {
                s_type: 35,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: 1,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: 6,
                p_image_info: std::ptr::null(),
                p_buffer_info: &bi0,
                p_texel_buffer_view: std::ptr::null(),
            },
        ];
        let dims = [0u8; 2];
        let mut ents = [PnVkbDescEntry::default(); 2];
        let mut idxs = [0u32; 2];
        let mut out_dw = ws;
        let mut out_dwn = 99u32;
        // SAFETY: local buffers cover `count = 2`.
        unsafe {
            assert_eq!(
                pn_vkb_push_diff_vk(
                    false,
                    0x777,
                    false,
                    2,
                    true,
                    ws.as_ptr(),
                    dims.as_ptr(),
                    ents.as_mut_ptr(),
                    idxs.as_mut_ptr(),
                    out_dw.as_mut_ptr(),
                    &mut out_dwn
                ),
                0
            );
            assert_eq!(out_dwn, 0);
            assert_eq!(
                pn_vkb_push_diff_vk(
                    false,
                    0x777,
                    false,
                    2,
                    true,
                    ws.as_ptr(),
                    dims.as_ptr(),
                    ents.as_mut_ptr(),
                    idxs.as_mut_ptr(),
                    out_dw.as_mut_ptr(),
                    &mut out_dwn
                ),
                1
            );
            assert_eq!(out_dwn, 0);
            ws[1].p_buffer_info = &bi1;
            assert_eq!(
                pn_vkb_push_diff_vk(
                    false,
                    0x777,
                    false,
                    2,
                    true,
                    ws.as_ptr(),
                    dims.as_ptr(),
                    ents.as_mut_ptr(),
                    idxs.as_mut_ptr(),
                    out_dw.as_mut_ptr(),
                    &mut out_dwn
                ),
                2
            );
            assert_eq!(out_dwn, 1);
            assert_eq!(out_dw[0].dst_binding, 1);
            // Layout change forces full push.
            assert_eq!(
                pn_vkb_push_diff_vk(
                    false,
                    0x778,
                    false,
                    2,
                    true,
                    ws.as_ptr(),
                    dims.as_ptr(),
                    ents.as_mut_ptr(),
                    idxs.as_mut_ptr(),
                    out_dw.as_mut_ptr(),
                    &mut out_dwn
                ),
                0
            );
            // descriptor_count != 1 invalidates and forces full push.
            ws[0].descriptor_count = 2;
            assert_eq!(
                pn_vkb_push_diff_vk(
                    false,
                    0x778,
                    false,
                    2,
                    true,
                    ws.as_ptr(),
                    dims.as_ptr(),
                    ents.as_mut_ptr(),
                    idxs.as_mut_ptr(),
                    out_dw.as_mut_ptr(),
                    &mut out_dwn
                ),
                0
            );
        }

        // O(1) fast push skip after recording gens
        let gens = [11, 22, 0, 0, 0, 0, 0, 0];
        c.push_fast_record(false, 0x100, &gens);
        assert!(c.push_fast_check(false, 0x100, &gens));
        assert!(!c.push_fast_check(false, 0x200, &gens));
        let mut gens2 = gens;
        gens2[1] = 23;
        assert!(!c.push_fast_check(false, 0x100, &gens2));

        // Invalidate push clears fast skip
        c.invalidate_push(0);
        assert!(!c.push_fast_check(false, 0x100, &gens));
        assert_eq!(c.stats().fast_push_skips, 1);

        // Overflowing delta cap falls back to full push while updating cached words.
        let mut e2 = e0;
        e2[0].b += 1;
        e2[1].b += 2;
        let mut one = [0u32; 1];
        assert_eq!(c.push_diff(false, 0x100, &e0, true, &mut one), (0, 0));
        assert_eq!(c.push_diff(false, 0x100, &e2, true, &mut one), (0, 0));
        assert_eq!(c.push_diff(false, 0x100, &e2, true, &mut one), (1, 0));

        // Metadata change after payload change still forces full push.
        let mut e3 = e2;
        e3[0].a += 1;
        e3[1].binding += 1;
        assert_eq!(c.push_diff(false, 0x100, &e3, true, &mut idx), (0, 0));
        assert_eq!(c.push_diff(false, 0x100, &e3, true, &mut idx), (1, 0));

        // Empty slice with matching layout skips cleanly.
        assert_eq!(c.push_diff(false, 0x300, &[], true, &mut idx), (0, 0));
        assert_eq!(c.push_diff(false, 0x300, &[], false, &mut idx), (1, 0));
    }

    #[test]
    fn stats_formatting_includes_all_counters() {
        let mut c = new_cache();
        let k = sample_key(0xabcd);
        let r = sample_res();
        let e = sample_entries(1);
        let mut out = [PnVkbDescEntry::default(); 4];

        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());
        let g = c.store(0, &k, &r, &e);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());
        assert!(c.lookup(false, 0, &k, &r, &mut out).is_none());

        let mut idx = [0u32; 4];
        c.push_diff(false, 0x55, &e, true, &mut idx);
        let gens = [g, 0, 0, 0, 0, 0, 0, 0];
        c.push_fast_record(false, 0x55, &gens);
        assert!(c.push_fast_check(false, 0x55, &gens));

        let line = c.format_stats();
        assert_eq!(
            line,
            "bind reuse: 1 hits / 1 misses (50.0%), 1 bypass, 0 evicts, 1 fast-push skips"
        );
    }

    #[test]
    fn fb_imgs_bypass_preserves_slot_and_counts_bypass() {
        let mut c = new_cache();
        let k = sample_key(0x5151);
        let r = sample_res();
        let e = sample_entries(12);
        let mut out = [PnVkbDescEntry::default(); 4];
        const IMG_A: u64 = 0xdead_0001;
        const IMG_B: u64 = 0xdead_0002;
        const IMG_C: u64 = 0xdead_0003;

        let g = c.store_with_imgs(1, &k, &r, &e, |imgs| {
            imgs.clear();
            imgs.push(IMG_A);
        });
        assert!(g > 0);

        // Outside a pass (fb_count == 0): fast-path hit.
        assert_eq!(c.fb_count, 0);
        assert_eq!(
            c.lookup_with(true, 1, &k, &r, out.len(), |es| out[..es.len()]
                .copy_from_slice(es)),
            LookupOutcome::Hit(2, g)
        );
        assert_eq!(c.stats().hits, 1);
        assert_eq!(c.stats().bypass, 0);

        // Open pass whose attachments do not overlap IMG_A: cross-pass hit.
        c.set_fb_imgs(&[0, IMG_B, IMG_C]);
        assert_eq!(c.fb_count, 2);
        assert_eq!(
            c.lookup_with(true, 1, &k, &r, out.len(), |_| {}),
            LookupOutcome::Hit(2, g)
        );
        assert_eq!(c.stats().hits, 2);
        assert_eq!(c.stats().bypass, 0);

        // Open pass attaching IMG_A (including child/alias sharing IMG_A): bypass, slot preserved.
        c.set_fb_imgs(&[IMG_B, IMG_A]);
        assert_eq!(
            c.lookup_with(true, 1, &k, &r, out.len(), |_| panic!(
                "must not unpack on bypass"
            )),
            LookupOutcome::InPassBypass
        );
        assert_eq!(c.stats().hits, 2);
        assert_eq!(c.stats().misses, 0);
        assert_eq!(c.stats().bypass, 1);

        // Closing the pass restores the preserved slot immediately with no re-store.
        c.set_fb_imgs(&[]);
        assert_eq!(c.fb_count, 0);
        assert_eq!(
            c.lookup_with(true, 1, &k, &r, out.len(), |es| out[..es.len()]
                .copy_from_slice(es)),
            LookupOutcome::Hit(2, g)
        );
        assert_eq!(c.stats().hits, 3);
        assert_eq!(&out[..2], &e);

        // Reset clears fb_count as well as slot epoch.
        c.set_fb_imgs(&[IMG_A]);
        c.reset();
        assert_eq!(c.fb_count, 0);
    }

    #[test]
    fn cold_miss_store_in_pass_is_refused_without_eviction_or_poisoning() {
        let mut c = new_cache();
        let r = sample_res();
        let e = sample_entries(99);
        const IMG_TARGET: u64 = 0xfeed_0001;
        const IMG_OTHER: u64 = 0xfeed_0002;

        // Fill all ways of one bucket with clean entries.
        let k0 = sample_key(0x6100);
        let target_bucket = bucket_index(&k0, &r);
        let mut colliding = vec![k0];
        let mut probe = 0x6101u64;
        while colliding.len() < PN_VKB_REUSE_WAYS + 1 {
            let cand = sample_key(probe);
            if bucket_index(&cand, &r) == target_bucket {
                colliding.push(cand);
            }
            probe += 1;
        }
        for (i, k) in colliding[..PN_VKB_REUSE_WAYS].iter().enumerate() {
            assert!(
                c.store_with_imgs(1, k, &r, &sample_entries(i as u64), |v| {
                    v.clear();
                    v.push(IMG_OTHER);
                }) > 0
            );
        }

        // Pass 1 attaches IMG_TARGET. Cold miss on the extra key sampling IMG_TARGET must NOT store
        // (even though t_fb_loop == 0) and must NOT evict any existing entry.
        let extra = &colliding[PN_VKB_REUSE_WAYS];
        c.set_fb_imgs(&[IMG_TARGET]);
        assert_eq!(
            c.lookup_with(true, 1, extra, &r, 4, |_| {}),
            LookupOutcome::Miss
        );
        assert_eq!(
            c.store_with_imgs(1, extra, &r, &e, |v| {
                v.clear();
                v.push(IMG_TARGET);
            }),
            0
        );
        assert_eq!(c.stats().evicts, 0);

        // Pass 2 closes the pass: extra must still MISS (no poisoned pass-cut view),
        // and all pre-existing entries must still HIT.
        c.set_fb_imgs(&[]);
        assert_eq!(
            c.lookup_with(true, 1, extra, &r, 4, |_| {}),
            LookupOutcome::Miss
        );
        for k in &colliding[..PN_VKB_REUSE_WAYS] {
            assert!(matches!(
                c.lookup_with(true, 1, k, &r, 4, |_| {}),
                LookupOutcome::Hit(2, _)
            ));
        }
    }

    #[test]
    fn sampled_tex_res_detects_only_non_storage_image_bindings() {
        let mut r = sample_res();
        assert!(is_sampled_tex_res(&r[1]));
        // Storage images skip `g_fb_im` level cuts in `view_of`.
        r[1].what = VKA_R_IMG;
        r[1].desc = 3; // VK_DESCRIPTOR_TYPE_STORAGE_IMAGE
        assert!(!is_sampled_tex_res(&r[1]));
        // Non-storage sampled image binding using VKA_R_IMG is still checked.
        r[1].desc = VK_DESC_SAMPLED_IMAGE;
        assert!(is_sampled_tex_res(&r[1]));
        // Sampler-only descriptor does not resolve an image view.
        r[1].desc = 0; // VK_DESCRIPTOR_TYPE_SAMPLER
        assert!(!is_sampled_tex_res(&r[1]));
        // Unbound / zero tid is ignored.
        r[1].desc = VK_DESC_COMBINED_IMAGE_SAMPLER;
        r[1].tid = 0;
        assert!(!is_sampled_tex_res(&r[1]));
    }

    #[test]
    fn stage_cacheable_rejects_volatile_resources() {
        let ok = sample_res();
        assert!(is_stage_cacheable(&ok, |_| false));
        assert!(!is_stage_cacheable(&ok, |tid| tid == 42));

        let mut rw_ssbo = ok;
        rw_ssbo[0].desc = VK_DESC_STORAGE_BUFFER;
        rw_ssbo[0].flags = DMSH_VK_BF_RW;
        assert!(!is_stage_cacheable(&rw_ssbo, |_| false));

        // Read-only SSBO stays cacheable.
        rw_ssbo[0].flags = 0;
        assert!(is_stage_cacheable(&rw_ssbo, |_| false));

        for wh in [
            VKA_R_GMEM_MAP,
            VKA_R_GMEM_LOG,
            VKA_R_SHARED_SPILL,
            VKA_R_TBUF,
        ] {
            let mut r = ok;
            r[0].what = wh;
            assert!(!is_stage_cacheable(&r, |_| false));
        }
        for dt in [VK_DESC_UNIFORM_TEXEL_BUFFER, VK_DESC_STORAGE_TEXEL_BUFFER] {
            let mut r = ok;
            r[0].desc = dt;
            assert!(!is_stage_cacheable(&r, |_| false));
        }

        // Writable or atomic storage images must be rejected; read-only storage images are fine.
        for flag in [
            DMSH_VK_BF_RW,
            DMSH_VK_BF_ATOMIC,
            DMSH_VK_BF_RW | DMSH_VK_BF_ATOMIC,
        ] {
            let mut img = ok;
            img[1].what = VKA_R_IMG;
            img[1].flags = flag;
            assert!(!is_stage_cacheable(&img, |_| false));
        }
        let mut ro_img = ok;
        ro_img[1].what = VKA_R_IMG;
        ro_img[1].flags = 0;
        assert!(is_stage_cacheable(&ro_img, |_| false));
    }

    #[test]
    fn toctou_epoch_change_skips_stale_store() {
        let mut c = new_cache();
        let snap = sample_key(0xcafe);
        let r = sample_res();
        let e = sample_entries(7);
        let mut out = [PnVkbDescEntry::default(); 4];
        let base = (snap.image_epoch, snap.reg_epoch, snap.samp_epoch);

        assert!(c.lookup(true, 0, &snap, &r, &mut out).is_none());
        // Simulate each host epoch advancing between lookup (miss) and store.
        assert_eq!(
            c.store_if_epochs_unchanged(0, &snap, (base.0 + 1, base.1, base.2), &r, &e),
            0
        );
        assert_eq!(
            c.store_if_epochs_unchanged(0, &snap, (base.0, base.1 + 1, base.2), &r, &e),
            0
        );
        assert_eq!(
            c.store_if_epochs_unchanged(0, &snap, (base.0, base.1, base.2 + 1), &r, &e),
            0
        );
        assert!(c.lookup(true, 0, &snap, &r, &mut out).is_none());

        // Matching snapshot stores normally and hits afterward.
        let g = c.store_if_epochs_unchanged(0, &snap, base, &r, &e);
        assert!(g > 0);
        assert_eq!(c.lookup(true, 0, &snap, &r, &mut out), Some((2, g)));
    }

    #[test]
    fn vk_pack_and_unpack_round_trip() {
        let bi = PnVkbVkBufInfo {
            buffer: 0x1234,
            offset: 0x100,
            range: 0x200,
        };
        let ii = PnVkbVkImgInfo {
            sampler: 0x5678,
            image_view: 0x9abc,
            image_layout: 1,
            _pad: 0,
        };
        let bv = 0xdef0u64;
        let writes = [
            PnVkbVkWrite {
                s_type: VK_STYPE_WRITE_DESC,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: 2,
                dst_array_element: 1,
                descriptor_count: 1,
                descriptor_type: 6,
                p_image_info: std::ptr::null(),
                p_buffer_info: &bi,
                p_texel_buffer_view: std::ptr::null(),
            },
            PnVkbVkWrite {
                s_type: VK_STYPE_WRITE_DESC,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: 5,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: 1,
                p_image_info: &ii,
                p_buffer_info: std::ptr::null(),
                p_texel_buffer_view: std::ptr::null(),
            },
            PnVkbVkWrite {
                s_type: VK_STYPE_WRITE_DESC,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: 8,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: 4,
                p_image_info: std::ptr::null(),
                p_buffer_info: std::ptr::null(),
                p_texel_buffer_view: &bv,
            },
        ];
        let packed = [
            unsafe { pack_one_vk(&writes[0], 0) },
            unsafe { pack_one_vk(&writes[1], 1) },
            unsafe { pack_one_vk(&writes[2], 3) },
        ];
        let mut ow = [writes[0]; 3];
        let mut obi = [PnVkbVkBufInfo::default(); 3];
        let mut oii = [PnVkbVkImgInfo::default(); 3];
        let mut obv = [0u64; 3];
        let mut odim = [0u8; 3];
        unsafe {
            unpack_to_vk(
                &packed,
                0,
                ow.as_mut_ptr(),
                obi.as_mut_ptr(),
                oii.as_mut_ptr(),
                obv.as_mut_ptr(),
                odim.as_mut_ptr(),
            );
        }
        assert_eq!(obi[0], bi);
        assert_eq!(oii[1], ii);
        assert_eq!(obv[2], bv);
        assert_eq!(odim, [0, 1, 3]);
        assert_eq!(ow[0].p_buffer_info, &obi[0]);
        assert_eq!(ow[1].p_image_info, &oii[1]);
        assert_eq!(ow[2].p_texel_buffer_view, &obv[2]);
        assert_eq!(ow[0].dst_binding, 2);
        assert_eq!(ow[1].dst_binding, 5);
        assert_eq!(ow[2].dst_binding, 8);
    }

    #[test]
    fn precollected_imgs_dedup_and_guards() {
        let mut c = new_cache();
        let k = sample_key(0xa001);
        let r = sample_res();
        let e = sample_entries(21);
        let mut out = [PnVkbDescEntry::default(); 4];
        const IMG_A: u64 = 0xbeef_0001;
        const IMG_B: u64 = 0xbeef_0002;

        // Buffer texture flag refuses to cache.
        assert_eq!(c.store_precollected(1, &k, &r, &e, &[IMG_A], true), 0);
        // Overflow (> PN_VKB_REUSE_MAX_IMGS) refuses to cache cleanly.
        let too_many = [IMG_A; PN_VKB_REUSE_MAX_IMGS + 1];
        assert_eq!(c.store_precollected(1, &k, &r, &e, &too_many, false), 0);
        // Null image pointer refuses to cache cleanly.
        assert_eq!(c.store_precollected(1, &k, &r, &e, &[IMG_A, 0], false), 0);
        // Sampled binding present with empty imgs refuses to cache cleanly.
        assert_eq!(c.store_precollected(1, &k, &r, &e, &[], false), 0);

        // Cold-miss fb_imgs overlap refuses BEFORE evicting any bucket victim.
        let target_bucket = bucket_index(&k, &r);
        let mut colliding = vec![k];
        let mut probe = 0xa002u64;
        while colliding.len() < PN_VKB_REUSE_WAYS + 1 {
            let cand = sample_key(probe);
            if bucket_index(&cand, &r) == target_bucket {
                colliding.push(cand);
            }
            probe += 1;
        }
        for (i, ck) in colliding[..PN_VKB_REUSE_WAYS].iter().enumerate() {
            assert!(
                c.store_precollected(1, ck, &r, &sample_entries(i as u64 + 1), &[IMG_B], false) > 0
            );
        }
        c.set_fb_imgs(&[IMG_A]);
        assert_eq!(
            c.store_precollected(1, &colliding[PN_VKB_REUSE_WAYS], &r, &e, &[IMG_A], false),
            0
        );
        assert_eq!(c.stats().evicts, 0);
        c.set_fb_imgs(&[]);

        // Deduplication stores each unique pointer once and still triggers hit-path fb_imgs bypass.
        let g = c.store_precollected(1, &colliding[0], &r, &e, &[IMG_A, IMG_B, IMG_A], false);
        assert!(g > 0);
        let mut masked = colliding[0];
        stage_binding_epochs(&r, &mut masked);
        let slot = c.slots[BindReuseCache::bucket_range(1, target_bucket)]
            .iter()
            .find(|s| s.key == masked)
            .expect("slot present");
        assert_eq!(slot.tex_imgs, vec![IMG_A, IMG_B]);
        c.set_fb_imgs(&[IMG_A]);
        assert_eq!(
            c.lookup_with(true, 1, &colliding[0], &r, out.len(), |_| panic!(
                "must bypass when pre-collected image matches fb_imgs"
            )),
            LookupOutcome::InPassBypass
        );
        c.set_fb_imgs(&[]);
        assert_eq!(
            c.lookup_with(true, 1, &colliding[0], &r, out.len(), |es| out[..es.len()]
                .copy_from_slice(es)),
            LookupOutcome::Hit(2, g)
        );
    }

    #[test]
    fn store_vk_uses_zero_g_tmu_locks_even_for_far_tex_ids() {
        // An ID >= PN_TEX_GPU_IDS (1 << 20) would previously fall back to g_tmu inside
        // pn_vkb_reg_is_buffer, and collect_image_ptrs always acquired g_tmu.
        // With pre-collected imgs, pn_vkb_bind_reuse_store_vk succeeds with no texture host init.
        let mut r = sample_res();
        r[1].tid = (1 << 20) + 123;
        let mut k = sample_key(0xd00d);
        let (ie, re, se) = read_host_epochs();
        k.image_epoch = ie;
        k.reg_epoch = re;
        k.samp_epoch = se;
        let bi = PnVkbVkBufInfo {
            buffer: 0x1000,
            offset: 0,
            range: 0x100,
        };
        let ii = PnVkbVkImgInfo {
            sampler: 0x2000,
            image_view: 0x3000,
            image_layout: 1,
            _pad: 0,
        };
        let writes = [
            PnVkbVkWrite {
                s_type: VK_STYPE_WRITE_DESC,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: 0,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: 6,
                p_image_info: std::ptr::null(),
                p_buffer_info: &bi,
                p_texel_buffer_view: std::ptr::null(),
            },
            PnVkbVkWrite {
                s_type: VK_STYPE_WRITE_DESC,
                _pad: 0,
                p_next: 0,
                dst_set: 0,
                dst_binding: 16,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: 1,
                p_image_info: &ii,
                p_buffer_info: std::ptr::null(),
                p_texel_buffer_view: std::ptr::null(),
            },
        ];
        let dims = [0u8, 1u8];
        let mut entries = [PnVkbDescEntry::default(); 2];
        let img_ptr = 0xfeed_cafeusize as *const std::ffi::c_void;
        let imgs = [img_ptr];

        // SAFETY: local valid stack arrays and single-threaded test using stage 7.
        let g = unsafe {
            pn_vkb_bind_reuse_store_vk(
                7,
                &k,
                r.as_ptr(),
                r.len() as u32,
                0,
                writes.len() as u32,
                writes.as_ptr(),
                dims.as_ptr(),
                entries.as_mut_ptr(),
                imgs.as_ptr(),
                imgs.len() as u32,
                false,
            )
        };
        assert!(g > 0);
        // has_buf_tex = true refuses cleanly with zero locks.
        let g_buf = unsafe {
            pn_vkb_bind_reuse_store_vk(
                7,
                &k,
                r.as_ptr(),
                r.len() as u32,
                0,
                writes.len() as u32,
                writes.as_ptr(),
                dims.as_ptr(),
                entries.as_mut_ptr(),
                imgs.as_ptr(),
                imgs.len() as u32,
                true,
            )
        };
        assert_eq!(g_buf, 0);
    }

    #[test]
    fn hit_while_ub_q_nonzero_with_unchanged_flush_epoch() {
        let mut c = new_cache();
        let vs_k = sample_key(0x1010);
        let fs_k = sample_key(0x2020);
        let vs_r = sample_res();
        let fs_r = [PnVkbStageRes {
            what: VKA_R_TEX,
            desc: VK_DESC_COMBINED_IMAGE_SAMPLER,
            dim: 1,
            binding: 16,
            tid: 42,
            sid: 7,
            ..Default::default()
        }];
        let vs_e = sample_entries(1);
        let fs_e = [sample_entries(2)[1]];
        let mut out = [PnVkbDescEntry::default(); 4];

        let g_vs = c.store(0, &vs_k, &vs_r, &vs_e);
        let g_fs = c.store(1, &fs_k, &fs_r, &fs_e);
        assert!(g_vs > 0 && g_fs > 0);

        // Simulate OP_UPDATE_UB touching the VS UBO while gw_seq (vka_tex_gw_other) and
        // ub_flush_epoch stay unchanged: VS must rebuild, FS stays hot.
        c.invalidate_ub(0x1040, 0x20, 65536);
        assert!(c.lookup(true, 0, &vs_k, &vs_r, &mut out).is_none());
        assert_eq!(c.lookup(true, 1, &fs_k, &fs_r, &mut out), Some((1, g_fs)));

        // Re-storing VS with the deferred shadow succeeds and hits while ub_flush_epoch is unchanged.
        let vs_shadow = sample_entries(9);
        let g_vs2 = c.store(0, &vs_k, &vs_r, &vs_shadow);
        assert!(g_vs2 > 0);
        assert_eq!(c.lookup(true, 0, &vs_k, &vs_r, &mut out), Some((2, g_vs2)));
        assert_eq!(&out[..2], &vs_shadow);
    }

    #[test]
    fn invalidate_ub_targets_only_overlapping_slots_and_stages() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];

        let k_a = sample_key(0xaa01);
        let r_a = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x1000,
            size: 0x100,
            ..Default::default()
        }];
        let e_a = [sample_entries(1)[0]];

        let k_b = sample_key(0xbb02);
        let r_b = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x2000,
            size: 0x100,
            ..Default::default()
        }];
        let e_b = [sample_entries(2)[0]];

        let k_ssbo_hit = sample_key(0xcc03);
        let r_ssbo_hit = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_STORAGE_BUFFER,
            binding: 1,
            addr: 0x10f0,
            size: 0x40,
            ..Default::default()
        }];
        let e_ssbo = [PnVkbDescEntry {
            a: 0x5555,
            b: 0,
            c: 0x40,
            binding: 1,
            elem: 0,
            desc_type: u16::from(VK_DESC_STORAGE_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];

        let k_ssbo_miss = sample_key(0xdd04);
        let r_ssbo_miss = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_STORAGE_BUFFER,
            binding: 1,
            addr: 0x3000,
            size: 0x40,
            ..Default::default()
        }];

        let k_tex = sample_key(0xee05);
        let r_tex = [PnVkbStageRes {
            what: VKA_R_TEX,
            desc: VK_DESC_COMBINED_IMAGE_SAMPLER,
            dim: 1,
            binding: 16,
            tid: 9,
            sid: 1,
            ..Default::default()
        }];
        let e_tex = [sample_entries(3)[1]];

        assert!(c.store(0, &k_a, &r_a, &e_a) > 0);
        assert!(c.store(0, &k_b, &r_b, &e_b) > 0);
        assert!(c.store(2, &k_ssbo_hit, &r_ssbo_hit, &e_ssbo) > 0);
        assert!(c.store(2, &k_ssbo_miss, &r_ssbo_miss, &e_ssbo) > 0);
        assert!(c.store(1, &k_tex, &r_tex, &e_tex) > 0);

        // Adjacent non-overlapping write [0x1100, 0x1200) hits only r_ssbo_hit [0x10f0, 0x1130).
        c.invalidate_ub(0x1100, 0x100, 65536);
        assert!(c.lookup(true, 0, &k_a, &r_a, &mut out).is_some());
        assert!(c.lookup(true, 0, &k_b, &r_b, &mut out).is_some());
        assert!(
            c.lookup(true, 2, &k_ssbo_hit, &r_ssbo_hit, &mut out)
                .is_none()
        );
        assert!(
            c.lookup(true, 2, &k_ssbo_miss, &r_ssbo_miss, &mut out)
                .is_some()
        );
        assert!(c.lookup(true, 1, &k_tex, &r_tex, &mut out).is_some());

        // Overlapping write on last byte of k_a invalidates k_a only.
        c.invalidate_ub(0x10ff, 1, 65536);
        assert!(c.lookup(true, 0, &k_a, &r_a, &mut out).is_none());
        assert!(c.lookup(true, 0, &k_b, &r_b, &mut out).is_some());
        assert!(c.lookup(true, 1, &k_tex, &r_tex, &mut out).is_some());
    }

    #[test]
    fn invalidate_ub_clears_fast_push_only_when_active_slot_invalidated() {
        let mut c = new_cache();
        let k_active = sample_key(0x1100);
        let r_active = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x4000,
            size: 0x100,
            ..Default::default()
        }];
        let e_active = [sample_entries(1)[0]];

        let k_other = sample_key(0x2200);
        let r_other = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x8000,
            size: 0x100,
            ..Default::default()
        }];
        let e_other = [sample_entries(2)[0]];

        let g_active = c.store(0, &k_active, &r_active, &e_active);
        let g_other = c.store(0, &k_other, &r_other, &e_other);
        assert!(g_active > 0 && g_other > 0 && g_active != g_other);

        let mut idx = [0u32; 4];
        c.push_diff(false, 0x99, &e_active, true, &mut idx);
        let gens = [g_active, 0, 0, 0, 0, 0, 0, 0];
        c.push_fast_record(false, 0x99, &gens);
        assert!(c.push_fast_check(false, 0x99, &gens));

        // Invalidating an unrelated slot keeps fast push intact.
        c.invalidate_ub(0x8010, 0x10, 65536);
        assert!(c.push_fast_check(false, 0x99, &gens));

        // Invalidating the active slot clears both fast_valid and push[0].count.
        c.invalidate_ub(0x4010, 0x10, 65536);
        assert!(!c.push_fast_check(false, 0x99, &gens));
        assert_eq!(c.push[0].count, 0);
    }

    #[test]
    fn invalidate_ub_handles_unsized_and_rounded_ubos_conservatively() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];

        // Sized UBO whose descriptor range was rounded up (e.c = 0x100 > r.size = 0x40).
        let k_round = sample_key(0x3001);
        let r_round = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x10_000,
            size: 0x40,
            ..Default::default()
        }];
        let e_round = [PnVkbDescEntry {
            a: 0x1,
            b: 0,
            c: 0x100,
            binding: 0,
            elem: 0,
            desc_type: u16::from(VK_DESC_UNIFORM_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];
        assert!(c.store(0, &k_round, &r_round, &e_round) > 0);
        c.invalidate_ub(0x10_0c0, 0x10, 65536);
        assert!(c.lookup(true, 0, &k_round, &r_round, &mut out).is_none());

        // Unsized UBO (r.size == 0) expands to ub_range even when e.c is smaller.
        let k_unsized = sample_key(0x3002);
        let r_unsized = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x20_000,
            size: 0,
            ..Default::default()
        }];
        let e_small = [PnVkbDescEntry {
            a: 0x2,
            b: 0,
            c: 0x100,
            binding: 0,
            elem: 0,
            desc_type: u16::from(VK_DESC_UNIFORM_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];
        assert!(c.store(0, &k_unsized, &r_unsized, &e_small) > 0);
        c.invalidate_ub(0x2f_000, 0x10, 0x1_0000);
        assert!(
            c.lookup(true, 0, &k_unsized, &r_unsized, &mut out)
                .is_none()
        );

        // Unsized UBO with ub_range == 0 fails closed to u64::MAX (still spares earlier addrs).
        assert!(c.store(0, &k_unsized, &r_unsized, &[]) > 0);
        c.invalidate_ub(0x1000, 0x100, 0);
        assert!(
            c.lookup(true, 0, &k_unsized, &r_unsized, &mut out)
                .is_some()
        );
        c.invalidate_ub(0x90_000, 0x10, 0);
        assert!(
            c.lookup(true, 0, &k_unsized, &r_unsized, &mut out)
                .is_none()
        );

        // Unsized read-only SSBO with zero descriptor range goes to unsized_ssbo_slots (not wide_bufs).
        let k_ssbo = sample_key(0x3003);
        let r_ssbo = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_STORAGE_BUFFER,
            binding: 1,
            addr: 0x40_000,
            size: 0,
            ..Default::default()
        }];
        assert!(c.store(0, &k_ssbo, &r_ssbo, &[]) > 0);
        assert!(c.wide_bufs.slots.is_empty());
        assert_eq!(c.unsized_ssbo_slots.slots.len(), 1);
        // Normal OP_UPDATE_UB (ub_range > 0) does not falsely mass-invalidate unsized RO SSBOs.
        c.invalidate_ub(0x50_000, 0x10, 65536);
        assert!(c.lookup(true, 0, &k_ssbo, &r_ssbo, &mut out).is_some());
        // Full/unknown ub_range == 0 still fails closed.
        c.invalidate_ub(0x50_000, 0x10, 0);
        assert!(c.lookup(true, 0, &k_ssbo, &r_ssbo, &mut out).is_none());
    }

    #[test]
    fn invalidate_ub_caps_unsized_ub_at_maxwell_limit_and_keeps_larger_ec() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let r_unsized = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x100_000,
            size: 0,
            ..Default::default()
        }];

        // Large ub_range (1 MiB) with small e.c caps expansion at 65536 bytes.
        let k_cap = sample_key(0x3101);
        let e_small = [PnVkbDescEntry {
            a: 0x1,
            b: 0,
            c: 0x100,
            binding: 0,
            elem: 0,
            desc_type: u16::from(VK_DESC_UNIFORM_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];
        assert!(c.store(0, &k_cap, &r_unsized, &e_small) > 0);
        c.invalidate_ub(0x100_000 + MAXWELL_UB_MAX, 0x10, 1 << 20);
        assert!(c.lookup(true, 0, &k_cap, &r_unsized, &mut out).is_some());
        c.invalidate_ub(0x100_000 + MAXWELL_UB_MAX - 1, 1, 1 << 20);
        assert!(c.lookup(true, 0, &k_cap, &r_unsized, &mut out).is_none());

        // When e.c > MAXWELL_UB_MAX, br.len.max(ub_range.min(MAXWELL_UB_MAX)) still covers e.c.
        let k_big = sample_key(0x3102);
        let e_big = [PnVkbDescEntry {
            a: 0x2,
            b: 0,
            c: 0x20_000,
            binding: 0,
            elem: 0,
            desc_type: u16::from(VK_DESC_UNIFORM_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];
        assert!(c.store(0, &k_big, &r_unsized, &e_big) > 0);
        c.invalidate_ub(0x118_000, 0x10, 1 << 20);
        assert!(c.lookup(true, 0, &k_big, &r_unsized, &mut out).is_none());

        // ub_range == 0 still fails closed to u64::MAX.
        assert!(c.store(0, &k_cap, &r_unsized, &e_small) > 0);
        c.invalidate_ub(0x500_000, 0x10, 0);
        assert!(c.lookup(true, 0, &k_cap, &r_unsized, &mut out).is_none());
    }

    #[test]
    fn invalidate_ub_zero_size_overflow_and_flush_epoch() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let k = sample_key(0x4001);
        let r = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: u64::MAX - 0x100,
            size: 0x80,
            ..Default::default()
        }];
        let e = [sample_entries(1)[0]];
        assert!(c.store(0, &k, &r, &e) > 0);
        assert_eq!(c.stage_has_buf, 1);

        // size == 0 is a no-op.
        c.invalidate_ub(u64::MAX - 0x100, 0, 65536);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());

        // Near-overflow dst + size saturates cleanly and invalidates overlapping high slot.
        c.invalidate_ub(u64::MAX - 0x90, 0x200, 65536);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());
        // Last buffer slot in stage 0 was invalidated so bit 0 self-clears.
        assert_eq!(c.stage_has_buf, 0);

        // ub_flush_epoch bump invalidates pre-flush slots even without invalidate_ub.
        assert!(c.store(0, &k, &r, &e) > 0);
        let mut k_flushed = k;
        k_flushed.ub_flush_epoch += 1;
        assert!(c.lookup(true, 0, &k_flushed, &r, &mut out).is_none());
    }

    #[test]
    fn pure_buffer_stage_hits_across_texture_epoch_churn() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let k = sample_key(0x5001);
        let r = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x2000,
            size: 0x100,
            ..Default::default()
        }];
        let e = [sample_entries(1)[0]];

        let g = c.store_if_epochs_unchanged(
            0,
            &k,
            (k.image_epoch + 99, k.reg_epoch + 88, k.samp_epoch + 77),
            &r,
            &e,
        );
        assert!(g > 0);

        let mut churned = k;
        churned.image_epoch += 160;
        churned.reg_epoch += 160;
        churned.samp_epoch += 160;
        assert_eq!(c.lookup(true, 0, &churned, &r, &mut out), Some((1, g)));
        assert_eq!(&out[..1], &e);

        // Buffer epoch bumps must still invalidate the pure-buffer stage.
        let mut buf_bump = churned;
        buf_bump.mem_seg_gen += 1;
        assert!(c.lookup(true, 0, &buf_bump, &r, &mut out).is_none());
    }

    #[test]
    fn sampled_image_and_sampler_epochs_masked_independently() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let k = sample_key(0x5002);

        // Sampled image without sampler (VK_DESC_SAMPLED_IMAGE) ignores samp_epoch only.
        let r_img_only = [PnVkbStageRes {
            what: VKA_R_TEX,
            desc: VK_DESC_SAMPLED_IMAGE,
            dim: 1,
            binding: 16,
            tid: 42,
            sid: 0,
            ..Default::default()
        }];
        let e_img = [sample_entries(2)[1]];
        // TOCTOU rejections: sampled-image-only rejects image_epoch or reg_epoch drift,
        // and accepts samp_epoch drift.
        assert_eq!(
            c.store_if_epochs_unchanged(
                1,
                &k,
                (k.image_epoch + 1, k.reg_epoch, k.samp_epoch),
                &r_img_only,
                &e_img,
            ),
            0
        );
        assert_eq!(
            c.store_if_epochs_unchanged(
                1,
                &k,
                (k.image_epoch, k.reg_epoch + 1, k.samp_epoch),
                &r_img_only,
                &e_img,
            ),
            0
        );
        assert!(c.lookup(true, 1, &k, &r_img_only, &mut out).is_none());
        let g_img = c.store_if_epochs_unchanged(
            1,
            &k,
            (k.image_epoch, k.reg_epoch, k.samp_epoch + 50),
            &r_img_only,
            &e_img,
        );
        assert!(g_img > 0);
        let mut k_samp = k;
        k_samp.samp_epoch += 99;
        assert_eq!(
            c.lookup(true, 1, &k_samp, &r_img_only, &mut out),
            Some((1, g_img))
        );
        let mut k_ie = k;
        k_ie.image_epoch += 1;
        assert!(c.lookup(true, 1, &k_ie, &r_img_only, &mut out).is_none());
        let mut k_re = k;
        k_re.reg_epoch += 1;
        assert!(c.lookup(true, 1, &k_re, &r_img_only, &mut out).is_none());

        // Sampler-only descriptor (bind_walk.rs sets what = VKA_R_TEX, tid = 0, sid != 0)
        // ignores image_epoch and reg_epoch, but invalidates on samp_epoch.
        let r_samp_only = [PnVkbStageRes {
            what: VKA_R_TEX,
            desc: VK_DESC_SAMPLER,
            binding: 17,
            tid: 0,
            sid: 7,
            ..Default::default()
        }];
        // TOCTOU rejection: sampler-only rejects samp_epoch drift, and accepts
        // image_epoch/reg_epoch drift.
        assert_eq!(
            c.store_if_epochs_unchanged(
                2,
                &k,
                (k.image_epoch, k.reg_epoch, k.samp_epoch + 1),
                &r_samp_only,
                &e_img,
            ),
            0
        );
        assert!(c.lookup(true, 2, &k, &r_samp_only, &mut out).is_none());
        let g_samp = c.store_if_epochs_unchanged(
            2,
            &k,
            (k.image_epoch + 10, k.reg_epoch + 20, k.samp_epoch),
            &r_samp_only,
            &e_img,
        );
        assert!(g_samp > 0);
        let mut k_img_reg = k;
        k_img_reg.image_epoch += 5;
        k_img_reg.reg_epoch += 5;
        assert_eq!(
            c.lookup(true, 2, &k_img_reg, &r_samp_only, &mut out),
            Some((1, g_samp))
        );
        assert!(c.lookup(true, 2, &k_samp, &r_samp_only, &mut out).is_none());

        // Combined image sampler depends on all three epochs.
        let r_comb = [PnVkbStageRes {
            what: VKA_R_TEX,
            desc: VK_DESC_COMBINED_IMAGE_SAMPLER,
            dim: 1,
            binding: 16,
            tid: 42,
            sid: 7,
            ..Default::default()
        }];
        assert!(c.store(3, &k, &r_comb, &e_img) > 0);
        assert!(c.lookup(true, 3, &k_ie, &r_comb, &mut out).is_none());
        assert!(c.lookup(true, 3, &k_re, &r_comb, &mut out).is_none());
        assert!(c.lookup(true, 3, &k_samp, &r_comb, &mut out).is_none());
        assert!(c.lookup(true, 3, &k, &r_comb, &mut out).is_some());
    }

    #[test]
    fn enlarged_cache_holds_512_distinct_keys_with_zero_evictions() {
        assert_eq!(PN_VKB_REUSE_BUCKETS, 256);
        assert_eq!(PN_VKB_REUSE_WAYS, 4);
        assert!(std::mem::size_of::<BindReuseCache>() < 4096);

        let mut c = new_cache();
        let r = sample_res();
        let mut out = [PnVkbDescEntry::default(); 4];
        let mut counts = [0usize; PN_VKB_REUSE_BUCKETS];
        let mut keys = Vec::with_capacity(512);
        let mut probe = 0x20_0000u64;
        while keys.len() < 512 {
            let k = sample_key(probe);
            probe += 1;
            let b = bucket_index(&k, &r);
            if counts[b] < PN_VKB_REUSE_WAYS {
                counts[b] += 1;
                keys.push(k);
            }
        }
        for (i, k) in keys.iter().enumerate() {
            assert!(c.store(1, k, &r, &sample_entries(i as u64)) > 0);
        }
        assert_eq!(c.stats().evicts, 0);
        for (i, k) in keys.iter().enumerate() {
            let hit = c
                .lookup(true, 1, k, &r, &mut out)
                .expect("key must stay resident");
            assert_eq!(hit.0, 2);
            assert_eq!(&out[..2], &sample_entries(i as u64));
        }
        assert_eq!(c.stats().hits, 512);
        assert_eq!(c.stats().misses, 0);
        assert_eq!(c.stats().evicts, 0);
    }

    #[test]
    fn invalidate_ub_fast_index_straddling_pages_and_wide_ssbo() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];

        // UBO straddling the 64 KiB boundary between page 1 and page 2.
        let k_straddle = sample_key(0x6001);
        let r_straddle = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x1_ff80,
            size: 0x100,
            ..Default::default()
        }];
        let e_ubo = [sample_entries(1)[0]];

        // Wide read-only SSBO spanning > UB_MAX_INDEXED_PAGES (1 MiB -> wide_bufs).
        let k_wide = sample_key(0x6002);
        let r_wide = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_STORAGE_BUFFER,
            binding: 1,
            addr: 0x100_0000,
            size: 0x10_0000,
            ..Default::default()
        }];
        let e_ssbo = [PnVkbDescEntry {
            a: 0x4444,
            b: 0,
            c: 0x10_0000,
            binding: 1,
            elem: 0,
            desc_type: u16::from(VK_DESC_STORAGE_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];

        // Unrelated page 10.
        let k_other = sample_key(0x6003);
        let r_other = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0xa_0000,
            size: 0x100,
            ..Default::default()
        }];

        assert!(c.store(0, &k_straddle, &r_straddle, &e_ubo) > 0);
        assert!(c.store(1, &k_wide, &r_wide, &e_ssbo) > 0);
        assert!(c.store(2, &k_other, &r_other, &e_ubo) > 0);
        assert_eq!(c.stage_buf_count[0], 1);
        assert_eq!(c.stage_buf_count[1], 1);
        assert_eq!(c.stage_buf_count[2], 1);

        // Update in page 2 overlapping tail of k_straddle must invalidate only k_straddle.
        c.invalidate_ub(0x2_0040, 0x20, 65536);
        assert!(
            c.lookup(true, 0, &k_straddle, &r_straddle, &mut out)
                .is_none()
        );
        assert!(c.lookup(true, 1, &k_wide, &r_wide, &mut out).is_some());
        assert!(c.lookup(true, 2, &k_other, &r_other, &mut out).is_some());
        assert_eq!(c.stage_buf_count[0], 0);
        assert_eq!(c.stage_has_buf & 1, 0);

        // Update hitting the middle of the wide SSBO invalidates it via wide_bufs.
        c.invalidate_ub(0x108_0000, 0x100, 65536);
        assert!(c.lookup(true, 1, &k_wide, &r_wide, &mut out).is_none());
        assert!(c.lookup(true, 2, &k_other, &r_other, &mut out).is_some());
        assert_eq!(c.stage_buf_count[1], 0);

        // Re-insert wide and straddle, then run a huge multi-MB invalidation (> UB_MAX_SCAN_PAGES).
        assert!(c.store(0, &k_straddle, &r_straddle, &e_ubo) > 0);
        assert!(c.store(2, &k_other, &r_other, &e_ubo) > 0);
        c.invalidate_ub(0x0, 0x20_0000, 65536);
        assert!(
            c.lookup(true, 0, &k_straddle, &r_straddle, &mut out)
                .is_none()
        );
        assert!(c.lookup(true, 2, &k_other, &r_other, &mut out).is_none());
        assert_eq!(c.stage_has_buf, 0);
    }

    #[test]
    fn invalidate_ub_overwrite_and_reset_keep_index_clean() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let k = sample_key(0x7001);
        let r1 = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x1_0000,
            size: 0x100,
            ..Default::default()
        }];
        let r2 = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x5_0000,
            size: 0x100,
            ..Default::default()
        }];
        let e = [sample_entries(1)[0]];

        // Repeatedly overwrite the same key in page 1; bucket must hold at most 1 entry.
        for tag in 0..16u64 {
            assert!(c.store(0, &k, &r1, &[sample_entries(tag)[0]]) > 0);
        }
        assert_eq!(c.stage_buf_count[0], 1);
        assert_eq!(c.page_buckets[ub_page_bucket(1)].slots.len(), 1);

        // Overwrite same bucket with a pure-texture stage via LRU eviction -> unindexes cleanly.
        let b = bucket_index(&k, &r1);
        let mut colliding = vec![k];
        let mut probe = 0x7002u64;
        while colliding.len() < PN_VKB_REUSE_WAYS {
            let cand = sample_key(probe);
            if bucket_index(&cand, &r1) == b {
                colliding.push(cand);
            }
            probe += 1;
        }
        for ck in &colliding[1..] {
            assert!(c.store(0, ck, &r1, &e) > 0);
        }
        assert_eq!(c.stage_buf_count[0], PN_VKB_REUSE_WAYS as u32);
        let r_tex = [PnVkbStageRes {
            what: VKA_R_TEX,
            desc: VK_DESC_COMBINED_IMAGE_SAMPLER,
            dim: 1,
            binding: 16,
            tid: 1,
            sid: 1,
            ..Default::default()
        }];
        let mut tex_key = sample_key(0x7500);
        while bucket_index(&tex_key, &r_tex) != b {
            tex_key.shader_key += 1;
        }
        assert!(c.store(0, &tex_key, &r_tex, &[sample_entries(9)[1]]) > 0);
        assert_eq!(c.stage_buf_count[0], (PN_VKB_REUSE_WAYS - 1) as u32);
        assert_eq!(
            c.page_buckets[ub_page_bucket(1)].slots.len(),
            PN_VKB_REUSE_WAYS - 1
        );

        // Invalidating page 1 clears the remaining buffer slots; pure-texture slot stays live.
        c.invalidate_ub(0x1_0010, 0x10, 65536);
        assert_eq!(c.stage_buf_count[0], 0);
        assert_eq!(c.stage_has_buf, 0);
        assert!(c.lookup(true, 0, &tex_key, &r_tex, &mut out).is_some());

        // Storing into page 5 only responds to page 5, not old page 1.
        assert!(c.store(0, &k, &r2, &e) > 0);
        assert_eq!(c.stage_buf_count[0], 1);
        // Old page 1 does NOT affect the new page 5 entry.
        c.invalidate_ub(0x1_0010, 0x10, 65536);
        assert!(c.lookup(true, 0, &k, &r2, &mut out).is_some());
        // New page 5 DOES invalidate it.
        c.invalidate_ub(0x5_0010, 0x10, 65536);
        assert!(c.lookup(true, 0, &k, &r2, &mut out).is_none());
        assert_eq!(c.stage_buf_count[0], 0);
        assert_eq!(c.stage_has_buf, 0);

        // Reset zeroes stage_buf_count and stage_has_buf, and next_gen wrap resets safely.
        assert!(c.store(0, &k, &r1, &e) > 0);
        c.reset();
        assert_eq!(c.stage_buf_count[0], 0);
        assert_eq!(c.stage_has_buf, 0);
        assert!(c.lookup(true, 0, &k, &r1, &mut out).is_none());

        assert!(c.store(0, &k, &r1, &e) > 0);
        c.next_gen = u64::MAX;
        assert!(c.store(0, &k, &r2, &e) > 0);
        assert!(c.lookup(true, 0, &k, &r1, &mut out).is_none());
        assert!(c.lookup(true, 0, &k, &r2, &mut out).is_some());
    }

    #[test]
    fn invalidate_ub_handles_page_bucket_hash_collisions() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let p_a = 1u64;
        let bucket = ub_page_bucket(p_a);
        let mut p_b = 2u64;
        while ub_page_bucket(p_b) != bucket {
            p_b += 1;
        }
        let k_a = sample_key(0x8001);
        let k_b = sample_key(0x8002);
        let r_a = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: p_a << UB_PAGE_SHIFT,
            size: 0x100,
            ..Default::default()
        }];
        let r_b = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: p_b << UB_PAGE_SHIFT,
            size: 0x100,
            ..Default::default()
        }];
        let e = [sample_entries(1)[0]];

        assert!(c.store(0, &k_a, &r_a, &e) > 0);
        assert!(c.store(0, &k_b, &r_b, &e) > 0);
        assert_eq!(c.page_buckets[bucket].slots.len(), 2);

        // Invalidating p_a must NOT touch p_b despite sharing the bucket.
        c.invalidate_ub(p_a << UB_PAGE_SHIFT, 0x40, 65536);
        assert!(c.lookup(true, 0, &k_a, &r_a, &mut out).is_none());
        assert!(c.lookup(true, 0, &k_b, &r_b, &mut out).is_some());
        assert_eq!(c.page_buckets[bucket].slots.len(), 1);
    }

    #[test]
    fn adaptive_shader_bypass_triggers_below_20pct_and_resets() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let k_low = sample_key(0x9001);
        let k_good = sample_key(0x9002);
        let r = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x20000,
            size: 0x100,
            ..Default::default()
        }];
        let e = [sample_entries(1)[0]];

        // 32 consecutive misses trigger bypass on k_low.
        for _ in 0..SHADER_BYPASS_MIN_MISSES {
            assert!(c.lookup(true, 0, &k_low, &r, &mut out).is_none());
        }
        // Storing while bypassed is skipped (returns 0), and lookups count as bypass.
        assert_eq!(c.store(0, &k_low, &r, &e), 0);
        let bypass_before = c.stats.bypass;
        assert!(c.lookup(true, 0, &k_low, &r, &mut out).is_none());
        assert_eq!(c.stats.bypass, bypass_before + 1);

        // k_good with 25% hit rate (10 hits / 32 misses -> 10*4 >= 32) stays active.
        assert!(c.store(0, &k_good, &r, &e) > 0);
        for _ in 0..10 {
            assert!(c.lookup(true, 0, &k_good, &r, &mut out).is_some());
        }
        let mut miss_k = k_good;
        for i in 0..SHADER_BYPASS_MIN_MISSES {
            miss_k.s_push = 100 + u64::from(i);
            assert!(c.lookup(true, 0, &miss_k, &r, &mut out).is_none());
        }
        assert!(c.lookup(true, 0, &k_good, &r, &mut out).is_some());

        // Reset retains bypass state across submissions until counters decay past 1024.
        c.reset();
        assert_eq!(c.store(0, &k_low, &r, &e), 0);
        // Simulate sustained churn reaching the 1024 decay threshold.
        let idx = shader_stat_slot(k_low.shader_key);
        let way = c.shader_stats[idx]
            .iter_mut()
            .find(|s| s.key == k_low.shader_key)
            .expect("k_low must be tracked");
        way.hits = 256;
        way.misses = 768;
        c.reset();
        let way = c.shader_stats[idx]
            .iter()
            .find(|s| s.key == k_low.shader_key)
            .expect("k_low must remain tracked after decay");
        assert_eq!((way.hits, way.misses), (128, 384));
        assert!(c.store(0, &k_low, &r, &e) > 0);
    }

    #[test]
    fn unbounded_ssbo_range_does_not_flood_wide_bufs() {
        let mut c = new_cache();
        let k = sample_key(0x7001);
        let r = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_STORAGE_BUFFER,
            binding: 1,
            addr: 0x200_0000,
            size: 0x1000, // 4 KiB declared
            ..Default::default()
        }];
        let e = [PnVkbDescEntry {
            a: 0x5555,
            b: 0,
            c: 0x800_0000, // 128 MiB from DM_VK_SB_UNBOUNDED=1
            binding: 1,
            elem: 0,
            desc_type: u16::from(VK_DESC_STORAGE_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];
        assert!(c.store(0, &k, &r, &e) > 0);
        assert!(
            c.wide_bufs.slots.is_empty(),
            "declared 4 KiB SSBO must stay in page bucket"
        );
        // Unrelated single-page UB update leaves the SSBO cached.
        let mut out = [PnVkbDescEntry::default(); 4];
        c.invalidate_ub(0x205_0000, 0x100, 65536);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());
        // Overlapping single-page UB update invalidates it via the page bucket.
        c.invalidate_ub(0x200_0100, 0x40, 65536);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());
    }

    #[test]
    fn lookup_vk_returns_bypass_for_bypassed_and_uncacheable_stages() {
        let mut k = sample_key(0xb00b_0001);
        let r_cacheable = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_UNIFORM_BUFFER,
            binding: 0,
            addr: 0x30_0000,
            size: 0x100,
            ..Default::default()
        }];
        let r_uncacheable = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_STORAGE_BUFFER,
            flags: DMSH_VK_BF_RW,
            binding: 0,
            addr: 0x30_0000,
            size: 0x100,
            ..Default::default()
        }];
        let mut entries = [PnVkbDescEntry::default(); 2];
        let mut cnt = 0u32;
        let mut entry_gen = 0u64;

        unsafe {
            // Disabled lookup returns PN_VKB_LOOKUP_BYPASS (-2).
            let rc_off = pn_vkb_bind_reuse_lookup_vk(
                false,
                6,
                &mut k,
                r_cacheable.as_ptr(),
                r_cacheable.len() as u32,
                0,
                entries.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                entries.as_mut_ptr(),
                &mut cnt,
                &mut entry_gen,
            );
            assert_eq!(rc_off, PN_VKB_LOOKUP_BYPASS);

            // Uncacheable stage (RW SSBO) returns PN_VKB_LOOKUP_BYPASS (-2) immediately.
            let rc_rw = pn_vkb_bind_reuse_lookup_vk(
                true,
                6,
                &mut k,
                r_uncacheable.as_ptr(),
                r_uncacheable.len() as u32,
                0,
                entries.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                entries.as_mut_ptr(),
                &mut cnt,
                &mut entry_gen,
            );
            assert_eq!(rc_rw, PN_VKB_LOOKUP_BYPASS);

            // Trigger adaptive bypass with SHADER_BYPASS_MIN_MISSES misses.
            for _ in 0..SHADER_BYPASS_MIN_MISSES {
                let rc = pn_vkb_bind_reuse_lookup_vk(
                    true,
                    6,
                    &mut k,
                    r_cacheable.as_ptr(),
                    r_cacheable.len() as u32,
                    0,
                    entries.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    entries.as_mut_ptr(),
                    &mut cnt,
                    &mut entry_gen,
                );
                assert_eq!(rc, PN_VKB_LOOKUP_MISS);
            }
            // Now bypassed: lookup_vk returns PN_VKB_LOOKUP_BYPASS (-2).
            let rc_bypass = pn_vkb_bind_reuse_lookup_vk(
                true,
                6,
                &mut k,
                r_cacheable.as_ptr(),
                r_cacheable.len() as u32,
                0,
                entries.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                entries.as_mut_ptr(),
                &mut cnt,
                &mut entry_gen,
            );
            assert_eq!(rc_bypass, PN_VKB_LOOKUP_BYPASS);

            // store_vk skips bypassed shader at line 1 (even before reading/packing w_arr).
            let g_bypass = pn_vkb_bind_reuse_store_vk(
                6,
                &k,
                r_cacheable.as_ptr(),
                r_cacheable.len() as u32,
                0,
                0,
                std::ptr::null(),
                std::ptr::null(),
                entries.as_mut_ptr(),
                std::ptr::null(),
                0,
                false,
            );
            assert_eq!(g_bypass, 0);
        }
    }

    #[test]
    fn unsized_sbuf_ubo_does_not_flood_wide_bufs_or_mass_invalidate() {
        let mut c = new_cache();
        let mut out = [PnVkbDescEntry::default(); 4];
        let k = sample_key(0x7101);
        let r = [PnVkbStageRes {
            what: VKA_R_BUF,
            desc: VK_DESC_STORAGE_BUFFER,
            binding: 2,
            addr: 0x400_0000,
            size: 0, // unsized SBUF_UBO
            ..Default::default()
        }];
        let e = [PnVkbDescEntry {
            a: 0x8888,
            b: 0,
            c: 16 * 1024 * 1024, // 16 MiB bi->range
            binding: 2,
            elem: 0,
            desc_type: u16::from(VK_DESC_STORAGE_BUFFER),
            kind: PN_VKB_DESC_BUF,
            dim: 0,
        }];
        assert!(c.store(0, &k, &r, &e) > 0);
        assert!(
            c.wide_bufs.slots.is_empty(),
            "unsized SBUF_UBO must not enter wide_bufs"
        );
        assert_eq!(c.unsized_ssbo_slots.slots.len(), 1);
        // Normal OP_UPDATE_UB does not scan or falsely invalidate the unsized RO SSBO.
        c.invalidate_ub(0x401_0000, 0x40, 65536);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_some());
        // Full invalidation (ub_range == 0) still invalidates it cleanly.
        c.invalidate_ub(0x401_0000, 0x40, 0);
        assert!(c.lookup(true, 0, &k, &r, &mut out).is_none());
    }

    #[test]
    fn live_list_prunes_zombie_refs_on_insert() {
        let mut c = new_cache();
        let r_multi = [
            PnVkbStageRes {
                what: VKA_R_BUF,
                desc: VK_DESC_UNIFORM_BUFFER,
                binding: 0,
                addr: 0x10_000, // page 1
                size: 0x100,
                ..Default::default()
            },
            PnVkbStageRes {
                what: VKA_R_BUF,
                desc: VK_DESC_UNIFORM_BUFFER,
                binding: 1,
                addr: 0x20_000, // page 2 (never invalidated directly)
                size: 0x100,
                ..Default::default()
            },
        ];
        let e = [sample_entries(1)[0]];
        let p2_bucket = ub_page_bucket(0x20_000 >> UB_PAGE_SHIFT);
        for i in 0..48u64 {
            let k = sample_key(0xc000 + i);
            assert!(c.store(0, &k, &r_multi, &e) > 0);
            // Invalidate via page 1 only: leaves a zombie ref in page 2's bucket.
            c.invalidate_ub(0x10_000, 0x10, 65536);
        }
        assert!(
            c.page_buckets[p2_bucket].slots.len() <= LiveList::INITIAL_PRUNE_AT,
            "zombie refs accumulated: {}",
            c.page_buckets[p2_bucket].slots.len()
        );
    }
}
