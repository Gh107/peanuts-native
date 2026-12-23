// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// DM_VK_PRESENT_DRAIN against a simulated hitch, with the display's grid and the host's clocks as
// they are: a game that is late catches up, and the pictures stay late behind it.

use rt_scheduler::drain::Drain;
use rt_scheduler::pacing::{DRAIN, Pacer};
use rt_scheduler::panel::{PnPanelGrid, pn_sched_panel_grid_next_deadline};
use rt_scheduler::present::present_pace;
use std::collections::VecDeque;

const MS: u64 = 1_000_000;
const HZ60: u64 = 16_666_666;
const HZ120: u64 = 8_333_333;

/// What holds the game back besides the acquire pacer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Clock {
    Limit,
    Vsync,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Off,
    /// The hold, but no clock moves with it.
    Sleep,
    On,
}

/// A frame's work in ms: the CPU's share, how unevenly the GPU's wanders and how often it takes
/// much longer.
#[derive(Clone, Copy, Debug)]
struct Work {
    cpu: u64,
    wander: f64,
    slow: f64,
    seed: u64,
    seconds: u64,
}

const fn even(cpu: u64) -> Work {
    Work {
        cpu,
        wander: 0.0,
        slow: 0.0,
        seed: 1,
        seconds: 40,
    }
}

struct Run {
    /// Present to screen, ms: before the hitch, after it, at the end.
    good: f64,
    after: f64,
    end: f64,
    /// The mean over the whole run.
    mean: f64,
    holds: Vec<u64>,
    /// Pictures shown for longer than a period, after the hitch's own.
    repeats: usize,
    notes: Vec<String>,
}

