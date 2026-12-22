// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! HSPK/KSPP v4 shader packages and `NSGZ    ` gzip-wrapped BNSH blob extractors.

use std::collections::HashSet;

use miniz_oxide::inflate::decompress_to_vec_with_limit;

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::types::{u32_le, u64_le};

use super::{bad, extract_bnsh, find_all, slice_span};

/// Decompresses a single RFC 1952 gzip member using `miniz_oxide` with CRC-32 and ISIZE verification.
pub fn gunzip_with_limit(raw: &[u8], label: &str, max_blob_bytes: usize) -> Result<Vec<u8>, SplitError> {
    if raw.len() < 18 || raw[0] != 0x1f || raw[1] != 0x8b || raw[2] != 8 {
        return Err(bad(label, "not a gzip stream"));
    }
    let flg = raw[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if pos + 2 > raw.len() {
            return Err(bad(label, "truncated gzip FEXTRA"));
        }
        let xlen = u16::from_le_bytes([raw[pos], raw[pos + 1]]) as usize;
        pos = pos.saturating_add(2).saturating_add(xlen);
    }
    if flg & 0x08 != 0 {
        let nul = raw
            .get(pos..)
            .and_then(|s| s.iter().position(|&b| b == 0))
            .ok_or_else(|| bad(label, "unterminated gzip FNAME"))?;
        pos += nul + 1;
    }
    if flg & 0x10 != 0 {
        let nul = raw
            .get(pos..)
            .and_then(|s| s.iter().position(|&b| b == 0))
            .ok_or_else(|| bad(label, "unterminated gzip FCOMMENT"))?;
        pos += nul + 1;
    }
    if flg & 0x02 != 0 {
        pos = pos.saturating_add(2);
    }
    if pos + 8 > raw.len() {
        return Err(bad(label, "truncated gzip header"));
    }
    let body = &raw[pos..raw.len() - 8];
    let trailer = &raw[raw.len() - 8..];
    let expected_crc = u32::from_le_bytes(trailer[0..4].try_into().unwrap());
    let expected_isize = u32::from_le_bytes(trailer[4..8].try_into().unwrap());
    let decoded = decompress_to_vec_with_limit(body, max_blob_bytes)
        .map_err(|e| bad(label, format!("gzip inflate failed: {e:?}")))?;
    if crc32fast::hash(&decoded) != expected_crc || (decoded.len() as u32) != expected_isize {
        return Err(bad(label, "gzip CRC-32 or length mismatch"));
    }
    Ok(decoded)
}

fn nsgz_gunzip(
    d: &[u8],
    o: usize,
    label: &str,
    max_blob_bytes: usize,
) -> Result<Vec<u8>, SplitError> {
    let Some(len_off) = o.checked_add(8) else {
        return Err(bad(label, format!("no NSGZ blob at {o:#x}")));
    };
    let Some(data_off) = o.checked_add(0x10) else {
        return Err(bad(label, format!("no NSGZ blob at {o:#x}")));
    };
    if d.get(o..len_off) != Some(b"NSGZ    ") || data_off > d.len() {
        return Err(bad(label, format!("no NSGZ blob at {o:#x}")));
    }
    let n = u32_le(d, len_off).ok_or_else(|| bad(label, "truncated NSGZ length"))? as usize;
    let raw = slice_span(d, data_off, n, label)?;
    gunzip_with_limit(raw, &format!("{label}@{o:#x}"), max_blob_bytes)
}

