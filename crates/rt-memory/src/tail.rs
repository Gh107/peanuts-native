// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The guest ranges of a frame's tail (`DM_NVN_TAIL_RELEASE`): what is known of the ones a submission reads, and the ones
//! the CPU still has to write for the GPU.

/// Slots of a [`RangeMap`], a power of two, and how many are looked at for a range.
const SLOTS: usize = 256;
const PROBES: usize = 4;

#[derive(Clone, Copy, Default)]
struct Slot<T> {
    addr: u64,
    len: u64,
    /// The round it was put in; another one's is free.
    round: u32,
    value: T,
}

/// A value for each range of guest memory, by its exact start and length. Its size is fixed: a range that finds no room takes
/// another's, so a value may be gone but is never wrong.
pub struct RangeMap<T> {
    slots: Box<[Slot<T>]>,
    round: u32,
}

impl<T: Copy + Default> Default for RangeMap<T> {
    fn default() -> Self {
        RangeMap {
            slots: vec![Slot::default(); SLOTS].into(),
            round: 1,
        }
    }
}

impl<T: Copy + Default> RangeMap<T> {
    pub fn clear(&mut self) {
        self.round = self.round.wrapping_add(1);
        if self.round == 0 {
            self.slots.fill(Slot::default());
            self.round = 1;
        }
    }

