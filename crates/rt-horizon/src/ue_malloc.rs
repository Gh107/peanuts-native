// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_uemalloc.c and engine/host/ue_malloc_row.h.
//! Where Unreal Engine's allocator is in a main, and which slots of its vtable the host takes. The allocator itself, the
//! observation gate and the log are in [`heap`].
//!
//! A main the rewriter cannot search (Unreal Engine 3 has no FMallocBinned3 name) has a row in its game's profile (`game.tsv`
//! `ue_malloc`, passed as `DM_UE_MALLOC`): `<main build>,<layout>,<object>,<vtable>,<cut>,<cut instruction>`, one per main build.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;

use crate::rows::{c_bytes, fields, hex, lower_hex, rows};

pub mod heap;

/// The slot layouts, by engine version. Common to all: 0 and 1 are the destructors, then come FExec's slots.
///
/// Unreal Engine 5 (Octopath Traveler 0; measured from the vtable and the thread-local callbacks main+0x12e80 and main+0x12ec0,
/// which call +0x30 and +0x50): 2-5 FExec, 6 Malloc, 7 TryMalloc, 8 Realloc, 9 TryRealloc, 10 Free, 11 QuantizeSize,
/// 12 GetAllocationSize, 13 Trim, 14 SetupTLSCachesOnCurrentThread, 15 ClearAndDisableTLSCachesOnCurrentThread,
/// 16 InitializeStatsMetadata, 17 UpdateStats, 18 GetAllocatorStats, 19 DumpAllocatorStats, 20 IsInternallyThreadSafe,
/// 21 ValidateHeap, 22 GetDescriptiveName, 23-25 OnMallocInitialized, OnPreFork, OnPostFork.
pub const PN_UE5: i32 = 0;
/// Unreal Engine 4.26 and 4.27 (DRAGON QUEST VII Reimagined, Pikmin 4, OCTOPATH TRAVELER II) have one FExec slot and no fork
/// callbacks: 2 Exec, 3 Malloc, 4 TryMalloc, 5 Realloc, 6 TryRealloc, 7 Free, 8 QuantizeSize, 9 GetAllocationSize, 10 Trim, 11 and
/// 12 the TLS cache calls, 13 InitializeStatsMetadata, 14 UpdateStats, 15 GetAllocatorStats, 16 DumpAllocatorStats,
/// 17 IsInternallyThreadSafe, 18 ValidateHeap, 19 GetDescriptiveName, 20 OnMallocInitialized (main+0x5e4c0e8: TryMalloc and
/// TryRealloc call +0x18 and +0x28, GCreateMalloc calls +0x88 and +0xa0; Free is main+0x10, which reads the pool base as
/// GetAllocationSize does). OCTOPATH TRAVELER II's vtable has no OnMallocInitialized, so the 21st word copied is the next vtable's
/// offset to top, which nothing calls.
pub const PN_UE4_27: i32 = 1;
/// Unreal Engine 5.6 (FINAL FANTASY RESONANCE) adds MallocZeroed and TryMallocZeroed after Free, two TLS cache calls after the
/// setup and two cached-memory queries at the end: 2-5 FExec, 6-10 as Unreal Engine 5, 11 MallocZeroed, 12 TryMallocZeroed,
/// 13 QuantizeSize, 14 GetAllocationSize, 15 Trim, 16 SetupTLSCachesOnCurrentThread, 17 MarkTLSCachesAsUsedOnCurrentThread,
/// 18 MarkTLSCachesAsUnusedOnCurrentThread, 19 ClearAndDisableTLSCachesOnCurrentThread, 20 InitializeStatsMetadata,
/// 21 UpdateStats, 22 GetAllocatorStats, 23 DumpAllocatorStats, 24 IsInternallyThreadSafe, 25 ValidateHeap,
/// 26 GetDescriptiveName, 27-29 OnMallocInitialized, OnPreFork, OnPostFork, 30 and 31 the free cached memory sizes
/// (main+0x67df800; the base FMalloc vtable main+0x67dff48 has 0 for the three pure slots 6, 8 and 10, its 7 and 9 call +0x30 and
/// +0x40, and its 11 and 12 are one function: +0x30, then memset). The zeroed slots keep the guest's function, which calls Malloc
/// through the vtable.
pub const PN_UE5_6: i32 = 2;
/// Unreal Engine 3 (Batman: Arkham Knight, with a backported binned allocator) takes 32-bit sizes and has no Try* slots: 2 Exec,
/// 3 QuantizeSize, 4 Malloc, 5 Realloc, 6 Free (call sites by vtable offset: 4, 5 and 6 at 8090, 8423 and 20308; malloc
/// main+0xb2e3d0 calls +0x20 with alignment 16), 13 the TLS cache flush, 14 IsInternallyThreadSafe (1), 20 GetAllocationSize
/// (stores a 32-bit size), 21 the TLS cache setup, 22 Trim (main+0x329a408).
pub const PN_UE3: i32 = 3;
/// Unreal Engine 4.20 (BORDERLANDS 3) has no TryMalloc and TryRealloc, which came later in Unreal Engine 4: 2 Exec, 3 Malloc,
/// 4 Realloc, 5 Free, 6 QuantizeSize, 7 GetAllocationSize, 8 Trim, 9 and 10 the TLS cache calls, 11 InitializeStatsMetadata,
/// 12 UpdateStats, 13 GetAllocatorStats, 14 DumpAllocatorStats, 15 IsInternallyThreadSafe, 16 ValidateHeap, 17 GetDescriptiveName.
/// Measured on its update main from the game's own FMemory wrappers: slot 3 is called with (size, 0) from FMemory::Malloc, slot 5
/// with one pointer from FMemory::Free; slots 11-13 are a bare ret, 15 and 16 return 1. Slot 5 read as Realloc made every Free
/// pass its pointer as a size (the first call aborted the fit-out on a 2^57-byte Realloc), so the order matters.
pub const PN_UE4_20: i32 = 4;

