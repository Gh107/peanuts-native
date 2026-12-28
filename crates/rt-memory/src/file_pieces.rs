// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pieces of guest memory still mapped from the backing file (`vka_mem.c` "File-backed pools", `DM_MEM_FILEBACK`). The
//! system calls that move a range to the file and back are in `vka_fileback.h`.
//!
//! From Anka Native (<https://github.com/EddizEge/AnkaNative>, v0.2.2) by EddizEge, MIT licence (credited in
//! `app/NOTICE.md`).
//!
//! `vka_mem.c` calls everything here under its `g_fbmu`, which also guards the file's size (lock order `g_pl`, then `g_fbmu`,
//! then the lock here, which is only held inside a call). A move holds `g_pl` but drops `g_fbmu`, so it reserves its slot
//! first: splits meanwhile then leave room to publish the piece, or to put it back when the move fails.
//!
//! A file page evicted from RAM looks untouched in pagemap, so a range must not move to the file twice: when a split loses
//! track of a piece's tail, the span over those tails is kept out of later moves (`unknown`).

use std::sync::{Mutex, MutexGuard, PoisonError};

/// `[lo, hi)`, mapped from the file at `off`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnFilePiece {
    pub lo: usize,
    pub hi: usize,
    pub off: u64,
}

struct Pieces {
    /// Sorted by `lo` and disjoint.
    list: Vec<PnFilePiece>,
    /// Slots kept free for the moves under way.
    reserved: usize,
    /// `[lo, hi)` over every tail that is mapped from the file and not in the list; `hi` 0: none.
    unknown: (usize, usize),
}

/// No room to split a piece or to keep its rollback slot.
#[derive(Debug, PartialEq, Eq)]
struct NoRoom;

impl Pieces {
    const fn new() -> Self {
        Self {
            list: Vec::new(),
            reserved: 0,
            unknown: (0, 0),
        }
    }

    // As in Asterwake e53b0cff, search again by address after each split.
    // Disjoint pieces have increasing ends, even when holes separate them.
    fn first_after(&self, lo: usize) -> usize {
        self.list.partition_point(|p| p.hi <= lo)
    }

    fn overlap(&self, lo: usize, hi: usize) -> bool {
        (lo < self.unknown.1 && self.unknown.0 < hi)
            || self
                .list
                .get(self.first_after(lo))
                .is_some_and(|p| p.lo < hi)
    }

    /// Room for `extra` pieces past the reserved slots.
    fn room(&mut self, extra: usize) -> bool {
        let slots = self.reserved.checked_add(extra);
        slots.is_some_and(|n| self.list.try_reserve(n).is_ok())
    }

    fn insert(&mut self, piece: PnFilePiece) {
        let i = self.list.partition_point(|p| p.lo <= piece.lo);
        self.list.insert(i, piece);
    }

    /// See [`pn_mem_pieces_take`]. The second value is `untrack_hi`.
    fn take(
        &mut self,
        lo: usize,
        hi: usize,
        back: bool,
    ) -> Result<Option<(PnFilePiece, usize)>, NoRoom> {
        if hi <= lo {
            return Ok(None);
        }
        let i = self.first_after(lo);
        let Some(&p) = self.list.get(i) else {
            return Ok(None);
        };
        if p.lo >= hi {
            return Ok(None);
        }
        let (a, b) = (p.lo.max(lo), p.hi.min(hi));
        let at = |x: usize| p.off + (x - p.lo) as u64;
        let left = p.lo < a;
        let mut right = p.hi > b;
        let mut untrack_hi = b;
        // The piece's own slot is one of these.
        let slots = usize::from(left) + usize::from(right) + usize::from(back);
        if slots > 1 && !self.room(slots - 1) {
            if back {
                return Err(NoRoom);
            }
            let (from, to) = self.unknown;
            self.unknown = (if to == 0 { b } else { from.min(b) }, to.max(p.hi));
            untrack_hi = p.hi;
            right = false;
        }
        let tail = PnFilePiece {
            lo: b,
            hi: p.hi,
            off: at(b),
        };
        match (left, right) {
            (true, _) => self.list[i].hi = a,
            (false, true) => self.list[i] = tail,
            (false, false) => {
                self.list.remove(i);
            }
        }
        if left && right {
            self.insert(tail);
        }
        self.reserved += usize::from(back);
        let taken = PnFilePiece {
            lo: a,
            hi: b,
            off: at(a),
        };
        Ok(Some((taken, untrack_hi)))
    }

    fn bytes(&self) -> u64 {
        self.list.iter().map(|p| (p.hi - p.lo) as u64).sum()
    }
}

static PIECES: Mutex<Pieces> = Mutex::new(Pieces::new());