fn play(clock: Clock, refresh: u64, period: u64, work: Work, mode: Mode, hitches: &[u64]) -> Run {
    const TEXTURES: usize = 3;
    let cpu = work.cpu * MS;
    let mut seed = work.seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let start = 1000 * MS;
    let mut p = Pacer::default();
    let mut grid = PnPanelGrid::default();
    let options = if mode == Mode::Off { 0 } else { DRAIN };
    let (mut t, mut beat, mut next) = (start, 0, 0u64);
    let (mut tick, mut avail) = (start, [0u64; TEXTURES]);
    let (mut gpu, mut returned) = (0u64, vec![0u64; TEXTURES]);
    let mut late_until = 0;
    let mut waiting: VecDeque<(u32, u64)> = VecDeque::new();
    let mut waits: Vec<(u64, f64)> = vec![];
    let (mut holds, mut repeats, mut notes) = (vec![], 0, vec![]);
    let (mut last_shown, mut hitch) = (0, hitches.iter().map(|s| start + s * 1000 * MS).peekable());
    for ticket in 1u64.. {
        if t > start + work.seconds * 1000 * MS {
            break;
        }
        if clock == Clock::Vsync {
            // an event that clears itself: a tick that came meanwhile lets the game go on at once
            let mut ticks = 0;
            while tick <= t || ticks == 0 {
                t = t.max(tick);
                tick += period;
                ticks = 1;
            }
        }
        let i = ticket as usize % TEXTURES;
        t = t.max(avail[i]).max(returned[ticket as usize - 1]);
        while waiting.front().is_some_and(|w| w.1 + MS <= t) {
            let (id, at) = waiting.pop_front().unwrap();
            p.shown(id, at, refresh);
        }
        notes.extend(p.drain.note());
        let hold = p.acquire(t, period, 0, options);
        let mut slip = 0;
        if hold != 0 {
            holds.push((t - start) / MS);
            t += hold + MS / 10;
            slip = p.started(hold, t);
            assert_eq!(slip, refresh);
            if mode == Mode::On {
                tick += slip;
            } else {
                slip = 0;
            }
        }
        p.input(t);
        let began = t;
        t += cpu + ticket * 7919 % 10 * MS / 10;
        if hitch.next_if(|&h| h <= t).is_some() {
            t += 45 * MS;
            late_until = t + 1000 * MS;
        }
        if clock == Clock::Limit {
            // fps_pace_next (engine/host/fps_pace.h)
            let now = t;
            let mut wake = 0;
            next = next.min(now + period);
            let due = if next > now {
                wake = next;
                next
            } else if next != 0 && now - next < period / 2 {
                next
            } else {
                now
            };
            next = due + period;
            if mode == Mode::On
                && let Some(moved) = p.slipped(now, period)
            {
                (next, wake) = moved;
            }
            p.limit(now, next, period, wake, options);
            t = t.max(wake);
        }
        p.present(ticket, t);
        let pace = present_pace(if beat == 0 { 0 } else { beat + slip }, t, period);
        beat = pace.beat;
        avail[i] = pace.slot + period;

        let scene = (((t - start) / MS) as f64 / 2500.0).sin() + 1.0;
        let slow = if random() < work.slow { 1.0 } else { 0.0 };
        let more = work.wander * (scene / 2.0 + random() / 2.0 + slow);
        gpu = gpu.max(began + cpu / 2) + 4 * MS + (more * MS as f64) as u64;
        let queued = gpu.max(t) + MS / 2;
        let mut late = 0;
        // SAFETY: both point to live values.
        let at = unsafe {
            pn_sched_panel_grid_next_deadline(
                &mut grid,
                start,
                refresh,
                period,
                queued,
                5 * MS,
                &mut late,
            )
        };
        p.copied(ticket, queued - MS / 4, queued);
        waiting.push_back((ticket as u32, at));
        returned.push(queued);
        waits.push((at, (at - queued) as f64 / MS as f64));
        repeats +=
            usize::from(late_until < at && last_shown != 0 && at - last_shown > period * 5 / 4);
        last_shown = at;
    }
    let mid = |from: u64, to: u64| {
        let mut v: Vec<f64> = waits
            .iter()
            .filter(|w| (start + from * MS..start + to * MS).contains(&w.0))
            .map(|w| w.1)
            .collect();
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    Run {
        good: mid(4_000, 6_000),
        after: mid(7_000, 8_000),
        end: mid(35_000, 39_000),
        mean: waits.iter().map(|w| w.1).sum::<f64>() / waits.len() as f64,
        holds,
        repeats,
        notes,
    }
}

/// Every display and game rate, light and heavy frames, where the hitch left the queue deeper.
fn deep(mut check: impl FnMut(Clock, u64, u64, Work)) {
    let mut found = 0;
    for clock in [Clock::Limit, Clock::Vsync] {
        for (refresh, period) in [(HZ60, HZ60), (HZ120, HZ60), (HZ60, 2 * HZ60)] {
            for cpu in [even(4), even(11)] {
                let off = play(clock, refresh, period, cpu, Mode::Off, &[6]);
                assert!(off.holds.is_empty() && off.notes.is_empty());
                if off.after - off.good >= refresh as f64 / MS as f64 * 0.9 {
                    // nothing takes the extra wait out again
                    assert!((off.end - off.after).abs() < 1.0);
                    found += 1;
                    check(clock, refresh, period, cpu);
                }
            }
        }
    }
    assert!(found >= 6, "{found}");
}

#[test]
fn a_hold_empties_the_queue_for_good() {
    deep(|clock, refresh, period, cpu| {
        let on = play(clock, refresh, period, cpu, Mode::On, &[6]);
        let what = format!("{clock:?} {refresh} {period} {cpu:?}: {:?}", on.notes);
        assert!(on.end < on.good + 1.0, "{what}");
        assert!(on.repeats <= on.holds.len(), "{what}");
        assert!(on.holds[0] >= 10_000, "four seconds of it first: {what}");
        assert!(on.holds.windows(2).all(|h| h[1] - h[0] >= 10_000), "{what}");
        assert_eq!(on.notes.len(), on.holds.len());
        assert!(on.notes.iter().all(|n| !n.contains("no gain")), "{what}");
    });
}

#[test]
fn a_sleep_alone_is_caught_up_and_given_up() {
    deep(|clock, refresh, period, cpu| {
        let r = play(clock, refresh, period, cpu, Mode::Sleep, &[6]);
        assert!(r.end > r.good + 5.0);
        assert_eq!(r.holds.len(), 3);
        assert!(r.notes[2].ends_with("no more holds"), "{:?}", r.notes);
    });
}

#[test]
fn steady_play_is_left_alone() {
    for clock in [Clock::Limit, Clock::Vsync] {
        for cpu in [even(4), even(11)] {
            assert!(play(clock, HZ60, HZ60, cpu, Mode::On, &[]).holds.is_empty());
        }
    }
}

/// Shows frames `wait` ms after their present for `ms`. Returns the time after them.
fn show(d: &mut Drain, mut t: u64, ms: u64, wait: u64, refresh: u64) -> u64 {
    let end = t + ms * MS;
    while t < end {
        t += HZ60;
        d.shown(t - wait * MS, t, refresh);
    }
    t
}

#[test]
fn only_a_queue_that_stays_deep_is_held() {
    let begin = || {
        let mut d = Drain::default();
        let t = show(&mut d, 1000 * MS, 3000, 25, HZ60);
        (d, t)
    };
    let (mut d, t) = begin();
    let t = show(&mut d, t, 3500, 44, HZ60);
    assert_eq!(d.hold(t, HZ60), 0, "too short");
    let t = show(&mut d, t, 1200, 44, HZ60);
    assert_eq!(d.hold(t, HZ60), HZ60);
    assert_eq!(d.hold(t, HZ60), 0, "a single time");

    let (mut d, t) = begin();
    let t = show(&mut d, t, 6000, 35, HZ60);
    assert_eq!(d.hold(t, HZ60), 0, "less than a refresh");

    let (mut d, t) = begin();
    let t = show(&mut d, t, 3000, 44, HZ60);
    let t = show(&mut d, t + 900 * MS, 3000, 44, HZ60);
    assert_eq!(d.hold(t, HZ60), 0, "a loading screen between");

    let (mut d, t) = begin();
    let t = show(&mut d, t, 6000, 44, HZ60);
    d.interrupt();
    assert_eq!(d.hold(t, HZ60), 0, "frame generation came on");

    let (mut d, t) = begin();
    let t = show(&mut d, t, 6000, 44, 0);
    assert_eq!(d.hold(t, HZ60), 0, "no measured refresh");

    // another refresh rate has a lowest of its own
    let (mut d, t) = begin();
    let t = show(&mut d, t, 6000, 44, HZ120);
    assert_eq!(d.hold(t, HZ60), 0);
}

#[test]
fn slower_frames_that_need_the_time_keep_it() {
    let mut d = Drain::default();
    let mut t = show(&mut d, 1000 * MS, 3000, 12, HZ60);
    for n in 0..600 {
        t += HZ60;
        // one frame in a hundred is only just ready
        d.shown(t - if n % 100 == 0 { 13 } else { 32 } * MS, t, HZ60);
    }
    assert_eq!(d.hold(t, HZ60), 0);
}

#[test]
fn the_vsync_event_and_the_acquire_pacer_move_once_with_a_hold() {
    use rt_scheduler::{drain::pn_sched_latency_slip, latency::*, pn_sched_present_pace};
    let t0 = 1000 * MS;
    let (mut early, mut idle) = (0, 0);
    let mut held = false;
    // SAFETY: the pointers are to live values, or null where that is allowed.
    unsafe {
        assert_eq!(pn_sched_latency_slip(&mut early), 0);
        pn_sched_latency_start(0, DRAIN, t0);
        // no hold with frame generation or in local play
        for ticket in 1..600u64 {
            let now = t0 + ticket * HZ60;
            let wait = if ticket < 200 { 25 } else { 44 } * MS;
            pn_sched_latency_hold(true);
            pn_sched_latency_acquired(now, HZ60, 0, None, false);
            assert_eq!(pn_sched_latency_slip(&mut early), 0);
            pn_sched_latency_present(ticket, 0, 0, now);
            pn_sched_latency_queued(ticket, now, now);
            pn_sched_latency_shown(ticket as u32, now + wait, HZ60);
        }
        for ticket in 600..1200u64 {
            let now = t0 + ticket * HZ60;
            let wait = if ticket < 800 { 25 } else { 44 } * MS;
            pn_sched_latency_hold(false);
            pn_sched_latency_acquired(now, HZ60, 0, None, false);
            let slip = pn_sched_latency_slip(&mut early);
            if slip != 0 {
                assert!(!held && slip == HZ60 && ticket > 900);
                held = true;
                assert_eq!(pn_sched_present_pace(now, now, HZ60).slot, now + 2 * HZ60);
            }
            assert_eq!(pn_sched_present_pace(now, now, HZ60).slot, now + HZ60);
            pn_sched_latency_present(ticket, 0, 0, now);
            pn_sched_latency_queued(ticket, now, now);
            pn_sched_latency_shown(ticket as u32, now + wait, HZ60);
        }
        assert!(held);
        // an event made later starts from here
        assert_eq!(pn_sched_latency_slip(&mut idle), 0);
        assert_eq!(pn_sched_latency_slip(std::ptr::null_mut()), 0);
        let mut text = [0i8; 256];
        assert!(pn_sched_latency_report(1200, text.as_mut_ptr().cast(), 256));
        let text: String = text
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8 as char)
            .collect();
        assert!(
            text.starts_with("present queue: one frame held for 16.7 ms"),
            "{text}"
        );
    }
}

