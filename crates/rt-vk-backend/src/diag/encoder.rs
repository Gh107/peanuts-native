// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the command encoder threads (`vka_enc.c`) spend their time on: the pace line's "encoder calls" and the replay
//! statistics' line.

use super::work::clock;
use std::ffi::{CStr, c_char};
use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// One kind of call on one encoder thread, which alone writes it: how many, and the time of those that were timed.
#[repr(C)]
#[derive(Default)]
pub struct PnVkbEncKind {
    pub n: AtomicU64,
    pub ticks: AtomicU64,
    pub timed: AtomicU64,
}

/// The encoder since the last line.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbEncStats {
    /// Calls handed over, and those the replay thread made itself to keep the order.
    pub calls: u64,
    pub direct: u64,
    /// The replay thread waited for an encoder thread.
    pub waits: u64,
    pub wait_ns: u64,
    /// The encoder threads made calls, or waited as `turn_ns` says.
    pub busy_ns: u64,
    /// An encoder thread waited until the part before its own was submitted.
    pub turn_ns: u64,
    /// The parts take turns on two threads.
    pub two: bool,
}

const GROUPS: [&str; 12] = [
    "push descriptors",
    "draws",
    "pipelines",
    "vertex/index buffers",
    "sets+constants",
    "dynamic state",
    "passes",
    "barriers",
    "copies/clears",
    "dispatches",
    "queries",
    "part submits",
];

/// The place in [`GROUPS`] of a call, by the name of its Vulkan function (`call`, `submit`, `reset`: the replay's own).
fn group(name: &str) -> usize {
    match name.strip_prefix("vkCmd").unwrap_or(name) {
        "PushDescriptorSetKHR" | "vkUpdateDescriptorSets" => 0,
        "BindPipeline" => 2,
        "BindVertexBuffers2" | "BindIndexBuffer" | "BindIndexBuffer2KHR" | "SetVertexInputEXT" => 3,
        "BindDescriptorSets" | "PushConstants" => 4,
        "BeginRendering" | "EndRendering" | "BeginRenderPass" | "EndRenderPass"
        | "ClearAttachments" => 6,
        "PipelineBarrier" => 7,
        "BeginQuery" | "EndQuery" => 10,
        "call" | "submit" | "reset" => 11,
        other if other.starts_with("Draw") => 1,
        other if other.starts_with("Dispatch") => 9,
        other
            if ["Copy", "Update", "Fill", "Blit", "Resolve", "Clear"]
                .iter()
                .any(|p| other.starts_with(p)) =>
        {
            8
        }
        _ => 5,
    }
}

/// The groups that had a call: milliseconds (the timed calls' mean, times every call of the kind) and calls a frame.
/// `kinds`: name, calls, ticks and timed calls of each kind since the last line.
fn pace<'a>(kinds: impl Iterator<Item = (&'a str, [u64; 3])>, frames: f64) -> String {
    let mut sums = [(0.0, 0.0); GROUPS.len()];
    for (name, [n, ticks, timed]) in kinds {
        let sum = &mut sums[group(name)];
        sum.1 += n as f64;
        if timed != 0 {
            sum.0 += clock::ms(ticks) / timed as f64 * n as f64;
        }
    }
    let mut s = String::new();
    for (name, (ms, n)) in GROUPS.iter().zip(sums).filter(|(_, (_, n))| *n > 0.0) {
        let comma = if s.is_empty() { "" } else { ", " };
        _ = write!(s, "{comma}{name} {:.2} ({:.0})", ms / frames, n / frames);
    }
    s
}

fn stats(t: &PnVkbEncStats, frames: f64) -> String {
    let ms = |ns: u64| ns as f64 / 1e6 / frames;
    let mut s = format!(
        "command encoder per frame: {:.0} calls ({:.0} made directly to keep order), busy {:.2} ms; the replay thread waited {:.2} ms ({:.1} times)",
        t.calls as f64 / frames,
        t.direct as f64 / frames,
        ms(t.busy_ns.saturating_sub(t.turn_ns)),
        ms(t.wait_ns),
        t.waits as f64 / frames
    );
    if t.two {
        _ = write!(
            s,
            "; on two threads, which waited {:.2} ms for their turn to submit",
            ms(t.turn_ns)
        );
    }
    s
}

/// Writes `s` with its end into `size` bytes at `to`, cut where it does not fit.
unsafe fn put(s: &str, to: *mut c_char, size: usize) {
    if size > 0 {
        let n = s.len().min(size - 1);
        // SAFETY: the caller's `size` bytes.
        unsafe {
            to.cast::<u8>().copy_from_nonoverlapping(s.as_ptr(), n);
            to.add(n).write(0);
        }
    }
}

