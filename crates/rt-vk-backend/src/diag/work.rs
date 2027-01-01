// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay's time outside the draws goes to: the pace lines' "other records" (`diag/host/perf`) by kind of work.
//!
//! State records are not timed one by one, there are thousands a frame. They are in the rest, with what a draw needs
//! before it is recorded.
//!
//! shortcut: the recording time the rest is taken from does not have a parked submission that goes on without a new one
//! coming in (`diag/host/replay_worker.rs` `work`), so in a game that parks the rest is too small; count it in its `run` then.

use rt_config::log::log;
use rt_ir::*;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The records whose replay is timed, a bit for each `OP_*`.
pub const PN_VKB_WORK_OPS: u64 = 0x0108_12f4_9800_06e0;
/// Work that is no record: a submission's switch to its next command buffer, the render graph's walk ahead, the copies of
/// the command records.
pub const PN_VKB_WORK_PARTS: u32 = 64;
pub const PN_VKB_WORK_PLAN: u32 = 65;
pub const PN_VKB_WORK_COPIES: u32 = 66;
/// Crate-internal timer for compute-mesh look-ahead batches (`exec/meshes.rs`), kept `pub(crate)` to avoid changing `pn_vk_backend.h`.
pub(crate) const PN_VKB_WORK_MEMU: u32 = 67;

const NAMES: [&str; 11] = [
    "record copies",
    "look-ahead",
    "part switches",
    "barriers",
    "clears",
    "copies",
    "uniform updates",
    "queries",
    "dispatches",
    "drawn textures, upscaling and transform feedback",
    "memu look-ahead",
];

/// A kind of work's place in [`NAMES`].
const fn kind(what: u32) -> Option<usize> {
    Some(match what {
        PN_VKB_WORK_COPIES => 0,
        PN_VKB_WORK_PLAN => 1,
        PN_VKB_WORK_PARTS => 2,
        OP_BARRIER => 3,
        OP_CLEAR_COLOR | OP_CLEAR_DS | OP_CLEAR_TEX => 4,
        OP_COPY_B2B | OP_COPY_B2T | OP_COPY_T2B | OP_COPY_T2T | OP_CLEAR_BUF => 5,
        OP_UPDATE_UB => 6,
        OP_REPORT_COUNTER | OP_RESET_COUNTER | OP_RENDER_COND => 7,
        OP_DISPATCH => 8,
        OP_DRAW_TEX | OP_DLSS | OP_TF_STATE => 9,
        PN_VKB_WORK_MEMU => 10,
        _ => return None,
    })
}

const _: () = {
    let mut op = 0;
    while op < 64 {
        assert!((PN_VKB_WORK_OPS >> op & 1 != 0) == kind(op).is_some());
        op += 1;
    }
};

/// The time and the number of one kind of work since the last line. One thread at a time replays, and it alone writes them.
struct Sum {
    ticks: AtomicU64,
    n: AtomicU64,
}

impl Sum {
    fn take(&self) -> (u64, u64) {
        (self.ticks.swap(0, Relaxed), self.n.swap(0, Relaxed))
    }
}

static SUMS: [Sum; NAMES.len()] = [const {
    Sum {
        ticks: AtomicU64::new(0),
        n: AtomicU64::new(0),
    }
}; NAMES.len()];

#[cfg(all(target_arch = "aarch64", not(miri)))]
pub(super) mod clock {
    use std::arch::asm;

    pub fn ticks() -> u64 {
        let t: u64;
        // SAFETY: the virtual counter can be read at every exception level.
        unsafe { asm!("mrs {}, cntvct_el0", out(reg) t, options(nomem, nostack)) };
        t
    }

    pub fn ms(ticks: u64) -> f64 {
        let a_second: u64;
        // SAFETY: as above.
        unsafe { asm!("mrs {}, cntfrq_el0", out(reg) a_second, options(nomem, nostack)) };
        ticks as f64 * 1e3 / a_second as f64
    }
}

#[cfg(not(all(target_arch = "aarch64", not(miri))))]
pub(super) mod clock {
    use std::sync::LazyLock;
    use std::time::Instant;

    pub fn ticks() -> u64 {
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        START.elapsed().as_nanos() as u64
    }

