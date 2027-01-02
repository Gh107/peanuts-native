// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The samples-passed counter: Vulkan's occlusion queries behind the game's counter reports, and the ones that prove rule L6.
//!
//! A query cannot span passes, so a segment of the count, from one report to the next, is as many queries as the passes it
//! has draws in. The completion thread adds a segment up once its submission is done and gives its queries back, in order,
//! as they were taken from the ring. What has no result counts as visible: a draw without a query (the ring was full), one
//! the replay skipped, a query without a result. A draw a render condition leaves out does not. The rules are in
//! peanuts-docs/reference/rendering.md, Samples-passed reports.
//!
//! The queries follow those of Swap2-Native, whose contributors published them under the MIT licence in 2026 (NOTICE).

use super::vk::{Device, Handle, QueryPoolInfo, RESULT_AVAILABILITY};
use super::{EXEC, PnVkbExecHost};
use crate::diag::PnVkbEffect;
use rt_rendergraph::{pn_rg_l6_bind, pn_rg_l6_complete, pn_rg_l6_refuse_last};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Mutex, PoisonError};

/// Queries in the ring, results read at a time, and the queries behind the ring that prove rule L6.
pub(super) const RING: u32 = 16384;
const BATCH: usize = 256;
const PROOFS: u32 = 256;
/// Effect `r#type` base for `DM_VK_OQ_COND`: `+ mode` (`0` = equal, `1` = not equal).
pub(super) const OQ_AS_COND: u32 = 0x100;
/// Adaptive occlusion culling hysteresis parameters (`DM_VK_OQ_AUTO`, gated on `TU_OQ_WFI=2`).
pub(super) const OQA_EVERY: u64 = 120;
pub(super) const OQA_PROBE: u64 = 8;
pub(super) const OQA_WIN: u64 = 60;
pub(super) const OQA_MIN_BLOCKS: u64 = 250;
pub(super) const OQA_ON_PCT: u64 = 38;
pub(super) const OQA_OFF_PCT: u64 = 35;

/// Hysteresis state machine deciding when occlusion queries pay for themselves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct OqAutoState {
    pub on: bool,
    window_frame: u64,
    last_frame: u64,
    window_read: u64,
    window_skip_draws: u64,
}

impl OqAutoState {
    /// Returns `(skip_counting_now, transition)` where `transition` is `Some(new_on)` on a switch.
    pub(super) fn evaluate(&mut self, frame: u64, gread: u64, gskipd: u64) -> (bool, Option<bool>) {
        let mut transition = None;
        if frame != self.last_frame {
            self.last_frame = frame;
            let elapsed = frame.saturating_sub(self.window_frame);
            let window_len = if self.on { OQA_WIN } else { OQA_EVERY };
            if elapsed >= window_len {
                let rd = gread.saturating_sub(self.window_read);
                let dr = gskipd.saturating_sub(self.window_skip_draws);
                let min_blocks =
                    OQA_MIN_BLOCKS.saturating_mul(if self.on { elapsed } else { OQA_PROBE });
                let pct = if self.on { OQA_OFF_PCT } else { OQA_ON_PCT };
                let now = rd >= min_blocks && dr.saturating_mul(100) >= rd.saturating_mul(pct);
                if now != self.on {
                    transition = Some(now);
                }
                self.on = now;
                self.window_frame = frame;
                self.window_read = gread;
                self.window_skip_draws = gskipd;
            }
        }
        let off = !self.on && frame.saturating_sub(self.window_frame) >= OQA_PROBE;
        (off, transition)
    }
}

/// `VK_IMAGE_ASPECT_COLOR_BIT` for [`oq_sysmem_aspect`].
pub const PN_VKB_OQS_COLOR: u32 = 1;
/// `VK_IMAGE_ASPECT_DEPTH_BIT` for [`oq_sysmem_aspect`].
pub const PN_VKB_OQS_DEPTH: u32 = 2;

/// The feedback loop aspect a draw adds for its pass's occlusion query (0: none).
///
/// Occlusion queries in system memory on a tiler (`DM_VK_OQ_SYSMEM`, `vka_draw.c` `draw_body`,
/// `rt-vk-backend` `exec/queries.rs`):
///
/// On Adreno 7xx (the sample-count events of `CP_EVENT_WRITE7`) Turnip's autotuner counts each
/// render pass's samples with its own pair of `ZPASS_DONE` events around the pass, and an
/// occlusion query begun inside the pass puts its pair inside that one. Mesa's current
/// `tu_autotune.cc` and `tu_query_pool.cc` add a closing event to each pair for that case,
/// "preventing firmware from misbehaving due to nested events"; a Turnip build without that
/// change may read such queries wrong (Batman: Arkham Knight read 0 samples for about 9.5 of
/// 10.7 reports a frame, `peanuts-docs/reference/rendering.md`). Turnip skips the autotuner,
/// and renders in system memory, for a pass in which the attachment feedback loop is announced
/// (`rp.disable_gmem`), so the pass where a query begins announces it once, on the draw that
/// begins the query. Whether this is the cause of the zero counts is not established: the switch
/// is off unless set, for an A/B (the counted reports that read 0, `DM_VK_STATS`).
///
/// Parameters:
/// - `mode`: `DM_VK_OQ_SYSMEM` (`0` off, `1` where the backend's default says so, `2` on any driver).
/// - `backend_on`: the HAL's `oq_sysmem` default (`vka_hal_defaults`: Turnip).
/// - `fb_loop`: the device announces feedback loops (`V.fb_loop`).
/// - `begins`: this draw begins an occlusion query (`pn_vkb_oq_will_begin`).
/// - `done`: an earlier draw of the pass announced it already (once is enough: the driver keeps
///   the pass out of tile memory).
/// - `has_color` / `has_depth`: the pass has a colour / depth attachment (the aspect named must
///   be one it has).
pub fn oq_sysmem_aspect(
    mode: u32,
    backend_on: bool,
    fb_loop: bool,
    begins: bool,
    done: bool,
    has_color: bool,
    has_depth: bool,
) -> u32 {
    if !(mode == 2 || (mode == 1 && backend_on)) || !fb_loop || !begins || done {
        return 0;
    }
    if has_color {
        PN_VKB_OQS_COLOR
    } else if has_depth {
        PN_VKB_OQS_DEPTH
    } else {
        0
    }
}

/// The counter. The replay thread alone changes what is not said to be shared.
#[derive(Debug)]
pub(super) struct Counter {
    /// 1 counted; 0 the constant 1; -1 not decided yet.
    state: AtomicI32,
    pool: AtomicU64,
    /// A reset came, or a report without one: draws count.
    counting: AtomicBool,
    /// The count of the segment starts from 0: a reset since the last report.
    fresh: AtomicBool,
    /// A query is active in the open pass.
    open: AtomicBool,
    /// Segment muted by `DM_VK_OQ_COND`: its draws start no query and its report reads the condition.
    muted: AtomicBool,
    /// Render condition counter address captured by `DM_VK_OQ_COND` (`0` = none).
    cond_addr: AtomicU64,
    cond_mode: AtomicU32,
    cond_draws0: AtomicU64,
    /// `1 + draws_seen` when conditioning ended (`0` = still active).
    cond_draws_end: AtomicU64,
    draws_seen: AtomicU64,
    /// `q_seq + 1` when `draw` just opened a fresh `RING` query that has not yet seen another draw or `close`.
    fresh_oq: AtomicU64,
    /// Draws of the segment that count 1 sample each.
    lost: AtomicU32,
    /// The next query by its number, and the segment's first.
    head: AtomicU64,
    first: AtomicU64,
    /// Shared: monotonic high-water mark cached on the replay thread to avoid `Acquire` loads on the hot path.
    ready_cached: AtomicU64,
    /// Shared: monotonic proof high-water mark cached on the replay thread.
    proof_ready_cached: AtomicU64,
    /// Direct OQ predicate buffer range (`lo..copied`) copied at submission flush.
    oq_pred_lo: AtomicU64,
    oq_pred_copied: AtomicU64,
    /// `TU_OQ_WFI=2` active: batch contiguous 32-bit query copies in `vkCmdCopyQueryPoolResults`.
    tu_oq_wfi2: AtomicBool,
    /// Current replay frame counter for `DM_VK_OQ_AUTO`.
    frame: AtomicU64,
    /// Hysteresis controller state for `DM_VK_OQ_AUTO`.
    auto_state: Mutex<OqAutoState>,
    /// Lock-free mirror of `auto_state.on` read by `add_up` on the completion thread.
    auto_on: AtomicBool,
    /// The same for the queries of rule L6, and the generation of the one that is active.
    proof_head: AtomicU64,
    proof: AtomicU64,
    generation: AtomicU32,
    rules: Proofs,
    stats: Stats,
    /// Completion-thread-written state on its own cache line to avoid false sharing with replay-thread updates.
    shared: SharedLine,
}

