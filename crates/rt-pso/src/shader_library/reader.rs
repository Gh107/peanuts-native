// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Replay ABI (vka_shlib.h). All table pointers borrow the checked image.
//! Only open owns a mapping. The caller closes it after the last lookup.
use super::{error, pn_shlib_check, pn_shlib_decode, pn_shlib_match, u32_at, u64_at};
use std::ffi::{CStr, c_char, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::ptr::{self, null};

#[repr(C)]
#[derive(Default)]
pub struct View {
    base: *const u8,
    size: usize,
    header: *const u8,
    entries: *const u8,
    bindings: *const u8,
    modules: *const u8,
    blob: *const u8,
    mapped: i32,
    by_abi: i32,
    differs: u32,
}

pub type Compat = unsafe extern "C" fn(*const c_char) -> i32;
pub type Decode = unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> usize;
pub type Override = unsafe extern "C" fn(*mut u32, *mut usize) -> *mut u32;

// The replay supplies writable output storage (possibly uninitialized), optional
// C strings and an optional error buffer. ABI policy stays in vka_abi_compat.h.
/// # Safety
/// Non-null `out` must be writable; `base` must cover `size` bytes; optional string
/// pointers must be NUL-terminated; non-null `err` must cover `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_check_abi(
    out: *mut View,
    base: *const u8,
    size: usize,
    chain: *const c_char,
    vk: *const c_char,
    game: *const c_char,
    abi: *const c_char,
    err: *mut c_char,
    cap: usize,
    host: *const c_char,
    compat: Option<Compat>,
) -> i32 {
    if out.is_null() {
        return 0;
    }
    unsafe { out.write(View::default()) };
    if size > isize::MAX as usize || !unsafe { pn_shlib_check(base, size, err, cap) } {
        return 0;
    }
    if host.is_null() {
        unsafe { error(err, cap, "missing host ABI") };
        return 0;
    }
    // SAFETY: check validated the header and each table extent before pointer arithmetic.
    unsafe {
        let h = std::slice::from_raw_parts(base, 128);
        let flags = if !abi.is_null() && CStr::from_ptr(abi) == CStr::from_ptr(host) {
            compat.map_or(-1, |f| f(base.add(116).cast()))
        } else {
            -1
        };
        let mode = pn_shlib_match(base, chain, vk, game, abi, flags, err, cap);
        if mode < 0 {
            return 0;
        }
        out.write(View {
            base,
            size,
            header: base,
            entries: base.add(u32_at(h, 76) as usize),
            bindings: base.add(u32_at(h, 84) as usize),
            modules: base.add(u32_at(h, 92) as usize),
            blob: base.add(u64_at(h, 96) as usize),
            mapped: 0,
            by_abi: mode,
            differs: if mode == 2 { flags as u32 } else { 0 },
        });
    }
    1
}

/// # Safety
/// Non-null `out` must be writable; `path` and optional string pointers must be
/// NUL-terminated; non-null `err` must cover `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_open_abi(
    out: *mut View,
    path: *const c_char,
    chain: *const c_char,
    vk: *const c_char,
    game: *const c_char,
    abi: *const c_char,
    err: *mut c_char,
    cap: usize,
    host: *const c_char,
    compat: Option<Compat>,
) -> i32 {
    if out.is_null() {
        return 0;
    }
    unsafe { out.write(View::default()) };
    if path.is_null() {
        return 0;
    }
    let path = std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes());
    let Ok(file) = File::open(path) else {
        unsafe { error(err, cap, &format!("cannot open {}", path.to_string_lossy())) };
        return 0;
    };
    let size = file.metadata().map_or(0, |m| m.len());
    if !(128..=isize::MAX as u64).contains(&size) {
        unsafe { error(err, cap, &format!("{}: no header", path.to_string_lossy())) };
        return 0;
    }
    let size = size as usize;
    // SAFETY: the file remains open through mmap. Its contents must stay immutable
    // until close. A rejected mapping never escapes to the caller.
    unsafe {
        let p = libc::mmap(
            ptr::null_mut(),
            size,
            libc::PROT_READ,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        );
        if p == libc::MAP_FAILED {
            error(
                err,
                cap,
                &format!("{}: mmap failed", path.to_string_lossy()),
            );
            return 0;
        }
        if vka_shlib_check_abi(
            out,
            p.cast(),
            size,
            chain,
            vk,
            game,
            abi,
            err,
            cap,
            host,
            compat,
        ) == 0
        {
            libc::munmap(p, size);
            return 0;
        }
        (*out).mapped = 1;
    }
    1
}

