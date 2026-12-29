// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Integration tests for L2 clear folding and L8 dead-store elimination
// across barriers, inline UB updates, multi-draw runs, and negative safety hazards.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};

use rt_ir::{
    DISCARD_DS, OP_BARRIER, OP_BIND_PROGRAM, OP_CLEAR_COLOR, OP_CLEAR_DS, OP_DISCARD, OP_DISPATCH,
    OP_DRAW, OP_END, OP_RENDER_COND, OP_SCISSOR, OP_SET_RT, OP_UPDATE_UB, OP_WAIT_EVENT,
    OP_WAIT_SYNC, PBindProgram, PClearColor, PClearDs, PDiscard, PDraw, PRenderCond, PScissor,
    PSetRt, PUpdateUb,
};
use rt_rendergraph::shadow::{
    PnRgAttachment, PnRgProgramFacts, PnRgShadowHooks, PnRgShadowSwitches, PnRgTargets,
    pn_rg_shadow_done, pn_rg_shadow_submit,
};
use rt_rendergraph::{
    PN_RG_DS_DEPTH, PN_RG_DS_STENCIL, PN_RG_RULE_L1_DISCARD, PN_RG_RULE_L2_CLEAR,
    PN_RG_RULE_L8_DEAD_STORE, PN_RG_RULE_MARKS_ONLY, PN_RG_RULE_NO_COMPARE, PN_RG_RULES_DEFAULT,
    PnRenderGraph, PnRgConfig, PnRgQueuedClear, pn_rg_abi_version, pn_rg_create, pn_rg_destroy,
    pn_rg_plan_dead_store, pn_rg_plan_fold, pn_rg_plan_pass_count, pn_rg_rule_on, pn_rg_rules,
};

const PROG_CLEAN: u64 = 0x100;
const PROG_IMG_READ: u64 = 0x200;
const SUB_ID: u64 = 0x55;
const SEG_ADDR: u64 = 0x2000;

struct World {
    segs: HashMap<u64, Vec<u8>>,
}

fn bytes_of<T>(p: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((p as *const T).cast::<u8>(), size_of::<T>()) }
}

