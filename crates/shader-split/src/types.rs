// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Core Switch/NVN shader constants, hashing, validation, and BTCDBTCD record formatting.
// Algorithms and binary layouts refactored from Peanuts Native's
// packer/shader_split.py (davdxpx, igawa6).

use std::io::Write;

use sha2::{Digest, Sha256};

use crate::error::SplitError;

/// NVN control section magic (`0x98761234` LE).
pub const CTL_MAGIC: [u8; 4] = [0x34, 0x12, 0x76, 0x98];
/// NVN graphics code area magic (`0x12345678` LE).
pub const GFX_MAGIC: [u8; 4] = [0x78, 0x56, 0x34, 0x12];
/// NVN compute code area magic (`0x12345679` LE).
pub const CS_MAGIC: [u8; 4] = [0x79, 0x56, 0x34, 0x12];
/// GLSLC / DKSH compiler output magic (`0x19866891` LE).
pub const GLSLC_MAGIC: [u8; 4] = [0x91, 0x68, 0x86, 0x19];
/// Khronos SPIR-V binary magic (`0x07230203` LE).
pub const SPIRV_MAGIC: [u8; 4] = [0x03, 0x02, 0x23, 0x07];

/// BNSH container magic (`"BNSH\0\0\0\0"`).
pub const BNSH_MAGIC: [u8; 8] = *b"BNSH\0\0\0\0";
/// BNSH grsc block magic (`"grsc"`).
pub const GRSC_MAGIC: [u8; 4] = *b"grsc";
/// agl BAHS shader archive magic (`"BAHS"`).
pub const BAHS_MAGIC: [u8; 4] = *b"BAHS";
/// Package record separator (`"BTCDBTCD"`).
pub const BTCDBTCD_MAGIC: [u8; 8] = *b"BTCDBTCD";

/// Fixed 56-byte (`0x38`) empty package record for `DM_SPLIT_SELECTED` unkept entries.
pub const EMPTY_RECORD: [u8; 0x38] = [
    b'B', b'T', b'C', b'D', b'B', b'T', b'C', b'D', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0,
];

/// NVN2 control section prefix length hashed into keys (`0x48` bytes).
pub const NVN2_KEY_CTL: usize = 0x48;

/// Canonical Switch/NVN shader stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShaderStage {
    Vs,
    Hs,
    Ds,
    Gs,
    Ps,
    Cs,
    Ts,
    Ms,
}

impl ShaderStage {
    /// Short 2-char stage tag used in package filenames (`vs_other.bin`).
    pub fn short(self) -> &'static str {
        match self {
            Self::Vs => "vs",
            Self::Hs => "hs",
            Self::Ds => "ds",
            Self::Gs => "gs",
            Self::Ps => "ps",
            Self::Cs => "cs",
            Self::Ts => "ts",
            Self::Ms => "ms",
        }
    }

    /// Long stage name used in `shader_map.tsv` column 3 (`STAGE_NAME`).
    pub fn long_name(self) -> &'static str {
        match self {
            Self::Vs => "vertex",
            Self::Hs => "hull",
            Self::Ds => "domain",
            Self::Gs => "geometry",
            Self::Ps => "pixel",
            Self::Cs => "compute",
            Self::Ts => "task",
            Self::Ms => "mesh",
        }
    }

    /// Parses either short (`"vs"`) or long (`"vertex"`) stage name.
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "vs" | "vertex" => Some(Self::Vs),
            "hs" | "hull" => Some(Self::Hs),
            "ds" | "domain" => Some(Self::Ds),
            "gs" | "geometry" => Some(Self::Gs),
            "ps" | "pixel" => Some(Self::Ps),
            "cs" | "compute" => Some(Self::Cs),
            "ts" | "task" => Some(Self::Ts),
            "ms" | "mesh" => Some(Self::Ms),
            _ => None,
        }
    }
}

/// Six standard NVN BNSH stage slots in order.
pub const BNSH_STAGES: [ShaderStage; 6] = [
    ShaderStage::Vs,
    ShaderStage::Hs,
    ShaderStage::Ds,
    ShaderStage::Gs,
    ShaderStage::Ps,
    ShaderStage::Cs,
];

