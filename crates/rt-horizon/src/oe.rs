// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_oe.c.
//! Operating environment (`nn::oe`) state rules (`engine/host/hle_oe.c`): the coalescing
//! notification ring queue (`AppletMessage` 15, 30, 31, 300), focus-handling mode and
//! library-applet focus nesting, `DM_GRAPHICS_SCALE` parsing and mode/scale state transitions,
//! and the `DM_OE_SCRIPT` entry parser. The `HLE_FORCE` hooks, locks, condvars, `SystemEvent`
//! bindings, simple state atomics, `ExecuteProgram`, `TryPopLaunchParameter` file I/O, and
//! `oe_script` thread stay in C.

use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub const PN_OE_MSG_FOCUS: u32 = 15;
pub const PN_OE_MSG_OPMODE: u32 = 30;
pub const PN_OE_MSG_PERFMODE: u32 = 31;
pub const PN_OE_MSG_GFXSCALE: u32 = 300;
pub const PN_OE_MQ_CAP: usize = 32;
pub const PN_OE_GFX_SCALE_FOLLOW: i32 = 3;
pub const PN_OE_GFX_SCALE_KEEP: i32 = -2;

/// Cap `DM_OE_SCRIPT` delays at 1 year in ns so `t0 + at_ns` cannot overflow `u64`.
const MAX_SCRIPT_DELAY_NS: u64 = 365 * 24 * 3600 * 1_000_000_000;

/// Coalescing FIFO ring queue for `nn::oe` system notifications (guarded by `g_mq_lock` in C).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnOeQueue {
    pub buf: [u32; PN_OE_MQ_CAP],
    pub head: i32,
    pub len: i32,
}

