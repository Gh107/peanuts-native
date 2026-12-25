// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Syncs and events (`engine/gfx/nvn/nvn_sync.c`).
//!
//! A sync names a fence of the host's, and what kind of fence it is decides which wait it gets ([`PnNvnSyncHost`]): a submission's
//! may be released at the frame's tail, before the GPU is through with it (`DM_NVN_TAIL_RELEASE`); a window's acquire never is,
//! as the image is drawn into next.
//!
//! **Threads.** While one waits, another may fence the sync again, finalize it, or give its memory back once the wait is over for
//! the game. So a wait reads the fence anew after it has asked the first time, and never looks at the object after it has
//! blocked. No lock is held while a thread waits.

use crate::record::{PnNvnImpl, call_site, implementations};
use rt_config::env_store::queue_fence;
use rt_config::log::log;
use rt_ir::objects::{PnNvnEvent, PnNvnEventBuilder, PnNvnMemoryPool, PnNvnSync};
use std::ffi::{c_int, c_void};
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// `NVNsyncWaitResult`.
const ALREADY_SIGNALED: c_int = 0;
const SATISFIED: c_int = 1;
const EXPIRED: c_int = 2;
const FAILED: c_int = 3;

/// Said once for each place.
macro_rules! once {
    ($($line:tt)*) => {{
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            log(format_args!($($line)*));
        }
    }};
}

/// What the syncs need of the host.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnSyncHost {
    /// The fence of the last submission; 0 before the first.
    pub last_fence: extern "C" fn() -> u64,
    /// Waits at most `timeout` ns for a submission's fence, 0 only asks. Whether it is done, or released at the frame's tail.
    pub wait: extern "C" fn(fence: u64, timeout: u64) -> c_int,
    /// As `wait`, for a window's acquire: done, never only released.
    pub wait_acquired: extern "C" fn(fence: u64, timeout: u64) -> c_int,
    /// Until all that is submitted is done.
    pub finish: extern "C" fn(),
    /// The queue's later work runs after the sync's fence. Reads the fence once it has the lock of the submissions: one under
    /// way may be fencing it.
    pub queue_wait: unsafe extern "C" fn(queue: *const c_void, sync: *const PnNvnSync),
    /// The CPU wrote an event's word: a queue that waits for it may go on.
    pub event_written: extern "C" fn(),
    /// A handle for "the GL commands so far are done"; 0: none.
    pub gl_fence: unsafe extern "C" fn(glsync: *const c_void) -> u64,
    pub gl_wait: extern "C" fn(handle: u64, timeout: u64) -> c_int,
    pub gl_free: extern "C" fn(handle: u64),
    /// A `GLsync` that is signalled with an NVN fence; 0: none.
    pub gl_sync: extern "C" fn(fence: u64, fenced: u32) -> u64,
}

static HOST: OnceLock<PnNvnSyncHost> = OnceLock::new();

/// Before the game's first call.
///
/// # Safety
/// `host` must point to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_setup(host: *const PnNvnSyncHost) {
    // SAFETY: the caller's contract.
    let _ = HOST.set(unsafe { *host });
}

pub(crate) fn host() -> &'static PnNvnSyncHost {
    HOST.get().expect("pn_nvn_sync_setup comes first")
}

/// Calls with a sync pointer below 0x10000, for the diagnostics.
/// cbindgen:ignore
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static nvn_sync_low_n: AtomicU64 = AtomicU64::new(0);

/// The answers of `nvnSyncWait` by kind and the calls of `nvnQueueFinish`, for the diagnostics (`vka_draw.c`, `DM_VK_DISP_OBJ`):
/// signaled already, satisfied after a wait, expired, never fenced or not submitted, `nvnQueueFinish`.
/// cbindgen:ignore
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static nvn_sync_wait_n: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The time threads were blocked in `nvnSyncWait` since the last frame, in ns (`nvn_present.c`, `@sync_ms`).
/// cbindgen:ignore
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static g_sync_ns: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count(kind: usize) {
    nvn_sync_wait_n[kind].fetch_add(1, Relaxed);
}

/// A sync in the game's memory, by its address: a reference would promise that the object stays while a thread waits.
#[derive(Clone, Copy)]
struct Object(*mut PnNvnSync);

impl Object {
    /// # Safety
    /// For all of these: the sync is there now.
    unsafe fn magic(self) -> u32 {
        // SAFETY: the caller's contract.
        unsafe { AtomicU32::from_ptr(&raw mut (*self.0).magic) }.load(Relaxed)
    }

