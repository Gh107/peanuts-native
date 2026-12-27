// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN's names, and what a game that asks for one gets (`engine/gfx/nvn/nvn_slots.c`). The host takes `nvnBootstrapLoader` over,
//! so the NVN driver in the SDK does not run.
//!
//! `engine/gfx/nvn/names.txt` has the names, and [`nvn_slot`] one slot for each, filled once at start: an implementation (the C
//! files' table and [`crate::record`]'s), an empty one, or an entry of `nvn_entry.S` that finds what to do by the slot whose
//! address the thunk left in `x16`:
//! - `unimplemented` says the name in red and returns 0;
//! - `big_stack` runs the implementation in [`nvn_big_real`] on the thread's large host stack. That is every one but the command
//!   buffers' (tens of thousands a frame, which only write records): submitting, presenting and creating objects do Vulkan work,
//!   and a game thread's stack may be too small for a driver;
//! - `profiled` times the one in [`nvn_real`] (`DM_NVN_PROF`).
//!
//! **The address the game gets** is the implementation's own, so that its calls go there with nothing in between. An entry
//! needs the slot's thunk, and with the calls counted every function has a counting one: an atomic add on a cache line that all
//! recording threads share, so only when asked for (`DM_NVN_TSV_CALLS`). In Breath of the Wild the counting thunks of
//! `nvnBufferGetAddress` and `BindUniformBuffer` took about 25 times the time of the functions they lead to (nxnative e250bb8b).

use crate::record::{PnNvnImpl, TABLES, given};
use rt_config::log::{Hex, log};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// How many names there are.
pub const PN_NVN_NAMES: usize = 743;

const LINES: &[u8] = include_bytes!("../../../engine/gfx/nvn/names.txt");

/// The names, each ended by a 0 instead of its newline.
static TEXT: [u8; LINES.len()] = {
    let mut text = [0; LINES.len()];
    let mut i = 0;
    while i < text.len() {
        assert!(LINES[i] != b'\r' && LINES[i] != 0);
        if LINES[i] != b'\n' {
            text[i] = LINES[i];
        }
        i += 1;
    }
    assert!(text[text.len() - 1] == 0);
    text
};

/// A C string that stays.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct PnNvnName(*const c_char);
// SAFETY: never written.
unsafe impl Sync for PnNvnName {}

/// The names, in the slots' order.
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static nvn_names: [PnNvnName; PN_NVN_NAMES] = {
    let mut names = [PnNvnName(TEXT.as_ptr().cast()); PN_NVN_NAMES];
    let (mut n, mut i) = (0, 0);
    while i < LINES.len() {
        // SAFETY: inside the text.
        names[n] = PnNvnName(unsafe { TEXT.as_ptr().add(i) }.cast());
        n += 1;
        while LINES[i] != b'\n' {
            i += 1;
        }
        i += 1;
    }
    assert!(n == PN_NVN_NAMES);
    names
};

/// The thunks find a slot by its place: 16 bytes each.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnSlot {
    /// The calls, while they are counted. Raised by the game's threads, read as an atomic.
    pub cnt: u64,
    pub call: *const c_void,
}
const _: () = assert!(size_of::<PnNvnSlot>() == 16);

const NO_SLOT: PnNvnSlot = PnNvnSlot {
    cnt: 0,
    call: std::ptr::null(),
};

#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static mut nvn_slot: [PnNvnSlot; PN_NVN_NAMES] = [NO_SLOT; PN_NVN_NAMES];

/// The implementations that run on the large host stack.
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static mut nvn_big_real: [*const c_void; PN_NVN_NAMES] = [std::ptr::null(); PN_NVN_NAMES];

/// `DM_NVN_PROF`: what the timing entry calls.
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static mut nvn_real: [*const c_void; PN_NVN_NAMES] = [std::ptr::null(); PN_NVN_NAMES];

/// `DM_NVN_PROF`: the time in each since the last frame, by the platform's clock. Raised and read as atomics.
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static mut nvn_prof_ticks: [u64; PN_NVN_NAMES] = [0; PN_NVN_NAMES];

