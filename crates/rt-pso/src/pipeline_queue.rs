// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pipelines draws and dispatches wait for, and which is made next: the one that brings back the most skipped draws
//! for its time, but the oldest in its turn once it has waited [`PN_PSO_GATE_FAIR_MS`].
//!
//! While a pipeline is missing each frame skips its draws. With one maker, all of them together skip the fewest when they
//! are made by draws a second over the time each takes, the largest first (Smith's rule for the weighted sum of completion
//! times). By the time alone, as before, a pipeline of one distant draw went before that of a character's fifty. What was
//! drawn once and is gone from the picture gets no more draws, so its share falls and it goes back by itself.
//! `DM_VK_PSO_ORDER=0`: the one of least predicted cost.

use crate::pso_gate::{PN_PSO_GATE_FAIR_MS, pn_pso_gate_take_oldest};

const FAIR_NS: u64 = PN_PSO_GATE_FAIR_MS * 1_000_000;

/// A pipeline to be made, since when it is missing, and its predicted cost: the SPIR-V bytes of its stages. A part's
/// compile on Turnip grew with them (25-170 ms under 70 KB, 1.6-3.8 s for shaders of 88-130 KB).
#[derive(Debug)]
pub struct Job<T> {
    pub what: T,
    pub since: u64,
    pub cost: u64,
}

/// What a shader known to compile long adds to a cost: after every unknown one.
/// cbindgen:ignore
pub const LONG: u64 = 64 << 20;
/// The cost of a shader whose module's size is not known.
/// cbindgen:ignore
pub const UNKNOWN: u64 = 65536;

/// What a compile takes beside what grows with its shaders, as bytes of them.
const BASE: u64 = 32 << 10;
/// A pipeline that is missing for less than this, in ns, has no rate yet: a frame or two.
const YOUNG: u64 = 50_000_000;

/// The predicted time it takes to bring back one draw a second, the least first; one known to compile long after all others.
fn worth<T>(j: &Job<T>, now: u64, skipped: u32) -> (bool, f64) {
    let age = now.saturating_sub(j.since).max(YOUNG) as f64;
    let cost = (j.cost % LONG + BASE) as f64;
    (j.cost >= LONG, cost * age / f64::from(skipped.max(1)))
}

/// How many were taken for one reason, and how long they had waited until they were made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Taken {
    pub count: u64,
    pub waited_ns: u64,
}

impl Taken {
    pub fn mean_ms(&self) -> f64 {
        match self.count {
            0 => 0.0,
            n => self.waited_ns as f64 / 1e6 / n as f64,
        }
    }
}

/// The jobs in the order they came.
#[derive(Debug)]
pub struct Queue<T> {
    jobs: Vec<Job<T>>,
    /// Compile time of the cheapest ones over that of the oldest ones, in ns: above 0 the oldest may have its turn.
    credit: i64,
    pub cheapest: Taken,
    pub oldest: Taken,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            jobs: Vec::new(),
            credit: 0,
            cheapest: Taken::default(),
            oldest: Taken::default(),
        }
    }
}

