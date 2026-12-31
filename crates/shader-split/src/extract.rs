// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Switch/NVN shader container extractors (GLSLC/DKSH, BNSH, BAHS, MSHD, NDSR, SPIR-V)
// and bounded streaming archive/directory scanners.
// Algorithms and binary layouts refactored from Peanuts Native's
// packer/shader_split.py (davdxpx, igawa6).

pub mod arh;
pub mod bdt;
pub mod bea;
pub mod cpk;
mod cpck;
pub mod fenrir;
pub mod kpka;
pub mod ktgl;
pub mod monogame;
pub mod mtarc;
mod linkdata;
mod oodle;
mod parallel;
pub mod phyre;
mod raw;
pub mod rgg;
pub mod saber;
pub mod trinity;
pub mod ue3;
mod zip;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use archives::lz4_block::decompress_lz4_block;
use archives::nso::{decompress_nso_image, NSO_MAGIC};
use archives::nup::{NupCodec, NupNode, NupPackage, NupReader, NupSubtree};
use archives::pfs0::Pfs0Reader;
use archives::romfs::RomFsReader;
use archives::sarc::SarcReader;
use archives::uepak::{parse_pak_footer, ShaderCodeArchiveV2Reader, UePakReader};
use archives::unityfs::{
    is_serialized, CommonStringTable, SerializedFile, ShaderAsset, ShaderPassStage,
    TypeTreeCache, TypeValue, UnityFsReader, CLASS_SHADER, UNITYFS_MAGIC,
};
use archives::yaz0::{decompress_slice_with_limit, YAZ0_MAGIC};
use archives::zstd_dec::{decompress_slice_with_limit as zstd_decompress_with_limit, ZSTD_MAGIC};
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;
use sha2::{Digest, Sha256};

use crate::dedup::{pixel_input_cover, ShaderCollector};
use crate::error::SplitError;
use crate::types::{
    check_shader, ctl_len, glslc_stage, nvn2_ctl, nvn2_stage, sph_stage, u32_le, u64_le,
    ShaderStage, BAHS_MAGIC, BNSH_MAGIC, BNSH_STAGES, CS_MAGIC, CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC,
    GRSC_MAGIC, SPIRV_MAGIC,
};

/// Game Freak's GFPAK archive magic (`gfpak_members` in `shader_split.py`).
pub const GFPAK_MAGIC: [u8; 8] = *b"GFLXPACK";
/// The text a YEBIS effect file starts with (`TFXO` in `shader_split.py`).
const TFXO_HEAD: &[u8] = b".tfxo file\0";

/// Game Freak's GFPAK archive (Pokémon: Let's Go, Sword and Shield; `gfpak_members` in `shader_split.py`): `GFLXPACK`, u32 version
/// 0x1000, u32 0, u32 file count, u32 folder count, u64 offset of the file table; 0x18 bytes per file {u16 level, u16 compression, u32
/// length, u32 stored length, u32 0, u64 data offset}, compression 0 stored, 1 zlib, 2 LZ4 (one block), 3 Oodle Kraken (not decoded here:
/// the split falls back to the CPython one, which has the game's decoder). Each entry is scanned as a blob of its own, `<label>#<index>`.
pub fn scan_gfpak(d: &[u8], label: &str, out: &mut ShaderCollector, max_blob_bytes: usize) -> Result<(), SplitError> {
    if d.get(8..12) != Some(&[0, 0x10, 0, 0][..]) {
        return Err(bad(label, format!("GFPAK version {}, not 0x1000", hex::encode(d.get(8..12).unwrap_or(&[])))));
    }
    let n = u32_le(d, 0x10).ok_or_else(|| bad(label, "GFPAK header cut short"))? as usize;
    let files = u64_le(d, 0x18).ok_or_else(|| bad(label, "GFPAK header cut short"))? as usize;
    for i in 0..n {
        let e = files
            .checked_add(0x18 * i)
            .filter(|e| e.checked_add(0x18).is_some_and(|end| end <= d.len()))
            .ok_or_else(|| bad(label, format!("GFPAK file table entry {i} is outside the file")))?;
        let ct = u16::from_le_bytes([d[e + 2], d[e + 3]]);
        let (usz, csz) = (u32_le(d, e + 4).unwrap_or(0) as usize, u32_le(d, e + 8).unwrap_or(0) as usize);
        let off = u64_le(d, e + 0x10).unwrap_or(u64::MAX) as usize;
        let raw = d.get(off.min(d.len())..off.saturating_add(csz).min(d.len())).unwrap_or(&[]);   // a slice past the end is short, as in Python
        let data = match ct {
            0 => raw.to_vec(),
            1 => decompress_to_vec_zlib_with_limit(raw, max_blob_bytes).map_err(|e| bad(format!("{label}#{i}"), format!("zlib: {e:?}")))?,
            2 => decompress_lz4_block(raw, usz, max_blob_bytes).map_err(|e| bad(format!("{label}#{i}"), format!("LZ4: {e}")))?,
            _ => return Err(bad(label, format!("entry {i} has compression {ct}, which this reader does not decode"))),
        };
        if data.len() != usz {
            return Err(bad(format!("{label}#{i}"), format!("{:#x} bytes, the entry says {usz:#x}", data.len())));
        }
        scan_blob_with_limit(&data, &format!("{label}#{i}"), out, max_blob_bytes)?;
    }
    Ok(())
}

/// Whether the zlib stream at the start of `d` inflates to `want` first (`tfxo_streams`: `decompressobj().decompress(d[:4096], len(TFXO))`)
fn zlib_starts_with(d: &[u8], want: &[u8]) -> bool {
    use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
    let mut r = DecompressorOxide::new();
    let mut buf = [0u8; 32];   // the header's bytes are all it needs: a full buffer is HasMoreOutput, not an error
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, _, n) = decompress(&mut r, &d[..d.len().min(4096)], &mut buf, 0, flags);
    (status as i32) >= 0 && n >= want.len() && &buf[..want.len()] == want
}

/// YEBIS effect files linked into a module as zlib streams (Pokémon: Let's Go, Sword; `tfxo_streams` in `shader_split.py`): a stream
/// whose first bytes inflate to the `.tfxo file` header is inflated and its shaders taken (`tfxo_shaders`): each a control section (its
/// own length at +0x20, 0x760 to 0x880) directly followed by its code area, named `<label>@<stream offset>#TFXO@<control offset>`.
pub fn scan_tfxo_streams(d: &[u8], label: &str, out: &mut ShaderCollector, max_blob_bytes: usize) -> Result<(), SplitError> {
    for i in 0..d.len().saturating_sub(1) {
        if d[i] != 0x78 || !matches!(d[i + 1], 0x01 | 0x5e | 0x9c | 0xda) || !zlib_starts_with(&d[i..], TFXO_HEAD) {
            continue;
        }
        let x = decompress_to_vec_zlib_with_limit(&d[i..], max_blob_bytes).map_err(|e| bad(format!("{label}@{i:#x}"), format!("zlib: {e:?}")))?;
        let lab = format!("{label}@{i:#x}");
        let mut a = 0usize;
        while let Some(p) = x[a..].windows(4).position(|w| w == CTL_MAGIC) {
            let at = a + p;
            a = at + 4;   // re.finditer: the next match starts after this one
            if at + 0x24 > x.len() {
                continue;
            }
            let n = u32_le(&x, at + 0x20).unwrap_or(0) as usize;
            if !(0x760..=0x880).contains(&n) {
                continue;
            }
            let ctl = x.get(at..at + n).ok_or_else(|| bad(&lab, format!("the control section at {at:#x} is cut short")))?;
            let ncode = u32_le(ctl, 0x704).unwrap_or(0) as usize;
            let code = &x[(at + n).min(x.len())..(at + n).saturating_add(ncode).min(x.len())];
            let st = if code.starts_with(&CS_MAGIC) {
                Some(ShaderStage::Cs)
            } else if code.starts_with(&GFX_MAGIC) {
                sph_stage(code)
            } else {
                None
            };
            let st = st.ok_or_else(|| bad(&lab, format!("the control section at {at:#x} is not followed by a code area")))?;
            if let Some(why) = check_shader(st, ctl, code) {
                return Err(bad(&lab, format!("shader at {at:#x}: {why}")));
            }
            out.push(ExtractedShader { source: format!("{lab}#TFXO@{at:#x}"), stage: st, ctl: ctl.to_vec(), code: code.to_vec() })?;
        }
    }
    Ok(())
}

/// Maximum recursion depth for nested archives (`NEST` in `shader_split.py`).
pub const NEST_DEPTH_LIMIT: usize = 16;

/// Default maximum in-memory container/blob read cap (512 MiB) to prevent OOM.
pub const DEFAULT_MAX_BLOB_BYTES: usize = 512 * 1024 * 1024;

/// A single extracted Switch/NVN shader stage ready for deduplication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedShader {
    pub source: String,
    pub stage: ShaderStage,
    pub ctl: Vec<u8>,
    pub code: Vec<u8>,
}

/// Extracted Khronos SPIR-V module metadata + validated binary words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSpirv {
    pub source: String,
    pub stage: Option<ShaderStage>,
    pub sha16: String,
    pub bytes: Vec<u8>,
}

fn bad(where_label: impl Into<String>, reason: impl Into<String>) -> SplitError {
    SplitError::MalformedContainer {
        where_label: where_label.into(),
        reason: reason.into(),
    }
}

fn slice_span<'a>(
    d: &'a [u8],
    at: usize,
    len: usize,
    where_label: &str,
) -> Result<&'a [u8], SplitError> {
    let end = at.checked_add(len).ok_or_else(|| {
        bad(
            where_label,
            format!("{len:#x} bytes at {at:#x} overflows usize"),
        )
    })?;
    if end > d.len() {
        return Err(bad(
            where_label,
            format!(
                "{len:#x} bytes at {at:#x} lie outside the {:#x} bytes there are",
                d.len()
            ),
        ));
    }
    Ok(&d[at..end])
}

/// Shader signatures are nonempty. Yield non-overlapping matches without storing every offset.
fn find_all<'a>(haystack: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    memchr::memmem::find_iter(haystack, needle)
}

fn find_first(haystack: &[u8], needle: &[u8], start: usize, end: usize) -> Option<usize> {
    let range = haystack.get(start..end.min(haystack.len()))?;
    memchr::memmem::find(range, needle).map(|pos| start + pos)
}

fn glslc_layout(d: &[u8], h: usize) -> (usize, usize, usize, usize) {
    let w = |o: usize| u32_le(d, h + o).unwrap_or(0) as usize;
    if h + 0x68 <= d.len() && w(0x30) == 0xc9 && w(0x44) == 0 {
        (w(0x5c), w(0x64), 0xa8, 0x98)
    } else if h + 0x50 <= d.len() {
        (w(0x44), w(0x4c), 0x90, 0x90)
    } else {
        (0, 0, 0x90, 0x90)
    }
}

fn glslc_section(d: &[u8], h: usize, size: usize) -> Option<Vec<(&[u8], &[u8])>> {
    let (_, n, first, stride) = glslc_layout(d, h);
    if n == 0 || n > 16 || h.checked_add(first)?.checked_add(stride * n)? > d.len() {
        return None;
    }
    let mut secs = Vec::new();
    for i in 0..n {
        let s = h + first + stride * i;
        let ssz = u32_le(d, s)? as usize;
        let soff = u32_le(d, s + 4)? as usize;
        let typ = u32_le(d, s + 8)?;
        if typ != 0 {
            continue;
        }
        let co = u32_le(d, s + 0x30)? as usize;
        let ko = u32_le(d, s + 0x34)? as usize;
        let kn = u32_le(d, s + 0x38)? as usize;
        let cn = u32_le(d, s + 0x3c)? as usize;
        if soff.checked_add(ssz)? > size
            || co.checked_add(cn)? > ssz
            || ko.checked_add(kn)? > ssz
        {
            return None;
        }
        let base = h.checked_add(soff)?;
        let ctl = d.get(base + co..base + co + cn)?;
        let code = d.get(base + ko..base + ko + kn)?;
        secs.push((ctl, code));
    }
    Some(secs)
}

fn glslc_program(d: &[u8], h: usize, size: usize, label: &str, base: usize) -> Vec<ExtractedShader> {
    let Some(secs) = glslc_section(d, h, size) else {
        return Vec::new();
    };
    if secs.len() < 2 {
        return Vec::new();
    }
    let mut stages = Vec::with_capacity(secs.len());
    let mut seen_stages = HashSet::new();
    for &(ctl, code) in &secs {
        let Some(st) = glslc_stage(ctl, code) else {
            return Vec::new();
        };
        if !seen_stages.insert(st) || check_shader(st, ctl, code).is_some() {
            return Vec::new();
        }
        stages.push(st);
    }
    secs.into_iter()
        .zip(stages)
        .map(|((ctl, code), st)| ExtractedShader {
            source: format!("{label}#GLSLC@{:#x}#var", base + h),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        })
        .collect()
}

/// Extracts all GLSLC / DKSH compiler outputs from `d` (`glslc_shaders` in `shader_split.py`).
pub fn extract_glslc(
    d: &[u8],
    label: &str,
    need: bool,
) -> Result<Vec<ExtractedShader>, SplitError> {
    extract_glslc_at(d, label, need, 0)
}

// A streaming LINKDATA scan can discard a shader-free prefix. All GLSLC
// section offsets are local to the output, but labels use the entry offset.
fn extract_glslc_at(
    d: &[u8], label: &str, need: bool, base: usize,
) -> Result<Vec<ExtractedShader>, SplitError> {
    extract_glslc_skip(d, label, need, base, &[])
}

