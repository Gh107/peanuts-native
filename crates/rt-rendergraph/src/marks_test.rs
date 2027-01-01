// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The replay gets the same answers from a graph that gathers only what its rules read (`lower::Gather`) and remembers the
// programs bound (`program_memo`) as from one that gathers and compares everything and asks for every bind: random submissions of two queues, every record asked about.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::offset_of;

use crate::abi::*;
use crate::shadow::*;
use rt_ir::*;

struct Rand(u64);

impl Rand {
    fn n(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) % n
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.n(of.len() as u64) as usize]
    }
}

const SIZE: (u32, u32) = (64, 32);

type Segments = HashMap<u64, Vec<u64>>;

unsafe extern "C" fn segment(ctx: *mut c_void, h: u64, len: *mut usize) -> *const u8 {
    // SAFETY: `submit` hands in its segments.
    let segs = unsafe { &*ctx.cast::<Segments>() };
    let Some(s) = segs.get(&h) else {
        return std::ptr::null();
    };
    // the length of every other one is left to the walk
    unsafe { *len = if h & 8 != 0 { s.len() * 8 } else { 0 } };
    s.as_ptr().cast()
}

unsafe extern "C" fn targets(_: *mut c_void, rt: *const c_void, out: *mut PnRgTargets) {
    // SAFETY: the hook contract.
    let (rt, out) = unsafe { (&*rt.cast::<PSetRt>(), &mut *out) };
    // texture 5 has no serial, 6 is half as large
    let at = |t: u64| PnRgAttachment {
        serial: if t == 5 { 0 } else { t & 0xff },
        width: SIZE.0 >> u32::from(t == 6),
        height: SIZE.1,
        layers: 1,
        channels: 0xf,
        present: t != 0,
        ..Default::default()
    };
    out.n_colors = rt.n as u8;
    for i in 0..rt.n as usize {
        out.colors[i] = at(rt.color[i]);
    }
    out.depth = at(rt.depth);
    out.depth_aspect = rt.depth != 0;
    out.stencil_aspect = rt.depth & 1 != 0;
}

thread_local! {
    /// The stamp `program` gives, and the binds asked for.
    static STAMP: Cell<u64> = const { Cell::new(1) };
    static ASKED: Cell<u32> = const { Cell::new(0) };
    /// What `captures` says of every vertex shader.
    static CAPTURES: Cell<bool> = const { Cell::new(true) };
}

unsafe extern "C" fn program(_: *mut c_void, p: u64, stamp: *mut u64) -> u64 {
    // SAFETY: the hook contract.
    unsafe { *stamp = STAMP.get() };
    if p & 1 != 0 { 0 } else { p }
}

unsafe extern "C" fn captures(_: *mut c_void, vertex: u64) -> bool {
    assert_eq!(vertex, 0x5e_0000);
    CAPTURES.get()
}

/// A program's facts are the bits of its address, and of the stamp.
unsafe extern "C" fn bind(_: *mut c_void, p: u64, stages: u32, out: *mut PnRgProgramFacts) -> u32 {
    ASKED.set(ASKED.get() + 1);
    let p = if p == 0 {
        0
    } else {
        p ^ (STAMP.get() / 2 % 4) << 9
    };
    let bit = |i: u32| p >> i & 1 != 0;
    // SAFETY: the hook contract.
    unsafe {
        *out = PnRgProgramFacts {
            key: p,
            bound: p != 0,
            known: p & 0xf0 != 0,
            pre_frag_quiet: bit(8) || bit(9),
            img_read_free: bit(9) || bit(10),
            writing_stages: u32::from(p & 0xf000 == 0) << 1,
            tf_capture: p & 0xf_0000 == 0,
            vertex: 0x5e_0000,
            facts_known: !bit(11) || bit(12),
            fs_outputs: 0xf,
            fs_full_outputs: 0xf,
            ..Default::default()
        }
    };
    stages
}

fn words(op: u32, payload: &[u32]) -> Vec<u64> {
    let mut w = vec![0u64; 1 + payload.len().div_ceil(2)];
    w[0] = u64::from(op) | (w.len() as u64 * 8) << 32;
    for (i, &x) in payload.iter().enumerate() {
        w[1 + i / 2] |= u64::from(x) << (32 * (i % 2));
    }
    w
}

