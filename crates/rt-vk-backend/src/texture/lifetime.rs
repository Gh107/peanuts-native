// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How long a texture's image lives: references and holds, images kept past their texture object, images given up whatever
//! refers to them, and how one is destroyed once the GPU is done with it. Its bookkeeping is `rt_texture::cache`'s.
//!
//! An image that goes, and one whose `VkImage` is another's from now on, takes its views with it. The slots of the pool's
//! tables that hold one are to be written again ([`super::pool`]): no slot names a view that is gone when a submission that
//! began after it reads the pool. Those of an image that the CPU's content is still uploaded into wait for it.
//!
//! The caller of everything here holds the cache's lock.

use super::image_index::ImageIndex;
use super::pool::{image_lost, slots_go_on, slots_ready, slots_wait};
use super::registry::pn_vkb_reg_again;
use super::upload::tracked;
use super::{Tex, tex};
use crate::diag::cfmt::Ptr;
use rt_memory::{pn_mem_sh_destroyed, pn_mem_sh_move, pn_mem_sh_release};
use rt_texture::cache::PnTexCache;
use rt_texture::image::{PnTexImg, PnTexMemory, vks_img};
use rt_texture::serial_map::{
    pn_tex_map_del, pn_tex_map_del_stamped, pn_tex_map_get, pn_tex_map_put,
};
use rt_texture::texlimit::written_at_rest;
use rt_texture::views::pn_tex_linger_keep;
use rt_texture::{PnTexHoldsFn, pn_tex_own_release};
use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

thread_local! {
    static DEFERRED_DESTROY: RefCell<Option<Vec<(u64, *mut PnTexImg)>>> = const { RefCell::new(None) };
}

pub(super) struct DeferredDestroyScope {
    prev: Option<Vec<(u64, *mut PnTexImg)>>,
}

impl DeferredDestroyScope {
    pub(super) fn enter() -> Self {
        let prev = DEFERRED_DESTROY.with(|slot| slot.borrow_mut().replace(Vec::new()));
        Self { prev }
    }

    pub(super) fn take(mut self) -> Vec<(u64, *mut PnTexImg)> {
        let taken = DEFERRED_DESTROY
            .with(|slot| {
                let mut g = slot.borrow_mut();
                let out = g.take();
                *g = self.prev.take();
                out
            })
            .unwrap_or_default();
        std::mem::forget(self);
        taken
    }
}

impl Drop for DeferredDestroyScope {
    fn drop(&mut self) {
        let prev = self.prev.take();
        DEFERRED_DESTROY.with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

// g_tmu serializes the cache. Never hold this guard across an eviction or callback.
static INDEX: std::sync::LazyLock<std::sync::Mutex<ImageIndex>> =
    std::sync::LazyLock::new(Default::default);

unsafe fn indexed(c: &PnTexCache) -> std::sync::MutexGuard<'static, ImageIndex> {
    let mut index = INDEX.lock().unwrap();
    let live = c.live();
    index.sync(c.live_gen, live.len(), |i| {
        // SAFETY: the cache lock keeps each live image valid.
        let im = unsafe { &*live[i] };
        (im.pool.addr(), rt_texture::texlimit::upload_storage(im))
    });
    index
}

/// Monotonic epoch bumped whenever any texture image is created, replaced, dropped, evicted, or has its views changed.
static IMAGE_EPOCH: AtomicU64 = AtomicU64::new(1);

pub(crate) fn image_epoch() -> u64 {
    IMAGE_EPOCH.load(Acquire)
}

pub(crate) fn bump_image_epoch() {
    IMAGE_EPOCH.fetch_add(1, Release);
}

/// The textures' images. Under the cache's lock, but for its atomics.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)] // the C name
pub static mut pn_vkb_tex_cache: PnTexCache = PnTexCache::new();

/// What an image's end asks the replay for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbLifetimeHost {
    /// The newest fence the GPU is done with.
    pub done: unsafe extern "C" fn() -> u64,
    /// An image's memory and a residency image's tiles are given back; nothing uses them any more.
    pub free_memory: unsafe extern "C" fn(m: *mut PnTexMemory),
    pub free_tiles: unsafe extern "C" fn(tiles: *mut vks_img),
    /// The GPU profile's default of `DM_VK_MEM_LIFETIME`.
    pub mem_lifetime: unsafe extern "C" fn() -> c_int,
    /// Whether a texture object at an address of the game's, which may not be mapped any more, is still this serial's.
    pub is_texture: PnTexHoldsFn,
}

