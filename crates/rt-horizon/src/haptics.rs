// SPDX-License-Identifier: GPL-3.0-only
//! Persistent nn::hid motor state and phone output mapping, from engine/host/hle_haptics.c.
//! A batch publishes at most one snapshot per player, in player order. The sink
//! enqueues it under the lock so a route change cannot overtake an older update.

use crate::pads::PN_PAD_PLAYERS;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnVibration {
    pub amplitude_low: f32,
    pub frequency_low: f32,
    pub amplitude_high: f32,
    pub frequency_high: f32,
}

const IDLE: PnVibration = PnVibration {
    amplitude_low: 0.0,
    frequency_low: 160.0,
    amplitude_high: 0.0,
    frequency_high: 320.0,
};

fn amplitude(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn frequency(x: f32, fallback: f32) -> f32 {
    if x.is_finite() && x > 0.0 {
        x.clamp(40.0, 1250.0)
    } else {
        fallback
    }
}

impl PnVibration {
    fn sanitized(self) -> Self {
        Self {
            amplitude_low: amplitude(self.amplitude_low),
            frequency_low: frequency(self.frequency_low, IDLE.frequency_low),
            amplitude_high: amplitude(self.amplitude_high),
            frequency_high: frequency(self.frequency_high, IDLE.frequency_high),
        }
    }
}

#[repr(C)]
pub struct PnVibrationUpdate {
    pub player: i32,
    pub motor: i32,
    pub value: PnVibration,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnHapticState {
    pub player: i32,
    pub epoch: u64,
    pub motor: [PnVibration; 2],
}

#[repr(C)]
pub struct PnHapticLevel {
    pub intensity: f32,
    pub sharpness: f32,
}

type Sink = extern "C" fn(PnHapticState);

struct Haptics {
    states: [PnHapticState; PN_PAD_PLAYERS],
    output: Option<Sink>,
    available: u32,
    suspended: u32,
    enabled: bool,
}

fn lock() -> MutexGuard<'static, Haptics> {
    static STATE: Mutex<Haptics> = Mutex::new(Haptics {
        states: [PnHapticState {
            player: 0,
            epoch: 0,
            motor: [IDLE; 2],
        }; PN_PAD_PLAYERS],
        output: None,
        available: 0,
        suspended: 0,
        enabled: false,
    });
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Haptics {
    fn clear(&mut self, p: usize) {
        let Some(state) = self.states.get_mut(p) else {
            return;
        };
        state.player = p as i32;
        state.epoch = state.epoch.wrapping_add(1);
        state.motor = [IDLE; 2];
        if let Some(output) = self.output {
            output(*state);
        }
    }

    fn clear_all(&mut self) {
        for p in 0..PN_PAD_PLAYERS {
            self.clear(p);
        }
    }

    fn routed(&self, p: usize) -> bool {
        p < PN_PAD_PLAYERS && self.available & (1 << p) != 0
    }

    fn send(&mut self, updates: &[PnVibrationUpdate]) {
        let Some(output) = self.output else { return };
        if !self.enabled || self.suspended != 0 {
            return;
        }
        let mut changed = 0u32;
        for u in updates {
            let p = u.player as usize;
            if !self.routed(p) {
                continue;
            }
            let Some(motor) = self.states[p].motor.get_mut(u.motor as usize) else {
                continue;
            };
            let value = u.value.sanitized();
            if *motor != value {
                *motor = value;
                changed |= 1 << p;
            }
        }
        for (p, state) in self.states.iter().enumerate() {
            if changed & (1 << p) != 0 {
                output(*state);
            }
        }
    }
}

/// Installs the output sink (NULL: none) and starts every player at rest. The sink gets each snapshot in order, on the
/// sending thread and under the state lock: no hardware calls there. A changed epoch invalidates all older queued snapshots.
///
/// # Safety
/// The sink must remain callable until replaced. It must only enqueue or copy
/// the snapshot and never reenter the haptics API.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_haptics_init(sink: Option<extern "C" fn(PnHapticState)>, on: i32) {
    let mut h = lock();
    h.output = sink;
    h.enabled = on != 0;
    h.available = 0;
    h.suspended = 0;
    h.clear_all();
}

/// Whether a player has an output. Clears its old state even when availability stays the same.
#[unsafe(no_mangle)]
pub extern "C" fn dm_haptics_route(player: i32, on: i32) {
    let p = player as usize;
    if p >= PN_PAD_PLAYERS {
        return;
    }
    let mut h = lock();
    if on != 0 {
        h.available |= 1 << p;
    } else {
        h.available &= !(1 << p);
    }
    h.clear(p);
}

/// Engine reset: the player's motors stop and need a fresh game signal.
#[unsafe(no_mangle)]
pub extern "C" fn dm_haptics_clear(player: i32) {
    lock().clear(player as usize);
}

/// Changes whenever the player's state is cleared; 0 for no player.
#[unsafe(no_mangle)]
pub extern "C" fn dm_haptics_epoch(player: i32) -> u64 {
    lock().states.get(player as usize).map_or(0, |s| s.epoch)
}

/// An output sink is installed and rumble is on, whether or not a controller has connected yet.
#[unsafe(no_mangle)]
pub extern "C" fn dm_haptics_enabled() -> i32 {
    let h = lock();
    i32::from(h.enabled && h.output.is_some())
}

/// The players with an output (bit p: player p + 1); none while rumble is off or no sink is installed.
#[unsafe(no_mangle)]
pub extern "C" fn dm_haptics_available() -> u32 {
    let h = lock();
    if h.enabled && h.output.is_some() {
        h.available
    } else {
        0
    }
}

/// Holds every motor still while any reason (`DM_HAPTICS_*` bits) is on. A change clears every player.
#[unsafe(no_mangle)]
pub extern "C" fn dm_haptics_suspend(reason: u32, on: i32) {
    let mut h = lock();
    let before = h.suspended;
    if on != 0 {
        h.suspended |= reason;
    } else {
        h.suspended &= !reason;
    }
    if before != h.suspended {
        h.clear_all();
    }
}

/// One atomic batch: the sink gets at most one snapshot a player. A motor it does not name keeps its value.
///
/// # Safety
/// A non-null updates pointer must cover count readable updates for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_haptics_send(updates: *const PnVibrationUpdate, count: i32) {
    if updates.is_null() || count <= 0 {
        return;
    }
    // SAFETY: caller supplies the batch.
    lock().send(unsafe { std::slice::from_raw_parts(updates, count as usize) });
}

