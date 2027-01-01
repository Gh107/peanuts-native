// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Render conditions: `SetRenderEnableConditional` compares the 64-bit counters at an address and 16 bytes behind it, and the
//! draws after it are made or not.
//!
//! The replay decides on the CPU when it records, by the last report to each address until it is written: a timestamp in flight
//! reads 0, a counted query in flight and a counter written as a constant are unknown, and what is unknown draws. Any other
//! counter is read from memory, which is early where GPU work ahead of the condition writes it. With `DM_VK_RC_GPU=1` (restart,
//! `VK_EXT_conditional_rendering`) such a counter is left to the GPU: a pass at the condition's place in the queue compares, and
//! the block's draws and dispatches are recorded under its predicate ([`super::predicate`]). Clears of images and a pass's load
//! operations go by the CPU's answer all the same. See rendering.md, Conditional rendering and queries.
//!
//! `DM_VK_RC_LOG=<lines>`: each counter reset and report, each condition with what is known of its two counters, and what the
//! block it opened did.

use super::copies::{Address, Scale, copying};
use super::vk::Handle;
use super::{PnVkbExecHost, clears, completion};
use crate::diag::{
    self, PN_VKB_BARRIER_GMEM, PN_VKB_DIAG_ACCESS, PN_VKB_TIMESTAMP, PN_VKB_TIMESTAMP_TOP,
    PnVkbEffect, pn_vkb_overlap_mark, pn_vkb_rc_last, pn_vkb_rc_report,
};
use crate::effects::{
    PN_VKB_RC_CONSTANT, PN_VKB_RC_COUNTED, PN_VKB_RC_TIMESTAMP, PnVkbOqReport, PnVkbRcEntry,
    find_rc_pair, pn_vkb_rc_done, pn_vkb_rc_find,
};
use rt_ir::objects::PnNvnTexture;
use rt_ir::*;
use rt_rendergraph::PN_RG_END_QUERY;
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed,
};
use std::sync::{Mutex, OnceLock, PoisonError};

/// For the predicate pass (`VKA_RCF_*`): drawn if the counters are not equal, and which of them it reads from memory.
pub const PN_VKB_PREDICATE_NOT_EQUAL: u32 = 1;
pub const PN_VKB_PREDICATE_READS_A: u32 = 2;
pub const PN_VKB_PREDICATE_READS_B: u32 = 4;

/// A queue's render condition, zeros = there is none.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbCondition {
    /// The block is not drawn, as the CPU sees it. What only the CPU can leave out goes by it also where the GPU decides.
    pub skip: bool,
    /// The GPU decides.
    pub gpu: bool,
    /// `PN_VKB_PREDICATE_*`.
    pub flags: u32,
    /// Where the predicate is in its buffer, made in submission `sub` (0 = not yet).
    pub word: u32,
    pub sub: u64,
    /// The device addresses of the counters it reads, and the values of the others.
    pub memory: [u64; 2],
    pub known: [u64; 2],
}

/// What a condition needs of the replay beside the clears' and the copies' callbacks.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbConditionHost {
    /// The number of the submission recorded last, and whether it still is being recorded.
    pub submission: unsafe extern "C" fn() -> u64,
    pub recording: unsafe extern "C" fn() -> c_int,
    /// The last fence that has passed.
    pub done: unsafe extern "C" fn() -> u64,
    /// Whether the 8 bytes at `addr` are placed, and their device address, 0 = none.
    pub counter: unsafe extern "C" fn(addr: u64, device: *mut u64) -> c_int,
    /// `predicate.rs`: whether the GPU can decide, and how many predicates a submission has at most.
    pub ready: unsafe extern "C" fn() -> c_int,
    pub most: unsafe extern "C" fn() -> u32,
    /// The command buffer's slot, which has predicates of its own.
    pub slot: unsafe extern "C" fn() -> u32,
    /// Records the pass for predicate `index` of a slot and says where it is; 0 = it did not.
    pub predicate: unsafe extern "C" fn(
        cmd: *mut c_void,
        slot: u32,
        index: u32,
        flags: u32,
        a: u64,
        b: u64,
        known_a: u64,
        known_b: u64,
        word: *mut u32,
    ) -> c_int,
    /// Begins conditional rendering by the predicate at `word`, or ends it.
    pub conditional: unsafe extern "C" fn(cmd: *mut c_void, word: u32, end: c_int),
    /// The barrier the dispatches before it left pending.
    pub settle_dispatches: unsafe extern "C" fn(cmd: *mut c_void),
    /// The key of a program's pixel shader, or of the one it has; 0 = none (`DM_VK_RC_LOG`).
    pub key: unsafe extern "C" fn(program: *const c_void) -> u64,
}

static CONDITIONS: OnceLock<PnVkbConditionHost> = OnceLock::new();

/// Hands over what a condition needs of the replay. The first call counts.
///
/// # Safety
///
/// `c` points to it; the callbacks stay callable from the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_condition_host(c: *const PnVkbConditionHost) {
    // SAFETY: as documented.
    if let Some(c) = unsafe { c.as_ref() } {
        let _ = CONDITIONS.set(*c);
    }
}

/// The predicate the draw being recorded is under, -1 = none. The replay thread alone uses this and the next three.
static CURRENT: AtomicI64 = AtomicI64::new(-1);
/// Conditional rendering has begun in the command buffer.
static OPEN: AtomicBool = AtomicBool::new(false);

