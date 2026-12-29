// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The runtime's thread and clock decisions against the cases the C code handles today.

use rt_scheduler::*;

fn held_update() -> PnAudioUpdateInput {
    PnAudioUpdateInput {
        effects: 3,
        wait_env: -1,
        updated: true,
        nothing_rendered_since: true,
        queue_cap: 4,
        ..Default::default()
    }
}

#[test]
fn update_passes_when_not_held_or_a_frame_came() {
    // no effects and DM_AUDREN_WAIT unset: never held
    assert_eq!(
        audio_update_step(&PnAudioUpdateInput {
            effects: 0,
            ..held_update()
        }),
        PnAudioUpdateStep::Pass
    );
    // the first update, or a frame rendered since the last one
    assert_eq!(
        audio_update_step(&PnAudioUpdateInput {
            updated: false,
            ..held_update()
        }),
        PnAudioUpdateStep::Pass
    );
    assert_eq!(
        audio_update_step(&PnAudioUpdateInput {
            nothing_rendered_since: false,
            ..held_update()
        }),
        PnAudioUpdateStep::Pass
    );
}

#[test]
fn holds_follow_effects_and_the_switch() {
    assert!(!audio_update_holds(0, -1));
    assert!(audio_update_holds(3, -1));
    assert!(audio_update_holds(-1, -1), "an unknown layout is held");
    assert!(
        audio_update_holds(0, 0) && audio_update_holds(0, 1),
        "DM_AUDREN_WAIT set in any way holds every renderer"
    );
}

#[test]
fn held_update_waits_for_the_frame_then_catches_up() {
    let mut i = held_update();
    assert_eq!(audio_update_step(&i), PnAudioUpdateStep::WaitForFrame);
    i.waited_for_frame = true; // no frame came within the wait
    assert_eq!(audio_update_step(&i), PnAudioUpdateStep::CatchUpQueued);
    // a frame came: the caller sees it rendered and passes
    i.nothing_rendered_since = false;
    assert_eq!(audio_update_step(&i), PnAudioUpdateStep::Pass);
}

#[test]
fn no_wait_when_switched_off_or_a_frame_is_queued() {
    assert_eq!(
        audio_update_step(&PnAudioUpdateInput {
            wait_env: 0,
            ..held_update()
        }),
        PnAudioUpdateStep::CatchUpQueued
    );
    // a queued catch-up frame: the render thread plays it, no wait for its own render
    assert_eq!(
        audio_update_step(&PnAudioUpdateInput {
            queue_len: 1,
            ..held_update()
        }),
        PnAudioUpdateStep::CatchUpQueued
    );
}

#[test]
fn full_queue_waits_for_room_then_drops() {
    let mut i = PnAudioUpdateInput {
        queue_len: 4,
        ..held_update()
    };
    assert_eq!(audio_update_step(&i), PnAudioUpdateStep::WaitForRoom);
    i.waited_for_room = true;
    assert_eq!(audio_update_step(&i), PnAudioUpdateStep::CatchUpDropped);
    i.queue_len = 3; // the render thread played one meanwhile
    assert_eq!(audio_update_step(&i), PnAudioUpdateStep::CatchUpQueued);
    i.queue_len = 0; // or all of them: no wait for a frame after the wait for room
    assert_eq!(audio_update_step(&i), PnAudioUpdateStep::CatchUpQueued);
}

#[test]
fn ffi_update_step_null_passes() {
    assert_eq!(
        unsafe { pn_sched_audio_update_step(std::ptr::null()) },
        PnAudioUpdateStep::Pass
    );
    let i = held_update();
    assert_eq!(
        unsafe { pn_sched_audio_update_step(&i) },
        PnAudioUpdateStep::WaitForFrame
    );
}

#[test]
fn boost_only_raises_and_restores_only_its_own_value() {
    assert_eq!(
        audio_update_boost(true, Some(-4)),
        Some(PN_AUDIO_RENDER_NICE)
    );
    assert_eq!(audio_update_boost(false, Some(-4)), None);
    assert_eq!(
        audio_update_boost(true, None),
        None,
        "priority unknown: left alone"
    );
    assert_eq!(audio_update_boost(true, Some(-16)), None);
    assert_eq!(
        audio_update_boost(true, Some(-19)),
        None,
        "already above the render thread"
    );
    assert!(audio_update_unboost(Some(-16)));
    assert!(
        !audio_update_unboost(Some(-4)),
        "changed meanwhile: not put back"
    );
    assert!(!audio_update_unboost(None));
    assert_eq!(pn_sched_audio_update_boost(true, true, -4), -16);
    assert_eq!(pn_sched_audio_update_boost(true, false, 0), -1000);
}

