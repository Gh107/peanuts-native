// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unit, streaming-bounds, and adversarial malformed-input tests for AES-256, CityHash64,
// LZ4 block, UE .pak (v4/v8/v11), and .ushaderbytecode (v2) readers in `crates/archives`.

use std::io::{Cursor, Read, Seek, SeekFrom};

use archives::ArchiveError;
use archives::aes256::{Aes256Key, aes256_ecb_decrypt, aes256_ecb_encrypt_padded};
use archives::cityhash::city64;
use archives::lz4_block::{compress_lz4_block, decompress_lz4_block};
use archives::uepak::{
    DEFAULT_MAX_PAK_INDEX_BYTES, ShaderArchiveV2BuildMap, ShaderArchiveV2BuildShader,
    ShaderArchiveV2Payload, ShaderCodeArchiveV2Reader, UE_PAK_MAGIC, UePakBuildCompression,
    UePakBuildEntry, UePakReader, build_shader_code_archive_v2, build_uepak_v4, build_uepak_v8,
    build_uepak_v11, extract_arm64_split_aes_keys, find_aes_key_windows,
    probe_mount_point_aes_block,
};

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
fn aes256_fips_197_appendix_c3_and_ecb_roundtrip() {
    // FIPS 197 Appendix C.3 (AES-256)
    let key: [u8; 32] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
        0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
        0x1e, 0x1f,
    ];
    let pt: [u8; 16] = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff,
    ];
    let expected_ct: [u8; 16] = [
        0x8e, 0xa2, 0xb7, 0xca, 0x51, 0x67, 0x45, 0xbf, 0xea, 0xfc, 0x49, 0x90, 0x4b, 0x49, 0x60,
        0x89,
    ];

    let aes = Aes256Key::new(&key);
    assert_eq!(aes.encrypt_block(&pt), expected_ct);
    assert_eq!(aes.decrypt_block(&expected_ct), pt);

    // Multi-block padded ECB roundtrip
    let msg = b"../../../Game/Content/Paks/pakchunk0-Switch.pak";
    let ct = aes256_ecb_encrypt_padded(&key, msg);
    assert_eq!(ct.len(), 48);
    let dec = aes256_ecb_decrypt(&key, &ct).unwrap();
    assert_eq!(&dec[..msg.len()], msg);

    // Non-multiple-of-16 input must fail cleanly
    assert!(matches!(
        aes256_ecb_decrypt(&key, &[0u8; 15]),
        Err(ArchiveError::CorruptData {
            format: "AES-256-ECB",
            ..
        })
    ));
}

#[test]
fn cityhash64_edge_lengths_and_ue_iostore_example() {
    assert_eq!(city64(b""), 0x9ae1_6a3b_2f90_404f);

    // Unreal Engine IoStore shader library ID example documented in uepak.py:
    // city64("global-sf_glsl_switch-sp_glsl_switch".encode('utf-16-le')).to_bytes(8, 'little') == be76feab0415c156
    let utf16: Vec<u8> = "global-sf_glsl_switch-sp_glsl_switch"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(
        city64(&utf16).to_le_bytes(),
        [0xbe, 0x76, 0xfe, 0xab, 0x04, 0x15, 0xc1, 0x56]
    );

    // Exercise all branches: 1..=3, 4..=7, 8..=16, 17..=32, 33..=64, >64
    let mut prev = 0u64;
    for len in [
        1, 2, 3, 4, 7, 8, 12, 16, 17, 24, 32, 33, 48, 64, 65, 128, 255, 299,
    ] {
        let input: Vec<u8> = (0..len).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
        let h = city64(&input);
        assert_ne!(h, prev);
        prev = h;
    }
}

#[test]
fn lz4_block_roundtrip_and_adversarial_bounds() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("one", vec![0x42]),
        ("short", b"LSLG_short".to_vec()),
        ("rle_overlap", vec![b'A'; 4096]),
        (
            "long_literals",
            (0..600u32)
                .map(|i| ((i.wrapping_mul(1103515245).wrapping_add(12345)) >> 16) as u8)
                .collect(),
        ),
        (
            "mixed_pattern",
            b"LSLG_SV_MainVS_const_buffer_0123456789".repeat(250),
        ),
    ];

    for (name, plain) in cases {
        let comp = compress_lz4_block(&plain);
        let dec = decompress_lz4_block(&comp, plain.len(), 1 << 20)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(dec, plain, "LZ4 roundtrip failed on {name}");
    }

    // Reject expansion exceeding 255x ratio
    let tiny = [0x00u8; 4];
    assert!(matches!(
        decompress_lz4_block(&tiny, 4 * 255 + 1, 1 << 20),
        Err(ArchiveError::SizeLimitExceeded { format: "LZ4", .. })
    ));

    // A truncated literal run reports the missing input, not an output size mismatch.
    assert!(matches!(
        decompress_lz4_block(&[0x30, b'X'], 3, 1024),
        Err(ArchiveError::UnexpectedEof {
            format: "LZ4",
            expected: 4,
            decoded: 2,
        })
    ));

    // Reject invalid offset 0
    assert!(matches!(
        decompress_lz4_block(&[0x10, b'X', 0x00, 0x00, 0x10, b'Y'], 6, 1024),
        Err(ArchiveError::CorruptData { format: "LZ4", .. })
    ));

    // Reject empty compressed slice even for 0-byte target (matches lz4.block)
    assert!(matches!(
        decompress_lz4_block(&[], 0, 1024),
        Err(ArchiveError::CorruptData { format: "LZ4", .. })
    ));
}

