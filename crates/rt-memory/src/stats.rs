// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Stats formatting and logging policy helpers extracted from `vka_mem.c`.

use core::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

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

struct GivebackStats {
    n: u64,
    pages: u64,
    nz_pages: u64,
    ns: u64,
    /// Of them those a thread of the game's waited for.
    game: u64,
    game_ns: u64,
}

static GIVEBACK_STATS: Mutex<GivebackStats> = Mutex::new(GivebackStats {
    n: 0,
    pages: 0,
    nz_pages: 0,
    ns: 0,
    game: 0,
    game_ns: 0,
});

struct RelStats {
    live: u64,
    whole: u64,
    log_n: u64,
}

static REL_STATS: Mutex<RelStats> = Mutex::new(RelStats {
    live: 0,
    whole: 0,
    log_n: 0,
});

/// Updates cumulative give-back stats and formats a log line into `out` when due
/// (`n <= 4 || n % 32 == 0`). Returns `true` when `out` was written.
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_giveback_stats(
    npages: u64,
    nz_cnt: u64,
    dt_ns: u64,
    game: bool,
    gb_fence_ns: u64,
    gb_pl_ns: u64,
    out: *mut c_char,
    cap: usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut st) = GIVEBACK_STATS.lock() else {
            return false;
        };
        st.n = st.n.wrapping_add(1);
        st.pages = st.pages.wrapping_add(npages);
        st.nz_pages = st.nz_pages.wrapping_add(nz_cnt);
        st.ns = st.ns.wrapping_add(dt_ns);
        if game {
            st.game += 1;
            st.game_ns = st.game_ns.wrapping_add(dt_ns);
        }
        if st.n > 4 && (st.n & 31) != 0 {
            return false;
        }
        let skipped = if st.pages != 0 {
            100.0 * (st.pages.saturating_sub(st.nz_pages) as f64) / (st.pages as f64)
        } else {
            0.0
        };
        let mut line = format!(
            "placed memory: {} give-backs: {:.1} MiB non-zero of {:.1} MiB ({:.0}% skipped), {:.0} ms copying; waited for the GPU {:.0} ms, for the placement lock {:.0} ms",
            st.n,
            st.nz_pages as f64 / 256.0,
            st.pages as f64 / 256.0,
            skipped,
            st.ns as f64 / 1e6,
            gb_fence_ns as f64 / 1e6,
            gb_pl_ns as f64 / 1e6,
        );
        if st.game != st.n {
            let ms = st.game_ns as f64 / 1e6;
            line += &format!("; {} of them on the game's threads, {ms:.0} ms", st.game);
        }
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
        true
    }))
    .unwrap_or(false)
}

/// Updates release-hole counters and formats a log line into `out` when due.
/// Returns `true` when `out` was written.
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_release_hole(
    live: bool,
    whole: bool,
    rel_lo: u64,
    rel_len: u64,
    pm: u64,
    psz: u64,
    part_lo: u64,
    part_len: u64,
    seg_lo: u64,
    seg_len: u64,
    nholes: i32,
    hbytes: u64,
    out: *mut c_char,
    cap: usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut st) = REL_STATS.lock() else {
            return false;
        };
        let line = if live {
            st.live = st.live.wrapping_add(1);
            if whole {
                st.whole = st.whole.wrapping_add(1);
            }
            if st.live > 8 && (st.live & 63) != 0 {
                return false;
            }
            let tail = if whole {
                "; the segment is kept until its pools are finalized"
            } else {
                ", the rest stays"
            };
            format!(
                "guest memory {rel_lo:#x}+{rel_len:#x} is given back under live pool memory {pm:#x}+{psz:#x}: {part_lo:#x}+{part_len:#x} of placed memory {seg_lo:#x}+{seg_len:#x} is not placed until it is mapped again{tail} ({} such give-backs, {} over a whole segment)",
                st.live, st.whole
            )
        } else {
            let c = st.log_n;
            st.log_n = st.log_n.wrapping_add(1);
            if c >= 8 && (c & 63) != 0 {
                return false;
            }
            let tail = if whole {
                "the segment goes when the pool being finalized drops it"
            } else {
                "the rest stays"
            };
            format!(
                "guest memory {rel_lo:#x}+{rel_len:#x} is given back inside placed memory {seg_lo:#x}+{seg_len:#x} (no live pool there): {part_lo:#x}+{part_len:#x} is no longer placed, {tail} ({nholes} ranges given back inside placed memory now, {:.1} MiB)",
                hbytes as f64 / 1048576.0
            )
        };
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
        true
    }))
    .unwrap_or(false)
}

