// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/motion_fusion.h.
//! A controller's or the phone's motion as the console's six-axis sensor reports it (crates/rt-horizon/src/host_os/hid/motion.rs).
//!
//! In: acceleration in G as the direction of gravity ((0, 0, -1) lying face up) and rotation rate in rad/s, in the
//! source's own frame. Out: the fields of nn::hid's SixAxisSensorState: acceleration in G, angular velocity in
//! revolutions/s, angle in revolutions, and direction, the controller's three axes in the world. In the Switch's frame x
//! is right, y forward (away from the player) and z up out of the face.
//!
//! A [`PnMotionMap`] (`DM_MOTION_AXES`) takes the source's axes to the Switch's, for acceleration and rotation alike;
//! the rotation is multiplied by its determinant, so that a mirror stays a proper rotation.
//!
//! The gyro is integrated into the orientation, and the measured gravity pulls its tilt back while the acceleration is
//! near 1 G (Mahony). Yaw drifts freely, as on the console without a recenter.
//!
//! [live] keeps the sources and their histories. The C side reads the switches and clocks.

pub mod live;
/// cbindgen:ignore
pub mod phone;

use std::f32::consts::PI;
use std::ffi::{CStr, c_char};

type Vec3 = [f32; 3];
type Mat3 = [Vec3; 3];

/// A longer time between two samples is a gap, over which nothing is integrated.
const MAX_STEP_S: f32 = 0.25;
/// How far from 1 G the acceleration may be before it says nothing about gravity.
const GRAVITY_BAND_G: f32 = 0.1;

const LEVEL: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// A signed permutation from a source's axes to the Switch's.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnMotionMap {
    /// The source's axis (0 to 2) each of the Switch's comes from.
    pub src: [i32; 3],
    /// 1 or -1 for each.
    pub sign: [f32; 3],
    /// -1 for a source that reports the specific force (+1 G up at rest) instead of the direction of gravity.
    pub acc_sign: f32,
    /// The permutation's determinant, 1 or -1.
    pub det: f32,
}

/// One source's motion after its latest sample.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnMotion {
    /// The orientation, controller to world: the columns are the controller's axes in the world.
    pub to_world: [[f32; 3]; 3],
    /// Revolutions about each axis, summed up.
    pub angle: [f32; 3],
    /// The latest acceleration, in G.
    pub acc: [f32; 3],
    /// The latest angular velocity, in revolutions/s.
    pub gyro: [f32; 3],
    /// A sample has set the first orientation.
    pub primed: bool,
}

fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(a: Vec3) -> f32 {
    dot(a, a).sqrt()
}

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    a.map(|row| std::array::from_fn(|j| dot(row, [b[0][j], b[1][j], b[2][j]])))
}

fn transposed(m: &Mat3) -> Mat3 {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}

/// Gram-Schmidt on the columns.
fn orthonormal(m: &Mat3) -> Mat3 {
    let mut c = transposed(m);
    for k in 0..3 {
        let (done, rest) = c.split_at_mut(k);
        let axis = &mut rest[0];
        for other in done.iter() {
            let d = dot(*axis, *other);
            *axis = std::array::from_fn(|i| axis[i] - d * other[i]);
        }
        let n = length(*axis);
        let n = if n < 1e-6 { 1.0 } else { n };
        *axis = axis.map(|v| v / n);
    }
    transposed(&c)
}

/// The rotation by `angle` about the unit vector `u`.
fn rotation(u: Vec3, angle: f32) -> Mat3 {
    let (c, s) = (angle.cos(), angle.sin());
    let v = 1.0 - c;
    let [x, y, z] = u;
    [
        [c + x * x * v, x * y * v - z * s, x * z * v + y * s],
        [y * x * v + z * s, c + y * y * v, y * z * v - x * s],
        [z * x * v - y * s, z * y * v + x * s, c + z * z * v],
    ]
}

/// The orientation that is level with the measured gravity and faces forward; `None` when the sample is not about 1 G.
fn level_with(acc: Vec3) -> Option<Mat3> {
    let n = length(acc);
    if !(n > 0.5 && n < 1.5) {
        return None;
    }
    // World down is the orientation times the body's gravity, so its third row is the opposite of that gravity
    let up = acc.map(|v| -v / n);
    // A phone held upright has gravity along y, which then gives no heading: x does
    let ahead: Vec3 = if up[1].abs() > 0.99 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let d = dot(ahead, up);
    let y: Vec3 = std::array::from_fn(|i| ahead[i] - d * up[i]);
    let yn = length(y);
    if yn > 1e-3 {
        let y = y.map(|v| v / yn);
        Some([cross(y, up), y, up])
    } else {
        None
    }
}

