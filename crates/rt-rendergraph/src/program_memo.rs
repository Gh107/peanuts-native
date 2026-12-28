// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay said of the programs bound lately. A frame binds the same programs over and over,
//! and the replay finds a program's facts anew each time: its shaders, their bindings one by one and
//! two tables of other threads.
//!
//! Only a program the replay knew is kept. Its serial names its shaders as long as it lives (setting
//! others gives it another serial), so of its facts only those read from a pixel shader's module can
//! still change, which moves the stamp. A program that is not known yet is asked for again.
//!
//! A released program stays known here, although the replay may not find it any more and then leaves
//! out its draws. It stays until newer programs of its set drive it out. Before rule L6 becomes a
//! default, the memo has to forget a released serial.

use crate::lower::ProgramFacts;

/// What a bind of a program stands for: the stages it really binds and the facts, for as long as
/// the replay's stamp stays (`PnRgShadowHooks::program`).
#[derive(Copy, Clone, Default)]
struct Slot {
    serial: u64,
    stamp: u64,
    stages: u32,
    mask: u32,
    facts: Option<ProgramFacts>,
}

/// By serial and stages: a set of [`Self::WAYS`], the one bound last in front, and a later program
/// in place of the one bound longest ago. (With one place each, a frame's few hundred programs drove
/// a third of each other out, frame after frame.)
pub(crate) struct ProgramMemo(Box<[[Slot; Self::WAYS]; Self::SETS]>);

impl Default for ProgramMemo {
    fn default() -> Self {
        Self(Box::new([[Slot::default(); Self::WAYS]; Self::SETS]))
    }
}

impl ProgramMemo {
    const WAYS: usize = 4;
    const SETS: usize = 512;

    /// The answer kept for a bind of program `serial` for `stages`, or `ask`'s. A program without
    /// a serial (0) is always asked for.
    pub(crate) fn bind(
        &mut self,
        serial: u64,
        stages: u32,
        stamp: u64,
        ask: impl FnOnce() -> (u32, Option<ProgramFacts>),
    ) -> (u32, Option<ProgramFacts>) {
        if serial == 0 {
            return ask();
        }
        let hash = (serial ^ u64::from(stages) << 40).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        let set = &mut self.0[hash as usize % Self::SETS];
        let kept = set
            .iter()
            .position(|s| (s.serial, s.stages) == (serial, stages));
        let at = kept.unwrap_or(Self::WAYS - 1);
        if kept.is_none() || set[at].stamp != stamp {
            let (mask, facts) = ask();
            if !facts.is_some_and(|f| f.known) {
                return (mask, facts);
            }
            set[at] = Slot {
                serial,
                stamp,
                stages,
                mask,
                facts,
            };
        }
        set[..=at].rotate_right(1);
        (set[0].mask, set[0].facts)
    }

    /// Drops any cached entry for a released program `serial`.
    pub(crate) fn forget(&mut self, serial: u64) {
        if serial == 0 {
            return;
        }
        for set in self.0.iter_mut() {
            for slot in set.iter_mut() {
                if slot.serial == serial {
                    *slot = Slot::default();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_asked_for_until_it_is_known_and_again_when_the_stamp_moves() {
        let mut memo = ProgramMemo::default();
        let mut asked = 0;
        let mut bind = |serial, stages, stamp, known| {
            let before = asked;
            let (mask, facts) = memo.bind(serial, stages, stamp, || {
                asked += 1;
                let facts = ProgramFacts {
                    known,
                    ..Default::default()
                };
                (stages, Some(facts))
            });
            assert_eq!(mask, stages);
            (asked > before, facts.unwrap().known)
        };
        assert_eq!(bind(7, 1, 0, false), (true, false));
        assert_eq!(bind(7, 1, 0, true), (true, true), "not known before");
        assert_eq!(bind(7, 1, 0, false), (false, true));
        assert_eq!(bind(7, 3, 0, true), (true, true), "other stages");
        assert_eq!(bind(8, 1, 0, true), (true, true), "another program");
        assert_eq!(bind(7, 1, 1, true), (true, true), "the stamp moved");
        assert_eq!(
            bind(8, 1, 1, false),
            (true, false),
            "released, then the stamp moved"
        );
        assert_eq!(bind(0, 1, 1, true), (true, true));
        assert_eq!(bind(0, 1, 1, true), (true, true), "no serial");
    }

    #[test]
    fn a_frames_programs_do_not_drive_each_other_out() {
        let mut memo = ProgramMemo::default();
        let mut asked = 0;
        for _frame in 0..100 {
            for serial in 1000..1400 {
                memo.bind(serial, 0x1f, 0, || {
                    asked += 1;
                    let known = ProgramFacts {
                        known: true,
                        key: serial,
                        ..Default::default()
                    };
                    (0x1f, Some(known))
                });
            }
        }
        // 40,000 binds, 400 of them the first
        assert!(asked < 2000, "asked {asked} times");
    }

    #[test]
    fn forget_clears_released_program_serial() {
        let mut memo = ProgramMemo::default();
        let mut asked = 0;
        let mut bind = |memo: &mut ProgramMemo, serial, stages| {
            let before = asked;
            memo.bind(serial, stages, 0, || {
                asked += 1;
                (
                    stages,
                    Some(ProgramFacts {
                        known: true,
                        key: serial,
                        ..Default::default()
                    }),
                )
            });
            asked > before
        };
        assert!(bind(&mut memo, 42, 0x3));
        assert!(!bind(&mut memo, 42, 0x3));
        assert!(bind(&mut memo, 43, 0x3));
        memo.forget(42);
        assert!(
            bind(&mut memo, 42, 0x3),
            "forgotten serial must be re-queried"
        );
        assert!(!bind(&mut memo, 43, 0x3), "other serial stays cached");
    }
}