#[test]
fn uepak_v4_stored_zlib_encrypted_and_streaming() {
    let key = [0xA5u8; 32];
    let stored_data = b"CONFIG_VALUE=1\n";
    let zlib_data: Vec<u8> = (0..25_000u32).map(|i| ((i / 17) & 0xff) as u8).collect();
    let enc_data = b"EncryptedSecretAssetPayload_0123456789ABCDEF".to_vec();

    let entries = [
        UePakBuildEntry {
            path: "Game/Config/Default.ini",
            data: stored_data,
            compression: UePakBuildCompression::None,
            encrypted: false,
            block_size: 0x1000,
        },
        UePakBuildEntry {
            path: "Game/Shaders/Big.uasset",
            data: &zlib_data,
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 4096,
        },
        UePakBuildEntry {
            path: "Game/Keys/Secret.bin",
            data: &enc_data,
            compression: UePakBuildCompression::Zlib,
            encrypted: true,
            block_size: 4096,
        },
    ];

    let pak = build_uepak_v4("../../../", &entries, true, Some(&key)).unwrap();

    // Opening without key must fail on encrypted index
    assert!(matches!(
        UePakReader::open(Cursor::new(&pak)),
        Err(ArchiveError::CorruptData {
            format: "UEPak",
            ..
        })
    ));

    let mut reader = UePakReader::open_with_key(Cursor::new(&pak), Some(&key)).unwrap();
    assert_eq!(reader.version(), 4);
    assert_eq!(reader.mount_point(), "../../../");
    assert!(reader.is_index_encrypted());
    assert_eq!(reader.file_count(), 3);

    // Check inline header skipping (53 bytes for stored, 53 + 4 + 16*nblk for compressed)
    let e_stored = reader.entry("Game/Config/Default.ini").unwrap();
    assert_eq!(e_stored.inline_header_size, 53);
    let e_zlib = reader.entry("Game/Shaders/Big.uasset").unwrap();
    assert_eq!(e_zlib.blocks.len(), 7);
    assert_eq!(e_zlib.inline_header_size, 53 + 4 + 16 * 7);

    // Stream 13 bytes at a time via std::io::Read
    let mut streamed = Vec::new();
    {
        let mut er = reader.open_entry("Game/Shaders/Big.uasset").unwrap();
        let mut buf = [0u8; 13];
        loop {
            let n = er.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            streamed.extend_from_slice(&buf[..n]);
        }
    }
    assert_eq!(streamed, zlib_data);

    assert_eq!(
        reader
            .read_entry_bounded("Game/Config/Default.ini", 1024)
            .unwrap(),
        stored_data
    );
    assert_eq!(
        reader
            .read_entry_bounded("Game/Keys/Secret.bin", 1024)
            .unwrap(),
        enc_data
    );
}

#[test]
fn uepak_v8_lz4_zlib_and_unsupported_oodle() {
    let lz4_data = b"ShaderCode_Switch_LZ4_Block_Repeat_".repeat(400);
    let zlib_data = b"Zlib_Payload_Data_".repeat(300);

    let entries = [
        UePakBuildEntry {
            path: "Game/Data/a.lz4",
            data: &lz4_data,
            compression: UePakBuildCompression::Lz4,
            encrypted: false,
            block_size: 4096,
        },
        UePakBuildEntry {
            path: "Game/Data/b.zlib",
            data: &zlib_data,
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 4096,
        },
        UePakBuildEntry {
            path: "Game/Data/c.oodle",
            data: b"OODLE_SOURCE_BYTES",
            compression: UePakBuildCompression::Custom {
                id: 3,
                name: "Oodle",
            },
            encrypted: false,
            block_size: 4096,
        },
    ];

    let pak = build_uepak_v8("../../../", &entries, false, None).unwrap();
    let mut reader = UePakReader::open(Cursor::new(&pak)).unwrap();
    assert_eq!(reader.version(), 8);
    assert_eq!(
        reader
            .read_entry_bounded("Game/Data/a.lz4", 1 << 20)
            .unwrap(),
        lz4_data
    );
    assert_eq!(
        reader
            .read_entry_bounded("Game/Data/b.zlib", 1 << 20)
            .unwrap(),
        zlib_data
    );

    let err = reader
        .read_entry_bounded("Game/Data/c.oodle", 1 << 20)
        .unwrap_err();
    assert!(
        matches!(
            err,
            ArchiveError::UnsupportedCompression {
                format: "UEPak",
                ref method
            } if method == "Oodle"
        ),
        "expected UnsupportedCompression(Oodle), got {err:?}"
    );
}

