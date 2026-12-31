// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_hid.c.
//! Parser and sorter for `DM_KEYS` and `DM_CTL` scripted controller input (`crates/rt-horizon/src/host_os/hid/control.rs`).
//!
//! Each step has a start time in seconds or presented frames (`f<n>`), a `+`-separated combo of buttons, full or
//! fractional sticks, touch coordinates and shake, an optional hold (`~<seconds>` or `~f<frames>`, default `0.15` s),
//! and an optional repeat (`*<count>` or `*<count>/<interval>`, default interval `1.0`). Steps are delivered through
//! a callback so the C host keeps owning `g_steps`, and sorted stably by time unless a list mixes frame and second
//! steps.

use std::cmp::Ordering;
use std::ffi::{c_char, c_void};
use std::ptr;
use std::slice;

/// Maximum number of expanded scripted steps (`crates/rt-horizon/src/host_os/hid.rs` `KEY_STEPS`).
pub const PN_KEY_STEPS: usize = 1 << 20;

/// Full stick deflection (`engine/host/dm_input.h` `DM_STICK_MAX`).
const STICK_MAX: i32 = 32767;

/// Shake bit on the scripted button mask (`engine/host/dm_input.h` `DM_BTN_SHAKE`).
const BTN_SHAKE: u64 = 1u64 << 63;

/// Default hold duration in seconds when a step omits `~<hold>`.
const DEFAULT_HOLD_SEC: f64 = 0.15;

/// `nn::hid::NpadButton` bits 0 to 15 in order (`engine/host/dm_input.h`).
const KEY_NAMES: [&[u8]; 16] = [
    b"A", b"B", b"X", b"Y", b"LS", b"RS", b"L", b"R", b"ZL", b"ZR", b"Plus", b"Minus", b"Left",
    b"Up", b"Right", b"Down",
];

/// Full left-stick directions and their `(lx, ly)` deflections.
const LEFT_STICKS: [(&[u8], i32, i32); 4] = [
    (b"LLeft", -STICK_MAX, 0),
    (b"LUp", 0, STICK_MAX),
    (b"LRight", STICK_MAX, 0),
    (b"LDown", 0, -STICK_MAX),
];

/// Full right-stick directions and their `(rx, ry)` deflections.
const RIGHT_STICKS: [(&[u8], i32, i32); 4] = [
    (b"RLeft", -STICK_MAX, 0),
    (b"RUp", 0, STICK_MAX),
    (b"RRight", STICK_MAX, 0),
    (b"RDown", 0, -STICK_MAX),
];

/// One scripted input step.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnKeyStep {
    /// Start time in seconds, or presented frame number when `frame != 0`.
    pub at: f64,
    /// Hold duration in seconds, or presented frames when `fhold != 0`.
    pub hold: f64,
    /// Button bitmask (`NpadButton` bits 0..15 plus bit 63 for `Shake`).
    pub btn: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
    /// Non-zero when `at` counts presented frames rather than seconds.
    pub frame: i32,
    /// Non-zero when `hold` counts presented frames rather than seconds.
    pub fhold: i32,
    /// Non-zero when this step holds a normalized touchscreen point `(tx, ty)`.
    pub tap: i32,
    pub tx: f32,
    pub ty: f32,
}

impl PnKeyStep {
    fn new(at: f64, frame: bool) -> Self {
        Self {
            at,
            hold: DEFAULT_HOLD_SEC,
            btn: 0,
            lx: 0,
            ly: 0,
            rx: 0,
            ry: 0,
            frame: i32::from(frame),
            fhold: 0,
            tap: 0,
            tx: 0.0,
            ty: 0.0,
        }
    }
}

/// Diagnostic events reported while parsing a `DM_KEYS` or `DM_CTL` specification.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnKeyDiagKind {
    MissingColon = 0,
    UnknownKey = 1,
    Overflow = 2,
}

/// Callback invoked on parse diagnostics. `token` points into the caller's input slice for `token_len` bytes, or is
/// null with `token_len == 0` for [`PnKeyDiagKind::Overflow`].
pub type PnKeyDiagFn = Option<
    unsafe extern "C" fn(
        kind: PnKeyDiagKind,
        token: *const c_char,
        token_len: usize,
        ctx: *mut c_void,
    ),
>;

/// Callback invoked for each expanded step. Returning `false` stops parsing and reports [`PnKeyDiagKind::Overflow`].
pub type PnKeyEmitFn =
    Option<unsafe extern "C" fn(step: *const PnKeyStep, ctx: *mut c_void) -> bool>;

fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn skip_c_space(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if !is_c_space(b) {
            break;
        }
        s = &s[1..];
    }
    s
}

