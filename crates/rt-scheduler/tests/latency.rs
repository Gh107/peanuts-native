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

/// The scheduler keeps one history for the process, so each case below runs in a process of its own: true there. Elsewhere it
/// starts that process and checks it.
fn alone(case: &str) -> bool {
    if std::env::var_os("LATENCY_CASE").is_some() {
        return true;
    }
    let done = std::process::Command::new(std::env::current_exe().unwrap())
        .args([case, "--exact", "--nocapture"])
        .env("LATENCY_CASE", case)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&done.stdout);
    assert!(
        done.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&done.stderr)
    );
    false
}

mod all_inputs {
    use rt_scheduler::latency::*;
    use std::ffi::CStr;

    extern "C" fn gpu_ms(_: u64) -> f64 {
        4.0
    }

    #[test]
    fn inputs_follow_their_own_slot_and_first_matching_read() {
        if !super::alone("all_inputs::inputs_follow_their_own_slot_and_first_matching_read") {
            return;
        }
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
}

mod capped_latency {
    use rt_scheduler::latency::*;
    use std::ffi::CStr;

    extern "C" fn gpu_ms(_: u64) -> f64 {
        1.0
    }

    #[test]
    fn move_only_measured_limiter_slack_before_input() {
        if !super::alone("capped_latency::move_only_measured_limiter_slack_before_input") {
            return;
        }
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
}

mod compare_pacing {
    use rt_scheduler::latency::*;

    extern "C" fn gpu_ms(_: u64) -> f64 {
        6.0
    }

    #[test]
    fn fixed_draw_time_with_variable_poll_phase() {
        if !super::alone("compare_pacing::fixed_draw_time_with_variable_poll_phase") {
            return;
        }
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
}

mod early_present {
    use rt_scheduler::latency::*;
    use std::ffi::CStr;

    extern "C" fn gpu_ms(_: u64) -> f64 {
        6.0
    }

    #[test]
    fn advance_only_observed_slack_and_report_queue_wait_separately() {
        if !super::alone(
            "early_present::advance_only_observed_slack_and_report_queue_wait_separately",
        ) {
            return;
        }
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
}

mod feedback {
    use rt_scheduler::latency::*;
    use std::ffi::CStr;

    extern "C" fn gpu_ms(frame: u64) -> f64 {
        if frame % 2 == 0 { 6.0 } else { -1.0 }
    }

    #[test]
    fn only_v7_bypasses_automatic_wait_for_queued_gpu_work() {
        if !super::alone("feedback::only_v7_bypasses_automatic_wait_for_queued_gpu_work") {
            return;
        }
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
        if !super::alone("feedback::use_latest_retired_timing_while_display_reports_lag") {
            return;
        }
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
            pn_sched_latency_replay(id, |frame| replay(frame));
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
}

mod policy {
    use rt_scheduler::latency::*;

    #[test]
    fn comparison_tracks_reservation_and_protects_local_play() {
        if !super::alone("policy::comparison_tracks_reservation_and_protects_local_play") {
            return;
        }
        assert_eq!(pn_sched_latency_configure(12, false, 0), 1);
        assert_eq!(pn_sched_latency_configure(12, true, 18), 12);
        let mut seen = std::collections::BTreeSet::new();
        for id in (3601..20881).step_by(360) {
            let t = pn_sched_latency_selection(12, id, false);
            seen.insert((t.mode, t.predictor));
            pn_sched_latency_reserve(id - 1, id);
            assert_eq!(
                pn_sched_latency_wait_ticket(id, false) != 0,
                matches!(t.mode, 5 | 6 | 9 | 10)
            );
            assert_eq!(pn_sched_latency_wait_ticket(id, true), 0);
            assert!(!pn_sched_latency_skip_wait(
                id, -1, false, false, true, 1, 1
            ));
            pn_sched_latency_reserve(id + 359, id);
            assert_eq!(
                pn_sched_latency_skip_wait(id, -1, false, false, false, 1, 1),
                t.mode >= 7
            );
        }
        assert_eq!(seen.len(), 24);
        for mode in 13..=26 {
            pn_sched_latency_configure(mode, true, 18);
            let flags = 1 + (mode - 13) % 7;
            assert_eq!(
                pn_sched_latency_wait_ticket(1, false),
                u64::from(flags & 2 != 0)
            );
            assert_eq!(
                pn_sched_latency_skip_wait(1, -1, false, false, false, 1, 1),
                flags & 4 != 0
            );
        }
    }

    #[test]
    fn gpu_clock_wrap_and_stale_samples() {
        if !super::alone("policy::gpu_clock_wrap_and_stale_samples") {
            return;
        }
        let convert = pn_sched_latency_timestamp;
        assert_eq!(convert(2, 254, 255, 100, 2.0), 108);
        assert_eq!(convert(254, 2, 255, 100, 2.0), 92);
        assert_eq!(convert(1, 2, 255, 1, 2.0), 0);
        assert_eq!(convert(1, 2, 255, 100, f64::NAN), 0);
        assert_eq!(convert(1_000_000_002, 1, u64::MAX, 3_000_000_000, 1.0), 0);
    }
}

mod selection {
    use rt_scheduler::latency::*;
    use std::collections::BTreeMap;

