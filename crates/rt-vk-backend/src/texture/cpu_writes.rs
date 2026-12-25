// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game wrote a texture's storage: with `WriteTexels`, by flushing its pages, or by copying a level on the GPU that the
//! storage gets as well. The image takes a small region alone ([`rt_texture::region_writes`]), or its storage is read again
//! when the next submission begins. A serial without an image is noted for its first use.
//!
//! The caller of everything here holds the cache's lock.

use super::lifetime::cache;
use super::vk::*;
use super::{Tex, tex};
use crate::diag::cfmt::Hex;
use rt_ir::objects::PnNvnTexture;
use rt_texture::cache::PnTexCache;
use rt_texture::content::PnTexContent;
use rt_texture::gpu_writes::PnTexGw;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::{pn_tex_live_first, pn_tex_live_next};
use rt_texture::region_writes::PnRwValidateIn;
use rt_texture::serial_map::{pn_tex_map_del, pn_tex_map_get, pn_tex_map_put};
use rt_texture::sparse::level_range;
use rt_texture::texfollow::{
    PN_TF_FLUSH_GPU, PN_TF_FLUSH_NEW, PN_TF_FLUSH_REDO, pn_tex_tf_flush_takes,
};
use rt_texture::write_texels::{PnTexStored, pn_tex_mirror_copy};
use rt_texture::writeback::{PnMirrorMipIn, mirror_mip_ok};
use std::ffi::{c_int, c_void};
use std::ptr::{null_mut, with_exposed_provenance_mut};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Acquire, Ordering::Relaxed};

/// `NVN_TEXTURE_FLAGS_SPARSE`.
const SPARSE: i32 = 0x20;
/// `NVN_TEXTURE_FLAGS_LINEAR` and `NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET`.
const LINEAR: i32 = 0x8 | 0x10;

/// What a write into a texture's storage asks the replay for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbWriteHost {
    /// How many pages of these bytes the game has not mapped.
    pub unmapped: unsafe extern "C" fn(addr: usize, len: usize) -> u64,
}

/// `WriteTexels` wrote a region of a texture, and no other bytes of its storage.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbRegionWrite {
    pub tex: *const PnNvnTexture,
    pub level: u32,
    pub layer: u32,
    /// The region's corner and size, in texels, and its texels: bytes from one row and one slice to the next, 0 = none
    /// between them.
    pub at: [i32; 3],
    pub extent: [i32; 3],
    pub texels: *const u8,
    pub row: usize,
    pub image: usize,
}

/// A level the game copied from one texture into another on the GPU.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbMipCopy {
    pub from: PnTexStored,
    pub to: PnTexStored,
    pub from_pool: *const c_void,
    pub to_pool: *const c_void,
    /// The textures' own numbers: an image may still have that of the texture it was made for.
    pub from_serial: u64,
    pub to_serial: u64,
    /// The game's flushes of the destination are looked for.
    pub to_registered: bool,
    /// Layers and sparse textures of plain pools, too (`DM_VK_SPARSE_PLAIN_ALL`: Unreal's landscape height maps), and the latter follow their storage
    /// (`DM_VK_SPARSE_PLAIN_TRACK`).
    pub all_layers: bool,
    pub sparse_follows: bool,
    /// What the GPU is yet to write into guest memory.
    pub gpu_writes: *mut PnTexGw,
}

/// What [`pn_vkb_tex_region_writes`] recorded.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbRegionCopies {
    pub regions: u32,
    pub bytes: u64,
}

fn some(said: &AtomicU32, times: u32) -> bool {
    said.fetch_add(1, Relaxed) < times
}

impl PnVkbRegionWrite {
    /// Whether these are all the texels `t` has: one level of one layer.
    fn fills(&self, t: &PnNvnTexture) -> bool {
        let d = &t.d;
        self.level == 0
            && self.layer == 0
            && self.at == [0; 3]
            && self.extent[..2] == [d.width as i32, d.height as i32]
            && d.width > 0
            && d.height > 0
            && self.extent[2] <= 1
            && d.depth <= 1
            && d.levels <= 1
            && d.samples <= 1
    }
}

