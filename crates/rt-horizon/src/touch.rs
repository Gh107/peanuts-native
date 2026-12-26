// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_touch.c.
//! The touch screen as a game reads it (engine/host/hle_touch.c): its touch points, the reads before the last, and the
//! gestures the console's hid builds from them.
//!
//! The front end pushes the whole set of fingers whenever it changes ([`pn_hz_touch_set`]), in coordinates from 0 to 1 over
//! the picture. A game sees them on a panel of 1280x720.
//!
//! A game looks at the newest state only, so a finger pressed and lifted between two reads would be lost. Here every finger
//! is reported once as Start, and goes only after it was reported once more as End.
//!
//! The C side keeps the SDK's entry points, the recording's observer and the log (`DM_TOUCH_LOG`).

use std::f32::consts::PI;
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Fingers told apart, by their id.
const FINGERS: usize = 16;
/// The panel's last pixel across and down.
const LAST_X: i32 = 1279;
const LAST_Y: i32 = 719;
/// Entries hid keeps of the touch screen's reads and of the gestures.
const KEPT: usize = 16;

/// A finger on the picture: 0 to 1 from its top left corner. `dm_touch` in front.h.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnTouch {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

/// nn::hid::TouchState.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TouchState {
    /// Since the read before.
    delta_ns: i64,
    attributes: u32,
    finger: i32,
    x: i32,
    y: i32,
    diameter: [i32; 2],
    angle: i32,
    reserved: i32,
}
const _: () = assert!(size_of::<TouchState>() == 0x28);

const START: u32 = 1 << 0;
const END: u32 = 1 << 1;
const DIAMETER: i32 = 30;

/// The start of an nn::hid::TouchScreenState; its touch states follow.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ScreenHead {
    sample: i64,
    count: i32,
    reserved: i32,
}
const _: () = assert!(size_of::<ScreenHead>() == 0x10);

/// nn::hid::GestureState.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnGestureState {
    pub sample: i64,
    /// Which gesture it belongs to.
    pub context: i64,
    /// 0 idle, 1 complete, 2 cancel, 3 touch, 4 press, 5 tap, 6 pan, 7 swipe, 8 pinch, 9 rotate.
    pub kind: i32,
    /// Of a swipe: 1 left, 2 up, 3 right, 4 down.
    pub direction: i32,
    /// The fingers' mid point.
    pub x: i32,
    pub y: i32,
    pub delta_x: i32,
    pub delta_y: i32,
    /// In pixels a second.
    pub velocity_x: f32,
    pub velocity_y: f32,
    /// Bit 4 a new touch, bit 8 a double tap.
    pub attributes: u32,
    pub scale: f32,
    /// In degrees.
    pub rotation: f32,
    pub point_count: i32,
    pub points: [[i32; 2]; 4],
}
const _: () = assert!(size_of::<PnGestureState>() == 0x60);

const IDLE: i32 = 0;
const COMPLETE: i32 = 1;
const CANCEL: i32 = 2;
const TOUCH: i32 = 3;
const PRESS: i32 = 4;
const TAP: i32 = 5;
const PAN: i32 = 6;
const SWIPE: i32 = 7;
const PINCH: i32 = 8;
const ROTATE: i32 = 9;

const LEFT: i32 = 1;
const UP: i32 = 2;
const RIGHT: i32 = 3;
const DOWN: i32 = 4;

const NEW_TOUCH: u32 = 1 << 4;
const DOUBLE_TAP: u32 = 1 << 8;

/// How far a finger moves, in pixels, before it no longer lies where it went down: a fingertip on a phone wobbles a pixel or
/// two, and every tap would come out a pan.
const SLOP: i32 = 8;
/// A finger held still for longer is a press.
const PRESS_S: f32 = 0.5;
const DOUBLE_TAP_NS: u64 = 350_000_000;
/// A pan let go faster than this, in pixels a second, is a swipe.
const SWIPE_SPEED: f32 = 400.0;
/// How much two fingers' spread (pixels) and angle (radians) change before it is a pinch or a rotation.
const PINCH_SPREAD: f32 = 0.5;
const ROTATE_ANGLE: f32 = 0.015;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Contact {
    #[default]
    None,
    Down,
    /// Its End is still to be reported.
    Lifted,
}

