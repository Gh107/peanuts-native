// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A queue's start and end, the syncs' calls that log the address of the game's call, and what [`crate::syncs`] asks the host.
//! Submitting is in `present`.

use super::device::lower_left;
use super::submit::submission;
use super::{olog, with_caller};
use crate::device_info::nvn_new_serial;
use crate::record::{PnNvnImpl, implementations};
use crate::syncs::*;
use rt_ir::objects::{PnNvnQueueBuilder, PnNvnSync};
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

unsafe extern "C" {
    // rt-vk-backend diag/host/replay_worker.rs
    pub(super) safe fn gpb_last_fence() -> u64;
    /// May answer at the frame's tail (`DM_NVN_TAIL_RELEASE`); the two after it never do.
    safe fn gpb_wait(fence: u64, timeout: u64) -> c_int;
    safe fn gpb_wait_acq(fence: u64, timeout: u64) -> c_int;
    safe fn gpb_finish();
    safe fn gpb_queue_wait_fence(queue: u64, fence: u64);
    safe fn gpb_event_cpu_signal();
    // vka_exec.c
    safe fn gpb_queue_forget(queue: u64);
    // vka_gl.c
    fn nvn_gl_sync_from_gl(glsync: *const c_void) -> u64;
    safe fn nvn_gl_sync_wait(handle: u64, timeout: u64) -> c_int;
    safe fn nvn_gl_sync_free(handle: u64);
    safe fn nvn_gl_sync_to_gl(fence: u64, fenced: u32) -> u64;
}

const MAGIC: u32 = u32::from_le_bytes(*b"QUEU");

/// `NVNqueue`.
#[repr(C)]
pub(super) struct Queue {
    magic: u32,
    dev: *mut c_void,
    pub(super) submits: u64,
    /// Whether its raster starts at the lower left. NVN sends `SET_WINDOW_ORIGIN` and `FLIP_Y` with the queue's first GPU state;
    /// a later change of the device's origin changes how viewports are made but does not rewrite that (Xenoblade 2 creates its
    /// queue first).
    pub(super) lower_left: c_int,
    pub(super) serial: u64,
    /// Its own last one.
    pub(super) fence: AtomicU64,
}

/// The queue's fence, null without a queue.
///
/// # Safety
/// `q` is null or the game's.
unsafe fn fence_of(q: *mut Queue) -> *mut u64 {
    // SAFETY: the caller's contract.
    unsafe { q.as_ref() }.map_or(null_mut(), |q| q.fence.as_ptr())
}

unsafe extern "C" fn initialize(q: *mut Queue, b: &PnNvnQueueBuilder) -> u8 {
    // SAFETY: the game's objects.
    unsafe {
        q.write(Queue {
            magic: MAGIC,
            dev: b.dev,
            submits: 0,
            lower_left: lower_left(b.dev).into(),
            serial: nvn_new_serial(),
            fence: AtomicU64::new(0),
        });
    }
    olog!("QueueInitialize {q:p}");
    1
}

unsafe extern "C" fn finalize(q: &mut Queue) {
    let _submission = submission();
    gpb_queue_forget(q.serial);
    q.magic = 0;
}

unsafe extern "C" fn fence_sync(
    q: *mut Queue,
    s: *mut PnNvnSync,
    _condition: c_int,
    _flags: c_int,
    caller: u64,
) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_sync_fence(fence_of(q), s, caller) };
}

unsafe extern "C" fn wait_sync(q: *mut Queue, s: *const PnNvnSync, caller: u64) -> u8 {
    // SAFETY: the game's call.
    unsafe { pn_nvn_sync_queue_wait(q.cast(), fence_of(q), s, caller) }
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnQueueInitialize" => initialize,
    c"nvnQueueFinalize" => finalize,
    c"nvnQueueFenceSync" => with_caller!(fence_sync, 5),
    c"nvnQueueWaitSync" => with_caller!(wait_sync, 3),
    c"nvnSyncWait" => with_caller!(pn_nvn_sync_wait, 3),
};

/// # Safety
/// `queue` and `sync` are the game's.
unsafe extern "C" fn queue_wait(queue: *const c_void, sync: *const PnNvnSync) {
    let _submission = submission();
    // SAFETY: the caller's contract. A submission under way may have been fencing it until now.
    let (queue, fence) = unsafe {
        let fence = AtomicU64::from_ptr(&raw const (*sync).fence as *mut u64);
        ((*queue.cast::<Queue>()).serial, fence.load(Relaxed))
    };
    gpb_queue_wait_fence(queue, fence);
}

/// Before the game's first call.
pub(super) fn setup() {
    let host = PnNvnSyncHost {
        last_fence: gpb_last_fence,
        wait: gpb_wait,
        wait_acquired: gpb_wait_acq,
        finish: gpb_finish,
        queue_wait,
        event_written: gpb_event_cpu_signal,
        gl_fence: nvn_gl_sync_from_gl,
        gl_wait: nvn_gl_sync_wait,
        gl_free: nvn_gl_sync_free,
        gl_sync: nvn_gl_sync_to_gl,
    };
    // SAFETY: a host.
    unsafe { pn_nvn_sync_setup(&host) };
}