/// Whether the image is `t`'s storage and nothing else, texel for texel: a colour image of its own memory and content, of the
/// same shape and with the same bytes in the same places. `done`: the newest fence the GPU is done with.
fn mirrors_all(im: &PnTexImg, t: &PnNvnTexture, done: u64) -> bool {
    let (a, d) = (&im.d, &t.d);
    let alone = im.par.is_null() && im.nkids == 0 && im.base == 0 && im.rs.is_null();
    let own = im.vpool.is_null() && im.gl_ahb == 0 && im.is_video == 0 && im.m.z == 0;
    // (a copy of the image into the storage that is still to run would go over the write)
    let kept = im.rsc == 0 && im.wb_pending == 0 && im.wb_fence <= done;
    let one = im.levels == 1 && im.layers == 1 && im.depth == 1 && im.samples == 1;
    let shape = [im.w, im.h] == [d.width, d.height]
        && [a.target as u32, a.width, a.height] == [d.target as u32, d.width, d.height]
        && (a.flags | d.flags) & LINEAR == 0;
    let bytes = [im.L.size, im.L.bpb.into(), im.L.tileH.into()]
        == [t.L.size, t.L.bpb.into(), t.L.tileH.into()];
    alone && own && kept && one && shape && bytes && im.f.kind < 3
}

fn owner(im: *mut PnTexImg) -> *mut PnTexImg {
    // SAFETY: a valid image.
    let parent = unsafe { (*im).par };
    if parent.is_null() { im } else { parent }
}

/// Every method here needs valid images and the cache's lock.
impl Tex {
    /// The texture `serial`: whether it had a first use, and its image.
    unsafe fn image_of(c: *mut PnTexCache, serial: u64) -> Option<*mut PnTexImg> {
        // SAFETY: the cache's own table.
        unsafe { pn_tex_map_get(&raw mut (*c).images, serial).as_ref() }.map(|e| e.im)
    }

    /// The CPU wrote `serial` before its first use. `rule`: only texture follow says so.
    unsafe fn written_early(c: *mut PnTexCache, serial: u64, rule: bool) {
        // SAFETY: the cache's own sets.
        unsafe {
            pn_tex_map_put(&raw mut (*c).early, serial, null_mut());
            if rule {
                pn_tex_map_put(&raw mut (*c).early_followed, serial, null_mut());
            } else {
                pn_tex_map_del(&raw mut (*c).early_followed, serial);
            }
        }
    }

    /// Takes back the region writes that wait for `im`, which another reference keeps.
    unsafe fn cancel_regions(&self, c: *mut PnTexCache, im: *mut PnTexImg) {
        // SAFETY: a valid image, and the queue that is there when something of it waits.
        unsafe {
            if (*im).rw_pend == 0 {
                return;
            }
            let dropped = (*c).regions().cancel(im.expose_provenance() as u64);
            (*im).rw_pend = 0;
            for _ in 0..dropped {
                self.unref(c, im);
            }
        }
    }

    /// The storage of `im` is read again as a whole. The regions that wait are older than that and would go over it.
    unsafe fn read_whole(&self, c: *mut PnTexCache, im: *mut PnTexImg) {
        let whole = owner(im);
        // SAFETY: as the methods say.
        unsafe {
            (*c).read_again(whole);
            self.cancel_regions(c, whole);
            if im != whole {
                self.cancel_regions(c, im);
            }
        }
    }

    unsafe fn cpu_written(&self, c: *mut PnTexCache, serial: u64) {
        // SAFETY: as the methods say.
        unsafe {
            match Self::image_of(c, serial) {
                None => Self::written_early(c, serial, false),
                Some(im) if !im.is_null() => {
                    (*owner(im)).tf = 0;
                    self.read_whole(c, im);
                }
                Some(_) => {}
            }
        }
    }