/// A finger as the touch states report it.
#[derive(Clone, Copy, Debug, Default)]
struct Finger {
    contact: Contact,
    /// Its Start went out.
    reported: bool,
    at: [f32; 2],
    /// Pressed again before its End went out: the next read reports End, the one after a new Start here.
    again: Option<[f32; 2]>,
}

/// A finger as the gestures see it.
#[derive(Clone, Copy, Debug, Default)]
struct Pointer {
    down: bool,
    /// Pressed since the last sample: counts once even when it was lifted before it.
    pending: bool,
    at: [f32; 2],
}

/// The fingers of a gesture at one time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Shape {
    count: usize,
    points: [[i32; 2]; 4],
    mid: [i32; 2],
    /// Mean distance from the mid point.
    spread: f32,
    /// From the first finger to the mid point.
    angle: f32,
}

fn pixel(v: f32, last: i32) -> i32 {
    ((v * (last + 1) as f32) as i32).clamp(0, last)
}

impl Shape {
    fn of(points: impl Iterator<Item = [i32; 2]>) -> Self {
        let mut s = Self::default();
        for p in points.take(4) {
            s.points[s.count] = p;
            s.count += 1;
        }
        let used = &s.points[..s.count];
        let n = s.count as i32;
        for p in used {
            s.mid[0] += p[0] / n;
            s.mid[1] += p[1] / n;
        }
        let from = |p: &[i32; 2]| ((s.mid[0] - p[0]) as f32, (s.mid[1] - p[1]) as f32);
        for p in used {
            let (x, y) = from(p);
            s.spread += x.hypot(y) / n as f32;
        }
        if let Some(first) = used.first() {
            let (x, y) = from(first);
            s.angle = y.atan2(x);
        }
        s
    }

    /// A finger of it lies more than [`SLOP`] from where it is in `down`.
    fn left(&self, down: &Self) -> bool {
        let far = |a: i32, b: i32| (a - b).abs() > SLOP;
        self.points[..self.count]
            .iter()
            .zip(&down.points)
            .any(|(p, d)| far(p[0], d[0]) || far(p[1], d[1]))
    }
}

/// Horizon's gesture recognizer, by yuzu's rules (hid_core gesture_handler.cpp) and [`SLOP`].
#[derive(Clone, Copy, Debug, Default)]
struct Gestures {
    history: [PnGestureState; KEPT],
    written: u64,
    /// The fingers of the last entry, and where they went down.
    last: Shape,
    down: Shape,
    context: i64,
    /// The next sample writes an entry even if no finger moved.
    force: bool,
    may_tap: bool,
    left_slop: bool,
    updated_ns: u64,
    tapped_ns: u64,
    /// The time the last pan took.
    pan_s: f32,
}

impl Gestures {
    /// The entry written `back` entries before the newest.
    fn entry(&self, back: u64) -> Option<&PnGestureState> {
        let i = self.written.checked_sub(back + 1)?;
        Some(&self.history[i as usize % KEPT])
    }

    /// Takes the fingers of now; whether that wrote an entry.
    fn sample(&mut self, mut g: Shape, now_ns: u64) -> bool {
        let before = self.entry(0).copied();
        let e = before.unwrap_or_default(); // an idle one when there is none
        let dt = match self.updated_ns {
            0 => 0.0,
            t => now_ns.wrapping_sub(t) as f32 / 1e9,
        };
        if g.count != 0 && g.count == self.last.count && !self.left_slop {
            if g.left(&self.down) {
                self.left_slop = true;
            } else {
                g = self.last;
            }
        }
        let moved = g.points != self.last.points;
        let due = e.kind == TOUCH && e.point_count == 1 && dt > PRESS_S && self.may_tap;
        if !(self.force || g.count != self.last.count || moved || due) {
            return false;
        }
        self.force = false;
        let mut s = PnGestureState {
            sample: before.map_or(1, |e| e.sample + 1),
            kind: IDLE,
            ..Default::default()
        };
        if g.count != 0 {
            if self.last.count == 0 {
                self.context += 1;
                s.kind = TOUCH;
                self.down = g;
                self.left_slop = false;
                if e.kind != CANCEL {
                    s.attributes |= NEW_TOUCH;
                    self.may_tap = true;
                }
            } else if g.count != self.last.count {
                // starts over at the next sample
                s.kind = CANCEL;
                self.may_tap = false;
                g = Shape::default();
            } else if moved {
                self.move_to(&g, &e, dt, &mut s);
            } else if e.kind == TOUCH {
                s.kind = PRESS;
            }
        } else if self.last.count != 0 {
            g = self.release(&e, now_ns, dt, &mut s);
        } else if matches!(e.kind, COMPLETE | CANCEL) {
            self.context += 1;
        }
        s.context = self.context;
        [s.x, s.y] = g.mid;
        s.point_count = g.count as i32;
        s.points = g.points;
        self.last = g;
        self.updated_ns = now_ns;
        self.history[self.written as usize % KEPT] = s;
        self.written += 1;
        true
    }

