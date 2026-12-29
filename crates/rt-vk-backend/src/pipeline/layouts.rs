// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pipeline layouts: one per different set 0 ([`rt_pso::set_layout`]), alive as long as the process.
//!
//! A draw finds its layout by its shaders alone: building the bindings and hashing them (3 KB) was a third of the
//! replay's CPU time at 5,500 draws a frame.

use super::driver::{log, red};
use rt_pso::grown::Grown;
use rt_pso::module::host::Few;
use rt_pso::set_layout::{MOST, Places, PnLayoutShader, places};
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// `VKA_NSTAGE`, and the compute stage among them.
const STAGES: usize = 8;
const COMPUTE: usize = 5;
/// `VKA_MEMU_PUSH_BYTES`
const PUSH_BYTES: u32 = 16;
const PUSH_DESCRIPTOR_LAYOUT: u32 = 1;

/// `vka_layout`: 0 where there is none.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbLayout {
    pub layout: u64,
    pub set0: u64,
    /// Whether set 0 is pushed, and its descriptors.
    pub push: i32,
    pub descriptors: u32,
}

/// The device and the switches a new layout is made with.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbLayoutDevice {
    /// `VkDevice`, `vkCreateDescriptorSetLayout`, `vkCreatePipelineLayout`
    pub device: *mut c_void,
    pub create_set: *mut c_void,
    pub create_layout: *mut c_void,
    /// The texture pool's set layout, and the one its reads are reported in (0: none).
    pub pool: u64,
    pub report: u64,
    /// Descriptors a set pushes at most, 0: the device has no push descriptors.
    pub push_most: u32,
    /// `DM_VK_PUSH_DESC` (live): 0 allocates every set, 1 pushes those that fit, -1 as the driver's defaults say.
    pub push: i32,
    /// The defaults that say no: the driver's bugs, and the profile's for it (`push_desc_qcom_old off`).
    pub push_broken: bool,
    pub push_profile_off: bool,
    /// How often a line is said that is said once (`DM_VK_RED_REPEAT`).
    pub repeat: u32,
}

#[repr(C)]
struct SetBinding {
    binding: u32,
    kind: u32,
    count: u32,
    stages: u32,
    samplers: *const c_void,
}

#[repr(C)]
struct SetInfo {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    count: u32,
    bindings: *const SetBinding,
}

#[repr(C)]
struct PushRange {
    stages: u32,
    offset: u32,
    size: u32,
}

#[repr(C)]
struct LayoutInfo {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    set_count: u32,
    sets: *const u64,
    range_count: u32,
    ranges: *const PushRange,
}

type CreateSet =
    unsafe extern "C" fn(*mut c_void, *const SetInfo, *const c_void, *mut u64) -> c_int;
type CreateLayout =
    unsafe extern "C" fn(*mut c_void, *const LayoutInfo, *const c_void, *mut u64) -> c_int;

/// The shaders of a draw, or the one of a dispatch.
#[derive(PartialEq, Eq, Hash)]
struct Set([usize; STAGES], bool);

type LayoutPair = (&'static Set, &'static PnVkbLayout);
const GFX_LAYOUT_SLOTS: usize = 1024;
const COMPUTE_LAYOUT_SLOTS: usize = 8;

/// Generation counter for layout TLS cache invalidation (bumped if layouts are ever cleared/destroyed).
static LAYOUT_CACHE_GEN: AtomicU64 = AtomicU64::new(0);

