// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Process memory-maps budget and `/proc/self/maps` histogram (`vka_mem.c`).
//!
//! Linux caps a process at `vm.max_map_count` mappings (65,530 by default). Dirty-page write
//! protections split placed GPU driver mappings that never merge again in the kernel, so this
//! module coarsens tracker blocks as the count climbs, picks the most-fragmented placed segments
//! for compaction past the budget, and tracks outside-guest mappings in a fixed-size,
//! zero-allocation open-addressed histogram table.

use core::ffi::c_char;

/// Share of `vm.max_map_count` (%) where the tracker switches to base-sized blocks.
pub const PN_MEM_MB_FIRST_PCT: i32 = 40;
/// Percentage step between consecutive 4x block-size increases.
pub const PN_MEM_MB_STEP_PCT: i32 = 10;
/// Maximum number of 4x block-size steps above the base size.
pub const PN_MEM_MB_STEPS: i32 = 3;
/// Default share of `vm.max_map_count` (%) where compaction begins.
pub const PN_MEM_MB_BUDGET_PCT: i32 = 75;
/// Share of `vm.max_map_count` (%) that compaction aims to bring the count down to.
pub const PN_MEM_MB_TARGET_PCT: i32 = 55;
/// Minimum pieces a segment must have before compaction is worthwhile.
pub const PN_MEM_MB_MIN_PIECES: i32 = 16;

/// Buffer length (including trailing NUL) for a normalized mapping name.
pub const PN_MEM_MB_NAME: usize = 64;
/// Fixed slot capacity of [`PnMemMbHist`] (no heap allocation near the map limit).
pub const PN_MEM_MB_HCAP: usize = 1024;
/// Number of mapping size buckets.
pub const PN_MEM_MB_NBUCKET: usize = 6;

const FNV_OFFSET_BASIS: u32 = 2_166_136_261;
const FNV_PRIME: u32 = 16_777_619;

const BUCKET_NAMES: [&core::ffi::CStr; PN_MEM_MB_NBUCKET] =
    [c"<=4K", c"<=64K", c"<=1M", c"<=16M", c"<=256M", c">256M"];

/// One fixed-size group entry in [`PnMemMbHist`].
#[repr(C)]
#[derive(Copy, Clone)]
pub struct PnMemMbHent {
    pub name: [c_char; PN_MEM_MB_NAME],
    pub perms: [c_char; 5],
    pub bucket: u8,
    pub used: u8,
    pub n: i64,
    pub bytes: u64,
}

/// Fixed-size, zero-allocation histogram of `/proc/self/maps` lines outside the guest block.
///
/// Kept entirely inline so diagnostics never allocate when the process is close to
/// `vm.max_map_count`.
#[repr(C)]
pub struct PnMemMbHist {
    pub e: [PnMemMbHent; PN_MEM_MB_HCAP],
    pub lines: i64,
    pub dropped: i64,
    pub bytes: u64,
}

#[inline]
fn hex_digit(b: u8) -> Option<u64> {
    match b {
        b'0'..=b'9' => Some(u64::from(b - b'0')),
        b'a'..=b'f' => Some(u64::from(b - b'a' + 10)),
        b'A'..=b'F' => Some(u64::from(b - b'A' + 10)),
        _ => None,
    }
}

#[inline]
fn parse_hex(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let start = *pos;
    let mut val = 0u64;
    while *pos < bytes.len() {
        let Some(d) = hex_digit(bytes[*pos]) else {
            break;
        };
        val = val.wrapping_shl(4) | d;
        *pos += 1;
    }
    if *pos == start { None } else { Some(val) }
}

#[inline]
fn c_bytes_eq_nul(a: &[c_char; PN_MEM_MB_NAME], b: &[u8; PN_MEM_MB_NAME]) -> bool {
    for i in 0..PN_MEM_MB_NAME {
        let ac = a[i] as u8;
        let bc = b[i];
        if ac != bc {
            return false;
        }
        if ac == 0 {
            return true;
        }
    }
    true
}

/// Normalized mapping name written into `out` (zero-padded, NUL-terminated).
pub fn norm_name(src: &[u8], out: &mut [u8; PN_MEM_MB_NAME]) {
    out.fill(0);
    if src.is_empty() {
        let anon = b"(anonymous)";
        out[..anon.len()].copy_from_slice(anon);
        return;
    }
    let mut o = 0usize;
    let limit = PN_MEM_MB_NAME - 1;
    for &b in src {
        if o >= limit {
            break;
        }
        if b.is_ascii_digit() {
            if o == 0 || out[o - 1] != b'#' {
                out[o] = b'#';
                o += 1;
            }
        } else {
            out[o] = b;
            o += 1;
        }
    }
    out[o] = 0;
}

