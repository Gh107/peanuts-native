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
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{LazyLock, Mutex};

static CFG: Mutex<Option<&'static PnEngineConfig>> = Mutex::new(None);
static LIVE: LazyLock<PnLiveControls> = LazyLock::new(PnLiveControls::default);
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static READS: AtomicUsize = AtomicUsize::new(0);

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
