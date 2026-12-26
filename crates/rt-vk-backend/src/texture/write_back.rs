// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The GPU wrote an image: what the cache notes of it, and the image's way back into the texture's storage, where the CPU reads
//! it as it would on the console. A linear texture is copied back whole, of a block-linear one the levels that were rendered
//! ([`rt_texture::writeback`] says which can be, [`super::tiled_wb`] packs them). They wait until the submission ends, which
//! records one copy however often the GPU wrote.

use super::lifetime::cache;
use super::vk::*;
use super::{PnVkbTiledCopy, PnVkbTiledWb, Tex, tex};
use crate::diag::cfmt::{Hex, Ptr};
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout, PnNvnTexture};
use rt_memory::pool_late::pn_mem_late_over;
use rt_texture::alias_copies::PnTexAliasRect;
use rt_texture::bcn::is_bcn_nvn_format;
use rt_texture::cache::PnTexCache;
use rt_texture::deswizzle::nvn_tiled_level_bytes;
use rt_texture::format::nvn_block;
use rt_texture::image::PnTexImg;
use rt_texture::layout::tiled_level;
use rt_texture::linear::stride;
use rt_texture::live_images::{pn_tex_live_first, pn_tex_live_next};
use rt_texture::texlimit::gpu_wrote;
use rt_texture::upload::is_decoded;
use rt_texture::writeback::*;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};

/// Levels a write-back tells apart: the bits of a word.
const LEVELS: usize = u32::BITS as usize;
/// Runs of rows a linear texture's storage may be placed in.
const RUNS: usize = 8;

/// What the way back into the storage asks the replay for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbWriteBackHost {
    /// The cache's lock, taken (1) or let go of (0).
    pub lock: unsafe extern "C" fn(on: c_int),
    /// The GPU wrote `im`: for the texture readback of the companion runtime.
    pub written: unsafe extern "C" fn(im: *mut PnTexImg),
    /// As `PnVkbTexHost::gpu_run`, but only of memory that lies there itself, not through a virtual pool.
    pub placed_run:
        unsafe extern "C" fn(addr: u64, len: u64, buffer: *mut u64, offset: *mut u64) -> u64,
    /// The GPU needs an address for these bytes. It may wait for the thread that places them: without the cache's lock.
    pub place: unsafe extern "C" fn(addr: *const c_void, len: u64, why: *const c_char),
    /// Whether the replay may wait for the GPU here: it neither copies the pools nor has submissions behind a gate, which the
    /// wait would be for.
    pub may_wait: unsafe extern "C" fn() -> c_int,
    /// The command buffer being recorded, null = there is none any more.
    pub recording: unsafe extern "C" fn() -> *mut c_void,
    /// Counts rendered levels that did not get back.
    pub lost: *const AtomicU64,
}

/// A write of the GPU's.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbGpuWrite {
    /// The level of a colour target, -1 = any other write.
    pub level: c_int,
    /// The part written, null = all, for the copies into block-compressed aliases; or those are asked for later.
    pub part: *const PnTexAliasRect,
    pub alias_later: bool,
    /// A slot of the pool was written, through which a shader may write: no frame's drawing.
    pub by_slot: bool,
    /// Where the replay recorded it.
    pub file: *const c_char,
    pub line: c_int,
}

fn some(said: &AtomicU32, times: u32) -> bool {
    said.fetch_add(1, Relaxed) < times
}

/// Whether an image is a linear texture whose content goes back whole.
pub(super) fn is_linear_back(im: &PnTexImg) -> bool {
    img_wb_kind(
        im.d.flags as u32,
        !im.mem.is_null(),
        im.game_samples(),
        im.f.kind,
        im.f.bw,
        is_bcn_nvn_format(im.d.format),
    )
}

/// Pool flags disallowed for idle write-back of resting GPU-written images:
/// CPU_NO_ACCESS (0x1), GPU_NO_ACCESS (0x8), SHADER_CODE (0x40), PHYSICAL (0x100), VIRTUAL (0x200).
/// Normal CPU-accessible pools (e.g. CPU_UNCACHED/CPU_CACHED | GPU_CACHED = 0x22/0x24) stay eligible.
pub(super) const IDLE_POOL_DISALLOWED: u32 = 0x1 | 0x8 | 0x40 | 0x100 | 0x200;

/// Outcome of checking whether an image qualifies for idle write-back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdleWbCheck {
    Ok,
    Pool,
    Kind,
}

/// Pure pool eligibility predicate shared by linear and block-linear idle write-back.
pub(super) fn idle_wb_pool_ok(pgen_live_match: bool, pool_sparse: bool, pool_flags: u32) -> bool {
    pgen_live_match && !pool_sparse && (pool_flags & IDLE_POOL_DISALLOWED) == 0
}

/// Pure eligibility check for idle block-linear write-back (including `track == 0`).
pub(super) fn idle_tiled_wb_kind_check(kind: &PnTiledWbKindIn) -> IdleWbCheck {
    if !idle_wb_pool_ok(kind.pgen_live_match, kind.pool_sparse, kind.pool_flags) {
        IdleWbCheck::Pool
    } else if !tiled_wb_kind_layered(kind) {
        IdleWbCheck::Kind
    } else {
        IdleWbCheck::Ok
    }
}