fn rec(op: u32, payload: &[u8]) -> Vec<u8> {
    let total = 8 + payload.len();
    let padded = (total + 7) & !7;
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

fn set_rt(colors: &[u64], depth: u64) -> Vec<u8> {
    let mut p: PSetRt = unsafe { zeroed() };
    p.n = colors.len() as i32;
    for (i, &c) in colors.iter().enumerate() {
        p.color[i] = c;
    }
    p.depth = depth;
    rec(OP_SET_RT, bytes_of(&p))
}

fn bind_prog(prog: u64) -> Vec<u8> {
    let mut p: PBindProgram = unsafe { zeroed() };
    p.prog = prog;
    p.stages = 0x3;
    rec(OP_BIND_PROGRAM, bytes_of(&p))
}

fn draw() -> Vec<u8> {
    let mut p: PDraw = unsafe { zeroed() };
    p.prim = 4;
    p.count = 3;
    p.instances = 1;
    rec(OP_DRAW, bytes_of(&p))
}

fn clear_c(index: i32, mask: i32) -> Vec<u8> {
    let mut p: PClearColor = unsafe { zeroed() };
    p.index = index;
    p.mask = mask;
    rec(OP_CLEAR_COLOR, bytes_of(&p))
}

fn clear_ds(depth_mask: i32, stencil_mask: i32) -> Vec<u8> {
    let mut p: PClearDs = unsafe { zeroed() };
    p.depth_mask = depth_mask;
    p.stencil_mask = stencil_mask;
    rec(OP_CLEAR_DS, bytes_of(&p))
}

fn scissor(x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
    let p = PScissor { x, y, w, h };
    rec(OP_SCISSOR, bytes_of(&p))
}

fn barrier() -> Vec<u8> {
    rec(OP_BARRIER, &0u32.to_le_bytes())
}

fn update_ub(dst: u64, size: u64) -> Vec<u8> {
    let p = PUpdateUb {
        dst,
        size,
        data: [],
    };
    let mut payload = Vec::with_capacity(size_of::<PUpdateUb>() + size as usize);
    payload.extend_from_slice(bytes_of(&p));
    payload.resize(size_of::<PUpdateUb>() + size as usize, 0);
    rec(OP_UPDATE_UB, &payload)
}

fn discard_c(index: i32) -> Vec<u8> {
    let p = PDiscard { index, kind: 0 };
    rec(OP_DISCARD, bytes_of(&p))
}

fn discard_ds() -> Vec<u8> {
    let p = PDiscard {
        index: 0,
        kind: DISCARD_DS,
    };
    rec(OP_DISCARD, bytes_of(&p))
}

fn render_cond_mem() -> Vec<u8> {
    render_cond(0)
}

fn render_cond(mode: i32) -> Vec<u8> {
    let mut p: PRenderCond = unsafe { zeroed() };
    p.mode = mode;
    rec(OP_RENDER_COND, bytes_of(&p))
}

fn wait_event() -> Vec<u8> {
    rec(OP_WAIT_EVENT, &[0u8; 16])
}

fn wait_sync() -> Vec<u8> {
    rec(OP_WAIT_SYNC, &[0u8; 8])
}

fn dispatch() -> Vec<u8> {
    rec(OP_DISPATCH, &[0u8; 64])
}

unsafe extern "C" fn seg_cb(ctx: *mut c_void, addr: u64, len: *mut usize) -> *const u8 {
    let w = unsafe { &*(ctx as *const World) };
    let Some(v) = w.segs.get(&addr) else {
        return std::ptr::null();
    };
    if !len.is_null() {
        unsafe { *len = 0 };
    }
    v.as_ptr()
}

/// Target callback where serial 50 is double-wide (2560x720) to test L2 folding on an attachment
/// larger than the pass render area (1280x720).
unsafe extern "C" fn targets_cb(_ctx: *mut c_void, rt: *const c_void, out: *mut PnRgTargets) {
    let rt = unsafe { &*(rt as *const PSetRt) };
    let out = unsafe { &mut *out };
    let n = rt.n.clamp(0, 8) as usize;
    out.n_colors = n as u8;
    let mut min_w = u32::MAX;
    let mut min_h = u32::MAX;
    for i in 0..n {
        let s = rt.color[i];
        if s != 0 {
            let (w, h) = if s == 50 { (2560, 720) } else { (1280, 720) };
            min_w = min_w.min(w);
            min_h = min_h.min(h);
            out.colors[i] = PnRgAttachment {
                serial: s,
                view: 0,
                width: w,
                height: h,
                layers: 1,
                channels: 0xf,
                present: true,
            };
        }
    }
    if rt.depth != 0 {
        let (w, h) = (1280, 720);
        min_w = min_w.min(w);
        min_h = min_h.min(h);
        out.depth = PnRgAttachment {
            serial: rt.depth,
            view: 0,
            width: w,
            height: h,
            layers: 1,
            channels: 0,
            present: true,
        };
        out.depth_aspect = true;
        out.stencil_aspect = true;
    }
    if min_w == u32::MAX {
        out.width = 0;
        out.height = 0;
        out.layers = 0;
    } else {
        out.width = min_w;
        out.height = min_h;
        out.layers = 1;
    }
}

unsafe extern "C" fn bind_cb(
    _ctx: *mut c_void,
    prog: u64,
    stages: u32,
    out: *mut PnRgProgramFacts,
) -> u32 {
    let (known, img_read_free) = match prog {
        PROG_CLEAN => (true, true),
        PROG_IMG_READ => (true, false),
        _ => (false, false),
    };
    unsafe {
        *out = PnRgProgramFacts {
            key: prog,
            writing_stages: 0,
            tf_capture: false,
            bound: prog != 0,
            known,
            facts_known: known,
            img_read_free,
            unbounded_reads: 0,
            ..Default::default()
        };
    }
    stages
}

fn switches() -> PnRgShadowSwitches {
    PnRgShadowSwitches {
        chunk_draws: 0,
        chunk_pass_draws: 0,
        pass_keep: true,
        bar_keep: true,
        pass_clears: true,
        max_parts: 32,
        ..Default::default()
    }
}

fn create_rg(rule_mask: u32) -> *mut PnRenderGraph {
    let cfg = PnRgConfig {
        abi_version: pn_rg_abi_version(),
        rule_mask,
        ..Default::default()
    };
    let rg = unsafe { pn_rg_create(&cfg) };
    assert!(!rg.is_null());
    rg
}

fn submit_world(rg: *mut PnRenderGraph, w: &World) {
    let h = PnRgShadowHooks {
        ctx: (w as *const World).cast_mut().cast(),
        segment: Some(seg_cb),
        targets: Some(targets_cb),
        bind: Some(bind_cb),
        program: None,
        captures: None,
    };
    let s = switches();
    let handles = [SEG_ADDR];
    assert_eq!(
        unsafe { pn_rg_shadow_submit(rg, 1, SUB_ID, handles.as_ptr(), 1, &h, &s) },
        0
    );
}

fn dead_at(rg: *mut PnRenderGraph, at: u32) -> (bool, u32, u32) {
    let mut c = 0u32;
    let mut ds = 0u32;
    let ok = unsafe { pn_rg_plan_dead_store(rg, SUB_ID, at, &mut c, &mut ds) };
    (ok, c, ds)
}

#[test]
fn l2_clear_rule_is_opt_in_and_l1_discard_is_off_in_default_rules() {
    assert!(!pn_rg_rule_on(-1, PN_RG_RULE_L2_CLEAR));
    assert!(pn_rg_rule_on(-1, PN_RG_RULE_L8_DEAD_STORE));
    assert!(!pn_rg_rule_on(-1, PN_RG_RULE_L1_DISCARD));
    assert_eq!(pn_rg_rules(-1), PN_RG_RULES_DEFAULT);
    assert!(pn_rg_rule_on(
        (PN_RG_RULES_DEFAULT | PN_RG_RULE_L2_CLEAR) as i32,
        PN_RG_RULE_L2_CLEAR
    ));
}

#[test]
fn l2_clear_folds_render_area_clear_on_larger_attachment_when_enabled() {
    // Color slot 0 (serial 50) is 2560x720, depth (serial 99) is 1280x720 -> pass area 1280x720.
    // Clear scissored to exactly (0, 0, 1280, 720) folds when L2_CLEAR is enabled.
    let ops = [
        bind_prog(PROG_CLEAN),    // 0
        set_rt(&[50], 99),        // 1
        scissor(0, 0, 1280, 720), // 2
        clear_c(0, 0xf),          // 3
        draw(),                   // 4 -> pass begins here
    ];
    let w = world(&ops);
    let rg = create_rg(
        PN_RG_RULES_DEFAULT | PN_RG_RULE_L2_CLEAR | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY,
    );
    submit_world(rg, &w);
    assert_eq!(unsafe { pn_rg_plan_pass_count(rg, SUB_ID) }, 1);
    let q = PnRgQueuedClear {
        image: 50,
        x: 0,
        y: 0,
        w: 1280,
        h: 720,
    };
    assert_eq!(
        unsafe { pn_rg_plan_fold(rg, SUB_ID, 4, &q, 1, 1280, 720) },
        1
    );
    // Negative: partial scissor must not fold.
    let q_part = PnRgQueuedClear { w: 640, ..q };
    assert_eq!(
        unsafe { pn_rg_plan_fold(rg, SUB_ID, 4, &q_part, 1, 1280, 720) },
        0
    );
    // Negative: non-zero offset must not fold.
    let q_off = PnRgQueuedClear { x: 1, ..q };
    assert_eq!(
        unsafe { pn_rg_plan_fold(rg, SUB_ID, 4, &q_off, 1, 1280, 720) },
        0
    );
    unsafe { pn_rg_shadow_done(rg, SUB_ID) };
    unsafe { pn_rg_destroy(rg) };
}

#[test]
fn l2_clear_folds_depth_after_partial_color_clear_and_keeps_same_slot_late() {
    let ops_disjoint = [
        bind_prog(PROG_CLEAN),    // 0
        set_rt(&[10], 99),        // 1
        scissor(0, 0, 640, 720),  // 2
        clear_c(0, 0xf),          // 3 partial color
        scissor(0, 0, 1280, 720), // 4
        clear_ds(1, 0xff),        // 5 full depth+stencil
        draw(),                   // 6
    ];
    let w = world(&ops_disjoint);
    let rg = create_rg(PN_RG_RULES_DEFAULT | PN_RG_RULE_L2_CLEAR | PN_RG_RULE_NO_COMPARE);
    submit_world(rg, &w);
    let qs = [
        PnRgQueuedClear {
            image: 10,
            x: 0,
            y: 0,
            w: 640,
            h: 720,
        },
        PnRgQueuedClear {
            image: 99,
            x: 0,
            y: 0,
            w: 1280,
            h: 720,
        },
    ];
    // Only clear 1 (depth+stencil) folds; clear 0 (partial color) stays late.
    assert_eq!(
        unsafe { pn_rg_plan_fold(rg, SUB_ID, 6, qs.as_ptr(), 2, 1280, 720) },
        0b10
    );
    unsafe { pn_rg_shadow_done(rg, SUB_ID) };
    unsafe { pn_rg_destroy(rg) };

    // Negative: partial then full clear on the same color slot must NOT fold either.
    let ops_same_slot = [
        bind_prog(PROG_CLEAN),    // 0
        set_rt(&[10], 0),         // 1
        scissor(0, 0, 640, 720),  // 2
        clear_c(0, 0xf),          // 3 partial
        scissor(0, 0, 1280, 720), // 4
        clear_c(0, 0xf),          // 5 full
        draw(),                   // 6
    ];
    let w2 = world(&ops_same_slot);
    let rg2 = create_rg(PN_RG_RULES_DEFAULT | PN_RG_RULE_L2_CLEAR | PN_RG_RULE_NO_COMPARE);
    submit_world(rg2, &w2);
    let qs2 = [
        PnRgQueuedClear {
            image: 10,
            x: 0,
            y: 0,
            w: 640,
            h: 720,
        },
        PnRgQueuedClear {
            image: 10,
            x: 0,
            y: 0,
            w: 1280,
            h: 720,
        },
    ];
    assert_eq!(
        unsafe { pn_rg_plan_fold(rg2, SUB_ID, 6, qs2.as_ptr(), 2, 1280, 720) },
        0
    );
    unsafe { pn_rg_shadow_done(rg2, SUB_ID) };
    unsafe { pn_rg_destroy(rg2) };
}

#[test]
fn l8_preserves_later_dead_across_barrier_and_inline_ub_update() {
    // Pass on RT 10 -> Barrier -> inline UB update -> Pass on RT 20 (img_safe) -> full clear 10.
    let ops = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2 <- single draw on RT 10, dead before full clear at 7
        barrier(),             // 3
        update_ub(0x4000, 64), // 4
        set_rt(&[20], 0),      // 5
        draw(),                // 6
        set_rt(&[10], 0),      // 7
        clear_c(0, 0xf),       // 8
    ];
    let w = world(&ops);
    let rg = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg, &w);
    assert_eq!(dead_at(rg, 2), (true, 0b1, 0));
    unsafe { pn_rg_destroy(rg) };

    // Depth/stencil variant across barrier + update_ub before the separating pass.
    let ops_ds = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 99),     // 1
        draw(),                // 2
        barrier(),             // 3
        update_ub(0x5000, 16), // 4
        set_rt(&[20], 0),      // 5
        draw(),                // 6
        set_rt(&[], 99),       // 7
        clear_ds(1, 0xff),     // 8
    ];
    let w_ds = world(&ops_ds);
    let rg_ds = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg_ds, &w_ds);
    assert_eq!(
        dead_at(rg_ds, 2),
        (true, 0, PN_RG_DS_DEPTH | PN_RG_DS_STENCIL)
    );
    unsafe { pn_rg_destroy(rg_ds) };

    // Conservative boundary: update_ub immediately before clear_ds drops pending cur_clears
    // because backward analysis has not yet seen a pass-separating draw on another RtSet.
    let ops_ds_conserv = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 99),     // 1
        draw(),                // 2
        barrier(),             // 3
        set_rt(&[20], 0),      // 4
        draw(),                // 5
        update_ub(0x5000, 16), // 6
        set_rt(&[], 99),       // 7
        clear_ds(1, 0xff),     // 8
    ];
    let w_dsc = world(&ops_ds_conserv);
    let rg_dsc =
        create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg_dsc, &w_dsc);
    assert_eq!(dead_at(rg_dsc, 2), (false, 0, 0));
    unsafe { pn_rg_destroy(rg_dsc) };

    // Discard after intervening RT pass across barrier.
    let ops_disc = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 99),     // 1
        draw(),                // 2
        barrier(),             // 3
        set_rt(&[20], 0),      // 4
        draw(),                // 5
        set_rt(&[10], 99),     // 6
        discard_c(0),          // 7
        discard_ds(),          // 8
    ];
    let w_disc = world(&ops_disc);
    let rg_disc =
        create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg_disc, &w_disc);
    assert_eq!(
        dead_at(rg_disc, 2),
        (true, 0b1, PN_RG_DS_DEPTH | PN_RG_DS_STENCIL)
    );
    unsafe { pn_rg_destroy(rg_disc) };
}

