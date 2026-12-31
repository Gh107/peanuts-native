// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the texture cache knows of its images together ([`PnTexCache`]): which there are, which texture has which, what
//! they take, and every list that names one without holding a reference to it. An image that goes leaves all of them in one
//! place ([`PnTexCache::forget`]).
//!
//! Not thread-safe: the caller holds the cache's lock, but for the atomics.

use crate::alias_copies::{PN_TEX_ALIAS_COPIES, PnTexAliasCopy};
use crate::image::PnTexImg;
use crate::live_images::{PnTexLive, pn_tex_live_del};
use crate::pn_tex_hot_remove;
use crate::region_writes::PnTexRwQueue;
use crate::relist::{PnTexRelist, pn_tex_relist_forget};
use crate::serial_map::{PnTexMap, PnTexMapEpochs};
use crate::texfollow::{PN_TF_N, PnTexGwr, pn_tex_gwr_drop};
use crate::texlimit::PnTexBudget;
use crate::texown::PnTexOwnMap;
use crate::writeback::PnTexWbQueue;
use std::alloc::{Layout, alloc, realloc};
use std::ops::Range;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::Release};

/// Images kept past their last texture object at most, and for how many frames.
pub const PN_TEX_LINGERING: usize = 32;
const LINGER_FRAMES: u64 = 2;
/// More of them for the frame that used them alone: a game that ends all its targets in the middle of a frame still draws
/// with them. Room for so many in all, while together they are a quarter of the cache's limit at most, and never over so
/// many bytes.
pub const PN_TEX_LINGERING_NOW: usize = 256;
const LINGER_NOW_BYTES: u64 = 512 << 20;
/// Large images watched for others over their storage.
pub const PN_TEX_LARGE: usize = 64;

/// The cache. All zero is the empty one.
#[repr(C)]
pub struct PnTexCache {
    pub live: PnTexLive,
    /// Raised when an image joins or leaves `live`.
    pub live_gen: u64,
    /// Texture serial to image; a null image = a texture that has none (its format is refused).
    pub images: PnTexMap,
    /// The recording thread's memo of views holds while its serial's epoch and `views` stand; both are read without the lock.
    pub epochs: PnTexMapEpochs,
    pub views: AtomicU32,
    /// Serials the CPU wrote before their image was made, and those of them only the texture-follow rule put there.
    pub early: PnTexMap,
    pub early_followed: PnTexMap,
    /// The object each serial was initialized in, null = none yet.
    pub owners: *mut PnTexOwnMap,
    /// The images' bytes, and those of images that wait for the GPU to be destroyed.
    pub bytes: u64,
    pub retiring: AtomicU64,
    pub budget: PnTexBudget,
    /// The highest fence whose recording has begun. An upload or a copy uses an image without a draw's stamp on it, even one
    /// that drops its last reference: neither it nor its views may go before that command buffer is done.
    pub recorded: AtomicU64,
    /// Images the GPU drew, kept past their last texture object.
    pub lingering: [*mut PnTexImg; PN_TEX_LINGERING_NOW],
    pub n_lingering: i32,
    pub large: [*mut PnTexImg; PN_TEX_LARGE],
    pub n_large: i32,
    /// The depth image of the last pass that had one.
    pub last_depth: *mut PnTexImg,
    /// Remakes with a view format an image's list lacks, and how many wait, read without the lock.
    pub relist: PnTexRelist,
    pub relist_pending: AtomicI32,
    /// Images without their finest level, and the storage that saves.
    pub soft_n: u64,
    pub soft_bytes: u64,
    /// The storage GPU-written images lie over, null = none yet.
    pub followed: *mut PnTexGwr,
    /// Raised at each GPU write into an image, and how often texture follow decided what (`PN_TF_*`).
    pub follow_epoch: u64,
    pub follow_counts: [u64; PN_TF_N],
    /// Images whose storage is to be read again, null = gone meanwhile.
    pub redo: *mut *mut PnTexImg,
    pub n_redo: i32,
    pub redo_cap: i32,
    /// Copies due into block-compressed aliases; how many is read without the lock.
    pub copies: [PnTexAliasCopy; PN_TEX_ALIAS_COPIES],
    pub n_copies: AtomicI32,
    /// A GPU-owned linear image needs another check of its copy-back fence.
    pub wbf_wait: i32,
    /// The queues of the write-backs and of the region writes, null = none yet.
    pub write_backs: *mut PnTexWbQueue,
    pub region_writes: *mut PnTexRwQueue,
}

