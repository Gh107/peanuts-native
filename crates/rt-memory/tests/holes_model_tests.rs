// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The model vka_mem.c's give-backs, placements, joins and pool finalizes run over the hole table
// (formerly engine/host/tests/t_android_holes.c): segments as the placed table holds them, with
// the pools that reference them, and per page what the GPU sees of the CPU's pages, checked page
// by page after every step. A segment a give-back covers whole, or whose every byte has been
// given back, stays (all holes) until the pools that reference it are finalized.

use rt_memory::guest::{PnHoles, PnMemRange, ReleasePlan};

const PG: u64 = 4096;
const NPG: usize = 512;
const BASE: u64 = 0x40_0000_0000;

fn pa(p: usize) -> u64 {
    BASE + p as u64 * PG
}

fn pg(a: u64) -> usize {
    ((a - BASE) / PG) as usize
}

#[derive(Clone, Copy, Debug)]
struct Seg {
    lo: u64,
    hi: u64,
    refs: i32,
}

/// The pages: 0 no segment, 1 placed, 2 a hole.
struct Model {
    s: Vec<Seg>,
    h: PnHoles,
    want: [u8; NPG],
    allocs: i32,
}

impl Model {
    fn new() -> Self {
        Model {
            s: Vec::new(),
            h: PnHoles::default(),
            want: [0; NPG],
            allocs: 0,
        }
    }

    /// A new segment over pages `[p0, p1)` (the caller picked a free range).
    fn place(&mut self, p0: usize, p1: usize) {
        let i = self.s.partition_point(|x| x.lo < pa(p0));
        self.s.insert(
            i,
            Seg {
                lo: pa(p0),
                hi: pa(p1),
                refs: 1,
            },
        );
        self.allocs += 1;
        self.want[p0..p1].fill(1);
    }

    /// The segment's last reference went: unplaced, and its holes with it.
    fn unplace(&mut self, k: usize) {
        let s = self.s.remove(k);
        self.want[pg(s.lo)..pg(s.hi)].fill(0);
        self.h.cut(s.lo, s.hi);
        self.allocs -= 1;
    }

    /// `vka_mem_release`: every segment the range touches keeps it as a hole.
    fn release(&mut self, lo: u64, hi: u64) {
        for k in 0..self.s.len() {
            let s = self.s[k];
            match self.h.release_plan(s.lo, s.hi, lo, hi, true) {
                ReleasePlan::Hole(c) => self.want[pg(c.lo)..pg(c.hi)].fill(2),
                ReleasePlan::Go => panic!("release {lo:#x}: the segment would go"),
                ReleasePlan::None => {}
            }
        }
    }

    fn drop_ref(&mut self, k: usize) {
        self.s[k].refs -= 1;
        if self.s[k].refs <= 0 {
            self.unplace(k);
        }
    }

    /// `compact`: the segment's map made whole.
    fn heal(&mut self, k: usize) {
        let s = self.s[k];
        self.h.cut(s.lo, s.hi);
        self.want[pg(s.lo)..pg(s.hi)].fill(1);
    }

    /// The join's coalescing: segments end to end become one, and the holes in them end.
    fn join_all(&mut self) {
        let mut k = 0;
        while k + 1 < self.s.len() {
            if self.s[k].hi != self.s[k + 1].lo {
                k += 1;
                continue;
            }
            let next = self.s.remove(k + 1);
            self.s[k].hi = next.hi;
            self.s[k].refs += next.refs;
            self.allocs -= 1;
            let s = self.s[k];
            self.h.cut(s.lo, s.hi);
            self.want[pg(s.lo)..pg(s.hi)].fill(1);
        }
    }

    /// `lookup`: the part of a's segment that holds a and no hole.
    fn lookup(&self, a: u64) -> Option<PnMemRange> {
        let s = self.s.iter().find(|s| s.lo <= a && a < s.hi)?;
        self.h.piece(s.lo, s.hi, a)
    }

    fn seg_at(&self, lo: u64) -> Option<usize> {
        self.s.iter().position(|s| s.lo == lo)
    }

    fn placed_all(&self, lo: u64, hi: u64) -> bool {
        (lo..hi)
            .step_by(PG as usize)
            .all(|x| self.lookup(x).is_some())
    }

    fn placed_none(&self, lo: u64, hi: u64) -> bool {
        (lo..hi)
            .step_by(PG as usize)
            .all(|x| self.lookup(x).is_none())
    }