const WHY_FIXED: &CStr = c"more than DM_VK_PLACE_JOIN_MB";
const WHY_PRESS_128: &CStr =
    c"more than 128 MiB while memory is under pressure (DM_VK_PLACE_JOIN_MB)";
const WHY_PRESS_256: &CStr =
    c"more than 256 MiB while memory is under pressure (DM_VK_PLACE_JOIN_MB)";
const WHY_AUTO: &CStr =
    c"more than half the memory available past the texture cache's reserve (DM_VK_PLACE_JOIN_MB)";
const RJOIN_MIXED: &CStr = c"placed and exported-alias parts mixed";
const RJOIN_MAX_ALLOC: &CStr = c"more than one allocation can be";
const RJOIN_GAP: &CStr = c"parts are not end to end";
const RJOIN_FAIL: &CStr = c"the join failed";

/// Returns a static NUL-terminated reason string explaining a pool join cap limit.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_join_cap_why(measured: bool, pressed: bool, cap: u64) -> *const c_char {
    let s = if !measured {
        WHY_FIXED
    } else if pressed {
        if cap == (128u64 << 20) {
            WHY_PRESS_128
        } else {
            WHY_PRESS_256
        }
    } else {
        WHY_AUTO
    };
    s.as_ptr()
}

/// Returns a static NUL-terminated reason string for a cross-pool join plan failure.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_rjoin_reason(
    plan: i32,
    measured: bool,
    pressed: bool,
    cap: u64,
) -> *const c_char {
    match plan {
        -1 => RJOIN_MIXED.as_ptr(),
        -2 => pn_mem_join_cap_why(measured, pressed, cap),
        -3 => RJOIN_MAX_ALLOC.as_ptr(),
        -4 => RJOIN_GAP.as_ptr(),
        _ => RJOIN_FAIL.as_ptr(),
    }
}

/// Formats the file-backed pool summary string into `out` (NUL-terminated).
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_fileback_line(
    pieces: i32,
    fb_bytes: u64,
    moved: u64,
    pools: u64,
    back: u64,
    cut: u64,
    disk_bytes: i64,
    write_bytes: i64,
    wb0: i64,
    failures: u64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: caller passes null or `cap` writable bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let disk_mib = if disk_bytes >= 0 {
            disk_bytes as f64 / 1048576.0
        } else {
            -1.0
        };
        let wb_mib = if write_bytes >= 0 && wb0 >= 0 {
            (write_bytes - wb0) as f64 / 1048576.0
        } else {
            -1.0
        };
        let line = format!(
            "{pieces} pieces, {:.1} MiB file-backed; moved {:.1} MiB in {pools} pools, read back {:.1} MiB, {:.1} MiB cut by placements or releases; file blocks {:.1} MiB (reserved at each move, written or not); process write_bytes {wb_mib:.1} MiB since the first; {failures} failures",
            fb_bytes as f64 / 1048576.0,
            moved as f64 / 1048576.0,
            back as f64 / 1048576.0,
            cut as f64 / 1048576.0,
            disk_mib,
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
    }));
}

/// Formats the `/proc/self/maps` budget summary line into `out` (NUL-terminated).
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_maps_summary(
    total: i64,
    max_maps: i32,
    pct: i32,
    placed: i64,
    nseg: i32,
    npieced: i32,
    inseg: i64,
    guest_anon: i64,
    outside: i64,
    out_kgsl: i64,
    dirty_block: usize,
    page_size: usize,
    scan_ms: f64,
    um_kept: u64,
    um_total: u64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: caller passes null or `cap` writable bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let (unit, kib) = if dirty_block != 0 {
            ("blocks of ", dirty_block >> 10)
        } else {
            ("pages of ", page_size >> 10)
        };
        let line = format!(
            "memory maps: {total} of {max_maps} (vm.max_map_count, {pct} %): placed memory {placed} in {nseg} segments ({npieced} split, {inseg} pieces more than one each), guest block anonymous {guest_anon}, outside the guest block {outside} ({out_kgsl} of them kgsl); dirty tracking by {unit}{kib} KiB; read in {scan_ms:.1} ms (DM_VK_MAPS); the driver's CPU maps kept after vkUnmapMemory {um_kept} of {um_total}"
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
    }));
}