/// Pure eligibility predicate for idle block-linear write-back of an image (including `track == 0`).
#[cfg(test)]
pub(super) fn idle_tiled_wb_kind_ok(kind: &PnTiledWbKindIn) -> bool {
    idle_tiled_wb_kind_check(kind) == IdleWbCheck::Ok
}

/// Whether opt-in mip/tiled write-back is active via startup `DM_VK_TEX_MIP_WRITEBACK`
/// or live `DM_VK_IMG_IDLE_WB`.
pub(super) fn tex_mip_writeback_enabled(cfg_enabled: bool, live_idle_wb: bool) -> bool {
    cfg_enabled || live_idle_wb
}

/// Every method here needs valid images and the cache's lock, but for [`Tex::write_back`].
impl Tex {
    /// Whether rendered levels of `im` can go back into block-linear storage. The pool, behind a lock, is asked only for an
    /// image that could.
    pub(super) unsafe fn is_tiled_back(&self, im: &PnTexImg) -> bool {
        let mut kind = PnTiledWbKindIn {
            track: im.track != 0,
            tf: im.tf != 0,
            tf_key: im.tf_key != 0,
            has_mem: !im.mem.is_null(),
            samples: im.game_samples(),
            layers: im.layers,
            target: im.d.target as u32,
            im_w: im.w,
            im_h: im.h,
            desc_w: im.d.width,
            desc_h: im.d.height,
            fmt_kind: im.f.kind,
            bw: im.f.bw,
            bh: im.f.bh,
            bpb: im.f.bpb,
            is_bcn_nvn: is_bcn_nvn_format(im.d.format),
            tex_flags: im.d.flags as u32,
            pgen_live_match: im.pgen != 0,
            pool_sparse: false,
            pool_flags: 0,
        };
        if !tiled_wb_kind(&kind) {
            return false;
        }
        let mut sparse = 0;
        // SAFETY: a plain query with room for its answers.
        let live =
            unsafe { (self.host.images.pool_live)(im.pool, &mut kind.pool_flags, &mut sparse) };
        kind.pool_sparse = sparse != 0;
        live == im.pgen && tiled_wb_kind(&kind)
    }

    /// Whether a linear texture's pool is live, non-sparse, and CPU-accessible for idle write-back.
    pub(super) unsafe fn is_linear_back_idle(&self, im: &PnTexImg) -> bool {
        if im.pgen == 0 {
            return false;
        }
        let (mut pool_flags, mut sparse) = (0u32, 0);
        // SAFETY: a plain query with room for its answers.
        let live = unsafe { (self.host.images.pool_live)(im.pool, &mut pool_flags, &mut sparse) };
        idle_wb_pool_ok(live == im.pgen, sparse != 0, pool_flags)
    }

    /// Classifies whether `im` (including untracked `track == 0` and multi-layer 2D array / cubemap
    /// textures up to 32 layers) qualifies for opt-in idle block-linear write-back into its live
    /// CPU-accessible storage pool. Checks image shape before taking the pool lock.
    pub(super) unsafe fn check_tiled_back_idle(&self, im: &PnTexImg) -> IdleWbCheck {
        let mut kind = PnTiledWbKindIn {
            track: true,
            tf: false,
            tf_key: false,
            has_mem: !im.mem.is_null(),
            samples: im.game_samples(),
            layers: im.layers,
            target: im.d.target as u32,
            im_w: im.w,
            im_h: im.h,
            desc_w: im.d.width,
            desc_h: im.d.height,
            fmt_kind: im.f.kind,
            bw: im.f.bw,
            bh: im.f.bh,
            bpb: im.f.bpb,
            is_bcn_nvn: is_bcn_nvn_format(im.d.format),
            tex_flags: im.d.flags as u32,
            pgen_live_match: true,
            pool_sparse: false,
            pool_flags: 0,
        };
        if !tiled_wb_kind_layered(&kind) {
            return IdleWbCheck::Kind;
        }
        if im.pgen == 0 {
            return IdleWbCheck::Pool;
        }
        let mut sparse = 0;
        // SAFETY: a plain query with room for its answers.
        let live =
            unsafe { (self.host.images.pool_live)(im.pool, &mut kind.pool_flags, &mut sparse) };
        kind.pool_sparse = sparse != 0;
        kind.pgen_live_match = live == im.pgen;
        idle_tiled_wb_kind_check(&kind)
    }

    /// Whether `im` (including untracked `track == 0` and multi-layer 2D array / cubemap textures
    /// up to 32 layers) qualifies for opt-in idle block-linear write-back into its live CPU-accessible
    /// storage pool. Live per-frame write-back keeps using [`Self::is_tiled_back`].
    pub(super) unsafe fn is_tiled_back_idle(&self, im: &PnTexImg) -> bool {
        // SAFETY: caller's contract.
        unsafe { self.check_tiled_back_idle(im) == IdleWbCheck::Ok }
    }