impl<T> Queue<T> {
    pub fn push(&mut self, job: Job<T>) {
        self.jobs.push(job);
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// The next one, and whether it is the oldest (the best may be that too). `skipped`: the draws skipped for one so far,
    /// None: it goes by the cost alone.
    pub fn take(
        &mut self,
        now: u64,
        skipped: Option<impl Fn(&T) -> u32>,
    ) -> Option<(Job<T>, bool)> {
        let waited = now.saturating_sub(self.jobs.first()?.since);
        let at = if pn_pso_gate_take_oldest(waited, FAIR_NS, self.credit) {
            0
        } else if let Some(skipped) = skipped {
            let worths = self
                .jobs
                .iter()
                .map(|j| worth(j, now, skipped(&j.what)))
                .enumerate();
            let order = |a: &(bool, f64), b: &(bool, f64)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1));
            worths.min_by(|(_, a), (_, b)| order(a, b))?.0
        } else {
            let costs = self.jobs.iter().enumerate();
            costs.min_by_key(|(_, j)| j.cost)?.0
        };
        Some((self.jobs.remove(at), at == 0))
    }

    /// The cheapest one, of several the last that came.
    pub fn take_cheapest(&mut self) -> Option<Job<T>> {
        let costs = self.jobs.iter().enumerate().rev();
        let at = costs.min_by_key(|(_, j)| j.cost)?.0;
        Some(self.jobs.remove(at))
    }

    /// Takes back one that no thread has yet.
    pub fn take_back(&mut self, is: impl Fn(&T) -> bool) -> Option<Job<T>> {
        let at = self.jobs.iter().position(|j| is(&j.what))?;
        Some(self.jobs.remove(at))
    }

    /// One of [`take`](Self::take) is made: it took `took_ns`, `waited_ns` after it was missing.
    pub fn made(&mut self, was_oldest: bool, took_ns: u64, waited_ns: u64) {
        let (of, credit) = if was_oldest {
            (&mut self.oldest, self.credit - took_ns as i64)
        } else {
            (&mut self.cheapest, self.credit + took_ns as i64)
        };
        of.count += 1;
        of.waited_ns += waited_ns;
        // (cheap time saved up while nothing was old does not buy a run of oldest ones later)
        self.credit = credit.min(FAIR_NS as i64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BY_COST: Option<fn(&usize) -> u32> = None;

    fn queue(costs: &[u64]) -> Queue<usize> {
        let mut q = Queue::default();
        for (i, cost) in costs.iter().enumerate() {
            q.push(Job {
                what: i,
                since: i as u64,
                cost: *cost,
            });
        }
        q
    }

    #[test]
    fn the_cheapest_first_and_the_oldest_in_its_turn() {
        let mut q = queue(&[90, 10, 10, 50]);
        let mut take = |now| q.take(now, BY_COST).map(|(j, oldest)| (j.what, oldest));
        assert_eq!(take(5), Some((1, false)), "the first of the two cheapest");
        assert_eq!(take(FAIR_NS), Some((0, true)), "waited long enough");
        q.made(true, 7, 100);
        assert_eq!(q.take(2 * FAIR_NS, BY_COST).unwrap().0.what, 2, "not twice in a row");
        q.made(false, 7, 20);
        q.made(false, 3 * FAIR_NS, 40);
        assert_eq!(q.credit, FAIR_NS as i64);
        assert_eq!(
            q.oldest,
            Taken {
                count: 1,
                waited_ns: 100
            }
        );
        assert_eq!(
            q.cheapest,
            Taken {
                count: 2,
                waited_ns: 60
            }
        );
        assert_eq!(q.take(0, BY_COST).unwrap().0.what, 3);
        assert!(q.is_empty() && q.take(0, BY_COST).is_none());
    }

    #[test]
    fn a_lane_and_a_job_taken_back() {
        let mut q = queue(&[20, 10, 10]);
        assert_eq!(q.take_back(|w| *w == 0).unwrap().what, 0);
        assert!(q.take_back(|w| *w == 0).is_none());
        assert_eq!(q.take_cheapest().unwrap().what, 2, "the last that came");
        assert_eq!(q.take_cheapest().unwrap().what, 1);
        assert!(q.take_cheapest().is_none());
    }

    #[test]
    fn what_brings_back_the_most_draws_first() {
        const MS: u64 = 1_000_000;
        // (cost, draws skipped) of four that are missing since 0
        let of = [(40_000, 3), (90_000, 900), (1_000, 1), (LONG + 90_000, 9000)];
        let mut q = queue(&of.map(|o| o.0));
        let mut take = |now| {
            let (j, _) = q.take(now, Some(|i: &usize| of[*i].1)).unwrap();
            j.what
        };
        assert_eq!(take(100 * MS), 1, "a character's, not the cheapest");
        assert_eq!((take(100 * MS), take(100 * MS)), (0, 2));
        assert_eq!(take(100 * MS), 3, "one that takes seconds holds up no other");
        // drawn 900 times in its first second and never since, against 5 draws a frame now
        let mut q = Queue::default();
        for (what, since) in [(0, 0), (1, 9_900 * MS)] {
            q.push(Job { what, since, cost: 50_000 });
        }
        q.credit = -1; // (not the oldest one's turn)
        let skipped = |i: &usize| [900, 30][*i];
        assert_eq!(q.take(10_000 * MS, Some(skipped)).unwrap().0.what, 1);
    }

    /// A scene that comes into view at once: a few pipelines have most of its draws. One thread makes them, and each frame
    /// skips the draws of those that are missing.
    #[test]
    fn a_new_scene_skips_far_fewer_draws() {
        const FRAME: u64 = 16_666_667;
        let run = |by_draws: bool| -> u64 {
            let mut rng = 7u64;
            let mut some = |n: u64| {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (rng >> 33) % n
            };
            // draws a frame: 1 to 100, few of them many; SPIR-V: 4 to 60 KB; 40 to 100 ms each
            let all: Vec<(u32, u64)> = (0..120)
                .map(|_| ((100 / (1 + some(100))) as u32, 4096 + some(56 << 10)))
                .collect();
            let mut q = queue(&all.iter().map(|a| a.1).collect::<Vec<_>>());
            q.jobs.iter_mut().for_each(|j| j.since = 0);
            let mut skipped = vec![0u32; all.len()];
            let mut missing = vec![true; all.len()];
            let (mut now, mut done) = (0, 0);
            let mut making: Option<(usize, bool, u64)> = None;
            while missing.contains(&true) {
                for (i, a) in all.iter().enumerate().filter(|(i, _)| missing[*i]) {
                    skipped[i] += a.0;
                }
                now += FRAME;
                while done <= now {
                    if let Some((i, oldest, took)) = making.take() {
                        missing[i] = false;
                        q.made(oldest, took, done);
                    }
                    let of = |i: &usize| skipped[*i];
                    let Some((j, oldest)) = q.take(done, by_draws.then_some(of)) else {
                        break;
                    };
                    let took = 40_000_000 + j.cost * 1000;
                    done += took;
                    making = Some((j.what, oldest, took));
                }
            }
            skipped.iter().map(|s| u64::from(*s)).sum()
        };
        let (by_cost, by_draws) = (run(false), run(true));
        assert!(by_draws * 10 < by_cost * 6, "{by_draws} against {by_cost}");
    }
}
