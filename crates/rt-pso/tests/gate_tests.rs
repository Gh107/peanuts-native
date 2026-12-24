// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The background compiles' gate and the queue behind it over whole scenes: a simulated market backlog (Ocarina of Time's
//! Castle Town, Turnip on the Adreno 840) against the one-at-a-time mutex in arrival order they replaced.

use rt_pso::pipeline_queue::{Job, Queue};
use rt_pso::{
    PN_PSO_GATE_CAP, PN_PSO_GATE_CAP_MAX, PnPsoGateState, pn_pso_gate_cap_default,
    pn_pso_gate_may_enter, pn_pso_gate_slots,
};

fn may_enter(s: &PnPsoGateState, slots: i32, frame: bool, long: bool) -> bool {
    // SAFETY: a state of ours.
    unsafe { pn_pso_gate_may_enter(s, slots, frame, long) }
}

#[test]
fn compiles_at_once_by_memory_and_maps() {
    let of = |mb, maps, cap| pn_pso_gate_slots(mb, maps, 65530, cap);
    assert_eq!(pn_pso_gate_cap_default(true), 1, "Turnip");
    assert_eq!(pn_pso_gate_cap_default(false), PN_PSO_GATE_CAP);
    assert_eq!(
        of(6430, 10616, 1),
        1,
        "Turnip with memory and maps to spare"
    );
    assert_eq!(pn_pso_gate_slots(0, -1, 0, 4), 4, "nothing known: the cap");
    for (mb, cap, n, why) in [
        (1700, 4, 1, "the market's 1.7 GB"),
        (2048, 4, 1, "at the free share"),
        (2048 + 512, 4, 2, "512 MiB more"),
        (6430, 4, 4, "a fresh start"),
        (6430, 2, 2, "DM_VK_PSO_SLOTS=2"),
        (6430, 0, 1, "a cap under 1"),
        (6430, -3, 1, "a cap under 1"),
        (64000, 99, PN_PSO_GATE_CAP_MAX, "the cap's own limit"),
    ] {
        assert_eq!(pn_pso_gate_slots(mb, -1, 0, cap), n, "{why}");
    }
    assert_eq!(of(6430, 10616, 4), 4, "16 % of the maps");
    assert_eq!(of(6430, 33600, 4), 2, "the market's: 15,500 to the budget");
    assert_eq!(of(6430, 49200, 4), 1, "past the budget");
    assert_eq!(
        of(6430, 65530, 4),
        1,
        "at the limit: the frame's must be made"
    );
    for maps in (0..65530).step_by(101) {
        assert!(of(6430, maps + 101, 4) <= of(6430, maps, 4), "{maps}");
    }
    for mb in (1..8000).step_by(37) {
        let of = |mb| pn_pso_gate_slots(mb, -1, 0, 4);
        assert!(of(mb + 37) >= of(mb), "{mb}");
    }
}

#[test]
fn who_may_enter() {
    let idle = PnPsoGateState::default();
    let busy = PnPsoGateState { busy: 1, ..idle };
    // (state, slots, what may start: the frame's, one ahead, the frame's long one, a long one ahead)
    for (s, slots, may, why) in [
        (idle, 4, [true; 4], "an idle gate"),
        (busy, 1, [false; 4], "one slot taken"),
        (
            busy,
            2,
            [true, true, false, false],
            "a second slot; a long one waits",
        ),
        (
            PnPsoGateState {
                frame_wait: 1,
                ..busy
            },
            2,
            [true, false, false, false],
            "the frame's waits",
        ),
        (
            PnPsoGateState {
                heavy_busy: 1,
                ..busy
            },
            4,
            [false; 4],
            "a long one runs alone",
        ),
        (
            PnPsoGateState {
                frame_heavy_wait: 1,
                ..busy
            },
            4,
            [false; 4],
            "the gate drains for the frame's long one",
        ),
        (
            PnPsoGateState {
                spec_heavy_wait: 1,
                ..busy
            },
            4,
            [true, false, false, false],
            "for one ahead only what is ahead",
        ),
    ] {
        let got = [(true, false), (false, false), (true, true), (false, true)]
            .map(|(frame, long)| may_enter(&s, slots, frame, long));
        assert_eq!(got, may, "{why}");
    }
    let waits = PnPsoGateState {
        frame_wait: 1,
        ..idle
    };
    assert!(
        !may_enter(&waits, 4, false, true),
        "a long one ahead of the frame's"
    );
}

#[derive(Clone, Copy)]
struct Compile {
    frame: bool,
    long: bool,
    ticks: u32,
}