unsafe extern "C" {
    fn free(p: *mut c_void);
}

pub(super) fn cache() -> *mut PnTexCache {
    &raw mut pn_vkb_tex_cache
}

/// Whether the limit was last measured under memory pressure; without the lock.
pub(super) fn lock_free_pressed() -> bool {
    // SAFETY: an atomic, read where it is.
    unsafe { (*cache()).budget.pressed.load(Relaxed) }
}

/// Every method here needs valid images and the cache's lock.
impl Tex {
    /// Whether rt-memory watches the images' lives (`DM_VK_MEM_SHADOW`), and whether it has a say in them.
    pub(super) fn watched(&self) -> (bool, bool) {
        let live = self.live();
        let decides = match live.map_or(-1, |l| l.mem_lifetime.load(Relaxed)) {
            // SAFETY: a plain query.
            ..0 => unsafe { (self.host.lifetime.mem_lifetime)() != 0 },
            on => on != 0,
        };
        (
            decides || live.is_some_and(|l| l.mem_shadow.load(Relaxed)),
            decides,
        )
    }

    /// The fence everything recorded so far is done at, and what is being recorded.
    pub(super) fn last_fence(&self) -> u64 {
        // SAFETY: plain queries.
        unsafe { (self.host.retire_fence)().max((self.host.images.fence_last)()) }
    }

    pub(super) unsafe fn destroy_after(&self, fence: u64, im: *mut PnTexImg) {
        let deferred = DEFERRED_DESTROY.with(|slot| {
            if let Some(list) = slot.borrow_mut().as_mut() {
                list.push((fence, im));
                true
            } else {
                false
            }
        });
        if deferred {
            return;
        }
        // SAFETY: the callback takes the image, which nothing else will destroy.
        unsafe { (self.host.after)(fence, Some(pn_vkb_tex_image_destroy), im.cast()) }
    }

    unsafe fn destroy(&self, im: *mut PnTexImg) {
        // SAFETY: an image nobody uses, here to the end.
        let image = unsafe { &mut *im };
        let host = &self.host.lifetime;
        if self.watched().0 {
            // SAFETY: a plain query.
            pn_mem_sh_destroyed(im.addr() as u64, unsafe { (host.done)() });
        }
        if !image.zold.is_null() {
            // SAFETY: no holder of it is left either.
            unsafe { self.destroy(image.zold) };
        }
        // SAFETY: what was made for this image alone, and the C heap's.
        unsafe {
            let mut view = image.views;
            while !view.is_null() {
                let next = (*view).next;
                (self.vk.destroy_image_view)(self.device(), (*view).v as u64, null());
                free(view.cast());
                view = next;
            }
            // a level child has views only: the image and its memory are its parent's
            if image.par.is_null() {
                if !image.rs.is_null() {
                    (host.free_tiles)(image.rs);
                    (self.host.images.sparse_give)(image.va);
                }
                let img_handle = image.img as u64;
                let is_plain = !image.img.is_null() && super::park::park_take_plain(img_handle);
                let pressed = lock_free_pressed();
                let park_eligible = super::park::is_enabled()
                    && !pressed
                    && image.rs.is_null()
                    && image.zold.is_null()
                    && !image.img.is_null()
                    && !image.m.dm.is_null()
                    && image.m.z == 0
                    && image.m.fam == 0
                    && image.gl_ahb == 0
                    && image.depth == 1
                    && !is_plain
                    && image.bytes > 0
                    && image.bytes <= super::park::IMG_PARK_MAX_BYTES;
                if park_eligible {
                    let key = super::park::ImageParkKey {
                        vk_format: image.f.vk,
                        width: image.w,
                        height: image.h,
                        mips: image.levels,
                        layers: image.layers,
                        samples: image.samples,
                        tiling: 0,
                        usage: image.usage,
                        flags: image.cflags,
                        image_type: if image.d.target == rt_texture::layout::target::D3 {
                            super::vk::IMAGE_3D
                        } else {
                            super::vk::IMAGE_2D
                        },
                    };
                    let view_list =
                        super::park::ImageParkViewList::from_slice(image.nvf, &image.vf);
                    super::park::park_or_destroy(
                        self,
                        key,
                        view_list,
                        img_handle,
                        image.m,
                        image.bytes,
                        self.frame(),
                        pressed,
                    );
                } else {
                    if !image.img.is_null() {
                        (self.vk.destroy_image)(self.device(), img_handle, null());
                    }
                    (host.free_memory)(&mut image.m);
                }
                if image.retiring != 0 {
                    (*cache()).retiring.fetch_sub(image.bytes, Relaxed);
                }
            }
            free(image.snap.cast());
            free(image.sb_ph.cast());
            free(im.cast());
        }
    }

