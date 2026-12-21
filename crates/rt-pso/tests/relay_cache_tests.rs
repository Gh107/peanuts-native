// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The twin table and the relay cache: the twin rule, the words kept and their limits, and the relay modules a
// pipeline's vertex and pixel pair gets, made once through the callback, reused, refused once and destroyed with
// their modules. The cache is process-wide, so the tests run one at a time and use handles of their own.

use std::ffi::{CString, c_char};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use rt_pso::{
    PN_PSO_PFB_EARLY, PnPsoModuleInfo, PnPsoStageInfo, PoolFbArgs, pn_pso_relay_forget,
    pn_pso_relay_init, pn_pso_relay_line, pn_pso_relay_note, pn_pso_stages_pick, pn_pso_twin_add,
    pn_pso_twin_pick, pn_pso_twin_take, relay_kept, relay_pixel, relay_plan, relay_vertex,
};

const REFUSAL: &str = "a vertex-pipeline stage on a device without vertexPipelineStoresAndAtomics";

static LOCK: Mutex<()> = Mutex::new(());
static MADE: Mutex<Vec<(u64, Vec<u32>)>> = Mutex::new(Vec::new());
static DROPPED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static MAKE_CALLS: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0x7000_0000);
static FAIL_MAKE: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn make(w: *const u32, nw: usize, out: *mut u64) -> i32 {
    MAKE_CALLS.fetch_add(1, Ordering::SeqCst);
    if FAIL_MAKE.load(Ordering::SeqCst) {
        return -3;
    }
    let h = NEXT.fetch_add(1, Ordering::SeqCst);
    // SAFETY: the cache passes `nw` readable words and a writable u64.
    let words = unsafe { std::slice::from_raw_parts(w, nw) }.to_vec();
    MADE.lock().unwrap().push((h, words));
    // SAFETY: as above.
    unsafe { *out = h };
    0
}

unsafe extern "C" fn drop_module(m: u64) {
    DROPPED.lock().unwrap().push(m);
}

/// One test at a time, relay on with the stub callbacks, the records empty.
fn setup() -> MutexGuard<'static, ()> {
    let g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
    MADE.lock().unwrap().clear();
    DROPPED.lock().unwrap().clear();
    MAKE_CALLS.store(0, Ordering::SeqCst);
    FAIL_MAKE.store(false, Ordering::SeqCst);
    g
}

/// The create hook's call: module `m` made from `w`, the pool feedback's refusal `err`.
fn note(m: u64, w: &[u32], err: Option<&str>) {
    let ci = PnPsoModuleInfo {
        s_type: 16,
        p_next: std::ptr::null(),
        flags: 0,
        code_size: w.len() * 4,
        p_code: w.as_ptr(),
    };
    let e = err.map(|s| CString::new(s).unwrap());
    let ep = e.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    // SAFETY: all live for the call.
    assert_eq!(
        unsafe {
            pn_pso_relay_note(
                0,
                std::ptr::from_ref(&ci).cast(),
                std::ptr::from_ref(&m).cast(),
                ep,
            )
        },
        0
    );
}

fn stage(stage: u32, module: u64) -> PnPsoStageInfo {
    PnPsoStageInfo {
        s_type: 18,
        p_next: std::ptr::null(),
        flags: 0,
        stage,
        module,
        p_name: c"main".as_ptr(),
        p_spec: std::ptr::null(),
    }
}

fn pick(st: &mut [PnPsoStageInfo], a2c: i32, alpha_func: i32) -> i32 {
    // SAFETY: `st` is live and writable.
    unsafe { pn_pso_stages_pick(st.as_mut_ptr(), st.len() as u32, a2c, alpha_func) }
}

fn line() -> String {
    let mut b = [0 as c_char; 512];
    // SAFETY: 512 writable bytes.
    let n = unsafe { pn_pso_relay_line(b.as_mut_ptr(), b.len()) };
    String::from_utf8(b[..n].iter().map(|&c| c.to_ne_bytes()[0]).collect()).unwrap()
}

fn refused() -> u64 {
    let l = line();
    let i = l.find(" refused").unwrap();
    l[..i].rsplit(' ').next().unwrap().parse().unwrap()
}

fn pfb(flags: u32) -> PoolFbArgs {
    PoolFbArgs {
        set: 1,
        tex_binding: 0,
        fb_set: 2,
        fb_binding: 0,
        flags,
        alpha_spec: 1,
    }
}

fn reads() -> Vec<u32> {
    vertex(0x10300, 0, false, &[&[0]])
}

fn count_op(w: &[u32], op: u32) -> usize {
    let (mut i, mut n) = (5, 0);
    while i < w.len() {
        n += usize::from(w[i] & 0xffff == op);
        i += (w[i] >> 16) as usize;
    }
    n
}

#[test]
fn twins_follow_the_c_rule() {
    let _g = setup();
    pn_pso_twin_add(0x1_0001, 0x1_0101, 1);
    pn_pso_twin_add(0x1_0002, 0x1_0102, 2);
    pn_pso_twin_add(0, 0x1_0103, 1);
    pn_pso_twin_add(0x1_0004, 0, 1);
    // alpha to coverage takes the twin of either kind
    assert_eq!(pn_pso_twin_pick(0x1_0001, 1, 0), 0x1_0101);
    assert_eq!(pn_pso_twin_pick(0x1_0002, 1, 0), 0x1_0102);
    // the alpha test: kind 2 takes the twin, kind 1 stays early
    assert_eq!(pn_pso_twin_pick(0x1_0002, 0, 6), 0x1_0102);
    assert_eq!(pn_pso_twin_pick(0x1_0001, 0, 6), 0x1_0001);
    assert_eq!(pn_pso_twin_pick(0x1_0002, 0, 0), 0x1_0002);
    // a late module, a module without a twin, null
    assert_eq!(pn_pso_twin_pick(0x1_0101, 1, 1), 0x1_0101);
    assert_eq!(pn_pso_twin_pick(0x1_0004, 1, 1), 0x1_0004);
    assert_eq!(pn_pso_twin_pick(0, 1, 1), 0);
    // destroy: the twin once, then none
    assert_eq!(pn_pso_twin_take(0x1_0001), 0x1_0101);
    assert_eq!(pn_pso_twin_take(0x1_0001), 0);
    assert_eq!(pn_pso_twin_pick(0x1_0001, 1, 0), 0x1_0001);
    assert_eq!(pn_pso_twin_take(0x1_0002), 0x1_0102);
    assert_eq!(pn_pso_twin_take(0), 0);
}

