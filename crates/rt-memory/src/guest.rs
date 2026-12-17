// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Guest memory as the GPU sees it: the placed segments (`vka_mem.c`'s table: guest ranges whose
//! pages are Vulkan memory, each with its buffer and device address) and the holes in them (ranges
//! whose CPU pages the host took back, `vka_holes.h`), and the answer to "which buffer, at which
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
/// at device address `bda` (0 when it has none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    pub lo: u64,
    pub hi: u64,
    pub buf: u64,
    pub bda: u64,
}

/// Where a guest range is for the GPU (`vka_addr`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    pub buf: u64,
    pub off: u64,
    /// The range's device address, 0 when the segment has none.
    pub bda: u64,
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

    /// The last segment starting at or below `a`.
    fn find(&self, a: u64) -> Option<usize> {
        self.segs.partition_point(|s| s.lo <= a).checked_sub(1)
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

    /// `lookup` with the holes of `holes` instead of the map's own (the C table's holes, while
    /// the segments are followed here).
    pub fn lookup_with(&self, holes: &PnHoles, a: u64) -> Option<(Segment, PnMemRange)> {
        let s = self.segs[self.find(a)?];
        if a >= s.hi {
            return None;
        }
        let part = if holes.is_empty() {
            PnMemRange { lo: s.lo, hi: s.hi }
        } else {
            holes.piece(s.lo, s.hi, a)?
        };
        Some((s, part))
    }
}

/// What the guest map's shadow counted (`DM_VK_MEM_SHADOW`): lookups compared with the C table's
/// answer, and those that differ: C found a placed part and the map none (`missing`), the map
/// found one and C none (`extra`), or both found one but not the same part, buffer or device
/// address (`other`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuestShadowStats {
    pub checks: u64,
    pub missing: u64,
    pub extra: u64,
    pub other: u64,
    /// Segments followed now.
    pub segments: u64,
    /// Removals of a segment the shadow did not have (an event it missed).
    pub lost: u64,
}

impl GuestShadowStats {
    pub fn differences(&self) -> u64 {
        self.missing + self.extra + self.other + self.lost
    }
}

/// The C table's answer to a lookup: the part without holes that holds the address, its
/// segment's start, buffer and device address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CAnswer {
    pub part: PnMemRange,
    pub seg_lo: u64,
    pub buf: u64,
    pub seg_bda: u64,
}

/// The segments as the C table reports them, and the comparison of its lookups.
#[derive(Clone, Debug, Default)]
pub struct GuestShadow {
    pub map: GuestMap,
    pub stats: GuestShadowStats,
}

impl GuestShadow {
    pub fn insert(&mut self, s: Segment) {
        self.map.insert(s);
        self.stats.segments = self.map.segments().len() as u64;
    }

    pub fn remove(&mut self, lo: u64) {
        if !self.map.remove(lo) {
            self.stats.lost += 1;
        }
        self.stats.segments = self.map.segments().len() as u64;
    }

    /// The segments starting in `[lo, hi)` go; `want`: how many the C table took out.
    pub fn remove_run(&mut self, lo: u64, hi: u64, want: u64) {
        let n = self.map.remove_run(lo, hi) as u64;
        self.stats.lost += want.saturating_sub(n);
        self.stats.segments = self.map.segments().len() as u64;
    }

    /// Compares C's answer for address `a` with the map's (holes from `holes`).
    pub fn check(&mut self, holes: &PnHoles, a: u64, c: Option<CAnswer>) {
        self.stats.checks += 1;
        let mine = self.map.lookup_with(holes, a).map(|(s, part)| CAnswer {
            part,
            seg_lo: s.lo,
            buf: s.buf,
            seg_bda: s.bda,
        });
        match (c, mine) {
            (None, None) => {}
            (Some(_), None) => self.stats.missing += 1,
            (None, Some(_)) => self.stats.extra += 1,
            (Some(x), Some(y)) if x != y => self.stats.other += 1,
            _ => {}
        }
    }

    /// Forgets the counts (the switch went off); the segments stay followed.
    pub fn reset_stats(&mut self) {
        self.stats = GuestShadowStats {
            segments: self.stats.segments,
            ..Default::default()
        };
    }

    pub fn line(&self) -> String {
        let s = &self.stats;
        format!(
            "guest map (DM_VK_MEM_SHADOW): {} lookups compared with the placed table, {} differ ({} placed only there, {} only here, {} another part, buffer or address, {} removals of a segment it did not have), {} segments",
            s.checks,
            s.differences(),
            s.missing,
            s.extra,
            s.other,
            s.lost,
            s.segments
        )
    }
}