    pub(super) unsafe fn unhold(&self, im: &mut PnTexImg) {
        im.holds = (im.holds - 1).max(0);
        if im.holds == 0 && !im.zold.is_null() {
            let old = std::mem::replace(&mut im.zold, null_mut());
            // SAFETY: the image it left, which its last holder let go of.
            unsafe { self.destroy_after(self.last_fence(), old) };
        }
    }

    /// `im` gets the `VkImage` of `n`, and `n` the one it had.
    unsafe fn take(&self, im: *mut PnTexImg, n: *mut PnTexImg) {
        // SAFETY: the caller's contract: two images, and the cache's lock.
        unsafe {
            if self.watched().0 {
                pn_mem_sh_move(im.addr() as u64, n.addr() as u64, self.last_fence());
            }
            (*cache()).bytes -= (*im).take_over(&mut *n);
            (*cache()).views_change();
        }
    }

    /// `old`, which has a `VkImage` that `im` had, goes: when the GPU is done with what was recorded and nobody holds `im`, for
    /// a holder may read it unlocked.
    unsafe fn let_go(&self, im: *mut PnTexImg, old: *mut PnTexImg) {
        // SAFETY: as above.
        unsafe {
            if (*im).holds != 0 {
                (*old).zold = std::mem::replace(&mut (*im).zold, old);
            } else {
                self.destroy_after(self.last_fence(), old);
            }
        }
    }

    /// The slots that name `im` are written again at the next submission, also when they were to wait.
    pub(super) unsafe fn slots_lose(&self, im: *mut PnTexImg) {
        image_lost(im);
        if let Some(old) = slots_go_on(im) {
            // SAFETY: the caller's contract; nothing else has it.
            unsafe { self.let_go(im, old) };
        }
    }

    /// The slots whose images the GPU has filled by now ([`pn_vkb_tex_image_take_late`]) are written again.
    ///
    /// # Safety
    /// The caller holds the cache's lock.
    pub(super) unsafe fn slots_catch_up(&self) {
        if !super::pool::late_nonempty() {
            return;
        }
        // SAFETY: a plain query.
        let done = unsafe { (self.host.lifetime.done)() };
        while let Some(im) = slots_ready(done) {
            // SAFETY: an image that goes takes its entry with it.
            unsafe { self.slots_lose(im) };
        }
    }

