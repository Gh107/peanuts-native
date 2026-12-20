// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;
use std::ffi::CStr;

extern "C" fn gpu_ms(_: u64) -> f64 {
    6.0
}

// The copy for ticket n completes after the acquire for n+1. Vary only
// first-poll and replay timing, keeping the same CPU work and limiter.
#[test]
fn late_replay_consumes_the_cpu_limiters_spare_time() {
    const MS: u64 = 1_000_000;
    let p = 16 * MS;
    let mut reports = Vec::new();
    for id in 1..=496 {
        let now = id * p;
        if id > 2 {
            let old = id - 2;
            let copy = now - p + 2 * MS;
            pn_sched_latency_submit(old, copy, copy);
            pn_sched_latency_shown(old as u32, copy + MS);
            let line = pn_sched_latency_complete(old, false, 0, 0, gpu_ms);
            if !line.is_null() {
                // SAFETY: the thread-local string lasts until the next report.
                reports.push(unsafe { CStr::from_ptr(line) }.to_str().unwrap().to_owned());
            }
        }
        let target = pn_sched_latency_begin(now, id, p, true);
        match id {
            // 18 ms to copy less 4 ms to draw, 6 ms GPU and 1 ms guard.
            60..=120 => assert_eq!(target, now + 7 * MS),
            123..=240 | 243..=360 => assert_eq!(target, 0),
            430..=480 => assert!(target > now),
            _ => {}
        }
        if target != 0 {
            pn_sched_latency_woke(now, target, target);
        }
        let start = now.max(target);
        pn_sched_latency_sample(start + MS);
        pn_sched_latency_sample(start + 2 * MS);
        pn_sched_latency_limit(start + 5 * MS, now + 2 * p, p);
        pn_sched_latency_reserve(id, now + p);
        if (121..=240).contains(&id) {
            // Replay lags until after the ticket has already been reserved.
            pn_sched_latency_draw(id, now + p + MS);
        } else if !(241..=360).contains(&id) {
            pn_sched_latency_draw(id, start + 4 * MS);
        }
    }
    assert!(reports[0].contains("poll_draw=3.000/3.000/120"));
    assert!(reports[0].contains("poll_submit=10.000/"));
    assert!(reports[0].contains("sample_submit=9.000/"));
    assert!(reports[1].contains("render_busy=118"));
    assert!(reports[2].contains("untracked=118"));
    assert!(reports[2].contains("poll_draw=-1.000/-1.000/0"));
}
