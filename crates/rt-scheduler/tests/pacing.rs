// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The pacing options against simulated play: a game thread, the replay, the GPU, the present
// thread and a FIFO display, with uneven work, scene changes and loading screens.

use rt_scheduler::pacing::{EARLY, PREDICT, Pacer, QUEUE_LIMIT};
use std::collections::BTreeMap;

const MS: u64 = 1_000_000;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn ms(&mut self, a: f64, b: f64) -> u64 {
        ((a + (b - a) * self.next()) * MS as f64) as u64
    }
}

#[derive(Clone, Copy)]
struct Game {
    /// The frame limit's period, 0 = none: the display alone holds the game.
    limit: u64,
    refresh: u64,
    /// The scenes' CPU and GPU time per frame, ms.
    cpu: (f64, f64),
    gpu: (f64, f64),
    /// Each frame's own part of that, and how often one takes twice as long.
    jitter: f64,
    spike: f64,
}

const PANEL: u64 = 16_666_666;
const LIMITED: Game = Game {
    limit: PANEL,
    refresh: PANEL / 2,
    cpu: (4.0, 9.0),
    gpu: (3.0, 9.0),
    jitter: 0.15,
    spike: 0.005,
};
const LIGHT: Game = Game {
    limit: 0,
    refresh: PANEL,
    ..LIMITED
};
const HEAVY_GPU: Game = Game {
    gpu: (15.0, 22.0),
    ..LIMITED
};

#[derive(Clone, Copy)]
enum Event {
    Draw(u64),
    Recorded(u64, u64),
    Done(u64),
    Copied(u64, u64, u64),
    Shown(u32, u64),
}

#[derive(Debug)]
struct Result {
    p50: f64,
    p95: f64,
    late: usize,
    slept: usize,
    held: usize,
    early: usize,
}