    fn verify(&self, what: &str, step: usize) {
        let r = self.h.ranges();
        assert!(
            r.iter().all(|x| x.hi > x.lo) && r.windows(2).all(|w| w[1].lo > w[0].hi),
            "{what} {step}: the table is not sorted and apart"
        );
        let mut hb = 0;
        for p in 0..NPG {
            let got = self.lookup(pa(p));
            assert_eq!(
                got.is_some(),
                self.want[p] == 1,
                "{what} {step}: page {p} placed, the model says {}",
                self.want[p]
            );
            if let Some(part) = got {
                assert!(
                    part.lo <= pa(p) && pa(p) < part.hi,
                    "{what} {step}: page {p} outside its part"
                );
                assert!(
                    (part.lo..part.hi)
                        .step_by(PG as usize)
                        .all(|a| self.want[pg(a)] == 1),
                    "{what} {step}: the part of page {p} holds a page that is not placed"
                );
            }
            if self.want[p] == 2 {
                hb += PG;
            }
            assert_eq!(
                self.h.over(pa(p), pa(p) + PG),
                self.want[p] == 2,
                "{what} {step}: page {p} hole"
            );
        }
        assert_eq!(self.h.bytes(), hb, "{what} {step}: bytes of holes");
        for (k, s) in self.s.iter().enumerate() {
            let parts = self.h.pieces(s.lo, s.hi);
            let n: u64 = parts.iter().map(|x| x.hi - x.lo).sum();
            assert!(
                parts.iter().all(|x| x.lo < x.hi) && parts.windows(2).all(|w| w[1].lo > w[0].hi),
                "{what} {step}: the parts of segment {k} are not in order, apart and not empty"
            );
            assert!(
                parts.iter().all(|x| x.lo >= s.lo
                    && x.hi <= s.hi
                    && (x.lo..x.hi)
                        .step_by(PG as usize)
                        .all(|a| self.want[pg(a)] == 1)),
                "{what} {step}: a part holds a page that is not placed"
            );
            let want = (s.lo..s.hi)
                .step_by(PG as usize)
                .filter(|&a| self.want[pg(a)] == 1)
                .count() as u64
                * PG;
            assert_eq!(n, want, "{what} {step}: the parts of segment {k}");
            assert!(
                s.refs > 0,
                "{what} {step}: segment {k} is still there with no pool referencing it"
            );
        }
    }
}

/// A pool: the segments it references, by start (`seglist`).
struct Pool {
    lo: u64,
    hi: u64,
    segs: Vec<u64>,
}

impl Pool {
    fn new(lo: usize, hi: usize) -> Self {
        Pool {
            lo: pa(lo),
            hi: pa(hi),
            segs: Vec::new(),
        }
    }
}

/// The pool's range placed: references on the segments there (a hole in one is placed again), a
/// segment over each gap.
fn cover(m: &mut Model, p: &mut Pool) {
    let mut a = p.lo;
    while a < p.hi {
        if let Some(k) = m.s.iter().position(|s| s.lo <= a && a < s.hi) {
            let s = m.s[k];
            if m.h.over(a, p.hi.min(s.hi)) {
                m.heal(k);
            }
            if !p.segs.contains(&s.lo) {
                m.s[k].refs += 1;
                p.segs.push(s.lo);
            }
            a = s.hi;
            continue;
        }
        let e =
            m.s.iter()
                .map(|s| s.lo)
                .filter(|&lo| lo > a && lo < p.hi)
                .min()
                .unwrap_or(p.hi);
        m.place(pg(a), pg(e));
        p.segs.push(a);
        a = e;
    }
}

/// A reference dropped on the segment at each start the pool lists.
fn finalize(m: &mut Model, p: &mut Pool) {
    for lo in std::mem::take(&mut p.segs) {
        if let Some(k) = m.seg_at(lo) {
            m.drop_ref(k);
        }
    }
}

