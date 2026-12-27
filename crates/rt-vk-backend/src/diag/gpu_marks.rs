// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on igawa6's C implementation in engine/gfx/vk_android/vka_gprof.c.
//! `DM_VK_GPUPROF=n` (live): one frame in every `n` gets a GPU timestamp after each full barrier the replay records and at the
//! start of each submission and of each part of one. The report is [`super::gpu_profile`]'s.
//!
//! Every full barrier waits for all earlier work, so the time between two timestamps is the GPU time of what was recorded
//! between them: one render pass, or the clears, copies or uploads of one operation. Each step also names what ran in it
//! ([`pn_vkb_gp_recorded`]); every dispatch ends in a full barrier and is a step of its own. The frame is reported once its
//! last submission is done. It costs a stall per profiled frame, and one read of the switches per submission when off.
//!
//! `DM_VK_GPUPROF_SPLIT=n` (live, 0 = off): in the profiled frame only, a render pass is ended after every `n` draws
//! (`vka_exec.c` `chunk_check`) and the next draw opens it again over the same targets (loadOp LOAD), so each step holds `n`
//! draws. A pass cannot be timed inside on a tiler, whose draws run bin by bin, so this is the split by draw. Each one adds the
//! pass's load and store, and on a tiler a binning pass, to its step: the profiled frame then costs far more than the others
//! (thousands of passes), and its relative split is what counts.
//!
//! `DM_NVN_OVERLAP_STATS` and `DM_NVN_TAIL_RELEASE` have frames timed the same way, for which nothing is logged here.
//!
//! The replay thread records and reports. Other threads only ask [`pn_vkb_gp_active`] and whether a command buffer is the
//! profiled one.

use super::gpu_profile::{
    PN_VKB_GP_BARRIER, PN_VKB_GP_COMMIT, PN_VKB_GP_DESC, PN_VKB_GP_PART, PN_VKB_GP_SUBMISSION,
    PnVkbGpFrame, PnVkbGpMark, pn_vkb_gp_report,
};
use super::overlap::{pn_vkb_overlap_span, pn_vkb_overlap_stamp, pn_vkb_overlap_times};
use super::replay::PnVkbGpStep;
use super::{PN_VKB_DIAG_ACCESS, on};
use crate::exec::PnVkbExecHost;
use crate::exec::vk::{Handle, QueryPoolInfo, RESULT_64, STAGE_BOTTOM};
use crate::texture::PnVkbFn;
use rt_config::{PN_DBG_GPUPROF, PN_DBG_GPUPROF_LIST, PnLiveControls};
use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::mem::{transmute, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering::Relaxed};

/// Timestamps of a profile: room for `DM_VK_GPUPROF_SPLIT=1` over a frame of about 4,000 draws.
const MARKS: usize = 8192;

/// Marks are taken: the replay tests it before it calls anything here for a draw, a pass or a barrier.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)] // the C name
pub static mut pn_vkb_gp_active: c_int = 0;

fn active() -> &'static AtomicI32 {
    // SAFETY: an aligned integer that stays; the replay reads it as one word.
    unsafe { AtomicI32::from_ptr(&raw mut pn_vkb_gp_active) }
}

/// The command buffer marks go into, null = none.
static RECORDED: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

/// A static that no lock guards.
struct Plain<T>(UnsafeCell<T>);

// SAFETY: the replay thread's alone.
unsafe impl<T> Sync for Plain<T> {}

// SAFETY (all three): integers and pointers, for which all zero is a value; in one static with the rest they would fill
// the library's data.
static AT: Plain<[PnVkbGpMark; MARKS]> = Plain(UnsafeCell::new(unsafe { zeroed() }));
static TIMES: Plain<[u64; MARKS]> = Plain(UnsafeCell::new([0; MARKS]));
static PROFILE: Plain<Profile> = Plain(UnsafeCell::new(Profile {
    replay: None,
    queries: None,
    asked: false,
    state: State::Idle,
    n: 0,
    frame: 0,
    last_frame: 0,
    fence: 0,
    sub_frame: None,
    split: 0,
    span: 0,
    quiet: false,
    pass: [0; PN_VKB_GP_DESC],
    pass_new: false,
    step: unsafe { zeroed() },
}));

/// What the profile needs of the replay.
struct Replay {
    host: &'static PnVkbExecHost,
    device: Handle,
    proc_addr: PnVkbFn,
    /// `VkPhysicalDeviceLimits::timestampPeriod`.
    period: f32,
    debug_flags: unsafe extern "C" fn() -> u64,
    draws: DrawStats,
    /// The render passes so far.
    passes: *const u64,
    counts: ExecCounts,
    done: unsafe extern "C" fn() -> u64,
    enc_sync: unsafe extern "C" fn(),
}

