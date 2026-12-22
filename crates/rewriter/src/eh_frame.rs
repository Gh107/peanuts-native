// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! MOD0 `.eh_frame_hdr` / FDE parser and parallel data-block detector (`nso_code.py`).

use rayon::prelude::*;

use crate::asm::decode_insn;

pub const DATA_MIN: usize = 0x1000;

#[inline]
fn u32_le(img: &[u8], off: usize) -> Option<u32> {
    img.get(off..off + 4).and_then(|s| s.try_into().ok()).map(u32::from_le_bytes)
}

#[inline]
fn i32_le(img: &[u8], off: usize) -> Option<i32> {
    img.get(off..off + 4).and_then(|s| s.try_into().ok()).map(i32::from_le_bytes)
}

#[inline]
fn u64_le(img: &[u8], off: usize) -> Option<u64> {
    img.get(off..off + 8).and_then(|s| s.try_into().ok()).map(u64::from_le_bytes)
}

#[inline]
fn i64_le(img: &[u8], off: usize) -> Option<i64> {
    img.get(off..off + 8).and_then(|s| s.try_into().ok()).map(i64::from_le_bytes)
}

pub fn eh_frame_hdr(img: &[u8]) -> Option<(usize, usize)> {
    let m0 = u32_le(img, 4)? as usize;
    if img.get(m0..m0 + 4)? != b"MOD0" {
        return None;
    }
    let rel_s = i32_le(img, m0 + 16)? as isize;
    let rel_e = i32_le(img, m0 + 20)? as isize;
    let ehs = (m0 as isize).checked_add(rel_s)? as usize;
    let ehe = (m0 as isize).checked_add(rel_e)? as usize;
    Some((ehs, ehe))
}

fn read_encoded(img: &[u8], o: usize, enc: u8, ehs: usize) -> Option<(isize, usize)> {
    let fmt = enc & 0x0F;
    let app = enc & 0x70;
    let (mut v, sz): (isize, usize) = match fmt {
        0x03 => (u32_le(img, o)? as isize, 4),
        0x0B => (i32_le(img, o)? as isize, 4),
        0x00 | 0x04 => (u64_le(img, o)? as isize, 8),
        0x0C => (i64_le(img, o)? as isize, 8),
        _ => return None,
    };
    if app == 0x10 {
        v = v.wrapping_add(o as isize);
    } else if app == 0x30 {
        v = v.wrapping_add(ehs as isize);
    }
    Some((v, sz))
}

fn uleb(img: &[u8], mut o: usize) -> Option<(u64, usize)> {
    let mut r = 0u64;
    let mut sh = 0u32;
    loop {
        let b = *img.get(o)?;
        o += 1;
        if sh >= 64 {
            return None;
        }
        let bits = (b & 0x7F) as u64;
        if sh == 63 && bits > 1 {
            return None;
        }
        r |= bits << sh;
        sh += 7;
        if (b & 0x80) == 0 {
            return Some((r, o));
        }
    }
}

/// Reads `(function_start, fde_offset)` pairs from `.eh_frame_hdr`.
pub fn fde_table(img: &[u8]) -> Vec<(usize, usize)> {
    let Some((ehs, ehe)) = eh_frame_hdr(img) else {
        return Vec::new();
    };
    if ehe <= ehs || ehe - ehs < 12 || img.get(ehs).copied() != Some(1) {
        return Vec::new();
    }
    let tenc = match img.get(ehs + 3).copied() {
        Some(0xFF) | Some(0) | None => return Vec::new(),
        Some(v) => v,
    };
    let penc = img[ehs + 1];
    let cenc = img[ehs + 2];
    let mut o = ehs + 4;
    let Some((_, s1)) = read_encoded(img, o, penc, ehs) else { return Vec::new() };
    o += s1;
    let Some((nfde, s2)) = read_encoded(img, o, cenc, ehs) else { return Vec::new() };
    o += s2;
    if nfde < 0 {
        return Vec::new();
    }
    let max_entries = img.len().saturating_sub(o) / 8;
    let count = (nfde as usize).min(max_entries);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let Some((a, sa)) = read_encoded(img, o, tenc, ehs) else { break };
        o += sa;
        let Some((f, sf)) = read_encoded(img, o, tenc, ehs) else { break };
        o += sf;
        if a >= 0 && f >= 0 {
            out.push((a as usize, f as usize));
        }
    }
    out
}

/// Reads sorted function start addresses `< text_end` from `.eh_frame_hdr` (matching `patch_nso.py` lines 806–815).
pub fn function_starts(img: &[u8], text_end: usize) -> Vec<usize> {
    let mut starts: Vec<usize> = fde_table(img)
        .into_iter()
        .map(|(a, _)| a)
        .filter(|&a| a < text_end)
        .collect();
    starts.sort_unstable();
    starts.dedup();
    starts
}