#[test]
fn depth_rises_fast_and_settles_slowly() {
    let mut d = PnAudioDepth::new(8, 16);
    assert_eq!(d.blocks, 8);
    assert_eq!(d.window(1), 8, "one or two underruns: no change");
    assert_eq!(d.window(PN_AUDIO_DEPTH_RAISE_AT), 12);
    assert_eq!(d.window(9), 16);
    assert_eq!(d.window(50), 16, "capped");
    assert_eq!(d.raises, 2);
    for _ in 0..PN_AUDIO_DEPTH_SETTLE_WINDOWS - 1 {
        assert_eq!(d.window(0), 16);
    }
    assert_eq!(d.window(0), 15, "one block off after the settle windows");
    // a single underrun resets the clean run
    for _ in 0..PN_AUDIO_DEPTH_SETTLE_WINDOWS - 1 {
        d.window(0);
    }
    d.window(1);
    for _ in 0..PN_AUDIO_DEPTH_SETTLE_WINDOWS - 1 {
        assert_eq!(d.window(0), 15);
    }
    // never below the minimum
    let mut d = PnAudioDepth::new(8, 16);
    for _ in 0..40 {
        d.window(0);
    }
    assert_eq!(d.blocks, 8);
    assert_eq!(d.lowers, 0);
    // a bad range is repaired
    let d = PnAudioDepth::new(0, 0);
    assert_eq!((d.min_blocks, d.max_blocks, d.blocks), (1, 1, 1));
}

#[test]
fn depth_ignores_the_startup_windows() {
    // the AYN Thor's runs: 3 underruns in the first window, none after it
    let mut d = PnAudioDepth::new(8, 16);
    for _ in 0..PN_AUDIO_DEPTH_STARTUP_WINDOWS {
        assert_eq!(
            d.window(PN_AUDIO_DEPTH_RAISE_AT),
            8,
            "the start's underruns do not raise it"
        );
    }
    assert_eq!(d.raises, 0);
    assert_eq!(
        PnAudioDepth::default().window(9),
        8,
        "a zeroed struct's first window too"
    );
    // nor does a clean start count as clean: settling needs its windows after the start
    let mut up = PnAudioDepth::new(8, 16);
    up.blocks = 12;
    up.window(0);
    assert_eq!(up.clean_windows, 0);
    for _ in 0..PN_AUDIO_DEPTH_SETTLE_WINDOWS - 1 {
        assert_eq!(up.window(0), 12);
    }
    assert_eq!(up.window(0), 11);
    // underruns after the start still raise it, and clean windows bring it back down to the minimum
    assert_eq!(d.window(PN_AUDIO_DEPTH_RAISE_AT), 12);
    for _ in 0..4 * PN_AUDIO_DEPTH_SETTLE_WINDOWS {
        d.window(0);
    }
    assert_eq!(d.blocks, 8);
    assert_eq!(d.lowers, 4);
}

#[test]
fn gap_stats_report_a_window_and_start_again() {
    let mut s = PnAudioGapStats::default();
    s.appended(1_000_000);
    for k in 0..4u64 {
        s.lock_wait(k * 1_000_000);
    }
    s.appended(6_000_000);
    s.appended(41_000_000); // 35 ms gap
    assert_eq!(s.report(5), None, "window not full yet");
    s.lock_wait(0);
    let r = s.report(5).expect("five frames counted");
    assert_eq!(r.frames, 5);
    assert!((r.gap_max_ms - 35.0).abs() < 1e-9);
    assert!((r.lock_mean_ms - 1.2).abs() < 1e-9);
    assert!((r.lock_max_ms - 3.0).abs() < 1e-9);
    // the next window starts from the last block, not from zero
    assert_eq!(s.frames, 0);
    s.appended(42_000_000);
    s.lock_wait(0);
    assert!((s.report(1).unwrap().gap_max_ms - 1.0).abs() < 1e-9);
    // nothing counted: no report even for a window of 0
    assert_eq!(PnAudioGapStats::default().report(0), None);
}

