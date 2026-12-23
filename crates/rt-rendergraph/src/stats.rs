// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Log-line formatting and delta tracking for render-pass and BCn copy statistics
//! (`vka_draw.c` `vka_rp_end_stats`, `vka_exec.c` `refusal_count` / `vka_swbcn_line`).

use core::ffi::c_char;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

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
static OQ_PREV: Mutex<[u64; 9]> = Mutex::new([0; 9]);
static DRV_MEMO_PREV: Mutex<[u64; 8]> = Mutex::new([0; 8]);
static TBUF_PREV: Mutex<[u64; 6]> = Mutex::new([0; 6]);

pub(crate) unsafe fn write_cstr(text: &str, out: *mut c_char, cap: usize) {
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

/// Counts an attachment of a pass that begins: its load op (`load`: 0 load, 1 clear, 2 don't care) and store op, and its
/// `bytes` when they are loaded or stored. Read by the statistics on another thread.
///
/// # Safety
/// `ops` holds the 5 counts of its kind of attachment, `bytes_by` the 2.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_count_attachment(
    ops: *mut u64,
    bytes_by: *mut u64,
    load: u32,
    store: bool,
    bytes: u64,
) {
    // SAFETY: as documented; every access to the counts is atomic.
    let (ops, bytes_by) = unsafe {
        (
            &*ops.cast::<[AtomicU64; 5]>(),
            &*bytes_by.cast::<[AtomicU64; 2]>(),
        )
    };
    ops[load.min(2) as usize].fetch_add(1, Ordering::Relaxed);
    ops[if store { 3 } else { 4 }].fetch_add(1, Ordering::Relaxed);
    if load == 0 {
        bytes_by[0].fetch_add(bytes, Ordering::Relaxed);
    }
    if store {
        bytes_by[1].fetch_add(bytes, Ordering::Relaxed);
    }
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
        for (c, kind_name) in ATT_KIND_NAMES.iter().enumerate() {
            let mut d = [0u64; 5];
            let mut db = [0u64; 2];
            for (j, slot) in d.iter_mut().enumerate() {
                let idx = c * 5 + j;
                *slot = delta(at[idx], &mut prev.att[idx]);
            }
            for (j, slot) in db.iter_mut().enumerate() {
                let idx = c * 2 + j;
                *slot = delta(ab[idx], &mut prev.att_b[idx]);
            }
            if d[3].wrapping_add(d[4]) != 0 {
                s.push_str(if na == 0 { "; attachments " } else { ", " });
                na += 1;
                let _ = write!(
                    s,
                    "{} load={}/{:.1}MB clear={} dont_care={} store={}/{:.1}MB store_dont_care={}",
                    kind_name,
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

/// Formats occlusion-query statistics since the previous call into `out` (NUL-terminated).
/// Clears `out` when `frames <= 0` or neither resets nor reports advanced.
///
/// # Safety
/// `counts` holds 9 `u64` entries `[reset, rep, const, q, full, skip, unav, zero, sys]`;
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_oq_stats(
    counts: *const u64,
    oq_state: i32,
    precise: bool,
    in_flight: u64,
    pool_cap: u32,
    frames: f64,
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
        // SAFETY: caller guarantees `counts` holds 9 `u64` entries.
        let c = unsafe { core::slice::from_raw_parts(counts, 9) };
        let Ok(mut prev) = OQ_PREV.lock() else {
            return;
        };
        let mut d = [0u64; 9];
        for i in 0..9 {
            d[i] = delta(c[i], &mut prev[i]);
        }
        if frames > 0.0 && (d[0] != 0 || d[1] != 0) {
            let s = if oq_state != 1 {
                format!(
                    "occlusion queries per frame (not counted: {}): {:.1} samples-passed resets, {:.1} reports, each written 1",
                    if oq_state < 0 {
                        "not decided yet"
                    } else {
                        "DM_VK_OCCLUSION=0 or no query pool"
                    },
                    d[0] as f64 / frames,
                    d[1] as f64 / frames
                )
            } else {
                format!(
                    "occlusion queries per frame (counted, {}): {:.1} samples-passed resets, {:.1} reports ({:.1} written 1: before any reset or without the GPU; {:.1} counted read 0 samples), {:.1} queries begun, {:.1} draws counted 1 without a query ({:.1} with the ring full, {:.1} skipped by the replay), {:.1} results not available after their fence (counted 1); queries in flight up to {} of {}; {:.1} passes out of tile memory for a query (DM_VK_OQ_SYSMEM)",
                    if precise { "precise" } else { "not precise" },
                    d[0] as f64 / frames,
                    d[1] as f64 / frames,
                    d[2] as f64 / frames,
                    d[7] as f64 / frames,
                    d[3] as f64 / frames,
                    (d[4].wrapping_add(d[5])) as f64 / frames,
                    d[4] as f64 / frames,
                    d[5] as f64 / frames,
                    d[6] as f64 / frames,
                    in_flight,
                    pool_cap,
                    d[8] as f64 / frames
                )
            };
            // SAFETY: `out` is null or holds `cap` bytes.
            unsafe { write_cstr(&s, out, cap) };
        }
    }));
}

/// Formats depth-state pass statistics (`vka_draw.c` `g_zs`) into `out` (NUL-terminated).
///
/// # Safety
/// `zs` holds 21 `u32` values (`nd, nt, nw, op[8], flips, naw, ns, nb, nrd, ncl, npb, nlc, nbk, nts`);
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_zstats(zs: *const u32, out: *mut c_char, cap: usize) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    if zs.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees `zs` holds 21 `u32` entries.
        let z = unsafe { core::slice::from_raw_parts(zs, 21) };
        let mut s = format!("; depth draws {}: test {} write {} ops", z[0], z[1], z[2]);
        for i in 0..8 {
            if z[3 + i] != 0 {
                let _ = write!(s, " {i}:{}", z[3 + i]);
            }
        }
        let _ = write!(
            s,
            ", direction flips {}, writes with ALWAYS/NOT_EQUAL {}, stencil {}, bias {}, discard {}, clears in a pass {}, passes begun {} ({} with a depth clear), game barriers kept {}, timestamps in a pass {}",
            z[11], z[12], z[13], z[14], z[15], z[16], z[17], z[18], z[19], z[20]
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
    }));
}

