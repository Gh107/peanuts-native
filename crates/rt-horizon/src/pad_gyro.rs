// SPDX-License-Identifier: GPL-3.0-only
//! A controller's own motion sensors (Android's `InputDevice.getSensorManager`: a DualSense's gyroscope and accelerometer) on
//! their way to the six-axis sensor (`crates/rt-horizon/src/host_os/launcher/devices.rs`, [`crate::motion`]).
//!
//! In: the acceleration in m/s² as the specific force (+9.81 on the axis that points up at rest, Android's convention) and the
//! rotation rate in rad/s, in the controller's own frame. Out: the acceleration in G as gravity's direction ((0, 0, -1) for a
//! controller that lies flat and face up) and the rate without its rest offset.
//!
//! The rest offset: a gyroscope reads a small constant rate while still. The kernel driver applies the factory calibration, and
//! what is left drifts with the temperature. While the controller is still, the mean rate over [`HOLD_NS`] becomes the offset, and
//! each later one moves it half way. So a controller on a table stays calm, and one in the hand is not trimmed: a hand's tremor
//! stays over [`STILL_RATE`], and one sample over it starts the wait again.

/// 1 G in m/s².
const G: f32 = 9.80665;
/// The most a still controller turns, without its offset, in rad/s (3.4 degrees a second).
const STILL_RATE: f32 = 0.06;
/// The most its acceleration is off 1 G, in G.
const STILL_G: f32 = 0.06;
/// How long it is still before the mean rate is the offset.
const HOLD_NS: u64 = 400_000_000;
/// The samples that takes at least (the sensors run at 200 Hz or so).
const MIN_SAMPLES: u32 = 20;
/// Samples further apart than this start the wait again.
const GAP_NS: u64 = 100_000_000;

/// The rest offset of one controller's gyroscope, zeroed for a new controller.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnPadGyro {
    /// The offset, in rad/s.
    pub offset: [f32; 3],
    /// An offset was found.
    pub found: bool,
    /// The samples of the wait so far; 0 when there is none.
    pub samples: u32,
    /// Their rates added up, as the sensor gave them.
    pub sum: [f64; 3],
    /// When the wait began.
    pub since: u64,
    /// The last sample, 0 before the first.
    pub last: u64,
}

impl PnPadGyro {
    /// One sample at `now` (ns, any steady clock): the acceleration in G and the rate without the offset.
    pub fn sample(&mut self, acc: [f32; 3], gyro: [f32; 3], now: u64) -> ([f32; 3], [f32; 3]) {
        let length = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let acc_g = acc.map(|a| -a / G);
        let rate = self.without_offset(gyro);
        // a comparison with a NaN is false: such a sample is not still
        let still = length(rate) < STILL_RATE && (length(acc_g) - 1.0).abs() < STILL_G;
        // a clock that went back is a gap too
        if !still || (self.last != 0 && now.wrapping_sub(self.last) > GAP_NS) {
            self.wait_again();
        }
        self.last = now;
        if !still {
            return (acc_g, rate);
        }
        if self.samples == 0 {
            self.since = now;
        }
        for (sum, rate) in self.sum.iter_mut().zip(gyro) {
            *sum += f64::from(rate);
        }
        self.samples += 1;
        if self.samples < MIN_SAMPLES || now.wrapping_sub(self.since) < HOLD_NS {
            return (acc_g, rate);
        }
        for (offset, sum) in self.offset.iter_mut().zip(self.sum) {
            let mean = (sum / f64::from(self.samples)) as f32;
            *offset = if self.found {
                *offset + 0.5 * (mean - *offset)
            } else {
                mean
            };
        }
        self.found = true;
        self.wait_again();
        (acc_g, self.without_offset(gyro)) // this sample too
    }

    fn without_offset(&self, gyro: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| gyro[i] - self.offset[i])
    }

    fn wait_again(&mut self) {
        self.samples = 0;
        self.sum = [0.0; 3];
    }
}

