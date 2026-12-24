// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A queue's render targets between its submissions.
//!
//! The replay's state of a queue (`vka_exec.c` `S`) outlives a submission, and its targets point at the textures inside
//! the record that set them. The game may write that command memory anew once the submission's fence is done, and a later
//! submission that sets no targets of its own would draw into whatever is there. So at each commit the queue gets copies
//! of its own.

use rt_ir::PSetRt;
use rt_ir::objects::PnNvnTexture;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{from_mut, with_exposed_provenance};
use std::sync::{Mutex, PoisonError};

/// The colour targets, then the depth buffer.
struct Kept([PnNvnTexture; 9]);

// SAFETY: the game's pointers in them are only copied.
unsafe impl Send for Kept {}

/// By the queue's serial. The boxes do not move, so a queue's targets stay where its state says.
static KEPT: Mutex<Option<HashMap<u64, Box<Kept>>>> = Mutex::new(None);

/// Copies the textures `targets` name into the queue's own and has it name those. No pass over them is open.
///
/// # Safety
///
/// `targets` is a [`PSetRt`] with null pointers and textures that can be read, or what an earlier call for the same queue left there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_targets_keep(queue: u64, targets: *mut c_void) {
    // SAFETY: as documented.
    let targets = unsafe { &mut *targets.cast::<PSetRt>() };
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: plain data, all 0.
    let none = || Box::new(unsafe { std::mem::zeroed::<Kept>() });
    let kept = kept
        .get_or_insert_default()
        .entry(queue)
        .or_insert_with(none);
    let colors = targets.n.clamp(0, 8) as usize;
    let named = targets.color[..colors].iter_mut().zip(0..);
    for (at, i) in named.chain([(&mut targets.depth, 8)]) {
        let own = from_mut(&mut kept.0[i]);
        if *at != 0 && *at != own.expose_provenance() as u64 {
            // SAFETY: as documented; a texture that is not the queue's own copy lies elsewhere.
            unsafe { own.write(with_exposed_provenance::<PnNvnTexture>(*at as usize).read()) };
            *at = own.expose_provenance() as u64;
        }
    }
}

/// The queue is gone.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_targets_forget(queue: u64) {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(kept) = kept.as_mut() {
        kept.remove(&queue);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture(serial: u64) -> PnNvnTexture {
        // SAFETY: plain data, all 0.
        let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
        t.serial = serial;
        t
    }

    fn serial(at: u64) -> u64 {
        // SAFETY: a texture of the test's or a kept one.
        unsafe { (*with_exposed_provenance::<PnNvnTexture>(at as usize)).serial }
    }

    #[test]
    fn a_queue_keeps_its_targets_when_the_command_memory_is_written_anew() {
        const QUEUE: u64 = 0x5e71_0001;
        let mut memory = [texture(1), texture(2), texture(3)];
        let at: Vec<u64> = memory
            .iter_mut()
            .map(|t| from_mut(t).expose_provenance() as u64)
            .collect();
        // SAFETY: plain data, all 0.
        let mut set: PSetRt = unsafe { std::mem::zeroed() };
        set.n = 3;
        (set.color[0], set.color[2], set.depth) = (at[0], at[1], at[2]);
        set.color[5] = 8; // past `n`: not a target, not read

        // SAFETY: textures of the test's.
        unsafe { pn_vkb_targets_keep(QUEUE, from_mut(&mut set).cast()) };
        // SAFETY: as above; read through the pointers the test exposed.
        unsafe {
            with_exposed_provenance::<PnNvnTexture>(at[0] as usize)
                .cast_mut()
                .write(texture(9))
        };
        let kept = [set.color[0], set.color[2], set.depth];
        assert_eq!(kept.map(serial), [1, 2, 3]);
        assert_eq!((set.color[1], set.color[5]), (0, 8));

        // SAFETY: the queue's own by now.
        unsafe { pn_vkb_targets_keep(QUEUE, from_mut(&mut set).cast()) };
        assert_eq!([set.color[0], set.color[2], set.depth], kept, "they stay");

        // new targets, the first of them set to another texture
        set.color[0] = at[0];
        // SAFETY: a texture of the test's and the queue's own.
        unsafe { pn_vkb_targets_keep(QUEUE, from_mut(&mut set).cast()) };
        assert_eq!([set.color[0], set.color[2]].map(serial), [9, 2]);
        pn_vkb_targets_forget(QUEUE);
    }
}
