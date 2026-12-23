// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Which queue frame generation presents on, and that no driver's refusal of it keeps a game from starting.

use rt_gpu_hal::device_facts::PN_HAL_NO_QUEUE;
use rt_gpu_hal::present_queue::{pick, pn_hal_create_device, pn_hal_present_queue};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

#[test]
fn a_second_queue_of_the_replays_family_or_one_that_runs_no_commands() {
    // the Adreno 740 (AYN Thor): Qualcomm's driver, Turnip T30, and Turnip without sparse binding
    assert_eq!(pick(&[(0x9B, 3), (0x8, 1)], 0), Some((0, 1)));
    assert_eq!(pick(&[(0xF, 1), (0x8, 1)], 0), Some((1, 0)));
    assert_eq!(pick(&[(0x7, 1)], 0), None);
    // transfer or compute runs commands, and a family with nothing is none
    assert_eq!(pick(&[(0xF, 1), (0xC, 1), (0xE, 4), (0, 1)], 0), None);
    assert_eq!(pick(&[(0x4, 2), (0x7, 1), (0x8, 1)], 1), Some((2, 0)));
    assert_eq!(pick(&[], PN_HAL_NO_QUEUE), None);

    // VkQueueFamilyProperties: queueFlags, queueCount, then 16 bytes the pick does not read
    let props = [[0xFu32, 1, 9, 9, 9, 9], [0x8, 1, 9, 9, 9, 9]];
    let ask = |props: *const c_void, n| {
        let (mut family, mut index) = (7, 7);
        // SAFETY: `n` structures of 24 bytes, or null.
        unsafe { pn_hal_present_queue(props, n, 0, &raw mut family, &raw mut index) };
        (family, index)
    };
    assert_eq!(ask(props.as_ptr().cast(), 2), (1, 0));
    assert_eq!(ask(props.as_ptr().cast(), 1), (PN_HAL_NO_QUEUE, 0));
    assert_eq!(ask(null(), 2), (PN_HAL_NO_QUEUE, 0));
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

thread_local! {
    /// What each call asked for, and the results still to give.
    static ASKED: RefCell<Vec<Queues>> = const { RefCell::new(Vec::new()) };
    static ANSWERS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn create(
    gpu: *mut c_void,
    info: *const c_void,
    allocator: *const c_void,
    device: *mut *mut c_void,
) -> i32 {
    assert!(gpu as usize == 11 && allocator.is_null());
    // SAFETY: what pn_hal_create_device made.
    let queues = unsafe {
        let i = &*info.cast::<DeviceInfo>();
        // the rest of the caller's structure comes through
        assert_eq!((i.s_type, i.p_next as usize, i.flags), (3, 22, 0));
        assert_eq!((i.enabled_layer_count, i.enabled_extension_count), (0, 5));
        assert_eq!(i.pp_enabled_extension_names as usize, 33);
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

/// The result, the family left, the refusal, and what the driver was asked for.
fn make(
    (family, index): (u32, u32),
    (ask, driver_default): (i32, bool),
    answers: &[i32],
) -> (i32, u32, i32, Vec<Queues>) {
    ANSWERS.set(answers.to_vec());
    let info = DeviceInfo {
        s_type: 3,
        p_next: 22 as *const c_void,
        flags: 0,
        queue_create_info_count: 0,
        p_queue_create_infos: null(),
        enabled_layer_count: 0,
        pp_enabled_layer_names: null(),
        enabled_extension_count: 5,
        pp_enabled_extension_names: 33 as *const c_void,
        p_enabled_features: null(),
    };
    let (mut family, mut refused, mut device) = (family, 7, null_mut());
    // SAFETY: the structure above and three locals.
    let r = unsafe {
        pn_hal_create_device(
            create,
            11 as *mut c_void,
            (&raw const info).cast(),
            0,
            &raw mut family,
            index,
            ask,
            driver_default,
            &raw mut refused,
            &raw mut device,
        )
    };
    assert_eq!(device as usize == 44, r == 0);
    assert!(ANSWERS.take().is_empty(), "asked as often as expected");
    (r, family, refused, ASKED.take())
}

#[test]
fn the_switch_decides_over_the_drivers_default() {
    let (none, one) = (PN_HAL_NO_QUEUE, vec![vec![(0, 1)]]);
    let turnip = vec![vec![(0, 1), (1, 1)]];
    assert_eq!(make((1, 0), (-1, true), &[0]), (0, 1, 0, turnip.clone()));
    assert_eq!(make((1, 0), (1, false), &[0]), (0, 1, 0, turnip));
    assert_eq!(make((1, 0), (-1, false), &[0]), (0, none, 0, one.clone()));
    assert_eq!(make((1, 0), (0, true), &[0]), (0, none, 0, one.clone()));
    assert_eq!(make((none, 0), (1, true), &[0]), (0, none, 0, one));
    // two queues of one family are one structure
    assert_eq!(
        make((0, 1), (1, false), &[0]),
        (0, 0, 0, vec![vec![(0, 2)]])
    );
}

#[test]
fn a_driver_that_refuses_the_second_queue_still_makes_the_device() {
    let none = PN_HAL_NO_QUEUE;
    let asked = vec![vec![(0, 1), (1, 1)], vec![(0, 1)]];
    assert_eq!(
        make((1, 0), (-1, true), &[-3, 0]),
        (0, none, -3, asked.clone())
    );
    // and one that cannot make it at all says so
    assert_eq!(make((1, 0), (-1, true), &[-3, -4]), (-4, none, -3, asked));
    assert_eq!(
        make((1, 0), (0, true), &[-4]),
        (-4, none, 0, vec![vec![(0, 1)]])
    );
}