/// The value a motor holds; at rest for one without an output, or while suspended or off.
#[unsafe(no_mangle)]
pub extern "C" fn dm_haptics_actual(player: i32, motor: i32) -> PnVibration {
    let h = lock();
    let p = player as usize;
    if h.enabled && h.suspended == 0 && h.routed(p) {
        h.states[p]
            .motor
            .get(motor as usize)
            .copied()
            .unwrap_or(IDLE)
    } else {
        IDLE
    }
}

/// Mix motor power and its weighted log frequency for phone output: about Core Haptics' intensity and sharpness, for one motor or several.
///
/// # Safety
/// A non-null values pointer must cover count readable vibrations for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_haptics_level(
    values: *const PnVibration,
    count: i32,
    gain: f32,
) -> PnHapticLevel {
    let mut power = 0.0f32;
    let mut weighted = 0.0;
    if !values.is_null() && count > 0 {
        // SAFETY: caller supplies the motor values.
        for value in unsafe { std::slice::from_raw_parts(values, count as usize) } {
            let v = value.sanitized();
            let lo = v.amplitude_low * v.amplitude_low;
            let hi = v.amplitude_high * v.amplitude_high;
            power += lo + hi;
            weighted += lo * (v.frequency_low / 40.0).ln() + hi * (v.frequency_high / 40.0).ln();
        }
    }
    let gain = if gain.is_finite() && gain > 0.0 {
        gain
    } else {
        0.0
    };
    PnHapticLevel {
        intensity: (power.sqrt() * gain).min(1.0),
        sharpness: if power > 0.0 {
            (weighted / (power * (1250.0f32 / 40.0).ln())).min(1.0)
        } else {
            0.0
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    #[test]
    fn batches_persist_until_a_route_or_suspend_change() {
        static CALLS: AtomicU32 = AtomicU32::new(0);
        extern "C" fn record(_: PnHapticState) {
            CALLS.fetch_add(1, Relaxed);
        }
        // SAFETY: the sink is static and never reenters. Each batch covers its count.
        unsafe {
            dm_haptics_init(Some(record), 1);
            dm_haptics_route(1, 1);
            assert_eq!(dm_haptics_enabled(), 1);
            assert_eq!(dm_haptics_available(), 2);
            let epoch = dm_haptics_epoch(1);
            dm_haptics_clear(1);
            assert_ne!(dm_haptics_epoch(1), epoch);
            let epoch = dm_haptics_epoch(1);
            let updates = [0, 1, -1, 2].map(|motor| PnVibrationUpdate {
                player: 1,
                motor,
                value: PnVibration {
                    amplitude_low: f32::NAN,
                    frequency_low: f32::INFINITY,
                    amplitude_high: 2.0,
                    frequency_high: -1.0,
                },
            });
            CALLS.store(0, Relaxed);
            dm_haptics_send(updates.as_ptr(), 4);
            dm_haptics_send(updates.as_ptr(), 4);
            assert_eq!(CALLS.load(Relaxed), 1);
            for motor in 0..2 {
                assert_eq!(
                    dm_haptics_actual(1, motor),
                    PnVibration {
                        amplitude_high: 1.0,
                        ..IDLE
                    }
                );
            }
            CALLS.store(0, Relaxed);
            for none in [-1, PN_PAD_PLAYERS as i32, i32::MIN, i32::MAX] {
                dm_haptics_route(none, 1);
                dm_haptics_clear(none);
                let update = PnVibrationUpdate {
                    player: none,
                    motor: 0,
                    value: PnVibration {
                        amplitude_low: 1.0,
                        ..IDLE
                    },
                };
                dm_haptics_send(&update, 1);
                assert_eq!(dm_haptics_epoch(none), 0);
                assert_eq!(dm_haptics_actual(none, 0), IDLE);
            }
            assert_eq!((CALLS.load(Relaxed), dm_haptics_available()), (0, 2));
            assert_eq!(dm_haptics_epoch(1), epoch, "no player, nobody's state");
            dm_haptics_route(1, 1);
            assert_ne!(dm_haptics_epoch(1), epoch);
            assert_eq!(dm_haptics_actual(1, 0), IDLE);
            dm_haptics_suspend(1, 1);
            dm_haptics_suspend(2, 1);
            dm_haptics_suspend(1, 0);
            dm_haptics_send(updates.as_ptr(), 4);
            dm_haptics_suspend(2, 0);
            assert_eq!(dm_haptics_actual(1, 1), IDLE);
            dm_haptics_init(None, 0);
            assert_eq!(dm_haptics_enabled(), 0);
            assert_eq!(dm_haptics_available(), 0);
        }
    }

    #[test]
    fn mix_uses_power_and_log_frequency() {
        let values = [1.0, 2000.0].map(|frequency_low| PnVibration {
            amplitude_low: 0.5,
            frequency_low,
            ..IDLE
        });
        // SAFETY: both motors are readable.
        unsafe {
            let mix = dm_haptics_level(values.as_ptr(), 2, 1.0);
            assert_eq!(mix.intensity, 0.5f32.sqrt());
            assert_eq!(mix.sharpness, 0.5);
            assert_eq!(
                dm_haptics_level(values.as_ptr(), 2, f32::NAN).intensity,
                0.0
            );
        }
    }
}