/// # Safety
/// `path` and optional string pointers must be NUL-terminated; non-null `err`
/// must cover `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_candidate_abi(
    path: *const c_char,
    chain: *const c_char,
    vk: *const c_char,
    game: *const c_char,
    err: *mut c_char,
    cap: usize,
    host: *const c_char,
    compat: Option<Compat>,
) -> i32 {
    let mut view = View::default();
    // Check the game first. Only a matching game's pre-ABI file is a last resort.
    unsafe {
        if vka_shlib_open_abi(
            &mut view,
            path,
            null(),
            null(),
            game,
            null(),
            err,
            cap,
            host,
            compat,
        ) == 0
        {
            return -1;
        }
        let abi = view.base.add(116);
        let mode = pn_shlib_match(
            view.base,
            chain,
            vk,
            null(),
            host,
            compat.map_or(-1, |f| f(abi.cast())),
            err,
            cap,
        );
        let legacy = mode < 0 && abi.cast::<[u8; 12]>().read() == [0; 12];
        vka_shlib_close(&mut view);
        if legacy { 3 } else { mode }
    }
}

/// # Safety
/// Non-null `view` must point to a valid initialized `View`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_advise_drop(view: *const View) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some(v) = unsafe { view.as_ref() }.filter(|v| {
        v.mapped != 0 && !v.base.is_null() && v.size != 0 && (v.base as usize & 4095) == 0
    }) {
        // SAFETY: only mmap-backed views set mapped. The mapping remains valid.
        unsafe { libc::madvise(v.base.cast_mut().cast(), v.size, libc::MADV_DONTNEED) };
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = view;
}

/// # Safety
/// Non-null `view` must point to a valid initialized `View` not aliased elsewhere.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_close(view: *mut View) {
    let Some(v) = (unsafe { view.as_mut() }) else {
        return;
    };
    if v.mapped != 0 && !v.base.is_null() {
        // SAFETY: open transferred this exact mapping to the caller.
        unsafe { libc::munmap(v.base.cast_mut().cast(), v.size) };
    }
    *v = View::default();
}

/// # Safety
/// `view` and `module` must belong to the same validated image; non-null `nbytes`
/// must be writable; non-null `err` must cover `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_decode(
    view: *const View,
    module: *const u8,
    nbytes: *mut usize,
    err: *mut c_char,
    cap: usize,
    decode: Option<Decode>,
    patch: Option<Override>,
) -> *mut u32 {
    if view.is_null() || module.is_null() || unsafe { (*view).blob }.is_null() {
        return ptr::null_mut();
    }
    let Some(decode) = decode else {
        unsafe { error(err, cap, "missing decoder") };
        return ptr::null_mut();
    };
    // SAFETY: module belongs to this checked view. Both the optional HAL override
    // and the caller take ownership of malloc storage, never a Rust allocation.
    unsafe {
        let mut len = u32_at(std::slice::from_raw_parts(module, 16), 4) as usize;
        let mut words = libc::malloc(len).cast::<u32>();
        if words.is_null() {
            error(err, cap, &format!("{len} bytes for a module"));
            return words;
        }
        if !pn_shlib_decode(module, (*view).blob, words, decode, err, cap) {
            libc::free(words.cast());
            return ptr::null_mut();
        }
        if let Some(patch) = patch {
            words = patch(words, &mut len);
        }
        if !nbytes.is_null() {
            nbytes.write(len);
        }
        words
    }
}

