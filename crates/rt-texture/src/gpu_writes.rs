// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! GPU writes into guest memory: ledger, 64-KiB chunk bloom filter, 4-KiB span index,
//! disjoint interval cover set for newest-first overlay, content reconstruction, and
//! done-write draining.
//!
//! Ownership & locking: [`PnTexGw`] holds lock-free atomic mirrors (`seq`, `len`,
//! `tb_count`, `other_count`, `gwf`, `gwtbf`) alongside `UnsafeCell<GwInner>`, which
//! the caller mutates exclusively under its own lock (`g_tmu` in `vka_tex.c`). No
//! internal mutex is used, preventing lock-order inversions.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicI32, AtomicU64, Ordering};

/// Number of bits in each 64-KiB chunk bloom filter.
pub const GW_BM_BITS: usize = 4096;
/// Number of 64-bit words in each chunk bloom filter.
pub const GW_BM_WORDS: usize = GW_BM_BITS / 64;
/// Maximum entries in the wide-range table before falling back to overflow.
pub const GW_WIDE_MAX: usize = 16;
/// Spans larger than 4 MiB bypass the chunk bloom and enter the wide-range table.
pub const GW_WIDE_BYTES: u64 = 4u64 << 20;

const GWIX_SHIFT: u32 = 12;
const GWIX_MAX_CELLS: u64 = 64;
const GW_COALESCE_WINDOW: usize = 64;
const GW_MID_DRAIN_LEN: usize = 256;
const SPAN_FREE: u64 = u64::MAX;

/// Kind of GPU write into guest memory.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GwKind {
    Copy = 0,
    Fill = 1,
    Update = 2,
    Opaque = 3,
}

impl GwKind {
    #[inline]
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Copy),
            1 => Some(Self::Fill),
            2 => Some(Self::Update),
            3 => Some(Self::Opaque),
            _ => None,
        }
    }
}

/// Plain C view of a drained GPU write entry returned by `pn_tex_gw_drain_done_locked`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnGwEntryView {
    pub lo: u64,
    pub hi: u64,
    pub src: u64,
    pub seq: u64,
    pub fence: u64,
    pub kind: u32,
    pub value: u32,
    pub queued: u8,
}

/// Callback reading `n` bytes from guest/GPU address `addr` into `out`.
pub type PnGwReadCb =
    Option<unsafe extern "C" fn(ctx: *mut c_void, addr: u64, n: u64, out: *mut u8) -> bool>;

#[derive(Debug, Clone)]
pub struct GwEntry {
    pub lo: u64,
    pub hi: u64,
    pub src: u64,
    pub seq: u64,
    pub fence: u64,
    pub kind: GwKind,
    pub value: u32,
    pub data: Vec<u8>,
    pub queued: bool,
}

impl GwEntry {
    #[inline]
    fn is_tbuf(&self) -> bool {
        self.kind == GwKind::Opaque && self.value != 0
    }

    #[inline]
    fn to_view(&self) -> PnGwEntryView {
        PnGwEntryView {
            lo: self.lo,
            hi: self.hi,
            src: self.src,
            seq: self.seq,
            fence: self.fence,
            kind: self.kind as u32,
            value: self.value,
            queued: u8::from(self.queued),
        }
    }
}

/// Lock-free 64-KiB chunk bloom filter + 16-entry wide-range table with a seqlock
/// (`rebuild_gen`, odd while clearing/rebuilding) so concurrent readers never observe
/// a false negative during `drain_done_locked` rebuilds.
struct GwFilt {
    bm: [AtomicU64; GW_BM_WORDS],
    wlo: [AtomicU64; GW_WIDE_MAX],
    whi: [AtomicU64; GW_WIDE_MAX],
    nwide: AtomicI32,
    ovf: AtomicI32,
    rebuild_gen: AtomicU64,
}

impl GwFilt {
    fn new() -> Self {
        Self {
            bm: core::array::from_fn(|_| AtomicU64::new(0)),
            wlo: core::array::from_fn(|_| AtomicU64::new(0)),
            whi: core::array::from_fn(|_| AtomicU64::new(0)),
            nwide: AtomicI32::new(0),
            ovf: AtomicI32::new(0),
            rebuild_gen: AtomicU64::new(0),
        }
    }

    fn add(&self, refs: &mut [u32], lo: u64, hi: u64) {
        if hi <= lo {
            return;
        }
        if hi - lo <= GW_WIDE_BYTES {
            let c0 = lo >> 16;
            let c1 = (hi - 1) >> 16;
            for c in c0..=c1 {
                let b = (c as usize) & (GW_BM_BITS - 1);
                refs[b] += 1;
                if refs[b] != 1 {
                    continue;
                }
                let word = &self.bm[b >> 6];
                let old = word.load(Ordering::Relaxed);
                word.store(old | (1u64 << (b & 63)), Ordering::Release);
            }
        } else {
            let nw = self.nwide.load(Ordering::Relaxed).max(0) as usize;
            for i in 0..nw.min(GW_WIDE_MAX) {
                if self.wlo[i].load(Ordering::Relaxed) <= lo
                    && self.whi[i].load(Ordering::Relaxed) >= hi
                {
                    return;
                }
            }
            if nw < GW_WIDE_MAX {
                self.wlo[nw].store(lo, Ordering::Relaxed);
                self.whi[nw].store(hi, Ordering::Relaxed);
                self.nwide.store((nw + 1) as i32, Ordering::Release);
            } else {
                self.ovf.store(1, Ordering::Release);
            }
        }
    }

    /// The writer holds the ledger lock. Aliases and overlapping ranges keep
    /// their bit until the last reference leaves. Wide ranges can subsume
    /// other table entries, so removing one requires rebuilding this filter.
    fn drain<'a>(
        &self,
        refs: &mut [u32],
        removed: impl Iterator<Item = &'a PnGwEntryView>,
        refill: impl FnOnce(&Self, &mut [u32]),
    ) {
        for w in removed {
            if w.hi - w.lo > GW_WIDE_BYTES {
                refs.fill(0);
                self.rebuild(|f| refill(f, refs));
                return;
            }
            for c in (w.lo >> 16)..=((w.hi - 1) >> 16) {
                let b = (c as usize) & (GW_BM_BITS - 1);
                refs[b] -= 1;
                if refs[b] == 0 {
                    let word = &self.bm[b >> 6];
                    let old = word.load(Ordering::Relaxed);
                    word.store(old & !(1u64 << (b & 63)), Ordering::Release);
                }
            }
        }
    }

    fn clear(&self) {
        for word in &self.bm {
            word.store(0, Ordering::Relaxed);
        }
        self.nwide.store(0, Ordering::Relaxed);
        self.ovf.store(0, Ordering::Release);
    }

    /// Rebuilds the filter under the seqlock so concurrent `may_hit` calls never see a
    /// cleared/partial filter (readers observing an odd gen or a changed gen return `true`).
    fn rebuild(&self, fill: impl FnOnce(&Self)) {
        let g = self.rebuild_gen.load(Ordering::Relaxed);
        self.rebuild_gen.store(g.wrapping_add(1), Ordering::Release);
        core::sync::atomic::fence(Ordering::SeqCst);
        self.clear();
        fill(self);
        self.rebuild_gen.store(g.wrapping_add(2), Ordering::Release);
    }

    fn may_hit(&self, addr: u64, n: u64) -> bool {
        let g1 = self.rebuild_gen.load(Ordering::Acquire);
        if (g1 & 1) != 0 {
            return true;
        }
        if n == 0 || n > GW_WIDE_BYTES || self.ovf.load(Ordering::Acquire) != 0 {
            return true;
        }
        let Some(end) = addr.checked_add(n) else {
            return true;
        };
        let nw = (self.nwide.load(Ordering::Acquire).max(0) as usize).min(GW_WIDE_MAX);
        for i in 0..nw {
            if self.wlo[i].load(Ordering::Relaxed) < end
                && addr < self.whi[i].load(Ordering::Relaxed)
            {
                return true;
            }
        }
        let c0 = addr >> 16;
        let c1 = (end - 1) >> 16;
        for c in c0..=c1 {
            let b = (c as usize) & (GW_BM_BITS - 1);
            if (self.bm[b >> 6].load(Ordering::Acquire) & (1u64 << (b & 63))) != 0 {
                return true;
            }
        }
        core::sync::atomic::fence(Ordering::Acquire);
        self.rebuild_gen.load(Ordering::Relaxed) != g1
    }
}

