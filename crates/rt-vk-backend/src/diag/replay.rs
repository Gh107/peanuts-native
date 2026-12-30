// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Reports over numbers the replay keeps: `DM_VK_UB_STATS` (the uniform buffers it bound as copies), `DM_VK_TS_LOG` (what
//! the game reads from its timestamp reports), `DM_VK_PROF` (a draw's time by phase), a step of `DM_VK_GPUPROF`, and the
//! last counter reports for `DM_VK_RC_LOG`.

use super::cfmt::{Hex, cut};
use super::overlap::{PN_VKB_TIMESTAMP_TOP, PnVkbEffect};
use super::{HOST, PnVkbDiagHost, with};
use rt_rendergraph::pn_rg_format_draw_pace;
use rt_scheduler::{pn_sched_gpu_ticks_from_ns, pn_sched_gpu_ticks_to_ns};
use std::collections::HashMap;
use std::ffi::c_char;
use std::sync::atomic::Ordering::Relaxed;

/// How the replay bound uniform buffers since the last `DM_VK_UB_STATS` line.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbUbStats {
    /// Shadows made because an inline update is deferred over the buffer: how many, their bytes, and how many of up to
    /// 256 B, 1, 4, 16 and 64 KiB and more.
    pub shadows: u64,
    pub bytes: u64,
    pub sizes: [u64; 6],
    /// Shadows bound again, and those built from the one before.
    pub memo: u64,
    pub from_previous: u64,
    /// Hazard checks a clean shadow made needless.
    pub checks_skipped: u64,
    pub in_place: u64,
    pub copies: u64,
}

impl PnVkbUbStats {
    fn shadow(&mut self, bytes: u64) {
        self.shadows += 1;
        self.bytes += bytes;
        let size = [256, 1024, 4096, 16384, 65536]
            .iter()
            .take_while(|most| bytes > **most)
            .count();
        self.sizes[size] += 1;
    }
}

/// Counts a shadow of `bytes`.
///
/// # Safety
///
/// `s` is null or valid, and no other thread uses it meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ub_shadow(s: *mut PnVkbUbStats, bytes: u64) {
    // SAFETY: as documented.
    if let Some(s) = unsafe { s.as_mut() } {
        s.shadow(bytes);
    }
}

#[derive(Default)]
pub(super) struct UniformStats {
    /// When the counts began: ns and frame.
    since: Option<(u64, u64)>,
}

impl UniformStats {
    fn tick(
        &mut self,
        h: &PnVkbDiagHost,
        now: u64,
        s: &mut PnVkbUbStats,
        overlays: &mut u64,
        scanned: &mut u64,
    ) {
        let ms = h.live().map_or(0, |l| l.ub_stats_ms.load(Relaxed));
        let Ok(every @ 1..) = u64::try_from(ms) else {
            return;
        };
        let frame = h.frame();
        let (t0, f0) = *self.since.get_or_insert((now, frame));
        if now.saturating_sub(t0) < every * 1_000_000 {
            return;
        }
        self.since = Some((now, frame));
        let frames = if frame > f0 { (frame - f0) as f64 } else { 1.0 };
        let n = |count: u64| count as f64 / frames;
        let b = s.sizes.map(n);
        h.log(format!(
            "ub stats (DM_VK_UB_STATS, a frame over {frames:.0} frames): shadows {:.0}, {:.2} MB (<=256 B {:.0}, <=1 KiB {:.0}, <=4 KiB {:.0}, <=16 KiB {:.0}, <=64 KiB {:.0}, more {:.0}), memo reuses {:.0}, built from the previous shadow {:.0}, hazard checks skipped {:.0}; in place {:.0}, copies {:.0}; overlay calls {:.0}, entries scanned {:.0}",
            n(s.shadows),
            n(s.bytes) / 1e6,
            b[0],
            b[1],
            b[2],
            b[3],
            b[4],
            b[5],
            n(s.memo),
            n(s.from_previous),
            n(s.checks_skipped),
            n(s.in_place),
            n(s.copies),
            n(*overlays),
            n(*scanned)
        ));
        *s = PnVkbUbStats::default();
        (*overlays, *scanned) = (0, 0);
    }
}

