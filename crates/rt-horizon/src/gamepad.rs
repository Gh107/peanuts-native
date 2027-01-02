// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/android/input_map.c.
//! A gamepad as Android reports it, its key and axis events, turned into the buttons and sticks of a Switch controller
//! (`crates/rt-horizon/src/host_os/launcher/devices.rs`): the default mapping, the player's own (`DM_PAD_MAP`, the launcher's Button
//! mapping), the triggers and the hat as buttons, and the sticks' dead zones and range.
//!
//! Android names the face buttons by position as on an Xbox pad (`BUTTON_A` bottom, `B` right, `X` left, `Y` top). The
//! Switch's layout is A right, B bottom, X top, Y left, so by default a pad maps by position.
//!
//! The players, the locks, the switches and the log are the devices'; the on-screen controls are [`crate::touch_controls`].

use std::ffi::{CStr, c_char};

use crate::pads::PnPadRead;

/// The physical sources a map can name.
pub const PN_GAMEPAD_SOURCES: usize = 18;

/// A stick's full tilt (`engine/host/dm_input.h`, `DM_STICK_MAX`).
const STICK_MAX: f32 = 32767.0;

/// The Switch's buttons, by their bit (`engine/host/dm_input.h`, `DM_BTN_*`).
const SWITCH: [&CStr; 16] = [
    c"A", c"B", c"X", c"Y", c"LS", c"RS", c"L", c"R", c"ZL", c"ZR", c"PLUS", c"MINUS", c"LEFT",
    c"UP", c"RIGHT", c"DOWN",
];
const A: u64 = 1 << 0;
const B: u64 = 1 << 1;
const X: u64 = 1 << 2;
const Y: u64 = 1 << 3;
const LS: u64 = 1 << 4;
const RS: u64 = 1 << 5;
const L: u64 = 1 << 6;
const R: u64 = 1 << 7;
const ZL: u64 = 1 << 8;
const ZR: u64 = 1 << 9;
const PLUS: u64 = 1 << 10;
const MINUS: u64 = 1 << 11;
const LEFT: u64 = 1 << 12;
const UP: u64 = 1 << 13;
const RIGHT: u64 = 1 << 14;
const DOWN: u64 = 1 << 15;

/// The sources a map can name: the key's name without `KEYCODE_`, its number (`android/keycodes.h`) and the button it is
/// by position. 0: `BUTTON_C` and `BUTTON_Z` are nothing until a map names them.
const SOURCES: [(&str, i32, u64); PN_GAMEPAD_SOURCES] = [
    ("BUTTON_A", 96, B),
    ("BUTTON_B", 97, A),
    ("BUTTON_X", 99, Y),
    ("BUTTON_Y", 100, X),
    ("BUTTON_L1", 102, L),
    ("BUTTON_R1", 103, R),
    ("BUTTON_L2", 104, ZL),
    ("BUTTON_R2", 105, ZR),
    ("BUTTON_THUMBL", 106, LS),
    ("BUTTON_THUMBR", 107, RS),
    ("BUTTON_START", 108, PLUS),
    ("BUTTON_SELECT", 109, MINUS),
    ("DPAD_UP", 19, UP),
    ("DPAD_DOWN", 20, DOWN),
    ("DPAD_LEFT", 21, LEFT),
    ("DPAD_RIGHT", 22, RIGHT),
    ("BUTTON_C", 98, 0),
    ("BUTTON_Z", 101, 0),
];
/// The sources the analog triggers and the hat count as.
const SRC_L2: usize = 6;
const SRC_R2: usize = 7;
const SRC_UP: usize = 12;
const SRC_DOWN: usize = 13;
const SRC_LEFT: usize = 14;
const SRC_RIGHT: usize = 15;

/// MotionEvent's axes (`android/input.h`).
mod axis {
    pub(super) const X: i32 = 0;
    pub(super) const Y: i32 = 1;
    pub(super) const Z: i32 = 11;
    pub(super) const RX: i32 = 12;
    pub(super) const RY: i32 = 13;
    pub(super) const RZ: i32 = 14;
    pub(super) const HAT_X: i32 = 15;
    pub(super) const HAT_Y: i32 = 16;
    pub(super) const LTRIGGER: i32 = 17;
    pub(super) const RTRIGGER: i32 = 18;
    pub(super) const GAS: i32 = 22;
    pub(super) const BRAKE: i32 = 23;
}

