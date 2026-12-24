// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/fpslocker_rows.h.
//! The rows of a game's profile that say where a main keeps its frame rate limits, by main build (`hle_fpslock.c`, which writes
//! the places; `fps_memory` has what the memory rows write).
//!
//! - Memory rows (`game.tsv` `fpslocker` and `fps_memory`, passed as `DM_FPSLOCKER`), reviewed operations of FPSLocker's
//!   Warehouse: `<main build>,<kind>,<path>,<copies>,<value>`. No row holds an expression to work out.
//! - Engine limits (`fps_lock`, `DM_FPS_LOCK_ROWS`), which follow the frame rate cap with guards of their own:
//!   `<main build>,<kind>,<path>,<copies>,<scale>,<name in the log>`.
//! - The floor of a game's own dynamic resolution (`drs_floor`, `DM_DRS_FLOOR_ROWS`), one per build:
//!   `<main build>,@0x<place>,0x<floor as f32 bits>,<check>[/<check>...],<name in the log>`, a check `@0x<offset>=0x<word or
//!   doubleword>`.
//!
//! A path is `@0x<offset in main>`, `%0x<offset in the plan's data page>` (memory rows only), or `0x<global>/0x<offset>...`: the
//! pointer at main + global, then a pointer at each offset but the last, which is the field's.
//!
//! One malformed row refuses all of a spec, whichever build it is for, so a typo never passes as "not this build".

use std::ffi::{c_char, c_int};

use crate::rows::{c_bytes, fields, hex, lower_hex, rows};

/// The most rows one build has.
pub const PN_FPS_ROWS: usize = 16;
/// The bytes of a row's name in the log, its 0 included.
pub const PN_FPS_NAME: usize = 48;
/// The most checks of a dynamic resolution row.
pub const PN_DRS_CHECKS: usize = 8;

/// The longest spec, its 0 included.
const SPEC_SIZE: usize = 4096;

/// What a memory row writes, or reads.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnFpwKind {
    #[default]
    None,
    ZeroI32,
    TargetF32,
    /// The milliseconds of a frame.
    FrameMsF32,
    /// The same, cut to two decimals.
    FrameMs2F32,
    /// The display's refreshes a frame.
    VsyncU32,
    InverseF32,
    FrameScaledF32,
    TargetScaledF32,
    /// The seconds of the frame before times the first factor, between the rate's own and the second factor.
    TimeRatioF32,
    /// Never written: a flag of the game's own that sets its rate.
    FlagCapU8,
    TargetI32,
    ZeroU16,
    /// A ratio and seconds in one doubleword, written by `fpslocker_rows.h`.
    TimeStepPair,
    ConstantI32,
    /// The first factor over the seconds of the frame before, within the same limits.
    ElapsedFpsF32,
    /// Never written, as `FlagCapU8`.
    FlagCapU32Gt,
    StepTicksU32,
    TargetOffsetF32,
    FrameOffsetMsF32,
    /// One less than `VsyncU32`.
    VsyncIndexU32,
    /// `VsyncU32` at any rate, at least 1.
    VsyncFloorU32,
    ZeroU8,
}

/// A memory row.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnFpwRow {
    /// From main, or from the plan's data page (`aux`): the field itself (`direct`), else a pointer that `chain` goes on from.
    pub offset: u64,
    pub chain: [u64; 4],
    pub nchain: u32,
    pub kind: PnFpwKind,
    /// Consecutive copies of the field.
    pub copies: u32,
    pub direct: bool,
    pub aux: bool,
    /// The two factors of the kinds that take them.
    pub a: f32,
    pub b: f32,
    /// step_ticks_u32: the ticks a second, and the longest step in ticks (1: a fixed step).
    pub ticks: u32,
    pub ticks_max: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnFpwRows {
    pub row: [PnFpwRow; PN_FPS_ROWS],
    pub n: u32,
}

/// What an engine limit's field holds, as `hle_fpslock.c` numbers it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnFpsKind {
    #[default]
    FpsF32,
    VsyncsI32,
    MsF32,
    FpsI32,
    TicksU32,
    SecsF32,
    ModeU32,
    FpsF64,
    MinVsyncsI32,
    /// A framework's step count: the profile's `fps_steps` rows, never a row here.
    StepsI32,
    ExtraVsyncsU8,
    IntervalI32,
    IntervalModeU32,
}

