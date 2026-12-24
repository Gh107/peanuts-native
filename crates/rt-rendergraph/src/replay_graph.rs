// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The render graph the replay asks: when there is one, when it is made again, and for which rules.

use crate::abi::*;

/// The replay's render graph, from zeroes. C reads the first three fields and writes none.
#[repr(C)]
#[derive(Debug)]
pub struct PnRgReplayGraph {
    /// Null while there is none.
    pub graph: *mut PnRenderGraph,
    /// The rules it was made with that the replay applies (`PN_RG_RULE_*`).
    pub rules: u32,
    /// It was made to compare (`DM_VK_RG_SHADOW`), so it is told the replay's pass ends; else it
    /// gathers only what its rules read.
    pub compares: bool,
    /// The submission before had a graph.
    on: bool,
    /// A submission was begun before, which a graph made now has not seen.
    ran: bool,
    refused: bool,
}

/// The rules that ask the graph something: without one of them (and the comparison) no submission
/// is walked. The others are decided from the switch alone or only qualify these.
const ASKS_GRAPH: u32 = PN_RG_RULE_L2_CLEAR
    | PN_RG_RULE_L6_OVERWRITE
    | PN_RG_RULE_B3_END_NARROW
    | PN_RG_RULE_L7_DS_NONE
    | PN_RG_RULE_L8_DEAD_STORE;

/// What a submission's begin does with the graph.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Begin {
    /// No graph for this submission.
    Off,
    Keep,
    /// Made (again), with this rule mask.
    Make(u32),
}

impl PnRgReplayGraph {
    /// A submission begins under `rules`, to be compared or not. A graph is made again when it
    /// missed submissions (what it knew of the queues is stale), for other rules, and when the
    /// comparison is switched.
    fn begin(&mut self, rules: u32, compare: bool) -> Begin {
        let on = compare || rules & ASKS_GRAPH != 0;
        let was_on = std::mem::replace(&mut self.on, on);
        let ran = std::mem::replace(&mut self.ran, true);
        if !on || self.refused {
            return Begin::Off;
        }
        let same = was_on && (self.rules, self.compares) == (rules, compare);
        if !self.graph.is_null() && same {
            return Begin::Keep;
        }
        (self.rules, self.compares) = (rules, compare);
        let unseen = if ran { PN_RG_RULE_QUEUES_UNSEEN } else { 0 };
        let marks = PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;
        Begin::Make(rules | unseen | if compare { 0 } else { marks })
    }
}

