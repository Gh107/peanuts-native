// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The C functions as the replay calls them: null pointers, no host yet, everything off, and a submission from its begin
//! to its completion.

use rt_config::{
    PN_DBG_BISECT, PN_DBG_RANGE_WATCH, PN_DBG_SB_PEEK, PnEngineConfig, PnLiveControls,
    pn_engine_config_default,
};
use rt_vk_backend::diag::*;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::{LazyLock, Mutex};

static CFG: Mutex<Option<&'static PnEngineConfig>> = Mutex::new(None);
static LIVE: LazyLock<PnLiveControls> = LazyLock::new(PnLiveControls::default);
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static READS: AtomicUsize = AtomicUsize::new(0);
static FRAME: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn frame() -> u64 {
    FRAME.load(Relaxed)
}

unsafe extern "C" fn cfg() -> *const PnEngineConfig {
    CFG.lock().unwrap().map_or(null(), std::ptr::from_ref)
}

unsafe extern "C" fn live() -> *mut PnLiveControls {
    std::ptr::from_ref(&*LIVE).cast_mut()
}

unsafe extern "C" fn read(addr: u64, out: *mut c_void, len: usize) -> c_int {
    READS.fetch_add(1, Relaxed);
    if addr != 0x1000 {
        return 0;
    }
    // SAFETY: the caller has `len` writable bytes.
    unsafe { out.write_bytes(1, len) };
    1
}

unsafe extern "C" fn log(line: *const c_char) {
    // SAFETY: a NUL-terminated line.
    let line = unsafe { CStr::from_ptr(line) };
    let line = line.to_str().unwrap().to_owned();
    LOG.lock().unwrap().push(line);
}

fn set(f: impl FnOnce(&mut PnEngineConfig)) {
    let mut c = pn_engine_config_default();
    f(&mut c);
    *CFG.lock().unwrap() = Some(Box::leak(Box::new(c)));
}

fn logged() -> Vec<String> {
    std::mem::take(&mut LOG.lock().unwrap())
}

/// Every function with null pointers.
fn nulls() {
    // SAFETY: null is allowed everywhere.
    unsafe {
        pn_vkb_diag_init(null());
        pn_vkb_diag_binding(!0, 1, 1, null(), true, 1);
        pn_vkb_diag_target(null());
        assert_eq!(pn_vkb_diag_tex_scan(null(), 3), 3);
        assert!(!pn_vkb_diag_draw(!0, null()));
        pn_vkb_diag_rt_draw(null());
        pn_vkb_diag_zlog_draw(null(), 1, true);
        pn_vkb_diag_objects(1, null(), 4);
        pn_vkb_diag_objects_census(600, null());
        assert!(!pn_vkb_diag_watch_step(b's', 0, 0, 0, null_mut()));
        pn_vkb_overlap_effect(null());
        pn_vkb_ub_shadow(null_mut(), 1);
        pn_vkb_ub_stats(null_mut(), null_mut(), null_mut());
        pn_vkb_ts_log(null());
        pn_vkb_overlap_times(null(), 4, 1.0);
        pn_vkb_draw_profile(null(), null_mut(), 9);
        pn_vkb_gp_step(null(), null_mut(), 9);
        assert!(!pn_vkb_rc_last(1, null_mut()));
    }
}

