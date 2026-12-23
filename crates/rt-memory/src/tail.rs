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
    ranges: Vec<(u64, u64)>,
    lo: u64,
    hi: u64,
    fence: u64,
}

impl Held {
    /// `fence` is the last of the submissions whose ranges are held.
    pub fn add(&mut self, fence: u64, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        let end = addr.saturating_add(len);
        (self.lo, self.hi) = if self.ranges.is_empty() {
            (addr, end)
        } else {
            (self.lo.min(addr), self.hi.max(end))
        };
        self.ranges.push((addr, end));
        self.fence = fence;
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn fence(&self) -> u64 {
        self.fence
    }

    pub fn overlaps(&self, addr: u64, len: u64) -> bool {
        let end = addr.saturating_add(len);
        let hit = |lo: u64, hi: u64| addr < hi && lo < end;
        !self.is_empty()
            && hit(self.lo, self.hi)
            && self.ranges.iter().any(|(lo, hi)| hit(*lo, *hi))
    }

    pub fn clear(&mut self) {
        self.ranges.clear();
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
    fn held_ranges_overlap_by_bytes() {
        let mut h = Held::default();
        assert!(!h.overlaps(0, u64::MAX));
        h.add(7, 0x1000, 16);
        h.add(7, 0x3000, 16);
        h.add(7, 0x5000, 0);
        assert!(h.overlaps(0x100f, 1) && !h.overlaps(0x1010, 16) && !h.overlaps(0xff0, 16));
        assert!(!h.overlaps(0x2000, 0x1000), "between them");
        assert!(h.overlaps(0, u64::MAX) && h.overlaps(0x300f, u64::MAX));
        assert!(!h.overlaps(0x5000, 16));
        assert_eq!(h.fence(), 7);
        h.clear();
        assert!(h.is_empty() && !h.overlaps(0x1000, 16));
    }
}