/// Parses one `/proc/self/maps` line (without trailing newline) into `(lo, hi, perms, name)`.
pub fn parse_fields(ln: &[u8]) -> Option<(u64, u64, [u8; 5], &[u8])> {
    let mut i = 0usize;
    let lo = parse_hex(ln, &mut i)?;
    if i >= ln.len() || ln[i] != b'-' {
        return None;
    }
    i += 1;
    let hi = parse_hex(ln, &mut i)?;
    if i >= ln.len() || ln[i] != b' ' {
        return None;
    }
    i += 1;
    if i + 4 > ln.len() {
        return None;
    }
    let mut perms = [0u8; 5];
    perms[..4].copy_from_slice(&ln[i..i + 4]);
    perms[4] = 0;
    i += 4;
    for _ in 0..3 {
        while i < ln.len() && ln[i] == b' ' {
            i += 1;
        }
        while i < ln.len() && ln[i] != b' ' {
            i += 1;
        }
    }
    while i < ln.len() && ln[i] == b' ' {
        i += 1;
    }
    let mut end = ln.len();
    while end > i && (ln[end - 1] == b' ' || ln[end - 1] == b'\r') {
        end -= 1;
    }
    Some((lo, hi, perms, &ln[i..end]))
}

/// Parses one `/proc/self/maps` line into `(start, is_kgsl)`.
pub fn parse_line(ln: &[u8]) -> Option<(u64, bool)> {
    let mut i = 0usize;
    let start = parse_hex(ln, &mut i)?;
    if i >= ln.len() || ln[i] != b'-' {
        return None;
    }
    let kgsl = ln[i..].windows(4).any(|w| w == b"kgsl");
    Some((start, kgsl))
}

/// Tracker block size at `count` maps of `max` (`base`: first block size, 64 KiB on Android).
///
/// Returns `0` when below [`PN_MEM_MB_FIRST_PCT`] or when inputs are unknown/invalid.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_mb_block(count: i64, max: i64, base: usize) -> usize {
    if max <= 0 || count < 0 || base == 0 {
        return 0;
    }
    let c100 = i128::from(count) * 100;
    let m = i128::from(max);
    if c100 < i128::from(PN_MEM_MB_FIRST_PCT) * m {
        return 0;
    }
    let mut b = base;
    for s in 1..=PN_MEM_MB_STEPS {
        let thresh = i128::from(PN_MEM_MB_FIRST_PCT + s * PN_MEM_MB_STEP_PCT) * m;
        if c100 < thresh {
            break;
        }
        b = b.saturating_mul(4);
    }
    b
}

/// Maps to shed by compaction down to `target_pct` of `max` once at `budget_pct` or over.
///
/// Returns `0` when under the budget or when `max <= 0`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_mb_shed(count: i64, max: i64, budget_pct: i32, target_pct: i32) -> i64 {
    if max <= 0 || i128::from(count) * 100 < i128::from(budget_pct) * i128::from(max) {
        return 0;
    }
    let t = (i128::from(max) * i128::from(target_pct) / 100) as i64;
    if count > t { count - t } else { 0 }
}

/// Picks segments to compact, most pieces first, until `shed` maps are covered or `maxpick` taken.
///
/// Segments below [`PN_MEM_MB_MIN_PIECES`] or marked non-zero in `skip` (may be null) are ignored.
/// Returns the number of segment indexes written to `idx`, and stores the total shed count in
/// `*covered` if non-null.
///
/// # Safety
/// When `n > 0` and `maxpick > 0`, `pieces` must point to `n` readable `i32`s, `skip` must be
/// null or point to `n` readable `i32`s, and `idx` must point to `maxpick` writable `i32`s.
/// `covered` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_pick(
    pieces: *const i32,
    skip: *const i32,
    n: i32,
    shed: i64,
    idx: *mut i32,
    maxpick: i32,
    covered: *mut i64,
) -> i32 {
    if pieces.is_null() || idx.is_null() || n <= 0 || maxpick <= 0 || shed <= 0 {
        if !covered.is_null() {
            unsafe { *covered = 0 };
        }
        return 0;
    }
    let mut k = 0i32;
    let mut got = 0i64;
    while k < maxpick && got < shed {
        let mut best = -1i32;
        let mut best_pieces = 0i32;
        for i in 0..n {
            let p = unsafe { *pieces.add(i as usize) };
            if p < PN_MEM_MB_MIN_PIECES {
                continue;
            }
            if !skip.is_null() && unsafe { *skip.add(i as usize) } != 0 {
                continue;
            }
            let mut taken = false;
            for j in 0..k {
                if unsafe { *idx.add(j as usize) } == i {
                    taken = true;
                    break;
                }
            }
            if !taken && (best < 0 || p > best_pieces) {
                best = i;
                best_pieces = p;
            }
        }
        if best < 0 {
            break;
        }
        unsafe { *idx.add(k as usize) = best };
        k += 1;
        got += i64::from(best_pieces - 1);
    }
    if !covered.is_null() {
        unsafe { *covered = got };
    }
    k
}