/// [`PnGamepad::z_kind`]: Z and RZ are the right stick.
pub const PN_GAMEPAD_Z_STICK: i32 = 1;
/// [`PnGamepad::z_kind`]: Z and RZ are the triggers.
pub const PN_GAMEPAD_Z_TRIGGERS: i32 = 2;

/// Bits of [`PnGamepadSticks::invert`].
const INVERT_RX: i32 = 1;
const INVERT_RY: i32 = 2;

/// A button map: a source with an entry presses that button, or nothing, whatever the pad's labels say; one without keeps
/// the default. Zeros are the empty map.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnGamepadMap {
    /// The button of each source with an entry, 0 for none.
    pub to: [u64; PN_GAMEPAD_SOURCES],
    /// The sources with an entry.
    pub set: u32,
}

/// What a gamepad's events have left so far. Zeros are a pad at rest with the default mapping.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnGamepad {
    /// Its map, or NULL for the default mapping.
    pub map: *const PnGamepadMap,
    /// The buttons held from key events: those of the sources in `held`.
    pub keys: u64,
    /// The sticks as Android reports them: -1 to 1, y down.
    pub lx: f32,
    pub ly: f32,
    pub rx: f32,
    pub ry: f32,
    /// The D-pad's hat: -1, 0 or 1.
    pub hat_x: f32,
    pub hat_y: f32,
    /// The analog triggers, 0 to 1.
    pub lt: f32,
    pub rt: f32,
    /// The triggers as buttons: on past 0.5, off again at 0.4.
    pub lt_on: bool,
    pub rt_on: bool,
    /// The sources held from key events, a bit each. A map can give two of them the same button.
    pub held: u32,
    /// What Z and RZ are on a pad that also has RX and RY and no trigger axis: 0 not known yet, [`PN_GAMEPAD_Z_STICK`] or
    /// [`PN_GAMEPAD_Z_TRIGGERS`] (`pn_hz_gamepad_axes`).
    pub z_kind: i32,
}

/// How the sticks are read: `[0]` the left one, `[1]` the right.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnGamepadSticks {
    /// The radial dead zone, 0 to 0.9; the rest is rescaled to the full travel.
    pub dz: [f32; 2],
    /// The tilt just past the dead zone, 0 to 0.9.
    pub anti: [f32; 2],
    /// The travel that is full tilt, 0.5 to 1.5: below 1 for a worn stick that never reaches its edge. 0 is 1.
    pub range: [f32; 2],
    /// The right stick's axes turned over: 1 for x, 2 for y.
    pub invert: i32,
}

fn source_of(keycode: i32) -> Option<usize> {
    SOURCES.iter().position(|s| s.1 == keycode)
}

/// The button of a key without a map. `labelled`, for a pad whose driver reports Nintendo's labels: 1 takes all four face
/// buttons by name, any other value but 0 only A and B.
fn default_button(keycode: i32, labelled: i32) -> u64 {
    let Some(i) = source_of(keycode) else {
        return 0;
    };
    match (SOURCES[i].0, labelled) {
        ("BUTTON_A", l) if l != 0 => A,
        ("BUTTON_B", l) if l != 0 => B,
        ("BUTTON_X", 1) => X,
        ("BUTTON_Y", 1) => Y,
        _ => SOURCES[i].2,
    }
}

impl PnGamepadMap {
    fn entry(&self, source: usize) -> Option<u64> {
        (self.set >> source & 1 != 0).then(|| self.to[source])
    }

    /// Adds `entry`, `<source>=<button>`. False when it is not one.
    fn add(&mut self, entry: &[u8]) -> bool {
        let Some(eq) = entry.iter().position(|&c| c == b'=') else {
            return false;
        };
        let (from, to) = (entry[..eq].trim_ascii(), entry[eq + 1..].trim_ascii());
        let button = if to == b"NONE" {
            Some(0)
        } else {
            let bit = SWITCH.iter().position(|n| n.to_bytes() == to);
            bit.map(|bit| 1 << bit)
        };
        let source = SOURCES.iter().position(|s| s.0.as_bytes() == from);
        let (Some(source), Some(button)) = (source, button) else {
            return false;
        };
        self.to[source] = button;
        self.set |= 1 << source;
        true
    }
}

