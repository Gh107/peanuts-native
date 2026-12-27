// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Maps live `VkShaderModule` handles to content IDs derived from the final SPIR-V words handed to the driver.
//!
//! Graphics pipeline library parts (`parts.rs`) key on these content IDs instead of raw driver handles so shader modules
//! can be destroyed as soon as their parts are built without breaking part lookup or risking handle-reuse collisions.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{LazyLock, PoisonError, RwLock};

/// FNV-1a offset basis (64-bit).
const FNV0: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a prime (64-bit).
const FNV_PRIME: u64 = 0x0100_0000_01b3;
/// Golden-ratio length mixer for collision margin.
const LEN_MIX: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    id: u64,
    refs: u32,
}

#[derive(Default)]
struct Map {
    entries: HashMap<u64, Entry>,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static MAP: LazyLock<RwLock<Map>> = LazyLock::new(RwLock::default);

/// Computes a non-zero 64-bit content ID for SPIR-V `words` (FNV-1a + length mix + splitmix64 finalizer).
pub fn content_id(words: &[u32]) -> u64 {
    let bytes = words.len() * 4;
    let mut h = FNV0;
    for &w in words {
        for b in w.to_ne_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
    }
    h ^= (bytes as u64).wrapping_mul(LEN_MIX);
    // splitmix64 finalizer for strong avalanche across structured SPIR-V diffs
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    if h == 0 { 1 } else { h }
}

/// Marks content-hash keying active (called when `driver.rs` hooks `vkCreateShaderModule` / `vkDestroyShaderModule`).
pub fn enable() {
    ENABLED.store(true, Relaxed);
}

/// Whether `VkShaderModule` handles are tracked by SPIR-V content ID so modules can be released while GPL parts stay.
pub fn is_enabled() -> bool {
    ENABLED.load(Relaxed) && super::startup::prewarm_v2()
}

/// Registers `handle -> id` after `vkCreateShaderModule` succeeds.
///
/// Returns `1` for normal insertion / refcount increment, or `2` when an already-live handle was re-registered with
/// different SPIR-V words (meaning a destroy bypassed the hook; the new content ID replaces the stale one).
pub fn add(handle: u64, id: u64) -> i32 {
    if handle == 0 || id == 0 {
        return 0;
    }
    let mut map = MAP.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(entry) = map.entries.get_mut(&handle) {
        if entry.id == id {
            entry.refs = entry.refs.saturating_add(1);
            return 1;
        }
        entry.id = id;
        entry.refs = 1;
        return 2;
    }
    map.entries.insert(handle, Entry { id, refs: 1 });
    1
}

/// Looks up the SPIR-V content ID for `handle`, or `None` if unknown.
pub fn get(handle: u64) -> Option<u64> {
    if handle == 0 {
        return None;
    }
    let map = MAP.read().unwrap_or_else(PoisonError::into_inner);
    map.entries.get(&handle).map(|e| e.id)
}

/// Returns the part-key identifier for `handle`: its content ID when tracked, otherwise `handle`.
pub fn key_for(handle: u64) -> u64 {
    if !super::startup::prewarm_v2() {
        return handle;
    }
    get(handle).unwrap_or(handle)
}

/// Decrements the refcount for `handle` on `vkDestroyShaderModule`, removing it when it reaches zero.
pub fn remove(handle: u64) {
    if handle == 0 {
        return;
    }
    let mut map = MAP.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(entry) = map.entries.get_mut(&handle) {
        if entry.refs > 1 {
            entry.refs -= 1;
        } else {
            map.entries.remove(&handle);
        }
    }
}

/// Whether shader modules may safely be destroyed even when GPL parts remain cached.
pub fn allow_drop_with_kept(quiet: bool, kept: bool) -> bool {
    quiet && (!kept || is_enabled())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct LocalMap(HashMap<u64, Entry>);

    impl LocalMap {
        fn add(&mut self, handle: u64, id: u64) -> i32 {
            if handle == 0 || id == 0 {
                return 0;
            }
            if let Some(e) = self.0.get_mut(&handle) {
                if e.id == id {
                    e.refs += 1;
                    return 1;
                }
                e.id = id;
                e.refs = 1;
                return 2;
            }
            self.0.insert(handle, Entry { id, refs: 1 });
            1
        }

        fn get(&self, handle: u64) -> Option<u64> {
            self.0.get(&handle).map(|e| e.id)
        }

        fn remove(&mut self, handle: u64) {
            if let Some(e) = self.0.get_mut(&handle) {
                if e.refs > 1 {
                    e.refs -= 1;
                } else {
                    self.0.remove(&handle);
                }
            }
        }
    }

    #[test]
    fn content_id_distinguishes_words_and_lengths() {
        let a = [0x0723_0203u32, 0x0001_0000, 0, 20, 0, 0x0003_0010, 1, 9];
        let mut b = a;
        b[7] += 1;
        let c = [0x0723_0203u32, 0x0001_0000, 0, 20, 0];

        let ia = content_id(&a);
        let ib = content_id(&b);
        let ic = content_id(&c);
        assert!(ia != 0 && ib != 0 && ic != 0);
        assert_ne!(ia, ib);
        assert_ne!(ia, ic);
        assert_ne!(ib, ic);
        assert_eq!(ia, content_id(&a));
    }

    #[test]
    fn refcounting_and_handle_reuse_match_modmap_semantics() {
        let mut m = LocalMap::default();
        let early = content_id(&[0x0723_0203, 0x0001_0000, 0, 20, 0, 9]);
        let late = content_id(&[0x0723_0203, 0x0001_0000, 0, 20, 0]);

        assert_eq!(m.get(10), None);
        assert_eq!(m.add(10, early), 1);
        assert_eq!(m.add(11, late), 1);
        assert_eq!(m.get(10), Some(early));
        assert_eq!(m.get(11), Some(late));

        // Duplicate live handle increments refcount; one remove keeps it live.
        assert_eq!(m.add(10, early), 1);
        m.remove(10);
        assert_eq!(m.get(10), Some(early));
        m.remove(10);
        m.remove(11);
        assert_eq!(m.get(10), None);
        assert_eq!(m.get(11), None);

        // Handle 11 reused for `early` keeps the same content ID as handle 10 had.
        assert_eq!(m.add(11, early), 1);
        assert_eq!(m.get(11), Some(early));

        // Bypassed destroy: same live handle with different words replaces stale ID (returns 2).
        assert_eq!(m.add(11, late), 2);
        assert_eq!(m.get(11), Some(late));
        m.remove(11);
        assert_eq!(m.get(11), None);
    }

    #[test]
    fn global_map_lookup_dedup_and_drop_policy() {
        let h1 = 0xfeed_0001u64;
        let h2 = 0xfeed_0002u64;
        let id = content_id(&[0x0723_0203, 1, 2, 3, 4]);
        assert_eq!(add(h1, id), 1);
        assert_eq!(add(h2, id), 1);
        assert_eq!(key_for(h1), key_for(h2));
        remove(h1);
        assert_eq!(get(h1), None);
        // h2 still maps to the same content ID even after h1 is destroyed.
        assert_eq!(get(h2), Some(id));
        remove(h2);
        assert_eq!(key_for(h2), h2);

        // Without quiet, never drop. With quiet and kept parts, drop only when content-hash keying is enabled.
        assert!(!allow_drop_with_kept(false, false));
        assert!(!allow_drop_with_kept(false, true));
        assert!(allow_drop_with_kept(true, false));
        assert_eq!(allow_drop_with_kept(true, true), is_enabled());
    }
}
