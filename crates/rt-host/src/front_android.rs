// SPDX-License-Identifier: GPL-3.0-only
//! Android launcher and applet bridge (engine/host/front.h).
use std::ffi::{c_char, c_int, c_void};
use std::io::Write;

// Bionic malloc.h. Disable top-byte tags before any guest allocation.
const M_BIONIC_SET_HEAP_TAGGING_LEVEL: c_int = -204;
const M_HEAP_TAGGING_LEVEL_NONE: c_int = 0;

#[cfg(not(test))]
mod host {
    use super::*;
    unsafe extern "C" {
        pub fn mallopt(option: c_int, value: c_int) -> c_int;
        pub fn main(argc: c_int, argv: *mut *mut c_char) -> c_int;
        pub fn vka_pso_prepare_launch();
        pub static mut g_swkbd_min_chars: c_int;
        pub fn android_text_input(
            title: *const c_char,
            sub: *const c_char,
            guide: *const c_char,
            initial: *const c_char,
            max: c_int,
            min: c_int,
            out: *mut c_char,
            cap: c_int,
        ) -> c_int;
        pub fn android_user_select(
            names: *const *const c_char,
            offered: *const c_int,
            n: c_int,
            default: c_int,
        ) -> c_int;
        pub fn android_controller_support(arg: *const c_void, count: *mut c_int) -> c_int;
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_main(argc: c_int, argv: *mut *mut c_char) -> c_int {
    if unsafe { host::mallopt(M_BIONIC_SET_HEAP_TAGGING_LEVEL, M_HEAP_TAGGING_LEVEL_NONE) } == 0 {
        let _ = writeln!(
            std::io::stderr().lock(),
            "[dm] [RED] heap pointer tagging could not be turned off: guest code sees tagged pointers"
        );
    }
    unsafe { host::main(argc, argv) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_env_get(key: *const c_char) -> *const c_char {
    unsafe { rt_config::pn_rt_env_get(key) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn front_run(guest: unsafe extern "C" fn()) {
    unsafe { host::vka_pso_prepare_launch() };
    let _ = writeln!(
        std::io::stderr().lock(),
        "[dm] front end: the guest runs on this thread; presents go to the launcher's window (nxhost_set_window)"
    );
    unsafe { guest() };
}

// The launcher borrows the caller's buffers only for the duration of each call.
#[unsafe(no_mangle)]
unsafe extern "C" fn front_text_input(
    title: *const c_char,
    sub: *const c_char,
    guide: *const c_char,
    initial: *const c_char,
    max: c_int,
    out: *mut c_char,
    cap: c_int,
) -> c_int {
    let min = unsafe { host::g_swkbd_min_chars }.max(0);
    unsafe { host::android_text_input(title, sub, guide, initial, max, min, out, cap) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn front_user_select(
    names: *const *const c_char,
    offered: *const c_int,
    n: c_int,
    default: c_int,
) -> c_int {
    unsafe { host::android_user_select(names, offered, n, default) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn front_controller_support(arg: *const c_void, count: *mut c_int) -> c_int {
    unsafe { host::android_controller_support(arg, count) }
}

#[cfg(test)]
#[path = "front_android_tests.rs"]
mod host;
