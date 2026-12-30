// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Guest memory as the GPU sees it: the placed segments (`vka_mem.c`'s table: guest ranges whose
//! pages are Vulkan memory, each with its buffer and device address) and the holes in them (ranges
//! whose CPU pages the host took back, [`PnHoles`]), and the answer to "which buffer, at which
//! offset, holds this guest range" (`vka_mem.c` `lookup`, `vka_addr`).

/// A guest range `[lo, hi)` (a hole, or the part of a segment without one).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMemRange {
    pub lo: u64,
    pub hi: u64,
}

/// The holes: ranges sorted by start, disjoint and not touching (two that touch or overlap are
/// one), so it does not matter which segment a range was given back under.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PnHoles {
    r: Vec<PnMemRange>,
}

/// What a give-back means for a segment (`vkh_release_plan`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleasePlan {
    /// Nothing of the segment is given back.
    None,
    /// The part given back is a hole now; the segment stays with its Vulkan memory.
    Hole(PnMemRange),
    /// The segment is taken from the GPU now (holes off).
    Go,
}

impl PnHoles {
    pub fn ranges(&self) -> &[PnMemRange] {
        &self.r
    }

    pub fn len(&self) -> usize {
        self.r.len()
    }

    pub fn is_empty(&self) -> bool {
        self.r.is_empty()
    }

    /// The first hole that ends after `a` (the one holding `a` when it starts at or below it), or `len`.
    pub fn find(&self, a: u64) -> usize {
        self.r.partition_point(|h| h.hi <= a)
    }

    /// `[lo, hi)` becomes a hole, joined with the holes it overlaps or touches.
    pub fn add(&mut self, mut lo: u64, mut hi: u64) {
        if hi <= lo {
            return;
        }
        let i = self.r.partition_point(|h| h.hi < lo); // the first that overlaps or touches
        let mut j = i;
        while j < self.r.len() && self.r[j].lo <= hi {
            lo = lo.min(self.r[j].lo);
            hi = hi.max(self.r[j].hi);
            j += 1;
        }
        self.r.splice(i..j, [PnMemRange { lo, hi }]);
    }

    /// No address of `[lo, hi)` is a hole any more (its segment went, or its CPU map was made whole).
    pub fn cut(&mut self, lo: u64, hi: u64) {
        if hi <= lo {
            return;
        }
        let mut i = self.find(lo);
        if i < self.r.len() && self.r[i].lo < lo && self.r[i].hi > hi {
            let tail = PnMemRange {
                lo: hi,
                hi: self.r[i].hi,
            };
            self.r[i].hi = lo;
            self.r.insert(i + 1, tail);
            return;
        }
        if i < self.r.len() && self.r[i].lo < lo {
            self.r[i].hi = lo; // its tail is cut
            i += 1;
        }
        let mut j = i;
        while j < self.r.len() && self.r[j].hi <= hi {
            j += 1; // those wholly inside go
        }
        self.r.drain(i..j);
        if i < self.r.len() && self.r[i].lo < hi {
            self.r[i].lo = hi; // its head is cut
        }
    }

    /// Some address of `[lo, hi)` is a hole.
    pub fn over(&self, lo: u64, hi: u64) -> bool {
        let i = self.find(lo);
        hi > lo && i < self.r.len() && self.r[i].lo < hi
    }

    /// Every address of `[lo, hi)` is a hole.
    pub fn covers(&self, lo: u64, hi: u64) -> bool {
        let i = self.find(lo);
        i < self.r.len() && self.r[i].lo <= lo && self.r[i].hi >= hi
    }

    pub fn bytes(&self) -> u64 {
        self.r.iter().map(|h| h.hi - h.lo).sum()
    }