    /// Whether opt-in mip write-back (`DM_VK_TEX_MIP_WRITEBACK` or live `DM_VK_IMG_IDLE_WB`) is
    /// active and `im` qualifies for CPU-accessible GPU-painted write-back.
    #[allow(dead_code)]
    pub(super) unsafe fn is_mip_writeback_idle(&self, im: &PnTexImg, cfg_enabled: bool) -> bool {
        let live_on = self.live().is_some_and(|l| l.img_idle_wb.load(Relaxed));
        // SAFETY: caller's contract.
        tex_mip_writeback_enabled(cfg_enabled, live_on)
            && unsafe { self.check_tiled_back_idle(im) == IdleWbCheck::Ok }
    }

    /// The GPU wrote `im`: `level` of it as a colour target, `part` of it, or all.
    unsafe fn gpu_wrote(
        &self,
        c: *mut PnTexCache,
        im: *mut PnTexImg,
        w: &PnVkbGpuWrite,
        mut level: c_int,
        part: Option<&PnTexAliasRect>,
    ) {
        static SHARED: AtomicU32 = AtomicU32::new(0);
        static LARGE: AtomicU32 = AtomicU32::new(0);
        static LINEAR: AtomicU32 = AtomicU32::new(0);
        // SAFETY: a valid image, here to the end; its parent, too.
        let image = unsafe { &mut *im };
        if !image.par.is_null() {
            // the levels are the parent's; its aliases get all of it (a part's level is the parent's already)
            let of = if level >= 0 {
                level + image.lvk as c_int
            } else {
                -1
            };
            // SAFETY: as above.
            unsafe { self.gpu_wrote(c, image.par, w, of, None) };
            level = -1;
        }
        if image.is_video != 0 {
            return;
        }
        let site = || {
            // SAFETY: a file name of the replay's.
            let file = unsafe { CStr::from_ptr(w.file) };
            format!("{}:{}", file.to_string_lossy(), w.line)
        };
        let format = Hex(u64::from(image.d.format as u32));
        // It must have memory of its own before any write (vka_tex_own at the write's site).
        if image.m.z != 0 && some(&SHARED, 8) {
            self.say_red(&format!(
                "zero-shared image serial {} {}x{} format {format} written at {} without memory of its own (a write path without vka_tex_own): the images that share its memory see the write",
                image.serial,
                image.w,
                image.h,
                site()
            ));
        }
        if image.gpu_owned == 0 && image.m.size >= self.large_from() && some(&LARGE, 64) {
            self.log(format!(
                "large image serial {} {}x{} layers {} format {format} ({:.1} MiB): first GPU write at frame {} ({}), sampled by {} draws before, {} other textures over its storage",
                image.serial,
                image.w,
                image.h,
                image.layers,
                image.m.size as f64 / 1_048_576.0,
                self.frame(),
                site(),
                image.nsamp,
                image.novl
            ));
        }
        image.gpu_owned = 1;
        if !w.by_slot {
            gpu_wrote(&mut image.wr_last, &mut image.wr_run, self.frame());
        }
        // SAFETY: as the methods say, and plain calls.
        unsafe {
            self.follow_gpu_wrote(c, im);
            (*im).last_fence = (self.host.images.fence_last)();
            if !w.alias_later {
                self.alias_due(c, im, part);
            }
            (self.host.write_back.written)(im);
        }
        // SAFETY: as above.
        let image = unsafe { &mut *im };
        if is_linear_back(image) {
            if some(&LINEAR, 32) {
                self.log(format!(
                    "linear texture serial {} {}x{} format {format}: GPU write at frame {} ({}){}",
                    image.serial,
                    image.w,
                    image.h,
                    self.frame(),
                    site(),
                    if image.wb_pending != 0 {
                        ", a copy-back already queued"
                    } else {
                        ""
                    }
                ));
            }
            // SAFETY: as above.
            unsafe { (*c).write_back_due(im) };
            crate::tail::writes_back();
        } else if (0..LEVELS as c_int).contains(&level)
            && self.live().is_none_or(|l| l.tiled_wb.load(Relaxed) != 0)
            // SAFETY: as above.
            && unsafe { self.is_tiled_back(image) }
        {
            // SAFETY: as above.
            unsafe {
                (*c).write_back_due(im);
                crate::tail::writes_back();
                if (*im).wb_pending != 0 {
                    (*im).tiled_wb_levels |= 1 << level;
                }
            }
        }
    }

    /// `DM_VK_BIGIMG_MB`: the bytes from which an image is told of.
    fn large_from(&self) -> u64 {
        let mb = self.live().map_or(64.0, |l| {
            f64::from(f32::from_bits(l.bigimg_mb_bits.load(Relaxed)))
        });
        if mb > 0.0 {
            (mb * 1_048_576.0) as u64
        } else {
            u64::MAX
        }
    }

    /// Whether the `len` bytes at `at` lie in one placed buffer.
    fn is_placed(&self, at: u64, len: u64) -> bool {
        // SAFETY: a plain query.
        unsafe { (self.host.images.placed)(at, len, null_mut(), null_mut(), null_mut()) != 0 }
    }

