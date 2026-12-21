// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;

const MS: u64 = 1_000_000;
extern "C" fn gpu_ms(_: u64) -> f64 {
    9.0
}

#[test]
fn early_cpu_submission_uses_retired_gpu_copy_for_both_predictors() {
    let p = 16 * MS;
    for (base, v3) in [(0, true), (48, false)] {
        let mut shifts = 0;
        for n in 1..=48 {
            let id = base + n;
            let now = id * p;
            // The presenter queues the previous copy before GPU work completes.
            if id > 1 {
                pn_sched_latency_submit(id - 1, now + MS, now + MS);
                pn_sched_latency_present(id - 1, 0, 0, false, true);
                if n > 20 {
                    let begin = now - 4 * p + 25 * MS;
                    pn_sched_latency_copy(id - 4, begin, begin + MS, 1000);
                }
                pn_sched_latency_complete(id - 1, false, 0, 0, gpu_ms);
            }
            let start = now + 2 * MS;
            let target = if v3 {
                pn_sched_latency_begin_v3(start, id, p)
            } else {
                pn_sched_latency_begin(start, id, p, true)
            };
            if (8..=20).contains(&n) {
                assert_eq!(target, 0);
            }
            if target != 0 {
                assert!(target > start && target <= start + 2 * MS);
                pn_sched_latency_woke(start, target, target);
                shifts += 1;
            }
            let work = start.max(target);
            pn_sched_latency_sample(work + 8 * MS);
            pn_sched_latency_limit(work + 9 * MS, now + 2 * p, p);
            pn_sched_latency_draw(id, work + 11 * MS);
            pn_sched_latency_reserve(id, now + p);
        }
        assert!(shifts > 0, "v3={v3}");
    }
}
