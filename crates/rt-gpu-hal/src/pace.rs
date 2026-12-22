// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pace-line math, interval formatting, and `/proc` scheduling-counter parsers
//! for the Android Vulkan replay (`vka_perf.c`).

use std::ffi::CStr;
use std::os::raw::c_char;

/// Maximum tracked present interval in 60 Hz vsync units (`1..=6`; `0` = other).
pub const PN_HAL_PACE_MAX_ITV: usize = 6;

/// Maximum number of GPU and span samples buffered per pace window.
pub const PN_HAL_PACE_N: usize = 1024;

/// Per-window accumulator for frame present intervals and GPU timing samples.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnHalPace {
    /// Window start timestamp in nanoseconds (`0` = not started).
    pub t0: u64,
    /// Frame counts at each present interval in 60 Hz vsyncs (`[0]` = other).
    pub itv: [u32; 7],
    /// Recorded GPU busy times in microseconds.
    pub gpu_us: [u32; PN_HAL_PACE_N],
    /// Recorded frame span times (recording start to GPU end) in microseconds.
    pub span_us: [u32; PN_HAL_PACE_N],
    /// Number of valid entries in `gpu_us`.
    pub ng: i32,
    /// Number of valid entries in `span_us`.
    pub ns: i32,
    /// Frame count at window start.
    pub f0: u64,
    /// Draw count at window start.
    pub draws0: u64,
    /// Replay recording time (ns) at window start.
    pub rec0: u64,
    /// Replay CPU time (ns) at window start.
    pub cpu0: u64,
}

const _: () = assert!(PN_HAL_PACE_MAX_ITV + 1 == 7);

impl Default for PnHalPace {
    fn default() -> Self {
        Self {
            t0: 0,
            itv: [0; PN_HAL_PACE_MAX_ITV + 1],
            gpu_us: [0; PN_HAL_PACE_N],
            span_us: [0; PN_HAL_PACE_N],
            ng: 0,
            ns: 0,
            f0: 0,
            draws0: 0,
            rec0: 0,
            cpu0: 0,
        }
    }
}

/// Thread scheduling counters parsed from `/proc/<pid>/task/<tid>/{schedstat,status}`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnHalPaceThr {
    /// Time spent running on a CPU core (ns).
    pub run_ns: u64,
    /// Time spent runnable, waiting for a core (ns).
    pub wait_ns: u64,
    /// Voluntary context switches (blocked on a lock, futex, or fence).
    pub vol: u64,
    /// Nonvoluntary context switches (preempted).
    pub invol: u64,
}

fn interval_impl(period_s: f64) -> i32 {
    if !(period_s > 0.004 && period_s < (PN_HAL_PACE_MAX_ITV as f64 + 0.5) / 60.0) {
        return 0;
    }
    let k = (period_s * 60.0).round() as i64;
    if (1..=PN_HAL_PACE_MAX_ITV as i64).contains(&k) {
        k as i32
    } else {
        0
    }
}

fn us_impl(ms: f64) -> u32 {
    if ms.is_nan() || ms <= 0.0 {
        return 0;
    }
    if ms >= 1e6 {
        return 1_000_000_000;
    }
    (ms * 1000.0).round() as u32
}

fn parse_leading_u64(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    let mut val: u64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        val = val
            .checked_mul(10)?
            .checked_add(u64::from(bytes[i] - b'0'))?;
        i += 1;
    }
    if i == start {
        return None;
    }
    Some((val, &bytes[i..]))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(crate) fn write_cstr_trunc(dst: &mut [u8], text: &str) {
    if dst.is_empty() {
        return;
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&bytes[..n]);
    dst[n] = 0;
}

/// Convert a present period (seconds) to a 60 Hz vsync interval (`1..=PN_HAL_PACE_MAX_ITV`),
/// or `0` when out of range or NaN.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_pace_interval(period_s: f64) -> i32 {
    interval_impl(period_s)
}

