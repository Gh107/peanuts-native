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

static OF_SHADERS: LazyLock<Grown<Set, PnVkbLayout>> = LazyLock::new(|| Grown::new(4096));
thread_local! {
    /// The layout asked for last: draw after draw has the same shaders.
    static LAST: Cell<Option<(&'static Set, &'static PnVkbLayout)>> = const { Cell::new(None) };
}
static MADE: LazyLock<Grown<Places, PnVkbLayout>> = LazyLock::new(|| Grown::new(1024));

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
    let mut known = LAST.get().filter(|(last, _)| **last == set);
    if known.is_none() {
        known = OF_SHADERS.find(&set, |k| *k == set);
        if known.is_some() {
            LAST.set(known);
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
}