#[repr(align(64))]
#[derive(Debug)]
struct SharedLine {
    /// Shared: queries below it are reset and may begin (written by completion thread).
    ready: AtomicU64,
    /// Shared: proof queries below it are reset and may begin (written by completion thread).
    proof_ready: AtomicU64,
    /// Shared: the count so far. Another thread may run a submission's effects (`vka_fence_cpu`).
    total: Mutex<u64>,
    /// Shared: L6 proof bindings piggybacked onto active `RING` occlusion queries (lock after `total`).
    shared_proofs: Mutex<VecDeque<SharedProof>>,
    unavailable: AtomicU64,
    zero: AtomicU64,
}

/// An L6 proof piggybacked on a game `RING` occlusion query (FIFO ordered by `q_seq`).
#[derive(Clone, Copy, Debug)]
struct SharedProof {
    q_seq: u64,
    slot: u32,
    generation: u32,
    proof_seq: u64,
}

/// Rule L6's side of a proof: takes a query's place for the draw asked last, and what the query counted (`u64::MAX`: no
/// result).
#[derive(Clone, Copy, Debug)]
pub(super) struct Proofs {
    pub bind: fn(u32, &mut u32) -> bool,
    pub complete: fn(u32, u32, u64),
}

impl Proofs {
    pub const RULE_L6: Self = Self {
        bind: |slot, generation| {
            // SAFETY: a result of its own.
            unsafe { pn_rg_l6_bind(slot, generation) }
        },
        complete: |slot, generation, samples| pn_rg_l6_complete(slot, generation, samples),
    };
}

/// Counts for the statistics line (replay-thread-owned; completion-thread counts live in [`SharedLine`]).
#[derive(Debug)]
struct Stats {
    resets: AtomicU64,
    reports: AtomicU64,
    constant: AtomicU64,
    queries: AtomicU64,
    full: AtomicU64,
    skipped: AtomicU64,
    system_memory: AtomicU64,
    /// The most queries in flight since the last line.
    flying: AtomicU64,
}

/// Adds to a counter only this thread changes.
fn add(counter: &AtomicU64, n: u64) {
    counter.store(counter.load(Relaxed) + n, Relaxed);
}

fn tu_oq_wfi2_effective(fell_back: bool, wait_skip: bool, env: Option<bool>) -> bool {
    !fell_back && env.unwrap_or(wait_skip)
}

impl Counter {
    pub const fn new(rules: Proofs) -> Self {
        Self {
            state: AtomicI32::new(-1),
            pool: AtomicU64::new(0),
            counting: AtomicBool::new(false),
            fresh: AtomicBool::new(false),
            open: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            cond_addr: AtomicU64::new(0),
            cond_mode: AtomicU32::new(0),
            cond_draws0: AtomicU64::new(0),
            cond_draws_end: AtomicU64::new(0),
            draws_seen: AtomicU64::new(0),
            fresh_oq: AtomicU64::new(0),
            lost: AtomicU32::new(0),
            head: AtomicU64::new(0),
            first: AtomicU64::new(0),
            ready_cached: AtomicU64::new(0),
            proof_ready_cached: AtomicU64::new(0),
            oq_pred_lo: AtomicU64::new(0),
            oq_pred_copied: AtomicU64::new(0),
            tu_oq_wfi2: AtomicBool::new(false),
            frame: AtomicU64::new(0),
            auto_state: Mutex::new(OqAutoState {
                on: false,
                window_frame: 0,
                last_frame: 0,
                window_read: 0,
                window_skip_draws: 0,
            }),
            auto_on: AtomicBool::new(false),
            proof_head: AtomicU64::new(0),
            proof: AtomicU64::new(0),
            generation: AtomicU32::new(0),
            rules,
            stats: Stats {
                resets: AtomicU64::new(0),
                reports: AtomicU64::new(0),
                constant: AtomicU64::new(0),
                queries: AtomicU64::new(0),
                full: AtomicU64::new(0),
                skipped: AtomicU64::new(0),
                system_memory: AtomicU64::new(0),
                flying: AtomicU64::new(0),
            },
            shared: SharedLine {
                ready: AtomicU64::new(0),
                proof_ready: AtomicU64::new(0),
                total: Mutex::new(0),
                shared_proofs: Mutex::new(VecDeque::new()),
                unavailable: AtomicU64::new(0),
                zero: AtomicU64::new(0),
            },
        }
    }

    /// Returns a monotonic lower bound on `shared.ready` that is strictly greater than `seq` if
    /// available, reloading with `Acquire` only when `ready_cached` is exhausted.
    #[inline]
    fn ready_for(&self, seq: u64) -> u64 {
        let cached = self.ready_cached.load(Relaxed);
        if seq < cached {
            return cached;
        }
        let fresh = self.shared.ready.load(Acquire);
        self.ready_cached.store(fresh, Relaxed);
        fresh
    }

    /// Same monotonic cache for `shared.proof_ready`.
    #[inline]
    fn proof_ready_for(&self, seq: u64) -> u64 {
        let cached = self.proof_ready_cached.load(Relaxed);
        if seq < cached {
            return cached;
        }
        let fresh = self.shared.proof_ready.load(Acquire);
        self.proof_ready_cached.store(fresh, Relaxed);
        fresh
    }

    /// Whether samples are counted, decided at the first question.
    pub fn on(&self, h: &PnVkbExecHost, d: Option<&Device>) -> bool {
        let state = self.state.load(Relaxed);
        if state >= 0 {
            return state == 1;
        }
        let made = self.make(h, d);
        self.state.store(made.into(), Relaxed);
        made
    }

    #[cold]
    fn make(&self, h: &PnVkbExecHost, d: Option<&Device>) -> bool {
        self.make_with_env(h, d, rt_config::pn_rt_config_occlusion_env_set())
    }

    #[cold]
    fn make_with_env(&self, h: &PnVkbExecHost, d: Option<&Device>, env_set: bool) -> bool {
        let env_on = h.cfg().is_none_or(|c| c.exec.occlusion);
        if !env_on {
            h.log("occlusion queries: off (DM_VK_OCCLUSION=0 or DM_VK_NO_OCCLUSION=1): every samples-passed report writes 1".into());
            return false;
        }
        if !env_set && d.is_some_and(|d| rt_gpu_hal::oq_off_default_u8(d.d.backend)) {
            h.log("occlusion queries: off by default on this GPU (DM_VK_OCCLUSION=1 to enable): every samples-passed report writes 1".into());
            return false;
        }
        let Some(d) = d else {
            h.red("occlusion queries: no device: every samples-passed report writes 1".into());
            return false;
        };
        if !d.d.host_query_reset || d.own.reset.is_none() {
            h.red("occlusion queries: the device has no host query reset: every samples-passed report writes 1".into());
            return false;
        }
        let ready =
            d.fns.begin_query.is_some() && d.fns.end_query.is_some() && d.own.results.is_some();
        let pool = if ready {
            d.pool(QueryPoolInfo::OCCLUSION, RING + PROOFS)
        } else {
            Err(-8)
        };
        let pool = match pool {
            Ok(pool) => pool,
            Err(r) => {
                h.red(format!(
                    "occlusion queries: no query pool ({r}): every samples-passed report writes 1"
                ));
                return false;
            }
        };
        d.reset(pool, 0, RING + PROOFS);
        self.pool.store(pool, Relaxed);
        self.shared.ready.store(RING.into(), Release);
        self.shared.proof_ready.store(PROOFS.into(), Release);
        let precise = if d.d.precise {
            "precise counts"
        } else {
            "not precise: a nonzero count for any sample"
        };
        h.log(format!("occlusion queries: counted on the GPU ({precise}; a ring of {RING}; DM_VK_OCCLUSION=0: the constant 1)"));
        let forced = h.live().map_or(0, |l| l.oq_sysmem.load(Relaxed)) as i32;
        if forced != 0 {
            let effect = if !d.d.feedback_loops {
                "no effect (no attachment feedback loop dynamic state on this device)"
            } else if forced == 2 || d.d.system_memory {
                "a pass where a query begins is announced as a feedback loop (a tiler renders it in system memory, Turnip without its autotuner)"
            } else {
                "no effect (the driver is not Turnip; 2: any driver)"
            };
            h.log(format!(
                "occlusion queries: DM_VK_OQ_SYSMEM={forced}: {effect}"
            ));
        }
        let wfi2 = tu_oq_wfi2_effective(
            crate::custom_driver::fell_back(),
            crate::custom_driver::query_wait_skip(),
            rt_config::tu_oq_wfi_env(),
        );
        self.tu_oq_wfi2.store(wfi2, Relaxed);
        if wfi2 {
            h.log(
                "occlusion queries: TU_OQ_WFI=2 active (batched contiguous 32-bit query copy)"
                    .into(),
            );
        }
        true
    }

    #[cfg(test)]
    pub fn stop_counting(&self) {
        self.counting.store(false, Relaxed);
    }

    fn counted(&self) -> bool {
        self.state.load(Relaxed) == 1
    }