fn of<T: Payload>(op: u32, p: T) -> Vec<u64> {
    let mut b = vec![0u32; size_of::<T>().div_ceil(4)];
    // SAFETY: plain data of that size.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&raw const p).cast::<u8>(),
            b.as_mut_ptr().cast(),
            size_of::<T>(),
        );
    }
    words(op, &b)
}

/// As the recorder writes it: only the first `n` bytes of the payload.
fn cut(rec: Vec<u64>, n: usize) -> Vec<u64> {
    let words = 1 + n.div_ceil(8);
    let mut w = rec[..words].to_vec();
    w[0] = w[0] & 0xffff_ffff | (words as u64 * 8) << 32;
    w
}

fn zero<T: Payload>() -> T {
    // SAFETY: plain data.
    unsafe { std::mem::zeroed() }
}

fn record(r: &mut Rand) -> Vec<u64> {
    match r.n(100) {
        0..=9 => {
            let mut p: PSetRt = zero();
            p.n = r.n(3) as i32;
            for i in 0..p.n as usize {
                p.color[i] = r.n(7) + r.n(2) * 0x100;
                p.has_cview[i] = u8::from(r.n(4) == 0);
                p.cview[i][0] = 1;
                p.cview[i][1] = r.n(2) as u16;
            }
            p.depth = r.one(&[0, 0, 3, 4, 5]);
            of(OP_SET_RT, p)
        }
        10..=17 => {
            let mut p: PBindProgram = zero();
            p.prog = match r.n(12) {
                0 => 0,
                // reads and writes nothing
                1..=7 => 0x1_13f0,
                _ => r.n(1 << 20),
            };
            p.stages = r.one(&[1, 2, 3, 0x1f]);
            of(OP_BIND_PROGRAM, p)
        }
        18..=25 => {
            let mut p: PBindState = zero();
            p.kind = r.n(7) as i32;
            // often the state of a draw that overwrites its target
            let plain = r.n(3) != 0;
            p.bytes = std::array::from_fn(|_| if plain { 0 } else { r.n(256) as u8 });
            match p.kind {
                1 if plain => p.bytes[1] = 3,
                2 if plain => p.bytes[..4].fill(0xff),
                4 if plain => p.bytes[0] = 2 << 3,
                _ => {}
            }
            let own = [8, 4, 4, 10, 4, 8, 8][p.kind as usize];
            cut(of(OP_BIND_STATE, p), offset_of!(PBindState, bytes) + own)
        }
        26..=28 => {
            let (n, w) = (r.one(&[1, 2]), r.one(&[64.0f32, 64.0, 20.0]));
            let mut p: PViewports = zero();
            (p.first, p.n) = (r.one(&[0, 0, 1]), n);
            p.v[0] = [0.0, 0.0, w, 32.0, 0.0, 1.0];
            of(OP_VIEWPORTS, p)
        }
        29..=30 => {
            let w = r.one(&[64, 64, 32, 10]);
            words(OP_SCISSOR, &[0, 0, w, 32])
        }
        31..=40 => words(
            r.one(&[
                OP_BIND_UBO,
                OP_BIND_SSBO,
                OP_BIND_VBUF1,
                OP_BIND_TEX,
                OP_BIND_SAMP,
            ]),
            &[0; 8],
        ),
        41..=62 => {
            let mut p: PDraw = zero();
            (p.prim, p.count) = r.one(&[(4, 3), (5, 4), (4, 300), (0x100, 1)]);
            p.instances = 1;
            if r.n(20) == 0 {
                (p.mdi_cnt, p.mdi_i, p.mdi_n, p.mdi_stride) = (0x9000, r.n(2) as i32, 2, 16);
                return of(OP_DRAW, p);
            }
            cut(of(OP_DRAW, p), offset_of!(PDraw, ind))
        }
        63..=68 => {
            let mut p: PDrawIdx = zero();
            (p.prim, p.count, p.instances, p.ibuf) = (4, 3, 1, 0x7000);
            cut(of(OP_DRAW_IDX, p), offset_of!(PDrawIdx, ind))
        }
        69..=74 => words(
            OP_CLEAR_COLOR,
            &[r.n(3) as u32, r.one(&[0xf, 0xf, 0xf, 7, 0]), 0, 0, 0, 0],
        ),
        75..=78 => words(OP_CLEAR_DS, &[0, r.n(2) as u32, 0, r.one(&[0xff, 0, 0x0f])]),
        79..=82 => words(OP_DISCARD, &[r.n(2) as u32, r.n(2) as u32]),
        83..=87 => words(OP_BARRIER, &[1, 0]),
        88..=89 => words(OP_UPDATE_UB, &[0x100, 0, 16, 0, 0, 0, 0, 0]),
        90 => words(OP_DISPATCH, &[0; 8]),
        91..=93 => words(OP_TF_STATE, &[r.n(4) as u32, 0, 0, 0]),
        94 => words(OP_RAST_DISCARD, &[r.n(2) as u32, 0]),
        95 => words(OP_RENDER_COND, &[r.one(&[0, 2, 2, 3]), 0, 0, 0]),
        96 => words(OP_WAIT_EVENT, &[0; 8]),
        97 => words(OP_TILED_CACHE, &[0; 2]),
        _ => words(OP_BIND_VSTREAM, &[0; 34]),
    }
}