/// Parses one `/proc/self/maps` line (without newline) for its start address and `kgsl` marker.
///
/// Returns `1` on a valid line, `0` otherwise.
///
/// # Safety
/// `ln` must be null or readable for `len` bytes. `start` and `kgsl` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_line(
    ln: *const c_char,
    len: usize,
    start: *mut u64,
    kgsl: *mut i32,
) -> i32 {
    if ln.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ln.cast::<u8>(), len) };
    let Some((addr, is_kgsl)) = parse_line(bytes) else {
        return 0;
    };
    if !start.is_null() {
        unsafe { *start = addr };
    }
    if !kgsl.is_null() {
        unsafe { *kgsl = i32::from(is_kgsl) };
    }
    1
}

/// Returns the index of the sorted disjoint segment `[lo[i], hi[i])` holding `a`, or `-1`.
///
/// # Safety
/// When `n > 0`, `lo` and `hi` must each point to `n` readable `u64`s sorted by ascending `lo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_seg(lo: *const u64, hi: *const u64, n: i32, a: u64) -> i32 {
    if lo.is_null() || hi.is_null() || n <= 0 {
        return -1;
    }
    let mut l = 0i32;
    let mut h = n - 1;
    let mut hit = -1i32;
    while l <= h {
        let m = l + (h - l) / 2;
        if unsafe { *lo.add(m as usize) } <= a {
            hit = m;
            l = m + 1;
        } else {
            h = m - 1;
        }
    }
    if hit >= 0 && a < unsafe { *hi.add(hit as usize) } {
        hit
    } else {
        -1
    }
}

/// Maps a byte size to its histogram bucket index (`0..PN_MEM_MB_NBUCKET`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_mb_bucket(n: u64) -> i32 {
    if n <= 4096 {
        0
    } else if n <= 65_536 {
        1
    } else if n <= (1 << 20) {
        2
    } else if n <= (16 << 20) {
        3
    } else if n <= (256 << 20) {
        4
    } else {
        5
    }
}

/// Returns the static display label for a size bucket index (`0..PN_MEM_MB_NBUCKET`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_mb_bucket_name(bucket: i32) -> *const c_char {
    if (0..PN_MEM_MB_NBUCKET as i32).contains(&bucket) {
        BUCKET_NAMES[bucket as usize].as_ptr()
    } else {
        c"?".as_ptr()
    }
}

/// Parses one `/proc/self/maps` line into `lo`, `hi`, NUL-terminated `perms[5]`, and name slice.
///
/// Returns `1` on a valid line, `0` otherwise.
///
/// # Safety
/// `ln` must be null or readable for `len` bytes. Non-null output pointers must be writable
/// (`perms` must have room for 5 bytes).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_fields(
    ln: *const c_char,
    len: usize,
    lo: *mut u64,
    hi: *mut u64,
    perms: *mut c_char,
    name: *mut *const c_char,
    nlen: *mut usize,
) -> i32 {
    if ln.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ln.cast::<u8>(), len) };
    let Some((v_lo, v_hi, p, nm)) = parse_fields(bytes) else {
        return 0;
    };
    if !lo.is_null() {
        unsafe { *lo = v_lo };
    }
    if !hi.is_null() {
        unsafe { *hi = v_hi };
    }
    if !perms.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(p.as_ptr().cast::<c_char>(), perms, 5);
        }
    }
    if !name.is_null() {
        unsafe { *name = nm.as_ptr().cast::<c_char>() };
    }
    if !nlen.is_null() {
        unsafe { *nlen = nm.len() };
    }
    1
}

/// Clears a [`PnMemMbHist`] table in place with zero heap or stack-copy overhead.
///
/// # Safety
/// `h` must be null or point to a valid writable [`PnMemMbHist`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_hist_reset(h: *mut PnMemMbHist) {
    if !h.is_null() {
        unsafe { core::ptr::write_bytes(h, 0, 1) };
    }
}

