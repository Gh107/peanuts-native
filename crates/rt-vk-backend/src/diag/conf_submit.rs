// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The conformance suite's checks that only submit command lists and read memory back (`vka_conformance.c`): `mem.alias`, and
//! `queue.waits`, the waits between a game's queues.
//!
//! `queue.waits` submits every consumer before its producer. A replay in the order of submission would copy what the round
//! before left (`DM_VK_EVENT_WAIT=0` lets every wait pass, and the check fails in its first round). A right result alone would
//! not show who let a parked queue go on: once every producer is replayed, a wait that is merely given up reads right too. So
//! the scheduler's own counts are read as well: queues were parked, and none was released early.
//!
//! - **whole:** the wait comes first, and a second submission of the queue stays behind it.
//! - **cut:** a signal comes first and the producer waits for it, so the submission is cut at its wait.
//! - **chain:** three queues; the last result needs both others.
//! - **wrap:** `GEQUAL_WRAP` with `ADD` over the end of 32 bits, past the value waited for.
//! - **cpu:** the CPU signals. The work is never done before that. After two parks the GPU waits instead (a gate).
//! - **stuck:** nobody signals, and the wait for the fence, not the end of the park time, lets it go on.
//!
//! With `DM_VK_EVENT_LOG=4000` every park, release and gate of the check is in the log.

use super::conformance::put_text;
use rt_config::log::log;
use rt_ir::{
    OP_CLEAR_BUF, OP_COPY_B2B, OP_END, OP_SIGNAL_EVENT, OP_WAIT_EVENT, PClearBuf, PCopyB2b,
    PSignalEvent, PWaitEvent, Payload,
};
use rt_scheduler::queue_sched::{
    PN_QUEUE_WHY_CPU_WAIT, PN_QUEUE_WHY_TIMEOUT, PN_QUEUE_WHYS, PnQueueSched,
};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::time::Duration;

/// The replay, as a game's submissions reach it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbConfHost {
    /// Submits one command list on a logical queue: its fence. The list stays until the fence is done.
    pub submit: unsafe extern "C" fn(queue: u64, list: *const u8) -> u64,
    /// Whether the fence is done within so many ns.
    pub wait: unsafe extern "C" fn(fence: u64, ns: u64) -> bool,
    /// The last fence handed to the GPU, and the last one done.
    pub queued: unsafe extern "C" fn() -> u64,
    pub done: unsafe extern "C" fn() -> u64,
    /// The CPU wrote an event word.
    pub signalled: unsafe extern "C" fn(),
    /// The worker's `PnQueueSched`. Its counts are read once the fences they belong to are done.
    pub sched: *const c_void,
    /// Three logical queues of the check's own.
    pub queues: [u64; 3],
}

/// `pn_vkb_conf_alias`'s answer: a pass's fence was done, and its results were right.
pub const PN_CONF_ALIAS_DONE1: u32 = 1;
pub const PN_CONF_ALIAS_RIGHT1: u32 = 2;
pub const PN_CONF_ALIAS_DONE2: u32 = 4;
pub const PN_CONF_ALIAS_RIGHT2: u32 = 8;

/// The memory `queue.waits` needs.
pub const PN_CONF_WAITS_BYTES: usize = 1 << 20;

const PAGE: usize = 4096;
const WORDS: usize = PAGE / 4;
const TIMEOUT: u64 = 3_000_000_000;
const SLOTS: usize = 8;
const ROUNDS: u32 = 25;
const CPU_ROUNDS: u32 = 12;
const STUCK_ROUNDS: u32 = 3;
/// `NVNeventWaitMode` and `NVNeventSignalMode`.
const EQUAL: u32 = 0;
const GEQUAL_WRAP: u32 = 1;
const WRITE: u32 = 0;
const ADD: u32 = 1;

impl PnVkbConfHost {
    pub(super) fn submit(&self, queue: usize, list: &List) -> u64 {
        #[cfg(test)]
        assert!(
            list.ends_with_op_end(),
            "a submitted command list ({} words) does not end with OP_END",
            list.0.len()
        );
        // SAFETY: the host's function; the list lives as long as the check, which waits for the fence.
        unsafe { (self.submit)(self.queues[queue], list.0.as_ptr().cast()) }
    }