/// A draw into two targets that are cleared later, with a pass over another between.
fn dead_store() -> Vec<u64> {
    let set = |color: u64, depth: u64| {
        let mut p: PSetRt = zero();
        (p.n, p.color[0], p.depth) = (1, color, depth);
        of(OP_SET_RT, p)
    };
    let mut d: PDraw = zero();
    (d.prim, d.count, d.instances) = (4, 3, 1);
    [
        words(OP_SCISSOR, &[0, 0, 64, 32]),
        set(1, 3),
        of(OP_DRAW, d),
        set(2, 0),
        of(OP_DRAW, d),
        set(1, 3),
        words(OP_CLEAR_COLOR, &[0, 0xf, 0, 0, 0, 0]),
        words(OP_CLEAR_DS, &[0, 1, 0, 0xff]),
    ]
    .concat()
}

/// A submission's segments (one jumping to and calling others) and its records.
fn submission(r: &mut Rand) -> (Segments, u32, u32) {
    let (mut segs, mut n, mut conds) = (Segments::new(), 0, 0);
    let bare = r.n(3) == 0; // no memory conditions, no end of a capture
    let mut part = |r: &mut Rand, most: u64| {
        let mut w = Vec::new();
        for _ in 0..r.n(most) {
            if r.n(40) == 0 {
                n += 8;
                w.extend(dead_store());
            }
            let rec = record(r);
            let op = rec[0] as u32;
            if bare && matches!(op, OP_RENDER_COND | OP_TF_STATE) {
                continue;
            }
            conds += u32::from(op == OP_RENDER_COND && (rec[1] as u32) < 2);
            n += 1;
            w.extend(rec);
        }
        w
    };
    let mut first = part(r, 30);
    first.extend(words(OP_CALL, &[0x2008, 0]));
    first.extend(part(r, 30));
    first.extend(words(OP_JUMP, &[0x3000, 0]));
    let mut called = part(r, 20);
    called.extend(words(OP_END, &[]));
    let mut last = part(r, 60);
    last.extend(words(OP_END, &[]));
    segs.extend([(0x1000, first), (0x2008, called), (0x3000, last)]);
    (segs, n, conds)
}

