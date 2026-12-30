// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// FromSoftware dvdbnd (BDF3 + .bhd5 + DCX/DFLT + BND3) shader scanner
// (packer/formats/ssr_bdt.py + bdt_shaders).

use std::collections::HashMap;
use std::io::{Read, Seek};

use archives::bdt::{
    BDF3_MAGIC, BND3_MAGIC, BdtReader, Bhd5Entry, DCX_MAGIC, decode_dcx, parse_bhd5_reader,
    parse_bnd3_entries,
};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};
use crate::types::GLSLC_MAGIC;

use super::{bad, extract_glslc};

/// Returns the lowercased sibling `.bhd5` path for a `.bdt` path.
pub fn bhd5_sibling_key(rel: &str) -> Option<String> {
    if !rel
        .as_bytes()
        .last_chunk::<4>()?
        .eq_ignore_ascii_case(b".bdt")
    {
        return None;
    }
    let mut key = rel[..rel.len() - 4].to_ascii_lowercase();
    key.push_str(".bhd5");
    Some(key)
}

/// Returns the lowercased sibling `.bdt` path for a `.bhd5` path.
pub fn bdt_sibling_key(rel: &str) -> Option<String> {
    if !rel
        .as_bytes()
        .last_chunk::<5>()?
        .eq_ignore_ascii_case(b".bhd5")
    {
        return None;
    }
    let mut key = rel[..rel.len() - 5].to_ascii_lowercase();
    key.push_str(".bdt");
    Some(key)
}

/// Indexes all `.bhd5` files by lowercased relative path.
pub(super) fn index_bhd5<'a>(paths: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    paths
        .enumerate()
        .filter(|(_, rel)| {
            rel.as_bytes()
                .last_chunk::<5>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".bhd5"))
        })
        .map(|(idx, rel)| (rel.to_ascii_lowercase(), idx))
        .collect()
}

/// Indexes all `.bdt` files by lowercased relative path.
pub(super) fn index_bdt<'a>(paths: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    paths
        .enumerate()
        .filter(|(_, rel)| {
            rel.as_bytes()
                .last_chunk::<4>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".bdt"))
        })
        .map(|(idx, rel)| (rel.to_ascii_lowercase(), idx))
        .collect()
}

/// Streams a `.bdt` archive paired with its `.bhd5` entry list, extracting GLSLC outputs
/// from any `BND3` (optionally `DCX`-compressed) entries.
pub fn scan_bdt_entries_reader<R: Read + Seek>(
    bdt_reader: R,
    bdt_size: u64,
    entries: Vec<Bhd5Entry>,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let mut bdt = BdtReader::open(bdt_reader, bdt_size, entries);
    let ents = bdt.entries().to_vec();
    for entry in ents {
        let head = bdt.peek_entry_head(&entry, 4)?;
        if head != DCX_MAGIC && head != BND3_MAGIC {
            continue;
        }
        let elabel = format!("{label}#{:08x}", entry.hash);
        let raw = bdt.read_entry(&entry, max_blob_bytes)?;
        let data = if raw.starts_with(&DCX_MAGIC) {
            decode_dcx(&raw, max_blob_bytes)?
        } else {
            raw
        };
        if !data.starts_with(&BND3_MAGIC) || memchr::memmem::find(&data, &GLSLC_MAGIC).is_none() {
            continue;
        }
        let members = parse_bnd3_entries(&data)?;
        for m in members {
            let start = m.offset as usize;
            let end = start.saturating_add(m.size);
            let slice = &data[start..end];
            if slice.starts_with(&GLSLC_MAGIC) {
                let mlabel = format!("{elabel}/{}", m.name);
                out.extend(extract_glslc(slice, &mlabel, false)?)?;
            }
        }
    }
    Ok(())
}

/// Convenience helper parsing the `.bhd5` index from a reader and scanning the paired `.bdt`.
pub fn scan_bdt_with_bhd5_reader<RI: Read + Seek, RD: Read + Seek>(
    mut bhd5_reader: RI,
    bhd5_size: u64,
    bdt_reader: RD,
    bdt_size: u64,
    label: &str,
    out: &mut ShaderCollector,
    max_blob_bytes: usize,
) -> Result<(), SplitError> {
    let entries = parse_bhd5_reader(&mut bhd5_reader, bhd5_size, max_blob_bytes)?;
    scan_bdt_entries_reader(bdt_reader, bdt_size, entries, label, out, max_blob_bytes)
}

/// [`ContainerScanner`] marker for FromSoftware `BDF3` archives.
/// Standalone `.bdt` scanning requires its sibling `.bhd5` hash index; paired directory/RomFS/NUP
/// scans invoke [`scan_bdt_with_bhd5_reader`] directly.
pub struct BdtScanner;

impl ContainerScanner for BdtScanner {
    fn name(&self) -> &'static str {
        "bdt"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&BDF3_MAGIC)
    }

    fn scan_reader(
        &self,
        _reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        _out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        Err(bad(
            ctx.label,
            "BDF3 archive requires its sibling .bhd5 index",
        ))
    }
}