    /// The part of the segment `[slo, shi)` that holds `a` and no hole; `None` when `a` is in a hole.
    pub fn piece(&self, slo: u64, shi: u64, a: u64) -> Option<PnMemRange> {
        let j = self.find(a);
        if j < self.r.len() && self.r[j].lo <= a {
            return None;
        }
        let hi = if j < self.r.len() && self.r[j].lo < shi {
            self.r[j].lo
        } else {
            shi
        };
        let lo = if j > 0 && self.r[j - 1].hi > slo {
            self.r[j - 1].hi
        } else {
            slo
        };
        Some(PnMemRange { lo, hi })
    }

    /// The holes in `[lo, hi)`, clipped to it, in order (`vkh_next_hole`): `*i` starts at
    /// `find(lo)`; the next one, or `None` when there is no more.
    pub fn next_hole(&self, lo: u64, hi: u64, i: &mut usize) -> Option<PnMemRange> {
        let h = *self.r.get(*i)?;
        if h.lo >= hi || h.hi <= lo {
            return None;
        }
        *i += 1;
        Some(PnMemRange {
            lo: h.lo.max(lo),
            hi: h.hi.min(hi),
        })
    }

    /// The next part of `[slo, shi)` outside every hole from `*at` (`vkh_next_piece`): `*at` starts
    /// at `slo` and moves past the part; `None` when there is no more (`*at` is then `shi`).
    pub fn next_piece(&self, shi: u64, at: &mut u64) -> Option<PnMemRange> {
        let mut a = *at;
        while a < shi {
            let j = self.find(a);
            if j < self.r.len() && self.r[j].lo <= a {
                a = self.r[j].hi;
                continue;
            }
            let e = if j < self.r.len() && self.r[j].lo < shi {
                self.r[j].lo
            } else {
                shi
            };
            *at = e;
            return Some(PnMemRange { lo: a, hi: e });
        }
        *at = shi;
        None
    }

    /// The parts of `[slo, shi)` outside every hole, in order.
    pub fn pieces(&self, slo: u64, shi: u64) -> Vec<PnMemRange> {
        let (mut at, mut out) = (slo, Vec::new());
        while let Some(p) = self.next_piece(shi, &mut at) {
            out.push(p);
        }
        out
    }

    /// What a give-back of `[lo, hi)` does to the segment `[slo, shi)` (`vkh_release_plan`): with
    /// `part_on` (`DM_VK_RELEASE_PART`) the part given back becomes a hole and the segment stays,
    /// else the segment goes.
    pub fn release_plan(
        &mut self,
        slo: u64,
        shi: u64,
        lo: u64,
        hi: u64,
        part_on: bool,
    ) -> ReleasePlan {
        let Some(c) = release_part(slo, shi, lo, hi) else {
            return ReleasePlan::None;
        };
        if part_on {
            self.add(c.lo, c.hi);
            ReleasePlan::Hole(c)
        } else {
            ReleasePlan::Go
        }
    }
}

/// The part of the segment `[slo, shi)` a give-back of `[lo, hi)` takes, if any (`vkh_release`).
pub fn release_part(slo: u64, shi: u64, lo: u64, hi: u64) -> Option<PnMemRange> {
    let (a, e) = (lo.max(slo), hi.min(shi));
    (e > a).then_some(PnMemRange { lo: a, hi: e })
}

/// A placed segment: guest `[lo, hi)` in `buf` (an opaque buffer id, the `VkBuffer`) from offset 0,
/// at device address `bda` (0 when it has none), its memory `mem` (the `VkDeviceMemory`) and the
/// host map of its shadow buffer `shadow` (0: none; rt-vk-backend's `memory::shadow`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    pub lo: u64,
    pub hi: u64,
    pub buf: u64,
    pub bda: u64,
    pub mem: u64,
    pub shadow: u64,
}

/// What a lookup of one address finds (`vka_mem.c` `lookup`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// The segment and its part without holes that holds the address.
    Part(Segment, PnMemRange),
    /// The address is in a hole of a segment.
    Hole,
    /// The address is in no segment: the gap around it, from the end of the segment before it (0:
    /// none) to the start of the one after it (`u64::MAX`: none).
    Gap(PnMemRange),
}

