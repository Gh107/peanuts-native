// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// NintendoWare Bezel Engine archive (SCNE / ASST) scanner
// (packer/formats/ssr_bea.py + bea_members).

use std::io::{Read, Seek};

use archives::bea::{BEA_MAGIC, BeaReader};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};

use super::scan_blob_inner;

/// Streams a `.bea` (`SCNE`) archive entry-by-entry and scans each entry recursively via `scan_blob`.
pub fn scan_bea_reader<R: Read + Seek>(
    reader: R,
    total_size: u64,
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut budgets = None;
    scan_bea_reader_with_budget(
        reader,
        total_size,
        label,
        out,
        depth,
        &mut budgets,
        max_blob_bytes,
    )
}

/// Same as [`scan_bea_reader`], threading the caller's nested expansion budget across entries.
pub(super) fn scan_bea_reader_with_budget<R: Read + Seek>(
    reader: R,
    total_size: u64,
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    left: &mut Option<[usize; 2]>,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut bea = BeaReader::open(reader, total_size)?;
    let entries = bea.entries().to_vec();
    for entry in entries {
        let data = bea.read_entry(&entry, max_blob_bytes)?;
        let mlabel = format!("{label}/{}", entry.path);
        scan_blob_inner(&data, &mlabel, out, depth + 1, left, max_blob_bytes)?;
    }
    Ok(())
}

/// [`ContainerScanner`] implementation for NintendoWare Bezel Engine `.bea` (`SCNE`) archives.
pub struct BeaScanner;

impl ContainerScanner for BeaScanner {
    fn name(&self) -> &'static str {
        "bea"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&BEA_MAGIC)
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        scan_bea_reader(
            reader,
            ctx.total_size,
            ctx.label,
            out,
            ctx.depth,
            ctx.max_blob_bytes,
        )
    }
}