/// Functions with no effect the CPU or the replay could see, for which the host has nothing to do.
const EMPTY: [&CStr; 31] = [
    c"nvnCommandBufferSetDepthBounds",
    c"nvnCommandBufferSetShaderScratchMemory",
    c"nvnCommandBufferPushDebugGroupDynamic",
    c"nvnCommandBufferPopDebugGroup",
    c"nvnCommandBufferInsertDebugMarkerDynamic",
    c"nvnCommandBufferInsertDebugMarker", // 13 Sentinels
    c"nvnCommandBufferPushDebugGroup",    // Super Mario 3D World + Bowser's Fury (NVN 53)
    c"nvnCommandBufferPushDebugGroupStatic",
    c"nvnCommandBufferPopDebugGroupId",
    c"nvnCommandBufferInsertDebugMarkerStatic",
    c"nvnCommandBufferSetComputeWorkloadPriority",
    c"nvnCommandBufferSetGraphicsWorkloadPriority",
    c"nvnCommandBufferBindShadingRateImage",
    c"nvnCommandBufferSetShadingRatePaletteMode",
    c"nvnCommandBufferShadingRateImagePalette",
    c"nvnWindowFinalize",
    // Memory is one, and the tracker sees the writes.
    c"nvnTextureFlushTexels",
    c"nvnTextureInvalidateTexels",
    // One Vulkan queue runs all submissions in order, and keeps no totals (Village in the Shade resets them every frame).
    c"nvnQueueFlush",
    c"nvnQueueResetMemoryUsageCounts",
    c"nvnQueueBuilderSetQueuePriority",
    c"nvnQueueBuilderSetPrimaryQueue",
    // Only for NVN's debugging tools.
    c"nvnTextureSetDebugLabel",
    c"nvnSamplerSetDebugLabel",
    c"nvnWindowSetDebugLabel",
    c"nvnTexturePoolSetDebugLabel",
    c"nvnSamplerPoolSetDebugLabel",
    c"nvnQueueSetDebugLabel",
    c"nvnSyncSetDebugLabel",
    c"nvnProgramSetDebugLabel",
    c"nvnCommandBufferSetDebugLabel",
];

extern "C" fn nothing() {}

/// The entries of `nvn_entry.S`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnEntries {
    pub unimplemented: *const c_void,
    pub big_stack: *const c_void,
    pub profiled: *const c_void,
}
// SAFETY: functions, which stay.
unsafe impl Send for PnNvnEntries {}
// SAFETY: as above.
unsafe impl Sync for PnNvnEntries {}

static ENTRIES: OnceLock<PnNvnEntries> = OnceLock::new();

fn index_of(name: &CStr) -> Option<usize> {
    static AT: OnceLock<HashMap<&CStr, usize>> = OnceLock::new();
    let at = AT.get_or_init(|| (0..PN_NVN_NAMES).map(|i| (name_of(i), i)).collect());
    at.get(name).copied()
}

fn name_of(i: usize) -> &'static CStr {
    // SAFETY: a C string that stays.
    unsafe { CStr::from_ptr(nvn_names[i].0) }
}

fn is_recorded(name: &CStr) -> bool {
    name.to_bytes().starts_with(b"nvnCommandBuffer")
}

/// What each name gets.
struct Filled {
    slot: [*const c_void; PN_NVN_NAMES],
    big: [*const c_void; PN_NVN_NAMES],
    profiled: [*const c_void; PN_NVN_NAMES],
    /// The implementations, those of them on the large stack, and the empty ones.
    counts: (usize, usize, usize),
}

/// A misspelled name or one with two implementations is an error of this program, found at every start.
fn fill<'a>(
    of: impl Iterator<Item = (&'a CStr, *const c_void)>,
    entries: &PnNvnEntries,
    profile: bool,
) -> Result<Filled, String> {
    let none = [std::ptr::null(); PN_NVN_NAMES];
    let mut made = Filled {
        slot: none,
        big: none,
        profiled: none,
        counts: (0, 0, EMPTY.len()),
    };
    let empty = nothing as *const c_void;
    for (name, call) in of.chain(EMPTY.map(|name| (name, empty))) {
        let i = index_of(name).ok_or_else(|| format!("{name:?} is not in names.txt"))?;
        if !made.slot[i].is_null() {
            return Err(format!("{name:?} is defined twice"));
        }
        made.slot[i] = call;
        made.counts.0 += usize::from(call != empty);
    }
    for i in 0..PN_NVN_NAMES {
        let name = name_of(i);
        if made.slot[i].is_null() {
            made.slot[i] = entries.unimplemented;
            continue;
        }
        if made.slot[i] != empty && !is_recorded(name) {
            made.big[i] = std::mem::replace(&mut made.slot[i], entries.big_stack);
            made.counts.1 += 1;
        }
        // The present includes the wait for the display.
        if profile && name != c"nvnQueuePresentTexture" {
            made.profiled[i] = std::mem::replace(&mut made.slot[i], entries.profiled);
        }
    }
    Ok(made)
}

