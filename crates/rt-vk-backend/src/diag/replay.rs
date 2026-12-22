// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Two reports over numbers the replay keeps: `DM_VK_UB_STATS` (the uniform buffers it bound as copies) and
//! `DM_VK_TS_LOG` (what the game reads from its timestamp reports).

use super::cfmt::Hex;
use super::overlap::{PN_VKB_TIMESTAMP_TOP, PnVkbEffect};
use super::{HOST, PnVkbDiagHost, with};
use rt_scheduler::{pn_sched_gpu_ticks_from_ns, pn_sched_gpu_ticks_to_ns};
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
    let Some(t) = (unsafe { t.as_ref() }).filter(|t| limit > 0 && !t.effects.is_null()) else {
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
    with(|h, d| d.timestamps.log(h, t, effects, times, limit));
}

#[cfg(test)]
mod tests {
    use super::super::testhost::World;
    use super::*;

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