    /// A place of the ring, or of the proofs behind it.
    fn begin(&self, d: &Device, cmd: Handle, query: u32, precise: bool) {
        if let Some(begin) = d.fns.begin_query {
            // SAFETY: the replay's own command, for the command buffer it records.
            unsafe { begin(cmd, self.pool.load(Relaxed), query, precise.into()) }
        }
    }

    fn end(&self, d: &Device, cmd: Handle, query: u32) {
        if let Some(end) = d.fns.end_query {
            // SAFETY: as `begin`.
            unsafe { end(cmd, self.pool.load(Relaxed), query) }
        }
    }

    /// Ends the active query.
    pub fn close(&self, d: Option<&Device>, cmd: Handle) {
        if self.open.load(Relaxed) {
            self.fresh_oq.store(0, Relaxed);
            self.open.store(false, Relaxed);
            if let Some(d) = d {
                self.end(d, cmd, place(self.head.load(Relaxed) - 1));
            }
        }
    }

    fn oq_auto_active(&self) -> bool {
        if !self.tu_oq_wfi2.load(Relaxed) {
            return false;
        }
        match rt_config::oq_auto_env() {
            0 => false,
            1 => true,
            _ => crate::custom_driver::query_wait_skip(),
        }
    }

    fn cond_begin(&self, addr: u64, mode: u32, enabled: bool) {
        if self.cond_addr.load(Relaxed) != 0 {
            self.cond_addr.store(0, Relaxed);
            if self.lost.load(Relaxed) == 0 {
                self.lose(1);
            }
            return;
        }
        if enabled
            && addr != 0
            && self.counting.load(Relaxed)
            && self.fresh.load(Relaxed)
            && !self.muted.load(Relaxed)
            && !self.open.load(Relaxed)
            && self.lost.load(Relaxed) == 0
            && self.head.load(Relaxed) == self.first.load(Relaxed)
            && self.draws_seen.load(Relaxed) == self.cond_draws0.load(Relaxed)
        {
            self.muted.store(true, Relaxed);
            self.cond_addr.store(addr, Relaxed);
            self.cond_mode.store(mode, Relaxed);
            self.cond_draws_end.store(0, Relaxed);
        }
    }

    fn cond_end(&self) {
        if self.cond_addr.load(Relaxed) != 0 && self.cond_draws_end.load(Relaxed) == 0 {
            self.cond_draws_end
                .store(self.draws_seen.load(Relaxed).wrapping_add(1), Relaxed);
        }
    }

    /// Whether the next draw begins a query.
    pub fn begins(&self, cmd: Handle) -> bool {
        let head = self.head.load(Relaxed);
        self.counted()
            && self.counting.load(Relaxed)
            && !self.muted.load(Relaxed)
            && !self.open.load(Relaxed)
            && !cmd.is_null()
            && !super::conditions::rc_active()
            && head < self.ready_for(head)
    }

    /// A draw is about to be recorded in the open pass.
    pub fn draw(&self, d: Option<&Device>, cmd: Handle) {
        self.draws_seen
            .store(self.draws_seen.load(Relaxed).wrapping_add(1), Relaxed);
        if !self.counting.load(Relaxed) || self.muted.load(Relaxed) || cmd.is_null() {
            return;
        }
        if self.open.load(Relaxed) {
            if self.fresh_oq.load(Relaxed) != 0 {
                self.fresh_oq.store(0, Relaxed);
            }
            return;
        }
        if super::conditions::rc_active() {
            return;
        }
        let head = self.head.load(Relaxed);
        let ready = self.ready_for(head);
        if head >= ready {
            if self.fresh_oq.load(Relaxed) != 0 {
                self.fresh_oq.store(0, Relaxed);
            }
            self.lose(1);
            add(&self.stats.full, 1);
            return;
        }
        // (`ready` is the ring's length ahead of the oldest query in flight)
        let flying = head + 1 - (self.shared.ready.load(Relaxed) - u64::from(RING));
        if flying > self.stats.flying.load(Relaxed) {
            self.stats.flying.store(flying, Relaxed);
        }
        if let Some(d) = d {
            self.begin(d, cmd, place(head), d.d.precise);
        }
        self.head.store(head + 1, Relaxed);
        self.open.store(true, Relaxed);
        self.fresh_oq.store(head + 1, Relaxed);
        add(&self.stats.queries, 1);
    }

    /// `n` draws of the segment were not recorded: skipped by the replay, or for want of a command buffer.
    pub fn missed(&self, n: u32, skipped: bool) {
        if n != 0 && self.counting.load(Relaxed) {
            self.lose(n);
            if skipped {
                add(&self.stats.skipped, n.into());
            }
        }
    }

    fn lose(&self, draws: u32) {
        self.lost.store(self.lost.load(Relaxed) + draws, Relaxed);
    }

    /// Starts the next segment.
    fn next_segment(&self, fresh: bool, lost: u32) {
        self.first.store(self.head.load(Relaxed), Relaxed);
        self.fresh.store(fresh, Relaxed);
        self.lost.store(lost, Relaxed);
    }

    /// The effect that adds the segment up, and stores it at `addr` unless that is 0.
    fn segment(&self, kind: u32, addr: u64) -> PnVkbEffect {
        PnVkbEffect {
            kind: 5,
            mode: self.fresh.load(Relaxed).into(),
            v: self.lost.load(Relaxed),
            r#type: kind,
            addr,
            q0: self.first.load(Relaxed),
            q1: self.head.load(Relaxed),
        }
    }

    /// The game resets the counter.
    pub fn reset(
        &self,
        h: &PnVkbExecHost,
        d: Option<&Device>,
        cmd: Handle,
        post: impl FnOnce(PnVkbEffect),
    ) {
        add(&self.stats.resets, 1);
        if self.state.load(Relaxed) == 0 || !self.on(h, d) {
            return;
        }
        if self.oq_auto_active() {
            let done_sub = super::completion::pn_vkb_reports_written();
            let lo = self.oq_pred_lo.load(Relaxed);
            let copied = self.oq_pred_copied.load(Relaxed);
            let head = self.head.load(Relaxed);
            let (gread, gskipd) =
                super::predicate::rcg_ring_resolve_and_stats(done_sub, lo, copied, head, RING);
            let frame = self.frame.load(Relaxed);
            let (off, transition) = {
                let mut state = self
                    .auto_state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let res = state.evaluate(frame, gread, gskipd);
                self.auto_on.store(state.on, Release);
                res
            };
            if let Some(now) = transition {
                h.log(format!(
                    "occlusion queries: counting {} at frame {frame} ({gskipd} draws hidden of {gread} blocks tested)",
                    if now { "on" } else { "off" }
                ));
            }
            if off {
                if !self.counting.load(Relaxed) {
                    return;
                }
                self.close(d, cmd);
                let (first, head) = (self.first.load(Relaxed), self.head.load(Relaxed));
                if head > first && !cmd.is_null() {
                    post(PnVkbEffect {
                        kind: 6,
                        q0: first,
                        q1: head,
                        ..PnVkbEffect::default()
                    });
                }
                self.first.store(head, Relaxed);
                self.counting.store(false, Relaxed);
                self.muted.store(false, Relaxed);
                self.fresh.store(false, Relaxed);
                self.lost.store(0, Relaxed);
                self.cond_addr.store(0, Relaxed);
                self.cond_draws_end.store(0, Relaxed);
                return;
            }
        }
        self.close(d, cmd);
        let (first, head) = (self.first.load(Relaxed), self.head.load(Relaxed));
        // the queries since the last report: no report reads them (after a hang they are not given back)
        if head > first && !cmd.is_null() {
            post(PnVkbEffect {
                kind: 6,
                q0: first,
                q1: head,
                ..PnVkbEffect::default()
            });
        }
        self.counting.store(true, Relaxed);
        self.muted.store(false, Relaxed);
        self.cond_addr.store(0, Relaxed);
        self.cond_draws_end.store(0, Relaxed);
        self.cond_draws0
            .store(self.draws_seen.load(Relaxed), Relaxed);
        self.next_segment(true, 0);
    }

