// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The guest map: the hole table's cases (ranges joined and cut, give-backs, the Pokemon Brilliant
// Diamond log cases), and the lookups against a plain page map over random placements, give-backs
// and cuts.

use rt_memory::guest::{
    GuestMap, PnHoles, PnMemRange, ReleasePlan, Resolved, Segment, release_part,
};
use rt_memory::{PnChunksExport, pn_mem_gs_export_chunks, pn_mem_gs_insert, pn_mem_gs_remove_run};

fn sane(h: &PnHoles) -> bool {
    h.ranges().iter().all(|r| r.hi > r.lo) && h.ranges().windows(2).all(|w| w[1].lo > w[0].hi)
}

#[test]
fn ranges_that_overlap_or_touch_are_one_and_cuts_split_them() {
    let mut t = PnHoles::default();
    t.add(100, 200);
    t.add(300, 400);
    assert_eq!(t.len(), 2, "two ranges apart");
    t.add(200, 300);
    assert_eq!(
        t.ranges(),
        &[PnMemRange { lo: 100, hi: 400 }],
        "the range between them joins all three"
    );
    t.add(50, 60);
    t.add(500, 600);
    assert!(t.len() == 3 && sane(&t), "one before, one after");
    t.add(0, 1000);
    assert_eq!(
        t.ranges(),
        &[PnMemRange { lo: 0, hi: 1000 }],
        "one over all"
    );
    t.add(10, 10);
    assert_eq!(t.len(), 1, "an empty range changes nothing");
    t.cut(400, 500);
    assert_eq!(
        t.ranges(),
        &[
            PnMemRange { lo: 0, hi: 400 },
            PnMemRange { lo: 500, hi: 1000 }
        ],
        "a cut in the middle makes two"
    );
    t.cut(0, 100);
    t.cut(900, 2000);
    assert_eq!(
        t.ranges(),
        &[
            PnMemRange { lo: 100, hi: 400 },
            PnMemRange { lo: 500, hi: 900 }
        ],
        "cuts at the ends"
    );
    t.cut(350, 550);
    assert_eq!(
        t.ranges(),
        &[
            PnMemRange { lo: 100, hi: 350 },
            PnMemRange { lo: 550, hi: 900 }
        ],
        "a cut across two"
    );
    t.cut(0, 2000);
    assert!(t.is_empty(), "a cut over all");
}

#[test]
fn a_give_back_and_a_segment() {
    assert!(
        release_part(1000, 2000, 0, 500).is_none()
            && release_part(1000, 2000, 2000, 3000).is_none(),
        "beside the segment"
    );
    assert_eq!(
        release_part(1000, 2000, 0, 3000),
        Some(PnMemRange { lo: 1000, hi: 2000 }),
        "over all of it"
    );
    assert_eq!(
        release_part(1000, 2000, 0, 1500),
        Some(PnMemRange { lo: 1000, hi: 1500 }),
        "its start"
    );
    assert_eq!(
        release_part(1000, 2000, 1800, 3000),
        Some(PnMemRange { lo: 1800, hi: 2000 }),
        "its end"
    );
    assert_eq!(
        release_part(1000, 2000, 1200, 1300),
        Some(PnMemRange { lo: 1200, hi: 1300 }),
        "its middle"
    );
    let mut t = PnHoles::default();
    assert_eq!(t.release_plan(1000, 2000, 0, 3000, false), ReleasePlan::Go);
    assert!(t.is_empty(), "part off: the segment goes, no hole");
    assert_eq!(
        t.release_plan(1000, 2000, 0, 3000, true),
        ReleasePlan::Hole(PnMemRange { lo: 1000, hi: 2000 })
    );
    assert!(t.covers(1000, 2000), "part on: a hole over all of it");
    assert_eq!(
        t.release_plan(1000, 2000, 2000, 3000, true),
        ReleasePlan::None,
        "beside it: nothing"
    );
}