/// Record one presented frame's period into `p->itv`.
///
/// # Safety
/// `p` must be null or point to a valid, writable [`PnHalPace`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_frame(p: *mut PnHalPace, period_s: f64) {
    if p.is_null() {
        return;
    }
    // SAFETY: caller guarantees `p` is valid and writable when non-null.
    let pace = unsafe { &mut *p };
    let idx = interval_impl(period_s) as usize;
    pace.itv[idx] = pace.itv[idx].wrapping_add(1);
}

/// Convert a duration in milliseconds to whole microseconds, clamped to `0..=1_000_000_000`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_pace_us(ms: f64) -> u32 {
    us_impl(ms)
}

/// Record a frame's GPU busy time and span time (ms). Values `<= 0` or NaN are ignored,
/// and each buffer stops recording once it reaches [`PN_HAL_PACE_N`].
///
/// # Safety
/// `p` must be null or point to a valid, writable [`PnHalPace`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_gpu_sample(p: *mut PnHalPace, gpu_ms: f64, span_ms: f64) {
    if p.is_null() {
        return;
    }
    // SAFETY: caller guarantees `p` is valid and writable when non-null.
    let pace = unsafe { &mut *p };
    if gpu_ms > 0.0 && pace.ng >= 0 && (pace.ng as usize) < PN_HAL_PACE_N {
        pace.gpu_us[pace.ng as usize] = us_impl(gpu_ms);
        pace.ng += 1;
    }
    if span_ms > 0.0 && pace.ns >= 0 && (pace.ns as usize) < PN_HAL_PACE_N {
        pace.span_us[pace.ns as usize] = us_impl(span_ms);
        pace.ns += 1;
    }
}

/// Compute the `pct`-th percentile (0..=100) of `v[0..n)` in milliseconds, sorting `v` in place.
/// Returns `-1.0` when `v` is null or `n <= 0`.
///
/// # Safety
/// When `v` is non-null and `n > 0`, `v` must point to at least `n` initialized, writable `u32` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_pct(v: *mut u32, n: i32, pct: i32) -> f64 {
    if v.is_null() || n <= 0 {
        return -1.0;
    }
    let len = n as usize;
    // SAFETY: caller guarantees `v` has `n` valid writable `u32` elements.
    let slice = unsafe { std::slice::from_raw_parts_mut(v, len) };
    slice.sort_unstable();
    let raw_k = (n as i64) * (pct as i64) / 100;
    let k = if raw_k <= 0 {
        0
    } else if raw_k >= n as i64 {
        len - 1
    } else {
        raw_k as usize
    };
    f64::from(slice[k]) / 1000.0
}

/// Format interval shares as `"1 40 %, 2 60 %"` (or `"none"` when empty) into `b[..n]`.
/// Output is always NUL-terminated when `b` is non-null and `n > 0`.
///
/// # Safety
/// `p` must be null or point to a valid [`PnHalPace`].
/// When `b` is non-null and `n > 0`, `b` must point to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_intervals(p: *const PnHalPace, b: *mut c_char, n: usize) {
    if b.is_null() || n == 0 {
        return;
    }
    // SAFETY: caller guarantees `b` points to `n` writable bytes.
    let dst = unsafe { std::slice::from_raw_parts_mut(b.cast::<u8>(), n) };
    if p.is_null() {
        write_cstr_trunc(dst, "none");
        return;
    }
    // SAFETY: caller guarantees `p` is valid when non-null.
    let pace = unsafe { &*p };
    let total: u64 = pace.itv.iter().map(|&c| u64::from(c)).sum();
    if total == 0 {
        write_cstr_trunc(dst, "none");
        return;
    }
    let mut out = String::new();
    for i in 1..=(PN_HAL_PACE_MAX_ITV + 1) {
        let k = if i <= PN_HAL_PACE_MAX_ITV { i } else { 0 };
        let count = pace.itv[k];
        if count == 0 {
            continue;
        }
        let share = 100.0 * f64::from(count) / (total as f64);
        if !out.is_empty() {
            out.push_str(", ");
        }
        if k != 0 {
            out.push_str(&format!("{k} {share:.0} %"));
        } else {
            out.push_str(&format!("other {share:.0} %"));
        }
        if out.len() >= n {
            break;
        }
    }
    write_cstr_trunc(dst, &out);
}