    /// The game reports the counter to `addr`. False: the report is the constant 1.
    pub fn report(
        &self,
        h: &PnVkbExecHost,
        d: Option<&Device>,
        cmd: Handle,
        (addr, kind): (u64, u32),
        post: impl FnOnce(PnVkbEffect),
    ) -> bool {
        add(&self.stats.reports, 1);
        // Without a command buffer (a GPU hang: its effects run at once on the CPU) the constant 1, not an empty segment's
        // 0; the segment stays open for the next counted report
        if self.state.load(Relaxed) == 0 || !self.on(h, d) || cmd.is_null() {
            add(&self.stats.constant, 1);
            return false;
        }
        // NVN's counter runs from the queue's start, also in a game that never resets it (UE3 / BioShock Infinite takes the
        // difference of pairs of reports). Started at the first report, the difference is the GPU's count, and the 1 sample
        // it starts with keeps a report read alone from being 0 for nothing drawn yet
        if !self.counting.load(Relaxed) {
            self.counting.store(true, Relaxed);
            self.next_segment(true, 1);
        }
        let mut by = self.cond_addr.load(Relaxed);
        let by_lost = self.lost.load(Relaxed);
        let draws_now = self.draws_seen.load(Relaxed);
        let draws_end = self.cond_draws_end.load(Relaxed);
        let draws0 = self.cond_draws0.load(Relaxed);
        if by != 0 && draws_end != 0 && draws_now.wrapping_add(1) != draws_end {
            by = 0;
        }
        if self.muted.load(Relaxed) && self.lost.load(Relaxed) == 0 {
            self.lose(1);
        }
        self.close(d, cmd);
        let seg = if by == 0 {
            let s = self.segment(kind, addr);
            if addr != 0 && crate::effects::rc_gpu_enabled() {
                let nq = (s.q1 - s.q0).min(u64::from(u32::MAX)) as u32;
                crate::effects::stage_oq_report(addr, s.q0, nq, s.v, s.mode != 0);
            }
            s
        } else if draws_now == draws0 {
            PnVkbEffect {
                kind: 5,
                mode: 1,
                v: by_lost,
                r#type: kind,
                addr,
                q0: 0,
                q1: 0,
            }
        } else {
            PnVkbEffect {
                kind: 5,
                mode: 1,
                v: by_lost,
                r#type: OQ_AS_COND + self.cond_mode.load(Relaxed),
                addr,
                q0: by,
                q1: 0,
            }
        };
        if self.cond_addr.swap(0, Relaxed) != 0 {
            self.muted.store(false, Relaxed);
            self.cond_draws_end.store(0, Relaxed);
        }
        post(seg);
        self.next_segment(false, 0);
        true
    }

    /// The submission ends: its queries go back also where reports are rare, so the ring never fills.
    pub fn flush(&self, d: Option<&Device>, cmd: Handle, post: impl FnOnce(PnVkbEffect)) {
        if !self.counting.load(Relaxed) || cmd.is_null() {
            return;
        }
        self.close(d, cmd);
        let queries = self.head.load(Relaxed) > self.first.load(Relaxed);
        if queries || self.fresh.load(Relaxed) || self.lost.load(Relaxed) != 0 {
            post(self.segment(0, 0));
            self.next_segment(false, 0);
        }
        if crate::effects::rc_gpu_enabled()
            && self.counted()
            && super::predicate::vka_rcg_ready() != 0
            && super::predicate::oq_pred_ready(RING, self.tu_oq_wfi2.load(Relaxed))
        {
            let head = self.head.load(Relaxed);
            let prev_copied = self.oq_pred_copied.load(Relaxed);
            let start = prev_copied.max(head.saturating_sub(u64::from(RING)));
            if prev_copied == 0 && start > 0 {
                self.oq_pred_lo.store(start, Relaxed);
            }
            if head > start
                && super::predicate::copy_oq_queries(
                    cmd,
                    self.pool.load(Relaxed),
                    runs(start, head, RING),
                    self.tu_oq_wfi2.load(Relaxed),
                )
            {
                let copy_sub = super::conditions::current_sub();
                super::predicate::note_oq_copy_sub(copy_sub, head);
                self.oq_pred_copied.store(head, Relaxed);
            }
        }
    }

    /// Whether a query can prove an overwriting draw of rule L6 in this session.
    /// Remains true while game `SAMPLES_PASSED` counting is active so proved `DontCare` loads
    /// stay enabled and measurements piggyback on the pass's fresh precise `RING` query.
    pub fn can_prove(&self, d: Option<&Device>) -> bool {
        self.counted() && d.is_some_and(|d| d.d.precise)
    }

    /// Legacy oracle predicate matching the frozen C reference (`tests/c_exec/inputs.c`
    /// `vka_oq_l6(3, 0)`), which only proved while no `SAMPLES_PASSED` count or query was active.
    #[cfg(test)]
    pub(super) fn can_prove_legacy(&self, d: Option<&Device>) -> bool {
        self.can_prove(d) && !self.counting.load(Relaxed) && !self.open.load(Relaxed)
    }

    fn proof_free(&self, d: Option<&Device>, cmd: Handle) -> bool {
        if !self.can_prove(d) || self.open.load(Relaxed) || cmd.is_null() {
            return false;
        }
        let proof_head = self.proof_head.load(Relaxed);
        if proof_head >= self.proof_ready_for(proof_head) {
            return false;
        }
        if self.counting.load(Relaxed) {
            let head = self.head.load(Relaxed);
            return head < self.ready_for(head);
        }
        true
    }

    /// Begins (or piggybacks onto a fresh `RING` query for) a proof around an L6 candidate draw.
    /// Returns `0..PROOFS` for a dedicated proof-pool slot, `PROOFS..2*PROOFS` for a shared `RING`
    /// proof piggybacked onto the game's occlusion query, or `-1` if unavailable.
    pub fn prove(&self, d: Option<&Device>, cmd: Handle) -> c_int {
        if self.counting.load(Relaxed) {
            let precise = d.is_some_and(|d| d.d.precise);
            if !precise || cmd.is_null() || !self.open.load(Relaxed) {
                return -1;
            }
            let fresh = self.fresh_oq.swap(0, Relaxed);
            if fresh == 0 {
                return -1;
            }
            let proof_seq = self.proof_head.load(Relaxed);
            if proof_seq >= self.proof_ready_for(proof_seq) {
                return -1;
            }
            let slot = (proof_seq % u64::from(PROOFS)) as u32;
            let mut generation = 0;
            if !(self.rules.bind)(slot, &mut generation) {
                return -1;
            }
            let mut shared = self
                .shared
                .shared_proofs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            shared.push_back(SharedProof {
                q_seq: fresh - 1,
                slot,
                generation,
                proof_seq,
            });
            drop(shared);
            self.proof_head.store(proof_seq + 1, Relaxed);
            return (PROOFS + slot) as c_int;
        }
        let Some(d) = d.filter(|d| self.proof_free(Some(d), cmd)) else {
            return -1;
        };
        let head = self.proof_head.load(Relaxed);
        let (slot, mut generation) = ((head % u64::from(PROOFS)) as u32, 0);
        if !(self.rules.bind)(slot, &mut generation) {
            return -1;
        }
        self.generation.store(generation, Relaxed);
        self.begin(d, cmd, RING + slot, true);
        self.proof.store(head, Relaxed);
        self.proof_head.store(head + 1, Relaxed);
        slot as c_int
    }

    pub fn proven(
        &self,
        d: Option<&Device>,
        cmd: Handle,
        slot: u32,
        post: impl FnOnce(PnVkbEffect),
    ) {
        if slot >= PROOFS {
            // Shared RING query: close it right after the first draw so the next draw opens a new
            // query; completion runs in `add_up` when the owning `kind = 5` or `kind = 6` retires.
            self.close(d, cmd);
            return;
        }
        if let Some(d) = d {
            self.end(d, cmd, RING + slot);
        }
        let at = self.proof.load(Relaxed);
        post(PnVkbEffect {
            kind: 8,
            mode: self.generation.load(Relaxed),
            v: slot,
            q0: at,
            q1: at + 1,
            ..PnVkbEffect::default()
        });
    }

    /// The submission that recorded `e` is done; the reports of its time say `ticks`. False: it is no effect of the counter.
    pub fn done(&self, h: &PnVkbExecHost, d: Option<&Device>, e: &PnVkbEffect, ticks: u64) -> bool {
        let ours = matches!(e.kind, 5 | 6 | 8);
        if ours {
            if let Some(d) = d {
                self.add_up(h, d, e, ticks);
            }
        }
        ours
    }

    fn complete_shared(&self, sp: SharedProof, samples: u64) {
        (self.rules.complete)(sp.slot, sp.generation, samples);
        self.shared
            .proof_ready
            .fetch_max(sp.proof_seq + 1 + u64::from(PROOFS), Release);
    }

