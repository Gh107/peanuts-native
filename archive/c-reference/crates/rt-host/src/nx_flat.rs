// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The host and importer index RomFS tables directly.
use core::{
    ffi::{CStr, c_char, c_void},
    mem::offset_of,
    slice,
};

#[path = "../../../../../crates/archives/src/nx/flat_raw.rs"]
mod flat_raw;
use flat_raw::RomfsEnt;
const _: () = assert!(size_of::<RomfsEnt>() == 24 && offset_of!(RomfsEnt, is_dir) == 22);

/// The entry of a path, -1 when there is none
///
/// # Safety
/// A Prepare index nx_table_index made; `path` is a C string.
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

// img_ent (engine/host/romfs_image.h). Files carry IMG_ENT_NSP, asserted
// alongside the layout in peanuts_nsp.c. No second offset or parent array.
#[repr(C, packed)]
#[derive(Default, Copy, Clone)]
pub struct ImageEntry {
    a: u64,
    b: u64,
    name: u32,
    len: u16,
    kind: u8,
    flags: u8,
}
const _: () = assert!(size_of::<ImageEntry>() == 24 && offset_of!(ImageEntry, flags) == 23);

impl table_raw::Entry for ImageEntry {
    fn set_name(&mut self, at: u32, len: u16, dir: bool) {
        self.name = at;
        self.len = len;
        self.kind = (!dir) as u8;
    }
    fn set_file(&mut self, size: u64, off: u64, _: &mut [u64], _: usize) -> Option<()> {
        self.a = off;
        self.b = size;
        self.flags = 8;
        Some(())
    }
    fn set_children(&mut self, first: u64, count: u64) {
        self.a = first;
        self.b = count;
    }
}

#[path = "../../../../../crates/archives/src/nx/table_raw.rs"]
mod table_raw;
use table_raw::{Layout, Tables};

#[repr(C)]
pub struct Index {
    entries: *mut c_void,
    offsets: *mut u64,
    names: *mut u8,
    count: u64,
    bytes: u64,
}

// The C owner already frees the host image with free(). Use the same
// allocator for the combined entries, optional file offsets and names.
unsafe extern "C" {
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

/// # Safety
/// Header points at 80 initialized bytes. The output is writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_table_layout(
    header: *const u8,
    start: u64,
    end: u64,
    out: *mut Layout,
) -> *const c_char {
    match Layout::parse(unsafe { slice::from_raw_parts(header, 80) }, start, end) {
        Ok(l) => {
            unsafe { out.write(l) };
            core::ptr::null()
        }
        Err(e) => e.as_ptr(),
    }
}

fn index(t: &Tables<'_>, host: bool) -> Result<Index, &'static CStr> {
    let plan = t.plan()?;
    let n = plan.entries;
    let bytes = plan.names;
    // Plan is bounded by two 512 MiB tables on a 64-bit host. Both layouts
    // are 24 bytes, with offsets aligned to 8 bytes after the entry array.
    let len = n * (size_of::<RomfsEnt>() + if host { 0 } else { 8 }) + bytes;
    let work = n + plan.width;
    let oom = c"out of memory for the RomFS index";
    // SAFETY: both allocations are zeroed, aligned and non-overlapping. The
    // scratch buffer and all typed slices are private until fill succeeds.
    unsafe {
        let mem = calloc(1, len);
        if mem.is_null() {
            return Err(oom);
        }
        let temp = calloc(work, 4);
        if temp.is_null() {
            free(mem);
            return Err(oom);
        }
        let scratch = slice::from_raw_parts_mut(temp.cast::<u32>(), work);
        let pool = mem.cast::<u8>().add(len - bytes);
        let names = slice::from_raw_parts_mut(pool, bytes);
        let mut offsets = core::ptr::null_mut();
        let result = if host {
            t.fill(
                slice::from_raw_parts_mut(mem.cast::<ImageEntry>(), n),
                &mut [],
                names,
                scratch,
            )
        } else {
            let entries = mem.cast::<RomfsEnt>();
            offsets = entries.add(n).cast::<u64>();
            t.fill(
                slice::from_raw_parts_mut(entries, n),
                slice::from_raw_parts_mut(offsets, n),
                names,
                scratch,
            )
        };
        free(temp);
        if let Err(e) = result {
            free(mem);
            return Err(e);
        }
        Ok(Index {
            entries: mem,
            offsets,
            names: pool,
            count: n as u64,
            bytes: bytes as u64,
        })
    }
}

/// # Safety
/// Layout came from nx_table_layout. Both buffers live for the call, with
/// lengths given by the layout, and out is writable. On success the caller
/// owns just one allocation at out.entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_table_index(
    layout: &Layout,
    dm: *const u8,
    fm: *const u8,
    host: bool,
    out: *mut Index,
) -> *const c_char {
    let t = Tables {
        layout,
        dm: unsafe { slice::from_raw_parts(dm, layout.dms as usize) },
        fm: unsafe { slice::from_raw_parts(fm, layout.fms as usize) },
    };
    match index(&t, host) {
        Ok(i) => {
            unsafe { out.write(i) };
            core::ptr::null()
        }
        Err(e) => e.as_ptr(),
    }
}

/// # Safety
/// The output must be writable. No pointer into the caller's buffer is kept.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_dump_range(
    start: u64,
    size: u64,
    off: u64,
    len: usize,
    at: *mut u64,
) -> i64 {
    let Some((pos, n)) = table_raw::range(start, size, off, len) else {
        return -1;
    };
    unsafe { at.write(pos) };
    i64::try_from(n).unwrap_or(-1)
}