/// The most words of a vtable any layout has.
pub const PN_UE_SLOTS: usize = 32;

/// The longest `DM_UE_MALLOC`, its 0 included.
const SPEC_SIZE: usize = 1024;

/// What the host puts in one layout's slots; every other slot keeps the guest's own function.
struct Layout {
    /// As a profile's row spells it.
    name: &'static CStr,
    /// The slot of the name getter (GetDescriptiveName), which the rewriter reports. None: the engine has no name to find.
    getter: Option<u32>,
    /// The words of the vtable.
    slots: usize,
    malloc: usize,
    try_malloc: Option<usize>,
    realloc: usize,
    try_realloc: Option<usize>,
    free: usize,
    quantize_size: usize,
    allocation_size: usize,
    /// Trim, the thread-local cache calls and DumpAllocatorStats: the host has nothing to do there.
    nothing: &'static [usize],
    /// Sizes are 32 bits wide, as arguments and as results.
    size32: bool,
}

/// By the numbers above.
static LAYOUTS: [Layout; 5] = [
    Layout {
        name: c"UE5",
        getter: Some(22),
        slots: 26,
        malloc: 6,
        try_malloc: Some(7),
        realloc: 8,
        try_realloc: Some(9),
        free: 10,
        quantize_size: 11,
        allocation_size: 12,
        nothing: &[13, 14, 15, 19],
        size32: false,
    },
    Layout {
        name: c"UE4_27",
        getter: Some(19),
        slots: 21,
        malloc: 3,
        try_malloc: Some(4),
        realloc: 5,
        try_realloc: Some(6),
        free: 7,
        quantize_size: 8,
        allocation_size: 9,
        nothing: &[10, 11, 12, 16],
        size32: false,
    },
    Layout {
        name: c"UE5_6",
        getter: Some(26),
        slots: 32,
        malloc: 6,
        try_malloc: Some(7),
        realloc: 8,
        try_realloc: Some(9),
        free: 10,
        quantize_size: 13,
        allocation_size: 14,
        nothing: &[15, 16, 17, 18, 19, 23],
        size32: false,
    },
    Layout {
        name: c"UE3",
        getter: None,
        slots: 25,
        malloc: 4,
        try_malloc: None,
        realloc: 5,
        try_realloc: None,
        free: 6,
        quantize_size: 3,
        allocation_size: 20,
        nothing: &[13, 21, 22],
        size32: true,
    },
    Layout {
        name: c"UE4_20",
        getter: Some(17),
        slots: 18,
        malloc: 3,
        try_malloc: None,
        realloc: 4,
        try_realloc: None,
        free: 5,
        quantize_size: 6,
        allocation_size: 7,
        nothing: &[8, 9, 10, 14],
        size32: false,
    },
];