    fn add_up(&self, h: &PnVkbExecHost, d: &Device, e: &PnVkbEffect, ticks: u64) {
        let mut total = self
            .shared
            .total
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pool = self.pool.load(Relaxed);
        if e.kind == 8 {
            let mut r = [[0; 2]];
            let ok = d.results(pool, RING + e.v, &mut r, RESULT_AVAILABILITY) >= 0;
            let samples = if ok && r[0][1] != 0 {
                r[0][0]
            } else {
                u64::MAX
            };
            (self.rules.complete)(e.v, e.mode, samples);
            d.reset(pool, RING + e.v, 1);
            self.shared
                .proof_ready
                .fetch_max(e.q1 + u64::from(PROOFS), Release);
            return;
        }
        if e.kind == 5 {
            // (the draws that count 1)
            let mut sum = u64::from(e.v);
            let mut cur_q = e.q0;
            let mut shared = self
                .shared
                .shared_proofs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            while let Some(front) = shared.front().copied() {
                if front.q_seq < e.q0 {
                    shared.pop_front();
                    self.complete_shared(front, u64::MAX);
                } else {
                    break;
                }
            }
            for (at, n) in runs(e.q0, e.q1, BATCH as u32) {
                let mut r = [[0; 2]; BATCH];
                let r = &mut r[..n as usize];
                // (no wait: VK_NOT_READY leaves the ones without a result 0)
                let failed = d.results(pool, at, r, RESULT_AVAILABILITY) < 0;
                for &[samples, available] in &*r {
                    let s = if failed || available == 0 {
                        sum = sum.wrapping_add(1);
                        self.shared.unavailable.fetch_add(1, Relaxed);
                        u64::MAX
                    } else {
                        sum = sum.wrapping_add(samples);
                        samples
                    };
                    if let Some(front) = shared.front().copied() {
                        if front.q_seq == cur_q {
                            shared.pop_front();
                            self.complete_shared(front, s);
                        }
                    }
                    cur_q += 1;
                }
            }
            drop(shared);
            if e.r#type >= OQ_AS_COND {
                let vis = match (
                    super::conditions::read_counter_u64(e.q0),
                    super::conditions::read_counter_u64(e.q0.wrapping_add(16)),
                ) {
                    (Some(a), Some(b)) => {
                        if e.r#type == OQ_AS_COND {
                            a == b
                        } else {
                            a != b
                        }
                    }
                    _ => true,
                };
                sum = sum.wrapping_add(u64::from(vis));
            }
            *total = if e.mode != 0 {
                sum
            } else {
                total.wrapping_add(sum)
            };
            // (no address: the end of a submission, not a report)
            if e.addr != 0 {
                if *total == 0 {
                    self.shared.zero.fetch_add(1, Relaxed);
                }
                let out_val = report_out_val(
                    *total,
                    self.oq_auto_active(),
                    self.auto_on.load(Acquire),
                    e.q1 > e.q0 || e.v != 0 || e.r#type >= OQ_AS_COND,
                );
                h.store(e.addr, &[out_val, ticks]);
            }
        } else if e.kind == 6 && e.q1 > e.q0 {
            let mut shared = self
                .shared
                .shared_proofs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            while let Some(front) = shared.front().copied() {
                if front.q_seq >= e.q1 {
                    break;
                }
                shared.pop_front();
                let s = if front.q_seq < e.q0 {
                    u64::MAX
                } else {
                    let mut r = [[0; 2]];
                    let ok = d.results(pool, place(front.q_seq), &mut r, RESULT_AVAILABILITY) >= 0;
                    if ok && r[0][1] != 0 {
                        r[0][0]
                    } else {
                        u64::MAX
                    }
                };
                self.complete_shared(front, s);
            }
            drop(shared);
        }
        if e.q1 > e.q0 {
            for (at, n) in runs(e.q0, e.q1, RING) {
                d.reset(pool, at, n);
            }
            self.shared.ready.store(e.q1 + u64::from(RING), Release);
        }
    }

    /// A pass was announced as a feedback loop for its query. True: the first.
    pub fn system_memory(&self) -> bool {
        add(&self.stats.system_memory, 1);
        self.stats.system_memory.load(Relaxed) == 1
    }

    /// What the statistics' line says: the counts, the state, whether counts are precise, and the most queries in flight since
    /// the last line.
    pub fn stats(&self, d: Option<&Device>) -> ([u64; 9], i32, bool, u64) {
        let s = &self.stats;
        let counts = [
            &s.resets,
            &s.reports,
            &s.constant,
            &s.queries,
            &s.full,
            &s.skipped,
            &self.shared.unavailable,
            &self.shared.zero,
            &s.system_memory,
        ]
        .map(|c| c.load(Relaxed));
        let precise = self.counted() && d.is_some_and(|d| d.d.precise);
        let state = self.state.load(Relaxed);
        (counts, state, precise, s.flying.swap(0, Relaxed))
    }
}

/// Forces non-empty reports to `1` only when `DM_VK_OQ_AUTO` is active and has turned culling
/// off (`!auto_on`). While `auto_on` is true, zero sample counts pass through unchanged.
#[inline]
fn report_out_val(total: u64, auto_active: bool, auto_on: bool, non_empty: bool) -> u64 {
    if auto_active && !auto_on && non_empty {
        1
    } else {
        total
    }
}

/// The place of a query in the ring.
fn place(query: u64) -> u32 {
    (query % u64::from(RING)) as u32
}

/// The queries from `from` up to `to` as places of the ring, in pieces of at most `most` that lie together.
fn runs(from: u64, to: u64, most: u32) -> impl Iterator<Item = (u32, u32)> {
    let mut at = from;
    std::iter::from_fn(move || {
        (at < to).then(|| {
            let first = place(at);
            let n = (to - at).min((RING - first).min(most).into()) as u32;
            at += u64::from(n);
            (first, n)
        })
    })
}

/// Records an effect of the submission being recorded.
fn post(e: PnVkbEffect) {
    EXEC.completion.post(e);
}

/// Whether samples are counted on the GPU (1), or every report is the constant 1 (0). Decided at the first call.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_on() -> c_int {
    let on = super::host().is_some_and(|h| EXEC.counter.on(h, super::device()));
    on.into()
}

/// Whether draws count: the game reset or reported the counter.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_counting() -> bool {
    EXEC.counter.counting.load(Relaxed)
}

/// The pass open in `cmd` ends, or a clear is recorded inside it: the active query ends.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_pass_end(cmd: *mut c_void) {
    if !EXEC.counter.open.load(Relaxed) {
        return;
    }
    EXEC.counter.close(super::device(), cmd);
}

/// Whether [`pn_vkb_oq_draw`] would begin a query.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_will_begin(cmd: *mut c_void) -> c_int {
    EXEC.counter.begins(cmd).into()
}

/// A draw is about to be recorded in the open pass: while counting, the pass's first (or the first after a report or a
/// clear) begins a query.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_draw(cmd: *mut c_void) {
    if !EXEC.counter.counting.load(Relaxed) || cmd.is_null() {
        return;
    }
    if EXEC.counter.open.load(Relaxed) {
        if EXEC.counter.fresh_oq.load(Relaxed) != 0 {
            EXEC.counter.fresh_oq.store(0, Relaxed);
        }
        return;
    }
    EXEC.counter.draw(super::device(), cmd);
}

/// `n` draws of the segment were not recorded, each counted 1 while counting: `skipped`, by the replay, else for want of a
/// command buffer.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_lost(n: u32, skipped: bool) {
    EXEC.counter.missed(n, skipped);
}

/// `ResetCounter(SAMPLES_PASSED)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_reset(cmd: *mut c_void) {
    if EXEC.counter.state.load(Relaxed) == 0 {
        add(&EXEC.counter.stats.resets, 1);
        return;
    }
    if let Some(h) = super::host() {
        EXEC.counter.reset(h, super::device(), cmd, post);
    }
}

/// `ReportCounter(SAMPLES_PASSED)` to `addr`. False: its record is the constant 1, for the caller to post.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_report(cmd: *mut c_void, addr: u64, kind: u32) -> bool {
    if EXEC.counter.state.load(Relaxed) == 0 {
        add(&EXEC.counter.stats.reports, 1);
        add(&EXEC.counter.stats.constant, 1);
        return false;
    }
    super::host().is_some_and(|h| {
        EXEC.counter
            .report(h, super::device(), cmd, (addr, kind), post)
    })
}

/// Whether a query is active in the open pass.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_open() -> bool {
    EXEC.counter.open.load(Relaxed)
}

/// Updates the replay frame index observed by `DM_VK_OQ_AUTO`.
pub(crate) fn oq_set_frame(frame: u64) {
    EXEC.counter.frame.store(frame, Relaxed);
}

/// Notifies the occlusion counter that a render condition opened (`DM_VK_OQ_COND`).
pub(super) fn oq_cond_begin(addr: u64, mode: u32) {
    EXEC.counter
        .cond_begin(addr, mode, rt_config::oq_cond_env());
}

/// Notifies the occlusion counter that conditioning was explicitly enabled/disabled (`mode >= 2`).
pub(super) fn oq_cond_end() {
    EXEC.counter.cond_end();
}

/// Whether query `q_seq` is copied into the direct OQ predicate buffer and not yet overwritten.
pub(super) fn oq_slot_ready(q_seq: u64) -> bool {
    let c = &EXEC.counter;
    let lo = c.oq_pred_lo.load(Relaxed);
    let copied = c.oq_pred_copied.load(Relaxed);
    let head = c.head.load(Relaxed);
    q_seq >= lo && q_seq < copied && head <= q_seq.saturating_add(u64::from(RING))
}

/// The submission recorded into `cmd` ends.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_flush(cmd: *mut c_void) {
    if !EXEC.counter.counting.load(Relaxed) || cmd.is_null() {
        return;
    }
    EXEC.counter.flush(super::device(), cmd, post);
}

/// A pass was announced as a feedback loop for its query (`DM_VK_OQ_SYSMEM`). True: the first.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_system_memory() -> bool {
    EXEC.counter.system_memory()
}

