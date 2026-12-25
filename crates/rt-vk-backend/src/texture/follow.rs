// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whether an image may take its storage's content again: its pool is still there, and no newer content of the GPU's lies
//! over the storage ([`rt_texture::texfollow`]).
//!
//! The caller of everything here holds the cache's lock.

use super::lifetime::cache;
use super::{Tex, tex};
use crate::diag::cfmt::{Hex, Ptr};
use rt_texture::cache::PnTexCache;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::{pn_tex_live_first, pn_tex_live_next};
use rt_texture::serial_map::pn_tex_map_get;
use rt_texture::texfollow::{PN_TF_REUP, PN_TF_SKIP_GPU, pn_tex_tf_mode, pn_tex_tf_reupload_ok};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Every method here needs valid images and the cache's lock.
impl Tex {
    /// Whether the pool `im` was made in was finalized, or is another one now. The game may have unmapped the storage: it is
    /// not read again, and the image keeps its content. The pools are asked only when one went since the last time.
    pub(super) unsafe fn pool_gone(&self, im: *mut PnTexImg) -> bool {
        static SAID: AtomicU32 = AtomicU32::new(0);
        // SAFETY: a valid image, and plain queries.
        let im = unsafe { &mut *im };
        if im.pdead != 0 {
            return true;
        }
        if im.pool.is_null() || im.pgen == 0 {
            return false;
        }
        // SAFETY: as above.
        let gone = unsafe { (self.host.images.pools_gone)() };
        if gone == im.pfin {
            return false;
        }
        im.pfin = gone;
        // SAFETY: as above.
        if unsafe { (self.host.images.pool_live)(im.pool, null_mut(), null_mut()) } == im.pgen {
            return false;
        }
        // (vtrack stays: the levels a view is cut to go by it, and what refreshes such an image asks here first)
        (im.pdead, im.track) = (1, 0);
        if SAID.fetch_add(1, Relaxed) < 8 {
            self.log(format!(
                "texture serial {} (storage {}): its pool {} was finalized: its image keeps its content, its storage is not read again",
                im.serial,
                Ptr(im.mem.addr() as u64),
                Ptr(im.pool.addr() as u64)
            ));
        }
        true
    }

    /// Whether an image the GPU wrote starts at `mem`. One of a finalized pool does not count: a new pool may lie there.
    pub(super) unsafe fn gpu_at(&self, c: *mut PnTexCache, mem: *const u8) -> bool {
        if mem.is_null() {
            return false;
        }
        // SAFETY: the live images.
        unsafe {
            let (live, mut place) = (&raw const (*c).live, 0);
            let mut im = pn_tex_live_first(live, mem, &mut place);
            while !im.is_null() {
                if (*im).mem == mem && (*im).gpu_owned != 0 && !self.pool_gone(im) {
                    return true;
                }
                im = pn_tex_live_next(live, im, mem, &mut place);
            }
        }
        false
    }

    /// When the GPU last wrote an image over the `n` bytes at `mem`, 0 = none lies there. `but`, its parent and its level
    /// children do not count, nor do images of finalized pools.
    pub(super) unsafe fn gpu_over(
        &self,
        c: *mut PnTexCache,
        mem: *const u8,
        n: u64,
        but: *mut PnTexImg,
    ) -> u64 {
        // SAFETY: null or the cache's own set.
        let Some(ranges) = (unsafe { (*c).followed.as_ref() }) else {
            return 0;
        };
        if mem.is_null() || n == 0 {
            return 0;
        }
        let at = mem.addr() as u64;
        ranges.max_epoch(at, at + n, |owner| {
            let im = owner.cast_mut().cast::<PnTexImg>();
            // SAFETY: an image leaves the set before it goes.
            unsafe {
                let kin = !but.is_null() && (im == but || (*im).par == but || (*but).par == im);
                if kin || (*im).gpu_owned == 0 || self.pool_gone(im) {
                    0
                } else {
                    (*im).tf_gpu.max(1)
                }
            }
        })
    }

    /// The GPU writes `im`: a draw, a copy, a clear or a shader's store.
    pub(super) unsafe fn follow_gpu_wrote(&self, c: *mut PnTexCache, im: *mut PnTexImg) {
        let mode = self.live().map_or(1, |l| l.tex_follow_mode.load(Relaxed));
        // SAFETY: the cache and a valid image.
        unsafe { (*c).gpu_wrote(im, pn_tex_tf_mode(mode as i32) != 0) };
    }

