// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bounded, RAM-pressure-aware pool of GPU-retired `VkImage` + `PnTexMemory` pairs (`DM_VK_IMG_PARK`).
//!
//! When enabled (`DM_VK_IMG_PARK=<frames>`, default `0` = off, clamped to `1..=120`), eligible
//! non-sparse, non-child images whose GPU fences have retired have their views destroyed and their
//! underlying `VkImage` and exclusive memory parked briefly for exact-match reuse in [`super::images`].
//! Entries expire after `park_frames` frames, and the entire pool drains immediately whenever
//! memory pressure is asserted (`lock_free_pressed()` or urgent prune) or on shutdown.

use super::Tex;
use rt_config::env_store::pn_rt_env_get;
use rt_texture::image::{PN_TEX_LISTED, PnTexMemory};
use std::collections::{HashSet, VecDeque};
use std::ffi::CStr;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// Maximum retention window allowed for `DM_VK_IMG_PARK` (in frames).
pub const IMG_PARK_MAX_FRAMES: u64 = 120;
/// Maximum number of parked images retained at once.
pub const IMG_PARK_MAX_COUNT: usize = 64;
/// Maximum total bytes retained across all parked images (64 MiB).
pub const IMG_PARK_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Exact creation key for a parked `VkImage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImageParkKey {
    pub vk_format: i32,
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub layers: u32,
    pub samples: u32,
    pub tiling: i32,
    pub usage: u32,
    pub flags: u32,
    pub image_type: i32,
}

/// Optional `VkImageFormatListCreateInfo` view formats attached to a `VkImage`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageParkViewList {
    pub count: u32,
    pub formats: [i32; PN_TEX_LISTED as usize],
}

impl ImageParkViewList {
    pub(crate) fn from_slice(count: u32, src: &[i32; PN_TEX_LISTED as usize]) -> Self {
        let count = count.min(PN_TEX_LISTED);
        let mut formats = [0i32; PN_TEX_LISTED as usize];
        let n = count as usize;
        formats[..n].copy_from_slice(&src[..n]);
        Self { count, formats }
    }

    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            count: 0,
            formats: [0i32; PN_TEX_LISTED as usize],
        }
    }
}

impl PartialEq for ImageParkViewList {
    fn eq(&self, other: &Self) -> bool {
        let n = self.count.min(PN_TEX_LISTED) as usize;
        self.count == other.count && self.formats[..n] == other.formats[..n]
    }
}

impl Eq for ImageParkViewList {}

/// Ownership record for a retired `VkImage` and its exclusive `PnTexMemory`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ParkedImage {
    pub key: ImageParkKey,
    pub view_list: ImageParkViewList,
    pub img: u64,
    pub mem: PnTexMemory,
    pub bytes: u64,
    pub retired_frame: u64,
}

// SAFETY: A parked image has retired past its GPU fence, is referenced nowhere else, and its
// `PnTexMemory` (`dm`, `blk`) is accessed only after removal from the `Mutex<ImagePark>` on the
// thread that either reuses or frees it.
unsafe impl Send for ParkedImage {}

/// Counters tracking `ImagePark` activity and current footprint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ImageParkStats {
    pub hits: u64,
    pub misses: u64,
    pub parked: u64,
    pub evicted: u64,
    pub expired: u64,
    pub pressure_drains: u64,
    pub current_count: usize,
    pub current_bytes: u64,
}

/// Pure, bounded, RAM-pressure-aware pool of retired `VkImage` handles and their memory.
pub(crate) struct ImagePark {
    max_frames: u64,
    max_count: usize,
    max_bytes: u64,
    entries: VecDeque<ParkedImage>,
    total_bytes: u64,
    plain_handles: HashSet<u64>,
    stats: ImageParkStats,
}

impl ImagePark {
    pub(crate) fn new(max_frames: u64, max_count: usize, max_bytes: u64) -> Self {
        Self {
            max_frames: max_frames.min(IMG_PARK_MAX_FRAMES),
            max_count,
            max_bytes,
            entries: VecDeque::new(),
            total_bytes: 0,
            plain_handles: HashSet::new(),
            stats: ImageParkStats::default(),
        }
    }

    pub(crate) fn with_defaults(max_frames: u64) -> Self {
        Self::new(max_frames, IMG_PARK_MAX_COUNT, IMG_PARK_MAX_BYTES)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn max_frames(&self) -> u64 {
        self.max_frames
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn stats(&self) -> ImageParkStats {
        ImageParkStats {
            current_count: self.entries.len(),
            current_bytes: self.total_bytes,
            ..self.stats
        }
    }

    pub(crate) fn mark_plain(&mut self, img: u64) {
        if img != 0 {
            self.plain_handles.insert(img);
        }
    }

    pub(crate) fn take_plain(&mut self, img: u64) -> bool {
        img != 0 && self.plain_handles.remove(&img)
    }

    /// Returns whether an image satisfies all safety and budget requirements to be parked.
    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn is_eligible(
        &self,
        pressed: bool,
        par_is_null: bool,
        rs_is_null: bool,
        zold_is_null: bool,
        img: u64,
        has_mem: bool,
        mem_z: u16,
        mem_fam: u16,
        gl_ahb: u8,
        depth: u32,
        bytes: u64,
        is_plain: bool,
    ) -> bool {
        self.max_frames > 0
            && self.max_count > 0
            && !pressed
            && par_is_null
            && rs_is_null
            && zold_is_null
            && img != 0
            && has_mem
            && mem_z == 0
            && mem_fam == 0
            && gl_ahb == 0
            && depth == 1
            && bytes > 0
            && bytes <= self.max_bytes
            && !is_plain
    }

    /// Parks `entry`, returning any images that must be destroyed immediately by the caller
    /// (evicted oldest entries, `entry` itself when ineligible/disabled, or the whole pool on
    /// memory pressure).
    pub(crate) fn park(&mut self, entry: ParkedImage, pressed: bool) -> Vec<ParkedImage> {
        if pressed {
            let mut out = self.drain_pressure();
            out.push(entry);
            return out;
        }
        if self.max_frames == 0
            || self.max_count == 0
            || entry.img == 0
            || entry.bytes == 0
            || entry.bytes > self.max_bytes
        {
            return vec![entry];
        }
        let mut evicted = Vec::new();
        while self.entries.len() >= self.max_count
            || self.total_bytes.saturating_add(entry.bytes) > self.max_bytes
        {
            let Some(oldest) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(oldest.bytes);
            self.stats.evicted = self.stats.evicted.saturating_add(1);
            evicted.push(oldest);
        }
        self.total_bytes = self.total_bytes.saturating_add(entry.bytes);
        self.stats.parked = self.stats.parked.saturating_add(1);
        self.entries.push_back(entry);
        evicted
    }

    /// Sweeps expired entries first, then pops the most recently parked exact match for
    /// `(key, view_list)`. Drains everything and returns `None` on pressure or disabled mode,
    /// and rejects reuse when the caller requires zeroed contents.
    pub(crate) fn take(
        &mut self,
        key: &ImageParkKey,
        view_list: &ImageParkViewList,
        current_frame: u64,
        requires_zeroed: bool,
        pressed: bool,
    ) -> (Option<ParkedImage>, Vec<ParkedImage>) {
        if pressed {
            return (None, self.drain_pressure());
        }
        if self.max_frames == 0 {
            return (None, self.drain());
        }
        let expired = self.sweep(current_frame, false);
        if requires_zeroed {
            // Parked images keep prior owner contents and must not satisfy zeroed allocations.
            return (None, expired);
        }
        let found = self
            .entries
            .iter()
            .rposition(|e| e.key == *key && e.view_list == *view_list);
        if let Some(idx) = found {
            let entry = self.entries.remove(idx).expect("index from rposition");
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            self.stats.hits = self.stats.hits.saturating_add(1);
            (Some(entry), expired)
        } else {
            self.stats.misses = self.stats.misses.saturating_add(1);
            (None, expired)
        }
    }

    /// Removes and returns entries older than `max_frames`, or drains the entire pool when
    /// `pressed` is true or parking is disabled.
    pub(crate) fn sweep(&mut self, current_frame: u64, pressed: bool) -> Vec<ParkedImage> {
        if pressed {
            return self.drain_pressure();
        }
        if self.max_frames == 0 {
            return self.drain();
        }
        let mut expired = Vec::new();
        let mut i = 0;
        while i < self.entries.len() {
            if current_frame.saturating_sub(self.entries[i].retired_frame) > self.max_frames {
                let entry = self.entries.remove(i).expect("index in bounds");
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                self.stats.expired = self.stats.expired.saturating_add(1);
                expired.push(entry);
            } else {
                i += 1;
            }
        }
        expired
    }

    /// Unconditionally drains and returns all parked images.
    pub(crate) fn drain(&mut self) -> Vec<ParkedImage> {
        self.total_bytes = 0;
        self.entries.drain(..).collect()
    }

    fn drain_pressure(&mut self) -> Vec<ParkedImage> {
        if !self.entries.is_empty() {
            self.stats.pressure_drains = self.stats.pressure_drains.saturating_add(1);
        }
        self.drain()
    }
}

/// Parses `DM_VK_IMG_PARK` as a frame count clamped to `0..=IMG_PARK_MAX_FRAMES`.
/// Negative, empty, unset, or non-numeric values disable parking (`0`).
pub fn parse_park_frames(raw: Option<&str>) -> u64 {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    let Ok(val) = text.parse::<i64>() else {
        return 0;
    };
    if val <= 0 {
        0
    } else {
        (val as u64).min(IMG_PARK_MAX_FRAMES)
    }
}

/// Reads `DM_VK_IMG_PARK` from `rt_config::env_store`.
pub fn park_frames_from_env() -> u64 {
    // SAFETY: static NUL-terminated UTF-8 key; returned pointer is static for process lifetime.
    let ptr = unsafe { pn_rt_env_get(c"DM_VK_IMG_PARK".as_ptr()) };
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: non-null NUL-terminated string owned by `rt_config::env_store`.
    let raw = unsafe { CStr::from_ptr(ptr) }.to_str().ok();
    parse_park_frames(raw)
}

static PARK: OnceLock<Mutex<ImagePark>> = OnceLock::new();
static PARK_ENABLED: AtomicBool = AtomicBool::new(false);
static PARK_NONEMPTY: AtomicBool = AtomicBool::new(false);
static PARK_TOTAL_BYTES: AtomicU64 = AtomicU64::new(0);

fn global_park() -> &'static Mutex<ImagePark> {
    PARK.get_or_init(|| {
        let frames = park_frames_from_env();
        PARK_ENABLED.store(frames > 0, Relaxed);
        Mutex::new(ImagePark::with_defaults(frames))
    })
}

pub(super) fn is_enabled() -> bool {
    let _ = global_park();
    PARK_ENABLED.load(Relaxed)
}

/// Current total bytes retained across all parked `VkImage` allocations.
pub(super) fn park_total_bytes() -> u64 {
    PARK_TOTAL_BYTES.load(Relaxed)
}

/// Returns whether a newly created image may try reusing a parked image.
pub(super) fn can_take_parked(
    residency: bool,
    has_family: bool,
    plain: bool,
    zeroed: bool,
    depth: u32,
    pressed: bool,
    enabled: bool,
) -> bool {
    !residency && !has_family && !plain && !zeroed && depth == 1 && !pressed && enabled
}

fn update_nonempty(park: &ImagePark) {
    PARK_NONEMPTY.store(!park.is_empty(), Relaxed);
    PARK_TOTAL_BYTES.store(park.total_bytes(), Relaxed);
}

fn destroy_parked_list(tex: &Tex, mut entries: Vec<ParkedImage>) {
    for entry in &mut entries {
        // SAFETY: ownership transferred out of the park; nothing else references `img` or `mem`.
        unsafe {
            if entry.img != 0 {
                (tex.vk.destroy_image)(tex.device(), entry.img, null());
            }
            (tex.host.lifetime.free_memory)(&mut entry.mem);
        }
    }
}

pub(super) fn park_mark_plain(img: u64) {
    if !is_enabled() || img == 0 {
        return;
    }
    let mut park = super::lock(global_park());
    park.mark_plain(img);
}

pub(super) fn park_take_plain(img: u64) -> bool {
    if !is_enabled() || img == 0 {
        return false;
    }
    let mut park = super::lock(global_park());
    park.take_plain(img)
}

pub(super) fn park_try_take(
    tex: &Tex,
    key: &ImageParkKey,
    view_list: &ImageParkViewList,
    requires_zeroed: bool,
    pressed: bool,
) -> Option<ParkedImage> {
    if !is_enabled() || !PARK_NONEMPTY.load(Relaxed) {
        return None;
    }
    if requires_zeroed && !pressed {
        return None;
    }
    let (hit, expired) = {
        let mut park = super::lock(global_park());
        let out = park.take(key, view_list, tex.frame(), requires_zeroed, pressed);
        update_nonempty(&park);
        out
    };
    if !expired.is_empty() {
        destroy_parked_list(tex, expired);
    }
    hit
}

#[allow(clippy::too_many_arguments)]
pub(super) fn park_or_destroy(
    tex: &Tex,
    key: ImageParkKey,
    view_list: ImageParkViewList,
    img: u64,
    mem: PnTexMemory,
    bytes: u64,
    retired_frame: u64,
    pressed: bool,
) {
    let entry = ParkedImage {
        key,
        view_list,
        img,
        mem,
        bytes,
        retired_frame,
    };
    if !is_enabled() {
        destroy_parked_list(tex, vec![entry]);
        return;
    }
    let evicted = {
        let mut park = super::lock(global_park());
        let out = park.park(entry, pressed);
        update_nonempty(&park);
        out
    };
    if !evicted.is_empty() {
        destroy_parked_list(tex, evicted);
    }
}

pub(super) fn park_sweep(tex: &Tex, current_frame: u64, pressed: bool) {
    if !is_enabled() || !PARK_NONEMPTY.load(Relaxed) {
        return;
    }
    let evicted = {
        let mut park = super::lock(global_park());
        let out = park.sweep(current_frame, pressed);
        update_nonempty(&park);
        out
    };
    if !evicted.is_empty() {
        destroy_parked_list(tex, evicted);
    }
}

/// Immediately destroys all parked `VkImage` handles and their memory (e.g. on shutdown or
/// aggressive memory reclaim).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_img_park_drain() {
    if !PARK_NONEMPTY.load(Relaxed) {
        return;
    }
    let Some(t) = super::tex() else {
        return;
    };
    let drained = {
        let mut park = super::lock(global_park());
        let out = park.drain();
        update_nonempty(&park);
        out
    };
    if !drained.is_empty() {
        destroy_parked_list(t, drained);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_config::env_store::pn_rt_env_set_override;
    use std::ffi::CString;
    use std::ptr::null_mut;

    fn make_key(w: u32, h: u32, fmt: i32) -> ImageParkKey {
        ImageParkKey {
            vk_format: fmt,
            width: w,
            height: h,
            mips: 1,
            layers: 1,
            samples: 1,
            tiling: 0,
            usage: 0x17,
            flags: 0,
            image_type: 1,
        }
    }

    fn make_mem(size: u64) -> PnTexMemory {
        PnTexMemory {
            dm: std::ptr::without_provenance_mut(size as usize | 0x1000),
            off: 0,
            size,
            blk: null_mut(),
            units: 0,
            z: 0,
            fam: 0,
        }
    }

    fn make_entry(id: u64, w: u32, h: u32, bytes: u64, frame: u64) -> ParkedImage {
        ParkedImage {
            key: make_key(w, h, 37),
            view_list: ImageParkViewList::empty(),
            img: id,
            mem: make_mem(bytes),
            bytes,
            retired_frame: frame,
        }
    }

    #[test]
    fn parse_clamps_and_rejects_invalid() {
        assert_eq!(parse_park_frames(None), 0);
        assert_eq!(parse_park_frames(Some("")), 0);
        assert_eq!(parse_park_frames(Some("0")), 0);
        assert_eq!(parse_park_frames(Some("-5")), 0);
        assert_eq!(parse_park_frames(Some("abc")), 0);
        assert_eq!(parse_park_frames(Some(" 30 ")), 30);
        assert_eq!(parse_park_frames(Some("120")), 120);
        assert_eq!(parse_park_frames(Some("999")), IMG_PARK_MAX_FRAMES);
    }

    #[test]
    fn env_store_roundtrip() {
        let key = CString::new("DM_VK_IMG_PARK").unwrap();
        let v_on = CString::new("45").unwrap();
        let v_high = CString::new("500").unwrap();
        // SAFETY: valid static-like CStrings.
        unsafe {
            pn_rt_env_set_override(key.as_ptr(), v_on.as_ptr());
            assert_eq!(park_frames_from_env(), 45);
            pn_rt_env_set_override(key.as_ptr(), v_high.as_ptr());
            assert_eq!(park_frames_from_env(), IMG_PARK_MAX_FRAMES);
            pn_rt_env_set_override(key.as_ptr(), null());
            assert_eq!(park_frames_from_env(), 0);
        }
    }

    #[test]
    fn zero_off_mode_never_parks_or_hits() {
        let mut park = ImagePark::with_defaults(0);
        assert_eq!(park.max_frames(), 0);
        let entry = make_entry(1, 256, 256, 4096, 10);
        let evicted = park.park(entry, false);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].img, 1);
        assert!(park.is_empty());

        let (hit, expired) = park.take(
            &make_key(256, 256, 37),
            &ImageParkViewList::empty(),
            10,
            false,
            false,
        );
        assert!(hit.is_none());
        assert!(expired.is_empty());
    }

    #[test]
    fn hit_miss_and_view_list_exact_match() {
        let mut park = ImagePark::with_defaults(30);
        let k = make_key(1280, 720, 37);
        let mut vl = ImageParkViewList::empty();
        vl.count = 2;
        vl.formats[0] = 37;
        vl.formats[1] = 43;

        let e1 = ParkedImage {
            key: k,
            view_list: vl,
            img: 10,
            mem: make_mem(1024),
            bytes: 1024,
            retired_frame: 100,
        };
        let e2 = ParkedImage {
            key: k,
            view_list: vl,
            img: 20,
            mem: make_mem(1024),
            bytes: 1024,
            retired_frame: 101,
        };
        assert!(park.park(e1, false).is_empty());
        assert!(park.park(e2, false).is_empty());
        assert_eq!(park.len(), 2);
        assert_eq!(park.total_bytes(), 2048);

        // Wrong format -> miss.
        let (miss, expired) = park.take(&make_key(1280, 720, 44), &vl, 105, false, false);
        assert!(miss.is_none());
        assert!(expired.is_empty());

        // Wrong view list -> miss.
        let (miss_vl, _) = park.take(&k, &ImageParkViewList::empty(), 105, false, false);
        assert!(miss_vl.is_none());

        // Exact match -> LIFO hit (most recently retired image first).
        let (hit1, _) = park.take(&k, &vl, 105, false, false);
        assert_eq!(hit1.map(|e| e.img), Some(20));
        let (hit2, _) = park.take(&k, &vl, 106, false, false);
        assert_eq!(hit2.map(|e| e.img), Some(10));
        assert!(park.is_empty());
        assert_eq!(park.total_bytes(), 0);
        assert_eq!(park.stats().hits, 2);
        assert_eq!(park.stats().misses, 2);
    }

    #[test]
    fn expiry_sweep_drops_only_stale_entries() {
        let mut park = ImagePark::with_defaults(10);
        assert!(
            park.park(make_entry(1, 64, 64, 1024, 100), false)
                .is_empty()
        );
        assert!(
            park.park(make_entry(2, 64, 64, 1024, 105), false)
                .is_empty()
        );
        assert!(
            park.park(make_entry(3, 64, 64, 1024, 110), false)
                .is_empty()
        );

        // Frame 110: diff is 10, 5, 0 -> none strictly > 10.
        assert!(park.sweep(110, false).is_empty());
        assert_eq!(park.len(), 3);

        // Frame 111: entry 1 has diff 11 > 10 -> expired.
        let exp = park.sweep(111, false);
        assert_eq!(exp.iter().map(|e| e.img).collect::<Vec<_>>(), vec![1]);
        assert_eq!(park.len(), 2);
        assert_eq!(park.total_bytes(), 2048);

        // `take` also sweeps expired entries before matching.
        let (hit, exp2) = park.take(
            &make_key(64, 64, 37),
            &ImageParkViewList::empty(),
            120,
            false,
            false,
        );
        assert_eq!(exp2.iter().map(|e| e.img).collect::<Vec<_>>(), vec![2]);
        assert_eq!(hit.map(|e| e.img), Some(3));
        assert_eq!(park.stats().expired, 2);
    }

    #[test]
    fn count_and_byte_caps_evict_oldest() {
        let mut by_count = ImagePark::new(60, 2, 1024 * 1024);
        assert!(
            by_count
                .park(make_entry(1, 32, 32, 100, 1), false)
                .is_empty()
        );
        assert!(
            by_count
                .park(make_entry(2, 32, 32, 100, 2), false)
                .is_empty()
        );
        let ev = by_count.park(make_entry(3, 32, 32, 100, 3), false);
        assert_eq!(ev.iter().map(|e| e.img).collect::<Vec<_>>(), vec![1]);
        assert_eq!(by_count.len(), 2);
        assert_eq!(by_count.stats().evicted, 1);

        let mut by_bytes = ImagePark::new(60, 64, 1000);
        assert!(
            by_bytes
                .park(make_entry(10, 32, 32, 400, 1), false)
                .is_empty()
        );
        assert!(
            by_bytes
                .park(make_entry(11, 32, 32, 400, 2), false)
                .is_empty()
        );
        let ev2 = by_bytes.park(make_entry(12, 32, 32, 500, 3), false);
        assert_eq!(ev2.iter().map(|e| e.img).collect::<Vec<_>>(), vec![10]);
        assert_eq!(by_bytes.total_bytes(), 900);

        // Single image exceeding max_bytes is returned directly without disturbing existing entries.
        let ev_big = by_bytes.park(make_entry(13, 1024, 1024, 1001, 4), false);
        assert_eq!(ev_big.iter().map(|e| e.img).collect::<Vec<_>>(), vec![13]);
        assert_eq!(by_bytes.len(), 2);
    }

    #[test]
    fn pressure_drains_immediately_and_blocks_parking() {
        let mut park = ImagePark::with_defaults(60);
        assert!(park.park(make_entry(1, 64, 64, 1024, 10), false).is_empty());
        assert!(park.park(make_entry(2, 64, 64, 1024, 11), false).is_empty());

        // Parking under pressure drains existing pool AND returns the new entry.
        let drained = park.park(make_entry(3, 64, 64, 1024, 12), true);
        assert_eq!(drained.len(), 3);
        assert!(park.is_empty());
        assert_eq!(park.total_bytes(), 0);
        assert_eq!(park.stats().pressure_drains, 1);

        // Sweep under pressure also drains.
        assert!(park.park(make_entry(4, 64, 64, 1024, 13), false).is_empty());
        let swept = park.sweep(13, true);
        assert_eq!(swept.iter().map(|e| e.img).collect::<Vec<_>>(), vec![4]);
        assert!(park.is_empty());
        assert_eq!(park.stats().pressure_drains, 2);

        // Take under pressure returns None and drains.
        assert!(park.park(make_entry(5, 64, 64, 1024, 14), false).is_empty());
        let (hit, taken_drain) = park.take(
            &make_key(64, 64, 37),
            &ImageParkViewList::empty(),
            14,
            false,
            true,
        );
        assert!(hit.is_none());
        assert_eq!(
            taken_drain.iter().map(|e| e.img).collect::<Vec<_>>(),
            vec![5]
        );
        assert!(park.is_empty());
    }

    #[test]
    fn take_rejects_when_caller_requires_zeroed() {
        let mut park = ImagePark::with_defaults(10);
        let k = make_key(64, 64, 37);
        let vl = ImageParkViewList::empty();
        assert!(park.park(make_entry(1, 64, 64, 1024, 10), false).is_empty());
        assert!(park.park(make_entry(2, 64, 64, 1024, 25), false).is_empty());

        // Caller requiring zeroed contents gets None while stale entry 1 still expires and
        // live entry 2 stays parked for a non-zeroed caller.
        let (hit, expired) = park.take(&k, &vl, 25, true, false);
        assert!(hit.is_none());
        assert_eq!(expired.iter().map(|e| e.img).collect::<Vec<_>>(), vec![1]);
        assert_eq!(park.len(), 1);
        assert_eq!(park.total_bytes(), 1024);
        assert_eq!(park.stats().hits, 0);
        assert_eq!(park.stats().misses, 0);

        let (hit2, expired2) = park.take(&k, &vl, 25, false, false);
        assert_eq!(hit2.map(|e| e.img), Some(2));
        assert!(expired2.is_empty());
        assert!(park.is_empty());
        assert_eq!(park.total_bytes(), 0);
        assert!(!can_take_parked(false, false, false, true, 1, false, true));
        assert!(can_take_parked(false, false, false, false, 1, false, true));
    }

    #[test]
    fn bytes_accounting_conserves_total_across_park_take_evict_drain() {
        let mut park = ImagePark::new(10, 2, 3000);
        let mut cache_bytes = 2500u64; // live images 1000 + 1500
        let k1 = make_key(64, 64, 37);
        let vl = ImageParkViewList::empty();

        // Park image 1 (1000): moves from cache_bytes to park.total_bytes.
        cache_bytes -= 1000;
        assert!(park.park(make_entry(1, 64, 64, 1000, 10), false).is_empty());
        assert_eq!(cache_bytes + park.total_bytes(), 2500);

        // Take image 1 back: moves from park.total_bytes back to cache_bytes.
        let (hit, _) = park.take(&k1, &vl, 11, false, false);
        let entry = hit.expect("parked hit");
        cache_bytes += entry.bytes;
        assert_eq!(cache_bytes, 2500);
        assert_eq!(park.total_bytes(), 0);

        // Fill to byte cap and evict oldest on overflow: only freed entries reduce total.
        cache_bytes -= 1000;
        assert!(park.park(make_entry(1, 64, 64, 1000, 12), false).is_empty());
        cache_bytes -= 1500;
        assert!(park.park(make_entry(2, 64, 64, 1500, 13), false).is_empty());
        assert_eq!(cache_bytes + park.total_bytes(), 2500);

        // Parking a 1000-byte entry evicts entry 1 (1000 bytes).
        let ev = park.park(make_entry(3, 64, 64, 1000, 14), false);
        let freed: u64 = ev.iter().map(|e| e.bytes).sum();
        assert_eq!(freed, 1000);
        assert_eq!(cache_bytes + park.total_bytes(), 2500);

        // Drain releases the exact remaining parked bytes.
        let drained = park.drain();
        let drained_bytes: u64 = drained.iter().map(|e| e.bytes).sum();
        assert_eq!(drained_bytes, 2500);
        assert_eq!(park.total_bytes(), 0);
        assert_eq!(cache_bytes + park.total_bytes(), 0);
    }

    #[test]
    fn plain_handle_cleanup_prevents_recycled_handle_poisoning() {
        let mut park = ImagePark::with_defaults(30);
        // Handle 0x42 created plain, then bind fails and Draft::drop clears the mark.
        park.mark_plain(0x42);
        assert!(park.take_plain(0x42));
        // Recycled handle 0x42 created later as a normal image is no longer marked plain.
        let is_plain = park.take_plain(0x42);
        assert!(!is_plain);
        assert!(park.is_eligible(
            false, true, true, true, 0x42, true, 0, 0, 0, 1, 1024, is_plain
        ));
    }

    #[test]
    fn eligibility_checks_reject_sparse_child_shared_plain_and_zold() {
        let park = ImagePark::with_defaults(30);
        assert!(park.is_eligible(false, true, true, true, 1, true, 0, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(true, true, true, true, 1, true, 0, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, false, true, true, 1, true, 0, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, true, false, true, 1, true, 0, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, true, true, false, 1, true, 0, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, true, true, true, 0, true, 0, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, true, true, true, 1, false, 0, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, true, true, true, 1, true, 1, 0, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, true, true, true, 1, true, 0, 1, 0, 1, 1024, false));
        assert!(!park.is_eligible(false, true, true, true, 1, true, 0, 0, 1, 1, 1024, false));
        assert!(!park.is_eligible(false, true, true, true, 1, true, 0, 0, 0, 4, 1024, false));
        assert!(!park.is_eligible(false, true, true, true, 1, true, 0, 0, 0, 1, 0, false));
        assert!(!park.is_eligible(
            false,
            true,
            true,
            true,
            1,
            true,
            0,
            0,
            0,
            1,
            IMG_PARK_MAX_BYTES + 1,
            false
        ));
        assert!(!park.is_eligible(false, true, true, true, 1, true, 0, 0, 0, 1, 1024, true));
    }
}
