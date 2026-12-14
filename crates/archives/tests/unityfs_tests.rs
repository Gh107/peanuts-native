// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Unit, streaming-bounds, and adversarial negative tests for `lzma_raw` and `unityfs`.

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek, SeekFrom};

use archives::ArchiveError;
use archives::lzma_raw::{
    DEFAULT_MAX_DICT_SIZE, DEFAULT_MAX_OUTPUT_SIZE, LzmaProps, LzmaRawReader,
    decompress_raw_with_props, decompress_unity_lzma, encode_lzma1_uncompressed_literals,
};
use archives::unityfs::{
    CLASS_SHADER, CLASS_TEXT_ASSET, CommonStringTable, SerializedFile, ShaderPassStage,
    SynthSerializedObject, SynthSerializedType, TypeTreeCache, TypeTreeNode, UnityFsCompression,
    UnityFsLimits, UnityFsReader, build_serialized_file, build_synthetic_shader_v17,
    build_synthetic_shader_v22, build_synthetic_subprogram, build_synthetic_text_asset,
    build_unityfs_bundle, is_serialized, known_tree, parse_subprogram,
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
fn lzma_raw_roundtrip_streaming_and_bounds() {
    let cases: Vec<(&str, Vec<u8>, bool)> = vec![
        ("empty_eos", Vec::new(), true),
        ("empty_no_eos", Vec::new(), false),
        ("one_byte", b"X".to_vec(), true),
        ("short_no_eos", b"PeanutsNativeUnityFS".to_vec(), false),
        (
            "mixed_12kb",
            (0..12_000u32)
                .map(|i| ((i.wrapping_mul(1664525).wrapping_add(1013904223)) >> 24) as u8)
                .collect(),
            true,
        ),
    ];

    for (name, plain, with_eos) in cases {
        let comp = encode_lzma1_uncompressed_literals(&plain, 64 * 1024, with_eos);
        let dec = decompress_unity_lzma(&comp, plain.len() as u64, DEFAULT_MAX_DICT_SIZE)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(dec, plain, "{name} slice decode mismatch");

        // 1-byte streaming decode with LzmaRawReader.
        let mut r1 = LzmaRawReader::from_unity_stream(
            Cursor::new(&comp),
            if with_eos {
                None
            } else {
                Some(plain.len() as u64)
            },
            DEFAULT_MAX_DICT_SIZE,
            DEFAULT_MAX_OUTPUT_SIZE as u64,
        )
        .unwrap_or_else(|e| panic!("{name} open failed: {e}"));
        let mut out1 = Vec::new();
        let mut byte = [0u8; 1];
        while r1.read(&mut byte).unwrap() == 1 {
            out1.push(byte[0]);
        }
        assert_eq!(out1, plain, "{name} 1-byte streaming mismatch");
    }

    // Props limits & negative cases.
    assert!(matches!(
        LzmaProps::parse(&[225, 0, 16, 0, 0]),
        Err(ArchiveError::CorruptData { .. })
    ));
    let huge_dict = encode_lzma1_uncompressed_literals(b"hi", 64 * 1024, true);
    assert!(matches!(
        decompress_unity_lzma(&huge_dict, 2, 4096),
        Err(ArchiveError::SizeLimitExceeded { .. })
    ));
    let mut bad_lead = huge_dict.clone();
    bad_lead[5] = 0x7F;
    assert!(matches!(
        decompress_unity_lzma(&bad_lead, 2, DEFAULT_MAX_DICT_SIZE),
        Err(ArchiveError::CorruptData { .. })
    ));
    let trunc = &huge_dict[..7];
    assert!(matches!(
        decompress_unity_lzma(trunc, 2, DEFAULT_MAX_DICT_SIZE),
        Err(ArchiveError::UnexpectedEof { .. })
    ));
    let props = LzmaProps::new(3, 0, 2, 4096).unwrap();
    assert!(matches!(
        decompress_raw_with_props(props, &[0u8; 4], Some(10), 4096, 1024),
        Err(ArchiveError::UnexpectedEof { .. })
    ));
}

#[test]
fn unityfs_formats_codecs_and_multi_block_streaming() {
    let payload_a: Vec<u8> = (0..45_000u32)
        .map(|i| ((i % 251) ^ ((i / 17) & 0xFF)) as u8)
        .collect();
    let payload_b = b"CAB-test-node-payload-with-repeated-bytes-01234567890123456789".repeat(40);
    let payload_empty: &[u8] = b"";

    let configs = [
        (
            6,
            UnityFsCompression::None,
            UnityFsCompression::None,
            false,
            false,
        ),
        (
            7,
            UnityFsCompression::Lz4,
            UnityFsCompression::Lz4,
            false,
            true,
        ),
        (
            8,
            UnityFsCompression::Lz4Hc,
            UnityFsCompression::Lz4,
            true,
            true,
        ),
        (
            8,
            UnityFsCompression::Lzma,
            UnityFsCompression::Lzma,
            true,
            true,
        ),
        (
            6,
            UnityFsCompression::Lz4,
            UnityFsCompression::Lzma,
            false,
            false,
        ),
    ];

    for (fmt, info_codec, block_codec, at_end, pad_start) in configs {
        let opts = archives::UnityFsBuildOptions {
            format: fmt,
            info_compression: info_codec,
            block_compression: block_codec,
            blocks_info_at_end: at_end,
            pad_block_start: pad_start,
            block_size: 8192,
            ..Default::default()
        };
        let bundle = build_unityfs_bundle(
            &opts,
            &[
                ("archive:/CAB-1/big.bin", &payload_a),
                ("archive:/CAB-1/empty.txt", payload_empty),
                ("archive:/CAB-1/tail.bin", &payload_b),
            ],
        )
        .unwrap();

        let mut reader = UnityFsReader::open(Cursor::new(&bundle)).unwrap();
        assert_eq!(reader.header().format, fmt);
        assert_eq!(reader.nodes().len(), 3);
        assert!(reader.blocks().len() >= 5);

        // Odd chunked streaming read on node 0.
        let mut node0_r = reader.open_node(0).unwrap();
        let mut got0 = Vec::new();
        let mut chunk = [0u8; 777];
        loop {
            let n = node0_r.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            got0.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(got0, payload_a);

        assert_eq!(reader.read_node_bounded(1, 16).unwrap(), payload_empty);
        assert_eq!(
            reader.read_node_bounded(2, payload_b.len()).unwrap(),
            payload_b
        );

        // Full sequential stream pass.
        let mut streamed = Vec::new();
        reader
            .stream_nodes(|node, r| {
                let mut buf = Vec::new();
                r.read_to_end(&mut buf)?;
                streamed.push((node.path.clone(), buf));
                Ok(())
            })
            .unwrap();
        assert_eq!(streamed.len(), 3);
        assert_eq!(streamed[0].1, payload_a);
        assert_eq!(streamed[1].1, payload_empty);
        assert_eq!(streamed[2].1, payload_b);
    }
}

#[test]
fn unityfs_bounded_io_skips_unrelated_and_ress_blocks() {
    // Build a 512 KiB incompressible non-serialized .resS blob followed by a small SerializedFile node,
    // split across 64 KiB LZMA blocks.
    let ress: Vec<u8> = (0..512 * 1024u32)
        .map(|i| {
            let mut x = i.wrapping_mul(0x9E37_79B1).wrapping_add(0x85EB_CA6B);
            x ^= x >> 13;
            x = x.wrapping_mul(0xC2B2_AE35);
            (x >> 24) as u8
        })
        .collect();
    let text_payload = build_synthetic_text_asset("shader.txt", b"GLSLC_PAYLOAD", true);
    let ser = build_serialized_file(
        22,
        true,
        "2022.3.17f1",
        false,
        &[SynthSerializedType {
            class_id: CLASS_TEXT_ASSET,
            type_hash: [0x11; 16],
            tree: None,
        }],
        &[SynthSerializedObject {
            path_id: 42,
            type_index: 0,
            payload: text_payload,
        }],
    )
    .unwrap();
    assert!(is_serialized(&ser));

    let opts = archives::UnityFsBuildOptions {
        format: 8,
        info_compression: UnityFsCompression::Lz4,
        block_compression: UnityFsCompression::Lzma,
        blocks_info_at_end: true,
        pad_block_start: true,
        block_size: 64 * 1024,
        ..Default::default()
    };
    let bundle = build_unityfs_bundle(
        &opts,
        &[
            ("archive:/CAB-big/data.resS", &ress),
            ("archive:/CAB-big/CAB-big", &ser),
        ],
    )
    .unwrap();

    // 1. Opening ONLY node 1 must NOT read the 16 blocks belonging to node 0 (.resS).
    let mut r1 = UnityFsReader::open(CountingReader::new(Cursor::new(&bundle))).unwrap();
    let header_reads = r1.inner().bytes_read;
    let got_ser = r1.read_node_bounded(1, 1024 * 1024).unwrap();
    assert_eq!(got_ser, ser);
    let node1_io = r1.inner().bytes_read - header_reads;
    assert!(
        node1_io < (bundle.len() as u64) / 4,
        "open_node(1) read too many bytes ({node1_io} of {} total)",
        bundle.len()
    );

    // 2. visit_serialized_nodes must skip .resS blocks 1..15 after probing the first 48 bytes.
    let mut r2 = UnityFsReader::open(CountingReader::new(Cursor::new(&bundle))).unwrap();
    let mut found = Vec::new();
    r2.visit_serialized_nodes(1024 * 1024, |path, bytes| {
        found.push((path.to_owned(), bytes));
        Ok(())
    })
    .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "archive:/CAB-big/CAB-big");
    assert_eq!(found[0].1, ser);
    assert!(
        r2.inner().bytes_read < (bundle.len() as u64) / 3,
        "visit_serialized_nodes read too many bytes ({} of {})",
        r2.inner().bytes_read,
        bundle.len()
    );

    // 3. Single shared multi-node LZMA block is decoded in a single forward pass.
    let small_nodes: Vec<Vec<u8>> = (0..10)
        .map(|i| {
            (0..5 * 1024u32)
                .map(|j| {
                    ((j.wrapping_mul(2654435761) ^ (i as u32).wrapping_mul(0x517c_c1b7)) >> 24)
                        as u8
                })
                .collect()
        })
        .collect();
    let refs: Vec<(&str, &[u8])> = small_nodes
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let name = match i {
                0 => "n0",
                1 => "n1",
                2 => "n2",
                3 => "n3",
                4 => "n4",
                5 => "n5",
                6 => "n6",
                7 => "n7",
                8 => "n8",
                _ => "n9",
            };
            (name, v.as_slice())
        })
        .collect();
    let shared_bundle = build_unityfs_bundle(
        &archives::UnityFsBuildOptions {
            block_compression: UnityFsCompression::Lzma,
            block_size: 1024 * 1024,
            ..Default::default()
        },
        &refs,
    )
    .unwrap();
    let mut r3 = UnityFsReader::open(CountingReader::new(Cursor::new(&shared_bundle))).unwrap();
    let after_open = r3.inner().bytes_read;
    let mut count = 0usize;
    r3.stream_nodes(|_, r| {
        let mut buf = Vec::new();
        r.read_to_end(&mut buf)?;
        assert_eq!(buf, small_nodes[count]);
        count += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 10);
    // All 10 nodes read in one forward pass: streaming I/O must be <= bundle size (never N * block size).
    let stream_io = r3.inner().bytes_read - after_open;
    assert!(
        stream_io <= (shared_bundle.len() as u64),
        "forward stream re-read blocks: stream_io {stream_io} vs bundle {}",
        shared_bundle.len()
    );
}