    #[test]
    fn every_comparison_balances_lagged_reports() {
        if !super::alone("selection::every_comparison_balances_lagged_reports") {
            return;
        }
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
                    (a.mask ^ last.mask).count_ones() + u32::from(a.predictor != last.predictor)
                        <= 1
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
        if !super::alone("selection::live_policy_path_acts_and_reports_by_original_window") {
            return;
        }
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
            pn_sched_latency_input(start + MS, 1, 1, false);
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
            assert!(line.len() < 3700);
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
}

mod poll_latency {
    use rt_scheduler::latency::*;
    use std::ffi::CStr;

    extern "C" fn gpu_ms(_: u64) -> f64 {
        6.0
    }

    // The copy for ticket n completes after the acquire for n+1. Vary only
    // first-poll and replay timing, keeping the same CPU work and limiter.
    #[test]
    fn late_replay_consumes_the_cpu_limiters_spare_time() {
        if !super::alone("poll_latency::late_replay_consumes_the_cpu_limiters_spare_time") {
            return;
        }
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
}

mod synthetic_latency {
    use rt_scheduler::latency::*;
    use std::ffi::CStr;

    #[test]
    fn reverse_pass_reports_the_displayed_ticket() {
        if !super::alone("synthetic_latency::reverse_pass_reports_the_displayed_ticket") {
            return;
        }
        extern "C" fn gpu(_: u64) -> f64 {
            2.0
        }
        assert_eq!(pn_sched_latency_configure(12, false, 5), 1);
        pn_sched_latency_benchmark(0);
        assert_eq!(pn_sched_latency_configure(12, true, 5), 12);
        let mut windows = 0;
        for id in 1..=4816 {
            let scene = pn_sched_latency_benchmark((id - 1) as u32);
            let frame = (id - 1) % 600;
            assert_eq!(scene.draws == 64, (240..360).contains(&frame));
            let now = id * 16_666_667;
            pn_sched_latency_acquire(now, id, 16_666_667, false, 0, 0, false, false);
            pn_sched_latency_sample(now + 1);
            pn_sched_latency_draw(id, now + 2);
            pn_sched_latency_reserve(id, now + 3);
            let bypass = pn_sched_latency_skip_wait(id, -1, false, false, false, 1, 1);
            assert_eq!(bypass, matches!((id - 1) / 600, 1 | 2 | 5 | 6));
            pn_sched_latency_submit(id, now + 4, now + 5);
            pn_sched_latency_present(id, 0, 1, false, bypass);
            pn_sched_latency_shown(id as u32, now + 10_000_001);
            let report = pn_sched_latency_complete(id, false, 0, 0, gpu);
            if report.is_null() {
                continue;
            }
            // SAFETY: the thread-local report is valid until the next completed window.
            let line = unsafe { CStr::from_ptr(report) }.to_str().unwrap();
            let expected = [1, 7, 23, 2, 2, 23, 7, 1][windows / 5];
            assert!(
                line.starts_with(&format!(
                    "mode={expected} driver=5 end={} ",
                    (windows + 1) * 120
                )),
                "{line}"
            );
            assert!(line.contains("sample_shown=10.000/10.000/120"));
            assert!(line.contains("sched=197 "));
            windows += 1;
        }
        assert_eq!(windows, 40);
    }
}

mod v7_prediction {
    use rt_scheduler::latency::*;

    const MS: u64 = 1_000_000;
    extern "C" fn gpu_ms(_: u64) -> f64 {
        9.0
    }

    #[test]
    fn early_cpu_submission_uses_retired_gpu_copy_for_both_predictors() {
        if !super::alone(
            "v7_prediction::early_cpu_submission_uses_retired_gpu_copy_for_both_predictors",
        ) {
            return;
        }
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
}

mod host_hooks {
    use rt_scheduler::latency_host::*;
    use std::ffi::{CStr, c_void};
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    const MS: u64 = 1_000_000;

    extern "C" fn gpu_ms(_: u64) -> f64 {
        1.0
    }
    extern "C" fn replay_end(_: u64) -> u64 {
        0
    }
    fn device() -> PnLatencyDevice {
        PnLatencyDevice {
            instance: null_mut(),
            physical: null_mut(),
            device: null_mut(),
            instance_proc: null(),
            device_proc: null(),
            family: 0,
            clock: 0,
            tick_ns: 0.0,
        }
    }
    fn frame(id: u64, tickets: &[u64; 4]) -> u64 {
        // SAFETY: four tickets.
        unsafe { pn_sched_latency_frame(id, 16 * MS, 0, false, tickets.as_ptr()) }
    }

