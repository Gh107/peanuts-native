// SPDX-License-Identifier: GPL-3.0-only
//! Borrow the importer's NxTitle arrays for the duration of one lookup.
#[path = "../../../../../crates/archives/src/nx/selection_raw.rs"]
#[allow(dead_code)] // Only the runtime formats WrongApp diagnostics.
mod selection_raw;
use crate::nx_nca::Title;
use core::{
    ffi::{CStr, c_char, c_int},
    ptr, slice,
};
use selection_raw::{Kind, Record, choose};

#[repr(C)]
pub struct Selection {
    base: *const Title,
    update: *const Title,
    addon: *const Title,
}

/// # Safety
/// The caller owns n title arrays with corresponding nonnegative counts.
/// The optional selection is NUL-terminated. out is writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_direct_choose(
    titles: *const *const Title,
    counts: *const c_int,
    n: c_int,
    index: c_int,
    pick: *const c_char,
    out: *mut Selection,
) -> bool {
    let token = if pick.is_null() {
        None
    } else {
        Some(unsafe { CStr::from_ptr(pick) }.to_bytes())
    };
    let rows = (0..n)
        .flat_map(|i| {
            let len = unsafe { *counts.add(i as usize) };
            if len <= 0 {
                return &[][..];
            }
            unsafe { slice::from_raw_parts(*titles.add(i as usize), len as usize) }
        })
        .filter_map(|t| {
            let kind = match t.kind {
                0 => Kind::Base,
                1 => Kind::Update,
                2 => Kind::Addon,
                _ => return None,
            };
            let id = if kind == Kind::Addon {
                &t.data
            } else {
                &t.program
            };
            Some(Record {
                item: t as *const Title,
                kind,
                title: t.title_id,
                app: if kind == Kind::Base {
                    t.title_id
                } else {
                    t.app_id
                },
                version: t.version,
                content: id.split(|&b| b == 0).next().unwrap_or_default(),
            })
        });
    let Ok(c) = choose(rows, 0, false, u32::try_from(index).ok(), token) else {
        return false;
    };
    unsafe {
        out.write(Selection {
            base: c.base.unwrap_or(ptr::null()),
            update: c.update.unwrap_or(ptr::null()),
            addon: c.addon.unwrap_or(ptr::null()),
        })
    };
    true
}

/// Copy the path list, leaving any content selection borrowed from the spec.
/// A missing token is distinct from an empty token, which must fail validation.
///
/// # Safety
/// The caller has checked that the NUL-terminated spec fits in the disjoint,
/// writable paths buffer. The spec remains live until the selection is read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_direct_paths(spec: *const c_char, paths: *mut c_char) -> *const c_char {
    const PICK: &[u8] = b"|pick/";
    let bytes = unsafe { CStr::from_ptr(spec) }.to_bytes();
    let split = bytes.windows(PICK.len()).position(|w| w == PICK);
    let len = split.unwrap_or(bytes.len());
    unsafe {
        ptr::copy_nonoverlapping(spec, paths, len);
        paths.add(len).write(0);
        split.map_or(ptr::null(), |at| spec.add(at + PICK.len()))
    }
}

/// # Safety
/// The argument is a C string or null. Zero is never a valid application ID.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_dump_app(s: *const c_char) -> u64 {
    if s.is_null() {
        return 0;
    }
    let Ok(mut id) = <[u8; 16]>::try_from(unsafe { CStr::from_ptr(s) }.to_bytes()) else {
        return 0;
    };
    id.make_ascii_uppercase();
    selection_raw::number(&id, 16).unwrap_or(0)
}
