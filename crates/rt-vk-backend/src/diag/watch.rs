// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_RANGE_WATCH=<hex addr>[+<hex bytes>]` (default 16 bytes, at most 64): who writes those guest bytes, whatever the
//! path (a storage binding, a store through a loaded address, a copy, a fill, inline data).
//!
//! In `DM_VK_RANGE_WATCH_FRAMES` (default 3) frames from `DM_VK_LOG_FROM`, the GPU copies the range into a slot of its own
//! before the submission's first dispatch or transfer and after each one. Once the submission is done, every step that
//! changed the bytes is logged with its shader key or transfer, then the bytes the CPU reads. Draws are not separated:
//! what a draw writes shows at the next step or at the submission's end. The replay records the copies
//! ([`pn_vkb_diag_watch_step`] says which); what they mean is worked out here.

use super::cfmt::{G, Hex, words};
use super::{PnVkbDiagHost, with};
use rt_config::PN_DBG_RANGE_WATCH;
use std::sync::atomic::Ordering::Relaxed;

/// Steps of one submission that are followed.
pub const PN_VKB_WATCH_SLOTS: usize = 192;
/// Submissions that are followed at once.
pub const PN_VKB_WATCH_SETS: usize = 8;
/// Bytes of one slot.
pub const PN_VKB_WATCH_BYTES: usize = 64;
const LINES: i32 = 400;

/// The copy to record for one step.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbWatchCopy {
    /// The guest range.
    pub addr: u64,
    pub len: u64,
    /// The set whose memory takes it ([`PnVkbDiagHost::watch_memory`]) and the byte offset in it.
    pub set: u32,
    pub offset: u32,
}

#[derive(Clone, Copy)]
struct Step {
    kind: u8,
    key: u64,
    from: u64,
    to: u64,
}

struct Set {
    frame: u64,
    fence: u64,
    len: usize,
    /// What the CPU read when the first step was recorded.
    recorded: [u32; 16],
    steps: Vec<Step>,
}

#[derive(Default)]
pub(super) struct RangeWatch {
    lines: i32,
    /// The sets in use, by index.
    sets: [Option<Box<Set>>; PN_VKB_WATCH_SETS],
    /// The recording submission's.
    open: Option<usize>,
}

impl RangeWatch {
    fn step(&mut self, h: &PnVkbDiagHost, step: Step) -> Option<PnVkbWatchCopy> {
        let first = step.kind == b's';
        if first == self.open.is_some() {
            return None;
        }
        let (addr, len) = range(h)?;
        let (frame, from) = (h.frame(), h.log_from());
        let frames = h.live().map_or(3, |l| l.range_watch_frames.load(Relaxed));
        if frame < from || frame >= from.saturating_add(frames.into()) {
            return None;
        }
        if first {
            // every set in flight, or no memory: this submission is not followed
            let i = self.sets.iter().position(Option::is_none)?;
            memory(h, i)?;
            let mut recorded = [0; 16];
            h.read(addr, &mut recorded[..len / 4]);
            self.sets[i] = Some(Box::new(Set {
                frame,
                fence: 0,
                len,
                recorded,
                steps: Vec::with_capacity(PN_VKB_WATCH_SLOTS),
            }));
            self.open = Some(i);
        }
        let i = self.open?;
        let set = self.sets[i].as_mut()?;
        if set.steps.len() >= PN_VKB_WATCH_SLOTS {
            return None;
        }
        set.steps.push(step);
        Some(PnVkbWatchCopy {
            addr,
            len: set.len as u64,
            set: i as u32,
            offset: ((set.steps.len() - 1) * PN_VKB_WATCH_BYTES) as u32,
        })
    }

    fn commit(&mut self, fence: u64) -> bool {
        let open = self.open.take();
        if let Some(set) = open.and_then(|i| self.sets[i].as_mut()) {
            set.fence = fence;
        }
        open.is_some()
    }

    fn done(&mut self, h: &PnVkbDiagHost, fence: u64) {
        for i in 0..self.sets.len() {
            if self.open == Some(i) || self.sets[i].as_ref().is_none_or(|s| s.fence != fence) {
                continue;
            }
            if let (Some(set), Some(slots)) = (self.sets[i].take(), memory(h, i)) {
                // SAFETY: the set's memory holds every slot, and the submission that wrote it has completed.
                let slots: &[[u32; 16]] =
                    unsafe { std::slice::from_raw_parts(slots.cast(), set.steps.len()) };
                self.log(h, &set, slots);
            }
        }
    }

