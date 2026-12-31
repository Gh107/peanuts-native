// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Game Freak Trinity pack (ONEPACK\0 .trpfs + .trpfd) scanner
// (packer/formats/ssr_trinity.py + trpfs_jobs, trinity_shaders).
// Handles issue #561 (out-of-bounds pack tables) and issue #462 (refused Oodle entries tracking).

use std::collections::HashMap;
use std::io::{Read, Seek};

use archives::ArchiveError;
use archives::trinity::{ONEPACK_MAGIC, TRINITY_COMP_OODLE, TrinityFsReader, parse_trpfd};
use sha2::{Digest, Sha256};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::scanner::{ContainerScanner, ReadSeek, ScanContext};

use super::{bad, oodle, scan_blob_inner};

/// Summary of files refused by the Oodle decoder during a Trinity scan (GitHub issue #462).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TrinityScanReport {
    pub lost_count: usize,
    pub first_lost: Option<String>,
}

/// Returns the lowercased sibling `.trpfd` path for a `.trpfs` path.
pub fn trpfd_sibling_key(rel: &str) -> Option<String> {
    if !rel
        .as_bytes()
        .last_chunk::<6>()?
        .eq_ignore_ascii_case(b".trpfs")
    {
        return None;
    }
    let mut key = rel[..rel.len() - 6].to_ascii_lowercase();
    key.push_str(".trpfd");
    Some(key)
}

/// Returns the lowercased sibling `.trpfs` path for a `.trpfd` path.
pub fn trpfs_sibling_key(rel: &str) -> Option<String> {
    if !rel
        .as_bytes()
        .last_chunk::<6>()?
        .eq_ignore_ascii_case(b".trpfd")
    {
        return None;
    }
    let mut key = rel[..rel.len() - 6].to_ascii_lowercase();
    key.push_str(".trpfs");
    Some(key)
}

/// Indexes all `.trpfd` files by lowercased relative path.
pub(super) fn index_trpfd<'a>(paths: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    paths
        .enumerate()
        .filter(|(_, rel)| {
            rel.as_bytes()
                .last_chunk::<6>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".trpfd"))
        })
        .map(|(idx, rel)| (rel.to_ascii_lowercase(), idx))
        .collect()
}

/// Indexes all `.trpfs` files by lowercased relative path.
pub(super) fn index_trpfs<'a>(paths: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    paths
        .enumerate()
        .filter(|(_, rel)| {
            rel.as_bytes()
                .last_chunk::<6>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".trpfs"))
        })
        .map(|(idx, rel)| (rel.to_ascii_lowercase(), idx))
        .collect()
}

fn empty_block_reason(comp: &[u8]) -> Option<String> {
    let lead_zeros = comp.iter().take_while(|&&b| b == 0).count();
    if comp.is_empty() || lead_zeros < 16.min(comp.len()) {
        return None;
    }
    let detail = if lead_zeros == comp.len() {
        "all of it".to_string()
    } else {
        format!("its first {lead_zeros} bytes")
    };
    Some(format!(
        "the game file is damaged: a compressed block of {} bytes has no data ({detail} zeros)",
        comp.len()
    ))
}

/// Scans a Trinity `.trpfs` stream paired with its `.trpfd` descriptor bytes.
///
/// Tracks any Oodle-compressed entries explicitly refused by the decoder (`count == 0` reply)
/// instead of aborting the whole pack range (issue #462). If an Oodle entry is encountered when
/// no decoder binary/host is available, fails closed with `UnsupportedCompression("Oodle")`.
pub fn scan_trinity_reader<R: Read + Seek>(
    trpfd_bytes: &[u8],
    trpfs_reader: R,
    trpfs_size: u64,
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    max_blob_bytes: usize,
) -> Result<TrinityScanReport, SplitError> {
    let mut client = oodle::new_client();
    let has_decoder = client.is_some();
    let mut decode = |raw: &[u8], dst: &mut [u8]| -> std::io::Result<Option<usize>> {
        match client.as_mut() {
            Some(c) => c.decode_or_refuse(raw, dst),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no Oodle decoder configured",
            )),
        }
    };
    scan_trinity_reader_with_decoder(
        trpfd_bytes,
        trpfs_reader,
        trpfs_size,
        label,
        out,
        depth,
        max_blob_bytes,
        if has_decoder { Some(&mut decode) } else { None },
    )
}

