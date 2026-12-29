// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The shadow of the replay's texture cache (`DM_VK_MEM_SHADOW`): the C cache stays in charge of its
//! images and views and tells this module what it does; the module runs the same events through
//! [`Lifetimes`] and counts every place where it would have decided otherwise. (The cache's limit
//! and eviction rules are no longer shadowed: they are [`crate::texlimit`] itself.)
//!
//! Lifetime, keyed by the C cache's own values (an image's pointer, a view's handle):
//! - `view`: a view of an image was made (the image is registered with its first view).
//! - `use_view`: a view was handed out for GPU work in submission `fence`. A view of an image the
//!   cache had destroyed, or released with a retire fence older than `fence`, counts as a stale
//!   use: the case that crashed Mali's driver in `vkUpdateDescriptorSets`.
//! - `shape_miss`: a lookup found no view of the shape a shader binding asks for (`reason`:
//!   [`PN_MEM_SH_SHAPE_RANGE`], [`PN_MEM_SH_SHAPE_1D`], [`PN_MEM_SH_SHAPE_3D`] a 3D view of an image
//!   that is not 3D, [`PN_MEM_SH_SHAPE_CUBE`] a cube view of an image that is not cube-compatible).
//!   Counted by reason, and apart those whose image was already released (a lookup may still
//!   hold the image while it is released, so these are worth a look, not a difference).
//! - `gpu_dropped` / `made`: the cache evicted a GPU-written image (`why`: [`PN_MEM_SH_DROP_DEAD`]
//!   its dead sweep, [`PN_MEM_SH_DROP_PRESSURE`] the pressure prune), and later made a new image
//!   over the same guest storage (keyed by address: a texture initialised again gets a new serial).
//!   Such an image starts from its storage, not from what the GPU drew, so a texture the game
//!   samples without drawing it again reads empty (a black area). The counts say how often that
//!   happens and how soon; they are not differences.
//! - `move_views`: an image's views went to the image that holds its old storage (a swap); they
//!   count as released with the fence the cache destroys that storage after.
//! - `release`: the cache let the image go with retire fence `c_fence`; shorter than the newest
//!   use the shadow saw counts as a short retire. Returns the table's own retire fence, which the
//!   cache takes with `DM_VK_MEM_LIFETIME` (the table decides with it).
//! - `destroyed`: the cache destroys the image now, `done` being the newest finished submission;
//!   before the image's newest use is done counts as an early destroy.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::hash::BuildHasherDefault;
use std::sync::atomic::{AtomicU64, Ordering::*};

use crate::lifetime::{Fence, Lifetimes, PnResHandle};
use crate::live_pools::AddressHasher;

/// No view: its levels or layers are outside the image.
pub const PN_MEM_SH_SHAPE_RANGE: u32 = 0;
/// No view: a 1D view (the cache makes no 1D images).
pub const PN_MEM_SH_SHAPE_1D: u32 = 1;
/// No view: a 3D view of an image that is not 3D (Vulkan has no such view).
pub const PN_MEM_SH_SHAPE_3D: u32 = 2;
/// No view: a cube view of an image that is not cube-compatible.
pub const PN_MEM_SH_SHAPE_CUBE: u32 = 3;

/// A GPU-written image the dead sweep evicted (`rt-vk-backend` `texture/limit.rs` `sweep_dead`).
pub const PN_MEM_SH_DROP_DEAD: u32 = 0;
/// A GPU-written image the pressure prune evicted (`prune` there).
pub const PN_MEM_SH_DROP_PRESSURE: u32 = 1;
/// "Soon": an image made again for a dropped serial within this many frames.
pub const DROP_SOON_FRAMES: u64 = 120;
/// Dropped serials kept to match a later image against: at most this many.
const DROP_CAP: usize = 1 << 16;

/// The counts so far. `stale_uses`, `retire_short` and `destroy_early` are differences; the rest
/// say how much the shadow saw.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMemShadowStats {
    pub views: u64,
    /// Those the table was told of: most are only noted beside it ([`UseNotes`]).
    pub uses: u64,
    /// Uses of a view the shadow never saw made (made before the switch was on, or by a path it
    /// does not follow).
    pub unknown_uses: u64,
    pub stale_uses: u64,
    pub releases: u64,
    pub retire_short: u64,
    pub destroys: u64,
    pub destroy_early: u64,
    /// Lookups that found no view of the asked shape, by reason (`PN_MEM_SH_SHAPE_*`).
    pub shape_misses: [u64; 4],
    pub shape_of_released: u64,
    /// GPU-written images evicted, by why (`PN_MEM_SH_DROP_*`).
    pub gpu_dropped: [u64; 2],
    /// Images made again for a dropped serial, by why, and of those within `DROP_SOON_FRAMES`.
    pub gpu_remade: [u64; 2],
    pub gpu_remade_soon: [u64; 2],
}