/// Per record of a submission, in the order of the walk: the draw or clear the replay may begin a
/// pass at next, which for a draw or clear is itself (`None`: it reads no state record first).
fn next_draws(segs: &Segments) -> Vec<Option<u32>> {
    fn ops(segs: &Segments, at: u64, out: &mut Vec<u32>) {
        let (w, mut i) = (&segs[&at], 0);
        while let Some(&head) = w.get(i) {
            match head as u32 {
                OP_END => return,
                OP_JUMP => return ops(segs, w[i + 1], out),
                OP_CALL => ops(segs, w[i + 1], out),
                op => out.push(op),
            }
            i += (head >> 35) as usize;
        }
    }
    let mut all = Vec::new();
    ops(segs, 0x1000, &mut all);
    let mut next = None;
    let mut at: Vec<_> = (0..all.len() as u32)
        .rev()
        .map(|i| {
            let op = all[i as usize];
            if matches!(op, OP_DRAW | OP_DRAW_IDX | OP_CLEAR_COLOR | OP_CLEAR_DS) {
                next = Some(i);
            } else if matches!(op, OP_BARRIER | OP_UPDATE_UB | OP_DISCARD | OP_DISPATCH) {
                next = None;
            }
            next
        })
        .collect();
    at.reverse();
    at
}

fn graph(rules: u32) -> *mut PnRenderGraph {
    let cfg = PnRgConfig {
        abi_version: pn_rg_abi_version(),
        rule_mask: rules,
        ..Default::default()
    };
    // SAFETY: a valid configuration.
    let rg = unsafe { pn_rg_create(&cfg) };
    assert!(!rg.is_null());
    rg
}

fn submit(rg: *mut PnRenderGraph, queue: u64, sub: u64, segs: &Segments, serials: bool) {
    let hooks = PnRgShadowHooks {
        ctx: std::ptr::from_ref(segs).cast_mut().cast(),
        segment: Some(segment),
        targets: Some(targets),
        bind: Some(bind),
        program: serials.then_some(program as _),
        captures: Some(captures),
    };
    let s = PnRgShadowSwitches {
        chunk_draws: 150,
        chunk_pass_draws: 150,
        max_parts: 32,
        pass_keep: true,
        bar_keep: true,
        pass_clears: true,
        mdi_kinds: 3,
        mdi_max_draws: 1024,
        chunk_first_draws: 0,
        tf_pass: sub % 3 == 0,
    };
    // SAFETY: valid arguments.
    let r = unsafe { pn_rg_shadow_submit(rg, queue, sub, [0x1000u64].as_ptr(), 1, &hooks, &s) };
    assert_eq!(r, 0);
}

/// All the replay asks at record `at`: rule B3, L7 and L8, and rule L6's candidate.
fn answers(rg: *mut PnRenderGraph, sub: u64, at: u32) -> String {
    let mut o = PnRgPassOps::default();
    // SAFETY: valid arguments.
    let (quiet, l6) = unsafe {
        let quiet = pn_rg_plan_quiet(rg, sub, at);
        let ds = PN_RG_DS_DEPTH | PN_RG_DS_STENCIL;
        pn_rg_pass_ops(rg, sub, at, ds, 0, SIZE.0, SIZE.1, 1, 0, false, &mut o);
        (quiet, (*rg).enter().unwrap().shadow.l6_at(sub, at))
    };
    format!("{quiet} {o:?} {l6:?}")
}

/// Whether answer `a` of a state record is that of draw `d`, but for rule L8, which only the last
/// draw of a run has a mark for.
fn within(a: &str, d: &str) -> bool {
    let cut = |x: &str| x[..x.find("l8_col_dc").unwrap()].to_owned();
    cut(a) == cut(d) && a.contains("l8_col_dc: 0, l8_ds_dc: 0")
}

