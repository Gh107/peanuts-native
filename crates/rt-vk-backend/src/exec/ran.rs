// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Which shaders each part of a submission ran, so that a GPU hang and a long part name them.
//!
//! Draws one after the other with the same shaders are one entry, and so are dispatches: a draw costs a comparison and an
//! addition. The replay thread writes, and the thread that watches for a hang reads what is there.

use std::fmt::Write;
use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

/// Entries of a submission; what comes after them is only counted.
const RUNS: usize = 1024;
/// Shaders a line names, those with the most draws first.
const NAMED: usize = 10;
/// In place of a pixel shader: a dispatch. A shader's key is a hash; this one has not been seen.
const DISPATCH: u64 = u64::MAX;

#[derive(Debug)]
struct Run {
    /// The vertex shader, or the compute shader of a [`DISPATCH`].
    first: AtomicU64,
    pixel: AtomicU64,
    part: AtomicU32,
    count: AtomicU32,
}

#[derive(Debug)]
pub(super) struct Ran {
    len: AtomicU32,
    /// Draws and dispatches without an entry.
    more: AtomicU32,
    runs: [Run; RUNS],
}

impl Ran {
    pub const fn new() -> Self {
        Self {
            len: AtomicU32::new(0),
            more: AtomicU32::new(0),
            runs: [const {
                Run {
                    first: AtomicU64::new(0),
                    pixel: AtomicU64::new(0),
                    part: AtomicU32::new(0),
                    count: AtomicU32::new(0),
                }
            }; RUNS],
        }
    }

    pub fn begin(&self) {
        self.len.store(0, Relaxed);
        self.more.store(0, Relaxed);
    }

    pub fn draw(&self, part: u32, vertex: u64, pixel: u64) {
        let len = self.len.load(Relaxed) as usize;
        if let Some(r) = len.checked_sub(1).and_then(|i| self.runs.get(i))
            && r.pixel.load(Relaxed) == pixel
            && r.first.load(Relaxed) == vertex
            && r.part.load(Relaxed) == part
        {
            r.count.store(r.count.load(Relaxed) + 1, Relaxed);
            return;
        }
        let Some(r) = self.runs.get(len) else {
            self.more.store(self.more.load(Relaxed) + 1, Relaxed);
            return;
        };
        r.first.store(vertex, Relaxed);
        r.pixel.store(pixel, Relaxed);
        r.part.store(part, Relaxed);
        r.count.store(1, Relaxed);
        self.len.store(len as u32 + 1, Release);
    }

    /// Draws and dispatches of the submission.
    pub fn count(&self) -> u32 {
        let len = self.len.load(Acquire) as usize;
        let listed = self.runs.iter().take(len).map(|r| r.count.load(Relaxed));
        listed.sum::<u32>() + self.more.load(Relaxed)
    }

    pub fn dispatch(&self, part: u32, compute: u64) {
        self.draw(part, compute, DISPATCH);
    }

    /// What `part` ran, for a line; empty: nothing.
    #[cold]
    pub fn of(&self, part: u32) -> String {
        let len = self.len.load(Acquire) as usize;
        let mut all: Vec<(u64, u64, u32)> = Vec::new();
        for r in self.runs.iter().take(len) {
            if r.part.load(Relaxed) != part {
                continue;
            }
            let (first, pixel) = (r.first.load(Relaxed), r.pixel.load(Relaxed));
            let count = r.count.load(Relaxed);
            match all.iter_mut().find(|a| (a.0, a.1) == (first, pixel)) {
                Some(a) => a.2 += count,
                None => all.push((first, pixel, count)),
            }
        }
        if all.is_empty() {
            return String::new();
        }
        let sum = |dispatches: bool| -> u32 {
            let of = all.iter().filter(|a| (a.1 == DISPATCH) == dispatches);
            of.map(|a| a.2).sum()
        };
        let mut line = format!(": {} draws, {} dispatches", sum(false), sum(true));
        all.sort_by_key(|a| std::cmp::Reverse(a.2));
        for (i, (first, pixel, count)) in all.iter().take(NAMED).enumerate() {
            line.push_str(if i == 0 { ": " } else { ", " });
            // (a String takes every write)
            let _ = match *pixel {
                DISPATCH => write!(line, "{count} x compute {first:016x}"),
                0 => write!(line, "{count} x {first:016x} without a pixel shader"),
                _ => write!(line, "{count} x {first:016x} with {pixel:016x}"),
            };
        }
        if all.len() > NAMED {
            let _ = write!(line, " and {} other shaders", all.len() - NAMED);
        }
        let more = self.more.load(Relaxed);
        if more != 0 {
            let _ = write!(line, "; {more} draws of its submission are not listed");
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_names_its_shaders_by_how_often_they_ran() {
        let ran = Ran::new();
        ran.draw(1, 0xa, 0xb);
        for _ in 0..3 {
            ran.draw(2, 0xa, 0xb);
        }
        ran.dispatch(2, 0xc);
        ran.draw(2, 0xd, 0);
        ran.draw(2, 0xa, 0xb);
        assert_eq!(
            ran.of(1),
            ": 1 draws, 0 dispatches: 1 x 000000000000000a with 000000000000000b"
        );
        assert_eq!(
            ran.of(2),
            ": 5 draws, 1 dispatches: 4 x 000000000000000a with 000000000000000b, 1 x compute 000000000000000c, 1 x 000000000000000d without a pixel shader"
        );
        assert_eq!(ran.of(3), "");
        assert_eq!(ran.count(), 7);
        ran.begin();
        assert_eq!(ran.of(2), "");
    }

    #[test]
    fn more_shaders_than_it_holds_are_counted() {
        let ran = Ran::new();
        for i in 0..RUNS as u64 + 5 {
            ran.draw(1, i + 1, 1);
        }
        let line = ran.of(1);
        assert!(line.starts_with(": 1024 draws, 0 dispatches: "), "{line}");
        assert!(
            line.ends_with("and 1014 other shaders; 5 draws of its submission are not listed"),
            "{line}"
        );
    }
}