/// Whether the current draw is already inside an active GPU render condition.
pub(super) fn rc_active() -> bool {
    CURRENT.load(Relaxed) >= 0 || OPEN.load(Relaxed)
}

#[cfg(test)]
pub(super) fn set_rc_active_for_test(active: bool) {
    CURRENT.store(if active { 1 } else { -1 }, Relaxed);
    OPEN.store(active, Relaxed);
}
/// The predicates made in a submission, and its number.
static MADE: AtomicU32 = AtomicU32::new(0);
static MADE_IN: AtomicU64 = AtomicU64::new(0);

/// A counter, as the CPU knows it when the replay records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Counter {
    /// A report's: nothing changes it before the GPU gets there.
    Known(u64),
    Unknown,
    /// One no report writes: what memory holds now, and its device address, 0 = the GPU cannot read it.
    Memory(u64, u64),
    /// An in-flight counted occlusion query whose metadata was captured when reported.
    Query {
        q_seq: u64,
        nq: u32,
        lost: u32,
        fresh: bool,
        ready: bool,
    },
}

impl Counter {
    /// Its value now, and whether the GPU has to read it again, and where.
    fn parts(self) -> Option<(u64, Option<u64>)> {
        match self {
            Self::Known(v) => Some((v, None)),
            Self::Memory(v, device) => Some((v, Some(device))),
            Self::Unknown | Self::Query { .. } => None,
        }
    }
}

/// Reads a 64-bit counter value from guest memory if the replay condition host knows it is mapped.
pub(super) fn read_counter_u64(addr: u64) -> Option<u64> {
    CONDITIONS.get()?.read(addr).map(|(v, _)| v)
}

/// The condition on two counters: drawn if they are equal, or (`unequal`) if they are not. `gpu`: the GPU may decide.
fn decided_at(unequal: bool, [a, b]: [Counter; 2], gpu: bool, sub: u64) -> PnVkbCondition {
    let mut c = PnVkbCondition::default();
    if matches!(a, Counter::Query { .. }) || matches!(b, Counter::Query { .. }) {
        let (q_seq, nq, lost, fresh, ready, k) = match (a, b) {
            (
                Counter::Query {
                    q_seq,
                    nq,
                    lost,
                    fresh,
                    ready,
                },
                Counter::Known(k) | Counter::Memory(k, _),
            )
            | (
                Counter::Known(k) | Counter::Memory(k, _),
                Counter::Query {
                    q_seq,
                    nq,
                    lost,
                    fresh,
                    ready,
                },
            ) => (q_seq, nq, lost, fresh, ready, k),
            _ => return c,
        };
        if k < u64::from(lost) {
            c.skip = !unequal;
            return c;
        }
        if !fresh {
            return c;
        }
        if nq == 0 {
            c.skip = (u64::from(lost) == k) == unequal;
            return c;
        }
        if nq == 1 && u64::from(lost) == k && gpu && ready {
            let inv = !unequal;
            let slot = (q_seq % u64::from(super::queries::RING)) as u32;
            c.gpu = true;
            c.skip = false;
            c.sub = sub;
            c.memory = [q_seq, 0];
            c.word = super::predicate::oq_word(slot, inv);
            return c;
        }
        return c;
    }
    let (Some((x, from_a)), Some((y, from_b))) = (a.parts(), b.parts()) else {
        return c;
    };
    c.skip = (x == y) == unequal;
    let read = [from_a, from_b];
    if gpu && read != [None; 2] && !read.contains(&Some(0)) {
        c.gpu = true;
        let bits = [
            (unequal, PN_VKB_PREDICATE_NOT_EQUAL),
            (from_a.is_some(), PN_VKB_PREDICATE_READS_A),
            (from_b.is_some(), PN_VKB_PREDICATE_READS_B),
        ];
        c.flags = bits
            .iter()
            .filter(|(set, _)| *set)
            .map(|(_, bit)| bit)
            .sum();
        c.memory = read.map(Option::unwrap_or_default);
        c.known = [x, y];
    }
    c
}

#[cfg(test)]
fn decided(unequal: bool, pair: [Counter; 2], gpu: bool) -> PnVkbCondition {
    decided_at(unequal, pair, gpu, 0)
}

/// The command buffer being recorded.
fn cmd() -> Handle {
    // SAFETY: a plain query.
    clears::host().map_or(null_mut(), |c| unsafe { (c.cmd)() })
}

fn reported(addr: u64) -> Option<PnVkbRcEntry> {
    let mut e = PnVkbRcEntry::default();
    // SAFETY: a result of its own.
    unsafe { pn_vkb_rc_find(addr, &mut e) }.then_some(e)
}

#[derive(Clone, Copy)]
struct SubSnapshot {
    sub: Option<u64>,
    recording: Option<bool>,
    done: Option<u64>,
}

// The callbacks take what they are given here, on the replay thread.
impl PnVkbConditionHost {
    fn number(&self) -> u64 {
        // SAFETY: a plain query.
        unsafe { (self.submission)() }
    }

    fn snapshot(&self) -> SubSnapshot {
        SubSnapshot {
            sub: None,
            recording: None,
            done: None,
        }
    }

    #[inline]
    fn sub_of(&self, snap: &mut SubSnapshot) -> u64 {
        *snap.sub.get_or_insert_with(|| self.number())
    }