#[test]
fn the_three_give_backs_of_the_pokemon_brilliant_diamond_log() {
    // (segment start, size, range given back, its size, an address the replay then missed)
    let cases = [
        (
            0x405dd14000u64,
            0x2000000u64,
            0x405ed40000u64,
            0x40000u64,
            0x405dd14000u64,
        ),
        (0x406968d000, 0xd000000, 0x4069900000, 0x40000, 0x406af05c00),
        (
            0x4059612000,
            0x2000000,
            0x4054300000,
            0x6300000,
            0x405ac92000,
        ),
    ];
    for (i, (slo, ssz, lo, sz, probe)) in cases.into_iter().enumerate() {
        let shi = slo + ssz;
        let c = release_part(slo, shi, lo, lo + sz).unwrap();
        assert!(
            c != PnMemRange { lo: slo, hi: shi },
            "case {i}: part of the segment"
        );
        let mut t = PnHoles::default();
        t.add(c.lo, c.hi);
        assert!(!t.covers(slo, shi), "case {i}: a hole, the segment stays");
        let p = t.piece(slo, shi, probe).unwrap();
        assert!(
            p.lo <= probe && probe < p.hi,
            "case {i}: {probe:#x} stays placed"
        );
        assert!(
            t.piece(slo, shi, c.lo).is_none() && t.piece(slo, shi, c.hi - 1).is_none(),
            "case {i}: the range given back is not placed"
        );
        if c.lo > slo {
            assert_eq!(
                t.piece(slo, shi, c.lo - 1),
                Some(PnMemRange { lo: slo, hi: c.lo }),
                "case {i}: the part before the hole"
            );
        }
        if c.hi < shi {
            assert_eq!(
                t.piece(slo, shi, c.hi),
                Some(PnMemRange { lo: c.hi, hi: shi }),
                "case {i}: the part after the hole"
            );
        }
        t.cut(slo, shi);
        assert!(
            t.is_empty() && t.piece(slo, shi, c.lo) == Some(PnMemRange { lo: slo, hi: shi }),
            "case {i}: placed again, the whole segment"
        );
    }
}

#[test]
fn lookups_hold_offsets_to_the_segment_and_end_at_holes() {
    let mut m = GuestMap::default();
    m.insert(Segment {
        lo: 0x1000,
        hi: 0x9000,
        buf: 7,
        bda: 0x10_0000,
        ..Default::default()
    });
    m.insert(Segment {
        lo: 0x10000,
        hi: 0x12000,
        buf: 8,
        bda: 0,
        ..Default::default()
    });
    assert_eq!(
        m.resolve(0x2000, 0x100),
        Some(Resolved {
            buf: 7,
            off: 0x1000,
            bda: 0x10_1000
        })
    );
    assert_eq!(
        m.resolve(0x8f00, 0x100),
        Some(Resolved {
            buf: 7,
            off: 0x7f00,
            bda: 0x10_7f00
        }),
        "to the segment's end"
    );
    assert!(m.resolve(0x8f00, 0x101).is_none(), "past it");
    assert!(
        m.resolve(0x9000, 1).is_none() && m.resolve(0x800, 1).is_none(),
        "in no segment"
    );
    assert_eq!(
        m.resolve(0x10010, 4),
        Some(Resolved {
            buf: 8,
            off: 0x10,
            bda: 0
        }),
        "no device address"
    );
    m.holes.add(0x4000, 0x5000);
    assert!(m.resolve(0x4800, 4).is_none(), "in the hole");
    assert!(
        m.resolve(0x3f00, 0x200).is_none(),
        "across the hole's start"
    );
    assert_eq!(
        m.resolve(0x5000, 0x10),
        Some(Resolved {
            buf: 7,
            off: 0x4000,
            bda: 0x10_4000
        }),
        "after it: the offset is still the segment's"
    );
    assert_eq!(
        m.resolve_run(0x3000, 0x8000).0,
        0x1000,
        "a run ends at the hole"
    );
    assert_eq!(m.resolve_run(0x4800, 4).0, 0, "a run from a hole is none");
    assert!(m.remove(0x1000) && !m.remove(0x1000));
    assert!(m.resolve(0x2000, 4).is_none());
}

