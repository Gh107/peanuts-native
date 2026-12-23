// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Unit and FFI tests for frame generation backend selection and ZeroFG helpers.

use core::ffi::CStr;

use rt_framegen::{
    PN_FG_ASK_AUTO, PN_FG_ASK_LSFG, PN_FG_ASK_LSFG4, PN_FG_ASK_UNKNOWN, PN_FG_ASK_ZEROFG, PN_FG_BACKEND_LSFG,
    PN_FG_BACKEND_ZEROFG, PN_FG_NBACKENDS, PN_FG_ZFG_CONTEXTS, PN_FG_ZFG_GENS,
    PN_FG_ZFG_MAX_CONTEXTS, PN_FG_ZFG_SLOTS, ask_name, backend_ask, backend_ask_bytes,
    backend_name, backend_order, backend_switch, effective_api, pn_fg_backend_ask,
    pn_fg_backend_ask_name, pn_fg_backend_effective_api, pn_fg_backend_name, pn_fg_backend_order,
    pn_fg_backend_state_when_off, pn_fg_backend_switch, pn_fg_backend_zfg_context,
    pn_fg_backend_zfg_phase, pn_fg_backend_zfg_ring, pn_fg_backend_zfg_sequence, state_when_off,
    zfg_context, zfg_phase, zfg_ring, zfg_sequence,
};

fn order_of(env: Option<&[u8]>, lsfg_built: bool, zerofg_built: bool) -> String {
    let ask = match env {
        None => unsafe { pn_fg_backend_ask(core::ptr::null()) },
        Some(bytes) => {
            let mut nul = bytes.to_vec();
            nul.push(0);
            unsafe { pn_fg_backend_ask(nul.as_ptr().cast()) }
        }
    };
    // LSFG 4 is part of every build with LSFG
    let built = [lsfg_built, zerofg_built, lsfg_built].map(i32::from);
    let mut order = [-1i32; PN_FG_NBACKENDS];
    let n = unsafe { pn_fg_backend_order(ask, built.as_ptr(), order.as_mut_ptr()) };
    assert!(n >= 0 && (n as usize) <= PN_FG_NBACKENDS);
    let mut parts = Vec::new();
    for &b in &order[..n as usize] {
        let s = unsafe { CStr::from_ptr(pn_fg_backend_name(b)) }
            .to_str()
            .unwrap();
        parts.push(s);
    }
    parts.join(",")
}

#[test]
fn backend_ask_parses_known_unknown_and_null_inputs() {
    assert_eq!(backend_ask(None), PN_FG_ASK_AUTO);
    assert_eq!(backend_ask(Some("")), PN_FG_ASK_AUTO);
    assert_eq!(backend_ask(Some("auto")), PN_FG_ASK_AUTO);
    assert_eq!(backend_ask(Some("lsfg")), PN_FG_ASK_LSFG);
    assert_eq!(backend_ask(Some("zerofg")), PN_FG_ASK_ZEROFG);
    assert_eq!(backend_ask(Some("lsfg4")), PN_FG_ASK_LSFG4);
    assert_eq!(backend_ask(Some("ZeroFG")), PN_FG_ASK_UNKNOWN);
    assert_eq!(backend_ask(Some("lossless")), PN_FG_ASK_UNKNOWN);
    assert_eq!(backend_ask_bytes(b"\xff\xfe"), PN_FG_ASK_UNKNOWN);

    assert_eq!(
        unsafe { pn_fg_backend_ask(core::ptr::null()) },
        PN_FG_ASK_AUTO
    );
    assert_eq!(unsafe { pn_fg_backend_ask(c"".as_ptr()) }, PN_FG_ASK_AUTO);
    assert_eq!(
        unsafe { pn_fg_backend_ask(c"auto".as_ptr()) },
        PN_FG_ASK_AUTO
    );
    assert_eq!(
        unsafe { pn_fg_backend_ask(c"lsfg".as_ptr()) },
        PN_FG_ASK_LSFG
    );
    assert_eq!(
        unsafe { pn_fg_backend_ask(c"zerofg".as_ptr()) },
        PN_FG_ASK_ZEROFG
    );
    assert_eq!(
        unsafe { pn_fg_backend_ask(c"ZeroFG".as_ptr()) },
        PN_FG_ASK_UNKNOWN
    );
    assert_eq!(
        unsafe { pn_fg_backend_ask(c"lossless".as_ptr()) },
        PN_FG_ASK_UNKNOWN
    );
    assert_eq!(
        unsafe { pn_fg_backend_ask(c"\xff".as_ptr()) },
        PN_FG_ASK_UNKNOWN
    );
}

