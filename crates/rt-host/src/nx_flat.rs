// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The flat index of a dump's RomFS for engine/peanuts/import/nx_direct.c, which declares these functions, allocates, and words the errors: made of the tree
//! nx_nca.c reads. Compared with the C before by tests/test_nx_flat_old_c.py.
use core::{
    ffi::{CStr, c_char, c_int, c_void},
    mem::offset_of,
    slice,
};

#[path = "../../archives/src/nx/flat_raw.rs"]
mod flat_raw;
use flat_raw::{Bad, Kid, RomfsEnt};

/// The start of NxNode (nx_internal.h); nx_direct.c checks the same offsets
#[repr(C)]
pub struct Node {
    pub(crate) name: *const c_char,
    pub(crate) is_dir: c_int,
    pub(crate) kids: *const *const Node,
    pub(crate) nkids: c_int,
    cap: c_int,
    pub(crate) size: u64,
    nca: *const c_void,
    sec: c_int,
    off: u64,
}
const _: () = assert!(
    offset_of!(Node, is_dir) == 8 && offset_of!(Node, kids) == 16 && offset_of!(Node, nkids) == 24
);
const _: () = assert!(offset_of!(Node, size) == 32 && offset_of!(Node, off) == 56);

/// Only for the nodes of a tree the functions below were given
fn kids<'a>(d: *const Node) -> impl Iterator<Item = Kid<'a, *const Node>> {
    // SAFETY: a node of a whole tree: `nkids` children (no array without any), each with a C string for its name
    let kids = unsafe {
        match (*d).nkids {
            ..=0 => &[],
            n => slice::from_raw_parts((*d).kids, n as usize),
        }
    };
    kids.iter().map(|&node| unsafe {
        Kid {
            node,
            name: CStr::from_ptr((*node).name).to_bytes(),
            dir: (*node).is_dir != 0,
            size: (*node).size,
            off: (*node).off,
        }
    })
}

/// How many entries (the root included), bytes of names and directories the index of a tree has; -1: a name no path can hold, -2: more than 32 bits count
///
/// # Safety
/// `root` is a tree of nx_romfs_tree, the others are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_flat_count(
    root: *const Node,
    entries: *mut u64,
    names: *mut u64,
    dirs: *mut u64,
) -> c_int {
    let c = match flat_raw::count(root, kids) {
        Ok(c) => c,
        Err(Bad::Name) => return -1,
        Err(Bad::TooMany) => return -2,
    };
    unsafe {
        *entries = c.entries;
        *names = c.names;
        *dirs = c.dirs;
    }
    0
}

/// The index of a tree, `queue` is scratch; false: the arrays are not of its lengths
///
/// # Safety
/// `root` as nx_flat_count was given it, the arrays zeroed and of the lengths it gave (`e` and `offs`: `entries`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_flat_fill(
    root: *const Node,
    queue: *mut *const Node,
    dirs: u64,
    e: *mut RomfsEnt,
    offs: *mut u64,
    entries: u64,
    names: *mut u8,
    names_len: u64,
) -> bool {
    let (queue, e, offs, names) = unsafe {
        (
            slice::from_raw_parts_mut(queue, dirs as usize),
            slice::from_raw_parts_mut(e, entries as usize),
            slice::from_raw_parts_mut(offs, entries as usize),
            slice::from_raw_parts_mut(names, names_len as usize),
        )
    };
    flat_raw::fill(root, kids, queue, e, offs, names).is_some()
}

/// The entry of a path, -1 when there is none
///
/// # Safety
/// An index nx_flat_fill made; `path` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_flat_find(
    e: *const RomfsEnt,
    entries: u64,
    names: *const u8,
    names_len: u64,
    path: *const c_char,
) -> i64 {
    let (e, names, path) = unsafe {
        (
            slice::from_raw_parts(e, entries as usize),
            slice::from_raw_parts(names, names_len as usize),
            CStr::from_ptr(path).to_bytes(),
        )
    };
    flat_raw::find(e, names, path).map_or(-1, |k| k as i64)
}