    /// The same number of fingers elsewhere: a pan, or a pinch or a rotation.
    fn move_to(&mut self, g: &Shape, e: &PnGestureState, dt: f32, s: &mut PnGestureState) {
        s.kind = PAN;
        s.delta_x = g.mid[0] - e.x;
        s.delta_y = g.mid[1] - e.y;
        if dt > 0.0 {
            s.velocity_x = s.delta_x as f32 / dt;
            s.velocity_y = s.delta_y as f32 / dt;
        }
        self.pan_s = dt;
        let last = &self.last;
        if (g.spread - last.spread).abs() > PINCH_SPREAD {
            s.kind = PINCH;
            s.scale = if last.spread > 0.0 {
                g.spread / last.spread
            } else {
                1.0
            };
        }
        let turn = ((g.angle - last.angle) / (1.0 + g.angle * last.angle)).atan();
        if turn.abs() > ROTATE_ANGLE {
            s.kind = ROTATE;
            s.scale = 0.0;
            s.rotation = turn * 180.0 / PI;
        }
    }

    /// The fingers were lifted after the entry `e`. Returns the fingers the new one has.
    fn release(
        &mut self,
        e: &PnGestureState,
        now_ns: u64,
        dt: f32,
        s: &mut PnGestureState,
    ) -> Shape {
        self.force = e.kind >= TOUCH;
        match e.kind {
            TOUCH if self.may_tap => {
                s.kind = TAP;
                if self.tapped_ns != 0 && now_ns.wrapping_sub(self.tapped_ns) < DOUBLE_TAP_NS {
                    s.attributes |= DOUBLE_TAP;
                }
                self.tapped_ns = now_ns;
                return self.last;
            }
            TOUCH => s.kind = CANCEL,
            PAN => {
                let t = self.pan_s + dt;
                let speed = |d: i32| if t > 0.0 { d as f32 / t } else { 0.0 };
                let (x, y) = (speed(e.delta_x), speed(e.delta_y));
                if x.hypot(y) <= SWIPE_SPEED {
                    s.kind = COMPLETE;
                } else {
                    s.kind = SWIPE;
                    (s.velocity_x, s.velocity_y) = (x, y);
                    (s.delta_x, s.delta_y) = (e.delta_x, e.delta_y);
                    s.direction = match (e.delta_x, e.delta_y) {
                        (x, y) if x.abs() > y.abs() => {
                            if x > 0 {
                                RIGHT
                            } else {
                                LEFT
                            }
                        }
                        (_, y) => {
                            if y > 0 {
                                DOWN
                            } else {
                                UP
                            }
                        }
                    };
                    return self.last;
                }
            }
            PRESS | TAP | SWIPE | PINCH | ROTATE => s.kind = COMPLETE,
            _ => {}
        }
        Shape::default()
    }
}

/// The touch screen between the front end and the game's reads.
#[derive(Debug, Default)]
struct Screen {
    fingers: [Finger; FINGERS],
    pointers: [Pointer; FINGERS],
    sample: i64,
    read_ns: u64,
    gestures: Gestures,
}

