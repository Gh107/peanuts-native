// SPDX-License-Identifier: GPL-3.0-only
//! What the host's C hooks call for `DM_VK_LATENCY`. The hooks pass what they already hold; the
//! clock, the waits and the state between two hooks of one frame live here, the decisions in
//! `latency.rs` and the display copy's GPU timestamps in `latency_gpu.rs`. While the switch is off
//! every hook returns after one relaxed load.

use crate::latency::*;
use crate::latency_gpu as gpu;
use std::cell::Cell;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard};

/// The clock the presentation feedback, Android's input events and the host's waits share.
#[cfg(any(target_os = "android", target_os = "linux"))]
mod clock {
    use std::ffi::{c_int, c_long};

    #[repr(C)]
    struct Timespec {
        sec: c_long,
        nsec: c_long,
    }
    /// cbindgen:ignore
    unsafe extern "C" {
        fn clock_gettime(clock: c_int, t: *mut Timespec) -> c_int;
        fn clock_nanosleep(
            clock: c_int,
            flags: c_int,
            until: *const Timespec,
            left: *mut Timespec,
        ) -> c_int;
    }
    const MONOTONIC: c_int = 1;
    const ABSOLUTE: c_int = 1;

    pub fn now() -> u64 {
        let mut t = Timespec { sec: 0, nsec: 0 };
        // SAFETY: t is a valid timespec for the call to fill.
        unsafe { clock_gettime(MONOTONIC, &mut t) };
        t.sec as u64 * 1_000_000_000 + t.nsec as u64
    }

    pub fn sleep_until(ns: u64) {
        let t = Timespec {
            sec: (ns / 1_000_000_000) as c_long,
            nsec: (ns % 1_000_000_000) as c_long,
        };
        // SAFETY: t outlives the call; an absolute sleep reports no remainder.
        unsafe { clock_nanosleep(MONOTONIC, ABSOLUTE, &t, std::ptr::null_mut()) };
    }
}

/// Only the crate's own tests run anywhere else.
#[cfg(not(any(target_os = "android", target_os = "linux")))]
mod clock {
    use std::sync::LazyLock;
    use std::time::{Duration, Instant};

    static START: LazyLock<Instant> = LazyLock::new(Instant::now);

    pub fn now() -> u64 {
        1_000_000_000 + START.elapsed().as_nanos() as u64
    }

    pub fn sleep_until(ns: u64) {
        std::thread::sleep(Duration::from_nanos(ns.saturating_sub(now())));
    }
}
pub(crate) use clock::now;

/// Local play as the last acquire saw it: it keeps the measurements and turns off every change.
static LOCAL: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_on() -> bool {
    MODE.load(Relaxed) != 0
}

/// Once, before the present thread starts. Returns the mode in effect: an unsupported driver only
/// measures.
///
/// # Safety
/// The handles and functions in `device` stay valid as long as the present thread runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_setup(
    request: u8,
    supported: bool,
    driver: u32,
    device: PnLatencyDevice,
) -> u8 {
    if request != 0 {
        gpu::set_device(device);
    }
    pn_sched_latency_configure(request, supported, driver)
}

// ---- Input ----

/// Pad sources past the eight players: both are player one's.
pub const PN_LATENCY_KEYBOARD: u32 = 8;
pub const PN_LATENCY_COMPANION: u32 = 9;
/// Input kinds: press, stick and release; motion; touch.
pub const PN_LATENCY_PAD: u32 = 19;
pub const PN_LATENCY_MOTION: u32 = 4;
pub const PN_LATENCY_TOUCH: u32 = 8;

static PADS: [[AtomicU64; 2]; 10] = [const { [const { AtomicU64::new(0) }; 2] }; 10];

/// A pad's new state. Its source's previous one tells what changed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_pad(source: u32, buttons: u64, sticks: u64) {
    let Some([old, was]) = PADS.get(source as usize) else {
        return;
    };
    if !pn_sched_latency_on() {
        return;
    }
    let old = old.swap(buttons, Relaxed);
    let moved = was.swap(sticks, Relaxed) != sticks;
    let kinds = u32::from(buttons & !old & 0xffff != 0)
        | u32::from(moved) << 1
        | u32::from(old & !buttons & 0xffff != 0) << 4;
    if kinds != 0 {
        let slot = if source < 8 { source } else { 0 };
        pn_sched_latency_input(now(), 1 << slot, kinds, false);
    }
}

/// Motion or touch arrived for these players.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_arrived(sources: u32, kinds: u32) {
    if pn_sched_latency_on() {
        pn_sched_latency_input(now(), sources, kinds, false);
    }
}

/// The game reads these players' input.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_read(sources: u32, kinds: u32) {
    if pn_sched_latency_on() {
        pn_sched_latency_input(now(), sources, kinds, true);
    }
}