    pub fn ms(ticks: u64) -> f64 {
        ticks as f64 / 1e6
    }
}

/// Production sampling stride for `pn_vkb_work_begins`/`ends` (returns 0 on skipped calls so
/// `vka_exec.c` skips the matching `pn_vkb_work_ends` FFI call and second counter read).
#[cfg(not(test))]
const SAMPLE_STRIDE: u64 = 16;
#[cfg(test)]
const SAMPLE_STRIDE: u64 = 1;

#[cfg(not(test))]
static SAMPLE_SEQ: AtomicU64 = AtomicU64::new(0);

/// A piece of work begins: the time for [`pn_vkb_work_ends`], or 0 when skipped by sampling.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_work_begins() -> u64 {
    #[cfg(not(test))]
    {
        let s = SAMPLE_SEQ.load(Relaxed).wrapping_add(1);
        SAMPLE_SEQ.store(s, Relaxed);
        if s & (SAMPLE_STRIDE - 1) != 0 {
            return 0;
        }
    }
    clock::ticks().max(1)
}

/// A piece of work begins for a caller that already applies the 1-in-16 [`SAMPLE_STRIDE`] gate.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_work_begins_raw() -> u64 {
    clock::ticks().max(1)
}

/// The work `what` (an `OP_*` of [`PN_VKB_WORK_OPS`], or `PN_VKB_WORK_*`) that began at `began` is done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_work_ends(what: u32, began: u64) {
    if began == 0 {
        return;
    }
    if let Some(sum) = kind(what).map(|k| &SUMS[k]) {
        let ticks = clock::ticks()
            .saturating_sub(began)
            .saturating_mul(SAMPLE_STRIDE);
        sum.ticks.store(sum.ticks.load(Relaxed) + ticks, Relaxed);
        sum.n.store(sum.n.load(Relaxed) + SAMPLE_STRIDE, Relaxed);
    }
}

/// The line: each kind's milliseconds and number a frame, and what is left of `other`.
fn line(frame: u64, frames: f64, other: f64, sums: [(f64, u64); NAMES.len()]) -> String {
    let mut s =
        format!("[vk] pace work up to frame {frame}, a frame: other records {other:.1} ms =");
    let mut rest = other;
    for (name, (ms, n)) in NAMES.iter().zip(sums).filter(|(_, (_, n))| *n > 0) {
        let ms = ms / frames;
        rest -= ms;
        _ = write!(s, " {name} {ms:.2} ({:.1}) +", n as f64 / frames);
    }
    _ = write!(s, " the rest {rest:.2} (state, before a draw)");
    s
}

/// Logs what the last `frames` frames up to `frame` spent on each kind of work, of `other` milliseconds a frame.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_work_log(frame: u64, frames: f64, other: f64) {
    let sums = SUMS.each_ref().map(|s| {
        let (ticks, n) = s.take();
        (clock::ms(ticks), n)
    });
    if frames > 0.0 {
        log(format_args!("{}", line(frame, frames, other, sums)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_counted_by_its_kind_until_it_is_taken() {
        let took = |k: usize| SUMS[k].take();
        for what in [OP_COPY_B2T, OP_CLEAR_BUF, OP_BARRIER, OP_DRAW, 1000] {
            let began = pn_vkb_work_begins();
            assert_ne!(began, 0);
            std::thread::sleep(std::time::Duration::from_millis(1));
            pn_vkb_work_ends(what, began);
        }
        let copies = took(5);
        assert!(copies.1 == 2 && clock::ms(copies.0) >= 2.0);
        assert_eq!((took(3).1, took(5), took(8)), (1, (0, 0), (0, 0)));
    }

    #[test]
    fn the_line_names_what_there_was() {
        let mut sums = [(0.0, 0); NAMES.len()];
        sums[0] = (6.0, 20);
        sums[8] = (3.0, 5);
        assert_eq!(
            line(700, 10.0, 2.5, sums),
            "[vk] pace work up to frame 700, a frame: other records 2.5 ms = record copies 0.60 (2.0) + dispatches 0.30 (0.5) + \
             the rest 1.60 (state, before a draw)"
        );
    }
}