#[test]
fn conceal_fades_out_and_back_in() {
    let mut c = PnAudioConceal::default();
    let n = PN_AUDIO_CONCEAL_FRAMES as usize;
    // stereo: 2 frames of data, then a gap of n + 10 frames
    let mut buf = vec![0i16; (2 + n + 10) * 2];
    buf[..4].copy_from_slice(&[1000, -2000, 1440, -1440]);
    c.fill(&mut buf, 2, n + 10, 2);
    assert_eq!(
        &buf[..4],
        &[1000, -2000, 1440, -1440],
        "data before the first gap is untouched"
    );
    // the gap starts just below the last frame and falls monotonically to silence
    assert_eq!(buf[4], (1440 * (n as i32 - 1) / n as i32) as i16);
    let left: Vec<i16> = (0..n + 10).map(|f| buf[(2 + f) * 2]).collect();
    assert!(left.windows(2).all(|w| w[1] <= w[0]));
    assert!(
        left[n - 1..].iter().all(|&v| v == 0),
        "silent after the fade"
    );
    assert_eq!(c.ramp_in, PN_AUDIO_CONCEAL_FRAMES);
    // the data after the gap fades in, across two calls
    let mut a = vec![10000i16; 100 * 2];
    c.fill(&mut a, 100, 0, 2);
    assert_eq!(a[0], 0);
    assert!(
        a.chunks(2)
            .map(|f| f[0])
            .collect::<Vec<_>>()
            .windows(2)
            .all(|w| w[1] >= w[0])
    );
    let mut b = vec![10000i16; 100 * 2];
    c.fill(&mut b, 100, 0, 2);
    assert_eq!(
        b[0],
        (10000 * 100 / n as i32) as i16,
        "the ramp goes on where the last call stopped"
    );
    assert_eq!(b[(n - 100) * 2], 10000);
    assert_eq!(c.ramp_in, 0);
    assert_eq!(c.last, [10000, 10000, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn conceal_leaves_more_than_eight_channels_alone() {
    let mut c = PnAudioConceal::default();
    let mut buf = vec![7i16; 3 * 10];
    c.fill(&mut buf, 1, 2, 10);
    assert!(buf.iter().all(|&v| v == 7));
    assert_eq!(c, PnAudioConceal::default());
}

#[test]
fn conceal_ffi_matches() {
    let mut c1 = PnAudioConceal::default();
    let mut c2 = PnAudioConceal::default();
    let mut a: Vec<i16> = (0..40).map(|v| v as i16 * 300).collect();
    let mut b = a.clone();
    c1.fill(&mut a, 5, 15, 2);
    unsafe { pn_sched_audio_conceal_fill(&mut c2, b.as_mut_ptr(), 5, 15, 2) };
    assert_eq!(a, b);
    assert_eq!(c1, c2);
    unsafe { pn_sched_audio_conceal_fill(std::ptr::null_mut(), b.as_mut_ptr(), 5, 15, 2) };
    unsafe { pn_sched_audio_conceal_fill(&mut c2, std::ptr::null_mut(), 5, 15, 2) };
}

fn look(w: &mut PnWatchdog, now: u64, call: u64, present: u64) -> PnWatchdogAction {
    w.look(&PnWatchdogInput {
        now_ms: now,
        period_ms: 0,
        threshold_ms: 5000,
        hung: false,
        worst_call_age_ms: call,
        last_present_ms: present,
    })
}

#[test]
fn watchdog_scan_is_due_only_when_the_episode_can_advance() {
    let last = 2_000;
    for (now, period, due) in [
        (1_999, 1, false),
        (2_999, 0, false),
        (3_000, 0, true),
        (2_049, 50, false),
        (2_050, 50, true),
        (2_501, 50, true),
    ] {
        let mut wd = PnWatchdog {
            last_check_ms: last,
            stalled: true,
        };
        let tick = PnWatchdogInput {
            now_ms: now,
            period_ms: period,
            ..Default::default()
        };
        assert_eq!(pn_sched_watchdog_due(last, now, period), due);
        assert_eq!(wd.look(&tick) != PnWatchdogAction::Wait, due);
        assert_eq!(wd.last_check_ms, if due { now } else { last });
        assert_eq!(wd.stalled, !due);
    }
}

#[test]
fn watchdog_looks_once_a_period_and_dumps_once_per_stall() {
    let mut w = PnWatchdog::default();
    assert_eq!(look(&mut w, 1000, 0, 900), PnWatchdogAction::Quiet);
    assert_eq!(
        look(&mut w, 1500, 9000, 900),
        PnWatchdogAction::Wait,
        "within the period"
    );
    assert_eq!(look(&mut w, 2000, 5001, 1900), PnWatchdogAction::DumpCall);
    assert_eq!(
        look(&mut w, 3000, 6001, 1900),
        PnWatchdogAction::Quiet,
        "the same stall: no second dump"
    );
    assert_eq!(
        look(&mut w, 4000, 0, 3990),
        PnWatchdogAction::Quiet,
        "over: the episode ends"
    );
    assert!(!w.stalled);
    assert_eq!(
        look(&mut w, 10000, 0, 4000),
        PnWatchdogAction::DumpNoPresent,
        "no present for 6 s"
    );
    // no present yet since the watchdog came on: not a stall
    let mut w = PnWatchdog::default();
    assert_eq!(look(&mut w, 99000, 0, 0), PnWatchdogAction::Quiet);
}

#[test]
fn watchdog_off_or_hung_ends_the_episode() {
    let mut w = PnWatchdog {
        last_check_ms: 0,
        stalled: true,
    };
    let off = PnWatchdogInput {
        now_ms: 5000,
        threshold_ms: 0,
        worst_call_age_ms: 99999,
        ..Default::default()
    };
    assert_eq!(w.look(&off), PnWatchdogAction::Quiet);
    assert!(!w.stalled);
    let mut w = PnWatchdog {
        last_check_ms: 0,
        stalled: true,
    };
    let hung = PnWatchdogInput {
        now_ms: 5000,
        threshold_ms: 1000,
        hung: true,
        worst_call_age_ms: 99999,
        ..Default::default()
    };
    assert_eq!(w.look(&hung), PnWatchdogAction::Quiet);
    assert!(!w.stalled);
    // a test period
    let mut w = PnWatchdog::default();
    let t = PnWatchdogInput {
        now_ms: 300,
        period_ms: 300,
        threshold_ms: 300,
        worst_call_age_ms: 301,
        ..Default::default()
    };
    assert_eq!(w.look(&t), PnWatchdogAction::DumpCall);
    assert_eq!(watchdog_slice_ms(true, false), PN_WATCHDOG_FAST_SLICE_MS);
    assert_eq!(watchdog_slice_ms(false, true), PN_WATCHDOG_FAST_SLICE_MS);
    assert_eq!(watchdog_slice_ms(false, false), PN_WATCHDOG_IDLE_SLICE_MS);
    assert_eq!(
        unsafe { pn_sched_watchdog_look(std::ptr::null_mut(), &t) },
        PnWatchdogAction::Quiet
    );
}

#[test]
fn conceal_short_gap_mid_ramp_and_gap_after_gap() {
    let n = PN_AUDIO_CONCEAL_FRAMES as i32;
    let mut c = PnAudioConceal::default();
    // a short gap (10 frames, mono) fades only partly
    let mut a = vec![0i16; 1 + 10];
    a[0] = 14400;
    c.fill(&mut a, 1, 10, 1);
    assert_eq!(a[10], (14400 * (n - 10) / n) as i16);
    // data ending mid-ramp: `last` keeps the faded sample, the next gap fades out from it
    let mut b = vec![14400i16; 5 + 3];
    c.fill(&mut b, 5, 3, 1);
    let faded = (14400 * 4 / n) as i16; // the fifth frame of the ramp: k = 4
    assert_eq!(b[4], faded);
    assert_eq!(b[5], (faded as i32 * (n - 1) / n) as i16);
    // the gap goes on into the next call (no data between): the fade goes on from where it stopped
    let mut g = vec![123i16; 4];
    c.fill(&mut g, 0, 4, 1);
    for (f, &v) in g.iter().enumerate() {
        assert_eq!(v, (faded as i32 * (n - 1 - 3 - f as i32) / n) as i16);
    }
    assert_eq!(c.ramp_in, PN_AUDIO_CONCEAL_FRAMES);
    assert_eq!(c.out_pos, 7);
}

#[test]
fn conceal_fade_out_spans_short_callbacks() {
    // stereo callbacks of 96 frames, shorter than the 144-frame fade: one smooth fade over two calls, then silence
    let n = PN_AUDIO_CONCEAL_FRAMES as usize;
    let mut c = PnAudioConceal::default();
    let mut a = vec![20000i16; 96 * 2];
    c.fill(&mut a, 96, 0, 2);
    let mut left = Vec::new();
    for _ in 0..3 {
        let mut gap = vec![0i16; 96 * 2];
        c.fill(&mut gap, 0, 96, 2);
        left.extend(gap.chunks(2).map(|f| f[0]));
    }
    assert!(
        left.windows(2).all(|w| w[1] <= w[0]),
        "monotonic across the call boundaries"
    );
    assert_eq!(left[0], (20000 * (n as i32 - 1) / n as i32) as i16);
    assert_eq!(
        left[96],
        (20000 * (n as i32 - 1 - 96) / n as i32) as i16,
        "the second call goes on, no step to silence"
    );
    assert!(left[n - 1..].iter().all(|&v| v == 0));
    // data again: the fade-out position starts over
    let mut d = vec![20000i16; 4];
    c.fill(&mut d, 2, 0, 2);
    assert_eq!(c.out_pos, 0);
}

#[test]
fn conceal_writes_only_the_fade() {
    let mut c = PnAudioConceal {
        out_pos: PN_AUDIO_CONCEAL_FRAMES - 2,
        ..Default::default()
    };
    c.last[..2].copy_from_slice(&[1440, -2880]);
    let mut buf = [123i16; 18];
    c.fill(&mut buf, 0, 8, 2);
    assert_eq!(&buf[..2], &[10, -20]);
    assert_eq!(&buf[2..4], &[0; 2], "the end of the fade");
    assert_eq!(&buf[4..], &[123; 14], "the caller's silence");
    assert_eq!(c.out_pos, PN_AUDIO_CONCEAL_FRAMES + 6);
    assert_eq!(c.ramp_in, PN_AUDIO_CONCEAL_FRAMES);

    c.out_pos = u32::MAX;
    buf.fill(123);
    c.fill(&mut buf, 0, 9, 2);
    assert_eq!(buf, [123; 18]);
    assert_eq!(c.out_pos, u32::MAX);
}

#[test]
fn conceal_ffi_refuses_overflowing_sizes() {
    let mut c = PnAudioConceal::default();
    let mut b = vec![5i16; 4];
    unsafe { pn_sched_audio_conceal_fill(&mut c, b.as_mut_ptr(), u64::MAX, 2, 2) };
    unsafe { pn_sched_audio_conceal_fill(&mut c, b.as_mut_ptr(), 1, u64::MAX / 2, u32::MAX) };
    // The sample count fits usize, but a slice cannot span this many bytes.
    let too_many = isize::MAX as u64 / size_of::<i16>() as u64 + 1;
    unsafe { pn_sched_audio_conceal_fill(&mut c, b.as_mut_ptr(), 0, too_many, 1) };
    unsafe { pn_sched_audio_conceal_fill(&mut c, b.as_mut_ptr(), too_many / 2, 0, 2) };
    assert_eq!(b, vec![5i16; 4]);
    assert_eq!(c, PnAudioConceal::default());
}

#[test]
fn watchdog_call_wins_and_one_dump_per_episode() {
    let mut w = PnWatchdog::default();
    // both a long call and no present: the call is named
    assert_eq!(look(&mut w, 10000, 6000, 1000), PnWatchdogAction::DumpCall);
    // the same episode turning into "no present" stays quiet
    assert_eq!(look(&mut w, 11000, 0, 1000), PnWatchdogAction::Quiet);
    // a present stamped after the clock was read counts as just presented
    let mut w = PnWatchdog::default();
    assert_eq!(look(&mut w, 10000, 0, 10005), PnWatchdogAction::Quiet);
}

#[test]
fn depth_zeroed_starts_from_the_default_range_and_unboost_ffi() {
    let mut d = PnAudioDepth::default();
    assert_eq!(
        d.window(0),
        PN_AUDIO_DEPTH_DEFAULT_MIN,
        "a zeroed struct starts from the default range"
    );
    assert_eq!(
        d.window(5),
        PN_AUDIO_DEPTH_DEFAULT_MIN + PN_AUDIO_DEPTH_STEP
    );
    assert_eq!(d.max_blocks, PN_AUDIO_DEPTH_DEFAULT_MAX);
    let mut big = PnAudioDepth::new(8, u32::MAX);
    big.blocks = u32::MAX - 1;
    big.window(0); // the startup window
    assert_eq!(big.window(9), u32::MAX);
    assert!(pn_sched_audio_update_unboost(true, -16));
    assert!(!pn_sched_audio_update_unboost(true, -4));
    assert!(!pn_sched_audio_update_unboost(false, -16));
}

#[test]
fn depth_in_effect_follows_the_rule_only_with_the_switch() {
    // off, or before the rule's first window: the renderer's fixed depth
    assert_eq!(audio_depth_in_effect(false, 12), PN_AUDIO_DEPTH_DEFAULT_MIN);
    assert_eq!(audio_depth_in_effect(true, 0), PN_AUDIO_DEPTH_DEFAULT_MIN);
    // on: the rule's depth, at most the renderer's pool
    assert_eq!(audio_depth_in_effect(true, 12), 12);
    assert_eq!(audio_depth_in_effect(true, 40), PN_AUDIO_DEPTH_DEFAULT_MAX);
    assert_eq!(pn_sched_audio_depth_in_effect(true, 9), 9);
    let mut d = PnAudioDepth::default();
    d.window(0); // the startup window
    assert_eq!(
        audio_depth_in_effect(true, d.window(4)),
        PN_AUDIO_DEPTH_DEFAULT_MIN + PN_AUDIO_DEPTH_STEP
    );
}

#[test]
fn feeder_ring_covers_what_the_device_takes_at_once() {
    // unset: a burst of 10 ms or more gets one burst and 5 ms, at the stream's own rate too
    assert_eq!(audio_feed_target(-1, false, true, 480, 48_000), 720);
    assert_eq!(audio_feed_target(-1, false, true, 882, 44_100), 1200);
    // a low-latency stream with a short burst is left as it was
    assert_eq!(audio_feed_target(-1, false, true, 192, 48_000), 0);
    // not low latency: a mixer period (24 ms) at least, and 5 ms
    for burst in [384, 479, 480, 960] {
        assert_eq!(audio_feed_target(-1, false, false, burst, 48_000), 1392);
    }
    assert_eq!(audio_feed_target(-1, false, false, 1200, 48_000), 1440);
    // never more than the ring holds
    assert_eq!(audio_feed_target(-1, false, false, 9000, 48_000), 8192);
    // never the audio renderer's own output unless asked for
    assert_eq!(audio_feed_target(-1, true, false, 960, 48_000), 0);
    assert_eq!(audio_feed_target(-1, true, false, 384, 48_000), 0);
    // DM_AUDIO_FEED decides alone
    assert_eq!(audio_feed_target(0, false, false, 960, 48_000), 0);
    assert_eq!(audio_feed_target(1, false, true, 192, 48_000), 432);
    assert_eq!(audio_feed_target(1, true, false, 960, 48_000), 1392);
    // values no stream should report do not panic
    assert_eq!(audio_feed_target(-1, false, true, -1, 0), 0);
}

#[test]
fn render_deadline_resets_only_after_backpressure_or_a_queue_of_delay() {
    let next = 100_000_000;
    for depth in [PN_AUDIO_DEPTH_DEFAULT_MIN, PN_AUDIO_DEPTH_DEFAULT_MAX] {
        let limit = next + 5_000_000 * u64::from(depth);
        assert_eq!(pn_sched_audio_deadline(next, next - 1, depth, true), next);
        assert_eq!(pn_sched_audio_deadline(next, next, depth, true), next);
        assert_eq!(
            pn_sched_audio_deadline(next, next + 1, depth, true),
            next + 1
        );
        assert_eq!(pn_sched_audio_deadline(next, limit, depth, false), next);
        assert_eq!(
            pn_sched_audio_deadline(next, limit + 1, depth, false),
            limit + 1
        );
    }
}
