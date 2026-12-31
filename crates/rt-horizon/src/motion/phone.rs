// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/motion_fusion.h and engine/host/android/input_map.c.
//! The phone's own sensors. Android's frame has x to the right of the natural (portrait) screen, y to its top and z out of it.

use super::Vec3;

const G: f32 = 9.80665;

/// A phone held like a Switch in handheld, or mounted in a controller, is the console: x to the right of the picture, y to its top, z toward the player.
/// `rotation`: Surface.ROTATION_0 to 3. Proper rotations only, so that the same map serves acceleration and rotation rate.
fn in_switch_frame(rotation: i32, [x, y, z]: Vec3) -> Vec3 {
    match rotation & 3 {
        1 => [-y, x, z], // the phone's top to the left
        3 => [y, -x, z], // to the right
        2 => [-x, -y, z],
        _ => [x, y, z],
    }
}

/// The specific force in m/s² (+9.81 on z lying face up) as gravity's direction in G.
pub fn gravity(acceleration: Vec3) -> Vec3 {
    acceleration.map(|a| -a / G)
}

/// One sample as `dm_motion_set_switch_at` takes it: gravity's direction in G and the rotation rate in rad/s.
pub fn sample(rotation: i32, acceleration: Vec3, rate: Vec3) -> (Vec3, Vec3) {
    let acceleration = in_switch_frame(rotation, gravity(acceleration));
    (acceleration, in_switch_frame(rotation, rate))
}

/// Shaking the phone. Gravity followed by a slow low-pass (about 0.8 s): a sample whose acceleration beyond it exceeds the threshold is a hit, and shaking lasts until 120
/// ms after the last hit.
pub struct Shake {
    gravity: Vec3,
    /// In G.
    threshold: f32,
    last: Option<u64>,
    hit: Option<u64>,
}

impl Shake {
    pub fn new(threshold: f32) -> Self {
        Self {
            gravity: [0.0; 3],
            threshold,
            last: None,
            hit: None,
        }
    }

    /// Whether it is shaking after a sample of [`gravity`] at a time in ns.
    pub fn feed(&mut self, sample: Vec3, now: u64) -> bool {
        let last = *self.last.get_or_insert_with(|| {
            self.gravity = sample;
            now
        });
        let dt = (now.wrapping_sub(last) as f64 / 1e9) as f32;
        self.last = Some(now);
        let share = if dt > 0.0 { (dt / 0.8).min(1.0) } else { 0.0 };
        let beyond: Vec3 = std::array::from_fn(|i| sample[i] - self.gravity[i]);
        for (g, beyond) in self.gravity.iter_mut().zip(beyond) {
            *g += beyond * share;
        }
        let [x, y, z] = beyond;
        if (x * x + y * y + z * z).sqrt() > self.threshold {
            self.hit = Some(now);
        }
        self.hit
            .is_some_and(|hit| now.wrapping_sub(hit) < 120_000_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_face_up_reads_gravity_down_in_every_rotation() {
        for rotation in 0..4 {
            let (acc, _) = sample(rotation, [0.0, 0.0, G], [0.0; 3]);
            assert_eq!(acc.map(|a| a + 0.0), [0.0, 0.0, -1.0]);
        }
        let turn = |rotation| sample(rotation, [0.0; 3], [1.0, 2.0, 3.0]).1;
        assert_eq!(turn(0), [1.0, 2.0, 3.0]);
        assert_eq!(turn(1), [-2.0, 1.0, 3.0]);
        assert_eq!(turn(2), [-1.0, -2.0, 3.0]);
        assert_eq!(turn(3), [2.0, -1.0, 3.0]);
    }

    #[test]
    fn a_jolt_is_a_shake_for_120_ms() {
        let mut shake = Shake::new(1.5);
        let ms = |ms: u64| 1_000_000_000 + ms * 1_000_000;
        assert!(!shake.feed([0.0, 0.0, -1.0], ms(0)));
        assert!(shake.feed([2.0, 0.0, -1.0], ms(10)));
        assert!(shake.feed([0.0, 0.0, -1.0], ms(120)));
        assert!(!shake.feed([0.0, 0.0, -1.0], ms(131)));
    }
}