impl PnMotionMap {
    const IDENTITY: Self = Self {
        src: [0, 1, 2],
        sign: [1.0; 3],
        acc_sign: 1.0,
        det: 1.0,
    };

    /// Three axes such as `x,-z,y`, each once, spaces allowed around them.
    fn parse(text: &[u8]) -> Option<Self> {
        if text.is_empty() {
            return Some(Self::IDENTITY);
        }
        let mut map = Self::IDENTITY;
        let mut used = [false; 3];
        let mut entries = text.split(|&b| b == b',');
        for i in 0..3 {
            let entry = trim_spaces(entries.next()?);
            let (sign, axis) = match entry {
                [b'-', axis @ ..] => (-1.0, axis),
                [b'+', axis @ ..] => (1.0, axis),
                axis => (1.0, axis),
            };
            let axis = match axis {
                b"x" | b"X" => 0,
                b"y" | b"Y" => 1,
                b"z" | b"Z" => 2,
                _ => return None,
            };
            if std::mem::replace(&mut used[axis], true) {
                return None;
            }
            map.src[i] = axis as i32;
            map.sign[i] = sign;
        }
        if entries.next().is_some() {
            return None;
        }
        // The signs' product times the permutation's parity
        let [a, b, c] = map.src;
        let odd = (a > b) ^ (a > c) ^ (b > c);
        let parity = if odd { -1.0 } else { 1.0 };
        map.det = map.sign[0] * map.sign[1] * map.sign[2] * parity;
        Some(map)
    }

    fn apply(&self, v: Vec3, scale: f32) -> Vec3 {
        std::array::from_fn(|i| {
            let from = usize::try_from(self.src[i]).ok().and_then(|a| v.get(a));
            self.sign[i] * from.copied().unwrap_or(0.0) * scale
        })
    }
}

fn trim_spaces(mut text: &[u8]) -> &[u8] {
    while let [b' ', rest @ ..] = text {
        text = rest;
    }
    while let [rest @ .., b' '] = text {
        text = rest;
    }
    text
}

/// The player's tuning of a rotation rate. Rates under the dead zone read 0 and the others lose it, so that there is no
/// step at its edge: a phone held at a point is never still, and a game reads its tremor and the sensor's noise as aim
/// that moves by itself.
fn shape(rate: Vec3, sens: f32, dead_zone: f32) -> Vec3 {
    let n = length(rate);
    let f = if n > dead_zone && n > 0.0 {
        (n - dead_zone) / n
    } else {
        0.0
    };
    rate.map(|v| v * (f * sens))
}

impl PnMotion {
    /// Before the first sample: flat and still.
    const START: Self = Self {
        to_world: LEVEL,
        angle: [0.0; 3],
        acc: [0.0, 0.0, -1.0],
        gyro: [0.0; 3],
        primed: false,
    };

    /// The rotation rate that turns the orientation's down toward the measured gravity. The accelerometer reads gravity
    /// plus the hand's own acceleration, so the further it is from 1 G the less it counts: a hand that moves while
    /// aiming does not pull the pitch with it.
    fn tilt_correction(&self, acc: Vec3, gain: f32) -> Option<Vec3> {
        let n = length(acc);
        let weight = 1.0 - (n - 1.0).abs() / GRAVITY_BAND_G;
        if !(gain > 0.0 && weight > 0.0) {
            return None;
        }
        let measured = acc.map(|v| v / n);
        let expected = self.to_world[2].map(|v| -v);
        Some(cross(measured, expected).map(|v| gain * weight * v))
    }

