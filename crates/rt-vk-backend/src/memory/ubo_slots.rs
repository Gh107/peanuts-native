// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Where the uniform buffers of each stage and register were last found (`DM_VK_UB_SLOT_MEMO`): the last four ranges of
//! guest memory that lie in one buffer without a break. A game that puts each draw's uniforms behind the last one's moves
//! through such a range, and the memo of exact ranges (`DM_VK_GAR_MEMO`) misses every time. After nxnative's `cbuf_desc`.
//!
//! A range counts while no segment and no virtual pool's map changed. Whether an update waits over the uniforms, whether
//! they are copied and how they are aligned is asked for every draw, after this.

use rt_memory::{PN_MEM_GS_GAP, PN_MEM_GS_PART, PnMemGsAnswer};
use std::cell::UnsafeCell;

const STAGES: usize = 8;
const REGISTERS: usize = 16;
const WAYS: usize = 4;

/// Guest memory `[lo, hi)` at `offset` of a buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbUboRange {
    pub lo: u64,
    pub hi: u64,
    pub buffer: u64,
    pub offset: u64,
    /// The generations it was found in (`vka_gmem_gen`).
    pub segments: u64,
    pub pools: u64,
}

impl PnVkbUboRange {
    fn holds(&self, addr: u64, len: u64) -> bool {
        addr >= self.lo && addr.checked_add(len).is_some_and(|end| end <= self.hi)
    }
}

struct Slots {
    /// The last one first; `hi` 0: empty.
    ways: [[[PnVkbUboRange; WAYS]; REGISTERS]; STAGES],
    any: bool,
}

const NONE: PnVkbUboRange = PnVkbUboRange {
    lo: 0,
    hi: 0,
    buffer: 0,
    offset: 0,
    segments: 0,
    pools: 0,
};

impl Slots {
    const fn new() -> Self {
        Self {
            ways: [[[NONE; WAYS]; REGISTERS]; STAGES],
            any: false,
        }
    }

    fn reset(&mut self) {
        if self.any {
            *self = Self::new();
        }
    }

    fn slot(&mut self, stage: u32, register: u32) -> Option<&mut [PnVkbUboRange; WAYS]> {
        self.ways
            .get_mut(stage as usize)?
            .get_mut(register as usize)
    }

    /// The buffer and the offset in it of `[addr, addr + len)`, all of it.
    fn find(
        &mut self,
        stage: u32,
        register: u32,
        (addr, len): (u64, u64),
        (segments, pools): (u64, u64),
    ) -> Option<(u64, u64)> {
        let ways = self.slot(stage, register)?;
        let at = ways.iter().position(|w| {
            len != 0 && w.holds(addr, len) && w.segments == segments && w.pools == pools
        })?;
        ways[..=at].rotate_right(1);
        Some((
            ways[0].buffer,
            ways[0].offset.checked_add(addr - ways[0].lo)?,
        ))
    }

    /// In the place of the same range of before, or of the one used longest ago.
    fn put(&mut self, stage: u32, register: u32, range: PnVkbUboRange) {
        if range.lo >= range.hi || range.buffer == 0 {
            return;
        }
        let Some(ways) = self.slot(stage, register) else {
            return;
        };
        let same = ways.iter().position(|w| w.lo == range.lo);
        let at = same.unwrap_or(WAYS - 1);
        ways[..=at].rotate_right(1);
        ways[0] = range;
        self.any = true;
    }
}

struct Replay(UnsafeCell<Slots>);

// SAFETY: only the replay's thread calls the functions below.
unsafe impl Sync for Replay {}

static SLOTS: Replay = Replay(UnsafeCell::new(Slots::new()));

/// Where the uniforms `[addr, addr + len)` of a stage's register are, if a range remembered for it holds them all.
///
/// # Safety
/// On the replay's thread; `buffer` and `offset` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ubo_slot_find(
    stage: u32,
    register: u32,
    addr: u64,
    len: u64,
    segments: u64,
    pools: u64,
    buffer: *mut u64,
    offset: *mut u64,
) -> bool {
    // SAFETY: per contract.
    unsafe {
        let slots = &mut *SLOTS.0.get();
        let Some((b, o)) = slots.find(stage, register, (addr, len), (segments, pools)) else {
            return false;
        };
        *buffer = b;
        *offset = o;
    }
    true
}