/// Scans an `HSPK` shader package containing a `KSPP` v4 table of paired `NSGZ    ` BNSH blobs.
pub fn scan_hspk(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    if !d.starts_with(b"HSPK") || d.len() < 0x20 {
        return Err(bad(label, "not HSPK"));
    }
    let size0 = u32_le(d, 4).ok_or_else(|| bad(label, "truncated HSPK header"))? as usize;
    let end = 0x20usize.saturating_add(size0).min(d.len());
    let mut o = 0x20usize;
    let mut base = None;
    while o + 0x20 <= end {
        let size = u32_le(d, o + 4).unwrap_or(0) as usize;
        let hsz = u32_le(d, o + 8).unwrap_or(0) as usize;
        if &d[o..o + 4] == b"KSPP" {
            base = Some(o.saturating_add(hsz));
            break;
        }
        let step = hsz.saturating_add(size);
        if step == 0 {
            return Err(bad(label, format!("zero-length HSPK chunk at {o:#x}")));
        }
        o = o.saturating_add(step);
    }
    let Some(base) = base else {
        return Err(bad(label, "HSPK with no KSPP chunk"));
    };
    let ver = u32_le(d, base).ok_or_else(|| bad(label, "truncated KSPP header"))?;
    let cnt = u32_le(d, base + 4).ok_or_else(|| bad(label, "truncated KSPP count"))? as usize;
    let tab = u64_le(d, base + 8).ok_or_else(|| bad(label, "truncated KSPP table"))? as usize;
    if ver != 4 {
        return Err(bad(label, format!("KSPP version {ver}, not 4")));
    }

    let mut pair_seq = 0usize;
    for t in 0..cnt {
        let e = tab
            .checked_add(0x40 * t)
            .ok_or_else(|| bad(label, "KSPP entry overflow"))?;
        let e_abs = base
            .checked_add(e)
            .filter(|&p| p.checked_add(32).is_some_and(|end| end <= d.len()))
            .ok_or_else(|| bad(label, "KSPP entry out of bounds"))?;
        let nm_rel = u64_le(d, e_abs + 8).ok_or_else(|| bad(label, "truncated KSPP name offset"))? as usize;
        let nm_off = base
            .checked_add(nm_rel)
            .filter(|&p| p <= d.len())
            .ok_or_else(|| bad(label, "KSPP name offset out of bounds"))?;
        let nm_slice = &d[nm_off..nm_off.saturating_add(0x100).min(d.len())];
        let nm_end = nm_slice.iter().position(|&b| b == 0).unwrap_or(nm_slice.len());
        let name = String::from_utf8_lossy(&nm_slice[..nm_end]).into_owned();
        let nstages = u32_le(d, e_abs + 20).ok_or_else(|| bad(label, "truncated stage count"))? as usize;
        let stage_tab = u64_le(d, e_abs + 24).ok_or_else(|| bad(label, "truncated stage table"))? as usize;

        let mut vs_entry: Option<(Vec<usize>, Vec<Vec<u8>>)> = None;
        let mut ps_entry: Option<(Vec<usize>, Vec<Vec<u8>>)> = None;
        for s in 0..nstages {
            let r = stage_tab
                .checked_add(0x40 * s)
                .and_then(|v| base.checked_add(v))
                .filter(|&p| p.checked_add(32).is_some_and(|end| end <= d.len()))
                .ok_or_else(|| bad(label, "KSPP stage out of bounds"))?;
            let st_id = u32_le(d, r).ok_or_else(|| bad(label, "truncated stage id"))?;
            let nvar = u32_le(d, r + 8).ok_or_else(|| bad(label, "truncated nvar"))? as usize;
            let nblob = u32_le(d, r + 12).ok_or_else(|| bad(label, "truncated nblob"))? as usize;
            let pidx = u64_le(d, r + 16).ok_or_else(|| bad(label, "truncated pidx"))? as usize;
            let pblob = u64_le(d, r + 24).ok_or_else(|| bad(label, "truncated pblob"))? as usize;

            let idx_table_end = base
                .checked_add(pidx)
                .and_then(|v| nvar.checked_mul(4).and_then(|bytes| v.checked_add(bytes)));
            if idx_table_end.is_none_or(|end| end > d.len()) {
                return Err(bad(label, "KSPP variant index table out of bounds"));
            }
            let mut idxs = Vec::with_capacity(nvar);
            for vi in 0..nvar {
                let idx_at = base + pidx + 4 * vi;
                idxs.push(u32_le(d, idx_at).ok_or_else(|| bad(label, "truncated variant index"))? as usize);
            }
            let blob_table_end = base
                .checked_add(pblob)
                .and_then(|v| nblob.checked_mul(0x40).and_then(|bytes| v.checked_add(bytes)));
            if blob_table_end.is_none_or(|end| end > d.len()) {
                return Err(bad(label, "KSPP blob table out of bounds"));
            }
            let mut blobs = Vec::with_capacity(nblob);
            for bi in 0..nblob {
                let blob_at = base + pblob + 0x40 * bi + 0x10;
                let off_rel = u64_le(d, blob_at).ok_or_else(|| bad(label, "truncated blob offset"))? as usize;
                let off = base
                    .checked_add(off_rel)
                    .filter(|&o| o <= d.len())
                    .ok_or_else(|| bad(label, "KSPP blob offset out of bounds"))?;
                blobs.push(nsgz_gunzip(d, off, &format!("{label}#{name}"), max_blob_bytes)?);
            }
            match st_id {
                1 => vs_entry = Some((idxs, blobs)),
                2 => ps_entry = Some((idxs, blobs)),
                _ => {
                    return Err(bad(
                        format!("{label}#{name}"),
                        format!("unsupported HSPK stage {st_id}"),
                    ));
                }
            }
        }
        let (Some((v_idx, v_blobs)), Some((p_idx, p_blobs))) = (vs_entry, ps_entry) else {
            return Err(bad(
                format!("{label}#{name}"),
                "missing vertex or pixel stage table",
            ));
        };
        if v_idx.len() != p_idx.len() {
            return Err(bad(
                format!("{label}#{name}"),
                "mismatched vertex/pixel variant count",
            ));
        }
        let mut seen: HashSet<(usize, usize)> = HashSet::new();
        for (&a, &b) in v_idx.iter().zip(p_idx.iter()) {
            if a >= v_blobs.len() || b >= p_blobs.len() {
                return Err(bad(
                    format!("{label}#{name}"),
                    "variant blob index out of range",
                ));
            }
            if seen.insert((a, b)) {
                let var_label = format!("{label}#HSPK#{name}#var{pair_seq}");
                pair_seq += 1;
                out.extend(extract_bnsh(&v_blobs[a], 0, &var_label)?)?;
                out.extend(extract_bnsh(&p_blobs[b], 0, &var_label)?)?;
            }
        }
    }
    Ok(())
}