impl PnMemShadowStats {
    pub fn differences(&self) -> u64 {
        self.stale_uses + self.retire_short + self.destroy_early
    }
}

#[derive(Debug, Default)]
struct Released {
    image: u32,
    at: Fence,
    /// The newest use of one of its views after the release (no later than `c_fence`).
    late: Fence,
    views: Vec<(u64, u32)>,
}

/// Destroyed views kept to catch a use of one: at most this many (a handle the driver gives out
/// again is a new view anyway).
const GONE_CAP: usize = 1 << 16;

/// Keyed by an address or a Vulkan handle: looked up for each texture of each draw.
type ByHandle<V> = HashMap<u64, V, BuildHasherDefault<AddressHasher>>;

/// The newest use of the views used lately, beside the table: a frame uses some 150 views in each of
/// its submissions, and finding each one's entry and its image's in the table was mostly waiting
/// for memory. The table takes a note over when it needs it ([`MemShadow::take_note`]).
///
/// A view has a set of places, a cache line of them. (With one place each, a few hundred views drove
/// a third of each other out, and each time the table was asked.)
#[derive(Debug)]
pub struct UseNotes {
    epoch: AtomicU64,
    sets: [NoteSet; Self::SETS],
}

/// Which view is noted (0: none), and the newest submission that used it.
type Note = [AtomicU64; 2];

const USE_TLS_SLOTS: usize = 2048;

#[derive(Clone, Copy, Default)]
struct UseTlsSlot {
    owner: usize,
    epoch: u64,
    view: u64,
    fence: Fence,
}

thread_local! {
    static USE_TLS: [Cell<UseTlsSlot>; USE_TLS_SLOTS] = const { [const { Cell::new(UseTlsSlot { owner: 0, epoch: 0, view: 0, fence: 0 }) }; USE_TLS_SLOTS] };
}

#[repr(align(64))]
#[derive(Debug)]
struct NoteSet([Note; UseNotes::WAYS]);

impl UseNotes {
    const WAYS: usize = 4;
    const SETS: usize = 2048;

    #[allow(clippy::new_without_default)] // (for a static)
    pub const fn new() -> Self {
        Self {
            epoch: AtomicU64::new(1),
            sets: [const { NoteSet([const { [const { AtomicU64::new(0) }; 2] }; Self::WAYS]) };
                Self::SETS],
        }
    }

    fn tls_slot(view: u64) -> usize {
        let h = view.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        ((h ^ (h >> 32)) as usize) & (USE_TLS_SLOTS - 1)
    }

    fn set(&self, view: u64) -> &[Note; Self::WAYS] {
        let hash = view.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        &self.sets[hash as usize % Self::SETS].0
    }

    /// The place `view` is noted at.
    fn at(&self, view: u64) -> Option<&Note> {
        let mut set = self.set(view).iter();
        set.find(|[noted, _]| view != 0 && noted.load(Acquire) == view)
    }

    /// Notes a use of `view` in submission `fence`; `false` when the table has to be asked.
    ///
    /// Uses a thread-local direct-mapped cache keyed by `(self, epoch, view, fence)` so repeated
    /// lookups of live views within one submission pay a single `Acquire` load instead of `SeqCst`
    /// fences on shared cache lines. Any note removal or clear bumps `epoch`.
    pub fn note(&self, view: u64, fence: Fence) -> bool {
        if view == 0 {
            return false;
        }
        let owner = self as *const Self as usize;
        let epoch = self.epoch.load(Acquire);
        let idx = Self::tls_slot(view);
        if USE_TLS.with(|t| {
            let s = t[idx].get();
            s.owner == owner && s.epoch == epoch && s.view == view && s.fence == fence
        }) {
            return true;
        }
        let Some([noted, newest]) = self.at(view) else {
            return false;
        };
        if newest.load(SeqCst) < fence {
            newest.fetch_max(fence, SeqCst);
        }
        let ok = noted.load(SeqCst) == view;
        if ok && self.epoch.load(Acquire) == epoch {
            USE_TLS.with(|t| {
                t[idx].set(UseTlsSlot {
                    owner,
                    epoch,
                    view,
                    fence,
                });
            });
        }
        ok
    }

    /// Takes a note out: which view, and its newest use.
    fn take(&self, [noted, newest]: &Note) -> (u64, Fence) {
        let out = (noted.swap(0, SeqCst), newest.swap(0, SeqCst));
        if out.0 != 0 {
            self.epoch.fetch_add(1, Release);
        }
        out
    }

