// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Each pipeline cache has a .lib stamp. Its first line is the 16-digit hex
//! library ID, also readable by legacy hosts. A missing or truncated table
//! still identifies the library. The remaining lines are:
//!
//! ```text
//! keep 1 dead <stale count> shaders <n>
//! <16-digit hex shader key> <16-digit hex entry hash>   (n rows, sorted by key)
//! ```
//!
//! Vulkan matches the module and pipeline state, so stale pipelines waste
//! space without matching changed shaders. Drivers such as Turnip can upload
//! every cached shader on load. Across updates, DM_VK_PCACHE_KEEP limits the
//! accumulated stale count as a percentage of the surviving entries.
use std::ffi::{CStr, c_char, c_void};
use std::io::{Read, Write};
use std::ptr;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnStampEntry {
    pub key: u64,
    pub hash: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct PnCacheStamp {
    pub lib: u64,
    pub table: i32,
    pub dead: u64,
    pub ent: *mut PnStampEntry,
    pub n: usize,
}

#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PnStampDecision {
    VKA_PCK_SAME,
    VKA_PCK_CARRIED,
    VKA_PCK_UNVERIFIED,
    VKA_PCK_NO_STAMP,
    VKA_PCK_STALE,
    VKA_PCK_OFF,
}
use PnStampDecision::*;

#[unsafe(no_mangle)]
pub extern "C" fn pn_pck_reads(decision: PnStampDecision) -> bool {
    matches!(
        decision,
        VKA_PCK_SAME | VKA_PCK_CARRIED | VKA_PCK_UNVERIFIED
    )
}

impl PnCacheStamp {
    fn set_entries(&mut self, entries: Vec<PnStampEntry>) {
        self.n = entries.len();
        if self.n != 0 {
            self.ent = Box::into_raw(entries.into_boxed_slice()).cast();
        }
    }
}

/// # Safety
/// s must own a stamp returned by this module, with no outstanding borrows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pck_free(s: &mut PnCacheStamp) {
    if !s.ent.is_null() {
        // SAFETY: set_entries transferred this exact boxed slice.
        unsafe { drop(Box::from_raw(ptr::slice_from_raw_parts_mut(s.ent, s.n))) };
    }
    *s = PnCacheStamp::default();
}

fn hex(s: &str) -> Option<u64> {
    (s.len() <= 16 && !s.starts_with('+'))
        .then(|| u64::from_str_radix(s, 16).ok())
        .flatten()
}

fn table(bytes: &[u8]) -> Option<(u64, Vec<PnStampEntry>)> {
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    let (dead, n) = lines
        .next()?
        .strip_prefix("keep 1 dead ")?
        .split_once(" shaders ")?;
    let dead = dead.parse().ok()?;
    let n: usize = n.parse().ok()?;
    // Even a pair of single hex digits needs a separator and a line break.
    if n > 1 << 24 || n > bytes.len() / 4 {
        return None;
    }
    let mut entries = Vec::new();
    for _ in 0..n {
        let mut fields = lines.next()?.split_ascii_whitespace();
        let key = hex(fields.next()?)?;
        let hash = hex(fields.next()?)?;
        if hash == 0 || fields.next().is_some() {
            return None;
        }
        entries.try_reserve(1).ok()?;
        entries.push(PnStampEntry { key, hash });
    }
    entries.sort_unstable_by_key(|e| e.key);
    entries.dedup_by_key(|e| e.key);
    Some((dead, entries))
}

fn parse(bytes: &[u8]) -> PnCacheStamp {
    let mut parts = bytes.splitn(2, |b| *b == b'\n');
    let mut stamp = PnCacheStamp::default();
    let Some(lib) = parts
        .next()
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| hex(s.trim()))
    else {
        return stamp;
    };
    stamp.lib = lib;
    if let Some((dead, entries)) = parts.next().and_then(table) {
        stamp.dead = dead;
        stamp.table = 1;
        stamp.set_entries(entries);
    }
    stamp
}

/// # Safety
/// text must cover len bytes. Release the resulting stamp with pn_pck_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pck_parse(text: *const c_char, len: usize, out: *mut PnCacheStamp) {
    // SAFETY: caller supplies a readable buffer and an uninitialized output slot.
    unsafe { out.write(parse(std::slice::from_raw_parts(text.cast(), len))) };
}

fn read_stamp(path: &std::path::Path) -> Option<PnCacheStamp> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 || len >= 64 << 20 {
        return None;
    }
    let mut data = Vec::new();
    data.try_reserve_exact(len as usize).ok()?;
    data.resize(len as usize, 0);
    file.read_exact(&mut data).ok()?;
    Some(parse(&data))
}

/// # Safety
/// path is a terminated native path. Release the returned stamp with pn_pck_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pck_load(path: *const c_char) -> PnCacheStamp {
    // SAFETY: the caller provides a terminated string.
    let name = unsafe { CStr::from_ptr(path) };
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(name.to_bytes())
    };
    #[cfg(not(unix))]
    let Some(path) = name.to_str().ok() else {
        return PnCacheStamp::default();
    };
    read_stamp(std::path::Path::new(path)).unwrap_or_default()
}