#[test]
fn random_placements_give_backs_cuts_and_removals_against_a_page_map() {
    // A page model (holes_model_tests.rs has the one with pools): per page 0 no segment, 1 placed,
    // 2 a hole; segments come, are given back in part (holes) or whole (part off: the segment
    // goes), holes are cut (a map made whole), and segments go with their holes (unplace, then the
    // cut of holes_gone).
    const PG: u64 = 4096;
    const NPG: usize = 256;
    let mut seed = 12345u32;
    let mut rnd = |n: u32| {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        (seed >> 8) % n
    };
    for _round in 0..100 {
        let mut m = GuestMap::default();
        let mut page = [0u8; NPG];
        let mut next_buf = 1u64;
        let place = |m: &mut GuestMap, page: &mut [u8; NPG], lo: usize, hi: usize, buf: u64| {
            let bda = if buf % 2 == 0 { 0x1000_0000 * buf } else { 0 };
            m.insert(Segment {
                lo: lo as u64 * PG,
                hi: hi as u64 * PG,
                buf,
                bda,
                ..Default::default()
            });
            page[lo..hi].fill(1);
        };
        let mut p = 0usize;
        while p < NPG {
            p += rnd(8) as usize;
            let n = 1 + rnd(24) as usize;
            if p + n > NPG {
                break;
            }
            place(&mut m, &mut page, p, p + n, next_buf);
            next_buf += 1;
            p += n;
        }
        for step in 0..200 {
            let (a, b) = (rnd(NPG as u32) as usize, rnd(NPG as u32) as usize);
            let (lo, hi) = (a.min(b), a.max(b) + 1);
            match rnd(6) {
                0 => {
                    m.holes.cut(lo as u64 * PG, hi as u64 * PG);
                    for v in page.iter_mut().take(hi).skip(lo) {
                        if *v == 2 {
                            *v = 1;
                        }
                    }
                }
                1 => {
                    // a segment goes (its pool's last reference): its holes with it
                    if let Some(s) = m
                        .segments()
                        .get(rnd(m.segments().len().max(1) as u32) as usize)
                        .copied()
                    {
                        assert!(m.remove(s.lo));
                        m.holes.cut(s.lo, s.hi);
                        page[(s.lo / PG) as usize..(s.hi / PG) as usize].fill(0);
                    }
                }
                2 => {
                    // a new segment over a free run of pages
                    if let Some(f) = (lo..hi).find(|&x| page[x] == 0) {
                        let e = (f..hi).find(|&x| page[x] != 0).unwrap_or(hi);
                        place(&mut m, &mut page, f, e, next_buf);
                        next_buf += 1;
                    }
                }
                k => {
                    let part_on = k != 3;
                    for s in m.segments().to_vec() {
                        match m.holes.release_plan(
                            s.lo,
                            s.hi,
                            lo as u64 * PG,
                            hi as u64 * PG,
                            part_on,
                        ) {
                            ReleasePlan::Hole(c) => {
                                page[(c.lo / PG) as usize..(c.hi / PG) as usize].fill(2)
                            }
                            ReleasePlan::Go => {
                                assert!(m.remove(s.lo));
                                m.holes.cut(s.lo, s.hi);
                                page[(s.lo / PG) as usize..(s.hi / PG) as usize].fill(0);
                            }
                            ReleasePlan::None => {}
                        }
                    }
                }
            }
            assert!(
                sane(&m.holes),
                "step {step}: the holes are not sorted, disjoint and apart"
            );
            assert!(
                m.segments().windows(2).all(|w| w[0].hi <= w[1].lo),
                "step {step}: segments overlap"
            );
            let holes: u64 = page.iter().filter(|&&v| v == 2).count() as u64 * PG;
            assert_eq!(m.holes.bytes(), holes, "step {step}: the holes' bytes");
            for x in 0..NPG {
                let a = x as u64 * PG + 8;
                assert_eq!(
                    m.holes.over(x as u64 * PG, (x as u64 + 1) * PG),
                    page[x] == 2,
                    "step {step}: page {x} hole"
                );
                let got = m.resolve(a, 8);
                assert_eq!(
                    got.is_some(),
                    page[x] == 1,
                    "step {step}: page {x}: {}",
                    page[x]
                );
                if let Some(r) = got {
                    let s = *m.segments().iter().find(|s| s.lo <= a && a < s.hi).unwrap();
                    let want_bda = if s.bda != 0 { s.bda + (a - s.lo) } else { 0 };
                    assert_eq!(
                        r,
                        Resolved {
                            buf: s.buf,
                            off: a - s.lo,
                            bda: want_bda
                        },
                        "step {step}: page {x}"
                    );
                    let (run, rr) = m.resolve_run(a, u64::MAX);
                    assert_eq!(rr, r);
                    let end = (a + run).div_ceil(PG) as usize;
                    assert!(
                        (x..end).all(|y| page[y] == 1 && (y as u64 * PG) < s.hi),
                        "step {step}: page {x}: the run holds only placed pages of its segment"
                    );
                    assert!(
                        end as u64 * PG == s.hi || page[end] == 2,
                        "step {step}: page {x}: the run stops only at a hole or the segment's end"
                    );
                    assert_eq!(m.resolve_run(a, 4).0, 4, "a run no longer than asked");
                }
            }
            for s in m.segments() {
                let parts = m.holes.pieces(s.lo, s.hi);
                assert!(
                    parts.windows(2).all(|w| w[0].hi < w[1].lo)
                        && parts.iter().all(|r| r.lo < r.hi),
                    "step {step}: parts out of order"
                );
                let mut held = 0;
                for r in &parts {
                    assert!(
                        (r.lo / PG..r.hi / PG).all(|y| page[y as usize] == 1),
                        "step {step}: a part holds a page that is not placed"
                    );
                    held += r.hi - r.lo;
                }
                let want = (s.lo / PG..s.hi / PG)
                    .filter(|&y| page[y as usize] == 1)
                    .count() as u64
                    * PG;
                assert_eq!(held, want, "step {step}: the parts of segment {:#x}", s.lo);
            }
        }
    }
}