    /// Lets go of a reference to `im`; with the last one it goes, and with a level child its reference on its parent.
    pub(super) unsafe fn unref(&self, c: *mut PnTexCache, mut im: *mut PnTexImg) {
        loop {
            // SAFETY: as the methods say; it is there until the fence below.
            let image = unsafe { &mut *im };
            image.refs -= 1;
            if image.refs != 0 {
                return;
            }
            // SAFETY: its last reference went.
            unsafe {
                let slot = image.lk.live_ix;
                (*c).forget(im);
                if slot > 0 && image.lk.live_ix == 0 {
                    let live = (*c).live();
                    let i = (slot - 1) as usize;
                    INDEX
                        .lock()
                        .unwrap()
                        .removed((*c).live_gen, live.len(), i, || {
                            let moved = &*live[i];
                            (
                                moved.pool.addr(),
                                rt_texture::texlimit::upload_storage(moved),
                            )
                        });
                }
                self.slots_lose(im);
            }
            // SAFETY: the cache, here and below.
            let recorded = unsafe { (*c).recorded.load(Acquire) }.max(self.last_fence());
            let mut fence = image.last_fence.max(recorded);
            let (watched, decides) = self.watched();
            if watched {
                let said = pn_mem_sh_release(im.addr() as u64, recorded, fence);
                if decides {
                    fence = fence.max(said);
                }
            }
            // SAFETY: as above.
            if let Some(pages) = unsafe { (*c).unfollowed(image, tracked::block_bytes()) } {
                tracked::unprotect(pages);
            }
            let parent = image.par;
            // SAFETY: nothing finds it any more, and the GPU is done with it then. That may be now.
            unsafe { self.destroy_after(fence, im) };
            // SAFETY: its child kept it. It outlives the use of the child's views.
            let Some(kept) = (unsafe { parent.as_mut() }) else {
                return;
            };
            kept.nkids -= 1;
            kept.last_fence = kept.last_fence.max(fence);
            im = parent;
        }
    }

    /// Marks a CPU-written image's serial as early-written again before eviction, so recreating
    /// it reloads from guest memory instead of starting empty or adopting a stale GPU image.
    ///
    /// # Safety
    /// Caller holds the cache's lock; `c` and `im` are valid.
    unsafe fn restore_early(c: *mut PnTexCache, im: *mut PnTexImg) {
        // SAFETY: caller's contract.
        unsafe {
            let image = &*im;
            if image.gpu_owned != 0
                || !image.par.is_null()
                || image.serial == 0
                || image.pdead != 0
                || (image.from_mem == 0 && image.track == 0 && image.wt == 0)
            {
                return;
            }
            let e = pn_tex_map_get(&raw mut (*c).images, image.serial);
            if !e.is_null() && (*e).im == im {
                pn_tex_map_put(&raw mut (*c).early, image.serial, null_mut());
                pn_tex_map_del(&raw mut (*c).early_followed, image.serial);
            }
        }
    }

    /// Lets go of `im` whatever refers to it. A texture that had it gets another one when it is used again.
    pub(super) unsafe fn give_up(&self, c: *mut PnTexCache, im: *mut PnTexImg) {
        // SAFETY: as the methods say.
        unsafe { self.give_up_impl(c, im, true) };
    }

    /// Shared eviction path. `restore_early` is false for finalized pools so `pdead` stays untouched
    /// for `PnTexCache::unfollowed()` (which must still unprotect tracked pool pages) while `early`
    /// is not re-marked.
    unsafe fn give_up_impl(&self, c: *mut PnTexCache, im: *mut PnTexImg, restore_early: bool) {
        // SAFETY: as the methods say.
        unsafe {
            if restore_early {
                Self::restore_early(c, im);
            }
            (*c).cancel(im);
            (*im).refs = 1;
            self.unref(c, im);
        }
    }

    pub(super) unsafe fn linger_prune(&self, c: *mut PnTexCache) {
        // SAFETY: the cache, and the reference each image lingered with.
        unsafe {
            while let Some(im) = (*c).linger_over(self.frame()) {
                self.unref(c, im);
            }
        }
    }
}

/// Destroys an image, its views and its memory. Nothing may use it any more.
///
/// # Safety
/// `im` is an image from the C heap that no other call destroys.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_image_destroy(im: *mut c_void) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.destroy(im.cast()) };
        bump_image_epoch();
    }
}

/// `im` gets the `VkImage` of `n`, which was made for it just now ([`PnTexImg::take_over`]). `n` keeps the old one, with its
/// views, until the GPU is done with what was recorded, and while `im` is held, for a holder may read `im` unlocked.
///
/// # Safety
/// Two valid images; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_image_take(im: *mut PnTexImg, n: *mut PnTexImg) {
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: the caller's contract.
    unsafe {
        t.take(im, n);
        t.let_go(im, n);
        t.slots_lose(im);
    }
    bump_image_epoch();
}