/// Callback decoding one Trinity Oodle block, returning `Ok(None)` when the worker refused it.
pub type TrinityOodleCallback<'a> =
    &'a mut dyn FnMut(&[u8], &mut [u8]) -> std::io::Result<Option<usize>>;

/// Same as [`scan_trinity_reader`] with an explicit optional Oodle callback for testing.
#[allow(clippy::too_many_arguments)]
pub fn scan_trinity_reader_with_decoder<R: Read + Seek>(
    trpfd_bytes: &[u8],
    trpfs_reader: R,
    trpfs_size: u64,
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    max_blob_bytes: usize,
    mut oodle_cb: Option<TrinityOodleCallback<'_>>,
) -> Result<TrinityScanReport, SplitError> {
    let desc = parse_trpfd(trpfd_bytes)?;
    let mut fs = TrinityFsReader::open(trpfs_reader, trpfs_size, &desc)?;
    let packs = fs.packs().to_vec();
    let mut report = TrinityScanReport::default();

    for pack in packs {
        let entries = fs.pack_entries(pack.offset)?;
        for entry in entries {
            let elabel = format!("{label}#{}#{:016x}", pack.name, entry.hash);
            let data = if entry.compression == TRINITY_COMP_OODLE {
                let Some(cb) = oodle_cb.as_deref_mut() else {
                    return Err(SplitError::Archive(ArchiveError::UnsupportedCompression {
                        format: "Trinity",
                        method: "Oodle".to_string(),
                    }));
                };
                if entry.uncomp_size > max_blob_bytes as u64 {
                    return Err(SplitError::Archive(ArchiveError::SizeLimitExceeded {
                        format: "Trinity",
                        claimed: entry.uncomp_size,
                        limit: max_blob_bytes as u64,
                    }));
                }
                let raw = fs.read_entry_raw(&entry, max_blob_bytes)?;
                let mut dst = vec![0u8; entry.uncomp_size as usize];
                match cb(&raw, &mut dst) {
                    Ok(Some(n)) if n == dst.len() => dst,
                    Ok(Some(n)) => {
                        return Err(SplitError::Archive(ArchiveError::UnexpectedEof {
                            format: "Trinity",
                            expected: dst.len() as u64,
                            decoded: n as u64,
                        }));
                    }
                    Ok(None) => {
                        let why = if let Some(empty) = empty_block_reason(&raw) {
                            format!("{elabel}: {empty}, at {:#x} of the file", entry.data_offset)
                        } else {
                            let h = Sha256::digest(&raw);
                            format!(
                                "{elabel}: Oodle decoder refused {} -> {} byte stream at {:#x} (sha256 {})",
                                raw.len(),
                                entry.uncomp_size,
                                entry.data_offset,
                                hex::encode(&h[..8])
                            )
                        };
                        if report.first_lost.is_none() {
                            report.first_lost = Some(why);
                        }
                        report.lost_count += 1;
                        continue;
                    }
                    Err(e) => {
                        return Err(bad(elabel, format!("Oodle worker failed: {e}")));
                    }
                }
            } else if entry.data_size == entry.uncomp_size {
                fs.read_entry_raw(&entry, max_blob_bytes)?
            } else {
                return Err(bad(
                    elabel,
                    format!(
                        "unknown Trinity compression {} ({} -> {} bytes)",
                        entry.compression, entry.data_size, entry.uncomp_size
                    ),
                ));
            };

            let mut budgets = None;
            scan_blob_inner(&data, &elabel, out, depth + 1, &mut budgets, max_blob_bytes)?;
        }
    }

    Ok(report)
}

/// [`ContainerScanner`] marker for Game Freak Trinity `ONEPACK\0` archives (`.trpfs`).
/// Standalone scanning requires the sibling `.trpfd` descriptor; paired directory/RomFS/NUP
/// scans invoke [`scan_trinity_reader`] directly.
pub struct TrinityScanner;

impl ContainerScanner for TrinityScanner {
    fn name(&self) -> &'static str {
        "trinity"
    }

    fn matches_head(&self, _rel: &str, head: &[u8], _total_size: u64) -> bool {
        head.starts_with(&ONEPACK_MAGIC)
    }

    fn scan_reader(
        &self,
        _reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        _out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        Err(bad(
            ctx.label,
            "Trinity ONEPACK archive requires its sibling .trpfd descriptor",
        ))
    }
}
