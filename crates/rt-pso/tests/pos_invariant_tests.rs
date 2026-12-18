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
    let want = module(&[&CAP, &ENTRY, &var, &[3 << 16 | 71, 7, 18], &other, &mem, &[4 << 16 | 72, 9, 0, 18]]);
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
    assert_eq!(o, module(&[&CAP, &mem0, &inv0, &mem_other, &[4 << 16 | 72, 10, 0, 18]]));
}

// The pool feedback's call: a refused module comes back with its position invariant (the refusal kept), a rewritten
// one as the rewrite made it, and with the switch off the module is passed on as it came.
mod hook {
    use std::ffi::c_char;
    use std::sync::atomic::{AtomicBool, Ordering};

    use rt_pso::{PN_PSO_PFB_EARLY, pn_pso_relay_init, pn_pso_sh_pfb, pos_invariant};

    static REFUSE: AtomicBool = AtomicBool::new(true);
    /// The switch is process-wide: one test at a time.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    unsafe extern "C" {
        fn malloc(n: usize) -> *mut core::ffi::c_void;
        fn free(p: *mut core::ffi::c_void);
    }

    /// Refuses (null, a reason) or returns the words it got with one word added.
    unsafe extern "C" fn fake(
        w: *const u32,
        nw: usize,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        out_nw: *mut usize,
        sites: *mut i32,
        early: *mut i32,
        err: *mut c_char,
        _: usize,
    ) -> *mut u32 {
        // SAFETY: the test's buffers.
        unsafe {
            *sites = 3;
            *early = 1;
            if REFUSE.load(Ordering::SeqCst) {
                *err = b'x' as c_char;
                *err.add(1) = 0;
                return std::ptr::null_mut();
            }
            *err = 0;
            let p = malloc((nw + 1) * 4).cast::<u32>();
            std::ptr::copy_nonoverlapping(w, p, nw);
            *p.add(nw) = 7;
            *out_nw = nw + 1;
            p
        }
    }

    fn call(w: &[u32]) -> (Option<Vec<u32>>, i32, i32, u8) {
        let (mut n, mut s, mut e, mut err) = (0usize, 0i32, 0i32, [0 as c_char; 16]);
        // SAFETY: live buffers; mode 0 runs `fake`.
        let p = unsafe {
            pn_pso_sh_pfb(fake, 0, w.as_ptr(), w.len(), 0, 0, 0, 0, 0, 1, &mut n, &mut s, &mut e, err.as_mut_ptr(), err.len())
        };
        let out = (!p.is_null()).then(|| {
            // SAFETY: `n` words from the call, freed once.
            let v = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
            unsafe { free(p.cast()) };
            v
        });
        (out, s, e, err[0] as u8)
    }

    #[test]
    fn the_switch_gives_refused_and_rewritten_modules_their_position_invariant() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let w = super::module(&[&super::CAP, &[4 << 16 | 71, 7, 11, 0]]);
        let inv = pos_invariant(&w).unwrap();
        pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, None, None, 4);
        REFUSE.store(true, Ordering::SeqCst);
        assert_eq!(call(&w), (Some(inv.clone()), 0, 0, b'x'), "refused: the invariant words, no sites or early tests, the reason kept");
        REFUSE.store(false, Ordering::SeqCst);
        let mut rewritten = inv.clone();
        rewritten.push(7);
        assert_eq!(call(&w), (Some(rewritten), 3, 1, 0), "rewritten from the invariant words");
        pn_pso_relay_init(0, 0, 64, 64, None, None, 4);
        REFUSE.store(true, Ordering::SeqCst);
        assert!(call(&w).0.is_some(), "the flags do not matter here");
        pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, None, None, 1);
        assert_eq!(call(&w).0, None, "switch off: as before");
    }

    static SEEN: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

    /// The next vkCreateShaderModule: keeps the words it got, makes module 5.
    unsafe extern "C" fn next(_: *mut core::ffi::c_void, ci: *const core::ffi::c_void, _: *const core::ffi::c_void, m: *mut core::ffi::c_void) -> i32 {
        // SAFETY: the test's create info and module.
        unsafe {
            let c = *ci.cast::<rt_pso::PnPsoModuleInfo>();
            *SEEN.lock().unwrap() = std::slice::from_raw_parts(c.p_code, c.code_size / 4).to_vec();
            *m.cast::<u64>() = 5;
        }
        0
    }

    #[test]
    fn a_module_made_without_the_pool_feedback_takes_its_position_invariant_too() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let w = super::module(&[&super::CAP, &[4 << 16 | 71, 7, 11, 0]]);
        let ci = rt_pso::PnPsoModuleInfo { s_type: 16, p_next: std::ptr::null(), flags: 0, code_size: w.len() * 4, p_code: w.as_ptr() };
        let make = |fold, m: &mut u64| {
            pn_pso_relay_init(0, 0, 64, 64, None, None, fold);
            // SAFETY: live arguments; `next` takes them.
            unsafe { rt_pso::pn_pso_pos_csm(next, std::ptr::null_mut(), std::ptr::from_ref(&ci).cast(), std::ptr::null(), std::ptr::from_mut(m).cast()) }
        };
        let mut m = 0u64;
        assert_eq!((make(4, &mut m), m), (0, 5));
        assert_eq!(*SEEN.lock().unwrap(), pos_invariant(&w).unwrap());
        assert_eq!(make(1, &mut m), 0);
        assert_eq!(*SEEN.lock().unwrap(), w, "switch off: the words as they came");
    }

    #[test]
    fn no_contraction_alone_and_with_the_invariant_are_given_in_the_same_call() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let pos = [4 << 16 | 71, 7, 11, 0];
        let ty = [3 << 16 | 22, 2, 32];
        let mul = [5 << 16 | 133, 2, 20, 30, 31];
        let w = super::module(&[&super::CAP, &super::ENTRY, &pos, &ty, &mul]);
        let ci = rt_pso::PnPsoModuleInfo { s_type: 16, p_next: std::ptr::null(), flags: 0, code_size: w.len() * 4, p_code: w.as_ptr() };
        let mut m = 0u64;
        for (fold, want) in [
            (8, super::module(&[&super::CAP, &super::ENTRY, &pos, &[3 << 16 | 71, 20, 42], &ty, &mul])),
            (12, super::module(&[&super::CAP, &super::ENTRY, &pos, &[3 << 16 | 71, 7, 18], &[3 << 16 | 71, 20, 42], &ty, &mul])),
        ] {
            pn_pso_relay_init(0, 0, 64, 64, None, None, fold);
            // SAFETY: live arguments; `next` takes them.
            let r = unsafe { rt_pso::pn_pso_pos_csm(next, std::ptr::null_mut(), std::ptr::from_ref(&ci).cast(), std::ptr::null(), std::ptr::from_mut(&mut m).cast()) };
            assert_eq!(r, 0);
            assert_eq!(*SEEN.lock().unwrap(), want, "fold {fold}");
        }
        pn_pso_relay_init(0, 0, 64, 64, None, None, 1);
    }
}
