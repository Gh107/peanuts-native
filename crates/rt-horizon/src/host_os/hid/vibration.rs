// SPDX-License-Identifier: GPL-3.0-only
//! The motors: what a game sends to a vibration handle goes to the controllers of that npad's player ([`crate::haptics`]). A handle is computed from the npad
//! and its style, as libnx hid.c _hidGetVibrationDeviceHandles does ([`crate::pads`]); only the styles this host connects have one.

use super::super::offline::nothing;
use super::super::{lock, takeovers};
use super::{Hex, PLAYERS, log, now_ns, pad_on, style_of};
use crate::haptics::{
    PnVibration, PnVibrationUpdate, dm_haptics_actual, dm_haptics_available, dm_haptics_enabled,
    dm_haptics_send, pn_hz_vibration_batch,
};
use crate::pads::{pn_hz_pad_vib_handles, pn_hz_pad_vib_style};
use rt_config::env_store;
use std::ffi::c_int;
use std::sync::Mutex;

const IDLE: PnVibration = PnVibration {
    amplitude_low: 0.0,
    frequency_low: 160.0,
    amplitude_high: 0.0,
    frequency_high: 320.0,
};

/// The players a handle's motor is of, those with an output.
extern "C" fn targets(handle: u32) -> u32 {
    let style = pn_hz_pad_vib_style(handle);
    let pad = pad_on(handle >> 8 & 0xff);
    if style != 0 && pad.style == style {
        dm_haptics_available() & pad.sources
    } else {
        0
    }
}
unsafe fn has_output(handle: *const u32) -> bool {
    // SAFETY: the game's, or null.
    unsafe { handle.as_ref() }.is_some_and(|handle| targets(*handle) != 0)
}

/// # Safety
/// `n` handles and values, or null.
unsafe fn send(handles: *const u32, values: *const PnVibration, n: c_int) {
    if handles.is_null() || values.is_null() || n <= 0 {
        return;
    }
    const NONE: PnVibrationUpdate = PnVibrationUpdate {
        player: 0,
        motor: 0,
        value: IDLE,
    };
    let mut updates = [NONE; PLAYERS * 2];
    // SAFETY: the caller's contract, and room for two motors a player.
    let batch = unsafe { pn_hz_vibration_batch(handles, values, n, targets, updates.as_mut_ptr()) };
    if env_store::rumble_log() {
        // SAFETY: the caller's contract.
        unsafe {
            let values = std::slice::from_raw_parts(values, n as usize);
            tell(*handles, values, batch.unrouted);
        }
    }
    // SAFETY: that many were made.
    unsafe { dm_haptics_send(updates.as_ptr(), batch.count) };
}

/// The values sent, counted before several for one motor become one, a line a second. Sends can come from several of the game's threads.
#[cold]
fn tell(first: u32, values: &[PnVibration], unrouted: c_int) {
    struct Sent {
        /// The second of the last line.
        second: u64,
        values: u64,
        dropped: u64,
        peak: f32,
    }
    static SENT: Mutex<Sent> = Mutex::new(Sent {
        second: 0,
        values: 0,
        dropped: 0,
        peak: 0.0,
    });
    let mut sent = lock(&SENT);
    sent.values += values.len() as u64;
    sent.dropped += unrouted as u64;
    for value in values {
        let louder = value.amplitude_low.max(value.amplitude_high);
        sent.peak = sent.peak.max(louder);
    }
    let second = now_ns() / 1_000_000_000;
    if second != sent.second {
        log(format_args!(
            "rumble: {} values sent, {} with no output, peak amplitude {:.2}, handle {}",
            sent.values,
            sent.dropped,
            sent.peak,
            Hex(first.into())
        ));
        *sent = Sent {
            second,
            values: 0,
            dropped: 0,
            peak: 0.0,
        };
    }
}

extern "C" fn permitted() -> u32 {
    (dm_haptics_available() != 0).into()
}

/// Games can keep the handles from the start, before the controller's motors have an output (Unicorn Overlord kept an empty answer and sent every value to
/// handle 0). On the console they are computed from npad and style, so that an output is looked for at each send.
unsafe extern "C" fn handles(out: *mut u32, room: c_int, id: *const u32, styles: u32) -> c_int {
    // SAFETY: the game's, or null.
    let id = unsafe { id.as_ref() }.copied();
    let style = id.map_or(0, style_of);
    let have = styles & style;
    let asked = Hex(styles.into());
    if out.is_null() || room <= 0 || have == 0 || dm_haptics_enabled() == 0 {
        if let (true, Some(id)) = (env_store::rumble_log(), id) {
            log(format_args!(
                "rumble: game asked for vibration handles of npad {id} style {asked}: none (connected style {}, rumble {})",
                Hex(style.into()),
                if dm_haptics_enabled() != 0 {
                    "on"
                } else {
                    "off"
                }
            ));
        }
        return 0;
    }
    let id = id.unwrap_or(0);
    // SAFETY: the game's room.
    let count = unsafe { pn_hz_pad_vib_handles(out, room, id, have) };
    if env_store::rumble_log() {
        log(format_args!(
            "rumble: game asked for vibration handles of npad {id} style {asked}: {count}, first {}",
            // SAFETY: there is one.
            Hex(unsafe { *out }.into())
        ));
    }
    count
}

