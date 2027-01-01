// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay worker: the game's submissions and presents are replayed on a thread of their own, so the game's thread goes on to
//! its next frame while the Vulkan commands of this one are recorded (on the Adreno 840 phone Donkey Kong Bananza's level spent
//! ~48 ms a frame recording and ~29 ms in its own work on the same thread, one after the other).
//!
//! What the game sees stays what NVN promises, as the inline replay gave it:
//! - Order: submissions, presents and queue finalizations are replayed in the order the game made them (one FIFO, one thread).
//! - Fences: a submission's fence is reserved when the game submits (`vka_fence_next`, in order), so `gpb_last_fence`,
//!   QueueFenceSync and the window's acquire syncs name it at once; a sync fenced inside a command buffer (`OP_FENCE_SYNC`) is
//!   given it before the submission is queued (`pn_nvn_job_publish`), as the game may wait on it right after. A wait for a fence
//!   the worker has not submitted yet waits for it (`vka_wait_done` waits for completion, not for submission); the hang
//!   detection only counts fences handed to the GPU.
//! - Presents: the ticket is reserved when the game presents (`vka_present_reserve`: its order and the bound of the present
//!   queue), the frame is filled when the worker reaches it, after every submission before it was handed to the queue.
//! - CPU reads at replay time (deferred texture binds, render conditions, indirect counts, texture uploads from storage) happen
//!   later than inline, which is closer to the GPU reading them when it runs the commands; the game cannot rely on the old timing
//!   (its GPU runs a frame or more behind).
//! - `gpb_finish` / `gpb_drain` wait for the last fence reserved, so for the worker too.
//! - GPU waits (nvnCommandBufferWaitEvent / WaitSync, nvnQueueWaitSync): a wait that does not hold parks only its own NVN queue
//!   until its producer on another queue has been replayed (`vka_qsched.h`, `rt-scheduler` `queue_sched.rs`); the other queues'
//!   submissions go on. `DM_VK_EVENT_WAIT=0` passes every wait, as before 2026-11-09 (submission order only). A wait for an event
//!   the CPU sets is a gate instead: replayed at once, the GPU waits (`DM_VK_EVENT_WAIT=2` parks it as in v0.2.8).
//!
//! The game runs at most `DM_VK_WORKER_FRAMES` (default 1) presents ahead of the worker. `DM_VK_WORKER=0` replays inline on the
//! submitting thread, as before (waits pass).

mod trace;

use super::replay::*;
use super::{lock, red, say};
use crate::diag::gpu_marks::pn_vkb_gp_sub_frame;
use crate::diag::work::{PN_VKB_WORK_COPIES, pn_vkb_work_begins, pn_vkb_work_ends};
use crate::exec::cmdhandle::{pn_vkb_cmd_bad, pn_vkb_cmd_keep};
use crate::memory::shadow::PnVkbShadowHost;
use crate::memory::vk::MemoryTypes;
use crate::texture::pn_vkb_pool_slot_counts;
use rt_config::{PnEngineConfig, PnLiveControls};
use rt_ir::objects::{PnNvnJob, PnNvnProgram, PnNvnTexture};
use rt_ir::{OP_WAIT_EVENT, PWaitEvent};
use rt_rendergraph::tf_carry::{PnRgTfQueue, pn_rg_tf_continue};
use rt_scheduler::queue_sched::*;
use rt_scheduler::queue_waits::pn_sched_queue_event_find;
use rt_texture::image::PnTexImg;
use std::alloc::Layout;
use std::cell::{Cell, UnsafeCell};
use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{take, zeroed};
use std::ptr::{null, null_mut, with_exposed_provenance, with_exposed_provenance_mut};
use std::sync::atomic::{
    AtomicI32, AtomicPtr, AtomicU64,
    Ordering::{Relaxed, SeqCst},
};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use trace::{Event, sign, whole};

#[allow(improper_ctypes)] // (of an image's handle, which stays behind its pointer)
unsafe extern "C" {
    // vka_exec.c
    safe fn vka_exec_sub_frame(frame: u64);
    safe fn vka_rp_gate(gate: u64, event: u64);
    safe fn vka_rp_sub_begin(reserved: u64);
    safe fn vka_rp_sub_cont(on: c_int);
    fn vka_rp_exec(handle: *const u8, fence: u64);
    fn vka_rp_exec_pk(handle: *const u8, fence: u64, out: *mut Continuation) -> c_int;
    fn vka_rp_resume(from: *const Continuation, fence: u64, out: *mut Continuation) -> c_int;
    safe fn vka_rp_sub_commit(reserved: u64) -> u64;
    safe fn vka_rp_sub_commit_sig(reserved: u64, signal: u64) -> u64;
    safe fn vka_rp_queue_activate(queue: u64);
    safe fn vka_rp_queue_forget(queue: u64);
    fn vka_rp_prog_forget(p: *const PnNvnProgram, serial: u64);
    safe fn vka_rp_set_queue_origin(on: c_int);
    // vka_draw.c
    static mut vka_tf_q: PnRgTfQueue;
    // vka_dev.c
    safe fn vka_fence_next() -> u64;
    safe fn vka_fence_last() -> u64;
    fn vka_fence_queued() -> u64;
    fn vka_done() -> u64;
    fn vka_gpu_stuck(r: c_int, what: *const c_char);
    fn vka_fp_host(who: *const c_char) -> u64;
    safe fn vka_wd_enter(call: c_int) -> u64;
    safe fn vka_wd_leave(was: u64);
    fn vka_gate_add(
        word: *mut u32,
        mode: u32,
        value: u32,
        fence: u64,
        park_ns: u64,
        event: *mut u64,
    ) -> u64;
    fn vka_gate_banned(word: *const u32) -> c_int;
    fn vka_gate_stats(by_word: *mut u64, by_cpu: *mut u64, by_time: *mut u64, waited: *mut u64);
    safe fn vka_gate_poll();
    safe fn vka_gate_cpu_wait(fence: u64);
    // vka_mem.c, vka_tex.c, vka_present.c
    safe fn vka_shadow_host() -> PnVkbShadowHost;
    fn vka_tex_acquire_tex(t: *const PnNvnTexture) -> *mut PnTexImg;
    safe fn vka_present_reserve() -> u64;
    fn vka_present_fill(
        ticket: u64,
        t: *const PnNvnTexture,
        period: f64,
        crop: *const c_int,
        pin: *mut PnTexImg,
    );
    fn vka_present_inline(t: *const PnNvnTexture, period: f64, crop: *const c_int) -> u64;
    // rg_facts.rs
    fn vka_rg_begin(queue: u64, sub: u64, handles: *const u64, n: u32, twins: *mut c_void)
    -> c_int;
    fn vka_rg_enter(sub: u64, count: *mut u32);
    safe fn vka_rg_commit(parked: c_int);
    safe fn vka_rg_leave(parked: c_int);
    // rt-nvn worker_job.rs, record_twin.rs, record/sync.rs
    fn pn_nvn_job_handle(job: *mut PnNvnJob, handle: *const u8);
    fn pn_nvn_job_prepare(job: *mut PnNvnJob, bad: NoRecord, waits: bool) -> bool;
    fn pn_nvn_job_publish(job: *mut PnNvnJob, fence: u64);
    fn pn_nvn_job_release(job: *mut PnNvnJob);
    safe fn pn_nvn_rec_waits() -> bool;
    fn pn_nvn_twin_begin(
        bad: NoRecord,
        mode: c_int,
        memory_types: *const c_void,
        memory_type: u32,
        shadow: c_int,
        frame: u64,
        handles: *mut *const u8,
        n: c_int,
    ) -> *mut c_void;
    fn pn_nvn_twin_original(twins: *const c_void, record: *const u8) -> *const u8;
    fn pn_nvn_twin_end(twins: *mut c_void);
    // hle_svc.c
    safe fn dm_guest_unmapped(at: usize, size: usize) -> u64;
}

