// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Rule L6, the proof: a colour attachment whose first draw in a pass covers every pixel (the
// stream shows only a candidate) may be loaded with DONT_CARE once a precise occlusion query on
// that draw has counted every sample of the render area for K frames in a row. The proof is
// checked again every RECHECK-th frame; the first frame that counts another number turns the rule
// off for that signature for the rest of the session. A precise query counts every passing
// fragment, overlaps included, so only an exact count is a proof, and only for a draw whose
// primitives do not overlap: the stream's candidate conditions must rule out the others.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Frames in a row a candidate must cover the whole render area before it is proved.
pub(crate) const PROOF_FRAMES: u32 = 8;
/// A proved candidate is measured again every this many frames.
pub(crate) const RECHECK_FRAMES: u32 = 64;
/// Signatures tracked at once; past this, new ones are not learned (they stay unproved).
pub(crate) const MAX_SIGNATURES: usize = 4096;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum State {
    /// Covered the area this many frames in a row.
    Learning(u32),
    /// Proved; frames since the last measurement.
    Proved(u32),
    /// A frame counted another number of samples: never again this session.
    Refused,
}

/// What the replay does with a candidate this frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Load the attachment (LOAD) and run the query on the first draw.
    Measure,
    /// Proved, not due for a check: DONT_CARE, no query.
    DontCare,
    /// Proved and due: DONT_CARE is not taken this frame, the query runs (LOAD).
    Recheck,
    /// Refused or not learnable: LOAD, no query.
    Load,
}

/// The L6 proofs of one session, by (pass signature, draw signature).
#[derive(Debug, Default)]
pub struct OverwriteProofs {
    states: HashMap<(u64, u64), State>,
}

impl OverwriteProofs {
    /// What to do with a candidate this frame.
    pub fn verdict(&self, pass: u64, draw: u64) -> Verdict {
        match self.states.get(&(pass, draw)) {
            None if self.states.len() >= MAX_SIGNATURES => Verdict::Load,
            None | Some(State::Learning(_)) => Verdict::Measure,
            Some(State::Proved(n)) if n.saturating_add(1) >= RECHECK_FRAMES => Verdict::Recheck,
            Some(State::Proved(_)) => Verdict::DontCare,
            Some(State::Refused) => Verdict::Load,
        }
    }

    /// Records the frame's outcome for a candidate: `samples` the query counted (`None`: no
    /// query this frame), `expected` = width x height x samples of the render area. The replay
    /// calls `verdict` and then this once per frame for every candidate, DONT_CARE frames
    /// included, so that a proof ages into its recheck.
    pub fn record(&mut self, pass: u64, draw: u64, samples: Option<u64>, expected: u64) {
        self.record_outcome(pass, draw, samples, expected);
    }

    /// Return true only on the first refusal, so completion can update its counter
    /// without looking the signature up again before and after the transition.
    fn record_outcome(
        &mut self,
        pass: u64,
        draw: u64,
        samples: Option<u64>,
        expected: u64,
    ) -> bool {
        let key = (pass, draw);
        let state = if self.states.len() >= MAX_SIGNATURES {
            // Keep existing proofs active without reserving space for an unknown signature.
            let Some(state) = self.states.get_mut(&key) else {
                return false;
            };
            state
        } else {
            self.states.entry(key).or_insert(State::Learning(0))
        };
        let covered = samples.map(|s| expected != 0 && s == expected);
        *state = match (*state, covered) {
            (State::Refused, _) => return false,
            (_, Some(false)) => State::Refused,
            (State::Learning(n), Some(true)) if n + 1 >= PROOF_FRAMES => State::Proved(0),
            (State::Learning(n), Some(true)) => State::Learning(n + 1),
            (State::Proved(_), Some(true)) => State::Proved(0),
            (State::Proved(n), None) => State::Proved(n.saturating_add(1)),
            // no query while learning: the streak breaks
            (State::Learning(_), None) => State::Learning(0),
        };
        *state == State::Refused
    }

    /// Permanently refuses a candidate for the rest of the session.
    pub fn refuse(&mut self, pass: u64, draw: u64) {
        self.record(pass, draw, Some(0), 1);
    }

    /// Signatures proved now, for the statistics.
    pub fn proved(&self) -> usize {
        self.states
            .values()
            .filter(|s| matches!(s, State::Proved(_)))
            .count()
    }
}