#[test]
fn note_keeps_refused_vertex_and_pixel_modules() {
    let _g = setup();
    let v = reads();
    note(0x2_0001, &v, Some(REFUSAL));
    note(0x2_0002, &SPV_PFB_FRAG, Some(""));
    note(0x2_0003, &SPV_PFB_FRAG, None);
    note(0x2_0004, &v, None); // a vertex module that took the code
    note(0x2_0005, &v, Some("not SPIR-V"));
    note(0x2_0006, &SPV_PFB_FRAG, Some(REFUSAL)); // the text, but a pixel module
    assert_eq!(relay_kept(0x2_0001), Some(true));
    assert_eq!(relay_kept(0x2_0002), Some(false));
    assert_eq!(relay_kept(0x2_0003), Some(false));
    assert_eq!(relay_kept(0x2_0004), None);
    assert_eq!(relay_kept(0x2_0005), None);
    assert_eq!(relay_kept(0x2_0006), Some(false));
    // a failed create, a null module, a null info: passed through, nothing kept
    let ci = PnPsoModuleInfo {
        s_type: 16,
        p_next: std::ptr::null(),
        flags: 0,
        code_size: SPV_PFB_FRAG.len() * 4,
        p_code: SPV_PFB_FRAG.as_ptr(),
    };
    let (m, zero) = (0x2_0007u64, 0u64);
    // SAFETY: all live for the calls.
    unsafe {
        assert_eq!(
            pn_pso_relay_note(
                -3,
                std::ptr::from_ref(&ci).cast(),
                std::ptr::from_ref(&m).cast(),
                std::ptr::null()
            ),
            -3
        );
        assert_eq!(
            pn_pso_relay_note(
                0,
                std::ptr::from_ref(&ci).cast(),
                std::ptr::from_ref(&zero).cast(),
                std::ptr::null()
            ),
            0
        );
        assert_eq!(
            pn_pso_relay_note(
                0,
                std::ptr::null(),
                std::ptr::from_ref(&m).cast(),
                std::ptr::null()
            ),
            0
        );
        assert_eq!(
            pn_pso_relay_note(
                0,
                std::ptr::from_ref(&ci).cast(),
                std::ptr::null(),
                std::ptr::null()
            ),
            0
        );
    }
    assert_eq!(relay_kept(0x2_0007), None);
    // relay off: nothing kept
    pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
    note(0x2_0008, &SPV_PFB_FRAG, None);
    assert_eq!(relay_kept(0x2_0008), None);
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), None, 0); // no drop callback: off
    note(0x2_0008, &SPV_PFB_FRAG, None);
    assert_eq!(relay_kept(0x2_0008), None);
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
    for m in 0x2_0001..=0x2_0008 {
        pn_pso_relay_forget(m);
        assert_eq!(relay_kept(m), None);
    }
    assert!(line().contains("vertex modules kept"));
}

#[test]
fn kept_words_are_bounded_oldest_pixel_first() {
    let _g = setup();
    // entries: a vertex module first, then 4096 pixel modules; the oldest pixel module goes
    note(0x3_0000, &reads(), Some(REFUSAL));
    for m in 0x3_0001..=0x3_1000u64 {
        note(m, &SPV_PFB_FRAG, None);
    }
    assert_eq!(relay_kept(0x3_0000), Some(true));
    assert_eq!(relay_kept(0x3_0001), None);
    assert_eq!(relay_kept(0x3_0002), Some(false));
    assert_eq!(relay_kept(0x3_1000), Some(false));
    assert!(line().contains("dropped over the limit"));
    for m in 0x3_0000..=0x3_1000u64 {
        pn_pso_relay_forget(m);
    }
    // size: four modules of 16 MiB fit, a fifth drops the oldest pixel one; one over 64 MiB is not kept
    let quarter = (16 << 20) / 4;
    let pad = |mut w: Vec<u32>, n: usize| {
        w.resize(n, 1 << 16); // OpNop
        w
    };
    let big_v = pad(reads(), quarter);
    let big_p = pad(SPV_PFB_FRAG.to_vec(), quarter);
    note(0x3_2000, &big_v, Some(REFUSAL));
    note(0x3_2001, &big_p, None);
    note(0x3_2002, &big_p, None);
    note(0x3_2003, &big_p, None);
    assert!((0x3_2000..=0x3_2003).all(|m| relay_kept(m).is_some()));
    note(0x3_2004, &big_p, None);
    assert_eq!(relay_kept(0x3_2001), None);
    assert_eq!(relay_kept(0x3_2000), Some(true));
    assert!((0x3_2002..=0x3_2004).all(|m| relay_kept(m) == Some(false)));
    drop(big_v);
    let huge = pad(big_p, 4 * quarter + 1);
    note(0x3_2005, &huge, None);
    assert_eq!(relay_kept(0x3_2005), None);
    assert!((0x3_2002..=0x3_2004).all(|m| relay_kept(m) == Some(false)));
    for m in 0x3_2000..=0x3_2005u64 {
        pn_pso_relay_forget(m);
    }
}

#[test]
fn a_pair_gets_its_relay_once_and_loses_it_with_its_modules() {
    let _g = setup();
    let v = reads();
    let (vs, fs) = (0x4_0001, 0x4_0002);
    note(vs, &v, Some(REFUSAL));
    note(fs, &SPV_PFB_FRAG, Some(""));
    let mut st = [stage(1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 0, 0), 1);
    let made = MADE.lock().unwrap().clone();
    assert_eq!(made.len(), 2);
    let plan = relay_plan(&v, &SPV_PFB_FRAG, 1, 0, 16).unwrap();
    assert_eq!(made[0].1, relay_vertex(&v, 1, 0, &plan).unwrap());
    let px = relay_pixel(&SPV_PFB_FRAG, &pfb(PN_PSO_PFB_EARLY), &plan).unwrap();
    assert_eq!(px.early, 1);
    assert_eq!(made[1].1, px.words);
    assert_eq!((st[0].module, st[1].module), (made[0].0, made[1].0));
    // reused: kind 1 with the alpha test on stays on the same pair
    let mut st2 = [stage(0x10, fs), stage(1, vs)];
    assert_eq!(pick(&mut st2, 0, 6), 1);
    assert_eq!((st2[1].module, st2[0].module), (made[0].0, made[1].0));
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 2);
    assert!(line().contains("pipelines relayed"));
    // the vertex module destroyed: both relay modules with it, its words forgotten
    pn_pso_relay_forget(vs);
    assert_eq!(*DROPPED.lock().unwrap(), vec![made[0].0, made[1].0]);
    pn_pso_relay_forget(fs);
    assert_eq!(DROPPED.lock().unwrap().len(), 2);
    let mut st3 = [stage(1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st3, 0, 0), 0);
    assert_eq!((st3[0].module, st3[1].module), (vs, fs));
}

#[test]
fn the_late_twin_gets_a_relay_without_early_tests() {
    let _g = setup();
    let v = reads();
    let (vs, fs, late) = (0x5_0001, 0x5_0002, 0x5_0102);
    note(vs, &v, Some(REFUSAL));
    note(fs, &SPV_PFB_FRAG, None);
    pn_pso_twin_add(fs, late, 1);
    // no kept vertex words: the twin pick alone
    let mut st = [stage(1, 0x5_0009), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 1, 0), 0);
    assert_eq!((st[0].module, st[1].module), (0x5_0009, late));
    // alpha to coverage: the twin was picked, the relay is made from the early module's words without the mode
    let mut st = [stage(1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 1, 0), 1);
    let plan = relay_plan(&v, &SPV_PFB_FRAG, 1, 0, 16).unwrap();
    let px = relay_pixel(&SPV_PFB_FRAG, &pfb(0), &plan).unwrap();
    assert_eq!(MADE.lock().unwrap()[1].1, px.words);
    assert_eq!(count_op(&px.words, 16), count_op(&SPV_PFB_FRAG, 16));
    // the early pipeline gets a pair of its own, with the mode
    let mut st = [stage(1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 0, 0), 1);
    let made = MADE.lock().unwrap().clone();
    assert_eq!(made.len(), 4);
    assert_eq!(count_op(&made[3].1, 16), count_op(&SPV_PFB_FRAG, 16) + 1);
    // the pixel module destroyed: all four
    assert_eq!(pn_pso_twin_take(fs), late);
    pn_pso_relay_forget(fs);
    let mut d = DROPPED.lock().unwrap().clone();
    d.sort();
    assert_eq!(d, made.iter().map(|m| m.0).collect::<Vec<_>>());
    pn_pso_relay_forget(vs);
}