/// Prefix integer parser matching C `atoi` for valid `i32` values (saturating on overflow, `0` if unparseable).
fn parse_i32_prefix(s: &[u8]) -> i32 {
    let s = skip_c_space(s);
    let (neg, rest) = match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let mut val: i64 = 0;
    let mut any = false;
    for &b in rest {
        if !b.is_ascii_digit() {
            break;
        }
        any = true;
        val = val.saturating_mul(10).saturating_add(i64::from(b - b'0'));
        if val > i64::from(i32::MAX) + 1 {
            val = i64::from(i32::MAX) + 1;
        }
    }
    if !any {
        return 0;
    }
    if neg {
        (-val).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    } else {
        val.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }
}

/// Scans a C decimal floating-point prefix, returning the number text and the unconsumed tail.
fn scan_dec_float_prefix(s: &[u8]) -> Option<(&str, &[u8])> {
    let s = skip_c_space(s);
    let mut i = 0;
    if matches!(s.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let int_start = i;
    while s.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0usize;
    let mut saw_dot = false;
    if s.get(i) == Some(&b'.') {
        saw_dot = true;
        i += 1;
        let frac_start = i;
        while s.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        frac_digits = i - frac_start;
    }
    if int_digits == 0 && frac_digits == 0 {
        return None;
    }
    // Reject C99 hexadecimal float prefixes ("0x<hex>" / "0x.<hex>") so "T0x0.5" matches C sscanf("%fx%f").
    if int_digits == 1 && !saw_dot && s[int_start] == b'0' && matches!(s.get(i), Some(b'x' | b'X'))
    {
        let after_x = &s[i + 1..];
        let is_hex_body = after_x.first().is_some_and(u8::is_ascii_hexdigit)
            || (after_x.first() == Some(&b'.')
                && after_x.get(1).is_some_and(u8::is_ascii_hexdigit));
        if is_hex_body {
            return None;
        }
    }
    let before_exp = i;
    if matches!(s.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(s.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_start = i;
        while s.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == exp_start {
            i = before_exp;
        }
    }
    let num = std::str::from_utf8(&s[..i]).ok()?;
    Some((num, &s[i..]))
}

/// Prefix `f64` parser matching C `atof` (`0.0` if unparseable).
fn parse_f64_prefix(s: &[u8]) -> f64 {
    scan_dec_float_prefix(s)
        .and_then(|(num, _)| num.parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// Parses two finite `f32` values separated by `sep` (matching C `sscanf("%f<sep>%f") == 2`).
fn parse_f32_pair(s: &[u8], sep: u8) -> Option<(f32, f32)> {
    let (a_str, rest) = scan_dec_float_prefix(s)?;
    if rest.first() != Some(&sep) {
        return None;
    }
    let (b_str, _) = scan_dec_float_prefix(&rest[1..])?;
    let a: f32 = a_str.parse().ok()?;
    let b: f32 = b_str.parse().ok()?;
    (a.is_finite() && b.is_finite()).then_some((a, b))
}

/// Applies one `+`-delimited key token to `st`; returns `false` if the token is unknown.
fn parse_combo_token(tok: &[u8], st: &mut PnKeyStep) -> bool {
    for (b, name) in KEY_NAMES.iter().enumerate() {
        if tok.eq_ignore_ascii_case(name) {
            st.btn |= 1u64 << b;
            return true;
        }
    }
    // left stick fully pushed: LLeft LUp LRight LDown (for games that move on the map by stick only, such as Super Mario 3D World)
    for &(name, sx, sy) in &LEFT_STICKS {
        if tok.eq_ignore_ascii_case(name) {
            if sx != 0 {
                st.lx = sx;
            }
            if sy != 0 {
                st.ly = sy;
            }
            return true;
        }
    }
    // right stick the same way: RLeft RUp RRight RDown (camera; Super Mario Odyssey's first hint asks for it)
    for &(name, sx, sy) in &RIGHT_STICKS {
        if tok.eq_ignore_ascii_case(name) {
            if sx != 0 {
                st.rx = sx;
            }
            if sy != 0 {
                st.ry = sy;
            }
            return true;
        }
    }
    // a stick tilted part way: L<x>/<y> or R<x>/<y>, each from -1 to 1 (y up), e.g. "L-0.6/-0.4". OCTOPATH TRAVELER II's traveler selection opens a traveler's card only while
    // its quill cursor rests on them; a fully tilted stick swept the cursor past every traveler (a tilt of 0.3 is inside its dead zone)
    if let Some(&first @ (b'L' | b'R')) = tok.first()
        && let Some((fx, fy)) = parse_f32_pair(&tok[1..], b'/')
        && fx.abs() <= 1.0
        && fy.abs() <= 1.0
    {
        let vx = (fx * STICK_MAX as f32).round_ties_even() as i32;
        let vy = (fy * STICK_MAX as f32).round_ties_even() as i32;
        if first == b'L' {
            st.lx = vx;
            st.ly = vy;
        } else {
            st.rx = vx;
            st.ry = vy;
        }
        return true;
    }
    // a touch: T<x>x<y> with x, y normalized on the picture, origin top left ("f3000:T0.31x0.62", Super Mario Galaxy's file select in handheld mode)
    if matches!(tok.first(), Some(b'T' | b't'))
        && let Some((tx, ty)) = parse_f32_pair(&tok[1..], b'x')
    {
        st.tap = 1;
        st.tx = tx;
        st.ty = ty;
        return true;
    }
    // the six-axis sensor shaken (Super Mario Odyssey's cap throw)
    if tok.eq_ignore_ascii_case(b"Shake") {
        st.btn |= BTN_SHAKE;
        return true;
    }
    false
}

/// Parses a `key[+key]` combo into `st`, invoking `on_unknown` for each unrecognized token.
///
/// Matches C `parse_keys`: a trailing `'+'` ends the loop without a diagnostic, while consecutive `"++"` or a leading
/// `'+'` reports an empty unknown token.
fn parse_combo<'a>(spec: &'a [u8], st: &mut PnKeyStep, mut on_unknown: impl FnMut(&'a [u8])) {
    let mut rest = spec;
    while !rest.is_empty() {
        let (tok, next) = match rest.iter().position(|&b| b == b'+') {
            Some(pos) => (&rest[..pos], &rest[pos + 1..]),
            None => (rest, &[][..]),
        };
        if !parse_combo_token(tok, st) {
            on_unknown(tok);
        }
        rest = next;
    }
}

/// Parses a `DM_KEYS` step list, invoking `on_step` for each expanded step and `on_diag` on diagnostics.
fn parse_list<'a>(
    spec: &'a [u8],
    mut on_step: Option<&mut dyn FnMut(&PnKeyStep) -> bool>,
    mut on_diag: impl FnMut(PnKeyDiagKind, Option<&'a [u8]>),
) {
    for tok in spec
        .split(|&b| matches!(b, b',' | b' ' | b'\t' | b'\r' | b'\n'))
        .filter(|t| !t.is_empty())
    {
        let Some(colon) = tok.iter().position(|&b| b == b':') else {
            on_diag(PnKeyDiagKind::MissingColon, Some(tok));
            continue;
        };
        let time_part = &tok[..colon];
        let mut body = &tok[colon + 1..];

        let fr = matches!(time_part.first(), Some(b'f' | b'F'));
        let at = parse_f64_prefix(if fr { &time_part[1..] } else { time_part });
        let mut st = PnKeyStep::new(at, fr);

        let (rep, every) = match body.iter().position(|&b| b == b'*') {
            Some(pos) => {
                let rep_part = &body[pos + 1..];
                body = &body[..pos];
                let rep = parse_i32_prefix(rep_part).max(1);
                let every = match rep_part.iter().position(|&b| b == b'/') {
                    Some(sl) => parse_f64_prefix(&rep_part[sl + 1..]),
                    None => 1.0,
                };
                (rep, every)
            }
            None => (1, 0.0),
        };

        if let Some(pos) = body.iter().position(|&b| b == b'~') {
            let hold_part = &body[pos + 1..];
            body = &body[..pos];
            let fhold = matches!(hold_part.first(), Some(b'f' | b'F'));
            st.fhold = i32::from(fhold);
            st.hold = parse_f64_prefix(if fhold { &hold_part[1..] } else { hold_part });
        }

        parse_combo(body, &mut st, |bad| {
            on_diag(PnKeyDiagKind::UnknownKey, Some(bad));
        });

        if let Some(emit) = on_step.as_deref_mut() {
            for i in 0..rep {
                let mut one = st;
                one.at = st.at + f64::from(i) * every;
                if !emit(&one) {
                    on_diag(PnKeyDiagKind::Overflow, None);
                    return;
                }
            }
        }
    }
}

/// Stably sorts steps by `at` unless the list mixes frame steps and second steps.
fn sort_steps(steps: &mut [PnKeyStep]) {
    if steps.len() <= 1 {
        return;
    }
    let first_frame = steps[0].frame != 0;
    if steps[1..].iter().any(|s| (s.frame != 0) != first_frame) {
        return;
    }
    steps.sort_by(|a, b| match (a.at.is_nan(), b.at.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.at.partial_cmp(&b.at).unwrap(),
    });
}

/// True when the list is non-empty and every step uses both frame timing and frame hold.
fn all_framed(steps: &[PnKeyStep]) -> bool {
    !steps.is_empty() && steps.iter().all(|s| s.frame != 0 && s.fhold != 0)
}

unsafe fn call_diag(diag: PnKeyDiagFn, kind: PnKeyDiagKind, tok: Option<&[u8]>, ctx: *mut c_void) {
    if let Some(f) = diag {
        let (ptr, len) = match tok {
            Some(bytes) => (bytes.as_ptr().cast::<c_char>(), bytes.len()),
            None => (ptr::null(), 0),
        };
        // SAFETY: caller provides a valid callback and context pointer.
        unsafe { f(kind, ptr, len, ctx) };
    }
}

/// Parses one `key[+key]` combo into `st` (the hold and repeat already cut off).
///
/// # Safety
///
/// - `spec` must be null or point to `spec_len` readable bytes that remain valid and unmutated for the duration of
///   the call (including during any `diag` callback).
/// - `st` must be null or a properly aligned, non-overlapping pointer to an initialized, writable `PnKeyStep` that is
///   not concurrently accessed by another thread or mutated through `diag`.
/// - If `diag` is `Some`, it must be a valid C callback that does not unwind into Rust and accepts `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_keys_parse_combo(
    spec: *const c_char,
    spec_len: usize,
    st: *mut PnKeyStep,
    diag: PnKeyDiagFn,
    ctx: *mut c_void,
) {
    if spec.is_null() || st.is_null() || spec_len == 0 {
        return;
    }
    // SAFETY: caller guarantees `spec` points to `spec_len` readable, immutable bytes for this call.
    let bytes = unsafe { slice::from_raw_parts(spec.cast::<u8>(), spec_len) };
    // Copy by value so no `&mut PnKeyStep` alias is live while `diag` runs.
    // SAFETY: caller guarantees `st` is non-null, properly aligned, and initialized.
    let mut step = unsafe { *st };
    parse_combo(bytes, &mut step, |bad| {
        // SAFETY: `diag` and `ctx` are provided by the caller.
        unsafe { call_diag(diag, PnKeyDiagKind::UnknownKey, Some(bad), ctx) };
    });
    // SAFETY: caller guarantees `st` remains writable and unaliased.
    unsafe { *st = step };
}

/// Parses a `DM_KEYS` step list and delivers each expanded step to `emit`.
///
/// # Safety
///
/// - `spec` must be null or point to `spec_len` readable bytes that remain valid and unmutated for the duration of
///   the call (including during `emit` and `diag` callbacks).
/// - If `emit` or `diag` is `Some`, it must be a valid C callback that does not unwind into Rust and accepts `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_keys_parse_list(
    spec: *const c_char,
    spec_len: usize,
    emit: PnKeyEmitFn,
    diag: PnKeyDiagFn,
    ctx: *mut c_void,
) {
    if spec.is_null() || spec_len == 0 {
        return;
    }
    // SAFETY: caller's contract above.
    let bytes = unsafe { slice::from_raw_parts(spec.cast::<u8>(), spec_len) };
    let mut emit_closure = |step: &PnKeyStep| -> bool {
        let Some(f) = emit else {
            return true;
        };
        // SAFETY: `emit` and `ctx` are provided by the caller.
        unsafe { f(step, ctx) }
    };
    let emitter: Option<&mut dyn FnMut(&PnKeyStep) -> bool> = if emit.is_some() {
        Some(&mut emit_closure)
    } else {
        None
    };
    parse_list(bytes, emitter, |kind, tok| {
        // SAFETY: `diag` and `ctx` are provided by the caller.
        unsafe { call_diag(diag, kind, tok, ctx) };
    });
}

/// Stably sorts `steps[..count]` by `at` unless the list mixes frame and second steps.
///
/// # Safety
///
/// `steps` must be null or a properly aligned pointer to `count` initialized, writable `PnKeyStep` values with
/// exclusive access for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_keys_sort_steps(steps: *mut PnKeyStep, count: usize) {
    if steps.is_null() || count <= 1 {
        return;
    }
    // SAFETY: caller's contract above.
    let slice = unsafe { slice::from_raw_parts_mut(steps, count) };
    sort_steps(slice);
}

/// Returns `true` when `count > 0` and every step in `steps[..count]` has both `frame != 0` and `fhold != 0`.
///
/// # Safety
///
/// `steps` must be null or a properly aligned pointer to `count` initialized, readable `PnKeyStep` values that are not
/// mutated during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_keys_all_framed(steps: *const PnKeyStep, count: usize) -> bool {
    if steps.is_null() || count == 0 {
        return false;
    }
    // SAFETY: caller's contract above.
    let slice = unsafe { slice::from_raw_parts(steps, count) };
    all_framed(slice)
}