#[test]
fn unityfs_adversarial_malformed_inputs() {
    let valid = build_unityfs_bundle(
        &archives::UnityFsBuildOptions {
            format: 8,
            info_compression: UnityFsCompression::None,
            block_compression: UnityFsCompression::None,
            ..Default::default()
        },
        &[("a", b"hello")],
    )
    .unwrap();

    // Bad magic.
    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        UnityFsReader::open(Cursor::new(&bad_magic)),
        Err(ArchiveError::InvalidMagic { .. })
    ));

    // Unsupported format 5.
    let mut bad_fmt = valid.clone();
    bad_fmt[8..12].copy_from_slice(&5u32.to_be_bytes());
    assert!(matches!(
        UnityFsReader::open(Cursor::new(&bad_fmt)),
        Err(ArchiveError::CorruptData { .. })
    ));

    // Oversized block info claim -> SizeLimitExceeded.
    let limits = UnityFsLimits {
        max_blocks_info_size: 16,
        ..Default::default()
    };
    assert!(matches!(
        UnityFsReader::open_with_limits(Cursor::new(&valid), limits),
        Err(ArchiveError::SizeLimitExceeded { .. })
    ));

    // Truncated bundle.
    let trunc = &valid[..valid.len() - 2];
    assert!(UnityFsReader::open(Cursor::new(trunc)).is_err());

    // Unsupported codec in flags.
    let mut bad_codec = valid.clone();
    let flags_off = 12 + "5.x.x".len() + 1 + "2022.3.17f1".len() + 1 + 16;
    bad_codec[flags_off..flags_off + 4].copy_from_slice(&(0x40u32 | 9).to_be_bytes());
    assert!(matches!(
        UnityFsReader::open(Cursor::new(&bad_codec)),
        Err(ArchiveError::UnsupportedCodec { codec: 9, .. })
    ));
}