/// Parse `<run_ns> <wait_ns>` from `/proc/<pid>/task/<tid>/schedstat`.
/// Returns `1` on success (leaving `vol`/`invol` untouched) or `0` on failure.
///
/// # Safety
/// `t` must be null or a valid NUL-terminated C string.
/// `o` must be null or point to a valid, writable [`PnHalPaceThr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_schedstat(t: *const c_char, o: *mut PnHalPaceThr) -> i32 {
    if t.is_null() || o.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `t` is a valid NUL-terminated C string.
    let bytes = unsafe { CStr::from_ptr(t) }.to_bytes();
    let Some((run_ns, rest)) = parse_leading_u64(bytes) else {
        return 0;
    };
    let Some((wait_ns, _)) = parse_leading_u64(rest) else {
        return 0;
    };
    // SAFETY: caller guarantees `o` is valid and writable.
    let out = unsafe { &mut *o };
    out.run_ns = run_ns;
    out.wait_ns = wait_ns;
    1
}

/// Parse `voluntary_ctxt_switches:` and `nonvoluntary_ctxt_switches:` from
/// `/proc/<pid>/task/<tid>/status`. Returns `1` on success (leaving `run_ns`/`wait_ns`
/// untouched) or `0` on failure.
///
/// # Safety
/// `t` must be null or a valid NUL-terminated C string.
/// `o` must be null or point to a valid, writable [`PnHalPaceThr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_status(t: *const c_char, o: *mut PnHalPaceThr) -> i32 {
    const VOL_KEY: &[u8] = b"\nvoluntary_ctxt_switches:";
    const INVOL_KEY: &[u8] = b"nonvoluntary_ctxt_switches:";
    if t.is_null() || o.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `t` is a valid NUL-terminated C string.
    let bytes = unsafe { CStr::from_ptr(t) }.to_bytes();
    let Some(vi) = find_bytes(bytes, VOL_KEY) else {
        return 0;
    };
    let Some(ni) = find_bytes(bytes, INVOL_KEY) else {
        return 0;
    };
    let Some((vol, _)) = parse_leading_u64(&bytes[vi + VOL_KEY.len()..]) else {
        return 0;
    };
    let Some((invol, _)) = parse_leading_u64(&bytes[ni + INVOL_KEY.len()..]) else {
        return 0;
    };
    // SAFETY: caller guarantees `o` is valid and writable.
    let out = unsafe { &mut *o };
    out.vol = vol;
    out.invol = invol;
    1
}

/// Compute per-field counter delta from `a` to `b`; counters that went backwards clamp to `0`.
/// Returns zeros if either pointer is null.
///
/// # Safety
/// `a` and `b` must each be null or point to a valid [`PnHalPaceThr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_thr_delta(
    a: *const PnHalPaceThr,
    b: *const PnHalPaceThr,
) -> PnHalPaceThr {
    if a.is_null() || b.is_null() {
        return PnHalPaceThr::default();
    }
    // SAFETY: caller guarantees `a` and `b` are valid when non-null.
    let (prev, curr) = unsafe { (&*a, &*b) };
    PnHalPaceThr {
        run_ns: curr.run_ns.saturating_sub(prev.run_ns),
        wait_ns: curr.wait_ns.saturating_sub(prev.wait_ns),
        vol: curr.vol.saturating_sub(prev.vol),
        invol: curr.invol.saturating_sub(prev.invol),
    }
}

/// Reset `p` to start the next pace window with the given baseline counters.
///
/// # Safety
/// `p` must be null or point to a valid, writable [`PnHalPace`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_reset(
    p: *mut PnHalPace,
    now: u64,
    f: u64,
    draws: u64,
    rec: u64,
    cpu: u64,
) {
    if p.is_null() {
        return;
    }
    // SAFETY: caller guarantees `p` is valid and writable when non-null.
    let pace = unsafe { &mut *p };
    pace.itv = [0; PN_HAL_PACE_MAX_ITV + 1];
    pace.ng = 0;
    pace.ns = 0;
    pace.t0 = now;
    pace.f0 = f;
    pace.draws0 = draws;
    pace.rec0 = rec;
    pace.cpu0 = cpu;
}