    /// Level `level` of layer `layer` of the storage at `mem`, and the buffer over it when a level of `bytes` a block can be
    /// packed there.
    pub(super) fn level_back(
        &self,
        (d, l): (&PnNvnTexDesc, &PnNvnTexLayout),
        mem: u64,
        [level, layer]: [u32; 2],
        bytes: u32,
    ) -> PnTiledWbLevelIn {
        let t = tiled_level(d, l, level, layer);
        let mut at = PnTiledWbLevelIn {
            lv: level,
            ..Default::default()
        };
        if t.bpb == 0 {
            return at;
        }
        (at.row, at.rows, at.slices) = (t.row_bytes, t.rows, t.slices);
        (at.td, at.th, at.bpb) = (t.td, t.th, t.bpb);
        (at.base, at.gobs, at.geom_ok) = (t.base, t.gobs, true);
        at.bytes = nvn_tiled_level_bytes(t.gobs, t.rows, t.th);
        let packs = at.td == 0
            && at.slices == 1
            && at.bpb == bytes
            && at.base % 4 == 0
            && at.gobs != 0
            && at.bytes <= l.size
            && at.base <= l.size - at.bytes;
        if packs {
            let (start, len) = (mem + at.base, at.bytes);
            let (buffer, offset) = (&mut at.dst_buf, &mut at.dst_off);
            // SAFETY: a plain query with room for its answers.
            let placed =
                unsafe { (self.host.images.placed)(start, len, buffer, offset, null_mut()) };
            at.addr_ok = placed != 0 && at.dst_buf != 0;
        }
        at
    }

    /// Records the way back of the `levels` of `layer` of `im`: those recorded, and those whose storage the GPU has no address for.
    /// `last`: nothing more is done for these. `idle_ok`: use [`Self::is_tiled_back_idle`] for a pending idle write-back entry.
    unsafe fn levels_back_layer(
        &self,
        cmd: Handle,
        im: &PnTexImg,
        levels: u32,
        layer: u32,
        idle_ok: bool,
        last: bool,
    ) -> (u32, u32) {
        static MISSED: AtomicU32 = AtomicU32::new(0);
        static BACK: AtomicU32 = AtomicU32::new(0);
        // SAFETY: a valid image.
        let ok = if idle_ok {
            unsafe { self.is_tiled_back_idle(im) }
        } else {
            unsafe { self.is_tiled_back(im) }
        };
        if !ok || !super::tiled_wb::tiled_wb_ready() {
            return (0, 0);
        }
        let mem = im.mem.addr() as u64;
        let mut asked = [PnTiledWbLevelIn::default(); LEVELS];
        let mut n = 0;
        for level in (0..im.levels.min(LEVELS as u32)).filter(|l| levels >> l & 1 != 0) {
            asked[n] = self.level_back((&im.d, &im.L), mem, [level, layer], im.f.bpb.into());
            n += 1;
        }
        if n == 0 {
            return (0, 0);
        }
        let limits = PnTiledWbPlanIn {
            im_bpb: im.f.bpb.into(),
            storage_size: im.L.size,
            sb_align: self.dev.storage_buffer_align,
            sb_range: self.dev.storage_buffer_range.into(),
            max_wg_x: self.dev.max_groups,
            is_switch2: im.L.is_switch2,
        };
        let mut plans = [PnTiledWbLevelPlan::default(); LEVELS];
        let mut groups = [PnTiledWbGroupPlan::default(); LEVELS];
        let plan = plan_tiled_wb(&limits, &asked[..n], &mut plans, &mut groups);
        let format = Hex(u64::from(im.d.format as u32));
        let missed = plan.miss_mask;
        if missed != 0
            && (last || im.L.size == 0 || self.is_placed(mem, im.L.size))
            && some(&MISSED, 8)
        {
            if layer == 0 {
                self.log(format!(
                    "block-linear texture serial {} {}x{} format {format} mips {}: storage not in one placed segment ({}): not written back",
                    im.serial,
                    im.w,
                    im.h,
                    Hex(missed.into()),
                    self.placement(mem)
                ));
            } else {
                self.log(format!(
                    "block-linear texture serial {} {}x{} format {format} layer {layer} mips {}: storage not in one placed segment ({}): not written back",
                    im.serial,
                    im.w,
                    im.h,
                    Hex(missed.into()),
                    self.placement(mem)
                ));
            }
        }
        if !plan.valid {
            return (0, missed);
        }
        let staging = self.scratch(plan.staging_size as usize, plan.staging_align);
        let Some(staging) = staging else {
            return (0, missed);
        };
        let w = PnVkbTiledWb {
            image: im.img.addr() as u64,
            storage: mem,
            staging: staging.buffer,
            staging_off: staging.offset,
            staging_size: plan.staging_size,
            levels: plans.as_ptr(),
            groups: groups.as_ptr(),
            n_levels: plan.n_levels,
            n_groups: plan.n_groups,
        };
        // SAFETY: the plan for this image, with its arrays.
        let done = unsafe { super::tiled_wb::tiled_wb_record_layer(cmd, &w, layer) };
        let k = BACK.fetch_add(1, Relaxed);
        if k < 16 || k % 256 == 0 {
            if layer == 0 {
                self.log(format!(
                    "block-linear write-back #{} serial {} {}x{} format {format} mips {} of {} at {}",
                    k.wrapping_add(1),
                    im.serial,
                    im.w,
                    im.h,
                    Hex(done.into()),
                    Hex(levels.into()),
                    Ptr(mem)
                ));
            } else {
                self.log(format!(
                    "block-linear write-back #{} serial {} {}x{} format {format} layer {layer} mips {} of {} at {}",
                    k.wrapping_add(1),
                    im.serial,
                    im.w,
                    im.h,
                    Hex(done.into()),
                    Hex(levels.into()),
                    Ptr(mem)
                ));
            }
        }
        (done, missed)
    }

