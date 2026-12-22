// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Adaptive write-protection bypass for hot CPU-written texel buffers and linear textures.
//!
//! Dynamic buffers overwritten by the game CPU every frame trigger hundreds of
//! `SIGSEGV` + `mprotect` traps and multi-core TLB shootdowns per frame when
//! dirty tracking re-arms `PROT_READ` after every upload.
//!
//! [`HotTbufTracker`] promotes a tracked buffer to unprotected page-hash mode
//! after consecutive per-frame faults, computes exact changed byte bounds on
//! each submission so only modified rows are uploaded, and demotes the buffer
//! back to `PROT_READ` dirty tracking once it goes cold.

use std::collections::HashMap;

/// Page granularity matching `SB_PG`.
pub const HOT_PAGE_BYTES: usize = 4096;

/// Consecutive frames of CPU write faults required before promoting a buffer.
pub const HOT_PROMOTE_STREAK: u32 = 4;

/// Maximum frame gap between consecutive faults that still counts toward a streak
/// (2 covers 30 fps / double-buffered resources as well as 60 fps).
pub const HOT_MAX_FRAME_GAP: u64 = 2;

/// Consecutive unchanged frames before demoting a hot buffer back to `PROT_READ`.
pub const HOT_DEMOTE_IDLE_FRAMES: u32 = 16;

/// Default maximum size (bytes) eligible for unprotected hash tracking when `DM_VK_TBUF_HOT=1`.
pub const HOT_DEFAULT_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Result of scanning an active hot buffer's pages against its stored hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotScanOutcome {
    /// Serial is not currently active in unprotected hash mode.
    NotActive,
    /// One or more pages changed; upload rows covering `[lo, hi)` (buffer-relative bytes).
    Changed { lo: usize, hi: usize },
    /// No pages changed on this check; buffer remains active.
    Unchanged,
    /// Buffer went cold or its backing range changed; caller should re-arm `PROT_READ`.
    Demote,
}

#[derive(Debug, Clone)]
struct HotEntry {
    mem: usize,
    size: usize,
    streak: u32,
    last_fault_frame: u64,
    active: bool,
    idle_frames: u32,
    last_idle_frame: u64,
    pa0: usize,
    page_hashes: Vec<u64>,
}

/// Convert `DM_VK_TBUF_HOT` env value to max tracked buffer size in bytes (`0` = disabled).
#[inline]
pub fn hot_tbuf_max_bytes(env_val: f64) -> usize {
    if !env_val.is_finite() || env_val <= 0.0 {
        return 0;
    }
    if env_val <= 1.0 {
        return HOT_DEFAULT_MAX_BYTES;
    }
    let kb = (env_val as u64).min(64 * 1024);
    (kb as usize).saturating_mul(1024)
}

/// Compute page-aligned base `pa0` and page count for `[mem, mem + size)`.
#[inline]
pub const fn hot_page_span(mem: usize, size: usize) -> (usize, u32) {
    if size == 0 {
        return (mem & !(HOT_PAGE_BYTES - 1), 0);
    }
    let pa0 = mem & !(HOT_PAGE_BYTES - 1);
    let end = mem.saturating_add(size);
    let np = end.saturating_sub(pa0).saturating_add(HOT_PAGE_BYTES - 1) / HOT_PAGE_BYTES;
    (pa0, np as u32)
}

/// Convert a changed page index span `[c0, c1)` back into buffer-relative byte bounds `[lo, hi)`.
#[inline]
pub const fn changed_pages_to_byte_span(
    mem: usize,
    size: usize,
    pa0: usize,
    c0: u32,
    c1: u32,
) -> (usize, usize) {
    let p0 = pa0.saturating_add((c0 as usize).saturating_mul(HOT_PAGE_BYTES));
    let p1 = pa0.saturating_add((c1 as usize).saturating_mul(HOT_PAGE_BYTES));
    let lo = p0.saturating_sub(mem);
    let raw_hi = p1.saturating_sub(mem);
    let hi = if raw_hi > size { size } else { raw_hi };
    (lo, hi)
}