#[inline]
pub(crate) fn u32_le(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
pub(crate) fn u64_le(d: &[u8], off: usize) -> Option<u64> {
    d.get(off..off + 8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

/// Returns true if `ctl` is an NVN2 (Switch 2, version `0xc9`) control section.
#[inline]
pub fn nvn2_ctl(ctl: &[u8]) -> bool {
    ctl.len() >= NVN2_KEY_CTL && ctl[0..4] == CTL_MAGIC && ctl[4..8] == [0xc9, 0, 0, 0]
}

/// Number of control bytes included in the shader key hash (`ctl_len` in `shader_split.py`).
pub fn ctl_len(ctl: &[u8]) -> usize {
    if nvn2_ctl(ctl) {
        return NVN2_KEY_CTL;
    }
    let n = u32_le(ctl, 0x20).unwrap_or(0) as usize;
    if (0x760..0x880).contains(&n) {
        n
    } else {
        0x880
    }
}

/// Control section slice masked with `key_skip` (or `+0x30` zeroed for NVN2) matching `key_ctl`.
pub fn key_ctl(ctl: &[u8], key_skip: (usize, usize)) -> Vec<u8> {
    let take = ctl_len(ctl).min(ctl.len());
    let mut c = ctl[..take].to_vec();
    if nvn2_ctl(ctl) {
        if c.len() >= 0x34 {
            c[0x30..0x34].fill(0);
        }
        return c;
    }
    let (off, len) = key_skip;
    if len > 0 && off.checked_add(len).is_some_and(|end| end <= c.len()) {
        c[off..off + len].fill(0);
    }
    c
}

/// Computes the 16-hex-char `dm_ctl_sha16` shader key (`sha256(key_ctl + code)[:16]`).
pub fn skey(ctl: &[u8], code: &[u8], key_skip: (usize, usize)) -> String {
    let mut hasher = Sha256::new();
    hasher.update(key_ctl(ctl, key_skip));
    hasher.update(code);
    let digest = hasher.finalize();
    hex::encode(&digest[..8])
}

/// Computes the full comparison signature (`shader_sig` in `shader_split.py`) for duplicate checking.
pub fn shader_sig(ctl: &[u8], code: &[u8], key_skip: (usize, usize)) -> [u8; 32] {
    let mut c = Vec::new();
    if nvn2_ctl(ctl) {
        c.push(b'N');
        c.extend_from_slice(&key_ctl(ctl, key_skip));
    } else {
        let mut n = u32_le(ctl, 0x20).map(|v| v as usize).unwrap_or(ctl.len());
        if !(0x760..=ctl.len()).contains(&n) {
            n = ctl.len();
        }
        c.push(b'C');
        let (off, len) = key_skip;
        if len > 0 && off.checked_add(len).is_some_and(|end| end <= n) {
            c.extend_from_slice(&ctl[..off]);
            c.extend_from_slice(&ctl[off + len..n]);
        } else {
            c.extend_from_slice(&ctl[..n]);
        }
    }

    let mut hasher = Sha256::new();
    hasher.update((code.len() as u64).to_le_bytes());
    hasher.update((c.len() as u64).to_le_bytes());
    hasher.update(code);
    hasher.update(&c);
    hasher.finalize().into()
}

/// Reads graphics stage from SPH word 0 at `+0x30` (`sph_stage` in `shader_split.py`).
pub fn sph_stage(code: &[u8]) -> Option<ShaderStage> {
    let w = u32_le(code, 0x30)?;
    let st = (w >> 10) & 0xf;
    if st == 0 && (w & 0x1f) == 1 {
        return Some(ShaderStage::Vs);
    }
    match st {
        1 => Some(ShaderStage::Vs),
        2 => Some(ShaderStage::Hs),
        3 => Some(ShaderStage::Ds),
        4 => Some(ShaderStage::Gs),
        5 => Some(ShaderStage::Ps),
        _ => None,
    }
}

/// Reads NVN2 stage from control `+0x56` (`5=cs, 6=ts, 7=ms`), falling back to SPH.
pub fn nvn2_stage(ctl: &[u8], code: &[u8]) -> Option<ShaderStage> {
    if let Some(&b) = ctl.get(0x56) {
        match b {
            5 => return Some(ShaderStage::Cs),
            6 => return Some(ShaderStage::Ts),
            7 => return Some(ShaderStage::Ms),
            _ => {}
        }
    }
    if code.len() < 4 {
        return None;
    }
    let mut padded = [0u8; 0x34];
    padded[0x30..0x34].copy_from_slice(&code[0..4]);
    sph_stage(&padded)
}

/// Determines a GLSLC output's stage (`glslc_stage` in `shader_split.py`).
pub fn glslc_stage(ctl: &[u8], code: &[u8]) -> Option<ShaderStage> {
    if nvn2_ctl(ctl) {
        return nvn2_stage(ctl, code);
    }
    let has_magic = code.starts_with(&CS_MAGIC) || code.starts_with(&GFX_MAGIC);
    let headerless_cs = !has_magic
        && ctl.len() >= 0x754
        && u32_le(ctl, 0x748).unwrap_or(0) != 0
        && u32_le(ctl, 0x74c).unwrap_or(0) != 0
        && u32_le(ctl, 0x750).unwrap_or(0) != 0;
    if code.starts_with(&CS_MAGIC) || headerless_cs {
        Some(ShaderStage::Cs)
    } else if code.starts_with(&GFX_MAGIC) && code.len() >= 0x34 {
        sph_stage(code)
    } else {
        None
    }
}

/// Verifies control section & code area consistency (`check` in `shader_split.py`).
pub fn check_shader(stage: ShaderStage, ctl: &[u8], code: &[u8]) -> Option<&'static str> {
    if !ctl.starts_with(&CTL_MAGIC) || ctl.len() < 0x24 || ctl.len() < ctl_len(ctl) {
        return Some("bad control section");
    }
    if nvn2_ctl(ctl) {
        return if u32_le(ctl, 0x44) == Some(code.len() as u32) {
            None
        } else {
            Some("control +0x44 does not match the code area length")
        };
    }
    if (stage == ShaderStage::Cs
        && (code.starts_with(&CS_MAGIC) || code.starts_with(&GFX_MAGIC))
        && !code.starts_with(&CS_MAGIC))
        || (stage != ShaderStage::Cs && !code.starts_with(&GFX_MAGIC))
    {
        return Some("code area header magic does not match the stage");
    }
    if u32_le(ctl, 0x704) != Some(code.len() as u32) {
        return Some("control +0x704 does not match the code area length");
    }
    None
}

/// Serializes one `BTCDBTCD` package record into a `Vec<u8>`.
pub fn package_record(ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let mut rec = Vec::with_capacity(0x38 + code.len() + ctl.len());
    rec.extend_from_slice(&EMPTY_RECORD);
    rec[0x28..0x2c].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
    rec[0x2c..0x30].copy_from_slice(&(code.len() as u32).to_le_bytes());
    rec.extend_from_slice(code);
    rec.extend_from_slice(ctl);
    rec
}

/// Streams one `BTCDBTCD` package record directly to `writer` without assembling it in RAM.
pub fn write_package_record<W: Write>(
    writer: &mut W,
    ctl: &[u8],
    code: &[u8],
) -> Result<(), SplitError> {
    let mut hdr = EMPTY_RECORD;
    hdr[0x28..0x2c].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
    hdr[0x2c..0x30].copy_from_slice(&(code.len() as u32).to_le_bytes());
    writer.write_all(&hdr)?;
    writer.write_all(code)?;
    writer.write_all(ctl)?;
    Ok(())
}

/// Checks if a serialized record would split ambiguously at `CTL_MAGIC` or `BTCDBTCD`.
pub fn record_problem(ctl: &[u8], code: &[u8]) -> Option<&'static str> {
    let rec = package_record(ctl, code);
    let ctl_pos = rec.windows(4).position(|w| w == CTL_MAGIC);
    if ctl_pos != Some(0x38 + code.len()) {
        return Some("the control magic appears in the code area, dmsh_build would split the record wrongly");
    }
    let btcd_count = rec
        .windows(8)
        .filter(|w| *w == BTCDBTCD_MAGIC)
        .count();
    if btcd_count != 1 {
        return Some("the record separator appears inside the record");
    }
    None
}

/// Extracts generic attribute input mask (32 slots) from graphics SPH (`ps_inputs`).
pub fn ps_inputs(code: &[u8]) -> u32 {
    if code.len() < 0x30 + 4 * 14 {
        return 0;
    }
    let mut mask = 0u32;
    for i in 0..32usize {
        let w = u32_le(code, 0x30 + 4 * (6 + (i >> 2))).unwrap_or(0);
        if ((w >> ((i & 3) * 8)) & 0xff) != 0 {
            mask |= 1u32 << i;
        }
    }
    mask
}