/// ABI 1.19: the graph for the submission the replay begins, in `r`: 1, or 0 for none (no rule
/// that asks it and no comparison, or it was refused before), or -1 when it is refused now: this library is not of
/// the version `abi_version`. `split_inside_pass`: the HAL's policy.
///
/// # Safety
/// `r` null or the replay's own, zeroed before the first call and changed by this one alone; on the
/// replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_replay_graph(
    r: *mut PnRgReplayGraph,
    abi_version: u32,
    rules: u32,
    compare: bool,
    split_inside_pass: bool,
) -> i32 {
    // SAFETY: per contract.
    let Some(r) = (unsafe { r.as_mut() }) else {
        return 0;
    };
    let rule_mask = match r.begin(rules, compare) {
        Begin::Off => return 0,
        Begin::Keep => return 1,
        Begin::Make(mask) => mask,
    };
    let config = PnRgConfig {
        abi_version,
        rule_mask,
        policy: PnSubmitPolicy {
            split_inside_pass,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: null or from `pn_rg_create`, and no call on it runs; a valid configuration.
    unsafe {
        pn_rg_destroy(r.graph);
        r.graph = pn_rg_create(&config);
    }
    r.refused = r.graph.is_null();
    if r.refused { -1 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: u32 = PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_L7_DS_NONE;
    const MARKS: u32 = PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;
    const UNSEEN: u32 = PN_RG_RULE_QUEUES_UNSEEN;

    fn none() -> PnRgReplayGraph {
        // SAFETY: a null pointer, integers and booleans.
        unsafe { std::mem::zeroed() }
    }

    /// The rule mask of the graph after a submission, and whether it was made for it.
    fn submission(r: &mut PnRgReplayGraph, rules: u32, compare: bool) -> Option<(u32, bool)> {
        // a rule no caller sets tells a graph that stayed
        const STAYED: u32 = 1 << 31;
        let mask = |r: &PnRgReplayGraph| {
            // SAFETY: a live graph of this thread.
            unsafe { &mut (*r.graph).enter().unwrap().config.rule_mask }
        };
        // SAFETY: the test's own.
        let on = unsafe { pn_rg_replay_graph(r, pn_rg_abi_version(), rules, compare, true) };
        assert!(on >= 0);
        (on == 1).then(|| {
            assert_eq!((r.rules, r.compares), (rules, compare));
            let made = *mask(r) & STAYED == 0;
            *mask(r) |= STAYED;
            (*mask(r) & !STAYED, made)
        })
    }

    #[test]
    fn a_graph_stays_until_its_rules_or_the_comparison_change() {
        let r = &mut none();
        assert_eq!(submission(r, RULES, false), Some((RULES | MARKS, true)));
        assert_eq!(submission(r, RULES, false), Some((RULES | MARKS, false)));
        let other = RULES | PN_RG_RULE_L8_DEAD_STORE;
        let late = |rules| Some((rules | MARKS | UNSEEN, true));
        assert_eq!(submission(r, other, false), late(other));
        assert_eq!(submission(r, RULES, false), late(RULES));
        // the comparison switched, both ways
        assert_eq!(submission(r, RULES, true), Some((RULES | UNSEEN, true)));
        assert_eq!(submission(r, RULES, true), Some((RULES | UNSEEN, false)));
        assert_eq!(submission(r, RULES, false), late(RULES));
        // SAFETY: from `pn_rg_replay_graph`.
        unsafe { pn_rg_destroy(r.graph) };
    }

    #[test]
    fn a_graph_that_missed_submissions_is_made_again() {
        let r = &mut none();
        assert_eq!(submission(r, 0, true), Some((0, true)));
        assert_eq!(submission(r, 0, false), None);
        assert_eq!(submission(r, 0, true), Some((UNSEEN, true)), "after a gap");
        // SAFETY: as above.
        unsafe { pn_rg_destroy(r.graph) };
        // first made after a submission
        let r = &mut none();
        assert_eq!(submission(r, 0, false), None);
        let late = Some((RULES | MARKS | UNSEEN, true));
        assert_eq!(submission(r, RULES, false), late);
        // SAFETY: as above.
        unsafe { pn_rg_destroy(r.graph) };
    }

    #[test]
    fn a_rule_that_asks_the_graph_nothing_walks_no_submission() {
        let quiet = PN_RG_RULE_B1_UB_BARRIER | PN_RG_RULE_B2_UB_KEEP | PN_RG_RULE_RT_SERIAL_KEEP;
        let part_of_b3 =
            PN_RG_RULE_B3_EARLY | PN_RG_RULE_B3_BUFFERS | PN_RG_RULE_B3_TARGETS | quiet;
        for rules in [0, quiet, part_of_b3, PN_RG_RULE_CLEAR_KEEP] {
            assert_eq!(none().begin(rules, false), Begin::Off, "{rules:#x}");
            assert_ne!(none().begin(rules, true), Begin::Off, "{rules:#x}");
        }
        for rule in [
            PN_RG_RULE_L2_CLEAR,
            PN_RG_RULE_L6_OVERWRITE,
            PN_RG_RULE_B3_END_NARROW,
            PN_RG_RULE_L7_DS_NONE,
            PN_RG_RULE_L8_DEAD_STORE,
        ] {
            assert_ne!(none().begin(rule | quiet, false), Begin::Off, "{rule:#x}");
        }
    }

    #[test]
    fn a_refusal_is_told_once() {
        let r = &mut none();
        // SAFETY: the test's own.
        let mut begin = |abi| unsafe { pn_rg_replay_graph(r, abi, RULES, false, true) };
        let other = (PN_RG_ABI_MAJOR + 1) << 16;
        let answers = [begin(other), begin(other), begin(pn_rg_abi_version())];
        assert_eq!(answers, [-1, 0, 0]);
        assert!(r.graph.is_null());
        // SAFETY: a null pointer is answered.
        let nothing = unsafe { pn_rg_replay_graph(std::ptr::null_mut(), 0, RULES, true, true) };
        assert_eq!(nothing, 0);
    }
}