/// The map `spec` describes, how many of its entries were taken, and the first that could not be read.
fn parse(spec: &[u8]) -> (PnGamepadMap, i32, &[u8]) {
    let (mut map, mut took, mut bad) = (PnGamepadMap::default(), 0, &[][..]);
    for part in spec.split(|&c| c == b',') {
        let entry = part.trim_ascii_start();
        if entry.is_empty() {
            continue;
        }
        if map.add(entry) {
            took += 1;
        } else if bad.is_empty() {
            bad = entry;
        }
    }
    (map, took, bad)
}

/// An axis value within -1 to 1; not a number is 0.
fn unit(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) }
}

/// A dead zone within 0 to 0.9; not a number is 0.
fn zone(v: f32) -> f32 {
    if v >= 0.0 { v.min(0.9) } else { 0.0 }
}

/// One stick, Android's axes in (y down), the Switch's out (y up).
fn stick(x: f32, y: f32, dz: f32, anti: f32, range: f32) -> [i32; 2] {
    let (dz, anti) = (zone(dz), zone(anti));
    let range = if range > 0.0 {
        range.clamp(0.5, 1.5)
    } else {
        1.0
    };
    let (x, y) = (unit(x) / range, unit(y) / range);
    let tilt = (x * x + y * y).sqrt();
    if tilt <= dz || tilt == 0.0 {
        return [0, 0];
    }
    let travel = ((tilt - dz) / (1.0 - dz)).min(1.0);
    let mut scale = (anti + (1.0 - anti) * travel) / tilt;
    if tilt * scale > 1.0 {
        scale = 1.0 / tilt;
    }
    [x, -y].map(|v| (v * scale * STICK_MAX).round_ties_even() as i32)
}

impl PnGamepad {
    /// The map's entry for a source.
    fn entry(&self, source: usize) -> Option<u64> {
        // SAFETY: the map is NULL or lives as long as the pad (every entry point's contract).
        unsafe { self.map.as_ref() }.and_then(|m| m.entry(source))
    }

    fn button(&self, keycode: i32, labelled: i32) -> u64 {
        source_of(keycode)
            .and_then(|s| self.entry(s))
            .unwrap_or_else(|| default_button(keycode, labelled))
    }

    /// A key event. True when the key is the pad's: also a source mapped to nothing, which the launcher must not act on.
    fn key(&mut self, keycode: i32, down: bool, labelled: i32) -> bool {
        let Some(source) = source_of(keycode) else {
            return false;
        };
        if down {
            self.held |= 1 << source;
        } else {
            self.held &= !(1 << source);
        }
        self.keys = (0..PN_GAMEPAD_SOURCES)
            .filter(|s| self.held >> s & 1 != 0)
            .fold(0, |keys, s| keys | self.button(SOURCES[s].1, labelled));
        self.entry(source).is_some() || default_button(keycode, labelled) != 0
    }

    /// One axis. True when it is used.
    fn axis(&mut self, which: i32, v: f32) -> bool {
        let v = unit(v);
        match which {
            axis::X => self.lx = v,
            axis::Y => self.ly = v,
            // Android's key layouts put the right stick on Z / RZ; generic HID pads report RX / RY
            axis::Z | axis::RX => self.rx = v,
            axis::RZ | axis::RY => self.ry = v,
            axis::HAT_X => self.hat_x = v,
            axis::HAT_Y => self.hat_y = v,
            axis::LTRIGGER | axis::BRAKE => self.lt = v.max(0.0),
            axis::RTRIGGER | axis::GAS => self.rt = v.max(0.0),
            _ => return false,
        }
        true
    }