    pub(super) fn wait(&self, fence: u64, ns: u64) -> bool {
        // SAFETY: the host's function.
        unsafe { (self.wait)(fence, ns) }
    }

    fn counts(&self) -> Counts {
        let s = self.sched.cast::<PnQueueSched>();
        // SAFETY: the host's scheduler lives for good. Its worker may write on, so each is read by itself.
        unsafe {
            Counts {
                parked: (&raw const (*s).n_park).read_volatile(),
                whole: (&raw const (*s).n_whole).read_volatile(),
                early: (&raw const (*s).n_force).read_volatile(),
            }
        }
    }
}

/// What the scheduler counted so far, or between two times.
#[derive(Clone, Copy)]
struct Counts {
    parked: u64,
    /// Of them before any of the submission was replayed.
    whole: u64,
    /// Every park released with its waits passed, by reason.
    early: [u64; PN_QUEUE_WHYS],
}

impl Counts {
    fn since(self, before: Self) -> Self {
        Counts {
            parked: self.parked.wrapping_sub(before.parked),
            whole: self.whole.wrapping_sub(before.whole),
            early: std::array::from_fn(|i| self.early[i].wrapping_sub(before.early[i])),
        }
    }

    /// Releases for another reason than `but`, told.
    fn no_early(&self, but: Option<u32>) -> Result<(), String> {
        let others = (0u32..)
            .zip(self.early)
            .filter(|(why, _)| Some(*why) != but);
        let (mut n, mut late) = (0, 0);
        for (why, count) in others {
            n += count;
            late += if why == PN_QUEUE_WHY_TIMEOUT {
                count
            } else {
                0
            };
        }
        match (n, late) {
            (0, _) => Ok(()),
            (_, 0) => Err(format!("{n} times the parked queues were let go early")),
            _ => Err(format!("{late} parks ran out of their time (200 ms)")),
        }
    }
}

/// A command list, ended by `end`.
#[derive(Default)]
pub(super) struct List(Vec<u64>);

impl List {
    pub(super) fn put<P: Payload>(mut self, op: u32, payload: P) -> Self {
        let words = size_of::<P>().div_ceil(8);
        self.0.push(u64::from(op) | ((8 + 8 * words as u64) << 32));
        let at = self.0.len();
        self.0.resize(at + words, 0);
        // SAFETY: room for the payload, which is plain numbers.
        unsafe {
            self.0
                .as_mut_ptr()
                .add(at)
                .cast::<P>()
                .write_unaligned(payload)
        };
        self
    }

    /// The list as the replay takes it.
    #[cfg(any(target_os = "android", feature = "c-host"))]
    pub(super) fn bytes(&self) -> *const u8 {
        self.0.as_ptr().cast()
    }

    fn wait(self, word: &AtomicU32, mode: u32, value: u32) -> Self {
        let val = word.as_ptr().addr() as u64;
        self.put(OP_WAIT_EVENT, PWaitEvent { val, mode, value })
    }

    fn signal(self, word: &AtomicU32, mode: u32, value: u32) -> Self {
        let val = word.as_ptr().addr() as u64;
        self.put(OP_SIGNAL_EVENT, PSignalEvent { val, mode, value })
    }

    fn clear(self, to: Page, value: u32) -> Self {
        self.clear_from(to, 0, value)
    }

    /// Clears the page from this byte on.
    fn clear_from(self, to: Page, byte: usize, value: u32) -> Self {
        let clear = PClearBuf {
            addr: (to.0.addr() + byte) as u64,
            size: (PAGE - byte) as u64,
            value,
            _pad: 0,
        };
        self.put(OP_CLEAR_BUF, clear)
    }

    fn copy(self, from: Page, to: Page) -> Self {
        let copy = PCopyB2b {
            src: from.0.addr() as u64,
            dst: to.0.addr() as u64,
            size: PAGE as u64,
        };
        self.put(OP_COPY_B2B, copy)
    }

    pub(super) fn end(mut self) -> Self {
        self.0.push(u64::from(OP_END) | 8 << 32);
        self
    }