/// Every method that takes an image needs a valid one, and nobody else that uses it or the cache meanwhile.
impl PnTexCache {
    pub const fn new() -> Self {
        // SAFETY: integers, null pointers and atomics.
        unsafe { std::mem::MaybeUninit::zeroed().assume_init() }
    }

    /// The live images.
    pub fn live(&self) -> &[*mut PnTexImg] {
        if self.live.n == 0 {
            return &[];
        }
        // SAFETY: the list holds `n` images.
        unsafe { std::slice::from_raw_parts(self.live.v, self.live.n as usize) }
    }

    /// The views of before are no longer to be handed out by the recording thread's memo.
    pub fn views_change(&self) {
        self.views.fetch_add(1, Release);
    }

    /// Takes `im`, whose last reference went, out of everything that names it.
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn forget(&mut self, im: *mut PnTexImg) {
        // SAFETY: a valid image, here and below.
        let image = unsafe { &mut *im };
        self.views_change();
        if self.last_depth == im {
            self.last_depth = std::ptr::null_mut();
        }
        if image.linger != 0 {
            // SAFETY: as above.
            unsafe { self.linger_take(im) };
        }
        // SAFETY: the cache's own tables.
        unsafe {
            if self.images.del_known(im, image.serial, image.lk.map_n) != 0 {
                self.views_change();
            }
            pn_tex_relist_forget(&mut self.relist, im.cast());
            self.relist_pending.store(self.relist.npend, Relaxed);
            if image.tf_in != 0 {
                self.unfollow_gpu(im);
            }
            if image.cpu_dirty != 0 {
                self.redo_forget(im);
            }
            if pn_tex_live_del(&mut self.live, im) {
                self.live_gen += 1;
            }
        }
        pn_tex_hot_remove(image.serial);
        take(&mut self.large, &mut self.n_large, im);
        self.bytes -= image.bytes;
        if image.bytes != 0 && image.retiring == 0 {
            image.retiring = 1;
            self.retiring.fetch_add(image.bytes, Relaxed);
        }
        if image.soft != 0 {
            self.soft_n -= 1;
            self.soft_bytes -= image.soft_saved;
        }
    }

    /// The storage of `im`, no level child, holds a write: the next submission reads it again, unless the GPU's content wins.
    /// The list names images, not serials: one that a newer texture of the same storage took over is not found by the serial it
    /// was made for once the game finalized that, and no write of the CPU's reached it again.
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn read_again(&mut self, im: *mut PnTexImg) {
        // SAFETY: a valid image.
        let image = unsafe { &mut *im };
        if image.gpu_owned != 0 || image.cpu_dirty != 0 {
            return;
        }
        if self.n_redo == self.redo_cap {
            let cap = if self.redo_cap != 0 {
                self.redo_cap * 2
            } else {
                64
            };
            let layout = |n: i32| Layout::array::<*mut PnTexImg>(n as usize);
            let (Ok(old), Ok(new)) = (layout(self.redo_cap), layout(cap)) else {
                return;
            };
            // SAFETY: a size that is not 0; the list is null or was made here for `redo_cap` places.
            let list = unsafe {
                if self.redo.is_null() {
                    alloc(new)
                } else {
                    realloc(self.redo.cast(), old, new.size())
                }
            };
            if list.is_null() {
                return;
            }
            (self.redo, self.redo_cap) = (list.cast(), cap);
        }
        image.cpu_dirty = 1;
        // SAFETY: the list has room for `redo_cap`.
        unsafe { *self.redo.add(self.n_redo as usize) = im };
        self.n_redo += 1;
    }

