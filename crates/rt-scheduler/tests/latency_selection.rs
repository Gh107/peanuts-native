// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;
use std::collections::BTreeMap;

#[test]
fn every_comparison_balances_lagged_reports() {
    for (mode, n) in [(11, 8), (12, 24), (27, 9), (28, 192)] {
        let select = |t| pn_sched_latency_selection(mode, t, false);
        let mut counts = BTreeMap::new();
        let end = 3600 + 720 * n;
        assert_eq!(select(3600).block, 0);
        for id in 3601..=end {
            let a = select(id);
            let reverse = select(3601 + end - id);
            assert_eq!(a, pn_sched_latency_selection(mode, id + 16, true));
            assert_eq!((a.mask, a.predictor), (reverse.mask, reverse.predictor));
            assert_eq!(a.keep, (id - 3601) % 360 >= 120);
            let last = select(id - 1);
            assert!(
                (a.mask ^ last.mask).count_ones() + u32::from(a.predictor != last.predictor) <= 1
            );
            if a.keep {
                *counts.entry((a.mask, a.predictor)).or_insert(0) += 1;
            }
        }
        assert_eq!(counts.len() as u64, n);
        assert!(counts.values().all(|&c| c == 480));
        assert_eq!(select(end + 1).block, 2 * n + 1);
        if mode == 27 {
            assert!(
                counts
                    .keys()
                    .all(|&(m, p)| p == 0 && (m == 0 || m & 7 == 4))
            );
        }
    }
    for id in 0..=255 {
        let s = pn_sched_latency_selection(id, 1, false);
        match id {
            0 | 197..=255 => assert_eq!(s.mode, 0),
            1..=10 => assert_eq!(s.mode, id),
            11 | 12 | 27 | 28 => assert_eq!(s.mode, 1),
            29..=196 => assert_eq!(
                (s.mask, s.predictor),
                (8 + (id - 29) % 56, [0, 3, 4][((id - 29) / 56) as usize])
            ),
            _ => assert!(s.mode > 0 && s.mask < 8),
        }
    }
}

extern "C" fn gpu(_: u64) -> f64 {
    1.0
}

#[test]
fn live_policy_path_acts_and_reports_by_original_window() {
    const MS: u64 = 1_000_000;
    let p = 16 * MS;
    for id in 1..=376 {
        let now = id * p;
        let mask = match id {
            1..=120 => 8,
            121..=240 => 16,
            _ => 32,
        };
        if id > 2 {
            pn_sched_latency_shown((id - 2) as u32, now - 8 * MS);
        }
        let tight = pn_sched_latency_tight(now, p, mask, 0);
        if id % 40 == 0 {
            pn_sched_latency_sample(now);
        }
        let target = pn_sched_latency_start(now, id, p, 0, mask, 8 * MS, tight);
        if id % 40 == 0 {
            assert_eq!(target, 0);
        }
        assert!(target <= now + p / 4);
        if target > 0 {
            pn_sched_latency_woke(now, target, target);
        }
        let start = target.max(now);
        pn_sched_latency_event(start + MS, 1, 1, false, start);
        pn_sched_latency_sample(start + 2 * MS);
        pn_sched_latency_draw(id, start + 3 * MS);
        pn_sched_latency_limit(start + 5 * MS, now + 2 * p, p);
        pn_sched_latency_reserve(id, now + p);
        pn_sched_latency_submit(id, now + p, now + p);
        pn_sched_latency_copy(id, now + p, now + p + MS, 100);
        let ptr = pn_sched_latency_complete(id, false, 0, 0, gpu);
        if ptr.is_null() {
            continue;
        }
        let line = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str().unwrap();
        assert!(line.len() < 3700 && line.contains("event_host=1.000/1.000/120"));
        let key = match id {
            136 => "v8_shift=",
            256 => "v9_shift=",
            376 => "v10_tight=",
            _ => panic!(),
        };
        assert!(
            line.split_once(key)
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u32>()
                .unwrap()
                > 0,
            "{line}"
        );
    }
}
