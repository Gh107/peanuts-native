// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Shaders (pre-rasterization or compute keys) whose build took a second (`PN_PSO_GATE_HEAVY_MS`) or more on this
//! driver, kept beside its pipeline cache (`<cache file>.heavy`, a hex key a line, appended as they are found). Turnip
//! compiles some of them again every run, cache hit or not (Ocarina of Time: vertex b1f06157308e3b22 8.6-18 s in each of
//! four runs), and prewarm threads that start them in the same second all pass the age check of `builds.rs`: three
//! at once took 58,619 maps of 65,530. A known one is held from its start.

use std::ffi::{CStr, c_char, c_int};
use std::io::Write as _;
use std::sync::RwLock;

const MAX: usize = 1024;
static KEYS: RwLock<Vec<u64>> = RwLock::new(Vec::new());

/// `<cache file>.heavy`, none without a cache file.
///
/// # Safety
/// `cache` must be null or NUL-terminated.
unsafe fn path(cache: *const c_char) -> Option<String> {
    // SAFETY: NUL-terminated per contract.
    let c = (!cache.is_null()).then(|| unsafe { CStr::from_ptr(cache) }.to_string_lossy())?;
    (!c.is_empty()).then(|| format!("{c}.heavy"))
}

/// Adds `key`; false when it is 0, there already, or the list is full.
fn keep(key: u64) -> bool {
    let Ok(mut k) = KEYS.write() else {
        return false;
    };
    let new = key != 0 && k.len() < MAX && !k.contains(&key);
    if new {
        k.push(key);
    }
    new
}

/// Whether `key`'s build is known to be long.
pub fn pn_heavy_has(key: u64) -> bool {
    KEYS.read().is_ok_and(|k| k.contains(&key))
}

/// Remembers `key`, and in the file beside the pipeline cache `cache` when there is one.
///
/// # Safety
/// `cache` must be null or NUL-terminated.
pub unsafe fn pn_heavy_add(cache: *const c_char, key: u64) {
    if !keep(key) {
        return;
    }
    // SAFETY: per contract.
    if let Some(p) = unsafe { path(cache) }
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(p)
    {
        let _ = writeln!(f, "{key:016x}");
    }
}

/// Reads the file of earlier runs beside `cache`: the shaders known then, -1 without a file.
///
/// # Safety
/// `cache` must be null or NUL-terminated.
pub unsafe fn pn_heavy_load(cache: *const c_char) -> c_int {
    // SAFETY: per contract.
    let Some(text) = (unsafe { path(cache) }).and_then(|p| std::fs::read(p).ok()) else {
        return -1;
    };
    for l in String::from_utf8_lossy(&text).lines() {
        keep(u64::from_str_radix(l.trim(), 16).unwrap_or(0));
    }
    KEYS.read().map_or(0, |k| k.len() as c_int)
}

/// Forgets all of them, and the file beside `cache`.
///
/// # Safety
/// `cache` must be null or NUL-terminated.
pub unsafe fn pn_heavy_forget(cache: *const c_char) {
    if let Ok(mut k) = KEYS.write() {
        k.clear();
    }
    // SAFETY: per contract.
    if let Some(p) = unsafe { path(cache) } {
        _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_shaders_are_kept_in_the_file_once() {
        let d = std::env::temp_dir().join(format!("pn-heavy-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cache = std::ffi::CString::new(d.join("pc.bin").to_str().unwrap()).unwrap();
        let file = d.join("pc.bin.heavy");
        // SAFETY: NUL-terminated.
        unsafe {
            assert_eq!(pn_heavy_load(cache.as_ptr()), -1, "no file yet");
            pn_heavy_add(c"".as_ptr(), 0xa); // no cache file: this run only
            pn_heavy_add(cache.as_ptr(), 0xb1f0_6157_308e_3b22);
            pn_heavy_add(cache.as_ptr(), 0xb1f0_6157_308e_3b22);
            pn_heavy_add(cache.as_ptr(), 0);
        }
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "b1f06157308e3b22\n"
        );
        assert!(pn_heavy_has(0xa) && pn_heavy_has(0xb1f0_6157_308e_3b22) && !pn_heavy_has(0));
        std::fs::write(&file, "00000000000000cc\nnot a key\n\nb1f06157308e3b22\n").unwrap();
        // SAFETY: NUL-terminated.
        assert_eq!(unsafe { pn_heavy_load(cache.as_ptr()) }, 3);
        assert!(pn_heavy_has(0xcc));
        // SAFETY: NUL-terminated.
        unsafe { pn_heavy_forget(cache.as_ptr()) };
        assert!(!pn_heavy_has(0xcc) && !file.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