/// `DM_VK_UB_STATS=<ms>`: logs and clears the counts once that much time has passed. `overlays` and `scanned`: calls of the
/// pending write list's overlay and the entries it looked at.
///
/// # Safety
///
/// Each pointer is null or valid, and no other thread uses the counts meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ub_stats(
    s: *mut PnVkbUbStats,
    overlays: *mut u64,
    scanned: *mut u64,
) {
    // SAFETY: as documented.
    if let (Some(s), Some(o), Some(n)) =
        unsafe { (s.as_mut(), overlays.as_mut(), scanned.as_mut()) }
    {
        with(|h, d| d.uniforms.tick(h, super::overlap::now(), s, o, n));
    }
}

/// A submission's effects as `DM_VK_TS_LOG` needs them.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnVkbTsLog {
    pub effects: *const PnVkbEffect,
    pub count: usize,
    /// The GPU times of the reports that have a query (`PnVkbEffect::v`), in order, and the latest of them.
    pub times: *const u64,
    pub time_count: usize,
    pub latest: u64,
    pub ns_per_tick: f64,
    /// When the submission was done, on the guest's clock.
    pub done_ns: u64,
    /// Queries of one submission slot.
    pub per_slot: u32,
    /// Whether reports take their own GPU time instead of the submission's.
    pub segments: bool,
}

#[derive(Default)]
pub(super) struct TimestampLog {
    lines: i32,
}

impl TimestampLog {
    fn log(
        &mut self,
        h: &PnVkbDiagHost,
        t: &PnVkbTsLog,
        effects: &[PnVkbEffect],
        times: &[u64],
        limit: i32,
    ) {
        let done = pn_sched_gpu_ticks_from_ns(t.done_ns);
        let mut times = times.iter();
        let mut reports: Vec<(u64, String)> = Vec::new();
        for e in effects.iter().filter(|e| e.kind == 2) {
            let (mut ticks, mut gpu_ms) = (done, -1.0);
            if e.v != 0
                && t.segments
                && let Some(time) = times.next()
            {
                let before = t.latest.wrapping_sub(*time) as f64 * t.ns_per_tick;
                gpu_ms = before / 1e6;
                ticks = pn_sched_gpu_ticks_from_ns(t.done_ns.saturating_sub(before as u64));
            }
            if !e.is_timestamp() {
                continue;
            }
            let ns = pn_sched_gpu_ticks_to_ns(ticks);
            let slot = match e.v {
                0 => -1,
                v => i64::from((v - 1) / t.per_slot.max(1)),
            };
            reports.push((
                ns,
                format!(
                    " [{} {} {:+.2}{} slot {slot} gpu-{gpu_ms:.2}]",
                    if e.r#type == PN_VKB_TIMESTAMP_TOP {
                        "top"
                    } else {
                        "bot"
                    },
                    Hex(e.addr),
                    (ns as f64 - pn_sched_gpu_ticks_to_ns(done) as f64) / 1e6,
                    if e.v == 0 { " completion" } else { "" },
                ),
            ));
        }
        let (Some(first), Some(last)) = (reports.first(), reports.last()) else {
            return;
        };
        if !super::take_line(&mut self.lines, limit) {
            return;
        }
        let shown: String = reports.iter().take(4).map(|r| r.1.as_str()).collect();
        h.log(format!(
            "ts log: submission completes at {:.2} ms, {} timestamp reports spanning {:.2} ms ({}):{shown} ... last{}",
            (t.done_ns as f64 / 1e6) % 100_000.0,
            reports.len(),
            last.0.wrapping_sub(first.0) as f64 / 1e6,
            if t.segments { "segment" } else { "submission" },
            last.1
        ));
    }
}

