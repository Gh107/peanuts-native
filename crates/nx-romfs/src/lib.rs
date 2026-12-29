// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// The RomFS half of libnximport's C ABI (engine/peanuts/import/nximport.h: nximport_keys, nximport_last_error, nximport_romfs_open/close/count/
// entries/names/find/read) over archives::nx, so engine/peanuts/nsp_romfs.py reads a direct NSP or XCI through it unchanged (DM_NXIMPORT_LIB). The
// keys come from DM_NX_KEYS as nx_direct.c takes them, or from nximport_keys. Every entry point catches a panic and answers as for an error.

use archives::nx::direct::{DirectRomfs, RomfsEnt};
use archives::nx::keys::Keys;
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex};

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

/// The loaded keys and the path they came from
static KEYS: Mutex<Option<(PathBuf, Arc<Keys>)>> = Mutex::new(None);

fn set_error(msg: &str) {
    let c = CString::new(msg.replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = c);
}

fn load_keys(path: &Path) -> Result<Arc<Keys>, String> {
    let k = Arc::new(Keys::load(path).map_err(|e| e.0)?);
    *KEYS.lock().unwrap_or_else(|p| p.into_inner()) = Some((path.to_path_buf(), k.clone()));
    Ok(k)
}

/// DM_NX_KEYS when set (loaded again when it names another file), else the keys nximport_keys loaded
fn keys() -> Result<Arc<Keys>, String> {
    if let Some(p) = std::env::var_os("DM_NX_KEYS").filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        if let Some((have, k)) = KEYS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if *have == p {
                return Ok(k.clone());
            }
        }
        return load_keys(&p);
    }
    KEYS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|(_, k)| k.clone())
        .ok_or_else(|| "DM_NX_KEYS is not set and keys are not loaded".to_string())
}

fn guard<T>(fail: T, f: impl FnOnce() -> Result<T, String>) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(m)) => {
            set_error(&m);
            fail
        }
        Err(_) => {
            set_error("internal error in the RomFS reader");
            fail
        }
    }
}

/// The message of the last call on this thread that failed ("" before any)
#[unsafe(no_mangle)]
pub extern "C" fn nximport_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// Loads prod.keys (and title.keys beside it): 0, or -1 with the reason in nximport_last_error
///
/// # Safety
/// `path` must be a NUL-terminated string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_keys(path: *const c_char) -> c_int {
    guard(-1, || {
        if path.is_null() {
            return Err("no keys path".into());
        }
        // SAFETY: the caller passes a NUL-terminated string
        let p = unsafe { CStr::from_ptr(path) }
            .to_string_lossy()
            .into_owned();
        load_keys(Path::new(&p)).map(|_| 0)
    })
}

/// Opens "nsp:<file>[|<file>...][|aoc/<n>]": a handle, or null with the reason in nximport_last_error
///
/// # Safety
/// `spec` must be a NUL-terminated string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_romfs_open(spec: *const c_char) -> *mut c_void {
    guard(ptr::null_mut(), || {
        if spec.is_null() {
            return Err("not a dump spec (expected nsp:<file>[|<file>...])".into());
        }
        // SAFETY: the caller passes a NUL-terminated string
        let s = unsafe { CStr::from_ptr(spec) }
            .to_string_lossy()
            .into_owned();
        if !s.starts_with("nsp:") || s.len() - 4 >= 2048 {
            return Err("not a dump spec (expected nsp:<file>[|<file>...])".into()); // the spec before the keys, as nx_direct.c
        }
        let k = keys()?;
        let r = DirectRomfs::open(&s, &k).map_err(|e| e.0)?;
        Ok(Box::into_raw(Box::new(r)).cast())
    })
}

fn romfs<'a>(h: *const c_void) -> Option<&'a DirectRomfs> {
    // SAFETY: a non-null handle is one nximport_romfs_open returned and nximport_romfs_close has not freed
    unsafe { h.cast::<DirectRomfs>().as_ref() }
}