fn play(game: Game, options: u32, seed: u64) -> Result {
    let mut r = Rng(seed);
    let mut p = Pacer::default();
    let mut events: BTreeMap<(u64, u32), Event> = BTreeMap::new();
    let mut order = 0;
    let period = if game.limit != 0 { game.limit } else { PANEL };
    let (mut t, mut next) = (1000 * MS, 0u64);
    let (mut replay, mut gpu, mut presenter) = (0u64, 0u64, 0u64);
    let (mut taken, mut returned, mut shown) = (vec![0u64], vec![0u64], vec![0u64]);
    let (mut scene, mut cpu_ms, mut gpu_ms) = (0, 0.0, 0.0);
    let mut last_gpu = 0;
    let mut out = vec![];
    let (mut late, mut slept, mut held, mut early) = (0, 0, 0, 0);
    let mut unmeasured = false;
    fn deliver(p: &mut Pacer, events: &mut BTreeMap<(u64, u32), Event>, now: u64) {
        while let Some((&(at, id), &e)) = events.first_key_value() {
            if at > now {
                break;
            }
            events.remove(&(at, id));
            match e {
                Event::Draw(n) => p.draw(n, at),
                Event::Recorded(t, f) => p.recorded(t, f),
                Event::Done(f) => p.done(f, at),
                Event::Copied(t, s, r) => p.copied(t, s, r),
                Event::Shown(t, s) => p.shown(t, s, 0),
            }
        }
    }
    for n in 1..=12_000usize {
        if n >= scene {
            scene = n + 60 + (r.next() * 600.0) as usize;
            cpu_ms = r.ms(game.cpu.0, game.cpu.1) as f64 / MS as f64;
            gpu_ms = r.ms(game.gpu.0, game.gpu.1) as f64 / MS as f64;
            if r.next() < 0.3 {
                t += r.ms(500.0, 3000.0);
            }
            unmeasured = true;
        }
        let mut work = |ms: f64| {
            let j = game.jitter;
            let k = if r.next() < game.spike { 2.0 } else { 1.0 };
            (ms * k * (1.0 - j + 2.0 * j * r.next()) * MS as f64) as u64
        };
        let (cpu, gpu_time) = (work(cpu_ms), work(gpu_ms));

        // three window textures
        t = t.max(returned[n.saturating_sub(3)]);
        if options & QUEUE_LIMIT != 0 && taken[n - 1] > t {
            t = taken[n - 1];
            held += 1;
        }
        deliver(&mut p, &mut events, t);
        let sleep = p.acquire(t, period, last_gpu, options);
        if sleep != 0 {
            slept += 1;
            t += sleep + r.ms(0.05, 0.3);
            p.started(sleep, t);
        }
        let start = t;
        let read = start + MS / 2;
        p.input(read);
        t += cpu;
        deliver(&mut p, &mut events, t);
        let mut wake = t;
        if game.limit != 0 {
            // fps_pace_next: a late frame keeps the schedule within one period
            let due = if next == 0 || t > next + period {
                t
            } else {
                next
            };
            next = due + period;
            wake = t.max(due);
            let lead = p.limit(t, next, period, if wake > t { wake } else { 0 }, options);
            early += usize::from(lead != 0);
            t = wake - lead;
        }
        let ticket = n as u64;
        p.present(ticket, t);
        let presented = t;
        t = wake;

        let draw = replay.max(start + cpu / 3);
        replay = (draw + cpu / 2).max(presented) + MS / 5;
        gpu = gpu.max(draw) + gpu_time;
        let done = gpu.max(replay);
        gpu = done;
        let take = presenter.max(replay);
        let copy = take.max(done);
        let mut at = (copy + MS).div_ceil(game.refresh) * game.refresh;
        at = at.max(shown[n - 1] + game.refresh);
        // a third present in the display's queue waits for the first
        presenter = (copy + MS / 4).max(shown[n.saturating_sub(2)]);
        last_gpu = gpu_time;
        for (time, e) in [
            (draw, Event::Draw(ticket * 100)),
            (replay, Event::Recorded(ticket, ticket)),
            (done, Event::Done(ticket)),
            (presenter, Event::Copied(ticket, copy, presenter)),
            (at + MS, Event::Shown(n as u32, at)),
        ] {
            order += 1;
            events.insert((time, order), e);
        }
        if !unmeasured {
            out.push((at - read) as f64 / MS as f64);
            late += usize::from(at - shown[n - 1] > period * 3 / 2);
        }
        unmeasured = false;
        taken.push(take);
        returned.push(presenter);
        shown.push(at);
    }
    out.sort_by(f64::total_cmp);
    Result {
        p50: out[out.len() / 2],
        p95: out[out.len() * 95 / 100],
        late,
        slept,
        held,
        early,
    }
}

/// Median change over seeds of (p50, p95, late frames per 1000), and how often the option acted.
fn change(game: Game, options: u32) -> (f64, f64, f64, usize) {
    let mut d: [Vec<f64>; 3] = Default::default();
    let mut acted = 0;
    for seed in 1..=5 {
        let (off, on) = (play(game, 0, seed), play(game, options, seed));
        assert_eq!((off.slept, off.held, off.early), (0, 0, 0));
        d[0].push(on.p50 - off.p50);
        d[1].push(on.p95 - off.p95);
        d[2].push((on.late as f64 - off.late as f64) / 12.0);
        acted += on.slept + on.held + on.early;
    }
    let [a, b, c] = d.map(|mut v| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    });
    (a, b, c, acted)
}

const ALL: u32 = QUEUE_LIMIT | EARLY | PREDICT;
const ROUGH: Game = Game {
    jitter: 0.35,
    spike: 0.03,
    ..LIMITED
};

#[test]
fn the_queue_limit_helps_where_frames_queue() {
    for game in [LIGHT, HEAVY_GPU] {
        let (p50, p95, late, _) = change(game, QUEUE_LIMIT);
        assert!(
            p50 < -10.0 && p95 < -10.0 && late < 0.5,
            "{p50} {p95} {late}"
        );
    }
}