    /// Submission `sub` has completed: its reports are in memory.
    fn completed(&self, sub: u64) -> bool {
        let mut snap = self.snapshot();
        self.completed_with(&mut snap, sub)
    }

    /// Submission `sub` has completed: its reports are in memory (shares one snapshot per condition).
    fn completed_with(&self, snap: &mut SubSnapshot, sub: u64) -> bool {
        let recording = *snap.recording.get_or_insert_with(|| {
            // SAFETY: plain query.
            unsafe { (self.recording)() != 0 }
        });
        if recording && sub == self.sub_of(snap) {
            return false;
        }
        let done = *snap.done.get_or_insert_with(|| {
            // SAFETY: plain query.
            unsafe { (self.done)() }
        });
        pn_vkb_rc_done(sub, done)
    }

    /// The counter in memory, and its device address.
    fn read(&self, addr: u64) -> Option<(u64, u64)> {
        let mut device = 0;
        // SAFETY: a result of its own; the game's memory, where it is placed.
        unsafe {
            ((self.counter)(addr, &mut device) != 0)
                .then(|| ((addr as *const u64).read_unaligned(), device))
        }
    }

    fn counter_with(
        &self,
        snap: &mut SubSnapshot,
        by_memory: bool,
        rc_gpu_cfg: bool,
        addr: u64,
        report: Option<PnVkbRcEntry>,
        oq: Option<PnVkbOqReport>,
    ) -> Counter {
        if let Some(e) = report.filter(|e| e.kind == PN_VKB_RC_TIMESTAMP || !by_memory) {
            if e.kind == PN_VKB_RC_CONSTANT {
                return Counter::Unknown;
            }
            if !self.completed_with(snap, e.sub) {
                if e.kind == PN_VKB_RC_TIMESTAMP {
                    return Counter::Known(0);
                }
                if e.kind == PN_VKB_RC_COUNTED
                    && rc_gpu_cfg
                    && let Some(oq) = oq
                    && oq.sub == e.sub
                {
                    return Counter::Query {
                        q_seq: oq.q0,
                        nq: oq.nq,
                        lost: oq.lost,
                        fresh: oq.fresh,
                        ready: super::queries::oq_slot_ready(oq.q0),
                    };
                }
                return Counter::Unknown;
            }
        }
        match self.read(addr) {
            None => Counter::Unknown,
            Some((v, _)) if report.is_some() => Counter::Known(v),
            Some((v, device)) => Counter::Memory(v, if device & 7 == 0 { device } else { 0 }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn decide_with(
        &self,
        unequal: bool,
        addr_a: u64,
        addr_b: u64,
        by_memory: bool,
        rc_gpu_cfg: bool,
        reports: [Option<PnVkbRcEntry>; 2],
        oqs: [Option<PnVkbOqReport>; 2],
        gpu_avail: bool,
    ) -> PnVkbCondition {
        // A constant counter is unconditionally `Unknown` unless `by_memory` overrides it, so
        // checking both reports before reading guest memory skips both `vka_addr` calls.
        if !by_memory
            && reports
                .iter()
                .any(|r| r.is_some_and(|e| e.kind == PN_VKB_RC_CONSTANT))
        {
            return PnVkbCondition::default();
        }
        let mut snap = self.snapshot();
        let a = self.counter_with(&mut snap, by_memory, rc_gpu_cfg, addr_a, reports[0], oqs[0]);
        if a == Counter::Unknown {
            return PnVkbCondition::default();
        }
        let b = self.counter_with(&mut snap, by_memory, rc_gpu_cfg, addr_b, reports[1], oqs[1]);
        let may_gpu = match (a, b) {
            (
                Counter::Query {
                    nq: 1,
                    fresh: true,
                    ready: true,
                    lost,
                    ..
                },
                Counter::Known(k) | Counter::Memory(k, _),
            )
            | (
                Counter::Known(k) | Counter::Memory(k, _),
                Counter::Query {
                    nq: 1,
                    fresh: true,
                    ready: true,
                    lost,
                    ..
                },
            ) => u64::from(lost) == k,
            (Counter::Memory(_, da), Counter::Memory(_, db)) => da != 0 && db != 0,
            (Counter::Memory(_, da), Counter::Known(_))
            | (Counter::Known(_), Counter::Memory(_, da)) => da != 0,
            _ => false,
        };
        let gpu = gpu_avail && may_gpu;
        let sub = if gpu { self.sub_of(&mut snap) } else { 0 };
        decided_at(unequal, [a, b], gpu, sub)
    }

    /// The GPU decides where it can: `DM_VK_RC_GPU`, asked once.
    fn on_gpu(&self, h: &PnVkbExecHost) -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        // SAFETY: on the replay thread, with the device there.
        *ON.get_or_init(|| h.cfg().is_some_and(|c| c.dev.rc_gpu) && unsafe { (self.ready)() } != 0)
    }

    /// Has the predicate made in this submission; where it cannot be, the CPU's answer counts.
    fn settle(&self, c: &mut PnVkbCondition) {
        let sub = self.number();
        if !c.gpu || c.sub == sub {
            return;
        }
        if (c.word & super::predicate::OQ_WORD_FLAG) != 0 {
            if super::queries::oq_slot_ready(c.memory[0]) {
                c.sub = sub;
            } else {
                c.gpu = false;
                c.skip = false;
            }
            return;
        }
        if MADE_IN.swap(sub, Relaxed) != sub {
            MADE.store(0, Relaxed);
        }
        let index = MADE.load(Relaxed);
        // SAFETY: plain queries, live handles; outside a pass once it is ended.
        copying(Scale::default(), |x| unsafe {
            let most = (self.most)();
            if x.cmd().is_null() || index >= most {
                if !x.cmd().is_null() {
                    static SAID: AtomicI32 = AtomicI32::new(0);
                    x.h.red_once(&SAID, || {
                        format!("render conditions on the GPU: more than {most} in one submission; the rest are decided at record time")
                    });
                }
                c.gpu = false;
                return;
            }
            // (the GPU decides it as it runs, as an occlusion query)
            (x.c.end_pass)(PN_RG_END_QUERY);
            if x.cmd().is_null() {
                return;
            }
            if diag::on(PN_VKB_DIAG_ACCESS) {
                pn_vkb_overlap_mark(PN_VKB_BARRIER_GMEM);
            }
            (x.p.flush_updates)();
            (self.settle_dispatches)(x.cmd());
            let (slot, [a, b], [known_a, known_b]) = ((self.slot)(), c.memory, c.known);
            let mut word = 0;
            let (cmd, flags) = (x.cmd(), c.flags);
            if (self.predicate)(cmd, slot, index, flags, a, b, known_a, known_b, &mut word) == 0 {
                c.gpu = false;
                return;
            }
            MADE.store(index + 1, Relaxed);
            (c.word, c.sub) = (word, sub);
        });
    }
}

/// Returns the current submission number recorded by the host, or `u64::MAX` when uninitialized.
pub(super) fn current_sub() -> u64 {
    CONDITIONS.get().map_or(u64::MAX, |h| h.number())
}

/// Decides the condition of a record (`OP_RENDER_COND`), which ends the one before it.
///
/// # Safety
///
/// `c` is the queue's, `record` the record's payload; on the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rc_decide(c: *mut PnVkbCondition, record: *const c_void) {
    // SAFETY: as documented.
    let (c, r) = unsafe { (&mut *c, &*record.cast::<PRenderCond>()) };
    if r.mode >= 2 {
        super::queries::oq_cond_end();
        *c = PnVkbCondition {
            skip: r.mode == 3,
            ..Default::default()
        };
        return;
    }
    if let Ok(mode) = u32::try_from(r.mode) {
        super::queries::oq_cond_begin(r.addr, mode);
    }
    let (Some(h), Some(host)) = (super::host(), CONDITIONS.get()) else {
        return;
    };
    let by_memory = h.live().is_some_and(|l| l.rc_query_mem.load(Relaxed));
    let rc_gpu_cfg = crate::effects::rc_gpu_enabled();
    let addr_b = r.addr.wrapping_add(16);
    let (reports, oqs) = find_rc_pair(r.addr, addr_b, rc_gpu_cfg);
    let gpu_avail = host.on_gpu(h) && !cmd().is_null();
    *c = host.decide_with(
        r.mode != 0,
        r.addr,
        addr_b,
        by_memory,
        rc_gpu_cfg,
        reports,
        oqs,
        gpu_avail,
    );
}

/// Has the predicate of a condition the GPU decides made in this submission: before the first draw under it, and before a
/// write that could change its counters.
///
/// # Safety
///
/// `c` is the queue's; on the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rc_settle(c: *mut PnVkbCondition) {
    if let Some(host) = CONDITIONS.get() {
        // SAFETY: as documented.
        host.settle(unsafe { &mut *c });
    }
}