    /// Its `fenced` as it stands, with [`PnNvnSync::RECORDED`].
    unsafe fn state(self) -> u32 {
        // SAFETY: the caller's contract.
        unsafe { AtomicU32::from_ptr(&raw mut (*self.0).fenced) }.load(Relaxed)
    }

    /// What its fence is.
    unsafe fn fenced(self) -> u32 {
        // SAFETY: the caller's contract.
        unsafe { self.state() & !PnNvnSync::RECORDED }
    }

    unsafe fn fence(self) -> u64 {
        // SAFETY: the caller's contract.
        unsafe { AtomicU64::from_ptr(&raw mut (*self.0).fence) }.load(Relaxed)
    }

    unsafe fn set_magic(self, magic: u32) {
        // SAFETY: the caller's contract.
        unsafe { AtomicU32::from_ptr(&raw mut (*self.0).magic) }.store(magic, Relaxed);
    }

    unsafe fn set_fenced(self, fenced: u32) {
        // SAFETY: the caller's contract.
        unsafe { AtomicU32::from_ptr(&raw mut (*self.0).fenced) }.store(fenced, Relaxed);
    }

    unsafe fn set_fence(self, fence: u64) {
        // SAFETY: the caller's contract.
        unsafe { AtomicU64::from_ptr(&raw mut (*self.0).fence) }.store(fence, Relaxed);
    }

    unsafe fn start(self, fenced: u32, fence: u64) {
        // SAFETY: the caller's contract.
        unsafe {
            self.set_magic(PnNvnSync::MAGIC);
            self.set_fenced(fenced);
            self.set_fence(fence);
        }
    }

    /// Gives a GL fence's handle back.
    unsafe fn free_gl(self) {
        // SAFETY: the caller's contract.
        unsafe {
            if self.magic() == PnNvnSync::MAGIC && self.fenced() == PnNvnSync::GL {
                (host().gl_free)(self.fence());
            }
        }
    }
}

/// Whether a pointer is no sync's: below 0x10000, as the null `NVNsync` some games pass. The host would read or write through it and
/// fault; an earlier port of Mario + Rabbids Sparks of Hope stopped that way after a battle, and why the game does it is not
/// known. The call passes as one with nothing to wait for, and is logged once for each function.
fn low(function: usize, s: *const PnNvnSync, caller: u64) -> bool {
    const NAMES: [&str; 3] = ["nvnQueueFenceSync", "nvnQueueWaitSync", "nvnSyncWait"];
    static SAID: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];
    if s.addr() >= 0x10000 {
        return false;
    }
    nvn_sync_low_n.fetch_add(1, Relaxed);
    if !SAID[function].swap(true, Relaxed) {
        log(format_args!(
            "[RED] [nvn] {}: the sync pointer is {s:p}, not a sync object: the call passes (guest caller {})",
            NAMES[function],
            call_site(caller)
        ));
    }
    true
}

unsafe extern "C" fn initialize(s: *mut PnNvnSync, _device: *mut c_void) -> u8 {
    // SAFETY: the game's object.
    unsafe { Object(s).start(PnNvnSync::UNFENCED, 0) };
    1
}

unsafe extern "C" fn finalize(s: *mut PnNvnSync) {
    // SAFETY: the game's object.
    unsafe {
        Object(s).free_gl();
        Object(s).set_magic(0);
    }
}

/// NARUTO X BORUTO Ultimate Ninja STORM CONNECTIONS 1.70 calls it on the GL thread right after its `glFenceSync` and `glFlush`
/// (main+0x972d40), with a pointer to a status it does not read, then waits with `nvnQueueWaitSync` before the pass that draws the
/// GL texture. It initializes its two syncs again every frame.
unsafe extern "C" fn from_gl_sync(
    s: *mut PnNvnSync,
    _device: *mut c_void,
    glsync: *const c_void,
    status: *mut i32,
) -> u8 {
    // SAFETY: the game's object; `status` is null or writable.
    unsafe {
        Object(s).free_gl();
        let handle = if glsync.is_null() {
            0
        } else {
            (host().gl_fence)(glsync)
        };
        let fenced = if handle != 0 {
            PnNvnSync::GL
        } else {
            PnNvnSync::UNFENCED
        };
        Object(s).start(fenced, handle);
        if !status.is_null() {
            status.write(0);
        }
        (handle != 0).into()
    }
}