struct SpanCell {
    cell: u64,
    pos: Vec<u32>,
}

/// Address index over an array of `[lo, hi)` spans. Each cell of `1 << shift` bytes (4 KiB here) holds the positions of the
/// spans that touch it; a span over `max_cells` cells or more, or an empty one, is in `wide`, which every lookup marks. A
/// position is removed before its entry moves or changes its range, and inserted again after.
struct SpanIndex {
    // Stored positions count from this rolling origin. A prefix drain leaves survivors in place in the index.
    origin: u32,
    shift: u32,
    max_cells: u64,
    table: Vec<SpanCell>,
    tn: usize,
    wide: Vec<u32>,
    all: bool,
}

impl SpanIndex {
    fn new(shift: u32, max_cells: u64) -> Self {
        Self {
            origin: 0,
            shift,
            max_cells,
            table: Vec::new(),
            tn: 0,
            wide: Vec::new(),
            all: false,
        }
    }

    #[inline]
    fn hash(c: u64, tcap: usize) -> usize {
        (((c.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 32) as usize) & (tcap - 1)
    }

    fn find(&self, c: u64) -> Option<usize> {
        let tcap = self.table.len();
        if tcap == 0 {
            return None;
        }
        let mut h = Self::hash(c, tcap);
        loop {
            let slot = &self.table[h];
            if slot.cell == c {
                return Some(h);
            }
            if slot.cell == SPAN_FREE {
                return None;
            }
            h = (h + 1) & (tcap - 1);
        }
    }

    fn grow(&mut self) -> bool {
        let cap = if self.table.is_empty() {
            64
        } else if self
            .table
            .iter()
            .filter(|slot| !slot.pos.is_empty())
            .count()
            <= self.table.len() / 4
        {
            // Prefix drains leave empty cells behind to preserve probe chains. Rehash
            // in the same space when churn, rather than active ranges, filled it.
            self.table.len()
        } else {
            self.table.len().saturating_mul(2)
        };
        let mut new_table = Vec::new();
        if new_table.try_reserve_exact(cap).is_err() {
            return false;
        }
        for _ in 0..cap {
            new_table.push(SpanCell {
                cell: SPAN_FREE,
                pos: Vec::new(),
            });
        }
        let mut tn = 0usize;
        for slot in self.table.drain(..) {
            if slot.cell == SPAN_FREE || slot.pos.is_empty() {
                continue;
            }
            let mut h = Self::hash(slot.cell, cap);
            while new_table[h].cell != SPAN_FREE {
                h = (h + 1) & (cap - 1);
            }
            new_table[h] = slot;
            tn += 1;
        }
        self.table = new_table;
        self.tn = tn;
        true
    }

    fn slot_mut(&mut self, c: u64) -> Option<&mut SpanCell> {
        if let Some(idx) = self.find(c) {
            return Some(&mut self.table[idx]);
        }
        if 2 * (self.tn + 1) > self.table.len() && !self.grow() {
            return None;
        }
        let tcap = self.table.len();
        let mut h = Self::hash(c, tcap);
        while self.table[h].cell != SPAN_FREE {
            h = (h + 1) & (tcap - 1);
        }
        self.table[h].cell = c;
        self.table[h].pos.clear();
        self.tn += 1;
        Some(&mut self.table[h])
    }

    #[inline]
    fn cells(&self, lo: u64, hi: u64) -> Option<(u64, u64)> {
        if hi <= lo {
            return None;
        }
        let c0 = lo >> self.shift;
        let c1 = (hi - 1) >> self.shift;
        if c1 - c0 < self.max_cells {
            Some((c0, c1))
        } else {
            None
        }
    }

    fn insert(&mut self, i: u32, lo: u64, hi: u64) {
        let i = i.wrapping_add(self.origin);
        let Some((c0, c1)) = self.cells(lo, hi) else {
            self.wide.push(i);
            return;
        };
        for c in c0..=c1 {
            if let Some(s) = self.slot_mut(c) {
                s.pos.push(i);
            } else {
                self.all = true;
            }
        }
    }

    /// Positions are appended in order. Coalescing removes a suffix in reverse
    /// order before reinserting it. The first visit to a shared cell can therefore
    /// drop the entire prefix, even when the rolling origin wraps.
    fn remove_prefix(&mut self, prefix: u32, lo: u64, hi: u64) -> usize {
        let origin = self.origin;
        let trim = |v: &mut Vec<u32>| {
            if v.first().is_some_and(|p| p.wrapping_sub(origin) < prefix) {
                let n = v.partition_point(|p| p.wrapping_sub(origin) < prefix);
                v.drain(..n);
                1
            } else {
                0
            }
        };
        let Some((c0, c1)) = self.cells(lo, hi) else {
            return trim(&mut self.wide);
        };
        let mut changed = 0;
        for c in c0..=c1 {
            if let Some(idx) = self.find(c) {
                changed += trim(&mut self.table[idx].pos);
            }
        }
        changed
    }

    fn remove(&mut self, i: u32, lo: u64, hi: u64) {
        let i = i.wrapping_add(self.origin);
        let pop = |v: &mut Vec<u32>| {
            if v.last() == Some(&i) {
                v.pop();
            }
        };
        let Some((c0, c1)) = self.cells(lo, hi) else {
            pop(&mut self.wide);
            return;
        };
        for c in c0..=c1 {
            if let Some(idx) = self.find(c) {
                pop(&mut self.table[idx].pos);
            }
        }
    }

    fn clear(&mut self) {
        self.origin = 0;
        for s in &mut self.table {
            s.cell = SPAN_FREE;
            s.pos.clear();
        }
        self.tn = 0;
        self.wide.clear();
        self.all = false;
    }

    fn query(&self, a: u64, b: u64, n: usize, bits: &mut Vec<u64>) {
        let nw = n.div_ceil(64);
        bits.clear();
        bits.resize(nw, 0);
        if n == 0 {
            return;
        }
        let mut k = self.wide.len();
        if b > a && !self.all {
            let c0 = a >> self.shift;
            let c1 = (b - 1) >> self.shift;
            for &pos in &self.wide {
                let p = pos.wrapping_sub(self.origin) as usize;
                if p < n {
                    bits[p >> 6] |= 1u64 << (p & 63);
                }
            }
            let tcap = self.table.len();
            if tcap > 0 {
                if c1 - c0 >= tcap as u64 {
                    for s in &self.table {
                        if s.cell == SPAN_FREE || s.cell < c0 || s.cell > c1 {
                            continue;
                        }
                        for &pos in &s.pos {
                            let p = pos.wrapping_sub(self.origin) as usize;
                            if p < n {
                                bits[p >> 6] |= 1u64 << (p & 63);
                            }
                        }
                        k = k.saturating_add(s.pos.len());
                    }
                } else {
                    for c in c0..=c1 {
                        let Some(idx) = self.find(c) else { continue };
                        let s = &self.table[idx];
                        for &pos in &s.pos {
                            let p = pos.wrapping_sub(self.origin) as usize;
                            if p < n {
                                bits[p >> 6] |= 1u64 << (p & 63);
                            }
                        }
                        k = k.saturating_add(s.pos.len());
                    }
                }
            }
            if b - a <= 8 || k.saturating_mul(4) < n {
                return;
            }
        }
        bits.fill(!0u64);
        if (n & 63) != 0 {
            bits[nw - 1] = (1u64 << (n & 63)) - 1;
        }
    }
}

#[inline]
fn bits_next(bits: &[u64], n: usize, mut i: usize) -> Option<usize> {
    while i < n {
        let w = bits[i >> 6] >> (i & 63);
        if w != 0 {
            let found = i + w.trailing_zeros() as usize;
            return (found < n).then_some(found);
        }
        i = (i | 63) + 1;
    }
    None
}

#[inline]
fn bits_prev(bits: &[u64], mut i: isize) -> Option<usize> {
    if bits.is_empty() {
        return None;
    }
    while i >= 0 {
        let idx = i as usize;
        let w = bits[idx >> 6] << (63 - (idx & 63));
        if w != 0 {
            return Some(idx - w.leading_zeros() as usize);
        }
        i = (i & !63) - 1;
    }
    None
}

/// Sorted, disjoint, merged `[lo, hi)` intervals covered during newest-first overlay.
#[derive(Default)]
struct CoverSet {
    ranges: Vec<(u64, u64)>,
}

impl CoverSet {
    fn clear(&mut self) {
        self.ranges.clear();
    }