/// 4-lane FNV-1a + fmix64 byte hash matching `vka_tex.c::sb_hash`.
pub fn hash_bytes_4lane(bytes: &[u8]) -> u64 {
    const P: u64 = 1_099_511_628_211;
    let mut h0: u64 = 1_469_598_103_934_665_603;
    let mut h1: u64 = h0 ^ 0x9e37_79b9_7f4a_7c15;
    let mut h2: u64 = h0 ^ 0xc2b2_ae3d_27d4_eb4f;
    let mut h3: u64 = h0 ^ 0x1656_67b1_9e37_79f9;
    let mut i = 0usize;
    let n = bytes.len();
    while i + 32 <= n {
        let a = u64::from_ne_bytes(bytes[i..i + 8].try_into().unwrap());
        let b = u64::from_ne_bytes(bytes[i + 8..i + 16].try_into().unwrap());
        let c = u64::from_ne_bytes(bytes[i + 16..i + 24].try_into().unwrap());
        let d = u64::from_ne_bytes(bytes[i + 24..i + 32].try_into().unwrap());
        h0 = (h0 ^ a).wrapping_mul(P);
        h1 = (h1 ^ b).wrapping_mul(P);
        h2 = (h2 ^ c).wrapping_mul(P);
        h3 = (h3 ^ d).wrapping_mul(P);
        i += 32;
    }
    while i + 8 <= n {
        let a = u64::from_ne_bytes(bytes[i..i + 8].try_into().unwrap());
        h0 = (h0 ^ a).wrapping_mul(P);
        i += 8;
    }
    while i < n {
        h1 = (h1 ^ u64::from(bytes[i])).wrapping_mul(P);
        i += 1;
    }
    let mut h = h0 ^ h1.rotate_left(17) ^ h2.rotate_left(31) ^ h3.rotate_left(47) ^ (n as u64);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 33;
    h
}

/// Hashes the intersection of guest buffer `[mem, mem + size)` with page `k` starting at `pa0`.
/// Never returns 0 (maps 0 to 1, matching `vka_tex.c::sb_hash_page`).
///
/// # Safety
/// `[mem, mem + size)` must point to readable memory for the duration of the call.
pub unsafe fn hash_guest_page(mem: *const u8, size: usize, pa0: usize, k: u32) -> u64 {
    if mem.is_null() || size == 0 {
        return 1;
    }
    let a = mem as usize;
    let e = a.saturating_add(size);
    let p = pa0
        .saturating_add((k as usize).saturating_mul(HOT_PAGE_BYTES))
        .max(a);
    let q = pa0
        .saturating_add(((k as usize) + 1).saturating_mul(HOT_PAGE_BYTES))
        .min(e);
    if q <= p {
        return 1;
    }
    // SAFETY: `[p, q)` lies within `[mem, mem + size)`.
    let slice = unsafe { core::slice::from_raw_parts(p as *const u8, q - p) };
    let h = hash_bytes_4lane(slice);
    if h == 0 { 1 } else { h }
}

/// Side-table tracker for hot CPU-written texel buffers and linear textures.
#[derive(Debug, Default)]
pub struct HotTbufTracker {
    entries: HashMap<u64, HotEntry>,
    active_count: usize,
}