type NoRecord = unsafe extern "C" fn(record: *const c_void) -> c_int;

/// `VKA_WD_WORKER_ROOM`, `VK_ERROR_OUT_OF_HOST_MEMORY`
const WORKER_ROOM: c_int = 9;
const OUT_OF_HOST_MEMORY: c_int = -1;
/// The most jobs that are queued or being done.
const JOBS: usize = 256;
/// Every queue's backlog, and the submission that is over it and has them released.
const NODES: usize = PN_QUEUE_COUNT * PN_QUEUE_BACKLOG_MAX as usize + 1;
/// How long a wait may park its queue.
const PARK_NS: u64 = 200_000_000;
/// How long the worker has nothing to do before a CPU wait releases the parks.
const STUCK_NS: u64 = 2_000_000;
/// By `PN_QUEUE_WHY_*`.
const NAMES_OF_WHY: [&str; PN_QUEUE_WHYS] = [
    "present",
    "queue finalized",
    "CPU wait",
    "command buffers",
    "backlog",
    "park time",
    "program finalized",
];

fn cfg() -> Option<&'static PnEngineConfig> {
    // SAFETY: null or the configuration, which stays.
    unsafe { vka_rt_cfg().as_ref() }
}

fn live() -> Option<&'static PnLiveControls> {
    // SAFETY: null or the live controls, which stay and are atomics.
    unsafe { vka_rt_live().as_ref() }
}

fn clock(id: libc::clockid_t) -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for the answer.
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

fn now() -> u64 {
    clock(libc::CLOCK_MONOTONIC)
}

/// The event word in the game's memory.
///
/// # Safety
///
/// `word` is one that the game gave for an event.
unsafe fn memory(word: usize) -> u32 {
    // SAFETY: the caller's; the game's threads and the GPU write it.
    unsafe { with_exposed_provenance::<u32>(word).read_volatile() }
}

unsafe extern "C" fn no_record(record: *const c_void) -> c_int {
    pn_vkb_cmd_bad(record, dm_guest_unmapped)
}

// ---------- The queue of jobs ----------

/// What the game asked for, in its order.
enum Job {
    Submit(Submission),
    /// `nvnQueueWaitSync`: the queue's later work waits for the fence.
    Wait {
        queue: u64,
        fence: u64,
        frame: u64,
    },
    Present(Box<Present>),
    ForgetQueue(u64),
    ForgetProgram {
        program: *const PnNvnProgram,
        /// The serial the finalize retires, or 0.
        serial: u64,
    },
}

struct Submission {
    queue: u64,
    lower_left: c_int,
    fence: u64,
    /// The game's frame when it submitted.
    frame: u64,
    job: PnNvnJob,
}

struct Present {
    ticket: u64,
    texture: PnNvnTexture,
    period: f64,
    crop: Option<[c_int; 4]>,
    /// The window texture held from the game's present to its copy: a game may finalize it right after presenting (AO Tennis 2).
    pin: *mut PnTexImg,
}

// SAFETY: a job's pointers are its own (the handles, the pin) or the game's, which it keeps until the job is done.
unsafe impl Send for Job {}

struct Queue {
    jobs: VecDeque<Job>,
    /// The jobs not done yet, the one being done too, and the presents among them.
    left: usize,
    presents: usize,
    /// An event word was written on the CPU, or a CPU thread waits: the parks are looked at again.
    kicked: bool,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    jobs: VecDeque::new(),
    left: 0,
    presents: 0,
    kicked: false,
});
static CHANGED: Condvar = Condvar::new();

/// `DM_VK_WORKER`, `DM_VK_WORKER_FRAMES`.
fn settings() -> (bool, usize) {
    static SETTINGS: OnceLock<(bool, usize)> = OnceLock::new();
    *SETTINGS.get_or_init(|| {
        cfg().map_or((true, 1), |c| {
            (c.dev.worker_enabled, c.dev.worker_frames.max(1) as usize)
        })
    })
}

/// Whether the worker runs, once it was asked to.
static RUNS: OnceLock<bool> = OnceLock::new();
/// `DM_VK_EVENT_WAIT`, set before the worker starts.
static EVENT_WAIT: AtomicI32 = AtomicI32::new(0);

fn runs() -> bool {
    RUNS.get() == Some(&true)
}

fn up() -> bool {
    vka_worker_on() != 0 && *RUNS.get_or_init(start)
}

fn start() -> bool {
    EVENT_WAIT.store(cfg().map_or(1, |c| c.dev.event_wait), Relaxed);
    let thread = std::thread::Builder::new().name("vk-replay".into());
    if thread.spawn(work).is_err() {
        red!("cannot start the replay worker: submissions are replayed inline");
        return false;
    }
    let frames = settings().1;
    say!(
        "replay worker: submissions and presents are replayed on their own thread, at most {frames} frame{} behind the game (DM_VK_WORKER=0: inline)",
        if frames == 1 { "" } else { "s" }
    );
    true
}

#[unsafe(no_mangle)]
extern "C" fn vka_worker_on() -> c_int {
    (settings().0 && RUNS.get() != Some(&false)).into()
}

fn push(job: Job) {
    let began = now();
    let shows = matches!(job, Job::Present(_));
    let mut q = lock(&QUEUE);
    let mut watched = 0; // (the game's thread waits for the worker: a watchdog stamp while it does)
    while q.left >= JOBS || (shows && q.presents >= settings().1) {
        if watched == 0 {
            watched = vka_wd_enter(WORKER_ROOM);
        }
        q = CHANGED.wait(q).unwrap_or_else(PoisonError::into_inner);
    }
    vka_wd_leave(watched);
    ROOM_NS.fetch_add(now() - began, Relaxed);
    q.jobs.push_back(job);
    q.left += 1;
    q.presents += usize::from(shows);
    drop(q);
    CHANGED.notify_all();
}

fn kick() {
    lock(&QUEUE).kicked = true;
    CHANGED.notify_all();
}