    fn add(&mut self, mut lo: u64, mut hi: u64) {
        if hi <= lo {
            return;
        }
        let mut s = 0usize;
        while s < self.ranges.len() && self.ranges[s].1 < lo {
            s += 1;
        }
        let mut e = s;
        while e < self.ranges.len() && self.ranges[e].0 <= hi {
            if self.ranges[e].0 < lo {
                lo = self.ranges[e].0;
            }
            if self.ranges[e].1 > hi {
                hi = self.ranges[e].1;
            }
            e += 1;
        }
        self.ranges.splice(s..e, core::iter::once((lo, hi)));
    }

    fn covers(&self, lo: u64, hi: u64) -> bool {
        if hi <= lo {
            return true;
        }
        for &(r0, r1) in &self.ranges {
            if r0 > lo {
                break;
            }
            if r1 >= hi {
                return true;
            }
        }
        false
    }

    fn next_uncovered(&self, lo: &mut u64, hi: u64) -> Option<u64> {
        let mut i = 0usize;
        while i < self.ranges.len() && self.ranges[i].0 <= *lo {
            if self.ranges[i].1 > *lo {
                *lo = self.ranges[i].1;
            }
            i += 1;
        }
        if *lo >= hi {
            return None;
        }
        let q = if i < self.ranges.len() && self.ranges[i].0 < hi {
            self.ranges[i].0
        } else {
            hi
        };
        Some(q)
    }
}

struct GwInner {
    entries: Vec<GwEntry>,
    retired: Vec<GwEntry>,
    retired_max_fence: u64,
    // Writer-only ownership of the two lock-free chunk bitmaps.
    chunk_refs: Vec<u32>,
    tbuf_refs: Vec<u32>,
    compact_done: u64,
    next_compact_len: usize,
    next_seq: u64,
    done_snap: u64,
    gwix_all: SpanIndex,
    gwix_tb: SpanIndex,
    bits: [Vec<u64>; 2],
    cover: CoverSet,
}

impl GwInner {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            retired: Vec::new(),
            retired_max_fence: 0,
            chunk_refs: vec![0; GW_BM_BITS],
            tbuf_refs: vec![0; GW_BM_BITS],
            compact_done: 0,
            next_compact_len: GW_MID_DRAIN_LEN + 1,
            next_seq: 1,
            done_snap: 0,
            gwix_all: SpanIndex::new(GWIX_SHIFT, GWIX_MAX_CELLS),
            gwix_tb: SpanIndex::new(GWIX_SHIFT, GWIX_MAX_CELLS),
            bits: [Vec::new(), Vec::new()],
            cover: CoverSet::default(),
        }
    }

    /// Moves fenced entries with `0 < fence <= done` out of the active `entries` list and span
    /// indexes into `retired` when `entries.len() > GW_MID_DRAIN_LEN`, keeping them for
    /// `drain_done_locked` (texture re-uploads) and non-overlay queries until `vka_tex_prepare`.
    fn maybe_compact_completed(&mut self, done: u64) {
        if done == 0
            || self.entries.len() <= GW_MID_DRAIN_LEN
            || (done <= self.compact_done && self.entries.len() < self.next_compact_len)
        {
            return;
        }
        self.compact_done = done;
        if !self.entries.iter().any(|e| e.fence != 0 && e.fence <= done) {
            self.next_compact_len = self.entries.len().saturating_add(GW_MID_DRAIN_LEN / 2);
            return;
        }
        let mut kept = Vec::with_capacity(self.entries.len());
        for e in self.entries.drain(..) {
            if e.fence != 0 && e.fence <= done {
                self.retired_max_fence = self.retired_max_fence.max(e.fence);
                self.retired.push(e);
            } else {
                kept.push(e);
            }
        }
        self.entries = kept;
        self.next_compact_len = self
            .entries
            .len()
            .saturating_add(GW_MID_DRAIN_LEN / 2)
            .max(GW_MID_DRAIN_LEN + 1);
        self.gwix_all.clear();
        self.gwix_tb.clear();
        self.index_from(0);
    }

    /// An older completion snapshot can still depend on retired writes. Put
    /// them back in the indexed sequence so copies also see source dependencies
    /// across the active/retired boundary. Monotonic queries skip this work.
    fn restore_for_snapshot(&mut self, done: u64) {
        if self.retired_max_fence <= done {
            return;
        }
        self.entries.append(&mut self.retired);
        self.entries.sort_unstable_by_key(|e| e.seq);
        self.retired_max_fence = 0;
        self.compact_done = 0;
        self.gwix_all.clear();
        self.gwix_tb.clear();
        self.index_from(0);
    }

    fn unindex_from(&mut self, from: usize) {
        for j in (from..self.entries.len()).rev() {
            let e = &self.entries[j];
            self.gwix_all.remove(j as u32, e.lo, e.hi);
            if e.is_tbuf() {
                self.gwix_tb.remove(j as u32, e.lo, e.hi);
            }
        }
    }

    fn index_from(&mut self, from: usize) {
        for j in from..self.entries.len() {
            let e = &self.entries[j];
            self.gwix_all.insert(j as u32, e.lo, e.hi);
            if e.is_tbuf() {
                self.gwix_tb.insert(j as u32, e.lo, e.hi);
            }
        }
    }

    /// Whether the source `[s, s + n)` of pending copy at index `i` may already hold a later
    /// write's bytes (queued in a submitted part, or in an uncompleted submission).
    /// Uses `bits[1]` so it may be called inside a `bits[0]` walk.
    fn src_overwritten(&mut self, i: usize, s: u64, n: u64, done: u64) -> bool {
        let Some(end) = s.checked_add(n) else {
            return true;
        };
        if n == 0 {
            return false;
        }
        let len = self.entries.len();
        self.gwix_all.query(s, end, len, &mut self.bits[1]);
        let mut cur = i + 1;
        while let Some(j) = bits_next(&self.bits[1], len, cur) {
            let x = &self.entries[j];
            let on_gpu = if x.fence != 0 {
                x.fence > done
            } else {
                x.queued
            };
            if on_gpu && x.lo < end && x.hi > s {
                return true;
            }
            cur = j + 1;
        }
        false
    }

    fn put_piece(
        w: &GwEntry,
        buf: &mut [u8],
        a: u64,
        lo: u64,
        hi: u64,
        copy_read: &mut impl FnMut(u64, u64, &mut [u8]) -> bool,
    ) -> bool {
        if hi <= lo {
            return true;
        }
        let d0 = (lo - a) as usize;
        let len = (hi - lo) as usize;
        match w.kind {
            GwKind::Copy => {
                let Some(src_addr) = w.src.checked_add(lo - w.lo) else {
                    return false;
                };
                copy_read(src_addr, hi - lo, &mut buf[d0..d0 + len])
            }
            GwKind::Fill => {
                let vb = w.value.to_ne_bytes();
                for k in lo..hi {
                    buf[(k - a) as usize] = vb[((k - w.lo) & 3) as usize];
                }
                true
            }
            GwKind::Update => {
                let s0 = (lo - w.lo) as usize;
                if s0 + len <= w.data.len() {
                    buf[d0..d0 + len].copy_from_slice(&w.data[s0..s0 + len]);
                    true
                } else {
                    false
                }
            }
            GwKind::Opaque => false,
        }
    }
}