#[test]
fn other_pipelines_and_bad_arguments_get_no_relay() {
    let _g = setup();
    let v = reads();
    let (vs, fs) = (0x6_0001, 0x6_0002);
    note(vs, &v, Some(REFUSAL));
    note(fs, &SPV_PFB_FRAG, None);
    // a geometry stage, a tessellation pair, no pixel stage, two vertex stages
    for mut st in [
        vec![stage(1, vs), stage(8, 0x6_0003), stage(0x10, fs)],
        vec![
            stage(1, vs),
            stage(2, 0x6_0004),
            stage(4, 0x6_0005),
            stage(0x10, fs),
        ],
        vec![stage(1, vs)],
        vec![stage(1, vs), stage(1, vs), stage(0x10, fs)],
    ] {
        assert_eq!(pick(&mut st, 0, 0), 0);
    }
    // the pixel module kept, the vertex one not; the pixel words where vertex words are wanted
    assert_eq!(pick(&mut [stage(1, 0x6_0009), stage(0x10, fs)], 0, 0), 0);
    assert_eq!(pick(&mut [stage(1, fs), stage(0x10, fs)], 0, 0), 0);
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 0);
    // relay off: no relay, the twin still picked
    pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
    pn_pso_twin_add(fs, 0x6_0102, 1);
    let mut st = [stage(1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 1, 0), 0);
    assert_eq!(st[1].module, 0x6_0102);
    assert_eq!(pn_pso_twin_take(fs), 0x6_0102);
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
    // SAFETY: null is refused before any access.
    assert_eq!(
        unsafe { pn_pso_stages_pick(std::ptr::null_mut(), 2, 0, 0) },
        -1
    );
    assert_eq!(pick(&mut [], 0, 0), 0);
    // the line cut to fit, NUL-terminated
    let mut b = [1 as c_char; 6];
    // SAFETY: 6 writable bytes; null with no room.
    unsafe {
        assert_eq!(pn_pso_relay_line(b.as_mut_ptr(), 6), 5);
        assert_eq!(pn_pso_relay_line(std::ptr::null_mut(), 6), 0);
    }
    assert_eq!(b[5], 0);
    pn_pso_relay_forget(vs);
    pn_pso_relay_forget(fs);
}

#[test]
fn a_refused_pair_is_remembered_and_counted_once() {
    let _g = setup();
    // a vertex module without a pool read: no plan
    let (vs, fs) = (0x7_0001, 0x7_0002);
    note(vs, &vertex(0x10300, 0, false, &[&[]]), Some(REFUSAL));
    note(fs, &SPV_PFB_FRAG, None);
    let before = refused();
    assert_eq!(pick(&mut [stage(1, vs), stage(0x10, fs)], 0, 0), 0);
    assert_eq!(pick(&mut [stage(1, vs), stage(0x10, fs)], 0, 0), 0);
    assert_eq!(refused(), before + 1);
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 0);
    // a module the callback does not make: tried once
    let vs2 = 0x7_0003;
    note(vs2, &reads(), Some(REFUSAL));
    FAIL_MAKE.store(true, Ordering::SeqCst);
    let mut st = [stage(1, vs2), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 0, 0), 0);
    assert_eq!((st[0].module, st[1].module), (vs2, fs));
    assert_eq!(pick(&mut st, 0, 0), 0);
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(refused(), before + 2);
    assert!(line().contains("(first reason: "));
    // forgotten with the module: tried again once it is made anew
    pn_pso_relay_forget(vs2);
    FAIL_MAKE.store(false, Ordering::SeqCst);
    note(vs2, &reads(), Some(REFUSAL));
    assert_eq!(pick(&mut st, 0, 0), 1);
    pn_pso_relay_forget(vs2);
    assert_eq!(DROPPED.lock().unwrap().len(), 2);
    pn_pso_relay_forget(vs);
    pn_pso_relay_forget(fs);
}

// The builders of pool_relay_tests.rs.

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// A module of execution model `model` (SPIR-V `ver`) that reads the pool (%10, set 1 binding 0) at index constants:
/// `blocks` lists, per block, the constants read (k is %30+k of value k+7). `signed`: the index type is a signed int
/// and the module has no u32, no uvec4 and no Output u32 pointer; otherwise it has all three (%5, %25, %26) and a u32
/// constant 2 (%15). Outputs: vec4 %14 at Location 0, vec4[2] %18 at Location 1, a BuiltIn Block %21.
fn vertex(ver: u32, model: u32, signed: bool, blocks: &[&[u32]]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, ver, 0, 0, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(15, &[model, 4, 0x6e69_616d, 0, 14, 18, 21]));
    w.extend(ins(71, &[10, 34, 1]));
    w.extend(ins(71, &[10, 33, 0]));
    w.extend(ins(71, &[14, 30, 0]));
    w.extend(ins(71, &[18, 30, 1]));
    w.extend(ins(71, &[19, 2]));
    w.extend(ins(72, &[19, 0, 11, 0]));
    w.extend(ins(19, &[2]));
    w.extend(ins(33, &[3, 2]));
    w.extend(ins(21, &[5, 32, signed as u32]));
    w.extend(ins(22, &[6, 32]));
    w.extend(ins(25, &[7, 6, 1, 0, 0, 0, 1, 0]));
    w.extend(ins(29, &[8, 7]));
    w.extend(ins(32, &[9, 0, 8]));
    w.extend(ins(32, &[11, 0, 7]));
    w.extend(ins(23, &[12, 6, 4]));
    w.extend(ins(32, &[13, 3, 12]));
    w.extend(ins(43, &[5, 15, 2]));
    w.extend(ins(28, &[16, 12, 15]));
    w.extend(ins(32, &[17, 3, 16]));
    w.extend(ins(30, &[19, 12]));
    w.extend(ins(32, &[20, 3, 19]));
    w.extend(ins(32, &[22, 7, 12]));
    if !signed {
        w.extend(ins(23, &[25, 5, 4]));
        w.extend(ins(32, &[26, 3, 5]));
    }
    for k in 0..20 {
        w.extend(ins(43, &[5, 30 + k, k + 7]));
    }
    w.extend(ins(59, &[9, 10, 0]));
    w.extend(ins(59, &[13, 14, 3]));
    w.extend(ins(59, &[17, 18, 3]));
    w.extend(ins(59, &[20, 21, 3]));
    w.extend(ins(54, &[2, 4, 0, 3]));
    let mut r = 100;
    for (b, ks) in blocks.iter().enumerate() {
        let b = b as u32;
        w.extend(ins(248, &[23 + b]));
        if b == 0 {
            w.extend(ins(59, &[22, 50, 7]));
        }
        for &k in ks.iter() {
            w.extend(ins(65, &[11, r, 10, 30 + k]));
            w.extend(ins(61, &[7, r + 1, r]));
            r += 2;
        }
        if (b as usize) + 1 < blocks.len() {
            w.extend(ins(249, &[24 + b]));
        } else {
            w.extend(ins(253, &[]));
        }
    }
    w.extend(ins(56, &[]));
    w[3] = r;
    w
}

