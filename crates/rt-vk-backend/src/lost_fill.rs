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
//! update, the rest begins beside the boundary. Longer fills, and those that only cross a boundary, the driver makes right.
//! Every fill of the replay goes through the table. Other drivers keep their function.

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

/// How many bytes of a fill of `size` bytes at `at` an update has to write: those at its start, 0 for a fill the driver makes.
/// `VK_WHOLE_SIZE` is a large size here, and no caller has it.
fn head(at: u64, size: u64) -> u64 {
    if at != 0 && at % BLOCK == 0 && size < BLOCK {
        size.min(HEAD)
    } else {
        0
    }
}

/// `vkCmdFillBuffer`.
unsafe extern "C" fn fill(cmd: *mut c_void, buffer: u64, at: u64, size: u64, value: u32) {
    let Some(&(fill, update)) = DRIVER.get() else {
        return;
    };
    let head = head(at, size);
    let words = [value; HEAD as usize / 4];
    // SAFETY: the caller's command buffer and buffer, inside the range it gave; the update takes the words with the call.
    unsafe {
        if head != 0 {
            update(cmd, buffer, at, head, words.as_ptr().cast());
        }
        if head < size {
            fill(cmd, buffer, at + head, size - head, value);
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
    fn only_a_short_fill_at_a_boundary_begins_with_an_update() {
        for (at, size, want) in [
            (0, 4, 0),
            (64 * KB, 4, 4),
            (64 * KB, 64, 64),
            (128 * KB, 4096, 64),
            (640 * KB, 64 * KB - 4, 64),
            (64 * KB, 64 * KB, 0),
            (64 * KB, 65 * KB, 0),
            (64 * KB + 4, 4096, 0),
            (60 * KB, 8 * KB, 0),
            (64 * KB, u64::MAX, 0),
        ] {
            assert_eq!(head(at, size), want, "{size} bytes at {at}");
        }
    }

    /// A driver that drops what Qualcomm's does, on a buffer of a megabyte.
    static MEMORY: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    unsafe extern "C" fn dropping(_: *mut c_void, _: u64, at: u64, size: u64, value: u32) {
        if at == 0 || at % BLOCK != 0 || size >= BLOCK {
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