/// Formats descriptor/push memoization statistics since the previous call into `out`.
///
/// # Safety
/// `counts` holds 8 `u64` entries `[hit, miss, skip, push, delta_w, delta_all, lock_calls, lock_waits]`;
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_drv_memo_stats(
    counts: *const u64,
    lock_on: bool,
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
        // SAFETY: caller guarantees `counts` holds 8 `u64` entries.
        let c = unsafe { core::slice::from_raw_parts(counts, 8) };
        let Ok(mut prev) = DRV_MEMO_PREV.lock() else {
            return;
        };
        let h = delta(c[0], &mut prev[0]);
        let m = delta(c[1], &mut prev[1]);
        let sk = delta(c[2], &mut prev[2]);
        let pu = delta(c[3], &mut prev[3]);
        let dw = delta(c[4], &mut prev[6]);
        let da = delta(c[5], &mut prev[7]);
        if h == 0 && m == 0 && sk == 0 && pu == 0 {
            return;
        }
        let mut s = format!(
            "descriptors: driver segments {:.0} % the same bytes as the draw before (bound again: DM_VK_DRV_MEMO); push descriptor sets {:.0} % skipped as the same; partial pushes (DM_VK_PUSH_DELTA) wrote {:.0} % of their descriptors",
            if h + m != 0 {
                100.0 * h as f64 / (h + m) as f64
            } else {
                0.0
            },
            if sk + pu != 0 {
                100.0 * sk as f64 / (sk + pu) as f64
            } else {
                0.0
            },
            if da != 0 {
                100.0 * dw as f64 / da as f64
            } else {
                0.0
            }
        );
        if lock_on {
            let lc = delta(c[6], &mut prev[4]);
            let lw = delta(c[7], &mut prev[5]);
            let _ = write!(
                s,
                "; descriptor writes one at a time (DM_VK_DESC_LOCK): {lc}, {lw} waited for the other thread"
            );
        }
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
    }));
}