fn pieces() -> MutexGuard<'static, Pieces> {
    PIECES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether some byte of `[lo, hi)` is, or may be, mapped from the file.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pieces_overlap(lo: usize, hi: usize) -> bool {
    pieces().overlap(lo, hi)
}

/// Keeps a slot for a move's piece until [`pn_mem_pieces_unreserve`]. False: no memory for it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pieces_reserve() -> bool {
    let mut t = pieces();
    let room = t.room(1);
    t.reserved += usize::from(room);
    room
}

/// The move ended: its slot is free, for its own [`pn_mem_pieces_insert`] when that follows under the same hold of `g_fbmu`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pieces_unreserve() {
    let mut t = pieces();
    t.reserved = t.reserved.saturating_sub(1);
}

/// `[lo, hi)` is mapped from the file at `off`. The caller has just given up a reserved slot, so this does not allocate.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pieces_insert(lo: usize, hi: usize, off: u64) {
    pieces().insert(PnFilePiece { lo, hi, off });
}

/// Takes the first intersection of a piece with `[lo, hi)` out of the list, into `*out`: 1, or 0 when there is none.
///
/// `back`: for a move back to anonymous memory. A slot stays reserved for its rollback until the move ends
/// ([`pn_mem_pieces_unreserve`]); without memory for it the answer is -1 and the piece stays in the list.
///
/// Releases and placements (not `back`) own the range and must detach it even if there is no memory to split the piece. Its
/// tail past `hi` then stays mapped with its bytes but leaves the list, and is kept out of later moves to the file.
/// `*untrack_hi` is that tail's end, else the end of the piece taken.
///
/// # Safety
/// `out` and `untrack_hi` must be writable; they are written only when the answer is 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pieces_take(
    lo: usize,
    hi: usize,
    back: bool,
    out: *mut PnFilePiece,
    untrack_hi: *mut usize,
) -> i32 {
    match pieces().take(lo, hi, back) {
        Err(NoRoom) => -1,
        Ok(None) => 0,
        Ok(Some(taken)) => {
            // SAFETY: the caller's contract.
            unsafe { (*out, *untrack_hi) = taken };
            1
        }
    }
}

/// The number of pieces.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pieces_count() -> i32 {
    pieces().list.len() as i32
}