/// A draw or a dispatch of the game's is about to be recorded, under the condition.
///
/// # Safety
///
/// `c` is the queue's; on the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rc_draw_begin(c: *mut PnVkbCondition) {
    // SAFETY: as documented.
    let c = unsafe {
        pn_vkb_rc_settle(c);
        &*c
    };
    if c.gpu && (c.word & super::predicate::OQ_WORD_FLAG) != 0 {
        super::predicate::rcg_ring_record(
            c.sub,
            c.memory[0],
            1,
            (c.word & super::predicate::OQ_WORD_INV) != 0,
        );
    }
    CURRENT.store(if c.gpu { c.word.into() } else { -1 }, Relaxed);
}

/// It is recorded.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_draw_end() {
    pn_vkb_rc_close();
    CURRENT.store(-1, Relaxed);
}

/// Just before the Vulkan command of a draw or a dispatch: begins conditional rendering where the GPU decides.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_begin() {
    let word = CURRENT.load(Relaxed);
    if word < 0 || OPEN.load(Relaxed) {
        return;
    }
    if let (Some(host), false) = (CONDITIONS.get(), cmd().is_null()) {
        // SAFETY: the command buffer being recorded.
        unsafe { (host.conditional)(cmd(), word as u32, 0) };
        OPEN.store(true, Relaxed);
    }
}

/// Ends conditional rendering, after the draw or with the pass it began in.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_close() {
    if OPEN.load(Relaxed) {
        if let Some(host) = CONDITIONS.get() {
            // SAFETY: as above.
            unsafe { (host.conditional)(cmd(), 0, 1) };
        }
        OPEN.store(false, Relaxed);
    }
}

