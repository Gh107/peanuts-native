// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The stall watchdog's decisions (engine/gfx/vk_android/vka_dev.c `wd_main`): when to look, and
// whether a look starts a stall episode that gets one dump. The C side stamps the blocking calls,
// keeps the thread and writes the dump.

use core::ffi::{CStr, c_char, c_void};
use std::sync::{
    Mutex,
    atomic::{AtomicPtr, AtomicU64, Ordering},
};

/// Sleep between looks while the watchdog is on (a new test period takes effect at once).
pub const PN_WATCHDOG_FAST_SLICE_MS: u32 = 50;
/// Sleep between looks while it is off: an idle game is not woken 20 times a second for nothing.
pub const PN_WATCHDOG_IDLE_SLICE_MS: u32 = 500;
/// The period between checks when no test period is set.
pub const PN_WATCHDOG_DEFAULT_PERIOD_MS: u64 = 1000;
/// Minimum spacing between queue-call hang looks (matches `PN_WATCHDOG_IDLE_SLICE_MS`).
pub const PN_QCALL_LOOK_STEP_MS: u64 = PN_WATCHDOG_IDLE_SLICE_MS as u64;
/// Consecutive looks seeing the same active queue call before declaring a GPU hang when no
/// custom `hang_ns` is given (default 6 s: `ceil(6000 / 500) + 1 = 13` looks, so a call starting
/// just before the first look still waits at least the full 6 s).
/// Counting looks rather than elapsed time avoids false alarms when Android freezes the app.
pub const PN_QCALL_HANG_LOOKS: u32 = 13;

/// The watchdog's state between looks.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnWatchdog {
    /// When the last check ran (ms, the C side's clock).
    pub last_check_ms: u64,
    /// A stall is going on and was dumped: one dump per stall, until no call is over the threshold and presents come again.
    pub stalled: bool,
}

/// What one look sees.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnWatchdogInput {
    pub now_ms: u64,
    /// The test period (0: the default).
    pub period_ms: u64,
    /// The stall threshold (0: the watchdog is off).
    pub threshold_ms: u64,
    /// The GPU is already declared hung (its own report covers it).
    pub hung: bool,
    /// The oldest blocking call in progress, its age (0: none).
    pub worst_call_age_ms: u64,
    /// The last present (0: none yet since the watchdog came on).
    pub last_present_ms: u64,
}

/// What the look decides.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnWatchdogAction {
    /// Not time to check yet.
    Wait,
    /// Checked: nothing new to report (no stall, or the episode was already dumped).
    Quiet,
    /// A new stall: a blocking call is over the threshold; dump once.
    DumpCall,
    /// A new stall: no present for longer than the threshold; dump once.
    DumpNoPresent,
}

/// The sleep before the next look.
pub fn watchdog_slice_ms(on: bool, test_period_set: bool) -> u32 {
    if on || test_period_set {
        PN_WATCHDOG_FAST_SLICE_MS
    } else {
        PN_WATCHDOG_IDLE_SLICE_MS
    }
}

/// Whether this tick needs a snapshot of the blocking calls. The queue hang
/// checker runs independently, even between watchdog looks.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_watchdog_due(last_check_ms: u64, now_ms: u64, period_ms: u64) -> bool {
    let period = if period_ms == 0 {
        PN_WATCHDOG_DEFAULT_PERIOD_MS
    } else {
        period_ms
    };
    now_ms.saturating_sub(last_check_ms) >= period
}