/// Feedback loop aspect (`PN_VKB_OQS_COLOR`, `PN_VKB_OQS_DEPTH`, or `0`) a draw adds for its
/// pass's occlusion query (`DM_VK_OQ_SYSMEM`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_oq_sysmem_aspect(
    mode: u32,
    backend_on: bool,
    fb_loop: bool,
    begins: bool,
    done: bool,
    has_color: bool,
    has_depth: bool,
) -> u32 {
    oq_sysmem_aspect(
        mode, backend_on, fb_loop, begins, done, has_color, has_depth,
    )
}

/// The statistics' line over `frames`, empty where there is nothing to say.
///
/// # Safety
///
/// `out` is null or has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_oq_stats(out: *mut c_char, cap: usize, frames: f64) {
    let (counts, state, precise, flying) = EXEC.counter.stats(super::device());
    // SAFETY: nine counts, and `out` as documented.
    unsafe {
        rt_rendergraph::pn_rg_format_oq_stats(
            counts.as_ptr(),
            state,
            precise,
            flying,
            RING,
            frames,
            out,
            cap,
        );
    }
}

/// Rule L6: whether queries can prove its draws in this game at all, and whether one is free now (`now`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_proof_free(cmd: *mut c_void, now: bool) -> bool {
    if now {
        return EXEC.counter.proof_free(super::device(), cmd);
    }
    pn_vkb_oq_on() != 0 && EXEC.counter.can_prove(super::device())
}

/// Begins the query around a draw of rule L6 whose pass asked for a proof: its place, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_proof_begin(cmd: *mut c_void) -> c_int {
    EXEC.counter.prove(super::device(), cmd)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_proof_end(cmd: *mut c_void, slot: c_int) {
    EXEC.counter.proven(super::device(), cmd, slot as u32, post);
}