#[test]
fn l8_negative_safety_same_pass_barrier_ub_partial_read_work_and_multidraw() {
    // 1. Barrier between draw and clear+draw on SAME RtSet must NOT flush cur_clears backwards
    //    (a kept barrier leaves all three in one pass).
    let ops_same_bar = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2
        barrier(),             // 3
        clear_c(0, 0xf),       // 4
        draw(),                // 5
    ];
    let w1 = world(&ops_same_bar);
    let rg1 = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg1, &w1);
    assert_eq!(dead_at(rg1, 2), (false, 0, 0));
    unsafe { pn_rg_destroy(rg1) };

    // 2. Deferred inline UB update between draw and full clear on SAME RtSet must stay STORE.
    let ops_same_ub = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2
        update_ub(0x4000, 64), // 3
        clear_c(0, 0xf),       // 4
    ];
    let w2 = world(&ops_same_ub);
    let rg2 = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg2, &w2);
    assert_eq!(dead_at(rg2, 2), (false, 0, 0));
    unsafe { pn_rg_destroy(rg2) };

    // 3. Re-bound draw after barrier before full clear must invalidate serial 10 for earlier draw.
    let ops_rebound = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2 <- must stay STORE
        barrier(),             // 3
        draw(),                // 4 <- last draw before switch
        set_rt(&[20], 0),      // 5
        draw(),                // 6
        set_rt(&[10], 0),      // 7
        clear_c(0, 0xf),       // 8
    ];
    let w3 = world(&ops_rebound);
    let rg3 = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg3, &w3);
    assert_eq!(dead_at(rg3, 2), (false, 0, 0));
    assert_eq!(dead_at(rg3, 4), (true, 0b1, 0));
    unsafe { pn_rg_destroy(rg3) };

    // 4. Subsequent image-reading draw or work op after barrier still resets later_dead.
    for mid in [
        vec![set_rt(&[20], 0), bind_prog(PROG_IMG_READ), draw()],
        vec![dispatch()],
    ] {
        let mut ops = vec![bind_prog(PROG_CLEAN), set_rt(&[10], 0), draw(), barrier()];
        ops.extend(mid);
        ops.push(set_rt(&[10], 0));
        ops.push(clear_c(0, 0xf));
        let wm = world(&ops);
        let rgm =
            create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
        submit_world(rgm, &wm);
        assert_eq!(dead_at(rgm, 2), (false, 0, 0));
        unsafe { pn_rg_destroy(rgm) };
    }

    // 5. Partial scissor clear, conditional clear, unreferenced at submission end, and multi-draw
    //    first draw must all stay STORE.
    let ops_partial = [
        bind_prog(PROG_CLEAN),   // 0
        set_rt(&[10], 0),        // 1
        draw(),                  // 2
        barrier(),               // 3
        set_rt(&[20], 0),        // 4
        draw(),                  // 5
        set_rt(&[10], 0),        // 6
        scissor(0, 0, 640, 720), // 7
        clear_c(0, 0xf),         // 8
    ];
    let w5 = world(&ops_partial);
    let rg5 = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg5, &w5);
    assert_eq!(dead_at(rg5, 2), (false, 0, 0));
    unsafe { pn_rg_destroy(rg5) };

    let ops_cond = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2
        barrier(),             // 3
        set_rt(&[20], 0),      // 4
        draw(),                // 5
        render_cond_mem(),     // 6
        set_rt(&[10], 0),      // 7
        clear_c(0, 0xf),       // 8
    ];
    let w6 = world(&ops_cond);
    let rg6 = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg6, &w6);
    assert_eq!(dead_at(rg6, 2), (false, 0, 0));
    unsafe { pn_rg_destroy(rg6) };

    let ops_eos = [bind_prog(PROG_CLEAN), set_rt(&[10], 0), draw(), barrier()];
    let w7 = world(&ops_eos);
    let rg7 = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg7, &w7);
    assert_eq!(dead_at(rg7, 2), (false, 0, 0));
    unsafe { pn_rg_destroy(rg7) };

    let ops_multi = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2 <- D1 stays STORE (runtime split hazard)
        draw(),                // 3 <- D2 gets dead-store
        barrier(),             // 4
        set_rt(&[20], 0),      // 5
        draw(),                // 6
        set_rt(&[10], 0),      // 7
        clear_c(0, 0xf),       // 8
    ];
    let w8 = world(&ops_multi);
    let rg8 = create_rg(PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY);
    submit_world(rg8, &w8);
    assert_eq!(dead_at(rg8, 2), (false, 0, 0));
    assert_eq!(dead_at(rg8, 3), (true, 0b1, 0));
    unsafe { pn_rg_destroy(rg8) };
}