/// Frees a handle (null: nothing)
///
/// # Safety
/// `h` must be null or a handle of nximport_romfs_open not closed before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_romfs_close(h: *mut c_void) {
    if !h.is_null() {
        // SAFETY: as documented
        drop(unsafe { Box::from_raw(h.cast::<DirectRomfs>()) });
    }
}

/// The index's entries, the root included
#[unsafe(no_mangle)]
pub extern "C" fn nximport_romfs_count(h: *const c_void) -> u64 {
    romfs(h).map_or(0, |r| r.entries.len() as u64)
}

/// The entries (NxRomfsEnt), valid until the handle is closed
#[unsafe(no_mangle)]
pub extern "C" fn nximport_romfs_entries(h: *const c_void) -> *const RomfsEnt {
    romfs(h).map_or(ptr::null(), |r| r.entries.as_ptr())
}

/// The names' pool (not NUL-terminated; each entry has its offset and length) and its size
///
/// # Safety
/// `pool_size` must be null or point to a u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_romfs_names(
    h: *const c_void,
    pool_size: *mut u64,
) -> *const c_char {
    let r = romfs(h);
    if !pool_size.is_null() {
        // SAFETY: as documented
        unsafe { *pool_size = r.map_or(0, |r| r.names.len() as u64) };
    }
    r.map_or(ptr::null(), |r| r.names.as_ptr().cast())
}

/// The entry of a path (null: the root), -1 when there is none
///
/// # Safety
/// `rel_path` must be a NUL-terminated string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_romfs_find(h: *const c_void, rel_path: *const c_char) -> i64 {
    let Some(r) = romfs(h).filter(|r| !r.entries.is_empty()) else {
        return -1;
    };
    if rel_path.is_null() {
        return 0;
    }
    // SAFETY: the caller passes a NUL-terminated string
    let p = unsafe { CStr::from_ptr(rel_path) };
    r.find(p.to_bytes()).map_or(-1, |k| k as i64)
}

/// Up to len bytes of file entry idx from off into buf: how many (0 at or past the end), or -1 with the reason in nximport_last_error
///
/// # Safety
/// `buf` must be writable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nximport_romfs_read(
    h: *const c_void,
    idx: u64,
    off: u64,
    buf: *mut c_void,
    len: usize,
) -> i64 {
    guard(-1, || {
        let r = romfs(h).ok_or("invalid RomFS file entry")?;
        if len == 0 {
            return Ok(0);
        }
        if buf.is_null() {
            return Err("no buffer".into());
        }
        // SAFETY: as documented
        let b = unsafe { std::slice::from_raw_parts_mut(buf.cast::<u8>(), len) };
        r.read(idx as usize, off, b)
            .map(|n| n as i64)
            .map_err(|e| e.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_reach_last_error() {
        let p = unsafe { nximport_romfs_open(c"zip:x".as_ptr()) };
        assert!(p.is_null());
        let m = unsafe { CStr::from_ptr(nximport_last_error()) };
        assert_eq!(
            m.to_str().unwrap(),
            "not a dump spec (expected nsp:<file>[|<file>...])"
        );
        assert_eq!(unsafe { nximport_keys(c"no/such/prod.keys".as_ptr()) }, -1);
        assert!(
            unsafe { CStr::from_ptr(nximport_last_error()) }
                .to_str()
                .unwrap()
                .starts_with("cannot open no/such/prod.keys")
        );
        assert_eq!(nximport_romfs_count(ptr::null()), 0);
        assert_eq!(unsafe { nximport_romfs_find(ptr::null(), ptr::null()) }, -1);
        assert_eq!(
            unsafe { nximport_romfs_read(ptr::null(), 0, 0, ptr::null_mut(), 4) },
            -1
        );
    }

    #[test]
    fn the_entry_layout_is_libnximports() {
        // NxRomfsEnt: u64 size, u64 first, u32 name_off, u16 name_len, u8 is_dir, u8 pad (nximport.h, nsp_romfs.py _NxRomfsEnt)
        assert_eq!(std::mem::size_of::<RomfsEnt>(), 24);
        assert_eq!(std::mem::align_of::<RomfsEnt>(), 8);
    }
}

pub mod nx;