/// Folds ASCII digit runs in `s[..n]` into a single `'#'`, truncates to `PN_MEM_MB_NAME - 1`,
/// and writes a NUL-terminated string (or `"(anonymous)"` if empty) into `out`.
///
/// # Safety
/// `s` must be null or readable for `n` bytes. `out` must be null or writable for
/// [`PN_MEM_MB_NAME`] bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_norm(s: *const c_char, n: usize, out: *mut c_char) {
    if out.is_null() {
        return;
    }
    let src = if s.is_null() || n == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(s.cast::<u8>(), n) }
    };
    let mut buf = [0u8; PN_MEM_MB_NAME];
    norm_name(src, &mut buf);
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr().cast::<c_char>(), out, PN_MEM_MB_NAME);
    }
}

/// Inserts one `/proc/self/maps` line into the fixed-size histogram (zero allocation).
///
/// # Safety
/// `h` must be null or point to a valid writable [`PnMemMbHist`]. `ln` must be null or readable
/// for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_hist_add(h: *mut PnMemMbHist, ln: *const c_char, len: usize) {
    if h.is_null() || ln.is_null() || len == 0 {
        return;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ln.cast::<u8>(), len) };
    let Some((lo, hi, perms, nm)) = parse_fields(bytes) else {
        return;
    };
    if hi < lo {
        return;
    }
    let mut key = [0u8; PN_MEM_MB_NAME];
    norm_name(nm, &mut key);
    let sz = hi - lo;
    let b = pn_mem_mb_bucket(sz) as u8;

    let mut x = FNV_OFFSET_BASIS;
    for &c in &key {
        if c == 0 {
            break;
        }
        x = (x ^ u32::from(c)).wrapping_mul(FNV_PRIME);
    }
    for &c in &perms[..4] {
        x = (x ^ u32::from(c)).wrapping_mul(FNV_PRIME);
    }
    x = (x ^ u32::from(b)).wrapping_mul(FNV_PRIME);

    let hist = unsafe { &mut *h };
    hist.lines += 1;
    hist.bytes = hist.bytes.wrapping_add(sz);
    for k in 0..PN_MEM_MB_HCAP {
        let slot = (x.wrapping_add(k as u32) as usize) % PN_MEM_MB_HCAP;
        let e = &mut hist.e[slot];
        if e.used == 0 {
            e.used = 1;
            for i in 0..PN_MEM_MB_NAME {
                e.name[i] = key[i] as c_char;
            }
            for i in 0..5 {
                e.perms[i] = perms[i] as c_char;
            }
            e.bucket = b;
            e.n = 1;
            e.bytes = sz;
            return;
        } else if e.bucket == b
            && e.perms[0] as u8 == perms[0]
            && e.perms[1] as u8 == perms[1]
            && e.perms[2] as u8 == perms[2]
            && e.perms[3] as u8 == perms[3]
            && c_bytes_eq_nul(&e.name, &key)
        {
            e.n += 1;
            e.bytes = e.bytes.wrapping_add(sz);
            return;
        }
    }
    hist.dropped += 1;
}

/// Writes the indexes of up to `k` largest histogram groups by mapping count, largest first.
///
/// Zero allocation. Returns how many indexes were written (`0..=k`).
///
/// # Safety
/// `h` must be null or point to a valid [`PnMemMbHist`]. When `k > 0`, `idx` must be null or
/// writable for `k` `i32`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_mb_hist_top(h: *const PnMemMbHist, idx: *mut i32, k: i32) -> i32 {
    if h.is_null() || idx.is_null() || k <= 0 {
        return 0;
    }
    let hist = unsafe { &*h };
    let mut n = 0i32;
    for i in 0..PN_MEM_MB_HCAP {
        if hist.e[i].used == 0 {
            continue;
        }
        let ei_n = hist.e[i].n;
        let mut j;
        if n < k {
            j = n;
            n += 1;
            unsafe { *idx.add(j as usize) = i as i32 };
        } else if ei_n > hist.e[unsafe { *idx.add((k - 1) as usize) } as usize].n {
            j = k - 1;
            unsafe { *idx.add(j as usize) = i as i32 };
        } else {
            continue;
        }
        while j > 0 {
            let prev = unsafe { *idx.add((j - 1) as usize) };
            let cur = unsafe { *idx.add(j as usize) };
            if hist.e[prev as usize].n < hist.e[cur as usize].n {
                unsafe {
                    *idx.add((j - 1) as usize) = cur;
                    *idx.add(j as usize) = prev;
                }
                j -= 1;
            } else {
                break;
            }
        }
    }
    n
}