/// Where a guest range is for the GPU (`vka_addr`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    pub buf: u64,
    pub off: u64,
    /// The range's device address, 0 when the segment has none.
    pub bda: u64,
}

/// Summary returned by [`GuestMap::export_chunks`] and `pn_mem_gs_export_chunks`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnChunksExport {
    pub n_out: i32,
    pub n_direct: i32,
    pub n_virt: i32,
    pub n_segs: i32,
    pub virt_bytes: u64,
    pub truncated: bool,
}

/// Linear merge of two sorted, disjoint `[lo, hi) -> bda` tables into `out` (at most `max` entries, sorted and
/// disjoint).
fn merge_chunks(
    a: &[(u64, u64, u64)],
    b: &[(u64, u64, u64)],
    out_lo: &mut [u64],
    out_hi: &mut [u64],
    out_bda: &mut [u64],
    max: usize,
) -> usize {
    let (mut ia, mut ib, mut n) = (0usize, 0usize, 0usize);
    while n < max && (ia < a.len() || ib < b.len()) {
        let take_a = ib >= b.len() || (ia < a.len() && a[ia].0 <= b[ib].0);
        let (mut cl, ch, mut cb) = if take_a {
            let x = a[ia];
            ia += 1;
            x
        } else {
            let x = b[ib];
            ib += 1;
            x
        };
        if ch <= cl {
            continue;
        }
        if n > 0 && cl < out_hi[n - 1] {
            if ch <= out_hi[n - 1] {
                continue;
            }
            cb = cb.wrapping_add(out_hi[n - 1] - cl);
            cl = out_hi[n - 1];
        }
        out_lo[n] = cl;
        out_hi[n] = ch;
        out_bda[n] = cb;
        n += 1;
    }
    n
}

/// The placed segments (sorted by start, disjoint) and the holes in them.
#[derive(Clone, Debug, Default)]
pub struct GuestMap {
    segs: Vec<Segment>,
    pub holes: PnHoles,
}

impl GuestMap {
    pub fn segments(&self) -> &[Segment] {
        &self.segs
    }

    /// A segment comes (`sg_insert`); the caller keeps them disjoint.
    pub fn insert(&mut self, s: Segment) {
        let i = self.segs.partition_point(|x| x.lo <= s.lo);
        self.segs.insert(i, s);
    }

    /// The segment starting at `lo` goes; false when there is none.
    pub fn remove(&mut self, lo: u64) -> bool {
        match self.segs.binary_search_by_key(&lo, |s| s.lo) {
            Ok(i) => {
                self.segs.remove(i);
                true
            }
            Err(_) => false,
        }
    }

    /// Exports direct placed segments (walking `self.segs`, split around `holes`), resolves
    /// already-placed pieces of virtual-pool runs `(v_lo, v_hi, p_lo)`, and merges both sorted
    /// lists linearly into `(out_lo, out_hi, out_bda)`.
    #[allow(clippy::too_many_arguments)]
    pub fn export_chunks(
        &self,
        holes: Option<&PnHoles>,
        v_lo: &[u64],
        v_hi: &[u64],
        p_lo: &[u64],
        out_lo: &mut [u64],
        out_hi: &mut [u64],
        out_bda: &mut [u64],
    ) -> PnChunksExport {
        let max = out_lo.len().min(out_hi.len()).min(out_bda.len());
        let n_segs = self.segs.len();
        let active_holes = holes.filter(|h| !h.is_empty());

        let nvr = v_lo.len().min(v_hi.len()).min(p_lo.len());
        let mut direct = Vec::new();
        let mut n_direct = 0;
        let mut direct_overflow = false;
        if max > 0 {
            // Without virtual runs the segment walk is already in output order.
            // Emit it directly and stop at the first *visible* piece that does not fit.
            let mut emit = |lo, hi, bda| {
                if n_direct == max {
                    return false;
                }
                if nvr == 0 {
                    out_lo[n_direct] = lo;
                    out_hi[n_direct] = hi;
                    out_bda[n_direct] = bda;
                } else {
                    direct.push((lo, hi, bda));
                }
                n_direct += 1;
                true
            };
            'segments: for s in &self.segs {
                if s.bda == 0 {
                    continue;
                }
                match active_holes {
                    Some(h) if h.over(s.lo, s.hi) => {
                        let mut at = s.lo;
                        while let Some(p) = h.next_piece(s.hi, &mut at) {
                            if !emit(p.lo, p.hi, s.bda.wrapping_add(p.lo - s.lo)) {
                                direct_overflow = true;
                                break 'segments;
                            }
                        }
                    }
                    _ => {
                        if !emit(s.lo, s.hi, s.bda) {
                            direct_overflow = true;
                            break;
                        }
                    }
                }
            }
        }