#[test]
fn by_hand_three_segments_and_a_give_back_across_them() {
    let mut m = Model::new();
    m.place(10, 20);
    m.place(30, 40);
    m.place(40, 50);
    m.verify("hand", 0);
    m.release(pa(15), pa(45));
    m.verify("hand", 1);
    assert!(
        m.s.len() == 3 && m.h.covers(pa(30), pa(40)),
        "the segment covered whole stays, all holes"
    );
    assert_eq!(
        m.lookup(pa(12)),
        Some(PnMemRange {
            lo: pa(10),
            hi: pa(15)
        }),
        "the first segment's part before the hole"
    );
    assert_eq!(
        m.lookup(pa(47)),
        Some(PnMemRange {
            lo: pa(45),
            hi: pa(50)
        }),
        "the third segment's part after the hole"
    );
    assert!(
        m.lookup(pa(17)).is_none() && m.lookup(pa(35)).is_none() && m.lookup(pa(42)).is_none(),
        "nothing given back is placed"
    );
    m.release(pa(10), pa(15));
    m.verify("hand", 2);
    assert!(
        m.s.len() == 3 && m.h.covers(pa(10), pa(20)),
        "a segment whose every byte was given back stays while it is referenced"
    );
    m.drop_ref(0);
    m.drop_ref(0);
    m.verify("hand", 2);
    assert!(
        m.s.len() == 1 && m.s[0].lo == pa(40) && m.allocs == 1,
        "their pools finalized: both go"
    );
    m.release(pa(47), pa(48));
    m.verify("hand", 3);
    assert_eq!(
        m.lookup(pa(46)),
        Some(PnMemRange {
            lo: pa(45),
            hi: pa(47)
        }),
        "the part between two holes"
    );
    assert_eq!(
        m.lookup(pa(49)),
        Some(PnMemRange {
            lo: pa(48),
            hi: pa(50)
        }),
        "the part after the second hole"
    );
    m.heal(0);
    m.verify("hand", 4);
    assert!(
        m.lookup(pa(42))
            == Some(PnMemRange {
                lo: pa(40),
                hi: pa(50)
            })
            && m.h.is_empty(),
        "placed again: one part, no hole left"
    );
    m.release(pa(0), pa(NPG));
    m.verify("hand", 5);
    assert!(
        m.s.len() == 1 && m.h.len() == 1,
        "everything given back: the segment stays, all holes"
    );
    m.drop_ref(0);
    m.verify("hand", 6);
    assert!(
        m.s.is_empty() && m.h.is_empty() && m.allocs == 0,
        "its pool finalized: nothing left"
    );
}

#[test]
fn at_random_placements_give_backs_placing_again_finalizes_and_joins() {
    let mut m = Model::new();
    let mut seed = 12345u32;
    let mut rnd = |n: u32| {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        (seed >> 8) % n
    };
    for step in 0..20000 {
        let op = rnd(100);
        if op < 30 && m.s.len() < 63 {
            let (p0, len) = (rnd(NPG as u32) as usize, 1 + rnd(48) as usize);
            let mut p1 = p0;
            while p1 < NPG && p1 - p0 < len && m.want[p1] == 0 {
                p1 += 1;
            }
            if p1 > p0 {
                m.place(p0, p1);
            }
        } else if op < 75 {
            let p0 = rnd(NPG as u32) as usize;
            let len = 1 + if rnd(4) != 0 { rnd(8) } else { rnd(200) } as usize;
            m.release(pa(p0), pa((p0 + len).min(NPG)));
        } else if op < 90 && !m.s.is_empty() {
            let k = rnd(m.s.len() as u32) as usize;
            m.heal(k);
        } else if op < 95 && !m.s.is_empty() {
            let k = rnd(m.s.len() as u32) as usize;
            m.drop_ref(k);
        } else if op >= 95 {
            m.join_all();
        }
        m.verify("random", step);
    }
    while !m.s.is_empty() {
        m.s[0].refs = 1;
        m.drop_ref(0);
    }
    m.verify("random end", 0);
    assert!(
        m.allocs == 0 && m.h.is_empty(),
        "every segment finalized: {} allocations, {} holes left",
        m.allocs,
        m.h.len()
    );
}

