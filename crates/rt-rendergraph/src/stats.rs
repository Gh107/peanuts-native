// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Log-line formatting and delta tracking for render-pass and BCn copy statistics
//! (`vka_draw.c` `vka_rp_end_stats`, `vka_exec.c` `refusal_count` / `vka_swbcn_line`).

use core::ffi::c_char;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

const END_CAUSE_NAMES: [Option<&str>; 32] = [
    Some("unknown"),
    Some("targets"),
    Some("barrier"),
    Some("work"),
    Some("clear"),
    Some("ub"),
    Some("split_between"),
    Some("split_in_pass"),
    Some("submission"),
    None,
    None,
    None,
    None,
    None,
    None,
    None,
    Some("bar_hazard"),
    Some("ub_hazard"),
    Some("depth"),
    Some("image_prep"),
    Some("color_store"),
    Some("area"),
    Some("res_scale"),
    Some("bc_alias"),
    Some("mesh"),
    Some("tf"),
    Some("query"),
    Some("gpu_profile"),
    Some("debug"),
    Some("dispatch"),
    Some("title_quirk"),
    Some("gate"),
];

const FB_NAMES: [&str; 2] = ["classic_miss", "area_crop"];
const ATT_KIND_NAMES: [&str; 3] = ["color", "depth", "stencil"];

struct EndStatsPrev {
    end_n: [u64; 32],
    end_fb: [u64; 2],
    att: [u64; 15],
    att_b: [u64; 6],
}

impl EndStatsPrev {
    const fn new() -> Self {
        Self {
            end_n: [0; 32],
            end_fb: [0; 2],
            att: [0; 15],
            att_b: [0; 6],
        }
    }
}

static END_PREV: Mutex<EndStatsPrev> = Mutex::new(EndStatsPrev::new());

struct RefusalTable {
    map: HashMap<u32, u64>,
    overflow: u64,
}

impl RefusalTable {
    fn bump(&mut self, key: u32) -> u64 {
        if let Some(v) = self.map.get_mut(&key) {
            *v += 1;
            return *v;
        }
        if self.map.len() < 32 {
            self.map.insert(key, 1);
            return 1;
        }
        self.overflow += 1;
        self.overflow
    }
}

static REFUSALS: Mutex<Option<RefusalTable>> = Mutex::new(None);
static SWBCN_PREV: Mutex<[u64; 6]> = Mutex::new([0; 6]);
static UNP_PREV: Mutex<[u64; 6]> = Mutex::new([0; 6]);
static DFEED_PREV: Mutex<u64> = Mutex::new(0);
static BAR_PREV: Mutex<[u64; 3]> = Mutex::new([0; 3]);

unsafe fn write_cstr(text: &str, out: *mut c_char, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let mut n = text.len().min(cap - 1);
    while n > 0 && !text.is_char_boundary(n) {
        n -= 1;
    }
    // SAFETY: `out` is non-null with room for `cap > n` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), out.cast::<u8>(), n);
        *out.add(n) = 0;
    }
}

fn delta(cur: u64, prev: &mut u64) -> u64 {
    let d = cur.wrapping_sub(*prev);
    *prev = cur;
    d
}

/// Formats render-pass end statistics since the previous call into `out` (NUL-terminated)
/// and writes the total number of pass ends in the window to `*ends_out` when non-null.
///
/// # Safety
/// `end_n` holds 32 values, `end_fb` holds 2, `att` holds 15 (`[3][5]`), `att_b` holds 6 (`[3][2]`),
/// `out` is null or holds `cap` bytes, and `ends_out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_end_stats(
    end_n: *const u64,
    end_fb: *const u64,
    att: *const u64,
    att_b: *const u64,
    out: *mut c_char,
    cap: usize,
    ends_out: *mut u64,
) {
    if !ends_out.is_null() {
        // SAFETY: caller passes null or valid writable storage.
        unsafe { *ends_out = 0 };
    }
    if end_n.is_null() || end_fb.is_null() || att.is_null() || att_b.is_null() {
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr("none", out, cap) };
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees array lengths documented above.
        let (en, ef, at, ab) = unsafe {
            (
                core::slice::from_raw_parts(end_n, 32),
                core::slice::from_raw_parts(end_fb, 2),
                core::slice::from_raw_parts(att, 15),
                core::slice::from_raw_parts(att_b, 6),
            )
        };
        let Ok(mut prev) = END_PREV.lock() else {
            return;
        };
        let mut s = String::new();
        let mut sum = 0u64;
        for (i, &cur) in en.iter().enumerate() {
            let d = delta(cur, &mut prev.end_n[i]);
            sum = sum.wrapping_add(d);
            if d != 0 {
                if !s.is_empty() {
                    s.push_str(", ");
                }
                let name = END_CAUSE_NAMES[i].unwrap_or("?");
                let _ = write!(s, "{name} {d}");
            }
        }
        let mut nfb = 0u32;
        for (i, &cur) in ef.iter().enumerate() {
            let d = delta(cur, &mut prev.end_fb[i]);
            if d != 0 {
                s.push_str(if nfb == 0 { "; flags " } else { ", " });
                nfb += 1;
                let _ = write!(s, "{} {d}", FB_NAMES[i]);
            }
        }
        if s.is_empty() {
            s.push_str("none");
        }
        let mut na = 0u32;
        for c in 0..3 {
            let mut d = [0u64; 5];
            let mut db = [0u64; 2];
            for j in 0..5 {
                let idx = c * 5 + j;
                d[j] = delta(at[idx], &mut prev.att[idx]);
            }
            for j in 0..2 {
                let idx = c * 2 + j;
                db[j] = delta(ab[idx], &mut prev.att_b[idx]);
            }
            if d[3].wrapping_add(d[4]) != 0 {
                s.push_str(if na == 0 { "; attachments " } else { ", " });
                na += 1;
                let _ = write!(
                    s,
                    "{} load={}/{:.1}MB clear={} dont_care={} store={}/{:.1}MB store_dont_care={}",
                    ATT_KIND_NAMES[c],
                    d[0],
                    db[0] as f64 / 1e6,
                    d[1],
                    d[2],
                    d[3],
                    db[1] as f64 / 1e6,
                    d[4]
                );
            }
        }
        // SAFETY: `out` is null or holds `cap` bytes; `ends_out` is null or valid.
        unsafe {
            write_cstr(&s, out, cap);
            if !ends_out.is_null() {
                *ends_out = sum;
            }
        }
    }));
}