    unsafe fn flushed(&self, c: *mut PnTexCache, t: &PnNvnTexture, key: bool) {
        // SAFETY: as the methods say, here to the end.
        unsafe {
            let known = Self::image_of(c, t.serial);
            let im = known.unwrap_or(null_mut());
            let top = if im.is_null() { im } else { owner(im) };
            let over = if !top.is_null() && (*top).gpu_owned != 0 {
                Some("its image is GPU content")
            } else if self.gpu_at(c, t.mem) {
                Some("a GPU-written image starts at its storage")
            } else if self.gpu_over(c, t.mem, t.L.size, top) != 0 {
                Some("a GPU-written image lies over its storage")
            } else {
                None
            };
            let count = |which: usize| {
                let n = &mut (*c).follow_counts[which];
                *n += 1;
                *n
            };
            let name = || {
                format!(
                    "serial {} {}x{} format {}",
                    t.serial,
                    t.d.width,
                    t.d.height,
                    Hex(u64::from(t.d.format as u32))
                )
            };
            if let Some(why) = over {
                let k = count(PN_TF_FLUSH_GPU);
                if k <= 8 {
                    self.log(format!(
                        "texture follow: {} flushed by the CPU, not uploaded: {why} ({k} so far)",
                        name()
                    ));
                }
            } else if known.is_none() {
                Self::written_early(c, t.serial, true);
                count(PN_TF_FLUSH_NEW);
            } else if !im.is_null() {
                // (an image that is tracked without the rule stays so)
                if pn_tex_tf_flush_takes((*top).track) != 0 {
                    (*top).tf = 1;
                }
                if (*top).tf != 0 && key {
                    (*top).tf_key = 1;
                }
                self.read_whole(c, im);
                let k = count(PN_TF_FLUSH_REDO);
                if k <= 8 {
                    self.log(format!(
                        "texture follow: {} flushed by the CPU after its first use: uploaded again, then follows its storage ({k} so far)",
                        name()
                    ));
                }
            }
        }
    }

    /// `w` gave the storage of `t` all its texels: the images the GPU drew there are out of date, and hold what the CPU wrote
    /// from here on. The next draw into one makes it the GPU's again.
    ///
    /// One of them may be `im`, the image of `t`: a movie player clears its pictures on the GPU before the decoder writes them.
    /// Another is an earlier texture's, which `t` would take over with the old picture at its first use.
    unsafe fn storage_filled(&self, c: *mut PnTexCache, im: *mut PnTexImg, t: &PnNvnTexture) {
        static SAID: AtomicU32 = AtomicU32::new(0);
        let mem = t.mem.cast_const();
        // SAFETY: the live images, and plain queries.
        unsafe {
            let done = (self.host.lifetime.done)();
            let (live, mut place) = (&raw const (*c).live, 0);
            let mut o = pn_tex_live_first(live, mem, &mut place);
            while !o.is_null() {
                let next = pn_tex_live_next(live, o, mem, &mut place);
                if (*o).gpu_owned != 0 && (*o).mem == mem && mirrors_all(&*o, t, done) {
                    let i = &mut *o;
                    (i.gpu_owned, i.track, i.mode) = (0, 0, PnTexContent::Fill as u8);
                    (i.tf, i.tf_key, i.wt, i.from_mem, i.sb_ok) = (0, 0, 1, 1, 0);
                    if some(&SAID, 8) {
                        self.log(format!(
                            "texture serial {} {}x{} format {}: written whole over what the GPU drew into its storage (image of serial {}): the CPU's texels are its content now",
                            t.serial,
                            t.d.width,
                            t.d.height,
                            Hex(u64::from(t.d.format as u32)),
                            i.serial
                        ));
                    }
                    if o != im {
                        self.read_whole(c, o);
                    }
                }
                o = next;
            }
        }
    }

