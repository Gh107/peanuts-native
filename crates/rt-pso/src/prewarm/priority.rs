// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Which records of the list are worth making ahead (`DM_VK_PREWARM_PICK`): those many runs of the game asked for, and
//! those whose build is long. The others are in the driver's pipeline cache and cost a hit at their first use.
//!
//! `<list>.<driver>.cost`, beside the list, holds for each record made on this device its longest build and the runs that
//! asked for it. It counts for one shader library and one driver cache only; a record without an entry is made ahead.
//! After Asterwake's `vka_pwpriority.h`.

use super::record::layout;
use std::collections::HashMap;

const MAGIC: &[u8; 8] = b"PNPWCST1";
const HEAD: usize = 32;
const ENTRY: usize = 20;
/// The longest file read.
pub const FILE_MOST: usize = HEAD + ENTRY * (1 << 18);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    pub peak_ms: u32,
    /// The runs in which the game asked for it.
    pub sessions: u32,
    /// Made with the pipeline cache there is: its next build is a hit.
    pub built: bool,
    /// Counted for this run; not in the file.
    used: bool,
}

impl Cost {
    /// Each doubling of the runs adds one weight.
    fn score(&self) -> u64 {
        (u64::from(self.peak_ms) + 1) * u64::from(u32::BITS - self.sessions.leading_zeros())
    }
}

#[derive(Default)]
pub struct Costs {
    all: HashMap<u64, Cost>,
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*d.get(at..)?.first_chunk::<4>()?))
}

fn u64_at(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*d.get(at..)?.first_chunk::<8>()?))
}

impl Costs {
    /// A record was made in `ns`, or the game asked for it for the first time (`requested`; both, when it had to wait).
    /// Whether the file is to change.
    pub fn observe(&mut self, hash: u64, ns: Option<u64>, requested: bool) -> bool {
        let c = self.all.entry(hash.max(1)).or_default();
        let before = *c;
        if let Some(ns) = ns {
            c.built = true;
            c.peak_ms = c
                .peak_ms
                .max(u32::try_from(ns / 1_000_000).unwrap_or(u32::MAX));
        }
        if requested && !c.used {
            c.used = true;
            c.sessions = c.sessions.saturating_add(1);
        }
        *c != before
    }