/// Formats one render-condition log address description (`vka_exec.c` `rcl_side`).
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_rcl_side(
    addr: u64,
    val: u64,
    mem: bool,
    seen: bool,
    rep_type: u32,
    rep_sub: u64,
    cur_sub: u64,
    done_sub: u64,
    ent_kind: u32,
    pend: bool,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let unm = if mem { "" } else { " (unmapped)" };
        let addr_s = if addr == 0 {
            "0".to_string()
        } else {
            format!("{addr:#x}")
        };
        let s = if !seen {
            format!("{addr_s} mem {val}{unm}, no report seen")
        } else {
            let when = if rep_sub == cur_sub {
                "this submission"
            } else if done_sub >= rep_sub {
                "written"
            } else {
                "PENDING"
            };
            let tag = match ent_kind {
                0 => "",
                2 => " [constant counter: unknown]",
                _ if !pend => " [done: memory]",
                1 => " [timestamp in flight: reads 0]",
                _ => " [counted query in flight: unknown]",
            };
            format!(
                "{addr_s} mem {val}{unm}, last report type {rep_type} in sub {rep_sub} ({when}){tag}"
            )
        };
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
    }));
}

/// Formats the pace line's draw-path summary (`vka_draw.c` `vka_draw_pace`).
///
/// # Safety
/// `pt` holds 8 `f64` phase durations (us); `ps` holds 6 `f64` set stats; `counts` holds 7 `u64`
/// values `[vk, vb, bk, bb, dh, dm, ds]`; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_draw_pace(
    draw_us: f64,
    timed_every: i32,
    pt: *const f64,
    ps: *const f64,
    counts: *const u64,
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
        // SAFETY: caller guarantees `counts` holds 7 `u64` entries.
        let c = unsafe { core::slice::from_raw_parts(counts, 7) };
        let pct = |a: u64, b: u64| {
            if b != 0 {
                100.0 * a as f64 / b as f64
            } else {
                0.0
            }
        };
        let mut s = String::new();
        if draw_us > 0.0 && !pt.is_null() && !ps.is_null() {
            // SAFETY: caller guarantees `pt` holds 8 and `ps` holds 6 `f64` entries when non-null.
            let (pt, ps) = unsafe {
                (
                    core::slice::from_raw_parts(pt, 8),
                    core::slice::from_raw_parts(ps, 6),
                )
            };
            const PT_NM: [&str; 8] = [
                "resolve",
                "layout",
                "images+pass+key",
                "vertex input",
                "pipeline",
                "sets",
                "vertex buffers+dynamic",
                "draw",
            ];
            let _ = write!(
                s,
                "draw path {draw_us:.2} us a draw (1 in {timed_every} timed:"
            );
            for i in 0..8 {
                let sep = if i < 7 { "," } else { "" };
                let _ = write!(s, " {} {:.2}{sep}", PT_NM[i], pt[i]);
            }
            let _ = write!(
                s,
                "; sets: walk {:.2}, writes {:.2} ({:.1} images {:.2}, driver segments {:.2}), push {:.2})",
                ps[0], ps[1], ps[5], ps[4], ps[3], ps[2]
            );
        }
        let sep = if s.is_empty() { "" } else { "; " };
        let _ = write!(
            s,
            "{sep}vertex input kept {:.0} % (DM_VK_VIN_SKIP), vertex buffers kept {:.0} %, driver segments {:.0} % by their inputs (DM_VK_DRV_STAMP) of {:.0} % bound again",
            pct(c[0], c[0] + c[1]),
            pct(c[2], c[2] + c[3]),
            pct(c[6], c[4]),
            pct(c[4], c[4] + c[5])
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
    }));
}