/// Scenes that get lighter and heavier, a slow frame now and then, a hitch every 30 seconds.
/// Returns the holds, those without a gain, and the mean wait and the long pictures of all runs
/// without and with the option.
fn uneven(clock: Clock, refresh: u64, period: u64) -> (usize, usize, [f64; 2], [usize; 2]) {
    let hitches: Vec<u64> = (1..8).map(|n| n * 30).collect();
    let (mut holds, mut wasted, mut wait, mut long) = (0, 0, [0.0; 2], [0; 2]);
    for cpu in [4, 7, 10] {
        for wander in [2.0, 4.0, 6.0] {
            for seed in 1..=6 {
                let work = Work {
                    cpu,
                    wander,
                    slow: 0.01,
                    seed,
                    seconds: 240,
                };
                for (i, mode) in [Mode::Off, Mode::On].into_iter().enumerate() {
                    let r = play(clock, refresh, period, work, mode, &hitches);
                    holds += r.holds.len();
                    wasted += r.notes.iter().filter(|n| n.contains("no gain")).count();
                    wait[i] += r.mean / 54.0;
                    long[i] += r.repeats;
                }
            }
        }
    }
    (holds, wasted, wait, long)
}

#[test]
fn uneven_play_wastes_few_holds() {
    for clock in [Clock::Limit, Clock::Vsync] {
        for (refresh, period) in [(HZ60, HZ60), (HZ120, HZ60), (HZ60, 2 * HZ60)] {
            let (holds, wasted, wait, long) = uneven(clock, refresh, period);
            let what = format!(
                "{clock:?} {refresh} {period}: {holds} holds, {wasted} wasted, {wait:?}, {long:?}"
            );
            assert!(wasted * 10 <= holds, "{what}");
            assert!(wait[1] < wait[0], "{what}");
            assert!(long[1] <= long[0] + holds, "{what}");
            // where nothing else empties it
            if clock == Clock::Vsync {
                assert!(wait[1] < wait[0] - 4.0, "{what}");
            }
        }
    }
}
