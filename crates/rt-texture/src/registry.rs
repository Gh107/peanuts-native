// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The textures the game registered in its texture pools, by texture ID.
//!
//! A draw names a texture by an ID: its slot in the pool plus the pool's base. IDs below [`PN_TEX_GPU_IDS`] have a slot in the
//! table shaders read. Several large pools' ranges can pass it (Trails through Daybreak II: three of 1,048,576): a texture there
//! is kept for a direct binding only, and has no version.
//!
//! The registrations are not thread-safe: the caller holds the texture cache's lock. An ID's version and whether it is a buffer
//! texture are read without it ([`version`], [`is_buffer`]).

use crate::format::PnFormatPlan;
use crate::layout::{flag::LINEAR, target};
use crate::views::pn_tex_class_twin;
use rt_ir::objects::{PnNvnTexture, PnNvnTextureView};
use std::alloc::{Layout, alloc_zeroed};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Acquire, Ordering::Release};

/// The texture IDs: 16 pools of 1,048,576 (`PN_NVN_DP_TEX_IDS`).
pub const PN_TEX_IDS: usize = 16 << 20;
/// Those a slot of the table shaders read can have.
pub const PN_TEX_GPU_IDS: usize = 1 << 20;
const PAGE: usize = 256;
const PAGES: usize = PN_TEX_IDS / PAGE;

/// What a texture ID stands for. Serial 0: nothing.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexReg {
    pub t: PnNvnTexture,
    /// The view it was registered with, if there was one (`has_v`).
    pub v: PnNvnTextureView,
    pub has_v: bool,
    /// Registered as an image (`RegisterImage`): its slot is in the storage images' table.
    pub img: bool,
    /// Which `Initialize` of its pool it was registered after, 0 = the pool was not known.
    pub pgen: u64,
}

/// Where a texel buffer's elements are and how they are read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Elements {
    pub addr: u64,
    pub bytes: u64,
    pub format: i32,
    pub texel: u32,
}

impl PnTexReg {
    // SAFETY: integers, null pointers and `false`.
    pub const NONE: Self = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };

    fn set(&self, part: u8) -> bool {
        self.has_v && self.v.set & part != 0
    }

    /// The `NVNtextureTarget` it is read as.
    pub fn target(&self) -> i32 {
        if self.set(PnNvnTextureView::TARGET) {
            i32::from(self.v.target)
        } else {
            self.t.d.target
        }
    }

    /// The `NVNformat` it is read in.
    pub fn format(&self) -> i32 {
        if self.set(PnNvnTextureView::FORMAT) {
            i32::from(self.v.format)
        } else {
            self.t.d.format
        }
    }

    pub fn is_buffer(&self) -> bool {
        self.t.serial != 0 && self.target() == target::BUFFER
    }

    /// Its elements for a texel buffer of the numeric class `want` (0 float, 1 uint, 2 sint): a texture of another class is
    /// read through its class twin, as a view of an image is. None: it is no buffer texture (its view's target does not make it
    /// one), or not whole texels of guest memory in a format that `can` be read so. `plan`: what an `NVNformat` is here.
    pub fn elements(
        &self,
        want: i32,
        raw: bool,
        plan: impl FnOnce(i32) -> Option<PnFormatPlan>,
        can: impl FnOnce(i32) -> bool,
    ) -> Option<Elements> {
        let t = &self.t;
        if t.serial == 0 || t.d.target != target::BUFFER || t.mem.is_null() {
            return None;
        }
        let f = plan(self.format())?;
        if (f.bw, f.bh) != (1, 1) || f.kind >= 3 || f.bpb == 0 {
            return None;
        }
        let format = if want == i32::from(f.kind) {
            f.vk
        } else {
            pn_tex_class_twin(f.vk, want, raw)
        };
        let texel = u64::from(f.bpb);
        let mut bytes = u64::from(t.d.width) * texel;
        if t.L.size != 0 && bytes > t.L.size {
            bytes = t.L.size / texel * texel;
        }
        (format != 0 && bytes != 0 && can(format)).then_some(Elements {
            addr: t.mem.addr() as u64,
            bytes,
            format,
            texel: f.bpb.into(),
        })
    }
}