/// Resolves `DM_MEM_FILEBACK` kind bits (bit 0 = shader, bit 1 = texture) and writes any
/// startup log line into `out` (`log_level_out`: 0 = none, 1 = info, 2 = red/error).
///
/// # Safety
/// `kinds_str` and `tmpdir` are null or NUL-terminated strings; `out` is null or holds `cap`
/// bytes; `log_level_out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_fb_kinds(
    cfg_fb: i32,
    kinds_str: *const c_char,
    game_default: bool,
    mem_total_mb: u64,
    ram_gb_limit: i64,
    shader_deferred: bool,
    tmpdir: *const c_char,
    out: *mut c_char,
    cap: usize,
    log_level_out: *mut i32,
) -> i32 {
    if !log_level_out.is_null() {
        // SAFETY: caller passes null or valid writable storage.
        unsafe { *log_level_out = 0 };
    }
    catch_unwind(AssertUnwindSafe(|| {
        let ks_opt = if kinds_str.is_null() {
            None
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(kinds_str) }.to_str().ok()
        };
        let ks_set = ks_opt.is_some_and(|s| !s.is_empty());
        let mut lvl = 0i32;
        let mut msg = String::new();
        let on = if cfg_fb >= 0 {
            cfg_fb > 0
        } else if ks_set {
            true
        } else if !game_default {
            lvl = 1;
            msg = "file-backed pools off for this game (DM_MEM_FILEBACK=1 turns them on)".to_owned();
            false
        } else {
            let lim_mb = ram_gb_limit.max(0) as u64 * 1024;
            let keep_on = mem_total_mb == 0 || mem_total_mb < lim_mb;
            if !keep_on {
                lvl = 1;
                msg = format!(
                    "file-backed pools: off by default, {:.1} GiB of RAM (DM_MEM_FILEBACK=1 or the RAM saver turns them on; DM_MEM_FILEBACK_RAM_GB={ram_gb_limit})",
                    mem_total_mb as f64 / 1024.0
                );
            }
            keep_on
        };
        let mut bits = 0i32;
        if on {
            let ks = if ks_set {
                ks_opt.unwrap_or("shader")
            } else {
                "shader"
            };
            let tmp = if tmpdir.is_null() {
                "(no TMPDIR: off)"
            } else {
                // SAFETY: caller passes null or a NUL-terminated string.
                unsafe { CStr::from_ptr(tmpdir) }
                    .to_str()
                    .unwrap_or("(no TMPDIR: off)")
            };
            bits = (if ks.contains("shader") { 1 } else { 0 })
                | (if ks.contains("texture") { 2 } else { 0 });
            if (bits & 1) != 0 && !shader_deferred {
                bits &= !1;
                lvl = 1;
                msg = "file-backed pools: shader kind off: DM_VK_PLACE_SHADER_POOLS=1 places shader-code pools for their address".to_owned();
            }
            if bits != 0 {
                let s1 = if (bits & 1) != 0 {
                    "shader-code pools"
                } else {
                    ""
                };
                let s2 = if bits == 3 { " and " } else { "" };
                let s3 = if (bits & 2) != 0 {
                    "texture pools (large: flash writes at every area load)"
                } else {
                    ""
                };
                lvl = 1;
                msg = format!(
                    "file-backed pools (DM_MEM_FILEBACK): {s1}{s2}{s3} (DM_MEM_FILEBACK_KINDS={ks}), an unlinked file in {tmp}"
                );
            } else if !ks.contains("shader") && !ks.contains("texture") {
                lvl = 2;
                msg = format!(
                    "DM_MEM_FILEBACK_KINDS={ks} names no kind (shader, texture): file-backed pools stay off"
                );
            }
        }
        if lvl != 0 {
            // SAFETY: `out` is null or holds `cap` bytes; `log_level_out` is null or valid.
            unsafe {
                write_cstr(&msg, out, cap);
                if !log_level_out.is_null() {
                    *log_level_out = lvl;
                }
            }
        }
        bits
    }))
    .unwrap_or(0)
}

