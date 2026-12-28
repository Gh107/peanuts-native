// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The latency comparison against simulated play: frame times that wander, scenes that change,
// loading screens, stutters and a player who presses buttons when they like.

use rt_scheduler::latency::{Latency, median_range};

const MS: u64 = 1_000_000;
const REFRESH: u64 = 8_333_333;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }
}

#[derive(Clone, Copy)]
struct Play {
    /// What leaving out the wait changes, ms.
    effect: f64,
    usable: bool,
    timed: bool,
    /// A scene lasts up to this many seconds. Each has its own load, pace and base latency.
    scene_s: f64,
    /// The chance per frame of a stutter without the wait; with it, a tenth of that.
    stutter: f64,
}

const PLAY: Play = Play {
    effect: 0.0,
    usable: true,
    timed: true,
    scene_s: 40.0,
    stutter: 0.002,
};

struct Run {
    lines: Vec<String>,
    left_out: u32,
    /// The latest first tickets without and with the wait: the order of the settings.
    order: Vec<bool>,
}

impl Run {
    fn result(&self) -> Option<&str> {
        let line = self.lines.iter().find(|l| l.contains("comparison ended"))?;
        line.split_once("comparison ended, ").map(|(_, r)| r)
    }
}

fn play(mode: u32, seed: u64, minutes: u64, p: Play) -> Run {
    let mut l = Latency::new(mode, seed.wrapping_mul(0x1234_5678_9abc_def1));
    let mut r = Rng(seed);
    let mut now = 1_000 * MS;
    let end = now + minutes * 60_000 * MS;
    let (mut scene_end, mut frame_ms, mut base, mut load) = (0, 16.7, 30.0, 1000.0);
    let (mut ticket, mut draws, mut shown_last) = (0u64, 0u64, 0u64);
    let mut wander = 0.0;
    let mut press = now;
    let mut run = Run {
        lines: vec![],
        left_out: 0,
        order: vec![],
    };
    while now < end {
        if now >= scene_end {
            if scene_end != 0 && r.next() < 0.3 {
                now += (r.between(800.0, 5000.0) * MS as f64) as u64; // loading
            }
            scene_end = now + (r.between(2.0, p.scene_s) * 1000.0) as u64 * MS;
            frame_ms = r.between(14.0, 34.0);
            base = r.between(25.0, 60.0);
            load = r.between(300.0, 4000.0);
        }
        // the slow drift of heat and clocks, and the frame's own jitter
        wander = wander * 0.999 + r.between(-0.1, 0.1);
        if now >= press {
            l.pad(0, 1, [0; 4], now);
            l.pad(0, 0, [0; 4], now + MS);
            press = now + (r.between(80.0, 900.0) * MS as f64) as u64;
        }
        l.poll(1, now + MS);
        let read = now + MS;
        let mut frame = frame_ms * r.between(0.8, 1.3);
        ticket += 1;
        draws += (load * r.between(0.95, 1.05)) as u64;
        let at = now + 2 * MS;
        l.present(ticket, draws, 60, false, at);
        let waits = l.wait(ticket, p.usable);
        run.left_out += u32::from(!waits);
        if run.order.last() != Some(&waits) {
            run.order.push(waits);
        }
        l.queued(ticket, at + 5 * MS);
        if r.next() < p.stutter * if waits { 0.1 } else { 1.0 } {
            frame += frame_ms * 3.0;
        }
        let late = base + wander + r.between(-4.0, 8.0) + if waits { 0.0 } else { p.effect };
        let mut shown = read + (late.max(5.0) * MS as f64) as u64;
        shown = shown.div_ceil(REFRESH).max(shown_last / REFRESH + 1) * REFRESH;
        shown_last = shown;
        if p.timed {
            l.shown(ticket as u32, shown);
        }
        run.lines.extend(l.report(ticket));
        now += (frame * MS as f64) as u64;
    }
    run
}