fn layout(number: i32) -> Option<&'static Layout> {
    LAYOUTS.get(usize::try_from(number).ok()?)
}

/// Where a main has the allocator, as offsets in main.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnUeRow {
    /// The slot layout (`PN_UE5` and the others).
    pub layout: i32,
    /// The instruction the rewriter's cut leaves; 0 where the rewriter's own rule found the place.
    pub cut_insn: u32,
    pub obj: u64,
    pub vtable: u64,
    pub cut: u64,
}

/// Where main's segments are, as offsets in main; 0 for what the rewriter's table does not name.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnUeMain {
    pub text_end: u64,
    pub ro_off: u64,
    pub data_off: u64,
    pub size: u64,
}

/// The host's functions for a vtable; NULL for one its layouts have no slot for. `allocation_size` is GetAllocationSize, `nothing`
/// one that does nothing.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnUeFns {
    pub malloc: *const c_void,
    pub try_malloc: *const c_void,
    pub realloc: *const c_void,
    pub try_realloc: *const c_void,
    pub free: *const c_void,
    pub quantize_size: *const c_void,
    pub allocation_size: *const c_void,
    pub nothing: *const c_void,
}

/// A malformed spec.
#[derive(Debug, PartialEq, Eq)]
struct Malformed;

/// One row: its main build and the place.
fn row(text: &[u8]) -> Option<(&[u8], PnUeRow)> {
    let [build, name, obj, vtable, cut, insn] = fields(text)?;
    if build.len() != 32 || !lower_hex(build) {
        return None;
    }
    let layout = LAYOUTS.iter().position(|l| l.name.to_bytes() == name)?;
    let number = |s: &[u8]| hex(s).filter(|_| s.len() <= 18);
    let row = PnUeRow {
        layout: layout as i32,
        cut_insn: u32::try_from(number(insn)?).ok().filter(|&w| w != 0)?,
        obj: number(obj)?,
        vtable: number(vtable)?,
        cut: number(cut)?,
    };
    aligned(&row).then_some((build, row))
}

fn aligned(row: &PnUeRow) -> bool {
    (row.obj | row.vtable) % 8 == 0 && row.cut % 4 == 0
}

/// The row of `build`. Any malformed row, or a second one for a build, refuses the whole spec whichever build asks, so a typo
/// never passes as "not this build".
fn find(spec: &[u8], build: &[u8]) -> Result<Option<PnUeRow>, Malformed> {
    if spec.len() >= SPEC_SIZE {
        return Err(Malformed);
    }
    let mut found = None;
    for (i, text) in rows(spec).enumerate() {
        let (id, place) = row(text).ok_or(Malformed)?;
        if rows(spec).take(i).any(|earlier| earlier.starts_with(id)) {
            return Err(Malformed);
        }
        if id == build {
            found = Some(place);
        }
    }
    Ok(found)
}

/// Why the row does not fit main: the cut is in main's code, the whole vtable past the code and the object in the data, all
/// inside the image.
fn misfit(row: &PnUeRow, image: &PnUeMain) -> Option<&'static CStr> {
    let Some(layout) = layout(row.layout) else {
        return Some(c"its slot layout is not known");
    };
    if image.text_end < 4
        || image.ro_off == 0
        || image.data_off == 0
        || image.text_end > image.size
        || image.data_off > image.size
    {
        return Some(c"main has no segment table from the rewriter");
    }
    if row.cut > image.text_end - 4 {
        return Some(c"its cut is not in main's code");
    }
    if row.vtable < image.ro_off
        || image
            .size
            .checked_sub(row.vtable)
            .is_none_or(|left| left / 8 < layout.slots as u64)
    {
        return Some(c"its vtable is not in main's read-only or data segments");
    }
    if row.obj < image.data_off || image.size.checked_sub(row.obj).is_none_or(|left| left < 8) {
        return Some(c"its object is not in main's data");
    }
    None
}

fn reason(why: Option<&'static CStr>) -> *const c_char {
    why.map_or(ptr::null(), CStr::as_ptr)
}

