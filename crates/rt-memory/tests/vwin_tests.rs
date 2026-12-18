// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Windows over a virtual pool (vwin.rs): which window a range uses, whether one may be made, how
// pieces merge, which sparse binds change and which copies a mirror needs.

use rt_memory::vwin::{
    PN_MEM_VW_GRAN, PN_MEM_VW_MAX, PN_MEM_VW_MIRROR, PN_MEM_VW_MIRROR_CAP, PN_MEM_VW_PIECES,
    PN_MEM_VW_SPARSE, PnVwBind, PnVwCopy, PnVwPiece, Refusal, Windows,
};

const MIB: u64 = 1 << 20;
const G: u64 = PN_MEM_VW_GRAN;

/// A piece of 4 MiB pool `k` (memory 100 + k, buffer 200 + k) at virtual `v`, `n` bytes from
/// `moff` into it.
fn piece(v: u64, n: u64, k: u64, moff: u64) -> PnVwPiece {
    PnVwPiece {
        v,
        n,
        mem: 100 + k,
        moff,
        msize: 4 * MIB,
        buf: 200 + k,
    }
}

#[test]
fn a_range_uses_the_window_that_holds_it_whole() {
    let mut t = Windows::default();
    assert_eq!(t.find(0x1000, 16), None);
    let w = t.add(0x4000_0000, 0x4000_0000 + 16 * MIB, PN_MEM_VW_SPARSE, 7);
    assert_eq!(t.find(0x4000_0000, 16 * MIB), Some(w));
    assert_eq!(t.find(0x4000_0000 + MIB, MIB), Some(w), "a range inside it");
    assert_eq!(
        t.find(0x4000_0000 + MIB, 16 * MIB),
        None,
        "one past its end makes another"
    );
    assert_eq!(t.find(u64::MAX - 4, 16), None, "no overflow");
}

#[test]
fn windows_are_limited_in_number_and_mirrors_in_bytes() {
    let mut t = Windows::default();
    for i in 0..PN_MEM_VW_MAX as u64 {
        assert_eq!(
            t.admit(i * 32 * MIB, i * 32 * MIB + MIB, PN_MEM_VW_SPARSE),
            Ok(())
        );
        t.add(i * 32 * MIB, i * 32 * MIB + MIB, PN_MEM_VW_SPARSE, i);
    }
    assert_eq!(t.admit(0, MIB, PN_MEM_VW_SPARSE), Err(Refusal::Full));
    let mut t = Windows::default();
    t.add(0, PN_MEM_VW_MIRROR_CAP - MIB, PN_MEM_VW_MIRROR, 1);
    assert_eq!(
        t.admit(1 << 40, (1 << 40) + MIB, PN_MEM_VW_MIRROR),
        Ok(()),
        "up to the cap"
    );
    assert_eq!(
        t.admit(1 << 40, (1 << 40) + 2 * MIB, PN_MEM_VW_MIRROR),
        Err(Refusal::MirrorCap)
    );
    assert_eq!(
        t.admit(1 << 40, (1 << 40) + 2 * MIB, PN_MEM_VW_SPARSE),
        Ok(()),
        "a sparse window holds no bytes of its own"
    );
}

#[test]
fn a_sparse_window_binds_what_changed_in_virtual_order() {
    let lo = 0x4e09c00000u64;
    let mut t = Windows::default();
    let w = t.add(lo, lo + 10 * MIB, PN_MEM_VW_SPARSE, 9);
    assert!(t.stale(w, (1, 1)));
    // Monster Hunter Rise: virtual piece k + 1 is the pool 4 MiB below piece k's
    t.piece(piece(lo, 4 * MIB, 2, 0));
    t.piece(piece(lo + 4 * MIB, 4 * MIB, 1, 0));
    t.piece(piece(lo + 8 * MIB, 2 * MIB, 0, 0));
    assert_eq!(t.commit(w, (1, 1)), Ok(()));
    assert_eq!(t.binds.len(), 3);
    assert_eq!(
        t.binds[1],
        PnVwBind {
            off: 4 * MIB,
            size: 4 * MIB,
            mem: 101,
            moff: 0
        }
    );
    assert!(!t.stale(w, (1, 1)), "current until a generation changes");
    assert!(t.stale(w, (2, 1)));
    t.piece(piece(lo, 4 * MIB, 2, 0));
    t.piece(piece(lo + 4 * MIB, 4 * MIB, 3, 0));
    t.piece(piece(lo + 8 * MIB, 2 * MIB, 0, 0));
    assert_eq!(t.commit(w, (2, 1)), Ok(()));
    assert_eq!(
        t.binds,
        vec![
            PnVwBind {
                off: 4 * MIB,
                size: 4 * MIB,
                mem: 0,
                moff: 0
            },
            PnVwBind {
                off: 4 * MIB,
                size: 4 * MIB,
                mem: 103,
                moff: 0
            }
        ],
        "only the piece that changed: unbound, then bound to its new memory"
    );
    assert_eq!(t.copies.len(), 0);
    assert_eq!(t.plan_copies(w, 1), 0, "a sparse window copies nothing");
}