#[test]
fn a_real_gain_is_found_in_uneven_play() {
    let mut found = 0;
    for seed in 1..=20 {
        let run = play(
            2,
            seed,
            18,
            Play {
                effect: -5.0,
                ..PLAY
            },
        );
        let r = run.result().unwrap_or_default();
        assert!(!r.starts_with("result: slower"), "{r}");
        found += u32::from(r.starts_with("result: faster without the wait"));
    }
    assert!(found >= 19, "{found} of 20");
}

#[test]
fn a_real_loss_is_found_too() {
    let run = play(
        2,
        3,
        18,
        Play {
            effect: 6.0,
            ..PLAY
        },
    );
    let r = run.result().unwrap();
    assert!(r.starts_with("result: slower without the wait"), "{r}");
}

#[test]
fn no_gain_is_rarely_called_one() {
    let mut wrong = 0;
    for seed in 100..200 {
        let run = play(2, seed, 20, PLAY);
        wrong += u32::from(
            run.result()
                .is_some_and(|r| r.contains("without the wait;")),
        );
    }
    // 5 % is the promise; 11 or more of 100 would happen once in 90 runs at that rate
    assert!(
        wrong <= 10,
        "{wrong} of 100 runs without a difference reported one"
    );
}

#[test]
fn a_wait_that_is_not_there_is_said_to_be() {
    let run = play(
        2,
        5,
        4,
        Play {
            usable: false,
            effect: -5.0,
            ..PLAY
        },
    );
    let r = run.result().unwrap();
    assert!(
        r.starts_with("no result: the option had nothing to do"),
        "{r}"
    );
    assert_eq!(run.left_out, 0);
}

#[test]
fn no_display_times_give_no_result() {
    let run = play(
        2,
        5,
        4,
        Play {
            timed: false,
            ..PLAY
        },
    );
    let r = run.result().unwrap();
    assert!(r.starts_with("no result: too few frames"), "{r}");
}

#[test]
fn stutters_and_loading_count_against_the_setting_that_was_on() {
    let run = play(
        2,
        8,
        18,
        Play {
            stutter: 0.03,
            effect: -5.0,
            scene_s: 15.0,
            ..PLAY
        },
    );
    let r = run.result().unwrap();
    let counts = |name: &str| -> [u32; 2] {
        let (_, t) = r.split_once(name).unwrap();
        let t = t.split([',', ';']).next().unwrap();
        let mut n = t.split('/').map(|n| n.trim().parse().unwrap());
        [n.next().unwrap(), n.next().unwrap()]
    };
    let [wait, none] = counts("stutters ");
    // both have the display's own unevenness; about 90 more were put in without the wait
    assert!(none > wait + 45, "{r}");
    // vka_present.c gives a line 2048 bytes
    assert!(run.lines.iter().all(|l| l.is_ascii() && l.len() < 1800));
    let [a, b] = counts("pauses ");
    assert!(a + b > 0, "{r}");
    assert!(
        run.lines
            .iter()
            .any(|l| l.contains("not used: interrupted"))
    );
    assert!(
        run.lines
            .iter()
            .any(|l| l.contains("not used: the scene's draws changed"))
    );
}

#[test]
fn the_order_is_random_and_measuring_changes_nothing() {
    let run = play(
        2,
        4,
        3,
        Play {
            scene_s: 600.0,
            ..PLAY
        },
    );
    assert!(run.left_out > 0);
    // a fixed order would change the setting at every stretch, or at every pair
    assert!(run.order.len() > 10);
    let run = play(1, 4, 3, PLAY);
    assert_eq!(run.left_out, 0);
    assert!(run.lines.len() > 10);
    assert!(
        run.lines
            .iter()
            .all(|l| l.starts_with("latency: frames=") && !l.contains("ended"))
    );
}

#[test]
fn a_press_is_timed_from_its_arrival_to_the_frame_that_read_it() {
    let mut l = Latency::new(1, 1);
    let mut lines = vec![];
    for t in 1..=700u64 {
        let now = 1_000 * MS + t * 20 * MS;
        // pressed just after this frame's read: the next frame's read picks it up
        l.poll(1, now);
        l.pad(0, t & 1, [0; 4], now + 4 * MS);
        // a stick at rest that trembles is no input; player 2's press is not read
        l.pad(0, t & 1, [100 * (t & 1) as i32, 0, 0, 0], now + 5 * MS);
        l.pad(1, t & 1, [0; 4], now + MS);
        l.present(t, t * 100, 0, false, now + 10 * MS);
        l.shown(t as u32, now + 30 * MS);
        lines.extend(l.report(t));
    }
    assert!(lines[0].contains(" read_shown=30.0/30.0/"), "{}", lines[0]);
    assert!(lines[0].contains(" input_shown=46.0/46.0/"), "{}", lines[0]);
}