/// Fills the slots, before the game runs: `c` are the `n` implementations of the C files.
///
/// # Safety
/// `c`, unless `n` is 0, and `entries` must point to them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_slots_fill(
    c: *const PnNvnImpl,
    n: usize,
    entries: *const PnNvnEntries,
    profile: bool,
) {
    // SAFETY: the caller's contract.
    let (c, entries) = unsafe { (given(c, n as i32), *entries) };
    let all = [c].into_iter().chain(TABLES).flatten();
    // SAFETY: C strings that stay.
    let all = all.map(|i| (unsafe { CStr::from_ptr(i.name) }, i.call));
    let made = match fill(all, &entries, profile) {
        Ok(made) => made,
        Err(why) => panic!("NVN implementation {why}"),
    };
    // SAFETY: nothing runs yet that reads them.
    unsafe {
        for (i, &call) in made.slot.iter().enumerate() {
            nvn_slot[i] = PnNvnSlot { cnt: 0, call };
        }
        nvn_big_real = made.big;
        nvn_real = made.profiled;
    }
    let _ = ENTRIES.set(entries);
    let (ours, big, empty) = made.counts;
    log(format_args!(
        "[nvn] null device: {PN_NVN_NAMES} names, {} implemented ({ours} semantic + {empty} empty, {big} of them on the large host stack), the other {} go to the red-reporting stub",
        ours + empty,
        PN_NVN_NAMES - ours - empty
    ));
}

/// The function a game gets for a name; null for one there is not.
///
/// # Safety
/// `name` must be null or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_lookup(name: *const c_char, counted: bool) -> *const c_void {
    // SAFETY: the caller's contract.
    let name = (!name.is_null()).then(|| unsafe { CStr::from_ptr(name) });
    let Some(i) = name.and_then(index_of) else {
        let name = name.map_or("(null)".into(), CStr::to_string_lossy);
        log(format_args!(
            "[RED] NVN address lookup of an unknown name: {name}"
        ));
        return std::ptr::null();
    };
    // SAFETY: filled before the game runs, and not changed after.
    let call = unsafe { nvn_slot[i].call };
    let by_slot = ENTRIES.get().is_none_or(|e| {
        [
            e.unimplemented,
            e.big_stack,
            e.profiled,
            nothing as *const c_void,
        ]
        .contains(&call)
    });
    if counted || by_slot {
        thunk(i, counted).unwrap_or(call)
    } else {
        call
    }
}

/// An unimplemented function was called: the first time each, its name and arguments (`nvn_entry.S`).
///
/// # Safety
/// `slot` must be one of [`nvn_slot`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_unimpl_c(slot: *const PnNvnSlot, x0: u64, x1: u64, x2: u64) -> u64 {
    static SAID: [AtomicBool; PN_NVN_NAMES] = [const { AtomicBool::new(false) }; PN_NVN_NAMES];
    let i = (slot.addr() - (&raw const nvn_slot).addr()) / size_of::<PnNvnSlot>();
    if !SAID[i].swap(true, Relaxed) {
        log(format_args!(
            "[RED] NVN unimplemented function called: {} (x0={} x1={} x2={})",
            name_of(i).to_string_lossy(),
            Hex(x0),
            Hex(x1),
            Hex(x2)
        ));
    }
    0
}

/// The thunk of slot `i`.
#[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
fn thunk(i: usize, counted: bool) -> Option<*const c_void> {
    unsafe extern "C" {
        static pn_nvn_thunks: [[u32; PLAIN]; PN_NVN_NAMES];
        static pn_nvn_counting_thunks: [[u32; COUNTING]; PN_NVN_NAMES];
    }
    // SAFETY: addresses inside the two tables below.
    Some(unsafe {
        if counted {
            (&raw const pn_nvn_counting_thunks[i]).cast()
        } else {
            (&raw const pn_nvn_thunks[i]).cast()
        }
    })
}

/// Only the phones' builds have the entries that need one.
#[cfg(not(all(target_arch = "aarch64", not(target_vendor = "apple"))))]
fn thunk(_: usize, _: bool) -> Option<*const c_void> {
    None
}

/// The instructions of a thunk.
#[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
const PLAIN: usize = 4;
#[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
const COUNTING: usize = 6;

