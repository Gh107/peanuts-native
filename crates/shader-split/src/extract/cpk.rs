// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// CRI CPK container scanner (packer/formats/ssr_cpk.py + packer/cpk.py).

use std::collections::HashSet;
use std::io::{Read, Seek};

use archives::cpk::{CPK_MAGIC, CpkReader};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};

use super::scan_blob_with_limit;

/// Scans every entry (or only entries named in `only`) of a CRI CPK archive using bounded
/// streaming reads and CRILAYLA decompression.
pub fn scan_cpk_reader<R: Read + Seek>(
    reader: R,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
    only: Option<&HashSet<String>>,
) -> Result<(), SplitError> {
    let mut cpk = CpkReader::open(reader)?;
    let entries = cpk.entries().to_vec();
    for entry in entries {
        if let Some(allow) = only {
            if !allow.contains(&entry.path) {
                continue;
            }
        }
        let mlabel = format!("{label}/{}", entry.path);
        let data = cpk.read_entry(&entry, max_blob_bytes)?;
        scan_blob_with_limit(&data, &mlabel, out, max_blob_bytes)?;
    }
    Ok(())
}

/// [`ContainerScanner`] implementation for CRI `.cpk` archives (`CPK `).
pub struct CpkScanner;

impl ContainerScanner for CpkScanner {
    fn name(&self) -> &'static str {
        "cpk"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&CPK_MAGIC)
    }

    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        scan_cpk_reader(reader, ctx.label, out, ctx.max_blob_bytes, None)
    }
}
