// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The section maps of the importer and the run-time reader (engine/peanuts/import/nx_nca.c, which declares these functions): the tables' entries from
//! their bytes, and the entry and the length of the next piece of a read. nx_nca.c allocates, reads, decrypts and words the errors. The entries are
//! NxReloc, NxSubsec and NxCompEntry of nx_internal.h. An offset plus a length wraps, as the C did: a read whose end wraps is not cut at its entry's end.
//! Compared with that C by tests/test_nx_maps_old_c.py.
use core::slice;

#[path = "../../../../../crates/archives/src/nx/maps_raw.rs"]
mod maps_raw;
use maps_raw::{Bad, CompEntry, Reloc, Subsec, find_by_start};

const _: () = assert!(size_of::<Reloc>() == 32 && size_of::<Subsec>() == 24);
const _: () = assert!(size_of::<CompEntry>() == 32);

/// `n` entries; a map without any may have no array
///
/// # Safety
/// `p` has `n` entries, or `n` is 0.
unsafe fn map<'a, T>(p: *const T, n: u32) -> &'a [T] {
    if n == 0 {
        return &[];
    }
    unsafe { slice::from_raw_parts(p, n as usize) }
}

/// The entry that holds `at` and how many of `*len` bytes from there it covers, into `*len`
fn piece<'a, T>(
    v: &'a [T],
    at: u64,
    len: &mut usize,
    range: impl Fn(&T) -> (u64, u64),
) -> Option<&'a T> {
    let x = find_by_start(v, at, |x| range(x).0)?;
    let end = range(x).1;
    if at >= end {
        return None;
    }
    if at.wrapping_add(*len as u64) > end {
        *len = (end - at) as usize;
    }
    Some(x)
}

/// The entries of a relocation, sparse or subsection table of `size` bytes, at most `per` in a set; -1: a bad root, -2: a bad set, its index in `*set`
///
/// # Safety
/// `tb` has `size` bytes; `set` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_count(tb: *const u8, size: usize, per: u32, set: *mut u32) -> i64 {
    match maps_raw::count(unsafe { slice::from_raw_parts(tb, size) }, per as usize) {
        Ok(n) => n as i64,
        Err(Bad::Set(i)) => {
            unsafe { *set = i as u32 };
            -2
        }
        Err(_) => -1,
    }
}

/// # Safety
/// `tb` has `size` bytes, `r` the `n` initialized entries nx_map_count found.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_relocs(tb: *const u8, size: usize, r: *mut Reloc, n: u32) {
    unsafe {
        maps_raw::relocs(
            slice::from_raw_parts(tb, size),
            slice::from_raw_parts_mut(r, n as usize),
        )
    }
}

/// # Safety
/// As nx_map_relocs, with one entry more than nx_map_count found.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_subsecs(
    tb: *const u8,
    size: usize,
    s: *mut Subsec,
    n: u32,
    data_end: u64,
    ctr_val: u32,
    sec_size: u64,
) {
    let (tb, s) = unsafe {
        (
            slice::from_raw_parts(tb, size),
            slice::from_raw_parts_mut(s, n as usize),
        )
    };
    maps_raw::subsecs(tb, s, data_end, ctr_val, sec_size)
}

/// How many entries were read; -1: a bad set, -2: a bad entry, its index in `*bad`
///
/// # Safety
/// `tb` has `size` bytes (the root and the sets of `n` entries), `e` `n` initialized entries; `bad` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_comps(
    tb: *const u8,
    size: usize,
    e: *mut CompEntry,
    n: u32,
    table_off: u64,
    bad: *mut u32,
) -> i64 {
    let (tb, e) = unsafe {
        (
            slice::from_raw_parts(tb, size),
            slice::from_raw_parts_mut(e, n as usize),
        )
    };
    let (i, rc) = match maps_raw::comps(tb, e, table_off) {
        Ok(n) => return n as i64,
        Err(Bad::Entry(i)) => (i, -2),
        Err(Bad::Set(i)) => (i, -1),
        Err(Bad::Root) => (0, -1),
    };
    unsafe { *bad = i as u32 };
    rc
}

/// The relocation or sparse entry of a read of `*len` bytes at `off`, and in `*len` the bytes it covers; null: none
///
/// # Safety
/// `r` has `n` sorted entries; `len` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_reloc_at(
    r: *const Reloc,
    n: u32,
    off: u64,
    len: *mut usize,
) -> *const Reloc {
    let x = unsafe { piece(map(r, n), off, &mut *len, |x| (x.virt, x.end)) };
    x.map_or(core::ptr::null(), |x| x)
}

/// How many of `len` bytes of a patch's data at `off` have one counter, whose upper half goes into the template `ctr`; 0: no subsection there
///
/// # Safety
/// `s` has `n` sorted entries; `ctr` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_subsec_at(
    s: *const Subsec,
    n: u32,
    off: u64,
    mut len: usize,
    ctr: *mut [u8; 16],
) -> usize {
    let Some(x) = piece(unsafe { map(s, n) }, off, &mut len, |x| (x.off, x.end)) else {
        return 0;
    };
    unsafe { ctr.cast::<[u8; 4]>().add(1).write(x.ctr_val.to_be_bytes()) };
    len
}

/// As nx_map_reloc_at, of a compressed section
///
/// # Safety
/// `e` has `n` sorted entries; `len` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_comp_at(
    e: *const CompEntry,
    n: u32,
    off: u64,
    len: *mut usize,
) -> *const CompEntry {
    let x = unsafe { piece(map(e, n), off, &mut *len, |x| (x.virt, x.end)) };
    x.map_or(core::ptr::null(), |x| x)
}

/// Whether `size` bytes at `off` of a patched section are one unbroken run of the base's bytes, from `*base_off`
///
/// # Safety
/// `r` has `n` sorted entries; `base_off` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_map_to_base(
    r: *const Reloc,
    n: u32,
    off: u64,
    size: u64,
    base_off: *mut u64,
) -> bool {
    let Some(from) = base_run(unsafe { map(r, n) }, off, size) else {
        return false;
    };
    unsafe { *base_off = from };
    true
}

fn base_run(r: &[Reloc], off: u64, size: u64) -> Option<u64> {
    let at = |v: u64| find_by_start(r, v, |x| x.virt).filter(|x| x.patch == 0);
    let phys = |x: &Reloc, v: u64| x.phys.wrapping_add(v.wrapping_sub(x.virt));
    let from = phys(at(off)?, off);
    let (mut cur, end) = (off, off.wrapping_add(size));
    while cur < end {
        let x = at(cur).filter(|x| cur < x.end)?;
        if phys(x, cur) != from.wrapping_add(cur.wrapping_sub(off)) {
            return None;
        }
        cur = x.end;
    }
    Some(from)
}
