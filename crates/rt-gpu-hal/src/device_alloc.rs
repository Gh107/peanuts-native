// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The host memory of the replay's device on Turnip: what Mesa's own allocator does (`malloc`, `realloc`, `free`), but a
//! request for no bytes is no block of the heap.
//!
//! Turnip T30 (PurpleVK 26.3.0-devel git-62ac221a33) asks for `u_trace_submission_data ? 32 : 0` bytes in
//! `kgsl_queue_submit` and never frees the block of none. `malloc(0)` returns a real one, so each `vkQueueSubmit` left one
//! behind: 3.4 MiB a minute at 1,700 submissions a second.

use super::hal::VK_DRIVER_ID_MESA_TURNIP;
use core::ffi::c_void;
use core::ptr::null;

/// `VkAllocationCallbacks`; what comes first is `pUserData`, what comes last the two notes of internal memory, all null.
#[repr(C)]
struct Callbacks {
    user: usize,
    alloc: unsafe extern "C" fn(*mut c_void, usize, usize, i32) -> *mut c_void,
    realloc: unsafe extern "C" fn(*mut c_void, *mut c_void, usize, usize, i32) -> *mut c_void,
    free: unsafe extern "C" fn(*mut c_void, *mut c_void),
    notes: [usize; 2],
}

/// The `VkAllocationCallbacks` to make the device of a driver with; null: the driver's own allocator.
pub fn callbacks(driver_id: i32) -> *const c_void {
    static OURS: Callbacks = Callbacks {
        user: 0,
        alloc,
        realloc,
        free,
        notes: [0; 2],
    };
    if driver_id == VK_DRIVER_ID_MESA_TURNIP {
        (&raw const OURS).cast()
    } else {
        null()
    }
}

/// What a request for no bytes gets. It is never written and never freed.
#[repr(align(64))]
struct Nothing([u8; 64]);
static NOTHING: Nothing = Nothing([0; 64]);

fn nothing() -> *mut c_void {
    NOTHING.0.as_ptr().cast_mut().cast()
}

/// Whether `malloc` aligns to it by itself.
fn plain(align: usize) -> bool {
    align <= 16
}

unsafe extern "C" fn alloc(_: *mut c_void, size: usize, align: usize, _: i32) -> *mut c_void {
    if size == 0 {
        return nothing();
    }
    // SAFETY: a plain allocation.
    unsafe {
        if plain(align) {
            c::malloc(size)
        } else {
            c::aligned(align, size)
        }
    }
}

unsafe extern "C" fn realloc(
    user: *mut c_void,
    old: *mut c_void,
    size: usize,
    align: usize,
    scope: i32,
) -> *mut c_void {
    // SAFETY: `old` is null or came from here and was not freed.
    unsafe {
        if old.is_null() || old == nothing() {
            return if size == 0 {
                core::ptr::null_mut()
            } else {
                alloc(user, size, align, scope)
            };
        }
        if size == 0 {
            c::free(old);
            return core::ptr::null_mut();
        }
        if plain(align) {
            return c::realloc(old, size);
        }
        // `realloc` would drop the alignment. The old block stays when there is no memory for the new one.
        let new = c::aligned(align, size);
        if !new.is_null() {
            new.copy_from_nonoverlapping(old, size.min(c::usable(old)));
            c::free(old);
        }
        new
    }
}

unsafe extern "C" fn free(_: *mut c_void, block: *mut c_void) {
    if block != nothing() {
        // SAFETY: null, or from here and not freed yet.
        unsafe { c::free(block) }
    }
}

/// The C library's, whose blocks a driver may mix with its own.
mod c {
    use core::ffi::c_void;

    unsafe extern "C" {
        pub fn malloc(size: usize) -> *mut c_void;
        pub fn realloc(old: *mut c_void, size: usize) -> *mut c_void;
        pub fn free(block: *mut c_void);
    }

    #[cfg(unix)]
    pub unsafe fn aligned(align: usize, size: usize) -> *mut c_void {
        unsafe extern "C" {
            fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> i32;
        }
        let mut out = core::ptr::null_mut();
        // SAFETY: Vulkan's alignments are powers of two, and this one is above a pointer's.
        match unsafe { posix_memalign(&mut out, align, size) } {
            0 => out,
            _ => core::ptr::null_mut(),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub unsafe fn usable(block: *mut c_void) -> usize {
        unsafe extern "C" {
            fn malloc_usable_size(block: *mut c_void) -> usize;
        }
        // SAFETY: a live block of `malloc` or `posix_memalign`.
        unsafe { malloc_usable_size(block) }
    }

    // Turnip runs on Android and Linux only.
    #[cfg(not(unix))]
    pub unsafe fn aligned(_: usize, _: usize) -> *mut c_void {
        core::ptr::null_mut()
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub unsafe fn usable(_: *mut c_void) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ptr::null_mut;

    #[test]
    fn only_turnip_gets_them() {
        assert!(!callbacks(VK_DRIVER_ID_MESA_TURNIP).is_null());
        assert!(callbacks(8).is_null(), "Qualcomm's driver"); // VK_DRIVER_ID_QUALCOMM_PROPRIETARY
    }

    #[test]
    fn a_request_for_no_bytes_is_no_block() {
        // SAFETY: each block is written within its size and freed once.
        unsafe {
            let none = alloc(null_mut(), 0, 8, 0);
            assert!(!none.is_null() && none.addr() % 64 == 0);
            assert_eq!(alloc(null_mut(), 0, 256, 0), none, "one for all of them");
            free(null_mut(), none);
            free(null_mut(), none);
            free(null_mut(), null_mut());
            assert!(realloc(null_mut(), none, 0, 8, 0).is_null());
            let grown = realloc(null_mut(), none, 40, 8, 0).cast::<u8>();
            assert!(!grown.is_null() && grown.cast() != none);
            grown.write_bytes(1, 40);
            let grown = realloc(null_mut(), grown.cast(), 4000, 8, 0).cast::<u8>();
            assert_eq!(grown.add(39).read(), 1);
            assert!(realloc(null_mut(), grown.cast(), 0, 8, 0).is_null());
        }
        assert_eq!(NOTHING.0, [0; 64]);
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn a_block_keeps_its_alignment_and_bytes_when_it_grows() {
        for align in (0..13).map(|n| 1usize << n) {
            // SAFETY: each block is written within its size and freed once.
            unsafe {
                let small = alloc(null_mut(), 100, align, 0).cast::<u8>();
                assert_eq!(small.addr() % align, 0);
                small.write_bytes(0xa5, 100);
                let large = realloc(null_mut(), small.cast(), 5000, align, 0).cast::<u8>();
                assert_eq!(large.addr() % align, 0);
                assert!((0..100).all(|i| large.add(i).read() == 0xa5));
                free(null_mut(), large.cast());
            }
        }
    }
}