/// The layout whose name getter is at `slot`, as the rewriter reports it; -1 for none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_ue_layout_at(slot: u32) -> i32 {
    LAYOUTS
        .iter()
        .position(|l| l.getter == Some(slot))
        .map_or(-1, |i| i as i32)
}

/// A layout's name as a profile's row spells it; "?" for a number that is none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_ue_layout_name(number: i32) -> *const c_char {
    layout(number).map_or(c"?", |l| l.name).as_ptr()
}

/// The profile's row for main build `build`: 1 with it in `out`, 0 when `spec` (which may be NULL) has none for this build, -1
/// when the spec is malformed. `out` is written only with a 1.
///
/// # Safety
/// `spec` and `build` are NULL or C strings, `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ue_row(
    spec: *const c_char,
    build: *const c_char,
    out: *mut PnUeRow,
) -> c_int {
    // SAFETY: C strings by the contract, read only during this call.
    let (spec, build) = unsafe { (c_bytes(spec), c_bytes(build)) };
    match find(spec, build) {
        Ok(Some(row)) => {
            // SAFETY: writable by the contract.
            unsafe { out.write(row) };
            1
        }
        Ok(None) => 0,
        Err(Malformed) => -1,
    }
}

/// Why the row does not fit main, for the log; NULL when it does.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_ue_row_misfit(row: PnUeRow, image: PnUeMain) -> *const c_char {
    reason(misfit(&row, &image))
}

/// The rewriter's cut of Unreal Engine 3's GMalloc setup (`patch_nso.py` ue3_gmalloc_sites; the fixups' `UE3_GMALLOC_OBJ`, `_VT`
/// and `_CUT`) as a row in `out`, held to what a profile's row is: NULL when it fits main, else why not.
///
/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ue_rule_row(
    obj: u64,
    vtable: u64,
    cut: u64,
    image: PnUeMain,
    out: *mut PnUeRow,
) -> *const c_char {
    let row = PnUeRow {
        layout: PN_UE3,
        cut_insn: 0,
        obj,
        vtable,
        cut,
    };
    // SAFETY: writable by the contract.
    unsafe { out.write(row) };
    if obj == 0 || vtable == 0 || cut == 0 || !aligned(&row) {
        return c"the rewriter's cut is not aligned".as_ptr();
    }
    reason(misfit(&row, &image))
}

