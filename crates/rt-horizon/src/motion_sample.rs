// SPDX-License-Identifier: GPL-3.0-only
//! Build one 200 Hz six-axis sample from live motion or a stationary controller.
use crate::motion::{PnMotion, pn_hz_motion_fill};
use std::f64::consts::TAU;
/// The time between two samples: the sensor's 200 Hz.
pub const PN_SIX_AXIS_PERIOD_NS: i64 = 5_000_000;
/// How often a shaken controller goes from side to side in a second.
pub const PN_SIX_AXIS_SHAKE_HZ: f64 = 6.0;
/// A shake's acceleration in G and its yaw in revolutions/s, at their most.
const SHAKE_G: f64 = 3.0;
const SHAKE_REV: f64 = 1.5;
/// nn::hid::SixAxisSensorState: acceleration in G, angular velocity in revolutions/s, angle in revolutions, and the
/// controller's three axes in the world.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnSixAxisState {
    pub delta_ns: i64,
    pub sampling: i64,
    pub acc: [f32; 3],
    pub gyro: [f32; 3],
    pub angle: [f32; 3],
    pub dir: [f32; 9],
    pub attributes: u32,
    pub _pad: u32,
}
const _: () = assert!(size_of::<PnSixAxisState>() == 0x60);
pub(crate) fn state(tick: i64, motion: Option<&PnMotion>, shake_ns: i64) -> PnSixAxisState {
    let mut s = PnSixAxisState {
        delta_ns: PN_SIX_AXIS_PERIOD_NS,
        sampling: tick,
        attributes: 1,
        ..Default::default()
    };
    let shake = (shake_ns >= 0).then(|| TAU * PN_SIX_AXIS_SHAKE_HZ * shake_ns as f64 / 1e9);
    if let Some(motion) = motion {
        // SAFETY: a valid motion, and the fields are arrays of the sizes it writes.
        unsafe {
            pn_hz_motion_fill(
                motion,
                s.acc.as_mut_ptr(),
                s.gyro.as_mut_ptr(),
                s.angle.as_mut_ptr(),
                s.dir.as_mut_ptr(),
            );
        }
        if let Some(phase) = shake {
            s.acc[0] += (SHAKE_G * phase.sin()) as f32;
        }
        return s;
    }
    s.acc[2] = -1.0;
    let mut yaw = 0.0;
    if let Some(phase) = shake {
        s.acc[0] = (SHAKE_G * phase.sin()) as f32;
        s.gyro[2] = (SHAKE_REV * phase.sin()) as f32;
        yaw = SHAKE_REV / (TAU * PN_SIX_AXIS_SHAKE_HZ) * (1.0 - phase.cos());
        s.angle[2] = yaw as f32;
    }
    let (sin, cos) = (TAU * yaw).sin_cos();
    (s.dir[0], s.dir[1], s.dir[3], s.dir[4], s.dir[8]) =
        (cos as f32, sin as f32, -sin as f32, cos as f32, 1.0);
    s
}

/// The state of a connected sensor at a 5 ms tick. Without a live motion the controller lies flat: gravity (0, 0, -1), no
/// rotation. `shake_ns` is the time since a shake began, below 0 for none: it moves from side to side, in cycles that end
/// where they began.
///
/// # Safety
///
/// `out` must be valid for a write, and `motion` null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_six_axis_state(
    out: *mut PnSixAxisState,
    tick: i64,
    motion: *const PnMotion,
    shake_ns: i64,
) {
    // SAFETY: the caller's contract above.
    unsafe { out.write(state(tick, motion.as_ref(), shake_ns)) }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_controller_lies_flat_and_a_shake_ends_where_it_began() {
        let flat = state(9, None, -1);
        assert_eq!(
            (flat.sampling, flat.delta_ns, flat.attributes),
            (9, PN_SIX_AXIS_PERIOD_NS, 1)
        );
        assert_eq!(
            (flat.acc, flat.gyro, flat.angle),
            ([0.0, 0.0, -1.0], [0.0; 3], [0.0; 3])
        );
        assert_eq!(flat.dir, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
        let cycle = 1e9 / PN_SIX_AXIS_SHAKE_HZ;
        let quarter = state(0, None, (cycle / 4.0) as i64);
        assert!((quarter.acc[0] - 3.0).abs() < 1e-3 && (quarter.gyro[2] - 1.5).abs() < 1e-3);
        assert!(
            quarter.angle[2] > 0.0 && quarter.dir[1] > 0.0 && quarter.dir[3] == -quarter.dir[1]
        );
        let end = state(0, None, cycle as i64);
        assert!(end.acc[0].abs() < 1e-3 && end.angle[2].abs() < 1e-6);
    }

    #[test]
    fn a_live_motion_is_reported_and_a_shake_adds_to_it() {
        let mut motion = crate::motion::pn_hz_motion_start();
        (motion.acc, motion.gyro) = ([0.5, 0.0, -0.8], [0.1, 0.2, 0.3]);
        let s = state(4, Some(&motion), -1);
        assert_eq!((s.acc, s.gyro, s.sampling), (motion.acc, motion.gyro, 4));
        let quarter = state(4, Some(&motion), (1e9 / PN_SIX_AXIS_SHAKE_HZ / 4.0) as i64);
        assert!((quarter.acc[0] - 3.5).abs() < 1e-3);
        assert_eq!(quarter.gyro, motion.gyro);
    }
}