/// The time and number of each kind of call a frame, since the last reading, of both encoder threads together.
///
/// # Safety
/// `names`, `first` and `second` have `kinds` items, `names` strings; `to` has `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_enc_pace(
    names: *const *const c_char,
    first: *const PnVkbEncKind,
    second: *const PnVkbEncKind,
    kinds: usize,
    frames: f64,
    to: *mut c_char,
    size: usize,
) {
    static LAST: Mutex<Vec<[u64; 3]>> = Mutex::new(Vec::new());
    // SAFETY: the caller's contract.
    let (names, first, second) = unsafe {
        (
            std::slice::from_raw_parts(names, kinds),
            std::slice::from_raw_parts(first, kinds),
            std::slice::from_raw_parts(second, kinds),
        )
    };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    last.resize(kinds, [0; 3]);
    let since = names
        .iter()
        .zip(first.iter().zip(second))
        .zip(last.iter_mut());
    let since: Vec<_> = since
        .map(|((name, (a, b)), last)| {
            let sum = |f: fn(&PnVkbEncKind) -> &AtomicU64| f(a).load(Relaxed) + f(b).load(Relaxed);
            let now = [sum(|k| &k.n), sum(|k| &k.ticks), sum(|k| &k.timed)];
            let was = std::mem::replace(last, now);
            // SAFETY: a string of the program.
            let name = unsafe { CStr::from_ptr(*name) }.to_str().unwrap_or("");
            (name, std::array::from_fn(|i| now[i] - was[i]))
        })
        .collect();
    let line = if frames > 0.0 {
        pace(since.into_iter(), frames)
    } else {
        String::new()
    };
    // SAFETY: the caller's contract.
    unsafe { put(&line, to, size) };
}

/// The encoder's line of the replay statistics, empty when it had nothing to do.
///
/// # Safety
/// `t` is valid, `to` has `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_enc_stats(
    t: *const PnVkbEncStats,
    frames: f64,
    to: *mut c_char,
    size: usize,
) {
    // SAFETY: the caller's contract.
    let t = unsafe { &*t };
    let line = if t.calls > 0 && frames > 0.0 {
        stats(t, frames)
    } else {
        String::new()
    };
    // SAFETY: the caller's contract.
    unsafe { put(&line, to, size) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_are_summed_over_both_threads_and_since_the_last_line() {
        let names = [
            c"",
            c"vkCmdDraw",
            c"vkCmdDrawIndexed",
            c"vkCmdSetScissor",
            c"submit",
        ]
        .map(CStr::as_ptr);
        let thread = |n: [u64; 5]| {
            n.map(|n| PnVkbEncKind {
                n: n.into(),
                ..Default::default()
            })
        };
        let (a, b) = (thread([0, 10, 0, 6, 1]), thread([0, 0, 30, 0, 1]));
        let line = || {
            let mut to = [0; 200];
            // SAFETY: five items each.
            unsafe {
                pn_vkb_enc_pace(
                    names.as_ptr(),
                    a.as_ptr(),
                    b.as_ptr(),
                    5,
                    2.0,
                    to.as_mut_ptr(),
                    to.len(),
                )
            };
            // SAFETY: it ends with a zero.
            unsafe { CStr::from_ptr(to.as_ptr()) }
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            line(),
            "draws 0.00 (20), dynamic state 0.00 (3), part submits 0.00 (1)"
        );
        b[2].n.store(34, Relaxed);
        assert_eq!(line(), "draws 0.00 (2)");
    }

    #[test]
    fn a_wait_for_the_turn_is_no_work() {
        let t = PnVkbEncStats {
            calls: 10,
            busy_ns: 9_000_000,
            turn_ns: 2_000_000,
            two: true,
            ..Default::default()
        };
        assert_eq!(
            stats(&t, 2.0),
            "command encoder per frame: 5 calls (0 made directly to keep order), busy 3.50 ms; the replay thread waited 0.00 ms \
             (0.0 times); on two threads, which waited 1.00 ms for their turn to submit"
        );
    }

    #[test]
    fn a_line_that_does_not_fit_is_cut() {
        let mut to = [1; 8];
        let t = PnVkbEncStats {
            calls: 4,
            ..Default::default()
        };
        // SAFETY: its size.
        unsafe { pn_vkb_enc_stats(&t, 1.0, to.as_mut_ptr(), to.len()) };
        // SAFETY: it ends with a zero.
        assert_eq!(unsafe { CStr::from_ptr(to.as_ptr()) }, c"command");
    }

    #[test]
    fn every_call_has_its_group() {
        for (name, place) in [
            ("vkCmdDrawMeshTasksEXT", 1),
            ("vkCmdClearAttachments", 6),
            ("vkCmdClearColorImage", 8),
            ("vkCmdUpdateBuffer", 8),
            ("vkUpdateDescriptorSets", 0),
            ("vkCmdDispatchBase", 9),
            ("vkCmdSetVertexInputEXT", 3),
            ("vkCmdSetAttachmentFeedbackLoopEnableEXT", 5),
        ] {
            assert_eq!(GROUPS[group(name)], GROUPS[place], "{name}");
        }
    }
}
