// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/android/input_map.c.
//! The on-screen controls: which touch drives which control. Each has a centre in the screen's normalized coordinates (0 to 1, from the top left) and a radius in
//! units of the screen's height, so that circles stay round on any aspect ratio. Touches that land on a control drive it; every other touch inside the game's
//! picture is a finger on the touch screen. The launcher draws them and may bring a layout of its own.
//!
//! The launcher's preview and its editor's Try press them without a game: `android-pack-jni`'s `touch_try.rs` includes this file, so that it names no other of this
//! crate.

use std::ffi::c_char;

/// The most controls.
pub const PN_TOUCH_CONTROLS: usize = 24;
/// What a control is.
pub const PN_TOUCH_BUTTON: i32 = 0;
pub const PN_TOUCH_STICK: i32 = 1;
pub const PN_TOUCH_DPAD: i32 = 2;

/// One of them, as the launcher sets it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnTouchControl {
    pub kind: i32,
    /// NpadButton bits.
    pub buttons: u64,
    /// Of a stick: 0 left, 1 right.
    pub stick: i32,
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub label: [c_char; 8],
}

/// MotionEvent's masked actions.
const DOWN: i32 = 0;
const UP: i32 = 1;
const MOVE: i32 = 2;
pub(crate) const CANCEL: i32 = 3;
const POINTER_DOWN: i32 = 5;
const POINTER_UP: i32 = 6;

// NpadButton
const A: u64 = 1;
const B: u64 = 1 << 1;
const X: u64 = 1 << 2;
const Y: u64 = 1 << 3;
const L: u64 = 1 << 6;
const R: u64 = 1 << 7;
const ZL: u64 = 1 << 8;
const ZR: u64 = 1 << 9;
const PLUS: u64 = 1 << 10;
const MINUS: u64 = 1 << 11;
const LEFT_KEY: u64 = 1 << 12;
const UP_KEY: u64 = 1 << 13;
const RIGHT_KEY: u64 = 1 << 14;
const DOWN_KEY: u64 = 1 << 15;
const DPAD_KEYS: u64 = LEFT_KEY | UP_KEY | RIGHT_KEY | DOWN_KEY;
const STICK_MAX: f32 = 32767.0;

// Reach: a touch this close to a control's centre, in its radii, takes it. Hold: a control a finger presses counts this much larger for that finger, so that a small
// drift does not drop it and a slide to a neighbour moves over a little past the middle.
const STICK_REACH: f32 = 1.4;
/// Full tilt at this part of the radius.
const STICK_FULL: f32 = 0.8;
const STICK_DEAD: f32 = 0.1;
const DPAD_REACH: f32 = 1.3;
const DPAD_HOLD: f32 = 1.4;
/// The dead spot in the middle, none with its centre on.
const DPAD_DEAD: f32 = 0.2;
/// Out to here only between two buttons that can be pressed together; alone a button reaches 1 radius.
const BUTTON_REACH: f32 = 1.5;
const BUTTON_HOLD: f32 = 1.5;
const OUT: f32 = 1e9;

/// How a finger on the buttons and the D-pad is read: by its point, by its contact's area, or by both.
const BY_POINT: i32 = 0;
const BY_AREA: i32 = 1;
const BY_BOTH: i32 = 2;

/// How the buttons and the D-pad feel. The ring between two buttons that can be pressed together (out to 1.5 radii) is theirs whatever `pair`; that only decides
/// when both press.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Feel {
    /// 0 to 100 %: a point between two such buttons (A / B / X / Y, neighbours of the D-pad) presses both. Measured as the angle between them, as on a diamond of
    /// four: at 50 % the middle third of the way presses both, at 0 % never two.
    pub pair: i32,
    /// 0 to 100 %: the D-pad's diagonal share; 80 % gives 50° straight and 40° diagonal zones, 100 % even eight ways, 0 % four.
    pub diagonal: i32,
    /// Off keeps a finger on the D-pad on its first direction until it lifts.
    pub dpad_slide: bool,
    /// 0 the finger's point, 1 what the four tips of the contact cover, each the one direction or button it lies on, 2 both.
    pub method: i32,
    /// The contact's size, 50 to 300 %.
    pub contact: i32,
}