/// Formats a pool-placement event from `pool_need` into `out`.
/// Returns `0` (skip), `1` (`VLOG`), or `2` (`VRED`).
///
/// # Safety
/// `why` is null or a NUL-terminated string; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_pool_need(
    placed: bool,
    whole: bool,
    first: bool,
    mem: u64,
    size: u64,
    pbytes: u64,
    nparts: u32,
    plo: u64,
    phi: u64,
    mine: u64,
    ask_a: u64,
    ask_len: u64,
    why: *const c_char,
    ms: f64,
    out: *mut c_char,
    cap: usize,
) -> i32 {
    static NRED: Mutex<u64> = Mutex::new(0);
    catch_unwind(AssertUnwindSafe(|| {
        let w = if why.is_null() {
            ""
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(why) }.to_str().unwrap_or("")
        };
        let (lvl, msg) = if !placed {
            let Ok(mut n) = NRED.lock() else {
                return 0;
            };
            if *n >= 8 {
                return 0;
            }
            *n += 1;
            (
                2,
                format!("memory pool {mem:#x}+{size:#x} is not in placed memory: the GPU does not see it"),
            )
        } else if whole && pbytes != 0 {
            (
                1,
                format!(
                    "memory pool {mem:#x}+{size:#x} placed whole after {nparts} parts ({:.0} MiB) when the GPU was given {ask_a:#x}+{ask_len:#x} ({w}; {ms:.1} ms): ranges across the parts' ends lie in two segments",
                    pbytes as f64 / 1048576.0
                ),
            )
        } else if whole && first {
            (
                1,
                format!(
                    "memory pool {mem:#x}+{size:#x} placed when the GPU was given {ask_a:#x}+{ask_len:#x} ({w}; {ms:.1} ms)"
                ),
            )
        } else if !whole && mine != 0 && (nparts <= 8 || (nparts & 63) == 0) {
            (
                1,
                format!(
                    "memory pool {mem:#x}+{size:#x}: part {nparts}, {plo:#x}+{:#x} ({:.0} MiB), placed when the GPU was given {ask_a:#x}+{ask_len:#x} ({w}; {ms:.1} ms; {:.0} MiB of the pool placed)",
                    phi.saturating_sub(plo),
                    mine as f64 / 1048576.0,
                    pbytes.saturating_add(mine) as f64 / 1048576.0
                ),
            )
        } else {
            return 0;
        };
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&msg, out, cap) };
        lvl
    }))
    .unwrap_or(0)
}

/// Formats a `pool_need` span-join notification or refusal into `out`.
/// Returns `0` (skip), `1` (`VLOG`), or `2` (`VRED`).
///
/// # Safety
/// `why` is null or a NUL-terminated string; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_pool_span(
    joinq: bool,
    mem: u64,
    size: u64,
    ask_a: u64,
    ask_len: u64,
    why: *const c_char,
    nspan: u32,
    join_cap_nonzero: bool,
    out: *mut c_char,
    cap: usize,
) -> i32 {
    static NRED: Mutex<u64> = Mutex::new(0);
    catch_unwind(AssertUnwindSafe(|| {
        let w = if why.is_null() {
            ""
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(why) }.to_str().unwrap_or("")
        };
        let (lvl, msg) = if joinq && (nspan <= 4 || (nspan & 63) == 0) {
            (
                1,
                format!(
                    "memory pool {mem:#x}+{size:#x} (placed by parts): the GPU is given {ask_a:#x}+{ask_len:#x} ({w}) across two of its parts: they are joined into one at the replay's next submission ({nspan} so far)"
                ),
            )
        } else if !joinq {
            let Ok(mut n) = NRED.lock() else {
                return 0;
            };
            if *n >= 8 {
                return 0;
            }
            *n += 1;
            let why_no = if join_cap_nonzero {
                "more than 32 joins waiting"
            } else {
                "DM_VK_PLACE_JOIN_MB=0"
            };
            (
                2,
                format!(
                    "memory pool {mem:#x}+{size:#x} (placed by parts): the GPU is given {ask_a:#x}+{ask_len:#x} ({w}) across two of its parts, which are not joined ({why_no}): lookups over the whole range fail (draws that need it in one piece are skipped)"
                ),
            )
        } else {
            return 0;
        };
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&msg, out, cap) };
        lvl
    }))
    .unwrap_or(0)
}