// A tail jump with the slot's address in `x16`: the arguments, the stack and the return address stay the game's. The counting
// needs ARMv8.1's atomics, which no phone the host runs on is without.
#[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
std::arch::global_asm!(
    ".pushsection .text.pn_nvn_thunks, \"ax\", @progbits",
    ".p2align 4",
    ".hidden pn_nvn_thunks",
    ".globl pn_nvn_thunks",
    "pn_nvn_thunks:",
    ".set .Lpn_nvn_at, 0",
    ".rept {names}",
    "adrp x16, {slot} + .Lpn_nvn_at",
    "add x16, x16, :lo12:{slot} + .Lpn_nvn_at",
    "ldr x17, [x16, #8]",
    "br x17",
    ".set .Lpn_nvn_at, .Lpn_nvn_at + 16",
    ".endr",
    ".arch_extension lse",
    ".hidden pn_nvn_counting_thunks",
    ".globl pn_nvn_counting_thunks",
    "pn_nvn_counting_thunks:",
    ".set .Lpn_nvn_at, 0",
    ".rept {names}",
    "adrp x16, {slot} + .Lpn_nvn_at",
    "add x16, x16, :lo12:{slot} + .Lpn_nvn_at",
    "mov x17, #1",
    "stadd x17, [x16]",
    "ldr x17, [x16, #8]",
    "br x17",
    ".set .Lpn_nvn_at, .Lpn_nvn_at + 16",
    ".endr",
    ".arch_extension nolse",
    ".popsection",
    names = const PN_NVN_NAMES,
    slot = sym nvn_slot,
);

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: PnNvnEntries = PnNvnEntries {
        unimplemented: 0x10 as _,
        big_stack: 0x20 as _,
        profiled: 0x30 as _,
    };

    #[test]
    fn each_name_has_one_slot() {
        let first = "nvnDeviceBuilderSetDefaults";
        assert_eq!(name_of(0).to_str(), Ok(first));
        assert!((0..PN_NVN_NAMES).all(|i| index_of(name_of(i)) == Some(i)));
        assert_eq!(index_of(c"nvnDevice"), None);
        // The stub finds the name by the slot, the last one too.
        // SAFETY: a slot of the table.
        unsafe {
            assert_eq!(
                nvn_unimpl_c(&raw const nvn_slot[PN_NVN_NAMES - 1], 1, 2, 3),
                0
            )
        };
    }

    #[test]
    fn only_command_buffers_functions_are_called_on_the_games_stack() {
        let (record, make) = (0x100 as *const c_void, 0x200 as *const c_void);
        let ours = [
            (c"nvnCommandBufferBarrier", record),
            (c"nvnTextureInitialize", make),
            (c"nvnQueuePresentTexture", make),
        ];
        let at = |name: &CStr| index_of(name).unwrap();
        let [barrier, texture, present] = ours.map(|(name, _)| at(name));
        let label = at(c"nvnQueueSetDebugLabel");
        let made = fill(ours.into_iter(), &ENTRY, false).unwrap();
        assert_eq!(made.counts, (3, 2, EMPTY.len()));
        assert_eq!(
            (made.slot[barrier], made.big[barrier].is_null()),
            (record, true)
        );
        assert_eq!(
            (made.slot[texture], made.big[texture]),
            (ENTRY.big_stack, make)
        );
        assert_eq!(made.slot[label], nothing as *const c_void);
        assert_eq!(made.slot[0], ENTRY.unimplemented);
        assert!(made.profiled.iter().all(|p| p.is_null()));

        // Timed: the entry calls what the slot had. Not the present.
        let made = fill(ours.into_iter(), &ENTRY, true).unwrap();
        assert_eq!(
            (made.slot[barrier], made.profiled[barrier]),
            (ENTRY.profiled, record)
        );
        assert_eq!(
            (made.slot[texture], made.profiled[texture]),
            (ENTRY.profiled, ENTRY.big_stack)
        );
        assert_eq!(
            (made.slot[present], made.big[present]),
            (ENTRY.big_stack, make)
        );
        assert_eq!(made.slot[0], ENTRY.unimplemented);
    }

    #[test]
    fn a_wrong_table_is_told() {
        let fill = |name| fill([(name, 0x100 as _)].into_iter(), &ENTRY, false).err();
        assert!(
            fill(c"nvnTextureInitialise")
                .unwrap()
                .contains("not in names.txt")
        );
        assert!(
            fill(c"nvnWindowFinalize")
                .unwrap()
                .contains("defined twice")
        );
        assert!(fill(c"nvnTextureInitialize").is_none());
    }

    /// Every implementation of this crate has a name of its own in the list.
    #[test]
    fn this_crates_implementations_have_slots() {
        let ours = TABLES.into_iter().flatten();
        // SAFETY: C strings that stay.
        let ours = ours.map(|i| (unsafe { CStr::from_ptr(i.name) }, i.call));
        assert!(fill(ours, &ENTRY, false).is_ok_and(|made| made.counts.0 > 200));
    }
}
