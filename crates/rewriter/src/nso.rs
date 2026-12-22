// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NSO0 / NRO0 loader, validator, pure-Rust LZ4 block decompressor, and synthetic NSO builder.

use sha2::{Digest, Sha256};
use thiserror::Error;

pub const PAGE: usize = 0x1000;
pub const LZ4_MAX_RATIO: usize = 255;
pub const SIZE_MAX: usize = 0x7FFF_FFFF;
pub const NSO_ZSTD: u32 = 1 << 7;
pub const NRO_COMPRESSED: u32 = 1 << 1;

#[derive(Debug, Error)]
pub enum NsoError {
    #[error("{0}")]
    Invalid(String),
}

/// Loaded Switch code module (`text + ro + data`, without `bss`).
#[derive(Debug, Clone)]
pub struct Module {
    pub image: Vec<u8>,
    pub segments: [(usize, usize); 3], // (mem_off, size) for text, ro, data
    pub bss: usize,
    pub build_id: [u8; 32],
    pub is_nro: bool,
}

impl Module {
    pub fn text_end(&self) -> usize {
        self.segments[0].1
    }

    pub fn build_id_hex16(&self) -> String {
        hex::encode(&self.build_id[..16])
    }
}

fn u32_le(d: &[u8], off: usize) -> Result<u32, NsoError> {
    d.get(off..off + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| NsoError::Invalid("truncated u32 in module header".into()))
}

/// Pure-Rust LZ4 raw block decompressor matching `lz4.block.decompress(src, uncompressed_size)`.
pub fn lz4_block_decompress(src: &[u8], uncompressed_size: usize) -> Result<Vec<u8>, NsoError> {
    if uncompressed_size > SIZE_MAX {
        return Err(NsoError::Invalid("LZ4 uncompressed size exceeds SIZE_MAX".into()));
    }
    let init_cap = uncompressed_size.min(src.len().saturating_mul(LZ4_MAX_RATIO)).min(16 * 1024 * 1024);
    let mut out = Vec::with_capacity(init_cap);
    let mut ip = 0usize;

    while ip < src.len() {
        let token = src[ip];
        ip += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                let b = *src.get(ip).ok_or_else(|| NsoError::Invalid("LZ4 truncated literal length".into()))?;
                ip += 1;
                lit_len = lit_len
                    .checked_add(b as usize)
                    .ok_or_else(|| NsoError::Invalid("LZ4 literal length overflow".into()))?;
                if b != 255 {
                    break;
                }
            }
        }
        let lit_end = ip.checked_add(lit_len).ok_or_else(|| NsoError::Invalid("LZ4 literal overflow".into()))?;
        let lit = src.get(ip..lit_end).ok_or_else(|| NsoError::Invalid("LZ4 truncated literal bytes".into()))?;
        let after_lit = out
            .len()
            .checked_add(lit_len)
            .ok_or_else(|| NsoError::Invalid("LZ4 output overflow".into()))?;
        if after_lit > uncompressed_size {
            return Err(NsoError::Invalid("LZ4 literal exceeds expected uncompressed size".into()));
        }
        out.extend_from_slice(lit);
        ip = lit_end;

        if ip >= src.len() {
            break;
        }

        let off_bytes = src.get(ip..ip + 2).ok_or_else(|| NsoError::Invalid("LZ4 truncated match offset".into()))?;
        ip += 2;
        let offset = u16::from_le_bytes([off_bytes[0], off_bytes[1]]) as usize;
        if offset == 0 || offset > out.len() {
            return Err(NsoError::Invalid(format!("LZ4 invalid match offset {offset} at out_len {}", out.len())));
        }

        let mut match_len = (token & 0x0F) as usize + 4;
        if (token & 0x0F) == 15 {
            loop {
                let b = *src.get(ip).ok_or_else(|| NsoError::Invalid("LZ4 truncated match length".into()))?;
                ip += 1;
                match_len = match_len
                    .checked_add(b as usize)
                    .ok_or_else(|| NsoError::Invalid("LZ4 match length overflow".into()))?;
                if b != 255 {
                    break;
                }
            }
        }

        let after_match = out
            .len()
            .checked_add(match_len)
            .ok_or_else(|| NsoError::Invalid("LZ4 match output overflow".into()))?;
        if after_match > uncompressed_size {
            return Err(NsoError::Invalid("LZ4 output exceeds expected uncompressed size".into()));
        }
        for _ in 0..match_len {
            let b = out[out.len() - offset];
            out.push(b);
        }
    }

    if out.len() != uncompressed_size {
        return Err(NsoError::Invalid(format!(
            "LZ4 decompresses to {:#x} bytes, expected {uncompressed_size:#x}",
            out.len()
        )));
    }
    Ok(out)
}

