// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_touch.c.
// Docking and gesture cancellation follow seedds and Eliran Zach, nxnative (MIT), 01ec314e1b, 8a117eb32b, a5ed444903.
//! The touch screen as a game reads it (crates/rt-horizon/src/host_os/touch.rs): its touch points, the reads before the last, and the
//! gestures the console's hid builds from them.
//!
//! The front end pushes the whole set of fingers whenever it changes ([`pn_hz_touch_set`]), in coordinates from 0 to 1 over
//! the picture. A game sees them on a panel of 1280x720.
//!
//! A game looks at the newest state only, so a finger pressed and lifted between two reads would be lost. Here every finger
//! is reported once as Start, and goes only after it was reported once more as End.
//!
//! The SDK's entry points are `host_os/hid.rs`'s, the recording's observer and the log (`DM_TOUCH_LOG`) `host_os/touch.rs`'s.

use std::f32::consts::PI;
use std::ffi::c_void;
use std::mem::offset_of;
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
#[derive(Clone, Copy, Debug)]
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
#[derive(Clone, Copy, Debug)]
struct ScreenHead {
    sample: i64,
    count: i32,
    reserved: i32,
}
const _: () = assert!(size_of::<ScreenHead>() == 0x10);

/// What differs between the touch states of one read.
#[derive(Clone, Copy, Debug)]
struct Point {
    attributes: u32,
    finger: i32,
    x: i32,
    y: i32,
}

impl Point {
    const NONE: Self = Self {
        attributes: 0,
        finger: 0,
        x: 0,
        y: 0,
    };
}

/// nn::hid::GestureState.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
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

impl PnGestureState {
    const NONE: Self = Self {
        sample: 0,
        context: 0,
        kind: IDLE,
        direction: 0,
        x: 0,
        y: 0,
        delta_x: 0,
        delta_y: 0,
        velocity_x: 0.0,
        velocity_y: 0.0,
        attributes: 0,
        scale: 0.0,
        rotation: 0.0,
        point_count: 0,
        points: [[0; 2]; 4],
    };
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Contact {
    None,
    Down,
    /// Its End is still to be reported.
    Lifted,
}

/// A finger as the touch states report it.
#[derive(Clone, Copy, Debug)]
struct Finger {
    contact: Contact,
    /// Its Start went out.
    reported: bool,
    at: [f32; 2],
    /// Pressed again before its End went out: the next read reports End, the one after a new Start here.
    again: Option<[f32; 2]>,
}

impl Finger {
    const NONE: Self = Self {
        contact: Contact::None,
        reported: false,
        at: [0.0; 2],
        again: None,
    };
}

/// A finger as the gestures see it.
#[derive(Clone, Copy, Debug)]
struct Pointer {
    down: bool,
    /// Pressed since the last sample: counts once even when it was lifted before it.
    pending: bool,
    at: [f32; 2],
}

impl Pointer {
    const NONE: Self = Self {
        down: false,
        pending: false,
        at: [0.0; 2],
    };
}

/// The fingers of a gesture at one time.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    slots: u32,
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
    const NONE: Self = Self {
        slots: 0,
        count: 0,
        points: [[0; 2]; 4],
        mid: [0; 2],
        spread: 0.0,
        angle: 0.0,
    };