/// Recording units are hundredths of stick travel and thousandths of touch position.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct PnRecordedInput {
    pub btn: u64,
    pub q: [i32; 4],
    pub touch: i32,
    pub tx: i32,
    pub ty: i32,
}

pub const PN_REC_STICK_STEP: u32 = 2;
pub const PN_REC_TOUCH_STEP: u32 = 5;

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_rec_idle(s: &PnRecordedInput) -> bool {
    s.btn == 0 && s.q == [0; 4] && s.touch == 0
}

/// Suppress sub-step motion but always preserve a departure from or return to centre.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_rec_same(a: &PnRecordedInput, b: &PnRecordedInput) -> bool {
    a.btn == b.btn
        && a.touch == b.touch
        && (a.touch == 0
            || (a.tx.abs_diff(b.tx) < PN_REC_TOUCH_STEP && a.ty.abs_diff(b.ty) < PN_REC_TOUCH_STEP))
        && a.q
            .iter()
            .zip(b.q)
            .all(|(&x, y)| (x == 0) == (y == 0) && x.abs_diff(y) < PN_REC_STICK_STEP)
}

fn record_keys(s: &PnRecordedInput, buf: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Write;
    let cap = buf.len();
    let mut dst = buf;
    let mut sep = "";
    for (i, name) in KEY_NAMES.iter().enumerate() {
        if s.btn & (1 << i) != 0 {
            dst.write_all(sep.as_bytes())?;
            dst.write_all(name)?;
            sep = "+";
        }
    }
    if s.btn & BTN_SHAKE != 0 {
        write!(dst, "{sep}Shake")?;
        sep = "+";
    }
    for (label, q) in ["L", "R"].into_iter().zip(s.q.chunks_exact(2)) {
        if q != [0, 0] {
            write!(
                dst,
                "{sep}{label}{:.2}/{:.2}",
                f64::from(q[0]) / 100.0,
                f64::from(q[1]) / 100.0
            )?;
            sep = "+";
        }
    }
    if s.touch != 0 {
        write!(
            dst,
            "{sep}T{:.3}x{:.3}",
            f64::from(s.tx) / 1000.0,
            f64::from(s.ty) / 1000.0
        )?;
    }
    dst.write_all(&[0])?;
    Ok(cap - dst.len() - 1)
}