/// Formats a pool join completion or refusal line into `out`.
/// Returns `0` (skip), `1` (`VLOG`), or `2` (`VRED`).
///
/// # Safety
/// `why` and `reason` are null or NUL-terminated strings; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_join_result(
    done: bool,
    across: bool,
    parts: i32,
    mem: u64,
    size: u64,
    jlo: u64,
    jlen: u64,
    qa: u64,
    qlen: u64,
    why: *const c_char,
    idle_ms: f64,
    join_ms: f64,
    reason: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> i32 {
    static COUNTS: Mutex<(u64, u64)> = Mutex::new((0, 0));
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut st) = COUNTS.lock() else {
            return 0;
        };
        let w = if why.is_null() {
            ""
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(why) }.to_str().unwrap_or("")
        };
        let (lvl, msg) = if done {
            st.0 += 1;
            if st.0 > 16 && (st.0 & 63) != 0 {
                return 0;
            }
            let sh = if across {
                " with the other pools that share them"
            } else {
                ""
            };
            (
                1,
                format!(
                    "memory pool {mem:#x}+{size:#x}: {parts} parts joined into one{sh}, {jlo:#x}+{jlen:#x}, for {qa:#x}+{qlen:#x} ({w}; queue idle {idle_ms:.1} ms, join {join_ms:.1} ms; {} joins)",
                    st.0
                ),
            )
        } else if parts > 1 && st.1 < 8 {
            st.1 += 1;
            let r = if reason.is_null() {
                "the join failed"
            } else {
                // SAFETY: caller passes null or a NUL-terminated string.
                unsafe { CStr::from_ptr(reason) }
                    .to_str()
                    .unwrap_or("the join failed")
            };
            (
                2,
                format!(
                    "memory pool {mem:#x}+{size:#x}: {qa:#x}+{qlen:#x} ({w}) lies across {parts} of its parts, {jlo:#x}+{jlen:#x}, which are not joined ({r}): lookups over the whole range fail (draws that need it in one piece are skipped)"
                ),
            )
        } else {
            return 0;
        };
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&msg, out, cap) };
        lvl
    }))
    .unwrap_or(0)
}

/// Formats a cross-pool virtual range join completion or refusal into `out`.
/// Returns `0` (skip), `1` (`VLOG`), or `2` (`VRED`).
///
/// # Safety
/// `why` and `reason` are null or NUL-terminated strings; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_rjoin_result(
    done: bool,
    cnt: i32,
    clo: u64,
    clen: u64,
    ra: u64,
    rlen: u64,
    why: *const c_char,
    reason: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> i32 {
    static COUNTS: Mutex<(u64, u64)> = Mutex::new((0, 0));
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut st) = COUNTS.lock() else {
            return 0;
        };
        let w = if why.is_null() {
            ""
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(why) }.to_str().unwrap_or("")
        };
        let (lvl, msg) = if done {
            st.0 += 1;
            if st.0 > 16 && (st.0 & 63) != 0 {
                return 0;
            }
            (
                1,
                format!(
                    "virtual pool range join: {cnt} segments joined into {clo:#x}+{clen:#x} for {ra:#x}+{rlen:#x} ({w}; total: {})",
                    st.0
                ),
            )
        } else if st.1 < 8 {
            st.1 += 1;
            let r = if reason.is_null() {
                "the join failed"
            } else {
                // SAFETY: caller passes null or a NUL-terminated string.
                unsafe { CStr::from_ptr(reason) }
                    .to_str()
                    .unwrap_or("the join failed")
            };
            (
                2,
                format!("virtual pool range {ra:#x}+{rlen:#x} ({w}): cross-pool join refused ({r})"),
            )
        } else {
            return 0;
        };
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&msg, out, cap) };
        lvl
    }))
    .unwrap_or(0)
}

/// Checks cadence for logging the `/proc/self/maps` outside-guest histogram.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_maps_hist_due(pct: i32, step: i32, hist_pct: i32, now_ns: u64) -> bool {
    static STATE: Mutex<(bool, i32, u64)> = Mutex::new((true, -1, 0));
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut st) = STATE.lock() else {
            return false;
        };
        if hist_pct <= 0 {
            return false;
        }
        if pct < hist_pct {
            st.0 = true;
            st.1 = -1;
            return false;
        }
        if !st.0 && step <= st.1 && now_ns.wrapping_sub(st.2) < 30_000_000_000 {
            return false;
        }
        st.0 = false;
        st.1 = step;
        st.2 = now_ns;
        true
    }))
    .unwrap_or(false)
}