/// The next job; `None`: the parks are to be looked at.
fn next(parks: bool) -> Option<Job> {
    let mut q = lock(&QUEUE);
    let job = loop {
        if let Some(job) = q.jobs.pop_front() {
            break Some(job);
        }
        if !(parks && parked()) {
            q = CHANGED.wait(q).unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        if !q.kicked {
            // Parked with nothing to replay: a word may change through a plain store to mapped pool memory, and the park time
            // runs: looked at every millisecond
            let waited = CHANGED.wait_timeout(q, Duration::from_millis(1));
            q = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        break None;
    };
    q.kicked = false;
    job
}

// ---------- Where the time goes ----------

/// The game waited for room in the queue, the worker replayed submissions, and its CPU time in them. All only rise.
static ROOM_NS: AtomicU64 = AtomicU64::new(0);
static SUBMISSIONS_NS: AtomicU64 = AtomicU64::new(0);
static SUBMISSIONS_CPU_NS: AtomicU64 = AtomicU64::new(0);

/// For the long frames' lines.
///
/// # Safety
///
/// Each is null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_worker_waits(room_ns: *mut u64, sub_ns: *mut u64) {
    // SAFETY: the caller's.
    unsafe {
        if let Some(room) = room_ns.as_mut() {
            *room = ROOM_NS.load(Relaxed);
        }
        if let Some(sub) = sub_ns.as_mut() {
            *sub = SUBMISSIONS_NS.load(Relaxed);
        }
    }
}

/// A recording time far above it: the replay thread was blocked in the submission, not busy.
#[unsafe(no_mangle)]
extern "C" fn vka_worker_sub_cpu() -> u64 {
    SUBMISSIONS_CPU_NS.load(Relaxed)
}

/// Since the last line, which comes every 300 presents.
#[derive(Default)]
struct Spent {
    busy: u64,
    idle: u64,
    /// [`SUBMISSIONS_NS`], [`ROOM_NS`] at the last line.
    submissions: u64,
    room: u64,
}

impl Spent {
    fn line(&mut self, ticket: u64) {
        let (submissions, room) = (SUBMISSIONS_NS.load(Relaxed), ROOM_NS.load(Relaxed));
        let [busy, sub, idle, waited] = [
            self.busy,
            submissions - self.submissions,
            self.idle,
            room - self.room,
        ]
        .map(|ns| ns as f64 / 300e6);
        say!(
            "replay worker up to present {ticket}: busy {busy:.1} ms a frame (submissions {sub:.1}), idle {idle:.1}; the game waited {waited:.1} ms a frame for the worker"
        );
        *self = Spent {
            submissions,
            room,
            ..Spent::default()
        };
    }
}

// ---------- The scheduler, on the worker's thread ----------

#[repr(transparent)]
struct Scheduler(UnsafeCell<PnQueueSched>);
// SAFETY: the worker's thread alone uses it; the conformance checks read its counts.
unsafe impl Sync for Scheduler {}

// SAFETY: numbers, null pointers and no callbacks.
static SCHEDULER: Scheduler = Scheduler(UnsafeCell::new(unsafe { zeroed() }));

pub(super) fn scheduler() -> *mut PnQueueSched {
    SCHEDULER.0.get()
}

/// Where a submission cut at a wait goes on: the record after the wait, and the return points of the command lists that called
/// it, innermost last (`qs_cont`, `vka_qsched.h`).
#[repr(C)]
#[derive(Clone, Copy)]
struct Continuation {
    at: *const u8,
    n: c_int,
    returns: [*const u8; 17],
}

/// A submission as the scheduler keeps it, or a queue's wait for a fence.
#[repr(C)]
struct Node {
    /// First: the callbacks get its address.
    sub: PnQueueSub,
    /// Its handles name the copies of `twins`, where it has them (`DM_NVN_RECORD_TWIN`).
    job: PnNvnJob,
    twins: *mut c_void,
    lower_left: c_int,
    /// The handle the replay goes on at, and where in it when it was cut there.
    handle: c_int,
    cut: bool,
    from: Continuation,
    /// The next of its waits for syncs.
    wait: usize,
    /// `DM_VK_RG_SHADOW`: compared with the render graph's plan, and its records replayed so far (`rg_facts.rs`).
    compared: bool,
    records: u32,
    tf_mode: c_int,
}

/// Room for [`NODES`] of them, made by the game's thread before it queues the first that needs one; the worker's from then on.
static STORE: AtomicPtr<Node> = AtomicPtr::new(null_mut());

thread_local! {
    static IS_WORKER: Cell<bool> = const { Cell::new(false) };
    /// The nodes given back, and how many of the store were ever used.
    static FREE: Cell<*mut Node> = const { Cell::new(null_mut()) };
    static USED: Cell<usize> = const { Cell::new(0) };
    /// The queue and the fence replayed last: the producer, for a release.
    static LAST: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    /// `DM_VK_EVENT_LOG=n` (restart): the first n parks and releases are logged, with the wait and the value it saw.
    static TO_LOG: Cell<c_int> = const { Cell::new(0) };
}

/// Whether there is room for the scheduler's nodes, if it runs.
fn has_store() -> bool {
    if EVENT_WAIT.load(Relaxed) != 0 && STORE.load(Relaxed).is_null() {
        // SAFETY: a size that is not 0. (Not zeroed: most of it is never used.)
        let made = unsafe { std::alloc::alloc(Layout::array::<Node>(NODES).expect("its size")) };
        STORE.store(made.cast(), Relaxed); // (the queue's lock hands it to the worker)
    }
    EVENT_WAIT.load(Relaxed) == 0 || !STORE.load(Relaxed).is_null()
}

/// A place for a submission, `None`: all are taken.
fn place() -> Option<*mut Node> {
    let free = FREE.get();
    if !free.is_null() {
        // SAFETY: one that was given back.
        FREE.set(unsafe { (*free).sub.next }.cast());
        return Some(free);
    }
    let used = USED.get();
    (used < NODES).then(|| {
        USED.set(used + 1);
        // SAFETY: within the store, which was there before the job was queued.
        unsafe { STORE.load(Relaxed).add(used) }
    })
}

/// Gives `job` a place; where there is none it is released.
fn node(queue: u64, frame: u64, lower_left: c_int, mut job: PnNvnJob) -> Option<*mut Node> {
    let Some(at) = place() else {
        // SAFETY: nobody else has it.
        unsafe { pn_nvn_job_release(&mut job) };
        no_memory(c"replay scheduler storage");
        return None;
    };
    // SAFETY: numbers, flags and null pointers, as the scheduler asks for a new one; a place of our own.
    unsafe {
        at.write(Node { job, ..zeroed() });
        let (s, j) = (&mut (*at).sub, &(*at).job);
        (s.serial, s.frame) = (queue, frame);
        (s.w0kind, s.w0word, s.w0mode) = (j.w0kind, j.w0word, j.w0mode);
        (s.w0value, s.w0fence) = (j.w0value, j.w0fence);
        (*at).lower_left = lower_left;
    }
    Some(at)
}

unsafe extern "C" fn release(_: *mut c_void, sub: *mut PnQueueSub) {
    let node = sub.cast::<Node>();
    // SAFETY: one of ours, which the scheduler is done with.
    unsafe {
        pn_nvn_job_release(&raw mut (*node).job);
        (*sub).next = FREE.get().cast();
    }
    FREE.set(node);
}

unsafe extern "C" fn read(_: *mut c_void, word: usize) -> u32 {
    // SAFETY: an event's word.
    unsafe { memory(word) }
}

unsafe extern "C" fn done(_: *mut c_void) -> u64 {
    // SAFETY: only asks.
    unsafe { vka_done() }
}

unsafe extern "C" fn now_for(_: *mut c_void) -> u64 {
    now()
}

fn ms_since(then: u64) -> f64 {
    now().wrapping_sub(then) as f64 / 1e6
}

unsafe extern "C" fn timed_out(_: *mut c_void, sub: *const PnQueueSub) {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Relaxed) + 1;
    if n > 8 && !n.is_power_of_two() {
        return;
    }
    // SAFETY: the scheduler's, for this call.
    let s = unsafe { &*sub };
    let (queue, fence, parked) = (s.serial, s.fence, ms_since(s.t_park));
    if s.wkind == PN_QUEUE_WAIT_EVENT {
        let wants = if s.mode != 0 { ">= (wrapping)" } else { "==" };
        // SAFETY: an event's word.
        let holds = unsafe { memory(s.word) };
        red!(
            "a GPU wait parked queue {queue} for {parked:.0} ms: its producer did not come (event {:#x}: wants {wants} {}, holds {holds}; fence {fence}): released ({n} so far)",
            s.word,
            s.value
        );
    } else {
        red!(
            "a GPU wait parked queue {queue} for {parked:.0} ms: fence {} was not handed to the queue (submission fence {fence}): released ({n} so far)",
            s.wfence
        );
    }
}