#[test]
fn backend_order_honors_explicit_choice_and_auto_fallback() {
    // LSFG-only build
    assert_eq!(order_of(None, true, false), "lsfg");
    assert_eq!(order_of(Some(b"auto"), true, false), "lsfg");
    assert_eq!(order_of(Some(b"lsfg"), true, false), "lsfg");
    assert_eq!(order_of(Some(b"bogus"), true, false), "lsfg");
    assert_eq!(order_of(Some(b"zerofg"), true, false), "");

    // Both backends built
    assert_eq!(order_of(None, true, true), "lsfg,zerofg");
    assert_eq!(order_of(Some(b"auto"), true, true), "lsfg,zerofg");
    assert_eq!(order_of(Some(b"lsfg"), true, true), "lsfg");
    assert_eq!(order_of(Some(b"zerofg"), true, true), "zerofg");
    assert_eq!(order_of(Some(b"lsfg4"), true, true), "lsfg4");
    assert_eq!(order_of(Some(b"unknown"), true, true), "lsfg,zerofg");

    // ZeroFG-only build
    assert_eq!(order_of(None, false, true), "zerofg");
    assert_eq!(order_of(Some(b"lsfg"), false, true), "");
    assert_eq!(order_of(Some(b"lsfg4"), false, true), "");
    assert_eq!(order_of(Some(b"zerofg"), false, true), "zerofg");

    // Neither built
    assert_eq!(order_of(None, false, false), "");

    // Pure Rust API parity
    assert_eq!(
        backend_order(PN_FG_ASK_AUTO, &[true; PN_FG_NBACKENDS]),
        ([PN_FG_BACKEND_LSFG, PN_FG_BACKEND_ZEROFG, 0], 2)
    );
    assert_eq!(
        backend_order(PN_FG_ASK_LSFG, &[true; PN_FG_NBACKENDS]),
        ([PN_FG_BACKEND_LSFG, 0, 0], 1)
    );

    // Null pointers return 0 cleanly
    let built = [1i32; PN_FG_NBACKENDS];
    let mut order = [0i32; PN_FG_NBACKENDS];
    assert_eq!(
        unsafe { pn_fg_backend_order(PN_FG_ASK_AUTO, core::ptr::null(), order.as_mut_ptr()) },
        0
    );
    assert_eq!(
        unsafe { pn_fg_backend_order(PN_FG_ASK_AUTO, built.as_ptr(), core::ptr::null_mut()) },
        0
    );

    // Aliased built/order buffer stays well-defined
    let mut aliased = [1i32; PN_FG_NBACKENDS];
    assert_eq!(
        unsafe { pn_fg_backend_order(PN_FG_ASK_AUTO, aliased.as_ptr(), aliased.as_mut_ptr()) },
        2
    );
    assert_eq!(aliased[..2], [PN_FG_BACKEND_LSFG, PN_FG_BACKEND_ZEROFG]);
}

#[test]
fn names_switch_and_state_when_off_match_contract() {
    assert_eq!(backend_name(PN_FG_BACKEND_LSFG), "lsfg");
    assert_eq!(backend_name(PN_FG_BACKEND_ZEROFG), "zerofg");
    assert_eq!(backend_name(-1), "none");
    assert_eq!(backend_name(99), "none");

    assert_eq!(ask_name(PN_FG_ASK_LSFG), "lsfg");
    assert_eq!(ask_name(PN_FG_ASK_ZEROFG), "zerofg");
    assert_eq!(ask_name(PN_FG_ASK_AUTO), "auto");
    assert_eq!(ask_name(PN_FG_ASK_UNKNOWN), "auto");
    assert_eq!(ask_name(-5), "auto");

    for (val, expected) in [
        (PN_FG_ASK_ZEROFG, "zerofg"),
        (PN_FG_ASK_LSFG, "lsfg"),
        (PN_FG_ASK_AUTO, "auto"),
        (PN_FG_ASK_UNKNOWN, "auto"),
    ] {
        let s = unsafe { CStr::from_ptr(pn_fg_backend_ask_name(val)) }
            .to_str()
            .unwrap();
        assert_eq!(s, expected);
    }
    assert_eq!(
        unsafe { CStr::from_ptr(pn_fg_backend_name(42)) }
            .to_str()
            .unwrap(),
        "none"
    );

    assert!(!backend_switch(-1, PN_FG_ASK_LSFG));
    assert!(!backend_switch(PN_FG_ASK_ZEROFG, -1));
    assert!(!backend_switch(PN_FG_ASK_ZEROFG, PN_FG_ASK_ZEROFG));
    assert!(backend_switch(PN_FG_ASK_ZEROFG, PN_FG_ASK_LSFG));
    assert!(backend_switch(PN_FG_ASK_LSFG, PN_FG_ASK_ZEROFG));
    assert!(backend_switch(PN_FG_ASK_LSFG, PN_FG_ASK_AUTO));
    assert!(!backend_switch(PN_FG_ASK_UNKNOWN, PN_FG_ASK_LSFG));

    assert_eq!(pn_fg_backend_switch(-1, PN_FG_ASK_LSFG), 0);
    assert_eq!(pn_fg_backend_switch(PN_FG_ASK_ZEROFG, PN_FG_ASK_LSFG), 1);
    assert_eq!(pn_fg_backend_switch(PN_FG_ASK_UNKNOWN, PN_FG_ASK_LSFG), 0);

    assert_eq!(state_when_off(-1), 0);
    assert_eq!(state_when_off(-42), 0);
    assert_eq!(state_when_off(0), 0);
    assert_eq!(state_when_off(1), 1);
    assert_eq!(pn_fg_backend_state_when_off(-1), 0);
    assert_eq!(pn_fg_backend_state_when_off(0), 0);
    assert_eq!(pn_fg_backend_state_when_off(1), 1);
}