/// What a line of `DM_VK_RC_LOG` is written from.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbConditionLog {
    /// Lines left, which the clears' take from, too.
    pub lines: *mut c_int,
    pub frame: u64,
    /// The first frame that is logged.
    pub from: u64,
    /// The draws of the submission so far.
    pub draws: u64,
    /// The queue's bound targets (`p_set_rt`), null = none, and its condition.
    pub targets: *const c_void,
    pub condition: *const PnVkbCondition,
    /// The programs a draw and a dispatch run.
    pub draw: *const c_void,
    pub dispatch: *const c_void,
}

/// What the block of the last condition did.
#[derive(Debug)]
struct Block {
    open: bool,
    skip: bool,
    draws: u32,
    clears: u32,
    dispatches: u32,
    keys: [u64; 3],
    cleared: String,
}

/// Bytes of the list of a block's clears, and how many have to be left for another.
const CLEARED: usize = 199;
const ROOM: usize = 47;

impl Block {
    const NONE: Self = Self {
        open: false,
        skip: false,
        draws: 0,
        clears: 0,
        dispatches: 0,
        keys: [0; 3],
        cleared: String::new(),
    };

    fn line(&self, frame: u64) -> String {
        let [a, b, c] = self.keys;
        format!(
            "rc block: frame {frame} {}: {} draws, {} clears, {} dispatches; keys {a:016x} {b:016x} {c:016x}; clears{}",
            if self.skip { "SKIPPED" } else { "run" },
            self.draws,
            self.clears,
            self.dispatches,
            if self.cleared.is_empty() {
                " none"
            } else {
                &self.cleared
            }
        )
    }

    /// Keeps the key of a draw, or of a dispatch after `others`, if it is among the first three; 0 = it has none.
    fn runs(&mut self, others: u32, key: impl FnOnce() -> u64) {
        if let Some(kept) = self.keys.get_mut(self.draws.wrapping_add(others) as usize) {
            let key = key();
            if key != 0 {
                *kept = key;
            }
        }
    }

    fn cleared(&mut self, what: &str, t: Option<&PnNvnTexture>) {
        self.clears = self.clears.wrapping_add(1);
        if self.cleared.len() >= CLEARED - ROOM {
            return;
        }
        self.cleared += " ";
        self.cleared += what;
        if let Some(t) = t {
            let d = &t.d;
            self.cleared += &format!(
                "(ser {} {}x{}x{} fmt {:#x})",
                t.serial, d.width, d.height, d.depth, d.format
            );
        }
        self.cleared.truncate(CLEARED);
    }
}

static BLOCK: Mutex<Block> = Mutex::new(Block::NONE);

/// What is known of a counter: memory now, the last report to it, and what the condition makes of it.
fn described(host: &PnVkbConditionHost, addr: u64) -> String {
    let (value, unmapped) = host.read(addr).map_or((0, " (unmapped)"), |(v, _)| (v, ""));
    let mut last = Default::default();
    // SAFETY: a result of its own.
    let seen = unsafe { pn_vkb_rc_last(addr, &mut last) };
    let memory = format!("{} mem {value}{unmapped}", Address(addr));
    if !seen {
        return format!("{memory}, no report seen");
    }
    let when = if last.sub == host.number() {
        "this submission"
    } else if completion::pn_vkb_reports_written() >= last.sub {
        "written"
    } else {
        "PENDING"
    };
    let becomes = match reported(addr) {
        None => "",
        Some(e) if e.kind == PN_VKB_RC_CONSTANT => " [constant counter: unknown]",
        Some(e) if host.completed(e.sub) => " [done: memory]",
        Some(e) if e.kind == PN_VKB_RC_TIMESTAMP => " [timestamp in flight: reads 0]",
        Some(_) => " [counted query in flight: unknown]",
    };
    let (kind, sub) = (last.r#type, last.sub);
    format!("{memory}, last report type {kind} in sub {sub} ({when}){becomes}")
}

impl PnVkbConditionLog {
    fn line(&self, h: &PnVkbExecHost, line: String) {
        // SAFETY: the replay's own counter.
        unsafe { *self.lines -= 1 };
        h.log(line);
    }

    /// A record that has run.
    fn record(&self, h: &PnVkbExecHost, host: &PnVkbConditionHost, op: u32, record: *const c_void) {
        let (frame, sub) = (self.frame, host.number());
        let mut block = BLOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the payload of a record of that kind each, and what it names.
        unsafe {
            if op == OP_REPORT_COUNTER {
                let [kind, addr] = record.cast::<[u64; 2]>().read_unaligned();
                pn_vkb_rc_report(addr, sub, kind as u32);
                completion::pn_vkb_effect_post(&PnVkbEffect {
                    kind: 4,
                    addr: sub,
                    ..Default::default()
                });
                let stamp = [PN_VKB_TIMESTAMP, PN_VKB_TIMESTAMP_TOP].map(u64::from);
                if frame >= self.from && !stamp.contains(&kind) {
                    let (addr, draw) = (Address(addr), self.draws);
                    self.line(h, format!("rc report: frame {frame} sub {sub} type {kind} at {addr} (draw {draw} of the submission)"));
                }
                return;
            }
            if frame < self.from {
                return;
            }
            let texture = |t: u64| (t as *const PnNvnTexture).as_ref();
            let targets = self.targets.cast::<PSetRt>().as_ref();
            match op {
                OP_RESET_COUNTER => {
                    let kind = record.cast::<u64>().read_unaligned();
                    self.line(h, format!("rc reset: frame {frame} sub {sub} type {kind}"));
                }
                OP_RENDER_COND => {
                    if block.open {
                        self.line(h, block.line(frame));
                        *block = Block::NONE;
                    }
                    let r = &*record.cast::<PRenderCond>();
                    if r.mode >= 2 {
                        let on = c_int::from(r.mode == 2);
                        self.line(h, format!("rc enable: frame {frame} {on}"));
                        return;
                    }
                    let [a, b] =
                        [r.addr, r.addr.wrapping_add(16)].map(|addr| described(host, addr));
                    let rule = if r.mode != 0 {
                        "draw if not equal"
                    } else {
                        "draw if equal"
                    };
                    let c = &*self.condition;
                    let answer = match (c.gpu, c.skip) {
                        (true, true) => "GPU (record time: SKIP)",
                        (true, false) => "GPU (record time: draw)",
                        (false, true) => "SKIP",
                        (false, false) => "draw",
                    };
                    self.line(
                        h,
                        format!("rc cond: frame {frame} sub {sub} {rule}: {a} | {b} -> {answer}"),
                    );
                    (block.open, block.skip) = (true, c.skip);
                }
                _ if !block.open => {}
                OP_DRAW | OP_DRAW_IDX => {
                    block.runs(0, || (host.key)(self.draw));
                    block.draws = block.draws.wrapping_add(1);
                }
                OP_DISPATCH => {
                    let others = block.dispatches;
                    block.runs(others, || (host.key)(self.dispatch));
                    block.dispatches = block.dispatches.wrapping_add(1);
                }
                OP_CLEAR_COLOR => {
                    let i = (*record.cast::<PClearColor>()).index;
                    let bound = targets.filter(|rt| (0..rt.n.min(8)).contains(&i));
                    block.cleared("color", bound.and_then(|rt| texture(rt.color[i as usize])));
                }
                OP_CLEAR_DS => block.cleared("depth", targets.and_then(|rt| texture(rt.depth))),
                OP_CLEAR_TEX => {
                    block.cleared("tex", texture((*record.cast::<PClearTex>()).tex));
                }
                _ => {}
            }
        }
    }
}

/// `DM_VK_RC_LOG`: a record has run.
///
/// # Safety
///
/// `l` is what its type says, `record` the payload of a record of kind `op`; on the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rc_log(
    l: *const PnVkbConditionLog,
    op: u32,
    record: *const c_void,
) {
    if let (Some(h), Some(host)) = (super::host(), CONDITIONS.get()) {
        // SAFETY: as documented.
        unsafe { (*l).record(h, host, op, record) };
    }
}

