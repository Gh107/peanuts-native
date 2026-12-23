// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A map that only grows, for what the draw path looks up at every draw: read without a lock, and what it holds stays
//! where it is for the life of the process.

use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::*};
use std::sync::{Mutex, PoisonError};

struct Node<K, V> {
    key: K,
    value: V,
    next: *const Node<K, V>,
}

/// Chains of leaked nodes, newest first.
pub struct Grown<K: 'static, V: 'static> {
    heads: Box<[AtomicPtr<Node<K, V>>]>,
    adding: Mutex<()>,
    len: AtomicUsize,
}

// SAFETY: a node is written before it is published and never after.
unsafe impl<K: Send + Sync, V: Send + Sync> Sync for Grown<K, V> {}

/// FNV-1a, eight bytes a step: keys are up to about 1 KB and hashed at a draw.
struct Steps(u64);

impl Hasher for Steps {
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 32
    }

    fn write(&mut self, bytes: &[u8]) {
        let words = bytes.chunks_exact(8); // (chunks of up to 8 are a memcpy call each)
        let rest = words.remainder();
        for w in words {
            self.write_u64(u64::from_le_bytes(w.try_into().unwrap()));
        }
        if !rest.is_empty() {
            let mut w = [0; 8];
            w[..rest.len()].copy_from_slice(rest);
            self.write_u64(u64::from_le_bytes(w));
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(0x100_0000_01b3).rotate_left(23);
    }

    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

impl<K: Hash + Eq, V> Grown<K, V> {
    /// `chains`: a power of two, about as many as entries are expected.
    pub fn new(chains: usize) -> Self {
        Self {
            heads: (0..chains.next_power_of_two())
                .map(|_| AtomicPtr::default())
                .collect(),
            adding: Mutex::default(),
            len: AtomicUsize::new(0),
        }
    }

    fn chain(&self, key: &impl Hash) -> &AtomicPtr<Node<K, V>> {
        let mut h = Steps(0xcbf2_9ce4_8422_2325);
        key.hash(&mut h);
        &self.heads[h.finish() as usize & (self.heads.len() - 1)]
    }

    pub fn get(&self, key: &K) -> Option<&'static V> {
        self.find(key, |k| k == key).map(|(_, v)| v)
    }

    /// The entry whose key `is` it, with the key: for one that would have to be put together first. `parts` hash as the
    /// key does.
    pub fn find(
        &self,
        parts: &impl Hash,
        is: impl Fn(&K) -> bool,
    ) -> Option<(&'static K, &'static V)> {
        let mut at: *const Node<K, V> = self.chain(parts).load(Acquire);
        // SAFETY: null or a published node, which is never freed.
        while let Some(n) = unsafe { at.as_ref::<'static>() } {
            if is(&n.key) {
                return Some((&n.key, &n.value));
            }
            at = n.next;
        }
        None
    }

    /// The value of `key`, made by `make` if it has none yet: once, however many threads ask.
    pub fn get_or(&self, key: K, make: impl FnOnce(&K) -> V) -> &'static V {
        if let Some(v) = self.get(&key) {
            return v;
        }
        let _adding = self.adding.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(v) = self.get(&key) {
            return v;
        }
        let value = make(&key);
        let head = self.chain(&key);
        let node = Box::leak(Box::new(Node {
            next: head.load(Relaxed),
            key,
            value,
        }));
        head.store(node, Release);
        self.len.fetch_add(1, Relaxed);
        &node.value
    }

    pub fn len(&self) -> usize {
        self.len.load(Relaxed)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_hashed_as_words() {
        let (mut bytes, mut words) = (Steps(7), Steps(7));
        bytes.write(&[1, 0, 0, 0, 0, 0, 0, 2, 3, 4, 5]);
        words.write_u64(2 << 56 | 1);
        words.write_u64(5 << 16 | 4 << 8 | 3);
        assert_eq!(bytes.finish(), words.finish());
    }

    #[test]
    fn each_key_is_made_once() {
        let (map, made) = (Grown::new(4), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for k in 0..300u64 {
                        let v = map.get_or([k, k / 2], |k| {
                            made.fetch_add(1, Relaxed);
                            k[0] + k[1]
                        });
                        assert_eq!(*v, k + k / 2);
                        assert!(std::ptr::eq(v, map.get(&[k, k / 2]).unwrap()));
                    }
                });
            }
        });
        assert_eq!((map.len(), made.into_inner()), (300, 300));
        assert!(map.get(&[1, 1]).is_none());
    }
}