        let mut virt: Vec<(u64, u64, u64)> = Vec::new();
        let mut virt_bytes = 0u64;
        let mut virt_overflow = false;
        if max > 0 && nvr > 0 {
            for j in 0..nvr {
                let (mut cur_v, end_v, mut cur_p) = (v_lo[j], v_hi[j], p_lo[j]);
                while cur_v < end_v {
                    if virt.len() >= max {
                        virt_overflow = true;
                        break;
                    }
                    let idx = self.segs.partition_point(|s| s.lo <= cur_p);
                    let si = idx.checked_sub(1);
                    let hit = si.filter(|&k| cur_p < self.segs[k].hi && self.segs[k].bda != 0);
                    let Some(k) = hit else {
                        let mut nxt = idx;
                        while nxt < self.segs.len() && self.segs[nxt].bda == 0 {
                            nxt += 1;
                        }
                        let Some(limit) = cur_p.checked_add(end_v - cur_v) else {
                            break;
                        };
                        if nxt >= self.segs.len() || self.segs[nxt].lo >= limit {
                            break;
                        }
                        let skip = self.segs[nxt].lo - cur_p;
                        cur_v += skip;
                        cur_p += skip;
                        continue;
                    };
                    let s = self.segs[k];
                    let take = (s.hi - cur_p).min(end_v - cur_v);
                    match active_holes {
                        Some(h) if h.over(cur_p, cur_p + take) => {
                            let mut at = cur_p;
                            while let Some(p) = h.next_piece(cur_p + take, &mut at) {
                                if virt.len() >= max {
                                    virt_overflow = true;
                                    break;
                                }
                                let va = cur_v + (p.lo - cur_p);
                                let ve = cur_v + (p.hi - cur_p);
                                virt.push((va, ve, s.bda.wrapping_add(p.lo - s.lo)));
                                virt_bytes = virt_bytes.saturating_add(ve - va);
                            }
                        }
                        _ => {
                            virt.push((cur_v, cur_v + take, s.bda.wrapping_add(cur_p - s.lo)));
                            virt_bytes = virt_bytes.saturating_add(take);
                        }
                    }
                    cur_v += take;
                    cur_p += take;
                }
            }
        }