    /// Whether Z and RZ are the triggers of a pad without a key layout. They can be only beside RX and RY and with no
    /// trigger axis; where both rest tells, and is kept.
    fn z_are_triggers(&mut self, events: impl Iterator<Item = (i32, f32)>) -> bool {
        let (mut z, mut rz, mut rx, mut ry) = (None, None, false, false);
        for (a, v) in events {
            match a {
                axis::Z => z = Some(unit(v)),
                axis::RZ => rz = Some(unit(v)),
                axis::RX => rx = true,
                axis::RY => ry = true,
                axis::LTRIGGER | axis::RTRIGGER | axis::GAS | axis::BRAKE => return false,
                _ => {}
            }
        }
        let (Some(z), Some(rz), true, true) = (z, rz, rx, ry) else {
            return false;
        };
        if self.z_kind == 0 {
            if z <= -0.9 && rz <= -0.9 {
                self.z_kind = PN_GAMEPAD_Z_TRIGGERS;
            } else if z.abs() < 0.5 && rz.abs() < 0.5 {
                self.z_kind = PN_GAMEPAD_Z_STICK;
            }
        }
        self.z_kind == PN_GAMEPAD_Z_TRIGGERS
    }

    /// One event's axes. True when any is used.
    fn axes(&mut self, events: impl Iterator<Item = (i32, f32)> + Clone) -> bool {
        let triggers = self.z_are_triggers(events.clone());
        let z = events.clone().any(|(a, _)| matches!(a, axis::Z | axis::RZ));
        let mut used = false;
        for (a, v) in events {
            match a {
                axis::Z if triggers => self.lt = (unit(v) + 1.0) / 2.0,
                axis::RZ if triggers => self.rt = (unit(v) + 1.0) / 2.0,
                axis::RX | axis::RY if z && !triggers => continue,
                _ => {
                    used |= self.axis(a, v);
                    continue;
                }
            }
            used = true;
        }
        used
    }

    fn read(&mut self, sticks: &PnGamepadSticks) -> PnPadRead {
        self.lt_on = self.lt > if self.lt_on { 0.4 } else { 0.5 };
        self.rt_on = self.rt > if self.rt_on { 0.4 } else { 0.5 };
        let mut buttons = self.keys;
        for (on, source) in [
            (self.lt_on, SRC_L2),
            (self.rt_on, SRC_R2),
            (self.hat_x < -0.5, SRC_LEFT),
            (self.hat_x > 0.5, SRC_RIGHT),
            (self.hat_y < -0.5, SRC_UP),
            (self.hat_y > 0.5, SRC_DOWN),
        ] {
            if on {
                buttons |= self.entry(source).unwrap_or(SOURCES[source].2);
            }
        }
        let s = sticks;
        let [lx, ly] = stick(self.lx, self.ly, s.dz[0], s.anti[0], s.range[0]);
        let [mut rx, mut ry] = stick(self.rx, self.ry, s.dz[1], s.anti[1], s.range[1]);
        if s.invert & INVERT_RX != 0 {
            rx = -rx;
        }
        if s.invert & INVERT_RY != 0 {
            ry = -ry;
        }
        PnPadRead {
            buttons,
            axes: [lx, ly, rx, ry],
        }
    }
}

/// The name of the Switch button with bit `bit`, as a map spells it. NULL for a bit that is none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_gamepad_button_name(bit: u32) -> *const c_char {
    SWITCH
        .get(bit as usize)
        .map_or(std::ptr::null(), |n| n.as_ptr())
}

/// Reads `spec` into `map`, cleared first, and returns how many entries were taken. A spec is
/// `BUTTON_A=A,BUTTON_B=B,BUTTON_L2=NONE`: an Android button by its key name without `KEYCODE_`, and a Switch button. The
/// first entry that could not be read goes to `bad`, cut to its size; "" when all were read.
///
/// # Safety
/// `map` is writable, `spec` is NULL or a C string, `bad` is NULL or has `bad_size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gamepad_map_parse(
    map: *mut PnGamepadMap,
    spec: *const c_char,
    bad: *mut c_char,
    bad_size: usize,
) -> i32 {
    let spec = if spec.is_null() {
        c""
    } else {
        // SAFETY: a C string, by the caller's contract.
        unsafe { CStr::from_ptr(spec) }
    };
    let (parsed, took, unread) = parse(spec.to_bytes());
    // SAFETY: the caller's contract; at most `bad_size` bytes go to `bad`, its terminator among them.
    unsafe {
        map.write(parsed);
        if !bad.is_null() && bad_size > 0 {
            let n = unread.len().min(bad_size - 1);
            bad.copy_from_nonoverlapping(unread.as_ptr().cast(), n);
            bad.add(n).write(0);
        }
    }
    took
}