fn carry(
    old: &PnCacheStamp,
    entries: &[PnStampEntry],
    pct: i32,
    mut hash: impl FnMut(u64) -> u64,
    out: &mut PnCacheStamp,
    live: &mut usize,
    changed: &mut usize,
) -> PnStampDecision {
    let cur = out.lib;
    if old.lib == 0 {
        return VKA_PCK_NO_STAMP;
    }
    if old.lib != cur {
        if pct <= 0 {
            return VKA_PCK_OFF;
        }
        if old.table == 0 {
            return VKA_PCK_UNVERIFIED;
        }
    }
    let mut kept = Vec::new();
    if kept.try_reserve_exact(entries.len()).is_err() {
        // The blob is still valid for the same library without its optional table.
        if old.lib == cur {
            out.dead = old.dead;
            return VKA_PCK_SAME;
        }
        return VKA_PCK_STALE;
    }
    if old.lib == cur {
        kept.extend_from_slice(entries);
    } else {
        kept.extend(
            entries
                .iter()
                .copied()
                .filter(|e| e.hash != 0 && hash(e.key) == e.hash),
        );
    }
    *live = kept.len();
    *changed = entries.len() - *live;
    let dead = old.dead.saturating_add(*changed as u64);
    if old.lib != cur
        && (kept.is_empty() || u128::from(dead) * 100 > kept.len() as u128 * pct as u128)
    {
        return VKA_PCK_STALE;
    }
    out.dead = dead;
    out.set_entries(kept);
    if old.lib == cur {
        VKA_PCK_SAME
    } else {
        VKA_PCK_CARRIED
    }
}

unsafe fn entries<'a>(p: *const PnStampEntry, n: usize) -> &'a [PnStampEntry] {
    // SAFETY: a cold cache may have a null pointer for an empty list.
    if n == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(p, n) }
    }
}

/// # Safety
/// old owns n readable entries. hash_of must accept ctx for the duration of this call.
/// All outputs are writable and disjoint. Release out with pn_pck_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pck_decide(
    old: &PnCacheStamp,
    cur: u64,
    pct: i32,
    hash_of: unsafe extern "C" fn(*mut c_void, u64) -> u64,
    ctx: *mut c_void,
    out: *mut PnCacheStamp,
    live: *mut usize,
    changed: *mut usize,
    dead: *mut u64,
) -> PnStampDecision {
    let mut result = PnCacheStamp {
        lib: cur,
        table: 1,
        ..Default::default()
    };
    let (mut same, mut dropped) = (0, 0);
    // SAFETY: entry array, callback context and outputs are guaranteed by the caller.
    unsafe {
        let d = carry(
            old,
            entries(old.ent, old.n),
            pct,
            |key| hash_of(ctx, key),
            &mut result,
            &mut same,
            &mut dropped,
        );
        live.write(same);
        changed.write(dropped);
        dead.write(result.dead);
        out.write(result);
        d
    }
}

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
}