/// A `GLsync` for the GL layer that is signalled when the sync's fence is done. The same game calls it after `nvnQueueFenceSync` on
/// the pass that read the GL texture (main+0x973984), then `glWaitSync` on the result: the next GL frame does not draw into the
/// texture before NVN has read it.
unsafe extern "C" fn to_gl_sync(s: *mut PnNvnSync, glsync: *mut u64) -> c_int {
    if glsync.is_null() {
        return 1;
    }
    // SAFETY: the game's object, and `glsync` is writable.
    unsafe {
        let fenced = Object(s).fenced();
        let nvn = matches!(fenced, PnNvnSync::SUBMISSION | PnNvnSync::ACQUIRE);
        let handle = if Object(s).magic() == PnNvnSync::MAGIC && nvn {
            (host().gl_sync)(Object(s).fence(), fenced)
        } else {
            0
        };
        glsync.write(handle);
        if handle == 0 {
            log_no_gl_sync(fenced);
        }
        (handle == 0).into()
    }
}

fn log_no_gl_sync(fenced: u32) {
    once!("[RED] [nvn] SyncCreateGLSync on a sync with no NVN fence (fenced {fenced}): no GL sync");
}

/// How often a queue's fence was behind the last of all queues, of how many, and by how many submissions: another queue had
/// submitted later, and a sync that takes the last of all waits for that one too.
struct Behind {
    fences: u64,
    behind: u64,
    submissions: u64,
    said: Option<Instant>,
}

impl Behind {
    /// The line for the log, at the first and then at most every 10 s. A queue without a submission so far does not count.
    fn add(&mut self, own: u64, all: u64, now: Instant) -> Option<String> {
        self.fences += 1;
        if own == 0 || own >= all {
            return None;
        }
        self.behind += 1;
        self.submissions += all - own;
        if self
            .said
            .is_some_and(|at| now - at < Duration::from_secs(10))
        {
            return None;
        }
        self.said = Some(now);
        Some(format!(
            "[nvn] QueueFenceSync: another queue had submitted later at {} of {} fences, {:.1} submissions on average ({})",
            self.behind,
            self.fences,
            self.submissions as f64 / self.behind as f64,
            if queue_fence() {
                "its own queue's fence taken"
            } else {
                "the last fence of all taken"
            },
        ))
    }
}

static BEHIND: Mutex<Behind> = Mutex::new(Behind {
    fences: 0,
    behind: 0,
    submissions: 0,
    said: None,
});

/// The fence of `nvnQueueFenceSync`: the sync is signaled once what its queue was given before is done. `own` is the queue's last
/// fence, which a wait of the queue raises to the fence it waits for ([`pn_nvn_sync_queue_wait`]).
fn fence_for(own: u64, all: u64) -> u64 {
    let line = BEHIND
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .add(own, all, Instant::now());
    if let Some(line) = line {
        log(format_args!("{line}"));
    }
    if queue_fence() { own.min(all) } else { all }
}

/// `nvnQueueFenceSync`: all that was submitted so far, or all that this queue has ([`fence_for`]). In this order: who looks in
/// between finds the sync fenced, with the fence it had before.
///
/// # Safety
/// `own` is the queue's last fence, an atomic, or null; `s` is the game's; `caller` its call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_fence(own: *const u64, s: *mut PnNvnSync, caller: u64) {
    if low(0, s, caller) {
        return;
    }
    // SAFETY: the caller's contract.
    unsafe {
        Object(s).set_fenced(PnNvnSync::SUBMISSION);
        let all = (host().last_fence)();
        let own = if own.is_null() {
            all
        } else {
            AtomicU64::from_ptr(own.cast_mut()).load(Acquire)
        };
        Object(s).set_fence(fence_for(own, all));
    }
}

/// `nvnQueueWaitSync`: the queue's later work comes after the sync's fence (`vka_worker.c`). A sync not fenced yet passes at once, as
/// a snapshot of nothing to wait for: DRAGON BALL Sparking! ZERO waits on its own queue before that queue's first fence of
/// the sync.
///
/// # Safety
/// `queue` and `s` are the game's; `own` is the queue's last fence, an atomic, or null; `caller` is its call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_queue_wait(
    queue: *const c_void,
    own: *mut u64,
    s: *const PnNvnSync,
    caller: u64,
) -> u8 {
    if low(1, s, caller) {
        return 1;
    }
    // SAFETY: the caller's contract.
    unsafe {
        match Object(s.cast_mut()).fenced() {
            PnNvnSync::UNFENCED => {
                once!("[nvn] QueueWaitSync: the sync object has no fence yet: the wait passes");
            }
            // What is recorded after this wait reads what GL drew, so this thread records it only once GL is done. (The
            // console waits on the GPU.)
            PnNvnSync::GL => {
                if (host().gl_wait)(Object(s.cast_mut()).fence(), u64::MAX) == 0 {
                    once!(
                        "[RED] [nvn] QueueWaitSync: waiting for a GL fence failed: the queue goes on"
                    );
                }
            }
            _ => {
                (host().queue_wait)(queue, s);
                // The queue's next fence comes after what it waits for.
                if !own.is_null() {
                    AtomicU64::from_ptr(own).fetch_max(Object(s.cast_mut()).fence(), AcqRel);
                }
            }
        }
    }
    1
}