#[test]
fn serialized_file_v17_v22_shaders_text_assets_and_common_strings() {
    // 1. CommonStringTable extraction from synthetic main image.
    let mut main_img = vec![0x90u8; 64];
    let common_raw = b"AABB\0AnimationClip\0AnimationCurve\0Shader\0m_Name\0\0";
    main_img.extend_from_slice(common_raw);
    main_img.extend_from_slice(&[0xCCu8; 32]);
    let common = CommonStringTable::from_main_image(&main_img).unwrap();
    assert_eq!(common.get(0), Some("AABB"));
    assert_eq!(common.get(5), Some("AnimationClip"));
    assert_eq!(common.get(34), Some("Shader"));

    // 2. Build SerializedFile v17 (pre-2019.3 Shader + TextAsset, big-endian payload test!).
    let vs17 = build_synthetic_subprogram(201608170, 1, &["FOG_EXP"], &[], b"VS_NVN_17");
    let ps17 = build_synthetic_subprogram(201608170, 2, &[], &[], b"PS_NVN_17");
    let (tree17, hash17, shader_payload17) =
        build_synthetic_shader_v17("Custom/Retro17", 18, &vs17, &ps17, false);
    let text_payload17 = build_synthetic_text_asset("glslc_blob", b"GLSLC_17_BYTES", false);

    let sf17_bytes = build_serialized_file(
        17,
        false,
        "2017.4.28f1",
        true,
        &[
            SynthSerializedType {
                class_id: CLASS_SHADER,
                type_hash: hash17,
                tree: Some(tree17),
            },
            SynthSerializedType {
                class_id: CLASS_TEXT_ASSET,
                type_hash: [0x22; 16],
                tree: Some(TypeTreeNode {
                    type_name: "TextAsset".to_string(),
                    name: "Base".to_string(),
                    byte_size: -1,
                    meta_flag: 0,
                    kids: Vec::new(),
                }),
            },
        ],
        &[
            SynthSerializedObject {
                path_id: 1001,
                type_index: 0,
                payload: shader_payload17.clone(),
            },
            SynthSerializedObject {
                path_id: 1002,
                type_index: 1,
                payload: text_payload17,
            },
        ],
    )
    .unwrap();

    let mut borrowed_trees = TypeTreeCache::new();
    let sf17 =
        SerializedFile::parse(&sf17_bytes, &common, None, Some(&mut borrowed_trees)).unwrap();
    let shaders17 = sf17.shaders(&sf17_bytes).unwrap();
    assert_eq!(shaders17.len(), 1);
    assert_eq!(shaders17[0].name, "Custom/Retro17");
    let subs17 = shaders17[0].subprograms(1 << 20).unwrap();
    assert_eq!(subs17.len(), 2);
    assert_eq!(subs17[0].stage, Some(ShaderPassStage::Vertex));
    assert_eq!(subs17[0].keywords, vec!["FOG_EXP"]);
    assert_eq!(subs17[0].code, b"VS_NVN_17");
    assert_eq!(subs17[1].stage, Some(ShaderPassStage::Fragment));
    assert_eq!(subs17[1].code, b"PS_NVN_17");

    let texts17 = sf17.text_assets(&sf17_bytes).unwrap();
    assert_eq!(texts17.len(), 1);
    assert_eq!(texts17[0].name, "glslc_blob");
    assert_eq!(texts17[0].script, b"GLSLC_17_BYTES");

    // 3. Stripped SerializedFile v17 borrows tree via known_tree() & borrowed_trees.
    let stripped17 = build_serialized_file(
        17,
        false,
        "2017.4.28f1",
        false,
        &[SynthSerializedType {
            class_id: CLASS_SHADER,
            type_hash: hash17,
            tree: None,
        }],
        &[SynthSerializedObject {
            path_id: 5001,
            type_index: 0,
            payload: shader_payload17,
        }],
    )
    .unwrap();
    let sf17_stripped = SerializedFile::parse(&stripped17, &common, None, None).unwrap();
    assert!(known_tree(CLASS_SHADER, &hash17).is_some());
    assert_eq!(
        sf17_stripped.shaders(&stripped17).unwrap()[0]
            .subprograms(1 << 20)
            .unwrap()
            .len(),
        2
    );

    // 4. SerializedFile v22: multi-segment LZ4 Shader + m_PlayerSubPrograms + m_ParameterBlobIndices.
    let vs22 = build_synthetic_subprogram(
        202012090,
        1,
        &["INSTANCING_ON"],
        &["IGNORED_LOCAL"],
        b"VS_NVN_22_CODE",
    );
    let ps22 = build_synthetic_subprogram(202012090, 2, &[], &[], b"PS_NVN_22_CODE");
    // Verify 202012090 omits local keywords.
    assert!(parse_subprogram(&vs22).unwrap().local_keywords.is_empty());

    let (tree22, hash22, shader_payload22) = build_synthetic_shader_v22(
        "Universal Render Pipeline/Lit",
        18,
        &vs22,
        &ps22,
        b"PARAM_BLOB_ONLY",
        true,
    );
    let sf22_bytes = build_serialized_file(
        22,
        true,
        "2022.3.17f1",
        true,
        &[SynthSerializedType {
            class_id: CLASS_SHADER,
            type_hash: hash22,
            tree: Some(tree22),
        }],
        &[SynthSerializedObject {
            path_id: 9001,
            type_index: 0,
            payload: shader_payload22,
        }],
    )
    .unwrap();

    let sf22 = SerializedFile::parse(&sf22_bytes, &common, None, None).unwrap();
    let shaders22 = sf22.shaders(&sf22_bytes).unwrap();
    assert_eq!(shaders22.len(), 1);
    assert_eq!(shaders22[0].name, "Universal Render Pipeline/Lit");
    let subs22 = shaders22[0].subprograms(1 << 20).unwrap();
    // Parameter blob entry 1 must be filtered out via code_blob_indices!
    assert_eq!(subs22.len(), 2);
    assert_eq!(subs22[0].blob_index, 0);
    assert_eq!(subs22[0].stage, Some(ShaderPassStage::Vertex));
    assert_eq!(subs22[0].code, b"VS_NVN_22_CODE");
    assert_eq!(subs22[1].blob_index, 2);
    assert_eq!(subs22[1].stage, Some(ShaderPassStage::Fragment));
    assert_eq!(subs22[1].code, b"PS_NVN_22_CODE");

    // 5. Common string offset resolution (0x8000_0000 | offset) test via custom TypeTree.
    let mut custom_sf = Vec::new();
    // Build a minimal v22 SerializedFile with a type tree node whose type_off = 0x8000_0000 | 34 ("Shader")
    // and name_off = 0x8000_0000 | 41 ("m_Name") — using a custom TypeTree payload ("SInt32 value")
    let mut common_map = BTreeMap::new();
    common_map.insert(100, "int".to_string());
    common_map.insert(200, "m_TestVal".to_string());
    let custom_common = CommonStringTable::from_map(common_map);
    // Construct minimal v22 SF manually:
    let mut meta = Vec::new();
    meta.extend_from_slice(b"2022.3.17f1\0");
    meta.extend_from_slice(&38i32.to_le_bytes());
    meta.push(1); // enable_type_tree
    meta.extend_from_slice(&1i32.to_le_bytes()); // 1 type
    meta.extend_from_slice(&999i32.to_le_bytes()); // class_id
    meta.push(0);
    meta.extend_from_slice(&(-1i16).to_le_bytes());
    meta.extend_from_slice(&[0x55u8; 16]); // hash
    meta.extend_from_slice(&1i32.to_le_bytes()); // 1 node
    meta.extend_from_slice(&0i32.to_le_bytes()); // 0 string buf bytes
    // 32-byte node (v22): ver(u16), lv(u8), tf(u8), type_off(u32), name_off(u32), byte_size(i32), idx(i32), mf(u32), ref_hash(u64)
    meta.extend_from_slice(&1u16.to_le_bytes());
    meta.push(0);
    meta.push(0);
    meta.extend_from_slice(&(0x8000_0000u32 | 100).to_le_bytes());
    meta.extend_from_slice(&(0x8000_0000u32 | 200).to_le_bytes());
    meta.extend_from_slice(&4i32.to_le_bytes());
    meta.extend_from_slice(&0i32.to_le_bytes());
    meta.extend_from_slice(&0u32.to_le_bytes());
    meta.extend_from_slice(&0u64.to_le_bytes());
    meta.extend_from_slice(&0i32.to_le_bytes()); // 0 type deps (ver >= 21)
    meta.extend_from_slice(&1i32.to_le_bytes()); // 1 object
    while meta.len() & 3 != 0 {
        meta.push(0);
    }
    meta.extend_from_slice(&777i64.to_le_bytes()); // path_id
    meta.extend_from_slice(&0i64.to_le_bytes()); // offset
    meta.extend_from_slice(&4i32.to_le_bytes()); // size
    meta.extend_from_slice(&0i32.to_le_bytes()); // type_index
    let data_off = ((48 + meta.len() + 15) & !15) as i64;
    let tot_sz = data_off + 4;
    custom_sf.extend_from_slice(&0u32.to_be_bytes());
    custom_sf.extend_from_slice(&0u32.to_be_bytes());
    custom_sf.extend_from_slice(&22u32.to_be_bytes());
    custom_sf.extend_from_slice(&0u32.to_be_bytes());
    custom_sf.push(0);
    custom_sf.extend_from_slice(&[0u8; 3]);
    custom_sf.extend_from_slice(&(meta.len() as u32).to_be_bytes());
    custom_sf.extend_from_slice(&tot_sz.to_be_bytes());
    custom_sf.extend_from_slice(&data_off.to_be_bytes());
    custom_sf.extend_from_slice(&0i64.to_be_bytes());
    custom_sf.extend_from_slice(&meta);
    custom_sf.resize(data_off as usize, 0);
    custom_sf.extend_from_slice(&123456i32.to_le_bytes());
    let parsed_custom = SerializedFile::parse(&custom_sf, &custom_common, None, None).unwrap();
    assert_eq!(
        parsed_custom.types[0].tree.as_ref().unwrap().type_name,
        "int"
    );
    assert_eq!(
        parsed_custom.types[0].tree.as_ref().unwrap().name,
        "m_TestVal"
    );
    let objs_custom = parsed_custom.objects_by_class(&custom_sf, 999).unwrap();
    assert_eq!(objs_custom.len(), 1);
    assert_eq!(objs_custom[0].1.as_i32(), Some(123456));

    // Negative SerializedFile checks.
    let mut bad_ver = sf22_bytes.clone();
    bad_ver[8..12].copy_from_slice(&23u32.to_be_bytes());
    assert!(matches!(
        SerializedFile::parse(&bad_ver, &common, None, None),
        Err(ArchiveError::CorruptData { .. })
    ));
    let mut bad_end = sf22_bytes.clone();
    bad_end[16] = 2;
    assert!(matches!(
        SerializedFile::parse(&bad_end, &common, None, None),
        Err(ArchiveError::CorruptData { .. })
    ));
}