/// The registrations: a page of them is made when the first ID in it is registered, and stays.
pub struct Registry {
    pages: [*mut PnTexReg; PAGES],
    /// The pages there are, in the order they were made.
    order: Vec<u32>,
}

// SAFETY: the pages are its own.
unsafe impl Send for Registry {}

impl Registry {
    pub const fn new() -> Self {
        Self {
            pages: [std::ptr::null_mut(); PAGES],
            order: Vec::new(),
        }
    }

    /// What `id` stands for.
    pub fn get(&self, id: i32) -> &PnTexReg {
        static NONE: Empty = Empty(PnTexReg::NONE);
        let id = id as u32 as usize;
        match self.pages.get(id / PAGE) {
            // SAFETY: a page holds `PAGE` of them.
            Some(page) if !page.is_null() => unsafe { &*page.add(id % PAGE) },
            _ => &NONE.0,
        }
    }

    /// `id` stands for `r` from now on. false: there is no such ID, or no memory.
    pub fn set(&mut self, id: i32, r: &PnTexReg) -> bool {
        let at = id as usize;
        if id <= 0 || at >= PN_TEX_IDS {
            return false;
        }
        let page = &mut self.pages[at / PAGE];
        if page.is_null() {
            let Ok(layout) = Layout::array::<PnTexReg>(PAGE) else {
                return false;
            };
            if self.order.try_reserve(1).is_err() {
                return false;
            }
            // SAFETY: not of size 0; all zero is `PnTexReg::NONE`.
            let new = unsafe { alloc_zeroed(layout) }.cast::<PnTexReg>();
            if new.is_null() {
                return false;
            }
            *page = new;
            self.order.push((at / PAGE) as u32);
        }
        // SAFETY: as in `get`.
        unsafe { *page.add(at % PAGE) = *r };
        true
    }

    /// The number of places to look at for registrations ([`Self::at`]).
    pub fn places(&self) -> usize {
        self.order.len() * PAGE
    }

    /// The ID at `place` and what it stands for. An ID keeps its place.
    pub fn at(&self, place: usize) -> Option<(i32, &PnTexReg)> {
        let first = *self.order.get(place / PAGE)? as usize * PAGE;
        let id = (first + place % PAGE) as i32;
        Some((id, self.get(id)))
    }

    /// The IDs that stand for a texture.
    pub fn registered(&self) -> impl Iterator<Item = (i32, &PnTexReg)> {
        (0..self.places())
            .filter_map(|place| self.at(place))
            .filter(|(_, r)| r.t.serial != 0)
    }