/// A wait for an event the CPU sets: the gate is made (`vka_dev.c`) and the replay's next submission waits for it.
unsafe extern "C" fn gate(
    _: *mut c_void,
    sub: *mut PnQueueSub,
    word: usize,
    mode: u32,
    value: u32,
) -> bool {
    if vka_shadow_on() != 0 {
        return false; // (the shadow pool copies before the submission: the CPU's data would come after it)
    }
    let at = with_exposed_provenance_mut(word);
    let mut event = 0;
    // SAFETY: an event's word, the scheduler on its thread, and room for the event.
    let gate = unsafe {
        if vka_gate_banned(at) != 0 {
            pn_sched_queue_gate_ban(scheduler(), word);
            return false;
        }
        vka_gate_add(at, mode, value, (*sub).fence, PARK_NS, &mut event)
    };
    if gate != 0 {
        vka_rp_gate(gate, event);
    }
    gate != 0
}

/// What a park, a release or a wait that held at once sees and from where: a queued signal (`x` by which submission), or the
/// word in memory (0).
///
/// # Safety
///
/// On the worker's thread, with an event's word.
unsafe fn seen(s: &PnQueueSub, kind: c_int, word: usize, a: u32, value: u32) -> Event {
    // SAFETY: the caller's; the event is read before anything else is asked of the scheduler.
    unsafe {
        let signal = pn_sched_queue_event_find(&raw const (*scheduler()).events, word).as_ref();
        let by = signal.map_or(0, |e| e.fence);
        Event {
            kind,
            queue: s.serial,
            fence: s.fence,
            x: if by > vka_done() { by } else { 0 },
            a,
            b: value,
            c: pn_sched_queue_value(scheduler(), word),
            d: memory(word),
            word,
        }
    }
}

/// # Safety
///
/// As the scheduler calls [`told`].
unsafe fn trace_note(what: i32, sub: *const PnQueueSub) {
    let sched = scheduler();
    if what == PN_QUEUE_NOTE_FORCED {
        // SAFETY: the worker's own, on its thread.
        let a = unsafe { (*sched).force_why };
        return trace::note(Event {
            kind: trace::FORCE,
            a,
            ..Event::default()
        });
    }
    // SAFETY: there is one with every other note, and the words are events'.
    let event = unsafe {
        let s = &*sub;
        match (what, s.wkind) {
            (PN_QUEUE_NOTE_PARKED, PN_QUEUE_WAIT_EVENT) => {
                let a = u32::from(!s.started) | s.mode << 1;
                seen(s, trace::PARK, s.word, a, s.value)
            }
            (PN_QUEUE_NOTE_PARKED, PN_QUEUE_WAIT_FENCE) => Event {
                kind: trace::PARK,
                queue: s.serial,
                fence: s.fence,
                x: s.wfence,
                ..Event::default()
            },
            (PN_QUEUE_NOTE_RELEASED, PN_QUEUE_WAIT_EVENT) => Event {
                x: now().wrapping_sub(s.t_park) / 1000,
                ..seen(s, trace::RELEASE, s.word, s.mode, s.value)
            },
            (PN_QUEUE_NOTE_GATED, _) => Event {
                kind: trace::GATE,
                queue: s.serial,
                fence: s.fence,
                a: s.gmode,
                b: s.gvalue,
                d: if s.gword != 0 { memory(s.gword) } else { 0 },
                word: s.gword,
                ..Event::default()
            },
            (PN_QUEUE_NOTE_PASSED, _) => {
                let a = (*sched).pass_src | (*sched).pass_mode << 4;
                seen(s, trace::PASS, (*sched).pass_word, a, (*sched).pass_value)
            }
            _ => return,
        }
    };
    trace::note(event);
}

unsafe extern "C" fn told(_: *mut c_void, what: i32, sub: *const PnQueueSub) {
    if trace::on() {
        // SAFETY: the scheduler's.
        unsafe { trace_note(what, sub) };
    }
    if what >= PN_QUEUE_NOTE_PASSED || TO_LOG.get() <= 0 {
        return;
    }
    TO_LOG.set(TO_LOG.get() - 1);
    // SAFETY: there is one with these.
    let s = unsafe { &*sub };
    let (queue, fence) = (s.serial, s.fence);
    let wait = if s.wkind == PN_QUEUE_WAIT_EVENT {
        // SAFETY: an event's word, and the scheduler on its thread.
        let (sees, holds) = unsafe { (pn_sched_queue_value(scheduler(), s.word), memory(s.word)) };
        format!(
            "event {:#x} {} {} (the replay sees {sees}, memory {holds})",
            s.word,
            sign(s.mode),
            s.value
        )
    } else {
        format!("fence {}", s.wfence)
    };
    let (last_queue, last_fence) = LAST.get();
    match what {
        PN_QUEUE_NOTE_GATED => say!(
            "GPU wait: queue {queue} submission {fence} gated at {wait} (the GPU waits for the CPU's signal; the replay goes on)"
        ),
        PN_QUEUE_NOTE_PARKED => say!(
            "GPU wait: queue {queue} submission {fence} parked {} at {wait}; last replayed: queue {last_queue} submission {last_fence}",
            whole(!s.started)
        ),
        _ => say!(
            "GPU wait: queue {queue} submission {fence} goes on after {:.2} ms ({wait}) after queue {last_queue} submission {last_fence}",
            ms_since(s.t_park)
        ),
    }
}

