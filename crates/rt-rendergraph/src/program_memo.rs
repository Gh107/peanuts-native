// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay said of the programs bound lately. A frame binds the same programs over and over,
//! and the replay finds a program's facts anew each time: its shaders, their bindings one by one and
//! three tables of other threads.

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

/// By serial and stages, a later program in place of an earlier one.
pub(crate) struct ProgramMemo(Box<[Slot; Self::SLOTS]>);

impl Default for ProgramMemo {
    fn default() -> Self {
        Self(Box::new([Slot::default(); Self::SLOTS]))
    }
}

impl ProgramMemo {
    const SLOTS: usize = 512;

    /// The answer kept for a bind of program `serial` for `stages`, or `ask`'s. A program without
    /// a serial (0) is always asked for.
    pub(crate) fn bind(
        &mut self,
        serial: u64,
        stages: u32,
        stamp: u64,
        ask: impl FnOnce() -> (u32, Option<ProgramFacts>),
    ) -> (u32, Option<ProgramFacts>) {
        let hash = (serial ^ u64::from(stages) << 40).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        let slot = &mut self.0[hash as usize % Self::SLOTS];
        if serial == 0 {
            return ask();
        }
        if (slot.serial, slot.stages, slot.stamp) != (serial, stages, stamp) {
            let (mask, facts) = ask();
            *slot = Slot {
                serial,
                stamp,
                stages,
                mask,
                facts,
            };
        }
        (slot.mask, slot.facts)
    }
}