#[test]
fn l8_masked_or_partial_clear_resets_active_pass_tracking() {
    let rules = PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;

    // 1. Masked color clear on slot 0 must NOT emit dead-store for slot 1 or leave cur_* active.
    let ops_masked_c = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10, 11], 0),  // 1
        draw(),                // 2
        clear_c(0, 0x7),       // 3 <- masked clear of slot 0
        set_rt(&[20], 0),      // 4
        draw(),                // 5
        set_rt(&[10, 11], 0),  // 6
        clear_c(0, 0xf),       // 7
        clear_c(1, 0xf),       // 8
    ];
    let w1 = world(&ops_masked_c);
    let rg1 = create_rg(rules);
    submit_world(rg1, &w1);
    assert_eq!(dead_at(rg1, 3), (false, 0, 0));
    unsafe { pn_rg_destroy(rg1) };

    // 2. Partial scissor color clear on slot 0 must NOT emit dead-store for slot 1.
    let ops_partial_c = [
        bind_prog(PROG_CLEAN),    // 0
        set_rt(&[10, 11], 0),     // 1
        draw(),                   // 2
        scissor(0, 0, 640, 720),  // 3
        clear_c(0, 0xf),          // 4 <- partial rect clear of slot 0
        scissor(0, 0, 1280, 720), // 5
        set_rt(&[20], 0),         // 6
        draw(),                   // 7
        set_rt(&[10, 11], 0),     // 8
        clear_c(0, 0xf),          // 9
        clear_c(1, 0xf),          // 10
    ];
    let w2 = world(&ops_partial_c);
    let rg2 = create_rg(rules);
    submit_world(rg2, &w2);
    assert_eq!(dead_at(rg2, 4), (false, 0, 0));
    unsafe { pn_rg_destroy(rg2) };

    // 3. Masked stencil clear must NOT emit dead-store for a dead color attachment.
    let ops_masked_ds = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 99),     // 1
        draw(),                // 2
        clear_ds(1, 0x0f),     // 3 <- masked stencil clear
        set_rt(&[20], 0),      // 4
        draw(),                // 5
        set_rt(&[10], 99),     // 6
        clear_c(0, 0xf),       // 7
        clear_ds(1, 0xff),     // 8
    ];
    let w3 = world(&ops_masked_ds);
    let rg3 = create_rg(rules);
    submit_world(rg3, &w3);
    assert_eq!(dead_at(rg3, 3), (false, 0, 0));
    unsafe { pn_rg_destroy(rg3) };

    // 4. Masked clear must NOT flush pending cur_clears when switching RtSet backwards.
    let ops_no_flush = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10, 11], 0),  // 1
        draw(),                // 2
        clear_c(0, 0x7),       // 3 <- masked clear on [10, 11]
        set_rt(&[10], 0),      // 4 <- different RtSet
        clear_c(0, 0xf),       // 5 <- full clear on [10]
    ];
    let w4 = world(&ops_no_flush);
    let rg4 = create_rg(rules);
    submit_world(rg4, &w4);
    assert_eq!(dead_at(rg4, 2), (false, 0, 0));
    assert_eq!(dead_at(rg4, 3), (false, 0, 0));
    unsafe { pn_rg_destroy(rg4) };

    // 5. Masked clear drops pending cur_clears of another slot on the same RtSet.
    let ops_drop_cur = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10, 11], 0),  // 1
        draw(),                // 2
        clear_c(0, 0x7),       // 3 <- masked clear drops cur_clears
        clear_c(1, 0xf),       // 4
    ];
    let w5 = world(&ops_drop_cur);
    let rg5 = create_rg(rules);
    submit_world(rg5, &w5);
    assert_eq!(dead_at(rg5, 2), (false, 0, 0));
    unsafe { pn_rg_destroy(rg5) };

    // 6. Full clear before masked clear: masked clear emits nothing.
    let ops_full_then_masked = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10, 11], 0),  // 1
        draw(),                // 2
        clear_c(1, 0xf),       // 3
        clear_c(0, 0x7),       // 4 <- masked clear
        set_rt(&[20], 0),      // 5
        draw(),                // 6
        set_rt(&[10, 11], 0),  // 7
        clear_c(0, 0xf),       // 8
        clear_c(1, 0xf),       // 9
    ];
    let w6 = world(&ops_full_then_masked);
    let rg6 = create_rg(rules);
    submit_world(rg6, &w6);
    assert_eq!(dead_at(rg6, 4), (false, 0, 0));
    unsafe { pn_rg_destroy(rg6) };

    // 7. Full unmasked clear baseline stays DEAD.
    let ops_full = [
        bind_prog(PROG_CLEAN),    // 0
        set_rt(&[10], 0),         // 1
        draw(),                   // 2
        set_rt(&[20], 0),         // 3
        draw(),                   // 4
        set_rt(&[10], 0),         // 5
        scissor(0, 0, 1280, 720), // 6
        clear_c(0, 0xf),          // 7
    ];
    let w7 = world(&ops_full);
    let rg7 = create_rg(rules);
    submit_world(rg7, &w7);
    assert_eq!(dead_at(rg7, 2), (true, 0b1, 0));
    unsafe { pn_rg_destroy(rg7) };
}

