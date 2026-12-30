// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unit, streaming-bounds, and malformed-input negative tests for `crates/archives`.

use std::io::{Cursor, Read, Seek, SeekFrom};

use archives::nup::{
    build_nup, NupBuildPackage, NupCodec, NupNode, NupPackageKind, NupReader, NupSubtree, NUP_DIR_RECORD_SIZE,
    NUP_FILE_RECORD_SIZE, NUP_PACKAGE_RECORD_SIZE, NUP_TOC_HEADER_SIZE,
};
use archives::pfs0::{build_pfs0, Pfs0Reader};
use archives::romfs::{build_romfs, RomFsReader, ROMFS_NONE};
use archives::sarc::{build_sarc, SarcReader};
use archives::yaz0::{
    compress_slice, decompress_reader, decompress_slice, decompress_slice_with_limit, Yaz0Reader,
    YAZ0_MAGIC,
};
use archives::ArchiveError;

struct CountingReader<R> {
    inner: R,
    bytes_read: u64,
    seeks: u64,
}

impl<R> CountingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            bytes_read: 0,
            seeks: 0,
        }
    }
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes_read += n as u64;
        Ok(n)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.seeks += 1;
        self.inner.seek(pos)
    }
}

#[test]
fn yaz0_roundtrip_and_streaming_equivalence() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("one", vec![b'X']),
        ("seven", b"abcdefg".to_vec()),
        ("eight", b"abcdefgh".to_vec()),
        ("nine", b"abcdefghi".to_vec()),
        ("rle_zeros", vec![0u8; 32 * 1024]),
        ("period_3", b"ABC".repeat(1200)),
        ("period_7", b"1234567".repeat(700)),
        (
            "mixed",
            (0..20_000u32)
                .map(|i| ((i.wrapping_mul(2654435761) >> 24) ^ (i & 0x3f)) as u8)
                .collect(),
        ),
    ];

    for (name, plain) in cases {
        let comp = compress_slice(&plain);
        let dec = decompress_slice(&comp).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(dec, plain, "{name} slice decode mismatch");

        // Stream 1 byte at a time via Yaz0Reader.
        let mut r1 = Yaz0Reader::new(Cursor::new(&comp)).unwrap();
        let mut out1 = Vec::new();
        let mut tiny = [0u8; 1];
        while r1.read(&mut tiny).unwrap() == 1 {
            out1.push(tiny[0]);
        }
        assert_eq!(out1, plain, "{name} 1-byte streaming mismatch");

        // Stream 13 bytes at a time + decompress_reader.
        let mut out2 = Vec::new();
        let written = decompress_reader(Cursor::new(&comp), &mut out2).unwrap();
        assert_eq!(written, plain.len() as u64);
        assert_eq!(out2, plain, "{name} decompress_reader mismatch");
    }
}

#[test]
fn yaz0_size_truncation_and_trailing_padding() {
    let plain: Vec<u8> = (0..40u8)
        .flat_map(|i| std::iter::repeat_n(i, 0x111))
        .chain(b"tail".iter().copied())
        .collect();
    let mut comp = compress_slice(&plain);
    comp.extend_from_slice(&[0u8; 0x80]); // archive padding
    assert_eq!(decompress_slice(&comp).unwrap(), plain);

    for n in [0usize, 1, 2, 0x110, 0x111, 0x112, 0x200, plain.len() - 1] {
        let mut clipped = comp.clone();
        clipped[4..8].copy_from_slice(&(n as u32).to_be_bytes());
        assert_eq!(decompress_slice(&clipped).unwrap(), plain[..n]);
    }
}