    /// How guest memory around `at` is placed, in words.
    fn placement(&self, at: u64) -> String {
        let mut text = [0u8; 160];
        // SAFETY: room for the text, which ends in a zero.
        unsafe { (self.host.describe_memory)(at, text.as_mut_ptr().cast(), text.len()) };
        let text = text.split(|&b| b == 0).next().unwrap_or(&[]);
        String::from_utf8_lossy(text).into_owned()
    }

    /// Whether `im`, which was let go of meanwhile, still is the live image of the texture `serial` over the `len` bytes at
    /// `mem`.
    unsafe fn is_still(
        &self,
        c: *mut PnTexCache,
        im: *mut PnTexImg,
        serial: u64,
        (mem, len): (*const u8, u64),
    ) -> bool {
        // SAFETY: the live images; `im` is only compared until it is found among them.
        unsafe {
            let (live, mut place) = (&raw const (*c).live, 0);
            let mut other = pn_tex_live_first(live, mem, &mut place);
            while !other.is_null() {
                if other == im {
                    return (*im).serial == serial && (*im).L.size == len && !self.pool_gone(im);
                }
                other = pn_tex_live_next(live, other, mem, &mut place);
            }
        }
        false
    }

    /// The rendered levels of `im` go back, by the GPU or, where it has no address and another thread is giving the memory
    /// back, by the CPU: what to go on recording in, null = nothing, and whether a level went.
    unsafe fn tiled_back(
        &self,
        c: *mut PnTexCache,
        mut cmd: Handle,
        im: *mut PnTexImg,
    ) -> (Handle, bool) {
        let host = &self.host.write_back;
        // SAFETY: an image its entry keeps, here to the end; it is held, too, while the lock is let go of.
        unsafe {
            let levels = std::mem::take(&mut (*im).tiled_wb_levels);
            let (mem, len, serial, last_frame) =
                ((*im).mem, (*im).L.size, (*im).serial, (*im).last_frame);
            let idle_layers = super::limit::idle_wb_pending_tiled(serial, im.addr(), last_frame);
            if let Some(n_layers) = idle_layers.filter(|&n| n > 1) {
                let at = mem.addr() as u64;
                let mut any_went = false;
                let mut any_lost = 0u32;
                let mut still = true;
                for layer in 0..n_layers {
                    if !still || cmd.is_null() {
                        any_lost |= levels;
                        break;
                    }
                    let (mut layer_done, missed) =
                        self.levels_back_layer(cmd, &*im, levels, layer, true, false);
                    if missed != 0 && !mem.is_null() && len != 0 && !self.is_placed(at, len) {
                        (*im).holds += 1;
                        (host.lock)(0);
                        (host.place)(mem.cast(), len, c"block-linear texture writeback".as_ptr());
                        (host.lock)(1);
                        self.unhold(&mut *im);
                        still = self.is_still(c, im, serial, (mem, len));
                        if still {
                            layer_done |= self
                                .levels_back_layer(
                                    cmd,
                                    &*im,
                                    levels & !layer_done,
                                    layer,
                                    true,
                                    true,
                                )
                                .0;
                        }
                    }
                    if layer_done != 0 && still {
                        any_went = true;
                        let wb_fence =
                            (*c).recorded
                                .load(Relaxed)
                                .max((self.host.images.fence_last)());
                        super::limit::note_idle_wb_tiled_layer_done(
                            serial,
                            im.addr(),
                            last_frame,
                            layer,
                            layer_done,
                            wb_fence,
                        );
                    }
                    any_lost |= levels & !layer_done;
                }
                if any_lost != 0 {
                    super::tiled_wb::tiled_wb_lost(im, any_lost, host.lost);
                }
                return (cmd, any_went);
            }
            let idle_ok = idle_layers.is_some();
            let (mut done, missed) = self.levels_back_layer(cmd, &*im, levels, 0, idle_ok, false);
            let at = mem.addr() as u64;
            let mut still = true;
            if missed != 0 && !mem.is_null() && len != 0 && !self.is_placed(at, len) {
                (*im).holds += 1;
                (host.lock)(0);
                (host.place)(mem.cast(), len, c"block-linear texture writeback".as_ptr());
                (host.lock)(1);
                self.unhold(&mut *im);
                still = self.is_still(c, im, serial, (mem, len));
                if still {
                    done |= self
                        .levels_back_layer(cmd, &*im, levels & !done, 0, idle_ok, true)
                        .0;
                    if levels & !done != 0
                        && self.live().is_some_and(|l| l.tiled_wb.load(Relaxed) > 1)
                        && (host.may_wait)() != 0
                        && pn_mem_late_over(at, at + len)
                    {
                        (*im).holds += 1;
                        (host.lock)(0);
                        done |= super::pn_vkb_tiled_wb_by_cpu(cmd, im, levels & !done);
                        cmd = (host.recording)();
                        (host.lock)(1);
                        self.unhold(&mut *im);
                        still = self.is_still(c, im, serial, (mem, len));
                    }
                }
            }
            if done != 0 && still {
                let wb_fence = (*c)
                    .recorded
                    .load(Relaxed)
                    .max((self.host.images.fence_last)());
                super::limit::note_idle_wb_tiled_layer_done(
                    serial,
                    im.addr(),
                    last_frame,
                    0,
                    done,
                    wb_fence,
                );
            }
            if levels & !done != 0 {
                super::tiled_wb::tiled_wb_lost(im, levels & !done, host.lost);
            }
            (cmd, done != 0)
        }
    }