    /// A submission whose bytes no step changed, and which the CPU reads as the GPU left them and as it read them when they
    /// were recorded, is not logged.
    fn log(&mut self, h: &PnVkbDiagHost, set: &Set, slots: &[[u32; 16]]) {
        let n = set.len / 4;
        let slot = |i: usize| &slots[i][..n];
        let mut now = [0u32; 16];
        let readable = range(h).is_some_and(|(addr, _)| h.read(addr, &mut now[..n]));
        let (now, recorded) = (&now[..n], &set.recorded[..n]);
        let last = slots.len() - 1;
        let changed = (1..=last).any(|i| slot(i) != slot(i - 1));
        if !changed && readable && now == slot(last) && now == recorded {
            return;
        }
        let limit = h.log_lines(LINES);
        let mut line = |text: &dyn Fn() -> String| {
            // counted past the limit too, so a limit raised later has to make up for the lines not logged
            self.lines = self.lines.saturating_add(1);
            if self.lines <= limit {
                h.log(format!("range watch: frame {} {}", set.frame, text()));
            }
        };
        line(&|| {
            format!(
                "fence {}: {last} steps; at recording the CPU read {}, the GPU before the first step {}",
                set.fence,
                words(recorded),
                words(slot(0))
            )
        });
        for (i, s) in set.steps.iter().enumerate().skip(1) {
            if slot(i) == slot(i - 1) {
                continue;
            }
            line(&|| {
                let bytes = slot(i);
                let floats: Vec<String> = bytes
                    .iter()
                    .take(8)
                    .map(|w| G::from(f32::from_bits(*w)).to_string())
                    .collect();
                format!(
                    "step {i} {} wrote {} ({})",
                    s.name(),
                    words(bytes),
                    floats.join(" ")
                )
            });
        }
        if readable {
            line(&|| format!("fence {} done: the CPU reads {}", set.fence, words(now)));
        }
    }
}

impl Step {
    fn name(&self) -> String {
        let how = match self.kind {
            b'd' => return format!("dispatch of {:016x}", self.key),
            b'e' => return "the submission's end (draws since the last step)".into(),
            b'c' => "copy",
            b'f' => "fill",
            b'u' => "inline data",
            _ => "texture to buffer",
        };
        format!("{how} {} -> {}", Hex(self.from), Hex(self.to))
    }
}

/// The watched range; whole words, at most one slot.
fn range(h: &PnVkbDiagHost) -> Option<(u64, usize)> {
    let c = h.cfg()?;
    if c.debug.flags & PN_DBG_RANGE_WATCH == 0 {
        return None;
    }
    let len = usize::try_from(c.draw.range_watch_len).ok()?;
    let len = len.min(PN_VKB_WATCH_BYTES) & !3;
    (len > 0).then_some((c.draw.range_watch_addr, len))
}

fn memory(h: &PnVkbDiagHost, set: usize) -> Option<*const u8> {
    // SAFETY: the host makes the set's memory or returns the one it has.
    let p = unsafe { h.watch_memory?(set as u32) };
    (!p.is_null()).then_some(p)
}

/// A dispatch or transfer is recorded: before the submission's first one (`kind` 's'), or after each one: 'd' a dispatch of
/// shader `key`, 'c' a copy `from` -> `to`, 'f' a fill of `to`, 'u' inline data into `to`, 't' a texture's bytes written
/// into `to`, 'e' the submission's end. Returns whether the copy in `out` is to be recorded now.
///
/// # Safety
///
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_watch_step(
    kind: u8,
    key: u64,
    from: u64,
    to: u64,
    out: *mut PnVkbWatchCopy,
) -> bool {
    // SAFETY: as documented.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return false;
    };
    let step = Step {
        kind,
        key,
        from,
        to,
    };
    match with(|h, d| d.watch.step(h, step)) {
        Some(copy) => {
            *out = copy;
            true
        }
        None => false,
    }
}

/// The submission is committed with `fence`: true = call [`pn_vkb_diag_watch_done`] once it has completed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_watch_commit(fence: u64) -> bool {
    with(|_, d| d.watch.commit(fence))
}

/// The submission with `fence` has completed: its steps are compared and logged.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_watch_done(fence: u64) {
    with(|h, d| d.watch.done(h, fence));
}

#[cfg(test)]
mod tests {
    use super::super::testhost::World;
    use super::*;

    const ADDR: u64 = 0x8000;

    fn world() -> World {
        let w = World::new();
        w.cfg(|c| {
            c.debug.flags = PN_DBG_RANGE_WATCH;
            c.draw.range_watch_addr = ADDR;
            c.draw.range_watch_len = 8;
        });
        w.write(ADDR, &[1, 2]);
        w
    }

    fn step(kind: u8, key: u64, from: u64, to: u64) -> Step {
        Step {
            kind,
            key,
            from,
            to,
        }
    }

    /// The memory of one set: the first two words of each slot, the rest what other submissions left.
    fn slots(w: &World, values: &[[u32; 2]]) {
        let mut words = vec![0xEEEE_EEEE; PN_VKB_WATCH_SLOTS * PN_VKB_WATCH_BYTES / 4];
        for (i, v) in values.iter().enumerate() {
            words[i * 16..][..2].copy_from_slice(v);
        }
        w.slots(words);
    }