    /// Whether the last record of the list is `OP_END`, walking the records by their size word as the replay does.
    #[cfg(test)]
    fn ends_with_op_end(&self) -> bool {
        let (mut at, mut last) = (0usize, None);
        while at < self.0.len() {
            let word = self.0[at];
            let len = (word >> 32) as usize;
            if len < 8 || len % 8 != 0 || at + len / 8 > self.0.len() {
                return false;
            }
            last = Some(word as u32);
            at += len / 8;
        }
        last == Some(OP_END)
    }
}

/// A page of the pool, which the GPU writes too.
#[derive(Clone, Copy)]
struct Page(*mut u32);

impl Page {
    /// # Safety
    /// The pool at `base` has page `i`.
    unsafe fn of(base: *mut u8, i: usize) -> Self {
        // SAFETY: the caller's.
        Page(unsafe { base.add(i * PAGE).cast() })
    }

    fn write(self, value: impl Fn(u32) -> u32) {
        for i in 0..WORDS {
            // SAFETY: inside the page (`of`).
            unsafe { self.0.add(i).write_volatile(value(i as u32)) };
        }
    }

    fn holds(self, value: impl Fn(u32) -> u32) -> bool {
        // SAFETY: as in `write`.
        (0..WORDS).all(|i| unsafe { self.0.add(i).read_volatile() } == value(i as u32))
    }

    fn first(self) -> u32 {
        // SAFETY: as in `write`.
        unsafe { self.0.read_volatile() }
    }
}

/// `mem.alias`: a buffer copied, one cleared and copied, and the first copied again after the CPU wrote it; then a page that
/// the CPU writes and the GPU clears one half of, in one submission. A shadow pool copies by pages: the CPU's half has to
/// reach the GPU, and come through the copy back.
///
/// # Safety
/// `host`'s functions are the replay's, `base` is four pages of a pool of the game's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_alias(host: &PnVkbConfHost, base: *mut u8) -> u32 {
    // SAFETY: the caller's four pages.
    let [src, dst, cleared, cleared_dst] = [0, 1, 2, 3].map(|i| unsafe { Page::of(base, i) });
    const CLEAR: u32 = 0xc0ff_ee42;
    src.write(|i| 0x5eed_0000 ^ i);
    dst.write(|_| 0);
    cleared_dst.write(|_| 0);
    let both = List::default().copy(src, dst).clear(cleared, CLEAR);
    let lists = [
        both.copy(cleared, cleared_dst).end(),
        List::default().copy(src, dst).end(),
        List::default()
            .clear_from(src, PAGE / 2, CLEAR)
            .copy(src, dst)
            .end(),
    ];
    let bit = |yes: bool, bit: u32| if yes { bit } else { 0 };
    let done = host.wait(host.submit(0, &lists[0]), 2_000_000_000);
    let right = dst.holds(|i| 0x5eed_0000 ^ i) && cleared_dst.holds(|_| CLEAR);
    let mut said = bit(done, PN_CONF_ALIAS_DONE1) | bit(done && right, PN_CONF_ALIAS_RIGHT1);
    src.write(|i| 0x1234_5600 + i);
    let done = host.wait(host.submit(0, &lists[1]), 2_000_000_000);
    let right = dst.holds(|i| 0x1234_5600 + i);
    src.write(|i| 0x7a11_0000 + i);
    let done = done && host.wait(host.submit(0, &lists[2]), 2_000_000_000);
    let both = |i| match i {
        i if i < WORDS as u32 / 2 => 0x7a11_0000 + i,
        _ => CLEAR,
    };
    let (read, back) = (dst.holds(both), src.holds(both));
    if right && done && !(read && back) {
        log(format_args!(
            "[RED] vk: mem.alias: a page the CPU and the GPU write in one submission: the GPU read it {}, the game reads it {}",
            if read { "right" } else { "WRONG" },
            if back { "right" } else { "WRONG" },
        ));
    }
    let right = right && read && back;
    said |= bit(done, PN_CONF_ALIAS_DONE2) | bit(done && right, PN_CONF_ALIAS_RIGHT2);
    if said & PN_CONF_ALIAS_DONE1 == 0 || !done {
        std::mem::forget(lists); // the replay may still read them
    }
    said
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Case {
    Whole,
    Cut,
    Chain,
    Wrap,
}

