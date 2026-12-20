// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;
use std::ffi::CStr;

extern "C" fn gpu_ms(_: u64) -> f64 {
    1.0
}

// Separate test binary because the exported interface owns one process-wide history.
#[test]
fn move_only_measured_limiter_slack_before_input() {
    let mut id = 0;
    let mut now = 1_000_000_000;
    let mut reports = String::new();
    for hz in [60, 30, 90, 120, 60] {
        let p = 1_000_000_000 / hz;
        let mut saved = 0;
        for n in 0..150 {
            id += 1;
            let deadline = now + p;
            let early = n == 80;
            if early {
                pn_sched_latency_sample(now);
            }
            let target = pn_sched_latency_begin(now, id, p, n < 130);
            if n < 8 || early || n == 100 || n >= 111 {
                assert_eq!(target, 0, "hz={hz} n={n}");
            }
            let start = now.max(target);
            if target != 0 {
                pn_sched_latency_woke(now, target, target);
            }
            if !early {
                pn_sched_latency_sample(start + p / 20);
            }
            pn_sched_latency_draw(id, start + p / 4);
            pn_sched_latency_draw(id, start + p / 2);
            pn_sched_latency_sample(start + p / 3);
            // Stable CPU work, then saturation, then measure only.
            let cost = if (110..130).contains(&n) {
                p
            } else {
                p * 3 / 5
            };
            let arrived = start + cost;
            if n < 110 {
                assert!(arrived <= deadline);
                saved += start - now;
            }
            pn_sched_latency_limit(arrived, deadline + p, p);
            let handoff = deadline.max(arrived);
            pn_sched_latency_reserve(id, handoff);
            pn_sched_latency_submit(id, handoff, handoff);
            // One missed display deadline followed by a normal interval.
            pn_sched_latency_shown(id as u32, handoff + if n == 99 { p } else { 0 });
            let line = pn_sched_latency_complete(id, false, 0, 0, gpu_ms);
            if !line.is_null() {
                // SAFETY: consume the report on this thread before the next call.
                reports.push_str(unsafe { CStr::from_ptr(line) }.to_str().unwrap());
            }
            now = deadline;
        }
        assert!(saved > 20 * p);
        println!(
            "{hz} Hz, simulated mean sample age reduction over 110 frames: {:.2} ms",
            saved as f64 / 110e6
        );
    }
    assert!(reports.contains("cap_slack="));
    assert!(reports.contains("pre_cap="));
    assert!(reports.contains("read=1"));
    assert!(reports.contains("shift="));
    assert!(reports.contains("poll_draw=3.333/3.333/120"));
    assert!(reports.contains("poll_shown="));
}