#[cfg(test)]
mod tests {
    use super::Counter::*;
    use super::*;

    /// What the predicate pass makes of it (`selftest/rcpred.comp`), with what memory holds when the GPU gets there.
    fn drawn(c: &PnVkbCondition, memory: [u64; 2]) -> bool {
        let side = |i: usize| {
            if c.flags & 2 << i != 0 {
                memory[i]
            } else {
                c.known[i]
            }
        };
        (c.flags & 1 != 0) != (side(0) == side(1))
    }

    #[test]
    fn the_gpu_decides_only_what_memory_can_still_change() {
        let values = [0, 1, 0xffff, 1 << 32, u64::MAX];
        let kinds = |v| [Known(v), Unknown, Memory(v, 0x100), Memory(v, 0)];
        for (x, y) in values.iter().flat_map(|x| values.map(|y| (*x, y))) {
            for (a, b) in kinds(x).iter().flat_map(|a| kinds(y).map(|b| (*a, b))) {
                for (unequal, gpu) in [(false, false), (false, true), (true, false), (true, true)] {
                    let c = decided(unequal, [a, b], gpu);
                    let known = a != Unknown && b != Unknown;
                    let skip = known && if unequal { x == y } else { x != y };
                    assert_eq!(c.skip, skip);
                    let memory = [a, b].map(|c| matches!(c, Memory(..)));
                    let unread = [a, b].iter().any(|c| matches!(c, Memory(_, 0)));
                    let asked = gpu && known && memory != [false; 2] && !unread;
                    assert_eq!(c.gpu, asked);
                    if !asked {
                        continue;
                    }
                    // memory as it was: the GPU draws when the CPU would have
                    assert_eq!(drawn(&c, [x, y]), !skip);
                    // written since: it compares the new value, and the known one as it was
                    for (m, n) in values.iter().flat_map(|m| values.map(|n| (*m, n))) {
                        let now = (if memory[0] { m } else { x }, if memory[1] { n } else { y });
                        assert_eq!(drawn(&c, [m, n]), (now.0 == now.1) != unequal);
                    }
                }
            }
        }
    }

    #[test]
    fn a_pair_no_report_writes_is_the_gpus() {
        // Portal 2: 0 and 0 when recorded, 0xffff and 0 when the GPU gets there; drawn if not equal
        let pair = [Memory(0, 0x100), Memory(0, 0x110)];
        assert!(decided(true, pair, false).skip, "the furniture was gone");
        let c = decided(true, pair, true);
        assert!(c.gpu && c.skip && c.flags == 7 && c.memory == [0x100, 0x110]);
        assert!(drawn(&c, [0xffff, 0]));
        // Tears of the Kingdom: a timestamp in flight and a counter that is never written: still not drawn
        let c = decided(true, [Known(0), Memory(0, 0x110)], true);
        assert!(c.gpu && c.skip && c.flags == 5 && !drawn(&c, [1234, 0]));
    }