// ---- The host frame limit ----

thread_local! {
    // Whether this thread's next limiter wait may end after the handoff, and the deadline it left
    static AFTER: Cell<(bool, u64)> = const { Cell::new((false, 0)) };
}

/// Before the limiter: whether the caller waits for `pn_sched_latency_deferred` after its handoff.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_defer(allowed: bool) {
    if pn_sched_latency_on() {
        AFTER.set((allowed, 0));
    }
}

/// The limiter's wake time (0 = no wait), earlier when part of its wait can follow the handoff.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_cap(
    arrived: u64,
    next: u64,
    period: u64,
    wake: u64,
    fixed: bool,
) -> u64 {
    if !pn_sched_latency_on() {
        return wake;
    }
    pn_sched_latency_limit(arrived, next, period);
    let (allowed, _) = AFTER.take();
    if wake == 0 || fixed || !allowed {
        return wake;
    }
    let advance = pn_sched_latency_early(LOCAL.load(Relaxed));
    if advance == 0 || advance > wake.saturating_sub(arrived) {
        return wake;
    }
    AFTER.set((false, wake));
    wake - advance
}

/// The deadline the limiter left for after the handoff, 0 = none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_deferred() -> u64 {
    AFTER.take().1
}

// ---- The acquire ----

struct Presenter {
    reserved: u64,
    taken: u64,
    generating: bool,
}
static PRESENTER: Mutex<Presenter> = Mutex::new(Presenter {
    reserved: 0,
    taken: 0,
    generating: false,
});
static TAKEN: Condvar = Condvar::new();

fn presenter() -> MutexGuard<'static, Presenter> {
    PRESENTER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wait for the presenter to take `ticket`, holding no graphics lock, never for scanout. Only a
/// ticket of the present thread's queue is waited for: without the thread none is reserved here.
fn queue_wait(ticket: u64) -> u64 {
    let mut p = presenter();
    if ticket == 0 || ticket > p.reserved || p.taken >= ticket || p.generating {
        return 0;
    }
    let start = now();
    while p.taken < ticket && !p.generating {
        p = TAKEN.wait(p).unwrap_or_else(|e| e.into_inner());
    }
    now() - start
}

/// A frame's start on the game's thread, after its texture came back: the queue wait and the sleep
/// the settings ask for. `tickets` are the window's four last handoffs; NULL is the synthetic
/// benchmark, which has none and reads its input here. Returns the time waited.
///
/// # Safety
/// `tickets` is NULL or points to four tickets.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_frame(
    frame: u64,
    period: u64,
    panel: u64,
    local: bool,
    tickets: *const u64,
) -> u64 {
    if !pn_sched_latency_on() {
        return 0;
    }
    LOCAL.store(local, Relaxed);
    let generating = presenter().generating;
    // SAFETY: the caller's contract.
    let tickets = unsafe { tickets.cast::<[u64; 4]>().as_ref() };
    let mut tight = false;
    let mut queued = 0;
    if let Some(tickets) = tickets {
        let latest = tickets.iter().copied().max().unwrap_or(0);
        tight = !local && !generating && pn_sched_latency_adaptive(now(), period);
        queued = queue_wait(if tight {
            latest
        } else {
            pn_sched_latency_wait_ticket(latest, local)
        });
    }
    let start = now();
    let generating = presenter().generating;
    let target = pn_sched_latency_acquire(
        start, frame, period, local, queued, panel, generating, tight,
    );
    let mut woke = start;
    if target != 0 {
        clock::sleep_until(target);
        woke = now();
        pn_sched_latency_woke(start, target, woke);
    }
    if tickets.is_none() {
        pn_sched_latency_sample(now());
    }
    queued + (woke - start)
}

/// A ticket of the present thread's queue, on the game's thread.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_reserved(ticket: u64) {
    if pn_sched_latency_on() {
        presenter().reserved = ticket;
        pn_sched_latency_reserve(ticket, now());
    }
}

// ---- The replay ----

/// The frame whose draws the submission part in progress holds, `UINT64_MAX` when it has none.
/// Asked while recording: another thread may submit the part later.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_part(frame: u64, draws: u64) -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    if pn_sched_latency_on() && draws > LAST.swap(draws, Relaxed) {
        frame
    } else {
        u64::MAX
    }
}

/// That part reached the queue.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_drawn(frame: u64) {
    if frame != u64::MAX && pn_sched_latency_on() {
        pn_sched_latency_draw(frame, now());
    }
}

// ---- The present thread ----

#[derive(Clone, Copy, Default)]
struct Copying {
    slot: usize,
    ticket: u64,
    measure: bool,
    stamped: bool,
    timed: bool,
    bypass: bool,
}
thread_local! { static COPYING: Cell<Copying> = Cell::default(); }