/// GPU-write ledger with lock-free atomic mirrors and caller-locked mutable state.
pub struct PnTexGw {
    seq: AtomicU64,
    len: AtomicI32,
    tb_count: AtomicI32,
    other_count: AtomicU64,
    gwf: GwFilt,
    gwtbf: GwFilt,
    inner: UnsafeCell<GwInner>,
}

// SAFETY: Lock-free methods only access atomic fields. Mutators and `*_locked` methods
// are documented to run exclusively under the caller's mutex (`g_tmu`).
unsafe impl Sync for PnTexGw {}
unsafe impl Send for PnTexGw {}

impl Default for PnTexGw {
    fn default() -> Self {
        Self::new()
    }
}

impl PnTexGw {
    pub fn new() -> Self {
        Self {
            seq: AtomicU64::new(1),
            len: AtomicI32::new(0),
            tb_count: AtomicI32::new(0),
            other_count: AtomicU64::new(0),
            gwf: GwFilt::new(),
            gwtbf: GwFilt::new(),
            inner: UnsafeCell::new(GwInner::new()),
        }
    }

    // ---- Lock-free queries ----

    #[inline]
    pub fn other_count(&self) -> u64 {
        self.other_count.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn note_other(&self) {
        self.other_count.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn has_any(&self) -> bool {
        self.len.load(Ordering::Acquire) != 0
    }

    #[inline]
    pub fn tbuf_has(&self) -> bool {
        self.tb_count.load(Ordering::Relaxed) != 0
    }

    #[inline]
    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire).saturating_sub(1)
    }

    #[inline]
    pub fn may_hit(&self, addr: u64, n: u64) -> bool {
        self.len.load(Ordering::Acquire) != 0 && self.gwf.may_hit(addr, n)
    }

    #[inline]
    pub fn tbuf_may_hit(&self, addr: u64, n: u64) -> bool {
        self.tb_count.load(Ordering::Acquire) != 0 && self.gwtbf.may_hit(addr, n)
    }

    /// Lock-free pre-check for `vka_tex_gw_since`: returns `true` only when a locked
    /// scan is needed (sequence moved, ledger non-empty, and chunk bloom may hit).
    #[inline]
    pub fn since_may_hit(&self, addr: u64, n: u64, seq: u64) -> bool {
        if n == 0 {
            return false;
        }
        self.seq() > seq && self.len.load(Ordering::Acquire) != 0 && self.gwf.may_hit(addr, n)
    }

    // ---- Mutators (caller holds external lock) ----

    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn add_locked(
        &self,
        mut kind: GwKind,
        dst: u64,
        n: u64,
        src: u64,
        value: u32,
        data: Option<&[u8]>,
    ) {
        if kind != GwKind::Update {
            self.other_count.fetch_add(1, Ordering::Relaxed);
        }
        if n == 0 {
            return;
        }
        let Some(end) = dst.checked_add(n) else {
            return;
        };
        let inner = unsafe { &mut *self.inner.get() };
        let cur_len = inner.entries.len();

        // Coalesce identical unfenced opaque write within the last GW_COALESCE_WINDOW entries.
        if kind == GwKind::Opaque {
            let floor = cur_len.saturating_sub(GW_COALESCE_WINDOW);
            for i in (floor..cur_len).rev() {
                if inner.entries[i].fence != 0 {
                    break;
                }
                if inner.entries[i].kind == GwKind::Opaque
                    && inner.entries[i].lo == dst
                    && inner.entries[i].hi == end
                {
                    if i == cur_len - 1 && (value == 0 || inner.entries[i].value != 0) {
                        inner.entries[i].seq = inner.next_seq;
                        inner.next_seq = inner.next_seq.saturating_add(1);
                        self.seq.store(inner.next_seq, Ordering::Release);
                        inner.entries[i].value |= value;
                        return;
                    }
                    inner.unindex_from(i);
                    let mut w = inner.entries.remove(i);
                    w.seq = inner.next_seq;
                    inner.next_seq = inner.next_seq.saturating_add(1);
                    self.seq.store(inner.next_seq, Ordering::Release);
                    if value != 0 && w.value == 0 {
                        self.gwtbf.add(&mut inner.tbuf_refs, dst, end);
                        self.tb_count.fetch_add(1, Ordering::Release);
                    }
                    w.value |= value;
                    inner.entries.push(w);
                    inner.index_from(i);
                    return;
                }
            }
        }

        // Coalesce identical unfenced inline update, stopping at Copy or any overlap.
        if kind == GwKind::Update {
            if let Some(bytes) = data {
                if bytes.len() as u64 == n {
                    let floor = cur_len.saturating_sub(GW_COALESCE_WINDOW);
                    for i in (floor..cur_len).rev() {
                        let e = &inner.entries[i];
                        if e.fence != 0 || e.kind == GwKind::Copy {
                            break;
                        }
                        if e.kind == GwKind::Update
                            && e.lo == dst
                            && e.hi == end
                            && e.data.len() == bytes.len()
                        {
                            if i == cur_len - 1 {
                                inner.entries[i].data.copy_from_slice(bytes);
                                inner.entries[i].seq = inner.next_seq;
                                inner.next_seq = inner.next_seq.saturating_add(1);
                                self.seq.store(inner.next_seq, Ordering::Release);
                                return;
                            }
                            inner.entries[i].data.copy_from_slice(bytes);
                            inner.unindex_from(i);
                            let mut w = inner.entries.remove(i);
                            w.seq = inner.next_seq;
                            inner.next_seq = inner.next_seq.saturating_add(1);
                            self.seq.store(inner.next_seq, Ordering::Release);
                            inner.entries.push(w);
                            inner.index_from(i);
                            return;
                        }
                        if e.lo < end && dst < e.hi {
                            break;
                        }
                    }
                }
            }
        }

        let mut payload = Vec::new();
        if kind == GwKind::Update {
            match data {
                Some(bytes)
                    if bytes.len() as u64 == n
                        && payload.try_reserve_exact(bytes.len()).is_ok() =>
                {
                    payload.extend_from_slice(bytes);
                }
                _ => {
                    kind = GwKind::Opaque;
                    self.other_count.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        let seq = inner.next_seq;
        inner.next_seq = inner.next_seq.saturating_add(1);
        let is_tb = kind == GwKind::Opaque && value != 0;
        inner.entries.push(GwEntry {
            lo: dst,
            hi: end,
            src,
            seq,
            fence: 0,
            kind,
            value,
            data: payload,
            queued: false,
        });
        let new_len = inner.entries.len();
        self.gwf.add(&mut inner.chunk_refs, dst, end);
        inner.index_from(new_len - 1);
        if is_tb {
            self.gwtbf.add(&mut inner.tbuf_refs, dst, end);
            self.tb_count.fetch_add(1, Ordering::Release);
        }
        self.seq.store(inner.next_seq, Ordering::Release);
        self.len
            .store((new_len + inner.retired.len()) as i32, Ordering::Release);
    }

    /// Append a fenced opaque write (used for raw global memory write log entries/pages).
    /// Returns `false` if skipped as zero-length, overflow, or covered by a recent opaque entry.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn add_opaque_fenced_locked(
        &self,
        dst: u64,
        n: u64,
        fence: u64,
        coalesce_window: usize,
    ) -> bool {
        if n == 0 {
            return false;
        }
        let Some(end) = dst.checked_add(n) else {
            return false;
        };
        let inner = unsafe { &mut *self.inner.get() };
        if coalesce_window > 0 {
            let floor = inner.entries.len().saturating_sub(coalesce_window);
            for i in (floor..inner.entries.len()).rev() {
                let e = &inner.entries[i];
                // Only entries that retire together can stand in for this log record.
                if fence != 0
                    && e.fence == fence
                    && e.kind == GwKind::Opaque
                    && e.lo <= dst
                    && e.hi >= end
                {
                    return false;
                }
            }
        }
        self.other_count.fetch_add(1, Ordering::Relaxed);
        let seq = inner.next_seq;
        inner.next_seq = inner.next_seq.saturating_add(1);
        inner.entries.push(GwEntry {
            lo: dst,
            hi: end,
            src: 0,
            seq,
            fence,
            kind: GwKind::Opaque,
            value: 0,
            data: Vec::new(),
            queued: false,
        });
        let new_len = inner.entries.len();
        self.gwf.add(&mut inner.chunk_refs, dst, end);
        inner.index_from(new_len - 1);
        self.seq.store(inner.next_seq, Ordering::Release);
        self.len
            .store((new_len + inner.retired.len()) as i32, Ordering::Release);
        true
    }

    /// Mark all unfenced, unqueued tail entries as submitted in a chunk part.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn part_locked(&self) {
        let inner = unsafe { &mut *self.inner.get() };
        for e in inner.entries.iter_mut().rev() {
            if e.fence != 0 || e.queued {
                break;
            }
            e.queued = true;
        }
    }

    /// Assign `fence` to all unfenced tail entries.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn commit_locked(&self, fence: u64) {
        let inner = unsafe { &mut *self.inner.get() };
        for e in inner.entries.iter_mut().rev() {
            if e.fence != 0 {
                break;
            }
            e.fence = fence;
        }
    }