fn push_fstr_local(out: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        out.extend_from_slice(&0i32.to_le_bytes());
    } else {
        out.extend_from_slice(&((s.len() + 1) as i32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }
}

fn build_uepak_v3(mount_point: &str, entries: &[UePakBuildEntry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut index = Vec::new();
    push_fstr_local(&mut index, mount_point);
    index.extend_from_slice(&(entries.len() as i32).to_le_bytes());

    for entry in entries {
        let entry_off = out.len() as u64;
        let block_size = if entry.block_size == 0 {
            0x10000
        } else {
            entry.block_size
        };
        let (meth_id, blocks_data): (i32, Vec<Vec<u8>>) = match entry.compression {
            UePakBuildCompression::None => (0, vec![entry.data.to_vec()]),
            UePakBuildCompression::Zlib => (
                1,
                entry
                    .data
                    .chunks(block_size as usize)
                    .map(|c| miniz_oxide::deflate::compress_to_vec_zlib(c, 6))
                    .collect(),
            ),
            other => panic!("unexpected v3 test compression {other:?}"),
        };
        let stored_total: u64 = blocks_data.iter().map(|b| b.len() as u64).sum();
        let compressed = meth_id != 0;
        let nblk = if compressed { blocks_data.len() } else { 0 };
        let head = 53u64
            + if compressed {
                4 + 16 * (nblk as u64)
            } else {
                0
            };

        let mut cur = entry_off + head;
        let mut spans = Vec::with_capacity(nblk);
        if compressed {
            for blk in &blocks_data {
                let s = cur;
                let t = s + blk.len() as u64;
                spans.push((s, t));
                cur = t;
            }
        }

        // Inline FPakEntry
        out.extend_from_slice(&0i64.to_le_bytes());
        out.extend_from_slice(&(stored_total as i64).to_le_bytes());
        out.extend_from_slice(&(entry.data.len() as i64).to_le_bytes());
        out.extend_from_slice(&meth_id.to_le_bytes());
        out.extend_from_slice(&[0u8; 20]);
        if compressed {
            out.extend_from_slice(&(nblk as i32).to_le_bytes());
            for &(s, t) in &spans {
                out.extend_from_slice(&(s as i64).to_le_bytes());
                out.extend_from_slice(&(t as i64).to_le_bytes());
            }
        }
        out.push(0); // encrypted
        out.extend_from_slice(&block_size.to_le_bytes());
        for blk in &blocks_data {
            out.extend_from_slice(blk);
        }

        // Index record (absolute block offsets for version < 5)
        push_fstr_local(&mut index, entry.path);
        index.extend_from_slice(&(entry_off as i64).to_le_bytes());
        index.extend_from_slice(&(stored_total as i64).to_le_bytes());
        index.extend_from_slice(&(entry.data.len() as i64).to_le_bytes());
        index.extend_from_slice(&meth_id.to_le_bytes());
        index.extend_from_slice(&[0u8; 20]);
        if compressed {
            index.extend_from_slice(&(nblk as i32).to_le_bytes());
            for (s, t) in spans {
                index.extend_from_slice(&(s as i64).to_le_bytes());
                index.extend_from_slice(&(t as i64).to_le_bytes());
            }
        }
        index.push(0);
        index.extend_from_slice(&block_size.to_le_bytes());
    }

    let ioff = out.len() as u64;
    let isz = index.len() as u64;
    out.extend_from_slice(&index);
    // Padding byte at file_len - 0x2d proves v3 does not read v4's encrypted_index byte.
    out.push(0xFF);
    // 44-byte legacy v3 footer (magic at -0x2c, no encrypted_index byte)
    out.extend_from_slice(&UE_PAK_MAGIC.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&ioff.to_le_bytes());
    out.extend_from_slice(&isz.to_le_bytes());
    out.extend_from_slice(&[0u8; 20]);
    out
}

#[test]
fn uepak_v3_footer_absolute_blocks_streaming_and_bounds() {
    let stored_data = b"V3_STORED_INI=1\n";
    let zlib_data: Vec<u8> = (0..18_000u32).map(|i| ((i / 13) & 0xff) as u8).collect();
    let entries = [
        UePakBuildEntry {
            path: "Game/Config/Default.ini",
            data: stored_data,
            compression: UePakBuildCompression::None,
            encrypted: false,
            block_size: 0x1000,
        },
        UePakBuildEntry {
            path: "Game/Data/Multi.uasset",
            data: &zlib_data,
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 4096,
        },
    ];

    let pak = build_uepak_v3("../../../", &entries);
    assert_eq!(pak[pak.len() - 0x2d], 0xFF);
    let mut reader = UePakReader::open(Cursor::new(&pak)).unwrap();
    assert_eq!(reader.version(), 3);
    assert_eq!(reader.mount_point(), "../../../");
    assert!(!reader.is_index_encrypted());
    assert_eq!(reader.file_count(), 2);

    // Minimum valid v3 footer length (file_len == 0x2c, no encrypted_index byte).
    let mut bare_v3 = vec![0u8; 0x2c];
    bare_v3[0..4].copy_from_slice(&UE_PAK_MAGIC.to_le_bytes());
    bare_v3[4..8].copy_from_slice(&3u32.to_le_bytes());
    let bare_footer =
        archives::uepak::parse_pak_footer(&mut Cursor::new(&bare_v3), 0x2c).unwrap();
    assert_eq!(bare_footer.version, 3);
    assert!(!bare_footer.encrypted_index);
    assert_eq!((bare_footer.index_offset, bare_footer.index_size), (0, 0));
    assert!(matches!(
        UePakReader::open(Cursor::new(&bare_v3)),
        Err(ArchiveError::OutOfBounds {
            format: "UEPak",
            ..
        })
    ));

    let e_stored = reader.entry("Game/Config/Default.ini").unwrap();
    assert_eq!(e_stored.inline_header_size, 53);
    let e_zlib = reader.entry("Game/Data/Multi.uasset").unwrap();
    assert_eq!(e_zlib.blocks.len(), 5);
    assert_eq!(e_zlib.inline_header_size, 53 + 4 + 16 * 5);
    assert_eq!(e_zlib.blocks[0].rel_offset, e_zlib.inline_header_size);

    assert_eq!(
        reader
            .read_entry_bounded("Game/Config/Default.ini", 1024)
            .unwrap(),
        stored_data
    );
    let mut streamed = Vec::new();
    {
        let mut er = reader.open_entry("Game/Data/Multi.uasset").unwrap();
        let mut buf = [0u8; 13];
        loop {
            let n = er.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            streamed.extend_from_slice(&buf[..n]);
        }
    }
    assert_eq!(streamed, zlib_data);

    // Out-of-bounds index size must be rejected cleanly.
    let mut bad_idx = pak.clone();
    let len = bad_idx.len();
    bad_idx[len - 28..len - 20].copy_from_slice(&u64::to_le_bytes(0x10_0000));
    assert!(matches!(
        UePakReader::open(Cursor::new(&bad_idx)),
        Err(ArchiveError::OutOfBounds {
            format: "UEPak",
            ..
        })
    ));

    // v3 footer placed at extended offset (-0xc8) must be rejected.
    let mut bad_off = vec![0u8; 0xc8 + 17];
    let blen = bad_off.len();
    bad_off[blen - 0xc8..blen - 0xc4].copy_from_slice(&UE_PAK_MAGIC.to_le_bytes());
    bad_off[blen - 0xc4..blen - 0xc0].copy_from_slice(&3u32.to_le_bytes());
    assert!(matches!(
        UePakReader::open(Cursor::new(&bad_off)),
        Err(ArchiveError::CorruptData {
            format: "UEPak",
            ..
        })
    ));
}

#[test]
fn uepak_v11_encoded_tombstones_and_key_finder() {
    let key: [u8; 32] = (0..32u8)
        .map(|i| i.wrapping_mul(7).wrapping_add(0x31))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let stored_enc = b"StoredEncrypted_Uncompressed_Data_1234567".to_vec();
    let lz4_enc = b"LZ4Encrypted_MultiBlock_".repeat(350);
    let odd_block_zlib = b"OddBlockSizeZlibPayload_".repeat(250);

    let entries = [
        UePakBuildEntry {
            path: "Engine/Global.bin",
            data: &stored_enc,
            compression: UePakBuildCompression::None,
            encrypted: true,
            block_size: 0x10000,
        },
        UePakBuildEntry {
            path: "Game/Content/Shaders/Main.ushaderbytecode",
            data: &lz4_enc,
            compression: UePakBuildCompression::Lz4,
            encrypted: true,
            block_size: 2048,
        },
        UePakBuildEntry {
            path: "Game/Content/OddBlock.dat",
            data: &odd_block_zlib,
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            // Non-2048-aligned block size forces 0x3F extended u32 encoding in v11!
            block_size: 3000,
        },
    ];
    let deleted = ["Game/Content/OldPatchFile.uasset", "Engine/Removed.ini"];

    let pak = build_uepak_v11("../../../", &entries, &deleted, true, Some(&key)).unwrap();

    // Test find_aes_key_windows against synthetic NSO image containing the key in .rodata
    let footer =
        archives::uepak::parse_pak_footer(&mut Cursor::new(&pak), pak.len() as u64).unwrap();
    let first_blk: [u8; 16] = pak[footer.index_offset as usize..footer.index_offset as usize + 16]
        .try_into()
        .unwrap();
    assert!(probe_mount_point_aes_block(&key, &first_blk));
    assert!(!probe_mount_point_aes_block(&[0u8; 32], &first_blk));

    let mut image = vec![0u8; 0x6000];
    image[0x3124..0x3124 + 32].copy_from_slice(&key);
    let found = find_aes_key_windows(&image, 0x3000, 0x6000, &first_blk, &[]);
    assert_eq!(found, Some(key));

    // Also test split ARM64 literal key extraction (`adrp` + `ldr q0` + `ldr q1` + `stp q0, q1, [x0]`)
    let mut split_img = vec![0u8; 0x5000];
    // Store halves at 0x3020 and 0x4040
    split_img[0x3020..0x3030].copy_from_slice(&key[..16]);
    split_img[0x4040..0x4050].copy_from_slice(&key[16..]);
    // At PC=0x100 (word index 0x40), adrp page 0x0 -> page 0x3000 (delta = +3 pages):
    // immlo = 3 & 3 = 3 -> bits 30..29 = 3; immhi = 0 -> 0xF000_0000 | rd
    let adrp_x8 = 0xF000_0008u32; // adrp x8, 0x3000
    // At PC=0x104, adrp x9, 0x4000 (delta = +4 pages -> imm=4 -> immlo=0, immhi=1 -> (1<<5))
    let adrp_x9 = 0x9000_0029u32; // adrp x9, 0x4000
    // ldr q0, [x8, #0x20] -> imm12 = 0x20/16 = 2 -> 0x3DC0_0000 | (2 << 10) | (8 << 5) | 0
    let ldr_q0 = 0x3DC0_0900u32;
    // ldr q1, [x9, #0x40] -> imm12 = 0x40/16 = 4 -> 0x3DC0_0000 | (4 << 10) | (9 << 5) | 1
    let ldr_q1 = 0x3DC0_1121u32;
    // stp q0, q1, [x0] -> 0xAD00_0000 | (1 << 10) | (0 << 5) | 0
    let stp_q0_q1 = 0xAD00_0400u32;
    for (idx, word) in [adrp_x8, adrp_x9, ldr_q0, ldr_q1, stp_q0_q1]
        .into_iter()
        .enumerate()
    {
        let off = 0x100 + idx * 4;
        split_img[off..off + 4].copy_from_slice(&word.to_le_bytes());
    }
    let split_cands = extract_arm64_split_aes_keys(&split_img, 0x2000);
    assert!(split_cands.contains(&key));
    let found_split = find_aes_key_windows(&split_img, 0x2000, 0x3000, &first_blk, &[]);
    assert_eq!(found_split, Some(key));

    let mut reader = UePakReader::open_with_key(Cursor::new(&pak), Some(&key)).unwrap();
    assert_eq!(reader.version(), 11);
    assert_eq!(reader.file_count(), 3);
    assert_eq!(reader.deleted_paths().len(), 2);
    assert!(
        reader
            .deleted_paths()
            .contains("Game/Content/OldPatchFile.uasset")
    );
    assert!(reader.deleted_paths().contains("Engine/Removed.ini"));

    assert_eq!(
        reader
            .read_entry_bounded("Engine/Global.bin", 1 << 20)
            .unwrap(),
        stored_enc
    );
    assert_eq!(
        reader
            .read_entry_bounded("Game/Content/Shaders/Main.ushaderbytecode", 1 << 20)
            .unwrap(),
        lz4_enc
    );
    assert_eq!(
        reader
            .read_entry_bounded("Game/Content/OddBlock.dat", 1 << 20)
            .unwrap(),
        odd_block_zlib
    );
}

#[test]
fn uepak_streaming_reads_only_requested_entry_and_enforces_limits() {
    let decoy = vec![0x77u8; 1024 * 1024]; // 1 MiB stored decoy
    let target: Vec<u8> = (0..128 * 1024u32)
        .map(|i| ((i.wrapping_mul(17) ^ (i >> 5)) & 0xff) as u8)
        .collect();

    let entries = [
        UePakBuildEntry {
            path: "Game/Decoy.bin",
            data: &decoy,
            compression: UePakBuildCompression::None,
            encrypted: false,
            block_size: 0x10000,
        },
        UePakBuildEntry {
            path: "Game/Target.bin",
            data: &target,
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 16384,
        },
    ];
    let pak = build_uepak_v11("../../../", &entries, &[], false, None).unwrap();

    let mut counting = CountingReader::new(Cursor::new(&pak));
    let mut reader = UePakReader::open(&mut counting).unwrap();

    // Limit below raw_size must reject before decoding
    assert!(matches!(
        reader.read_entry_bounded("Game/Target.bin", 1024),
        Err(ArchiveError::SizeLimitExceeded {
            format: "UEPak",
            ..
        })
    ));

    let mut out = Vec::new();
    let written = reader
        .stream_entry_to("Game/Target.bin", &mut out, 1 << 20)
        .unwrap();
    assert_eq!(written, target.len() as u64);
    assert_eq!(out, target);

    let total_read = reader.into_inner().bytes_read;
    // Must not touch the 1 MiB decoy payload!
    assert!(
        total_read < (decoy.len() as u64) / 2,
        "streaming reader read {total_read} bytes, expected far below decoy size {}",
        decoy.len()
    );
}

#[test]
fn uepak_adversarial_malformed_inputs_rejected() {
    // Missing footer
    assert!(matches!(
        UePakReader::open(Cursor::new(&[0u8; 512])),
        Err(ArchiveError::CorruptData {
            format: "UEPak",
            ..
        })
    ));

    // Index size exceeds max_index_bytes
    let pak = build_uepak_v11(
        "../../../",
        &[UePakBuildEntry {
            path: "a.bin",
            data: b"hello",
            compression: UePakBuildCompression::None,
            encrypted: false,
            block_size: 0x1000,
        }],
        &[],
        false,
        None,
    )
    .unwrap();
    assert!(matches!(
        UePakReader::open_with_limits(Cursor::new(&pak), None, 8, 1024, 0x10000),
        Err(ArchiveError::SizeLimitExceeded {
            format: "UEPak",
            ..
        })
    ));

    // Corrupt index_offset past EOF in v4 footer
    let mut bad_v4 = build_uepak_v4("../../../", &[], false, None).unwrap();
    let ft_off = bad_v4.len() - 0x2d;
    assert_eq!(
        u32::from_le_bytes(bad_v4[ft_off + 1..ft_off + 5].try_into().unwrap()),
        UE_PAK_MAGIC
    );
    let bad_off = (bad_v4.len() as u64 + 100).to_le_bytes();
    bad_v4[ft_off + 9..ft_off + 17].copy_from_slice(&bad_off);
    assert!(matches!(
        UePakReader::open(Cursor::new(&bad_v4)),
        Err(ArchiveError::OutOfBounds {
            format: "UEPak",
            ..
        })
    ));

    // Oversized block_size rejected during entry validation
    let big_blk_pak = build_uepak_v11(
        "../../../",
        &[UePakBuildEntry {
            path: "bigblk.bin",
            data: b"hello world",
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 4096,
        }],
        &[],
        false,
        None,
    )
    .unwrap();
    let mut strict_r =
        UePakReader::open_with_limits(Cursor::new(&big_blk_pak), None, 1 << 20, 1024, 1024)
            .unwrap();
    assert!(matches!(
        strict_r.open_entry("bigblk.bin"),
        Err(ArchiveError::SizeLimitExceeded {
            format: "UEPak",
            ..
        })
    ));

    // Zip-bomb: replace zlib compressed block payload with one that expands to 4096 bytes while raw_size claims 16
    let bomb_src = vec![0u8; 4096];
    let normal_pak = build_uepak_v4(
        "../../../",
        &[UePakBuildEntry {
            path: "bomb.bin",
            data: &bomb_src,
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 4096,
        }],
        false,
        None,
    )
    .unwrap();
    // Claim raw_size = 16 in index while block actually inflates to 4096
    let mut bomb_pak = normal_pak.clone();
    // Find entry raw_size (4096i64) in v4 index and patch to 16i64
    let mut patched = false;
    for pos in bomb_pak.len().saturating_sub(200)..bomb_pak.len().saturating_sub(0x2d + 24) {
        if bomb_pak[pos..pos + 8] == (4096i64).to_le_bytes() {
            // Check preceding stored_size is small (< 4096) and offset is 0
            let off_val = i64::from_le_bytes(bomb_pak[pos - 16..pos - 8].try_into().unwrap());
            if off_val == 0 {
                bomb_pak[pos..pos + 8].copy_from_slice(&(16i64).to_le_bytes());
                patched = true;
                break;
            }
        }
    }
    assert!(patched);
    let mut bomb_r = UePakReader::open(Cursor::new(&bomb_pak)).unwrap();
    assert!(matches!(
        bomb_r.read_entry_bounded("bomb.bin", 1 << 20),
        Err(ArchiveError::SizeLimitExceeded {
            format: "UEPak",
            ..
        })
    ));

    // NotFound
    let mut r = UePakReader::open_with_limits(
        Cursor::new(&pak),
        None,
        DEFAULT_MAX_PAK_INDEX_BYTES,
        1024,
        0x10000,
    )
    .unwrap();
    assert!(matches!(
        r.open_entry("does/not/exist.uasset"),
        Err(ArchiveError::NotFound { .. })
    ));
}

#[test]
fn uepak_v11_multi_chunk_encrypted_stored_streaming() {
    let key = [0x5Cu8; 32];
    // > 64 KiB (STREAM_BUF_SIZE) to test multi-chunk AES-ECB stored streaming boundary!
    let big_stored: Vec<u8> = (0..140_000u32)
        .map(|i| ((i * 29 + 3) & 0xff) as u8)
        .collect();
    let pak = build_uepak_v11(
        "../../../",
        &[UePakBuildEntry {
            path: "BigStoredEncrypted.bin",
            data: &big_stored,
            compression: UePakBuildCompression::None,
            encrypted: true,
            block_size: 0x10000,
        }],
        &[],
        true,
        Some(&key),
    )
    .unwrap();

    let mut reader = UePakReader::open_with_key(Cursor::new(&pak), Some(&key)).unwrap();
    let got = reader
        .read_entry_bounded("BigStoredEncrypted.bin", 1 << 20)
        .unwrap();
    assert_eq!(got, big_stored);
}

#[test]
fn shader_code_archive_v2_roundtrip_and_adversarial() {
    let sh0 = b"LSLG_SHADER_STORED_0000000000000000";
    let sh1 = b"LSLG_SHADER_LZ4_COMPRESSIBLE_REPEAT_".repeat(20);
    let oodle_dummy = [0x8cu8, 0x0a, 0x01, 0x02, 0x03, 0x04];

    let archive = build_shader_code_archive_v2(
        &[ShaderArchiveV2BuildMap {
            hash: [0x11u8; 20],
            shader_indices: vec![0, 1],
        }],
        &[
            ShaderArchiveV2BuildShader {
                hash: [0x22u8; 20],
                payload: ShaderArchiveV2Payload::Stored(sh0),
                frequency: 0,
            },
            ShaderArchiveV2BuildShader {
                hash: [0x33u8; 20],
                payload: ShaderArchiveV2Payload::Lz4(&sh1),
                frequency: 3,
            },
            ShaderArchiveV2BuildShader {
                hash: [0x44u8; 20],
                payload: ShaderArchiveV2Payload::RawCompressed {
                    compressed: &oodle_dummy,
                    raw_size: 4096,
                },
                frequency: 5,
            },
        ],
    );

    let mut reader = ShaderCodeArchiveV2Reader::open(Cursor::new(&archive)).unwrap();
    assert_eq!(reader.shader_count(), 3);
    assert_eq!(reader.shader_map_hashes(), &[[0x11u8; 20]]);
    assert_eq!(reader.shader_indices(), &[0, 1]);
    assert_eq!(reader.shader_entries()[1].frequency, 3);

    assert_eq!(reader.read_shader_decoded(0, 1 << 20).unwrap(), sh0);
    assert_eq!(reader.read_shader_decoded(1, 1 << 20).unwrap(), sh1);
    assert_eq!(reader.read_shader_raw(2, 1 << 20).unwrap(), oodle_dummy);

    // Oodle-tagged non-LZ4 shader must return UnsupportedCompression
    assert!(matches!(
        reader.read_shader_decoded(2, 1 << 20),
        Err(ArchiveError::UnsupportedCompression {
            format: "ShaderCodeArchiveV2",
            ..
        })
    ));

    // Size limit enforcement
    assert!(matches!(
        reader.read_shader_decoded(1, 16),
        Err(ArchiveError::SizeLimitExceeded {
            format: "ShaderCodeArchiveV2",
            ..
        })
    ));

    // Wrong version
    let mut bad_ver = archive.clone();
    bad_ver[0..4].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        ShaderCodeArchiveV2Reader::open(Cursor::new(&bad_ver)),
        Err(ArchiveError::CorruptData {
            format: "ShaderCodeArchiveV2",
            ..
        })
    ));

    // Truncated payload out of bounds
    let mut trunc = archive;
    trunc.pop();
    assert!(matches!(
        ShaderCodeArchiveV2Reader::open(Cursor::new(&trunc)),
        Err(ArchiveError::OutOfBounds {
            format: "ShaderCodeArchiveV2",
            ..
        })
    ));
}