/// One map over another, a controller's own over `DM_PAD_MAP`: `own`'s entries win, `base`'s stay for the rest. Either
/// can be NULL, the empty map.
///
/// # Safety
/// `out` is writable; `base` and `own` are each NULL or a map, and may be `out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gamepad_map_over(
    out: *mut PnGamepadMap,
    base: *const PnGamepadMap,
    own: *const PnGamepadMap,
) {
    // SAFETY: the caller's contract; both are copied before `out` is written.
    let (mut map, own) = unsafe {
        let copy = |m: *const PnGamepadMap| m.as_ref().copied().unwrap_or_default();
        (copy(base), copy(own))
    };
    for source in 0..PN_GAMEPAD_SOURCES {
        if let Some(button) = own.entry(source) {
            map.to[source] = button;
            map.set |= 1 << source;
        }
    }
    // SAFETY: the caller's contract.
    unsafe { out.write(map) };
}

/// Whether a key is a pad's: one with a button of its own, or one `map` (or NULL) names.
///
/// # Safety
/// `map` is NULL or a map.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gamepad_has_key(map: *const PnGamepadMap, keycode: i32) -> bool {
    // SAFETY: the caller's contract.
    let map = unsafe { map.as_ref() };
    source_of(keycode)
        .is_some_and(|s| SOURCES[s].2 != 0 || map.is_some_and(|m| m.set >> s & 1 != 0))
}

/// The Switch button a key presses on this pad, its map first; 0 for none. `labelled`: 0 maps the face buttons by
/// position, 1 by their label, 2 only A and B by their label.
///
/// # Safety
/// `pad` is a pad whose map is NULL or alive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gamepad_button(
    pad: *const PnGamepad,
    keycode: i32,
    labelled: i32,
) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { &*pad }.button(keycode, labelled)
}

/// A key event, `labelled` as in [`pn_hz_gamepad_button`]. True when the key is a pad button or one the map names, also
/// to nothing: the launcher then leaves the event alone.
///
/// # Safety
/// As [`pn_hz_gamepad_button`]; nothing else uses the pad meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gamepad_key(
    pad: *mut PnGamepad,
    keycode: i32,
    down: bool,
    labelled: i32,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &mut *pad }.key(keycode, down, labelled)
}

/// The axes of one MotionEvent, only those the device has. A device that has Z or RZ has its right stick there, with the
/// triggers on LTRIGGER and RTRIGGER; its RX and RY are left out then, so a pad that also reports them, idle or as
/// triggers, does not pull the stick back.
///
/// The other way round is a pad Android has no key layout for (the kernel's "Generic X-Box pad"): `Generic.kl` leaves its
/// triggers on Z and RZ and its right stick on RX and RY, with no trigger axis. Android centres Z and RZ, so such a trigger
/// rests at -1 and reaches 1 fully pressed. Which it is shows in where the axes rest (`z_kind`, kept until the pad's state
/// is cleared): both at -1 are two released triggers, both near 0 a resting stick; until one of the two is seen they are the
/// stick. As triggers they go to `lt` and `rt` as 0 to 1, and RX and RY are the right stick. True when any axis is used.
///
/// # Safety
/// `axes` and `values` have `n` elements (none when `n` is not above 0); nothing else uses the pad meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gamepad_axes(
    pad: *mut PnGamepad,
    axes: *const i32,
    values: *const f32,
    n: i32,
) -> bool {
    // SAFETY: the caller's contract.
    let events = (0..n.max(0) as usize).map(|i| unsafe { (*axes.add(i), *values.add(i)) });
    // SAFETY: as above.
    unsafe { &mut *pad }.axes(events)
}