/// An engine limit.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnFpsLockRow {
    pub what: [c_char; PN_FPS_NAME],
    /// The global pointer in main, 0 for a field in main itself.
    pub ptr_off: u64,
    pub field: u32,
    /// The ticks a second of a ticks row, 0 for every other kind.
    pub scale: u32,
    pub kind: PnFpsKind,
    pub copies: u8,
    pub nderef: u8,
    pub deref: [u16; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnFpsLockRows {
    pub row: [PnFpsLockRow; PN_FPS_ROWS],
    pub n: u32,
}

/// What main has at `off`: `width` bytes, 4 or 8.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnDrsCheck {
    pub off: u32,
    pub width: u8,
    pub want: u64,
}

/// A dynamic resolution floor: the controller's least scale is at main + `place`, its greatest after it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnDrsFloor {
    pub what: [c_char; PN_FPS_NAME],
    pub place: u32,
    pub floor_bits: u32,
    pub nchecks: u32,
    pub check: [PnDrsCheck; PN_DRS_CHECKS],
}

const NO_LOCK: PnFpsLockRow = PnFpsLockRow {
    what: [0; PN_FPS_NAME],
    ptr_off: 0,
    field: 0,
    scale: 0,
    kind: PnFpsKind::FpsF32,
    copies: 0,
    nderef: 0,
    deref: [0; 3],
};
const NO_LOCKS: PnFpsLockRows = PnFpsLockRows {
    row: [NO_LOCK; PN_FPS_ROWS],
    n: 0,
};
const NO_FLOOR: PnDrsFloor = PnDrsFloor {
    what: [0; PN_FPS_NAME],
    place: 0,
    floor_bits: 0,
    nchecks: 0,
    check: [PnDrsCheck {
        off: 0,
        width: 0,
        want: 0,
    }; PN_DRS_CHECKS],
};

/// A malformed spec.
#[derive(Debug, PartialEq, Eq)]
struct Malformed;

/// The last field of a memory row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    /// `0`: the kind takes none.
    None,
    /// `<a>:<b>`, two factors above 0.
    Factors,
    /// `<a>` added to the rate, `<b>` a factor.
    Offset,
    /// `<a>` the whole number to write; `<b>` unused.
    Constant,
    /// `<a>` a byte's value that means the game runs at `<b>` frames a second.
    Flag,
    /// `<a>` a word's value above which it does.
    FlagAbove,
    /// `<ticks a second>:<longest step in ticks>`, or `:1` for a fixed step.
    Ticks,
}

/// The kinds of memory row, as a profile names them.
const KINDS: [(&[u8], PnFpwKind, Value); 22] = [
    (b"zero_i32", PnFpwKind::ZeroI32, Value::None),
    (b"target_f32", PnFpwKind::TargetF32, Value::None),
    (b"frame_ms_f32", PnFpwKind::FrameMsF32, Value::None),
    (b"frame_ms2_f32", PnFpwKind::FrameMs2F32, Value::None),
    (b"vsync_u32", PnFpwKind::VsyncU32, Value::None),
    (b"inverse_f32", PnFpwKind::InverseF32, Value::Factors),
    (
        b"frame_scaled_f32",
        PnFpwKind::FrameScaledF32,
        Value::Factors,
    ),
    (
        b"target_scaled_f32",
        PnFpwKind::TargetScaledF32,
        Value::Factors,
    ),
    (b"time_ratio_f32", PnFpwKind::TimeRatioF32, Value::Factors),
    (b"flag_cap_u8", PnFpwKind::FlagCapU8, Value::Flag),
    (b"target_i32", PnFpwKind::TargetI32, Value::None),
    (b"zero_u16", PnFpwKind::ZeroU16, Value::None),
    (
        b"time_step_pair_f32",
        PnFpwKind::TimeStepPair,
        Value::Factors,
    ),
    (b"constant_i32", PnFpwKind::ConstantI32, Value::Constant),
    (b"elapsed_fps_f32", PnFpwKind::ElapsedFpsF32, Value::Factors),
    (
        b"flag_cap_u32_gt",
        PnFpwKind::FlagCapU32Gt,
        Value::FlagAbove,
    ),
    (b"step_ticks_u32", PnFpwKind::StepTicksU32, Value::Ticks),
    (
        b"target_offset_f32",
        PnFpwKind::TargetOffsetF32,
        Value::Offset,
    ),
    (
        b"frame_offset_ms_f32",
        PnFpwKind::FrameOffsetMsF32,
        Value::Offset,
    ),
    (b"vsync_index_u32", PnFpwKind::VsyncIndexU32, Value::None),
    (b"vsync_floor_u32", PnFpwKind::VsyncFloorU32, Value::None),
    (b"zero_u8", PnFpwKind::ZeroU8, Value::None),
];