/// # Safety
/// Non-null `field` must cover 16 readable bytes and non-null `out` 17 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_str(field: *const c_char, out: *mut c_char) {
    if field.is_null() || out.is_null() {
        return;
    }
    // SAFETY: the replay passes a fixed header field and a 17-byte destination.
    unsafe {
        ptr::copy_nonoverlapping(field, out, 16);
        out.add(16).write(0);
    }
}

// The C replay may query an empty view before it finds a library.
/// # Safety
/// Non-null `view` must point to a valid initialized `View`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_find(view: *const View, key: u64) -> *const u8 {
    let Some(view) = (unsafe { view.as_ref() }) else {
        return null();
    };
    if view.header.is_null() || view.entries.is_null() {
        return null();
    }
    // SAFETY: header and entry table were checked together at open.
    unsafe {
        let count = u32_at(std::slice::from_raw_parts(view.header, 128), 72);
        super::pn_shlib_find(view.entries, count, key)
    }
}

/// # Safety
/// Non-null `view` and `entry` must belong to the same validated image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_module(
    view: *const View,
    entry: *const u8,
    variant: i32,
) -> *const u8 {
    let Some(view) = (unsafe { view.as_ref() }) else {
        return null();
    };
    if entry.is_null() || view.modules.is_null() {
        return null();
    }
    // SAFETY: entry belongs to the view, including its validated module range.
    unsafe {
        let e = std::slice::from_raw_parts(entry, 64);
        let first = view.modules.add(u32_at(e, 20) as usize * 16);
        super::pn_shlib_module(first, e[17], variant)
    }
}

/// # Safety
/// Non-null `view` and `entry` must belong to the same validated image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_entry_hash(view: *const View, entry: *const u8) -> u64 {
    let Some(view) = (unsafe { view.as_ref() }) else {
        return 0;
    };
    if entry.is_null()
        || view.header.is_null()
        || view.bindings.is_null()
        || view.modules.is_null()
        || view.blob.is_null()
    {
        return 0;
    }
    // SAFETY: entry and all three tables belong to the same checked image.
    unsafe { super::pn_shlib_hash(entry, view.bindings, view.modules, view.blob) }
}

#[test]
fn mapped_candidates() {
    use std::ffi::CString;
    extern "C" fn incompatible(_: *const c_char) -> i32 {
        -1
    }
    let path = std::env::temp_dir().join(format!("shlib-{}", std::process::id()));
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    let mut data = [0u8; 128];
    data[..4].copy_from_slice(b"MSVK");
    data[4] = 1;
    data[40] = b'A';
    let mut file = File::create_new(&path).unwrap();
    std::io::Write::write_all(&mut file, &data).unwrap();
    let mut v = View::default();
    let host = c"123456789abc".as_ptr();
    // SAFETY: fixed test strings, writable view, no error buffer.
    unsafe {
        assert_eq!(
            vka_shlib_open_abi(
                &mut v,
                name.as_ptr(),
                null(),
                null(),
                null(),
                null(),
                ptr::null_mut(),
                0,
                host,
                Some(incompatible),
            ),
            1
        );
        assert_eq!(v.mapped, 1);
        vka_shlib_advise_drop(&v);
        assert!(vka_shlib_find(&v, 0).is_null());
        vka_shlib_close(&mut v);
        assert!(v.base.is_null());
        for (game, expected) in [(c"A", 3), (c"B", -1)] {
            assert_eq!(
                vka_shlib_candidate_abi(
                    name.as_ptr(),
                    c"other".as_ptr(),
                    null(),
                    game.as_ptr(),
                    ptr::null_mut(),
                    0,
                    host,
                    Some(incompatible),
                ),
                expected
            );
        }
    }
    std::fs::remove_file(path).unwrap();
}
