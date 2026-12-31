// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unreal Engine 3 shader cache scanner (packer/formats/ssr_ue3.py + ue3_body/ue3_shaders/DNBC).

use std::io::{Read, Seek};

use archives::lz4_block::decompress_lz4_block;
use archives::scanner::read_bounded_vec;
use archives::ue3::{BMSG_MAGIC, DNBC_MAGIC, UE3_TAG, decode_ue3_body_reader, is_ue3_package_head};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};
use crate::types::{check_shader, sph_stage, u32_le, ShaderStage, CS_MAGIC, CTL_MAGIC, GFX_MAGIC};

use super::{ExtractedShader, bad, find_all};

fn extract_dnbc_uncompressed(buf: &[u8], label: &str, base_off: usize, out: &mut Vec<ExtractedShader>) -> Result<(), SplitError> {
    let mut pos = 0usize;
    while let Some(rel) = memchr::memmem::find(&buf[pos..], &DNBC_MAGIC) {
        let o = pos + rel;
        if o + 0x20 > buf.len() {
            break;
        }
        let ver = u32_le(buf, o + 4).unwrap();
        let csz = u32_le(buf, o + 8).unwrap() as usize;
        let coff = u32_le(buf, o + 12).unwrap() as usize;
        let ctlsz = u32_le(buf, o + 16).unwrap() as usize;
        let ctloff = u32_le(buf, o + 20).unwrap() as usize;
        let xsz = u32_le(buf, o + 24).unwrap() as usize;
        let xoff = u32_le(buf, o + 28).unwrap() as usize;

        let cs = o.saturating_add(0x20).saturating_add(coff);
        let ts = o.saturating_add(0x20).saturating_add(ctloff);
        let valid = ver == 1
            && csz >= 0x40
            && (0x760..=0x10000).contains(&ctlsz)
            && cs.checked_add(csz).is_some_and(|e| e <= buf.len())
            && ts.checked_add(ctlsz).is_some_and(|e| e <= buf.len())
            && (buf[cs..cs + 4] == GFX_MAGIC || buf[cs..cs + 4] == CS_MAGIC)
            && buf[ts..ts + 4] == CTL_MAGIC;
        if valid {
            let ctl = &buf[ts..ts + ctlsz];
            let code = &buf[cs..cs + csz];
            let st = if code.starts_with(&CS_MAGIC) {
                Some(ShaderStage::Cs)
            } else {
                sph_stage(code)
            }
            .ok_or_else(|| bad(label, format!("DNBC shader at {base_off:#x}+{o:#x}: no stage")))?;
            if let Some(why) = check_shader(st, ctl, code) {
                return Err(bad(
                    label,
                    format!("DNBC shader record at {base_off:#x}+{o:#x} ({}): {why}", st.short()),
                ));
            }
            out.push(ExtractedShader {
                source: format!("{label}#UE3@{base_off:x}+{o:x}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
            let next_end = o
                .saturating_add(0x20)
                .saturating_add(xoff)
                .saturating_add(xsz);
            pos = next_end.max(o + 4);
        } else {
            pos = o + 4;
        }
    }
    Ok(())
}

fn dnbc_at(
    d: &[u8],
    bs: usize,
    label: &str,
    max_blob_bytes: usize,
    out: &mut Vec<ExtractedShader>,
) -> Result<usize, SplitError> {
    if bs < 8 || bs >= d.len() {
        return Ok(0);
    }
    let uncomp = u32_le(d, bs - 8).unwrap() as usize;
    let comp = u32_le(d, bs - 4).unwrap() as usize;
    if !(0x100..=0x40_0000).contains(&uncomp)
        || comp < 0x20
        || comp > uncomp.saturating_add(0x1000)
        || bs.checked_add(comp).is_none_or(|e| e > d.len())
        || uncomp > max_blob_bytes
    {
        return Ok(0);
    }
    let Ok(dec) = decompress_lz4_block(&d[bs..bs + comp], uncomp, max_blob_bytes) else {
        return Ok(0);
    };
    if !dec.starts_with(&DNBC_MAGIC) {
        return Ok(0);
    }
    extract_dnbc_uncompressed(&dec, label, bs, out)?;
    Ok(bs + comp)
}

/// Extracts BioShock Infinite-style LZ4-compressed or raw `DNBC` shader records.
pub fn extract_ue3_dnbc_shaders(
    d: &[u8],
    label: &str,
    max_blob_bytes: usize,
) -> Result<Vec<ExtractedShader>, SplitError> {
    if memchr::memmem::find(d, &DNBC_MAGIC).is_none() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut end_cov = 0usize;
    while let Some(rel) = memchr::memmem::find(&d[pos..], &DNBC_MAGIC) {
        let o = pos + rel;
        if o < end_cov {
            pos = end_cov;
            continue;
        }
        let mut end = 0usize;
        if o >= 9 {
            for back in 1..=3usize {
                let t0 = d[o - back];
                let ok_token = if back == 1 {
                    let lit = t0 >> 4;
                    (4..15).contains(&lit)
                } else {
                    (t0 >> 4) == 15
                };
                if ok_token {
                    end = dnbc_at(d, o - back, label, max_blob_bytes, &mut out)?;
                    if end != 0 {
                        break;
                    }
                }
            }
        }
        if end != 0 {
            end_cov = end;
            pos = end;
        } else {
            let limit = d.len().min(o.saturating_add(0x20_0000));
            extract_dnbc_uncompressed(&d[o..limit], label, o, &mut out)?;
            pos = o + 4;
        }
    }
    Ok(out)
}

/// Extracts NVN shader records from an uncompressed UE3 shader cache (`BMSG` or decoded `.xxx`).
pub fn extract_ue3_shaders(
    d: &[u8],
    label: &str,
    max_blob_bytes: usize,
) -> Result<Vec<ExtractedShader>, SplitError> {
    if memchr::memmem::find(d, &DNBC_MAGIC).is_some() {
        let dnbc = extract_ue3_dnbc_shaders(d, label, max_blob_bytes)?;
        if !dnbc.is_empty() {
            return Ok(dnbc);
        }
    }
    let mut out = Vec::new();
    for c in find_all(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() {
            continue;
        }
        let n = u32_le(d, c + 0x704).unwrap() as usize;
        let Some(a) = c.checked_sub(n) else {
            continue;
        };
        if a < 12 || (d[a..a + 4] != GFX_MAGIC && d[a..a + 4] != CS_MAGIC) {
            continue;
        }
        let mut nctl = None;
        for k in [4usize, 8] {
            if a >= k + 4 {
                let ln = u32_le(d, a - k - 4).unwrap() as usize;
                let lc = u32_le(d, a - k).unwrap() as usize;
                if ln == n && (0x760..=0x1000).contains(&lc) {
                    nctl = Some(lc);
                    break;
                }
            }
        }
        let Some(nctl) = nctl else {
            continue;
        };
        if c.checked_add(nctl).is_none_or(|e| e > d.len()) {
            continue;
        }
        let ctl = &d[c..c + nctl];
        let code = &d[a..c];
        let st = if code.starts_with(&CS_MAGIC) {
            Some(ShaderStage::Cs)
        } else {
            sph_stage(code)
        }
        .ok_or_else(|| bad(label, format!("UE3 shader record at {c:#x}: no stage")))?;
        if let Some(why) = check_shader(st, ctl, code) {
            return Err(bad(
                label,
                format!("UE3 shader record at {c:#x} ({}): {why}", st.short()),
            ));
        }
        out.push(ExtractedShader {
            source: format!("{label}#UE3@{c:x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    Ok(out)
}

/// Streams and scans a UE3 global shader cache (`BMSG`) or package (`.xxx` / `.upk`).
pub fn scan_ue3_reader<R: Read + Seek + ?Sized>(
    reader: &mut R,
    total_len: u64,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let head_len = total_len.min(16) as usize;
    let head = read_bounded_vec(reader, "UE3", 0, head_len as u64, 16)?;
    let body = if head.starts_with(&UE3_TAG) {
        let mut oodle_dec = None;
        let mut oodle_checked = false;
        let mut cb = |blk: &[u8], uncomp_len: usize| -> Result<Vec<u8>, archives::ArchiveError> {
            if !oodle_checked {
                oodle_dec = super::oodle::new_block_decoder();
                oodle_checked = true;
            }
            let Some(dec) = oodle_dec.as_mut() else {
                return Err(archives::ArchiveError::UnsupportedCompression {
                    format: "UE3",
                    method: "Oodle".to_string(),
                });
            };
            let mut dst = vec![0u8; uncomp_len];
            let got = dec(blk, &mut dst).map_err(|e| archives::ArchiveError::CorruptData {
                format: "UE3",
                detail: format!("Oodle block decode failed: {e}"),
            })?;
            if got != uncomp_len {
                return Err(archives::ArchiveError::UnexpectedEof {
                    format: "UE3",
                    expected: uncomp_len as u64,
                    decoded: got as u64,
                });
            }
            Ok(dst)
        };
        decode_ue3_body_reader(reader, total_len, max_blob_bytes, Some(&mut cb))?
    } else {
        read_bounded_vec(reader, "UE3", 0, total_len, max_blob_bytes)?
    };
    out.extend(extract_ue3_shaders(&body, label, max_blob_bytes)?)
}

/// [`ContainerScanner`] for Unreal Engine 3 `BMSG` caches and `.xxx`/`.upk` packages.
pub struct Ue3Scanner;

impl ContainerScanner for Ue3Scanner {
    fn name(&self) -> &'static str {
        "ue3"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&BMSG_MAGIC) || is_ue3_package_head(head)
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        scan_ue3_reader(reader, ctx.total_size, ctx.label, out, ctx.max_blob_bytes)
    }
}