/// A decimal number, at least 0.
fn factor(s: &[u8]) -> Option<f32> {
    let plain = s
        .iter()
        .all(|b| matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'));
    let v: f32 = std::str::from_utf8(s)
        .ok()
        .filter(|_| plain)?
        .parse()
        .ok()?;
    (v.is_finite() && v >= 0.0).then_some(v)
}

/// A whole number in digits.
fn digits(s: &[u8]) -> Option<u64> {
    std::str::from_utf8(s)
        .ok()
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))?
        .parse()
        .ok()
}

fn copies(s: &[u8]) -> Option<u8> {
    match s {
        b"1" => Some(1),
        b"2" => Some(2),
        _ => None,
    }
}

/// A main's build ID, as far as a row spells it.
fn is_build(s: &[u8]) -> bool {
    (28..=64).contains(&s.len()) && lower_hex(s)
}

/// A name for the log.
fn name(s: &[u8]) -> Option<[c_char; PN_FPS_NAME]> {
    let fit = |b: &u8| b.is_ascii_alphanumeric() || b" ._/()'+:-".contains(b);
    if s.is_empty() || s.len() >= PN_FPS_NAME || !s.iter().all(fit) {
        return None;
    }
    let mut out = [0; PN_FPS_NAME];
    for (to, &from) in out.iter_mut().zip(s) {
        *to = from as c_char;
    }
    Some(out)
}

/// One memory row, with its build.
fn memory_row(text: &[u8]) -> Option<(&[u8], PnFpwRow)> {
    let [build, kind, path, copy, value] = fields(text)?;
    if !is_build(build) {
        return None;
    }
    let &(_, kind, takes) = KINDS.iter().find(|(name, ..)| *name == kind)?;
    let mut row = PnFpwRow {
        kind,
        copies: copies(copy)?.into(),
        ..PnFpwRow::default()
    };
    memory_path(path, &mut row)?;
    if kind == PnFpwKind::TimeStepPair && row.copies != 1 {
        return None;
    }
    memory_value(value, takes, &mut row)?;
    Some((build, row))
}

fn memory_path(path: &[u8], row: &mut PnFpwRow) -> Option<()> {
    row.aux = path.starts_with(b"%");
    row.direct = row.aux || path.starts_with(b"@");
    let mut hops = path[usize::from(row.direct)..].split(|&b| b == b'/');
    row.offset = hex(hops.next()?)?;
    if row.offset == 0 && !row.aux {
        return None;
    }
    let align = match row.kind {
        _ if !row.direct => 8,
        PnFpwKind::TimeStepPair => 8,
        PnFpwKind::ZeroU8 => 1,
        _ => 4,
    };
    if row.offset % align != 0 {
        return None;
    }
    for hop in hops {
        if row.direct {
            return None;
        }
        *row.chain.get_mut(row.nchain as usize)? = hex(hop)?;
        row.nchain += 1;
    }
    Some(())
}

fn memory_value(text: &[u8], value: Value, row: &mut PnFpwRow) -> Option<()> {
    if value == Value::None {
        return (text == b"0").then_some(());
    }
    let colon = text.iter().position(|&b| b == b':')?;
    let (first, second) = (&text[..colon], &text[colon + 1..]);
    if value == Value::Ticks {
        row.ticks = u32::try_from(digits(first)?).ok().filter(|&t| t >= 120)?;
        row.ticks_max = u32::try_from(digits(second)?)
            .ok()
            .filter(|&m| m == 1 || (row.ticks / 15..=row.ticks).contains(&m))?;
        return Some(());
    }
    let (a, b) = (factor(first)?, factor(second)?);
    let whole_a = a.trunc() == a && a <= 16_777_215.0;
    let rate_b = b.trunc() == b && (15.0..=120.0).contains(&b);
    let good = match value {
        Value::Offset => a > 0.0 && a <= 1000.0,
        Value::Constant => whole_a,
        Value::Flag => rate_b,
        Value::FlagAbove => whole_a && rate_b,
        _ => a > 0.0,
    };
    (row.a, row.b) = (a, b);
    (good && b > 0.0).then_some(())
}