        let n_virt = virt.len();
        let n_out = if nvr > 0 {
            merge_chunks(&direct, &virt, out_lo, out_hi, out_bda, max)
        } else {
            n_direct
        };
        let truncated = direct_overflow
            || virt_overflow
            || (max > 0 && n_out == max && n_out < n_direct.saturating_add(n_virt));
        PnChunksExport {
            n_out: n_out as i32,
            n_direct: n_direct as i32,
            n_virt: n_virt as i32,
            n_segs: n_segs as i32,
            virt_bytes,
            truncated,
        }
    }

    /// The segment and the part of it without holes that holds `a` (`vka_mem.c` `lookup`).
    pub fn lookup(&self, a: u64) -> Option<(Segment, PnMemRange)> {
        self.lookup_with(&self.holes, a)
    }

    /// The buffer, offset and device address of guest `[addr, addr + len)` when it lies in one
    /// segment and no hole (`vka_addr`).
    pub fn resolve(&self, addr: u64, len: u64) -> Option<Resolved> {
        let (s, part) = self.lookup(addr)?;
        if addr.checked_add(len)? > part.hi {
            return None;
        }
        let off = addr - s.lo;
        Some(Resolved {
            buf: s.buf,
            off,
            bda: if s.bda != 0 {
                s.bda.wrapping_add(off)
            } else {
                0
            },
        })
    }

    /// How much of `[addr, addr + len)` lies in one segment's part without holes from `addr`, and
    /// where (`vka_addr_run`); 0 when `addr` is not placed.
    pub fn resolve_run(&self, addr: u64, len: u64) -> (u64, Resolved) {
        match self.lookup(addr) {
            Some((s, part)) => {
                let off = addr - s.lo;
                (
                    (part.hi - addr).min(len),
                    Resolved {
                        buf: s.buf,
                        off,
                        bda: if s.bda != 0 {
                            s.bda.wrapping_add(off)
                        } else {
                            0
                        },
                    },
                )
            }
            None => (0, Resolved::default()),
        }
    }
}

impl GuestMap {
    /// Every segment starting in `[lo, hi)` goes (the segments a join puts together).
    pub fn remove_run(&mut self, lo: u64, hi: u64) -> usize {
        let i = self.segs.partition_point(|s| s.lo < lo);
        let j = self.segs.partition_point(|s| s.lo < hi);
        self.segs.drain(i..j).count()
    }

    /// `lookup` with the holes of `holes` instead of the map's own (the C table's holes).
    pub fn lookup_with(&self, holes: &PnHoles, a: u64) -> Option<(Segment, PnMemRange)> {
        match self.lookup_found(holes, a) {
            Found::Part(s, part) => Some((s, part)),
            _ => None,
        }
    }

    /// What holds `a`, holes from `holes`: a part, a hole, or the gap between two segments.
    pub fn lookup_found(&self, holes: &PnHoles, a: u64) -> Found {
        let i = self.segs.partition_point(|s| s.lo <= a);
        if let Some(s) = i.checked_sub(1).map(|k| self.segs[k]).filter(|s| a < s.hi) {
            if holes.is_empty() {
                return Found::Part(s, PnMemRange { lo: s.lo, hi: s.hi });
            }
            return holes
                .piece(s.lo, s.hi, a)
                .map_or(Found::Hole, |p| Found::Part(s, p));
        }
        Found::Gap(PnMemRange {
            lo: i.checked_sub(1).map_or(0, |k| self.segs[k].hi),
            hi: self.segs.get(i).map_or(u64::MAX, |n| n.lo),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::merge_chunks;

    #[test]
    fn merged_chunks_are_sorted_and_disjoint() {
        let a = [
            (0x1000, 0x2000, 0x10_1000),
            (0x4000, 0x6000, 0x10_4000),
            (0x9000, 0xb000, 0x10_9000),
        ];
        let b = [
            (0x2000, 0x3000, 0x20_2000),
            (0x5000, 0x7000, 0x20_5000),
            (0xc000, 0xe000, 0x20_c000),
        ];
        let (mut lo, mut hi, mut bda) = ([0; 16], [0; 16], [0; 16]);
        assert_eq!(merge_chunks(&a, &b, &mut lo, &mut hi, &mut bda, 16), 6);
        assert_eq!(lo[..6], [0x1000, 0x2000, 0x4000, 0x6000, 0x9000, 0xc000]);
        assert_eq!(hi[..6], [0x2000, 0x3000, 0x6000, 0x7000, 0xb000, 0xe000]);
        // What of the second table's chunk is past the first's keeps its own address.
        assert_eq!(bda[3], 0x20_6000);
        assert_eq!(merge_chunks(&a, &b, &mut lo, &mut hi, &mut bda, 2), 2);
    }
}