    /// Records the copy of a linear image into its storage. `apart`: a barrier is between it and what wrote the image.
    unsafe fn linear_back(&self, cmd: Handle, im: &mut PnTexImg, apart: &mut bool) {
        static SPLIT: AtomicI32 = AtomicI32::new(0);
        static BACK: AtomicU32 = AtomicU32::new(0);
        let bytes = u32::from(im.f.bpb);
        let row = stride(&im.d, &im.L, im.w as usize * bytes as usize);
        // SAFETY: a plain query.
        let live = im.pgen == 0
            || unsafe { (self.host.images.pool_live)(im.pool, null_mut(), null_mut()) } == im.pgen;
        let mem = im.mem.addr() as u64;
        let mut runs = [PnLinearWbRun::default(); RUNS];
        let run = |at, len| {
            let (mut buffer, mut offset) = (0, 0);
            // SAFETY: a plain query with room for its answers.
            let n = unsafe { (self.host.write_back.placed_run)(at, len, &mut buffer, &mut offset) };
            (n, buffer, offset)
        };
        let n = linear_wb_split(mem, im.w, im.h, bytes, row, live, &mut runs, run);
        let Ok(n) = usize::try_from(n) else {
            self.red_once(&SPLIT, || {
                format!(
                    "linear texture serial {} (format {}, row {row}): cannot be copied back into its storage ({}): the CPU reads what it held",
                    im.serial,
                    Hex(u64::from(im.d.format as u32)),
                    self.placement(mem)
                )
            });
            return;
        };
        if !std::mem::replace(apart, true) {
            // SAFETY: the command buffer being recorded.
            unsafe { (self.host.barrier)(cmd, c"write_back.rs".as_ptr(), line!() as c_int) };
        }
        for r in &runs[..n] {
            let copy = BufferImageCopy {
                buffer_offset: r.offset,
                row_length: r.buf_row_len,
                image_height: r.buf_img_h,
                aspect: im.aspect,
                layers: 1,
                offset: [0, r.y_off, 0],
                extent: [r.w, r.rows, 1],
                ..Default::default()
            };
            let image = im.img.addr() as u64;
            // SAFETY: the command buffer being recorded; rows of the image and of its storage.
            unsafe {
                (self.vk.cmd_copy_image_to_buffer)(cmd, image, LAYOUT_GENERAL, r.buf, 1, &copy);
            }
        }
        let len = row as u64 * u64::from(im.h.wrapping_sub(1)) + u64::from(im.w) * u64::from(bytes);
        // SAFETY: a note to the replay and a plain query.
        im.wb_fence = unsafe {
            (self.host.storage_written)(mem, len);
            (self.host.images.fence_last)()
        };
        if some(&BACK, 4) {
            self.log(format!(
                "linear texture serial {} {}x{} format {}: the GPU's content copied back into its storage",
                im.serial,
                im.w,
                im.h,
                Hex(u64::from(im.d.format as u32))
            ));
        }
    }

    /// Records what waits for its way back. Without the cache's lock.
    unsafe fn write_back(&self, c: *mut PnTexCache, mut cmd: Handle) {
        // SAFETY: the lock is held but where `tiled_back` says.
        unsafe { (self.host.write_back.lock)(1) };
        let mut apart = false;
        // SAFETY: the cache; an image that waits is kept by its entry, whose reference ends here.
        unsafe {
            while let Some(im) = (*c).next_write_back() {
                (*im).wb_pending = 0;
                if cmd.is_null() {
                    // the GPU hangs: a wait did not end, and nothing is recorded any more
                    (*im).tiled_wb_levels = 0;
                } else if (*im).tiled_wb_levels != 0 {
                    let (next, went) = self.tiled_back(c, cmd, im);
                    cmd = next;
                    apart &= !went;
                } else {
                    self.linear_back(cmd, &mut *im, &mut apart);
                }
                self.unref(c, im);
            }
            if !cmd.is_null() && super::vpool_spill::has_queued() {
                super::vpool_spill::record_queued(self, c, cmd);
            }
            (self.host.write_back.lock)(0);
        }
    }
}