/// # Safety
/// keep and run cover nk and nr entries respectively, or may be null for zero.
/// len is writable. The caller frees the returned text with free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pck_format(
    lib: u64,
    dead: u64,
    keep: *const PnStampEntry,
    nk: usize,
    run: *const PnStampEntry,
    nr: usize,
    len: *mut usize,
) -> *mut c_char {
    // SAFETY: caller supplies a writable length and both entry arrays.
    unsafe { len.write(0) };
    let mut all = Vec::new();
    if all.try_reserve_exact(nk.saturating_add(nr)).is_err() {
        return ptr::null_mut();
    }
    // SAFETY: both arrays are borrowed for this call only.
    let (keep, run) = unsafe { (entries(keep, nk), entries(run, nr)) };
    // A current entry replaces an older one even if its zero hash removes the key.
    // Sort indices in place: the original index breaks ties without a scratch buffer.
    let entry = |i: usize| if i < nr { run[i] } else { keep[i - nr] };
    all.extend(0..nr + nk);
    all.sort_unstable_by_key(|&i| (entry(i).key, i));
    all.dedup_by_key(|i| entry(*i).key);
    all.retain(|&i| entry(i).hash != 0);
    let Some(cap) = all.len().checked_mul(34).and_then(|n| n.checked_add(96)) else {
        return ptr::null_mut();
    };
    // SAFETY: malloc supplies cap bytes, owned by the C caller on return.
    let buf = unsafe { malloc(cap) }.cast::<u8>();
    if buf.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: buf is exclusively owned until return.
    let mut dst = unsafe {
        buf.write_bytes(0, cap);
        std::slice::from_raw_parts_mut(buf, cap)
    };
    writeln!(dst, "{lib:016x}\nkeep 1 dead {dead} shaders {}", all.len()).unwrap();
    for i in all {
        let e = entry(i);
        writeln!(dst, "{:016x} {:016x}", e.key, e.hash).unwrap();
    }
    dst[0] = 0;
    // SAFETY: len points to the caller's output.
    unsafe { len.write(cap - dst.len()) };
    buf.cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_across_updates() {
        let records = [
            PnStampEntry { key: 1, hash: 1 },
            PnStampEntry { key: 2, hash: 2 },
        ];
        let mut old = PnCacheStamp {
            lib: 1,
            table: 1,
            ..Default::default()
        };
        for (stale, expected) in [(0, VKA_PCK_CARRIED), (1, VKA_PCK_STALE)] {
            old.dead = stale;
            let mut out = PnCacheStamp {
                lib: 2,
                ..Default::default()
            };
            let (mut live, mut changed) = (0, 0);
            let decision = carry(
                &old,
                &records,
                100,
                |_| 1,
                &mut out,
                &mut live,
                &mut changed,
            );
            assert_eq!(decision, expected);
            assert_eq!(pn_pck_reads(decision), stale == 0);
            // SAFETY: carry transferred the retained entries to out.
            unsafe { pn_pck_free(&mut out) };
        }
        assert!(pn_pck_reads(VKA_PCK_SAME));
        assert!(pn_pck_reads(VKA_PCK_UNVERIFIED));
        assert!(!pn_pck_reads(VKA_PCK_OFF));
        assert!(!pn_pck_reads(VKA_PCK_NO_STAMP));
    }

    #[test]
    fn truncated_counts_keep_only_library() {
        for text in [
            b"ab\nkeep 1 dead 0 shaders 16777216\na b\n".as_slice(),
            b"ab\nkeep 1 dead 0 shaders 1\n1 0\n",
            b"ab\n\xff",
        ] {
            let stamp = parse(text);
            assert_eq!((stamp.lib, stamp.table, stamp.n), (0xab, 0, 0));
        }
    }

    #[test]
    fn stale_math_does_not_wrap() {
        for dead in [u64::MAX, 1 << 62] {
            let old = PnCacheStamp {
                lib: 1,
                table: 1,
                dead,
                ..Default::default()
            };
            let mut out = PnCacheStamp {
                lib: 2,
                ..Default::default()
            };
            let (mut live, mut changed) = (0, 0);
            let records = [
                PnStampEntry { key: 1, hash: 1 },
                PnStampEntry { key: 2, hash: 2 },
            ];
            let n = if dead == u64::MAX { 2 } else { 1 };
            assert_eq!(
                carry(
                    &old,
                    &records[..n],
                    50,
                    |_| 1,
                    &mut out,
                    &mut live,
                    &mut changed
                ),
                VKA_PCK_STALE
            );
            assert_eq!((live, changed), (1, n - 1));
        }
    }

    #[test]
    fn cold_stamp_round_trip() {
        unsafe extern "C" {
            fn free(p: *mut c_void);
        }
        let mut len = 0;
        let run = [
            PnStampEntry { key: 2, hash: 3 },
            PnStampEntry { key: 1, hash: 4 },
        ];
        // SAFETY: the cold list is empty and the current list has two entries.
        unsafe {
            let text = pn_pck_format(10, 1, ptr::null(), 0, run.as_ptr(), run.len(), &mut len);
            assert!(!text.is_null());
            let bytes = CStr::from_ptr(text).to_bytes();
            assert_eq!(bytes.len(), len);
            assert_eq!(bytes,b"000000000000000a\nkeep 1 dead 1 shaders 2\n0000000000000001 0000000000000004\n0000000000000002 0000000000000003\n");
            let mut stamp = PnCacheStamp::default();
            pn_pck_parse(text, len, &mut stamp);
            free(text.cast());
            assert_eq!(entries(stamp.ent, stamp.n), &[run[1], run[0]]);
            pn_pck_free(&mut stamp);
            assert!(stamp.ent.is_null());
        }
    }

    #[test]
    fn current_hash_overrides_kept_even_when_zero() {
        unsafe extern "C" {
            fn free(p: *mut c_void);
        }
        let keep = [
            PnStampEntry { key: 1, hash: 2 },
            PnStampEntry { key: 2, hash: 3 },
        ];
        let run = [
            PnStampEntry { key: 2, hash: 0 },
            PnStampEntry { key: 1, hash: 4 },
        ];
        let mut len = 0;
        // SAFETY: each input covers two entries and the result is freed once.
        unsafe {
            let text = pn_pck_format(1, 0, keep.as_ptr(), 2, run.as_ptr(), 2, &mut len);
            assert!(!text.is_null());
            assert_eq!(
                CStr::from_ptr(text).to_bytes(),
                b"0000000000000001\nkeep 1 dead 0 shaders 1\n0000000000000001 0000000000000004\n"
            );
            free(text.cast());
        }
    }

    #[test]
    fn file_size_limit_is_exclusive() {
        let path = std::env::temp_dir().join(format!("pn-stamp-{}.lib", std::process::id()));
        let mut file = std::fs::File::create_new(&path).unwrap();
        file.write_all(b"ab\n").unwrap();
        assert_eq!(read_stamp(&path).unwrap().lib, 0xab);
        file.set_len(64 << 20).unwrap();
        assert!(read_stamp(&path).is_none());
        drop(file);
        std::fs::remove_file(path).unwrap();
    }
}