    /// The queue of the region writes.
    pub fn regions<'a>(&mut self) -> &'a PnTexRwQueue {
        if self.region_writes.is_null() {
            self.region_writes = Box::into_raw(Box::default());
        }
        // SAFETY: made above, and never freed.
        unsafe { &*self.region_writes }
    }

    /// The queue of the write-backs. It is there from the first call on, and read for whether it is empty without the lock.
    pub fn write_backs<'a>(&mut self) -> &'a PnTexWbQueue {
        if self.write_backs.is_null() {
            self.write_backs = Box::into_raw(Box::default());
        }
        // SAFETY: made above, and never freed.
        unsafe { &*self.write_backs }
    }

    /// `im` waits for its way back into its storage, with a reference.
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn write_back_due(&mut self, im: *mut PnTexImg) {
        // SAFETY: a valid image, and the cache's lock.
        unsafe {
            if (*im).wb_pending == 0 && self.write_backs().push(im.expose_provenance() as u64) {
                (*im).wb_pending = 1;
                (*im).refs += 1;
            }
        }
    }

    /// The next image that waits so, in the order of their writes: its reference is the caller's.
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn next_write_back(&mut self) -> Option<*mut PnTexImg> {
        let mut key = [0];
        // SAFETY: the cache's lock.
        let n = unsafe { self.write_backs().drain(&mut key) };
        (n != 0).then(|| std::ptr::with_exposed_provenance_mut(key[0] as usize))
    }

    /// The GPU writes `im`. `follows`: texture follow is on, and asks for the storage such images lie over.
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn gpu_wrote(&mut self, im: *mut PnTexImg, follows: bool) {
        // SAFETY: a valid image.
        let image = unsafe { &mut *im };
        self.follow_epoch += 1;
        image.tf_gpu = self.follow_epoch;
        if image.tf_in != 0 || image.mem.is_null() || image.L.size == 0 || !follows {
            return;
        }
        if self.followed.is_null() {
            self.followed = Box::into_raw(Box::default());
        }
        let at = image.mem.addr() as u64;
        // SAFETY: made above, or before.
        let ranges = unsafe { &mut *self.followed };
        image.tf_in = ranges.add(at, at + image.L.size, im.cast()).into();
    }

    /// Removes `im` from the GPU-written guest range set (`followed`) and clears `tf_in`.
    ///
    /// # Safety
    /// `im` is a valid image, and the caller holds the cache's lock.
    pub unsafe fn unfollow_gpu(&mut self, im: *mut PnTexImg) {
        // SAFETY: a valid image and the cache's own range set.
        let image = unsafe { &mut *im };
        if image.tf_in != 0 {
            // SAFETY: `self.followed` is null or a valid `PnTexGwr` serialized by the cache lock.
            unsafe { pn_tex_gwr_drop(self.followed, im.cast()) };
            image.tf_in = 0;
        }
    }

    unsafe fn redo_forget(&mut self, im: *mut PnTexImg) {
        if self.n_redo != 0 {
            // SAFETY: the list holds `n_redo` entries.
            let redo = unsafe { std::slice::from_raw_parts_mut(self.redo, self.n_redo as usize) };
            redo.iter_mut()
                .filter(|e| **e == im)
                .for_each(|e| *e = std::ptr::null_mut());
        }
        // SAFETY: a valid image.
        unsafe { (*im).cpu_dirty = 0 };
    }