/// The vtable the host puts in the allocator's object: the guest's, with the host's functions in the slots of the layout;
/// `narrow` are the ones that take and give 32-bit sizes. Returns the words written, 0 for a layout that is none.
///
/// # Safety
/// `guest` has the words of the layout's vtable, `out` room for `PN_UE_SLOTS`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ue_vtable(
    number: i32,
    guest: *const *const c_void,
    wide: &PnUeFns,
    narrow: &PnUeFns,
    out: *mut *const c_void,
) -> usize {
    let Some(l) = layout(number) else {
        return 0;
    };
    let fns = if l.size32 { narrow } else { wide };
    // SAFETY: both have the layout's words by the contract, at most PN_UE_SLOTS (a test holds the table to it).
    let out = unsafe {
        ptr::copy(guest, out, l.slots);
        std::slice::from_raw_parts_mut(out, l.slots)
    };
    out[l.malloc] = fns.malloc;
    out[l.realloc] = fns.realloc;
    out[l.free] = fns.free;
    out[l.quantize_size] = fns.quantize_size;
    out[l.allocation_size] = fns.allocation_size;
    if let Some(slot) = l.try_malloc {
        out[slot] = fns.try_malloc;
    }
    if let Some(slot) = l.try_realloc {
        out[slot] = fns.try_realloc;
    }
    for &slot in l.nothing {
        out[slot] = fns.nothing;
    }
    l.slots
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: &str = "00112233445566778899aabbccddeeff";
    const C: &str = "0123456789abcdef0123456789abcdef";
    const PLACE: &str = "UE3,0x51818c0,0x329a408,0x192ec14,0x140004a4";

    fn ask(spec: &str, build: &str) -> Result<Option<PnUeRow>, Malformed> {
        find(spec.as_bytes(), build.as_bytes())
    }

    #[test]
    fn a_build_gets_its_own_row() {
        let row = PnUeRow {
            layout: PN_UE3,
            cut_insn: 0x1400_04a4,
            obj: 0x51818c0,
            vtable: 0x329a408,
            cut: 0x192ec14,
        };
        assert_eq!(ask(&format!("{B},{PLACE}"), B), Ok(Some(row)));
        assert_eq!(ask(&format!("{B},{PLACE}"), C), Ok(None));
        assert_eq!(ask("", B), Ok(None));
        let two = format!("{C},UE5,0x10,0x20,0x30,0xd503201f;{B},UE4_20,0x18,0x28,0x34,0x1");
        assert_eq!(
            ask(&two, B),
            Ok(Some(PnUeRow {
                layout: PN_UE4_20,
                cut_insn: 1,
                obj: 0x18,
                vtable: 0x28,
                cut: 0x34
            }))
        );
        assert_eq!(ask(&two, C).map(|r| r.map(|r| r.layout)), Ok(Some(PN_UE5)));
    }

    #[test]
    fn a_malformed_row_refuses_the_spec_for_every_build() {
        let bad = [
            format!("{B},UE3,0x51818c0,0x329a408,0x192ec14"),
            format!("{B},{PLACE},0x1"),
            format!("{B},UE3,0x51818c0,,0x192ec14,0x140004a4"),
            format!("{B},ue3,0x51818c0,0x329a408,0x192ec14,0x140004a4"),
            format!("{B},UE9,0x51818c0,0x329a408,0x192ec14,0x140004a4"),
            format!("{},{PLACE}", B.to_uppercase()),
            format!("{},{PLACE}", &B[1..]),
            format!("{B},UE3,51818c0,0x329a408,0x192ec14,0x140004a4"),
            format!("{B},UE3,0x,0x329a408,0x192ec14,0x140004a4"),
            format!("{B},UE3,0x51818c0 ,0x329a408,0x192ec14,0x140004a4"),
            format!("{B},UE3,0x10000000000000000,0x329a408,0x192ec14,0x140004a4"),
            format!("{B},UE3,0x00000000051818c00,0x329a408,0x192ec14,0x140004a4"),
            format!("{B},UE3,0x51818c0,0x329a408,0x192ec14,0x1140004a4"),
            format!("{B},UE3,0x51818c0,0x329a408,0x192ec14,0x0"),
            format!("{B},UE3,0x51818c4,0x329a408,0x192ec14,0x140004a4"),
            format!("{B},UE3,0x51818c0,0x329a40c,0x192ec14,0x140004a4"),
            format!("{B},UE3,0x51818c0,0x329a408,0x192ec16,0x140004a4"),
            format!("{B},{PLACE};{B},{PLACE}"),
            format!("{C},{PLACE};garbage"),
        ];
        for spec in bad {
            assert_eq!(ask(&spec, B), Err(Malformed), "{spec}");
            assert_eq!(ask(&spec, C), Err(Malformed), "{spec}");
        }
    }

    #[test]
    fn a_spec_has_room_for_its_0() {
        let padded = |n| format!("{:;<n$}", format!("{B},{PLACE}"));
        assert!(ask(&padded(SPEC_SIZE - 1), B).is_ok_and(|r| r.is_some()));
        assert_eq!(ask(&padded(SPEC_SIZE), B), Err(Malformed));
    }

    #[test]
    fn a_row_fits_inside_mains_segments() {
        let image = PnUeMain {
            text_end: 0x1000,
            ro_off: 0x1000,
            data_off: 0x2000,
            size: 0x3000,
        };
        let ok = PnUeRow {
            layout: PN_UE3,
            cut_insn: 1,
            obj: 0x2000,
            vtable: 0x1000,
            cut: 0xffc,
        };
        let vtable_end = 0x3000 - 25 * 8;
        for row in [
            ok,
            PnUeRow {
                vtable: vtable_end,
                ..ok
            },
            PnUeRow { obj: 0x2ff8, ..ok },
        ] {
            assert_eq!(misfit(&row, &image), None);
        }
        let bad = [
            PnUeRow { cut: 0x1000, ..ok },
            PnUeRow {
                vtable: 0xff8,
                ..ok
            },
            PnUeRow {
                vtable: vtable_end + 8,
                ..ok
            },
            PnUeRow {
                vtable: u64::MAX - 7,
                ..ok
            },
            PnUeRow { obj: 0x1ff8, ..ok },
            PnUeRow { obj: 0x3000, ..ok },
            PnUeRow {
                obj: u64::MAX - 7,
                ..ok
            },
            PnUeRow { layout: 5, ..ok },
            PnUeRow { layout: -1, ..ok },
        ];
        for row in bad {
            assert!(misfit(&row, &image).is_some(), "{row:?}");
        }
        assert!(
            misfit(
                &ok,
                &PnUeMain {
                    text_end: 0,
                    ro_off: 0,
                    data_off: 0,
                    ..image
                }
            )
            .is_some()
        );
        assert!(
            misfit(
                &ok,
                &PnUeMain {
                    data_off: 0x4000,
                    ..image
                }
            )
            .is_some()
        );
    }

    #[test]
    fn the_rewriters_cut_is_held_to_the_same() {
        let image = PnUeMain {
            text_end: 0x1000,
            ro_off: 0x1000,
            data_off: 0x2000,
            size: 0x3000,
        };
        let ask = |obj, vtable, cut| {
            let mut out = PnUeRow::default();
            // SAFETY: `out` is a row of this test's.
            let why = unsafe { pn_hz_ue_rule_row(obj, vtable, cut, image, &mut out) };
            (why.is_null(), out)
        };
        assert_eq!(
            ask(0x2000, 0x1000, 0xffc),
            (
                true,
                PnUeRow {
                    layout: PN_UE3,
                    cut_insn: 0,
                    obj: 0x2000,
                    vtable: 0x1000,
                    cut: 0xffc
                }
            )
        );
        for (obj, vtable, cut) in [
            (0x2004, 0x1000, 0xffc),
            (0x2000, 0x1004, 0xffc),
            (0x2000, 0x1000, 0xffe),
            (0x2000, 0x1000, 0),
            (0x2000, 0x1000, 0x1000),
            (0x1ff8, 0x1000, 0xffc),
        ] {
            assert!(!ask(obj, vtable, cut).0, "{obj:#x} {vtable:#x} {cut:#x}");
        }
    }

    #[test]
    fn the_layout_numbers_and_the_table_agree() {
        for (number, name) in [
            (PN_UE5, c"UE5"),
            (PN_UE4_27, c"UE4_27"),
            (PN_UE5_6, c"UE5_6"),
            (PN_UE3, c"UE3"),
            (PN_UE4_20, c"UE4_20"),
        ] {
            assert_eq!(layout(number).map(|l| l.name), Some(name));
        }
        assert_eq!(
            [22, 19, 26, 17, 20].map(|slot| pn_hz_ue_layout_at(slot)),
            [PN_UE5, PN_UE4_27, PN_UE5_6, PN_UE4_20, -1]
        );
        for l in &LAYOUTS {
            assert!(l.slots <= PN_UE_SLOTS);
        }
    }

    #[test]
    fn a_vtable_keeps_the_guests_other_slots() {
        let at = |n: usize| ptr::without_provenance::<c_void>(n);
        let set = |n: usize| PnUeFns {
            malloc: at(n),
            try_malloc: at(n + 1),
            realloc: at(n + 2),
            try_realloc: at(n + 3),
            free: at(n + 4),
            quantize_size: at(n + 5),
            allocation_size: at(n + 6),
            nothing: at(n + 7),
        };
        let guest: [_; PN_UE_SLOTS] = std::array::from_fn(|i| at(i + 1));
        let mut out = [ptr::null(); PN_UE_SLOTS];
        // SAFETY: both arrays have PN_UE_SLOTS words.
        let n = unsafe {
            pn_hz_ue_vtable(
                PN_UE3,
                guest.as_ptr(),
                &set(100),
                &set(200),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(n, 25);
        let got = out.map(|p| p.addr());
        assert_eq!(got[..8], [1, 2, 3, 205, 200, 202, 204, 8]);
        assert_eq!(
            (got[13], got[20], got[21], got[22], got[24], got[25]),
            (207, 206, 207, 207, 25, 0)
        );
        // SAFETY: as above.
        assert_eq!(
            unsafe { pn_hz_ue_vtable(9, guest.as_ptr(), &set(1), &set(1), out.as_mut_ptr()) },
            0
        );
    }
}
