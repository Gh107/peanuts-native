// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Monolith Soft ARH1/ARH2/ARD archive & HCPS/XBC1/cmp\0zlib shader scanner
// (packer/formats/ssr_arh.py + arh_shaders/hcps_shaders/monolith_shaders).

use std::collections::HashMap;
use std::io::{Read, Seek};

use archives::arh::{
    CMP_ZLIB_MAGIC, XBC1_MAGIC, decode_monolith_cmp_zlib, decode_xbc1, parse_arh_entries,
};
use archives::scanner::read_bounded_vec;

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};
use crate::types::{
    NVN2_KEY_CTL, check_shader, glslc_stage, nvn2_ctl, nvn2_stage, u32_le,
};

use super::{ExtractedShader, NEST_DEPTH_LIMIT, bad, extract_glslc_skip, find_all};

/// Returns the lowercased sibling `.ard` relative path for an `.arh` path (case-insensitive).
pub fn ard_sibling_key(rel: &str) -> Option<String> {
    if !rel.as_bytes().last_chunk::<4>()?.eq_ignore_ascii_case(b".arh") {
        return None;
    }
    let mut key = rel[..rel.len() - 4].to_ascii_lowercase();
    key.push_str(".ard");
    Some(key)
}

/// Returns the lowercased sibling `.arh` relative path for an `.ard` path (case-insensitive).
pub fn arh_sibling_key(rel: &str) -> Option<String> {
    if !rel.as_bytes().last_chunk::<4>()?.eq_ignore_ascii_case(b".ard") {
        return None;
    }
    let mut key = rel[..rel.len() - 4].to_ascii_lowercase();
    key.push_str(".arh");
    Some(key)
}

/// Indexes all `.ard` files by lowercased path without cloning non-ARD paths.
pub(super) fn index_ard<'a>(paths: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    paths
        .enumerate()
        .filter(|(_, rel)| {
            rel.as_bytes()
                .last_chunk::<4>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".ard"))
        })
        .map(|(idx, rel)| (rel.to_ascii_lowercase(), idx))
        .collect()
}

/// Indexes all `.arh` files by lowercased path without cloning non-ARH paths.
pub(super) fn index_arh<'a>(paths: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    paths
        .enumerate()
        .filter(|(_, rel)| {
            rel.as_bytes()
                .last_chunk::<4>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".arh"))
        })
        .map(|(idx, rel)| (rel.to_ascii_lowercase(), idx))
        .collect()
}

