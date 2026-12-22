// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! PARC archive and SLLZ v1 stream extractors for GLSLC shader files.

use std::collections::HashMap;

use crate::dedup::ShaderCollector;
use crate::error::SplitError;

use super::{bad, extract_glslc, find_all, slice_span};

/// Returns `(uncompressed_len, stored_len)` if `d[h..]` starts with a valid SLLZ v1 header.
pub fn sllz_head(d: &[u8], h: usize) -> Option<(usize, usize)> {
    if d.len() < h + 16 || &d[h..h + 4] != b"SLLZ" || d[h + 4] > 1 || d[h + 5] != 1 {
        return None;
    }
    let be = d[h + 4] != 0;
    let hl = if be {
        u16::from_be_bytes(d[h + 6..h + 8].try_into().unwrap()) as usize
    } else {
        u16::from_le_bytes(d[h + 6..h + 8].try_into().unwrap()) as usize
    };
    let n = if be {
        u32::from_be_bytes(d[h + 8..h + 12].try_into().unwrap()) as usize
    } else {
        u32::from_le_bytes(d[h + 8..h + 12].try_into().unwrap()) as usize
    };
    let stored = if be {
        u32::from_be_bytes(d[h + 12..h + 16].try_into().unwrap()) as usize
    } else {
        u32::from_le_bytes(d[h + 12..h + 16].try_into().unwrap()) as usize
    };
    let body = stored.checked_sub(16)?;
    if hl == 16 && body > 0 && n >= (body * 8 / 9).saturating_sub(8) && n <= body * 144 / 17 + 18 {
        Some((n, stored))
    } else {
        None
    }
}

/// Decompresses a version 1 SLLZ stream with a strict `max_blob_bytes` output limit.
pub fn decompress_sllz(d: &[u8], label: &str, max_blob_bytes: usize) -> Result<Vec<u8>, SplitError> {
    let Some((n, stored)) = sllz_head(d, 0) else {
        return Err(bad(label, "not a version 1 SLLZ stream"));
    };
    if stored != d.len() {
        return Err(bad(
            label,
            format!("SLLZ stream length mismatch ({stored} vs {})", d.len()),
        ));
    }
    if n > max_blob_bytes {
        return Err(bad(
            label,
            format!("SLLZ decoded size {n} exceeds limit {max_blob_bytes}"),
        ));
    }
    let mut out = Vec::with_capacity(n);
    let mut i = 17usize;
    let mut flags = *d.get(16).ok_or_else(|| bad(label, "truncated SLLZ stream"))?;
    let mut bits = 8u8;
    while out.len() < n {
        let copy = (flags & 0x80) != 0;
        flags = flags.wrapping_shl(1);
        bits -= 1;
        if bits == 0 {
            flags = *d.get(i).ok_or_else(|| bad(label, "truncated SLLZ flags"))?;
            i += 1;
            bits = 8;
        }
        if !copy {
            let b = *d.get(i).ok_or_else(|| bad(label, "truncated SLLZ literal"))?;
            out.push(b);
            i += 1;
            continue;
        }
        if i + 2 > d.len() {
            return Err(bad(label, "truncated SLLZ copy"));
        }
        let v = usize::from(d[i]) | (usize::from(d[i + 1]) << 8);
        i += 2;
        let back = (v >> 4) + 1;
        let k = (v & 0xf) + 3;
        if back > out.len() {
            return Err(bad(
                label,
                format!("SLLZ copy reaches {back} bytes back at {}", out.len()),
            ));
        }
        let start = out.len() - back;
        for step in 0..k {
            let b = out[start + (step % back)];
            out.push(b);
        }
    }
    if out.len() != n || i != d.len() {
        return Err(bad(
            label,
            format!(
                "SLLZ decoded {} of {n} bytes (ended at {i} of {})",
                out.len(),
                d.len()
            ),
        ));
    }
    Ok(out)
}