/// As [`pn_vkb_tex_image_take`], for an image whose whole content the CPU has and what is being recorded uploads. A slot of
/// the pool is read by what the GPU has not run yet, too, so the slots that name `im` keep the image before until the upload is
/// done; what a draw binds itself is the new one at once. How many slots are written again: now, or then.
///
/// # Safety
/// As [`pn_vkb_tex_image_take`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_image_take_late(im: *mut PnTexImg, n: *mut PnTexImg) -> u32 {
    let Some(t) = tex() else {
        return 0;
    };
    // SAFETY: the caller's contract.
    let n = unsafe {
        t.take(im, n);
        let (waits, goes) = slots_wait(im, n, t.last_fence());
        if let Some(old) = goes {
            t.let_go(im, old);
        }
        if !waits {
            t.slots_lose(im);
        }
        pn_vkb_reg_again(im)
    };
    bump_image_epoch();
    n
}

/// One more reference to `im` for a user outside the recording thread, who uses it now.
///
/// # Safety
/// A valid image; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_hold(im: *mut PnTexImg) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract, and a plain query.
        unsafe {
            (*im).refs += 1;
            (*im).holds += 1;
            (*im).last_frame = t.frame();
            (*im).last_fence = (t.host.images.fence_last)();
        }
    }
}

/// `im` (null: nothing) is no longer held by the caller: the image it left while it was held goes with the last holder.
///
/// # Safety
/// As [`pn_vkb_tex_hold`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_unhold(im: *mut PnTexImg) {
    // SAFETY: the caller's contract.
    if let (Some(t), Some(im)) = (tex(), unsafe { im.as_mut() }) {
        // SAFETY: as above.
        unsafe { t.unhold(im) };
    }
}

/// Lets go of a reference to `im`; with the last one it goes.
///
/// # Safety
/// As [`pn_vkb_tex_hold`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_unref(im: *mut PnTexImg) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.unref(cache(), im) };
        bump_image_epoch();
    }
}

/// Evicts `im`, whatever refers to it: it is made again when the game uses its texture.
///
/// # Safety
/// As [`pn_vkb_tex_hold`]; nobody holds it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_evict(im: *mut PnTexImg) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.give_up(cache(), im) };
        bump_image_epoch();
    }
}

/// Drop older CPU uploads overwritten by a streaming pool that reuses guest storage
/// without finalizing its textures. A later use rebuilds the image through the registry.
///
/// # Safety
/// The caller holds the cache lock. `im` is a new CPU-filled image, not yet on the live list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_reuse_storage(im: *const PnTexImg) {
    use rt_texture::texlimit::{overwritten_upload, upload_storage};

    // SAFETY: the caller keeps the new image alive throughout the sweep.
    let Some(storage) = upload_storage(unsafe { &*im }) else {
        return;
    };
    let Some(t) = tex() else { return };
    let c = cache();
    let frame = t.frame();
    // SAFETY: the lock protects the list. Removing an image swaps in the last entry,
    // already visited. No slice or image reference survives give_up.
    unsafe {
        let candidates = indexed(&*c).overlaps(&storage);
        for i in candidates {
            let old = (*c).live()[i];
            if !overwritten_upload(&*old, &storage, frame) {
                continue;
            }
            pn_vkb_tex_evict(old);
            static EVICTED: AtomicU64 = AtomicU64::new(0);
            let n = EVICTED.fetch_add(1, Relaxed) + 1;
            if n <= 4 || n.is_power_of_two() {
                t.log(format!(
                    "image cache: evicted {n} overwritten CPU-filled compressed texture(s) on storage reuse"
                ));
            }
        }
    }
}

/// The CPU wrote bytes `[lo, hi)` of the storage of `im`, a tracked image. true: it went, for nothing draws with it
/// ([`written_at_rest`]). It was uploaded again at the next submission, and again while the game went on writing, and then
/// [`pn_vkb_tex_reuse_storage`] gave it up for the texture that was written there. Not once anything read the texture pool:
/// what a shader takes from there is known frames later, and would be drawn without the image until it is made again.
///
/// # Safety
/// As [`pn_vkb_tex_hold`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_drop_written(im: *mut PnTexImg, lo: usize, hi: usize) -> bool {
    static GONE: AtomicU64 = AtomicU64::new(0);
    let Some(t) = tex() else { return false };
    // SAFETY: the caller's contract.
    let at_rest = unsafe { written_at_rest(&*im, hi.saturating_sub(lo) as u64, t.frame()) };
    if !at_rest || super::pool::was_read() {
        return false;
    }
    // SAFETY: nobody holds it.
    unsafe { pn_vkb_tex_evict(im) };
    let n = GONE.fetch_add(1, Relaxed) + 1;
    if n <= 4 || n.is_power_of_two() {
        t.log(format!(
            "image cache: {n} compressed texture(s) nothing drew with went when the CPU wrote their storage, not uploaded again"
        ));
    }
    true
}