pub(super) fn extract_glslc_skip(
    d: &[u8],
    label: &str,
    need: bool,
    base: usize,
    skip: &[(usize, usize)],
) -> Result<Vec<ExtractedShader>, SplitError> {
    let mut out = Vec::new();
    let mut si = 0usize;
    for h in find_all(d, &GLSLC_MAGIC) {
        while si < skip.len() && skip[si].1 <= h {
            si += 1;
        }
        if si < skip.len() && skip[si].0 <= h {
            continue;
        }
        if h + 0x48 > d.len() {
            continue;
        }
        let (size, _, first, _) = glslc_layout(d, h);
        if first == 0xa8 {
            if size == 0 || size > d.len() - h {
                continue;
            }
            let secs = glslc_section(d, h, size).unwrap_or_default();
            if secs.len() > 1 {
                out.extend(glslc_program(d, h, size, label, base));
            } else if let Some(&(ctl, code)) = secs.first() {
                if let Some(st) = glslc_stage(ctl, code) {
                    if check_shader(st, ctl, code).is_none() {
                        out.push(ExtractedShader {
                            source: format!("{label}#GLSLC@{:#x}", base + h),
                            stage: st,
                            ctl: ctl.to_vec(),
                            code: code.to_vec(),
                        });
                    }
                }
            }
            continue;
        }

        if !(0x760 < size && size <= d.len() - h) {
            continue;
        }
        let Some(c) = find_first(d, &CTL_MAGIC, h, h + size) else {
            continue;
        };
        if find_first(d, &CTL_MAGIC, c + 4, h + size).is_some() {
            out.extend(glslc_program(d, h, size, label, base));
            continue;
        }

        let (nctl, ncode) = if c + 0x708 <= h + size {
            (
                u32_le(d, c + 0x20).unwrap_or(0) as usize,
                u32_le(d, c + 0x704).unwrap_or(0) as usize,
            )
        } else {
            (0, 0)
        };
        let mut chosen: Option<(ShaderStage, &[u8], &[u8])> = None;
        if nctl >= 0x760 && (nctl & 3) == 0 && c.saturating_add(nctl).saturating_add(ncode) <= h + size
        {
            let ctl = &d[c..c + nctl];
            let code = &d[c + nctl..c + nctl + ncode];
            if let Some(st) = glslc_stage(ctl, code) {
                if check_shader(st, ctl, code).is_none() {
                    chosen = Some((st, ctl, code));
                }
            }
        }
        if chosen.is_none() {
            if let Some(secs) = glslc_section(d, h, size) {
                if secs.len() == 1 {
                    let (ctl, code) = secs[0];
                    if let Some(st) = glslc_stage(ctl, code) {
                        if check_shader(st, ctl, code).is_none() {
                            chosen = Some((st, ctl, code));
                        }
                    }
                }
            }
        } else if let Some((ShaderStage::Cs, ctl, code)) = chosen {
            if !code.starts_with(&CS_MAGIC) {
                if let Some(secs) = glslc_section(d, h, size) {
                    if secs.len() == 1 {
                        let (sc, sk) = secs[0];
                        // SDK 1.6 can put constants after the control length at +0x20.
                        // Accept a longer section only for the affected compiler versions
                        // and a nonzero Maxwell scheduling word with bit 63 clear.
                        let old_compute = u32_le(d, h + 0x10) == Some(17)
                            && matches!(u32_le(d, h + 0x14), Some(10 | 12))
                            && sc.len() > ctl.len()
                            && u64_le(sk, 0).is_some_and(|w| w != 0 && w >> 63 == 0);
                        if (sk.starts_with(&CS_MAGIC) || old_compute)
                            && sc.starts_with(ctl)
                            && check_shader(ShaderStage::Cs, sc, sk).is_none()
                        {
                            chosen = Some((ShaderStage::Cs, sc, sk));
                        }
                    }
                }
            }
        }

        if let Some((st, ctl, code)) = chosen {
            out.push(ExtractedShader {
                source: format!("{label}#GLSLC@{:#x}", base + h),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        }
    }

    if out.is_empty() && need {
        return Err(bad(label, "no GLSLC output"));
    }
    Ok(out)
}

/// Extracts all shaders from a BNSH block starting at `base` in `d` (`bnsh_shaders`).
pub fn extract_bnsh(
    d: &[u8],
    base: usize,
    label: &str,
) -> Result<Vec<ExtractedShader>, SplitError> {
    let where_label = format!("{label} BNSH @{base:#x}");
    if d.get(base + 0x60..base + 0x64) != Some(&GRSC_MAGIC) {
        return Err(bad(where_label, "has no grsc block"));
    }
    let nvar = u32_le(d, base + 0x7c)
        .ok_or_else(|| bad(&where_label, "truncated grsc nvar"))? as usize;
    let pvar = u64_le(d, base + 0x80)
        .ok_or_else(|| bad(&where_label, "truncated grsc pvar"))? as usize;

    let mut out = Vec::new();
    for v in 0..nvar {
        let prog_off = base
            .checked_add(pvar)
            .and_then(|p| p.checked_add(0x40 * v + 0x10))
            .ok_or_else(|| bad(&where_label, "variation offset overflow"))?;
        let prog = u64_le(d, prog_off)
            .ok_or_else(|| bad(&where_label, format!("variation {v} out of bounds")))?
            as usize;
        if prog == 0 {
            continue;
        }
        // 6 standard NVN slots + 3 extra NVN2 slots
        let slots: [Option<ShaderStage>; 9] = [
            Some(BNSH_STAGES[0]),
            Some(BNSH_STAGES[1]),
            Some(BNSH_STAGES[2]),
            Some(BNSH_STAGES[3]),
            Some(BNSH_STAGES[4]),
            Some(BNSH_STAGES[5]),
            None,
            None,
            None,
        ];
        for (si, &slot_st) in slots.iter().enumerate() {
            let slot_off = base
                .checked_add(prog)
                .and_then(|p| p.checked_add(8 + 8 * si))
                .ok_or_else(|| bad(&where_label, "program slot overflow"))?;
            let sc = u64_le(d, slot_off)
                .ok_or_else(|| bad(&where_label, format!("variation {v} program out of bounds")))?
                as usize;
            if sc == 0 {
                continue;
            }
            let sc_abs = base.checked_add(sc).ok_or_else(|| bad(&where_label, "sc overflow"))?;
            let (st_initial, pctl, pcode, ncode, nctl) = if let Some(st0) = slot_st {
                if sc_abs + 0x20 > d.len() {
                    return Err(bad(&where_label, format!("variation {v} stage descriptor out of bounds")));
                }
                let pctl = u64_le(d, sc_abs + 8).unwrap() as usize;
                let pcode = u64_le(d, sc_abs + 16).unwrap() as usize;
                let ncode = u32_le(d, sc_abs + 24).unwrap() as usize;
                let nctl = u32_le(d, sc_abs + 28).unwrap() as usize;
                (st0, pctl, pcode, ncode, nctl)
            } else {
                if sc_abs + 0x20 > d.len() {
                    continue;
                }
                let pctl = u64_le(d, sc_abs + 8).unwrap() as usize;
                let pcode = u64_le(d, sc_abs + 16).unwrap() as usize;
                let ncode = u32_le(d, sc_abs + 24).unwrap() as usize;
                let nctl = u32_le(d, sc_abs + 28).unwrap() as usize;
                let Some(ctl_s) = base
                    .checked_add(pctl)
                    .and_then(|s| d.get(s..s.checked_add(nctl)?))
                else {
                    continue;
                };
                let Some(code_s) = base
                    .checked_add(pcode)
                    .and_then(|s| d.get(s..s.checked_add(ncode)?))
                else {
                    continue;
                };
                if !(0x48..0x10000).contains(&nctl) || !nvn2_ctl(ctl_s) {
                    continue;
                }
                let Some(st2) = nvn2_stage(ctl_s, code_s) else {
                    continue;
                };
                if !matches!(st2, ShaderStage::Ts | ShaderStage::Ms) {
                    return Err(bad(
                        &where_label,
                        format!("variation {v}: NVN2 stage slot {si} holds a {} shader", st2.short()),
                    ));
                }
                (st2, pctl, pcode, ncode, nctl)
            };

            let ctl_abs = base.checked_add(pctl).ok_or_else(|| bad(&where_label, "pctl overflow"))?;
            let code_abs = base.checked_add(pcode).ok_or_else(|| bad(&where_label, "pcode overflow"))?;
            let ctl = slice_span(d, ctl_abs, nctl, &where_label)?;
            let code = slice_span(d, code_abs, ncode, &where_label)?;
            if let Some(why) = check_shader(st_initial, ctl, code) {
                return Err(bad(
                    format!("{label} BNSH @{base:#x} variation {v} {}", st_initial.short()),
                    why,
                ));
            }
            let mut final_stage = st_initial;
            if nvn2_ctl(ctl) {
                if let Some(&b) = ctl.get(0x56) {
                    match b {
                        6 => final_stage = ShaderStage::Ts,
                        7 => final_stage = ShaderStage::Ms,
                        _ => {}
                    }
                }
            }
            out.push(ExtractedShader {
                source: format!("{label}#BNSH@{base:#x}#var{v}"),
                stage: final_stage,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        }
    }
    Ok(out)
}

/// Extracts BAHS shaders and BAHS variation group mappings (`bahs_shaders` + `bahs_variations`).
pub fn extract_bahs(
    d: &[u8],
    label: &str,
) -> Result<(Vec<ExtractedShader>, HashMap<String, String>), SplitError> {
    if d.len() < 0x20 {
        return Err(bad(label, "BAHS header too short"));
    }
    let rsz = u32_le(d, 0x18).unwrap() as usize;
    let region = u32_le(d, 0x1c).unwrap() as usize;
    if region.checked_add(rsz).is_none_or(|end| end > d.len()) {
        return Err(bad(label, "BAHS code region out of bounds"));
    }

    let mut found: Vec<(usize, usize, ExtractedShader)> = Vec::new();
    let mut a = 0usize;
    while a + 16 <= region {
        let off = u32_le(d, a).unwrap() as usize;
        let z = u32_le(d, a + 4).unwrap();
        let csz = u32_le(d, a + 8).unwrap() as usize;
        let rel = i32::from_le_bytes(d[a + 12..a + 16].try_into().unwrap()) as isize;
        let c_isize = a as isize + rel;
        let c_ok = c_isize >= 0 && (c_isize as usize).saturating_add(csz) <= region;
        if z == 0 && off % 0x100 == 0 && c_ok {
            let c = c_isize as usize;
            let ctl_slice = &d[c..c + csz];
            let nvn2 = (0x48..0x10000).contains(&csz) && nvn2_ctl(ctl_slice);
            let valid_csz = nvn2 || csz == 0x880 || csz == 0x88c || (0x760..0x880).contains(&csz);
            if valid_csz && ctl_slice.starts_with(&CTL_MAGIC) {
                let code_len_off = if nvn2 { 0x44 } else { 0x704 };
                if let Some(n) = u32_le(d, c + code_len_off).map(|v| v as usize) {
                    if off.checked_add(n).is_some_and(|end| end <= rsz) {
                        let code_slice = &d[region + off..region + off + n];
                        let st = if nvn2 {
                            nvn2_stage(ctl_slice, code_slice)
                        } else if code_slice.starts_with(&CS_MAGIC) {
                            Some(ShaderStage::Cs)
                        } else if code_slice.starts_with(&GFX_MAGIC) {
                            sph_stage(code_slice)
                        } else {
                            None
                        };
                        if let Some(st) = st {
                            if check_shader(st, ctl_slice, code_slice).is_none() {
                                found.push((
                                    a,
                                    c,
                                    ExtractedShader {
                                        source: format!("{label}#BAHS@{a:#x}"),
                                        stage: st,
                                        ctl: ctl_slice.to_vec(),
                                        code: code_slice.to_vec(),
                                    },
                                ));
                            }
                        }
                    }
                }
            }
        }
        a += 4;
    }

    let spans: Vec<(usize, usize)> = found
        .iter()
        .map(|&(_, c, ref s)| (c, c + ctl_len(&s.ctl)))
        .collect();
    let mut candidates: Vec<(usize, ExtractedShader)> = found
        .into_iter()
        .filter(|&(ent_a, _, _)| !spans.iter().any(|&(lo, hi)| lo <= ent_a && ent_a < hi))
        .map(|(ent_a, _, s)| (ent_a, s))
        .collect();

    // A validated binary array is authoritative: descriptor-shaped words also occur in a record's
    // other payload, outside every entry slot (Ocarina of Time's AglShader.sharcb@0x1b41cc paired a
    // pixel control section with vertex code). Same rule as `bahs_shaders` in `shader_split.py`.
    let mut taken: HashSet<usize> = candidates.iter().map(|&(a, _)| a).collect();
    let mut bahs_var = HashMap::new();
    if let Some((recs, end)) = bahs_binary_records(d, region, &taken) {
        let slots: HashSet<usize> = recs.iter().map(|&(a, _)| a).collect();
        taken.retain(|a| slots.contains(a));
        candidates.retain(|(a, _)| slots.contains(a));
        bahs_var = bahs_variations(d, label, &taken, &recs, end);
    }
    Ok((candidates.into_iter().map(|(_, s)| s).collect(), bahs_var))
}

/// The validated binary array of a BAHS file, (entry offset, kind) per record and the array's end, or
/// `None` for a layout that does not read back (`bahs_binary_records` in `shader_split.py`).
fn bahs_binary_records(
    d: &[u8],
    region: usize,
    taken: &HashSet<usize>,
) -> Option<(Vec<(usize, u32)>, usize)> {
    let arr = taken.iter().min()?.checked_sub(0x18).filter(|&a| a >= 0x20)?;
    let asz = u32_le(d, arr)? as usize;
    let acnt = u32_le(d, arr + 4)? as usize;
    let end = arr.checked_add(asz)?;
    let strays = (taken.len() / 100).max(1);
    if acnt == 0 || end > region || acnt < taken.len().saturating_sub(strays) {
        return None;
    }
    let mut o = arr + 8;
    let mut recs = Vec::new();
    for _ in 0..acnt {
        if o + 0x20 > end {
            return None;
        }
        let rs = u32_le(d, o)? as usize;
        if rs < 0x20 {
            return None;
        }
        recs.push((o + 0x10, u32_le(d, o + 4)?));
        o = o.checked_add(rs)?;
    }
    let slots: HashSet<usize> = recs.iter().map(|&(a, _)| a).collect();
    if o != end || taken.difference(&slots).count() > strays {
        return None;
    }
    Some((recs, end))
}

fn bahs_variations(
    d: &[u8],
    label: &str,
    taken: &HashSet<usize>,
    recs: &[(usize, u32)],
    o: usize,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let acnt = recs.len();
    let (Some(psz), Some(pcnt)) = (u32_le(d, o).map(|v| v as usize), u32_le(d, o + 4).map(|v| v as usize)) else {
        return map;
    };
    if o + psz > d.len() || pcnt == 0 {
        return map;
    }
    let mut q = o + 8;
    let mut bases = Vec::with_capacity(pcnt + 1);
    for _ in 0..pcnt {
        if q + 16 > o + psz {
            return map;
        }
        let rs = u32_le(d, q).unwrap() as usize;
        let base = u32_le(d, q + 12).unwrap() as usize;
        if rs < 16 || base > acnt || bases.last().is_some_and(|&prev| base < prev) {
            return map;
        }
        bases.push(base);
        q += rs;
    }
    if q != o + psz {
        return map;
    }
    bases.push(acnt);

    for p in 0..pcnt {
        let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
        for &(a, k) in &recs[bases[p]..bases[p + 1]] {
            if !matches!(k, 0 | 1 | 4 | 5) {
                continue;
            }
            let idx = *seen.get(&k).unwrap_or(&0);
            if taken.contains(&a) {
                map.insert(
                    format!("{label}#BAHS@{a:#x}"),
                    format!("{label}#BAHS#prog{p}#var{idx}"),
                );
            }
            seen.insert(k, idx + 1);
        }
    }
    map
}

/// Extracts MSHD alternating vertex/pixel shader pairs (`mshd_shaders`).
pub fn extract_mshd(d: &[u8], label: &str) -> Result<Vec<ExtractedShader>, SplitError> {
    let mut out = Vec::new();
    let mut c_opt = find_first(d, &CTL_MAGIC, 0, d.len());
    while let Some(c) = c_opt {
        let nctl = u32_le(d, c + 0x20).ok_or_else(|| bad(label, "truncated MSHD control"))? as usize;
        let g = find_first(d, &GFX_MAGIC, c.saturating_add(nctl), d.len());
        let Some(g) = g else {
            return Err(bad(label, format!("MSHD @{c:#x}: no code area header after control")));
        };
        if nctl < 0x880 || g - c - nctl > 0x400 {
            return Err(bad(label, format!("MSHD @{c:#x}: invalid control length {nctl:#x}")));
        }
        let ncode = u32_le(d, c + 0x704).ok_or_else(|| bad(label, "truncated MSHD ncode"))? as usize;
        let ctl = slice_span(d, c, nctl, label)?;
        let code = slice_span(d, g, ncode, label)?;
        if ncode < 0x34 {
            return Err(bad(label, format!("MSHD @{c:#x}: code area shorter than header")));
        }
        let st = sph_stage(code);
        let expected = if out.len() % 2 == 0 {
            ShaderStage::Vs
        } else {
            ShaderStage::Ps
        };
        if st != Some(expected) {
            return Err(bad(label, format!("MSHD @{c:#x}: unexpected stage")));
        }
        if let Some(why) = check_shader(expected, ctl, code) {
            return Err(bad(label, why));
        }
        out.push(ExtractedShader {
            source: format!("{label}#MSHD#var{}", out.len() / 2),
            stage: expected,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
        c_opt = find_first(d, &CTL_MAGIC, g + ncode, d.len());
    }
    if out.len() % 2 != 0 {
        return Err(bad(label, "MSHD stages not in pairs"));
    }
    Ok(out)
}

/// Validates and extracts Khronos SPIR-V modules (`0x07230203`) embedded in `d` or as a whole buffer.
pub fn extract_spirv_modules(d: &[u8], label: &str) -> Result<Vec<ExtractedSpirv>, SplitError> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 20 <= d.len() {
        if d[off..off + 4] != SPIRV_MAGIC {
            off += 4;
            continue;
        }
        let version = u32_le(d, off + 4).unwrap_or(0);
        let bound = u32_le(d, off + 12).unwrap_or(0);
        let schema = u32_le(d, off + 16).unwrap_or(1);
        // Valid SPIR-V: major 1..=2, minor <= 6, non-zero bound, schema == 0.
        let major = (version >> 16) & 0xff;
        let minor = (version >> 8) & 0xff;
        if !(1..=2).contains(&major) || minor > 6 || bound == 0 || schema != 0 {
            off += 4;
            continue;
        }
        // Walk instructions to find exact module byte length and OpEntryPoint execution model.
        let mut cursor = off + 20;
        let mut valid = true;
        let mut stage = None;
        while cursor + 4 <= d.len() {
            let word = u32_le(d, cursor).unwrap();
            let wc = (word >> 16) as usize;
            let op = word & 0xffff;
            if wc == 0 || cursor + wc * 4 > d.len() {
                valid = false;
                break;
            }
            // OpEntryPoint = 15: [header, execution_model, id, name...]
            if op == 15 && wc >= 3 && stage.is_none() {
                let exec_model = u32_le(d, cursor + 4).unwrap_or(99);
                stage = match exec_model {
                    0 => Some(ShaderStage::Vs),
                    1 => Some(ShaderStage::Hs),
                    2 => Some(ShaderStage::Ds),
                    3 => Some(ShaderStage::Gs),
                    4 => Some(ShaderStage::Ps),
                    5 => Some(ShaderStage::Cs),
                    5267 => Some(ShaderStage::Ts),
                    5268 => Some(ShaderStage::Ms),
                    _ => None,
                };
            }
            cursor += wc * 4;
            // OpFunction = 54 indicates instructions section; stop heuristic only at end if contiguous,
            // or continue walking all valid instructions until EOF or invalid opcode=0.
            if op == 0 {
                valid = false;
                break;
            }
            if cursor == d.len() {
                break;
            }
        }
        if valid && cursor > off + 20 {
            let slice = &d[off..cursor];
            let digest = Sha256::digest(slice);
            out.push(ExtractedSpirv {
                source: format!("{label}#SPIRV@{off:#x}"),
                stage,
                sha16: hex::encode(&digest[..8]),
                bytes: slice.to_vec(),
            });
            off = cursor;
        } else {
            off += 4;
        }
    }
    Ok(out)
}

/// NVN2 control magic prefix (`CTL_MAGIC` + version `0xc9`).
const CTL_NVN2_PREFIX: [u8; 8] = [0x34, 0x12, 0x76, 0x98, 0xc9, 0x00, 0x00, 0x00];

/// UE 2019.3+ multi-stage subprogram header stage order (`NV_STAGES`).
const UNITY_NV_STAGES: [ShaderStage; 6] = [
    ShaderStage::Vs,
    ShaderStage::Ps,
    ShaderStage::Gs,
    ShaderStage::Hs,
    ShaderStage::Ds,
    ShaderStage::Cs,
];

fn i32_le(d: &[u8], off: usize) -> Option<i32> {
    d.get(off..off + 4)
        .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
}

fn ue_tag_stage(tag: &[u8]) -> Option<ShaderStage> {
    match tag {
        b"SV" => Some(ShaderStage::Vs),
        b"SH" => Some(ShaderStage::Hs),
        b"SD" => Some(ShaderStage::Ds),
        b"SG" => Some(ShaderStage::Gs),
        b"SP" => Some(ShaderStage::Ps),
        b"SC" => Some(ShaderStage::Cs),
        _ => None,
    }
}

fn ue_freq_matches(fr: u8, st: ShaderStage, is_nvn2: bool) -> bool {
    let expected = if is_nvn2 {
        match fr {
            0 => Some(ShaderStage::Vs),
            1 => Some(ShaderStage::Ms),
            2 => Some(ShaderStage::Ts),
            3 => Some(ShaderStage::Ps),
            4 => Some(ShaderStage::Gs),
            5 => Some(ShaderStage::Cs),
            _ => None,
        }
    } else {
        match fr {
            0 => Some(ShaderStage::Vs),
            1 => Some(ShaderStage::Hs),
            2 => Some(ShaderStage::Ds),
            3 => Some(ShaderStage::Ps),
            4 => Some(ShaderStage::Gs),
            5 => Some(ShaderStage::Cs),
            _ => None,
        }
    };
    expected == Some(st)
}

fn parse_lslg_record(s: &[u8]) -> Option<(ShaderStage, &[u8], &[u8])> {
    if !s.starts_with(b"LSLG") || s.len() < 12 {
        return None;
    }
    let st = ue_tag_stage(s.get(4..6)?)?;
    let k = find_first(s, &CTL_MAGIC, 0, s.len())?;
    if k < 8 || k.checked_add(0x708)? > s.len() {
        return None;
    }
    let nctl = u32_le(s, k - 4)? as usize;
    let ncode = u32_le(s, k + 0x704)? as usize;
    let c = k.checked_sub(4)?.checked_sub(ncode)?;
    if c < 4
        || u32_le(s, c - 4)? as usize != ncode
        || k.checked_add(nctl)? > s.len()
        || nctl == 0
    {
        return None;
    }
    Some((st, &s[k..k + nctl], &s[c..c + ncode]))
}

fn parse_nvn_record(s: &[u8]) -> Option<(ShaderStage, &[u8], &[u8])> {
    let k = find_first(s, &CTL_MAGIC, 0, s.len())?;
    if k < 8 || k.checked_add(0x708)? > s.len() || nvn2_ctl(&s[k..]) {
        return None;
    }
    let nctl = u32_le(s, k - 4)? as usize;
    let ncode = u32_le(s, k + 0x704)? as usize;
    let c = k.checked_sub(4)?.checked_sub(ncode)?;
    if c < 4
        || u32_le(s, c - 4)? as usize != ncode
        || k.checked_add(nctl)? > s.len()
        || nctl == 0
    {
        return None;
    }
    let ctl = &s[k..k + nctl];
    let code = &s[c..c + ncode];
    let st = if code.starts_with(&CS_MAGIC) {
        Some(ShaderStage::Cs)
    } else {
        sph_stage(code)
    }?;
    Some((st, ctl, code))
}

fn parse_sage_record(s: &[u8]) -> Option<(ShaderStage, &[u8], &[u8])> {
    let k = find_first(s, &CTL_NVN2_PREFIX, 0, s.len())?;
    if k < 12 || k.checked_add(0x48)? > s.len() {
        return None;
    }
    let nctl = u32_le(s, k - 4)? as usize;
    let ncode = u32_le(s, k + 0x44)? as usize;
    let c = k.checked_sub(4)?.checked_sub(ncode)?;
    if c < 4
        || u32_le(s, c - 4)? as usize != ncode
        || k.checked_add(nctl)? > s.len()
        || nctl == 0
    {
        return None;
    }
    let ctl = &s[k..k + nctl];
    let code = &s[c..c + ncode];
    let st = nvn2_stage(ctl, code)?;
    Some((st, ctl, code))
}

fn ue_pak_member_label(mount_point: &str, name: &str) -> String {
    let mut combined = String::new();
    if !mount_point.is_empty() {
        combined.push_str(mount_point);
        if !mount_point.ends_with('/') {
            combined.push('/');
        }
    }
    combined.push_str(name);
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        name.trim_start_matches('/').to_string()
    } else {
        parts.join("/")
    }
}

/// Extracts inline UE shaders (`LSLG` raw / zlib / LZ4, bare NVN records, and inline GLSLC)
/// from cooked Unreal `.uexp` or `GlobalShaderCache*.bin` bytes.
pub fn extract_ue_inline_shaders(
    d: &[u8],
    label: &str,
    max_blob_bytes: usize,
) -> Result<Vec<ExtractedShader>, SplitError> {
    let mut out = Vec::new();
    let mut matched_offsets: HashSet<usize> = HashSet::new();

    // 1. Zlib-compressed LSLG streams preceded by i32/u32 byte length.
    for i in 4..d.len().saturating_sub(1) {
        if d[i] != 0x78 || !matches!(d[i + 1], 0x01 | 0x5e | 0x9c | 0xda) {
            continue;
        }
        let n = u32_le(d, i - 4).unwrap_or(0) as usize;
        if n < 2 || n > d.len() - i {
            continue;
        }
        let Ok(dec) = decompress_to_vec_zlib_with_limit(&d[i..i + n], max_blob_bytes) else {
            continue;
        };
        if let Some((st, ctl, code)) = parse_lslg_record(&dec) {
            if let Some(why) = check_shader(st, ctl, code) {
                return Err(bad(format!("{label}@{i:#x}"), why));
            }
            matched_offsets.insert(i);
            out.push(ExtractedShader {
                source: format!("{label}#UE{i:x}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        }
    }

    // 2. Uncompressed LSLG records and LZ4-block-compressed LSLG records.
    for i in find_all(d, b"LSLG") {
        if i >= 4 {
            let n = u32_le(d, i - 4).unwrap_or(0) as usize;
            if n >= 2 && n <= d.len() - i {
                if let Some((st, ctl, code)) = parse_lslg_record(&d[i..i + n]) {
                    if let Some(why) = check_shader(st, ctl, code) {
                        return Err(bad(format!("{label}@{i:#x}"), why));
                    }
                    matched_offsets.insert(i);
                    out.push(ExtractedShader {
                        source: format!("{label}#UE{i:x}"),
                        stage: st,
                        ctl: ctl.to_vec(),
                        code: code.to_vec(),
                    });
                    continue;
                }
            }
        }

        // Check LZ4 block whose first literals begin with "LSLG" at `i`.
        let lo = 4usize.max(i.saturating_sub(5));
        for j in (lo..i).rev() {
            let token_lit = (d[j] >> 4) as usize;
            let ext = &d[j + 1..i];
            let valid_prefix = if token_lit < 15 {
                ext.is_empty() && token_lit >= 4
            } else {
                !ext.is_empty()
                    && ext[ext.len() - 1] < 0xff
                    && ext[..ext.len() - 1].iter().all(|&b| b == 0xff)
            };
            if !valid_prefix {
                continue;
            }
            let n = u32_le(d, j - 4).unwrap_or(0) as usize;
            let Some(end) = j.checked_add(n).and_then(|v| v.checked_add(4)) else {
                continue;
            };
            if n < 8 || end > d.len() {
                continue;
            }
            let raw_len = u32_le(d, j + n).unwrap_or(0) as usize;
            if raw_len == 0 || raw_len > max_blob_bytes {
                continue;
            }
            let Ok(dec) = decompress_lz4_block(&d[j..j + n], raw_len, max_blob_bytes) else {
                continue;
            };
            if dec.len() == raw_len {
                if let Some((st, ctl, code)) = parse_lslg_record(&dec) {
                    if let Some(why) = check_shader(st, ctl, code) {
                        return Err(bad(format!("{label}@{j:#x}"), why));
                    }
                    matched_offsets.insert(j);
                    out.push(ExtractedShader {
                        source: format!("{label}#UE{j:x}"),
                        stage: st,
                        ctl: ctl.to_vec(),
                        code: code.to_vec(),
                    });
                    break;
                }
            }
        }
    }

    // 3. Inline GLSLC outputs inside cooked packages / caches.
    if d.windows(4).any(|w| w == GLSLC_MAGIC) {
        out.extend(extract_glslc(d, label, false)?);
    }

    // 4. Bare NVN / NVN2 records when no LSLG was found at those control offsets.
    if out.is_empty() && d.windows(4).any(|w| w == CTL_MAGIC) {
        for k in find_all(d, &CTL_MAGIC) {
            if k < 8 || matched_offsets.contains(&k) {
                continue;
            }
            if nvn2_ctl(&d[k..]) {
                if k + 0x48 <= d.len() {
                    let nctl = u32_le(d, k - 4).unwrap_or(0) as usize;
                    let ncode = u32_le(d, k + 0x44).unwrap_or(0) as usize;
                    if let Some(c) = k.checked_sub(4).and_then(|v| v.checked_sub(ncode)) {
                        if c >= 4
                            && u32_le(d, c - 4) == Some(ncode as u32)
                            && k.checked_add(nctl).is_some_and(|e| e <= d.len())
                            && nctl > 0
                        {
                            let ctl = &d[k..k + nctl];
                            let code = &d[c..c + ncode];
                            if let Some(st) = nvn2_stage(ctl, code)
                                && check_shader(st, ctl, code).is_none()
                            {
                                out.push(ExtractedShader {
                                    source: format!("{label}#UE{c:x}"),
                                    stage: st,
                                    ctl: ctl.to_vec(),
                                    code: code.to_vec(),
                                });
                            }
                        }
                    }
                }
            } else if k + 0x708 <= d.len() {
                let nctl = u32_le(d, k - 4).unwrap_or(0) as usize;
                let ncode = u32_le(d, k + 0x704).unwrap_or(0) as usize;
                if let Some(c) = k.checked_sub(4).and_then(|v| v.checked_sub(ncode)) {
                    if c >= 4
                        && u32_le(d, c - 4) == Some(ncode as u32)
                        && k.checked_add(nctl).is_some_and(|e| e <= d.len())
                        && nctl > 0
                    {
                        let ctl = &d[k..k + nctl];
                        let code = &d[c..c + ncode];
                        let st = if code.starts_with(&CS_MAGIC) {
                            Some(ShaderStage::Cs)
                        } else {
                            sph_stage(code)
                        };
                        if let Some(st) = st
                            && check_shader(st, ctl, code).is_none()
                        {
                            out.push(ExtractedShader {
                                source: format!("{label}#UE{c:x}"),
                                stage: st,
                                ctl: ctl.to_vec(),
                                code: code.to_vec(),
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(out)
}

fn push_ue_shader_record(
    decoded: &[u8],
    fr: u8,
    i: usize,
    src_label: &str,
    out: &mut ShaderCollector,
) -> Result<(), SplitError> {
    if let Some((st, ctl, code)) = parse_lslg_record(decoded)
        .or_else(|| parse_sage_record(decoded))
        .or_else(|| parse_nvn_record(decoded))
    {
        if !ue_freq_matches(fr, st, nvn2_ctl(ctl)) {
            return Err(bad(
                src_label,
                format!("shader {i} is {} but archive frequency is {fr}", st.short()),
            ));
        }
        if let Some(why) = check_shader(st, ctl, code) {
            return Err(bad(src_label, why));
        }
        out.push(ExtractedShader {
            source: src_label.to_string(),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        })?;
    } else if decoded.windows(4).any(|w| w == GLSLC_MAGIC) {
        let glslc = extract_glslc(decoded, src_label, true)?;
        out.extend(glslc)?;
    } else {
        return Err(bad(
            src_label,
            format!("shader {i} is not an LSLG, NVN, NVN2, or GLSLC record"),
        ));
    }
    Ok(())
}

/// Streams a version 2 Unreal `.ushaderbytecode` archive and feeds decoded shaders into `out`.
pub fn scan_ushaderbytecode_v2<R: Read + Seek>(
    reader: R,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut archive = ShaderCodeArchiveV2Reader::open(reader)?;
    let count = archive.shader_count();
    for i in 0..count {
        let fr = archive.shader_entries()[i].frequency;
        let decoded = archive.read_shader_decoded(i, max_blob_bytes as u64)?;
        let src_label = format!("{label}#UE{i}");
        push_ue_shader_record(&decoded, fr, i, &src_label, out)?;
    }
    Ok(())
}

fn iostore_mount_order(path: &str) -> (u8, u64, &str) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix("_p.utoc") {
        if let Some(pos) = stem.rfind('_') {
            let digits = &stem[pos + 1..];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(n) = digits.parse::<u64>() {
                    return (1, n, path);
                }
            }
        }
        return (1, 0, path);
    }
    (0, 0, path)
}

fn iostore_ucas_name(toc_rel: &str, part: u64) -> String {
    let stem = &toc_rel[..toc_rel.len().saturating_sub(5)];
    if part == 0 {
        format!("{stem}.ucas")
    } else {
        format!("{stem}_s{part}.ucas")
    }
}

fn find_file_ci(files: &[(String, archives::nup::NupFileRecord)], target: &str) -> Option<usize> {
    files
        .binary_search_by(|(p, _)| p.cmp(&target.to_string()))
        .ok()
        .or_else(|| files.iter().position(|(p, _)| p.eq_ignore_ascii_case(target)))
}

type OodleDecoder = Box<dyn FnMut(&[u8], &mut [u8]) -> std::io::Result<usize> + Send + Sync>;

struct IoStoreMount<'a> {
    rel: &'a str,
    file: &'a archives::nup::NupFileRecord,
    toc: &'a archives::uepak::IoStoreShaderToc,
}

fn decode_iostore_block(
    method: &str,
    compressed: &[u8],
    raw_size: usize,
    dst: &mut [u8],
    oodle: &mut Option<OodleDecoder>,
    label: &str,
) -> Result<(), SplitError> {
    if method.is_empty() {
        if compressed.len() < raw_size || dst.len() != raw_size {
            return Err(bad(label, "IoStore raw block length mismatch"));
        }
        dst.copy_from_slice(&compressed[..raw_size]);
        return Ok(());
    }
    if method.eq_ignore_ascii_case("Zlib") {
        let dec = decompress_to_vec_zlib_with_limit(compressed, raw_size)
            .map_err(|e| bad(label, format!("IoStore Zlib block: {e:?}")))?;
        if dec.len() != raw_size {
            return Err(bad(label, "IoStore Zlib block decoded length mismatch"));
        }
        dst.copy_from_slice(&dec);
        return Ok(());
    }
    if method.eq_ignore_ascii_case("LZ4") {
        let dec = decompress_lz4_block(compressed, raw_size, raw_size)
            .map_err(|e| bad(label, format!("IoStore LZ4 block: {e}")))?;
        if dec.len() != raw_size {
            return Err(bad(label, "IoStore LZ4 block decoded length mismatch"));
        }
        dst.copy_from_slice(&dec);
        return Ok(());
    }
    if method.eq_ignore_ascii_case("Oodle") {
        let dec = oodle
            .as_mut()
            .ok_or_else(|| bad(label, "Oodle IoStore block requires device/Python decoder"))?;
        let got = dec(compressed, dst)
            .map_err(|e| bad(label, format!("IoStore Oodle block: {e}")))?;
        if got != raw_size {
            return Err(bad(label, "IoStore Oodle block decoded length mismatch"));
        }
        return Ok(());
    }
    Err(bad(
        label,
        format!("unsupported IoStore compression method {method}"),
    ))
}

fn read_iostore_chunk_from_nup<R: Read + Seek>(
    nup: &mut NupReader<R>,
    files: &[(String, archives::nup::NupFileRecord)],
    mount: &IoStoreMount<'_>,
    chunk_idx: usize,
    max_chunk_bytes: usize,
    oodle: &mut Option<OodleDecoder>,
) -> Result<Vec<u8>, SplitError> {
    let toc_rel = mount.rel;
    let toc_file = mount.file;
    let toc = mount.toc;
    if toc.header.encrypted {
        return Err(bad(
            toc_rel,
            "encrypted IoStore container requires Python decryption",
        ));
    }
    let (out_len, skip, blocks) = {
        let mut toc_reader = nup.open_file_node(toc_file)?;
        toc.plan_chunk_blocks(&mut toc_reader, chunk_idx, max_chunk_bytes as u64)?
    };
    let mut comp_buf = Vec::new();
    let result = toc.read_chunk_from_blocks(
        chunk_idx,
        out_len,
        skip,
        blocks,
        |part, pos, stored, raw, method, dst| {
            let ucas_rel = iostore_ucas_name(toc_rel, part);
            let Some(ucas_idx) = find_file_ci(files, &ucas_rel) else {
                return Err(archives::ArchiveError::CorruptData {
                    format: "IoStore",
                    detail: format!("missing IoStore partition {ucas_rel}"),
                });
            };
            let ucas_rec = &files[ucas_idx].1;
            if ucas_rec.codec != NupCodec::Raw {
                return Err(archives::ArchiveError::CorruptData {
                    format: "IoStore",
                    detail: format!("compressed NUP IoStore partition {ucas_rel} requires Python reader"),
                });
            }
            let mut ucas = nup.open_file_node(ucas_rec)?;
            let end = pos.checked_add(stored as u64).ok_or_else(|| {
                archives::ArchiveError::IntegerOverflow {
                    format: "IoStore",
                    detail: "IoStore block offset overflow".to_string(),
                }
            })?;
            if end > ucas_rec.size {
                return Err(archives::ArchiveError::OutOfBounds {
                    format: "IoStore",
                    detail: format!("{ucas_rel} block {pos:#x}+{stored:#x} exceeds {:#x}", ucas_rec.size),
                });
            }
            ucas.seek(SeekFrom::Start(pos))?;
            if method.is_empty() {
                ucas.read_exact(dst)?;
                return Ok(());
            }
            comp_buf.resize(stored as usize, 0);
            ucas.read_exact(&mut comp_buf)?;
            decode_iostore_block(method, &comp_buf, raw, dst, oodle, toc_rel).map_err(|e| {
                archives::ArchiveError::CorruptData {
                    format: "IoStore",
                    detail: e.to_string(),
                }
            })
        },
    )?;
    Ok(result)
}

fn scan_iostore_nup<R: Read + Seek>(
    nup: &mut NupReader<R>,
    files: &[(String, archives::nup::NupFileRecord)],
    label_prefix: Option<&str>,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<HashSet<usize>, SplitError> {
    let mut handled = HashSet::new();
    let mut toc_indices: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, (rel, _))| {
            rel.len() > 5 && rel[rel.len() - 5..].eq_ignore_ascii_case(".utoc")
        })
        .map(|(i, _)| i)
        .collect();
    if toc_indices.is_empty() {
        return Ok(handled);
    }
    toc_indices.sort_by(|&a, &b| iostore_mount_order(&files[a].0).cmp(&iostore_mount_order(&files[b].0)));

    struct MountedToc {
        file_idx: usize,
        toc: archives::uepak::IoStoreShaderToc,
    }
    let mut mounted = Vec::with_capacity(toc_indices.len());
    let mut chunk_owner: std::collections::HashMap<[u8; 12], (usize, usize)> =
        std::collections::HashMap::new();
    let mut any_shader_lib = false;
    for file_idx in toc_indices {
        let (rel, rec) = &files[file_idx];
        if rec.codec != NupCodec::Raw {
            let has_ucas = files.iter().any(|(other, _)| {
                archives::uepak::iostore_toc_for_ucas(other)
                    .is_some_and(|t| t.eq_ignore_ascii_case(rel))
            });
            if has_ucas {
                return Err(bad(
                    rel,
                    "compressed NUP IoStore TOC requires Python reader",
                ));
            }
            check_blob_limit(rel, rec.size, max_blob_bytes)?;
            continue;
        }
        let mut r = nup.open_file_node(rec)?;
        let Ok(toc) = archives::uepak::IoStoreShaderToc::open(&mut r, rec.size) else {
            continue;
        };
        let m_idx = mounted.len();
        for (c_idx, chunk) in toc.chunks.iter().enumerate() {
            chunk_owner.insert(chunk.id, (m_idx, c_idx));
        }
        if !toc.shader_library_indices().is_empty() {
            any_shader_lib = true;
        }
        handled.insert(file_idx);
        mounted.push(MountedToc { file_idx, toc });
    }
    if mounted.is_empty() {
        return Ok(handled);
    }

    // Mark all sibling .ucas partitions belonging to valid .utoc containers so
    // the oversized whole-file probe skips them (we scan bounded chunks below).
    let toc_set: HashSet<String> = mounted
        .iter()
        .map(|m| files[m.file_idx].0.to_ascii_lowercase())
        .collect();
    for (idx, (rel, _)) in files.iter().enumerate() {
        if let Some(toc_path) = archives::uepak::iostore_toc_for_ucas(rel) {
            if toc_set.contains(&toc_path.to_ascii_lowercase()) {
                handled.insert(idx);
            }
        }
    }

    // Fail closed on encrypted IoStore containers even without shader library
    // chunks or export bundles so Cutover falls back to Python's key handling.
    if !any_shader_lib {
        if let Some(m) = mounted.iter().find(|m| m.toc.header.encrypted) {
            return Err(bad(
                &files[m.file_idx].0,
                "encrypted IoStore container requires Python decryption",
            ));
        }
        if let Some(m) = mounted.iter().find(|m| m.toc.has_export_bundles) {
            return Err(bad(
                &files[m.file_idx].0,
                "IoStore export bundles require Python reader",
            ));
        }
        return Ok(handled);
    }

    let mut oodle = oodle::new_block_decoder();
    // Latest mount-order container owns duplicate shader library chunk IDs.
    let mut lib_chunks: Vec<(usize, usize)> = Vec::new();
    for (m_idx, m) in mounted.iter().enumerate() {
        for c_idx in m.toc.shader_library_indices() {
            let id = m.toc.chunks[c_idx].id;
            if let Some(&(owner_m, owner_c)) = chunk_owner.get(&id) {
                if owner_m == m_idx && owner_c == c_idx {
                    lib_chunks.push((owner_m, owner_c));
                }
            }
        }
    }

    let mut group_dec_buf = Vec::new();
    for (m_idx, c_idx) in lib_chunks {
        let toc_rel = files[mounted[m_idx].file_idx].0.clone();
        let mount = IoStoreMount {
            rel: &toc_rel,
            file: &files[mounted[m_idx].file_idx].1,
            toc: &mounted[m_idx].toc,
        };
        let lib_bytes = read_iostore_chunk_from_nup(
            nup,
            files,
            &mount,
            c_idx,
            max_blob_bytes,
            &mut oodle,
        )?;
        let lib = archives::uepak::IoStoreShaderLibrary::parse(&lib_bytes)?;
        let prefix = label_prefix.unwrap_or("").trim_end_matches('/');
        let base_label = if prefix.is_empty() {
            format!("/{toc_rel}#lib{c_idx}")
        } else {
            format!("{prefix}/{toc_rel}#lib{c_idx}")
        };
        for (g, (gid, grp)) in lib.group_ids.iter().zip(lib.groups.iter()).enumerate() {
            let Some(&(owner_m, owner_c)) = chunk_owner.get(gid) else {
                return Err(bad(
                    &base_label,
                    format!("missing IoStore shader group {g}"),
                ));
            };
            if grp.raw_size as usize > max_blob_bytes || grp.stored_size as usize > max_blob_bytes {
                return Err(bad(
                    &base_label,
                    format!("IoStore shader group {g} exceeds bounded scan limit {max_blob_bytes}"),
                ));
            }
            let owner_mount = IoStoreMount {
                rel: &files[mounted[owner_m].file_idx].0,
                file: &files[mounted[owner_m].file_idx].1,
                toc: &mounted[owner_m].toc,
            };
            let stored = read_iostore_chunk_from_nup(
                nup,
                files,
                &owner_mount,
                owner_c,
                max_blob_bytes,
                &mut oodle,
            )?;
            if stored.len() != grp.stored_size as usize {
                return Err(bad(
                    &base_label,
                    format!(
                        "shader group {g} stored length {} != {}",
                        stored.len(),
                        grp.stored_size
                    ),
                ));
            }
            let decoded: &[u8] = if grp.stored_size < grp.raw_size {
                let dec = oodle.as_mut().ok_or_else(|| {
                    bad(&base_label, "compressed IoStore shader group requires Oodle decoder")
                })?;
                group_dec_buf.resize(grp.raw_size as usize, 0);
                let got = dec(&stored, &mut group_dec_buf)
                    .map_err(|e| bad(&base_label, format!("shader group {g} Oodle: {e}")))?;
                if got != grp.raw_size as usize {
                    return Err(bad(&base_label, format!("shader group {g} decoded length mismatch")));
                }
                &group_dec_buf
            } else {
                &stored
            };
            let first = grp.first_index as usize;
            let end = first.saturating_add(grp.shader_count as usize);
            let slice = lib
                .shader_indices
                .get(first..end)
                .ok_or_else(|| bad(&base_label, format!("shader group {g} index range OOB")))?;
            let mut mine: Vec<(usize, usize)> = Vec::with_capacity(slice.len());
            for &s in slice {
                let si = s as usize;
                let ent = lib
                    .entries
                    .get(si)
                    .ok_or_else(|| bad(&base_label, format!("shader index {s} OOB")))?;
                if ent.group_index as usize != g {
                    return Err(bad(
                        &base_label,
                        format!("shader {si} listed in group {g} names group {}", ent.group_index),
                    ));
                }
                mine.push((ent.offset as usize, si));
            }
            mine.sort_unstable();
            for wi in 0..mine.len() {
                let (at, si) = mine[wi];
                let nxt = if wi + 1 < mine.len() {
                    mine[wi + 1].0
                } else {
                    grp.raw_size as usize
                };
                if at > nxt || nxt > decoded.len() {
                    return Err(bad(
                        &base_label,
                        format!("shader {si} range {at}..{nxt} outside {}", decoded.len()),
                    ));
                }
                let src_label = format!("{base_label}#UE{si}");
                push_ue_shader_record(&decoded[at..nxt], lib.entries[si].frequency, si, &src_label, out)?;
            }
        }
    }
    Ok(handled)
}

/// Streams a mounted [`UePakReader`] entry-by-entry (ignoring `DELETED` patch tombstones),
/// extracting `.ushaderbytecode` v2 archives and inline shader containers.
pub fn scan_ue_pak_reader<R: Read + Seek>(
    pak: &mut UePakReader<R>,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    if let Some(method) = pak.first_unsupported_compression() {
        return Err(archives::ArchiveError::UnsupportedCompression {
            format: "UEPak",
            method,
        }
        .into());
    }
    let mount = pak.mount_point().to_owned();
    let names: Vec<String> = pak
        .file_names()
        .into_iter()
        .filter(|name| !pak.deleted_paths().contains(*name))
        .map(str::to_owned)
        .collect();

    for name in names {
        let member_rel = ue_pak_member_label(&mount, &name);
        let member_label = format!("{label}#{member_rel}");
        let bytes = pak.read_entry_bounded(&name, max_blob_bytes as u64)?;

        if name.to_ascii_lowercase().ends_with(".ushaderbytecode") {
            scan_ushaderbytecode_v2(Cursor::new(&bytes), &member_label, out, max_blob_bytes)?;
            continue;
        }

        if bytes.starts_with(&UNITYFS_MAGIC) {
            scan_unityfs(
                Cursor::new(&bytes),
                &member_label,
                &CommonStringTable::empty(),
                &mut TypeTreeCache::new(),
                out,
                max_blob_bytes,
            )?;
            continue;
        }

        if bytes.starts_with(b"SARC")
            || bytes.starts_with(&YAZ0_MAGIC)
            || bytes.starts_with(b"#EMZ")
            || bytes.starts_with(&BAHS_MAGIC)
            || bytes.starts_with(b"MSHD")
            || bytes.windows(BNSH_MAGIC.len()).any(|w| w == BNSH_MAGIC)
        {
            scan_blob(&bytes, &member_label, out)?;
            continue;
        }

        let inline = extract_ue_inline_shaders(&bytes, &member_label, max_blob_bytes)?;
        out.extend(inline)?;
    }

    Ok(())
}

/// Opens an Unreal `.pak` (v4/v8/v11, optionally with a 32-byte AES-256 key) and streams its shaders.
pub fn scan_ue_pak<R: Read + Seek>(
    reader: R,
    label: &str,
    key: Option<&[u8; 32]>,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut pak = UePakReader::open_with_key(reader, key)?;
    if pak.first_unsupported_compression().is_some_and(|s| s.eq_ignore_ascii_case("Oodle")) {
        oodle::attach(&mut pak);
    }
    scan_ue_pak_reader(&mut pak, label, out, max_blob_bytes)
}

fn unity_pass_stage(stage: ShaderPassStage) -> Option<ShaderStage> {
    match stage {
        ShaderPassStage::Vertex => Some(ShaderStage::Vs),
        ShaderPassStage::Fragment => Some(ShaderStage::Ps),
        ShaderPassStage::Geometry => Some(ShaderStage::Gs),
        ShaderPassStage::Hull => Some(ShaderStage::Hs),
        ShaderPassStage::Domain => Some(ShaderStage::Ds),
        ShaderPassStage::RayTracing => None,
    }
}

struct UnityStageBlob {
    stage: ShaderStage,
    ctl: Vec<u8>,
    code: Vec<u8>,
}

fn parse_unity_multistage(code: &[u8]) -> Result<Option<Vec<UnityStageBlob>>, SplitError> {
    if code.len() < 0x60 {
        return Ok(None);
    }
    let mut h = [0i32; 24];
    for (idx, slot) in h.iter_mut().enumerate() {
        let Some(v) = i32_le(code, idx * 4) else {
            return Ok(None);
        };
        *slot = v;
    }

    let mut out = Vec::new();
    let mut max_end = 0x60usize;
    for (i, &st) in UNITY_NV_STAGES.iter().enumerate() {
        let off = h[6 + i];
        if off == -1 {
            continue;
        }
        let nctl = h[12 + i];
        let ncode = h[18 + i];
        if off < 0 || nctl <= 0 || ncode <= 0 {
            return Ok(None);
        }
        let a = 0x60usize.saturating_add(off as usize);
        let Some(ctl_end) = a.checked_add(nctl as usize) else {
            return Ok(None);
        };
        let Some(end) = ctl_end.checked_add(ncode as usize) else {
            return Ok(None);
        };
        if end > code.len() {
            return Ok(None);
        }
        let ctl = &code[a..ctl_end];
        let cd = &code[ctl_end..end];
        if check_shader(st, ctl, cd).is_some() {
            return Ok(None);
        }
        out.push(UnityStageBlob {
            stage: st,
            ctl: ctl.to_vec(),
            code: cd.to_vec(),
        });
        max_end = max_end.max(end);
    }

    if out.is_empty() || max_end != code.len() {
        return Ok(None);
    }
    Ok(Some(out))
}

fn collect_unity_legacy_pass_pairs(
    val: &TypeValue,
    legacy: &BTreeMap<(u32, u32), (ShaderStage, String, Vec<u8>)>,
    out: &mut ShaderCollector,
) {
    let Some(subshaders) = val
        .field("m_ParsedForm")
        .and_then(|pf| pf.field("m_SubShaders"))
        .and_then(TypeValue::as_array)
    else {
        return;
    };
    let platforms: Vec<u32> = legacy
        .keys()
        .map(|&(p, _)| p)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    for sub in subshaders {
        let Some(passes) = sub.field("m_Passes").and_then(TypeValue::as_array) else {
            continue;
        };
        for pass in passes {
            for &plat in &platforms {
                let mut vs_keys = Vec::new();
                let mut ps_map = BTreeMap::new();
                if let Some(sps) = pass
                    .field("progVertex")
                    .and_then(|p| p.field("m_SubPrograms"))
                    .and_then(TypeValue::as_array)
                {
                    for sp in sps {
                        if let Some(bi) = sp.field("m_BlobIndex").and_then(TypeValue::as_u32)
                            && let Some((ShaderStage::Vs, key, _)) = legacy.get(&(plat, bi))
                        {
                            vs_keys.push(key.clone());
                        }
                    }
                }
                if let Some(sps) = pass
                    .field("progFragment")
                    .and_then(|p| p.field("m_SubPrograms"))
                    .and_then(TypeValue::as_array)
                {
                    for sp in sps {
                        if let Some(bi) = sp.field("m_BlobIndex").and_then(TypeValue::as_u32)
                            && let Some((ShaderStage::Ps, key, code)) = legacy.get(&(plat, bi))
                        {
                            ps_map.insert(
                                key.clone(),
                                crate::dedup::DeduplicatedShader {
                                    source: String::new(),
                                    stage: ShaderStage::Ps,
                                    ctl: Vec::new(),
                                    code: code.clone(),
                                    sig: [0u8; 32],
                                    record_problem: None,
                                    kept: false,
                                },
                            );
                        }
                    }
                }
                if !vs_keys.is_empty() && !ps_map.is_empty() {
                    let cover = pixel_input_cover(&ps_map);
                    for v in &vs_keys {
                        for f in &cover {
                            out.add_pso_pair(v.clone(), f.clone());
                        }
                    }
                }
            }
        }
    }
}

fn scan_unity_serialized_inner(
    data: &[u8],
    label: &str,
    common: &CommonStringTable,
    trees: &mut TypeTreeCache,
    out: &mut ShaderCollector,
    defer_missing_shader_tree: bool,
) -> Result<bool, SplitError> {
    let sf = SerializedFile::parse(data, common, Some(&[CLASS_SHADER]), Some(trees))?;
    let mut deferred = false;

    for obj in &sf.objects {
        if sf.types[obj.type_index].class_id != CLASS_SHADER {
            continue;
        }
        if sf.types[obj.type_index].tree.is_none() {
            if defer_missing_shader_tree {
                deferred = true;
            }
            continue;
        }
        let val = sf.read_object(data, obj)?;
        let shader = ShaderAsset::from_type_value(obj.path_id, &val)?;
        let subs = shader.subprograms(DEFAULT_MAX_BLOB_BYTES)?;
        let mut legacy: BTreeMap<(u32, u32), (ShaderStage, String, Vec<u8>)> = BTreeMap::new();

        for sub in subs {
            let where_label = format!("{label}#{}#var{}.{}", shader.name, sub.platform, sub.blob_index);
            if sub.code.len() >= 0x14 && sub.code[0x10..0x14] == CTL_MAGIC {
                let nctl = i32_le(&sub.code, 8).unwrap_or(-1);
                let ncode = i32_le(&sub.code, 12).unwrap_or(-1);
                if nctl <= 0 || ncode <= 0 {
                    return Err(bad(&where_label, "invalid pre-2019.3 subprogram lengths"));
                }
                let end = 0x10usize
                    .checked_add(nctl as usize)
                    .and_then(|v| v.checked_add(ncode as usize))
                    .ok_or_else(|| bad(&where_label, "pre-2019.3 subprogram overflow"))?;
                if end != sub.code.len() {
                    return Err(bad(
                        &where_label,
                        format!(
                            "program code is {:#x} bytes, but control+code end at {end:#x}",
                            sub.code.len()
                        ),
                    ));
                }
                let ctl = &sub.code[0x10..0x10 + nctl as usize];
                let cd = &sub.code[0x10 + nctl as usize..end];
                let st = sub
                    .stage
                    .and_then(unity_pass_stage)
                    .or_else(|| glslc_stage(ctl, cd))
                    .ok_or_else(|| bad(&where_label, "cannot determine subprogram stage"))?;
                if let Some(why) = check_shader(st, ctl, cd) {
                    return Err(bad(&where_label, why));
                }
                let key = out.push(ExtractedShader {
                    source: where_label,
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: cd.to_vec(),
                })?;
                legacy.insert((sub.platform, sub.blob_index), (st, key, cd.to_vec()));
            } else if let Some(stages) = parse_unity_multistage(&sub.code)? {
                for s in stages {
                    out.push(ExtractedShader {
                        source: where_label.clone(),
                        stage: s.stage,
                        ctl: s.ctl,
                        code: s.code,
                    })?;
                }
            } else if sub.code.windows(4).any(|w| w == GLSLC_MAGIC) {
                out.extend(extract_glslc(&sub.code, &where_label, false)?)?;
            } else if sub.code.windows(4).any(|w| w == SPIRV_MAGIC) {
                for spv in extract_spirv_modules(&sub.code, &where_label)? {
                    out.push_spirv(spv);
                }
            }
        }

        if !legacy.is_empty() {
            collect_unity_legacy_pass_pairs(&val, &legacy, out);
        }
    }

    if !deferred {
        for ta in sf.text_assets(data)? {
            let ta_label = format!("{label}#{}", ta.name);
            if ta.script.windows(4).any(|w| w == GLSLC_MAGIC) {
                out.extend(extract_glslc(&ta.script, &ta_label, false)?)?;
            }
            if ta.script.windows(4).any(|w| w == SPIRV_MAGIC) {
                for spv in extract_spirv_modules(&ta.script, &ta_label)? {
                    out.push_spirv(spv);
                }
            }
        }
    }

    Ok(deferred)
}

/// Extracts `Shader` (class 48) subprograms and `TextAsset` (class 49) GLSLC/SPIR-V outputs
/// from a standalone Unity `SerializedFile`.
pub fn scan_unity_serialized(
    data: &[u8],
    label: &str,
    common: &CommonStringTable,
    trees: &mut TypeTreeCache,
    out: &mut ShaderCollector,
) -> Result<(), SplitError> {
    let _ = scan_unity_serialized_inner(data, label, common, trees, out, false)?;
    Ok(())
}

/// Streams a `UnityFS\0` bundle node-by-node (skipping `.resS`/`.resource` blobs),
/// extracting `Shader` (class 48) subprograms and `TextAsset` (class 49) GLSLC/SPIR-V outputs.
pub fn scan_unityfs<R: Read + Seek>(
    reader: R,
    label: &str,
    common: &CommonStringTable,
    trees: &mut TypeTreeCache,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut bundle = UnityFsReader::open(reader)?;
    let mut deferred: Vec<(String, Vec<u8>)> = Vec::new();
    let mut split_err: Option<SplitError> = None;

    bundle.visit_serialized_nodes(max_blob_bytes, |node_path, buf| {
        if split_err.is_some() {
            return Ok(());
        }
        let sf_label = if node_path.is_empty() {
            label.to_string()
        } else {
            format!("{label}:{node_path}")
        };
        match scan_unity_serialized_inner(&buf, &sf_label, common, trees, out, true) {
            Ok(true) => deferred.push((sf_label, buf)),
            Ok(false) => {}
            Err(e) => split_err = Some(e),
        }
        Ok(())
    })?;

    if let Some(e) = split_err {
        return Err(e);
    }

    for (sf_label, buf) in deferred {
        scan_unity_serialized(&buf, &sf_label, common, trees, out)?;
    }

    Ok(())
}

fn is_ushaderbytecode_v2_blob(d: &[u8], label: &str) -> bool {
    if d.len() < 28 || u32_le(d, 0) != Some(2) {
        return false;
    }
    if label.to_ascii_lowercase().ends_with(".ushaderbytecode") {
        return true;
    }
    ShaderCodeArchiveV2Reader::open(Cursor::new(d))
        .is_ok_and(|r| r.shader_count() > 0 && r.code_offset() <= d.len() as u64)
}

/// Scans an in-memory blob recursively (Zstd, Yaz0, NSO0, SARC, UnityFS, SerializedFile, UE .pak,
/// `.ushaderbytecode` v2, BNSH, BAHS, MSHD, GLSLC, inline UE), feeding `out`.
pub fn scan_blob(d: &[u8], label: &str, out: &mut ShaderCollector) -> Result<(), SplitError> {
    scan_blob_with_limit(d, label, out, DEFAULT_MAX_BLOB_BYTES)
}

// A GLSLC record may span chunks. Reassemble before scanning, with a single output budget.
fn decode_fzlc(data: &[u8], label: &str, limit: usize) -> Result<Vec<u8>, SplitError> {
    let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    if data.len() < 12 {
        return Err(bad(label, "short FZLC header"));
    }
    let count = word(4);
    let mut at = word(8);
    if at < 12 || at > data.len() || count > (at - 12) / 12 {
        return Err(bad(label, "invalid FZLC table"));
    }
    let mut output = Vec::new();
    for i in 0..count {
        let row = 12 + i * 12;
        let (stored, raw, next) = (word(row), word(row + 4), word(row + 8));
        if stored == 0 && raw == 0 {
            continue;
        }
        if stored == 0
            || stored > data.len() - at
            || raw > limit - output.len()
            || (i + 1 < count && next != at + stored)
        {
            return Err(bad(label, format!("invalid FZLC chunk {i}")));
        }
        let bytes = &data[at..at + stored];
        if stored == raw {
            output.extend_from_slice(bytes);
        } else {
            if !bytes.starts_with(&ZSTD_MAGIC) {
                return Err(bad(label, "missing FZLC Zstd frame"));
            }
            let decoded = zstd_decompress_with_limit(bytes, raw)?;
            if decoded.len() != raw {
                return Err(bad(label, "FZLC chunk size mismatch"));
            }
            output.extend_from_slice(&decoded);
        }
        at += stored;
    }
    Ok(output)
}

fn scan_blob_with_limit(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut budgets: Option<[usize; 2]> = None;
    scan_blob_inner(d, label, out, 0, &mut budgets, max_blob_bytes)
}

fn scan_sarc<R: Read + Seek>(
    reader: R,
    label: &str,
    limit: usize,
    mut visit: impl FnMut(&[u8], &str) -> Result<(), SplitError>,
) -> Result<(), SplitError> {
    let mut sarc = SarcReader::open(reader)?;
    for i in 0..sarc.entries().len() {
        let entry = sarc.entries()[i].clone();
        let bytes = sarc.open_entry(&entry)?.read_to_vec_bounded(limit)?;
        visit(&bytes, &format!("{label}/{}", entry.name))?;
    }
    Ok(())
}

// HAL .cmp and .cmpbin files begin with the decoded length and a standard frame. A word before
// a frame in other file types can be an unrelated hash, so check the extension too.
fn sized_frame(data: &[u8], label: &str) -> bool {
    data.len() >= 8
        && (data[4..8] == ZSTD_MAGIC || data[4..8] == archives::lz4_frame::MAGIC)
        && label.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("cmp") || ext.eq_ignore_ascii_case("cmpbin")
        })
}

fn scan_blob_inner(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    left: &mut Option<[usize; 2]>,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    if depth > NEST_DEPTH_LIMIT {
        return Err(bad(
            label,
            format!("archives nested more than {NEST_DEPTH_LIMIT} deep"),
        ));
    }

    let stored = d.len();
    if let Some(b) = left.as_mut() {
        if stored > b[0] {
            return Err(bad(
                label,
                format!("archive members add up to more than {NEST_DEPTH_LIMIT} times the file"),
            ));
        }
        b[0] -= stored;
    }

    if sized_frame(d, label) && !d.starts_with(&ZSTD_MAGIC) {
        let decoded = decode_sized_frame(d, label, depth, left, max_blob_bytes)?;
        scan_payload(Cow::Owned(decoded), label, out, depth + 1, left, max_blob_bytes)
    } else {
        scan_payload(Cow::Borrowed(d), label, out, depth, left, max_blob_bytes)
    }
}

// A size prefix applies only to the outer frame, never to another frame
// encountered while unwrapping it. Parallel scans use the same decoder.
fn decode_sized_frame(
    data: &[u8],
    label: &str,
    depth: usize,
    left: &mut Option<[usize; 2]>,
    max_blob_bytes: usize,
) -> Result<Vec<u8>, SplitError> {
    let size = u32_le(data, 0).unwrap() as usize;
    if depth >= NEST_DEPTH_LIMIT || size > max_blob_bytes
        || left.as_ref().is_some_and(|b| size > b[1])
    {
        return Err(bad(label, "size-prefixed frame exceeds archive budget"));
    }
    let frame = &data[4..];
    let decoded = if frame.starts_with(&ZSTD_MAGIC) {
        zstd_decompress_with_limit(frame, size)?
    } else {
        archives::lz4_frame::decompress(frame, size, max_blob_bytes)?
    };
    if decoded.len() != size {
        return Err(bad(label, "frame length differs from size prefix"));
    }
    if let Some(b) = left.as_mut() {
        b[1] -= size;
    }
    Ok(decoded)
}

fn scan_payload(
    mut payload: Cow<'_, [u8]>,
    label: &str,
    out: &mut ShaderCollector,
    mut cur_depth: usize,
    left: &mut Option<[usize; 2]>,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    loop {
        let cur = payload.as_ref();
        if cur.starts_with(&ZSTD_MAGIC) {
            if cur_depth + 1 > NEST_DEPTH_LIMIT {
                return Err(bad(
                    label,
                    format!("archives nested more than {NEST_DEPTH_LIMIT} deep"),
                ));
            }
            let exp_limit = match left.as_ref() {
                Some(b) => max_blob_bytes.min(b[1]),
                None => max_blob_bytes,
            };
            let dec = match zstd_decompress_with_limit(cur, exp_limit) {
                Ok(v) => v,
                Err(archives::ArchiveError::SizeLimitExceeded { .. })
                    if left.as_ref().is_some_and(|b| b[1] < max_blob_bytes) =>
                {
                    return Err(bad(
                        label,
                        format!(
                            "Zstd archive members expand to more than {NEST_DEPTH_LIMIT} times the file"
                        ),
                    ));
                }
                Err(e) => return Err(e.into()),
            };
            if let Some(b) = left.as_mut() {
                b[1] -= dec.len();
            }
            payload = Cow::Owned(dec);
            cur_depth += 1;
        } else if cur.starts_with(b"#EMZ") {
            // Dimps EMZ wraps a raw deflate stream. Charge nested members before inflating.
            if cur_depth + 1 > NEST_DEPTH_LIMIT {
                return Err(bad(
                    label,
                    format!("archives nested more than {NEST_DEPTH_LIMIT} deep"),
                ));
            }
            if cur.len() < 16 {
                return Err(bad(label, "truncated EMZ header"));
            }
            let size = u32_le(cur, 8).unwrap() as usize;
            let offset = u32_le(cur, 12).unwrap() as usize;
            if !(16..cur.len()).contains(&offset) {
                return Err(bad(label, "invalid EMZ stream offset"));
            }
            if size > max_blob_bytes || left.as_ref().is_some_and(|b| size > b[1]) {
                return Err(bad(label, "EMZ exceeds the archive expansion limit"));
            }
            let decoded = miniz_oxide::inflate::decompress_to_vec_with_limit(&cur[offset..], size)
                .map_err(|_| bad(label, "invalid EMZ deflate stream or length"))?;
            if decoded.len() != size || Some(crc32fast::hash(&decoded)) != u32_le(cur, 4) {
                return Err(bad(label, "EMZ length or CRC32 mismatch"));
            }
            if let Some(b) = left.as_mut() {
                b[1] -= size;
            }
            payload = Cow::Owned(decoded);
            cur_depth += 1;
        } else if cur.starts_with(&YAZ0_MAGIC) && cur.len() >= 16 {
            if cur_depth + 1 > NEST_DEPTH_LIMIT {
                return Err(bad(
                    label,
                    format!("archives nested more than {NEST_DEPTH_LIMIT} deep"),
                ));
            }
            if let Some(b) = left.as_mut() {
                let claimed = u32::from_be_bytes([cur[4], cur[5], cur[6], cur[7]]) as usize;
                if claimed > b[1] {
                    return Err(bad(
                        label,
                        format!("Yaz0 archive members expand to more than {NEST_DEPTH_LIMIT} times the file"),
                    ));
                }
                b[1] -= claimed;
            }
            let dec = decompress_slice_with_limit(cur, max_blob_bytes)?;
            payload = Cow::Owned(dec);
            cur_depth += 1;
        } else if cur.starts_with(&NSO_MAGIC) {
            if cur_depth + 1 > NEST_DEPTH_LIMIT {
                return Err(bad(
                    label,
                    format!("archives nested more than {NEST_DEPTH_LIMIT} deep"),
                ));
            }
            let exp_limit = match left.as_ref() {
                Some(b) => max_blob_bytes.min(b[1]),
                None => max_blob_bytes,
            };
            let img = match decompress_nso_image(cur, exp_limit) {
                Ok(v) => v,
                Err(archives::ArchiveError::SizeLimitExceeded { .. })
                    if left.as_ref().is_some_and(|b| b[1] < max_blob_bytes) =>
                {
                    return Err(bad(
                        label,
                        format!(
                            "NSO0 archive members expand to more than {NEST_DEPTH_LIMIT} times the file"
                        ),
                    ));
                }
                Err(e) => return Err(e.into()),
            };
            if let Some(b) = left.as_mut() {
                b[1] -= img.len();
            }
            payload = Cow::Owned(img);
            cur_depth += 1;
        } else {
            break;
        }
    }

    let data: &[u8] = payload.as_ref();
    if data.starts_with(b"FZLC") {
        let limit = left.as_ref().map_or(max_blob_bytes, |b| max_blob_bytes.min(b[1]));
        let decoded = decode_fzlc(data, label, limit)?;
        if let Some(b) = left {
            b[1] -= decoded.len();
        }
        out.extend(extract_glslc(&decoded, label, false)?)?;
        return Ok(());
    }
    if left.is_none() {
        *left = Some([
            NEST_DEPTH_LIMIT.saturating_mul(data.len()),
            NEST_DEPTH_LIMIT.saturating_mul(data.len()),
        ]);
    }

    if data.starts_with(b"CPCK") && label.to_ascii_lowercase().ends_with(".fxcb") {
        return cpck::scan(data, label, out, max_blob_bytes, &mut left.as_mut().unwrap()[1]);
    }
    if data.starts_with(b"PARC")
        && label
            .to_ascii_lowercase()
            .rsplit('.')
            .next()
            .is_some_and(|e| e.starts_with("par"))
    {
        return rgg::scan_parc(data, label, out, max_blob_bytes);
    }
    if data.starts_with(b"HSPK") {
        return fenrir::scan_hspk(data, label, out, max_blob_bytes);
    }
    if data.starts_with(&archives::arh::XBC1_MAGIC)
        || data.starts_with(&archives::arh::CMP_ZLIB_MAGIC)
        || (data.starts_with(b"HCPS")
            && data.len() >= 8
            && matches!(u32_le(data, 4), Some(1000 | 1010)))
    {
        return arh::scan_monolith_shaders(data, label, out, max_blob_bytes);
    }
    if phyre::is_phyre(data) {
        let programs = phyre::extract_phyre(data, label);
        if !programs.is_empty() {
            return out.extend(programs);
        }
    }
    if label.to_ascii_lowercase().ends_with(".zxnb") {
        return monogame::scan_zxnb(data, label, out, max_blob_bytes);
    }
    if data.starts_with(b"PK\x03\x04") {
        return zip::scan(Cursor::new(data), data.len() as u64, label, out, cur_depth, left, max_blob_bytes);
    }
    if data.starts_with(&archives::mtarc::MTARC_MAGIC) {
        return mtarc::scan_mtarc_reader(
            Cursor::new(data),
            data.len() as u64,
            label,
            out,
            max_blob_bytes,
        );
    }
    if data.len() >= 0x30 && data.starts_with(&archives::bea::BEA_MAGIC) {
        return bea::scan_bea_reader_with_budget(
            Cursor::new(data),
            data.len() as u64,
            label,
            out,
            cur_depth,
            left,
            max_blob_bytes,
        );
    }
    if data.starts_with(b"SARC") {
        return scan_sarc(Cursor::new(data),label,max_blob_bytes, |bytes, name| {
            scan_blob_inner(bytes,name,out,cur_depth+1,left,max_blob_bytes)
        });
    }

    if data.starts_with(&UNITYFS_MAGIC) {
        let mut trees = TypeTreeCache::new();
        return scan_unityfs(
            Cursor::new(data),
            label,
            &CommonStringTable::empty(),
            &mut trees,
            out,
            max_blob_bytes,
        );
    }

    if data.len() >= 48 && is_serialized(data) {
        let mut trees = TypeTreeCache::new();
        return scan_unity_serialized(data, label, &CommonStringTable::empty(), &mut trees, out);
    }

    if data.len() >= 0x2c && parse_pak_footer(&mut Cursor::new(data), data.len() as u64).is_ok() {
        return scan_ue_pak(Cursor::new(data), label, None, out, max_blob_bytes);
    }

    if is_ushaderbytecode_v2_blob(data, label) {
        return scan_ushaderbytecode_v2(Cursor::new(data), label, out, max_blob_bytes);
    }

    if data.starts_with(&BAHS_MAGIC) {
        let (shaders, vars) = extract_bahs(data, label)?;
        out.extend_bahs(shaders, vars)?;
        return Ok(());
    }

    if data.starts_with(b"MSHD") {
        out.extend(extract_mshd(data, label)?)?;
        return Ok(());
    }

    let mut bnsh_found = false;
    for pos in find_all(data, &BNSH_MAGIC) {
        if pos + 0x20 > data.len() {
            continue;
        }
        let size = u32_le(data, pos + 0x1c).unwrap_or(0) as usize;
        if pos.saturating_add(size) <= data.len()
            && data.get(pos + 0x60..pos + 0x64) == Some(&GRSC_MAGIC)
        {
            out.extend(extract_bnsh(data, pos, label)?)?;
            bnsh_found = true;
        }
    }

    if !bnsh_found && is_ue_inline_candidate(data, label) {
        let ue_inline = extract_ue_inline_shaders(data, label, max_blob_bytes)?;
        if !ue_inline.is_empty() {
            out.extend(ue_inline)?;
            return Ok(());
        }
    }
    out.extend(extract_glslc(data, label, false)?)?;
    if memchr::memmem::find(data, b"MGFX\x0a\x28").is_some() {
        let _ = monogame::scan_mgfx10(data, label, out)?;
    }
    if label.to_ascii_lowercase().ends_with(".nvn") {
        let ts = saber::extract_truesky_nvn(data, label);
        if !ts.is_empty() {
            out.extend(ts)?;
        }
    }
    if label.to_ascii_lowercase().ends_with(".sdc") {
        let _ = saber::scan_sdc(data, label, out, max_blob_bytes)?;
    }

    Ok(())
}

fn is_ue_inline_candidate(data: &[u8], label: &str) -> bool {
    const UE_PACKAGE_TAG: [u8; 4] = 0x9e2a_83c1u32.to_le_bytes();
    let lower = label.to_ascii_lowercase();
    if lower.ends_with(".uexp")
        || lower.ends_with(".uasset")
        || lower.ends_with(".umap")
        || lower.contains("globalshadercache")
        || lower.contains(".pak/")
        || lower.contains(".pak#")
    {
        return true;
    }
    memchr::memmem::find(data, &UE_PACKAGE_TAG).is_some() || memchr::memmem::find(data, b"LSLG").is_some()
}

fn is_known_non_shader_media_ext(rel: &str) -> bool {
    let Some(dot) = rel.rfind('.') else {
        return false;
    };
    let suffix = &rel[dot..];
    const EXTS: &[&str] = &[
        ".tfc",
        // Video
        ".bik", ".bk2", ".usm", ".webm", ".mp4", ".mkv", ".m4v", ".mov", ".avi", ".movie",
        // Audio / soundbanks
        ".wav", ".ogg", ".opus", ".mp3", ".flac", ".bnk", ".wem",
        ".bfstm", ".bwav", ".bfsar", ".bfgrp", ".bfwav", ".awb", ".acb", ".sdat",
        // Koei Tecmo KTSL streamed audio banks can exceed the loose shader file limit.
        ".ktsl2stbin",
        // Wwise soundbanks
        ".pck", ".pcsmt", ".pcbeb",
    ];
    EXTS.iter().any(|ext| suffix.eq_ignore_ascii_case(ext))
}

/// Scans a seekable stream (`File`, `RomFS` entry, `PFS0` entry, `NUP` file node, or an entry another
/// reader opens, such as a direct NSP's RomFS), streaming containers (`UnityFS`, UE `.pak`,
/// `.ushaderbytecode` v2, `SARC`) before enforcing `max_blob_bytes` on monolithic files.
pub fn scan_reader<R: Read + Seek>(
    reader: R,
    total_size: u64,
    rel: &str,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    if total_size == 0 || is_known_non_shader_media_ext(rel) {
        return Ok(());
    }
    let reader = archives::bounded::BoundedReader::new(reader, 0, total_size)?;
    scan_stream(reader, total_size, rel, label, out, max_blob_bytes, |mut r, prefix| {
        r.seek(SeekFrom::Start(prefix.len() as u64))?;
        let mut bytes = vec![0; total_size as usize];
        bytes[..prefix.len()].copy_from_slice(prefix);
        r.read_exact(&mut bytes[prefix.len()..])?;
        Ok(bytes)
    })
}

// Probe seekable containers before materializing a blob. A decoded NUP already owns it.
enum StreamKind {
    Zip,
    Cpk,
    Kpka,
    MtArc,
    Bea,
    Idrk,
    Ue3,
    Unity,
    Pak,
    ShaderArchive,
    Sarc,
    Loose,
}

// Use the same detection order for the NUP preflight and the actual scan.
// In particular, a large pak can have a different extension.
fn stream_kind<R: Read + Seek>(
    reader: &mut R, size: u64, rel: &str, head: &[u8], limit: usize,
) -> Result<StreamKind, SplitError> {
    if head.starts_with(b"PK\x03\x04") {
        return Ok(StreamKind::Zip);
    }
    if head.starts_with(&archives::cpk::CPK_MAGIC) {
        return Ok(StreamKind::Cpk);
    }
    if head.starts_with(&archives::kpka::KPKA_MAGIC) {
        return Ok(StreamKind::Kpka);
    }
    if head.starts_with(&archives::mtarc::MTARC_MAGIC) {
        return Ok(StreamKind::MtArc);
    }
    if head.starts_with(&archives::bea::BEA_MAGIC) {
        return Ok(StreamKind::Bea);
    }
    if head.starts_with(&archives::ktgl::IDRK_MAGIC)
        || head.starts_with(&archives::ktgl::PDRK_MAGIC)
    {
        return Ok(StreamKind::Idrk);
    }
    if head.starts_with(&UNITYFS_MAGIC) {
        return Ok(StreamKind::Unity);
    }
    if size >= 0x2c && !sized_frame(head, rel) && parse_pak_footer(reader, size).is_ok() {
        return Ok(StreamKind::Pak);
    }
    if head.starts_with(&archives::ue3::BMSG_MAGIC) || archives::ue3::is_ue3_package_head(head) {
        return Ok(StreamKind::Ue3);
    }
    if head.starts_with(&archives::phyre_kit::KIT_MAGIC) {   // one with parts never comes here: its walk reads it (phyre::KitArchives)
        return Err(bad(rel, "kit! index has no parts beside it"));
    }
    let ext = rel.rsplit_once('.').map_or("", |(_, ext)| ext);
    if ext.eq_ignore_ascii_case("ushaderbytecode")
        || (size >= 28 && head.starts_with(&2u32.to_le_bytes())
            && ShaderCodeArchiveV2Reader::open(reader).is_ok_and(|r| r.shader_count() > 0))
    {
        return Ok(StreamKind::ShaderArchive);
    }
    if head.starts_with(b"SARC") {
        return Ok(StreamKind::Sarc);
    }
    if ext.eq_ignore_ascii_case("cpk") && head.starts_with(&0xa1b2c3d4u32.to_le_bytes()) {
        return Err(bad(rel, "D3 CPK container is not yet supported by Rust shader-split"));
    }
    check_blob_limit(rel, size, limit)?;
    Ok(StreamKind::Loose)
}

fn check_blob_limit(rel: &str, size: u64, limit: usize) -> Result<(), SplitError> {
    if size > limit as u64 {
        return Err(bad(rel, format!("file size {size} exceeds bounded scan limit {limit}")));
    }
    Ok(())
}

/// The first four bytes of a file, `None` when it has fewer.
fn read_head4(r: &mut (impl Read + ?Sized)) -> Result<Option<[u8; 4]>, SplitError> {
    let mut head = Vec::with_capacity(4);
    r.take(4).read_to_end(&mut head)?;
    Ok(head.try_into().ok())
}

fn scan_stream<R: Read + Seek>(
    mut reader: R,
    total_size: u64,
    rel: &str,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
    into_bytes: impl FnOnce(R, &[u8]) -> Result<Vec<u8>, SplitError>,
) -> Result<(), SplitError> {
    if total_size == 0 || is_known_non_shader_media_ext(rel) {
        return Ok(());
    }
    let mut head = [0u8; 16];
    let head_len = total_size.min(head.len() as u64) as usize;
    reader.read_exact(&mut head[..head_len])?;

    let kind = stream_kind(&mut reader, total_size, rel, &head[..head_len], max_blob_bytes)?;
    if !matches!(kind, StreamKind::Loose | StreamKind::Zip) {
        reader.seek(SeekFrom::Start(0))?;
    }
    match kind {
        StreamKind::Zip => {
            let budget = usize::try_from(total_size).unwrap_or(usize::MAX)
                .saturating_mul(NEST_DEPTH_LIMIT).max(max_blob_bytes);
            return zip::scan(reader, total_size, label, out, 0, &mut Some([budget; 2]), max_blob_bytes);
        }
        StreamKind::Cpk => {
            return cpk::scan_cpk_reader(reader, label, out, max_blob_bytes, None);
        }
        StreamKind::Kpka => {
            return kpka::scan_kpka_entries(reader, total_size, label, out, max_blob_bytes, None);
        }
        StreamKind::MtArc => {
            return mtarc::scan_mtarc_reader(reader, total_size, label, out, max_blob_bytes);
        }
        StreamKind::Bea => {
            return bea::scan_bea_reader(reader, total_size, label, out, 0, max_blob_bytes);
        }
        StreamKind::Idrk => {
            return ktgl::scan_idrk_reader(&mut reader, total_size, label, out, max_blob_bytes);
        }
        StreamKind::Ue3 => {
            return ue3::scan_ue3_reader(&mut reader, total_size, label, out, max_blob_bytes);
        }
        StreamKind::Unity => return scan_unityfs(
            reader, label, &CommonStringTable::empty(), &mut TypeTreeCache::new(), out, max_blob_bytes,
        ),
        StreamKind::Pak => return scan_ue_pak(reader, label, None, out, max_blob_bytes),
        StreamKind::ShaderArchive => return scan_ushaderbytecode_v2(reader, label, out, max_blob_bytes),
        StreamKind::Sarc => return scan_sarc(reader, label, max_blob_bytes, |bytes, name| {
            scan_blob_with_limit(bytes, name, out, max_blob_bytes)
        }),
        StreamKind::Loose => {}
    }

    let buf = into_bytes(reader, &head[..head_len])?;
    if rel.to_ascii_lowercase().ends_with(".zl_") {
        if let Some(decoded) = archives::ktgl::decompress_kt_zl(&buf, max_blob_bytes)? {
            drop(buf);
            return scan_blob_with_limit(&decoded, label, out, max_blob_bytes);
        }
    }
    if linkdata::loose(rel, &buf) {
        let mut buf = buf;
        let (data, base) = linkdata::decode_for_scan(&mut buf, label, max_blob_bytes, false)?;
        return linkdata::scan(&data, base, label, out, max_blob_bytes);
    }
    if head_len >= 4 && head[0..4] == ZSTD_MAGIC {
        // Decompress Zstd within `max_blob_bytes` and drop the compressed buffer before scanning.
        let decoded = zstd_decompress_with_limit(&buf, max_blob_bytes)?;
        drop(buf);
        return scan_blob_with_limit(&decoded, label, out, max_blob_bytes);
    }
    if head_len >= 4 && head[0..4] == NSO_MAGIC {
        // Decompress NSO0 within `max_blob_bytes` and drop the raw NSO buffer before scanning.
        let image = decompress_nso_image(&buf, max_blob_bytes)?;
        drop(buf);
        if label == "main" {
            out.start_main();
        }
        scan_blob_with_limit(&image, label, out, max_blob_bytes)?;
        if label == "main" {
            scan_tfxo_streams(&image, label, out, max_blob_bytes)?;   // after main's own records, as split_once reads main
            rgg::scan_sllz_streams(&image, label, out, max_blob_bytes)?;
            fenrir::scan_nsgz_streams(&image, label, out, max_blob_bytes)?;
            raw::scan_loose(&image, label, out)?;   // last: it leaves out what the others took
        }
        return Ok(());
    }
    if buf.starts_with(&GFPAK_MAGIC) {
        return scan_gfpak(&buf, label, out, max_blob_bytes);
    }
    if head_len >= 16 && head[0..4] == YAZ0_MAGIC {
        // Decompress Yaz0 within `max_blob_bytes` and drop the compressed buffer before scanning.
        let decoded = decompress_slice_with_limit(&buf, max_blob_bytes)?;
        drop(buf);
        return scan_blob_with_limit(&decoded, label, out, max_blob_bytes);
    }

    scan_blob_with_limit(&buf, label, out, max_blob_bytes)
}

/// Scans a file on disk under `label` (the source the tables name, e.g. `main` for an ExeFS's main).
pub fn scan_file_path_with_label(
    path: &Path,
    rel: &str,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let meta = std::fs::metadata(path)?;
    let f = BufReader::new(File::open(path)?);
    scan_reader(f, meta.len(), rel, label, out, max_blob_bytes)
}

/// Scans a single file on disk using streaming decompression/readers and bounded member reads.
pub fn scan_file_path(
    path: &Path,
    rel: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let label = format!("/{rel}");
    scan_file_path_with_label(path, rel, &label, out, max_blob_bytes)
}

/// Streams a directory tree (`RomFS` folder or dump root with `exefs/` + `romfs/`),
/// scanning each file in deterministic POSIX `/` order.
pub fn scan_directory(
    romfs_dir: &Path,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let romfs_sub = romfs_dir.join("romfs");
    let exefs_sub = romfs_dir.join("exefs");
    if romfs_sub.is_dir() && exefs_sub.is_dir() && exefs_sub.join("main").is_file() {
        let mut exefs_files = Vec::new();
        collect_files_recursive(&exefs_sub, &exefs_sub, &mut exefs_files)?;
        exefs_files.sort_by(|a, b| a.1.cmp(&b.1));
        for (abs, rel) in exefs_files {
            let label = if rel == "main" {
                "main".to_string()
            } else {
                format!("main/{rel}")
            };
            scan_file_path_with_label(&abs, &rel, &label, out, max_blob_bytes)?;
        }

        let mut romfs_files = Vec::new();
        collect_files_recursive(&romfs_sub, &romfs_sub, &mut romfs_files)?;
        romfs_files.sort_by(|a, b| a.1.cmp(&b.1));
        scan_directory_file_list(&romfs_files, out, max_blob_bytes)?;
        return Ok(());
    }

    let mut files = Vec::new();
    collect_files_recursive(romfs_dir, romfs_dir, &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    scan_directory_file_list(&files, out, max_blob_bytes)
}

fn kpka_merge_entries(
    view: &mut HashMap<u64, (usize, archives::kpka::KpkaEntry)>,
    file_idx: usize,
    entries: &[archives::kpka::KpkaEntry],
) {
    for &e in entries {
        view.insert(e.hash, (file_idx, e));
    }
}

fn kpka_group_by_file(
    view: HashMap<u64, (usize, archives::kpka::KpkaEntry)>,
) -> BTreeMap<usize, Vec<archives::kpka::KpkaEntry>> {
    let mut by_file: BTreeMap<usize, Vec<archives::kpka::KpkaEntry>> = BTreeMap::new();
    for (idx, entry) in view.into_values() {
        by_file.entry(idx).or_default().push(entry);
    }
    for ents in by_file.values_mut() {
        ents.sort_by_key(|e| e.offset);
    }
    by_file
}

fn scan_directory_file_list(
    files: &[(std::path::PathBuf, String)],
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let pkh_index = saber::index_pkh(files.iter().map(|(_, rel)| rel.as_str()));
    let ard_index = arh::index_ard(files.iter().map(|(_, rel)| rel.as_str()));
    let bhd5_index = bdt::index_bhd5(files.iter().map(|(_, rel)| rel.as_str()));
    let trpfd_index = trinity::index_trpfd(files.iter().map(|(_, rel)| rel.as_str()));
    let mut paired_pkh: HashSet<usize> = HashSet::new();
    let mut paired_arh: HashSet<usize> = HashSet::new();
    let mut paired_ard: HashSet<usize> = HashSet::new();
    let mut paired_bdt: HashSet<usize> = HashSet::new();
    let mut paired_trinity: HashSet<usize> = HashSet::new();
    let mut kpka_view: HashMap<u64, (usize, archives::kpka::KpkaEntry)> = HashMap::new();
    let mut kpka_files: HashSet<usize> = HashSet::new();

    for (idx, (path, rel)) in files.iter().enumerate() {
        if rel.len() >= 4 && rel[rel.len() - 4..].eq_ignore_ascii_case(".pak") {
            let mut head = [0u8; 4];
            let is_kpka = File::open(path)
                .and_then(|mut f| f.read(&mut head))
                .is_ok_and(|n| n == 4 && head == archives::kpka::KPKA_MAGIC);
            if is_kpka {
                let meta = std::fs::metadata(path)?;
                let reader = BufReader::new(File::open(path)?);
                let pak = archives::kpka::KpkaReader::open(reader, meta.len())?;
                kpka_merge_entries(&mut kpka_view, idx, pak.entries());
                kpka_files.insert(idx);
            }
        }
    }
    for (idx, ents) in kpka_group_by_file(kpka_view) {
        let (path, rel) = &files[idx];
        let meta = std::fs::metadata(path)?;
        let reader = BufReader::new(File::open(path)?);
        let label = format!("/{rel}");
        kpka::scan_kpka_entries(reader, meta.len(), &label, out, max_blob_bytes, Some(&ents))?;
    }

    for (bdt_idx, (bdt_path, bdt_rel)) in files.iter().enumerate() {
        let Some(bhd_key) = bdt::bhd5_sibling_key(bdt_rel) else {
            continue;
        };
        let Some(&bhd_idx) = bhd5_index.get(&bhd_key) else {
            continue;
        };
        let mut head = [0u8; 4];
        let is_bdf3 = File::open(bdt_path)
            .and_then(|mut f| f.read(&mut head))
            .is_ok_and(|n| n == 4 && head == archives::bdt::BDF3_MAGIC);
        if !is_bdf3 {
            continue;
        }
        let (bhd_path, _) = &files[bhd_idx];
        let bhd_meta = std::fs::metadata(bhd_path)?;
        let bdt_meta = std::fs::metadata(bdt_path)?;
        let bhd_r = BufReader::new(File::open(bhd_path)?);
        let bdt_r = BufReader::new(File::open(bdt_path)?);
        let label = format!("/{bdt_rel}");
        bdt::scan_bdt_with_bhd5_reader(
            bhd_r,
            bhd_meta.len(),
            bdt_r,
            bdt_meta.len(),
            &label,
            out,
            max_blob_bytes,
        )?;
        paired_bdt.insert(bdt_idx);
        paired_bdt.insert(bhd_idx);
    }

    for (fs_idx, (fs_path, fs_rel)) in files.iter().enumerate() {
        let Some(fd_key) = trinity::trpfd_sibling_key(fs_rel) else {
            continue;
        };
        let Some(&fd_idx) = trpfd_index.get(&fd_key) else {
            continue;
        };
        let mut head = [0u8; 8];
        let is_onepack = File::open(fs_path)
            .and_then(|mut f| f.read(&mut head))
            .is_ok_and(|n| n == 8 && head == archives::trinity::ONEPACK_MAGIC);
        if !is_onepack {
            continue;
        }
        let (fd_path, _) = &files[fd_idx];
        let fd_meta = std::fs::metadata(fd_path)?;
        check_blob_limit(&files[fd_idx].1, fd_meta.len(), max_blob_bytes)?;
        let fd_bytes = std::fs::read(fd_path)?;
        let fs_meta = std::fs::metadata(fs_path)?;
        let fs_r = BufReader::new(File::open(fs_path)?);
        let label = format!("/{fs_rel}");
        let report = trinity::scan_trinity_reader(
            &fd_bytes,
            fs_r,
            fs_meta.len(),
            &label,
            out,
            0,
            max_blob_bytes,
        )?;
        if report.lost_count > 0 {
            if let Some(first) = &report.first_lost {
                eprintln!("[RED] {label}: {} unreadable Trinity file(s); first: {first}", report.lost_count);
            }
        }
        paired_trinity.insert(fs_idx);
        paired_trinity.insert(fd_idx);
    }

    // Pre-pair .arh/.ard case-insensitively before scanning so uppercase `.ARH` is never visited
    // before its sibling `.ard`, and fail closed on orphan ARH1/ARH2 indexes without an `.ard`.
    for (arh_rel_idx, (arh_path, arh_rel)) in files.iter().enumerate() {
        let Some(ard_key) = arh::ard_sibling_key(arh_rel) else {
            continue;
        };
        let mut head = [0u8; 4];
        let is_arh = File::open(arh_path)
            .and_then(|mut f| f.read(&mut head))
            .is_ok_and(|n| n == 4 && archives::arh::is_arh_head(&head));
        if !is_arh {
            continue;
        }
        let Some(&ard_idx) = ard_index.get(&ard_key) else {
            return Err(bad(
                format!("/{arh_rel}"),
                format!("{arh_rel}: ARH index has no ARD data file"),
            ));
        };
        let arh_meta = std::fs::metadata(arh_path)?;
        if arh_meta.len() > max_blob_bytes as u64 {
            return Err(bad(
                format!("/{arh_rel}"),
                format!("ARH index size {} exceeds bounded scan limit {max_blob_bytes}", arh_meta.len()),
            ));
        }
        let arh_bytes = std::fs::read(arh_path)?;
        let (ard_path, ard_rel) = &files[ard_idx];
        let ard_meta = std::fs::metadata(ard_path)?;
        let mut ard_file = BufReader::new(File::open(ard_path)?);
        let label = format!("/{ard_rel}");
        arh::scan_arh_ard_reader(
            &arh_bytes,
            &mut ard_file,
            ard_meta.len(),
            &label,
            out,
            max_blob_bytes,
        )?;
        paired_arh.insert(arh_rel_idx);
        paired_ard.insert(ard_idx);
    }
    let kits = phyre::KitArchives::find(files.iter().map(|(_, rel)| rel.as_str()), |i| {
        read_head4(&mut File::open(&files[i].0)?)
    })?;
    for (idx, (abs, rel)) in files.iter().enumerate() {
        if paired_pkh.contains(&idx)
            || paired_arh.contains(&idx)
            || paired_ard.contains(&idx)
            || paired_bdt.contains(&idx)
            || paired_trinity.contains(&idx)
            || kpka_files.contains(&idx)
            || kits.is_part(idx)
            || is_known_non_shader_media_ext(rel)
        {
            continue;
        }
        if let Some(parts) = kits.parts(idx) {
            check_blob_limit(rel, std::fs::metadata(abs)?.len(), max_blob_bytes)?;
            let mut kit = phyre::KitScan::new(&std::fs::read(abs)?, &format!("/{rel}"))?;
            for (part, i) in kit.parts(parts)? {
                let f = File::open(&files[i].0)?;
                let len = f.metadata()?.len();
                kit.scan_part(part, &mut BufReader::new(f), len, out, max_blob_bytes)?;
            }
            continue;
        }
        if let Some(pkh_key) = saber::pkh_sibling_key(rel) {
            if let Some(&pkh_idx) = pkh_index.get(&pkh_key) {
                let pkh_path = &files[pkh_idx].0;
                let pkh_meta = std::fs::metadata(pkh_path)?;
                if pkh_meta.len() <= max_blob_bytes as u64 {
                    let pkh_bytes = std::fs::read(pkh_path)?;
                    if pkh_bytes.starts_with(b"PKH\0") {
                        paired_pkh.insert(pkh_idx);
                        let pk_meta = std::fs::metadata(abs)?;
                        let mut pk_file = BufReader::new(File::open(abs)?);
                        let label = format!("/{rel}");
                        saber::scan_pk_pkh_reader(
                            &mut pk_file,
                            pk_meta.len(),
                            &pkh_bytes,
                            &label,
                            out,
                            max_blob_bytes,
                        )?;
                        continue;
                    }
                }
            }
        }
        scan_file_path(abs, rel, out, max_blob_bytes)?;
    }
    Ok(())
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(std::path::PathBuf, String)>,
) -> Result<(), SplitError> {
    for ent in std::fs::read_dir(dir)? {
        let ent = ent?;
        let p = ent.path();
        if p.is_dir() {
            collect_files_recursive(root, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((p, rel));
        }
    }
    Ok(())
}

/// Streams through a Switch `RomFsReader` entry-by-entry without loading unrelated files into RAM.
pub fn scan_switch_romfs<R: Read + Seek>(
    romfs: &mut RomFsReader<R>,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut entries = Vec::new();
    romfs.walk_files(|rel, entry| {
        entries.push((rel.to_string(), entry.clone()));
        Ok(())
    })?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let pkh_index = saber::index_pkh(entries.iter().map(|(rel, _)| rel.as_str()));
    let ard_index = arh::index_ard(entries.iter().map(|(rel, _)| rel.as_str()));
    let bhd5_index = bdt::index_bhd5(entries.iter().map(|(rel, _)| rel.as_str()));
    let trpfd_index = trinity::index_trpfd(entries.iter().map(|(rel, _)| rel.as_str()));
    let mut paired_pkh: HashSet<usize> = HashSet::new();
    let mut paired_arh: HashSet<usize> = HashSet::new();
    let mut paired_ard: HashSet<usize> = HashSet::new();
    let mut paired_bdt: HashSet<usize> = HashSet::new();
    let mut paired_trinity: HashSet<usize> = HashSet::new();
    let mut kpka_view: HashMap<u64, (usize, archives::kpka::KpkaEntry)> = HashMap::new();
    let mut kpka_files: HashSet<usize> = HashSet::new();

    for (idx, (rel, entry)) in entries.iter().enumerate() {
        if entry.size >= 16 && rel.len() >= 4 && rel[rel.len() - 4..].eq_ignore_ascii_case(".pak") {
            let mut head = [0u8; 4];
            romfs.open_entry(entry)?.read_exact(&mut head)?;
            if head == archives::kpka::KPKA_MAGIC {
                let reader = BufReader::new(romfs.open_entry(entry)?);
                let pak = archives::kpka::KpkaReader::open(reader, entry.size)?;
                kpka_merge_entries(&mut kpka_view, idx, pak.entries());
                kpka_files.insert(idx);
            }
        }
    }
    for (idx, ents) in kpka_group_by_file(kpka_view) {
        let (rel, entry) = &entries[idx];
        let reader = BufReader::new(romfs.open_entry(entry)?);
        let label = format!("/{rel}");
        kpka::scan_kpka_entries(reader, entry.size, &label, out, max_blob_bytes, Some(&ents))?;
    }

    for (bdt_idx, (bdt_rel, bdt_entry)) in entries.iter().enumerate() {
        let Some(bhd_key) = bdt::bhd5_sibling_key(bdt_rel) else {
            continue;
        };
        let Some(&bhd_idx) = bhd5_index.get(&bhd_key) else {
            continue;
        };
        if bdt_entry.size < 4 {
            continue;
        }
        let mut head = [0u8; 4];
        romfs.open_entry(bdt_entry)?.read_exact(&mut head)?;
        if head != archives::bdt::BDF3_MAGIC {
            continue;
        }
        let (bhd_rel, bhd_entry) = &entries[bhd_idx];
        check_blob_limit(bhd_rel, bhd_entry.size, max_blob_bytes)?;
        let mut bhd_bytes = vec![0u8; bhd_entry.size as usize];
        romfs.open_entry(bhd_entry)?.read_exact(&mut bhd_bytes)?;
        let bhd_entries = archives::bdt::parse_bhd5(&bhd_bytes)?;
        let bdt_r = BufReader::new(romfs.open_entry(bdt_entry)?);
        let label = format!("/{bdt_rel}");
        bdt::scan_bdt_entries_reader(
            bdt_r,
            bdt_entry.size,
            bhd_entries,
            &label,
            out,
            max_blob_bytes,
        )?;
        paired_bdt.insert(bdt_idx);
        paired_bdt.insert(bhd_idx);
    }

    for (fs_idx, (fs_rel, fs_entry)) in entries.iter().enumerate() {
        let Some(fd_key) = trinity::trpfd_sibling_key(fs_rel) else {
            continue;
        };
        let Some(&fd_idx) = trpfd_index.get(&fd_key) else {
            continue;
        };
        if fs_entry.size < 8 {
            continue;
        }
        let mut head = [0u8; 8];
        romfs.open_entry(fs_entry)?.read_exact(&mut head)?;
        if head != archives::trinity::ONEPACK_MAGIC {
            continue;
        }
        let (fd_rel, fd_entry) = &entries[fd_idx];
        check_blob_limit(fd_rel, fd_entry.size, max_blob_bytes)?;
        let mut fd_bytes = vec![0u8; fd_entry.size as usize];
        romfs.open_entry(fd_entry)?.read_exact(&mut fd_bytes)?;
        let fs_r = BufReader::new(romfs.open_entry(fs_entry)?);
        let label = format!("/{fs_rel}");
        let report = trinity::scan_trinity_reader(
            &fd_bytes,
            fs_r,
            fs_entry.size,
            &label,
            out,
            0,
            max_blob_bytes,
        )?;
        if report.lost_count > 0 {
            if let Some(first) = &report.first_lost {
                eprintln!("[RED] {label}: {} unreadable Trinity file(s); first: {first}", report.lost_count);
            }
        }
        paired_trinity.insert(fs_idx);
        paired_trinity.insert(fd_idx);
    }

    for (arh_idx, (arh_rel, arh_entry)) in entries.iter().enumerate() {
        let Some(ard_key) = arh::ard_sibling_key(arh_rel) else {
            continue;
        };
        if arh_entry.size < 4 {
            continue;
        }
        let mut head = [0u8; 4];
        romfs.open_entry(arh_entry)?.read_exact(&mut head)?;
        if !archives::arh::is_arh_head(&head) {
            continue;
        }
        let Some(&ard_idx) = ard_index.get(&ard_key) else {
            return Err(bad(
                format!("/{arh_rel}"),
                format!("{arh_rel}: ARH index has no ARD data file"),
            ));
        };
        check_blob_limit(arh_rel, arh_entry.size, max_blob_bytes)?;
        let mut arh_bytes = vec![0u8; arh_entry.size as usize];
        romfs.open_entry(arh_entry)?.read_exact(&mut arh_bytes)?;
        let (ard_rel, ard_entry) = &entries[ard_idx];
        let mut bounded = BufReader::new(romfs.open_entry(ard_entry)?);
        let label = format!("/{ard_rel}");
        arh::scan_arh_ard_reader(
            &arh_bytes,
            &mut bounded,
            ard_entry.size,
            &label,
            out,
            max_blob_bytes,
        )?;
        paired_arh.insert(arh_idx);
        paired_ard.insert(ard_idx);
    }

    let kits = phyre::KitArchives::find(entries.iter().map(|(rel, _)| rel.as_str()), |i| {
        read_head4(&mut romfs.open_entry(&entries[i].1)?)
    })?;
    for (idx, (rel, entry)) in entries.iter().enumerate() {
        if paired_pkh.contains(&idx)
            || paired_arh.contains(&idx)
            || paired_ard.contains(&idx)
            || paired_bdt.contains(&idx)
            || paired_trinity.contains(&idx)
            || kpka_files.contains(&idx)
            || kits.is_part(idx)
            || is_known_non_shader_media_ext(rel)
        {
            continue;
        }
        let label = format!("/{rel}");
        if let Some(parts) = kits.parts(idx) {
            check_blob_limit(rel, entry.size, max_blob_bytes)?;
            let mut index = vec![0u8; entry.size as usize];
            romfs.open_entry(entry)?.read_exact(&mut index)?;
            let mut kit = phyre::KitScan::new(&index, &label)?;
            for (part, i) in kit.parts(parts)? {
                let e = &entries[i].1;
                kit.scan_part(part, &mut BufReader::new(romfs.open_entry(e)?), e.size, out, max_blob_bytes)?;
            }
            continue;
        }
        if let Some(pkh_key) = saber::pkh_sibling_key(rel) {
            if let Some(&pkh_idx) = pkh_index.get(&pkh_key) {
                let pkh_entry = &entries[pkh_idx].1;
                if pkh_entry.size <= max_blob_bytes as u64 {
                    let mut pkh_bytes = vec![0u8; pkh_entry.size as usize];
                    romfs.open_entry(pkh_entry)?.read_exact(&mut pkh_bytes)?;
                    if pkh_bytes.starts_with(b"PKH\0") {
                        paired_pkh.insert(pkh_idx);
                        let mut bounded = BufReader::new(romfs.open_entry(entry)?);
                        saber::scan_pk_pkh_reader(
                            &mut bounded,
                            entry.size,
                            &pkh_bytes,
                            &label,
                            out,
                            max_blob_bytes,
                        )?;
                        continue;
                    }
                }
            }
        }
        let bounded = BufReader::new(romfs.open_entry(entry)?);
        scan_reader(bounded, entry.size, rel, &label, out, max_blob_bytes)?;
    }
    Ok(())
}

/// Streams through a `Pfs0Reader` entry-by-entry (e.g. ExeFS / partition files).
pub fn scan_pfs0<R: Read + Seek>(
    pfs0: &mut Pfs0Reader<R>,
    prefix: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut entries = pfs0.entries().to_vec();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in entries {
        let label = if prefix.is_empty() {
            entry.name.clone()
        } else {
            format!("{prefix}/{}", entry.name)
        };
        let bounded = BufReader::new(pfs0.open_entry(&entry)?);
        scan_reader(bounded, entry.size, &entry.name, &label, out, max_blob_bytes)?;
    }
    Ok(())
}

/// Streams raw (`codec == 0`) and Zstd-compressed (`codec == 1`) files from a NUP package subtree (`Romfs` or `Exefs`) via `Read + Seek`.
pub fn scan_nup_subtree<R: Read + Seek>(
    nup: &mut NupReader<R>,
    pkg: &NupPackage,
    subtree: NupSubtree,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    scan_nup_subtree_prefixed(nup, pkg, subtree, None, out, max_blob_bytes)
}

/// Streams raw (`codec == 0`) and Zstd-compressed (`codec == 1`) files from a NUP package subtree (`Romfs` or `Exefs`) via `Read + Seek`,
/// using `label_prefix` (for example `"/aoc/8"`) when provided instead of the default `"main"` / `""` root prefix.
pub fn scan_nup_subtree_prefixed<R: Read + Seek>(
    nup: &mut NupReader<R>,
    pkg: &NupPackage,
    subtree: NupSubtree,
    label_prefix: Option<&str>,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    scan_nup_subtree_with_workers(nup, pkg, subtree, label_prefix, out, max_blob_bytes, 1)
}

/// Respect the packer's per-job CPU and memory plan. Keep a single reader even
/// for picked files and join all scoped threads before the translator starts.
pub fn scan_nup_subtree_with_workers<R: Read + Seek>(
    nup: &mut NupReader<R>,
    pkg: &NupPackage,
    subtree: NupSubtree,
    label_prefix: Option<&str>,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
    workers: usize,
) -> Result<(), SplitError> {
    let start_dir = match subtree {
        NupSubtree::Root => pkg.root_dir,
        NupSubtree::Exefs => pkg.exefs_dir,
        NupSubtree::Romfs => pkg.romfs_dir,
    };
    if start_dir == archives::nup::NUP_NONE {
        return Ok(());
    }

    // Collect (rel_path, NupFileRecord) incrementally with bounded stack.
    let mut files = Vec::new();
    let mut stack = vec![(String::new(), start_dir)];
    while let Some((prefix, dir_id)) = stack.pop() {
        for node in nup.list_dir_nodes(dir_id)? {
            match node {
                NupNode::Dir(sub) => {
                    let sub_rel = if prefix.is_empty() {
                        sub.name
                    } else {
                        format!("{prefix}/{}", sub.name)
                    };
                    stack.push((sub_rel, sub.id));
                }
                NupNode::File(f) => {
                    let f_rel = if prefix.is_empty() {
                        f.name.clone()
                    } else {
                        format!("{prefix}/{}", f.name)
                    };
                    files.push((f_rel, f));
                }
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    // ExeFS carries main-module state across files. Avoid copying a large
    // selected-key set into every worker for partial splits.
    let parallel = workers > 1 && subtree == NupSubtree::Romfs
        && out.config().selected_keys.is_none()
        && (files.iter().any(|(rel, _)| linkdata::index_name(rel).is_some())
            || files.iter().filter(|(rel, f)| parallel::candidate(rel, f.size, max_blob_bytes))
                .nth(1).is_some());
    if !parallel {
        return scan_nup_files(nup, &files, subtree, label_prefix, out, max_blob_bytes, None);
    }
    rayon::ThreadPoolBuilder::new()
        .num_threads(workers.min(4))
        .thread_name(|i| format!("shader-split-{i}"))
        .build_scoped(|thread| thread.run(), |pool| {
            pool.in_place_scope_fifo(|scope| {
                scan_nup_files(nup, &files, subtree, label_prefix, out, max_blob_bytes, Some(scope))
            })
        })
        .map_err(|e| bad("NUP shader workers", e.to_string()))?
}

fn scan_nup_files<R: Read + Seek>(
    nup: &mut NupReader<R>,
    files: &[(String, archives::nup::NupFileRecord)],
    subtree: NupSubtree,
    label_prefix: Option<&str>,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
    pool: Option<&rayon::ScopeFifo<'_>>,
) -> Result<(), SplitError> {
    let mut batch = parallel::Batch::default();
    let pkh_index = saber::index_pkh(files.iter().map(|(rel, _)| rel.as_str()));
    let arh_index = arh::index_arh(files.iter().map(|(rel, _)| rel.as_str()));
    let ard_index = arh::index_ard(files.iter().map(|(rel, _)| rel.as_str()));
    let bhd5_index = bdt::index_bhd5(files.iter().map(|(rel, _)| rel.as_str()));
    let bdt_index = bdt::index_bdt(files.iter().map(|(rel, _)| rel.as_str()));
    let trpfd_index = trinity::index_trpfd(files.iter().map(|(rel, _)| rel.as_str()));
    let trpfs_index = trinity::index_trpfs(files.iter().map(|(rel, _)| rel.as_str()));
    let iostore_handled = if subtree == NupSubtree::Romfs {
        let mut valid_tocs = HashSet::new();
        for (rel, rec) in files {
            if rel.len() > 5
                && rel[rel.len() - 5..].eq_ignore_ascii_case(".utoc")
                && rec.codec == NupCodec::Raw
            {
                let mut r = nup.open_file_node(rec)?;
                if archives::uepak::IoStoreShaderToc::open(&mut r, rec.size).is_ok() {
                    valid_tocs.insert(rel.to_ascii_lowercase());
                }
            }
        }
        let mut skip = HashSet::new();
        for (idx, (rel, _)) in files.iter().enumerate() {
            if archives::uepak::iostore_toc_for_ucas(rel)
                .is_some_and(|t| valid_tocs.contains(&t.to_ascii_lowercase()))
            {
                skip.insert(idx);
            }
        }
        skip
    } else {
        HashSet::new()
    };
    let kits = if subtree == NupSubtree::Romfs {
        phyre::KitArchives::find(files.iter().map(|(rel, _)| rel.as_str()), |i| {
            let (rel, f) = &files[i];
            match f.codec {
                NupCodec::Raw => read_head4(&mut nup.open_file_node(f)?),
                NupCodec::Zstd => read_head4(&mut read_nup_file_bytes(nup, rel, f, max_blob_bytes)?.as_slice()),
            }
        })?
    } else {
        phyre::KitArchives::default()
    };
    // A late unsupported file used to discard minutes of earlier work. Probe
    // only oversized entries before decoding the first archive. Keep indexed
    // streams on their paired readers, which bound each member separately.
    for (idx, (rel, f)) in files.iter().enumerate() {
        if iostore_handled.contains(&idx)
            || f.size <= max_blob_bytes as u64
            || is_known_non_shader_media_ext(rel)
        {
            continue;
        }
        if f.codec == NupCodec::Zstd {
            check_blob_limit(rel, f.size, max_blob_bytes)?;
        }
        if kits.is_part(idx) {
            continue;
        }
        if subtree == NupSubtree::Romfs && linkdata::index_name(rel).is_some_and(|name| {
            files.binary_search_by(|(path, _)| path.cmp(&name))
                .is_ok_and(|i| files[i].1.size >= 32 && files[i].1.size <= max_blob_bytes as u64)
        }) {
            continue;
        }
        if saber::pkh_sibling_key(rel).is_some_and(|key| pkh_index.contains_key(&key)) {
            continue;
        }
        if arh::arh_sibling_key(rel).is_some_and(|key| arh_index.contains_key(&key)) {
            continue;
        }
        if bdt::bhd5_sibling_key(rel).is_some_and(|key| bhd5_index.contains_key(&key))
            || bdt::bdt_sibling_key(rel).is_some_and(|key| bdt_index.contains_key(&key))
            || trinity::trpfd_sibling_key(rel).is_some_and(|key| trpfd_index.contains_key(&key))
            || trinity::trpfs_sibling_key(rel).is_some_and(|key| trpfs_index.contains_key(&key))
        {
            continue;
        }
        let mut input = nup.open_file_node(f)?;
        let mut head = [0; 16];
        let n = f.size.min(16) as usize;
        input.read_exact(&mut head[..n])?;
        stream_kind(&mut input, f.size, rel, &head[..n], max_blob_bytes)?;
    }
    let iostore_done = if subtree == NupSubtree::Romfs {
        scan_iostore_nup(nup, files, label_prefix, out, max_blob_bytes)?
    } else {
        HashSet::new()
    };
    let mut paired_pkh: HashSet<usize> = HashSet::new();
    let mut paired_arh: HashSet<usize> = HashSet::new();
    let mut paired_ard: HashSet<usize> = HashSet::new();
    let mut paired_bdt: HashSet<usize> = HashSet::new();
    let mut paired_trinity: HashSet<usize> = HashSet::new();
    let mut kpka_view: HashMap<u64, (usize, archives::kpka::KpkaEntry)> = HashMap::new();
    let mut kpka_files: HashSet<usize> = HashSet::new();

    for (idx, (rel, node)) in files.iter().enumerate() {
        if node.size >= 16 && rel.len() >= 4 && rel[rel.len() - 4..].eq_ignore_ascii_case(".pak") {
            match node.codec {
                NupCodec::Raw => {
                    let mut head = [0u8; 4];
                    nup.open_file_node(node)?.read_exact(&mut head)?;
                    if head == archives::kpka::KPKA_MAGIC {
                        let reader = BufReader::new(nup.open_file_node(node)?);
                        let pak = archives::kpka::KpkaReader::open(reader, node.size)?;
                        kpka_merge_entries(&mut kpka_view, idx, pak.entries());
                        kpka_files.insert(idx);
                    }
                }
                NupCodec::Zstd => {
                    let data = read_nup_file_bytes(nup, rel, node, max_blob_bytes)?;
                    if data.starts_with(&archives::kpka::KPKA_MAGIC) {
                        let pak = archives::kpka::KpkaReader::open(
                            Cursor::new(&data),
                            data.len() as u64,
                        )?;
                        kpka_merge_entries(&mut kpka_view, idx, pak.entries());
                        kpka_files.insert(idx);
                    }
                }
            }
        }
    }
    for (idx, ents) in kpka_group_by_file(kpka_view) {
        let (rel, node) = &files[idx];
        let pak_label = match label_prefix {
            Some(pfx) => {
                let trimmed = pfx.trim_end_matches('/');
                if trimmed.is_empty() {
                    format!("/{rel}")
                } else {
                    format!("{trimmed}/{rel}")
                }
            }
            None => format!("/{rel}"),
        };
        match node.codec {
            NupCodec::Raw => {
                let reader = BufReader::new(nup.open_file_node(node)?);
                kpka::scan_kpka_entries(
                    reader,
                    node.size,
                    &pak_label,
                    out,
                    max_blob_bytes,
                    Some(&ents),
                )?;
            }
            NupCodec::Zstd => {
                let data = read_nup_file_bytes(nup, rel, node, max_blob_bytes)?;
                let len = data.len() as u64;
                kpka::scan_kpka_entries(
                    Cursor::new(data),
                    len,
                    &pak_label,
                    out,
                    max_blob_bytes,
                    Some(&ents),
                )?;
            }
        }
    }

    for (bdt_idx, (bdt_rel, bdt_node)) in files.iter().enumerate() {
        let Some(bhd_key) = bdt::bhd5_sibling_key(bdt_rel) else {
            continue;
        };
        let Some(&bhd_idx) = bhd5_index.get(&bhd_key) else {
            continue;
        };
        if bdt_node.size < 4 || bdt_node.codec != NupCodec::Raw {
            continue;
        }
        let mut head = [0u8; 4];
        nup.open_file_node(bdt_node)?.read_exact(&mut head)?;
        if head != archives::bdt::BDF3_MAGIC {
            continue;
        }
        let (bhd_rel, bhd_node) = &files[bhd_idx];
        let bhd_bytes = read_nup_file_bytes(nup, bhd_rel, bhd_node, max_blob_bytes)?;
        let entries = archives::bdt::parse_bhd5(&bhd_bytes)?;
        let bdt_r = BufReader::new(nup.open_file_node(bdt_node)?);
        let bdt_label = match label_prefix {
            Some(pfx) => {
                let trimmed = pfx.trim_end_matches('/');
                if trimmed.is_empty() {
                    format!("/{bdt_rel}")
                } else {
                    format!("{trimmed}/{bdt_rel}")
                }
            }
            None => format!("/{bdt_rel}"),
        };
        bdt::scan_bdt_entries_reader(
            bdt_r,
            bdt_node.size,
            entries,
            &bdt_label,
            out,
            max_blob_bytes,
        )?;
        paired_bdt.insert(bdt_idx);
        paired_bdt.insert(bhd_idx);
    }

    for (fs_idx, (fs_rel, fs_node)) in files.iter().enumerate() {
        let Some(fd_key) = trinity::trpfd_sibling_key(fs_rel) else {
            continue;
        };
        let Some(&fd_idx) = trpfd_index.get(&fd_key) else {
            continue;
        };
        if fs_node.size < 8 || fs_node.codec != NupCodec::Raw {
            continue;
        }
        let mut head = [0u8; 8];
        nup.open_file_node(fs_node)?.read_exact(&mut head)?;
        if head != archives::trinity::ONEPACK_MAGIC {
            continue;
        }
        let (fd_rel, fd_node) = &files[fd_idx];
        let fd_bytes = read_nup_file_bytes(nup, fd_rel, fd_node, max_blob_bytes)?;
        let fs_r = BufReader::new(nup.open_file_node(fs_node)?);
        let fs_label = match label_prefix {
            Some(pfx) => {
                let trimmed = pfx.trim_end_matches('/');
                if trimmed.is_empty() {
                    format!("/{fs_rel}")
                } else {
                    format!("{trimmed}/{fs_rel}")
                }
            }
            None => format!("/{fs_rel}"),
        };
        let report = trinity::scan_trinity_reader(
            &fd_bytes,
            fs_r,
            fs_node.size,
            &fs_label,
            out,
            0,
            max_blob_bytes,
        )?;
        if report.lost_count > 0 {
            if let Some(first) = &report.first_lost {
                eprintln!("[RED] {fs_label}: {} unreadable Trinity file(s); first: {first}", report.lost_count);
            }
        }
        paired_trinity.insert(fs_idx);
        paired_trinity.insert(fd_idx);
    }

    for (arh_idx, (arh_rel, arh_node)) in files.iter().enumerate() {
        let Some(ard_key) = arh::ard_sibling_key(arh_rel) else {
            continue;
        };
        if arh_node.size < 4 {
            continue;
        }
        let arh_head_is_arh = match arh_node.codec {
            NupCodec::Raw => {
                let mut h = [0u8; 4];
                nup.open_file_node(arh_node)?.read_exact(&mut h)?;
                archives::arh::is_arh_head(&h)
            }
            NupCodec::Zstd => {
                let b = read_nup_file_bytes(nup, arh_rel, arh_node, max_blob_bytes)?;
                archives::arh::is_arh_head(&b)
            }
        };
        if !arh_head_is_arh {
            continue;
        }
        let Some(&ard_idx) = ard_index.get(&ard_key) else {
            return Err(bad(
                format!("/{arh_rel}"),
                format!("{arh_rel}: ARH index has no ARD data file"),
            ));
        };
        let arh_bytes = read_nup_file_bytes(nup, arh_rel, arh_node, max_blob_bytes)?;
        let (ard_rel, ard_node) = &files[ard_idx];
        let ard_label = match label_prefix {
            Some(pfx) => {
                let trimmed = pfx.trim_end_matches('/');
                if trimmed.is_empty() {
                    format!("/{ard_rel}")
                } else {
                    format!("{trimmed}/{ard_rel}")
                }
            }
            None => format!("/{ard_rel}"),
        };
        match ard_node.codec {
            NupCodec::Raw => {
                let mut bounded = BufReader::new(nup.open_file_node(ard_node)?);
                arh::scan_arh_ard_reader(
                    &arh_bytes,
                    &mut bounded,
                    ard_node.size,
                    &ard_label,
                    out,
                    max_blob_bytes,
                )?;
            }
            NupCodec::Zstd => {
                let ard_bytes = read_nup_file_bytes(nup, ard_rel, ard_node, max_blob_bytes)?;
                let mut cur = Cursor::new(ard_bytes);
                arh::scan_arh_ard_reader(
                    &arh_bytes,
                    &mut cur,
                    ard_node.size,
                    &ard_label,
                    out,
                    max_blob_bytes,
                )?;
            }
        }
        paired_arh.insert(arh_idx);
        paired_ard.insert(ard_idx);
    }

    for (idx, (rel, f)) in files.iter().enumerate() {
        if iostore_done.contains(&idx)
            || paired_pkh.contains(&idx)
            || paired_arh.contains(&idx)
            || paired_ard.contains(&idx)
            || paired_bdt.contains(&idx)
            || paired_trinity.contains(&idx)
            || kpka_files.contains(&idx)
            || kits.is_part(idx)
            || is_known_non_shader_media_ext(rel)
        {
            continue;
        }
        let label = match label_prefix {
            Some(pfx) => {
                let trimmed = pfx.trim_end_matches('/');
                if trimmed.is_empty() {
                    format!("/{rel}")
                } else {
                    format!("{trimmed}/{rel}")
                }
            }
            None => match subtree {
                NupSubtree::Exefs => {
                    if rel == "main" {
                        "main".to_string()
                    } else {
                        format!("main/{rel}")
                    }
                }
                _ => format!("/{rel}"),
            },
        };
        if let Some(pool) = pool {
            if parallel::candidate(rel, f.size, max_blob_bytes) {
                batch.reserve_input(f.size as usize, out, max_blob_bytes)?;
                let data = match read_nup_file_bytes(nup, rel, f, max_blob_bytes) {
                    Ok(data) => data,
                    Err(error) => {
                        // Report a malformed earlier shader before a later read error.
                        batch.flush(out, max_blob_bytes)?;
                        return Err(error);
                    }
                };
                if linkdata::loose(rel, &data) {
                    batch.link_entry(Some(pool), label, data, out, max_blob_bytes)?;
                } else {
                    batch.push(pool, label, data, out, max_blob_bytes)?;
                }
                continue;
            }
            batch.flush(out, max_blob_bytes)?;
        }
        if let Some(parts) = kits.parts(idx) {
            let mut kit = phyre::KitScan::new(&read_nup_file_bytes(nup, rel, f, max_blob_bytes)?, &label)?;
            for (part, i) in kit.parts(parts)? {
                let (part_rel, node) = &files[i];
                match node.codec {
                    NupCodec::Raw => {
                        let mut r = BufReader::new(nup.open_file_node(node)?);
                        kit.scan_part(part, &mut r, node.size, out, max_blob_bytes)?;
                    }
                    NupCodec::Zstd => {
                        let data = read_nup_file_bytes(nup, part_rel, node, max_blob_bytes)?;
                        kit.scan_part(part, &mut Cursor::new(data), node.size, out, max_blob_bytes)?;
                    }
                }
            }
            continue;
        }
        if subtree == NupSubtree::Romfs {
            if let Some(index) = linkdata::index_name(rel) {
                if let Ok(i) = files.binary_search_by(|(path, _)| path.cmp(&index)) {
                    let table = read_nup_file_bytes(nup, &index, &files[i].1, max_blob_bytes)?;
                    if !table.is_empty() {
                        match f.codec {
                            NupCodec::Raw => linkdata::scan_table(
                                nup.open_file_node(f)?, f.size, &table, &label, pool, out, max_blob_bytes,
                            )?,
                            NupCodec::Zstd => {
                                let data = read_nup_file_bytes(nup, rel, f, max_blob_bytes)?;
                                linkdata::scan_table(
                                    Cursor::new(data), f.size, &table, &label, pool, out, max_blob_bytes,
                                )?;
                            }
                        }
                        continue;
                    }
                }
            }
        }
        if let Some(pkh_key) = saber::pkh_sibling_key(rel) {
            if let Some(&pkh_idx) = pkh_index.get(&pkh_key) {
                let (pkh_rel, pkh_node) = &files[pkh_idx];
                if pkh_node.size <= max_blob_bytes as u64 {
                    let pkh_bytes = read_nup_file_bytes(nup, pkh_rel, pkh_node, max_blob_bytes)?;
                    if pkh_bytes.starts_with(b"PKH\0") {
                        paired_pkh.insert(pkh_idx);
                        match f.codec {
                            NupCodec::Raw => {
                                let mut bounded = BufReader::new(nup.open_file_node(f)?);
                                saber::scan_pk_pkh_reader(
                                    &mut bounded,
                                    f.size,
                                    &pkh_bytes,
                                    &label,
                                    out,
                                    max_blob_bytes,
                                )?;
                            }
                            NupCodec::Zstd => {
                                let pk_bytes = read_nup_file_bytes(nup, rel, f, max_blob_bytes)?;
                                saber::scan_pk_pkh(
                                    &pk_bytes,
                                    &pkh_bytes,
                                    &label,
                                    out,
                                    max_blob_bytes,
                                )?;
                            }
                        }
                        continue;
                    }
                }
            }
        }
        // Probe the header and possible pak footers in memory for small raw entries.
        // Larger files and containers over the blob budget still stream from the NUP.
        match f.codec {
            NupCodec::Raw if f.size > max_blob_bytes.min(64 * 1024) as u64 => {
                let bounded = BufReader::new(nup.open_file_node(f)?);
                scan_reader(bounded, f.size, rel, &label, out, max_blob_bytes)?;
            }
            NupCodec::Raw | NupCodec::Zstd => {
                let decoded = read_nup_file_bytes(nup, rel, f, max_blob_bytes)?;
                scan_stream(
                    Cursor::new(decoded),
                    f.size,
                    rel,
                    &label,
                    out,
                    max_blob_bytes,
                    |cursor, _| Ok(cursor.into_inner()),
                )?;
            }
        }
    }
    batch.flush(out, max_blob_bytes)?;
    Ok(())
}

fn read_nup_file_bytes<R: Read + Seek>(
    nup: &mut NupReader<R>,
    rel: &str,
    f: &archives::nup::NupFileRecord,
    max_blob_bytes: usize,
) -> Result<Vec<u8>, SplitError> {
    check_blob_limit(rel, f.size, max_blob_bytes)?;
    match f.codec {
        NupCodec::Raw => {
            let mut buf = vec![0u8; f.size as usize];
            nup.open_file_node(f)?.read_exact(&mut buf)?;
            Ok(buf)
        }
        NupCodec::Zstd => {
            if f.extent_stored > max_blob_bytes as u64 {
                return Err(bad(
                    rel,
                    format!(
                        "compressed extent size {} exceeds bounded scan limit {max_blob_bytes}",
                        f.extent_stored
                    ),
                ));
            }
            let extent = nup.open_file_stored_extent(f)?;
            let mut input = std::io::BufReader::with_capacity(64 * 1024, extent);
            let decoded =
                archives::zstd_dec::decompress_reader_with_limit(&mut input, f.size as usize)?;
            if input.get_ref().position() != f.extent_stored {
                return Err(bad(rel, "truncated compressed extent"));
            }
            if decoded.len() as u64 != f.size {
                return Err(bad(
                    rel,
                    format!(
                        "Zstd NUP entry decompressed to {} bytes, expected {}",
                        decoded.len(),
                        f.size
                    ),
                ));
            }
            Ok(decoded)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use archives::uepak::{build_uepak_v11, UePakBuildCompression, UePakBuildEntry};
    use archives::ArchiveError;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Two binary records and descriptor-shaped payload at 0x1c0, outside their entry slots
    /// (`bahs_with_payload_entry` in packer/tests/test_split_bahs_entries.py).
    fn bahs_with_payload_entry() -> Vec<u8> {
        fn put(d: &mut [u8], at: usize, words: &[u32]) {
            for (i, w) in words.iter().enumerate() {
                d[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
            }
        }
        let mut d = vec![0u8; 0x700];
        put(&mut d, 0x18, &[0x200, 0x500]);
        put(&mut d, 0x40, &[0x408, 2]);
        for (rec, off) in [(0x48usize, 0u32), (0x248, 0x100)] {
            put(&mut d, rec, &[0x200, 0]);
            put(&mut d, rec + 0x10, &[off, 0, 0xe0, 0x68]);
            let ctl = rec + 0x78;
            d[ctl..ctl + 4].copy_from_slice(&CTL_MAGIC);
            put(&mut d, ctl + 4, &[0xc9]);
            put(&mut d, ctl + 0x38, &[0x100, 0, 0x100, 0x100]);
            put(&mut d, 0x500 + off as usize, &[0x000c_0481]);
        }
        put(&mut d, 0x1c0, &[0x100, 0, 0xe0, 0x100]);
        d
    }

    fn bahs_sources(d: &[u8]) -> Vec<String> {
        extract_bahs(d, "f").unwrap().0.into_iter().map(|s| s.source).collect()
    }

    #[test]
    fn bahs_payload_outside_the_binary_records_is_no_shader() {
        assert_eq!(bahs_sources(&bahs_with_payload_entry()), ["f#BAHS@0x58", "f#BAHS@0x258"]);
    }

    #[test]
    fn bahs_unrecognized_array_keeps_the_scan_candidates() {
        for (field, value) in [(0x40usize, 0u32), (0x40, 0xffff), (0x44, 0), (0x48, 0x10), (0x248, 0x1fc)] {
            let mut d = bahs_with_payload_entry();
            d[field..field + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                bahs_sources(&d),
                ["f#BAHS@0x58", "f#BAHS@0x1c0", "f#BAHS@0x258"],
                "{field:#x} = {value:#x}"
            );
        }
    }

    struct TrackingReader<'a> {
        inner: Cursor<&'a [u8]>,
        payload_range: std::ops::Range<u64>,
        touched_payload: Rc<Cell<bool>>,
    }

    impl Read for TrackingReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let start = self.inner.position();
            let n = self.inner.read(buf)?;
            let end = start + n as u64;
            if n > 0 && start < self.payload_range.end && end > self.payload_range.start {
                self.touched_payload.set(true);
            }
            Ok(n)
        }
    }

    impl Seek for TrackingReader<'_> {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn scan_ue_pak_fast_fails_on_oodle_without_reading_earlier_payload() {
        let plain = vec![0x41u8; 64 * 1024];
        let entries = [
            UePakBuildEntry {
                path: "Game/Data/a_plain.bin",
                data: &plain,
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 4096,
            },
            UePakBuildEntry {
                path: "Game/Data/z_oodle.bin",
                data: b"OODLE_COMPRESSED_PAYLOAD",
                compression: UePakBuildCompression::Custom {
                    id: 3,
                    name: "Oodle",
                },
                encrypted: false,
                block_size: 4096,
            },
        ];
        let pak = build_uepak_v11("../../../", &entries, &[], false, None).unwrap();
        let touched = Rc::new(Cell::new(false));
        let reader = TrackingReader {
            inner: Cursor::new(&pak),
            // Inline header for uncompressed entry is 53 bytes at offset 0.
            payload_range: 53..(53 + plain.len() as u64),
            touched_payload: Rc::clone(&touched),
        };
        let mut collector = ShaderCollector::new(Default::default());
        let err = scan_ue_pak(reader, "/hogwarts.pak", None, &mut collector, DEFAULT_MAX_BLOB_BYTES)
            .unwrap_err();
        assert!(
            matches!(
                err,
                SplitError::Archive(ArchiveError::UnsupportedCompression {
                    format: "UEPak",
                    ref method,
                }) if method == "Oodle"
            ),
            "expected UEPak UnsupportedCompression(Oodle), got {err:?}"
        );
        assert!(
            !touched.get(),
            "scan_ue_pak read payload bytes of an earlier entry before failing on Oodle"
        );
    }
}