#[test]
fn uepak_rejects_uncompressed_entry_with_inflated_raw_size() {
    let payload = b"HELLO_WORLD_1234";
    let mut pak = build_uepak_v4(
        "../../../",
        &[UePakBuildEntry {
            path: "uncompressed.bin",
            data: payload,
            compression: UePakBuildCompression::None,
            encrypted: false,
            block_size: 4096,
        }],
        false,
        None,
    )
    .unwrap();

    // Mutate raw_size (16i64) in v4 index while keeping stored_size = 16 -> 512 MiB
    let mut mutated = false;
    let needle = (payload.len() as i64).to_le_bytes();
    for pos in pak.len().saturating_sub(160)..pak.len().saturating_sub(0x2d + 24) {
        if pak[pos..pos + 8] == needle && pak[pos + 8..pos + 16] == needle {
            pak[pos + 8..pos + 16].copy_from_slice(&((512i64) << 20).to_le_bytes());
            mutated = true;
            break;
        }
    }
    assert!(mutated);

    let mut reader = UePakReader::open(Cursor::new(&pak)).unwrap();
    assert!(matches!(
        reader.read_entry_bounded("uncompressed.bin", 1u64 << 30),
        Err(ArchiveError::CorruptData {
            format: "UEPak",
            ..
        })
    ));
}

