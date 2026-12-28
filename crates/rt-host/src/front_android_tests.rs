// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::ffi::CStr;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

static STEP: AtomicI32 = AtomicI32::new(0);

pub(super) unsafe fn mallopt(option: c_int, value: c_int) -> c_int {
    assert_eq!((option, value), (-204, 0));
    STEP.store(1, SeqCst);
    0 // A rejected request must still enter main.
}

pub(super) unsafe fn main(argc: c_int, argv: *mut *mut c_char) -> c_int {
    assert_eq!(STEP.swap(2, SeqCst), 1);
    assert_eq!(argc, 1);
    assert_eq!(unsafe { CStr::from_ptr(*argv) }, c"game");
    42
}

pub(super) unsafe fn vka_pso_prepare_launch() {
    assert_eq!(STEP.swap(3, SeqCst), 2);
}

#[test]
fn launch_order_and_exit_code() {
    extern "C" fn guest() {
        assert_eq!(STEP.swap(4, SeqCst), 3);
    }
    let mut argv = [c"game".as_ptr().cast_mut(), null_mut()];
    assert_eq!(unsafe { nxhost_main(1, argv.as_mut_ptr()) }, 42);
    unsafe { front_run(guest) };
    assert_eq!(STEP.load(SeqCst), 4);
}

#[allow(non_upper_case_globals)]
pub(super) static mut g_swkbd_min_chars: c_int = -1;

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn android_text_input(
    title: *const c_char,
    sub: *const c_char,
    guide: *const c_char,
    initial: *const c_char,
    max: c_int,
    min: c_int,
    out: *mut c_char,
    cap: c_int,
) -> c_int {
    assert_eq!((max, cap), (15, 16));
    for (p, expected) in [title, sub, guide, initial]
        .into_iter()
        .zip([c"t", c"s", c"g", c"i"])
    {
        assert_eq!(unsafe { CStr::from_ptr(p) }, expected);
    }
    unsafe { *out = min as c_char };
    -1
}

#[test]
fn keyboard_forwards_strings_and_clamps_minimum() {
    let mut out = [0; 16];
    for (min, expected) in [(-1, 0), (0, 0), (7, 7)] {
        unsafe {
            g_swkbd_min_chars = min;
            assert_eq!(
                front_text_input(
                    c"t".as_ptr(),
                    c"s".as_ptr(),
                    c"g".as_ptr(),
                    c"i".as_ptr(),
                    15,
                    out.as_mut_ptr(),
                    16
                ),
                -1
            );
        }
        assert_eq!(out[0], expected);
    }
}

pub(super) unsafe fn android_user_select(
    names: *const *const c_char,
    offered: *const c_int,
    n: c_int,
    default: c_int,
) -> c_int {
    assert_eq!(unsafe { CStr::from_ptr(*names) }, c"user");
    assert_eq!((unsafe { *offered }, n, default), (3, 1, 3));
    -2
}

pub(super) unsafe fn android_controller_support(arg: *const c_void, count: *mut c_int) -> c_int {
    unsafe { *count = *arg.cast::<c_int>() };
    1
}

#[test]
fn applet_results_and_player_count() {
    let mut count = 0;
    unsafe {
        assert_eq!(front_user_select(&c"user".as_ptr(), &3, 1, 3), -2);
        assert_eq!(
            front_controller_support((&2i32 as *const i32).cast(), &mut count),
            1
        );
    }
    assert_eq!(count, 2);
}

#[test]
fn environment_uses_the_host_snapshot() {
    let key = c"PN_FRONT_TEST".as_ptr();
    unsafe {
        rt_config::pn_rt_env_set_override(key, c"active".as_ptr());
        assert_eq!(nxhost_env_get(key), rt_config::pn_rt_env_get(key));
        assert!(!nxhost_env_get(key).is_null());
        rt_config::pn_rt_env_set_override(key, null());
        assert!(nxhost_env_get(key).is_null());
    }
}