/// Formats the header line for the outside-guest maps histogram into `out`.
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_maps_hist_hdr(
    outside: i64,
    total: i64,
    pct: i32,
    bytes: u64,
    groups: i32,
    dropped: i64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: caller passes null or `cap` writable bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let tail = if dropped != 0 {
            ", some not sorted: the table is full"
        } else {
            ""
        };
        let line = format!(
            "memory maps outside the guest block: {outside} of {total} in all ({pct} % of the limit), {:.0} MiB, in {groups} groups of (name, permissions, size){tail}; the largest by maps (DM_VK_MAPS_HIST):",
            bytes as f64 / 1048576.0
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
    }));
}

/// Formats one row of the outside-guest maps histogram into `out`.
///
/// # Safety
/// `perms`, `bucket`, and `name` are null or NUL-terminated; `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_maps_hist_row(
    rank: i32,
    count: i64,
    total_lines: i64,
    bytes: u64,
    perms: *const c_char,
    bucket: *const c_char,
    name: *const c_char,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: caller passes null or `cap` writable bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let pct = if total_lines != 0 {
            count as f64 * 100.0 / total_lines as f64
        } else {
            0.0
        };
        let p = if perms.is_null() {
            ""
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(perms) }.to_str().unwrap_or("")
        };
        let b = if bucket.is_null() {
            ""
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(bucket) }.to_str().unwrap_or("")
        };
        let n = if name.is_null() {
            ""
        } else {
            // SAFETY: caller passes null or a NUL-terminated string.
            unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("")
        };
        let line = format!(
            "  maps outside #{rank}: {count} maps ({pct:.1} %), {:.1} MiB: {p} {b} {n}",
            bytes as f64 / 1048576.0
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
    }));
}

/// Formats the placed-memory totals line (`placed_line`) into `out`.
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_placed_line(
    tot_bytes: u64,
    whole: i32,
    parts: i32,
    not_placed: i32,
    not_placed_bytes: u64,
    out: *mut c_char,
    cap: usize,
) {
    if !out.is_null() && cap > 0 {
        // SAFETY: caller passes null or `cap` writable bytes.
        unsafe { *out = 0 };
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let line = format!(
            "{:.2} GiB of memory pools is placed Vulkan memory ({whole} pools whole, {parts} by parts; {not_placed} pools, {:.2} GiB not placed: no GPU address taken in them yet)",
            tot_bytes as f64 / 1073741824.0,
            not_placed_bytes as f64 / 1073741824.0
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
    }));
}

/// Formats the cumulative placement-phase timing summary line into `out` when due
/// (`count % 256 == 0`). Returns `true` when `out` was written.
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_format_place_phases(
    count: u64,
    p0: u64,
    p1: u64,
    maps_lines: u64,
    p2: u64,
    p3: u64,
    p4: u64,
    p5: u64,
    maps_n: i32,
    maps_max: i32,
    out: *mut c_char,
    cap: usize,
) -> bool {
    if count == 0 || (count & 255) != 0 {
        return false;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let line = format!(
            "placed memory: {count} placements: allocation {:.0} ms, protections read {:.0} ms ({:.0} lines of /proc/self/maps a read), copy {:.0} ms, maps {:.0} ms, prefault {:.0} ms, protections back {:.0} ms; {maps_n} memory maps of {maps_max} at the last count",
            p0 as f64 / 1e6,
            p1 as f64 / 1e6,
            maps_lines as f64 / count as f64,
            p2 as f64 / 1e6,
            p3 as f64 / 1e6,
            p4 as f64 / 1e6,
            p5 as f64 / 1e6,
        );
        // SAFETY: `out` is null or holds `cap` bytes.
        unsafe { write_cstr(&line, out, cap) };
        true
    }))
    .unwrap_or(false)
}

/// `cache`'s value, or `read`'s when it has none; a failed read (0) is not kept, so the next call reads again.
fn cached_nonzero(cache: &core::sync::atomic::AtomicU64, read: impl FnOnce() -> u64) -> u64 {
    use core::sync::atomic::Ordering;
    let v = cache.load(Ordering::Relaxed);
    if v != 0 {
        return v;
    }
    let v = read();
    if v != 0 {
        cache.store(v, Ordering::Relaxed);
    }
    v
}

