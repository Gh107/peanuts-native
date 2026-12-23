// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Events, fences and reports.

use super::{Named, PnNvnImpl, PnNvnRecSwitch, Switch, implementations, log_first, named, record};
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnEvent};
use rt_ir::*;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

/// `NVN_EVENT_SIGNAL_MODE_WRITE` and `NVN_COUNTER_TYPE_TIMESTAMP`.
const SIGNAL_WRITE: c_int = 0;
const TIMESTAMP: c_int = 0;

/// Whether any command so far records a fence or a wait, or a captured frame has one. `CopyCommands` and `CallCommands` only take
/// recordings that exist, so until one does there is nothing for the replay's submission to look up in any list.
static WAITS: AtomicBool = AtomicBool::new(false);

/// A record with a fence or a wait exists: recorded by the game, or read from a capture.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_rec_note_waits() {
    WAITS.store(true, Ordering::Release);
}

/// Whether there is one.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_rec_waits() -> bool {
    WAITS.load(Ordering::Acquire)
}

#[inline(always)]
fn signal(c: &mut PnNvnCommandBuffer, word: u64, mode: c_int, value: u32) {
    let r = record::<PSignalEvent>(c, OP_SIGNAL_EVENT);
    (r.val, r.mode, r.value) = (word, mode as u32, value);
}

unsafe extern "C" fn signal_event(
    c: &mut PnNvnCommandBuffer,
    event: &PnNvnEvent,
    mode: c_int,
    _location: c_int,
    _flags: c_int,
    value: u32,
) {
    signal(c, event.val.addr() as u64, mode, value);
}

/// The commands after it run once the event holds the value (`EQUAL`, or `GEQUAL_WRAP`: (event - value) as u32 < 0x80000000). The
/// replay parks the waiting queue's work until the producer on another queue has been replayed (`vka_qsched.h`).
///
/// Before 2026-11-09 both waits were empty: Ocarina of Time's ambient-cache pass (queue 5) waits for its SH lighting producer
/// (queue 1), which it submits later.
unsafe extern "C" fn wait_event(
    c: &mut PnNvnCommandBuffer,
    event: &PnNvnEvent,
    mode: c_int,
    value: u32,
) {
    let r = record::<PWaitEvent>(c, OP_WAIT_EVENT);
    (r.val, r.mode, r.value) = (event.val.addr() as u64, mode as u32, value);
    pn_nvn_rec_note_waits();
}

/// As [`wait_event`], until the sync is reached.
unsafe extern "C" fn wait_sync(c: &mut PnNvnCommandBuffer, sync: *const c_void) {
    record::<PWaitSync>(c, OP_WAIT_SYNC).sync = sync.addr() as u64;
    pn_nvn_rec_note_waits();
}

/// The replay fences the sync with the submission that reaches this point. Unreal Engine's NVN RHI fences its command buffers this
/// way (Octopath Traveler 0); Pokémon Legends: Z-A fences once a frame so, and waits on it.
unsafe extern "C" fn fence_sync(
    c: &mut PnNvnCommandBuffer,
    sync: *const c_void,
    _condition: c_int,
    _flags: c_int,
) {
    record::<PFenceSync>(c, OP_FENCE_SYNC).sync = sync.addr() as u64;
    pn_nvn_rec_note_waits();
}

unsafe extern "C" fn reset_counter(c: &mut PnNvnCommandBuffer, counter: c_int) {
    record::<PResetCounter>(c, OP_RESET_COUNTER).r#type = u64::from(counter as u32);
}

unsafe extern "C" fn report_counter(c: &mut PnNvnCommandBuffer, counter: c_int, address: u64) {
    named(Named::Report, address, 16);
    let r = record::<PReportCounter>(c, OP_REPORT_COUNTER);
    (r.r#type, r.addr) = (u64::from(counter as u32), address);
}

/// A 32-bit value written to the address when the GPU gets there.
///
/// With `DM_NVN_REPORT_VALUE_TS` (off by default; `rt-scheduler` `gpu_timestamps`) it is a 16-byte report, the GPU time at +8
/// under the value at +0, for a game that times its GPU work from +8 of two value reports: a timestamp report at the same
/// address first, then the value over its +0.
unsafe extern "C" fn report_value(c: &mut PnNvnCommandBuffer, value: u32, address: u64) {
    static TIMED: Switch = Switch::new(PnNvnRecSwitch::ReportTime);
    if TIMED.on() {
        log_first!(
            1,
            "[nvn] value reports carry the GPU time at +8 (DM_NVN_REPORT_VALUE_TS)"
        );
        // SAFETY: takes numbers only.
        unsafe { report_counter(c, TIMESTAMP, address) };
    }
    named(Named::Report, address, 4);
    signal(c, address, SIGNAL_WRITE, value);
}

pub(super) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferSignalEvent" => signal_event,
    c"nvnCommandBufferWaitEvent" => wait_event,
    c"nvnCommandBufferWaitSync" => wait_sync,
    c"nvnCommandBufferFenceSync" => fence_sync,
    c"nvnCommandBufferResetCounter" => reset_counter,
    c"nvnCommandBufferReportCounter" => report_counter,
    c"nvnCommandBufferReportValue" => report_value,
};
