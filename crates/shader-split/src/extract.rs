// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Switch/NVN shader container extractors (GLSLC/DKSH, BNSH, BAHS, MSHD, NDSR, SPIR-V)
// and bounded streaming archive/directory scanners.
// Algorithms and binary layouts refactored from Peanuts Native's
// packer/shader_split.py (davdxpx, igawa6).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;

use archives::nup::{NupCodec, NupNode, NupPackage, NupReader, NupSubtree};
use archives::pfs0::Pfs0Reader;
use archives::romfs::RomFsReader;
use archives::sarc::SarcReader;
use archives::yaz0::{decompress_slice_with_limit, YAZ0_MAGIC};
use sha2::{Digest, Sha256};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::types::{
    check_shader, ctl_len, glslc_stage, nvn2_ctl, nvn2_stage, sph_stage, u32_le, u64_le,
    ShaderStage, BAHS_MAGIC, BNSH_MAGIC, BNSH_STAGES, CS_MAGIC, CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC,
    GRSC_MAGIC, SPIRV_MAGIC,
};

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

/// Finds all occurrences of a 4-byte or 8-byte pattern in `haystack`.
fn find_all(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    let first = needle[0];
    while i <= haystack.len() - needle.len() {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Finds all overlapping occurrences (1-byte step, matching Python `re.finditer` on non-overlapping
/// fixed literal? Note: `re.finditer` advances by match length! So `find_all` above matches `re.finditer`!).
fn find_first(haystack: &[u8], needle: &[u8], start: usize, end: usize) -> Option<usize> {
    let hi = end.min(haystack.len());
    if start >= hi || hi - start < needle.len() {
        return None;
    }
    haystack[start..hi]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|pos| start + pos)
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

fn glslc_program(d: &[u8], h: usize, size: usize, label: &str) -> Vec<ExtractedShader> {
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
            source: format!("{label}#GLSLC@{h:#x}#var"),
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
    let mut out = Vec::new();
    for h in find_all(d, &GLSLC_MAGIC) {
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
                out.extend(glslc_program(d, h, size, label));
            } else if let Some(&(ctl, code)) = secs.first() {
                if let Some(st) = glslc_stage(ctl, code) {
                    if check_shader(st, ctl, code).is_none() {
                        out.push(ExtractedShader {
                            source: format!("{label}#GLSLC@{h:#x}"),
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
            out.extend(glslc_program(d, h, size, label));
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
                        if sk.starts_with(&CS_MAGIC)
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
                source: format!("{label}#GLSLC@{h:#x}"),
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
    let out: Vec<ExtractedShader> = found
        .into_iter()
        .filter(|&(ent_a, _, _)| !spans.iter().any(|&(lo, hi)| lo <= ent_a && ent_a < hi))
        .map(|(_, _, s)| s)
        .collect();

    let bahs_var = bahs_variations(d, label, &out);
    Ok((out, bahs_var))
}

fn bahs_variations(
    d: &[u8],
    label: &str,
    entries: &[ExtractedShader],
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if entries.is_empty() {
        return map;
    }
    let taken: HashSet<usize> = entries
        .iter()
        .filter_map(|e| {
            let hex_part = e.source.rsplit('@').next()?;
            usize::from_str_radix(hex_part.trim_start_matches("0x"), 16).ok()
        })
        .collect();
    let Some(&min_taken) = taken.iter().min() else {
        return map;
    };
    if min_taken < 0x38 {
        return map;
    }
    let arr = min_taken - 0x18;
    let (Some(asz), Some(acnt)) = (u32_le(d, arr).map(|v| v as usize), u32_le(d, arr + 4).map(|v| v as usize)) else {
        return map;
    };
    if arr + asz + 8 > d.len() || acnt < taken.len().saturating_sub((taken.len() / 100).max(1)) {
        return map;
    }
    let mut o = arr + 8;
    let mut recs = Vec::with_capacity(acnt);
    for _ in 0..acnt {
        if o + 0x20 > arr + asz {
            return map;
        }
        let rs = u32_le(d, o).unwrap() as usize;
        let kind = u32_le(d, o + 4).unwrap();
        if rs < 0x20 {
            return map;
        }
        recs.push((o + 0x10, kind));
        o += rs;
    }
    let unmatched = taken
        .iter()
        .filter(|a| !recs.iter().any(|&(ra, _)| ra == **a))
        .count();
    if o != arr + asz || unmatched > (taken.len() / 100).max(1) {
        return map;
    }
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

/// Scans an in-memory blob recursively (Yaz0, SARC, BNSH, BAHS, MSHD, GLSLC), feeding `out`.
pub fn scan_blob(d: &[u8], label: &str, out: &mut ShaderCollector) -> Result<(), SplitError> {
    let mut budgets: Option<[usize; 2]> = None;
    scan_blob_inner(d, label, out, 0, &mut budgets)
}

fn scan_blob_inner(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    left: &mut Option<[usize; 2]>,
) -> Result<(), SplitError> {
    if depth > NEST_DEPTH_LIMIT {
        return Err(bad(
            label,
            format!("archives nested more than {NEST_DEPTH_LIMIT} deep"),
        ));
    }

    let stored = d.len();
    let owned_yaz0: Vec<u8>;
    let data: &[u8] = if d.starts_with(&YAZ0_MAGIC) && d.len() >= 16 {
        if let Some(b) = left.as_mut() {
            let claimed = u32::from_be_bytes([d[4], d[5], d[6], d[7]]) as usize;
            if claimed > b[1] {
                return Err(bad(
                    label,
                    format!("Yaz0 archive members expand to more than {NEST_DEPTH_LIMIT} times the file"),
                ));
            }
            b[1] -= claimed;
        }
        owned_yaz0 = decompress_slice_with_limit(d, DEFAULT_MAX_BLOB_BYTES)?;
        &owned_yaz0
    } else {
        d
    };

    if let Some(b) = left.as_mut() {
        if stored > b[0] {
            return Err(bad(
                label,
                format!("archive members add up to more than {NEST_DEPTH_LIMIT} times the file"),
            ));
        }
        b[0] -= stored;
    } else {
        *left = Some([
            NEST_DEPTH_LIMIT.saturating_mul(data.len()),
            NEST_DEPTH_LIMIT.saturating_mul(data.len()),
        ]);
    }

    if data.starts_with(b"SARC") {
        let mut sarc = SarcReader::open(Cursor::new(data))?;
        let entries = sarc.entries().to_vec();
        for entry in entries {
            let member_bytes = sarc.open_entry(&entry)?.read_to_vec_bounded(DEFAULT_MAX_BLOB_BYTES)?;
            scan_blob_inner(
                &member_bytes,
                &format!("{label}/{}", entry.name),
                out,
                depth + 1,
                left,
            )?;
        }
        return Ok(());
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

    for pos in find_all(data, &BNSH_MAGIC) {
        if pos + 0x20 > data.len() {
            continue;
        }
        let size = u32_le(data, pos + 0x1c).unwrap_or(0) as usize;
        if pos.saturating_add(size) <= data.len()
            && data.get(pos + 0x60..pos + 0x64) == Some(&GRSC_MAGIC)
        {
            out.extend(extract_bnsh(data, pos, label)?)?;
        }
    }

    if data.windows(4).any(|w| w == GLSLC_MAGIC) {
        out.extend(extract_glslc(data, label, false)?)?;
    }

    Ok(())
}

/// Scans a single file on disk using streaming decompression (for Yaz0/zlib) and bounded reads.
pub fn scan_file_path(
    path: &Path,
    rel: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > max_blob_bytes as u64 {
        return Err(bad(
            rel,
            format!("file size {} exceeds bounded scan limit {max_blob_bytes}", meta.len()),
        ));
    }
    let mut f = BufReader::new(File::open(path)?);
    let mut head = [0u8; 16];
    let head_len = f.read(&mut head)?;
    let label = format!("/{rel}");

    if head_len >= 16 && head[0..4] == YAZ0_MAGIC {
        // Stream Yaz0 into a bounded buffer using O(1)-window Yaz0Reader.
        let mut raw = Vec::with_capacity(meta.len() as usize);
        raw.extend_from_slice(&head[..head_len]);
        f.read_to_end(&mut raw)?;
        let decoded = decompress_slice_with_limit(&raw, max_blob_bytes)?;
        drop(raw);
        return scan_blob(&decoded, &label, out);
    }

    if head_len >= 4 && head[0..4] == *b"SARC" {
        let mut sarc = SarcReader::open(File::open(path)?)?;
        let entries = sarc.entries().to_vec();
        for entry in entries {
            let member = sarc.open_entry(&entry)?.read_to_vec_bounded(max_blob_bytes)?;
            scan_blob(&member, &format!("{label}/{}", entry.name), out)?;
        }
        return Ok(());
    }

    let mut buf = Vec::with_capacity(meta.len() as usize);
    buf.extend_from_slice(&head[..head_len]);
    f.read_to_end(&mut buf)?;
    scan_blob(&buf, &label, out)
}

/// Streams a directory tree (`RomFS` folder), scanning each file in deterministic POSIX `/` order.
pub fn scan_directory(
    romfs_dir: &Path,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut files = Vec::new();
    collect_files_recursive(romfs_dir, romfs_dir, &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    for (abs, rel) in files {
        scan_file_path(&abs, &rel, out, max_blob_bytes)?;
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

    for (rel, entry) in entries {
        if entry.size > max_blob_bytes as u64 {
            return Err(bad(
                format!("/{rel}"),
                format!("RomFS file size {} exceeds limit {max_blob_bytes}", entry.size),
            ));
        }
        let bytes = romfs.open_entry(&entry)?.read_to_vec_bounded(max_blob_bytes)?;
        scan_blob(&bytes, &format!("/{rel}"), out)?;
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
        let bytes = pfs0.open_entry(&entry)?.read_to_vec_bounded(max_blob_bytes)?;
        let label = if prefix.is_empty() {
            entry.name.clone()
        } else {
            format!("{prefix}/{}", entry.name)
        };
        scan_blob(&bytes, &label, out)?;
    }
    Ok(())
}

/// Streams raw (`codec == 0`) files from a NUP package subtree (`Romfs` or `Exefs`) via `Read + Seek`.
pub fn scan_nup_subtree<R: Read + Seek>(
    nup: &mut NupReader<R>,
    pkg: &NupPackage,
    subtree: NupSubtree,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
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

    for (rel, f) in files {
        if f.codec != NupCodec::Raw {
            continue;
        }
        let bytes = nup.open_file_node(&f)?.read_to_vec_bounded(max_blob_bytes)?;
        let label = match subtree {
            NupSubtree::Exefs => format!("main/{rel}"),
            _ => format!("/{rel}"),
        };
        scan_blob(&bytes, &label, out)?;
    }
    Ok(())
}