/// Threads hold the oldest compiles of each kind; each tick the gate lets waiting ones in, the running ones advance. The
/// tick the last of the frame's ended, the most at once, and how many ahead began while one of the frame's waited.
fn run(all: &[Compile], slots: i32, [frames, aheads]: [usize; 2]) -> (u32, i32, u32) {
    let mut left: Vec<u32> = all.iter().map(|c| c.ticks).collect();
    let (mut running, mut waiting) = (Vec::new(), (0..all.len()).collect::<Vec<usize>>());
    let (mut last, mut most, mut early) = (0, 0, 0);
    let mut tick = 0;
    while !(running.is_empty() && waiting.is_empty()) {
        tick += 1;
        let held: Vec<usize> = [(true, frames), (false, aheads)]
            .into_iter()
            .flat_map(|(frame, threads)| {
                let of = waiting
                    .iter()
                    .copied()
                    .filter(move |i| all[*i].frame == frame);
                of.take(threads).collect::<Vec<_>>()
            })
            .collect();
        let state = |running: &[usize], held: &[usize]| {
            let count = |set: &[usize], is: fn(&Compile) -> bool| {
                set.iter().filter(|i| is(&all[**i])).count() as i32
            };
            PnPsoGateState {
                busy: running.len() as i32,
                heavy_busy: count(running, |c| c.long),
                frame_wait: count(held, |c| c.frame && !c.long),
                frame_heavy_wait: count(held, |c| c.frame && c.long),
                spec_wait: count(held, |c| !c.frame && !c.long),
                spec_heavy_wait: count(held, |c| !c.frame && c.long),
            }
        };
        let mut asking = held.clone();
        asking.sort_unstable(); // (in the order they came)
        let mut still = held;
        for i in asking {
            let others: Vec<usize> = still.iter().copied().filter(|o| *o != i).collect();
            let s = state(&running, &others);
            if may_enter(&s, slots, all[i].frame, all[i].long) {
                early += u32::from(!all[i].frame && s.frame_wait + s.frame_heavy_wait > 0);
                running.push(i);
                still = others;
                waiting.retain(|w| *w != i);
            }
        }
        most = most.max(running.len() as i32);
        running.retain(|i| {
            left[*i] -= 1;
            if left[*i] == 0 && all[*i].frame {
                last = tick;
            }
            left[*i] > 0
        });
        assert!(tick < 100_000, "the gate lets nobody in");
    }
    (last, most, early)
}

/// The prewarm's list of 700, begun at the title screen, and the market's 300 misses, 5 ticks each and some long.
#[test]
fn the_frames_backlog_goes_before_the_prewarm() {
    let compile = |frame, long| Compile {
        frame,
        long,
        ticks: 5,
    };
    let ahead = (0..700).map(|i| compile(false, i % 50 == 7));
    let market = (0..300).map(|i| compile(true, i % 60 == 3));
    let all: Vec<Compile> = ahead.chain(market).collect();
    let (one, most, early) = run(&all, 1, [2, 4]);
    assert_eq!((most, early), (1, 0));
    assert!(one <= 300 * 5 + 5, "in its own compile time: {one}");
    let (two, most, early) = run(&all, 2, [2, 4]);
    assert!(most <= 2 && early == 0);
    assert!(two < one * 3 / 4, "{two} against {one}");
    assert!(one < 1000 * 5 / 2, "the mutex took them in arrival order");
}

const MS: u64 = 1_000_000;

/// One thread takes the jobs (when they come, how long they take, both in ms) from the queue, or in arrival order. When
/// each was made, and how often the oldest had its turn.
fn made(jobs: &[(u64, u64)], ordered: bool) -> (Vec<u64>, usize) {
    const BY_COST: Option<fn(&usize) -> u32> = None;
    let mut queue = Queue::default();
    let (mut done, mut turns) = (vec![0; jobs.len()], 0);
    let (mut now, mut next) = (0, 0);
    for _ in 0..jobs.len() {
        if queue.is_empty() {
            now = now.max(jobs[next].0);
        }
        while let Some((since, cost)) = jobs.get(next).filter(|j| j.0 <= now) {
            queue.push(Job {
                what: next,
                since: since * MS,
                cost: if ordered { *cost } else { 0 }, // (the first of equal ones)
            });
            next += 1;
        }
        let (job, oldest) = queue.take(now * MS, BY_COST).unwrap();
        let took = jobs[job.what].1;
        now += took;
        done[job.what] = now;
        turns += usize::from(oldest);
        queue.made(oldest, took * MS, now * MS - job.since);
    }
    (done, turns)
}

/// 552 pipelines within 2.8 s, every tenth with a slow shader (~1.9 s): in arrival order most of the cheap ones waited
/// behind those.
#[test]
fn most_of_the_market_is_made_five_times_sooner() {
    let jobs: Vec<_> = (0..552)
        .map(|i| (i / 2 * 10, if i % 10 == 4 { 1900 } else { 10 }))
        .collect();
    let ((ordered, turns), (arrival, _)) = (made(&jobs, true), made(&jobs, false));
    let by = |done: &[u64], percent: usize| {
        let mut all = done.to_vec();
        all.sort_unstable();
        all[(all.len() * percent).div_ceil(100) - 1]
    };
    assert_eq!(by(&ordered, 100), by(&arrival, 100), "the same work");
    for percent in [50, 90] {
        let (now, before) = (by(&ordered, percent), by(&arrival, percent));
        assert!(now * 5 < before, "{percent} %: {now} against {before}");
    }
    assert!(turns > 0, "the slow ones had their turns");
}

/// Cheap ones that never stop coming do not starve a slow one, nor does it hold any of them up twice.
#[test]
fn a_slow_one_waits_the_fair_time() {
    let cheap = (0..2000).map(|i| (i * 10, 10));
    let jobs: Vec<_> = std::iter::once((0, 1900)).chain(cheap).collect();
    let (done, _) = made(&jobs, true);
    assert!(done[0] <= 2000 + 1900 + 10, "{}", done[0]);
    let longest = done.iter().zip(&jobs).skip(1).map(|(d, j)| d - j.0).max();
    assert!(longest.unwrap() <= 1900 + 2000 + 20, "{longest:?}");
}