#[test]
fn yaz0_streaming_large_output_bounded_memory() {
    // Craft a valid Yaz0 stream decompressing to 8 MiB of zeros without ever allocating 8 MiB:
    // Group 1: literal 0x00 + 7 backrefs of (dist=1, len=0x111=273).
    // Subsequent groups: 8 backrefs of (dist=1, len=0x111=273).
    let target_size: u32 = 8 * 1024 * 1024;
    let mut encoded = Vec::new();
    encoded.extend_from_slice(&YAZ0_MAGIC);
    encoded.extend_from_slice(&target_size.to_be_bytes());
    encoded.extend_from_slice(&[0u8; 8]);
    // Group 1: header 0x80 (bit 7 = literal), then 0x00, then 7x [0x00, 0x00, 0xff]
    encoded.push(0x80);
    encoded.push(0x00);
    for _ in 0..7 {
        encoded.extend_from_slice(&[0x00, 0x00, 0xff]);
    }
    let mut produced = 1 + 7 * 0x111;
    while produced < target_size as usize {
        encoded.push(0x00);
        for _ in 0..8 {
            encoded.extend_from_slice(&[0x00, 0x00, 0xff]);
            produced += 0x111;
        }
    }

    let mut reader = Yaz0Reader::new(Cursor::new(&encoded)).unwrap();
    assert_eq!(reader.uncompressed_size(), target_size as u64);
    let mut chunk = [0u8; 4096];
    let mut total = 0usize;
    loop {
        let n = reader.read(&mut chunk).unwrap();
        if n == 0 {
            break;
        }
        assert!(chunk[..n].iter().all(|&b| b == 0));
        total += n;
    }
    assert_eq!(total, target_size as usize);
}

