// SPDX-License-Identifier: GPL-3.0-only
//! The SDK movie decoder goes through its failure path when there is no nvdrv.
//! Letting the SDK connect to the absent service instead aborts the game.

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

const NOT_INITIALIZED: i32 = 3;

unsafe extern "C" fn open(path: *const c_char) -> i32 {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        unsafe extern "C" {
            fn dprintf(fd: i32, fmt: *const c_char, ...) -> i32;
        }
        let path = if path.is_null() {
            c"(null)".as_ptr()
        } else {
            path
        };
        // SAFETY: the SDK supplies a terminated path or null.
        unsafe {
            dprintf(2, c"[dm] [RED] nvdrv: cannot open %s (the host has no nvdrv; only hardware movie decoding uses it)\n".as_ptr(), path);
        }
    }
    -1
}

extern "C" fn close(_: i32) {}

extern "C" fn ioctl(_: i32, _: u32, _: *mut c_void, _: usize) -> i32 {
    NOT_INITIALIZED
}

extern "C" fn map_shared(_: i32) -> i32 {
    NOT_INITIALIZED
}

extern "C" fn query_event(_: i32, _: u32, _: *mut c_void) -> i32 {
    NOT_INITIALIZED
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_nvdrv_force: [super::ForceEntry; 7] = [
    super::ForceEntry {
        name: c"NvOsDrvOpen".as_ptr(),
        function: open as *const c_void,
        why: c"nvdrv open device: the host has no nvdrv, returns −1".as_ptr(),
    },
    super::ForceEntry {
        name: c"NvOsDrvClose".as_ptr(),
        function: close as *const c_void,
        why: c"nvdrv close device; nothing to do".as_ptr(),
    },
    super::ForceEntry {
        name: c"NvOsDrvIoctl".as_ptr(),
        function: ioctl as *const c_void,
        why: c"nvdrv ioctl: returns an error".as_ptr(),
    },
    super::ForceEntry {
        name: c"NvOsDrvIoctl2".as_ptr(),
        function: ioctl as *const c_void,
        why: c"nvdrv ioctl2: returns an error".as_ptr(),
    },
    super::ForceEntry {
        name: c"NvOsDrvIoctl3".as_ptr(),
        function: ioctl as *const c_void,
        why: c"nvdrv ioctl3: returns an error".as_ptr(),
    },
    super::ForceEntry {
        name: c"NvOsDrvMapSharedMem".as_ptr(),
        function: map_shared as *const c_void,
        why: c"nvdrv shared memory map: returns an error".as_ptr(),
    },
    super::ForceEntry {
        name: c"_Z17NvOsDrvQueryEventijPN2nn2os15SystemEventTypeE".as_ptr(),
        function: query_event as *const c_void,
        why: c"nvdrv query event: returns an error".as_ptr(),
    },
];

#[test]
fn unavailable_driver() {
    use std::ptr;
    assert_eq!(unsafe { open(ptr::null()) }, -1);
    assert_eq!(unsafe { open(c"/dev/nvhost-test".as_ptr()) }, -1);
    close(-1);
    assert_eq!(ioctl(-1, 1, ptr::null_mut(), 0), 3);
    assert_eq!(map_shared(-1), 3);
    assert_eq!(query_event(-1, 1, ptr::null_mut()), 3);
}