    /// The texture `serial` turned out to be linear, with rows of `stride` bytes where it says none.
    pub fn make_linear(&mut self, serial: u64, stride: u32) {
        for &page in &self.order {
            // SAFETY: a page there is, of `PAGE` registrations.
            let page = unsafe { std::slice::from_raw_parts_mut(self.pages[page as usize], PAGE) };
            for r in page.iter_mut().filter(|r| r.t.serial == serial) {
                r.t.d.flags |= LINEAR;
                if r.t.d.stride == 0 {
                    r.t.d.stride = stride;
                }
            }
        }
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

struct Empty(PnTexReg);

// SAFETY: never written, and its pointers are null.
unsafe impl Sync for Empty {}

static VERSIONS: [AtomicU32; PN_TEX_GPU_IDS] = [const { AtomicU32::new(0) }; PN_TEX_GPU_IDS];
static BUFFERS: [AtomicBool; PN_TEX_GPU_IDS] = [const { AtomicBool::new(false) }; PN_TEX_GPU_IDS];
static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Monotonic epoch bumped whenever any texture registry entry is updated.
pub fn epoch() -> u64 {
    EPOCH.load(Acquire)
}

/// Bumps the global texture registry epoch (including IDs past `PN_TEX_GPU_IDS` and linear updates).
pub fn bump_epoch() {
    EPOCH.fetch_add(1, Release);
}

/// How often each ID below [`PN_TEX_GPU_IDS`] was registered: what was found for an ID holds while its number stays.
pub fn versions() -> &'static [AtomicU32; PN_TEX_GPU_IDS] {
    &VERSIONS
}

/// The version of `id`; None: it has none.
pub fn version(id: i32) -> Option<u32> {
    let at = usize::try_from(id).ok().filter(|id| *id > 0)?;
    Some(VERSIONS.get(at)?.load(Acquire))
}

/// Whether `id` stands for a buffer texture; None: only its registration says.
pub fn is_buffer(id: i32) -> Option<bool> {
    Some(BUFFERS.get(id.max(0) as usize)?.load(Acquire))
}

/// `id` below [`PN_TEX_GPU_IDS`] was registered as `r`, which is in the registry by now.
pub fn registered(id: i32, r: &PnTexReg) {
    if let (Some(buffer), Some(version)) = (BUFFERS.get(id as usize), VERSIONS.get(id as usize)) {
        buffer.store(r.target() == target::BUFFER, Release);
        version.fetch_add(1, Release);
    }
    bump_epoch();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(serial: u64, target: i32) -> PnTexReg {
        let mut r = PnTexReg::NONE;
        (r.t.serial, r.t.d.target) = (serial, target);
        r
    }

    #[test]
    fn three_large_pools_take_a_page_each_and_keep_their_places() {
        let mut all = Box::new(Registry::new());
        for bank in [2, 1, 0] {
            assert!(all.set((bank << 20) + 7, &reg(900 + bank as u64, 1)));
        }
        assert_eq!(all.places(), 3 * PAGE);
        for bank in 0..3 {
            let id = (bank << 20) + 7;
            assert_eq!(all.get(id).t.serial, 900 + bank as u64);
            let (at, r) = all.at((2 - bank as usize) * PAGE + 7).unwrap();
            assert_eq!((at, r.t.serial), (id, 900 + bank as u64));
        }
        let ids: Vec<i32> = all.registered().map(|(id, _)| id).collect();
        assert_eq!(ids, [(2 << 20) + 7, (1 << 20) + 7, 7]);
        assert!(all.at(3 * PAGE).is_none());
    }

    #[test]
    fn what_is_no_texture_id_stands_for_nothing() {
        let mut all = Box::new(Registry::new());
        for id in [0, -1, i32::MIN, PN_TEX_IDS as i32, i32::MAX] {
            assert!(!all.set(id, &reg(1, 1)));
            assert_eq!(all.get(id).t.serial, 0);
        }
        let last = PN_TEX_IDS as i32 - 1;
        assert!(all.set(last, &reg(1, 1)));
        assert_eq!(all.get(last).t.serial, 1);
        assert!(all.set(last, &PnTexReg::NONE));
        assert_eq!(all.registered().count(), 0);
        assert_eq!((version(0), version(1 << 20)), (None, None));
        assert_eq!((is_buffer(0), is_buffer(-1)), (Some(false), Some(false)));
        assert_eq!(is_buffer(1 << 20), None);
    }

    #[test]
    fn a_registration_raises_its_ids_version_and_says_whether_it_is_a_buffer() {
        // (the tests share the process: IDs of this one alone)
        let id = PN_TEX_GPU_IDS as i32 - 1;
        assert_eq!((version(id), is_buffer(id)), (Some(0), Some(false)));
        registered(id, &reg(5, target::BUFFER));
        assert_eq!((version(id), is_buffer(id)), (Some(1), Some(true)));
        let mut viewed = reg(5, target::BUFFER);
        (viewed.has_v, viewed.v.set, viewed.v.target) = (true, PnNvnTextureView::TARGET, 1);
        registered(id, &viewed);
        assert_eq!((version(id), is_buffer(id)), (Some(2), Some(false)));
        registered(id, &PnTexReg::NONE);
        assert_eq!(is_buffer(id), Some(false), "no texture");
        registered(id + 1, &reg(5, target::BUFFER)); // has neither
    }

    #[test]
    fn a_late_video_texture_becomes_linear_everywhere() {
        let mut all = Box::new(Registry::new());
        let mut own = reg(3, 1);
        own.t.d.stride = 64;
        for (id, r) in [(1, reg(3, 1)), (700, own), (2, reg(4, 1))] {
            assert!(all.set(id, &r));
        }
        all.make_linear(3, 7680);
        let row = |id| (all.get(id).t.d.flags, all.get(id).t.d.stride);
        assert_eq!(
            [row(1), row(700), row(2)],
            [(LINEAR, 7680), (LINEAR, 64), (0, 0)]
        );
    }
}
