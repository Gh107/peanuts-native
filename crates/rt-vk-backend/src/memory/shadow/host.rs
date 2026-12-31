// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pool in the replay, by the names C calls (`vka_hal.h`): the switch, so that each call costs one load while the pool is off,
//! its live controls and what it is given.
//!
//! Only a host holds it, as it calls back into C: the Android one, and with the feature `c-shadow` the desktop replay and the
//! comparison with the C it was (`tests/old_c/compare_shadow.c`).

use super::PnVkbShadowHost;
use crate::diag::{PN_VKB_DIAG_ACCESS, on, pn_vkb_overlap_write};
use rt_config::PnLiveControls;
use rt_config::log::log;
use rt_gpu_hal::PnMemStrategy;
use std::ffi::c_int;
use std::ptr::null;
use std::sync::atomic::{
    AtomicBool, AtomicI32,
    Ordering::{Relaxed, Release},
};

/// cbindgen:ignore
#[allow(unused_doc_comments)] // the line above is for cbindgen
unsafe extern "C" {
    // vka_hal.c
    safe fn vka_hal_mem_strategy() -> c_int;
    safe fn vka_hal_shadow_cached() -> c_int;
    safe fn vka_hal_dirty_chunk() -> c_int;
    // vka_exec.c, vka_dev.c
    fn vka_done() -> u64;
    safe fn vka_hung() -> c_int;
    /// `runtime_config.rs`: null, or for the process.
    fn vka_rt_live() -> *mut PnLiveControls;
    // vka_mem.c
    safe fn vka_shadow_host() -> PnVkbShadowHost;
}

static ACTIVE: AtomicBool = AtomicBool::new(false);

fn active() -> bool {
    ACTIVE.load(Relaxed)
}

/// A live control, none while it is unset (-1): the HAL's default holds.
fn live(control: fn(&PnLiveControls) -> &AtomicI32) -> Option<bool> {
    // SAFETY: null or the controls, which stay.
    let live = unsafe { vka_rt_live().as_ref() }?;
    let value = control(live).load(Relaxed);
    (value >= 0).then_some(value != 0)
}

/// Once the HAL has chosen how the GPU gets guest memory, and again when it chooses anew.
#[unsafe(no_mangle)]
extern "C" fn vka_shadow_init() {
    let on = vka_hal_mem_strategy() == PnMemStrategy::ShadowBufferPool as c_int;
    if on {
        // SAFETY: the replay's device, that device's functions and callbacks for any thread.
        unsafe { super::start(vka_shadow_host()) };
    }
    if !ACTIVE.swap(on, Release) && on {
        log(format_args!(
            "[vk] shadow buffer pool: active (coherent host-visible slabs)"
        ));
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_on() -> c_int {
    active().into()
}

/// `DM_DIRTY_CHUNK`, for the checks of the tracker ([`rt_memory::dirty`]).
#[unsafe(no_mangle)]
extern "C" fn vka_dirty_chunk_skip() -> c_int {
    live(|l| &l.dirty_chunk).map_or_else(|| vka_hal_dirty_chunk(), c_int::from)
}

/// [`super::alloc`]: 1, or 0 with nothing written.
///
/// # Safety
/// The pointers are writable; `address` may be null.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shadow_alloc(
    lo: usize,
    hi: usize,
    buffer: *mut u64,
    memory: *mut u64,
    address: *mut u64,
    mapped: *mut *mut u8,
) -> c_int {
    let cached = live(|l| &l.shadow_cached).unwrap_or_else(|| vka_hal_shadow_cached() != 0);
    let Some(made) = super::alloc(lo, hi, cached) else {
        return 0;
    };
    // SAFETY: as documented.
    unsafe {
        *buffer = made.buffer;
        *memory = made.memory;
        if let Some(address) = address.as_mut() {
            *address = made.address;
        }
        *mapped = made.mapped;
    }
    1
}

/// # Safety
/// As [`super::free`].
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shadow_free_seg(
    lo: usize,
    hi: usize,
    buffer: u64,
    memory: u64,
    _mapped: *mut u8,
    waited: c_int,
) {
    // SAFETY: as documented.
    unsafe { super::free(lo, hi, buffer, memory, waited != 0) }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_begin_sub() {
    if active() {
        super::begin();
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_note_read(at: u64, len: u64) {
    if active() {
        super::read(at, len);
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_note_read_all() {
    if active() {
        super::read_all();
    }
}

/// Called whether the pool is on or not, as is [`vka_shadow_note_store`].
#[unsafe(no_mangle)]
extern "C" fn vka_shadow_note_write(at: u64, len: u64) {
    if on(PN_VKB_DIAG_ACCESS) {
        pn_vkb_overlap_write(at, len);
    }
    if active() {
        super::write(at, len);
    }
}

/// A shader's writes, which may leave out any of it.
#[unsafe(no_mangle)]
extern "C" fn vka_shadow_note_store(at: u64, len: u64) {
    if on(PN_VKB_DIAG_ACCESS) {
        pn_vkb_overlap_write(at, len);
    }
    if active() {
        super::store(at, len);
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_sync_pre() {
    if active() {
        // SAFETY: a counter's read.
        super::sync(unsafe { vka_done() });
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_mark_pending(fence: u64) {
    if active() {
        super::mark(fence);
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_commit(fence: u64) -> c_int {
    (active() && super::commit(fence)).into()
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_discard() {
    if active() {
        super::discard();
    }
}

/// Not after the GPU was lost, which left what it wrote half done.
#[unsafe(no_mangle)]
extern "C" fn vka_shadow_sync_post(fence: u64) {
    if active() && vka_hung() == 0 {
        super::done(fence);
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_cap_prepare() {
    if active() {
        // SAFETY: a counter's read.
        super::capture(unsafe { vka_done() });
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_cap_page(at: usize, len: usize) -> *const u8 {
    if active() {
        super::page(at, len)
    } else {
        null()
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_shadow_replay_reset() {
    if active() {
        super::reset();
    }
}

/// # Safety
/// The pointers are writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shadow_stats(
    slabs: *mut u64,
    syncs: *mut u64,
    skipped: *mut u64,
    pages: *mut u64,
    hot_chunks: *mut u64,
    ns: *mut u64,
) {
    let s = super::stats();
    // SAFETY: as documented.
    unsafe {
        *slabs = s.slabs;
        *syncs = s.syncs;
        *skipped = s.skipped;
        *pages = s.pages;
        *hot_chunks = s.hot_chunks;
        *ns = s.ns;
    }
}