impl Screen {
    /// `touches` are all the fingers down now.
    fn set(&mut self, touches: &[PnTouch]) {
        let mut seen = [false; FINGERS];
        for t in touches {
            let id = t.id as usize;
            if id >= FINGERS {
                continue;
            }
            seen[id] = true;
            let at = [t.x, t.y];
            let p = &mut self.pointers[id];
            p.pending |= !p.down;
            p.down = true;
            p.at = at;
            let f = &mut self.fingers[id];
            match f.contact {
                Contact::Lifted if f.reported => {
                    f.again = Some(at);
                    continue;
                }
                Contact::None => f.reported = false,
                // lifted before its Start went out: held down all along
                Contact::Lifted | Contact::Down => {}
            }
            f.contact = Contact::Down;
            f.at = at;
        }
        for id in (0..FINGERS).filter(|id| !seen[*id]) {
            self.pointers[id].down = false;
            let f = &mut self.fingers[id];
            if f.contact == Contact::Down {
                f.contact = Contact::Lifted;
            }
            f.again = None; // pressed and lifted again before the End went out: that End is still the first press's
        }
    }

    /// One read of up to `max` touch points, in the order of the fingers' ids. Those beyond keep their Start and End.
    fn read(&mut self, max: usize, now_ns: u64) -> (ScreenHead, [TouchState; FINGERS]) {
        self.sample += 1;
        let delta_ns = match self.read_ns {
            0 => 0,
            t => now_ns.wrapping_sub(t) as i64,
        };
        self.read_ns = now_ns;
        let mut out = [TouchState::default(); FINGERS];
        let mut count = 0;
        let held = self
            .fingers
            .iter_mut()
            .zip(0..)
            .filter(|(f, _)| f.contact != Contact::None);
        for ((f, id), state) in held.zip(&mut out[..max]) {
            let mut attributes = 0;
            if !f.reported {
                attributes = START;
                f.reported = true;
            } else if f.contact == Contact::Lifted {
                attributes = END;
            }
            *state = TouchState {
                delta_ns,
                attributes,
                finger: id,
                x: pixel(f.at[0], LAST_X),
                y: pixel(f.at[1], LAST_Y),
                diameter: [DIAMETER; 2],
                angle: 0,
                reserved: 0,
            };
            count += 1;
            if attributes == END {
                match f.again.take() {
                    Some(at) => {
                        *f = Finger {
                            contact: Contact::Down,
                            at,
                            ..Default::default()
                        }
                    }
                    None => f.contact = Contact::None,
                }
            }
        }
        let head = ScreenHead {
            sample: self.sample,
            count,
            reserved: 0,
        };
        (head, out)
    }

    /// Samples the gestures; whether that wrote an entry.
    fn sample_gestures(&mut self, now_ns: u64) -> bool {
        let held = self.pointers.iter().filter(|p| p.down || p.pending);
        let g = Shape::of(held.map(|p| [pixel(p.at[0], LAST_X), pixel(p.at[1], LAST_Y)]));
        for p in &mut self.pointers {
            p.pending = false;
        }
        self.gestures.sample(g, now_ns)
    }
}

/// The largest nn::hid::TouchScreenState.
const STATE_MAX: usize = size_of::<ScreenHead>() + FINGERS * size_of::<TouchState>();

/// The last reads of the touch screen, as the game was given them.
#[derive(Debug)]
struct Reads {
    states: [[u8; STATE_MAX]; KEPT],
    next: usize,
    kept: usize,
}

static SCREEN: Mutex<Option<Box<Screen>>> = Mutex::new(None);
static READS: Mutex<Reads> = Mutex::new(Reads {
    states: [[0; STATE_MAX]; KEPT],
    next: 0,
    kept: 0,
});

fn with_screen<R>(f: impl FnOnce(&mut Screen) -> R) -> R {
    let mut screen: MutexGuard<'_, _> = SCREEN.lock().unwrap_or_else(PoisonError::into_inner);
    f(screen.get_or_insert_default())
}