/// `DM_VK_TS_LOG=<submissions>`: per submission with timestamp reports its completion time (ms on the guest's clock, mod
/// 100 s) and each report's type, address and time relative to the completion (negative: earlier), as the game reads it.
///
/// # Safety
///
/// `t` is null or valid with its two lists.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ts_log(t: *const PnVkbTsLog) {
    let limit = HOST
        .get()
        .and_then(PnVkbDiagHost::cfg)
        .map_or(0, |c| c.exec.ts_log);
    // SAFETY: as documented.
    let Some(t) = (unsafe { t.as_ref() }).filter(|t| !t.effects.is_null()) else {
        return;
    };
    // SAFETY: as documented; an empty list may be null.
    let (effects, times) = unsafe {
        (
            std::slice::from_raw_parts(t.effects, t.count),
            if t.times.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts(t.times, t.time_count)
            },
        )
    };
    super::overlap::report_times(effects, times);
    if limit > 0 {
        with(|h, d| d.timestamps.log(h, t, effects, times, limit));
    }
}

/// The time of the timed draws, in ticks: by phase, by step of writing their bindings, and how many draws.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbDrawTimes {
    pub pt: [u64; 9],
    pub ps: [u64; 6],
    pub n: u64,
    pub tot: u64,
}

/// The GPU time of a submission's parts, in ticks.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbPartTimes {
    /// All parts, without the gaps between them.
    pub busy: u64,
    /// The longest part, and which it is.
    pub longest: u64,
    pub which: u32,
}

/// Sums the `parts` of a submission from the times at each one's top and bottom, in order. A part counts from its top, or
/// from the bottom of the one before when its top came while that one still ran.
///
/// # Safety
///
/// `t` holds two values a part.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_part_times(t: *const u64, parts: u32) -> PnVkbPartTimes {
    // SAFETY: as documented.
    let t = unsafe { std::slice::from_raw_parts(t.cast::<[u64; 2]>(), parts as usize) };
    let mut sum = PnVkbPartTimes::default();
    let mut before = 0;
    for (i, [top, bottom]) in (0..).zip(t) {
        let time = bottom.saturating_sub(before.max(*top));
        sum.busy += time;
        if time > sum.longest {
            (sum.longest, sum.which) = (time, i);
        }
        before = before.max(*bottom);
    }
    sum
}

/// The pace line's view of the draw path: the timed draws `t`, and in `now` how often each shortcut was taken or not so far
/// (`was`: at the line before, set to `now`). Returns a draw's mean time in us, 0 when none was timed.
///
/// # Safety
///
/// `t` is valid, `now` and `was` hold 7 values each, and `out` is null or has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_pace(
    t: *const PnVkbDrawTimes,
    tick_us: f64,
    every: i32,
    now: *const u64,
    was: *mut u64,
    out: *mut c_char,
    cap: usize,
) -> f64 {
    // SAFETY: as documented.
    let (t, now, was) = unsafe { (&*t, &*now.cast::<[u64; 7]>(), &mut *was.cast::<[u64; 7]>()) };
    let draws = t.n as f64;
    let us = if t.n == 0 { 0.0 } else { tick_us / draws };
    let mut phases = [0.0; 8];
    for (phase, ticks) in phases.iter_mut().zip(t.pt) {
        *phase = ticks as f64 * us;
    }
    let mut steps = t.ps.map(|ticks| ticks as f64 * us);
    // the last one counts images
    steps[5] = if t.n == 0 {
        0.0
    } else {
        t.ps[5] as f64 / draws
    };
    let mut since = *now;
    for (n, was) in since.iter_mut().zip(*was) {
        *n = n.wrapping_sub(was);
    }
    *was = *now;
    let draw_us = t.tot as f64 * us;
    // SAFETY: the lists have the sizes it asks for; `out` as documented.
    unsafe {
        pn_rg_format_draw_pace(
            draw_us,
            every,
            phases.as_ptr(),
            steps.as_ptr(),
            since.as_ptr(),
            out,
            cap,
        )
    };
    draw_us
}