/// The pad's buttons and sticks for the game: y up, full tilt 32767.
///
/// # Safety
/// `pad` is a pad whose map is NULL or alive, and nothing else uses it meanwhile; `sticks` is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gamepad_read(
    pad: *mut PnGamepad,
    sticks: *const PnGamepadSticks,
) -> PnPadRead {
    // SAFETY: the caller's contract.
    unsafe { (*pad).read(&*sticks) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: PnGamepadSticks = PnGamepadSticks {
        dz: [0.1; 2],
        anti: [0.0; 2],
        range: [1.0; 2],
        invert: 0,
    };

    fn pad(map: *const PnGamepadMap) -> PnGamepad {
        PnGamepad {
            map,
            keys: 0,
            lx: 0.0,
            ly: 0.0,
            rx: 0.0,
            ry: 0.0,
            hat_x: 0.0,
            hat_y: 0.0,
            lt: 0.0,
            rt: 0.0,
            lt_on: false,
            rt_on: false,
            held: 0,
            z_kind: 0,
        }
    }

    #[test]
    fn face_buttons_go_by_position_or_by_label() {
        let face = |labelled| [96, 97, 99, 100].map(|k| default_button(k, labelled));
        assert_eq!(face(0), [B, A, Y, X]);
        assert_eq!(face(1), [A, B, X, Y]);
        assert_eq!(face(2), [A, B, Y, X]);
        assert_eq!(default_button(98, 0), 0);
        let all = (0..300).fold(0, |all, k| {
            let b = default_button(k, 0);
            assert_eq!(all & b, 0, "key {k}");
            all | b
        });
        assert_eq!(all, 0xffff);
    }

    #[test]
    fn a_map_is_read_entry_by_entry() {
        let (m, took, bad) = parse(b"BUTTON_A=A, BUTTON_B=B,BUTTON_L2=NONE,BUTTON_Q=A,DPAD_UP=xx");
        assert_eq!((took, bad), (3, &b"BUTTON_Q=A"[..]));
        assert_eq!(
            (m.set, m.to[0], m.to[1], m.to[SRC_L2]),
            (0b100_0011, A, B, 0)
        );
        assert_eq!(parse(b""), (PnGamepadMap::default(), 0, &[][..]));
        assert_eq!(parse(b" ,, "), (PnGamepadMap::default(), 0, &[][..]));
        assert_eq!(parse(b"BUTTON_A").2, b"BUTTON_A");
        assert_eq!(parse(b"BUTTON_A=A ").1, 1);
    }

    #[test]
    fn an_unread_entry_is_cut_to_the_buffer() {
        let mut map = PnGamepadMap::default();
        let mut bad = [0x7f; 5];
        // SAFETY: the buffers are as long as said.
        let took = unsafe {
            pn_hz_gamepad_map_parse(&mut map, c"NOTHING=A".as_ptr(), bad.as_mut_ptr(), 4)
        };
        assert_eq!(took, 0);
        assert_eq!(bad.map(|c| c as u8), *b"NOT\0\x7f");
    }

    #[test]
    fn a_controllers_own_map_wins_over_the_base() {
        let base = parse(b"BUTTON_A=A,BUTTON_X=X").0;
        let own = parse(b"BUTTON_A=NONE,BUTTON_L1=ZL").0;
        let mut m = PnGamepadMap::default();
        // SAFETY: all three are maps of this function's.
        unsafe { pn_hz_gamepad_map_over(&mut m, &base, &own) };
        let p = pad(&m);
        assert_eq!([96, 99, 102, 103].map(|k| p.button(k, 0)), [0, X, ZL, R]);
        // SAFETY: as above.
        unsafe { pn_hz_gamepad_map_over(&mut m, std::ptr::null(), std::ptr::null()) };
        assert_eq!(m, PnGamepadMap::default());
    }

    #[test]
    fn mapping_spaces() {
        assert_eq!(parse(b",\t,\r\n,"), parse(b""));
        assert_eq!(parse(b",\t,\rBUTTON_A = bad").2, b"BUTTON_A = bad");
        assert_eq!(
            parse(b" BUTTON_A = X ,\tBUTTON_B\r=\n Y "),
            parse(b"BUTTON_A=X,BUTTON_B=Y")
        );
        assert_eq!(parse(b"BUTTON_A = bad").1, 0);
    }

    #[test]
    fn a_key_mapped_to_nothing_is_still_the_pads() {
        let m = parse(b"BUTTON_L2=NONE,BUTTON_C=ZR").0;
        let mut p = pad(&m);
        assert!(p.key(104, true, 0) && p.keys == 0);
        assert!(p.key(98, true, 0) && p.keys == ZR);
        assert!(p.key(98, false, 0) && p.keys == 0);
        assert!(!p.key(101, true, 0), "BUTTON_Z without an entry");
        p.lt = 1.0;
        assert_eq!(p.read(&PLAIN).buttons, 0, "the trigger is BUTTON_L2 too");
        // SAFETY: the map is this function's.
        let has = |m: *const _, k| unsafe { pn_hz_gamepad_has_key(m, k) };
        assert!(has(&m, 98) && !has(&m, 101) && !has(std::ptr::null(), 98));
        assert!(has(std::ptr::null(), 96) && !has(&m, 4));
    }

    #[test]
    fn stick_heading() {
        let [x, y] = stick(1.0, 0.5, 0.0, 0.0, 0.5);
        assert!((x + 2 * y).abs() <= 1);
        assert_eq!([x, y], stick(1.0, 0.5, 0.0, 0.0, 1.0));
    }

    #[test]
    fn a_button_two_keys_press_is_held_until_both_are_up() {
        let m = parse(b"BUTTON_A=A,BUTTON_B=A").0;
        let mut p = pad(&m);
        for (key, down, keys) in [
            (96, true, A),
            (97, true, A),
            (97, true, A), // a repeat
            (96, false, A),
            (103, true, A | R),
            (97, false, R),
            (97, true, A | R),
            (103, false, A),
            (97, false, 0),
        ] {
            assert!(p.key(key, down, 0));
            assert_eq!(p.keys, keys, "key {key}, down {down}");
        }
    }

    #[test]
    fn a_key_held_while_the_map_changes_does_not_stick() {
        let (first, second) = (parse(b"BUTTON_A=X").0, parse(b"BUTTON_A=Y").0);
        let mut p = pad(&first);
        p.key(96, true, 0);
        p.map = &second;
        p.key(96, false, 0);
        assert_eq!(p.keys, 0);
    }

    #[test]
    fn triggers_hold_until_well_released() {
        let mut p = pad(std::ptr::null());
        for (v, on) in [(0.45, false), (0.6, true), (0.45, true), (0.3, false)] {
            assert!(p.axis(axis::LTRIGGER, v));
            assert_eq!(p.read(&PLAIN).buttons, if on { ZL } else { 0 }, "{v}");
        }
    }

    #[test]
    fn a_right_stick_on_z_keeps_rx_out() {
        let mut p = pad(std::ptr::null());
        let all = [(axis::Z, 0.9), (axis::RZ, -0.9), (axis::RX, 0.0)];
        assert!(p.axes(all.into_iter()));
        assert_eq!((p.rx, p.ry), (0.9, -0.9));
        assert!(p.axes([(axis::RX, 0.3), (axis::RY, 0.4)].into_iter()));
        assert_eq!((p.rx, p.ry), (0.3, 0.4));
        assert!(!p.axes([(40, 1.0)].into_iter()));
        assert!(p.axis(axis::X, f32::NAN) && p.lx == 0.0);
    }

    /// Z, RZ, RX and RY in one event.
    fn four(v: [f32; 4]) -> impl Iterator<Item = (i32, f32)> + Clone {
        [axis::Z, axis::RZ, axis::RX, axis::RY].into_iter().zip(v)
    }

    #[test]
    fn triggers_on_z_are_told_by_where_they_rest() {
        let mut p = pad(std::ptr::null());
        assert!(p.axes(four([-1.0, -1.0, 0.0, 0.0])));
        assert_eq!(p.z_kind, PN_GAMEPAD_Z_TRIGGERS);
        let r = p.read(&PLAIN);
        assert_eq!((r.buttons, r.axes), (0, [0; 4]), "released");
        p.axes(four([1.0, -1.0, 0.5, -0.25]));
        assert_eq!((p.lt, p.rt, p.rx, p.ry), (1.0, 0.0, 0.5, -0.25));
        assert_eq!(p.read(&PLAIN).buttons, ZL);
        p.axes(four([-1.0, 1.0, 0.0, 0.0]));
        assert_eq!(p.read(&PLAIN).buttons, ZR);

        let mut held = pad(std::ptr::null());
        held.axes(four([0.8, -1.0, 0.0, 0.0]));
        assert_eq!((held.z_kind, held.rx), (0, 0.8), "not known: the stick");
        held.axes(four([-1.0, -1.0, 0.0, 0.0]));
        assert_eq!(held.z_kind, PN_GAMEPAD_Z_TRIGGERS);
    }

    #[test]
    fn a_stick_on_z_stays_one_in_its_corner() {
        let mut p = pad(std::ptr::null());
        p.axes(four([0.02, -0.01, -1.0, -1.0]));
        p.axes(four([-1.0; 4]));
        assert_eq!((p.z_kind, p.rx, p.ry), (PN_GAMEPAD_Z_STICK, -1.0, -1.0));
        assert_eq!((p.lt, p.rt), (0.0, 0.0));

        let mut own = pad(std::ptr::null());
        own.axes(four([-1.0, -1.0, 0.0, 0.0]).chain([(axis::LTRIGGER, 0.0)]));
        assert_eq!((own.z_kind, own.rx, own.ry), (0, -1.0, -1.0));
    }

    #[test]
    fn a_stick_leaves_its_dead_zone_and_reaches_its_edge() {
        assert_eq!(stick(0.05, 0.05, 0.1, 0.0, 1.0), [0, 0]);
        assert_eq!(stick(1.0, 0.0, 0.1, 0.0, 1.0), [32767, 0]);
        assert_eq!(stick(0.0, -1.0, 0.1, 0.0, 1.0), [0, 32767]);
        assert_eq!(stick(0.9, 0.0, 0.1, 0.0, 0.9), [32767, 0]);
        assert_eq!(
            stick(0.7, 0.0, 0.0, 0.0, 0.0),
            stick(0.7, 0.0, 0.0, 0.0, 1.0)
        );
        let [x, y] = stick(1.0, 1.0, 0.1, 0.0, 1.0);
        assert!(x == -y && x == 23170, "a corner is a full tilt: {x} {y}");
        let [x, _] = stick(0.03, 0.0, 0.02, 0.3, 1.0);
        assert!(
            (9500..10900).contains(&x),
            "past the dead zone at once: {x}"
        );
    }

    #[test]
    fn each_stick_has_its_own_dead_zone_and_range() {
        let mut p = pad(std::ptr::null());
        (p.lx, p.rx) = (0.15, 0.15);
        let mut sticks = PnGamepadSticks {
            dz: [0.2, 0.1],
            ..PLAIN
        };
        let [lx, _, rx, _] = p.read(&sticks).axes;
        assert!(lx == 0 && rx > 0, "{lx} {rx}");
        (p.lx, p.rx) = (0.9, 0.9);
        sticks.range[0] = 0.9;
        let [lx, _, rx, _] = p.read(&sticks).axes;
        assert!(lx == 32767 && rx < 32767, "{lx} {rx}");
        p.rx = 1.0;
        sticks.range[1] = 3.0;
        let [_, _, rx, _] = p.read(&sticks).axes;
        assert!((19660..22937).contains(&rx), "a range is at most 1.5: {rx}");
        assert_eq!(stick(0.01, 0.0, 0.02, 0.3, 1.0), [0, 0]);
        assert_eq!(stick(1.0, 0.0, 0.02, 0.3, 1.0), [32767, 0]);
    }

    #[test]
    fn only_the_right_stick_turns_over() {
        let mut p = pad(std::ptr::null());
        (p.lx, p.ly, p.rx, p.ry) = (0.5, 0.4, 0.5, -0.6);
        let [lx, ly, rx, ry] = p.read(&PLAIN).axes;
        assert!(lx > 0 && ly < 0 && rx > 0 && ry > 0);
        for (invert, want) in [(1, [lx, ly, -rx, ry]), (2, [lx, ly, rx, -ry])] {
            assert_eq!(p.read(&PnGamepadSticks { invert, ..PLAIN }).axes, want);
        }
    }

    #[test]
    fn button_names_follow_their_bits() {
        // SAFETY: a name is a static C string.
        let name = |bit| unsafe { CStr::from_ptr(pn_hz_gamepad_button_name(bit)) };
        assert_eq!((name(0), name(11), name(15)), (c"A", c"MINUS", c"DOWN"));
        assert!(pn_hz_gamepad_button_name(16).is_null());
    }
}
