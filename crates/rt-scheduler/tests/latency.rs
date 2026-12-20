// SPDX-License-Identifier: GPL-3.0-only
use rt_scheduler::latency::*;
use rt_scheduler::{PnLatency, PnLatencyInput};
use std::ffi::CStr;

fn sample(p: u64) -> PnLatencyInput {
    PnLatencyInput {
        now_ns: 1_000_000_000,
        period_ns: p,
        previous_start_ns: 1_000_000_000 - p / 3,
        production_ns: p / 4,
        gpu_ns: p / 3,
        returned_ns: 1_000_000_000 - p / 8,
        pending: 1,
        missed: false,
    }
}

fn warm(i: PnLatencyInput) -> PnLatency {
    let mut s = PnLatency::default();
    for _ in 0..8 {
        assert_eq!(s.step(i), 0);
    }
    s
}

#[test]
fn overlapping_work_and_existing_waits_bound_the_delay() {
    for hz in [30, 40, 60, 90, 120, 144, 165] {
        let p = 1_000_000_000 / hz;
        let i = sample(p);
        let mut s = warm(i);
        let at = s.step(i);
        assert_eq!(at, i.returned_ns + p - i.gpu_ns - s.guard_ns);
        assert!(at > i.now_ns);
        assert!(at <= i.previous_start_ns + p);
        let deep = s.step(PnLatencyInput { pending: 9, ..i });
        assert!(deep >= at && deep <= i.previous_start_ns + p);
        assert_eq!(
            s.step(PnLatencyInput {
                now_ns: i.previous_start_ns + p,
                ..i
            }),
            0
        );
    }
}

#[test]
fn no_wait_when_caught_up_or_timing_is_stale() {
    let i = sample(16_666_667);
    for bad in [
        PnLatencyInput { pending: 0, ..i },
        PnLatencyInput {
            returned_ns: 0,
            ..i
        },
        PnLatencyInput {
            returned_ns: i.now_ns + 1,
            ..i
        },
        PnLatencyInput {
            returned_ns: 1,
            ..i
        },
        PnLatencyInput { period_ns: 0, ..i },
        PnLatencyInput {
            period_ns: i.period_ns / 2,
            ..i
        },
        PnLatencyInput {
            previous_start_ns: 1,
            ..i
        },
        PnLatencyInput {
            previous_start_ns: i.now_ns + 1,
            ..i
        },
        PnLatencyInput {
            production_ns: 0,
            ..i
        },
    ] {
        assert_eq!(warm(i).step(bad), 0);
    }
}

#[test]
fn overload_and_misses_back_off_then_recover() {
    let i = sample(8_333_333);
    for bad in [
        PnLatencyInput { missed: true, ..i },
        PnLatencyInput {
            gpu_ns: u64::MAX,
            ..i
        },
        PnLatencyInput {
            production_ns: i.period_ns,
            ..i
        },
    ] {
        let mut s = warm(i);
        assert_eq!(s.step(bad), 0);
        for _ in 0..7 {
            assert_eq!(s.step(i), 0);
        }
        assert!((0..64).any(|_| s.step(i) > i.now_ns));
    }
}

// Model a double-buffered producer whose prior handoff returns every panel tick.
// Compare sample age and missed handoffs for the same changing workload.
#[test]
fn fifo_simulation_preserves_deadlines_and_shortens_sample_age() {
    for hz in [60, 90, 120, 144] {
        let p = 1_000_000_000 / hz;
        let mut s = PnLatency::default();
        let mut previous_start = 0;
        let mut work = 0;
        let mut saved = 0;
        for n in 1..=600 {
            let now = n * p;
            let i = PnLatencyInput {
                now_ns: now,
                period_ns: p,
                previous_start_ns: previous_start,
                production_ns: work,
                gpu_ns: p / 4,
                returned_ns: now,
                pending: 1,
                missed: false,
            };
            let start = s.step(i).max(now);
            work = p / 5 + n % 7 * (p / 200);
            assert!(start + work <= now + p);
            saved += start - now;
            previous_start = start;
        }
        assert!(saved > 300 * p);
    }
}