type DrawStats = unsafe extern "C" fn(*mut u64, *mut u64, *mut u64, *mut u64);
type ExecCounts = unsafe extern "C" fn(*mut u64, *mut u64, *mut u64);

impl Replay {
    fn debug(&self, flag: u64) -> bool {
        // SAFETY: a plain query.
        unsafe { (self.debug_flags)() & flag != 0 }
    }

    fn live(&self) -> Option<&PnLiveControls> {
        // SAFETY: null or the process's controls, which are atomics.
        unsafe { (self.host.live)().as_ref() }
    }

    fn done(&self) -> u64 {
        // SAFETY: a plain query.
        unsafe { (self.done)() }
    }
}

/// The query pool and the driver's own functions: the marks do not go through the encoder.
#[derive(Clone, Copy)]
struct Queries {
    pool: u64,
    tick_ns: f64,
    write: Write,
    reset: Reset,
    results: Results,
}

type Write = unsafe extern "C" fn(Handle, u32, u64, u32);
type Reset = unsafe extern "C" fn(Handle, u64, u32, u32);
type Results = unsafe extern "C" fn(Handle, u64, u32, u32, usize, *mut c_void, u64, u32) -> i32;

impl Queries {
    /// # Safety
    /// The device and its function are what they are named after.
    unsafe fn make(r: &Replay) -> Option<Self> {
        type Get = unsafe extern "C" fn(Handle, *const c_char) -> PnVkbFn;
        type Create =
            unsafe extern "C" fn(Handle, *const QueryPoolInfo, *const c_void, *mut u64) -> i32;
        // SAFETY: each function has the type Vulkan gives its name, and `Option` of a function pointer keeps its layout.
        unsafe {
            let get = transmute::<PnVkbFn, Option<Get>>(r.proc_addr)?;
            let get = |name: &CStr| get(r.device, name.as_ptr());
            let write = transmute::<PnVkbFn, Option<Write>>(get(c"vkCmdWriteTimestamp"));
            let reset = transmute::<PnVkbFn, Option<Reset>>(get(c"vkCmdResetQueryPool"));
            let results = transmute::<PnVkbFn, Option<Results>>(get(c"vkGetQueryPoolResults"));
            let create = transmute::<PnVkbFn, Option<Create>>(get(c"vkCreateQueryPool"));
            let (write, reset, results, create) = (write?, reset?, results?, create?);
            let info = QueryPoolInfo {
                kind: QueryPoolInfo::TIMESTAMP,
                count: MARKS as u32,
                ..Default::default()
            };
            let mut pool = 0;
            if create(r.device, &info, null(), &mut pool) != 0 || r.period <= 0.0 {
                return None;
            }
            Some(Self {
                pool,
                tick_ns: r.period.into(),
                write,
                reset,
                results,
            })
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    /// The profiled frame is being recorded.
    Recording,
    /// It waits for its last fence.
    Waiting,
}

struct Profile {
    replay: Option<Replay>,
    /// Made at the first profile; `asked`: that was tried.
    queries: Option<Queries>,
    asked: bool,
    state: State,
    /// The marks taken.
    n: usize,
    frame: u64,
    last_frame: u64,
    fence: u64,
    /// The game frame of the submission replayed next, where the replay worker says it.
    sub_frame: Option<u64>,
    /// `DM_VK_GPUPROF_SPLIT` of the profiled frame.
    split: c_int,
    /// The frames timed in one go: 1, or as many as the overlap statistics or the tail release ask for ...
    span: u32,
    /// ... for which nothing is logged here.
    quiet: bool,
    /// The last pass opened, taken by the next mark.
    pass: [c_char; PN_VKB_GP_DESC],
    pass_new: bool,
    /// What the open step recorded so far.
    step: PnVkbGpStep,
}

/// The profile.
///
/// # Safety
/// On the replay's thread, one at a time: what the profile calls does not come back here.
unsafe fn profile() -> &'static mut Profile {
    // SAFETY: as documented.
    unsafe { &mut *PROFILE.0.get() }
}

impl Profile {
    /// # Safety
    /// On the replay's thread, `cb` is being recorded; `file` stays.
    unsafe fn mark(&mut self, cb: Handle, kind: c_int, file: *const c_char, line: c_int) {
        let (Some(r), Some(q)) = (&self.replay, &self.queries) else {
            return;
        };
        if self.n >= MARKS {
            return;
        }
        let i = self.n as u32;
        // SAFETY: the replay thread's mark `n`, which there is; the replay's functions fill what they are given.
        unsafe {
            let m = &mut (*AT.0.get())[self.n];
            m.file = file;
            m.line = line;
            m.kind = kind;
            let mut unused = [0; 5];
            let [skipped, dispatches, pipelines, subs, rec] = &mut unused;
            (r.draws)(&mut m.draws, skipped, dispatches, pipelines);
            m.passes = *r.passes;
            (r.counts)(&mut m.ops, subs, rec);
            if self.pass_new {
                m.desc = self.pass;
                self.pass_new = false;
            } else {
                m.desc[0] = 0;
            }
            m.w = std::mem::take(&mut self.step);
            (r.enc_sync)();
            (q.write)(cb, STAGE_BOTTOM, q.pool, i);
        }
        if on(PN_VKB_DIAG_ACCESS) {
            pn_vkb_overlap_stamp(i, kind as u32);
        }
        self.n += 1;
    }