// One test: the host is set once per process.
#[test]
fn a_run_of_the_replay() {
    let binding = PnVkbRes {
        what: PN_VKB_RES_BUF,
        desc: PN_VKB_DESC_STORAGE_BUFFER,
        binding: 2,
        addr: 0x1000,
        size: 32,
        ..Default::default()
    };
    let draw = PnVkbDraw {
        key: [0xabc; 8],
        stages: 1,
        ..Default::default()
    };

    // before the host is known
    nulls();
    assert_eq!(pn_vkb_diag_begin(), 0);
    assert!(!pn_vkb_diag_rt_room());
    assert!(!pn_vkb_diag_skip_fs(0x13));
    pn_vkb_diag_dispatch_census(1, 0, 0);

    let host = PnVkbDiagHost {
        cfg: Some(cfg),
        live: Some(live),
        read: Some(read),
        log: Some(log),
        sub_frame: Some(frame),
        ..Default::default()
    };
    // SAFETY: callbacks of this file.
    unsafe { pn_vkb_diag_init(&host) };
    nulls();
    assert_eq!(pn_vkb_diag_begin(), 0, "no configuration yet");

    // everything off: nothing to call, and what is called anyway stays quiet
    set(|_| {});
    assert_eq!(pn_vkb_diag_begin(), 0);
    let mut copy = PnVkbWatchCopy::default();
    // SAFETY: valid pointers.
    unsafe {
        pn_vkb_diag_binding(0, 0xabc, 0, &binding, true, 1);
        assert!(!pn_vkb_diag_draw(0, &draw));
        assert!(!pn_vkb_diag_watch_step(b's', 0, 0, 0, &mut copy));
        pn_vkb_diag_objects(0xabc, &binding, 1);
    }
    assert!(!pn_vkb_diag_commit(1) && !pn_vkb_diag_watch_commit(1));
    pn_vkb_diag_done(1);
    pn_vkb_diag_watch_done(1);
    assert!(logged().is_empty());
    assert_eq!(READS.load(Relaxed), 0, "no guest memory read");

    // two switches on: the mask names them, and a peek runs to its completion
    set(|c| {
        c.debug.flags = PN_DBG_SB_PEEK | PN_DBG_RANGE_WATCH;
        c.draw.sb_peek_nkeys = 1;
        c.draw.sb_peek_keys[0] = 0xabc;
    });
    LIVE.debug_flags.store(PN_DBG_BISECT, Relaxed);
    let mask = pn_vkb_diag_begin();
    assert_eq!(
        mask,
        PN_VKB_DIAG_SB_PEEK | PN_VKB_DIAG_RANGE_WATCH | PN_VKB_DIAG_BISECT
    );
    let unmapped = PnVkbRes {
        addr: 0x5000,
        ..binding
    };
    // SAFETY: valid pointers.
    unsafe {
        pn_vkb_diag_binding(mask, 0xabc, 0, &binding, true, 1);
        pn_vkb_diag_binding(mask, 0xabc, 0, &unmapped, true, 1);
        pn_vkb_diag_binding(mask, 0xdef, 0, &binding, true, 1);
    }
    assert!(pn_vkb_diag_commit(7));
    pn_vkb_diag_done(6);
    pn_vkb_diag_done(7);
    let lines = logged();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with(
        "sb peek recorded: frame 0 shader 0000000000000abc stage 0 binding 2 flags 0 addr 0x1000 size 0x20 fence 0: 8 of 8 words non-zero;"
    ));
    assert!(lines[1].starts_with("sb peek done: ") && lines[1].contains(" fence 7: "));

    // the skipped layers, a player's option: one call with the pixel shader
    assert!(!pn_vkb_diag_skip_fs(0x13));
    LIVE.skip_fs_keys[0].store(0x13, Relaxed);
    LIVE.skip_fs_count.store(1, Relaxed);
    assert!(pn_vkb_diag_skip_fs(0x13) && !pn_vkb_diag_skip_fs(0x14));

    // the overlap statistics: a submission with one of each fact, its wait, and the next frame's begin reports them
    set(|_| {});
    LIVE.debug_flags.store(0, Relaxed);
    pn_vkb_overlap_mark(PN_VKB_BARRIER_MESH);
    assert_eq!(pn_vkb_diag_begin(), 0, "off");
    LIVE.nvn_overlap_stats.store(1, Relaxed);
    let mask = pn_vkb_diag_begin();
    assert_eq!(mask, PN_VKB_DIAG_OVERLAP);
    let event = PnVkbEffect {
        kind: 1,
        ..Default::default()
    };
    // SAFETY: valid pointers.
    unsafe {
        pn_vkb_diag_binding(mask, 0xabc, 0, &binding, true, 1);
        pn_vkb_overlap_effect(&event);
    }
    pn_vkb_overlap_read(PN_VKB_READ_UNIFORM, 0x1000, 256);
    pn_vkb_overlap_read(PN_VKB_READ_UNIFORM_COPY, 0x1000, 2_000_000);
    pn_vkb_overlap_read(PN_VKB_READ_TEXEL_RW, 0x2000, 16);
    pn_vkb_overlap_args(0x3000, 0x4000, 2, 20);
    assert_eq!(pn_vkb_overlap_span(0), 0, "the frame has begun");
    pn_vkb_overlap_op(PN_VKB_OP_PASS);
    pn_vkb_overlap_write(0x5000, 64);
    pn_vkb_overlap_record(rt_ir::OP_COPY_B2B);
    assert_eq!(pn_vkb_overlap_span(1), 2);
    pn_vkb_overlap_stamp(0, 1);
    pn_vkb_overlap_mark(PN_VKB_BARRIER_GMEM);
    assert!(pn_vkb_diag_commit(11), "its completion is timed");
    pn_vkb_overlap_queued(11);
    pn_vkb_overlap_present();
    pn_vkb_diag_done(11);
    let start = pn_vkb_overlap_now();
    assert_eq!(pn_vkb_overlap_wait(11, start, 1, true), 1);
    FRAME.store(1, Relaxed);
    pn_vkb_diag_begin();
    let lines = logged();
    assert_eq!(lines.len(), 6, "{lines:?}");
    assert!(
        lines[5].ends_with(": copy, event, pass 1, copy, end of submission, present copy"),
        "{}",
        lines[5]
    );
    assert!(lines[0].contains(": 1.0 submissions, 1.0 with a barrier; 1.00 fences waited for"));
    assert!(lines[0].ends_with(
        ": events 1.00 (0.00), GPU writes 1.00 (0.00), storage reads, bounded 1.00 (0.00), global memory 1.00 (0.00), indirect 1.00 (0.00), texel buffers 1.00 (0.00)"
    ));
    assert!(
        lines[1].contains(
            "uniforms copied 2.00 MB; written: storage 1.0 (0.1 KB), copies 1.0 (0.0 KB)"
        )
    );
    LIVE.nvn_overlap_stats.store(0, Relaxed);
    assert_eq!(pn_vkb_diag_begin(), 0);
    assert!(!pn_vkb_diag_commit(12), "off again");

    // a stage that keeps what the draw before it had, with `VkWriteDescriptorSet` as C has it
    use rt_vk_backend::reuse::*;
    #[repr(C)]
    struct Write {
        stype: i32,
        next: *const c_void,
        set: u64,
        at: [u32; 3],
        kind: i32,
        image: *const [u64; 3],
        buffer: *const [u64; 3],
        texels: *const u64,
    }
    assert_eq!(size_of::<Write>(), 64);
    let info = std::cell::Cell::new([5u64, 6, 7]);
    let write = |kind, image, buffer| Write {
        stype: 35,
        next: null(),
        set: 0,
        at: [0, 0, 1],
        kind,
        image,
        buffer,
        texels: null(),
    };
    // SAFETY: integers and floats, all of them.
    let state: Box<rt_vk_backend::state::PnVkbState> = unsafe { Box::new(std::mem::zeroed()) };
    let host = PnVkbReuseHost {
        updates: null_mut(),
        copies: null(),
        other_writes: None,
        tracker: null_mut(),
        image: None,
    };
    let set = PnVkbReuseSet {
        cb: null_mut(),
        frame: 1,
        fence: 1,
        segments: 1,
        pools: 0,
        open: true,
    };
    let bound = PnVkbRes::default();
    let mut kept = PnVkbRes::default();
    let mut array = [write(1, info.as_ptr().cast_const(), null())];
    let at = array.as_mut_ptr().cast::<c_void>();
    let mut pool = 0;
    // SAFETY: valid or null pointers, room for the one binding there is.
    unsafe {
        assert!(!pn_vkb_reuse_begin(&host), "off");
        LIVE.bind_reuse.store(1, Relaxed);
        assert!(!pn_vkb_reuse_begin(null()));
        assert!(pn_vkb_reuse_begin(&host));
        pn_vkb_reuse_set(null());
        let mut draw = |state| {
            let n = pn_vkb_reuse_walk(state, 0, null(), null(), 0, &mut kept, &mut pool);
            if n < 0 {
                pn_vkb_reuse_walked(0, 7, &bound, 1, 2);
            }
            pn_vkb_reuse_set(&set);
            let same = pn_vkb_reuse_writes(state, 0, at, 0, &bound, 1);
            if !same {
                pn_vkb_reuse_written(state, 0, 7, at, 0, &bound, 1, 0);
            }
            (n, same)
        };
        assert_eq!(draw(null()), (-1, false));
        assert_eq!(draw(&*state), (-1, false));
        assert_eq!(draw(&*state), (1, true));
        assert_eq!(pool, 2);
        LIVE.bind_reuse.store(0, Relaxed);
        assert!(!pn_vkb_reuse_begin(&host));
    }

    // the last counter report to an address
    let mut last = PnVkbRcReport::default();
    pn_vkb_rc_report(0x100, 7, 1);
    // SAFETY: a valid pointer.
    assert!(unsafe { pn_vkb_rc_last(0x100, &mut last) } && last.sub == 7);

    // the census is always on
    pn_vkb_diag_dispatch(0x10, 0x20, 4);
    pn_vkb_diag_dispatch_census(4, 2, 1);
    assert_eq!(
        logged(),
        [
            "dispatches up to frame 4: 0.2 a frame; barriers after them recorded 0.5 a frame, not needed 0.2 (DM_VK_DISPATCH_ORDER); most: 0000000000000010 from ?+0x20 0.2 a frame (4 groups each)"
        ]
    );
}