#[test]
fn two_holes_in_one_segment_and_a_hole_across_two_segments() {
    let mut m = GuestMap::default();
    m.insert(Segment {
        lo: 0,
        hi: 0x10000,
        buf: 1,
        bda: 0,
        ..Default::default()
    });
    m.insert(Segment {
        lo: 0x10000,
        hi: 0x20000,
        buf: 2,
        bda: 0,
        ..Default::default()
    });
    m.holes.add(0x2000, 0x3000);
    m.holes.add(0x6000, 0x7000);
    assert_eq!(
        m.holes.pieces(0, 0x10000),
        vec![
            PnMemRange { lo: 0, hi: 0x2000 },
            PnMemRange {
                lo: 0x3000,
                hi: 0x6000
            },
            PnMemRange {
                lo: 0x7000,
                hi: 0x10000
            }
        ]
    );
    assert_eq!(
        m.lookup(0x4000).map(|l| l.1),
        Some(PnMemRange {
            lo: 0x3000,
            hi: 0x6000
        }),
        "between the two holes"
    );
    m.holes.add(0xf000, 0x11000);
    assert_eq!(
        m.lookup(0x12000).map(|l| l.1),
        Some(PnMemRange {
            lo: 0x11000,
            hi: 0x20000
        }),
        "a hole across both, clipped to the second"
    );
    assert_eq!(
        m.lookup(0xe000).map(|l| l.1),
        Some(PnMemRange {
            lo: 0x7000,
            hi: 0xf000
        }),
        "and to the first"
    );
    assert!(
        m.resolve(0xff00, 0x200).is_none() && m.resolve(0x1ff00, 0x200).is_none(),
        "nothing across two segments or past the last"
    );
    assert_eq!(
        m.resolve(0x1000, 0).map(|r| r.off),
        Some(0x1000),
        "an empty range at a placed address"
    );
    let mut t = PnHoles::default();
    t.add(100, 200);
    t.cut(200, 300);
    assert_eq!(
        t.ranges(),
        &[PnMemRange { lo: 100, hi: 200 }],
        "a cut that starts where a hole ends leaves it"
    );
    assert_eq!(
        t.piece(200, 300, 250),
        Some(PnMemRange { lo: 200, hi: 300 }),
        "a hole that ends at the segment's start is outside it"
    );
    assert_eq!((t.find(99), t.find(100), t.find(200)), (0, 0, 1));
    assert!(t.covers(120, 180) && !t.covers(50, 150) && t.covers(150, 150));
}

