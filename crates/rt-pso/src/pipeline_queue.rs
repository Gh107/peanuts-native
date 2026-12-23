// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pipelines draws and dispatches wait for, and which is made next: the one of least predicted cost, so that a long
//! one does not hold up many short ones, but the oldest in its turn once it has waited [`PN_PSO_GATE_FAIR_MS`].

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

    /// The next one, and whether it is the oldest (the cheapest may be that too).
    pub fn take(&mut self, now: u64) -> Option<(Job<T>, bool)> {
        let waited = now.saturating_sub(self.jobs.first()?.since);
        let at = if pn_pso_gate_take_oldest(waited, FAIR_NS, self.credit) {
            0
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
        let mut take = |now| q.take(now).map(|(j, oldest)| (j.what, oldest));
        assert_eq!(take(5), Some((1, false)), "the first of the two cheapest");
        assert_eq!(take(FAIR_NS), Some((0, true)), "waited long enough");
        q.made(true, 7, 100);
        assert_eq!(q.take(2 * FAIR_NS).unwrap().0.what, 2, "not twice in a row");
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
        assert_eq!(q.take(0).unwrap().0.what, 3);
        assert!(q.is_empty() && q.take(0).is_none());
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
}
