// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The colour slots of a pass about to begin.
//!
//! A game can bind one colour view to two slots and write only one of them (The Legend of Zelda: Breath of the Wild binds
//! five slots, 1 and 2 to one view, 3 and 4 to another, and writes 0, 1 and 3). A GPU that draws in tiles loads the image
//! into both slots and stores both: when the slot nobody wrote is stored last, the draws are gone. With rule C1
//! (`DM_VK_RG_RULES`, `PN_RG_RULE_C1_DUP_SLOTS`) only the written slot of such a group keeps the view.

use super::clears::PnVkbClear;
use super::vk::Attachment;
use crate::facts::PnVkbPass;
use rt_rendergraph::{PN_RG_RULE_C1_DUP_SLOTS, pn_rg_rule_on};
use std::ffi::{c_int, c_void};
use std::slice;

/// For each slot the one that keeps its view: itself, unless the view is in several slots and the draw writes at most one of
/// them. Then it is the written one, or the first. Two written ones cannot become one without changing the shader's outputs.
fn owners(views: &[u64], written: u8) -> [u8; 8] {
    let mut owner = std::array::from_fn(|slot| slot as u8);
    for (slot, &view) in views.iter().enumerate().take(8) {
        if view == 0 {
            continue;
        }
        let same = (0..views.len().min(8))
            .filter(|&s| views[s] == view)
            .fold(0u8, |mask, s| mask | 1 << s);
        let drawn = same & written;
        if drawn.count_ones() < 2 {
            let keeps = if drawn != 0 { drawn } else { same };
            owner[slot] = keeps.trailing_zeros() as u8;
        }
    }
    owner
}

/// Gives `pass`, about to begin, its `n` colour slots (`colors`, `VkRenderingAttachmentInfo`). Under rule C1 of `rules`
/// (`DM_VK_RG_RULES`) a slot whose view another slot keeps is left empty: the shader's outputs keep their numbers, and the
/// `nclears` clears waiting for the pass go to the slot that keeps the view, in their order. `written`: the slots the pass's
/// first draw writes. The result is the slots left empty: a draw that writes one needs another pass.
///
/// # Safety
/// `pass`, the `n` slots (at most 8) and the clears are the caller's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pass_colors(
    pass: *mut PnVkbPass,
    colors: *mut c_void,
    n: c_int,
    written: u8,
    clears: *mut PnVkbClear,
    nclears: c_int,
    rules: i32,
) -> u8 {
    // SAFETY: the caller's contract, here and below.
    let pass = unsafe { &mut *pass };
    pass.ncolor = n as u32;
    if n < 2 || !pn_rg_rule_on(rules, PN_RG_RULE_C1_DUP_SLOTS) {
        return 0;
    }
    // SAFETY: as above.
    let colors = unsafe { slice::from_raw_parts_mut(colors.cast::<Attachment>(), n as usize) };
    let mut views = [0; 8];
    for (view, color) in views.iter_mut().zip(&*colors) {
        *view = color.view;
    }
    let owner = owners(&views, written);
    let mut empty = 0;
    for (slot, color) in colors.iter_mut().enumerate() {
        if usize::from(owner[slot]) != slot {
            (color.view, pass.cf[slot]) = (0, 0);
            empty |= 1 << slot;
        }
    }
    if empty != 0 && nclears > 0 {
        // SAFETY: as above.
        for clear in unsafe { slice::from_raw_parts_mut(clears, nclears as usize) } {
            if let Some(&keeps) = usize::try_from(clear.target)
                .ok()
                .and_then(|t| owner.get(t))
            {
                clear.target = keeps.into();
            }
        }
    }
    empty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_written_slot_keeps_a_repeated_view() {
        // Breath of the Wild's pass, a later draw that writes the other slots, and one that writes neither
        let views = [10, 20, 20, 30, 30, 0, 0, 0];
        assert_eq!(owners(&views, 0b01011), [0, 1, 1, 3, 3, 5, 6, 7]);
        assert_eq!(owners(&views, 0b10101), [0, 2, 2, 4, 4, 5, 6, 7]);
        assert_eq!(owners(&views, 0b00001), [0, 1, 1, 3, 3, 5, 6, 7]);
        // both written: left as they are, the other group is not
        assert_eq!(owners(&views, 0b01110), [0, 1, 2, 3, 3, 5, 6, 7]);
        // different views, empty slots, and three of one view
        assert_eq!(owners(&[1, 2, 0, 0], 0b1111), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(owners(&[7, 8, 7, 7], 0b1000), [3, 1, 3, 3, 4, 5, 6, 7]);
    }

    /// The pass's slots, their formats, and the targets of clears that wait, after the call.
    fn pass(rules: i32, written: u8) -> (u8, u32, Vec<u64>, [u32; 8], Vec<c_int>) {
        let mut pass = PnVkbPass {
            cf: [1, 2, 2, 4, 4, 0, 0, 0],
            ..Default::default()
        };
        let mut colors = [10, 20, 20, 30, 30].map(|view| Attachment {
            view,
            ..Attachment::default()
        });
        let mut clears = [2, 1, -1, 4, 0].map(|target| {
            // SAFETY: integers and pointers.
            let clear: PnVkbClear = unsafe { std::mem::zeroed() };
            PnVkbClear { target, ..clear }
        });
        // SAFETY: the test's own objects.
        let empty = unsafe {
            pn_vkb_pass_colors(
                &mut pass,
                colors.as_mut_ptr().cast(),
                5,
                written,
                clears.as_mut_ptr(),
                5,
                rules,
            )
        };
        let views = colors.iter().map(|c| c.view).collect();
        let targets = clears.iter().map(|c| c.target).collect();
        (empty, pass.ncolor, views, pass.cf, targets)
    }

    #[test]
    fn only_the_rule_empties_slots_and_clears_follow_the_view() {
        let kept = (
            0,
            5,
            vec![10, 20, 20, 30, 30],
            [1, 2, 2, 4, 4, 0, 0, 0],
            vec![2, 1, -1, 4, 0],
        );
        assert_eq!(pass(-1, 0b01011), kept);
        let c1 = PN_RG_RULE_C1_DUP_SLOTS as i32;
        assert_eq!(pass(c1, 0b11111), kept);
        assert_eq!(
            pass(c1, 0b01011),
            (
                0b10100,
                5,
                vec![10, 20, 0, 30, 0],
                [1, 2, 0, 4, 0, 0, 0, 0],
                vec![1, 1, -1, 3, 0]
            )
        );
    }
}