#[test]
fn a_lookup_finds_a_part_a_hole_or_the_gap_around_it() {
    use rt_memory::guest::Found;
    let mut m = GuestMap::default();
    let a = Segment {
        lo: 0x1000,
        hi: 0x9000,
        buf: 7,
        bda: 0x10_0000,
        mem: 70,
        shadow: 0x5000_0000,
    };
    let b = Segment {
        lo: 0x9000,
        hi: 0xa000,
        buf: 8,
        mem: 80,
        ..Default::default()
    };
    let none = PnHoles::default();
    assert_eq!(
        m.lookup_found(&none, 0x2000),
        Found::Gap(PnMemRange {
            lo: 0,
            hi: u64::MAX
        }),
        "an empty map: the whole space is a gap"
    );
    m.insert(b);
    m.insert(a);
    let mut holes = PnHoles::default();
    holes.add(0x4000, 0x5000);
    assert_eq!(
        m.lookup_found(&none, 0x4800),
        Found::Part(
            a,
            PnMemRange {
                lo: 0x1000,
                hi: 0x9000
            }
        ),
        "no holes: the whole segment, with its memory and shadow map"
    );
    assert_eq!(
        m.lookup_found(&holes, 0x2000),
        Found::Part(
            a,
            PnMemRange {
                lo: 0x1000,
                hi: 0x4000
            }
        )
    );
    assert_eq!(
        m.lookup_found(&holes, 0x5000),
        Found::Part(
            a,
            PnMemRange {
                lo: 0x5000,
                hi: 0x9000
            }
        )
    );
    assert_eq!(
        m.lookup_found(&holes, 0x4800),
        Found::Hole,
        "an address in a hole"
    );
    assert_eq!(
        m.lookup_found(&holes, 0x9fff),
        Found::Part(
            b,
            PnMemRange {
                lo: 0x9000,
                hi: 0xa000
            }
        )
    );
    assert_eq!(
        m.lookup_found(&holes, 0x800),
        Found::Gap(PnMemRange { lo: 0, hi: 0x1000 }),
        "before the first"
    );
    assert_eq!(
        m.lookup_found(&holes, 0xa000),
        Found::Gap(PnMemRange {
            lo: 0xa000,
            hi: u64::MAX
        }),
        "past the last"
    );
    m.insert(Segment {
        lo: 0xc000,
        hi: 0xd000,
        ..Default::default()
    });
    assert_eq!(
        m.lookup_found(&holes, 0xb000),
        Found::Gap(PnMemRange {
            lo: 0xa000,
            hi: 0xc000
        }),
        "between two"
    );
    assert_eq!(m.lookup_with(&holes, 0x4800), None);
    assert_eq!(m.remove_run(0x1000, 0xa000), 2, "a join takes both out");
    assert_eq!(
        m.lookup_found(&holes, 0x2000),
        Found::Gap(PnMemRange { lo: 0, hi: 0xc000 })
    );
}

