// SPDX-License-Identifier: GPL-3.0-only
//! Pool lookup adapted from nx2android c9e4ba2d. Store live-list positions, never
//! image pointers. Storage aliases can cross pools, so index their addresses too.
use std::collections::BTreeSet;
use std::ops::Range;

#[derive(Default)]
pub(super) struct ImageIndex {
    generation: u64,
    slots: Vec<(usize, Option<Range<u64>>)>,
    pools: BTreeSet<(usize, usize)>,
    starts: BTreeSet<(u64, usize)>,
    longest: u64,
}

impl ImageIndex {
    fn insert(&mut self, i: usize) {
        let (pool, range) = &self.slots[i];
        self.pools.insert((*pool, i));
        if let Some(r) = range {
            self.longest = self.longest.max(r.end - r.start);
            self.starts.insert((r.start, i));
        }
    }

    fn remove(&mut self, i: usize) {
        let (pool, range) = &self.slots[i];
        self.pools.remove(&(*pool, i));
        if let Some(r) = range {
            self.starts.remove(&(r.start, i));
        }
    }

    // Each append advances live_gen once. A pool reassignment or an unobserved
    // removal (e.g. background trim) breaks that equality, forcing a rebuild.
    pub(super) fn sync(
        &mut self,
        generation: u64,
        n: usize,
        mut read: impl FnMut(usize) -> (usize, Option<Range<u64>>),
    ) {
        if n < self.slots.len()
            || generation.wrapping_sub(self.generation) != (n - self.slots.len()) as u64
        {
            *self = Self::default();
        }
        for i in self.slots.len()..n {
            self.slots.push(read(i));
            self.insert(i);
        }
        self.generation = generation;
    }

    pub(super) fn removed(
        &mut self,
        generation: u64,
        n: usize,
        i: usize,
        moved: impl FnOnce() -> (usize, Option<Range<u64>>),
    ) {
        let Some(pending) = (n + 1).checked_sub(self.slots.len()) else {
            return;
        };
        if generation.wrapping_sub(self.generation) != pending as u64 + 1 {
            return; // an unobserved change will force sync to rebuild
        }
        if pending != 0 {
            // At least one append since the last query. The last slot was outside
            // our prefix. Only read it if the swap brought it into that prefix.
            if i < self.slots.len() {
                self.remove(i);
                self.slots[i] = moved();
                self.insert(i);
            }
            self.generation = generation.wrapping_sub((pending - 1) as u64);
            return;
        }
        let last = self.slots.len() - 1;
        self.remove(i);
        if i != last {
            self.remove(last);
        }
        self.slots.swap_remove(i);
        if i != last {
            self.insert(i);
        }
        self.generation = generation;
    }

    pub(super) fn next(&self, pool: usize, from: usize) -> Option<usize> {
        self.pools
            .range((pool, from)..=(pool, usize::MAX))
            .next()
            .map(|&(_, i)| i)
    }

    pub(super) fn overlaps(&self, r: &Range<u64>) -> Vec<usize> {
        let first = r.start.saturating_sub(self.longest);
        let mut hits: Vec<_> = self
            .starts
            .range((first, 0)..(r.end, 0))
            .filter_map(|&(_, i)| {
                self.slots[i]
                    .1
                    .as_ref()
                    .filter(|old| old.end > r.start)
                    .map(|_| i)
            })
            .collect();
        // Match the original reverse sweep: swap_remove never moves an unvisited image.
        hits.sort_unstable_by(|a, b| b.cmp(a));
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_live_scan_after_streaming_and_handoffs() {
        let mut index = ImageIndex::default();
        let mut live: Vec<(usize, Option<Range<u64>>)> = Vec::new();
        let mut generation = 0;
        let mut seed = 41u32;
        let mut draw = |n| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % n
        };
        for _ in 0..10000 {
            let op = draw(10);
            if live.is_empty() || op < 5 {
                let start = draw(512) as u64;
                let range = (draw(4) != 0).then(|| start..start + 1 + draw(32) as u64);
                live.push((draw(8), range));
                generation += 1;
            } else if op < 9 {
                let i = draw(live.len());
                live.swap_remove(i);
                generation += 1;
                if op != 8 {
                    index.removed(generation, live.len(), i, || live[i].clone());
                } // background trim bypasses the index
            } else {
                let i = draw(live.len());
                live[i].0 = draw(8);
                generation += 1;
            }
            if draw(3) == 0 {
                continue;
            }
            index.sync(generation, live.len(), |i| live[i].clone());
            let pool = draw(8);
            let from = draw(live.len() + 1);
            assert_eq!(
                index.next(pool, from),
                (from..live.len()).find(|&i| live[i].0 == pool)
            );
            let start = draw(512) as u64;
            let range = start..start + 8;
            let expected: Vec<_> = (0..live.len())
                .rev()
                .filter(|&i| {
                    live[i]
                        .1
                        .as_ref()
                        .is_some_and(|old| old.start < range.end && old.end > range.start)
                })
                .collect();
            assert_eq!(index.overlaps(&range), expected);
        }
    }

    #[test]
    fn pool_walk_keeps_held_images_and_visits_swapped_slots() {
        let mut index = ImageIndex::default();
        let mut live = vec![(1, false), (1, true), (2, false), (1, false), (1, false)];
        let mut generation = 5;
        index.sync(generation, live.len(), |i| (live[i].0, None));
        let mut from = 0;
        while let Some(i) = index.next(1, from) {
            if live[i].1 {
                from = i + 1;
                continue;
            }
            live.swap_remove(i);
            generation += 1;
            index.removed(generation, live.len(), i, || unreachable!());
            index.sync(generation, live.len(), |_| panic!("unexpected rescan"));
        }
        assert_eq!(live, [(2, false), (1, true)]);
    }
}