/// Which touch drives what.
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    Control(usize),
    /// A finger on the touch screen, by its slot.
    Finger(u32),
    /// Outside both.
    Nothing,
}

/// One that landed on a stick drives it for its whole life; one that landed on a button or the D-pad presses what lies under it now and slides from control to control.
#[derive(Clone, Copy)]
struct Pointer {
    id: i32,
    takes: Takes,
    x: f32,
    y: f32,
    /// The contact's diameter in units of the screen's height, 0 for none reported.
    size: f32,
    /// The controls it presses, a bit each, and its D-pad's directions.
    on: u32,
    keys: u64,
}

/// What an event changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub pad: bool,
    pub fingers: bool,
}

const POINTERS: usize = 16;

pub struct TouchControls {
    controls: [PnTouchControl; PN_TOUCH_CONTROLS],
    n: usize,
    /// Off: they are hidden, and every touch goes to the game's touch screen.
    pub enabled: bool,
    /// The screen's size, in any unit.
    pub screen: (f32, f32),
    /// The game's picture in the screen, normalized: x, y, width, height.
    pub picture: (f32, f32, f32, f32),
    pointers: [Pointer; POINTERS],
    n_pointers: usize,
    /// What each control holds now, for the launcher's drawing.
    pub pressed: [u64; PN_TOUCH_CONTROLS],
    /// Each stick's tilt, x and y from -1 to 1, y up, as the thumb is.
    pub tilt: [[f32; 2]; 2],
    pub feel: Feel,
    /// The right stick's axes turned over for the game: 1 x, 2 y.
    pub invert: i32,
    /// Each D-pad's reach across and up and down in its radii, and whether its middle presses too; `None` for as round.
    shapes: [Option<(f32, f32, bool)>; PN_TOUCH_CONTROLS],
}