/// What `DM_VK_PROF` says of the draws since its last line.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbDrawProfile {
    pub times: PnVkbDrawTimes,
    pub tick_us: f64,
    pub pushes_skipped: u64,
    pub pushes: u64,
}

const PHASES: [&str; 8] = [
    "resolve",
    "layout",
    "images+pass+key",
    "vertex input",
    "pipeline",
    "sets",
    "vertex buffers+dynamic",
    "draw",
];

fn ratio(a: u64, b: u64) -> f64 {
    if b == 0 { 0.0 } else { a as f64 / b as f64 }
}

impl PnVkbDrawProfile {
    fn text(&self) -> String {
        let t = &self.times;
        let us = |ticks: u64| ticks as f64 * (self.tick_us / t.n.max(1) as f64);
        let phases = PHASES.iter().zip(t.pt);
        let phases: Vec<String> = phases
            .map(|(name, ticks)| format!("{name} {:.2}", us(ticks)))
            .collect();
        format!(
            "{}; pushes {:.0}% skipped as the last one; sets: walk {:.2}, writes {:.2} (driver segments {:.2}, {:.1} images {:.2}), push {:.2}",
            phases.join(", "),
            100.0 * ratio(self.pushes_skipped, self.pushes_skipped + self.pushes),
            us(t.ps[0]),
            us(t.ps[1]),
            us(t.ps[3]),
            ratio(t.ps[5], t.n),
            us(t.ps[4]),
            us(t.ps[2])
        )
    }
}

/// Writes a text and its NUL into a C buffer of `size` bytes, cut to fit.
///
/// # Safety
///
/// `out` is null or has room for `size` bytes.
unsafe fn put(mut text: String, out: *mut c_char, size: usize) {
    if out.is_null() || size == 0 {
        return;
    }
    cut(&mut text, size);
    // SAFETY: as documented; the text is shorter than `size`.
    unsafe {
        out.copy_from(text.as_ptr().cast(), text.len());
        *out.add(text.len()) = 0;
    }
}

/// `DM_VK_PROF`: a draw's time by phase, in us.
///
/// # Safety
///
/// `p` is null or valid, `out` null or `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_profile(
    p: *const PnVkbDrawProfile,
    out: *mut c_char,
    size: usize,
) {
    // SAFETY: as documented.
    unsafe {
        put(
            p.as_ref().map_or(String::new(), PnVkbDrawProfile::text),
            out,
            size,
        )
    }
}

/// Shader pairs a step of `DM_VK_GPUPROF` is told apart by.
pub const PN_VKB_GP_KEYS: usize = 4;

/// A shader pair of a step: `k` is 'v' for vertex draws, 'm' for mesh draws, 'c' for dispatches.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbGpKey {
    pub k: c_char,
    pub key: u64,
    pub pkey: u64,
    /// Draws or dispatches, and their vertices or workgroups.
    pub n: u32,
    pub work: u64,
}

/// What was recorded between two timestamps of `DM_VK_GPUPROF`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbGpStep {
    pub nv: u32,
    pub nm: u32,
    pub nc: u32,
    pub nk: u32,
    pub key: [PnVkbGpKey; PN_VKB_GP_KEYS],
}

impl PnVkbGpStep {
    /// A step's draws and its two most used shader pairs.
    pub(super) fn text(&self) -> String {
        let mut line = format!("; {}v {}m {}c", self.nv, self.nm, self.nc);
        let n = (self.nk as usize).min(PN_VKB_GP_KEYS);
        let mut keys = self.key;
        // swaps, not a sort: keys used equally often keep the order the logs always had
        for a in 0..n {
            for b in a + 1..n {
                if keys[b].n > keys[a].n {
                    keys.swap(a, b);
                }
            }
        }
        for k in &keys[..n.min(2)] {
            let kind = char::from(k.k as u8);
            let what = if kind == 'v' {
                "vertices"
            } else {
                "workgroups"
            };
            line += &format!(
                " {kind} {:016x}/{:016x} x{} ({} {what})",
                k.key, k.pkey, k.n, k.work
            );
        }
        if n == PN_VKB_GP_KEYS {
            line += " +more";
        }
        line
    }
}

