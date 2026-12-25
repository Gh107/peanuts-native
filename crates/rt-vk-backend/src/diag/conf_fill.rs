// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `buf.fill` of the conformance suite (`vka_conformance.c`): a game's buffer clears in many sizes at many places, read
//! back whole.
//!
//! Qualcomm's driver (Adreno 740, 0x802a4035) drops a `vkCmdFillBuffer` of less than 64 KiB that begins at a multiple of
//! 64 KiB of the buffer other than 0, without an error. The places are around such a step, the sizes odd and even ones, and
//! every word beside a fill must be what it was.

use super::conf_submit::{List, PnVkbConfHost};
use super::conformance::put_text;
use rt_ir::{OP_CLEAR_BUF, PClearBuf};
use std::ffi::c_char;

/// The memory `buf.fill` needs.
pub const PN_CONF_FILL_BYTES: usize = 1 << 20;

const PLACES: [usize; 12] = [
    0, 4, 64, 0x1000, 0x8000, 0xfffc, 0x1_0000, 0x1_0004, 0x1_0040, 0x1_8000, 0x2_0000, 0x5_0000,
];
const SIZES: [usize; 11] = [
    4, 60, 64, 0x1000, 0xfffc, 0x1_0000, 0x1_0004, 0x1_8000, 0x2_0000, 0x2_c000, 0x5_0040,
];
const BEFORE: u32 = 0x5a3c_9612;
const FILL: u32 = 0x600d_c0de;
const TIMEOUT: u64 = 3_000_000_000;

/// Words of the fill that are missing, words beside it that are not as before, and the first wrong byte.
fn wrong(words: &[u32], at: usize, bytes: usize, value: u32) -> Option<(usize, usize, usize)> {
    let inside = at / 4..(at + bytes) / 4;
    let (mut missing, mut beside, mut first) = (0, 0, None);
    for (i, w) in words.iter().enumerate() {
        let (want, n) = if inside.contains(&i) {
            (value, &mut missing)
        } else {
            (BEFORE, &mut beside)
        };
        if *w != want {
            *n += 1;
            first.get_or_insert(4 * i);
        }
    }
    first.map(|f| (missing, beside, f))
}

/// How many fills are wrong, told; or why the check ended.
fn fills(host: &PnVkbConfHost, base: *mut u32) -> Result<(usize, String), String> {
    let words = PN_CONF_FILL_BYTES / 4;
    let (mut bad, mut all, mut told) = (0, 0, String::new());
    for at in PLACES {
        for bytes in SIZES {
            let value = FILL ^ all as u32; // another one each time: an old fill is not taken for this one
            for i in 0..words {
                // SAFETY: inside the pool; nothing runs that uses it.
                unsafe { base.add(i).write_volatile(BEFORE) };
            }
            let clear = PClearBuf {
                addr: (base.addr() + at) as u64,
                size: bytes as u64,
                value,
                _pad: 0,
            };
            let list = List::default().put(OP_CLEAR_BUF, clear).end();
            if !host.wait(host.submit(0, &list), TIMEOUT) {
                std::mem::forget(list); // the replay may still read it
                return Err(format!("the fill of {bytes:#x} at {at:#x} did not end"));
            }
            // SAFETY: the pool's words, and the GPU is done with them.
            let read = unsafe { std::slice::from_raw_parts(base, words) };
            all += 1;
            if let Some((missing, beside, first)) = wrong(read, at, bytes, value) {
                bad += 1;
                if bad <= 6 {
                    told += &format!(
                        "; {bytes:#x} at {at:#x}: {missing} words missing, {beside} beside it changed, from {first:#x}"
                    );
                }
            }
        }
    }
    Ok((bad, format!("{bad} of {all} fills wrong{told}")))
}

/// `buf.fill`: whether every fill arrived and nothing beside it changed; the text names the first wrong ones.
///
/// # Safety
/// `host`'s functions are the replay's; `base` is `PN_CONF_FILL_BYTES` of a pool of the game's; `text` has room for `cap`
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_fills(
    host: &PnVkbConfHost,
    base: *mut u8,
    text: *mut c_char,
    cap: usize,
) -> bool {
    let (right, said) = match fills(host, base.cast()) {
        Ok((bad, said)) => (bad == 0, said),
        Err(said) => (false, said),
    };
    // SAFETY: the caller's room.
    unsafe { put_text(&said, text, cap) };
    right
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::ffi::CStr;
    use std::ptr::null;

    #[derive(Clone, Copy, PartialEq)]
    enum Driver {
        Right,
        /// Drops what Qualcomm's driver drops.
        Drops,
        /// Fills one word too many.
        Over,
        Hangs,
    }
    thread_local!(static DRIVER: Cell<(Driver, usize)> = const { Cell::new((Driver::Right, 0)) });

    unsafe extern "C" fn submit(_: u64, list: *const u8) -> u64 {
        let (driver, base) = DRIVER.get();
        // SAFETY: a list of one clear, as `fills` makes it.
        let clear: PClearBuf = unsafe { list.add(8).cast::<PClearBuf>().read_unaligned() };
        let (at, mut size) = (clear.addr as usize - base, clear.size as usize);
        match driver {
            Driver::Drops if at != 0 && at % 0x1_0000 == 0 && size < 0x1_0000 => size = 0,
            Driver::Over => size += 4,
            _ => (),
        }
        for i in 0..size / 4 {
            // SAFETY: inside the pool: no place and size come near its end.
            unsafe { (clear.addr as *mut u32).add(i).write_volatile(clear.value) };
        }
        1
    }
    unsafe extern "C" fn wait(_: u64, _: u64) -> bool {
        DRIVER.get().0 != Driver::Hangs
    }
    unsafe extern "C" fn count() -> u64 {
        0
    }
    unsafe extern "C" fn signalled() {}

    fn run(driver: Driver) -> (bool, String) {
        let mut pool = vec![0u32; PN_CONF_FILL_BYTES / 4];
        DRIVER.set((driver, pool.as_ptr().addr()));
        let host = PnVkbConfHost {
            submit,
            wait,
            queued: count,
            done: count,
            signalled,
            sched: null(),
            queues: [1, 2, 3],
        };
        let mut text = [0; 512];
        // SAFETY: the pool, and room for the text.
        let right = unsafe {
            pn_vkb_conf_fills(
                &host,
                pool.as_mut_ptr().cast(),
                text.as_mut_ptr(),
                text.len(),
            )
        };
        // SAFETY: `put_text` ends it.
        let said = unsafe { CStr::from_ptr(text.as_ptr()) };
        (right, said.to_string_lossy().into_owned())
    }

    #[test]
    fn a_dropped_fill_and_a_word_too_many_are_told() {
        assert_eq!(run(Driver::Right), (true, "0 of 132 fills wrong".into()));
        let (right, said) = run(Driver::Drops);
        // three places at such a step, five sizes under it
        assert!(
            !right && said.starts_with("15 of 132 fills wrong; 0x4 at 0x10000: 1 words missing"),
            "{said}"
        );
        let (right, said) = run(Driver::Over);
        assert!(
            !right && said.starts_with("132 of 132") && said.contains("1 beside it"),
            "{said}"
        );
        let (right, said) = run(Driver::Hangs);
        assert!(!right && said.contains("did not end"), "{said}");
    }
}