    fn update(&mut self, map: &PnMotionMap, acc: Vec3, rot: Vec3, dt: f32, gain: f32) {
        let acc = map.apply(acc, map.acc_sign);
        if !self.primed {
            if let Some(level) = level_with(acc) {
                self.to_world = level;
            }
            self.primed = true;
        } else if !(dt <= 0.0 || dt > MAX_STEP_S) {
            let mut rate = map.apply(rot, map.det);
            if let Some(pull) = self.tilt_correction(acc, gain) {
                rate = std::array::from_fn(|i| rate[i] + pull[i]);
            }
            let turned = length(rate) * dt;
            if turned > 1e-9 {
                let axis = rate.map(|v| v * dt / turned);
                self.to_world = orthonormal(&mul(&self.to_world, &rotation(axis, turned)));
            }
        }
        // What the game is told is the gyro itself, without the correction
        self.gyro = map.apply(rot, map.det / (2.0 * PI));
        self.acc = acc;
        if dt > 0.0 && dt <= MAX_STEP_S {
            self.angle = std::array::from_fn(|i| self.angle[i] + self.gyro[i] * dt);
        }
    }
}

/// Reads a frame map such as `x,-z,y` (`DM_MOTION_AXES`) into `map`. Null or empty is the identity; a malformed one is
/// too, and gives false.
///
/// # Safety
///
/// `text` must be null or a C string, and `map` must be valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_motion_map(text: *const c_char, map: *mut PnMotionMap) -> bool {
    let text = if text.is_null() {
        &[]
    } else {
        // SAFETY: the caller's contract above.
        unsafe { CStr::from_ptr(text) }.to_bytes()
    };
    let parsed = PnMotionMap::parse(text);
    // SAFETY: the caller's contract above.
    unsafe { map.write(parsed.unwrap_or(PnMotionMap::IDENTITY)) };
    parsed.is_some()
}

/// A source before its first sample: flat and still.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_motion_start() -> PnMotion {
    PnMotion::START
}

/// Takes the dead zone (rad/s) off a rotation rate and multiplies it by the sensitivity.
///
/// # Safety
///
/// `rate` must point to 3 values nothing else uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_motion_shape(rate: *mut f32, sens: f32, dead_zone: f32) {
    // SAFETY: the caller's contract above; [f32; 3] is aligned as f32 is.
    let rate = unsafe { &mut *rate.cast::<Vec3>() };
    *rate = shape(*rate, sens, dead_zone);
}

/// One sample: acceleration (G) and rotation rate (rad/s) in the source's frame, `dt` seconds after the one before (0 for
/// the first). `gain` is the tilt correction's, in rad/s per unit of error.
///
/// # Safety
///
/// `motion` and `map` must be valid, `motion` used by nothing else during the call, and `acc` and `rot` must each point
/// to 3 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_motion_update(
    motion: *mut PnMotion,
    map: *const PnMotionMap,
    acc: *const f32,
    rot: *const f32,
    dt: f32,
    gain: f32,
) {
    // SAFETY: the caller's contract above; [f32; 3] is aligned as f32 is.
    let (motion, map, acc, rot) = unsafe {
        (
            &mut *motion,
            &*map,
            acc.cast::<Vec3>().read(),
            rot.cast::<Vec3>().read(),
        )
    };
    motion.update(map, acc, rot, dt, gain);
}

/// The fields of SixAxisSensorState: acceleration, angular velocity, angle, and the controller's x, y and z axes in the
/// world, one after the other.
///
/// # Safety
///
/// `motion` must be valid, and `acc`, `gyro` and `angle` must each be valid for writes of 3 values and `direction` of 9.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_motion_fill(
    motion: *const PnMotion,
    acc: *mut f32,
    gyro: *mut f32,
    angle: *mut f32,
    direction: *mut f32,
) {
    // SAFETY: the caller's contract above; arrays of f32 are aligned as f32 is.
    unsafe {
        let motion = *motion;
        acc.cast::<Vec3>().write(motion.acc);
        gyro.cast::<Vec3>().write(motion.gyro);
        angle.cast::<Vec3>().write(motion.angle);
        direction.cast::<Mat3>().write(transposed(&motion.to_world));
    }
}

/// A zeroed estimator for one Android sensor queue. Carry the preceding
/// window only across adjacent windows, never across a long sleep.
#[repr(C)]
#[derive(Default)]
pub struct PnSensorSkew {
    start: u64,
    current: i64,
    previous: i64,
    have_current: bool,
    have_previous: bool,
}

pub const NXIN_SENSOR_LAG_OK_NS: i64 = 20_000_000;