fn lock_kind(name: &[u8]) -> Option<PnFpsKind> {
    Some(match name {
        b"fps_f32" => PnFpsKind::FpsF32,
        b"vsyncs_i32" => PnFpsKind::VsyncsI32,
        b"ms_f32" => PnFpsKind::MsF32,
        b"fps_i32" => PnFpsKind::FpsI32,
        b"ticks_u32" => PnFpsKind::TicksU32,
        b"secs_f32" => PnFpsKind::SecsF32,
        b"mode_u32" => PnFpsKind::ModeU32,
        b"fps_f64" => PnFpsKind::FpsF64,
        b"min_vsyncs_i32" => PnFpsKind::MinVsyncsI32,
        b"extra_vsyncs_u8" => PnFpsKind::ExtraVsyncsU8,
        b"interval_i32" => PnFpsKind::IntervalI32,
        b"interval_mode_u32" => PnFpsKind::IntervalModeU32,
        _ => return None,
    })
}

/// One engine limit, with its build.
fn lock_row(text: &[u8]) -> Option<(&[u8], PnFpsLockRow)> {
    let [build, kind, path, copy, scale, what] = fields(text)?;
    if !is_build(build) {
        return None;
    }
    let mut row = PnFpsLockRow {
        what: name(what)?,
        kind: lock_kind(kind)?,
        copies: copies(copy)?,
        ..NO_LOCK
    };
    lock_path(path, &mut row)?;
    let once = matches!(
        row.kind,
        PnFpsKind::ExtraVsyncsU8 | PnFpsKind::IntervalI32 | PnFpsKind::IntervalModeU32
    );
    if (once && row.copies != 1) || scale.len() > 10 {
        return None;
    }
    row.scale = u32::try_from(digits(scale)?).ok()?;
    let good = if row.kind == PnFpsKind::TicksU32 {
        row.scale >= 120
    } else {
        row.scale == 0
    };
    good.then_some((build, row))
}

fn lock_path(path: &[u8], row: &mut PnFpsLockRow) -> Option<()> {
    let width = match row.kind {
        PnFpsKind::FpsF64 => 8,
        PnFpsKind::ExtraVsyncsU8 => 2,
        _ => 4,
    };
    let field = |s: &[u8]| u32::try_from(hex(s)?).ok().filter(|f| f % width == 0);
    if let Some(direct) = path.strip_prefix(b"@") {
        row.field = field(direct).filter(|&f| f != 0)?;
        return Some(());
    }
    let mut hops = path.split(|&b| b == b'/');
    row.ptr_off = hex(hops.next()?).filter(|p| *p != 0 && p % 8 == 0)?;
    row.field = field(hops.next_back()?)?;
    for hop in hops {
        *row.deref.get_mut(usize::from(row.nderef))? = u16::try_from(hex(hop)?).ok()?;
        row.nderef += 1;
    }
    Some(())
}

/// One dynamic resolution floor, with its build.
fn floor_row(text: &[u8]) -> Option<(&[u8], PnDrsFloor)> {
    let [build, place, floor, checks, what] = fields(text)?;
    if !is_build(build) {
        return None;
    }
    let place = u32::try_from(hex(place.strip_prefix(b"@")?)?)
        .ok()
        .filter(|&p| p != 0 && p % 4 == 0 && p <= u32::MAX - 8)?;
    // two scales stay inside 32 bits, a word is `0x` and 8 digits
    let floor_bits = hex(floor).filter(|_| floor.len() == 10)? as u32;
    let scale = f32::from_bits(floor_bits);
    if !(scale > 0.0 && scale < 1.0) {
        return None;
    }
    let mut row = PnDrsFloor {
        what: name(what)?,
        place,
        floor_bits,
        ..NO_FLOOR
    };
    for text in checks.split(|&b| b == b'/').filter(|c| !c.is_empty()) {
        *row.check.get_mut(row.nchecks as usize)? = check(text)?;
        row.nchecks += 1;
    }
    (row.nchecks != 0).then_some((build, row))
}