/// Scans a `PARC` archive for `.fxo`, `.vso`, and `.pso` GLSLC shader entries.
pub fn scan_parc(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    if d.len() < 0x20 || !d.starts_with(b"PARC") {
        return Err(bad(label, "not a PARC archive"));
    }
    let be = d[5] != 0;
    let r32 = |o: usize| -> Result<usize, SplitError> {
        let b = slice_span(d, o, 4, label)?;
        Ok(if be {
            u32::from_be_bytes(b.try_into().unwrap()) as usize
        } else {
            u32::from_le_bytes(b.try_into().unwrap()) as usize
        })
    };
    let (nd, dt, nf, ft) = (r32(0x10)?, r32(0x14)?, r32(0x18)?, r32(0x1c)?);
    let names_end = 0x20usize.saturating_add(nd.saturating_add(nf).saturating_mul(64));
    let dt_end = dt.saturating_add(nd.saturating_mul(32));
    let ft_end = ft.saturating_add(nf.saturating_mul(32));
    if nd == 0 || names_end > dt.min(ft) || dt_end.max(ft_end) > d.len() {
        return Err(bad(label, "invalid PARC folder/file tables"));
    }
    let name = |idx: usize| -> String {
        let s = &d[0x20 + 64 * idx..0x60 + 64 * idx];
        let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
        String::from_utf8_lossy(&s[..end]).into_owned()
    };
    let mut paths: HashMap<usize, String> = HashMap::new();
    paths.insert(0, String::new());
    let mut entries: Vec<(String, bool, usize, usize, usize)> = Vec::with_capacity(nf);
    for i in 0..nd {
        let Some(dir) = paths.get(&i).cloned() else {
            return Err(bad(label, format!("PARC folder {i} unreachable")));
        };
        let o = dt + 32 * i;
        let (subs, sub0, files, file0) = (r32(o)?, r32(o + 4)?, r32(o + 8)?, r32(o + 12)?);
        if sub0.saturating_add(subs) > nd
            || file0.saturating_add(files) > nf
            || file0 != entries.len()
        {
            return Err(bad(label, format!("PARC folder {i} table out of range")));
        }
        for j in sub0..sub0 + subs {
            paths.insert(j, format!("{dir}{}/", name(j)));
        }
        for j in file0..file0 + files {
            let fo = ft + 32 * j;
            let (flags, n, stored, off_lo, hi) = (
                r32(fo)?,
                r32(fo + 4)?,
                r32(fo + 8)?,
                r32(fo + 12)?,
                r32(fo + 20)?,
            );
            let off = ((hi as u64) << 32 | (off_lo as u64)) as usize;
            entries.push((
                format!("{dir}{}", name(nd + j)),
                (flags >> 31) != 0,
                n,
                stored,
                off,
            ));
        }
    }
    if entries.len() != nf {
        return Err(bad(
            label,
            format!("PARC folders list {} of {nf} files", entries.len()),
        ));
    }
    let mut cache: HashMap<&[u8], Vec<u8>> = HashMap::new();
    for (nm, comp, n, stored, off) in entries {
        let low = nm.to_ascii_lowercase();
        if !(low.ends_with(".fxo") || low.ends_with(".vso") || low.ends_with(".pso")) {
            continue;
        }
        let mlabel = format!("{label}/{nm}");
        let raw = slice_span(d, off, stored, &mlabel)?;
        let m: &[u8] = if comp {
            if !cache.contains_key(raw) {
                let decoded = decompress_sllz(raw, &mlabel, max_blob_bytes)?;
                cache.insert(raw, decoded);
            }
            cache.get(raw).unwrap().as_slice()
        } else {
            raw
        };
        if m.len() != n {
            return Err(bad(&mlabel, format!("{} bytes, entry says {n}", m.len())));
        }
        out.extend(extract_glslc(m, &mlabel, true)?)?;
    }
    Ok(())
}

/// Scans embedded SLLZ v1 streams in an executable image for GLSLC shaders.
pub fn scan_sllz_streams(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    for a in find_all(d, b"SLLZ") {
        let Some((_, stored)) = sllz_head(d, a) else {
            continue;
        };
        if a.checked_add(stored).is_none_or(|end| end > d.len()) {
            continue;
        }
        let where_label = format!("{label}@{a:#x}");
        if let Ok(x) = decompress_sllz(&d[a..a + stored], &where_label, max_blob_bytes) {
            if let Ok(shaders) = extract_glslc(&x, &where_label, false) {
                out.extend(shaders)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_sllz_streams_skips_false_positive_non_glslc_stream() {
        // Valid little-endian SLLZ v1 stream decoding to 8 literal zero bytes (not GLSLC).
        let mut sllz = Vec::new();
        sllz.extend_from_slice(b"SLLZ");
        sllz.push(0); // little-endian
        sllz.push(1); // version 1
        sllz.extend_from_slice(&16u16.to_le_bytes()); // header length
        sllz.extend_from_slice(&7u32.to_le_bytes()); // uncompressed len
        sllz.extend_from_slice(&24u32.to_le_bytes()); // stored len (16 + 1 flag + 7 literals)
        sllz.push(0x00); // 7 literal flags
        sllz.extend_from_slice(&[0x42u8; 7]);
        assert_eq!(decompress_sllz(&sllz, "fake", 1024).unwrap(), vec![0x42; 7]);

        let mut col = ShaderCollector::new(crate::SplitConfig::default());
        scan_sllz_streams(&sllz, "main", &mut col, 1024).expect("false positive should be skipped");
        assert!(col.unique_shaders().is_empty());
    }
}