    #[test]
    fn each_step_that_changed_the_bytes_is_logged_with_what_it_was() {
        let w = world();
        let h = w.host();
        w.frame(1);
        slots(
            &w,
            &[
                [1, 2],
                [0x3f80_0000, 2],
                [0x3f80_0000, 2],
                [3, 2],
                [4, 2],
                [5, 2],
                [6, 2],
                [7, 2],
            ],
        );
        let mut r = RangeWatch::default();
        let copy = r.step(&h, step(b's', 0, 0, 0)).unwrap();
        assert_eq!(
            (copy.addr, copy.len, copy.set, copy.offset),
            (ADDR, 8, 0, 0)
        );
        assert!(r.step(&h, step(b's', 0, 0, 0)).is_none(), "only the first");
        assert_eq!(r.step(&h, step(b'd', 0xAB, 0, 0)).unwrap().offset, 64);
        r.step(&h, step(b'c', 0, 0x10, 0x20));
        r.step(&h, step(b'c', 0, 0x10, 0x20));
        r.step(&h, step(b'f', 0, 0, 0x20));
        r.step(&h, step(b'u', 0, 4, 0x20));
        r.step(&h, step(b't', 0, 0, 0));
        r.step(&h, step(b'e', 0, 0, 0));
        assert!(r.commit(9));
        assert!(!r.commit(10), "nothing open");
        r.done(&h, 8);
        assert!(w.log().is_empty(), "another submission's fence");
        w.write(ADDR, &[7, 2]);
        r.done(&h, 9);
        super::super::reference::same_as_c("watch", &w.log());
    }

    #[test]
    fn unchanged_bytes_are_not_logged_and_free_their_set() {
        let w = world();
        let h = w.host();
        slots(&w, &[[1, 2]; 2]);
        let mut r = RangeWatch::default();
        for fence in 1..20 {
            assert_eq!(r.step(&h, step(b's', 0, 0, 0)).unwrap().set, 0);
            r.step(&h, step(b'e', 0, 0, 0));
            r.commit(fence);
            r.done(&h, fence);
        }
        assert!(w.log().is_empty());
        // the same bytes, but the CPU reads others by now, or none
        r.step(&h, step(b's', 0, 0, 0));
        r.commit(20);
        w.unmap(ADDR);
        r.done(&h, 20);
        assert_eq!(w.log().len(), 1, "no line for bytes the CPU cannot read");
    }

    #[test]
    fn a_raised_limit_makes_up_for_the_lines_not_logged() {
        let w = world();
        let h = w.host();
        slots(&w, &[[1, 2], [3, 2]]);
        let mut r = RangeWatch::default();
        // three lines each: 1 logged and 2 counted, 6 counted, then room for the 7th
        for (fence, limit, logged) in [(1, 1, 1), (2, 1, 0), (3, 7, 1)] {
            w.live().log_lines_limit.store(limit, Relaxed);
            r.step(&h, step(b's', 0, 0, 0));
            r.step(&h, step(b'e', 0, 0, 0));
            r.commit(fence);
            r.done(&h, fence);
            assert_eq!(w.log().len(), logged, "{fence}");
        }
    }

    #[test]
    fn slots_and_sets_run_out_quietly() {
        let w = world();
        let h = w.host();
        slots(&w, &[]);
        let mut r = RangeWatch::default();
        for set in 0..PN_VKB_WATCH_SETS {
            assert!(r.step(&h, step(b's', 0, 0, 0)).is_some());
            for _ in 1..PN_VKB_WATCH_SLOTS {
                assert!(r.step(&h, step(b'd', 1, 0, 0)).is_some());
            }
            assert!(r.step(&h, step(b'd', 1, 0, 0)).is_none(), "slots full");
            assert!(r.commit(set as u64 + 1));
        }
        assert!(r.step(&h, step(b's', 0, 0, 0)).is_none(), "all in flight");
        assert!(r.step(&h, step(b'd', 1, 0, 0)).is_none(), "not followed");
        assert!(!r.commit(99));
        r.done(&h, 3);
        assert_eq!(r.step(&h, step(b's', 0, 0, 0)).unwrap().set, 2);
    }

    #[test]
    fn only_the_frames_asked_for_and_only_with_memory() {
        let w = world();
        let h = w.host();
        let mut r = RangeWatch::default();
        assert!(r.step(&h, step(b's', 0, 0, 0)).is_none(), "no memory");
        slots(&w, &[]);
        w.live().log_from_frame.store(5, Relaxed);
        for (frame, on) in [(4, false), (5, true), (7, true), (8, false)] {
            w.frame(frame);
            assert_eq!(r.step(&h, step(b's', 0, 0, 0)).is_some(), on, "{frame}");
            r.commit(frame);
            r.done(&h, frame);
        }
        w.cfg(|c| c.debug.flags = 0);
        w.frame(5);
        assert!(r.step(&h, step(b's', 0, 0, 0)).is_none(), "off");
    }
}