    #[repr(C)]
    struct Past(u32, u64, u64, u64, u64);

    fn present(id: u64) -> Option<String> {
        pn_sched_latency_taken(id);
        pn_sched_latency_generating(false);
        pn_sched_latency_retire((id % 3) as u32);
        // SAFETY: without a driver no command is recorded.
        unsafe {
            pn_sched_latency_copy_begin(null_mut(), (id % 3) as u32, id, false);
            pn_sched_latency_copy_end(null_mut());
        }
        pn_sched_latency_timed(true);
        pn_sched_latency_presented(true, MS, 2, 3);
        let past = Past(id as u32, 0, u64::MAX / 2, 1, 1);
        // SAFETY: one timing.
        unsafe { pn_sched_latency_past((&raw const past).cast::<c_void>(), 1) };
        let line = pn_sched_latency_finish(id, false, 0, 0, gpu_ms, replay_end);
        // SAFETY: a report is a C string until the next call.
        (!line.is_null()).then(|| unsafe { CStr::from_ptr(line) }.to_str().unwrap().to_owned())
    }

    #[test]
    fn hooks() {
        if !super::alone("host_hooks::hooks") {
            return;
        }
        // Off: nothing waits, nothing changes
        assert!(!pn_sched_latency_on());
        assert_eq!(frame(1, &[9; 4]), 0);
        pn_sched_latency_defer(true);
        assert_eq!(pn_sched_latency_cap(10, 30, 16, 20, false), 20);
        assert_eq!(pn_sched_latency_deferred(), 0);
        assert_eq!(pn_sched_latency_part(1, 5), u64::MAX);
        assert!(!pn_sched_latency_gpu_wait(1, -1, false, false, 1, 1));
        assert!(present(1).is_none());

        // An unsupported driver only measures; mode 5 is the queue limit
        // SAFETY: no handle is used without the driver's functions.
        assert_eq!(unsafe { pn_sched_latency_setup(5, false, 0, device()) }, 1);
        assert_eq!(unsafe { pn_sched_latency_setup(5, true, 18, device()) }, 5);

        // A ticket no present thread reserved is never waited for
        assert_eq!(frame(1, &[4; 4]), 0);
        // The queue limit waits until the presenter took the window's last ticket
        pn_sched_latency_reserved(1);
        let taker = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            pn_sched_latency_taken(1);
        });
        let waited = frame(2, &[0, 1, 0, 0]);
        taker.join().unwrap();
        assert!(waited >= 10 * MS, "{waited}");
        // Frame generation ends such a wait
        pn_sched_latency_reserved(2);
        let taker = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            pn_sched_latency_generating(true);
        });
        assert!(frame(3, &[2, 0, 0, 0]) >= 10 * MS);
        taker.join().unwrap();
        assert_eq!(frame(3, &[2, 0, 0, 0]), 0);

        // A part names its frame only while it added draws
        assert_eq!(pn_sched_latency_part(7, 10), 7);
        assert_eq!(pn_sched_latency_part(8, 10), u64::MAX);
        assert_eq!(pn_sched_latency_part(8, 11), 8);

        // Without permission the limiter keeps its whole wait
        pn_sched_latency_defer(false);
        assert_eq!(
            pn_sched_latency_cap(MS, 32 * MS, 16 * MS, 16 * MS, false),
            16 * MS
        );
        assert_eq!(pn_sched_latency_deferred(), 0);

        // A full window of frames, with one press each second frame from two sources and one read
        // SAFETY: as above.
        assert_eq!(unsafe { pn_sched_latency_setup(7, true, 18, device()) }, 7);
        pn_sched_latency_generating(false);
        let mut report = None;
        for id in 3..=256 {
            frame(id, &[0; 4]);
            pn_sched_latency_pad(0, id % 2, 0);
            pn_sched_latency_pad(PN_LATENCY_KEYBOARD, 0, 0);
            pn_sched_latency_read(1, PN_LATENCY_PAD);
            pn_sched_latency_drawn(id);
            pn_sched_latency_reserved(id);
            assert!(pn_sched_latency_gpu_wait(id, -1, false, false, 1, 1));
            assert!(!pn_sched_latency_gpu_wait(id, 1, false, false, 1, 1));
            report = present(id).or(report);
        }
        let report = report.expect("a report");
        assert!(report.starts_with("mode=7 driver=18 end=240 "), "{report}");
        for (name, n) in [
            ("press_poll", 60),
            ("release_poll", 60),
            ("present_lock", 120),
        ] {
            let value = report
                .split(' ')
                .find_map(|w| w.strip_prefix(&format!("{name}=")))
                .unwrap();
            assert!(value.ends_with(&format!("/{n}")), "{name} {report}");
        }
        assert!(report.contains(" timed=120 "), "{report}");
    }
}