/// Images that linger past their frames go.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_linger_prune() {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.linger_prune(cache()) };
    }
}

/// Another texture takes over the lingering `im` with its reference.
///
/// # Safety
/// As [`pn_vkb_tex_hold`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_linger_take(im: *mut PnTexImg) {
    // SAFETY: the caller's contract.
    unsafe { (*cache()).linger_take(im) };
}

/// The pool `pool` was finalized: its images go. One that is held stays, for its holder has the pointer: an image of a
/// finalized pool as any other, it goes with its last reference or is evicted once nothing holds it. So does the parent of
/// a level child, which lets go of it at its own end.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_drop_pool(pool: *const c_void) {
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: the caller's contract; an image that goes leaves its place in the list to the last one.
    unsafe {
        let c = cache();
        super::vpool_spill::invalidate_pool(pool.addr() as u64);
        let (mut i, mut n, mut bytes) = (0, 0, 0);
        loop {
            let Some(slot) = indexed(&*c).next(pool.addr(), i) else {
                break;
            };
            i = slot;
            let im = (*c).live()[i];
            if (*im).pool != pool || (*im).holds != 0 || (*im).nkids != 0 {
                i += 1;
                continue;
            }
            bytes += (*im).m.size;
            n += 1;
            t.give_up_impl(c, im, false);
        }
        // also when every image is held: the recording memo does not ask whether a registration's pool is there
        (*c).views_change();
        bump_image_epoch();
        if n != 0 {
            t.log(format!(
                "finalized pool {}: evicted {n} images ({:.1} MiB freed)",
                Ptr(pool.addr() as u64),
                bytes as f64 / 1_048_576.0
            ));
        }
    }
}