    /// Where `view` can be noted: its own place, else a free one, else the one used longest ago.
    fn place(&self, view: u64) -> &Note {
        self.at(view).unwrap_or_else(|| {
            let [first, rest @ ..] = self.set(view);
            let age = |[noted, newest]: &Note| match noted.load(SeqCst) {
                0 => 0,
                _ => newest.load(SeqCst).max(1),
            };
            let older = |a, b| if age(b) < age(a) { b } else { a };
            rest.iter().fold(first, older)
        })
    }

    /// Puts `view` at a place whose note was taken.
    fn put([noted, newest]: &Note, view: u64, fence: Fence) {
        newest.fetch_max(fence, SeqCst);
        noted.store(view, SeqCst);
    }

    /// Forgets every note.
    pub fn clear(&self) {
        for [noted, newest] in self.sets.iter().flat_map(|s| &s.0) {
            noted.store(0, SeqCst);
            newest.store(0, SeqCst);
        }
        self.epoch.fetch_add(1, Release);
    }
}

/// The shadow's state. One per process behind the C ABI; tests make their own.
#[derive(Debug)]
pub struct MemShadow {
    lt: Lifetimes<u64>,
    images: ByHandle<PnResHandle>,
    /// View key -> its handle and its image's key.
    views: ByHandle<(PnResHandle, u64)>,
    image_views: ByHandle<Vec<u64>>,
    released: ByHandle<Released>,
    /// View key -> its released image's key, the cache's retire fence and whether it is destroyed.
    stale: ByHandle<(u64, Fence, bool)>,
    gone: VecDeque<u64>,
    /// Guest storage address -> frame and why its GPU-written image was evicted.
    dropped: ByHandle<(u64, u32)>,
    dropped_order: VecDeque<(u64, u64)>,
    /// Whether diagnostic archive (`dropped`, `dropped_order`) and diagnostic counters
    /// (`shape_misses`, `shape_of_released`, `gpu_dropped`, `gpu_remade`, `gpu_remade_soon`) are
    /// recorded. Stale-view rejection (`stale`, `gone`) stays active in both modes.
    diag: bool,
    ticks: u64,
    notes: Option<&'static UseNotes>,
    pub stats: PnMemShadowStats,
}

impl Default for MemShadow {
    fn default() -> Self {
        Self {
            lt: Lifetimes::new(),
            images: ByHandle::default(),
            views: ByHandle::default(),
            image_views: ByHandle::default(),
            released: ByHandle::default(),
            stale: ByHandle::default(),
            gone: VecDeque::new(),
            dropped: ByHandle::default(),
            dropped_order: VecDeque::new(),
            diag: true,
            ticks: 0,
            notes: None,
            stats: PnMemShadowStats::default(),
        }
    }
}

impl MemShadow {
    pub fn new() -> Self {
        Self::default()
    }

    /// A table whose views' uses may be noted in `notes`, which holds no note and is no other
    /// table's.
    pub fn with_notes(notes: &'static UseNotes) -> Self {
        Self {
            notes: Some(notes),
            ..Self::default()
        }
    }

    /// Takes the note of `view`, if there is one, over into the table.
    fn take_note(&mut self, view: u64) {
        if let Some(note) = self.notes.and_then(|n| n.at(view)) {
            self.take_over(note);
        }
    }

    fn take_over(&mut self, note: &Note) {
        let Some(notes) = self.notes else {
            return;
        };
        let (noted, newest) = notes.take(note);
        if let Some(&(h, _)) = self.views.get(&noted) {
            self.lt.use_at(h, newest);
        }
    }

    /// Creates a slim live-only table that skips the `dropped` / `dropped_order` diagnostic archive
    /// and diagnostic counters while keeping `stale` / `gone` stale-view rejection and fence
    /// retirement through [`Lifetimes`] active.
    pub fn new_live_only() -> Self {
        Self {
            diag: false,
            ..Self::default()
        }
    }

    /// Toggles the `dropped` / `dropped_order` diagnostic archive and diagnostic counters.
    /// Turning it off clears and shrinks only `dropped` / `dropped_order`; `stale` and `gone`
    /// remain intact so stale-view rejection stays active.
    pub fn set_diag(&mut self, on: bool) {
        self.diag = on;
        if !on {
            self.dropped.clear();
            self.dropped.shrink_to_fit();
            self.dropped_order.clear();
            self.dropped_order.shrink_to_fit();
        }
    }