#[test]
fn gathering_less_answers_the_same() {
    let marks = PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;
    let default = PN_RG_RULES_DEFAULT;
    for rules in [
        default,
        default & !PN_RG_RULE_B3_TARGETS,
        default & !(PN_RG_RULE_B3_EARLY | PN_RG_RULE_RT_SERIAL_KEEP),
        default | PN_RG_RULE_L6_OVERWRITE,
    ] {
        let mut r = Rand(0x9E37_79B9_7F4A_7C15);
        let (all, less) = (graph(rules), graph(rules | marks));
        let mut asked = (0, 0);
        let mut between = 0;
        let mut seen: HashMap<String, u32> = HashMap::new();
        for sub in 1..=600u64 {
            let queue = r.n(2);
            let (segs, n, conds) = submission(&mut r);
            // a program's facts change now and then
            STAMP.set(1 + sub / 7);
            ASKED.set(0);
            submit(all, queue, sub, &segs, false);
            asked.0 += ASKED.replace(0);
            submit(less, queue, sub, &segs, true);
            asked.1 += ASKED.get();
            let next = next_draws(&segs);
            assert_eq!(next.len(), n as usize);
            for at in 0..=n {
                let of_all = |at| {
                    let mut a = answers(all, sub, at);
                    if rules & PN_RG_RULE_L6_OVERWRITE == 0 {
                        a.truncate(a.rfind("} ").unwrap() + 2);
                        a.push_str("None");
                    }
                    a
                };
                let (a, b) = (of_all(at), answers(less, sub, at));
                // a state record between the draws of a run answers as they do
                let next = next.get(at as usize).copied().flatten();
                let in_run = || next.is_some_and(|d| d != at && within(&b, &of_all(d)));
                assert!(
                    a == b || in_run(),
                    "submission {sub}, record {at} of {n}: {b} for {a}"
                );
                between += u32::from(a != b);
                *seen.entry(a).or_default() += 1;
            }
            let outcomes: Vec<u32> = (0..conds).map(|_| r.n(4) as u32).collect();
            for rg in [all, less] {
                // SAFETY: a live graph.
                unsafe {
                    for &o in &outcomes {
                        pn_rg_shadow_cond(rg, sub, o);
                    }
                    pn_rg_shadow_done(rg, sub);
                }
            }
        }
        assert!(asked.1 < asked.0 * 4 / 5, "binds asked for: {asked:?}");
        // the submissions reach every rule's answers
        let some = |what: &str| seen.keys().any(|a| a.contains(what));
        assert!(some("true ") && some("false "), "rule B3");
        assert!(some("ds_none: 2") && some("ds_none: 6"), "rule L7");
        assert!(some("l8_col_dc: 1") && some("l8_ds_dc: 6"), "rule L8");
        assert_eq!(some("Some(L6Mark"), rules & PN_RG_RULE_L6_OVERWRITE != 0);
        // and hold runs of draws, which L6's candidates do not have
        assert_eq!(between != 0, rules & PN_RG_RULE_L6_OVERWRITE == 0);
        // SAFETY: from `pn_rg_create`.
        unsafe {
            pn_rg_destroy(all);
            pn_rg_destroy(less);
        }
    }
}

/// What lies between two draws alike and is no state of theirs keeps them apart: rule L8 looks back
/// past the second one only as far as the wait.
#[test]
fn a_wait_between_draws_ends_their_run() {
    let set = |color: u64| {
        let mut p: PSetRt = zero();
        (p.n, p.color[0]) = (1, color);
        of(OP_SET_RT, p)
    };
    let mut d: PDraw = zero();
    (d.prim, d.count, d.instances) = (4, 3, 1);
    let draw = || cut(of(OP_DRAW, d), offset_of!(PDraw, ind));
    let mut b: PBindProgram = zero();
    (b.prog, b.stages) = (0x1_13f0, 0x1f);
    for between in [
        vec![],
        words(OP_BIND_TEX, &[0; 8]),
        words(OP_WAIT_EVENT, &[0; 8]),
    ] {
        let n = 10 + u32::from(!between.is_empty());
        let w = [
            words(OP_SCISSOR, &[0, 0, 64, 32]),
            of(OP_BIND_PROGRAM, b),
            set(1),
            draw(),
            between,
            draw(),
            set(2),
            draw(),
            set(1),
            words(OP_CLEAR_COLOR, &[0, 0xf, 0, 0, 0, 0]),
            words(OP_BARRIER, &[1, 0]),
            words(OP_END, &[]),
        ]
        .concat();
        let segs = Segments::from([(0x1000, w)]);
        let marks = PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;
        let (all, less) = (
            graph(PN_RG_RULES_DEFAULT),
            graph(PN_RG_RULES_DEFAULT | marks),
        );
        for rg in [all, less] {
            submit(rg, 1, 1, &segs, true);
        }
        let mut dead = 0;
        for (at, draw) in next_draws(&segs).iter().enumerate() {
            if *draw == Some(at as u32) {
                let a = answers(less, 1, at as u32);
                dead += u32::from(a.contains("l8_col_dc: 1"));
                let b = answers(all, 1, at as u32);
                let cut = |x: &str| x[..x.rfind("} ").unwrap()].to_owned();
                assert_eq!(cut(&a), cut(&b), "record {at} of {n}");
            }
        }
        assert_eq!(dead, 1);
        // SAFETY: from `pn_rg_create`.
        unsafe {
            pn_rg_destroy(all);
            pn_rg_destroy(less);
        }
    }
}

