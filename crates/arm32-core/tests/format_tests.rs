// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Tests for `arm32_core::format`: artifact v1 parsing, validation (CO-14), `REVMAP` lookup (CO-12) and the
//! indirect-branch hash table builder (arm32.md §5.1).

use arm32_core::format::{
    ARTIFACT_FORMAT, ARTIFACT_MAGIC, ArtifactView, CODE_ALIGN, EMPTY_KEY, EntryRecord,
    FLAG_HAS_T32, FallbackRecord, FormatError, HASH_MUL, HASH_PROBES, HEADER_SIZE, HashTableError,
    Header, HleRecord, LayoutRecord, ModuleRecord, RegionKind, RevmapKind, RevmapRecord,
    SECTION_ALIGN, SECTION_COUNT, SECTION_ENTRY_SIZE, SectionEntry, SectionKind, TRAILER_SIZE,
    XLATE_ABI, XLATE_REVISION, build_hash_table, options_digest, sha256,
};

fn align_up(v: usize, align: usize) -> usize {
    (v + (align - 1)) & !(align - 1)
}

#[allow(clippy::too_many_arguments)]
fn build_artifact(
    modules: &[ModuleRecord],
    layouts: &[LayoutRecord],
    code: &[u8],
    entries: &[EntryRecord],
    revmap: &[RevmapRecord],
    fallbacks: &[FallbackRecord],
    hles: &[HleRecord],
    strings: &[u8],
) -> Vec<u8> {
    let mut mods_raw = Vec::new();
    for m in modules {
        mods_raw.extend_from_slice(&m.to_bytes());
    }
    let mut lay_raw = Vec::new();
    for l in layouts {
        lay_raw.extend_from_slice(&l.to_bytes());
    }
    let mut ent_raw = Vec::new();
    for e in entries {
        ent_raw.extend_from_slice(&e.to_bytes());
    }
    let mut rev_raw = Vec::new();
    for r in revmap {
        rev_raw.extend_from_slice(&r.to_bytes());
    }
    let mut fb_raw = Vec::new();
    for f in fallbacks {
        fb_raw.extend_from_slice(&f.to_bytes());
    }
    let mut hle_raw = Vec::new();
    for h in hles {
        hle_raw.extend_from_slice(&h.to_bytes());
    }
    let payloads: [&[u8]; SECTION_COUNT] = [
        &mods_raw, &lay_raw, code, &ent_raw, &rev_raw, &fb_raw, &hle_raw, strings,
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
        flags: FLAG_HAS_T32,
        module_count: modules.len() as u32,
        input_digest: sha256(&mods_raw),
        options_digest: sha256(b"opts"),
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

fn resign(buf: &mut [u8]) {
    let body_end = buf.len() - TRAILER_SIZE;
    let d = sha256(&buf[..body_end]);
    buf[body_end..].copy_from_slice(&d);
}

fn sample_modules() -> [ModuleRecord; 2] {
    [
        ModuleRecord {
            file_sha256: sha256(b"mod-a"),
            guest_base: 0x0010_0000,
            image_size: 0x0002_0000,
            text_off: 0,
            text_size: 0x0001_0000,
            flags: 0,
            name_off: 0,
        },
        ModuleRecord {
            file_sha256: sha256(b"mod-b"),
            guest_base: 0x0020_0000,
            image_size: 0x0001_0000,
            text_off: 0,
            text_size: 0x0000_8000,
            flags: 1,
            name_off: 6,
        },
    ]
}

fn sample_artifact() -> Vec<u8> {
    let mods = sample_modules();
    let layouts = [
        LayoutRecord {
            kind: RegionKind::Guard as u32,
            base: 0,
            size: 0x0001_0000,
            perms: 0,
        },
        LayoutRecord {
            kind: RegionKind::Module as u32,
            base: 0x0010_0000,
            size: 0x0002_0000,
            perms: 5,
        },
        LayoutRecord {
            kind: RegionKind::Guard as u32,
            base: 0xFE00_0000,
            size: 0x0200_0000,
            perms: 0,
        },
    ];
    let mut code = vec![0xAAu8; 64];
    code[8..16].fill(0);
    let entries = [
        EntryRecord {
            key: 0x0010_0000,
            code_off: 16,
        },
        EntryRecord {
            key: 0x0010_0021,
            code_off: 32,
        },
    ];
    // Decreasing and interleaved A32/T32 keys (CO-12).
    let revmap = [
        RevmapRecord {
            code_off: 0,
            key: 0,
            it_state: 0,
            kind: RevmapKind::Stub as u8,
        },
        RevmapRecord {
            code_off: 16,
            key: 0x0020_0000,
            it_state: 0,
            kind: RevmapKind::Insn as u8,
        },
        RevmapRecord {
            code_off: 24,
            key: 0x0010_0021,
            it_state: 0x18,
            kind: RevmapKind::Insn as u8,
        },
        RevmapRecord {
            code_off: 40,
            key: 0x0010_0004,
            it_state: 0,
            kind: RevmapKind::Insn as u8,
        },
    ];
    let fallbacks = [FallbackRecord {
        key: 0x0010_0010,
        reason: 3,
    }];
    let hles = [HleRecord {
        key: 0x0010_0040,
        id: 7,
        name_off: 12,
    }];
    build_artifact(
        &mods,
        &layouts,
        &code,
        &entries,
        &revmap,
        &fallbacks,
        &hles,
        b"mod-a\0mod-b\0hle_fn\0",
    )
}

#[test]
fn round_trip_and_module_verification() {
    let buf = sample_artifact();
    let view = ArtifactView::parse(&buf).unwrap();
    assert_eq!(view.module_count(), 2);
    assert_eq!(view.entries().len(), 2);
    assert_eq!(view.fallbacks().len(), 1);
    assert_eq!(view.hles().len(), 1);
    assert_eq!(view.layouts().len(), 3);
    assert_eq!(view.code.len(), 64);

    let ok_digests = [sha256(b"mod-a"), sha256(b"mod-b")];
    view.verify_modules(&ok_digests).unwrap();

    // CO-14: wrong count, swapped order, modified digest.
    assert_eq!(
        view.verify_modules(&ok_digests[..1]),
        Err(FormatError::BadModuleCount {
            expected: 2,
            actual: 1
        })
    );
    let swapped = [sha256(b"mod-b"), sha256(b"mod-a")];
    assert_eq!(
        view.verify_modules(&swapped),
        Err(FormatError::ModuleMismatch { index: 0 })
    );
    let changed = [sha256(b"mod-a"), sha256(b"mod-x")];
    assert_eq!(
        view.verify_modules(&changed),
        Err(FormatError::ModuleMismatch { index: 1 })
    );
}

/// An artifact made with other options is refused (arm32.md §6.2). The digest is pinned to the encoding §6.1 gives,
/// computed apart from this crate; binding order and repeats do not count, a name, an id or the block limit does.
#[test]
fn options_digest_binds_the_options() {
    let view_buf = sample_artifact();
    let view = ArtifactView::parse(&view_buf).unwrap();
    view.verify_options(&sha256(b"opts")).unwrap();
    assert_eq!(
        view.verify_options(&options_digest(256, &[])),
        Err(FormatError::OptionsMismatch)
    );

    let base = options_digest(256, &[("nnosGetTick", 7), ("abort", 3)]);
    let hex: String = base.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "35b87d99d7f210ef47a45e6010a1ae62ce102898d955e90875079c8a09ad7894"
    );
    assert_eq!(
        options_digest(256, &[("abort", 3), ("nnosGetTick", 7), ("abort", 3)]),
        base
    );
    for other in [
        options_digest(255, &[("abort", 3), ("nnosGetTick", 7)]),
        options_digest(256, &[("abort", 4), ("nnosGetTick", 7)]),
        options_digest(256, &[("abortx", 3), ("nnosGetTick", 7)]),
        options_digest(256, &[("nnosGetTick", 7)]),
    ] {
        assert_ne!(other, base);
    }
}

#[test]
fn rejects_bad_header_digest_and_layout() {
    // carry-over: #3332 pack_arm32.py, #3624 PackCheck.java:140,149 (CO-14)
    let base = sample_artifact();

    assert_eq!(
        ArtifactView::parse(&base[..16]),
        Err(FormatError::Truncated)
    );

    let mut b = base.clone();
    b[0] = b'X';
    resign(&mut b);
    assert_eq!(ArtifactView::parse(&b), Err(FormatError::BadMagic));

    let mut b = base.clone();
    b[0x08..0x0C].copy_from_slice(&2u32.to_le_bytes());
    resign(&mut b);
    assert_eq!(ArtifactView::parse(&b), Err(FormatError::FormatVersion(2)));

    let mut b = base.clone();
    b[0x10..0x14].copy_from_slice(&9u32.to_le_bytes());
    resign(&mut b);
    assert_eq!(ArtifactView::parse(&b), Err(FormatError::XlateAbi(9)));

    let mut b = base.clone();
    b[0x14..0x18].copy_from_slice(&(XLATE_REVISION + 1).to_le_bytes());
    resign(&mut b);
    assert_eq!(
        ArtifactView::parse(&b),
        Err(FormatError::XlateRevision(XLATE_REVISION + 1))
    );

    // Flipped byte without re-signing fails trailer SHA-256.
    let mut b = base.clone();
    b[0x20] ^= 1;
    assert_eq!(ArtifactView::parse(&b), Err(FormatError::BadTrailerDigest));

    // Re-signed with corrupted input_digest fails input_digest check.
    let mut b = base.clone();
    b[0x20] ^= 1;
    resign(&mut b);
    assert_eq!(ArtifactView::parse(&b), Err(FormatError::BadInputDigest));

    // Unaligned and overlapping LAYOUT records.
    let mods = sample_modules();
    let bad_align = build_artifact(
        &mods,
        &[LayoutRecord {
            kind: RegionKind::Heap as u32,
            base: 0x0001_1000,
            size: 0x0001_0000,
            perms: 3,
        }],
        &[],
        &[],
        &[],
        &[],
        &[],
        b"",
    );
    assert_eq!(ArtifactView::parse(&bad_align), Err(FormatError::BadLayout));
    let overlap = build_artifact(
        &mods,
        &[
            LayoutRecord {
                kind: RegionKind::Module as u32,
                base: 0x0010_0000,
                size: 0x0002_0000,
                perms: 5,
            },
            LayoutRecord {
                kind: RegionKind::Heap as u32,
                base: 0x0011_0000,
                size: 0x0002_0000,
                perms: 3,
            },
        ],
        &[],
        &[],
        &[],
        &[],
        &[],
        b"",
    );
    assert_eq!(ArtifactView::parse(&overlap), Err(FormatError::BadLayout));
}

#[test]
fn revmap_lookup_handles_decreasing_and_interleaved_keys() {
    // carry-over: #3624 engine/host/dm.h:138-181 (CO-12)
    let buf = sample_artifact();
    let view = ArtifactView::parse(&buf).unwrap();
    assert_eq!(view.lookup_revmap(0).unwrap().kind, RevmapKind::Stub as u8);
    assert_eq!(view.lookup_revmap(15).unwrap().key, 0);
    assert_eq!(view.lookup_revmap(16).unwrap().key, 0x0020_0000);
    assert_eq!(view.lookup_revmap(23).unwrap().key, 0x0020_0000);
    let r = view.lookup_revmap(39).unwrap();
    assert_eq!((r.key, r.it_state), (0x0010_0021, 0x18));
    assert_eq!(view.lookup_revmap(40).unwrap().key, 0x0010_0004);
    assert_eq!(view.lookup_revmap(1000).unwrap().key, 0x0010_0004);
}

#[test]
fn hash_table_builder_is_deterministic_and_grows() {
    let (empty, shift) = build_hash_table(&[], 0x1000).expect("hash table");
    assert_eq!(empty.len(), 1024 + HASH_PROBES);
    assert_eq!(shift, 32 - 10);
    assert!(empty.iter().all(|s| s.key == EMPTY_KEY && s.host == 0));

    let mut entries = Vec::new();
    for i in 0..700u32 {
        entries.push(EntryRecord {
            key: 0x0010_0000 + i * 4,
            code_off: 16 + i * 8,
        });
    }
    let mut rev = entries.clone();
    rev.reverse();
    let (t1, s1) = build_hash_table(&entries, 0x5000_0000).expect("hash table");
    let (t2, s2) = build_hash_table(&rev, 0x5000_0000).expect("hash table");
    assert_eq!((&t1, s1), (&t2, s2));
    assert!(t1.len() >= 2048 + HASH_PROBES);

    for e in &entries {
        let h = (e.key.wrapping_mul(HASH_MUL) >> s1) as usize;
        let hit = t1[h..h + HASH_PROBES]
            .iter()
            .find(|slot| slot.key == u64::from(e.key))
            .expect("entry missing from probe window");
        assert_eq!(hit.host, 0x5000_0000 + u64::from(e.code_off));
    }
}

/// The file offset of record `index` of section `kind` (1-based section kind, as in arm32.md §6.1).
fn record_at(buf: &[u8], kind: SectionKind, index: usize) -> usize {
    let entry = HEADER_SIZE as usize + (kind as usize - 1) * SECTION_ENTRY_SIZE;
    let off = u64::from_le_bytes(buf[entry + 8..entry + 16].try_into().unwrap()) as usize;
    off + index * kind.entry_size() as usize
}

fn patched(at: usize, bytes: &[u8]) -> Result<(), FormatError> {
    let mut b = sample_artifact();
    b[at..at + bytes.len()].copy_from_slice(bytes);
    resign(&mut b);
    ArtifactView::parse(&b).map(|_| ())
}

/// A record the runtime would follow must name a whole aligned A64 instruction, a valid
/// key (arm32.md §5.1) and a known kind, and reserved bits stay zero (arm32.md §6.1-§6.3).
#[test]
fn rejects_unusable_offsets_keys_kinds_and_reserved_bits() {
    let base = sample_artifact();
    let e0 = record_at(&base, SectionKind::Entries, 0);
    let r0 = record_at(&base, SectionKind::Revmap, 0);
    let r2 = record_at(&base, SectionKind::Revmap, 2);
    let f0 = record_at(&base, SectionKind::Fallback, 0);
    let h0 = record_at(&base, SectionKind::Hle, 0);
    let m0 = record_at(&base, SectionKind::Modules, 0);
    // ENTRIES: code_off 17 and 18 are not instruction boundaries; 60 is the last whole instruction of 64 bytes.
    assert_eq!(
        patched(e0 + 4, &17u32.to_le_bytes()),
        Err(FormatError::BadEntries)
    );
    assert_eq!(
        patched(e0 + 4, &18u32.to_le_bytes()),
        Err(FormatError::BadEntries)
    );
    assert_eq!(patched(e0 + 4, &60u32.to_le_bytes()), Ok(()));
    // ENTRIES: an A32 key with bit 1 set is not an entry.
    assert_eq!(
        patched(e0, &0x0010_0002u32.to_le_bytes()),
        Err(FormatError::BadEntries)
    );
    // REVMAP: an unknown kind, a first record that is not the exit_common stub, an unaligned offset, a bad key,
    // nonzero padding.
    assert_eq!(patched(r0 + 9, &[7]), Err(FormatError::BadRevmap));
    assert_eq!(
        patched(r0 + 9, &[RevmapKind::Insn as u8]),
        Err(FormatError::BadRevmap)
    );
    assert_eq!(
        patched(r2, &26u32.to_le_bytes()),
        Err(FormatError::BadRevmap)
    );
    assert_eq!(
        patched(r2 + 4, &0x0010_0006u32.to_le_bytes()),
        Err(FormatError::BadRevmap)
    );
    assert_eq!(patched(r2 + 10, &[1]), Err(FormatError::BadRevmap));
    // FALLBACK and HLE keys.
    assert_eq!(
        patched(f0, &0x0010_0012u32.to_le_bytes()),
        Err(FormatError::BadFallback)
    );
    assert_eq!(
        patched(h0, &0x0010_0042u32.to_le_bytes()),
        Err(FormatError::BadHle)
    );
    // Reserved header flags and module padding.
    assert_eq!(
        patched(0x18, &3u32.to_le_bytes()),
        Err(FormatError::Reserved)
    );
    assert_eq!(patched(m0 + 0x38, &[1]), Err(FormatError::Reserved));

    // CODE must hold whole instructions, and populated CODE starts with the exit_common stub's REVMAP record.
    let mods = sample_modules();
    let stub = [RevmapRecord {
        code_off: 0,
        key: 0,
        it_state: 0,
        kind: RevmapKind::Stub as u8,
    }];
    let short = build_artifact(&mods, &[], &[0; 4], &[], &stub, &[], &[], b"");
    assert_eq!(
        ArtifactView::parse(&short),
        Err(FormatError::BadSectionTable)
    );
    assert_eq!(
        patched(record_at(&base, SectionKind::Code, 0) + 8, &[1]),
        Err(FormatError::Reserved)
    );
    let odd = build_artifact(&mods, &[], &[0; 66], &[], &stub, &[], &[], b"");
    assert_eq!(ArtifactView::parse(&odd), Err(FormatError::BadSectionTable));
    let no_map = build_artifact(&mods, &[], &[0; 64], &[], &[], &[], &[], b"");
    assert_eq!(ArtifactView::parse(&no_map), Err(FormatError::BadRevmap));
    let ok = build_artifact(&mods, &[], &[0; 64], &[], &stub, &[], &[], b"");
    assert!(ArtifactView::parse(&ok).is_ok());
    let empty = build_artifact(&mods, &[], &[], &[], &[], &[], &[], b"");
    assert!(ArtifactView::parse(&empty).is_ok());
}

/// Out-of-range indices return `None` instead of overflowing.
#[test]
fn record_accessors_reject_huge_indices() {
    let buf = sample_artifact();
    let view = ArtifactView::parse(&buf).unwrap();
    assert_eq!(view.module(usize::MAX / 64), None);
    assert_eq!(view.module(2), None);
    assert_eq!(view.revmap_at(usize::MAX / 12), None);
    assert_eq!(view.revmap_at(4), None);
    assert!(view.revmap_at(3).is_some());
}

/// Duplicate keys are refused instead of growing the table forever.
#[test]
fn hash_table_builder_rejects_duplicate_keys() {
    let dup = vec![
        EntryRecord {
            key: 0x1000,
            code_off: 16,
        };
        9
    ];
    assert_eq!(
        build_hash_table(&dup, 0).map(|_| ()),
        Err(HashTableError::DuplicateKey(0x1000))
    );
}

/// Nine distinct keys that share a home slot at the initial 1024 slots overflow the 8-probe
/// window, so the table must grow, and every key is still found inside its probe window.
#[test]
fn hash_table_grows_for_a_ninth_colliding_key() {
    let shift0 = 32 - 10;
    let home = |k: u32| (k.wrapping_mul(HASH_MUL) >> shift0) as usize;
    let keys: Vec<u32> = (0..u32::MAX / 4)
        .map(|i| i * 4)
        .filter(|&k| home(k) == 0)
        .take(9)
        .collect();
    assert_eq!(keys.len(), 9);
    let entries: Vec<EntryRecord> = keys
        .iter()
        .enumerate()
        .map(|(i, &key)| EntryRecord {
            key,
            code_off: 16 * i as u32,
        })
        .collect();
    let (table, shift) = build_hash_table(&entries, 0x9000).expect("hash table");
    assert!(shift < shift0, "the table grew");
    assert!(table.len() > 1024 + HASH_PROBES);
    // Eight of them alone still fit at 1024 slots.
    let (small, s8) = build_hash_table(&entries[..8], 0).expect("hash table");
    assert_eq!((small.len(), s8), (1024 + HASH_PROBES, shift0));
    for e in &entries {
        let h = (e.key.wrapping_mul(HASH_MUL) >> shift) as usize;
        let hit = table[h..h + HASH_PROBES]
            .iter()
            .find(|s| s.key == u64::from(e.key))
            .expect("in its probe window");
        assert_eq!(hit.host, 0x9000 + u64::from(e.code_off));
    }
}
