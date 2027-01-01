// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nvnQueueSubmitCommands`, one submission at a time, and the gate the application's suspension closes ([`crate::suspend`]).

use super::now_ns;
use super::syncs::Queue;
use crate::record::{PnNvnImpl, given, implementations};
use crate::suspend::{pn_nvn_gfx_enter, pn_nvn_gfx_leave, pn_nvn_gfx_suspend};
use rt_config::log::log;
use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering::Release, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};

unsafe extern "C" {
    /// `hle_thread.c`: while it counts, the calling thread does not occupy a guest core.
    safe fn dm_host_work_add(n: c_int);
    // plat_android.c
    safe fn plat_clock_ns(clock: c_int) -> u64;
    // vka_exec.c, vka_pso.c, rt-vk-backend diag/host/replay_worker.rs
    safe fn gpb_prepare();
    safe fn gpb_drain();
    safe fn gpb_queue_activate(queue: u64);
    safe fn gpb_set_queue_origin_lower_left(on: c_int);
    safe fn gpb_sub_begin();
    fn gpb_sub_index(handles: *const u64, n: c_int);
    fn gpb_exec_rest(handles: *const u64, n: c_int);
    fn gpb_exec(handle: *const u8);
    safe fn gpb_sub_commit() -> u64;
    // rt-vk-backend diag/host/capture.rs (`DM_NVN_CAPTURE`)
    fn nvn_cap_submit(n: c_int, handles: *const u64);
    safe fn nvn_cap_submit_end();
}

/// `CLOCK_THREAD_CPUTIME_ID`.
#[cfg(not(target_vendor = "apple"))]
const THREAD_CPU: c_int = 3;
#[cfg(target_vendor = "apple")]
const THREAD_CPU: c_int = 16;

pub(super) fn thread_cpu_ns() -> u64 {
    plat_clock_ns(THREAD_CPU)
}

/// The time this frame's submits and presents took, that of the submits alone by the wall clock and by the thread's CPU time, and
/// that CPU time since the start.
pub(super) static HOST_NS: AtomicU64 = AtomicU64::new(0);
pub(super) static WALL_NS: AtomicU64 = AtomicU64::new(0);
pub(super) static CPU_NS: AtomicU64 = AtomicU64::new(0);
pub(super) static ALL_CPU_NS: AtomicU64 = AtomicU64::new(0);

/// The replay keeps one command buffer for the submission in progress (`vka_exec.c` `g_cb`). Fire Emblem: Three Houses initializes
/// two queues and submits on both from two threads; the second submission arrived while the first was replaying, and the host
/// stopped with "submit re-entered" at the ninth frame. NVN orders work on different queues only through syncs, so replaying their
/// submissions in lock order is one valid order.
pub(super) static ONE: Mutex<()> = Mutex::new(());

/// The submissions' lock. Who waits for it gives its guest core free: the holder may need it.
pub(super) fn submission() -> MutexGuard<'static, ()> {
    match ONE.try_lock() {
        Ok(one) => one,
        Err(TryLockError::Poisoned(one)) => one.into_inner(),
        Err(TryLockError::WouldBlock) => {
            dm_host_work_add(1);
            let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
            dm_host_work_add(-1);
            one
        }
    }
}

/// A submit or a present: host work, which a suspension waits for and holds back.
pub(super) struct Admitted;

impl Admitted {
    pub(super) fn enter() -> Self {
        pn_nvn_gfx_enter();
        dm_host_work_add(1);
        Self
    }
}

impl Drop for Admitted {
    fn drop(&mut self) {
        dm_host_work_add(-1);
        pn_nvn_gfx_leave();
    }
}

/// Before the application goes to the background, as Horizon suspends it. On: from now on submits and presents wait, and once it
/// returns those under way are over and the GPU is through with all work.
#[unsafe(no_mangle)]
extern "C" fn dm_gfx_suspend(on: c_int) {
    pn_nvn_gfx_suspend(on != 0);
    if on != 0 {
        gpb_drain();
        log(format_args!(
            "[nvn] graphics suspended: in-flight GPU work drained"
        ));
    } else {
        log(format_args!("[nvn] graphics resumed"));
    }
}

/// The first submission's prepare step (`gpb_prepare`: the prewarm and the pipeline prebuild) loads shaders and builds pipelines and
/// submits no GPU work, so it runs under the lock but outside the gate: inside it, going to the background meanwhile waited for it,
/// minutes on a first start. The lock comes before the gate: a second submission that waits for it must not count as in flight, or
/// the suspension waits for it while the first waits at the closed gate with the lock.
unsafe extern "C" fn submit(q: *mut Queue, n: c_int, handles: *const u64) {
    let one = submission();
    dm_host_work_add(1);
    gpb_prepare();
    dm_host_work_add(-1);
    let admitted = Admitted::enter();
    let (from, cpu_from) = (now_ns(), thread_cpu_ns());
    // SAFETY: the game's queue and handles.
    unsafe {
        (*q).submits += 1;
        gpb_queue_activate((*q).serial);
        gpb_set_queue_origin_lower_left((*q).lower_left);
        nvn_cap_submit(n, handles);
        gpb_sub_begin();
        gpb_sub_index(handles, n);
        let all = given(handles, n);
        for (i, &handle) in all.iter().enumerate() {
            let rest = &all[i + 1..];
            gpb_exec_rest(rest.as_ptr(), rest.len() as c_int);
            gpb_exec(std::ptr::with_exposed_provenance(handle as usize));
        }
        gpb_exec_rest(std::ptr::null(), 0);
        (*q).fence.store(gpb_sub_commit(), Release);
    }
    nvn_cap_submit_end();
    drop(one);
    let took = now_ns() - from;
    HOST_NS.fetch_add(took, SeqCst);
    WALL_NS.fetch_add(took, SeqCst);
    let cpu = thread_cpu_ns() - cpu_from;
    CPU_NS.fetch_add(cpu, SeqCst);
    ALL_CPU_NS.fetch_add(cpu, SeqCst);
    drop(admitted);
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnQueueSubmitCommands" => submit,
};
