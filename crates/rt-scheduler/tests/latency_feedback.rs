// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;
use std::ffi::CStr;

extern "C" fn gpu_ms(frame: u64) -> f64 {
    if frame % 2 == 0 { 6.0 } else { -1.0 }
}

#[test]
fn only_v7_bypasses_automatic_wait_for_queued_gpu_work() {
    for mode in 0..=12 {
        assert_eq!(
            pn_sched_latency_bypass(mode, -1, false, false, false, 2, 2),
            matches!(mode, 7..=10)
        );
    }
    for explicit in [0, 1] {
        assert!(!pn_sched_latency_bypass(
            7, explicit, false, false, false, 2, 2
        ));
    }
    for (host, generated, local) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        assert!(!pn_sched_latency_bypass(
            7, -1, host, generated, local, 2, 2
        ));
    }
    for fence in [0, 3] {
        assert!(!pn_sched_latency_bypass(
            7, -1, false, false, false, fence, 2
        ));
    }
}

#[test]
fn use_latest_retired_timing_while_display_reports_lag() {
    const MS: u64 = 1_000_000;
    for id in 1..=136 {
        let start = id * 16 * MS;
        pn_sched_latency_begin(start, id, 16 * MS, false);
        pn_sched_latency_woke(start, start + MS, start + MS + 100_000);
        pn_sched_latency_sample(start + 2 * MS);
        pn_sched_latency_draw(id, start + 3 * MS);
        pn_sched_latency_limit(start + 4 * MS, start + 32 * MS, 16 * MS);
        pn_sched_latency_reserve(id, start + 5 * MS);
        pn_sched_latency_draw(id, start + 6 * MS);
        pn_sched_latency_submit(id, start + 7 * MS, start + 8 * MS);
        pn_sched_latency_shown(id as u32, start + 12 * MS);
        pn_sched_latency_present(id, MS, 2 * MS, false, true);
        pn_sched_latency_feedback(
            id as u32,
            start + 12 * MS,
            start + 10 * MS,
            if id == 1 { u64::MAX } else { MS },
        );
        pn_sched_latency_duration(id, MS);
        pn_sched_latency_copy(
            id,
            start + 8 * MS,
            start + 9 * MS,
            if id == 1 { 250_001 } else { 100 },
        );
        pn_sched_latency_copy(id + 1, start, start, 0);
        extern "C" fn replay(frame: u64) -> u64 {
            (frame * 16 + 6) * MS
        }
        pn_sched_latency_replay(id, replay);
        let report = pn_sched_latency_complete(id, false, MS, 0, gpu_ms);
        if id < 136 {
            assert!(report.is_null());
            continue;
        }
        assert!(!report.is_null());
        // SAFETY: read before the next report replaces this thread's buffer.
        let line = unsafe { CStr::from_ptr(report) }.to_str().unwrap();
        assert!(line.contains("gpu_age_frames=2/2/118"), "{line}");
        assert!(line.contains("gpu=6.000/6.000/60"));
        assert!(line.contains("timed=0 bypass=120"));
        assert!(line.contains("margin=1.000/1.000/119"));
        assert!(line.contains("earlier=2.000/2.000/120"));
        assert!(line.contains("copy_call=2.000/2.000/120"));
        assert!(line.contains("copy_gpu=1.000/1.000/120"));
        assert!(line.contains("gpu_gap=2.000/2.000/119"));
        assert!(line.contains("done_shown=3.000/3.000/119"));
        assert!(line.contains("draw_parts=240"));
        assert!(line.contains("draw_submit=4.000/4.000/120"));
        assert!(line.contains("submit_shown=5.000/5.000/120"));
        assert!(line.contains("overshoot=0.100/0.100/120"));
        assert!(line.contains("cap_acquire_1ms=120"));
    }
}
