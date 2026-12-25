// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A view bound to several colour slots of a pass, which attaches it once.
//!
//! A tiler loads each slot into tile memory of its own and stores them one after the other: the copy that no draw wrote,
//! stored last, takes the other's draws away.

use super::clears::PnVkbClear;

/// The slot of `views` (bits), which all have the same view, that keeps it: the one the draw writes, or the first when it
/// writes none. None: it writes several, which one slot cannot stand for.
fn keeper(views: u32, writes: u32) -> Option<u32> {
    let written = views & writes;
    match written.count_ones() {
        0 => Some(views.trailing_zeros()),
        1 => Some(written.trailing_zeros()),
        _ => None,
    }
}

/// Leaves each view of the `n` colour slots in one of them, and the others empty (view and format 0): the shader's outputs
/// keep their places. The queued clears of an emptied slot go to the one that keeps the view, in their order. `writes`: the
/// slots the draw that opens the pass writes. Returns the emptied slots; a draw that writes one needs a new pass.
///
/// # Safety
///
/// `views` points to the first of `n` image views, at most 8, which lie `stride` bytes apart; `formats` has `n` formats and
/// `clears` has `waiting` clears.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_targets_once(
    views: *mut u64,
    stride: usize,
    formats: *mut u32,
    n: u32,
    writes: u8,
    clears: *mut PnVkbClear,
    waiting: u32,
) -> u8 {
    // SAFETY: as documented, for a slot below `n`.
    let view = |slot: u32| unsafe { &mut *views.byte_add(slot as usize * stride) };
    let (mut seen, mut emptied) = (0, 0);
    for slot in 0..n.min(8) {
        let bound = *view(slot);
        if bound == 0 || seen >> slot & 1 != 0 {
            continue;
        }
        let same = (slot..n.min(8))
            .filter(|other| *view(*other) == bound)
            .fold(0, |bits, other| bits | 1 << other);
        seen |= same;
        let Some(keeps) = keeper(same, writes.into()).filter(|_| same.count_ones() > 1) else {
            continue;
        };
        for other in (0..8).filter(|other| *other != keeps && same >> other & 1 != 0) {
            *view(other) = 0;
            // SAFETY: as documented.
            unsafe { *formats.add(other as usize) = 0 };
            for i in 0..waiting as usize {
                // SAFETY: as documented.
                let clear = unsafe { &mut *clears.add(i) };
                if clear.target == other as i32 {
                    clear.target = keeps as i32;
                }
            }
            emptied |= 1 << other;
        }
    }
    emptied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clear(target: i32) -> PnVkbClear {
        // SAFETY: plain data, all 0.
        let mut c: PnVkbClear = unsafe { std::mem::zeroed() };
        c.target = target;
        c
    }

    /// The emptied slots, what is left in each, and where the clears of slots 0 to 4 and of the depth buffer go.
    fn once(bound: [u64; 5], writes: u8) -> (u8, [u64; 5], [i32; 6]) {
        // a view and 8 other bytes, as in a struct
        let mut views = bound.map(|v| [v, 77]);
        let mut formats = [37; 5];
        let mut clears = [0, 1, 2, 3, 4, -1].map(clear);
        // SAFETY: five of each, 16 bytes apart.
        let emptied = unsafe {
            pn_vkb_targets_once(
                views.as_mut_ptr().cast(),
                16,
                formats.as_mut_ptr(),
                5,
                writes,
                clears.as_mut_ptr(),
                6,
            )
        };
        let left = views.map(|[view, other]| {
            assert_eq!(other, 77);
            view
        });
        for slot in 0..5 {
            let empty = emptied >> slot & 1 != 0;
            assert_eq!(formats[slot], if empty { 0 } else { 37 });
            assert_eq!(left[slot], if empty { 0 } else { bound[slot] });
        }
        (emptied, left, clears.map(|c| c.target))
    }

    #[test]
    fn a_view_stays_in_the_slot_that_is_written() {
        // Breath of the Wild's shrines: slots 1 and 2 are one view, 3 and 4 another, and the draw writes 0, 1 and 3
        let bound = [1, 2, 2, 3, 3];
        let clears = [0, 1, 1, 3, 3, -1];
        assert_eq!(once(bound, 0b01011), (0b10100, [1, 2, 0, 3, 0], clears));
        // another draw writes the other slots
        let clears = [0, 2, 2, 4, 4, -1];
        assert_eq!(once(bound, 0b10100), (0b01010, [1, 0, 2, 0, 3], clears));
        // none is written: the first keeps it
        assert_eq!(once(bound, 0).0, 0b10100);
    }

    #[test]
    fn different_views_and_several_writers_stay_as_they_are() {
        let clears = [0, 1, 2, 3, 4, -1];
        assert_eq!(once([1, 2, 3, 4, 5], 0b11111), (0, [1, 2, 3, 4, 5], clears));
        assert_eq!(once([1, 2, 2, 0, 0], 0b00110), (0, [1, 2, 2, 0, 0], clears));
        assert_eq!(once([0; 5], 0b11111), (0, [0; 5], clears), "empty slots");
        // three times the same
        let clears = [2, 2, 2, 3, 4, -1];
        assert_eq!(
            once([7, 7, 7, 1, 0], 0b01100),
            (0b011, [0, 0, 7, 1, 0], clears)
        );
    }
}
