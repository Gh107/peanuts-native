// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! MonoGame `.zxnb` raw-DEFLATE XNB and `MGFX10` (`MGFX\x0a\x28`) shader extractors.

use miniz_oxide::inflate::decompress_to_vec_with_limit;

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::types::{check_shader, sph_stage, u32_le, ShaderStage, CTL_MAGIC, GFX_MAGIC};

use super::{bad, find_all, find_first, ExtractedShader};

const MGFX10_MAGIC: &[u8] = b"MGFX\x0a\x28";
const XNB_MAX_BYTES: usize = 64 * 1024 * 1024;

struct MgfxCursor<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> MgfxCursor<'a> {
    fn raw(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.p.checked_add(n)?;
        let s = self.d.get(self.p..end)?;
        self.p = end;
        Some(s)
    }

    fn u8(&mut self) -> Option<usize> {
        Some(usize::from(self.raw(1)?[0]))
    }

    fn u32(&mut self) -> Option<usize> {
        let b = self.raw(4)?;
        Some(u32::from_le_bytes(b.try_into().unwrap()) as usize)
    }

    /// .NET BinaryReader 7-bit length-prefixed UTF-8 string.
    fn skip_str(&mut self) -> Option<()> {
        let (mut n, mut sh) = (0usize, 0u32);
        loop {
            let b = self.u8()?;
            n |= (b & 0x7f) << sh;
            sh += 7;
            if b < 0x80 || sh > 35 {
                self.raw(n)?;
                return Some(());
            }
        }
    }
}

/// Extracts NVN shaders from an `MGFX10` (`MGFX\x0a\x28`) effect block at offset `p` in `d`.
pub fn extract_mgfx10(d: &[u8], p: usize, label: &str) -> Result<Vec<ExtractedShader>, SplitError> {
    if p.checked_add(14).is_none_or(|end| end > d.len()) || d.get(p..p + 6) != Some(MGFX10_MAGIC) {
        return Ok(Vec::new());
    }
    let mut r = MgfxCursor { d, p: p + 10 };
    let Some(buffers) = r.u32() else {
        return Ok(Vec::new());
    };
    if buffers > 255 {
        return Ok(Vec::new());
    }
    for _ in 0..buffers {
        if r.skip_str().is_none() || r.raw(2).is_none() {
            return Ok(Vec::new());
        }
        let Some(params) = r.u32() else {
            return Ok(Vec::new());
        };
        if params > 255 || r.raw(6 * params).is_none() {
            return Ok(Vec::new());
        }
    }
    let Some(count) = r.u32() else {
        return Ok(Vec::new());
    };
    if count == 0
        || count > 255
        || r.p.checked_add(13).is_none_or(|end| end > d.len())
        || d.get(r.p + 9..r.p + 13) != Some(&CTL_MAGIC)
    {
        return Ok(Vec::new());
    }
    let mut found = Vec::with_capacity(count);
    let mut cursor = r.p;
    for i in 0..count {
        let Some(scan_start) = cursor.checked_add(9) else {
            break;
        };
        let Some(ctl_at) = find_first(d, &CTL_MAGIC, scan_start, d.len()) else {
            break;
        };
        if ctl_at.checked_add(4).is_none_or(|end| end > d.len()) {
            break;
        }
        let shader_at = ctl_at - 9;
        let vs = usize::from(d[shader_at]);
        let size = u32_le(d, shader_at + 1).unwrap_or(0) as usize;
        let ctl_size = u32_le(d, shader_at + 5).unwrap_or(0) as usize;
        let Some(end) = shader_at.checked_add(5).and_then(|v| v.checked_add(size)) else {
            break;
        };
        let Some(code_size_at) = ctl_at.checked_add(ctl_size) else {
            break;
        };
        let Some(code_start) = code_size_at.checked_add(4) else {
            break;
        };
        if vs > 1 || code_start >= end || end > d.len() {
            break;
        }
        let code_size = u32_le(d, code_size_at).unwrap_or(0) as usize;
        if code_start.checked_add(code_size) != Some(end) {
            break;
        }
        let ctl = &d[ctl_at..code_size_at];
        let code = &d[code_start..end];
        let stage = if vs == 1 {
            ShaderStage::Vs
        } else {
            ShaderStage::Ps
        };
        if !code.starts_with(&GFX_MAGIC)
            || sph_stage(code) != Some(stage)
            || check_shader(stage, ctl, code).is_some()
        {
            break;
        }
        found.push(ExtractedShader {
            source: format!("{label}#MGFX@{p:#x}#{i}"),
            stage,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
        cursor = end;
    }
    if found.len() != count {
        return Ok(Vec::new());
    }
    Ok(found)
}

/// Scans all `MGFX10` blocks inside `d`, pushing extracted shaders into `out`.
pub fn scan_mgfx10(d: &[u8], label: &str, out: &mut ShaderCollector) -> Result<usize, SplitError> {
    let mut added = 0usize;
    for p in find_all(d, MGFX10_MAGIC) {
        let shaders = extract_mgfx10(d, p, label)?;
        added += shaders.len();
        out.extend(shaders)?;
    }
    Ok(added)
}

/// Inflates a raw-DEFLATE `.zxnb` MonoGame XNB effect and extracts embedded `MGFX10` shaders.
pub fn scan_zxnb(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let limit = max_blob_bytes.min(XNB_MAX_BYTES);
    let xnb = decompress_to_vec_with_limit(d, limit)
        .map_err(|e| bad(label, format!("invalid deflated XNB: {e:?}")))?;
    if !xnb.starts_with(b"XNBS")
        || !xnb.windows(13).any(|w| w == b".EffectReader")
    {
        return Ok(());
    }
    let size = u32_le(&xnb, 6).ok_or_else(|| bad(label, "truncated XNB size"))? as usize;
    if size != xnb.len() {
        return Err(bad(
            label,
            format!("XNB size mismatch ({} vs claimed {size})", xnb.len()),
        ));
    }
    let found = scan_mgfx10(&xnb, label, out)?;
    if found == 0 {
        return Err(bad(
            label,
            "an XNB effect without a supported MGFX10 effect of NVN shaders",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_mgfx10_rejects_overflowing_ctl_size_without_panic() {
        let mut d = Vec::new();
        d.extend_from_slice(MGFX10_MAGIC);
        d.extend_from_slice(&[0u8; 4]); // padding/profile
        d.extend_from_slice(&0u32.to_le_bytes()); // 0 constant buffers
        d.extend_from_slice(&1u32.to_le_bytes()); // 1 shader
        d.push(1); // vs = 1
        d.extend_from_slice(&u32::MAX.to_le_bytes()); // huge size
        d.extend_from_slice(&(u32::MAX - 2).to_le_bytes()); // huge ctl_size
        d.extend_from_slice(&CTL_MAGIC);
        d.extend_from_slice(&[0u8; 16]);
        let got = extract_mgfx10(&d, 0, "crafted.mgfx").unwrap();
        assert!(got.is_empty());
    }
}