/// Extracts all shaders from an `HCPS` program container starting at `base`.
pub fn extract_hcps_shaders(
    d: &[u8],
    base: usize,
    label: &str,
) -> Result<Vec<ExtractedShader>, SplitError> {
    let span = |off: usize, n: usize| -> Result<&[u8], SplitError> {
        if off < base || off > d.len() || n > d.len() - off {
            return Err(bad(
                label,
                format!("HCPS @{base:#x}: section {off:#x}+{n:#x} out of bounds"),
            ));
        }
        Ok(&d[off..off + n])
    };

    span(base, 72)?;
    let table = u32_le(d, base + 8).unwrap() as usize;
    let count = u32_le(d, base + 12).unwrap() as usize;
    let slct_off = u32_le(d, base + 24).unwrap() as usize;
    let slct_size = u32_le(d, base + 28).unwrap() as usize;
    let code_off = u32_le(d, base + 32).unwrap() as usize;
    let code_size = u32_le(d, base + 36).unwrap() as usize;
    let ctl_off = u32_le(d, base + 40).unwrap() as usize;
    let ctl_size = u32_le(d, base + 44).unwrap() as usize;

    let table_bytes = count
        .checked_mul(8)
        .ok_or_else(|| bad(label, "HCPS table size overflow"))?;
    let table_base = base
        .checked_add(table)
        .ok_or_else(|| bad(label, "HCPS table offset overflow"))?;
    span(table_base, table_bytes)?;

    let slcts = span(
        base.checked_add(slct_off)
            .ok_or_else(|| bad(label, "HCPS SLCT offset overflow"))?,
        slct_size,
    )?;
    let codes = span(
        base.checked_add(code_off)
            .ok_or_else(|| bad(label, "HCPS code offset overflow"))?,
        code_size,
    )?;
    let ctls = span(
        base.checked_add(ctl_off)
            .ok_or_else(|| bad(label, "HCPS control offset overflow"))?,
        ctl_size,
    )?;

    if code_size == 0 && ctl_size == 0 {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    for i in 0..count {
        let s = u32_le(d, table_base + 8 * i).unwrap() as usize;
        if s.checked_add(72).is_none_or(|e| e > slcts.len()) || &slcts[s..s + 4] != b"SLCT" {
            return Err(bad(label, format!("HCPS: invalid SLCT {i}")));
        }
        let num = u32_le(slcts, s + 16).unwrap() as usize;
        let ptr = u32_le(slcts, s + 20).unwrap() as usize;
        let mut c = u32_le(slcts, s + 40).unwrap() as usize;
        let cn = u32_le(slcts, s + 44).unwrap() as usize;
        let mut k = u32_le(slcts, s + 48).unwrap() as usize;
        let kn = u32_le(slcts, s + 52).unwrap() as usize;

        let ce = c
            .checked_add(cn)
            .ok_or_else(|| bad(label, "HCPS control end overflow"))?;
        let ke = k
            .checked_add(kn)
            .ok_or_else(|| bad(label, "HCPS code end overflow"))?;
        let desc_end = s
            .checked_add(ptr)
            .and_then(|v| num.checked_mul(8).and_then(|n| v.checked_add(n)));
        if desc_end.is_none_or(|e| e > slcts.len()) || ce > ctls.len() || ke > codes.len() {
            return Err(bad(
                label,
                format!("HCPS SLCT {i}: variant range out of bounds"),
            ));
        }

        for j in 0..num {
            let po = u32_le(slcts, s + ptr + j * 8).unwrap() as usize;
            let pn = u32_le(slcts, s + ptr + j * 8 + 4).unwrap() as usize;
            let p = s
                .checked_add(po)
                .ok_or_else(|| bad(label, "HCPS NVSD offset overflow"))?;
            if pn < 32 || p.checked_add(pn).is_none_or(|e| e > slcts.len()) {
                return Err(bad(label, "HCPS: invalid NVSD"));
            }
            let vo = u32_le(slcts, p + 24).unwrap() as usize;
            let vn = u32_le(slcts, p + 28).unwrap() as usize;
            let rec_bytes = vn
                .checked_mul(20)
                .ok_or_else(|| bad(label, "HCPS stage record overflow"))?;
            if vn == 0 || vo.checked_add(rec_bytes).is_none_or(|e| e > pn) {
                return Err(bad(label, "HCPS: invalid NVSD stage records"));
            }
            let last = p + vo + (vn - 1) * 20;
            let vs = u32_le(slcts, last + 4).unwrap() as usize;
            let ps = u32_le(slcts, last + 8).unwrap() as usize;
            let vc = u32_le(slcts, last + 12).unwrap() as usize;
            let pc = u32_le(slcts, last + 16).unwrap() as usize;

            let pend = c
                .checked_add(vc)
                .and_then(|v| v.checked_add(pc))
                .ok_or_else(|| bad(label, "HCPS program control end overflow"))?;
            let kend = k
                .checked_add(vs)
                .and_then(|v| v.checked_add(ps))
                .ok_or_else(|| bad(label, "HCPS program code end overflow"))?;
            if pend > ce || kend > ke {
                return Err(bad(label, "HCPS: program exceeds SLCT range"));
            }

            while c < pend {
                if c.checked_add(NVN2_KEY_CTL).is_none_or(|e| e > pend) {
                    return Err(bad(label, "HCPS: truncated control"));
                }
                let is_nvn2 = nvn2_ctl(&ctls[c..c + NVN2_KEY_CTL]);
                if !is_nvn2 && c.checked_add(0x708).is_none_or(|e| e > pend) {
                    return Err(bad(label, "HCPS: truncated control"));
                }
                let nc = u32_le(ctls, c + if is_nvn2 { 0x30 } else { 0x20 }).unwrap() as usize;
                let nk = u32_le(ctls, c + if is_nvn2 { 0x44 } else { 0x704 }).unwrap() as usize;
                let min_ctl = if is_nvn2 { NVN2_KEY_CTL } else { 0x760 };
                if nc < min_ctl
                    || c.checked_add(nc).is_none_or(|e| e > pend)
                    || nk == 0
                    || k.checked_add(nk).is_none_or(|e| e > kend)
                {
                    return Err(bad(label, "HCPS: shader exceeds program range"));
                }
                let ctl = &ctls[c..c + nc];
                let code = &codes[k..k + nk];
                c = c
                    .checked_add((nc + 7) & !7)
                    .ok_or_else(|| bad(label, "HCPS control align overflow"))?;
                k += nk;
                let st = if is_nvn2 {
                    nvn2_stage(ctl, code)
                } else {
                    glslc_stage(ctl, code)
                }
                .ok_or_else(|| bad(label, "HCPS: unknown stage"))?;
                if let Some(why) = check_shader(st, ctl, code) {
                    return Err(bad(
                        label,
                        format!("HCPS SLCT {i} variant {j}: {why}"),
                    ));
                }
                out.push(ExtractedShader {
                    source: format!("{label}#HCPS@{base:#x}#var{i}.{j}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
            if k != kend {
                return Err(bad(label, "HCPS: unused program code bytes"));
            }
        }
        if c != ce || k != ke {
            return Err(bad(
                label,
                format!("HCPS SLCT {i}: unused control/code bytes"),
            ));
        }
    }
    Ok(out)
}

/// Scans a decoded Monolith archive entry (`XBC1`, `cmp\0zlib`, `HCPS`, and `GLSLC`),
/// respecting `NEST_DEPTH_LIMIT` and `max_blob_bytes`.
pub fn scan_monolith_shaders(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    scan_monolith_inner(d, label, out, 0, max_blob_bytes)
}

fn scan_monolith_inner(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    if depth > NEST_DEPTH_LIMIT {
        return Err(bad(
            label,
            format!("Monolith streams nested more than {NEST_DEPTH_LIMIT} deep"),
        ));
    }

    let mut markers: Vec<(usize, bool, usize)> = Vec::new();
    for off in find_all(d, &XBC1_MAGIC) {
        markers.push((off, true, 4));
    }
    for off in find_all(d, &CMP_ZLIB_MAGIC) {
        markers.push((off, false, 8));
    }
    markers.sort_unstable();

    let mut pos = 0usize;
    let mut compressed: Vec<(usize, usize)> = Vec::new();
    for (off, is_xbc, magic_len) in markers {
        if off < pos {
            continue;
        }
        let decoded = if is_xbc {
            decode_xbc1(d, off, max_blob_bytes)?
        } else {
            decode_monolith_cmp_zlib(d, off, max_blob_bytes)?
        };
        if let Some((payload, end)) = decoded {
            pos = end;
            compressed.push((off, end));
            let kind = if is_xbc { "XBC1" } else { "cmp-zlib" };
            scan_monolith_inner(
                &payload,
                &format!("{label}#{kind}@{off:#x}"),
                out,
                depth + 1,
                max_blob_bytes,
            )?;
        } else {
            pos = off + magic_len;
        }
    }

    let mut ci = 0usize;
    for base in find_all(d, b"HCPS") {
        while ci < compressed.len() && compressed[ci].1 <= base {
            ci += 1;
        }
        if ci < compressed.len() && compressed[ci].0 <= base {
            continue;
        }
        if base + 8 <= d.len() && matches!(u32_le(d, base + 4), Some(1000 | 1010)) {
            out.extend(extract_hcps_shaders(d, base, label)?)?;
        }
    }

    out.extend(extract_glslc_skip(d, label, false, 0, &compressed)?)?;
    Ok(())
}

/// Scans a paired Monolith `ARH1`/`ARH2` index and `ARD` data stream without loading the entire
/// `.ard` file into memory.
pub fn scan_arh_ard_reader<R: Read + Seek>(
    arh_bytes: &[u8],
    ard_reader: &mut R,
    ard_len: u64,
    ard_label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let entries = parse_arh_entries(arh_bytes)?;
    for entry in entries {
        archives::scanner::checked_sub_range("ARD", ard_len, entry.offset, entry.size)?;
        let data = read_bounded_vec(
            ard_reader,
            "ARD",
            entry.offset,
            entry.size,
            max_blob_bytes,
        )?;
        let entry_label = format!("{ard_label}{}", entry.path);
        scan_monolith_shaders(&data, &entry_label, out, max_blob_bytes)?;
    }
    Ok(())
}

/// [`ContainerScanner`] for standalone Monolith `xbc1` / `HCPS` / `cmp\0zlib` blobs
/// (e.g. `.wimdo` / `.wismt` / `.wishp` files outside an `.arh`/`.ard` pair).
pub struct MonolithXbcScanner;

impl ContainerScanner for MonolithXbcScanner {
    fn name(&self) -> &'static str {
        "monolith_xbc"
    }

    fn matches_head(&self, rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&XBC1_MAGIC)
            || head.starts_with(b"HCPS")
            || head.starts_with(&CMP_ZLIB_MAGIC)
            || rel
                .rsplit_once('.')
                .is_some_and(|(_, ext)| {
                    ext.eq_ignore_ascii_case("wishp")
                        || ext.eq_ignore_ascii_case("wimdo")
                        || ext.eq_ignore_ascii_case("wismt")
                })
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        let data = read_bounded_vec(reader, "Monolith", 0, ctx.total_size, ctx.max_blob_bytes)?;
        scan_monolith_shaders(&data, ctx.label, out, ctx.max_blob_bytes)
    }
}
