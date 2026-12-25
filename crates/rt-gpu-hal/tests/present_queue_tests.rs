// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Which queue frame generation presents on, and that no driver's refusal of it keeps a game from starting.

use rt_gpu_hal::device_facts::PN_HAL_NO_QUEUE;
use rt_gpu_hal::present_queue::{offered, pick, pn_hal_create_device, pn_hal_present_queue};
use rt_gpu_hal::{VK_DRIVER_ID_MESA_TURNIP, VK_DRIVER_ID_QUALCOMM_PROPRIETARY};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::ptr::{null, null_mut};

const QUALCOMM: i32 = VK_DRIVER_ID_QUALCOMM_PROPRIETARY;
const TURNIP: i32 = VK_DRIVER_ID_MESA_TURNIP;

#[test]
fn a_second_queue_of_the_replays_family_or_one_that_runs_no_commands() {
    let pick =
        |families: &[(u32, u32)], replay, driver| pick(offered(families, replay), replay, driver);
    // the Adreno 740 (AYN Thor): Qualcomm's driver, Turnip T30, and Turnip without sparse binding
    assert_eq!(pick(&[(0x9B, 3), (0x8, 1)], 0, QUALCOMM), Some((0, 1)));
    assert_eq!(pick(&[(0xF, 1), (0x8, 1)], 0, TURNIP), Some((1, 0)));
    assert_eq!(pick(&[(0x7, 1)], 0, TURNIP), None);
    // a second queue Mesa pretends is never taken, not even when there is no other
    assert_eq!(pick(&[(0xF, 2), (0x8, 1)], 0, TURNIP), Some((1, 0)));
    assert_eq!(pick(&[(0x7, 2)], 0, TURNIP), None);
    // transfer or compute runs commands, and a family with nothing is none
    let others = [(0xF, 1), (0xC, 1), (0xE, 4), (0, 1)];
    assert_eq!(pick(&others, 0, QUALCOMM), None);
    let last = [(0x4, 2), (0x7, 1), (0x8, 1)];
    assert_eq!(pick(&last, 1, QUALCOMM), Some((2, 0)));
    assert_eq!(pick(&[], PN_HAL_NO_QUEUE, QUALCOMM), None);

    // VkQueueFamilyProperties: queueFlags, queueCount, then 16 bytes that are not read
    let props = [[0xFu32, 3, 9, 9, 9, 9], [0x8, 1, 9, 9, 9, 9]];
    let read = |props: *const c_void, n| {
        let (mut family, mut own) = (7, 7);
        // SAFETY: `n` structures of 24 bytes, or null.
        unsafe { pn_hal_present_queue(props, n, 0, &raw mut family, &raw mut own) };
        (family, own)
    };
    assert_eq!(read(props.as_ptr().cast(), 2), (1, 3));
    assert_eq!(read(props.as_ptr().cast(), 1), (PN_HAL_NO_QUEUE, 3));
    assert_eq!(read(null(), 2), (PN_HAL_NO_QUEUE, 0));
}

/// The C structures, by their fields' names in vulkan_core.h.
#[repr(C)]
struct QueueInfo {
    s_type: i32,
    p_next: *const c_void,
    flags: u32,
    queue_family_index: u32,
    queue_count: u32,
    p_queue_priorities: *const f32,
}
#[repr(C)]
struct DeviceInfo {
    s_type: i32,
    p_next: *const c_void,
    flags: u32,
    queue_create_info_count: u32,
    p_queue_create_infos: *const QueueInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const c_void,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const c_void,
    p_enabled_features: *const c_void,
}

/// The queues of one call, as (family, count).
type Queues = Vec<(u32, u32)>;

/// `VkBaseInStructure`, the end of a chain, and five extensions.
#[repr(C)]
struct Rest {
    s_type: i32,
    p_next: *const c_void,
    names: [*const c_char; 5],
}
// SAFETY: constants.
unsafe impl Sync for Rest {}
static REST: Rest = Rest { s_type: 0, p_next: null(), names: [c"VK_KHR_swapchain".as_ptr(); 5] };