#[test]
fn the_range_comes_from_the_order_of_the_values() {
    assert_eq!(median_range(&[1.0; 5], 0.05), None);
    // the textbook 95 % sign-test range of 10 values: the 2nd to the 9th
    let v: Vec<f64> = (1..=10).map(f64::from).collect();
    assert_eq!(median_range(&v, 0.05), Some((5.5, 2.0, 9.0)));
}

#[test]
fn a_stick_move_starts_the_clock_and_the_on_screen_controls_are_player_ones() {
    for (source, at) in [(0, [9000, 0, 0, 0]), (8, [0, 0, 0, -9000])] {
        let mut l = Latency::new(1, 1);
        let mut lines = vec![];
        for t in 1..=700u64 {
            let now = 1_000 * MS + t * 20 * MS;
            l.pad(source, 0, if t & 1 == 0 { at } else { [0; 4] }, now);
            l.poll(1, now + 2 * MS);
            l.present(t, t * 100, 0, false, now + 10 * MS);
            l.shown(t as u32, now + 30 * MS);
            lines.extend(l.report(t));
        }
        assert!(lines[0].contains(" input_shown=30.0/30.0/"), "{}", lines[0]);
    }
}

#[test]
fn a_time_from_before_the_last_change_is_taken() {
    // the game reads the clock before it takes the lock: another thread may have been first
    let mut l = Latency::new(2, 1);
    l.present(1, 100, 60, false, 1_000 * MS);
    l.present(2, 200, 30, false, 1_020 * MS);
    l.present(3, 300, 30, false, 1_019 * MS);
    assert!(l.wait(3, false));
}

#[test]
fn an_option_is_on_in_its_own_stretches_only() {
    for (mode, bits) in [(2, 0), (3, 1), (4, 2), (5, 4), (6, 7)] {
        let mut l = Latency::new(mode, 7);
        let mut seen = [false; 2];
        for t in 1..20_000u64 {
            let now = t * 16 * MS;
            l.present(t, t * 100, 0, true, now);
            let options = l.options(0);
            assert!(options == 0 || options == bits);
            seen[usize::from(options == bits)] = true;
            // only the wait's own comparisons leave it out
            assert!(l.wait(t, true) || mode == 2 || mode == 6);
            // the player's other options stay
            assert_eq!(l.options(7) & !bits, 7 & !bits);
        }
        assert!(seen[1] && (seen[0] || bits == 0), "{mode}");
    }
    assert_eq!(Latency::new(1, 7).options(5), 5);
}

#[test]
fn overlay_tracks_polled_input_until_display_feedback_expires() {
    use rt_scheduler::latency::*;
    assert_eq!(pn_sched_latency_hud(true, MS), 0);
    pn_sched_latency_pad(0, 1, 0, 0, 0, 0, 10 * MS);
    pn_sched_latency_present(100000, 0, 0, 11 * MS);
    pn_sched_latency_shown(100000, 16 * MS, 0);
    assert_eq!(pn_sched_latency_hud(true, 17 * MS), 0);
    pn_sched_latency_poll(1, 20 * MS);
    pn_sched_latency_present(100001, 0, 0, 30 * MS);
    assert_eq!(pn_sched_latency_hud(true, 31 * MS), 0);
    pn_sched_latency_shown(100001, 46 * MS, 0);
    assert_eq!(pn_sched_latency_hud(true, 50 * MS), 36 * MS);
    assert_eq!(pn_sched_latency_hud(true, 3100 * MS), 0);
    pn_sched_latency_hud(false, 3200 * MS);
    assert!(!pn_sched_latency_on());
}