    #[test]
    fn a_block_is_written_as_one_line() {
        let mut b = Block::NONE;
        assert!(b.line(9).ends_with("frame 9 run: 0 draws, 0 clears, 0 dispatches; keys 0000000000000000 0000000000000000 0000000000000000; clears none"));
        b.runs(0, || 0x11);
        (b.draws, b.skip) = (1, true);
        b.runs(b.dispatches, || 0x22);
        b.dispatches = 1;
        b.runs(b.dispatches, || 0);
        b.cleared("color", None);
        assert_eq!(
            b.line(9),
            "rc block: frame 9 SKIPPED: 1 draws, 1 clears, 1 dispatches; keys 0000000000000011 0000000000000022 0000000000000000; clears color"
        );
        for _ in 0..90 {
            b.cleared("depth", None);
        }
        assert!(b.clears == 91 && b.cleared.len() < CLEARED);
    }

    #[test]
    fn in_flight_occlusion_queries_predicate_directly_on_gpu() {
        let q = |q_seq, nq, lost, fresh, ready| Query {
            q_seq,
            nq,
            lost,
            fresh,
            ready,
        };
        let slot = |q_seq: u64| (q_seq % u64::from(crate::exec::queries::RING)) as u32;

        // Draw if not equal against Memory(0, bda): non-inverted GPU predicate.
        let c = decided_at(true, [q(17, 1, 0, true, true), Memory(0, 0x100)], true, 5);
        assert!(c.gpu && !c.skip && c.sub == 5 && c.memory == [17, 0]);
        assert_eq!(c.word, crate::exec::predicate::oq_word(slot(17), false));

        // Draw if equal (symmetric order): inverted GPU predicate.
        let c = decided_at(false, [Known(0), q(18, 1, 0, true, true)], true, 6);
        assert!(c.gpu && !c.skip && c.sub == 6 && c.memory == [18, 0]);
        assert_eq!(c.word, crate::exec::predicate::oq_word(slot(18), true));

        // Not ready yet, multi-query, non-fresh, and Query vs Query stay Unknown (draw).
        for bad in [
            [q(17, 1, 0, true, false), Memory(0, 0x100)],
            [q(17, 2, 0, true, true), Memory(0, 0x100)],
            [q(17, 1, 0, false, true), Memory(0, 0x100)],
            [q(17, 1, 0, true, true), q(18, 1, 0, true, true)],
        ] {
            let c = decided_at(true, bad, true, 5);
            assert!(!c.gpu && !c.skip);
        }

        // k < lost is resolved on CPU without a predicate.
        assert!(decided_at(false, [q(17, 1, 3, true, true), Known(2)], true, 5).skip);
        assert!(!decided_at(true, [q(17, 1, 3, true, true), Known(2)], true, 5).skip);

        // Zero queries with fresh count is exact on CPU.
        assert!(decided_at(true, [q(17, 0, 2, true, false), Known(2)], true, 5).skip);
        assert!(!decided_at(false, [q(17, 0, 2, true, false), Known(2)], true, 5).skip);
        assert!(!decided_at(true, [q(17, 0, 2, true, false), Known(3)], true, 5).skip);
        assert!(decided_at(false, [q(17, 0, 2, true, false), Known(3)], true, 5).skip);
    }

    #[test]
    fn condition_snapshot_fuses_callbacks_across_both_counters() {
        use std::sync::atomic::AtomicUsize;

        static SUB_CALLS: AtomicUsize = AtomicUsize::new(0);
        static REC_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DONE_CALLS: AtomicUsize = AtomicUsize::new(0);
        static REC_VAL: AtomicBool = AtomicBool::new(true);

        unsafe extern "C" fn stub_sub() -> u64 {
            SUB_CALLS.fetch_add(1, Relaxed);
            77
        }
        unsafe extern "C" fn stub_rec() -> c_int {
            REC_CALLS.fetch_add(1, Relaxed);
            c_int::from(REC_VAL.load(Relaxed))
        }
        unsafe extern "C" fn stub_done() -> u64 {
            DONE_CALLS.fetch_add(1, Relaxed);
            50
        }
        unsafe extern "C" fn stub_counter(_addr: u64, _device: *mut u64) -> c_int {
            0
        }
        unsafe extern "C" fn stub_ready() -> c_int {
            0
        }
        unsafe extern "C" fn stub_most() -> u32 {
            0
        }
        unsafe extern "C" fn stub_slot() -> u32 {
            0
        }
        unsafe extern "C" fn stub_pred(
            _cmd: *mut c_void,
            _slot: u32,
            _index: u32,
            _flags: u32,
            _a: u64,
            _b: u64,
            _ka: u64,
            _kb: u64,
            _word: *mut u32,
        ) -> c_int {
            0
        }
        unsafe extern "C" fn stub_cond(_cmd: *mut c_void, _word: u32, _end: c_int) {}
        unsafe extern "C" fn stub_settle(_cmd: *mut c_void) {}
        unsafe extern "C" fn stub_key(_program: *const c_void) -> u64 {
            0
        }

        let host = PnVkbConditionHost {
            submission: stub_sub,
            recording: stub_rec,
            done: stub_done,
            counter: stub_counter,
            ready: stub_ready,
            most: stub_most,
            slot: stub_slot,
            predicate: stub_pred,
            conditional: stub_cond,
            settle_dispatches: stub_settle,
            key: stub_key,
        };

        // Two in-flight timestamp reports in the current submission:
        // submission=1, recording=1, done=0.
        SUB_CALLS.store(0, Relaxed);
        REC_CALLS.store(0, Relaxed);
        DONE_CALLS.store(0, Relaxed);
        REC_VAL.store(true, Relaxed);
        let ts = Some(PnVkbRcEntry {
            sub: 77,
            kind: PN_VKB_RC_TIMESTAMP,
        });
        let mut snap = host.snapshot();
        let a = host.counter_with(&mut snap, false, false, 0x1000, ts, None);
        let b = host.counter_with(&mut snap, false, false, 0x1010, ts, None);
        assert_eq!((a, b), (Known(0), Known(0)));
        assert_eq!(SUB_CALLS.load(Relaxed), 1);
        assert_eq!(REC_CALLS.load(Relaxed), 1);
        assert_eq!(DONE_CALLS.load(Relaxed), 0);

        // Two reports from earlier submissions when not recording: submission=0 (lazy), recording=1, done=1.
        SUB_CALLS.store(0, Relaxed);
        REC_CALLS.store(0, Relaxed);
        DONE_CALLS.store(0, Relaxed);
        REC_VAL.store(false, Relaxed);
        let old = Some(PnVkbRcEntry {
            sub: 12,
            kind: PN_VKB_RC_TIMESTAMP,
        });
        let mut snap = host.snapshot();
        let _ = host.counter_with(&mut snap, false, false, 0x1000, old, None);
        let _ = host.counter_with(&mut snap, false, false, 0x1010, old, None);
        assert_eq!(SUB_CALLS.load(Relaxed), 0);
        assert_eq!(REC_CALLS.load(Relaxed), 1);
        assert_eq!(DONE_CALLS.load(Relaxed), 1);
    }

