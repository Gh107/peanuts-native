// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a `Lossless.dll` holds. Steam's default branch carries LSFG 4 and LSFG 3.1 as Direct3D programs (DXBC), its
//! branch `lsfg-vk` carries LSFG 3.1 alone, as SPIR-V. The file is read as data and never loaded.

use crate::dxbc::is_compute;
use crate::lossless_pe::{
    PN_LSFG_NATIVE_FP16_OFFSET, PnPeStatus, collect_rcdata, is_valid_spirv_bytes,
    required_shader_ids,
};
use sha2::{Digest, Sha256};

/// The 32 programs of LSFG 4 are the `RCDATA` resources 401 to 432.
pub const PN_LSFG4_FIRST: u32 = 401;
pub const PN_LSFG4_PROGRAMS: usize = 32;
/// The one set of programs this code knows the order and the bindings of: SHA-256 over each program's length (32 bits,
/// little endian) and bytes, by rising ID. Lossless Scaling 3.3.
const LSFG4_KNOWN: [u8; 32] = [
    0x35, 0x14, 0xa3, 0xdb, 0x9a, 0xf6, 0xe1, 0x82, 0x75, 0x76, 0x0f, 0xe1, 0x50, 0x42, 0x3f, 0x19,
    0x09, 0x13, 0x78, 0x24, 0x45, 0xcc, 0x13, 0xe6, 0xcb, 0xba, 0x94, 0x98, 0xde, 0x35, 0x98, 0x05,
];

/// How a DLL holds the programs of LSFG 3.1's performance mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lsfg31 {
    None,
    Spirv,
    Dxbc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lsfg4 {
    None,
    Known,
    /// All 32 programs are there, but not the ones this code knows.
    OtherVersion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DllContents {
    pub lsfg31: Lsfg31,
    pub lsfg4: Lsfg4,
}

impl DllContents {
    /// For the player and the log.
    pub fn summary(self) -> &'static str {
        match (self.lsfg4, self.lsfg31 != Lsfg31::None) {
            (Lsfg4::Known, true) => "this DLL holds LSFG 4 and LSFG 3.1",
            (Lsfg4::Known, false) => "this DLL holds LSFG 4",
            (Lsfg4::OtherVersion, true) => {
                "this DLL holds LSFG 3.1 and a version of LSFG 4 this build does not know yet"
            }
            (Lsfg4::OtherVersion, false) => {
                "this DLL holds a version of LSFG 4 this build does not know yet"
            }
            (Lsfg4::None, true) => {
                "this DLL holds LSFG 3.1 only (for LSFG 4 select Lossless Scaling's default branch in Steam)"
            }
            (Lsfg4::None, false) => "this DLL holds no frame generation this build can use",
        }
    }
}

type Resources<'a> = [(u32, &'a [u8])];

pub(crate) fn resource<'a>(all: &Resources<'a>, id: u32) -> Option<&'a [u8]> {
    all.iter().find(|r| r.0 == id).map(|r| r.1)
}

pub(crate) fn lsfg31(all: &Resources) -> Lsfg31 {
    let each = |offset, valid: fn(&[u8]) -> bool| {
        required_shader_ids()
            .iter()
            .all(|id| resource(all, id + offset).is_some_and(valid))
    };
    if each(PN_LSFG_NATIVE_FP16_OFFSET, is_valid_spirv_bytes) {
        Lsfg31::Spirv
    } else if each(0, is_compute) {
        Lsfg31::Dxbc
    } else {
        Lsfg31::None
    }
}

/// The programs by rising ID, None when one is missing or no compute shader.
fn lsfg4_programs<'a>(all: &Resources<'a>) -> Option<Vec<&'a [u8]>> {
    (PN_LSFG4_FIRST..)
        .take(PN_LSFG4_PROGRAMS)
        .map(|id| resource(all, id).filter(|p| is_compute(p)))
        .collect()
}

fn known(programs: &[&[u8]]) -> bool {
    let mut hash = Sha256::new();
    for p in programs {
        hash.update((p.len() as u32).to_le_bytes());
        hash.update(p);
    }
    hash.finalize()[..] == LSFG4_KNOWN
}

/// What the DLL `data` holds, or why it cannot be read.
pub fn inspect_dll(data: &[u8]) -> Result<DllContents, PnPeStatus> {
    let all = collect_rcdata(data)?;
    Ok(DllContents {
        lsfg31: lsfg31(&all),
        lsfg4: match lsfg4_programs(&all) {
            Some(p) if known(&p) => Lsfg4::Known,
            Some(_) => Lsfg4::OtherVersion,
            None => Lsfg4::None,
        },
    })
}

/// The 32 programs of LSFG 4 by rising ID ([`PN_LSFG4_FIRST`] first), or why this DLL cannot give them.
pub fn read_lsfg4(data: &[u8]) -> Result<Vec<&[u8]>, PnPeStatus> {
    let all = collect_rcdata(data)?;
    match lsfg4_programs(&all) {
        Some(p) if known(&p) => Ok(p),
        Some(_) => Err(PnPeStatus::OtherLsfg4),
        None if lsfg31(&all) != Lsfg31::None => Err(PnPeStatus::OnlyLsfg31),
        None => Err(PnPeStatus::MissingShaders),
    }
}
