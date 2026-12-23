// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A set of hashes in slots by their low bits. What the runs used is saved in the order of the slots, so the files stay
//! what they were.

/// At most half full; 0 marks an empty slot.
#[derive(Default)]
pub struct Hashes {
    slots: Vec<u64>,
    len: usize,
}

impl Hashes {
    fn slot(slots: &[u64], h: u64) -> usize {
        let last = slots.len() - 1;
        let mut j = h as usize & last;
        while slots[j] != 0 && slots[j] != h {
            j = (j + 1) & last;
        }
        j
    }

    /// Whether `h` is new to the set. (0 is kept as 1.)
    pub fn add(&mut self, h: u64) -> bool {
        let h = h.max(1);
        if 2 * (self.len + 1) > self.slots.len() {
            let mut more = vec![0; (2 * self.slots.len()).max(1024)];
            for h in self.iter() {
                let j = Self::slot(&more, h);
                more[j] = h;
            }
            self.slots = more;
        }
        let j = Self::slot(&self.slots, h);
        let new = self.slots[j] == 0;
        self.slots[j] = h;
        self.len += usize::from(new);
        new
    }

    pub fn has(&self, h: u64) -> bool {
        !self.slots.is_empty() && self.slots[Self::slot(&self.slots, h)] == h
    }

    /// In the order of the slots.
    pub fn iter(&self) -> impl Iterator<Item = u64> {
        self.slots.iter().copied().filter(|h| *h != 0)
    }

    pub fn len(&self) -> usize {
        self.len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_each_and_found_after_growing() {
        let mut s = Hashes::default();
        assert!(!s.has(1));
        assert!(s.add(0) && !s.add(1) && s.has(1));
        let key = |i: u64| i.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        assert!((2..=5000).all(|i| s.add(key(i))));
        assert!((2..=5000).all(|i| s.has(key(i)) && !s.add(key(i))));
        assert_eq!((s.len(), s.iter().count()), (5000, 5000));
        assert!(!s.has(2));
    }
}
