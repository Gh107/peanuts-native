// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;
use std::ffi::CStr;

extern "C" fn gpu_ms(_: u64) -> f64 {
    6.0
}

#[test]
fn advance_only_observed_slack_and_report_queue_wait_separately() {
    const MS: u64 = 1_000_000;
    const P: u64 = 16 * MS;
    for id in 1..=136 {
        let start = id * P;
        let deadline = start + P;
        assert_eq!(pn_sched_latency_begin(start, id, P, false), 0);
        if id % 2 == 0 {
            pn_sched_latency_queue_wait(2 * MS);
        }
        if id != 9 {
            pn_sched_latency_sample(start + MS);
        }
        let slack = if id == 8 { MS / 2 } else { 8 * MS };
        pn_sched_latency_limit(deadline - slack, deadline + P, P);
        let advance = pn_sched_latency_advance();
        match id {
            1 | 9 | 11 | 13 => assert_eq!(advance, 0),
            2..=5 => assert_eq!(advance, (id - 1) * MS),
            8 => assert_eq!(advance, slack),
            _ => assert!(advance > 0 && advance <= P / 4),
        }
        let enqueue = deadline - advance;
        pn_sched_latency_reserve(id, enqueue);
        // Simulate one failed submission and one frame with generation active.
        if id != 12 {
            pn_sched_latency_submit(id, enqueue + MS, enqueue + 2 * MS);
        }
        let line = pn_sched_latency_complete(id, id == 10, 0, 0, gpu_ms);
        if id == 136 {
            assert!(!line.is_null());
            // SAFETY: no later report has replaced the thread-local buffer.
            let line = unsafe { CStr::from_ptr(line) }.to_str().unwrap();
            assert!(line.contains("queue_wait=2.000/2.000/59"), "{line}");
            assert!(line.contains("cap_lead=4.000/4.000/115"), "{line}");
            assert!(line.contains("early=116"), "{line}");
            assert!(
                line.contains(" off=120 "),
                "V5 must preserve predictor decisions: {line}"
            );
        }
    }
}
