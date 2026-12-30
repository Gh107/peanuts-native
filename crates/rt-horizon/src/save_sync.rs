// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Port of igawa6's engine/host/save_sync.c.
//! Synchronize committed saves through one atomically replaced file per title.
//! The host supplies its platform operations and resolves DM_SAVE_SYNC at mount.

use std::ffi::{CStr, CString, OsStr, c_char};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::IntoRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

#[path = "save_sync/bundle.rs"]
mod bundle;
#[path = "save_sync/sync.rs"]
pub(crate) mod sync;
use bundle::{pack, read};

pub(crate) type Pair = unsafe extern "C" fn(*const c_char, *const c_char) -> i32;

// Matches save_sync.h. Copy the function pointers, never a caller's stack address.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Platform {
    pub(crate) get: unsafe extern "C" fn(*const c_char, *const c_char, *mut u8, usize) -> isize,
    pub(crate) set: unsafe extern "C" fn(*const c_char, *const c_char, *const u8, usize) -> i32,
    pub(crate) model: unsafe extern "C" fn(*mut u8, usize),
    pub(crate) init: unsafe extern "C" fn(*mut Sha),
    pub(crate) update: unsafe extern "C" fn(*mut Sha, *const u8, usize),
    pub(crate) finish: unsafe extern "C" fn(*mut u8, *mut Sha),
    pub(crate) clone_tree: Pair,
    pub(crate) committed: Pair,
    pub(crate) recover: unsafe extern "C" fn(*const c_char),
    pub(crate) swap: Pair,
    pub(crate) fetch: Option<Pair>,
    pub(crate) store: Option<Pair>,
    pub(crate) stamp: unsafe extern "C" fn(*mut u8),
}

#[repr(C)]
pub(crate) struct Sha([u64; 16]);

#[repr(C)]
struct Meta {
    hash: [u8; 33],
    saved: i64,
    title: [u8; 24],
    device: [u8; 64],
    files: i32,
}
impl Meta {
    fn empty() -> Self {
        Self {
            hash: [0; 33],
            saved: 0,
            title: [0; 24],
            device: [0; 64],
            files: 0,
        }
    }
    fn hash(&self) -> &[u8] {
        nul(&self.hash)
    }
}
fn nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap_or_default()
}
fn title_id(title: &[u8]) -> [u8; 24] {
    let mut id = [0; 24];
    for (d, s) in id[..23].iter_mut().zip(title) {
        *d = s.to_ascii_uppercase();
    }
    id
}
fn suffix(p: &Path, s: &str) -> PathBuf {
    let mut name = p.as_os_str().to_owned();
    name.push(s);
    name.into()
}
fn cpath(p: &Path) -> io::Result<CString> {
    Ok(CString::new(p.as_os_str().as_bytes())?)
}
fn check(r: i32) -> io::Result<()> {
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
pub(crate) fn close(file: File) -> io::Result<()> {
    unsafe extern "C" {
        fn close(fd: i32) -> i32;
    }
    // Ownership passes to close even when it reports a delayed write error.
    check(unsafe { close(file.into_raw_fd()) })
}
fn pair(f: Pair, a: &Path, b: &Path) -> io::Result<i32> {
    Ok(unsafe { f(cpath(a)?.as_ptr(), cpath(b)?.as_ptr()) })
}

const KEEP: i32 = 0;
const PULL: i32 = 1;
const PUSH: i32 = 2;
fn decide(local: &[u8], base: &[u8], remote: &[u8], lt: i64, rt: i64) -> (i32, bool) {
    if local == remote {
        return (KEEP, false);
    }
    if remote.is_empty() {
        return (PUSH, false);
    }
    if local.is_empty() || local == base {
        return (PULL, false);
    }
    if remote == base {
        return (PUSH, false);
    }
    (if rt > lt { PULL } else { PUSH }, true)
}

// C callers pass live NUL-terminated paths and exclusive output pointers.
// No borrowed path or output survives the call.
unsafe fn path<'a>(s: *const c_char) -> &'a Path {
    Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(s) }.to_bytes()))
}
unsafe fn output(result: io::Result<Meta>, m: *mut Meta) -> i32 {
    let status = if result.is_ok() { 0 } else { -1 };
    // The caller may supply uninitialized storage.
    unsafe { m.write(result.unwrap_or_else(|_| Meta::empty())) };
    status
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ss_scan_host(save: *const c_char, m: *mut Meta, ops: *const Platform) -> i32 {
    unsafe { output(pack(&*ops, path(save), &[], None), m) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ss_pack_host(
    save: *const c_char,
    title: *const c_char,
    out: *const c_char,
    m: *mut Meta,
    ops: *const Platform,
) -> i32 {
    unsafe {
        output(
            pack(
                &*ops,
                path(save),
                CStr::from_ptr(title).to_bytes(),
                Some(path(out)),
            ),
            m,
        )
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ss_read_host(
    file: *const c_char,
    into: *const c_char,
    m: *mut Meta,
    ops: *const Platform,
) -> i32 {
    unsafe {
        output(
            read(&*ops, path(file), (!into.is_null()).then(|| path(into))),
            m,
        )
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ss_decide(
    l: *const c_char,
    b: *const c_char,
    r: *const c_char,
    lt: i64,
    rt: i64,
    both: *mut i32,
) -> i32 {
    unsafe {
        let (way, conflict) = decide(
            CStr::from_ptr(l).to_bytes(),
            CStr::from_ptr(b).to_bytes(),
            CStr::from_ptr(r).to_bytes(),
            lt,
            rt,
        );
        *both = conflict.into();
        way
    }
}
