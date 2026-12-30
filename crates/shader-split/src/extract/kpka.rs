// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Capcom RE Engine PAK (KPKA v4) + SDF / OCIO shader scanner
// (packer/formats/ssr_kpka.py + kpka_shaders, sdf_shaders, ocio_shaders).

use std::io::{Read, Seek};

use archives::kpka::{KPKA_MAGIC, KpkaEntry, KpkaOodleDecoder, KpkaReader};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};
use crate::types::{
    CTL_MAGIC, ShaderStage, check_shader, nvn2_ctl, nvn2_stage, sph_stage, u32_le, u64_le,
};

use super::{ExtractedShader, bad, find_all, oodle};

const SDF_MAGIC: &[u8; 4] = b"SDF\0";
const OCIO_MAGIC: &[u8; 4] = b"OCIO";

const SDF_STAGES: [ShaderStage; 6] = [
    ShaderStage::Vs,
    ShaderStage::Hs,
    ShaderStage::Ds,
    ShaderStage::Gs,
    ShaderStage::Ps,
    ShaderStage::Cs,
];

/// `(first_entry_offset, entry_stride, stage_lengths_offset, stage_ctl_offset)`
const SDF_LAYOUTS: [(usize, usize, usize, usize); 3] = [
    (0x10, 0x108, 0, 8),
    (0x18, 0x110, 8, 0x58),
    (0x18, 0x110, 8, 0x60),
];

fn pick_sdf_layout(
    d: &[u8],
    n: usize,
    label: &str,
) -> Result<(usize, usize, usize, usize), SplitError> {
    let mut matched = Vec::new();
    for &lay in &SDF_LAYOUTS {
        let (base, size, _lens, at) = lay;
        let Some(end) = size.checked_mul(n).and_then(|t| base.checked_add(t)) else {
            continue;
        };
        if end > d.len() {
            continue;
        }
        let mut any_nonzero = false;
        let mut all_ok = true;
        for i in 0..n {
            let entry_base = base + size * i + 0x10;
            for j in 0..6 {
                let Some(o) = u64_le(d, entry_base + j * 8) else {
                    all_ok = false;
                    break;
                };
                if o == 0 {
                    continue;
                }
                any_nonzero = true;
                let ok = usize::try_from(o)
                    .ok()
                    .and_then(|ou| ou.checked_add(at)?.checked_add(4))
                    .is_some_and(|e| e <= d.len() && d[e - 4..e] == CTL_MAGIC);
                if !ok {
                    all_ok = false;
                    break;
                }
            }
            if !all_ok {
                break;
            }
        }
        if any_nonzero && all_ok {
            matched.push(lay);
        }
    }
    if matched.len() != 1 {
        return Err(bad(
            label,
            format!(
                "SDF entries fit {} of the {} known layouts",
                matched.len(),
                SDF_LAYOUTS.len()
            ),
        ));
    }
    Ok(matched[0])
}