    /// Reports the profiled frame if its last submission is done.
    ///
    /// # Safety
    /// On the replay's thread, while that is waited for.
    unsafe fn report_done(&mut self) {
        let (Some(r), Some(q)) = (&self.replay, &self.queries) else {
            return;
        };
        if r.done() < self.fence {
            return;
        }
        self.state = State::Idle;
        let times = TIMES.0.get();
        // SAFETY: the pool and the replay thread's memory for its results.
        let not_ready = unsafe {
            (q.results)(
                r.device,
                q.pool,
                0,
                self.n as u32,
                size_of::<[u64; MARKS]>(),
                times.cast(),
                8,
                RESULT_64,
            )
        };
        if not_ready != 0 {
            let line = format!("gpu prof: frame {}: results not ready", self.frame);
            // SAFETY: a NUL-terminated text that outlives the call.
            unsafe { (r.host.log)(CString::new(line).unwrap_or_default().as_ptr()) };
            return;
        }
        if on(PN_VKB_DIAG_ACCESS) {
            // SAFETY: the `n` results.
            unsafe { pn_vkb_overlap_times(times.cast(), self.n, q.tick_ns) };
        }
        if self.quiet {
            return;
        }
        let list =
            r.debug(PN_DBG_GPUPROF_LIST) && r.live().is_some_and(|l| l.gpuprof_list.load(Relaxed));
        let f = PnVkbGpFrame {
            frame: self.frame,
            tick_ns: q.tick_ns,
            split: self.split,
            list,
        };
        // SAFETY: the `n` marks and their results.
        unsafe {
            pn_vkb_gp_report(
                &f,
                AT.0.get().cast(),
                times.cast(),
                self.n,
                Some(r.host.log),
            )
        };
    }

    /// Begins the profile of `frame` if one is due.
    ///
    /// # Safety
    /// As [`pn_vkb_gp_sub_begin`].
    unsafe fn arm(&mut self, cb: Handle, frame: u64) {
        let Some(r) = &self.replay else {
            return;
        };
        let every = if r.debug(PN_DBG_GPUPROF) {
            r.live().map_or(0, |l| l.gpuprof_every.load(Relaxed))
        } else {
            0
        };
        let span = if on(PN_VKB_DIAG_ACCESS) {
            pn_vkb_overlap_span(frame)
        } else {
            0
        };
        self.quiet = span != 0;
        self.span = span.max(1);
        let early = self.last_frame != 0 && frame < self.last_frame.wrapping_add(every as u64);
        if !self.quiet && (every <= 0 || frame == self.frame || early) {
            return;
        }
        if !self.asked {
            self.asked = true;
            // SAFETY: the replay's device.
            self.queries = unsafe { Queries::make(r) };
            if self.queries.is_none() {
                // SAFETY: a text that stays.
                unsafe { (r.host.red)(c"gpu prof: no timestamp query pool".as_ptr()) };
            }
        }
        let Some(q) = &self.queries else {
            return;
        };
        self.state = State::Recording;
        (self.frame, self.last_frame) = (frame, frame);
        self.n = 0;
        active().store(1, Relaxed);
        self.pass_new = false;
        self.step = PnVkbGpStep::default();
        self.split = if self.quiet {
            0
        } else {
            r.live().map_or(0, |l| l.gpuprof_split.load(Relaxed)).max(0)
        };
        // SAFETY: the pool, reset in a command buffer outside a pass.
        unsafe { (q.reset)(cb, q.pool, 0, MARKS as u32) };
    }
}

/// Hands over what the profile needs of the replay beside what [`crate::exec`] has: after the device, before the first
/// submission that has one. The first call counts.
///
/// # Safety
/// The functions and the counter `passes` are the replay's and stay.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_install(
    period: f32,
    debug_flags: unsafe extern "C" fn() -> u64,
    draws: unsafe extern "C" fn(
        draws: *mut u64,
        skipped: *mut u64,
        dispatches: *mut u64,
        pipelines: *mut u64,
    ),
    passes: *const u64,
    counts: unsafe extern "C" fn(ops: *mut u64, subs: *mut u64, rec_ns: *mut u64),
    done: unsafe extern "C" fn() -> u64,
    enc_sync: unsafe extern "C" fn(),
) {
    // SAFETY: the replay's thread.
    let p = unsafe { profile() };
    if let (None, Some(host), Some((device, proc_addr))) =
        (&p.replay, crate::exec::host(), crate::exec::proc_addr())
    {
        p.replay = Some(Replay {
            host,
            device,
            proc_addr,
            period,
            debug_flags,
            draws,
            passes,
            counts,
            done,
            enc_sync,
        });
    }
}