#[test]
fn yaz0_malformed_and_oom_defense_negative_tests() {
    // Truncated headers
    for short in [
        &b""[..],
        b"Yaz",
        b"Yaz0",
        b"Yaz0\x00\x00\x00\x05",
        &b"Yaz0\x00\x00\x00\x05\0\0\0\0\0\0\0"[..],
    ] {
        assert!(matches!(
            decompress_slice(short),
            Err(ArchiveError::TruncatedHeader { format: "Yaz0", .. })
        ));
        assert!(matches!(
            Yaz0Reader::new(Cursor::new(short)),
            Err(ArchiveError::TruncatedHeader { format: "Yaz0", .. })
        ));
    }

    // Wrong magic
    let mut bad_magic = [0u8; 16];
    bad_magic[0..4].copy_from_slice(b"NOPE");
    assert!(matches!(
        decompress_slice(&bad_magic),
        Err(ArchiveError::InvalidMagic { format: "Yaz0", .. })
    ));

    // Integer overflow / OOM claim: 0xFFFF_FFFF claimed on 16-byte input
    let mut oom_claim = [0u8; 16];
    oom_claim[0..4].copy_from_slice(b"Yaz0");
    oom_claim[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
    assert!(matches!(
        decompress_slice(&oom_claim),
        Err(ArchiveError::SizeLimitExceeded { format: "Yaz0", .. })
    ));

    // Reachable bound check: 2185 bytes claimed on 16-byte header (0 payload bytes)
    let mut unreachable = [0u8; 16];
    unreachable[0..4].copy_from_slice(b"Yaz0");
    unreachable[4..8].copy_from_slice(&2185u32.to_be_bytes());
    assert!(matches!(
        decompress_slice(&unreachable),
        Err(ArchiveError::SizeLimitExceeded { format: "Yaz0", .. })
    ));

    // Explicit caller limit enforced before allocating
    let real = compress_slice(&[0xABu8; 4096]);
    assert!(matches!(
        decompress_slice_with_limit(&real, 1024),
        Err(ArchiveError::SizeLimitExceeded { format: "Yaz0", .. })
    ));

    // Invalid back-reference reaching before start
    let mut bad_ref = Vec::new();
    bad_ref.extend_from_slice(b"Yaz0");
    bad_ref.extend_from_slice(&16u32.to_be_bytes());
    bad_ref.extend_from_slice(&[0u8; 8]);
    bad_ref.extend_from_slice(&[0x00, 0x10, 0x00]); // dist=1 at written=0
    assert!(matches!(
        decompress_slice(&bad_ref),
        Err(ArchiveError::InvalidBackReference { .. })
    ));
    let mut yr = Yaz0Reader::new(Cursor::new(&bad_ref)).unwrap();
    let mut buf = [0u8; 16];
    assert!(matches!(
        yr.read_chunk(&mut buf),
        Err(ArchiveError::InvalidBackReference { .. })
    ));

    // Premature EOF mid-stream
    let trunc = &real[..real.len() - 1];
    let mut yr2 = Yaz0Reader::new(Cursor::new(trunc)).unwrap();
    let mut out = Vec::new();
    assert!(yr2.read_to_end(&mut out).is_err());
}

#[test]
fn pfs0_streaming_reads_and_malformed_inputs() {
    let pfs = build_pfs0(&[
        ("main", b"NSO0_MAIN_PAYLOAD"),
        ("main.npdm", b"META_PAYLOAD"),
        ("empty.bin", b""),
    ]);
    let mut reader = Pfs0Reader::open(Cursor::new(&pfs)).unwrap();
    assert_eq!(reader.entries().len(), 3);
    assert_eq!(reader.find("main").unwrap().size, 17);

    let mut bounded = reader.open_file("main").unwrap();
    assert_eq!(bounded.read_to_vec_bounded(1024).unwrap(), b"NSO0_MAIN_PAYLOAD");
    // Seeking inside bounded slice
    bounded.seek(SeekFrom::Start(5)).unwrap();
    let mut tail = Vec::new();
    bounded.read_to_end(&mut tail).unwrap();
    assert_eq!(tail, b"MAIN_PAYLOAD");

    let mut copied = Vec::new();
    reader.copy_file("main.npdm", &mut copied).unwrap();
    assert_eq!(copied, b"META_PAYLOAD");

    // Negative: truncated
    assert!(matches!(
        Pfs0Reader::open(Cursor::new(&pfs[..12])),
        Err(ArchiveError::TruncatedHeader { format: "PFS0", .. })
    ));

    // Negative: overflow / huge entry count
    let mut bad_cnt = pfs.clone();
    bad_cnt[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    assert!(matches!(
        Pfs0Reader::open(Cursor::new(&bad_cnt)),
        Err(ArchiveError::SizeLimitExceeded { format: "PFS0", .. })
    ));

    // Negative: entry size claims past end of file
    let mut bad_sz = pfs.clone();
    bad_sz[16 + 8..16 + 16].copy_from_slice(&0x1000_0000u64.to_le_bytes());
    assert!(matches!(
        Pfs0Reader::open(Cursor::new(&bad_sz)),
        Err(ArchiveError::OutOfBounds { format: "PFS0", .. })
    ));

    // Negative: path traversal name
    let bad_name = build_pfs0(&[("../evil", b"123")]);
    assert!(matches!(
        Pfs0Reader::open(Cursor::new(&bad_name)),
        Err(ArchiveError::InvalidName { format: "PFS0", .. })
    ));
}

#[test]
fn romfs_hash_traversal_and_no_unrelated_materialization() {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..200 {
        files.push((
            format!("Unrelated/dir_{:03}/blob_{:03}.bin", i / 10, i),
            vec![(i & 0xff) as u8; 64],
        ));
    }
    files.push(("Shader/alpha/test.bnsh".to_string(), b"BNSH_DATA_ALPHA".to_vec()));
    files.push(("Shader/beta/empty.bin".to_string(), Vec::new()));

    let refs: Vec<(&str, &[u8])> = files.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    let img = build_romfs(&refs);

    let counting = CountingReader::new(Cursor::new(&img));
    let mut romfs = RomFsReader::open(counting).unwrap();

    // Open a single deep file and verify total bytes read from stream is tiny (<< full table size).
    let mut fh = romfs.open_file("Shader/alpha/test.bnsh").unwrap();
    let data = fh.read_to_vec_bounded(1024).unwrap();
    assert_eq!(data, b"BNSH_DATA_ALPHA");

    let inner = romfs.into_inner();
    assert!(
        inner.bytes_read < 1024,
        "expected bounded metadata reads without loading unrelated 200 entries, read {} bytes",
        inner.bytes_read
    );

    // Listing single directory & streaming walk
    let mut romfs2 = RomFsReader::open(Cursor::new(&img)).unwrap();
    let listing = romfs2.list_dir("Shader").unwrap();
    let dir_names: Vec<&str> = listing.dirs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(dir_names, vec!["alpha", "beta"]);

    let mut walked = 0usize;
    romfs2
        .walk_files(|_rel, _entry| {
            walked += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(walked, 202);
}

#[test]
fn romfs_malformed_and_cyclic_negative_tests() {
    let img = build_romfs(&[("a/b.bin", b"hello")]);

    // Truncated header
    assert!(matches!(
        RomFsReader::open(Cursor::new(&img[..0x30])),
        Err(ArchiveError::TruncatedHeader { format: "RomFS", .. })
    ));

    // Bad header_size
    let mut bad_hdr = img.clone();
    bad_hdr[0..8].copy_from_slice(&0x40u64.to_le_bytes());
    assert!(matches!(
        RomFsReader::open(Cursor::new(&bad_hdr)),
        Err(ArchiveError::CorruptData { format: "RomFS", .. })
    ));

    // Integer overflow in file_meta_table_offset + size
    let mut ovf = img.clone();
    ovf[0x38..0x40].copy_from_slice(&u64::MAX.to_le_bytes());
    ovf[0x40..0x48].copy_from_slice(&0x20u64.to_le_bytes());
    assert!(matches!(
        RomFsReader::open(Cursor::new(&ovf)),
        Err(ArchiveError::IntegerOverflow { format: "RomFS", .. })
    ));

    // Cyclic dir sibling pointer detected during walk/list
    let mut cyc = img.clone();
    let dir_meta_off = u64::from_le_bytes(cyc[0x18..0x20].try_into().unwrap()) as usize;
    // Root's first_child_dir is dir 1; point dir 1's next_sibling back to dir 1!
    let first_child = u32::from_le_bytes(cyc[dir_meta_off + 8..dir_meta_off + 12].try_into().unwrap());
    assert_ne!(first_child, ROMFS_NONE);
    let c_off = dir_meta_off + first_child as usize;
    cyc[c_off + 4..c_off + 8].copy_from_slice(&first_child.to_le_bytes());
    let mut r = RomFsReader::open(Cursor::new(&cyc)).unwrap();
    assert!(matches!(
        r.list_dir(""),
        Err(ArchiveError::CyclicStructure { format: "RomFS", .. })
    ));

    // Traversal with ".." rejected
    assert!(matches!(
        r.find_file("../secret"),
        Err(ArchiveError::InvalidName { format: "RomFS", .. })
    ));
}

#[test]
fn nup_walk_batches_metadata_reads_across_window_boundaries() {
    // More than one window of child IDs, file records and variable length names.
    let names: Vec<_> = (0..5000).map(|i| format!("{i:04}-asset-{i}")).collect();
    let files: Vec<_> = names.iter().map(|s| (s.as_str(), &b"data"[..])).collect();
    let image = build_nup(&[NupBuildPackage {
        title_id: 1,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &files,
    }]);
    let mut reader = NupReader::open(CountingReader::new(Cursor::new(image))).unwrap();
    let dir = reader.packages()[0].romfs_dir;
    let nodes = reader.list_dir_nodes(dir).unwrap();
    assert_eq!(nodes.len(), names.len());
    for (node, expected) in nodes.iter().zip(&names) {
        let NupNode::File(file) = node else { panic!("expected a file") };
        assert_eq!(&file.name, expected);
    }
    let io = reader.into_inner();
    assert!(io.seeks < 100, "opening and listing took {} seeks", io.seeks);
}

#[test]
fn nup_suffix_scan_stays_in_the_selected_tree_and_skips_payloads() {
    let bytes = build_nup(&[NupBuildPackage {
        title_id: 1,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[("main", b"main")],
        romfs: &[("dir.nrr/nested/file.nrr", b"data"), ("file.nrr.bak", b"backup")],
    }]);
    let mut nup = NupReader::open(CountingReader::new(Cursor::new(bytes))).unwrap();
    let pkg = nup.packages()[0].clone();
    assert!(nup.contains_file_suffix(pkg.romfs_dir, ".nrr").unwrap());
    assert!(!nup.contains_file_suffix(pkg.exefs_dir, ".nrr").unwrap());
    assert!(!nup.contains_file_suffix(pkg.romfs_dir, "dir.nrr").unwrap());
    assert!(!nup.contains_file_suffix(pkg.romfs_dir, ".NRR").unwrap());
    assert!(nup.contains_file_suffix(u32::MAX, ".nrr").is_err());
    let blob = nup.superblock().blob_offset;
    assert!(nup.into_inner().inner.position() <= blob);
}

#[test]
fn nup_layered_lookup_and_tamper_detection() {
    let tid = 0x0100_1510_0B51_4000u64;
    let dlc_tid = 0x0100_1510_0B51_5001u64;
    let nup_bytes = build_nup(&[
        NupBuildPackage {
            title_id: tid,
            version: 0,
            kind: NupPackageKind::Base,
            flags: 0,
            exefs: &[("main", b"BASE_MAIN")],
            romfs: &[
                ("Shader/common.bnsh", b"BASE_COMMON"),
                ("Data/only_base.txt", b"FROM_BASE"),
            ],
        },
        NupBuildPackage {
            title_id: tid,
            version: 65536,
            kind: NupPackageKind::Update,
            flags: 0,
            exefs: &[("main", b"UPD_MAIN")],
            romfs: &[("Shader/common.bnsh", b"UPD_COMMON")],
        },
        NupBuildPackage {
            title_id: dlc_tid,
            version: 0,
            kind: NupPackageKind::Addon,
            flags: 0,
            exefs: &[],
            romfs: &[("dlc/extra.bin", b"DLC_DATA")],
        },
    ]);

    let mut nup = NupReader::open(Cursor::new(&nup_bytes)).unwrap();
    assert_eq!(nup.packages().len(), 3);
    assert_eq!(nup.select_package("").unwrap().version, 65536);
    assert_eq!(nup.select_package("base").unwrap().version, 0);
    assert_eq!(nup.select_package("aoc/1").unwrap().title_id, dlc_tid);

    // Layered RomFS lookup: overridden file comes from update, missing file falls back to base.
    let f_ovr = nup
        .find_layered_romfs_file("update/65536", "Shader/common.bnsh")
        .unwrap();
    assert_eq!(f_ovr.codec, NupCodec::Raw);
    let buf_ovr = nup
        .open_file_node(&f_ovr)
        .unwrap()
        .read_to_vec_bounded(1024)
        .unwrap();
    assert_eq!(buf_ovr, b"UPD_COMMON");

    let f_base = nup
        .find_layered_romfs_file("update/65536", "Data/only_base.txt")
        .unwrap();
    let buf_base = nup
        .open_file_node(&f_base)
        .unwrap()
        .read_to_vec_bounded(1024)
        .unwrap();
    assert_eq!(buf_base, b"FROM_BASE");

    let addon_pkg = nup.select_package("addon/010015100b515001").unwrap().clone();
    let mut dlc_out = Vec::new();
    nup.copy_file(&addon_pkg, NupSubtree::Romfs, "dlc/extra.bin", &mut dlc_out)
        .unwrap();
    assert_eq!(dlc_out, b"DLC_DATA");

    // Negative: tamper TOC byte -> HashMismatch
    let mut tampered = nup_bytes.clone();
    tampered[0x80] ^= 0xff;
    assert!(matches!(
        NupReader::open(Cursor::new(&tampered)),
        Err(ArchiveError::HashMismatch { format: "NUP", .. })
    ));

    // Negative: bad flags in superblock
    let mut bad_flags = nup_bytes.clone();
    bad_flags[76] = 1;
    assert!(matches!(
        NupReader::open(Cursor::new(&bad_flags)),
        Err(ArchiveError::CorruptData { format: "NUP", .. })
    ));
}

/// A `.nup` whose hashes are right but whose directories are no tree would keep every walk going for ever.
#[test]
fn nup_refuses_directories_that_are_not_a_tree() {
    use sha2::{Digest, Sha256};
    let good = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0001_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[("main", b"MAIN")],
        romfs: &[("a/b/c.bin", b"C"), ("a/d.bin", b"D")],
    }]);
    let u64_at = |at: usize| u64::from_le_bytes(good[at..at + 8].try_into().unwrap()) as usize;
    let (toc, toc_size) = (u64_at(8), u64_at(16));
    let (dirs, files, pool) = (u64_at(toc + 8), u64_at(toc + 16), u64_at(toc + 24));
    let kids = NUP_TOC_HEADER_SIZE + NUP_PACKAGE_RECORD_SIZE + dirs as u64 * NUP_DIR_RECORD_SIZE
        + files as u64 * NUP_FILE_RECORD_SIZE;
    assert!(NupReader::open(Cursor::new(&good)).is_ok());
    let root = NupReader::open(Cursor::new(&good)).unwrap().packages()[0].root_dir;
    let mut refused = 0;
    for slot in (toc + kids as usize..toc + pool).step_by(4) {
        let mut bad = good.clone();
        bad[slot..slot + 4].copy_from_slice(&root.to_le_bytes()); // this child is the root again
        let digest = Sha256::digest(&bad[toc..toc + toc_size]);
        bad[24..56].copy_from_slice(&digest);
        match NupReader::open(Cursor::new(&bad)) {
            Err(ArchiveError::CorruptData { detail, .. }) if detail.contains("reached twice") => refused += 1,
            other => panic!("a child that is the root again: {:?}", other.err()),
        }
    }
    assert_eq!(refused, dirs - 1 + files);
}

#[test]
fn sarc_roundtrip_and_bounds_checks() {
    let sarc = build_sarc(&[("a/shader.bnsh", b"BNSH_IN_SARC"), ("b.txt", b"HELLO")]);
    let mut r = SarcReader::open(Cursor::new(&sarc)).unwrap();
    assert_eq!(r.entries().len(), 2);
    let e = r.find("a/shader.bnsh").unwrap().clone();
    let data = r.open_entry(&e).unwrap().read_to_vec_bounded(1024).unwrap();
    assert_eq!(data, b"BNSH_IN_SARC");

    // Truncated SARC
    assert!(matches!(
        SarcReader::open(Cursor::new(&sarc[..16])),
        Err(ArchiveError::TruncatedHeader { format: "SARC", .. })
    ));
}

// Keep the three payload bytes but omit the padding before the empty second member.
fn unpadded_sarc(start: u32, end: u32) -> Vec<u8> {
    let mut archive = build_sarc(&[("a", b"abc"), ("b", b"")]);
    let data_offset = u32::from_le_bytes(archive[12..16].try_into().unwrap());
    let size = data_offset + 3;
    archive.truncate(size as usize);
    archive[8..12].copy_from_slice(&size.to_le_bytes());
    let second_node = 0x14 + 12 + 16; // SARC header + SFAT header + first node
    archive[second_node + 8..second_node + 12].copy_from_slice(&start.to_le_bytes());
    archive[second_node + 12..second_node + 16].copy_from_slice(&end.to_le_bytes());
    archive
}

#[test]
fn sarc_padding_skips_empty_member_past_eof() {
    for offset in [4, 0x100, 0x103] {
        let mut reader = SarcReader::open(Cursor::new(unpadded_sarc(offset, offset))).unwrap();
        assert_eq!(reader.entries().len(), 1);
        let entry = reader.find("a").unwrap().clone();
        let mut payload = Vec::new();
        reader.copy_entry(&entry, &mut payload).unwrap();
        assert_eq!(payload, b"abc");
    }
}

#[test]
fn sarc_padding_preserves_empty_member_at_eof() {
    let reader = SarcReader::open(Cursor::new(unpadded_sarc(3, 3))).unwrap();
    assert_eq!(reader.entries().len(), 2);
    assert_eq!(reader.find("b").unwrap().size(), 0);
}

#[test]
fn sarc_padding_rejects_invalid_ranges() {
    for (start, end) in [(0x104, 0x104), (4, 5), (2, 4), (3, 2)] {
        assert!(matches!(
            SarcReader::open(Cursor::new(unpadded_sarc(start, end))),
            Err(ArchiveError::OutOfBounds { format: "SARC", .. })
        ));
    }
}