// SPV_PFB_FRAG of pool_fb_tests.rs (engine/host/tests/t_android_spvpatch.c, glslangValidator -V --target-env
// vulkan1.1): a pixel shader that reads the pool three times at an index from a storage buffer, its input `idx` a flat
// uint at Location 0.
const SPV_PFB_FRAG: [u32; 650] = [
    0x07230203, 0x00010300, 0x0008000b, 0x0000006b, 0x00000000, 0x00020011, 0x00000001, 0x00020011,
    0x000014b5, 0x00020011, 0x000014bb, 0x0008000a, 0x5f565053, 0x5f545845, 0x63736564, 0x74706972,
    0x695f726f, 0x7865646e, 0x00676e69, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0007000f, 0x00000004, 0x00000004, 0x6e69616d,
    0x00000000, 0x00000010, 0x0000005e, 0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002,
    0x000001c2, 0x00080004, 0x455f4c47, 0x6e5f5458, 0x6e756e6f, 0x726f6669, 0x75715f6d, 0x66696c61,
    0x00726569, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000008, 0x00006468,
    0x00030005, 0x0000000a, 0x00000052, 0x00040006, 0x0000000a, 0x00000000, 0x00000068, 0x00030005,
    0x0000000c, 0x00636572, 0x00030005, 0x00000010, 0x00786469, 0x00030005, 0x00000016, 0x00000074,
    0x00030005, 0x0000001e, 0x00000061, 0x00040005, 0x00000023, 0x6c6f6f70, 0x00000000, 0x00040005,
    0x0000002d, 0x706d6173, 0x00000000, 0x00030005, 0x00000044, 0x00000069, 0x00030005, 0x0000005e,
    0x00000063, 0x00040047, 0x00000009, 0x00000006, 0x00000004, 0x00030047, 0x0000000a, 0x00000002,
    0x00040048, 0x0000000a, 0x00000000, 0x00000018, 0x00050048, 0x0000000a, 0x00000000, 0x00000023,
    0x00000000, 0x00030047, 0x0000000c, 0x00000018, 0x00040047, 0x0000000c, 0x00000021, 0x00000000,
    0x00040047, 0x0000000c, 0x00000022, 0x00000000, 0x00030047, 0x00000010, 0x0000000e, 0x00040047,
    0x00000010, 0x0000001e, 0x00000000, 0x00040047, 0x00000023, 0x00000021, 0x00000000, 0x00040047,
    0x00000023, 0x00000022, 0x00000001, 0x00030047, 0x00000025, 0x000014b4, 0x00030047, 0x00000027,
    0x000014b4, 0x00030047, 0x00000028, 0x000014b4, 0x00040047, 0x0000002d, 0x00000021, 0x00000001,
    0x00040047, 0x0000002d, 0x00000022, 0x00000001, 0x00030047, 0x00000038, 0x000014b4, 0x00030047,
    0x00000039, 0x000014b4, 0x00030047, 0x0000003a, 0x000014b4, 0x00030047, 0x00000052, 0x000014b4,
    0x00030047, 0x00000053, 0x000014b4, 0x00030047, 0x00000054, 0x000014b4, 0x00040047, 0x0000005e,
    0x0000001e, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00040015,
    0x00000006, 0x00000020, 0x00000000, 0x00040020, 0x00000007, 0x00000007, 0x00000006, 0x0003001d,
    0x00000009, 0x00000006, 0x0003001e, 0x0000000a, 0x00000009, 0x00040020, 0x0000000b, 0x0000000c,
    0x0000000a, 0x0004003b, 0x0000000b, 0x0000000c, 0x0000000c, 0x00040015, 0x0000000d, 0x00000020,
    0x00000001, 0x0004002b, 0x0000000d, 0x0000000e, 0x00000000, 0x00040020, 0x0000000f, 0x00000001,
    0x00000006, 0x0004003b, 0x0000000f, 0x00000010, 0x00000001, 0x00040020, 0x00000012, 0x0000000c,
    0x00000006, 0x00040020, 0x00000015, 0x00000007, 0x0000000d, 0x0004002b, 0x00000006, 0x00000018,
    0x000fffff, 0x00030016, 0x0000001b, 0x00000020, 0x00040017, 0x0000001c, 0x0000001b, 0x00000004,
    0x00040020, 0x0000001d, 0x00000007, 0x0000001c, 0x00090019, 0x0000001f, 0x0000001b, 0x00000001,
    0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x00000000, 0x0004002b, 0x00000006, 0x00000020,
    0x00100000, 0x0004001c, 0x00000021, 0x0000001f, 0x00000020, 0x00040020, 0x00000022, 0x00000000,
    0x00000021, 0x0004003b, 0x00000022, 0x00000023, 0x00000000, 0x00040020, 0x00000026, 0x00000000,
    0x0000001f, 0x0002001a, 0x00000029, 0x0004002b, 0x00000006, 0x0000002a, 0x00001000, 0x0004001c,
    0x0000002b, 0x00000029, 0x0000002a, 0x00040020, 0x0000002c, 0x00000000, 0x0000002b, 0x0004003b,
    0x0000002c, 0x0000002d, 0x00000000, 0x00040020, 0x0000002e, 0x00000000, 0x00000029, 0x0003001b,
    0x00000031, 0x0000001f, 0x00040017, 0x00000033, 0x0000001b, 0x00000002, 0x0004002b, 0x0000001b,
    0x00000034, 0x3f000000, 0x0005002c, 0x00000033, 0x00000035, 0x00000034, 0x00000034, 0x0004002b,
    0x0000000d, 0x0000003b, 0x00000001, 0x0004002b, 0x0000001b, 0x0000003f, 0x3e800000, 0x0005002c,
    0x00000033, 0x00000040, 0x0000003f, 0x0000003f, 0x00020014, 0x0000004d, 0x00040020, 0x0000005d,
    0x00000003, 0x0000001c, 0x0004003b, 0x0000005d, 0x0000005e, 0x00000003, 0x0004002b, 0x00000006,
    0x00000060, 0x00000003, 0x0004002b, 0x0000001b, 0x00000068, 0x40000000, 0x00050036, 0x00000002,
    0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003b, 0x00000007, 0x00000008,
    0x00000007, 0x0004003b, 0x00000015, 0x00000016, 0x00000007, 0x0004003b, 0x0000001d, 0x0000001e,
    0x00000007, 0x0004003b, 0x00000015, 0x00000044, 0x00000007, 0x0004003b, 0x0000001d, 0x00000062,
    0x00000007, 0x0004003d, 0x00000006, 0x00000011, 0x00000010, 0x00060041, 0x00000012, 0x00000013,
    0x0000000c, 0x0000000e, 0x00000011, 0x0004003d, 0x00000006, 0x00000014, 0x00000013, 0x0003003e,
    0x00000008, 0x00000014, 0x0004003d, 0x00000006, 0x00000017, 0x00000008, 0x000500c7, 0x00000006,
    0x00000019, 0x00000017, 0x00000018, 0x0004007c, 0x0000000d, 0x0000001a, 0x00000019, 0x0003003e,
    0x00000016, 0x0000001a, 0x0004003d, 0x0000000d, 0x00000024, 0x00000016, 0x00040053, 0x0000000d,
    0x00000025, 0x00000024, 0x00050041, 0x00000026, 0x00000027, 0x00000023, 0x00000025, 0x0004003d,
    0x0000001f, 0x00000028, 0x00000027, 0x00050041, 0x0000002e, 0x0000002f, 0x0000002d, 0x0000000e,
    0x0004003d, 0x00000029, 0x00000030, 0x0000002f, 0x00050056, 0x00000031, 0x00000032, 0x00000028,
    0x00000030, 0x00050057, 0x0000001c, 0x00000036, 0x00000032, 0x00000035, 0x0003003e, 0x0000001e,
    0x00000036, 0x0004003d, 0x0000000d, 0x00000037, 0x00000016, 0x00040053, 0x0000000d, 0x00000038,
    0x00000037, 0x00050041, 0x00000026, 0x00000039, 0x00000023, 0x00000038, 0x0004003d, 0x0000001f,
    0x0000003a, 0x00000039, 0x00050041, 0x0000002e, 0x0000003c, 0x0000002d, 0x0000003b, 0x0004003d,
    0x00000029, 0x0000003d, 0x0000003c, 0x00050056, 0x00000031, 0x0000003e, 0x0000003a, 0x0000003d,
    0x00050057, 0x0000001c, 0x00000041, 0x0000003e, 0x00000040, 0x0004003d, 0x0000001c, 0x00000042,
    0x0000001e, 0x00050081, 0x0000001c, 0x00000043, 0x00000042, 0x00000041, 0x0003003e, 0x0000001e,
    0x00000043, 0x0003003e, 0x00000044, 0x0000000e, 0x000200f9, 0x00000045, 0x000200f8, 0x00000045,
    0x000400f6, 0x00000047, 0x00000048, 0x00000000, 0x000200f9, 0x00000049, 0x000200f8, 0x00000049,
    0x0004003d, 0x0000000d, 0x0000004a, 0x00000044, 0x0004003d, 0x00000006, 0x0000004b, 0x00000010,
    0x0004007c, 0x0000000d, 0x0000004c, 0x0000004b, 0x000500b1, 0x0000004d, 0x0000004e, 0x0000004a,
    0x0000004c, 0x000400fa, 0x0000004e, 0x00000046, 0x00000047, 0x000200f8, 0x00000046, 0x0004003d,
    0x0000000d, 0x0000004f, 0x00000016, 0x0004003d, 0x0000000d, 0x00000050, 0x00000044, 0x00050080,
    0x0000000d, 0x00000051, 0x0000004f, 0x00000050, 0x00040053, 0x0000000d, 0x00000052, 0x00000051,
    0x00050041, 0x00000026, 0x00000053, 0x00000023, 0x00000052, 0x0004003d, 0x0000001f, 0x00000054,
    0x00000053, 0x00050041, 0x0000002e, 0x00000055, 0x0000002d, 0x0000000e, 0x0004003d, 0x00000029,
    0x00000056, 0x00000055, 0x00050056, 0x00000031, 0x00000057, 0x00000054, 0x00000056, 0x00050057,
    0x0000001c, 0x00000058, 0x00000057, 0x00000035, 0x0004003d, 0x0000001c, 0x00000059, 0x0000001e,
    0x00050081, 0x0000001c, 0x0000005a, 0x00000059, 0x00000058, 0x0003003e, 0x0000001e, 0x0000005a,
    0x000200f9, 0x00000048, 0x000200f8, 0x00000048, 0x0004003d, 0x0000000d, 0x0000005b, 0x00000044,
    0x00050080, 0x0000000d, 0x0000005c, 0x0000005b, 0x0000003b, 0x0003003e, 0x00000044, 0x0000005c,
    0x000200f9, 0x00000045, 0x000200f8, 0x00000047, 0x0004003d, 0x00000006, 0x0000005f, 0x00000010,
    0x000500ac, 0x0000004d, 0x00000061, 0x0000005f, 0x00000060, 0x000300f7, 0x00000064, 0x00000000,
    0x000400fa, 0x00000061, 0x00000063, 0x00000066, 0x000200f8, 0x00000063, 0x0004003d, 0x0000001c,
    0x00000065, 0x0000001e, 0x0003003e, 0x00000062, 0x00000065, 0x000200f9, 0x00000064, 0x000200f8,
    0x00000066, 0x0004003d, 0x0000001c, 0x00000067, 0x0000001e, 0x0005008e, 0x0000001c, 0x00000069,
    0x00000067, 0x00000068, 0x0003003e, 0x00000062, 0x00000069, 0x000200f9, 0x00000064, 0x000200f8,
    0x00000064, 0x0004003d, 0x0000001c, 0x0000006a, 0x00000062, 0x0003003e, 0x0000005e, 0x0000006a,
    0x000100fd, 0x00010038,
];