impl Default for PnOeQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl PnOeQueue {
    pub const fn new() -> Self {
        Self {
            buf: [0; PN_OE_MQ_CAP],
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, msg: u32) -> PnOePushResult {
        let head = self.head.rem_euclid(PN_OE_MQ_CAP as i32) as usize;
        let len = usize::try_from(self.len).unwrap_or(0).min(PN_OE_MQ_CAP);
        if matches!(
            msg,
            PN_OE_MSG_FOCUS | PN_OE_MSG_OPMODE | PN_OE_MSG_PERFMODE | PN_OE_MSG_GFXSCALE
        ) {
            for i in 0..len {
                if self.buf[(head + i) % PN_OE_MQ_CAP] == msg {
                    return PnOePushResult::Coalesced;
                }
            }
        }
        if len >= PN_OE_MQ_CAP {
            return PnOePushResult::Overflow;
        }
        self.buf[(head + len) % PN_OE_MQ_CAP] = msg;
        self.head = head as i32;
        self.len = (len + 1) as i32;
        PnOePushResult::Pushed
    }

    pub fn pop(&mut self) -> Option<u32> {
        if self.len <= 0 {
            self.len = 0;
            return None;
        }
        let head = self.head.rem_euclid(PN_OE_MQ_CAP as i32) as usize;
        let len = (self.len as usize).min(PN_OE_MQ_CAP);
        let msg = self.buf[head];
        self.head = ((head + 1) % PN_OE_MQ_CAP) as i32;
        self.len = (len - 1) as i32;
        Some(msg)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnOePushResult {
    Pushed = 0,
    Coalesced = 1,
    Overflow = 2,
}

/// Focus and library-applet nesting step: updated count, visible state, underflow/change/notify flags.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnOeFocusStep {
    pub applets: i32,
    pub seen: i32,
    pub underflow: bool,
    pub changed: bool,
    pub notify: bool,
}

/// Result of parsing `DM_GRAPHICS_SCALE` (`0..=2` fixed or `PN_OE_GFX_SCALE_FOLLOW`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnOeGfxScaleParse {
    pub setting: i32,
    pub invalid: bool,
}

/// Computed operation-mode / graphics-scale transition and change flags.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnOeStateTransition {
    pub new_opmode: i32,
    pub new_scale_setting: i32,
    pub new_gfx_scale: i32,
    pub opmode_changed: bool,
    pub scale_setting_changed: bool,
    pub scale_changed: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnOeScriptKind {
    Focus = 0,
    OpMode = 1,
    GfxScale = 2,
    Bg = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnOeScriptStatus {
    Ok = 0,
    BadFormat = 1,
    UnknownKey = 2,
}

/// Parsed `DM_OE_SCRIPT` entry (`key=value@seconds`; `at_ns` clamped to `0..=1 year`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnOeScriptEntry {
    pub status: PnOeScriptStatus,
    pub kind: PnOeScriptKind,
    pub value: i32,
    pub at_ns: u64,
}

fn focus_notifies(focus_mode: i32) -> bool {
    focus_mode != 0 && focus_mode != 3
}

pub fn focus_step(
    applets: i32,
    window_focus: i32,
    prev_seen: i32,
    focus_mode: i32,
    delta: i32,
) -> PnOeFocusStep {
    let next = i64::from(applets) + i64::from(delta);
    if next < 0 {
        return PnOeFocusStep {
            applets,
            seen: prev_seen,
            underflow: true,
            changed: false,
            notify: false,
        };
    }
    let next_applets = next.min(i64::from(i32::MAX)) as i32;
    let seen = if window_focus == 1 && next_applets != 0 {
        2
    } else {
        window_focus
    };
    let changed = seen != prev_seen;
    PnOeFocusStep {
        applets: next_applets,
        seen,
        underflow: false,
        changed,
        notify: changed && focus_notifies(focus_mode),
    }
}

pub fn parse_gfx_scale(bytes: Option<&[u8]>) -> PnOeGfxScaleParse {
    match bytes {
        None | Some(b"") => PnOeGfxScaleParse {
            setting: PN_OE_GFX_SCALE_FOLLOW,
            invalid: false,
        },
        Some(b"0") => PnOeGfxScaleParse {
            setting: 0,
            invalid: false,
        },
        Some(b"1") => PnOeGfxScaleParse {
            setting: 1,
            invalid: false,
        },
        Some(b"2") => PnOeGfxScaleParse {
            setting: 2,
            invalid: false,
        },
        Some(_) => PnOeGfxScaleParse {
            setting: PN_OE_GFX_SCALE_FOLLOW,
            invalid: true,
        },
    }
}

fn gfx_scale_of(setting: i32, mode: i32) -> i32 {
    if setting < PN_OE_GFX_SCALE_FOLLOW {
        setting
    } else {
        i32::from(mode == 1)
    }
}

/// The two graphics scale queries must agree with the scale used for notifications.
#[repr(C)]
pub struct PnOeGraphics {
    pub scale: i32,
    pub parameters: u32,
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_oe_graphics(setting: i32, mode: i32) -> PnOeGraphics {
    let scale = gfx_scale_of(setting, mode);
    PnOeGraphics {
        scale,
        parameters: 10u32.wrapping_mul((scale + 1) as u32),
    }
}

#[repr(C)]
pub struct PnOeResolution {
    pub width: i32,
    pub height: i32,
}

/// Default display resolution follows operation mode even with an explicit graphics scale.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_oe_resolution(mode: i32) -> PnOeResolution {
    let (width, height) = if mode == 1 { (1920, 1080) } else { (1280, 720) };
    PnOeResolution { width, height }
}

pub fn state_transition(
    cur_opmode: i32,
    cur_scale_setting: i32,
    req_opmode: i32,
    req_scale_setting: i32,
) -> PnOeStateTransition {
    let nm = if req_opmode < 0 {
        cur_opmode
    } else {
        req_opmode
    };
    let ns = if req_scale_setting == PN_OE_GFX_SCALE_KEEP {
        cur_scale_setting
    } else if !(0..=2).contains(&req_scale_setting) {
        PN_OE_GFX_SCALE_FOLLOW
    } else {
        req_scale_setting
    };
    let new_gfx_scale = gfx_scale_of(ns, nm);
    PnOeStateTransition {
        new_opmode: nm,
        new_scale_setting: ns,
        new_gfx_scale,
        opmode_changed: nm != cur_opmode,
        scale_setting_changed: ns != cur_scale_setting,
        scale_changed: new_gfx_scale != gfx_scale_of(cur_scale_setting, cur_opmode),
    }
}

const BAD_SCRIPT_ENTRY: PnOeScriptEntry = PnOeScriptEntry {
    status: PnOeScriptStatus::BadFormat,
    kind: PnOeScriptKind::Focus,
    value: 0,
    at_ns: 0,
};

fn trim_c_start(s: &str) -> &str {
    s.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c'])
}

fn trim_c_end(s: &str) -> &str {
    s.trim_end_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c'])
}

pub fn parse_script_entry(entry: &[u8]) -> PnOeScriptEntry {
    let Ok(text) = std::str::from_utf8(entry) else {
        return BAD_SCRIPT_ENTRY;
    };
    let Some((key, rhs)) = text.split_once('=') else {
        return BAD_SCRIPT_ENTRY;
    };
    if key.is_empty() || key.len() > 15 || !key.bytes().all(|b| b.is_ascii_lowercase()) {
        return BAD_SCRIPT_ENTRY;
    }
    let Some((val_part, at_part)) = rhs.split_once('@') else {
        return BAD_SCRIPT_ENTRY;
    };
    let Ok(val) = trim_c_start(val_part).parse::<i32>() else {
        return BAD_SCRIPT_ENTRY;
    };
    let at_str = trim_c_end(trim_c_start(at_part));
    let Ok(at_sec) = at_str.parse::<f64>() else {
        return BAD_SCRIPT_ENTRY;
    };
    if !at_sec.is_finite() {
        return BAD_SCRIPT_ENTRY;
    }
    let at_ns = if at_sec <= 0.0 {
        0
    } else {
        let ns = at_sec * 1e9;
        if ns >= MAX_SCRIPT_DELAY_NS as f64 {
            MAX_SCRIPT_DELAY_NS
        } else {
            ns as u64
        }
    };
    let (kind, value) = match key {
        "focus" => (PnOeScriptKind::Focus, val),
        "opmode" => (PnOeScriptKind::OpMode, val),
        "gscale" => (
            PnOeScriptKind::GfxScale,
            if val < 0 { PN_OE_GFX_SCALE_FOLLOW } else { val },
        ),
        "bg" => (PnOeScriptKind::Bg, val),
        _ => {
            return PnOeScriptEntry {
                status: PnOeScriptStatus::UnknownKey,
                kind: PnOeScriptKind::Focus,
                value: val,
                at_ns,
            };
        }
    };
    PnOeScriptEntry {
        status: PnOeScriptStatus::Ok,
        kind,
        value,
        at_ns,
    }
}

/// Pushes `msg` into `q`, coalescing 15/30/31/300 at their first queued position.
///
/// # Safety
/// `q` must be null or an exclusively locked pointer to an initialized [`PnOeQueue`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_oe_mq_push(q: *mut PnOeQueue, msg: u32) -> PnOePushResult {
    catch_unwind(AssertUnwindSafe(|| {
        if q.is_null() {
            return PnOePushResult::Overflow;
        }
        // SAFETY: caller holds `g_mq_lock` and guarantees `q` is valid and initialized.
        unsafe { &mut *q }.push(msg)
    }))
    .unwrap_or(PnOePushResult::Overflow)
}