thread_local! {
    /// What each call asked for, and the results still to give.
    static ASKED: RefCell<Vec<Queues>> = const { RefCell::new(Vec::new()) };
    static ANSWERS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static ON_TURNIP: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "C" fn create(
    gpu: *mut c_void,
    info: *const c_void,
    allocator: *const c_void,
    device: *mut *mut c_void,
) -> i32 {
    assert!(gpu as usize == 11 && allocator.is_null() != ON_TURNIP.get(), "Turnip's allocations alone are ours");
    // SAFETY: what pn_hal_create_device made.
    let queues = unsafe {
        let i = &*info.cast::<DeviceInfo>();
        // the rest of the caller's structure comes through
        assert_eq!((i.s_type, i.p_next, i.flags), (3, (&raw const REST).cast(), 0));
        assert_eq!((i.enabled_layer_count, i.enabled_extension_count), (0, 5));
        assert_eq!(i.pp_enabled_extension_names, (&raw const REST.names).cast());
        assert!(i.pp_enabled_layer_names.is_null() && i.p_enabled_features.is_null());
        std::slice::from_raw_parts(i.p_queue_create_infos, i.queue_create_info_count as usize)
    };
    let asked = queues.iter().map(|q| {
        assert_eq!((q.s_type, q.flags), (2, 0));
        assert!(q.p_next.is_null());
        // SAFETY: one priority for each queue.
        let p = unsafe { std::slice::from_raw_parts(q.p_queue_priorities, q.queue_count as usize) };
        assert!(p.iter().all(|p| *p == 1.0));
        (q.queue_family_index, q.queue_count)
    });
    ASKED.with_borrow_mut(|a| a.push(asked.collect()));
    let r = ANSWERS.with_borrow_mut(|a| a.remove(0));
    if r == 0 {
        // SAFETY: the caller's.
        unsafe { *device = 44 as *mut c_void };
    }
    r
}

/// The result, the queue there is to present on, the refusal, and what the driver was asked for.
type Made = (i32, Option<(u32, u32)>, i32, Vec<Queues>);

/// `sparse`, `own`: what [`offered`] read of the device.
fn make(
    (sparse, own): (u32, u32),
    driver: i32,
    (ask, driver_default): (i32, bool),
    answers: &[i32],
) -> Made {
    ANSWERS.set(answers.to_vec());
    ON_TURNIP.set(driver == TURNIP);
    let info = DeviceInfo {
        s_type: 3,
        p_next: (&raw const REST).cast(),
        flags: 0,
        queue_create_info_count: 0,
        p_queue_create_infos: null(),
        enabled_layer_count: 0,
        pp_enabled_layer_names: null(),
        enabled_extension_count: 5,
        pp_enabled_extension_names: (&raw const REST.names).cast(),
        p_enabled_features: null(),
    };
    let (mut family, mut index, mut refused, mut device) = (sparse, own, 7, null_mut());
    // SAFETY: the structure above and four locals.
    let r = unsafe {
        pn_hal_create_device(
            create,
            11 as *mut c_void,
            (&raw const info).cast(),
            0,
            &raw mut family,
            &raw mut index,
            driver,
            ask,
            driver_default,
            &raw mut refused,
            &raw mut device,
        )
    };
    assert_eq!(device as usize == 44, r == 0);
    assert!(ANSWERS.take().is_empty(), "asked as often as expected");
    let queue = (family != PN_HAL_NO_QUEUE).then_some((family, index));
    (r, queue, refused, ASKED.take())
}

const NONE: u32 = PN_HAL_NO_QUEUE;

#[test]
fn the_switch_decides_over_the_drivers_default() {
    let one = vec![vec![(0, 1)]];
    let turnip = vec![vec![(0, 1), (1, 1)]];
    let on = (0, Some((1, 0)), 0, turnip);
    let off = (0, None, 0, one);
    assert_eq!(make((1, 1), TURNIP, (-1, true), &[0]), on);
    assert_eq!(make((1, 1), TURNIP, (1, false), &[0]), on);
    assert_eq!(make((1, 1), TURNIP, (-1, false), &[0]), off);
    assert_eq!(make((1, 1), TURNIP, (0, true), &[0]), off);
    assert_eq!(make((NONE, 1), TURNIP, (1, true), &[0]), off);
    // Qualcomm's three queues: off until asked for, then two queues of one family in one structure
    assert_eq!(make((1, 3), QUALCOMM, (-1, false), &[0]), off);
    let both = (0, Some((0, 1)), 0, vec![vec![(0, 2)]]);
    assert_eq!(make((1, 3), QUALCOMM, (1, false), &[0]), both);
    // the one Mesa pretends
    assert_eq!(make((1, 2), TURNIP, (-1, true), &[0]), on);
    assert_eq!(make((NONE, 2), TURNIP, (-1, true), &[0]), off);
}

#[test]
fn a_driver_that_refuses_the_second_queue_still_makes_the_device() {
    let asked = vec![vec![(0, 1), (1, 1)], vec![(0, 1)]];
    let made = make((1, 1), TURNIP, (-1, true), &[-3, 0]);
    assert_eq!(made, (0, None, -3, asked.clone()));
    // and one that cannot make it at all says so
    let made = make((1, 1), TURNIP, (-1, true), &[-3, -4]);
    assert_eq!(made, (-4, None, -3, asked));
    let made = make((1, 1), TURNIP, (0, true), &[-4]);
    assert_eq!(made, (-4, None, 0, vec![vec![(0, 1)]]));
}
