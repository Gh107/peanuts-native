// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How long the GPU takes for each part of a generated frame, from timestamps in the command buffer, as one log line now
//! and then.

use super::Gpu;
use super::vk::*;
use rt_framegen::lsfg4::{MEASURED_FRAMES, Measured, Part};
use std::ptr::null;

/// The first, then one after each part and each generated frame.
const PER_SLOT: u32 = 12;
/// The line is a median over this many game frames, said after the first ones and then rarely.
const FRAMES: usize = MEASURED_FRAMES;
const LINES_APART: usize = 32;

#[derive(Default)]
pub struct Times {
    pool: u64,
    ns: f64,
    /// The bits of a timestamp that count: it starts again after them.
    counts: u64,
    /// What each command buffer slot holds, in order.
    written: Vec<Vec<Part>>,
    /// Milliseconds by part for each frame.
    seen: Vec<[f64; 5]>,
    lines: usize,
    /// Generated frames in the last pair that was measured.
    generated: usize,
    /// What the last [`FRAMES`] took, for whoever chooses by it.
    pub latest: Option<Measured>,
}

impl Times {
    pub fn new(gpu: &Gpu) -> Self {
        let info = QueryPoolInfo {
            query: QUERY_TIMESTAMP,
            count: gpu.slots as u32 * PER_SLOT,
            ..Default::default()
        };
        // a queue without timestamps says so by the number of bits that count: nothing is measured then
        let has = (1..=64).contains(&gpu.timestamp_bits) && gpu.timestamp_ns > 0.0;
        let pool = if has {
            make(gpu.device, gpu.vk.create_query_pool, &info).unwrap_or(0)
        } else {
            0
        };
        Self {
            pool,
            ns: gpu.timestamp_ns.into(),
            counts: if has {
                !0 >> (64 - gpu.timestamp_bits)
            } else {
                0
            },
            written: vec![Vec::new(); gpu.slots],
            ..Default::default()
        }
    }

    pub fn free(&self, vk: &Vk, device: Handle) {
        if self.pool != 0 {
            // SAFETY: made by this device; the GPU is done with it.
            unsafe { (vk.destroy_query_pool)(device, self.pool, null()) }
        }
    }

    /// Takes what the slot's last submission measured, which is done, and starts the next. A line when there is one to say.
    pub fn begin(&mut self, vk: &Vk, device: Handle, cmd: Handle, slot: usize) -> Option<String> {
        if self.pool == 0 {
            return None;
        }
        let first = slot as u32 * PER_SLOT;
        let parts = std::mem::take(&mut self.written[slot]);
        if parts.contains(&Part::Generate) {
            let mut ticks = [0u64; PER_SLOT as usize];
            let (n, bytes) = (parts.len() as u32 + 1, size_of_val(&ticks));
            // SAFETY: room for the queries asked for; without the wait flag it returns at once.
            let r = unsafe {
                let at = ticks.as_mut_ptr();
                (vk.query_results)(device, self.pool, first, n, bytes, at, 8, QUERY_64_BIT)
            };
            if r == 0 {
                let mut ms = [0.0; 5];
                for (part, t) in parts.iter().zip(ticks.windows(2)) {
                    ms[*part as usize] +=
                        (t[1].wrapping_sub(t[0]) & self.counts) as f64 * self.ns / 1e6;
                }
                // of the generated frames, one
                self.generated = parts.iter().filter(|p| **p == Part::Generate).count();
                ms[4] /= self.generated as f64;
                self.seen.push(ms);
            }
        }
        // SAFETY: the slot's queries, which no submission uses any more.
        unsafe {
            (vk.cmd_reset_queries)(cmd, self.pool, first, PER_SLOT);
            (vk.cmd_write_timestamp)(cmd, STAGE_BOTTOM, self.pool, first);
        }
        self.line()
    }

    /// `part` ends here.
    pub fn end(&mut self, vk: &Vk, cmd: Handle, slot: usize, part: Part) {
        let n = self.written[slot].len() as u32 + 1;
        if self.pool == 0 || n == PER_SLOT {
            return;
        }
        // SAFETY: a query of this slot, reset in `begin`.
        unsafe {
            let query = slot as u32 * PER_SLOT + n;
            (vk.cmd_write_timestamp)(cmd, STAGE_BOTTOM, self.pool, query);
        }
        self.written[slot].push(part);
    }

    fn line(&mut self) -> Option<String> {
        if self.seen.len() < FRAMES {
            return None;
        }
        self.lines += 1;
        let seen = std::mem::take(&mut self.seen);
        let median = |of: &dyn Fn(&[f64; 5]) -> f64| {
            let mut all: Vec<f64> = seen.iter().map(of).collect();
            all.sort_by(f64::total_cmp);
            all[all.len() / 2]
        };
        let [pyramid, features, motion, merge, generate] =
            [0, 1, 2, 3, 4].map(|p| median(&|m| m[p]));
        let pair = median(&|m| m[..4].iter().sum());
        self.latest = Some(Measured {
            pair_ms: pair,
            each_ms: generate,
            generated: self.generated as f64,
        });
        (self.lines % LINES_APART == 1).then(|| {
            format!(
                "frame generation: LSFG 4 takes the GPU {pair:.2} ms for a pair of frames (pyramid {pyramid:.2}, \
                 features {features:.2}, motion {motion:.2}, merge {merge:.2}) and {generate:.2} ms for each generated \
                 frame (medians of {FRAMES})"
            )
        })
    }
}