/// The GPU writes `im`, null = nothing, in what is being recorded.
///
/// # Safety
/// `im` is null or a valid image, `w` a write; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_gpu_wrote(im: *mut PnTexImg, w: *const PnVkbGpuWrite) {
    if let Some(t) = tex()
        && !im.is_null()
    {
        // SAFETY: the caller's contract.
        unsafe { t.gpu_wrote(cache(), im, &*w, (*w).level, (*w).part.as_ref()) };
    }
}

/// The game's copy from a buffer into a texture, for its storage.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbBufferCopy {
    pub texture: *const PnNvnTexture,
    pub level: u32,
    pub layer: u32,
    /// The region (`NVNcopyRegion`): its corner and its size, in texels.
    pub at: [i32; 3],
    pub extent: [i32; 3],
    /// The copy's source in the placed memory, the bytes from one of its rows to the next, and those it reads.
    pub source: u64,
    pub offset: u64,
    pub row: usize,
    pub span: usize,
}

impl Tex {
    /// Records the copy into the storage as well. LEGO CITY UNDERCOVER moves texture storage with GPU buffer copies (its
    /// heap's defragmenter): the result of a copy into a texture was only in the image, so the moved bytes were stale, and the
    /// texture made at the new address was uploaded from them (half noise, half black). On the console the copy writes the
    /// storage, where a later copy out of it reads it. Whole levels of 2D textures, any layer, block-compressed or not, in a
    /// placed pool the CPU sees that is not sparse. False: it is left, and the copy into the image stands alone.
    unsafe fn mirror_copy(&self, cmd: Handle, im: *const PnTexImg, w: &PnVkbBufferCopy) -> bool {
        static PART: AtomicU32 = AtomicU32::new(0);
        static LEFT: AtomicU32 = AtomicU32::new(0);
        static DONE: AtomicU32 = AtomicU32::new(0);
        // SAFETY: a valid image, whose fields asked for stay as they were made; others change under the cache's lock meanwhile, so it
        // is not borrowed.
        let (d, f, pool, pgen, serial, size, samples, encoded, is_child) = unsafe {
            let samples = match (*im).d.samples {
                n @ 2.. => n as u32,
                _ => (*im).samples,
            };
            (
                (*im).d.format,
                (*im).f,
                (*im).pool,
                (*im).pgen,
                (*im).serial,
                [(*im).w, (*im).h],
                samples,
                (*im).astc_transcode != 0,
                !(*im).par.is_null(),
            )
        };
        if !self.live().is_none_or(|l| l.b2t_mirror.load(Relaxed)) {
            return false;
        }
        // SAFETY: the caller's contract.
        let t = unsafe { &*w.texture };
        let mem = t.mem.addr() as u64;
        let (mut pool_flags, mut sparse, mut live) = (0, 0, 0);
        if pgen != 0 {
            // SAFETY: a plain query with room for its answers.
            live = unsafe { (self.host.images.pool_live)(pool, &mut pool_flags, &mut sparse) };
        }
        let stored = !t.mem.is_null() && !t.pool.is_null();
        let (mut bytes, mut bw, mut bh) = (f.bpb, 1, 1);
        if stored && w.level < t.d.levels {
            (bw, bh) = (f.bw.max(1), f.bh.max(1));
            if is_decoded(&t.d, &f) {
                // the source has the blocks of the game's format
                (bytes, bw, bh) = nvn_block(t.d.format);
            }
        }
        let mut copy = PnB2tMirrorIn {
            has_sbuf: w.source != 0,
            has_im_and_tex: true,
            is_child,
            astc_transcode: encoded,
            has_storage: stored,
            samples,
            fmt_kind: f.kind,
            tex_flags: t.d.flags as u32,
            target: t.d.target as u32,
            level: w.level,
            levels: t.d.levels,
            pgen_live_match: pgen != 0 && live == pgen,
            pool_sparse: sparse != 0,
            pool_flags,
            ibpb: bytes.into(),
            bw: bw.into(),
            bh: bh.into(),
            r_xoffset: w.at[0],
            r_yoffset: w.at[1],
            r_width: w.extent[0],
            r_height: w.extent[1],
            storage_size: t.L.size,
            src_row: w.row,
            src_off: w.offset,
            src_span: w.span,
            sb_align: self.dev.storage_buffer_align,
            sb_range: self.dev.storage_buffer_range.into(),
            max_wg_x: self.dev.max_groups,
            is_switch2: t.L.is_switch2,
            ..Default::default()
        };
        let mut to = 0;
        if b2t_mirror_asks_storage(&copy) {
            // the level alone, not all of the texture: what a lazily placed pool has placed in one piece
            let at = self.level_back((&t.d, &t.L), mem, [w.level, w.layer], bytes.into());
            (copy.geom_ok, copy.td, copy.slices, copy.bpb) = (at.geom_ok, at.td, at.slices, at.bpb);
            (copy.base, copy.row_bytes, copy.rows) = (at.base, at.row, at.rows);
            (copy.gobs, copy.th, copy.bytes) = (at.gobs, at.th, at.bytes);
            (copy.addr_ok, copy.dst_off, to) = (at.addr_ok, at.dst_off, at.dst_buf);
        }
        let plan = plan_b2t_mirror(&copy);
        let name = || {
            format!(
                "into serial {} {}x{} format {} level {} layer {}",
                serial,
                size[0],
                size[1],
                Hex(u64::from(t.d.format as u32)),
                w.level,
                w.layer
            )
        };
        match plan.reason {
            PnB2tSkipReason::Ok => {}
            PnB2tSkipReason::PartialRegion => {
                if some(&PART, 16) {
                    self.log(format!(
                        "buffer -> texture copy {}: partial level not mirrored",
                        name()
                    ));
                }
                return false;
            }
            reason => {
                if some(&LEFT, 16) {
                    self.log(format!(
                        "buffer -> texture copy {}: not mirrored (reason {})",
                        name(),
                        reason as i32
                    ));
                }
                return false;
            }
        }
        let c = PnVkbTiledCopy {
            src: w.source,
            src_base: plan.src_base,
            src_bytes: plan.src_bytes,
            dst: to,
            dst_base: plan.dst_base,
            dst_bytes: plan.dst_bytes,
            push_g: plan.push_g,
            groups_x: plan.groups_x,
        };
        // SAFETY: the plan's buffers; notes to the replay.
        unsafe {
            if !super::tiled_wb::tiled_wb_copy(cmd, &c) {
                return false;
            }
            (self.host.gpu_writes)(mem + copy.base, copy.bytes);
            (self.host.storage_written)(mem + copy.base, copy.bytes);
        }
        let k = DONE.fetch_add(1, Relaxed);
        if k < 8 || k % 1024 == 0 {
            self.log(format!(
                "buffer -> texture copy #{} into serial {} {}x{} format {} level {} layer {}: mirrored into its block-linear storage {}+{} ({} bytes)",
                k.wrapping_add(1),
                serial,
                size[0],
                size[1],
                Hex(u64::from(d as u32)),
                w.level,
                w.layer,
                Ptr(mem),
                Hex(copy.base),
                Hex(copy.bytes)
            ));
        }
        true
    }
}