#[test]
fn a_run_removal_keeps_the_segment_starting_at_its_end() {
    let mut m = GuestMap::default();
    for (lo, hi) in [(0x1000, 0x2000), (0x2000, 0x3000), (0x3000, 0x4000)] {
        m.insert(Segment {
            lo,
            hi,
            buf: lo,
            bda: 0,
            ..Default::default()
        });
    }
    assert_eq!(m.remove_run(0x1000, 0x3000), 2);
    assert_eq!(
        m.segments().iter().map(|s| s.lo).collect::<Vec<_>>(),
        vec![0x3000]
    );
}

fn export_seg(lo: u64, hi: u64, bda: u64) -> Segment {
    Segment {
        lo,
        hi,
        buf: 1,
        bda,
        mem: 1,
        shadow: 0,
    }
}

#[test]
fn export_chunks_keeps_one_entry_per_segment_and_tracks_remove_run() {
    let mut m = GuestMap::default();
    m.insert(export_seg(0x10_0000, 0x10_2000, 0x80_0000));
    m.insert(export_seg(0x10_2000, 0x10_4000, 0x80_2000));
    m.insert(export_seg(0x18_0000, 0x18_1000, 0));
    m.insert(export_seg(0x20_0000, 0x20_1000, 0x90_0000));

    let (mut lo, mut hi, mut bda) = ([0u64; 8], [0u64; 8], [0u64; 8]);
    let info = m.export_chunks(None, &[], &[], &[], &mut lo, &mut hi, &mut bda);
    assert_eq!(info.n_out, 3);
    assert_eq!(info.n_direct, 3);
    assert_eq!(info.n_virt, 0);
    assert_eq!(info.n_segs, 4);
    assert!(!info.truncated);
    assert_eq!(&lo[..3], &[0x10_0000, 0x10_2000, 0x20_0000]);
    assert_eq!(&hi[..3], &[0x10_2000, 0x10_4000, 0x20_1000]);
    assert_eq!(&bda[..3], &[0x80_0000, 0x80_2000, 0x90_0000]);

    assert_eq!(m.remove_run(0x10_0000, 0x10_4000), 2);
    let info2 = m.export_chunks(None, &[], &[], &[], &mut lo, &mut hi, &mut bda);
    assert_eq!(info2.n_out, 1);
    assert_eq!(&lo[..1], &[0x20_0000]);
    assert_eq!(&hi[..1], &[0x20_1000]);
    assert_eq!(&bda[..1], &[0x90_0000]);
}

#[test]
fn export_chunks_exact_fit_counts_visible_pieces_only() {
    let mut m = GuestMap::default();
    m.insert(export_seg(100, 200, 1000));
    m.insert(export_seg(200, 300, 0));
    m.insert(export_seg(300, 400, 3000));
    let mut holes = PnHoles::default();
    holes.add(100, 125);
    holes.add(300, 400);
    let (mut lo, mut hi, mut bda) = ([0; 1], [0; 1], [0; 1]);
    // A virtual run pointing into a gap takes the merge path but adds no chunk.
    for runs in [0, 1] {
        let info = m.export_chunks(
            Some(&holes),
            &[500][..runs],
            &[600],
            &[600],
            &mut lo,
            &mut hi,
            &mut bda,
        );
        assert_eq!((info.n_direct, info.n_out, info.n_segs), (1, 1, 3));
        assert_eq!((lo, hi, bda), ([125], [200], [1025]));
        assert!(!info.truncated);
    }
    holes.cut(399, 400);
    let info = m.export_chunks(Some(&holes), &[], &[], &[], &mut lo, &mut hi, &mut bda);
    assert!(info.truncated);
    assert_eq!((lo, hi, bda), ([125], [200], [1025]));
}