impl PnWatchdog {
    pub fn look(&mut self, i: &PnWatchdogInput) -> PnWatchdogAction {
        if !pn_sched_watchdog_due(self.last_check_ms, i.now_ms, i.period_ms) {
            return PnWatchdogAction::Wait;
        }
        self.last_check_ms = i.now_ms;
        if i.threshold_ms == 0 || i.hung {
            self.stalled = false;
            return PnWatchdogAction::Quiet;
        }
        let action = if i.worst_call_age_ms > i.threshold_ms {
            PnWatchdogAction::DumpCall
        // (wd_main reads its clock before the last present: a present stamped in between leaves the
        // present after `now` and its unsigned difference wraps into a spurious "no present" dump;
        // here a present after `now` counts as just presented)
        } else if i.last_present_ms != 0
            && i.now_ms.saturating_sub(i.last_present_ms) > i.threshold_ms
        {
            PnWatchdogAction::DumpNoPresent
        } else {
            self.stalled = false;
            return PnWatchdogAction::Quiet;
        };
        if self.stalled {
            return PnWatchdogAction::Quiet;
        }
        self.stalled = true;
        action
    }
}

/// # Safety
/// Each pointer is null or points to a valid, initialized value of its type (for a buffer: as many samples as the call names).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_watchdog_look(
    w: *mut PnWatchdog,
    input: *const PnWatchdogInput,
) -> PnWatchdogAction {
    let (Some(w), Some(i)) = (unsafe { w.as_mut() }, unsafe { input.as_ref() }) else {
        return PnWatchdogAction::Quiet;
    };
    w.look(i)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_watchdog_slice_ms(on: bool, test_period_set: bool) -> u32 {
    watchdog_slice_ms(on, test_period_set)
}

/// In-flight state of one Vulkan queue call kind (high 48 bits: enter sequence, low 16: depth).
struct QCallSlot {
    state: AtomicU64,
}

impl QCallSlot {
    const fn new() -> Self {
        Self {
            state: AtomicU64::new(0),
        }
    }

    fn enter(&self) -> bool {
        let mut cur = self.state.load(Ordering::Acquire);
        loop {
            let depth = cur & 0xffff;
            if depth >= 0xffff {
                return false;
            }
            let seq = cur >> 16;
            let new_seq = if depth == 0 { seq.wrapping_add(1) } else { seq };
            let next = (new_seq << 16) | (depth + 1);
            match self
                .state
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    fn leave(&self) {
        let mut cur = self.state.load(Ordering::Acquire);
        loop {
            let depth = cur & 0xffff;
            if depth == 0 {
                return;
            }
            let next = (cur & !0xffff) | (depth - 1);
            match self
                .state
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(actual) => cur = actual,
            }
        }
    }

    fn snapshot(&self) -> Option<u64> {
        let cur = self.state.load(Ordering::Acquire);
        if (cur & 0xffff) == 0 {
            None
        } else {
            Some(cur >> 16)
        }
    }
}

struct SlotGuard {
    slot: &'static QCallSlot,
    entered: bool,
}

impl SlotGuard {
    fn enter(slot: &'static QCallSlot) -> Self {
        Self {
            slot,
            entered: slot.enter(),
        }
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if self.entered {
            self.slot.leave();
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct QCallTrack {
    seq: Option<u64>,
    looks: u32,
    last_look_ms: u64,
}

impl QCallTrack {
    const EMPTY: Self = Self {
        seq: None,
        looks: 0,
        last_look_ms: 0,
    };

    fn observe(&mut self, now_ms: u64, snap: Option<u64>, needed_looks: u32) -> bool {
        if snap.is_none() {
            *self = Self::EMPTY;
            return false;
        }
        // The first sighting starts this call's own interval. Neither a recent
        // idle poll nor a look at the other queue call can delay it.
        if self.seq != snap {
            self.seq = snap;
            self.looks = 1;
            self.last_look_ms = now_ms;
            return false;
        }
        if now_ms.saturating_sub(self.last_look_ms) < PN_QCALL_LOOK_STEP_MS {
            return false;
        }
        self.last_look_ms = now_ms;
        self.looks = self.looks.saturating_add(1);
        self.looks >= needed_looks
    }
}

/// Number of consecutive spaced looks required before declaring a stuck queue call for `hang_ns`.
/// Adds one look over `ceil(hang_ms / PN_QCALL_LOOK_STEP_MS)` so a call that starts right before
/// look #1 still waits at least the full `hang_ns`. Falls back to `PN_QCALL_HANG_LOOKS` when 0.
pub fn qcall_needed_looks(hang_ns: u64) -> u32 {
    if hang_ns == 0 {
        return PN_QCALL_HANG_LOOKS;
    }
    let hang_ms = hang_ns.div_ceil(1_000_000);
    u32::try_from(hang_ms.div_ceil(PN_QCALL_LOOK_STEP_MS).saturating_add(1)).unwrap_or(u32::MAX)
}

/// Tracks active `vkQueueSubmit` and `vkQueuePresentKHR` calls across watchdog looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QCallWatch {
    submit: QCallTrack,
    present: QCallTrack,
}

impl QCallWatch {
    pub const fn new() -> Self {
        Self {
            submit: QCallTrack::EMPTY,
            present: QCallTrack::EMPTY,
        }
    }

    /// Evaluates active queue calls at `now_ms`. Returns the name of the stuck call once it has
    /// been observed for `qcall_needed_looks(hang_ns)` consecutive looks spaced by
    /// `PN_QCALL_LOOK_STEP_MS`.
    pub fn check(
        &mut self,
        now_ms: u64,
        hung: bool,
        hang_ns: u64,
        submit: Option<u64>,
        present: Option<u64>,
    ) -> Option<&'static CStr> {
        if hung || (submit.is_none() && present.is_none()) {
            *self = Self::new();
            return None;
        }
        let needed = qcall_needed_looks(hang_ns);
        let submit_stuck = self.submit.observe(now_ms, submit, needed);
        let present_stuck = self.present.observe(now_ms, present, needed);
        if submit_stuck {
            Some(c"vkQueueSubmit")
        } else if present_stuck {
            Some(c"vkQueuePresentKHR")
        } else {
            None
        }
    }
}

type QueueSubmitFn = unsafe extern "C" fn(*mut c_void, u32, *const c_void, u64) -> i32;
type QueuePresentFn = unsafe extern "C" fn(*mut c_void, *const c_void) -> i32;

static REAL_SUBMIT: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
static REAL_PRESENT: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
static SUBMIT_SLOT: QCallSlot = QCallSlot::new();
static PRESENT_SLOT: QCallSlot = QCallSlot::new();
static QCALL_WATCH: Mutex<QCallWatch> = Mutex::new(QCallWatch::new());

unsafe extern "C" fn qcall_submit(q: *mut c_void, n: u32, info: *const c_void, fence: u64) -> i32 {
    let real = REAL_SUBMIT.load(Ordering::Acquire);
    if real.is_null() {
        return -13; // VK_ERROR_UNKNOWN
    }
    let _g = SlotGuard::enter(&SUBMIT_SLOT);
    // SAFETY: `pn_sched_qcall_install` stores the matching `PFN_vkQueueSubmit` pointer.
    let f = unsafe { core::mem::transmute::<*mut c_void, QueueSubmitFn>(real) };
    unsafe { f(q, n, info, fence) }
}

unsafe extern "C" fn qcall_present(q: *mut c_void, info: *const c_void) -> i32 {
    let real = REAL_PRESENT.load(Ordering::Acquire);
    if real.is_null() {
        return -13; // VK_ERROR_UNKNOWN
    }
    let _g = SlotGuard::enter(&PRESENT_SLOT);
    // SAFETY: `pn_sched_qcall_install` stores the matching `PFN_vkQueuePresentKHR` pointer.
    let f = unsafe { core::mem::transmute::<*mut c_void, QueuePresentFn>(real) };
    unsafe { f(q, info) }
}

/// Installs lightweight in-flight tracking wrappers on `vkQueueSubmit` and `vkQueuePresentKHR`.
/// Call once the Vulkan device table is loaded and before `wd_wrap()` or other threads use it.
///
/// # Safety
/// Each pointer is null or points to a writable table slot holding null or a Vulkan function of
/// the matching signature (`PFN_vkQueueSubmit` / `PFN_vkQueuePresentKHR`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_qcall_install(
    queue_submit: *mut *mut c_void,
    queue_present: *mut *mut c_void,
) {
    let entries = [
        (queue_submit, &REAL_SUBMIT, qcall_submit as *mut c_void),
        (queue_present, &REAL_PRESENT, qcall_present as *mut c_void),
    ];
    for (entry, real, ours) in entries {
        if entry.is_null() {
            continue;
        }
        // SAFETY: caller guarantees `entry` is valid and points to the matching function pointer.
        unsafe {
            if !(*entry).is_null() && *entry != ours {
                real.store(*entry, Ordering::Release);
                *entry = ours;
            }
        }
    }
}

/// Checks whether an active `vkQueueSubmit` or `vkQueuePresentKHR` call has been observed for
/// `qcall_needed_looks(hang_ns)` consecutive looks spaced by `PN_QCALL_LOOK_STEP_MS` (so the
/// wait is never shorter than `hang_ns`, defaulting to `PN_QCALL_HANG_LOOKS` when `hang_ns` is 0).
/// Returns a static NUL-terminated call name when stuck, else null.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_qcall_check(now_ms: u64, hung: bool, hang_ns: u64) -> *const c_char {
    let Ok(mut w) = QCALL_WATCH.lock() else {
        return core::ptr::null();
    };
    match w.check(
        now_ms,
        hung,
        hang_ns,
        SUBMIT_SLOT.snapshot(),
        PRESENT_SLOT.snapshot(),
    ) {
        Some(name) => name.as_ptr(),
        None => core::ptr::null(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_HANG_NS: u64 = 6_000_000_000;

    #[test]
    fn qcall_declares_only_after_full_hang_window() {
        assert_eq!(qcall_needed_looks(0), PN_QCALL_HANG_LOOKS);
        assert_eq!(qcall_needed_looks(DEFAULT_HANG_NS), 13);
        assert_eq!(qcall_needed_looks(6_100_000_000), 14);
        assert_eq!(qcall_needed_looks(10_000_000_000), 21);

        let mut w = QCallWatch::new();
        // A call starting just before t = 500 ms must not fire at 12 looks (t = 6000, ~5.5 s).
        for i in 1..=12u64 {
            assert_eq!(
                w.check(i * 500, false, DEFAULT_HANG_NS, Some(1), None),
                None
            );
        }
        assert_eq!(
            w.check(13 * 500, false, DEFAULT_HANG_NS, Some(1), None),
            Some(c"vkQueueSubmit")
        );

        let mut p = QCallWatch::new();
        for i in 0..12u64 {
            assert_eq!(
                p.check(i * 500, false, DEFAULT_HANG_NS, None, Some(7)),
                None
            );
        }
        assert_eq!(
            p.check(12 * 500, false, DEFAULT_HANG_NS, None, Some(7)),
            Some(c"vkQueuePresentKHR")
        );
    }

    #[test]
    fn qcall_times_each_sequence_from_its_own_first_sighting() {
        let mut w = QCallWatch::new();
        let hang = 500_000_000;
        assert_eq!(w.check(0, false, hang, None, None), None);
        assert_eq!(w.check(50, false, hang, Some(1), None), None);
        assert_eq!(w.check(100, false, hang, Some(1), Some(2)), None);
        assert_eq!(w.check(500, false, hang, Some(1), Some(2)), None);
        assert_eq!(
            w.check(550, false, hang, Some(1), Some(2)),
            Some(c"vkQueueSubmit")
        );
        assert_eq!(
            w.check(600, false, hang, Some(3), Some(2)),
            Some(c"vkQueuePresentKHR")
        );
        // A replacement submit gets its own full interval.
        assert_eq!(w.check(1050, false, hang, Some(3), None), None);
        assert_eq!(
            w.check(1100, false, hang, Some(3), None),
            Some(c"vkQueueSubmit")
        );
    }

    #[test]
    fn qcall_respects_custom_dm_vk_hang_s() {
        let mut w = QCallWatch::new();
        let ten_s = 10_000_000_000;
        for i in 0..20u64 {
            assert_eq!(w.check(i * 500, false, ten_s, Some(3), None), None);
        }
        assert_eq!(
            w.check(20 * 500, false, ten_s, Some(3), None),
            Some(c"vkQueueSubmit")
        );

        // Zero falls back to default 13 looks.
        let mut z = QCallWatch::new();
        for i in 0..12u64 {
            assert_eq!(z.check(i * 500, false, 0, Some(4), None), None);
        }
        assert_eq!(
            z.check(12 * 500, false, 0, Some(4), None),
            Some(c"vkQueueSubmit")
        );
    }

    #[test]
    fn qcall_ignores_fast_slices_and_process_freeze_jumps() {
        let mut w = QCallWatch::new();
        // Rapid 50 ms looks (DM_VK_WATCHDOG on) only advance once per 500 ms.
        assert_eq!(w.check(1000, false, DEFAULT_HANG_NS, Some(1), None), None);
        for t in (1050..1500).step_by(50) {
            assert_eq!(w.check(t, false, DEFAULT_HANG_NS, Some(1), None), None);
        }
        // A 30 s jump while Android froze the process counts as one look, not a hang.
        assert_eq!(w.check(31_000, false, DEFAULT_HANG_NS, Some(1), None), None);
        // Call completes right after thaw: state resets.
        assert_eq!(w.check(31_500, false, DEFAULT_HANG_NS, None, None), None);
        assert_eq!(w.submit.looks, 0);
    }

    #[test]
    fn qcall_resets_on_new_sequence_and_when_hung() {
        let mut w = QCallWatch::new();
        for i in 0..10u64 {
            assert_eq!(
                w.check(i * 500, false, DEFAULT_HANG_NS, Some(1), None),
                None
            );
        }
        assert_eq!(
            w.check(10 * 500, false, DEFAULT_HANG_NS, Some(2), None),
            None
        );
        assert_eq!(w.submit.looks, 1);
        assert_eq!(
            w.check(11 * 500, true, DEFAULT_HANG_NS, Some(2), None),
            None
        );
        assert_eq!(w.submit.looks, 0);
        assert_eq!(w.present.looks, 0);
    }

    #[test]
    fn qcall_slot_tracks_nested_calls_and_unique_seq() {
        let slot = QCallSlot::new();
        assert_eq!(slot.snapshot(), None);
        assert!(slot.enter());
        let first = slot.snapshot().unwrap();
        assert!(slot.enter());
        assert_eq!(slot.snapshot(), Some(first));
        slot.leave();
        assert_eq!(slot.snapshot(), Some(first));
        slot.leave();
        assert_eq!(slot.snapshot(), None);
        assert!(slot.enter());
        assert_ne!(slot.snapshot(), Some(first));
        slot.leave();
        assert_eq!(slot.snapshot(), None);

        // Depth cap at 0xffff refuses further entries without wrapping or losing sequence.
        let full = QCallSlot {
            state: AtomicU64::new((42 << 16) | 0xffff),
        };
        assert!(!full.enter());
        assert_eq!(full.snapshot(), Some(42));
        assert_eq!(full.state.load(Ordering::Acquire) & 0xffff, 0xffff);
    }

    #[test]
    fn qcall_install_keeps_real_pointer_on_reinstall() {
        unsafe extern "C" fn fake_submit(
            _q: *mut c_void,
            _n: u32,
            _info: *const c_void,
            _fence: u64,
        ) -> i32 {
            assert!(SUBMIT_SLOT.snapshot().is_some());
            42
        }
        let mut entry = fake_submit as *mut c_void;
        unsafe {
            pn_sched_qcall_install(&mut entry, core::ptr::null_mut());
            // Re-installing with the wrapper pointer must not replace REAL_SUBMIT with itself.
            pn_sched_qcall_install(&mut entry, core::ptr::null_mut());
            let f = core::mem::transmute::<*mut c_void, QueueSubmitFn>(entry);
            assert_eq!(f(core::ptr::null_mut(), 0, core::ptr::null(), 0), 42);
        }
        assert_eq!(SUBMIT_SLOT.snapshot(), None);
    }
}