/// Scans `NSGZ    ` gzip-wrapped BNSH blobs embedded in an executable image.
pub fn scan_nsgz_streams(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    for o in find_all(d, b"NSGZ    ") {
        if o + 0x12 > d.len() {
            continue;
        }
        let n = u32_le(d, o + 8).unwrap_or(0) as usize;
        let z = u32_le(d, o + 12).unwrap_or(1);
        if z != 0
            || d.get(o + 0x10..o + 0x12) != Some(&[0x1f, 0x8b])
            || o.checked_add(0x10).and_then(|v| v.checked_add(n)).is_none_or(|e| e > d.len())
        {
            continue;
        }
        let Ok(bnsh) = nsgz_gunzip(d, o, label, max_blob_bytes) else {
            continue;
        };
        if bnsh.starts_with(b"BNSH") {
            let _ = extract_bnsh(&bnsh, 0, &format!("{label}#NSGZ@{o:x}"))
                .and_then(|s| out.extend(s));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_hspk_rejects_oversized_variant_and_blob_counts_without_oom() {
        let mut d = vec![0u8; 0x100];
        d[0..4].copy_from_slice(b"HSPK");
        d[4..8].copy_from_slice(&0xe0u32.to_le_bytes());
        d[0x20..0x24].copy_from_slice(b"KSPP");
        d[0x24..0x28].copy_from_slice(&0xc0u32.to_le_bytes());
        d[0x28..0x2c].copy_from_slice(&0x20u32.to_le_bytes());
        // base = 0x40: ver=4, cnt=1, tab=0x20
        let base = 0x40;
        d[base..base + 4].copy_from_slice(&4u32.to_le_bytes());
        d[base + 4..base + 8].copy_from_slice(&1u32.to_le_bytes());
        d[base + 8..base + 16].copy_from_slice(&0x20u64.to_le_bytes());
        // entry at 0x60: nm_rel=0, nstages=1, stage_tab=0x60
        let e = base + 0x20;
        d[e + 20..e + 24].copy_from_slice(&1u32.to_le_bytes());
        d[e + 24..e + 32].copy_from_slice(&0x60u64.to_le_bytes());
        // stage at 0xa0: st_id=1, nvar=0x7fff_ffff, nblob=0x7fff_ffff, pidx=0, pblob=0
        let r = base + 0x60;
        d[r..r + 4].copy_from_slice(&1u32.to_le_bytes());
        d[r + 8..r + 12].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
        d[r + 12..r + 16].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());

        let mut col = ShaderCollector::new(crate::SplitConfig::default());
        let err = scan_hspk(&d, "crafted.hspk", &mut col, 1 << 20).unwrap_err();
        assert!(err.to_string().contains("out of bounds"), "{err}");

        // Exercise the nblob guard directly with nvar = 0, nblob = 0x7fff_ffff.
        d[r + 8..r + 12].copy_from_slice(&0u32.to_le_bytes());
        d[r + 12..r + 16].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
        let err = scan_hspk(&d, "crafted_nblob.hspk", &mut col, 1 << 20).unwrap_err();
        assert!(err.to_string().contains("blob table out of bounds"), "{err}");

        // Exercise out-of-range / near-MAX blob offset without overflow panic.
        d[r + 8..r + 12].copy_from_slice(&0u32.to_le_bytes());
        d[r + 12..r + 16].copy_from_slice(&1u32.to_le_bytes());
        d[r + 24..r + 32].copy_from_slice(&0x20u64.to_le_bytes()); // pblob -> base + 0x20 = 0x60
        d[base + 0x20 + 0x10..base + 0x20 + 0x18]
            .copy_from_slice(&(u64::MAX - 0x48).to_le_bytes());
        let err = scan_hspk(&d, "crafted_blob_off.hspk", &mut col, 1 << 20).unwrap_err();
        assert!(err.to_string().contains("out of bounds"), "{err}");

        // Direct nsgz_gunzip near usize::MAX must return Err, not panic on o + 8 / o + 0x10.
        assert!(nsgz_gunzip(&d, usize::MAX - 4, "crafted", 1024).is_err());
        assert!(nsgz_gunzip(&d, usize::MAX - 10, "crafted", 1024).is_err());
    }
}