/// Counts occurrences of refusal `key` (1 on first sight; keys past 32 share an overflow counter).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_refusal_count(key: u32) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut g) = REFUSALS.lock() else {
            return 1;
        };
        g.get_or_insert_with(|| RefusalTable {
            map: HashMap::new(),
            overflow: 0,
        })
        .bump(key)
    }))
    .unwrap_or(1)
}

/// Formats the software-BCn summary line since the previous call into `out` (NUL-terminated).
/// Returns `true` when at least one counter advanced, `false` when nothing changed.
///
/// # Safety
/// `counts` holds 6 `u64` entries in `VKA_SWBCN_*` order; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_swbcn_line(
    frame: u64,
    counts: *const u64,
    out: *mut c_char,
    cap: usize,
) -> bool {
    if counts.is_null() {
        return false;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees `counts` holds 6 `u64` values.
        let c = unsafe { core::slice::from_raw_parts(counts, 6) };
        let Ok(mut prev) = SWBCN_PREV.lock() else {
            return false;
        };
        let mut d = [0u64; 6];
        let mut any = 0u64;
        for i in 0..6 {
            d[i] = delta(c[i], &mut prev[i]);
            any |= d[i];
        }
        if any == 0 {
            return false;
        }
        let s = format!(
            "software BCn copies up to frame {frame}: {} decoded ({} waited for a GPU-written source, {} not mirrored into storage: source not in placed guest RAM), refused {} texture \u{2192} buffer and {} texture copies; block-linear levels not written back {}",
            d[0], d[1], d[2], d[3], d[4], d[5]
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
        true
    }))
    .unwrap_or(false)
}

/// Formats uses of unplaced guest memory since the previous call into `out` (NUL-terminated).
/// Writes an empty string when no counter changed.
///
/// # Safety
/// `counts` holds 6 `u64` entries in `UNP_*` order (`index`, `indirect`, `vertex`, `storage`,
/// `uniform`, `update`); `last_name` is null or a NUL-terminated UTF-8 C string; `out` is null
/// or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_unplaced(
    counts: *const u64,
    last_name: *const c_char,
    last_addr: u64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    if counts.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees `counts` holds 6 `u64` values.
        let c = unsafe { core::slice::from_raw_parts(counts, 6) };
        let Ok(mut prev) = UNP_PREV.lock() else {
            return;
        };
        let mut d = [0u64; 6];
        let mut dt = 0u64;
        for i in 0..6 {
            d[i] = c[i].wrapping_sub(prev[i]);
            dt = dt.wrapping_add(d[i]);
        }
        if dt == 0 {
            return;
        }
        let name = if last_name.is_null() {
            "?"
        } else {
            // SAFETY: caller passes null or a valid NUL-terminated C string.
            unsafe { core::ffi::CStr::from_ptr(last_name) }
                .to_str()
                .unwrap_or("?")
        };
        let addr_str = if last_addr == 0 {
            "0".to_string()
        } else {
            format!("{last_addr:#x}")
        };
        let s = format!(
            "guest memory that is not placed, since the last line (in all): {} ({}) draws skipped for their index buffer, {} ({}) draws or dispatches skipped for their indirect arguments, {} ({}) vertex streams read zeros, {} ({}) storage buffers not bound, {} ({}) uniform buffers bound as copies, {} ({}) inline buffer updates cut; the last: {name} at {addr_str}",
            d[0], c[0], d[1], c[1], d[2], c[2], d[3], c[3], d[4], c[4], d[5], c[5]
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
        prev.copy_from_slice(c);
    }));
}

