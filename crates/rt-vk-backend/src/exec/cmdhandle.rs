// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A recording starts at an eight-byte-aligned command header. A guest can
//! also submit a bogus handle (even 1). Reject obvious non-records before
//! walking a list, including JUMP and CALL targets. An aligned pointer outside
//! guest mappings may be host memory lent to the guest, so this is not proof
//! that every address that passes actually holds a record.

use std::ffi::{c_int, c_void};

/// `dm_guest_unmapped`: how many pages of `[at, at + len)` the guest has not mapped. It never reads them.
pub type PnVkbUnmapped = extern "C" fn(at: usize, len: usize) -> u64;

/// Whether `handle` cannot be a record.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cmd_bad(handle: *const c_void, unmapped: PnVkbUnmapped) -> c_int {
    let at = handle.addr();
    (at < 4096 || at & 7 != 0 || unmapped(at, 8) != 0).into()
}

/// Compact a submission in order and report the first rejection for the log.
///
/// # Safety
/// For a positive count, handles names that many writable pointers. The
/// three outputs are writable and distinct from the array and each other.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_cmd_keep(
    handles: *mut *const u8,
    count: c_int,
    unmapped: PnVkbUnmapped,
    bad: &mut c_int,
    first: &mut c_int,
    value: &mut *const u8,
) -> c_int {
    *bad = 0;
    *first = -1;
    *value = std::ptr::null();
    if count <= 0 {
        return 0;
    }
    // SAFETY: the caller owns this array until submission. The handles
    // themselves are copied as pointer values and never dereferenced.
    let entries = unsafe { std::slice::from_raw_parts_mut(handles, count as usize) };
    let mut kept = 0;
    for i in 0..entries.len() {
        let handle = entries[i];
        if pn_vkb_cmd_bad(handle.cast(), unmapped) == 0 {
            entries[kept] = handle;
            kept += 1;
        } else {
            if *bad == 0 {
                *first = i as c_int;
                *value = handle;
            }
            *bad += 1;
        }
    }
    kept as c_int
}