/// Their bytes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pieces_bytes() -> u64 {
    pieces().bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(lo: usize, hi: usize, off: u64) -> PnFilePiece {
        PnFilePiece { lo, hi, off }
    }

    fn two() -> Pieces {
        let mut t = Pieces::new();
        t.insert(piece(0x3_0000, 0x4_0000, 0x10_0000));
        t.insert(piece(0x1_0000, 0x2_0000, 0));
        t
    }

    /// Every piece of `[lo, hi)`, as `vka_mem.c` `fb_placed` takes them.
    fn take_all(t: &mut Pieces, lo: usize, hi: usize) -> Vec<PnFilePiece> {
        std::iter::from_fn(|| t.take(lo, hi, false).unwrap().map(|(p, _)| p)).collect()
    }

    #[test]
    fn taking_a_range_cuts_the_pieces_at_its_ends() {
        let mut t = two();
        assert_eq!(t.bytes(), 0x2_0000);
        assert_eq!(
            take_all(&mut t, 0x1_8000, 0x3_4000),
            [
                piece(0x1_8000, 0x2_0000, 0x8000),
                piece(0x3_0000, 0x3_4000, 0x10_0000)
            ]
        );
        let rests = [
            piece(0x1_0000, 0x1_8000, 0),
            piece(0x3_4000, 0x4_0000, 0x10_4000),
        ];
        assert_eq!(t.list, rests);
        // The middle of a piece splits it.
        assert_eq!(
            take_all(&mut t, 0x1_2000, 0x1_3000),
            [piece(0x1_2000, 0x1_3000, 0x2000)]
        );
        let split = [
            piece(0x1_0000, 0x1_2000, 0),
            piece(0x1_3000, 0x1_8000, 0x3000),
            rests[1],
        ];
        assert_eq!(t.list, split);
        assert_eq!(t.bytes(), 0x2000 + 0x5000 + 0xc000);
        assert_eq!(take_all(&mut t, 0, 0x10_0000), split);
        assert!(t.list.is_empty());
    }

    #[test]
    fn nothing_is_taken_between_pieces_or_for_an_empty_range() {
        let mut t = two();
        for (lo, hi) in [
            (0x2_0000, 0x3_0000),
            (0, 0x1_0000),
            (0x4_0000, 0x5_0000),
            (0x1_8000, 0x1_8000),
            (0x1_9000, 0x1_8000),
        ] {
            assert_eq!(t.take(lo, hi, false), Ok(None));
        }
        assert_eq!(t.list, two().list);
    }

    #[test]
    fn lookup_tracks_split_tails_holes_and_reinsertions() {
        let mut t = Pieces::new();
        for i in (0..256).rev() {
            let lo = i * 0x4000;
            t.insert(PnFilePiece {
                lo,
                hi: lo + 0x3000,
                off: lo as u64,
            });
        }
        for i in (0..256).step_by(3) {
            let lo = i * 0x4000 + 0x1000;
            let (piece, _) = t.take(lo, lo + 0x1000, false).unwrap().unwrap();
            assert_eq!(piece.off, lo as u64);
            if i % 2 == 0 {
                t.insert(piece);
            }
        }
        for lo in (0..=0x10_0000).step_by(0x800) {
            for hi in [lo + 1, lo + 0x1000, lo + 0x4001] {
                let expected = t.list.iter().any(|p| p.lo < hi && p.hi > lo);
                assert_eq!(t.overlap(lo, hi), expected);
            }
        }
    }

    #[test]
    fn overlaps_end_at_the_pieces_ends() {
        let t = two();
        assert!(t.overlap(0x1_ffff, 0x2_0001) && t.overlap(0, 0x1_0001) && t.overlap(0, 0x10_0000));
        assert!(!t.overlap(0x2_0000, 0x3_0000) && !t.overlap(0x4_0000, 0x5_0000));
    }

    #[test]
    fn a_move_back_keeps_a_slot_for_its_rollback() {
        let mut t = two();
        let (p, end) = t.take(0x1_4000, 0x1_5000, true).unwrap().unwrap();
        assert_eq!((p, end), (piece(0x1_4000, 0x1_5000, 0x4000), 0x1_5000));
        assert_eq!((t.reserved, t.list.len()), (1, 3));
        assert!(t.list.capacity() >= 4);
        t.reserved -= 1;
        t.insert(p);
        assert_eq!(t.list[1], p);
    }

    #[test]
    fn a_move_back_without_a_slot_leaves_the_piece() {
        let mut t = two();
        // More slots than there can be memory for.
        t.reserved = usize::MAX;
        assert_eq!(t.take(0x1_4000, 0x1_5000, true), Err(NoRoom));
        assert_eq!((&t.list, t.reserved), (&two().list, usize::MAX));
        // A whole piece's own slot is its rollback slot.
        t.reserved = usize::MAX - 1;
        assert!(t.take(0x1_0000, 0x2_0000, true).unwrap().is_some());
        assert!(!t.room(1));
    }

    #[test]
    fn a_placement_without_a_slot_detaches_and_keeps_the_tail_out_of_moves() {
        let mut t = two();
        t.reserved = usize::MAX;
        let taken = t.take(0x3_4000, 0x3_5000, false);
        let want = piece(0x3_4000, 0x3_5000, 0x10_4000);
        assert_eq!(taken, Ok(Some((want, 0x4_0000))));
        assert_eq!(t.list[1], piece(0x3_0000, 0x3_4000, 0x10_0000));
        assert_eq!(t.unknown, (0x3_5000, 0x4_0000));
        assert!(t.overlap(0x3_8000, 0x3_9000) && !t.overlap(0x3_4000, 0x3_5000));
        // One span over every lost tail.
        assert!(t.take(0x1_4000, 0x1_5000, false).unwrap().is_some());
        assert_eq!(t.unknown, (0x1_5000, 0x4_0000));
        // A cut at an edge needs no slot.
        let taken = t.take(0x1_0000, 0x1_1000, false);
        assert_eq!(taken, Ok(Some((piece(0x1_0000, 0x1_1000, 0), 0x1_1000))));
        assert_eq!(t.list[0], piece(0x1_1000, 0x1_4000, 0x1000));
    }

    #[test]
    fn the_c_calls_share_one_table() {
        assert!(!pn_mem_pieces_overlap(0x1000, 0x3000));
        assert!(pn_mem_pieces_reserve());
        pn_mem_pieces_unreserve();
        pn_mem_pieces_insert(0x1000, 0x3000, 0x7000);
        assert!(pn_mem_pieces_overlap(0x2000, 0x9000));
        assert_eq!((pn_mem_pieces_count(), pn_mem_pieces_bytes()), (1, 0x2000));
        let (mut out, mut end) = (piece(0, 0, 0), 0);
        // SAFETY: both are the test's own.
        let mut take = |back| unsafe { pn_mem_pieces_take(0, 0x9000, back, &mut out, &mut end) };
        assert_eq!((take(true), take(true)), (1, 0));
        assert_eq!((out, end), (piece(0x1000, 0x3000, 0x7000), 0x3000));
        pn_mem_pieces_unreserve();
        assert_eq!((pn_mem_pieces_count(), pn_mem_pieces_bytes()), (0, 0));
    }
}
