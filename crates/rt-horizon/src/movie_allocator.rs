// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Some old SDKs use the graphics driver allocator for movie objects. The host
//! takes over graphics initialization, so the SDK has no default heap to use.

use std::ffi::{c_char, c_void};

pub type PnMovieAlloc = Option<unsafe extern "C" fn(usize, usize, *mut c_void) -> *mut c_void>;
pub type PnMovieFree = Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>;
pub type PnMovieRealloc =
    Option<unsafe extern "C" fn(*mut c_void, usize, *mut c_void) -> *mut c_void>;
type SetAllocator = unsafe extern "C" fn(PnMovieAlloc, PnMovieFree, PnMovieRealloc, *mut c_void);

/// Forward the game's callbacks when the SDK uses NvOsAlloc for android::HeapObject.
///
/// # Safety
/// `lookup` returns guest symbol addresses or null. The SDK setter must have the
/// SetGraphicsAllocator ABI. The callbacks and user data live as long as the SDK uses them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_allocator(
    lookup: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    alloc: PnMovieAlloc,
    free: PnMovieFree,
    realloc: PnMovieRealloc,
    user: *mut c_void,
) -> bool {
    // SAFETY: the names are terminated and the loader returns the original guest functions.
    unsafe {
        if lookup(c"_ZN7android10HeapObjectnwEm".as_ptr()).is_null() {
            return false;
        }
        let set =
            lookup(c"_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_".as_ptr());
        if set.is_null() {
            return false;
        }
        let set = std::mem::transmute::<*mut c_void, SetAllocator>(set);
        set(alloc, free, realloc, user);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::ptr::null_mut;

    unsafe extern "C" fn absent(_: *const c_char) -> *mut c_void {
        null_mut()
    }

    unsafe extern "C" fn alloc(_: usize, _: usize, user: *mut c_void) -> *mut c_void {
        user
    }
    unsafe extern "C" fn free(_: *mut c_void, _: *mut c_void) {}
    unsafe extern "C" fn realloc(_: *mut c_void, _: usize, user: *mut c_void) -> *mut c_void {
        user
    }

    unsafe extern "C" fn record(
        a: PnMovieAlloc,
        f: PnMovieFree,
        r: PnMovieRealloc,
        user: *mut c_void,
    ) {
        // SAFETY: the test passes a live result flag as the user pointer.
        unsafe {
            *user.cast::<bool>() = a.is_some_and(|p| {
                std::ptr::fn_addr_eq(
                    p,
                    alloc as unsafe extern "C" fn(usize, usize, *mut c_void) -> *mut c_void,
                )
            }) && f.is_some_and(|p| {
                std::ptr::fn_addr_eq(p, free as unsafe extern "C" fn(*mut c_void, *mut c_void))
            }) && r.is_some_and(|p| {
                std::ptr::fn_addr_eq(
                    p,
                    realloc as unsafe extern "C" fn(*mut c_void, usize, *mut c_void) -> *mut c_void,
                )
            });
        }
    }

    unsafe extern "C" fn lookup<const HEAP: bool, const SET: bool>(
        s: *const c_char,
    ) -> *mut c_void {
        // SAFETY: the helper only passes C string literals.
        let name = unsafe { CStr::from_ptr(s) };
        if (HEAP && name == c"_ZN7android10HeapObjectnwEm")
            || (SET && name == c"_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_")
        {
            record as *mut c_void
        } else {
            null_mut()
        }
    }

    #[test]
    fn only_the_movie_sdk_gets_the_original_callbacks() {
        let cases: [unsafe extern "C" fn(*const c_char) -> *mut c_void; 4] = [
            absent,
            lookup::<false, true>,
            lookup::<true, false>,
            lookup::<true, true>,
        ];
        for (i, find) in cases.into_iter().enumerate() {
            let mut received = false;
            let user = (&raw mut received).cast();
            // SAFETY: the mock setter writes only to the live flag.
            let sent = unsafe {
                pn_hz_movie_allocator(find, Some(alloc), Some(free), Some(realloc), user)
            };
            assert_eq!((sent, received), (i == 3, i == 3));
        }
    }
}
