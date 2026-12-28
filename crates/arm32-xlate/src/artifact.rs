// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Deterministic writer for AOT artifact format v1 (`PNA32XL\0`, arm32.md §6).

use arm32_core::format::{
    ARTIFACT_FORMAT, ARTIFACT_MAGIC, CODE_ALIGN, EntryRecord, FallbackRecord, HEADER_SIZE, Header,
    HleRecord, LayoutRecord, ModuleRecord, RevmapRecord, SECTION_ALIGN, SECTION_COUNT,
    SECTION_ENTRY_SIZE, SectionEntry, SectionKind, TRAILER_SIZE, XLATE_ABI, XLATE_REVISION, sha256,
};

/// Inputs to [`write_artifact`].
#[derive(Clone, Debug)]
pub struct ArtifactInput<'a> {
    /// Module records, kept in load order.
    pub modules: &'a [ModuleRecord],
    /// Guest address-space layout records (sorted by `base` on output).
    pub layouts: &'a [LayoutRecord],
    /// Emitted AArch64 `CODE` section bytes (offset 0 = `exit_common`).
    pub code: &'a [u8],
    /// Block and HLE entry records (sorted by `key` on output).
    pub entries: &'a [EntryRecord],
    /// Host-to-guest reverse map records (sorted by `code_off` on output).
    pub revmap: &'a [RevmapRecord],
    /// Diagnostic fallback records (sorted by `key` on output).
    pub fallbacks: &'a [FallbackRecord],
    /// HLE binding records (sorted by `key` on output).
    pub hles: &'a [HleRecord],
    /// NUL-terminated strings referenced by `name_off` fields.
    pub strings: &'a [u8],
    /// Canonical SHA-256 digest of translation options (arm32.md §6.1).
    pub options_digest: [u8; 32],
    /// Header `flags` (e.g. `FLAG_HAS_T32`).
    pub flags: u32,
}

fn align_up(v: usize, align: usize) -> usize {
    (v + (align - 1)) & !(align - 1)
}

/// Serializes an artifact buffer deterministically (arm32.md §6.1, §6.7).
pub fn write_artifact(input: &ArtifactInput<'_>) -> Vec<u8> {
    // Sort every table as specified for byte-identical determinism; MODULES stays in load order.
    let mut layouts = input.layouts.to_vec();
    layouts.sort_by_key(|l| l.base);
    let mut entries = input.entries.to_vec();
    entries.sort_by_key(|e| e.key);
    let mut revmap = input.revmap.to_vec();
    revmap.sort_by_key(|r| r.code_off);
    let mut fallbacks = input.fallbacks.to_vec();
    fallbacks.sort_by_key(|f| f.key);
    let mut hles = input.hles.to_vec();
    hles.sort_by_key(|h| h.key);

    let mut mods_raw = Vec::with_capacity(input.modules.len() * 64);
    for m in input.modules {
        mods_raw.extend_from_slice(&m.to_bytes());
    }
    let mut lay_raw = Vec::with_capacity(layouts.len() * 16);
    for l in &layouts {
        lay_raw.extend_from_slice(&l.to_bytes());
    }
    let mut ent_raw = Vec::with_capacity(entries.len() * 8);
    for e in &entries {
        ent_raw.extend_from_slice(&e.to_bytes());
    }
    let mut rev_raw = Vec::with_capacity(revmap.len() * 12);
    for r in &revmap {
        rev_raw.extend_from_slice(&r.to_bytes());
    }
    let mut fb_raw = Vec::with_capacity(fallbacks.len() * 8);
    for f in &fallbacks {
        fb_raw.extend_from_slice(&f.to_bytes());
    }
    let mut hle_raw = Vec::with_capacity(hles.len() * 12);
    for h in &hles {
        hle_raw.extend_from_slice(&h.to_bytes());
    }

    let payloads: [&[u8]; SECTION_COUNT] = [
        &mods_raw,
        &lay_raw,
        input.code,
        &ent_raw,
        &rev_raw,
        &fb_raw,
        &hle_raw,
        input.strings,
    ];

    let mut out = vec![0u8; HEADER_SIZE as usize + SECTION_COUNT * SECTION_ENTRY_SIZE];
    let mut sec_entries = Vec::with_capacity(SECTION_COUNT);
    for (kind, data) in SectionKind::ALL.iter().zip(payloads) {
        let align = if *kind == SectionKind::Code {
            CODE_ALIGN as usize
        } else {
            SECTION_ALIGN
        };
        let off = align_up(out.len(), align);
        out.resize(off, 0);
        out.extend_from_slice(data);
        sec_entries.push(SectionEntry {
            kind: *kind as u32,
            entry_size: kind.entry_size(),
            offset: off as u64,
            size: data.len() as u64,
        });
    }

    let total_size = (out.len() + TRAILER_SIZE) as u64;
    let header = Header {
        magic: ARTIFACT_MAGIC,
        format_version: ARTIFACT_FORMAT,
        header_size: HEADER_SIZE,
        xlate_abi: XLATE_ABI,
        xlate_revision: XLATE_REVISION,
        flags: input.flags,
        module_count: input.modules.len() as u32,
        input_digest: sha256(&mods_raw),
        options_digest: input.options_digest,
        section_count: SECTION_COUNT as u32,
        code_align: CODE_ALIGN,
        total_size,
    };
    out[..HEADER_SIZE as usize].copy_from_slice(&header.to_bytes());
    for (i, se) in sec_entries.iter().enumerate() {
        let start = HEADER_SIZE as usize + i * SECTION_ENTRY_SIZE;
        out[start..start + SECTION_ENTRY_SIZE].copy_from_slice(&se.to_bytes());
    }

    let digest = sha256(&out);
    out.extend_from_slice(&digest);
    out
}