unsafe extern "C" fn initialize(handle: *const u32) {
    // SAFETY: the game's.
    unsafe { send(handle, &IDLE, 1) }
}
unsafe extern "C" fn send_one(handle: *const u32, value: *const PnVibration) {
    // SAFETY: the game's.
    unsafe { send(handle, value, 1) }
}
/// Values queued by the vibration graph (VibrationNode::Update) reach it from the SDK's internal FlushEnqueuedVibrationValues through the PLT, into the
/// hid service's proxy (an abort in sm). Metroid Dread sets handles on its VibrationTargets even when the host reports no devices, so that values get
/// queued; on success the flush clears its count as usual.
unsafe extern "C" fn send_all(handles: *const u32, values: *const PnVibration, n: c_int) -> u32 {
    // SAFETY: the game's.
    unsafe { send(handles, values, n) };
    0
}

/// A linear resonant actuator, left or right.
unsafe extern "C" fn info(out: *mut [u32; 2], handle: *const u32) {
    // SAFETY: the game's.
    unsafe {
        out.write(if has_output(handle) {
            [1, 1 + (*handle >> 16 & 1)]
        } else {
            [0, 0]
        });
    }
}
/// On Horizon a device is mounted when the npad's controller has that style and an actuator on that side: here, when the motor has an output, as [`info`] says.
/// The SDK's own call reaches the hid service (a null read in hid::detail::IsVibrationDeviceMounted; Super Mario Odyssey asks for each handle of a
/// controller).
unsafe extern "C" fn mounted(handle: *const u32) -> u32 {
    // SAFETY: the game's.
    unsafe { has_output(handle) }.into()
}
/// The game's own value as the host took it, before it was adapted to the device.
unsafe extern "C" fn actual(out: *mut PnVibration, handle: *const u32) {
    // SAFETY: the game's.
    unsafe {
        let players = handle.as_ref().map_or(0, |handle| targets(*handle));
        out.write(if players != 0 {
            let motor = (*handle >> 16 & 1) as c_int;
            dm_haptics_actual(players.trailing_zeros() as c_int, motor)
        } else {
            IDLE
        });
    }
}

takeovers! { pn_hle_hid_vibration_force:
    c"_ZN2nn3hid20IsVibrationPermittedEv" => permitted, c"vibration permission: enabled and an output available";
    c"_ZN2nn3hid25GetVibrationDeviceHandlesEPNS0_21VibrationDeviceHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE" => handles, c"vibration devices of the connected controller";
    c"_ZN2nn3hid25InitializeVibrationDeviceERKNS0_21VibrationDeviceHandleE" => initialize, c"vibration: initialize one channel";
    c"_ZN2nn3hid18SendVibrationValueERKNS0_21VibrationDeviceHandleERKNS0_14VibrationValueE" => send_one, c"vibration: update one channel";
    c"_ZN2nn3hid6detail19SendVibrationValuesEPKNS0_21VibrationDeviceHandleEPKNS0_14VibrationValueEi" => send_all, c"vibration batch: update all channels atomically";
    c"_ZN2nn3hid22GetVibrationDeviceInfoEPNS0_19VibrationDeviceInfoERKNS0_21VibrationDeviceHandleE" => info, c"vibration: linear resonant actuator, left or right";
    c"_ZN2nn3hid24IsVibrationDeviceMountedERKNS0_21VibrationDeviceHandleE" => mounted, c"vibration: device mounted when the channel has an output";
    // SDK 22 (Switch 2): The Legend of Zelda: Ocarina of Time calls it when rumble is on; its own aborts in sm (Result 0xe15 at sdk+0x6c8e54)
    c"_ZN2nn3hid29IsOunceVibrationDeviceMountedERKNS0_21VibrationDeviceHandleE" => mounted, c"vibration: Ounce device mounted when the channel has an output";
    // A session lets a game vibrate the controllers although the console's setting is off (a null read in hid::detail::EndPermitVibrationSession; Super Mario
    // Party 1.0.0 ends one at boot). The host keeps to the player's own setting
    c"_ZN2nn3hid27BeginForcedVibrationSessionEv" => nothing, c"forced vibration session; the player's rumble setting stays";
    c"_ZN2nn3hid25EndForcedVibrationSessionEv" => nothing, c"forced vibration session; the player's rumble setting stays";
    c"_ZN2nn3hid23GetActualVibrationValueEPNS0_14VibrationValueERKNS0_21VibrationDeviceHandleE" => actual, c"vibration: last accepted channel value";
}