/// The game finalized the texture `serial` through its object at `object`. false: that was a copy of the object, and the
/// original still has it. `stored`: it has storage. `linger`, `fresh`: an image the GPU drew outlives its texture object for
/// two frames (`DM_VK_TEX_LINGER`), and one the replay is yet to draw, too.
///
/// Mario Kart 8 Deluxe finalizes and initializes the texture objects of its frame's render targets again and again. Its HDR
/// scene's image went with its object, and when the next object over that storage came between the scene's draws and the tone
/// map, the lit scene came out black. The console's storage keeps its bytes: a lingering image stays in the live list, where
/// a texture of the same storage and shape finds it.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_end(
    serial: u64,
    object: usize,
    stored: bool,
    linger: bool,
    fresh: bool,
) -> bool {
    let Some(t) = tex() else {
        return true;
    };
    // SAFETY: the caller's contract; the cache's own tables.
    unsafe {
        let c = cache();
        if !pn_tex_own_release((*c).owners, serial, object, t.host.lifetime.is_texture) {
            static COPIES: AtomicU64 = AtomicU64::new(0);
            let k = COPIES.fetch_add(1, Relaxed) + 1;
            if k <= 4 || k.is_power_of_two() {
                t.log(format!(
                    "texture serial {serial}: Finalize of a copy of its texture object, the original still holds it: its image stays ({k} so far)"
                ));
            }
            return false;
        }
        let im = pn_tex_map_get(&raw mut (*c).images, serial)
            .as_ref()
            .map_or(null_mut(), |e| e.im);
        pn_tex_map_del_stamped(&raw mut (*c).images, &raw const (*c).epochs, serial);
        bump_image_epoch();
        pn_tex_map_del(&raw mut (*c).early, serial);
        pn_tex_map_del(&raw mut (*c).early_followed, serial);
        super::vpool_spill::invalidate_serial(serial);
        let Some(image) = im.as_ref() else {
            return true;
        };
        if !image.mem.is_null() && image.L.size != 0 {
            let start = image.mem.addr() as u64;
            super::vpool_spill::invalidate_range(
                start,
                start.saturating_add(image.L.size),
                image.last_frame,
            );
        }
        let frame = t.frame();
        let zeros = image.mode == rt_texture::content::PnTexContent::Zero as u8;
        let [linger, stored, fresh, lingers, zeros] =
            [linger, stored, fresh, image.linger != 0, zeros].map(i32::from);
        let (drawn, refs, last) = (image.gpu_owned, image.refs, image.last_frame);
        if pn_tex_linger_keep(
            linger, stored, drawn, refs, lingers, fresh, zeros, frame, last,
        ) != 0
        {
            t.linger_prune(c);
            while let Some(oldest) = (*c).linger_room(frame, image.bytes) {
                t.unref(c, oldest);
            }
            (*c).linger(im, frame);
        } else {
            t.unref(c, im);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_texture::serial_map::{PnTexMap, PnTexMapEnt};
    use std::alloc::{Layout, dealloc};

    unsafe fn free_map(map: &mut PnTexMap) {
        if map.cap != 0 && !map.e.is_null() {
            if let Ok(layout) = Layout::array::<PnTexMapEnt>(map.cap) {
                // SAFETY: allocated by `PnTexMap::put` with `Layout::array::<PnTexMapEnt>(cap)`.
                unsafe { dealloc(map.e.cast(), layout) };
            }
            map.e = null_mut();
            map.cap = 0;
            map.live = 0;
            map.tomb = 0;
        }
    }

    #[test]
    fn restore_early_marks_evicted_cpu_written_texture_only() {
        let mut cache = PnTexCache::new();
        let make = |serial, gpu_owned, from_mem, track, wt, pdead| -> Box<PnTexImg> {
            // SAFETY: all-zero is valid for PnTexImg.
            let mut im: Box<PnTexImg> = Box::new(unsafe { std::mem::zeroed() });
            im.serial = serial;
            im.gpu_owned = gpu_owned;
            im.from_mem = from_mem;
            im.track = track;
            im.wt = wt;
            im.pdead = pdead;
            im
        };
        let mut cpu_fill = make(10, 0, 1, 0, 0, 0);
        let mut cpu_track = make(11, 0, 0, 1, 0, 0);
        let mut cpu_wt = make(12, 0, 0, 0, 1, 0);
        let mut gpu_img = make(13, 1, 1, 0, 0, 0);
        let mut zero_img = make(14, 0, 0, 0, 0, 0);
        let mut dead_pool = make(15, 0, 1, 0, 0, 1);

        // SAFETY: local cache and pinned boxes outlive the calls.
        unsafe {
            let c = &raw mut cache;
            for im in [
                &mut *cpu_fill,
                &mut *cpu_track,
                &mut *cpu_wt,
                &mut *gpu_img,
                &mut *zero_img,
                &mut *dead_pool,
            ] {
                assert!(pn_tex_map_put(&raw mut (*c).images, im.serial, im));
                Tex::restore_early(c, im);
            }
            // Also ensure a stale early_followed mark is cleared when restored from real CPU content.
            pn_tex_map_put(&raw mut (*c).early_followed, 10, null_mut());
            Tex::restore_early(c, &mut *cpu_fill);

            assert!(!pn_tex_map_get(&raw mut (*c).early, 10).is_null());
            assert!(pn_tex_map_get(&raw mut (*c).early_followed, 10).is_null());
            assert!(!pn_tex_map_get(&raw mut (*c).early, 11).is_null());
            assert!(!pn_tex_map_get(&raw mut (*c).early, 12).is_null());
            assert!(pn_tex_map_get(&raw mut (*c).early, 13).is_null());
            assert!(pn_tex_map_get(&raw mut (*c).early, 14).is_null());
            assert!(pn_tex_map_get(&raw mut (*c).early, 15).is_null());

            free_map(&mut (*c).images);
            free_map(&mut (*c).early);
            free_map(&mut (*c).early_followed);
        }
    }
}