/// The last report to an address: the submission that made it and its counter.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbRcReport {
    pub sub: u64,
    pub r#type: u32,
}

/// Addresses remembered.
const REPORTS: usize = 16384;

#[derive(Default)]
pub(super) struct CounterReports(HashMap<u64, PnVkbRcReport>);

impl CounterReports {
    fn note(&mut self, addr: u64, r: PnVkbRcReport) {
        if self.0.len() < REPORTS || self.0.contains_key(&addr) {
            self.0.insert(addr, r);
        }
    }
}

/// `DM_VK_RC_LOG`: submission `sub` reports counter `type` to `addr`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_report(addr: u64, sub: u64, r#type: u32) {
    with(|_, d| d.counters.note(addr, PnVkbRcReport { sub, r#type }));
}

/// The last report to `addr`; false, and zeros, when there was none.
///
/// # Safety
///
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rc_last(addr: u64, out: *mut PnVkbRcReport) -> bool {
    let last = with(|_, d| d.counters.0.get(&addr).copied());
    // SAFETY: as documented.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = last.unwrap_or_default();
    }
    last.is_some()
}

/// Median runtime in milliseconds, or the report's -1 sentinel for a missing timer.
///
/// # Safety
/// For a positive count, samples must be an exclusive array of count timings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_replay_median(samples: *mut f64, count: i32) -> f64 {
    if count <= 0 || samples.is_null() {
        return -1.0;
    }
    // SAFETY: the replay owns the timing array until it prints this report.
    let values = unsafe { std::slice::from_raw_parts_mut(samples, count as usize) };
    values.sort_unstable_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) * 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::super::testhost::World;
    use super::*;

    #[test]
    fn warm_replay_medians() {
        let mut times = [7.0, 1.0, 4.0, 3.0];
        // SAFETY: the prefixes are in bounds and a missing array has zero entries.
        unsafe {
            assert_eq!(pn_vkb_replay_median(std::ptr::null_mut(), 0), -1.0);
            assert_eq!(pn_vkb_replay_median(times.as_mut_ptr(), 1), 7.0);
            assert_eq!(pn_vkb_replay_median(times.as_mut_ptr(), 3), 4.0);
            assert_eq!(pn_vkb_replay_median(times.as_mut_ptr(), 4), 3.5);
        }
    }

    #[test]
    fn a_draws_time_by_phase() {
        let mut p = PnVkbDrawProfile {
            times: PnVkbDrawTimes {
                pt: [100, 200, 300, 400, 500, 600, 700, 800, 9],
                ps: [10, 20, 30, 40, 50, 5],
                n: 10,
                tot: 0,
            },
            tick_us: 0.5,
            pushes_skipped: 1,
            pushes: 3,
        };
        let line = "resolve 5.00, layout 10.00, images+pass+key 15.00, vertex input 20.00, pipeline 25.00, sets 30.00, vertex buffers+dynamic 35.00, draw 40.00; pushes 25% skipped as the last one; sets: walk 0.50, writes 1.00 (driver segments 2.00, 0.5 images 2.50), push 1.50";
        assert_eq!(p.text(), line);
        (p.pushes_skipped, p.pushes) = (0, 0);
        assert!(p.text().contains("pushes 0% "));
        let mut b = [1 as c_char; 8];
        // SAFETY: a buffer of that size, then null pointers.
        unsafe {
            pn_vkb_draw_profile(&p, b.as_mut_ptr(), b.len());
            assert_eq!(
                b,
                c"resolve"
                    .to_bytes_with_nul()
                    .iter()
                    .map(|c| *c as c_char)
                    .collect::<Vec<_>>()[..]
            );
            pn_vkb_draw_profile(std::ptr::null(), b.as_mut_ptr(), b.len());
            assert_eq!(b[0], 0);
            pn_vkb_draw_profile(&p, std::ptr::null_mut(), 8);
        }
    }

    #[test]
    fn parts_are_summed_without_their_gaps_and_overlaps() {
        let times: [[u64; 2]; 4] = [[10, 20], [15, 50], [60, 65], [40, 64]];
        // SAFETY: two values a part.
        let sum = |n| unsafe { pn_vkb_part_times(times.as_ptr().cast(), n) };
        let expected = PnVkbPartTimes {
            busy: 10 + 30 + 5,
            longest: 30,
            which: 1,
        };
        assert_eq!(sum(4), expected);
        assert_eq!((sum(1).busy, sum(1).which), (10, 0));
        assert_eq!(sum(0), PnVkbPartTimes::default());
    }

    #[test]
    fn the_pace_counts_since_its_last_line() {
        let t = PnVkbDrawTimes {
            pt: [10, 0, 0, 0, 0, 0, 0, 20, 0],
            ps: [0, 0, 0, 0, 0, 5],
            n: 10,
            tot: 100,
        };
        let mut was = [1, 0, 0, 0, 0, 0, 0];
        let mut pace = |t: &PnVkbDrawTimes, now: [u64; 7]| {
            let mut b = [0 as c_char; 400];
            // SAFETY: lists and a buffer of the sizes asked for.
            unsafe {
                let us = pn_vkb_draw_pace(
                    t,
                    0.5,
                    1,
                    now.as_ptr(),
                    was.as_mut_ptr(),
                    b.as_mut_ptr(),
                    b.len(),
                );
                let line = std::ffi::CStr::from_ptr(b.as_ptr());
                (us, line.to_str().unwrap().to_owned())
            }
        };
        let (us, first) = pace(&t, [4, 1, 0, 0, 0, 0, 0]);
        assert_eq!(us, 5.0);
        assert!(first.contains("75"), "3 of 4: {first}");
        let (us, second) = pace(&PnVkbDrawTimes::default(), [5, 2, 0, 0, 0, 0, 0]);
        assert_eq!(us, 0.0);
        assert!(second.contains("50"), "1 of 2: {second}");
    }

    #[test]
    fn a_timed_step_names_its_most_used_shaders() {
        let key = |k: u8, key, n| PnVkbGpKey {
            k: k as c_char,
            key,
            pkey: 0xf,
            n,
            work: 30,
        };
        let mut s = PnVkbGpStep {
            nv: 3,
            nm: 0,
            nc: 2,
            nk: 3,
            key: [
                key(b'v', 1, 1),
                key(b'c', 2, 2),
                key(b'v', 3, 2),
                key(b'm', 4, 9),
            ],
        };
        assert_eq!(
            s.text(),
            "; 3v 0m 2c c 0000000000000002/000000000000000f x2 (30 workgroups) v 0000000000000003/000000000000000f x2 (30 vertices)"
        );
        s.nk = 4;
        assert!(s.text().contains("2c m 0000000000000004") && s.text().ends_with(" +more"));
        assert_eq!(PnVkbGpStep::default().text(), "; 0v 0m 0c");
    }

    #[test]
    fn the_last_report_to_an_address_is_kept() {
        let mut c = CounterReports::default();
        let r = |sub| PnVkbRcReport { sub, r#type: 1 };
        for addr in 0..=REPORTS as u64 {
            c.note(addr, r(1));
        }
        c.note(5, r(2));
        assert_eq!(c.0.len(), REPORTS);
        assert_eq!(
            (c.0.get(&5), c.0.get(&(REPORTS as u64))),
            (Some(&r(2)), None)
        );
    }

    #[test]
    fn a_shadow_counts_by_its_size() {
        let mut s = PnVkbUbStats::default();
        for bytes in [
            0, 256, 257, 1024, 1025, 4096, 4097, 16384, 16385, 65536, 65537,
        ] {
            s.shadow(bytes);
        }
        assert_eq!((s.shadows, s.bytes), (11, 174_597));
        assert_eq!(s.sizes, [2, 2, 2, 2, 2, 1]);
    }

    #[test]
    fn uniform_counts_are_logged_a_frame_and_start_again() {
        let w = World::new();
        let h = w.host();
        let counts = PnVkbUbStats {
            shadows: 20,
            bytes: 3_000_000,
            sizes: [2, 4, 6, 8, 0, 10],
            memo: 12,
            from_previous: 14,
            checks_skipped: 16,
            in_place: 100,
            copies: 18,
        };
        let (mut s, mut calls, mut scanned) = (counts, 22, 24);
        let mut u = UniformStats::default();
        let ms = 1_000_000;
        u.tick(&h, 5 * ms, &mut s, &mut calls, &mut scanned);
        w.live().ub_stats_ms.store(10, Relaxed);
        w.frame(3);
        for now in [7, 16] {
            u.tick(&h, now * ms, &mut s, &mut calls, &mut scanned);
        }
        assert_eq!((s, w.log().len()), (counts, 0), "off, then not yet");
        w.frame(5);
        u.tick(&h, 17 * ms, &mut s, &mut calls, &mut scanned);
        assert_eq!(
            w.log(),
            [
                "ub stats (DM_VK_UB_STATS, a frame over 2 frames): shadows 10, 1.50 MB (<=256 B 1, <=1 KiB 2, <=4 KiB 3, <=16 KiB 4, <=64 KiB 0, more 5), memo reuses 6, built from the previous shadow 7, hazard checks skipped 8; in place 50, copies 9; overlay calls 11, entries scanned 12"
            ]
        );
        assert_eq!((s, calls, scanned), (PnVkbUbStats::default(), 0, 0));
    }

    #[test]
    fn timestamp_reports_are_logged_against_the_completion() {
        let w = World::new();
        let h = w.host();
        let effect = |kind, r#type, v, addr| PnVkbEffect {
            kind,
            r#type,
            v,
            addr,
            ..Default::default()
        };
        // 384 ticks are 625 ns, so times of whole 625 ns come back as they were
        let effects = [
            effect(1, 0, 1, 0x10),
            effect(2, 0, 1, 0x1000),
            effect(2, 2, 2, 0x2000),
            effect(2, 0x10, 131, 0x3000),
            effect(2, 0, 0, 0),
        ];
        let times = [1000, 2000, 3000];
        let mut t = PnVkbTsLog {
            effects: effects.as_ptr(),
            count: effects.len(),
            times: times.as_ptr(),
            time_count: times.len(),
            latest: 3000,
            ns_per_tick: 2500.0,
            done_ns: 200_050_000_000,
            per_slot: 128,
            segments: true,
        };
        let mut l = TimestampLog::default();
        l.log(&h, &t, &effects, &times, 2);
        t.segments = false;
        l.log(&h, &t, &effects, &times, 2);
        l.log(&h, &t, &effects, &times, 2);
        assert_eq!(
            w.log(),
            [
                "ts log: submission completes at 50.00 ms, 3 timestamp reports spanning 5.00 ms (segment): [bot 0x1000 -5.00 slot 0 gpu-5.00] [top 0x3000 +0.00 slot 1 gpu-0.00] [bot 0 +0.00 completion slot -1 gpu--1.00] ... last [bot 0 +0.00 completion slot -1 gpu--1.00]",
                "ts log: submission completes at 50.00 ms, 3 timestamp reports spanning 0.00 ms (submission): [bot 0x1000 +0.00 slot 0 gpu--1.00] [top 0x3000 +0.00 slot 1 gpu--1.00] [bot 0 +0.00 completion slot -1 gpu--1.00] ... last [bot 0 +0.00 completion slot -1 gpu--1.00]",
            ],
            "and no third line"
        );
        l.log(&h, &t, &effects[..1], &times, 9);
        assert!(w.log().is_empty(), "no timestamp reports");
    }
}