/// Process-global rule L6 proof counters for the shadow summary.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct L6Stats {
    pub candidates: u64,
    pub dont_care: u64,
    pub measured: u64,
    pub rechecked: u64,
    pub completed: u64,
    pub unavailable: u64,
    pub refused: u64,
    pub stale_gen: u64,
    pub proved: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct PendingL6 {
    pass: u64,
    draw: u64,
    expected: u64,
    epoch: u32,
}

/// Process-global rule L6 proof table and in-flight query bindings.
/// Kept separate from `PnRenderGraph` so the completion thread never touches owner-only state.
#[derive(Debug, Default)]
pub struct L6State {
    enabled: bool,
    epoch: u32,
    proofs: OverwriteProofs,
    pending: HashMap<usize, PendingL6>,
    staged: Option<(u64, u64, u64)>,
    last: Option<(u64, u64)>,
    stats: L6Stats,
}

impl L6State {
    pub fn on_create(&mut self, enabled: bool) {
        if enabled && !self.enabled {
            self.epoch = self.epoch.wrapping_add(1);
            self.proofs = OverwriteProofs::default();
            self.pending.clear();
            self.staged = None;
            self.last = None;
        } else if !enabled && self.enabled {
            self.pending.clear();
            self.staged = None;
            self.last = None;
        }
        self.enabled = enabled;
    }

    pub fn verdict_and_stage(
        &mut self,
        pass: u64,
        draw: u64,
        expected: u64,
        can_measure: bool,
    ) -> Verdict {
        self.stats.candidates += 1;
        let v = self.proofs.verdict(pass, draw);
        match v {
            Verdict::DontCare => {
                // Age immediately so DontCare frames progress toward Recheck.
                self.proofs.record(pass, draw, None, expected);
                self.staged = None;
                self.last = Some((pass, draw));
                self.stats.dont_care += 1;
            }
            Verdict::Measure | Verdict::Recheck => {
                if can_measure {
                    self.staged = Some((pass, draw, expected));
                    self.last = Some((pass, draw));
                    if v == Verdict::Measure {
                        self.stats.measured += 1;
                    } else {
                        self.stats.rechecked += 1;
                    }
                } else {
                    self.staged = None;
                    self.last = None;
                }
            }
            Verdict::Load => {
                self.staged = None;
                self.last = None;
            }
        }
        v
    }

    pub fn bind(&mut self, slot: usize) -> Option<u32> {
        let (pass, draw, expected) = self.staged.take()?;
        // The query ring can reuse a slot while a completion from its previous
        // owner is still in flight. Return a fresh token for every binding.
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;
        self.pending.insert(
            slot,
            PendingL6 {
                pass,
                draw,
                expected,
                epoch,
            },
        );
        Some(epoch)
    }

    pub fn complete(&mut self, slot: usize, epoch: u32, samples: Option<u64>) {
        let Some(p) = self.pending.get(&slot).copied() else {
            if epoch != self.epoch {
                self.stats.stale_gen += 1;
            }
            return;
        };
        if p.epoch != epoch {
            self.stats.stale_gen += 1;
            return;
        }
        self.pending.remove(&slot);
        if samples.is_none() {
            self.stats.unavailable += 1;
        }
        self.stats.completed += 1;
        if self
            .proofs
            .record_outcome(p.pass, p.draw, samples, p.expected)
        {
            self.stats.refused += 1;
        }
    }

    pub fn refuse_last(&mut self) {
        self.staged = None;
        if let Some((pass, draw)) = self.last.take()
            && self.proofs.record_outcome(pass, draw, Some(0), 1)
        {
            self.stats.refused += 1;
        }
    }

    pub fn stats(&self) -> L6Stats {
        let mut s = self.stats;
        s.proved = self.proofs.proved() as u64;
        s
    }

    pub fn epoch(&self) -> u32 {
        self.epoch
    }
}

static L6: OnceLock<Mutex<L6State>> = OnceLock::new();

fn with_l6<R>(f: impl FnOnce(&mut L6State) -> R) -> R {
    let mu = L6.get_or_init(|| Mutex::new(L6State::default()));
    let mut g = mu.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut g)
}

pub(crate) fn l6_on_create(enabled: bool) {
    with_l6(|s| s.on_create(enabled));
}

pub(crate) fn l6_verdict_and_stage(
    pass: u64,
    draw: u64,
    expected: u64,
    can_measure: bool,
) -> Verdict {
    with_l6(|s| s.verdict_and_stage(pass, draw, expected, can_measure))
}

pub(crate) fn l6_bind(slot: usize) -> Option<u32> {
    with_l6(|s| s.bind(slot))
}

