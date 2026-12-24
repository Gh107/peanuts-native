// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_FILL_SPLIT`: a `vkCmdFillBuffer` that Qualcomm's driver drops, made in parts that it carries out.
//!
//! That driver writes nothing for a fill of less than 64 KiB that begins at a multiple of 64 KiB in its buffer, other than
//! at 0. Seen on an Adreno 740 (512.676.53) with a buffer of the test's own: at all 15 such places of 1 MiB, whatever the
//! value, the buffer's usage and where its memory lies, alone in its command buffer or among others. The same fill 64 bytes
//! further is right, so is one of 64 KiB, and so are copies and updates everywhere. A game's `ClearBuffer` then leaves what
//! was there: a counter not reset, a list not emptied.
//!
//! So the table of the device's functions gets [`fill`] in the driver's place: the first 64 bytes of such a fill are an
//! update, the rest begins beside the boundary. A longer fill has its last part, shorter than 64 KiB, made by itself, as it
//! could begin at such a place. Every fill of the replay goes through the table. Other drivers keep their function.

use crate::texture::PnVkbFn;
use std::ffi::c_void;
use std::mem::transmute;
use std::sync::OnceLock;

/// Any function of the driver's, as the table has it.
type Plain = unsafe extern "C" fn();
type Fill = unsafe extern "C" fn(*mut c_void, u64, u64, u64, u32);
type Update = unsafe extern "C" fn(*mut c_void, u64, u64, u64, *const c_void);

/// The driver's own.
static DRIVER: OnceLock<(Fill, Update)> = OnceLock::new();

const BLOCK: u64 = 1 << 16;
/// The bytes written by an update where a fill may not begin.
const HEAD: u64 = 64;
const WHOLE: u64 = u64::MAX; // VK_WHOLE_SIZE

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Fill,
    Update,
}

/// The parts of a fill of `size` bytes at `at`, each with its place and size.
fn parts(at: u64, size: u64) -> impl Iterator<Item = (Part, u64, u64)> {
    let blocks = if size == WHOLE {
        size
    } else {
        size & !(BLOCK - 1)
    };
    let (rest_at, rest) = (at.wrapping_add(blocks), size - blocks);
    let head = if rest_at != 0 && rest_at.is_multiple_of(BLOCK) {
        rest.min(HEAD)
    } else {
        0
    };
    [
        (Part::Fill, at, blocks),
        (Part::Update, rest_at, head),
        (Part::Fill, rest_at.wrapping_add(head), rest - head),
    ]
    .into_iter()
    .filter(|part| part.2 != 0)
}

/// `vkCmdFillBuffer`.
unsafe extern "C" fn fill(cmd: *mut c_void, buffer: u64, at: u64, size: u64, value: u32) {
    let Some(&(fill, update)) = DRIVER.get() else {
        return;
    };
    let words = [value; HEAD as usize / 4];
    for (part, at, size) in parts(at, size) {
        // SAFETY: the caller's command buffer and buffer, inside the range it gave; the update takes the words with the call.
        unsafe {
            match part {
                Part::Fill => fill(cmd, buffer, at, size, value),
                Part::Update => update(cmd, buffer, at, size, words.as_ptr().cast()),
            }
        }
    }
}

