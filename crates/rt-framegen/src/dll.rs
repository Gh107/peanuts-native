// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a `Lossless.dll` holds. Steam's default branch carries LSFG 4 and LSFG 3.1 as Direct3D programs (DXBC), its
//! branch `lsfg-vk` carries LSFG 3.1 alone, as SPIR-V. The file is read as data and never loaded.

use crate::dxbc::{ComputeShader, is_compute};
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

/// The same over the 25 programs of LSFG 3.1's performance mode, 255, 256 and 280 to 302, as Direct3D's.
const LSFG31_KNOWN: [u8; 32] = [
    0x9e, 0x1e, 0xa0, 0x80, 0x6a, 0x2f, 0xc0, 0x22, 0x60, 0x07, 0x3a, 0xf9, 0x9d, 0x75, 0x2c, 0xd5,
    0x3d, 0xd7, 0x1a, 0xa6, 0x46, 0xfb, 0x1a, 0x8d, 0xb1, 0xd8, 0xad, 0x27, 0x25, 0x56, 0xe0, 0xad,
];

/// How a DLL holds the programs of LSFG 3.1's performance mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lsfg31 {
    None,
    Spirv,
    Dxbc,
    /// All of them are there as Direct3D's, but not the ones this code knows.
    OtherVersion,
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
        let has31 = matches!(self.lsfg31, Lsfg31::Spirv | Lsfg31::Dxbc);
        match (self.lsfg4, has31) {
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
            (Lsfg4::None, false) if self.lsfg31 == Lsfg31::OtherVersion => {
                "this DLL holds a version of LSFG 3.1 this build does not know yet"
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
    let set = |offset, valid: fn(&[u8]) -> bool| -> Option<Vec<&[u8]>> {
        let of = |id: &u32| resource(all, id + offset).filter(|p| valid(p));
        required_shader_ids().iter().map(of).collect()
    };
    if set(PN_LSFG_NATIVE_FP16_OFFSET, is_valid_spirv_bytes).is_some() {
        return Lsfg31::Spirv;
    }
    match set(0, is_compute) {
        Some(p) if known(&p, &LSFG31_KNOWN) => Lsfg31::Dxbc,
        Some(_) => Lsfg31::OtherVersion,
        None => Lsfg31::None,
    }
}

/// The programs by rising ID, None when one is missing or no compute shader.
fn lsfg4_programs<'a>(all: &Resources<'a>) -> Option<Vec<&'a [u8]>> {
    (PN_LSFG4_FIRST..)
        .take(PN_LSFG4_PROGRAMS)
        .map(|id| resource(all, id).filter(|p| is_compute(p)))
        .collect()
}

fn known(programs: &[&[u8]], sum: &[u8; 32]) -> bool {
    let mut hash = Sha256::new();
    for p in programs {
        hash.update((p.len() as u32).to_le_bytes());
        hash.update(p);
    }
    hash.finalize()[..] == sum[..]
}

/// What the DLL `data` holds, or why it cannot be read.
pub fn inspect_dll(data: &[u8]) -> Result<DllContents, PnPeStatus> {
    let all = collect_rcdata(data)?;
    Ok(DllContents {
        lsfg31: lsfg31(&all),
        lsfg4: match lsfg4_programs(&all) {
            Some(p) if known(&p, &LSFG4_KNOWN) => Lsfg4::Known,
            Some(_) => Lsfg4::OtherVersion,
            None => Lsfg4::None,
        },
    })
}

/// The 32 programs of LSFG 4 by rising ID ([`PN_LSFG4_FIRST`] first), or why this DLL cannot give them.
pub fn read_lsfg4(data: &[u8]) -> Result<Vec<&[u8]>, PnPeStatus> {
    let all = collect_rcdata(data)?;
    match lsfg4_programs(&all) {
        Some(p) if known(&p, &LSFG4_KNOWN) => Ok(p),
        Some(_) => Err(PnPeStatus::OtherLsfg4),
        None if lsfg31(&all) != Lsfg31::None => Err(PnPeStatus::OnlyLsfg31),
        None => Err(PnPeStatus::MissingShaders),
    }
}

/// What LSFG 3.1 asks of the device's compute groups: threads, and bytes of shared memory.
pub const PN_LSFG31_GROUP_THREADS: u32 = 1024;
pub const PN_LSFG31_SHARED_BYTES: u32 = 12288;

/// The constant buffers, samplers, textures and images each program of LSFG 3.1 binds, as `lsfg_chain.c` lays them out.
#[rustfmt::skip]
const LSFG31_BINDINGS: [(u32, [u32; 4]); 25] = [
    (255, [1, 1, 1, 7]), (256, [1, 2, 5, 1]),
    (280, [1, 2, 5, 3]), (281, [1, 2, 6, 1]), (282, [0, 1, 3, 2]), (283, [0, 1, 2, 2]), (284, [0, 1, 2, 2]),
    (285, [1, 2, 4, 1]), (286, [0, 1, 3, 2]), (287, [0, 1, 2, 2]), (288, [0, 1, 2, 2]), (289, [1, 2, 4, 1]),
    (290, [0, 1, 1, 1]), (291, [0, 1, 1, 1]), (292, [0, 1, 1, 2]), (293, [0, 1, 2, 2]),
    (294, [0, 1, 1, 1]), (295, [0, 1, 1, 1]), (296, [0, 1, 1, 1]), (297, [1, 2, 2, 1]),
    (298, [0, 1, 6, 2]), (299, [0, 1, 2, 2]), (300, [0, 1, 2, 2]), (301, [0, 1, 2, 2]), (302, [1, 1, 2, 6]),
];

/// Why the translated program `id` does not fit the chain, None when it does: its bindings are the table's, without
/// gaps, and it asks for no larger a group than the device was asked for.
pub fn lsfg31_misfit(id: u32, s: &ComputeShader) -> Option<String> {
    let wanted = LSFG31_BINDINGS.iter().find(|b| b.0 == id)?.1;
    let mut found = [0; 4];
    for b in &s.bindings {
        let n = &mut found[b.kind as usize];
        if b.register != *n {
            return Some(format!("register {} where {n} was expected", b.register));
        }
        *n += 1;
    }
    if found != wanted {
        return Some(format!("bindings {found:?}, not {wanted:?}"));
    }
    let threads = s.group.iter().fold(1, |n: u32, &g| n.saturating_mul(g));
    (threads > PN_LSFG31_GROUP_THREADS || s.shared > PN_LSFG31_SHARED_BYTES)
        .then(|| format!("{threads} threads and {} bytes of shared memory", s.shared))
}