#[test]
fn the_relay_stays_off_where_vertex_stages_report_themselves() {
    let _g = setup();
    let refusal = REFUSAL;
    // a device with vertex-pipeline stores: the pool feedback runs in the vertex stage itself
    pn_pso_relay_init(
        1,
        PN_PSO_PFB_EARLY | rt_pso::PN_PSO_PFB_VTX_STORES,
        64,
        64,
        Some(make),
        Some(drop_module),
        0,
    );
    note(0x9_0001, &reads(), Some(refusal));
    assert_eq!(relay_kept(0x9_0001), None);
    // the pool feedback off, or the switch off: nothing either
    pn_pso_relay_init(1, 0, 64, 64, Some(make), Some(drop_module), 0);
    note(0x9_0002, &reads(), Some(refusal));
    assert_eq!(relay_kept(0x9_0002), None);
    pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
    note(0x9_0003, &reads(), Some(refusal));
    assert_eq!(relay_kept(0x9_0003), None);
    // on: kept
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
    note(0x9_0004, &reads(), Some(refusal));
    assert_eq!(relay_kept(0x9_0004), Some(true));
    pn_pso_relay_forget(0x9_0004); // (the tests share the cache)
}

/// A pixel module whose alpha test reads its function from SpecId 1 (`dm_alpha_func`, default 0) and SpecId 7
/// (another, default 3).
fn alpha_module() -> Vec<u32> {
    let i = |op: u32, a: &[u32]| {
        let mut v = vec![(a.len() as u32 + 1) << 16 | op];
        v.extend_from_slice(a);
        v
    };
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    m.extend(i(17, &[1]));
    m.extend(i(14, &[0, 1]));
    m.extend(i(15, &[4, 30, 0x6e69_616d, 0])); // EntryPoint Fragment %30 "main"
    m.extend(i(16, &[30, 7])); // OriginUpperLeft
    m.extend(i(71, &[11, 1, 1])); // Decorate %11 SpecId 1
    m.extend(i(71, &[12, 1, 7])); // Decorate %12 SpecId 7
    m.extend(i(19, &[2]));
    m.extend(i(33, &[3, 2]));
    m.extend(i(21, &[4, 32, 0]));
    m.extend(i(20, &[5]));
    m.extend(i(50, &[4, 11, 0])); // SpecConstant %11 = 0
    m.extend(i(50, &[4, 12, 3])); // SpecConstant %12 = 3
    m.extend(i(43, &[4, 13, 1]));
    m.extend(i(54, &[2, 30, 0, 3]));
    m.extend(i(248, &[31]));
    m.extend(i(170, &[5, 32, 11, 13])); // IEqual %11 1
    m.extend(i(170, &[5, 33, 12, 13])); // IEqual %12 1
    m.extend(i(253, &[]));
    m.extend(i(56, &[]));
    m
}