    pub fn diag_enabled(&self) -> bool {
        self.diag
    }

    /// Returns `(stale, gone, dropped, dropped_order)` entry counts for diagnostics and tests.
    pub fn diag_len(&self) -> (usize, usize, usize, usize) {
        (
            self.stale.len(),
            self.gone.len(),
            self.dropped.len(),
            self.dropped_order.len(),
        )
    }

    fn image(&mut self, image: u64) -> Option<PnResHandle> {
        if let Some(&h) = self.images.get(&image) {
            return Some(h);
        }
        let h = self.lt.create(image, None)?;
        self.images.insert(image, h);
        Some(h)
    }

    pub fn view(&mut self, view: u64, image: u64) {
        self.stats.views += 1;
        self.take_note(view);
        if let Some((old, _)) = self.views.remove(&view) {
            // the cache made the handle again without the shadow seeing its image go: forget the old
            let _ = self.lt.release(old, 0);
            self.lt.forget(old.index);
        }
        self.stale.remove(&view);
        let Some(ih) = self.image(image) else {
            return;
        };
        if let Some(h) = self.lt.create(view, Some(ih)) {
            self.views.insert(view, (h, image));
            self.image_views.entry(image).or_default().push(view);
        }
    }

    /// `false` for a stale use.
    pub fn use_view(&mut self, view: u64, fence: Fence) -> bool {
        self.stats.uses += 1;
        if let Some(&(h, _)) = self.views.get(&view) {
            self.lt.use_at(h, fence);
            if let Some(notes) = self.notes {
                let place = notes.place(view);
                self.take_over(place);
                UseNotes::put(place, view, fence);
            }
            return true;
        }
        if let Some(&(image, c_fence, gone)) = self.stale.get(&view) {
            if gone || fence > c_fence {
                self.stats.stale_uses += 1;
                return false;
            }
            // released, but this submission is one the cache's retire fence covers
            if let Some(r) = self.released.get_mut(&image) {
                r.late = r.late.max(fence);
            }
            return true;
        }
        self.stats.unknown_uses += 1;
        true
    }

    /// Returns the table's retire fence for `image`: the newest submission it saw use one of the
    /// image's views, or `recorded`, whichever is later (`c_fence` for an image it never saw). With
    /// `DM_VK_MEM_LIFETIME` the cache destroys the image no earlier than this.
    pub fn release(&mut self, image: u64, recorded: Fence, c_fence: Fence) -> Fence {
        let Some(h) = self.images.remove(&image) else {
            return c_fence;
        };
        self.stats.releases += 1;
        let keys = self.image_views.remove(&image).unwrap_or_default();
        keys.iter().for_each(|&k| self.take_note(k));
        let mut views = Vec::with_capacity(keys.len());
        for k in keys {
            // (a key made again for another image since belongs to that one now)
            if let Some(&(vh, owner)) = self.views.get(&k) {
                if owner == image {
                    self.views.remove(&k);
                    views.push((k, vh.index));
                }
            }
        }
        let Ok(at) = self.lt.release(h, recorded) else {
            return c_fence;
        };
        if c_fence < at {
            self.stats.retire_short += 1;
        }
        for (k, _) in &views {
            self.stale.insert(*k, (image, c_fence, false));
        }
        self.released.insert(
            image,
            Released {
                image: h.index,
                at,
                late: 0,
                views,
            },
        );
        at
    }

    pub fn destroyed(&mut self, image: u64, done: Fence) {
        if self.images.contains_key(&image) {
            // destroyed without a release (an image swapped out in place): its views go with it,
            // retired at their newest use
            let _ = self.release(image, 0, Fence::MAX);
            self.stats.releases -= 1;
        }
        let Some(r) = self.released.remove(&image) else {
            return;
        };
        self.stats.destroys += 1;
        if done < r.at.max(r.late) {
            self.stats.destroy_early += 1;
        }
        for (k, idx) in r.views {
            self.lt.forget(idx);
            if let Some(e) = self.stale.get_mut(&k)
                && e.0 == image
                && !e.2
            {
                e.2 = true; // destroyed: any use from now on is stale
                self.gone.push_back(k);
            }
        }
        while self.gone.len() > GONE_CAP {
            if let Some(k) = self.gone.pop_front()
                && self.stale.get(&k).is_some_and(|e| e.2)
            {
                self.stale.remove(&k);
            }
        }
        self.lt.forget(r.image);
    }

