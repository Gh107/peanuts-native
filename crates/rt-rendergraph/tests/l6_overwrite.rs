// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Integration tests for rule L6 overwrite proof lifecycle, pass_ops gating,
// thread-safe completion, and shadow summary reporting.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::mem::{size_of, zeroed};
use std::sync::Mutex;

use rt_ir::{
    OP_BIND_PROGRAM, OP_BIND_STATE, OP_DRAW, OP_END, OP_RENDER_COND, OP_SET_RT, OP_VIEWPORTS,
    PBindProgram, PBindState, PDraw, PRenderCond, PSetRt, PViewports,
};
use rt_rendergraph::shadow::{
    PnRgAttachment, PnRgProgramFacts, PnRgShadowHooks, PnRgShadowSwitches, PnRgTargets,
    pn_rg_shadow_done, pn_rg_shadow_submit, pn_rg_shadow_summary,
};
use rt_rendergraph::{
    PN_RG_RULE_CLEAR_KEEP, PN_RG_RULE_L6_OVERWRITE, PN_RG_RULE_MARKS_ONLY, PN_RG_RULE_NO_COMPARE,
    PN_RG_RULES_APPLIED, PN_RG_RULES_DEFAULT, PnRenderGraph, PnRgConfig, PnRgPassOps, PnRgStatsV1,
    pn_rg_abi_version, pn_rg_create, pn_rg_destroy, pn_rg_l6_bind, pn_rg_l6_complete,
    pn_rg_pass_ops, pn_rg_stats,
};

const W: u32 = 1280;
const H: u32 = 720;
const AREA: u64 = (W as u64) * (H as u64);
const SEG_ADDR: u64 = 0x4000;
const PROG_FS: u64 = 0x101;
const PROG_FS2: u64 = 0x102;

static GLOBAL_L6_LOCK: Mutex<()> = Mutex::new(());

struct World {
    segs: HashMap<u64, Vec<u8>>,
}

fn bytes_of<T>(p: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((p as *const T).cast::<u8>(), size_of::<T>()) }
}