#[test]
fn benchmark_schedule_preserves_first_frame_and_repeats_bursts() {
    for frame in 0..616 {
        assert!((1..=PN_LATENCY_MAX_DRAWS).contains(&pn_sched_latency_scene(frame).draws));
    }
    for (frame, draws, instances) in [
        (0, 1, 1),
        (239, 1, 1),
        (240, 64, 1),
        (359, 64, 1),
        (360, 1, 64),
        (479, 1, 64),
        (480, 1, 128),
        (481, 1, 1),
        (495, 1, 128),
        (600, 1, 1),
    ] {
        let scene = pn_sched_latency_scene(frame);
        assert_eq!((scene.draws, scene.instances), (draws, instances));
        assert_eq!(scene.green, frame / 30 % 2 == 1);
    }
}

#[test]
fn ticket_history_tracks_delayed_feedback_and_never_invents_display_times() {
    extern "C" fn gpu_ms(_: u64) -> f64 {
        2.0
    }
    let mut windows = Vec::new();
    let p = 16_666_667;
    let mut slept = 0;
    for id in 1..=616u64 {
        let now = id * p;
        if id > 1 {
            let prior = id - 1;
            let submit = (id - 1) * p + 4_000_000;
            pn_sched_latency_submit(prior, submit, now);
            pn_sched_latency_shown(0, now);
            if prior > 256 {
                pn_sched_latency_shown((prior - 256) as u32, now);
            }
            if !(241..=360).contains(&prior) {
                pn_sched_latency_shown(prior as u32, submit + 8_000_000);
            }
            let line = pn_sched_latency_complete(prior, prior == 500, 0, 0, gpu_ms);
            if !line.is_null() {
                // SAFETY: consumed on the producer thread before any other report.
                windows.push(unsafe { CStr::from_ptr(line) }.to_str().unwrap().to_owned());
            }
        }
        if id == 501 {
            pn_sched_latency_sample(now);
        }
        assert_eq!(pn_sched_latency_begin(now, id, p, true), 0); // no backlog
        assert_eq!(pn_sched_latency_begin(now + 1, id, p, true), 0);
        pn_sched_latency_sample(now);
        pn_sched_latency_reserve(id, now + 2_000_000);
    }
    pn_sched_latency_submit(616, 616 * p + 4_000_000, 617 * p);
    let last = pn_sched_latency_complete(616, false, 0, 0, gpu_ms);
    assert!(!last.is_null());
    // SAFETY: the returned line is valid through the next report on this thread.
    windows.push(unsafe { CStr::from_ptr(last) }.to_str().unwrap().to_owned());
    assert_eq!(windows.len(), 5);
    for (i, window) in windows.iter().enumerate() {
        assert!(window.contains("sample_submit=4.000/4.000/120"));
        assert!(window.contains("gpu=2.000/2.000/120"));
        if i == 2 {
            assert!(window.contains("sample_shown=-1.000/-1.000/0"));
        } else {
            assert!(window.contains("sample_shown=12.000/12.000/120"));
        }
    }
    // Now leave one ticket pending at every acquire and let the controller run.
    for id in 617..=680u64 {
        let now = id * p;
        if id > 618 {
            pn_sched_latency_submit(id - 2, now - 1, now);
            pn_sched_latency_complete(id - 2, id == 649, 0, 0, gpu_ms);
        }
        if id == 660 {
            pn_sched_latency_sample(now);
        }
        let target = pn_sched_latency_begin(now, id, p, true);
        if id == 660 || id == 650 {
            assert_eq!(target, 0);
        }
        if target > now {
            pn_sched_latency_woke(now, target, target);
            slept += 1;
        }
        pn_sched_latency_reserve(id, target.max(now) + 2_000_000);
    }
    assert!(slept > 0);
}
