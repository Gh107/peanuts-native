// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the game's GPU timestamps hold: their unit, and which time a report records (engine/gfx/vk_android/vka_exec.c
// `seg_ts`, engine/gfx/nvn/nvn_record.c).
//
// On hardware a counter report (nvnCommandBufferReportCounter, TIMESTAMP / TIMESTAMP_TOP) is written when the GPU reaches it,
// so two reports of one submission bracket the GPU work between them. Per segment, each report gets the GPU time of its
// place in the submission, as there. Per submission, every report gets the time the whole submission completed (the host's
// default until 0.1.11): it reads 0 for a game that times its GPU work between two reports of one submission, and the time
// between completions for one whose reports span submissions. With one report in a submission both read the same.

use std::ffi::{CStr, c_char};

/// The profile's `gpu_timestamps` (`DM_GAME_GPU_TS_SEGMENT`; any other value: not set).
pub const PN_GPU_TS_PROFILE_SEGMENT: u32 = 1;
pub const PN_GPU_TS_PROFILE_SUBMISSION: u32 = 2;

/// How counter timestamps are reported.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnGpuTsMode {
    /// Per segment, else per submission.
    pub segment: bool,
    /// What decided, for the log. Static.
    pub from: *const c_char,
}

const FROM_HOST: &CStr = c"the host's default";
const FROM_PROFILE: &CStr = c"the profile's gpu_timestamps";
const FROM_ENV: &CStr = c"DM_NVN_GPU_TS";

fn gpu_ts_mode(env: Option<&CStr>, profile: u32) -> (bool, &'static CStr) {
    match (env, profile) {
        (Some(v), _) if !v.is_empty() => (v == c"segment", FROM_ENV),
        (_, PN_GPU_TS_PROFILE_SEGMENT) => (true, FROM_PROFILE),
        (_, PN_GPU_TS_PROFILE_SUBMISSION) => (false, FROM_PROFILE),
        _ => (true, FROM_HOST),
    }
}

/// The run's mode. `env`: `DM_NVN_GPU_TS`, which wins (null or empty: not set; anything but `segment` is per submission);
/// `profile`: the profile's value.
///
/// # Safety
/// `env` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_gpu_ts_mode(env: *const c_char, profile: u32) -> PnGpuTsMode {
    let env = (!env.is_null()).then(|| unsafe { CStr::from_ptr(env) });
    let (segment, from) = gpu_ts_mode(env, profile);
    PnGpuTsMode {
        segment,
        from: from.as_ptr(),
    }
}

/// Whether a value report (nvnCommandBufferReportValue) also records the GPU time at +8, as a counter report does:
/// `DM_NVN_REPORT_VALUE_TS` is `1`. For a game that times its GPU work from +8 of two value reports; off by default, since one
/// that packs value reports 4 bytes apart would have its next word overwritten.
///
/// # Safety
/// `env` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_report_value_ts(env: *const c_char) -> bool {
    !env.is_null() && unsafe { CStr::from_ptr(env) } == c"1"
}

/// Guest clock ns as NVN's counter ticks: 614.4 MHz (384 per 625 ns), not the CPU's 19.2 MHz system counter. Same epoch.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_gpu_ticks_from_ns(ns: u64) -> u64 {
    (u128::from(ns) * 384 / 625) as u64
}