fn length(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

/// A share of 0 to 100 % as the tangent of the angle where a diagonal or a pair starts: 45° - 22.5° × 2s / (1 + s), so that 100 % is 22.5° (even eight ways) and
/// 0 % 45° (none).
fn slope(percent: i32) -> f32 {
    let share = (2 * percent) as f32 / (100.0 + percent as f32);
    ((45.0 - 22.5 * share) * 0.017_453_292).tan()
}

/// Straight or diagonal by the slope, `dx` and `dy` in radii.
fn directions(dx: f32, dy: f32, dead: f32, slope: f32) -> u64 {
    if length(dx, dy) < dead {
        return 0;
    }
    if slope == 1.0 && dx != 0.0 && dx.abs() == dy.abs() {
        return if dx > 0.0 { RIGHT_KEY } else { LEFT_KEY };
    }
    let key = |on: bool, key: u64| if on { key } else { 0 };
    key(dx > dy.abs() * slope, RIGHT_KEY)
        | key(-dx > dy.abs() * slope, LEFT_KEY)
        | key(dy > dx.abs() * slope, DOWN_KEY)
        | key(-dy > dx.abs() * slope, UP_KEY)
}

/// Two buttons that a finger between them can press together: face buttons, or neighbours of the D-pad, not opposites.
fn chord(a: &PnTouchControl, b: &PnTouchControl) -> bool {
    let both = a.buttons | b.buttons;
    if a.kind != PN_TOUCH_BUTTON || b.kind != PN_TOUCH_BUTTON || a.buttons == 0 || b.buttons == 0 {
        return false;
    }
    let opposites = |pair: u64| both & pair == pair;
    both & !(A | B | X | Y) == 0
        || both & !DPAD_KEYS == 0
            && !opposites(UP_KEY | DOWN_KEY)
            && !opposites(LEFT_KEY | RIGHT_KEY)
}

impl Default for TouchControls {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchControls {
    /// The default layout on a 16:9 screen that the picture fills.
    pub fn new() -> Self {
        let mut new = Self {
            controls: [PnTouchControl::default(); PN_TOUCH_CONTROLS],
            n: 0,
            enabled: true,
            screen: (16.0, 9.0),
            picture: (0.0, 0.0, 1.0, 1.0),
            pointers: [Pointer {
                id: 0,
                takes: Takes::Nothing,
                x: 0.0,
                y: 0.0,
                size: 0.0,
                on: 0,
                keys: 0,
            }; POINTERS],
            n_pointers: 0,
            pressed: [0; PN_TOUCH_CONTROLS],
            tilt: [[0.0; 2]; 2],
            feel: Feel {
                pair: 50,
                diagonal: 80,
                dpad_slide: true,
                method: BY_POINT,
                contact: 100,
            },
            invert: 0,
            shapes: [None; PN_TOUCH_CONTROLS],
        };
        new.default_layout();
        new
    }

    /// Landscape, laid out as a Switch in handheld: the left stick high and the D-pad low on the left, the face buttons high and the right stick low on the right, the
    /// shoulders in the top corners.
    fn default_layout(&mut self) {
        let (button, stick, dpad) = (PN_TOUCH_BUTTON, PN_TOUCH_STICK, PN_TOUCH_DPAD);
        let layout = [
            (stick, 0, 0, 0.13, 0.60, 0.15, "L"),
            (dpad, DPAD_KEYS, 0, 0.28, 0.83, 0.11, "+"),
            (button, A, 0, 0.935, 0.55, 0.065, "A"),
            (button, B, 0, 0.87, 0.69, 0.065, "B"),
            (button, X, 0, 0.87, 0.41, 0.065, "X"),
            (button, Y, 0, 0.805, 0.55, 0.065, "Y"),
            (stick, 0, 1, 0.72, 0.83, 0.11, "R"),
            (button, ZL, 0, 0.05, 0.10, 0.065, "ZL"),
            (button, L, 0, 0.14, 0.12, 0.065, "L"),
            (button, R, 0, 0.86, 0.12, 0.065, "R"),
            (button, ZR, 0, 0.95, 0.10, 0.065, "ZR"),
            (button, MINUS, 0, 0.40, 0.08, 0.045, "-"),
            (button, PLUS, 0, 0.60, 0.08, 0.045, "+"),
        ];
        self.n = layout.len();
        for (to, (kind, buttons, stick, x, y, r, name)) in self.controls.iter_mut().zip(layout) {
            let mut label = [0; 8];
            for (to, from) in label.iter_mut().zip(name.bytes()) {
                *to = from as c_char;
            }
            *to = PnTouchControl {
                kind,
                buttons,
                stick,
                x,
                y,
                r,
                label,
            };
        }
    }

    pub fn controls(&self) -> &[PnTouchControl] {
        &self.controls[..self.n]
    }
    pub fn shape(&self, i: usize) -> Option<(f32, f32, bool)> {
        self.shapes[i]
    }

    /// A layout of the launcher's own, or the default one for none. The touches on the one before are let go.
    pub fn set_layout(&mut self, controls: &[PnTouchControl]) -> Changed {
        let changed = self.held();
        self.n_pointers = 0;
        if controls.is_empty() {
            self.default_layout();
        } else {
            self.n = controls.len().min(PN_TOUCH_CONTROLS);
            for (to, from) in self.controls.iter_mut().zip(controls) {
                *to = *from;
                to.label[7] = 0;
                to.stick = i32::from(to.stick == 1);
            }
        }
        self.pressed = [0; PN_TOUCH_CONTROLS];
        self.tilt = [[0.0; 2]; 2];
        self.shapes = [None; PN_TOUCH_CONTROLS];
        changed
    }
    /// No controls at all, not the default ones.
    pub fn hide_all(&mut self) {
        self.n = 0;
    }

    pub fn tune(&mut self, feel: Feel) {
        self.feel = Feel {
            pair: feel.pair.clamp(0, 100),
            diagonal: feel.diagonal.clamp(0, 100),
            dpad_slide: feel.dpad_slide,
            method: feel.method.clamp(BY_POINT, BY_BOTH),
            contact: feel.contact.clamp(50, 300),
        };
    }

    /// A D-pad's shape: how far it reaches across and up and down, 0.5 to 1.5 of its radii, and whether its middle presses the direction a touch lies in. A new layout
    /// is round again. False when the control is not a D-pad.
    pub fn shape_dpad(&mut self, i: i32, wide: f32, tall: f32, centre: bool) -> bool {
        let Some(i) = usize::try_from(i).ok().filter(|i| *i < self.n) else {
            return false;
        };
        if self.controls[i].kind != PN_TOUCH_DPAD {
            return false;
        }
        let within = |v: f32| if v >= 0.5 { v.min(1.5) } else { 0.5 };
        self.shapes[i] = Some((within(wide), within(tall), centre));
        true
    }

    /// What the touches there are hold.
    fn held(&self) -> Changed {
        let mut held = Changed::default();
        for pointer in &self.pointers[..self.n_pointers] {
            match pointer.takes {
                Takes::Control(_) => held.pad = true,
                Takes::Finger(_) => held.fingers = true,
                Takes::Nothing => {}
            }
        }
        held
    }

    fn aspect(&self) -> f32 {
        let (w, h) = self.screen;
        if h > 0.0 && w > 0.0 { w / h } else { 1.0 }
    }
    /// From a control's centre, in units of the screen's height.
    fn off_centre(&self, i: usize, x: f32, y: f32) -> (f32, f32) {
        let c = &self.controls[i];
        ((x - c.x) * self.aspect(), y - c.y)
    }
    /// The same in the control's own radii, a D-pad's by its shape, so that its reach and its directions follow the arms.
    fn in_radii(&self, i: usize, x: f32, y: f32) -> (f32, f32) {
        let (dx, dy) = self.off_centre(i, x, y);
        let r = self.controls[i].r;
        let (wide, tall, _) = self.shapes[i].unwrap_or((1.0, 1.0, false));
        (dx / (r * wide), dy / (r * tall))
    }

    /// Each button's and D-pad's distance from a point in its own radii (those the finger holds count larger), or [`OUT`] of its reach. The ring past 1 radius is only for
    /// the middle between two buttons that can be pressed together, so that a touch just outside one button still goes to the game.
    fn reach(&self, on: u32, x: f32, y: f32) -> [f32; PN_TOUCH_CONTROLS] {
        let mut near = [OUT; PN_TOUCH_CONTROLS];
        for (i, control) in self.controls().iter().enumerate() {
            let (reach, hold) = match control.kind {
                PN_TOUCH_STICK => continue,
                PN_TOUCH_DPAD => (DPAD_REACH, DPAD_HOLD),
                _ => (BUTTON_REACH, BUTTON_HOLD),
            };
            let (dx, dy) = self.in_radii(i, x, y);
            let away = length(dx, dy) / if on >> i & 1 != 0 { hold } else { 1.0 };
            if away <= reach {
                near[i] = away;
            }
        }
        let mut kept = near;
        for (i, control) in self.controls().iter().enumerate() {
            let in_ring = near[i] > 1.0 && near[i] < OUT;
            if control.kind != PN_TOUCH_BUTTON || !in_ring || on >> i & 1 != 0 {
                continue;
            }
            let mut others = self.controls().iter().enumerate();
            if !others.any(|(j, other)| j != i && near[j] < OUT && chord(control, other)) {
                kept[i] = OUT;
            }
        }
        kept
    }

    /// The control a touch lands on.
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let near = self.reach(0, x, y);
        let mut best: Option<(usize, f32)> = None;
        for (i, control) in self.controls().iter().enumerate() {
            let mut away = near[i];
            if control.kind == PN_TOUCH_STICK {
                let (dx, dy) = self.off_centre(i, x, y);
                away = length(dx, dy) / control.r;
                if away > STICK_REACH || away.is_nan() {
                    continue;
                }
            } else if away >= OUT {
                continue;
            }
            if best.is_none_or(|(_, least)| away < least) {
                best = Some((i, away));
            }
        }
        best.map(|(i, _)| i)
    }

    /// What a finger on the buttons and the D-pad presses at one point: the nearest control in reach relative to its size, and the next nearest button too when the point
    /// lies between the two by the slope `pair` (0: never two); the D-pad's directions by `diagonal`. Sticks are left out: a finger slides onto buttons and the D-pad
    /// only.
    fn at_point(&self, on: u32, x: f32, y: f32, pair: f32, diagonal: f32) -> (u32, u64) {
        let near = self.reach(on, x, y);
        let nearest = |take: &dyn Fn(usize) -> bool| {
            let mut best: Option<usize> = None;
            for i in (0..self.n).filter(|i| near[*i] < OUT && take(*i)) {
                if best.is_none_or(|b| near[i] < near[b]) {
                    best = Some(i);
                }
            }
            best
        };
        let Some(best) = nearest(&|_| true) else {
            return (0, 0);
        };
        let control = &self.controls[best];
        if control.kind == PN_TOUCH_DPAD {
            let (dx, dy) = self.in_radii(best, x, y);
            let centre = self.shapes[best].is_some_and(|(_, _, centre)| centre);
            let dead = if centre { 0.0 } else { DPAD_DEAD };
            return (1 << best, directions(dx, dy, dead, diagonal));
        }
        let next = nearest(&|i| i != best && chord(control, &self.controls[i]));
        // as near to the one as to the other
        let both = next.filter(|next| pair > 0.0 && near[best] >= near[*next] * pair);
        (1 << best | both.map_or(0, |next| 1 << next), 0)
    }

    /// What a finger on the buttons and the D-pad presses now.
    fn press(&self, pointer: &mut Pointer) {
        let feel = &self.feel;
        if !feel.dpad_slide && pointer.keys != 0 {
            return; // the first direction stays until the finger lifts
        }
        let (mut on, mut keys) = (0, 0);
        let mut add = |(also, more): (u32, u64)| {
            on |= also;
            keys |= more;
        };
        let (x, y) = (pointer.x, pointer.y);
        if feel.method != BY_AREA {
            let pair = if feel.pair > 0 { slope(feel.pair) } else { 0.0 };
            add(self.at_point(pointer.on, x, y, pair, slope(feel.diagonal)));
        }
        if feel.method != BY_POINT {
            // the contact's centre and its four tips (none reported: the centre)
            let r = pointer.size * feel.contact as f32 / 200.0;
            for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                let (x, y) = (x + dx * r / self.aspect(), y + dy * r);
                add(self.at_point(pointer.on, x, y, 0.0, 1.0));
            }
        }
        (pointer.on, pointer.keys) = (on, keys);
    }

    /// Every control's state from the fingers on them.
    fn update(&mut self) {
        self.pressed = [0; PN_TOUCH_CONTROLS];
        self.tilt = [[0.0; 2]; 2];
        for k in 0..self.n_pointers {
            let pointer = self.pointers[k];
            let Takes::Control(taken) = pointer.takes else {
                continue;
            };
            let control = &self.controls[taken];
            if control.kind == PN_TOUCH_STICK {
                let (dx, dy) = self.off_centre(taken, pointer.x, pointer.y);
                let full = control.r * STICK_FULL;
                let (mut x, mut y) = (dx / full, -dy / full);
                let far = length(x, y);
                if far > 1.0 {
                    (x, y) = (x / far, y / far);
                }
                if far < STICK_DEAD {
                    (x, y) = (0.0, 0.0);
                }
                self.tilt[control.stick as usize] = [x, y];
                continue;
            }
            for i in (0..self.n).filter(|i| pointer.on >> i & 1 != 0) {
                let control = &self.controls[i];
                self.pressed[i] |= if control.kind == PN_TOUCH_DPAD {
                    pointer.keys
                } else {
                    control.buttons
                };
            }
        }
    }

    /// One pointer of a MotionEvent: its masked action, pointer id, place in the screen's normalized coordinates and contact size.
    pub fn event(&mut self, action: i32, id: i32, x: f32, y: f32, size: f32) -> Changed {
        let size = if size > 0.0 { size.min(1.0) } else { 0.0 };
        if action == CANCEL {
            let changed = self.held(); // the whole gesture is gone
            self.n_pointers = 0;
            self.update();
            return changed;
        }
        let known = self.pointers[..self.n_pointers]
            .iter()
            .rposition(|p| p.id == id);
        let is_stick = |t: &Self, i: usize| t.controls[i].kind == PN_TOUCH_STICK;
        if action == DOWN || action == POINTER_DOWN {
            if known.is_some() || self.n_pointers >= POINTERS {
                return Changed::default();
            }
            let landed = if self.enabled { self.hit(x, y) } else { None };
            let mut pointer = Pointer {
                id,
                takes: Takes::Nothing,
                x,
                y,
                size,
                on: 0,
                keys: 0,
            };
            let mut changed = Changed::default();
            let there = &self.pointers[..self.n_pointers];
            if let Some(i) = landed {
                // a stick has one finger
                let taken = there.iter().any(|p| p.takes == Takes::Control(i));
                if !(is_stick(self, i) && taken) {
                    pointer.takes = Takes::Control(i);
                    if !is_stick(self, i) {
                        self.press(&mut pointer);
                    }
                    changed.pad = true;
                }
            } else {
                let (left, top, w, h) = self.picture;
                if x >= left && y >= top && x < left + w && y < top + h {
                    // the lowest free finger
                    let free = |slot: &u32| there.iter().all(|p| p.takes != Takes::Finger(*slot));
                    if let Some(slot) = (0..POINTERS as u32).find(free) {
                        pointer.takes = Takes::Finger(slot);
                    }
                    changed.fingers = true;
                }
            }
            self.pointers[self.n_pointers] = pointer;
            self.n_pointers += 1;
            if changed.pad {
                self.update();
            }
            return changed;
        }
        let Some(k) = known else {
            return Changed::default();
        };
        let mut pointer = Pointer {
            x,
            y,
            size,
            ..self.pointers[k]
        };
        let changed = Changed {
            pad: matches!(pointer.takes, Takes::Control(_)),
            fingers: matches!(pointer.takes, Takes::Finger(_)),
        };
        match action {
            MOVE => {
                if let Takes::Control(i) = pointer.takes
                    && !is_stick(self, i)
                {
                    self.press(&mut pointer);
                }
                self.pointers[k] = pointer;
            }
            UP | POINTER_UP => {
                self.n_pointers -= 1;
                self.pointers[k] = self.pointers[self.n_pointers];
            }
            _ => {
                self.pointers[k] = pointer;
                return Changed::default();
            }
        }
        if changed.pad {
            self.update();
        }
        changed
    }

    /// The controls as a controller: its buttons, and left x and y, right x and y.
    pub fn pad(&self) -> (u64, [i32; 4]) {
        let buttons = self.pressed[..self.n]
            .iter()
            .fold(0, |all, held| all | held);
        let axis = |v: f32| (v * STICK_MAX).round_ties_even() as i32;
        let [[lx, ly], [rx, ry]] = self.tilt.map(|stick| stick.map(axis));
        let turned = |v: i32, bit: i32| if self.invert & bit != 0 { -v } else { v };
        (buttons, [lx, ly, turned(rx, 1), turned(ry, 2)])
    }

    /// The touch screen's fingers in the picture's normalized coordinates: slot, x, y. One that slides off the picture stays on its edge.
    pub fn fingers(&self) -> impl Iterator<Item = (u32, f32, f32)> {
        let (left, top, w, h) = self.picture;
        let within = |v: f32, from: f32, size: f32| {
            let size = if size > 0.0 { size } else { 1.0 };
            ((v - from) / size).clamp(0.0, 0.9999)
        };
        let of = move |p: &Pointer| match p.takes {
            Takes::Finger(slot) => Some((slot, within(p.x, left, w), within(p.y, top, h))),
            _ => None,
        };
        self.pointers[..self.n_pointers].iter().filter_map(of)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presses the default layout at a place and lifts again.
    fn tap(t: &mut TouchControls, x: f32, y: f32) -> u64 {
        assert!(t.event(DOWN, 1, x, y, 0.0).pad);
        let (held, _) = t.pad();
        assert!(t.event(UP, 1, x, y, 0.0).pad);
        assert_eq!(t.pad(), (0, [0; 4]));
        held
    }

    #[test]
    fn a_touch_presses_what_it_lands_on() {
        let mut t = TouchControls::new();
        assert_eq!(tap(&mut t, 0.935, 0.55), A);
        assert_eq!(tap(&mut t, 0.28, 0.75), UP_KEY);
        assert_eq!(tap(&mut t, 0.28, 0.83), 0); // the D-pad's dead spot
        assert!(t.shape_dpad(1, 1.0, 1.0, true) && !t.shape_dpad(2, 1.0, 1.0, true));
        assert_ne!(tap(&mut t, 0.281, 0.83), 0);
    }

    #[test]
    fn a_finger_between_two_buttons_presses_both_by_the_share() {
        let mut t = TouchControls::new();
        let middle = ((0.935 + 0.87) / 2.0, (0.55 + 0.69) / 2.0);
        assert_eq!(tap(&mut t, middle.0, middle.1), A | B);
        let feel = Feel { pair: 0, ..t.feel };
        t.tune(feel);
        assert_eq!(tap(&mut t, middle.0, middle.1).count_ones(), 1);
    }

    #[test]
    fn dpad_tie() {
        assert_eq!(directions(0.5, 0.5, DPAD_DEAD, slope(0)), RIGHT_KEY);
        assert_eq!(directions(-0.5, 0.5, DPAD_DEAD, slope(0)), LEFT_KEY);
        assert_eq!(directions(0.0, 0.0, 0.0, slope(0)), 0);
    }

    #[test]
    fn a_stick_has_one_finger_and_tilts_to_its_rim() {
        let mut t = TouchControls::new();
        assert!(t.event(DOWN, 1, 0.13, 0.60, 0.0).pad);
        assert_eq!(
            t.event(POINTER_DOWN, 2, 0.14, 0.60, 0.0),
            Changed::default()
        );
        assert!(t.event(MOVE, 1, 0.13, 0.10, 0.0).pad);
        assert_eq!(t.pad(), (0, [0, 32767, 0, 0]));
    }

    #[test]
    fn touches_off_the_controls_are_the_games() {
        let mut t = TouchControls::new();
        t.picture = (0.25, 0.0, 0.5, 1.0);
        assert!(t.event(DOWN, 1, 0.5, 0.5, 0.0).fingers);
        assert!(t.event(POINTER_DOWN, 2, 0.6, 0.5, 0.0).fingers);
        assert_eq!(t.event(POINTER_DOWN, 3, 0.2, 0.3, 0.0), Changed::default());
        let fingers: Vec<_> = t.fingers().collect();
        assert_eq!((fingers.len(), fingers[0]), (2, (0, 0.5, 0.5)));
        assert!(t.event(MOVE, 1, 0.0, 0.5, 0.0).fingers);
        assert_eq!(t.fingers().next(), Some((0, 0.0, 0.5)));
        assert!(t.event(CANCEL, 0, 0.0, 0.0, 0.0).fingers);
        assert_eq!(t.fingers().count(), 0);
    }
}