#[inline]
fn gfx_layout_slot(set: &Set) -> usize {
    let mut h = 0u64;
    for &p in &set.0 {
        h ^= (p as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h = h.rotate_left(13).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    ((h ^ (h >> 32) ^ (h >> 16)) as usize) & (GFX_LAYOUT_SLOTS - 1)
}

#[inline]
fn compute_layout_slot(set: &Set) -> usize {
    let cs = set.0[COMPUTE] as u64;
    let h = cs.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    ((h ^ (h >> 32) ^ (h >> 16)) as usize) & (COMPUTE_LAYOUT_SLOTS - 1)
}

struct LayoutTlsCache {
    epoch: Cell<u64>,
    /// Direct-mapped graphics layout cache so multi-shader frames do not thrash a single slot.
    gfx_recent: [Cell<Option<LayoutPair>>; GFX_LAYOUT_SLOTS],
    /// Last compute layout lookup plus a small direct-mapped table for multi-dispatch frames.
    last_compute: Cell<Option<LayoutPair>>,
    compute_recent: [Cell<Option<LayoutPair>>; COMPUTE_LAYOUT_SLOTS],
}

impl LayoutTlsCache {
    const fn new() -> Self {
        Self {
            epoch: Cell::new(0),
            gfx_recent: [const { Cell::new(None) }; GFX_LAYOUT_SLOTS],
            last_compute: Cell::new(None),
            compute_recent: [const { Cell::new(None) }; COMPUTE_LAYOUT_SLOTS],
        }
    }

    #[inline]
    fn sync_epoch(&self, epoch: u64) {
        if self.epoch.get() != epoch {
            for slot in &self.gfx_recent {
                slot.set(None);
            }
            self.last_compute.set(None);
            for slot in &self.compute_recent {
                slot.set(None);
            }
            self.epoch.set(epoch);
        }
    }

    #[inline]
    fn get(&self, set: &Set, compute: bool, epoch: u64) -> Option<LayoutPair> {
        self.sync_epoch(epoch);
        if !compute {
            let slot = gfx_layout_slot(set);
            return self.gfx_recent[slot]
                .get()
                .filter(|(last, _)| **last == *set);
        }
        if let Some(pair) = self.last_compute.get().filter(|(last, _)| **last == *set) {
            return Some(pair);
        }
        let slot = compute_layout_slot(set);
        let pair = self.compute_recent[slot]
            .get()
            .filter(|(last, _)| **last == *set)?;
        self.last_compute.set(Some(pair));
        Some(pair)
    }

    #[inline]
    fn insert(&self, set: &'static Set, layout: &'static PnVkbLayout, compute: bool, epoch: u64) {
        self.sync_epoch(epoch);
        let pair = Some((set, layout));
        if !compute {
            self.gfx_recent[gfx_layout_slot(set)].set(pair);
        } else {
            self.last_compute.set(pair);
            self.compute_recent[compute_layout_slot(set)].set(pair);
        }
    }
}

static OF_SHADERS: LazyLock<Grown<Set, PnVkbLayout>> = LazyLock::new(|| Grown::new(4096));
thread_local! {
    /// Separate graphics and compute TLS layout caches so draws and dispatches do not evict each other.
    static LAYOUT_CACHE: LayoutTlsCache = const { LayoutTlsCache::new() };
}
static MADE: LazyLock<Grown<Places, PnVkbLayout>> = LazyLock::new(|| Grown::new(1024));

#[cfg(test)]
fn bump_layout_cache_gen() -> u64 {
    LAYOUT_CACHE_GEN.fetch_add(1, Release) + 1
}

fn result(r: c_int) -> Result<(), c_int> {
    if r == 0 { Ok(()) } else { Err(r) }
}

/// # Safety
/// `d` holds the device's functions.
unsafe fn create(p: &Places, d: &PnVkbLayoutDevice) -> PnVkbLayout {
    static OFF: Few = Few::new();
    static REFUSED: Few = Few::new();
    let on = match d.push {
        0 => false,
        1.. => true,
        _ => !(d.push_broken || d.push_profile_off),
    };
    if d.push < 0 && d.push_broken && OFF.within(1) {
        log("push descriptors off by HAL default (DM_VK_PUSH_DESC=1 to override)");
    }
    let descriptors = p.descriptors();
    let push = on && d.push_most != 0 && descriptors <= d.push_most;
    let mut l = PnVkbLayout {
        push: push.into(),
        descriptors,
        ..PnVkbLayout::default()
    };
    let bindings: Vec<SetBinding> = p
        .list
        .iter()
        .map(|b| SetBinding {
            binding: b.binding.into(),
            kind: b.desc.into(),
            count: b.count.into(),
            stages: b.stages.into(),
            samplers: std::ptr::null(),
        })
        .collect();
    let set = SetInfo {
        s_type: 32,
        next: std::ptr::null(),
        flags: if push { PUSH_DESCRIPTOR_LAYOUT } else { 0 },
        count: bindings.len() as u32,
        bindings: bindings.as_ptr(),
    };
    let none = std::ptr::null();
    // SAFETY: the device's functions per contract, and create infos that live through the calls.
    let made = unsafe {
        let create_set = std::mem::transmute::<*mut c_void, CreateSet>(d.create_set);
        let create_layout = std::mem::transmute::<*mut c_void, CreateLayout>(d.create_layout);
        result(create_set(d.device, &set, none, &mut l.set0)).and_then(|()| {
            // set 1 the pool (bindless tables), set 2 the pool reads' bitmap when they are reported (vka_tex.c
            // "Texture pool reads")
            let sets = [l.set0, d.pool, d.report];
            let range = PushRange {
                stages: p.push_stages,
                offset: 0,
                size: PUSH_BYTES,
            };
            let info = LayoutInfo {
                s_type: 30,
                next: none,
                flags: 0,
                set_count: match (d.pool, d.report) {
                    (0, _) => 1,
                    (_, 0) => 2,
                    _ => 3,
                },
                sets: sets.as_ptr(),
                range_count: (p.push_stages != 0).into(),
                ranges: &range,
            };
            result(create_layout(d.device, &info, none, &mut l.layout))
        })
    };
    if let Err(r) = made {
        if REFUSED.within(8) {
            red(&format!(
                "pipeline layout of {} bindings ({descriptors} descriptors): {r}",
                p.list.len()
            ));
        }
        l.layout = 0;
    }
    l
}

/// # Safety
/// `shaders` points to [`STAGES`] pointers.
unsafe fn set_of(shaders: *const *const c_void, compute: bool) -> Set {
    // SAFETY: per contract.
    let all = unsafe { &*shaders.cast::<[usize; STAGES]>() };
    let mut set = Set([0; STAGES], compute);
    for (st, (to, from)) in set.0.iter_mut().zip(all).enumerate() {
        if (st == COMPUTE) == compute {
            *to = *from;
        }
    }
    set
}

/// The layout of the shaders of a draw (a dispatch: `compute`, the one at 5), when it was asked for before.
///
/// # Safety
/// `shaders` points to `VKA_NSTAGE` pointers, `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_layout_known(
    shaders: *const *const c_void,
    compute: bool,
    out: *mut PnVkbLayout,
) -> bool {
    // SAFETY: per contract.
    let set = unsafe { set_of(shaders, compute) };
    let epoch = LAYOUT_CACHE_GEN.load(Acquire);
    let mut known = LAYOUT_CACHE.with(|c| c.get(&set, compute, epoch));
    if known.is_none() {
        known = OF_SHADERS.find(&set, |k| *k == set);
        if let Some((k, l)) = known {
            LAYOUT_CACHE.with(|c| c.insert(k, l, compute, epoch));
        }
    }
    if let Some((_, l)) = known {
        // SAFETY: per contract.
        unsafe { *out = *l };
    }
    known.is_some()
}

/// The layout of `shaders`, made if none of the same bindings is there yet, and known from now; its `layout` is 0 where
/// the driver refuses it or it has too many bindings (said in the log). `described`: the `count` shaders among them, in
/// their order.
///
/// # Safety
/// As [`pn_vkb_layout_known`]; `described` holds `count` shaders with readable records, `device` the device's functions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_layout_make(
    shaders: *const *const c_void,
    compute: bool,
    described: *const PnLayoutShader,
    count: u32,
    device: *const PnVkbLayoutDevice,
    out: *mut PnVkbLayout,
) {
    static FULL: Few = Few::new();
    let l = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: per contract.
        let (list, d) = unsafe {
            (
                std::slice::from_raw_parts(described, count as usize),
                &*device,
            )
        };
        // SAFETY: as above.
        let l = match unsafe { places(list) } {
            // SAFETY: as above.
            Some(p) => *MADE.get_or(p, |p| unsafe { create(p, d) }),
            None => {
                if FULL.within(d.repeat) {
                    red(&format!("more than {MOST} set-0 bindings in one pipeline"));
                }
                PnVkbLayout::default()
            }
        };
        // SAFETY: as above.
        *OF_SHADERS.get_or(unsafe { set_of(shaders, compute) }, |_| l)
    }));
    // SAFETY: per contract.
    unsafe { *out = l.unwrap_or_default() };
}