/// Reads and caches `MemTotal` in MiB from `/proc/meminfo` (0 if unavailable, then read again at the next call).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_total_mb_cached() -> u64 {
    static CACHED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    cached_nonzero(&CACHED, || {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| {
                s.lines().find_map(|ln| {
                    ln.strip_prefix("MemTotal:")
                        .and_then(|rest| rest.split_whitespace().next())
                        .and_then(|n| n.parse::<u64>().ok())
                })
            })
            .unwrap_or(0)
            / 1024
    })
}

/// Reads `write_bytes:` from `/proc/self/io` (-1 if unavailable).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_proc_write_bytes() -> i64 {
    std::fs::read_to_string("/proc/self/io")
        .ok()
        .and_then(|s| {
            s.lines().find_map(|ln| {
                ln.strip_prefix("write_bytes:")
                    .and_then(|rest| rest.trim().parse::<i64>().ok())
            })
        })
        .unwrap_or(-1)
}

/// Writes the `/proc/self/maps` line covering `addr` into `out` (NUL-terminated, empty if not found).
///
/// # Safety
/// `out` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_maps_line_of(addr: u64, out: *mut c_char, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let found = std::fs::read_to_string("/proc/self/maps")
            .ok()
            .and_then(|s| {
                s.lines().find_map(|ln| {
                    let rng = ln.split_whitespace().next()?;
                    let (lo_s, hi_s) = rng.split_once('-')?;
                    let lo = u64::from_str_radix(lo_s, 16).ok()?;
                    let hi = u64::from_str_radix(hi_s, 16).ok()?;
                    (addr >= lo && addr < hi).then(|| ln.to_owned())
                })
            })
            .unwrap_or_default();
        // SAFETY: `out` is non-null with room for `cap` bytes.
        unsafe { write_cstr(&found, out, cap) };
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_read_is_not_cached() {
        let cache = core::sync::atomic::AtomicU64::new(0);
        assert_eq!(cached_nonzero(&cache, || 0), 0);
        assert_eq!(cached_nonzero(&cache, || 7), 7);
        assert_eq!(cached_nonzero(&cache, || 9), 7);
    }

    #[test]
    fn join_reason_and_fileback_kinds_cover_branches() {
        let mut buf = [0i8; 256];
        let mut lvl = 0i32;
        unsafe {
            assert_eq!(
                pn_mem_fb_kinds(
                    -1,
                    core::ptr::null(),
                    false,
                    8192,
                    9,
                    true,
                    c"/tmp".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut lvl
                ),
                0
            );
            assert_eq!(lvl, 1);
            assert_eq!(
                pn_mem_fb_kinds(
                    1,
                    c"shader,texture".as_ptr(),
                    true,
                    16384,
                    9,
                    true,
                    c"/tmp".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut lvl
                ),
                3
            );
            assert_eq!(lvl, 1);
            assert_eq!(
                pn_mem_fb_kinds(
                    1,
                    c"invalid".as_ptr(),
                    true,
                    4096,
                    9,
                    true,
                    c"/tmp".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut lvl
                ),
                0
            );
            assert_eq!(lvl, 2);
            let why = CStr::from_ptr(pn_mem_rjoin_reason(-2, true, true, 128 << 20))
                .to_str()
                .unwrap();
            assert!(why.contains("128 MiB"));
        }
    }

    #[test]
    fn fileback_default_ram_threshold_and_explicit_kinds() {
        let mut buf = [0i8; 256];
        let mut lvl = 0i32;
        unsafe {
            // Auto default (< 9 GiB RAM): shader kind bit (1) enabled.
            assert_eq!(
                pn_mem_fb_kinds(
                    -1,
                    core::ptr::null(),
                    true,
                    8192,
                    9,
                    true,
                    c"/tmp".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut lvl,
                ),
                1
            );
            // Auto default (>= 9 GiB RAM): off (0).
            assert_eq!(
                pn_mem_fb_kinds(
                    -1,
                    core::ptr::null(),
                    true,
                    10240,
                    9,
                    true,
                    c"/tmp".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut lvl,
                ),
                0
            );
            // Explicit DM_MEM_FILEBACK_KINDS enables even above RAM limit.
            assert_eq!(
                pn_mem_fb_kinds(
                    -1,
                    c"shader".as_ptr(),
                    true,
                    15360,
                    9,
                    true,
                    c"/tmp".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut lvl,
                ),
                1
            );
        }
    }
}