    /// The file's entries for records `known` to the list. `warm`: the driver's pipeline cache was read back; without it
    /// no record counts as built, or its first use would be a whole build on the frame path.
    pub fn read(
        d: &[u8],
        library: u64,
        cache: u64,
        warm: bool,
        known: impl Fn(u64) -> bool,
    ) -> Result<Self, &'static str> {
        if d.get(..8) != Some(&MAGIC[..]) {
            return Err("not a file of this form");
        }
        let head = (u32_at(d, 8), u32_at(d, 12), u64_at(d, 16), u64_at(d, 24));
        let (Some(n), Some(of), Some(of_library), Some(of_cache)) = head else {
            return Err("short");
        };
        if of != layout() {
            return Err("of another list layout");
        }
        if (of_library, of_cache) != (library, cache) {
            return Err("of another shader library or driver");
        }
        if d.len() as u64 != HEAD as u64 + u64::from(n) * ENTRY as u64 {
            return Err("short");
        }
        let mut all = HashMap::new();
        for e in d[HEAD..].chunks_exact(ENTRY) {
            let read = (u64_at(e, 0), u32_at(e, 8), u32_at(e, 12), u32_at(e, 16));
            let (Some(hash @ 1..), Some(peak_ms), Some(sessions), Some(built @ 0..=1)) = read
            else {
                return Err("damaged");
            };
            if known(hash) {
                let cost = Cost {
                    peak_ms,
                    sessions,
                    built: warm && built == 1,
                    used: false,
                };
                all.insert(hash, cost);
            }
        }
        Ok(Self { all })
    }

    pub fn file(&self, library: u64, cache: u64) -> Vec<u8> {
        let mut all: Vec<_> = self.all.iter().collect();
        all.sort_unstable_by_key(|(hash, _)| **hash);
        all.truncate((FILE_MOST - HEAD) / ENTRY);
        let mut out = MAGIC.to_vec();
        out.extend((all.len() as u32).to_le_bytes());
        out.extend(layout().to_le_bytes());
        out.extend(library.to_le_bytes());
        out.extend(cache.to_le_bytes());
        for (hash, c) in all {
            out.extend(hash.to_le_bytes());
            for v in [c.peak_ms, c.sessions, c.built.into()] {
                out.extend(v.to_le_bytes());
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    fn of(&self, hash: u64) -> Option<&Cost> {
        self.all.get(&hash.max(1))
    }

    pub fn score(&self, hash: u64) -> u64 {
        self.of(hash).map_or(0, Cost::score)
    }

    pub fn sessions(&self, hash: u64) -> u32 {
        self.of(hash).map_or(0, |c| c.sessions)
    }

    /// The runs a record needs: `percent` of the most any has, one at least.
    pub fn least_sessions(&self, percent: u32) -> u32 {
        let most = self.all.values().map(|c| c.sessions).max().unwrap_or(0);
        let least = u64::from(most) * u64::from(percent.min(100)) / 100;
        (least as u32).max(1)
    }

    /// Whether a record that need not be made ahead for its kind is: one not made with this pipeline cache, one enough runs
    /// asked for, or one whose build is long. (A long build no run asked for was its first, over a cold cache.)
    pub fn keeps(&self, hash: u64, least_sessions: u32, least_ms: u32) -> bool {
        self.of(hash).is_none_or(|c| {
            !c.built || c.sessions >= least_sessions || c.sessions > 0 && c.peak_ms >= least_ms
        })
    }
}

/// A record that may be made ahead.
#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    /// Where it starts in the list.
    pub at: usize,
    pub score: u64,
    /// The order without costs: mesh pipelines ([`MESH_LANE`]), compute, graphics, then the seed's compute never used.
    pub lane: u8,
}

pub const MESH_LANE: u8 = 0;

/// At most `most` of them: those with the highest scores, but each fourth is the next one in the order without costs, so
/// that new records get their turn. Mesh pipelines come first (one thread makes them), else in the order they were taken;
/// and how many of them are mesh pipelines.
pub fn pick(all: &[Candidate], most: usize) -> (Vec<usize>, u32) {
    let mut plain: Vec<usize> = (0..all.len()).collect();
    plain.sort_by_key(|&i| all[i].lane); // (stable: each lane in the list's order)
    let mut best = plain.clone();
    best.sort_by_key(|&i| std::cmp::Reverse(all[i].score));
    let mut taken = vec![false; all.len()];
    let (mut plain, mut best) = (plain.into_iter(), best.into_iter());
    let mut picked = Vec::with_capacity(all.len().min(most));
    while picked.len() < all.len().min(most) {
        let from = if picked.len() % 4 == 3 {
            &mut plain
        } else {
            &mut best
        };
        let Some(i) = from.find(|&i| !taken[i]) else {
            break;
        };
        taken[i] = true;
        picked.push(i);
    }
    picked.sort_by_key(|&i| all[i].lane != MESH_LANE);
    let mesh = picked.iter().filter(|&&i| all[i].lane == MESH_LANE);
    let mesh = mesh.count() as u32;
    (picked.into_iter().map(|i| all[i].at).collect(), mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn a_run_counts_once_and_a_build_ahead_not_at_all() {
        let mut c = Costs::default();
        assert!(c.observe(7, Some(12 * MS + 999_999), false)); // made ahead
        assert_eq!((c.sessions(7), c.score(7)), (0, 0));
        assert!(!c.observe(7, Some(3 * MS), false)); // a shorter build changes nothing
        assert!(c.observe(7, None, true));
        for _ in 0..3 {
            assert!(!c.observe(7, None, true));
        }
        assert_eq!((c.sessions(7), c.score(7)), (1, 13));
        assert!(c.observe(7, Some(20 * MS), true));
        assert_eq!((c.sessions(7), c.score(7)), (1, 21));
        assert!(c.observe(8, Some(u64::MAX), true));
        assert_eq!(c.score(8), 1 << 32);
        c.all.get_mut(&8).unwrap().sessions = u32::MAX;
        assert_eq!(c.score(8), 32 << 32); // no overflow
    }

    #[test]
    fn the_file_counts_for_its_library_and_driver_and_the_next_run_adds_to_it() {
        let mut c = Costs::default();
        c.observe(7, Some(60 * MS), true);
        c.observe(9, Some(2 * MS), false);
        let file = c.file(5, 6);
        let read =
            |d: &[u8], library, cache, warm| Costs::read(d, library, cache, warm, |h| h != 9);
        let mut back = Costs::read(&file, 5, 6, true, |_| true).unwrap();
        assert_eq!((back.len(), back.file(5, 6)), (2, file.clone()));
        assert!(back.observe(7, None, true)); // another run
        assert_eq!(back.sessions(7), 2);
        assert_eq!(read(&file, 5, 6, true).unwrap().len(), 1); // the list no longer has 9
        assert!(read(&file, 4, 6, true).is_err() && read(&file, 5, 7, true).is_err());
        for cut in [0, 7, 20, 31, file.len() - 1] {
            assert!(read(&file[..cut], 5, 6, true).is_err(), "{cut}");
        }
        for at in [0, 8, 12, HEAD + 16] {
            let mut bad = file.clone();
            bad[at] ^= 2;
            assert!(read(&bad, 5, 6, true).is_err(), "{at}");
        }
        // over a cold pipeline cache its demand is known, but nothing counts as built
        let cold = Costs::read(&file, 5, 6, false, |_| true).unwrap();
        assert!(cold.keeps(9, 1, 50) && cold.sessions(7) == 1);
    }

    #[test]
    fn unknown_records_are_kept_and_those_built_but_unused_are_not() {
        let mut c = Costs::default();
        c.observe(1, Some(900 * MS), false); // never asked for: its long build was the cold one
        c.observe(2, Some(MS), true);
        c.observe(3, Some(50 * MS), true);
        c.observe(4, Some(MS), true);
        c.all.get_mut(&4).unwrap().sessions = 25;
        assert_eq!(c.least_sessions(12), 3);
        assert_eq!((c.least_sessions(0), c.least_sessions(100)), (1, 25));
        let kept = [1, 2, 3, 4, 5].map(|h| c.keeps(h, 3, 50));
        assert_eq!(kept, [false, false, true, true, true]);
        assert_eq!(Costs::default().least_sessions(12), 1);
    }

    fn candidates(of: &[(u8, u64)]) -> Vec<Candidate> {
        let one = |(i, &(lane, score)): (usize, &(u8, u64))| Candidate {
            at: 100 + i,
            score,
            lane,
        };
        of.iter().enumerate().map(one).collect()
    }

    #[test]
    fn the_best_are_picked_first_and_each_fourth_from_the_plain_order() {
        // graphics with rising scores, then compute without one
        let all = candidates(&[(2, 0), (2, 1), (2, 2), (2, 3), (2, 4), (1, 0), (3, 0)]);
        assert_eq!(pick(&all, 4), (vec![104, 103, 102, 105], 0));
        // all of them: none twice, none missing
        let (places, _) = pick(&all, 99);
        assert_eq!(places, [104, 103, 102, 105, 101, 100, 106]);
        assert_eq!(pick(&all, 0), (vec![], 0));
        assert_eq!(pick(&[], 5), (vec![], 0));
    }

    #[test]
    fn mesh_pipelines_come_first_after_the_choice_and_are_counted_again() {
        let all = candidates(&[(0, 0), (0, 9), (2, 8), (0, 0), (2, 7), (1, 6)]);
        assert_eq!(pick(&all, 3), (vec![101, 102, 104], 1)); // two mesh records left out
        assert_eq!(pick(&all, 4), (vec![101, 100, 102, 104], 2)); // the fourth is the plain order's
        // without any cost it is the plain order
        let new = candidates(&[(2, 0), (0, 0), (1, 0), (2, 0), (0, 0)]);
        assert_eq!(pick(&new, 5), (vec![101, 104, 102, 100, 103], 2));
    }
}