    unsafe fn write_region(&self, c: *mut PnTexCache, w: &PnVkbRegionWrite) {
        static MANY: AtomicU32 = AtomicU32::new(0);
        static OVER_GPU: AtomicU32 = AtomicU32::new(0);
        // SAFETY: as the methods say, here to the end.
        unsafe {
            let t = &*w.tex;
            let im = Self::image_of(c, t.serial).unwrap_or(null_mut());
            if !t.mem.is_null() && w.fills(t) {
                self.storage_filled(c, im, t);
            }
            if im.is_null() {
                Self::written_early(c, t.serial, false);
                return;
            }
            let whole = owner(im);
            let over_gpu = (*im).gpu_owned != 0 || (*whole).gpu_owned != 0;
            let into_gpu = self.live().is_some_and(|l| l.tex_write_owned.load(Relaxed));
            if (over_gpu && !into_gpu) || self.pool_gone(im) {
                return;
            }
            if !over_gpu {
                // A texture the game updates through WriteTexels gets its content from those writes: it stops following its pages.
                // Tracking it write-protected the pool memory around it, which is shared with command memory, and a large atlas
                // faulted tens of thousands of times (Splatoon Raiders: 57,000 faults, texture prepare 65 to 79 ms; untracked 5,900
                // and 1 ms). Its protected pages fault once each and are not protected again. A game that also fills the texture with
                // plain stores is not followed from here on: if one exists, this is where it shows.
                if (*im).track != 0 || (*im).mode == PnTexContent::Track as u8 {
                    ((*im).track, (*im).mode) = (0, PnTexContent::Fill as u8);
                }
                ((*im).tf, (*im).tf_key, (*im).wt) = (0, 0, 1);
                if (*whole).cpu_dirty != 0 {
                    // its storage, which has these texels, is read again anyway
                    self.cancel_regions(c, whole);
                    if im != whole {
                        self.cancel_regions(c, im);
                    }
                    return;
                }
            }
            let i = PnRwValidateIn {
                over_gpu,
                ..PnRwValidateIn::new(&*im, [w.level, w.layer], w.at, w.extent, [w.row, w.image])
            };
            let [key, whole_key] = [im, whole].map(|im| im.expose_provenance() as u64);
            let done = (*c)
                .regions()
                .push(key, whole_key, &i, w.texels, usize::MAX);
            if done.enqueued != 0 {
                (*im).refs += done.enqueued as i32;
                (*im).rw_pend = ((*im).rw_pend + done.enqueued).saturating_sub(done.dropped_for_im);
                for _ in 0..done.dropped_for_im {
                    self.unref(c, im); // the waiting ones it replaced
                }
                (*im).sb_ok = 0;
                if over_gpu && some(&OVER_GPU, 8) {
                    self.log(format!(
                        "region write serial {} ({}x{}): into GPU content, copied into the image (DM_VK_TEX_WRITE_OWNED)",
                        (*im).serial, (*im).w, (*im).h
                    ));
                }
                return;
            }
            if done.dropped {
                self.lost(
                    &*im,
                    [w.level, w.layer],
                    "it cannot be queued as a region copy",
                );
                return;
            }
            if done.coalesced && some(&MANY, 8) {
                self.log(format!(
                    "region write serial {} ({}x{}): {} pending writes coalesced into whole-image upload",
                    (*im).serial,
                    (*im).w,
                    (*im).h,
                    (*im).rw_pend
                ));
            }
            if done.zero_size || !done.fallback_whole {
                return;
            }
            // the queue has dropped what waited for both
            (*c).read_again(whole);
            (*whole).rw_pend = 0;
            for _ in 0..done.dropped_for_owner {
                self.unref(c, whole);
            }
            if im != whole {
                (*im).rw_pend = 0;
                for _ in 0..done.dropped_for_im {
                    self.unref(c, im);
                }
            }
        }
    }

    /// A write into GPU content that never reaches its image (`DM_VK_TEX_WRITE_OWNED`): the storage cannot stand in for it.
    fn lost(&self, im: &PnTexImg, [level, layer]: [u32; 2], why: &str) {
        static LOST: AtomicI32 = AtomicI32::new(0);
        self.red(&LOST, 8, || {
            format!(
                "region write serial {} ({}x{}) level {level} layer {layer}: into GPU content, dropped: {why} ({} waiting)",
                im.serial, im.w, im.h, im.rw_pend
            )
        });
    }

    fn write_barrier(&self, cmd: Handle, line: u32) {
        // SAFETY: the command buffer being recorded.
        unsafe { (self.host.barrier)(cmd, c"cpu_writes.rs".as_ptr(), line as c_int) }
    }