/// The game's copy `w` from a buffer into the texture of `im` was recorded into `cmd`: into the texture's storage, too, as on the
/// console. False: it was not.
///
/// # Safety
/// `im` is a valid image and `w` names its texture and a buffer of this device; `cmd` is being recorded by this thread, outside
/// a render pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_mirror_copy(
    cmd: *mut c_void,
    im: *const PnTexImg,
    w: *const PnVkbBufferCopy,
) -> bool {
    // SAFETY: the caller's contract.
    tex().is_some_and(|t| unsafe { t.mirror_copy(cmd, im, &*w) })
}

/// Whether an image waits for its way back into its storage; without the cache's lock.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_write_back_due() -> bool {
    // SAFETY: the queue is made with the device and stays; how many wait is an atomic.
    unsafe { (*cache()).write_backs.as_ref() }.is_some_and(|q| !q.is_empty())
        || super::vpool_spill::has_queued()
}

/// Records the way back of the images that wait into `cmd`, after the last pass of a submission: before what makes the GPU's writes
/// visible to the CPU.
///
/// # Safety
/// `cmd` is being recorded by this thread, outside a render pass; the caller holds neither the cache's lock nor the pools'.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_write_back(cmd: *mut c_void) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.write_back(cache(), cmd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tex_mip_writeback_gate_and_cpu_accessible_pool_check() {
        assert!(!tex_mip_writeback_enabled(false, false));
        assert!(tex_mip_writeback_enabled(true, false));
        assert!(tex_mip_writeback_enabled(false, true));
        assert!(tex_mip_writeback_enabled(true, true));

        // Normal CPU-accessible pools (0x0, 0x22 CPU_UNCACHED|GPU_CACHED, 0x24 CPU_CACHED|GPU_CACHED).
        for flags in [0x0, 0x22, 0x24, 0xa4] {
            assert!(idle_wb_pool_ok(true, false, flags), "flags={flags:#x}");
        }
        // Disallowed pool flags and non-live/sparse pools.
        for bad in [0x1, 0x8, 0x40, 0x100, 0x200] {
            assert!(!idle_wb_pool_ok(true, false, bad), "bad={bad:#x}");
        }
        assert!(!idle_wb_pool_ok(false, false, 0x24));
        assert!(!idle_wb_pool_ok(true, true, 0x24));

        // Valid CPU-accessible GPU-painted tiled texture passes idle check even with track=true.
        let mut kind = PnTiledWbKindIn {
            track: true,
            tf: false,
            tf_key: false,
            has_mem: true,
            samples: 1,
            layers: 1,
            target: 1, // 2D
            im_w: 256,
            im_h: 256,
            desc_w: 256,
            desc_h: 256,
            fmt_kind: 1,
            bw: 1,
            bh: 1,
            bpb: 4,
            is_bcn_nvn: false,
            tex_flags: 0,
            pgen_live_match: true,
            pool_sparse: false,
            pool_flags: 0x24,
        };
        assert_eq!(idle_tiled_wb_kind_check(&kind), IdleWbCheck::Ok);
        assert!(idle_tiled_wb_kind_ok(&kind));

        kind.pool_flags = 0x1; // CPU_NO_ACCESS
        assert_eq!(idle_tiled_wb_kind_check(&kind), IdleWbCheck::Pool);
    }
}
