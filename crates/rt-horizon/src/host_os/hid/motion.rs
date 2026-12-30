// SPDX-License-Identifier: GPL-3.0-only
//! The six-axis sensor (accelerometer and gyroscope) of the connected controllers: one each, two in handheld mode. At rest the controller lies flat; while
//! player 1's is shaken it moves side to side. Samples are 5 ms apart on the guest clock, as the sensor's 200 Hz, and numbered by time, so that a
//! history read gives the samples at those times. Super Mario Odyssey reads all 16 entries whatever count comes back (main+0x93fd84), takes the newest
//! one's acceleration for its swing detection (main+0x626244) and its angular velocity, angle and direction (main+0x5d72d4).
//!
//! [`crate::motion::live`] has each source's orientation, times and samples, [`crate::motion_sample`] what a state holds.

use super::super::offline::nothing;
use super::super::takeovers;
use super::pad::{PADS, polled, shake};
use super::{SeqCst, Text, guest_ns, log, now_ns, pad_on, style_of};
use crate::motion::live::{
    PnMotionRead, PnMotionSource, pn_hz_motion_clear, pn_hz_motion_push, pn_hz_motion_rest,
    pn_hz_motion_states,
};
use crate::motion::{PnMotion, PnMotionMap, pn_hz_motion_map, pn_hz_motion_start};
use crate::motion_sample::PnSixAxisState;
use crate::sensor_handles::pn_hz_six_axis_handles;
use rt_config::env_store;
use std::ffi::c_int;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32};

struct Switches {
    off: bool,
    /// A controller's axes in the Switch's frame.
    map: PnMotionMap,
    log: bool,
    /// Whether the phone's own sensors count: 0 never, 1 always, -1 when no controller has any.
    phone: i32,
}
/// What the phone's rotation rates are multiplied by, the bits of a float.
static SENSITIVITY: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

fn switches() -> &'static Switches {
    static READ: OnceLock<Switches> = OnceLock::new();
    READ.get_or_init(|| {
        let asked = env_store::motion();
        let mut map = std::mem::MaybeUninit::uninit();
        let axes = asked.axes.map_or(std::ptr::null(), |axes| axes.as_ptr());
        // SAFETY: a C string or null, and room for the map, which it always writes.
        let mut map = unsafe {
            if !pn_hz_motion_map(axes, map.as_mut_ptr()) {
                log(format_args!(
                    "[hid] DM_MOTION_AXES='{}' is not like \"x,-z,y\": using x,y,z",
                    Text(axes)
                ));
            }
            map.assume_init()
        };
        if asked.acceleration_turned {
            map.acc_sign = -1.0;
        }
        if let Some(sensitivity) = asked.sensitivity {
            SENSITIVITY.store(sensitivity.to_bits(), SeqCst);
        }
        Switches {
            off: asked.off,
            map,
            log: asked.log,
            phone: asked.phone,
        }
    })
}

/// `time`: the sample's own on the host's clock, 0 for now.
///
/// # Safety
/// Three floats each.
unsafe fn publish(
    player: c_int,
    acc: *const f32,
    rot: *const f32,
    source: PnMotionSource,
    time: u64,
) {
    let switches = switches();
    if switches.off {
        return;
    }
    let sensitivity = f32::from_bits(SENSITIVITY.load(SeqCst));
    let mut m = pn_hz_motion_start();
    let told: *mut PnMotion = if switches.log { &mut m } else { null_mut() };
    // SAFETY: the caller's contract.
    let tell = unsafe {
        pn_hz_motion_push(
            player,
            source,
            now_ns(),
            time,
            acc,
            rot,
            &switches.map,
            sensitivity,
            told,
        )
    };
    if tell {
        let ([ax, ay, az], [gx, gy, gz]) = (m.acc, m.gyro);
        log(format_args!(
            "[hid] motion player 1 ({}): acc {ax:+.2} {ay:+.2} {az:+.2} G, gyro {gx:+.3} {gy:+.3} {gz:+.3} rev/s (flat and still should read acc 0 0 -1)",
            match source {
                PnMotionSource::Phone => "phone",
                PnMotionSource::Hid => "controller HID",
                PnMotionSource::Controller => "controller",
            }
        ));
    }
}

/// From the in-game panel, over the switch's value.
#[unsafe(no_mangle)]
pub extern "C" fn dm_motion_sens(factor: f32) {
    switches();
    if factor > 0.0 {
        SENSITIVITY.store(factor.to_bits(), SeqCst);
    }
}

/// A controller's motion: acceleration in G as gravity's direction ((0, 0, -1) face up), rotation rate in rad/s. While samples keep coming the player's
/// sensor follows the controller; [`dm_motion_clear`] stops it.
///
/// # Safety
/// Three floats each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_motion_set(player: c_int, acc: *const f32, rot: *const f32) {
    // SAFETY: the caller's contract.
    unsafe { publish(player, acc, rot, PnMotionSource::Controller, 0) }
}

/// The phone's own sensors, in the Switch's frame: `DM_MOTION_AXES` does not apply. With each sample's own time, samples that arrive together keep theirs.
///
/// # Safety
/// Three floats each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_motion_set_switch_at(
    player: c_int,
    acc: *const f32,
    rot: *const f32,
    time: u64,
) {
    // SAFETY: the caller's contract.
    unsafe { publish(player, acc, rot, PnMotionSource::Phone, time) }
}

/// The controller's motion ends; another fresh source can take over.
#[unsafe(no_mangle)]
pub extern "C" fn dm_motion_clear(player: c_int) {
    if let Some(pad) = usize::try_from(player).ok().and_then(|p| PADS.get(p)) {
        pn_hz_motion_clear(player, PnMotionSource::Controller);
        pad.used.store(0, SeqCst); // another controller's from now on
    }
}