#[test]
fn export_chunks_holes_split_direct_segments_and_adjust_bda() {
    let mut m = GuestMap::default();
    m.insert(export_seg(0x10_0000, 0x10_5000, 0x80_0000));
    let mut holes = PnHoles::default();
    holes.add(0x10_2000, 0x10_3000);

    let (mut lo, mut hi, mut bda) = ([0u64; 4], [0u64; 4], [0u64; 4]);
    let info = m.export_chunks(Some(&holes), &[], &[], &[], &mut lo, &mut hi, &mut bda);
    assert_eq!(info.n_out, 2);
    assert_eq!(&lo[..2], &[0x10_0000, 0x10_3000]);
    assert_eq!(&hi[..2], &[0x10_2000, 0x10_5000]);
    assert_eq!(&bda[..2], &[0x80_0000, 0x80_3000]);
}

#[test]
fn export_chunks_virtual_pool_runs_skip_gaps_split_holes_merge_and_truncate() {
    let mut m = GuestMap::default();
    m.insert(export_seg(0x10_0000, 0x10_4000, 0x80_0000));
    m.insert(export_seg(0x10_6000, 0x10_8000, 0x81_0000));
    let mut holes = PnHoles::default();
    holes.add(0x10_2000, 0x10_3000);

    let vlo = [0x05_0000];
    let vhi = [0x05_8000];
    let plo = [0x10_0000];

    let (mut lo, mut hi, mut bda) = ([0u64; 8], [0u64; 8], [0u64; 8]);
    let info = m.export_chunks(Some(&holes), &vlo, &vhi, &plo, &mut lo, &mut hi, &mut bda);
    assert_eq!(info.n_direct, 3);
    assert_eq!(info.n_virt, 3);
    assert_eq!(info.virt_bytes, 0x5000);
    assert_eq!(info.n_out, 6);
    assert!(!info.truncated);
    assert_eq!(
        &lo[..6],
        &[
            0x05_0000, 0x05_3000, 0x05_6000, 0x10_0000, 0x10_3000, 0x10_6000
        ]
    );
    assert_eq!(
        &bda[..6],
        &[
            0x80_0000, 0x80_3000, 0x81_0000, 0x80_0000, 0x80_3000, 0x81_0000
        ]
    );

    let (mut tlo, mut thi, mut tbda) = ([0u64; 2], [0u64; 2], [0u64; 2]);
    let tinfo = m.export_chunks(
        Some(&holes),
        &vlo,
        &vhi,
        &plo,
        &mut tlo,
        &mut thi,
        &mut tbda,
    );
    assert_eq!(tinfo.n_out, 2);
    assert!(tinfo.truncated);
}

#[test]
fn ffi_export_chunks_null_safety_and_roundtrip() {
    let mut info = PnChunksExport {
        n_out: 99,
        ..PnChunksExport::default()
    };
    let n = unsafe {
        pn_mem_gs_export_chunks(
            core::ptr::null(),
            core::ptr::null(),
            core::ptr::null(),
            core::ptr::null(),
            0,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0,
            &mut info,
        )
    };
    assert_eq!(n, 0);
    assert_eq!(info.n_out, 0);

    let base = 0x30_0000_0000u64;
    pn_mem_gs_insert(base, base + 0x2000, 7, 0x90_0000_0000, 7, 0);
    let (mut lo, mut hi, mut bda) = ([0u64; 4], [0u64; 4], [0u64; 4]);
    let n2 = unsafe {
        pn_mem_gs_export_chunks(
            core::ptr::null(),
            core::ptr::null(),
            core::ptr::null(),
            core::ptr::null(),
            0,
            lo.as_mut_ptr(),
            hi.as_mut_ptr(),
            bda.as_mut_ptr(),
            4,
            &mut info,
        )
    };
    assert!(n2 >= 1);
    assert!((0..n2 as usize).any(|i| lo[i] == base && hi[i] == base + 0x2000));
    assert!(pn_mem_gs_remove_run(base, base + 0x2000, 1));
}