/// Parses and validates an NSO0 or NRO0 binary buffer (`packer/nso.py` semantics).
pub fn load_module(d: &[u8], name: &str) -> Result<Module, NsoError> {
    if d.starts_with(b"NSO0") {
        if d.len() < 0x100 {
            return Err(NsoError::Invalid(format!("{name}: the NSO header is cut short ({} bytes)", d.len())));
        }
        let flags = u32_le(d, 0x0C)?;
        let mut stored = [(0usize, 0usize, 0usize); 3];
        let mut csz = [0usize; 3];
        for i in 0..3 {
            let fo = u32_le(d, 0x10 + i * 0x10)? as usize;
            let mo = u32_le(d, 0x14 + i * 0x10)? as usize;
            let sz = u32_le(d, 0x18 + i * 0x10)? as usize;
            let comp = u32_le(d, 0x60 + i * 4)? as usize;
            stored[i] = (fo, mo, sz);
            csz[i] = if (flags >> i) & 1 != 0 { comp } else { sz };
        }
        let bss = u32_le(d, 0x3C)? as usize;
        let mut build_id = [0u8; 32];
        build_id.copy_from_slice(&d[0x40..0x60]);

        let seg_names = ["text", "ro", "data"];
        for i in 0..3 {
            let (fo, mo, sz) = stored[i];
            let c = csz[i];
            if mo % PAGE != 0 {
                return Err(NsoError::Invalid(format!("{name}: {} segment at {mo:#x}, not on a page", seg_names[i])));
            }
            if sz > SIZE_MAX {
                return Err(NsoError::Invalid(format!("{name}: {} segment claims {sz:#x} bytes", seg_names[i])));
            }
            if fo.saturating_add(c) > d.len() {
                return Err(NsoError::Invalid(format!("{name}: {} segment extends past EOF", seg_names[i])));
            }
            if (flags >> i) & 1 != 0 {
                if c > sz {
                    return Err(NsoError::Invalid(format!("{name}: {} compressed size > unpacked size", seg_names[i])));
                }
                if (flags & NSO_ZSTD) == 0 && sz > c.saturating_mul(LZ4_MAX_RATIO) {
                    return Err(NsoError::Invalid(format!("{name}: {} exceeds LZ4 max ratio", seg_names[i])));
                }
            }
        }
        if stored[0].1 != 0 {
            return Err(NsoError::Invalid(format!("{name}: text segment is at {:#x}, not 0", stored[0].1)));
        }
        for i in 1..3 {
            let prev_end = stored[i - 1]
                .1
                .checked_add(stored[i - 1].2)
                .ok_or_else(|| NsoError::Invalid(format!("{name}: {} segment end overflow", seg_names[i - 1])))?;
            if stored[i].1 < prev_end {
                return Err(NsoError::Invalid(format!("{name}: {} segment overlaps previous segment", seg_names[i])));
            }
        }

        let end = stored[2]
            .1
            .checked_add(stored[2].2)
            .ok_or_else(|| NsoError::Invalid(format!("{name}: data segment end overflow")))?;
        if end > d.len().saturating_mul(LZ4_MAX_RATIO) {
            return Err(NsoError::Invalid(format!("{name}: segment span {end:#x} exceeds file budget")));
        }

        let mut img = vec![0u8; end];
        for i in 0..3 {
            let (fo, mo, sz) = stored[i];
            let c = csz[i];
            let raw = &d[fo..fo + c];
            let seg_bytes = if (flags >> i) & 1 != 0 {
                if (flags & NSO_ZSTD) != 0 {
                    return Err(NsoError::Invalid(format!(
                        "{name}: {} uses ZBIC (zstd) compression which requires libzbicdec",
                        seg_names[i]
                    )));
                }
                lz4_block_decompress(raw, sz)?
            } else {
                raw.to_vec()
            };
            if seg_bytes.len() != sz {
                return Err(NsoError::Invalid(format!("{name}: {} segment size mismatch", seg_names[i])));
            }
            if (flags >> (3 + i)) & 1 != 0 {
                let got = Sha256::digest(&seg_bytes);
                let exp = &d[0xA0 + 0x20 * i..0xC0 + 0x20 * i];
                if got.as_slice() != exp {
                    return Err(NsoError::Invalid(format!("{name}: {} segment SHA-256 mismatch", seg_names[i])));
                }
            }
            img[mo..mo + sz].copy_from_slice(&seg_bytes);
        }

        Ok(Module {
            image: img,
            segments: [(stored[0].1, stored[0].2), (stored[1].1, stored[1].2), (stored[2].1, stored[2].2)],
            bss,
            build_id,
            is_nro: false,
        })
    } else if d.len() >= 0x80 && &d[0x10..0x14] == b"NRO0" {
        let size = u32_le(d, 0x18)? as usize;
        let nflags = u32_le(d, 0x1C)?;
        if (nflags & NRO_COMPRESSED) != 0 {
            return Err(NsoError::Invalid(format!("{name}: compressed NRO is unsupported")));
        }
        let mut stored = [(0usize, 0usize); 3];
        let mut at = 0usize;
        for (i, slot) in stored.iter_mut().enumerate() {
            let o = u32_le(d, 0x20 + 8 * i)? as usize;
            let sz = u32_le(d, 0x24 + 8 * i)? as usize;
            if sz % PAGE != 0 || o != at {
                return Err(NsoError::Invalid(format!("{name}: NRO segment {i} unaligned or non-contiguous")));
            }
            *slot = (o, sz);
            at = at
                .checked_add(sz)
                .ok_or_else(|| NsoError::Invalid(format!("{name}: NRO segment size overflow")))?;
        }
        if at != size || size > d.len() {
            return Err(NsoError::Invalid(format!("{name}: NRO size mismatch")));
        }
        let bss = u32_le(d, 0x38)? as usize;
        let mut build_id = [0u8; 32];
        build_id.copy_from_slice(&d[0x40..0x60]);
        Ok(Module {
            image: d[..size].to_vec(),
            segments: stored,
            bss,
            build_id,
            is_nro: true,
        })
    } else {
        Err(NsoError::Invalid(format!("{name}: not an NSO0 or NRO0 file")))
    }
}