    unsafe fn region_writes(
        &self,
        c: *mut PnTexCache,
        cmd: Handle,
        uploaded: bool,
    ) -> PnVkbRegionCopies {
        static SAID: AtomicU32 = AtomicU32::new(0);
        let mut done = PnVkbRegionCopies::default();
        // SAFETY: the cache; the queue stays where it is, and an image that goes leaves it alone while it is emptied.
        let queue = unsafe { (*c).regions() };
        // SAFETY: under the cache's lock, here and below.
        unsafe {
            if queue.is_empty() {
                return done;
            }
            if uploaded {
                // the whole images above before the regions, which may be the same texels
                self.write_barrier(cmd, line!());
            }
            queue.drain_begin();
        }
        // SAFETY: as above.
        while let Some(it) = unsafe { queue.drain_next() } {
            let im = with_exposed_provenance_mut::<PnTexImg>(it.im_key as usize);
            // SAFETY: an image its entry keeps, with a reference that ends here.
            unsafe {
                (*im).rw_pend = (*im).rw_pend.saturating_sub(1);
                // (a region is in the texture's texels: never into a scaled image, which the GPU wrote anyway)
                if ((*im).gpu_owned == 0 || it.over_gpu) && !self.pool_gone(im) && (*im).rsc == 0 {
                    if let Some(s) = self.scratch(it.data_len, 16) {
                        if it.overlaps_prev {
                            self.write_barrier(cmd, line!());
                            queue.drain_barrier();
                        }
                        it.data_ptr
                            .copy_to_nonoverlapping(s.ptr.cast(), it.data_len);
                        let region = BufferImageCopy {
                            buffer_offset: s.offset,
                            aspect: (*im).aspect,
                            level: it.level,
                            layer: it.layer,
                            layers: 1,
                            offset: [it.x, it.y, it.z],
                            extent: [it.w, it.h, 1],
                            ..Default::default()
                        };
                        self.copy_in(cmd, s.buffer, &*im, &[region]);
                        (*im).rec_fence = (*c).recorded.load(Acquire);
                        (*im).cap_gen = (*im).cap_gen.wrapping_add(1);
                        queue.drain_note_copied(it.idx);
                        done.regions += 1;
                        done.bytes += it.data_len as u64;
                        if some(&SAID, 16) {
                            self.log(format!(
                                "region write serial {}: {}x{} at [{},{}] level {} layer {} ({} bytes copied to image)",
                                (*im).serial, it.w, it.h, it.x, it.y, it.level, it.layer, it.data_len
                            ));
                        }
                    } else if it.over_gpu {
                        self.lost(&*im, [it.level, it.layer], "no scratch memory for the copy");
                    } else {
                        // the storage holds the write: it is read again at the next submission
                        (*c).read_again(im);
                    }
                }
                self.unref(c, im);
            }
        }
        // SAFETY: as above; nothing reads the entries any more.
        unsafe { queue.drain_end() };
        if done.regions != 0 {
            self.write_barrier(cmd, line!());
        }
        done
    }

    /// Whether the storage of one side of a level's copy can take part in it: a whole level in memory the CPU sees, which the
    /// image and nothing the GPU is yet to write shares.
    unsafe fn mirrors(
        &self,
        c: *mut PnTexCache,
        m: &PnVkbMipCopy,
        im: &PnTexImg,
        written: bool,
        encoded: bool,
    ) -> bool {
        let (t, pool) = if written {
            (&m.to, m.to_pool)
        } else {
            (&m.from, m.from_pool)
        };
        let mut pool_flags = 0;
        // SAFETY: a plain query with room for its answer.
        let live = im.pgen != 0
            && unsafe { (self.host.images.pool_live)(pool, &mut pool_flags, null_mut()) }
                == im.pgen;
        let side = PnMirrorMipIn {
            mem_match: !t.mem.is_null() && t.mem.cast_const() == im.mem,
            pool_match: !pool.is_null() && pool == im.pool,
            pgen_live_match: live,
            pool_flags,
            gpu_owned: im.gpu_owned != 0,
            vpool: !im.vpool.is_null(),
            is_child: !im.par.is_null(),
            is_rsc: im.rsc != 0,
            desc_match: t.d == im.d,
            samples: im.game_samples(),
            layers: im.layers,
            fmt_kind: im.f.kind,
            target: t.d.target as u32,
            levels: t.d.levels,
            lv: t.level,
            tex_flags: t.d.flags as u32,
            width: t.d.width,
            height: t.d.height,
            layer0: t.layer,
            xoffset: t.at[0],
            yoffset: t.at[1],
            zoffset: t.at[2],
            r_width: t.extent[0],
            r_height: t.extent[1],
            r_depth: t.extent[2],
            sp_all: m.all_layers,
            astc_transcode: encoded,
        };
        let Some((first, n)) = mirror_mip_ok(&side) else {
            return false;
        };
        (first..first + n).all(|layer| {
            let (at, len) = level_range(&t.d, &t.l, t.level, layer);
            if len == 0 || at > t.l.size || len > t.l.size - at {
                return false;
            }
            let addr = t.mem.addr() + at as usize;
            // SAFETY: a plain query; the cache's queue and the ledger, under the lock.
            unsafe {
                // (without `all_layers` any write that waits for the level counts, as before)
                (self.host.writes.unmapped)(addr, len as usize) == 0
                    && !(im.rw_pend != 0
                        && (*c).regions().has_pending(
                            std::ptr::from_ref(im).expose_provenance() as u64,
                            t.level,
                            layer,
                            !m.all_layers,
                        ))
                    && !m
                        .gpu_writes
                        .as_ref()
                        .is_some_and(|gw| gw.overlaps_range_locked(addr as u64, len, written))
            }
        })
    }