/// One sample of a controller's sensors: `acc` in m/s² and `gyro` in rad/s, at `now` (ns, any steady clock). Gives the
/// acceleration in G and the rate without the rest offset, which it follows in `pad`.
///
/// # Safety
///
/// `pad` must be valid and used by nothing else during the call, `acc` and `gyro` must each point to 3 values, and `acc_g` and
/// `rate` must each be valid for writes of 3.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_pad_gyro_sample(
    pad: *mut PnPadGyro,
    acc: *const f32,
    gyro: *const f32,
    now: u64,
    acc_g: *mut f32,
    rate: *mut f32,
) {
    // SAFETY: the caller's contract above; [f32; 3] is aligned as f32 is.
    unsafe {
        let (g, w) = (*pad).sample(
            acc.cast::<[f32; 3]>().read(),
            gyro.cast::<[f32; 3]>().read(),
            now,
        );
        acc_g.cast::<[f32; 3]>().write(g);
        rate.cast::<[f32; 3]>().write(w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: [f32; 3] = [0.0, 0.0, 9.80665];
    const OFFSET: [f32; 3] = [0.012, -0.020, 0.008];
    const STEP: u64 = 5_000_000;

    /// A controller, its clock and the last rate it gave.
    #[derive(Default)]
    struct Pad(PnPadGyro, u64, [f32; 3]);

    impl Pad {
        fn run(&mut self, acc: [f32; 3], gyro: [f32; 3], samples: u32) {
            for _ in 0..samples {
                self.1 += STEP;
                self.2 = self.0.sample(acc, gyro, self.1).1;
            }
        }
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    #[test]
    fn a_flat_controller_feels_gravity_down() {
        let mut pad = PnPadGyro::default();
        assert!(near(pad.sample(FLAT, [0.0; 3], 1).0, [0.0, 0.0, -1.0]));
        assert!(near(
            pad.sample([9.80665, 0.0, 0.0], [0.0; 3], 2).0,
            [-1.0, 0.0, 0.0]
        ));
    }

    #[test]
    fn the_offset_is_found_at_rest_and_kept_in_a_turn() {
        let mut pad = Pad::default();
        pad.run(FLAT, OFFSET, 80); // the 81st is 400 ms after the first
        assert!(!pad.0.found && near(pad.2, OFFSET));
        pad.run(FLAT, OFFSET, 1);
        assert!(
            pad.0.found && near(pad.0.offset, OFFSET) && near(pad.2, [0.0; 3]),
            "this sample too"
        );
        pad.run(FLAT, [0.0, 1.5, 0.0], 200);
        assert!(near(pad.0.offset, OFFSET) && near(pad.2, [-0.012, 1.52, -0.008]));
    }

    #[test]
    fn a_later_offset_moves_it_half_way() {
        let mut pad = Pad::default();
        pad.run(FLAT, [0.01, 0.0, 0.0], 81);
        pad.run(FLAT, [0.03, 0.0, 0.0], 81);
        assert!(near(pad.0.offset, [0.02, 0.0, 0.0]));
    }

    #[test]
    fn no_offset_from_a_controller_that_is_not_still() {
        let tremor = |pad: &mut Pad, acc, rate: [f32; 3]| {
            for i in 0..400 {
                pad.run(acc, if i % 2 == 0 { rate } else { rate.map(|r| -r) }, 1);
            }
        };
        for (acc, rate, why) in [
            (FLAT, [0.0, 0.1, 0.0], "a hand's tremor"),
            ([0.0, 0.0, 20.0], OFFSET, "not 1 G"),
            ([0.0; 3], OFFSET, "falling"),
            (FLAT, [f32::NAN, 0.0, 0.0], "no number"),
            ([f32::INFINITY, 0.0, 0.0], OFFSET, "too much"),
        ] {
            let mut pad = Pad::default();
            tremor(&mut pad, acc, rate);
            assert!(!pad.0.found && pad.0.samples == 0, "{why}");
        }
    }

    #[test]
    fn a_gap_or_too_few_samples_start_the_wait_again() {
        let mut pad = Pad::default();
        pad.run(FLAT, OFFSET, 60);
        pad.1 += GAP_NS;
        pad.run(FLAT, OFFSET, 60);
        assert!(!pad.0.found && pad.0.samples == 60, "a gap");
        pad.1 -= 20 * STEP;
        pad.run(FLAT, OFFSET, 1);
        assert_eq!(pad.0.samples, 1, "a clock that went back");

        let mut slow = PnPadGyro::default();
        for i in 1..20 {
            slow.sample(FLAT, OFFSET, i * GAP_NS);
        }
        assert!(!slow.found, "1.8 s, but 19 samples");
        slow.sample(FLAT, OFFSET, 20 * GAP_NS);
        assert!(slow.found);
    }
}
