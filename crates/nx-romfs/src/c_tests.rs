// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The importer as the C functions it had (nximport.h), for the C tests that were written against them and for the
//! comparison with that C (tests/native/import). Not in any build but theirs.

use super::{guard, nximport_romfs_close, nximport_romfs_find};
use super::{nximport_romfs_open, nximport_romfs_read, romfs};
use archives::import::disk::{Step, hooks};
use archives::import::{self, Info, Request, Take};
use std::ffi::{CStr, CString, c_char, c_int, c_longlong, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

static PROGRAM: AtomicU8 = AtomicU8::new(0);
static KEEP_BASE: AtomicBool = AtomicBool::new(false);

type ProgressFn = Option<unsafe extern "C" fn(*mut c_void, *const c_char, c_longlong, c_longlong)>;

#[repr(C)]
pub struct ImportInfo {
    title_id: [u8; 17],
    app_id: [u8; 17],
    kind: c_int,
    version: u32,
    name: [u8; 256],
    publisher: [u8; 256],
    size: u64,
    unpack: u64,
    check: u64,
    programs: u32,
}

#[repr(C)]
pub struct CTake {
    update: c_longlong,
    without: *const *const c_char,
    n_without: c_int,
}

fn put(to: &mut [u8], b: &[u8]) {
    let n = b.len().min(to.len() - 1);
    to[..n].copy_from_slice(&b[..n]);
}

fn info(i: &Info) -> ImportInfo {
    let mut o = ImportInfo {
        title_id: [0; 17],
        app_id: [0; 17],
        kind: i.kind as c_int,
        version: i.version,
        name: [0; 256],
        publisher: [0; 256],
        size: i.size,
        unpack: i.unpack,
        check: 0,
        programs: i.programs,
    };
    put(&mut o.title_id, format!("{:016x}", i.title_id).as_bytes());
    put(&mut o.app_id, format!("{:016x}", i.app_id).as_bytes());
    put(&mut o.name, &i.name);
    put(&mut o.publisher, &i.publisher);
    o
}

/// # Safety
/// A C string, or null: "(null)"
unsafe fn text<'a>(s: *const c_char) -> std::borrow::Cow<'a, str> {
    if s.is_null() {
        return "(null)".into();
    }
    // SAFETY: the caller's
    unsafe { CStr::from_ptr(s) }.to_string_lossy()
}

/// # Safety
/// `n` C strings
unsafe fn paths(p: *const *const c_char, n: c_int) -> Vec<PathBuf> {
    // SAFETY: the caller's
    let at = |i| unsafe { text(*p.add(i as usize)) };
    (0..n).map(|i| at(i).into_owned().into()).collect()
}

fn progress(cb: ProgressFn, user: *mut c_void) -> impl FnMut(&str, u64, u64) {
    move |step, done, total| {
        let (Some(cb), Ok(s)) = (cb, CString::new(step)) else {
            return;
        };
        // SAFETY: the test's function and its own pointer
        unsafe { cb(user, s.as_ptr(), done as c_longlong, total as c_longlong) }
    }
}

macro_rules! rc {
    ($run:expr) => {
        guard(-1, || {
            $run.map_err(|e| e.0)?;
            Ok(0)
        })
    };
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_probe_all(
    path: *const c_char,
    out: *mut *mut ImportInfo,
    count: *mut c_int,
) -> c_int {
    guard(-1, || {
        // SAFETY: the caller's string and places; the array is the C library's, which frees it
        unsafe {
            out.write(std::ptr::null_mut());
            count.write(0);
            let all = import::probe(Path::new(&*text(path)), PROGRAM.load(Ordering::Relaxed));
            let all = all.map_err(|e| e.0)?;
            let a = calloc(all.len().max(1), size_of::<ImportInfo>()).cast::<ImportInfo>();
            for (i, t) in all.iter().enumerate() {
                a.add(i).write(info(t));
            }
            out.write(a);
            count.write(all.len() as c_int);
        }
        Ok(0)
    })
}

unsafe extern "C" {
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_probe(
    path: *const c_char,
    out: *mut ImportInfo,
    max: c_int,
    count: *mut c_int,
) -> c_int {
    let (mut all, mut n) = (std::ptr::null_mut(), 0);
    // SAFETY: the caller's, and what probe_all gave
    unsafe {
        let rc = nximport_probe_all(path, &mut all, &mut n);
        for i in 0..n.min(max) as usize {
            out.add(i).write(all.add(i).read());
        }
        if !count.is_null() {
            count.write(n);
        }
        free(all.cast());
        rc
    }
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_icon(
    file: *const c_char,
    id: *const c_char,
    png: *const c_char,
) -> c_int {
    // SAFETY: the caller's strings
    let (file, png) = unsafe { (text(file), text(png)) };
    let id = (!id.is_null()).then(|| unsafe { text(id) });
    let program = PROGRAM.load(Ordering::Relaxed);
    rc!(import::icon(
        Path::new(&*file),
        id.as_deref(),
        program,
        Path::new(&*png)
    ))
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_write_nup_take(
    out: *const c_char,
    inputs: *const *const c_char,
    n: c_int,
    base: *const c_char,
    take: *const CTake,
    cb: ProgressFn,
    user: *mut c_void,
) -> c_int {
    // SAFETY: the caller's
    let (out, inputs, base, take) = unsafe {
        let take = take.as_ref().map(|t| {
            let ids = (0..t.n_without as usize).map(|i| *t.without.add(i));
            let ids: Vec<_> = ids.filter(|p| !p.is_null()).map(|p| text(p)).collect();
            Take::new(t.update, ids.iter().map(|s| &**s))
        });
        (text(out), paths(inputs, n), text(base), take)
    };
    rc!(import::write_nup(
        &Request {
            out: Path::new(&*out),
            inputs: &inputs,
            base_title_id: &base,
            take: take.unwrap_or_default(),
            program: PROGRAM.load(Ordering::Relaxed),
            keep_base: KEEP_BASE.load(Ordering::Relaxed),
        },
        &mut progress(cb, user)
    ))
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_write_nup(
    out: *const c_char,
    inputs: *const *const c_char,
    n: c_int,
    base: *const c_char,
    cb: ProgressFn,
    user: *mut c_void,
) -> c_int {
    // SAFETY: the caller's
    unsafe { nximport_write_nup_take(out, inputs, n, base, null(), cb, user) }
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_extract_exefs(
    out: *const c_char,
    inputs: *const *const c_char,
    n: c_int,
    base: *const c_char,
    cb: ProgressFn,
    user: *mut c_void,
) -> c_int {
    // SAFETY: the caller's
    let (out, inputs, base) = unsafe { (text(out), paths(inputs, n), text(base)) };
    rc!(import::extract_exefs(
        Path::new(&*out),
        &inputs,
        &base,
        &mut progress(cb, user)
    ))
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_firmware_fonts(from: *const c_char, out: *const c_char) -> c_int {
    // SAFETY: the caller's strings
    let (from, out) = unsafe { (text(from), text(out)) };
    rc!(import::firmware_fonts(Path::new(&*from), Path::new(&*out)))
}

type EntryFn = Option<unsafe extern "C" fn(*mut c_void, *const c_char, u64, u64, c_int) -> c_int>;

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_verify_nup(
    nup: *const c_char,
    each: EntryFn,
    user: *mut c_void,
) -> c_int {
    // SAFETY: the caller's string
    let nup = unsafe { text(nup) };
    guard(-1, || {
        import::nup_files(Path::new(&*nup), |path, size, off, codec| {
            let (Some(each), Ok(path)) = (each, CString::new(path)) else {
                return true;
            };
            // SAFETY: the test's function and its own pointer
            unsafe { each(user, path.as_ptr(), size, off, codec.into()) == 0 }
        })
        .map_err(|e| e.to_string())?;
        Ok(0)
    })
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_nup_extract(
    nup: *const c_char,
    path: *const c_char,
    out: *const c_char,
) -> c_int {
    // SAFETY: the caller's strings
    let (nup, path, out) = unsafe { (text(nup), text(path), text(out)) };
    rc!(import::nup_extract(
        Path::new(&*nup),
        &path,
        Path::new(&*out)
    ))
}

/// # Safety
/// As the header says
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_romfs_read_file(
    spec: *const c_char,
    path: *const c_char,
    buf: *mut c_void,
    max: usize,
) -> i64 {
    // SAFETY: the caller's strings and buffer
    unsafe {
        let r = nximport_romfs_open(spec);
        if r.is_null() {
            return -1;
        }
        let i = nximport_romfs_find(r, path);
        let is_file = |i: usize| romfs(r).is_some_and(|r| r.entries[i].is_dir == 0);
        let got = if i >= 0 && is_file(i as usize) {
            nximport_romfs_read(r, i as u64, 0, buf, max)
        } else {
            guard(-1, || {
                Err(format!("{}: {} not found", text(spec), text(path)))
            })
        };
        nximport_romfs_close(r);
        got
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nximport_set_threads(n: c_int) {
    import::set_threads(n.max(0) as usize);
}

#[unsafe(no_mangle)]
pub extern "C" fn nximport_set_program(n: c_int) {
    PROGRAM.store(u8::try_from(n).unwrap_or(0), Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn nximport_set_keep_base(on: c_int) {
    KEEP_BASE.store(on != 0, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn nximport_cancel(on: c_int) {
    import::cancel(on != 0);
}

type HookFn = unsafe extern "C" fn(c_int, *const c_char) -> c_int;
static HOOK: Mutex<Option<HookFn>> = Mutex::new(None);

fn hook(step: Step, path: &Path) -> i32 {
    let f = *HOOK.lock().unwrap_or_else(|p| p.into_inner());
    let path = CString::new(path.to_string_lossy().as_bytes()).unwrap_or_default();
    // SAFETY: the test's function, with a C string
    f.map_or(0, |f| unsafe { f(step as c_int, path.as_ptr()) })
}

/// Asked before each step the importer takes on the disk (archives::import::disk::Step): 0 go on, -1 leave an entry of a listing out, else an errno
#[unsafe(no_mangle)]
pub extern "C" fn nx_test_disk_hook(f: Option<HookFn>) {
    *HOOK.lock().unwrap_or_else(|p| p.into_inner()) = f;
    *hooks::HOOK.write().unwrap_or_else(|p| p.into_inner()) = f.map(|_| hook as hooks::Hook);
}

/// Sizes made smaller: 0 the writer's slot, 1 how much is written between two entries in an import's log. 0 bytes: as they are
#[unsafe(no_mangle)]
pub extern "C" fn nx_test_tune(which: c_int, bytes: u64) {
    if let Some(t) = import::TUNED.get(which as usize) {
        t.store(bytes, Ordering::Relaxed);
    }
}

/// What the last import found of an earlier one: 0 how many files, 1 how many bytes of the next
#[unsafe(no_mangle)]
pub extern "C" fn nx_test_kept(which: c_int) -> u64 {
    let n = import::KEPT.get(which as usize);
    n.map_or(0, |n| n.load(Ordering::Relaxed))
}