fn check(text: &[u8]) -> Option<PnDrsCheck> {
    let text = text.strip_prefix(b"@")?;
    let equals = text.iter().position(|&b| b == b'=')?;
    let want = &text[equals + 1..];
    let width = match want.len() {
        10 => 4,
        18 => 8,
        _ => return None,
    };
    // the words are instructions, so a doubleword is two of them and lies on 4 bytes too
    let off = u32::try_from(hex(&text[..equals])?)
        .ok()
        .filter(|&o| o != 0 && o % 4 == 0)?;
    Some(PnDrsCheck {
        off,
        width,
        want: hex(want)?,
    })
}

/// Gives `take` the rows of `build`, in their order, once all of `spec` is read; `take` says whether it has room.
fn each<T>(
    spec: &[u8],
    build: &[u8],
    parse: impl Fn(&[u8]) -> Option<(&[u8], T)>,
    mut take: impl FnMut(T) -> bool,
) -> Result<(), Malformed> {
    if spec.len() >= SPEC_SIZE {
        return Err(Malformed);
    }
    for text in rows(spec) {
        let (id, row) = parse(text).ok_or(Malformed)?;
        if id == build && !take(row) {
            return Err(Malformed);
        }
    }
    Ok(())
}

/// Puts `item` at the end of the first `n`, and says whether there was room.
fn push<T>(list: &mut [T], n: &mut u32, item: T) -> bool {
    let Some(slot) = list.get_mut(*n as usize) else {
        return false;
    };
    *slot = item;
    *n += 1;
    true
}

fn memory_rows(spec: &[u8], build: &[u8]) -> Result<PnFpwRows, Malformed> {
    let mut out = PnFpwRows::default();
    each(spec, build, memory_row, |row| {
        push(&mut out.row, &mut out.n, row)
    })?;
    Ok(out)
}

fn lock_rows(spec: &[u8], build: &[u8]) -> Result<PnFpsLockRows, Malformed> {
    let mut out = NO_LOCKS;
    each(spec, build, lock_row, |row| {
        push(&mut out.row, &mut out.n, row)
    })?;
    Ok(out)
}

fn drs_floor(spec: &[u8], build: &[u8]) -> Result<Option<PnDrsFloor>, Malformed> {
    let mut found = None;
    each(spec, build, floor_row, |row| {
        found = Some(row);
        true
    })?;
    // one row a build, for every build
    let ids = || rows(spec).filter_map(|row| row.split(|&b| b == b',').next());
    if ids().count() > PN_FPS_ROWS
        || ids()
            .enumerate()
            .any(|(i, id)| ids().take(i).any(|earlier| earlier == id))
    {
        return Err(Malformed);
    }
    Ok(found)
}

/// The memory rows of main build `build` in `out`: how many, or -1 for a malformed spec, which leaves `out` as it was. A NULL
/// `spec` has none.
///
/// # Safety
/// `spec` and `build` are NULL or C strings, `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fpw_rows(
    spec: *const c_char,
    build: *const c_char,
    out: *mut PnFpwRows,
) -> c_int {
    // SAFETY: C strings by the contract, read only during this call.
    let (spec, build) = unsafe { (c_bytes(spec), c_bytes(build)) };
    let Ok(found) = memory_rows(spec, build) else {
        return -1;
    };
    // SAFETY: writable by the contract.
    unsafe { out.write(found) };
    found.n as c_int
}

/// The engine limits of main build `build` in `out`, in the same way.
///
/// # Safety
/// `spec` and `build` are NULL or C strings, `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fps_lock_rows(
    spec: *const c_char,
    build: *const c_char,
    out: *mut PnFpsLockRows,
) -> c_int {
    // SAFETY: C strings by the contract, read only during this call.
    let (spec, build) = unsafe { (c_bytes(spec), c_bytes(build)) };
    let Ok(found) = lock_rows(spec, build) else {
        return -1;
    };
    // SAFETY: writable by the contract.
    unsafe { out.write(found) };
    found.n as c_int
}