/// Pops the oldest notification from `q` into `out`; leaves `*out` untouched when empty.
///
/// # Safety
/// `q` must be null or an exclusively locked pointer to [`PnOeQueue`]; `out` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_oe_mq_pop(q: *mut PnOeQueue, out: *mut u32) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if q.is_null() || out.is_null() {
            return false;
        }
        // SAFETY: caller holds `g_mq_lock`; `q` and `out` are valid per contract.
        let Some(msg) = (unsafe { &mut *q }).pop() else {
            return false;
        };
        // SAFETY: `out` is non-null and writable per contract.
        unsafe { out.write(msg) };
        true
    }))
    .unwrap_or(false)
}

/// Computes one focus / library-applet nesting step.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_oe_focus_step(
    applets: i32,
    window_focus: i32,
    prev_seen: i32,
    focus_mode: i32,
    delta: i32,
) -> PnOeFocusStep {
    catch_unwind(|| focus_step(applets, window_focus, prev_seen, focus_mode, delta)).unwrap_or(
        PnOeFocusStep {
            applets,
            seen: prev_seen,
            underflow: false,
            changed: false,
            notify: false,
        },
    )
}

/// Parses `DM_GRAPHICS_SCALE` (`env` may be null).
///
/// # Safety
/// `env` must be null or a NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_oe_parse_gfx_scale(env: *const c_char) -> PnOeGfxScaleParse {
    catch_unwind(AssertUnwindSafe(|| {
        let bytes = if env.is_null() {
            None
        } else {
            // SAFETY: caller guarantees `env` is a NUL-terminated string.
            Some(unsafe { CStr::from_ptr(env) }.to_bytes())
        };
        parse_gfx_scale(bytes)
    }))
    .unwrap_or(PnOeGfxScaleParse {
        setting: PN_OE_GFX_SCALE_FOLLOW,
        invalid: false,
    })
}