#[test]
fn uepak_first_unsupported_compression_checks_live_entries_only() {
    let entries_v8 = [
        UePakBuildEntry {
            path: "Game/Data/a.plain",
            data: b"PLAIN_DATA_BYTES",
            compression: UePakBuildCompression::None,
            encrypted: false,
            block_size: 4096,
        },
        UePakBuildEntry {
            path: "Game/Data/z.oodle",
            data: b"OODLE_SOURCE_BYTES",
            compression: UePakBuildCompression::Custom {
                id: 3,
                name: "Oodle",
            },
            encrypted: false,
            block_size: 4096,
        },
    ];
    let pak_v8 = build_uepak_v8("../../../", &entries_v8, false, None).unwrap();
    let reader_v8 = UePakReader::open(Cursor::new(&pak_v8)).unwrap();
    assert_eq!(
        reader_v8.first_unsupported_compression().as_deref(),
        Some("Oodle")
    );

    let pak_v11_oodle = build_uepak_v11("../../../", &entries_v8, &[], false, None).unwrap();
    let reader_v11_oodle = UePakReader::open(Cursor::new(&pak_v11_oodle)).unwrap();
    assert_eq!(
        reader_v11_oodle.first_unsupported_compression().as_deref(),
        Some("Oodle")
    );

    // A tombstoned Oodle entry is skipped when checking live entries.
    let pak_v11_deleted_oodle =
        build_uepak_v11("../../../", &entries_v8, &["Game/Data/z.oodle"], false, None).unwrap();
    let reader_v11_deleted_oodle = UePakReader::open(Cursor::new(&pak_v11_deleted_oodle)).unwrap();
    assert!(reader_v11_deleted_oodle
        .deleted_paths()
        .contains("Game/Data/z.oodle"));
    assert_eq!(reader_v11_deleted_oodle.first_unsupported_compression(), None);

    // Supported-only v11 with an unused Oodle footer slot must return None.
    let entries_ok = [
        UePakBuildEntry {
            path: "Game/Data/a.zlib",
            data: b"ZLIB_PAYLOAD_DATA".as_slice(),
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 4096,
        },
        UePakBuildEntry {
            path: "Game/Data/b.lz4",
            data: b"LZ4_PAYLOAD_DATA".as_slice(),
            compression: UePakBuildCompression::Lz4,
            encrypted: false,
            block_size: 4096,
        },
    ];
    let mut pak_v11_ok = build_uepak_v11("../../../", &entries_ok, &[], false, None).unwrap();
    let reader_ok = UePakReader::open(Cursor::new(&pak_v11_ok)).unwrap();
    assert_eq!(reader_ok.first_unsupported_compression(), None);
    // Write "Oodle" into footer compression slot index 4 (unused by any entry).
    let slot4 = pak_v11_ok.len() - 32;
    pak_v11_ok[slot4..slot4 + 5].copy_from_slice(b"Oodle");
    let reader_unused_slot = UePakReader::open(Cursor::new(&pak_v11_ok)).unwrap();
    assert_eq!(
        reader_unused_slot.compression_methods()[4],
        "Oodle"
    );
    assert_eq!(reader_unused_slot.first_unsupported_compression(), None);
}

#[test]
fn mounted_oodle_decoder_is_exact_and_local_to_one_reader() {
    let data = b"synthetic";
    let entries = [UePakBuildEntry {
        path: "test", data,
        compression: UePakBuildCompression::Custom { id: 3, name: "Oodle" },
        encrypted: false, block_size: 4096,
    }];
    let pak = build_uepak_v8("../../../", &entries, false, None).unwrap();
    let open = || UePakReader::open(Cursor::new(&pak)).unwrap();
    let mut r = open();
    assert!(r.first_unsupported_compression().is_some());
    r.set_oodle_decoder(|src, dst| {
        assert!(src.starts_with(&[0x8c, 0x0a]));
        dst.copy_from_slice(&src[2..]);
        Ok(dst.len())
    });
    assert!(r.first_unsupported_compression().is_none());
    assert_eq!(r.read_entry_bounded("test", 32).unwrap(), data);
    assert!(open().read_entry_bounded("test", 32).is_err());
    r.set_oodle_decoder(|_, dst| Ok(dst.len() - 1));
    assert!(r.read_entry_bounded("test", 32).is_err());
    r.set_oodle_decoder(|_, _| panic!("must check bounds first"));
    assert!(r.read_entry_bounded("test", 1).is_err());
}
