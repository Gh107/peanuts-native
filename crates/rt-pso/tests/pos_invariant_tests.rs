// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The position output made Invariant: as a variable, as a block member, once only, and modules without it left alone.

use rt_pso::pos_invariant;

pub(crate) fn module(body: &[&[u32]]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 20, 0];
    for &ins in body {
        w.extend_from_slice(ins);
    }
    w
}

pub(crate) const CAP: [u32; 2] = [2 << 16 | 17, 1]; // OpCapability Shader
const ENTRY: [u32; 4] = [4 << 16 | 15, 0, 1, 0x6e69_616d]; // OpEntryPoint Vertex %1 "main" (name word only)

#[test]
fn a_position_variable_and_a_position_member_each_get_invariant_after_their_builtin() {
    let var = [4 << 16 | 71, 7, 11, 0]; // OpDecorate %7 BuiltIn Position
    let mem = [5 << 16 | 72, 9, 0, 11, 0]; // OpMemberDecorate %9 0 BuiltIn Position
    let other = [4 << 16 | 71, 8, 11, 1]; // PointSize stays as it is
    let w = module(&[&CAP, &ENTRY, &var, &other, &mem]);
    let o = pos_invariant(&w).expect("rewritten");
    let want = module(&[
        &CAP,
        &ENTRY,
        &var,
        &[3 << 16 | 71, 7, 18],
        &other,
        &mem,
        &[4 << 16 | 72, 9, 0, 18],
    ]);
    assert_eq!(o, want);
    assert_eq!(pos_invariant(&o), None, "already invariant: nothing to do");
}

#[test]
fn a_module_without_a_position_or_not_a_module_is_left_alone() {
    let frag = module(&[&CAP, &[4 << 16 | 71, 7, 11, 15]]); // FragCoord
    assert_eq!(pos_invariant(&frag), None);
    assert_eq!(pos_invariant(&[1, 2, 3]), None);
    let mut broken = module(&[&CAP]);
    broken.push(9 << 16 | 71); // longer than the module
    assert_eq!(pos_invariant(&broken), None);
}

#[test]
fn only_the_member_not_yet_invariant_is_given_it() {
    let mem0 = [5 << 16 | 72, 9, 0, 11, 0];
    let inv0 = [4 << 16 | 72, 9, 0, 18];
    let mem_other = [5 << 16 | 72, 10, 0, 11, 0];
    let w = module(&[&CAP, &mem0, &inv0, &mem_other]);
    let o = pos_invariant(&w).expect("the second block");
    assert_eq!(
        o,
        module(&[&CAP, &mem0, &inv0, &mem_other, &[4 << 16 | 72, 10, 0, 18]])
    );
}

mod hook {
    use rt_pso::{PN_PSO_PFB_EARLY, PoolFbArgs, pn_pso_relay_init, pool_reads, pos_invariant};

    /// The switch is process-wide: one test at a time.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn words(w: &[u32]) -> Option<Vec<u32>> {
        let args = PoolFbArgs {
            set: 0,
            tex_binding: 0,
            fb_set: 0,
            fb_binding: 0,
            flags: 0,
            alpha_spec: 1,
        };
        pool_reads(w, &args).words
    }

    #[test]
    fn position_invariance_without_pool_reads() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let w = super::module(&[&super::CAP, &[4 << 16 | 71, 7, 11, 0]]);
        let inv = pos_invariant(&w).unwrap();
        pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, None, None, 4);
        pn_pso_relay_init(0, 0, 64, 64, None, None, 4);
        assert_eq!(words(&w), Some(inv));
        pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, None, None, 1);
        assert_eq!(words(&w), None, "switch off: as before");
    }

    #[test]
    fn a_module_made_without_the_pool_feedback_takes_its_position_invariant_too() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let w = super::module(&[&super::CAP, &[4 << 16 | 71, 7, 11, 0]]);
        pn_pso_relay_init(0, 0, 64, 64, None, None, 4);
        assert_eq!(rt_pso::pos_invariant_if_on(&w), pos_invariant(&w));
        pn_pso_relay_init(0, 0, 64, 64, None, None, 1);
        assert_eq!(rt_pso::pos_invariant_if_on(&w), None, "switch off");
    }
}

#[test]
fn invariant_from_a_group_covers_only_its_listed_targets() {
    let var = [4 << 16 | 71, 7, 11, 0];
    let mem = [5 << 16 | 72, 9, 1, 11, 0];
    let other = [5 << 16 | 72, 10, 1, 11, 0];
    let group = [2 << 16 | 73, 15];
    let inv = [3 << 16 | 71, 15, 18];
    let vars = [4 << 16 | 74, 15, 6, 7];
    let members = [6 << 16 | 75, 15, 10, 0, 9, 1];
    let w = module(&[&var, &mem, &group, &inv, &vars, &members, &other]);
    let mut want = w.clone();
    want.extend([4 << 16 | 72, 10, 1, 18]);
    assert_eq!(pos_invariant(&w), Some(want.clone()));
    assert_eq!(pos_invariant(&want), None);
}