    /// The CPU wrote the storage of `im`, which follows it by the rule. True: the GPU wrote an image over the storage after
    /// the last upload. That is newer than anything the storage can say, so it is not uploaded and follows no more.
    unsafe fn follow_ends(&self, c: *mut PnTexCache, im: *mut PnTexImg) -> bool {
        // SAFETY: a valid image, and the cache.
        let (over, image, counts) = unsafe {
            let over = self.gpu_over(c, (*im).mem, (*im).L.size, im);
            (over, &mut *im, &mut (*c).follow_counts)
        };
        if pn_tex_tf_reupload_ok(over, image.tf_up) != 0 {
            counts[PN_TF_REUP] += 1;
            return false;
        }
        (image.track, image.tf) = (0, 0);
        counts[PN_TF_SKIP_GPU] += 1;
        let k = counts[PN_TF_SKIP_GPU];
        if k <= 8 {
            self.log(format!(
                "texture follow: serial {} {}x{} format {}: the CPU wrote its storage after a GPU write over it (epoch {over}, its upload {}): not uploaded, no longer follows its storage ({k} so far)",
                image.serial,
                image.w,
                image.h,
                Hex(u64::from(image.d.format as u32)),
                image.tf_up
            ));
        }
        true
    }
}

/// Whether the pool `im` was made in was finalized: its storage is not to be read again.
///
/// # Safety
/// `im` is a valid image. The caller holds the cache's lock, and keeps the pools from here until it has read the storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_pool_gone(im: *mut PnTexImg) -> bool {
    // SAFETY: the caller's contract.
    tex().is_some_and(|t| unsafe { t.pool_gone(im) })
}

/// Whether a new texture may take over a live image of its storage and shape. `gone`: the image's pool was finalized,
/// `left`: so were the textures it had; `drawn`: its content is the GPU's; `written`: the CPU wrote the new texture already.
fn handed_on(gone: bool, left: bool, drawn: bool, written: impl FnOnce() -> bool) -> bool {
    if drawn {
        !left || !written() // what the CPU wrote would never be seen
    } else {
        !gone // the content is another pool's
    }
}

/// Whether the new texture `serial` may take over the live image `im` of its storage and shape.
///
/// # Safety
/// As for [`pn_vkb_tex_pool_gone`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_handed_on(im: *mut PnTexImg, serial: u64) -> bool {
    // SAFETY: the caller's contract, here to the end.
    unsafe {
        let gone = pn_vkb_tex_pool_gone(im);
        let left = gone || (*im).linger != 0 || (*im).pdead != 0;
        handed_on(gone, left, (*im).gpu_owned != 0, || {
            let c = cache();
            // (a flush's mark says no more than that the CPU may have written it)
            !pn_tex_map_get(&raw mut (*c).early, serial).is_null()
                && pn_tex_map_get(&raw mut (*c).early_followed, serial).is_null()
        })
    }
}

/// Whether an image the GPU wrote starts at `mem`.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_gpu_at(mem: *const u8) -> bool {
    // SAFETY: the caller's contract.
    tex().is_some_and(|t| unsafe { t.gpu_at(cache(), mem) })
}

/// Whether an image the GPU wrote lies over the `n` bytes at `mem`.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_gpu_over(mem: *const u8, n: u64) -> bool {
    // SAFETY: the caller's contract.
    tex().is_some_and(|t| unsafe { t.gpu_over(cache(), mem, n, null_mut()) != 0 })
}

/// The GPU writes `im`: its storage's range is one of the GPU's from now on.
///
/// # Safety
/// `im` is a valid image; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_follow_gpu_wrote(im: *mut PnTexImg) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.follow_gpu_wrote(cache(), im) };
    }
}

/// The CPU wrote the storage of `im`, which follows it by the rule. True: it is not uploaded, for the GPU wrote over the
/// storage since, and follows no more.
///
/// # Safety
/// As for [`pn_vkb_tex_follow_gpu_wrote`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_follow_ends(im: *mut PnTexImg) -> bool {
    // SAFETY: the caller's contract.
    tex().is_some_and(|t| unsafe { t.follow_ends(cache(), im) })
}

#[cfg(test)]
mod tests {
    use super::handed_on;

    #[test]
    fn what_the_cpu_wrote_is_not_lost_to_an_old_drawn_image() {
        let of = |gone, left, drawn, written| handed_on(gone, left, drawn, || written);
        // content of the storage: as long as the pool is there
        assert!(of(false, false, false, true) && !of(true, true, false, false));
        // the GPU's: also from a pool that went, but not over the CPU's own content
        assert!(of(true, true, true, false) && !of(true, true, true, true));
        assert!(of(false, true, true, false) && !of(false, true, true, true));
        // another texture still has it
        assert!(of(false, false, true, true));
    }
}