    /// Takes back what waits for `im` with a reference to it: its write-back, its region writes and the copy into its alias.
    /// The references are not let go of, for the caller lets go of the image whatever their number.
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn cancel(&mut self, im: *mut PnTexImg) {
        // SAFETY: a valid image and the cache's own queues, which are there when something of it waits.
        unsafe {
            if (*im).wb_pending != 0 {
                self.write_backs().cancel(im.addr() as u64);
                (*im).wb_pending = 0;
                (*im).tiled_wb_levels = 0;
            }
            if (*im).rw_pend != 0 {
                self.regions().cancel(im.addr() as u64);
                (*im).rw_pend = 0;
            }
        }
        let n = self.n_copies.load(Relaxed) as usize;
        for copy in self.copies[..n].iter_mut().filter(|c| c.im == im) {
            copy.im = std::ptr::null_mut();
        }
    }

    /// The storage of `im`, which goes, whose pages no image follows any more: whole blocks of `block` bytes, None when
    /// another one lies over them. A pool that gives the storage to its next texture would fault on every page, and the
    /// neighbours be uploaded again.
    pub fn unfollowed(&self, im: &PnTexImg, block: usize) -> Option<Range<usize>> {
        let followed =
            |o: &PnTexImg| o.track != 0 && o.pdead == 0 && !o.mem.is_null() && o.vpool.is_null();
        let size = im.L.size as usize;
        if !followed(im) || size < 4096 {
            return None;
        }
        let end = im.mem.addr() + size;
        let pages = im.mem.addr().next_multiple_of(block)..end - end % block;
        let shared = self.live().iter().any(|&o| {
            // SAFETY: a live image.
            let o = unsafe { &*o };
            let at = o.mem.addr();
            followed(o)
                && o.gpu_owned == 0
                && at + o.L.size as usize > pages.start
                && at < pages.end
        });
        (!pages.is_empty() && !shared).then_some(pages)
    }

    /// `im` lingers no more, and its reference is the caller's.
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn linger_take(&mut self, im: *mut PnTexImg) {
        take(&mut self.lingering, &mut self.n_lingering, im);
        // SAFETY: a valid image.
        unsafe { (*im).linger = 0 };
    }

    /// The one of the lingering images that lingers longest; `idle`: of those that neither `frame` nor the one before it
    /// used. The replay runs up to a frame behind the game: a submission of the frame before may still draw with them.
    fn linger_oldest(&self, frame: u64, idle: bool) -> Option<*mut PnTexImg> {
        let images = self.lingering[..self.n_lingering as usize].iter();
        // SAFETY: lingering images are live.
        let of = |im: &&*mut PnTexImg| !idle || unsafe { (***im).last_frame } + 1 < frame;
        // SAFETY: as above.
        let since = |im: &&*mut PnTexImg| unsafe { (***im).linger };
        images.filter(of).min_by_key(since).copied()
    }

    /// A lingering image whose frames are over, or one of too many that is idle, as [`Self::linger_take`] leaves it.
    pub fn linger_over(&mut self, frame: u64) -> Option<*mut PnTexImg> {
        let n = self.n_lingering as usize;
        // SAFETY: lingering images are live.
        let over = |im: &&*mut PnTexImg| frame > unsafe { (***im).linger } + LINGER_FRAMES;
        let late = self.lingering[..n].iter().find(over).copied();
        let im = match late {
            None if n > PN_TEX_LINGERING => self.linger_oldest(frame, true),
            late => late,
        }?;
        // SAFETY: as above.
        unsafe { self.linger_take(im) };
        Some(im)
    }

    /// Whether more linger than a frame leaves to the next: a submission's start looks for those that are over.
    pub fn lingers_beyond(&self) -> bool {
        self.n_lingering as usize > PN_TEX_LINGERING
    }

    /// One of those beyond what a frame leaves to the next, used or not, as [`Self::linger_take`] leaves it: the system asks
    /// for memory. Idle ones go first.
    pub fn linger_shed(&mut self, frame: u64) -> Option<*mut PnTexImg> {
        if !self.lingers_beyond() {
            return None;
        }
        let idle = self.linger_oldest(frame, true);
        let im = idle.or_else(|| self.linger_oldest(frame, false))?;
        // SAFETY: a lingering image is live.
        unsafe { self.linger_take(im) };
        Some(im)
    }