/// Reads sorted `[(start, end)]` of every FDE (`nso_code.py` `fde_ranges`).
pub fn fde_ranges(img: &[u8]) -> Vec<(usize, usize)> {
    let Some((ehs, _)) = eh_frame_hdr(img) else {
        return Vec::new();
    };
    let mut cies = std::collections::HashMap::<usize, u8>::new();
    let mut out = Vec::new();
    for (_, f) in fde_table(img) {
        let cptr = f + 4;
        let Some(cie_off) = u32_le(img, cptr) else { continue };
        let cie = cptr.wrapping_sub(cie_off as usize);
        let enc = if let Some(&e) = cies.get(&cie) {
            e
        } else {
            let Some(&ver) = img.get(cie + 8) else { continue };
            let mut p = cie + 9;
            let Some(nul_rel) = img.get(p..).and_then(|s| s.iter().position(|&b| b == 0)) else {
                continue;
            };
            let aug = &img[p..p + nul_rel];
            p += nul_rel + 1;
            let Some((_, np)) = uleb(img, p) else { continue };
            p = np;
            while img.get(p).copied().unwrap_or(0) & 0x80 != 0 {
                p += 1;
            }
            p += 1;
            p = if ver == 1 {
                p + 1
            } else {
                match uleb(img, p) {
                    Some((_, np2)) => np2,
                    None => continue,
                }
            };
            let mut e = 0u8;
            if aug.starts_with(b"z") {
                let Some((_, np3)) = uleb(img, p) else { continue };
                p = np3;
                for &ch in &aug[1..] {
                    if ch == b'R' {
                        e = img.get(p).copied().unwrap_or(0);
                        p += 1;
                    } else if ch == b'P' {
                        let pe = img.get(p).copied().unwrap_or(0);
                        p += 1;
                        let Some((_, sz)) = read_encoded(img, p, pe, ehs) else { break };
                        p += sz;
                    } else if ch == b'L' {
                        p += 1;
                    }
                }
            }
            cies.insert(cie, e);
            e
        };
        let Some((st, s)) = read_encoded(img, f + 8, enc, ehs) else { continue };
        let Some((ln, _)) = read_encoded(img, f + 8 + s, enc & 0x0F, ehs) else { continue };
        if st >= 0 && ln > 0 {
            if let Some(end) = st.checked_add(ln) {
                out.push((st as usize, end as usize));
            }
        }
    }
    out.sort_unstable();
    out
}

/// Counts undecodable 32-bit AArch64 words in `[s, e)`.
pub fn count_undecodable(img: &[u8], s: usize, e: usize) -> usize {
    let mut n = 0usize;
    let mut a = s;
    while a + 4 <= e {
        let w = u32::from_le_bytes([img[a], img[a + 1], img[a + 2], img[a + 3]]);
        if !decode_insn(w, a as u64).is_valid() {
            n += 1;
        }
        a += 4;
    }
    n
}

/// Finds data blocks inside `text` (`[0, text_end)`) in parallel using `rayon` (`nso_code.py` `data_blocks`).
pub fn data_blocks(img: &[u8], text_end: usize, is_nro: bool) -> Vec<(usize, usize)> {
    let mut gaps = Vec::new();
    let mut last = if is_nro { 0x80 } else { 0 };
    for (s, e) in fde_ranges(img) {
        if s >= text_end {
            break;
        }
        if s > last {
            gaps.push((last, s));
        }
        last = last.max(e);
    }
    if last < text_end {
        gaps.push((last, text_end));
    }

    let mut out = if is_nro { vec![(8, 0x80)] } else { Vec::new() };
    let aligned_gaps: Vec<(usize, usize)> = gaps
        .into_iter()
        .map(|(s, e)| ((s + 3) & !3, e & !3))
        .filter(|&(s, e)| e.saturating_sub(s) >= DATA_MIN)
        .collect();

    let mut pieces = Vec::new();
    for (gi, &(s, e)) in aligned_gaps.iter().enumerate() {
        let mut p = s;
        while p < e {
            let q = (p + 0x40_0000).min(e);
            pieces.push((gi, p, q));
            p = q;
        }
    }

    let piece_counts: Vec<(usize, usize)> = pieces
        .par_iter()
        .map(|&(gi, p, q)| (gi, count_undecodable(img, p, q)))
        .collect();

    let mut totals = vec![0usize; aligned_gaps.len()];
    for (gi, cnt) in piece_counts {
        totals[gi] += cnt;
    }

    for (gi, &(s, e)) in aligned_gaps.iter().enumerate() {
        if totals[gi] * 4 > (e - s) / 4 {
            out.push((s, e));
        }
    }
    out
}
