// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_PRESENT_DRAIN`: takes a frame that waits for nothing out of the display's queue, once.
//!
//! After a hitch the display runs a refresh or more behind the game. The game then delivers one
//! frame for each refresh, so nothing ever takes the extra wait out again. When even
//! the frames that wait least have had a refresh to spare for four seconds, the game's next
//! frame starts one refresh later, a single time.
//!
//! A sleep alone would not last: the host's clocks (the acquire pacer, the frame limiter, the
//! vsync event) let a game that is less than a period late catch up, and the queue is full again
//! some frames later. So each clock moves by the same refresh.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const MS: u64 = 1_000_000;
const WINDOW_NS: u64 = 500 * MS;
/// Fewer frames than this in a window say nothing.
const FEW: usize = 8;
/// Windows in a row that must be too deep: four seconds. A scene that is light for less than that
/// soon needs the time again.
const STAY: u32 = 8;
/// Between two holds.
const REST_NS: u64 = 10_000 * MS;
/// After a hold, the frames that were queued before it.
const SETTLE_NS: u64 = 500 * MS;
/// A longer gap on screen is a loading screen or a pause.
const PAUSE_NS: u64 = 500 * MS;
/// Holds in a row without a gain, then no more until the display's rate changes.
const TRIES: u32 = 3;

/// Times are `CLOCK_MONOTONIC` ns, 0 = not yet.
#[derive(Default)]
pub struct Drain {
    refresh: u64,
    /// The shortest wait of any frame at this refresh rate: about what the display needs.
    lowest: Option<u64>,
    /// The open window: when it began, the last display time, the waits.
    began: u64,
    last: u64,
    waits: Vec<u64>,
    /// The last window's depth (nearly every frame waits this long) and its shortest wait, and
    /// how many windows in a row were too deep.
    depth: u64,
    least: u64,
    deep: u32,
    /// The last hold, the depth and the shortest wait before it, and whether its result is still open.
    held: u64,
    before: u64,
    spared: u64,
    open: bool,
    failed: u32,
    note: Option<String>,
}

impl Drain {
    /// A frame was queued at `queued` and shown at `at`. `refresh`: the panel's measured period,
    /// 0 = not known yet.
    pub fn shown(&mut self, queued: u64, at: u64, refresh: u64) {
        if refresh == 0 || queued == 0 || at <= queued || at <= self.last {
            return;
        }
        if refresh.abs_diff(self.refresh) > refresh / 50 {
            *self = Drain {
                refresh,
                held: self.held,
                ..Drain::default()
            };
        } else if at - self.last > PAUSE_NS {
            self.interrupt();
        }
        self.last = at;
        if self.open && at < self.held + SETTLE_NS {
            return;
        }
        if self.waits.is_empty() {
            self.began = at;
        }
        self.waits.push(at - queued);
        if at - self.began >= WINDOW_NS {
            self.close();
        }
    }

    fn close(&mut self) {
        let mut waits = std::mem::take(&mut self.waits);
        if waits.len() < FEW {
            self.deep = 0;
            return;
        }
        waits.sort_unstable();
        self.depth = waits[waits.len() / 10];
        self.least = waits[0];
        let lowest = self.lowest.map_or(self.least, |l| l.min(self.least));
        self.lowest = Some(lowest);
        if std::mem::take(&mut self.open) {
            self.judge();
        }
        // Every frame must have a whole refresh to spare: a single one that comes too late after
        // the hold puts the wait back for all that follow. No more than that, since a hitch can
        // leave the queue deeper by exactly one.
        self.deep = if self.least - lowest >= self.refresh {
            self.deep + 1
        } else {
            0
        };
    }

    fn judge(&mut self) {
        let ms = |ns: u64| ns as f64 / MS as f64;
        let helped = self.before.saturating_sub(self.depth) >= self.refresh / 2;
        self.failed = if helped { 0 } else { self.failed + 1 };
        let end = match self.failed {
            0 => String::new(),
            TRIES => format!(", no gain {TRIES} times in a row: no more holds"),
            n => format!(", no gain ({n} of {TRIES})"),
        };
        self.note = Some(format!(
            "present queue: one frame held for {:.1} ms, present to screen {:.1} -> {:.1} ms, the shortest wait was {:.1} ms and the lowest so far {:.1}{end}",
            ms(self.refresh),
            ms(self.before),
            ms(self.depth),
            ms(self.spared),
            ms(self.lowest.unwrap_or(0))
        ));
    }

    /// The game's next frame starts, `period` ns after the one before. Returns how long to hold
    /// it, mostly 0.
    pub fn hold(&mut self, now: u64, period: u64) -> u64 {
        if self.deep < STAY
            || self.failed >= TRIES
            || self.refresh > period + period / 8
            || (self.held != 0 && now < self.held + REST_NS)
        {
            return 0;
        }
        self.held = now;
        self.before = self.depth;
        self.spared = self.least;
        self.open = true;
        self.deep = 0;
        self.waits.clear();
        self.refresh
    }

    /// Something else paces the frames for now, or none come: what was seen no longer counts.
    pub fn interrupt(&mut self) {
        self.waits.clear();
        self.deep = 0;
        self.open = false;
    }

    /// What the last hold brought, for the log.
    pub fn note(&mut self) -> Option<String> {
        self.note.take()
    }
}

/// What the acquire pacer's beat still has to move by, and all holds of the run together, from 1:
/// a clock that has seen 0 is new.
static BEAT: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(1);

/// A frame was held for `ns`: the host's clocks move with it.
pub(crate) fn slip(ns: u64) {
    BEAT.fetch_add(ns, Relaxed);
    TOTAL.fetch_add(ns, Relaxed);
}

/// The acquire pacer's share, taken once.
pub(crate) fn beat_slip() -> u64 {
    if BEAT.load(Relaxed) == 0 {
        0
    } else {
        BEAT.swap(0, Relaxed)
    }
}

/// How far the vsync event's next tick moves, mostly 0. `seen`: the caller's own, 0 at its start.
///
/// # Safety
/// `seen` is null or points to a writable `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_slip(seen: *mut u64) -> u64 {
    if seen.is_null() {
        return 0;
    }
    let total = TOTAL.load(Relaxed);
    // SAFETY: the caller's contract.
    match unsafe { std::ptr::replace(seen, total) } {
        0 => 0,
        before => total - before,
    }
}