/// Builds an uncompressed NSO0 binary with valid segment SHA-256 hashes (for synthetic fixtures & tests).
pub fn build_uncompressed_nso(
    text: &[u8],
    ro: &[u8],
    data: &[u8],
    bss: u32,
    build_id: [u8; 32],
) -> Vec<u8> {
    let text_off = 0x100u32;
    let ro_off = text_off + text.len() as u32;
    let data_off = ro_off + ro.len() as u32;

    let text_mo = 0u32;
    let ro_mo = ((text.len() + PAGE - 1) & !(PAGE - 1)) as u32;
    let data_mo = ro_mo + ((ro.len() + PAGE - 1) & !(PAGE - 1)) as u32;

    let mut hdr = vec![0u8; 0x100];
    hdr[0..4].copy_from_slice(b"NSO0");
    // flags: bits 3..5 = check hash for text, ro, data
    hdr[0x0C..0x10].copy_from_slice(&(0b111000u32).to_le_bytes());

    let segs = [
        (text_off, text_mo, text.len() as u32),
        (ro_off, ro_mo, ro.len() as u32),
        (data_off, data_mo, data.len() as u32),
    ];
    for (i, &(fo, mo, sz)) in segs.iter().enumerate() {
        let base = 0x10 + i * 0x10;
        hdr[base..base + 4].copy_from_slice(&fo.to_le_bytes());
        hdr[base + 4..base + 8].copy_from_slice(&mo.to_le_bytes());
        hdr[base + 8..base + 12].copy_from_slice(&sz.to_le_bytes());
        hdr[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&sz.to_le_bytes());
    }
    hdr[0x3C..0x40].copy_from_slice(&bss.to_le_bytes());
    hdr[0x40..0x60].copy_from_slice(&build_id);

    hdr[0xA0..0xC0].copy_from_slice(&Sha256::digest(text));
    hdr[0xC0..0xE0].copy_from_slice(&Sha256::digest(ro));
    hdr[0xE0..0x100].copy_from_slice(&Sha256::digest(data));

    let mut out = Vec::with_capacity(0x100 + text.len() + ro.len() + data.len());
    out.extend_from_slice(&hdr);
    out.extend_from_slice(text);
    out.extend_from_slice(ro);
    out.extend_from_slice(data);
    out
}