/// Extracts shaders from a Capcom RE Engine `SDF\0` shader definition blob.
pub fn extract_sdf_shaders(d: &[u8], label: &str) -> Result<Vec<ExtractedShader>, SplitError> {
    if d.len() < 8 {
        return Err(bad(label, "SDF header cut short"));
    }
    let ver = u16::from_le_bytes([d[4], d[5]]);
    let n = u16::from_le_bytes([d[6], d[7]]) as usize;
    let mut out = Vec::new();
    if ver == 0 && n == 0 {
        return Ok(out);
    }
    if ver != 1 {
        return Err(bad(label, format!("SDF version {ver}")));
    }
    if n == 0 {
        return Ok(out);
    }
    let (base, size, lens, at) = pick_sdf_layout(d, n, label)?;
    for i in 0..n {
        let entry_base = base + size * i + 0x10;
        for (si, &stage0) in SDF_STAGES.iter().enumerate() {
            let o_u64 = u64_le(d, entry_base + si * 8)
                .ok_or_else(|| bad(label, format!("SDF entry {i} truncated")))?;
            if o_u64 == 0 {
                continue;
            }
            let o = usize::try_from(o_u64)
                .map_err(|_| bad(label, format!("SDF entry {i} offset overflow")))?;
            let lo = o
                .checked_add(lens)
                .ok_or_else(|| bad(label, format!("SDF entry {i} lens overflow")))?;
            let nctl = u32_le(d, lo).ok_or_else(|| {
                bad(
                    label,
                    format!("SDF entry {i} {} nctl cut short", stage0.short()),
                )
            })? as usize;
            let ncode = u32_le(d, lo + 4).ok_or_else(|| {
                bad(
                    label,
                    format!("SDF entry {i} {} ncode cut short", stage0.short()),
                )
            })? as usize;
            let ctl_start = o
                .checked_add(at)
                .ok_or_else(|| bad(label, format!("SDF entry {i} ctl offset overflow")))?;
            let code_start = ctl_start
                .checked_add(nctl)
                .ok_or_else(|| bad(label, format!("SDF entry {i} code offset overflow")))?;
            let code_end = code_start
                .checked_add(ncode)
                .ok_or_else(|| bad(label, format!("SDF entry {i} code end overflow")))?;
            if code_end > d.len() {
                return Err(bad(
                    label,
                    format!("SDF entry {i} {} lies outside file", stage0.short()),
                ));
            }
            let ctl = &d[ctl_start..code_start];
            let code = &d[code_start..code_end];
            let mut st = stage0;
            let mut why = check_shader(st, ctl, code).map(str::to_string);
            if why.is_none() && nvn2_ctl(ctl) {
                match nvn2_stage(ctl, code) {
                    Some(got) if got == st || (st == ShaderStage::Hs && got == ShaderStage::Ms) => {
                        st = got;
                    }
                    Some(got) => {
                        why = Some(format!(
                            "the stage ({}) does not match the entry slot",
                            got.short()
                        ));
                    }
                    None => {
                        why = Some("could not determine NVN2 stage".to_string());
                    }
                }
            } else if why.is_none() && st != ShaderStage::Cs && sph_stage(code) != Some(st) {
                why = Some("the SPH stage does not match the entry slot".to_string());
            }
            if let Some(w) = why {
                return Err(bad(label, format!("SDF entry {i} {}: {w}", st.short())));
            }
            out.push(ExtractedShader {
                source: format!("{label}#SDF#var{i}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        }
    }
    Ok(out)
}

/// Extracts NVN2 shaders from a Capcom RE Engine `OCIO` pipeline blob.
pub fn extract_ocio_shaders(d: &[u8], label: &str) -> Result<Vec<ExtractedShader>, SplitError> {
    let mut out = Vec::new();
    for c in find_all(d, &CTL_MAGIC) {
        let mut chosen: Option<(usize, &[u8], &[u8])> = None;
        for hl in [0x58usize, 0x60usize] {
            if c < hl {
                continue;
            }
            let Some(nctl) = u32_le(d, c - hl + 8).map(|v| v as usize) else {
                continue;
            };
            let Some(ncode) = u32_le(d, c - hl + 12).map(|v| v as usize) else {
                continue;
            };
            let Some(code_start) = c.checked_add(nctl) else {
                continue;
            };
            let Some(code_end) = code_start.checked_add(ncode) else {
                continue;
            };
            if nctl > 0 && code_end <= d.len() {
                let ctl = &d[c..code_start];
                let code = &d[code_start..code_end];
                if !nvn2_ctl(ctl) || u32_le(ctl, 0x44) == Some(ncode as u32) {
                    chosen = Some((hl, ctl, code));
                    break;
                }
            }
        }
        let Some((hl, ctl, code)) = chosen else {
            continue;
        };
        if !nvn2_ctl(ctl) {
            continue;
        }
        let Some(st) = nvn2_stage(ctl, code) else {
            continue;
        };
        if check_shader(st, ctl, code).is_some() {
            continue;
        }
        out.push(ExtractedShader {
            source: format!("{label}#OCIO@{:x}", c - hl),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    Ok(out)
}

/// Scans selected entries (or all entries when `only_hashes` is `None`) of an open `KPKA` archive.
pub fn scan_kpka_entries<R: Read + Seek>(
    reader: R,
    total_size: u64,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
    only_entries: Option<&[KpkaEntry]>,
) -> Result<(), SplitError> {
    let mut pak = KpkaReader::open(reader, total_size)?;
    let entries: Vec<KpkaEntry> = match only_entries {
        Some(slice) => slice.to_vec(),
        None => pak.entries().to_vec(),
    };
    let mut oodle_dec = None;
    let mut oodle_checked = false;

    for e in entries {
        if e.size < 0x10 {
            continue;
        }
        if e.compression() == 3 && !e.is_blocked() {
            if !oodle_checked {
                oodle_dec = oodle::new_block_decoder();
                oodle_checked = true;
            }
            let hook: Option<KpkaOodleDecoder<'_>> = oodle_dec.as_mut().map(|f| f as _);
            let data = pak.read_entry(&e, None, max_blob_bytes, hook)?;
            if data.len() < 4 {
                continue;
            }
            let head = &data[..4];
            if head != SDF_MAGIC && head != OCIO_MAGIC {
                continue;
            }
            let elabel = format!("{label}#{:016x}", e.hash);
            if head == SDF_MAGIC {
                out.extend(extract_sdf_shaders(&data, &elabel)?)?;
            } else {
                out.extend(extract_ocio_shaders(&data, &elabel)?)?;
            }
            continue;
        }
        let head = pak.read_entry(&e, Some(4), max_blob_bytes, None)?;
        if head != *SDF_MAGIC && head != *OCIO_MAGIC {
            continue;
        }
        let data = pak.read_entry(&e, None, max_blob_bytes, None)?;
        let elabel = format!("{label}#{:016x}", e.hash);
        if head == *SDF_MAGIC {
            out.extend(extract_sdf_shaders(&data, &elabel)?)?;
        } else {
            out.extend(extract_ocio_shaders(&data, &elabel)?)?;
        }
    }
    Ok(())
}

/// [`ContainerScanner`] implementation for Capcom RE Engine `KPKA` v4 archives.
pub struct KpkaScanner;

impl ContainerScanner for KpkaScanner {
    fn name(&self) -> &'static str {
        "kpka"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&KPKA_MAGIC)
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        scan_kpka_entries(
            reader,
            ctx.total_size,
            ctx.label,
            out,
            ctx.max_blob_bytes,
            None,
        )
    }
}