fn rec(op: u32, payload: &[u8]) -> Vec<u8> {
    let padded = (8 + payload.len() + 7) & !7;
    let mut v = Vec::with_capacity(padded);
    v.extend_from_slice(&op.to_le_bytes());
    v.extend_from_slice(&(padded as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v.resize(padded, 0);
    v
}

fn world(parts: &[Vec<u8>]) -> World {
    let mut seg = Vec::new();
    for p in parts {
        seg.extend_from_slice(p);
    }
    seg.extend_from_slice(&rec(OP_END, &[]));
    World {
        segs: HashMap::from([(SEG_ADDR, seg)]),
    }
}

fn state_word(kind: i32, word: u32) -> Vec<u8> {
    let mut b: PBindState = unsafe { zeroed() };
    b.kind = kind;
    b.bytes[..4].copy_from_slice(&word.to_le_bytes());
    rec(OP_BIND_STATE, bytes_of(&b))
}

fn ms_zero() -> Vec<u8> {
    let mut b: PBindState = unsafe { zeroed() };
    b.kind = 3;
    rec(OP_BIND_STATE, bytes_of(&b))
}

fn vp_full() -> Vec<u8> {
    let mut v: PViewports = unsafe { zeroed() };
    v.first = 0;
    v.n = 1;
    v.v[0] = [0.0, 0.0, W as f32, H as f32, 0.0, 1.0];
    rec(OP_VIEWPORTS, bytes_of(&v))
}

fn set_rt1(c0: u64) -> Vec<u8> {
    let mut p: PSetRt = unsafe { zeroed() };
    p.n = 1;
    p.color[0] = c0;
    rec(OP_SET_RT, bytes_of(&p))
}

fn bind_fs(prog: u64) -> Vec<u8> {
    let mut p: PBindProgram = unsafe { zeroed() };
    p.prog = prog;
    p.stages = 1 << 1;
    rec(OP_BIND_PROGRAM, bytes_of(&p))
}

fn draw_tri() -> Vec<u8> {
    let mut d: PDraw = unsafe { zeroed() };
    d.prim = 4;
    d.count = 3;
    d.instances = 1;
    rec(OP_DRAW, bytes_of(&d))
}

unsafe extern "C" fn seg_cb(ctx: *mut c_void, h: u64, len: *mut usize) -> *const u8 {
    let w = unsafe { &*(ctx as *const World) };
    match w.segs.get(&h) {
        Some(v) => {
            unsafe { *len = v.len() };
            v.as_ptr()
        }
        None => std::ptr::null(),
    }
}

unsafe extern "C" fn targets_cb(_ctx: *mut c_void, raw: *const c_void, out: *mut PnRgTargets) {
    let rt = unsafe { &*(raw as *const PSetRt) };
    let mut o = PnRgTargets {
        n_colors: rt.n.clamp(0, 8) as u8,
        layers: 1,
        ..Default::default()
    };
    for i in 0..usize::from(o.n_colors) {
        if rt.color[i] != 0 {
            o.colors[i] = PnRgAttachment {
                serial: rt.color[i],
                view: 0,
                width: W,
                height: H,
                layers: 1,
                channels: 0xf,
                present: true,
            };
        }
    }
    unsafe { *out = o };
}

unsafe extern "C" fn bind_cb(
    _ctx: *mut c_void,
    prog: u64,
    stages: u32,
    out: *mut PnRgProgramFacts,
) -> u32 {
    unsafe {
        *out = PnRgProgramFacts {
            key: prog,
            bound: prog != 0,
            known: true,
            facts_known: true,
            fs_outputs: 0b1,
            fs_full_outputs: 0b1,
            ..Default::default()
        };
    }
    stages
}

fn new_rg(rules: u32) -> *mut PnRenderGraph {
    let cfg = PnRgConfig {
        abi_version: pn_rg_abi_version(),
        rule_mask: rules,
        ..Default::default()
    };
    let rg = unsafe { pn_rg_create(&cfg) };
    assert!(!rg.is_null());
    rg
}

fn submit(rg: *mut PnRenderGraph, w: &World, sub: u64) {
    let hooks = PnRgShadowHooks {
        ctx: (w as *const World).cast_mut().cast(),
        segment: Some(seg_cb),
        targets: Some(targets_cb),
        bind: Some(bind_cb),
        program: None,
        captures: None,
    };
    let sw = PnRgShadowSwitches {
        pass_keep: true,
        bar_keep: true,
        pass_clears: true,
        ..Default::default()
    };
    let h = [SEG_ADDR];
    let rc = unsafe { pn_rg_shadow_submit(rg, 1, sub, h.as_ptr(), 1, &hooks, &sw) };
    assert_eq!(rc, 0);
}

fn make_world(prog: u64) -> World {
    world(&[
        state_word(1, 3 << 8), // LOGIC_OP_COPY
        state_word(2, 0xf),    // chmask slot 0 full
        ms_zero(),
        state_word(4, 2 << 3), // POLYGON_MODE_FILL
        state_word(5, 0),      // depth/stencil off
        vp_full(),
        set_rt1(42),
        bind_fs(prog),
        draw_tri(), // op 8
    ])
}

#[test]
fn l6_defaults_and_applied_mask() {
    assert_eq!(PN_RG_RULES_DEFAULT, 0x36f80);
    assert_eq!(PN_RG_RULES_DEFAULT & PN_RG_RULE_L6_OVERWRITE, 0);
    assert_ne!(PN_RG_RULES_APPLIED & PN_RG_RULE_L6_OVERWRITE, 0);
    assert_eq!(PN_RG_RULES_DEFAULT & PN_RG_RULE_CLEAR_KEEP, 0);
    assert_ne!(PN_RG_RULES_APPLIED & PN_RG_RULE_CLEAR_KEEP, 0);
    assert_eq!(PN_RG_RULES_DEFAULT | PN_RG_RULE_L6_OVERWRITE, 225184);
}

#[test]
fn l6_full_lifecycle_gating_and_foreign_thread_safety() {
    let _guard = GLOBAL_L6_LOCK.lock().unwrap();
    // Toggle off -> on so proofs start fresh.
    let rg_off = new_rg(PN_RG_RULES_DEFAULT);
    unsafe { pn_rg_destroy(rg_off) };
    let rg = new_rg(PN_RG_RULE_L6_OVERWRITE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    let w = make_world(PROG_FS);
    let mut ops = PnRgPassOps::default();

    // Reject samples != 1, wrong area, and partial eligibility mask.
    submit(rg, &w, 1);
    assert!(!unsafe { pn_rg_pass_ops(rg, 1, 8, 0, 0, W, H, 2, 1, true, &mut ops) });
    assert_eq!(ops.l6_action, 0);
    assert!(!unsafe { pn_rg_pass_ops(rg, 1, 8, 0, 0, W - 1, H, 1, 1, true, &mut ops) });
    assert_eq!(ops.l6_action, 0);
    assert!(!unsafe { pn_rg_pass_ops(rg, 1, 8, 0, 0, W, H, 1, 0b10, true, &mut ops) });
    assert_eq!(ops.l6_action, 0);
    unsafe { pn_rg_shadow_done(rg, 1) };

    // 8-frame proof using foreign-thread completion (must never poison PnRenderGraph).
    for frame in 1..=8u64 {
        let sub = 100 + frame;
        submit(rg, &w, sub);
        assert!(unsafe { pn_rg_pass_ops(rg, sub, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
        assert_eq!((ops.l6_action, ops.l6_dc), (1, 0), "frame {frame}");
        let mut epoch = 0u32;
        assert!(unsafe { pn_rg_l6_bind(0, &mut epoch) });
        std::thread::spawn(move || {
            pn_rg_l6_complete(0, epoch, AREA);
        })
        .join()
        .unwrap();
        unsafe { pn_rg_shadow_done(rg, sub) };
    }
    let mut st = PnRgStatsV1::default();
    unsafe { pn_rg_stats(rg, &mut st) };
    assert!(!st.poisoned);
    assert_eq!(st.wrong_thread, 0);

    // Frames 9..71 (63 frames) are DontCare.
    for frame in 9..=71u64 {
        let sub = 100 + frame;
        submit(rg, &w, sub);
        assert!(unsafe { pn_rg_pass_ops(rg, sub, 8, 0, 0, W, H, 1, 1, false, &mut ops) });
        assert_eq!((ops.l6_action, ops.l6_dc), (2, 1), "frame {frame}");
        unsafe { pn_rg_shadow_done(rg, sub) };
    }

    // Frame 72 is Recheck; expected - 1 permanently refuses it.
    submit(rg, &w, 172);
    assert!(unsafe { pn_rg_pass_ops(rg, 172, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
    assert_eq!((ops.l6_action, ops.l6_dc), (1, 0), "frame 72 recheck");
    let mut epoch = 0u32;
    assert!(unsafe { pn_rg_l6_bind(1, &mut epoch) });
    pn_rg_l6_complete(1, epoch, AREA - 1);
    unsafe { pn_rg_shadow_done(rg, 172) };

    submit(rg, &w, 173);
    assert!(!unsafe { pn_rg_pass_ops(rg, 173, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
    assert_eq!((ops.l6_action, ops.l6_dc), (0, 0), "permanently refused");
    unsafe { pn_rg_shadow_done(rg, 173) };

    // Prove a second program and verify expected + 1 also permanently refuses it.
    let w2 = make_world(PROG_FS2);
    for frame in 1..=8u64 {
        let sub = 200 + frame;
        submit(rg, &w2, sub);
        assert!(unsafe { pn_rg_pass_ops(rg, sub, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
        let mut epoch = 0u32;
        assert!(unsafe { pn_rg_l6_bind(2, &mut epoch) });
        pn_rg_l6_complete(2, epoch, AREA);
        unsafe { pn_rg_shadow_done(rg, sub) };
    }
    for frame in 9..=71u64 {
        let sub = 200 + frame;
        submit(rg, &w2, sub);
        assert!(unsafe { pn_rg_pass_ops(rg, sub, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
        assert_eq!((ops.l6_action, ops.l6_dc), (2, 1));
        unsafe { pn_rg_shadow_done(rg, sub) };
    }
    submit(rg, &w2, 272);
    assert!(unsafe { pn_rg_pass_ops(rg, 272, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
    assert_eq!((ops.l6_action, ops.l6_dc), (1, 0));
    let mut epoch = 0u32;
    assert!(unsafe { pn_rg_l6_bind(3, &mut epoch) });
    pn_rg_l6_complete(3, epoch, AREA + 1);
    unsafe { pn_rg_shadow_done(rg, 272) };
    submit(rg, &w2, 273);
    assert!(!unsafe { pn_rg_pass_ops(rg, 273, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
    unsafe { pn_rg_shadow_done(rg, 273) };

    // Shadow summary reports L6 proof counters.
    let mut buf = [0 as c_char; 1024];
    let n = unsafe { pn_rg_shadow_summary(rg, buf.as_mut_ptr(), buf.len()) };
    assert!(n > 0);
    let summary = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap();
    assert!(summary.contains("L6 proofs"), "summary: {summary}");
    assert!(summary.contains("refused 2"), "summary: {summary}");

    unsafe { pn_rg_destroy(rg) };
}

fn render_cond(mode: i32) -> Vec<u8> {
    let mut c: PRenderCond = unsafe { zeroed() };
    c.mode = mode;
    rec(OP_RENDER_COND, bytes_of(&c))
}

#[test]
fn l6_applies_to_unconditional_draw_in_deferred_submission() {
    let _guard = GLOBAL_L6_LOCK.lock().unwrap();
    let rg_off = new_rg(PN_RG_RULES_DEFAULT);
    unsafe { pn_rg_destroy(rg_off) };
    let rg = new_rg(PN_RG_RULE_L6_OVERWRITE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    // Unconditional fullscreen draw (op 8) followed by a memory render condition (mode 0)
    // and a conditional draw (op 10) that must NOT be treated as an L6 candidate.
    let w = world(&[
        state_word(1, 3 << 8), // LOGIC_OP_COPY
        state_word(2, 0xf),    // chmask slot 0 full
        ms_zero(),
        state_word(4, 2 << 3), // POLYGON_MODE_FILL
        state_word(5, 0),      // depth/stencil off
        vp_full(),
        set_rt1(42),
        bind_fs(PROG_FS),
        draw_tri(),     // op 8: unconditional
        render_cond(0), // op 9: RenderCond::Unknown -> deferred early plan
        draw_tri(),     // op 10: conditional -> excluded
        render_cond(2), // op 11: reset to unconditional Draw for next submission
    ]);
    let mut ops = PnRgPassOps::default();
    for frame in 1..=9u64 {
        let sub = 500 + frame;
        submit(rg, &w, sub);
        assert!(unsafe { pn_rg_pass_ops(rg, sub, 8, 0, 0, W, H, 1, 1, true, &mut ops) });
        if frame <= 8 {
            assert_eq!((ops.l6_action, ops.l6_dc), (1, 0), "frame {frame}");
            let mut epoch = 0u32;
            assert!(unsafe { pn_rg_l6_bind(0, &mut epoch) });
            pn_rg_l6_complete(0, epoch, AREA);
        } else {
            assert_eq!((ops.l6_action, ops.l6_dc), (2, 1), "frame 9 DontCare");
        }
        assert!(!unsafe { pn_rg_pass_ops(rg, sub, 10, 0, 0, W, H, 1, 1, true, &mut ops) });
        assert_eq!((ops.l6_action, ops.l6_dc), (0, 0), "conditional excluded");
        unsafe { pn_rg_shadow_done(rg, sub) };
    }
    unsafe { pn_rg_destroy(rg) };
}