/// Excess lag of the fastest batch in the last half to one second.
/// The caller shifts every timestamp in this batch by the same amount.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_sensor_skew_feed(s: &mut PnSensorSkew, now: u64, lag: i64) -> i64 {
    const WINDOW: u64 = 500_000_000;
    let elapsed = now.wrapping_sub(s.start);
    if !s.have_current || elapsed >= WINDOW {
        s.have_previous = s.have_current && elapsed < 2 * WINDOW;
        s.previous = s.current;
        s.current = lag;
        s.have_current = true;
        s.start = now;
    } else {
        s.current = s.current.min(lag);
    }
    let best = if s.have_previous {
        s.previous.min(s.current)
    } else {
        s.current
    };
    best.max(NXIN_SENSOR_LAG_OK_NS) - NXIN_SENSOR_LAG_OK_NS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skew_ignores_one_late_batch_but_resets_after_sleep() {
        let mut s = PnSensorSkew::default();
        let mut feed = |ms, lag| pn_hz_sensor_skew_feed(&mut s, ms, lag);
        assert_eq!(feed(0, 20_000_001), 1);
        assert_eq!(feed(499_999_999, -1), 0);
        assert_eq!(feed(500_000_000, 90_000_000), 0);
        assert_eq!(feed(1_000_000_000, 100_000_000), 70_000_000);
        assert_eq!(feed(2_000_000_000, 5_000_000_000), 4_980_000_000);
        assert_eq!(feed(2_000_000_001, i64::MIN), 0);
    }

    const STEP: f32 = 1.0 / 250.0;
    const FLAT: Vec3 = [0.0, 0.0, -1.0];
    const STILL: Vec3 = [0.0; 3];

    fn run(m: &mut PnMotion, map: &PnMotionMap, acc: Vec3, rot: Vec3, secs: f32, gain: f32) {
        for _ in 0..(secs / STEP).round() as u32 {
            m.update(map, acc, rot, STEP, gain);
        }
    }

    #[track_caller]
    fn near(got: f32, want: f32, by: f32) {
        assert!((got - want).abs() <= by, "{got} is not {want}");
    }

    #[test]
    fn a_frame_map_names_each_axis_once() {
        let map = |s: &str| PnMotionMap::parse(s.as_bytes());
        assert_eq!(map(""), Some(PnMotionMap::IDENTITY));
        assert_eq!(map(" x , +Y,z "), Some(PnMotionMap::IDENTITY));
        let turned = map("x,-z,y").unwrap();
        assert_eq!(
            (turned.src, turned.sign, turned.det),
            ([0, 2, 1], [1.0, -1.0, 1.0], 1.0)
        );
        assert_eq!(map("y,x,z").unwrap().det, -1.0, "a swap is a mirror");
        assert_eq!(map("-x,y,z").unwrap().det, -1.0, "so is one sign");
        assert_eq!(map("y,z,x").unwrap().det, 1.0);
        for bad in [
            "x,y", "x,x,z", "x,y,z,", "x,y,z,x", "- x,y,z", "x y z", "xx,y,z", " ",
        ] {
            assert_eq!(map(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_malformed_map_is_the_identity() {
        let mut map = PnMotionMap {
            det: 7.0,
            ..PnMotionMap::IDENTITY
        };
        // SAFETY: a C string or null, and a valid map.
        unsafe {
            assert!(!pn_hz_motion_map(c"z,z,z".as_ptr(), &mut map));
            assert_eq!(map, PnMotionMap::IDENTITY);
            assert!(pn_hz_motion_map(std::ptr::null(), &mut map));
        }
        assert_eq!(map, PnMotionMap::IDENTITY);
    }

    #[test]
    fn the_dead_zone_has_no_step_at_its_edge() {
        assert_eq!(shape([0.004, -0.003, 0.002], 2.0, 0.0087), STILL);
        assert_eq!(shape(STILL, 1.0, 0.0), STILL);
        near(shape([0.0, 0.0, 1.0087], 1.0, 0.0087)[2], 1.0, 1e-5);
        near(shape([0.0, 0.0, 1.0], 2.5, 0.0)[2], 2.5, 1e-5);
    }

    #[test]
    fn the_first_sample_puts_gravity_down_in_every_pose() {
        for axis in 0..3 {
            for sign in [-1.0, 1.0] {
                let mut acc = STILL;
                acc[axis] = sign;
                let mut m = PnMotion::START;
                m.update(&PnMotionMap::IDENTITY, acc, STILL, 0.0, 0.5);
                near(m.to_world[2][axis] * sign, -1.0, 1e-5);
            }
        }
        let mut m = PnMotion::START;
        m.update(&PnMotionMap::IDENTITY, [0.0, 0.0, 2.0], STILL, 0.0, 0.5);
        assert_eq!((m.to_world, m.primed), (LEVEL, true), "not gravity alone");
    }

    #[test]
    fn the_gyro_turns_the_orientation() {
        let mut m = PnMotion::START;
        run(
            &mut m,
            &PnMotionMap::IDENTITY,
            FLAT,
            [0.0, 0.0, PI / 2.0],
            1.0,
            0.5,
        );
        near(m.gyro[2], 0.25, 1e-4);
        near(m.angle[2], 0.25, 0.01);
        let (mut acc, mut gyro, mut angle, mut dir) = (STILL, STILL, STILL, [0.0; 9]);
        // SAFETY: a valid state, 3 values three times and 9 values.
        unsafe {
            pn_hz_motion_fill(
                &m,
                acc.as_mut_ptr(),
                gyro.as_mut_ptr(),
                angle.as_mut_ptr(),
                dir.as_mut_ptr(),
            )
        };
        assert_eq!((acc, gyro, angle), (m.acc, m.gyro, m.angle));
        near(dir[0], 0.0, 0.02);
        near(dir[1], 1.0, 0.02);
    }

    #[test]
    fn a_gap_turns_nothing() {
        let mut m = PnMotion::START;
        m.update(&PnMotionMap::IDENTITY, FLAT, STILL, 0.0, 0.5);
        let before = m;
        for dt in [0.0, -1.0, 0.3] {
            m.update(&PnMotionMap::IDENTITY, FLAT, [1.0, 2.0, 3.0], dt, 0.5);
            assert_eq!((m.to_world, m.angle), (before.to_world, before.angle));
        }
        near(m.gyro[2], 3.0 / (2.0 * PI), 1e-6);
    }

    #[test]
    fn gravity_pulls_the_tilt_but_a_moving_hand_does_not() {
        let (sin, cos) = (PI / 9.0).sin_cos();
        let mut m = PnMotion::START;
        run(&mut m, &PnMotionMap::IDENTITY, FLAT, STILL, 0.1, 0.5);
        let mut moved = m;
        run(
            &mut m,
            &PnMotionMap::IDENTITY,
            [sin, 0.0, -cos],
            STILL,
            20.0,
            0.5,
        );
        near(-m.to_world[2][0], sin, 0.03);
        run(
            &mut moved,
            &PnMotionMap::IDENTITY,
            [0.0, -0.7, -0.9],
            STILL,
            5.0,
            0.5,
        );
        near(moved.to_world[2][1], 0.0, 0.01);
    }

    #[test]
    fn a_mapped_source_reads_as_the_switch_does() {
        let mut map = PnMotionMap::parse(b"x,-z,y").unwrap();
        let mut m = PnMotion::START;
        run(
            &mut m,
            &map,
            [0.0, -1.0, 0.0],
            [0.0, PI / 2.0, 0.0],
            1.0,
            0.5,
        );
        near(m.acc[2], -1.0, 1e-4);
        near(m.gyro[2], 0.25, 1e-4);
        near(m.to_world[1][0], 1.0, 0.02);
        map = PnMotionMap {
            acc_sign: -1.0,
            ..PnMotionMap::IDENTITY
        };
        m = PnMotion::START;
        run(&mut m, &map, [0.0, 0.0, 1.0], STILL, 0.2, 0.5);
        assert_eq!(m.acc, FLAT);
        near(m.to_world[2][2], 1.0, 1e-4);
    }

    #[test]
    fn a_long_spin_stays_a_rotation() {
        let mut m = PnMotion::START;
        for i in 0..25_000 {
            let rot = [0.7 * (i as f32 * 0.01).sin(), 1.3, -0.4];
            m.update(&PnMotionMap::IDENTITY, FLAT, rot, STEP, 0.5);
        }
        let axes = transposed(&m.to_world);
        near(dot(axes[0], axes[1]), 0.0, 1e-4);
        near(length(axes[0]), 1.0, 1e-4);
    }
}