fn copying(change: impl FnOnce(&mut Copying)) {
    let mut c = COPYING.get();
    change(&mut c);
    COPYING.set(c);
}

/// The presenter took a ticket from its queue.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_taken(ticket: u64) {
    if pn_sched_latency_on() {
        presenter().taken = ticket;
        TAKEN.notify_all();
    }
}

/// Whether generated frames share the queue from here on. They end a wait for the handoff.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_generating(on: bool) {
    if pn_sched_latency_on() {
        presenter().generating = on;
        TAKEN.notify_all();
    }
}

/// Slot `slot`'s fence signalled: its last copy's timestamps are there.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_retire(slot: u32) {
    if pn_sched_latency_on() {
        gpu::retire(slot as usize);
    }
}

/// The display copy's commands begin. Generated images (ticket 0) are not measured.
///
/// # Safety
/// `commands` is the slot's command buffer, in the recording state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_copy_begin(
    commands: *mut c_void,
    slot: u32,
    ticket: u64,
    generating: bool,
) {
    if !pn_sched_latency_on() {
        return;
    }
    let slot = slot as usize;
    let measure = ticket != 0 && !generating;
    COPYING.set(Copying {
        slot,
        ticket,
        measure,
        // SAFETY: the caller's contract.
        stamped: measure && unsafe { gpu::begin(commands, slot) },
        ..Copying::default()
    });
}

/// The display copy's commands end.
///
/// # Safety
/// As `pn_sched_latency_copy_begin`, with the same command buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_copy_end(commands: *mut c_void) {
    let c = COPYING.get();
    if c.stamped {
        // SAFETY: the caller's contract; the slot's queries were reset by begin.
        unsafe { gpu::end(commands, c.slot) };
    }
}

/// Whether this copy leaves out the CPU wait for the game's fence. The submission still waits for
/// it. By the copy's own ticket, so a change of setting stays in order.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_gpu_wait(
    ticket: u64,
    override_value: i32,
    host: bool,
    generated: bool,
    fence: u64,
    queued: u64,
) -> bool {
    let bypass = pn_sched_latency_on()
        && pn_sched_latency_skip_wait(
            ticket,
            override_value,
            host,
            generated,
            LOCAL.load(Relaxed),
            fence,
            queued,
        );
    if bypass {
        copying(|c| c.bypass = true);
    }
    bypass
}

/// Whether this present carries a desired time.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_timed(timed: bool) {
    if timed && pn_sched_latency_on() {
        copying(|c| c.timed = true);
    }
}

/// The copy went to the queue between `submit` and `submitted`, after `waited` for the gate and
/// the queue's lock. `accepted`: the presentation engine took the image.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_presented(
    accepted: bool,
    waited: u64,
    submit: u64,
    submitted: u64,
) {
    if !pn_sched_latency_on() {
        return;
    }
    let c = COPYING.get();
    if accepted {
        pn_sched_latency_submit(c.ticket, submitted, now());
    }
    if c.stamped {
        gpu::submitted(c.slot, c.ticket);
    }
    if c.measure {
        let call = submitted.saturating_sub(submit);
        pn_sched_latency_present(c.ticket, waited, call, c.timed, c.bypass);
    }
}

/// VkPastPresentationTimingGOOGLE
#[repr(C)]
#[derive(Clone, Copy)]
struct PastTiming {
    id: u32,
    desired: u64,
    actual: u64,
    earliest: u64,
    margin: u64,
}

/// The driver's presentation feedback.
///
/// # Safety
/// `timings` points to `n` filled `VkPastPresentationTimingGOOGLE`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_past(timings: *const c_void, n: u32) {
    if n == 0 || !pn_sched_latency_on() {
        return;
    }
    // SAFETY: the caller's contract; PastTiming has that structure's layout.
    for t in unsafe { std::slice::from_raw_parts(timings.cast::<PastTiming>(), n as usize) } {
        pn_sched_latency_shown(t.id, t.actual);
        pn_sched_latency_feedback(t.id, t.actual, t.earliest, t.margin);
    }
}

/// A real ticket is through. `gpu_ms` and `replay_end` read a replay frame's GPU time and the end
/// of its last part (the GPU counter in ns), without waiting. Returns the window's report when one
/// is due; it lasts until the next call.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_finish(
    ticket: u64,
    generating: bool,
    acquire: u64,
    fence: u64,
    gpu_ms: extern "C" fn(u64) -> f64,
    replay_end: extern "C" fn(u64) -> u64,
) -> *const c_char {
    if !pn_sched_latency_on() {
        return std::ptr::null();
    }
    if let Some(clock) = gpu::clock() {
        pn_sched_latency_replay(ticket, |frame| clock.host_ns(replay_end(frame)));
    }
    pn_sched_latency_complete(ticket, generating, acquire, fence, gpu_ms)
}

pub use crate::latency_gpu::PnLatencyDevice;