/// Formats one GPU hang submission record line (`vka_exec.c` `vka_exec_hang_report`).
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_hang_sub(
    fence: u64,
    frame: u64,
    queue: u64,
    draws: u64,
    ops: u64,
    skipped: u64,
    t_ns: u64,
    sub_ns: u64,
    now_ns: u64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let when = if sub_ns != 0 {
            format!(
                "its latest commit handed to the queue {:.2} s before",
                now_ns.wrapping_sub(sub_ns) as f64 / 1e9
            )
        } else {
            "its latest commit is the submit that failed (not handed to the queue)".to_string()
        };
        let s = format!(
            "GPU hang: submission {fence} (frame {frame}, queue serial {queue}): {draws} draws, {ops} clears / copies, {skipped} skipped, recorded in {:.2} ms, {when}",
            t_ns as f64 / 1e6
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
    }));
}

/// Formats one render-condition block log line (`vka_exec.c` `rcl_flush`).
///
/// # Safety
/// `clears` is null or a NUL-terminated C string; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_rc_block(
    frame: u64,
    skip: bool,
    nd: u32,
    nc: u32,
    nx: u32,
    k0: u64,
    k1: u64,
    k2: u64,
    clears: *const c_char,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let cl = if clears.is_null() {
            " none"
        } else {
            // SAFETY: caller passes null or a valid NUL-terminated C string.
            let c = unsafe { core::ffi::CStr::from_ptr(clears) }
                .to_str()
                .unwrap_or(" none");
            if c.is_empty() { " none" } else { c }
        };
        let state = if skip { "SKIPPED" } else { "run" };
        let s = format!(
            "rc block: frame {frame} {state}: {nd} draws, {nc} clears, {nx} dispatches; keys {k0:016x} {k1:016x} {k2:016x}; clears{cl}"
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
    }));
}

/// Formats texel-buffer statistics since the previous call into `out` (`vka_draw.c` `vka_tbuf_stats`).
///
/// # Safety
/// `counts` holds 14 `u64` entries `[made, restarts, copies, bytes, hits, place, watched, static, back, dyn, gpu, full, rebuilds, dropped]`;
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_format_tbuf_stats(
    counts: *const u64,
    frames: f64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: `out` is non-null and holds `cap > 0` bytes.
        unsafe { *out = 0 };
    }
    if counts.is_null() || frames <= 0.0 {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees `counts` holds 14 `u64` entries.
        let c = unsafe { core::slice::from_raw_parts(counts, 14) };
        let Ok(mut prev) = TBUF_PREV.lock() else {
            return;
        };
        let d0 = delta(c[0], &mut prev[0]);
        let d1 = delta(c[1], &mut prev[1]);
        let d2 = delta(c[2], &mut prev[2]);
        let d3 = delta(c[3], &mut prev[3]);
        let d4 = delta(c[4], &mut prev[4]);
        let d5 = delta(c[5], &mut prev[5]);
        let mut s = format!(
            "texel buffers per frame: {:.1} views made in place (table started again {:.2} times), {:.1} copies of the CPU's bytes ({:.2} MB), {:.1} bindings of a copy made earlier in the submission",
            d0 as f64 / frames,
            d1 as f64 / frames,
            d2 as f64 / frames,
            d3 as f64 / frames / 1e6,
            d4 as f64 / frames
        );
        if c[6] != 0 || c[12] != 0 {
            let _ = write!(
                s,
                "; tbuf static: {:.1} bindings in place, {} ranges watched, {} static, {} back to copies after a CPU or GPU write, {} refilled (copied), {} GPU writes seen, {} not watched (table full), table rebuilt {} times ({} ranges dropped)",
                d5 as f64 / frames,
                c[6],
                c[7],
                c[8],
                c[9],
                c[10],
                c[11],
                c[12],
                c[13]
            );
        }
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&s, out, cap) };
    }));
}

