// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Saber `.sdc` shader caches, `PK`/`PKH\0` paired archives, and trueSKY `.nvn` extractors.

use std::io::{Cursor, Read, Seek, SeekFrom};

use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
use miniz_oxide::inflate::{decompress_to_vec_zlib_with_limit, TINFLStatus};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::types::{check_shader, glslc_stage, sph_stage, u32_le, ShaderStage, CS_MAGIC, CTL_MAGIC, GFX_MAGIC};

use super::{bad, find_all, scan_blob_with_limit, ExtractedShader};

pub const SDC_CACHE_VERSION: usize = 20230112;
pub const SDC_ENTRY_HEAD: usize = 0x20;

/// Inflates a Saber `.sdc` concatenated zlib (`0x78 0x01`) shader cache, or returns `None` if `d`
/// does not match the `.sdc` framing.
pub fn inflate_sdc(d: &[u8], max_blob_bytes: usize) -> Option<Vec<u8>> {
    if d.len() < 16 {
        return None;
    }
    let a = u32_le(d, 0)? as usize;
    let b = u32_le(d, 4)? as usize;
    let c = u32_le(d, 8)? as usize;
    let e = u32_le(d, 12)? as usize;
    let (start, want) = if a == SDC_CACHE_VERSION && 12usize.checked_add(b) == Some(d.len()) {
        (12, Some(c))
    } else if e == 1
        && c > 0
        && d.len()
            .checked_sub(16)
            .and_then(|v| v.checked_sub(b))
            .is_some_and(|avail| c <= avail)
    {
        (d.len() - c, None)
    } else {
        return None;
    };
    if want.is_some_and(|w| w > max_blob_bytes) {
        return None;
    }

    let mut rest = &d[start..];
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut decomp = Box::new(DecompressorOxide::new());
    while !rest.is_empty() {
        if !rest.starts_with(b"x\x01") {
            return None;
        }
        decomp.init();
        let mut in_pos = 0usize;
        loop {
            let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
                | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
                | if in_pos < rest.len() {
                    inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
                } else {
                    0
                };
            let (status, consumed, written) =
                decompress(&mut decomp, &rest[in_pos..], &mut chunk, 0, flags);
            in_pos += consumed;
            if out.len().saturating_add(written) > max_blob_bytes {
                return None;
            }
            out.extend_from_slice(&chunk[..written]);
            match status {
                TINFLStatus::Done => break,
                TINFLStatus::HasMoreOutput => continue,
                TINFLStatus::NeedsMoreInput => {
                    if consumed == 0 && written == 0 {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        if in_pos == 0 {
            return None;
        }
        rest = &rest[in_pos..];
    }
    want.is_none_or(|w| out.len() == w).then_some(out)
}

/// Scans a Saber `.sdc` shader cache for 0x20-byte header + NVN control/code shader entries.
pub fn scan_sdc(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<bool, SplitError> {
    let Some(x) = inflate_sdc(d, max_blob_bytes) else {
        return Ok(false);
    };
    for c in find_all(&x, &CTL_MAGIC) {
        if c < SDC_ENTRY_HEAD {
            continue;
        }
        let h = c - SDC_ENTRY_HEAD;
        let hl = u32_le(&x, h).unwrap_or(0) as usize;
        let z0 = u32_le(&x, h + 4).unwrap_or(1);
        let nctl = u32_le(&x, h + 8).unwrap_or(0) as usize;
        let z1 = u32_le(&x, h + 12).unwrap_or(1);
        let ncode = u32_le(&x, h + 16).unwrap_or(0) as usize;
        let z2 = u32_le(&x, h + 20).unwrap_or(1);
        let coff = u32_le(&x, h + 24).unwrap_or(0) as usize;
        let z3 = u32_le(&x, h + 28).unwrap_or(1);
        let end_ok = c
            .checked_add(nctl)
            .and_then(|v| v.checked_add(ncode))
            .is_some_and(|end| end <= x.len());
        if hl != SDC_ENTRY_HEAD || (z0 | z1 | z2 | z3) != 0 || coff != hl + nctl || !end_ok {
            continue;
        }
        let ctl = &x[c..c + nctl];
        let code = &x[c + nctl..c + nctl + ncode];
        let st = if nctl >= 0x24 {
            glslc_stage(ctl, code)
        } else {
            None
        };
        let Some(st) = st else {
            continue;
        };
        if check_shader(st, ctl, code).is_some() {
            continue;
        }
        out.push(ExtractedShader {
            source: format!("{label}#SDC@{c:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        })?;
    }
    Ok(true)
}

/// Returns the lowercased sibling `.pkh` relative path for a `.pk` path (case-insensitive).
pub fn pkh_sibling_key(rel: &str) -> Option<String> {
    if !rel.as_bytes().last_chunk::<3>()?.eq_ignore_ascii_case(b".pk") {
        return None;
    }
    let mut key = rel.to_ascii_lowercase();
    key.push('h');
    Some(key)
}

/// Only .pkh files can match a .pk. Keep original indices without copying every path.
pub(super) fn index_pkh<'a>(
    paths: impl Iterator<Item = &'a str>,
) -> std::collections::HashMap<String, usize> {
    paths
        .enumerate()
        .filter(|(_, rel)| {
            rel.as_bytes()
                .last_chunk::<4>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".pkh"))
        })
        .map(|(idx, rel)| (rel.to_ascii_lowercase(), idx))
        .collect()
}

/// Scans a paired `.pk` / `.pkh` archive (big-endian `PKH\0` index of zlib streams) in file order,
/// streaming each compressed entry directly from `pk` via `Read + Seek`.
pub fn scan_pk_pkh_reader<R: Read + Seek>(
    pk: &mut R,
    pk_len: u64,
    pkh: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    if !pkh.starts_with(b"PKH\0") || pkh.len() < 16 {
        return Err(bad(label, "index has bad PKH magic"));
    }
    let n = (pkh.len() - 16) / 24;
    let mut ents: Vec<(u64, usize, usize, usize)> = Vec::with_capacity(n);
    for i in 0..n {
        let o = 16 + 24 * i;
        let off = u64::from_be_bytes(pkh[o..o + 8].try_into().unwrap());
        let raw = u32::from_be_bytes(pkh[o + 8..o + 12].try_into().unwrap()) as usize;
        let stored = u32::from_be_bytes(pkh[o + 12..o + 16].try_into().unwrap()) as usize;
        ents.push((off, raw, stored, i));
    }
    ents.sort_unstable();
    let mut compressed = Vec::new();
    for (off, raw, stored, i) in ents {
        if stored == 0 {
            continue;
        }
        let mlabel = format!("{label}#{i}");
        if stored > max_blob_bytes {
            return Err(bad(
                &mlabel,
                format!("compressed stream {stored:#x} exceeds limit {max_blob_bytes:#x}"),
            ));
        }
        if raw > max_blob_bytes {
            return Err(bad(
                &mlabel,
                format!("decoded stream {raw:#x} exceeds limit {max_blob_bytes:#x}"),
            ));
        }
        let end = off
            .checked_add(stored as u64)
            .ok_or_else(|| bad(&mlabel, "stream offset overflow"))?;
        if end > pk_len {
            return Err(bad(
                &mlabel,
                format!("index puts a stream at {off:#x}+{stored:#x}, past EOF ({pk_len:#x})"),
            ));
        }
        compressed.resize(stored, 0);
        pk.seek(SeekFrom::Start(off))?;
        pk.read_exact(&mut compressed)?;
        let data = decompress_to_vec_zlib_with_limit(&compressed, max_blob_bytes.min(raw.max(1)))
            .map_err(|e| bad(&mlabel, format!("zlib inflate failed: {e:?}")))?;
        if data.len() != raw {
            return Err(bad(
                &mlabel,
                format!("{:#x} bytes decoded, index says {raw:#x}", data.len()),
            ));
        }
        scan_blob_with_limit(&data, &mlabel, out, max_blob_bytes)?;
    }
    Ok(())
}

/// Scans a paired `.pk` / `.pkh` archive (big-endian `PKH\0` index of zlib streams) in file order.
pub fn scan_pk_pkh(
    pk: &[u8],
    pkh: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut cursor = Cursor::new(pk);
    scan_pk_pkh_reader(&mut cursor, pk.len() as u64, pkh, label, out, max_blob_bytes)
}

/// Extracts NVN shaders from trueSKY `.nvn` binaries (8-byte aligned control sections >= 0x880
/// immediately followed by their code area).
pub fn extract_truesky_nvn(d: &[u8], label: &str) -> Vec<ExtractedShader> {
    let mut out = Vec::new();
    for c in find_all(d, &CTL_MAGIC) {
        if (c & 7) != 0 || c + 0x708 > d.len() {
            continue;
        }
        let nctl = u32_le(d, c + 0x20).unwrap_or(0) as usize;
        let ncode = u32_le(d, c + 0x704).unwrap_or(0) as usize;
        if nctl < 0x880 || ncode == 0 {
            continue;
        }
        let Some(code_start) = c.checked_add(nctl) else {
            continue;
        };
        let Some(code_end) = code_start.checked_add(ncode) else {
            continue;
        };
        if code_end > d.len() {
            continue;
        }
        let ctl = &d[c..code_start];
        let code = &d[code_start..code_end];
        let st = if code.starts_with(&CS_MAGIC) {
            Some(ShaderStage::Cs)
        } else if code.starts_with(&GFX_MAGIC) {
            sph_stage(code)
        } else {
            None
        };
        let Some(st) = st else {
            continue;
        };
        if check_shader(st, ctl, code).is_none() {
            out.push(ExtractedShader {
                source: format!("{label}#TRUESKY@{c:#x}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        }
    }
    out
}