// Xenoblade Chronicles X: pools of 0x2000, 0x3000 and 0x5000 in a 0x30000 block the game maps with
// MapPhysicalMemory; its main thread unmaps the block while another thread finalizes the pools, in
// either order.
#[test]
fn pools_given_back_and_finalized_in_either_order() {
    // Release, then finalize: the segments stay (all holes) until each pool's own finalize
    let mut m = Model::new();
    let (mut a, mut b, mut c) = (
        Pool::new(100, 102),
        Pool::new(102, 105),
        Pool::new(105, 110),
    );
    cover(&mut m, &mut a);
    cover(&mut m, &mut b);
    cover(&mut m, &mut c);
    m.verify("pools", 0);
    assert!(
        m.s.len() == 3 && m.allocs == 3 && m.placed_all(pa(100), pa(110)),
        "three pools, three segments, all placed"
    );
    m.release(pa(96), pa(144));
    m.verify("pools", 1);
    assert!(
        m.s.len() == 3 && m.allocs == 3 && m.placed_none(pa(96), pa(144)),
        "given back under live pools: the segments stay, nothing placed"
    );
    finalize(&mut m, &mut b);
    m.verify("pools", 2);
    assert!(
        m.s.len() == 2
            && m.seg_at(pa(102)).is_none()
            && m.seg_at(pa(100)).is_some()
            && m.seg_at(pa(105)).is_some(),
        "b's finalize gives back b's segment, and only it"
    );
    finalize(&mut m, &mut a);
    finalize(&mut m, &mut c);
    m.verify("pools", 3);
    assert!(
        m.s.is_empty() && m.allocs == 0 && m.h.is_empty(),
        "every pool finalized: nothing left"
    );

    // Finalize, then release: the segment went with its pool, the release finds nothing
    let mut m = Model::new();
    let mut a = Pool::new(100, 103);
    cover(&mut m, &mut a);
    finalize(&mut m, &mut a);
    m.verify("pools", 4);
    assert!(
        m.s.is_empty() && m.allocs == 0,
        "finalized first: the segment went"
    );
    m.release(pa(96), pa(144));
    m.verify("pools", 5);
    assert!(
        m.s.is_empty() && m.h.is_empty() && m.allocs == 0,
        "the release after it: nothing to do"
    );

    // One release over two pools, each segment covered whole, then finalized in the other order
    let mut m = Model::new();
    let (mut a, mut b) = (Pool::new(200, 203), Pool::new(210, 215));
    cover(&mut m, &mut a);
    cover(&mut m, &mut b);
    m.release(pa(200), pa(215));
    m.verify("pools", 6);
    assert!(
        m.s.len() == 2 && m.h.covers(pa(200), pa(203)) && m.h.covers(pa(210), pa(215)),
        "both segments stay, all holes"
    );
    finalize(&mut m, &mut b);
    finalize(&mut m, &mut a);
    m.verify("pools", 7);
    assert!(
        m.s.is_empty() && m.allocs == 0 && m.h.is_empty(),
        "both finalized: nothing left"
    );

    // A new pool at the same address after the release, before the old pool's finalize: the old
    // finalize must not drop the new pool's segment
    let mut m = Model::new();
    let (mut a, mut b) = (Pool::new(300, 305), Pool::new(300, 305));
    cover(&mut m, &mut a);
    m.release(pa(300), pa(305));
    m.verify("pools", 8);
    cover(&mut m, &mut b);
    m.verify("pools", 9);
    assert!(
        m.s.len() == 1 && m.s[0].refs == 2 && m.placed_all(pa(300), pa(305)),
        "the new pool references the same segment, placed again"
    );
    finalize(&mut m, &mut a);
    m.verify("pools", 10);
    assert!(
        m.s.len() == 1 && m.s[0].refs == 1 && m.placed_all(pa(300), pa(305)) && m.allocs == 1,
        "the old finalize leaves the new pool's memory placed"
    );
    finalize(&mut m, &mut b);
    m.verify("pools", 11);
    assert!(
        m.s.is_empty() && m.allocs == 0 && m.h.is_empty(),
        "the new pool finalized: nothing left"
    );

    // A joined segment over two pools, given back whole: it goes only with the second finalize
    let mut m = Model::new();
    let (mut a, mut b) = (Pool::new(400, 402), Pool::new(402, 404));
    cover(&mut m, &mut a);
    cover(&mut m, &mut b);
    m.join_all();
    a.segs = vec![pa(400)];
    b.segs = vec![pa(400)];
    assert!(
        m.s.len() == 1 && m.s[0].refs == 2,
        "joined: one segment, two references"
    );
    m.release(pa(400), pa(404));
    finalize(&mut m, &mut a);
    m.verify("pools", 12);
    assert!(
        m.s.len() == 1 && m.allocs == 1,
        "the first finalize leaves the joined segment to the second pool"
    );
    finalize(&mut m, &mut b);
    m.verify("pools", 13);
    assert!(
        m.s.is_empty() && m.allocs == 0 && m.h.is_empty(),
        "the second finalize gives it back"
    );
}