    fn places(addr: u64, len: u64) -> impl Iterator<Item = usize> {
        let hash = (addr ^ len.rotate_left(40)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        (0..PROBES).map(move |i| (hash as usize + i) % SLOTS)
    }

    pub fn get(&self, addr: u64, len: u64) -> Option<T> {
        Self::places(addr, len)
            .map(|i| &self.slots[i])
            .find(|s| s.round == self.round && s.addr == addr && s.len == len)
            .map(|s| s.value)
    }

    /// Returns the value it had.
    pub fn put(&mut self, addr: u64, len: u64, value: T) -> Option<T> {
        let round = self.round;
        let same = |s: &Slot<T>| s.round == round && s.addr == addr && s.len == len;
        let slots = &self.slots;
        let had = Self::places(addr, len).find(|i| same(&slots[*i]));
        let free = Self::places(addr, len).find(|i| slots[*i].round != round);
        let first = Self::places(addr, len).next().unwrap_or(0);
        let before = had.map(|i| slots[i].value);
        self.slots[had.or(free).unwrap_or(first)] = Slot {
            addr,
            len,
            round,
            value,
        };
        before
    }
}

/// Ranges of submissions on the queue that the CPU writes once the GPU is far enough. Until then nothing else may read them in
/// guest memory, nor write them.
#[derive(Default)]
pub struct Held {
    /// Start, end and the fence of the submission that holds it.
    ranges: Vec<(u64, u64, u64)>,
}

impl Held {
    pub fn add(&mut self, fence: u64, addr: u64, len: u64) {
        if len != 0 {
            self.ranges.push((addr, addr.saturating_add(len), fence));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Forgets what the submissions up to `released` held.
    pub fn forget(&mut self, released: u64) {
        self.ranges.retain(|(.., fence)| *fence > released);
    }

    /// The last submission that holds some of the range.
    pub fn holder(&self, addr: u64, len: u64) -> Option<u64> {
        let end = addr.saturating_add(len);
        let hit = |(lo, hi, _): &&(u64, u64, u64)| addr < *hi && *lo < end;
        self.ranges
            .iter()
            .filter(hit)
            .map(|(.., fence)| *fence)
            .max()
    }
}

/// Writes kept by their ranges; one more counts as a write anywhere.
const WRITES: usize = 1024;
/// The fence of the submission that is being recorded.
const OPEN: u64 = u64::MAX;

/// What submissions the GPU has not done yet write, whose bytes the CPU does not know.
#[derive(Default)]
pub struct Writes {
    /// Fence, start and end.
    ranges: Vec<(u64, u64, u64)>,
    /// The last submission that may write anywhere; 0 = none.
    anywhere: u64,
}

impl Writes {
    pub fn add(&mut self, addr: u64, len: u64) {
        let write = (OPEN, addr, addr.saturating_add(len));
        if len == 0 || self.ranges.last() == Some(&write) {
            return;
        }
        if self.ranges.len() == WRITES {
            self.add_anywhere();
        } else {
            self.ranges.push(write);
        }
    }

    pub fn add_anywhere(&mut self) {
        self.anywhere = OPEN;
    }

    /// The submission being recorded gets its fence.
    pub fn commit(&mut self, fence: u64) {
        for (f, ..) in self.ranges.iter_mut().rev() {
            if *f != OPEN {
                break;
            }
            *f = fence;
        }
        if self.anywhere == OPEN {
            self.anywhere = fence;
        }
    }

    /// Forgets the writes of the submissions up to `done`.
    pub fn forget(&mut self, done: u64) {
        self.ranges.retain(|(fence, ..)| *fence > done);
    }

    /// Whether a write that is not done may touch the range.
    pub fn overlap(&self, addr: u64, len: u64, done: u64) -> bool {
        let end = addr.saturating_add(len);
        let hit = |(fence, lo, hi): &(u64, u64, u64)| *fence > done && addr < *hi && *lo < end;
        self.anywhere > done || self.ranges.iter().any(hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_found_by_its_start_and_its_length() {
        let mut m = RangeMap::default();
        assert_eq!(m.get(0, 0), None, "an empty slot is no range");
        assert_eq!(m.put(0x1000, 256, 1), None);
        assert_eq!(m.put(0x1000, 128, 2), None);
        assert_eq!((m.get(0x1000, 256), m.get(0x1000, 128)), (Some(1), Some(2)));
        assert_eq!(m.get(0x1000, 64), None);
        assert_eq!(m.put(0x1000, 256, 3), Some(1));
        assert_eq!(m.get(0x1000, 256), Some(3));
        m.clear();
        assert_eq!(m.get(0x1000, 256), None);
        m.round = u32::MAX;
        m.put(0x1000, 256, 4);
        m.clear();
        assert_eq!((m.round, m.get(0x1000, 256)), (1, None));
    }

    #[test]
    fn a_full_map_forgets_but_never_mixes_up() {
        let mut m = RangeMap::default();
        for i in 0..5000_u64 {
            m.put(i * 256, 256, i);
            assert_eq!(m.get(i * 256, 256), Some(i));
        }
        let kept = (0..5000).filter(|i| m.get(i * 256, 256).is_some());
        for i in kept {
            assert_eq!(m.get(i * 256, 256), Some(i));
        }
    }

    #[test]
    fn held_ranges_are_found_by_bytes_and_go_with_their_submission() {
        let mut h = Held::default();
        assert_eq!(h.holder(0, u64::MAX), None);
        h.add(7, 0x1000, 16);
        h.add(8, 0x3000, 16);
        h.add(8, 0x5000, 0);
        assert_eq!(
            (h.holder(0x100f, 1), h.holder(0x300f, u64::MAX)),
            (Some(7), Some(8))
        );
        assert_eq!((h.holder(0x1010, 16), h.holder(0xff0, 16)), (None, None));
        assert_eq!(
            (h.holder(0x2000, 0x1000), h.holder(0x5000, 16)),
            (None, None)
        );
        assert_eq!(h.holder(0, u64::MAX), Some(8), "the last of them");
        h.forget(7);
        assert_eq!(
            (h.holder(0x1000, 16), h.holder(0x3000, 16)),
            (None, Some(8))
        );
        h.forget(8);
        assert!(h.is_empty());
    }

    #[test]
    fn a_write_is_in_the_way_until_its_submission_is_done() {
        let mut w = Writes::default();
        assert!(!w.overlap(0, u64::MAX, 0));
        w.add(0x1000, 16);
        w.add(0x1000, 16);
        w.add(0x4000, 0);
        assert_eq!(w.ranges.len(), 1);
        assert!(
            w.overlap(0x100F, 1, 9) && !w.overlap(0x1010, 1, 9),
            "not committed"
        );
        w.commit(10);
        w.add(0x2000, 16);
        w.commit(11);
        assert!(w.overlap(0x1000, 1, 9) && !w.overlap(0x1000, 1, 10));
        assert!(w.overlap(0x2000, 1, 10) && !w.overlap(0x2000, 1, 11));
        w.forget(10);
        assert_eq!(w.ranges.len(), 1);
        w.add_anywhere();
        assert!(w.overlap(0x9000, 1, 11));
        w.commit(12);
        assert!(w.overlap(0x9000, 1, 11) && !w.overlap(0x9000, 1, 12));
    }

    #[test]
    fn too_many_writes_are_a_write_anywhere() {
        let mut w = Writes::default();
        for i in 0..=WRITES as u64 {
            assert!(!w.overlap(1, 1, 0));
            w.add(0x1000 + i * 16, 16);
        }
        assert!(w.overlap(1, 1, 0));
    }
}