/// Different layouts made so far.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_layouts() -> u64 {
    MADE.len() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_asked_for_last_is_no_other_shaders() {
        let shaders = |vertex: usize, compute: usize| {
            let mut s = [std::ptr::null::<c_void>(); STAGES];
            (s[0], s[COMPUTE]) = (vertex as *const _, compute as *const _);
            s
        };
        let known = |s: &[*const c_void; STAGES], compute| {
            let mut out = PnVkbLayout::default();
            // SAFETY: eight pointers, which are not followed.
            unsafe { pn_vkb_layout_known(s.as_ptr(), compute, &mut out) }.then_some(out.layout)
        };
        let (a, b, none) = (
            shaders(0x7_0010, 0x7_0020),
            shaders(0x7_0030, 0),
            shaders(0x7_0040, 0),
        );
        for (s, compute, layout) in [(&a, false, 1), (&b, false, 2), (&a, true, 3)] {
            // SAFETY: as above.
            OF_SHADERS.get_or(unsafe { set_of(s.as_ptr(), compute) }, |_| PnVkbLayout {
                layout,
                ..Default::default()
            });
        }
        for _ in 0..2 {
            assert_eq!([known(&a, false), known(&a, false)], [Some(1); 2]);
            assert_eq!(known(&none, false), None);
            assert_eq!([known(&a, false), known(&b, false)], [Some(1), Some(2)]);
            assert_eq!([known(&a, true), known(&a, false)], [Some(3), Some(1)]);
        }
    }

    fn leak_layout(set: &Set, layout: u64) -> LayoutPair {
        let s = Box::leak(Box::new(Set(set.0, set.1)));
        let l = Box::leak(Box::new(PnVkbLayout {
            layout,
            ..Default::default()
        }));
        (s, l)
    }

    fn make_set(vertex: usize, compute: usize, is_compute: bool) -> Set {
        let mut s = [0usize; STAGES];
        if is_compute {
            s[COMPUTE] = compute;
        } else {
            s[0] = vertex;
        }
        Set(s, is_compute)
    }

    #[test]
    fn graphics_and_compute_layout_caches_do_not_evict_each_other() {
        let cache = LayoutTlsCache::new();
        let epoch = 1;
        let gfx_set = make_set(0x8_0010, 0, false);
        let cs_set = make_set(0, 0x8_0020, true);
        let (gfx_k, gfx_l) = leak_layout(&gfx_set, 10);
        let (cs_k, cs_l) = leak_layout(&cs_set, 20);

        cache.insert(gfx_k, gfx_l, false, epoch);
        cache.insert(cs_k, cs_l, true, epoch);

        // Both stay resident in their own slots without evicting each other.
        assert_eq!(cache.get(&gfx_set, false, epoch).unwrap().1.layout, 10);
        assert_eq!(cache.get(&cs_set, true, epoch).unwrap().1.layout, 20);
        assert_eq!(cache.get(&gfx_set, false, epoch).unwrap().1.layout, 10);

        // Compute flag must match exact Set key (gfx set asked as compute must miss).
        let gfx_as_cs = make_set(0x8_0010, 0, true);
        assert!(cache.get(&gfx_as_cs, true, epoch).is_none());
    }

    #[test]
    fn compute_layout_cache_handles_collisions_with_exact_key_match() {
        let cache = LayoutTlsCache::new();
        let epoch = 1;
        let base_cs = make_set(0, 0x9_0000, true);
        let target_slot = compute_layout_slot(&base_cs);

        // Find a distinct compute shader pointer that hashes to the same slot.
        let mut col_cs = make_set(0, 0x9_0100, true);
        while compute_layout_slot(&col_cs) != target_slot {
            col_cs.0[COMPUTE] += 0x100;
        }
        // Also find a non-colliding compute shader pointer.
        let mut other_cs = make_set(0, 0x9_0080, true);
        while compute_layout_slot(&other_cs) == target_slot {
            other_cs.0[COMPUTE] += 0x80;
        }

        let (base_k, base_l) = leak_layout(&base_cs, 101);
        let (col_k, col_l) = leak_layout(&col_cs, 202);
        let (other_k, other_l) = leak_layout(&other_cs, 303);

        cache.insert(base_k, base_l, true, epoch);
        // Colliding key must miss rather than returning base_l.
        assert!(cache.get(&col_cs, true, epoch).is_none());
        cache.insert(col_k, col_l, true, epoch);
        assert_eq!(cache.get(&col_cs, true, epoch).unwrap().1.layout, 202);
        assert!(cache.get(&base_cs, true, epoch).is_none());

        // Non-colliding key stays resident alongside `col_cs` and promotes on hit.
        cache.insert(other_k, other_l, true, epoch);
        assert_eq!(cache.get(&col_cs, true, epoch).unwrap().1.layout, 202);
        assert_eq!(cache.get(&other_cs, true, epoch).unwrap().1.layout, 303);
        assert_eq!(cache.last_compute.get().unwrap().1.layout, 303);
    }

    #[test]
    fn graphics_layout_cache_keeps_multiple_shader_sets_resident() {
        let cache = LayoutTlsCache::new();
        let epoch = 1;
        let sets: Vec<_> = (0..16usize)
            .map(|i| {
                let s = make_set(0xc_0000 + i * 0x100, 0, false);
                let (k, l) = leak_layout(&s, 500 + i as u64);
                cache.insert(k, l, false, epoch);
                (s, 500 + i as u64)
            })
            .collect();
        for (s, expected) in &sets {
            assert_eq!(cache.get(s, false, epoch).unwrap().1.layout, *expected);
        }
        assert!(cache.get(&sets[0].0, false, epoch + 1).is_none());
    }

    #[test]
    fn layout_cache_invalidates_on_generation_bump() {
        let cache = LayoutTlsCache::new();
        let gen1 = bump_layout_cache_gen();
        let gfx_set = make_set(0xa_0010, 0, false);
        let cs_set = make_set(0, 0xa_0020, true);
        let (gfx_k, gfx_l) = leak_layout(&gfx_set, 11);
        let (cs_k, cs_l) = leak_layout(&cs_set, 22);

        cache.insert(gfx_k, gfx_l, false, gen1);
        cache.insert(cs_k, cs_l, true, gen1);
        assert_eq!(cache.get(&gfx_set, false, gen1).unwrap().1.layout, 11);
        assert_eq!(cache.get(&cs_set, true, gen1).unwrap().1.layout, 22);

        let gen2 = bump_layout_cache_gen();
        assert!(gen2 > gen1);
        assert!(cache.get(&gfx_set, false, gen2).is_none());
        assert!(cache.get(&cs_set, true, gen2).is_none());
        assert!(cache.gfx_recent.iter().all(|s| s.get().is_none()));
        assert!(cache.last_compute.get().is_none());
        assert!(cache.compute_recent.iter().all(|s| s.get().is_none()));
    }
}
