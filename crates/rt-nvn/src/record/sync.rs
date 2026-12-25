// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Events, fences and reports.

use super::{Named, PnNvnImpl, PnNvnRecSwitch, Switch, implementations, log_first, named, record};
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnEvent, PnNvnSync};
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
    sync: *mut PnNvnSync,
    _condition: c_int,
    _flags: c_int,
) {
    record::<PFenceSync>(c, OP_FENCE_SYNC).sync = sync.addr() as u64;
    // SAFETY: the game's sync.
    unsafe { crate::syncs::recorded(sync) };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{HOST, PnNvnRecHost};
    use crate::syncs::{
        pn_nvn_sync_known, pn_nvn_sync_queue_wait, pn_nvn_sync_replayed, pn_nvn_sync_submitted,
        pn_nvn_sync_wait,
    };
    use std::ffi::c_char;
    use std::ptr::{null, null_mut};

    const FAILED: c_int = 3;

    unsafe extern "C" fn room(_: *mut PnNvnCommandBuffer, _: u32) {}
    extern "C" fn named(_: c_int, _: u64, _: u64) {}
    extern "C" fn place(_: *const c_void, _: u64, _: *const c_char) {}
    unsafe extern "C" fn call_site(_: u64, _: *mut c_char, _: usize) {}
    unsafe extern "C" fn unmapped(_: usize, _: usize) -> u64 {
        0
    }
    extern "C" fn switch(_: PnNvnRecSwitch) -> c_int {
        0
    }

    /// Records one fence of the sync.
    fn fence(sync: *mut PnNvnSync) {
        let _ = HOST.set(PnNvnRecHost {
            room,
            named,
            place,
            call_site,
            unmapped,
            switch,
        });
        let mut memory = [0u64; 16];
        // SAFETY: a command buffer is numbers and pointers, null here.
        let mut c: PnNvnCommandBuffer = unsafe { std::mem::zeroed() };
        let all = memory.as_mut_ptr_range();
        (c.cur, c.end) = (all.start.cast(), all.end.cast());
        // SAFETY: the sync is null or the test's.
        unsafe { fence_sync(&mut c, sync, 0, 0) };
        assert_eq!(memory[0] as u32, OP_FENCE_SYNC);
        assert_eq!(memory[1], sync.addr() as u64);
    }

    fn sync(fenced: u32, fence: u64) -> PnNvnSync {
        PnNvnSync {
            magic: PnNvnSync::MAGIC,
            fenced,
            fence,
        }
    }

    #[test]
    fn a_sync_whose_fence_is_not_submitted_cannot_be_waited_for() {
        for before in [
            PnNvnSync::UNFENCED,
            PnNvnSync::SUBMISSION,
            PnNvnSync::ACQUIRE,
        ] {
            let mut s = sync(before, 7);
            fence(&mut s);
            for timeout in [0, 1_000_000, u64::MAX] {
                // SAFETY: the test's sync. (It answers before it needs the host, which the tests of this crate do not set.)
                assert_eq!(unsafe { pn_nvn_sync_wait(&s, timeout, 0) }, FAILED);
            }
            // SAFETY: as above.
            unsafe { pn_nvn_sync_submitted(&mut s, 8) };
            assert_eq!((s.fenced, s.fence), (PnNvnSync::SUBMISSION, 8));
            fence(&mut s);
            // The worker's replay of the submission before comes to its fence only now.
            // SAFETY: as above.
            unsafe { pn_nvn_sync_replayed(&mut s, 8, 8) };
            assert_eq!(
                s.fenced,
                PnNvnSync::SUBMISSION | PnNvnSync::RECORDED,
                "recorded again"
            );
            // SAFETY: as above. Without a worker.
            unsafe { pn_nvn_sync_replayed(&mut s, 0, 9) };
            assert_eq!((s.fenced, s.fence), (PnNvnSync::SUBMISSION, 9));
        }
    }

    #[test]
    fn a_queue_still_waits_for_the_fence_before() {
        let (mut never, mut old) = (sync(PnNvnSync::UNFENCED, 0), sync(PnNvnSync::SUBMISSION, 7));
        fence(&mut never);
        fence(&mut old);
        // SAFETY: the test's syncs.
        unsafe {
            assert_eq!(pn_nvn_sync_known(&never), 0);
            assert_eq!(pn_nvn_sync_known(&old), 7);
            // passes at once: without a host, any other way panics
            assert_eq!(pn_nvn_sync_queue_wait(null(), null_mut(), &never, 0), 1);
        }
    }

    #[test]
    fn a_null_sync_is_not_written() {
        fence(null_mut());
    }
}