    /// The views of image `from` now belong to image `to` (the old storage after a swap), which the
    /// cache destroys after `c_fence`: they count as released with it (a later hand-out of one is
    /// stale); `from` keeps living with none.
    pub fn move_views(&mut self, from: u64, to: u64, c_fence: Fence) {
        let Some(keys) = self.image_views.remove(&from) else {
            return;
        };
        keys.iter().for_each(|&k| self.take_note(k));
        let moved: Vec<(u64, Fence)> = keys
            .into_iter()
            .filter_map(|k| match self.views.get(&k) {
                Some(&(vh, owner)) if owner == from => Some((k, self.lt.last_use(vh).unwrap_or(0))),
                _ => None,
            })
            .collect();
        for (k, _) in &moved {
            if let Some((vh, _)) = self.views.remove(k) {
                let _ = self.lt.release(vh, 0);
                self.lt.forget(vh.index);
            }
        }
        for (k, last) in moved {
            self.view(k, to);
            self.stats.views -= 1;
            self.use_view(k, last);
            self.stats.uses -= 1;
        }
        if self.images.contains_key(&to) {
            let _ = self.release(to, 0, c_fence);
            self.stats.releases -= 1; // (a swap, not a release of the cache's)
        }
    }

    /// A lookup of `image` found no view of the asked shape for the reason `reason`.
    pub fn shape_miss(&mut self, image: u64, reason: u32) {
        if !self.diag {
            return;
        }
        self.stats.shape_misses[reason.min(3) as usize] += 1;
        if !self.images.contains_key(&image) && self.released.contains_key(&image) {
            self.stats.shape_of_released += 1;
        }
    }

    /// The cache evicted the GPU-written image over guest storage `storage` in frame `frame`.
    pub fn gpu_dropped(&mut self, storage: u64, frame: u64, why: u32) {
        if !self.diag {
            return;
        }
        let w = why.min(1);
        self.stats.gpu_dropped[w as usize] += 1;
        self.dropped.insert(storage, (frame, w));
        self.dropped_order.push_back((storage, frame));
        while self.dropped_order.len() > DROP_CAP {
            if let Some((k, f)) = self.dropped_order.pop_front() {
                // (only the entry this queue slot stands for: the address may have been dropped again since)
                if self.dropped.get(&k).is_some_and(|e| e.0 == f) {
                    self.dropped.remove(&k);
                }
            }
        }
    }

    /// The cache made a new image over guest storage `storage` in frame `frame`.
    pub fn made(&mut self, storage: u64, frame: u64) {
        if !self.diag {
            return;
        }
        if let Some((at, w)) = self.dropped.remove(&storage) {
            self.stats.gpu_remade[w as usize] += 1;
            if frame.saturating_sub(at) <= DROP_SOON_FRAMES {
                self.stats.gpu_remade_soon[w as usize] += 1;
            }
        }
    }

    /// Once per limit update. Off: forgets everything (so a later run starts clean) and answers
    /// `false`; on: `true` every 30th call, when the cache logs the counts.
    pub fn tick(&mut self, on: bool) -> bool {
        if !on {
            if let Some(notes) = self.notes {
                notes.clear();
            }
            *self = Self {
                diag: self.diag,
                notes: self.notes,
                ..Self::default()
            };
            return false;
        }
        self.ticks += 1;
        self.ticks % 30 == 0
    }

    /// One line for the log.
    pub fn line(&self) -> String {
        let s = &self.stats;
        let mut t = String::new();
        let _ = write!(
            t,
            "memory lifetime table (DM_VK_MEM_SHADOW / DM_VK_MEM_LIFETIME): {} differences; views {}, uses the table was told of {} ({} unknown, {} of a released image), releases {} ({} with a shorter fence than the newest use), destroys {} ({} before the newest use was done), lookups with no view of the asked shape {} (out of range {}, 1D {}, 3D of a non-3D image {}, cube of a non-cube image {}; {} of a released image), GPU-written images evicted {} by the dead sweep ({} made again, {} within {} frames) and {} under memory pressure ({} made again, {} soon), {} live, {} retiring",
            s.differences(),
            s.views,
            s.uses,
            s.unknown_uses,
            s.stale_uses,
            s.releases,
            s.retire_short,
            s.destroys,
            s.destroy_early,
            s.shape_misses.iter().sum::<u64>(),
            s.shape_misses[0],
            s.shape_misses[1],
            s.shape_misses[2],
            s.shape_misses[3],
            s.shape_of_released,
            s.gpu_dropped[0],
            s.gpu_remade[0],
            s.gpu_remade_soon[0],
            DROP_SOON_FRAMES,
            s.gpu_dropped[1],
            s.gpu_remade[1],
            s.gpu_remade_soon[1],
            self.lt.live_count(),
            self.lt.retiring_count(),
        );
        t
    }
}