#[test]
fn an_alpha_tested_pipeline_takes_its_module_with_the_function_folded_in() {
    let _g = setup();
    let fs = 0xa_0001;
    let w = alpha_module();
    // off: the words are not kept, the pipeline keeps its module and specialization
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 0);
    note(fs, &w, None);
    let mut st = [stage(0x10, fs)];
    st[0].p_spec = std::ptr::dangling();
    assert_eq!(pick(&mut st, 0, 1), 0);
    assert_eq!((st[0].module, st[0].p_spec.is_null()), (fs, false));
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 0);

    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 1);
    note(fs, &w, None);
    // no alpha test: as before
    let mut st = [stage(0x10, fs)];
    pick(&mut st, 0, 0);
    assert_eq!(st[0].module, fs);
    // NEVER (1): a module made with SpecId 1 = 1 and SpecId 7 at its default, no SpecId left, no specialization
    st[0].p_spec = std::ptr::dangling();
    pick(&mut st, 0, 1);
    assert!(st[0].p_spec.is_null());
    let made = MADE.lock().unwrap().clone();
    assert_eq!(made.len(), 1);
    let (h1, words) = &made[0];
    assert_eq!(st[0].module, *h1);
    assert_eq!(rt_pso::spec_set(&w, 1, 1).as_ref(), Some(words));
    assert_eq!(count_op(words, 50), 0, "no SpecConstant left");
    assert!(words.windows(4).any(|x| x == [4 << 16 | 43, 4, 11, 1]));
    assert!(words.windows(4).any(|x| x == [4 << 16 | 43, 4, 12, 3]));
    assert!(!words.windows(3).any(|x| x[0] == 4 << 16 | 71 && x[2] == 1));
    // the same function again: the same module; another function: another one
    let mut st = [stage(0x10, fs)];
    pick(&mut st, 0, 1);
    assert_eq!(st[0].module, *h1);
    pick(&mut st[..], 0, 0);
    let mut st = [stage(0x10, fs)];
    pick(&mut st, 0, 5);
    assert_ne!(st[0].module, *h1);
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 2);
    // a module without the SpecId is not kept
    note(0xa_0002, &SPV_PFB_FRAG, None);
    let mut st = [stage(0x10, 0xa_0002)];
    pick(&mut st, 0, 1);
    assert_eq!(st[0].module, 0xa_0002);
    // destroyed with their module
    let h5 = MADE.lock().unwrap()[1].0;
    pn_pso_relay_forget(fs);
    let dropped = DROPPED.lock().unwrap().clone();
    assert!(dropped.contains(h1) && dropped.contains(&h5));
    let mut st = [stage(0x10, fs)];
    pick(&mut st, 0, 1);
    assert_eq!(st[0].module, fs, "forgotten: the words are gone");

    // with the pool feedback on (no pool read here: the folded words as they are), and not with the relay on
    pn_pso_relay_init(0, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 1);
    note(0xa_0003, &w, None);
    let mut st = [stage(0x10, 0xa_0003)];
    pick(&mut st, 0, 1);
    let last = MADE.lock().unwrap().last().cloned().unwrap();
    assert_eq!((st[0].module, Some(last.1)), (last.0, rt_pso::spec_set(&w, 1, 1)));
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 1);
    note(0xa_0004, &w, None);
    let mut st = [stage(0x10, 0xa_0004)];
    st[0].p_spec = std::ptr::dangling();
    pick(&mut st, 0, 1);
    assert_eq!((st[0].module, st[0].p_spec.is_null()), (0xa_0004, false), "relay on: the specialization stays");
}

/// A vertex module whose GL depth constant is the bool SpecId 0 (default false).
fn depth_module() -> Vec<u32> {
    let i = |op: u32, a: &[u32]| {
        let mut v = vec![(a.len() as u32 + 1) << 16 | op];
        v.extend_from_slice(a);
        v
    };
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    m.extend(i(17, &[1]));
    m.extend(i(14, &[0, 1]));
    m.extend(i(15, &[0, 30, 0x6e69_616d, 0])); // EntryPoint Vertex %30 "main"
    m.extend(i(71, &[11, 1, 0])); // Decorate %11 SpecId 0
    m.extend(i(19, &[2]));
    m.extend(i(33, &[3, 2]));
    m.extend(i(20, &[5]));
    m.extend(i(49, &[5, 11])); // SpecConstantFalse %11
    m.extend(i(54, &[2, 30, 0, 3]));
    m.extend(i(248, &[31]));
    m.extend(i(168, &[5, 32, 11])); // LogicalNot %11
    m.extend(i(253, &[]));
    m.extend(i(56, &[]));
    m
}

#[repr(C)]
struct SpecEntry {
    id: u32,
    offset: u32,
    size: usize,
}
#[repr(C)]
struct SpecInfo {
    count: u32,
    entries: *const SpecEntry,
    data_size: usize,
    data: *const u8,
}

#[test]
fn with_spec_fold_every_stage_takes_its_specialization_folded_in() {
    let _g = setup();
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 3);
    let (vs, fs) = (0xb_0001, 0xb_0002);
    let (vw, fw) = (depth_module(), alpha_module());
    note(vs, &vw, None);
    note(fs, &fw, None);
    let on: u32 = 1;
    let entry = SpecEntry {
        id: 0,
        offset: 0,
        size: 4,
    };
    let info = SpecInfo {
        count: 1,
        entries: &entry,
        data_size: 4,
        data: (&on as *const u32).cast(),
    };
    let func: u32 = 6;
    let aentry = SpecEntry {
        id: 1,
        offset: 0,
        size: 4,
    };
    let ainfo = SpecInfo {
        count: 1,
        entries: &aentry,
        data_size: 4,
        data: (&func as *const u32).cast(),
    };
    let mut st = [stage(0x1, vs), stage(0x10, fs)];
    st[0].p_spec = (&info as *const SpecInfo).cast();
    st[1].p_spec = (&ainfo as *const SpecInfo).cast();
    assert_eq!(pick(&mut st, 0, 6), 0);
    assert!(st[0].p_spec.is_null() && st[1].p_spec.is_null());
    let made = MADE.lock().unwrap().clone();
    let words = |h: u64| {
        made.iter()
            .find(|(m, _)| *m == h)
            .map(|(_, w)| w.clone())
            .unwrap()
    };
    // the vertex module: GL depth true as a plain constant, no SpecId left
    assert_eq!(
        Some(words(st[0].module)),
        rt_pso::spec_fold(&vw, &[(0, 1)], false)
    );
    assert!(
        words(st[0].module)
            .windows(3)
            .any(|x| x == [3 << 16 | 41, 5, 11]),
        "ConstantTrue"
    );
    // the pixel module: its function from the pipeline's specialization
    assert_eq!(Some(words(st[1].module)), rt_pso::spec_set(&fw, 1, 6));
    // a stage without specialization, and a value that is not 4 bytes, keep theirs
    let wide = SpecEntry {
        id: 0,
        offset: 0,
        size: 8,
    };
    let winfo = SpecInfo {
        count: 1,
        entries: &wide,
        data_size: 8,
        data: (&[1u32, 0][0] as *const u32).cast(),
    };
    let mut st = [stage(0x1, vs), stage(0x10, fs)];
    st[0].p_spec = (&winfo as *const SpecInfo).cast();
    pick(&mut st, 0, 0);
    assert_eq!((st[0].module, st[1].module), (vs, fs));
    assert!(!st[0].p_spec.is_null());
    pn_pso_relay_forget(vs);
    pn_pso_relay_forget(fs);
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
}

fn clip_vs_with_loc(used_loc: u32) -> Vec<u32> {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 20, 0];
    m.extend(ins(17, &[1])); // Shader
    m.extend(ins(17, &[32])); // ClipDistance
    m.extend(ins(15, &[0, 4, 0x6e69_616d, 0, 10])); // EntryPoint Vertex %4 "main" %10
    m.extend(ins(71, &[10, 11, 3])); // BuiltIn ClipDistance
    m.extend(ins(71, &[11, 30, used_loc])); // Location used_loc
    m.extend(ins(19, &[2]));
    m.extend(ins(33, &[3, 2]));
    m.extend(ins(22, &[5, 32]));
    m.extend(ins(32, &[6, 3, 5]));
    m.extend(ins(59, &[6, 10, 3]));
    m.extend(ins(54, &[2, 4, 0, 3]));
    m.extend(ins(248, &[7]));
    m.extend(ins(253, &[]));
    m.extend(ins(56, &[]));
    m
}