impl HotTbufTracker {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            active_count: 0,
        }
    }

    #[inline]
    pub fn active_count(&self) -> usize {
        self.active_count
    }

    #[inline]
    pub fn is_active(&self, serial: u64) -> bool {
        self.entries.get(&serial).is_some_and(|e| e.active)
    }

    /// Record a dirty-page fault upload for `serial` on `frame`.
    ///
    /// Returns `true` when the buffer reaches [`HOT_PROMOTE_STREAK`] consecutive
    /// faulting frames and should be promoted to unprotected page-hash mode.
    pub fn note_fault(
        &mut self,
        serial: u64,
        mem: usize,
        size: usize,
        frame: u64,
        max_bytes: usize,
    ) -> bool {
        if max_bytes == 0 || size == 0 || size > max_bytes || mem == 0 {
            self.remove(serial);
            return false;
        }
        let ent = self.entries.entry(serial).or_insert(HotEntry {
            mem,
            size,
            streak: 0,
            last_fault_frame: 0,
            active: false,
            idle_frames: 0,
            last_idle_frame: 0,
            pa0: 0,
            page_hashes: Vec::new(),
        });
        if ent.mem != mem || ent.size != size {
            if ent.active {
                self.active_count = self.active_count.saturating_sub(1);
            }
            ent.mem = mem;
            ent.size = size;
            ent.streak = 1;
            ent.last_fault_frame = frame;
            ent.active = false;
            ent.idle_frames = 0;
            ent.last_idle_frame = 0;
            ent.page_hashes.clear();
            return false;
        }
        if ent.active {
            return false;
        }
        if ent.streak == 0 {
            ent.streak = 1;
            ent.last_fault_frame = frame;
        } else if frame == ent.last_fault_frame {
            // Multiple submissions in the same frame do not double-count the streak.
        } else if frame > ent.last_fault_frame
            && frame.wrapping_sub(ent.last_fault_frame) <= HOT_MAX_FRAME_GAP
        {
            ent.streak = ent.streak.saturating_add(1);
            ent.last_fault_frame = frame;
        } else {
            ent.streak = 1;
            ent.last_fault_frame = frame;
        }
        ent.streak >= HOT_PROMOTE_STREAK
    }

    /// Promote `serial` into active unprotected hash mode with a full baseline hash snapshot.
    pub fn activate(
        &mut self,
        serial: u64,
        mem: usize,
        size: usize,
        frame: u64,
        pa0: usize,
        page_hashes: Vec<u64>,
    ) {
        let ent = self.entries.entry(serial).or_insert(HotEntry {
            mem,
            size,
            streak: HOT_PROMOTE_STREAK,
            last_fault_frame: frame,
            active: false,
            idle_frames: 0,
            last_idle_frame: frame,
            pa0,
            page_hashes: Vec::new(),
        });
        if !ent.active {
            ent.active = true;
            self.active_count = self.active_count.saturating_add(1);
        }
        ent.mem = mem;
        ent.size = size;
        ent.pa0 = pa0;
        ent.idle_frames = 0;
        ent.last_idle_frame = frame;
        ent.page_hashes = page_hashes;
    }

    /// Scan all pages of an active hot buffer via `hash_page(k)`, updating stored hashes
    /// for changed pages and returning the exact changed byte span `[lo, hi)`.
    pub fn scan_and_update<F>(
        &mut self,
        serial: u64,
        mem: usize,
        size: usize,
        frame: u64,
        mut hash_page: F,
    ) -> HotScanOutcome
    where
        F: FnMut(u32) -> u64,
    {
        let Some(ent) = self.entries.get_mut(&serial) else {
            return HotScanOutcome::NotActive;
        };
        if !ent.active {
            return HotScanOutcome::NotActive;
        }
        let (pa0, np) = hot_page_span(mem, size);
        if ent.mem != mem
            || ent.size != size
            || ent.pa0 != pa0
            || ent.page_hashes.len() != (np as usize)
        {
            return HotScanOutcome::Demote;
        }
        let mut c0: Option<u32> = None;
        let mut c1: u32 = 0;
        for k in 0..np {
            let h = hash_page(k);
            let slot = &mut ent.page_hashes[k as usize];
            if h != *slot {
                *slot = h;
                if c0.is_none() {
                    c0 = Some(k);
                }
                c1 = k + 1;
            }
        }
        if let Some(first) = c0 {
            ent.idle_frames = 0;
            ent.last_idle_frame = frame;
            let (lo, hi) = changed_pages_to_byte_span(mem, size, pa0, first, c1);
            HotScanOutcome::Changed { lo, hi }
        } else {
            if frame != ent.last_idle_frame {
                ent.idle_frames = ent.idle_frames.saturating_add(1);
                ent.last_idle_frame = frame;
            }
            if ent.idle_frames >= HOT_DEMOTE_IDLE_FRAMES {
                HotScanOutcome::Demote
            } else {
                HotScanOutcome::Unchanged
            }
        }
    }

    /// Verify whether any page changed since the stored hashes (used after re-arming `PROT_READ`
    /// on demotion so concurrent CPU writes during demotion are never missed).
    pub fn diff_without_update<F>(
        &self,
        serial: u64,
        mem: usize,
        size: usize,
        mut hash_page: F,
    ) -> Option<(usize, usize)>
    where
        F: FnMut(u32) -> u64,
    {
        let ent = self.entries.get(&serial)?;
        if !ent.active {
            return None;
        }
        let (pa0, np) = hot_page_span(mem, size);
        if ent.mem != mem
            || ent.size != size
            || ent.pa0 != pa0
            || ent.page_hashes.len() != (np as usize)
        {
            return None;
        }
        let mut c0: Option<u32> = None;
        let mut c1: u32 = 0;
        for k in 0..np {
            if hash_page(k) != ent.page_hashes[k as usize] {
                if c0.is_none() {
                    c0 = Some(k);
                }
                c1 = k + 1;
            }
        }
        c0.map(|first| changed_pages_to_byte_span(mem, size, pa0, first, c1))
    }

    /// Remove `serial` from the tracker (called on demotion, image free, or safety fallback).
    pub fn remove(&mut self, serial: u64) -> bool {
        if let Some(ent) = self.entries.remove(&serial) {
            if ent.active {
                self.active_count = self.active_count.saturating_sub(1);
            }
            return ent.active;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_bytes_parsing() {
        assert_eq!(hot_tbuf_max_bytes(0.0), 0);
        assert_eq!(hot_tbuf_max_bytes(-1.0), 0);
        assert_eq!(hot_tbuf_max_bytes(f64::NAN), 0);
        assert_eq!(hot_tbuf_max_bytes(1.0), HOT_DEFAULT_MAX_BYTES);
        assert_eq!(hot_tbuf_max_bytes(512.0), 512 * 1024);
        assert_eq!(hot_tbuf_max_bytes(100_000.0), 64 * 1024 * 1024);
    }

    #[test]
    fn promotes_after_four_consecutive_fault_frames_and_resets_on_gap() {
        let mut tr = HotTbufTracker::new();
        let mem = 0x1000_0000usize;
        let size = 16 * 1024;
        assert!(!tr.note_fault(1, mem, size, 10, HOT_DEFAULT_MAX_BYTES));
        assert!(!tr.note_fault(1, mem, size, 11, HOT_DEFAULT_MAX_BYTES));
        assert!(!tr.note_fault(1, mem, size, 11, HOT_DEFAULT_MAX_BYTES));
        assert!(!tr.note_fault(1, mem, size, 12, HOT_DEFAULT_MAX_BYTES));
        assert!(!tr.note_fault(1, mem, size, 17, HOT_DEFAULT_MAX_BYTES));
        assert!(!tr.note_fault(1, mem, size, 19, HOT_DEFAULT_MAX_BYTES));
        assert!(!tr.note_fault(1, mem, size, 21, HOT_DEFAULT_MAX_BYTES));
        assert!(tr.note_fault(1, mem, size, 23, HOT_DEFAULT_MAX_BYTES));
    }

    #[test]
    fn scan_returns_exact_changed_span_for_unaligned_buffer_and_demotes_when_cold() {
        let mut tr = HotTbufTracker::new();
        let mem = 0x2000_0800usize;
        let size = 10 * 1024;
        let (pa0, np) = hot_page_span(mem, size);
        assert_eq!(pa0, 0x2000_0000);
        assert_eq!(np, 3);

        tr.activate(42, mem, size, 100, pa0, vec![10, 20, 30]);
        assert_eq!(tr.active_count(), 1);
        assert!(tr.is_active(42));

        let hashes = [10u64, 21, 30];
        assert_eq!(
            tr.scan_and_update(42, mem, size, 101, |k| hashes[k as usize]),
            HotScanOutcome::Changed { lo: 2048, hi: 6144 }
        );

        for _ in 0..20 {
            assert_eq!(
                tr.scan_and_update(42, mem, size, 101, |k| hashes[k as usize]),
                HotScanOutcome::Unchanged
            );
        }

        let hashes2 = [10u64, 21, 31];
        assert_eq!(
            tr.scan_and_update(42, mem, size, 101, |k| hashes2[k as usize]),
            HotScanOutcome::Changed {
                lo: 6144,
                hi: 10 * 1024
            }
        );

        for f in 102..117u64 {
            assert_eq!(
                tr.scan_and_update(42, mem, size, f, |k| hashes2[k as usize]),
                HotScanOutcome::Unchanged
            );
        }
        assert_eq!(
            tr.scan_and_update(42, mem, size, 117, |k| hashes2[k as usize]),
            HotScanOutcome::Demote
        );

        let late = [11u64, 21, 31];
        assert_eq!(
            tr.diff_without_update(42, mem, size, |k| late[k as usize]),
            Some((0, 2048))
        );

        assert!(tr.remove(42));
        assert_eq!(tr.active_count(), 0);
        assert!(!tr.is_active(42));
    }

    #[test]
    fn oversize_buffer_is_rejected() {
        let mut tr = HotTbufTracker::new();
        assert!(!tr.note_fault(
            7,
            0x1000,
            HOT_DEFAULT_MAX_BYTES + 4096,
            1,
            HOT_DEFAULT_MAX_BYTES
        ));
        assert_eq!(tr.active_count(), 0);
    }
}