    /// What the lingering images may take together once they are more than a frame leaves to the next. 0 before the cache's
    /// limit is measured: no more linger then.
    fn linger_cap(&self) -> u64 {
        (self.budget.limit / 4).min(LINGER_NOW_BYTES)
    }

    /// An image that makes room for another of `bytes` in `frame`, as [`Self::linger_take`] leaves it; None: there is room.
    /// Asked until then, for a large one may need the room of several. One that is not idle goes only when none is and they
    /// are too many or, with the new one, too large even for a frame.
    pub fn linger_room(&mut self, frame: u64, bytes: u64) -> Option<*mut PnTexImg> {
        let n = self.n_lingering as usize;
        if n < PN_TEX_LINGERING {
            return None;
        }
        let im = match self.linger_oldest(frame, true) {
            Some(idle) => idle,
            None => {
                // SAFETY: lingering images are live.
                let size = |im: &*mut PnTexImg| unsafe { (**im).bytes };
                let all: u64 = self.lingering[..n].iter().map(size).sum();
                if n < PN_TEX_LINGERING_NOW && all + bytes <= self.linger_cap() {
                    return None;
                }
                self.linger_oldest(frame, false)?
            }
        };
        // SAFETY: as above.
        unsafe { self.linger_take(im) };
        Some(im)
    }

    /// `im` lingers from `frame` on; there is room ([`Self::linger_room`]).
    ///
    /// # Safety
    /// As the methods say.
    pub unsafe fn linger(&mut self, im: *mut PnTexImg, frame: u64) {
        // SAFETY: a valid image. Never 0, which is none that lingers.
        unsafe { (*im).linger = frame + 1 };
        self.lingering[self.n_lingering as usize] = im;
        self.n_lingering += 1;
    }
}

