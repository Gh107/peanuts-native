// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;

extern "C" fn gpu_ms(_: u64) -> f64 {
    6.0
}

#[test]
fn fixed_draw_time_with_variable_poll_phase() {
    const MS: u64 = 1_000_000;
    let p = 16 * MS;
    for id in 1..=300 {
        let now = id * p;
        if id > 2 {
            let old = id - 2;
            let copy = now - p + 2 * MS;
            pn_sched_latency_submit(old, copy, copy);
            pn_sched_latency_shown(old as u32, copy + MS);
            pn_sched_latency_complete(old, false, 0, 0, gpu_ms);
        }
        // A measure-only interval resets both predictors between runs.
        let target = if id <= 140 {
            pn_sched_latency_begin_v3(now, id, p)
        } else {
            pn_sched_latency_begin(now, id, p, id > 150)
        };
        match id {
            90..=140 => assert_eq!(target, now + 5_250_000),
            141..=150 => assert_eq!(target, 0),
            240..=300 => assert_eq!(target, now + 7 * MS),
            _ => {}
        }
        if target != 0 {
            pn_sched_latency_woke(now, target, target);
        }
        let start = now.max(target);
        pn_sched_latency_sample(start + if id % 2 == 0 { MS } else { 3 * MS });
        pn_sched_latency_draw(id, start + 4 * MS);
        pn_sched_latency_limit(start + 5 * MS, now + 2 * p, p);
        pn_sched_latency_reserve(id, now + p);
    }
}
