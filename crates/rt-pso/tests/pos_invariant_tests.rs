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
    use std::ffi::c_char;

    use rt_pso::{PN_PSO_PFB_EARLY, pn_pso_pool_fb_alloc, pn_pso_relay_init, pos_invariant};

    /// The switch is process-wide: one test at a time.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    unsafe extern "C" {
        fn free(p: *mut core::ffi::c_void);
    }

    fn call(w: &[u32]) -> (Option<Vec<u32>>, i32, i32, u8) {
        let (mut n, mut s, mut e, mut err) = (0usize, 0i32, 0i32, [0 as c_char; 16]);
        // SAFETY: live buffers.
        let p = unsafe {
            pn_pso_pool_fb_alloc(
                w.as_ptr(),
                w.len(),
                0,
                0,
                0,
                0,
                0,
                1,
                &mut n,
                &mut s,
                &mut e,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        let out = (!p.is_null()).then(|| {
            // SAFETY: `n` words from the call, freed once.
            let v = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
            unsafe { free(p.cast()) };
            v
        });
        (out, s, e, err[0].to_ne_bytes()[0])
    }

    #[test]
    fn position_invariance_without_pool_reads() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let w = super::module(&[&super::CAP, &[4 << 16 | 71, 7, 11, 0]]);
        let inv = pos_invariant(&w).unwrap();
        pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, None, None, 4);
        pn_pso_relay_init(0, 0, 64, 64, None, None, 4);
        assert_eq!(call(&w).0, Some(inv));
        pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, None, None, 1);
        assert_eq!(call(&w).0, None, "switch off: as before");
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