/// Append a render-condition clear note to `buf[cur_len..cap]` (`vka_exec.c` `rcl_clear_note`).
///
/// Returns the updated length (unchanged when `buf` is null or lacks 48 bytes of headroom).
///
/// # Safety
/// `buf` must be null or writable for `cap` bytes; `what` must be null or a NUL-terminated C string.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_append_rcl_clear_note(
    buf: *mut c_char,
    cap: usize,
    cur_len: usize,
    what: *const c_char,
    has_tex: bool,
    serial: u64,
    w: u32,
    h: u32,
    d: u32,
    fmt: u32,
) -> usize {
    if buf.is_null() || cap < 48 || cur_len >= cap - 48 {
        return cur_len;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let what_s = if what.is_null() {
            ""
        } else {
            // SAFETY: caller guarantees NUL-terminated C string when non-null.
            unsafe { core::ffi::CStr::from_ptr(what) }
                .to_str()
                .unwrap_or("")
        };
        let mut s = String::new();
        let _ = write!(s, " {what_s}");
        if has_tex {
            let _ = write!(s, "(ser {serial} {w}x{h}x{d} fmt {fmt:#x})");
        }
        // SAFETY: `cur_len < cap - 48` and `buf` is writable for `cap` bytes.
        let dst = unsafe { buf.add(cur_len) };
        let avail = cap - cur_len;
        unsafe { write_cstr(&s, dst, avail) };
        let wrote = s.len().min(avail - 1);
        cur_len + wrote
    }))
    .unwrap_or(cur_len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_are_counted_by_what_is_loaded_and_stored() {
        let (mut ops, mut bytes) = ([0; 5], [0; 2]);
        for (load, store) in [(0, true), (0, false), (1, true), (2, false)] {
            // SAFETY: arrays of the sizes asked for.
            unsafe {
                pn_rg_count_attachment(ops.as_mut_ptr(), bytes.as_mut_ptr(), load, store, 10)
            };
        }
        assert_eq!((ops, bytes), ([2, 1, 1, 2, 2], [20, 20]));
    }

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
        unsafe {
            pn_rg_format_unplaced(
                c0.as_ptr(),
                name.as_ptr(),
                0x1000,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let s1 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(s1.contains("4 (4) storage buffers not bound"));
        assert!(s1.contains("the last: storage buffer at 0x1000"));
        unsafe {
            pn_rg_format_unplaced(
                c0.as_ptr(),
                name.as_ptr(),
                0x1000,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        assert_eq!(buf[0], 0);
        let c1 = [1u64, 2, 3, 7, 5, 6];
        unsafe {
            pn_rg_format_unplaced(c1.as_ptr(), name.as_ptr(), 0, buf.as_mut_ptr(), buf.len())
        };
        let s2 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(s2.contains("3 (7) storage buffers not bound"));
        assert!(s2.contains("the last: storage buffer at 0"));
    }

    #[test]
    fn dfeed_and_bar_stats_format_per_frame_and_clear() {
        let mut buf = [b'x' as c_char; 256];
        let _ = DFEED_PREV.lock().map(|mut p| *p = 0);
        unsafe { pn_rg_format_dfeed_stats(10, 2.0, buf.as_mut_ptr(), buf.len()) };
        let sd = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(sd.contains("depth feedback splits per frame: 5.0"));
        unsafe { pn_rg_format_dfeed_stats(10, 2.0, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(buf[0], 0);

        let _ = BAR_PREV.lock().map(|mut p| *p = [0; 3]);
        unsafe { pn_rg_format_bar_stats(20, 12, 4, 4.0, buf.as_mut_ptr(), buf.len()) };
        let sb = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(sb.contains("5.0, 3.0 taken inside it"));
        assert!(sb.contains("1.0 of those ended it later"));
        unsafe { pn_rg_format_bar_stats(20, 12, 4, 4.0, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(buf[0], 0);
    }

    #[test]
    fn oq_stats_and_zstats_match_c_format() {
        let mut buf = [b'x' as c_char; 512];
        let _ = OQ_PREV.lock().map(|mut p| *p = [0; 9]);
        let c = [30u64, 60, 6, 90, 3, 9, 12, 15, 18];
        unsafe {
            pn_rg_format_oq_stats(
                c.as_ptr(),
                1,
                true,
                7,
                16384,
                3.0,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let s = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            s,
            "occlusion queries per frame (counted, precise): 10.0 samples-passed resets, 20.0 reports (2.0 written 1: before any reset or without the GPU; 5.0 counted read 0 samples), 30.0 queries begun, 4.0 draws counted 1 without a query (1.0 with the ring full, 3.0 skipped by the replay), 4.0 results not available after their fence (counted 1); queries in flight up to 7 of 16384; 6.0 passes out of tile memory for a query (DM_VK_OQ_SYSMEM)"
        );
        unsafe {
            pn_rg_format_oq_stats(
                c.as_ptr(),
                1,
                true,
                7,
                16384,
                3.0,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        assert_eq!(buf[0], 0);

        let c2 = [33u64, 60, 6, 90, 3, 9, 12, 15, 18];
        unsafe {
            pn_rg_format_oq_stats(
                c2.as_ptr(),
                0,
                false,
                0,
                16384,
                3.0,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let s_off = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            s_off,
            "occlusion queries per frame (not counted: DM_VK_OCCLUSION=0 or no query pool): 1.0 samples-passed resets, 0.0 reports, each written 1"
        );

        let zs: [u32; 21] = [
            10, 8, 5, 0, 2, 0, 6, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10,
        ];
        unsafe { pn_rg_format_zstats(zs.as_ptr(), buf.as_mut_ptr(), buf.len()) };
        let sz = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            sz,
            "; depth draws 10: test 8 write 5 ops 1:2 3:6, direction flips 1, writes with ALWAYS/NOT_EQUAL 2, stencil 3, bias 4, discard 5, clears in a pass 6, passes begun 7 (8 with a depth clear), game barriers kept 9, timestamps in a pass 10"
        );

        let _ = DRV_MEMO_PREV.lock().map(|mut p| *p = [0; 8]);
        let dm = [3u64, 1, 1, 1, 1, 2, 10, 4];
        unsafe { pn_rg_format_drv_memo_stats(dm.as_ptr(), true, buf.as_mut_ptr(), buf.len()) };
        let sdm = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            sdm,
            "descriptors: driver segments 75 % the same bytes as the draw before (bound again: DM_VK_DRV_MEMO); push descriptor sets 50 % skipped as the same; partial pushes (DM_VK_PUSH_DELTA) wrote 50 % of their descriptors; descriptor writes one at a time (DM_VK_DESC_LOCK): 10, 4 waited for the other thread"
        );
        unsafe { pn_rg_format_drv_memo_stats(dm.as_ptr(), true, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(buf[0], 0);
        // 1 of 4 descriptors since the last line, whatever the totals say
        let dm = [3u64, 1, 1, 2, 2, 6, 10, 4];
        unsafe { pn_rg_format_drv_memo_stats(dm.as_ptr(), false, buf.as_mut_ptr(), buf.len()) };
        let sdm = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(sdm.ends_with("wrote 25 % of their descriptors"), "{sdm}");

        unsafe {
            pn_rg_format_rcl_side(
                0x2000,
                9,
                false,
                false,
                0,
                0,
                0,
                0,
                0,
                false,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sr1 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(sr1, "0x2000 mem 9 (unmapped), no report seen");
        unsafe {
            pn_rg_format_rcl_side(
                0x3000,
                7,
                true,
                true,
                3,
                5,
                6,
                4,
                3,
                true,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sr2 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            sr2,
            "0x3000 mem 7, last report type 3 in sub 5 (PENDING) [counted query in flight: unknown]"
        );
    }

    #[test]
    fn draw_pace_hang_sub_rc_block_and_tbuf_stats_match_c_format() {
        let mut buf = [b'x' as c_char; 768];
        let pt = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        let ps = [0.5, 1.5, 2.5, 3.5, 4.5, 5.5];
        let counts = [3u64, 1, 2, 2, 4, 4, 2];
        unsafe {
            pn_rg_format_draw_pace(
                36.0,
                16,
                pt.as_ptr(),
                ps.as_ptr(),
                counts.as_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sp = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            sp,
            "draw path 36.00 us a draw (1 in 16 timed: resolve 1.00, layout 2.00, images+pass+key 3.00, vertex input 4.00, pipeline 5.00, sets 6.00, vertex buffers+dynamic 7.00, draw 8.00; sets: walk 0.50, writes 1.50 (5.5 images 4.50, driver segments 3.50), push 2.50); vertex input kept 75 % (DM_VK_VIN_SKIP), vertex buffers kept 50 %, driver segments 50 % by their inputs (DM_VK_DRV_STAMP) of 50 % bound again"
        );
        unsafe {
            pn_rg_format_draw_pace(
                0.0,
                16,
                core::ptr::null(),
                core::ptr::null(),
                counts.as_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sp0 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(sp0.starts_with("vertex input kept 75 %"));

        unsafe {
            pn_rg_format_hang_sub(
                12,
                34,
                56,
                78,
                9,
                2,
                2_500_000,
                1_000_000_000,
                3_500_000_000,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sh1 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            sh1,
            "GPU hang: submission 12 (frame 34, queue serial 56): 78 draws, 9 clears / copies, 2 skipped, recorded in 2.50 ms, its latest commit handed to the queue 2.50 s before"
        );
        unsafe {
            pn_rg_format_hang_sub(
                12,
                34,
                56,
                78,
                9,
                2,
                2_500_000,
                0,
                3_500_000_000,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sh2 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(
            sh2.ends_with("its latest commit is the submit that failed (not handed to the queue)")
        );

        let cl = c" c0(ser 7 16x16x1 fmt 0x25)";
        unsafe {
            pn_rg_format_rc_block(
                9,
                true,
                1,
                2,
                3,
                0x11,
                0x22,
                0x33,
                cl.as_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sr1 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            sr1,
            "rc block: frame 9 SKIPPED: 1 draws, 2 clears, 3 dispatches; keys 0000000000000011 0000000000000022 0000000000000033; clears c0(ser 7 16x16x1 fmt 0x25)"
        );
        unsafe {
            pn_rg_format_rc_block(
                9,
                false,
                0,
                0,
                0,
                0,
                0,
                0,
                c"".as_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        let sr2 = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(sr2.contains("frame 9 run:") && sr2.ends_with("; clears none"));

        let _ = TBUF_PREV.lock().map(|mut p| *p = [0; 6]);
        let tb = [10u64, 2, 4, 2_000_000, 6, 8, 5, 4, 1, 2, 3, 0, 1, 2];
        unsafe { pn_rg_format_tbuf_stats(tb.as_ptr(), 2.0, buf.as_mut_ptr(), buf.len()) };
        let st = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(
            st,
            "texel buffers per frame: 5.0 views made in place (table started again 1.00 times), 2.0 copies of the CPU's bytes (1.00 MB), 3.0 bindings of a copy made earlier in the submission; tbuf static: 4.0 bindings in place, 5 ranges watched, 4 static, 1 back to copies after a CPU or GPU write, 2 refilled (copied), 3 GPU writes seen, 0 not watched (table full), table rebuilt 1 times (2 ranges dropped)"
        );
        unsafe { pn_rg_format_tbuf_stats(tb.as_ptr(), 0.0, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(buf[0], 0);
    }

    #[test]
    fn append_rcl_clear_note_formats_with_and_without_tex() {
        let mut buf = [0 as c_char; 128];
        let n1 = unsafe {
            pn_rg_append_rcl_clear_note(
                buf.as_mut_ptr(),
                buf.len(),
                0,
                c"color".as_ptr(),
                true,
                7,
                16,
                32,
                1,
                0x25,
            )
        };
        let n2 = unsafe {
            pn_rg_append_rcl_clear_note(
                buf.as_mut_ptr(),
                buf.len(),
                n1,
                c"depth".as_ptr(),
                false,
                0,
                0,
                0,
                0,
                0,
            )
        };
        let s = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(s, " color(ser 7 16x32x1 fmt 0x25) depth");
        assert_eq!(n2, s.len());
    }
}