pub(crate) fn l6_complete(slot: usize, epoch: u32, samples: Option<u64>) {
    with_l6(|s| s.complete(slot, epoch, samples));
}

pub(crate) fn l6_refuse_last() {
    with_l6(|s| s.refuse_last());
}

pub(crate) fn l6_stats() -> L6Stats {
    with_l6(|s| s.stats())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: u64 = 1280 * 720;

    #[test]
    fn eight_covered_frames_prove_a_candidate() {
        let mut p = OverwriteProofs::default();
        for i in 0..PROOF_FRAMES {
            assert_eq!(p.verdict(1, 2), Verdict::Measure, "frame {i}");
            p.record(1, 2, Some(AREA), AREA);
        }
        assert_eq!(p.verdict(1, 2), Verdict::DontCare);
        assert_eq!(p.proved(), 1);
        assert_eq!(
            p.verdict(1, 3),
            Verdict::Measure,
            "another draw is its own signature"
        );
    }

    #[test]
    fn a_proof_is_checked_again_and_one_miss_refuses_it_for_good() {
        let mut p = OverwriteProofs::default();
        for _ in 0..PROOF_FRAMES {
            p.record(1, 2, Some(AREA), AREA);
        }
        for _ in 0..RECHECK_FRAMES - 1 {
            assert_eq!(p.verdict(1, 2), Verdict::DontCare);
            p.record(1, 2, None, AREA);
        }
        assert_eq!(p.verdict(1, 2), Verdict::Recheck);
        p.record(1, 2, Some(AREA), AREA);
        assert_eq!(p.verdict(1, 2), Verdict::DontCare, "the check passed");
        p.record(1, 2, Some(AREA - 1), AREA);
        assert_eq!(p.verdict(1, 2), Verdict::Load);
        for _ in 0..2 * PROOF_FRAMES {
            p.record(1, 2, Some(AREA), AREA);
        }
        assert_eq!(p.verdict(1, 2), Verdict::Load, "refused for the session");
    }

    #[test]
    fn a_gap_or_an_empty_area_restarts_the_streak() {
        let mut p = OverwriteProofs::default();
        for _ in 0..PROOF_FRAMES - 1 {
            p.record(1, 2, Some(AREA), AREA);
        }
        p.record(1, 2, None, AREA);
        p.record(1, 2, Some(AREA), AREA);
        assert_eq!(p.verdict(1, 2), Verdict::Measure);
        p.record(4, 5, Some(0), 0);
        assert_eq!(
            p.verdict(4, 5),
            Verdict::Load,
            "nothing to cover is no proof"
        );
        p.record(6, 7, Some(AREA + 1), AREA);
        assert_eq!(
            p.verdict(6, 7),
            Verdict::Load,
            "more fragments than pixels: overlap"
        );
    }

    #[test]
    fn signatures_past_the_cap_are_not_learned() {
        let mut p = OverwriteProofs::default();
        for k in 0..MAX_SIGNATURES as u64 {
            p.record(k, 0, Some(AREA), AREA);
        }
        assert_eq!(p.verdict(u64::MAX, 0), Verdict::Load);
        p.record(u64::MAX, 0, Some(AREA), AREA);
        assert_eq!(p.verdict(u64::MAX, 0), Verdict::Load);
        assert_eq!(
            p.verdict(0, 0),
            Verdict::Measure,
            "known ones keep learning"
        );
        for _ in 1..PROOF_FRAMES {
            p.record(0, 0, Some(AREA), AREA);
        }
        assert_eq!(p.verdict(0, 0), Verdict::DontCare);
        assert_eq!(p.states.len(), MAX_SIGNATURES);
    }

    #[test]
    fn overlapping_queries_count_only_the_first_refusal() {
        let mut s = L6State::default();
        s.on_create(true);
        let tokens = [0, 1].map(|slot| {
            assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
            s.bind(slot).unwrap()
        });
        s.complete(1, tokens[1], Some(AREA - 1));
        s.complete(0, tokens[0], Some(AREA + 1));
        assert_eq!(s.stats().completed, 2);
        assert_eq!(s.stats().refused, 1);
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Load);
    }

    #[test]
    fn refuse_last_permanently_refuses_staged_and_dont_care() {
        let mut s = L6State::default();
        s.on_create(true);
        assert_eq!(s.verdict_and_stage(1, 10, AREA, true), Verdict::Measure);
        s.refuse_last();
        assert_eq!(s.bind(0), None, "refuse_last clears staged binding");
        assert_eq!(s.verdict_and_stage(1, 10, AREA, true), Verdict::Load);
        assert_eq!(s.stats().refused, 1);

        // Prove (2, 20), then refuse it during DontCare.
        for _ in 0..PROOF_FRAMES {
            assert_eq!(s.verdict_and_stage(2, 20, AREA, true), Verdict::Measure);
            let g = s.bind(1).unwrap();
            s.complete(1, g, Some(AREA));
        }
        assert_eq!(s.verdict_and_stage(2, 20, AREA, false), Verdict::DontCare);
        s.refuse_last();
        assert_eq!(s.verdict_and_stage(2, 20, AREA, true), Verdict::Load);
        assert_eq!(s.stats().refused, 2);
    }

    #[test]
    fn reused_slot_ignores_an_older_query_in_the_same_session() {
        let mut s = L6State::default();
        s.on_create(true);
        s.verdict_and_stage(1, 1, AREA, true);
        let old = s.bind(7).unwrap();
        s.verdict_and_stage(2, 2, AREA, true);
        let current = s.bind(7).unwrap();
        s.complete(7, old, Some(AREA - 1));
        s.complete(7, current, Some(AREA));
        assert_eq!(s.stats().stale_gen, 1);
        assert_eq!(s.stats().completed, 1);
        assert_eq!(s.stats().refused, 0);
        assert_eq!(s.proofs.states[&(2, 2)], State::Learning(1));
    }

    #[test]
    fn gen_mismatch_is_ignored_and_preserves_new_pending_slot() {
        let mut s = L6State::default();
        s.on_create(true);
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
        let old_gen = s.bind(7).unwrap();

        // Transition off -> on bumps gen and clears proofs and pending slots.
        s.on_create(false);
        s.on_create(true);
        assert_ne!(s.epoch(), old_gen);

        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
        let new_gen = s.bind(7).unwrap();
        assert_ne!(new_gen, old_gen);

        // Stale completion must be ignored and must not consume the new slot 7 binding.
        s.complete(7, old_gen, Some(AREA - 1));
        assert_eq!(s.stats().stale_gen, 1);
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
        let _ = s.bind(8);
        s.complete(7, new_gen, Some(AREA));
        assert_eq!(s.stats().completed, 1);
        assert_eq!(s.stats().refused, 0);
    }

    #[test]
    fn unavailable_breaks_learning_and_holds_recheck() {
        let mut s = L6State::default();
        s.on_create(true);
        for _ in 0..PROOF_FRAMES - 1 {
            assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
            let g = s.bind(0).unwrap();
            s.complete(0, g, Some(AREA));
        }
        // None while learning breaks streak back to 0.
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
        let g = s.bind(0).unwrap();
        s.complete(0, g, None);
        assert_eq!(s.stats().unavailable, 1);
        for i in 0..PROOF_FRAMES {
            assert_eq!(
                s.verdict_and_stage(1, 2, AREA, true),
                Verdict::Measure,
                "restart frame {i}"
            );
            let g = s.bind(0).unwrap();
            s.complete(0, g, Some(AREA));
        }
        // Frames 9..71 are DontCare and age immediately even when can_measure is false.
        for _ in 0..RECHECK_FRAMES - 1 {
            assert_eq!(s.verdict_and_stage(1, 2, AREA, false), Verdict::DontCare);
        }
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Recheck);
        let g = s.bind(0).unwrap();
        s.complete(0, g, None);
        // Unavailable during Recheck must hold Recheck.
        assert_eq!(s.verdict_and_stage(1, 2, AREA, false), Verdict::Recheck);
        assert_eq!(s.bind(0), None, "skipped recheck must not stage");
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Recheck);
    }

    #[test]
    fn skipped_measure_does_not_stage_or_age_and_load_clears_last() {
        let mut s = L6State::default();
        s.on_create(true);
        assert_eq!(s.verdict_and_stage(1, 2, AREA, false), Verdict::Measure);
        assert_eq!(s.bind(0), None);
        // Refuse (9, 9) so it returns Load.
        s.proofs.refuse(9, 9);
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
        assert_eq!(s.verdict_and_stage(9, 9, AREA, true), Verdict::Load);
        assert_eq!(s.bind(0), None);
        s.refuse_last();
        // (1, 2) must still be Measure because Load cleared `last`.
        assert_eq!(s.verdict_and_stage(1, 2, AREA, true), Verdict::Measure);
    }
}
