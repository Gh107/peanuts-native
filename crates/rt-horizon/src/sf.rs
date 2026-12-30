// SPDX-License-Identifier: GPL-3.0-only
// The layout is based on igawa6's C implementation in engine/host/hle.h.
//! One request to a service the host answers itself (`sf_req` in `engine/host/hle.h`), as `hle_sf.c` hands it to the service.

use std::ffi::{CStr, c_char};

/// The command of a [`PnSfRequest`] that is none: the object or the session ended, and there is nothing to answer.
pub const PN_SF_CLOSE: u32 = 0xffff_ffff;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnSfBuffer {
    pub addr: u64,
    pub size: u64,
}

/// The guest's memory is the host's, so its addresses are used as they are.
#[repr(C)]
pub struct PnSfRequest {
    /// The session: its name, its slot, and whether it is a domain.
    pub name: *const c_char,
    pub slot: i32,
    pub domain: i32,
    /// 0 for a plain session, the object's ID in a domain.
    pub obj: u32,
    pub cmd: u32,
    /// The raw arguments after the CMIF header.
    pub r#in: *const u8,
    pub nin: usize,
    /// The buffers of each descriptor kind (A in, B out, X in pointer, C out receive list), and how many there are.
    pub a: [PnSfBuffer; 4],
    pub b: [PnSfBuffer; 4],
    pub x: [PnSfBuffer; 4],
    pub c: [PnSfBuffer; 4],
    pub na: i32,
    pub nb: i32,
    pub nx: i32,
    pub nc: i32,
    /// The handles copied to the service.
    pub copy_in: [u32; 8],
    pub ncopy_in: i32,
    /// The answer: the raw output, a handle copied to the client, and a new object, which is a session of the host's (`move`)
    /// or in a domain the ID the service chose (`child`).
    pub out: [u8; 0x100],
    pub nout: usize,
    pub copy: u32,
    pub r#move: u32,
    pub child: u32,
}

/// A service: answers one request with a Horizon result.
pub type PnSfServe = unsafe extern "C" fn(q: *mut PnSfRequest) -> u32;

/// Offline Bluetooth, as used when Scarlet and Violet 4.0.0 initialize BLE.
/// The host allocates the handles. Only IBtmCore event acquisition sets the success word.
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub enum PnBluetoothReply {
    Empty,
    Event,
    CoreEvent,
    CoreSession,
    CoreObject,
    Refused,
}

// Command layouts checked against nx2android v0.4.0's hle_sf.c and its Scarlet bring-up.
fn bluetooth(name: &[u8], domain: bool, object: u32, cmd: u32) -> PnBluetoothReply {
    use PnBluetoothReply::*;
    match name {
        b"bt" => {
            if cmd == 9 {
                Event
            } else {
                Refused
            }
        }
        b"btm:u" if !domain || object == 1 => match (cmd, domain) {
            (0, true) => CoreObject,
            (0, false) => CoreSession,
            _ => Refused,
        },
        b"btm:u" if object != 2 => Refused,
        b"btm:core" | b"btm:u" => match cmd {
            0 | 17 | 21 | 26 | 33 => CoreEvent,
            1..=10 | 20 | 25 | 27..=32 | 36 | 37 => Empty,
            _ => Refused,
        },
        // Other registered services without a handler already answer with zeroed data.
        _ => Empty,
    }
}

/// # Safety
/// The session name must be a live NUL-terminated string for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_sf_bluetooth(
    name: *const c_char,
    domain: i32,
    object: u32,
    cmd: u32,
) -> PnBluetoothReply {
    // SAFETY: the host stores a terminated name in each live session.
    bluetooth(
        unsafe { CStr::from_ptr(name) }.to_bytes(),
        domain != 0,
        object,
        cmd,
    )
}

/// A camera service session on a console without a camera attached.
/// The host creates the copied event and logs the first unknown command.
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct PnCameraReply {
    pub result: u32,
    pub event: bool,
    pub unknown: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_sf_camera(cmd: u32) -> PnCameraReply {
    let (result, event, unknown) = match cmd {
        3 | 4 => (0, false, false), // Initialize and Finalize
        21 => (0, true, false),
        29 => (0x7c4, false, false), // QueryDeviceConnection
        _ => (0x7c4, false, true),
    };
    PnCameraReply {
        result,
        event,
        unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::{PnBluetoothReply::*, PnCameraReply, bluetooth, pn_hz_sf_camera};

    #[test]
    fn camera_support_is_distinct_from_a_connected_device() {
        for (cmd, result, event, unknown) in [
            (3, 0, false, false),
            (4, 0, false, false),
            (21, 0, true, false),
            (29, 0x7c4, false, false),
            (5, 0x7c4, false, true),
        ] {
            assert_eq!(
                pn_hz_sf_camera(cmd),
                PnCameraReply {
                    result,
                    event,
                    unknown
                }
            );
        }
    }

    #[test]
    fn get_core_distinguishes_sessions_and_domain_objects() {
        assert_eq!(bluetooth(b"btm:u", false, 2, 0), CoreSession);
        assert_eq!(bluetooth(b"btm:u", true, 1, 0), CoreObject);
        assert_eq!(bluetooth(b"btm:u", true, 1, 1), Refused);
        assert_eq!(bluetooth(b"btm:u", true, 3, 0), Refused);
        assert_eq!(bluetooth(b"bt", false, 0, 9), Event);
        assert_eq!(bluetooth(b"bt", false, 0, 0), Refused);
        assert_eq!(bluetooth(b"olsc:u", false, 0, 9), Empty);
    }

    #[test]
    fn both_core_paths_acquire_events_and_report_no_devices() {
        for cmd in 0..=38 {
            let expected = match cmd {
                0 | 17 | 21 | 26 | 33 => CoreEvent,
                1..=10 | 20 | 25 | 27..=32 | 36 | 37 => Empty,
                _ => Refused,
            };
            assert_eq!(bluetooth(b"btm:u", true, 2, cmd), expected);
            assert_eq!(bluetooth(b"btm:core", false, 0, cmd), expected);
        }
        assert_eq!(bluetooth(b"btm:core", false, 0, 0x10000), Refused);
    }
}