/// Puts [`fill`] in the place of the driver's `vkCmdFillBuffer`. `set`: `DM_VK_FILL_SPLIT`, below 0 while it is unset, then
/// `default` decides (`PnBackendDefaults::fill_split`). Whether it is there now.
///
/// # Safety
/// `fill_at` holds the device's `vkCmdFillBuffer` or null, `update` is its `vkCmdUpdateBuffer` or null. Before any thread
/// records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fill_split_install(
    fill_at: *mut PnVkbFn,
    update: PnVkbFn,
    set: i32,
    default: bool,
) -> bool {
    let on = if set < 0 { default } else { set != 0 };
    // SAFETY: per contract.
    let slot = unsafe { &mut *fill_at };
    let (true, Some(own), Some(update)) = (on, *slot, update) else {
        return false;
    };
    // SAFETY: the types of these two functions.
    let own = unsafe {
        (
            transmute::<Plain, Fill>(own),
            transmute::<Plain, Update>(update),
        )
    };
    if DRIVER.set(own).is_err() {
        return false;
    }
    // SAFETY: the table's functions have one type for all.
    *slot = Some(unsafe { transmute::<Fill, Plain>(fill) });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const KB: u64 = 1024;

    #[test]
    fn a_short_fill_is_split_only_at_a_block_other_than_the_first() {
        use Part::*;
        let of = |at, size| parts(at, size).collect::<Vec<_>>();
        assert_eq!(of(0, 4), [(Fill, 0, 4)]);
        assert_eq!(of(64 * KB + 64, 4096), [(Fill, 64 * KB + 64, 4096)]);
        assert_eq!(of(92 * KB, 60 * KB), [(Fill, 92 * KB, 60 * KB)]);
        assert_eq!(of(64 * KB, 4), [(Update, 64 * KB, 4)]);
        assert_eq!(of(64 * KB, 64), [(Update, 64 * KB, 64)]);
        assert_eq!(
            of(128 * KB, 4096),
            [(Update, 128 * KB, 64), (Fill, 128 * KB + 64, 4032)]
        );
        // whole blocks, and what is left of a longer fill
        assert_eq!(of(64 * KB, 64 * KB), [(Fill, 64 * KB, 64 * KB)]);
        assert_eq!(
            of(0, 65 * KB),
            [
                (Fill, 0, 64 * KB),
                (Update, 64 * KB, 64),
                (Fill, 64 * KB + 64, KB - 64)
            ]
        );
        assert_eq!(
            of(4 * KB, 65 * KB),
            [(Fill, 4 * KB, 64 * KB), (Fill, 68 * KB, KB)]
        );
        assert_eq!(of(64 * KB, WHOLE), [(Fill, 64 * KB, WHOLE)]);
        assert_eq!(of(64 * KB, 0), []);
    }

    /// A driver that drops what Qualcomm's does, on a buffer of a megabyte.
    static MEMORY: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    unsafe extern "C" fn dropping(_: *mut c_void, _: u64, at: u64, size: u64, value: u32) {
        if at == 0 || !at.is_multiple_of(BLOCK) || size >= BLOCK {
            MEMORY.lock().unwrap()[at as usize / 4..][..size as usize / 4].fill(value);
        }
    }

    unsafe extern "C" fn updating(_: *mut c_void, _: u64, at: u64, n: u64, data: *const c_void) {
        // SAFETY: the caller's words.
        let words = unsafe { std::slice::from_raw_parts(data.cast::<u32>(), n as usize / 4) };
        MEMORY.lock().unwrap()[at as usize / 4..][..words.len()].copy_from_slice(words);
    }

    #[test]
    fn every_fill_arrives_and_nothing_beside_it() {
        // SAFETY: functions of these types, as the driver's in the table.
        let (own, update) = unsafe {
            (
                transmute::<Fill, Plain>(dropping),
                transmute::<Update, Plain>(updating),
            )
        };
        let install = |slot: &mut PnVkbFn, set, default| {
            // SAFETY: as above.
            unsafe { pn_vkb_fill_split_install(slot, Some(update), set, default) }
        };
        let mut slot = Some(own);
        assert!(!install(&mut slot, -1, false) && !install(&mut slot, 0, true));
        assert!(
            std::ptr::fn_addr_eq(slot.unwrap(), own),
            "other drivers keep theirs"
        );
        assert!(install(&mut slot, -1, true));
        // SAFETY: `fill`, of this type.
        let fill = unsafe { transmute::<Plain, Fill>(slot.unwrap()) };
        for at in [
            0,
            4,
            60 * KB,
            64 * KB - 4,
            64 * KB,
            64 * KB + 4,
            128 * KB,
            640 * KB,
        ] {
            for size in [
                4,
                60,
                64,
                68,
                4096,
                64 * KB - 4,
                64 * KB,
                64 * KB + 4,
                200 * KB,
                256 * KB,
            ] {
                *MEMORY.lock().unwrap() = vec![7; 1 << 18];
                // SAFETY: the functions above.
                unsafe { fill(std::ptr::null_mut(), 1, at, size, 9) };
                let memory = MEMORY.lock().unwrap();
                let (from, to) = (at as usize / 4, (at + size) as usize / 4);
                let right = memory
                    .iter()
                    .enumerate()
                    .all(|(i, &w)| w == if (from..to).contains(&i) { 9 } else { 7 });
                assert!(right, "{size} bytes at {at}");
            }
        }
    }
}