struct Waits<'a> {
    host: &'a PnVkbConfHost,
    base: *mut u8,
    /// Kept until the last fence is done.
    lists: Vec<List>,
}

impl Waits<'_> {
    /// Event words, 64 bytes apart, before the pages.
    fn word(&self, i: usize) -> &AtomicU32 {
        assert!(i < 256);
        // SAFETY: inside the pool's first 16 KiB, aligned; the replay writes it as a whole word.
        unsafe { AtomicU32::from_ptr(self.base.add(64 * i).cast()) }
    }

    /// A slot's page: what its producer writes, the copy of it, and the copy's copy.
    fn page(&self, slot: usize, i: usize) -> Page {
        assert!(slot < SLOTS && i < 3);
        // SAFETY: under 64 pages, inside the pool.
        unsafe { Page::of(self.base, 16 + 3 * slot + i) }
    }

    fn round(&mut self, case: Case, r: u32) -> Result<(), String> {
        let first = 0u32.wrapping_sub(ROUNDS); // (two are added a round)
        let value = |slot: usize| ((case as u32 + 1) << 24) | (r << 8) | slot as u32;
        let (mut front, mut behind, mut producers) = (vec![], vec![], vec![]);
        for slot in 0..SLOTS {
            let at = 2 * (case as usize * SLOTS + slot);
            let (made, met) = (self.word(at), self.word(at + 1));
            let [src, one, two] = [0, 1, 2].map(|i| self.page(slot, i));
            let clear = |list: List| list.clear(src, value(slot));
            let list = List::default;
            let (consumer, after, producer) = match case {
                Case::Whole => (
                    list().wait(made, EQUAL, r).copy(src, one),
                    list().copy(one, two),
                    clear(list()).signal(made, WRITE, r),
                ),
                Case::Cut => (
                    list()
                        .signal(met, WRITE, r)
                        .wait(made, EQUAL, r)
                        .copy(src, one),
                    list().copy(one, two),
                    clear(list().wait(met, EQUAL, r)).signal(made, WRITE, r),
                ),
                Case::Chain => (
                    list()
                        .wait(made, EQUAL, r)
                        .copy(src, one)
                        .signal(met, WRITE, r),
                    list().wait(met, EQUAL, r).copy(one, two),
                    clear(list()).signal(made, WRITE, r),
                ),
                Case::Wrap => {
                    if r == 1 {
                        made.store(first, SeqCst);
                    }
                    let target = first.wrapping_add(2 * r - 1);
                    (
                        list().wait(made, GEQUAL_WRAP, target).copy(src, one),
                        list().copy(one, two),
                        clear(list()).signal(made, ADD, 2),
                    )
                }
            };
            front.push(consumer.end());
            behind.push(after.end());
            producers.push(producer.end());
        }
        if case == Case::Chain {
            for list in &behind {
                self.host.submit(2, list);
            }
        }
        for (list, after) in front.iter().zip(&behind) {
            self.host.submit(0, list);
            if case != Case::Chain {
                self.host.submit(0, after);
            }
        }
        let mut last = 0;
        for list in &producers {
            last = self.host.submit(1, list);
        }
        self.lists = [front, behind, producers].into_iter().flatten().collect();
        if !self.host.wait(last, TIMEOUT) {
            return Err(format!("{case:?} round {r}: not done after 3 s"));
        }
        for slot in 0..SLOTS {
            for i in 1..3 {
                let (page, want) = (self.page(slot, i), value(slot));
                if !page.holds(|_| want) {
                    let got = page.first();
                    return Err(format!(
                        "{case:?} round {r} slot {slot} copy {i}: {got:08x}, want {want:08x} (replayed before its producer?)"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Whether the GPU, not the replay, waited for the CPU.
    fn cpu_round(&mut self, r: u32) -> Result<bool, String> {
        let (word, page, value) = (self.word(200), self.page(0, 1), 0xcc00_0000 | r);
        let list = List::default()
            .wait(word, EQUAL, r)
            .clear(page, value)
            .end();
        let fence = self.host.submit(0, &list);
        std::thread::sleep(Duration::from_millis(5));
        // SAFETY: the host's functions.
        let [queued, done] = [self.host.queued, self.host.done].map(|f| unsafe { f() } >= fence);
        let early = done || page.first() == value;
        self.word(200).store(r, SeqCst);
        // SAFETY: as above.
        unsafe { (self.host.signalled)() };
        self.lists = vec![list];
        if !self.host.wait(fence, TIMEOUT) {
            return Err(format!("cpu round {r}: not done after the CPU signalled"));
        }
        match (early, page.holds(|_| value)) {
            (true, _) => Err(format!("cpu round {r}: done before the CPU signalled")),
            (_, false) => Err(format!("cpu round {r}: done and not written")),
            _ => Ok(queued),
        }
    }

    fn stuck_round(&mut self, r: u32) -> Result<(), String> {
        let (page, value) = (self.page(0, 1), 0xdd00_0000 | r);
        let list = List::default().wait(self.word(201), EQUAL, 999);
        let list = list.clear(page, value).end();
        let fence = self.host.submit(0, &list);
        self.lists = vec![list];
        if !self.host.wait(fence, TIMEOUT) || !page.holds(|_| value) {
            return Err(format!(
                "stuck round {r}: the wait for its fence did not release it"
            ));
        }
        Ok(())
    }

    fn all(&mut self) -> Result<String, String> {
        for case in [Case::Whole, Case::Cut, Case::Chain, Case::Wrap] {
            for r in 1..=ROUNDS {
                let before = self.host.counts();
                self.round(case, r)?;
                let n = self.host.counts().since(before);
                let told = |e| format!("{case:?} round {r}: {e}");
                n.no_early(None).map_err(told)?;
                // the first consumer is always reached before its producer
                let as_meant = match case {
                    Case::Cut => n.parked - n.whole,
                    _ => n.whole,
                };
                if as_meant == 0 {
                    return Err(told("no queue was parked as it should be".into()));
                }
            }
        }
        let mut gated = 0;
        for r in 1..=CPU_ROUNDS {
            let before = self.host.counts();
            gated += u32::from(self.cpu_round(r)?);
            let n = self.host.counts().since(before);
            n.no_early(None)
                .map_err(|e| format!("cpu round {r}: {e}"))?;
        }
        for r in 1..=STUCK_ROUNDS {
            let before = self.host.counts();
            self.stuck_round(r)?;
            let n = self.host.counts().since(before);
            n.no_early(Some(PN_QUEUE_WHY_CPU_WAIT))
                .map_err(|e| format!("stuck round {r}: {e}"))?;
            if n.early[PN_QUEUE_WHY_CPU_WAIT as usize] == 0 {
                return Err(format!("stuck round {r}: nobody let it go on, and it did"));
            }
        }
        Ok(format!(
            "4 orders of {ROUNDS} rounds with {SLOTS} waiting, {CPU_ROUNDS} waits for the CPU ({gated} by the GPU), {STUCK_ROUNDS} for nobody"
        ))
    }
}

/// `queue.waits`: whether every result was right; the text says what was run or what was wrong.
///
/// # Safety
/// `host`'s functions are the replay's; `base` is `PN_CONF_WAITS_BYTES` zeroes of a pool of the game's; `text` has room for
/// `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_waits(
    host: &PnVkbConfHost,
    base: *mut u8,
    text: *mut c_char,
    cap: usize,
) -> bool {
    let mut waits = Waits {
        host,
        base,
        lists: vec![],
    };
    let said = waits.all();
    if said.is_err() {
        std::mem::forget(waits.lists); // the replay may still read them
    }
    // SAFETY: the caller's room.
    unsafe { put_text(said.as_ref().unwrap_or_else(|e| e), text, cap) };
    said.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_scheduler::queue_sched::*;
    use std::cell::Cell;
    use std::ffi::CStr;
    use std::ptr::null_mut;

    /// How the replay is wrong.
    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        None,
        /// Every wait passes, as with `DM_VK_EVENT_WAIT=0`.
        InOrder,
        /// `GEQUAL_WRAP` holds for the very value only.
        WrapIsEqual,
        /// `ADD` writes.
        AddWrites,
        /// Parked queues go on when they are given up, not after their producer.
        NeverPolls,
        /// A CPU wait releases nothing: the park time does.
        OnlyTime,
    }

    impl Fault {
        /// The wait mode the scheduler is told.
        fn mode(self, mode: u32) -> u32 {
            match self {
                Fault::WrapIsEqual => EQUAL,
                _ => mode,
            }
        }
    }

    /// The real scheduler over a replay without a GPU. A signal is in flight until somebody waits.
    struct Replay {
        sched: PnQueueSched,
        fault: Fault,
        fence: u64,
        done: u64,
    }

    /// A submission, and where its list goes on.
    #[repr(C)]
    struct Submission {
        sub: PnQueueSub,
        at: usize,
    }

    thread_local!(static REPLAY: Cell<*mut Replay> = const { Cell::new(null_mut()) });

    fn at<T>(address: usize) -> *mut T {
        std::ptr::with_exposed_provenance_mut(address)
    }

    /// Replays a submission up to its end or a wait that does not hold (true).
    unsafe extern "C" fn run(ctx: *mut c_void, sub: *mut PnQueueSub) -> bool {
        let (r, s) = (ctx.cast::<Replay>(), sub.cast::<Submission>());
        // SAFETY: the test's replay and submission, the check's own records and the memory they name.
        unsafe {
            let (sched, fault) = (&raw mut (*r).sched, (*r).fault);
            let parked = loop {
                let head = at::<u64>((*s).at).read();
                let payload = (*s).at + 8;
                let mut parks = false;
                match head as u32 {
                    OP_END => break false,
                    OP_WAIT_EVENT => {
                        let w = at::<PWaitEvent>(payload).read();
                        let (word, mode) = (w.val as usize, fault.mode(w.mode));
                        parks = fault != Fault::InOrder
                            && !pn_sched_queue_wait_event(sched, word, mode, w.value);
                    }
                    OP_SIGNAL_EVENT => {
                        let e = at::<PSignalEvent>(payload).read();
                        let mode = if fault == Fault::AddWrites {
                            WRITE
                        } else {
                            e.mode
                        };
                        let word = e.val as usize;
                        pn_sched_queue_signal(sched, word, mode, e.value);
                        at::<u32>(word).write(pn_sched_queue_value(sched, word));
                    }
                    OP_CLEAR_BUF => {
                        let c = at::<PClearBuf>(payload).read();
                        let to = at::<u32>(c.addr as usize);
                        (0..c.size as usize / 4).for_each(|i| to.add(i).write(c.value));
                    }
                    OP_COPY_B2B => {
                        let c = at::<PCopyB2b>(payload).read();
                        let from = at::<u32>(c.src as usize);
                        at::<u32>(c.dst as usize).copy_from(from, c.size as usize / 4);
                    }
                    op => panic!("op {op}"),
                }
                (*s).at += (head >> 32) as usize;
                if parks {
                    break true;
                }
            };
            pn_sched_queue_commit(sched, (*sub).fence, !parked);
            parked
        }
    }
    unsafe extern "C" fn release(_: *mut c_void, sub: *mut PnQueueSub) {
        // SAFETY: `submit`'s box.
        drop(unsafe { Box::from_raw(sub.cast::<Submission>()) });
    }
    unsafe extern "C" fn read(_: *mut c_void, word: usize) -> u32 {
        // SAFETY: an event word of the check's pool.
        unsafe { at::<u32>(word).read() }
    }
    unsafe extern "C" fn effects(ctx: *mut c_void) -> u64 {
        // SAFETY: the test's replay.
        unsafe { (*ctx.cast::<Replay>()).done }
    }

    unsafe extern "C" fn submit(serial: u64, list: *const u8) -> u64 {
        let r = REPLAY.get();
        // SAFETY: the test's replay; a submission is plain numbers; the check's own records.
        unsafe {
            (*r).fence += 1;
            let mut s: Box<Submission> = Box::new(std::mem::zeroed());
            (s.sub.serial, s.sub.fence) = (serial, (*r).fence);
            s.at = list.expose_provenance();
            // as `fence_syncs` finds a wait nothing is signalled before
            if at::<u32>(s.at).read() == OP_WAIT_EVENT && (*r).fault != Fault::InOrder {
                let w = at::<PWaitEvent>(s.at + 8).read();
                s.sub.w0kind = PN_QUEUE_WAIT_EVENT;
                (s.sub.w0word, s.sub.w0value) = (w.val as usize, w.value);
                s.sub.w0mode = (*r).fault.mode(w.mode);
            }
            pn_sched_queue_submit(&raw mut (*r).sched, Box::into_raw(s).cast());
            if (*r).fault != Fault::NeverPolls {
                pn_sched_queue_poll(&raw mut (*r).sched);
            }
            (*r).fence
        }
    }
    unsafe extern "C" fn wait(_: u64, _: u64) -> bool {
        let r = REPLAY.get();
        // SAFETY: the test's replay.
        unsafe {
            let why = match (*r).fault {
                Fault::OnlyTime => PN_QUEUE_WHY_TIMEOUT,
                _ => PN_QUEUE_WHY_CPU_WAIT,
            };
            pn_sched_queue_force_all(&raw mut (*r).sched, why);
            (*r).done = (*r).fence;
        }
        true
    }
    unsafe extern "C" fn done() -> u64 {
        // SAFETY: the test's replay.
        unsafe { (*REPLAY.get()).done }
    }
    unsafe extern "C" fn signalled() {
        // SAFETY: the test's replay.
        unsafe { pn_sched_queue_poll(&raw mut (*REPLAY.get()).sched) };
    }

    /// `f` with a host over a replay that is wrong in this way, and `bytes` zeroes.
    fn with<T>(fault: Fault, bytes: usize, f: impl FnOnce(&PnVkbConfHost, *mut u8) -> T) -> T {
        // SAFETY: a scheduler is all zeroes and its callbacks.
        let mut sched: PnQueueSched = unsafe { std::mem::zeroed() };
        sched.run = Some(run);
        sched.release = Some(release);
        sched.read = Some(read);
        sched.done = Some(effects);
        let replay = Box::into_raw(Box::new(Replay {
            sched,
            fault,
            fence: 0,
            done: 0,
        }));
        // SAFETY: just made, and given back below.
        unsafe { (*replay).sched.ctx = replay.cast() };
        REPLAY.set(replay);
        let host = PnVkbConfHost {
            submit,
            wait,
            queued: done,
            done,
            signalled,
            // SAFETY: as above.
            sched: unsafe { (&raw const (*replay).sched).cast() },
            queues: [7, 8, 9],
        };
        let mut pool = vec![0u64; bytes / 8];
        pool.as_mut_ptr().expose_provenance();
        let said = f(&host, pool.as_mut_ptr().cast());
        // SAFETY: the box from above.
        drop(unsafe { Box::from_raw(replay) });
        said
    }

    fn waits(fault: Fault) -> Result<String, String> {
        with(fault, PN_CONF_WAITS_BYTES, |host, base| {
            let mut text = [0; 200];
            // SAFETY: a pool, the test's replay and room for the text.
            let (right, text) = unsafe {
                let right = pn_vkb_conf_waits(host, base, text.as_mut_ptr(), text.len());
                (right, CStr::from_ptr(text.as_ptr()).to_string_lossy())
            };
            if right {
                Ok(text.into())
            } else {
                Err(text.into())
            }
        })
    }

    #[test]
    fn a_right_replay_passes_and_each_fault_is_told() {
        let said = waits(Fault::None);
        assert!(
            said.as_ref().is_ok_and(|t| t.contains("(0 by the GPU)")),
            "{said:?}"
        );
        for (fault, told) in [
            (
                Fault::InOrder,
                "Whole round 1 slot 0 copy 1: 00000000, want 01000100",
            ),
            (Fault::WrapIsEqual, "Wrap round 1: 1 times"),
            (Fault::AddWrites, "Wrap round 2 slot 0 copy 1: 04000100"),
            (Fault::NeverPolls, "Whole round 1: 1 times"),
            (Fault::OnlyTime, "stuck round 1: 1 parks ran out"),
        ] {
            let said = waits(fault);
            assert!(
                said.as_ref().is_err_and(|t| t.starts_with(told)),
                "{told}: {said:?}"
            );
        }
    }

    #[test]
    fn a_pool_is_copied_and_cleared() {
        // SAFETY: four pages and the test's replay.
        let said = with(Fault::None, 4 * PAGE, |host, base| unsafe {
            pn_vkb_conf_alias(host, base)
        });
        assert_eq!(said, 15);
    }
}