/// Of each rule set, a line per 100 submissions: a digest of every answer at a record that is not
/// state (the replay begins no pass with draws at a state record, and those between the draws of a
/// run answer as the draws do).
///
/// `marks_sums.txt` was made with this test and the crate as it was at 587aac8236, before the runs
/// of draws; with every record asked about that one still answered as the crate at 5ac51f0818,
/// before `lower::Gather` and `program_memo`. It is not to be made again with today's crate because
/// the two differ.
#[test]
fn random_submissions_are_answered_as_before_the_crate_gathered_less() {
    let mut sums = String::new();
    for rules in [
        PN_RG_RULES_DEFAULT,
        PN_RG_RULES_DEFAULT & !PN_RG_RULE_B3_TARGETS,
        PN_RG_RULES_DEFAULT | PN_RG_RULE_L6_OVERWRITE,
        PN_RG_RULES_DEFAULT | PN_RG_RULE_L2_CLEAR | PN_RG_RULE_CLEAR_KEEP,
    ] {
        let mut r = Rand(0x2545_F491_4F6C_DD1D);
        let marks = PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;
        let (compared, applied) = (graph(rules), graph(rules | marks));
        let mut sum = 0xcbf2_9ce4_8422_2325u64;
        let mut add = |text: String| {
            for b in text.bytes() {
                sum = (sum ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
            sum
        };
        for sub in 1..=500u64 {
            let queue = r.n(2);
            let (segs, n, conds) = submission(&mut r);
            STAMP.set(1 + sub / 7);
            submit(compared, queue, sub, &segs, true);
            submit(applied, queue, sub, &segs, true);
            let next = next_draws(&segs);
            for at in 0..=n {
                if next
                    .get(at as usize)
                    .is_some_and(|d| d.is_some_and(|d| d != at))
                {
                    continue;
                }
                let l6 = rules & PN_RG_RULE_L6_OVERWRITE != 0;
                for rg in [compared, applied] {
                    let mut a = answers(rg, sub, at);
                    if !l6 {
                        a.truncate(a.rfind("} ").unwrap()); // (no candidates without the rule)
                    }
                    let mut pass = PnRgPlanPass::default();
                    // SAFETY: valid arguments.
                    let found = unsafe { pn_rg_plan_pass_at(rg, sub, at, &mut pass) };
                    add(format!("{a} {found} {pass:?}"));
                }
                if r.n(12) == 0 {
                    let cause = r.n(24) as u32;
                    // SAFETY: a live graph.
                    unsafe { pn_rg_shadow_end(compared, sub, at, cause) };
                }
            }
            for _ in 0..conds {
                let outcome = r.n(4) as u32;
                for rg in [compared, applied] {
                    // SAFETY: as above.
                    unsafe { pn_rg_shadow_cond(rg, sub, outcome) };
                }
            }
            let mut stats = PnRgShadowStats::default();
            // SAFETY: as above.
            unsafe {
                pn_rg_shadow_done(compared, sub);
                pn_rg_shadow_done(applied, sub);
                pn_rg_shadow_stats(compared, &mut stats);
            }
            // The historical generator emits raw cause 15. Its reference predates
            // feedback splits and counted that reserved code as a missed end.
            let feedback = crate::abi::PN_RG_END_COLOR_FEEDBACK as usize;
            assert_eq!(stats.missed[feedback], 0);
            stats.missed[feedback] = std::mem::take(&mut stats.runtime[feedback]);
            let sum = add(format!("{stats:?}"));
            if sub % 100 == 0 {
                sums += &format!("{rules:x} {sub} {sum:016x}\n");
            }
        }
        // SAFETY: from `pn_rg_create`.
        unsafe {
            pn_rg_destroy(compared);
            pn_rg_destroy(applied);
        }
    }
    let before = include_str!("marks_sums.txt").replace('\r', "");
    assert_eq!(sums, before, "left: today's crate");
}

/// A graph made while the game runs takes nothing for quiet that its replay may have bound before.
#[test]
fn a_graph_made_late_waits_for_the_programs() {
    let quiet = 0x1_13f0; // (reads and writes nothing)
    let bound = |stages| {
        let mut p: PBindProgram = zero();
        (p.prog, p.stages) = (quiet, stages);
        of(OP_BIND_PROGRAM, p)
    };
    let targets = || {
        let mut p: PSetRt = zero();
        (p.n, p.color[0]) = (1, 1);
        of(OP_SET_RT, p)
    };
    let draw = |prim| {
        let mut p: PDraw = zero();
        (p.prim, p.count, p.instances) = (prim, 3, 1);
        of(OP_DRAW, p)
    };
    let marks = PN_RG_RULES_DEFAULT | PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY;
    let (first, late) = (graph(marks), graph(marks | PN_RG_RULE_QUEUES_UNSEEN));
    let ask = |sub: u64, records: Vec<Vec<u64>>, at| {
        let list = [records.concat(), words(OP_END, &[])].concat();
        let segs = Segments::from([(0x1000, list)]);
        [first, late].map(|rg| {
            submit(rg, 1, sub, &segs, true);
            // SAFETY: a live graph.
            unsafe { pn_rg_plan_quiet(rg, sub, at) }
        })
    };
    STAMP.set(1);
    assert_eq!(ask(1, vec![targets(), draw(4)], 1), [true, false]);
    // the vertex and the pixel stage alone, then the others
    assert_eq!(
        ask(2, vec![targets(), bound(0x3), draw(4)], 2),
        [true, false]
    );
    assert_eq!(
        ask(3, vec![targets(), bound(0x1c), draw(4)], 2),
        [true, true]
    );
    assert_eq!(ask(4, vec![targets(), draw(4)], 1), [true, true]);
    // a mesh draw runs stages of its own
    assert_eq!(ask(5, vec![targets(), draw(0x100)], 1), [true, false]);
    assert_eq!(
        ask(6, vec![targets(), bound(0xc0), draw(0x100)], 2),
        [true, true]
    );
    // SAFETY: from `pn_rg_create`.
    unsafe {
        pn_rg_destroy(first);
        pn_rg_destroy(late);
    }
}

/// Whether a program captures is asked at the draw: it may change while the program stays bound.
#[test]
fn a_capture_is_asked_for_at_the_draw() {
    let bound = {
        let mut p: PBindProgram = zero();
        (p.prog, p.stages) = (0x13f0, 0x1f); // (one that may capture)
        of(OP_BIND_PROGRAM, p)
    };
    let targets = {
        let mut p: PSetRt = zero();
        (p.n, p.color[0]) = (1, 1);
        of(OP_SET_RT, p)
    };
    let draw = || {
        let mut p: PDraw = zero();
        (p.prim, p.count, p.instances) = (4, 3, 1);
        of(OP_DRAW, p)
    };
    let feedback = |what| words(OP_TF_STATE, &[what, 0, 0, 0]);
    let end = || words(OP_END, &[]);
    let first = [
        targets,
        bound,
        feedback(0),
        draw(),
        feedback(1),
        draw(),
        end(),
    ]
    .concat();
    let later = [feedback(0), draw(), feedback(1), draw(), end()].concat();
    let rg = graph(PN_RG_RULES_DEFAULT);
    STAMP.set(1);
    let passes = |sub, list: &[u64], captures| {
        CAPTURES.set(captures);
        submit(rg, 1, sub, &Segments::from([(0x1000, list.to_vec())]), true);
        // SAFETY: a live graph.
        unsafe { pn_rg_plan_pass_count(rg, sub) }
    };
    assert_eq!(passes(1, &first, false), 1);
    assert_eq!(passes(2, &later, true), 2);
    assert_eq!(passes(4, &later, false), 1);
    // SAFETY: from `pn_rg_create`.
    unsafe { pn_rg_destroy(rg) };
}
