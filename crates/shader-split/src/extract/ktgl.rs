// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Koei Tecmo KTGL container scanners: SPKG / kt_gz (ssr_kt.py), `.ZL_` (kt_zl) and IDRK / PDRK (ssr_idrk.py).
// Integrates with extract/linkdata.rs helpers for GLSLC and nested archive scanning.

use std::io::{Read, Seek};

use archives::ktgl::{
    IDRK_MAGIC, PDRK_MAGIC, SPKG_MAGIC, decompress_kt_gz, decompress_kt_zl, idrk_decode_to_vec,
    idrk_read_head, scan_idrk_entries_reader,
};
use archives::scanner::read_bounded_vec;

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};
use crate::types::GLSLC_MAGIC;

use super::{extract_glslc_at, linkdata, scan_blob_with_limit};

/// Scans a loose KTGL `SPKG` shader package or `kt_gz` chunked-zlib file (`kt_shaders`).
pub fn scan_kt_blob(
    d: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let decoded = decompress_kt_gz(d, max_blob_bytes)?;
    let data: &[u8] = decoded.as_deref().unwrap_or(d);
    if memchr::memmem::find(data, &GLSLC_MAGIC).is_some() {
        out.extend(extract_glslc_at(data, label, false, 0)?)?;
    }
    if linkdata::has_archive(data) {
        scan_blob_with_limit(data, label, out, max_blob_bytes)?;
    }
    Ok(())
}

/// Streams a Koei Tecmo RDB `.bin` / `.fdata` file (`IDRK0000` / `PDRK0000`),
/// probing only the first 4 decoded bytes of each entry before inflating shader containers
/// (`_S2G` and `_DOK`), strictly enforcing `max_blob_bytes`.
pub fn scan_idrk_reader<R: Read + Seek + ?Sized>(
    reader: &mut R,
    total_len: u64,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut scan_err: Option<SplitError> = None;
    let res = scan_idrk_entries_reader(reader, total_len, |r, entry| {
        let head = idrk_read_head(r, entry, 4)?;
        if head != b"_S2G" && head != b"_DOK" {
            return Ok(());
        }
        let data = idrk_decode_to_vec(r, entry, max_blob_bytes)?;
        let where_label = format!("{label}#IDRK@{:#x}", entry.data_start);
        match extract_glslc_at(&data, &where_label, false, 0).and_then(|s| out.extend(s)) {
            Ok(()) => Ok(()),
            Err(e) => {
                scan_err = Some(e);
                Err(archives::ArchiveError::CorruptData {
                    format: "IDRK",
                    detail: "shader extraction aborted".to_string(),
                })
            }
        }
    });
    if let Some(err) = scan_err {
        return Err(err);
    }
    res?;
    Ok(())
}

/// [`ContainerScanner`] for KTGL `SPKG` packages and `kt_gz` `.gz` files.
pub struct KtSpkgScanner;

impl ContainerScanner for KtSpkgScanner {
    fn name(&self) -> &'static str {
        "kt_spkg"
    }

    fn matches_head(&self, rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&SPKG_MAGIC)
            || (head.starts_with(&65536u32.to_le_bytes()) && rel.to_ascii_lowercase().ends_with(".gz"))
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        let data = read_bounded_vec(reader, "KTGL", 0, ctx.total_size, ctx.max_blob_bytes)?;
        scan_kt_blob(&data, ctx.label, out, ctx.max_blob_bytes)
    }
}

/// [`ContainerScanner`] for KTGL `.ZL_` chunked-zlib stage packages.
pub struct KtZlScanner;

impl ContainerScanner for KtZlScanner {
    fn name(&self) -> &'static str {
        "kt_zl"
    }

    fn matches_head(&self, rel: &str, _head: &[u8], _total_size: u64) -> bool {
        rel.to_ascii_lowercase().ends_with(".zl_")
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        let data = read_bounded_vec(reader, "KTGL", 0, ctx.total_size, ctx.max_blob_bytes)?;
        let decoded = decompress_kt_zl(&data, ctx.max_blob_bytes)?;
        let data: &[u8] = decoded.as_deref().unwrap_or(&data);
        scan_blob_with_limit(data, ctx.label, out, ctx.max_blob_bytes)
    }
}

/// [`ContainerScanner`] for KTGL RDB `IDRK0000` / `PDRK0000` streaming containers.
pub struct KtIdrkScanner;

impl ContainerScanner for KtIdrkScanner {
    fn name(&self) -> &'static str {
        "kt_idrk"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&IDRK_MAGIC) || head.starts_with(&PDRK_MAGIC)
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        scan_idrk_reader(reader, ctx.total_size, ctx.label, out, ctx.max_blob_bytes)
    }
}