#[test]
fn l8_waits_and_memory_render_cond_break_liveness_while_const_cond_preserves_it() {
    let rules = PN_RG_RULE_L8_DEAD_STORE | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;

    // 1. OP_WAIT_EVENT and OP_WAIT_SYNC break L8 both before and after the separating pass.
    for wait_op in [wait_event(), wait_sync()] {
        let ops_before = [
            bind_prog(PROG_CLEAN), // 0
            set_rt(&[10], 0),      // 1
            draw(),                // 2
            wait_op.clone(),       // 3
            set_rt(&[20], 0),      // 4
            draw(),                // 5
            set_rt(&[10], 0),      // 6
            clear_c(0, 0xf),       // 7
        ];
        let wb = world(&ops_before);
        let rgb = create_rg(rules);
        submit_world(rgb, &wb);
        assert_eq!(dead_at(rgb, 2), (false, 0, 0));
        unsafe { pn_rg_destroy(rgb) };

        let ops_after = [
            bind_prog(PROG_CLEAN), // 0
            set_rt(&[10], 0),      // 1
            draw(),                // 2
            set_rt(&[20], 0),      // 3
            draw(),                // 4
            wait_op,               // 5
            set_rt(&[10], 0),      // 6
            clear_c(0, 0xf),       // 7
        ];
        let wa = world(&ops_after);
        let rga = create_rg(rules);
        submit_world(rga, &wa);
        assert_eq!(dead_at(rga, 2), (false, 0, 0));
        unsafe { pn_rg_destroy(rga) };
    }

    // 2. OP_RENDER_COND mode 0 and mode 1 followed by mode 2 do not break unconditional L8 when
    // no conditional clear/discard or image-reading draw intervenes; a conditional clear or
    // image-reading draw inside the block still prevents L8 dead-store.
    for mode in [0, 1] {
        let ops_rc = [
            bind_prog(PROG_CLEAN), // 0
            set_rt(&[10], 0),      // 1
            draw(),                // 2
            render_cond(mode),     // 3
            render_cond(2),        // 4
            set_rt(&[20], 0),      // 5
            draw(),                // 6
            set_rt(&[10], 0),      // 7
            clear_c(0, 0xf),       // 8
        ];
        let w = world(&ops_rc);
        let rg = create_rg(rules);
        submit_world(rg, &w);
        assert_eq!(dead_at(rg, 2), (true, 0b1, 0), "mode={mode}");
        unsafe { pn_rg_destroy(rg) };

        let ops_rc_clear = [
            bind_prog(PROG_CLEAN), // 0
            set_rt(&[10], 0),      // 1
            draw(),                // 2
            set_rt(&[20], 0),      // 3
            draw(),                // 4
            render_cond(mode),     // 5
            set_rt(&[10], 0),      // 6
            clear_c(0, 0xf),       // 7 (conditional clear must not kill prior store)
        ];
        let wc = world(&ops_rc_clear);
        let rgc = create_rg(rules);
        submit_world(rgc, &wc);
        assert_eq!(dead_at(rgc, 2), (false, 0, 0), "cond clear mode={mode}");
        unsafe { pn_rg_destroy(rgc) };
    }

    // 3. OP_RENDER_COND mode 2 preserves valid unconditional L8 dead-store.
    let ops_rc2 = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2
        render_cond(2),        // 3
        set_rt(&[20], 0),      // 4
        draw(),                // 5
        set_rt(&[10], 0),      // 6
        clear_c(0, 0xf),       // 7
    ];
    let w2 = world(&ops_rc2);
    let rg2 = create_rg(rules);
    submit_world(rg2, &w2);
    assert_eq!(dead_at(rg2, 2), (true, 0b1, 0));
    unsafe { pn_rg_destroy(rg2) };

    // 4. OP_RENDER_COND mode 3 skips intervening clear and mode 2 resumes unconditional L8.
    let ops_rc3 = [
        bind_prog(PROG_CLEAN), // 0
        set_rt(&[10], 0),      // 1
        draw(),                // 2
        render_cond(3),        // 3
        clear_c(0, 0xf),       // 4 (skipped)
        render_cond(2),        // 5
        set_rt(&[20], 0),      // 6
        draw(),                // 7
        set_rt(&[10], 0),      // 8
        clear_c(0, 0xf),       // 9
    ];
    let w3 = world(&ops_rc3);
    let rg3 = create_rg(rules);
    submit_world(rg3, &w3);
    assert_eq!(dead_at(rg3, 2), (true, 0b1, 0));
    unsafe { pn_rg_destroy(rg3) };

    // 5. L2 folding remains intact across OP_RENDER_COND mode 2.
    let ops_l2 = [
        bind_prog(PROG_CLEAN),    // 0
        set_rt(&[50], 99),        // 1
        scissor(0, 0, 1280, 720), // 2
        clear_c(0, 0xf),          // 3
        render_cond(2),           // 4
        draw(),                   // 5
    ];
    let wl2 = world(&ops_l2);
    let rgl2 = create_rg(
        PN_RG_RULES_DEFAULT | PN_RG_RULE_L2_CLEAR | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY,
    );
    submit_world(rgl2, &wl2);
    let q = PnRgQueuedClear {
        image: 50,
        x: 0,
        y: 0,
        w: 1280,
        h: 720,
    };
    assert_eq!(
        unsafe { pn_rg_plan_fold(rgl2, SUB_ID, 5, &q, 1, 1280, 720) },
        1
    );
    unsafe { pn_rg_shadow_done(rgl2, SUB_ID) };
    unsafe { pn_rg_destroy(rgl2) };
}