/// Replays a submission from its start or where it was cut, and commits it; whether it parked at a wait.
unsafe extern "C" fn run(_: *mut c_void, sub: *mut PnQueueSub) -> bool {
    let n = sub.cast::<Node>();
    // SAFETY: one of ours, alive until `release`. The scheduler writes to its `sub` at the waits the replay asks about, so no
    // reference to it lives across the replay's calls.
    unsafe {
        let (queue, fence, frame) = ((*n).sub.serial, (*n).sub.fence, (*n).sub.frame);
        let (handles, count) = ((*n).job.h, (*n).job.nh);
        let begun = (*n).cut || (*n).handle > 0;
        let began = pn_vkb_work_begins();
        if !begun {
            let device = vka_shadow_host().device;
            let types = device.memory.cast::<MemoryTypes>();
            (*n).twins = pn_nvn_twin_begin(
                no_record,
                live().map_or(-1, |l| l.nvn_record_twin.load(Relaxed)),
                (&raw const (*types).types).cast(),
                device.guest_type,
                vka_shadow_on(),
                frame,
                handles,
                count,
            );
            if !(*n).twins.is_null() {
                pn_vkb_work_ends(PN_VKB_WORK_COPIES, began);
            }
        }
        vka_rp_queue_activate(queue);
        vka_rp_set_queue_origin((*n).lower_left);
        pn_vkb_gp_sub_frame(frame);
        vka_exec_sub_frame(frame);
        vka_rp_sub_cont(begun.into());
        vka_rp_sub_begin(fence); // (the texture prepare's GPU work belongs to this fence)
        // DM_VK_TF_PASS as the submission was planned with
        pn_rg_tf_continue(&raw mut vka_tf_q, &raw mut (*n).tf_mode, begun);
        if count != 0 && !begun {
            (*n).compared = compare(queue, fence, &(*n).job, (*n).twins);
        }
        let compared = (*n).compared;
        if compared {
            vka_rg_enter(fence, &raw mut (*n).records);
        }
        let mut parked = false;
        while (*n).handle < count {
            let from = &raw mut (*n).from;
            let r = if (*n).cut {
                vka_rp_resume(from, fence, from)
            } else {
                vka_rp_exec_pk(*handles.add((*n).handle as usize), fence, from)
            };
            parked = r != 0;
            (*n).cut = parked;
            if parked {
                break;
            }
            (*n).handle += 1;
        }
        if !parked {
            pn_nvn_twin_end((*n).twins);
        }
        let signal = pn_sched_queue_commit(scheduler(), fence, !parked);
        if compared {
            vka_rg_commit(parked.into());
        }
        vka_rp_sub_commit_sig(fence, signal);
        if compared {
            vka_rg_leave(parked.into());
        }
        trace::note(Event {
            kind: trace::COMMIT,
            queue,
            fence,
            x: signal,
            a: (!parked).into(),
            b: vka_done() as u32,
            c: vka_fence_queued() as u32,
            ..Event::default()
        });
        LAST.set((queue, fence));
        parked
    }
}

/// `DM_VK_RG_SHADOW`: whether the submission is compared with the render graph's plan.
///
/// # Safety
///
/// The job's handles, or the copies they name.
unsafe fn compare(queue: u64, fence: u64, job: &PnNvnJob, twins: *mut c_void) -> bool {
    // SAFETY: the caller's.
    unsafe { vka_rg_begin(queue, fence, job.h.cast(), job.nh as u32, twins) != 0 }
}

/// Opens the scheduler on this thread; whether waits park at all.
fn open() -> bool {
    let waits = EVENT_WAIT.load(Relaxed);
    let to_log = cfg().map_or(0, |c| c.dev.event_log);
    TO_LOG.set(to_log);
    // SAFETY: the worker's own, before its first use; all zeroes until now.
    let gates = unsafe {
        let s = &mut *scheduler();
        s.read = Some(read);
        s.release = Some(release);
        s.run = Some(run);
        s.done = Some(done);
        s.now = Some(now_for);
        s.timeout = Some(timed_out);
        s.park_ns = PARK_NS;
        if to_log > 0 || trace::on() {
            s.note = Some(told);
        }
        // DM_VK_EVENT_GATE=0: the old name of DM_VK_EVENT_WAIT=2
        if waits != 2 {
            s.gate = Some(gate);
        }
        s.gate.is_some()
    };
    say!(
        "GPU waits across NVN queues: {}{}",
        if waits != 0 {
            "a wait parks its queue until its producer is replayed (DM_VK_EVENT_WAIT=0: every wait passes)"
        } else {
            "every wait passes (DM_VK_EVENT_WAIT=0)"
        },
        match (waits, gates) {
            (0, _) => "",
            (_, true) =>
                "; a wait for an event the CPU sets is replayed at once and the GPU waits (DM_VK_EVENT_WAIT=2: parked)",
            _ => "; waits for the CPU park too (DM_VK_EVENT_WAIT=2)",
        }
    );
    waits != 0
}

fn parked() -> bool {
    // SAFETY: the worker's own, on its thread.
    unsafe { pn_sched_queue_parked(scheduler()) }
}

fn submit(node: *mut Node) {
    // SAFETY: as in `parked`; a new node, which the scheduler gives back by `release`.
    unsafe { pn_sched_queue_submit(scheduler(), &raw mut (*node).sub) }
}

/// The parked queues whose waits hold now go on; whether one did.
fn poll() -> bool {
    // SAFETY: as in `parked`.
    unsafe { pn_sched_queue_poll(scheduler()) != 0 }
}

/// Every parked queue goes on with its waits passed.
fn force(why: u32) {
    // SAFETY: as in `parked`.
    unsafe { pn_sched_queue_force_all(scheduler(), why) };
}

/// The lowest fence a park holds back.
fn held_back() -> u64 {
    // SAFETY: as in `parked`.
    unsafe { pn_sched_queue_park_min(scheduler()) }
}

// ---------- Waits the replay asks about (vka_exec.c) ----------

/// The scheduler while the worker replays a submission that can be parked: only its own replays are.
fn replaying() -> Option<*mut PnQueueSched> {
    // SAFETY: the worker's own, on its thread.
    (IS_WORKER.get() && unsafe { !(*scheduler()).cur.is_null() }).then(scheduler)
}

/// Whether the wait at `record`, whose payload is `payload`, holds.
///
/// # Safety
///
/// A wait's record.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_wait_pass(op: u32, payload: *const c_void, record: *const u8) -> c_int {
    let Some(s) = replaying() else { return 1 };
    // SAFETY: the caller's, and the scheduler on its thread.
    let holds = unsafe {
        if op == OP_WAIT_EVENT {
            let w = payload.cast::<PWaitEvent>().read_unaligned();
            w.val == 0 || pn_sched_queue_wait_event(s, w.val as usize, w.mode, w.value)
        } else {
            sync_holds(s, record)
        }
    };
    holds.into()
}

/// A wait for a sync looks at what the sync held when its submission was submitted.
///
/// # Safety
///
/// On the worker's thread, while it replays a submission.
unsafe fn sync_holds(s: *mut PnQueueSched, record: *const u8) -> bool {
    // SAFETY: a node of ours, whose waits nobody writes now.
    unsafe {
        let n = (*s).cur.cast::<Node>();
        let record = pn_nvn_twin_original((*n).twins, record);
        let (waits, count, next) = ((*n).job.ws, (*n).job.nws as usize, (*n).wait);
        let is_it = |&i: &usize| (*waits.add(i)).rec == record;
        let here = Some(next).filter(|i| *i < count && is_it(i));
        let Some(i) = here.or_else(|| (0..count).find(is_it)) else {
            return true; // (a replay outside a worker's job)
        };
        let holds = pn_sched_queue_wait_fence(s, (*waits.add(i)).fence);
        if holds {
            (*n).wait = i + 1;
        }
        holds
    }
}