fn clip_fs_with_loc(used_loc: u32) -> Vec<u32> {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 20, 0];
    m.extend(ins(17, &[1])); // Shader
    m.extend(ins(15, &[4, 4, 0x6e69_616d, 0])); // EntryPoint Fragment %4 "main"
    m.extend(ins(71, &[11, 30, used_loc])); // Location used_loc
    m.extend(ins(19, &[2]));
    m.extend(ins(33, &[3, 2]));
    m.extend(ins(54, &[2, 4, 0, 3]));
    m.extend(ins(248, &[5]));
    m.extend(ins(253, &[]));
    m.extend(ins(56, &[]));
    m
}

fn has_location_deco(w: &[u32], loc: u32) -> bool {
    let mut i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == 71 && len >= 4 && w[i + 2] == 30 && w[i + 3] == loc {
            return true;
        }
        i += len;
    }
    false
}

#[test]
fn clip_lower_off_is_strict_noop() {
    let _g = setup();
    let (vs, fs) = (0xc_0001, 0xc_0002);
    let (vw, fw) = (clip_vs_with_loc(0), clip_fs_with_loc(1));
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 0);
    note(vs, &vw, None);
    note(fs, &fw, None);
    let mut st = [stage(0x1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 0, 0), 0);
    assert_eq!((st[0].module, st[1].module), (vs, fs));
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 0);
    pn_pso_relay_forget(vs);
    pn_pso_relay_forget(fs);
}

#[test]
fn clip_lower_rewrites_caches_skips_unrelated_and_forgets_cleanly() {
    let _g = setup();
    // Enabled independently even when relay == 0 and pfb_flags == 0.
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 8);

    let (vs, fs, plain_vs) = (0xd_0001, 0xd_0002, 0xd_0003);
    let vw = clip_vs_with_loc(0); // uses Location 0
    let fw = clip_fs_with_loc(1); // uses Location 1 -> joint free loc must be 2
    let plain_vw = depth_module(); // no ClipDistance
    note(vs, &vw, None);
    note(fs, &fw, None);
    note(plain_vs, &plain_vw, None);

    // Non-ClipDistance VS leaves paired FS completely untouched.
    let mut st_plain = [stage(0x1, plain_vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st_plain, 0, 0), 0);
    assert_eq!((st_plain[0].module, st_plain[1].module), (plain_vs, fs));
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 0);

    // ClipDistance VS + FS rewrites both with matching joint free location (2).
    let mut st = [stage(0x1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 0, 0), 0);
    assert_ne!(st[0].module, vs);
    assert_ne!(st[1].module, fs);
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 2);
    let made = MADE.lock().unwrap().clone();
    assert_eq!(made.len(), 2);
    assert_eq!(st[0].module, made[0].0);
    assert_eq!(st[1].module, made[1].0);
    assert!(has_location_deco(&made[0].1, 2));
    assert!(has_location_deco(&made[1].1, 2));
    assert_eq!(rt_pso::clip_dist_scan(&made[0].1), 0);

    // Cached across repeated stages_pick.
    let mut st2 = [stage(0x10, fs), stage(0x1, vs)];
    assert_eq!(pick(&mut st2, 0, 0), 0);
    assert_eq!((st2[1].module, st2[0].module), (made[0].0, made[1].0));
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 2);

    // Forgetting VS destroys both rewritten modules cleanly.
    pn_pso_relay_forget(vs);
    let dropped = DROPPED.lock().unwrap().clone();
    assert_eq!(dropped, vec![made[0].0, made[1].0]);
    let mut st3 = [stage(0x1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st3, 0, 0), 0);
    assert_eq!((st3[0].module, st3[1].module), (vs, fs));

    pn_pso_relay_forget(fs);
    pn_pso_relay_forget(plain_vs);
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
}

#[test]
fn clip_lower_handles_alpha_fold_spec_fold_and_relay() {
    let _g = setup();

    // 1) fold=1 (alpha freeze) + bit 3 (8) = 9: folded FS paired with ClipDistance VS must still lower both.
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 9);
    let (vs, fs) = (0xe_0001, 0xe_0002);
    let vw = clip_vs_with_loc(0);
    let fw = alpha_module();
    note(vs, &vw, None);
    note(fs, &fw, None);
    let mut st = [stage(0x1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st, 0, 5), 0);
    assert_ne!(st[0].module, vs);
    assert_ne!(st[1].module, fs);
    let made = MADE.lock().unwrap().clone();
    let vs_words = made.iter().find(|(h, _)| *h == st[0].module).unwrap().1.clone();
    let fs_words = made.iter().find(|(h, _)| *h == st[1].module).unwrap().1.clone();
    assert_eq!(rt_pso::clip_dist_scan(&vs_words), 0, "ClipDistance must be lowered with fold=1");
    assert_eq!(count_op(&fs_words, 50), 0, "SpecConstant must stay folded");
    assert!(has_location_deco(&vs_words, 1));
    assert!(has_location_deco(&fs_words, 1));
    pn_pso_relay_forget(vs);
    pn_pso_relay_forget(fs);

    // 2) fold=3 (spec fold) + bit 3 (8) = 11: folded VS with ClipDistance + folded FS must both be lowered.
    MADE.lock().unwrap().clear();
    MAKE_CALLS.store(0, Ordering::SeqCst);
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 11);
    let mut spec_vs = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    spec_vs.extend(ins(17, &[1])); // Shader
    spec_vs.extend(ins(17, &[32])); // ClipDistance
    spec_vs.extend(ins(15, &[0, 4, 0x6e69_616d, 0, 10]));
    spec_vs.extend(ins(71, &[10, 11, 3])); // BuiltIn ClipDistance
    spec_vs.extend(ins(71, &[12, 1, 0])); // SpecId 0
    spec_vs.extend(ins(19, &[2]));
    spec_vs.extend(ins(33, &[3, 2]));
    spec_vs.extend(ins(22, &[5, 32]));
    spec_vs.extend(ins(32, &[6, 3, 5]));
    spec_vs.extend(ins(20, &[7]));
    spec_vs.extend(ins(49, &[7, 12])); // SpecConstantFalse %12
    spec_vs.extend(ins(59, &[6, 10, 3]));
    spec_vs.extend(ins(54, &[2, 4, 0, 3]));
    spec_vs.extend(ins(248, &[8]));
    spec_vs.extend(ins(253, &[]));
    spec_vs.extend(ins(56, &[]));

    let (svs, sfs) = (0xe_0011, 0xe_0012);
    note(svs, &spec_vs, None);
    note(sfs, &fw, None);
    let on: u32 = 1;
    let entry = SpecEntry { id: 0, offset: 0, size: 4 };
    let info = SpecInfo { count: 1, entries: &entry, data_size: 4, data: (&on as *const u32).cast() };
    let mut st2 = [stage(0x1, svs), stage(0x10, sfs)];
    st2[0].p_spec = (&info as *const SpecInfo).cast();
    assert_eq!(pick(&mut st2, 0, 0), 0);
    let made2 = MADE.lock().unwrap().clone();
    let svs_words = made2.iter().find(|(h, _)| *h == st2[0].module).unwrap().1.clone();
    let sfs_words = made2.iter().find(|(h, _)| *h == st2[1].module).unwrap().1.clone();
    assert_eq!(rt_pso::clip_dist_scan(&svs_words), 0);
    assert_eq!(count_op(&svs_words, 49), 0, "VS SpecConstantFalse must stay folded");
    assert!(has_location_deco(&svs_words, 0));
    assert!(has_location_deco(&sfs_words, 0));
    pn_pso_relay_forget(svs);
    pn_pso_relay_forget(sfs);

    // 3) pool_relay=1 + clip_lower=1 (fold=8): relay pair lowers ClipDistance before make_module.
    MADE.lock().unwrap().clear();
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 8);
    let mut rvs = reads();
    // Inject OpCapability ClipDistance and standalone Output float BuiltIn ClipDistance into `rvs`.
    let cap_pos = 5;
    rvs.splice(cap_pos..cap_pos, ins(17, &[32]));
    let ep_pos = rvs.iter().position(|&w| w & 0xffff == 15).unwrap();
    let ep_len = (rvs[ep_pos] >> 16) as usize;
    let clip_id = rvs[3];
    let clip_ptr = clip_id + 1;
    let clip_f32 = 6; // already f32 in `reads()`
    rvs[3] = clip_id + 2;
    rvs[ep_pos] = (((ep_len + 1) as u32) << 16) | 15;
    rvs.insert(ep_pos + ep_len, clip_id);
    let dec_pos = rvs.iter().position(|&w| w & 0xffff == 71).unwrap();
    rvs.splice(dec_pos..dec_pos, ins(71, &[clip_id, 11, 3]));
    let fn_pos = rvs.iter().position(|&w| w & 0xffff == 54).unwrap();
    let mut extra_v = ins(32, &[clip_ptr, 3, clip_f32]);
    extra_v.extend(ins(59, &[clip_ptr, clip_id, 3]));
    rvs.splice(fn_pos..fn_pos, extra_v);

    let (rv, rf) = (0xe_0021, 0xe_0022);
    note(rv, &rvs, Some(REFUSAL));
    note(rf, &SPV_PFB_FRAG, None);
    let mut st3 = [stage(0x1, rv), stage(0x10, rf)];
    let rc = pick(&mut st3, 0, 0);
    pn_pso_relay_forget(rv);
    pn_pso_relay_forget(rf);
    assert_eq!(rc, 1);
    let made3 = MADE.lock().unwrap().clone();
    assert_eq!(made3.len(), 2);
    assert_eq!(rt_pso::clip_dist_scan(&made3[0].1), 0, "relay VS must have ClipDistance lowered");
    // `reads()` uses Location 0 (vec4) and Location 1..3 (vec4[2]); relay uses 3; ClipDistance gets 4 (or higher).
    let shared_loc = (4..32u32)
        .find(|&loc| has_location_deco(&made3[0].1, loc) && has_location_deco(&made3[1].1, loc));
    assert!(
        shared_loc.is_some(),
        "relay VS and FS must share a lowered ClipDistance location >= 4"
    );

    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
}