    #[test]
    fn decide_with_skips_second_counter_when_undecidable() {
        use std::sync::atomic::AtomicUsize;

        static ADDR_CALLS: AtomicUsize = AtomicUsize::new(0);
        static REC_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn stub_sub() -> u64 {
            10
        }
        unsafe extern "C" fn stub_rec() -> c_int {
            REC_CALLS.fetch_add(1, Relaxed);
            1
        }
        unsafe extern "C" fn stub_done() -> u64 {
            5
        }
        unsafe extern "C" fn stub_counter(_addr: u64, device: *mut u64) -> c_int {
            ADDR_CALLS.fetch_add(1, Relaxed);
            // SAFETY: caller provides valid pointer.
            unsafe { *device = 0x2000 };
            0
        }
        unsafe extern "C" fn stub_ready() -> c_int {
            0
        }
        unsafe extern "C" fn stub_most() -> u32 {
            0
        }
        unsafe extern "C" fn stub_slot() -> u32 {
            0
        }
        unsafe extern "C" fn stub_pred(
            _cmd: *mut c_void,
            _slot: u32,
            _index: u32,
            _flags: u32,
            _a: u64,
            _b: u64,
            _ka: u64,
            _kb: u64,
            _word: *mut u32,
        ) -> c_int {
            0
        }
        unsafe extern "C" fn stub_cond(_cmd: *mut c_void, _word: u32, _end: c_int) {}
        unsafe extern "C" fn stub_settle(_cmd: *mut c_void) {}
        unsafe extern "C" fn stub_key(_program: *const c_void) -> u64 {
            0
        }

        let host = PnVkbConditionHost {
            submission: stub_sub,
            recording: stub_rec,
            done: stub_done,
            counter: stub_counter,
            ready: stub_ready,
            most: stub_most,
            slot: stub_slot,
            predicate: stub_pred,
            conditional: stub_cond,
            settle_dispatches: stub_settle,
            key: stub_key,
        };

        // Constant counter on either side skips both reads and completion checks.
        ADDR_CALLS.store(0, Relaxed);
        REC_CALLS.store(0, Relaxed);
        let constant = Some(PnVkbRcEntry {
            sub: 10,
            kind: PN_VKB_RC_CONSTANT,
        });
        let c = host.decide_with(
            true,
            0x1000,
            0x1010,
            false,
            true,
            [None, constant],
            [None, None],
            true,
        );
        assert_eq!(c, PnVkbCondition::default());
        assert_eq!(ADDR_CALLS.load(Relaxed), 0);
        assert_eq!(REC_CALLS.load(Relaxed), 0);

        // Unmapped counter A (returns Unknown) skips counter B.
        let c = host.decide_with(
            true,
            0x1000,
            0x1010,
            false,
            true,
            [None, None],
            [None, None],
            true,
        );
        assert_eq!(c, PnVkbCondition::default());
        assert_eq!(ADDR_CALLS.load(Relaxed), 1);

        // Two in-flight timestamp reports resolve as Known(0) vs Known(0).
        let ts = Some(PnVkbRcEntry {
            sub: 10,
            kind: PN_VKB_RC_TIMESTAMP,
        });
        ADDR_CALLS.store(0, Relaxed);
        let c = host.decide_with(
            true,
            0x1000,
            0x1010,
            false,
            true,
            [ts, ts],
            [None, None],
            true,
        );
        assert!(c.skip && !c.gpu);
        assert_eq!(ADDR_CALLS.load(Relaxed), 0);
    }
}
