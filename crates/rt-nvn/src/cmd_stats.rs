// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How much command memory recording takes (`DM_NVN_CMDSTAT`): every 300 frames one line with the bytes and records per frame,
//! the segments the game gives, its out-of-memory callbacks, the segments the host lends, and the bytes of the largest record
//! types, to find how much larger our records are than the console's commands. It only counts.

use rt_config::log::log;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

const OPS: usize = 64;
const FRAMES: u64 = 300;
/// The record types a line names.
const LARGEST: usize = 8;

#[derive(Clone, Copy)]
struct Counts {
    /// The frame of the last line.
    since: u64,
    bytes: u64,
    records: u64,
    /// Segments from the game, their bytes, the smallest and the largest.
    grants: u64,
    granted: u64,
    least: u64,
    most: u64,
    callbacks: u64,
    /// Grants the host lent memory for.
    lent: u64,
    /// Bytes left at the end of a segment a recording moved on from.
    dropped: u64,
    /// Records and bytes by type.
    ops: [(u64, u64); OPS],
}

const NONE: Counts = Counts {
    since: 0,
    bytes: 0,
    records: 0,
    grants: 0,
    granted: 0,
    least: 0,
    most: 0,
    callbacks: 0,
    lent: 0,
    dropped: 0,
    ops: [(0, 0); OPS],
};

static ON: AtomicBool = AtomicBool::new(false);
static COUNTS: Mutex<Counts> = Mutex::new(NONE);

/// The counts, while they are on.
fn counts() -> Option<MutexGuard<'static, Counts>> {
    let on = ON.load(Relaxed);
    on.then(|| COUNTS.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(crate) fn granted(bytes: u64) {
    if let Some(mut c) = counts() {
        c.grants += 1;
        c.granted += bytes;
        c.least = if c.least == 0 {
            bytes
        } else {
            c.least.min(bytes)
        };
        c.most = c.most.max(bytes);
    }
}

pub(crate) fn lent() {
    if let Some(mut c) = counts() {
        c.lent += 1;
    }
}

pub(crate) fn called_back() {
    if let Some(mut c) = counts() {
        c.callbacks += 1;
    }
}

pub(crate) fn dropped(bytes: u64) {
    if let Some(mut c) = counts() {
        c.dropped += bytes;
    }
}

/// Whether they are on, before the first count.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_cs_setup(on: bool) {
    ON.store(on, Relaxed);
}

/// A record's type is known.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_cs_op(op: u32, size: u32) {
    if let Some(mut c) = counts()
        && let Some(of) = c.ops.get_mut(op as usize)
    {
        of.0 += 1;
        of.1 += u64::from(size);
    }
}

/// A record takes `size` bytes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_cs_record(size: u32) {
    if let Some(mut c) = counts() {
        c.records += 1;
        c.bytes += u64::from(size);
    }
}

/// The line, when it is due at this frame.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_cs_frame(frame: u64) {
    let Some(mut counts) = counts() else {
        return;
    };
    if frame.wrapping_sub(counts.since) < FRAMES {
        return;
    }
    let since = frame;
    let c = std::mem::replace(&mut *counts, Counts { since, ..NONE });
    drop(counts);

    let frames = (frame - c.since) as f64;
    let each = |n: u64| n as f64 / frames;
    let kb = |n: u64| n as f64 / 1024.0;
    let mut ops: Vec<_> = (0..)
        .zip(c.ops)
        .filter(|(_, (_, bytes))| *bytes > 0)
        .collect();
    ops.sort_by_key(|&(_, (_, bytes))| std::cmp::Reverse(bytes));
    let mut largest = String::new();
    for (op, (n, bytes)) in ops.into_iter().take(LARGEST) {
        let _ = write!(
            largest,
            " op {op}: {:.0} × {:.0} bytes = {:.1} KB;",
            each(n),
            bytes as f64 / n as f64,
            each(bytes) / 1024.0
        );
    }
    log(format_args!(
        "[nvn] command memory up to frame {frame}: recorded per frame {:.1} KB / {:.0} records; segments from the game per frame {:.2}, mean {:.1} KB each (min {:.1} / max {:.1}); out-of-memory callbacks per frame {:.2}; host-lent segments per frame {:.3}; segment tails dropped on a switch per frame {:.1} KB | per frame{largest}",
        each(c.bytes) / 1024.0,
        each(c.records),
        each(c.grants),
        if c.grants == 0 {
            0.0
        } else {
            c.granted as f64 / c.grants as f64 / 1024.0
        },
        kb(c.least),
        kb(c.most),
        each(c.callbacks),
        each(c.lent),
        each(c.dropped) / 1024.0
    ));
}