/// The draw of rule L6 samples its own pass: what was asked last is not proven.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_proof_refuse() {
    pn_rg_l6_refuse_last();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oq_sysmem_aspect_exhaustive_matrix() {
        for mode in [0u32, 1, 2, 3, u32::MAX] {
            for backend_on in [false, true] {
                for fb_loop in [false, true] {
                    for begins in [false, true] {
                        for done in [false, true] {
                            for has_color in [false, true] {
                                for has_depth in [false, true] {
                                    let applies = (mode == 2 || (mode == 1 && backend_on))
                                        && fb_loop
                                        && begins
                                        && !done;
                                    let want = if !applies {
                                        0
                                    } else if has_color {
                                        PN_VKB_OQS_COLOR
                                    } else if has_depth {
                                        PN_VKB_OQS_DEPTH
                                    } else {
                                        0
                                    };
                                    assert_eq!(
                                        oq_sysmem_aspect(
                                            mode, backend_on, fb_loop, begins, done, has_color,
                                            has_depth,
                                        ),
                                        want,
                                        "mode={mode} backend_on={backend_on} fb_loop={fb_loop} begins={begins} done={done} has_color={has_color} has_depth={has_depth}"
                                    );
                                    assert_eq!(
                                        pn_vkb_oq_sysmem_aspect(
                                            mode, backend_on, fb_loop, begins, done, has_color,
                                            has_depth,
                                        ),
                                        want,
                                        "FFI mode={mode} backend_on={backend_on} fb_loop={fb_loop} begins={begins} done={done} has_color={has_color} has_depth={has_depth}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn oq_sysmem_aspect_turnip_and_pass_rules() {
        const QCOM: bool = false;
        const TURNIP: bool = true;

        let check = |mode, backend_on, fb_loop, begins, done, has_color, has_depth, want| {
            assert_eq!(
                oq_sysmem_aspect(
                    mode, backend_on, fb_loop, begins, done, has_color, has_depth
                ),
                want
            );
            assert_eq!(
                pn_vkb_oq_sysmem_aspect(
                    mode, backend_on, fb_loop, begins, done, has_color, has_depth
                ),
                want
            );
        };

        // Off by default (mode 0).
        check(0, TURNIP, true, true, false, true, true, 0);
        // Mode 1: Turnip (backend_on) only.
        check(1, TURNIP, true, true, false, true, true, PN_VKB_OQS_COLOR);
        check(1, QCOM, true, true, false, true, true, 0);
        // Mode 2: any driver with feedback loops.
        check(2, QCOM, true, true, false, true, true, PN_VKB_OQS_COLOR);
        // Out-of-range mode (3): inactive.
        check(3, TURNIP, true, true, false, true, true, 0);
        // A depth-only pass (occlusion boxes into depth alone) names depth.
        check(1, TURNIP, true, true, false, false, true, PN_VKB_OQS_DEPTH);
        // A pass with neither colour nor depth attachment names nothing.
        check(1, TURNIP, true, true, false, false, false, 0);
        // Once per pass, and only on the draw that begins a query.
        check(1, TURNIP, true, true, true, true, true, 0);
        check(1, TURNIP, true, false, false, true, true, 0);
        // No feedback loop dynamic state on the device: nothing to announce.
        check(2, QCOM, false, true, false, true, true, 0);
    }

    #[test]
    fn disabled_counter_skips_draw_close_and_flush() {
        let c = Counter::new(Proofs::RULE_L6);
        c.state.store(0, Relaxed);
        let fake_cmd = std::ptr::dangling_mut::<c_void>();
        assert!(!c.counted());
        assert!(!c.begins(fake_cmd));
        c.draw(None, fake_cmd);
        c.close(None, fake_cmd);
        c.flush(None, fake_cmd, |_| {
            panic!("disabled counter must not flush")
        });
        c.missed(4, true);
        assert_eq!(c.stats.queries.load(Relaxed), 0);
        assert_eq!(c.stats.skipped.load(Relaxed), 0);

        extern "C" fn stub_cfg() -> *const rt_config::PnEngineConfig {
            std::ptr::null()
        }
        extern "C" fn stub_live() -> *mut rt_config::PnLiveControls {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn stub_log(_: *const c_char) {}
        unsafe extern "C" fn stub_red_repeat() -> c_int {
            0
        }
        extern "C" fn stub_u64() -> u64 {
            0
        }
        extern "C" fn stub_bool() -> bool {
            false
        }
        extern "C" fn stub_cint() -> c_int {
            0
        }
        extern "C" fn stub_done(_: c_int) {}
        extern "C" fn stub_span(_: u64, _: u64) {}
        extern "C" fn stub_shadow_done(_: u64) {}
        extern "C" fn stub_report_times(_: *mut u32) -> *const c_char {
            std::ptr::null()
        }
        unsafe extern "C" fn stub_store(_: u64, _: *const c_void, _: usize) {}
        unsafe extern "C" fn stub_event(_: *const PnVkbEffect) {}
        let host = PnVkbExecHost {
            cfg: stub_cfg,
            live: stub_live,
            log: stub_log,
            red: stub_log,
            red_repeat: stub_red_repeat,
            now: stub_u64,
            guest_now: stub_u64,
            store: stub_store,
            event: stub_event,
            zero_counters: stub_bool,
            report_times: stub_report_times,
            floor_done: stub_done,
            floor_span: stub_span,
            sync_log: stub_bool,
            shadow_on: stub_cint,
            shadow_done: stub_shadow_done,
        };
        c.reset(&host, None, fake_cmd, |_| {
            panic!("disabled counter must not post on reset")
        });
        assert!(!c.report(&host, None, fake_cmd, (0x1000, 1), |_| {
            panic!("disabled counter must not post on report")
        }));
        assert_eq!(c.stats.resets.load(Relaxed), 1);
        assert_eq!(c.stats.reports.load(Relaxed), 1);
        assert_eq!(c.stats.constant.load(Relaxed), 1);
    }

    #[test]
    fn l6_coexists_with_active_samples_passed_counting() {
        static EVENTS: Mutex<Vec<(u32, u32, u64)>> = Mutex::new(Vec::new());
        fn test_bind(_slot: u32, generation: &mut u32) -> bool {
            *generation = 7;
            true
        }
        fn test_complete(slot: u32, generation: u32, samples: u64) {
            EVENTS.lock().unwrap().push((slot, generation, samples));
        }
        EVENTS.lock().unwrap().clear();

        let c = Counter::new(Proofs {
            bind: test_bind,
            complete: test_complete,
        });
        c.state.store(1, Relaxed);
        c.shared.ready.store(RING.into(), Release);
        c.shared.proof_ready.store(PROOFS.into(), Release);
        c.counting.store(true, Relaxed);

        let fake_cmd = std::ptr::dangling_mut::<c_void>();
        // Simulate game OQ already active: can_prove stays true (so DontCare works).
        assert!(!c.proof_free(None, fake_cmd));
        assert_eq!(c.prove(None, fake_cmd), -1);

        // Draw 1 opens RING query 0 (fresh_oq = 1).
        c.draw(None, fake_cmd);
        assert_eq!(c.head.load(Relaxed), 1);
        assert_eq!(c.fresh_oq.load(Relaxed), 1);

        // Verify a second draw clears fresh_oq so L6 never piggybacks onto a multi-draw query.
        c.draw(None, fake_cmd);
        assert_eq!(c.fresh_oq.load(Relaxed), 0);
        c.close(None, fake_cmd);

        // Next pass: prove piggybacks onto freshly opened RING query 1.
        c.head.store(1, Relaxed);
        c.open.store(false, Relaxed);
        c.fresh_oq.store(2, Relaxed);
        c.open.store(true, Relaxed);

        let mut generation = 0u32;
        assert!(test_bind(0, &mut generation));
        let proof_seq = c.proof_head.load(Relaxed);
        let slot = (proof_seq % u64::from(PROOFS)) as u32;
        c.shared
            .shared_proofs
            .lock()
            .unwrap()
            .push_back(SharedProof {
                q_seq: 1,
                slot,
                generation,
                proof_seq,
            });
        c.proof_head.store(proof_seq + 1, Relaxed);
        let mut posted = Vec::new();
        c.proven(None, fake_cmd, PROOFS + slot, |e| posted.push(e));
        assert!(posted.is_empty(), "shared proof must not post kind=8");
        assert!(!c.open.load(Relaxed), "shared proof closes RING query");

        // Completing the shared proof advances proof_ready monotonically.
        c.complete_shared(
            c.shared.shared_proofs.lock().unwrap().pop_front().unwrap(),
            1280 * 720,
        );
        assert_eq!(c.shared.proof_ready.load(Acquire), 1 + u64::from(PROOFS));
        assert_eq!(*EVENTS.lock().unwrap(), vec![(0, 7, 1280 * 720)]);
    }

    #[test]
    fn skips_redundant_occlusion_query_inside_active_render_condition() {
        let c = Counter::new(Proofs::RULE_L6);
        c.state.store(1, Relaxed);
        c.shared.ready.store(RING.into(), Release);
        c.counting.store(true, Relaxed);
        let fake_cmd = std::ptr::dangling_mut::<c_void>();

        super::super::conditions::set_rc_active_for_test(true);
        assert!(!c.begins(fake_cmd));
        c.draw(None, fake_cmd);
        assert_eq!(c.head.load(Relaxed), 0);
        assert_eq!(c.stats.queries.load(Relaxed), 0);
        assert!(!c.open.load(Relaxed));

        super::super::conditions::set_rc_active_for_test(false);
        assert!(c.begins(fake_cmd));
        c.draw(None, fake_cmd);
        assert_eq!(c.head.load(Relaxed), 1);
        assert_eq!(c.stats.queries.load(Relaxed), 1);
        assert!(c.open.load(Relaxed));
    }

    #[test]
    fn ready_for_caches_monotonically_and_reloads_when_exhausted() {
        let c = Counter::new(Proofs::RULE_L6);
        c.shared.ready.store(2, Release);
        assert_eq!(c.ready_for(0), 2);
        assert_eq!(c.ready_cached.load(Relaxed), 2);
        // Below cached mark returns cached bound even if shared value advances.
        c.shared.ready.store(5, Release);
        assert_eq!(c.ready_for(1), 2);
        // Reaching cached mark reloads with Acquire.
        assert_eq!(c.ready_for(2), 5);
        assert_eq!(c.ready_cached.load(Relaxed), 5);

        c.shared.proof_ready.store(3, Release);
        assert_eq!(c.proof_ready_for(0), 3);
        c.shared.proof_ready.store(7, Release);
        assert_eq!(c.proof_ready_for(2), 3);
        assert_eq!(c.proof_ready_for(3), 7);
        assert_eq!(c.proof_ready_cached.load(Relaxed), 7);
    }

    #[test]
    fn oq_cond_mutes_single_condition_segment_and_handles_edge_cases() {
        extern "C" fn stub_cfg() -> *const rt_config::PnEngineConfig {
            std::ptr::null()
        }
        extern "C" fn stub_live() -> *mut rt_config::PnLiveControls {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn stub_log(_: *const c_char) {}
        unsafe extern "C" fn stub_red_repeat() -> c_int {
            0
        }
        extern "C" fn stub_u64() -> u64 {
            0
        }
        extern "C" fn stub_bool() -> bool {
            false
        }
        extern "C" fn stub_cint() -> c_int {
            0
        }
        extern "C" fn stub_done(_: c_int) {}
        extern "C" fn stub_span(_: u64, _: u64) {}
        extern "C" fn stub_shadow_done(_: u64) {}
        extern "C" fn stub_report_times(_: *mut u32) -> *const c_char {
            std::ptr::null()
        }
        unsafe extern "C" fn stub_store(_: u64, _: *const c_void, _: usize) {}
        unsafe extern "C" fn stub_event(_: *const PnVkbEffect) {}
        let host = PnVkbExecHost {
            cfg: stub_cfg,
            live: stub_live,
            log: stub_log,
            red: stub_log,
            red_repeat: stub_red_repeat,
            now: stub_u64,
            guest_now: stub_u64,
            store: stub_store,
            event: stub_event,
            zero_counters: stub_bool,
            report_times: stub_report_times,
            floor_done: stub_done,
            floor_span: stub_span,
            sync_log: stub_bool,
            shadow_on: stub_cint,
            shadow_done: stub_shadow_done,
        };
        let c = Counter::new(Proofs::RULE_L6);
        c.state.store(1, Relaxed);
        c.shared.ready.store(RING.into(), Release);
        let fake_cmd = std::ptr::dangling_mut::<c_void>();

        // Disabled by default: cond_begin does not mute.
        c.reset(&host, None, fake_cmd, |_| {});
        c.cond_begin(0x4000, 1, false);
        assert!(!c.muted.load(Relaxed));
        assert!(c.begins(fake_cmd));

        // Enabled, zero draws -> normal empty segment (0 samples).
        c.reset(&host, None, fake_cmd, |_| {});
        c.cond_begin(0x4000, 1, true);
        assert!(c.muted.load(Relaxed));
        assert!(!c.begins(fake_cmd));
        let mut out = Vec::new();
        assert!(c.report(&host, None, fake_cmd, (0x5000, 1), |e| out.push(e)));
        assert_eq!(out[0].r#type, 1);
        assert_eq!((out[0].q0, out[0].q1, out[0].v), (0, 0, 0));
        assert!(!c.muted.load(Relaxed));

        // Enabled, draw under condition -> OQ_AS_COND + mode with no ring query started.
        c.reset(&host, None, fake_cmd, |_| {});
        c.cond_begin(0x4000, 1, true);
        c.draw(None, fake_cmd);
        assert_eq!(c.head.load(Relaxed), 0);
        out.clear();
        assert!(c.report(&host, None, fake_cmd, (0x5000, 1), |e| out.push(e)));
        assert_eq!(out[0].r#type, OQ_AS_COND + 1);
        assert_eq!(out[0].q0, 0x4000);

        // Second condition in the same segment clears cond_addr and reports visible (type != OQ_AS_COND).
        c.reset(&host, None, fake_cmd, |_| {});
        c.cond_begin(0x4000, 1, true);
        c.cond_begin(0x4020, 0, true);
        c.draw(None, fake_cmd);
        out.clear();
        assert!(c.report(&host, None, fake_cmd, (0x5000, 1), |e| out.push(e)));
        assert_eq!(out[0].r#type, 1);
        assert_eq!(out[0].v, 1);
    }

    #[test]
    fn oq_auto_hysteresis_probes_switches_on_at_38_and_off_below_35_or_low_blocks() {
        let mut s = OqAutoState::default();
        // Probe window frames 0..7 stay active.
        for f in 0..OQA_PROBE {
            assert_eq!(s.evaluate(f, 0, 0), (false, None));
        }
        // Frames 8..119 pause counting.
        assert_eq!(s.evaluate(OQA_PROBE, 0, 0), (true, None));
        assert_eq!(s.evaluate(OQA_EVERY - 1, 0, 0), (true, None));

        // Frame 120: 2000 blocks tested (250 * 8), 38% hidden (760) -> switches ON.
        assert_eq!(s.evaluate(OQA_EVERY, 2000, 760), (false, Some(true)));
        assert!(s.on);

        // Inside 60-frame active window: stays ON.
        assert_eq!(s.evaluate(OQA_EVERY + 59, 5000, 800), (false, None));

        // Frame 180: 15000 more blocks (250 * 60), 35% hidden (5250) -> stays ON (hysteresis).
        assert_eq!(
            s.evaluate(OQA_EVERY + OQA_WIN, 2000 + 15000, 760 + 5250),
            (false, None)
        );
        assert!(s.on);

        // Frame 240: 15000 more blocks, 34% hidden (5100) -> switches OFF.
        assert_eq!(
            s.evaluate(OQA_EVERY + 2 * OQA_WIN, 17000 + 15000, 6010 + 5100),
            (false, Some(false))
        );
        assert!(!s.on);

        // Frame 360: fewer than 250 * 8 = 2000 blocks even at 100% hidden -> stays OFF.
        assert_eq!(
            s.evaluate(2 * OQA_EVERY + 2 * OQA_WIN, 32000 + 1999, 11110 + 1999),
            (false, None)
        );
        assert!(!s.on);
        oq_set_frame(120);
        assert_eq!(EXEC.counter.frame.load(Relaxed), 120);
    }

    #[test]
    fn oq_auto_report_preserves_zero_when_on_and_forces_one_when_off() {
        // Counting enabled (auto_on == true): *total == 0 stays 0.
        assert_eq!(report_out_val(0, true, true, true), 0);
        assert_eq!(report_out_val(42, true, true, true), 42);
        // Culling turned off by auto (auto_on == false): non-empty report becomes 1.
        assert_eq!(report_out_val(0, true, false, true), 1);
        assert_eq!(report_out_val(7, true, false, true), 1);
        // Empty segment or auto inactive: *total passes through unchanged.
        assert_eq!(report_out_val(0, true, false, false), 0);
        assert_eq!(report_out_val(0, false, false, true), 0);
    }

    #[test]
    fn hal_default_oq_off_respects_env_overrides() {
        use std::cell::RefCell;
        use std::ffi::CStr;

        thread_local! {
            static TEST_CFG: RefCell<rt_config::PnEngineConfig> =
                RefCell::new(rt_config::PnEngineConfig::cool_baseline());
            static TEST_LOGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
            static TEST_POOLS: RefCell<u32> = const { RefCell::new(0) };
        }

        extern "C" fn t_cfg() -> *const rt_config::PnEngineConfig {
            TEST_CFG.with(|c| c.as_ptr().cast_const())
        }
        extern "C" fn t_live() -> *mut rt_config::PnLiveControls {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn t_log(line: *const c_char) {
            // SAFETY: `Counter::make` passes a valid NUL-terminated string.
            let s = unsafe { CStr::from_ptr(line) }
                .to_string_lossy()
                .into_owned();
            TEST_LOGS.with(|logs| logs.borrow_mut().push(s));
        }
        unsafe extern "C" fn t_red_repeat() -> c_int {
            0
        }
        extern "C" fn t_u64() -> u64 {
            0
        }
        extern "C" fn t_bool() -> bool {
            false
        }
        extern "C" fn t_cint() -> c_int {
            0
        }
        extern "C" fn t_done(_: c_int) {}
        extern "C" fn t_span(_: u64, _: u64) {}
        extern "C" fn t_shadow_done(_: u64) {}
        extern "C" fn t_report_times(_: *mut u32) -> *const c_char {
            std::ptr::null()
        }
        unsafe extern "C" fn t_store(_: u64, _: *const c_void, _: usize) {}
        unsafe extern "C" fn t_event(_: *const PnVkbEffect) {}
        unsafe extern "C" fn t_begin_query(_: Handle, _: u64, _: u32, _: u32) {}
        unsafe extern "C" fn t_end_query(_: Handle, _: u64, _: u32) {}
        unsafe extern "C" fn t_create_pool(
            _: Handle,
            _: *const QueryPoolInfo,
            _: *const c_void,
            out: *mut u64,
        ) -> i32 {
            TEST_POOLS.with(|p| *p.borrow_mut() += 1);
            // SAFETY: `Device::pool` passes a writable local `u64`.
            unsafe { *out = 1 };
            0
        }
        unsafe extern "C" fn t_reset_pool(_: Handle, _: u64, _: u32, _: u32) {}
        unsafe extern "C" fn t_results(
            _: Handle,
            _: u64,
            _: u32,
            _: u32,
            _: usize,
            _: *mut u64,
            _: u64,
            _: u32,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn t_proc_addr(
            _: Handle,
            name: *const c_char,
        ) -> crate::texture::PnVkbFn {
            type F = unsafe extern "C" fn();
            // SAFETY: `Own::load` passes a static NUL-terminated Vulkan function name.
            let name = unsafe { CStr::from_ptr(name) };
            let ptr: *const () = if name == c"vkCreateQueryPool" {
                t_create_pool as *const ()
            } else if name == c"vkResetQueryPool" {
                t_reset_pool as *const ()
            } else if name == c"vkGetQueryPoolResults" {
                t_results as *const ()
            } else {
                return None;
            };
            // SAFETY: matches the typed `Own` function signature for `name`.
            Some(unsafe { std::mem::transmute::<*const (), F>(ptr) })
        }

        let host = PnVkbExecHost {
            cfg: t_cfg,
            live: t_live,
            log: t_log,
            red: t_log,
            red_repeat: t_red_repeat,
            now: t_u64,
            guest_now: t_u64,
            store: t_store,
            event: t_event,
            zero_counters: t_bool,
            report_times: t_report_times,
            floor_done: t_done,
            floor_span: t_span,
            sync_log: t_bool,
            shadow_on: t_cint,
            shadow_done: t_shadow_done,
        };

        let make_dev = |backend: u8| {
            type F = unsafe extern "C" fn();
            // SAFETY: stubs match the Vulkan signatures for the fields populated here.
            let (proc_addr, begin_query, end_query) = unsafe {
                (
                    Some(std::mem::transmute::<*const (), F>(
                        t_proc_addr as *const (),
                    )),
                    Some(std::mem::transmute::<*const (), F>(
                        t_begin_query as *const (),
                    )),
                    Some(std::mem::transmute::<*const (), F>(
                        t_end_query as *const (),
                    )),
                )
            };
            let raw = super::super::PnVkbExecDevice {
                device: std::ptr::dangling_mut::<c_void>(),
                host_query_reset: true,
                precise: true,
                feedback_loops: false,
                system_memory: false,
                depth_clear: 0,
                tick_ns: 0.0,
                push_descriptors: false,
                backend,
                proc_addr,
                fns: super::super::PnVkbExecFns {
                    begin_query,
                    end_query,
                    ..super::super::PnVkbExecFns::NONE
                },
            };
            // SAFETY: `raw` points to valid stub callbacks for the duration of this test.
            unsafe { Device::new(&raw) }
        };

        let run = |occlusion: bool, env_set: bool, backend: rt_gpu_hal::hal::PnGpuBackend| {
            TEST_CFG.with(|c| {
                let mut cfg = c.borrow_mut();
                cfg.exec.occlusion = occlusion;
            });
            TEST_LOGS.with(|logs| logs.borrow_mut().clear());
            TEST_POOLS.with(|p| *p.borrow_mut() = 0);
            let dev = make_dev(backend as u8);
            let counter = Counter::new(Proofs::RULE_L6);
            let on = counter.make_with_env(&host, Some(&dev), env_set);
            let logs = TEST_LOGS.with(|l| l.borrow().clone());
            let pools = TEST_POOLS.with(|p| *p.borrow());
            (on, logs, pools)
        };

        use rt_gpu_hal::hal::PnGpuBackend;

        // Unset on PowerVR: disabled by HAL default with DM_VK_OCCLUSION=1 hint.
        let (on, logs, pools) = run(true, false, PnGpuBackend::PowerVr);
        assert!(!on);
        assert_eq!(pools, 0);
        assert_eq!(
            logs,
            vec![
                "occlusion queries: off by default on this GPU (DM_VK_OCCLUSION=1 to enable): every samples-passed report writes 1"
            ]
        );

        // Explicit DM_VK_OCCLUSION=1 (or DM_VK_NO_OCCLUSION=0) on PowerVR: enabled.
        let (on, logs, pools) = run(true, true, PnGpuBackend::PowerVr);
        assert!(on);
        assert_eq!(pools, 1);
        assert!(logs[0].starts_with("occlusion queries: counted on the GPU"));

        // Explicit DM_VK_OCCLUSION=0 (or DM_VK_NO_OCCLUSION=1) on non-PowerVR: disabled with exact env wording.
        let (on, logs, pools) = run(false, true, PnGpuBackend::TurnipAdreno);
        assert!(!on);
        assert_eq!(pools, 0);
        assert_eq!(
            logs,
            vec![
                "occlusion queries: off (DM_VK_OCCLUSION=0 or DM_VK_NO_OCCLUSION=1): every samples-passed report writes 1"
            ]
        );

        // Direct C test setting occlusion=false without env_set: disabled with exact env wording.
        let (on, logs, pools) = run(false, false, PnGpuBackend::TurnipAdreno);
        assert!(!on);
        assert_eq!(pools, 0);
        assert_eq!(
            logs,
            vec![
                "occlusion queries: off (DM_VK_OCCLUSION=0 or DM_VK_NO_OCCLUSION=1): every samples-passed report writes 1"
            ]
        );

        // Unset on non-PowerVR: enabled by default.
        let (on, logs, pools) = run(true, false, PnGpuBackend::TurnipAdreno);
        assert!(on);
        assert_eq!(pools, 1);
        assert!(logs[0].starts_with("occlusion queries: counted on the GPU"));
    }

    #[test]
    fn tu_oq_wfi2_respects_explicit_zero_over_wait_skip() {
        assert!(!tu_oq_wfi2_effective(false, true, Some(false)));
        assert!(tu_oq_wfi2_effective(false, false, Some(true)));
        assert!(tu_oq_wfi2_effective(false, true, None));
        assert!(!tu_oq_wfi2_effective(false, false, None));
        assert!(!tu_oq_wfi2_effective(true, true, None));
        assert!(!tu_oq_wfi2_effective(true, true, Some(true)));
    }
}