// An ordinary UBO lookup has already resolved this request. Cache only an
// uninterrupted span that agrees with it. Never cross the gap into a placed
// segment, or the end of either the virtual run or its physical backing.
fn span(
    addr: u64,
    lookup: impl Fn(u64) -> (u32, PnMemGsAnswer),
    sparse: impl Fn(u64) -> (u64, u64),
) -> Option<PnVkbUboRange> {
    let (kind, g) = lookup(addr);
    let (lo, hi, offset, part) = match kind {
        PN_MEM_GS_PART => (g.lo, g.hi, g.boff, g),
        PN_MEM_GS_GAP => {
            let base = (addr & !0xffff).max(g.lo);
            let (n, physical) = sparse(base);
            let (lo, n, physical) = if n > addr - base {
                (base, n, physical)
            } else {
                let (n, physical) = sparse(addr);
                (addr, n, physical)
            };
            if n == 0 {
                return None;
            }
            let (part, p) = lookup(physical);
            if part != PN_MEM_GS_PART {
                return None;
            }
            let bytes = n.min(g.hi - lo).min(p.hi - physical);
            (lo, lo + bytes, p.boff.checked_add(physical - p.lo)?, p)
        }
        _ => return None,
    };
    (part.shadow == 0 && part.buf != 0).then_some(PnVkbUboRange {
        lo,
        hi,
        offset,
        buffer: part.buf,
        ..Default::default()
    })
}

/// Record a successful lookup under its original segment and virtual map generations.
/// A change to either generation makes the entry ineligible for reuse.
///
/// # Safety
/// Only the replay thread may call this. The callback must take the segment
/// read lock, initialize the answer and return the result of pn_mem_gs_lookup.
/// The sparse callback follows the nvn_sparse_run contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ubo_remember(
    stage: u32,
    register: u32,
    addr: u64,
    len: u64,
    buffer: u64,
    offset: u64,
    segments: u64,
    pools: u64,
    lookup: unsafe extern "C" fn(u64, *mut PnMemGsAnswer) -> u32,
    sparse: unsafe extern "C" fn(u64, u64, *mut u64) -> u64,
) {
    let Some(mut r) = span(
        addr,
        |a| {
            let mut answer = PnMemGsAnswer::default();
            // SAFETY: the callback receives a writable answer.
            (unsafe { lookup(a, &mut answer) }, answer)
        },
        |a| {
            let mut physical = 0;
            // SAFETY: physical is a writable address.
            (unsafe { sparse(a, 1 << 20, &mut physical) }, physical)
        },
    ) else {
        return;
    };
    if r.buffer == buffer && r.holds(addr, len) && r.offset.checked_add(addr - r.lo) == Some(offset)
    {
        r.segments = segments;
        r.pools = pools;
        // SAFETY: the replay thread owns the slots.
        unsafe { (*SLOTS.0.get()).put(stage, register, r) };
    }
}