/// The front end's fingers changed: `touches` are all that are down now. Any thread.
///
/// # Safety
///
/// `touches` has `n` touches; it may be null when `n` is 0 or less.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_touch_set(touches: *const PnTouch, n: i32) {
    let n = usize::try_from(n).unwrap_or(0);
    let touches = if n == 0 {
        &[]
    } else {
        // SAFETY: as documented.
        unsafe { std::slice::from_raw_parts(touches, n) }
    };
    with_screen(|s| s.set(touches));
}

/// Fills an nn::hid::TouchScreenState with room for `max` touch points, 1 to 16, and returns how many it has.
///
/// # Safety
///
/// `out` can be written for 0x10 + 0x28 * `max` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_touch_read(out: *mut c_void, max: i32, now_ns: u64) -> i32 {
    let max = max.clamp(1, FINGERS as i32) as usize;
    let (head, states) = with_screen(|s| s.read(max, now_ns));
    // SAFETY: as documented; a game's state may lie at any address.
    unsafe {
        out.cast::<ScreenHead>().write_unaligned(head);
        let to = out.byte_add(size_of::<ScreenHead>()).cast::<TouchState>();
        for (i, state) in states[..max].iter().enumerate() {
            to.add(i).write_unaligned(*state);
        }
    }
    head.count
}

/// Fills up to `n` nn::hid::GestureStates, newest first, and returns how many. `added`: this read wrote a new one, the first.
///
/// # Safety
///
/// `out` can be written for `n` states, at any alignment, and `added` once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_gestures_read(
    out: *mut PnGestureState,
    n: i32,
    now_ns: u64,
    added: *mut bool,
) -> i32 {
    // SAFETY: as documented.
    unsafe { added.write(false) };
    if n <= 0 {
        return 0;
    }
    with_screen(|s| {
        // SAFETY: as documented.
        unsafe { added.write(s.sample_gestures(now_ns)) };
        let mut filled = 0;
        while filled < n.min(KEPT as i32) {
            let Some(e) = s.gestures.entry(filled as u64) else {
                break;
            };
            // SAFETY: as documented.
            unsafe { out.add(filled as usize).write_unaligned(*e) };
            filled += 1;
        }
        filled
    })
}