#[test]
fn the_early_handoff_uses_the_limiters_wait() {
    let (p50, p95, late, _) = change(LIMITED, EARLY);
    assert!(p50 < -2.0 && p95 < -2.0 && late < 0.5, "{p50} {p95} {late}");
    assert_eq!(change(LIGHT, EARLY).3, 0); // no limiter, nothing to hand over early
}

#[test]
fn prediction_uses_spare_time_only() {
    let (p50, _, late, _) = change(LIMITED, PREDICT);
    assert!(p50 < -0.5 && late < 0.5, "{p50} {late}");
    let (p50, _, late, _) = change(LIGHT, PREDICT);
    assert!(p50 < -4.0 && late < 0.5, "{p50} {late}");
}

#[test]
fn uneven_play_is_not_made_worse() {
    for game in [LIMITED, LIGHT, HEAVY_GPU, ROUGH] {
        for options in [QUEUE_LIMIT, EARLY, PREDICT, ALL] {
            if (game.spike, options) == (ROUGH.spike, EARLY) {
                continue; // the next test
            }
            let (p50, p95, late, _) = change(game, options);
            assert!(
                p50 < 0.3 && p95 < 0.5 && late < 1.0,
                "{options}: {p50} {p95} {late}"
            );
        }
    }
}

/// The early handoff's price: a frame on screen early makes the gap to a spike's frame longer.
/// Where three frames in a hundred take twice as long, that is one more late frame in 1000.
#[test]
fn the_early_handoff_costs_a_rough_game_few_late_frames() {
    let (p50, p95, late, _) = change(ROUGH, EARLY);
    assert!(p50 < -2.0 && p95 < -2.0 && late < 2.0, "{p50} {p95} {late}");
}

#[test]
fn input_already_read_is_never_put_off() {
    let mut p = Pacer::default();
    for n in 1..200u64 {
        let t = n * PANEL;
        p.input(t); // before the frame's image
        assert_eq!(p.acquire(t + 1, PANEL, MS, PREDICT), 0);
        p.present(n, t + 4 * MS);
        p.draw(n, t + 5 * MS);
        p.recorded(n, n);
        p.done(n, t + 7 * MS);
        p.copied(n, t + 7 * MS, t + 8 * MS);
    }
}

#[test]
fn a_present_that_returns_while_the_next_start_is_worked_out_is_taken() {
    // no frame limit, so the start is worked out from when the last present returned
    let period = 16_666_667;
    let mut p = Pacer::default();
    for ticket in 1..40u64 {
        let now = 1_000_000_000 + ticket * period;
        // two presents in flight, and the older one returned just after the game read its clock
        if ticket > 2 {
            p.copied(ticket - 2, now - 1_000_000, now + 1);
        }
        assert!(p.acquire(now, period, 2_000_000, PREDICT) < period);
        p.input(now + 100_000);
        p.present(ticket, now + 3_000_000);
    }
}

/// The limiter's period is a whole number of measured refreshes, and that figure moves a little every few seconds.
#[test]
fn a_new_measurement_of_the_panel_does_not_take_the_early_handoff_away() {
    let mut p = Pacer::default();
    let (mut now, mut next, mut least) = (1000 * MS, 0, u64::MAX);
    for ticket in 1..2000u64 {
        let period = 33_430_000 + ticket / 128 * 7 % 40;
        assert_eq!(p.acquire(now, period, 5 * MS, EARLY), 0);
        p.input(now + MS);
        let done = now + 10 * MS;
        let wake = if next == 0 { done } else { next };
        next = wake + period;
        let lead = p.limit(done, next, period, wake, EARLY);
        if ticket > 40 {
            least = least.min(lead);
        }
        p.present(ticket, wake - lead);
        p.copied(ticket, wake - lead + 5 * MS, wake - lead + 6 * MS);
        now = wake;
    }
    assert!(least > 8 * MS, "{least}");
}
