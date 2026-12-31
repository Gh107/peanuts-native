// SPDX-License-Identifier: GPL-3.0-only
//! The motors: what a game sends ([`crate::haptics`]) goes to a thread of its own, which calls the launcher.

use super::super::lock;
use super::super::native::{HostThread, name_thread};
use super::{PLAYERS, log};
use crate::haptics::{PnHapticLevel, PnHapticState, dm_haptics_init, dm_haptics_level};
use crate::haptics::{PnVibration, dm_haptics_route};
use rt_config::env_store;
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::{Condvar, Mutex, Once, OnceLock, PoisonError};

/// Called whenever a player's vibration changes: intensity 0 stops it, otherwise up to 1; sharpness 0 to 1, low to high frequency.
pub type PnRumble = Option<
    unsafe extern "C" fn(context: *mut c_void, player: c_int, intensity: f32, sharpness: f32),
>;

struct Motors {
    /// The launcher's, and what it gave to be called with.
    rumble: PnRumble,
    context: *mut c_void,
    /// The players whose motors changed.
    changed: u32,
    motor: [[PnVibration; 2]; PLAYERS],
}
const STILL: PnVibration = PnVibration {
    amplitude_low: 0.0,
    frequency_low: 0.0,
    amplitude_high: 0.0,
    frequency_high: 0.0,
};
// SAFETY: the launcher's pointer goes back to it untouched, on any thread.
unsafe impl Send for Motors {}
static MOTORS: Mutex<Motors> = Mutex::new(Motors {
    rumble: None,
    context: null_mut(),
    changed: 0,
    motor: [[STILL; 2]; PLAYERS],
});
static CHANGED: Condvar = Condvar::new();
/// `DM_RUMBLE_GAIN`.
static GAIN: OnceLock<f32> = OnceLock::new();

/// Under the haptics' lock: copy and wake only.
extern "C" fn changed(state: PnHapticState) {
    let Some(player) = usize::try_from(state.player).ok().filter(|p| *p < PLAYERS) else {
        return;
    };
    let mut motors = lock(&MOTORS);
    motors.motor[player] = state.motor;
    motors.changed |= 1 << player;
    CHANGED.notify_one();
}

extern "C" fn run(_: *mut c_void) -> *mut c_void {
    name_thread(c"dm rumble");
    let gain = GAIN.get().copied().unwrap_or(1.0);
    let mut sent = [(0.0, 0.0); PLAYERS];
    loop {
        let (changed, motor, rumble, context) = {
            let mut motors = lock(&MOTORS);
            while motors.changed == 0 {
                motors = CHANGED.wait(motors).unwrap_or_else(PoisonError::into_inner);
            }
            let changed = std::mem::take(&mut motors.changed);
            (changed, motors.motor, motors.rumble, motors.context)
        };
        for player in (0..PLAYERS).filter(|p| changed >> p & 1 != 0) {
            // SAFETY: two motors.
            let PnHapticLevel {
                intensity,
                sharpness,
            } = unsafe { dm_haptics_level(motor[player].as_ptr(), 2, gain) };
            // the vibrator's amplitude steps: no call for a change it cannot show
            let intensity = (intensity * 255.0).round() / 255.0;
            let sharpness = (sharpness * 32.0).round() / 32.0;
            let (was, was_sharp) = sent[player];
            if intensity == was && (intensity == 0.0 || sharpness == was_sharp) {
                continue;
            }
            sent[player] = (intensity, sharpness);
            if let Some(rumble) = rumble {
                // SAFETY: one of `nxhost_rumble_callback`.
                unsafe { rumble(context, player as c_int, intensity, sharpness) };
            }
        }
    }
}

/// Set before `nxhost_main`.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_rumble_callback(rumble: PnRumble, context: *mut c_void) {
    static STARTED: Once = Once::new();
    {
        let mut motors = lock(&MOTORS);
        (motors.rumble, motors.context) = (rumble, context);
    }
    if rumble.is_none() {
        return;
    }
    STARTED.call_once(|| {
        let (gain, on) = env_store::rumble();
        let _ = GAIN.set(gain);
        if let Some(thread) = HostThread::start(run, null_mut(), 0) {
            thread.detach();
        }
        // SAFETY: the sink copies and wakes only.
        unsafe { dm_haptics_init(Some(changed), on.into()) };
        log(format_args!(
            "input: rumble goes to the launcher's vibrator callback{}",
            if on { "" } else { " (off: DM_RUMBLE=0)" }
        ));
    });
}

/// Whether a player has a vibrator: the phone for player 1, a controller's VibratorManager for the others.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_rumble_route(player: c_int, available: bool) {
    dm_haptics_route(player, available.into());
}
