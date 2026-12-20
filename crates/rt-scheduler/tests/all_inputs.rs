// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;
use std::ffi::CStr;

extern "C" fn gpu_ms(_: u64) -> f64 {
    4.0
}

#[test]
fn inputs_follow_their_own_slot_and_first_matching_read() {
    const MS: u64 = 1_000_000;
    let p = 16 * MS;
    for id in 1..=136 {
        let start = id * p;
        // A pre-acquire sensor read makes a subsequent delay unsafe.
        pn_sched_latency_input(start - MS, 2, 4, true);
        assert_eq!(pn_sched_latency_begin(start, id, p, true), 0);
        if id == 1 {
            // Two edges between reads and a newer stick update on pad two.
            pn_sched_latency_input(start, 2, 3, false);
            pn_sched_latency_input(start + MS, 2, 18, false);
            pn_sched_latency_input(start + MS, 1, 8, false);
            pn_sched_latency_input(start + MS, 2, 4, false);
        }
        pn_sched_latency_sample(start + 2 * MS);
        pn_sched_latency_input(start + 3 * MS, 2, 19, true);
        pn_sched_latency_input(start + 4 * MS, 1, 8, true);
        pn_sched_latency_input(start + 5 * MS, 2, 4, true);
        pn_sched_latency_reserve(id, start + 6 * MS);
        pn_sched_latency_submit(id, start + 7 * MS, start + 8 * MS);
        pn_sched_latency_shown(id as u32, start + 12 * MS);
        let line = pn_sched_latency_complete(id, false, 0, 0, gpu_ms);
        if id == 136 {
            assert!(!line.is_null());
            // SAFETY: report stays valid until the next call on this thread.
            let report = unsafe { CStr::from_ptr(line) }.to_str().unwrap();
            for expected in [
                "press_poll=3.000/3.000/1 ",
                "release_poll=2.000/2.000/1 ",
                "stick_shown=11.000/11.000/1 ",
                "touch_poll=3.000/3.000/1 ",
                "motion_poll=4.000/4.000/1 ",
                "input_shown=13.000/13.000/120 ",
                "sample_shown=10.000/10.000/120 ",
                "poll_shown=10.000/10.000/120 ",
                "read=120 ",
            ] {
                assert!(report.contains(expected), "{expected} in {report}");
            }
        }
    }
}