/// Computes an operation-mode / graphics-scale transition and which answers changed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_oe_state_transition(
    cur_opmode: i32,
    cur_scale_setting: i32,
    req_opmode: i32,
    req_scale_setting: i32,
) -> PnOeStateTransition {
    catch_unwind(|| state_transition(cur_opmode, cur_scale_setting, req_opmode, req_scale_setting))
        .unwrap_or(PnOeStateTransition {
            new_opmode: cur_opmode,
            new_scale_setting: cur_scale_setting,
            new_gfx_scale: gfx_scale_of(cur_scale_setting, cur_opmode),
            opmode_changed: false,
            scale_setting_changed: false,
            scale_changed: false,
        })
}

/// Parses one comma-delimited `DM_OE_SCRIPT` entry (`key=value@seconds`).
///
/// # Safety
/// `entry` must be null or a NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_oe_script_parse_entry(entry: *const c_char) -> PnOeScriptEntry {
    catch_unwind(AssertUnwindSafe(|| {
        if entry.is_null() {
            return BAD_SCRIPT_ENTRY;
        }
        // SAFETY: caller guarantees `entry` is a NUL-terminated string.
        parse_script_entry(unsafe { CStr::from_ptr(entry) }.to_bytes())
    }))
    .unwrap_or(BAD_SCRIPT_ENTRY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn mq_coalesces_wraps_and_detects_overflow() {
        let mut q = PnOeQueue::new();
        assert_eq!(q.pop(), None);
        let state_msgs = [
            PN_OE_MSG_FOCUS,
            PN_OE_MSG_OPMODE,
            PN_OE_MSG_PERFMODE,
            PN_OE_MSG_GFXSCALE,
        ];
        for m in state_msgs {
            assert_eq!(q.push(m), PnOePushResult::Pushed);
        }
        for m in state_msgs {
            assert_eq!(q.push(m), PnOePushResult::Coalesced);
        }
        assert_eq!(q.pop(), Some(PN_OE_MSG_FOCUS));
        assert_eq!(q.push(PN_OE_MSG_FOCUS), PnOePushResult::Pushed);
        assert_eq!(
            [q.pop(), q.pop(), q.pop(), q.pop(), q.pop()],
            [
                Some(PN_OE_MSG_OPMODE),
                Some(PN_OE_MSG_PERFMODE),
                Some(PN_OE_MSG_GFXSCALE),
                Some(PN_OE_MSG_FOCUS),
                None,
            ]
        );
        for _ in 0..PN_OE_MQ_CAP {
            assert_eq!(q.push(16), PnOePushResult::Pushed);
        }
        assert_eq!(q.push(16), PnOePushResult::Overflow);
        assert_eq!(q.push(PN_OE_MSG_FOCUS), PnOePushResult::Overflow);
        for _ in 0..PN_OE_MQ_CAP {
            assert_eq!(q.pop(), Some(16));
        }
        for _ in 0..31 {
            assert_eq!(q.push(PN_OE_MSG_FOCUS), PnOePushResult::Pushed);
            assert_eq!(q.pop(), Some(PN_OE_MSG_FOCUS));
        }
        assert_eq!(q.push(PN_OE_MSG_FOCUS), PnOePushResult::Pushed);
        assert_eq!(q.push(PN_OE_MSG_OPMODE), PnOePushResult::Pushed);
        assert_eq!(q.push(PN_OE_MSG_FOCUS), PnOePushResult::Coalesced);
        let mut out = 999u32;
        // SAFETY: `q` and `out` are valid locals; null guards are explicitly tested.
        unsafe {
            assert!(pn_hz_oe_mq_pop(&mut q, &mut out) && out == PN_OE_MSG_FOCUS);
            assert!(pn_hz_oe_mq_pop(&mut q, &mut out) && out == PN_OE_MSG_OPMODE);
            out = 777;
            assert!(!pn_hz_oe_mq_pop(&mut q, &mut out) && out == 777);
            assert!(!pn_hz_oe_mq_pop(ptr::null_mut(), &mut out));
            assert!(!pn_hz_oe_mq_pop(&mut q, ptr::null_mut()));
            assert_eq!(
                pn_hz_oe_mq_push(ptr::null_mut(), PN_OE_MSG_FOCUS),
                PnOePushResult::Overflow
            );
        }
    }

    #[test]
    fn focus_modes_and_library_applet_nesting() {
        let s1 = focus_step(0, 1, 1, -1, 1);
        assert_eq!(
            (s1.applets, s1.seen, s1.changed, s1.notify),
            (1, 2, true, true)
        );
        assert!(!focus_step(1, 1, 2, -1, 1).changed);
        assert!(!focus_step(2, 2, 2, -1, 0).changed);
        assert!(!focus_step(2, 1, 2, -1, 0).changed);
        let bg = focus_step(2, 3, 2, -1, 0);
        assert_eq!((bg.seen, bg.changed, bg.notify), (3, true, true));
        let fg = focus_step(2, 1, 3, -1, 0);
        assert_eq!((fg.seen, fg.changed, fg.notify), (2, true, true));
        assert_eq!(focus_step(2, 1, 2, -1, -1).seen, 2);
        assert_eq!(focus_step(1, 1, 2, -1, -1).seen, 1);
        assert!(!focus_step(0, 1, 1, 0, 1).notify);
        assert!(focus_step(0, 1, 1, 1, 1).notify);
        assert!(focus_step(0, 1, 1, 2, 1).notify);
        assert!(!focus_step(0, 1, 1, 3, 1).notify);
        assert!(focus_step(0, 1, 1, -1, -1).underflow);
    }

    #[test]
    fn display_queries_agree_with_mode_and_notifications() {
        for (mode, size) in [(0, (1280, 720)), (1, (1920, 1080))] {
            let res = pn_hz_oe_resolution(mode);
            assert_eq!((res.width, res.height), size);
            for (setting, expected) in [(0, 0), (1, 1), (2, 2), (PN_OE_GFX_SCALE_FOLLOW, mode)] {
                let answer = pn_hz_oe_graphics(setting, mode);
                assert_eq!(answer.scale, expected);
                assert_eq!(answer.parameters, 10 * (expected as u32 + 1));
                let change = state_transition(1 - mode, setting, mode, PN_OE_GFX_SCALE_KEEP);
                assert_eq!(answer.scale, change.new_gfx_scale);
            }
        }
    }

    #[test]
    fn gfx_scale_parse_and_state_transitions() {
        assert_eq!(
            parse_gfx_scale(None),
            PnOeGfxScaleParse {
                setting: 3,
                invalid: false
            }
        );
        assert_eq!(
            parse_gfx_scale(Some(b"")),
            PnOeGfxScaleParse {
                setting: 3,
                invalid: false
            }
        );
        for (raw, want) in [(b"0".as_slice(), 0), (b"1", 1), (b"2", 2)] {
            assert_eq!(
                parse_gfx_scale(Some(raw)),
                PnOeGfxScaleParse {
                    setting: want,
                    invalid: false
                }
            );
        }
        for bad in [b"3".as_slice(), b"-1", b"01", b"x"] {
            assert_eq!(
                parse_gfx_scale(Some(bad)),
                PnOeGfxScaleParse {
                    setting: 3,
                    invalid: true
                }
            );
        }
        let t1 = state_transition(0, 0, 0, 2);
        assert!(!t1.opmode_changed && t1.scale_setting_changed && t1.scale_changed);
        assert_eq!(t1.new_gfx_scale, 2);
        let t2 = state_transition(1, 3, 0, PN_OE_GFX_SCALE_KEEP);
        assert_eq!(
            (t2.new_opmode, t2.new_scale_setting, t2.new_gfx_scale),
            (0, 3, 0)
        );
        assert!(t2.opmode_changed && !t2.scale_setting_changed && t2.scale_changed);
        let t3 = state_transition(0, 3, 1, 0);
        assert!(t3.opmode_changed && t3.scale_setting_changed && !t3.scale_changed);
        let t4 = state_transition(1, 0, -1, -1);
        assert_eq!(
            (t4.new_opmode, t4.new_scale_setting, t4.new_gfx_scale),
            (1, 3, 1)
        );
        assert!(!t4.opmode_changed && t4.scale_setting_changed && t4.scale_changed);
    }

    #[test]
    fn script_entry_parser_handles_keys_clamping_and_errors() {
        assert_eq!(
            parse_script_entry(b"focus=3@10"),
            PnOeScriptEntry {
                status: PnOeScriptStatus::Ok,
                kind: PnOeScriptKind::Focus,
                value: 3,
                at_ns: 10_000_000_000
            }
        );
        assert_eq!(
            parse_script_entry(b"opmode=0@30.5"),
            PnOeScriptEntry {
                status: PnOeScriptStatus::Ok,
                kind: PnOeScriptKind::OpMode,
                value: 0,
                at_ns: 30_500_000_000
            }
        );
        assert_eq!(
            parse_script_entry(b"gscale=-1@40"),
            PnOeScriptEntry {
                status: PnOeScriptStatus::Ok,
                kind: PnOeScriptKind::GfxScale,
                value: 3,
                at_ns: 40_000_000_000
            }
        );
        assert_eq!(
            parse_script_entry(b"bg=1@1e-3"),
            PnOeScriptEntry {
                status: PnOeScriptStatus::Ok,
                kind: PnOeScriptKind::Bg,
                value: 1,
                at_ns: 1_000_000
            }
        );
        assert_eq!(parse_script_entry(b"focus=1@-5").at_ns, 0);
        assert_eq!(
            parse_script_entry(b"focus=1@1e20").at_ns,
            MAX_SCRIPT_DELAY_NS
        );
        assert_eq!(
            parse_script_entry(b"other=1@2").status,
            PnOeScriptStatus::UnknownKey
        );
        for bad in [
            b"".as_slice(),
            b"focus=1",
            b"=1@2",
            b"FOCUS=1@2",
            b"abcdefghijklmnop=1@2",
            b"focus=abc@2",
            b"focus=1@inf",
            b"focus=1@2s",
        ] {
            assert_eq!(parse_script_entry(bad).status, PnOeScriptStatus::BadFormat);
        }
        // SAFETY: null pointer is explicitly handled.
        assert_eq!(
            unsafe { pn_hz_oe_script_parse_entry(ptr::null()) }.status,
            PnOeScriptStatus::BadFormat
        );
    }
}