/// The replay reached a signal of an event.
///
/// # Safety
///
/// `word` is null or an event's.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_event_replayed(word: *mut u32, mode: u32, value: u32) {
    let Some(s) = replaying().filter(|_| !word.is_null()) else {
        return;
    };
    let word = word.expose_provenance();
    // SAFETY: the scheduler on its thread.
    let event = unsafe {
        pn_sched_queue_signal(s, word, mode, value);
        Event {
            kind: trace::SIGNAL,
            queue: (*(*s).cur).serial,
            fence: (*(*s).cur).fence,
            a: mode,
            b: value,
            c: pn_sched_queue_value(s, word),
            word,
            ..Event::default()
        }
    };
    trace::note(event);
}

// ---------- CPU waits ----------

/// The highest fence that CPU threads block on, and how many do.
static WANTED: AtomicU64 = AtomicU64::new(0);
static WAITING: AtomicI32 = AtomicI32::new(0);

/// The fence CPU threads block on, 0 for none.
#[unsafe(no_mangle)]
extern "C" fn vka_worker_cpu_blocked() -> u64 {
    if WAITING.load(SeqCst) > 0 {
        WANTED.load(SeqCst)
    } else {
        0
    }
}

/// A CPU thread blocks on `fence` (`vka_wait_done`) until [`vka_worker_cpu_wait_end`], which takes the answer.
///
/// A park that holds that fence back is released only once the worker is stuck: nothing left to replay, no parked wait that
/// holds, for [`STUCK_NS`]; then the producer is not coming while that thread waits (the GPU would not leave it waiting for work
/// the game has not submitted yet). Released at once, as before 2026-11-10, it ran consumers before producers the worker was
/// about to replay: Ocarina of Time's queues 1 and 5 hand each other events within a frame while its game thread already waits
/// for queue 1's fence, and those frames lost their lighting (issue #98).
#[unsafe(no_mangle)]
extern "C" fn vka_worker_cpu_wait(fence: u64) -> c_int {
    if IS_WORKER.get() || !runs() || EVENT_WAIT.load(Relaxed) == 0 {
        return 0;
    }
    WAITING.fetch_add(1, SeqCst);
    trace::note(Event {
        kind: trace::CPU_WAIT,
        fence,
        a: 1,
        ..Event::default()
    });
    WANTED.fetch_max(fence, SeqCst);
    vka_gate_cpu_wait(fence); // a gate before that fence opens if the GPU waits at it with nothing before it (vka_dev.c)
    kick();
    1
}

#[unsafe(no_mangle)]
extern "C" fn vka_worker_cpu_wait_end(was: c_int) {
    if was == 0 {
        return;
    }
    trace::note(Event {
        kind: trace::CPU_WAIT,
        ..Event::default()
    });
    if WAITING.fetch_sub(1, SeqCst) == 1 {
        WANTED.store(0, SeqCst); // (the last waiter: what it waited for is no longer waited for)
    }
}

/// The parked queues whose waits hold now go on; with nothing to replay, a CPU wait's release once the worker is stuck. `since`:
/// when it became so, 0 for not.
fn step(has_job: bool, since: &mut u64) {
    if !parked() {
        *since = 0;
        return;
    }
    let moved = poll();
    let wanted = vka_worker_cpu_blocked();
    if moved || has_job || !parked() || wanted == 0 || wanted < held_back() {
        *since = 0;
    } else if *since == 0 {
        *since = now();
    } else if now() - *since >= STUCK_NS {
        force(PN_QUEUE_WHY_CPU_WAIT);
        *since = 0;
    }
}

// ---------- The worker ----------

/// Core placement experiments (live, CPU masks as decimal numbers, 0 = leave as is: 192 = cpus 6-7), read at each job:
/// `DM_VK_AFF_REPLAY` for this thread, `DM_VK_AFF_ALL` for every thread of the process.
#[derive(Default)]
struct Cores {
    replay: u32,
    all: u32,
}

