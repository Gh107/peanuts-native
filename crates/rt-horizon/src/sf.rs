// SPDX-License-Identifier: GPL-3.0-only
// The layout is based on igawa6's C implementation in engine/host/hle.h.
//! One request to a service the host answers itself (`sf_req` in `engine/host/hle.h`), as `hle_sf.c` hands it to the service.

use std::ffi::c_char;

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