#[test]
fn clip_lower_edge_cases_eviction_no_relay_stages_and_make_failure() {
    let _g = setup();

    // STAGES_NO_RELAY skips lowering without creating modules.
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 8);
    let (vs, fs) = (0xf_0001, 0xf_0002);
    note(vs, &clip_vs_with_loc(0), None);
    note(fs, &clip_fs_with_loc(1), None);
    let mut st_geom = [stage(0x1, vs), stage(0x8, 0xf_0003), stage(0x10, fs)];
    assert_eq!(pick(&mut st_geom, 0, 0), 0);
    assert_eq!((st_geom[0].module, st_geom[2].module), (vs, fs));
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 0);

    // make failure caches None so it is never retried.
    FAIL_MAKE.store(true, Ordering::SeqCst);
    let mut st_fail = [stage(0x1, vs), stage(0x10, fs)];
    assert_eq!(pick(&mut st_fail, 0, 0), 0);
    assert_eq!((st_fail[0].module, st_fail[1].module), (vs, fs));
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 1);
    FAIL_MAKE.store(false, Ordering::SeqCst);
    assert_eq!(pick(&mut st_fail, 0, 0), 0);
    assert_eq!(MAKE_CALLS.load(Ordering::SeqCst), 1, "refused pair must not retry");
    pn_pso_relay_forget(vs);
    pn_pso_relay_forget(fs);

    // Bounded clip_fs eviction: 4096 FS + 1 VS drops oldest FS (0xf_1001) while keeping VS.
    let vw = clip_vs_with_loc(0);
    let fw = clip_fs_with_loc(1);
    note(0xf_1000, &vw, None);
    for m in 0xf_1001..=0xf_2000u64 {
        note(m, &fw, None);
    }
    let mut st_evicted = [stage(0x1, 0xf_1000), stage(0x10, 0xf_1001)];
    pick(&mut st_evicted, 0, 0);
    assert_eq!(st_evicted[0].module, 0xf_1000, "oldest FS must have been evicted");
    let mut st_kept = [stage(0x1, 0xf_1000), stage(0x10, 0xf_2000)];
    pick(&mut st_kept, 0, 0);
    assert_ne!(st_kept[0].module, 0xf_1000, "VS and newest FS must remain retained");
    for m in 0xf_1000..=0xf_2000u64 {
        pn_pso_relay_forget(m);
    }

    // s.kept eviction with pool_relay=1 does NOT drop FS out from under clip_lower.
    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 8);
    let (pvs, pfs) = (0xf_3000, 0xf_3001);
    note(pvs, &vw, None); // not refused vertex -> only in clip_vs, not s.kept
    note(pfs, &fw, None); // in both s.kept and clip_fs
    // Flood s.kept to evict pfs (wait: clip_fs cap is also 4096, so test pfs directly via non-clip dummy vs?
    // Even simpler: verify pfs survives eviction from s.kept when 4096 vertex modules evict pfs from s.kept).
    let rv_dummy = reads();
    for m in 0xf_3002..=0xf_4001u64 {
        note(m, &rv_dummy, Some(REFUSAL));
    }
    assert_eq!(relay_kept(pfs), None, "pfs should be evicted from s.kept");
    let mut st_survive = [stage(0x1, pvs), stage(0x10, pfs)];
    pick(&mut st_survive, 0, 0);
    assert_ne!(st_survive[0].module, pvs, "pvs/pfs must still lower after s.kept eviction");
    assert_ne!(st_survive[1].module, pfs);
    for m in 0xf_3000..=0xf_4001u64 {
        pn_pso_relay_forget(m);
    }

    pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
}

#[test]
fn alpha_fold_keeps_up_to_8192_modules_before_falling_back() {
    struct ForgetRange(u64, u64);
    impl Drop for ForgetRange {
        fn drop(&mut self) {
            for m in self.0..=self.1 {
                pn_pso_relay_forget(m);
            }
            pn_pso_relay_init(1, PN_PSO_PFB_EARLY, 64, 64, Some(make), Some(drop_module), 0);
        }
    }
    let _g = setup();
    pn_pso_relay_init(0, 0, 64, 64, Some(make), Some(drop_module), 1);
    let w = alpha_module();
    let base = 0x1_0000_0001u64;
    let cap = 8192u64;
    let _cleanup = ForgetRange(base, base + cap);
    for i in 0..=cap {
        note(base + i, &w, None);
    }
    // Past the old 4096 cap (and allowing for entries left by sibling tests such as 0xa_0003/0xa_0004).
    for m in [base, base + 4096, base + cap - 3] {
        let mut st = [stage(0x10, m)];
        st[0].p_spec = std::ptr::dangling();
        pick(&mut st, 0, 1);
        assert!(st[0].p_spec.is_null(), "module {m:#x} should be folded");
        assert_ne!(st[0].module, m, "module {m:#x} should be replaced");
    }
    // Past the new 8192 cap, modules fall back to keeping their specialization.
    let over = base + cap;
    let mut st = [stage(0x10, over)];
    st[0].p_spec = std::ptr::dangling();
    pick(&mut st, 0, 1);
    assert!(!st[0].p_spec.is_null(), "module past cap should keep specialization");
    assert_eq!(st[0].module, over, "module past cap should keep original handle");
}