#[test]
fn zerofg_contexts_phases_ring_sequence_and_api_version() {
    const { assert!(PN_FG_ZFG_CONTEXTS <= PN_FG_ZFG_MAX_CONTEXTS) };
    const { assert!(PN_FG_ZFG_CONTEXTS >= PN_FG_ZFG_SLOTS * PN_FG_ZFG_GENS) };

    for ng in 1..=3usize {
        let mut seen = [false; PN_FG_ZFG_MAX_CONTEXTS];
        for k in 0..PN_FG_ZFG_SLOTS as u32 {
            for g in 0..ng {
                let c = pn_fg_backend_zfg_context(k, g);
                assert_eq!(c, zfg_context(k, g));
                assert!((c as usize) < PN_FG_ZFG_MAX_CONTEXTS);
                assert!(
                    !seen[c as usize],
                    "x{}: context {} reused while both slots are in flight",
                    ng + 1,
                    c
                );
                seen[c as usize] = true;
            }
        }
        let mut last = 0.0f32;
        for g in 0..ng {
            let p = pn_fg_backend_zfg_phase(g, ng);
            assert_eq!(p, zfg_phase(g, ng));
            assert!(p > last && p < 1.0);
            last = p;
        }
    }

    assert_eq!(pn_fg_backend_zfg_phase(0, 1), 0.5);
    assert_eq!(pn_fg_backend_zfg_phase(0, 3), 0.25);
    assert_eq!(pn_fg_backend_zfg_phase(1, 3), 0.5);
    assert_eq!(pn_fg_backend_zfg_phase(2, 3), 0.75);

    for c in 1..10u64 {
        assert_ne!(pn_fg_backend_zfg_ring(c), pn_fg_backend_zfg_ring(c - 1));
        assert_eq!(pn_fg_backend_zfg_ring(c + 1), pn_fg_backend_zfg_ring(c - 1));
        assert_eq!(pn_fg_backend_zfg_ring(c), zfg_ring(c));
        assert!(pn_fg_backend_zfg_sequence(c) > pn_fg_backend_zfg_sequence(c - 1));
        assert_ne!(pn_fg_backend_zfg_sequence(c), 0);
        assert_eq!(pn_fg_backend_zfg_sequence(c), zfg_sequence(c));
    }
    assert_eq!(pn_fg_backend_zfg_sequence(u64::MAX), 0);

    let v12 = (1u32 << 22) | (2u32 << 12);
    let v13 = (1u32 << 22) | (3u32 << 12);
    let v14 = (1u32 << 22) | (4u32 << 12);
    let v14p = v14 | 350;

    assert_eq!(pn_fg_backend_effective_api(v14p, v13 | 280), v13 | 280);
    assert_eq!(pn_fg_backend_effective_api(v13 | 200, v14p), v13);
    assert_eq!(pn_fg_backend_effective_api(v14p, v14p), v14);
    assert_eq!(pn_fg_backend_effective_api(v14p, v12), v12);
    assert_eq!(effective_api(0, v14p), v13);
    assert_eq!(effective_api(v14, 0), 0);
}