/// `nvnCommandBufferFenceSync`: the sync is fenced by a submission to come. Until then the CPU cannot wait for it
/// ([`pn_nvn_sync_wait`]). A queue's wait still takes the fence it had: that may be the frame before's, on another queue.
///
/// # Safety
/// `s` is the game's.
pub(crate) unsafe fn recorded(s: *mut PnNvnSync) {
    if s.addr() >= 0x10000 {
        // SAFETY: the caller's contract. One step, as another thread may be fencing it.
        unsafe { AtomicU32::from_ptr(&raw mut (*s).fenced) }.fetch_or(PnNvnSync::RECORDED, Relaxed);
    }
}

/// `nvnSyncWait`. A wait on a sync that was never fenced is signaled already: DOOM (2016) waits on one before its first frame. Only
/// asked (timeout 0) it is not reached yet, as another thread may be about to submit and fence it: Little Nightmares II locked a
/// buffer that had no memory yet (igawa6#2503). One whose fence is recorded and not submitted fails: Kingdom
/// Come: Deliverance records the fence of a ring of buffers, then asks in the same frame. Told "signaled", it wrote over the
/// buffers the GPU still read (nxnative#4278).
///
/// # Safety
/// `s` is the game's, there until the wait is over; `caller` is its call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_wait(s: *const PnNvnSync, timeout: u64, caller: u64) -> c_int {
    if low(2, s, caller) {
        return ALREADY_SIGNALED;
    }
    let s = Object(s.cast_mut());
    // SAFETY: the caller's contract; nothing reads the object after a wait that may have blocked.
    unsafe {
        let state = s.state();
        if state & PnNvnSync::RECORDED != 0 {
            count(3);
            return FAILED;
        }
        let wait = match state {
            PnNvnSync::UNFENCED => {
                count(3);
                return if timeout == 0 {
                    EXPIRED
                } else {
                    ALREADY_SIGNALED
                };
            }
            PnNvnSync::GL => {
                let done = (host().gl_wait)(s.fence(), timeout) != 0;
                return if done { SATISFIED } else { EXPIRED };
            }
            PnNvnSync::ACQUIRE => host().wait_acquired,
            _ => host().wait,
        };
        if wait(s.fence(), 0) != 0 {
            count(0);
            return ALREADY_SIGNALED;
        }
        let from = Instant::now();
        let done = wait(s.fence(), timeout) != 0;
        g_sync_ns.fetch_add(from.elapsed().as_nanos() as u64, SeqCst);
        count(if done { 1 } else { 2 });
        if done { SATISFIED } else { EXPIRED }
    }
}

/// A submission that holds a fence command for the sync: the fence it commits with.
///
/// # Safety
/// `s` is the game's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_submitted(s: *mut PnNvnSync, fence: u64) {
    // SAFETY: the caller's contract.
    unsafe {
        Object(s).set_fence(fence);
        Object(s).set_fenced(PnNvnSync::SUBMISSION);
    }
}

/// The replay has reached a fence command. `reserved`: the submission's fence where it was given one before the replay (the worker
/// thread's submissions): then the sync has it since the submit, and the game may have recorded or submitted the next one
/// meanwhile. 0: replayed at the submit, with `fence`.
///
/// # Safety
/// `s` is the game's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_replayed(s: *mut PnNvnSync, reserved: u64, fence: u64) {
    if reserved == 0 {
        // SAFETY: the caller's contract.
        unsafe { pn_nvn_sync_submitted(s, fence) };
    }
}

/// `nvnWindowAcquireTexture`: the fence after which the image can be drawn into.
///
/// # Safety
/// `s` is the game's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_acquired(s: *mut PnNvnSync, fence: u64) {
    // SAFETY: the caller's contract.
    unsafe {
        Object(s).set_fenced(PnNvnSync::ACQUIRE);
        Object(s).set_fence(fence);
    }
}

/// The fence a sync has now; 0 for one with none, or for null.
///
/// # Safety
/// `s` is null or the game's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_sync_known(s: *const PnNvnSync) -> u64 {
    let s = Object(s.cast_mut());
    // SAFETY: the caller's contract.
    unsafe {
        if s.0.is_null() || s.fenced() == PnNvnSync::UNFENCED {
            return 0;
        }
        s.fence()
    }
}