impl Cores {
    fn follow(&mut self) {
        let Some(l) = live() else { return };
        let (replay, all) = (l.aff_replay.load(Relaxed), l.aff_all.load(Relaxed));
        if all != self.all {
            self.all = all;
            if all != 0 {
                let threads = std::fs::read_dir("/proc/self/task");
                let ids = threads.into_iter().flatten().flatten();
                let ids = ids.filter_map(|t| t.file_name().to_str()?.parse().ok());
                let n = ids.map(|id| pin(id, all)).count();
                say!("DM_VK_AFF_ALL={all:#x}: {n} threads");
            }
        }
        if replay != self.replay {
            self.replay = replay;
            if replay != 0 {
                pin(0, replay);
                say!("DM_VK_AFF_REPLAY={replay:#x}");
            }
        }
    }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
fn pin(thread: libc::pid_t, cores: u32) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    // SAFETY: a set of cores is bits, and this one is ours.
    let r = unsafe {
        let mut set: libc::cpu_set_t = zeroed();
        for core in (0..32).filter(|c| cores >> c & 1 != 0) {
            libc::CPU_SET(core, &mut set);
        }
        libc::sched_setaffinity(thread, size_of_val(&set), &set)
    };
    if r != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error();
        if SAID.fetch_add(1, Relaxed) < 4 {
            red!(
                "sched_setaffinity({thread}, {cores:#x}): errno {}",
                errno.unwrap_or(0)
            );
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn pin(_: libc::pid_t, _: u32) {}

/// The scheduler's counts that only rise, and the gates'.
#[derive(Clone, Copy, Default)]
struct Counts {
    parks: u64,
    whole: u64,
    releases: u64,
    forced: [u64; PN_QUEUE_WHYS],
    gates: u64,
    /// By a signal queued this frame, in an earlier frame, by memory.
    passes: [u64; 3],
    /// Opened by their word, by a CPU wait, by their time.
    opened: [u64; 3],
    gate_ns: u64,
    /// Of the texture pool's table: slots written, and those that changed the view a slot held.
    slots: [u64; 2],
}

impl Counts {
    fn now() -> Self {
        // SAFETY: the worker's own, on its thread; room for each answer.
        unsafe {
            let s = scheduler();
            let mut c = Counts {
                parks: (*s).n_park,
                whole: (*s).n_whole,
                releases: (*s).n_release,
                forced: (*s).n_force,
                gates: (*s).n_gate,
                passes: [(*s).n_pass_queued, (*s).n_pass_old, (*s).n_pass_mem],
                ..Counts::default()
            };
            let [word, cpu, time] = &mut c.opened;
            vka_gate_stats(word, cpu, time, &mut c.gate_ns);
            c
        }
    }

    /// What was counted since the last line, which comes with the worker's.
    fn lines(&mut self, ticket: u64) {
        let was = std::mem::replace(self, Counts::now());
        let c = self;
        c.slots = was.slots;
        let forced: [u64; PN_QUEUE_WHYS] = std::array::from_fn(|i| c.forced[i] - was.forced[i]);
        let (parks, gates) = (c.parks - was.parks, c.gates - was.gates);
        if parks + gates + forced.iter().sum::<u64>() == 0 {
            return;
        }
        let why = NAMES_OF_WHY.iter().zip(forced).filter(|(_, n)| *n != 0);
        let mut by: String = why.map(|(name, n)| format!(", {name} {n}")).collect();
        if by.is_empty() {
            by = " nothing".into();
        }
        let [queued, old, memory]: [u64; 3] = std::array::from_fn(|i| c.passes[i] - was.passes[i]);
        // SAFETY: as in `now`.
        let peak = unsafe { (*scheduler()).events.peak };
        say!(
            "GPU waits up to present {ticket}: {parks} parked ({} whole, before any of the submission), {} went on after their producer; released early by{by}; {} held when first asked ({queued} by a signal queued this frame, {old} by one queued in an earlier frame, {memory} by memory); event words in flight at most {peak}",
            c.whole - was.whole,
            c.releases - was.releases,
            queued + old + memory
        );
        let [written, changed] = &mut c.slots;
        // SAFETY: room for both.
        unsafe { pn_vkb_pool_slot_counts(written, changed) };
        say!(
            "texture pool table up to present {ticket}: {} slots written, {} of them changed the view a slot held (each a write under parts that may read it)",
            c.slots[0] - was.slots[0],
            c.slots[1] - was.slots[1]
        );
        if gates != 0 {
            let opened: [u64; 3] = std::array::from_fn(|i| c.opened[i] - was.opened[i]);
            let waited = match opened.iter().sum::<u64>() {
                0 => 0.0,
                n => (c.gate_ns - was.gate_ns) as f64 / 1e6 / n as f64,
            };
            let [word, cpu, time] = opened;
            say!(
                "GPU waits for the CPU up to present {ticket}: {gates} gated (the replay went on, the GPU waited {waited:.2} ms each); opened by their event {word}, by a CPU wait {cpu}, by their time {time}"
            );
        }
    }
}

fn work() {
    // SAFETY: a name.
    unsafe { vka_fp_host(c"vk-replay".as_ptr()) };
    IS_WORKER.set(true);
    let parks = open();
    let (mut spent, mut counts) = (Spent::default(), Counts::default());
    let (mut cores, mut stuck) = (Cores::default(), 0);
    loop {
        let t0 = now();
        let job = next(parks);
        let t1 = now();
        let submits = matches!(job, Some(Job::Submit(_)));
        let cpu = || clock(libc::CLOCK_THREAD_CPUTIME_ID);
        let cpu_began = if submits { cpu() } else { 0 };
        spent.idle += t1 - t0;
        if parks {
            step(job.is_some(), &mut stuck);
        }
        let Some(job) = job else { continue };
        cores.follow();
        let shown = match &job {
            Job::Present(p) => Some(p.ticket),
            _ => None,
        };
        replay(job, parks);
        let took = now() - t1;
        spent.busy += took;
        if submits {
            SUBMISSIONS_NS.fetch_add(took, Relaxed);
            SUBMISSIONS_CPU_NS.fetch_add(cpu() - cpu_began, Relaxed);
        }
        if let Some(ticket) = shown.filter(|t| t % 300 == 0) {
            spent.line(ticket);
            if parks {
                counts.lines(ticket);
            }
        }
        let mut q = lock(&QUEUE);
        q.left -= 1;
        q.presents -= usize::from(shown.is_some());
        drop(q);
        CHANGED.notify_all();
    }
}

fn replay(job: Job, parks: bool) {
    // A park still open is released before what may not overtake it
    let release = |why| {
        if parks {
            force(why);
        }
    };
    match job {
        Job::Submit(s) if parks => {
            let (queue, fence) = (s.queue, s.fence);
            let Some(n) = node(queue, s.frame, s.lower_left, s.job) else {
                return;
            };
            // SAFETY: new, and ours until it is submitted.
            let first = unsafe {
                (*n).sub.fence = fence;
                &(*n).job
            };
            trace::note(Event {
                kind: trace::SUBMISSION,
                queue,
                fence,
                x: s.frame,
                a: first.w0kind as u32,
                b: first.w0mode,
                c: first.w0value,
                word: first.w0word,
                ..Event::default()
            });
            submit(n);
            poll();
        }
        Job::Submit(s) => replay_whole(s),
        Job::Wait {
            queue,
            fence,
            frame,
        } if parks => {
            let Some(n) = node(queue, frame, 0, PnNvnJob::default()) else {
                return;
            };
            // SAFETY: as above.
            unsafe { (*n).sub.wait_fence = fence };
            trace::note(Event {
                kind: trace::SUBMISSION,
                queue,
                x: frame,
                a: 3,
                ..Event::default()
            });
            submit(n);
        }
        Job::Wait { .. } => {}
        Job::Present(p) => {
            // Presented after every submission before it was handed to the queue and signalled (vka_present_fill waits for the last
            // value signalled): the frame holds the work the game submitted before the present
            release(PN_QUEUE_WHY_PRESENT);
            trace::note(Event {
                kind: trace::PRESENT,
                x: p.ticket,
                ..Event::default()
            });
            let crop = p.crop.as_ref().map_or(null(), |c| c.as_ptr());
            // SAFETY: the game's texture as it was, and its image, which is let go of there.
            unsafe { vka_present_fill(p.ticket, &p.texture, p.period, crop, p.pin) };
        }
        Job::ForgetQueue(queue) => {
            release(PN_QUEUE_WHY_FORGET);
            vka_rp_queue_forget(queue);
        }
        Job::ForgetProgram { program, serial } => {
            release(PN_QUEUE_WHY_PROG);
            // SAFETY: only its address is used: the game may have given its memory back.
            unsafe { vka_rp_prog_forget(program, serial) };
        }
    }
}

/// With `DM_VK_EVENT_WAIT=0`: every wait passes.
fn replay_whole(mut s: Submission) {
    vka_rp_queue_activate(s.queue);
    vka_rp_set_queue_origin(s.lower_left);
    let (job, mut records) = (&mut s.job, 0);
    // SAFETY: the job's handles, which the game keeps until it is replayed; the count outlives its use.
    unsafe {
        pn_vkb_gp_sub_frame(s.frame);
        vka_exec_sub_frame(s.frame);
        vka_rp_sub_begin(s.fence); // (the reserved fence before any commands are recorded)
        let compared = job.nh != 0 && compare(s.queue, s.fence, job, null_mut());
        if compared {
            vka_rg_enter(s.fence, &mut records);
        }
        for i in 0..job.nh as usize {
            vka_rp_exec(*job.h.add(i), s.fence);
        }
        if compared {
            vka_rg_commit(0);
        }
        vka_rp_sub_commit(s.fence);
        if compared {
            vka_rg_leave(0);
        }
        pn_nvn_job_release(job);
    }
}

// ---------- The calls of the host's submit (rt-nvn host/submit.rs nvnQueueSubmitCommands) and present ----------

/// The submission being gathered on the game's thread (the host submits under its own lock: one at a time).
struct Gathered {
    job: PnNvnJob,
    open: bool,
    queue: u64,
    lower_left: c_int,
}
// SAFETY: the job's handles are its own.
unsafe impl Send for Gathered {}

static GATHERED: Mutex<Gathered> = Mutex::new(Gathered {
    // SAFETY: numbers, flags and null pointers.
    job: unsafe { zeroed() },
    open: false,
    queue: 0,
    lower_left: 0,
});

/// Replays on the game's thread (`DM_VK_WORKER=0`, or no worker thread): with the host's FPCR (`vka_fpenv.h`) for the recording and
/// what the driver compiles meanwhile, and the game's put back before the call returns to it.
fn inline<R>(f: impl FnOnce() -> R) -> R {
    // SAFETY: no name.
    let _was = unsafe { vka_fp_host(null()) };
    let r = f();
    #[cfg(target_arch = "aarch64")]
    // SAFETY: the value the game's thread had; written only where it changed, as a write is slow.
    unsafe {
        let is: u64;
        std::arch::asm!("mrs {}, fpcr", out(reg) is);
        if is != _was {
            std::arch::asm!("msr fpcr, {}", in(reg) _was);
        }
    }
    r
}

#[unsafe(no_mangle)]
extern "C" fn gpb_queue_activate(queue: u64) {
    if up() {
        lock(&GATHERED).queue = queue;
    } else {
        inline(|| vka_rp_queue_activate(queue));
    }
}

#[unsafe(no_mangle)]
extern "C" fn gpb_set_queue_origin_lower_left(on: c_int) {
    if up() {
        lock(&GATHERED).lower_left = (on != 0).into();
    } else {
        vka_rp_set_queue_origin(on);
    }
}

#[unsafe(no_mangle)]
extern "C" fn gpb_queue_forget(queue: u64) {
    if up() {
        push(Job::ForgetQueue(queue));
    } else {
        inline(|| vka_rp_queue_forget(queue));
    }
}

/// # Safety
///
/// `program` is being finalized.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_prog_forget(program: *const PnNvnProgram, serial: u64) {
    if up() {
        push(Job::ForgetProgram { program, serial });
    } else {
        // SAFETY: the caller's.
        inline(|| unsafe { vka_rp_prog_forget(program, serial) });
    }
}

#[unsafe(no_mangle)]
extern "C" fn gpb_sub_begin() {
    if up() {
        lock(&GATHERED).open = true;
    } else {
        inline(|| vka_rp_sub_begin(0)); // (inline reserves at commit)
    }
}

/// # Safety
///
/// `handle` is null or a command handle, whose records stay until the submission's fence is done.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_exec(handle: *const u8) {
    let mut g = lock(&GATHERED);
    if !g.open {
        drop(g);
        // SAFETY: the caller's.
        inline(|| unsafe { vka_rp_exec(handle, 0) });
    } else if !handle.is_null() {
        // SAFETY: a job being gathered.
        unsafe { pn_nvn_job_handle(&mut g.job, handle) };
    }
}