    fn of(points: impl Iterator<Item = [i32; 2]>) -> Self {
        let mut s = Self::NONE;
        for p in points.take(4) {
            s.points[s.count] = p;
            s.count += 1;
        }
        let used = &s.points[..s.count];
        let n = s.count as i32;
        for p in used {
            s.mid[0] += p[0];
            s.mid[1] += p[1];
        }
        if n != 0 {
            s.mid[0] /= n;
            s.mid[1] /= n;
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
#[derive(Debug)]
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
    const NEW: Self = Self {
        history: [PnGestureState::NONE; KEPT],
        written: 0,
        last: Shape::NONE,
        down: Shape::NONE,
        context: 0,
        force: false,
        may_tap: false,
        left_slop: false,
        updated_ns: 0,
        tapped_ns: 0,
        pan_s: 0.0,
    };

    /// The entry written `back` entries before the newest.
    fn entry(&self, back: u64) -> Option<&PnGestureState> {
        let i = self.written.checked_sub(back + 1)?;
        Some(&self.history[i as usize % KEPT])
    }

    /// Takes the fingers of now; whether that wrote an entry.
    fn sample(&mut self, mut g: Shape, now_ns: u64) -> bool {
        let before = self.entry(0).copied();
        let e = before.unwrap_or(PnGestureState::NONE); // an idle one when there is none
        let dt = if before.is_some() {
            now_ns.wrapping_sub(self.updated_ns) as f32 / 1e9
        } else {
            0.0
        };
        if g.count != 0
            && g.count == self.last.count
            && !self.left_slop
            && !matches!(e.kind, TAP | SWIPE)
        {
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
            ..PnGestureState::NONE
        };
        if g.count != 0 {
            if self.last.count == 0 || matches!(e.kind, TAP | SWIPE) {
                self.context += 1;
                s.kind = TOUCH;
                self.down = g;
                self.left_slop = false;
                if e.kind != CANCEL {
                    s.attributes |= NEW_TOUCH;
                    self.may_tap = true;
                }
            } else if g.count != self.last.count {
                // The next sample starts over, or writes Idle if the remaining fingers lifted.
                s.kind = CANCEL;
                self.force = true;
                self.may_tap = false;
                g = Shape::NONE;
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
        let mut turn = g.angle - last.angle;
        if turn > PI {
            turn -= 2.0 * PI;
        } else if turn < -PI {
            turn += 2.0 * PI;
        }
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
        Shape::NONE
    }
}

/// The touch screen between the front end and the game's reads.
#[derive(Debug)]
struct Screen {
    fingers: [Finger; FINGERS],
    pointers: [Pointer; FINGERS],
    sample: i64,
    read_ns: u64,
    gestures: Gestures,
}

impl Screen {
    const NEW: Self = Self {
        fingers: [Finger::NONE; FINGERS],
        pointers: [Pointer::NONE; FINGERS],
        sample: 0,
        read_ns: 0,
        gestures: Gestures::NEW,
    };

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

    /// A docked game may never poll. Discard unseen taps at the mode boundary, keeping
    /// the Start of a held finger and the End of any contact the game already saw.
    fn mode_change(&mut self) {
        for (finger, pointer) in self.fingers.iter_mut().zip(&mut self.pointers) {
            if finger.contact == Contact::Lifted && !finger.reported {
                *finger = Finger::NONE;
            }
            pointer.pending &= pointer.down;
        }
        if !self.pointers.iter().any(|p| p.down) {
            self.gestures.may_tap = false;
        }
    }

    /// One read of as many touch points as `out` holds, in the order of the fingers' ids. Those beyond keep their Start and End.
    /// Returns the sampling number, the time since the read before and how many touch points there are.
    fn read(&mut self, out: &mut [Point], now_ns: u64) -> (i64, i64, usize) {
        self.sample += 1;
        let delta_ns = if self.sample == 1 {
            0
        } else {
            now_ns.wrapping_sub(self.read_ns) as i64
        };
        self.read_ns = now_ns;
        let mut count = 0;
        let held = self
            .fingers
            .iter_mut()
            .zip(0..)
            .filter(|(f, _)| f.contact != Contact::None);
        for ((f, id), point) in held.zip(out) {
            let mut attributes = 0;
            if !f.reported {
                attributes = START;
                f.reported = true;
            } else if f.contact == Contact::Lifted {
                attributes = END;
            }
            *point = Point {
                attributes,
                finger: id,
                x: pixel(f.at[0], LAST_X),
                y: pixel(f.at[1], LAST_Y),
            };
            count += 1;
            if attributes == END {
                match f.again.take() {
                    Some(at) => {
                        *f = Finger {
                            contact: Contact::Down,
                            at,
                            ..Finger::NONE
                        }
                    }
                    None => f.contact = Contact::None,
                }
            }
        }
        (self.sample, delta_ns, count)
    }

    /// Samples the gestures; whether that wrote an entry.
    fn sample_gestures(&mut self, now_ns: u64) -> bool {
        let held = self
            .pointers
            .iter()
            .enumerate()
            .filter(|(_, p)| p.down || p.pending);
        let mut slots = 0;
        let mut g = Shape::of(held.map(|(id, p)| {
            slots |= 1 << id;
            [pixel(p.at[0], LAST_X), pixel(p.at[1], LAST_Y)]
        }));
        g.slots = slots;
        let last = self.gestures.last;
        if slots != 0 && last.slots != 0 && slots & last.slots == 0 && g.count == last.count {
            self.gestures.last = Shape::NONE;
        }
        for p in &mut self.pointers {
            p.pending = false;
        }
        self.gestures.sample(g, now_ns)
    }
}

/// The largest nn::hid::TouchScreenState.
const STATE_MAX: usize = size_of::<ScreenHead>() + FINGERS * size_of::<TouchState>();

/// Bytes of a state with room for `points` touch points.
fn state_size(points: i32) -> usize {
    size_of::<ScreenHead>() + points as usize * size_of::<TouchState>()
}

const COUNT: usize = offset_of!(ScreenHead, count);

fn count_of(state: &[u8; STATE_MAX]) -> i32 {
    i32::from_ne_bytes(state[COUNT..COUNT + 4].try_into().unwrap_or_default())
}

fn set_count(state: &mut [u8; STATE_MAX], count: i32) {
    state[COUNT..COUNT + 4].copy_from_slice(&count.to_ne_bytes());
}

/// The last reads of the touch screen, with no touch point past the count.
#[derive(Debug)]
struct Reads {
    states: [[u8; STATE_MAX]; KEPT],
    next: usize,
    kept: usize,
}

impl Reads {
    const NEW: Self = Self {
        states: [[0; STATE_MAX]; KEPT],
        next: 0,
        kept: 0,
    };

    /// # Safety
    ///
    /// As [`pn_hz_touch_history`].
    unsafe fn history(
        &mut self,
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
        let size = state_size(max);
        let newest = self.next;
        // SAFETY: as documented; a kept state has room for any `max`.
        unsafe { read(self.states[newest].as_mut_ptr().cast(), max) };
        let read = &mut self.states[newest];
        let points = count_of(read).clamp(0, max);
        set_count(read, points);
        // what the slot held before: a read may write no more than its head
        read[state_size(points)..].fill(0);
        self.next = (newest + 1) % KEPT;
        self.kept = (self.kept + 1).min(KEPT);
        let mut oldest = 0;
        for i in 0..n as usize {
            // SAFETY: as documented: state `i` of the `n`.
            let to = unsafe { out.cast::<u8>().add(i * size) };
            if i < self.kept {
                let state = &self.states[(newest + KEPT - i) % KEPT];
                oldest = i64::from_ne_bytes(state[..8].try_into().unwrap_or_default());
                // SAFETY: `size` bytes of a kept state, which is not the game's memory.
                unsafe {
                    to.copy_from_nonoverlapping(state.as_ptr(), size);
                    let count = to.add(COUNT).cast::<i32>();
                    count.write_unaligned(count_of(state).min(max));
                }
            } else {
                oldest = if oldest > 0 { oldest - 1 } else { 0 };
                // SAFETY: a state is `size` bytes and starts with its sampling number.
                unsafe {
                    to.write_bytes(0, size);
                    to.cast::<i64>().write_unaligned(oldest);
                }
            }
        }
        n
    }
}

// Reads run on the game's own threads, whose stack can be 8 KB: made here, and never a whole state on that stack
static SCREEN: Mutex<Screen> = Mutex::new(Screen::NEW);
static READS: Mutex<Reads> = Mutex::new(Reads::NEW);

fn with_screen<R>(f: impl FnOnce(&mut Screen) -> R) -> R {
    let mut screen: MutexGuard<'_, _> = SCREEN.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut screen)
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

/// Forget unseen taps before publishing a change between handheld and docked mode.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_touch_mode_change() {
    with_screen(Screen::mode_change);
}

/// Fills an nn::hid::TouchScreenState with room for `max` touch points, 0 to 16, and returns how many it has.
/// Zero advances the same sample counter while docked without taking any contacts.
///
/// # Safety
///
/// `out` can be written for 0x10 + 0x28 * `max` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_touch_read(out: *mut c_void, max: i32, now_ns: u64) -> i32 {
    let max = max.clamp(0, FINGERS as i32) as usize;
    let mut points = [Point::NONE; FINGERS];
    let (sample, delta_ns, count) = with_screen(|s| s.read(&mut points[..max], now_ns));
    let head = ScreenHead {
        sample,
        count: count as i32,
        reserved: 0,
    };
    // SAFETY: as documented; a game's state may lie at any address, and the points are no more than `max`.
    unsafe {
        out.cast::<ScreenHead>().write_unaligned(head);
        let to = out.byte_add(size_of::<ScreenHead>()).cast::<TouchState>();
        for (i, p) in points[..count].iter().enumerate() {
            to.add(i).write_unaligned(TouchState {
                delta_ns,
                attributes: p.attributes,
                finger: p.finger,
                x: p.x,
                y: p.y,
                diameter: [DIAMETER; 2],
                angle: 0,
                reserved: 0,
            });
        }
        let rest = (max - count) * size_of::<TouchState>();
        to.add(count).cast::<u8>().write_bytes(0, rest);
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
/// The game may ask with another `max` than before. A kept read with more touch points gives its first `max`, one with
/// fewer has zeros after them.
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
    let mut reads = READS.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: as documented.
    unsafe { reads.history(out, max, n, read) }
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
        let mut points = [Point::NONE; FINGERS];
        let (_, _, count) = s.read(&mut points[..max], now_ns);
        points[..count]
            .iter()
            .map(|t| (t.finger, t.attributes, t.x, t.y))
            .collect()
    }

    fn newest(s: &mut Screen, now_ns: u64) -> PnGestureState {
        s.sample_gestures(now_ns);
        *s.gestures.entry(0).unwrap()
    }

    #[test]
    fn gesture_midpoint() {
        let g = Shape::of([[101, 51], [103, 55]].into_iter());
        assert_eq!(g.mid, [102, 53]);
        assert_eq!(Shape::of(std::iter::empty()), Shape::NONE);
    }

    #[test]
    fn docked_taps_do_not_reappear_even_when_the_game_never_polled() {
        for polls in [0, 3] {
            let mut s = Screen::NEW;
            s.mode_change();
            s.set(&[finger(2, 0.5, 0.5)]);
            s.set(&[]);
            for sample in 1..=polls {
                assert_eq!(points(&mut s, 0, S), []);
                assert_eq!(s.sample, sample);
            }
            s.mode_change();
            assert_eq!(points(&mut s, 16, 2 * S), []);
            assert_eq!(s.sample, polls + 1);
            assert!(!s.sample_gestures(2 * S));
        }
    }

    #[test]
    fn gesture_turn() {
        let mut g = Gestures::NEW;
        g.sample(Shape::of([[0, 50], [100, 50]].into_iter()), S);
        g.sample(Shape::of([[50, 0], [50, 100]].into_iter()), S + MS);
        let turn = g.entry(0).unwrap();
        assert_eq!(turn.kind, ROTATE);
        assert!((turn.rotation - 90.0).abs() < 0.001);
        g.sample(Shape::of([[100, 49], [0, 51]].into_iter()), S + 2 * MS);
        g.sample(Shape::of([[100, 51], [0, 49]].into_iter()), S + 3 * MS);
        assert!((2.0..2.5).contains(&g.entry(0).unwrap().rotation));
    }

    #[test]
    fn mode_change_preserves_held_fingers_and_ends_a_seen_touch_without_a_tap() {
        let mut s = Screen::NEW;
        s.set(&[finger(1, 0.5, 0.5)]);
        assert_eq!(points(&mut s, 0, S), []);
        s.mode_change();
        assert_eq!(points(&mut s, 16, 2 * S), [(1, START, 640, 360)]);
        assert_eq!(newest(&mut s, 2 * S).kind, TOUCH);
        s.mode_change();
        s.set(&[]);
        s.mode_change();
        assert_eq!(points(&mut s, 16, 3 * S), [(1, END, 640, 360)]);
        assert_eq!(newest(&mut s, 3 * S).kind, CANCEL);
        assert_eq!(newest(&mut s, 4 * S).kind, IDLE);
    }

    #[test]
    fn rapid_retap() {
        let mut s = Screen::NEW;
        s.set(&[finger(0, 0.5, 0.5)]);
        assert_eq!(newest(&mut s, S).kind, TOUCH);
        s.set(&[]);
        assert_eq!(newest(&mut s, S + MS).kind, TAP);
        s.set(&[finger(0, 0.5, 0.5)]);
        assert_eq!(newest(&mut s, S + 2 * MS).kind, TOUCH);
        s.set(&[]);
        assert_eq!(newest(&mut s, S + 3 * MS).attributes, DOUBLE_TAP);
    }

    #[test]
    fn a_finger_count_cancel_returns_to_idle_when_all_fingers_lift_between_reads() {
        let mut s = Screen::NEW;
        let fingers = [finger(0, 0.25, 0.5), finger(1, 0.75, 0.5)];
        s.set(&fingers);
        assert_eq!(newest(&mut s, S).kind, TOUCH);
        s.set(&fingers[..1]);
        let cancel = newest(&mut s, S + 16 * MS);
        assert_eq!(cancel.kind, CANCEL);
        s.set(&[]);
        let idle = newest(&mut s, S + 32 * MS);
        assert_eq!((idle.kind, idle.sample), (IDLE, cancel.sample + 1));
        assert!(!s.sample_gestures(S + 48 * MS));
        s.set(&fingers[..1]);
        assert_eq!(newest(&mut s, 2 * S).attributes, NEW_TOUCH);
        s.set(&[]);
        assert_eq!(newest(&mut s, 2 * S + 16 * MS).kind, TAP);
    }

    #[test]
    fn touch_zero_origin() {
        let mut s = Screen::NEW;
        s.set(&[finger(0, 0.5, 0.5)]);
        assert_eq!(newest(&mut s, 0).kind, TOUCH);
        assert_eq!(newest(&mut s, S).kind, PRESS);
        assert_eq!(s.read(&mut [], 0).1, 0);
        assert_eq!(s.read(&mut [], S).1, S as i64);
    }

    #[test]
    fn a_short_press_is_reported_as_start_and_then_end() {
        let mut s = Screen::NEW;
        s.set(&[finger(0, 0.1, 0.1)]);
        s.set(&[]);
        assert_eq!(points(&mut s, 16, S), [(0, START, 128, 72)]);
        assert_eq!(points(&mut s, 16, 2 * S), [(0, END, 128, 72)]);
        assert_eq!(points(&mut s, 16, 3 * S), []);
    }

    #[test]
    fn a_finger_pressed_again_ends_first() {
        let mut s = Screen::NEW;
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
        let mut s = Screen::NEW;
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
    fn gesture_replacement() {
        let mut s = Screen::NEW;
        s.set(&[finger(0, 0.1, 0.2)]);
        assert_eq!(newest(&mut s, S).kind, TOUCH);
        s.set(&[finger(1, 0.9, 0.5)]);
        let next = newest(&mut s, S + MS);
        assert_eq!((next.kind, next.attributes), (TOUCH, NEW_TOUCH));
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
        let mut s = Screen::NEW;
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
        let mut s = Screen::NEW;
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
        let mut s = Screen::NEW;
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

    #[test]
    fn a_read_kept_with_other_room_fits_the_room_asked_for() {
        /// Every touch point there is room for, each finger its number.
        unsafe extern "C" fn all(out: *mut c_void, max: i32) {
            // SAFETY: a kept state.
            unsafe {
                out.byte_add(8).cast::<i32>().write_unaligned(max);
                let points = out.byte_add(size_of::<ScreenHead>()).cast::<TouchState>();
                for finger in 0..max {
                    points.add(finger as usize).write_unaligned(TouchState {
                        delta_ns: -1,
                        attributes: START,
                        finger,
                        x: 1,
                        y: 1,
                        diameter: [DIAMETER; 2],
                        angle: 0,
                        reserved: 0,
                    });
                }
            }
        }
        const POINT: usize = size_of::<TouchState>();
        let mut reads = Reads::NEW;
        let mut ask = |max: usize, n: usize| {
            let size = size_of::<ScreenHead>() + max * POINT;
            let mut out = vec![0xeeu8; n * size];
            // SAFETY: `n` states with room for `max` touch points.
            let got = unsafe { reads.history(out.as_mut_ptr().cast(), max as i32, n as i32, all) };
            assert_eq!(got, n as i32);
            out.chunks(size).map(<[u8]>::to_vec).collect::<Vec<_>>()
        };
        let count = |state: &[u8]| i32::from_ne_bytes(state[8..12].try_into().unwrap());
        // more reads than are kept, so every slot held a full state before
        for _ in 0..KEPT + 3 {
            ask(FINGERS, 1);
        }
        let small = ask(1, 3);
        assert_eq!(small.iter().map(|s| count(s)).collect::<Vec<_>>(), [1; 3]);
        assert_eq!(small[0], small[1], "the first of the 16 fingers");
        let large = ask(FINGERS, 3);
        assert_eq!(
            large.iter().map(|s| count(s)).collect::<Vec<_>>(),
            [16, 1, 16]
        );
        let after = size_of::<ScreenHead>() + POINT;
        assert!(large[1][after..].iter().all(|&b| b == 0), "no old finger");
    }
}