/// NVN's counter ticks as guest clock ns.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_gpu_ticks_to_ns(ticks: u64) -> u64 {
    (u128::from(ticks) * 625 / 384) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_wins_over_the_profile_and_segment_is_the_default() {
        let (segment, submission) = (PN_GPU_TS_PROFILE_SEGMENT, PN_GPU_TS_PROFILE_SUBMISSION);
        assert_eq!(gpu_ts_mode(None, 0), (true, FROM_HOST));
        assert_eq!(gpu_ts_mode(Some(c""), 0), (true, FROM_HOST));
        assert_eq!(
            gpu_ts_mode(None, 7),
            (true, FROM_HOST),
            "a newer profile's value"
        );
        assert_eq!(gpu_ts_mode(None, segment), (true, FROM_PROFILE));
        assert_eq!(gpu_ts_mode(None, submission), (false, FROM_PROFILE));
        assert_eq!(gpu_ts_mode(Some(c""), submission), (false, FROM_PROFILE));
        assert_eq!(gpu_ts_mode(Some(c"submission"), segment), (false, FROM_ENV));
        assert_eq!(gpu_ts_mode(Some(c"segment"), submission), (true, FROM_ENV));
        assert_eq!(gpu_ts_mode(Some(c"1"), 0), (false, FROM_ENV));
        let mode = unsafe { pn_sched_gpu_ts_mode(std::ptr::null(), submission) };
        assert!(!mode.segment && unsafe { CStr::from_ptr(mode.from) } == FROM_PROFILE);
    }

    #[test]
    fn value_reports_carry_a_time_with_1_only() {
        let on = |v: &CStr| unsafe { pn_sched_report_value_ts(v.as_ptr()) };
        assert!(on(c"1") && !on(c"") && !on(c"0") && !on(c"10") && !on(c"yes"));
        assert!(!unsafe { pn_sched_report_value_ts(std::ptr::null()) });
    }

    #[test]
    fn ticks_and_ns_convert_both_ways() {
        for (ns, ticks) in [
            (0, 0),
            (625, 384),
            (1_000_000, 614_400),
            (16_000_000, 9_830_400),
            (1_000_000_000, 614_400_000),
            (5_000_000_000_000_000_000, 3_072_000_000_000_000_000),
        ] {
            assert_eq!(pn_sched_gpu_ticks_from_ns(ns), ticks);
            assert_eq!(pn_sched_gpu_ticks_to_ns(ticks), ns);
        }
        assert_eq!(
            [1, 2].map(|v| pn_sched_gpu_ticks_from_ns(v)),
            [0, 1],
            "rounds down"
        );
        assert_eq!(
            [1, 2].map(|v| pn_sched_gpu_ticks_to_ns(v)),
            [1, 3],
            "rounds down"
        );
        for ns in [
            1,
            2,
            624,
            626,
            16_666_667,
            1_234_567_890_123_456_789,
            u64::MAX,
        ] {
            let back = pn_sched_gpu_ticks_to_ns(pn_sched_gpu_ticks_from_ns(ns));
            assert!(back <= ns && ns - back <= 2, "{ns} came back as {back}");
        }
    }

    /// NieR:Automata 1.0.3's own conversion of raw ticks to ms (main 3c10ec35c5ef4c3686b4053afb0e58e7, main+0x9ba7a8 to
    /// 0x9ba808), instruction by instruction: a reader that does not share the code above.
    fn nier_ms(ticks: u64) -> f32 {
        let high = |x: u64| ((u128::from(x) * 0xaaaa_aaaa_aaaa_aaab) >> 64) as u64;
        let a = high(ticks.wrapping_mul(625));
        let (b, a) = ((a >> 8) & 0xffff_ffff, a >> 40);
        let d = a
            .wrapping_mul(0xe353_f7cf)
            .wrapping_add(b.wrapping_mul(0xe353_f7cf) >> 32);
        let b = b.wrapping_mul(0x20c4_9ba5).wrapping_add(d & 0xffff_ffff);
        let a = a
            .wrapping_mul(0x20c4_9ba5)
            .wrapping_add(d >> 32)
            .wrapping_add(b >> 32);
        (a >> 7) as i64 as f32 / 1000.0
    }

    #[test]
    fn a_game_reads_the_ticks_as_the_time_they_stand_for() {
        assert_eq!(nier_ms(614_400), 1.0);
        assert_eq!(nier_ms(pn_sched_gpu_ticks_from_ns(16_000_000)), 16.0);
        assert_eq!(nier_ms(pn_sched_gpu_ticks_from_ns(1_000_000_000)), 1000.0);
        assert_eq!(nier_ms(307_200), 0.5, "16 ms in 19.2 MHz ticks");
    }
}