/// What the host has done on the CPU: the sync counts as signaled at once, as fence 0 is always done. -1: not a sync.
///
/// # Safety
/// `s` must be null or point to memory of a sync's size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_host_signal_sync(s: *mut c_void) -> c_int {
    let s = Object(s.cast());
    // SAFETY: the caller's contract.
    unsafe {
        if s.0.is_null() || s.magic() != PnNvnSync::MAGIC {
            return -1;
        }
        s.set_fence(0);
        s.set_fenced(PnNvnSync::SUBMISSION);
    }
    0
}

mod event {
    use super::*;

    const MAGIC: u32 = u32::from_le_bytes(*b"EVNT");
    /// `NVN_EVENT_SIGNAL_MODE_ADD`.
    const ADD: c_int = 1;

    pub unsafe extern "C" fn set_defaults(b: &mut PnNvnEventBuilder) {
        *b = PnNvnEventBuilder {
            pool: std::ptr::null(),
            off: 0,
        };
    }

    pub unsafe extern "C" fn set_storage(
        b: &mut PnNvnEventBuilder,
        pool: *const PnNvnMemoryPool,
        off: i64,
    ) {
        *b = PnNvnEventBuilder { pool, off };
    }

    pub unsafe extern "C" fn builder_pool(b: &PnNvnEventBuilder) -> *const PnNvnMemoryPool {
        b.pool
    }

    pub unsafe extern "C" fn builder_offset(b: &PnNvnEventBuilder) -> i64 {
        b.off
    }

    pub unsafe extern "C" fn initialize(e: &mut PnNvnEvent, b: &PnNvnEventBuilder) -> u8 {
        // SAFETY: null, or the game's pool.
        let mem = unsafe { b.pool.as_ref() }.map_or(std::ptr::null_mut(), |pool| pool.mem);
        if mem.is_null() {
            log(format_args!("[RED] EventInitialize has no storage"));
            return 0;
        }
        *e = PnNvnEvent {
            magic: MAGIC,
            val: mem.wrapping_offset(b.off as isize).cast(),
            pool: b.pool,
            off: b.off,
        };
        1
    }

    pub unsafe extern "C" fn finalize(e: &mut PnNvnEvent) {
        e.magic = 0;
    }

    pub unsafe extern "C" fn value(e: &PnNvnEvent) -> u32 {
        // SAFETY: a word of the pool, which the GPU writes too.
        unsafe { e.val.read_volatile() }
    }

    pub unsafe extern "C" fn pool(e: &PnNvnEvent) -> *const PnNvnMemoryPool {
        e.pool
    }

    pub unsafe extern "C" fn offset(e: &PnNvnEvent) -> i64 {
        e.off
    }

    pub unsafe extern "C" fn signal(e: &PnNvnEvent, mode: c_int, value: u32) {
        // SAFETY: a word of the pool, which the GPU writes too.
        unsafe {
            let before = if mode == ADD {
                e.val.read_volatile()
            } else {
                0
            };
            e.val.write_volatile(before.wrapping_add(value));
        }
        (host().event_written)();
    }
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnSyncInitialize" => initialize,
    c"nvnSyncFinalize" => finalize,
    c"nvnSyncInitializeFromFencedGLSync" => from_gl_sync,
    c"nvnSyncCreateGLSync" => to_gl_sync,
    c"nvnEventBuilderSetDefaults" => event::set_defaults,
    c"nvnEventBuilderSetStorage" => event::set_storage,
    c"nvnEventBuilderGetMemoryPool" => event::builder_pool,
    c"nvnEventBuilderGetMemoryOffset" => event::builder_offset,
    c"nvnEventInitialize" => event::initialize,
    c"nvnEventFinalize" => event::finalize,
    c"nvnEventGetValue" => event::value,
    c"nvnEventGetMemoryPool" => event::pool,
    c"nvnEventGetMemoryOffset" => event::offset,
    c"nvnEventSignal" => event::signal,
};

#[test]
fn a_line_only_where_another_queue_was_later() {
    let mut b = Behind {
        fences: 0,
        behind: 0,
        submissions: 0,
        said: None,
    };
    let start = Instant::now();
    assert_eq!(b.add(0, 4, start), None);
    assert!(b.add(4, 7, start).unwrap().contains("1 of 2 fences, 3.0 "));
    assert_eq!(b.add(6, 7, start + Duration::from_secs(9)), None);
    let line = b.add(5, 7, start + Duration::from_secs(10)).unwrap();
    assert!(line.contains("3 of 4 fences, 2.0 "), "{line}");
}