/// Use the parser's own button names. Never return a truncated token.
///
/// # Safety
/// A non-null out must hold cap initialized writable bytes disjoint from s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_rec_keys(s: &PnRecordedInput, out: *mut c_char, cap: usize) -> bool {
    if out.is_null() || cap == 0 {
        return false;
    }
    // SAFETY: the caller provides the full output buffer.
    let buf = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    if record_keys(s, buf).is_ok() {
        return true;
    }
    buf[0] = 0;
    false
}

#[cfg(test)]
mod recording_tests {
    use super::*;
    #[test]
    fn held_sticks_ignore_noise_but_centre_is_exact() {
        let mut a = PnRecordedInput::default();
        let mut b = a;
        assert!(pn_hz_rec_idle(&a));
        b.q[1] = 1;
        assert!(!pn_hz_rec_same(&a, &b));
        a.q[1] = 2;
        assert!(pn_hz_rec_same(&a, &b));
        a.q[1] = 3;
        assert!(!pn_hz_rec_same(&a, &b));
        b = a;
        a.touch = 1;
        b.touch = 1;
        b.tx = 4;
        assert!(pn_hz_rec_same(&a, &b));
        b.tx = 5;
        assert!(!pn_hz_rec_same(&a, &b));
    }
    #[test]
    fn recording_uses_fixed_decimal_keys_and_a_terminator() {
        let s = PnRecordedInput {
            btn: 1 | 1 << 9 | BTN_SHAKE,
            q: [50, -25, 0, 100],
            touch: 1,
            tx: 250,
            ty: 750,
        };
        let mut out = [0xff; 160];
        let n = record_keys(&s, &mut out).unwrap();
        assert_eq!(
            &out[..=n],
            b"A+ZR+Shake+L0.50/-0.25+R0.00/1.00+T0.250x0.750\0"
        );
        // SAFETY: the shortened capacity is within out.
        assert!(!unsafe { pn_hz_rec_keys(&s, out.as_mut_ptr().cast(), n) });
        assert_eq!(out[0], 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CollectCtx {
        steps: Vec<PnKeyStep>,
        limit: usize,
        diags: Vec<(PnKeyDiagKind, Option<String>)>,
    }

    unsafe extern "C" fn collect_emit(step: *const PnKeyStep, ctx: *mut c_void) -> bool {
        // SAFETY: `ctx` is a valid `&mut CollectCtx` owned by the test helper.
        let c = unsafe { &mut *ctx.cast::<CollectCtx>() };
        if c.steps.len() >= c.limit {
            return false;
        }
        // SAFETY: `step` is passed by `pn_hz_keys_parse_list`.
        c.steps.push(unsafe { *step });
        true
    }

    unsafe extern "C" fn collect_diag(
        kind: PnKeyDiagKind,
        token: *const c_char,
        token_len: usize,
        ctx: *mut c_void,
    ) {
        // SAFETY: `ctx` is a valid `&mut CollectCtx` owned by the test helper.
        let c = unsafe { &mut *ctx.cast::<CollectCtx>() };
        let text = if token.is_null() {
            assert_eq!(token_len, 0);
            None
        } else {
            // SAFETY: `token` points to `token_len` bytes in the test input slice.
            let slice = unsafe { slice::from_raw_parts(token.cast::<u8>(), token_len) };
            Some(String::from_utf8_lossy(slice).into_owned())
        };
        c.diags.push((kind, text));
    }

    fn run_list(spec: &str, limit: usize) -> CollectCtx {
        let mut ctx = CollectCtx {
            steps: Vec::new(),
            limit,
            diags: Vec::new(),
        };
        // SAFETY: `spec` is a valid byte slice and `ctx` lives through the call.
        unsafe {
            pn_hz_keys_parse_list(
                spec.as_ptr().cast::<c_char>(),
                spec.len(),
                Some(collect_emit),
                Some(collect_diag),
                (&raw mut ctx).cast::<c_void>(),
            );
            pn_hz_keys_sort_steps(ctx.steps.as_mut_ptr(), ctx.steps.len());
        }
        ctx
    }

    fn run_combo(spec: &str) -> (PnKeyStep, Vec<(PnKeyDiagKind, Option<String>)>) {
        let mut st = PnKeyStep::new(0.0, false);
        let mut ctx = CollectCtx {
            steps: Vec::new(),
            limit: 0,
            diags: Vec::new(),
        };
        // SAFETY: `spec` is valid, `st` is writable, `ctx` lives through the call.
        unsafe {
            pn_hz_keys_parse_combo(
                spec.as_ptr().cast::<c_char>(),
                spec.len(),
                &raw mut st,
                Some(collect_diag),
                (&raw mut ctx).cast::<c_void>(),
            );
        }
        (st, ctx.diags)
    }

    #[test]
    fn all_sixteen_buttons_and_case_insensitivity() {
        let names = [
            "a", "B", "x", "Y", "ls", "RS", "l", "R", "zl", "ZR", "plus", "MINUS", "left", "UP",
            "Right", "down",
        ];
        for (bit, name) in names.iter().enumerate() {
            let (st, diags) = run_combo(name);
            assert!(diags.is_empty(), "{name}: {diags:?}");
            assert_eq!(st.btn, 1u64 << bit, "{name}");
        }
        let (st, diags) = run_combo("a+b+zr+Plus+DOWN");
        assert!(diags.is_empty());
        assert_eq!(
            st.btn,
            (1 << 0) | (1 << 1) | (1 << 9) | (1 << 10) | (1 << 15)
        );
    }

    #[test]
    fn full_sticks_and_diagonal_combinations() {
        let (st, diags) = run_combo("lleft+LUp+rright+RDown");
        assert!(diags.is_empty());
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (-32767, 32767, 32767, -32767));

        let (st2, diags2) = run_combo("LRight+LDown+RLeft+RUp");
        assert!(diags2.is_empty());
        assert_eq!(
            (st2.lx, st2.ly, st2.rx, st2.ry),
            (32767, -32767, -32767, 32767)
        );
    }

    #[test]
    fn fractional_sticks_rounding_and_validation() {
        let (st, diags) = run_combo("L0.50/-0.25+R-0.6/0.4");
        assert!(diags.is_empty());
        assert_eq!(st.lx, 16384);
        assert_eq!(st.ly, -8192);
        assert_eq!(st.rx, (-0.6_f32 * 32767.0).round_ties_even() as i32);
        assert_eq!(st.ry, (0.4_f32 * 32767.0).round_ties_even() as i32);

        // Case-sensitive 'L'/'R', bounds <= 1.0, and well-formed separator required.
        let (bad, diags) = run_combo("l0.5/0.5+r0.5/0.5+L1.1/0.0+R0.0/-1.01+L/0.5+L0.5/+L0.5 /0.5");
        assert_eq!((bad.lx, bad.ly, bad.rx, bad.ry), (0, 0, 0, 0));
        assert_eq!(diags.len(), 7);
        assert!(diags.iter().all(|(k, _)| *k == PnKeyDiagKind::UnknownKey));
    }

    #[test]
    fn touch_and_shake_syntax() {
        let (st, diags) = run_combo("T0.31x0.62+shake");
        assert!(diags.is_empty());
        assert_eq!(st.tap, 1);
        assert_eq!(st.tx, 0.31_f32);
        assert_eq!(st.ty, 0.62_f32);
        assert_eq!(st.btn, BTN_SHAKE);

        let (st2, diags2) = run_combo("t0.250x0.750+SHAKE");
        assert!(diags2.is_empty());
        assert_eq!(st2.tap, 1);
        assert_eq!(st2.tx, 0.25_f32);
        assert_eq!(st2.ty, 0.75_f32);
        assert_eq!(st2.btn, BTN_SHAKE);

        // Trailing decimal point ("T0.x0.5") parses as (0.0, 0.5), matching C sscanf("%fx%f").
        let (dot_touch, diags_dot) = run_combo("T0.x0.5");
        assert!(diags_dot.is_empty());
        assert_eq!(dot_touch.tap, 1);
        assert_eq!(dot_touch.tx, 0.0_f32);
        assert_eq!(dot_touch.ty, 0.5_f32);

        // Hex-float lookalikes ("T0x0.5", "T0x.5") and non-finite overflow are rejected as unknown.
        let (bad, diags3) = run_combo("T0x0.5+T0x.5+T1e40x0.5+T0.5X0.5");
        assert_eq!(bad.tap, 0);
        assert_eq!(diags3.len(), 4);
        assert!(diags3.iter().all(|(k, _)| *k == PnKeyDiagKind::UnknownKey));
    }

    #[test]
    fn combo_plus_edge_cases_match_c() {
        let (st, diags) = run_combo("A+");
        assert!(diags.is_empty(), "trailing '+' must not emit UnknownKey");
        assert_eq!(st.btn, 1);

        let (st2, diags2) = run_combo("A++B");
        assert_eq!(st2.btn, 3);
        assert_eq!(
            diags2,
            vec![(PnKeyDiagKind::UnknownKey, Some(String::new()))]
        );

        let (st3, diags3) = run_combo("+A");
        assert_eq!(st3.btn, 1);
        assert_eq!(
            diags3,
            vec![(PnKeyDiagKind::UnknownKey, Some(String::new()))]
        );

        let (st4, diags4) = run_combo("");
        assert_eq!(st4.btn, 0);
        assert!(diags4.is_empty());
    }

    #[test]
    fn repeats_interleaving_and_stable_time_sort() {
        let ctx = run_list(
            "290:A*3/3,291:Left*3/3 291.5:B*3/3\n300:X,300:Y",
            PN_KEY_STEPS,
        );
        assert!(ctx.diags.is_empty());
        let expected = [
            1u64 << 0,
            1 << 12,
            1 << 1,
            1 << 0,
            1 << 12,
            1 << 1,
            1 << 0,
            1 << 12,
            1 << 1,
            1 << 2,
            1 << 3,
        ];
        let got: Vec<u64> = ctx.steps.iter().map(|s| s.btn).collect();
        assert_eq!(got, expected);

        // Default interval of 1.0 when '/' is omitted, and rep < 1 clamped to 1.
        let ctx2 = run_list("5:A*3,10:B*0/2,12:X*-4", PN_KEY_STEPS);
        assert!(ctx2.diags.is_empty());
        assert_eq!(ctx2.steps.len(), 5);
        assert_eq!(
            ctx2.steps.iter().map(|s| s.at).collect::<Vec<_>>(),
            vec![5.0, 6.0, 7.0, 10.0, 12.0]
        );
    }

    #[test]
    fn frame_vs_second_holds_and_all_framed() {
        let ctx = run_list("f10:A~f2,\nf12:A+L0.50/-0.25~F3,\nF20:B~0.5", PN_KEY_STEPS);
        assert!(ctx.diags.is_empty());
        assert_eq!(ctx.steps.len(), 3);
        assert_eq!(
            (ctx.steps[0].frame, ctx.steps[0].fhold, ctx.steps[0].hold),
            (1, 1, 2.0)
        );
        assert_eq!(
            (
                ctx.steps[1].frame,
                ctx.steps[1].fhold,
                ctx.steps[1].hold,
                ctx.steps[1].lx,
                ctx.steps[1].ly
            ),
            (1, 1, 3.0, 16384, -8192)
        );
        assert_eq!(
            (ctx.steps[2].frame, ctx.steps[2].fhold, ctx.steps[2].hold),
            (1, 0, 0.5)
        );
        assert!(!all_framed(&ctx.steps));
        assert!(all_framed(&ctx.steps[..2]));
        assert!(!all_framed(&[]));
    }

    #[test]
    fn mixed_frame_and_second_list_preserves_listed_order() {
        let ctx = run_list("10:A,f5:B,2:X", PN_KEY_STEPS);
        assert!(ctx.diags.is_empty());
        assert_eq!(
            ctx.steps
                .iter()
                .map(|s| (s.frame, s.at, s.btn))
                .collect::<Vec<_>>(),
            vec![(0, 10.0, 1 << 0), (1, 5.0, 1 << 1), (0, 2.0, 1 << 2)]
        );
    }

    #[test]
    fn diagnostics_missing_colon_unknown_key_and_overflow() {
        let ctx = run_list("badstep,1:A+Bogus,2:B*5/1,9:X", 3);
        assert_eq!(ctx.steps.len(), 3);
        assert_eq!(
            ctx.diags,
            vec![
                (PnKeyDiagKind::MissingColon, Some("badstep".to_string())),
                (PnKeyDiagKind::UnknownKey, Some("Bogus".to_string())),
                (PnKeyDiagKind::Overflow, None),
            ]
        );
        // Step "9:X" after overflow was never parsed or emitted.
        assert_eq!(ctx.steps[0].btn, 1 << 0);
        assert_eq!(ctx.steps[1].btn, 1 << 1);
        assert_eq!(ctx.steps[2].btn, 1 << 1);
    }

    #[test]
    fn null_pointers_and_empty_inputs_are_safe() {
        // SAFETY: all functions explicitly accept null pointers and zero lengths.
        unsafe {
            pn_hz_keys_parse_combo(ptr::null(), 10, ptr::null_mut(), None, ptr::null_mut());
            let mut st = PnKeyStep::new(0.0, false);
            pn_hz_keys_parse_combo(ptr::null(), 5, &raw mut st, None, ptr::null_mut());
            pn_hz_keys_parse_combo(c"A".as_ptr(), 1, ptr::null_mut(), None, ptr::null_mut());
            pn_hz_keys_parse_list(ptr::null(), 10, None, None, ptr::null_mut());
            pn_hz_keys_parse_list(c"1:A".as_ptr(), 3, None, None, ptr::null_mut());
            pn_hz_keys_sort_steps(ptr::null_mut(), 5);
            pn_hz_keys_sort_steps(&raw mut st, 1);
            assert!(!pn_hz_keys_all_framed(ptr::null(), 5));
            assert!(!pn_hz_keys_all_framed(&raw const st, 0));
        }
    }

    #[test]
    fn fifty_thousand_step_recording_parses_and_sorts() {
        let mut spec = String::with_capacity(50_000 * 24);
        for i in 0..50_000 {
            use std::fmt::Write;
            let _ = writeln!(spec, "f{}:A+L0.50/-0.25~f1,", 2 * i);
        }
        let ctx = run_list(&spec, PN_KEY_STEPS);
        assert!(ctx.diags.is_empty());
        assert_eq!(ctx.steps.len(), 50_000);
        assert_eq!(ctx.steps[49_999].at, 99_998.0);
        assert_eq!(ctx.steps[49_999].lx, 16384);
        assert_eq!(ctx.steps[49_999].ly, -8192);
        assert!(all_framed(&ctx.steps));
    }

    #[test]
    fn sort_handles_nan_and_preserves_signed_zero_order() {
        // 0.0 * inf yields NaN on step 0, inf on steps 1..25 (>20 exercises driftsort's full path).
        let ctx = run_list("0:A*25/1e309,1:B", PN_KEY_STEPS);
        assert!(ctx.diags.is_empty());
        assert_eq!(ctx.steps.len(), 26);
        assert_eq!(ctx.steps[0].btn, 1 << 1);
        assert_eq!(ctx.steps[0].at, 1.0);
        assert!(ctx.steps.last().unwrap().at.is_nan());

        // -0.0 and +0.0 compare equal so stable sort preserves their listed order.
        let ctx_zero = run_list("0:A,-0.0:B,0.0:X,-0:Y", PN_KEY_STEPS);
        assert!(ctx_zero.diags.is_empty());
        assert_eq!(
            ctx_zero.steps.iter().map(|s| s.btn).collect::<Vec<_>>(),
            vec![1 << 0, 1 << 1, 1 << 2, 1 << 3]
        );

        // Distinct non-zero frame flags (1 vs 2) are both framed and still sort by `at`.
        let mut steps = [
            PnKeyStep {
                frame: 2,
                ..PnKeyStep::new(20.0, true)
            },
            PnKeyStep {
                frame: 1,
                ..PnKeyStep::new(10.0, true)
            },
        ];
        sort_steps(&mut steps);
        assert_eq!(steps[0].at, 10.0);
        assert_eq!(steps[1].at, 20.0);
    }
}