#[test]
fn pieces_merge_where_both_offsets_follow_on_in_whole_granules() {
    let mut t = Windows::default();
    let w = t.add(0, 8 * MIB, PN_MEM_VW_SPARSE, 1);
    t.stale(w, (1, 1));
    t.piece(piece(0, MIB, 0, 0));
    t.piece(piece(MIB, MIB, 0, MIB));
    t.piece(piece(2 * MIB, G / 2, 0, 3 * MIB));
    t.piece(piece(2 * MIB + G / 2, G / 2, 0, 3 * MIB + G / 2));
    assert_eq!(
        t.staged.len(),
        3,
        "the first two are one; the third's memory does not follow on"
    );
    assert_eq!(t.staged[0].n, 2 * MIB);
    assert_eq!(
        t.staged[1].n,
        G / 2,
        "a piece of half a granule takes nothing after it"
    );
    assert_eq!(
        t.commit(w, (1, 1)),
        Err(Refusal::Granule(2)),
        "it starts mid-granule"
    );
    assert!(t.stale(w, (1, 1)), "a refused window is looked up again");
    assert!(t.wins[w].pieces.is_empty(), "and keeps what it had");
}

#[test]
fn a_sparse_window_refuses_a_piece_whose_granule_runs_past_its_segment() {
    let mut t = Windows::default();
    let w = t.add(0, 4 * MIB, PN_MEM_VW_SPARSE, 1);
    t.stale(w, (1, 1));
    t.piece(PnVwPiece {
        v: 0,
        n: 0x1000,
        mem: 1,
        moff: 4 * MIB - G,
        msize: 4 * MIB - G + 0x1000,
        buf: 2,
    });
    let e = t.commit(w, (1, 1)).unwrap_err();
    assert_eq!(e, Refusal::Granule(0));
    assert!(
        e.text(&t.wins[w], &t.staged)
            .contains("sparse granule 65536")
    );
}

#[test]
fn a_mirror_copies_its_pieces_and_zeros_between_them_once_per_batch() {
    let lo = 0x4e09c08000u64;
    let mut t = Windows::default();
    let w = t.add(lo, lo + 10 * MIB, PN_MEM_VW_MIRROR, 9);
    assert!(t.stale(w, (1, 1)));
    t.piece(piece(lo, 4 * MIB, 2, 0x8000));
    t.piece(piece(lo + 4 * MIB + 0x1000, 3 * MIB, 1, 0x1000));
    assert_eq!(
        t.commit(w, (1, 1)),
        Ok(()),
        "a mirror takes pieces off the granule"
    );
    assert!(t.binds.is_empty(), "and queues no binds");
    assert_eq!(t.plan_copies(w, 5), 4);
    assert_eq!(
        t.copies,
        vec![
            PnVwCopy {
                src: 202,
                src_off: 0x8000,
                dst_off: 0,
                size: 4 * MIB
            },
            PnVwCopy {
                src: 0,
                src_off: 0,
                dst_off: 4 * MIB,
                size: 0x1000
            },
            PnVwCopy {
                src: 201,
                src_off: 0x1000,
                dst_off: 4 * MIB + 0x1000,
                size: 3 * MIB
            },
            PnVwCopy {
                src: 0,
                src_off: 0,
                dst_off: 7 * MIB + 0x1000,
                size: 3 * MIB - 0x1000
            },
        ]
    );
    assert_eq!(t.plan_copies(w, 5), 4, "not recorded yet: planned again");
    t.copied(w, 5);
    assert_eq!(t.plan_copies(w, 5), 0, "copied into this batch already");
    assert_eq!(t.plan_copies(w, 6), 4, "the next batch copies again");
    t.copied(w, 6);
    assert!(t.stale(w, (1, 2)));
    t.piece(piece(lo, 10 * MIB, 3, 0));
    assert_eq!(t.commit(w, (1, 2)), Ok(()));
    assert_eq!(
        t.plan_copies(w, 6),
        1,
        "new pieces: copied again in the same batch"
    );
    assert_eq!(t.copies[0].size, 10 * MIB);
}

#[test]
fn a_mirror_fills_whole_words_only_and_cuts_a_piece_at_its_end() {
    let mut t = Windows::default();
    let w = t.add(0x1002, 0x1002 + 0x100, PN_MEM_VW_MIRROR, 1);
    t.stale(w, (1, 1));
    t.piece(PnVwPiece {
        v: 0x1012,
        n: 0x200,
        mem: 1,
        moff: 0,
        msize: MIB,
        buf: 3,
    });
    assert_eq!(t.commit(w, (1, 1)), Ok(()));
    assert_eq!(t.plan_copies(w, 1), 2);
    assert_eq!(
        t.copies[0],
        PnVwCopy {
            src: 0,
            src_off: 0,
            dst_off: 0,
            size: 0x10
        },
        "the gap before it, whole words"
    );
    assert_eq!(
        t.copies[1].size, 0xf0,
        "the piece only as far as the window"
    );
}

#[test]
fn too_many_pieces_are_refused() {
    let mut t = Windows::default();
    let w = t.add(0, 1 << 40, PN_MEM_VW_MIRROR, 1);
    t.stale(w, (1, 1));
    for i in 0..=PN_MEM_VW_PIECES as u64 {
        t.piece(piece(i * 2 * G, G, i, 0));
    }
    assert_eq!(t.commit(w, (1, 1)), Err(Refusal::TooManyPieces));
}