/// Forgets all: the replay begins a submission.
///
/// # Safety
/// On the replay's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ubo_slots_reset() {
    // SAFETY: per contract.
    unsafe { (*SLOTS.0.get()).reset() };
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: (u64, u64) = (3, 9);

    fn range(lo: u64, hi: u64, buffer: u64) -> PnVkbUboRange {
        PnVkbUboRange {
            lo,
            hi,
            buffer,
            offset: 0x40,
            segments: NOW.0,
            pools: NOW.1,
        }
    }

    #[test]
    fn uniforms_that_move_through_a_range_are_found_and_others_are_not() {
        let mut s = Slots::new();
        s.put(1, 3, range(0x1000, 0x3000, 7));
        for at in (0x1000..=0x2f00).step_by(0x100) {
            assert_eq!(
                s.find(1, 3, (at, 0x100), NOW),
                Some((7, 0x40 + at - 0x1000))
            );
        }
        let mut miss = |stage, register, at, len| s.find(stage, register, (at, len), NOW).is_none();
        assert!(miss(1, 3, 0x2f01, 0x100)); // past the end
        assert!(miss(1, 3, 0xfff, 0x10)); // before the start
        assert!(miss(1, 3, 0x1000, 0) && miss(1, 3, 0x1000, u64::MAX));
        assert!(miss(1, 2, 0x1000, 16) && miss(0, 3, 0x1000, 16)); // another register, stage
        assert!(miss(8, 0, 0x1000, 16) && miss(0, 16, 0x1000, 16));
        s.put(1, 4, range(u64::MAX - 0xff, u64::MAX, 7));
        assert!(s.find(1, 4, (u64::MAX - 0xf, 0x20), NOW).is_none()); // wraps
    }

    #[test]
    fn four_pools_in_turn_all_stay_and_a_fifth_takes_the_oldest_place() {
        let mut s = Slots::new();
        let pool = |i: u64| range(i << 20, (i << 20) + 0x10000, i);
        for i in 1..=4 {
            s.put(0, 0, pool(i));
        }
        for i in [1, 2, 3, 4, 2, 1, 4, 3, 1] {
            assert_eq!(s.find(0, 0, ((i << 20) + 16, 256), NOW), Some((i, 0x50)));
        }
        s.put(0, 0, pool(5)); // 2 was used longest ago
        let found = [1, 2, 3, 4, 5].map(|i| s.find(0, 0, (i << 20, 16), NOW).is_some());
        assert_eq!(found, [true, false, true, true, true]);
        s.put(0, 0, pool(4)); // the same range again takes its own place
        assert!(
            [1, 3, 4, 5]
                .iter()
                .all(|i| s.find(0, 0, (i << 20, 16), NOW).is_some())
        );
    }

    #[test]
    fn a_map_changed_inside_the_range_ends_it() {
        let mut s = Slots::new();
        s.put(0, 0, range(0x10000, 0x90000, 7));
        // pages 0x40000.. of the pool were mapped elsewhere: another pool generation
        assert!(s.find(0, 0, (0x10000, 256), (NOW.0, NOW.1 + 1)).is_none());
        assert!(s.find(0, 0, (0x10000, 256), (NOW.0 + 1, NOW.1)).is_none());
        let now = (NOW.0, NOW.1 + 1);
        let cut = PnVkbUboRange {
            pools: now.1,
            ..range(0x10000, 0x40000, 7)
        };
        s.put(0, 0, cut);
        assert!(s.find(0, 0, (0x3ff00, 256), now).is_some());
        assert!(s.find(0, 0, (0x3ff00, 512), now).is_none()); // into the part mapped elsewhere
    }

    #[test]
    fn nothing_is_kept_of_an_empty_range_or_one_without_a_buffer() {
        let mut s = Slots::new();
        s.put(0, 0, range(0x1000, 0x1000, 7));
        s.put(0, 0, range(0x1000, 0x2000, 0));
        assert_eq!(s.ways[0][0], [NONE; WAYS]);
        s.put(0, 0, range(0x1000, 0x2000, 7));
        s.reset();
        assert_eq!(s.ways[0][0], [NONE; WAYS]);
    }
    #[test]
    fn sparse_ranges_stop_at_the_gap_or_the_physical_part() {
        let gap = PnMemGsAnswer {
            lo: 0x10000,
            hi: 0x18000,
            ..Default::default()
        };
        let physical = PnMemGsAnswer {
            lo: 0x40000,
            hi: 0x46000,
            boff: 128,
            buf: 9,
            ..Default::default()
        };
        let translated = |p| {
            span(
                0x10100,
                |a| {
                    if a < 0x40000 {
                        (PN_MEM_GS_GAP, gap)
                    } else {
                        (PN_MEM_GS_PART, p)
                    }
                },
                |_| (0x10000, 0x41000),
            )
        };
        let range = translated(physical).unwrap();
        assert_eq!(
            (range.lo, range.hi, range.offset),
            (0x10000, 0x15000, 0x1080)
        );
        assert_eq!(
            translated(PnMemGsAnswer {
                hi: 0x50000,
                ..physical
            })
            .unwrap()
            .hi,
            gap.hi
        );
        assert!(
            translated(PnMemGsAnswer {
                shadow: 1,
                ..physical
            })
            .is_none()
        );
        assert!(
            span(
                0x10100,
                |_| (rt_memory::PN_MEM_GS_HOLE, gap),
                |_| unreachable!()
            )
            .is_none()
        );
        assert!(!range.holds(0x11000, u64::MAX));
    }
}