impl Default for PnTexCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Takes `im` out of a list without an order.
fn take(list: &mut [*mut PnTexImg], n: &mut i32, im: *mut PnTexImg) {
    let filled = *n as usize;
    if let Some(i) = list[..filled].iter().position(|&e| e == im) {
        *n -= 1;
        list[i] = list[filled - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_images::pn_tex_live_add;

    fn image(at: usize, size: u64) -> Box<PnTexImg> {
        // SAFETY: integers and pointers: all zero is an image of nothing.
        let mut im: Box<PnTexImg> = Box::new(unsafe { std::mem::zeroed() });
        (im.mem, im.L.size, im.track) = (std::ptr::without_provenance(at), size, 1);
        im
    }

    #[test]
    fn pages_nobody_follows_are_given_back() {
        let mut c = PnTexCache::new();
        let im = image(0x1_0800, 0x5000);
        let pages = |c: &PnTexCache, im: &PnTexImg| c.unfollowed(im, 0x1000);
        assert_eq!(pages(&c, &im), Some(0x1_1000..0x1_5000), "whole pages only");
        assert_eq!(
            pages(&c, &image(0x1_0800, 0x1000)),
            None,
            "not one whole page"
        );
        let mut other = image(0x1_4000, 0x100);
        // SAFETY: images that outlive the cache.
        unsafe { pn_tex_live_add(&mut c.live, &mut *other, other.mem) };
        assert_eq!(pages(&c, &im), None, "another one follows a page of them");
        other.gpu_owned = 1;
        assert!(pages(&c, &im).is_some());
        (other.gpu_owned, other.mem) = (0, std::ptr::without_provenance(0x1_5000));
        assert!(pages(&c, &im).is_some(), "behind them");
        let mut sparse = image(0x1_0000, 0x5000);
        sparse.vpool = std::ptr::without_provenance(1);
        assert_eq!(pages(&c, &sparse), None);
    }

    #[test]
    fn a_storage_is_read_again_once() {
        let mut c = PnTexCache::new();
        let mut images: Vec<_> = (0..200).map(|_| image(0x1000, 16)).collect();
        images[7].gpu_owned = 1;
        for _ in 0..2 {
            for im in &mut images {
                // SAFETY: valid images.
                unsafe { c.read_again(&mut **im) };
            }
        }
        assert_eq!(c.n_redo, 199, "the GPU's stays as it is");
        let last: *mut _ = &mut *images[199];
        // SAFETY: the list holds `n_redo` images.
        assert_eq!(unsafe { *c.redo.add(198) }, last);
    }

    #[test]
    fn the_gpus_storage_is_known_while_the_rule_is_on() {
        let mut c = PnTexCache::new();
        let mut images: Vec<_> = (0..3).map(|i| image(0x1000 * (i + 1), 0x100)).collect();
        images[2].mem = std::ptr::null();
        for (i, im) in images.iter_mut().enumerate() {
            // SAFETY: valid images.
            unsafe { c.gpu_wrote(&mut **im, i != 1) };
            assert_eq!(im.tf_gpu, i as u64 + 1);
            assert_eq!(im.tf_in != 0, i == 0);
        }
        // SAFETY: made by the first write.
        assert_eq!(unsafe { (*c.followed).len() }, 1);
        // SAFETY: valid image; dropping removes it from `followed` and clears `tf_in`.
        unsafe { c.unfollow_gpu(&mut *images[0]) };
        assert_eq!(images[0].tf_in, 0);
        // SAFETY: `followed` was created by the first write.
        assert_eq!(unsafe { (*c.followed).len() }, 0);
        // Calling unfollow_gpu again is a safe no-op.
        unsafe { c.unfollow_gpu(&mut *images[0]) };
        assert_eq!(images[0].tf_in, 0);
        // Re-writing on the GPU cleanly re-registers the range.
        unsafe { c.gpu_wrote(&mut *images[0], true) };
        assert_eq!(images[0].tf_in, 1);
        assert_eq!(unsafe { (*c.followed).len() }, 1);
    }

    #[test]
    fn the_oldest_makes_room_and_the_late_go() {
        let mut c = PnTexCache::new();
        let mut images: Vec<_> = (0..PN_TEX_LINGERING).map(|_| image(0, 0)).collect();
        for (i, im) in images.iter_mut().enumerate() {
            assert!(c.linger_room(100, 0).is_none());
            // SAFETY: valid images.
            unsafe { c.linger(&mut **im, 100 - i as u64 / 8) };
        }
        let oldest: *mut _ = &mut *images[24];
        assert_eq!(c.linger_room(100, 0), Some(oldest));
        assert_eq!((images[24].linger, c.n_lingering), (0, 31));
        assert_eq!(c.linger_over(100), None);
        assert_eq!(std::iter::from_fn(|| c.linger_over(101)).count(), 7);
        assert_eq!(c.n_lingering, 24);
    }

    /// `n` images of `bytes` that frame 100 used and whose textures end in it, with a cache limit of 8 GiB.
    fn ended_in_a_frame(n: usize, bytes: u64) -> (Box<PnTexCache>, Vec<PnTexImg>, usize) {
        ended_under(8 << 30, n, bytes)
    }

    /// The same under a cache limit of `limit` bytes.
    fn ended_under(limit: u64, n: usize, bytes: u64) -> (Box<PnTexCache>, Vec<PnTexImg>, usize) {
        let mut c = Box::new(PnTexCache::new());
        c.budget.limit = limit;
        let mut images: Vec<_> = (0..n).map(|_| *image(0, 0)).collect();
        let mut gone = 0;
        for im in &mut images {
            (im.last_frame, im.bytes) = (100, bytes);
            gone += std::iter::from_fn(|| c.linger_room(100, bytes)).count();
            // SAFETY: valid images.
            unsafe { c.linger(&mut *im, 100) };
        }
        (c, images, gone)
    }

    #[test]
    fn a_frame_keeps_all_it_used_and_only_so_many_stay_after_the_next() {
        let (mut c, images, gone) = ended_in_a_frame(PN_TEX_LINGERING + 8, 1 << 20);
        assert_eq!((gone, c.n_lingering), (0, 40));
        assert!(c.lingers_beyond());
        assert_eq!(c.linger_over(100), None, "the frame goes on");
        assert_eq!(c.linger_over(101), None, "the replay may be a frame behind");
        assert_eq!(std::iter::from_fn(|| c.linger_over(102)).count(), 8);
        assert!(!c.lingers_beyond());
        assert_eq!(c.n_lingering as usize, PN_TEX_LINGERING);
        assert_eq!(images.iter().filter(|im| im.linger != 0).count(), 32);
    }

    #[test]
    fn a_submission_recorded_a_frame_late_keeps_its_targets() {
        let (mut c, _images, _) = ended_in_a_frame(PN_TEX_LINGERING + 8, 1 << 20);
        // the game is at frame 101 when the last submission of frame 100 is recorded
        assert_eq!((c.linger_over(101), c.linger_room(101, 0)), (None, None));
        assert_eq!(c.n_lingering as usize, PN_TEX_LINGERING + 8);
        assert!(c.linger_room(102, 0).is_some());
    }

    #[test]
    fn one_the_frame_did_not_use_makes_room_first() {
        let (mut c, mut images, _) = ended_in_a_frame(PN_TEX_LINGERING, 1 << 20);
        (images[9].last_frame, images[9].linger) = (98, 200); // the youngest, but idle
        let idle: *mut _ = &mut images[9];
        assert_eq!(c.linger_room(100, 0), Some(idle));
        assert_eq!(c.linger_room(100, 0), None);
    }

    #[test]
    fn a_frame_keeps_no_more_than_fits() {
        // 16 MiB each: 32 are the whole 512 MiB, and it is as before
        assert_eq!(ended_in_a_frame(40, 16 << 20).2, 8);
        let (c, _images, gone) = ended_in_a_frame(PN_TEX_LINGERING_NOW + 5, 4096);
        assert_eq!((gone, c.n_lingering as usize), (5, PN_TEX_LINGERING_NOW));
    }

    #[test]
    fn the_new_image_counts_and_a_large_one_takes_the_room_of_several() {
        // 63 of 8 MiB are 504 of the 512 MiB
        let (mut c, mut images, gone) = ended_in_a_frame(63, 8 << 20);
        assert_eq!(gone, 0);
        assert_eq!(c.linger_room(100, 8 << 20), None, "to the byte");
        let first: *mut _ = &mut images[0];
        assert_eq!(c.linger_room(100, 64 << 20), Some(first));
        let more = std::iter::from_fn(|| c.linger_room(100, 64 << 20)).count();
        assert_eq!((more, c.n_lingering), (6, 56), "448 + 64 MiB");
        // one over the whole cap alone leaves what always lingers
        while c.linger_room(100, 600 << 20).is_some() {}
        assert_eq!(c.n_lingering as usize, PN_TEX_LINGERING - 1);
    }

    #[test]
    fn a_small_cache_keeps_less_for_the_frame() {
        // a quarter of 768 MiB, of 512 MiB, and a limit that is not measured yet
        for (limit, stay) in [(768 << 20, 48), (512 << 20, 32), (0, 32)] {
            let (c, _images, _) = ended_under(limit, 100, 4 << 20);
            assert_eq!(c.n_lingering, stay, "limit {limit}");
        }
    }

    #[test]
    fn a_shortage_sheds_down_to_what_always_lingers_idle_ones_first() {
        let (mut c, mut images, _) = ended_in_a_frame(PN_TEX_LINGERING + 3, 1 << 20);
        images[20].last_frame = 98;
        let idle: *mut _ = &mut images[20];
        assert_eq!(c.linger_shed(100), Some(idle));
        assert_eq!(std::iter::from_fn(|| c.linger_shed(100)).count(), 2);
        assert_eq!(c.n_lingering as usize, PN_TEX_LINGERING);
    }
}