fn look(handle: u32) -> PnMotionRead {
    let (shake_start, shake_end) = shake();
    PnMotionRead {
        pad: pad_on(handle >> 8 & 0xff),
        phone_mode: switches().phone,
        used: std::array::from_fn(|p| PADS[p].used.load(SeqCst)),
        now_ns: now_ns(),
        guest_ns: guest_ns(),
        shake_start,
        shake_end,
    }
}

/// # Safety
/// Room for `n` states.
unsafe fn samples(out: *mut PnSixAxisState, n: c_int, handle: u32) -> c_int {
    if n <= 0 {
        return 0;
    }
    polled(0);
    let read = look(handle);
    // SAFETY: the caller's contract.
    unsafe { pn_hz_motion_states(&read, handle, out, n) }
}

unsafe extern "C" fn handles(out: *mut u32, n: c_int, id: *const u32, styles: u32) -> c_int {
    // SAFETY: the game's.
    unsafe { pn_hz_six_axis_handles(out, n, *id, styles, style_of(*id)) }
}
unsafe extern "C" fn states(out: *mut PnSixAxisState, n: c_int, handle: *const u32) -> c_int {
    // once, for a report about motion
    static SAID: AtomicBool = AtomicBool::new(false);
    if n > 0 && !SAID.swap(true, SeqCst) {
        let several = n != 1;
        log(format_args!(
            "hid: the game reads {n} six-axis state{} at a time{}",
            if several { "s" } else { "" },
            if several {
                " (each the sample of its time)"
            } else {
                ""
            }
        ));
    }
    // SAFETY: the game's.
    unsafe { samples(out, n, *handle) }
}
unsafe extern "C" fn state(out: *mut PnSixAxisState, handle: *const u32) {
    // SAFETY: the game's.
    unsafe { samples(out, 1, *handle) };
}
unsafe extern "C" fn at_rest(handle: *const u32) -> u32 {
    // SAFETY: the game's.
    let read = look(unsafe { *handle });
    // SAFETY: the read above.
    unsafe { pn_hz_motion_rest(&read) }.into()
}

extern "C" fn zero() -> u32 {
    0
}
extern "C" fn standard() -> c_int {
    1
}
unsafe extern "C" fn no_parameters(a: *mut f32, b: *mut f32) {
    // SAFETY: the game's.
    unsafe {
        a.write(0.0);
        b.write(0.0);
    }
}

// Always sampling, fusion off.
takeovers! { pn_hle_hid_motion_force:
    c"_ZN2nn3hid23GetSixAxisSensorHandlesEPNS0_19SixAxisSensorHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE" => handles, c"six-axis sensor handles: two for handheld / dual Joy-Cons, one otherwise";
    c"_ZN2nn3hid18StartSixAxisSensorERKNS0_19SixAxisSensorHandleE" => nothing, c"six-axis sensor; always sampling on the host";
    c"_ZN2nn3hid22GetSixAxisSensorStatesEPNS0_18SixAxisSensorStateEiRKNS0_19SixAxisSensorHandleE" => states, c"six-axis sensor states: every requested entry, newest first";
    c"_ZN2nn3hid17StopSixAxisSensorERKNS0_19SixAxisSensorHandleE" => nothing, c"six-axis sensor; always sampling on the host";
    c"_ZN2nn3hid21GetSixAxisSensorStateEPNS0_18SixAxisSensorStateERKNS0_19SixAxisSensorHandleE" => state, c"six-axis sensor current state";
    c"_ZN2nn3hid21IsSixAxisSensorAtRestERKNS0_19SixAxisSensorHandleE" => at_rest, c"six-axis sensor at rest: yes unless player 1's is shaking or a live controller is turning";
    c"_ZN2nn3hid20FinalizeSensorFusionEv" => nothing, c"end of sensor fusion (SDK 22): the host keeps no IMU state to disable";
    c"_ZN2nn3hid25EnableSixAxisSensorFusionERKNS0_19SixAxisSensorHandleEb" => nothing, c"six-axis sensor fusion; ignored by the host";
    c"_ZN2nn3hid28IsSixAxisSensorFusionEnabledERKNS0_19SixAxisSensorHandleE" => zero, c"six-axis sensor fusion: off";
    c"_ZN2nn3hid25GetGyroscopeZeroDriftModeERKNS0_19SixAxisSensorHandleE" => standard, c"gyroscope zero-drift mode: standard";
    c"_ZN2nn3hid25SetGyroscopeZeroDriftModeERKNS0_19SixAxisSensorHandleERKNS0_22GyroscopeZeroDriftModeE" => nothing, c"gyroscope zero-drift mode; ignored by the host";
    c"_ZN2nn3hid32GetSixAxisSensorFusionParametersEPfS1_RKNS0_19SixAxisSensorHandleE" => no_parameters, c"six-axis sensor fusion parameters: 0";
    c"_ZN2nn3hid32SetSixAxisSensorFusionParametersERKNS0_19SixAxisSensorHandleEff" => nothing, c"six-axis sensor fusion parameters; ignored by the host";
    c"_ZN2nn3hid34ResetSixAxisSensorFusionParametersERKNS0_19SixAxisSensorHandleE" => nothing, c"six-axis sensor fusion parameters; ignored by the host";
    c"_ZN2nn3hid41IsFirmwareUpdateAvailableForSixAxisSensorERKNS0_19SixAxisSensorHandleE" => zero, c"six-axis sensor firmware update: none";
}