    // ---- Locked queries (caller holds external lock) ----

    /// Uses the `done` snapshot captured by the last `drain_done_locked` call.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn tbuf_pending_locked(&self, addr: u64, n: u64) -> bool {
        if n == 0 || self.tb_count.load(Ordering::Relaxed) == 0 {
            return false;
        }
        let Some(end) = addr.checked_add(n) else {
            return true;
        };
        let inner = unsafe { &mut *self.inner.get() };
        let done = inner.done_snap;
        if inner
            .retired
            .iter()
            .any(|e| e.is_tbuf() && (e.fence == 0 || e.fence > done) && e.lo < end && e.hi > addr)
        {
            return true;
        }
        let len = inner.entries.len();
        inner.gwix_tb.query(addr, end, len, &mut inner.bits[0]);
        let mut cur = len as isize - 1;
        while let Some(i) = bits_prev(&inner.bits[0], cur) {
            let e = &inner.entries[i];
            if e.is_tbuf() && (e.fence == 0 || e.fence > done) && e.lo < end && e.hi > addr {
                return true;
            }
            cur = i as isize - 1;
        }
        false
    }

    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn since_locked(&self, addr: u64, n: u64, seq: u64) -> bool {
        if n == 0 {
            return false;
        }
        let Some(end) = addr.checked_add(n) else {
            return true;
        };
        let inner = unsafe { &mut *self.inner.get() };
        if inner
            .retired
            .iter()
            .any(|e| e.seq > seq && e.lo < end && addr < e.hi)
        {
            return true;
        }
        let len = inner.entries.len();
        if len == 0 {
            return false;
        }
        inner.gwix_all.query(addr, end, len, &mut inner.bits[0]);
        let mut cur = len as isize - 1;
        while let Some(i) = bits_prev(&inner.bits[0], cur) {
            let e = &inner.entries[i];
            if e.seq <= seq {
                break;
            }
            if e.lo < end && addr < e.hi {
                return true;
            }
            cur = i as isize - 1;
        }
        false
    }

    /// Returns `true` if any pending entry overlaps `[addr, addr + n)` (or, when
    /// `check_copy_src` is set, if any pending `Copy` reads from `[addr, addr + n)`).
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn overlaps_range_locked(&self, addr: u64, n: u64, check_copy_src: bool) -> bool {
        if n == 0 {
            return false;
        }
        let Some(end) = addr.checked_add(n) else {
            return true;
        };
        let inner = unsafe { &*self.inner.get() };
        for w in inner.retired.iter().chain(inner.entries.iter()) {
            if w.lo < end && addr < w.hi {
                return true;
            }
            if check_copy_src && w.kind == GwKind::Copy {
                let len = w.hi.saturating_sub(w.lo);
                match w.src.checked_add(len) {
                    Some(src_end) => {
                        if w.src < end && addr < src_end {
                            return true;
                        }
                    }
                    None => return true,
                }
            }
        }
        false
    }

    /// Extends `[lo, hi)` (offsets into `[a, a + size)`) and lowers `cap` for all pending
    /// entries overlapping `[a, a + size)`, matching `upload_gw_rows`.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn rows_extend_locked(
        &self,
        a: u64,
        size: u64,
        done: u64,
        mut lo: u64,
        mut hi: u64,
        mut cap: u64,
    ) -> (u64, u64, u64) {
        let Some(end) = a.checked_add(size) else {
            return (lo, hi, cap);
        };
        let inner = unsafe { &*self.inner.get() };
        for x in inner.retired.iter().chain(inner.entries.iter()) {
            if (x.fence != 0 && x.fence <= done) || x.hi <= a || x.lo >= end {
                continue;
            }
            let prev_seq = x.seq.saturating_sub(1);
            if prev_seq < cap {
                cap = prev_seq;
            }
            if x.kind != GwKind::Opaque && x.hi > x.lo {
                let l = x.lo.saturating_sub(a);
                let h = (x.hi - a).min(size);
                if l < lo {
                    lo = l;
                }
                if h > hi {
                    hi = h;
                }
            }
        }
        (lo, hi, cap)
    }

    /// Newest-first overlay over `out` (or readability validation when `out` is `None`).
    /// Returns `(ok, scanned_entry_count)`.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn overlay_locked(
        &self,
        addr: u64,
        n: u64,
        done: u64,
        mut out: Option<&mut [u8]>,
        mut copy_read: impl FnMut(u64, u64, &mut [u8]) -> bool,
    ) -> (bool, usize) {
        if n == 0 {
            return (true, 0);
        }
        let inner = unsafe { &mut *self.inner.get() };
        inner.restore_for_snapshot(done);
        inner.maybe_compact_completed(done);
        let len = inner.entries.len();
        let Some(b) = addr.checked_add(n) else {
            return (false, len);
        };
        if len == 0 {
            return (true, 0);
        }
        inner.gwix_all.query(addr, b, len, &mut inner.bits[0]);
        inner.cover.clear();
        let mut ok = true;
        let mut cur = len as isize - 1;
        while let Some(i) = bits_prev(&inner.bits[0], cur) {
            cur = i as isize - 1;
            let (lo, hi, kind, src, w_lo) = {
                let w = &inner.entries[i];
                if (w.fence != 0 && w.fence <= done) || w.hi <= addr || w.lo >= b {
                    continue;
                }
                (w.lo.max(addr), w.hi.min(b), w.kind, w.src, w.lo)
            };
            if inner.cover.covers(lo, hi) {
                continue;
            }
            if kind == GwKind::Opaque {
                ok = false;
                break;
            }
            if kind == GwKind::Copy {
                let (Some(s), Some(se)) = (src.checked_add(lo - w_lo), src.checked_add(hi - w_lo))
                else {
                    ok = false;
                    break;
                };
                inner.gwix_all.query(s, se, len, &mut inner.bits[1]);
                let mut jc = 0usize;
                while let Some(j) = bits_next(&inner.bits[1], i, jc) {
                    let x = &inner.entries[j];
                    if (x.fence == 0 || x.fence > done) && x.lo < se && x.hi > s {
                        ok = false;
                        break;
                    }
                    jc = j + 1;
                }
                if !ok || inner.src_overwritten(i, s, hi - lo, done) {
                    ok = false;
                    break;
                }
            }
            if let Some(buf) = out.as_deref_mut() {
                let w = &inner.entries[i];
                let mut p = lo;
                while let Some(q) = inner.cover.next_uncovered(&mut p, hi) {
                    if !GwInner::put_piece(w, buf, addr, p, q, &mut copy_read) {
                        ok = false;
                        break;
                    }
                    p = q;
                }
                if !ok {
                    break;
                }
            }
            inner.cover.add(lo, hi);
            if inner.cover.covers(addr, b) {
                break;
            }
        }
        (ok, len)
    }

    /// Reconstruct `[addr, addr + n)` oldest-first with pending writes applied over a copy
    /// populated by `base_read`. Returns `(Some(buf), seen_seq)` when at least one non-opaque
    /// pending write was applied, else `(None, seen_seq)`.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn content_locked(
        &self,
        addr: u64,
        n: u64,
        done: u64,
        mut base_read: impl FnMut(u64, u64, &mut [u8]) -> bool,
        mut copy_read: impl FnMut(u64, u64, &mut [u8]) -> bool,
    ) -> (Option<Vec<u8>>, u64) {
        let inner = unsafe { &mut *self.inner.get() };
        let mut cap = inner.next_seq.saturating_sub(1);
        if n == 0 {
            return (None, cap);
        }
        let Some(b) = addr.checked_add(n) else {
            return (None, 0);
        };
        inner.restore_for_snapshot(done);
        let len = inner.entries.len();
        if len == 0 {
            return (None, cap);
        }
        let mut c: Option<Vec<u8>> = None;
        inner.gwix_all.query(addr, b, len, &mut inner.bits[0]);
        let mut cur = 0usize;
        while let Some(i) = bits_next(&inner.bits[0], len, cur) {
            cur = i + 1;
            let (w_lo, w_hi, w_src, w_seq, w_kind) = {
                let w = &inner.entries[i];
                if (w.fence != 0 && w.fence <= done) || w.hi <= addr || w.lo >= b {
                    continue;
                }
                (w.lo, w.hi, w.src, w.seq, w.kind)
            };
            if w_kind == GwKind::Opaque {
                let prev = w_seq.saturating_sub(1);
                if prev < cap {
                    cap = prev;
                }
                continue;
            }
            if c.is_none() {
                let Ok(sz) = usize::try_from(n) else {
                    cap = 0;
                    break;
                };
                let mut buf = Vec::new();
                if buf.try_reserve_exact(sz).is_err() {
                    cap = 0;
                    break;
                }
                buf.resize(sz, 0);
                if !base_read(addr, n, &mut buf) {
                    cap = 0;
                    break;
                }
                c = Some(buf);
            }
            let lo = w_lo.max(addr);
            let hi = w_hi.min(b);
            if w_kind == GwKind::Copy {
                let (Some(s), Some(se)) =
                    (w_src.checked_add(lo - w_lo), w_src.checked_add(hi - w_lo))
                else {
                    let prev = w_seq.saturating_sub(1);
                    if prev < cap {
                        cap = prev;
                    }
                    continue;
                };
                inner.gwix_all.query(s, se, len, &mut inner.bits[1]);
                let mut jc = 0usize;
                while let Some(j) = bits_next(&inner.bits[1], i, jc) {
                    let x = &inner.entries[j];
                    if (x.fence == 0 || x.fence > done) && x.lo < se && x.hi > s {
                        let prev = w_seq.saturating_sub(1);
                        if prev < cap {
                            cap = prev;
                        }
                        break;
                    }
                    jc = j + 1;
                }
                if inner.src_overwritten(i, s, hi - lo, done) {
                    let prev = w_seq.saturating_sub(1);
                    if prev < cap {
                        cap = prev;
                    }
                    continue;
                }
            }
            if let Some(buf) = c.as_deref_mut() {
                let w = &inner.entries[i];
                if !GwInner::put_piece(w, buf, addr, lo, hi, &mut copy_read) {
                    let prev = w_seq.saturating_sub(1);
                    if prev < cap {
                        cap = prev;
                    }
                }
            }
        }
        (c, cap)
    }

    /// Updates `done_snap = done`, removes all entries with `0 < fence <= done`, rebuilds
    /// indexes and bloom filters when any entry was removed, and returns views of the drained
    /// entries in their original order.
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn drain_done_locked(&self, done: u64) -> Vec<PnGwEntryView> {
        let inner = unsafe { &mut *self.inner.get() };
        inner.done_snap = done;
        let has_retired = inner
            .retired
            .iter()
            .any(|e| e.fence != 0 && e.fence <= done);
        let has_active = inner
            .entries
            .iter()
            .any(|e| e.fence != 0 && e.fence <= done);
        if !has_retired && !has_active {
            return Vec::new();
        }
        let mut drained = Vec::new();
        let mut tb_dropped = 0i32;
        if has_retired {
            let mut keep_retired = Vec::with_capacity(inner.retired.len());
            let mut max_f = 0u64;
            for e in inner.retired.drain(..) {
                if e.fence != 0 && e.fence <= done {
                    if e.is_tbuf() {
                        tb_dropped += 1;
                    }
                    drained.push(e.to_view());
                } else {
                    max_f = max_f.max(e.fence);
                    keep_retired.push(e);
                }
            }
            inner.retired = keep_retired;
            inner.retired_max_fence = max_f;
        }
        if has_active {
            let complete = |e: &GwEntry| e.fence != 0 && e.fence <= done;
            let prefix = inner.entries.iter().take_while(|e| complete(e)).count();
            if prefix > 0
                && prefix < inner.entries.len() / 2
                && !inner.entries[prefix..].iter().any(complete)
            {
                for e in inner.entries.drain(..prefix) {
                    inner.gwix_all.remove_prefix(prefix as u32, e.lo, e.hi);
                    if e.is_tbuf() {
                        inner.gwix_tb.remove_prefix(prefix as u32, e.lo, e.hi);
                        tb_dropped += 1;
                    }
                    drained.push(e.to_view());
                }
                for index in [&mut inner.gwix_all, &mut inner.gwix_tb] {
                    index.origin = index.origin.wrapping_add(prefix as u32);
                }
            } else {
                inner.entries.retain(|e| {
                    if !complete(e) {
                        return true;
                    }
                    if e.is_tbuf() {
                        tb_dropped += 1;
                    }
                    drained.push(e.to_view());
                    false
                });
                inner.gwix_all.clear();
                inner.gwix_tb.clear();
                inner.index_from(0);
            }
        }
        // Each compaction appends a batch in completion order, which may differ
        // from sequence order even when every drained entry was retired.
        if has_retired && !drained.is_sorted_by_key(|v| v.seq) {
            drained.sort_unstable_by_key(|v| v.seq);
        }
        if tb_dropped > 0 {
            self.tb_count.fetch_sub(tb_dropped, Ordering::Relaxed);
        }
        inner.compact_done = 0;
        inner.next_compact_len = inner
            .entries
            .len()
            .saturating_add(GW_MID_DRAIN_LEN / 2)
            .max(GW_MID_DRAIN_LEN + 1);
        self.gwf
            .drain(&mut inner.chunk_refs, drained.iter(), |f, refs| {
                for e in inner.retired.iter().chain(inner.entries.iter()) {
                    f.add(refs, e.lo, e.hi);
                }
            });
        let tbufs = drained
            .iter()
            .filter(|e| e.kind == GwKind::Opaque as u32 && e.value != 0);
        self.gwtbf.drain(&mut inner.tbuf_refs, tbufs, |f, refs| {
            for e in inner.retired.iter().chain(inner.entries.iter()) {
                if e.is_tbuf() {
                    f.add(refs, e.lo, e.hi);
                }
            }
        });
        self.len.store(
            (inner.entries.len() + inner.retired.len()) as i32,
            Ordering::Release,
        );
        drained
    }

    /// Current entry count (intended for unit tests and diagnostics under lock).
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn len_locked(&self) -> usize {
        unsafe { (*self.inner.get()).entries.len() }
    }

    /// Current `done_snap` (intended for unit tests).
    ///
    /// # Safety
    /// Caller must hold exclusive access to mutable ledger state (`g_tmu`).
    pub unsafe fn done_snap_locked(&self) -> u64 {
        unsafe { (*self.inner.get()).done_snap }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Growth with cells in the table, and lookups over more cells than the table has.
    #[test]
    fn the_index_finds_every_overlap_as_it_grows() {
        let mut ix = SpanIndex::new(GWIX_SHIFT, GWIX_MAX_CELLS);
        let mut spans: Vec<(u64, u64)> = Vec::new();
        let mut bits = Vec::new();
        for i in 0..600u64 {
            let lo = i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 31; // spread over 8 GiB
            let hi = lo + 1 + lo % 0x3000;
            ix.insert(i as u32, lo, hi);
            spans.push((lo, hi));
            if i % 3 == 2 {
                let last = spans.len() as u32 - 1;
                let (lo, hi) = spans.pop().unwrap();
                ix.remove(last, lo, hi);
                ix.insert(last, lo + 0x5000, hi + 0x5000);
                spans.push((lo + 0x5000, hi + 0x5000));
            }
            for (a, b) in [(lo, lo + 1), (lo, lo + (1 << 30)), (0, 1 << 40)] {
                ix.query(a, b, spans.len(), &mut bits);
                for (j, s) in spans.iter().enumerate() {
                    if s.0 < b && a < s.1 {
                        assert_eq!(bits_next(&bits, spans.len(), j), Some(j), "{a:#x}..{b:#x}");
                    }
                }
            }
        }
        assert!(ix.table.len() >= 1024 && !ix.all);
        // A lookup of one byte is not simply every span
        ix.query(spans[0].0, spans[0].0 + 1, spans.len(), &mut bits);
        assert!(bits.iter().map(|w| w.count_ones()).sum::<u32>() < 10);
    }

    #[test]
    fn completed_bitmap_writes_survive_later_covering_writes() {
        let gw = PnTexGw::new();
        // SAFETY: this test owns the ledger.
        unsafe {
            gw.add_locked(GwKind::Opaque, 0x1000, 0x4000, 0, 1, None);
            gw.commit_locked(12);
            assert!(gw.add_opaque_fenced_locked(0x2000, 0x2000, 11, 32));
            assert!(!gw.add_opaque_fenced_locked(0x2000, 0x1000, 11, 32));
            assert!(gw.add_opaque_fenced_locked(0x3000, 0x2000, 11, 32));
            assert_eq!(gw.drain_done_locked(11).len(), 2);
            assert!(gw.tbuf_pending_locked(0x1000, 0x4000));
            assert_eq!(gw.drain_done_locked(12).len(), 1);
            assert!(gw.drain_done_locked(12).is_empty());
        }
    }

    #[test]
    fn opaque_coalesce_covers_35_rotating_ranges() {
        let gw = PnTexGw::new();
        for _ in 0..4 {
            for r in 0..35u64 {
                unsafe {
                    gw.add_locked(GwKind::Opaque, 0x1000_0000 + r * 0x1000, 0x100, 0, 1, None);
                }
            }
        }
        assert_eq!(unsafe { gw.len_locked() }, 35);
        for r in 0..35u64 {
            assert!(unsafe { gw.tbuf_pending_locked(0x1000_0000 + r * 0x1000, 0x100) });
        }
    }

    #[test]
    fn opaque_tail_inplace_coalesce_preserves_index_and_tbuf_transition() {
        let gw = PnTexGw::new();
        let addr = 0x2000_0000u64;
        unsafe {
            gw.add_locked(GwKind::Opaque, addr, 0x200, 0, 0, None);
        }
        let s1 = gw.seq();
        unsafe {
            gw.add_locked(GwKind::Opaque, addr, 0x200, 0, 0, None);
        }
        assert_eq!(unsafe { gw.len_locked() }, 1);
        assert!(gw.seq() > s1);
        assert!(!unsafe { gw.tbuf_pending_locked(addr, 0x200) });

        let s2 = gw.seq();
        unsafe {
            gw.add_locked(GwKind::Opaque, addr, 0x200, 0, 1, None);
        }
        assert_eq!(unsafe { gw.len_locked() }, 1);
        assert!(gw.seq() > s2);
        assert!(unsafe { gw.tbuf_pending_locked(addr, 0x200) });

        let s3 = gw.seq();
        unsafe {
            gw.add_locked(GwKind::Opaque, addr, 0x200, 0, 0, None);
        }
        assert_eq!(unsafe { gw.len_locked() }, 1);
        assert!(gw.seq() > s3);
        assert!(unsafe { gw.tbuf_pending_locked(addr, 0x200) });
    }

    #[test]
    fn update_tail_inplace_coalesce_updates_bytes_and_seq() {
        let gw = PnTexGw::new();
        let addr = 0x3000_0000u64;
        let first = [1u8, 2, 3, 4];
        let second = [9u8, 8, 7, 6];
        unsafe {
            gw.add_locked(GwKind::Update, addr, 4, 0, 0, Some(&first));
        }
        let s1 = gw.seq();
        unsafe {
            gw.add_locked(GwKind::Update, addr, 4, 0, 0, Some(&second));
        }
        assert_eq!(unsafe { gw.len_locked() }, 1);
        assert!(gw.seq() > s1);
        let (buf, _) = unsafe {
            gw.content_locked(
                addr,
                4,
                0,
                |_, _, out| {
                    out.fill(0);
                    true
                },
                |_, _, _| false,
            )
        };
        assert_eq!(buf.as_deref(), Some(&second[..]));
    }

    #[test]
    fn overlapping_prefix_compacts_each_position_list_only_once() {
        for (size, cells) in [(65536, 16), (1 << 24, 1)] {
            let mut ix = SpanIndex::new(GWIX_SHIFT, GWIX_MAX_CELLS);
            ix.origin = u32::MAX - 100;
            for i in 0..4096 {
                ix.insert(i, 0, size);
            }
            let changed: usize = (0..2047).map(|_| ix.remove_prefix(2047, 0, size)).sum();
            assert_eq!(changed, cells);
            ix.origin = ix.origin.wrapping_add(2047);
            for list in ix.table.iter().map(|s| &s.pos).chain([&ix.wide]) {
                if !list.is_empty() {
                    assert_eq!(list.len(), 4096 - 2047);
                    assert_eq!(list[0], ix.origin);
                }
            }
        }
    }

    #[test]
    fn sparse_drains_clear_both_filters_only_after_the_last_alias() {
        let gw = PnTexGw::new();
        let alias = (GW_BM_BITS as u64) << 16;
        // SAFETY: no other thread uses the ledger.
        unsafe {
            for addr in [0x10000, 0x10000 + alias] {
                gw.add_locked(GwKind::Opaque, addr, 65537, 0, 1, None);
                gw.commit_locked(if addr < alias { 1 } else { 2 });
            }
            for i in 3..256 {
                gw.add_locked(GwKind::Opaque, i << 16, 32, 0, 1, None);
            }
            for done in 1..=2 {
                assert_eq!(gw.drain_done_locked(done).len(), 1);
                for addr in [0x10000, 0x20000] {
                    assert_eq!(gw.may_hit(addr, 1), done == 1);
                    assert_eq!(gw.tbuf_may_hit(addr, 1), done == 1);
                }
                assert!(gw.tbuf_may_hit(0x30000, 1));
            }
        }
    }

    #[test]
    fn changing_addresses_do_not_grow_the_index_indefinitely() {
        let mut ix = SpanIndex::new(GWIX_SHIFT, GWIX_MAX_CELLS);
        for i in 0..4096u64 {
            let lo = i << GWIX_SHIFT;
            ix.insert(0, lo, lo + 1);
            ix.remove(0, lo, lo + 1);
            ix.origin = ix.origin.wrapping_add(1);
        }
        assert_eq!(ix.table.len(), 64);
    }

    #[test]
    fn prefix_retirement_keeps_survivors_searchable_through_wrap_and_gaps() {
        let gw = PnTexGw::new();
        // SAFETY: no other thread uses the ledger.
        unsafe {
            let inner = &mut *gw.inner.get();
            inner.gwix_all.origin = u32::MAX;
            inner.gwix_tb.origin = u32::MAX;
            for i in 1..=32 {
                gw.add_locked(GwKind::Opaque, i * 0x20000, 32, 0, 1, None);
                gw.commit_locked(i);
            }
            for done in 1..=3 {
                assert_eq!(gw.drain_done_locked(done).len(), 1);
                for i in 1..=32 {
                    assert_eq!(gw.tbuf_pending_locked(i * 0x20000, 1), i > done);
                    assert_eq!(gw.since_locked(i * 0x20000, 1, 0), i > done);
                }
            }
            assert_eq!((*gw.inner.get()).gwix_all.origin, 2);
            assert!(gw.add_opaque_fenced_locked(0x100, 32, 4, 0));
            assert_eq!(gw.drain_done_locked(4).len(), 2);
            assert_eq!((*gw.inner.get()).gwix_all.origin, 0);
            assert!(gw.tbuf_pending_locked(32 * 0x20000, 1));
            assert_eq!(gw.drain_done_locked(32).len(), 28);
            assert!(!gw.has_any());
        }
    }

    #[test]
    fn small_query_never_falls_back_to_full_scan() {
        let mut ix = SpanIndex::new(GWIX_SHIFT, GWIX_MAX_CELLS);
        let mut bits = Vec::new();
        let hot = 0x1000_0000u64;
        // Put 12 spans in the hot cell and 4 spans elsewhere (12 * 4 >= 16 triggers old fallback).
        for i in 0..12u32 {
            ix.insert(i, hot + u64::from(i) * 16, hot + u64::from(i) * 16 + 8);
        }
        for i in 12..16u32 {
            ix.insert(
                i,
                0x2000_0000 + u64::from(i) * 0x2000,
                0x2000_0000 + u64::from(i) * 0x2000 + 8,
            );
        }
        let n = 16usize;
        // Small (<= 8 byte) lookup in the hot cell must NOT set unrelated bits 12..16.
        ix.query(hot, hot + 8, n, &mut bits);
        assert_eq!(bits_next(&bits, n, 12), None);
        assert_eq!(bits_next(&bits, n, 0), Some(0));
        // Small (<= 8 byte) lookup in an empty cell returns zero hits even when hot cell is dense.
        ix.query(0x3000_0000, 0x3000_0008, n, &mut bits);
        assert_eq!(bits_next(&bits, n, 0), None);
    }

    #[test]
    fn retired_only_tail_remains_visible_to_fast_queries() {
        let gw = PnTexGw::new();
        // SAFETY: no other thread uses the ledger.
        unsafe {
            for i in 0..300 {
                gw.add_locked(GwKind::Opaque, 0x100000 + (i << 16), 64, 0, 1, None);
                gw.commit_locked(if i == 0 { 1 } else { 2 });
            }
            gw.overlay_locked(0x100000, 64, 2, None, |_, _, _| true);
            assert_eq!(gw.len_locked(), 0);
            assert_eq!(gw.drain_done_locked(1).len(), 1);
            assert!(gw.has_any());
            assert!(gw.may_hit(0x110000, 1));
            assert!(gw.since_may_hit(0x110000, 1, 1));
            assert!(gw.since_locked(0x110000, 1, 1));
            assert!(gw.tbuf_may_hit(0x110000, 1));
            assert!(gw.tbuf_pending_locked(0x110000, 1));
            assert_eq!(gw.drain_done_locked(2).len(), 299);
            assert!(!gw.has_any());
            assert!(!gw.tbuf_has());
        }
    }

    #[test]
    fn out_of_order_compactions_preserve_sequence_in_drains_and_snapshots() {
        for fences in [[2, 1], [3, 1]] {
            for reconstruct in [false, true] {
                let gw = PnTexGw::new();
                // SAFETY: no other thread uses the ledger.
                unsafe {
                    for (i, fence) in fences.into_iter().enumerate() {
                        gw.add_locked(GwKind::Fill, 0x100000, 4, 0, i as u32 + 1, None);
                        gw.commit_locked(fence);
                    }
                    for i in 0..300 {
                        gw.add_opaque_fenced_locked(0x200000 + (i << 12), 64, 4, 0);
                    }
                    for done in [1, 2] {
                        gw.overlay_locked(0x100000, 4, done, None, |_, _, _| true);
                    }
                    if reconstruct {
                        let (bytes, _) =
                            gw.content_locked(0x100000, 4, 0, |_, _, _| true, |_, _, _| false);
                        assert_eq!(bytes.unwrap(), 2u32.to_ne_bytes());
                    }
                    let views = gw.drain_done_locked(3);
                    assert_eq!(views.iter().map(|v| v.seq).collect::<Vec<_>>(), [1, 2]);
                }
            }
        }
    }

    #[test]
    fn mid_submission_compaction_drains_done_entries_when_over_256() {
        let gw = PnTexGw::new();
        let val = [0xabu8; 4];
        unsafe {
            for i in 0..200u64 {
                gw.add_locked(
                    GwKind::Update,
                    0x4000_0000 + i * 0x1000,
                    4,
                    0,
                    0,
                    Some(&val),
                );
            }
            gw.commit_locked(10);
            for i in 200..300u64 {
                gw.add_locked(
                    GwKind::Update,
                    0x4000_0000 + i * 0x1000,
                    4,
                    0,
                    0,
                    Some(&val),
                );
            }
            gw.commit_locked(20);
            assert_eq!(gw.len_locked(), 300);

            // Overlay with done=10 (>256 entries) compacts fence<=10 out of active entries.
            let mut out = [0u8; 4];
            let (ok, scanned) =
                gw.overlay_locked(0x4000_0000, 4, 10, Some(&mut out), |_, _, _| true);
            assert!(ok);
            assert_eq!(scanned, 100);
            assert_eq!(gw.len_locked(), 100);

            // drain_done_locked(15) still returns the 200 compacted entries in seq order.
            let drained = gw.drain_done_locked(15);
            assert_eq!(drained.len(), 200);
            assert!(drained.windows(2).all(|w| w[0].seq < w[1].seq));
            assert_eq!(gw.len_locked(), 100);

            // Remaining 100 entries stay intact and drain at fence 20.
            let drained2 = gw.drain_done_locked(20);
            assert_eq!(drained2.len(), 100);
            assert_eq!(gw.len_locked(), 0);
        }
    }
}