/// nn::hid::GetTouchScreenStates: has `read` read the touch screen once, and fills `n` states, at most 16, with the last
/// reads, newest first. Returns how many it filled.
///
/// Every state asked for is filled, as hid's ring does on a console once it has run for a moment: Brotato walks all 16
/// whatever the count returned. Those older than the first read have a lower sampling number and no touch point.
///
/// # Safety
///
/// `out` can be written for `n` states with room for `max` touch points each, 1 to 16, and `read` fills one such state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_touch_history(
    out: *mut c_void,
    max: i32,
    n: i32,
    read: unsafe extern "C" fn(*mut c_void, i32),
) -> i32 {
    if n <= 0 {
        return 0;
    }
    let n = n.min(KEPT as i32);
    let max = max.clamp(1, FINGERS as i32);
    let size = size_of::<ScreenHead>() + max as usize * size_of::<TouchState>();
    let mut reads = READS.lock().unwrap_or_else(PoisonError::into_inner);
    let newest = reads.next;
    // SAFETY: as documented; a kept state has room for any `max`.
    unsafe { read(reads.states[newest].as_mut_ptr().cast(), max) };
    reads.next = (newest + 1) % KEPT;
    reads.kept = (reads.kept + 1).min(KEPT);
    let mut oldest = 0;
    for i in 0..n as usize {
        let mut state = [0; STATE_MAX];
        if i < reads.kept {
            state = reads.states[(newest + KEPT - i) % KEPT];
            oldest = i64::from_ne_bytes(state[..8].try_into().unwrap_or_default());
        } else {
            oldest = if oldest > 0 { oldest - 1 } else { 0 };
            state[..8].copy_from_slice(&oldest.to_ne_bytes());
        }
        // SAFETY: as documented.
        unsafe {
            out.cast::<u8>()
                .add(i * size)
                .copy_from_nonoverlapping(state.as_ptr(), size)
        };
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const S: u64 = 1000 * MS;

    fn finger(id: u32, x: f32, y: f32) -> PnTouch {
        PnTouch { id, x, y }
    }

    /// Each touch point of a read: finger, attributes, x, y.
    fn points(s: &mut Screen, max: usize, now_ns: u64) -> Vec<(i32, u32, i32, i32)> {
        let (head, states) = s.read(max, now_ns);
        states[..head.count as usize]
            .iter()
            .map(|t| (t.finger, t.attributes, t.x, t.y))
            .collect()
    }

    fn newest(s: &mut Screen, now_ns: u64) -> PnGestureState {
        s.sample_gestures(now_ns);
        *s.gestures.entry(0).unwrap()
    }

    #[test]
    fn a_short_press_is_reported_as_start_and_then_end() {
        let mut s = Screen::default();
        s.set(&[finger(0, 0.1, 0.1)]);
        s.set(&[]);
        assert_eq!(points(&mut s, 16, S), [(0, START, 128, 72)]);
        assert_eq!(points(&mut s, 16, 2 * S), [(0, END, 128, 72)]);
        assert_eq!(points(&mut s, 16, 3 * S), []);
    }

    #[test]
    fn a_finger_pressed_again_ends_first() {
        let mut s = Screen::default();
        s.set(&[finger(3, 0.25, 0.25)]);
        assert_eq!(points(&mut s, 16, S), [(3, START, 320, 180)]);
        s.set(&[]);
        s.set(&[finger(3, 0.5, 0.5)]);
        assert_eq!(points(&mut s, 16, S), [(3, END, 320, 180)]);
        assert_eq!(points(&mut s, 16, S), [(3, START, 640, 360)]);
        // and lifted before that End went out: the second press is gone
        s.set(&[]);
        s.set(&[finger(3, 0.75, 0.5)]);
        s.set(&[]);
        assert_eq!(points(&mut s, 16, S), [(3, END, 640, 360)]);
        assert_eq!(points(&mut s, 16, S), []);
    }

    #[test]
    fn fingers_beyond_the_room_wait_for_a_later_read() {
        let mut s = Screen::default();
        s.set(&[
            finger(5, 0.25, 0.5),
            finger(1, 0.5, 0.75),
            finger(16, 0.5, 0.5),
        ]);
        assert_eq!(points(&mut s, 1, S), [(1, START, 640, 540)]);
        s.set(&[]);
        assert_eq!(points(&mut s, 1, S), [(1, END, 640, 540)]);
        assert_eq!(points(&mut s, 1, S), [(5, START, 320, 360)]);
        assert_eq!(points(&mut s, 1, S), [(5, END, 320, 360)]);
    }

    #[test]
    fn a_touch_off_the_picture_lies_on_its_edge() {
        assert_eq!(pixel(0.9999, LAST_X), 1279);
        assert_eq!(pixel(1.5, LAST_Y), 719);
        assert_eq!(pixel(-0.2, LAST_X), 0);
        assert_eq!(pixel(f32::INFINITY, LAST_X), 1279);
        assert_eq!(pixel(f32::NAN, LAST_X), 0);
    }

    #[test]
    fn a_tap_a_double_tap_and_a_press() {
        let mut s = Screen::default();
        let kinds = |s: &mut Screen, at: u64| {
            s.set(&[finger(0, 0.5, 0.5)]);
            let down = newest(s, at);
            assert_eq!((down.kind, down.attributes), (TOUCH, NEW_TOUCH));
            // within the slop: still a touch
            s.set(&[finger(0, 0.503_906_25, 0.5)]);
            assert!(!s.sample_gestures(at + 8 * MS));
            s.set(&[]);
            let tap = newest(s, at + 16 * MS);
            assert_eq!((tap.kind, tap.x, tap.y), (TAP, 640, 360));
            assert_eq!(newest(s, at + 32 * MS).kind, COMPLETE);
            assert_eq!(newest(s, at + 48 * MS).kind, IDLE);
            assert!(!s.sample_gestures(at + 64 * MS));
            tap.attributes
        };
        assert_eq!(kinds(&mut s, S), 0);
        assert_eq!(kinds(&mut s, S + 100 * MS), DOUBLE_TAP);
        assert_eq!(kinds(&mut s, 2 * S), 0);
        s.set(&[finger(0, 0.5, 0.5)]);
        assert_eq!(newest(&mut s, 3 * S).kind, TOUCH);
        assert!(!s.sample_gestures(3 * S + 400 * MS));
        assert_eq!(newest(&mut s, 3 * S + 600 * MS).kind, PRESS);
        s.set(&[]);
        assert_eq!(newest(&mut s, 3 * S + 700 * MS).kind, COMPLETE);
    }

    #[test]
    fn a_pan_let_go_fast_is_a_swipe() {
        let mut s = Screen::default();
        for (x, y, direction) in [
            (0.4375, 0.5, LEFT),
            (0.5625, 0.5, RIGHT),
            (0.5, 0.4, UP),
            (0.5, 0.6, DOWN),
        ] {
            for (time, kind) in [(16 * MS, SWIPE), (S, COMPLETE)] {
                let start = s.gestures.updated_ns + S;
                s.set(&[finger(0, 0.5, 0.5)]);
                s.sample_gestures(start);
                s.set(&[finger(0, x, y)]);
                let pan = newest(&mut s, start + time);
                assert_eq!(pan.kind, PAN);
                s.set(&[]);
                let end = newest(&mut s, start + 2 * time);
                assert_eq!(end.kind, kind);
                if kind == SWIPE {
                    assert_eq!(end.direction, direction);
                    assert_eq!((end.delta_x, end.delta_y), (pan.delta_x, pan.delta_y));
                }
                s.sample_gestures(start + 3 * time);
                s.sample_gestures(start + 4 * time);
            }
        }
    }

    #[test]
    fn two_fingers_pinch_and_rotate_and_a_third_cancels() {
        let mut s = Screen::default();
        s.set(&[finger(0, 0.375, 0.5), finger(1, 0.625, 0.5)]);
        assert_eq!(newest(&mut s, S).kind, TOUCH);
        s.set(&[finger(0, 0.25, 0.5), finger(1, 0.75, 0.5)]);
        let pinch = newest(&mut s, S + 16 * MS);
        assert_eq!(
            (pinch.kind, pinch.scale, pinch.point_count),
            (PINCH, 2.0, 2)
        );
        s.set(&[finger(0, 0.25, 0.25), finger(1, 0.75, 0.75)]);
        let rotate = newest(&mut s, S + 32 * MS);
        assert_eq!((rotate.kind, rotate.scale), (ROTATE, 0.0));
        assert!(rotate.rotation > 0.0);
        s.set(&[
            finger(0, 0.25, 0.25),
            finger(1, 0.75, 0.75),
            finger(2, 0.5, 0.5),
        ]);
        let cancel = newest(&mut s, S + 48 * MS);
        assert_eq!((cancel.kind, cancel.point_count), (CANCEL, 0));
        let again = newest(&mut s, S + 64 * MS);
        assert_eq!(
            (again.kind, again.attributes, again.point_count),
            (TOUCH, 0, 3)
        );
        s.set(&[]);
        assert_eq!(newest(&mut s, S + 80 * MS).kind, CANCEL);
    }

    #[test]
    fn every_state_asked_for_is_filled() {
        unsafe extern "C" fn read(out: *mut c_void, max: i32) {
            // SAFETY: a kept state.
            unsafe { pn_hz_touch_read(out, max, S) };
        }
        let head = |state: &[u8]| {
            let sample = i64::from_ne_bytes(state[..8].try_into().unwrap());
            (sample, i32::from_ne_bytes(state[8..12].try_into().unwrap()))
        };
        let mut out = [[0xeeu8; 0x38]; 17];
        // SAFETY: 16 states with room for one touch point.
        let n = unsafe { pn_hz_touch_history(out.as_mut_ptr().cast(), 1, 40, read) };
        assert_eq!(n, 16);
        let (newest, _) = head(&out[0]);
        for (i, state) in out[..16].iter().enumerate() {
            assert_eq!(head(state), ((newest - i as i64).max(0), 0));
        }
        assert_eq!(out[16], [0xee; 0x38]);
        // SAFETY: nothing is written.
        assert_eq!(
            unsafe { pn_hz_touch_history(out.as_mut_ptr().cast(), 1, 0, read) },
            0
        );
    }
}