    /// Unreal grows a texture by copying its levels into a new one on the GPU and writing the finer ones from the CPU. With the
    /// new image the GPU's from that copy on, those writes were lost (Yoshi's Crafted World 1.0.1: 53 block-compressed images
    /// with a level 0 of zeros on the GPU and texels in the pool). On the console the copy writes the storage.
    unsafe fn mirror_mip(
        &self,
        c: *mut PnTexCache,
        m: &PnVkbMipCopy,
        [from, to]: [*mut PnTexImg; 2],
    ) -> bool {
        static SAID: AtomicU32 = AtomicU32::new(0);
        // SAFETY: valid images, here to the end.
        unsafe {
            let follows =
                |im: *mut PnTexImg| (*im).from_mem != 0 || (*im).track != 0 || (*im).wt != 0;
            let sparse = m.all_layers && m.sparse_follows && m.to.d.flags & SPARSE != 0;
            let encoded = (*from).astc_transcode != 0 || (*to).astc_transcode != 0;
            if !follows(from)
                || !(m.to_registered || sparse || follows(to))
                || !self.mirrors(c, m, &*from, false, encoded)
                || !self.mirrors(c, m, &*to, true, encoded)
                || !pn_tex_mirror_copy(&m.from, &m.to, self.host.before_store)
            {
                return false;
            }
            (*to).from_mem = 1;
            if (*to).track == 0 && (*to).wt == 0 {
                (*c).read_again(to);
            }
            if some(&SAID, 8) {
                self.log(format!(
                    "streamed mip: serial {} level {} -> serial {} level {} ({}x{}): copied into guest storage too; destination keeps following CPU writes",
                    m.from_serial, m.from.level, m.to_serial, m.to.level, m.to.extent[0], m.to.extent[1]
                ));
            }
        }
        true
    }
}

/// The storage of `im`, or of the image whose levels it is, holds a write that the image is to take in: the next submission
/// uploads it, unless the GPU wrote the image.
///
/// # Safety
/// `im` is null or a valid image; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_read_again(im: *mut PnTexImg) {
    if !im.is_null() {
        // SAFETY: the caller's contract.
        unsafe { (*cache()).read_again(owner(im)) };
    }
}

/// The CPU wrote the storage of the texture `serial`.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_cpu_written(serial: u64) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.cpu_written(cache(), serial) };
    }
}

/// The game flushed the CPU's writes to the storage of `t`, and texture follow is on. As [`pn_vkb_tex_cpu_written`], but a
/// texture whose image is the GPU's, or over whose storage a GPU-written image lies, stays as it is: the flush published
/// bytes beside its content. `key`: the profile's `tex_flush_upload` is set, and the rule stands in for it.
///
/// # Safety
/// `t` points to a texture; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_flushed(t: *const PnNvnTexture, key: bool) {
    if let Some(x) = tex() {
        // SAFETY: the caller's contract.
        unsafe { x.flushed(cache(), &*t, key) };
    }
}

/// `WriteTexels` wrote a region: it waits for the next submission, which copies it into the image alone, or uploads all of
/// the storage when the image cannot take it or too many wait.
///
/// # Safety
/// `w` points to a write whose texels can be read; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_write_region(w: *const PnVkbRegionWrite) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.write_region(cache(), &*w) };
    }
}

/// Records the region writes that wait into `cmd`. `uploaded`: whole images were uploaded in it just before.
///
/// # Safety
/// `cmd` is being recorded, outside a render pass; the caller holds the cache's lock and no pool goes meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_region_writes(
    cmd: *mut c_void,
    uploaded: bool,
) -> PnVkbRegionCopies {
    // SAFETY: the caller's contract.
    tex().map_or_else(Default::default, |t| unsafe {
        t.region_writes(cache(), cmd, uploaded)
    })
}

/// The GPU copied a level of `from` into `to`: into the storage of `to` as well, when both follow theirs. False: it is not
/// there, and the content of `to` is the GPU's alone.
///
/// # Safety
/// `m` says what was copied, between these valid images; the caller holds the cache's lock and no pool goes meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_mirror_mip(
    m: *const PnVkbMipCopy,
    from: *mut PnTexImg,
    to: *mut PnTexImg,
) -> bool {
    // SAFETY: the caller's contract.
    tex().is_some_and(|t| unsafe { t.mirror_mip(cache(), &*m, [from, to]) })
}
