// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Windows over a virtual pool (vwin.rs): which window a range uses, whether one may be made, how
// pieces merge, which sparse binds change and which copies a mirror needs.

use rt_memory::pool_policy::PnRamTier;
use rt_memory::strategy::PnMemChoice;
use rt_memory::vwin::{
    PN_MEM_VW_GRAN, PN_MEM_VW_MAX, PN_MEM_VW_MIRROR, PN_MEM_VW_MIRROR_CAP,
    PN_MEM_VW_MIRROR_CAP_LOW, PN_MEM_VW_MIRROR_CAP_MID, PN_MEM_VW_PIECES, PN_MEM_VW_RW_WIN_CAP,
    PN_MEM_VW_RW_WIN_CAP_LOW, PN_MEM_VW_SPARSE, PnVwAutoIn, PnVwBind, PnVwCopy, PnVwMirrorReason,
    PnVwPiece, PnVwScatter, Refusal, Windows, decide_mirror, mirror_cap_for_tier,
    rw_window_cap_for_tier,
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
        Err(Refusal::MirrorCap(PN_MEM_VW_MIRROR_CAP))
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

#[test]
fn mirror_cap_scales_with_ram_tier_and_admit_with_cap_enforces_it() {
    assert_eq!(
        mirror_cap_for_tier(PnRamTier::LowMem),
        PN_MEM_VW_MIRROR_CAP_LOW
    );
    assert_eq!(
        mirror_cap_for_tier(PnRamTier::Mid),
        PN_MEM_VW_MIRROR_CAP_MID
    );
    assert_eq!(mirror_cap_for_tier(PnRamTier::High), PN_MEM_VW_MIRROR_CAP);

    let mut t = Windows::default();
    assert_eq!(
        t.admit_with_cap(
            0,
            PN_MEM_VW_MIRROR_CAP_LOW,
            PN_MEM_VW_MIRROR,
            PN_MEM_VW_MIRROR_CAP_LOW
        ),
        Ok(())
    );
    t.add(0, PN_MEM_VW_MIRROR_CAP_LOW, PN_MEM_VW_MIRROR, 1);
    assert_eq!(
        t.admit_with_cap(
            1 << 40,
            (1 << 40) + MIB,
            PN_MEM_VW_MIRROR,
            PN_MEM_VW_MIRROR_CAP_LOW
        ),
        Err(Refusal::MirrorCap(PN_MEM_VW_MIRROR_CAP_LOW))
    );
    assert_eq!(
        Refusal::MirrorCap(PN_MEM_VW_MIRROR_CAP_LOW).text(&Default::default(), &[]),
        "the mirrors would hold more than 128 MiB"
    );
    assert_eq!(
        Refusal::MirrorCap(PN_MEM_VW_MIRROR_CAP_MID).text(&Default::default(), &[]),
        "the mirrors would hold more than 256 MiB"
    );
    assert_eq!(
        Refusal::MirrorCap(PN_MEM_VW_MIRROR_CAP).text(&Default::default(), &[]),
        "the mirrors would hold more than 384 MiB"
    );
    assert_eq!(
        t.admit_with_cap(
            1 << 40,
            (1 << 40) + MIB,
            PN_MEM_VW_MIRROR,
            PN_MEM_VW_MIRROR_CAP_MID
        ),
        Ok(())
    );
    assert_eq!(
        t.admit_with_cap(1 << 40, (1 << 40) + MIB, PN_MEM_VW_SPARSE, 0),
        Ok(()),
        "sparse windows consume no mirror cap"
    );
    // Overflow safety on oversized range
    assert_eq!(
        t.admit_with_cap(0, u64::MAX, PN_MEM_VW_MIRROR, PN_MEM_VW_MIRROR_CAP),
        Err(Refusal::MirrorCap(PN_MEM_VW_MIRROR_CAP))
    );
}

#[test]
fn admit_mirror_cap_allows_in_place_demotion_at_max_windows() {
    let mut t = Windows::default();
    for i in 0..PN_MEM_VW_MAX as u64 {
        t.add(i * 32 * MIB, i * 32 * MIB + MIB, PN_MEM_VW_SPARSE, i + 1);
    }
    assert_eq!(
        t.admit_with_cap(0, MIB, PN_MEM_VW_MIRROR, PN_MEM_VW_MIRROR_CAP_LOW),
        Err(Refusal::Full)
    );
    assert_eq!(t.admit_mirror_cap(0, MIB, PN_MEM_VW_MIRROR_CAP_LOW), Ok(()));
    assert_eq!(t.demote_to_mirror(0, 0x999), Some(1));
    assert!(t.wins[0].mirror && t.wins[0].buf == 0x999);
    assert_eq!(
        t.admit_mirror_cap(
            32 * MIB,
            32 * MIB + PN_MEM_VW_MIRROR_CAP_LOW,
            PN_MEM_VW_MIRROR_CAP_LOW
        ),
        Err(Refusal::MirrorCap(PN_MEM_VW_MIRROR_CAP_LOW))
    );
}

#[test]
fn decide_mirror_handles_tri_state_rw_thread_and_sparse_refusal() {
    let base = PnVwAutoIn {
        vmirror_live: -1,
        sparse_ok: false,
        is_replay_thread: true,
        is_rw: false,
        mem_strategy: PnMemChoice::PlacedMap,
        ram_tier: PnRamTier::LowMem,
        sparse_refused: false,
    };

    // Auto + no sparse + replay thread + read-only -> AutoNoSparse with low-RAM cap
    let p = decide_mirror(&base);
    assert!(p.allow_mirror && p.auto_triggered);
    assert_eq!(p.mirror_cap_bytes, PN_MEM_VW_MIRROR_CAP_LOW);
    assert_eq!(p.reason, PnVwMirrorReason::AutoNoSparse);

    // Explicit off overrides everything
    let mut off = base;
    off.vmirror_live = 0;
    let p = decide_mirror(&off);
    assert!(!p.allow_mirror && !p.auto_triggered);
    assert_eq!(p.reason, PnVwMirrorReason::Disabled);

    // Non-replay thread skips even when forced on
    let mut non_replay = base;
    non_replay.vmirror_live = 1;
    non_replay.is_replay_thread = false;
    let p = decide_mirror(&non_replay);
    assert!(!p.allow_mirror && !p.auto_triggered);
    assert_eq!(p.reason, PnVwMirrorReason::SkippedNonReplay);

    // Forced on allows even RW on replay thread with rw_scatter enabled
    let mut forced_rw = base;
    forced_rw.vmirror_live = 1;
    forced_rw.is_rw = true;
    let p = decide_mirror(&forced_rw);
    assert!(p.allow_mirror && !p.auto_triggered && p.rw_scatter);
    assert_eq!(p.reason, PnVwMirrorReason::ForcedOn);

    // Auto enables RW mirror with scatter when sparse is unavailable
    let mut auto_rw = base;
    auto_rw.is_rw = true;
    let p = decide_mirror(&auto_rw);
    assert!(p.allow_mirror && p.auto_triggered && p.rw_scatter);
    assert_eq!(p.reason, PnVwMirrorReason::AutoRwNoSparse);

    // Auto with sparse_ok=true stays disabled until sparse is refused
    let mut sparse_ok = base;
    sparse_ok.sparse_ok = true;
    sparse_ok.ram_tier = PnRamTier::Mid;
    let p = decide_mirror(&sparse_ok);
    assert!(!p.allow_mirror && !p.auto_triggered && !p.rw_scatter);
    assert_eq!(p.mirror_cap_bytes, PN_MEM_VW_MIRROR_CAP_MID);
    assert_eq!(p.reason, PnVwMirrorReason::Disabled);

    // Auto with sparse_ok=true and sparse_refused=true -> AutoSparseRefused
    sparse_ok.sparse_refused = true;
    sparse_ok.ram_tier = PnRamTier::High;
    let p = decide_mirror(&sparse_ok);
    assert!(p.allow_mirror && p.auto_triggered && !p.rw_scatter);
    assert_eq!(p.mirror_cap_bytes, PN_MEM_VW_MIRROR_CAP);
    assert_eq!(p.reason, PnVwMirrorReason::AutoSparseRefused);

    // Auto with sparse_refused=true and RW -> AutoRwSparseRefused
    sparse_ok.is_rw = true;
    let p = decide_mirror(&sparse_ok);
    assert!(p.allow_mirror && p.auto_triggered && p.rw_scatter);
    assert_eq!(p.reason, PnVwMirrorReason::AutoRwSparseRefused);

    // Non-PlacedMap strategies reject sparse_ok (VUID-VkSparseMemoryBind-memory-01097)
    for strat in [
        PnMemChoice::ExportedAlias,
        PnMemChoice::AhbAlias,
        PnMemChoice::ShadowBufferPool,
    ] {
        let mut inp = base;
        inp.sparse_ok = true;
        inp.mem_strategy = strat;
        let p = decide_mirror(&inp);
        assert!(p.allow_mirror && p.auto_triggered && !p.rw_scatter);
        assert_eq!(p.reason, PnVwMirrorReason::AutoNoSparse);
        inp.is_rw = true;
        let p = decide_mirror(&inp);
        assert!(p.allow_mirror && p.auto_triggered && p.rw_scatter);
        assert_eq!(p.reason, PnVwMirrorReason::AutoRwNoSparse);
    }
}

#[test]
fn rw_window_cap_enforced_per_tier() {
    assert_eq!(
        rw_window_cap_for_tier(PnRamTier::LowMem),
        PN_MEM_VW_RW_WIN_CAP_LOW
    );
    assert_eq!(rw_window_cap_for_tier(PnRamTier::Mid), PN_MEM_VW_RW_WIN_CAP);
    assert_eq!(
        rw_window_cap_for_tier(PnRamTier::High),
        PN_MEM_VW_RW_WIN_CAP
    );

    let t = Windows::default();
    assert_eq!(
        t.check_rw_window_cap(0, 64 * MIB, PnRamTier::LowMem),
        Ok(())
    );
    assert_eq!(
        t.check_rw_window_cap(0, 64 * MIB + 1, PnRamTier::LowMem),
        Err(Refusal::RwWindowCap(PN_MEM_VW_RW_WIN_CAP_LOW))
    );
    assert_eq!(
        t.check_rw_window_cap(0, 128 * MIB, PnRamTier::Mid),
        Ok(())
    );
    assert_eq!(
        t.check_rw_window_cap(0, 128 * MIB + 1, PnRamTier::Mid),
        Err(Refusal::RwWindowCap(PN_MEM_VW_RW_WIN_CAP))
    );
    assert_eq!(
        t.check_rw_window_cap(0, 128 * MIB, PnRamTier::High),
        Ok(())
    );
    assert_eq!(
        t.check_rw_window_cap(0, 128 * MIB + G, PnRamTier::High),
        Err(Refusal::RwWindowCap(PN_MEM_VW_RW_WIN_CAP))
    );
    assert_eq!(
        Refusal::RwWindowCap(PN_MEM_VW_RW_WIN_CAP_LOW).text(&Default::default(), &[]),
        "the RW mirror window would exceed 64 MiB"
    );
}

#[test]
fn plan_gather_emits_pieces_and_zero_fills_ignoring_batch() {
    let lo = 0x6000_0000u64;
    let mut t = Windows::default();
    let w = t.add(lo, lo + 8 * MIB, PN_MEM_VW_MIRROR, 55);
    assert!(t.stale(w, (1, 1)));
    t.piece_phys(piece(lo + MIB, 2 * MIB, 0, 0x1000), 0x8000_1000);
    t.piece_phys(piece(lo + 4 * MIB, 2 * MIB, 1, 0x2000), 0x9000_2000);
    assert_eq!(t.commit(w, (1, 1)), Ok(()));

    // Even after upload batch copy recorded, gather still emits all pieces + gaps
    t.copied(w, 9);
    assert!(t.need_gather(w, true));
    assert_eq!(t.plan_gather(w), 5);
    assert_eq!(
        t.copies,
        vec![
            PnVwCopy {
                src: 0,
                src_off: 0,
                dst_off: 0,
                size: MIB
            },
            PnVwCopy {
                src: 200,
                src_off: 0x1000,
                dst_off: MIB,
                size: 2 * MIB
            },
            PnVwCopy {
                src: 0,
                src_off: 0,
                dst_off: 3 * MIB,
                size: MIB
            },
            PnVwCopy {
                src: 201,
                src_off: 0x2000,
                dst_off: 4 * MIB,
                size: 2 * MIB
            },
            PnVwCopy {
                src: 0,
                src_off: 0,
                dst_off: 6 * MIB,
                size: 2 * MIB
            },
        ]
    );
    t.mark_gathered(w);
    assert!(!t.need_gather(w, false));
    assert!(!t.need_gather(w, true));
    t.invalidate_gathered();
    assert!(t.need_gather(w, true));
}

#[test]
fn plan_scatter_clips_dirty_union_across_three_pieces_and_skips_gaps() {
    let lo = 0x7000_0000u64;
    let mut t = Windows::default();
    let w0 = t.add(lo, lo + 16 * MIB, PN_MEM_VW_MIRROR, 77);
    let w1 = t.add(lo + 32 * MIB, lo + 34 * MIB, PN_MEM_VW_MIRROR, 88);
    assert!(t.stale(w0, (1, 1)));
    // 3 pieces with unmapped gaps between them
    t.piece_phys(piece(lo, 4 * MIB, 0, 0x1000), 0x1_0000_1000);
    t.piece_phys(piece(lo + 5 * MIB, 4 * MIB, 1, 0x2000), 0x1_1000_2000);
    t.piece_phys(piece(lo + 10 * MIB, 4 * MIB, 2, 0x3000), 0x1_2000_3000);
    assert_eq!(t.commit(w0, (1, 1)), Ok(()));
    t.mark_gathered(w0);
    t.mark_gathered(w1);

    // Union two disjoint dirty writes: clips start of piece 0 and end of piece 2, includes piece 1
    t.mark_dirty(w0, lo + 2 * MIB, 4 * MIB);
    t.mark_dirty(w0, lo + 8 * MIB, 4 * MIB);
    assert_eq!(t.dirty_count(), 1);
    assert!(t.wins[w0].rw_active && t.wins[w0].dirty);
    assert_eq!(t.wins[w0].dirty_lo, lo + 2 * MIB);
    assert_eq!(t.wins[w0].dirty_hi, lo + 12 * MIB);

    assert_eq!(t.plan_scatter_all(), 3);
    assert_eq!(t.dirty_count(), 0);
    assert!(!t.wins[w0].dirty);
    assert!(t.wins[w0].rw_active);
    // Single-window scatter preserves w0.gathered and invalidates other mirrors
    assert!(t.wins[w0].gathered);
    assert!(!t.wins[w1].gathered);
    assert_eq!(t.scatter_srcs, vec![77, 77, 77]);
    assert_eq!(
        t.scatters,
        vec![
            PnVwScatter {
                dst_buf: 200,
                dst_off: 0x1000 + 2 * MIB,
                src_off: 2 * MIB,
                size: 2 * MIB,
                phys_addr: 0x1_0000_1000 + 2 * MIB,
            },
            PnVwScatter {
                dst_buf: 201,
                dst_off: 0x2000,
                src_off: 5 * MIB,
                size: 4 * MIB,
                phys_addr: 0x1_1000_2000,
            },
            PnVwScatter {
                dst_buf: 202,
                dst_off: 0x3000,
                src_off: 10 * MIB,
                size: 2 * MIB,
                phys_addr: 0x1_2000_3000,
            },
        ]
    );
    // Second plan is empty until dirtied again
    assert_eq!(t.plan_scatter_all(), 0);
}

#[test]
fn multi_window_scatter_invalidates_all_gathered_and_skips_gap_only_dirty() {
    let lo = 0x8000_0000u64;
    let mut t = Windows::default();
    let w0 = t.add(lo, lo + 4 * MIB, PN_MEM_VW_MIRROR, 10);
    let w1 = t.add(lo + 8 * MIB, lo + 12 * MIB, PN_MEM_VW_MIRROR, 20);
    assert!(t.stale(w0, (1, 1)));
    t.piece_phys(piece(lo, MIB, 0, 0), 0x2_0000_0000);
    assert_eq!(t.commit(w0, (1, 1)), Ok(()));
    assert!(t.stale(w1, (1, 1)));
    t.piece_phys(piece(lo + 8 * MIB, MIB, 1, 0), 0x2_1000_0000);
    assert_eq!(t.commit(w1, (1, 1)), Ok(()));
    t.mark_gathered(w0);
    t.mark_gathered(w1);

    // Dirty only in the unmapped gap of w0 and inside piece of w1
    t.mark_dirty(w0, lo + 2 * MIB, MIB);
    t.mark_dirty(w1, lo + 8 * MIB, 0x4000);
    assert_eq!(t.plan_scatter_all(), 1);
    assert_eq!(t.scatter_srcs, vec![20]);
    assert_eq!(t.scatters[0].phys_addr, 0x2_1000_0000);
    assert_eq!(t.scatters[0].size, 0x4000);
    assert!(!t.wins[w0].gathered && !t.wins[w1].gathered);
    assert_eq!(t.dirty_count(), 0);
}

#[test]
fn demote_to_mirror_converts_sparse_slot_in_place() {
    let lo = 0x5000_0000u64;
    let mut t = Windows::default();
    let w = t.add(lo, lo + 8 * MIB, PN_MEM_VW_SPARSE, 0x111);
    assert!(t.stale(w, (1, 1)));
    t.piece(piece(lo, 4 * MIB, 0, 0));
    assert_eq!(t.commit(w, (1, 1)), Ok(()));
    assert!(!t.wins[w].mirror);
    assert_eq!(t.wins[w].pieces.len(), 1);
    assert_eq!(t.wins[w].generation, Some((1, 1)));

    // Demote returns old sparse VkBuffer and resets pieces/gen/copied while preserving [lo, hi)
    assert_eq!(t.demote_to_mirror(w, 0x222), Some(0x111));
    assert!(t.wins[w].mirror);
    assert_eq!(
        (t.wins[w].lo, t.wins[w].hi, t.wins[w].buf),
        (lo, lo + 8 * MIB, 0x222)
    );
    assert!(t.wins[w].pieces.is_empty());
    assert_eq!(t.wins[w].generation, None);
    assert_eq!(t.wins[w].copied, None);

    // Second demote or out-of-range index returns None
    assert_eq!(t.demote_to_mirror(w, 0x333), None);
    assert_eq!(t.demote_to_mirror(99, 0x333), None);
    assert_eq!(t.wins[w].buf, 0x222);

    // Mirror now accepts off-granule pieces and plans copies cleanly
    assert!(t.stale(w, (1, 1)));
    t.piece(piece(lo, 4 * MIB, 0, 0x8000));
    assert_eq!(t.commit(w, (1, 1)), Ok(()));
    assert_eq!(t.plan_copies(w, 7), 2);
}
