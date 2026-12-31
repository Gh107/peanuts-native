// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Capcom MT Framework ARC (ARC\0) and shader package (SPK\0) scanner
// (packer/formats/ssr_mtarc.py + mtarc_shaders, mtspk_shaders, mtspk_headed_shaders).

use std::io::{Read, Seek};

use archives::mtarc::{MTARC_MAGIC, MTSPK_MAGIC, MtArcReader};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};
use crate::types::{CTL_MAGIC, GFX_MAGIC, check_shader, sph_stage, u32_le};

use super::{ExtractedShader, bad, find_all, find_first};

fn mtspk_headed(d: &[u8], c: usize) -> bool {
    if c < 0x28 || c + 0x708 > d.len() {
        return false;
    }
    let h = &d[c - 0x20..c - 0x1c];
    let total = u32_le(d, c - 0x1c).unwrap();
    let zero = u32_le(d, c - 0x10).unwrap();
    let nctl = u32_le(d, c - 0x0c).unwrap();
    let ncode = u32_le(d, c - 0x08).unwrap();
    let nctl2 = u32_le(d, c - 0x04).unwrap();
    h == &d[4..8]
        && zero == 0
        && nctl >= 0x708
        && nctl == nctl2
        && nctl.checked_add(ncode) == Some(total)
        && Some(nctl) == u32_le(d, c + 0x20)
        && Some(ncode) == u32_le(d, c + 0x704)
}

fn extract_mtspk_headed(d: &[u8], label: &str) -> Result<Vec<ExtractedShader>, SplitError> {
    let total_magics = find_all(d, &CTL_MAGIC).count();
    let mut out = Vec::new();
    let mut end = 8usize;
    let mut c_opt = find_first(d, &CTL_MAGIC, 0, d.len());
    while let Some(c) = c_opt {
        if c < end + 0x20 || !mtspk_headed(d, c) {
            return Err(bad(
                label,
                format!("SPK: control section at {c:#x} without a shader header"),
            ));
        }
        let nctl = u32_le(d, c - 0x0c).unwrap() as usize;
        let ncode = u32_le(d, c - 0x08).unwrap() as usize;
        let g = c
            .checked_add(nctl)
            .ok_or_else(|| bad(label, "SPK control end overflow"))?;
        let code_end = g
            .checked_add(ncode)
            .ok_or_else(|| bad(label, "SPK code end overflow"))?;
        if ncode < 0x34 || code_end > d.len() || d[g..g + 4] != GFX_MAGIC {
            return Err(bad(
                label,
                format!("SPK: no graphics code area after control at {c:#x}"),
            ));
        }
        let ctl = &d[c..g];
        let code = &d[g..code_end];
        let st = sph_stage(code)
            .ok_or_else(|| bad(label, format!("SPK @{c:#x}: no stage in the SPH")))?;
        if let Some(why) = check_shader(st, ctl, code) {
            return Err(bad(label, format!("SPK @{c:#x}: {why}")));
        }
        out.push(ExtractedShader {
            source: format!("{label}#MTSPK@{c:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
        end = code_end;
        c_opt = find_first(d, &CTL_MAGIC, end, d.len());
    }
    if out.len() != total_magics {
        return Err(bad(
            label,
            format!(
                "SPK: {total_magics} control magics, {} shaders read",
                out.len()
            ),
        ));
    }
    Ok(out)
}

/// Extracts shaders from an MT Framework `SPK\0` shader package (both unheaded and headed layouts).
pub fn extract_mtspk_shaders(d: &[u8], label: &str) -> Result<Vec<ExtractedShader>, SplitError> {
    let Some(first_c) = find_first(d, &CTL_MAGIC, 0, d.len()) else {
        return Err(bad(label, "SPK: no shader control section"));
    };
    if mtspk_headed(d, first_c) {
        return extract_mtspk_headed(d, label);
    }
    let mut out = Vec::new();
    let mut end: Option<usize> = None;
    let mut c_opt = Some(first_c);
    while let Some(c) = c_opt {
        let nctl = u32_le(d, c + 0x20)
            .ok_or_else(|| bad(label, format!("SPK control @{c:#x} cut short")))?
            as usize;
        let ncode = u32_le(d, c + 0x704)
            .ok_or_else(|| bad(label, format!("SPK control @{c:#x} cut short")))?
            as usize;
        let Some(a) = c.checked_sub(ncode) else {
            return Err(bad(
                label,
                format!("SPK control @{c:#x}: code area starts before file"),
            ));
        };
        if a + 4 > d.len() || d[a..a + 4] != GFX_MAGIC || end.is_some_and(|e| a != e) {
            return Err(bad(
                label,
                format!("SPK control @{c:#x}: code area does not end right before it"),
            ));
        }
        let ctl_end = c
            .checked_add(nctl)
            .filter(|&e| e <= d.len())
            .ok_or_else(|| bad(label, format!("SPK control @{c:#x} extends past EOF")))?;
        let ctl = &d[c..ctl_end];
        let code = &d[a..c];
        let st = sph_stage(code)
            .ok_or_else(|| bad(label, format!("SPK @{a:#x}: no stage in the SPH")))?;
        if let Some(why) = check_shader(st, ctl, code) {
            return Err(bad(label, format!("SPK @{a:#x}: {why}")));
        }
        out.push(ExtractedShader {
            source: format!("{label}#MTSPK@{a:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
        end = Some(ctl_end);
        c_opt = find_first(d, &CTL_MAGIC, ctl_end, d.len());
    }
    if end != Some(d.len()) {
        return Err(bad(
            label,
            format!(
                "SPK: last shader ends at {:?}, not at EOF ({:#x})",
                end,
                d.len()
            ),
        ));
    }
    Ok(out)
}

/// Streams an MT Framework `ARC\0` archive member-by-member and scans its `SPK\0` shader packages.
pub fn scan_mtarc_reader<R: Read + Seek>(
    reader: R,
    total_size: u64,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut arc = MtArcReader::open_with_limit(reader, total_size, max_blob_bytes)?;
    let entries = arc.entries().to_vec();
    for entry in entries {
        let data = arc.read_entry(&entry, max_blob_bytes)?;
        if data.starts_with(&MTSPK_MAGIC) {
            let mlabel = format!("{label}#{}", entry.path);
            out.extend(extract_mtspk_shaders(&data, &mlabel)?)?;
        }
    }
    Ok(())
}

/// [`ContainerScanner`] implementation for Capcom MT Framework `ARC\0` archives.
/// Note: distinctly checks `b"ARC\0"` so Super Smash Bros. Ultimate `.arc` files are never matched.
pub struct MtArcScanner;

impl ContainerScanner for MtArcScanner {
    fn name(&self) -> &'static str {
        "mtarc"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&MTARC_MAGIC)
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        scan_mtarc_reader(reader, ctx.total_size, ctx.label, out, ctx.max_blob_bytes)
    }
}