/// Formats depth feedback split count per frame since the previous call into `out`.
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_dfeed_stats(
    splits: u64,
    frames: f64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut prev) = DFEED_PREV.lock() else {
            return;
        };
        let d = delta(splits, &mut prev);
        if frames > 0.0 && d != 0 {
            let s = format!(
                "depth feedback splits per frame: {:.1} (a pass ended before a draw sampling the depth / stencil it wrote)",
                d as f64 / frames
            );
            // SAFETY: `out` is null or holds `cap` bytes.
            unsafe { write_cstr(&s, out, cap) };
        }
    }));
}

/// Formats in-pass game barrier counts per frame since the previous call into `out`.
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_bar_stats(
    bar_in: u64,
    bar_kept: u64,
    bar_late: u64,
    frames: f64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut prev) = BAR_PREV.lock() else {
            return;
        };
        let di = delta(bar_in, &mut prev[0]);
        let dk = delta(bar_kept, &mut prev[1]);
        let dl = delta(bar_late, &mut prev[2]);
        if frames > 0.0 && di != 0 {
            let s = format!(
                "game barriers inside a draw pass per frame: {:.1}, {:.1} taken inside it (DM_VK_BAR_KEEP), {:.1} of those ended it later at a draw sampling its targets or writing memory",
                di as f64 / frames,
                dk as f64 / frames,
                dl as f64 / frames
            );
            // SAFETY: `out` is null or holds `cap` bytes.
            unsafe { write_cstr(&s, out, cap) };
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_count_tracks_keys_and_overflow() {
        let mut tbl = RefusalTable {
            map: HashMap::new(),
            overflow: 0,
        };
        for k in 0..32u32 {
            assert_eq!(tbl.bump(k), 1);
        }
        assert_eq!(tbl.bump(5), 2);
        assert_eq!(tbl.bump(100), 1);
        assert_eq!(tbl.bump(101), 2);
    }

    #[test]
    fn write_cstr_truncates_at_utf8_boundary() {
        let mut buf = [0i8; 8];
        // "abc\u{2192}d": arrow is 3 bytes (3..6), cap=6 gives room for 5 bytes -> cut at 3
        unsafe { write_cstr("abc\u{2192}d", buf.as_mut_ptr(), 6) };
        let s = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(s, "abc");
    }

    #[test]
    fn unplaced_formats_delta_and_clears_when_unchanged() {
        let mut buf = [b'x' as c_char; 512];
        let name = c"storage buffer";
        let c0 = [1u64, 2, 3, 4, 5, 6];
        let _ = UNP_PREV.lock().map(|mut p| *p = [0; 6]);
        unsafe { pn_rg_format_unplaced(c0.as_ptr(), name.as_ptr(), 0x1000, buf.as_mut_ptr(), buf.len()) };
        let s1 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap();
        assert!(s1.contains("4 (4) storage buffers not bound"));
        assert!(s1.contains("the last: storage buffer at 0x1000"));
        unsafe { pn_rg_format_unplaced(c0.as_ptr(), name.as_ptr(), 0x1000, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(buf[0], 0);
        let c1 = [1u64, 2, 3, 7, 5, 6];
        unsafe { pn_rg_format_unplaced(c1.as_ptr(), name.as_ptr(), 0, buf.as_mut_ptr(), buf.len()) };
        let s2 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap();
        assert!(s2.contains("3 (7) storage buffers not bound"));
        assert!(s2.contains("the last: storage buffer at 0"));
    }

    #[test]
    fn dfeed_and_bar_stats_format_per_frame_and_clear() {
        let mut buf = [b'x' as c_char; 256];
        let _ = DFEED_PREV.lock().map(|mut p| *p = 0);
        unsafe { pn_rg_format_dfeed_stats(10, 2.0, buf.as_mut_ptr(), buf.len()) };
        let sd = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap();
        assert!(sd.contains("depth feedback splits per frame: 5.0"));
        unsafe { pn_rg_format_dfeed_stats(10, 2.0, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(buf[0], 0);

        let _ = BAR_PREV.lock().map(|mut p| *p = [0; 3]);
        unsafe { pn_rg_format_bar_stats(20, 12, 4, 4.0, buf.as_mut_ptr(), buf.len()) };
        let sb = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap();
        assert!(sb.contains("5.0, 3.0 taken inside it"));
        assert!(sb.contains("1.0 of those ended it later"));
        unsafe { pn_rg_format_bar_stats(20, 12, 4, 4.0, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(buf[0], 0);
    }
}