/// The replay worker: the game frame of the submission it replays next.
///
/// # Safety
/// On the replay's thread, as all that follow but [`pn_vkb_gp_mark`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_sub_frame(frame: u64) {
    // SAFETY: as documented.
    unsafe { profile().sub_frame = Some(frame) };
}

/// A submission begins, its command buffer has begun: reports a profile that is done, and begins one at a new frame. Returns
/// after how many draws a pass is split (`DM_VK_GPUPROF_SPLIT`), 0 when the frame is not profiled.
///
/// # Safety
/// As [`pn_vkb_gp_sub_frame`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_sub_begin(cmd: *mut c_void, frame: u64) -> c_int {
    // SAFETY: as documented; the names stay.
    unsafe {
        let p = profile();
        let frame = p.sub_frame.unwrap_or(frame);
        if p.state == State::Waiting {
            p.report_done();
        }
        if p.state == State::Recording && frame.wrapping_sub(p.frame) >= p.span.into() {
            p.state = State::Waiting;
            active().store(0, Relaxed);
            RECORDED.store(null_mut(), Relaxed);
        }
        if p.state == State::Waiting {
            p.report_done();
        }
        if p.state == State::Idle {
            p.arm(cmd, frame);
        }
        if p.state != State::Recording {
            return 0;
        }
        RECORDED.store(cmd, Relaxed);
        p.mark(cmd, PN_VKB_GP_SUBMISSION, c"submission".as_ptr(), 0);
        p.split
    }
}

/// The submission goes on in another command buffer.
///
/// # Safety
/// As [`pn_vkb_gp_sub_frame`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_part(cmd: *mut c_void) {
    if active().load(Relaxed) != 0 {
        RECORDED.store(cmd, Relaxed);
        // SAFETY: as documented; the name stays.
        unsafe { profile().mark(cmd, PN_VKB_GP_PART, c"part".as_ptr(), 0) };
    }
}

/// The submission ends, `fence` is its own.
///
/// # Safety
/// As [`pn_vkb_gp_sub_frame`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_commit(cmd: *mut c_void, fence: u64) {
    // SAFETY: as documented; the name stays.
    unsafe {
        let p = profile();
        if p.state == State::Recording && cmd == RECORDED.load(Relaxed) {
            p.mark(cmd, PN_VKB_GP_COMMIT, c"commit".as_ptr(), 0);
            p.fence = fence;
        }
    }
}

/// A full barrier was recorded into `cmd`, at `line` of `file`: a step ends. Any thread may say so of a command buffer of its
/// own.
///
/// # Safety
/// The profiled command buffer on the replay's thread only; `file` stays.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_mark(cmd: *mut c_void, file: *const c_char, line: c_int) {
    if cmd == RECORDED.load(Relaxed) {
        // SAFETY: as documented.
        unsafe { profile().mark(cmd, PN_VKB_GP_BARRIER, file, line) };
    }
}

/// A pass begins: what it is, for the step it ends.
///
/// # Safety
/// As [`pn_vkb_gp_sub_frame`]; `desc` is a string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_pass(desc: *const c_char) {
    if active().load(Relaxed) == 0 {
        return;
    }
    // SAFETY: as documented.
    let (p, desc) = unsafe { (profile(), CStr::from_ptr(desc)) };
    p.pass = [0; PN_VKB_GP_DESC];
    let room = PN_VKB_GP_DESC - 1;
    for (to, from) in p.pass[..room].iter_mut().zip(desc.to_bytes()) {
        *to = *from as c_char;
    }
    p.pass_new = true;
}

/// A draw (`k` 'v', or 'm' for a mesh draw) or dispatch ('c') of `work` vertices or workgroups is recorded in the open step.
///
/// # Safety
/// As [`pn_vkb_gp_sub_frame`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_recorded(k: c_char, key: u64, pkey: u64, work: u64) {
    if active().load(Relaxed) != 0 {
        // SAFETY: as documented.
        unsafe { profile().step.note(k as u8, key, pkey, work) };
    }
}