#[unsafe(no_mangle)]
extern "C" fn gpb_sub_commit() -> u64 {
    let (mut job, queue, lower_left) = {
        let mut g = lock(&GATHERED);
        if !take(&mut g.open) {
            drop(g);
            return inline(|| vka_rp_sub_commit(0));
        }
        (take(&mut g.job), g.queue, g.lower_left)
    };
    leave_out_bad(&mut job);
    // SAFETY: a whole job of handles that name records, ours until it is pushed.
    unsafe {
        if !has_store() || !pn_nvn_job_prepare(&mut job, no_record, pn_nvn_rec_waits()) {
            pn_nvn_job_release(&mut job);
            red!("replay submission storage exhausted before reserving its fence");
            no_memory(c"replay submission storage");
            return vka_fence_last();
        }
    }
    let frame = vka_frame();
    let fence = vka_fence_next();
    // SAFETY: as above.
    unsafe { pn_nvn_job_publish(&mut job, fence) };
    push(Job::Submit(Submission {
        queue,
        lower_left,
        fence,
        frame,
        job,
    }));
    fence
}

fn no_memory(what: &CStr) {
    // SAFETY: a string.
    unsafe { vka_gpu_stuck(OUT_OF_HOST_MEMORY, what.as_ptr()) };
}

/// A handle that names no record is left out, not read (`exec/cmdhandle.rs`).
fn leave_out_bad(job: &mut PnNvnJob) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let n = job.nh;
    let (mut bad, mut first, mut it) = (0, 0, null());
    // SAFETY: the job's handles, and room for the answers.
    job.nh = unsafe { pn_vkb_cmd_keep(job.h, n, dm_guest_unmapped, &mut bad, &mut first, &mut it) };
    if bad != 0 && SAID.fetch_add(1, Relaxed) < repeats() {
        red!(
            "submit: command handle {first} of {n} is {it:p}, which names no record: left out ({bad} of this submission)"
        );
    }
}

/// How often a line for a failure comes that is said once (`DM_VK_RED_REPEAT`).
fn repeats() -> c_int {
    #[cfg(target_os = "android")]
    {
        unsafe extern "C" {
            safe fn vka_rt_red_repeat() -> c_int;
        }
        vka_rt_red_repeat()
    }
    #[cfg(not(target_os = "android"))]
    1
}

/// `nvnQueueWaitSync` on a fenced sync (`rt-nvn` `host/syncs.rs`): the queue's later work waits for that fence's submission.
#[unsafe(no_mangle)]
extern "C" fn gpb_queue_wait_fence(queue: u64, fence: u64) {
    if fence == 0 || !up() {
        return; // (inline: in submission order, which already has the fence's submission before it)
    }
    if !has_store() {
        return no_memory(c"replay wait storage");
    }
    push(Job::Wait {
        queue,
        fence,
        frame: vka_frame(),
    });
}

/// `nvnEventSignal` wrote an event word on the CPU: a queue parked on it looks again, and a gate on the word opens now, from this
/// thread.
#[unsafe(no_mangle)]
extern "C" fn gpb_event_cpu_signal() {
    if runs() {
        vka_gate_poll();
        kick();
    }
}

/// # Safety
///
/// A texture, and null or 4 numbers.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_present(t: *const PnNvnTexture, period: f64, crop: *const c_int) -> u64 {
    if !up() {
        // SAFETY: the caller's.
        return inline(|| unsafe { vka_present_inline(t, period, crop) });
    }
    let ticket = vka_present_reserve();
    let pins = live().is_none_or(|l| l.present_by_storage.load(Relaxed));
    // SAFETY: the caller's.
    let (texture, crop, pin) = unsafe {
        let pin = if pins {
            vka_tex_acquire_tex(t)
        } else {
            null_mut()
        };
        (*t, crop.cast::<[c_int; 4]>().as_ref().copied(), pin)
    };
    push(Job::Present(Box::new(Present {
        ticket,
        texture,
        period,
        crop,
        pin,
    })));
    ticket
}