/// The dynamic resolution floor of main build `build`: 1 with it in `out`, 0 for none (`out` is cleared), -1 for a malformed
/// spec or one with two rows for a build, which leaves `out` as it was.
///
/// # Safety
/// `spec` and `build` are NULL or C strings, `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_drs_floor(
    spec: *const c_char,
    build: *const c_char,
    out: *mut PnDrsFloor,
) -> c_int {
    // SAFETY: C strings by the contract, read only during this call.
    let (spec, build) = unsafe { (c_bytes(spec), c_bytes(build)) };
    let Ok(found) = drs_floor(spec, build) else {
        return -1;
    };
    // SAFETY: writable by the contract.
    unsafe { out.write(found.unwrap_or(NO_FLOOR)) };
    c_int::from(found.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: &str = "0123456789abcdef0123456789abcdef";
    const C: &str = "fedcba9876543210fedcba9876543210";

    fn memory(rest: &str) -> Option<PnFpwRow> {
        let out = memory_rows(format!("{B},{rest}").as_bytes(), B.as_bytes()).ok()?;
        assert_eq!(out.n, 1, "{rest}");
        Some(out.row[0])
    }

    fn lock(rest: &str) -> Option<PnFpsLockRow> {
        let out = lock_rows(format!("{B},{rest}").as_bytes(), B.as_bytes()).ok()?;
        assert_eq!(out.n, 1, "{rest}");
        Some(out.row[0])
    }

    fn text(s: &[c_char]) -> String {
        s.iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8 as char)
            .collect()
    }

    #[test]
    fn a_memory_row_says_where_and_what() {
        let row = memory("time_ratio_f32,0x100/0x8/0x10,2,30:0.5").unwrap();
        assert_eq!(
            (
                row.offset,
                &row.chain[..row.nchain as usize],
                row.direct,
                row.aux
            ),
            (0x100, &[8, 0x10][..], false, false)
        );
        assert_eq!(
            (row.kind, row.copies, row.a, row.b),
            (PnFpwKind::TimeRatioF32, 2, 30.0, 0.5)
        );
        let row = memory("time_step_pair_f32,%0x0,1,60:0.066666667").unwrap();
        assert_eq!(
            (row.kind, row.offset, row.direct, row.aux, row.b),
            (PnFpwKind::TimeStepPair, 0, true, true, 0.066_666_67)
        );
        let row = memory("step_ticks_u32,@0x750,1,141120000:1").unwrap();
        assert_eq!(
            (row.kind, row.ticks, row.ticks_max),
            (PnFpwKind::StepTicksU32, 141_120_000, 1)
        );
        assert_eq!(
            memory("zero_u8,@0xa17,1,0").map(|r| r.kind),
            Some(PnFpwKind::ZeroU8)
        );
        assert_eq!(
            memory("flag_cap_u32_gt,@0x750,1,0:30").map(|r| (r.a, r.b)),
            Some((0.0, 30.0))
        );
        assert!(memory("inverse_f32,0x108/0x8/0x8/0x8/0x8,1,30:1").is_some());
    }

    #[test]
    fn a_malformed_memory_row_is_refused() {
        let bad = [
            "asm_a64,0x100,2,0",
            "target_f32,0x100,2",
            "target_f32,0x100,2,0,0",
            "target_f32,0x100,3,0",
            "target_f32,0x0,1,0",
            "target_f32,0x104,1,0",
            "target_f32,@0x102,1,0",
            "target_f32,@0x100/0x8,1,0",
            "target_f32,0x100/,1,0",
            "zero_i32,@0xa17,1,0",
            "vsync_u32,@0x100,1,1:1",
            "inverse_f32,0x108/0x8/0x8/0x8/0x8/0x8,1,30:1",
            "inverse_f32,0x108,1,0:1",
            "inverse_f32,0x108,1,1:0",
            "inverse_f32,0x108,1,-1:1",
            "inverse_f32,0x108,1,1:inf",
            "inverse_f32,0x108,1,1:2:3",
            "inverse_f32,0x108,1,1",
            "time_step_pair_f32,%0x0,2,60:0.07",
            "time_step_pair_f32,%0x4,1,60:0.07",
            "constant_i32,@0x740,1,1.5:1",
            "constant_i32,@0x740,1,4294967296:1",
            "flag_cap_u8,@0x740,1,1:14",
            "flag_cap_u32_gt,@0x750,1,2:240",
            "target_offset_f32,@0x760,1,1001:1",
            "step_ticks_u32,@0x750,1,119:1",
            "step_ticks_u32,@0x750,1,4294967296:1",
            "step_ticks_u32,@0x750,1,141120000.5:1",
            "step_ticks_u32,@0x750,1,1500:99",
            "step_ticks_u32,@0x750,1,1500:1501",
        ];
        for rest in bad {
            assert_eq!(memory(rest), None, "{rest}");
        }
    }

    #[test]
    fn a_build_gets_its_rows_and_a_bad_row_of_another_refuses_them() {
        let spec =
            format!("{B},target_f32,0x108,2,0;{C},vsync_u32,0x100,1,0;{B},zero_i32,0x100,1,0");
        let kinds = |build: &str| {
            memory_rows(spec.as_bytes(), build.as_bytes()).map(|r| {
                r.row[..r.n as usize]
                    .iter()
                    .map(|r| r.kind)
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(kinds(B), Ok(vec![PnFpwKind::TargetF32, PnFpwKind::ZeroI32]));
        assert_eq!(kinds(C), Ok(vec![PnFpwKind::VsyncU32]));
        assert_eq!(kinds(&"a".repeat(32)), Ok(vec![]));
        let bad = format!("{spec};{C},nothing,0x100,1,0");
        assert_eq!(memory_rows(bad.as_bytes(), B.as_bytes()), Err(Malformed));
        let many = |n| {
            [format!("{B},zero_i32,0x100,1,0")]
                .iter()
                .cycle()
                .take(n)
                .cloned()
                .collect::<Vec<_>>()
                .join(";")
        };
        assert_eq!(
            memory_rows(many(PN_FPS_ROWS).as_bytes(), B.as_bytes()).map(|r| r.n),
            Ok(16)
        );
        assert_eq!(
            memory_rows(many(PN_FPS_ROWS + 1).as_bytes(), B.as_bytes()),
            Err(Malformed)
        );
        assert_eq!(
            memory_rows(many(PN_FPS_ROWS + 1).as_bytes(), C.as_bytes()).map(|r| r.n),
            Ok(0)
        );
        assert_eq!(
            memory_rows(&[b';'; SPEC_SIZE - 1], B.as_bytes()).map(|r| r.n),
            Ok(0)
        );
        assert_eq!(
            memory_rows(&[b';'; SPEC_SIZE], B.as_bytes()),
            Err(Malformed)
        );
    }

    #[test]
    fn a_build_id_has_28_to_64_digits() {
        for (digits, good) in [(27, false), (28, true), (64, true), (65, false)] {
            let id = "a".repeat(digits);
            let spec = format!("{id},zero_i32,0x100,1,0");
            assert_eq!(
                memory_rows(spec.as_bytes(), id.as_bytes()).is_ok_and(|r| r.n == 1),
                good,
                "{digits}"
            );
        }
    }

    #[test]
    fn an_engine_limit_says_where_and_what() {
        let row = lock("fps_i32,@0x4afc868,1,0,Unity targetFrameRate").unwrap();
        assert_eq!(
            (text(&row.what).as_str(), row.ptr_off, row.field, row.kind),
            ("Unity targetFrameRate", 0, 0x4afc868, PnFpsKind::FpsI32)
        );
        let row = lock("ticks_u32,0xed96a8/0x10/0x20/0x30/0x28,2,19200000,x").unwrap();
        assert_eq!(
            (row.ptr_off, row.field, row.nderef, row.deref),
            (0xed96a8, 0x28, 3, [0x10, 0x20, 0x30])
        );
        assert_eq!(
            (row.kind, row.copies, row.scale),
            (PnFpsKind::TicksU32, 2, 19_200_000)
        );
        assert_eq!(
            lock("extra_vsyncs_u8,0x1c97188/0x4e2,1,0,x").map(|r| (r.kind, r.field)),
            Some((PnFpsKind::ExtraVsyncsU8, 0x4e2))
        );
        assert_eq!(
            lock("fps_f64,0x1000/0x0,1,0,x").map(|r| (r.field, r.nderef)),
            Some((0, 0))
        );
    }

    #[test]
    fn a_malformed_engine_limit_is_refused() {
        let long = format!("fps_i32,@0x100,1,0,{}", "x".repeat(PN_FPS_NAME));
        let bad = [
            "steps_i32,0x1000/0x8/0x214,1,0,step count",
            "target_i32,@0x100,1,0,x",
            "fps_i32,@0x0,1,0,x",
            "fps_i32,@0x4afc86a,1,0,x",
            "extra_vsyncs_u8,@0x101,1,0,x",
            "fps_f64,0x1000/0x4,2,0,x",
            "fps_i32,0x1004/0x8,1,0,x",
            "fps_i32,0x1000,1,0,x",
            "fps_i32,0x1000/0x10000/0x8,1,0,x",
            "fps_i32,0x1000/0x1/0x2/0x3/0x4/0x8,1,0,x",
            "fps_i32,@0x100/0x8,1,0,x",
            "fps_i32,%0x100,1,0,x",
            "fps_i32,@0x100,3,0,x",
            "extra_vsyncs_u8,@0x100,2,0,x",
            "interval_i32,0x1000/0x8,2,0,x",
            "interval_mode_u32,@0x100,2,0,x",
            "ticks_u32,@0x100,1,0,x",
            "ticks_u32,@0x100,1,119,x",
            "ticks_u32,@0x100,1,4294967296,x",
            "ticks_u32,@0x100,1,00000000120,x",
            "fps_i32,@0x100,1,1,x",
            "fps_i32,@0x100,1,,x",
            "fps_i32,@0x100,1,0,",
            "fps_i32,@0x100,1,0,a%s",
            "fps_i32,@0x100000000,1,0,x",
            &long,
        ];
        for rest in bad {
            assert_eq!(lock(rest), None, "{rest}");
        }
    }

    #[test]
    fn a_resolution_floor_is_one_row_a_build() {
        let ok = format!("{B},@0x100,0x3f333333,@0x200=0x1e254c80/@0x204=0x72a7f00c5280000c,x");
        let ask = |spec: &str| drs_floor(spec.as_bytes(), B.as_bytes());
        let row = ask(&ok).unwrap().unwrap();
        assert_eq!(
            (
                text(&row.what).as_str(),
                row.place,
                f32::from_bits(row.floor_bits),
                row.nchecks
            ),
            ("x", 0x100, 0.7, 2)
        );
        assert_eq!(
            row.check[0],
            PnDrsCheck {
                off: 0x200,
                width: 4,
                want: 0x1e25_4c80
            }
        );
        assert_eq!(
            row.check[1],
            PnDrsCheck {
                off: 0x204,
                width: 8,
                want: 0x72a7_f00c_5280_000c
            }
        );
        assert_eq!(drs_floor(ok.as_bytes(), C.as_bytes()), Ok(None));
        assert_eq!(ask(""), Ok(None));
        let of = |i: usize| format!("{i:032x},@0x100,0x3f333333,@0x200=0x1e254c80,x");
        let builds = |n| (0..n).map(of).collect::<Vec<_>>().join(";");
        assert_eq!(ask(&builds(PN_FPS_ROWS)), Ok(None));
        assert_eq!(ask(&builds(PN_FPS_ROWS + 1)), Err(Malformed));
        assert_eq!(
            drs_floor(format!("{ok};{ok}").as_bytes(), C.as_bytes()),
            Err(Malformed),
            "two rows for a build, whoever asks"
        );
        let nine = ["@0x200=0x1e254c80"; 9].join("/");
        let bad = [
            "0x100,0x3f333333,@0x200=0x1e254c80,x",
            "@0x102,0x3f333333,@0x200=0x1e254c80,x",
            "@0xfffffff8,0x3f333333,@0x200=0x1e254c80,x",
            "@0x100,0x3f800000,@0x200=0x1e254c80,x",
            "@0x100,0x00000000,@0x200=0x1e254c80,x",
            "@0x100,0x3f3333,@0x200=0x1e254c80,x",
            "@0x100,0x3f333333,,x",
            "@0x100,0x3f333333,@0x202=0x1e254c80,x",
            "@0x100,0x3f333333,@0x200=0x1e254c,x",
            "@0x100,0x3f333333,0x200=0x1e254c80,x",
            "@0x100,0x3f333333,@0x200,x",
            &format!("@0x100,0x3f333333,{nine},x"),
            "@0x100,0x3f333333,@0x200=0x1e254c80,",
            "@0x100,0x3f333333,@0x200=0x1e254c80",
        ];
        for rest in bad {
            assert_eq!(ask(&format!("{C},{rest};{ok}")), Err(Malformed), "{rest}");
        }
    }
}
